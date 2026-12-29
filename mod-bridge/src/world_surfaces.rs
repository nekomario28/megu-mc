// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure QoL/holiday rules, block-use outcomes, and magic payload types
//! extracted from `src/live_mod_bridge/world_surfaces.rs`.

#[cfg(feature = "mod-suite")]
use mod_adapter_core::culinary_adapter::CuttingOutcome;
#[cfg(feature = "mod-suite")]
use mod_adapter_core::magic_primitives as lmb_magic;
#[cfg(feature = "mod-suite")]
use mod_adapter_core::vanilla_qol_and_holidays::{
    chest_holiday_variant, evaluate_right_click_harvest, roll_halloween_headgear, CalendarDate,
    ChestVisualVariant, HalloweenHeadgearKind, HolidayConfig, QuarkCompatQolConfig,
};

/// What `live_mod_block_on_use` resolved for the clicked cell.
#[cfg(feature = "mod-suite")]
#[derive(Clone, Debug, PartialEq)]
pub enum LiveModUseOutcome {
    CookingPot { accepted: u32, gui: Vec<u8> },
    Cutting(CuttingOutcome),
    CapabilityFeed { accepted: u32 },
    FluidExchange {
        fluid_mb: u64,
        fluid_id: Option<String>,
    },
}

#[cfg(feature = "mod-suite")]
pub fn live_mod_roll_halloween_headgear(
    entity_id: &str,
    month: u8,
    day: u8,
    roll: f32,
) -> Option<(&'static str, f32)> {
    let date = CalendarDate::new(month, day)?;
    let headgear = roll_halloween_headgear(entity_id, date, &HolidayConfig::default(), roll)?;
    let id = match headgear.kind {
        HalloweenHeadgearKind::JackOLantern => "minecraft:jack_o_lantern",
        HalloweenHeadgearKind::CarvedPumpkin => "minecraft:carved_pumpkin",
    };
    Some((id, headgear.head_drop_chance))
}

#[cfg(feature = "mod-suite")]
pub fn live_mod_chest_holiday_variant(block_id: &str, month: u8, day: u8) -> &'static str {
    let Some(date) = CalendarDate::new(month, day) else {
        return "standard";
    };
    match chest_holiday_variant(block_id, date, &HolidayConfig::default()) {
        ChestVisualVariant::Standard => "standard",
        ChestVisualVariant::ChristmasPresent => "christmas_present",
    }
}

#[cfg(feature = "mod-suite")]
#[allow(clippy::too_many_arguments)]
pub fn live_mod_try_qol_right_click_harvest(
    enabled: bool,
    block_id: &str,
    age: u8,
    max_age: u8,
    drop_item: &str,
    seed_item: &str,
    raw_drops: u32,
    seed_drops: u32,
) -> Option<(u8, u32, u32)> {
    let config = QuarkCompatQolConfig {
        right_click_harvest: enabled,
        ..Default::default()
    };
    let plan = evaluate_right_click_harvest(block_id, age, max_age, &config)?;
    if seed_drops >= plan.seeds_deducted {
        Some((plan.reset_age, raw_drops, seed_drops - plan.seeds_deducted))
    } else if drop_item == seed_item && raw_drops >= plan.seeds_deducted {
        Some((plan.reset_age, raw_drops - plan.seeds_deducted, seed_drops))
    } else {
        None
    }
}

#[cfg(feature = "mod-suite")]
#[derive(Debug, PartialEq)]
pub enum LiveMagicError {
    PlayerLimit,
    CooldownLimit,
    Silenced,
    InvalidSpell(lmb_magic::SpellValidationError),
    Cast(lmb_magic::CastError),
    Execute(lmb_magic::SpellExecutionError),
    UnknownStatus,
    ApplyStatus(lmb_magic::ApplyStatusError),
}

/// Events and effect plans returned to the server host for application.
#[cfg(feature = "mod-suite")]
#[derive(Debug, Default)]
pub struct LiveMagicTick {
    pub cast_events: Vec<lmb_magic::CastEvent>,
    pub spell_plans: Vec<lmb_magic::SpellExecutionResult>,
    pub execution_errors: Vec<lmb_magic::SpellExecutionError>,
    pub statuses: lmb_magic::StatusTickReport,
    pub crowd_control: lmb_magic::CcFlags,
    pub mana_delta: f32,
    pub cooldowns_changed: bool,
    pub frame: Option<Vec<u8>>,
}

#[cfg(feature = "mod-suite")]
#[derive(Debug, Default)]
pub struct LiveMagicCast {
    pub events: Vec<lmb_magic::CastEvent>,
    pub spell_plans: Vec<lmb_magic::SpellExecutionResult>,
}

#[cfg(all(test, feature = "mod-suite"))]
mod tests {
    use super::*;

    #[test]
    fn holiday_and_harvest_helpers_behave_deterministically() {
        assert_eq!(live_mod_chest_holiday_variant("minecraft:chest", 12, 25), "christmas_present");
        assert_eq!(live_mod_chest_holiday_variant("minecraft:chest", 6, 15), "standard");
        assert_eq!(
            live_mod_try_qol_right_click_harvest(false, "minecraft:wheat", 7, 7, "minecraft:wheat", "minecraft:wheat_seeds", 1, 2),
            None
        );
        assert_eq!(
            live_mod_try_qol_right_click_harvest(true, "minecraft:wheat", 7, 7, "minecraft:wheat", "minecraft:wheat_seeds", 1, 2),
            Some((0, 1, 1))
        );
    }
}
