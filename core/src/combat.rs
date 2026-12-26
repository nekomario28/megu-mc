// SPDX-License-Identifier: LGPL-3.0-or-later
#![forbid(unsafe_code)]
//! `megu_core::combat` — the canonical Vanilla 1.21.1 melee combat formulas
//! shared by the server tick and the client prediction/HUD.
//!
//! Every helper mirrors `net.minecraft.world.entity.player.Player` bytecode:
//!
//! * `getCurrentItemAttackStrengthDelay()` — `(float)(1.0 / attack_speed *
//!   20.0)`; it has no floor and no finite guard, so a zero/negative speed
//!   produces an infinity (the caller owns fallback policy).
//! * `getAttackStrengthScale(float)` — `Mth.clamp((ticker + adjust) / delay,
//!   0.0F, 1.0F)`.
//! * `attack` charge multiplier — `0.2F + charge * charge * 0.8F`.
//! * `tick` held-item reset — `!ItemStack.isSameItem(lastItemInMainHand,
//!   mainHand)`.
//! * `attack` sweep gate — charged `> 0.9F`, not a critical hit, not
//!   sprinting, on ground, horizontal movement below `getSpeed()`, and a
//!   sweeping weapon.
//! * `attack` sweep damage — `(1.0F + sweep_ratio * base_damage +
//!   target_enchant_bonus) * charge`.

/// `Player.getCurrentItemAttackStrengthDelay()` in ticks:
/// `(float)(1.0 / getAttributeValue(Attributes.ATTACK_SPEED) * 20.0)`.
///
/// Vanilla performs no clamp and no finite check here. With `attack_speed ==
/// 0.0` or negative the division yields `±Infinity` before the `f32` cast;
/// `NaN` propagates; `+Infinity` yields `0.0`. Callers that need a safe
/// fallback apply it before calling this canonical formula.
#[must_use]
pub fn attack_strength_delay(attack_speed: f64) -> f32 {
    (1.0 / attack_speed * 20.0) as f32
}

/// `Mth.clamp(value, min, max)` with Java `Math.min` semantics: unlike Rust's
/// `f32::min`, a `NaN` value stays `NaN` because `NaN < min` is false and the
/// `Math.min(NaN, max)` result is `NaN`.
#[inline]
fn vanilla_clamp_f32(value: f32, min: f32, max: f32) -> f32 {
    if value < min {
        min
    } else if value.is_nan() {
        f32::NAN
    } else if value < max {
        value
    } else {
        max
    }
}

/// `Player.getAttackStrengthScale(adjust_ticks)`:
/// `Mth.clamp(((float)attackStrengthTicker + adjust_ticks) /
/// getCurrentItemAttackStrengthDelay(), 0.0F, 1.0F)`.
///
/// `adjust_ticks` is the partial-tick interpolation (`0.5F` for the attack
/// damage and sweep paths, the render partial tick for the HUD). The division
/// and clamp use the exact bytecode operand widths (`f32`), including
/// `NaN` propagation for a `NaN` delay/argument.
#[must_use]
pub fn attack_strength_scale(ticker: i32, attack_speed: f64, adjust_ticks: f32) -> f32 {
    let delay = attack_strength_delay(attack_speed);
    let scale = (ticker as f32 + adjust_ticks) / delay;
    vanilla_clamp_f32(scale, 0.0, 1.0)
}

/// `Player.attack`'s charge damage multiplier: `0.2F + charge * charge *
/// 0.8F`.
#[must_use]
pub fn attack_damage_multiplier(charge: f32) -> f32 {
    0.2_f32 + charge * charge * 0.8_f32
}

/// Canonicalize an item identity so `"minecraft:stone"` and `"stone"` compare
/// as the same Vanilla item. `None` is the empty hand (`ItemStack.EMPTY`).
fn canonical_item_id(item: Option<&str>) -> Option<&str> {
    item.map(|id| id.strip_prefix("minecraft:").unwrap_or(id))
}

/// `Player.tick`'s held-item reset gate: reset
/// `attackStrengthTicker` only when `!ItemStack.isSameItem(lastItemInMainHand,
/// getMainHandItem())`.
///
/// `ItemStack.isSameItem` compares the item identity alone (not count, damage
/// or components), so:
/// * empty → empty (`None → None`) does **not** reset;
/// * same item → same item (including a stack change) does **not** reset;
/// * switching to or from any different item (including empty → item and
///   item → empty) resets.
#[must_use]
pub fn should_reset_attack_ticker(prev_item: Option<&str>, next_item: Option<&str>) -> bool {
    canonical_item_id(prev_item) != canonical_item_id(next_item)
}

/// `Player.attack`'s sweep eligibility gate.
///
/// Bytecode condition:
/// `charged && !critical && !sprintKnockback && onGround && walkDistDelta <
/// getSpeed() && mainHandItem instanceof SwordItem`, where `charged = charge >
/// 0.9F` and `sprintKnockback = isSprinting() && charged`. Because `charged`
/// is already true here, `sprintKnockback` reduces to `sprinting`.
///
/// `horizontal_move_dist` is `walkDist - walkDistO`, a per-tick horizontal
/// distance; `player_speed` is `getSpeed()` (`f32` widened to `f64` in
/// Vanilla).
#[must_use]
pub fn can_sweep_attack(
    charge: f32,
    on_ground: bool,
    sprinting: bool,
    critical: bool,
    has_sweep_weapon: bool,
    horizontal_move_dist: f64,
    player_speed: f64,
) -> bool {
    charge > 0.9_f32
        && on_ground
        && !sprinting
        && !critical
        && horizontal_move_dist < player_speed
        && has_sweep_weapon
}

/// Damage dealt to one extra target by a sword sweep:
/// `(1.0F + sweep_ratio * base_damage + target_enchant_bonus) * charge`.
///
/// Matches `Player.attack`: `1.0F + getAttributeValue(SWEEPING_DAMAGE_RATIO) *
/// attackDamage` where `attackDamage` (`base_damage`) is already scaled by the
/// charge multiplier and weapon attack-damage bonus, plus the target's
/// `getEnchantedDamage` modifier (`target_enchant_bonus`), multiplied by
/// `getAttackStrengthScale(0.5F)` (`charge`).
#[must_use]
pub fn sweep_target_damage(
    base_damage: f32,
    sweep_ratio: f32,
    target_enchant_bonus: f32,
    charge: f32,
) -> f32 {
    (1.0_f32 + sweep_ratio * base_damage + target_enchant_bonus) * charge
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attack_strength_delay_matches_vanilla_weapon_speeds() {
        // Bare hand: attack_speed 4.0 -> 5 ticks.
        assert_eq!(attack_strength_delay(4.0), 5.0);
        // Diamond sword: 1.6 -> 12.5 ticks.
        assert_eq!(attack_strength_delay(1.6), 12.5);
        // Axe: 1.0 -> 20 ticks.
        assert_eq!(attack_strength_delay(1.0), 20.0);
        // Speed 0.5 -> 40 ticks.
        assert_eq!(attack_strength_delay(0.5), 40.0);
        assert_eq!(attack_strength_delay(2.0), 10.0);
    }

    #[test]
    fn attack_strength_delay_has_vanilla_edge_behavior() {
        // Vanilla has no floor/finite guard in getCurrentItemAttackStrengthDelay.
        assert!(attack_strength_delay(0.0).is_infinite());
        assert!(attack_strength_delay(0.0) > 0.0);
        assert!(attack_strength_delay(-0.0).is_infinite());
        assert!(attack_strength_delay(-0.0) < 0.0);
        assert_eq!(attack_strength_delay(-4.0), -5.0);
        assert!(attack_strength_delay(f64::NAN).is_nan());
        assert_eq!(attack_strength_delay(f64::INFINITY), 0.0);
    }

    #[test]
    fn attack_strength_scale_clamps_like_mth() {
        // 5.5 / 12.5 = 0.44 for a sword's 12.5-tick delay.
        let half = attack_strength_scale(5, 1.6, 0.5);
        assert!((half - 0.44).abs() < 1e-6, "got {half}");
        // Ticker 12 + 0.5 partial = full 12.5-tick charge.
        assert_eq!(attack_strength_scale(12, 1.6, 0.5), 1.0);
        // Ticker 100 is clamped to 1.0.
        assert_eq!(attack_strength_scale(100, 4.0, 0.0), 1.0);
        // Negative ticker is clamped to 0.0.
        assert_eq!(attack_strength_scale(-1, 4.0, 0.0), 0.0);
        // Zero ticks with a positive partial tick.
        assert_eq!(attack_strength_scale(0, 1.0, 1.0), 0.05);
        // Zero delay / infinite speed: 0/0 is NaN and stays NaN under Mth.clamp.
        assert!(attack_strength_scale(0, f64::INFINITY, 0.0).is_nan());
        // Positive ticks over a zero delay saturate to 1.0.
        assert_eq!(attack_strength_scale(1, f64::INFINITY, 0.0), 1.0);
        // NaN speed propagates through the clamp like Java Math.min(NaN, 1).
        assert!(attack_strength_scale(0, f64::NAN, 0.5).is_nan());
    }

    #[test]
    fn attack_damage_multiplier_matches_vanilla_curve() {
        assert_eq!(attack_damage_multiplier(0.0), 0.2_f32);
        assert_eq!(attack_damage_multiplier(1.0), 1.0_f32);
        let half = attack_damage_multiplier(0.5);
        assert!((half - 0.4).abs() < 1e-6, "got {half}");
        let quarter = attack_damage_multiplier(0.25);
        // 0.2 + 0.0625 * 0.8 = 0.25
        assert!((quarter - 0.25).abs() < 1e-6, "got {quarter}");
        // Monotonic across the 0..=1 charge range.
        assert!(attack_damage_multiplier(0.75) > attack_damage_multiplier(0.5));
        assert!(attack_damage_multiplier(1.0) > attack_damage_multiplier(0.75));
    }

    #[test]
    fn hotbar_same_item_or_empty_does_not_reset_ticker() {
        assert!(!should_reset_attack_ticker(None, None));
        assert!(!should_reset_attack_ticker(
            Some("minecraft:diamond_sword"),
            Some("minecraft:diamond_sword")
        ));
        assert!(!should_reset_attack_ticker(Some("stone"), Some("minecraft:stone")));
        assert!(should_reset_attack_ticker(None, Some("minecraft:diamond_sword")));
        assert!(should_reset_attack_ticker(Some("minecraft:diamond_sword"), None));
        assert!(should_reset_attack_ticker(
            Some("minecraft:diamond_sword"),
            Some("minecraft:iron_sword")
        ));
    }

    #[test]
    fn sweep_gate_matches_player_attack_boundaries() {
        let eligible = |charge: f32| {
            can_sweep_attack(charge, true, false, false, true, 0.05, 0.1)
        };
        assert!(eligible(1.0));
        assert!(eligible(0.9 + 1e-6));
        // Strictly greater than 0.9: exactly 0.9 is not a full-charge sweep.
        assert!(!eligible(0.9));
        assert!(!eligible(0.89));
        // Every gate is required.
        assert!(!can_sweep_attack(1.0, false, false, false, true, 0.05, 0.1));
        assert!(!can_sweep_attack(1.0, true, true, false, true, 0.05, 0.1));
        assert!(!can_sweep_attack(1.0, true, false, true, true, 0.05, 0.1));
        assert!(!can_sweep_attack(1.0, true, false, false, false, 0.05, 0.1));
        // Horizontal movement must be strictly below player speed.
        assert!(!can_sweep_attack(1.0, true, false, false, true, 0.1, 0.1));
        assert!(can_sweep_attack(1.0, true, false, false, true, 0.099_999, 0.1));
        assert!(!can_sweep_attack(1.0, true, false, false, true, 0.2, 0.1));
        // NaN comparisons fail closed.
        assert!(!can_sweep_attack(f32::NAN, true, false, false, true, 0.05, 0.1));
        assert!(!can_sweep_attack(1.0, true, false, false, true, f64::NAN, 0.1));
        assert!(!can_sweep_attack(1.0, true, false, false, true, 0.05, f64::NAN));
    }

    #[test]
    fn sweep_target_damage_matches_player_attack_formula() {
        // Sweeping Edge ratio 0, no enchant bonus, full charge: 1 * charge.
        assert_eq!(sweep_target_damage(7.0, 0.0, 0.0, 1.0), 1.0);
        assert_eq!(sweep_target_damage(7.0, 0.0, 0.0, 0.5), 0.5);
        // (1 + 0.5 * 8 + 2) * 1 = 7.
        assert_eq!(sweep_target_damage(8.0, 0.5, 2.0, 1.0), 7.0);
        // (1 + 0.4 * 10 + 1) * 0.5 = 3.
        assert_eq!(sweep_target_damage(10.0, 0.4, 1.0, 0.5), 3.0);
        // Base damage and enchant bonus are not double-scaled by charge.
        assert_eq!(sweep_target_damage(10.0, 0.5, 0.0, 0.5), 3.0);
    }
}
