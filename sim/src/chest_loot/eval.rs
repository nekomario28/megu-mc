// SPDX-License-Identifier: LGPL-3.0-or-later
//! Loot-table candidate expansion, pool rolling, and container slot-scatter
//! extracted from `src/chest_loot.rs`.

use super::conditions::conditions_pass;
use super::functions::apply_functions;
use super::*;

fn children_of(entry: &J) -> &[J] {
    jarr(entry, "children")
        .or_else(|| jarr(entry, "entries"))
        .map(|v| v.as_slice())
        .unwrap_or(&[])
}

/// One leaf `LootPoolEntry` emitted by `LootPoolEntryContainer.expand`.
/// Vanilla expands every top-level entry into these candidates *before*
/// choosing a weight, so a composite entry's children compete individually
/// rather than the composite competing once as a unit.
#[derive(Clone)]
pub enum CandidateKind {
    /// `LootItem`: the entry's `name`.
    Item,
    /// `EmptyLootItem`: a weighted candidate that emits nothing.
    Empty,
    /// `DynamicLoot`: the entry's `name` selects the contextual payload.
    Dynamic,
    /// `TagEntry` with `expand=false`: one candidate emitting every tag item.
    TagContents,
    /// `TagEntry` with `expand=true`: one candidate per tag item.
    TagExpanded(String),
    /// `NestedLootTable`: the entry's `value`, then the entry functions.
    Nested,
}

#[derive(Clone)]
pub struct LootCandidate<'a> {
    /// The singleton that owns this candidate's weight and functions.
    entry: &'a J,
    kind: CandidateKind,
}

/// Mirror `LootPoolEntryContainer.expand` into leaf candidates. The bool is the
/// vanilla `expand` result used by alternatives/sequence composition.
pub fn expand_candidates<'a>(
    host: &LootHost,
    entry: &'a J,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
    out: &mut Vec<LootCandidate<'a>>,
) -> bool {
    if !conditions_pass(host, entry.get("conditions"), ctx, rng, res) {
        return false;
    }
    let id = jstr(entry, "type").unwrap_or_default();
    match id.trim_start_matches("minecraft:") {
        "item" => {
            out.push(LootCandidate {
                entry,
                kind: CandidateKind::Item,
            });
            true
        }
        "empty" => {
            out.push(LootCandidate {
                entry,
                kind: CandidateKind::Empty,
            });
            true
        }
        "dynamic" => {
            out.push(LootCandidate {
                entry,
                kind: CandidateKind::Dynamic,
            });
            true
        }
        "tag" => {
            let name = jstr(entry, "name").unwrap_or_default();
            if jbool(entry, "expand", false) {
                // `TagEntry.expandTag`: every tag item is its own candidate,
                // even though each one inherits the tag entry's weight.
                for tag_item in (res.tags)(&name) {
                    out.push(LootCandidate {
                        entry,
                        kind: CandidateKind::TagExpanded(tag_item),
                    });
                }
            } else {
                // `TagEntry.createItemStack`: one candidate whose production
                // emits the whole tag.
                out.push(LootCandidate {
                    entry,
                    kind: CandidateKind::TagContents,
                });
            }
            true
        }
        "alternatives" => children_of(entry)
            .iter()
            .any(|child| expand_candidates(host, child, ctx, rng, res, out)),
        "group" => {
            for child in children_of(entry) {
                expand_candidates(host, child, ctx, rng, res, out);
            }
            true
        }
        "sequence" => children_of(entry)
            .iter()
            .all(|child| expand_candidates(host, child, ctx, rng, res, out)),
        "loot_table" => {
            // `NestedLootTable` is a singleton: it always expands once when its
            // conditions pass. A missing table resolves to vanilla's empty
            // table and emits nothing when the candidate is produced.
            out.push(LootCandidate {
                entry,
                kind: CandidateKind::Nested,
            });
            true
        }
        _ => true,
    }
}

/// Materialize one chosen candidate, applying the singleton entry functions in
/// the same place `LootPoolSingletonContainer`'s decorated consumer does.
pub fn produce_candidate(
    host: &LootHost,
    candidate: LootCandidate<'_>,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
    out: &mut Vec<LootItem>,
) {
    let entry = candidate.entry;
    let functions = entry.get("functions");
    match candidate.kind {
        CandidateKind::Item => {
            let name = jstr(entry, "name").unwrap_or_default();
            let mut item = LootItem::new(&name);
            apply_functions(host, &mut item, functions, ctx, rng, res);
            if item.count > 0 {
                out.push(item);
            }
        }
        CandidateKind::Empty => {}
        CandidateKind::Dynamic => {
            // `DynamicLoot`: the `name` selects which block-entity payload the
            // entry materializes. `minecraft:sherds` is the decorated pot's
            // four decoration slots — vanilla's `DecoratedPotBlock` always has
            // four, with unoccupied slots reading as `minecraft:brick`, so an
            // empty context payload is the un-decorated pot and still drops
            // four bricks. `minecraft:contents` spills a container's stored
            // stacks (the shulker-box `Items` list). Unknown names yield
            // nothing, matching a dynamic loot type the registry does not
            // carry.
            let name = jstr(entry, "name").unwrap_or_default();
            let mut produced: Vec<LootItem> = match name.trim_start_matches("minecraft:") {
                "sherds" => {
                    if ctx.dynamic_sherds.is_empty() {
                        (0..4).map(|_| LootItem::new("minecraft:brick")).collect()
                    } else {
                        ctx.dynamic_sherds
                            .iter()
                            .map(|sherd| LootItem::new(sherd))
                            .collect()
                    }
                }
                "contents" => ctx.dynamic_contents.clone(),
                _ => Vec::new(),
            };
            for item in produced.iter_mut() {
                apply_functions(host, item, functions, ctx, rng, res);
            }
            out.extend(produced.into_iter().filter(|item| item.count > 0));
        }
        CandidateKind::TagContents => {
            let name = jstr(entry, "name").unwrap_or_default();
            for tag_item in (res.tags)(&name) {
                let mut item = LootItem::new(&tag_item);
                apply_functions(host, &mut item, functions, ctx, rng, res);
                if item.count > 0 {
                    out.push(item);
                }
            }
        }
        CandidateKind::TagExpanded(item) => {
            // `TagEntry.expandTag` builds a bare `EntryBase` whose
            // `createItemStack` emits the item directly; it does not route
            // through the singleton's decorated consumer, so entry functions
            // are not applied on the expanded path.
            out.push(LootItem::new(&item));
        }
        CandidateKind::Nested => {
            // `NestedLootTable.createItemStack` runs the nested table into the
            // decorated consumer, so the nested table's own functions run
            // first and this entry's functions decorate each resulting stack.
            let mut nested = Vec::new();
            match entry.get("value") {
                Some(J::Str(name)) => {
                    if let Some(table) =
                        (host.loot_table_body_json)(name).and_then(|json| jparse(json.as_bytes()))
                    {
                        roll_loot_pools(host, &table, ctx, rng, res, &mut nested);
                    }
                }
                Some(value @ J::Obj(_)) => {
                    roll_loot_pools(host, value, ctx, rng, res, &mut nested);
                }
                _ => {}
            }
            for mut item in nested {
                apply_functions(host, &mut item, functions, ctx, rng, res);
                if item.count > 0 {
                    out.push(item);
                }
            }
        }
    }
}

/// `LootPool.addRandomItem`: expand every top-level entry into leaves, keep
/// positive effective weights, then draw once among those leaves. A single
/// positive candidate skips the selection draw entirely.
pub fn roll_loot_pools(
    host: &LootHost,
    table: &J,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
    out: &mut Vec<LootItem>,
) {
    let Some(pools) = jarr(table, "pools") else {
        return;
    };
    for pool in pools {
        if !conditions_pass(host, pool.get("conditions"), ctx, rng, res) {
            continue;
        }
        let rolls = number_i32(pool.get("rolls"), rng, 0);
        let bonus_rolls = number_f32(pool.get("bonus_rolls"), rng, 0);
        let total_rolls = rolls + (bonus_rolls * ctx.luck).floor() as i32;
        let Some(entries) = jarr(pool, "entries") else {
            continue;
        };
        let mut produced = Vec::new();
        for _ in 0..total_rolls.max(0) {
            let mut candidates = Vec::new();
            for entry in entries {
                expand_candidates(host, entry, ctx, rng, res, &mut candidates);
            }
            let weighted_candidates: Vec<(LootCandidate<'_>, i32)> = candidates
                .into_iter()
                .filter_map(|candidate| {
                    let weight = jint(candidate.entry, "weight", 1);
                    let quality = jint(candidate.entry, "quality", 0);
                    let effective = weight + (quality as f32 * ctx.luck).floor() as i32;
                    (effective > 0).then_some((candidate, effective))
                })
                .collect();
            let total_weight: i32 = weighted_candidates.iter().map(|(_, weight)| *weight).sum();
            if weighted_candidates.is_empty() {
                break;
            }
            // `LootPool` skips the selection draw when exactly one positive
            // candidate remains; even a bound-one draw would consume the stream.
            let chosen = if weighted_candidates.len() == 1 {
                weighted_candidates[0].0.clone()
            } else {
                let mut pick = rng.next_bound(total_weight);
                let mut chosen = weighted_candidates[0].0.clone();
                for (candidate, weight) in &weighted_candidates {
                    pick -= *weight;
                    if pick < 0 {
                        chosen = candidate.clone();
                        break;
                    }
                }
                chosen
            };
            produce_candidate(host, chosen, ctx, rng, res, &mut produced);
        }
        for mut item in produced {
            apply_functions(host, &mut item, pool.get("functions"), ctx, rng, res);
            if item.count > 0 {
                out.push(item);
            }
        }
    }
    // Table-level `functions` (wheat's `explosion_decay`, for one) apply to
    // every stack the pools produced, after each pool's own functions — the
    // order `LootTable.getRandomItems` composes them in. Nested `loot_table`
    // entries already ran their own table functions inside this same call.
    if let Some(functions) = table.get("functions") {
        for item in out.iter_mut() {
            apply_functions(host, item, Some(functions), ctx, rng, res);
        }
    }
}

/// Evaluate a whole loot table: each passing pool rolls `rolls` times plus
/// `floor(bonus_rolls * luck)`, picks an entry by effective weight, expands it,
/// then applies the pool's functions to every produced stack.
pub fn evaluate_loot_table(
    host: &LootHost,
    table: &J,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) -> Vec<LootItem> {
    let mut out = Vec::new();
    roll_loot_pools(host, table, ctx, rng, res, &mut out);
    out
}


pub const CREEPER_DROP_MUSIC_DISCS: &[&str] = &[
    "minecraft:music_disc_11",
    "minecraft:music_disc_13",
    "minecraft:music_disc_blocks",
    "minecraft:music_disc_cat",
    "minecraft:music_disc_chirp",
    "minecraft:music_disc_far",
    "minecraft:music_disc_mall",
    "minecraft:music_disc_mellohi",
    "minecraft:music_disc_stal",
    "minecraft:music_disc_strad",
    "minecraft:music_disc_ward",
    "minecraft:music_disc_wait",
];

/// Item-tag resolver for built-in table rolls. A tag an enabled pack defines is
/// expanded from `data/<ns>/tags/item/`; a packless checkout falls back to the
/// one pinned tag the 1.21.1 tables name, and an unknown tag expands to

pub fn split_loot_items_for_container(
    items: Vec<LootItem>,
    empty_slots_count: usize,
    rng: &mut Lcg,
) -> Vec<LootItem> {
    let mut keep = Vec::new();
    let mut splitable = Vec::new();
    for item in items {
        if item.count > 1 {
            splitable.push(item);
        } else if item.count > 0 {
            keep.push(item);
        }
    }
    let mut available = empty_slots_count as isize - keep.len() as isize - splitable.len() as isize;
    while available > 0 && !splitable.is_empty() {
        available -= 1;
        let idx = mth_next_int(rng, 0, splitable.len() as i32 - 1) as usize;
        let mut stack = splitable.remove(idx);
        let take = mth_next_int(rng, 1, stack.count / 2);
        stack.count -= take;
        let mut split = stack.clone();
        split.count = take;
        for part in [stack, split] {
            if part.count > 1 && rng.next_bool() {
                splitable.push(part);
            } else {
                keep.push(part);
            }
        }
    }
    keep.extend(splitable);
    util_shuffle(&mut keep, rng);
    keep
}

pub fn loot_items_to_container_entries(
    items: Vec<LootItem>,
    rng: &mut Lcg,
    split: bool,
) -> Vec<LootEntry> {
    let mut slots: Vec<i16> = (0..27).collect();
    util_shuffle(&mut slots, rng);
    let items = if split {
        split_loot_items_for_container(items, slots.len(), rng)
    } else {
        items
    };
    let mut out = Vec::new();
    for item in items {
        // A `set_components`/`copy_components` patch can shrink the stack, and
        // the legacy entry type only carries the count, so apply the cap here.
        let max_stack = item
            .components
            .get("minecraft:max_stack_size")
            .and_then(|value| value.parse::<i32>().ok())
            .unwrap_or(i32::from(u8::MAX))
            .clamp(1, i32::from(u8::MAX));
        let count = item.count.clamp(0, max_stack);
        if count == 0 {
            continue;
        }
        let Some(slot) = slots.pop() else {
            break;
        };
        out.push(LootEntry {
            slot,
            item: item.item,
            count: count as u8,
            enchantment: item.enchantment,
        });
    }
    out.sort_by_key(|entry| entry.slot);
    out
}

