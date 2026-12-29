// SPDX-License-Identifier: LGPL-3.0-or-later
//! Loot-table item functions, enchantment selection, and item-modifier
//! documents extracted from `src/chest_loot.rs`.

use super::conditions::{
    conditions_pass, id_set_members,
    instrument_tag_members, int_bounds_hold, item_set_matches, with_reference_frame,
};
use super::eval::{expand_candidates, produce_candidate};
use super::*;
use std::collections::BTreeMap;

fn function_level(function: &J, ctx: &LootContext) -> i32 {
    jstr(function, "enchantment")
        .map(|id| ctx.enchantment_level(&id))
        .unwrap_or(0)
}

pub fn apply_one_function(
    host: &LootHost,
    item: &mut LootItem,
    function: &J,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) {
    let id = jstr(function, "function").unwrap_or_default();
    match id.trim_start_matches("minecraft:") {
        "set_count" => {
            let add = jbool(function, "add", false);
            let count = number_i32(
                function.get("count"),
                rng,
                function_level(function, ctx),
            );
            item.count = if add { item.count + count } else { count };
        }
        "enchanted_count_increase" => {
            let level = function_level(function, ctx);
            if level == 0 {
                return;
            }
            let count = number_f32(function.get("count"), rng, level);
            item.count += (level as f32 * count).round() as i32;
            let limit = jint(function, "limit", 0);
            if limit > 0 {
                item.count = item.count.min(limit);
            }
        }
        "furnace_smelt" => {
            if let Some(result) = (res.smelt)(&item.item) {
                item.item = result;
            }
        }
        "set_damage" => {
            let max_damage = (res.max_damage)(&item.item);
            if max_damage <= 0 {
                return;
            }
            let add = jbool(function, "add", false);
            let remaining = if add {
                1.0 - item.damage as f32 / max_damage as f32
            } else {
                0.0
            };
            let requested = number_f32(function.get("damage"), rng, 0) + remaining;
            let clamped = requested.clamp(0.0, 1.0);
            item.damage = ((1.0 - clamped) * max_damage as f32).floor() as i32;
        }
        "apply_bonus" => {
            let level = function_level(function, ctx);
            let formula = jstr(function, "formula").unwrap_or_default();
            let parameters = function.get("parameters");
            item.count = match formula.trim_start_matches("minecraft:") {
                "ore_drops" => {
                    if level > 0 {
                        let roll = rng.next_bound(level + 2) - 1;
                        item.count * (roll.max(0) + 1)
                    } else {
                        item.count
                    }
                }
                "binomial_with_bonus_count" => {
                    let extra = parameters.map(|p| jint(p, "extra", 0)).unwrap_or(0);
                    let probability = parameters
                        .map(|p| jnum(p, "probability").unwrap_or(0.0) as f32)
                        .unwrap_or(0.0);
                    let mut count = item.count;
                    for _ in 0..(level + extra) {
                        if rng.next_f32() < probability {
                            count += 1;
                        }
                    }
                    count
                }
                "uniform_bonus_count" => {
                    let multiplier = parameters
                        .map(|p| jint(p, "bonusMultiplier", 0))
                        .unwrap_or(0);
                    item.count + rng.next_bound(level * multiplier + 1)
                }
                _ => item.count,
            };
        }
        "enchant_randomly" => enchant_randomly(host, item, function, rng, res),
        "enchant_with_levels" => enchant_with_levels(host, item, function, rng, res),
        "set_potion" => {
            if let Some(id) = function.get("id") {
                let id = id.str();
                if !id.is_empty() {
                    item.potion = Some(id.to_string());
                }
            }
        }
        // `SetStewEffectFunction.run` rolls every listed effect's duration and
        // adds each non-zero entry to `minecraft:suspicious_stew_effects`.
        // Writing a potion component here (the old shape) lost all but the first
        // effect and produced a component the stew never reads.
        "set_stew_effect" => {
            for entry in jarr(function, "effects").map(Vec::as_slice).unwrap_or(&[]) {
                let Some(effect) = entry.get("type") else {
                    continue;
                };
                let id = effect.str();
                if id.is_empty() {
                    continue;
                }
                let duration = number_i32(entry.get("duration"), rng, 0);
                if duration != 0 {
                    item.stew_effects.push((id.to_string(), duration));
                }
            }
        }
        "set_ominous_bottle_amplifier" => {
            let amplifier = number_i32(function.get("amplifier"), rng, 0);
            item.potion = Some(format!("ominous_bottle:{amplifier}"));
        }
        // `SetEnchantmentsFunction.run`: apply the *whole* map. `add:false`
        // starts from an empty `ItemEnchantments.Mutable`, `add:true` starts
        // from the stack's current enchantments; each key is `set` (replaced),
        // never upgraded, so a lower rolled level still wins over a higher
        // pre-existing one.
        "set_enchantments" => {
            let Some(J::Obj(fields)) = function.get("enchantments") else {
                return;
            };
            if !jbool(function, "add", false) {
                let component = enchantment_level_component(&item.item);
                item.components.remove(component);
                item.enchantment = None;
            }
            for (name, level) in fields {
                if !matches!(level, J::Num(_)) {
                    continue;
                }
                stack_set_enchantment(item, name, level.num() as i32);
            }
        }
        "exploration_map" => {
            item.item = "minecraft:filled_map".to_string();
            item.exploration_map = Some(ExplorationMapLoot {
                destination: jstr(function, "destination")
                    .unwrap_or_else(|| "#minecraft:on_treasure_maps".to_string()),
                decoration: jstr(function, "decoration")
                    .unwrap_or_else(|| "minecraft:red_x".to_string()),
                zoom: jint(function, "zoom", 1),
            });
        }
        // `set_name` writes the text component onto the stack's name component:
        // `item_name` for a fixed display name, `custom_name` otherwise (the
        // vanilla default target).
        "set_name" => {
            let Some(name) = function.get("name") else {
                return;
            };
            let component = match jstr(function, "target").unwrap_or_default().as_str() {
                "item_name" => "minecraft:item_name",
                _ => "minecraft:custom_name",
            };
            item.components
                .insert(component.to_string(), render_json_text(name));
        }
        // `set_instrument` resolves `options` (an instrument id, a list, or a
        // goat-horn tag) and picks one member, exactly like
        // `HolderSet.getRandomElement`.
        "set_instrument" => {
            let Some(options) = function.get("options") else {
                return;
            };
            let members = id_set_members(host, options, instrument_tag_members);
            if members.is_empty() {
                return;
            }
            let picked = &members[rng.next_bound(members.len() as i32) as usize];
            item.components
                .insert("minecraft:instrument".to_string(), picked.clone());
        }
        // `copy_components` copies the block-entity components `include` names
        // (or all of them when `include` is absent), minus `exclude`. The
        // authoritative wire payload of a live block entity wins over a JSON
        // spelling of the same component: production supplies the wire form,
        // the JSON form is what a datapack or a test can set.
        "copy_components" => {
            if jstr(function, "source").unwrap_or_else(|| "block_entity".to_string())
                != "block_entity"
            {
                return;
            }
            let include =
                jarr(function, "include").map(|list| list.iter().map(J::str).collect::<Vec<_>>());
            let exclude =
                jarr(function, "exclude").map(|list| list.iter().map(J::str).collect::<Vec<_>>());
            let selected = |id: &str| {
                !include.as_ref().is_some_and(|list| !list.contains(&id))
                    && !exclude.as_ref().is_some_and(|list| list.contains(&id))
            };
            for (id, value) in &ctx.source_components {
                if !selected(id) {
                    continue;
                }
                item.components.insert(id.clone(), value.clone());
            }
            for (id, (ty, payload)) in &ctx.source_wire_components {
                if !selected(id) {
                    continue;
                }
                item.components
                    .insert(id.clone(), wire_component_value(*ty, payload));
            }
        }
        // `explosion_decay` keeps each item of the stack independently at
        // `1 / radius` odds, so a blast scatters a stack instead of voiding it.
        "explosion_decay" => {
            let Some(radius) = ctx.explosion_radius else {
                return;
            };
            if item.count <= 0 {
                return;
            }
            let threshold = 1.0 / radius;
            let mut kept = 0;
            for _ in 0..item.count {
                if rng.next_f32() <= threshold {
                    kept += 1;
                }
            }
            item.count = kept;
        }
        // `set_components` applies a component patch: each entry replaces that
        // component on the stack.
        "set_components" => {
            let Some(J::Obj(fields)) = function.get("components") else {
                return;
            };
            for (id, value) in fields {
                item.components.insert(id.clone(), render_json_text(value));
            }
        }
        // `limit_count` clamps the count into the provider's `[min, max]`; a
        // missing side leaves that end unbounded, as in
        // `LimitCountLootFunction`.
        "limit_count" => {
            let limit = function.get("limit");
            let min = limit
                .and_then(|l| l.get("min"))
                .map(|j| number_i32(Some(j), rng, 0))
                .unwrap_or(0);
            let max = limit
                .and_then(|l| l.get("max"))
                .map(|j| number_i32(Some(j), rng, 0))
                .unwrap_or(i32::MAX);
            item.count = item.count.min(max).max(min);
        }
        // `copy_state` carries the named block properties of the looted block
        // onto the stack. A different block, or a property the state does not
        // have, is skipped rather than defaulted.
        "copy_state" => {
            let Some(block) = jstr(function, "block") else {
                return;
            };
            if ctx.block_id.as_deref() != Some(block.as_str()) {
                return;
            }
            let Some(properties) = jarr(function, "properties") else {
                return;
            };
            let mut state = Vec::new();
            for name in properties {
                let name = name.str();
                if let Some(value) = ctx.block_properties.get(name) {
                    state.push((name.to_string(), J::Str(value.clone())));
                }
            }
            if !state.is_empty() {
                item.components.insert(
                    "minecraft:block_state".to_string(),
                    render_json_text(&J::Obj(state)),
                );
            }
        }
        // `SequenceFunction`: the members run in order, each still behind its own
        // `conditions` gate.
        "sequence" => {
            if let Some(members) = jarr(function, "functions") {
                for member in members {
                    apply_gated_function(host, item, member, ctx, rng, res);
                }
            }
        }
        // `FunctionReference`: another `data/<ns>/item_modifier/*.json`
        // document, resolved through the same cycle guard the condition side
        // uses.
        "reference" => {
            if let Some(name) = jstr(function, "name") {
                apply_referenced_modifier(host, &name, item, ctx, rng, res);
            }
        }
        // `FilteredFunction`: `modifier` is itself a `ROOT_CODEC` document, so it
        // accepts one function or a list; it runs only when `item_filter`
        // matches the stack first.
        "filtered" => {
            let matches = function
                .get("item_filter")
                .is_some_and(|filter| item_predicate_matches(filter, item, res));
            if matches {
                if let Some(modifier) = function.get("modifier") {
                    apply_modifier_document(host, item, modifier, ctx, rng, res);
                }
            }
        }
        "set_lore" => set_lore(item, function),
        // `SetCustomDataFunction`: the `tag` compound replaces the stack's
        // `minecraft:custom_data` outright.
        "set_custom_data" => {
            if let Some(tag) = function.get("tag") {
                item.components
                    .insert("minecraft:custom_data".to_string(), render_json_text(tag));
            }
        }
        // `SetCustomModelDataFunction`: `value` is a *number provider* in
        // 1.21.1 and the component is a plain int (`CustomModelData` does not
        // gain its floats/flags/strings until 1.21.4).
        "set_custom_model_data" => {
            let value = number_i32(function.get("value"), rng, 0);
            item.components.insert(
                "minecraft:custom_model_data".to_string(),
                json_number_text(f64::from(value)),
            );
        }
        "set_attributes" => set_attributes(item, function),
        "copy_name" => {
            if let Some(name) = jstr(function, "source")
                .and_then(|source| ctx.entity_names.get(source.as_str()).cloned())
            {
                item.components
                    .insert("minecraft:custom_name".to_string(), name);
            }
        }
        "copy_custom_data" => copy_custom_data(host, item, function, ctx),
        // `SetItemFunction`: the item id replaces the stack's type; the count and
        // every component the stack already carries survive the type swap.
        "set_item" => {
            if let Some(id) = jstr(function, "item").filter(|id| !id.is_empty()) {
                item.item = loot_id(&id);
            }
        }
        "set_contents" => set_contents(host, item, function, ctx, rng, res),
        "modify_contents" => modify_contents(host, item, function, ctx, rng, res),
        "toggle_tooltips" => toggle_tooltips(item, function),
        "set_fireworks" => set_fireworks(item, function, rng),
        "set_firework_explosion" => set_firework_explosion(item, function),
        "set_banner_pattern" => set_banner_pattern(item, function),
        "set_book_cover" => set_book_cover(item, function),
        "set_writable_book_pages" => set_book_pages(item, function, true),
        "set_written_book_pages" => set_book_pages(item, function, false),
        // `SetContainerLootTable`: the stack's container now rolls `name` with
        // `seed`. The legacy `type` field only ever selected a block-entity
        // default and does not reach `SeededContainerLoot`, so it is not read.
        "set_loot_table" => {
            if let Some(name) = jstr(function, "name").filter(|name| !name.is_empty()) {
                let loot_table = J::Str(loot_id(&name));
                let seed = jnum(function, "seed").map_or(J::Null, J::Num);
                let payload = J::Obj(vec![
                    ("loot_table".to_string(), loot_table),
                    ("seed".to_string(), seed),
                ]);
                item.components.insert(
                    "minecraft:container_loot".to_string(),
                    render_json_text(&payload),
                );
            }
        }
        // `FillPlayerHead`: only a player carries a game profile, and this
        // context carries one for `THIS_ENTITY` alone.
        "fill_player_head" => {
            let target = jstr(function, "entity").unwrap_or_else(|| "this".to_string());
            if target == "this" {
                if let Some(profile) = &ctx.this_game_profile {
                    item.components
                        .insert("minecraft:profile".to_string(), profile.clone());
                }
            } else {
                note_fill_player_head_target_missing(host, &target);
            }
        }
        _ => {
            let key = custom_loot_type_id(&id);
            match custom_loot_function(host, &key) {
                Some(handler) => handler(function, item, ctx, rng),
                None => remember_unregistered_loot_type(host, &key),
            }
        }
    }
}

/// The stack's component `id` as parsed JSON, when the stack carries it in JSON
/// spelling. A wire payload (`copy_components` of a live block entity) is not
/// JSON and answers `None`: a function that has to *rewrite* such a component
/// cannot do so without decoding it, and inventing a decode here is the second
/// projection the wire marker exists to prevent.
pub fn component_json(item: &LootItem, id: &str) -> Option<J> {
    item.components
        .get(id)
        .and_then(|raw| jparse(raw.as_bytes()))
}

/// `ListOperation.apply`: `append` keeps the existing entries in front, every
/// other spelling (and the codec default) replaces the list outright.
fn list_operation(function: &J, existing: Vec<J>, new: Vec<J>) -> Vec<J> {
    let mode = jstr(function, "mode").unwrap_or_default();
    match mode.trim_start_matches("minecraft:") {
        "append" => {
            let mut out = existing;
            out.extend(new);
            out
        }
        _ => new,
    }
}

fn json_true(value: &J) -> bool {
    match value {
        J::Num(n) => *n != 0.0,
        J::Str(s) => s == "true",
        _ => false,
    }
}

/// One-time note for a `fill_player_head` whose `entity` target is not
/// `THIS_ENTITY`: the loot context carries one game profile, not one per
/// `LootContext.EntityTarget`.
fn note_fill_player_head_target_missing(host: &LootHost, target: &str) {
    if (host.diag_note_once)("loot_fill_player_head_targets", target, MAX_OBSERVED_LOOT_TYPES) {
        eprintln!(
            "megu-server: loot: `fill_player_head` names the `{target}` entity target, and this \
             loot context carries only `this`'s game profile; the function writes no profile"
        );
    }
}

/// `SetLoreFunction`: the `lore` list, replacing or appending to the stack's
/// `minecraft:lore` component. The optional `entity` field selects a loot
/// context entity for nothing this function writes in 1.21.1 — the lore entries
/// come from `lore` alone — so it is not read.
fn set_lore(item: &mut LootItem, function: &J) {
    let lore = jarr(function, "lore").cloned().unwrap_or_default();
    let existing = component_json(item, "minecraft:lore")
        .and_then(|value| value.as_arr().cloned())
        .unwrap_or_default();
    let merged = list_operation(function, existing, lore);
    item.components.insert(
        "minecraft:lore".to_string(),
        render_json_text(&J::Arr(merged)),
    );
}

/// `SetAttributesFunction`: `replace:true` (the codec default) builds a fresh
/// `AttributeModifiers`; `replace:false` prepends the function's modifiers and
/// drops a same-`id` entry the stack already carried, which is what
/// `AttributeModifiers.Builder.add` answers for a repeated id.
fn set_attributes(item: &mut LootItem, function: &J) {
    const COMPONENT: &str = "minecraft:attribute_modifiers";
    let modifiers = jarr(function, "modifiers").cloned().unwrap_or_default();
    let replace = jbool(function, "replace", true);
    let existing = component_json(item, COMPONENT);
    let (mut held, show) = if replace {
        (Vec::new(), true)
    } else {
        (
            existing
                .as_ref()
                .and_then(|value| jarr(value, "modifiers").cloned())
                .unwrap_or_default(),
            existing
                .as_ref()
                .map(|value| jbool(value, "show_in_tooltip", true))
                .unwrap_or(true),
        )
    };
    let new_ids: Vec<String> = modifiers
        .iter()
        .filter_map(|modifier| jstr(modifier, "id"))
        .collect();
    held.retain(|held_entry| jstr(held_entry, "id").is_none_or(|id| !new_ids.contains(&id)));
    let mut out = modifiers;
    out.extend(held);
    let mut fields = vec![("modifiers".to_string(), J::Arr(out))];
    if !show {
        fields.push(("show_in_tooltip".to_string(), J::Num(0.0)));
    }
    item.components
        .insert(COMPONENT.to_string(), render_json_text(&J::Obj(fields)));
}

/// The compound-key steps of one `copy_custom_data` path. `NbtPathArgument`
/// also spells list indices, wildcards and filters; this reader follows only the
/// dotted compound keys the function is used with, and records the first path it
/// cannot follow instead of writing a plausible-looking wrong value.
pub fn custom_data_path_steps(host: &LootHost, path: &str) -> Option<Vec<String>> {
    let supported = !path.is_empty()
        && path
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b':'));
    if !supported {
        if (host.diag_note_once)("loot_custom_data_unsupported", path, MAX_OBSERVED_LOOT_TYPES) {
            eprintln!(
                "megu-server: loot: `copy_custom_data` path `{path}` needs a list index, \
                 wildcard or filter this evaluator does not follow; the operation is skipped"
            );
        }
        return None;
    }
    Some(path.split('.').map(str::to_owned).collect())
}

pub fn custom_data_path_get(host: &LootHost, root: &J, path: &str) -> Option<J> {
    let mut current = root;
    for step in custom_data_path_steps(host, path)? {
        current = current.get(&step)?;
    }
    Some(current.clone())
}

/// `CustomDataCopyOperation`'s three ops. `replace` overwrites the target,
/// `append` adds to a list, `merge` folds a compound into a compound. A target
/// whose shape does not accept the op is left alone, which is the fail-closed
/// half of `NbtPathArgument.NbtPath.put`.
pub fn custom_data_apply_op(existing: &mut J, value: J, op: &str) {
    match op.trim_start_matches("minecraft:") {
        "append" => {
            if let J::Arr(list) = existing {
                list.push(value);
            }
        }
        "merge" => {
            let (J::Obj(into), J::Obj(from)) = (&mut *existing, value) else {
                return;
            };
            for (key, item) in from {
                match into.iter_mut().find(|(held, _)| *held == key) {
                    Some((_, slot)) => *slot = item,
                    None => into.push((key, item)),
                }
            }
        }
        _ => *existing = value,
    }
}

pub fn custom_data_set_at(node: &mut J, steps: &[String], value: J, op: &str) {
    let Some((key, rest)) = steps.split_first() else {
        return;
    };
    let J::Obj(fields) = node else {
        return;
    };
    if rest.is_empty() {
        match fields.iter_mut().find(|(held, _)| held == key) {
            Some((_, existing)) => custom_data_apply_op(existing, value, op),
            None => fields.push((key.clone(), value)),
        }
        return;
    }
    if !fields.iter().any(|(held, _)| held == key) {
        fields.push((key.clone(), J::Obj(Vec::new())));
    }
    if let Some((_, child)) = fields.iter_mut().find(|(held, _)| held == key) {
        custom_data_set_at(child, rest, value, op);
    }
}

/// `CopyCustomDataFunction`: copy the `ops` paths out of the source's
/// `minecraft:custom_data` into the stack's, one operation at a time. `source`
/// names the participant: `block_entity` reads the looted block entity's
/// components, `this` the looted entity's own custom data.
fn copy_custom_data(host: &LootHost, item: &mut LootItem, function: &J, ctx: &LootContext) {
    const COMPONENT: &str = "minecraft:custom_data";
    let source = jstr(function, "source").unwrap_or_else(|| "this".to_string());
    let raw = match source.as_str() {
        "block_entity" => ctx.source_components.get(COMPONENT).cloned(),
        _ => ctx.this_custom_data.clone(),
    };
    let Some(from) = raw.and_then(|body| jparse(body.as_bytes())) else {
        return;
    };
    let mut into = component_json(item, COMPONENT).unwrap_or(J::Obj(Vec::new()));
    for op in jarr(function, "ops").map(Vec::as_slice).unwrap_or(&[]) {
        let Some(path) = jstr(op, "source") else {
            continue;
        };
        let Some(value) = custom_data_path_get(host, &from, &path) else {
            continue;
        };
        let target = jstr(op, "target").unwrap_or_else(|| path.clone());
        let Some(steps) = custom_data_path_steps(host, &target) else {
            continue;
        };
        let kind = jstr(op, "op").unwrap_or_else(|| "replace".to_string());
        custom_data_set_at(&mut into, &steps, value, &kind);
    }
    item.components
        .insert(COMPONENT.to_string(), render_json_text(&into));
}

/// `ItemPredicate`: the `items` holder set (an id, a `#tag`, or a list of
/// either), the `count` range and the `components` map. `predicates`
/// (`ItemSubPredicates`) needs each component type's own predicate schema, which
/// this intermediate does not model; a stack filter that names one is recorded
/// once and fails closed rather than matching on the components alone.
fn item_predicate_matches(filter: &J, item: &LootItem, res: &LootResolvers<'_>) -> bool {
    if let Some(items) = filter.get("items") {
        let empty = matches!(items, J::Arr(list) if list.is_empty());
        if !empty && !item_set_matches(items, &item.item, res) {
            return false;
        }
    }
    if let Some(count) = filter.get("count") {
        if !int_bounds_hold(Some(count), item.count, i32::MIN) {
            return false;
        }
    }
    if let Some(J::Obj(components)) = filter.get("components") {
        for (id, expected) in components {
            let Some(actual) = component_json(item, id) else {
                return false;
            };
            if render_json_text(&actual) != render_json_text(expected) {
                return false;
            }
        }
    }
    if let Some(J::Obj(predicates)) = filter.get("predicates") {
        if predicates.is_empty() {
            return true;
        }
        note_item_sub_predicate_missing();
        return false;
    }
    true
}

/// One-time note that an `ItemSubPredicates` filter asked for a stack
/// sub-predicate this evaluator cannot answer.
fn note_item_sub_predicate_missing() {
    static ONCE: OnceLock<()> = OnceLock::new();
    if ONCE.set(()).is_ok() {
        eprintln!(
            "megu-server: loot: an item filter's `predicates` sub-predicate needs a \
             per-component predicate schema this evaluator does not carry; the filter \
             fails closed"
        );
    }
}

/// `ItemContainerContents` in its codec spelling: one entry per occupied slot,
/// each `{slot, item:{id, count, components}}`.
fn container_items_json(items: &[(i32, LootItem)]) -> J {
    let entries = items
        .iter()
        .map(|(slot, item)| {
            let components: Vec<(String, J)> = item
                .components
                .iter()
                .filter_map(|(id, raw)| jparse(raw.as_bytes()).map(|value| (id.clone(), value)))
                .collect();
            let mut stack = vec![
                ("id".to_string(), J::Str(loot_id(&item.item))),
                ("count".to_string(), J::Num(f64::from(item.count))),
            ];
            if !components.is_empty() {
                stack.push(("components".to_string(), J::Obj(components)));
            }
            J::Obj(vec![
                ("slot".to_string(), J::Num(f64::from(*slot))),
                ("item".to_string(), J::Obj(stack)),
            ])
        })
        .collect();
    J::Obj(vec![("items".to_string(), J::Arr(entries))])
}

/// The inverse of [`container_items_json`], for the functions that rewrite the
/// stacks a container component already holds.
fn container_items_from(value: &J) -> Vec<(i32, LootItem)> {
    let Some(entries) = jarr(value, "items") else {
        return Vec::new();
    };
    let mut slots: Vec<(i32, LootItem)> = entries
        .iter()
        .filter_map(|entry| {
            let slot = jnum(entry, "slot").unwrap_or(0.0) as i32;
            let stack = entry.get("item")?;
            let id = jstr(stack, "id").filter(|id| !id.is_empty())?;
            let mut item = LootItem::new(&id);
            item.count = jnum(stack, "count").unwrap_or(1.0) as i32;
            if let Some(J::Obj(components)) = stack.get("components") {
                for (name, component) in components {
                    item.components
                        .insert(name.clone(), render_json_text(component));
                }
            }
            Some((slot, item))
        })
        .collect();
    slots.sort_by_key(|(slot, _)| *slot);
    slots
}

/// Expand every `set_contents` entry into the stacks it contributes, in entry
/// order, through the same candidate expansion a loot pool uses. Nested
/// conditions, weights and functions therefore behave identically inside a
/// container payload and at the top level of a table.
fn container_entry_items(host: &LootHost, 
    entries: &[J],
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) -> Vec<LootItem> {
    let mut out = Vec::new();
    for entry in entries {
        let mut candidates = Vec::new();
        expand_candidates(host, entry, ctx, rng, res, &mut candidates);
        for candidate in candidates {
            produce_candidate(host, candidate, ctx, rng, res, &mut out);
        }
    }
    out
}

/// `SetContainerContents`: roll `entries` and store the stacks in the named
/// component (`minecraft:container` when the function leaves it out).
fn set_contents(host: &LootHost, 
    item: &mut LootItem,
    function: &J,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) {
    let component = loot_id(&jstr(function, "component").unwrap_or_else(|| "minecraft:container".into()));
    let entries = jarr(function, "entries").map(Vec::as_slice).unwrap_or(&[]);
    let produced: Vec<(i32, LootItem)> = container_entry_items(host, entries, ctx, rng, res)
        .into_iter()
        .enumerate()
        .map(|(slot, item)| (slot as i32, item))
        .collect();
    item.components
        .insert(component, render_json_text(&container_items_json(&produced)));
}

/// `ModifyContainerContents`: run `modifier` (a `ROOT_CODEC` document) over every
/// stack the named component already holds.
fn modify_contents(host: &LootHost, 
    item: &mut LootItem,
    function: &J,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) {
    let component =
        loot_id(&jstr(function, "component").unwrap_or_else(|| "minecraft:container".into()));
    let (Some(payload), Some(modifier)) = (component_json(item, &component), function.get("modifier"))
    else {
        return;
    };
    let mut stacks = container_items_from(&payload);
    for (_, stack) in &mut stacks {
        apply_modifier_document(host, stack, modifier, ctx, rng, res);
    }
    item.components
        .insert(component, render_json_text(&container_items_json(&stacks)));
}

/// `TOGGLE_TOOLTIPS`: `toggles` maps a component id to whether it may show in the
/// tooltip. The stack's `minecraft:tooltip_display` keeps its `hide_tooltip`
/// flag and gains or loses the named components in `hidden_components`.
fn toggle_tooltips(item: &mut LootItem, function: &J) {
    const COMPONENT: &str = "minecraft:tooltip_display";
    let existing = component_json(item, COMPONENT);
    let mut hidden: Vec<J> = existing
        .as_ref()
        .and_then(|value| jarr(value, "hidden_components").cloned())
        .unwrap_or_default();
    let hide_tooltip = existing
        .as_ref()
        .is_some_and(|value| jbool(value, "hide_tooltip", false));
    if let Some(J::Obj(toggles)) = function.get("toggles") {
        for (id, show) in toggles {
            let show = json_true(show);
            hidden.retain(|held| !(show && held.str() == id.as_str()));
            if !show && !hidden.iter().any(|held| held.str() == id.as_str()) {
                hidden.push(J::Str(loot_id(id)));
            }
        }
    }
    let mut fields = vec![("hidden_components".to_string(), J::Arr(hidden))];
    if hide_tooltip {
        fields.push(("hide_tooltip".to_string(), J::Num(1.0)));
    }
    item.components
        .insert(COMPONENT.to_string(), render_json_text(&J::Obj(fields)));
}

/// `SetFireworksFunction`: `flight_duration` (a number provider) and
/// `explosions`; a side the function leaves out keeps the stack's current value,
/// which is `SetFireworksFunction`'s `Optional.orElse(existing)`.
fn set_fireworks(item: &mut LootItem, function: &J, rng: &mut Lcg) {
    const COMPONENT: &str = "minecraft:fireworks";
    let existing = component_json(item, COMPONENT);
    let flight = match function.get("flight_duration") {
        Some(provider) => number_i32(Some(provider), rng, 0),
        None => existing
            .as_ref()
            .map(|value| jint(value, "flight_duration", 0))
            .unwrap_or(0),
    };
    let explosions = match function.get("explosions") {
        Some(value) => value.clone(),
        None => existing
            .as_ref()
            .and_then(|value| value.get("explosions"))
            .cloned()
            .unwrap_or_else(|| J::Arr(Vec::new())),
    };
    let fields = vec![
        ("flight_duration".to_string(), J::Num(f64::from(flight))),
        ("explosions".to_string(), explosions),
    ];
    item.components
        .insert(COMPONENT.to_string(), render_json_text(&J::Obj(fields)));
}

/// `SetFireworkExplosionFunction`: each of `shape`, `colors`, `fade_colors`,
/// `trail` and `twinkle` is optional, and a missing side keeps the stack's
/// current `minecraft:firework_explosion` value.
fn set_firework_explosion(item: &mut LootItem, function: &J) {
    const COMPONENT: &str = "minecraft:firework_explosion";
    let existing = component_json(item, COMPONENT);
    let mut fields: Vec<(String, J)> = Vec::new();
    for (key, default) in [
        ("shape", J::Str("small_ball".to_string())),
        ("colors", J::Arr(Vec::new())),
        ("fade_colors", J::Arr(Vec::new())),
        ("trail", J::Num(0.0)),
        ("twinkle", J::Num(0.0)),
    ] {
        let value = function
            .get(key)
            .or_else(|| existing.as_ref().and_then(|held| held.get(key)))
            .cloned()
            .unwrap_or(default);
        fields.push((key.to_string(), value));
    }
    item.components
        .insert(COMPONENT.to_string(), render_json_text(&J::Obj(fields)));
}

/// The layer list of a `set_banner_pattern` `patterns` value. Vanilla's field is
/// a `BannerPatternLayers`, whose only member is the layer list, so the codec
/// spelling is `{layers:[…]}`; a pack that writes the bare list is accepted too
/// because that is what the 1.21.1 codec's `ListCodec` body amounts to.
fn banner_layers(value: Option<&J>) -> Vec<J> {
    let Some(value) = value else {
        return Vec::new();
    };
    match value {
        J::Arr(list) => list.clone(),
        J::Obj(_) => jarr(value, "layers").cloned().unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// `SetBannerPatternFunction`: `patterns` replaces the stack's
/// `minecraft:banner_patterns` layer list, or, with `append:true`, extends it.
fn set_banner_pattern(item: &mut LootItem, function: &J) {
    const COMPONENT: &str = "minecraft:banner_patterns";
    let layers = banner_layers(function.get("patterns"));
    let merged = if jbool(function, "append", false) {
        let mut held = component_json(item, COMPONENT)
            .map(|value| banner_layers(Some(&value)))
            .unwrap_or_default();
        held.extend(layers);
        held
    } else {
        layers
    };
    let payload = J::Obj(vec![("layers".to_string(), J::Arr(merged))]);
    item.components
        .insert(COMPONENT.to_string(), render_json_text(&payload));
}

/// `SetBookCoverFunction`: it rewrites `title`, `author` and `generation` on a
/// `minecraft:written_book_content` the stack already carries, and is a no-op on
/// a stack without one (`WrittenBookContent` is never created from nothing).
fn set_book_cover(item: &mut LootItem, function: &J) {
    const COMPONENT: &str = "minecraft:written_book_content";
    let Some(existing) = component_json(item, COMPONENT) else {
        return;
    };
    let J::Obj(mut fields) = existing else {
        return;
    };
    for key in ["title", "author", "generation"] {
        let Some(value) = function.get(key) else {
            continue;
        };
        match fields.iter_mut().find(|(held, _)| held == key) {
            Some((_, slot)) => *slot = value.clone(),
            None => fields.push((key.to_string(), value.clone())),
        }
    }
    item.components
        .insert(COMPONENT.to_string(), render_json_text(&J::Obj(fields)));
}

/// `SetWritableBookPagesFunction` / `SetWrittenBookPagesFunction`. The writable
/// form replaces `minecraft:writable_book_content`'s `pages`; the written form
/// rewrites `pages` inside the existing `minecraft:written_book_content` and
/// keeps its title, author, generation and resolved flag.
fn set_book_pages(item: &mut LootItem, function: &J, writable: bool) {
    let pages = jarr(function, "pages").cloned().unwrap_or_default();
    if writable {
        const COMPONENT: &str = "minecraft:writable_book_content";
        let existing = component_json(item, COMPONENT)
            .and_then(|value| jarr(&value, "pages").cloned())
            .unwrap_or_default();
        let merged = list_operation(function, existing, pages);
        let payload = J::Obj(vec![("pages".to_string(), J::Arr(merged))]);
        item.components
            .insert(COMPONENT.to_string(), render_json_text(&payload));
        return;
    }
    const COMPONENT: &str = "minecraft:written_book_content";
    let Some(existing) = component_json(item, COMPONENT) else {
        return;
    };
    let J::Obj(mut fields) = existing else {
        return;
    };
    let held = fields
        .iter()
        .find(|(key, _)| key == "pages")
        .and_then(|(_, value)| value.as_arr().cloned())
        .unwrap_or_default();
    let merged = list_operation(function, held, pages);
    match fields.iter_mut().find(|(key, _)| key == "pages") {
        Some((_, slot)) => *slot = J::Arr(merged),
        None => fields.push(("pages".to_string(), J::Arr(merged))),
    }
    item.components
        .insert(COMPONENT.to_string(), render_json_text(&J::Obj(fields)));
}

/// Normalize a resource id the way the loot JSON codec does: a bare path is
/// `minecraft:`. Datapack holders may spell either form.

pub fn expand_item_tag_members(host: &LootHost, members: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for member in members {
        match member.strip_prefix('#') {
            Some(tag) => out.extend((host.item_tag_members)(tag)),
            None => out.push(loot_id(member)),
        }
    }
    out
}

pub fn expand_enchantment_tag_members(host: &LootHost, members: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for member in members {
        match member.strip_prefix('#') {
            Some(tag) => out.extend((host.enchantment_tag_members)(tag)),
            None => out.push(loot_id(member)),
        }
    }
    out
}

/// Production enchantment fact resolver. A datapack `/reload` bumps the
/// content revision, so the cache follows the published registry instead of
/// pinning the first pack set. Misses are not cached: a bare test tree that
/// loads its pack later must be able to resolve the same id.

pub fn loot_enchantment_options(options: Option<&J>, res: &LootResolvers<'_>) -> Vec<String> {
    let Some(options) = options else {
        return (res.all_enchantments)();
    };
    let mut out = Vec::new();
    collect_enchantment_options(options, res, &mut out);
    out
}

fn collect_enchantment_options(value: &J, res: &LootResolvers<'_>, out: &mut Vec<String>) {
    match value {
        J::Str(id) => match id.strip_prefix('#') {
            Some(tag) => out.extend((res.enchantment_tag)(tag)),
            None => out.push(loot_id(id)),
        },
        J::Arr(items) => {
            for item in items {
                collect_enchantment_options(item, res, out);
            }
        }
        _ => {}
    }
}

fn enchantment_cost((base, per_level): (i32, i32), level: i32) -> i32 {
    base.wrapping_add(per_level.wrapping_mul(level.saturating_sub(1)))
}

/// `EnchantmentHelper.selectEnchantment`'s level expansion: two bounded
/// enchantability draws, the `(nextFloat + nextFloat - 1) * 0.15` spread and
/// Java `Math.round`. `Lcg::next_bound(1)` still consumes a draw, matching
/// `Random.nextInt(1)`.
pub fn enchantment_power(rng: &mut Lcg, levels: i32, enchantability: i32) -> i32 {
    let bound = enchantability / 4 + 1;
    let level = levels
        .wrapping_add(1)
        .wrapping_add(rng.next_bound(bound))
        .wrapping_add(rng.next_bound(bound));
    let spread = (rng.next_f32() + rng.next_f32() - 1.0) * 0.15;
    let level = level as f32;
    (level + level * spread).round().max(1.0) as i32
}

/// `EnchantmentHelper.getAvailableEnchantmentResults`: for each option in
/// order, the highest level whose `[min_cost, max_cost]` contains `power`.
/// Books skip the `isPrimaryItem` filter entirely.
pub fn enchantment_candidates(
    host: &LootHost,
    item: &LootItem,
    is_book: bool,
    power: i32,
    options: &[String],
    res: &LootResolvers<'_>,
) -> Vec<(String, i32, i32)> {
    let target = loot_id(&item.item);
    let mut out = Vec::new();
    for id in options {
        let Some(fact) = (res.enchantment)(id) else {
            remember_missing_loot_enchantment(host, id);
            continue;
        };
        if !is_book && !fact.is_primary(&target) {
            continue;
        }
        for level in (1..=fact.max_level).rev() {
            if power >= enchantment_cost(fact.min_cost, level)
                && power <= enchantment_cost(fact.max_cost, level)
            {
                out.push((id.clone(), level, fact.weight));
                break;
            }
        }
    }
    out
}

/// `WeightedRandom.getRandomItem`: one `nextInt(totalWeight)` even when a
/// single candidate remains, then the subtract walk. A non-positive total
/// weight yields no pick and consumes nothing, as in vanilla.
pub fn weighted_enchantment_pick(
    rng: &mut Lcg,
    candidates: &[(String, i32, i32)],
) -> Option<(String, i32)> {
    let total: i64 = candidates.iter().map(|(_, _, weight)| i64::from(*weight)).sum();
    if total <= 0 {
        return None;
    }
    let total = i32::try_from(total).unwrap_or(i32::MAX);
    let mut draw = rng.next_bound(total);
    for (id, level, weight) in candidates {
        draw -= *weight;
        if draw < 0 {
            return Some((id.clone(), *level));
        }
    }
    None
}

/// `Enchantment.areCompatible`: different ids and neither `exclusive_set`
/// names the other.
pub fn enchantments_compatible(
    host: &LootHost,
    a: &str,
    b: &str,
    res: &LootResolvers<'_>,
) -> bool {
    if a == b {
        return false;
    }
    let (Some(left), Some(right)) = ((res.enchantment)(a), (res.enchantment)(b)) else {
        remember_missing_loot_enchantment(host, if (res.enchantment)(a).is_none() { a } else { b });
        return false;
    };
    !left.exclusive_set.iter().any(|id| id.as_str() == b)
        && !right.exclusive_set.iter().any(|id| id.as_str() == a)
}

pub fn select_enchantments(
    host: &LootHost,
    item: &LootItem,
    levels: i32,
    options: &[String],
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) -> Vec<(String, i32)> {
    let enchantability = (res.item_enchantability)(&item.item);
    if enchantability <= 0 {
        return Vec::new();
    }
    let is_book = item.item.strip_prefix("minecraft:").unwrap_or(item.item.as_str()) == "book";
    let mut power = enchantment_power(rng, levels, enchantability);
    let mut candidates = enchantment_candidates(host, item, is_book, power, options, res);
    let mut selected = Vec::new();
    if candidates.is_empty() {
        return selected;
    }
    if let Some(pick) = weighted_enchantment_pick(rng, &candidates) {
        selected.push(pick);
    }
    while rng.next_bound(50) <= power {
        if let Some((last, _)) = selected.last() {
            let last = last.clone();
            candidates.retain(|(id, _, _)| enchantments_compatible(host, &last, id, res));
        }
        if candidates.is_empty() {
            break;
        }
        if let Some(pick) = weighted_enchantment_pick(rng, &candidates) {
            selected.push(pick);
        }
        power /= 2;
    }
    selected
}

/// `EnchantmentHelper.getComponentType`: enchanted books store their
/// enchantments under `stored_enchantments`, every other stack under
/// `enchantments`.
fn enchantment_level_component(item: &str) -> &'static str {
    if item.strip_prefix("minecraft:").unwrap_or(item) == "enchanted_book" {
        "minecraft:stored_enchantments"
    } else {
        "minecraft:enchantments"
    }
}

fn merge_enchantment_level(levels: &mut BTreeMap<String, i32>, id: &str, level: i32) -> i32 {
    let entry = levels.entry(id.to_string()).or_insert(0);
    *entry = (*entry).max(level).min(255);
    *entry
}

/// `ItemStack.enchant` / `ItemEnchantments.Mutable.upgrade`: merge into the
/// target component with `max(existing, new)` and the 255 clamp. The component
/// map is the authoritative multi-enchantment transport; the single
/// `enchantment` field stays in sync for the legacy container-entry path.
pub fn stack_enchant(item: &mut LootItem, id: &str, level: i32) {
    stack_enchant_level(item, id, level, true);
}

/// `SetEnchantmentsFunction`'s `ItemEnchantments.Mutable.set`: replace the
/// entry's level instead of upgrading it, then write the same component.
fn stack_set_enchantment(item: &mut LootItem, id: &str, level: i32) {
    stack_enchant_level(item, id, level, false);
}

/// Shared component write for the two enchantment functions. `upgrade` selects
/// `ItemEnchantments.Mutable.upgrade` (`enchant_randomly`, max) versus `set`
/// (`set_enchantments`, replace).
fn stack_enchant_level(item: &mut LootItem, id: &str, level: i32, upgrade: bool) {
    let id = loot_id(id);
    let component = enchantment_level_component(&item.item);
    let mut levels = BTreeMap::new();
    let mut show_in_tooltip = true;
    if let Some(value) = item
        .components
        .get(component)
        .and_then(|raw| jparse(raw.as_bytes()))
    {
        show_in_tooltip = jbool(&value, "show_in_tooltip", true);
        let levels_value = value.get("levels").unwrap_or(&value);
        if let J::Obj(pairs) = levels_value {
            for (name, existing) in pairs {
                if let J::Num(_) = existing {
                    levels.insert(loot_id(name), existing.num() as i32);
                }
            }
        }
    }
    if let Some((name, existing)) = item.enchantment.take() {
        if upgrade {
            merge_enchantment_level(&mut levels, &loot_id(&name), existing);
        } else {
            levels.insert(loot_id(&name), existing);
        }
    }
    let effective = if upgrade {
        merge_enchantment_level(&mut levels, &id, level)
    } else {
        let level = level.clamp(0, 255);
        levels.insert(id.clone(), level);
        level
    };
    let levels = J::Obj(
        levels
            .into_iter()
            .map(|(id, level)| (id, J::Num(f64::from(level))))
            .collect(),
    );
    let mut fields = vec![("levels".to_string(), levels)];
    if !show_in_tooltip {
        fields.push(("show_in_tooltip".to_string(), J::Num(0.0)));
    }
    item.components.insert(
        component.to_string(),
        render_json_text(&J::Obj(fields)),
    );
    item.enchantment = Some((id, effective));
}

/// `EnchantRandomlyFunction.run`: option resolution, non-book compatibility
/// filter, one uniform pick, one `Mth.nextInt(1, max_level)` draw, then book
/// conversion and merge. An empty option set warns and returns the stack with
/// no further RNG.
pub fn enchant_randomly(
    host: &LootHost,
    item: &mut LootItem,
    function: &J,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) {
    let is_book = item.item.strip_prefix("minecraft:").unwrap_or(item.item.as_str()) == "book";
    let only_compatible = !is_book && jbool(function, "only_compatible", true);
    let mut options = loot_enchantment_options(function.get("options"), res);
    if only_compatible {
        let target = loot_id(&item.item);
        options.retain(|id| match (res.enchantment)(id) {
            Some(fact) => fact.supports(&target),
            None => {
                remember_missing_loot_enchantment(host, id);
                false
            }
        });
    }
    if options.is_empty() {
        return;
    }
    let pick = &options[rng.next_bound(options.len() as i32) as usize];
    let Some(fact) = (res.enchantment)(pick) else {
        remember_missing_loot_enchantment(host, pick);
        return;
    };
    let level = mth_next_int(rng, 1, fact.max_level);
    if is_book {
        item.item = "minecraft:enchanted_book".to_string();
    }
    stack_enchant(item, pick, level);
}

/// `EnchantWithLevelsFunction.run` -> `EnchantmentHelper.enchantItem`: the
/// levels provider draws first, then the item enchantability drives level
/// expansion, weighted selection, the compatibility loop and book conversion
/// (which happens even when nothing was selected).
pub fn enchant_with_levels(
    host: &LootHost,
    item: &mut LootItem,
    function: &J,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) {
    let levels = number_i32(function.get("levels"), rng, 0);
    let options = loot_enchantment_options(function.get("options"), res);
    let selected = select_enchantments(host, item, levels, &options, rng, res);
    if item.item.strip_prefix("minecraft:").unwrap_or(item.item.as_str()) == "book" {
        item.item = "minecraft:enchanted_book".to_string();
    }
    for (id, level) in selected {
        stack_enchant(item, &id, level);
    }
}

/// The resolver set every producer rolls with: datapack/mount item tags,
/// recipe-backed smelting, item-facts durability, and the enchantment registry.
///
/// `pub(crate)` so the container fill and the mod GLM table roller reuse this
/// exact set instead of assembling their own tag/smelt callbacks — two resolvers
/// for one document is how a producer silently disagrees with the evaluator.

pub fn apply_functions(
    host: &LootHost,
    item: &mut LootItem,
    functions: Option<&J>,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) {
    let Some(list) = functions.and_then(J::as_arr) else {
        return;
    };
    for function in list {
        apply_gated_function(host, item, function, ctx, rng, res);
    }
}

/// One function behind its own `conditions` gate. Every path that applies a
/// function document — a pool's `functions` array, `sequence`, `filtered`,
/// `reference`, `/item modify` — goes through here, so a `conditions` list can
/// never be honored by one caller and skipped by another.
fn apply_gated_function(host: &LootHost, 
    item: &mut LootItem,
    function: &J,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) {
    if !conditions_pass(host, function.get("conditions"), ctx, rng, res) {
        return;
    }
    apply_one_function(host, item, function, ctx, rng, res);
}

/// `LootItemFunctions.ROOT_CODEC`: a single function object, or the list form
/// that `SequenceFunction`'s codec alternative turns into one sequence. Every
/// document-shaped entry point (`/item modify`, `filtered.modifier`,
/// `reference`, a `sequence` member) accepts both spellings because vanilla's
/// own codec does.
fn apply_modifier_document(host: &LootHost, 
    item: &mut LootItem,
    document: &J,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) {
    match document {
        J::Obj(_) => apply_gated_function(host, item, document, ctx, rng, res),
        J::Arr(list) => {
            for function in list {
                apply_gated_function(host, item, function, ctx, rng, res);
            }
        }
        _ => remember_unregistered_loot_type(host, "item_modifier:<not a function document>"),
    }
}

/// Apply one `data/<ns>/item_modifier/*.json` body to `item`. Returns `false`
/// when the body is not JSON at all, so `/item modify` can refuse the id
/// instead of silently leaving the stack untouched.
pub fn apply_item_modifier_json(host: &LootHost, 
    body: &str,
    item: &mut LootItem,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) -> bool {
    let Some(document) = jparse(body.as_bytes()) else {
        return false;
    };
    apply_modifier_document(host, item, &document, ctx, rng, res);
    true
}

/// Apply the item modifier `id` names. `None` means no enabled pack defines it,
/// which is the one case `/item modify` reports as an unknown modifier; a
/// modifier that exists but does not parse applies nothing and answers
/// `Some(false)`.
pub fn apply_item_modifier(host: &LootHost, 
    id: &str,
    item: &mut LootItem,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) -> Option<bool> {
    let body = item_modifier_body(host, id)?;
    Some(apply_item_modifier_json(host, &body, item, ctx, rng, res))
}

/// `FunctionReference`: the body of the item modifier `name` names, one level
/// into a `reference`, behind the shared cycle guard.
fn apply_referenced_modifier(host: &LootHost, 
    name: &str,
    item: &mut LootItem,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) {
    let key = loot_id(name);
    let _ = with_reference_frame(host, format!("item_modifier:{key}"), || {
        match item_modifier_body(host, &key).and_then(|body| jparse(body.as_bytes())) {
            Some(document) => apply_modifier_document(host, item, &document, ctx, rng, res),
            None => remember_unregistered_loot_type(host, &format!("item_modifier:{key}")),
        }
    });
}
