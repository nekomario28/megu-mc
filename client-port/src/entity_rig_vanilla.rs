// SPDX-License-Identifier: LGPL-3.0-or-later

//! Vanilla 1.21.1 entity-rig parity helpers: `AgeableListModel` baby
//! transforms, the `HumanoidModel.setupAnim` swim branch, client creeper
//! swell state, and the integer hurt/death overlay clock.

pub(crate) use crate::ber_vanilla_parity::creeper_swell_scale;
use crate::ber_vanilla_parity::{
    creeper_swelling, creeper_tick_swell, creeper_white_overlay_progress, PI,
};
use crate::entity_rig::{entity_eye_height, EntityRigPose, EntityRigSpec, HumanoidModelPose, PRIMED_TNT_FLASH_TINT};
use crate::model_baker::BakedModelQuad;
use crate::vanilla_plus_3d::{ExtrudedMesh, ExtrudedQuad};

/// Cardinal `BedBlock.FACING` for a sleeping entity's bed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BedDirection {
    North,
    South,
    East,
    West,
}

impl BedDirection {
    /// `Direction.get2DDataValue()` order: south 0, west 1, north 2, east 3.
    pub fn from_two_d_data_value(value: u8) -> Option<Self> {
        Some(match value {
            0 => Self::South,
            1 => Self::West,
            2 => Self::North,
            3 => Self::East,
            _ => return None,
        })
    }

    /// Parse the block-state `facing` property token.
    pub fn from_facing_name(name: &str) -> Option<Self> {
        if name.eq_ignore_ascii_case("north") {
            Some(Self::North)
        } else if name.eq_ignore_ascii_case("south") {
            Some(Self::South)
        } else if name.eq_ignore_ascii_case("east") {
            Some(Self::East)
        } else if name.eq_ignore_ascii_case("west") {
            Some(Self::West)
        } else {
            None
        }
    }

    pub fn step_x(self) -> f32 {
        match self {
            Self::East => 1.0,
            Self::West => -1.0,
            Self::North | Self::South => 0.0,
        }
    }

    pub fn step_z(self) -> f32 {
        match self {
            Self::South => 1.0,
            Self::North => -1.0,
            Self::East | Self::West => 0.0,
        }
    }

    /// `LivingEntityRenderer.sleepDirectionToRotation`.
    pub fn sleep_direction_to_rotation_deg(self) -> f32 {
        match self {
            Self::South => 90.0,
            Self::West => 0.0,
            Self::North => 270.0,
            Self::East => 180.0,
        }
    }
}

fn rotation_y_deg(deg: f32) -> [[f32; 3]; 3] {
    let (s, c) = deg.to_radians().sin_cos();
    [[c, 0.0, s], [0.0, 1.0, 0.0], [-s, 0.0, c]]
}

fn rotation_z_deg(deg: f32) -> [[f32; 3]; 3] {
    let (s, c) = deg.to_radians().sin_cos();
    [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]]
}

fn multiply_basis(a: [[f32; 3]; 3], b: [[f32; 3]; 3]) -> [[f32; 3]; 3] {
    let mut out = [[0.0; 3]; 3];
    for (i, row) in out.iter_mut().enumerate() {
        for (j, value) in row.iter_mut().enumerate() {
            *value = a[i][0] * b[0][j] + a[i][1] * b[1][j] + a[i][2] * b[2][j];
        }
    }
    out
}

/// `LivingEntityRenderer.setupRotations` sleep branch:
/// `R_y(sleepDirectionToRotation) * R_z(getFlipDegrees = 90) * R_y(270)`.
pub fn sleeping_pose_basis(bed: Option<BedDirection>, body_yaw_deg: f32) -> [[f32; 3]; 3] {
    let yaw = match bed {
        Some(direction) => direction.sleep_direction_to_rotation_deg(),
        None => body_yaw_deg,
    };
    multiply_basis(
        rotation_y_deg(yaw),
        multiply_basis(rotation_z_deg(90.0), rotation_y_deg(270.0)),
    )
}

/// `LivingEntityRenderer.render` pre-scale bed translation:
/// `(-stepX * (eyeHeight - 0.1), 0, -stepZ * (eyeHeight - 0.1))`.
pub fn sleeping_bed_translation(bed: Option<BedDirection>, eye_height: f32) -> [f32; 3] {
    let Some(direction) = bed else {
        return [0.0; 3];
    };
    let eye_height = if eye_height.is_finite() {
        eye_height
    } else {
        0.1
    };
    let offset = eye_height - 0.1;
    [-direction.step_x() * offset, 0.0, -direction.step_z() * offset]
}

/// Apply Vanilla's sleeping render transform to a finished rig mesh.
pub fn apply_sleeping_rig_pose(mesh: &mut ExtrudedMesh, spec: EntityRigSpec, pose: EntityRigPose) {
    let bed = pose.base.bed_facing;
    if !pose.sleeping && bed.is_none() {
        return;
    }
    mesh.affine(sleeping_pose_basis(bed, 0.0), [0.0; 3], [0.0; 3]);
    if bed.is_some() {
        if let Some(eye_height) = entity_eye_height(spec.entity_type_id) {
            mesh.translate(sleeping_bed_translation(bed, eye_height));
        }
    }
}

/// Vanilla entity type ids for the two block-state object renderers.
pub const FALLING_BLOCK_ENTITY_TYPE_ID: u16 = 40;
pub const PRIMED_TNT_ENTITY_TYPE_ID: u16 = 106;

/// `FallingBlockRenderer.render`'s `RenderShape.MODEL` gate: only a state with
/// baked `MODEL` quads reaches the block model tessellator.
pub fn block_render_shape_is_model(state_name: &str, baked_quad_count: Option<usize>) -> bool {
    !state_name.is_empty() && baked_quad_count.is_some_and(|count| count > 0)
}

/// First opaque pure-white texel in an RGBA atlas, as normalized center UV.
pub fn white_texel_uv(width: u32, height: u32, rgba: &[u8]) -> Option<[f32; 2]> {
    if width == 0 || height == 0 {
        return None;
    }
    for y in 0..height {
        for x in 0..width {
            let index = ((y * width + x) * 4) as usize;
            if rgba.get(index..index + 4).is_some_and(|pixel| {
                pixel[0] >= 250 && pixel[1] >= 250 && pixel[2] >= 250 && pixel[3] == 255
            }) {
                return Some([(x as f32 + 0.5) / width as f32, (y as f32 + 0.5) / height as f32]);
            }
        }
    }
    None
}

/// Pack an sRGB byte triple into the entity lane's packed-RGB tint word.
pub fn packed_block_tint(rgb: [u8; 3]) -> i32 {
    (1 << 30) | (i32::from(rgb[0]) << 16) | (i32::from(rgb[1]) << 8) | i32::from(rgb[2])
}

/// Convert baked block-model quads into a block-local `0..=1` entity mesh.
/// Each quad's sprite rect is resolved through `texture_uv`; missing sprites
/// fall back to `fallback_texel` with `fallback_rgb` so an unatlassed block is
/// still visible and its state shape survives. `white_flash` reproduces
/// `TntRenderer`'s white overlay pass.
pub fn block_state_mesh_from_baked(
    quads: &[BakedModelQuad],
    mut texture_uv: impl FnMut(&str) -> Option<[f32; 4]>,
    fallback_texel: Option<[f32; 2]>,
    fallback_rgb: Option<[u8; 3]>,
    white_flash: bool,
) -> ExtrudedMesh {
    let mut mesh = ExtrudedMesh::new();
    for quad in quads {
        if !quad.positions.iter().flatten().chain(quad.normal.iter()).all(|v| v.is_finite()) {
            continue;
        }
        let rect = texture_uv(&quad.texture);
        let mapped = rect.map(|rect| {
            quad.uv.map(|[u, v]| {
                [
                    rect[0] + (u / 16.0) * (rect[2] - rect[0]),
                    rect[1] + (v / 16.0) * (rect[3] - rect[1]),
                ]
            })
        });
        let (uv, tint) = if white_flash {
            let uv = fallback_texel.map_or_else(
                || mapped.unwrap_or_else(|| quad.uv.map(|[u, v]| [u / 16.0, v / 16.0])),
                |texel| [[texel[0], texel[1]]; 4],
            );
            (uv, PRIMED_TNT_FLASH_TINT)
        } else if let Some(uv) = mapped {
            (uv, -1)
        } else if let (Some(texel), Some(rgb)) = (fallback_texel, fallback_rgb) {
            ([[texel[0], texel[1]]; 4], packed_block_tint(rgb))
        } else {
            (quad.uv.map(|[u, v]| [u / 16.0, v / 16.0]), -1)
        };
        mesh.quads.push(ExtrudedQuad {
            positions: quad.positions,
            normal: quad.normal,
            uv,
            tint_index: tint,
        });
    }
    mesh
}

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
    #[test]
    fn sleeping_bed_direction_translation_and_rotation_match_vanilla() {
        assert_eq!(BedDirection::from_two_d_data_value(0), Some(BedDirection::South));
        assert_eq!(BedDirection::from_facing_name("west"), Some(BedDirection::West));
        assert_eq!(BedDirection::North.sleep_direction_to_rotation_deg(), 270.0);
        assert_eq!(BedDirection::East.sleep_direction_to_rotation_deg(), 180.0);
        // West bed: stepX -1 -> +x * (eyeHeight - 0.1).
        let translation = sleeping_bed_translation(Some(BedDirection::West), 1.72);
        assert!((translation[0] - 1.62).abs() < 1e-6);
        assert_eq!(translation[1], 0.0);
        assert_eq!(translation[2], 0.0);
        // North bed: stepZ -1 -> +z * (eyeHeight - 0.1).
        let north = sleeping_bed_translation(Some(BedDirection::North), 1.62);
        assert!((north[2] - 1.52).abs() < 1e-6);
        assert_eq!(sleeping_bed_translation(None, 1.62), [0.0; 3]);
        // West yaw 0: R_z(90) * R_y(270) maps local up (0,1,0) to a
        // horizontal axis; apply through the real rig mesh transform.
        let basis = sleeping_pose_basis(Some(BedDirection::West), 0.0);
        let up = [
            basis[0][0] * 0.0 + basis[0][1] * 1.0 + basis[0][2] * 0.0,
            basis[1][0] * 0.0 + basis[1][1] * 1.0 + basis[1][2] * 0.0,
            basis[2][0] * 0.0 + basis[2][1] * 1.0 + basis[2][2] * 0.0,
        ];
        assert!((up[1]).abs() < 1e-6, "sleeping body must lie horizontally: {up:?}");
        let spec = crate::entity_rig::classify_entity_rig(124).expect("zombie");
        let mut pose = EntityRigPose::from(crate::entity_rig::EntityPose::default());
        pose.sleeping = true;
        pose.base.bed_facing = Some(BedDirection::South);
        let mesh = crate::entity_rig::build_entity_rig_mesh_with_pose(spec, pose);
        assert!(!mesh.quads.is_empty());
        // North/south beds use opposite yaw axes and remain non-degenerate.
        let mut transformed = mesh;
        apply_sleeping_rig_pose(&mut transformed, spec, pose);
        assert!(!transformed.quads.is_empty());
        assert!(transformed.quads.iter().all(|q| q.positions.iter().flatten().all(|v| v.is_finite())));
    }

    #[test]
    fn white_texel_scan_picks_opaque_white_only() {
        let rgba = [0, 0, 0, 255, 255, 255, 255, 254, 255, 255, 255, 255, 0, 0, 0, 255];
        assert_eq!(white_texel_uv(2, 2, &rgba), Some([0.25, 0.75]));
        assert_eq!(white_texel_uv(0, 2, &rgba), None);
        assert_eq!(white_texel_uv(1, 1, &[255, 255, 255, 128]), None);
    }

    #[test]
    fn falling_block_render_shape_gate_and_baked_quad_mesh() {
        assert!(block_render_shape_is_model("minecraft:sand", Some(6)));
        assert!(!block_render_shape_is_model("minecraft:sand", None));
        assert!(!block_render_shape_is_model("minecraft:air", Some(0)));
        assert!(!block_render_shape_is_model("", Some(6)));
        let quad = BakedModelQuad {
            positions: [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]],
            normal: [0.0, 0.0, -1.0],
            texture: std::sync::Arc::from("minecraft:block/sand"),
            texture_id: 1,
            uv: [[0.0, 0.0], [16.0, 0.0], [16.0, 16.0], [0.0, 16.0]],
            cullface: None,
            tintindex: -1,
            shade: true,
        };
        let mesh = block_state_mesh_from_baked(
            std::slice::from_ref(&quad),
            |_| Some([0.25, 0.5, 0.5, 0.75]),
            Some([0.1, 0.2]),
            Some([200, 180, 140]),
            false,
        );
        assert_eq!(mesh.quads.len(), 1);
        assert_eq!(mesh.quads[0].uv[0], [0.25, 0.5]);
        assert_eq!(mesh.quads[0].uv[2], [0.5, 0.75]);
        assert_eq!(mesh.quads[0].tint_index, -1);
        // Missing texture uses the state's map-colour tint and fallback texel.
        let fallback = block_state_mesh_from_baked(
            std::slice::from_ref(&quad),
            |_| None,
            Some([0.1, 0.2]),
            Some([200, 180, 140]),
            false,
        );
        assert_eq!(fallback.quads[0].uv[0], [0.1, 0.2]);
        assert_eq!(fallback.quads[0].tint_index, packed_block_tint([200, 180, 140]));
        // TNT white flash overrides tint and samples the white texel.
        let flash = block_state_mesh_from_baked(
            std::slice::from_ref(&quad),
            |_| Some([0.25, 0.5, 0.5, 0.75]),
            Some([0.1, 0.2]),
            None,
            true,
        );
        assert_eq!(flash.quads[0].tint_index, PRIMED_TNT_FLASH_TINT);
        assert_eq!(flash.quads[0].uv[0], [0.1, 0.2]);
    }

}
