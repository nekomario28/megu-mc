// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure Vanilla 1.21.1 status-effect registry, modifier math, and runtime
//! summary helpers extracted from the root server crate.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use megu_core::ext_gate::ExtGate;
use megu_core::MutexExt;

/// Internal `Eff.id` sentinel for Hunger (matches root `HUNGER_EFFECT`).
const HUNGER_EFFECT: i32 = -16;
/// `LivingEntity.travel` water slowdown factor under Dolphin's Grace (matches root `DOLPHINS_GRACE_SLOW_DOWN`).
const DOLPHINS_GRACE_SLOW_DOWN: f32 = 0.96;

type ExtensionNameCache = OnceLock<Mutex<HashMap<Box<str>, &'static str>>>;

fn intern_effect_name(
    cache: &'static ExtensionNameCache,
    cap: usize,
    name: &str,
) -> Option<&'static str> {
    let mut interned = cache
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock_unpoison();
    if let Some(existing) = interned.get(name) {
        return Some(*existing);
    }
    if interned.len() >= cap {
        return None;
    }
    let leaked: &'static str = Box::leak(name.to_owned().into_boxed_str());
    interned.insert(name.into(), leaked);
    Some(leaked)
}

fn effect_extension_key(name: &str) -> Option<String> {
    let name = name.trim();
    let (namespace, path) = name.split_once(':')?;
    if namespace.is_empty() || path.is_empty() || path.contains(':') {
        return None;
    }
    if namespace.eq_ignore_ascii_case("minecraft") {
        return None;
    }
    Some(name.to_owned())
}

/// `assets/potion_facts_1211.json`, written from the pinned 1.21.1 server jar by
/// `tools/vanilla_data/Extract.java` through `gen_vanilla_data.sh`. The artifact owns the
/// vanilla status-effect registry: the table below is loaded from it, in its raw-id order,
/// rather than transcribed here. A checkout that never generated it logs why, naming the
/// generator, and answers [`VANILLA_EFFECT_FALLBACK`] instead.
const POTION_FACTS_ASSET: &str = "assets/potion_facts_1211.json";
const POTION_FACTS_SCHEMA: &str = "megu.potion_facts.v1";
const POTION_FACTS_FORMAT: f64 = 1.0;
const POTION_FACTS_MINECRAFT: &str = "1.21.1";
const POTION_FACTS_JAR_SHA1: &str = "59353fb40c36d304f2035d51e7d6e6baa98dc05c";
const POTION_FACTS_EXTRACTOR: &str = "tools/vanilla_data/Extract.java";
const POTION_FACTS_GENERATOR: &str = "tools/vanilla_data/gen_vanilla_data.sh";

/// The pinned 1.21.1 rows as `assets/potion_facts_1211.json` writes them, in raw-id order:
/// `(bare path, StatusEffect.isInstant())`. This is debt, not parity: a clean-room or release
/// tree carries no generated `assets/**`, and `src/effect_tests.rs` plus every `/effect`
/// name -> id caller must still answer there, so a checkout without the artifact answers this
/// table instead of nothing. The artifact owns the registry — `regenerate` it and re-pin this
/// list — and `v1211_dense_effect_registry_loads_the_pinned_artifact` fails the moment the two
/// disagree, which is the drift that lost `regeneration` from the client's hand-written copy.
pub static VANILLA_EFFECT_FALLBACK: [(&str, bool); 39] = [
    ("speed", false),
    ("slowness", false),
    ("haste", false),
    ("mining_fatigue", false),
    ("strength", false),
    ("instant_health", true),
    ("instant_damage", true),
    ("jump_boost", false),
    ("nausea", false),
    ("regeneration", false),
    ("resistance", false),
    ("fire_resistance", false),
    ("water_breathing", false),
    ("invisibility", false),
    ("blindness", false),
    ("night_vision", false),
    ("hunger", false),
    ("weakness", false),
    ("poison", false),
    ("wither", false),
    ("health_boost", false),
    ("absorption", false),
    ("saturation", true),
    ("glowing", false),
    ("levitation", false),
    ("luck", false),
    ("unluck", false),
    ("slow_falling", false),
    ("conduit_power", false),
    ("dolphins_grace", false),
    ("bad_omen", false),
    ("hero_of_the_village", false),
    ("darkness", false),
    ("trial_omen", false),
    ("raid_omen", false),
    ("wind_charged", false),
    ("weaving", false),
    ("oozing", false),
    ("infested", false),
];

/// The vanilla `BuiltInRegistries.MOB_EFFECT` rows of [`POTION_FACTS_ASSET`] in raw-id
/// order: `rows[i]` is registry id `i + 1` and carries the bare registry path plus
/// `StatusEffect.isInstant()`. Ids here are one-based for callers that consume registry
/// tables; the legacy client code stores zero-based IDs (and stores Hunger as
/// `HUNGER_EFFECT`). An artifact from another jar or one that lost a column is refused by
/// [`parse_vanilla_effect_rows`], so a shifted row can never be read as this registry.
static VANILLA_EFFECT_ROWS: OnceLock<&'static [(&'static str, bool)]> = OnceLock::new();

/// The dense table the id and name lookups answer from: [`artifact_effect_rows`] when the
/// artifact loaded, otherwise [`VANILLA_EFFECT_FALLBACK`] with a line saying which and why.
pub fn vanilla_effect_rows() -> &'static [(&'static str, bool)] {
    VANILLA_EFFECT_ROWS.get_or_init(|| match artifact_effect_rows() {
        Some(rows) => rows,
        None => {
            eprintln!(
                "megu-server: effect registry: answering the pinned 1.21.1 fallback; \
                 regenerate {POTION_FACTS_ASSET} with `{POTION_FACTS_GENERATOR}` \
                 (`{POTION_FACTS_EXTRACTOR}`)"
            );
            &VANILLA_EFFECT_FALLBACK[..]
        }
    })
}

pub fn effect_internal_id_by_name(n: &str) -> Option<i32> {
    let bare = n.trim_start_matches("minecraft:");
    if let Some(idx) = vanilla_effect_rows()
        .iter()
        .position(|&(name, _)| name == bare)
    {
        return Some(if bare == "hunger" {
            HUNGER_EFFECT
        } else {
            idx as i32
        });
    }
    dynamic_effect_internal_id(bare)
}

/// The rows the pinned artifact answers, or `None` when this checkout has not generated it
/// (the reason is logged once here, naming the generator).
pub fn artifact_effect_rows() -> Option<&'static [(&'static str, bool)]> {
    static ARTIFACT: OnceLock<Option<Vec<(&'static str, bool)>>> = OnceLock::new();
    ARTIFACT.get_or_init(load_artifact_effect_rows).as_deref()
}

fn load_artifact_effect_rows() -> Option<Vec<(&'static str, bool)>> {
    let Some(bytes) = crate::structure_transform::pinned_data_bytes(POTION_FACTS_ASSET) else {
        eprintln!(
            "megu-server: effect registry: {POTION_FACTS_ASSET} is missing; run \
             `{POTION_FACTS_GENERATOR}` (`{POTION_FACTS_EXTRACTOR}`) to generate the pinned \
             mob-effect registry"
        );
        return None;
    };
    match parse_vanilla_effect_rows(&bytes) {
        Ok(rows) => Some(rows),
        Err(error) => {
            eprintln!(
                "megu-server: effect registry: {POTION_FACTS_ASSET}: {error}; regenerate it \
                 with `{POTION_FACTS_GENERATOR}`"
            );
            None
        }
    }
}

/// Header pins plus the contiguous raw-id walk: a table from another jar, another schema
/// or with a hole in its ids fails here instead of mislabelling a row. `color`,
/// `category` and `is_instantenous` are columns of the same row, so a row missing one is a
/// truncated artifact and is refused; the lookups this module answers are name and id.
fn parse_vanilla_effect_rows(bytes: &[u8]) -> Result<Vec<(&'static str, bool)>, String> {
    use crate::json::{jarr, jbool, jint, jnum, jparse, js, jstr};
    let doc = jparse(bytes).ok_or("not a JSON document")?;
    if jstr(&doc, "schema").as_deref() != Some(POTION_FACTS_SCHEMA) {
        return Err(format!(
            "schema {:?} != {POTION_FACTS_SCHEMA}",
            jstr(&doc, "schema")
        ));
    }
    if jnum(&doc, "format") != Some(POTION_FACTS_FORMAT) {
        return Err(format!(
            "format {:?} != {POTION_FACTS_FORMAT}",
            jnum(&doc, "format")
        ));
    }
    if jstr(&doc, "minecraft_version").as_deref() != Some(POTION_FACTS_MINECRAFT) {
        return Err(format!(
            "minecraft_version {:?} != {POTION_FACTS_MINECRAFT}",
            jstr(&doc, "minecraft_version")
        ));
    }
    let provenance = js(&doc, "provenance").ok_or("no provenance object")?;
    if jstr(provenance, "jar_sha1").as_deref() != Some(POTION_FACTS_JAR_SHA1) {
        return Err("provenance.jar_sha1 is not the pinned 1.21.1 server jar".to_string());
    }
    if jstr(provenance, "extractor").as_deref() != Some(POTION_FACTS_EXTRACTOR) {
        return Err(format!(
            "provenance.extractor {:?} != {POTION_FACTS_EXTRACTOR}",
            jstr(provenance, "extractor")
        ));
    }
    let mut rows: Vec<(&'static str, bool)> = Vec::new();
    for row in jarr(&doc, "mob_effects").ok_or("no mob_effects array")? {
        let id = jint(row, "registry_id", -1);
        if id != rows.len() as i32 {
            return Err(format!(
                "mob effect raw id {id} is out of order at {}",
                rows.len()
            ));
        }
        let name = jstr(row, "id").ok_or("a mob effect row has no id")?;
        let path = name
            .strip_prefix("minecraft:")
            .ok_or_else(|| format!("mob effect {name} is not in the minecraft namespace"))?;
        if jnum(row, "color").is_none()
            || js(row, "category").is_none()
            || js(row, "is_instantenous").is_none()
        {
            return Err(format!("mob effect {name} has an incomplete row"));
        }
        let path = Box::leak(path.to_string().into_boxed_str());
        rows.push((path, jbool(row, "is_instantenous", false)));
    }
    if rows.is_empty() {
        return Err("no mob effect rows".to_string());
    }
    Ok(rows)
}

/// The first registry id an extension effect can take: the slot directly above the loaded
/// vanilla table, so no vanilla id ever moves and every extension id is `>=` this one. It
/// follows the loaded length rather than a count spelled here, so an artifact that gains a
/// row moves the extension range with it.
pub fn first_dynamic_effect_id() -> i32 {
    vanilla_effect_rows().len() as i32 + 1
}

/// How many extension effects one process may register: the bound that keeps a hostile or
/// broken pack from growing the table without limit.
const MAX_DYNAMIC_EFFECTS: usize = 1024;

/// How many distinct extension-effect names one process may intern.
const MAX_INTERNED_EFFECT_NAMES: usize = 4096;

/// The axis a status effect declares — `MobEffectCategory` in vanilla, where the
/// beneficial/harmful split decides tooltip colour, whether milk cures the effect and how
/// a consumer filters it. Vanilla answers per effect from its own classes; an extension
/// effect carries the axis its pack declared, because the dense table only lists the 39.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectCategory {
    Beneficial,
    Harmful,
    Neutral,
}

impl EffectCategory {
    /// The lowercase word a pack writes in its effect declaration.
    pub fn from_name(word: &str) -> Option<Self> {
        Some(match word.trim() {
            "beneficial" => Self::Beneficial,
            "harmful" => Self::Harmful,
            "neutral" => Self::Neutral,
            _ => return None,
        })
    }

    /// The word [`EffectCategory::from_name`] parses, so a fixture and a pack file meet in
    /// one spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Beneficial => "beneficial",
            Self::Harmful => "harmful",
            Self::Neutral => "neutral",
        }
    }
}

/// One registered extension effect: the declaration the loader supplied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ModEffectSpec {
    /// Canonical name the effect was registered under, interned so it can be answered as
    /// `&'static str`.
    name: &'static str,
    /// Declared `MobEffectCategory` axis.
    category: EffectCategory,
    /// Declared period between applications in ticks; `0` when the effect declares no
    /// periodic tick.
    tick_interval: u32,
}

/// Extension effects registered on top of [`vanilla_effect_rows`], in registration (and
/// therefore id) order. Slot `n` is registry id `first_dynamic_effect_id() + n`.
#[derive(Default)]
struct DynamicEffectRegistry {
    specs: Vec<ModEffectSpec>,
    /// Canonical name -> slot, so a name keeps one id across reloads.
    by_key: HashMap<Box<str>, usize>,
}


/// Interned extension-effect names, one per registered row.
static DYNAMIC_EFFECT_NAMES: ExtensionNameCache = OnceLock::new();

/// The seam gate: one relaxed load answers "does anything extend the status-effect
/// registry?", so an unmodded process never takes the lock and never allocates.
pub static DYNAMIC_EFFECT_GATE: ExtGate = ExtGate::new();

fn dynamic_effects() -> &'static Mutex<DynamicEffectRegistry> {
    static REGISTRY: OnceLock<Mutex<DynamicEffectRegistry>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(DynamicEffectRegistry::default()))
}

/// Register an extension status effect and answer its registry id (`>= 40`), or the id the
/// name already owns.
///
/// Registration is what makes a modded effect (`mymod:frostbite`) resolve through
/// [`effect_registry_id`], [`effect_registry_name`], [`effect_internal_id`] and
/// `name_to_effect`, so `/effect`, a potion and the `active_effects` round trip
/// all address it the way they address a vanilla effect.
///
/// `None` for a name the vanilla table already answers (a bare or `minecraft:` name — the
/// dense table owns that namespace, and a second id for one effect is the split this
/// registry exists to remove), for a malformed name, or for a table already at
/// `MAX_DYNAMIC_EFFECTS`. Re-registering a known name refreshes its declaration and keeps
/// its id, so a reload cannot leave two rows for one effect.
///
/// The consumer is the mod loader that reads a pack's effect registry; nothing in this
/// crate calls it on the vanilla path.
const _: fn(&str, EffectCategory, u32) -> Option<i32> = register_mod_effect;
pub fn register_mod_effect(
    name: &str,
    category: EffectCategory,
    tick_interval: u32,
) -> Option<i32> {
    let key = effect_extension_key(name)?;
    // Interned before the table lock: the name cache and the row table are two
    // independent locks, and no caller ever holds both at once.
    let interned = intern_effect_name(&DYNAMIC_EFFECT_NAMES, MAX_INTERNED_EFFECT_NAMES, &key)?;
    let mut registry = dynamic_effects()
        .lock_unpoison();
    let spec = ModEffectSpec {
        name: interned,
        category,
        tick_interval,
    };
    let existing = registry.by_key.get(key.as_str()).copied();
    if let Some(slot) = existing {
        registry.specs[slot] = spec;
        return Some(first_dynamic_effect_id() + slot as i32);
    }
    if registry.specs.len() >= MAX_DYNAMIC_EFFECTS {
        return None;
    }
    let slot = registry.specs.len();
    registry.specs.push(spec);
    registry.by_key.insert(key.into_boxed_str(), slot);
    let id = first_dynamic_effect_id() + slot as i32;
    DYNAMIC_EFFECT_GATE.arm();
    Some(id)
}

/// Drop every extension effect and park the seam gate; answers how many rows went away.
///
/// The gate is parked inside the table lock, so a parked gate can only ever mean "no
/// rows": a registration that lands after this arms it again.
const _: fn() -> usize = clear_mod_effects;
pub fn clear_mod_effects() -> usize {
    let mut registry = dynamic_effects()
        .lock_unpoison();
    let removed = registry.specs.len();
    registry.specs.clear();
    registry.by_key.clear();
    if removed > 0 {
        let seen = DYNAMIC_EFFECT_GATE.snapshot();
        DYNAMIC_EFFECT_GATE.park_if_stable(seen);
    }
    removed
}

/// The extension row `registry_id` names, `None` while the seam is unarmed — an unmodded
/// process answers every lookup from the dense table and never reaches the lock.
fn dynamic_effect_spec(registry_id: i32) -> Option<ModEffectSpec> {
    if !DYNAMIC_EFFECT_GATE.is_armed() {
        return None;
    }
    let slot = usize::try_from(registry_id.checked_sub(first_dynamic_effect_id())?).ok()?;
    dynamic_effects()
        .lock_unpoison()
        .specs
        .get(slot)
        .copied()
}

/// The extension slot the name `name` owns, under the same gate.
fn dynamic_effect_slot(name: &str) -> Option<usize> {
    if !DYNAMIC_EFFECT_GATE.is_armed() {
        return None;
    }
    dynamic_effects()
        .lock_unpoison()
        .by_key
        .get(name.trim())
        .copied()
}

/// The declaration a registered extension effect carries — its name, its category and its
/// periodic cadence — so a `/effect` listing or a pack rescan answers what a mod declared
/// instead of guessing. `None` for a vanilla or unregistered id.
const _: fn(i32) -> Option<(&'static str, EffectCategory, u32)> = dynamic_effect_declaration;
pub fn dynamic_effect_declaration(
    registry_id: i32,
) -> Option<(&'static str, EffectCategory, u32)> {
    let spec = dynamic_effect_spec(registry_id)?;
    Some((spec.name, spec.category, spec.tick_interval))
}

// The `from_name`/`as_str` pair is a loader's parse and its inverse; pinning them keeps
// the published surface type-checked until the loader wire lands.
const _: fn(&str) -> Option<EffectCategory> = EffectCategory::from_name;
const _: fn(EffectCategory) -> &'static str = EffectCategory::as_str;

/// The one-based registry id `id` names: the loaded vanilla row first, then the extension
/// table. `None` past the end of both, so an id the registry never assigned answers
/// nothing instead of a neighbouring effect.
pub fn effect_registry_name(id: i32) -> Option<&'static str> {
    let dense = usize::try_from(id)
        .ok()
        .and_then(|id| id.checked_sub(1))
        .and_then(|index| vanilla_effect_rows().get(index).map(|row| row.0));
    dense.or_else(|| dynamic_effect_spec(id).map(|spec| spec.name))
}

pub fn effect_registry_id(name: &str) -> Option<i32> {
    let bare = name.trim_start_matches("minecraft:");
    vanilla_effect_rows()
        .iter()
        .position(|row| row.0 == bare)
        .map(|index| index as i32 + 1)
        .or_else(|| {
            dynamic_effect_slot(name).map(|slot| first_dynamic_effect_id() + slot as i32)
        })
}

pub fn effect_internal_id(registry_id: i32) -> Option<i32> {
    let name = effect_registry_name(registry_id)?;
    Some(if name == "hunger" {
        HUNGER_EFFECT
    } else {
        registry_id - 1
    })
}

/// The internal (`Eff.id`) form of a registered extension effect: the same
/// `registry id - 1` the vanilla rows use, so `/effect` and the potion path can hand
/// `name_to_effect` an id for an effect the dense table never listed.
pub fn dynamic_effect_internal_id(name: &str) -> Option<i32> {
    dynamic_effect_slot(name).map(|slot| first_dynamic_effect_id() - 1 + slot as i32)
}

/// The five vanilla `MobEffect` attribute axes. Production selects only
/// `AttackSpeed` (the equip refresh in `combat_and_health`); speed,
/// strength/weakness and health_boost/absorption each have their own live
/// consumer (`sync_effect_attribute_bonuses`, `melee_effect_attack_bonus`, the
/// anticheat `speed_level`), so the other axis names are constructed only by
/// the `effect_tests` fixture oracle and carry its gate. The discriminant pins
/// the column of `EffectAttributeModifiers::axis`, so a variant can be gated
/// without shifting its neighbours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectAttribute {
    MovementSpeed = 0,
    AttackSpeed = 1,
    AttackDamage = 2,
    MaxHealth = 3,
    MaxAbsorption = 4,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EffectAttributeModifiers {
    /// Factor applied to the base value; `1.0` means unchanged.
    pub movement_speed: f32,
    /// Factor applied to the base value; `1.0` means unchanged.
    pub attack_speed: f32,
    /// Flat damage added to the base attack damage.
    pub attack_damage: f32,
    pub max_health: f32,
    pub max_absorption: f32,
}

impl EffectAttributeModifiers {
    /// The value on one axis. The `[f32; 5]` column order is the enum's
    /// discriminant order, so every axis is read here — the aggregate stays a
    /// single struct instead of one formula per axis, and a gated axis name
    /// cannot leave an unread field behind.
    fn axis(&self, axis: EffectAttribute) -> f32 {
        [
            self.movement_speed,
            self.attack_speed,
            self.attack_damage,
            self.max_health,
            self.max_absorption,
        ][axis as usize]
    }
}

pub fn effect_attribute_modifiers(
    registry_id: i32,
    amplifier: i32,
) -> EffectAttributeModifiers {
    let levels = (amplifier as f32) + 1.0;
    let mut modifiers = EffectAttributeModifiers::default();
    match effect_registry_name(registry_id) {
        Some("speed") => modifiers.movement_speed = 1.0 + 0.2 * levels,
        Some("slowness") => modifiers.movement_speed = (1.0 - 0.15 * levels).max(0.0),
        Some("haste") => modifiers.attack_speed = 1.0 + 0.1 * levels,
        Some("mining_fatigue") => modifiers.attack_speed = (1.0 - 0.1 * levels).max(0.0),
        Some("strength") => modifiers.attack_damage = 3.0 * levels,
        Some("weakness") => modifiers.attack_damage = -4.0 * levels,
        Some("health_boost") => modifiers.max_health = 4.0 * levels,
        Some("absorption") => modifiers.max_absorption = 4.0 * levels,
        _ => {}
    }
    modifiers
}

pub fn effect_attribute_modifier(
    registry_id: i32,
    amplifier: i32,
    attribute: EffectAttribute,
) -> f32 {
    effect_attribute_modifiers(registry_id, amplifier).axis(attribute)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DamageKind {
    Ordinary,
    Fire,
    Lava,
    Fall,
    Void,
    Kill,
}

pub fn resistance_multiplier(amplifier: i32) -> f32 {
    (1.0 - 0.2 * (amplifier as f32 + 1.0)).max(0.0)
}

pub fn incoming_damage_after_effects(
    damage: f32,
    kind: DamageKind,
    resistance_amplifier: Option<i32>,
    fire_resistance: bool,
    slow_falling: bool,
) -> f32 {
    if damage <= 0.0 || matches!(kind, DamageKind::Void | DamageKind::Kill) {
        return damage.max(0.0);
    }
    if fire_resistance && matches!(kind, DamageKind::Fire | DamageKind::Lava) {
        return 0.0;
    }
    if slow_falling && kind == DamageKind::Fall {
        return 0.0;
    }
    if let Some(amplifier) = resistance_amplifier {
        return damage * resistance_multiplier(amplifier);
    }
    damage
}

pub fn slow_falling_gravity_multiplier(active: bool) -> f32 {
    if active {
        0.125
    } else {
        1.0
    }
}

pub fn periodic_effect_interval(base_ticks: u32, amplifier: i32) -> u32 {
    // Java's int shift masks the shift count to five bits. Clamp the resulting
    // interval to one tick so high amplifiers never create a zero divisor.
    let shifted = base_ticks >> ((amplifier as u32) & 31);
    shifted.max(1)
}

pub fn poison_damage(amplifier: i32) -> f32 {
    let _ = amplifier;
    1.0
}

pub fn wither_damage(amplifier: i32) -> f32 {
    let _ = amplifier;
    1.0
}

pub fn regeneration_heal(amplifier: i32) -> f32 {
    let _ = amplifier;
    1.0
}

pub fn hunger_exhaustion_per_tick(amplifier: i32) -> f32 {
    0.005 * (amplifier as f32 + 1.0)
}

pub fn saturation_tick(food: i32, saturation: f32) -> (i32, f32) {
    saturation_tick_for(food, saturation, 0)
}

/// `SaturationEffect.applyEffectTick`: `FoodData.eat(amplifier + 1, 1.0)`
/// restores `amplifier + 1` food and twice that in saturation every tick,
/// saturation capped at the resulting food level.
pub fn saturation_tick_for(food: i32, saturation: f32, amplifier: i32) -> (i32, f32) {
    let food = (food + amplifier + 1).clamp(0, 20);
    (
        food,
        (saturation + 2.0 * (amplifier as f32 + 1.0)).clamp(0.0, food as f32),
    )
}

pub fn effect_prevents_drowning(registry_ids: &[i32]) -> bool {
    registry_ids.iter().any(|id| {
        matches!(
            effect_registry_name(*id),
            Some("water_breathing" | "conduit_power")
        )
    })
}

pub fn levitation_velocity_delta(vertical_velocity: f64, amplifier: i32) -> f64 {
    (0.05 * (amplifier as f64 + 1.0) - vertical_velocity) * 0.2
}

pub fn instant_effect_amount(healing: bool, amplifier: i32) -> f32 {
    let base = if healing { 4i32 } else { 6i32 };
    base.wrapping_shl(amplifier as u32) as f32
}

/// `LivingEntity#isInvertedHealAndHarm` as it applies to the instant pair: a
/// target in the undead family (`#minecraft:undead` — zombies, skeletons,
/// phantoms, the wither, …) swaps Instant Health and Instant Damage.
pub fn instant_effect_harmful(harm: bool, inverted_heal_and_harm: bool) -> bool {
    harm != inverted_heal_and_harm
}

/// `HealOrHarmMobEffect#applyEffectTick` in health points, scaled by the
/// caller's splash/lingering distance factor.
///
/// The two instant effects share one implementation in vanilla: a *healing*
/// application restores `4 << amplifier` and a *harmful* one deals
/// `6 << amplifier` magic damage, and the pair inverts on undead targets, so
/// Instant Damage heals an undead for `4 << amplifier` while Instant Health
/// hurts it for `6 << amplifier`.
pub fn instant_effect_health_delta(
    harm: bool,
    amplifier: i32,
    inverted_heal_and_harm: bool,
    scale: f32,
) -> f32 {
    let magnitude = (if instant_effect_harmful(harm, inverted_heal_and_harm) {
        6i32
    } else {
        4i32
    })
    // Java's `Math.max(4 << amplifier, 0)` keeps a negative magnitude from
    // flipping the sign; the shift masks its count to five bits.
    .wrapping_shl((amplifier as u32) & 31)
    .max(0);
    let amount = if instant_effect_harmful(harm, inverted_heal_and_harm) {
        -magnitude
    } else {
        magnitude
    };
    amount as f32 * scale.max(0.0)
}

/// The entity carries `name` (a registry id from [`vanilla_effect_rows`]) at any
/// amplifier. `registry_ids` holds the one-based registry ids the wire and the
/// save format use.
pub fn effect_named_present(registry_ids: &[i32], name: &str) -> bool {
    registry_ids
        .iter()
        .any(|id| effect_registry_name(*id) == Some(name))
}

/// `MobEffects.SLOW_FALLING` empties `LivingEntity`'s fall-damage arm.
pub fn effect_negates_fall_damage(registry_ids: &[i32]) -> bool {
    effect_named_present(registry_ids, "slow_falling")
}

/// The `gravity` attribute slow falling contributes while active: 0.125 of
/// normal, or 1.0 without it.
pub fn effect_gravity_scale(registry_ids: &[i32]) -> f32 {
    slow_falling_gravity_multiplier(effect_negates_fall_damage(registry_ids))
}

/// The `max_absorption`/`max_health` attribute total over `effects`, which
/// carries `(registry id, amplifier)` pairs: +4.0 per effect level.
pub fn effect_attribute_bonus(effects: &[(i32, i32)], name: &str) -> f32 {
    effects
        .iter()
        .filter(|&&(id, _)| effect_registry_name(id) == Some(name))
        .map(|&(_, amplifier)| 4.0 * (amplifier as f32 + 1.0))
        .sum()
}

/// Night vision brightens the client's view; the server side of the contract
/// is the flag itself.
pub fn effect_grants_night_vision(registry_ids: &[i32]) -> bool {
    effect_named_present(registry_ids, "night_vision")
}

/// `Entity.setInvisible`/the invisible flag the client and target selection
/// consume.
pub fn effect_is_invisible(registry_ids: &[i32]) -> bool {
    effect_named_present(registry_ids, "invisibility")
}

/// `SharedEntityFlags`' glowing outline flag.
pub fn effect_outlines_entity(registry_ids: &[i32]) -> bool {
    effect_named_present(registry_ids, "glowing")
}

/// `MobEffects.DARKNESS` dims the fog client-side; the flag is the whole
/// server-side contract.
pub fn effect_darkens_view(registry_ids: &[i32]) -> bool {
    effect_named_present(registry_ids, "darkness")
}

/// `LivingEntity.travel`'s water branch: Dolphin's Grace overrides the
/// slowdown factor to 0.96F. Returns the factor in force.
pub fn effect_swim_slow_down(registry_ids: &[i32]) -> f32 {
    if effect_named_present(registry_ids, "dolphins_grace") {
        DOLPHINS_GRACE_SLOW_DOWN
    } else {
        1.0
    }
}

/// `Levitation.applyEffectTick` lerps vertical velocity toward
/// `0.05 * (amplifier + 1)` every tick.
pub fn levitation_upward_velocity(amplifier: i32) -> f64 {
    0.05 * (amplifier as f64 + 1.0)
}

/// The inverse of [`effect_internal_id`]: the legacy `Eff.id` is the zero-based
/// registry index for every effect except Hunger, which rides the
/// `HUNGER_EFFECT` sentinel.
pub fn effect_registry_id_of_internal(internal: i32) -> Option<i32> {
    if internal == HUNGER_EFFECT {
        return effect_registry_id("hunger");
    }
    let registry = internal.checked_add(1)?;
    effect_registry_name(registry)?;
    Some(registry)
}

/// One pass over the active `(registry id, amplifier)` pairs that condenses
/// every status effect the rest of the tick machinery needs into a single
/// view: client-facing flags, movement/gravity scalars, loot bonuses and the
/// 1.21.1 Trial Chambers carriers.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EffectRuntimeSummary {
    /// `MobEffects.NIGHT_VISION` — client brightening; the flag itself is the
    /// server-side contract.
    pub night_vision: bool,
    /// `Entity.setInvisible` — shared-flags bit `0x20`.
    pub invisible: bool,
    /// `MobEffects.GLOWING` — shared-flags outline bit `0x40`.
    pub outlined: bool,
    /// Blindness or Darkness is dimming the fog client-side.
    pub fog_darkened: bool,
    /// `MobEffects.BLINDNESS` — also gates crits and sprint-knockback in
    /// vanilla's attack paths.
    pub blinded: bool,
    /// `LivingEntity.travel`'s water slowdown factor: `0.96` with Dolphin's
    /// Grace, `1.0` otherwise.
    pub swim_slow_down: f32,
    /// `MobEffects.SLOW_FALLING` empties the fall-damage arm.
    pub negates_fall_damage: bool,
    /// Effective gravity multiplier while falling (`0.125` slow falling).
    pub gravity_scale: f32,
    /// `Levitation.applyEffectTick`'s target upward velocity; `0.0` when the
    /// effect is not carried.
    pub levitation_velocity: f64,
    /// `LivingEntity.getJumpBoostPower`: `0.1 * (amplifier + 1)`.
    pub jump_boost_bonus_velocity: f32,
    /// Net `generic.luck` for loot rolls: `+(amp + 1)` luck, `-(amp + 1)` unluck.
    pub luck_bonus: f32,
    /// Cobweb movement factor: Weaving raises vanilla's `0.25` to `0.5`.
    pub cobweb_speed_scale: f32,
    /// `MobEffects.TRIAL_OMEN` arms ominous trial spawners.
    pub trial_omen_active: bool,
    /// `MobEffects.INFESTED` — 1.21.1 on-hurt silverfish carrier.
    pub has_infested: bool,
    /// `MobEffects.OOZING` — 1.21.1 on-death slime carrier.
    pub has_oozing: bool,
    /// `MobEffects.WEAVING` — 1.21.1 on-death cobweb carrier.
    pub has_weaving: bool,
    /// `MobEffects.WIND_CHARGED` — 1.21.1 on-death wind-burst carrier.
    pub has_wind_charged: bool,
}

/// Summarizes the active `(registry id, amplifier)` effect set in one pass,
/// folding the per-effect helpers into a single runtime view.
pub fn summarize_active_effects(effects: &[(i32, i32)]) -> EffectRuntimeSummary {
    let registry_ids: Vec<i32> = effects.iter().map(|&(id, _)| id).collect();
    let levitation_amplifier = effects
        .iter()
        .filter(|&&(id, _)| effect_registry_name(id) == Some("levitation"))
        .map(|&(_, amplifier)| amplifier)
        .max();
    EffectRuntimeSummary {
        night_vision: effect_grants_night_vision(&registry_ids),
        invisible: effect_is_invisible(&registry_ids),
        outlined: effect_outlines_entity(&registry_ids),
        fog_darkened: effect_darkens_view(&registry_ids)
            || effect_named_present(&registry_ids, "blindness"),
        blinded: effect_named_present(&registry_ids, "blindness"),
        swim_slow_down: effect_swim_slow_down(&registry_ids),
        negates_fall_damage: effect_negates_fall_damage(&registry_ids),
        gravity_scale: effect_gravity_scale(&registry_ids),
        levitation_velocity: levitation_amplifier.map_or(0.0, levitation_upward_velocity),
        jump_boost_bonus_velocity: jump_boost_velocity_bonus(effects),
        luck_bonus: luck_loot_bonus(effects),
        cobweb_speed_scale: if effect_named_present(&registry_ids, "weaving") {
            0.5
        } else {
            0.25
        },
        trial_omen_active: effect_named_present(&registry_ids, "trial_omen"),
        has_infested: effect_named_present(&registry_ids, "infested"),
        has_oozing: effect_named_present(&registry_ids, "oozing"),
        has_weaving: effect_named_present(&registry_ids, "weaving"),
        has_wind_charged: effect_named_present(&registry_ids, "wind_charged"),
    }
}

/// Deterministic 64-bit mixer (splitmix64) for the reactive Trial Chambers
/// rolls: a stable seed always yields the same outcome.
fn fx_mix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
    z ^ (z >> 31)
}

/// `InfestedMobEffect`: each accepted hurt has a 10% chance to release one or
/// two silverfish. The `seed` roll is caller-supplied so the check stays pure.
pub fn infested_on_hurt_silverfish_count(seed: u64, has_infested: bool) -> u8 {
    if !has_infested {
        return 0;
    }
    let roll = fx_mix64(seed);
    if !roll.is_multiple_of(10) {
        return 0;
    }
    1 + ((roll >> 8) & 1) as u8
}

/// `OozingMobEffect.onMobRemoved`: up to two medium slimes at the death point,
/// bounded by `maxEntityCramming` headroom (`0` disables the cap, matching the
/// gamerule's disabled state).
pub fn oozing_on_death_slime_count(
    nearby_slimes: usize,
    max_entity_cramming: usize,
    has_oozing: bool,
) -> u8 {
    if !has_oozing {
        return 0;
    }
    let headroom = if max_entity_cramming == 0 {
        2
    } else {
        max_entity_cramming.saturating_sub(nearby_slimes)
    };
    headroom.min(2) as u8
}

/// `WeavingMobEffect.onMobRemoved`: scatters two or three cobweb offsets in the
/// 3x3x3 cell block around the death position. Offsets are unique, ordered by
/// the deterministic `seed` draw.
pub fn weaving_on_death_cobweb_offsets(
    seed: u64,
    has_weaving: bool,
) -> Vec<(i32, i32, i32)> {
    if !has_weaving {
        return Vec::new();
    }
    let mut state = fx_mix64(seed);
    let count = 2 + (state % 2) as usize;
    let mut offsets = Vec::with_capacity(count);
    while offsets.len() < count {
        state = fx_mix64(state ^ 0x9e3779b97f4a7c15);
        let cell = (state % 27) as i32;
        let offset = (cell % 3 - 1, (cell / 3) % 3 - 1, cell / 9 - 1);
        if !offsets.contains(&offset) {
            offsets.push(offset);
        }
    }
    offsets
}

/// `WindChargedMobEffect.onMobRemoved`: the death wind burst knocks entities
/// back across a 3.5-block radius; inactive carriers burst nothing.
pub fn wind_charged_on_death_burst_radius(has_wind_charged: bool) -> f32 {
    if has_wind_charged {
        3.5
    } else {
        0.0
    }
}

/// `generic.luck` over the effect set: Luck adds `amplifier + 1`, Unluck
/// subtracts it. Multiple instances collapse to the strongest of each, like
/// vanilla's single-instance-per-effect map.
pub fn luck_loot_bonus(effects: &[(i32, i32)]) -> f32 {
    let level = |name: &str| {
        effects
            .iter()
            .filter(|&&(id, _)| effect_registry_name(id) == Some(name))
            .map(|&(_, amplifier)| amplifier + 1)
            .max()
            .unwrap_or(0) as f32
    };
    level("luck") - level("unluck")
}

/// `LivingEntity.getJumpBoostPower`: `0.1 * (amplifier + 1)` from the strongest
/// Jump Boost instance, `0.0` without one.
pub fn jump_boost_velocity_bonus(effects: &[(i32, i32)]) -> f32 {
    effects
        .iter()
        .filter(|&&(id, _)| effect_registry_name(id) == Some("jump_boost"))
        .map(|&(_, amplifier)| 0.1 * (amplifier as f32 + 1.0))
        .fold(0.0, f32::max)
}



#[cfg(test)]
mod tests {
    use super::*;

    fn ensure_repo_root_cwd() {
        static INIT: std::sync::Once = std::sync::Once::new();
        INIT.call_once(|| {
            if let Some(root) = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent() {
                let _ = std::env::set_current_dir(root);
            }
        });
    }

    fn effect_negates_fire_damage(registry_ids: &[i32]) -> bool {
        effect_named_present(registry_ids, "fire_resistance")
    }

    fn effect_bonus_absorption(effects: &[(i32, i32)]) -> f32 {
        effect_attribute_bonus(effects, "absorption")
    }

    fn effect_bonus_max_health(effects: &[(i32, i32)]) -> f32 {
        effect_attribute_bonus(effects, "health_boost")
    }

    fn hero_trade_discount(level: i32) -> f32 {
        0.3 + 0.0625 * (level - 1).max(0) as f32
    }

    #[test]
    fn p5b_parity_status_effects_cover_vanilla_1211_hooks() {
        // Registry ids are one-based; the registry test pins the full table.
        assert!(effect_prevents_drowning(&[13]) && effect_prevents_drowning(&[29]));
        assert!(!effect_prevents_drowning(&[1, 12]));
        assert!(effect_negates_fall_damage(&[28]));
        assert_eq!(effect_gravity_scale(&[28]), 0.125);
        assert_eq!(effect_gravity_scale(&[]), 1.0);
        assert!(effect_negates_fire_damage(&[12]));
        assert!(!effect_negates_fire_damage(&[28]));
        assert!(effect_grants_night_vision(&[16]));
        assert!(effect_is_invisible(&[14]));
        assert!(effect_outlines_entity(&[24]));
        assert!(effect_darkens_view(&[33]));
        assert_eq!(effect_swim_slow_down(&[30]), 0.96);
        assert_eq!(effect_swim_slow_down(&[]), 1.0);
    }


    #[test]
    fn p5b_parity_periodic_rates_and_lethal_bounds_match_vanilla() {
        // Poison every max(1, 25 >> amp) ticks, never below 1 HP of damage
        // application; wither every max(1, 40 >> amp) and lethal; regen every
        // max(1, 50 >> amp).
        assert_eq!(periodic_effect_interval(25, 0), 25);
        assert_eq!(periodic_effect_interval(25, 1), 12);
        assert_eq!(periodic_effect_interval(40, 0), 40);
        assert_eq!(periodic_effect_interval(40, 2), 10);
        assert_eq!(periodic_effect_interval(50, 0), 50);
        assert_eq!(periodic_effect_interval(25, 31), 1);
        assert_eq!(periodic_effect_interval(40, 255), 1);
        assert_eq!(poison_damage(4), 1.0);
        assert_eq!(wither_damage(4), 1.0);
        assert_eq!(regeneration_heal(4), 1.0);
    }


    #[test]
    fn p5b_parity_health_absorption_levitation_and_hero_values() {
        assert_eq!(effect_bonus_absorption(&[(22, 0)]), 4.0);
        assert_eq!(effect_bonus_absorption(&[(22, 3)]), 16.0);
        assert_eq!(effect_bonus_max_health(&[(21, 0)]), 4.0);
        assert_eq!(effect_bonus_max_health(&[(21, 4), (1, 0)]), 20.0);
        assert_eq!(levitation_upward_velocity(0), 0.05);
        assert_eq!(levitation_upward_velocity(1), 0.10);
        assert!((hero_trade_discount(1) - 0.30).abs() < 1e-6);
        assert!((hero_trade_discount(2) - 0.3625).abs() < 1e-6);
        assert!((hero_trade_discount(5) - 0.55).abs() < 1e-6);
    }


    #[test]
    fn p5b_parity_hunger_and_saturation_follow_vanilla_food_math() {
        assert_eq!(hunger_exhaustion_per_tick(0), 0.005);
        assert_eq!(hunger_exhaustion_per_tick(2), 0.015);
        // `eat(amplifier + 1, 1.0)`: +amp+1 food, twice that saturation.
        assert_eq!(saturation_tick_for(10, 3.0, 0), (11, 5.0));
        assert_eq!(saturation_tick_for(10, 0.0, 1), (12, 4.0));
        assert_eq!(saturation_tick_for(19, 19.0, 4), (20, 20.0));
    }


    #[test]
    fn v1211_runtime_summary_maps_every_remaining_status_effect() {
        // One-based registry ids: blindness 15, darkness 33, dolphins_grace 30,
        // glowing 24, infested 39, invisibility 14, jump_boost 8, levitation
        // 25, luck 26, night_vision 16, oozing 38, slow_falling 28, trial_omen
        // 34, unluck 27, weaving 37, wind_charged 36.
        let effects: Vec<(i32, i32)> = vec![
            (15, 0), (33, 0), (30, 0), (24, 0), (39, 0), (14, 0), (8, 2), (25, 1),
            (26, 1), (16, 0), (38, 0), (28, 0), (34, 0), (27, 0), (37, 0), (36, 0),
        ];
        let s = summarize_active_effects(&effects);
        assert!(s.night_vision);
        assert!(s.invisible);
        assert!(s.outlined);
        assert!(s.fog_darkened);
        assert!(s.blinded);
        assert_eq!(s.swim_slow_down, 0.96);
        assert!(s.negates_fall_damage);
        assert_eq!(s.gravity_scale, 0.125);
        assert_eq!(s.levitation_velocity, 0.10, "amplifier 1 -> 0.05 * 2");
        assert!((s.jump_boost_bonus_velocity - 0.3).abs() < 1e-6);
        assert_eq!(s.luck_bonus, 1.0, "luck 2 levels minus unluck 1 level");
        assert_eq!(s.cobweb_speed_scale, 0.5);
        assert!(s.trial_omen_active);
        assert!(s.has_infested);
        assert!(s.has_oozing);
        assert!(s.has_weaving);
        assert!(s.has_wind_charged);

        let empty = summarize_active_effects(&[]);
        assert_eq!(empty, EffectRuntimeSummary {
            swim_slow_down: 1.0,
            gravity_scale: 1.0,
            cobweb_speed_scale: 0.25,
            ..EffectRuntimeSummary::default()
        });
    }


    #[test]
    fn v1211_blindness_darkness_and_night_vision_summarize_independently() {
        let blind = summarize_active_effects(&[(15, 0)]);
        assert!(blind.fog_darkened && blind.blinded && !blind.night_vision);
        let dark = summarize_active_effects(&[(33, 0)]);
        assert!(dark.fog_darkened && !dark.blinded);
        let night = summarize_active_effects(&[(16, 0)]);
        assert!(night.night_vision && !night.fog_darkened && !night.blinded);
    }


    #[test]
    fn v1211_luck_unluck_and_jump_boost_follow_vanilla_formulas() {
        assert_eq!(luck_loot_bonus(&[]), 0.0);
        assert_eq!(luck_loot_bonus(&[(26, 0)]), 1.0);
        assert_eq!(luck_loot_bonus(&[(26, 2)]), 3.0);
        assert_eq!(luck_loot_bonus(&[(27, 0)]), -1.0);
        assert_eq!(luck_loot_bonus(&[(27, 1)]), -2.0);
        assert_eq!(luck_loot_bonus(&[(26, 1), (27, 0)]), 1.0);
        // Strongest instance wins, like vanilla's one-instance-per-effect map.
        assert_eq!(luck_loot_bonus(&[(26, 0), (26, 4)]), 5.0);
        assert_eq!(jump_boost_velocity_bonus(&[]), 0.0);
        assert_eq!(jump_boost_velocity_bonus(&[(8, 0)]), 0.1);
        assert!((jump_boost_velocity_bonus(&[(8, 1)]) - 0.2).abs() < 1e-6);
        assert_eq!(jump_boost_velocity_bonus(&[(8, 0), (8, 3)]), 0.4);
    }


    #[test]
    fn v1211_infested_oozing_weaving_wind_charged_rolls_are_deterministic() {
        // Infested: exactly 10% of the deterministic seeds release 1..=2 fish.
        assert_eq!(infested_on_hurt_silverfish_count(0, false), 0);
        let mut releases = 0usize;
        for seed in 0..10_000u64 {
            let n = infested_on_hurt_silverfish_count(seed, true);
            assert!(n <= 2);
            releases += usize::from(n > 0);
        }
        assert!(
            (900..=1100).contains(&releases),
            "10% hurt roll must trigger for about a tenth of seeds, got {releases}"
        );
        let seeded: Vec<u8> = (0..32).map(|s| infested_on_hurt_silverfish_count(s, true)).collect();
        assert_eq!(
            seeded,
            (0..32).map(|s| infested_on_hurt_silverfish_count(s, true)).collect::<Vec<_>>()
        );

        // Oozing: up to two medium slimes, capped by the cramming headroom.
        assert_eq!(oozing_on_death_slime_count(0, 24, true), 2);
        assert_eq!(oozing_on_death_slime_count(23, 24, true), 1);
        assert_eq!(oozing_on_death_slime_count(24, 24, true), 0);
        assert_eq!(oozing_on_death_slime_count(0, 1, true), 1);
        assert_eq!(oozing_on_death_slime_count(0, 0, true), 2, "cramming disabled");
        assert_eq!(oozing_on_death_slime_count(0, 24, false), 0);

        // Weaving: 2..=3 unique offsets inside the 3x3x3 death cell.
        for seed in 0..64u64 {
            let offsets = weaving_on_death_cobweb_offsets(seed, true);
            assert!((2..=3).contains(&offsets.len()), "seed {seed}");
            let mut unique = offsets.clone();
            unique.sort_unstable();
            unique.dedup();
            assert_eq!(unique.len(), offsets.len(), "seed {seed} duplicated a cell");
            for &(dx, dy, dz) in &offsets {
                assert!((-1..=1).contains(&dx) && (-1..=1).contains(&dy) && (-1..=1).contains(&dz));
            }
            assert_eq!(offsets, weaving_on_death_cobweb_offsets(seed, true));
        }
        assert!(weaving_on_death_cobweb_offsets(7, false).is_empty());

        // Wind Charged: 3.5-block burst radius, nothing without the carrier.
        assert_eq!(wind_charged_on_death_burst_radius(true), 3.5);
        assert_eq!(wind_charged_on_death_burst_radius(false), 0.0);
    }


    /// All 39 `BuiltInRegistries.MOB_EFFECT` rows, in raw-id order, with the
    /// `StatusEffect.isInstant()` flag: `speed` first, `regeneration` at raw id 9, `infested`
    /// last, and the three instantaneous effects are the pair plus Saturation. A
    /// hand-maintained copy drifts (the client's did: `regeneration` went missing), so the
    /// rows are the artifact's and the fallback is locked to them below.
    #[test]
    fn v1211_dense_effect_registry_loads_the_pinned_artifact() {
        // Whatever the source, the table the lookups answer from is the 39-row 1.21.1
        // registry: the artifact when it loaded, the pinned fallback otherwise. A checkout
        // that has not generated the artifact is still asserted, so the fallback cannot rot
        // into the drifted list this module used to carry.
        ensure_repo_root_cwd();
        let rows = vanilla_effect_rows();
        assert_eq!(rows.len(), 39, "1.21.1 registers 39 mob effects");
        let names: Vec<&str> = rows.iter().map(|row| row.0).collect();
        // The brief's raw ids are zero-based; the table is one-based.
        assert_eq!(names[0], "speed", "raw id 0");
        assert_eq!(names[9], "regeneration", "raw id 9");
        assert_eq!(names[38], "infested", "raw id 38");
        for (index, name) in names.iter().enumerate() {
            let registry = index as i32 + 1;
            assert_eq!(effect_registry_name(registry), Some(*name), "{name}");
            assert_eq!(effect_registry_id(name), Some(registry), "{name}");
        }
        let instant = |name: &str| rows.iter().find(|row| row.0 == name).map(|row| row.1);
        for name in ["instant_health", "instant_damage", "saturation"] {
            assert_eq!(instant(name), Some(true), "{name} is `InstantenousMobEffect`");
        }
        assert_eq!(instant("regeneration"), Some(false));

        // The drift lock: the fallback must equal the artifact whenever the artifact is
        // installed, so regenerating the data can never leave a stale copy answering.
        let Some(artifact) = artifact_effect_rows() else {
            eprintln!(
                "skipping the mob-effect fallback drift check: {POTION_FACTS_ASSET} is not \
                 generated"
            );
            return;
        };
        assert_eq!(
            artifact,
            &VANILLA_EFFECT_FALLBACK[..],
            "regenerate {POTION_FACTS_ASSET} or re-pin VANILLA_EFFECT_FALLBACK"
        );
    }


}
