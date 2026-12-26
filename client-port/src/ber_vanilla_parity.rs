// SPDX-License-Identifier: LGPL-3.0-or-later

//! Pure Vanilla 1.21.1 BER / particle parity helpers.
//!
//! Every formula here is transcribed from the pinned 1.21.1 client bytecode
//! (`BeaconRenderer`, `ChestRenderer`/`ChestLidController`,
//! `ShulkerBoxRenderer`/`ShulkerBoxBlockEntity`, `BannerRenderer`,
//! `SignRenderer`, `EnchantTableRenderer`/`BookModel`, `Particle` and
//! `BreakingItemParticle`) so the mesh/staging owners stay small and the
//! parity arithmetic is unit-testable without a GPU.

use crate::ber_instancing::{BerDyeColor, BerSkullKind, VanillaBerFacing, VanillaParticleKind};

pub const TAU: f32 = std::f32::consts::TAU;
pub const PI: f32 = std::f32::consts::PI;

/// `ChestLidController` / `ShulkerBoxBlockEntity` per-tick progress step.
pub const BER_OPEN_STEP: f32 = 0.1;
/// `Creeper.maxSwell` (`cjp.<init>`: `bipush 30`).
pub const CREEPER_MAX_SWELL: i32 = 30;
/// `Creeper.getSwelling`: `(maxSwell - 2) = 28`.
pub const CREEPER_SWELL_DIVISOR: f32 = 28.0;
/// `SignRenderer.BLACK_TEXT_OUTLINE_COLOR` (`ldc -988212` = `0xFFF0EBCC`).
pub const SIGN_BLACK_GLOWING_OUTLINE: i32 = -988212;
/// `SignRenderer.getDarkColor` multiplier (`ldc2_w 0.4`).
pub const SIGN_DARK_COLOR_SCALE: f64 = 0.4;
/// `SignRenderer.TEXT_OFFSET` (standing/wall).
pub const SIGN_TEXT_OFFSET: [f32; 3] = [0.0, 0.333_333_34, 0.046_666_668];
/// `HangingSignRenderer.TEXT_OFFSET`.
pub const HANGING_SIGN_TEXT_OFFSET: [f32; 3] = [0.0, -0.32, 0.073];
/// `SignRenderer.RENDER_SCALE` / `getSignModelRenderScale` = 2/3.
pub const SIGN_MODEL_SCALE: f32 = 2.0 / 3.0;
/// `SignRenderer.getSignTextRenderScale` = 2/3, hanging = 0.9.
pub const HANGING_SIGN_MODEL_SCALE: f32 = 1.0;
pub const HANGING_SIGN_TEXT_SCALE: f32 = 0.9;
/// Wall sign model pose translate after the yaw.
pub const WALL_SIGN_OFFSET: [f32; 3] = [0.0, -0.3125, -0.4375];
/// Hanging sign model pose translate after the yaw.
pub const HANGING_SIGN_MODEL_OFFSET: [f32; 3] = [0.0, -0.3125, 0.0];
/// Standing sign board box (`x 0..1, y 0.583..1.083, z 0.458..0.542`).
pub const SIGN_BOARD_MIN: [f32; 3] = [0.0, 0.583, 0.458];
pub const SIGN_BOARD_MAX: [f32; 3] = [1.0, 1.083, 0.542];
/// Beacon glow vertex alpha `FastColor.ARGB32.color(32, color)`.
pub const BEACON_GLOW_ALPHA: u8 = 32;

/// One moving BER open animation (`ChestLidController` / `ShulkerBoxBlockEntity`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BerOpenAnimation {
    pub progress: f32,
    pub progress_old: f32,
}

impl BerOpenAnimation {
    /// Advance one 20 Hz tick toward `target_open` by `BER_OPEN_STEP`.
    pub fn tick(&mut self, target_open: bool) {
        self.progress_old = self.progress;
        if target_open {
            self.progress = (self.progress + BER_OPEN_STEP).min(1.0);
        } else {
            self.progress = (self.progress - BER_OPEN_STEP).max(0.0);
        }
    }

    /// `Mth.lerp(partial, progressOld, progress)`.
    pub fn sample(&self, partial: f32) -> f32 {
        let partial = if partial.is_finite() {
            partial.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.progress_old + (self.progress - self.progress_old) * partial
    }
}

/// `ChestRenderer.render`: `f = 1 - f; f = 1 - f*f*f; xRot = -f * PI/2`.
pub fn chest_lid_angle_rad(openness: f32) -> f32 {
    let f = if openness.is_finite() {
        openness.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let f = 1.0 - f;
    let f = 1.0 - f * f * f;
    -f * std::f32::consts::FRAC_PI_2
}

/// `ShulkerBoxRenderer.render`: `lid.setPos(0, 24.0F - progress*8.0F, 0)`.
/// Returns the block-space Y offset (`model_px / 16.0`), 0.5 blocks over the
/// full open travel.
pub fn shulker_lid_y_blocks(progress: f32) -> f32 {
    let progress = if progress.is_finite() {
        progress.clamp(0.0, 1.0)
    } else {
        0.0
    };
    (24.0 - progress * 8.0) / 16.0
}

/// `ShulkerBoxRenderer.render`: `lid.yRot = 270.0F * progress * 0.017453292F`.
pub fn shulker_lid_yaw_rad(progress: f32) -> f32 {
    let progress = if progress.is_finite() {
        progress.clamp(0.0, 1.0)
    } else {
        0.0
    };
    270.0 * progress * (PI / 180.0)
}

/// `BannerRenderer.render` sway:
/// `f = (floorMod(x*7 + y*9 + z*13 + gameTime, 100) + partial) / 100`,
/// `flag.xRot = (-0.0125 + 0.01 * cos(TAU * f)) * PI`.
pub fn banner_sway_rad(pos: [i32; 3], game_time: i64, partial_tick: f32) -> f32 {
    let partial = if partial_tick.is_finite() {
        partial_tick
    } else {
        0.0
    };
    let hash = i64::from(pos[0]) * 7 + i64::from(pos[1]) * 9 + i64::from(pos[2]) * 13;
    let wrapped = (hash + game_time).rem_euclid(100) as f32;
    let f = (wrapped + partial) / 100.0;
    (-0.0125 + 0.01 * (TAU * f).cos()) * PI
}

/// `SignRenderer.getDarkColor(SignText)`: black glowing text returns
/// `BLACK_TEXT_OUTLINE_COLOR`; otherwise each `getTextColor()` channel is
/// truncated after `* 0.4` (`(int)(channel * 0.4)`).
pub fn sign_text_render_rgb(dye: BerDyeColor, text_rgb24: Option<u32>, glowing: bool) -> [f32; 3] {
    if dye == BerDyeColor::Black && glowing {
        let argb = SIGN_BLACK_GLOWING_OUTLINE as u32;
        return [
            ((argb >> 16) & 0xff) as f32 / 255.0,
            ((argb >> 8) & 0xff) as f32 / 255.0,
            (argb & 0xff) as f32 / 255.0,
        ];
    }
    let Some(rgb) = text_rgb24 else {
        return [0.0; 3];
    };
    if glowing {
        return [
            ((rgb >> 16) & 0xff) as f32 / 255.0,
            ((rgb >> 8) & 0xff) as f32 / 255.0,
            (rgb & 0xff) as f32 / 255.0,
        ];
    }
    let channel = |shift: u32| {
        ((((rgb >> shift) & 0xff) as f64) * SIGN_DARK_COLOR_SCALE) as u32 as f32 / 255.0
    };
    [channel(16), channel(8), channel(0)]
}

/// Text pose origin (block-local, before facing yaw) for a sign face:
/// `translateSign` (model scale) + wall offset + `translateSignText` offset.
/// `back` adds the `Axis.YP.rotationDegrees(180)` before the text offset.
pub fn sign_text_origin(hanging: bool, wall: bool, back: bool) -> [f32; 3] {
    let mut origin = if hanging {
        [0.5, 0.75 * HANGING_SIGN_MODEL_SCALE, 0.5]
    } else {
        [0.5, 0.75 * SIGN_MODEL_SCALE, 0.5]
    };
    if hanging {
        origin[1] += HANGING_SIGN_MODEL_OFFSET[1];
    } else if wall {
        for i in 0..3 {
            origin[i] += WALL_SIGN_OFFSET[i];
        }
    }
    let offset = if hanging {
        HANGING_SIGN_TEXT_OFFSET
    } else {
        SIGN_TEXT_OFFSET
    };
    origin[0] += if back { -offset[0] } else { offset[0] };
    origin[1] += offset[1];
    origin[2] += if back { -offset[2] } else { offset[2] };
    origin
}

/// Fixed four-line text grid offset in font pixels (`line * lineHeight -
/// (4 * lineHeight) / 2`).
pub fn sign_text_grid_y_px(line: usize, hanging: bool) -> f32 {
    let line_height = if hanging { 9.0 } else { 10.0 };
    line as f32 * line_height - (4.0 * line_height) / 2.0
}

/// `SignRenderer.translateSignText`: `scale(0.015625 * textRenderScale)`.
pub fn sign_text_scale(hanging: bool) -> f32 {
    0.015625
        * if hanging {
            HANGING_SIGN_TEXT_SCALE
        } else {
            SIGN_MODEL_SCALE
        }
}

/// `BookModel.setupAnim` lid/page yaw and x offset:
/// `f = (sin(time * 0.02) * 0.1 + 1.25) * open`.
pub fn book_page_fold(time_ticks: f32, open: f32) -> f32 {
    ((time_ticks * 0.02).sin() * 0.1 + 1.25) * open
}

/// `CreeperRenderer.scale`: returns non-uniform `(xz, y)` scale factors.
pub fn creeper_swell_scale(swell_f: f32) -> [f32; 3] {
    let f = if swell_f.is_finite() {
        swell_f.max(0.0)
    } else {
        0.0
    };
    let f1 = 1.0 + (f * 100.0).sin() * f * 0.01;
    let fc = f.clamp(0.0, 1.0);
    let fc = fc * fc;
    let fc = fc * fc;
    let xz = (1.0 + fc * 0.4) * f1;
    let y = (1.0 + fc * 0.1) / f1;
    [xz, y, xz]
}

/// `Creeper.getWhiteOverlayProgress`: `((swell * 10) as i32) % 2 != 0`.
pub fn creeper_white_overlay_progress(swell_f: f32) -> f32 {
    let f = if swell_f.is_finite() {
        swell_f.max(0.0)
    } else {
        0.0
    };
    if ((f * 10.0) as i32).rem_euclid(2) != 0 {
        f.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// `Creeper.getSwelling(partial)`: `lerp(partial, oldSwell, swell) / 28.0`.
pub fn creeper_swelling(old_swell: i32, swell: i32, partial_tick: f32) -> f32 {
    let partial = if partial_tick.is_finite() {
        partial_tick.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let value = old_swell as f32 + (swell as f32 - old_swell as f32) * partial;
    value / CREEPER_SWELL_DIVISOR
}

/// `Creeper.tick` step: `oldSwell = swell`, then
/// `swell = clamp(swell + dir, 0, maxSwell)`. Returns `(old_swell, swell)`.
pub fn creeper_tick_swell(swell: i32, swell_dir: i32) -> (i32, i32) {
    let old = swell.clamp(0, CREEPER_MAX_SWELL);
    let next = (old + swell_dir).clamp(0, CREEPER_MAX_SWELL);
    (old, next)
}

/// `Particle.tick` speed-up predicate for the classes whose constructor sets
/// `speedUpWhenYMotionIsBlocked = true`.
pub fn particle_speed_up_when_y_blocked(kind: VanillaParticleKind) -> bool {
    use VanillaParticleKind as P;
    matches!(
        kind.canonical(),
        P::Ash
            | P::WhiteAsh
            | P::Dust
            | P::DustColorTransition
            | P::Glow
            | P::Heart
            | P::Note
            | P::Effect
            | P::InstantEffect
            | P::EntityEffect
            | P::TrialSpawnerDetectedPlayer
            | P::TrialSpawnerDetectedPlayerOminous
    )
}

/// `Particle.tick` blocked-Y velocity nudge: `if speedUp && y == yo { xd*=1.1;
/// zd*=1.1 }`.
pub fn particle_blocked_y_speed_up(vel: &mut [f64; 3], y_before: f64, y_after: f64, enabled: bool) {
    if enabled && y_after == y_before {
        vel[0] *= 1.1;
        vel[2] *= 1.1;
    }
}

/// `BreakingItemParticle` velocity chain: the base `Particle(level,x,y,z,0,0,0)`
/// jitter is multiplied by `0.1` and the spawn arguments are added.
pub fn breaking_item_velocity(base_jitter: [f64; 3], spawn_args: [f64; 3]) -> [f64; 3] {
    [
        base_jitter[0] * 0.1 + spawn_args[0],
        base_jitter[1] * 0.1 + spawn_args[1],
        base_jitter[2] * 0.1 + spawn_args[2],
    ]
}

/// `BreakingItemParticle` constructor: `gravity = 1.0F`, `quadSize /= 2.0F`,
/// `uo/vo = random.nextFloat() * 3.0F`.
pub fn breaking_item_quad_size(random_draw: f32) -> f32 {
    0.1 * (random_draw.clamp(0.0, 1.0) * 0.5 + 0.5) * 2.0 * 0.5
}

/// `BreakingItemParticle` sub-cell `uo/vo`.
pub fn breaking_item_sub_cell(u_draw: f32, v_draw: f32) -> [f32; 2] {
    [u_draw.clamp(0.0, 1.0) * 3.0, v_draw.clamp(0.0, 1.0) * 3.0]
}

/// Client-side `EnchantingTableBlockEntity.bookAnimationTick` fields.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EnchantingBookState {
    pub time: i32,
    pub flip: f32,
    pub o_flip: f32,
    pub flip_t: f32,
    pub flip_a: f32,
    pub open: f32,
    pub o_open: f32,
    pub rot: f32,
    pub o_rot: f32,
    pub t_rot: f32,
    rng: u64,
}

impl EnchantingBookState {
    pub fn seeded(pos: [i32; 3]) -> Self {
        let seed = (pos[0] as i64 as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
            ^ (pos[1] as i64 as u64).wrapping_mul(0xbf58_476d_1ce4_e5b9)
            ^ (pos[2] as i64 as u64);
        Self {
            time: 0,
            flip: 0.0,
            o_flip: 0.0,
            flip_t: 0.0,
            flip_a: 0.0,
            open: 0.0,
            o_open: 0.0,
            rot: 0.0,
            o_rot: 0.0,
            t_rot: 0.0,
            rng: seed | 1,
        }
    }

    fn next_int(&mut self, bound: i32) -> i32 {
        self.rng = self
            .rng
            .wrapping_mul(0x5de_ece6_d)
            .wrapping_add(0xb);
        let value = ((self.rng >> 24) & 0x7fff_ffff) as i32;
        if bound <= 0 {
            0
        } else {
            value % bound
        }
    }

    fn wrap_pi(value: f32) -> f32 {
        let mut wrapped = value;
        while wrapped >= PI {
            wrapped -= 2.0 * PI;
        }
        while wrapped < -PI {
            wrapped += 2.0 * PI;
        }
        wrapped
    }

    /// One `bookAnimationTick` step. `player_delta` is `nearest_player -
    /// block_center` in `(dx, dz)`, already filtered to within 3 blocks.
    pub fn tick(&mut self, player_delta: Option<[f64; 2]>) {
        self.o_open = self.open;
        self.o_rot = self.rot;
        if let Some([dx, dz]) = player_delta {
            self.t_rot = dz.atan2(dx) as f32;
            self.open += 0.1;
            let adjust = if self.open < 0.5 {
                true
            } else {
                self.next_int(40) == 0
            };
            if adjust {
                let start = self.flip_t;
                loop {
                    self.flip_t += (self.next_int(4) - self.next_int(4)) as f32;
                    if self.flip_t != start {
                        break;
                    }
                }
            }
        } else {
            self.t_rot += 0.02;
            self.open -= 0.1;
        }
        self.rot = Self::wrap_pi(self.rot);
        self.t_rot = Self::wrap_pi(self.t_rot);
        let mut delta = self.t_rot - self.rot;
        while delta >= PI {
            delta -= 2.0 * PI;
        }
        while delta < -PI {
            delta += 2.0 * PI;
        }
        self.rot += delta * 0.4;
        self.open = self.open.clamp(0.0, 1.0);
        self.time += 1;
        self.o_flip = self.flip;
        let target = ((self.flip_t - self.flip) * 0.4).clamp(-0.2, 0.2);
        self.flip_a += (target - self.flip_a) * 0.9;
        self.flip += self.flip_a;
    }

    pub fn frame_sample(&self, partial_tick: f32) -> EnchantingBookFrame {
        let partial = if partial_tick.is_finite() {
            partial_tick.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let time_ticks = self.time as f32 + partial;
        let bob_y = 0.1 * (time_ticks * 0.1).sin() + 0.01;
        let delta = Self::wrap_pi(self.rot - self.o_rot);
        let book_yaw_rad = self.o_rot + delta * partial;
        let open = self.o_open + (self.open - self.o_open) * partial;
        let flip = self.o_flip + (self.flip - self.o_flip) * partial;
        let flip_page1 = ((flip + 0.25).rem_euclid(1.0) * 1.6 - 0.3).clamp(0.0, 1.0);
        let flip_page2 = ((flip + 0.75).rem_euclid(1.0) * 1.6 - 0.3).clamp(0.0, 1.0);
        EnchantingBookFrame {
            time_ticks,
            bob_y,
            book_yaw_rad,
            open,
            flip_page1,
            flip_page2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EnchantingBookFrame {
    pub time_ticks: f32,
    pub bob_y: f32,
    pub book_yaw_rad: f32,
    pub open: f32,
    pub flip_page1: f32,
    pub flip_page2: f32,
}

/// Max pattern layers `BannerPatternLayers` renders (`i < 16`).
pub const MAX_BANNER_PATTERN_LAYERS: usize = 16;
/// Fixed inline pattern-id capacity for the `Copy` banner state.
pub const MAX_BANNER_PATTERN_ID_BYTES: usize = 64;

/// One parsed banner pattern layer carried inside the `Copy` extended state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BannerPatternLayer {
    pub dye: BerDyeColor,
    id: [u8; MAX_BANNER_PATTERN_ID_BYTES],
    id_len: u8,
}

impl BannerPatternLayer {
    pub fn new(pattern_id: &str, dye: BerDyeColor) -> Self {
        let mut id = [0u8; MAX_BANNER_PATTERN_ID_BYTES];
        let bytes = pattern_id.as_bytes();
        let len = bytes.len().min(MAX_BANNER_PATTERN_ID_BYTES);
        id[..len].copy_from_slice(&bytes[..len]);
        Self {
            dye,
            id,
            id_len: len as u8,
        }
    }

    pub fn pattern_id(&self) -> &str {
        std::str::from_utf8(&self.id[..usize::from(self.id_len)]).unwrap_or("")
    }
}

/// `RotationSegment.convertToDegrees`: `SegmentedAnglePrecision(4).toDegrees`.
pub fn rotation_segment_to_degrees(segment: u8) -> f32 {
    let angle = f32::from(segment & 0x0f) * 22.5;
    if angle >= 180.0 {
        angle - 360.0
    } else {
        angle
    }
}

/// `RotationSegment.convertToSegment(Direction)`: `get2DDataValue() << 2`.
pub fn rotation_segment_from_direction(direction: VanillaBerFacing) -> u8 {
    let data = match direction {
        VanillaBerFacing::South => 0u8,
        VanillaBerFacing::West => 1,
        VanillaBerFacing::North => 2,
        VanillaBerFacing::East => 3,
        VanillaBerFacing::Up | VanillaBerFacing::Down => return 0,
    };
    data << 2
}

/// `Direction.getOpposite()` for the horizontal directions.
pub fn opposite_horizontal_direction(direction: VanillaBerFacing) -> Option<VanillaBerFacing> {
    Some(match direction {
        VanillaBerFacing::North => VanillaBerFacing::South,
        VanillaBerFacing::South => VanillaBerFacing::North,
        VanillaBerFacing::East => VanillaBerFacing::West,
        VanillaBerFacing::West => VanillaBerFacing::East,
        VanillaBerFacing::Up | VanillaBerFacing::Down => return None,
    })
}

/// `SkullBlockRenderer.render` yaw: standing `ROTATION` is used as its segment,
/// a wall skull converts `facing.getOpposite()` to a segment first.
pub fn skull_yaw_deg(wall: bool, facing_or_rotation: u8) -> Option<f32> {
    if !wall {
        return Some(rotation_segment_to_degrees(facing_or_rotation));
    }
    let facing = VanillaBerFacing::from_two_d_data_value(i32::from(facing_or_rotation));
    let opposite = opposite_horizontal_direction(facing)?;
    Some(rotation_segment_to_degrees(rotation_segment_from_direction(opposite)))
}

/// `AbstractSkullBlock.getType()` from the skull block's serialized type token.
pub fn skull_kind_from_type_name(name: &str) -> Option<BerSkullKind> {
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    Some(match name {
        "player" | "player_head" => BerSkullKind::Player,
        "skeleton" | "skeleton_skull" => BerSkullKind::Skeleton,
        "wither_skeleton" | "wither_skeleton_skull" => BerSkullKind::WitherSkeleton,
        "zombie" | "zombie_head" => BerSkullKind::Zombie,
        "creeper" | "creeper_head" => BerSkullKind::Creeper,
        "piglin" | "piglin_head" => BerSkullKind::Piglin,
        "dragon" | "dragon_head" => BerSkullKind::EnderDragon,
        _ => return None,
    })
}

/// Wall skull facing step `(stepX, stepZ)`, recovered from
/// `facing.getOpposite().toYRot()` = `yaw_deg`.
pub fn skull_wall_step(wall: bool, yaw_deg: f32) -> [f32; 2] {
    if !wall {
        return [0.0; 2];
    }
    let angle = if yaw_deg.is_finite() {
        yaw_deg.rem_euclid(360.0)
    } else {
        0.0
    };
    match ((angle / 90.0).round() as i32) & 3 {
        0 => [0.0, -1.0],
        1 => [1.0, 0.0],
        2 => [0.0, 1.0],
        _ => [-1.0, 0.0],
    }
}

/// `SkullBlockRenderer.renderSkull`: `translate(0.5 - stepX*0.25, 0.25,
/// 0.5 - stepZ*0.25)` for wall skulls, `translate(0.5, 0, 0.5)` standing.
pub fn skull_wall_translation(wall: bool, yaw_deg: f32) -> [f32; 3] {
    if !wall {
        return [0.5, 0.0, 0.5];
    }
    let step = skull_wall_step(true, yaw_deg);
    [0.5 - step[0] * 0.25, 0.25, 0.5 - step[1] * 0.25]
}

/// Fixed-capacity ordered pattern list (`BannerPatternLayers.layers`, max 16).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BannerPatternSet {
    layers: [BannerPatternLayer; MAX_BANNER_PATTERN_LAYERS],
    len: u8,
}

impl Default for BannerPatternSet {
    fn default() -> Self {
        Self {
            layers: [BannerPatternLayer::new("", BerDyeColor::White); MAX_BANNER_PATTERN_LAYERS],
            len: 0,
        }
    }
}

impl BannerPatternSet {
    pub fn from_slice(layers: &[(String, u8)]) -> Self {
        let mut set = Self::default();
        for (pattern, dye) in layers.iter().take(MAX_BANNER_PATTERN_LAYERS) {
            let ordinal = usize::from((*dye).min(15));
            set.layers[usize::from(set.len)] =
                BannerPatternLayer::new(pattern, BerDyeColor::ALL[ordinal]);
            set.len += 1;
        }
        set
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn len(&self) -> usize {
        usize::from(self.len)
    }

    pub fn layers(&self) -> &[BannerPatternLayer] {
        &self.layers[..usize::from(self.len)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beacon_glow_alpha_is_32() {
        let glow = crate::vanilla_plus_3d::beacon_beam_glow_tint([1.0, 0.5, 0.25]);
        assert_eq!(crate::vanilla_plus_3d::quad_alpha_byte(glow), 32);
    }

    #[test]
    fn open_animation_steps_tenth_per_tick_and_lerps() {
        let mut anim = BerOpenAnimation::default();
        for _ in 0..10 {
            anim.tick(true);
        }
        assert!((anim.progress - 1.0).abs() < 1e-6);
        assert!((anim.progress_old - 0.9).abs() < 1e-5);
        assert!((anim.sample(0.5) - 0.95).abs() < 1e-5);
        for _ in 0..5 {
            anim.tick(false);
        }
        assert!((anim.progress - 0.5).abs() < 1e-5);
    }

    #[test]
    fn chest_lid_smoothstep_and_shulker_lid_match_bytecode() {
        assert_eq!(chest_lid_angle_rad(0.0), 0.0);
        assert!((chest_lid_angle_rad(1.0) + std::f32::consts::FRAC_PI_2).abs() < 1e-6);
        let mid = chest_lid_angle_rad(0.5);
        let f = 1.0 - (1.0 - 0.5f32).powi(3);
        let expected = -f * std::f32::consts::FRAC_PI_2;
        assert!((mid - expected).abs() < 1e-6);
        assert!((shulker_lid_y_blocks(0.0) - 1.5).abs() < 1e-6);
        assert!((shulker_lid_y_blocks(1.0) - 1.0).abs() < 1e-6);
        assert!((shulker_lid_yaw_rad(1.0) - 270.0_f32.to_radians()).abs() < 1e-5);
    }

    #[test]
    fn banner_sway_matches_floor_mod_formula() {
        let pos = [2, 64, -3];
        let game = 1000i64 + 7;
        let partial = 0.25;
        let f = (((7i64 + 1000 + 2 * 7 + 64 * 9 + (-3) * 13).rem_euclid(100)) as f32 + partial) / 100.0;
        let expected = (-0.0125 + 0.01 * (TAU * f).cos()) * PI;
        assert!((banner_sway_rad(pos, game, partial) - expected).abs() < 1e-6);
    }

    #[test]
    fn sign_text_grid_and_dark_color() {
        assert_eq!(sign_text_grid_y_px(0, false), -20.0);
        assert_eq!(sign_text_grid_y_px(3, false), 10.0);
        assert_eq!(sign_text_grid_y_px(0, true), -18.0);
        let black = sign_text_render_rgb(BerDyeColor::Black, Some(0), true);
        assert!((black[0] - 240.0 / 255.0).abs() < 1e-6);
        assert!((black[1] - 235.0 / 255.0).abs() < 1e-6);
        assert!((black[2] - 204.0 / 255.0).abs() < 1e-6);
        let red = sign_text_render_rgb(BerDyeColor::Red, Some(0xff0000), false);
        assert!((red[0] - (255.0_f32 * 0.4).trunc() / 255.0).abs() < 1e-6);
        assert_eq!(red[1], 0.0);
    }

    #[test]
    fn creeper_swell_scale_and_overlay() {
        let s = creeper_swell_scale(28.0 / 28.0);
        assert!(s[0] > 1.35 && s[1] < 1.15);
        assert!((creeper_white_overlay_progress(1.0) - 0.0).abs() < 1e-6);
        // 0.1 * 10 = 1 (odd) -> clamp(swell, 0, 1)
        assert!((creeper_white_overlay_progress(0.1) - 0.1).abs() < 1e-6);
        assert!((creeper_swelling(0, 14, 0.5) - 7.0 / 28.0).abs() < 1e-6);
    }

    #[test]
    fn particle_speedup_and_breaking_item_rules() {
        assert!(particle_speed_up_when_y_blocked(VanillaParticleKind::Dust));
        assert!(!particle_speed_up_when_y_blocked(VanillaParticleKind::Block));
        let mut vel = [2.0, 1.0, 3.0];
        particle_blocked_y_speed_up(&mut vel, 1.0, 1.0, true);
        assert!((vel[0] - 2.2).abs() < 1e-9);
        assert!((vel[2] - 3.3).abs() < 1e-9);
        particle_blocked_y_speed_up(&mut vel, 1.0, 1.1, true);
        assert_eq!(vel[1], 1.0);
        let v = breaking_item_velocity([1.0, 2.0, 3.0], [0.5, 0.25, -0.25]);
        assert!((v[0] - 0.6).abs() < 1e-6);
        assert!((v[1] - 0.45).abs() < 1e-6);
        assert!((v[2] - 0.05).abs() < 1e-6);
        assert!((breaking_item_quad_size(0.5) - 0.075).abs() < 1e-6);
        assert_eq!(breaking_item_sub_cell(0.5, 0.25), [1.5, 0.75]);
    }

    #[test]
    fn enchanting_book_tick_and_frame_match_bytecode() {
        let mut state = EnchantingBookState::seeded([1, 64, 2]);
        state.tick(Some([2.0, 1.0]));
        assert_eq!(state.time, 1);
        assert!((state.open - 0.1).abs() < 1e-6);
        assert!((state.t_rot - 1.0_f32.atan2(2.0)).abs() < 1e-6);
        let frame = state.frame_sample(0.5);
        assert!((frame.time_ticks - 1.5).abs() < 1e-6);
        assert!((frame.bob_y - (0.1 * 0.15_f32.sin() + 0.01)).abs() < 1e-6);
        let idle = EnchantingBookState::seeded([0, 0, 0]);
        let idle_frame = idle.frame_sample(0.0);
        assert!((idle_frame.bob_y - 0.01).abs() < 1e-6);
    }

    #[test]
    fn skull_rotation_segment_lookup_and_wall_placement_match_bytecode() {
        assert_eq!(rotation_segment_to_degrees(0), 0.0);
        assert!((rotation_segment_to_degrees(4) - 90.0).abs() < 1e-6);
        assert!((rotation_segment_to_degrees(8) + 180.0).abs() < 1e-6);
        assert!((rotation_segment_to_degrees(12) + 90.0).abs() < 1e-6);
        assert!((rotation_segment_to_degrees(15) + 22.5).abs() < 1e-6);
        assert_eq!(rotation_segment_from_direction(VanillaBerFacing::North), 8);
        assert_eq!(rotation_segment_from_direction(VanillaBerFacing::East), 12);
        assert_eq!(skull_yaw_deg(false, 6), Some(135.0));
        // Wall north: opposite south has 2D data 0 -> segment 0 -> 0°.
        assert_eq!(skull_yaw_deg(true, 2), Some(0.0));
        assert_eq!(skull_yaw_deg(true, 0), Some(-180.0));
        assert_eq!(skull_yaw_deg(true, 3), Some(90.0));
        assert_eq!(skull_yaw_deg(true, 1), Some(-90.0));
        assert_eq!(
            skull_kind_from_type_name("wither_skeleton"),
            Some(BerSkullKind::WitherSkeleton)
        );
        assert_eq!(skull_kind_from_type_name("dragon"), Some(BerSkullKind::EnderDragon));
        assert_eq!(skull_kind_from_type_name("unknown"), None);
        // Wall skull AABB placement matches SkullBlockRenderer.renderSkull.
        let north = skull_wall_translation(true, 0.0);
        assert!((north[0] - 0.5).abs() < 1e-6 && (north[1] - 0.25).abs() < 1e-6 && (north[2] - 0.75).abs() < 1e-6);
        let south = skull_wall_translation(true, -180.0);
        assert!((south[2] - 0.25).abs() < 1e-6);
        let east = skull_wall_translation(true, 90.0);
        assert!((east[0] - 0.25).abs() < 1e-6);
        let west = skull_wall_translation(true, -90.0);
        assert!((west[0] - 0.75).abs() < 1e-6);
        assert_eq!(skull_wall_translation(false, 45.0), [0.5, 0.0, 0.5]);
    }

    #[test]
    fn banner_pattern_set_preserves_order_and_dyes() {
        let set = BannerPatternSet::from_slice(&[
            ("minecraft:stripe_bottom".to_owned(), 2),
            ("minecraft:cross".to_owned(), 5),
        ]);
        assert_eq!(set.len(), 2);
        assert_eq!(set.layers()[0].pattern_id(), "minecraft:stripe_bottom");
        assert_eq!(set.layers()[0].dye, BerDyeColor::Magenta);
        assert_eq!(set.layers()[1].dye, BerDyeColor::Lime);
    }
}
