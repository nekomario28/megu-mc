//! Seeded 1.21.1 `minecraft:chests/abandoned_mineshaft` chest-loot table fill.
//! Produces exact vanilla `(slot, item, count, stored_enchantment)` entries from
//! a 48-bit `Lcg` seed without depending on runtime inventory or network types.
use crate::generation_math::Lcg;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Mutex, OnceLock};

/// One block state as a loot condition reads it: the block id plus the state
/// properties it was resolved with. `LocationCheck`/`BlockStateProperty` hand a
/// `BlockState` in this shape, so a `location_check` at an offset and the looted
/// block itself share one representation.
pub(crate) type LootBlockState = (String, BTreeMap<String, String>);

/// `parsed_loot_table`'s cache: the parsed table keyed by
/// `(content_revision, table id)`, with `None` caching "no such table".
type ParsedLootTableCache = OnceLock<Mutex<HashMap<(u64, String), Option<std::sync::Arc<J>>>>>;

// Minimal JSON value + parser for the generic loot evaluator. The
// module-layer ratchet forbids adding a `chest_loot -> json` source edge, so
// the canonical `megu_core::json` reader is used directly and lowered into
// the private `J` shape below. It accepts the subset vanilla loot tables use:
// objects, arrays, strings (with basic escapes), numbers and the
// true/false/null literals.
#[derive(Clone, Debug)]
pub(crate) enum J {
    Null,
    Num(f64),
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
}

impl J {
    pub(crate) fn num(&self) -> f64 {
        match self {
            J::Num(n) => *n,
            _ => 0.0,
        }
    }
    pub(crate) fn str(&self) -> &str {
        match self {
            J::Str(s) => s,
            _ => "",
        }
    }
    pub(crate) fn as_arr(&self) -> Option<&Vec<J>> {
        match self {
            J::Arr(a) => Some(a),
            _ => None,
        }
    }
    pub(crate) fn get(&self, key: &str) -> Option<&J> {
        match self {
            J::Obj(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
}

/// Bounds for loot-table documents: operator-supplied datapack JSON, so
/// node/byte ceilings stay off; the depth cap keeps the canonical recursive
/// reader fail-closed where the retired cursor recursed unbounded.
const LOOT_JSON_LIMITS: megu_core::json::JsonLimits = megu_core::json::JsonLimits {
    max_depth: 128,
    max_nodes: usize::MAX,
    max_bytes: usize::MAX,
};

/// Lower the canonical [`megu_core::json::JsonValue`] tree into `J`.
/// `true`/`false` surface as `Num(1.0)`/`Num(0.0)` exactly as the retired
/// cursor spelled them, so `jbool`/`jnum` callers see no change.
fn lower_json(value: megu_core::json::JsonValue) -> J {
    use megu_core::json::JsonValue as Core;
    match value {
        Core::Null => J::Null,
        Core::Bool(b) => J::Num(if b { 1.0 } else { 0.0 }),
        Core::Number(n) => J::Num(n),
        Core::String(s) => J::Str(s),
        Core::Array(items) => J::Arr(items.into_iter().map(lower_json).collect()),
        Core::Object(pairs) => J::Obj(
            pairs
                .into_iter()
                .map(|(k, v)| (k, lower_json(v)))
                .collect(),
        ),
    }
}

pub(crate) fn jparse(bytes: &[u8]) -> Option<J> {
    let text = std::str::from_utf8(bytes).ok()?;
    megu_core::json::parse_json_with_limits(text, LOOT_JSON_LIMITS, false)
        .ok()
        .map(lower_json)
}

pub(crate) fn js<'a>(j: &'a J, key: &str) -> Option<&'a J> {
    j.get(key)
}

pub(crate) fn jstr(j: &J, key: &str) -> Option<String> {
    js(j, key).map(|v| v.str().to_string())
}

pub(crate) fn jnum(j: &J, key: &str) -> Option<f64> {
    js(j, key).map(|v| v.num())
}

pub(crate) fn jint(j: &J, key: &str, default: i32) -> i32 {
    jnum(j, key).unwrap_or(default as f64) as i32
}

pub(crate) fn jbool(j: &J, key: &str, default: bool) -> bool {
    match js(j, key) {
        Some(J::Num(n)) => *n != 0.0,
        Some(J::Str(s)) => s == "true",
        _ => default,
    }
}

pub(crate) fn jarr<'a>(j: &'a J, key: &str) -> Option<&'a Vec<J>> {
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
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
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

fn render_json_text(value: &J) -> String {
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
pub(crate) struct LootEntry {
    pub slot: i16,
    /// Item id transported from the evaluated table. Runtime consumers validate
    /// it against their registry; this pure layer must not silently censor ids.
    pub item: String,
    pub count: u8,
    pub enchantment: Option<(String, i32)>,
}

/// `Mth.nextInt(RandomSource, int, int)`: returns `min` with zero RNG draws
/// when `min >= max`.
fn mth_next_int(rng: &mut Lcg, min: i32, max: i32) -> i32 {
    if min >= max {
        min
    } else {
        rng.next_bound(max - min + 1) + min
    }
}

/// `Util.shuffle(List, RandomSource)` (Fisher-Yates from the tail).
fn util_shuffle<T>(list: &mut [T], rng: &mut Lcg) {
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LootEnchantmentFact {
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
    fn supports(&self, item: &str) -> bool {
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
pub(crate) struct LootResolvers<'a> {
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
pub(crate) struct LootContext {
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
    pub(crate) fn enchantment_level(&self, id: &str) -> i32 {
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
pub(crate) fn wire_component_value(ty: i64, payload: &[u8]) -> String {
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
pub(crate) fn parse_wire_component_value(value: &str) -> Option<(i64, Vec<u8>)> {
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
pub(crate) struct LootItem {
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
pub(crate) struct ExplorationMapLoot {
    pub destination: String,
    pub decoration: String,
    pub zoom: i32,
}

impl LootItem {
    fn new(item: &str) -> Self {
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
fn linear_f32(j: &J, level: i32) -> f32 {
    let base = jnum(j, "base").unwrap_or(0.0) as f32;
    let per = jnum(j, "per_level_above_first").unwrap_or(0.0) as f32;
    base + per * (level - 1) as f32
}

/// Float number provider: a bare number, `minecraft:uniform`, or
/// `minecraft:linear` (which is level-aware).
fn number_f32(j: Option<&J>, rng: &mut Lcg, level: i32) -> f32 {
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
fn number_binomial_i32(j: &J, rng: &mut Lcg, level: i32) -> i32 {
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
fn number_i32(j: Option<&J>, rng: &mut Lcg, level: i32) -> i32 {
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
const ENCHANTMENT_SMELTS_LOOT: &[&str] = &["minecraft:fire_aspect", "fire_aspect"];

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
fn tag_members_or_pinned(
    category: &str,
    tag: &str,
    pinned: &'static [&'static str],
) -> Vec<String> {
    let id = crate::dp_norm_id(tag);
    if let Some(members) = crate::datapack_tag_members_loaded(category, &id) {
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
fn enchantment_tag_members(tag: &str) -> Vec<String> {
    let id = crate::dp_norm_id(tag);
    let pinned = match id.as_str() {
        "minecraft:smelts_loot" => ENCHANTMENT_SMELTS_LOOT,
        _ => &[][..],
    };
    tag_members_or_pinned("enchantment", &id, pinned)
}

/// Instrument tags `set_instrument` can name. Goat horns are the only vanilla
/// loot item carrying an instrument component, and both tag halves are
/// declared by `data/minecraft/tags/instrument/*.json`. The pinned lists are
/// only the no-pack fallback; a mounted `tags/instrument` tag is expanded.
const REGULAR_GOAT_HORNS: &[&str] = &[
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

fn instrument_tag_members(tag: &str) -> Vec<String> {
    let id = crate::dp_norm_id(tag);
    let pinned = match id.as_str() {
        "minecraft:regular_goat_horns" => REGULAR_GOAT_HORNS,
        "minecraft:screaming_goat_horns" => SCREAMING_GOAT_HORNS,
        _ => &[][..],
    };
    tag_members_or_pinned("instrument", &id, pinned)
}

/// Registry holder id (registry id + 1) for an instrument id the
/// `set_instrument` tags name, so the stack materializer can write the same
/// `Holder<Instrument>` the component wire carries. The order comes from the
/// pinned instrument registry in `assets/item_facts_1211.json`, not from the
/// tag list order: a pack may order or extend a tag freely, while the holder
/// id is the registry raw id.
pub(crate) fn instrument_holder_id(name: &str) -> Option<i64> {
    crate::instrument_registry_id(name).map(|id| id + 1)
}

/// Expand an `ItemPredicate`/`HolderSet` style value — one id, one `#tag`, or a
/// list of either — into the ids it names.
fn id_set_members(value: &J, tag_members: fn(&str) -> Vec<String>) -> Vec<String> {
    fn extend(value: &J, tag_members: fn(&str) -> Vec<String>, out: &mut Vec<String>) {
        match value {
            J::Str(id) => match id.strip_prefix('#') {
                Some(tag) => out.extend(tag_members(tag)),
                None => out.push(id.clone()),
            },
            J::Arr(items) => items.iter().for_each(|item| extend(item, tag_members, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    extend(value, tag_members, &mut out);
    out
}

/// `MinMaxBounds.Ints`-style bounds: a bare value, or `{min,max}` where either
/// side may be absent. `default_min` is the lower bound used when `min` is
/// missing, which is what keeps an absent `levels` from matching level 0 for a
/// predicate that only means "has this enchantment".
fn int_bounds_hold(bounds: Option<&J>, actual: i32, default_min: i32) -> bool {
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
fn note_unproven_entity_flag(key: &str) {
    static SEEN: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    let seen = SEEN.get_or_init(|| Mutex::new(Vec::new()));
    let mut seen = seen.lock().unwrap_or_else(|e| e.into_inner());
    if !seen.iter().any(|held| held == key) {
        seen.push(key.to_owned());
        eprintln!(
            "megu-server: loot: `entity_properties` flag `{key}` is not provable for this \
             context's `this` entity; the predicate fails closed"
        );
    }
}

/// Match an entity `type` predicate value: a plain id or a `#`-prefixed tag.
/// Unknown tags and absent context fail closed.
fn entity_type_matches(expected: &str, actual: Option<&str>) -> bool {
    let Some(actual) = actual else {
        return false;
    };
    if let Some(tag) = expected.strip_prefix('#') {
        let id = crate::dp_norm_id(tag);
        let pinned = match id.as_str() {
            "minecraft:skeletons" => ENTITY_TYPE_SKELETONS,
            _ => return false,
        };
        tag_members_or_pinned("entity_type", &id, pinned)
            .iter()
            .any(|member| member == actual)
    } else {
        expected == actual
    }
}

/// `predicate.type_specific`: slime `size`, fishing-hook `in_open_water` and
/// raider `is_captain` are the only type-specific keys the 1.21.1 tables use.
fn type_specific_matches(specific: &J, ctx: &LootContext, this_type: Option<&str>) -> bool {
    if let Some(expected) = specific.get("type") {
        if !entity_type_matches(expected.str(), this_type) {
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
fn equipment_matches(equipment: &J, levels: Option<&BTreeMap<String, i32>>) -> bool {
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
            let members = enchantment_tag_members(tag);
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
fn entity_properties(condition: &J, ctx: &LootContext) -> bool {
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
                note_unproven_entity_flag(key);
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
        if !entity_type_matches(expected.str(), actual) {
            return false;
        }
    }
    if let Some(specific) = predicate.get("type_specific") {
        if !type_specific_matches(specific, ctx, ctx.this_entity_type.as_deref()) {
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
        if !equipment_matches(equipment, participant) {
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
fn damage_source_entity_matches(predicate: &J, actual: Option<&str>) -> bool {
    for (key, value) in match predicate {
        J::Obj(fields) => fields.iter(),
        _ => return false,
    } {
        if key.as_str() == "type_specific" {
            note_damage_source_type_specific_missing();
            return false;
        }
        if key.as_str() != "type" || !entity_type_matches(value.str(), actual) {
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
fn damage_source_properties(condition: &J, ctx: &LootContext) -> bool {
    let Some(predicate) = condition.get("predicate") else {
        return false;
    };
    if let Some(source_entity) = predicate.get("source_entity") {
        if !damage_source_entity_matches(source_entity, ctx.attacker_entity_type.as_deref()) {
            return false;
        }
    }
    if let Some(direct_entity) = predicate.get("direct_entity") {
        if !damage_source_entity_matches(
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
fn item_set_matches(items: &J, tool: &str, res: &LootResolvers<'_>) -> bool {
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
fn enchantments_predicate(expected: &J, ctx: &LootContext) -> bool {
    let Some(entries) = expected.as_arr() else {
        return false;
    };
    entries.iter().all(|entry| {
        let Some(wanted) = entry.get("enchantments") else {
            return false;
        };
        let members = id_set_members(wanted, enchantment_tag_members);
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
fn match_tool(condition: &J, ctx: &LootContext, res: &LootResolvers<'_>) -> bool {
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
            enchantments_predicate(expected, ctx)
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
pub(crate) type CustomLootCondition =
    std::sync::Arc<dyn Fn(&J, &LootContext, &mut Lcg) -> bool + Send + Sync>;

/// A loot function a mod defines (`mymod:double_drop`): the parsed function, the
/// stack it may rewrite, the context and the roll's RNG.
pub(crate) type CustomLootFunction =
    std::sync::Arc<dyn Fn(&J, &mut LootItem, &LootContext, &mut Lcg) + Send + Sync>;

/// Bound on the registered handlers, conditions and functions together.
const MAX_CUSTOM_LOOT_HANDLERS: usize = 256;
/// Bound on the distinct unregistered type names retained for observation.
const MAX_OBSERVED_LOOT_TYPES: usize = 512;

#[derive(Default)]
struct CustomLootHandlers {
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

static CUSTOM_LOOT_HANDLERS: OnceLock<Mutex<CustomLootHandlers>> = OnceLock::new();
fn custom_loot_handlers() -> &'static Mutex<CustomLootHandlers> {
    CUSTOM_LOOT_HANDLERS.get_or_init(|| Mutex::new(CustomLootHandlers::default()))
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
pub(crate) fn register_custom_loot_condition(
    id: &str,
    handler: CustomLootCondition,
) -> Result<(), String> {
    let id = custom_loot_type_id(id);
    if id == "minecraft:" {
        return Err("custom loot condition id is empty".to_string());
    }
    let mut handlers = custom_loot_handlers()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if !handlers.conditions.contains_key(&id) && handlers.handler_count() >= MAX_CUSTOM_LOOT_HANDLERS {
        return Err(format!("custom loot handler table is full; refusing '{id}'"));
    }
    handlers.conditions.insert(id, handler);
    CUSTOM_LOOT_HANDLER_COUNT.store(handlers.handler_count(), std::sync::atomic::Ordering::Relaxed);
    Ok(())
}

/// Register (or replace) a mod's loot-function handler.
pub(crate) fn register_custom_loot_function(
    id: &str,
    handler: CustomLootFunction,
) -> Result<(), String> {
    let id = custom_loot_type_id(id);
    if id == "minecraft:" {
        return Err("custom loot function id is empty".to_string());
    }
    let mut handlers = custom_loot_handlers()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if !handlers.functions.contains_key(&id) && handlers.handler_count() >= MAX_CUSTOM_LOOT_HANDLERS {
        return Err(format!("custom loot handler table is full; refusing '{id}'"));
    }
    handlers.functions.insert(id, handler);
    CUSTOM_LOOT_HANDLER_COUNT.store(handlers.handler_count(), std::sync::atomic::Ordering::Relaxed);
    Ok(())
}

/// Drop every handler registered under `id`; `true` when one existed.
pub(crate) fn unregister_custom_loot_handlers(id: &str) -> bool {
    let id = custom_loot_type_id(id);
    let mut handlers = custom_loot_handlers()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let condition = handlers.conditions.remove(&id).is_some();
    let function = handlers.functions.remove(&id).is_some();
    CUSTOM_LOOT_HANDLER_COUNT.store(handlers.handler_count(), std::sync::atomic::Ordering::Relaxed);
    condition || function
}

/// The type ids loot tables named that no handler answers, in first-seen order: an
/// unregistered mod condition or function is observable here instead of failing
/// closed with no trace of the type a consumer is missing.
pub(crate) fn unregistered_custom_loot_types() -> Vec<String> {
    custom_loot_handlers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .unregistered
        .clone()
}

// A mod loader owns the registration side, so nothing in this crate calls it.
// Pinning the entry points keeps the published surface type-checked.
const _: fn(&str, CustomLootCondition) -> Result<(), String> = register_custom_loot_condition;
const _: fn(&str, CustomLootFunction) -> Result<(), String> = register_custom_loot_function;
const _: fn(&str) -> bool = unregister_custom_loot_handlers;
const _: fn() -> Vec<String> = unregistered_custom_loot_types;
const _: fn() -> Vec<String> = missing_loot_enchantments;
// The publishing half of the two reference registries, and the
// document-shaped modifier entry points, are called by the datapack loader and
// by `/item modify` — a follow-up commit that owns those files. Pinning each
// signature keeps the published seam type-checked instead of letting an
// unused-function warning hide a broken one.
const _: fn(HashMap<String, String>) = publish_predicate_bodies;
const _: fn(HashMap<String, String>) = publish_item_modifier_bodies;
const _: fn(&str, &str) = note_item_modifier_body;
const _: fn(&str) -> Option<String> = item_modifier_body;
const _: fn(&str) -> Option<String> = predicate_body;

/// The registered handler for one condition id. The fast path is a single relaxed
/// load: with nothing registered the table is never locked.
fn custom_loot_condition(id: &str) -> Option<CustomLootCondition> {
    if CUSTOM_LOOT_HANDLER_COUNT.load(std::sync::atomic::Ordering::Relaxed) == 0 {
        return None;
    }
    custom_loot_handlers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .conditions
        .get(id)
        .cloned()
}

/// The registered handler for one function id, behind the same count gate.
fn custom_loot_function(id: &str) -> Option<CustomLootFunction> {
    if CUSTOM_LOOT_HANDLER_COUNT.load(std::sync::atomic::Ordering::Relaxed) == 0 {
        return None;
    }
    custom_loot_handlers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .functions
        .get(id)
        .cloned()
}

/// Record one type id no handler answered. Only the fail-closed path calls this, so a
/// vanilla table never pays for it.
fn remember_unregistered_loot_type(id: &str) {
    custom_loot_handlers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remember_unregistered(id);
}

/// Enchantment ids a loot function named but the loaded registries could not
/// describe. Bounded like the unregistered-type list and exposed so a missing
/// datapack/registry fact is observable instead of silently shrinking the
/// candidate pool.
static MISSING_LOOT_ENCHANTMENTS: OnceLock<Mutex<Vec<String>>> = OnceLock::new();

fn remember_missing_loot_enchantment(id: &str) {
    let seen = MISSING_LOOT_ENCHANTMENTS.get_or_init(|| Mutex::new(Vec::new()));
    let mut seen = seen.lock().unwrap_or_else(|e| e.into_inner());
    if seen.len() < MAX_OBSERVED_LOOT_TYPES && !seen.iter().any(|held| held == id) {
        seen.push(id.to_owned());
    }
}

/// The enchantment ids no loaded registry entry described, in first-seen order.
pub(crate) fn missing_loot_enchantments() -> Vec<String> {
    MISSING_LOOT_ENCHANTMENTS
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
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
pub(crate) fn predicate_bodies() -> &'static Mutex<HashMap<String, String>> {
    static B: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    B.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Replace the whole predicate registry. The loader builds a fresh map per pack
/// set and publishes it once, so a `/reload` that drops a predicate cannot leave
/// the previous body behind.
pub(crate) fn publish_predicate_bodies(mut bodies: HashMap<String, String>) {
    bound_loot_documents("predicate", &mut bodies);
    *predicate_bodies().lock().unwrap_or_else(|e| e.into_inner()) = bodies;
}

/// The raw JSON body of predicate `ns:path` (a bare path reads as `minecraft:`).
pub(crate) fn predicate_body(id: &str) -> Option<String> {
    predicate_bodies()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&loot_id(id))
        .cloned()
}

/// `data/<ns>/item_modifier/*.json` bodies keyed `ns:path`.
fn item_modifier_bodies() -> &'static Mutex<HashMap<String, String>> {
    static B: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    B.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Replace the whole item-modifier registry, with the same reload semantics as
/// [`publish_predicate_bodies`].
pub(crate) fn publish_item_modifier_bodies(mut bodies: HashMap<String, String>) {
    bound_loot_documents("item_modifier", &mut bodies);
    *item_modifier_bodies().lock().unwrap_or_else(|e| e.into_inner()) = bodies;
}

/// Record one `data/<ns>/item_modifier/*.json` body. The incremental form exists
/// for a loader that walks packs file by file; [`publish_item_modifier_bodies`]
/// is the whole-set form a `/reload` uses.
///
/// The store stops taking new ids at [`MAX_LOOT_DOCUMENTS`], which is the same
/// ceiling the whole-set form enforces, so the two paths publish the same set.
pub(crate) fn note_item_modifier_body(id: &str, body: &str) {
    let id = loot_id(id);
    let mut bodies = item_modifier_bodies()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if bodies.len() >= MAX_LOOT_DOCUMENTS && !bodies.contains_key(&id) {
        return;
    }
    bodies.insert(id, body.to_owned());
}

/// The raw JSON body of item modifier `ns:path`.
pub(crate) fn item_modifier_body(id: &str) -> Option<String> {
    item_modifier_bodies()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&loot_id(id))
        .cloned()
}

/// Bound on nested `reference` resolution. Vanilla's own guard is a visited-set
/// hash of the condition/function instances it is already evaluating
/// (`ConditionReference` logs "Detected infinite loop in loot tables"); a name
/// stack plus a depth cap answers the same question without needing identity
/// hashes.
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
fn with_reference_frame<R>(key: String, body: impl FnOnce() -> R) -> Option<R> {
    let entered = REFERENCE_STACK.with(|stack| {
        let mut stack = stack.borrow_mut();
        if stack.len() >= MAX_REFERENCE_DEPTH || stack.contains(&key) {
            note_loot_reference_cycle(&key);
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
fn note_loot_reference_cycle(key: &str) {
    let seen = LOOT_REFERENCE_CYCLES.get_or_init(|| Mutex::new(Vec::new()));
    let mut seen = seen.lock().unwrap_or_else(|e| e.into_inner());
    if seen.len() < MAX_OBSERVED_LOOT_TYPES && !seen.iter().any(|held| held == key) {
        seen.push(key.to_owned());
        eprintln!(
            "megu-server: loot: `reference` cycle or `{MAX_REFERENCE_DEPTH}`-deep chain at \
             `{key}`; the reference fails closed"
        );
    }
}

static LOOT_REFERENCE_CYCLES: OnceLock<Mutex<Vec<String>>> = OnceLock::new();

/// Evaluate the condition document `id` names, one level into a `reference`.
fn referenced_condition_holds(
    id: &str,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) -> bool {
    let key = loot_id(id);
    with_reference_frame(format!("predicate:{key}"), || {
        match predicate_body(&key).and_then(|body| jparse(body.as_bytes())) {
            Some(condition) => condition_holds(&condition, ctx, rng, res),
            None => {
                // A reference to a predicate no enabled pack defines is a
                // missing fact, not a `false` verdict: record it like any other
                // unregistered type so the absent document is observable.
                remember_unregistered_loot_type(&format!("predicate:{key}"));
                false
            }
        }
    })
    .unwrap_or(false)
}

/// Evaluate one loot condition. Unknown conditions consult the mod table, which fails
/// closed (and records the type) when no handler answers.
pub(crate) fn condition_holds(
    condition: &J,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) -> bool {
    let id = jstr(condition, "condition").unwrap_or_default();
    match id.trim_start_matches("minecraft:") {
        "inverted" => !condition
            .get("term")
            .map(|t| condition_holds(t, ctx, rng, res))
            .unwrap_or(false),
        "any_of" | "alternative" => jarr(condition, "terms")
            .map(|terms| terms.iter().any(|t| condition_holds(t, ctx, rng, res)))
            .unwrap_or(false),
        "all_of" => jarr(condition, "terms")
            .map(|terms| terms.iter().all(|t| condition_holds(t, ctx, rng, res)))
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
        "entity_properties" => entity_properties(condition, ctx),
        "damage_source_properties" => damage_source_properties(condition, ctx),
        "location_check" => location_check(condition, ctx),
        "survives_explosion" => survives_explosion(ctx, rng),
        "block_state_property" => block_state_property(condition, ctx),
        "match_tool" => match_tool(condition, ctx, res),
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
            Some(name) => referenced_condition_holds(&name, ctx, rng, res),
            None => false,
        },
        _ => {
            let key = custom_loot_type_id(&id);
            match custom_loot_condition(&key) {
                Some(handler) => handler(condition, ctx, rng),
                None => {
                    remember_unregistered_loot_type(&key);
                    false
                }
            }
        }
    }
}

/// An absent/empty condition list passes, as in vanilla.
fn conditions_pass(
    conditions: Option<&J>,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) -> bool {
    match conditions.and_then(J::as_arr) {
        None => true,
        Some(list) => list.iter().all(|c| condition_holds(c, ctx, rng, res)),
    }
}

/// Enchantment level used by a function's number provider (`apply_bonus` and
/// `enchanted_count_increase` both read the `enchantment` field).
fn function_level(function: &J, ctx: &LootContext) -> i32 {
    jstr(function, "enchantment")
        .map(|id| ctx.enchantment_level(&id))
        .unwrap_or(0)
}

fn apply_one_function(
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
        "enchant_randomly" => enchant_randomly(item, function, rng, res),
        "enchant_with_levels" => enchant_with_levels(item, function, rng, res),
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
            let members = id_set_members(options, instrument_tag_members);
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
                    apply_gated_function(item, member, ctx, rng, res);
                }
            }
        }
        // `FunctionReference`: another `data/<ns>/item_modifier/*.json`
        // document, resolved through the same cycle guard the condition side
        // uses.
        "reference" => {
            if let Some(name) = jstr(function, "name") {
                apply_referenced_modifier(&name, item, ctx, rng, res);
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
                    apply_modifier_document(item, modifier, ctx, rng, res);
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
        "copy_custom_data" => copy_custom_data(item, function, ctx),
        // `SetItemFunction`: the item id replaces the stack's type; the count and
        // every component the stack already carries survive the type swap.
        "set_item" => {
            if let Some(id) = jstr(function, "item").filter(|id| !id.is_empty()) {
                item.item = loot_id(&id);
            }
        }
        "set_contents" => set_contents(item, function, ctx, rng, res),
        "modify_contents" => modify_contents(item, function, ctx, rng, res),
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
                note_fill_player_head_target_missing(&target);
            }
        }
        _ => {
            let key = custom_loot_type_id(&id);
            match custom_loot_function(&key) {
                Some(handler) => handler(function, item, ctx, rng),
                None => remember_unregistered_loot_type(&key),
            }
        }
    }
}

/// The stack's component `id` as parsed JSON, when the stack carries it in JSON
/// spelling. A wire payload (`copy_components` of a live block entity) is not
/// JSON and answers `None`: a function that has to *rewrite* such a component
/// cannot do so without decoding it, and inventing a decode here is the second
/// projection the wire marker exists to prevent.
fn component_json(item: &LootItem, id: &str) -> Option<J> {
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
fn note_fill_player_head_target_missing(target: &str) {
    let seen = FILL_PLAYER_HEAD_TARGETS.get_or_init(|| Mutex::new(Vec::new()));
    let mut seen = seen.lock().unwrap_or_else(|e| e.into_inner());
    if seen.len() < MAX_OBSERVED_LOOT_TYPES && !seen.iter().any(|held| held == target) {
        seen.push(target.to_owned());
        eprintln!(
            "megu-server: loot: `fill_player_head` names the `{target}` entity target, and this \
             loot context carries only `this`'s game profile; the function writes no profile"
        );
    }
}

static FILL_PLAYER_HEAD_TARGETS: OnceLock<Mutex<Vec<String>>> = OnceLock::new();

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
fn custom_data_path_steps(path: &str) -> Option<Vec<String>> {
    static UNSUPPORTED: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    let supported = !path.is_empty()
        && path
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b':'));
    if !supported {
        let seen = UNSUPPORTED.get_or_init(|| Mutex::new(Vec::new()));
        let mut seen = seen.lock().unwrap_or_else(|e| e.into_inner());
        if seen.len() < MAX_OBSERVED_LOOT_TYPES && !seen.iter().any(|held| held == path) {
            seen.push(path.to_owned());
            eprintln!(
                "megu-server: loot: `copy_custom_data` path `{path}` needs a list index, \
                 wildcard or filter this evaluator does not follow; the operation is skipped"
            );
        }
        return None;
    }
    Some(path.split('.').map(str::to_owned).collect())
}

fn custom_data_path_get(root: &J, path: &str) -> Option<J> {
    let mut current = root;
    for step in custom_data_path_steps(path)? {
        current = current.get(&step)?;
    }
    Some(current.clone())
}

/// `CustomDataCopyOperation`'s three ops. `replace` overwrites the target,
/// `append` adds to a list, `merge` folds a compound into a compound. A target
/// whose shape does not accept the op is left alone, which is the fail-closed
/// half of `NbtPathArgument.NbtPath.put`.
fn custom_data_apply_op(existing: &mut J, value: J, op: &str) {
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

fn custom_data_set_at(node: &mut J, steps: &[String], value: J, op: &str) {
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
fn copy_custom_data(item: &mut LootItem, function: &J, ctx: &LootContext) {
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
        let Some(value) = custom_data_path_get(&from, &path) else {
            continue;
        };
        let target = jstr(op, "target").unwrap_or_else(|| path.clone());
        let Some(steps) = custom_data_path_steps(&target) else {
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
fn container_entry_items(
    entries: &[J],
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) -> Vec<LootItem> {
    let mut out = Vec::new();
    for entry in entries {
        let mut candidates = Vec::new();
        expand_candidates(entry, ctx, rng, res, &mut candidates);
        for candidate in candidates {
            produce_candidate(candidate, ctx, rng, res, &mut out);
        }
    }
    out
}

/// `SetContainerContents`: roll `entries` and store the stacks in the named
/// component (`minecraft:container` when the function leaves it out).
fn set_contents(
    item: &mut LootItem,
    function: &J,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) {
    let component = loot_id(&jstr(function, "component").unwrap_or_else(|| "minecraft:container".into()));
    let entries = jarr(function, "entries").map(Vec::as_slice).unwrap_or(&[]);
    let produced: Vec<(i32, LootItem)> = container_entry_items(entries, ctx, rng, res)
        .into_iter()
        .enumerate()
        .map(|(slot, item)| (slot as i32, item))
        .collect();
    item.components
        .insert(component, render_json_text(&container_items_json(&produced)));
}

/// `ModifyContainerContents`: run `modifier` (a `ROOT_CODEC` document) over every
/// stack the named component already holds.
fn modify_contents(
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
        apply_modifier_document(stack, modifier, ctx, rng, res);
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
fn loot_id(id: &str) -> String {
    if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    }
}

fn expand_item_tag_members(members: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for member in members {
        match member.strip_prefix('#') {
            Some(tag) => out.extend(crate::datapack_item_tag_members(tag)),
            None => out.push(loot_id(member)),
        }
    }
    out
}

fn expand_enchantment_tag_members(members: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for member in members {
        match member.strip_prefix('#') {
            Some(tag) => out.extend(crate::datapack_enchantment_tag_members(tag)),
            None => out.push(loot_id(member)),
        }
    }
    out
}

/// Production enchantment fact resolver. A datapack `/reload` bumps the
/// content revision, so the cache follows the published registry instead of
/// pinning the first pack set. Misses are not cached: a bare test tree that
/// loads its pack later must be able to resolve the same id.
pub(crate) fn loot_enchantment_fact(id: &str) -> Option<LootEnchantmentFact> {
    static CACHE: OnceLock<Mutex<HashMap<(u64, String), LootEnchantmentFact>>> = OnceLock::new();
    /// Distinct `(content revision, enchantment id)` facts kept between reloads.
    /// Truncating a pack set that scales its enchantment count hits the ceiling
    /// and clears, so the cache follows the published registry instead of
    /// growing with every revision a `/reload` mints.
    const MAX_LOOT_ENCHANTMENT_FACTS: usize = 4096;
    let key = (crate::content_revision(), loot_id(id));
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(hit) = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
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
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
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
fn loot_enchantment_options(options: Option<&J>, res: &LootResolvers<'_>) -> Vec<String> {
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
fn enchantment_power(rng: &mut Lcg, levels: i32, enchantability: i32) -> i32 {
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
fn enchantment_candidates(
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
            remember_missing_loot_enchantment(id);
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
fn weighted_enchantment_pick(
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
fn enchantments_compatible(a: &str, b: &str, res: &LootResolvers<'_>) -> bool {
    if a == b {
        return false;
    }
    let (Some(left), Some(right)) = ((res.enchantment)(a), (res.enchantment)(b)) else {
        remember_missing_loot_enchantment(if (res.enchantment)(a).is_none() { a } else { b });
        return false;
    };
    !left.exclusive_set.iter().any(|id| id.as_str() == b)
        && !right.exclusive_set.iter().any(|id| id.as_str() == a)
}

fn select_enchantments(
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
    let mut candidates = enchantment_candidates(item, is_book, power, options, res);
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
            candidates.retain(|(id, _, _)| enchantments_compatible(&last, id, res));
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
fn stack_enchant(item: &mut LootItem, id: &str, level: i32) {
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
fn enchant_randomly(item: &mut LootItem, function: &J, rng: &mut Lcg, res: &LootResolvers<'_>) {
    let is_book = item.item.strip_prefix("minecraft:").unwrap_or(item.item.as_str()) == "book";
    let only_compatible = !is_book && jbool(function, "only_compatible", true);
    let mut options = loot_enchantment_options(function.get("options"), res);
    if only_compatible {
        let target = loot_id(&item.item);
        options.retain(|id| match (res.enchantment)(id) {
            Some(fact) => fact.supports(&target),
            None => {
                remember_missing_loot_enchantment(id);
                false
            }
        });
    }
    if options.is_empty() {
        return;
    }
    let pick = &options[rng.next_bound(options.len() as i32) as usize];
    let Some(fact) = (res.enchantment)(pick) else {
        remember_missing_loot_enchantment(pick);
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
fn enchant_with_levels(item: &mut LootItem, function: &J, rng: &mut Lcg, res: &LootResolvers<'_>) {
    let levels = number_i32(function.get("levels"), rng, 0);
    let options = loot_enchantment_options(function.get("options"), res);
    let selected = select_enchantments(item, levels, &options, rng, res);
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
fn apply_functions(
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
        apply_gated_function(item, function, ctx, rng, res);
    }
}

/// One function behind its own `conditions` gate. Every path that applies a
/// function document — a pool's `functions` array, `sequence`, `filtered`,
/// `reference`, `/item modify` — goes through here, so a `conditions` list can
/// never be honored by one caller and skipped by another.
fn apply_gated_function(
    item: &mut LootItem,
    function: &J,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) {
    if !conditions_pass(function.get("conditions"), ctx, rng, res) {
        return;
    }
    apply_one_function(item, function, ctx, rng, res);
}

/// `LootItemFunctions.ROOT_CODEC`: a single function object, or the list form
/// that `SequenceFunction`'s codec alternative turns into one sequence. Every
/// document-shaped entry point (`/item modify`, `filtered.modifier`,
/// `reference`, a `sequence` member) accepts both spellings because vanilla's
/// own codec does.
fn apply_modifier_document(
    item: &mut LootItem,
    document: &J,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) {
    match document {
        J::Obj(_) => apply_gated_function(item, document, ctx, rng, res),
        J::Arr(list) => {
            for function in list {
                apply_gated_function(item, function, ctx, rng, res);
            }
        }
        _ => remember_unregistered_loot_type("item_modifier:<not a function document>"),
    }
}

/// Apply one `data/<ns>/item_modifier/*.json` body to `item`. Returns `false`
/// when the body is not JSON at all, so `/item modify` can refuse the id
/// instead of silently leaving the stack untouched.
pub(crate) fn apply_item_modifier_json(
    body: &str,
    item: &mut LootItem,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) -> bool {
    let Some(document) = jparse(body.as_bytes()) else {
        return false;
    };
    apply_modifier_document(item, &document, ctx, rng, res);
    true
}

/// Apply the item modifier `id` names. `None` means no enabled pack defines it,
/// which is the one case `/item modify` reports as an unknown modifier; a
/// modifier that exists but does not parse applies nothing and answers
/// `Some(false)`.
pub(crate) fn apply_item_modifier(
    id: &str,
    item: &mut LootItem,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) -> Option<bool> {
    let body = item_modifier_body(id)?;
    Some(apply_item_modifier_json(&body, item, ctx, rng, res))
}

/// `FunctionReference`: the body of the item modifier `name` names, one level
/// into a `reference`, behind the shared cycle guard.
fn apply_referenced_modifier(
    name: &str,
    item: &mut LootItem,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) {
    let key = loot_id(name);
    let _ = with_reference_frame(format!("item_modifier:{key}"), || {
        match item_modifier_body(&key).and_then(|body| jparse(body.as_bytes())) {
            Some(document) => apply_modifier_document(item, &document, ctx, rng, res),
            None => remember_unregistered_loot_type(&format!("item_modifier:{key}")),
        }
    });
}

/// Composite entries use `children`; pools use `entries`.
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
enum CandidateKind {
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
struct LootCandidate<'a> {
    /// The singleton that owns this candidate's weight and functions.
    entry: &'a J,
    kind: CandidateKind,
}

/// Mirror `LootPoolEntryContainer.expand` into leaf candidates. The bool is the
/// vanilla `expand` result used by alternatives/sequence composition.
fn expand_candidates<'a>(
    entry: &'a J,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
    out: &mut Vec<LootCandidate<'a>>,
) -> bool {
    if !conditions_pass(entry.get("conditions"), ctx, rng, res) {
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
            .any(|child| expand_candidates(child, ctx, rng, res, out)),
        "group" => {
            for child in children_of(entry) {
                expand_candidates(child, ctx, rng, res, out);
            }
            true
        }
        "sequence" => children_of(entry)
            .iter()
            .all(|child| expand_candidates(child, ctx, rng, res, out)),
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
fn produce_candidate(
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
            apply_functions(&mut item, functions, ctx, rng, res);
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
                apply_functions(item, functions, ctx, rng, res);
            }
            out.extend(produced.into_iter().filter(|item| item.count > 0));
        }
        CandidateKind::TagContents => {
            let name = jstr(entry, "name").unwrap_or_default();
            for tag_item in (res.tags)(&name) {
                let mut item = LootItem::new(&tag_item);
                apply_functions(&mut item, functions, ctx, rng, res);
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
                        loot_table_body(name).and_then(|json| jparse(json.as_bytes()))
                    {
                        roll_loot_pools(&table, ctx, rng, res, &mut nested);
                    }
                }
                Some(value @ J::Obj(_)) => {
                    roll_loot_pools(value, ctx, rng, res, &mut nested);
                }
                _ => {}
            }
            for mut item in nested {
                apply_functions(&mut item, functions, ctx, rng, res);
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
fn roll_loot_pools(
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
        if !conditions_pass(pool.get("conditions"), ctx, rng, res) {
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
                expand_candidates(entry, ctx, rng, res, &mut candidates);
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
            produce_candidate(chosen, ctx, rng, res, &mut produced);
        }
        for mut item in produced {
            apply_functions(&mut item, pool.get("functions"), ctx, rng, res);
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
            apply_functions(item, Some(functions), ctx, rng, res);
        }
    }
}

/// Evaluate a whole loot table: each passing pool rolls `rolls` times plus
/// `floor(bonus_rolls * luck)`, picks an entry by effective weight, expands it,
/// then applies the pool's functions to every produced stack.
pub(crate) fn evaluate_loot_table(
    table: &J,
    ctx: &LootContext,
    rng: &mut Lcg,
    res: &LootResolvers<'_>,
) -> Vec<LootItem> {
    let mut out = Vec::new();
    roll_loot_pools(table, ctx, rng, res, &mut out);
    out
}

// Vanilla 1.21.1 loot-table bodies are not embedded here: the table documents
// are Mojang data, so they are read at runtime from the enabled datapacks, the
// mounted vanilla pack, or the operator's local 1.21.1 JAR. What stays ours is
// the evaluator above — pooled rolls, weighted picks, roll providers, nested
// entries and the fill/split pass — which runs over whatever document the
// install provides.

/// `id -> body` cache for built-in table bodies read from the mount or JAR.
/// A given install cannot change them under us, so each id is read once and
/// interned for the process lifetime. Datapack overrides are deliberately not
/// cached: `/reload` replaces them, so they are re-read on every lookup.
fn vanilla_loot_table_bodies() -> &'static Mutex<HashMap<String, &'static str>> {
    static BODIES: OnceLock<Mutex<HashMap<String, &'static str>>> = OnceLock::new();
    BODIES.get_or_init(|| Mutex::new(HashMap::new()))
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
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
        .copied()
    {
        return Some(body);
    }
    let body: &'static str = Box::leak(read_builtin_loot_table(&id)?.into_boxed_str());
    vanilla_loot_table_bodies()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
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
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned()
    {
        return hit;
    }
    let parsed = loot_table_body(id)
        .and_then(|json| jparse(json.as_bytes()))
        .map(Arc::new);
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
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
const CREEPER_DROP_MUSIC_DISCS: &[&str] = &[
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
/// nothing like a missing tag in vanilla.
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
fn split_loot_items_for_container(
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

fn loot_items_to_container_entries(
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

// ---------------------------------------------------------------------------
// Trial vault / trial spawner reward state (1.21.1).
// ---------------------------------------------------------------------------

/// The block loot table a `minecraft:vault` block entity rolls on unlock:
/// `minecraft:chests/trial_chambers/reward` normally and `reward_ominous`
/// while the vault's `ominous` state is set (`VaultBlockEntity` config).
pub(crate) fn trial_vault_reward_table(ominous: bool) -> &'static str {
    if ominous {
        "minecraft:chests/trial_chambers/reward_ominous"
    } else {
        "minecraft:chests/trial_chambers/reward"
    }
}

/// The two `loot_tables_to_eject` tables a 1.21.1 trial spawner falls back to
/// when its config names none — `key` first, then `consumables`, each rolled
/// once per detected player. Ominous trials eject from the `ominous/`
/// namespace copies (`TrialSpawner` default config).
pub(crate) fn trial_spawner_eject_tables(ominous: bool) -> [&'static str; 2] {
    if ominous {
        [
            "minecraft:spawners/ominous/trial_chamber/key",
            "minecraft:spawners/ominous/trial_chamber/consumables",
        ]
    } else {
        [
            "minecraft:spawners/trial_chamber/key",
            "minecraft:spawners/trial_chamber/consumables",
        ]
    }
}

/// One wave eject of a trial spawner: vanilla
/// `TrialSpawnerState.EJECTING_REWARD` picks one table out of the config's
/// `SimpleWeightedRandomList lootTablesToEject` — [`trial_spawner_eject_tables`]
/// is that list, both entries at weight 1 — once per wave, and then
/// `TrialSpawner.ejectReward` rolls that table once for every player still in
/// the wave's detected set.
///
/// A checkout that mounts no vanilla pack has no eject table, so the wave ejects
/// nothing and [`note_unmounted_loot_table`] makes the miss visible.
pub(crate) fn trial_spawner_eject(ominous: bool, players: usize, seed: i64) -> Vec<LootItem> {
    if players == 0 {
        return Vec::new();
    }
    let mut rng = Lcg::new(catalogue_rng_seed(seed));
    let tables = trial_spawner_eject_tables(ominous);
    // `SimpleWeightedRandomList.getRandom` over two weight-1 entries.
    let table_id = tables[rng.next_bound(tables.len() as i32) as usize];
    let Some(body) = loot_table_body(table_id) else {
        note_unmounted_loot_table("trial_spawner", table_id);
        return Vec::new();
    };
    let Some(table) = jparse(body.as_bytes()) else {
        return Vec::new();
    };
    let resolvers = builtin_loot_resolvers();
    let mut out = Vec::with_capacity(players);
    for _ in 0..players {
        out.extend(evaluate_loot_table(
            &table,
            &LootContext::default(),
            &mut rng,
            &resolvers,
        ));
    }
    out
}

/// `VaultServerData.addRewardedPlayer`'s bound: a vault remembers at most 128
/// rewarded UUIDs and evicts the oldest inserted one (`ObjectLinkedOpenHashSet`
/// iteration order) on overflow.
pub(crate) const TRIAL_VAULT_REWARDED_CAP: usize = 128;

/// Runtime state of one `minecraft:vault` block entity, mirroring 1.21.1
/// `VaultBlockEntity`: `ominous` selects the required key
/// (`minecraft:ominous_trial_key` vs `minecraft:trial_key`) and the reward
/// table (`reward_ominous` vs `reward`), and every player UUID may take the
/// reward exactly once — later unlocks with the same UUID fail closed.
///
/// Key ids are accepted with or without the `minecraft:` prefix; other
/// namespaces never match.
#[derive(Debug)]
pub(crate) struct TrialVaultState {
    rewarded_players: HashSet<[u8; 16]>,
    /// Insertion order of `rewarded_players`, so the 128-entry overflow drops
    /// the UUID vanilla's `LinkedOpenHashSet` would drop.
    reward_order: VecDeque<[u8; 16]>,
    ominous: bool,
}

impl TrialVaultState {
    pub(crate) fn new(ominous: bool) -> Self {
        Self {
            rewarded_players: HashSet::new(),
            reward_order: VecDeque::new(),
            ominous,
        }
    }

    /// The item id (bare, `minecraft:`-less) this vault's unlock consumes.
    fn required_key(&self) -> &'static str {
        if self.ominous {
            "ominous_trial_key"
        } else {
            "trial_key"
        }
    }

    fn key_matches(&self, key_item: &str) -> bool {
        let bare = key_item.strip_prefix("minecraft:").unwrap_or(key_item);
        bare == self.required_key()
    }

    pub(crate) fn is_rewarded(&self, player_uuid: [u8; 16]) -> bool {
        self.rewarded_players.contains(&player_uuid)
    }

    /// Whether `player_uuid` could unlock right now: not yet rewarded and
    /// holding the key this vault type demands.
    pub(crate) fn can_unlock_for(&self, player_uuid: [u8; 16], key_item: &str) -> bool {
        !self.is_rewarded(player_uuid) && self.key_matches(key_item)
    }

    /// Attempt the unlock. On success the player is recorded (a repeat by the
    /// same UUID returns `None` without touching the RNG or the table) and the
    /// ominous-aware reward table is rolled once through the generic evaluator.
    /// `None` means the unlock was refused — wrong key or already rewarded.
    pub(crate) fn unlock_and_roll(
        &mut self,
        player_uuid: [u8; 16],
        key_item: &str,
        seed: i64,
    ) -> Option<Vec<LootItem>> {
        if !self.can_unlock_for(player_uuid, key_item) {
            return None;
        }
        self.rewarded_players.insert(player_uuid);
        self.reward_order.push_back(player_uuid);
        while self.reward_order.len() > TRIAL_VAULT_REWARDED_CAP {
            if let Some(oldest) = self.reward_order.pop_front() {
                self.rewarded_players.remove(&oldest);
            }
        }
        let table_id = trial_vault_reward_table(self.ominous);
        // The reward is consumed even when this install mounts no vanilla
        // table: `Some(empty)` is "unlocked, nothing rolled", distinct from
        // the `None` refusal above.
        let Some(body) = loot_table_body(table_id) else {
            note_unmounted_loot_table("vault", table_id);
            return Some(Vec::new());
        };
        let Some(table) = jparse(body.as_bytes()) else {
            return Some(Vec::new());
        };
        let resolvers = builtin_loot_resolvers();
        let mut rng = Lcg::new(catalogue_rng_seed(seed));
        Some(evaluate_loot_table(&table, &LootContext::default(), &mut rng, &resolvers))
    }
}

/// Test-facing seams over the loot pipeline: the reference-cycle ledger, the
/// entry-shaped oracle and the slot converter the oracles drive. Each one reads
/// production state or a production conversion, so they are collected in one
/// `cfg(test)` module instead of forking the production build of every item.
#[cfg(test)]
pub(crate) mod loot_test_support {
    use super::*;

    /// Every `reference` id that looped or exceeded [`MAX_REFERENCE_DEPTH`], in
    /// first-seen order.
    pub(crate) fn loot_reference_cycles() -> Vec<String> {
        LOOT_REFERENCE_CYCLES
            .get_or_init(|| Mutex::new(Vec::new()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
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
        let expanded = expand_candidates(entry, ctx, rng, res, &mut candidates);
        for candidate in candidates {
            produce_candidate(candidate, ctx, rng, res, out);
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

    impl TrialVaultState {
        /// How many UUIDs this vault currently remembers as rewarded, capped at
        /// [`TRIAL_VAULT_REWARDED_CAP`]. The cap itself is enforced on every
        /// unlock; this accessor exists for the registry tests.
        pub(crate) fn rewarded_count(&self) -> usize {
            self.rewarded_players.len()
        }
    }
}

#[cfg(test)]
#[path = "chest_loot_tests.rs"]
mod tests;

#[cfg(test)]
mod audit1_loot_tests {
    use super::*;

    fn evaluated_count(table_json: &str, seed: i64) -> usize {
        let table = jparse(table_json.as_bytes()).expect("test table parses");
        let resolvers = builtin_loot_resolvers();
        let mut rng = Lcg::new(catalogue_rng_seed(seed));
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
            .lock()
            .unwrap_or_else(|e| e.into_inner())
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
                crate::raw_loot_tables().lock().unwrap_or_else(|e| e.into_inner()).insert(key, previous);
            }
            None => {
                crate::raw_loot_tables().lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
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
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        // Only meaningful when this install has no mount/JAR to fall back on.
        let unmounted = vanilla_loot_table_json(&key).is_none();
        let before = loot_test_support::unmounted_loot_table_count();
        let entries = abandoned_mineshaft(991);
        let after = loot_test_support::unmounted_loot_table_count();
        if let Some(previous) = previous {
            crate::raw_loot_tables()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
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
        apply_one_function(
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
        apply_one_function(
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

    fn uuid(seed: u8) -> [u8; 16] {
        let mut id = [0u8; 16];
        id[15] = seed;
        id
    }

    #[test]
    fn trial_vault_requires_the_matching_key_and_rewards_each_player_once() {
        let mut vault = TrialVaultState::new(false);
        let player = uuid(1);

        assert!(vault.can_unlock_for(player, "minecraft:trial_key"));
        assert!(vault.can_unlock_for(player, "trial_key"), "bare ids match too");
        assert!(!vault.can_unlock_for(player, "minecraft:ominous_trial_key"));
        assert!(!vault.can_unlock_for(player, "minecraft:apple"));
        assert!(!vault.can_unlock_for(player, "mymod:trial_key"));

        // Wrong key refuses and does not consume the player's one reward.
        assert!(vault.unlock_and_roll(player, "minecraft:ominous_trial_key", 1).is_none());
        assert!(!vault.is_rewarded(player));

        let first = vault.unlock_and_roll(player, "minecraft:trial_key", 42);
        assert!(first.is_some(), "a matching key unlocks and rolls the reward");
        assert!(vault.is_rewarded(player));
        assert!(vault.unlock_and_roll(player, "minecraft:trial_key", 43).is_none());
        assert!(!vault.can_unlock_for(player, "minecraft:trial_key"));

        // The once-per-player gate is per UUID: a second player still unlocks.
        let other = vault.unlock_and_roll(uuid(2), "trial_key", 42);
        assert!(other.is_some());
        assert!(vault.is_rewarded(uuid(2)));
        assert!(!vault.is_rewarded(uuid(3)));
    }

    #[test]
    fn ominous_trial_vault_requires_the_ominous_key_and_selects_the_ominous_table() {
        let mut vault = TrialVaultState::new(true);
        let player = uuid(9);

        assert!(!vault.can_unlock_for(player, "minecraft:trial_key"));
        assert!(vault.unlock_and_roll(player, "minecraft:trial_key", 1).is_none());
        assert!(!vault.is_rewarded(player));

        assert!(vault.can_unlock_for(player, "minecraft:ominous_trial_key"));
        assert!(vault.unlock_and_roll(player, "minecraft:ominous_trial_key", 7).is_some());
        assert!(vault.is_rewarded(player));

        assert_eq!(
            trial_vault_reward_table(false),
            "minecraft:chests/trial_chambers/reward"
        );
        assert_eq!(
            trial_vault_reward_table(true),
            "minecraft:chests/trial_chambers/reward_ominous"
        );
        assert_eq!(
            trial_spawner_eject_tables(false),
            [
                "minecraft:spawners/trial_chamber/key",
                "minecraft:spawners/trial_chamber/consumables",
            ]
        );
        assert_eq!(
            trial_spawner_eject_tables(true),
            [
                "minecraft:spawners/ominous/trial_chamber/key",
                "minecraft:spawners/ominous/trial_chamber/consumables",
            ]
        );
    }

    /// `VaultServerData.addRewardedPlayer` keeps a 128-entry insertion-ordered
    /// set: a 129th UUID evicts the oldest, which may then unlock again.
    #[test]
    fn trial_vault_rewarded_set_evicts_the_oldest_past_128_players() {
        let mut vault = TrialVaultState::new(false);
        for seed in 0..TRIAL_VAULT_REWARDED_CAP as u8 {
            assert!(vault
                .unlock_and_roll(uuid(seed), "minecraft:trial_key", i64::from(seed))
                .is_some());
        }
        assert_eq!(vault.rewarded_count(), TRIAL_VAULT_REWARDED_CAP);
        assert!(vault.is_rewarded(uuid(0)));
        // The 129th player pushes the first UUID out of the window.
        assert!(vault
            .unlock_and_roll(uuid(200), "minecraft:trial_key", 200)
            .is_some());
        assert_eq!(vault.rewarded_count(), TRIAL_VAULT_REWARDED_CAP);
        assert!(!vault.is_rewarded(uuid(0)), "the oldest UUID is evicted");
        assert!(vault.is_rewarded(uuid(1)));
        assert!(vault.is_rewarded(uuid(200)));
        // The evicted player is eligible again; nobody else is.
        assert!(vault.can_unlock_for(uuid(0), "minecraft:trial_key"));
        assert!(!vault.can_unlock_for(uuid(1), "minecraft:trial_key"));
    }

    /// The unlock rolls the mounted pack's own reward table rather than a
    /// hand-written list: every stack is a `minecraft:` item id and the count
    /// comes from the table's `set_count`/pool rolls.
    #[test]
    fn trial_vault_unlock_rolls_the_mounted_reward_table() {
        let Some(_) = vanilla_loot_table_json(trial_vault_reward_table(false)) else {
            // No mounted 1.21.1 pack: the unlock is still consumed, which the
            // sibling tests pin, and the missing table is counted.
            return;
        };
        let mut vault = TrialVaultState::new(false);
        let items = vault
            .unlock_and_roll(uuid(4), "minecraft:trial_key", 1_234)
            .expect("matching key unlocks");
        assert!(!items.is_empty(), "the reward table rolls at least one pool");
        assert!(items
            .iter()
            .all(|item| item.item.starts_with("minecraft:") && item.count >= 1));
    }

    /// A wave eject rolls the real `spawners/trial_chamber/*` tables: the
    /// 50/50 `loot_tables_to_eject` pick names the key table or the consumables
    /// table, and the ominous namespace swaps in the ominous copies.
    #[test]
    fn trial_spawner_eject_rolls_the_mounted_spawner_tables() {
        // The two tables cannot be told apart by item id alone, so the pick is
        // pinned through the table bodies the resident pack ships.
        let (Some(key_body), Some(consumables)) = (
            vanilla_loot_table_json("minecraft:spawners/trial_chamber/key"),
            vanilla_loot_table_json("minecraft:spawners/trial_chamber/consumables"),
        ) else {
            return;
        };
        assert!(key_body.contains("minecraft:trial_key"));
        assert!(consumables.contains("minecraft:cooked_chicken"));
        for seed in 0..8 {
            let ejected = trial_spawner_eject(false, 2, seed);
            assert_eq!(ejected.len(), 2, "one roll per detected player");
            assert!(ejected.iter().all(|item| {
                key_body.contains(&format!("\"{}\"", item.item))
                    || consumables.contains(&format!("\"{}\"", item.item))
            }));
        }
        // Ominous waves eject from the `ominous/` copies; the ominous key table
        // is the only place `ominous_trial_key` can come from.
        let mut ominous_keys = 0;
        for seed in 0..16 {
            for item in trial_spawner_eject(true, 1, seed) {
                if item.item == "minecraft:ominous_trial_key" {
                    ominous_keys += 1;
                }
            }
        }
        assert!(ominous_keys > 0, "the ominous key table is reachable");
        assert!(
            trial_spawner_eject(false, 1, 0)
                .iter()
                .all(|item| item.item != "minecraft:ominous_trial_key"),
            "a normal wave can never eject the ominous key"
        );
        assert!(trial_spawner_eject(true, 0, 7).is_empty());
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
            apply_item_modifier_json(body, item, ctx, &mut rng, &res),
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
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                "a9f:raining_or_not".to_string(),
                r#"{"condition":"minecraft:weather_check"}"#.to_string(),
            );
        let referenced = holds(
            r#"{"condition":"minecraft:reference","name":"a9f:raining_or_not"}"#,
            &LootContext::default(),
        );
        predicate_bodies()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove("a9f:raining_or_not");
        assert!(referenced, "a nameless weather_check holds vacuously");
    }

    /// A `reference` cycle fails closed and is recorded instead of recursing.
    #[test]
    fn a_condition_reference_cycle_is_recorded() {
        let _guard = crate::world_guard();
        {
            let mut bodies = predicate_bodies().lock().unwrap_or_else(|e| e.into_inner());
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
            let mut bodies = predicate_bodies().lock().unwrap_or_else(|e| e.into_inner());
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
