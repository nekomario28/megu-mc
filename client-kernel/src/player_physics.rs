// SPDX-License-Identifier: LGPL-3.0-or-later
//! A deterministic, world-independent 20 Hz player movement step.
//!
//! `pos` is the centre of the player's feet. The caller supplies the collision
//! shapes around the full swept path (including 0.6 blocks above it), the block
//! beneath the player, and a fluid-cell lookup for the current AABB and eyes.
//! All collision resolution and fluid-current calculations use the shared kernel.

use crate::physics::{collide, fluid_impulse, Aabb, FluidCell, FluidKind, FluidQuery};
use crate::Error;
use megu_core::entity_sweep::is_horizontal_collision_minor;
use megu_core::pose_ray::{movement_pose_for_state, PlayerPoseKind, PoseInput};
use std::sync::LazyLock;

const STEP_HEIGHT: f32 = 0.6;
const GRAVITY: f64 = 0.08;
const JUMP_VELOCITY: f64 = 0.42;
const VERTICAL_DRAG: f64 = 0.98;
const WATER_VERTICAL_DRAG: f64 = 0.800000011920929;
const AIR_MOVE_SPEED: f32 = 0.02;
const BASE_MOVEMENT_SPEED: f32 = 0.1;
// `LivingEntity.aiStep`: `Math.abs(vel.{x,y,z}) < 0.003` snaps tiny residual
// velocity components to zero before jumping/travel.
const MIN_MOVEMENT_DISTANCE: f64 = 0.003;
// `LivingEntity.aiStep`: `this.xxa *= 0.98F; this.zza *= 0.98F;` right before
// `travel()`, keeping straight walking at 4.317 m/s and preserving diagonal boost.
const INPUT_IMPULSE_SCALE: f32 = 0.98;
const DEG_TO_RAD: f32 = 0.017453292;
// `LivingEntity.travel`: the slower fall while the Slow Falling effect is active.
const SLOW_FALLING_GRAVITY: f64 = 0.01;
// `LivingEntity.travel`: ground drag is the raw block friction scaled by 0.91.
const GROUND_DRAG: f64 = 0.91;
// `LivingEntity.travel`: `getFrictionInfluencedSpeed` divides this by friction³.
const FRICTION_SPEED_COEFFICIENT: f32 = 0.21600002;
// `LivingEntity.handleRelativeFrictionAndCalculateMovement`: the upward velocity a
// climbable block grants on a collision, before the ground drag is applied.
const CLIMBABLE_VELOCITY: f64 = 0.2;
// `Abilities.getFlyingSpeed()` (`cmu.a()`) defaults to this float. Both the
// `LocalPlayer.aiStep` ascent impulse and `Player.getFlyingSpeed()`'s
// acceleration scale with it, so a caller that changes the ability speed (the
// creative `/fly speed` command, a mod) moves the same way vanilla does.
const DEFAULT_FLYING_SPEED: f32 = 0.05;
// `LocalPlayer.aiStep`: `deltaMovement.add(0.0, i * flyingSpeed * 3.0F, 0.0)`
// with `i` = +1 for jump, -1 for sneak, 0 for both or neither.
const FLY_VERTICAL_IMPULSE_SCALE: f32 = 3.0;
// `Player.getFlyingSpeed()`: sprinting doubles the abilities flying speed.
const FLY_SPRINT_SCALE: f32 = 2.0;
// `Player.travel` replaces the flying vertical velocity with the value the tick
// started with times 0.6, after `super.travel` has moved the player.
const FLY_VERTICAL_RETENTION: f64 = 0.6;
// `LivingEntity.getFluidJumpThreshold` bounds.
const EYE_HEIGHT_JUMP_THRESHOLD: f64 = 0.4;
// `Attributes.SNEAKING_SPEED` (`buw.z`) default. `KeyboardInput.tick` multiplies
// the raw impulses by it *before* `Entity.getInputVector` normalizes, so a
// crouched diagonal keeps the full `0.3 * sqrt(2)` length.
const SNEAKING_SPEED: f32 = 0.3;
// `Player.travel`'s swim branch: the vertical velocity is blended towards the
// look vector's y by 0.085 while diving steeply and 0.06 otherwise.
const SWIM_DIVE_THRESHOLD: f64 = -0.2;
const SWIM_DIVE_BLEND: f64 = 0.085;
const SWIM_BLEND: f64 = 0.06;
// `LivingEntity.travel`'s water branch: `getWaterSlowDown()`, the sprint
// override, the depth-strider blend target and Dolphin's Grace's flat drag.
const WATER_SLOW_DOWN: f32 = 0.8;
const WATER_SPRINT_SLOW_DOWN: f32 = 0.9;
const WATER_MOVEMENT_EFFICIENCY_SLOW_DOWN: f32 = 0.54600006;
const DOLPHINS_GRACE_SLOW_DOWN: f32 = 0.96;
// `getFluidFallingAdjustedMovement(double gravity, boolean falling, Vec3)`:
// `y - gravity / 16`, with the `-0.003` terminal frame that keeps a sinking
// entity hovering instead of accelerating without bound.
const FLUID_FALLING_DIVISOR: f64 = 16.0;
const FLUID_FALLING_PROBE: f64 = 0.005;
const FLUID_FALLING_TERMINAL: f64 = 0.003;
// Lava below the fluid-jump threshold sinks with `-gravity / 4` and no snap.
const LAVA_GRAVITY_DIVISOR: f64 = 4.0;
// The fluid branches' climb-out: a blocked horizontal move that clears `0.6`
// blocks of headroom snaps the vertical velocity to `0.3`.
const FLUID_FREE_PROBE: f64 = 0.6000000238418579;
const FLUID_FREE_LIFT: f64 = 0.30000001192092896;
// `LivingEntity.goDownInWater`: `setDeltaMovement(getDeltaMovement().add(0.0,
// -0.04F, 0.0))`, driven by `LocalPlayer.aiStep` while Shift is held in water.
const WATER_SNEAK_DESCENT: f64 = -0.03999999910593033;

// Minecraft 1.21.1's Mth.sin/cos index into a 65,536-entry float table.
// Build the same table once so movement directions use the game's float angles.
static SIN_TABLE: LazyLock<Box<[f32; 65536]>> = LazyLock::new(|| {
    Box::new(std::array::from_fn(|i| {
        ((i as f64) * std::f64::consts::TAU / 65536.0).sin() as f32
    }))
});

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SurfaceKind {
    #[default]
    Normal,
    Ice,
    PackedIce,
    BlueIce,
    Slime,
    Honey,
    SoulSand,
    Cobweb,
    Ladder,
    Vine,
    Scaffolding,
    PowderSnow,
    SweetBerryBush,
}

impl SurfaceKind {
    /// `Block.getFriction()`: the raw slipperiness. This is the value cubed by
    /// `getFrictionInfluencedSpeed` and multiplied by 0.91 for the per-tick drag.
    /// Honey blocks are slow through `speed_factor`, not through friction.
    fn friction(self) -> f32 {
        match self {
            Self::Ice | Self::PackedIce => 0.98,
            Self::BlueIce => 0.989,
            Self::Slime => 0.8,
            _ => 0.6,
        }
    }

    /// `Block.getSpeedFactor()`: `Entity.move` multiplies the horizontal movement
    /// by this after the collision step, so it damps carried velocity only.
    fn speed_factor(self) -> f64 {
        match self {
            Self::SoulSand | Self::Honey => 0.4,
            _ => 1.0,
        }
    }

    /// `Block.getJumpFactor()`: scales the 0.42 base jump impulse.
    fn jump_factor(self) -> f64 {
        match self {
            Self::Honey => 0.5,
            _ => 1.0,
        }
    }

    /// `Entity.makeStuckInBlock` multipliers applied by a block's `entityInside`:
    /// the movement is scaled per axis and the stored velocity is zeroed.
    fn stuck_multiplier(self) -> Option<[f64; 3]> {
        match self {
            Self::PowderSnow => Some([0.9, 1.5, 0.9]),
            Self::SweetBerryBush => Some([0.8, 0.75, 0.8]),
            Self::Cobweb => Some([0.25, 0.05, 0.25]),
            _ => None,
        }
    }

    fn climbable(self) -> bool {
        matches!(self, Self::Ladder | Self::Vine | Self::Scaffolding)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlayerInputState {
    pub forward: f32,
    pub strafe: f32,
    pub jump: bool,
    pub sneak: bool,
    pub sprint: bool,
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub start_elytra: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayerPhysicsState {
    pub pose: PlayerPoseKind,
    pub pos: [f64; 3],
    pub vel: [f64; 3],
    pub on_ground: bool,
    pub in_water: bool,
    pub in_lava: bool,
    pub eye_in_water: bool,
    pub swimming: bool,
    pub elytra_flying: bool,
    pub fall_distance: f32,
    pub air_supply: i32,
    pub jump_cooldown: u8,
    pub is_creative_flying: bool,
    pub ultra_warm: bool,
    /// The Slow Falling effect is active; it caps downward gravity to 0.01.
    pub slow_falling: bool,
    /// `Abilities.getFlyingSpeed()`: both the creative-flight acceleration and
    /// the `LocalPlayer.aiStep` ascent impulse scale with it, so a caller may
    /// supply the ability the player actually has instead of vanilla's default.
    pub flying_speed: f32,
    /// `Attributes.WATER_MOVEMENT_EFFICIENCY`: Depth Strider grants a third per
    /// level, so `0.0` is the unenchanted behaviour.
    pub water_movement_efficiency: f32,
    /// The Dolphin's Grace effect is active; it overrides the water drag to 0.96.
    pub dolphins_grace: bool,
    /// `Attributes.MOVEMENT_SPEED` (`0.1` vanilla default).
    pub movement_speed: f64,
    /// `Attributes.GRAVITY` (`0.08` vanilla default).
    pub gravity: f64,
    /// `Attributes.JUMP_STRENGTH` (`0.42` vanilla default).
    pub jump_strength: f64,
    /// `LivingEntity.getJumpBoostPower()`: `0.1 * (amplifier + 1)` for an
    /// active Jump Boost, else `0.0`.
    pub jump_boost_power: f64,
    /// `LocalPlayer.waterVisionTime` (`0..=600`). `LocalPlayer.getWaterVision`
    /// maps it to the underwater fog range multiplier.
    pub water_vision_time: i32,
    /// `Attributes.STEP_HEIGHT` (`0.6` vanilla default).
    pub step_height: f64,
    /// `Attributes.SNEAKING_SPEED` (`0.3` vanilla default, raised by Swift Sneak up to `1.0`).
    pub sneaking_speed: f32,
    /// Vanilla `Entity.minorHorizontalCollision`, carried forward from the last
    /// `Entity.move` (`bsr.a` bytecodes 382-406): the horizontal collision the
    /// sweep only *brushed*, i.e. `LocalPlayer.isHorizontalCollisionMinor`
    /// held. `LocalPlayer.aiStep`'s sprint-stop gate reads it, so a sprint
    /// survives contact with grass, leaves and thin corners instead of
    /// flickering off at the tick cadence.
    pub minor_horizontal_collision: bool,
}

impl Default for PlayerPhysicsState {
    fn default() -> Self {
        Self {
            pose: PlayerPoseKind::Standing,
            pos: [0.0; 3],
            vel: [0.0; 3],
            on_ground: false,
            in_water: false,
            in_lava: false,
            eye_in_water: false,
            swimming: false,
            elytra_flying: false,
            fall_distance: 0.0,
            air_supply: 300,
            jump_cooldown: 0,
            is_creative_flying: false,
            ultra_warm: false,
            slow_falling: false,
            flying_speed: DEFAULT_FLYING_SPEED,
            water_movement_efficiency: 0.0,
            dolphins_grace: false,
            movement_speed: f64::from(BASE_MOVEMENT_SPEED),
            gravity: GRAVITY,
            jump_strength: JUMP_VELOCITY,
            jump_boost_power: 0.0,
            water_vision_time: 0,
            step_height: f64::from(STEP_HEIGHT),
            sneaking_speed: SNEAKING_SPEED,
            minor_horizontal_collision: false,
        }
    }
}

impl PlayerPhysicsState {
    pub fn aabb(self) -> Aabb {
        let (min, max) = self.pose.dimensions().bounds(self.pos);
        Aabb { min, max }
    }

    fn effective_movement_speed(self) -> f32 {
        if self.movement_speed.is_finite() && self.movement_speed >= 0.0 {
            self.movement_speed as f32
        } else {
            BASE_MOVEMENT_SPEED
        }
    }

    fn effective_gravity(self) -> f64 {
        if self.gravity.is_finite() && self.gravity >= 0.0 {
            self.gravity
        } else {
            GRAVITY
        }
    }

    fn effective_jump_strength(self) -> f64 {
        if self.jump_strength.is_finite() && self.jump_strength >= 0.0 {
            self.jump_strength
        } else {
            JUMP_VELOCITY
        }
    }

    fn effective_step_height(self) -> f32 {
        if self.step_height.is_finite() && self.step_height >= 0.0 {
            self.step_height as f32
        } else {
            STEP_HEIGHT
        }
    }

    fn effective_sneaking_speed(self) -> f32 {
        if self.sneaking_speed.is_finite() && self.sneaking_speed >= 0.0 {
            self.sneaking_speed.clamp(0.0, 1.0)
        } else {
            SNEAKING_SPEED
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhysicsStepOutcome {
    pub state: PlayerPhysicsState,
    pub collided_horizontal: bool,
    pub collided_vertical: bool,
    pub stepped_up: bool,
    pub landed_fall_distance: f32,
    pub knocked_back: bool,
}

fn yaw_sin_cos(degrees: f32) -> (f64, f64) {
    let angle = degrees * DEG_TO_RAD;
    let index = ((angle * 10430.378) as i32 & 65535) as usize;
    (
        f64::from(SIN_TABLE[index]),
        f64::from(SIN_TABLE[(index + 16384) & 65535]),
    )
}

/// `Entity.getInputVector(Vec3, float, float)`: normalize diagonals, scale by
/// `amount`, then rotate the input by the float body yaw.
///
/// `strafe` is vanilla's `xxa`, which is positive to the **left**, and
/// `forward` is `zza` (`+1` walks toward the crosshair). `yaw` is the vanilla
/// body yaw in degrees (`0` faces `+Z`, `90` faces `-X`), so the rotated
/// vector is already in world space and needs no further axis swap.
///
/// This is the only owner of the input-vector rotation. Callers that carry the
/// window's right-positive lateral axis (the GPU client's mount steering) flip
/// it into `xxa` once, at the call site, instead of re-deriving the rotation
/// with the opposite sign convention.
pub fn relative_input(strafe: f32, forward: f32, amount: f32, yaw: f32) -> [f64; 3] {
    let length_sq = f64::from(strafe) * f64::from(strafe) + f64::from(forward) * f64::from(forward);
    if length_sq < 1.0e-7 {
        return [0.0; 3];
    }
    let scale = if length_sq > 1.0 {
        f64::from(amount) / length_sq.sqrt()
    } else {
        f64::from(amount)
    };
    let (sin, cos) = yaw_sin_cos(yaw);
    [
        (f64::from(strafe) * cos - f64::from(forward) * sin) * scale,
        0.0,
        (f64::from(forward) * cos + f64::from(strafe) * sin) * scale,
    ]
}

fn moved_aabb(bounds: Aabb, dx: f64, dz: f64) -> Aabb {
    Aabb {
        min: [bounds.min[0] + dx, bounds.min[1], bounds.min[2] + dz],
        max: [bounds.max[0] + dx, bounds.max[1], bounds.max[2] + dz],
    }
}

/// `AABB.move(Vec3)`: the box displaced on all three axes.
fn offset_aabb(bounds: Aabb, delta: [f64; 3]) -> Aabb {
    Aabb {
        min: std::array::from_fn(|axis| bounds.min[axis] + delta[axis]),
        max: std::array::from_fn(|axis| bounds.max[axis] + delta[axis]),
    }
}

/// `Level.noCollision(entity, box)`: no supplied shape intersects the box. This
/// is the shape half of `Entity.isFree`, which is all the kernel owns.
fn is_free(bounds: Aabb, shapes: &[Aabb]) -> bool {
    !shapes.iter().any(|shape| {
        (0..3).all(|i| bounds.min[i] + 1e-7 < shape.max[i] && bounds.max[i] - 1e-7 > shape.min[i])
    })
}

/// `Entity.calculateViewVector(xRot, yRot)`: the unit look vector, built from the
/// same 65,536-entry float table so the game's float angles are reproduced.
fn look_vector(yaw: f32, pitch: f32) -> [f64; 3] {
    let (sin_yaw, cos_yaw) = yaw_sin_cos(yaw);
    let (sin_pitch, cos_pitch) = yaw_sin_cos(pitch);
    [-sin_yaw * cos_pitch, -sin_pitch, cos_yaw * cos_pitch]
}

/// `LivingEntity.travel`'s water slow-down and `moveRelative` amount.
///
/// The depth-strider blend is the 1.21.1 `WATER_MOVEMENT_EFFICIENCY` attribute —
/// a third per Depth Strider level — which halves while the entity is airborne
/// and fades both the `0.8F` drag towards `0.54600006F` and the `0.02F` amount
/// towards the movement speed. Dolphin's Grace overrides the drag afterwards.
fn water_movement(state: &PlayerPhysicsState, sprinting: bool) -> (f32, f32) {
    let mut drag = if sprinting {
        WATER_SPRINT_SLOW_DOWN
    } else {
        WATER_SLOW_DOWN
    };
    let mut amount = AIR_MOVE_SPEED;
    let mut efficiency = state.water_movement_efficiency;
    if !state.on_ground {
        efficiency *= 0.5;
    }
    if efficiency > 0.0 {
        drag += (WATER_MOVEMENT_EFFICIENCY_SLOW_DOWN - drag) * efficiency;
        amount += (state.effective_movement_speed() - amount) * efficiency;
    }
    if state.dolphins_grace {
        drag = DOLPHINS_GRACE_SLOW_DOWN;
    }
    (drag, amount)
}

/// 1.21.1 `LivingEntity.getFluidFallingAdjustedMovement(double, boolean, Vec3)`:
/// no adjustment for zero gravity or a sprinting entity; otherwise
/// `y - gravity / 16`, with the `-0.003` terminal frame.
fn fluid_falling_adjusted(vel_y: f64, gravity: f64, falling: bool, sprinting: bool) -> f64 {
    if gravity == 0.0 || sprinting {
        return vel_y;
    }
    let adjusted = vel_y - gravity / FLUID_FALLING_DIVISOR;
    if falling
        && (vel_y - FLUID_FALLING_PROBE).abs() >= FLUID_FALLING_TERMINAL
        && adjusted.abs() < FLUID_FALLING_TERMINAL
    {
        -FLUID_FALLING_TERMINAL
    } else {
        adjusted
    }
}

/// How a branch's `Entity.move` result is turned back into the stored vertical
/// velocity, because `LivingEntity.travel` rebuilds it differently per branch.
#[derive(Clone, Copy, Debug)]
enum VerticalPost {
    /// `(delta.y - gravity) * 0.98F`: the walking and airborne branch.
    Falls,
    /// `delta.y * 0.8F`, then `getFluidFallingAdjustedMovement`.
    Fluid,
    /// `delta.y * 0.5F - gravity / 4`: lava deeper than the fluid-jump threshold.
    LavaSinks,
    /// `Player.travel`'s creative-flight `pre-move y * 0.6`.
    FlyRetains,
    /// The drag already scaled the displacement, so the stored value is the move.
    AlreadyDragged,
}

// Entity.maybeBackOffFromEdge uses 0.05-block decrements while the displaced
// box has no support at step-height below its feet. Probe using shared collide.
fn back_off_from_edge(
    bounds: Aabb,
    delta: &mut [f64; 3],
    step_height: f32,
    shapes: &[Aabb],
) -> Result<(), Error> {
    let supported = |dx, dz| -> Result<bool, Error> {
        let probe = moved_aabb(bounds, dx, dz);
        Ok(collide(
            probe,
            [0.0, -f64::from(step_height), 0.0],
            false,
            0.0,
            shapes,
        )?
        .vertical_collision_below)
    };
    let decrement = |v: f64| {
        if v.abs() <= 0.05 {
            0.0
        } else {
            v - 0.05 * v.signum()
        }
    };
    // Bounded by the maximum number of steps required by a finite velocity;
    // extremely large impulses are safely clipped to no horizontal motion.
    for _ in 0..256 {
        if supported(delta[0], 0.0)? {
            break;
        }
        delta[0] = decrement(delta[0]);
    }
    for _ in 0..256 {
        if supported(0.0, delta[2])? {
            break;
        }
        delta[2] = decrement(delta[2]);
    }
    for _ in 0..256 {
        if supported(delta[0], delta[2])? {
            return Ok(());
        }
        delta[0] = decrement(delta[0]);
        delta[2] = decrement(delta[2]);
    }
    delta[0] = 0.0;
    delta[2] = 0.0;
    Ok(())
}

/// LivingEntity.knockback. Vanilla subtracts the normalized `dx`/`dz` impulse
/// from half of the target's current horizontal velocity. Callers pass the
/// vector from the target toward the attacker to knock the target away.
pub fn apply_knockback(state: &mut PlayerPhysicsState, strength: f64, dx: f64, dz: f64) {
    if !strength.is_finite() || strength <= 0.0 || !dx.is_finite() || !dz.is_finite() {
        return;
    }
    let length = dx.hypot(dz);
    if length < 1.0e-7 || !length.is_finite() {
        return;
    }
    let x = state.vel[0] * 0.5 - strength * dx / length;
    let z = state.vel[2] * 0.5 - strength * dz / length;
    let y = if state.on_ground {
        (state.vel[1] * 0.5 + strength).min(0.4)
    } else {
        state.vel[1]
    };
    if [x, y, z].into_iter().all(f64::is_finite) {
        state.vel = [x, y, z];
    }
}

/// `FireworkRocketEntity.tick` elytra boost: each component of the stored
/// velocity becomes `v + look * 0.1 + (look * 1.5 - v) * 0.5`.
pub fn elytra_firework_boost_step(vel: [f64; 3], look: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|axis| vel[axis] + look[axis] * 0.1 + (look[axis] * 1.5 - vel[axis]) * 0.5)
}

/// `LivingEntity.handleFallFlyingCollisions`: the damage dealt when the
/// horizontal speed lost to a wall impact exceeds the 3.0 free threshold.
pub fn elytra_wall_impact_damage(speed_before: f64, speed_after: f64) -> f32 {
    ((speed_before - speed_after) * 10.0 - 3.0).max(0.0) as f32
}

/// Advance one player by one Minecraft tick, with the supplied immutable world snapshot.
/// Invalid geometry and non-finite inputs return `Error` without modifying the input state.
pub fn step_player_physics(
    mut state: PlayerPhysicsState,
    input: PlayerInputState,
    surface: SurfaceKind,
    shapes: &[Aabb],
    mut fluid_at: impl FnMut(i32, i32, i32) -> Result<FluidCell, Error>,
) -> Result<PhysicsStepOutcome, Error> {
    if !state.pos.into_iter().all(f64::is_finite)
        || !state.vel.into_iter().all(f64::is_finite)
        || !state.fall_distance.is_finite()
        || ![input.forward, input.strafe, input.yaw_deg, input.pitch_deg]
            .into_iter()
            .all(f32::is_finite)
        || ![
            state.flying_speed,
            state.water_movement_efficiency,
            state.sneaking_speed,
        ]
        .into_iter()
        .all(f32::is_finite)
        || state.flying_speed < 0.0
    {
        return Err(Error::InvalidArgument);
    }
    let forward = input.forward.clamp(-1.0, 1.0);
    let strafe = input.strafe.clamp(-1.0, 1.0);
    // `LivingEntity.aiStep` (`MIN_MOVEMENT_DISTANCE = 0.003`): snap negligible
    // velocity components to exact zero at tick entry so coasting stops cleanly.
    for v in &mut state.vel {
        if v.abs() < MIN_MOVEMENT_DISTANCE {
            *v = 0.0;
        }
    }
    let yaw = input.yaw_deg.rem_euclid(360.0);
    let pitch = input.pitch_deg.clamp(-90.0, 90.0);
    let fits = |pose: PlayerPoseKind| {
        let (min, max) = pose.dimensions().bounds(state.pos);
        is_free(Aabb { min, max }, shapes)
    };
    let was_swimming = state.swimming;
    let was_flying = state.elytra_flying;
    // `Player.updatePlayerPose` takes the flight state with the shift key: the
    // crouch pose is `isShiftKeyDown() && !abilities.flying`, so the same
    // `input.sneak` that descends a flying player must not shrink the hitbox.
    let pose_input = PoseInput {
        crouching: input.sneak,
        swimming: was_swimming,
        fall_flying: was_flying,
        abilities_flying: state.is_creative_flying,
    };
    state.pose = movement_pose_for_state(pose_input, fits);
    let (mut water, mut lava) = (
        fluid_impulse(
            state.aabb(),
            FluidQuery {
                kind: FluidKind::Water,
                ultra_warm: state.ultra_warm,
                pushed_by_fluid: true,
                is_player: true,
                velocity: state.vel,
            },
            &mut fluid_at,
        )?,
        fluid_impulse(
            state.aabb(),
            FluidQuery {
                kind: FluidKind::Lava,
                ultra_warm: state.ultra_warm,
                pushed_by_fluid: true,
                is_player: true,
                velocity: state.vel,
            },
            &mut fluid_at,
        )?,
    );
    state.in_water = water.in_fluid;
    state.in_lava = lava.in_fluid;
    let pre_eye_height = f64::from(state.pose.dimensions().eye_height);
    let pre_eye_bounds = Aabb {
        min: [
            state.pos[0] - 0.01,
            state.pos[1] + pre_eye_height - 0.01,
            state.pos[2] - 0.01,
        ],
        max: [
            state.pos[0] + 0.01,
            state.pos[1] + pre_eye_height + 0.01,
            state.pos[2] + 0.01,
        ],
    };
    state.eye_in_water = fluid_impulse(
        pre_eye_bounds,
        FluidQuery {
            kind: FluidKind::Water,
            ultra_warm: state.ultra_warm,
            pushed_by_fluid: false,
            is_player: true,
            velocity: state.vel,
        },
        &mut fluid_at,
    )?
    .in_fluid;
    if !state.in_water && !state.in_lava && !state.on_ground && input.start_elytra {
        state.elytra_flying = true;
    }
    if state.on_ground || state.in_water || state.in_lava || state.is_creative_flying {
        state.elytra_flying = false;
    }
    // Vanilla 1.21.1 `Player.updateSwimming` / `Entity.updateSwimming`:
    // flying clears swimming; continuing requires sprinting while in water
    // (even when grazing the seabed); entering requires sprinting while
    // submerged (`isUnderWater()` / `eye_in_water`) and in water.
    state.swimming = if state.is_creative_flying {
        false
    } else if was_swimming {
        input.sprint && state.in_water
    } else {
        input.sprint && state.in_water && state.eye_in_water
    };

    if state.swimming != was_swimming || state.elytra_flying != was_flying {
        state.pose = movement_pose_for_state(
            PoseInput {
                swimming: state.swimming,
                fall_flying: state.elytra_flying,
                ..pose_input
            },
            fits,
        );
        let new_bounds = state.aabb();
        water = fluid_impulse(
            new_bounds,
            FluidQuery {
                kind: FluidKind::Water,
                ultra_warm: state.ultra_warm,
                pushed_by_fluid: true,
                is_player: true,
                velocity: state.vel,
            },
            &mut fluid_at,
        )?;
        lava = fluid_impulse(
            new_bounds,
            FluidQuery {
                kind: FluidKind::Lava,
                ultra_warm: state.ultra_warm,
                pushed_by_fluid: true,
                is_player: true,
                velocity: state.vel,
            },
            &mut fluid_at,
        )?;
        state.in_water = water.in_fluid;
        state.in_lava = lava.in_fluid;
        let post_eye_height = f64::from(state.pose.dimensions().eye_height);
        let post_eye_bounds = Aabb {
            min: [
                state.pos[0] - 0.01,
                state.pos[1] + post_eye_height - 0.01,
                state.pos[2] - 0.01,
            ],
            max: [
                state.pos[0] + 0.01,
                state.pos[1] + post_eye_height + 0.01,
                state.pos[2] + 0.01,
            ],
        };
        state.eye_in_water = fluid_impulse(
            post_eye_bounds,
            FluidQuery {
                kind: FluidKind::Water,
                ultra_warm: state.ultra_warm,
                pushed_by_fluid: false,
                is_player: true,
                velocity: state.vel,
            },
            &mut fluid_at,
        )?
        .in_fluid;
    }
    // `KeyboardInput.tick` multiplies the raw impulses by
    // `Attributes.SNEAKING_SPEED` when `LocalPlayer.isMovingSlowly()`
    // (`isCrouching() || isVisuallyCrawling()`) *before* `Entity.getInputVector`
    // normalizes, so a crouched diagonal keeps its full `speed * sqrt(2)`
    // length, creative-flight Shift descent keeps full horizontal speed, and
    // crawling under a 1-block gap slows down even when Shift is released.
    let is_moving_slowly = state.pose == PlayerPoseKind::Crouching
        || (state.pose == PlayerPoseKind::Swimming && !state.swimming);
    let (forward, strafe) = if is_moving_slowly {
        let sneak_scale = state.effective_sneaking_speed();
        (forward * sneak_scale, strafe * sneak_scale)
    } else {
        (forward, strafe)
    };
    // `LivingEntity.aiStep`: `this.xxa *= 0.98F; this.zza *= 0.98F;` runs after
    // `KeyboardInput.tick` (sneaking speed) and right before `travel()`.
    let (forward, strafe) = (forward * INPUT_IMPULSE_SCALE, strafe * INPUT_IMPULSE_SCALE);
    let bounds = state.aabb();
    let eye_height = f64::from(state.pose.dimensions().eye_height);
    // `LivingEntity.getFluidJumpThreshold` collapses to zero for poses whose eyes
    // sit below the 0.4 bound; every moving pose is at or above it (standing 1.62,
    // crouching 1.27, swimming 0.4), so the threshold is 0.4 in practice.
    let fluid_jump_threshold = if eye_height < EYE_HEIGHT_JUMP_THRESHOLD {
        0.0
    } else {
        EYE_HEIGHT_JUMP_THRESHOLD
    };
    if state.eye_in_water && !state.is_creative_flying {
        state.air_supply = state.air_supply.saturating_sub(1).max(0);
    } else {
        state.air_supply = state.air_supply.saturating_add(4).min(300);
    }

    state.jump_cooldown = state.jump_cooldown.saturating_sub(1);
    for axis in 0..3 {
        state.vel[axis] += water.push[axis] + lava.push[axis];
    }
    let was_grounded = state.on_ground;

    if input.jump {
        // Vanilla 1.21.1 `LivingEntity.aiStep`: standing on the ground in
        // shallow fluid (`fluidHeight <= getFluidJumpThreshold()`) performs a
        // normal ground jump instead of only adding the +0.04 swim impulse.
        let deep_water =
            state.in_water && (!state.on_ground || water.max_height > fluid_jump_threshold);
        let deep_lava =
            state.in_lava && (!state.on_ground || lava.max_height > fluid_jump_threshold);
        if deep_water || deep_lava {
            state.vel[1] += 0.04;
        } else if state.on_ground && state.jump_cooldown == 0 && !state.is_creative_flying {
            state.vel[1] =
                state.effective_jump_strength() * surface.jump_factor() + state.jump_boost_power;
            if input.sprint {
                let (sin, cos) = yaw_sin_cos(yaw);
                state.vel[0] -= sin * 0.2;
                state.vel[2] += cos * 0.2;
            }
            state.jump_cooldown = 10;
        }
    } else {
        state.jump_cooldown = 0;
    }

    // `LocalPlayer.aiStep`: `if (isInWater() && input.shiftKeyDown &&
    // isAffectedByFluids()) goDownInWater();`. `LivingEntity.goDownInWater`
    // only adds the impulse, so a held Shift sinks smoothly at -0.04 a tick
    // instead of leaving the player neutrally buoyant. The kernel carries no
    // spectator or passenger state, so `isAffectedByFluids()` is plain
    // "not flying": a creative-flying player already descends through the
    // flight impulse above and `Player.travel` rewrites the vertical velocity
    // from it afterwards.
    if state.in_water && input.sneak && !state.is_creative_flying {
        state.vel[1] += WATER_SNEAK_DESCENT;
    }

    let climbing = surface.climbable() && !state.elytra_flying;
    if climbing {
        state.vel[0] = state.vel[0].clamp(-0.15, 0.15);
        state.vel[2] = state.vel[2].clamp(-0.15, 0.15);
        state.vel[1] = state.vel[1].max(-0.15);
        if input.sneak && surface != SurfaceKind::Scaffolding {
            state.vel[1] = state.vel[1].max(0.0);
        }
        if input.jump {
            state.vel[1] = state.vel[1].max(CLIMBABLE_VELOCITY);
        }
        state.fall_distance = 0.0;
    }

    // `makeStuckInBlock` is consumed by the next `Entity.move`: the displacement is
    // scaled per axis and the stored velocity is dropped to zero.
    let stuck = surface.stuck_multiplier();
    if stuck.is_some() {
        state.fall_distance = 0.0;
    } else if surface == SurfaceKind::Honey && state.vel[1] < -0.05 {
        state.vel[1] = -0.05;
    }

    // `Player.travel`'s swim branch: a swimming player steers the vertical
    // velocity towards the look vector's y, but only while the block above the
    // feet holds fluid — looking up in open water keeps the last velocity so the
    // player coasts out of the surface instead of stalling inside it.
    if state.swimming {
        let look_y = look_vector(yaw, pitch)[1];
        let cell = |v: f64| i32::try_from(v.floor() as i64).ok();
        let head_in_fluid = match (
            cell(state.pos[0]),
            cell(state.pos[1] + 1.0 - 0.1),
            cell(state.pos[2]),
        ) {
            (Some(x), Some(y), Some(z)) => fluid_at(x, y, z)?.kind.is_some(),
            _ => false,
        };
        if look_y <= 0.0 || input.jump || head_in_fluid {
            // `d1` blends harder through a steep dive; both bounds are doubles.
            let blend = if look_y < SWIM_DIVE_THRESHOLD {
                SWIM_DIVE_BLEND
            } else {
                SWIM_BLEND
            };
            state.vel[1] += (look_y - state.vel[1]) * blend;
        }
    }

    // `LivingEntity.travel` samples `deltaMovement.y <= 0` once, at branch
    // entry, and both the Slow Falling cap and the fluid adjustment read it.
    let falling = state.vel[1] <= 0.0;
    let base_gravity = state.effective_gravity();
    let base_movement_speed = state.effective_movement_speed();
    let step_height = state.effective_step_height();
    let gravity = if state.slow_falling && falling {
        base_gravity.min(SLOW_FALLING_GRAVITY)
    } else {
        base_gravity
    };
    let mut delta = state.vel;
    if state.is_creative_flying {
        // `LocalPlayer.aiStep` adds the ascent/descent impulse to the velocity
        // the tick starts with; `Player.travel` keeps 0.6 of the pre-move y.
        let impulse = f64::from(state.flying_speed * FLY_VERTICAL_IMPULSE_SCALE);
        delta[1] += match (input.jump, input.sneak) {
            (true, false) => impulse,
            (false, true) => -impulse,
            _ => 0.0,
        };
    }
    let in_fluid = state.in_water || state.in_lava;
    let (horizontal_drag, vertical_drag, vertical_post) =
        if state.is_creative_flying && !in_fluid {
        // `Player.getFlyingSpeed` is `Abilities.getFlyingSpeed` in the air,
        // doubled while sprinting. `getFrictionInfluencedSpeed` keeps the walking
        // acceleration while the flying player still touches the ground, where
        // `travel` also drags by the block friction instead of the flat 0.91.
        let friction = surface.friction();
        let (amount, horizontal_drag) = if state.on_ground {
            // On the ground `getFrictionInfluencedSpeed` still returns the walking
            // acceleration, sprint modifier included, and `travel` drags by the
            // block friction instead of the flat 0.91.
            let mut speed = base_movement_speed
                * (FRICTION_SPEED_COEFFICIENT / (friction * friction * friction));
            if input.sprint {
                speed *= 1.3;
            }
            (
                speed,
                f64::from(friction) * GROUND_DRAG * surface.speed_factor(),
            )
        } else {
            let sprint = if input.sprint { FLY_SPRINT_SCALE } else { 1.0 };
            (state.flying_speed * sprint, GROUND_DRAG)
        };
        let horizontal = relative_input(strafe, forward, amount, yaw);
        delta[0] += horizontal[0];
        delta[2] += horizontal[2];
        (
            horizontal_drag,
            FLY_VERTICAL_RETENTION,
            VerticalPost::FlyRetains,
        )
    } else if state.elytra_flying {
        // `Entity.limitFallDistance` runs before the glide math: a shallow
        // glide caps the stored fall distance at 1.0, while a steep dive
        // (starting below -0.5 blocks/tick) keeps accumulating it.
        if state.vel[1] > -0.5 && state.fall_distance > 1.0 {
            state.fall_distance = 1.0;
        }
        // LivingEntity.travel uses the float pitch in radians, Math.cos for
        // lift and Mth.sin/cos for the direction from Entity.getLookAngle.
        let pitch_radians = pitch * DEG_TO_RAD;
        let (sin_yaw, cos_yaw) = yaw_sin_cos(yaw);
        let (sin_pitch, cos_pitch) = yaw_sin_cos(pitch);
        let look_x = -sin_yaw * cos_pitch;
        let look_y = -sin_pitch;
        let look_z = cos_yaw * cos_pitch;
        // `i` is the horizontal part of the look vector and drives the dive
        // and steering projections; `k` is the full 3D length of the unit look
        // vector and scales the lift, so steep dives are not under-scaled.
        let look_horiz_len = look_x.hypot(look_z);
        let look_len_3d = (look_x * look_x + look_y * look_y + look_z * look_z).sqrt();
        let horizontal_velocity = state.vel[0].hypot(state.vel[2]);
        let lift = f64::from(pitch_radians).cos().powi(2) * (look_len_3d / 0.4).min(1.0);
        delta[1] += gravity * (-1.0 + lift * 0.75);
        if delta[1] < 0.0 && look_horiz_len > 0.0 {
            let d = delta[1] * -0.1 * lift;
            delta[0] += look_x * d / look_horiz_len;
            delta[1] += d;
            delta[2] += look_z * d / look_horiz_len;
        }
        if pitch_radians < 0.0 && look_horiz_len > 0.0 {
            let d = horizontal_velocity * -sin_pitch * 0.04;
            delta[0] -= look_x * d / look_horiz_len;
            delta[1] += d * 3.2;
            delta[2] -= look_z * d / look_horiz_len;
        }
        if look_horiz_len > 0.0 {
            delta[0] += (look_x / look_horiz_len * horizontal_velocity - delta[0]) * 0.1;
            delta[2] += (look_z / look_horiz_len * horizontal_velocity - delta[2]) * 0.1;
        }
        // `LivingEntity.travel` multiplies the glide vector by (0.99, 0.98, 0.99)
        // *before* `Entity.move`, so the sweep, the step-up probe and the stored
        // velocity all see the dragged displacement; there is no second drag.
        delta[0] *= f64::from(0.99f32);
        delta[1] *= f64::from(0.98f32);
        delta[2] *= f64::from(0.99f32);
        (1.0, 1.0, VerticalPost::AlreadyDragged)
    } else if in_fluid {
        let (amount, drag, vertical_drag, vertical_post) = if state.in_water {
            let (drag, amount) = water_movement(&state, input.sprint);
            (amount, drag, WATER_VERTICAL_DRAG, VerticalPost::Fluid)
        } else if lava.max_height <= fluid_jump_threshold {
            // Shallow lava reuses the water vertical drag and the fluid snap.
            (
                AIR_MOVE_SPEED,
                0.5,
                WATER_VERTICAL_DRAG,
                VerticalPost::Fluid,
            )
        } else {
            (AIR_MOVE_SPEED, 0.5, 0.5, VerticalPost::LavaSinks)
        };
        let horizontal = relative_input(strafe, forward, amount, yaw);
        delta[0] += horizontal[0];
        delta[2] += horizontal[2];
        if state.is_creative_flying {
            // `Player.travel`'s flight override: super.travel moves the player,
            // then the pre-move y is retained at 0.6 and fall distance resets.
            (
                f64::from(drag),
                FLY_VERTICAL_RETENTION,
                VerticalPost::FlyRetains,
            )
        } else {
            (f64::from(drag), vertical_drag, vertical_post)
        }
    } else {
        // `LivingEntity.travel` separates two frictions that used to be conflated:
        // the raw block friction `f` feeds the acceleration, while `f * 0.91` is the
        // per-tick drag applied afterwards. Cubing the drag made the walk 32.7% fast.
        let friction = surface.friction();
        let horizontal_drag = (if state.on_ground {
            f64::from(friction) * GROUND_DRAG
        } else {
            GROUND_DRAG
        }) * surface.speed_factor();
        let mut speed = if state.on_ground {
            base_movement_speed
                * (FRICTION_SPEED_COEFFICIENT / (friction * friction * friction))
        } else {
            AIR_MOVE_SPEED
        };
        if input.sprint {
            speed *= 1.3;
        }
        let horizontal = relative_input(strafe, forward, speed, yaw);
        delta[0] += horizontal[0];
        delta[2] += horizontal[2];
        (horizontal_drag, VERTICAL_DRAG, VerticalPost::Falls)
    };
    // `Player.travel` samples this before `super.travel`, so the flying branch's
    // 0.6 retention carries the pre-move value and ignores whatever the collision
    // sweep or a stuck block did to the y axis.
    let pre_move_vertical = delta[1];

    if was_grounded && input.sneak && !state.in_water && !state.in_lava && !state.is_creative_flying
    {
        back_off_from_edge(bounds, &mut delta, step_height, shapes)?;
    }

    // `Entity.move` consumes the stuck multiplier before the collision sweep, so
    // the displacement shrinks and the stored velocity is dropped below.
    if let Some(multiplier) = stuck {
        for axis in 0..3 {
            delta[axis] *= multiplier[axis];
        }
    }

    // `Entity.collide` gates the step-up on `maxUpStep() > 0`, which is the
    // player's `STEP_HEIGHT` attribute whether or not they are gliding, so an
    // elytra flight steps up a slab like a walk does.
    let col = collide(bounds, delta, was_grounded, step_height, shapes)?;
    // `Entity.move` (`bsr.a` bytecodes 382-406) stamps `minorHorizontalCollision`
    // from the achieved movement, so the flag describes this sweep. The input
    // heading is `Entity.getInputVector`'s world-space rotation of
    // `this.xxa`/`this.zza` at unit speed — the same vector `delta` was built
    // from, so the comparison is pure heading.
    let desired_horizontal = relative_input(strafe, forward, 1.0, yaw);
    state.minor_horizontal_collision = col.horizontal_collision
        && is_horizontal_collision_minor(
            [desired_horizontal[0], desired_horizontal[2]],
            [col.delta[0], col.delta[2]],
        );
    for axis in 0..3 {
        state.pos[axis] += col.delta[axis];
    }
    // An initial grounded snapshot can have zero vertical velocity. Preserve
    // support on that one tick; the next tick has vanilla's -0.0784 residue.
    let standing_on_support = was_grounded && delta[1] == 0.0 && {
        collide(
            state.aabb(),
            [0.0, -f64::from(step_height), 0.0],
            false,
            0.0,
            shapes,
        )?
        .vertical_collision_below
    };
    state.on_ground = col.vertical_collision_below || standing_on_support;
    // `Entity.move` calls `Block.updateEntityAfterFallOn` on vertical ground
    // contact before `LivingEntity.travel` applies gravity/drag. For
    // `SlimeBlock`, a non-sneaking downward impact negates `delta.y` instead of
    // zeroing it; standing gravity residue (`-0.0784`) still becomes negative
    // after `(0.0784 - 0.08) * 0.98`, so grounded walking does not bounce.
    let slime_bounce = col.vertical_collision_below
        && surface == SurfaceKind::Slime
        && !input.sneak
        && pre_move_vertical < 0.0;
    if col.vertical_collision {
        delta[1] = if slime_bounce {
            -pre_move_vertical
        } else {
            0.0
        };
    }
    // `Entity.move` zeroes the stored velocity for a stuck block, and the climbable
    // rule runs on top of that afterwards, matching vanilla's order.
    if stuck.is_some() {
        delta = [0.0; 3];
    }
    // `handleRelativeFrictionAndCalculateMovement`: a climbable sets 0.2 when
    // pushing horizontally or jumping, never on mere vertical contact.
    if climbing
        && (col.horizontal_collision || (!state.in_water && !state.in_lava && input.jump))
    {
        delta[1] = CLIMBABLE_VELOCITY;
    }
    state.vel[0] = if col.delta[0] != delta[0] {
        0.0
    } else {
        delta[0] * horizontal_drag
    };
    state.vel[2] = if col.delta[2] != delta[2] {
        0.0
    } else {
        delta[2] * horizontal_drag
    };
    state.vel[1] = match vertical_post {
        VerticalPost::Falls => (delta[1] - gravity) * vertical_drag,
        VerticalPost::Fluid => {
            fluid_falling_adjusted(delta[1] * vertical_drag, gravity, falling, input.sprint)
        }
        VerticalPost::LavaSinks => delta[1] * vertical_drag - gravity / LAVA_GRAVITY_DIVISOR,
        VerticalPost::FlyRetains => pre_move_vertical * vertical_drag,
        VerticalPost::AlreadyDragged => delta[1],
    };
    // `LivingEntity.travel`'s fluid branches: a blocked horizontal move that
    // clears 0.6 blocks of headroom snaps the vertical velocity to 0.3 so the
    // player climbs out of the water instead of sticking to the wall. A flying
    // player's `Player.travel` override rewrites this value afterwards.
    if (state.in_water || state.in_lava) && !state.is_creative_flying && col.horizontal_collision {
        let probe = offset_aabb(
            state.aabb(),
            [
                state.vel[0],
                state.vel[1] + FLUID_FREE_PROBE - col.delta[1],
                state.vel[2],
            ],
        );
        if is_free(probe, shapes) {
            state.vel[1] = FLUID_FREE_LIFT;
        }
    }

    let mut landed_fall_distance = 0.0;
    if state.on_ground && !was_grounded && !(surface == SurfaceKind::Slime && !input.sneak) {
        landed_fall_distance = state.fall_distance;
    }
    // Gliding no longer zeroes the fall distance here: `Entity.fall` only
    // accumulates on descent and `limitFallDistance` already capped shallow
    // glides at 1.0, so a steep dive keeps real fall damage on landing. An
    // upward glide step leaves the stored distance untouched like vanilla.
    if state.on_ground
        || state.in_water
        || state.in_lava
        || state.is_creative_flying
        || climbing
        || stuck.is_some()
    {
        state.fall_distance = 0.0;
    } else if col.delta[1] < 0.0 {
        state.fall_distance += (-col.delta[1]) as f32;
    } else if col.delta[1] > 0.0 && !state.elytra_flying {
        state.fall_distance = 0.0;
    }
    if state.on_ground && state.elytra_flying {
        state.elytra_flying = false;
    }
    if !state.pos.into_iter().all(f64::is_finite)
        || !state.vel.into_iter().all(f64::is_finite)
        || !state.fall_distance.is_finite()
    {
        return Err(Error::OutOfRange);
    }
    Ok(PhysicsStepOutcome {
        state,
        collided_horizontal: col.horizontal_collision,
        collided_vertical: col.vertical_collision,
        stepped_up: col.stepped_up,
        landed_fall_distance,
        knocked_back: false,
    })
}

#[cfg(test)]
mod water_sneak_tests {
    use super::*;

    /// A still water column: every cell the submerged box reads holds water
    /// with no flow, so `in_water` is true and no fluid push contaminates the
    /// vertical comparison.
    fn submerged(_: i32, y: i32, _: i32) -> Result<FluidCell, Error> {
        Ok(if (58..=68).contains(&y) {
            FluidCell {
                kind: Some(FluidKind::Water),
                amount: 8,
                ..Default::default()
            }
        } else {
            FluidCell::default()
        })
    }

    fn tick(state: PlayerPhysicsState, sneak: bool) -> PhysicsStepOutcome {
        step_player_physics(
            state,
            PlayerInputState {
                sneak,
                ..Default::default()
            },
            SurfaceKind::Normal,
            &[],
            submerged,
        )
        .expect("underwater tick")
    }

    /// Neutrally buoyant: no ground, no shapes, water around the full box.
    fn floating() -> PlayerPhysicsState {
        PlayerPhysicsState {
            pos: [0.0, 63.0, 0.0],
            ..Default::default()
        }
    }

    /// `LocalPlayer.aiStep` runs `goDownInWater()` on Shift while in water, and
    /// `LivingEntity.goDownInWater` only *adds* `-0.04F` to the velocity. The
    /// tick therefore descends by `-0.04 * 0.8` more than the Shift-free tick,
    /// exactly the extra the fluid branch's vertical drag leaves of it.
    #[test]
    fn held_sneak_in_water_adds_the_vanilla_go_down_in_water_impulse() {
        let neutral = tick(floating(), false);
        let sinking = tick(floating(), true);
        assert!(neutral.state.in_water, "the fixture tick is submerged");
        let gap = sinking.state.vel[1] - neutral.state.vel[1];
        let expected = WATER_SNEAK_DESCENT * WATER_VERTICAL_DRAG;
        assert!(
            (gap - expected).abs() < 1e-9,
            "expected the -0.04 impulse at the 0.8 water drag ({expected}), got {gap}"
        );
        assert!(
            sinking.state.pos[1] < neutral.state.pos[1],
            "Shift must sink below the buoyant tick: {} vs {}",
            sinking.state.pos[1],
            neutral.state.pos[1]
        );
    }

    /// The impulse accumulates because it is added to the velocity the tick
    /// starts with, so a held Shift keeps sinking while the Shift-free tick
    /// settles at a slow drift: `v = 0.8 * (v - 0.04) - gravity / 16`.
    #[test]
    fn held_sneak_keeps_sinking_while_neutral_buoyancy_only_drifts() {
        let mut sinking = floating();
        let mut drifting = floating();
        for _ in 0..10 {
            sinking = tick(sinking, true).state;
            drifting = tick(drifting, false).state;
        }
        assert!(
            sinking.vel[1] < drifting.vel[1],
            "held Shift must keep a more negative vertical velocity: {} vs {}",
            sinking.vel[1],
            drifting.vel[1]
        );
        assert!(
            sinking.pos[1] < drifting.pos[1] - 0.3,
            "ten ticks of Shift sink much further than buoyancy drift: {} vs {}",
            sinking.pos[1],
            drifting.pos[1]
        );
    }

    /// `isAffectedByFluids()` excludes a flying player from the fluid path:
    /// creative Shift descent is `Player.travel`'s retained flight impulse, so
    /// the `-0.04` must not be added on top of it.
    #[test]
    fn creative_flight_shift_descent_skips_the_water_impulse() {
        let flying = PlayerPhysicsState {
            is_creative_flying: true,
            ..floating()
        };
        let descend = tick(flying, true);
        let level = tick(flying, false);
        let impulse = f64::from(DEFAULT_FLYING_SPEED * FLY_VERTICAL_IMPULSE_SCALE);
        // The Shift gap is exactly the retained flight impulse: a water impulse
        // on top would widen it by another `-0.04 * 0.6`.
        let gap = descend.state.vel[1] - level.state.vel[1];
        assert!(
            (gap - (-impulse * FLY_VERTICAL_RETENTION)).abs() < 1e-9,
            "flying Shift descent keeps only the flight impulse ({gap} for {impulse})"
        );
        assert!(
            descend.state.pos[1] < level.state.pos[1],
            "flying Shift still descends: {} vs {}",
            descend.state.pos[1],
            level.state.pos[1]
        );
    }
}

#[cfg(test)]
mod pose_tests {
    use super::*;

    #[test]
    fn w19_player_physics_respects_custom_gravity_jump_speed_and_step_height() {
        let floor = vec![Aabb {
            min: [-10.0, 0.0, -10.0],
            max: [10.0, 1.0, 10.0],
        }];
        let mut fast = PlayerPhysicsState {
            pos: [0.0, 1.0, 0.0],
            on_ground: true,
            movement_speed: 0.2,
            gravity: 0.04,
            jump_strength: 0.65,
            step_height: 1.0,
            ..PlayerPhysicsState::default()
        };
        let input = PlayerInputState {
            forward: 1.0,
            jump: true,
            ..PlayerInputState::default()
        };
        let out = step_player_physics(
            fast,
            input,
            SurfaceKind::Normal,
            &floor,
            |_, _, _| Ok(FluidCell::default()),
        )
        .unwrap();
        assert!((out.state.pos[1] - 1.65).abs() < 1e-6, "pos y = {}", out.state.pos[1]);
        assert!(out.state.vel[1] > 0.55, "vel y = {}", out.state.vel[1]);
        assert!(out.state.pos[2] > 0.15, "doubled movement_speed advances faster: {}", out.state.pos[2]);

        let mut with_ledge = floor;
        with_ledge.push(Aabb {
            min: [-2.0, 1.0, 0.35],
            max: [2.0, 2.0, 2.0],
        });
        fast.vel = [0.0; 3];
        let step_out = step_player_physics(
            fast,
            PlayerInputState {
                forward: 1.0,
                ..PlayerInputState::default()
            },
            SurfaceKind::Normal,
            &with_ledge,
            |_, _, _| Ok(FluidCell::default()),
        )
        .unwrap();
        assert!((step_out.state.pos[1] - 2.0).abs() < 1e-6, "stepped onto 1.0-high ledge: {}", step_out.state.pos[1]);
    }

    #[test]
    fn release_under_slab_keeps_low_pose_until_headroom_opens() {
        let mut state = PlayerPhysicsState {
            on_ground: true,
            ..Default::default()
        };
        for (height, sneak, expected) in [
            (0.75, false, PlayerPoseKind::Swimming),
            (1.5, true, PlayerPoseKind::Crouching),
            (1.5, false, PlayerPoseKind::Crouching),
            (2.0, false, PlayerPoseKind::Standing),
        ] {
            state.pos = [0.0; 3];
            state.vel = [0.0; 3];
            let shapes = [Aabb {
                min: [-1.0, height, -1.0],
                max: [1.0, 3.0, 1.0],
            }];
            state = step_player_physics(
                state,
                PlayerInputState {
                    sneak,
                    ..Default::default()
                },
                SurfaceKind::Normal,
                &shapes,
                |_, _, _| Ok(FluidCell::default()),
            )
            .unwrap()
            .state;
            assert_eq!(state.pose, expected);
            assert_eq!(
                state.aabb().max[1] - state.pos[1],
                f64::from(expected.dimensions().height)
            );
        }
    }

    #[test]
    fn crouching_eye_submerges_below_standing_eye() {
        let water = |_, y, _| {
            Ok(if y == 1 {
                FluidCell {
                    kind: Some(FluidKind::Water),
                    amount: 4,
                    ..Default::default()
                }
            } else {
                FluidCell::default()
            })
        };
        for sneak in [false, true] {
            let state = step_player_physics(
                PlayerPhysicsState::default(),
                PlayerInputState {
                    sneak,
                    ..Default::default()
                },
                SurfaceKind::Normal,
                &[],
                water,
            )
            .unwrap()
            .state;
            assert_eq!(state.eye_in_water, sneak);
        }
    }
}

#[cfg(test)]
mod elytra_tests {
    use super::*;

    fn no_fluid(_: i32, _: i32, _: i32) -> Result<FluidCell, Error> {
        Ok(FluidCell::default())
    }

    fn glide(vel: [f64; 3]) -> PlayerPhysicsState {
        PlayerPhysicsState {
            elytra_flying: true,
            vel,
            ..Default::default()
        }
    }

    fn step(state: PlayerPhysicsState, pitch_deg: f32) -> PlayerPhysicsState {
        step_player_physics(
            state,
            PlayerInputState {
                pitch_deg,
                ..Default::default()
            },
            SurfaceKind::Normal,
            &[],
            no_fluid,
        )
        .unwrap()
        .state
    }

    #[test]
    fn steep_dive_lift_uses_3d_look_length() {
        // Vanilla 1.21.1 LivingEntity.travel: `l = cos(pitch)^2 * min(1, k/0.4)`
        // where `k` is the 3D length of the unit look vector (~1.0), not the
        // 2D horizontal distance `i` that drives the projections.
        let pitch = 80.0f32;
        let state = step(glide([0.0, -0.5, 0.0]), pitch);

        let pitch_radians = pitch * DEG_TO_RAD;
        let lift = f64::from(pitch_radians).cos().powi(2);
        let delta_y = -0.5 + GRAVITY * (-1.0 + lift * 0.75);
        let delta_y = delta_y * (1.0 - 0.1 * lift);
        let expected_y = delta_y * 0.9800000190734863;
        assert!((state.vel[1] - expected_y).abs() < 1e-9);

        // The buggy 2D-horizontal variant under-scales the lift at steep
        // pitches and must not match.
        let (_, cos_pitch) = yaw_sin_cos(pitch);
        let lift_2d = lift * (cos_pitch / 0.4).min(1.0);
        let buggy_y = ((-0.5 + GRAVITY * (-1.0 + lift_2d * 0.75)) * (1.0 - 0.1 * lift_2d))
            * 0.9800000190734863;
        assert!((state.vel[1] - buggy_y).abs() > 1e-3);
    }

    #[test]
    fn shallow_glide_caps_fall_distance_while_steep_dive_accumulates() {
        let mut shallow = glide([0.0, -0.4, 0.0]);
        shallow.fall_distance = 5.0;
        for _ in 0..6 {
            shallow = step(shallow, 0.0);
            assert!(shallow.elytra_flying);
        }
        // `limitFallDistance` clamps to 1.0 each tick, then `Entity.fall`
        // adds this tick's descent, so the value stays just above 1.0.
        assert!(shallow.fall_distance > 1.0 && shallow.fall_distance < 1.6);

        let mut dive = glide([0.0, -0.6, 0.0]);
        for _ in 0..4 {
            dive = step(dive, 80.0);
            assert!(dive.elytra_flying);
        }
        // Starting below -0.5 skips the clamp, so the dive accumulates real
        // fall distance that vanilla would deal as fall damage on landing.
        assert!(dive.fall_distance > 2.0);
    }

    #[test]
    fn pitch_up_climb_stays_flying_and_converts_speed_to_lift() {
        let climbing = step(glide([2.0, -0.2, 0.0]), -30.0);
        let level = step(glide([2.0, -0.2, 0.0]), 0.0);

        assert!(climbing.elytra_flying);
        assert!(climbing.vel[1] > -0.2);
        assert!(climbing.vel[1] > level.vel[1]);
    }

    #[test]
    fn ground_contact_clears_elytra_flying() {
        let floor = [Aabb {
            min: [-10.0, -10.0, -10.0],
            max: [10.0, 2.0, 10.0],
        }];
        let state = PlayerPhysicsState {
            pos: [0.0, 3.0, 0.0],
            ..glide([0.0, -5.0, 0.0])
        };
        let outcome = step_player_physics(
            state,
            PlayerInputState::default(),
            SurfaceKind::Normal,
            &floor,
            no_fluid,
        )
        .unwrap();
        assert!(outcome.state.on_ground);
        assert!(!outcome.state.elytra_flying);
        assert!(outcome.state.pos[1] <= 2.0 + 1e-6);
    }

    #[test]
    fn firework_boost_matches_vanilla_tick() {
        let vel = [1.0, -0.5, 2.0];
        let look = [0.0, -0.2, 1.0];
        let boosted = elytra_firework_boost_step(vel, look);
        for axis in 0..3 {
            let expected = vel[axis] + look[axis] * 0.1 + (look[axis] * 1.5 - vel[axis]) * 0.5;
            assert_eq!(boosted[axis], expected);
        }
    }

    #[test]
    fn wall_impact_damage_uses_speed_loss_above_free_threshold() {
        assert_eq!(elytra_wall_impact_damage(10.0, 5.0), 47.0);
        assert_eq!(elytra_wall_impact_damage(5.0, 4.9), 0.0);
        assert_eq!(elytra_wall_impact_damage(1.0, 1.0), 0.0);
    }
}

#[cfg(test)]
mod creative_flight_tests {
    use super::*;

    fn no_fluid(_: i32, _: i32, _: i32) -> Result<FluidCell, Error> {
        Ok(FluidCell::default())
    }

    fn flying() -> PlayerPhysicsState {
        PlayerPhysicsState {
            is_creative_flying: true,
            ..Default::default()
        }
    }

    fn tick(
        state: PlayerPhysicsState,
        jump: bool,
        sneak: bool,
        shapes: &[Aabb],
    ) -> PhysicsStepOutcome {
        step_player_physics(
            state,
            PlayerInputState {
                jump,
                sneak,
                ..Default::default()
            },
            SurfaceKind::Normal,
            shapes,
            no_fluid,
        )
        .expect("flying tick")
    }

    /// `LocalPlayer.aiStep`'s ascent impulse for a given abilities flying speed.
    fn impulse(flying_speed: f32) -> f64 {
        f64::from(flying_speed * FLY_VERTICAL_IMPULSE_SCALE)
    }

    /// `LocalPlayer.aiStep` adds `flyingSpeed * 3.0` (0.05 * 3 = 0.15) to the
    /// velocity the tick starts with, and `Player.travel` keeps 0.6 of that sum.
    /// The stored velocity therefore follows `v <- 0.6 * (v + 0.15)` and
    /// converges on 0.225 blocks/tick; each tick still moves `v + 0.15` blocks.
    #[test]
    fn held_jump_accumulates_to_vanilla_flying_convergence() {
        let mut state = flying();
        let mut carried = 0.0f64;
        let mut last_moved = 0.0f64;
        for _ in 0..40 {
            let start = state.pos[1];
            let outcome = tick(state, true, false, &[]);
            let moved = outcome.state.pos[1] - start;
            assert!(
                (moved - (carried + impulse(DEFAULT_FLYING_SPEED))).abs() < 1e-9,
                "the tick moves the pre-retention value {carried} + impulse, got {moved}"
            );
            carried = (carried + impulse(DEFAULT_FLYING_SPEED)) * FLY_VERTICAL_RETENTION;
            last_moved = moved;
            state = outcome.state;
            assert!((state.vel[1] - carried).abs() < 1e-9);
        }
        assert!(
            (state.vel[1] - 0.225).abs() < 1e-6,
            "vanilla converges on 0.225 blocks/tick, got {}",
            state.vel[1]
        );
        assert!(
            (last_moved - 0.375).abs() < 1e-3,
            "the converged tick moves 0.375 blocks, got {last_moved}"
        );
    }

    /// A held sneak mirrors the ascent: the same impulse downwards converges on
    /// -0.225 instead of the flat -0.15 the assignment produced.
    #[test]
    fn held_sneak_accumulates_to_the_negative_convergence() {
        let mut state = flying();
        for _ in 0..40 {
            state = tick(state, false, true, &[]).state;
        }
        assert!(
            (state.vel[1] + 0.225).abs() < 1e-6,
            "vanilla converges on -0.225 blocks/tick, got {}",
            state.vel[1]
        );
        assert!(state.pos[1] < 0.0);
    }

    /// Neither key carries an impulse, so the stored velocity decays by 0.6 per
    /// tick and the player hovers instead of being pinned to zero.
    #[test]
    fn no_vertical_input_decays_the_flying_velocity() {
        let mut state = flying();
        state.vel = [0.0, 0.225, 0.0];
        for expected in [0.135, 0.081, 0.0486] {
            state = tick(state, false, false, &[]).state;
            assert!((state.vel[1] - expected).abs() < 1e-9);
        }
    }

    /// `LocalPlayer.aiStep` decrements for sneak and increments for jump, so
    /// holding both leaves `j = 0` and no impulse at all.
    #[test]
    fn jump_and_sneak_together_cancel_the_flying_impulse() {
        let mut state = flying();
        state.vel = [0.0, 0.225, 0.0];
        let outcome = tick(state, true, true, &[]);
        assert!((outcome.state.vel[1] - 0.135).abs() < 1e-9);
    }

    /// `Player.travel` assigns `0.6 * d` after `super.travel`, where `d` is
    /// sampled before the move, so a ceiling cannot clear the retained velocity
    /// the way `Entity.move` clears the collided displacement.
    #[test]
    fn ceiling_contact_keeps_the_retained_flying_velocity() {
        let mut state = flying();
        let head = state.aabb().max[1];
        let ceiling = [Aabb {
            min: [-1.0, head, -1.0],
            max: [1.0, head + 1.0, 1.0],
        }];
        let first = tick(state, true, false, &ceiling);
        state = first.state;
        assert!(state.pos[1] < 1e-6, "the ceiling blocks the ascent");
        let expected = impulse(DEFAULT_FLYING_SPEED) * FLY_VERTICAL_RETENTION;
        assert!((state.vel[1] - expected).abs() < 1e-12);
        assert!(!state.on_ground);
        let second = tick(state, true, false, &ceiling);
        assert!(second.state.pos[1] < 1e-6);
        let expected = (impulse(DEFAULT_FLYING_SPEED) * FLY_VERTICAL_RETENTION
            + impulse(DEFAULT_FLYING_SPEED))
            * FLY_VERTICAL_RETENTION;
        assert!((second.state.vel[1] - expected).abs() < 1e-12);
    }

    /// `Player.getFlyingSpeed` doubles the *abilities* flying speed while
    /// sprinting and `LocalPlayer.aiStep` scales the ascent impulse by the same
    /// value, so a caller that hands in the ability the player really has moves
    /// the way vanilla does. The previous hardcoded 0.1/0.2 acceleration and the
    /// fixed 0.15 impulse ignored it entirely.
    #[test]
    fn abilities_flying_speed_scales_the_acceleration_and_the_impulse() {
        let state = PlayerPhysicsState {
            is_creative_flying: true,
            flying_speed: 0.1,
            ..Default::default()
        };
        let outcome = step_player_physics(
            state,
            PlayerInputState {
                forward: 1.0,
                jump: true,
                ..Default::default()
            },
            SurfaceKind::Normal,
            &[],
            no_fluid,
        )
        .expect("flying tick");
        // Yaw 0 faces +z; `LivingEntity.aiStep` scales `zza *= 0.98F`, then
        // `Player.travel` adds `flying_speed` and drags by 0.91.
        assert!((outcome.state.vel[2] - f64::from(0.1f32) * f64::from(INPUT_IMPULSE_SCALE) * 0.91).abs() < 1e-9);
        // The ascent impulse is `flying_speed * 3.0`, retained at 0.6.
        let impulse = f64::from(0.1f32 * FLY_VERTICAL_IMPULSE_SCALE);
        assert!(
            (outcome.state.vel[1] - impulse * FLY_VERTICAL_RETENTION).abs() < 1e-9,
            "expected 0.6 * (0.1 * 3.0), got {}",
            outcome.state.vel[1]
        );
        assert!((outcome.state.pos[1] - impulse).abs() < 1e-9);
    }

    /// Vanilla's air acceleration is the abilities flying speed (0.05), doubled
    /// by sprint. The kernel used to add 0.1/0.2 — exactly twice vanilla.
    #[test]
    fn air_acceleration_is_the_abilities_speed_not_its_double() {
        for (sprint, expected) in [(false, 0.05), (true, 0.1)] {
            let outcome = step_player_physics(
                flying(),
                PlayerInputState {
                    forward: 1.0,
                    sprint,
                    ..Default::default()
                },
                SurfaceKind::Normal,
                &[],
                no_fluid,
            )
            .expect("flying tick");
            assert!(
                (outcome.state.vel[2] - f64::from(expected as f32) * f64::from(INPUT_IMPULSE_SCALE) * 0.91).abs() < 1e-9,
                "sprint={sprint}: expected {expected} * 0.98 * 0.91, got {}",
                outcome.state.vel[2]
            );
        }
    }

    /// `LivingEntity.getFrictionInfluencedSpeed` keeps the walking acceleration
    /// while the flying player is still on the ground, and `travel` drags by the
    /// block friction instead of the flat 0.91. Flying on the ground used to be
    /// dragged by 0.91 like open air.
    #[test]
    fn flying_on_the_ground_drags_by_the_block_friction() {
        let outcome = step_player_physics(
            PlayerPhysicsState {
                is_creative_flying: true,
                on_ground: true,
                ..Default::default()
            },
            PlayerInputState {
                forward: 1.0,
                ..Default::default()
            },
            SurfaceKind::Normal,
            &[],
            no_fluid,
        )
        .expect("flying tick");
        // 0.6F friction cubes to the 0.21600002F numerator, so the walking
        // acceleration stays `0.1 * 0.98` and only the drag changes: `0.6 * 0.91`.
        assert!(
            (outcome.state.vel[2] - 0.1 * f64::from(INPUT_IMPULSE_SCALE) * 0.6 * 0.91).abs() < 1e-6,
            "expected the ground drag 0.1 * 0.98 * 0.6 * 0.91, got {}",
            outcome.state.vel[2]
        );
        assert!(
            (outcome.state.vel[2] - 0.1 * 0.91).abs() > 1e-3,
            "the flat 0.91 air drag must not be used on the ground"
        );
    }

    /// `Player.updatePlayerPose` (`cmx.fR` offsets 67..88) selects `CROUCHING`
    /// only while `!abilities.flying`. The descent key therefore keeps the
    /// standing 0.6 x 1.8 box and the 1.62 eye height in flight; resolving the
    /// shift key alone dropped the box to 1.5 and the eye to 1.27.
    #[test]
    fn shift_descent_in_flight_keeps_the_standing_box_and_eye_height() {
        let outcome = tick(flying(), false, true, &[]);
        assert_eq!(outcome.state.pose, PlayerPoseKind::Standing);
        let dimensions = outcome.state.pose.dimensions();
        assert_eq!(
            (dimensions.height, dimensions.eye_height),
            (1.8f32, 1.62f32)
        );
        // The collision box handed to `collide()` follows the same pose.
        assert!((outcome.state.aabb().max[1] - outcome.state.pos[1] - f64::from(1.8f32)).abs() < 1e-9);
    }

    /// Without flight the same key is the ordinary crouch.
    #[test]
    fn shift_on_foot_still_crouches() {
        let outcome = tick(PlayerPhysicsState::default(), false, true, &[]);
        assert_eq!(outcome.state.pose, PlayerPoseKind::Crouching);
        let dimensions = outcome.state.pose.dimensions();
        assert_eq!(
            (dimensions.height, dimensions.eye_height),
            (1.5f32, 1.27f32)
        );
        assert!((outcome.state.aabb().max[1] - outcome.state.pos[1] - 1.5).abs() < 1e-9);
    }

    #[test]
    fn living_entity_aistep_input_098_scale_and_0003_velocity_zero_clamp() {
        let floor = [Aabb {
            min: [-64.0, -1.0, -64.0],
            max: [64.0, 0.0, 64.0],
        }];
        let mut st = PlayerPhysicsState {
            pos: [0.0, 0.0, 0.0],
            on_ground: true,
            ..Default::default()
        };
        for _ in 0..80 {
            st = step_player_physics(
                st,
                PlayerInputState {
                    forward: 1.0,
                    ..Default::default()
                },
                SurfaceKind::Normal,
                &floor,
                no_fluid,
            )
            .expect("walk tick")
            .state;
        }
        // Vanilla straight walking converges to 0.1 * 0.98 / (1 - 0.546) * 20 = 4.317 m/s.
        let prev_z = st.pos[2];
        let next = step_player_physics(
            st,
            PlayerInputState {
                forward: 1.0,
                ..Default::default()
            },
            SurfaceKind::Normal,
            &floor,
            no_fluid,
        )
        .expect("steady walk tick");
        let speed_mps = (next.state.pos[2] - prev_z) * 20.0;
        assert!(
            (speed_mps - 4.317).abs() < 0.01,
            "Vanilla 1.21.1 straight walk speed is 4.317 m/s, got {speed_mps}"
        );
        // Velocity components below MIN_MOVEMENT_DISTANCE (0.003) snap to 0 at tick entry.
        let coast = step_player_physics(
            PlayerPhysicsState {
                pos: [0.0, 0.0, 0.0],
                vel: [0.0029, 0.0, -0.0029],
                on_ground: true,
                ..Default::default()
            },
            PlayerInputState::default(),
            SurfaceKind::Normal,
            &floor,
            no_fluid,
        )
        .expect("zero-clamp tick");
        assert_eq!(coast.state.vel[0], 0.0);
        assert_eq!(coast.state.vel[2], 0.0);
    }

    /// Vanilla's headroom cascade still runs while flying: when the desired
    /// standing box does not fit, `updatePlayerPose` retries `CROUCHING`.
    #[test]
    fn flying_player_without_standing_headroom_falls_back_to_crouching() {
        // A ceiling that leaves exactly 1.7 blocks of clearance: standing
        // (1.8) is rejected, crouching (1.5) fits.
        let ceiling = Aabb {
            min: [-1.0, 1.7, -1.0],
            max: [1.0, 2.7, 1.0],
        };
        let outcome = tick(flying(), false, true, &[ceiling]);
        assert_eq!(outcome.state.pose, PlayerPoseKind::Crouching);
    }

    /// `SlimeBlock.updateEntityAfterFallOn` negates downward vertical velocity
    /// before `LivingEntity.travel` applies gravity/drag, and `SlimeBlock.fallOn`
    /// cancels fall damage unless the player suppresses bounce by sneaking.
    #[test]
    fn slime_block_bounces_falling_player_and_suppresses_bounce_when_sneaking() {
        let floor = [Aabb {
            min: [-10.0, 0.0, -10.0],
            max: [10.0, 1.0, 10.0],
        }];
        let falling = PlayerPhysicsState {
            pos: [0.0, 1.2, 0.0],
            vel: [0.0, -0.6, 0.0],
            on_ground: false,
            fall_distance: 8.0,
            ..Default::default()
        };
        let bounced = step_player_physics(
            falling,
            PlayerInputState::default(),
            SurfaceKind::Slime,
            &floor,
            no_fluid,
        )
        .expect("slime bounce");
        let expected_y = (0.6 - GRAVITY) * VERTICAL_DRAG;
        assert!(
            (bounced.state.vel[1] - expected_y).abs() < 1e-12,
            "expected vanilla bounce vel {expected_y}, got {}",
            bounced.state.vel[1]
        );
        assert_eq!(
            bounced.landed_fall_distance, 0.0,
            "non-sneaking slime landing cancels fall damage"
        );

        let suppressed = step_player_physics(
            falling,
            PlayerInputState {
                sneak: true,
                ..Default::default()
            },
            SurfaceKind::Slime,
            &floor,
            no_fluid,
        )
        .expect("sneak on slime");
        assert!(
            suppressed.state.vel[1] < 0.0,
            "sneaking on slime must suppress bounce, got {}",
            suppressed.state.vel[1]
        );
        assert_eq!(
            suppressed.landed_fall_distance, 8.0,
            "sneaking on slime preserves fall damage"
        );
    }

    /// `LocalPlayer.isMovingSlowly()` (`isCrouching() || isVisuallyCrawling()`):
    /// descending with Shift while creative-flying keeps full horizontal speed,
    /// crawling under a 1-block slab without Shift slows by `sneaking_speed`,
    /// and `Attributes.SNEAKING_SPEED` (Swift Sneak) scales crouched speed.
    #[test]
    fn creative_flight_descent_keeps_full_horizontal_speed_and_crawling_slows_down() {
        let level_fly = step_player_physics(
            flying(),
            PlayerInputState {
                forward: 1.0,
                ..Default::default()
            },
            SurfaceKind::Normal,
            &[],
            no_fluid,
        )
        .expect("level fly");
        let descend_fly = step_player_physics(
            flying(),
            PlayerInputState {
                forward: 1.0,
                sneak: true,
                ..Default::default()
            },
            SurfaceKind::Normal,
            &[],
            no_fluid,
        )
        .expect("descend fly");
        assert!(
            (descend_fly.state.vel[2] - level_fly.state.vel[2]).abs() < 1e-12,
            "descending while creative-flying must not slow horizontal speed: {} vs {}",
            descend_fly.state.vel[2],
            level_fly.state.vel[2]
        );

        // Crawling under a 1-block ceiling without Shift still slows by sneaking_speed.
        let floor_and_low_ceiling = [
            Aabb {
                min: [-10.0, -1.0, -10.0],
                max: [10.0, 0.0, 10.0],
            },
            Aabb {
                min: [-10.0, 0.9, -10.0],
                max: [10.0, 2.0, 10.0],
            },
        ];
        let crawling = step_player_physics(
            PlayerPhysicsState {
                on_ground: true,
                ..Default::default()
            },
            PlayerInputState {
                forward: 1.0,
                ..Default::default()
            },
            SurfaceKind::Normal,
            &floor_and_low_ceiling,
            no_fluid,
        )
        .expect("crawl tick");
        assert_eq!(crawling.state.pose, PlayerPoseKind::Swimming);
        assert!(!crawling.state.swimming);
        let standing = step_player_physics(
            PlayerPhysicsState {
                on_ground: true,
                ..Default::default()
            },
            PlayerInputState {
                forward: 1.0,
                ..Default::default()
            },
            SurfaceKind::Normal,
            &floor_and_low_ceiling[..1],
            no_fluid,
        )
        .expect("stand tick");
        assert!(
            (crawling.state.vel[2] - standing.state.vel[2] * f64::from(SNEAKING_SPEED)).abs()
                < 1e-6,
            "crawling must apply sneaking_speed: crawl={} stand={}",
            crawling.state.vel[2],
            standing.state.vel[2]
        );

        // Swift Sneak III (`player.sneaking_speed = 0.75`) scales crouch speed.
        let swift = step_player_physics(
            PlayerPhysicsState {
                on_ground: true,
                sneaking_speed: 0.75,
                ..Default::default()
            },
            PlayerInputState {
                forward: 1.0,
                sneak: true,
                ..Default::default()
            },
            SurfaceKind::Normal,
            &floor_and_low_ceiling[..1],
            no_fluid,
        )
        .expect("swift sneak tick");
        assert!(
            (swift.state.vel[2] - standing.state.vel[2] * 0.75).abs() < 1e-6,
            "swift sneak must use sneaking_speed=0.75: swift={} stand={}",
            swift.state.vel[2],
            standing.state.vel[2]
        );
    }
}
