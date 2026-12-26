// SPDX-License-Identifier: LGPL-3.0-or-later

//! Vanilla 1.21.1 entity-rig parity helpers: `AgeableListModel` baby
//! transforms, the `HumanoidModel.setupAnim` swim branch, client creeper
//! swell state, and the integer hurt/death overlay clock.

pub(crate) use crate::ber_vanilla_parity::creeper_swell_scale;
use crate::ber_vanilla_parity::{
    creeper_swelling, creeper_tick_swell, creeper_white_overlay_progress, PI,
};
use crate::entity_rig::HumanoidModelPose;

/// `AgeableListModel` baby constructor parameters (model pixels / boolean).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AgeableBabyParams {
    pub scale_head: bool,
    pub baby_y_head_offset: f32,
    pub baby_z_head_offset: f32,
    pub baby_head_scale: f32,
    pub baby_body_scale: f32,
    pub body_y_offset: f32,
}

impl Default for AgeableBabyParams {
    /// `AgeableListModel()` no-arg constructor: `(false, 5, 2, 2, 2, 24)`.
    fn default() -> Self {
        Self {
            scale_head: false,
            baby_y_head_offset: 5.0,
            baby_z_head_offset: 2.0,
            baby_head_scale: 2.0,
            baby_body_scale: 2.0,
            body_y_offset: 24.0,
        }
    }
}

/// One baby vertex in rig space (feet at `y = 0`, y up). The model-space
/// `AgeableListModel.renderToBuffer` head/body pose stack mirrors into:
///
/// * head: `scale(1.5 / babyHeadScale)` when `scaleHead`, then
///   `translate(0, babyYHeadOffset/16, babyZHeadOffset/16)`;
/// * body: `scale(1 / babyBodyScale)` then
///   `translate(0, bodyYOffset/16, 0)`.
pub fn ageable_baby_point(
    is_head: bool,
    point: [f32; 3],
    baby: bool,
    params: AgeableBabyParams,
) -> [f32; 3] {
    if !baby {
        return point;
    }
    if is_head {
        let head_scale = if params.scale_head && params.baby_head_scale > 0.0 {
            1.5 / params.baby_head_scale
        } else {
            1.0
        };
        let off_y = params.baby_y_head_offset / 16.0;
        let off_z = params.baby_z_head_offset / 16.0;
        [
            point[0] * head_scale,
            1.5 - head_scale * (1.5 - point[1] + off_y),
            head_scale * (point[2] + off_z),
        ]
    } else {
        let body_scale = if params.baby_body_scale > 0.0 {
            1.0 / params.baby_body_scale
        } else {
            1.0
        };
        let off_y = params.body_y_offset / 16.0;
        [
            point[0] * body_scale,
            1.5 - body_scale * (1.5 - point[1] + off_y),
            point[2] * body_scale,
        ]
    }
}

/// `LivingEntityRenderer.render`: `walkAnimation.position(partial)` is
/// multiplied by `3.0` for babies before `EntityModel.setupAnim`.
pub fn baby_limb_swing(limb_swing: f32, baby: bool) -> f32 {
    if baby {
        limb_swing * 3.0
    } else {
        limb_swing
    }
}

/// `HumanoidModel.quadraticArmUpdate(float)`: `x*x - 65.0F*x`.
pub fn quadratic_arm_update(x: f32) -> f32 {
    x * x - 65.0 * x
}

/// `HumanoidModel.rotlerpRad(alpha, start, end)`.
pub fn rotlerp_rad(alpha: f32, start: f32, end: f32) -> f32 {
    let mut delta = (end - start) % (2.0 * PI);
    if delta < -PI {
        delta += 2.0 * PI;
    }
    if delta >= PI {
        delta -= 2.0 * PI;
    }
    start + alpha * delta
}

/// `HumanoidModel.setupAnim` offsets 852-1551: the `swimAmount > 0` branch.
#[allow(clippy::too_many_arguments)]
pub fn apply_humanoid_swim_pose(
    pose: &mut HumanoidModelPose,
    limb_swing: f32,
    swim_amount: f32,
    visually_swimming: bool,
    using_item: bool,
    right_handed: bool,
    attack_time: f32,
) {
    if swim_amount <= 0.0 {
        return;
    }
    let swim_amount = swim_amount.clamp(0.0, 1.0);
    if pose.head.rotation[0].is_finite() {
        if visually_swimming {
            pose.head.rotation[0] =
                rotlerp_rad(swim_amount, pose.head.rotation[0], -std::f32::consts::FRAC_PI_4);
        } else {
            pose.head.rotation[0] = rotlerp_rad(
                swim_amount,
                pose.head.rotation[0],
                pose.head.rotation[0],
            );
        }
    }
    let f = limb_swing % 26.0;
    let attack_arm_right = right_handed;
    let right_swim = if attack_arm_right && attack_time > 0.0 {
        0.0
    } else {
        swim_amount
    };
    let left_swim = if !attack_arm_right && attack_time > 0.0 {
        0.0
    } else {
        swim_amount
    };
    if !using_item {
        if f < 14.0 {
            pose.left_arm.rotation[0] = rotlerp_rad(left_swim, pose.left_arm.rotation[0], 0.0);
            pose.right_arm.rotation[0] =
                pose.right_arm.rotation[0] + (0.0 - pose.right_arm.rotation[0]) * right_swim;
            pose.left_arm.rotation[1] =
                rotlerp_rad(left_swim, pose.left_arm.rotation[1], PI);
            pose.right_arm.rotation[1] = pose.right_arm.rotation[1]
                + (PI - pose.right_arm.rotation[1]) * right_swim;
            let q = (1.870_796_4 * quadratic_arm_update(f)) / quadratic_arm_update(14.0);
            pose.left_arm.rotation[2] =
                rotlerp_rad(left_swim, pose.left_arm.rotation[2], PI + q);
            pose.right_arm.rotation[2] = pose.right_arm.rotation[2]
                + ((PI - q) - pose.right_arm.rotation[2]) * right_swim;
        } else if f < 22.0 {
            let t = (f - 14.0) / 8.0;
            pose.left_arm.rotation[0] = rotlerp_rad(
                left_swim,
                pose.left_arm.rotation[0],
                std::f32::consts::FRAC_PI_2 * t,
            );
            pose.right_arm.rotation[0] = pose.right_arm.rotation[0]
                + (std::f32::consts::FRAC_PI_2 * t - pose.right_arm.rotation[0]) * right_swim;
            pose.left_arm.rotation[1] =
                rotlerp_rad(left_swim, pose.left_arm.rotation[1], PI);
            pose.right_arm.rotation[1] = pose.right_arm.rotation[1]
                + (PI - pose.right_arm.rotation[1]) * right_swim;
            pose.left_arm.rotation[2] = rotlerp_rad(
                left_swim,
                pose.left_arm.rotation[2],
                5.012_389 - 1.870_796_4 * t,
            );
            pose.right_arm.rotation[2] = pose.right_arm.rotation[2]
                + ((1.270_796_3 + 1.870_796_4 * t) - pose.right_arm.rotation[2]) * right_swim;
        } else if f < 26.0 {
            let t = (f - 22.0) / 4.0;
            pose.left_arm.rotation[0] = rotlerp_rad(
                left_swim,
                pose.left_arm.rotation[0],
                std::f32::consts::FRAC_PI_2 - std::f32::consts::FRAC_PI_2 * t,
            );
            pose.right_arm.rotation[0] = pose.right_arm.rotation[0]
                + ((std::f32::consts::FRAC_PI_2
                    - std::f32::consts::FRAC_PI_2 * t)
                    - pose.right_arm.rotation[0])
                    * right_swim;
            pose.left_arm.rotation[1] =
                rotlerp_rad(left_swim, pose.left_arm.rotation[1], PI);
            pose.right_arm.rotation[1] = pose.right_arm.rotation[1]
                + (PI - pose.right_arm.rotation[1]) * right_swim;
            pose.left_arm.rotation[2] =
                rotlerp_rad(left_swim, pose.left_arm.rotation[2], PI);
            pose.right_arm.rotation[2] = pose.right_arm.rotation[2]
                + (PI - pose.right_arm.rotation[2]) * right_swim;
        }
    }
    pose.left_leg.rotation[0] = pose.left_leg.rotation[0]
        + ((0.3 * (limb_swing * 0.333_333_34 + PI).cos()) - pose.left_leg.rotation[0])
            * swim_amount;
    pose.right_leg.rotation[0] = pose.right_leg.rotation[0]
        + ((0.3 * (limb_swing * 0.333_333_34).cos()) - pose.right_leg.rotation[0]) * swim_amount;
}

/// Client-side `Creeper.swell`/`oldSwell` simulation (`0..=30`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CreeperSwellState {
    pub swell: i32,
    pub old_swell: i32,
}

impl CreeperSwellState {
    pub fn tick(&mut self, swell_dir: i32) {
        let (old, next) = creeper_tick_swell(self.swell, swell_dir);
        self.old_swell = old;
        self.swell = next;
    }

    pub fn swelling(self, partial_tick: f32) -> f32 {
        creeper_swelling(self.old_swell, self.swell, partial_tick)
    }

    pub fn scale(self, partial_tick: f32) -> [f32; 3] {
        creeper_swell_scale(self.swelling(partial_tick))
    }

    pub fn white_overlay(self, partial_tick: f32) -> f32 {
        creeper_white_overlay_progress(self.swelling(partial_tick))
    }
}

/// Integer `LivingEntity.hurtTime` / `deathTime` overlay clocks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EntityOverlayTicks {
    pub hurt_time: u32,
    pub death_time: u32,
}

impl EntityOverlayTicks {
    pub fn hurt_overlay(self) -> bool {
        self.hurt_time > 0 || self.death_time > 0
    }

    pub fn tick_death(&mut self) {
        self.death_time = (self.death_time + 1).min(20);
    }

    pub fn set_hurt(&mut self, hurt_time: u8) {
        self.hurt_time = u32::from(hurt_time);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ageable_baby_params_transform_head_and_body() {
        let p = AgeableBabyParams {
            scale_head: true,
            baby_y_head_offset: 5.0,
            baby_z_head_offset: 2.0,
            baby_head_scale: 2.0,
            baby_body_scale: 2.0,
            body_y_offset: 24.0,
        };
        let body = ageable_baby_point(false, [0.4, 1.2, 0.2], true, p);
        assert!((body[0] - 0.2).abs() < 1e-6);
        assert!((body[1] - 0.6).abs() < 1e-6);
        let head = ageable_baby_point(true, [0.0, 1.4, 0.0], true, p);
        assert!((head[1] - (1.5 - 0.75 * (1.5 - 1.4 + 0.3125))).abs() < 1e-6);
        assert!((head[2] - 0.75 * 0.125).abs() < 1e-6);
        assert_eq!(ageable_baby_point(true, [0.1, 1.0, 0.2], false, p), [0.1, 1.0, 0.2]);
    }

    #[test]
    fn baby_walk_position_is_tripled() {
        assert_eq!(baby_limb_swing(2.0, false), 2.0);
        assert_eq!(baby_limb_swing(2.0, true), 6.0);
    }

    #[test]
    fn humanoid_swim_branch_rotates_limbs() {
        let mut pose = HumanoidModelPose::default();
        pose.left_arm.rotation[0] = 0.1;
        pose.right_arm.rotation[0] = 0.2;
        pose.left_leg.rotation[0] = 0.5;
        pose.right_leg.rotation[0] = -0.5;
        apply_humanoid_swim_pose(&mut pose, 0.0, 1.0, true, false, true, 0.0);
        assert!((pose.head.rotation[0] + PI / 4.0).abs() < 1e-6);
        assert!(pose.left_arm.rotation[1].abs() > 3.0);
        assert!(pose.right_arm.rotation[1] > 3.0);
        assert!((pose.left_leg.rotation[0] - 0.3 * (PI).cos()).abs() < 0.3);
        assert_eq!(quadratic_arm_update(14.0), 14.0 * 14.0 - 65.0 * 14.0);
        assert_eq!(rotlerp_rad(0.0, 0.0, 1.0), 0.0);
    }

    #[test]
    fn creeper_and_overlay_ticks() {
        let mut state = CreeperSwellState::default();
        for _ in 0..15 {
            state.tick(1);
        }
        assert_eq!(state.old_swell, 14);
        assert_eq!(state.swell, 15);
        assert!((state.swelling(0.5) - 14.5 / 28.0).abs() < 1e-6);
        let scale = state.scale(0.0);
        assert!(scale[0] > 1.0 && scale[1] >= 1.0);
        let mut overlay = EntityOverlayTicks::default();
        assert!(!overlay.hurt_overlay());
        overlay.set_hurt(1);
        assert!(overlay.hurt_overlay());
        overlay.set_hurt(0);
        overlay.tick_death();
        assert!(overlay.hurt_overlay());
    }
}
