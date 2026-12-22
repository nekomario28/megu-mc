use super::*;
use megu_core::ext_gate::ExtGate;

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
static VANILLA_EFFECT_FALLBACK: [(&str, bool); 39] = [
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
fn vanilla_effect_rows() -> &'static [(&'static str, bool)] {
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

pub(super) fn effect_internal_id_by_name(n: &str) -> Option<i32> {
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
fn artifact_effect_rows() -> Option<&'static [(&'static str, bool)]> {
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
fn first_dynamic_effect_id() -> i32 {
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
pub(crate) enum EffectCategory {
    Beneficial,
    Harmful,
    Neutral,
}

impl EffectCategory {
    /// The lowercase word a pack writes in its effect declaration.
    pub(crate) fn from_name(word: &str) -> Option<Self> {
        Some(match word.trim() {
            "beneficial" => Self::Beneficial,
            "harmful" => Self::Harmful,
            "neutral" => Self::Neutral,
            _ => return None,
        })
    }

    /// The word [`EffectCategory::from_name`] parses, so a fixture and a pack file meet in
    /// one spelling.
    pub(crate) fn as_str(self) -> &'static str {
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

static DYNAMIC_EFFECTS: OnceLock<Mutex<DynamicEffectRegistry>> = OnceLock::new();

/// Interned extension-effect names, one per registered row.
static DYNAMIC_EFFECT_NAMES: ExtensionNameCache = OnceLock::new();

/// The seam gate: one relaxed load answers "does anything extend the status-effect
/// registry?", so an unmodded process never takes the lock and never allocates.
static DYNAMIC_EFFECT_GATE: ExtGate = ExtGate::new();

fn dynamic_effects() -> &'static Mutex<DynamicEffectRegistry> {
    DYNAMIC_EFFECTS.get_or_init(|| Mutex::new(DynamicEffectRegistry::default()))
}

/// Register an extension status effect and answer its registry id (`>= 40`), or the id the
/// name already owns.
///
/// Registration is what makes a modded effect (`mymod:frostbite`) resolve through
/// [`effect_registry_id`], [`effect_registry_name`], [`effect_internal_id`] and
/// [`crate::name_to_effect`], so `/effect`, a potion and the `active_effects` round trip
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
pub(crate) fn register_mod_effect(
    name: &str,
    category: EffectCategory,
    tick_interval: u32,
) -> Option<i32> {
    let key = extension_registry_key(name)?;
    // Interned before the table lock: the name cache and the row table are two
    // independent locks, and no caller ever holds both at once.
    let interned = intern_extension_name(&DYNAMIC_EFFECT_NAMES, MAX_INTERNED_EFFECT_NAMES, &key)?;
    let mut registry = dynamic_effects()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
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
pub(crate) fn clear_mod_effects() -> usize {
    let mut registry = dynamic_effects()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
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
        .lock()
        .unwrap_or_else(|e| e.into_inner())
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
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .by_key
        .get(name.trim())
        .copied()
}

/// The declaration a registered extension effect carries — its name, its category and its
/// periodic cadence — so a `/effect` listing or a pack rescan answers what a mod declared
/// instead of guessing. `None` for a vanilla or unregistered id.
const _: fn(i32) -> Option<(&'static str, EffectCategory, u32)> = dynamic_effect_declaration;
pub(crate) fn dynamic_effect_declaration(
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
pub(super) fn effect_registry_name(id: i32) -> Option<&'static str> {
    let dense = usize::try_from(id)
        .ok()
        .and_then(|id| id.checked_sub(1))
        .and_then(|index| vanilla_effect_rows().get(index).map(|row| row.0));
    dense.or_else(|| dynamic_effect_spec(id).map(|spec| spec.name))
}

pub(super) fn effect_registry_id(name: &str) -> Option<i32> {
    let bare = name.trim_start_matches("minecraft:");
    vanilla_effect_rows()
        .iter()
        .position(|row| row.0 == bare)
        .map(|index| index as i32 + 1)
        .or_else(|| {
            dynamic_effect_slot(name).map(|slot| first_dynamic_effect_id() + slot as i32)
        })
}

pub(super) fn effect_internal_id(registry_id: i32) -> Option<i32> {
    let name = effect_registry_name(registry_id)?;
    Some(if name == "hunger" {
        HUNGER_EFFECT
    } else {
        registry_id - 1
    })
}

/// The internal (`Eff.id`) form of a registered extension effect: the same
/// `registry id - 1` the vanilla rows use, so `/effect` and the potion path can hand
/// [`crate::name_to_effect`] an id for an effect the dense table never listed.
pub(super) fn dynamic_effect_internal_id(name: &str) -> Option<i32> {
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
pub(super) enum EffectAttribute {
    #[cfg(test)]
    MovementSpeed = 0,
    AttackSpeed = 1,
    #[cfg(test)]
    AttackDamage = 2,
    #[cfg(test)]
    MaxHealth = 3,
    #[cfg(test)]
    MaxAbsorption = 4,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct EffectAttributeModifiers {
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

pub(super) fn effect_attribute_modifiers(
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

pub(super) fn effect_attribute_modifier(
    registry_id: i32,
    amplifier: i32,
    attribute: EffectAttribute,
) -> f32 {
    effect_attribute_modifiers(registry_id, amplifier).axis(attribute)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(test)]
pub(super) enum DamageKind {
    Ordinary,
    Fire,
    Lava,
    Fall,
    Void,
    Kill,
}

#[cfg(test)]
pub(super) fn resistance_multiplier(amplifier: i32) -> f32 {
    (1.0 - 0.2 * (amplifier as f32 + 1.0)).max(0.0)
}

#[cfg(test)]
pub(super) fn incoming_damage_after_effects(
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

pub(super) fn slow_falling_gravity_multiplier(active: bool) -> f32 {
    if active {
        0.125
    } else {
        1.0
    }
}

pub(super) fn periodic_effect_interval(base_ticks: u32, amplifier: i32) -> u32 {
    // Java's int shift masks the shift count to five bits. Clamp the resulting
    // interval to one tick so high amplifiers never create a zero divisor.
    let shifted = base_ticks >> ((amplifier as u32) & 31);
    shifted.max(1)
}

pub(super) fn poison_damage(amplifier: i32) -> f32 {
    let _ = amplifier;
    1.0
}

pub(super) fn wither_damage(amplifier: i32) -> f32 {
    let _ = amplifier;
    1.0
}

pub(super) fn regeneration_heal(amplifier: i32) -> f32 {
    let _ = amplifier;
    1.0
}

#[cfg(test)]
pub(super) fn hunger_exhaustion_per_tick(amplifier: i32) -> f32 {
    0.005 * (amplifier as f32 + 1.0)
}

#[cfg(test)]
pub(super) fn saturation_tick(food: i32, saturation: f32) -> (i32, f32) {
    saturation_tick_for(food, saturation, 0)
}

/// `SaturationEffect.applyEffectTick`: `FoodData.eat(amplifier + 1, 1.0)`
/// restores `amplifier + 1` food and twice that in saturation every tick,
/// saturation capped at the resulting food level.
pub(super) fn saturation_tick_for(food: i32, saturation: f32, amplifier: i32) -> (i32, f32) {
    let food = (food + amplifier + 1).clamp(0, 20);
    (
        food,
        (saturation + 2.0 * (amplifier as f32 + 1.0)).clamp(0.0, food as f32),
    )
}

#[cfg(test)]
pub(super) fn effect_prevents_drowning(registry_ids: &[i32]) -> bool {
    registry_ids.iter().any(|id| {
        matches!(
            effect_registry_name(*id),
            Some("water_breathing" | "conduit_power")
        )
    })
}

#[cfg(test)]
pub(super) fn levitation_velocity_delta(vertical_velocity: f64, amplifier: i32) -> f64 {
    (0.05 * (amplifier as f64 + 1.0) - vertical_velocity) * 0.2
}

#[cfg(test)]
pub(super) fn instant_effect_amount(healing: bool, amplifier: i32) -> f32 {
    let base = if healing { 4i32 } else { 6i32 };
    base.wrapping_shl(amplifier as u32) as f32
}

/// `LivingEntity#isInvertedHealAndHarm` as it applies to the instant pair: a
/// target in the undead family (`#minecraft:undead` — zombies, skeletons,
/// phantoms, the wither, …) swaps Instant Health and Instant Damage.
pub(super) fn instant_effect_harmful(harm: bool, inverted_heal_and_harm: bool) -> bool {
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
pub(super) fn instant_effect_health_delta(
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
fn effect_named_present(registry_ids: &[i32], name: &str) -> bool {
    registry_ids
        .iter()
        .any(|id| effect_registry_name(*id) == Some(name))
}

/// `MobEffects.SLOW_FALLING` empties `LivingEntity`'s fall-damage arm.
pub(super) fn effect_negates_fall_damage(registry_ids: &[i32]) -> bool {
    effect_named_present(registry_ids, "slow_falling")
}

/// The `gravity` attribute slow falling contributes while active: 0.125 of
/// normal, or 1.0 without it.
pub(super) fn effect_gravity_scale(registry_ids: &[i32]) -> f32 {
    slow_falling_gravity_multiplier(effect_negates_fall_damage(registry_ids))
}

/// The `max_absorption`/`max_health` attribute total over `effects`, which
/// carries `(registry id, amplifier)` pairs: +4.0 per effect level.
fn effect_attribute_bonus(effects: &[(i32, i32)], name: &str) -> f32 {
    effects
        .iter()
        .filter(|&&(id, _)| effect_registry_name(id) == Some(name))
        .map(|&(_, amplifier)| 4.0 * (amplifier as f32 + 1.0))
        .sum()
}

/// Night vision brightens the client's view; the server side of the contract
/// is the flag itself.
pub(super) fn effect_grants_night_vision(registry_ids: &[i32]) -> bool {
    effect_named_present(registry_ids, "night_vision")
}

/// `Entity.setInvisible`/the invisible flag the client and target selection
/// consume.
pub(super) fn effect_is_invisible(registry_ids: &[i32]) -> bool {
    effect_named_present(registry_ids, "invisibility")
}

/// `SharedEntityFlags`' glowing outline flag.
pub(super) fn effect_outlines_entity(registry_ids: &[i32]) -> bool {
    effect_named_present(registry_ids, "glowing")
}

/// `MobEffects.DARKNESS` dims the fog client-side; the flag is the whole
/// server-side contract.
pub(super) fn effect_darkens_view(registry_ids: &[i32]) -> bool {
    effect_named_present(registry_ids, "darkness")
}

/// `LivingEntity.travel`'s water branch: Dolphin's Grace overrides the
/// slowdown factor to 0.96F. Returns the factor in force.
pub(super) fn effect_swim_slow_down(registry_ids: &[i32]) -> f32 {
    if effect_named_present(registry_ids, "dolphins_grace") {
        super::DOLPHINS_GRACE_SLOW_DOWN
    } else {
        1.0
    }
}

/// `Levitation.applyEffectTick` lerps vertical velocity toward
/// `0.05 * (amplifier + 1)` every tick.
pub(super) fn levitation_upward_velocity(amplifier: i32) -> f64 {
    0.05 * (amplifier as f64 + 1.0)
}

/// The inverse of [`effect_internal_id`]: the legacy `Eff.id` is the zero-based
/// registry index for every effect except Hunger, which rides the
/// `HUNGER_EFFECT` sentinel.
pub(super) fn effect_registry_id_of_internal(internal: i32) -> Option<i32> {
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
pub(super) struct EffectRuntimeSummary {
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
pub(super) fn summarize_active_effects(effects: &[(i32, i32)]) -> EffectRuntimeSummary {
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
pub(super) fn infested_on_hurt_silverfish_count(seed: u64, has_infested: bool) -> u8 {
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
pub(super) fn oozing_on_death_slime_count(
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
pub(super) fn weaving_on_death_cobweb_offsets(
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
pub(super) fn wind_charged_on_death_burst_radius(has_wind_charged: bool) -> f32 {
    if has_wind_charged {
        3.5
    } else {
        0.0
    }
}

/// `generic.luck` over the effect set: Luck adds `amplifier + 1`, Unluck
/// subtracts it. Multiple instances collapse to the strongest of each, like
/// vanilla's single-instance-per-effect map.
pub(super) fn luck_loot_bonus(effects: &[(i32, i32)]) -> f32 {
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
pub(super) fn jump_boost_velocity_bonus(effects: &[(i32, i32)]) -> f32 {
    effects
        .iter()
        .filter(|&&(id, _)| effect_registry_name(id) == Some("jump_boost"))
        .map(|&(_, amplifier)| 0.1 * (amplifier as f32 + 1.0))
        .fold(0.0, f32::max)
}

/// Per-player effect-tick state: the last broadcast shared-flags byte, the
/// hurt-window snapshot feeding `infested`, and the death latch for the
/// `oozing`/`weaving`/`wind_charged` on-death behaviours.
#[derive(Default)]
struct EffectTickState {
    flags: u8,
    last_hurt: f32,
    invulnerable: i32,
    dead: bool,
}

fn effect_runtime_states() -> &'static Mutex<HashMap<i32, EffectTickState>> {
    static STATES: OnceLock<Mutex<HashMap<i32, EffectTickState>>> = OnceLock::new();
    STATES.get_or_init(Mutex::default)
}

/// The `Entity` shared-flags byte (metadata index 0): invisibility `0x20` and
/// the glowing outline `0x40` ride the same byte the entity-action writer
/// composes from sneak `0x02`, sprint `0x08` and fall-flying `0x80`, so this
/// pass rebroadcasts the full composition rather than its two bits alone.
fn effect_shared_flags(c: &Client, summary: &EffectRuntimeSummary) -> u8 {
    let mut flags = 0u8;
    if *c.sneaking.lock().unwrap_or_else(|e| e.into_inner()) {
        flags |= 0x02;
    }
    if *c.sprinting.lock().unwrap_or_else(|e| e.into_inner()) {
        flags |= 0x08;
    }
    if summary.invisible {
        flags |= 0x20;
    }
    if summary.outlined {
        flags |= 0x40;
    }
    if *c.fall_fly.lock().unwrap_or_else(|e| e.into_inner()) {
        flags |= 0x80;
    }
    flags
}

const SILVERFISH_ETYPE: i64 = 90;
const SLIME_ETYPE: i64 = 93;

/// The Wind Charged death burst: `WindChargedMobEffect`'s
/// `Level.explode(entity, x, y + bbHeight/2, z, power, false, TRIGGER)` with
/// `AbstractWindCharge.EXPLOSION_DAMAGE_CALCULATOR`. That calculator carries
/// `shouldDamageEntity == false` and no fixed knockback multiplier, so the burst
/// pushes and never hurts — and unlike the player-thrown charge its multiplier
/// is the plain `1.0`, not `1.22`. The blast owner runs the push (as an additive
/// impulse in the explosion packet, not a velocity replacement), the
/// `TRIGGER_BLOCK` pass and the broadcast.
///
/// `radius` is the caller's power. Vanilla rolls `3.0 + nextFloat() * 2.0`; the
/// caller keeps that spread.
fn wind_charged_death_burst(dim: DimId, impact: [f64; 3], radius: f32) {
    explode_level(
        &ExplosionSpec::new(
            dim,
            impact,
            radius,
            ExplosionInteraction::Trigger,
            DamageSource::new("explosion"),
        )
        .without_entity_damage()
        .with_presentation(EXPLOSION_PRESENTATION_BREEZE_GUST),
    );
}

/// Per-call entropy for the reactive rolls: a splitmix64 sequence keyed by
/// tick and entity id, so repeated deaths and hurts never replay one outcome.
fn effect_fx_seed(eid: i32) -> u64 {
    static SEQ: AtomicU64 = AtomicU64::new(0x9e3779b97f4a7c15);
    SEQ.fetch_add(0x9e3779b97f4a7c15, Ordering::Relaxed)
        ^ TICK.load(Ordering::Relaxed).wrapping_mul(0x100000001b3)
        ^ (eid as u64).wrapping_mul(0x9e3779b185ebca87)
}

/// The `LivingEntity.die` arm of the 1.21.1 Trial Chambers effects: Oozing
/// releases medium slimes under the cramming cap, Weaving scatters cobwebs
/// into open cells, Wind Charged detonates its burst.
pub(super) fn apply_effect_death_at(
    eid: i32,
    dim: DimId,
    pos: [f64; 3],
    summary: &EffectRuntimeSummary,
) {
    let [x, y, z] = pos;
    let seed = effect_fx_seed(eid);
    if summary.has_oozing {
        let nearby = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|m| {
                m.etype == SLIME_ETYPE
                    && m.dim == dim
                    && {
                        let (mx, my, mz, ..) = *m.pos.lock().unwrap_or_else(|e| e.into_inner());
                        (mx - x).abs() < 1.0 && (my - y).abs() < 1.0 && (mz - z).abs() < 1.0
                    }
            })
            .count();
        let cramming = max_entity_cramming_limit().max(0) as usize;
        let count = oozing_on_death_slime_count(nearby, cramming, true);
        for i in 0..count {
            let jx = ((seed >> (u64::from(i) * 13)) % 40) as f64 / 40.0 - 0.5;
            let jz = ((seed >> (u64::from(i) * 13 + 7)) % 40) as f64 / 40.0 - 0.5;
            // Medium slime: size 2, `size * size` health.
            insert_live_mob(
                SLIME_ETYPE,
                dim,
                (x + jx, y, z + jz, 0.0, 0.0),
                4.0,
                Some(SlimeSize::Medium),
            );
        }
    }
    // Cobwebs only take over open cells; the air check is the conservative
    // core of vanilla's `canBeReplaced` and never overwrites another block.
    // Vanilla `WeavingMobEffect.onMobRemoved`: non-player mobs require
    // `gamerule mobGriefing true` to place cobwebs on death.
    let allow_weaving_cobwebs = GR_MOB_GRIEFING.load(Ordering::Relaxed) != 0
        || client_snapshot().iter().any(|c| c.eid == eid);
    if allow_weaving_cobwebs {
        if let Some(web) = name_to_state("cobweb") {
            for (dx, dy, dz) in weaving_on_death_cobweb_offsets(seed, summary.has_weaving) {
                let (bx, by, bz) = (
                    x.floor() as i32 + dx,
                    y.floor() as i32 + dy,
                    z.floor() as i32 + dz,
                );
                if block_at_dim(dim, bx, by, bz) == 0 {
                    set_block_dim(dim, bx, by, bz, web);
                }
            }
        }
    }
    let radius = wind_charged_on_death_burst_radius(summary.has_wind_charged);
    if radius > 0.0 {
        wind_charged_death_burst(dim, [x, y + 0.5, z], radius);
    }
}

fn apply_effect_death(c: &Client, summary: &EffectRuntimeSummary) {
    let (x, y, z, ..) = *c.pos.lock().unwrap_or_else(|e| e.into_inner());
    let dim = *c.dim.lock().unwrap_or_else(|e| e.into_inner());
    apply_effect_death_at(c.eid, dim, [x, y, z], summary);
}

/// `InfestedMobEffect` releases one or two silverfish next to the hurt entity.
fn spawn_infested_silverfish(c: &Client, count: u8) {
    if count == 0 {
        return;
    }
    let (x, y, z, ..) = *c.pos.lock().unwrap_or_else(|e| e.into_inner());
    let dim = *c.dim.lock().unwrap_or_else(|e| e.into_inner());
    let seed = effect_fx_seed(c.eid);
    for i in 0..count {
        let jx = ((seed >> (u64::from(i) * 11)) % 40) as f64 / 40.0 - 0.5;
        let jz = ((seed >> (u64::from(i) * 11 + 5)) % 40) as f64 / 40.0 - 0.5;
        insert_live_mob(
            SILVERFISH_ETYPE,
            dim,
            (x + jx, y, z + jz, 0.0, 0.0),
            8.0,
            None,
        );
    }
}

/// The per-tick consumer of [`summarize_active_effects`]: broadcasts the
/// composed shared-flags byte when the effect bits move (and keeps
/// rebroadcasting while an effect flag is up, because the entity-action writer
/// resends the same byte without them), keeps `fall_from` honest under Slow
/// Falling and Levitation, and fires the hurt/death edges for the Trial
/// Chambers carriers.
fn apply_effect_runtime(c: &Client, summary: &EffectRuntimeSummary) {
    let flags = effect_shared_flags(c, summary);
    let last_hurt = *c.last_hurt.lock().unwrap_or_else(|e| e.into_inner());
    let invulnerable = *c.invulnerable.lock().unwrap_or_else(|e| e.into_inner());
    let dead = *c.hp.lock().unwrap_or_else(|e| e.into_inner()) <= 0.0;
    let (flag_change, hurt_edge, death_edge) = {
        let mut states = effect_runtime_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tick = TICK.load(Ordering::Relaxed);
        if tick != 0 && tick.is_multiple_of(256) {
            let live: HashSet<i32> = client_snapshot().iter().map(|cl| cl.eid).collect();
            states.retain(|eid, _| live.contains(eid));
        }
        let state = states.entry(c.eid).or_insert(EffectTickState {
            flags,
            last_hurt,
            invulnerable,
            dead,
        });
        let edges = (
            state.flags != flags,
            last_hurt != state.last_hurt || invulnerable > state.invulnerable,
            dead && !state.dead,
        );
        state.flags = flags;
        state.last_hurt = last_hurt;
        state.invulnerable = invulnerable;
        state.dead = dead;
        edges
    };
    // The recorded Absorption amplifiers ride the same live-client set as the
    // per-tick state above, so a departed player leaves no entry behind. Taken
    // as its own step: no two global locks are ever held at once here.
    let tick = TICK.load(Ordering::Relaxed);
    if tick != 0 && tick.is_multiple_of(256) {
        let live: HashSet<i32> = client_snapshot().iter().map(|cl| cl.eid).collect();
        absorption_levels()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|eid, _| live.contains(eid));
    }
    if flag_change || flags & 0x60 != 0 {
        broadcast_seen(c.eid, move |_c| {
            (0x58, live_mob_metadata(c.eid, 0, 0, flags))
        });
    }
    // Slow Falling and Levitation stop fall-distance accumulation while they
    // carry: tracking the live height keeps `fall_from` at the point a landing
    // after expiry is measured from.
    if summary.negates_fall_damage || summary.levitation_velocity != 0.0 {
        let (_, y, ..) = *c.pos.lock().unwrap_or_else(|e| e.into_inner());
        *c.fall_from.lock().unwrap_or_else(|e| e.into_inner()) = y;
    }
    if hurt_edge {
        let count = infested_on_hurt_silverfish_count(
            effect_fx_seed(c.eid),
            summary.has_infested,
        );
        spawn_infested_silverfish(c, count);
    }
    if death_edge {
        apply_effect_death(c, summary);
    }
}

/// How many clients one process records an Absorption amplifier for. A departed
/// player's row is swept with the live-client prune, and this ceiling keeps a
/// churning id space from growing the table without limit.
const MAX_ABSORPTION_LEVELS: usize = 4096;

/// The Absorption amplifier each client was last seen carrying. The pool has
/// exactly one grant site in vanilla — `AbsorptionMobEffect#onEffectStarted`,
/// which `LivingEntity#addEffect` runs for a fresh instance and for an
/// upgraded one — and the store here is a bare `Vec<Eff>` with no grant flag of
/// its own, so the last amplifier seen is what turns "the set carries Absorption
/// II" into "Absorption II just started".
fn absorption_levels() -> &'static Mutex<HashMap<i32, i32>> {
    static LEVELS: OnceLock<Mutex<HashMap<i32, i32>>> = OnceLock::new();
    LEVELS.get_or_init(Mutex::default)
}

/// Record `level` as the Absorption amplifier `c` now carries and answer the
/// `onEffectStarted` grant that transition pays out.
///
/// A new or re-levelled instance hands out `4.0 * (amplifier + 1)`; one that was
/// already there hands out nothing, which is what keeps a spent pool from being
/// poured back; and a client that lost the effect answers nothing and forgets
/// its level, so the next instance reads as a fresh start rather than a
/// continuation.
fn absorption_start_grant(c: &Client, level: Option<i32>) -> f32 {
    let mut levels = absorption_levels()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    match level {
        Some(amplifier) => {
            let previous = levels.insert(c.eid, amplifier);
            while levels.len() > MAX_ABSORPTION_LEVELS {
                // Over the ceiling: drop arbitrary rows instead of growing. An
                // evicted client reads as a fresh start next tick, which is the
                // one extra grant a reapplication hands out anyway.
                let Some(evicted) = levels.keys().copied().find(|eid| *eid != c.eid) else {
                    break;
                };
                levels.remove(&evicted);
            }
            if previous == Some(amplifier) {
                0.0
            } else {
                4.0 * (amplifier as f32 + 1.0)
            }
        }
        None => {
            levels.remove(&c.eid);
            0.0
        }
    }
}

/// Republish the `generic.max_health`/`generic.max_absorption` attribute
/// bonuses the active set carries. Health Boost feeds `max_hp_of` (food
/// healing, respawn, attribute reads); when the bonus drops below current
/// health vanilla clamps `getHealth` to the new maximum.
///
/// Absorption's pool is granted exactly once per instance, by
/// `AbsorptionMobEffect#onEffectStarted`:
/// `setAbsorptionAmount(Math.max(getAbsorptionAmount(), 4.0F * (amplifier + 1)))`.
/// A tick never tops it back up — a spent pool is what makes
/// `#applyEffectTick` answer false and removes the effect — so only an instance
/// that started this tick may raise it, through the grant the caller passes as
/// `started_absorption`. When the last Absorption modifier goes away,
/// `LivingEntity#onAttributeUpdated` clamps the pool to the new
/// `generic.max_absorption`, which is `0.0` without another source.
fn sync_effect_attribute_bonuses(c: &Client, ef: &[Eff], started_absorption: f32) {
    let pairs: Vec<(i32, i32)> = ef
        .iter()
        .filter_map(|e| effect_registry_id_of_internal(e.id).map(|id| (id, e.amp)))
        .collect();
    let health = effect_attribute_bonus(&pairs, "health_boost");
    let previous = set_effect_max_health_bonus(&c.name, health);
    let mut changed = false;
    // Only a shrinking bonus can push current health over the new maximum.
    if health < previous {
        let mh = max_hp_of(&c.name);
        let mut h = c.hp.lock().unwrap_or_else(|e| e.into_inner());
        if *h > mh {
            *h = mh;
            changed = true;
        }
    }
    let absorption = effect_attribute_bonus(&pairs, "absorption");
    {
        let mut a = c.absorb.lock().unwrap_or_else(|e| e.into_inner());
        let next = if absorption <= 0.0 {
            0.0
        } else {
            (*a).max(started_absorption)
        };
        if next != *a {
            *a = next;
            changed = true;
        }
    }
    if changed {
        let hp = *c.hp.lock().unwrap_or_else(|e| e.into_inner());
        if let Ok(mut w) = c.sock.lock() {
            let _ = send_packet(&mut w, 0x5d, health_pkt_c(hp, c));
        }
    }
}

// ---------- advancement triggers the effect tick owns ----------
//
// The vanilla owners are `LivingEntity.onEffectUpdated`/`removeEffect`
// (`EffectsChangedTrigger`), `LevitationMobEffect#applyEffectTick`
// (`CriteriaTriggers.LEVITATION`), `ServerPlayer.tick`'s slow position check
// (`CriteriaTriggers.LOCATION`) and `ServerPlayer.startSleepInBed`
// (`SLEPT_IN_BED`). This module already reads the authoritative per-tick effect
// set, so it is the Megu owner for the first three; the bed state itself is
// written by `play_protocol`'s bed gate, so the sleep transition is observed
// here from that state rather than re-derived.

/// `ServerPlayer.tick` runs its location check on a slow cadence
/// (`tickCount % 20`), not every tick — the same cadence keeps the trigger free
/// here.
const ADV_LOCATION_PERIOD_TICKS: u64 = 20;

/// Ceiling on the per-player edge table: one row per player, created only for a
/// player the effect tick saw, so the cap is a guard rather than a working size.
const MAX_ADV_EFFECT_EDGES: usize = 1024;

/// Per-player advancement edge state: the effect set the last `effects_changed`
/// event reported, whether the player already counted as sleeping, and the tick
/// of the last rate-limited `location` event.
#[derive(Default)]
struct AdvEffectEdge {
    /// `minecraft:mob_effect` registry ids active at the last report, in tick
    /// order, so a grant/expiry/upgrade is one comparison.
    effects: Vec<i32>,
    sleeping: bool,
    location_tick: u64,
}

fn adv_effect_edges() -> &'static Mutex<HashMap<i32, AdvEffectEdge>> {
    static EDGES: OnceLock<Mutex<HashMap<i32, AdvEffectEdge>>> = OnceLock::new();
    EDGES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// `minecraft:levitation` registry id, resolved once from the loaded effect
/// registry (`none` in a checkout that loaded no registry at all).
fn levitation_registry_id() -> Option<i32> {
    static ID: OnceLock<Option<i32>> = OnceLock::new();
    *ID.get_or_init(|| effect_registry_id("levitation"))
}

/// The effect-set string the active effects hash to, in registry order, so two
/// grants of the same set are one unchanged edge.
fn adv_effect_set(ef: &[Eff]) -> Vec<i32> {
    let mut ids: Vec<i32> = ef
        .iter()
        .filter(|effect| effect.left != 0)
        .filter_map(|effect| effect_registry_id_of_internal(effect.id))
        .collect();
    ids.sort_unstable();
    ids
}

/// Fire the advancement triggers this tick owns from the state it already reads.
fn note_adv_effect_events(c: &Client) {
    let active = {
        let ef = c.effs.lock().unwrap_or_else(|e| e.into_inner());
        adv_effect_set(&ef)
    };
    let sleeping = c
        .sleeping
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some();
    let (effects_changed, started_sleeping, location_due) = {
        let mut edges = adv_effect_edges()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if edges.len() >= MAX_ADV_EFFECT_EDGES && !edges.contains_key(&c.eid) {
            // Bounded table: a dropped row re-derives its edge on the next tick,
            // and a re-derived edge can only re-report the set already active.
            edges.clear();
        }
        let edge = edges.entry(c.eid).or_default();
        let effects_changed = edge.effects != active;
        if effects_changed {
            edge.effects = active.clone();
        }
        let started_sleeping = sleeping && !edge.sleeping;
        edge.sleeping = sleeping;
        edge.location_tick = edge.location_tick.wrapping_add(1);
        let location_due = edge.location_tick.is_multiple_of(ADV_LOCATION_PERIOD_TICKS);
        (effects_changed, started_sleeping, location_due)
    };
    if effects_changed {
        adv_event(&c.name, "effects_changed", None);
    }
    if levitation_registry_id().is_some_and(|id| active.contains(&id)) {
        adv_event(&c.name, "levitation", None);
    }
    if started_sleeping {
        adv_event(&c.name, "slept_in_bed", None);
        stat_increment_custom(c, "minecraft:sleep_in_bed", 1);
    }
    if location_due {
        adv_event(&c.name, "location", None);
    }
}

pub(super) fn tick_effects(c: &Client) {
    let __t = crate::tickprof::enabled().then(std::time::Instant::now);
    adv_event(&c.name, "tick", None);
    note_adv_effect_events(c);
    if let Some(t) = __t {
        crate::tickprof::add("fx/adv_call", t.elapsed());
    }
    let mut ef = c.effs.lock().unwrap_or_else(|e| e.into_inner());
    if ef.is_empty() {
        drop(ef);
        // `/effect clear` and respawn empty the set out-of-band; the bonus
        // tables still need the all-clear pass.
        absorption_start_grant(c, None);
        sync_effect_attribute_bonuses(c, &[], 0.0);
        apply_effect_runtime(c, &summarize_active_effects(&[]));
        return;
    }
    // `LivingEntity#addEffect` runs `onEffectStarted` as it adds or upgrades the
    // instance, before any tick of it, so a started instance fills the pool
    // here — ahead of the loop that retires a pool nobody filled.
    let mut started_absorption = absorption_start_grant(
        c,
        ef.iter().find(|e| e.id == 21).map(|e| e.amp),
    );
    if started_absorption > 0.0 {
        let mut a = c.absorb.lock().unwrap_or_else(|e| e.into_inner());
        *a = (*a).max(started_absorption);
    }
    let mut dirty2 = false;
    let mut expired: Vec<i32> = Vec::new();
    let mut grant_totem = false;
    // `BadOmenMobEffect`/`RaidOmenMobEffect` hand work to the raid domain, but
    // the effect lock is held for the whole loop — the grant and the raid
    // trigger run once it is released, below.
    let mut raid_omen_grants: Vec<i32> = Vec::new();
    let mut raid_omen_expiries: Vec<i32> = Vec::new();
    let mut pending_damage: Vec<(f32, &'static str)> = Vec::new();
    let bad_omen_internal = live_effect_id("bad_omen");
    let raid_omen_internal = live_effect_id("raid_omen");
    // `LivingEntity#tickEffects` has no gamemode gate: a creative player's
    // effects still tick, still expire and still pay out. The one thing a
    // creative player cannot take is damage (`Player#isInvulnerableTo`), so
    // only the harmful arms below stand down.
    let damage_blocked = *c.gm.lock().unwrap_or_else(|e| e.into_inner()) == 1;
    for e in ef.iter_mut() {
        // `MobEffectInstance#tick` samples `shouldApplyEffectTickThisTick`
        // with the *remaining* duration and only then calls
        // `tickDownDuration`, so a 25-tick poison first bites on the tick that
        // starts at 25. Reading the post-decrement value instead fires every
        // periodic effect one tick early and loses the final tick.
        let duration = e.left;
        if e.left != i32::MAX {
            e.left -= 1;
        }
        let mut h = c.hp.lock().unwrap_or_else(|e| e.into_inner());
        match e.id {
            // Instant Health (5) and Instant Damage (6). Vanilla
            // `InstantenousMobEffect` applies on grant and stores no instance,
            // so a stored one (mod- or save-supplied) acts exactly once on
            // its first tick: `HealOrHarmMobEffect#applyEffectTick` heals
            // `4 << amplifier` or hurts `6 << amplifier`, and an undead
            // target swaps the pair. Players are never undead, so the local
            // view is the non-inverted half; the mob grant paths own theirs.
            // Death protection stays with `totem_check` (the effect guard is
            // held here), which is where the instant grant paths already call
            // it.
            5 | 6 => {
                let delta = instant_effect_health_delta(e.id == 6, e.amp, false, 1.0);
                // A creative player's instant damage lands on the invulnerability
                // wall, so only the healing half can move health.
                if delta > 0.0 {
                    let mh = max_hp_of(&c.name);
                    let next = (*h + delta).clamp(0.0, mh);
                    dirty2 |= next != *h;
                    *h = next;
                } else if delta < 0.0 && !damage_blocked {
                    pending_damage.push((-delta, "magic"));
                }
                e.left = 0;
            }
            9 => {
                let iv = server_ticks(periodic_effect_interval(50, e.amp) as u64) as i32;
                if duration % iv == 0 {
                    let mh = max_hp_of(&c.name);
                    let healed = (*h + regeneration_heal(e.amp)).min(mh);
                    dirty2 |= healed != *h;
                    *h = healed;
                }
            }
            18 => {
                let iv = server_ticks(periodic_effect_interval(25, e.amp) as u64) as i32;
                if duration % iv == 0 && *h > 1.0 && !damage_blocked {
                    pending_damage.push((poison_damage(e.amp), "magic"));
                }
            }
            19 => {
                let iv = server_ticks(periodic_effect_interval(40, e.amp) as u64) as i32;
                if duration % iv == 0 && !damage_blocked {
                    pending_damage.push((wither_damage(e.amp), "wither"));
                }
                // A creative player is not knocked down by wither damage, so the
                // death-protection arm below cannot fire for one either. The
                // effect guard is held here; do not re-lock it through totem_check.
                if !damage_blocked && *h <= 0.0 {
                    let mut inv2 = c.inv.lock().unwrap_or_else(|e| e.into_inner());
                    let hk = 36i16 + (*c.held.lock().unwrap_or_else(|e| e.into_inner()));
                    let mut saved = false;
                    let mut saved_k = -1i16;
                    let mut saved_now = (0i64, 0u8, Vec::new());
                    for k in [45i16, hk] {
                        let Some(st) = inv2.get(&k).cloned().filter(|v| v.0 == 1163) else {
                            continue;
                        };
                        if st.1 <= 1 {
                            inv2.remove(&k);
                        } else {
                            inv2.insert(k, (st.0, st.1 - 1, st.2));
                        }
                        saved = true;
                        saved_k = k;
                        saved_now = inv2.get(&k).cloned().unwrap_or((0, 0, Vec::new()));
                        break;
                    }
                    drop(inv2);
                    if saved {
                        *h = 1.0;
                        grant_totem = true;
                        resync_slot(c, 0, saved_k, &saved_now);
                        let mut st_pkt = Vec::new();
                        st_pkt.extend_from_slice(&c.eid.to_be_bytes());
                        st_pkt.push(35);
                        let _ = send_packet(&mut c.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x1f, st_pkt.clone());
                        broadcast_seen(c.eid, |_c| (0x1f, st_pkt.clone()));
                        let (px, py, pz, ..) = {
                            let p = c.pos.lock().unwrap_or_else(|e| e.into_inner());
                            *p
                        };
                        let snd =
                            sound_pkt_named_src("item.totem.use", SOUND_SOURCE_PLAYERS, px, py, pz);
                        broadcast_seen(c.eid, |_c| (0x68, snd.clone()));
                    }
                }
            }
            // Absorption (21). `AbsorptionMobEffect#applyEffectTick` answers
            // `getAbsorptionAmount() > 0.0F || level().isClientSide`; a false
            // return makes `MobEffectInstance#tick` call `removeEffect`, so a
            // spent pool ends the effect on the server instead of refilling
            // it. The grant itself already happened in `onEffectStarted`.
            21 => {
                if *c.absorb.lock().unwrap_or_else(|e| e.into_inner()) <= 0.0 {
                    e.left = 0;
                }
            }
            // Hunger exhaustion is applied by the existing player-food path.
            // Saturation is a per-tick effect and restores food before adding
            // two saturation points, capped at the resulting food level.
            22 => {
                drop(h);
                let mut f = c.food.lock().unwrap_or_else(|e| e.into_inner());
                let mut sat = c.sat.lock().unwrap_or_else(|e| e.into_inner());
                let (next_food, next_sat) = saturation_tick_for(*f, *sat, e.amp);
                dirty2 |= next_food != *f || next_sat != *sat;
                *f = next_food;
                *sat = next_sat;
                drop(sat);
                drop(f);
                h = c.hp.lock().unwrap_or_else(|e| e.into_inner());
            }
            12 | 28 => {
                // Water Breathing and Conduit Power prevent the ordinary air
                // supply from reaching the drowning threshold.
                drop(h);
                *c.air.lock().unwrap_or_else(|e| e.into_inner()) = server_ticks(AIR_SUPPLY_GT) as i32;
                h = c.hp.lock().unwrap_or_else(|e| e.into_inner());
            }
            // `BadOmenMobEffect.isDurationEffectTick` answers true, so the
            // village-entry check runs on every tick the instance lives; a
            // true answer makes `applyEffectTick` return false, which removes
            // the Bad Omen after `RaidOmenMobEffect` has been granted.
            id if Some(id) == bad_omen_internal => {
                if bad_omen_village_entry(c) {
                    e.left = 0;
                    raid_omen_grants.push(e.amp);
                }
            }
            // `RaidOmenMobEffect.isDurationEffectTick` answers
            // `duration == 1`: the raid trigger rides the instance's last
            // tick, 600 ticks (30 s) after Bad Omen converted.
            id if Some(id) == raid_omen_internal && duration == 1 => {
                raid_omen_expiries.push(e.amp);
            }
            _ => {}
        }
        drop(h);
        if e.left <= 0 {
            expired.push(e.id);
        }
        // Death protection removes the entire old set; later entries must not execute.
        if grant_totem {
            break;
        }
    }
    if dirty2 {
        if let Ok(mut w) = c.sock.lock() {
            let _ = send_packet(&mut w, 0x5d, health_pkt_c(*c.hp.lock().unwrap_or_else(|e| e.into_inner()), c));
        }
    }
    for id in &expired {
        ef.retain(|e| e.id != *id);
        let pk = remove_effect_pkt(c.eid, *id);
        if let Ok(mut w) = c.sock.lock() {
            let _ = send_packet(&mut w, 0x43, pk.clone());
        }
        broadcast_seen(c.eid, |_c| (0x43, pk.clone()));
    }
    if !pending_damage.is_empty() {
        drop(ef);
        for (raw, damage_type) in pending_damage {
            let source = crate::DamageSource::new(damage_type);
            let _ = crate::player_hurt_apply(c, raw, &source, None);
        }
        ef = c.effs.lock().unwrap_or_else(|e| e.into_inner());
    }
    // Expired effects belong to the old set, not to the death-protection grant.
    if grant_totem {
        grant_totem_effects(c, &mut ef);
    }
    // An instance that appeared or changed level inside this tick — the death
    // protection grant replacing Absorption I with Absorption II — is a fresh
    // `onEffectStarted`, and one that left takes its recorded level with it.
    started_absorption = started_absorption.max(absorption_start_grant(
        c,
        ef.iter().find(|e| e.id == 21).map(|e| e.amp),
    ));
    sync_effect_attribute_bonuses(c, &ef, started_absorption);
    let summary = summarize_active_effects(
        &ef.iter()
            .filter_map(|e| effect_registry_id_of_internal(e.id).map(|id| (id, e.amp)))
            .collect::<Vec<_>>(),
    );
    drop(ef);
    // The deferred raid-omen work: Bad Omen's conversion grants Raid Omen
    // for the vanilla 600 ticks, and Raid Omen's last tick runs
    // `Raids.createOrExtendRaid` at the stored village position.
    for amp in raid_omen_grants {
        if let Some(raid_omen) = raid_omen_internal {
            live_grant_effect(
                c,
                raid_omen,
                amp,
                server_ticks(u64::from(RAID_OMEN_TICKS)) as i32,
            );
        }
    }
    for amp in raid_omen_expiries {
        raid_omen_expire_tick(c, amp);
    }
    apply_effect_runtime(c, &summary);
}

#[cfg(test)]
/// The named-effect readings the fixtures assert on: fire resistance as a
/// damage-arm switch, the `max_absorption`/`max_health` totals and Hero of the
/// Village's trade discount. Test-only: production reads the same registry
/// names through the flags it applies.
#[cfg(test)]
mod effect_test_support {
    use super::*;

    /// `MobEffects.FIRE_RESISTANCE` empties the fire and lava damage arms.
    pub(super) fn effect_negates_fire_damage(registry_ids: &[i32]) -> bool {
        effect_named_present(registry_ids, "fire_resistance")
    }

    /// The `max_absorption` attribute total over `effects`: +4.0 per level.
    pub(super) fn effect_bonus_absorption(effects: &[(i32, i32)]) -> f32 {
        effect_attribute_bonus(effects, "absorption")
    }

    /// The `max_health` attribute total over `effects`: +4.0 per level.
    pub(super) fn effect_bonus_max_health(effects: &[(i32, i32)]) -> f32 {
        effect_attribute_bonus(effects, "health_boost")
    }

    /// `Villager.updateSpecialPrices`: Hero of the Village discounts the base
    /// cost by `0.3 + 0.0625 * (level - 1)`, `level` being the 1-based effect
    /// level (amplifier + 1).
    pub(super) fn hero_trade_discount(level: i32) -> f32 {
        0.3 + 0.0625 * (level - 1).max(0) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::effect_test_support::{effect_bonus_absorption, effect_bonus_max_health, effect_negates_fire_damage,
        hero_trade_discount};
    use super::*;
    use crate::Eff;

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
    fn p5b_parity_poison_stops_at_one_hp_and_wither_is_lethal_live() {
        let (client, _receiver) = crate::effect_tests::client_pair();
        *client.hp.lock().unwrap_or_else(|e| e.into_inner()) = 1.0;
        client.effs.lock().unwrap_or_else(|e| e.into_inner()).push(Eff {
            id: 18,
            amp: 0,
            left: 26,
        });
        tick_effects(&client);
        assert_eq!(*client.hp.lock().unwrap_or_else(|e| e.into_inner()), 1.0);

        client.effs.lock().unwrap_or_else(|e| e.into_inner()).clear();
        *client.hp.lock().unwrap_or_else(|e| e.into_inner()) = 1.0;
        // `MobEffectInstance#tick` samples the wither's 40-tick period with the
        // remaining duration *before* the decrement, so the damage tick is the
        // one that starts at 40.
        client.effs.lock().unwrap_or_else(|e| e.into_inner()).push(Eff {
            id: 19,
            amp: 0,
            left: 40,
        });
        tick_effects(&client);
        assert_eq!(*client.hp.lock().unwrap_or_else(|e| e.into_inner()), 0.0);
    }

    #[test]
    fn v1211_poison_and_wither_respect_absorption_and_resistance() {
        let _guard = crate::world_guard();
        let prev_diff = crate::DIFFICULTY.swap(2, std::sync::atomic::Ordering::Relaxed);
        struct DiffRestore(u8);
        impl std::ops::Drop for DiffRestore {
            fn drop(&mut self) {
                crate::DIFFICULTY.store(self.0, std::sync::atomic::Ordering::Relaxed);
            }
        }
        let _diff_guard = DiffRestore(prev_diff);
        let (client, _receiver) = crate::effect_tests::client_pair();
        // Poison drains Absorption before real health.
        *client.hp.lock().unwrap_or_else(|e| e.into_inner()) = 20.0;
        live_grant_effect(&client, 21, 0, 100);
        tick_effects(&client);
        assert_eq!(
            *client.absorb.lock().unwrap_or_else(|e| e.into_inner()),
            4.0
        );
        client
            .effs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Eff {
                id: 18,
                amp: 0,
                left: 25,
            });
        tick_effects(&client);
        assert_eq!(*client.hp.lock().unwrap_or_else(|e| e.into_inner()), 20.0);
        assert_eq!(
            *client.absorb.lock().unwrap_or_else(|e| e.into_inner()),
            3.0
        );

        // Wither is reduced 20% by Resistance I (id 10, amp 0).
        *client.hp.lock().unwrap_or_else(|e| e.into_inner()) = 20.0;
        *client.absorb.lock().unwrap_or_else(|e| e.into_inner()) = 0.0;
        *client.effs.lock().unwrap_or_else(|e| e.into_inner()) = vec![
            Eff {
                id: 19,
                amp: 0,
                left: 40,
            },
            Eff {
                id: 10,
                amp: 0,
                left: 40,
            },
        ];
        tick_effects(&client);
        let hp_after = *client.hp.lock().unwrap_or_else(|e| e.into_inner());
        assert!(
            (hp_after - 19.2).abs() < 1e-5,
            "Resistance I must reduce 1.0 Wither damage to 0.8 (got hp={hp_after})"
        );
    }

    #[test]
    fn v1211_stored_instant_damage_respects_resistance_epf_and_absorption() {
        let (client, _receiver) = crate::effect_tests::client_pair();
        *client.hp.lock().unwrap_or_else(|e| e.into_inner()) = 20.0;
        *client.absorb.lock().unwrap_or_else(|e| e.into_inner()) = 2.0;
        // Protection IV on chestplate (slot 6, enchant id 27 -> EPF 4 -> 16% off).
        let mut chest_comps = Vec::new();
        comp_set(
            &mut chest_comps,
            COMP_ENCHANTMENTS,
            enchantments_data(&[(27, 4)], true),
        );
        client
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(6, (1, 1, chest_comps));
        // Stored Instant Damage I (id 6, amp 0 -> raw 6.0) + Resistance I (id 10, amp 0 -> 20% off).
        *client.effs.lock().unwrap_or_else(|e| e.into_inner()) = vec![
            Eff {
                id: 6,
                amp: 0,
                left: 1,
            },
            Eff {
                id: 10,
                amp: 0,
                left: 40,
            },
        ];
        tick_effects(&client);
        // 6.0 * 0.8 (Resistance I) * 0.84 (Protection IV) = 4.032; Absorption absorbs 2.0 -> 2.032 HP loss.
        let want_hp = 20.0 - (6.0 * 0.8 * 0.84 - 2.0) as f32;
        let hp_after = *client.hp.lock().unwrap_or_else(|e| e.into_inner());
        let absorb_after = *client.absorb.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(absorb_after, 0.0, "Absorption pool must drain before HP");
        assert!(
            (hp_after - want_hp).abs() < 1e-4,
            "stored Instant Damage must apply Resistance, EPF, and Absorption (got {hp_after}, want {want_hp})"
        );
        assert!(
            !client
                .effs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|e| e.id == 6),
            "stored Instant Damage must expire after its first tick"
        );
    }

    #[test]
    fn v1211_poison_drops_fractional_health_below_one_non_lethally() {
        let (client, _receiver) = crate::effect_tests::client_pair();
        *client.hp.lock().unwrap_or_else(|e| e.into_inner()) = 1.5;
        *client.effs.lock().unwrap_or_else(|e| e.into_inner()) = vec![Eff {
            id: 18,
            amp: 0,
            left: 25,
        }];
        tick_effects(&client);
        let hp_after = *client.hp.lock().unwrap_or_else(|e| e.into_inner());
        assert!(
            (hp_after - 0.5).abs() < 1e-5,
            "Vanilla PoisonMobEffect drops 1.5 HP to 0.5 HP (got {hp_after})"
        );

        // Next poison tick sees hp <= 1.0 and deals no further damage.
        *client.effs.lock().unwrap_or_else(|e| e.into_inner()) = vec![Eff {
            id: 18,
            amp: 0,
            left: 25,
        }];
        tick_effects(&client);
        assert!(
            (*client.hp.lock().unwrap_or_else(|e| e.into_inner()) - 0.5).abs() < 1e-5,
            "Poison must not damage once HP is <= 1.0"
        );
    }

    #[test]
    fn v1211_tick_effects_sample_the_periodic_tick_before_the_decrement() {
        // MobEffectInstance#tick: `shouldApplyEffectTickThisTick(duration, amp)`
        // runs with the *remaining* duration and `tickDownDuration` follows, so
        // a 25-tick poison first bites on the tick that starts at 25 and a
        // 1-tick wither never bites at all.
        let (client, _receiver) = crate::effect_tests::client_pair();
        *client.hp.lock().unwrap_or_else(|e| e.into_inner()) = 10.0;
        *client.effs.lock().unwrap_or_else(|e| e.into_inner()) =
            vec![Eff { id: 18, amp: 0, left: 25 }];
        tick_effects(&client);
        assert_eq!(
            *client.hp.lock().unwrap_or_else(|e| e.into_inner()),
            9.0,
            "the 25th remaining tick is the first poison tick"
        );

        *client.hp.lock().unwrap_or_else(|e| e.into_inner()) = 10.0;
        *client.effs.lock().unwrap_or_else(|e| e.into_inner()) =
            vec![Eff { id: 18, amp: 0, left: 26 }];
        tick_effects(&client);
        assert_eq!(
            *client.hp.lock().unwrap_or_else(|e| e.into_inner()),
            10.0,
            "one tick early is not a poison tick"
        );
        assert_eq!(
            client.effs.lock().unwrap_or_else(|e| e.into_inner())[0].left,
            25,
            "the instance only counts down"
        );

        *client.hp.lock().unwrap_or_else(|e| e.into_inner()) = 10.0;
        *client.effs.lock().unwrap_or_else(|e| e.into_inner()) =
            vec![Eff { id: 19, amp: 0, left: 1 }];
        tick_effects(&client);
        assert_eq!(
            *client.hp.lock().unwrap_or_else(|e| e.into_inner()),
            10.0,
            "a one-tick wither expires without dealing damage"
        );
        assert!(client.effs.lock().unwrap_or_else(|e| e.into_inner()).is_empty());
    }

    #[test]
    fn v1211_instant_effects_apply_heal_harm_and_the_undead_inversion() {
        // `HealOrHarmMobEffect#applyEffectTick`: Instant Health heals
        // `4 << amplifier`, Instant Damage hurts `6 << amplifier`, and the pair
        // swaps on a target whose `isInvertedHealAndHarm` is true (undead).
        assert!(!instant_effect_harmful(false, false));
        assert!(instant_effect_harmful(true, false));
        assert!(instant_effect_harmful(false, true), "undead invert instant health");
        assert!(!instant_effect_harmful(true, true), "undead invert instant damage");
        assert_eq!(instant_effect_health_delta(false, 0, false, 1.0), 4.0);
        assert_eq!(instant_effect_health_delta(false, 1, false, 1.0), 8.0);
        assert_eq!(instant_effect_health_delta(true, 0, false, 1.0), -6.0);
        assert_eq!(instant_effect_health_delta(true, 1, false, 1.0), -12.0);
        assert_eq!(instant_effect_health_delta(false, 0, true, 1.0), -6.0);
        assert_eq!(instant_effect_health_delta(true, 0, true, 1.0), 4.0);
        // Splash and cloud distance scales multiply the amount.
        assert_eq!(instant_effect_health_delta(false, 0, false, 0.25), 1.0);
        assert_eq!(instant_effect_health_delta(true, 1, false, 0.5), -6.0);

        // A stored instant instance acts once on its first tick and is dropped:
        // vanilla never keeps one, so this is the only observable path here.
        let (client, _receiver) = crate::effect_tests::client_pair();
        *client.hp.lock().unwrap_or_else(|e| e.into_inner()) = 10.0;
        *client.effs.lock().unwrap_or_else(|e| e.into_inner()) =
            vec![Eff { id: 5, amp: 1, left: 600 }];
        tick_effects(&client);
        assert_eq!(
            *client.hp.lock().unwrap_or_else(|e| e.into_inner()),
            18.0,
            "instant health II heals 8 and expires"
        );
        assert!(client.effs.lock().unwrap_or_else(|e| e.into_inner()).is_empty());

        *client.hp.lock().unwrap_or_else(|e| e.into_inner()) = 20.0;
        *client.effs.lock().unwrap_or_else(|e| e.into_inner()) =
            vec![Eff { id: 5, amp: 3, left: 600 }];
        tick_effects(&client);
        assert_eq!(
            *client.hp.lock().unwrap_or_else(|e| e.into_inner()),
            20.0,
            "instant health never heals past the max health"
        );

        *client.effs.lock().unwrap_or_else(|e| e.into_inner()) =
            vec![Eff { id: 6, amp: 0, left: 600 }];
        tick_effects(&client);
        assert_eq!(
            *client.hp.lock().unwrap_or_else(|e| e.into_inner()),
            14.0,
            "instant damage deals 6 and expires"
        );
        assert!(client.effs.lock().unwrap_or_else(|e| e.into_inner()).is_empty());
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
    fn p5b_parity_tick_effects_apply_amplified_saturation_live() {
        let (client, _receiver) = crate::effect_tests::client_pair();
        *client.food.lock().unwrap_or_else(|e| e.into_inner()) = 10;
        *client.sat.lock().unwrap_or_else(|e| e.into_inner()) = 0.0;
        client.effs.lock().unwrap_or_else(|e| e.into_inner()).push(Eff {
            id: 22,
            amp: 1,
            left: 20,
        });
        tick_effects(&client);
        assert_eq!(*client.food.lock().unwrap_or_else(|e| e.into_inner()), 12);
        assert_eq!(*client.sat.lock().unwrap_or_else(|e| e.into_inner()), 4.0);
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

    #[test]
    fn v1211_tick_effects_composes_invisible_glowing_flag_byte_live() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let (client, _receiver) = crate::effect_tests::client_pair();
        effect_runtime_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        *client.sneaking.lock().unwrap_or_else(|e| e.into_inner()) = true;
        let summary = summarize_active_effects(&[(14, 0), (24, 0)]);
        assert_eq!(effect_shared_flags(&client, &summary), 0x02 | 0x20 | 0x40);
        *client.sprinting.lock().unwrap_or_else(|e| e.into_inner()) = true;
        *client.fall_fly.lock().unwrap_or_else(|e| e.into_inner()) = true;
        assert_eq!(effect_shared_flags(&client, &summary), 0x02 | 0x08 | 0x20 | 0x40 | 0x80);
        assert_eq!(effect_shared_flags(&client, &summarize_active_effects(&[])), 0x0a | 0x80);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn v1211_tick_effects_death_edge_runs_oozing_and_weaving_live() {
                // Writes the shared live world; the guard keeps concurrent tests out.
        let _guard = crate::world_guard();
let (client, _receiver) = crate::effect_tests::client_pair();
        effect_runtime_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) =
            (47_000.5, 200.0, 47_000.5, 0.0, 0.0, false);
        // First tick alive latches `dead=false`; the second observes the edge.
        client
            .effs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Eff { id: 37, amp: 0, left: 600 });
        client
            .effs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Eff { id: 36, amp: 0, left: 600 });
        tick_effects(&client);
        *client.hp.lock().unwrap_or_else(|e| e.into_inner()) = 0.0;
        tick_effects(&client);

        let spawned: Vec<i32> = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|m| m.etype == SLIME_ETYPE && {
                let (mx, my, mz, ..) = *m.pos.lock().unwrap_or_else(|e| e.into_inner());
                (mx - 47_000.5).abs() < 2.0 && (my - 200.0).abs() < 2.0 && (mz - 47_000.5).abs() < 2.0
            })
            .map(|m| m.eid)
            .collect();
        assert!(
            (1..=2).contains(&spawned.len()),
            "oozing releases up to two medium slimes, got {spawned:?}"
        );
        for eid in &spawned {
            let states = live_mob_states().lock().unwrap_or_else(|e| e.into_inner());
            let state = states.get(eid).expect("slime state");
            assert!(
                matches!(
                    state.behavior,
                    Some(MobBehaviorState::Slime { behavior, .. })
                        if behavior.size == SlimeSize::Medium
                ),
                "oozing releases medium slimes"
            );
        }
        for eid in spawned {
            remove_live_mob(eid);
        }

        let web = name_to_state("cobweb").unwrap();
        let (bx, by, bz) = (47_000, 200, 47_000);
        let mut placed = Vec::new();
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    if block_at_dim(DimId::Overworld, bx + dx, by + dy, bz + dz) == web {
                        placed.push((bx + dx, by + dy, bz + dz));
                    }
                }
            }
        }
        assert!(
            (2..=3).contains(&placed.len()),
            "weaving scatters 2..=3 cobwebs, got {placed:?}"
        );
        for (x, y, z) in placed {
            set_block_dim(DimId::Overworld, x, y, z, 0);
        }
    }

    #[test]
    fn v1211_tick_effects_fall_from_tracks_slow_falling_and_levitation() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let (client, _receiver) = crate::effect_tests::client_pair();
        effect_runtime_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) =
            (0.0, 64.0, 0.0, 0.0, 0.0, false);
        *client.fall_from.lock().unwrap_or_else(|e| e.into_inner()) = 120.0;
        client
            .effs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Eff { id: 27, amp: 0, left: 600 });
        tick_effects(&client);
        assert_eq!(
            *client.fall_from.lock().unwrap_or_else(|e| e.into_inner()),
            64.0,
            "slow falling keeps fall distance at the live height"
        );
        *client.effs.lock().unwrap_or_else(|e| e.into_inner()) =
            vec![Eff { id: 24, amp: 0, left: 600 }];
        *client.fall_from.lock().unwrap_or_else(|e| e.into_inner()) = 120.0;
        tick_effects(&client);
        assert_eq!(
            *client.fall_from.lock().unwrap_or_else(|e| e.into_inner()),
            64.0,
            "levitation re-arms the fall base while rising"
        );
        *client.effs.lock().unwrap_or_else(|e| e.into_inner()) = vec![Eff { id: 1, amp: 0, left: 600 }];
        *client.fall_from.lock().unwrap_or_else(|e| e.into_inner()) = 120.0;
        tick_effects(&client);
        assert_eq!(
            *client.fall_from.lock().unwrap_or_else(|e| e.into_inner()),
            120.0,
            "unrelated effects leave fall_from alone"
        );
    }

    #[test]
    fn v1211_infested_spawn_releases_the_rolled_silverfish_count() {
                // Mutates shared entity registries; the guard keeps concurrent tests out.
        let _guard = crate::world_guard();
let (client, _receiver) = crate::effect_tests::client_pair();
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) =
            (48_000.5, 210.0, 48_000.5, 0.0, 0.0, false);
        let before: HashSet<i32> = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|m| m.eid)
            .collect();
        spawn_infested_silverfish(&client, 2);
        let spawned: Vec<i32> = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|m| m.etype == SILVERFISH_ETYPE && !before.contains(&m.eid))
            .map(|m| m.eid)
            .collect();
        assert_eq!(spawned.len(), 2);
        for eid in spawned {
            remove_live_mob(eid);
        }
        spawn_infested_silverfish(&client, 0);
        let after: HashSet<i32> = mobs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|m| m.eid)
            .collect();
        assert_eq!(after, before, "a zero roll spawns nothing");
    }

    #[test]
    fn v1211_wind_charged_death_burst_knocks_back_live_mobs() {
                // Mutates shared entity registries; the guard keeps concurrent tests out.
        let _guard = crate::world_guard();
let mob = new_live_mob(
            SLIME_ETYPE,
            DimId::Overworld,
            (49_001.5, 200.0, 49_000.5, 0.0, 0.0),
            4.0,
            Some(SlimeSize::Medium),
        );
        let eid = mob.eid;
        mobs().lock().unwrap_or_else(|e| e.into_inner()).push(mob.clone());
        wind_charged_death_burst(DimId::Overworld, [49_000.5, 200.5, 49_000.5], 3.5);
        let (mx, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
        assert!(mx > 49_001.5, "the burst pushes the mob away, got {mx}");
        remove_live_mob(eid);
    }

    #[test]
    fn v1211_name_to_effect_covers_all_39_vanilla_effects() {
        // The internal id is the zero-based `minecraft:mob_effect` registry id;
        // Hunger rides the HUNGER_EFFECT sentinel that maps back to wire 16.
        for (index, row) in vanilla_effect_rows().iter().enumerate() {
            let name = row.0;
            let expected = if name == "hunger" {
                HUNGER_EFFECT
            } else {
                index as i32
            };
            assert_eq!(name_to_effect(name), Some(expected), "{name}");
            assert_eq!(
                name_to_effect(&format!("minecraft:{name}")),
                Some(expected),
                "namespaced {name}"
            );
            // `/effect give` stores the internal id; the registry helpers must
            // resolve it back to the same effect for packets and summaries.
            let registry = effect_registry_id_of_internal(expected).unwrap();
            assert_eq!(effect_registry_name(registry), Some(name));
        }
        for name in [
            "trial_omen",
            "raid_omen",
            "wind_charged",
            "weaving",
            "oozing",
            "infested",
        ] {
            assert!(name_to_effect(name).is_some(), "{name} must be giveable");
        }
        assert_eq!(name_to_effect("missing"), None);
    }

    #[test]
    fn v1211_health_boost_and_absorption_drive_live_attributes() {
                // Drives the shared per-name attribute store; the guard keeps concurrent
        // attribute-mutating tests out even though the entity id is dedicated.
        let _guard = crate::world_guard();
// A dedicated entity id: the Absorption start edge is recorded per
        // client, so this test must not share one with another test.
        let (client, _receiver) = crate::effect_tests::client_pair_with_eid(5105);
        lk(equip_attrs()).remove(&client.name);
        set_effect_max_health_bonus(&client.name, 0.0);
        *client.absorb.lock().unwrap_or_else(|e| e.into_inner()) = 0.0;
        let base = max_hp_of(&client.name);

        // Health Boost II is +8.0 max health (4.0 per level).
        client
            .effs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Eff { id: 20, amp: 1, left: 600 });
        tick_effects(&client);
        assert_eq!(max_hp_of(&client.name), base + 8.0);

        // Health above the new maximum clamps when the bonus shrinks.
        *client.hp.lock().unwrap_or_else(|e| e.into_inner()) = base + 10.0;
        *client.effs.lock().unwrap_or_else(|e| e.into_inner()) =
            vec![Eff { id: 20, amp: 0, left: 600 }];
        tick_effects(&client);
        assert_eq!(max_hp_of(&client.name), base + 4.0);
        assert_eq!(
            *client.hp.lock().unwrap_or_else(|e| e.into_inner()),
            base + 4.0
        );

        // Full expiry drops the bonus and clamps back to the base maximum.
        *client.effs.lock().unwrap_or_else(|e| e.into_inner()) = vec![];
        tick_effects(&client);
        assert_eq!(max_hp_of(&client.name), base);
        assert_eq!(*client.hp.lock().unwrap_or_else(|e| e.into_inner()), base);

        // Absorption I hands out 4.0 once, when the instance starts. A tick
        // never refills the pool: a partial pool keeps its value and a fully
        // spent one tears the effect down instead of pouring it back.
        *client.effs.lock().unwrap_or_else(|e| e.into_inner()) =
            vec![Eff { id: 21, amp: 0, left: 600 }];
        tick_effects(&client);
        assert_eq!(*client.absorb.lock().unwrap_or_else(|e| e.into_inner()), 4.0);
        *client.absorb.lock().unwrap_or_else(|e| e.into_inner()) = 2.0;
        tick_effects(&client);
        assert_eq!(*client.absorb.lock().unwrap_or_else(|e| e.into_inner()), 2.0);
        *client.absorb.lock().unwrap_or_else(|e| e.into_inner()) = 0.0;
        tick_effects(&client);
        assert_eq!(*client.absorb.lock().unwrap_or_else(|e| e.into_inner()), 0.0);
        assert!(
            client
                .effs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty(),
            "a spent pool ends the absorption effect"
        );

        // Amplifier I doubles the pool, and natural expiry clears it.
        *client.effs.lock().unwrap_or_else(|e| e.into_inner()) =
            vec![Eff { id: 21, amp: 1, left: 2 }];
        *client.absorb.lock().unwrap_or_else(|e| e.into_inner()) = 0.0;
        tick_effects(&client);
        assert_eq!(*client.absorb.lock().unwrap_or_else(|e| e.into_inner()), 8.0);
        tick_effects(&client);
        assert!(client.effs.lock().unwrap_or_else(|e| e.into_inner()).is_empty());
        assert_eq!(*client.absorb.lock().unwrap_or_else(|e| e.into_inner()), 0.0);
        set_effect_max_health_bonus(&client.name, 0.0);
    }

    #[test]
    fn v1211_dynamic_effects_open_only_above_the_dense_table() {
        let _guard = crate::world_guard();
        // Nothing registered: the gate is parked, so every lookup answers from the dense
        // table and the extension range is empty.
        assert_eq!(clear_mod_effects(), 0);
        assert!(!DYNAMIC_EFFECT_GATE.is_armed());
        for (index, row) in vanilla_effect_rows().iter().enumerate() {
            let name = row.0;
            let registry = index as i32 + 1;
            assert_eq!(effect_registry_name(registry), Some(name), "{name}");
            assert_eq!(effect_registry_id(name), Some(registry), "{name}");
            assert_eq!(
                effect_registry_id(&format!("minecraft:{name}")),
                Some(registry),
                "namespaced {name}"
            );
            let internal = name_to_effect(name).expect("every dense name is giveable");
            assert_eq!(effect_internal_id(registry), Some(internal), "{name}");
            assert_eq!(
                effect_registry_id_of_internal(internal),
                Some(registry),
                "the internal id {name} maps back to its registry id"
            );
        }
        assert_eq!(effect_registry_name(first_dynamic_effect_id()), None);
        assert_eq!(effect_registry_id("mymod:frostbite"), None);
        assert_eq!(dynamic_effect_internal_id("mymod:frostbite"), None);
        assert_eq!(name_to_effect("mymod:frostbite"), None);

        // A modded effect takes the slot directly above the vanilla 39 ...
        let id = register_mod_effect("mymod:frostbite", EffectCategory::Harmful, 40)
            .expect("a namespaced effect registers");
        assert_eq!(id, first_dynamic_effect_id());
        assert!(DYNAMIC_EFFECT_GATE.is_armed());
        // ... and round-trips through every lookup `/effect`, a potion and the
        // playerdata `active_effects` list use.
        assert_eq!(effect_registry_name(id), Some("mymod:frostbite"));
        assert_eq!(effect_registry_id("mymod:frostbite"), Some(id));
        assert_eq!(effect_internal_id(id), Some(id - 1));
        assert_eq!(name_to_effect("mymod:frostbite"), Some(id - 1));
        assert_eq!(dynamic_effect_internal_id("mymod:frostbite"), Some(id - 1));
        assert_eq!(
            effect_registry_id_of_internal(id - 1),
            Some(id),
            "the internal id maps back to the registry id"
        );
        assert_eq!(
            dynamic_effect_declaration(id),
            Some(("mymod:frostbite", EffectCategory::Harmful, 40))
        );
        // The vanilla 39 still answer exactly as before while the table is open.
        assert_eq!(effect_registry_name(1), Some("speed"));
        assert_eq!(effect_registry_id("speed"), Some(1));
        assert_eq!(effect_internal_id(17), Some(HUNGER_EFFECT));
        // Re-registering keeps one id, a second effect takes the next slot.
        assert_eq!(
            register_mod_effect("mymod:frostbite", EffectCategory::Harmful, 20),
            Some(id)
        );
        assert_eq!(
            register_mod_effect("mymod:bleeding", EffectCategory::Harmful, 25),
            Some(first_dynamic_effect_id() + 1)
        );
        assert_eq!(
            dynamic_effect_declaration(id),
            Some(("mymod:frostbite", EffectCategory::Harmful, 20))
        );
        // The dense table owns `minecraft:`, so a duplicate or a bare name is refused
        // instead of forking one effect across two ids.
        for refused in ["speed", "minecraft:speed", "minecraft:bleeding", "", "  "] {
            assert_eq!(
                register_mod_effect(refused, EffectCategory::Neutral, 1),
                None,
                "{refused}"
            );
        }
        // A registered effect is an id the summary pass accepts without inventing a
        // vanilla flag for it.
        let summary = summarize_active_effects(&[(id, 0), (1, 0)]);
        assert!(!summary.night_vision);
        assert_eq!(summary.gravity_scale, 1.0);
        assert!(!summary.has_oozing);
        assert_eq!(
            EffectCategory::from_name(EffectCategory::Harmful.as_str()),
            Some(EffectCategory::Harmful)
        );
        assert_eq!(EffectCategory::from_name("missing"), None);

        assert_eq!(clear_mod_effects(), 2);
        assert!(!DYNAMIC_EFFECT_GATE.is_armed());
        assert_eq!(effect_registry_name(id), None);
        assert_eq!(effect_registry_id("mymod:frostbite"), None);
        assert_eq!(name_to_effect("mymod:frostbite"), None);
        assert_eq!(effect_registry_name(1), Some("speed"));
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

    #[test]
    fn adv_effect_set_sorts_and_skips_expired_rows() {
        let speed = effect_registry_id("speed").expect("the loaded registry names speed");
        let haste = effect_registry_id("haste").expect("the loaded registry names haste");
        let rows = [
            Eff {
                id: effect_internal_id(haste).expect("haste resolves"),
                amp: 0,
                left: 20,
            },
            Eff {
                id: effect_internal_id(speed).expect("speed resolves"),
                amp: 0,
                left: 0,
            },
            Eff {
                id: effect_internal_id(speed).expect("speed resolves"),
                amp: 1,
                left: 5,
            },
        ];
        let set = adv_effect_set(&rows);
        assert_eq!(set, vec![speed.min(haste), speed.max(haste)]);
        assert!(
            set.contains(&speed),
            "an upgraded instance still reports its registry id"
        );
        assert!(
            !adv_effect_set(&[Eff {
                id: effect_internal_id(speed).expect("speed resolves"),
                amp: 0,
                left: 0,
            }])
            .contains(&speed),
            "a row with no ticks left is not an active effect"
        );
    }

    #[test]
    fn adv_effects_changed_fires_on_the_change_not_every_tick() {
        let _guard = crate::world_guard();
        let id = "test:adv_effects_edge";
        let (client, _rx) = crate::effect_tests::client_pair_with_eid(4317);
        let me = Arc::new(client);
        let pname = me.name.clone();
        let speed = effect_registry_id("speed").expect("the loaded registry names speed");
        let condition = crate::json::jparse(br#"{"effects":{"minecraft:speed":{}}}"#)
            .expect("an effects_changed condition parses");
        crate::advancements()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                id.to_string(),
                crate::Advancement {
                    title: id.to_string(),
                    criteria: vec![("effect".to_string(), "effects_changed".to_string(), None)],
                },
            );
        {
            let mut extras = crate::advancement_extras()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut predicates = HashMap::new();
            predicates.insert("effect".to_string(), condition);
            extras.insert(
                id.to_string(),
                crate::AdvancementExtras {
                    requirements: Vec::new(),
                    predicates,
                    announce_to_chat: Some(false),
                    rewards: crate::AdvancementRewards::default(),
                },
            );
        }
        let marked = || {
            crate::adv_prog()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&pname)
                .and_then(|rows| rows.get(id))
                .is_some_and(|criteria| criteria.contains("effect"))
        };
        let clear = || {
            if let Some(rows) = crate::adv_prog()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_mut(&pname)
            {
                rows.remove(id);
            }
            if let Some(done) = crate::adv_done()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_mut(&pname)
            {
                done.remove(id);
            }
        };
        clear();
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(me.clone());
        adv_effect_edges()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&me.eid);
        // The first grant of Speed is a change: the event fires and the
        // criterion that names Speed records.
        me.effs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Eff {
                id: effect_internal_id(speed).expect("speed resolves"),
                amp: 0,
                left: 200,
            });
        note_adv_effect_events(&me);
        assert!(marked(), "a new effect set fires effects_changed");
        // Nothing moved: no second event for the same set.
        clear();
        note_adv_effect_events(&me);
        assert!(!marked(), "an unchanged effect set is not a new change");
        // The location trigger rides the 20-tick cadence, not every tick.
        {
            let mut edges = adv_effect_edges()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let edge = edges
                .get_mut(&me.eid)
                .expect("the tick registered an edge");
            edge.location_tick = ADV_LOCATION_PERIOD_TICKS - 1;
        }
        note_adv_effect_events(&me);
        {
            let edges = adv_effect_edges()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            assert_eq!(
                edges
                    .get(&me.eid)
                    .map(|edge| edge.location_tick % ADV_LOCATION_PERIOD_TICKS),
                Some(0),
                "the location trigger fires on the vanilla slow cadence"
            );
        }
        clear();
        crate::advancements()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        crate::advancement_extras()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        adv_effect_edges()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&me.eid);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|client| client.eid != 4317);
    }
}
