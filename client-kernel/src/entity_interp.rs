// SPDX-License-Identifier: LGPL-3.0-or-later
//! Client-fork entity interpolation and sky/fog evaluation, pure `std`.
//!
//! Remote entities (mobs, players, boats, minecarts) arrive at 20 TPS while the
//! renderer runs at 60/144/240 FPS. [`EntityInterpolationTable`] keeps a lerp
//! target per entity and reproduces the vanilla catch-up (`lerpSteps == 3`):
//! every position or rotation packet re-arms the target, and each client tick
//! closes `1 / steps` of the gap that remains at that tick. Sampling between
//! ticks is a deterministic lerp toward the tick's closing pose with no
//! overshoot, so a packet arriving mid-catch-up continues from the current pose
//! instead of snapping back to the previous target. Teleports beyond
//! [`TELEPORT_DISTANCE_SQ`] snap instead of streaking.
//!
//! [`vanilla_sky_color`] is the live `ClientLevel.getSkyColor` producer,
//! [`vanilla_fog_color`] the live `FogRenderer.setupColor` producer and
//! [`vanilla_fog_distances`] the `setupFog` ranges; together they feed the
//! frame fog colour, the clear colour and the sky dome. [`vanilla_fog_factor`]
//! and [`vanilla_fog_distance`] are the `fog.glsl` smoothstep and metric the
//! terrain shader shades with.
//!
//! [`evaluate_sky_and_fog`] is the older invented-shape model kept for the
//! `megu_sky_fog_eval` C ABI: it reproduces star brightness, weather
//! darkening and fluid/blindness fog distances, plus smooth biome-fog colour
//! blending across biome borders, from plain values and total over
//! non-finite inputs. The live frame no longer reads it.

use crate::Error;
use megu_core::coords::CoordMap;

/// Upper bound on tracked entities; inserts past it fail with
/// [`Error::OutOfRange`] instead of growing without limit.
pub const MAX_INTERP_ENTITIES: usize = 16_384;
/// Vanilla `lerpSteps`: a fresh position packet catches up over three ticks.
pub const MAX_INTERP_STEPS: i32 = 3;
/// Squared snap distance (16 blocks) above which a move is a teleport.
pub const TELEPORT_DISTANCE_SQ: f64 = 256.0;

/// Update kinds for [`crate::ffi::InterpEntityUpdate`].
pub const INTERP_UPDATE_POSITION: u8 = 0;
pub const INTERP_UPDATE_ROTATION: u8 = 1;
pub const INTERP_UPDATE_SNAP: u8 = 2;
pub const INTERP_UPDATE_REMOVE: u8 = 3;

const TAU: f32 = std::f32::consts::TAU;

/// Wrap degrees into `(-180, 180]`.
pub fn wrap_angle_deg(deg: f32) -> f32 {
    let mut wrapped = deg % 360.0;
    if wrapped <= -180.0 {
        wrapped += 360.0;
    } else if wrapped > 180.0 {
        wrapped -= 360.0;
    }
    wrapped
}

/// Shortest-arc degree interpolation: `350° → 10°` passes through `0°`, never
/// the long way around through `180°`.
pub fn lerp_angle_deg(from: f32, to: f32, t: f32) -> f32 {
    wrap_angle_deg(from + wrap_angle_deg(to - from) * t)
}

/// A fully interpolated entity pose at one render partial tick.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct InterpolatedPose {
    pub position: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub head_yaw: f32,
}

#[derive(Clone, Copy, Debug)]
struct InterpState {
    /// Pose committed at the start of the current client tick.
    pos: [f64; 3],
    /// Vanilla `lerpX/lerpY/lerpZ`: the latest packet's target.
    target_pos: [f64; 3],
    yaw: f32,
    target_yaw: f32,
    pitch: f32,
    target_pitch: f32,
    head_yaw: f32,
    target_head_yaw: f32,
    /// Vanilla `lerpSteps`: `1 / steps` of the remaining gap closes each tick.
    steps: i32,
}

impl InterpState {
    fn snapped(position: [f64; 3], yaw: f32, pitch: f32, head_yaw: f32) -> Self {
        Self {
            pos: position,
            target_pos: position,
            yaw,
            target_yaw: yaw,
            pitch,
            target_pitch: pitch,
            head_yaw,
            target_head_yaw: head_yaw,
            steps: 0,
        }
    }

    fn snap(&mut self, position: [f64; 3], yaw: f32, pitch: f32, head_yaw: f32) {
        *self = Self::snapped(position, yaw, pitch, head_yaw);
    }
}

/// Straight-line step used by both sampling and the tick commit. The `>= 1.0`
/// branch keeps the final step bit-exact on the target instead of leaving an
/// ulp-sized residue.
fn step_position(from: [f64; 3], to: [f64; 3], fraction: f64) -> [f64; 3] {
    if fraction >= 1.0 {
        to
    } else if fraction <= 0.0 {
        from
    } else {
        [
            from[0] + (to[0] - from[0]) * fraction,
            from[1] + (to[1] - from[1]) * fraction,
            from[2] + (to[2] - from[2]) * fraction,
        ]
    }
}

fn finite_vec3(v: [f64; 3]) -> bool {
    v.iter().all(|c| c.is_finite())
}

fn finite_angles(yaw: f32, pitch: f32, head_yaw: f32) -> bool {
    yaw.is_finite() && pitch.is_finite() && head_yaw.is_finite()
}

/// Per-entity 20 TPS → high-FPS interpolation state.
///
/// Positions arrive once per server tick via [`Self::update_position`]; each
/// call sets the lerp target and re-arms a [`MAX_INTERP_STEPS`]-tick catch-up
/// unless the move is a teleport, which snaps. Call [`Self::advance_tick`]
/// once per client tick to commit `1 / steps` of the remaining gap and
/// [`Self::sample`] once per rendered frame to interpolate the pose the next
/// tick will commit.
pub struct EntityInterpolationTable {
    states: CoordMap<i32, InterpState>,
}

impl Default for EntityInterpolationTable {
    fn default() -> Self {
        Self::new()
    }
}

impl EntityInterpolationTable {
    pub fn new() -> Self {
        Self {
            states: CoordMap::default(),
        }
    }

    pub fn len(&self) -> usize {
        self.states.len()
    }

    pub fn is_empty(&self) -> bool {
        self.states.is_empty()
    }

    pub fn contains(&self, entity_id: i32) -> bool {
        self.states.contains_key(&entity_id)
    }

    pub fn clear(&mut self) {
        self.states.clear();
    }

    /// Remove an entity on despawn; returns whether it was tracked.
    pub fn remove_entity(&mut self, entity_id: i32) -> bool {
        self.states.remove(&entity_id).is_some()
    }

    fn ensure_capacity(&self) -> Result<(), Error> {
        if self.states.len() >= MAX_INTERP_ENTITIES {
            Err(Error::OutOfRange)
        } else {
            Ok(())
        }
    }

    /// Insert or teleport-snap an entity. Also the spawn path: a missing id is
    /// created already converged so the first frame does not streak.
    pub fn snap_entity(
        &mut self,
        entity_id: i32,
        position: [f64; 3],
        yaw: f32,
        pitch: f32,
        head_yaw: f32,
    ) -> Result<(), Error> {
        if !finite_vec3(position) || !finite_angles(yaw, pitch, head_yaw) {
            return Err(Error::InvalidArgument);
        }
        if let Some(state) = self.states.get_mut(&entity_id) {
            state.snap(position, yaw, pitch, head_yaw);
        } else {
            self.ensure_capacity()?;
            self.states.insert(
                entity_id,
                InterpState::snapped(position, yaw, pitch, head_yaw),
            );
        }
        Ok(())
    }

    /// One 20 TPS position packet. Moves beyond [`TELEPORT_DISTANCE_SQ`] from
    /// the previous target snap; shorter moves set the lerp target and arm the
    /// three-tick catch-up from the pose already committed this tick. An
    /// unknown id is spawned snapped.
    pub fn update_position(&mut self, entity_id: i32, position: [f64; 3]) -> Result<(), Error> {
        if !finite_vec3(position) {
            return Err(Error::InvalidArgument);
        }
        match self.states.get_mut(&entity_id) {
            Some(state) => {
                let d = [
                    position[0] - state.target_pos[0],
                    position[1] - state.target_pos[1],
                    position[2] - state.target_pos[2],
                ];
                if d[0] * d[0] + d[1] * d[1] + d[2] * d[2] > TELEPORT_DISTANCE_SQ {
                    state.snap(position, state.yaw, state.pitch, state.head_yaw);
                } else {
                    state.target_pos = position;
                    state.steps = MAX_INTERP_STEPS;
                }
            }
            None => {
                self.ensure_capacity()?;
                self.states
                    .insert(entity_id, InterpState::snapped(position, 0.0, 0.0, 0.0));
            }
        }
        Ok(())
    }

    /// One 20 TPS rotation packet (yaw, pitch and head yaw together, as the
    /// vanilla move/teleport packets carry them). Fails with
    /// [`Error::NotFound`] for an untracked entity.
    pub fn update_rotation(
        &mut self,
        entity_id: i32,
        yaw: f32,
        pitch: f32,
        head_yaw: f32,
    ) -> Result<(), Error> {
        if !finite_angles(yaw, pitch, head_yaw) {
            return Err(Error::InvalidArgument);
        }
        let state = self.states.get_mut(&entity_id).ok_or(Error::NotFound)?;
        state.target_yaw = yaw;
        state.target_pitch = pitch;
        state.target_head_yaw = head_yaw;
        state.steps = MAX_INTERP_STEPS;
        Ok(())
    }

    /// Advance the catch-up window once per client tick: close `1 / steps` of
    /// the remaining gap, then drop one step. A packet can arrive on any tick
    /// and only replaces the target, so the pose never jumps back to an older
    /// target when packets overlap.
    pub fn advance_tick(&mut self) {
        for state in self.states.values_mut() {
            if state.steps <= 0 {
                continue;
            }
            let fraction = 1.0 / state.steps as f64;
            state.pos = step_position(state.pos, state.target_pos, fraction);
            let f = fraction as f32;
            state.yaw = lerp_angle_deg(state.yaw, state.target_yaw, f);
            state.pitch = lerp_angle_deg(state.pitch, state.target_pitch, f);
            state.head_yaw = lerp_angle_deg(state.head_yaw, state.target_head_yaw, f);
            state.steps -= 1;
        }
    }

    /// Interpolated pose at render `partial_tick` (`0.0..=1.0` within the tick).
    /// `partial_tick` sweeps the `1 / steps` gap that [`Self::advance_tick`]
    /// will commit at the end of this tick, so `sample(.., 1.0)` equals the pose
    /// the next tick starts from. Returns `None` for an untracked or removed
    /// entity.
    pub fn sample(&self, entity_id: i32, partial_tick: f32) -> Option<InterpolatedPose> {
        let state = self.states.get(&entity_id)?;
        let t = if partial_tick.is_finite() {
            partial_tick.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let fraction = if state.steps > 0 {
            f64::from(t) / f64::from(state.steps)
        } else {
            0.0
        };
        let f = fraction as f32;
        Some(InterpolatedPose {
            position: step_position(state.pos, state.target_pos, fraction),
            yaw: lerp_angle_deg(state.yaw, state.target_yaw, f),
            pitch: lerp_angle_deg(state.pitch, state.target_pitch, f),
            head_yaw: lerp_angle_deg(state.head_yaw, state.target_head_yaw, f),
        })
    }
}

/// Inputs for [`evaluate_sky_and_fog`]. All scalar fields are sanitized:
/// non-finite values read as `0.0` and levels clamp to `0.0..=1.0`.
#[derive(Clone, Copy, Debug)]
pub struct SkyFogInput {
    /// World daytime in ticks; reduced modulo 24,000 (0 = sunrise, 6,000 =
    /// noon, 12,000 = sunset, 18,000 = midnight).
    pub day_time: i64,
    /// Rain level `0.0..=1.0`.
    pub rain_level: f32,
    /// Thunder level `0.0..=1.0`.
    pub thunder_level: f32,
    /// Render distance in blocks; sets the clear-air fog distances.
    pub view_distance: f32,
    /// Biome fog colour on this side of a biome border.
    pub biome_fog_color: [f32; 3],
    /// Biome fog colour on the far side of the border.
    pub biome_fog_color_next: [f32; 3],
    /// Border blend `0.0..=1.0`: `0` = `biome_fog_color`, `1` = `*_next`.
    pub biome_blend: f32,
    pub underwater: bool,
    pub in_lava: bool,
    pub powder_snow: bool,
    /// Blindness effect strength `0.0..=1.0`.
    pub blindness: f32,
    /// Darkness effect strength `0.0..=1.0`.
    pub darkness: f32,
}

/// Result of [`evaluate_sky_and_fog`]. Colours are linear-ish `0.0..=1.0` RGB.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkyFogOutput {
    /// `day_time mod 24000 / 24000`, in `0.0..1.0`.
    pub celestial_angle: f32,
    /// `0.0` by day, ramps up through dusk to `1.0` at midnight.
    pub star_brightness: f32,
    pub sky_rgb: [f32; 3],
    /// Horizon/fog colour after biome blending and weather.
    pub fog_rgb: [f32; 3],
    pub fog_start: f32,
    pub fog_end: f32,
}

/// The medium the camera sits in, or the status effect that replaces the
/// ordinary terrain fog — vanilla `FogRenderer.FogType` plus the
/// `Blindness`/`Darkness` overrides.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VanillaFogKind {
    /// Ordinary air. `thick_fog` is the Nether/Closed fog mode.
    Air { thick_fog: bool },
    /// Underwater, with the Water Vision scale that shrinks the range and the
    /// `BiomeTags.HAS_CLOSER_WATER_FOG` membership that tightens it by
    /// `0.85`.
    ///
    /// `closer_water_fog` is `this.minecraft.level.getBiome(player
    /// blockPosition()).is(BiomeTags.HAS_CLOSER_WATER_FOG)` — the tag
    /// `swamp`/`mangrove_swamp` are in. It has **nothing** to do with the
    /// Water Breathing effect (`FogRenderer.setupFog` 282..320 only
    /// `invokeinterface TagKey`); Water Breathing reaches the range solely
    /// through `LocalPlayer.getWaterVision()`, which the caller folds into
    /// `water_vision`.
    Water {
        water_vision: f32,
        closer_water_fog: bool,
    },
    /// Inside lava: spectator, Fire Resistance, or the near-opaque default.
    Lava {
        spectator: bool,
        fire_resistance: bool,
    },
    /// Inside powder snow.
    PowderSnow { spectator: bool },
    /// Blindness effect present. `factor` is the lerp delta
    /// `MobEffectFogFunction.setupFog` eases the fog end between the
    /// render distance and `5.0` blocks on: `min(1.0, duration_ticks /
    /// 20.0)` — an infinite-duration effect reads as `1.0`.
    Blindness { factor: f32 },
    /// Darkness effect present. `factor` is
    /// `MobEffectInstance.getBlendFactor(entity, partialTick)` — the same
    /// `0.0..=1.0` ramp vanilla fades the `15.0`-block fog end in on.
    Darkness { factor: f32 },
}

/// Vanilla `FogRenderer.setupFog` distances `(start, end)` in blocks.
///
/// The retired `-8..64` lava and `-8..32` powder-snow windows were wrong by
/// an order of magnitude: vanilla keeps lava at `0.25..1.0` for a normal
/// player, powder snow at `0.0..2.0`, and only widens either to
/// `-8.0..rd * 0.5` for a spectator.
///
/// `render_distance_blocks` carries the `Math.max(renderDistanceBlocks, 32.0)`
/// floor `LevelRenderer.renderLevel` applies before it calls `setupFog`, so a
/// three-chunk view still fogs over a 32-block cylinder instead of collapsing
/// to a 12-block wall.
///
/// The range alone is not the whole fog state: `setupFog` also publishes a
/// `FogShape`, and the two are resolved by the same branch, so consumers that
/// need the metric must read [`vanilla_fog_params`] instead of pairing this
/// pair with a guessed shape.
pub fn vanilla_fog_distances(kind: VanillaFogKind, render_distance_blocks: f32) -> (f32, f32) {
    let (start, end, _shape) = vanilla_fog_params(kind, render_distance_blocks);
    (start, end)
}

/// Vanilla `FogRenderer.setupFog` `(start, end, shape)` for
/// `FogMode.FOG_TERRAIN` in blocks — the `ger.a(ffy, ger$d, float, boolean,
/// float)` call `LevelRenderer.renderLevel` makes before the terrain pass.
///
/// The shape is not decoration: `assets/minecraft/shaders/include/fog.glsl`
/// measures the fragment's distance with
/// `fog_cylindrical_distance = max(length(pos.xz), abs(pos.y))` for
/// `FogShape.CYLINDER` and `fog_spherical_distance = length(pos)` for
/// `FogShape.SPHERE`, so the medium selects the metric as well as the range.
pub fn vanilla_fog_params(
    kind: VanillaFogKind,
    render_distance_blocks: f32,
) -> (f32, f32, VanillaFogShape) {
    let view = fog_view_distance(render_distance_blocks, true);
    let (start, end) = fog_setup_distances(kind, view, false);
    (start, end, fog_setup_shape(kind, view))
}

/// The `FogMode.FOG_SKY` counterpart of [`vanilla_fog_params`] — the same
/// branch, resolved against the raw render distance (no `32.0` floor).
pub fn vanilla_sky_fog_params(
    kind: VanillaFogKind,
    render_distance_blocks: f32,
) -> (f32, f32, VanillaFogShape) {
    let view = fog_view_distance(render_distance_blocks, false);
    let (start, end) = fog_setup_distances(kind, view, true);
    (start, end, fog_setup_shape(kind, view))
}

/// `FogRenderer.setupFog`'s `FogShape` for one resolved branch.
///
/// The pinned 1.21.1 client seeds `FogData.shape` with
/// `FogShape.SPHERE` (`ger$c.<init>` offsets 4-8: `getstatic fav.a` /
/// `putfield ger$c.d`; `FogShape` is `fav`, `fav.a` = `SPHERE`,
/// `fav.b` = `CYLINDER`) and then switches on the camera fluid, the resolved
/// `MobEffectFogFunction`, the thick-fog flag, the `FogMode`, and finally the
/// water clamp. Branch by branch (`ger.a(ffy, ger$d, float, boolean, float)`):
///
/// * lava (offsets 31-119) and powder snow (122-170) write `start`/`end` only.
/// * the resolved mob-effect fog (`ger$a` blindness / `ger$b` darkness, called
///   at 173-220) writes `start`/`end` only — those two functions never touch
///   `ger$c.d`, so the effect keeps the `SPHERE` seed.
/// * water (223-347) sets
///   `end = 96.0 * max(0.25, waterVision) * (closerWaterFog ? 0.85 : 1)` and
///   only inside the clamp at 323-347
///   (`if (end > renderDistance) { end = renderDistance; shape = fav.b }`)
///   does it publish `CYLINDER` — an unclamped water range stays `SPHERE`.
/// * the Nether's thick-fog band (350-379) writes `start`/`end` only, so it
///   keeps `SPHERE` even for the `FOG_SKY` call it precedes.
/// * `FogMode.FOG_SKY` (382-409) and the ordinary terrain band (412-448) both
///   publish `CYLINDER` (`fav.b` at 401-406 and 443-448).
///
/// `view` is the distance the branch compared against, i.e. the floored one
/// for terrain and the raw one for `FOG_SKY` — the same value
/// [`fog_setup_distances`] received, so the range and the shape can never be
/// resolved from different branch inputs.
fn fog_setup_shape(kind: VanillaFogKind, view: f32) -> VanillaFogShape {
    match kind {
        VanillaFogKind::Air { thick_fog } => {
            // The ordinary terrain band (412-448) and `FOG_SKY` (382-409)
            // publish `fav.b`; the thick-fog band (350-379) writes the range
            // only.
            if thick_fog {
                VanillaFogShape::Spherical
            } else {
                VanillaFogShape::Cylindrical
            }
        }
        VanillaFogKind::Water {
            water_vision,
            closer_water_fog,
        } => {
            if fog_water_end(water_vision, closer_water_fog) > view {
                VanillaFogShape::Cylindrical
            } else {
                VanillaFogShape::Spherical
            }
        }
        // Spectator lava/powder-snow use the `rd * 0.5` end, but neither
        // branch writes the shape field.
        VanillaFogKind::Lava { .. }
        | VanillaFogKind::PowderSnow { .. }
        | VanillaFogKind::Blindness { .. }
        | VanillaFogKind::Darkness { .. } => VanillaFogShape::Spherical,
    }
}

/// The water branch's
/// `96.0 * max(0.25, waterVision) * (closerWaterFog ? 0.85 : 1)` fog end
/// *before* the render-distance clamp — the one value both the range and the
/// `Cylinder` decision read, so a divergence between them is impossible.
///
/// Pinned bytecode (`ger.a(ffy, ger$d, float, boolean, float)`, 223..320):
/// `end = 96.0f` (241), `end *= Math.max(0.25f, player.getWaterVision())`
/// (262..279), then — inside `if (camera.getEntity() instanceof LocalPlayer)`
/// — `biome = level.getBiome(player.blockPosition())` (282..295) and
/// `if (biome.is(BiomeTags.HAS_CLOSER_WATER_FOG)) end *= 0.85f` (297..320).
/// `MobEffects.WATER_BREATHING` appears nowhere in the branch: it only lifts
/// `getWaterVision()`, which the caller already measured into `water_vision`.
fn fog_water_end(water_vision: f32, closer_water_fog: bool) -> f32 {
    let vision = if water_vision.is_finite() {
        water_vision.clamp(0.25, 1.0)
    } else {
        1.0
    };
    let closer = if closer_water_fog { 0.85 } else { 1.0 };
    96.0 * vision * closer
}

/// Vanilla `LevelRenderer.renderLevel` floor on the render distance it hands
/// `FogRenderer.setupFog` (`Math.max(renderDistanceBlocks, 32.0f)`).
pub const VANILLA_FOG_RENDER_DISTANCE_FLOOR: f32 = 32.0;

/// The render distance `setupFog` resolves against: finite values clamp
/// into `1.0..=4096.0`, anything else reads as 128 blocks. `floored` applies
/// the terrain call's `Math.max(renderDistanceBlocks, 32.0)`; the
/// `FOG_SKY` call passes the raw distance instead.
fn fog_view_distance(render_distance_blocks: f32, floored: bool) -> f32 {
    let view = if render_distance_blocks.is_finite() {
        render_distance_blocks.clamp(1.0, 4096.0)
    } else {
        128.0
    };
    if floored {
        view.max(VANILLA_FOG_RENDER_DISTANCE_FLOOR)
    } else {
        view
    }
}

/// `FogRenderer.setupFog`'s `(start, end)` table for one `FogMode`.
/// `sky` selects `FogMode.FOG_SKY` — the only branch that differs is the
/// ordinary-air pair `(0.0, view)` versus the terrain near band, plus the
/// blindness/darkness multipliers vanilla applies per mode.
fn fog_setup_distances(kind: VanillaFogKind, view: f32, sky: bool) -> (f32, f32) {
    match kind {
        VanillaFogKind::Air { thick_fog } => {
            if thick_fog {
                (view * 0.05, view.min(192.0) * 0.5)
            } else if sky {
                (0.0, view)
            } else {
                (view - (view / 10.0).clamp(4.0, 64.0), view)
            }
        }
        VanillaFogKind::Water {
            water_vision,
            closer_water_fog,
        } => (
            -8.0,
            fog_water_end(water_vision, closer_water_fog).min(view),
        ),
        VanillaFogKind::Lava {
            spectator,
            fire_resistance,
        } => {
            if spectator {
                (-8.0, view * 0.5)
            } else if fire_resistance {
                (0.0, 5.0)
            } else {
                (0.25, 1.0)
            }
        }
        VanillaFogKind::PowderSnow { spectator } => {
            if spectator {
                (-8.0, view * 0.5)
            } else {
                (0.0, 2.0)
            }
        }
        // `ger$a` (Blindness): `f6 = lerp(min(1, duration/20), rd, 5)`, then
        // terrain `(0.25 * f6, f6)` vs sky `(0.0, 0.8 * f6)`.
        VanillaFogKind::Blindness { factor } => {
            let factor = clean(factor).clamp(0.0, 1.0);
            let end = view + factor * (5.0 - view);
            if sky {
                (0.0, end * 0.8)
            } else {
                (end * 0.25, end)
            }
        }
        // `ger$b` (Darkness): `f6 = lerp(getBlendFactor, rd, 15)`, then
        // terrain `(0.75 * f6, f6)` vs sky `(0.0, f6)`.
        VanillaFogKind::Darkness { factor } => {
            let factor = clean(factor).clamp(0.0, 1.0);
            let end = view + factor * (15.0 - view);
            if sky {
                (0.0, end)
            } else {
                (end * 0.75, end)
            }
        }
    }
}

/// Vanilla `FogMode.FOG_SKY` distances `(start, end)` in blocks — the range in
/// force while `LevelRenderer.renderSky` draws the sky disc.
///
/// `FogRenderer.setupFog`'s ordinary-air branch splits on the mode: the terrain
/// mode keeps the `renderDistance - clamp(renderDistance / 10, 4, 64)` near
/// band, while the sky mode starts at `0.0` and ends at the far plane. That is
/// the whole source of vanilla's sky gradient: the disc is one flat `POSITION`
/// fan tinted by a single uniform colour, so the zenith-to-horizon ramp is the
/// `position` shader's fog term fading that fan toward `FogColor` over
/// `0.0..=renderDistance`.
///
/// The sky call is the one `renderLevel` makes *without* the `32.0` floor, so
/// this range carries only the sanity clamp — not the terrain floor.
pub fn vanilla_sky_fog_distances(kind: VanillaFogKind, render_distance_blocks: f32) -> (f32, f32) {
    let (start, end, _shape) = vanilla_sky_fog_params(kind, render_distance_blocks);
    (start, end)
}

/// Vanilla `LevelTimeAccess.getTimeOfDay` (`DimensionType.timeOfDay`).
///
/// `day_time` is the level day time in ticks. The phase carries the `-0.25`
/// sunrise offset so noon lands on `0.0` and midnight on `0.5`, then averages
/// the raw phase with `0.5 - cos(phase · π) / 2` — the sun's angular speed is
/// not constant, so the raw phase alone is not the value vanilla compares
/// `cos(tod · τ)` against. 1.21.1 ignores the partial tick here.
pub fn vanilla_time_of_day(day_time: i64) -> f32 {
    let phase = day_time as f64 / 24_000.0 - 0.25;
    let phase = phase - phase.floor();
    let eased = 0.5 - (phase * std::f64::consts::PI).cos() / 2.0;
    ((phase * 2.0 + eased) / 3.0) as f32
}

/// Vanilla's daylight weight `Mth.clamp(Mth.cos(tod · τ) · 2 + 0.5, 0, 1)`:
/// `1.0` at noon, `0.0` at midnight, `~0.93` at both sunrise and sunset.
pub fn vanilla_day_brightness(time_of_day: f32) -> f32 {
    let tod = if time_of_day.is_finite() {
        time_of_day
    } else {
        0.0
    };
    ((tod * TAU).cos() * 2.0 + 0.5).clamp(0.0, 1.0)
}

/// Vanilla biome colours the sky/fog producer starts from.
///
/// These are the sRGB `BiomeSpecialEffects` bytes of the plains biome
/// (`#78A7FF` sky, `#C0D8FF` fog, `#050533` water fog) — the same values the
/// analytic sky shader froze into its palette. A biome-colour table feeds
/// every other biome; until it lands these are the producer's only inputs.
pub const VANILLA_PLAINS_SKY_RGB: [f32; 3] = [120.0 / 255.0, 167.0 / 255.0, 1.0];
pub const VANILLA_PLAINS_FOG_RGB: [f32; 3] = [192.0 / 255.0, 216.0 / 255.0, 1.0];
pub const VANILLA_PLAINS_WATER_FOG_RGB: [f32; 3] = [5.0 / 255.0, 5.0 / 255.0, 51.0 / 255.0];

/// Dimension whose `DimensionSpecialEffects.getBrightnessDependentFogColor`
/// scales the biome fog colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VanillaFogDimension {
    Overworld,
    Nether,
    End,
}

/// `DimensionSpecialEffects.getBrightnessDependentFogColor`.
///
/// The Overworld lifts the biome fog colour with the daylight weight
/// (`b · 0.94 + 0.06` on red/green, `b · 0.91 + 0.09` on blue), the Nether
/// returns the colour untouched, and the End scales it by `0.15`.
pub fn vanilla_brightness_dependent_fog_color(
    dimension: VanillaFogDimension,
    biome_fog_rgb: [f32; 3],
    brightness: f32,
) -> [f32; 3] {
    let rgb = clean_rgb(biome_fog_rgb);
    let b = level(brightness);
    match dimension {
        VanillaFogDimension::Overworld => [
            rgb[0] * (b * 0.94 + 0.06),
            rgb[1] * (b * 0.94 + 0.06),
            rgb[2] * (b * 0.91 + 0.09),
        ],
        VanillaFogDimension::Nether => rgb,
        VanillaFogDimension::End => scale_rgb(rgb, 0.15),
    }
}

/// Vanilla `ClientLevel.getSkyColor` for an already biome-blended sky colour.
///
/// Vanilla samples the biome sky colour with a cubic eight-corner filter at
/// `camera_pos - 2` scaled by `0.25`; the caller passes the blended colour in
/// sRGB `0.0..=1.0` (the live path has one biome, so the filter degenerates).
/// The daylight weight scales it, rain and thunder mix it toward its own
/// luminance (`· 0.6` and `· 0.2` respectively, at `1 - level · 0.75`), and a
/// live sky flash lifts it toward `(0.8, 0.8, 1.0)` at
/// `min(remaining_ticks - partial, 1) · 0.45`.
pub fn vanilla_sky_color(
    biome_sky_rgb: [f32; 3],
    time_of_day: f32,
    rain_level: f32,
    thunder_level: f32,
    sky_flash_ticks: u32,
    partial_tick: f32,
) -> [f32; 3] {
    let brightness = vanilla_day_brightness(time_of_day);
    let mut rgb = scale_rgb(clean_rgb(biome_sky_rgb), brightness);
    let luma = |c: [f32; 3]| c[0] * 0.3 + c[1] * 0.59 + c[2] * 0.11;
    let rain = level(rain_level);
    if rain > 0.0 {
        let target = luma(rgb) * 0.6;
        let keep = 1.0 - rain * 0.75;
        rgb = lerp_rgb(rgb, [target; 3], 1.0 - keep);
    }
    let thunder = level(thunder_level);
    if thunder > 0.0 {
        let target = luma(rgb) * 0.2;
        let keep = 1.0 - thunder * 0.75;
        rgb = lerp_rgb(rgb, [target; 3], 1.0 - keep);
    }
    if sky_flash_ticks > 0 {
        let partial = if partial_tick.is_finite() {
            partial_tick.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let flash = (sky_flash_ticks as f32 - partial).clamp(0.0, 1.0) * 0.45;
        rgb = [
            rgb[0] * (1.0 - flash) + 0.8 * flash,
            rgb[1] * (1.0 - flash) + 0.8 * flash,
            rgb[2] * (1.0 - flash) + 1.0 * flash,
        ];
    }
    rgb
}

/// The medium vanilla's `FogRenderer.setupColor` resolves fog colour for.
///
/// Each variant carries the inputs only its branch reads: the water branch
/// lerps the biome water fog colour over its own five-second transition, while
/// lava and powder snow are the fixed colours vanilla hardcodes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VanillaFogMedium {
    /// `FogType.NONE` — the biome fog colour through the dimension transform.
    Air,
    Water {
        /// Biome `getWaterFogColor` on this side of a biome border.
        water_fog_rgb: [f32; 3],
        /// The colour in force when the biome last changed.
        previous_water_fog_rgb: [f32; 3],
        /// `Mth.clamp((now - biome_changed_time) / 5000, 0, 1)`.
        blend: f32,
    },
    Lava,
    /// `FogType.POWDER_SNOW`.
    PowderSnow,
}

/// Inputs for [`vanilla_fog_color`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VanillaFogColorInput {
    pub dimension: VanillaFogDimension,
    pub medium: VanillaFogMedium,
    /// Biome `getFogColor` on this side of a biome border, sRGB `0.0..=1.0`.
    pub biome_fog_rgb: [f32; 3],
    pub time_of_day: f32,
    /// [`vanilla_sky_color`] for this frame.
    pub sky_color: [f32; 3],
    pub rain_level: f32,
    pub thunder_level: f32,
    /// `renderDistance` in chunks, as `setupColor` receives it.
    pub render_distance_chunks: i32,
    /// `DimensionSpecialEffects.getSunriseColor(time_of_day, partial)`, if the
    /// dimension has one (`rgb` + alpha in lanes `0..=3`).
    pub sunrise_color: Option<[f32; 4]>,
    /// `camera.getLookVector()` dotted with `(tod > 0 ? -1 : 1, 0, 0)`.
    pub view_dot_sunrise_axis: f32,
    pub eye_y: f32,
    pub min_build_y: i32,
    /// `ClientLevelData.getClearColorScale()`.
    pub clear_color_scale: f32,
    /// `GameRenderer.darkenWorldAmount`.
    pub darken_world: f32,
    /// Water-vision / night-vision scale blending the fog toward
    /// `min(1 / r, 1 / g, 1 / b)`; `0.0` leaves the colour alone.
    pub vision_scale: f32,
    /// `MobEffectFogFunction.getFactor` for the frame's fog driver —
    /// vanilla `setupColor` *replaces* the void-darkening factor with this
    /// while a Blindness/Darkness function applies (both vanilla
    /// implementations ignore the incoming void factor). `None` keeps the
    /// void path. Ignored for the lava and powder-snow mediums, exactly
    /// like `FogType`'s own guard.
    pub mob_effect_fog_factor: Option<f32>,
}

impl Default for VanillaFogColorInput {
    fn default() -> Self {
        Self {
            dimension: VanillaFogDimension::Overworld,
            medium: VanillaFogMedium::Air,
            biome_fog_rgb: VANILLA_PLAINS_FOG_RGB,
            time_of_day: 0.0,
            sky_color: VANILLA_PLAINS_SKY_RGB,
            rain_level: 0.0,
            thunder_level: 0.0,
            render_distance_chunks: 12,
            sunrise_color: None,
            view_dot_sunrise_axis: 0.0,
            eye_y: 64.0,
            min_build_y: -64,
            clear_color_scale: 1.0,
            darken_world: 0.0,
            vision_scale: 0.0,
            mob_effect_fog_factor: None,
        }
    }
}

/// Vanilla `FogRenderer.setupColor` — the fog/clear colour for one frame.
///
/// The medium selects the base colour, then the air branch mixes the sky
/// colour in at `1 - (0.25 + 0.75 · rd / 32)^0.25` (so a short render distance
/// reads mostly sky), rain and thunder scale each channel down, the void
/// factor darkens inside the bottom block of the world, `darken_world`
/// doubles the world-darkening into the fog, and the vision scale lifts the
/// result toward full white. Vanilla's own `RenderSystem.clearColor` uses
/// exactly this value at alpha `0`.
pub fn vanilla_fog_color(input: &VanillaFogColorInput) -> [f32; 3] {
    let mut fog = match input.medium {
        VanillaFogMedium::Water {
            water_fog_rgb,
            previous_water_fog_rgb,
            blend,
        } => lerp_rgb(
            clean_rgb(previous_water_fog_rgb),
            clean_rgb(water_fog_rgb),
            level(blend),
        ),
        VanillaFogMedium::Lava => [0.6, 0.1, 0.0],
        VanillaFogMedium::PowderSnow => [0.623, 0.734, 0.785],
        VanillaFogMedium::Air => {
            let brightness = vanilla_day_brightness(input.time_of_day);
            let sky = clean_rgb(input.sky_color);
            let mut fog = vanilla_brightness_dependent_fog_color(
                input.dimension,
                input.biome_fog_rgb,
                brightness,
            );
            let chunks = input.render_distance_chunks.max(0) as f32;
            let sky_mix = 1.0 - (0.25 + 0.75 * chunks / 32.0).powf(0.25);
            if chunks >= 4.0 {
                if let Some(sunrise) = input.sunrise_color {
                    let toward = if input.view_dot_sunrise_axis.is_finite() {
                        input.view_dot_sunrise_axis.max(0.0)
                    } else {
                        0.0
                    };
                    if toward > 0.0 {
                        let weight = toward * level(sunrise[3]);
                        fog = [
                            fog[0] * (1.0 - weight) + sunrise[0] * weight,
                            fog[1] * (1.0 - weight) + sunrise[1] * weight,
                            fog[2] * (1.0 - weight) + sunrise[2] * weight,
                        ];
                    }
                }
            }
            fog = [
                fog[0] + (sky[0] - fog[0]) * sky_mix,
                fog[1] + (sky[1] - fog[1]) * sky_mix,
                fog[2] + (sky[2] - fog[2]) * sky_mix,
            ];
            let rain = level(input.rain_level);
            if rain > 0.0 {
                fog[0] *= 1.0 - rain * 0.5;
                fog[1] *= 1.0 - rain * 0.5;
                fog[2] *= 1.0 - rain * 0.4;
            }
            let thunder = level(input.thunder_level);
            if thunder > 0.0 {
                let keep = 1.0 - thunder * 0.5;
                fog = scale_rgb(fog, keep);
            }
            fog
        }
    };
    let powder_snow = input.medium == VanillaFogMedium::PowderSnow;
    let lava = input.medium == VanillaFogMedium::Lava;
    if !lava && !powder_snow {
        // `setupColor` first computes the void factor from the camera's
        // block Y, then lets the resolved `MobEffectFogFunction` replace
        // it outright — neither vanilla implementation reads the incoming
        // value, so `Some` wins over the void path entirely.
        let factor = match input.mob_effect_fog_factor {
            Some(effect) => clean(effect),
            None => {
                let eye = if input.eye_y.is_finite() {
                    input.eye_y
                } else {
                    0.0
                };
                let clear_scale = if input.clear_color_scale.is_finite() {
                    input.clear_color_scale
                } else {
                    1.0
                };
                (eye - input.min_build_y as f32) * clear_scale
            }
        };
        if factor < 1.0 {
            let factor = factor.clamp(0.0, 1.0);
            let factor = factor * factor;
            fog = scale_rgb(fog, factor);
        }
    }
    let darken = if input.darken_world.is_finite() {
        input.darken_world.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if darken > 0.0 {
        fog = [
            fog[0] * (1.0 - darken) + fog[0] * 0.7 * darken,
            fog[1] * (1.0 - darken) + fog[1] * 0.6 * darken,
            fog[2] * (1.0 - darken) + fog[2] * 0.6 * darken,
        ];
    }
    if fog.iter().all(|channel| *channel != 0.0) {
        let vision = if input.vision_scale.is_finite() {
            input.vision_scale.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if vision > 0.0 {
            let lift = (1.0 / fog[0]).min(1.0 / fog[1]).min(1.0 / fog[2]);
            fog = [
                fog[0] * (1.0 - vision) + fog[0] * lift * vision,
                fog[1] * (1.0 - vision) + fog[1] * lift * vision,
                fog[2] * (1.0 - vision) + fog[2] * lift * vision,
            ];
        }
    }
    [fog[0].max(0.0), fog[1].max(0.0), fog[2].max(0.0)]
}

/// `com.mojang.blaze3d.shaders.FogShape` — which axis the fog metric measures
/// along. `Spherical` is vanilla `FogShape.SPHERE` (`fav.a`, the `FogData`
/// seed), `Cylindrical` is `FogShape.CYLINDER` (`fav.b`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VanillaFogShape {
    /// `length(pos)`: a sphere around the eye.
    Spherical,
    /// `max(length(pos.xz), |pos.y|)`: the vanilla `FOG_TERRAIN`/`FOG_SKY`
    /// shape, a cylinder capped by the eye's height.
    Cylindrical,
}

/// `fog.glsl` `fog_distance` between the eye and a world-space point.
pub fn vanilla_fog_distance(offset: [f32; 3], shape: VanillaFogShape) -> f32 {
    let x = clean(offset[0]);
    let y = clean(offset[1]);
    let z = clean(offset[2]);
    match shape {
        VanillaFogShape::Spherical => (x * x + y * y + z * z).sqrt(),
        VanillaFogShape::Cylindrical => (x * x + z * z).sqrt().max(y.abs()),
    }
}

/// `fog.glsl` `linear_fog`: the smoothstep vanilla applies over
/// `fog_start..fog_end`. `0.0` before the start plane, `1.0` past the end.
pub fn vanilla_fog_factor(distance: f32, start: f32, end: f32) -> f32 {
    let d = clean(distance);
    let t = ((d - start) / (end - start).max(f32::MIN_POSITIVE)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn clean(v: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

fn level(v: f32) -> f32 {
    clean(v).clamp(0.0, 1.0)
}

fn clean_rgb(rgb: [f32; 3]) -> [f32; 3] {
    [clean(rgb[0]), clean(rgb[1]), clean(rgb[2])]
}

fn lerp_rgb(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

fn scale_rgb(rgb: [f32; 3], k: f32) -> [f32; 3] {
    [rgb[0] * k, rgb[1] * k, rgb[2] * k]
}

/// Evaluate the vanilla 1.21.1 overworld sky and fog state for one frame.
///
/// Celestial convention: `celestial_angle = (day_time mod 24000) / 24000` with
/// sun elevation `sin(2π · celestial_angle)` — `+1` at noon (6,000), `-1` at
/// midnight (18,000), `0` at sunrise/sunset. Fog distances follow the vanilla
/// client ordering lava > powder snow > water > air, then the
/// blindness/darkness overrides, through [`vanilla_fog_distances`].
pub fn evaluate_sky_and_fog(input: &SkyFogInput) -> SkyFogOutput {
    let celestial_angle = input.day_time.rem_euclid(24_000) as f32 / 24_000.0;
    let sun = (celestial_angle * TAU).sin();
    // Full daylight once the sun is well up; a soft dawn/dusk ramp below.
    let daylight = ((sun + 0.15) / 0.55).clamp(0.0, 1.0);

    let rain = level(input.rain_level);
    let thunder = level(input.thunder_level);
    let overcast = (rain * 0.8 + thunder * 0.4).min(1.0);
    let dim = (1.0 - 0.45 * rain - 0.30 * thunder).max(0.15);

    let day_sky = [0.47, 0.65, 1.0];
    let night_sky = [0.012, 0.018, 0.055];
    let overcast_sky = [0.30, 0.33, 0.38];
    let mut sky_rgb = lerp_rgb(night_sky, day_sky, daylight);
    sky_rgb = lerp_rgb(sky_rgb, overcast_sky, overcast * 0.75);
    sky_rgb = scale_rgb(sky_rgb, dim);

    // Stars only when the sun is genuinely down.
    let star_brightness = ((-sun - 0.2) / 0.5).clamp(0.0, 1.0);

    // Smooth biome-fog blend, then daylight/weather modulation.
    let biome = lerp_rgb(
        clean_rgb(input.biome_fog_color),
        clean_rgb(input.biome_fog_color_next),
        level(input.biome_blend),
    );
    let mut fog_rgb = scale_rgb(biome, 0.30 + 0.70 * daylight);
    fog_rgb = lerp_rgb(fog_rgb, [0.42, 0.45, 0.50], overcast * 0.6);
    fog_rgb = scale_rgb(fog_rgb, dim);

    let view = clean(input.view_distance).clamp(1.0, 2048.0);
    // Vanilla medium order: lava > powder snow > water > air, then the
    // Blindness/Darkness overrides replace the air range.
    let kind = if input.in_lava {
        VanillaFogKind::Lava {
            spectator: false,
            fire_resistance: false,
        }
    } else if input.powder_snow {
        VanillaFogKind::PowderSnow { spectator: false }
    } else if input.underwater {
        // The closer-water-fog tag is a biome fact this input does not
        // carry; `false` is vanilla's non-swamp default (no `0.85`).
        VanillaFogKind::Water {
            water_vision: 1.0,
            closer_water_fog: false,
        }
    } else if level(input.blindness) > 0.0 {
        // `ger$a`: `min(1, duration / 20)` lerp delta — a fully-strength
        // `SkyFogInput.blindness` of `1.0` maps to a saturated effect.
        VanillaFogKind::Blindness {
            factor: level(input.blindness),
        }
    } else if level(input.darkness) > 0.0 {
        // `ger$b`: `MobEffectInstance.getBlendFactor` is the fade ramp;
        // `SkyFogInput.darkness` already carries it.
        VanillaFogKind::Darkness {
            factor: level(input.darkness),
        }
    } else {
        VanillaFogKind::Air { thick_fog: false }
    };
    let (fog_start, fog_end) = vanilla_fog_distances(kind, view);

    SkyFogOutput {
        celestial_angle,
        star_brightness,
        sky_rgb,
        fog_rgb,
        fog_start,
        fog_end,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1.0e-9,
            "expected {expected}, got {actual}"
        );
    }

    fn angle_close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1.0e-4,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn angle_lerp_takes_the_short_arc() {
        assert_eq!(wrap_angle_deg(350.0), -10.0);
        assert_eq!(wrap_angle_deg(-190.0), 170.0);
        assert_eq!(lerp_angle_deg(350.0, 10.0, 0.5), 0.0);
        assert_eq!(lerp_angle_deg(10.0, 350.0, 0.5), 0.0);
        assert_eq!(lerp_angle_deg(0.0, 90.0, 0.25), 22.5);
    }

    #[test]
    fn catchup_converges_in_three_ticks_without_overshoot() {
        let mut table = EntityInterpolationTable::new();
        table.update_position(1, [0.0, 64.0, 0.0]).unwrap();
        table
            .update_rotation(1, 10.0, 0.0, 350.0)
            .unwrap();
        table.advance_tick();
        table.update_position(1, [3.0, 64.0, 0.0]).unwrap();
        table.update_rotation(1, 20.0, 0.0, 10.0).unwrap();

        // Fresh packet: steps == 3, so the first third of the tick barely
        // leaves `prev`; the pose reaches `curr` exactly as steps hits 0.
        let first = table.sample(1, 0.0).unwrap();
        assert_eq!(first.position[0], 0.0);
        let mut last_x = first.position[0];
        for _ in 0..3 {
            for step in 0..=4 {
                let t = step as f32 / 4.0;
                let pose = table.sample(1, t).unwrap();
                assert!(pose.position[0] >= last_x - 1e-9);
                assert!(pose.position[0] <= 3.0 + 1e-9);
                last_x = pose.position[0];
            }
            table.advance_tick();
        }
        let done = table.sample(1, 0.5).unwrap();
        assert_eq!(done.position, [3.0, 64.0, 0.0]);
        assert_eq!(done.yaw, 20.0);
        // Head yaw wrapped the short way: 350 -> 10 through 0.
        assert_eq!(done.head_yaw, 10.0);
    }

    #[test]
    fn remaining_gap_closes_one_lerp_step_per_tick() {
        let mut table = EntityInterpolationTable::new();
        table
            .snap_entity(1, [0.0, 64.0, 0.0], 0.0, 0.0, 0.0)
            .unwrap();
        table.update_position(1, [8.0, 64.0, 0.0]).unwrap();

        // `lerpSteps == 3` is armed, so this tick renders the first third of
        // the gap that the next `advance_tick` commits.
        assert_eq!(table.sample(1, 0.0).unwrap().position[0], 0.0);
        close(table.sample(1, 1.0).unwrap().position[0], 8.0 / 3.0);
        table.advance_tick();
        close(table.sample(1, 0.0).unwrap().position[0], 8.0 / 3.0);

        // Two remaining steps close half of the remaining gap, then all of it.
        close(table.sample(1, 1.0).unwrap().position[0], 16.0 / 3.0);
        table.advance_tick();
        close(table.sample(1, 0.0).unwrap().position[0], 16.0 / 3.0);
        close(table.sample(1, 1.0).unwrap().position[0], 8.0);
        table.advance_tick();
        assert_eq!(table.sample(1, 0.0).unwrap().position[0], 8.0);
        assert_eq!(table.sample(1, 0.5).unwrap().position[0], 8.0);

        // No overshoot once converged.
        table.advance_tick();
        assert_eq!(table.sample(1, 1.0).unwrap().position[0], 8.0);
    }

    #[test]
    fn packet_reset_continues_from_the_committed_pose() {
        let mut table = EntityInterpolationTable::new();
        table.snap_entity(2, [0.0; 3], 0.0, 0.0, 0.0).unwrap();
        table.update_position(2, [8.0, 0.0, 0.0]).unwrap();
        table.advance_tick();
        close(table.sample(2, 0.0).unwrap().position[0], 8.0 / 3.0);

        // A new packet mid-catch-up replaces the target and re-arms three
        // steps; it must not snap back to the previous 8-block target.
        table.update_position(2, [16.0, 0.0, 0.0]).unwrap();
        close(table.sample(2, 0.0).unwrap().position[0], 8.0 / 3.0);
        let first_step = 8.0 / 3.0 + (16.0 - 8.0 / 3.0) / 3.0;
        close(table.sample(2, 1.0).unwrap().position[0], first_step);
        table.advance_tick();
        close(table.sample(2, 0.0).unwrap().position[0], first_step);
        table.advance_tick();
        table.advance_tick();
        assert_eq!(table.sample(2, 0.0).unwrap().position[0], 16.0);
    }

    #[test]
    fn update_interval_holds_the_target_between_packets() {
        let mut table = EntityInterpolationTable::new();
        table.snap_entity(3, [0.0; 3], 0.0, 0.0, 0.0).unwrap();
        table.update_position(3, [5.0, 0.0, 0.0]).unwrap();
        for _ in 0..3 {
            table.advance_tick();
        }
        assert_eq!(table.sample(3, 0.0).unwrap().position[0], 5.0);

        // Trackers slower than three ticks keep the converged pose until the
        // next packet arrives.
        for _ in 0..7 {
            table.advance_tick();
            assert_eq!(table.sample(3, 0.0).unwrap().position[0], 5.0);
            assert_eq!(table.sample(3, 1.0).unwrap().position[0], 5.0);
        }
        table.update_position(3, [9.0, 0.0, 0.0]).unwrap();
        assert_eq!(table.sample(3, 0.0).unwrap().position[0], 5.0);
        close(table.sample(3, 1.0).unwrap().position[0], 5.0 + 4.0 / 3.0);
        for _ in 0..3 {
            table.advance_tick();
        }
        assert_eq!(table.sample(3, 0.0).unwrap().position[0], 9.0);
    }

    #[test]
    fn rotation_lerp_closes_the_short_arc_for_yaw_and_head() {
        let mut table = EntityInterpolationTable::new();
        // Yaw and head yaw start on opposite sides of the wrap point.
        table.snap_entity(4, [0.0; 3], 350.0, -10.0, 10.0).unwrap();
        table.update_rotation(4, 10.0, 10.0, 350.0).unwrap();

        angle_close(table.sample(4, 0.0).unwrap().yaw, -10.0);
        angle_close(table.sample(4, 1.0).unwrap().yaw, -10.0 + 20.0 / 3.0);
        angle_close(table.sample(4, 1.0).unwrap().pitch, -10.0 + 20.0 / 3.0);
        angle_close(table.sample(4, 1.0).unwrap().head_yaw, 10.0 - 20.0 / 3.0);

        table.advance_tick();
        angle_close(table.sample(4, 0.0).unwrap().yaw, -10.0 + 20.0 / 3.0);
        table.advance_tick();
        angle_close(table.sample(4, 0.0).unwrap().yaw, 10.0 - 20.0 / 3.0);
        angle_close(table.sample(4, 0.0).unwrap().head_yaw, -10.0 + 20.0 / 3.0);
        // The final tick sweeps the last third of each short arc.
        angle_close(table.sample(4, 0.5).unwrap().yaw, 20.0 / 3.0);
        angle_close(table.sample(4, 0.5).unwrap().head_yaw, -20.0 / 3.0);
        table.advance_tick();
        angle_close(table.sample(4, 0.0).unwrap().yaw, 10.0);
        angle_close(table.sample(4, 0.0).unwrap().pitch, 10.0);
        angle_close(table.sample(4, 0.0).unwrap().head_yaw, -10.0);
    }

    #[test]
    fn teleport_and_snap_jump_immediately() {
        let mut table = EntityInterpolationTable::new();
        table.snap_entity(7, [0.0; 3], 0.0, 0.0, 0.0).unwrap();
        // 17 blocks > 16: snaps, no three-tick streak.
        table.update_position(7, [17.0, 0.0, 0.0]).unwrap();
        let pose = table.sample(7, 0.0).unwrap();
        assert_eq!(pose.position, [17.0, 0.0, 0.0]);
        table.snap_entity(7, [100.0, 0.0, 0.0], 90.0, 0.0, 0.0).unwrap();
        assert_eq!(table.sample(7, 0.5).unwrap().position[0], 100.0);
        assert!(table.remove_entity(7));
        assert!(table.sample(7, 0.0).is_none());
    }

    #[test]
    fn sky_noon_midnight_and_weather() {
        let base = SkyFogInput {
            day_time: 6_000,
            rain_level: 0.0,
            thunder_level: 0.0,
            view_distance: 128.0,
            biome_fog_color: [0.6, 0.7, 0.8],
            biome_fog_color_next: [0.6, 0.7, 0.8],
            biome_blend: 0.0,
            underwater: false,
            in_lava: false,
            powder_snow: false,
            blindness: 0.0,
            darkness: 0.0,
        };
        let noon = evaluate_sky_and_fog(&base);
        assert_eq!(noon.celestial_angle, 0.25);
        assert_eq!(noon.star_brightness, 0.0);
        assert!(noon.sky_rgb[2] > noon.sky_rgb[0]);
        assert!(noon.sky_rgb.iter().sum::<f32>() > 1.5);

        let midnight = evaluate_sky_and_fog(&SkyFogInput {
            day_time: 18_000,
            ..base
        });
        assert_eq!(midnight.celestial_angle, 0.75);
        assert!(midnight.star_brightness > 0.0);
        assert!(midnight.sky_rgb.iter().sum::<f32>() < 0.2);

        let storm = evaluate_sky_and_fog(&SkyFogInput {
            day_time: 6_000,
            rain_level: 0.0,
            thunder_level: 1.0,
            ..base
        });
        assert!(storm.sky_rgb.iter().sum::<f32>() < noon.sky_rgb.iter().sum::<f32>());

        // Negative day_time wraps into the same day.
        assert_eq!(
            evaluate_sky_and_fog(&SkyFogInput {
                day_time: -6_000,
                ..base
            })
            .celestial_angle,
            0.75
        );
    }

    #[test]
    fn fog_distances_and_biome_blend() {
        let base = SkyFogInput {
            day_time: 6_000,
            rain_level: 0.0,
            thunder_level: 0.0,
            view_distance: 128.0,
            biome_fog_color: [0.2, 0.4, 0.6],
            biome_fog_color_next: [0.8, 0.6, 0.4],
            biome_blend: 0.0,
            underwater: false,
            in_lava: false,
            powder_snow: false,
            blindness: 0.0,
            darkness: 0.0,
        };
        let air = evaluate_sky_and_fog(&base);
        assert_eq!(air.fog_end, 128.0);
        // Vanilla terrain fog: the start is pulled in by `clamp(rd/10, 4, 64)`.
        assert!((air.fog_start - (128.0 - 12.8)).abs() < 1.0e-5);

        let water = evaluate_sky_and_fog(&SkyFogInput {
            underwater: true,
            ..base
        });
        assert_eq!(water.fog_start, -8.0);
        assert_eq!(water.fog_end, 96.0);
        let lava = evaluate_sky_and_fog(&SkyFogInput {
            in_lava: true,
            ..base
        });
        // Lava for a normal player is `0.25..1.0`, not the retired `-8..64`.
        assert_eq!((lava.fog_start, lava.fog_end), (0.25, 1.0));
        let snow = evaluate_sky_and_fog(&SkyFogInput {
            powder_snow: true,
            ..base
        });
        // Powder snow is `0.0..2.0`, not the retired `-8..32`.
        assert_eq!((snow.fog_start, snow.fog_end), (0.0, 2.0));

        let blind = evaluate_sky_and_fog(&SkyFogInput {
            blindness: 1.0,
            ..base
        });
        assert_eq!((blind.fog_start, blind.fog_end), (1.25, 5.0));
        let dark = evaluate_sky_and_fog(&SkyFogInput {
            darkness: 1.0,
            ..base
        });
        assert_eq!((dark.fog_start, dark.fog_end), (11.25, 15.0));

        // Biome border blend is linear in the fog colour.
        let near = evaluate_sky_and_fog(&base).fog_rgb;
        let far = evaluate_sky_and_fog(&SkyFogInput {
            biome_blend: 1.0,
            ..base
        })
        .fog_rgb;
        let mid = evaluate_sky_and_fog(&SkyFogInput {
            biome_blend: 0.5,
            ..base
        })
        .fog_rgb;
        for i in 0..3 {
            assert!((mid[i] - (near[i] + far[i]) * 0.5).abs() < 1e-6);
        }
    }

    #[test]
    fn vanilla_fog_distances_match_setup_fog() {
        fn close(actual: (f32, f32), expected: (f32, f32)) {
            assert!(
                (actual.0 - expected.0).abs() < 1.0e-4 && (actual.1 - expected.1).abs() < 1.0e-4,
                "expected {expected:?}, got {actual:?}"
            );
        }
        // Terrain: `rd - clamp(rd / 10, 4, 64) .. rd`, clamped at both ends.
        close(
            vanilla_fog_distances(VanillaFogKind::Air { thick_fog: false }, 128.0),
            (115.2, 128.0),
        );
        close(
            vanilla_fog_distances(VanillaFogKind::Air { thick_fog: false }, 32.0),
            (28.0, 32.0),
        );
        close(
            vanilla_fog_distances(VanillaFogKind::Air { thick_fog: false }, 1024.0),
            (960.0, 1024.0),
        );
        // Nether thick fog: `rd * 0.05 .. min(rd, 192) * 0.5`.
        close(
            vanilla_fog_distances(VanillaFogKind::Air { thick_fog: true }, 128.0),
            (6.4, 64.0),
        );
        close(
            vanilla_fog_distances(VanillaFogKind::Air { thick_fog: true }, 1024.0),
            (51.2, 96.0),
        );
        // Lava: spectator widens to `-8 .. rd/2`, Fire Resistance is `0..5`,
        // everyone else is `0.25..1.0`.
        close(
            vanilla_fog_distances(
                VanillaFogKind::Lava {
                    spectator: false,
                    fire_resistance: false,
                },
                128.0,
            ),
            (0.25, 1.0),
        );
        close(
            vanilla_fog_distances(
                VanillaFogKind::Lava {
                    spectator: false,
                    fire_resistance: true,
                },
                128.0,
            ),
            (0.0, 5.0),
        );
        close(
            vanilla_fog_distances(
                VanillaFogKind::Lava {
                    spectator: true,
                    fire_resistance: false,
                },
                128.0,
            ),
            (-8.0, 64.0),
        );
        // Powder snow: `0..2`, spectator `-8 .. rd/2`.
        close(
            vanilla_fog_distances(VanillaFogKind::PowderSnow { spectator: false }, 128.0),
            (0.0, 2.0),
        );
        close(
            vanilla_fog_distances(VanillaFogKind::PowderSnow { spectator: true }, 128.0),
            (-8.0, 64.0),
        );
        // Water: `-8 .. min(96 * waterVision * (closer ? 0.85 : 1), rd)`.
        close(
            vanilla_fog_distances(
                VanillaFogKind::Water {
                    water_vision: 1.0,
                    closer_water_fog: false,
                },
                128.0,
            ),
            (-8.0, 96.0),
        );
        // `BiomeTags.HAS_CLOSER_WATER_FOG` (`swamp`, `mangrove_swamp`) pulls
        // the end in by the pinned `0.85` (offset 316).
        close(
            vanilla_fog_distances(
                VanillaFogKind::Water {
                    water_vision: 1.0,
                    closer_water_fog: true,
                },
                128.0,
            ),
            (-8.0, 81.6),
        );
        // The Water Vision floor is `0.25`, so `96 * 0.25 = 24`.
        close(
            vanilla_fog_distances(
                VanillaFogKind::Water {
                    water_vision: 0.1,
                    closer_water_fog: false,
                },
                128.0,
            ),
            (-8.0, 24.0),
        );
        close(
            vanilla_fog_distances(
                VanillaFogKind::Water {
                    water_vision: 1.0,
                    closer_water_fog: false,
                },
                48.0,
            ),
            (-8.0, 48.0),
        );
        // Status effects — a saturated (`factor: 1.0`) driver pins the
        // vanilla `lerp(1, rd, 5|15)` endpoints.
        close(
            vanilla_fog_distances(VanillaFogKind::Blindness { factor: 1.0 }, 128.0),
            (1.25, 5.0),
        );
        close(
            vanilla_fog_distances(VanillaFogKind::Darkness { factor: 1.0 }, 128.0),
            (11.25, 15.0),
        );
        // Non-finite view distances fall back instead of poisoning the range.
        let fallback = vanilla_fog_distances(VanillaFogKind::Air { thick_fog: false }, f32::NAN);
        assert!(fallback.0.is_finite() && fallback.1.is_finite());
    }

    /// `FogShape` per `ger.a(ffy, ger$d, float, boolean, float)` branch. The
    /// bytecode offsets and the `fav.a`/`fav.b` identities are cited on
    /// [`fog_setup_shape`]; this test pins the resulting per-medium table and
    /// the fact that the shape is *derived* from the same branch that resolved
    /// the range rather than hard-wired by the caller.
    #[test]
    fn vanilla_fog_shape_matches_setup_fog_branches() {
        use VanillaFogShape::{Cylindrical, Spherical};

        // Ordinary air is `CYLINDER` in both modes (offsets 382-409 for
        // `FOG_SKY`, 412-448 for `FOG_TERRAIN`).
        let air = VanillaFogKind::Air { thick_fog: false };
        assert_eq!(vanilla_fog_params(air, 128.0).2, Cylindrical);
        assert_eq!(vanilla_sky_fog_params(air, 128.0).2, Cylindrical);

        // The Nether's thick-fog band (350-379) never writes the shape field,
        // and it is taken before the `FogMode` split, so both calls stay
        // spherical.
        let thick = VanillaFogKind::Air { thick_fog: true };
        assert_eq!(vanilla_fog_params(thick, 128.0).2, Spherical);
        assert_eq!(vanilla_sky_fog_params(thick, 128.0).2, Spherical);

        // Lava (31-119): normal, Fire Resistance and spectator alike.
        for lava in [
            VanillaFogKind::Lava {
                spectator: false,
                fire_resistance: false,
            },
            VanillaFogKind::Lava {
                spectator: false,
                fire_resistance: true,
            },
            VanillaFogKind::Lava {
                spectator: true,
                fire_resistance: false,
            },
        ] {
            assert_eq!(vanilla_fog_params(lava, 128.0).2, Spherical, "{lava:?}");
        }
        // Powder snow (122-170).
        for powder in [
            VanillaFogKind::PowderSnow { spectator: false },
            VanillaFogKind::PowderSnow { spectator: true },
        ] {
            assert_eq!(vanilla_fog_params(powder, 128.0).2, Spherical, "{powder:?}");
        }
        // Blindness/darkness: `ger$a`/`ger$b` write `start`/`end` only.
        for factor in [0.0f32, 0.5, 1.0] {
            assert_eq!(
                vanilla_fog_params(VanillaFogKind::Blindness { factor }, 128.0).2,
                Spherical
            );
            assert_eq!(
                vanilla_fog_params(VanillaFogKind::Darkness { factor }, 128.0).2,
                Spherical
            );
        }

        // Water (223-347): `CYLINDER` only once the unclamped end exceeds the
        // render distance the branch compared against. `96 * 1.0` is exactly
        // the strict-comparison boundary.
        let water = VanillaFogKind::Water {
            water_vision: 1.0,
            closer_water_fog: false,
        };
        assert_eq!(vanilla_fog_params(water, 95.0).2, Cylindrical);
        assert_eq!(vanilla_fog_params(water, 96.0).2, Spherical);
        assert_eq!(vanilla_fog_params(water, 128.0).2, Spherical);
        // The closer-water-fog tag scales the end to `81.6`.
        let closer = VanillaFogKind::Water {
            water_vision: 1.0,
            closer_water_fog: true,
        };
        assert_eq!(vanilla_fog_params(closer, 81.0).2, Cylindrical);
        assert_eq!(vanilla_fog_params(closer, 82.0).2, Spherical);

        // The pair and the triple can never disagree about the range.
        for kind in [
            air,
            thick,
            water,
            VanillaFogKind::PowderSnow { spectator: false },
        ] {
            let (start, end, _shape) = vanilla_fog_params(kind, 128.0);
            assert_eq!((start, end), vanilla_fog_distances(kind, 128.0), "{kind:?}");
            let (sky_start, sky_end, _shape) = vanilla_sky_fog_params(kind, 128.0);
            assert_eq!(
                (sky_start, sky_end),
                vanilla_sky_fog_distances(kind, 128.0),
                "{kind:?}"
            );
        }
    }

    fn rgb_close(actual: [f32; 3], expected: [f32; 3], tol: f32) {
        for i in 0..3 {
            assert!(
                (actual[i] - expected[i]).abs() < tol,
                "expected {expected:?}, got {actual:?} (channel {i})"
            );
        }
    }

    #[test]
    fn time_of_day_parks_noon_at_zero_and_midnight_at_half() {
        // `DimensionType.timeOfDay`: noon is `0.0`, midnight `0.5`, and the
        // cosine easing makes sunrise and sunset symmetric.
        assert!(vanilla_time_of_day(6_000).abs() < 1.0e-6);
        assert!((vanilla_time_of_day(18_000) - 0.5).abs() < 1.0e-6);
        let sunrise = vanilla_time_of_day(0);
        let sunset = vanilla_time_of_day(12_000);
        // The raw phase is not mirror-symmetric (the cosine easing shifts it),
        // but the daylight weight vanilla compares is.
        assert!((sunrise - sunset).abs() > 0.5);
        assert!((vanilla_day_brightness(sunrise) - vanilla_day_brightness(sunset)).abs() < 1.0e-5);
        // The offset survives whole days and negative day times.
        assert!((vanilla_time_of_day(30_000) - vanilla_time_of_day(6_000)).abs() < 1.0e-6);
        assert!((vanilla_time_of_day(-18_000) - vanilla_time_of_day(6_000)).abs() < 1.0e-6);
        // Daylight weight: 1.0 at noon, 0.0 at midnight, ~0.93 at the crossing.
        assert!((vanilla_day_brightness(vanilla_time_of_day(6_000)) - 1.0).abs() < 1.0e-6);
        assert!(vanilla_day_brightness(vanilla_time_of_day(18_000)) < 1.0e-6);
        let crossing = vanilla_day_brightness(vanilla_time_of_day(12_000));
        assert!((crossing - 0.9310).abs() < 1.0e-3, "{crossing}");
    }

    #[test]
    fn sky_color_is_biome_and_weather_driven() {
        let noon = vanilla_time_of_day(6_000);
        let midnight = vanilla_time_of_day(18_000);
        // Noon is the biome sky colour verbatim.
        let plains = vanilla_sky_color(VANILLA_PLAINS_SKY_RGB, noon, 0.0, 0.0, 0, 0.0);
        rgb_close(plains, VANILLA_PLAINS_SKY_RGB, 1.0e-6);
        // Midnight is black: the daylight weight reaches zero.
        let night = vanilla_sky_color(VANILLA_PLAINS_SKY_RGB, midnight, 0.0, 0.0, 0, 0.0);
        rgb_close(night, [0.0; 3], 1.0e-6);
        // Two biomes at the same time of day must differ — the frozen palette
        // the analytic dome used could not.
        let swamp = [0.243, 0.275, 0.631];
        let swamp_sky = vanilla_sky_color(swamp, noon, 0.0, 0.0, 0, 0.0);
        assert!((plains[2] - swamp_sky[2]).abs() > 0.3);
        // Rain keeps `1 - rain · 0.75` of the colour and lands the rest on
        // `luma · 0.6`.
        let rainy = vanilla_sky_color(VANILLA_PLAINS_SKY_RGB, noon, 1.0, 0.0, 0, 0.0);
        let luma = plains[0] * 0.3 + plains[1] * 0.59 + plains[2] * 0.11;
        let keep = 1.0 - 0.75;
        rgb_close(
            rainy,
            [
                plains[0] * keep + luma * 0.6 * (1.0 - keep),
                plains[1] * keep + luma * 0.6 * (1.0 - keep),
                plains[2] * keep + luma * 0.6 * (1.0 - keep),
            ],
            1.0e-5,
        );
        assert!(rainy[2] < plains[2]);
        // Thunder then takes the same shape toward `luma · 0.2`.
        let storm = vanilla_sky_color(VANILLA_PLAINS_SKY_RGB, noon, 1.0, 1.0, 0, 0.0);
        let storm_luma = rainy[0] * 0.3 + rainy[1] * 0.59 + rainy[2] * 0.11;
        let storm_expected = [
            rainy[0] * keep + storm_luma * 0.2 * (1.0 - keep),
            rainy[1] * keep + storm_luma * 0.2 * (1.0 - keep),
            rainy[2] * keep + storm_luma * 0.2 * (1.0 - keep),
        ];
        rgb_close(storm, storm_expected, 1.0e-5);
        // A live flash lifts toward `(0.8, 0.8, 1.0)` at `min(ticks - partial, 1) · 0.45`.
        let flash = vanilla_sky_color(VANILLA_PLAINS_SKY_RGB, noon, 0.0, 0.0, 3, 0.0);
        let flash_weight = 0.45;
        rgb_close(
            flash,
            [
                plains[0] * (1.0 - flash_weight) + 0.8 * flash_weight,
                plains[1] * (1.0 - flash_weight) + 0.8 * flash_weight,
                plains[2] * (1.0 - flash_weight) + flash_weight,
            ],
            1.0e-5,
        );
        assert!((flash[2] - 1.0).abs() < 1.0e-5);
        // Partial ticks walk the flash back out and clamp at zero.
        let fading = vanilla_sky_color(VANILLA_PLAINS_SKY_RGB, noon, 0.0, 0.0, 1, 0.5);
        let weight = 0.5 * 0.45;
        rgb_close(
            fading,
            [
                plains[0] * (1.0 - weight) + 0.8 * weight,
                plains[1] * (1.0 - weight) + 0.8 * weight,
                plains[2] * (1.0 - weight) + weight,
            ],
            1.0e-5,
        );
        // A flash whose remaining ticks are already spent contributes nothing.
        assert_eq!(
            vanilla_sky_color(VANILLA_PLAINS_SKY_RGB, noon, 0.0, 0.0, 1, 9.0),
            plains
        );
    }

    #[test]
    fn brightness_dependent_fog_color_is_per_dimension() {
        let fog = [0.5, 0.6, 0.8];
        // Overworld: `b · 0.94 + 0.06` on red/green, `b · 0.91 + 0.09` on blue.
        rgb_close(
            vanilla_brightness_dependent_fog_color(VanillaFogDimension::Overworld, fog, 1.0),
            [0.5, 0.6, 0.8],
            1.0e-6,
        );
        rgb_close(
            vanilla_brightness_dependent_fog_color(VanillaFogDimension::Overworld, fog, 0.0),
            [0.03, 0.036, 0.072],
            1.0e-6,
        );
        // Nether is the identity, the End is `× 0.15`.
        rgb_close(
            vanilla_brightness_dependent_fog_color(VanillaFogDimension::Nether, fog, 0.0),
            fog,
            1.0e-6,
        );
        rgb_close(
            vanilla_brightness_dependent_fog_color(VanillaFogDimension::End, fog, 1.0),
            [0.075, 0.09, 0.12],
            1.0e-6,
        );
    }

    #[test]
    fn fog_color_mixes_sky_by_render_distance() {
        let noon = vanilla_time_of_day(6_000);
        let sky = vanilla_sky_color(VANILLA_PLAINS_SKY_RGB, noon, 0.0, 0.0, 0, 0.0);
        let fog = VANILLA_PLAINS_FOG_RGB;
        // At `rd >= 32` the sky mix is `1 - (0.25 + 0.75)^0.25 ~= 0`, so the
        // colour is the brightness-scaled biome fog colour.
        let long_view = vanilla_fog_color(&VanillaFogColorInput {
            time_of_day: noon,
            sky_color: sky,
            render_distance_chunks: 32,
            eye_y: 64.0,
            min_build_y: -64,
            ..VanillaFogColorInput::default()
        });
        rgb_close(long_view, fog, 1.0e-5);
        // A four-chunk view reads mostly sky: `1 - (0.25 + 0.09375)^0.25`.
        let short_view = vanilla_fog_color(&VanillaFogColorInput {
            time_of_day: noon,
            sky_color: sky,
            render_distance_chunks: 4,
            eye_y: 64.0,
            min_build_y: -64,
            ..VanillaFogColorInput::default()
        });
        let mix = 1.0 - (0.25 + 0.75 * 4.0 / 32.0f32).powf(0.25);
        let expected = [
            fog[0] + (sky[0] - fog[0]) * mix,
            fog[1] + (sky[1] - fog[1]) * mix,
            fog[2] + (sky[2] - fog[2]) * mix,
        ];
        rgb_close(short_view, expected, 1.0e-5);
        // Changing only the biome fog colour changes the result.
        let red_biome = vanilla_fog_color(&VanillaFogColorInput {
            time_of_day: noon,
            sky_color: sky,
            biome_fog_rgb: [0.9, 0.1, 0.1],
            render_distance_chunks: 32,
            eye_y: 64.0,
            min_build_y: -64,
            ..VanillaFogColorInput::default()
        });
        rgb_close(red_biome, [0.9, 0.1, 0.1], 1.0e-5);
        assert!(red_biome[1] < long_view[1]);
    }

    #[test]
    fn fog_color_keeps_the_nether_identity_and_medium_colours() {
        let noon = vanilla_time_of_day(6_000);
        let fog = [0.4, 0.2, 0.2];
        let nether = vanilla_fog_color(&VanillaFogColorInput {
            dimension: VanillaFogDimension::Nether,
            time_of_day: noon,
            biome_fog_rgb: fog,
            sky_color: [0.0; 3],
            render_distance_chunks: 32,
            eye_y: 64.0,
            min_build_y: -64,
            ..VanillaFogColorInput::default()
        });
        // Nether `getBrightnessDependentFogColor` is the identity, so the
        // Overworld's `0.94/0.91` scale must never reach it.
        rgb_close(nether, fog, 1.0e-5);
        // Lava and powder snow are vanilla's fixed colours.
        let lava = vanilla_fog_color(&VanillaFogColorInput {
            medium: VanillaFogMedium::Lava,
            time_of_day: noon,
            eye_y: 64.0,
            min_build_y: -64,
            ..VanillaFogColorInput::default()
        });
        rgb_close(lava, [0.6, 0.1, 0.0], 1.0e-6);
        let snow = vanilla_fog_color(&VanillaFogColorInput {
            medium: VanillaFogMedium::PowderSnow,
            time_of_day: noon,
            eye_y: 64.0,
            min_build_y: -64,
            ..VanillaFogColorInput::default()
        });
        rgb_close(snow, [0.623, 0.734, 0.785], 1.0e-6);
        // Water lerps the previous colour toward the new one, then divides by
        // 255 in vanilla; the caller supplies `0.0..=1.0` directly here.
        let water = vanilla_fog_color(&VanillaFogColorInput {
            medium: VanillaFogMedium::Water {
                water_fog_rgb: [0.2, 0.3, 0.9],
                previous_water_fog_rgb: [0.0, 0.0, 0.4],
                blend: 0.5,
            },
            time_of_day: noon,
            eye_y: 64.0,
            min_build_y: -64,
            ..VanillaFogColorInput::default()
        });
        rgb_close(water, [0.1, 0.15, 0.65], 1.0e-6);
    }

    #[test]
    fn fog_color_applies_rain_thunder_darken_and_void() {
        let noon = vanilla_time_of_day(6_000);
        let sky = vanilla_sky_color(VANILLA_PLAINS_SKY_RGB, noon, 0.0, 0.0, 0, 0.0);
        let base = VanillaFogColorInput {
            time_of_day: noon,
            sky_color: sky,
            render_distance_chunks: 32,
            eye_y: 64.0,
            min_build_y: -64,
            ..VanillaFogColorInput::default()
        };
        let clear = vanilla_fog_color(&base);
        // Rain scales red/green by `1 - rain · 0.5` and blue by `1 - rain · 0.4`.
        let rainy = vanilla_fog_color(&VanillaFogColorInput {
            rain_level: 1.0,
            ..base
        });
        rgb_close(
            rainy,
            [clear[0] * 0.5, clear[1] * 0.5, clear[2] * 0.6],
            1.0e-5,
        );
        // Thunder scales every channel by `1 - thunder · 0.5`.
        let storm = vanilla_fog_color(&VanillaFogColorInput {
            thunder_level: 1.0,
            ..base
        });
        rgb_close(
            storm,
            [clear[0] * 0.5, clear[1] * 0.5, clear[2] * 0.5],
            1.0e-5,
        );
        // `darkenWorldAmount` doubles into the fog at `0.7/0.6/0.6`.
        let dark = vanilla_fog_color(&VanillaFogColorInput {
            darken_world: 1.0,
            ..base
        });
        rgb_close(
            dark,
            [clear[0] * 0.7, clear[1] * 0.6, clear[2] * 0.6],
            1.0e-5,
        );
        // The void factor is `clamp(eye_y - min_build_y, 0, 1)^2`: fog is
        // untouched inside the world and black at the minimum build height.
        let in_world = vanilla_fog_color(&VanillaFogColorInput {
            eye_y: -60.0,
            ..base
        });
        assert!(in_world.iter().all(|c| *c > 0.0));
        let void = vanilla_fog_color(&VanillaFogColorInput {
            eye_y: -64.0,
            ..base
        });
        rgb_close(void, [0.0; 3], 1.0e-6);
        // The vision scale lifts toward full white.
        let lit = vanilla_fog_color(&VanillaFogColorInput {
            vision_scale: 1.0,
            ..base
        });
        let lift = (1.0 / clear[0]).min(1.0 / clear[1]).min(1.0 / clear[2]);
        rgb_close(
            lit,
            [clear[0] * lift, clear[1] * lift, clear[2] * lift],
            1.0e-5,
        );
    }

    #[test]
    fn fog_curve_is_a_smoothstep_over_the_vanilla_metric() {
        let start = 100.0;
        let end = 200.0;
        assert_eq!(vanilla_fog_factor(start, start, end), 0.0);
        assert_eq!(vanilla_fog_factor(end, start, end), 1.0);
        assert_eq!(vanilla_fog_factor(0.0, start, end), 0.0);
        assert_eq!(vanilla_fog_factor(1.0e6, start, end), 1.0);
        let mid = vanilla_fog_factor(150.0, start, end);
        assert!((mid - 0.5).abs() < 1.0e-6, "{mid}");
        // A degenerate window stays finite instead of dividing by zero.
        assert!(vanilla_fog_factor(10.0, 5.0, 5.0).is_finite());
        // The metric is `length` for a sphere and `max(length(xz), |y|)` for
        // the vanilla terrain cylinder: a point 100 up is exactly 100 away.
        let up = [0.0, 100.0, 0.0];
        assert!((vanilla_fog_distance(up, VanillaFogShape::Spherical) - 100.0).abs() < 1.0e-5);
        assert!((vanilla_fog_distance(up, VanillaFogShape::Cylindrical) - 100.0).abs() < 1.0e-5);
        // On the horizontal plane the two agree; off it the cylinder does not
        // grow the way the sphere does.
        assert!(
            (vanilla_fog_distance([3.0, 0.0, 4.0], VanillaFogShape::Cylindrical) - 5.0).abs()
                < 1.0e-6
        );
        let corner = [30.0, 40.0, 0.0];
        assert!((vanilla_fog_distance(corner, VanillaFogShape::Spherical) - 50.0).abs() < 1.0e-5);
        assert!((vanilla_fog_distance(corner, VanillaFogShape::Cylindrical) - 40.0).abs() < 1.0e-5);
        // The 32-block floor: a three-chunk view still fogs over 32 blocks.
        assert_eq!(
            vanilla_fog_distances(VanillaFogKind::Air { thick_fog: false }, 16.0),
            (28.0, 32.0)
        );
        assert_eq!(
            vanilla_fog_distances(VanillaFogKind::Air { thick_fog: false }, 0.0),
            (28.0, 32.0)
        );
    }

    /// `FogMode.FOG_SKY` runs the same `setupFog` table as terrain but
    /// without the `32.0` floor and with the sky-only branch outputs:
    /// air `(0.0, view)`, blindness `(0.0, 0.8 * f6)`, darkness `(0.0, f6)`.
    #[test]
    fn sky_fog_distances_follow_the_fog_sky_mode_table() {
        fn close(actual: (f32, f32), expected: (f32, f32)) {
            assert!(
                (actual.0 - expected.0).abs() < 1.0e-4 && (actual.1 - expected.1).abs() < 1.0e-4,
                "expected {expected:?}, got {actual:?}"
            );
        }
        let air = VanillaFogKind::Air { thick_fog: false };
        let water = VanillaFogKind::Water {
            water_vision: 1.0,
            closer_water_fog: false,
        };
        let lava = VanillaFogKind::Lava {
            spectator: false,
            fire_resistance: false,
        };
        let powder = VanillaFogKind::PowderSnow { spectator: false };
        let nether = VanillaFogKind::Air { thick_fog: true };
        // Overworld air keeps the raw distance — no 32-block floor.
        close(vanilla_sky_fog_distances(air, 128.0), (0.0, 128.0));
        close(vanilla_sky_fog_distances(air, 16.0), (0.0, 16.0));
        close(vanilla_sky_fog_distances(air, 0.0), (0.0, 1.0));
        close(vanilla_sky_fog_distances(air, f32::NAN), (0.0, 128.0));
        // The thick-fog (Nether) medium resolves identically in both modes.
        close(vanilla_sky_fog_distances(nether, 128.0), (6.4, 64.0));
        // Water/lava/powder snow ignore the mode entirely.
        close(vanilla_sky_fog_distances(water, 128.0), (-8.0, 96.0));
        close(vanilla_sky_fog_distances(water, 48.0), (-8.0, 48.0));
        close(vanilla_sky_fog_distances(lava, 128.0), (0.25, 1.0));
        close(vanilla_sky_fog_distances(powder, 128.0), (0.0, 2.0));
        // Blindness: `f6 = lerp(factor, rd, 5)`, sky end `0.8 * f6`.
        close(
            vanilla_sky_fog_distances(VanillaFogKind::Blindness { factor: 1.0 }, 128.0),
            (0.0, 4.0),
        );
        close(
            vanilla_sky_fog_distances(VanillaFogKind::Blindness { factor: 0.5 }, 128.0),
            (0.0, 53.2),
        );
        // Darkness: `f6 = lerp(factor, rd, 15)`, sky end `f6`.
        close(
            vanilla_sky_fog_distances(VanillaFogKind::Darkness { factor: 1.0 }, 128.0),
            (0.0, 15.0),
        );
        close(
            vanilla_sky_fog_distances(VanillaFogKind::Darkness { factor: 0.5 }, 128.0),
            (0.0, 71.5),
        );
        // Spectator branches still win inside the shared table.
        close(
            vanilla_sky_fog_distances(
                VanillaFogKind::Lava {
                    spectator: true,
                    fire_resistance: false,
                },
                128.0,
            ),
            (-8.0, 64.0),
        );
        close(
            vanilla_sky_fog_distances(
                VanillaFogKind::PowderSnow { spectator: true },
                128.0,
            ),
            (-8.0, 64.0),
        );
    }
}
