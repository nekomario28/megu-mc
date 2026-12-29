// SPDX-License-Identifier: LGPL-3.0-or-later
//! Loot-table condition evaluation extracted from `src/chest_loot.rs`.

use super::*;
use std::collections::BTreeMap;

fn flag_matches(flags: &J, key: &str, actual: bool) -> bool {
    match flags.get(key) {
        None => true,
        Some(J::Num(n)) => (*n != 0.0) == actual,
        Some(J::Str(s)) => (s == "true") == actual,
        _ => true,
    }
}

/// `#minecraft:skeletons` entity-type tag, the only entity tag the 1.21.1
/// loot tables query through `entity_properties`.
const ENTITY_TYPE_SKELETONS: &[&str] = &[
    "minecraft:skeleton",
    "minecraft:stray",
    "minecraft:wither_skeleton",
    "minecraft:bogged",
];

/// Enchantment tag `#minecraft:smelts_loot` (fire aspect) used by the
/// `equipment.mainhand` predicate on cooked-drop functions. This is only the
/// fallback for a checkout with no mounted vanilla pack; a loaded
/// `tags/enchantment` entry wins.
pub const ENCHANTMENT_SMELTS_LOOT: &[&str] = &["minecraft:fire_aspect", "fire_aspect"];

/// One line the first time a loot tag needs the pinned table because no enabled
/// pack defines that registry category. Mounted pack data is authoritative;
/// this makes the fallback visible instead of silently approximating it.
fn note_pinned_tag_fallback(category: &str, tag: &str) {
    static ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    if ONCE.set(()).is_ok() {
        eprintln!(
            "megu-server: loot tag {tag} ({category}) resolved from the pinned 1.21.1 table \
             because no enabled pack defines it; mount `datapacks/vanilla` for the \
             authoritative tag"
        );
    }
}

/// A `#tag` expansion: the mounted pack's members when the pack defines the tag
/// (an empty loaded tag stays authoritative and empty), otherwise the pinned
/// 1.21.1 list the vanilla tables need, logged once as a fallback.
pub fn tag_members_or_pinned(
    host: &LootHost,
    category: &str,
    tag: &str,
    pinned: &'static [&'static str],
) -> Vec<String> {
    let id = dp_norm_id(tag);
    if let Some(members) = (host.tag_members_loaded)(category, &id) {
        return members;
    }
    if pinned.is_empty() {
        return Vec::new();
    }
    note_pinned_tag_fallback(category, &id);
    pinned.iter().map(|member| (*member).to_string()).collect()
}

/// Enchantment id sets the 1.21.1 tables name by tag instead of by id. A loaded
/// `tags/enchantment` entry is expanded through the pack; only a packless
/// checkout falls back to the pinned `#minecraft:smelts_loot` member.
pub(crate) fn enchantment_tag_members(host: &LootHost, tag: &str) -> Vec<String> {
    let id = dp_norm_id(tag);
    let pinned = match id.as_str() {
        "minecraft:smelts_loot" => ENCHANTMENT_SMELTS_LOOT,
        _ => &[][..],
    };
    tag_members_or_pinned(host, "enchantment", &id, pinned)
}

/// Instrument tags `set_instrument` can name. Goat horns are the only vanilla
/// loot item carrying an instrument component, and both tag halves are
/// declared by `data/minecraft/tags/instrument/*.json`. The pinned lists are
/// only the no-pack fallback; a mounted `tags/instrument` tag is expanded.
pub const REGULAR_GOAT_HORNS: &[&str] = &[
    "minecraft:ponder_goat_horn",
    "minecraft:sing_goat_horn",
    "minecraft:seek_goat_horn",
    "minecraft:feel_goat_horn",
];
const SCREAMING_GOAT_HORNS: &[&str] = &[
    "minecraft:admire_goat_horn",
    "minecraft:call_goat_horn",
    "minecraft:yearn_goat_horn",
    "minecraft:dream_goat_horn",
];

pub(crate) fn instrument_tag_members(host: &LootHost, tag: &str) -> Vec<String> {
    let id = dp_norm_id(tag);
    let pinned = match id.as_str() {
        "minecraft:regular_goat_horns" => REGULAR_GOAT_HORNS,
        "minecraft:screaming_goat_horns" => SCREAMING_GOAT_HORNS,
        _ => &[][..],
    };
    tag_members_or_pinned(host, "instrument", &id, pinned)
}

/// Registry holder id (registry id + 1) for an instrument id the
/// `set_instrument` tags name, so the stack materializer can write the same
/// `Holder<Instrument>` the component wire carries. The order comes from the
/// pinned instrument registry in `assets/item_facts_1211.json`, not from the
/// tag list order: a pack may order or extend a tag freely, while the holder
/// id is the registry raw id.
pub fn instrument_holder_id(host: &LootHost, name: &str) -> Option<i64> {
    (host.instrument_registry_id)(name).map(|id| id + 1)
}

/// Expand an `ItemPredicate`/`HolderSet` style value — one id, one `#tag`, or a
/// list of either — into the ids it names.
pub(crate) fn id_set_members(host: &LootHost, value: &J, tag_members: fn(&LootHost, &str) -> Vec<String>) -> Vec<String> {
    fn extend(host: &LootHost, value: &J, tag_members: fn(&LootHost, &str) -> Vec<String>, out: &mut Vec<String>) {
        match value {
            J::Str(id) => match id.strip_prefix('#') {
                Some(tag) => out.extend(tag_members(host, tag)),
                None => out.push(id.clone()),
            },
            J::Arr(items) => items.iter().for_each(|item| extend(host, item, tag_members, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    extend(host, value, tag_members, &mut out);
    out
}

/// `MinMaxBounds.Ints`-style bounds: a bare value, or `{min,max}` where either
/// side may be absent. `default_min` is the lower bound used when `min` is
/// missing, which is what keeps an absent `levels` from matching level 0 for a
/// predicate that only means "has this enchantment".
pub(crate) fn int_bounds_hold(bounds: Option<&J>, actual: i32, default_min: i32) -> bool {
    match bounds {
        None => actual >= default_min,
        Some(J::Num(n)) => actual == *n as i32,
        Some(bounds) => {
            let min = jnum(bounds, "min").map_or(default_min, |v| v as i32);
            let max = jnum(bounds, "max").map_or(i32::MAX, |v| v as i32);
            actual >= min && actual <= max
        }
    }
}

/// One-time note that an `entity_properties` flag had no fact behind it.
fn note_unproven_entity_flag(host: &LootHost, key: &str) {
    if (host.diag_note_once)("loot_unproven_entity_flag", key, usize::MAX) {
        eprintln!(
            "megu-server: loot: `entity_properties` flag `{key}` is not provable for this \
             context's `this` entity; the predicate fails closed"
        );
    }
}

/// Match an entity `type` predicate value: a plain id or a `#`-prefixed tag.
/// Unknown tags and absent context fail closed.
fn entity_type_matches(host: &LootHost, expected: &str, actual: Option<&str>) -> bool {
    let Some(actual) = actual else {
        return false;
    };
    if let Some(tag) = expected.strip_prefix('#') {
        let id = dp_norm_id(tag);
        let pinned = match id.as_str() {
            "minecraft:skeletons" => ENTITY_TYPE_SKELETONS,
            _ => return false,
        };
        tag_members_or_pinned(host, "entity_type", &id, pinned)
            .iter()
            .any(|member| member == actual)
    } else {
        expected == actual
    }
}

/// `predicate.type_specific`: slime `size`, fishing-hook `in_open_water` and
/// raider `is_captain` are the only type-specific keys the 1.21.1 tables use.
fn type_specific_matches(host: &LootHost, specific: &J, ctx: &LootContext, this_type: Option<&str>) -> bool {
    if let Some(expected) = specific.get("type") {
        if !entity_type_matches(host, expected.str(), this_type) {
            return false;
        }
    }
    if let Some(size) = specific.get("size") {
        let Some(actual) = ctx.this_entity_size else {
            return false;
        };
        let ok = match size {
            J::Num(n) => actual == *n as i32,
            J::Obj(_) => {
                let min = jint(size, "min", i32::MIN);
                let max = jint(size, "max", i32::MAX);
                actual >= min && actual <= max
            }
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    if let Some(want) = specific.get("in_open_water") {
        let want = match want {
            J::Num(n) => *n != 0.0,
            J::Str(s) => s == "true",
            _ => false,
        };
        if ctx.this_in_open_water != want {
            return false;
        }
    }
    if let Some(want) = specific.get("is_captain") {
        let want = match want {
            J::Num(n) => *n != 0.0,
            J::Str(s) => s == "true",
            _ => false,
        };
        if ctx.this_is_captain != want {
            return false;
        }
    }
    true
}

/// `predicate.equipment.mainhand`: the selected participant holds an item whose
/// enchantments satisfy the nested item predicate. `levels` is that
/// participant's equipment enchantment map; `None` means the participant is not
/// a living entity (a projectile direct attacker), which is exactly vanilla's
/// `EntityPredicate` answering every equipment predicate `false`. Only the
/// `minecraft:enchantments` tag form used by `#minecraft:smelts_loot` is
/// evaluated; anything else fails closed.
fn equipment_matches(host: &LootHost, equipment: &J, levels: Option<&BTreeMap<String, i32>>) -> bool {
    let Some(levels) = levels else {
        return false;
    };
    let Some(mainhand) = equipment.get("mainhand") else {
        return false;
    };
    let Some(predicates) = mainhand.get("predicates") else {
        return true;
    };
    for (key, expected) in match predicates {
        J::Obj(fields) => fields.iter(),
        _ => return false,
    } {
        if key.as_str() != "minecraft:enchantments" {
            return false;
        }
        let Some(list) = expected.as_arr() else {
            return false;
        };
        for entry in list {
            let Some(wanted) = entry.get("enchantments") else {
                continue;
            };
            let Some(tag) = wanted.str().strip_prefix('#') else {
                return false;
            };
            let members = enchantment_tag_members(host, tag);
            if members.is_empty() {
                return false;
            }
            let has = members.iter().any(|member| {
                let bare = member.strip_prefix("minecraft:").unwrap_or(member);
                levels
                    .get(member)
                    .or_else(|| levels.get(bare))
                    .is_some_and(|level| *level > 0)
            });
            if !has {
                return false;
            }
        }
    }
    true
}

/// `minecraft:entity_properties`: evaluates the `flags`, `type`,
/// `type_specific` and `equipment` predicates the 1.21.1 tables use. `entity`
/// selects `this`, the killer (`attacker`) or the projectile/explosion entity
/// (`direct_attacker`); type predicates read the matching context field, and
/// keys without context fail closed.
fn entity_properties(host: &LootHost, condition: &J, ctx: &LootContext) -> bool {
    let entity = jstr(condition, "entity").unwrap_or_else(|| "this".to_string());
    let Some(predicate) = condition.get("predicate") else {
        return false;
    };
    let this_side = entity == "this";
    if let Some(flags) = predicate.get("flags") {
        for key in ["is_on_fire", "is_baby"] {
            if flags.get(key).is_some()
                && this_side
                && ctx.unproven_entity_flags.iter().any(|held| held == key)
            {
                note_unproven_entity_flag(host, key);
                return false;
            }
        }
        let (on_fire, is_baby) = if this_side {
            (ctx.this_on_fire, ctx.this_is_baby)
        } else {
            (ctx.attacker_on_fire, ctx.attacker_is_baby)
        };
        if !(flag_matches(flags, "is_on_fire", on_fire)
            && flag_matches(flags, "is_baby", is_baby))
        {
            return false;
        }
    }
    if let Some(expected) = predicate.get("type") {
        let actual = if this_side {
            ctx.this_entity_type.as_deref()
        } else if entity == "direct_attacker" {
            ctx.direct_attacker_entity_type.as_deref()
        } else {
            ctx.attacker_entity_type.as_deref()
        };
        if !entity_type_matches(host, expected.str(), actual) {
            return false;
        }
    }
    if let Some(specific) = predicate.get("type_specific") {
        if !type_specific_matches(host, specific, ctx, ctx.this_entity_type.as_deref()) {
            return false;
        }
    }
    if let Some(equipment) = predicate.get("equipment") {
        // The selected participant owns the equipment predicate. `attacker`
        // reads the killer's recorded equipment levels; `direct_attacker` reads
        // the direct entity's row, which a projectile leaves `None`.
        let participant = if this_side {
            None
        } else if entity == "direct_attacker" {
            ctx.direct_attacker_equipment.as_ref()
        } else {
            Some(&ctx.enchantments)
        };
        if !equipment_matches(host, equipment, participant) {
            return false;
        }
    }
    true
}

/// `DamageSourcePredicate`'s entity sub-predicate (`source_entity` /
/// `direct_entity`): only the `type` key — the one slime/magma cube's
/// frog-eaten arm uses — is evaluated; every other key needs item/flag context
/// a damage source does not carry here and fails closed.
///
/// `type_specific` (the frog-variant gate on the magma cube `froglight` pools)
/// needs the participant's variant state, which no damage-source fact carries
/// yet. That is a fail-closed gap with real vanilla loot behind it, so say so
/// once instead of silently never dropping a froglight.
fn damage_source_entity_matches(host: &LootHost, predicate: &J, actual: Option<&str>) -> bool {
    for (key, value) in match predicate {
        J::Obj(fields) => fields.iter(),
        _ => return false,
    } {
        if key.as_str() == "type_specific" {
            note_damage_source_type_specific_missing();
            return false;
        }
        if key.as_str() != "type" || !entity_type_matches(host, value.str(), actual) {
            return false;
        }
    }
    true
}

/// One-time note for the `type_specific` damage-source gap above.
fn note_damage_source_type_specific_missing() {
    static ONCE: OnceLock<()> = OnceLock::new();
    if ONCE.set(()).is_ok() {
        eprintln!(
            "megu-server: loot: `damage_source_properties` `type_specific` needs entity variant \
             state this loot context does not carry; the frog-variant magma cube froglight pools \
             fail closed"
        );
    }
}

/// `minecraft:damage_source_properties`: the 1.21.1 tables query the
/// `minecraft:is_lightning` damage-source tag (turtle defeat) and the
/// `source_entity`/`direct_entity` type predicates (frog-eaten slime/magma
/// cube). The entity sides read the same context fields `entity_properties`
/// uses: `attacker` is `DamageSource.getEntity()`, `direct_attacker`
/// `getDirectEntity()`. A missing type fails the predicate closed.
fn damage_source_properties(host: &LootHost, condition: &J, ctx: &LootContext) -> bool {
    let Some(predicate) = condition.get("predicate") else {
        return false;
    };
    if let Some(source_entity) = predicate.get("source_entity") {
        if !damage_source_entity_matches(host, source_entity, ctx.attacker_entity_type.as_deref()) {
            return false;
        }
    }
    if let Some(direct_entity) = predicate.get("direct_entity") {
        if !damage_source_entity_matches(
            host,
            direct_entity,
            ctx.direct_attacker_entity_type.as_deref(),
        ) {
            return false;
        }
    }
    for tag in predicate
        .get("tags")
        .and_then(J::as_arr)
        .map(|v| v.as_slice())
        .unwrap_or(&[])
    {
        if tag.get("id").map(J::str) == Some("minecraft:is_lightning") {
            let expected = match tag.get("expected") {
                Some(J::Num(n)) => *n != 0.0,
                Some(J::Str(s)) => s == "true",
                _ => true,
            };
            if ctx.damage_source_is_lightning != expected {
                return false;
            }
        }
    }
    true
}

/// `location_check` `predicate.block` (`BlockPredicate`): `blocks` names the
/// block id or a list of them (`#`-tags need a block-tag resolver this module
/// does not carry, so they fail closed — the vanilla block tables using this
/// predicate name plain ids), and `state` lists the properties the block at
/// the offset must carry. An absent `blocks` matches any block.
fn location_block_matches(block_pred: &J, condition: &J, ctx: &LootContext) -> bool {
    if block_pred.get("blocks").is_some_and(names_block_tag) {
        // A `#tag` needs the block-tag registry, which a loot roll's context
        // does not carry; recorded once so a pack that relies on one is visible
        // instead of silently never matching.
        note_block_predicate_tag_missing();
    }
    let offset = (
        jint(condition, "offsetX", 0),
        jint(condition, "offsetY", 0),
        jint(condition, "offsetZ", 0),
    );
    let Some((block_id, properties)) = ctx.location_blocks.get(&offset) else {
        return false;
    };
    let id_matches = match block_pred.get("blocks") {
        None => true,
        Some(J::Str(id)) => !id.starts_with('#') && id == block_id,
        Some(J::Arr(list)) => list.iter().any(|value| {
            matches!(value, J::Str(id) if !id.starts_with('#') && id == block_id)
        }),
        _ => false,
    };
    if !id_matches {
        return false;
    }
    let Some(state) = block_pred.get("state") else {
        return true;
    };
    let J::Obj(entries) = state else {
        return false;
    };
    entries.iter().all(|(name, allowed)| {
        properties
            .get(name)
            .is_some_and(|actual| state_value_matches(allowed, actual))
    })
}

/// Whether a `BlockPredicate.blocks` value names a `#tag` instead of plain ids.
fn names_block_tag(blocks: &J) -> bool {
    match blocks {
        J::Str(id) => id.starts_with('#'),
        J::Arr(list) => list.iter().any(names_block_tag),
        _ => false,
    }
}

/// One-time note for a `location_check` block tag this context cannot expand.
fn note_block_predicate_tag_missing() {
    static ONCE: OnceLock<()> = OnceLock::new();
    if ONCE.set(()).is_ok() {
        eprintln!(
            "megu-server: loot: `location_check` names a `#block` tag, and this loot context \
             carries no block-tag registry; the predicate fails closed"
        );
    }
}

/// `minecraft:location_check`: block loot tables (tall grass, large fern)
/// probe the block one cell up/down for the matching `half`; container loot
/// only queries the `biomes` list (fishing junk bamboo in jungle biomes).
/// Without the probed block or biome in context it fails closed.
fn location_check(condition: &J, ctx: &LootContext) -> bool {
    let Some(predicate) = condition.get("predicate") else {
        return false;
    };
    if let Some(block_pred) = predicate.get("block") {
        return location_block_matches(block_pred, condition, ctx);
    }
    let Some(biomes) = predicate.get("biomes").and_then(J::as_arr) else {
        return true;
    };
    let Some(biome) = ctx.biome.as_deref() else {
        return false;
    };
    biomes.iter().any(|entry| entry.str() == biome)
}

/// `minecraft:survives_explosion`: outside an explosion (`EXPLOSION_RADIUS`
/// absent) the drop always survives; inside one it survives at `1 / radius`
/// odds, which is the ratio `SurvivesExplosionCondition` draws. Java float
/// division is used directly so a zero radius behaves like `1.0F / 0.0F`.
fn survives_explosion(ctx: &LootContext, rng: &mut Lcg) -> bool {
    match ctx.explosion_radius {
        None => true,
        Some(radius) => rng.next_f32() <= 1.0 / radius,
    }
}

/// One `block_state_property`/`copy_state` style value test: an exact value or
/// the list of values the property accepts.
fn state_value_matches(allowed: &J, actual: &str) -> bool {
    match allowed {
        J::Str(expected) => expected == actual,
        J::Num(n) => json_number_text(*n) == actual,
        J::Arr(list) => list.iter().any(|value| state_value_matches(value, actual)),
        _ => false,
    }
}

/// `minecraft:block_state_property`: the looted block must be `block`, and
/// every listed property must equal one of its permitted values. The vanilla
/// codec requires `block`, so a context that cannot name the block fails closed
/// rather than claiming the property holds.
fn block_state_property(condition: &J, ctx: &LootContext) -> bool {
    let Some(block) = jstr(condition, "block") else {
        return false;
    };
    if ctx.block_id.as_deref() != Some(block.as_str()) {
        return false;
    }
    let Some(properties) = condition.get("properties") else {
        return true;
    };
    let J::Obj(entries) = properties else {
        return false;
    };
    entries.iter().all(|(name, allowed)| {
        ctx.block_properties
            .get(name)
            .is_some_and(|actual| state_value_matches(allowed, actual))
    })
}

/// Item-set test for an `ItemPredicate.items` value: an id, a `#tag` expanded
/// through the caller's item-tag resolver, or a list of either.
pub(crate) fn item_set_matches(items: &J, tool: &str, res: &LootResolvers<'_>) -> bool {
    match items {
        J::Str(id) => match id.strip_prefix('#') {
            Some(tag) => (res.tags)(tag).iter().any(|id| id == tool),
            None => id == tool,
        },
        J::Arr(list) => list
            .iter()
            .any(|value| item_set_matches(value, tool, res)),
        _ => false,
    }
}

/// `predicates.minecraft:enchantments`: every listed entry must be satisfied by
/// an enchantment the tool actually carries, with the entry's level bounds
/// applied (`min` absent still means "present", as an absent entry in
/// `ItemEnchantments` cannot match).
pub(crate) fn enchantments_predicate(host: &LootHost, expected: &J, ctx: &LootContext) -> bool {
    let Some(entries) = expected.as_arr() else {
        return false;
    };
    entries.iter().all(|entry| {
        let Some(wanted) = entry.get("enchantments") else {
            return false;
        };
        let members = id_set_members(host, wanted, enchantment_tag_members);
        if members.is_empty() {
            return false;
        }
        let levels = entry.get("levels");
        members
            .iter()
            .any(|id| int_bounds_hold(levels, ctx.enchantment_level(id), 1))
    })
}

/// `minecraft:match_tool`: the tool in context must satisfy the item predicate.
/// `items`, `count` (a tool is a single stack in this model) and the
/// `minecraft:enchantments` sub-predicate are evaluated; other sub-predicates
/// need item context this module does not carry and fail closed.
fn match_tool(host: &LootHost, condition: &J, ctx: &LootContext, res: &LootResolvers<'_>) -> bool {
    let Some(predicate) = condition.get("predicate") else {
        return false;
    };
    if let Some(items) = predicate.get("items") {
        let Some(tool) = ctx.tool_item.as_deref() else {
            return false;
        };
        if !item_set_matches(items, tool, res) {
            return false;
        }
    }
    if let Some(count) = predicate.get("count") {
        if !int_bounds_hold(Some(count), 1, 0) {
            return false;
        }
    }
    let Some(predicates) = predicate.get("predicates") else {
        return true;
    };
    let J::Obj(fields) = predicates else {
        return false;
    };
    fields.iter().all(|(id, expected)| {
        if id == "minecraft:enchantments" {
            enchantments_predicate(host, expected, ctx)
        } else {
            false
        }
    })
}

/// `minecraft:table_bonus`: the enchantment level indexes `chances` (clamped to
/// the last entry) and one draw decides the drop.
fn table_bonus(condition: &J, ctx: &LootContext, rng: &mut Lcg) -> bool {
    let Some(chances) = jarr(condition, "chances").filter(|list| !list.is_empty()) else {
        return false;
    };
    let level = ctx
        .enchantment_level(&jstr(condition, "enchantment").unwrap_or_default())
        .max(0) as usize;
    let chance = chances[level.min(chances.len() - 1)].num() as f32;
    rng.next_f32() < chance
}

/// `minecraft:weather_check`: `raining` and `thundering` are optional sides, and
/// a side the pack names must equal the level's state. Without a level (a pure
/// evaluator call) a named side fails closed; a condition that names no side is
/// vacuously true, as in vanilla.
fn weather_check(condition: &J, ctx: &LootContext) -> bool {
    for (key, actual) in [
        ("raining", ctx.raining),
        ("thundering", ctx.thundering),
    ] {
        let Some(expected) = condition.get(key) else {
            continue;
        };
        let expected = match expected {
            J::Num(n) => *n != 0.0,
            J::Str(s) => s == "true",
            _ => return false,
        };
        if actual != Some(expected) {
            return false;
        }
    }
    true
}

/// `minecraft:entity_scores`: the `entity` target must be in context at all
/// (`getParamOrNull` null returns `false`), and then every objective/range pair
/// must be satisfied by that entity's score. An objective the entity holds no
/// score in fails the condition, matching `Scoreboard.getPlayerScoreInfo`
/// answering `null`.
fn entity_scores(condition: &J, ctx: &LootContext) -> bool {
    let Some(scores) = condition.get("scores") else {
        return false;
    };
    let target = jstr(condition, "entity").unwrap_or_else(|| "this".to_string());
    let Some(held) = ctx.entity_scores.get(target.as_str()) else {
        return false;
    };
    let J::Obj(objectives) = scores else {
        return false;
    };
    objectives.iter().all(|(objective, range)| {
        held.get(objective)
            .is_some_and(|value| int_bounds_hold(Some(range), *value, i32::MIN))
    })
}

/// Integer number provider with the context-carrying types `value_check` can
/// name (`minecraft:score`, `minecraft:enchantment_level`) resolved against
/// [`LootContext`]. The plain providers delegate to [`number_i32`], so a
/// provider that needs no context keeps its draw sequence unchanged.
fn context_number_i32(j: Option<&J>, ctx: &LootContext, rng: &mut Lcg, level: i32) -> i32 {
    let Some(j) = j else { return 0 };
    let ty = match j {
        J::Obj(_) => jstr(j, "type").unwrap_or_default(),
        _ => return number_i32(Some(j), rng, level),
    };
    match ty.trim_start_matches("minecraft:") {
        // `ScoreboardNameProvider.getScore`: the target entity's score in the
        // named objective, 0 when it holds none.
        "score" => {
            let target = jstr(j, "target").unwrap_or_else(|| "this".to_string());
            let objective = jstr(j, "score").unwrap_or_default();
            ctx.entity_scores
                .get(target.as_str())
                .and_then(|scores| scores.get(&objective))
                .copied()
                .unwrap_or(0)
        }
        "enchantment_level" => {
            let amount = jnum(j, "amount").unwrap_or(0.0) as i32;
            amount * ctx.enchantment_level(&jstr(j, "enchantment").unwrap_or_default())
        }
        _ => number_i32(Some(j), rng, level),
    }
}

// ---------------------------------------------------------------------------
// Modded loot conditions and functions — a pluggable table instead of a silent
// `_ => false` / `_ => {}`.
// ---------------------------------------------------------------------------

/// A loot condition a mod defines (`mymod:is_cursed`): the parsed condition, the
/// evaluation context and the roll's RNG. `true` keeps the entry.

const MAX_REFERENCE_DEPTH: usize = 16;

thread_local! {
    /// The `reference` ids currently being resolved on this thread, spelled
    /// `predicate:ns:path` / `item_modifier:ns:path` so the two registries share
    /// one cycle detector.
    static REFERENCE_STACK: std::cell::RefCell<Vec<String>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Run `body` while `key` is on the reference stack. `None` means the id is
/// already being resolved (a cycle) or the nesting cap is reached; the caller
/// fails that reference closed and the drop guard restores the stack.
pub(crate) fn with_reference_frame<R>(host: &LootHost, key: String, body: impl FnOnce() -> R) -> Option<R> {
    let entered = REFERENCE_STACK.with(|stack| {
        let mut stack = stack.borrow_mut();
        if stack.len() >= MAX_REFERENCE_DEPTH || stack.contains(&key) {
            note_loot_reference_cycle(host, &key);
            return false;
        }
        stack.push(key);
        true
    });
    if !entered {
        return None;
    }
    let out = body();
    REFERENCE_STACK.with(|stack| {
        stack.borrow_mut().pop();
    });
    Some(out)
}

/// One-time-per-id note that a `reference` chain looped or nested too deep. A
/// loop is a pack bug, but it must be visible instead of evaluating to `false`
/// with no trace.
fn note_loot_reference_cycle(host: &LootHost, key: &str) {
    if (host.diag_note_once)("loot_reference_cycles", key, MAX_OBSERVED_LOOT_TYPES) {
        eprintln!(
            "megu-server: loot: `reference` cycle or `{MAX_REFERENCE_DEPTH}`-deep chain at \
             `{key}`; the reference fails closed"
        );
    }
}

/// Evaluate the condition document `id` names, one level into a `reference`.
fn referenced_condition_holds(
    host: &LootHost,
    id: &str,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) -> bool {
    let key = loot_id(id);
    with_reference_frame(host, format!("predicate:{key}"), || {
        match predicate_body(host, &key).and_then(|body| jparse(body.as_bytes())) {
            Some(condition) => condition_holds(host, &condition, ctx, rng, res),
            None => {
                // A reference to a predicate no enabled pack defines is a
                // missing fact, not a `false` verdict: record it like any other
                // unregistered type so the absent document is observable.
                remember_unregistered_loot_type(host, &format!("predicate:{key}"));
                false
            }
        }
    })
    .unwrap_or(false)
}

/// Evaluate one loot condition. Unknown conditions consult the mod table, which fails
/// closed (and records the type) when no handler answers.
pub fn condition_holds(
    host: &LootHost,
    condition: &J,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) -> bool {
    let id = jstr(condition, "condition").unwrap_or_default();
    match id.trim_start_matches("minecraft:") {
        "inverted" => !condition
            .get("term")
            .map(|t| condition_holds(host, t, ctx, rng, res))
            .unwrap_or(false),
        "any_of" | "alternative" => jarr(condition, "terms")
            .map(|terms| terms.iter().any(|t| condition_holds(host, t, ctx, rng, res)))
            .unwrap_or(false),
        "all_of" => jarr(condition, "terms")
            .map(|terms| terms.iter().all(|t| condition_holds(host, t, ctx, rng, res)))
            .unwrap_or(true),
        "random_chance" => rng.next_f32() < jnum(condition, "chance").unwrap_or(0.0) as f32,
        "random_chance_with_enchanted_bonus" => {
            let enchantment = jstr(condition, "enchantment").unwrap_or_default();
            let level = ctx.enchantment_level(&enchantment);
            let chance = if level > 0 {
                condition
                    .get("enchanted_chance")
                    .map(|provider| linear_f32(provider, level))
                    .unwrap_or(0.0)
            } else {
                jnum(condition, "unenchanted_chance").unwrap_or(0.0) as f32
            };
            rng.next_f32() < chance
        }
        "killed_by_player" => ctx.killed_by_player,
        "entity_properties" => entity_properties(host, condition, ctx),
        "damage_source_properties" => damage_source_properties(host, condition, ctx),
        "location_check" => location_check(condition, ctx),
        "survives_explosion" => survives_explosion(ctx, rng),
        "block_state_property" => block_state_property(condition, ctx),
        "match_tool" => match_tool(host, condition, ctx, res),
        "table_bonus" => table_bonus(condition, ctx, rng),
        // `TimeCheck.test`: the level's day time, reduced modulo `period` when
        // the pack names one, tested against the `value` int range.
        "time_check" => {
            let Some(day_time) = ctx.world_time else {
                return false;
            };
            let reduced = match jnum(condition, "period") {
                Some(period) if period as i64 != 0 => day_time.rem_euclid(period as i64),
                _ => day_time,
            };
            condition
                .get("value")
                .is_some_and(|range| int_bounds_hold(Some(range), reduced as i32, i32::MIN))
        }
        // `WeatherCheck.test`: every named side must equal the level's state;
        // an absent side is not checked.
        "weather_check" => weather_check(condition, ctx),
        "entity_scores" => entity_scores(condition, ctx),
        "value_check" => {
            let Some(range) = condition.get("range") else {
                return false;
            };
            let value = context_number_i32(condition.get("value"), ctx, rng, 0);
            int_bounds_hold(Some(range), value, i32::MIN)
        }
        "enchantment_active_check" => match ctx.enchantment_active {
            Some(active) => jbool(condition, "active", false) == active,
            None => false,
        },
        "reference" => match jstr(condition, "name") {
            Some(name) => referenced_condition_holds(host, &name, ctx, rng, res),
            None => false,
        },
        _ => {
            let key = custom_loot_type_id(&id);
            match custom_loot_condition(host, &key) {
                Some(handler) => handler(condition, ctx, rng),
                None => {
                    remember_unregistered_loot_type(host, &key);
                    false
                }
            }
        }
    }
}

/// An absent/empty condition list passes, as in vanilla.
pub fn conditions_pass(
    host: &LootHost,
    conditions: Option<&J>,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) -> bool {
    match conditions.and_then(J::as_arr) {
        None => true,
        Some(list) => list.iter().all(|c| condition_holds(host, c, ctx, rng, res)),
    }
}
