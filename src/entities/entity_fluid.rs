// 1.21.1 Fluid Height, Eye Immersion, Fluid Current Push & Lava Contact
// Pinned jar SHA-1: 59353fb40c36d304f2035d51e7d6e6baa98dc05c
// Official mappings: 03f8985492bda0afc0898465341eb0acef35f570
//   net.minecraft.world.level.material.FlowingFluid   -> epc
//   net.minecraft.world.level.material.Fluid          -> epd
//   net.minecraft.world.level.material.FluidState     -> epe
//   net.minecraft.world.level.material.EmptyFluid     -> epb
//   net.minecraft.world.level.material.LavaFluid      -> eph
//   net.minecraft.world.level.material.WaterFluid     -> epk
//   net.minecraft.world.level.block.LiquidBlock       -> dko
//   net.minecraft.world.level.block.IceBlock          -> djw
//   net.minecraft.world.entity.Entity                 -> bsr
//   net.minecraft.world.entity.LivingEntity           -> btn
//   net.minecraft.world.entity.player.Player          -> cmx
//   net.minecraft.world.entity.EntityType             -> bsx
//   net.minecraft.world.entity.EntityDimensions       -> bsu
//   net.minecraft.world.phys.AABB                     -> ewx
//   net.minecraft.world.phys.Vec3                     -> exc
use super::*;
// The pure 1.21.1 fluid math — `getOwnHeight`, `hasSameAbove`, `getHeight`,
// `getFlow`, `isSolidFace`, `updateFluidHeightAndDoFluidPushing` and the
// `bn()`/`bm()` motion scales — lives in `megu_core::entity_fluid`, the same
// module client prediction runs. What stays here is this server's binding of
// it: the `BReg` state-id projection, eye immersion, the dimension-scoped
// `lava_motion_scale_for_dim`, and `LivingEntity.travel`'s fluid branches.
pub(crate) use megu_core::entity_fluid::{
    fluid_push_scale, fluid_vec3_normalize, EntityFluidKind, EntityFluidState, FluidAabb,
    FluidCell, FluidPushResult, LAVA_TEMPERATE_MOTION_SCALE, WATER_MOTION_SCALE,
};

impl EntityAabb {
    /// 1.21.1 `AABB.deflate(double, double, double)` (`ewx.f(DDD)`).
    fn deflate_xyz(self, dx: f64, dy: f64, dz: f64) -> Self {
        self.inflate(-dx, -dy, -dz)
    }

    /// 1.21.1 `AABB.deflate(double)` (`ewx.h(D)`).
    pub(crate) fn deflate(self, d: f64) -> Self {
        self.deflate_xyz(d, d, d)
    }
}

/// Maps a block state ID to its 1.21.1 `FluidState` (`LiquidBlock.getFluidState` `dko.b_`,
/// `SimpleWaterloggedBlock`, and always-waterlogged aquatic blocks via `BReg::has_water`).
pub(crate) fn entity_fluid_state_of(st: u32) -> Option<EntityFluidState> {
    if let Some(f) = fluid_from_block(st) {
        let kind = match f.kind {
            flowing_fluid::Kind::Water => EntityFluidKind::Water,
            flowing_fluid::Kind::Lava => EntityFluidKind::Lava,
        };
        let (amount, falling) = if f.level == 0 {
            (8, false)
        } else if f.level < 8 {
            (8 - f.level, false)
        } else {
            (8, true)
        };
        return Some(EntityFluidState {
            kind,
            amount,
            falling,
        });
    }
    if let Some(reg) = crate::block_registry::breg() {
        if reg.has_water(st) {
            return Some(EntityFluidState {
                kind: EntityFluidKind::Water,
                amount: 8,
                falling: false,
            });
        }
    }
    None
}

/// `BlockState.blocksMotion()`: `FluidCell::blocks_motion`, which
/// `FlowingFluid.getFlow` reads before it looks one block lower for fluid.
pub(crate) fn fluid_blocks_motion(st: u32) -> bool {
    if let Some(reg) = crate::block_registry::breg() {
        reg.blocks_motion(st)
    } else {
        st != 0 && entity_fluid_state_of(st).is_none()
    }
}

/// `minecraft:ice` / `minecraft:frosted_ice`: the pair `FlowingFluid.isSolidFace`
/// refuses to call a solid face even though both cover every face.
fn fluid_is_ice(st: u32) -> bool {
    crate::block_registry::breg()
        .is_some_and(|reg| matches!(reg.name_of(st), "minecraft:ice" | "minecraft:frosted_ice"))
}

/// The six `Support::Full` face bits in `Direction` order — the registry half
/// of `FlowingFluid.isSolidFace`. A registry that has not loaded yet answers
/// "any non-air block is solid", the same fallback `fluid_blocks_motion` takes.
fn fluid_sturdy_faces(st: u32) -> u8 {
    let Some(reg) = crate::block_registry::breg() else {
        return if st == 0 { 0 } else { 0x3f };
    };
    let mut faces = 0u8;
    for dir in 0u8..6 {
        if reg.is_face_sturdy(st, dir, crate::block_registry::Support::Full) {
            faces |= 1 << dir;
        }
    }
    faces
}

/// The cell facts `megu_core::entity_fluid` reads, projected from this server's
/// `BReg` state table. `is_ice` and `sturdy_faces` reproduce the registry half
/// of `FlowingFluid.isSolidFace`, so the pure predicate stays the one answer
/// for this server and for client prediction alike.
fn fluid_cell(st: u32) -> FluidCell {
    let fluid = entity_fluid_state_of(st);
    FluidCell {
        kind: fluid.map(|fs| fs.kind),
        amount: fluid.map_or(0, |fs| fs.amount),
        falling: fluid.is_some_and(|fs| fs.falling),
        blocks_motion: fluid_blocks_motion(st),
        is_ice: fluid_is_ice(st),
        sturdy_faces: fluid_sturdy_faces(st),
    }
}

/// Bind a `BReg` state-id lookup to the pure math's cell projection.
fn fluid_cell_lookup(
    get_block: &impl Fn(i32, i32, i32) -> u32,
) -> impl Fn(i32, i32, i32) -> FluidCell + '_ {
    move |x, y, z| fluid_cell(get_block(x, y, z))
}

/// 1.21.1 `FlowingFluid.getHeight(FluidState, BlockGetter, BlockPos)` (`epc.a(Lepe;Ldcc;Ljd;)F`, offsets 0–15).
fn fluid_height_with(
    x: i32,
    y: i32,
    z: i32,
    get_block: &impl Fn(i32, i32, i32) -> u32,
) -> Option<(EntityFluidKind, f32)> {
    megu_core::entity_fluid::fluid_height_with(x, y, z, &fluid_cell_lookup(get_block))
}

/// 1.21.1 `Entity.updateFluidHeightAndDoFluidPushing(TagKey<Fluid>, double)` (`bsr.a(Lawu;D)Z`, offsets 0–431).
fn update_fluid_height_and_push_with(
    aabb: EntityAabb,
    kind: EntityFluidKind,
    motion_scale: f64,
    is_pushed_by_fluid: bool,
    is_player: bool,
    vel: [f64; 3],
    get_block: &impl Fn(i32, i32, i32) -> u32,
) -> FluidPushResult {
    megu_core::entity_fluid::update_fluid_height_and_push_with(
        aabb.into(),
        kind,
        motion_scale,
        is_pushed_by_fluid,
        is_player,
        vel,
        &fluid_cell_lookup(get_block),
    )
}

impl From<EntityAabb> for FluidAabb {
    fn from(aabb: EntityAabb) -> Self {
        Self {
            min_x: aabb.min_x,
            min_y: aabb.min_y,
            min_z: aabb.min_z,
            max_x: aabb.max_x,
            max_y: aabb.max_y,
            max_z: aabb.max_z,
        }
    }
}

/// 1.21.1 `Entity.updateFluidOnEyes()` (`bsr.H()`, offsets 20–155):
/// `double d = getEyeY(); BlockPos pos = BlockPos.containing(x, d, z); (float)pos.y + fluidHeight > d`.
pub(crate) fn eye_in_fluid_with(
    x: f64,
    y: f64,
    z: f64,
    eye_height: f32,
    kind: EntityFluidKind,
    get_block: &impl Fn(i32, i32, i32) -> u32,
) -> bool {
    let eye_y = y + f64::from(eye_height);
    let (bx, by, bz) = (x.floor() as i32, eye_y.floor() as i32, z.floor() as i32);
    let Some((fk, h)) = fluid_height_with(bx, by, bz, get_block) else {
        return false;
    };
    fk == kind && f64::from(by as f32 + h) > eye_y
}

fn eye_in_bubble_column_with(
    x: f64,
    y: f64,
    z: f64,
    eye_height: f32,
    get_block: &impl Fn(i32, i32, i32) -> u32,
) -> bool {
    let eye_y = y + f64::from(eye_height);
    let (bx, by, bz) = (x.floor() as i32, eye_y.floor() as i32, z.floor() as i32);
    let st = get_block(bx, by, bz);
    crate::block_registry::breg().is_some_and(|reg| reg.name_of(st) == "minecraft:bubble_column")
}

/// 1.21.1 `Entity.isInLava()` (`bsr.bt()`, offsets 0–29):
/// `!firstTick && fluidHeight.getDouble(FluidTags.LAVA) > 0.0`, populated with `deflate(0.001)`.
fn aabb_in_lava_with(
    aabb: EntityAabb,
    get_block: &impl Fn(i32, i32, i32) -> u32,
) -> bool {
    update_fluid_height_and_push_with(
        aabb,
        EntityFluidKind::Lava,
        LAVA_TEMPERATE_MOTION_SCALE,
        false,
        false,
        [0.0; 3],
        get_block,
    )
    .max_height
        > 0.0
}

pub(crate) fn aabb_in_water_with(
    aabb: EntityAabb,
    get_block: &impl Fn(i32, i32, i32) -> u32,
) -> bool {
    update_fluid_height_and_push_with(
        aabb,
        EntityFluidKind::Water,
        WATER_MOTION_SCALE,
        false,
        false,
        [0.0; 3],
        get_block,
    )
    .in_fluid
}

pub(crate) fn aabb_in_water_dim(dim: DimId, aabb: EntityAabb) -> bool {
    aabb_in_water_with(aabb, &|bx, by, bz| {
        block_at_loaded_dim(dim, bx, by, bz).unwrap_or(0)
    })
}

pub(crate) fn aabb_in_lava_dim(dim: DimId, aabb: EntityAabb) -> bool {
    aabb_in_lava_with(aabb, &|bx, by, bz| {
        block_at_loaded_dim(dim, bx, by, bz).unwrap_or(0)
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlayerEyePose {
    Standing,
    Crouching,
    Swimming,
    Sleeping,
    FallFlying,
}

/// The flags `Player.updatePlayerPose` reads, as one value: the shift key, the
/// fall-flying pose bit, the swimming bit and the connection's
/// `abilities.flying` (`ServerboundPlayerAbilitiesPacket` is its server
/// authority). Threading one struct keeps the pose resolver from growing a
/// boolean per pose.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PlayerPoseFlags {
    pub(crate) sneaking: bool,
    pub(crate) fall_fly: bool,
    pub(crate) swimming: bool,
    pub(crate) abilities_flying: bool,
}

/// 1.21.1 `Player.<clinit>` (`cmx`) pose eye heights:
/// standing `1.62f`, crouching `1.27f`, sleeping `0.2f`, and `0.4f` for every
/// `0.6`-high pose — fall-flying, swimming, and the 1x1 trapdoor crawl share it.
pub(crate) fn player_eye_height_for_pose(pose: PlayerEyePose) -> f32 {
    match pose {
        PlayerEyePose::Standing => 1.62,
        PlayerEyePose::Crouching => 1.27,
        PlayerEyePose::Swimming | PlayerEyePose::FallFlying => 0.4,
        PlayerEyePose::Sleeping => 0.2,
    }
}

/// `Player.updatePlayerPose` (`cmx.gG`): the shift key shrinks the box to the
/// crouching pose only while `!abilities.flying`, so a creative or spectator
/// player gliding downward with shift held keeps the `1.62` standing eye
/// height. The flag order is the vanilla arm order: sleeping, fall-flying,
/// swimming, crouching, standing.
fn player_eye_pose_from_flags(
    sneaking: bool,
    fall_fly: bool,
    swimming: bool,
    sleeping: bool,
    abilities_flying: bool,
) -> PlayerEyePose {
    if sleeping {
        PlayerEyePose::Sleeping
    } else if fall_fly {
        PlayerEyePose::FallFlying
    } else if swimming {
        PlayerEyePose::Swimming
    } else if sneaking && !abilities_flying {
        PlayerEyePose::Crouching
    } else {
        PlayerEyePose::Standing
    }
}

/// `Player.updatePlayerPose`'s crouch predicate as a state triple, for the
/// callers that know the connection's `abilities.flying` bit
/// (`ServerboundPlayerAbilitiesPacket` is its server authority). The two-flag
/// form below stays the on-foot default for callers that do not.
pub(crate) fn player_eye_height_for_state(
    sneaking: bool,
    fall_fly: bool,
    abilities_flying: bool,
) -> f32 {
    player_eye_height_for_pose(player_eye_pose_from_flags(
        sneaking,
        fall_fly,
        false,
        false,
        abilities_flying,
    ))
}

pub(crate) fn player_eye_height(sneaking: bool, fall_fly: bool) -> f32 {
    player_eye_height_for_state(sneaking, fall_fly, false)
}

/// Whether a player box `0.6 x height` fits at `(x, y, z)`, checked against
/// real block collision shapes (trapdoors, slabs, ceilings). The box is
/// deflated by a hair so a pose that only *touches* the geometry — a sneaker
/// under a 1.5-high gap — still counts as fitting.
pub(crate) fn player_pose_fits(dim: DimId, x: f64, y: f64, z: f64, height: f64) -> bool {
    let e = 1e-4;
    !any_block_collision_box_dim(
        dim,
        [x - 0.3 + e, y + e, z - 0.3 + e],
        [x + 0.3 - e, y + height - e, z + 0.3 - e],
    )
}

/// The collision-aware pose resolver used by dig reach, place reach, attack
/// reach and underwater checks. It chooses the tallest pose the client can
/// legitimately occupy at `(x, y, z)`; `player_eye_height_for_pose` owns the
/// vanilla height for that pose.
pub(crate) fn player_eye_height_at(
    dim: DimId,
    x: f64,
    y: f64,
    z: f64,
    sneaking: bool,
    fall_fly: bool,
    swimming: bool,
) -> f32 {
    player_eye_height_at_for_state(
        dim,
        x,
        y,
        z,
        PlayerPoseFlags {
            sneaking,
            fall_fly,
            swimming,
            abilities_flying: false,
        },
    )
}

/// The collision-aware resolver with the `abilities.flying` bit: `sneaking`
/// only requests the crouching pose while the player is not flying (vanilla
/// `Player.updatePlayerPose`), and the collision cascade still wins when even
/// the standing box does not fit.
pub(crate) fn player_eye_height_at_for_state(
    dim: DimId,
    x: f64,
    y: f64,
    z: f64,
    flags: PlayerPoseFlags,
) -> f32 {
    let PlayerPoseFlags {
        sneaking,
        fall_fly,
        swimming,
        abilities_flying,
    } = flags;
    let pose = if fall_fly || swimming {
        player_eye_pose_from_flags(sneaking, fall_fly, swimming, false, abilities_flying)
    } else if sneaking && !abilities_flying && player_pose_fits(dim, x, y, z, 1.5) {
        PlayerEyePose::Crouching
    } else if player_pose_fits(dim, x, y, z, 1.8) {
        PlayerEyePose::Standing
    } else if player_pose_fits(dim, x, y, z, 1.5) {
        PlayerEyePose::Crouching
    } else {
        PlayerEyePose::Swimming
    };
    player_eye_height_for_pose(pose)
}

pub(crate) fn player_bounding_box(x: f64, y: f64, z: f64, sneaking: bool, fall_fly: bool) -> EntityAabb {
    let height = if fall_fly {
        0.6
    } else if sneaking {
        1.5
    } else {
        1.8
    };
    EntityAabb::from_dimensions(x, y, z, 0.6, height)
}

#[cfg(all(test, megu_vanilla_data))]
fn player_eye_in_water(x: f64, y: f64, z: f64, sneaking: bool, fall_fly: bool) -> bool {
    let eh = player_eye_height(sneaking, fall_fly);
    eye_in_fluid_with(x, y, z, eh, EntityFluidKind::Water, &block_at_cached)
}

pub(crate) fn player_drowning_submerged(
    dim: DimId, x: f64, y: f64, z: f64, sneaking: bool, fall_fly: bool,
) -> bool {
    let eh = player_eye_height(sneaking, fall_fly);
    let get_block = |bx, by, bz| block_at_loaded_dim(dim, bx, by, bz).unwrap_or(0);
    eye_in_fluid_with(x, y, z, eh, EntityFluidKind::Water, &get_block)
        && !eye_in_bubble_column_with(x, y, z, eh, &get_block)
}

pub(crate) fn player_in_lava(dim: DimId, x: f64, y: f64, z: f64, sneaking: bool, fall_fly: bool) -> bool {
    aabb_in_lava_with(player_bounding_box(x, y, z, sneaking, fall_fly), &|bx, by, bz| {
        block_at_loaded_dim(dim, bx, by, bz).unwrap_or(0)
    })
}

/// 1.21.1 `EntityType.<clinit>` (`bsx.javap`) & `EntityDimensions.defaultEyeHeight` (`height * 0.85f`).
fn mob_eye_height(etype: i64) -> f32 {
    entity_spec_by_id(etype).map_or(1.53, |spec| spec.eye_height)
}

/// 1.21.1 `EntityType$Builder.fireImmune()` (`bsx$a.c`).
pub(crate) fn mob_fire_immune(etype: i64) -> bool {
    entity_spec_by_id(etype).is_some_and(|spec| spec.fire_immune)
}

/// `mob_drowning_submerged` on the dimension's own block view.
pub(crate) fn mob_drowning_submerged_dim(dim: DimId, etype: i64, x: f64, y: f64, z: f64) -> bool {
    let eh = mob_eye_height(etype);
    let get_block = |bx, by, bz| block_at_loaded_dim(dim, bx, by, bz).unwrap_or(0);
    eye_in_fluid_with(x, y, z, eh, EntityFluidKind::Water, &get_block)
        && !eye_in_bubble_column_with(x, y, z, eh, &get_block)
}

/// Overworld compatibility wrapper for callers that predate dimension threading.
/// A coordinate-and-type probe cannot infer a dimension; callers with an entity
/// must use `mob_in_water_dim` with that entity's `dim`.
pub(crate) fn mob_in_water(etype: i64, x: f64, y: f64, z: f64) -> bool {
    mob_in_water_dim(DimId::Overworld, etype, x, y, z)
}

/// `mob_in_water` on the dimension's own block view.
pub(crate) fn mob_in_water_dim(dim: DimId, etype: i64, x: f64, y: f64, z: f64) -> bool {
    let (w, h) = mob_dimensions(etype);
    aabb_in_water_dim(dim, EntityAabb::from_dimensions(x, y, z, w, h))
}

/// Overworld compatibility wrapper for callers that predate dimension threading.
/// A coordinate-and-type probe cannot infer a dimension; callers with an entity
/// must use `mob_in_lava_dim` with that entity's `dim`.
pub(crate) fn mob_in_lava(etype: i64, x: f64, y: f64, z: f64) -> bool {
    mob_in_lava_dim(DimId::Overworld, etype, x, y, z)
}

/// `mob_in_lava` on the dimension's own block view.
pub(crate) fn mob_in_lava_dim(dim: DimId, etype: i64, x: f64, y: f64, z: f64) -> bool {
    let (w, h) = mob_dimensions(etype);
    aabb_in_lava_dim(dim, EntityAabb::from_dimensions(x, y, z, w, h))
}

#[cfg(all(test, megu_vanilla_data))]
fn mob_water_state(dim: DimId, etype: i64, x: f64, y: f64, z: f64) -> FluidPushResult {
    mob_water_state_vel_dim(dim, etype, [x, y, z], [0.0; 3])
}

#[cfg(all(test, megu_vanilla_data))]
fn mob_fluid_push_water(etype: i64, x: f64, y: f64, z: f64) -> [f64; 3] {
    mob_water_state(DimId::Overworld, etype, x, y, z).push
}

// ---------- Slice 4d: `LivingEntity.travel` fluid branches ----------
//
// 1.21.1 `LivingEntity.travel(Vec3)` (`btn.a(Lexc;)V`, `Code:` offsets 0–1251),
// `LivingEntity.getFluidFallingAdjustedMovement(double, boolean, Vec3)`
// (`btn.a(DZLexc;)Lexc;`, offsets 0–100) and `Entity.getInputVector(Vec3, float, float)`
// (`bsr.b(Lexc;FF)Lexc;`, offsets 0–104). Every constant below is read out of the pinned
// jar's bytecode; no source is copied.

/// `Entity.ba()` gravity and the `MobEffects.SLOW_FALLING` override for a descending entity
/// (`btn.a` offsets 8–53).
const LIVING_GRAVITY: f64 = 0.08;
const SLOW_FALLING_GRAVITY: f64 = 0.01;
/// `LivingEntity.getWaterSlowDown()` (`btn.fh()`, constant `0.8f`), `isSprinting()` (`0.9f`)
/// and `MobEffects.DOLPHINS_GRACE` (`0.96f`, `bsb.D`).
const WATER_SLOW_DOWN: f32 = 0.8;
const WATER_SPRINT_SLOW_DOWN: f32 = 0.9;
pub(crate) const DOLPHINS_GRACE_SLOW_DOWN: f32 = 0.96;
/// `Attributes.WATER_MOVEMENT_EFFICIENCY` (`buw.E`) blends the slow-down toward `0.54600006f`.
const WATER_MOVEMENT_EFFICIENCY_SLOW_DOWN: f32 = 0.54600006;
/// `Vec3.multiply(f, 0.8F, f)` (`btn.a` offsets 255–269): the vertical factor is the
/// `float 0.8f` widened to double, not the `f` slow-down.
const WATER_VERTICAL_DRAG: f64 = 0.800000011920929;
/// `Vec3.multiply(0.5, 0.8F, 0.5)` / `Vec3.scale(0.5)` in the lava branch (offsets 416–469).
const LAVA_DRAG: f64 = 0.5;
/// `moveRelative(0.02F, movementInput)` in both fluid branches (offsets 195, 382).
const FLUID_MOVE_RELATIVE: f32 = 0.02;
/// `btn.a` offsets 219–253: a horizontal collision while climbing replaces `y` with `0.2d`.
const FLUID_CLIMBABLE_LIFT: f64 = 0.2;
/// `isFree` probe height `+ 0.6f - getY() + e` and escape lift `0.3f` (offsets 292–347).
const FLUID_FREE_PROBE: f64 = 0.6000000238418579;
const FLUID_FREE_LIFT: f64 = 0.30000001192092896;
/// `getFluidFallingAdjustedMovement`: `d / 16.0`, probe `0.005d`, terminal `0.003d`.
const FLUID_FALLING_DIVISOR: f64 = 16.0;
const FLUID_FALLING_PROBE: f64 = 0.005;
const FLUID_FALLING_TERMINAL: f64 = 0.003;
/// Lava gravity term `-d / 4.0` (offsets 472–494).
const LAVA_GRAVITY_DIVISOR: f64 = 4.0;
/// `Mth.sin`/`Mth.cos` argument scale `0.017453292f` (`getInputVector`).
const DEG_TO_RAD: f32 = 0.017453292;
/// `getInputVector` treats an input shorter than `1.0E-7` as zero and normalizes above `1.0`.
const INPUT_VECTOR_EPSILON: f64 = 1.0e-7;

/// Legacy single-dimension test hook retained for the older travel contract tests.
/// Production fluid queries are dimension-scoped and use `lava_motion_scale_for_dim`;
/// this atomic must not override the Nether/custom-dimension `dimension_type` fact.
#[cfg(all(test, megu_vanilla_data))]
static LEVEL_ULTRA_WARM: AtomicBool = AtomicBool::new(false);

#[cfg(all(test, megu_vanilla_data))]
pub(crate) fn level_ultra_warm() -> bool {
    LEVEL_ULTRA_WARM.load(Ordering::Relaxed)
}

#[cfg(all(test, megu_vanilla_data))]
pub(crate) fn set_level_ultra_warm(v: bool) {
    LEVEL_ULTRA_WARM.store(v, Ordering::Relaxed);
}

/// `Entity.getFluidJumpThreshold()` (`bsr.di()`, offsets 0–19): `eyeHeight < 0.4F ? 0.0 : 0.4`.
pub(crate) fn fluid_jump_threshold(eye_height: f32) -> f64 {
    if eye_height < 0.4 {
        0.0
    } else {
        0.4
    }
}

/// Lava's motion scale for the dimension the entity is in. `Entity.bm()` reads
/// that dimension's `dimensionType().ultraWarm()`, so Nether (and custom
/// ultrawarm) entities must not inherit the Overworld owner's flag.
fn lava_motion_scale_for_dim(dim: DimId) -> f64 {
    fluid_push_scale(EntityFluidKind::Lava, crate::dim_ultrawarm(dim))
}

/// `btn.a` offsets 8–53: `d = getGravity()`, lowered to `0.01` while descending under
/// `MobEffects.SLOW_FALLING`.
fn living_gravity(falling: bool, slow_falling: bool) -> f64 {
    if falling && slow_falling {
        SLOW_FALLING_GRAVITY
    } else {
        LIVING_GRAVITY
    }
}

/// 1.21.1 `LivingEntity.getFluidFallingAdjustedMovement(double, boolean, Vec3)`
/// (`btn.a(DZLexc;)Lexc;`, offsets 0–100): no adjustment for zero gravity or a sprinting
/// entity; otherwise `y - d / 16`, with the `-0.003` terminal frame that makes a sinking
/// entity hover instead of accelerating without bound.
pub(crate) fn fluid_falling_adjusted_movement(
    gravity: f64,
    falling: bool,
    vel: [f64; 3],
    sprinting: bool,
) -> [f64; 3] {
    if gravity == 0.0 || sprinting {
        return vel;
    }
    let adjusted = vel[1] - gravity / FLUID_FALLING_DIVISOR;
    let y = if falling
        && (vel[1] - FLUID_FALLING_PROBE).abs() >= FLUID_FALLING_TERMINAL
        && adjusted.abs() < FLUID_FALLING_TERMINAL
    {
        -FLUID_FALLING_TERMINAL
    } else {
        adjusted
    };
    [vel[0], y, vel[2]]
}

/// 1.21.1 `Entity.getInputVector(Vec3, float, float)` (`bsr.b(Lexc;FF)Lexc;`, offsets 0–104):
/// zero below `1.0E-7`, normalized above unit length, scaled by `amount` and rotated by yaw.
pub(crate) fn fluid_input_vector(input: [f64; 3], amount: f32, yaw_deg: f32) -> [f64; 3] {
    let len_sq = input[0] * input[0] + input[1] * input[1] + input[2] * input[2];
    if len_sq < INPUT_VECTOR_EPSILON {
        return [0.0, 0.0, 0.0];
    }
    let base = if len_sq > 1.0 {
        fluid_vec3_normalize(input)
    } else {
        input
    };
    let amt = f64::from(amount);
    let scaled = [base[0] * amt, base[1] * amt, base[2] * amt];
    let rad = yaw_deg * DEG_TO_RAD;
    let sin = f64::from(crate::generation_math::mth_sin(rad));
    let cos = f64::from(crate::generation_math::mth_cos(rad));
    [
        scaled[0] * cos - scaled[2] * sin,
        scaled[1],
        scaled[2] * cos + scaled[0] * sin,
    ]
}

/// 1.21.1 `Entity.isFree(double, double, double)` (`bsr.g(DDD)Z`): `Level.noCollision` for the
/// entity's current AABB moved by that offset vector. Only the block half is modelled — the entity half needs the
/// level's entity-AABB query, and this server's mob lacks one (the mob push grid excludes the
/// querying mob rather than answering obstruction).
/// `entity_is_free_blocks` on the dimension's own block view.
fn entity_is_free_blocks_dim(dim: DimId, aabb: EntityAabb) -> bool {
    !any_block_collision_box_dim(dim, aabb.min(), aabb.max())
}

/// The `LivingEntity.travel` inputs the fluid branches read, separated from the mob so the step
/// stays pure.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LivingTravelContext {
    /// `d` from `btn.a` offsets 8–53.
    pub(crate) gravity: f64,
    /// `bl` — `getDeltaMovement().y <= 0.0` sampled at branch entry.
    pub(crate) falling: bool,
    pub(crate) sprinting: bool,
    pub(crate) on_ground: bool,
    pub(crate) on_climbable: bool,
    /// `Attributes.WATER_MOVEMENT_EFFICIENCY` (`buw.E`); `0.0` for every vanilla mob.
    pub(crate) water_movement_efficiency: f32,
    pub(crate) dolphins_grace: bool,
    /// `LivingEntity.speed` (field `cg`, `btn.fj()`), only read by the efficiency term.
    pub(crate) speed: f32,
    /// `getFluidHeight(tag)` — the `max_height` of `updateFluidHeightAndDoFluidPushing`.
    pub(crate) fluid_height: f64,
    /// `getFluidJumpThreshold()`.
    pub(crate) jump_threshold: f64,
}

impl Default for LivingTravelContext {
    fn default() -> Self {
        Self {
            gravity: LIVING_GRAVITY,
            falling: true,
            sprinting: false,
            on_ground: true,
            on_climbable: false,
            water_movement_efficiency: 0.0,
            dolphins_grace: false,
            speed: 0.0,
            fluid_height: 0.0,
            jump_threshold: 0.4,
        }
    }
}

/// The result of one fluid branch: the entity's `deltaMovement` after it and the position delta
/// its `Entity.move(MoverType.SELF, …)` call applied.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FluidTravelOutcome {
    pub(crate) vel: [f64; 3],
    pub(crate) moved: [f64; 3],
}

/// One `LivingEntity.travel` fluid step (`btn.a(Lexc;)V` offsets 67–561). `move_fn` is
/// `Entity.move(MoverType.SELF, delta)` returning the applied delta and `horizontalCollision`;
/// `is_free` is `Entity.isFree(Vec3)`.
pub(crate) fn travel_fluid_step(
    kind: EntityFluidKind,
    vel: [f64; 3],
    input: [f64; 3],
    yaw_deg: f32,
    ctx: LivingTravelContext,
    move_fn: &mut dyn FnMut([f64; 3]) -> ([f64; 3], bool),
    is_free: &dyn Fn([f64; 3]) -> bool,
) -> FluidTravelOutcome {
    let (moved, mut v, horizontal_collision) = match kind {
        EntityFluidKind::Water => {
            // `f` = getWaterSlowDown()/sprint/dolphins, `g` = moveRelative amount, `h` = efficiency.
            let mut f = if ctx.sprinting {
                WATER_SPRINT_SLOW_DOWN
            } else {
                WATER_SLOW_DOWN
            };
            let mut g = FLUID_MOVE_RELATIVE;
            let mut h = ctx.water_movement_efficiency;
            if !ctx.on_ground {
                h *= 0.5;
            }
            if h > 0.0 {
                f += (WATER_MOVEMENT_EFFICIENCY_SLOW_DOWN - f) * h;
                g += (ctx.speed - g) * h;
            }
            if ctx.dolphins_grace {
                f = DOLPHINS_GRACE_SLOW_DOWN;
            }
            let rel = fluid_input_vector(input, g, yaw_deg);
            let asked = [vel[0] + rel[0], vel[1] + rel[1], vel[2] + rel[2]];
            let (moved, horizontal) = move_fn(asked);
            let mut out = if horizontal && ctx.on_climbable {
                [asked[0], FLUID_CLIMBABLE_LIFT, asked[2]]
            } else {
                asked
            };
            out = [
                out[0] * f64::from(f),
                out[1] * WATER_VERTICAL_DRAG,
                out[2] * f64::from(f),
            ];
            out = fluid_falling_adjusted_movement(ctx.gravity, ctx.falling, out, ctx.sprinting);
            (moved, out, horizontal)
        }
        EntityFluidKind::Lava => {
            let rel = fluid_input_vector(input, FLUID_MOVE_RELATIVE, yaw_deg);
            let asked = [vel[0] + rel[0], vel[1] + rel[1], vel[2] + rel[2]];
            let (moved, horizontal) = move_fn(asked);
            let mut out = if ctx.fluid_height <= ctx.jump_threshold {
                let dragged = [
                    asked[0] * LAVA_DRAG,
                    asked[1] * WATER_VERTICAL_DRAG,
                    asked[2] * LAVA_DRAG,
                ];
                fluid_falling_adjusted_movement(ctx.gravity, ctx.falling, dragged, ctx.sprinting)
            } else {
                [
                    asked[0] * LAVA_DRAG,
                    asked[1] * LAVA_DRAG,
                    asked[2] * LAVA_DRAG,
                ]
            };
            // `if (d != 0.0) deltaMovement = deltaMovement.add(0.0, -d / 4.0, 0.0)`
            if ctx.gravity != 0.0 {
                out[1] -= ctx.gravity / LAVA_GRAVITY_DIVISOR;
            }
            (moved, out, horizontal)
        }
    };

    // `if (horizontalCollision && isFree(v.x, v.y + 0.6 - getY() + e, v.z)) v = (v.x, 0.3, v.z)`:
    // `e` is `getY()` sampled before the move, so the probe reduces to `v.y + 0.6 - moved.y`.
    if horizontal_collision {
        let probe = [v[0], v[1] + FLUID_FREE_PROBE - moved[1], v[2]];
        if is_free(probe) {
            v = [v[0], FLUID_FREE_LIFT, v[2]];
        }
    }
    FluidTravelOutcome { vel: v, moved }
}

/// `updateFluidHeightAndDoFluidPushing` for a mob at `pos` with its own `deltaMovement` in
/// flight, which is what vanilla samples for the `0.0045000000000000005` minimum-speed guard,
/// on the dimension's own block view.
#[cfg(all(test, megu_vanilla_data))]
fn mob_water_state_vel_dim(
    dim: DimId,
    etype: i64,
    pos: [f64; 3],
    vel: [f64; 3],
) -> FluidPushResult {
    let (w, h) = mob_dimensions(etype);
    let aabb = EntityAabb::from_dimensions(pos[0], pos[1], pos[2], w, h);
    update_fluid_height_and_push_with(
        aabb,
        EntityFluidKind::Water,
        WATER_MOTION_SCALE,
        true,
        false,
        vel,
        &|bx, by, bz| block_at_loaded_dim(dim, bx, by, bz).unwrap_or(0),
    )
}

/// Retained-capacity bound for the per-tick fluid sweep cell list. A mob AABB
/// covers single-digit block cells; the bound only guards a pathological AABB
/// from pinning a peak allocation in the thread-local buffer.
const FLUID_SWEEP_KEEP: usize =
    256 * 1024 / std::mem::size_of::<(i32, i32, i32, EntityFluidState)>();

thread_local! {
    static FLUID_SWEEP_CELLS: std::cell::RefCell<Vec<(i32, i32, i32, EntityFluidState)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Borrow the per-thread fluid sweep cell list. `block_at` never reaches back
/// into it, but a reentrant caller still falls back to a fresh `Vec`.
fn with_fluid_sweep_cells<R>(
    f: impl FnOnce(&mut Vec<(i32, i32, i32, EntityFluidState)>) -> R,
) -> R {
    FLUID_SWEEP_CELLS.with(|cell| match cell.try_borrow_mut() {
        Ok(mut cells) => {
            let result = f(&mut cells);
            if cells.capacity() > FLUID_SWEEP_KEEP {
                cells.shrink_to(FLUID_SWEEP_KEEP);
            }
            result
        }
        Err(_) => f(&mut Vec::new()),
    })
}

/// Record every `(bx, by, bz, fluid state)` inside `aabb`'s deflated sweep
/// window into `out`, preserving the (x, y, z) visit order so replaying the
/// list accumulates pushes exactly as the boxed loop did. The window itself is
/// `megu_core::entity_fluid::fluid_sweep_window`, so the deflate and the
/// `floor`/`ceil` bounds cannot drift from the boxed sweep.
fn fluid_sweep_cells(
    aabb: EntityAabb,
    get_block: &impl Fn(i32, i32, i32) -> u32,
    out: &mut Vec<(i32, i32, i32, EntityFluidState)>,
) -> FluidAabb {
    out.clear();
    let deflated: FluidAabb = aabb.deflate(0.001).into();
    let window = megu_core::entity_fluid::fluid_sweep_window(deflated);
    for bx in window.x0..window.x1 {
        for by in window.y0..window.y1 {
            for bz in window.z0..window.z1 {
                if let Some(fs) = entity_fluid_state_of(get_block(bx, by, bz)) {
                    out.push((bx, by, bz, fs));
                }
            }
        }
    }
    deflated
}

/// One deflated AABB pass answering the standalone water and lava sweeps
/// together: a dry sweep skips every per-kind check after
/// a single scan, and a lava-only mob no longer pays a second full block
/// rescan. Water's result is identical to the standalone call; lava's `push`
/// is materialized only when water is dry, matching what the caller consumed
/// before (a mob already in water never read the lava push).
fn fluid_sweep_states(
    dim: DimId,
    aabb: EntityAabb,
    vel: [f64; 3],
    get_block: &impl Fn(i32, i32, i32) -> u32,
) -> (FluidPushResult, FluidPushResult) {
    with_fluid_sweep_cells(|cells| {
        let deflated = fluid_sweep_cells(aabb, get_block, cells);
        let water = megu_core::entity_fluid::fluid_result_from_cells(
            cells,
            deflated,
            EntityFluidKind::Water,
            WATER_MOTION_SCALE,
            true,
            false,
            vel,
            &fluid_cell_lookup(get_block),
        );
        let lava = megu_core::entity_fluid::fluid_result_from_cells(
            cells,
            deflated,
            EntityFluidKind::Lava,
            lava_motion_scale_for_dim(dim),
            !water.in_fluid,
            false,
            vel,
            &fluid_cell_lookup(get_block),
        );
        (water, lava)
    })
}

/// `mob_fluid_states_vel` on the dimension's own block view.
fn mob_fluid_states_vel_dim(
    dim: DimId,
    etype: i64,
    pos: [f64; 3],
    vel: [f64; 3],
) -> (FluidPushResult, FluidPushResult) {
    let (w, h) = mob_dimensions(etype);
    let aabb = EntityAabb::from_dimensions(pos[0], pos[1], pos[2], w, h);
    fluid_sweep_states(dim, aabb, vel, &|bx, by, bz| {
        block_at_loaded_dim(dim, bx, by, bz).unwrap_or(0)
    })
}

/// One `LivingEntity.travel` fluid tick for a mob.
///
/// Returns the position delta the branch applied, or `None` when the mob is in neither fluid — in
/// which case the stored `deltaMovement` is cleared, which is the non-fluid branch's friction.
/// The fluid current push is added to the velocity first, because `Entity.baseTick` runs
/// `updateInWaterStateAndDoFluidPushing` (and its `addDeltaMovement`) before `travel`.
pub(crate) fn mob_fluid_travel_tick(
    m: &Arc<Mob>,
    mp: &mut (f64, f64, f64, f32, f32),
) -> Option<FluidTravelOutcome> {
    let (w, h) = mob_dimensions(m.etype);
    let pos = [mp.0, mp.1, mp.2];
    let mut vel = *m.vel.lock_unpoison();
    let (water, lava) = mob_fluid_states_vel_dim(m.dim, m.etype, pos, vel);
    let (kind, state) = if water.in_fluid {
        (EntityFluidKind::Water, water)
    } else if lava.max_height > 0.0 {
        (EntityFluidKind::Lava, lava)
    } else {
        if vel != [0.0; 3] {
            *m.vel.lock_unpoison() = [0.0; 3];
        }
        return None;
    };
    vel = [
        vel[0] + state.push[0],
        vel[1] + state.push[1],
        vel[2] + state.push[2],
    ];
    let on_ground = mob_has_support_dim(m.dim, m.etype, pos[0], pos[1], pos[2]);
    let ctx = LivingTravelContext {
        // `MobEffects.SLOW_FALLING` cannot be raised here: this server keeps effects on `Client`
        // (`effs`), not on `Mob`, so the second argument is the vanilla default.
        gravity: living_gravity(vel[1] <= 0.0, false),
        falling: vel[1] <= 0.0,
        on_ground,
        fluid_height: state.max_height,
        jump_threshold: fluid_jump_threshold(mob_eye_height(m.etype)),
        ..LivingTravelContext::default()
    };
    let applied_move = std::cell::Cell::new([0.0; 3]);
    let mut move_fn = |delta: [f64; 3]| {
        let aabb = EntityAabb::from_dimensions(pos[0], pos[1], pos[2], w, h);
        // `Attributes.STEP_HEIGHT` (`buw.B`) default `0.6f`; `Entity.move` runs `collide`.
        let res = entity_collide_world_dim(m.dim, aabb, delta, on_ground, 0.6, &[]);
        applied_move.set(res.delta);
        (res.delta, res.horizontal_collision)
    };
    // `Entity.isFree(x,y,z)` moves the *post-move* bounding box by an offset vector;
    // it does not reinterpret that vector as an absolute position.
    let is_free = |p: [f64; 3]| {
        let applied = applied_move.get();
        entity_is_free_blocks_dim(
            m.dim,
            EntityAabb::from_dimensions(
                pos[0] + applied[0] + p[0],
                pos[1] + applied[1] + p[1],
                pos[2] + applied[2] + p[2],
                w,
                h,
            ),
        )
    };
    let out = travel_fluid_step(kind, vel, [0.0; 3], mp.3, ctx, &mut move_fn, &is_free);
    mp.0 += out.moved[0];
    mp.1 += out.moved[1];
    mp.2 += out.moved[2];
    *m.vel.lock_unpoison() = out.vel;
    Some(out)
}

#[cfg(test)]
mod entity_fluid_single_source_tests {
    use super::*;

    #[test]
    fn player_pose_eye_heights_match_vanilla_1211() {
        for (pose, expected) in [
            (PlayerEyePose::Standing, 1.62),
            (PlayerEyePose::Crouching, 1.27),
            (PlayerEyePose::Swimming, 0.40),
            (PlayerEyePose::Sleeping, 0.20),
            (PlayerEyePose::FallFlying, 0.40),
        ] {
            assert_eq!(player_eye_height_for_pose(pose), expected, "{pose:?}");
        }
        assert_eq!(player_eye_height(false, false), 1.62);
        assert_eq!(player_eye_height(true, false), 1.27);
        assert_eq!(player_eye_height(false, true), 0.40);
        assert_eq!(
            player_eye_height_for_pose(player_eye_pose_from_flags(
                false, false, false, true, false
            )),
            0.20
        );
    }

    /// `Player.updatePlayerPose`'s crouch arm is `isShiftKeyDown() &&
    /// !abilities.flying`, so a sneaking creative/spectator flyer keeps the
    /// `1.62` standing eye height. The old two-flag helper answered `1.27` for
    /// it because the `abilities.flying` bit was never an input.
    #[test]
    fn player_eye_height_honours_abilities_flying() {
        assert_eq!(player_eye_height_for_state(true, false, true), 1.62);
        assert_eq!(player_eye_height_for_state(true, false, false), 1.27);
        // Fall-flying and swimming keep their own poses regardless of the bit.
        assert_eq!(player_eye_height_for_state(true, true, true), 0.40);
        assert_eq!(player_eye_height_for_state(false, false, true), 1.62);
        // The backwards-compatible two-flag form is the on-foot default.
        assert_eq!(player_eye_height(true, false), 1.27);
    }

    #[test]
    fn registry_lookup_covers_every_entity_type() {
        assert_eq!(entity_registry_1211().len(), 130);
        for id in 0i64..130 {
            let spec = entity_spec_by_id(id).expect("every protocol id in 0..130 is dense");
            assert_eq!(spec.id, id);
            assert_eq!(mob_eye_height(id), spec.eye_height, "eye height id {id}");
            assert_eq!(mob_fire_immune(id), spec.fire_immune, "fire immunity id {id}");
        }
        assert_eq!(mob_eye_height(-1), 1.53);
    }

    #[test]
    fn former_eye_height_override_ids_keep_exact_vanilla_values() {
        if !crate::entity_registry_facts_loaded() {
            return;
        }
        for (id, expected) in [
            (15, 0.35),   // cat
            (16, 0.45),   // cave_spider
            (19, 0.644),  // chicken
            (22, 1.3),    // cow
            (27, 1.74),   // drowned
            (33, 2.55),   // enderman
            (48, 0.4),    // glow_squid
            (54, 1.74),   // husk
            (87, 1.235),  // sheep
            (91, 1.74),   // skeleton
            (100, 0.65),  // spider
            (101, 0.4),   // squid
            (102, 1.74),  // stray
            (113, 1.62),  // villager
            (118, 1.62),  // witch
            (122, 0.68),  // wolf
            (124, 1.74),  // zombie
            (126, 1.74),  // zombie_villager
        ] {
            assert_eq!(mob_eye_height(id), expected, "id {id}");
        }
    }

    #[test]
    fn former_fire_immune_mob_ids_match_the_registry() {
        if !crate::entity_registry_facts_loaded() {
            return;
        }
        for id in [8, 31, 45, 67, 88, 103, 112, 116, 119, 120, 123, 127] {
            assert!(mob_fire_immune(id), "id {id}");
        }
        for id in [19, 22, 27, 78, 91, 100, 124, 126] {
            assert!(!mob_fire_immune(id), "id {id}");
        }
        assert!(!mob_fire_immune(-1));
    }
}

#[cfg(test)]
mod fluid_travel_regression_tests {
    use super::*;

    fn identity_move(delta: [f64; 3]) -> ([f64; 3], bool) {
        (delta, false)
    }

    #[test]
    fn lava_push_scale_is_selected_by_entity_dimension() {
        assert_eq!(lava_motion_scale_for_dim(DimId::Nether), 0.007);
        assert_eq!(
            lava_motion_scale_for_dim(DimId::Overworld),
            0.0023333333333333335
        );
        assert_eq!(
            lava_motion_scale_for_dim(DimId::End),
            0.0023333333333333335
        );
        assert_eq!(fluid_push_scale(EntityFluidKind::Water, true), 0.014);
        assert_eq!(fluid_push_scale(EntityFluidKind::Water, false), 0.014);
    }

    #[test]
    fn fluid_travel_water_and_lava_use_vanilla_drag_constants() {
        let mut water_move = identity_move;
        let water = travel_fluid_step(
            EntityFluidKind::Water,
            [0.1, -0.1, 0.1],
            [0.0; 3],
            0.0,
            LivingTravelContext::default(),
            &mut water_move,
            &|_| false,
        );
        assert_eq!(water.vel[0], 0.1 * f64::from(WATER_SLOW_DOWN));
        assert_eq!(water.vel[2], 0.1 * f64::from(WATER_SLOW_DOWN));
        assert_eq!(
            water.vel[1],
            -0.1 * WATER_VERTICAL_DRAG - LIVING_GRAVITY / FLUID_FALLING_DIVISOR
        );

        let mut shallow_move = identity_move;
        let shallow_lava = travel_fluid_step(
            EntityFluidKind::Lava,
            [0.1, -0.1, 0.1],
            [0.0; 3],
            0.0,
            LivingTravelContext {
                fluid_height: 0.4,
                jump_threshold: 0.4,
                ..LivingTravelContext::default()
            },
            &mut shallow_move,
            &|_| false,
        );
        assert_eq!(shallow_lava.vel[0], 0.05);
        assert_eq!(
            shallow_lava.vel[1],
            -0.1 * WATER_VERTICAL_DRAG
                - LIVING_GRAVITY / FLUID_FALLING_DIVISOR
                - LIVING_GRAVITY / LAVA_GRAVITY_DIVISOR
        );

        let mut deep_move = identity_move;
        let deep_lava = travel_fluid_step(
            EntityFluidKind::Lava,
            [0.1, -0.1, 0.1],
            [0.0; 3],
            0.0,
            LivingTravelContext {
                fluid_height: 0.4000000000000001,
                jump_threshold: 0.4,
                ..LivingTravelContext::default()
            },
            &mut deep_move,
            &|_| false,
        );
        assert_eq!(deep_lava.vel[0], 0.05);
        assert_eq!(deep_lava.vel[1], -0.1 * LAVA_DRAG - LIVING_GRAVITY / LAVA_GRAVITY_DIVISOR);
    }

    #[test]
    fn fluid_horizontal_collision_escape_probes_offset_space_and_lifts_03() {
        let seen = std::cell::Cell::new([0.0; 3]);
        let mut collide_move = |delta: [f64; 3]| ([delta[0], -0.2, delta[2]], true);
        let is_free = |probe: [f64; 3]| {
            seen.set(probe);
            true
        };
        let out = travel_fluid_step(
            EntityFluidKind::Water,
            [0.1, -0.1, 0.1],
            [0.0; 3],
            0.0,
            LivingTravelContext::default(),
            &mut collide_move,
            &is_free,
        );
        let dragged_y = -0.1 * WATER_VERTICAL_DRAG - LIVING_GRAVITY / FLUID_FALLING_DIVISOR;
        assert_eq!(
            seen.get(),
            [
                0.1 * f64::from(WATER_SLOW_DOWN),
                dragged_y + FLUID_FREE_PROBE - (-0.2),
                0.1 * f64::from(WATER_SLOW_DOWN),
            ]
        );
        assert_eq!(out.vel[1], FLUID_FREE_LIFT);
    }
}

#[cfg(all(test, megu_vanilla_data))]
mod entity_fluid_tests {
    use super::*;

    /// The pure `getFlow` now lives in `megu_core::entity_fluid`; these tests
    /// keep their `BReg` state-id spelling through this one adapter.
    fn fluid_flow_with(
        x: i32,
        y: i32,
        z: i32,
        fs: EntityFluidState,
        get_block: &impl Fn(i32, i32, i32) -> u32,
    ) -> [f64; 3] {
        megu_core::entity_fluid::fluid_flow_with(x, y, z, fs, &fluid_cell_lookup(get_block))
    }

    struct FluidTestWorldSnapshot {
        world: HashMap<DimChunkKey, HashMap<u32, u32>>,
        mobs: MobStore,
        region: Region,
    }

    impl FluidTestWorldSnapshot {
        fn take() -> Self {
            // Use the same world -> mobs -> region order in capture and
            // restore, with each mutex guard scoped to its own statement.
            let world = world().take_all();
            let mobs = {
                let mut guard = mobs().lock_unpoison();
                std::mem::take(&mut *guard)
            };
            let region = {
                let mut guard = region().lock_unpoison();
                std::mem::take(&mut *guard)
            };
            Self { world, mobs, region }
        }
    }

    impl std::ops::Drop for FluidTestWorldSnapshot {
        fn drop(&mut self) {
            world().restore_all(std::mem::take(&mut self.world));
            *mobs().lock_unpoison() = std::mem::take(&mut self.mobs);
            *region().lock_unpoison() = std::mem::take(&mut self.region);
        }
    }

    fn fluid_test_mob(
        dim: DimId,
        eid: i32,
        etype: i64,
        x: f64,
        y: f64,
        z: f64,
    ) -> Arc<Mob> {
        Arc::new(Mob {
            dim,
            eid,
            uuid: [eid as u8; 16],
            etype,
            pos: Mutex::new((x, y, z, 0.0, 0.0)),
            hp: Mutex::new(20.0),
            hurt: Mutex::new(MobHurt { last_hit: Instant::now() - Duration::from_secs(10), hurt_at: Instant::now() - Duration::from_secs(10), last_hurt_tick: None }),
            vel: Mutex::new([0.0; 3]),
            fuse: std::sync::atomic::AtomicI32::new(0),
            fire_ticks: std::sync::atomic::AtomicI32::new(0),
            love: std::sync::atomic::AtomicI32::new(0),
            air: std::sync::atomic::AtomicI32::new(server_ticks(AIR_SUPPLY_GT) as i32),
        })
    }

    #[test]
    fn entity_fluid_height_and_has_same_above_water_lava_waterlogged_and_kelp() {
        crate::test_support::require_vanilla_data();
        let reg = crate::block_registry::breg().unwrap();
        let stone = name_to_state("stone").unwrap();

        // LiquidBlock levels 0..=15 for water (80..=95) and lava (96..=111).
        for lvl in 0u32..=15 {
            let w = 80 + lvl;
            let l = 96 + lvl;
            let expected_num = if lvl == 0 || lvl >= 8 { 8 } else { 8 - lvl };
            let expected_h = expected_num as f32 / 9.0f32;
            let world_w = |x: i32, y: i32, z: i32| if (x, y, z) == (0, 64, 0) { w } else { 0 };
            let world_l = |x: i32, y: i32, z: i32| if (x, y, z) == (0, 64, 0) { l } else { 0 };
            assert_eq!(
                fluid_height_with(0, 64, 0, &world_w),
                Some((EntityFluidKind::Water, expected_h)),
                "water level {lvl}"
            );
            assert_eq!(
                fluid_height_with(0, 64, 0, &world_l),
                Some((EntityFluidKind::Lava, expected_h)),
                "lava level {lvl}"
            );
            // hasSameAbove -> 1.0f when same fluid is at y+1.
            let world_ww = |x: i32, y: i32, z: i32| {
                if (x, y, z) == (0, 64, 0) {
                    w
                } else if (x, y, z) == (0, 65, 0) {
                    81
                } else {
                    0
                }
            };
            let world_ll = |x: i32, y: i32, z: i32| {
                if (x, y, z) == (0, 64, 0) {
                    l
                } else if (x, y, z) == (0, 65, 0) {
                    97
                } else {
                    0
                }
            };
            assert_eq!(
                fluid_height_with(0, 64, 0, &world_ww),
                Some((EntityFluidKind::Water, 1.0f32)),
                "water hasSameAbove at level {lvl}"
            );
            assert_eq!(
                fluid_height_with(0, 64, 0, &world_ll),
                Some((EntityFluidKind::Lava, 1.0f32)),
                "lava hasSameAbove at level {lvl}"
            );
        }

        // Cross-fluid or solid above does NOT trigger hasSameAbove.
        let world_cross = |x: i32, y: i32, z: i32| {
            if (x, y, z) == (0, 64, 0) {
                80
            } else if (x, y, z) == (0, 65, 0) {
                96
            } else {
                0
            }
        };
        assert_eq!(
            fluid_height_with(0, 64, 0, &world_cross),
            Some((EntityFluidKind::Water, 8.0f32 / 9.0f32))
        );
        let world_solid_above = |x: i32, y: i32, z: i32| {
            if (x, y, z) == (0, 64, 0) {
                80
            } else if (x, y, z) == (0, 65, 0) {
                stone
            } else {
                0
            }
        };
        assert_eq!(
            fluid_height_with(0, 64, 0, &world_solid_above),
            Some((EntityFluidKind::Water, 8.0f32 / 9.0f32))
        );

        // Waterlogged slab + always-waterlogged plants (kelp, kelp_plant, seagrass, tall_seagrass, bubble_column).
        let wl_slab = reg
            .checked_state(
                "minecraft:oak_slab",
                &[
                    ("type".into(), "bottom".into()),
                    ("waterlogged".into(), "true".into()),
                ],
            )
            .unwrap();
        let dry_slab = reg
            .checked_state(
                "minecraft:oak_slab",
                &[
                    ("type".into(), "bottom".into()),
                    ("waterlogged".into(), "false".into()),
                ],
            )
            .unwrap();
        assert_eq!(
            fluid_height_with(0, 64, 0, &|x, y, z| if (x, y, z) == (0, 64, 0) {
                dry_slab
            } else {
                0
            }),
            None
        );
        for name in [
            "kelp",
            "kelp_plant",
            "seagrass",
            "tall_seagrass",
            "bubble_column",
        ] {
            let st = name_to_state(name).unwrap();
            assert_eq!(
                fluid_height_with(0, 64, 0, &|x, y, z| if (x, y, z) == (0, 64, 0) {
                    st
                } else {
                    0
                }),
                Some((EntityFluidKind::Water, 8.0f32 / 9.0f32)),
                "{name} must report water source height"
            );
        }
        // Waterlogged slab below water reports 1.0f via hasSameAbove.
        assert_eq!(
            fluid_height_with(0, 64, 0, &|x, y, z| {
                if (x, y, z) == (0, 64, 0) {
                    wl_slab
                } else if (x, y, z) == (0, 65, 0) {
                    80
                } else {
                    0
                }
            }),
            Some((EntityFluidKind::Water, 1.0f32))
        );
    }

    #[test]
    fn entity_fluid_get_flow_horizontal_slope_stepdown_and_falling() {
        crate::test_support::require_vanilla_data();
        let stone = name_to_state("stone").unwrap();
        let ice = name_to_state("ice").unwrap();

        // Source (8/9) at (0,64,0) flowing east into level 1 (7/9) at (1,64,0), flanked by stone walls.
        let flow_east = fluid_flow_with(
            0,
            64,
            0,
            entity_fluid_state_of(80).unwrap(),
            &|x, y, z| match (x, y, z) {
                (0, 64, 0) => 80,
                (1, 64, 0) => 81,
                (-1, 64, 0) | (0, 64, -1) | (0, 64, 1) => stone,
                _ => 0,
            },
        );
        assert!(
            (flow_east[0] - 1.0).abs() < 1e-6 && flow_east[1] == 0.0 && flow_east[2].abs() < 1e-6,
            "expected +X unit flow, got {flow_east:?}"
        );

        // Step-down into empty air at (1,64,0) above water at (1,63,0): flows +X.
        let flow_stepdown = fluid_flow_with(
            0,
            64,
            0,
            entity_fluid_state_of(81).unwrap(),
            &|x, y, z| match (x, y, z) {
                (0, 64, 0) => 81,
                (1, 63, 0) => 88, // falling water below empty neighbor
                (-1, 64, 0) | (0, 64, -1) | (0, 64, 1) => stone,
                _ => 0,
            },
        );
        assert!(
            (flow_stepdown[0] - 1.0).abs() < 1e-6 && flow_stepdown[1] == 0.0,
            "step-down should flow toward +X dropoff: {flow_stepdown:?}"
        );

        // Falling water (level 8) next to solid stone face picks up downward -6.0 component before normalize.
        let flow_fall_wall = fluid_flow_with(
            0,
            64,
            0,
            entity_fluid_state_of(88).unwrap(),
            &|x, y, z| match (x, y, z) {
                (0, 64, 0) => 88,
                (1, 64, 0) => stone,
                _ => 0,
            },
        );
        assert!(
            (flow_fall_wall[1] + 1.0).abs() < 1e-6,
            "falling water against stone wall should normalize to -Y: {flow_fall_wall:?}"
        );

        // Falling water next to IceBlock (`djw`) does NOT treat ice as solid face.
        let flow_fall_ice = fluid_flow_with(
            0,
            64,
            0,
            entity_fluid_state_of(88).unwrap(),
            &|x, y, z| match (x, y, z) {
                (0, 64, 0) => 88,
                (1, 64, 0) => ice,
                _ => 0,
            },
        );
        assert_eq!(
            flow_fall_ice,
            [0.0, 0.0, 0.0],
            "falling water next to IceBlock must not add -6.0 downward pull"
        );
    }

    #[test]
    fn entity_fluid_update_height_and_push_motion_scale_and_player_vs_mob() {
        crate::test_support::require_vanilla_data();
        let stone = name_to_state("stone").unwrap();

        // AABB flush at x = 1.0 next to water at (1, 64, 0): deflate(0.001) makes max_x = 0.999 -> NOT in water.
        let flush_box = EntityAabb::from_min_max([0.0, 64.0, 0.0], [1.0, 65.0, 1.0]);
        let world_edge = |x: i32, y: i32, z: i32| if (x, y, z) == (1, 64, 0) { 80 } else { 0 };
        let res_flush = update_fluid_height_and_push_with(
            flush_box,
            EntityFluidKind::Water,
            WATER_MOTION_SCALE,
            true,
            false,
            [0.0; 3],
            &world_edge,
        );
        assert!(!res_flush.in_fluid);
        assert_eq!(res_flush.max_height, 0.0);

        // Crossing past 1.001 into x = 1.002 -> deflated max_x = 1.001 -> ceil = 2 -> IN water.
        let grazing_box = EntityAabb::from_min_max([0.0, 64.0, 0.0], [1.002, 65.0, 1.0]);
        let res_graze = update_fluid_height_and_push_with(
            grazing_box,
            EntityFluidKind::Water,
            WATER_MOTION_SCALE,
            false,
            false,
            [0.0; 3],
            &world_edge,
        );
        assert!(res_graze.in_fluid);
        assert!((res_graze.max_height - (f64::from(64.0f32 + 8.0f32 / 9.0f32) - 64.001)).abs() < 1e-6);

        // Shallow sub-0.4 depth in flowing water: mob normalizes direction, so push magnitude >= 0.014 (WATER_MOTION_SCALE).
        // Meanwhile player does NOT normalize averaged vector, so shallow flow < 0.0045 gets boosted to FLUID_PUSH_MIN_SPEED when stationary.
        let shallow_box = EntityAabb::from_min_max([0.2, 64.75, 0.2], [0.8, 66.55, 0.8]);
        let world_flow = |x: i32, y: i32, z: i32| match (x, y, z) {
            (0, 64, 0) => 80,
            (1, 64, 0) => 81,
            (-1, 64, 0) | (0, 64, -1) | (0, 64, 1) => stone,
            _ => 0,
        };
        let push_mob = update_fluid_height_and_push_with(
            shallow_box,
            EntityFluidKind::Water,
            WATER_MOTION_SCALE,
            true,
            false,
            [0.0; 3],
            &world_flow,
        );
        assert!(push_mob.in_fluid);
        assert!((push_mob.push[0] - WATER_MOTION_SCALE).abs() < 1e-9);

        let push_player_stationary = update_fluid_height_and_push_with(
            shallow_box,
            EntityFluidKind::Water,
            WATER_MOTION_SCALE,
            true,
            true,
            [0.0; 3],
            &world_flow,
        );
        assert!(
            (push_player_stationary.push[0] - megu_core::entity_fluid::FLUID_PUSH_MIN_SPEED).abs()
                < 1e-12,
            "stationary player in weak sub-0.4 flow must clamp up to FLUID_PUSH_MIN_SPEED: {push_player_stationary:?}"
        );

        let push_player_moving = update_fluid_height_and_push_with(
            shallow_box,
            EntityFluidKind::Water,
            WATER_MOTION_SCALE,
            true,
            true,
            [0.1, 0.0, 0.0],
            &world_flow,
        );
        let expected_unboosted = (64.0f32 + 8.0 / 9.0) as f64 - 64.751;
        assert!(
            (push_player_moving.push[0] - expected_unboosted * WATER_MOTION_SCALE).abs() < 1e-9,
            "moving player must not receive stationary min-speed boost: {push_player_moving:?}"
        );
    }

    #[test]
    fn entity_fluid_eye_immersion_player_poses_and_mobs() {
        if !crate::entity_registry_facts_loaded() {
            return;
        }
        crate::test_support::require_vanilla_data();
        let reg = crate::block_registry::breg().unwrap();
        let wl_slab = reg
            .checked_state(
                "minecraft:oak_slab",
                &[
                    ("type".into(), "bottom".into()),
                    ("waterlogged".into(), "true".into()),
                ],
            )
            .unwrap();
        let bubble = name_to_state("bubble_column").unwrap();

        // Standing player at y=63.0 -> eyeY = 64.62f.
        // Water level 0 at y=64 has surface 64 + 8/9 = 64.8889 > 64.62 -> eye in water.
        let w_src = |x: i32, y: i32, z: i32| if (x, y, z) == (0, 64, 0) { 80 } else { 0 };
        assert!(eye_in_fluid_with(
            0.5,
            63.0,
            0.5,
            player_eye_height(false, false),
            EntityFluidKind::Water,
            &w_src
        ));

        // Water level 3 at y=64 has amount=5 -> surface 64 + 5/9 = 64.5556.
        // Standing (eyeY=64.62) is ABOVE surface (false); crouching (eyeY=64.27) is BELOW surface (true)!
        let w_lvl3 = |x: i32, y: i32, z: i32| if (x, y, z) == (0, 64, 0) { 83 } else { 0 };
        assert!(!eye_in_fluid_with(
            0.5,
            63.0,
            0.5,
            player_eye_height(false, false),
            EntityFluidKind::Water,
            &w_lvl3
        ));
        assert!(eye_in_fluid_with(
            0.5,
            63.0,
            0.5,
            player_eye_height(true, false),
            EntityFluidKind::Water,
            &w_lvl3
        ));

        // Fall-flying eyeHeight = 0.4f at y=64.0 (eyeY=64.4) is immersed in level 3 (64.5556 > 64.4), dry in level 6 (64.2222 < 64.4).
        let w_lvl6 = |x: i32, y: i32, z: i32| if (x, y, z) == (0, 64, 0) { 86 } else { 0 };
        assert!(eye_in_fluid_with(
            0.5,
            64.0,
            0.5,
            player_eye_height(false, true),
            EntityFluidKind::Water,
            &w_lvl3
        ));
        assert!(!eye_in_fluid_with(
            0.5,
            64.0,
            0.5,
            player_eye_height(false, true),
            EntityFluidKind::Water,
            &w_lvl6
        ));

        // Waterlogged slab at eye level triggers eye_in_fluid; bubble_column triggers eye_in_fluid but NOT drowning.
        assert!(eye_in_fluid_with(
            0.5,
            63.0,
            0.5,
            player_eye_height(false, false),
            EntityFluidKind::Water,
            &|x, y, z| if (x, y, z) == (0, 64, 0) { wl_slab } else { 0 }
        ));
        assert!(eye_in_fluid_with(
            0.5,
            63.0,
            0.5,
            player_eye_height(false, false),
            EntityFluidKind::Water,
            &|x, y, z| if (x, y, z) == (0, 64, 0) { bubble } else { 0 }
        ));
        assert!(eye_in_bubble_column_with(
            0.5,
            63.0,
            0.5,
            player_eye_height(false, false),
            &|x, y, z| if (x, y, z) == (0, 64, 0) { bubble } else { 0 }
        ));

        // Mob eye heights: cow (1.3f) vs chicken (0.644f) at y=63.5 in water at y=64..=65.
        // Cow eyeY = 64.8 > 64.5556 (dry in lvl 3), chicken eyeY = 64.144 < 64.5556 (submerged in lvl 3).
        assert!(!eye_in_fluid_with(
            0.5,
            63.5,
            0.5,
            mob_eye_height(22),
            EntityFluidKind::Water,
            &w_lvl3
        ));
        assert!(eye_in_fluid_with(
            0.5,
            63.5,
            0.5,
            mob_eye_height(19),
            EntityFluidKind::Water,
            &w_lvl3
        ));
        assert!((mob_eye_height(16) - 0.45).abs() < 1e-6); // cave_spider
        assert!((mob_eye_height(87) - 1.235).abs() < 1e-6); // sheep
        assert!((mob_eye_height(91) - 1.74).abs() < 1e-6); // skeleton
        assert!((mob_eye_height(124) - 1.74).abs() < 1e-6); // zombie
    }

    #[test]
    fn entity_fluid_is_in_lava_deflate_0_001_boundary_and_flowing_lava() {
        crate::test_support::require_vanilla_data();
        let w_lava_src = |x: i32, y: i32, z: i32| if (x, y, z) == (1, 64, 0) { 96 } else { 0 };
        let w_lava_flow = |x: i32, y: i32, z: i32| if (x, y, z) == (0, 64, 0) { 103 } else { 0 }; // level 7 -> 1/9

        // Flush at x=1.0: deflate(0.001).max_x = 0.999 -> NOT in lava.
        let player_flush = player_bounding_box(0.7, 64.0, 0.5, false, false);
        assert!(!aabb_in_lava_with(player_flush, &w_lava_src));

        // Grazing past 1.001 (center x=0.702 -> max_x=1.002 -> deflated max_x=1.001): IN lava.
        let player_graze = player_bounding_box(0.702, 64.0, 0.5, false, false);
        assert!(aabb_in_lava_with(player_graze, &w_lava_src));

        // Standing at y=64.0 above lava at y=63 (top 63 + 8/9 = 63.8889 < 64.001): NOT in lava.
        let w_lava_below = |x: i32, y: i32, z: i32| if (x, y, z) == (0, 63, 0) { 96 } else { 0 };
        assert!(!aabb_in_lava_with(
            player_bounding_box(0.5, 64.0, 0.5, false, false),
            &w_lava_below
        ));

        // Flowing lava level 7 (height 1/9 = 0.1111 > 0.001) at feet: IN lava.
        assert!(aabb_in_lava_with(
            player_bounding_box(0.5, 64.0, 0.5, false, false),
            &w_lava_flow
        ));

        // Exact tie e == deflated.min_y gives max_height == 0.0, so `fluidHeight > 0.0` is false.
        let exact_tie_y = f64::from(64.0f32 + 1.0f32 / 9.0f32) - 0.001;
        let tie_box = EntityAabb::from_min_max([0.2, exact_tie_y, 0.2], [0.8, exact_tie_y + 1.8, 0.8]);
        assert!(!aabb_in_lava_with(tie_box, &w_lava_flow));
    }

    #[test]
    fn entity_fluid_integration_client_cart_and_mob_tick() {
        if !crate::entity_registry_facts_loaded() {
            return;
        }
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _snap = FluidTestWorldSnapshot::take();
        let reg = crate::block_registry::breg().unwrap();
        let stone = name_to_state("stone").unwrap();
        let wl_rail = reg
            .checked_state("minecraft:rail", &[("waterlogged".into(), "true".into())])
            .unwrap();
        let bubble = name_to_state("bubble_column").unwrap();

        for x in -4..=8 {
            for z in -4..=4 {
                set_block(x, 59, z, stone);
                for y in 60..=72 {
                    set_block(x, y, z, 0);
                }
            }
        }

        // Cart in waterlogged rail and flowing water.
        set_block(0, 60, 0, wl_rail);
        assert!(cart_in_water_dim(DimId::Overworld, [0.5, 60.0625, 0.5]));
        set_block(2, 60, 0, 81); // flowing water level 1 (height 7/9 = 0.7778)
        assert!(cart_in_water_dim(DimId::Overworld, [2.5, 60.0, 0.5]));
        // Cart perched above flowing water height (0.7778 < 0.78 + 0.001) is dry.
        assert!(!cart_in_water_dim(DimId::Overworld, [2.5, 60.78, 0.5]));

        // Client pose drowning & bubble column & flowing lava.
        set_block(4, 61, 0, 83); // level 3 water -> surf 61.5556
        assert!(!player_drowning_submerged(DimId::Overworld, 4.5, 60.0, 0.5, false, false)); // standing eye 61.62
        assert!(player_drowning_submerged(DimId::Overworld, 4.5, 60.0, 0.5, true, false)); // crouching eye 61.27
        set_block(4, 61, 0, bubble);
        assert!(player_eye_in_water(4.5, 60.0, 0.5, false, false));
        assert!(!player_drowning_submerged(DimId::Overworld, 4.5, 60.0, 0.5, false, false));
        // Clear the waterlogged bubble column above before placing lava, so
        // vanilla `LiquidBlock.shouldSpreadLiquid` does not solidify the lava
        // into cobblestone on place.
        set_block(4, 61, 0, 0);
        set_block(4, 60, 0, 102); // flowing lava level 6
        assert!(player_in_lava(DimId::Overworld, 4.5, 60.0, 0.5, false, false));

        // Mob fall-damage cancellation in water (mob_snap_y).
        let cow_water = Arc::new(Mob {
            dim: DimId::Overworld,
            eid: 9501,
            uuid: [1u8; 16],
            etype: 22,
            pos: Mutex::new((6.5, 70.0, 0.5, 0.0, 0.0)),
            hp: Mutex::new(10.0),
            hurt: Mutex::new(MobHurt { last_hit: Instant::now() - Duration::from_secs(10), hurt_at: Instant::now() - Duration::from_secs(10), last_hurt_tick: None }),
            vel: Mutex::new([0.0; 3]),
            fuse: std::sync::atomic::AtomicI32::new(0),
            fire_ticks: std::sync::atomic::AtomicI32::new(0),
            love: std::sync::atomic::AtomicI32::new(0),
            air: std::sync::atomic::AtomicI32::new(server_ticks(AIR_SUPPLY_GT) as i32),
        });
        set_block(6, 60, 0, 80); // 1-deep water over stone at y=59
        {
            let mut mp = cow_water.pos.lock_unpoison();
            crate::sky_tower_parity_tests::mob_snap_y(&cow_water, &mut mp);
            assert!(
                (mp.1 - 60.0).abs() < 1e-6,
                "cow falling into water pool must descend to riverbed 60.0, got {mp:?}"
            );
        }
        assert_eq!(
            *cow_water.hp.lock_unpoison(),
            10.0,
            "landing in water must reset fall distance and deal 0 fall damage"
        );

        // Dry-land fall damage still works.
        let cow_dry = Arc::new(Mob {
            dim: DimId::Overworld,
            eid: 9502,
            uuid: [2u8; 16],
            etype: 22,
            pos: Mutex::new((7.5, 68.0, 0.5, 0.0, 0.0)),
            hp: Mutex::new(10.0),
            hurt: Mutex::new(MobHurt { last_hit: Instant::now() - Duration::from_secs(10), hurt_at: Instant::now() - Duration::from_secs(10), last_hurt_tick: None }),
            vel: Mutex::new([0.0; 3]),
            fuse: std::sync::atomic::AtomicI32::new(0),
            fire_ticks: std::sync::atomic::AtomicI32::new(0),
            love: std::sync::atomic::AtomicI32::new(0),
            air: std::sync::atomic::AtomicI32::new(server_ticks(AIR_SUPPLY_GT) as i32),
        });
        {
            let mut mp = cow_dry.pos.lock_unpoison();
            crate::sky_tower_parity_tests::mob_snap_y(&cow_dry, &mut mp);
            assert!((mp.1 - 60.0).abs() < 1e-6);
        }
        assert_eq!(*cow_dry.hp.lock_unpoison(), 5.0, "8-block dry fall deals 5 dmg");

        // Mob water current push + drowning + lava burn in mob_tick.
        // Build a 1x1 channel along +X from x=-2..=2 at y=60 over stone y=59.
        for x in -2..=2 {
            set_block(x, 60, -1, stone);
            set_block(x, 60, 1, stone);
            set_block(x, 60, 0, 80 + (x + 2) as u32); // 80, 81, 82, 83, 84
        }
        set_block(-3, 60, 0, stone);
        assert!(
            mob_fluid_push_water(22, -0.5, 60.0, 0.5)[0] > 0.0,
            "flowing water channel must push cow +X"
        );
        // Set up dummy client in hot chunk + run mob_tick for drowning, push, and lava burn.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stream = TcpStream::connect(addr).unwrap();
        let _accepted = listener.accept().unwrap();
        let dummy_client = Arc::new(Client {
            eid: 9999,
            uuid: [9u8; 16],
            name: "fluid_tester".to_string(),
            transform: Mutex::new(ClientTransform { dim: DimId::Overworld, pos: (0.5, 65.0, 0.5, 0.0, 0.0, true), fall_from: 65.0, lastp: (0.5, 65.0, 0.5) }),
            teleport: Mutex::new(Default::default()),
            vitals: Mutex::new(ClientVitals { hp: 20.0, absorb: 0.0, xp: 0, hurt: ClientHurt { invulnerable: 0, last_hurt: 0.0 }, hunger: ClientHunger { food: 20, sat: 5.0, walk_acc: 0.0 } }),
            sock: Mutex::new(stream),
            inventory: Mutex::new(ClientInventory { inv: SlotMap::default(), cursor: (0, 0, Vec::new()) }),
            menus: Mutex::new(ClientMenus { drag: (0, Vec::new()), open_chest: None, chest_sync: None, open_furnace: None, craft: SlotMap::default(), craft9: SlotMap::default(), use_on_resend: None }),
            open_table: std::sync::atomic::AtomicBool::new(false),
            actions: Mutex::new(ClientActions { bow_draw: None, dig: None, eat_start: None, last_melee: Instant::now() - Duration::from_secs(10), shield_cd: Instant::now() - Duration::from_secs(10), pearl_cd: Instant::now() - Duration::from_secs(10), portal_at: None, sleeping: None }),
            blocking: std::sync::atomic::AtomicBool::new(false),
            sprinting: std::sync::atomic::AtomicBool::new(false),
            sneaking: std::sync::atomic::AtomicBool::new(false),
            fall_fly: std::sync::atomic::AtomicBool::new(false),
            spawn_invulnerable: AtomicI32::new(0),
            skin: Mutex::new(None),
            seen: Mutex::new(EntityIntSet::default()),
            chunks_state: Mutex::new(ClientChunks { chunks: HashSet::from([(-1, -1), (-1, 0), (0, -1), (0, 0)]), gen_sources: GenSources::default(), chunk_warm: HashMap::new() }),
            chunk_ack: Mutex::new(ChunkFeedback::new(1)),
            gm: std::sync::atomic::AtomicU8::new(1),
            air: std::sync::atomic::AtomicI32::new(server_ticks(AIR_SUPPLY_GT) as i32),
            armor_pts: std::sync::atomic::AtomicI32::new(0),
            respawn: Mutex::new(ClientRespawn { dim: DimId::Overworld, pt: None }),
            view: std::sync::atomic::AtomicI32::new(2),
            in_portal: std::sync::atomic::AtomicBool::new(false),
            held: std::sync::atomic::AtomicI16::new(0),
            effs: Mutex::new(Vec::new()),
            lod_v1_enabled: AtomicBool::new(false),
            underground_revealed: AtomicBool::new(false),
            inv_state_id: AtomicI32::new(0),
            generic_kill_pending: AtomicBool::new(false),
        });
        let old_clients = std::mem::take(&mut *clients().lock_unpoison());
        clients().lock_unpoison().push(dummy_client);
        let old_tick = TICK.load(Ordering::Relaxed);
        let old_world_time = WORLD_TIME.load(Ordering::Relaxed);
        TICK.store(server_ticks(10), Ordering::Relaxed);
        WORLD_TIME.store(6000, Ordering::Relaxed); // noon daylight

        // Submerged chicken (eyeHeight 0.644) in flowing water at (0,60,0) -> (0,61,0) drains air & gets pushed +X.
        set_block(0, 61, 0, 81);
        let chicken = Arc::new(Mob {
            dim: DimId::Overworld,
            eid: 9503,
            uuid: [3u8; 16],
            etype: 19,
            pos: Mutex::new((0.5, 60.0, 0.5, 0.0, 0.0)),
            hp: Mutex::new(4.0),
            hurt: Mutex::new(MobHurt { last_hit: Instant::now() - Duration::from_secs(10), hurt_at: Instant::now() - Duration::from_secs(10), last_hurt_tick: None }),
            vel: Mutex::new([0.0; 3]),
            fuse: std::sync::atomic::AtomicI32::new(0),
            fire_ticks: std::sync::atomic::AtomicI32::new(0),
            love: std::sync::atomic::AtomicI32::new(0),
            air: std::sync::atomic::AtomicI32::new(10),
        });
        // Non-fire-immune pig in lava vs fire-immune blaze in lava.
        set_block(-3, 60, -3, 102); // flowing lava
        set_block(-3, 60, 3, 102);
        let pig_lava = Arc::new(Mob {
            dim: DimId::Overworld,
            eid: 9504,
            uuid: [4u8; 16],
            etype: 77,
            pos: Mutex::new((-2.5, 60.0, -2.5, 0.0, 0.0)),
            hp: Mutex::new(10.0),
            hurt: Mutex::new(MobHurt { last_hit: Instant::now() - Duration::from_secs(10), hurt_at: Instant::now() - Duration::from_secs(10), last_hurt_tick: None }),
            vel: Mutex::new([0.0; 3]),
            fuse: std::sync::atomic::AtomicI32::new(0),
            fire_ticks: std::sync::atomic::AtomicI32::new(0),
            love: std::sync::atomic::AtomicI32::new(0),
            air: std::sync::atomic::AtomicI32::new(server_ticks(AIR_SUPPLY_GT) as i32),
        });
        let blaze_lava = Arc::new(Mob {
            dim: DimId::Overworld,
            eid: 9505,
            uuid: [5u8; 16],
            etype: 8,
            pos: Mutex::new((-2.5, 60.0, 3.5, 0.0, 0.0)),
            hp: Mutex::new(20.0),
            hurt: Mutex::new(MobHurt { last_hit: Instant::now() - Duration::from_secs(10), hurt_at: Instant::now() - Duration::from_secs(10), last_hurt_tick: None }),
            vel: Mutex::new([0.0; 3]),
            fuse: std::sync::atomic::AtomicI32::new(0),
            fire_ticks: std::sync::atomic::AtomicI32::new(0),
            love: std::sync::atomic::AtomicI32::new(0),
            air: std::sync::atomic::AtomicI32::new(server_ticks(AIR_SUPPLY_GT) as i32),
        });
        // Zombie in daylight water clears its fire ticks (124), whereas creeper in water keeps & advances its fuse (23).
        set_block(2, 60, 3, 80);
        set_block(0, 60, 2, 80);
        let zombie_water = Arc::new(Mob {
            dim: DimId::Overworld,
            eid: 9506,
            uuid: [6u8; 16],
            etype: 124,
            pos: Mutex::new((2.5, 60.0, 3.5, 0.0, 0.0)),
            hp: Mutex::new(20.0),
            hurt: Mutex::new(MobHurt { last_hit: Instant::now() - Duration::from_secs(10), hurt_at: Instant::now() - Duration::from_secs(10), last_hurt_tick: None }),
            vel: Mutex::new([0.0; 3]),
            fuse: std::sync::atomic::AtomicI32::new(0),
            fire_ticks: std::sync::atomic::AtomicI32::new(5),
            love: std::sync::atomic::AtomicI32::new(0),
            air: std::sync::atomic::AtomicI32::new(server_ticks(AIR_SUPPLY_GT) as i32),
        });
        let creeper_water = Arc::new(Mob {
            dim: DimId::Overworld,
            eid: 9507,
            uuid: [7u8; 16],
            etype: 23,
            pos: Mutex::new((0.5, 60.0, 2.5, 0.0, 0.0)),
            hp: Mutex::new(20.0),
            hurt: Mutex::new(MobHurt { last_hit: Instant::now() - Duration::from_secs(10), hurt_at: Instant::now() - Duration::from_secs(10), last_hurt_tick: None }),
            vel: Mutex::new([0.0; 3]),
            fuse: std::sync::atomic::AtomicI32::new(7),
            fire_ticks: std::sync::atomic::AtomicI32::new(0),
            love: std::sync::atomic::AtomicI32::new(0),
            air: std::sync::atomic::AtomicI32::new(server_ticks(AIR_SUPPLY_GT) as i32),
        });
        mobs().lock_unpoison().extend([
            chicken.clone(),
            pig_lava.clone(),
            blaze_lava.clone(),
            zombie_water.clone(),
            creeper_water.clone(),
        ]);

        creeper_ignited().insert(creeper_water.eid);
        refresh_hot();
        mob_tick();
        creeper_ignited().remove(&creeper_water.eid);

        WORLD_TIME.store(old_world_time, Ordering::Relaxed);
        TICK.store(old_tick, Ordering::Relaxed);
        *clients().lock_unpoison() = old_clients;

        assert_eq!(chicken.air.get(), 9, "chicken air must drain in water");
        assert!(
            chicken.pos.lock_unpoison().0 > 0.5,
            "chicken must be pushed +X by water current: {:?}",
            *chicken.pos.lock_unpoison()
        );
        assert_eq!(
            *pig_lava.hp.lock_unpoison(),
            6.0,
            "pig in flowing lava must take 4.0 damage on 10-tick boundary"
        );
        assert_eq!(
            *blaze_lava.hp.lock_unpoison(),
            20.0,
            "fire-immune blaze must take 0 lava damage"
        );
        assert_eq!(
            zombie_water.fire_ticks.get(),
            0,
            "zombie daylight burn counter must clear in water"
        );
        assert_eq!(
            creeper_water.fuse.get(),
            8,
            "creeper fuse must NOT be cleared by water contact (7 -> 8, not 0 -> 1)"
        );
    }

    #[test]
    fn xpoll_entity_scratch_fluid_sweep_matches_scalar_sweeps_with_zero_growth() {
        let _guard = crate::world_guard();
        crate::test_support::require_vanilla_data();
        // Synthetic pool: a water source ringed by flowing levels, a lava
        // pocket behind stone, a solid floor. State ids are the synthetic
        // fluid table (80..=95 water, 96..=111 lava) the file's other tests use.
        let stone = name_to_state("stone").unwrap();
        let world = move |x: i32, y: i32, z: i32| -> u32 {
            match (x, y, z) {
                (0, 64, 0) => 80,
                (1, 64, 0) | (-1, 64, 0) | (0, 64, 1) | (0, 64, -1) => 81,
                (2, 64, 0) => 82,
                (3, 63, 0) => 96,
                (4, 63, 0) => 98,
                (_, y, _) if y <= 63 => stone,
                _ => 0,
            }
        };
        let water_scale = WATER_MOTION_SCALE;
        let lava_scale = lava_motion_scale_for_dim(DimId::Overworld);
        let aabb = EntityAabb::from_min_max([0.0, 64.0, 0.0], [0.6, 65.8, 0.6]);
        let vel = [0.001, 0.0, 0.002];

        // Warm every code path once so lazy registry init lands outside the
        // timed loops.
        let _ = fluid_sweep_states(DimId::Overworld, aabb, vel, &world);
        let _ = update_fluid_height_and_push_with(
            aabb, EntityFluidKind::Water, water_scale, true, false, vel, &world,
        );
        let _ = update_fluid_height_and_push_with(
            aabb, EntityFluidKind::Lava, lava_scale, true, false, vel, &world,
        );

        let mut expected = Vec::with_capacity(500);
        let fresh_start = Instant::now();
        for i in 0..500usize {
            let probe = aabb.offset((i % 5) as f64 * 0.5, 0.0, -((i % 3) as f64) * 0.5);
            let water = update_fluid_height_and_push_with(
                probe, EntityFluidKind::Water, water_scale, true, false, vel, &world,
            );
            let lava = update_fluid_height_and_push_with(
                probe,
                EntityFluidKind::Lava,
                lava_scale,
                !water.in_fluid,
                false,
                vel,
                &world,
            );
            expected.push((water, lava));
        }
        let fresh_us = fresh_start.elapsed().as_micros();

        let pooled_start = Instant::now();
        for (i, expected) in expected.iter().enumerate().take(500) {
            let probe = aabb.offset((i % 5) as f64 * 0.5, 0.0, -((i % 3) as f64) * 0.5);
            let actual = fluid_sweep_states(DimId::Overworld, probe, vel, &world);
            assert_eq!(*expected, actual, "sweep #{i} must be bit-identical");
        }
        let pooled_us = pooled_start.elapsed().as_micros();
        eprintln!(
            "xpoll_entity_scratch_fluid: fresh {fresh_us}us vs pooled {pooled_us}us over 500 pairs"
        );

        // The pooled cell list holds steady capacity after warmup.
        let before = FLUID_SWEEP_CELLS.with(|cell| cell.borrow().capacity());
        for i in 0..500usize {
            let probe = aabb.offset((i % 5) as f64 * 0.5, 0.0, -((i % 3) as f64) * 0.5);
            let _ = fluid_sweep_states(DimId::Overworld, probe, vel, &world);
        }
        let after = FLUID_SWEEP_CELLS.with(|cell| cell.borrow().capacity());
        assert_eq!(before, after, "fluid sweep cells must not grow after warmup");
        assert!(before > 0, "warmup must have populated the sweep cell list");

        // Dry-cell short-circuit: an all-air sweep never calls back into
        // get_block beyond the scan itself, and matches the scalar result.
        let calls = std::cell::Cell::new(0usize);
        let counting = |x: i32, y: i32, z: i32| {
            calls.set(calls.get() + 1);
            world(x, y, z)
        };
        let dry = aabb.offset(64.0, 8.0, 64.0);
        let (water_dry, lava_dry) = fluid_sweep_states(DimId::Overworld, dry, vel, &counting);
        let scan_calls = calls.get();
        let dry_window = dry.deflate(0.001);
        let expected_scan = ((dry_window.max_x.ceil() as i32) - (dry_window.min_x.floor() as i32))
            * ((dry_window.max_y.ceil() as i32) - (dry_window.min_y.floor() as i32))
            * ((dry_window.max_z.ceil() as i32) - (dry_window.min_z.floor() as i32));
        assert_eq!(
            scan_calls,
            expected_scan as usize,
            "a dry sweep must skip per-kind flow/height lookups entirely"
        );
        assert_eq!(
            (water_dry, lava_dry),
            (
                update_fluid_height_and_push_with(
                    dry, EntityFluidKind::Water, water_scale, true, false, vel, &world,
                ),
                update_fluid_height_and_push_with(
                    dry, EntityFluidKind::Lava, lava_scale, true, false, vel, &world,
                ),
            ),
            "dry-cell result must be bit-identical to the scalar sweeps"
        );
    }

    // H1 — the `_dim` fluid queries read the entity's own dimension: water
    // written into the Nether overlay must not wet an Overworld mob standing
    // at the same coordinates, and the Overworld wrappers keep answering for
    // the Overworld.
    #[test]
    fn dim_scoped_fluid_queries_read_their_own_dimension() {
        crate::test_support::require_vanilla_data();
        let _guard = world_guard();
        let _snap = FluidTestWorldSnapshot::take();
        let zombie = name_to_etype("zombie").unwrap();
        // Water source cells (state 80) in the Nether overlay only; explicit
        // Overworld air pins the same-cell partition even over generated terrain.
        {
            let mut w = world().write_all();
            let c = w.entry((DimId::Nether, 0, 0)).or_default();
            c.insert(local_idx(5, 60, 5), 80);
            c.insert(local_idx(5, 61, 5), 80);
            let ow = w.entry((DimId::Overworld, 0, 0)).or_default();
            ow.insert(local_idx(5, 60, 5), 0);
            ow.insert(local_idx(5, 61, 5), 0);
            ow.insert(local_idx(5, 62, 5), 0);
        }
        assert!(
            mob_in_water_dim(DimId::Nether, zombie, 5.5, 60.2, 5.5),
            "a Nether mob standing in Nether water is in water"
        );
        assert!(
            !mob_in_water_dim(DimId::Overworld, zombie, 5.5, 60.2, 5.5),
            "Nether water must not wet an Overworld mob at the same cell"
        );
        assert!(
            !mob_in_water(zombie, 5.5, 60.2, 5.5),
            "the wrapper still answers for the Overworld"
        );
        // Eye level 1.74 above feet y=60 sits inside the (5,61,5) water cell.
        assert!(mob_drowning_submerged_dim(
            DimId::Nether,
            zombie,
            5.5,
            60.0,
            5.5
        ));
        assert!(!mob_drowning_submerged_dim(
            DimId::Overworld,
            zombie,
            5.5,
            60.0,
            5.5
        ));

        // The production travel tick must read the mob object's own dimension:
        // with Overworld air pinned at the same coordinates, a Nether mob still
        // enters the water branch from the Nether overlay.
        let nether_water_mob = fluid_test_mob(DimId::Nether, 960, zombie, 5.5, 60.2, 5.5);
        {
            let mut mp = nether_water_mob
                .pos
                .lock_unpoison();
            assert!(
                mob_fluid_travel_tick(&nether_water_mob, &mut mp).is_some(),
                "a Nether mob must detect Nether water even when the Overworld cell is air"
            );
        }

        // Lava sees the same partition: a Nether lava cell is not Overworld lava.
        {
            let mut w = world().write_all();
            let c = w.entry((DimId::Nether, 0, 0)).or_default();
            c.insert(local_idx(5, 60, 5), 96);
            c.insert(local_idx(5, 61, 5), 96);
        }
        assert!(mob_in_lava_dim(DimId::Nether, zombie, 5.5, 60.2, 5.5));
        assert!(!mob_in_lava_dim(DimId::Overworld, zombie, 5.5, 60.2, 5.5));

        let nether_lava_mob = fluid_test_mob(DimId::Nether, 961, zombie, 5.5, 60.2, 5.5);
        {
            let mut mp = nether_lava_mob
                .pos
                .lock_unpoison();
            assert!(
                mob_fluid_travel_tick(&nether_lava_mob, &mut mp).is_some(),
                "a Nether mob must detect Nether lava even when the Overworld cell is air"
            );
        }
    }
}
