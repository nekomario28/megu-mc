// SPDX-License-Identifier: LGPL-3.0-or-later
//! Per-item use facts the first-person hand reads, from the pinned artifact.
//!
//! Vanilla's `ItemStack.getUseDuration` is item *code*, not stack data: the
//! `minecraft:food` component's `eat_seconds * 20` for a plain consumable, and a
//! per-class override for every consumable and chargeable tool
//! (`HoneyBottleItem` returns 40 where its food would give 32, `PotionItem` 32,
//! `BowItem` 72000, `CrossbowItem` its charge duration plus 3, ...). A
//! Java-free client cannot execute that code, so
//! `tools/vanilla_graphics_facts.py` derives the `item_use` section from the
//! pinned 1.21.1 client jar and this module loads it. No item id appears in this
//! file: the map is the generated artifact, and every row carries the derivation
//! that produced its tick count.
//!
//! `tools/provenance_check.py` Gate G2 forbids embedding `assets/**` at build
//! time, so the artifact is opened at runtime from the same roots the block
//! table comes from. A missing artifact is logged and leaves the duration
//! unresolved — the hand then draws no eat/drink pose rather than a guessed
//! constant, which is the observable fallback audit HP-4 asked for.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use megu_core::json::{JsonLimits, JsonValue, parse_json_with_limits};

use crate::vanilla_jar::read_bounded_file;

/// Generator output the client reads; the tracked half is
/// `tools/vanilla_graphics_facts.pin.json` (digests only).
pub const ARTIFACT_FILE: &str = "vanilla_graphics_facts_1211.json";
/// Checkout anchor used to find the artifact when the game dir has none, which
/// is also what `tools/vanilla_graphics_facts.py` writes next to.
pub const CHECKOUT_ANCHOR: &str = "tools/vanilla_graphics_facts.py";
/// The pinned 1.21.1 client jar the artifact must record.
pub const CLIENT_JAR_SHA1: &str = "30c73b1c5da787909b2f73340419fdf13b9def88";
/// Section owner and schema the client understands.
pub const EXTRACTOR: &str = "tools/vanilla_graphics_facts.py";
pub const EXTRACTOR_VERSION: i64 = 2;
pub const FORMAT: i64 = 1;
pub const MINECRAFT: &str = "1.21.1";
/// `VanillaUseFacts` is ~90 KiB of JSON; 8 MiB leaves headroom and bounds a
/// corrupt or hostile file.
const MAX_ARTIFACT_BYTES: usize = 8 * 1024 * 1024;
/// The enchantment effect component that rewrites the crossbow charge time.
const CROSSBOW_CHARGE_EFFECT: &str = "minecraft:crossbow_charge_time";

/// Vanilla `UseAnim` values, in the enum's own order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UseAnim {
    #[default]
    None,
    Eat,
    Drink,
    Block,
    Bow,
    Spear,
    Crossbow,
    Spyglass,
    TootHorn,
    Brush,
}

impl UseAnim {
    /// The vanilla constant name, exactly as the artifact records it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::None => "NONE",
            Self::Eat => "EAT",
            Self::Drink => "DRINK",
            Self::Block => "BLOCK",
            Self::Bow => "BOW",
            Self::Spear => "SPEAR",
            Self::Crossbow => "CROSSBOW",
            Self::Spyglass => "SPYGLASS",
            Self::TootHorn => "TOOT_HORN",
            Self::Brush => "BRUSH",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "NONE" => Self::None,
            "EAT" => Self::Eat,
            "DRINK" => Self::Drink,
            "BLOCK" => Self::Block,
            "BOW" => Self::Bow,
            "SPEAR" => Self::Spear,
            "CROSSBOW" => Self::Crossbow,
            "SPYGLASS" => Self::Spyglass,
            "TOOT_HORN" => Self::TootHorn,
            "BRUSH" => Self::Brush,
            _ => return None,
        })
    }
}

/// One item's `getUseDuration` and `getUseAnimation`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ItemUse {
    /// `ItemStack.getUseDuration` in ticks.
    pub use_ticks: f32,
    pub use_anim: UseAnim,
}

/// One enchantment's `minecraft:crossbow_charge_time` contribution.
#[derive(Clone, Debug, PartialEq)]
pub struct ChargeTimeReduction {
    pub enchantment: String,
    pub base: f32,
    pub per_level_above_first: f32,
    pub max_level: i64,
}

/// The `minecraft:food` defaults the artifact derived, kept for provenance and
/// for tests that pin a food row against them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FoodEatSeconds {
    pub default_eat_seconds: f32,
    pub fast_eat_seconds: f32,
}

/// `item_use` + `crossbow_charge_enchantments` from the pinned artifact.
#[derive(Clone, Debug, PartialEq)]
pub struct ItemUseFacts {
    pub jar_sha1: String,
    pub mappings_sha256: String,
    pub extractor_version: i64,
    pub food: FoodEatSeconds,
    /// `CrossbowItem.getChargeDuration` with no charge-time modifier applied.
    pub crossbow_charge_seconds: f32,
    /// `Mth.floor(charge_seconds * 20)`; the divisor the hand's crossbow branch
    /// uses at rest.
    pub crossbow_charge_ticks: f32,
    /// `CrossbowItem.getUseDuration` is the charge duration plus this tail.
    pub crossbow_use_extra_ticks: f32,
    pub charge_time_reductions: Vec<ChargeTimeReduction>,
    /// Items whose `getUseDuration` reads the stack's own component data (the
    /// goat horn's `minecraft:instrument`), so no tick count can be derived
    /// without that stack. Vanilla's value with the component absent is 0, which
    /// is what an absent artifact row already means.
    stack_dependent: Vec<String>,
    entries: BTreeMap<String, ItemUse>,
}

impl ItemUseFacts {
    /// The artifact row for `item_id` (`minecraft:apple`), if it has one.
    pub fn get(&self, item_id: &str) -> Option<ItemUse> {
        self.entries.get(item_id).copied()
    }

    /// `ItemStack.getUseDuration` for `item_id`, or `None` when the item has no
    /// duration (vanilla's default is 0 and such items are absent from the
    /// artifact by construction).
    pub fn use_duration_ticks(&self, item_id: &str) -> Option<f32> {
        self.get(item_id).map(|row| row.use_ticks)
    }

    /// `Item.getUseAnimation` for `item_id`, `UseAnim::NONE` when unresolved.
    pub fn use_anim(&self, item_id: &str) -> UseAnim {
        self.get(item_id).map_or(UseAnim::None, |row| row.use_anim)
    }

    /// Ids the artifact carries, for tests and diagnostics.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// `true` when the item's duration is stack component data this client does
    /// not carry (vanilla's own default for such a stack is 0).
    pub fn is_stack_dependent(&self, item_id: &str) -> bool {
        self.stack_dependent.iter().any(|id| id == item_id)
    }

    /// The stack-dependent ids the artifact lists.
    pub fn stack_dependent(&self) -> &[String] {
        &self.stack_dependent
    }

    /// `CrossbowItem.getChargeDuration` for a stack with `quick_charge` at
    /// `level`: `Mth.floor(modifyCrossbowChargingTime(stack, entity, base) * 20)`
    /// where each enchantment effect adds its linear curve, clamped at zero.
    ///
    /// Not wired into the hand yet: the client's held-item mirror carries the
    /// item id only, so the stack's `minecraft:enchantments` component (and
    /// therefore this level) is not available, and `viewmodel_pass` reads the
    /// crossbow divisor from its own constant. Level 0 is the wired value.
    pub fn crossbow_charge_ticks_for(&self, level: u32) -> f32 {
        let mut seconds = self.crossbow_charge_seconds;
        for reduction in &self.charge_time_reductions {
            let level = i64::from(level).min(reduction.max_level);
            if level <= 0 {
                continue;
            }
            seconds += reduction.base + reduction.per_level_above_first * (level - 1) as f32;
        }
        (seconds.max(0.0) * 20.0).floor()
    }

    /// Parse the artifact's JSON body.
    pub fn parse(text: &str) -> Result<Self, String> {
        let root = parse_json_with_limits(text, JsonLimits::default(), true)
            .map_err(|error| format!("{ARTIFACT_FILE}: {error}"))?;
        for (key, expected) in [
            ("format", FORMAT),
            ("extractor_version", EXTRACTOR_VERSION),
        ] {
            let value = root
                .get(key)
                .and_then(JsonValue::as_i64)
                .ok_or_else(|| format!("{ARTIFACT_FILE} has no {key}"))?;
            if value != expected {
                return Err(format!(
                    "{ARTIFACT_FILE} {key} is {value}, this client reads {expected}"
                ));
            }
        }
        for (key, expected) in [
            ("minecraft", MINECRAFT),
            ("jar_sha1", CLIENT_JAR_SHA1),
            ("generated_by", EXTRACTOR),
        ] {
            let value = root
                .get_str(key)
                .ok_or_else(|| format!("{ARTIFACT_FILE} has no {key}"))?;
            if value != expected {
                return Err(format!(
                    "{ARTIFACT_FILE} {key} is {value}, this client reads {expected}"
                ));
            }
        }
        let mappings_sha256 = root
            .get_str("mappings_sha256")
            .ok_or_else(|| format!("{ARTIFACT_FILE} has no mappings_sha256"))?
            .to_owned();
        let use_section = root
            .get("item_use")
            .ok_or_else(|| format!("{ARTIFACT_FILE} has no item_use section"))?;
        let food = use_section
            .get("food")
            .ok_or_else(|| "item_use has no food block".to_owned())?;
        let food = FoodEatSeconds {
            default_eat_seconds: number(food, "default_eat_seconds")?,
            fast_eat_seconds: number(food, "fast_eat_seconds")?,
        };
        if food.default_eat_seconds <= 0.0 || food.fast_eat_seconds <= 0.0 {
            return Err("item_use food defaults are not positive".to_owned());
        }
        let crossbow = use_section
            .get("crossbow")
            .ok_or_else(|| "item_use has no crossbow block".to_owned())?;
        let mut entries = BTreeMap::new();
        let rows = use_section
            .get("entries")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| "item_use has no entries".to_owned())?;
        for row in rows {
            let id = row
                .get_str("id")
                .ok_or_else(|| "item_use entry has no id".to_owned())?;
            let ticks = row
                .get("use_ticks")
                .and_then(JsonValue::as_f64)
                .ok_or_else(|| format!("item_use entry {id} has no use_ticks"))?;
            if !ticks.is_finite() || ticks <= 0.0 {
                return Err(format!("item_use entry {id} has a non-positive use_ticks"));
            }
            let anim = row
                .get_str("use_anim")
                .and_then(UseAnim::parse)
                .ok_or_else(|| format!("item_use entry {id} has an unknown use_anim"))?;
            let previous = entries.insert(
                id.to_owned(),
                ItemUse {
                    use_ticks: ticks as f32,
                    use_anim: anim,
                },
            );
            if previous.is_some() {
                return Err(format!("item_use carries {id} twice"));
            }
        }
        if entries.is_empty() {
            return Err("item_use carries no entries".to_owned());
        }
        let mut stack_dependent = Vec::new();
        for row in use_section
            .get("stack_dependent")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| "item_use has no stack_dependent list".to_owned())?
        {
            let id = row
                .get_str("id")
                .ok_or_else(|| "stack_dependent row has no id".to_owned())?;
            if entries.contains_key(id) {
                return Err(format!("{id} is both resolved and stack-dependent"));
            }
            stack_dependent.push(id.to_owned());
        }
        stack_dependent.sort();
        stack_dependent.dedup();
        let mut charge_time_reductions = Vec::new();
        for row in root
            .get("crossbow_charge_enchantments")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| "artifact has no crossbow_charge_enchantments".to_owned())?
        {
            if row.get_str("effect") != Some(CROSSBOW_CHARGE_EFFECT) {
                continue;
            }
            if row.get_str("operation") != Some("minecraft:add") {
                return Err(format!(
                    "{CROSSBOW_CHARGE_EFFECT} uses an operation this client does not model"
                ));
            }
            charge_time_reductions.push(ChargeTimeReduction {
                enchantment: row
                    .get_str("enchantment")
                    .ok_or_else(|| "charge-time effect has no enchantment".to_owned())?
                    .to_owned(),
                base: number(row, "base")?,
                per_level_above_first: number(row, "per_level_above_first")?,
                max_level: row
                    .get("max_level")
                    .and_then(JsonValue::as_i64)
                    .ok_or_else(|| "charge-time effect has no max_level".to_owned())?,
            });
        }
        if charge_time_reductions.is_empty() {
            return Err(format!(
                "artifact carries no {CROSSBOW_CHARGE_EFFECT} effect"
            ));
        }
        Ok(Self {
            jar_sha1: CLIENT_JAR_SHA1.to_owned(),
            mappings_sha256,
            extractor_version: EXTRACTOR_VERSION,
            food,
            crossbow_charge_seconds: number(crossbow, "charge_seconds")?,
            crossbow_charge_ticks: number(crossbow, "charge_ticks")?,
            crossbow_use_extra_ticks: number(crossbow, "use_duration_extra_ticks")?,
            charge_time_reductions,
            stack_dependent,
            entries,
        })
    }

    /// Read and parse one artifact file.
    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = read_bounded_file(path, MAX_ARTIFACT_BYTES)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        let text = std::str::from_utf8(&bytes)
            .map_err(|error| format!("{}: not UTF-8: {error}", path.display()))?;
        Self::parse(text)
    }
}

fn number(value: &JsonValue, key: &str) -> Result<f32, String> {
    let number = value
        .get(key)
        .and_then(JsonValue::as_f64)
        .ok_or_else(|| format!("item_use block has no {key}"))?;
    if !number.is_finite() {
        return Err(format!("item_use {key} is not finite"));
    }
    Ok(number as f32)
}

/// Every path the artifact may live at, in priority order.
///
/// `--gameDir` roots first (the launcher layout and Megu's zero-setup runtime
/// cache), then the checkout the binary was built or launched from, so a
/// `cargo run` session finds the generator's output without configuration.
pub fn candidates(game_dir: Option<&Path>) -> Vec<PathBuf> {
    crate::vanilla_bootstrap::asset_file_candidates(game_dir, CHECKOUT_ANCHOR, ARTIFACT_FILE)
}

/// Load the pinned use facts from the first valid candidate.
///
/// Never fails: a missing or malformed artifact is reported on stderr and the
/// caller keeps `None`, which the hand renders as "no eat pose" instead of a
/// guessed duration.
pub fn discover(game_dir: Option<&Path>) -> Option<ItemUseFacts> {
    let candidates = candidates(game_dir);
    for path in &candidates {
        match ItemUseFacts::load(path) {
            Ok(facts) => {
                eprintln!(
                    "megu-client item use facts: {} ({} items, jar {}...)",
                    path.display(),
                    facts.len(),
                    &facts.jar_sha1[..8]
                );
                return Some(facts);
            }
            Err(error) => eprintln!("megu-client item use facts: {error}"),
        }
    }
    eprintln!(
        "megu-client item use facts: {} not found (generate it with {} --write); \
         the hand draws no eat/drink pose",
        ARTIFACT_FILE, EXTRACTOR
    );
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn use_anim_round_trips_through_its_vanilla_name() {
        for anim in [
            UseAnim::None,
            UseAnim::Eat,
            UseAnim::Drink,
            UseAnim::Block,
            UseAnim::Bow,
            UseAnim::Spear,
            UseAnim::Crossbow,
            UseAnim::Spyglass,
            UseAnim::TootHorn,
            UseAnim::Brush,
        ] {
            assert_eq!(UseAnim::parse(anim.name()), Some(anim));
        }
        assert_eq!(UseAnim::parse("EATING"), None);
    }
}
