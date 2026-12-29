// SPDX-License-Identifier: LGPL-3.0-or-later
//! Host adapter for `megu_sim::chest_loot`: binds the live `server_world()`
//! loot stores, diagnostic ledgers, datapack tag/enchantment/item registries,
//! and mounted/JAR table reader, keeping the `world_guard` and oracle tests.

use megu_core::MutexExt;
use crate::generation_math::Lcg;
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

pub(crate) use megu_sim::chest_loot::{
    jbool, jparse, jstr, loot_id, loot_items_to_container_entries, parse_wire_component_value,
    wire_component_value, ChestLootStoresRoot, CustomLootCondition, CustomLootFunction,
    LootContext, LootEnchantmentFact, LootEntry, LootHost, LootItem, LootResolvers,
    ParsedLootTableCache, CREEPER_DROP_MUSIC_DISCS, ENCHANTMENT_SMELTS_LOOT, J,
};

#[cfg(test)]
use megu_sim::chest_loot::{
    enchantment_power, expand_candidates, loot_enchantment_options, produce_candidate,
    stack_enchant, weighted_enchantment_pick, REGULAR_GOAT_HORNS,
};
#[cfg(test)]
use std::collections::BTreeMap;
#[cfg(test)]
use loot_test_support::{
    enchant_randomly, enchant_with_levels, enchantment_candidates, enchantments_compatible,
    select_enchantments,
};

const HOST: LootHost = LootHost {
    stores: chest_loot_stores,
    diag_note_once: crate::diag_note_once,
    diag_note_entries: crate::diag_note_entries,
    tag_members_loaded: crate::datapack_tag_members_loaded,
    item_tag_members: crate::datapack_item_tag_members,
    enchantment_tag_members: crate::datapack_enchantment_tag_members,
    instrument_registry_id: crate::instrument_registry_id,
    loot_table_body_json,
};

fn chest_loot_stores() -> &'static ChestLootStoresRoot {
    &crate::server_world().chest_loot
}

fn tag_members_or_pinned(
    category: &str,
    tag: &str,
    pinned: &'static [&'static str],
) -> Vec<String> {
    megu_sim::chest_loot::tag_members_or_pinned(&HOST, category, tag, pinned)
}

pub(crate) fn instrument_holder_id(name: &str) -> Option<i64> {
    megu_sim::chest_loot::conditions::instrument_holder_id(&HOST, name)
}

pub(crate) fn register_custom_loot_condition(
    id: &str,
    handler: CustomLootCondition,
) -> Result<(), String> {
    megu_sim::chest_loot::register_custom_loot_condition(&HOST, id, handler)
}

pub(crate) fn register_custom_loot_function(
    id: &str,
    handler: CustomLootFunction,
) -> Result<(), String> {
    megu_sim::chest_loot::register_custom_loot_function(&HOST, id, handler)
}

pub(crate) fn unregister_custom_loot_handlers(id: &str) -> bool {
    megu_sim::chest_loot::unregister_custom_loot_handlers(&HOST, id)
}

pub(crate) fn unregistered_custom_loot_types() -> Vec<String> {
    megu_sim::chest_loot::unregistered_custom_loot_types(&HOST)
}

pub(crate) fn missing_loot_enchantments() -> Vec<String> {
    megu_sim::chest_loot::missing_loot_enchantments(&HOST)
}

const _: fn(&str, CustomLootCondition) -> Result<(), String> = register_custom_loot_condition;
const _: fn(&str, CustomLootFunction) -> Result<(), String> = register_custom_loot_function;
const _: fn(&str) -> bool = unregister_custom_loot_handlers;
const _: fn() -> Vec<String> = unregistered_custom_loot_types;
const _: fn() -> Vec<String> = missing_loot_enchantments;

pub(crate) fn predicate_bodies() -> &'static Mutex<HashMap<String, String>> {
    megu_sim::chest_loot::predicate_bodies(&HOST)
}

pub(crate) fn publish_predicate_bodies(bodies: HashMap<String, String>) {
    megu_sim::chest_loot::publish_predicate_bodies(&HOST, bodies)
}

pub(crate) fn predicate_body(id: &str) -> Option<String> {
    megu_sim::chest_loot::predicate_body(&HOST, id)
}

pub(crate) fn publish_item_modifier_bodies(bodies: HashMap<String, String>) {
    megu_sim::chest_loot::publish_item_modifier_bodies(&HOST, bodies)
}

pub(crate) fn note_item_modifier_body(id: &str, body: &str) {
    megu_sim::chest_loot::note_item_modifier_body(&HOST, id, body)
}

pub(crate) fn item_modifier_body(id: &str) -> Option<String> {
    megu_sim::chest_loot::item_modifier_body(&HOST, id)
}

const _: fn(HashMap<String, String>) = publish_predicate_bodies;
const _: fn(HashMap<String, String>) = publish_item_modifier_bodies;
const _: fn(&str, &str) = note_item_modifier_body;
const _: fn(&str) -> Option<String> = item_modifier_body;
const _: fn(&str) -> Option<String> = predicate_body;

pub(crate) fn condition_holds(
    condition: &J,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) -> bool {
    megu_sim::chest_loot::condition_holds(&HOST, condition, ctx, rng, res)
}

pub(crate) fn apply_item_modifier(
    id: &str,
    item: &mut LootItem,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) -> Option<bool> {
    megu_sim::chest_loot::apply_item_modifier(&HOST, id, item, ctx, rng, res)
}

pub(crate) fn evaluate_loot_table(
    table: &J,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) -> Vec<LootItem> {
    megu_sim::chest_loot::evaluate_loot_table(&HOST, table, ctx, rng, res)
}

fn expand_item_tag_members(members: &[String]) -> Vec<String> {
    megu_sim::chest_loot::functions::expand_item_tag_members(&HOST, members)
}

fn expand_enchantment_tag_members(members: &[String]) -> Vec<String> {
    megu_sim::chest_loot::functions::expand_enchantment_tag_members(&HOST, members)
}


fn datapack_abandoned_mineshaft(seed: i64) -> Option<Vec<LootEntry>> {
    let json = loot_table_body("minecraft:chests/abandoned_mineshaft")?;
    let table = jparse(json.as_bytes())?;
    let resolvers = builtin_loot_resolvers();
    // `RandomizableContainer.unpackLootTable` seeds `RandomSource` directly;
    // the pinned 1.21.1 native rolls depend on that exact stream.
    let mut rng = Lcg::new(seed as u64);
    let items = evaluate_loot_table(&table, &LootContext::default(), &mut rng, &resolvers);
    Some(loot_items_to_container_entries(items, &mut rng, true))
}

pub(crate) fn abandoned_mineshaft(seed: i64) -> Vec<LootEntry> {
    const TABLE: &str = "minecraft:chests/abandoned_mineshaft";
    if let Some(entries) = datapack_abandoned_mineshaft(seed) {
        return entries;
    }
    // No approximation, ever: this roll is either the authoritative document or
    // nothing. A checkout with no mounted pack and no local 1.21.1 JAR cannot
    // roll vanilla's table, so the fill fails closed and names the mount that is
    // missing instead of substituting a hand-copied pool.
    note_unmounted_loot_table("chest minecart", TABLE);
    Vec::new()
}

// ---------------------------------------------------------------------------
// Generic vanilla 1.21.1 loot-table evaluation.
//
// Each rule below is taken from the fixed server jar's bytecode (`javap -p -c`
// on `META-INF/versions/1.21.1/server-1.21.1.jar`):
//   `erv`  LootPool: rolls + floor(bonus_rolls * luck) draws, weighted pick
//          with effective weight = weight + floor(quality * luck).
//   `ery`  Alternatives: first child whose conditions pass wins.
//   `esl`  Sequence: children in order; stop at the first failure.
//   `esd`  Group: every child that passes.
//   `esm`  TagEntry: expand=false is one candidate emitting every tag item;
//          expand=true emits one candidate per tag item.
//   `evi`  RandomChanceWithEnchantedBonus: level>0 uses the linear provider
//          base + per_level_above_first * (level - 1), else the flat chance.
//   `esw`  EnchantedCountIncrease: grow by round(level * count), optional limit.
//   `etw`  SetCount: (add ? current_count : 0) + number provider.
//   `etx`  SetDamage: floor((1 - clamp(provider + add, 0, 1)) * max_damage).
//   `eug`  FurnaceSmelt: smelted result keeping the original stack count.
//   `eso`  ApplyBonus: ore_drops / binomial_with_bonus_count / uniform_bonus_count.
//   `esx`  ExplosionDecay: per item of the stack, keep iff nextFloat <= 1/radius.
//   `esy`  LimitCount: clamp the count into the provider's [min, max].
//   `esz`  CopyState / CopyBlockState: named block properties of the looted
//          block, skipped when the state does not carry them.
//   SurvivesExplosion / BlockStateProperty / MatchTool / TableBonus follow the
//   same 1/radius, block-state, item-predicate and `chances[min(level, len-1)]`
//   rules their bytecode spells out.
// ---------------------------------------------------------------------------

/// One loaded enchantment definition, in the shape the loot enchantment
/// algorithms read. `HolderSet` members are already expanded to ids.
pub(crate) fn loot_enchantment_fact(id: &str) -> Option<LootEnchantmentFact> {
    const MAX_LOOT_ENCHANTMENT_FACTS: usize = 4096;
    let key = (crate::content_revision(), loot_id(id));
    let cache = &chest_loot_stores().enchantment_facts;
    if let Some(hit) = cache
        .lock_unpoison()
        .get(&key)
        .cloned()
    {
        return Some(hit);
    }
    let facts = crate::datapack_enchantment_facts(&key.1)?;
    let fact = LootEnchantmentFact {
        weight: facts.weight.max(0),
        max_level: facts.max_level.max(0),
        min_cost: facts.min_cost,
        max_cost: facts.max_cost,
        supported_items: expand_item_tag_members(&facts.supported_items),
        primary_items: facts.primary_items.as_deref().map(expand_item_tag_members),
        exclusive_set: expand_enchantment_tag_members(&facts.exclusive_set),
    };
    let mut guard = cache.lock_unpoison();
    if guard.len() >= MAX_LOOT_ENCHANTMENT_FACTS {
        guard.clear();
    }
    guard.insert(key, fact.clone());
    Some(fact)
}

pub(crate) fn loot_all_enchantments() -> Vec<String> {
    crate::datapack_enchantment_ids()
}

pub(crate) fn loot_enchantment_tag_members(tag: &str) -> Vec<String> {
    // Every `enchant_randomly`/`enchant_with_levels` `options:"#tag"` chest
    // entry resolves through here, so it must share the condition-side pinned
    // fallback instead of reading only the loaded pack registry: a packless
    // tree still needs the pinned `#minecraft:smelts_loot` members, logged as
    // the fallback it is.
    let id = crate::dp_norm_id(tag);
    let pinned = match id.as_str() {
        "minecraft:smelts_loot" => ENCHANTMENT_SMELTS_LOOT,
        _ => &[][..],
    };
    tag_members_or_pinned("enchantment", &id, pinned)
}

pub(crate) fn loot_item_enchantability(item: &str) -> i32 {
    // `Item.getEnchantmentValue` is item code, so the pinned per-item facts
    // artifact (`assets/item_facts_1211.json`, read by
    // `item_registry::item_enchantability_value`) is its owner; this seam only
    // strips the namespace.
    crate::item_enchantability(item.strip_prefix("minecraft:").unwrap_or(item))
}

/// Resolve an `EnchantRandomlyFunction`/`EnchantWithLevelsFunction` `options`
/// `HolderSet`: absent means every registered enchantment, a `#tag` expands
/// through the enchantment tag registry, an id names itself, and a list keeps
/// its members in file order (tags inside the list expand in place).

pub(crate) fn builtin_loot_resolvers() -> LootResolvers<'static> {
    LootResolvers {
        tags: &vanilla_loot_tags,
        smelt: &vanilla_loot_smelt,
        max_damage: &vanilla_loot_max_damage,
        enchantment: &loot_enchantment_fact,
        all_enchantments: &loot_all_enchantments,
        enchantment_tag: &loot_enchantment_tag_members,
        item_enchantability: &loot_item_enchantability,
    }
}

/// Apply an entry's or pool's `functions` array. A function's own
/// `conditions` gate it; a missing list means no gating and no RNG draws.

fn vanilla_loot_table_bodies() -> &'static Mutex<HashMap<String, &'static str>> {
    &chest_loot_stores().vanilla_table_bodies
}

/// Whether `path` is a safe `data/minecraft/loot_table/` relative path. Ids
/// reach this module from datapack JSON, so separators, `..` and absolute paths
/// are refused instead of being pasted into a filesystem read.
fn loot_table_path_ok(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && path.bytes().all(|byte| {
            byte.is_ascii_lowercase()
                || byte.is_ascii_digit()
                || matches!(byte, b'_' | b'-' | b'/' | b'.')
        })
        && !path
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
}

/// Read a built-in vanilla table body from the mounted vanilla pack, or from
/// the local 1.21.1 JAR when no extracted pack is authoritative.
fn read_builtin_loot_table(id: &str) -> Option<String> {
    let path = id.strip_prefix("minecraft:").unwrap_or(id);
    if !loot_table_path_ok(path) {
        return None;
    }
    let relative = format!("data/minecraft/loot_table/{path}.json");
    if crate::extracted_vanilla_pack_is_valid() {
        let file = std::path::Path::new(crate::DATAPACK_DIRECTORY)
            .join("vanilla")
            .join(&relative);
        if let Ok(body) = std::fs::read_to_string(file) {
            return Some(body);
        }
    }
    // `vanilla_jar_data_read` takes the path under the archive's `data/`
    // root (`minecraft/loot_table/...`); the extracted-pack path above keeps
    // that root because it is a real directory prefix.
    let jar_relative = format!("minecraft/loot_table/{path}.json");
    crate::vanilla_jar_data_read(&jar_relative)
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .map(str::to_owned)
}

/// The built-in vanilla table body for `minecraft:<path>`, or `None` when this
/// install mounts no vanilla data at all. Callers that must honor datapack
/// overrides use [`loot_table_body`] instead.
pub(crate) fn vanilla_loot_table_json(id: &str) -> Option<&'static str> {
    let id = if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    };
    if let Some(body) = vanilla_loot_table_bodies()
        .lock_unpoison()
        .get(&id)
        .copied()
    {
        return Some(body);
    }
    let body: &'static str = Box::leak(read_builtin_loot_table(&id)?.into_boxed_str());
    vanilla_loot_table_bodies()
        .lock_unpoison()
        .insert(id, body);
    Some(body)
}

/// Resolve a table body for evaluation. A datapack override wins and is re-read
/// on every call so `/reload` is visible immediately; the built-in body is the
/// cached fallback.
fn loot_table_body(id: &str) -> Option<Cow<'static, str>> {
    if let Some(body) = crate::loot_table_json(id) {
        return Some(Cow::Owned(body));
    }
    vanilla_loot_table_json(id).map(Cow::Borrowed)
}

/// The same precedence as [`loot_table_body`], as an owned body for consumers
/// that hand the document to [`evaluate_loot_table`] themselves (the container
/// fill needs the body to keep its own seed/placement pass). One resolver, so
/// no producer can accidentally read only the datapack half or only the mount.
pub(crate) fn loot_table_body_json(id: &str) -> Option<String> {
    loot_table_body(id).map(Cow::into_owned)
}

/// Producers that must fail closed because this install mounts no table for the
/// id they were asked to roll. Counted and traceable so a data-less install can
/// never pass for a vanilla answer, matching the mob-loot fallback contract.
static UNMOUNTED_LOOT_TABLES: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

pub(crate) fn note_unmounted_loot_table(producer: &str, id: &str) {
    use std::sync::atomic::Ordering;
    let count = UNMOUNTED_LOOT_TABLES.fetch_add(1, Ordering::Relaxed) + 1;
    if count == 1 || crate::trace_env::env_flag!("LOOT_TRACE") {
        eprintln!(
            "megu-server: loot: {producer} found no mounted loot table `{id}` — \
             dropping nothing; mount `datapacks/vanilla` for the authoritative table"
        );
    }
}

/// The loot-table id a block state rolls: `minecraft:diamond_ore` reads
/// `data/minecraft/loot_table/blocks/diamond_ore.json`, addressed through the
/// same resolver as every other table as `minecraft:blocks/diamond_ore`.
pub(crate) fn block_loot_table_id(block: &str) -> String {
    let (ns, path) = block.split_once(':').unwrap_or(("minecraft", block));
    format!("{ns}:blocks/{path}")
}

/// Parsed loot-table cache keyed by `(content_revision, table id)`: a
/// datapack `/reload` or pack swap bumps the revision so overrides re-parse on
/// next use, while a repeat roll of the same table skips both the body clone
/// and the JSON parse. `None` entries cache "no such table" lookups too, so a
/// modded block or entity without a table does not re-probe the registries per
/// break/hit.
fn parsed_loot_table(id: &str) -> Option<std::sync::Arc<J>> {
    use std::sync::Arc;
    static CACHE: ParsedLootTableCache = OnceLock::new();
    const CAP: usize = 4096;
    let key = (crate::content_revision(), id.to_string());
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(hit) = cache
        .lock_unpoison()
        .get(&key)
        .cloned()
    {
        return hit;
    }
    let parsed = loot_table_body(id)
        .and_then(|json| jparse(json.as_bytes()))
        .map(Arc::new);
    let mut guard = cache.lock_unpoison();
    if guard.len() >= CAP {
        guard.clear();
    }
    guard.insert(key, parsed.clone());
    parsed
}

/// Evaluate the loot table `id` (`minecraft:entities/zombie`,
/// `mymod:blocks/reactor_core`, …) under `ctx`. Returns `None` when no enabled
/// datapack or vanilla data source provides the table — the caller keeps its
/// own fallback — and `Some` (possibly empty) for the authoritative answer,
/// including "this table rolls nothing here" (glass without Silk Touch, a
/// sheared sheep's plain `entities/sheep`).
pub(crate) fn evaluate_loot_table_by_id(
    id: &str,
    ctx: &LootContext,
    rng: &mut Lcg,
) -> Option<Vec<LootItem>> {
    let table = parsed_loot_table(id)?;
    let res = builtin_loot_resolvers();
    Some(evaluate_loot_table(&table, ctx, rng, &res))
}

/// Cheap existence probe for [`evaluate_loot_table_by_id`]: callers use it to
/// skip RNG setup and fallback bookkeeping entirely when no datapack or
/// vanilla source mounts the table.
pub(crate) fn loot_table_available(id: &str) -> bool {
    parsed_loot_table(id).is_some()
}

/// Evaluate the vanilla `data/<ns>/loot_table/blocks/<name>.json` table for
/// the block `block` (a `minecraft:diamond_ore`-style id) under `ctx`. Returns
/// `None` when no enabled datapack or vanilla data source provides the table —
/// the caller keeps its asset-table fallback — and `Some` (possibly empty)
/// for the authoritative answer, including "this block drops nothing" (glass
/// without Silk Touch, bee nests without Silk Touch, ice without Silk Touch).
pub(crate) fn evaluate_block_loot_table(
    block: &str,
    ctx: &LootContext,
    rng: &mut Lcg,
) -> Option<Vec<LootItem>> {
    evaluate_loot_table_by_id(&block_loot_table_id(block), ctx, rng)
}

/// Cheap existence probe for `evaluate_block_loot_table`: callers use it to
/// skip RNG setup entirely when no datapack or vanilla source mounts the
/// block's table, so fallback paths keep their old random-stream shape.
pub(crate) fn block_loot_table_available(block: &str) -> bool {
    loot_table_available(&block_loot_table_id(block))
}

/// `#minecraft:creeper_drop_music_discs` item-tag expansion. The mounted pack's
/// `tags/item` entry wins; this pinned list is only the no-pack fallback for
/// the single `minecraft:tag` loot entry the 1.21.1 tables use.

fn vanilla_loot_tags(tag: &str) -> Vec<String> {
    let id = crate::dp_norm_id(tag);
    let pinned = match id.as_str() {
        "minecraft:creeper_drop_music_discs" => CREEPER_DROP_MUSIC_DISCS,
        _ => &[][..],
    };
    tag_members_or_pinned("item", &id, pinned)
}

/// `furnace_smelt`: the smelting result the loaded recipe registry answers. The
/// 1.21.1 recipes come from `datapacks/vanilla/data/minecraft/recipe`; no
/// hand-written item->item table remains. A packless checkout answers `None`,
/// which leaves the stack unchanged exactly as vanilla does without a recipe.
fn vanilla_loot_smelt(item: &str) -> Option<String> {
    let bare = item.strip_prefix("minecraft:").unwrap_or(item);
    let input = crate::name_to_item(bare)?;
    let (output, _) = crate::smelt_out(input)?;
    crate::item_to_name(output).map(str::to_owned)
}

/// `set_damage` maximum durability, through the pinned per-item facts
/// (`ItemStack.getMaxDamage()` from `assets/item_facts_1211.json`). Items with
/// no max damage return 0, which makes `set_damage` a no-op for them.
fn vanilla_loot_max_damage(item: &str) -> i32 {
    crate::item_max_durability(item).map_or(0, |damage| damage as i32)
}

/// `LootTable.fill`'s item splitting pass, generic over the structured loot
/// item. Splitting consumes the same RNG stream after slot-order shuffling and
/// before final placement.

#[cfg(test)]
pub(crate) mod loot_test_support {
    use super::*;

    pub(crate) fn apply_one_function(
        item: &mut LootItem,
        function: &J,
        ctx: &LootContext,
        rng: &mut Lcg,
        res: &LootResolvers<'_>,
    ) {
        megu_sim::chest_loot::apply_one_function(&HOST, item, function, ctx, rng, res)
    }

    pub(crate) fn apply_item_modifier_json(
        body: &str,
        item: &mut LootItem,
        ctx: &LootContext,
        rng: &mut Lcg,
        res: &LootResolvers<'_>,
    ) -> bool {
        megu_sim::chest_loot::apply_item_modifier_json(&HOST, body, item, ctx, rng, res)
    }

    pub(crate) fn enchantment_candidates(
        item: &LootItem,
        is_book: bool,
        power: i32,
        options: &[String],
        res: &LootResolvers<'_>,
    ) -> Vec<(String, i32, i32)> {
        megu_sim::chest_loot::enchantment_candidates(&HOST, item, is_book, power, options, res)
    }

    pub(crate) fn enchantments_compatible(a: &str, b: &str, res: &LootResolvers<'_>) -> bool {
        megu_sim::chest_loot::enchantments_compatible(&HOST, a, b, res)
    }

    pub(crate) fn select_enchantments(
        item: &LootItem,
        levels: i32,
        options: &[String],
        rng: &mut Lcg,
        res: &LootResolvers<'_>,
    ) -> Vec<(String, i32)> {
        megu_sim::chest_loot::select_enchantments(&HOST, item, levels, options, rng, res)
    }

    pub(crate) fn enchant_randomly(
        item: &mut LootItem,
        function: &J,
        rng: &mut Lcg,
        res: &LootResolvers<'_>,
    ) {
        megu_sim::chest_loot::enchant_randomly(&HOST, item, function, rng, res)
    }

    pub(crate) fn enchant_with_levels(
        item: &mut LootItem,
        function: &J,
        rng: &mut Lcg,
        res: &LootResolvers<'_>,
    ) {
        megu_sim::chest_loot::enchant_with_levels(&HOST, item, function, rng, res)
    }

    /// Mix a caller seed through a splitmix64-style avalanche before handing it to
    /// `Lcg::new`. The LCG state is `(seed ^ C) * A + B mod 2^48`, so seeds that
    /// differ only in their low bits (consecutive chest/chunk seeds) would
    /// otherwise produce nearly identical first draws and identical loot picks.
    pub(crate) fn catalogue_rng_seed(seed: i64) -> u64 {
        let mut z = (seed as u64).wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Every `reference` id that looped or exceeded [`MAX_REFERENCE_DEPTH`], in
    /// first-seen order.
    pub(crate) fn loot_reference_cycles() -> Vec<String> {
        crate::diag_note_entries("loot_reference_cycles")
    }

    /// Expand one entry directly into stacks, bypassing pool weighting. This is
    /// the test-facing shape of `expand`; the evaluator itself expands to
    /// candidates first so weights are assigned at the vanilla leaf level.
    pub(crate) fn expand_entry(
        entry: &J,
        ctx: &LootContext,
        rng: &mut Lcg,
        res: &LootResolvers<'_>,
        out: &mut Vec<LootItem>,
    ) -> bool {
        let mut candidates = Vec::new();
        let expanded = expand_candidates(&HOST, entry, ctx, rng, res, &mut candidates);
        for candidate in candidates {
            produce_candidate(&HOST, candidate, ctx, rng, res, out);
        }
        expanded
    }

    /// How many producer rolls had to fail closed for a missing table. The
    /// counter is production state; this accessor is what the observability
    /// tests read it through.
    pub(crate) fn unmounted_loot_table_count() -> u64 {
        UNMOUNTED_LOOT_TABLES.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Convert evaluated stacks into slot-assigned `LootEntry`s: a deterministic
    /// Fisher-Yates scatter over the 27 container slots, mirroring the
    /// chest-fill path. Unknown item or enchantment ids drop out rather than
    /// producing unregistered names.
    pub(crate) fn loot_items_to_entries(items: Vec<LootItem>, rng: &mut Lcg) -> Vec<LootEntry> {
        loot_items_to_container_entries(items, rng, false)
    }

    /// Roll a resolved vanilla table with caller supplied context into the legacy
    /// [`LootEntry`] slot shape.
    ///
    /// No production producer calls this: the live fishing/block/entity/container
    /// paths evaluate through [`evaluate_loot_table_by_id`] and materialize with
    /// the component-aware converter. It is the entry-shaped oracle seam the
    /// built-in table tests drive, so the conversion itself stays covered.
    pub(crate) fn vanilla_loot_roll_with_context(
        id: &str,
        seed: i64,
        context: &LootContext,
    ) -> Vec<LootEntry> {
        let Some(json) = loot_table_body(id) else {
            return Vec::new();
        };
        let Some(table) = jparse(json.as_bytes()) else {
            return Vec::new();
        };
        let resolvers = builtin_loot_resolvers();
        let mut rng = Lcg::new(catalogue_rng_seed(seed));
        let items = evaluate_loot_table(&table, context, &mut rng, &resolvers);
        loot_items_to_entries(items, &mut rng)
    }
}

#[cfg(test)]
#[path = "tests/chest_loot_tests.rs"]
mod tests;

#[cfg(test)]
mod audit1_loot_tests {
    use super::*;

    fn evaluated_count(table_json: &str, seed: i64) -> usize {
        let table = jparse(table_json.as_bytes()).expect("test table parses");
        let resolvers = builtin_loot_resolvers();
        let mut rng = Lcg::new(loot_test_support::catalogue_rng_seed(seed));
        evaluate_loot_table(&table, &LootContext::default(), &mut rng, &resolvers).len()
    }

    #[test]
    fn audit_roll_count_providers_constant_and_binomial() {
        let constant = r#"{"pools":[{"rolls":{"type":"minecraft:constant","value":2.0},"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]}"#;
        assert_eq!(evaluated_count(constant, 5), 2);
        let binomial_all = r#"{"pools":[{"rolls":{"type":"minecraft:binomial","n":3.0,"p":1.0},"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]}"#;
        assert_eq!(evaluated_count(binomial_all, 5), 3);
        let binomial_none = r#"{"pools":[{"rolls":{"type":"minecraft:binomial","n":3.0,"p":0.0},"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]}"#;
        assert_eq!(evaluated_count(binomial_none, 5), 0);
    }

    #[test]
    fn audit_mineshaft_datapack_override_drives_the_roll() {
        let _guard = crate::world_guard();
        let key = "minecraft:chests/abandoned_mineshaft".to_string();
        let previous = crate::raw_loot_tables()
            .lock_unpoison()
            .insert(
                key.clone(),
                r#"{"pools":[{"rolls":{"type":"minecraft:constant","value":2.0},"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]}"#.to_string(),
            );
        let entries = abandoned_mineshaft(991);
        assert_eq!(entries.len(), 2, "the override's constant two rolls are honored");
        assert!(entries.iter().all(|entry| entry.item == "minecraft:diamond"));
        assert!(entries.iter().all(|entry| entry.count == 1));
        match previous {
            Some(previous) => {
                crate::raw_loot_tables().lock_unpoison().insert(key, previous);
            }
            None => {
                crate::raw_loot_tables().lock_unpoison().remove(&key);
            }
        }
    }

    /// A checkout that mounts neither the pack nor a local 1.21.1 JAR cannot
    /// roll the table. The roll fails closed and is counted, so no hand-copied
    /// pool can pass for the authoritative document.
    #[test]
    fn audit_mineshaft_roll_fails_closed_without_a_mounted_table() {
        let _guard = crate::world_guard();
        let key = "minecraft:chests/abandoned_mineshaft".to_string();
        let previous = crate::raw_loot_tables()
            .lock_unpoison()
            .remove(&key);
        // Only meaningful when this install has no mount/JAR to fall back on.
        let unmounted = vanilla_loot_table_json(&key).is_none();
        let before = loot_test_support::unmounted_loot_table_count();
        let entries = abandoned_mineshaft(991);
        let after = loot_test_support::unmounted_loot_table_count();
        if let Some(previous) = previous {
            crate::raw_loot_tables()
                .lock_unpoison()
                .insert(key, previous);
        }
        if unmounted {
            assert!(entries.is_empty(), "no table means no fill: {entries:?}");
            assert_eq!(after, before + 1, "the missing table must be counted");
        }
    }
}

/// The loader-facing half of the loot evaluator: a mod's own condition and function
/// types, and what happens to one nobody registered.
#[cfg(test)]
mod mod_loot_handler_tests {
    use super::*;

    fn no_tags(_: &str) -> Vec<String> {
        Vec::new()
    }
    fn no_smelt(_: &str) -> Option<String> {
        None
    }
    fn no_damage(_: &str) -> i32 {
        0
    }
    fn no_enchantment(_: &str) -> Option<LootEnchantmentFact> {
        None
    }
    fn no_enchantments() -> Vec<String> {
        Vec::new()
    }
    fn no_enchantment_tag(_: &str) -> Vec<String> {
        Vec::new()
    }
    fn no_enchantability(_: &str) -> i32 {
        0
    }

    fn roll(table: &J) -> Vec<LootItem> {
        let resolvers = LootResolvers {
            tags: &no_tags,
            smelt: &no_smelt,
            max_damage: &no_damage,
            enchantment: &no_enchantment,
            all_enchantments: &no_enchantments,
            enchantment_tag: &no_enchantment_tag,
            item_enchantability: &no_enchantability,
        };
        let mut rng = Lcg::new(11);
        evaluate_loot_table(table, &LootContext::default(), &mut rng, &resolvers)
    }

    fn table_gated_by(condition: &str) -> J {
        let body = format!(
            r#"{{"pools":[{{"rolls":1,"conditions":[{{"condition":"{condition}"}}],"entries":[{{"type":"minecraft:item","name":"minecraft:diamond"}}]}}]}}"#
        );
        jparse(body.as_bytes()).expect("test table parses")
    }

    #[test]
    fn registered_custom_condition_gates_the_pool() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let table = table_gated_by("mymod:always_true");
        register_custom_loot_condition(
            "mymod:always_true",
            std::sync::Arc::new(|_: &J, _: &LootContext, _: &mut Lcg| true),
        )
        .expect("register mymod:always_true");
        assert_eq!(roll(&table).len(), 1, "the registered handler kept the entry");

        assert!(unregister_custom_loot_handlers("mymod:always_true"));
        assert!(
            roll(&table).is_empty(),
            "an unregistered custom condition fails closed"
        );
        assert!(
            unregistered_custom_loot_types().contains(&"mymod:always_true".to_string()),
            "the unregistered type is observable instead of silently ignored"
        );
    }

    #[test]
    fn unregistered_custom_condition_is_recorded() {
        let table = table_gated_by("mymod:needs_a_consumer");
        assert!(roll(&table).is_empty());
        assert!(unregistered_custom_loot_types().contains(&"mymod:needs_a_consumer".to_string()));
    }

    #[test]
    fn registered_custom_function_rewrites_the_stack() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        register_custom_loot_function(
            "mymod:triple_drop",
            std::sync::Arc::new(
                |_: &J, item: &mut LootItem, _: &LootContext, _: &mut Lcg| item.count *= 3,
            ),
        )
        .expect("register mymod:triple_drop");
        let function = jparse(br#"{"function":"mymod:triple_drop"}"#).expect("function parses");
        let resolvers = LootResolvers {
            tags: &no_tags,
            smelt: &no_smelt,
            max_damage: &no_damage,
            enchantment: &no_enchantment,
            all_enchantments: &no_enchantments,
            enchantment_tag: &no_enchantment_tag,
            item_enchantability: &no_enchantability,
        };
        let mut rng = Lcg::new(5);
        let mut item = LootItem::new("minecraft:diamond");
        super::loot_test_support::apply_one_function(
            &mut item,
            &function,
            &LootContext::default(),
            &mut rng,
            &resolvers,
        );
        assert_eq!(item.count, 3, "the registered handler rewrote the count");
        assert!(unregister_custom_loot_handlers("mymod:triple_drop"));
    }

    #[test]
    fn unregistered_custom_function_leaves_the_stack_alone() {
        let function = jparse(br#"{"function":"mymod:unknown_drop"}"#).expect("function parses");
        let resolvers = LootResolvers {
            tags: &no_tags,
            smelt: &no_smelt,
            max_damage: &no_damage,
            enchantment: &no_enchantment,
            all_enchantments: &no_enchantments,
            enchantment_tag: &no_enchantment_tag,
            item_enchantability: &no_enchantability,
        };
        let mut rng = Lcg::new(5);
        let mut item = LootItem::new("minecraft:emerald");
        super::loot_test_support::apply_one_function(
            &mut item,
            &function,
            &LootContext::default(),
            &mut rng,
            &resolvers,
        );
        assert_eq!(item.item, "minecraft:emerald");
        assert_eq!(item.count, 1);
        assert!(unregistered_custom_loot_types().contains(&"mymod:unknown_drop".to_string()));
    }

    #[test]
    fn bare_type_ids_land_in_the_minecraft_namespace() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        register_custom_loot_condition(
            "bare_condition",
            std::sync::Arc::new(|_: &J, _: &LootContext, _: &mut Lcg| true),
        )
        .expect("register bare_condition");
        let table = table_gated_by("minecraft:bare_condition");
        assert_eq!(roll(&table).len(), 1);
        assert!(unregister_custom_loot_handlers("minecraft:bare_condition"));
        assert!(!unregister_custom_loot_handlers("minecraft:never_registered"));
    }
}

/// W9: `minecraft:dynamic` loot entries (`minecraft:sherds` / `minecraft:contents`)
/// and the 1.21.1 trial vault reward state. These pin the production dispatch
/// arms — a regression that drops the entry type or the once-per-player gate
/// fails here, not only in a pixel diff.
#[cfg(test)]
mod w9_vanilla_loot_tests {
    use super::*;

    fn no_tags(_: &str) -> Vec<String> {
        Vec::new()
    }
    fn no_smelt(_: &str) -> Option<String> {
        None
    }
    fn no_damage(_: &str) -> i32 {
        0
    }
    fn no_enchantment(_: &str) -> Option<LootEnchantmentFact> {
        None
    }
    fn no_enchantments() -> Vec<String> {
        Vec::new()
    }
    fn no_enchantment_tag(_: &str) -> Vec<String> {
        Vec::new()
    }
    fn no_enchantability(_: &str) -> i32 {
        0
    }

    fn roll(table_json: &str, ctx: &LootContext) -> Vec<LootItem> {
        let table = jparse(table_json.as_bytes()).expect("test table parses");
        let resolvers = LootResolvers {
            tags: &no_tags,
            smelt: &no_smelt,
            max_damage: &no_damage,
            enchantment: &no_enchantment,
            all_enchantments: &no_enchantments,
            enchantment_tag: &no_enchantment_tag,
            item_enchantability: &no_enchantability,
        };
        let mut rng = Lcg::new(7);
        evaluate_loot_table(&table, ctx, &mut rng, &resolvers)
    }

    /// `data/minecraft/loot_table/blocks/decorated_pot.json` (1.21.1): a cracked
    /// pot spills its decoration slots through `minecraft:dynamic`, anything
    /// else drops the pot block entity and its `pot_decorations` component.
    const DECORATED_POT_TABLE: &str = r#"{
        "pools": [{
            "rolls": 1.0,
            "entries": [{
                "type": "minecraft:alternatives",
                "children": [
                    {
                        "type": "minecraft:dynamic",
                        "name": "minecraft:sherds",
                        "conditions": [{
                            "condition": "minecraft:block_state_property",
                            "block": "minecraft:decorated_pot",
                            "properties": {"cracked": "true"}
                        }]
                    },
                    {
                        "type": "minecraft:item",
                        "name": "minecraft:decorated_pot",
                        "functions": [{
                            "function": "minecraft:copy_components",
                            "source": "block_entity",
                            "include": ["minecraft:pot_decorations"]
                        }]
                    }
                ]
            }]
        }]
    }"#;

    fn pot_ctx(cracked: bool, sherds: &[&str]) -> LootContext {
        let mut ctx = LootContext {
            block_id: Some("minecraft:decorated_pot".to_string()),
            block_properties: BTreeMap::from([(
                "cracked".to_string(),
                if cracked { "true" } else { "false" }.to_string(),
            )]),
            ..Default::default()
        };
        ctx.dynamic_sherds = sherds.iter().map(|s| s.to_string()).collect();
        ctx
    }

    #[test]
    fn dynamic_sherds_drops_the_pots_stored_decoration_items() {
        let ctx = pot_ctx(
            true,
            &[
                "minecraft:brick",
                "minecraft:angler_pottery_sherd",
                "minecraft:archer_pottery_sherd",
                "minecraft:brewer_pottery_sherd",
            ],
        );
        let items = roll(DECORATED_POT_TABLE, &ctx);
        assert_eq!(
            items.iter().map(|i| (i.item.as_str(), i.count)).collect::<Vec<_>>(),
            vec![
                ("minecraft:brick", 1),
                ("minecraft:angler_pottery_sherd", 1),
                ("minecraft:archer_pottery_sherd", 1),
                ("minecraft:brewer_pottery_sherd", 1),
            ],
            "a cracked pot drops exactly its four stored decoration slots"
        );
    }

    #[test]
    fn dynamic_sherds_falls_back_to_four_bricks_for_an_empty_pot() {
        // Vanilla `DecoratedPotBlock` always has four decoration slots; an
        // un-decorated pot's slots read as bricks, so the cracked empty pot
        // still drops four bricks rather than nothing.
        let items = roll(DECORATED_POT_TABLE, &pot_ctx(true, &[]));
        assert_eq!(items.len(), 4);
        assert!(items
            .iter()
            .all(|i| i.item == "minecraft:brick" && i.count == 1));
    }

    #[test]
    fn uncracked_pot_keeps_the_block_entity_drop_instead_of_sherds() {
        let ctx = pot_ctx(
            false,
            &[
                "minecraft:brick",
                "minecraft:angler_pottery_sherd",
                "minecraft:archer_pottery_sherd",
                "minecraft:brewer_pottery_sherd",
            ],
        );
        let items = roll(DECORATED_POT_TABLE, &ctx);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].item, "minecraft:decorated_pot");
        assert_eq!(items[0].count, 1);
    }

    #[test]
    fn dynamic_contents_spills_the_stored_container_stacks() {
        // The `minecraft:contents` dynamic name materializes a container's
        // stored `Items` (shulker box contents) with counts intact.
        let table = r#"{
            "pools": [{
                "rolls": 1.0,
                "entries": [{
                    "type": "minecraft:dynamic",
                    "name": "minecraft:contents"
                }]
            }]
        }"#;
        let mut stored = LootItem::new("minecraft:diamond");
        stored.count = 3;
        let ctx = LootContext {
            dynamic_contents: vec![stored, LootItem::new("minecraft:oak_planks")],
            ..Default::default()
        };
        let items = roll(table, &ctx);
        assert_eq!(
            items.iter().map(|i| (i.item.as_str(), i.count)).collect::<Vec<_>>(),
            vec![("minecraft:diamond", 3), ("minecraft:oak_planks", 1)]
        );
    }

    #[test]
    fn dynamic_entry_still_honors_its_conditions() {
        let table = r#"{
            "pools": [{
                "rolls": 1.0,
                "entries": [{
                    "type": "minecraft:dynamic",
                    "name": "minecraft:sherds",
                    "conditions": [{"condition": "minecraft:killed_by_player"}]
                }]
            }]
        }"#;
        let mut ctx = LootContext {
            dynamic_sherds: vec!["minecraft:brick".to_string()],
            ..Default::default()
        };
        assert!(roll(table, &ctx).is_empty());
        ctx.killed_by_player = true;
        assert_eq!(roll(table, &ctx).len(), 1);
    }
}

/// The `copy_components` transport for a live block entity: the wire payloads a
/// block entity's own component map holds ride `LootItem.components` behind the
/// wire marker, so the materializer splices them byte-for-byte instead of
/// re-deriving a JSON spelling (and then re-encoding it) for every break.
#[cfg(test)]
mod loot_wire_component_tests {
    use super::*;

    /// `banner_patterns` sample in the wire shape the client-pinned component
    /// table uses: `count`, then one inline (`0`) layer definition — its asset
    /// id and translation key — plus the colour id.
    fn banner_patterns_payload() -> Vec<u8> {
        let mut payload = vec![1u8, 0u8];
        for text in ["minecraft:stripe", "stripe"] {
            payload.push(text.len() as u8);
            payload.extend_from_slice(text.as_bytes());
        }
        payload.push(5); // `stripe` in white
        payload
    }

    #[test]
    fn wire_component_values_roundtrip_and_never_look_like_json() {
        let payload = banner_patterns_payload();
        let value = super::wire_component_value(49, &payload);
        assert_eq!(
            super::parse_wire_component_value(&value),
            Some((49, payload.clone()))
        );
        // An empty payload is representable: the marker plus the id.
        assert_eq!(
            super::parse_wire_component_value(&super::wire_component_value(14, &[])),
            Some((14, Vec::new()))
        );
        // Every JSON text component spelling is a non-wire value.
        for json in [
            r#""Treasury""#,
            r#"{"text":"Treasury"}"#,
            r#"["a","b"]"#,
            "true",
            "0",
        ] {
            assert_eq!(super::parse_wire_component_value(json), None, "{json}");
        }
        // A malformed marker is rejected instead of decoding garbage.
        assert_eq!(
            super::parse_wire_component_value("\u{0}megu-wire:49:zz"),
            None
        );
        assert_eq!(
            super::parse_wire_component_value("\u{0}megu-wire:49:abc"),
            None
        );
    }

    #[test]
    fn copy_components_carries_the_authoritative_wire_payload() {
        let payload = banner_patterns_payload();
        let mut ctx = LootContext::default();
        ctx.source_components.insert(
            "minecraft:custom_name".to_string(),
            r#""Treasury""#.to_string(),
        );
        ctx.source_wire_components.insert(
            "minecraft:banner_patterns".to_string(),
            (49, payload.clone()),
        );
        // Both spellings of one component: the live wire payload wins, because
        // the JSON spelling is only ever the datapack/test convenience form.
        ctx.source_wire_components.insert(
            "minecraft:custom_name".to_string(),
            (5, vec![8, 0, 3, b'B', b'e', b's']),
        );
        let table = r#"{
            "pools": [{
                "rolls": 1.0,
                "entries": [{
                    "type": "minecraft:item",
                    "name": "minecraft:white_banner",
                    "functions": [{
                        "function": "minecraft:copy_components",
                        "source": "block_entity",
                        "include": ["minecraft:custom_name", "minecraft:banner_patterns"]
                    }]
                }]
            }]
        }"#;
        let table = jparse(table.as_bytes()).expect("banner table");
        let mut rng = Lcg::new(3);
        let items = evaluate_loot_table(&table, &ctx, &mut rng, &builtin_loot_resolvers());
        assert_eq!(items.len(), 1);
        let item = &items[0];
        assert_eq!(item.item, "minecraft:white_banner");
        assert_eq!(
            item.components
                .get("minecraft:banner_patterns")
                .and_then(|value| super::parse_wire_component_value(value)),
            Some((49, payload.clone())),
            "the wire payload must survive verbatim"
        );
        assert_eq!(
            item.components
                .get("minecraft:custom_name")
                .and_then(|value| super::parse_wire_component_value(value)),
            Some((5, vec![8, 0, 3, b'B', b'e', b's'])),
            "the wire spelling replaces the JSON spelling of the same component"
        );
        // `exclude` filters the wire map exactly like the JSON one.
        let excluded = r#"{
            "pools": [{
                "rolls": 1.0,
                "entries": [{
                    "type": "minecraft:item",
                    "name": "minecraft:white_banner",
                    "functions": [{
                        "function": "minecraft:copy_components",
                        "source": "block_entity",
                        "include": ["minecraft:banner_patterns"],
                        "exclude": ["minecraft:banner_patterns"]
                    }]
                }]
            }]
        }"#;
        let excluded = jparse(excluded.as_bytes()).expect("exclude table");
        let mut rng = Lcg::new(3);
        let items = evaluate_loot_table(&excluded, &ctx, &mut rng, &builtin_loot_resolvers());
        assert!(items[0].components.is_empty());
    }
}

/// The single-owner contract: every 1.21.1 `LootItemConditions` type and every
/// `LootItemFunctions` type is answered here, and the two composite families
/// (`sequence`/`reference`/`filtered`) resolve through the same registries the
/// datapack loader publishes.
#[cfg(test)]
mod loot_unification_tests {
    use super::*;

    fn resolvers() -> LootResolvers<'static> {
        builtin_loot_resolvers()
    }

    fn apply(body: &str, item: &mut LootItem, ctx: &LootContext) {
        let res = resolvers();
        let mut rng = Lcg::new(3);
        assert!(
            super::loot_test_support::apply_item_modifier_json(body, item, ctx, &mut rng, &res),
            "the modifier document parses: {body}"
        );
    }

    fn holds(body: &str, ctx: &LootContext) -> bool {
        let condition = jparse(body.as_bytes()).expect("condition parses");
        let res = resolvers();
        let mut rng = Lcg::new(9);
        condition_holds(&condition, ctx, &mut rng, &res)
    }

    /// One minimal document per `LootItemConditions` member, spelled exactly as
    /// the 1.21.1 registry names it (`eve.<clinit>`).
    fn vanilla_condition_documents() -> Vec<(&'static str, String)> {
        vec![
            (
                "inverted",
                r#"{"condition":"minecraft:inverted","term":{"condition":"minecraft:random_chance","chance":0.0}}"#.to_string(),
            ),
            ("any_of", r#"{"condition":"minecraft:any_of","terms":[]}"#.to_string()),
            ("all_of", r#"{"condition":"minecraft:all_of","terms":[]}"#.to_string()),
            (
                "random_chance",
                r#"{"condition":"minecraft:random_chance","chance":0.0}"#.to_string(),
            ),
            (
                "random_chance_with_enchanted_bonus",
                r#"{"condition":"minecraft:random_chance_with_enchanted_bonus","enchantment":"minecraft:looting","unenchanted_chance":0.0,"enchanted_chance":{"type":"minecraft:linear","base":0.1,"per_level_above_first":0.1}}"#.to_string(),
            ),
            (
                "entity_properties",
                r#"{"condition":"minecraft:entity_properties","entity":"this","predicate":{}}"#.to_string(),
            ),
            ("killed_by_player", r#"{"condition":"minecraft:killed_by_player"}"#.to_string()),
            (
                "entity_scores",
                r#"{"condition":"minecraft:entity_scores","entity":"this","scores":{"points":{"min":1}}}"#.to_string(),
            ),
            (
                "block_state_property",
                r#"{"condition":"minecraft:block_state_property","block":"minecraft:oak_log"}"#.to_string(),
            ),
            (
                "match_tool",
                r#"{"condition":"minecraft:match_tool","predicate":{}}"#.to_string(),
            ),
            (
                "table_bonus",
                r#"{"condition":"minecraft:table_bonus","enchantment":"minecraft:looting","chances":[0.0]}"#.to_string(),
            ),
            (
                "survives_explosion",
                r#"{"condition":"minecraft:survives_explosion"}"#.to_string(),
            ),
            (
                "damage_source_properties",
                r#"{"condition":"minecraft:damage_source_properties","predicate":{}}"#.to_string(),
            ),
            (
                "location_check",
                r#"{"condition":"minecraft:location_check","predicate":{}}"#.to_string(),
            ),
            ("weather_check", r#"{"condition":"minecraft:weather_check"}"#.to_string()),
            (
                "reference",
                r#"{"condition":"minecraft:reference","name":"a9f:absent_predicate"}"#.to_string(),
            ),
            (
                "time_check",
                r#"{"condition":"minecraft:time_check","value":0}"#.to_string(),
            ),
            (
                "value_check",
                r#"{"condition":"minecraft:value_check","value":0,"range":0}"#.to_string(),
            ),
            (
                "enchantment_active_check",
                r#"{"condition":"minecraft:enchantment_active_check","active":true}"#.to_string(),
            ),
        ]
    }

    /// All 19 types are owned by this evaluator: none of them falls through to
    /// the unregistered-type record, and a genuinely unknown id still does.
    #[test]
    fn all_nineteen_vanilla_condition_types_are_owned_here() {
        let _guard = crate::world_guard();
        let documents = vanilla_condition_documents();
        assert_eq!(documents.len(), 19, "every LootItemConditions member is listed");
        let ctx = LootContext::default();
        for (id, body) in documents {
            let _ = holds(&body, &ctx);
            assert!(
                !unregistered_custom_loot_types().contains(&format!("minecraft:{id}")),
                "`{id}` must be dispatched, not recorded as an unknown type"
            );
            assert!(
                !unregistered_custom_loot_types().contains(&id.to_string()),
                "`{id}` must be dispatched, not recorded as an unknown type"
            );
        }
        // The same channel still reports a type nothing answers, so the
        // assertions above are not vacuous.
        let _ = holds(r#"{"condition":"mymod:absent_condition"}"#, &ctx);
        assert!(unregistered_custom_loot_types().contains(&"mymod:absent_condition".to_string()));
    }

    /// `minecraft:reference` resolves another `data/<ns>/predicate/*.json`
    /// through the registry the datapack loader publishes.
    #[test]
    fn a_condition_reference_resolves_the_published_predicate() {
        let _guard = crate::world_guard();
        predicate_bodies()
            .lock_unpoison()
            .insert(
                "a9f:raining_or_not".to_string(),
                r#"{"condition":"minecraft:weather_check"}"#.to_string(),
            );
        let referenced = holds(
            r#"{"condition":"minecraft:reference","name":"a9f:raining_or_not"}"#,
            &LootContext::default(),
        );
        predicate_bodies()
            .lock_unpoison()
            .remove("a9f:raining_or_not");
        assert!(referenced, "a nameless weather_check holds vacuously");
    }

    /// A `reference` cycle fails closed and is recorded instead of recursing.
    #[test]
    fn a_condition_reference_cycle_is_recorded() {
        let _guard = crate::world_guard();
        {
            let mut bodies = predicate_bodies().lock_unpoison();
            bodies.insert(
                "a9f:cycle_a".to_string(),
                r#"{"condition":"minecraft:reference","name":"a9f:cycle_b"}"#.to_string(),
            );
            bodies.insert(
                "a9f:cycle_b".to_string(),
                r#"{"condition":"minecraft:reference","name":"a9f:cycle_a"}"#.to_string(),
            );
        }
        let verdict = holds(
            r#"{"condition":"minecraft:reference","name":"a9f:cycle_a"}"#,
            &LootContext::default(),
        );
        let cycles = loot_test_support::loot_reference_cycles();
        {
            let mut bodies = predicate_bodies().lock_unpoison();
            bodies.remove("a9f:cycle_a");
            bodies.remove("a9f:cycle_b");
        }
        assert!(!verdict, "a cycle is not a satisfied predicate");
        assert!(
            cycles.iter().any(|id| id == "predicate:a9f:cycle_a"),
            "the cycle is recorded: {cycles:?}"
        );
    }

    /// `sequence` applies its members in document order through the same gate
    /// every other function path uses.
    #[test]
    fn sequence_applies_its_members_in_order() {
        let mut item = LootItem::new("minecraft:diamond");
        apply(
            r#"{"function":"sequence","functions":[{"function":"set_count","count":4},{"function":"set_item","item":"minecraft:stone"}]}"#,
            &mut item,
            &LootContext::default(),
        );
        assert_eq!(item.item, "minecraft:stone", "the later `set_item` wins");
        assert_eq!(item.count, 4, "the earlier `set_count` survives the type swap");
    }

    /// `filtered` gates its `modifier` on `item_filter`, which is the only reason
    /// the composite exists.
    #[test]
    fn filtered_gates_its_modifier_on_the_item_filter() {
        let body = r#"{"function":"filtered","item_filter":{"items":["minecraft:diamond"]},"modifier":{"function":"set_count","count":7}}"#;
        let mut diamond = LootItem::new("minecraft:diamond");
        apply(body, &mut diamond, &LootContext::default());
        assert_eq!(diamond.count, 7);
        let mut emerald = LootItem::new("minecraft:emerald");
        apply(body, &mut emerald, &LootContext::default());
        assert_eq!(emerald.count, 1, "the filter rejected the emerald");
    }

    /// A `reference` applies another `data/<ns>/item_modifier/*.json` body, and
    /// a cycle between two of them is recorded rather than recursing.
    #[test]
    fn an_item_modifier_reference_resolves_and_guards_cycles() {
        let _guard = crate::world_guard();
        note_item_modifier_body(
            "a9f:precious",
            r#"{"function":"set_name","name":{"text":"Precious"}}"#,
        );
        note_item_modifier_body(
            "a9f:modifier_loop_a",
            r#"{"function":"reference","name":"a9f:modifier_loop_b"}"#,
        );
        note_item_modifier_body(
            "a9f:modifier_loop_b",
            r#"{"function":"reference","name":"a9f:modifier_loop_a"}"#,
        );
        let mut item = LootItem::new("minecraft:diamond");
        apply(
            r#"{"function":"reference","name":"a9f:precious"}"#,
            &mut item,
            &LootContext::default(),
        );
        assert_eq!(
            item.components.get("minecraft:custom_name").map(String::as_str),
            Some(r#"{"text":"Precious"}"#)
        );
        let mut looped = LootItem::new("minecraft:emerald");
        apply(
            r#"{"function":"reference","name":"a9f:modifier_loop_a"}"#,
            &mut looped,
            &LootContext::default(),
        );
        let cycles = loot_test_support::loot_reference_cycles();
        assert!(
            cycles.iter().any(|id| id == "item_modifier:a9f:modifier_loop_a"),
            "the cycle is recorded: {cycles:?}"
        );
        assert!(looped.components.is_empty(), "a cycle writes nothing");
    }

    /// Each modifier writes the component the 1.21.1 style spells for it; a
    /// wrong component id here is a stack a client silently drops.
    #[test]
    fn the_modifier_components_match_the_vanilla_component_ids() {
        let ctx = LootContext::default();
        let mut item = LootItem::new("minecraft:diamond_sword");
        apply(
            r#"{"function":"set_lore","lore":[{"text":"first"}]}"#,
            &mut item,
            &ctx,
        );
        assert_eq!(
            item.components.get("minecraft:lore").map(String::as_str),
            Some(r#"[{"text":"first"}]"#)
        );
        apply(
            r#"{"function":"set_custom_data","tag":{"a":1}}"#,
            &mut item,
            &ctx,
        );
        assert_eq!(
            item.components.get("minecraft:custom_data").map(String::as_str),
            Some(r#"{"a":1}"#)
        );
        apply(
            r#"{"function":"set_custom_model_data","value":42}"#,
            &mut item,
            &ctx,
        );
        assert_eq!(
            item
                .components
                .get("minecraft:custom_model_data")
                .map(String::as_str),
            Some("42")
        );
        apply(
            r#"{"function":"set_attributes","modifiers":[{"id":"minecraft:base_attack_damage","attribute":"minecraft:attack_damage","operation":"add_value","amount":3.0,"slot":"mainhand"}]}"#,
            &mut item,
            &ctx,
        );
        let attributes = item
            .components
            .get("minecraft:attribute_modifiers")
            .cloned()
            .expect("set_attributes writes the modifier list");
        assert!(
            attributes.contains("minecraft:base_attack_damage"),
            "{attributes}"
        );
        apply(
            r#"{"function":"toggle_tooltips","toggles":{"minecraft:enchantments":false}}"#,
            &mut item,
            &ctx,
        );
        let tooltip = item
            .components
            .get("minecraft:tooltip_display")
            .cloned()
            .expect("toggle_tooltips writes the display component");
        assert!(tooltip.contains("minecraft:enchantments"), "{tooltip}");
        apply(
            r#"{"function":"set_item","item":"minecraft:stone"}"#,
            &mut item,
            &ctx,
        );
        assert_eq!(item.item, "minecraft:stone");
    }

    /// A stack already carrying components, a per-slot container and a merge
    /// mode all have to survive `modify_contents`/`set_contents`.
    #[test]
    fn container_functions_round_trip_the_slot_list() {
        let ctx = LootContext::default();
        let mut item = LootItem::new("minecraft:shulker_box");
        apply(
            r#"{"function":"set_contents","entries":[{"type":"minecraft:item","name":"minecraft:diamond","functions":[{"function":"set_count","count":2}]}]}"#,
            &mut item,
            &ctx,
        );
        let container = item
            .components
            .get("minecraft:container")
            .cloned()
            .expect("set_contents writes minecraft:container");
        assert!(container.contains("minecraft:diamond"), "{container}");
        assert!(container.contains("\"count\":2"), "{container}");
        apply(
            r#"{"function":"modify_contents","component":"minecraft:container","modifier":{"function":"set_count","count":5}}"#,
            &mut item,
            &ctx,
        );
        let modified = item
            .components
            .get("minecraft:container")
            .cloned()
            .expect("modify_contents rewrites the same component");
        assert!(modified.contains("\"count\":5"), "{modified}");
        assert!(modified.contains("\"slot\":0"), "{modified}");
    }

    /// An unknown function id reaches the same observable record an unknown
    /// condition id does, instead of the retired `_ => {}`.
    #[test]
    fn an_unknown_function_id_is_recorded() {
        let _guard = crate::world_guard();
        let mut item = LootItem::new("minecraft:emerald");
        apply(
            r#"{"function":"mymod:absent_function"}"#,
            &mut item,
            &LootContext::default(),
        );
        assert!(unregistered_custom_loot_types().contains(&"mymod:absent_function".to_string()));
    }
}
