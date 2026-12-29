// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure Vanilla 1.21.1 loot-table engine extracted from `src/chest_loot.rs`.
//! Host-specific stores, diagnostic ledgers, tag/instrument registries, and
//! mounted/JAR table lookup are injected explicitly via [`LootHost`].

pub mod conditions;
pub mod eval;
pub mod functions;

pub use conditions::{
    condition_holds, conditions_pass, tag_members_or_pinned, ENCHANTMENT_SMELTS_LOOT,
    REGULAR_GOAT_HORNS,
};
pub use eval::{
    expand_candidates, loot_items_to_container_entries, produce_candidate, roll_loot_pools,
    split_loot_items_for_container, evaluate_loot_table, CREEPER_DROP_MUSIC_DISCS,
};
pub use functions::{
    apply_functions, apply_item_modifier, apply_item_modifier_json, apply_one_function,
    component_json, custom_data_apply_op, custom_data_path_get, custom_data_path_steps,
    custom_data_set_at, enchant_randomly, enchant_with_levels, enchantment_candidates,
    enchantment_power, enchantments_compatible, loot_enchantment_options, select_enchantments,
    stack_enchant, weighted_enchantment_pick,
};

use megu_core::MutexExt;
use megu_worldgen::generation_math::Lcg;
pub use megu_worldgen::json::{jparse, J};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};

/// Explicit host callbacks supplied by the root server crate.
#[derive(Clone, Copy)]
pub struct LootHost {
    pub stores: fn() -> &'static ChestLootStoresRoot,
    pub diag_note_once: fn(&'static str, &str, usize) -> bool,
    pub diag_note_entries: fn(&'static str) -> Vec<String>,
    pub tag_members_loaded: fn(&str, &str) -> Option<Vec<String>>,
    pub item_tag_members: fn(&str) -> Vec<String>,
    pub enchantment_tag_members: fn(&str) -> Vec<String>,
    pub instrument_registry_id: fn(&str) -> Option<i64>,
    pub loot_table_body_json: fn(&str) -> Option<String>,
}

/// Normalize a resource id to the `minecraft:` namespace.
pub(crate) fn dp_norm_id(id: &str) -> String {
    megu_server_files::datapack_parsers::dp_norm_id(id)
}

pub type LootBlockState = (String, BTreeMap<String, String>);

/// `parsed_loot_table`'s cache: the parsed table keyed by
/// `(content_revision, table id)`, with `None` caching "no such table".
pub type ParsedLootTableCache = OnceLock<Mutex<HashMap<(u64, String), Option<std::sync::Arc<J>>>>>;

// Reuse the canonical workspace JSON value (`megu_worldgen::json::{J, jparse}`,
// backed by `megu_core::json`) rather than maintaining a second `J` enum.

pub fn js<'a>(j: &'a J, key: &str) -> Option<&'a J> {
    j.get(key)
}

pub fn jstr(j: &J, key: &str) -> Option<String> {
    js(j, key).map(|v| v.str().to_string())
}

pub fn jnum(j: &J, key: &str) -> Option<f64> {
    js(j, key).map(|v| v.num())
}

pub fn jint(j: &J, key: &str, default: i32) -> i32 {
    jnum(j, key).unwrap_or(default as f64) as i32
}

pub fn jbool(j: &J, key: &str, default: bool) -> bool {
    match js(j, key) {
        Some(J::Num(n)) => *n != 0.0,
        Some(J::Str(s)) => s == "true",
        _ => default,
    }
}

pub fn jarr<'a>(j: &'a J, key: &str) -> Option<&'a Vec<J>> {
    js(j, key).and_then(J::as_arr)
}

/// `J` renders numbers without a fractional part as integers, so a component
/// patch keeps `16` instead of `16.0` like the JSON the author wrote.
fn json_number_text(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

fn push_json_string(out: &mut String, text: &str) {
    megu_core::json::write_json_string(out, text);
}

/// Render one parsed value back to compact JSON. Component payloads stay JSON
/// text rather than a second typed model, so a datapack's component patch
/// round-trips without this module having to know every component's schema.
fn render_json(value: &J, out: &mut String) {
    match value {
        J::Null => out.push_str("null"),
        J::Num(n) => out.push_str(&json_number_text(*n)),
        J::Str(text) => push_json_string(out, text),
        J::Arr(items) => {
            out.push('[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                render_json(item, out);
            }
            out.push(']');
        }
        J::Obj(fields) => {
            out.push('{');
            for (idx, (key, value)) in fields.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                push_json_string(out, key);
                out.push(':');
                render_json(value, out);
            }
            out.push('}');
        }
    }
}

pub fn render_json_text(value: &J) -> String {
    let mut out = String::new();
    render_json(value, &mut out);
    out
}

/// One container slot filled from a rolled table, in the legacy entry shape.
///
/// This is **not** a production loot path: every live producer materializes
/// [`LootItem`]s through the component-aware `loot_item_to_stack_logged`
/// converter, because this entry type can only carry a slot, a count and one
/// stored enchantment. It survives for two seams that are still exercised: the
/// entry-shaped `chest minecart` fallback ([`abandoned_mineshaft`]), which fails
/// closed when no source mounts the table, and the pinned mineshaft oracle in
/// `chest_loot_tests` that proves the mounted
/// `minecraft:chests/abandoned_mineshaft` document rolls the same 19 seeds.
/// Any new consumer must use [`evaluate_loot_table_by_id`] instead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LootEntry {
    pub slot: i16,
    /// Item id transported from the evaluated table. Runtime consumers validate
    /// it against their registry; this pure layer must not silently censor ids.
    pub item: String,
    pub count: u8,
    pub enchantment: Option<(String, i32)>,
}

/// `Mth.nextInt(RandomSource, int, int)`: returns `min` with zero RNG draws
/// when `min >= max`.
pub fn mth_next_int(rng: &mut Lcg, min: i32, max: i32) -> i32 {
    if min >= max {
        min
    } else {
        rng.next_bound(max - min + 1) + min
    }
}

/// `Util.shuffle(List, RandomSource)` (Fisher-Yates from the tail).
pub fn util_shuffle<T>(list: &mut [T], rng: &mut Lcg) {
    for i in (2..=list.len()).rev() {
        let j = rng.next_bound(i as i32) as usize;
        list.swap(i - 1, j);
    }
}

/// The legacy-entry bridge for a mounted mineshaft table: the same complete JSON
/// evaluator as generated chest loot, lowered into [`LootEntry`].
///
/// Compatibility seam only. Live chest minecarts and container fills resolve the
/// body themselves and materialize components (see
/// `menus_and_items::unpack_loot_table_json_at`), so this runs only for the
/// entry-shaped API: the pinned mineshaft oracle and the minecart entry
/// fallback. Entry conversion keeps the stored enchantment and drops other
/// component patches by construction.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LootEnchantmentFact {
    pub weight: i32,
    pub max_level: i32,
    /// `(base, per_level_above_first)` for `min_cost` / `max_cost`.
    pub min_cost: (i32, i32),
    pub max_cost: (i32, i32),
    /// `supported_items` members.
    pub supported_items: Vec<String>,
    /// `primary_items` members; `None` when the datapack leaves the field out.
    pub primary_items: Option<Vec<String>>,
    /// `exclusive_set` members.
    pub exclusive_set: Vec<String>,
}

impl LootEnchantmentFact {
    pub fn supports(&self, item: &str) -> bool {
        self.supported_items
            .iter()
            .any(|member| member.as_str() == item)
    }

    /// `Enchantment.isPrimaryItem`: supported always, `primary_items` only when
    /// the datapack defines it.
    fn is_primary(&self, item: &str) -> bool {
        self.supports(item)
            && self
                .primary_items
                .as_ref()
                .is_none_or(|members| members.iter().any(|member| member.as_str() == item))
    }
}

/// Registries the pure evaluator cannot know on its own. Callers supply
/// callbacks so this module stays independent of runtime item/tag registries.
pub struct LootResolvers<'a> {
    /// `minecraft:tag`: tag id -> item ids contained in the tag.
    pub tags: &'a dyn Fn(&str) -> Vec<String>,
    /// `minecraft:furnace_smelt`: item id -> smelted item id, if smeltable.
    pub smelt: &'a dyn Fn(&str) -> Option<String>,
    /// `minecraft:set_damage`: item id -> maximum damage (durability).
    pub max_damage: &'a dyn Fn(&str) -> i32,
    /// One loaded `enchantment` definition by id.
    pub enchantment: &'a dyn Fn(&str) -> Option<LootEnchantmentFact>,
    /// Every registered enchantment id, in registry iteration order.
    pub all_enchantments: &'a dyn Fn() -> Vec<String>,
    /// `#tag` members from the `enchantment` tag registry.
    pub enchantment_tag: &'a dyn Fn(&str) -> Vec<String>,
    /// `Item.getEnchantmentValue` by item id.
    pub item_enchantability: &'a dyn Fn(&str) -> i32,
}

/// Non-RNG inputs to condition and function evaluation.
#[derive(Clone, Debug, Default)]
pub struct LootContext {
    /// `minecraft:killed_by_player`.
    pub killed_by_player: bool,
    /// Enchantment levels on the tool/attacker used for this roll.
    pub enchantments: BTreeMap<String, i32>,
    /// Luck used by pool `bonus_rolls` and entry `quality`.
    pub luck: f32,
    /// `minecraft:entity_properties` flags for the looted entity itself.
    pub this_on_fire: bool,
    pub this_is_baby: bool,
    /// `minecraft:entity_properties` flags for the attacker/killer entity.
    pub attacker_on_fire: bool,
    pub attacker_is_baby: bool,
    /// Entity-type predicates: `this` is the looted entity, `attacker` /
    /// `direct_attacker` the entity that damaged or killed it. `None` means
    /// the caller cannot prove a type, so type predicates fail closed.
    pub this_entity_type: Option<String>,
    pub attacker_entity_type: Option<String>,
    /// Entity-type predicate input for `entity: "direct_attacker"`: the
    /// projectile/explosion entity `DamageSource.getDirectEntity()` names,
    /// which is not the killer for ranged damage. `None` fails closed.
    pub direct_attacker_entity_type: Option<String>,
    /// `entity_properties` `predicate.equipment` for `entity: "direct_attacker"`:
    /// the direct entity's equipment enchantment levels. `None` is vanilla's
    /// "the direct entity is not a `LivingEntity`" — an arrow, thrown trident or
    /// explosion carries no equipment, so `#minecraft:smelts_loot` must fail and
    /// a projectile kill loots raw meat even when the shooter's Fire Aspect
    /// sword is burning. Melee sets `Some(attacker equipment)`.
    ///
    /// `entity: "this"` equipment stays fail-closed: the death snapshot carries
    /// no per-slot mob equipment, and no 1.21.1 table reads it.
    pub direct_attacker_equipment: Option<BTreeMap<String, i32>>,
    /// `type_specific.size` for slime-like entities.
    pub this_entity_size: Option<i32>,
    /// `type_specific.in_open_water` for `minecraft:fishing_hook`.
    pub this_in_open_water: bool,
    /// `type_specific.is_captain` for `minecraft:raider`.
    pub this_is_captain: bool,
    /// `damage_source_properties` lightning tag (`minecraft:is_lightning`).
    pub damage_source_is_lightning: bool,
    /// `location_check` biome predicate input; `None` fails closed.
    pub biome: Option<String>,
    /// `minecraft:block_state_property` / `minecraft:copy_state`: the looted
    /// block, when the caller can name it, plus the state properties it reads.
    /// An absent id fails those conditions closed instead of guessing.
    pub block_id: Option<String>,
    pub block_properties: BTreeMap<String, String>,
    /// `location_check` `predicate.block`: the block id and state properties at
    /// the condition's `(offsetX, offsetY, offsetZ)`, pre-resolved by the
    /// caller that can see the world — vanilla reads a `LevelReader` block
    /// predicate at the loot position plus those offsets (the tall-grass and
    /// large-fern tables check the matching `half` one block away). A missing
    /// entry fails the predicate closed.
    pub location_blocks: BTreeMap<(i32, i32, i32), LootBlockState>,
    /// `LootContextParams.EXPLOSION_RADIUS`: `None` outside an explosion, which
    /// is what makes `survives_explosion` and `explosion_decay` inert.
    pub explosion_radius: Option<f32>,
    /// `minecraft:time_check`: `Level.getDayTime()` at the moment the condition
    /// is evaluated. Vanilla reads it off the `LootContext`'s level, so this is
    /// a level fact and not a param; `None` means no level can be read and the
    /// condition fails closed.
    pub world_time: Option<i64>,
    /// `minecraft:weather_check`: `Level.isRaining()` / `isThundering()`.
    pub raining: Option<bool>,
    pub thundering: Option<bool>,
    /// `minecraft:enchantment_active_check`:
    /// `LootContextParams.ENCHANTMENT_ACTIVE`, which only the trial-chamber
    /// vault param set defines.
    pub enchantment_active: Option<bool>,
    /// `minecraft:entity_scores`: scoreboard scores by `LootContext.EntityTarget`
    /// id (`this`, `attacker`, `direct_attacker`, `killer`, `killer_player`) and
    /// then objective. A target with no entry is an entity the context does not
    /// carry, which fails the condition closed exactly like `getParamOrNull`
    /// returning `null`; a target with an empty map is a present entity that
    /// holds no score.
    pub entity_scores: BTreeMap<String, BTreeMap<String, i32>>,
    /// `minecraft:copy_name`: the display name behind each
    /// `CopyNameFunction.NameSource` id (`this`, `killer`, `block_entity`).
    pub entity_names: BTreeMap<String, String>,
    /// `minecraft:fill_player_head`: `THIS_ENTITY`'s game profile, already
    /// rendered as the `minecraft:profile` component JSON.
    pub this_game_profile: Option<String>,
    /// `minecraft:copy_custom_data` `source: "this"`: the looted entity's own
    /// `minecraft:custom_data` payload. `source: "block_entity"` reads the same
    /// component out of [`LootContext::source_components`] instead.
    pub this_custom_data: Option<String>,
    /// `entity_properties` `flags` a caller could not prove for `this` entity —
    /// vanilla's flag keys (`is_on_fire`, `is_baby`). A predicate that names one
    /// of them is answered `false` *and* traced, so a projection that drops the
    /// live entity state (an `/execute` source keeps the type but not the fire
    /// clock) is visible instead of silently narrowing the predicate to the two
    /// defaulted booleans above.
    pub unproven_entity_flags: Vec<String>,
    /// `minecraft:match_tool`: the tool/item the roll was made with.
    pub tool_item: Option<String>,
    /// `minecraft:copy_components`: components (`id -> JSON value`) the looted
    /// block entity carries. Populated by the container/fill layer; an empty
    /// map copies nothing.
    pub source_components: BTreeMap<String, String>,
    /// The same `minecraft:copy_components` source in its authoritative form:
    /// the block entity's component wire payloads, `(component id, payload)`,
    /// keyed by the component name so `include`/`exclude` match the spelling
    /// the loot table uses. Vanilla's source is
    /// `BlockEntity.collectComponents()`, i.e. those very payloads, so a live
    /// block entity hands them over verbatim and the loot roll carries them
    /// without a second NBT→JSON projection of the same data. When both maps
    /// name one component the wire payload wins; `source_components` stays the
    /// JSON-text spelling a datapack or a test can set.
    pub source_wire_components: BTreeMap<String, (i64, Vec<u8>)>,
    /// `minecraft:dynamic` entry payload — what vanilla's `DynamicLoot` reads
    /// off the `BLOCK_ENTITY`/`CONTAINER` loot parameters:
    ///
    /// `dynamic_sherds` is the decorated pot's four decoration slots as item
    /// ids (sherds or `minecraft:brick` for empty slots). An empty list is the
    /// un-decorated pot, which vanilla still answers with four bricks.
    ///
    /// `dynamic_contents` is a container's stored stacks (a shulker box's
    /// `Items`), carried as full `LootItem`s so counts and rolled components
    /// survive the hand-off.
    pub dynamic_sherds: Vec<String>,
    pub dynamic_contents: Vec<LootItem>,
}

impl LootContext {
    /// Accept both `looting` and `minecraft:looting` spellings in the map
    /// and in the queried id.
    pub fn enchantment_level(&self, id: &str) -> i32 {
        let bare = id.strip_prefix("minecraft:").unwrap_or(id);
        self.enchantments
            .get(id)
            .or_else(|| self.enchantments.get(bare))
            .copied()
            .unwrap_or(0)
    }
}

/// Prefix that marks a `LootItem.components` value as an already-encoded wire
/// payload rather than the JSON text a datapack spells.
///
/// `copy_components` with `source: block_entity` copies whatever the block
/// entity's own component map holds — vanilla `BlockEntity.collectComponents()`
/// — and every live block entity here already owns those payloads in wire form.
/// Rendering them into JSON only so the materializer can encode them back would
/// be the second projection `AGENTS.md` forbids, so the payload rides the
/// existing text map behind this marker. A JSON text component always starts
/// with `"`, `{`, `[`, a digit or a `true`/`false`/`null` initial, never with a
/// NUL, so the two forms cannot collide.
const WIRE_COMPONENT_MARKER: &str = "\u{0}megu-wire:";

/// Encode a pre-encoded component payload for [`LootItem::components`].
/// `ty` is the `minecraft:data_component_type` id, so the materializer can
/// splice the bytes without consulting the component registry again.
pub fn wire_component_value(ty: i64, payload: &[u8]) -> String {
    let mut out = String::with_capacity(WIRE_COMPONENT_MARKER.len() + 24 + payload.len() * 2);
    out.push_str(WIRE_COMPONENT_MARKER);
    out.push_str(&ty.to_string());
    out.push(':');
    for &byte in payload {
        out.push(HEX_DIGITS[usize::from(byte >> 4)] as char);
        out.push(HEX_DIGITS[usize::from(byte & 0xf)] as char);
    }
    out
}

/// Decode a [`LootItem::components`] value produced by
/// [`wire_component_value`]: the component id and the raw wire payload.
/// `None` for every ordinary JSON-spelled value.
pub fn parse_wire_component_value(value: &str) -> Option<(i64, Vec<u8>)> {
    let rest = value.strip_prefix(WIRE_COMPONENT_MARKER)?;
    let (ty, hex) = rest.split_once(':')?;
    let ty = ty.parse::<i64>().ok()?;
    let digits = hex.as_bytes();
    if digits.len() % 2 != 0 {
        return None;
    }
    let mut payload = Vec::with_capacity(digits.len() / 2);
    for pair in digits.chunks(2) {
        let hi = hex_digit(pair[0])?;
        let lo = hex_digit(pair[1])?;
        payload.push((hi << 4) | lo);
    }
    Some((ty, payload))
}

const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

/// One stack produced by the generic evaluator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LootItem {
    pub item: String,
    pub count: i32,
    pub enchantment: Option<(String, i32)>,
    pub damage: i32,
    /// `set_potion` / `set_ominous_bottle_amplifier` payload: the potion id the
    /// stack carries, when one was rolled.
    pub potion: Option<String>,
    /// `set_stew_effect` payload: every `SuspiciousStewEffects.Entry` vanilla
    /// adds — `(mob effect id, duration in ticks)`. This is the
    /// `minecraft:suspicious_stew_effects` component, not a potion: vanilla's
    /// `SetStewEffectFunction` writes the whole list the function names, not
    /// just its first entry.
    pub stew_effects: Vec<(String, i32)>,
    /// `exploration_map` parameters. The map id and target coordinates are
    /// container/player-context dependent, so the evaluator carries the recipe
    /// of the map and the fill layer materializes the real map record.
    pub exploration_map: Option<ExplorationMapLoot>,
    /// Component patch (`id -> compact JSON value`) applied by `set_name`,
    /// `set_components`, `copy_components`, `copy_state` and `set_instrument`.
    /// A `minecraft:max_stack_size` patch also caps the count this module can
    /// emit, since the legacy container entry type only models durability and
    /// stored enchantments. A value [`parse_wire_component_value`] recognizes
    /// is an already-encoded wire payload (`copy_components` of a live block
    /// entity) and is spliced verbatim instead of being JSON-parsed.
    pub components: BTreeMap<String, String>,
}

/// Parameters carried by the vanilla `exploration_map` loot function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExplorationMapLoot {
    pub destination: String,
    pub decoration: String,
    pub zoom: i32,
}

impl LootItem {
    pub fn new(item: &str) -> Self {
        LootItem {
            item: item.to_string(),
            count: 1,
            enchantment: None,
            damage: 0,
            potion: None,
            stew_effects: Vec::new(),
            exploration_map: None,
            components: BTreeMap::new(),
        }
    }
}

/// Evaluate a `minecraft:linear` number provider at an enchantment level:
/// `base + per_level_above_first * (level - 1)` (`daj$e.a(int)`).
pub fn linear_f32(j: &J, level: i32) -> f32 {
    let base = jnum(j, "base").unwrap_or(0.0) as f32;
    let per = jnum(j, "per_level_above_first").unwrap_or(0.0) as f32;
    base + per * (level - 1) as f32
}

/// Float number provider: a bare number, `minecraft:uniform`, or
/// `minecraft:linear` (which is level-aware).
pub fn number_f32(j: Option<&J>, rng: &mut Lcg, level: i32) -> f32 {
    let Some(j) = j else { return 0.0 };
    match j {
        J::Num(n) => *n as f32,
        J::Obj(_) => match jstr(j, "type").unwrap_or_default().as_str() {
            "minecraft:constant" => jnum(j, "value").unwrap_or(0.0) as f32,
            "minecraft:uniform" => {
                let min = jnum(j, "min").unwrap_or(0.0) as f32;
                let max = jnum(j, "max").unwrap_or(0.0) as f32;
                min + (max - min) * rng.next_f32()
            }
            "minecraft:binomial" => number_binomial_i32(j, rng, level) as f32,
            "minecraft:linear" => linear_f32(j, level),
            _ => 0.0,
        },
        _ => 0.0,
    }
}


/// `minecraft:binomial`: `n` independent Bernoulli trials at probability `p`.
/// Both parameters are number providers in vanilla, so their draws remain in
/// the same continuous stream before the trial draws.
pub fn number_binomial_i32(j: &J, rng: &mut Lcg, level: i32) -> i32 {
    let n = number_i32(j.get("n"), rng, level).max(0);
    let p = number_f32(j.get("p"), rng, level).clamp(0.0, 1.0);
    let mut successes = 0;
    for _ in 0..n {
        if rng.next_f32() < p {
            successes += 1;
        }
    }
    successes
}

/// Integer number provider. Integral uniform bounds use the same
/// `nextInt(max - min + 1) + min` draw as `Mth.nextInt`.
pub fn number_i32(j: Option<&J>, rng: &mut Lcg, level: i32) -> i32 {
    let Some(j) = j else { return 0 };
    match j {
        J::Num(n) => *n as i32,
        J::Obj(_) => match jstr(j, "type").unwrap_or_default().as_str() {
            "minecraft:constant" => jnum(j, "value").unwrap_or(0.0) as i32,
            "minecraft:uniform" => {
                let min = jnum(j, "min").unwrap_or(0.0);
                let max = jnum(j, "max").unwrap_or(0.0);
                if min.fract() == 0.0 && max.fract() == 0.0 {
                    mth_next_int(rng, min as i32, max as i32)
                } else {
                    number_f32(Some(j), rng, level).floor() as i32
                }
            }
            "minecraft:binomial" => number_binomial_i32(j, rng, level),
            "minecraft:linear" => linear_f32(j, level).floor() as i32,
            _ => 0,
        },
        _ => 0,
    }
}

/// A predicate flag absent from the JSON is not checked; when present the
/// entity's flag must equal it (including an explicit `false`).

pub type CustomLootCondition =
    std::sync::Arc<dyn Fn(&J, &LootContext, &mut Lcg) -> bool + Send + Sync>;

/// A loot function a mod defines (`mymod:double_drop`): the parsed function, the
/// stack it may rewrite, the context and the roll's RNG.
pub type CustomLootFunction =
    std::sync::Arc<dyn Fn(&J, &mut LootItem, &LootContext, &mut Lcg) + Send + Sync>;

/// Bound on the registered handlers, conditions and functions together.
const MAX_CUSTOM_LOOT_HANDLERS: usize = 256;
/// Bound on the distinct unregistered type names retained for observation.
pub const MAX_OBSERVED_LOOT_TYPES: usize = 512;

#[derive(Default)]
pub struct CustomLootHandlers {
    conditions: HashMap<String, CustomLootCondition>,
    functions: HashMap<String, CustomLootFunction>,
    /// Type ids a loot table named that no handler answers, in first-seen order.
    unregistered: Vec<String>,
}

impl CustomLootHandlers {
    fn handler_count(&self) -> usize {
        self.conditions.len() + self.functions.len()
    }

    fn remember_unregistered(&mut self, id: &str) {
        if self.unregistered.len() >= MAX_OBSERVED_LOOT_TYPES
            || self.unregistered.iter().any(|held| held == id)
        {
            return;
        }
        self.unregistered.push(id.to_owned());
    }
}

#[derive(Default)]
pub struct ChestLootStoresRoot {
    pub custom_handlers: Mutex<CustomLootHandlers>,
    pub predicate_bodies: Mutex<HashMap<String, String>>,
    pub item_modifier_bodies: Mutex<HashMap<String, String>>,
    pub enchantment_facts: Mutex<HashMap<(u64, String), LootEnchantmentFact>>,
    pub vanilla_table_bodies: Mutex<HashMap<String, &'static str>>,
}
pub fn custom_loot_handlers(host: &LootHost) -> &'static Mutex<CustomLootHandlers> {
    &(host.stores)().custom_handlers
}

/// Live handler count, mirrored outside the registry lock so the vanilla path skips
/// the lock entirely with one relaxed load.
static CUSTOM_LOOT_HANDLER_COUNT: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// The registry key for a loot type id: a bare id is the `minecraft` namespace, so a
/// handler registered as `random_chance` and a table writing `minecraft:random_chance`
/// meet in one slot.
fn custom_loot_type_id(id: &str) -> String {
    let id = id.trim();
    if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    }
}

/// Register (or replace) a mod's loot-condition handler. `Err` names why the
/// registry refused it: an empty id, or the table already holding
/// `MAX_CUSTOM_LOOT_HANDLERS`.
pub fn register_custom_loot_condition(
    host: &LootHost,
    id: &str,
    handler: CustomLootCondition,
) -> Result<(), String> {
    let id = custom_loot_type_id(id);
    if id == "minecraft:" {
        return Err("custom loot condition id is empty".to_string());
    }
    let mut handlers = custom_loot_handlers(host)
        .lock_unpoison();
    if !handlers.conditions.contains_key(&id) && handlers.handler_count() >= MAX_CUSTOM_LOOT_HANDLERS {
        return Err(format!("custom loot handler table is full; refusing '{id}'"));
    }
    handlers.conditions.insert(id, handler);
    CUSTOM_LOOT_HANDLER_COUNT.store(handlers.handler_count(), std::sync::atomic::Ordering::Relaxed);
    Ok(())
}

/// Register (or replace) a mod's loot-function handler.
pub fn register_custom_loot_function(
    host: &LootHost,
    id: &str,
    handler: CustomLootFunction,
) -> Result<(), String> {
    let id = custom_loot_type_id(id);
    if id == "minecraft:" {
        return Err("custom loot function id is empty".to_string());
    }
    let mut handlers = custom_loot_handlers(host)
        .lock_unpoison();
    if !handlers.functions.contains_key(&id) && handlers.handler_count() >= MAX_CUSTOM_LOOT_HANDLERS {
        return Err(format!("custom loot handler table is full; refusing '{id}'"));
    }
    handlers.functions.insert(id, handler);
    CUSTOM_LOOT_HANDLER_COUNT.store(handlers.handler_count(), std::sync::atomic::Ordering::Relaxed);
    Ok(())
}

/// Drop every handler registered under `id`; `true` when one existed.
pub fn unregister_custom_loot_handlers(host: &LootHost, id: &str) -> bool {
    let id = custom_loot_type_id(id);
    let mut handlers = custom_loot_handlers(host)
        .lock_unpoison();
    let condition = handlers.conditions.remove(&id).is_some();
    let function = handlers.functions.remove(&id).is_some();
    CUSTOM_LOOT_HANDLER_COUNT.store(handlers.handler_count(), std::sync::atomic::Ordering::Relaxed);
    condition || function
}

/// The type ids loot tables named that no handler answers, in first-seen order: an
/// unregistered mod condition or function is observable here instead of failing
/// closed with no trace of the type a consumer is missing.
pub fn unregistered_custom_loot_types(host: &LootHost) -> Vec<String> {
    custom_loot_handlers(host)
        .lock_unpoison()
        .unregistered
        .clone()
}

// A mod loader owns the registration side, so nothing in this crate calls it.
// Pinning the entry points keeps the published surface type-checked.
// The publishing half of the two reference registries, and the
// document-shaped modifier entry points, are called by the datapack loader and
// by `/item modify` — a follow-up commit that owns those files. Pinning each
// signature keeps the published seam type-checked instead of letting an
// unused-function warning hide a broken one.

/// The registered handler for one condition id. The fast path is a single relaxed
/// load: with nothing registered the table is never locked.
pub fn custom_loot_condition(host: &LootHost, id: &str) -> Option<CustomLootCondition> {
    if CUSTOM_LOOT_HANDLER_COUNT.load(std::sync::atomic::Ordering::Relaxed) == 0 {
        return None;
    }
    custom_loot_handlers(host)
        .lock_unpoison()
        .conditions
        .get(id)
        .cloned()
}

/// The registered handler for one function id, behind the same count gate.
pub fn custom_loot_function(host: &LootHost, id: &str) -> Option<CustomLootFunction> {
    if CUSTOM_LOOT_HANDLER_COUNT.load(std::sync::atomic::Ordering::Relaxed) == 0 {
        return None;
    }
    custom_loot_handlers(host)
        .lock_unpoison()
        .functions
        .get(id)
        .cloned()
}

/// Record one type id no handler answered. Only the fail-closed path calls this, so a
/// vanilla table never pays for it.
pub fn remember_unregistered_loot_type(host: &LootHost, id: &str) {
    custom_loot_handlers(host)
        .lock_unpoison()
        .remember_unregistered(id);
}

pub fn remember_missing_loot_enchantment(host: &LootHost, id: &str) {
    let _ = (host.diag_note_once)("loot_missing_enchantments", id, MAX_OBSERVED_LOOT_TYPES);
}

/// The enchantment ids no loaded registry entry described, in first-seen order.
pub fn missing_loot_enchantments(host: &LootHost) -> Vec<String> {
    (host.diag_note_entries)("loot_missing_enchantments")
}

// ---------------------------------------------------------------------------
// `reference` resolution. `minecraft:reference` names another document in the
// same registry (`data/<ns>/predicate/` for conditions,
// `data/<ns>/item_modifier/` for functions), so both registries live here: the
// evaluator that resolves a reference is the one that must own the store.
// ---------------------------------------------------------------------------

/// Ceiling on each `data/<ns>/{predicate,item_modifier}/*.json` registry. The
/// enabled pack set is the real bound (vanilla ships a few dozen documents), so
/// a pack list past this is malformed or adversarial rather than real: the
/// excess is dropped by id order — never by `HashMap` order, so two loads of the
/// same packs keep the same documents — and the drop is reported instead of the
/// registry growing with the pack list.
const MAX_LOOT_DOCUMENTS: usize = 4096;

/// Drop every document past [`MAX_LOOT_DOCUMENTS`], by id order, and say so.
fn bound_loot_documents(kind: &str, bodies: &mut HashMap<String, String>) {
    if bodies.len() <= MAX_LOOT_DOCUMENTS {
        return;
    }
    let mut ids: Vec<String> = bodies.keys().cloned().collect();
    ids.sort_unstable();
    for id in ids.iter().skip(MAX_LOOT_DOCUMENTS) {
        bodies.remove(id);
    }
    eprintln!(
        "megu-server: loot: the {kind} registry carries more than {MAX_LOOT_DOCUMENTS} \
         documents; the ids past that ceiling are not published"
    );
}

/// `data/<ns>/predicate/*.json` bodies keyed `ns:path`. The datapack loader
/// publishes this map; every `predicate/*` consumer — the command executor's
/// `execute if predicate`, a loot table's `reference` — reads the one map.
pub fn predicate_bodies(host: &LootHost) -> &'static Mutex<HashMap<String, String>> {
    &(host.stores)().predicate_bodies
}

/// Replace the whole predicate registry. The loader builds a fresh map per pack
/// set and publishes it once, so a `/reload` that drops a predicate cannot leave
/// the previous body behind.
pub fn publish_predicate_bodies(host: &LootHost, mut bodies: HashMap<String, String>) {
    bound_loot_documents("predicate", &mut bodies);
    *predicate_bodies(host).lock_unpoison() = bodies;
}

/// The raw JSON body of predicate `ns:path` (a bare path reads as `minecraft:`).
pub fn predicate_body(host: &LootHost, id: &str) -> Option<String> {
    predicate_bodies(host)
        .lock_unpoison()
        .get(&loot_id(id))
        .cloned()
}

/// `data/<ns>/item_modifier/*.json` bodies keyed `ns:path`.
pub fn item_modifier_bodies(host: &LootHost) -> &'static Mutex<HashMap<String, String>> {
    &(host.stores)().item_modifier_bodies
}

/// Replace the whole item-modifier registry, with the same reload semantics as
/// [`publish_predicate_bodies`].
pub fn publish_item_modifier_bodies(host: &LootHost, mut bodies: HashMap<String, String>) {
    bound_loot_documents("item_modifier", &mut bodies);
    *item_modifier_bodies(host).lock_unpoison() = bodies;
}

/// Record one `data/<ns>/item_modifier/*.json` body. The incremental form exists
/// for a loader that walks packs file by file; [`publish_item_modifier_bodies`]
/// is the whole-set form a `/reload` uses.
///
/// The store stops taking new ids at [`MAX_LOOT_DOCUMENTS`], which is the same
/// ceiling the whole-set form enforces, so the two paths publish the same set.
pub fn note_item_modifier_body(host: &LootHost, id: &str, body: &str) {
    let id = loot_id(id);
    let mut bodies = item_modifier_bodies(host)
        .lock_unpoison();
    if bodies.len() >= MAX_LOOT_DOCUMENTS && !bodies.contains_key(&id) {
        return;
    }
    bodies.insert(id, body.to_owned());
}

/// The raw JSON body of item modifier `ns:path`.
pub fn item_modifier_body(host: &LootHost, id: &str) -> Option<String> {
    item_modifier_bodies(host)
        .lock_unpoison()
        .get(&loot_id(id))
        .cloned()
}

/// Bound on nested `reference` resolution. Vanilla's own guard is a visited-set
/// hash of the condition/function instances it is already evaluating
/// (`ConditionReference` logs "Detected infinite loop in loot tables"); a name
/// stack plus a depth cap answers the same question without needing identity
/// hashes.

pub fn loot_id(id: &str) -> String {
    if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    }
}

