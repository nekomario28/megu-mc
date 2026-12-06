// SPDX-License-Identifier: LGPL-3.0-or-later
//! Smooth biome/dimension atmosphere blending and chunk fade-in polish,
//! plus the geometry bridges that turn client-port's layered voxel clouds
//! and 3D cubic planets/suns into `TerrainVertex` buffers.
//!
//! * [`BiomeAtmosphereBlender`] — exponential `dt_sec`-driven lerp of sky
//!   zenith/horizon, fog color/density, and underwater/cave depth tint so
//!   crossing a biome border or ascending into orbit never hard-cuts.
//! * [`blend_dimension_crossfade`] — cubic-smoothstep crossfade between
//!   two resolved atmospheres for Phase-1 seamless portal transfers, so a
//!   dimension swap eases every channel instead of flashing.
//! * [`ChunkFadeTracker`] — per-`(cx, cz)` arrival ages producing a smooth
//!   `0.0 -> 1.0` fade over a quarter second.
//! * [`voxel_clouds_to_geometry`], [`planet_body_to_geometry`],
//!   [`planet_subworld_transform`] — convert `generate_layered_voxel_clouds`
//!   and `build_3d_planet_mesh` output straight into GPU-ready geometry.

use std::collections::{BTreeMap, BTreeSet};

use megu_client_mesh::space_sky_bridge::{
    build_3d_planet_mesh, DimensionAdaptationPolicy, PlanetSkyBody, SkyBodyPlacement,
    PLANET_TINT_ATMOSPHERE, PLANET_TINT_RELIEF, PLANET_TINT_RING, PLANET_TINT_SURFACE,
};
use megu_client_mesh::vanilla_plus_3d::ExtrudedMesh;
use megu_client_mesh::vanilla_plus_nature::{
    cloud_deck_spec, CloudLighting, CloudSkyConditions, VoxelCloudCell, FACE_NEG_X, FACE_NEG_Y,
    FACE_NEG_Z, FACE_POS_X, FACE_POS_Y, FACE_POS_Z,
};

use crate::subworld_render::{box_face_corners, SubWorldTransform, TerrainVertex};

// ---------------------------------------------------------------------------
// Atmosphere parameters + exponential blender
// ---------------------------------------------------------------------------

/// One fully-resolved atmosphere state: what the sky pass, fog pass and
/// lit-geometry shading consume for one frame. All fields are sanitized on
/// write (non-finite reads as the neutral default for that field).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AtmosphereParams {
    /// Sky color at the zenith.
    pub sky_zenith_rgb: [f32; 3],
    /// Sky color at the horizon (also the clear color).
    pub sky_horizon_rgb: [f32; 3],
    /// Fog color the distance dissolve blends toward.
    pub fog_rgb: [f32; 3],
    /// Exponential fog density (`0.0` = no haze, vacuum keeps this at 0).
    pub fog_density: f32,
    /// Underwater/cave depth tint multiplied into shaded color.
    pub depth_tint_rgb: [f32; 3],
    /// Depth tint strength `0.0..=1.0` (`0` = dry air).
    pub depth_tint_strength: f32,
    /// Hemisphere ambient light color.
    pub ambient_rgb: [f32; 3],
    /// Directional sun intensity multiplier.
    pub sun_intensity: f32,
}

impl Default for AtmosphereParams {
    /// Overworld noon: vanilla-ish blue sky, mild haze, no depth tint.
    fn default() -> Self {
        Self {
            sky_zenith_rgb: [0.30, 0.55, 0.98],
            sky_horizon_rgb: [0.62, 0.75, 0.92],
            fog_rgb: [0.62, 0.75, 0.92],
            fog_density: 0.0022,
            depth_tint_rgb: [0.45, 0.65, 0.85],
            depth_tint_strength: 0.0,
            ambient_rgb: [0.42, 0.46, 0.55],
            sun_intensity: 1.0,
        }
    }
}

fn clean(v: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        fallback
    }
}

fn clean_rgb(rgb: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    [
        clean(rgb[0], fallback[0]),
        clean(rgb[1], fallback[1]),
        clean(rgb[2], fallback[2]),
    ]
}

/// Bound a sanitized rgb triple: colors are linear-space light values, so
/// anything outside `0.0..=4.0` (negative albedo, absurd HDR) is clamped —
/// matching the `fog_density`/`sun_intensity` bounds below.
fn clamp_rgb(rgb: [f32; 3]) -> [f32; 3] {
    [
        rgb[0].clamp(0.0, 4.0),
        rgb[1].clamp(0.0, 4.0),
        rgb[2].clamp(0.0, 4.0),
    ]
}

fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

fn scale3(rgb: [f32; 3], k: f32) -> [f32; 3] {
    [rgb[0] * k, rgb[1] * k, rgb[2] * k]
}

/// Vanilla's eight texture phases repeat every eight in-game days.
pub const fn vanilla_moon_phase(day: i64) -> u8 {
    day.rem_euclid(8) as u8
}

/// Dimension palette used by the built-in Vanilla sky/fog resolver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VanillaDimension {
    Overworld,
    Nether,
    End,
}

/// `Camera.getFluidInCamera()`: the medium the *render camera* itself sits in.
///
/// Vanilla resolves this from the camera pose — water from the camera's own
/// block, lava and powder snow from the five near-plane points — and then
/// hands the result to the fog colour/range producer. It is deliberately not
/// the same question as `Player.isEyeInFluid`, which gates the water screen
/// overlay and the `6/7` FOV pull-in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CameraFluid {
    /// `FogType.NONE`.
    #[default]
    None,
    /// `FogType.WATER`.
    Water,
    /// `FogType.LAVA`.
    Lava,
    /// `FogType.POWDER_SNOW`.
    PowderSnow,
}

/// Medium or status effect that replaces the dimension's ordinary fog.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VanillaFogOverride {
    None,
    Underwater { biome_tint: [f32; 3], depth_blocks: f32 },
    Lava,
    PowderSnow,
    Blindness { ticks_remaining: u32 },
    Darkness { ticks_remaining: u32 },
}

/// Inputs needed to resolve a deterministic, headless Vanilla sky state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VanillaAtmosphereInput {
    pub dimension: VanillaDimension,
    pub day: i64,
    pub time_of_day_ticks: u64,
    pub rain_strength: f32,
    pub snow_strength: f32,
    pub lightning_flash: f32,
    pub fog_override: VanillaFogOverride,
    /// Render distance in blocks (`chunks * 16`); sets the fog range and the
    /// `setupColor` sky mix.
    pub render_distance_blocks: f32,
    /// Vanilla `Level.getThunderLevel(partial)` — already multiplied by the
    /// rain level.
    pub thunder_strength: f32,
    /// Vanilla `ClientLevel.getSkyFlashTime()`, the remaining flash ticks.
    pub sky_flash_ticks: u32,
    /// `GameRenderer.darkenWorldAmount`.
    pub darken_world: f32,
    /// Camera eye height and the level's minimum build height — the pair
    /// `setupColor`'s void factor measures.
    pub eye_y: f32,
    pub min_build_y: i32,
    /// `ClientLevelData.getClearColorScale()`.
    pub clear_color_scale: f32,
    /// `MobEffectInstance.getBlendFactor(entity, partialTick)` for the
    /// Darkness fog driver (`ger$b` lerps the fog end toward `15.0` on it
    /// and `setupColor`'s factor is `1 - blend`). Only read while
    /// `fog_override` is `Darkness`; `1.0` saturates.
    pub darkness_blend_factor: f32,
    /// Biome `getSkyColor` / `getFogColor` / `getWaterFogColor`, sRGB
    /// `0.0..=1.0`.
    pub biome_sky_rgb: [f32; 3],
    pub biome_fog_rgb: [f32; 3],
    pub biome_water_fog_rgb: [f32; 3],
    /// Camera look vector (`Camera.getLookVector`); only `.x` enters the
    /// sunrise-axis dot `FogRenderer.setupColor` computes as
    /// `look · (sign(sin(sunAngle)), 0, 0)`. `[0.0; 3]` keeps the dawn/dusk
    /// fog tint inert for callers that have no camera yet.
    pub camera_forward: [f32; 3],
    /// `GameRenderer.getNightVisionScale(player, partialTick)` — already
    /// gated on `!hasEffect(DARKNESS)` by the caller. `0.0` (the default)
    /// leaves the fog colour exactly where `setupColor` left it.
    pub night_vision_scale: f32,
}

impl Default for VanillaAtmosphereInput {
    fn default() -> Self {
        Self {
            dimension: VanillaDimension::Overworld,
            day: 0,
            time_of_day_ticks: 6000,
            rain_strength: 0.0,
            snow_strength: 0.0,
            lightning_flash: 0.0,
            fog_override: VanillaFogOverride::None,
            render_distance_blocks: 12.0 * 16.0,
            thunder_strength: 0.0,
            sky_flash_ticks: 0,
            darken_world: 0.0,
            eye_y: 64.0,
            min_build_y: -64,
            clear_color_scale: 1.0,
            darkness_blend_factor: 1.0,
            biome_sky_rgb: megu_kernel::VANILLA_PLAINS_SKY_RGB,
            biome_fog_rgb: megu_kernel::VANILLA_PLAINS_FOG_RGB,
            biome_water_fog_rgb: megu_kernel::VANILLA_PLAINS_WATER_FOG_RGB,
            camera_forward: [0.0; 3],
            night_vision_scale: 0.0,
        }
    }
}

/// Which branch of `LevelRenderer.renderSky` the dimension takes.
///
/// The analytic dome is an Overworld-only surface: vanilla returns before the
/// sky disc for `POWDER_SNOW`, `LAVA` and any mob effect that blocks the sky,
/// draws the End cube instead of a dome in the End, and draws nothing in a
/// dimension whose `skyType()` is `NONE` (the Nether).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VanillaSkyKind {
    /// `SkyType.NORMAL` — draw the dome.
    Normal,
    /// `SkyType.NONE` or a blocking medium — draw nothing; the clear colour
    /// is the whole sky.
    None,
    /// `SkyType.END` — the End cube draws, not the dome.
    End,
}

/// Resolved Vanilla celestial/weather data alongside the interpolated fog.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VanillaSkyState {
    pub atmosphere: AtmosphereParams,
    pub moon_phase: u8,
    pub rain_strength: f32,
    pub snow_strength: f32,
    pub lightning_flash: f32,
    pub sunrise_glow: f32,
    pub night_strength: f32,
    /// Vanilla `FogRenderer.setupFog` `(start, end)` in blocks for the
    /// resolved dimension, medium and render distance.
    pub fog_range: (f32, f32),
    /// The `FogShape` `setupFog` published alongside that range — the metric
    /// `fog.glsl` measures fragment distance with (`Cylindrical` for ordinary
    /// air, `Spherical` inside lava, powder snow, the Nether's thick fog, and
    /// under blindness/darkness). Consumers must read the shape from here
    /// rather than assume vanilla's terrain cylinder.
    pub fog_shape: megu_kernel::entity_interp::VanillaFogShape,
    /// The `FogMode.FOG_SKY` `(start, end)` in blocks — the range in force
    /// while `renderSky` draws the sky disc, which is what ramps the dome
    /// from the zenith colour to `fog_rgb` at the horizon.
    pub sky_fog_range: (f32, f32),
    /// The `FogMode.FOG_SKY` `FogShape`, resolved by the same `setupFog`
    /// branch. The dome itself draws the metric the WGSL hard-codes
    /// (`Cylinder`), which is vanilla's sky branch for every medium that
    /// reaches the dome: the Nether (`thick_fog`), blindness/darkness and
    /// lava/powder snow all resolve `sky_kind == None` and draw no disc.
    pub sky_fog_shape: megu_kernel::entity_interp::VanillaFogShape,
    /// `LevelRenderer.renderSky`'s dimension branch for this frame.
    pub sky_kind: VanillaSkyKind,
    /// `ClientLevel.getSkyColor` for this frame, sRGB `0.0..=1.0` — the dome's
    /// base colour and the value `renderSky` tints the sky disc with.
    pub sky_rgb: [f32; 3],
    /// `FogRenderer.setupColor` for this frame, sRGB `0.0..=1.0` — the fog
    /// blend target and the colour vanilla clears the world pass with.
    pub fog_rgb: [f32; 3],
}

/// Vanilla `FogRenderer.setupFog` distances for a dimension and fog override.
///
/// The distances themselves live in
/// [`megu_kernel::entity_interp::vanilla_fog_distances`]; this maps the
/// renderer's dimension/override vocabulary onto that model so the sky
/// resolver and the kernel cannot disagree. `water_vision` is `1.0` here
/// because the biome-derived vision scale is a live-player input.
/// `darkness_blend_factor` is
/// `MobEffectInstance.getBlendFactor(entity, partialTick)` — `ger$b`'s lerp
/// delta for the `15.0`-block darkness end.
pub fn vanilla_fog_distances(
    dimension: VanillaDimension,
    fog_override: VanillaFogOverride,
    darkness_blend_factor: f32,
    render_distance_blocks: f32,
) -> (f32, f32) {
    use megu_kernel::entity_interp::vanilla_fog_distances as distances;

    let kind = vanilla_fog_kind(dimension, fog_override, darkness_blend_factor);
    distances(kind, render_distance_blocks)
}

/// The `(start, end, shape)` triple of the same `FOG_TERRAIN` call — the
/// shape-tagged view [`resolve_vanilla_sky`] publishes as
/// [`VanillaSkyState::fog_range`] / [`VanillaSkyState::fog_shape`].
pub fn vanilla_fog_params(
    dimension: VanillaDimension,
    fog_override: VanillaFogOverride,
    darkness_blend_factor: f32,
    render_distance_blocks: f32,
) -> (f32, f32, megu_kernel::entity_interp::VanillaFogShape) {
    use megu_kernel::entity_interp::vanilla_fog_params as params;

    let kind = vanilla_fog_kind(dimension, fog_override, darkness_blend_factor);
    params(kind, render_distance_blocks)
}

/// The `FOG_SKY` counterpart of [`vanilla_fog_params`] — the range and shape
/// `LevelRenderer.renderSky` draws the disc under.
pub fn vanilla_sky_fog_params(
    dimension: VanillaDimension,
    fog_override: VanillaFogOverride,
    darkness_blend_factor: f32,
    render_distance_blocks: f32,
) -> (f32, f32, megu_kernel::entity_interp::VanillaFogShape) {
    use megu_kernel::entity_interp::vanilla_sky_fog_params as params;

    let kind = vanilla_fog_kind(dimension, fog_override, darkness_blend_factor);
    params(kind, render_distance_blocks)
}

/// The `VanillaFogKind` `FogRenderer.setupFog` resolves for this
/// dimension/override pair — shared by the terrain range and the
/// `FOG_SKY` range so the two modes can never disagree about the medium.
/// `water_vision` is `1.0` because the biome-derived vision scale is a
/// live-player input.
fn vanilla_fog_kind(
    dimension: VanillaDimension,
    fog_override: VanillaFogOverride,
    darkness_blend_factor: f32,
) -> megu_kernel::entity_interp::VanillaFogKind {
    use megu_kernel::entity_interp::VanillaFogKind;

    // The Nether's closed roof keeps the thick fog; the End and the
    // Overworld both use the ordinary terrain range.
    let thick_fog = matches!(dimension, VanillaDimension::Nether);
    match fog_override {
        VanillaFogOverride::None => VanillaFogKind::Air { thick_fog },
        VanillaFogOverride::Underwater { .. } => VanillaFogKind::Water {
            water_vision: 1.0,
            closer_water_fog: false,
        },
        VanillaFogOverride::Lava => VanillaFogKind::Lava {
            spectator: false,
            fire_resistance: false,
        },
        VanillaFogOverride::PowderSnow => VanillaFogKind::PowderSnow { spectator: false },
        // `ger$a` lerps the fog end toward `5.0` on `min(1, duration/20)`;
        // `u32::MAX` (`INFINITE_DURATION`) saturates at `1.0`.
        VanillaFogOverride::Blindness { ticks_remaining } => VanillaFogKind::Blindness {
            factor: (ticks_remaining as f32 / 20.0).min(1.0),
        },
        // `ger$b` lerps toward `15.0` on `getBlendFactor`.
        VanillaFogOverride::Darkness { .. } => VanillaFogKind::Darkness {
            factor: clean(darkness_blend_factor, 1.0).clamp(0.0, 1.0),
        },
    }
}

/// Rain or snow plane type for the deterministic camera-centered sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrecipitationKind {
    Rain,
    Snow,
}

/// One world-space precipitation quad and its alpha tint.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PrecipitationQuad {
    pub positions: [[f32; 3]; 4],
    pub color: [f32; 4],
}

/// Fixed-capacity precipitation batch. Building or clearing it never allocates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PrecipitationSheet {
    pub quads: [PrecipitationQuad; 64],
    pub len: usize,
}

impl Default for PrecipitationSheet {
    fn default() -> Self {
        Self { quads: [PrecipitationQuad::default(); 64], len: 0 }
    }
}

/// Build a deterministic, fixed-capacity rain or snow sheet around the camera.
pub fn build_precipitation_sheet(
    camera: [f32; 3],
    intensity: f32,
    kind: PrecipitationKind,
    seed: u64,
) -> PrecipitationSheet {
    let mut sheet = PrecipitationSheet::default();
    if !camera.iter().all(|value| value.is_finite()) {
        return sheet;
    }
    let strength = clean(intensity, 0.0).clamp(0.0, 1.0);
    sheet.len = (64.0 * strength).round() as usize;
    for i in 0..sheet.len {
        let hash = seed
            .wrapping_add((i as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15))
            .wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let unit = |shift: u32| ((hash.rotate_left(shift) & 0xffff) as f32) / 65535.0;
        let x = camera[0] + (unit(13) - 0.5) * 16.0;
        let z = camera[2] + (unit(31) - 0.5) * 16.0;
        let y = camera[1] + 7.0 + unit(47) * 12.0;
        let (half_width, length, slant, color) = match kind {
            PrecipitationKind::Rain => (0.025, 0.75, 0.08, [0.72, 0.82, 1.0, 0.62]),
            PrecipitationKind::Snow => (0.06, 0.11, 0.025, [0.94, 0.97, 1.0, 0.86]),
        };
        sheet.quads[i] = PrecipitationQuad {
            positions: [
                [x - half_width, y, z],
                [x + half_width, y, z],
                [x + half_width + slant, y - length, z],
                [x - half_width + slant, y - length, z],
            ],
            color,
        };
    }
    sheet
}

/// Resolve dimension, weather, celestial and status fog without a GPU.
pub fn resolve_vanilla_sky(input: VanillaAtmosphereInput) -> VanillaSkyState {
    let (mut atmosphere, sky_enabled) = match input.dimension {
        VanillaDimension::Overworld => (AtmosphereParams::default(), true),
        VanillaDimension::Nether => (AtmosphereParams {
            sky_zenith_rgb: [0.20, 0.035, 0.025],
            sky_horizon_rgb: [0.42, 0.075, 0.035],
            fog_rgb: [0.20, 0.035, 0.025],
            fog_density: 0.025,
            depth_tint_rgb: [0.7, 0.2, 0.1],
            depth_tint_strength: 0.1,
            ambient_rgb: [0.30, 0.08, 0.04],
            sun_intensity: 0.0,
        }, false),
        VanillaDimension::End => (AtmosphereParams {
            sky_zenith_rgb: [0.015, 0.006, 0.035],
            sky_horizon_rgb: [0.025, 0.012, 0.055],
            fog_rgb: [0.015, 0.006, 0.035],
            fog_density: 0.002,
            depth_tint_rgb: [0.35, 0.08, 0.6],
            depth_tint_strength: 0.0,
            ambient_rgb: [0.15, 0.08, 0.22],
            sun_intensity: 0.0,
        }, false),
    };
    let rain = clean(input.rain_strength, 0.0).clamp(0.0, 1.0);
    let snow = clean(input.snow_strength, 0.0).clamp(0.0, 1.0);
    let flash = clean(input.lightning_flash, 0.0).clamp(0.0, 1.0);
    let ticks = input.time_of_day_ticks % TICKS_PER_DAY;
    let day_curve = ((ticks as f32 / TICKS_PER_DAY as f32) * std::f32::consts::TAU
        - std::f32::consts::FRAC_PI_2)
        .cos();
    // `day_curve` is `sin(tick phase)` — the sun's elevation, the same value
    // `compute_sun_direction(..).y` returns. The retired ramps cut night in
    // from a hard `sun.y <= 0.08` and ran the sunrise glow down a straight
    // line, so both a star fade and a horizon band ended on a visible kink at
    // a threshold. Cubic envelopes over `-0.12..=0.12` (night) and
    // `|y| < 0.22` (glow) share the shadow module's
    // `compute_twilight_handover` shape: smooth ends, no threshold.
    let night = if sky_enabled { 1.0 - sstep(-0.12, 0.12, day_curve) } else { 1.0 };
    let horizon = if sky_enabled { 1.0 - sstep(0.0, 0.22, day_curve.abs()) } else { 0.0 };
    if sky_enabled {
        atmosphere = atmosphere.with_time_of_day(input.time_of_day_ticks, rain);
        let weather = (rain + snow * 0.65).clamp(0.0, 1.0);
        atmosphere.sky_zenith_rgb = lerp3(atmosphere.sky_zenith_rgb, [0.42, 0.48, 0.55], weather * 0.48);
        atmosphere.sky_horizon_rgb = lerp3(atmosphere.sky_horizon_rgb, [0.58, 0.62, 0.68], weather * 0.38);
        atmosphere.fog_rgb = atmosphere.sky_horizon_rgb;
        atmosphere.fog_density = (atmosphere.fog_density * (1.0 + weather * 0.7)).clamp(0.0, 4.0);
    }
    // Lightning lifts the *sky* palette, and only a dimension that draws a sky
    // dome owns one: `LevelRenderer.renderSky` returns before the dome for the
    // Nether (no `SkyType`) and draws the End cube instead, so an invented
    // white lift there painted a flash the player can never see the source of.
    // `sky_enabled` is already the dimension-isolation contract for the
    // time-of-day tint above; the flash belongs to the same gate.
    if sky_enabled && flash > 0.0 {
        atmosphere.sky_zenith_rgb = lerp3(atmosphere.sky_zenith_rgb, [1.0, 1.0, 1.0], flash * 0.82);
        atmosphere.sky_horizon_rgb = lerp3(atmosphere.sky_horizon_rgb, [1.0, 1.0, 1.0], flash * 0.82);
        atmosphere.fog_rgb = lerp3(atmosphere.fog_rgb, [1.0; 3], flash * 0.82);
    }
    atmosphere = match input.fog_override {
        VanillaFogOverride::None => atmosphere,
        VanillaFogOverride::Underwater { biome_tint, depth_blocks } => atmosphere.underwater_from(biome_tint, depth_blocks),
        // Both sky-blocking media keep the palette's warm/cold identity, but
        // the fog colour is the one `FogRenderer.setupColor` writes: the lava
        // branch stores `d = 0.6f, e = 0.1f, f = 0.0f` (offsets 273..287) and
        // the powder-snow branch `0.623f, 0.734f, 0.785f` (offsets 304..322,
        // which it also pushes straight into `RenderSystem.clearColor`). The
        // retired `(0.6, 0.14, 0.02)` / `(0.78, 0.88, 0.96)` pair was a
        // hand-mixed saturation of those, i.e. a fog colour vanilla never
        // writes.
        VanillaFogOverride::Lava => AtmosphereParams {
            sky_zenith_rgb: [0.35, 0.08, 0.015], sky_horizon_rgb: [0.6, 0.14, 0.02],
            fog_rgb: [0.6, 0.1, 0.0], fog_density: 0.18, depth_tint_rgb: [1.0, 0.3, 0.05],
            depth_tint_strength: 0.65, ambient_rgb: [0.5, 0.16, 0.04], sun_intensity: 0.0,
        },
        VanillaFogOverride::PowderSnow => AtmosphereParams {
            sky_zenith_rgb: [0.72, 0.84, 0.94], sky_horizon_rgb: [0.78, 0.88, 0.96],
            fog_rgb: [0.623, 0.734, 0.785], fog_density: 0.16, depth_tint_rgb: [0.8, 0.9, 1.0],
            depth_tint_strength: 0.2, ambient_rgb: [0.72, 0.82, 0.94], sun_intensity: 0.2,
        },
        VanillaFogOverride::Blindness { ticks_remaining } => {
            let blend = (ticks_remaining as f32 / 20.0).clamp(0.0, 1.0);
            let target = [0.0; 3];
            atmosphere.sky_zenith_rgb = lerp3(atmosphere.sky_zenith_rgb, target, blend);
            atmosphere.sky_horizon_rgb = lerp3(atmosphere.sky_horizon_rgb, target, blend);
            atmosphere.fog_rgb = lerp3(atmosphere.fog_rgb, target, blend);
            atmosphere.fog_density = (atmosphere.fog_density + 0.08 * blend).clamp(0.0, 4.0);
            atmosphere
        }
        VanillaFogOverride::Darkness { ticks_remaining } => {
            let blend = (ticks_remaining as f32 / 40.0).clamp(0.0, 1.0);
            let target = [0.015, 0.012, 0.02];
            atmosphere.sky_zenith_rgb = lerp3(atmosphere.sky_zenith_rgb, target, blend);
            atmosphere.sky_horizon_rgb = lerp3(atmosphere.sky_horizon_rgb, target, blend);
            atmosphere.fog_rgb = lerp3(atmosphere.fog_rgb, target, blend);
            atmosphere.fog_density = (atmosphere.fog_density + 0.035 * blend).clamp(0.0, 4.0);
            atmosphere
        }
    }.sanitized();
    let time_of_day = megu_kernel::vanilla_time_of_day(input.time_of_day_ticks as i64);
    let sky_rgb = megu_kernel::vanilla_sky_color(
        input.biome_sky_rgb,
        time_of_day,
        input.rain_strength,
        input.thunder_strength,
        input.sky_flash_ticks,
        0.0,
    );
    let fog_rgb = megu_kernel::vanilla_fog_color(&megu_kernel::VanillaFogColorInput {
        dimension: match input.dimension {
            VanillaDimension::Overworld => megu_kernel::VanillaFogDimension::Overworld,
            VanillaDimension::Nether => megu_kernel::VanillaFogDimension::Nether,
            VanillaDimension::End => megu_kernel::VanillaFogDimension::End,
        },
        medium: match input.fog_override {
            VanillaFogOverride::None => megu_kernel::VanillaFogMedium::Air,
            VanillaFogOverride::Underwater { .. } => megu_kernel::VanillaFogMedium::Water {
                water_fog_rgb: input.biome_water_fog_rgb,
                previous_water_fog_rgb: input.biome_water_fog_rgb,
                blend: 1.0,
            },
            VanillaFogOverride::Lava => megu_kernel::VanillaFogMedium::Lava,
            VanillaFogOverride::PowderSnow => megu_kernel::VanillaFogMedium::PowderSnow,
            // Blindness and darkness replace the fog *range*; vanilla leaves
            // `setupColor` on the ordinary air branch for them.
            VanillaFogOverride::Blindness { .. } | VanillaFogOverride::Darkness { .. } => {
                megu_kernel::VanillaFogMedium::Air
            }
        },
        biome_fog_rgb: input.biome_fog_rgb,
        time_of_day,
        sky_color: sky_rgb,
        rain_level: rain,
        thunder_level: input.thunder_strength,
        render_distance_chunks: (input.render_distance_blocks / 16.0).max(0.0) as i32,
        // `DimensionSpecialEffects.getSunriseColor` (`geo.a(FF)[F`) is the
        // dawn/dusk ramp `FogRenderer.setupColor` blends the fog colour
        // toward when the camera looks at the sun's axis. Only the End
        // overrides it to `null`; the Nether inherits the base ramp.
        sunrise_color: vanilla_sunrise_color(input.dimension, time_of_day),
        // `look · (sign(sin(sunAngle)), 0, 0)` — `sunAngle` is
        // `Level.getSunAngle(partial)` = eased `time_of_day * TAU`.
        view_dot_sunrise_axis: vanilla_sunrise_view_dot(
            input.camera_forward[0],
            time_of_day,
        ),
        eye_y: input.eye_y,
        min_build_y: input.min_build_y,
        clear_color_scale: input.clear_color_scale,
        darken_world: input.darken_world,
        // Night vision lifts the fog toward white in `setupColor`; the
        // caller supplies `GameRenderer.getNightVisionScale` already gated
        // on `!hasEffect(DARKNESS)`, and `0.0` leaves the colour untouched.
        vision_scale: clean(input.night_vision_scale, 0.0),
        // `setupColor` replaces the void factor with the resolved
        // `MobEffectFogFunction`'s `getFactor`: `ger$e`'s default eases
        // `1 - duration / 20` over the effect's last second
        // (`endsWithin(19)`), `ger$b` returns `1 - getBlendFactor`.
        mob_effect_fog_factor: match input.fog_override {
            VanillaFogOverride::Blindness { ticks_remaining } => Some(if ticks_remaining <= 19 {
                1.0 - ticks_remaining as f32 / 20.0
            } else {
                0.0
            }),
            VanillaFogOverride::Darkness { .. } => Some(
                1.0 - clean(input.darkness_blend_factor, 1.0).clamp(0.0, 1.0),
            ),
            _ => None,
        },
    });
    let sky_kind = match (input.dimension, input.fog_override) {
        (VanillaDimension::End, _) => VanillaSkyKind::End,
        (VanillaDimension::Nether, _) => VanillaSkyKind::None,
        (
            VanillaDimension::Overworld,
            VanillaFogOverride::Lava
            | VanillaFogOverride::PowderSnow
            | VanillaFogOverride::Blindness { .. }
            | VanillaFogOverride::Darkness { .. },
        ) => VanillaSkyKind::None,
        (VanillaDimension::Overworld, _) => VanillaSkyKind::Normal,
    };
    let (fog_start, fog_end, fog_shape) = vanilla_fog_params(
        input.dimension,
        input.fog_override,
        input.darkness_blend_factor,
        input.render_distance_blocks,
    );
    let (sky_fog_start, sky_fog_end, sky_fog_shape) = vanilla_sky_fog_params(
        input.dimension,
        input.fog_override,
        input.darkness_blend_factor,
        input.render_distance_blocks,
    );
    VanillaSkyState {
        atmosphere, moon_phase: vanilla_moon_phase(input.day), rain_strength: rain,
        snow_strength: snow, lightning_flash: flash, sunrise_glow: horizon, night_strength: night,
        // One `setupFog` branch resolves both halves of the fog state: the
        // terrain `(start, end, shape)` and the `FOG_SKY` pair. Resolving the
        // medium once here keeps the range and the shape from disagreeing.
        fog_range: (fog_start, fog_end),
        fog_shape,
        // `FOG_SKY` runs the same `setupFog` table on the raw render
        // distance — the same medium, blindness/darkness factors and
        // Nether thick fog as the terrain range, minus the 32-block floor
        // and with the sky-only branch outputs.
        sky_fog_range: (sky_fog_start, sky_fog_end),
        sky_fog_shape,
        sky_kind,
        sky_rgb,
        fog_rgb,
    }
}

fn sstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// `DimensionSpecialEffects.getSunriseColor(float timeOfDay, float partial)`
/// (`geo.a(FF)[F`, verified against the pinned 1.21.1 bytecode).
///
/// `g = Mth.cos(timeOfDay * TAU) - 0.0f` (offsets 3..12) is the sun's
/// elevation cosine windowed to `[-0.4, 0.4]` around dawn/dusk; inside it the
/// ramp returns `(i * 0.3 + 0.7, i² * 0.7 + 0.2, i² * 0 + 0.2, alpha²)` with
/// `i = (g - (-0.0)) / 0.4 * 0.5 + 0.5` (offsets 34..48) and
/// `alpha = 1 - (1 - sin(i * PI)) * 0.99` (offsets 50..65), squared at 67..72.
/// `EndEffects` (`geo$a`) overrides the method to return `null`; the Nether
/// (`geo$b`) does not, so it inherits this ramp.
///
/// The cosine is **not** negated: the window is symmetric, so a mirrored `g`
/// still passes the membership test, but the ramp index flips to `1 - i` and
/// paints the dawn/dusk RGB of the opposite shoulder (tick 0 went from
/// `(0.931, 0.614, 0.2)` to `(0.769, 0.237, 0.2)`).
fn vanilla_sunrise_color(
    dimension: VanillaDimension,
    time_of_day: f32,
) -> Option<[f32; 4]> {
    if matches!(dimension, VanillaDimension::End) || !time_of_day.is_finite() {
        return None;
    }
    let g = (time_of_day * std::f32::consts::TAU).cos();
    if !(-0.4..=0.4).contains(&g) {
        return None;
    }
    // `(g - (-0.0)) / 0.4 * 0.5 + 0.5`, evaluated in that order: the literal
    // bytecode sequence, so a `g` the window accepts lands on the same ramp
    // index vanilla does.
    let i = g / 0.4 * 0.5 + 0.5;
    let mut alpha = 1.0 - (1.0 - (i * std::f32::consts::PI).sin()) * 0.99;
    alpha *= alpha;
    Some([i * 0.3 + 0.7, i * i * 0.7 + 0.2, 0.2, alpha])
}

/// `FogRenderer.setupColor`'s look-axis dot: the look vector dotted with
/// `(sign(sin(sunAngle)), 0, 0)` where `sunAngle = timeOfDay * TAU`.
/// Returns the raw signed dot; the kernel clamps it at `0.0` exactly as
/// vanilla's `max(0.0)` does.
fn vanilla_sunrise_view_dot(look_x: f32, time_of_day: f32) -> f32 {
    let sign = if (time_of_day * std::f32::consts::TAU).sin() > 0.0 {
        -1.0
    } else {
        1.0
    };
    clean(look_x, 0.0) * sign
}

// ---------------------------------------------------------------------------
// Time-of-day color temperature + Beer-Lambert water column
// ---------------------------------------------------------------------------

/// Minecraft day length in ticks (24000): tick 0 is sunrise, 6000 noon,
/// 12000 sunset, 18000 midnight.
const TICKS_PER_DAY: u64 = 24_000;

/// Per-channel Beer-Lambert absorption coefficients for open ocean water
/// (per block): red dies first, then green; blue travels farthest.
pub const WATER_ABSORPTION_RGB: [f32; 3] = [0.30, 0.10, 0.045];

/// Default biome water tint (vanilla-ish clear-ocean teal). Biomes that tint
/// their water pass their own color into [`AtmosphereParams::underwater_from`].
pub const DEFAULT_WATER_TINT_RGB: [f32; 3] = [0.10, 0.30, 0.42];

/// The sun's elevation for one tick of the Vanilla day: `sin(tick phase)`,
/// so tick `0` is sunrise (`0.0`), `6000` noon (`1.0`) and `18000` midnight
/// (`-1.0`) — the same `y` `compute_sun_direction` returns.
///
/// Keeping one shared elevation term means the rich atmosphere, the celestial
/// passes and the shadow handover all agree on where the horizon is.
pub fn sun_elevation(world_time_ticks: u64) -> f32 {
    let ticks = (world_time_ticks % TICKS_PER_DAY) as f32;
    (std::f32::consts::TAU * ticks / TICKS_PER_DAY as f32).sin()
}

/// Radiance the rich palette keeps at deep midnight, as a fraction of its
/// noon value.
///
/// Vanilla's own daylight weight reaches exactly `0.0` at midnight, so the
/// literal authored sky at `18_000` is black. The Megu palette keeps a
/// moonlit floor instead: enough for silhouettes and the moon's own rim to
/// read, far below the `0.83` a hue-only multiply used to leave behind.
pub const MOONLIT_NIGHT_RADIANCE_FLOOR: f32 = 0.06;

/// Vanilla's own daylight weight for one tick of the day.
///
/// `ClientLevel.getSkyColor` and `DimensionSpecialEffects.getBrightnessDependentFogColor`
/// both scale the biome palette by
/// [`megu_kernel::vanilla_day_brightness`] of the level's time of day; this is
/// that same weight, so the rich palette cannot invent a second brightness
/// curve that disagrees with the light map, the fog colour and the sky disc.
pub fn vanilla_daylight_weight(world_time_ticks: u64) -> f32 {
    let ticks = (world_time_ticks % TICKS_PER_DAY) as i64;
    megu_kernel::vanilla_day_brightness(megu_kernel::vanilla_time_of_day(ticks))
}

/// Scalar radiance gain the rich sky/fog/ambient palette carries for one tick:
/// vanilla's daylight weight lifted off zero by
/// [`MOONLIT_NIGHT_RADIANCE_FLOOR`].
///
/// `1.0` at noon, `~0.94` at sunrise and sunset, [`MOONLIT_NIGHT_RADIANCE_FLOOR`]
/// at midnight, continuous across the whole clock. Multiplying every authored
/// channel by one *scalar* keeps the palette's hue — including the warm dusk
/// rim — intact while the magnitude follows the vanilla day.
pub fn moonlit_radiance_gain(world_time_ticks: u64) -> f32 {
    let daylight = vanilla_daylight_weight(world_time_ticks).clamp(0.0, 1.0);
    MOONLIT_NIGHT_RADIANCE_FLOOR + (1.0 - MOONLIT_NIGHT_RADIANCE_FLOOR) * daylight
}

/// Time-of-day color temperature as a multiplicative `[r, g, b]` tint for
/// sky, fog, cloud and water palettes:
///
/// * dawn (tick ~0): warm amber,
/// * noon (tick ~6000): neutral `~[1, 1, 1]` daylight,
/// * dusk (tick ~12000): warm copper,
/// * night (tick ~18000): cool silver-blue moonlight,
/// * `rain_strength` blends any of the above toward a desaturated, slightly
///   dimmed overcast grey.
///
/// Pure function of `(world_time_ticks, rain_strength)` — deterministic, no
/// clock, always finite and bounded to `0.0..=1.5` per channel.
pub fn time_of_day_color_temperature(world_time_ticks: u64, rain_strength: f32) -> [f32; 3] {
    let t = (world_time_ticks % TICKS_PER_DAY) as f32;
    let e = (std::f32::consts::TAU * t / TICKS_PER_DAY as f32).sin();

    // Day factor and the low-sun warm band (sunrise and sunset alike).
    let day = sstep(-0.10, 0.10, e);
    let warm_w = 1.0 - sstep(0.0, 0.35, e.abs());
    // Dawn leans amber, dusk leans copper — split by which half of the day.
    let dawn = t < 6000.0 || t >= 21_600.0;
    let warm_rgb = if dawn {
        [1.15, 0.95, 0.80]
    } else {
        [1.16, 0.85, 0.66]
    };
    let night_rgb = [0.70, 0.80, 1.10];

    // Night cool first, then the low-sun warm band on top: at the horizon
    // (e ≈ 0, day ≈ 0.5) the warm rim must dominate the dusk palette.
    let mut temp = lerp3([1.0, 1.0, 1.0], night_rgb, (1.0 - day) * 0.85);
    temp = lerp3(temp, warm_rgb, warm_w * 0.85);

    // Storm overcast: desaturate toward luminance and dim a touch.
    let storm = clean(rain_strength, 0.0).clamp(0.0, 1.0);
    if storm > 0.0 {
        let lum = 0.2126 * temp[0] + 0.7152 * temp[1] + 0.0722 * temp[2];
        temp = lerp3(temp, [lum, lum, lum], storm * 0.6);
        temp = scale3(temp, 1.0 - 0.25 * storm);
    }
    [temp[0].clamp(0.0, 1.5), temp[1].clamp(0.0, 1.5), temp[2].clamp(0.0, 1.5)]
}

/// Beer-Lambert transmittance through `depth_blocks` of `water_tint_rgb`
/// water: `exp(-a_c * d)` per channel using [`WATER_ABSORPTION_RGB`],
/// multiplied by the biome water tint. `depth <= 0` returns the tint
/// unchanged — the surface itself is already water-colored.
pub fn water_column_transmittance(depth_blocks: f32, water_tint_rgb: [f32; 3]) -> [f32; 3] {
    let d = clean(depth_blocks, 0.0).max(0.0);
    let tint = clean_rgb(water_tint_rgb, DEFAULT_WATER_TINT_RGB);
    [
        tint[0] * (-WATER_ABSORPTION_RGB[0] * d).exp(),
        tint[1] * (-WATER_ABSORPTION_RGB[1] * d).exp(),
        tint[2] * (-WATER_ABSORPTION_RGB[2] * d).exp(),
    ]
}

/// Smoothly blend a dry-air atmosphere into its water-column counterpart.
/// `submersion_01` is smoothstepped internally so entering or leaving water
/// glides through the transition instead of snapping flat at the surface.
/// Inputs and output are [`AtmosphereParams::sanitized`].
pub fn blend_water_transition(
    above: &AtmosphereParams,
    underwater: &AtmosphereParams,
    submersion_01: f32,
) -> AtmosphereParams {
    let s = sstep(0.0, 1.0, clean(submersion_01, 0.0));
    let (a, u) = (above.sanitized(), underwater.sanitized());
    AtmosphereParams {
        sky_zenith_rgb: lerp3(a.sky_zenith_rgb, u.sky_zenith_rgb, s),
        sky_horizon_rgb: lerp3(a.sky_horizon_rgb, u.sky_horizon_rgb, s),
        fog_rgb: lerp3(a.fog_rgb, u.fog_rgb, s),
        fog_density: a.fog_density + (u.fog_density - a.fog_density) * s,
        depth_tint_rgb: lerp3(a.depth_tint_rgb, u.depth_tint_rgb, s),
        depth_tint_strength: a.depth_tint_strength
            + (u.depth_tint_strength - a.depth_tint_strength) * s,
        ambient_rgb: lerp3(a.ambient_rgb, u.ambient_rgb, s),
        sun_intensity: a.sun_intensity + (u.sun_intensity - a.sun_intensity) * s,
    }
    .sanitized()
}

/// Phase-1 seamless dimension transfer crossfade: cubic-smoothstep
/// (`t = p*p*(3-2p)` on clamped `progress`) linear blend of every
/// [`AtmosphereParams`] channel — zenith/horizon/fog colors, density,
/// depth tint, ambient and sun — so Overworld ↔ Nether ↔ End ↔ custom
/// mod-dimension transfers glide with zero harsh flash. `progress <= 0`
/// reproduces `from`, `>= 1` reproduces `to`; inputs and output are
/// sanitized like [`blend_water_transition`].
pub fn blend_dimension_crossfade(
    from: &AtmosphereParams,
    to: &AtmosphereParams,
    progress: f32,
) -> AtmosphereParams {
    // Pin the endpoints exactly: `a + (b - a) * t` is not bit-identical
    // to `b` at t = 1, and the landing frame must reproduce the
    // destination palette precisely so the fade finishes flash-free.
    // NaN `progress` fails both comparisons and falls through to the
    // blend, where `clean` folds it to `from` anyway.
    if progress <= 0.0 {
        return from.sanitized();
    }
    if progress >= 1.0 {
        return to.sanitized();
    }
    blend_water_transition(from, to, progress)
}

/// Horizon-melt factor in `0.0..=1.0` for one cloud cell at
/// `distance_blocks` from the viewer: `1.0` inside `fade_start`, smoothstep
/// down to `0.0` at `fade_end` so decks dissolve into the horizon fog
/// instead of clipping at the field edge. A degenerate or non-finite range
/// falls back to a hard cutoff at `fade_start` (still bounded).
pub fn cloud_horizon_fade(distance_blocks: f32, fade_start: f32, fade_end: f32) -> f32 {
    let d = clean(distance_blocks, 0.0).max(0.0);
    let start = clean(fade_start, 0.0).max(0.0);
    let end = clean(fade_end, start);
    if end <= start {
        return if d >= start { 0.0 } else { 1.0 };
    }
    1.0 - sstep(start, end, d)
}

impl AtmosphereParams {
    /// Vacuum/orbit: star-black sky, zero haze, stark sun.
    pub fn vacuum_orbit() -> Self {
        Self {
            sky_zenith_rgb: [0.005, 0.008, 0.02],
            sky_horizon_rgb: [0.01, 0.012, 0.03],
            fog_rgb: [0.01, 0.012, 0.03],
            fog_density: 0.0,
            depth_tint_rgb: [1.0, 1.0, 1.0],
            depth_tint_strength: 0.0,
            ambient_rgb: [0.06, 0.07, 0.10],
            sun_intensity: 1.25,
        }
    }

    /// Underwater: foggy teal with a strong depth tint, derived through the
    /// shared Beer-Lambert pipeline at a typical eye depth so it always
    /// stays harmonized with the noon surface palette.
    pub fn underwater() -> Self {
        Self::default().underwater_from(DEFAULT_WATER_TINT_RGB, 8.0)
    }

    /// Underwater state derived from THIS surface atmosphere: every channel
    /// is the surface value filtered through a `depth_blocks` column of
    /// `water_tint_rgb` water via the same [`WATER_ABSORPTION_RGB`]
    /// Beer-Lambert curve as [`water_column_transmittance`], plus the
    /// in-scattered light of the medium itself. Because surface sky, fog,
    /// ambient and sun all flow through the same optical path, crossing the
    /// water surface can never snap to a mismatched flat color — feed the
    /// result through [`blend_water_transition`] for a gradual entry.
    ///
    /// `depth_blocks` is clamped to `0..=32`; deeper water absorbs harder
    /// (reds die first, blues persist — classic Beer-Lambert).
    pub fn underwater_from(&self, water_tint_rgb: [f32; 3], depth_blocks: f32) -> Self {
        let surface = self.sanitized();
        let d = clean(depth_blocks, 8.0).clamp(0.0, 32.0);
        let tint = clean_rgb(water_tint_rgb, DEFAULT_WATER_TINT_RGB);
        // Transmittance without the tint multiplier (tint enters as the
        // in-scatter medium color instead).
        let t = [
            (-WATER_ABSORPTION_RGB[0] * d).exp(),
            (-WATER_ABSORPTION_RGB[1] * d).exp(),
            (-WATER_ABSORPTION_RGB[2] * d).exp(),
        ];
        let t_mean = (t[0] + t[1] + t[2]) / 3.0;
        // transmitted sky light + medium in-scatter per channel.
        let veil = |src: [f32; 3], scatter: f32| {
            [
                src[0] * t[0] * 0.6 + tint[0] * (1.0 - t[0]) * scatter,
                src[1] * t[1] * 0.6 + tint[1] * (1.0 - t[1]) * scatter,
                src[2] * t[2] * 0.6 + tint[2] * (1.0 - t[2]) * scatter,
            ]
        };
        Self {
            sky_zenith_rgb: veil(surface.sky_zenith_rgb, 0.65),
            sky_horizon_rgb: veil(surface.sky_horizon_rgb, 0.85),
            fog_rgb: veil(surface.sky_horizon_rgb, 1.0),
            // Water is ~10x denser than air haze; never thinner than a mist.
            fog_density: (0.008 + 0.03 * (1.0 - t_mean))
                .max(surface.fog_density * 0.5)
                .clamp(0.0, 4.0),
            // The medium's tint multiplied into shaded color: brighten the
            // tint so the modulated albedo reads watery, not black.
            depth_tint_rgb: clamp_rgb(scale3(tint, 1.6)),
            depth_tint_strength: (0.45 + 0.4 * (1.0 - t_mean)).clamp(0.0, 1.0),
            ambient_rgb: scale3(lerp3(tint, surface.ambient_rgb, t_mean), 0.9),
            sun_intensity: (surface.sun_intensity * (0.4 + 0.35 * t_mean)).clamp(0.0, 16.0),
        }
        .sanitized()
    }

    /// Time-of-day tinted copy: multiplies sky, fog and ambient channels by
    /// [`time_of_day_color_temperature`] *and* by the scalar
    /// [`moonlit_radiance_gain`], so the whole palette shares one warm/cool
    /// rhythm **and** one radiance rhythm; `sun_intensity` tracks the tint
    /// luminance (storms dim the sun) *and* the sun's own elevation, so the
    /// directional term the composed passes read dies at night and never
    /// paints fake sunlight onto a surface whose normal happens to face the set
    /// sun. Depth fields are untouched — water tints stay physical.
    ///
    /// The radiance term is the fix for the washed-out night: a hue-only
    /// multiply left midnight at ~`0.83` of the noon magnitude, roughly 14x
    /// brighter than the `0.0` vanilla's daylight weight hands the sky colour.
    /// Because it is one scalar for all three channels, dusk keeps its warm
    /// red-over-blue rim.
    pub fn with_time_of_day(&self, world_time_ticks: u64, rain_strength: f32) -> Self {
        let temp = time_of_day_color_temperature(world_time_ticks, rain_strength);
        let p = self.sanitized();
        let lum = 0.2126 * temp[0] + 0.7152 * temp[1] + 0.0722 * temp[2];
        // Share the shadow module's twilight window (`-0.12..=0.12` on the
        // sun's elevation) so the rich sun and the rich shadow map fade
        // together instead of one outliving the other across the horizon.
        let daylight = sstep(-0.12, 0.12, sun_elevation(world_time_ticks));
        let radiance = moonlit_radiance_gain(world_time_ticks);
        Self {
            sky_zenith_rgb: clamp_rgb([
                p.sky_zenith_rgb[0] * temp[0] * radiance,
                p.sky_zenith_rgb[1] * temp[1] * radiance,
                p.sky_zenith_rgb[2] * temp[2] * radiance,
            ]),
            sky_horizon_rgb: clamp_rgb([
                p.sky_horizon_rgb[0] * temp[0] * radiance,
                p.sky_horizon_rgb[1] * temp[1] * radiance,
                p.sky_horizon_rgb[2] * temp[2] * radiance,
            ]),
            fog_rgb: clamp_rgb([
                p.fog_rgb[0] * temp[0] * radiance,
                p.fog_rgb[1] * temp[1] * radiance,
                p.fog_rgb[2] * temp[2] * radiance,
            ]),
            fog_density: p.fog_density,
            depth_tint_rgb: p.depth_tint_rgb,
            depth_tint_strength: p.depth_tint_strength,
            ambient_rgb: clamp_rgb([
                p.ambient_rgb[0] * temp[0] * radiance,
                p.ambient_rgb[1] * temp[1] * radiance,
                p.ambient_rgb[2] * temp[2] * radiance,
            ]),
            sun_intensity: (p.sun_intensity * lum * daylight).clamp(0.0, 16.0),
        }
    }

    /// The sky-light gate: the copy this tuple hands a shaded surface that only
    /// sees `sky_light` (a vanilla `0..=15` nibble).
    ///
    /// The shadow module already owns the physical fact
    /// ([`megu_client_mesh::builtin_shadow_wgsl::compute_direct_light_gate`] is
    /// the light map's `l / (4 - 3l)` ramp and
    /// [`megu_client_mesh::builtin_shadow_wgsl::compute_sky_light_factor`] is its
    /// `l^1.8` ambient twin), but the rich atmosphere channel carried no such
    /// gate — a sealed cave at noon therefore still received full
    /// `sun_intensity` and full sky ambient from this tuple and lit its own
    /// underside. Delegating here means the atmosphere cannot disagree with the
    /// shader about how much sky a cell sees:
    ///
    /// * `sky_light <= 0` (sealed cave, solid overhang) kills `sun_intensity`
    ///   and `ambient_rgb` to exactly zero,
    /// * `sky_light == 15` (open sky) reproduces the sanitized input,
    /// * values in between follow the vanilla ramp, so a roofed cell leaks
    ///   exactly what a vanilla light-map texel leaks.
    ///
    /// Sky and fog colour are deliberately untouched: a cave mouth still sees
    /// the same sky the open ground does.
    pub fn apply_sky_light(&self, sky_light: f32) -> Self {
        use megu_client_mesh::builtin_shadow_wgsl::{
            compute_direct_light_gate, compute_sky_light_factor,
        };

        let p = self.sanitized();
        let direct = compute_direct_light_gate(sky_light);
        let ambient = compute_sky_light_factor(sky_light);
        Self {
            sun_intensity: (p.sun_intensity * direct).clamp(0.0, 16.0),
            ambient_rgb: clamp_rgb(scale3(p.ambient_rgb, ambient)),
            ..p
        }
    }

    /// Pre-rain sky mood from a [`CloudSkyConditions`]: as
    /// `underside_darkness` rises the zenith, horizon and fog ease toward
    /// a moist cool slate-grey — the sky you actually see under a
    /// gathering storm deck — fog thickens gently with the humidity, and
    /// the sun dims. The blend saturates at 55% so the biome's own
    /// palette always reads through: moody, never a harsh black skybox.
    /// `silver_lining_strength` keeps a bright silver rim on the horizon
    /// where the sun still peeks between broken decks.
    ///
    /// Zero darkness and zero lining return the sanitized input
    /// unchanged; output channels stay finite and, for `0..=1` inputs,
    /// inside `0..=1`.
    pub fn apply_weather_cloud_mood(&self, conditions: &CloudSkyConditions) -> Self {
        let p = self.sanitized();
        let dark = clean(conditions.underside_darkness, 0.0).clamp(0.0, 1.0);
        let silver = clean(conditions.silver_lining_strength, 0.0).clamp(0.0, 1.0);
        let coverage = clean(conditions.broken_cloud_coverage, 0.0).clamp(0.0, 1.0);
        if dark <= 0.0 && silver <= 0.0 {
            return p;
        }
        // Cool wet-slate targets for a storm-covered sky.
        const STORM_ZENITH: [f32; 3] = [0.22, 0.26, 0.34];
        const STORM_HORIZON: [f32; 3] = [0.46, 0.51, 0.60];
        const STORM_AMBIENT: [f32; 3] = [0.30, 0.33, 0.40];
        // Silver-lining rim: bright cool highlight where the sun leaks
        // between broken decks, fading as the deck closes overhead.
        const SILVER_RIM: [f32; 3] = [0.93, 0.95, 1.00];

        let w = 0.55 * dark;
        let mut sky_horizon = lerp3(p.sky_horizon_rgb, STORM_HORIZON, w);
        let mut fog_rgb = lerp3(p.fog_rgb, STORM_HORIZON, w);
        let rim = 0.22 * silver * (1.0 - 0.6 * dark);
        if rim > 0.0 {
            sky_horizon = lerp3(sky_horizon, SILVER_RIM, rim);
            fog_rgb = lerp3(fog_rgb, SILVER_RIM, rim * 0.8);
        }
        Self {
            sky_zenith_rgb: lerp3(p.sky_zenith_rgb, STORM_ZENITH, w),
            sky_horizon_rgb: sky_horizon,
            fog_rgb,
            // Moist air hazes up; a wide broken deck adds a little extra
            // even where the undersides are still bright.
            fog_density: (p.fog_density * (1.0 + 0.7 * dark + 0.25 * coverage))
                .clamp(0.0, 4.0),
            depth_tint_rgb: p.depth_tint_rgb,
            depth_tint_strength: p.depth_tint_strength,
            ambient_rgb: lerp3(p.ambient_rgb, STORM_AMBIENT, w * 0.8),
            sun_intensity: (p.sun_intensity * (1.0 - 0.45 * dark) * (1.0 + 0.06 * silver))
                .clamp(0.0, 16.0),
        }
        .sanitized()
    }

    /// The atmosphere a [`DimensionAdaptationPolicy`] implies: vacuum
    /// bodies (orbit / no oxygen / no air transmission) get the stark
    /// orbital look, breathable dimensions get the overworld tinted by the
    /// policy's `sky_tint_rgb`.
    pub fn for_policy(policy: &DimensionAdaptationPolicy) -> Self {
        if policy.is_orbit || !policy.has_oxygen || policy.acoustic_air_transmission < 0.05 {
            let mut params = Self::vacuum_orbit();
            let tint = policy.sky_tint_rgb;
            params.sky_zenith_rgb = scale3(
                params.sky_zenith_rgb,
                0.5 + tint[0].max(tint[1]).max(tint[2]),
            );
            params.sky_horizon_rgb = scale3(
                params.sky_horizon_rgb,
                0.5 + tint[0].max(tint[1]).max(tint[2]),
            );
            params.fog_rgb = params.sky_horizon_rgb;
            params.ambient_rgb = [
                params.ambient_rgb[0] * (0.5 + tint[0]),
                params.ambient_rgb[1] * (0.5 + tint[1]),
                params.ambient_rgb[2] * (0.5 + tint[2]),
            ];
            params
        } else {
            let mut params = Self::default();
            let tint = policy.sky_tint_rgb;
            params.sky_zenith_rgb = [
                (params.sky_zenith_rgb[0] * tint[0]).clamp(0.0, 1.0),
                (params.sky_zenith_rgb[1] * tint[1]).clamp(0.0, 1.0),
                (params.sky_zenith_rgb[2] * tint[2]).clamp(0.0, 1.0),
            ];
            params.sky_horizon_rgb = [
                (params.sky_horizon_rgb[0] * tint[0]).clamp(0.0, 1.0),
                (params.sky_horizon_rgb[1] * tint[1]).clamp(0.0, 1.0),
                (params.sky_horizon_rgb[2] * tint[2]).clamp(0.0, 1.0),
            ];
            params.fog_rgb = params.sky_horizon_rgb;
            // Thinner atmospheres see farther; never thinner than vacuum 0.
            params.fog_density *= policy.acoustic_air_transmission.clamp(0.0, 1.0);
            params
        }
    }

    /// Sanitized copy: non-finite fields read as the neutral value and rgb
    /// channels are bounded to `0.0..=4.0`, so a corrupt biome record cannot
    /// paint NaN or absurd light values into a frame uniform.
    pub fn sanitized(&self) -> Self {
        let neutral = Self::default();
        Self {
            sky_zenith_rgb: clamp_rgb(clean_rgb(self.sky_zenith_rgb, neutral.sky_zenith_rgb)),
            sky_horizon_rgb: clamp_rgb(clean_rgb(self.sky_horizon_rgb, neutral.sky_horizon_rgb)),
            fog_rgb: clamp_rgb(clean_rgb(self.fog_rgb, neutral.fog_rgb)),
            fog_density: clean(self.fog_density, neutral.fog_density).clamp(0.0, 4.0),
            depth_tint_rgb: clamp_rgb(clean_rgb(self.depth_tint_rgb, neutral.depth_tint_rgb)),
            depth_tint_strength: clean(self.depth_tint_strength, 0.0).clamp(0.0, 1.0),
            ambient_rgb: clamp_rgb(clean_rgb(self.ambient_rgb, neutral.ambient_rgb)),
            sun_intensity: clean(self.sun_intensity, 1.0).clamp(0.0, 16.0),
        }
    }
}

/// Exponential time-blend between atmosphere states (biome borders,
/// Overworld -> orbit ascents, submersion). `advance(dt_sec)` moves
/// `current` a fraction `1 - exp(-dt/tau)` of the way to `target` — smooth,
/// monotonic, and guaranteed NaN-free.
#[derive(Clone, Debug)]
pub struct BiomeAtmosphereBlender {
    current: AtmosphereParams,
    target: AtmosphereParams,
    /// Time constant in seconds (`DEFAULT_TAU_SECS` unless overridden).
    pub tau_secs: f32,
}

impl BiomeAtmosphereBlender {
    /// Default blend time constant: ~1.2 s feels smooth without lagging
    /// behind sprint-speed biome crossings.
    pub const DEFAULT_TAU_SECS: f32 = 1.2;

    /// Blender already showing `initial` (no transition in flight).
    pub fn new(initial: AtmosphereParams) -> Self {
        let initial = initial.sanitized();
        Self {
            current: initial,
            target: initial,
            tau_secs: Self::DEFAULT_TAU_SECS,
        }
    }

    /// Point the blend at a new biome/dimension atmosphere.
    pub fn set_target(&mut self, target: AtmosphereParams) {
        self.target = target.sanitized();
    }

    /// The blend destination.
    pub fn target(&self) -> AtmosphereParams {
        self.target
    }

    /// The sanitized atmosphere for this frame (post-`advance`).
    pub fn current(&self) -> AtmosphereParams {
        self.current
    }

    /// `true` when `current` is within `eps` of `target` on every channel.
    /// The channel lists live on the stack — no heap allocation.
    pub fn is_settled(&self, eps: f32) -> bool {
        fn channels(p: &AtmosphereParams) -> [f32; 18] {
            [
                p.sky_zenith_rgb[0],
                p.sky_zenith_rgb[1],
                p.sky_zenith_rgb[2],
                p.sky_horizon_rgb[0],
                p.sky_horizon_rgb[1],
                p.sky_horizon_rgb[2],
                p.fog_rgb[0],
                p.fog_rgb[1],
                p.fog_rgb[2],
                p.fog_density,
                p.depth_tint_rgb[0],
                p.depth_tint_rgb[1],
                p.depth_tint_rgb[2],
                p.depth_tint_strength,
                p.ambient_rgb[0],
                p.ambient_rgb[1],
                p.ambient_rgb[2],
                p.sun_intensity,
            ]
        }
        let current = channels(&self.current);
        let target = channels(&self.target);
        current
            .iter()
            .zip(target.iter())
            .all(|(a, b)| (a - b).abs() <= eps)
    }

    /// Jump straight to `target` (dimension load, respawn).
    pub fn snap_to_target(&mut self) {
        self.current = self.target;
    }

    /// Advance the blend by `dt_sec` frame seconds and return the new
    /// current state. `dt_sec <= 0` or non-finite leaves `current` untouched.
    pub fn advance(&mut self, dt_sec: f32) -> AtmosphereParams {
        let tau = if self.tau_secs.is_finite() && self.tau_secs > 0.0 {
            self.tau_secs
        } else {
            Self::DEFAULT_TAU_SECS
        };
        let t = if dt_sec.is_finite() && dt_sec > 0.0 {
            1.0 - (-dt_sec / tau).exp()
        } else {
            0.0
        };
        if t <= 0.0 {
            return self.current;
        }
        let (c, d) = (self.current, self.target);
        self.current = AtmosphereParams {
            sky_zenith_rgb: lerp3(c.sky_zenith_rgb, d.sky_zenith_rgb, t),
            sky_horizon_rgb: lerp3(c.sky_horizon_rgb, d.sky_horizon_rgb, t),
            fog_rgb: lerp3(c.fog_rgb, d.fog_rgb, t),
            fog_density: c.fog_density + (d.fog_density - c.fog_density) * t,
            depth_tint_rgb: lerp3(c.depth_tint_rgb, d.depth_tint_rgb, t),
            depth_tint_strength: c.depth_tint_strength
                + (d.depth_tint_strength - c.depth_tint_strength) * t,
            ambient_rgb: lerp3(c.ambient_rgb, d.ambient_rgb, t),
            sun_intensity: c.sun_intensity + (d.sun_intensity - c.sun_intensity) * t,
        }
        .sanitized();
        self.current
    }
}

// ---------------------------------------------------------------------------
// Chunk fade-in tracker
// ---------------------------------------------------------------------------

/// Tracks when each `(cx, cz)` chunk column first appeared and produces a
/// smooth `0.0 -> 1.0` alpha ramp so newly arrived chunks dissolve in
/// instead of popping. Ages advance only through `tick(dt_sec)` — no wall
/// clock is ever read.
#[derive(Clone, Debug)]
pub struct ChunkFadeTracker {
    ages: BTreeMap<(i32, i32), f32>,
    /// Seconds a chunk takes to fully fade in (`DEFAULT_FADE_SECONDS`).
    pub fade_seconds: f32,
}

impl Default for ChunkFadeTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl ChunkFadeTracker {
    /// Vanilla-feel dissolve: a quarter second per newly arrived chunk.
    pub const DEFAULT_FADE_SECONDS: f32 = 0.25;
    /// Hard bound on simultaneously tracked chunk columns. Generous enough
    /// for the largest sane view distance (~64 chunk radius); chunks noted
    /// while the tracker is saturated simply render fully opaque.
    const MAX_TRACKED_CHUNKS: usize = 8192;

    /// Empty tracker with the default fade duration.
    pub fn new() -> Self {
        Self {
            ages: BTreeMap::new(),
            fade_seconds: Self::DEFAULT_FADE_SECONDS,
        }
    }

    /// Register a chunk as just-arrived. Returns `true` when the key was
    /// newly tracked; re-noting an already-fading chunk keeps its progress
    /// (streaming systems re-announce visible chunks every frame).
    ///
    /// The map is bounded: at [`Self::MAX_TRACKED_CHUNKS`] finished fades
    /// are evicted first (they are observationally identical to untracked
    /// chunks), and a still-saturated tracker refuses the note so memory
    /// can never grow without bound across teleports or missed unloads.
    pub fn note_chunk(&mut self, cx: i32, cz: i32) -> bool {
        if self.ages.contains_key(&(cx, cz)) {
            return false;
        }
        if self.ages.len() >= Self::MAX_TRACKED_CHUNKS {
            self.evict_finished();
            if self.ages.len() >= Self::MAX_TRACKED_CHUNKS {
                return false;
            }
        }
        self.ages.insert((cx, cz), 0.0);
        true
    }

    /// The fade duration `fade_alpha`/`is_fading` currently resolve to.
    fn resolved_fade_seconds(&self) -> f32 {
        if self.fade_seconds.is_finite() && self.fade_seconds > 0.0 {
            self.fade_seconds
        } else {
            Self::DEFAULT_FADE_SECONDS
        }
    }

    /// Drop entries whose fade already completed. A finished entry reports
    /// `fade_alpha == 1.0` and `is_fading == false` — exactly like an
    /// untracked chunk — so eviction cannot change rendered output, only
    /// `len()`.
    fn evict_finished(&mut self) {
        let duration = self.resolved_fade_seconds();
        self.ages.retain(|_, age| *age < duration);
    }

    /// Stop tracking a chunk (unload). Returns `true` when it was tracked.
    pub fn forget(&mut self, cx: i32, cz: i32) -> bool {
        self.ages.remove(&(cx, cz)).is_some()
    }

    /// Advance all tracked ages by `dt_sec` frame seconds.
    pub fn tick(&mut self, dt_sec: f32) {
        if !dt_sec.is_finite() || dt_sec <= 0.0 {
            return;
        }
        for age in self.ages.values_mut() {
            *age += dt_sec;
        }
    }

    /// `0.0 -> 1.0` fade for a chunk column. Untracked chunks report `1.0`
    /// so anything that bypasses `note_chunk` stays fully opaque.
    pub fn fade_alpha(&self, cx: i32, cz: i32) -> f32 {
        let duration = self.resolved_fade_seconds();
        match self.ages.get(&(cx, cz)) {
            Some(age) => (age / duration).clamp(0.0, 1.0),
            None => 1.0,
        }
    }

    /// `true` while a chunk is still fading in.
    pub fn is_fading(&self, cx: i32, cz: i32) -> bool {
        self.ages.contains_key(&(cx, cz)) && self.fade_alpha(cx, cz) < 1.0
    }

    /// `true` when any tracked chunk's fade is still animating — the
    /// opaque-terrain RenderBundle path consults this because fade values
    /// bake into the recorded draw uniforms.
    pub fn any_fading(&self) -> bool {
        let duration = self.resolved_fade_seconds();
        self.ages.values().any(|age| *age < duration)
    }

    /// Drop every chunk not accepted by `keep` (world unloads, view-radius
    /// shrink). `keep` receives `(cx, cz)`.
    pub fn retain<F: FnMut((i32, i32)) -> bool>(&mut self, mut keep: F) {
        self.ages.retain(|key, _| keep(*key));
    }

    /// Tracked chunk count.
    pub fn len(&self) -> usize {
        self.ages.len()
    }

    /// `true` when nothing is tracked.
    pub fn is_empty(&self) -> bool {
        self.ages.is_empty()
    }
}

// ---------------------------------------------------------------------------
// Layered voxel clouds -> TerrainVertex geometry
// ---------------------------------------------------------------------------

/// Global alpha a cloud entry should carry into the translucent lit pass.
pub const CLOUD_RENDER_ALPHA: f32 = 0.8;

/// Vanilla `ClientLevel.getCloudColor(float)`: the colour every cloud vertex is
/// multiplied by, before `LevelRenderer.buildClouds` applies its own per-face
/// shade.
///
/// Bytecode (`fzf.h(F)`, pinned 1.21.1 client jar, offsets 0-285), where
/// `f3 = clamp(cos(timeOfDay · τ) · 2 + 0.5, 0, 1)` is
/// [`megu_kernel::vanilla_day_brightness`]:
///
/// 1. `r = g = b = 1`.
/// 2. rain (`getRainLevel`): `l = luma(rgb) · 0.6`, `k = 1 - rain · 0.95`,
///    `rgb = rgb · k + l · (1 - k)`.
/// 3. `r *= f3 · 0.9 + 0.1`, `g *= f3 · 0.9 + 0.1`, `b *= f3 · 0.85 + 0.15`.
/// 4. thunder (`getThunderLevel`): `l = luma(rgb) · 0.2`, `k = 1 - thunder · 0.95`,
///    `rgb = rgb · k + l · (1 - k)`.
///
/// `world_time_ticks` is the level clock; the angle is
/// `DimensionType.timeOfDay` ([`megu_kernel::vanilla_time_of_day`]), not the
/// linear tick phase — the two differ by up to 12.4° of solar elevation, which
/// is what left the deck full-bright through dawn while vanilla had already
/// dimmed it. Extractor debt: these are the formula's own constants, so they
/// belong in `assets/vanilla_graphics_facts_1211.json`'s `getCloudColor` block
/// once `tools/vanilla_graphics_facts.py` emits the `fzf` sky section.
pub fn vanilla_cloud_color(world_time_ticks: u64, rain_level: f32, thunder_level: f32) -> [f32; 3] {
    let time_of_day = megu_kernel::vanilla_time_of_day(world_time_ticks as i64);
    let brightness = megu_kernel::vanilla_day_brightness(time_of_day);
    let mut rgb = [1.0f32; 3];
    let rain = clean(rain_level, 0.0).clamp(0.0, 1.0);
    if rain > 0.0 {
        let grey = cloud_luma(rgb) * 0.6;
        let keep = 1.0 - rain * 0.95;
        for channel in &mut rgb {
            *channel = *channel * keep + grey * (1.0 - keep);
        }
    }
    rgb[0] *= brightness * 0.9 + 0.1;
    rgb[1] *= brightness * 0.9 + 0.1;
    rgb[2] *= brightness * 0.85 + 0.15;
    let thunder = clean(thunder_level, 0.0).clamp(0.0, 1.0);
    if thunder > 0.0 {
        let grey = cloud_luma(rgb) * 0.2;
        let keep = 1.0 - thunder * 0.95;
        for channel in &mut rgb {
            *channel = *channel * keep + grey * (1.0 - keep);
        }
    }
    rgb
}

/// `0.3f·r + 0.59f·g + 0.11f·b`, the luminance weight both blends in
/// [`vanilla_cloud_color`] use.
fn cloud_luma(rgb: [f32; 3]) -> f32 {
    rgb[0] * 0.3 + rgb[1] * 0.59 + rgb[2] * 0.11
}

const CLOUD_FACE_BITS: [u8; 6] = [
    FACE_POS_X, FACE_NEG_X, FACE_POS_Y, FACE_NEG_Y, FACE_POS_Z, FACE_NEG_Z,
];

/// Sanitize one cloud-lighting channel: `CloudLighting` fields are public,
/// so a hand-built value could carry NaN or negative light into vertex
/// albedo. Non-finite reads as `0.0`, negatives clamp to `0.0`.
fn cloud_channel(v: f32) -> f32 {
    if v.is_finite() {
        v.max(0.0)
    } else {
        0.0
    }
}

/// One axis-aligned merged cloud quad in world space: a maximal
/// rectangle of coplanar same-orientation exposed cell faces (or a
/// single cell face for grid-unaligned cells).
#[derive(Clone, Copy, Debug, PartialEq)]
struct CloudRect {
    /// Face index in `box_face_corners`/`CLOUD_FACE_BITS` order
    /// (`0..6`: `+X`, `-X`, `+Y`, `-Y`, `+Z`, `-Z`).
    face: usize,
    /// Stratum index carried through for the puffy-cap albedo boost.
    layer: u8,
    /// Cell pitch used for world-proportional UVs.
    size: [f32; 3],
    /// Quad span.
    min: [f32; 3],
    /// Quad span.
    max: [f32; 3],
    /// `true` = unit `0..1` UVs per corner (loose fallback); `false` =
    /// world-space UVs proportional to the merged extent.
    unit_uv: bool,
}

/// One merge group: cells sharing `layer`, `min[1]` and `size` have the
/// same voxel pitch and y-range, which is what face merging requires.
#[derive(Default)]
struct CloudGridGroup {
    /// Shared fractional grid offset (the uniform scroll drift):
    /// `min[0]/size[0] - frac_x` and `min[2]/size[2] - frac_z` are exact
    /// integers for every cell in the group.
    frac_x: f32,
    frac_z: f32,
    /// Grid cells `(gx, gz)` -> exposed face bits.
    cells: BTreeMap<(i64, i64), u8>,
    /// Cell pitch on each axis.
    size: [f32; 3],
    /// Shared cell y-range `[y0, y1]`.
    y0: f32,
    y1: f32,
    /// World x/z of grid line 0.
    base_x: f32,
    base_z: f32,
}

/// `true` when `bit` is set in `mask` — the exposed-face test for one
/// cell in one direction family.
fn mask_has(mask: u8, bit: u8) -> bool {
    mask & bit != 0
}

/// `min[0]/size[0]` and `min[2]/size[2]` for one cell — the raw grid
/// ratios (uniformly offset by the baked scroll, so the group stores
/// the shared fraction once rather than re-deriving it).
fn cell_grid_ratio(cell: &VoxelCloudCell) -> (f32, f32) {
    (cell.min[0] / cell.size[0], cell.min[2] / cell.size[2])
}

/// `group_cloud_cells` result: merge groups keyed by
/// `(layer, min[1], size)` plus the grid-unaligned cells that take the
/// one-quad-per-face fallback.
struct CloudGrouping<'c> {
    groups: BTreeMap<(u8, u32, u32, u32, u32), CloudGridGroup>,
    loose: Vec<&'c VoxelCloudCell>,
}

/// Group cells by `(layer, min[1], size)` — the only cells that can
/// share merged faces — then collect exposed faces into direction
/// masks keyed by exact integer grid coordinates. Cells whose grid
/// ratio disagrees with the group's shared fraction (a hand-built or
/// degenerate field) fall out to `loose` and emit one quad per face.
fn group_cloud_cells(cells: &[VoxelCloudCell]) -> CloudGrouping<'_> {
    let mut grouping = CloudGrouping {
        groups: BTreeMap::new(),
        loose: Vec::new(),
    };
    let loose = &mut grouping.loose;
    for cell in cells {
        let max = [
            cell.min[0] + cell.size[0],
            cell.min[1] + cell.size[1],
            cell.min[2] + cell.size[2],
        ];
        if !cell.min.iter().chain(max.iter()).all(|v| v.is_finite())
            || !cell.size.iter().all(|s| s.is_finite() && *s > 0.0)
        {
            continue;
        }
        let (gx_ratio, gz_ratio) = cell_grid_ratio(cell);
        let key = (
            cell.layer,
            cell.min[1].to_bits(),
            cell.size[0].to_bits(),
            cell.size[1].to_bits(),
            cell.size[2].to_bits(),
        );
        // `ratio - floor(ratio)` normalizes the grid fraction to
        // `[0, 1)` — `fract()` would disagree across x/z = 0 (a cell at
        // ratio -3.7 vs +2.3 shares the same 0.3 offset).
        let group = grouping.groups.entry(key).or_insert_with(|| CloudGridGroup {
            frac_x: gx_ratio - gx_ratio.floor(),
            frac_z: gz_ratio - gz_ratio.floor(),
            size: cell.size,
            y0: cell.min[1],
            y1: cell.min[1] + cell.size[1],
            ..CloudGridGroup::default()
        });
        let gx_f = gx_ratio - group.frac_x;
        let gz_f = gz_ratio - group.frac_z;
        let gx = gx_f.round() as i64;
        let gz = gz_f.round() as i64;
        if (gx_f - gx as f32).abs() > 1.0e-3 || (gz_f - gz as f32).abs() > 1.0e-3 {
            loose.push(cell);
            continue;
        }
        if group.cells.is_empty() {
            group.base_x = cell.min[0] - gx as f32 * cell.size[0];
            group.base_z = cell.min[2] - gz as f32 * cell.size[2];
        }
        group.cells.insert((gx, gz), cell.exposed_faces);
    }
    grouping
}

/// Classic 2D greedy meshing over a cell mask: repeatedly takes the
/// lowest unmerged cell, extends width along `x`, then depth along `z`
/// while every `x` in the width is present, and emits the maximal
/// `(x0, z0) -> (x1, z1)` rectangle. Deterministic because `BTreeSet`
/// iterates in sorted order.
fn greedy_rects(
    mask: &mut BTreeSet<(i64, i64)>,
    mut emit: impl FnMut(i64, i64, i64, i64),
) {
    while let Some(&(x0, z0)) = mask.iter().next() {
        let mut w: i64 = 1;
        while mask.contains(&(x0 + w, z0)) {
            w += 1;
        }
        let mut d: i64 = 1;
        'grow: loop {
            for dx in 0..w {
                if !mask.contains(&(x0 + dx, z0 + d)) {
                    break 'grow;
                }
            }
            d += 1;
        }
        for dz in 0..d {
            for dx in 0..w {
                mask.remove(&(x0 + dx, z0 + dz));
            }
        }
        emit(x0, z0, x0 + w, z0 + d);
    }
}

/// Maximal runs of consecutive values in a sorted set: `(4,5,6,9)` ->
/// `[(4,7),(9,10)]` — the 1D side-face strip merger.
fn runs(set: &BTreeSet<i64>, mut emit: impl FnMut(i64, i64)) {
    let mut run: Option<(i64, i64)> = None;
    for &v in set {
        match run {
            Some((start, end)) if v == end => run = Some((start, end + 1)),
            _ => {
                if let Some((start, end)) = run.take() {
                    emit(start, end);
                }
                run = Some((v, v + 1));
            }
        }
    }
    if let Some((start, end)) = run {
        emit(start, end);
    }
}

/// Merge every exposed face of `cells` into maximal coplanar
/// rectangles — the 2D greedy cloud mesher. Top/bottom faces merge
/// across `(gx, gz)` rectangles inside each `(layer, min[1], size)`
/// group; side faces merge into horizontal strips along the tangent
/// axis. Grid-unaligned cells keep the one-quad-per-face fallback, so
/// the union of output quads always covers the exact same voxel
/// silhouette.
fn merged_cloud_quads(cells: &[VoxelCloudCell]) -> Vec<CloudRect> {
    let CloudGrouping { groups, loose } = group_cloud_cells(cells);
    let mut quads = Vec::new();
    for (key, group) in groups {
        let layer = key.0;
        let [s0, _s1, s2] = group.size;
        let x_at = |gx: i64| group.base_x + gx as f32 * s0;
        let z_at = |gz: i64| group.base_z + gz as f32 * s2;
        let mut emit = |face: usize, min: [f32; 3], max: [f32; 3]| {
            quads.push(CloudRect {
                face,
                layer,
                size: group.size,
                min,
                max,
                unit_uv: false,
            });
        };
        // +Y tops and -Y bottoms: 2D greedy rectangles.
        for (face, bit, y) in [(2usize, FACE_POS_Y, group.y1), (3, FACE_NEG_Y, group.y0)] {
            let mut mask: BTreeSet<(i64, i64)> = group
                .cells
                .iter()
                .filter(|(_, m)| mask_has(**m, bit))
                .map(|(&g, _)| g)
                .collect();
            greedy_rects(&mut mask, |gx0, gz0, gx1, gz1| {
                emit(face, [x_at(gx0), y, z_at(gz0)], [x_at(gx1), y, z_at(gz1)]);
            });
        }
        // +X/-X sides: per-x-column runs along z.
        for (face, bit, x_off) in [(0usize, FACE_POS_X, 1i64), (1, FACE_NEG_X, 0)] {
            let mut columns: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
            for (&(gx, gz), m) in &group.cells {
                if mask_has(*m, bit) {
                    columns.entry(gx).or_default().insert(gz);
                }
            }
            for (gx, zs) in columns {
                let x = x_at(gx + x_off);
                runs(&zs, |z0, z1| {
                    emit(face, [x, group.y0, z_at(z0)], [x, group.y1, z_at(z1)]);
                });
            }
        }
        // +Z/-Z sides: per-z-row runs along x.
        for (face, bit, z_off) in [(4usize, FACE_POS_Z, 1i64), (5, FACE_NEG_Z, 0)] {
            let mut rows: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
            for (&(gx, gz), m) in &group.cells {
                if mask_has(*m, bit) {
                    rows.entry(gz).or_default().insert(gx);
                }
            }
            for (gz, xs) in rows {
                let z = z_at(gz + z_off);
                runs(&xs, |x0, x1| {
                    emit(face, [x_at(x0), group.y0, z], [x_at(x1), group.y1, z]);
                });
            }
        }
    }
    // Loose cells keep the unmerged one-quad-per-face fallback.
    for cell in loose {
        for (face, &bit) in CLOUD_FACE_BITS.iter().enumerate() {
            if mask_has(cell.exposed_faces, bit) {
                quads.push(CloudRect {
                    face,
                    layer: cell.layer,
                    size: cell.size,
                    min: cell.min,
                    max: [
                        cell.min[0] + cell.size[0],
                        cell.min[1] + cell.size[1],
                        cell.min[2] + cell.size[2],
                    ],
                    unit_uv: true,
                });
            }
        }
    }
    quads
}

/// World-space UV for a merged cloud quad: proportional to the rect's
/// block extent on the face's tangent plane so shader effects stay
/// continuous across merged quads without stretching.
fn cloud_face_uv(face: usize, position: [f32; 3], size: [f32; 3]) -> [f32; 2] {
    match face {
        2 | 3 => [position[0] / size[0], position[2] / size[2]],
        0 | 1 => [position[2] / size[2], position[1] / size[1]],
        _ => [position[0] / size[0], position[1] / size[1]],
    }
}

/// Emit greedily merged [`CloudRect`]s into `vertices`/`indices` using
/// `lighting` face tints, a puffy-cap layer brightening scaled by
/// `extra_boost` (styled-path silver lining; clamped `0..=1.25`), and a
/// caller-selected `packed_albedo` material-flags byte (e.g.
/// `MAT_FLAG_CLOUD` for the hybrid optics path, `0` for vanilla).
fn emit_cloud_quads(
    quads: &[CloudRect],
    lighting: &CloudLighting,
    extra_boost: f32,
    material_flags: u8,
    vertices: &mut Vec<TerrainVertex>,
    indices: &mut Vec<u32>,
) {
    let extra_boost = extra_boost.clamp(0.0, 1.25);
    for quad in quads {
        let cap_boost = (1.0 + 0.04 * f32::from(quad.layer)) * extra_boost;
        let rgb = match quad.face {
            2 => lighting.top_rgb,
            3 => lighting.bottom_rgb,
            _ => lighting.side_rgb,
        };
        let albedo = [
            (cloud_channel(rgb[0]) * cap_boost).min(1.0),
            (cloud_channel(rgb[1]) * cap_boost).min(1.0),
            (cloud_channel(rgb[2]) * cap_boost).min(1.0),
        ];
        let faces = box_face_corners(quad.min, quad.max);
        let (normal, corners) = &faces[quad.face];
        let base = vertices.len() as u32;
        for (corner, &position) in corners.iter().enumerate() {
            let uv = if quad.unit_uv {
                [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]][corner]
            } else {
                cloud_face_uv(quad.face, position, quad.size)
            };
            let mut vertex =
                TerrainVertex::new(position, *normal, albedo, uv, u32::MAX);
            vertex.set_material_flags(material_flags);
            vertices.push(vertex);
        }
        indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
}

/// Convert [`generate_layered_voxel_clouds`] cells into lit geometry
/// with a caller-selected `packed_albedo` material-flags byte (e.g.
/// `MAT_FLAG_CLOUD` for the hybrid optics path, `0` for vanilla). Same
/// greedy-merged output as [`voxel_clouds_to_geometry`].
///
/// [`generate_layered_voxel_clouds`]: megu_client_mesh::vanilla_plus_nature::generate_layered_voxel_clouds
pub fn voxel_clouds_to_geometry_flagged(
    cells: &[VoxelCloudCell],
    lighting: &CloudLighting,
    material_flags: u8,
) -> (Vec<TerrainVertex>, Vec<u32>) {
    let quads = merged_cloud_quads(cells);
    let mut vertices = Vec::with_capacity(quads.len() * 4);
    let mut indices = Vec::with_capacity(quads.len() * 6);
    emit_cloud_quads(&quads, lighting, 1.0, material_flags, &mut vertices, &mut indices);
    (vertices, indices)
}

/// One cloud geometry batch sharing a single draw-entry alpha — cells are
/// grouped by `(layer, horizon band)` so each atmospheric deck gets its own
/// translucency and distant cells melt toward the fog.
pub struct CloudGeometryBatch {
    /// Alpha for this batch's draw entry: `deck opacity * horizon band`.
    /// Multiply by the caller's global cloud pass alpha if one is applied.
    pub alpha: f32,
    /// Lit, shaded `TerrainVertex` stream (4 verts per quad).
    pub vertices: Vec<TerrainVertex>,
    /// Index stream (6 per quad).
    pub indices: Vec<u32>,
    /// The `cell.layer` these quads came from (`0` cumulus, `1..` caps).
    pub layer: u8,
    /// Horizon-melt band `0..=4` (`4` = fully crisp, lower = foggier).
    pub fade_band: u8,
}

/// Styling knobs for [`voxel_clouds_to_geometry_styled`]: which deck count
/// resolves each cell's `layer` into its [`cloud_deck_spec`], where the
/// viewer stands for the horizon melt, and the fade's start/end distances.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CloudGeometryStyle {
    /// Active deck count — pass `config.effective_cloud_layers()` so each
    /// cell's `layer` resolves to the right deck spec (opacity, role).
    pub layers: u8,
    /// Viewer world XZ for the horizon-melt distance.
    pub viewer_xz: [f32; 2],
    /// Distance (blocks) at which clouds begin melting into horizon fog.
    pub horizon_fade_start: f32,
    /// Distance (blocks) at which clouds are fully melted.
    pub horizon_fade_end: f32,
}

impl Default for CloudGeometryStyle {
    /// Three decks around the origin, outer ~40% of a 12-block-cell radius
    /// melting into the fog.
    fn default() -> Self {
        Self {
            layers: 3,
            viewer_xz: [0.0, 0.0],
            horizon_fade_start: 48.0,
            horizon_fade_end: 78.0,
        }
    }
}

/// Styled variant of [`voxel_clouds_to_geometry`]: identical shading, but
/// cells are grouped into [`CloudGeometryBatch`]es by deck layer and a
/// quantized horizon-melt band. Each batch's `alpha` is
/// `deck opacity * band`, so cumulus stays near-opaque, altocumulus and
/// cirrus read genuinely translucent, and cells near `horizon_fade_end`
/// dissolve instead of clipping. Partially melted cells also get a soft
/// forward-scatter "silver lining" brightening on their lit faces.
///
/// Batches are returned in deterministic `(layer, band)` order; fully
/// melted cells are dropped entirely.
pub fn voxel_clouds_to_geometry_styled(
    cells: &[VoxelCloudCell],
    lighting: &CloudLighting,
    style: &CloudGeometryStyle,
) -> Vec<CloudGeometryBatch> {
    const FADE_BANDS: f32 = 4.0;
    let mut groups: BTreeMap<(u8, u8), Vec<VoxelCloudCell>> = BTreeMap::new();
    for cell in cells {
        let cx = cell.min[0] + cell.size[0] * 0.5;
        let cz = cell.min[2] + cell.size[2] * 0.5;
        let dist = ((cx - style.viewer_xz[0]).powi(2) + (cz - style.viewer_xz[1]).powi(2)).sqrt();
        let fade = cloud_horizon_fade(dist, style.horizon_fade_start, style.horizon_fade_end);
        // Quantize into FADE_BANDS+1 levels; band 0 is fully melted.
        let band = (fade * FADE_BANDS).round().clamp(0.0, FADE_BANDS) as u8;
        if band == 0 {
            continue;
        }
        groups.entry((cell.layer, band)).or_default().push(*cell);
    }
    groups
        .into_iter()
        .map(|((layer, band), group)| {
            let spec = cloud_deck_spec(layer, style.layers);
            let fade = band as f32 / FADE_BANDS;
            // Soft forward-scatter silver lining on partially melted edges.
            let lining = 1.0 + 0.10 * (1.0 - fade);
            let quads = merged_cloud_quads(&group);
            let mut batch = CloudGeometryBatch {
                alpha: (spec.opacity * fade).clamp(0.0, 1.0),
                vertices: Vec::with_capacity(quads.len() * 4),
                indices: Vec::with_capacity(quads.len() * 6),
                layer,
                fade_band: band,
            };
            emit_cloud_quads(
                &quads,
                lighting,
                lining,
                0,
                &mut batch.vertices,
                &mut batch.indices,
            );
            batch
        })
        .collect()
}

/// Convert [`generate_layered_voxel_clouds`] cells into lit geometry:
/// exposed faces are greedily merged into maximal rectangles (typically
/// 4x-8x fewer quads than one quad per cell face), top faces tinted
/// `lighting.top_rgb`, bottoms `bottom_rgb`, sides `side_rgb` (upper
/// strata slightly brighter for the puffy-cap look). Upload the result
/// as a [`SubWorldRenderEntry`] with `alpha = CLOUD_RENDER_ALPHA` and an
/// identity transform — cell positions are already world-space.
///
/// [`generate_layered_voxel_clouds`]: megu_client_mesh::vanilla_plus_nature::generate_layered_voxel_clouds
pub fn voxel_clouds_to_geometry(
    cells: &[VoxelCloudCell],
    lighting: &CloudLighting,
) -> (Vec<TerrainVertex>, Vec<u32>) {
    voxel_clouds_to_geometry_flagged(cells, lighting, 0)
}

// ---------------------------------------------------------------------------
// ExtrudedMesh / cubic planets -> TerrainVertex geometry
// ---------------------------------------------------------------------------

/// Convert any [`ExtrudedMesh`] (`positions`/`normal`/`tint_index` quads)
/// into lit geometry, resolving each `tint_index` through `albedo_of`.
/// `tint_index < 0` (untinted) still queries `albedo_of` so the caller
/// controls the fallback color.
pub fn extruded_mesh_to_geometry(
    mesh: &ExtrudedMesh,
    albedo_of: impl Fn(i32) -> [f32; 3],
) -> (Vec<TerrainVertex>, Vec<u32>) {
    let mut vertices = Vec::with_capacity(mesh.quads.len() * 4);
    let mut indices = Vec::with_capacity(mesh.quads.len() * 6);
    for quad in &mesh.quads {
        // `ExtrudedMesh` fields are public: skip quads whose geometry would
        // put non-finite data into a vertex buffer, and bound the resolved
        // albedo to linear `0..=1`.
        if !quad.positions.iter().flatten().all(|c| c.is_finite())
            || !quad.normal.iter().all(|c| c.is_finite())
            || !quad.uv.iter().flatten().all(|c| c.is_finite())
        {
            continue;
        }
        let albedo = albedo_of(quad.tint_index).map(|c| {
            if c.is_finite() {
                c.clamp(0.0, 1.0)
            } else {
                0.0
            }
        });
        let base = vertices.len() as u32;
        for (&position, &uv) in quad.positions.iter().zip(quad.uv.iter()) {
            vertices.push(TerrainVertex::new(
                position,
                quad.normal,
                albedo,
                uv,
                // ExtrudedMesh has UVs but no texture identifier. Callers
                // can select a sprite on the returned vertices.
                u32::MAX,
            ));
        }
        indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    (vertices, indices)
}

/// Convert a [`PlanetSkyBody`] into GPU-ready lit geometry through the real
/// [`build_3d_planet_mesh`]: surface plates take `surface_rgb`, the
/// atmosphere rim shell takes `rim_rgb` (surface when absent), the ring
/// band takes `ring.rgb` dimmed by its alpha, and relief steps take a
/// slightly darkened surface so the voxel-sphere silhouette reads in shade.
/// Geometry is in `0..=1` local space centred on `(0.5, 0.5, 0.5)` —
/// pair it with [`planet_subworld_transform`] for sky placement.
pub fn planet_body_to_geometry(body: &PlanetSkyBody) -> (Vec<TerrainVertex>, Vec<u32>) {
    let mesh = build_3d_planet_mesh(body);
    let surface = body.effective_surface_rgb();
    let rim = body.effective_rim_rgb().unwrap_or(surface);
    let (ring_rgb, ring_alpha) = body
        .ring
        .map(|r| (r.effective_rgb(), r.effective_alpha()))
        .unwrap_or(([0.0; 3], 0.0));
    let relief = scale3(surface, 0.85);
    extruded_mesh_to_geometry(&mesh, |tint| match tint {
        PLANET_TINT_SURFACE => surface,
        PLANET_TINT_ATMOSPHERE => rim,
        PLANET_TINT_RING => scale3(ring_rgb, ring_alpha.max(0.15)),
        PLANET_TINT_RELIEF => relief,
        _ => surface,
    })
}

/// Sky placement for a body's `0..=1` local-space mesh: the mesh centre is
/// placed `distance` blocks along `placement.direction` and scaled so its
/// silhouette subtends `placement.apparent_angular_radius_deg`.
/// `distance` is the far-plane draw distance the sky pass uses (keep it
/// inside `camera.far`).
pub fn planet_subworld_transform(placement: &SkyBodyPlacement, distance: f32) -> SubWorldTransform {
    let distance = if distance.is_finite() && distance > 1.0 {
        distance
    } else {
        256.0
    };
    // `SkyBodyPlacement` fields are public: a hand-built placement could
    // carry a zero/degenerate or non-finite direction, or a NaN radius
    // (`f32::clamp` propagates NaN). Fall back to a sane sky point and a
    // mid-size apparent radius so the transform can never go non-finite.
    let radius_deg = if placement.apparent_angular_radius_deg.is_finite() {
        placement.apparent_angular_radius_deg.clamp(0.5, 90.0)
    } else {
        8.0
    };
    // Unit cube -> world diameter subtending the apparent angular diameter.
    let scale = 2.0 * distance * (radius_deg.to_radians() * 0.5).tan();
    let d = placement.direction;
    let len_sq = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
    let dir = if len_sq.is_finite() && len_sq > 1.0e-12 {
        let inv = len_sq.sqrt().recip();
        [d[0] * inv, d[1] * inv, d[2] * inv]
    } else {
        [0.0, 0.0, -1.0]
    };
    let center = [dir[0] * distance, dir[1] * distance, dir[2] * distance];
    // Centre of the 0..1 mesh lands exactly on the sky-sphere point.
    let half = scale * 0.5;
    SubWorldTransform {
        position: [center[0] - half, center[1] - half, center[2] - half],
        quaternion: [0.0, 0.0, 0.0, 1.0],
        scale,
    }
}

// ---------------------------------------------------------------------------
// W7-MEGUNATURAL-VOLUMETRIC-GODRAYS-CAUSTICS
// Half-resolution CSM-driven volumetric light shafts + procedural water
// caustics. Clean-room WGSL + Rust; `VisualStylePreset::Vanilla` resolves to
// an inert config (every density exactly `0.0`) so the vanilla path is
// bit-identical to having the pass absent.
// ---------------------------------------------------------------------------

/// User-facing volumetric shaft budget. Every field is sanitized by
/// [`Self::resolve`]; `VisualStylePreset::Vanilla` must never reach the GPU
/// with a nonzero density.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VolumetricLightConfig {
    /// Master switch. `false` short-circuits [`VolumetricLightPass::encode`].
    pub enabled: bool,
    /// March steps per pixel, clamped to `8..=16` on resolve.
    pub steps: u32,
    /// March distance in blocks along the view ray (clamped `4..=512`).
    pub max_distance: f32,
    /// Henyey-Greenstein anisotropy; the MeguNatural preset stays inside
    /// `0.65..=0.82` for dramatic forward-scattered crepuscular rays, while
    /// `resolve` only enforces the finite domain `-0.95..=0.95`.
    pub scattering_g: f32,
    /// Base aerial density (exponential height falloff above `sea_level_y`).
    pub density_air: f32,
    /// Cave-mist density multiplier before the host's `cave_amount` gate.
    pub density_cave_mist: f32,
    /// Water-column density below `water_level_y`.
    pub density_underwater: f32,
    /// Near-camera fade distance in blocks; `resolve` enforces `>= 2.0` so
    /// shafts can never swallow close-up mining/gameplay pixels.
    pub near_fade_distance: f32,
    /// Per-channel radiance ceiling applied after accumulation — the
    /// playability cap that keeps shafts below bloom/white-out territory.
    pub intensity_cap: f32,
}

impl VolumetricLightConfig {
    /// The Vanilla contract: pass disabled *and* every density exactly
    /// `0.0`, so even a forced encode writes black and composites as a no-op.
    pub const fn vanilla() -> Self {
        Self {
            enabled: false,
            steps: 8,
            max_distance: 32.0,
            scattering_g: 0.0,
            density_air: 0.0,
            density_cave_mist: 0.0,
            density_underwater: 0.0,
            near_fade_distance: 2.0,
            intensity_cap: 0.0,
        }
    }

    /// The MeguNatural preset: 12-step shafts to 64 blocks, strong forward
    /// scattering (`g = 0.74`, inside the authored `0.65..=0.82` band), a
    /// 3-block near fade and a modest intensity ceiling.
    pub fn megu_natural() -> Self {
        Self {
            enabled: true,
            steps: 12,
            max_distance: 64.0,
            scattering_g: 0.74,
            density_air: 0.010,
            density_cave_mist: 0.045,
            density_underwater: 0.30,
            near_fade_distance: 3.0,
            intensity_cap: 3.0,
        }
    }

    /// Preset -> config mapping owned next to the math so the "Vanilla gets
    /// zero volumetric density" invariant lives in one place.
    pub fn for_visual_style(preset: megu_ui::state::VisualStylePreset) -> Self {
        match preset {
            megu_ui::state::VisualStylePreset::Vanilla => Self::vanilla(),
            megu_ui::state::VisualStylePreset::MeguNatural => Self::megu_natural(),
        }
    }

    /// Sanitize into the resolved form the WGSL uniform consumes.
    pub fn resolve(&self) -> VolumetricLightParams {
        VolumetricLightParams {
            enabled: self.enabled,
            steps: self.steps.clamp(8, 16),
            max_distance: clean(self.max_distance, 32.0).clamp(4.0, 512.0),
            scattering_g: clean(self.scattering_g, 0.0).clamp(-0.95, 0.95),
            density_air: clean(self.density_air, 0.0).max(0.0),
            density_cave_mist: clean(self.density_cave_mist, 0.0).max(0.0),
            density_underwater: clean(self.density_underwater, 0.0).max(0.0),
            near_fade_distance: clean(self.near_fade_distance, 2.0).max(2.0),
            intensity_cap: clean(self.intensity_cap, 0.0).clamp(0.0, 64.0),
        }
    }
}

impl Default for VolumetricLightConfig {
    /// Defaults are the safe Vanilla contract — a caller must opt in.
    fn default() -> Self {
        Self::vanilla()
    }
}

/// Sanitized shaft parameters; `is_inert` is the single "contributes
/// nothing" predicate shared by the host gate and the GPU encode early-out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VolumetricLightParams {
    pub enabled: bool,
    pub steps: u32,
    pub max_distance: f32,
    pub scattering_g: f32,
    pub density_air: f32,
    pub density_cave_mist: f32,
    pub density_underwater: f32,
    pub near_fade_distance: f32,
    pub intensity_cap: f32,
}

impl VolumetricLightParams {
    /// `true` when the pass cannot add light: disabled, or every density
    /// channel resolved to zero (the Vanilla invariant).
    pub fn is_inert(&self) -> bool {
        !self.enabled
            || self.density_air + self.density_cave_mist + self.density_underwater <= 0.0
    }
}

/// Henyey-Greenstein scattering phase function, normalized over the sphere
/// (`integral = 1`), strictly positive and finite for every
/// `cos_theta in [-1, 1]` and `g in [-0.95, 0.95]` — including the forward
/// peak `cos_theta -> 1` where naive formulations overflow. Non-finite or
/// out-of-domain inputs fail closed to `g = 0` / `cos_theta = 0`.
pub fn henyey_greenstein_phase(cos_theta: f32, g: f32) -> f32 {
    let cos = clean(cos_theta, 0.0).clamp(-1.0, 1.0);
    let gg = clean(g, 0.0).clamp(-0.95, 0.95);
    let g2 = gg * gg;
    // `1 + g^2 - 2g cos` is >= (1 - |g|)^2 >= 0.0025 on the clamped domain;
    // the floor only guards the hostile-input path.
    let denom = (1.0 + g2 - 2.0 * gg * cos).max(1.0e-6);
    let phase = (1.0 - g2) / (4.0 * std::f32::consts::PI * denom * denom.sqrt());
    if phase.is_finite() && phase > 0.0 {
        phase
    } else {
        0.0
    }
}

/// Procedural two-layer water-caustic budget (MeguNatural-only light
/// patterns; never present in Vanilla because `caustic_strength` rides the
/// same density gate).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VolumetricCaustics {
    /// Radiance multiplier for the caustic web (`0.0` disables).
    pub strength: f32,
    /// Noise frequency of the caustic sheets (higher = finer web).
    pub scale: f32,
    /// Time scroll rate.
    pub speed: f32,
}

impl Default for VolumetricCaustics {
    fn default() -> Self {
        Self {
            strength: 0.55,
            scale: 0.85,
            speed: 1.0,
        }
    }
}

/// One frame's worth of volumetric inputs. Everything the WGSL uniform
/// needs that is not part of [`VolumetricLightConfig`] lives here: camera
/// basis, sun, CSM matrices and the medium/environment scalars.
#[derive(Clone, Copy, Debug)]
pub struct VolumetricFrame {
    /// World-space camera position; `.w` of the uniform slot carries
    /// `time_sec` for caustic/mist drift.
    pub camera_pos: [f32; 3],
    /// Normalized camera basis vectors.
    pub forward: [f32; 3],
    pub right: [f32; 3],
    pub up: [f32; 3],
    /// `tan(fov_x / 2)` and `tan(fov_y / 2)` for the half-res ray rebuild.
    pub tan_half_fov_x: f32,
    pub tan_half_fov_y: f32,
    /// Seconds, drives caustic scroll and mist drift.
    pub time_sec: f32,
    /// Direction *toward* the sun/moon, normalized by the shader anyway.
    pub sun_direction: [f32; 3],
    /// Linear sun/moon radiance tint.
    pub sun_color_rgb: [f32; 3],
    /// Scalar sun intensity folded into `sun_dir.w` of the uniform.
    pub sun_intensity: f32,
    /// Resolved shaft budget.
    pub config: VolumetricLightConfig,
    /// World Y of the water surface plane.
    pub water_level_y: f32,
    /// World Y anchoring the exponential air-density falloff.
    pub sea_level_y: f32,
    /// Host sky-light gate for cave mist `0.0..=1.0` (`1` = fully enclosed).
    pub cave_amount: f32,
    /// Air-density falloff height scale in blocks.
    pub height_scale: f32,
    /// Column-major `light_view_proj` per CSM cascade (same convention as
    /// the shadow module's `light_view_proj` array).
    pub light_view_proj: [[[f32; 4]; 4]; 3],
    /// Active cascade count (`1..=3`).
    pub cascade_count: u32,
    /// Shadow map resolution in texels (PCF/bias bookkeeping).
    pub shadow_resolution: f32,
    /// Cascade view-depth splits `[near_split, far_split]`.
    pub cascade_splits: [f32; 2],
    /// Procedural caustic controls.
    pub caustics: VolumetricCaustics,
    /// Multiplier on [`WATER_ABSORPTION_RGB`] for volumetric extinction.
    pub uw_absorption: f32,
    /// Depth-difference sigma (in `[0,1]` depth units) for the bilateral
    /// upsample; larger = softer edge rejection.
    pub depth_sigma: f32,
}

impl Default for VolumetricFrame {
    fn default() -> Self {
        Self {
            camera_pos: [0.0, 64.0, 0.0],
            forward: [0.0, 0.0, -1.0],
            right: [1.0, 0.0, 0.0],
            up: [0.0, 1.0, 0.0],
            tan_half_fov_x: 0.75,
            tan_half_fov_y: 0.5,
            time_sec: 0.0,
            sun_direction: [0.0, 1.0, 0.0],
            sun_color_rgb: [1.0, 0.95, 0.85],
            sun_intensity: 1.0,
            config: VolumetricLightConfig::vanilla(),
            water_level_y: 63.0,
            sea_level_y: 63.0,
            cave_amount: 0.0,
            height_scale: 48.0,
            light_view_proj: [[[0.0; 4]; 4]; 3],
            cascade_count: 1,
            shadow_resolution: 1024.0,
            cascade_splits: [0.0, 0.0],
            caustics: VolumetricCaustics::default(),
            uw_absorption: 0.6,
            depth_sigma: 60.0,
        }
    }
}

/// POD mirror of the WGSL `VolumetricUniforms` struct (416 bytes): three
/// column-major cascade matrices followed by fourteen `vec4` lanes. Every
/// lane is documented at its WGSL declaration; the Rust field order IS the
/// wire order.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub struct VolumetricUniforms {
    /// `array<mat4x4<f32>, 3>` CSM light view-projections.
    pub light_view_proj: [[[f32; 4]; 4]; 3],
    /// xyz = camera world pos, w = `time_sec`.
    pub camera_pos: [f32; 4],
    /// xyz = camera forward, w unused.
    pub forward: [f32; 4],
    /// xyz = camera right, w unused.
    pub right: [f32; 4],
    /// xyz = camera up, w unused.
    pub up: [f32; 4],
    /// xyz = direction toward the sun, w = `sun_intensity`.
    pub sun_dir: [f32; 4],
    /// rgb = sun radiance tint, w unused.
    pub sun_color: [f32; 4],
    /// x = tan(fov_x/2), y = tan(fov_y/2), z/w unused.
    pub camera_params: [f32; 4],
    /// x = steps, y = max_distance, z = scattering_g, w = near_fade.
    pub march_params: [f32; 4],
    /// x/y/z = air/cave/underwater densities, w = intensity_cap.
    pub density_params: [f32; 4],
    /// x = water_level_y, y = sea_level_y, z = cave_amount, w = height_scale.
    pub medium_params: [f32; 4],
    /// x = cascade_count, y = shadow_resolution, z/w = split0/split1.
    pub cascade_params: [f32; 4],
    /// x = caustic_strength, y = caustic_scale, z = caustic_speed,
    /// w = uw_absorption multiplier.
    pub caustic_params: [f32; 4],
    /// rgb = [`WATER_ABSORPTION_RGB`], w unused.
    pub absorption: [f32; 4],
    /// x = bilateral depth sigma, y/z/w unused.
    pub upsample_params: [f32; 4],
}

fn clean_vec3(v: [f32; 3], fallback: [f32; 3]) -> [f32; 4] {
    [
        clean(v[0], fallback[0]),
        clean(v[1], fallback[1]),
        clean(v[2], fallback[2]),
        0.0,
    ]
}

/// Sanitized + normalized direction for the `.xyz` lanes: the shader
/// rebuilds rays and light offsets assuming unit vectors, so a scaled or
/// zero input collapses to the fallback axis instead of skewing the march.
fn clean_dir3(v: [f32; 3], fallback: [f32; 3]) -> [f32; 4] {
    let d = clean_vec3(v, fallback);
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if len.is_finite() && len > 1.0e-6 {
        [d[0] / len, d[1] / len, d[2] / len, 0.0]
    } else {
        clean_vec3(fallback, [0.0, 0.0, 1.0])
    }
}

/// Identity matrix used when a cascade slot arrives non-finite: an
/// all-zero `light_view_proj` would project every sample to the same
/// texel and fabricate one giant shadow, so hostile input degrades to
/// "everything lit" instead.
fn clean_mat4(m: &[[f32; 4]; 4]) -> [[f32; 4]; 4] {
    if m.iter().flatten().all(|v| v.is_finite()) {
        *m
    } else {
        let mut identity = [[0.0f32; 4]; 4];
        identity[0][0] = 1.0;
        identity[1][1] = 1.0;
        identity[2][2] = 1.0;
        identity[3][3] = 1.0;
        identity
    }
}

impl VolumetricFrame {
    /// Resolve the frame into the WGSL uniform payload, sanitizing every
    /// scalar so a NaN camera or hostile config can never poison a buffer.
    pub fn to_uniforms(&self) -> VolumetricUniforms {
        let cfg = self.config.resolve();
        let intensity = clean(self.sun_intensity, 0.0).max(0.0);
        VolumetricUniforms {
            light_view_proj: [
                clean_mat4(&self.light_view_proj[0]),
                clean_mat4(&self.light_view_proj[1]),
                clean_mat4(&self.light_view_proj[2]),
            ],
            camera_pos: [
                clean(self.camera_pos[0], 0.0),
                clean(self.camera_pos[1], 0.0),
                clean(self.camera_pos[2], 0.0),
                clean(self.time_sec, 0.0),
            ],
            forward: clean_dir3(self.forward, [0.0, 0.0, -1.0]),
            right: clean_dir3(self.right, [1.0, 0.0, 0.0]),
            up: clean_dir3(self.up, [0.0, 1.0, 0.0]),
            sun_dir: {
                let d = clean_dir3(self.sun_direction, [0.0, 1.0, 0.0]);
                [d[0], d[1], d[2], intensity]
            },
            sun_color: [
                clean(self.sun_color_rgb[0], 1.0).max(0.0),
                clean(self.sun_color_rgb[1], 1.0).max(0.0),
                clean(self.sun_color_rgb[2], 1.0).max(0.0),
                0.0,
            ],
            camera_params: [
                clean(self.tan_half_fov_x, 0.75).max(0.01),
                clean(self.tan_half_fov_y, 0.5).max(0.01),
                0.0,
                0.0,
            ],
            march_params: [
                cfg.steps as f32,
                cfg.max_distance,
                cfg.scattering_g,
                cfg.near_fade_distance,
            ],
            density_params: [
                cfg.density_air,
                cfg.density_cave_mist,
                cfg.density_underwater,
                cfg.intensity_cap,
            ],
            medium_params: [
                clean(self.water_level_y, 63.0),
                clean(self.sea_level_y, 63.0),
                clean(self.cave_amount, 0.0).clamp(0.0, 1.0),
                clean(self.height_scale, 48.0).max(0.5),
            ],
            cascade_params: [
                self.cascade_count.clamp(1, 3) as f32,
                clean(self.shadow_resolution, 1024.0).max(1.0),
                clean(self.cascade_splits[0], 0.0),
                clean(self.cascade_splits[1], 0.0),
            ],
            caustic_params: [
                clean(self.caustics.strength, 0.0).clamp(0.0, 4.0),
                clean(self.caustics.scale, 0.85).max(0.05),
                clean(self.caustics.speed, 1.0),
                clean(self.uw_absorption, 0.6).max(0.0),
            ],
            absorption: [
                WATER_ABSORPTION_RGB[0],
                WATER_ABSORPTION_RGB[1],
                WATER_ABSORPTION_RGB[2],
                0.0,
            ],
            upsample_params: [clean(self.depth_sigma, 60.0).max(0.0), 0.0, 0.0, 0.0],
        }
    }
}

/// Half-resolution volumetric raymarch WGSL (compute). Marches the camera
/// view ray per half-res texel with interleaved-gradient jitter, samples
/// CSM depth visibility toward the sun, accumulates Henyey-Greenstein
/// inscatter through the height/cave-mist/underwater density field, adds
/// procedural two-layer water caustics and applies Beer-Lambert teal
/// absorption. Writes `rgba16float` scattering radiance.
///
/// Bindings: `0` uniforms, `1` `texture_depth_2d_array` CSM, `2`
/// `sampler_comparison`, `3` `rgba16float` storage output, `4` full-res
/// `texture_depth_2d` scene depth for terrain/wall occlusion.
pub const VOLUMETRIC_RAYMARCH_WGSL: &str = r#"
struct VolumetricUniforms {
    light_view_proj: array<mat4x4<f32>, 3>,
    camera_pos: vec4<f32>,
    forward: vec4<f32>,
    right: vec4<f32>,
    up: vec4<f32>,
    sun_dir: vec4<f32>,
    sun_color: vec4<f32>,
    camera_params: vec4<f32>,
    march_params: vec4<f32>,
    density_params: vec4<f32>,
    medium_params: vec4<f32>,
    cascade_params: vec4<f32>,
    caustic_params: vec4<f32>,
    absorption: vec4<f32>,
    upsample_params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: VolumetricUniforms;
@group(0) @binding(1) var shadow_depth: texture_depth_2d_array;
@group(0) @binding(2) var shadow_compare: sampler_comparison;
@group(0) @binding(3) var out_scatter: texture_storage_2d<rgba16float, write>;
@group(0) @binding(4) var depth_tex: texture_depth_2d;

// Interleaved-gradient noise: the cheap blue-noise-class dither that
// decorrelates both the per-pixel sub-texel offset and the per-step
// stratification below without a blue-noise texture fetch.
fn ign_scalar(px: vec2<f32>, seed: f32) -> f32 {
    return fract(52.9829189 * fract(
        dot(px, vec2<f32>(0.06711056, 0.00583715)) + seed * 0.61803398875));
}

fn ign2(px: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(ign_scalar(px, 0.0), ign_scalar(px, 1.0));
}

fn hash2(p: vec2<f32>) -> f32 {
    return fract(sin(dot(p, vec2<f32>(127.1, 311.7))) * 43758.5453123);
}

fn hash3(p: vec3<f32>) -> f32 {
    return fract(sin(dot(p, vec3<f32>(127.1, 311.7, 74.7))) * 43758.5453123);
}

fn vnoise2(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let w = f * f * (3.0 - 2.0 * f);
    let a = hash2(i);
    let b = hash2(i + vec2<f32>(1.0, 0.0));
    let c = hash2(i + vec2<f32>(0.0, 1.0));
    let d = hash2(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, w.x), mix(c, d, w.x), w.y);
}

fn vnoise3(p: vec3<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let w = f * f * (3.0 - 2.0 * f);
    let c000 = hash3(i);
    let c100 = hash3(i + vec3<f32>(1.0, 0.0, 0.0));
    let c010 = hash3(i + vec3<f32>(0.0, 1.0, 0.0));
    let c110 = hash3(i + vec3<f32>(1.0, 1.0, 0.0));
    let c001 = hash3(i + vec3<f32>(0.0, 0.0, 1.0));
    let c101 = hash3(i + vec3<f32>(1.0, 0.0, 1.0));
    let c011 = hash3(i + vec3<f32>(0.0, 1.0, 1.0));
    let c111 = hash3(i + vec3<f32>(1.0, 1.0, 1.0));
    let x00 = mix(c000, c100, w.x);
    let x10 = mix(c010, c110, w.x);
    let x01 = mix(c001, c101, w.x);
    let x11 = mix(c011, c111, w.x);
    return mix(mix(x00, x10, w.y), mix(x01, x11, w.y), w.z);
}

// Henyey-Greenstein phase: (1 - g^2) / (4pi (1 + g^2 - 2g cos)^(3/2)).
// `g` is clamped to the finite domain and the denominator floored so the
// forward peak stays finite at cos_theta = +/-1 — mirrors
// `henyey_greenstein_phase` in Rust.
fn henyey_greenstein(cos_theta: f32, g: f32) -> f32 {
    let gg = clamp(g, -0.95, 0.95);
    let g2 = gg * gg;
    let denom = max(1.0 + g2 - 2.0 * gg * cos_theta, 1.0e-6);
    return (1.0 - g2) / (12.566370614359172 * denom * sqrt(denom));
}

fn underwater_factor(y: f32) -> f32 {
    return 1.0 - smoothstep(u.medium_params.x - 0.35, u.medium_params.x + 0.35, y);
}

// Sky/cave/underwater density field: exponential height falloff for air,
// two-octave value-noise mist pockets gated by the host's cave_amount,
// and a submerged water sheet below water_level_y.
fn volumetric_density(p: vec3<f32>) -> f32 {
    let above_sea = max(p.y - u.medium_params.y, 0.0);
    var d = u.density_params.x * exp(-above_sea / max(u.medium_params.w, 0.5));
    let drift = vec3<f32>(0.0, u.camera_pos.w * 0.02, 0.0);
    let n = vnoise3(p * 0.055 + drift) * 0.72
        + vnoise3(p * 0.16 - drift * 1.6) * 0.28;
    let mist_mask = 0.30 + 0.70 * smoothstep(0.34, 0.72, n);
    let below_sea = 1.0 - smoothstep(
        u.medium_params.y - 4.0, u.medium_params.y + 10.0, p.y);
    d += u.density_params.y * mist_mask * u.medium_params.z * below_sea;
    d += u.density_params.z * underwater_factor(p.y);
    return max(d, 0.0);
}

// CSM visibility toward the sun for one march sample: picks the cascade
// by view depth (same split semantics as the shadow module), projects a
// sun-biased receiver and comparison-samples. Off-map or degenerate
// projections report lit — the shadow map has no answer there, matching
// the `sky_open` contract — while `cascade_count == 0` disarms entirely.
fn shaft_visibility(p: vec3<f32>) -> f32 {
    let count = u.cascade_params.x;
    if (count < 0.5) { return 1.0; }
    let along = dot(p - u.camera_pos.xyz, u.forward.xyz);
    var layer = 0u;
    if (count > 1.5 && along > u.cascade_params.z) { layer = 1u; }
    if (count > 2.5 && along > u.cascade_params.w) { layer = 2u; }
    let receiver = p + u.sun_dir.xyz * 0.06;
    let clip = u.light_view_proj[layer] * vec4<f32>(receiver, 1.0);
    if (clip.w <= 0.0) { return 1.0; }
    let ndc = clip.xyz / clip.w;
    let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    if (any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0))
        || ndc.z <= 0.0 || ndc.z >= 1.0) {
        return 1.0;
    }
    return textureSampleCompareLevel(shadow_depth, shadow_compare, uv,
        i32(layer), ndc.z - 0.0006);
}

// One caustic sheet: two domain-warped value-noise fields interfere; the
// thin ridges where they cancel read as focused light webs.
fn caustic_sheet(uv: vec2<f32>, t: f32) -> f32 {
    let drift1 = vec2<f32>(t * 0.11, -t * 0.07);
    let drift2 = vec2<f32>(-t * 0.08, t * 0.12);
    let warp_a = vnoise2(uv * 0.31 + drift1 * 0.4);
    let warp_b = vnoise2(uv * 0.31 - drift2 * 0.4 + vec2<f32>(17.3, 9.1));
    let q = uv * u.caustic_params.y + vec2<f32>(warp_a, warp_b) * 1.7;
    let n1 = vnoise2(q + drift1);
    let n2 = vnoise2(q * 1.37 - drift2 + vec2<f32>(31.7, 11.3));
    let ridge = clamp((1.0 - abs(n1 - n2)) * 1.85, 0.0, 1.0);
    return pow(ridge, 7.0);
}

// Two caustic layers at different scales/drift rates summed into the web.
fn caustics_2layer(p: vec3<f32>, t: f32) -> f32 {
    let tt = t * max(u.caustic_params.z, 0.0);
    let a = caustic_sheet(p.xz, tt);
    let b = caustic_sheet(p.xz * 1.63 + vec2<f32>(41.0, 11.0), tt * 1.31 + 5.0);
    return clamp(a * 0.62 + b * 0.48, 0.0, 1.0);
}

@compute @workgroup_size(8, 8)
fn cs_volumetric(@builtin(global_invocation_id) id: vec3<u32>) {
    let dims = textureDimensions(out_scatter);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2<f32>(id.xy);
    let jitter = ign2(px);
    // Sub-texel ray jitter: the IGN pair perturbs the ndc position inside
    // the half-res texel so banding never aligns with the pixel grid.
    let ndc = vec2<f32>(
        ((px.x + jitter.x) / f32(dims.x)) * 2.0 - 1.0,
        1.0 - ((px.y + jitter.y) / f32(dims.y)) * 2.0);
    let rd = normalize(u.forward.xyz
        + u.right.xyz * (ndc.x * u.camera_params.x)
        + u.up.xyz * (ndc.y * u.camera_params.y));
    let ro = u.camera_pos.xyz;
    let g = clamp(u.march_params.z, -0.95, 0.95);
    let near = max(u.march_params.w, 0.0);
    var far = max(u.march_params.y, near + 0.25);
    // Occlude volumetric godrays against the scene depth buffer so shafts
    // never bleed through solid terrain or walls.
    let depth_dims = vec2<i32>(textureDimensions(depth_tex));
    let depth_px = clamp(
        vec2<i32>(((px + vec2<f32>(0.5)) / vec2<f32>(dims)) * vec2<f32>(depth_dims)),
        vec2<i32>(0),
        depth_dims - vec2<i32>(1),
    );
    let raw_depth = textureLoad(depth_tex, depth_px, 0);
    if (u.camera_params.z > 0.0 && u.camera_params.w > u.camera_params.z && raw_depth < 0.99999) {
        let cam_near = u.camera_params.z;
        let cam_far = u.camera_params.w;
        let view_z = (cam_near * cam_far)
            / max(cam_far - raw_depth * (cam_far - cam_near), 1.0e-4);
        let max_t = view_z / max(dot(rd, u.forward.xyz), 1.0e-4);
        far = min(far, max_t);
        if (far <= near) {
            textureStore(out_scatter, vec2<i32>(id.xy), vec4<f32>(0.0, 0.0, 0.0, 1.0));
            return;
        }
    }
    let camera_underwater = u.camera_pos.y < u.medium_params.x + 0.35;
    let step_count = u32(clamp(u.march_params.x, 1.0, 16.0));
    let step_len = (far - near) / f32(step_count);
    var transmittance = vec3<f32>(1.0);
    var inscatter = vec3<f32>(0.0);
    for (var i = 0u; i < step_count; i = i + 1u) {
        // Stratified step position: per-(pixel, step) IGN decorrelates the
        // jitter so consecutive steps never share a phase.
        let sj = ign_scalar(px, f32(i) * 0.7548776662 + 3.0);
        let t = near + ((f32(i) + sj) / f32(step_count)) * (far - near);
        let p = ro + rd * t;
        let d = volumetric_density(p);
        if (d > 0.00025) {
            let vis = shaft_visibility(p);
            if (vis > 0.001) {
                let cos_theta = clamp(dot(rd, u.sun_dir.xyz), -1.0, 1.0);
                let phase = henyey_greenstein(cos_theta, g);
                // Strict near-camera fade: nothing scatters inside
                // `near_fade_distance` and the ramp eases in over the next
                // block so close gameplay pixels stay clean.
                let fade = smoothstep(near, near + 1.0, t);
                let uw = underwater_factor(p.y);
                // Beer-Lambert water column above the sample: the shaft
                // tint slides red -> teal with depth.
                let depth_below = max(u.medium_params.x - p.y, 0.0) * uw;
                let beam_rgb = u.sun_color.rgb * u.sun_dir.w
                    * mix(vec3<f32>(1.0),
                        exp(-u.absorption.rgb * depth_below), uw);
                inscatter += transmittance * beam_rgb
                    * (vis * phase * d * step_len * fade);
                // Sun-focused caustic web: guarded behind camera-submerged
                // and sample-underwater checks so dry land pays zero cost.
                if (camera_underwater && uw > 0.001 && u.caustic_params.x > 0.001) {
                    let caus = caustics_2layer(p, u.camera_pos.w)
                        * u.caustic_params.x * uw;
                    inscatter += transmittance * u.sun_color.rgb * u.sun_dir.w
                        * (vis * caus * d * step_len * fade * 6.0);
                }
            }
        }
        // Extinction: faint grey air haze, strong channel-split water
        // absorption so shafts visibly cool with depth.
        let uw_e = underwater_factor(p.y);
        let sigma = d * mix(vec3<f32>(0.02, 0.02, 0.02),
            u.absorption.rgb * max(u.caustic_params.w, 0.0), uw_e);
        transmittance *= exp(-sigma * step_len);
    }
    let cap = max(u.density_params.w, 0.0);
    let rgb = clamp(inscatter, vec3<f32>(0.0), vec3<f32>(cap));
    textureStore(out_scatter, vec2<i32>(id.xy), vec4<f32>(rgb, 1.0));
}
"#;

/// Depth-aware bilateral upsample WGSL (fullscreen fragment). Rebuilds the
/// full-res shaft image from the half-res `rgba16float` scatter field:
/// a 2x2 bilinear footprint weighted by a depth-similarity term sampled
/// from the scene depth buffer, so shafts never bleed halos across sharp
/// cave-rock silhouettes.
///
/// Bindings: `0` uniforms, `1` half-res scatter `texture_2d<f32>`,
/// `2` full-res `texture_depth_2d`.
pub const VOLUMETRIC_BILATERAL_UPSAMPLE_WGSL: &str = r#"
struct VolumetricUniforms {
    light_view_proj: array<mat4x4<f32>, 3>,
    camera_pos: vec4<f32>,
    forward: vec4<f32>,
    right: vec4<f32>,
    up: vec4<f32>,
    sun_dir: vec4<f32>,
    sun_color: vec4<f32>,
    camera_params: vec4<f32>,
    march_params: vec4<f32>,
    density_params: vec4<f32>,
    medium_params: vec4<f32>,
    cascade_params: vec4<f32>,
    caustic_params: vec4<f32>,
    absorption: vec4<f32>,
    upsample_params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: VolumetricUniforms;
@group(0) @binding(1) var scatter_tex: texture_2d<f32>;
@group(0) @binding(2) var depth_tex: texture_depth_2d;

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_fullscreen(@builtin(vertex_index) vertex_index: u32) -> VsOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0));
    let ndc = positions[vertex_index];
    var out: VsOut;
    out.position = vec4<f32>(ndc, 0.0, 1.0);
    out.uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    return out;
}

@fragment
fn fs_upsample(in: VsOut) -> @location(0) vec4<f32> {
    let full_dims = vec2<i32>(textureDimensions(depth_tex));
    let half_dims_v = vec2<f32>(textureDimensions(scatter_tex));
    let half_dims = vec2<i32>(textureDimensions(scatter_tex));
    let center = vec2<i32>(in.position.xy);
    let center_depth = textureLoad(depth_tex, center, 0);
    // Bilinear footprint in half-res texel space: the sample point sits at
    // uv * half_dims - 0.5, straddling up to four stored texels.
    let hp = in.uv * half_dims_v - vec2<f32>(0.5);
    let base = floor(hp);
    let f = fract(hp);
    var sum = vec3<f32>(0.0);
    var weight_sum = 0.0;
    for (var y = 0; y < 2; y = y + 1) {
        for (var x = 0; x < 2; x = x + 1) {
            let tx = clamp(i32(base.x) + x, 0, half_dims.x - 1);
            let ty = clamp(i32(base.y) + y, 0, half_dims.y - 1);
            let scatter = textureLoad(scatter_tex, vec2<i32>(tx, ty), 0).rgb;
            // Depth at the tap's full-res footprint centre drives the
            // bilateral term: a shaft texel behind a rock silhouette
            // carries a very different depth and its weight collapses.
            let tap_uv = (vec2<f32>(vec2<i32>(tx, ty)) + vec2<f32>(0.5))
                / half_dims_v;
            let tap_px = vec2<i32>(clamp(
                tap_uv * vec2<f32>(full_dims),
                vec2<f32>(0.0),
                vec2<f32>(full_dims) - vec2<f32>(1.0)));
            let tap_depth = textureLoad(depth_tex, tap_px, 0);
            let sx = mix(1.0 - f.x, f.x, f32(x));
            let sy = mix(1.0 - f.y, f.y, f32(y));
            let spatial = sx * sy;
            let bilateral = exp(-abs(tap_depth - center_depth)
                * max(u.upsample_params.x, 0.0));
            let w = spatial * bilateral;
            sum += scatter * w;
            weight_sum += w;
        }
    }
    let rgb = sum / max(weight_sum, 1.0e-5);
    return vec4<f32>(rgb, 1.0);
}
"#;

/// Retained wgpu runtime for the two-pass volumetric shaft pipeline:
/// half-res compute raymarch into an `Rgba16Float` scatter field, then a
/// depth-aware bilateral fullscreen upsample into the caller's target
/// (additive blend — bind it over the lit scene).
pub struct VolumetricLightPass {
    raymarch_pipeline: wgpu::ComputePipeline,
    upsample_pipeline: wgpu::RenderPipeline,
    raymarch_layout: wgpu::BindGroupLayout,
    upsample_layout: wgpu::BindGroupLayout,
    uniform: wgpu::Buffer,
    scatter: wgpu::Texture,
    scatter_view: wgpu::TextureView,
    half_width: u32,
    half_height: u32,
    raymarch_dispatches: std::cell::Cell<u64>,
    upsample_draws: std::cell::Cell<u64>,
}

impl VolumetricLightPass {
    /// Compile both WGSL modules and allocate the half-res scatter target.
    /// `width`/`height` are the full-res dimensions; the march runs at half
    /// resolution (minimum 1px per axis).
    pub fn new(
        device: &wgpu::Device,
        width: u32,
        height: u32,
        target_format: wgpu::TextureFormat,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let half_width = width.max(1).div_ceil(2);
        let half_height = height.max(1).div_ceil(2);

        let raymarch_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("volumetric-raymarch-layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Depth,
                            view_dimension: wgpu::TextureViewDimension::D2Array,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Sampler(
                            wgpu::SamplerBindingType::Comparison,
                        ),
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 3,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::StorageTexture {
                            access: wgpu::StorageTextureAccess::WriteOnly,
                            format: wgpu::TextureFormat::Rgba16Float,
                            view_dimension: wgpu::TextureViewDimension::D2,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 4,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Depth,
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                ],
            });
        let raymarch_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("volumetric-raymarch-pipeline-layout"),
                bind_group_layouts: &[Some(&raymarch_layout)],
                immediate_size: 0,
            });
        let raymarch_module = device.create_shader_module(
            wgpu::ShaderModuleDescriptor {
                label: Some("volumetric-raymarch-wgsl"),
                source: wgpu::ShaderSource::Wgsl(
                    std::borrow::Cow::Borrowed(VOLUMETRIC_RAYMARCH_WGSL),
                ),
            },
        );
        let raymarch_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("volumetric-raymarch"),
                layout: Some(&raymarch_pipeline_layout),
                module: &raymarch_module,
                entry_point: Some("cs_volumetric"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                cache: pipeline_cache,
            });

        let upsample_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("volumetric-upsample-layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float {
                                filterable: true,
                            },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Depth,
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                ],
            });
        let upsample_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("volumetric-upsample-pipeline-layout"),
                bind_group_layouts: &[Some(&upsample_layout)],
                immediate_size: 0,
            });
        let upsample_module = device.create_shader_module(
            wgpu::ShaderModuleDescriptor {
                label: Some("volumetric-upsample-wgsl"),
                source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(
                    VOLUMETRIC_BILATERAL_UPSAMPLE_WGSL,
                )),
            },
        );
        let upsample_pipeline =
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("volumetric-upsampler"),
                layout: Some(&upsample_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &upsample_module,
                    entry_point: Some("vs_fullscreen"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &upsample_module,
                    entry_point: Some("fs_upsample"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target_format,
                        // Pure additive: shafts add light, never replace it.
                        blend: Some(wgpu::BlendState {
                            color: wgpu::BlendComponent {
                                src_factor: wgpu::BlendFactor::One,
                                dst_factor: wgpu::BlendFactor::One,
                                operation: wgpu::BlendOperation::Add,
                            },
                            alpha: wgpu::BlendComponent {
                                src_factor: wgpu::BlendFactor::One,
                                dst_factor: wgpu::BlendFactor::Zero,
                                operation: wgpu::BlendOperation::Add,
                            },
                        }),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: pipeline_cache,
            });

        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("volumetric-uniforms"),
            size: std::mem::size_of::<VolumetricUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let scatter = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("volumetric-scatter-halfres"),
            size: wgpu::Extent3d {
                width: half_width,
                height: half_height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let scatter_view = scatter.create_view(&wgpu::TextureViewDescriptor {
            label: Some("volumetric-scatter-view"),
            ..Default::default()
        });

        Self {
            raymarch_pipeline,
            upsample_pipeline,
            raymarch_layout,
            upsample_layout,
            uniform,
            scatter,
            scatter_view,
            half_width,
            half_height,
            raymarch_dispatches: std::cell::Cell::new(0),
            upsample_draws: std::cell::Cell::new(0),
        }
    }

    /// Half-resolution march dimensions `(width, height)`.
    pub fn half_size(&self) -> (u32, u32) {
        (self.half_width, self.half_height)
    }

    /// The `rgba16float` intermediate the raymarch writes (`@binding(3)`)
    /// and the bilateral upsample reads (`@binding(1)`).
    ///
    /// The pass owns the texture rather than relying on the view to keep it
    /// alive, so the attachment's format and half-res extent stay this
    /// pass's contract; exposing it lets diagnostics and GPU tests assert
    /// what was actually allocated without encoding a frame.
    pub fn scatter_texture(&self) -> &wgpu::Texture {
        &self.scatter
    }

    /// Dispatch counters proving the GPU path actually ran (CV1: a quiet
    /// frame is not evidence the pass executed).
    pub fn dispatch_counts(&self) -> (u64, u64) {
        (self.raymarch_dispatches.get(), self.upsample_draws.get())
    }

    /// Encode one frame: uniform upload, half-res raymarch dispatch, then
    /// the bilateral fullscreen upsample into `target`. `shadow_depth`
    /// must be a `texture_depth_2d_array` view and `shadow_compare` a
    /// comparison sampler (the same pair the lit passes consume);
    /// `scene_depth` is the full-res `texture_depth_2d` the bilateral
    /// term reads. Inert configs early-out without touching the encoder.
    #[allow(clippy::too_many_arguments)]
    pub fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        queue: &wgpu::Queue,
        frame: &VolumetricFrame,
        shadow_depth: &wgpu::TextureView,
        shadow_compare: &wgpu::Sampler,
        scene_depth: &wgpu::TextureView,
        target: &wgpu::TextureView,
        target_load: wgpu::LoadOp<wgpu::Color>,
    ) {
        self.encode_with_clip_planes(
            device,
            encoder,
            queue,
            frame,
            shadow_depth,
            shadow_compare,
            scene_depth,
            target,
            target_load,
            0.0,
            0.0,
        );
    }

    /// Like [`Self::encode`], also forwarding the camera perspective clip
    /// planes `(camera_near, camera_far)` so `cs_volumetric` linearizes
    /// `scene_depth` and clamps the raymarch distance against solid walls.
    #[allow(clippy::too_many_arguments)]
    pub fn encode_with_clip_planes(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        queue: &wgpu::Queue,
        frame: &VolumetricFrame,
        shadow_depth: &wgpu::TextureView,
        shadow_compare: &wgpu::Sampler,
        scene_depth: &wgpu::TextureView,
        target: &wgpu::TextureView,
        target_load: wgpu::LoadOp<wgpu::Color>,
        camera_near: f32,
        camera_far: f32,
    ) {
        if frame.config.resolve().is_inert() {
            return;
        }
        let mut uniforms = frame.to_uniforms();
        if camera_near.is_finite()
            && camera_far.is_finite()
            && camera_near > 0.0
            && camera_far > camera_near
        {
            uniforms.camera_params[2] = camera_near;
            uniforms.camera_params[3] = camera_far;
        }
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniforms));

        let ray_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("volumetric-raymarch-bind"),
            layout: &self.raymarch_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(shadow_depth),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(shadow_compare),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&self.scatter_view),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(scene_depth),
                },
            ],
        });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("volumetric-raymarch"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.raymarch_pipeline);
            pass.set_bind_group(0, &ray_bind, &[]);
            pass.dispatch_workgroups(
                self.half_width.div_ceil(8),
                self.half_height.div_ceil(8),
                1,
            );
        }
        self.raymarch_dispatches.set(self.raymarch_dispatches.get() + 1);

        let up_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("volumetric-upsample-bind"),
            layout: &self.upsample_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&self.scatter_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(scene_depth),
                },
            ],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("volumetric-upsampler"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: target_load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.upsample_pipeline);
        pass.set_bind_group(0, &up_bind, &[]);
        pass.draw(0..3, 0..1);
        self.upsample_draws.set(self.upsample_draws.get() + 1);
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subworld_render::MAT_FLAG_CLOUD;
    use megu_client_mesh::vanilla_plus_nature::{
        compute_cloud_lighting, generate_layered_voxel_clouds, VanillaPlusNatureConfig,
    };

    fn cloud_cfg(layers: u8) -> VanillaPlusNatureConfig {
        VanillaPlusNatureConfig {
            enabled: true,
            layered_voxel_clouds: true,
            cloud_layers: layers,
            ..VanillaPlusNatureConfig::default()
        }
    }

    #[test]
    fn color_temperature_walks_amber_noon_copper_silver_and_storm_grey() {
        let noon = time_of_day_color_temperature(6_000, 0.0);
        // Noon is neutral daylight: all channels near 1, warm/cool balanced.
        for c in noon {
            assert!((0.9..=1.1).contains(&c), "noon channel {c} must stay neutral");
        }

        let dawn = time_of_day_color_temperature(300, 0.0);
        let dusk = time_of_day_color_temperature(12_300, 0.0);
        // Both horizon bands run warm (r > b); dusk is the deeper copper.
        assert!(dawn[0] > dawn[2], "dawn must lean warm amber");
        assert!(dusk[0] > dusk[2], "dusk must lean warm copper");
        assert!(dusk[0] - dusk[1] > dawn[0] - dawn[1],
            "dusk copper must out-warm dawn amber");

        let night = time_of_day_color_temperature(18_000, 0.0);
        // Night: cool silver-blue — blue channel exceeds red, overall dimmer.
        assert!(night[2] > night[0], "night must lean cool silver-blue");
        assert!(night[0] < noon[0]);

        // Storm overcast: channels converge toward luminance and dim.
        let storm = time_of_day_color_temperature(6_000, 1.0);
        let spread_storm = storm[0].max(storm[1]).max(storm[2])
            - storm[0].min(storm[1]).min(storm[2]);
        let spread_dusk = dusk[0].max(dusk[1]).max(dusk[2])
            - dusk[0].min(dusk[1]).min(dusk[2]);
        let storm_dusk = time_of_day_color_temperature(12_300, 1.0);
        let spread_storm_dusk = storm_dusk[0].max(storm_dusk[1]).max(storm_dusk[2])
            - storm_dusk[0].min(storm_dusk[1]).min(storm_dusk[2]);
        assert!(spread_storm_dusk < spread_dusk, "storm must desaturate");
        assert!(storm[0].max(storm[1]).max(storm[2]) <= noon[0].max(noon[1]).max(noon[2]),
            "storm dims every channel");
        assert!(spread_storm < 0.15, "full storm should be near-grey");

        // Deterministic and bounded at extremes.
        let wild = time_of_day_color_temperature(u64::MAX, f32::NAN);
        assert!(wild.iter().all(|c| (0.0..=1.5).contains(c)));
    }

    #[test]
    fn water_column_absorbs_red_first() {
        let shallow = water_column_transmittance(2.0, DEFAULT_WATER_TINT_RGB);
        let deep = water_column_transmittance(16.0, DEFAULT_WATER_TINT_RGB);
        // Beer-Lambert ordering: blue survives, red dies first.
        assert!(deep[2] > deep[1] && deep[1] > deep[0]);
        assert!(shallow.iter().zip(deep.iter()).all(|(s, d)| s > d));
        // Depth 0 returns the raw tint.
        let surface = water_column_transmittance(0.0, DEFAULT_WATER_TINT_RGB);
        assert_eq!(surface, DEFAULT_WATER_TINT_RGB);
        for v in deep {
            assert!(v.is_finite() && v >= 0.0);
        }
    }

    #[test]
    fn underwater_params_derive_from_surface_optics() {
        let surface = AtmosphereParams::default();
        let under = surface.underwater_from(DEFAULT_WATER_TINT_RGB, 10.0);
        // Teal fog denser than air haze, dimmer sun, bounded channels.
        assert!(under.fog_density > surface.fog_density);
        assert!(under.sun_intensity < surface.sun_intensity);
        assert!(under.fog_rgb[2] > under.fog_rgb[0]);
        assert!(under.depth_tint_strength > 0.3);
        for c in under
            .sky_zenith_rgb
            .iter()
            .chain(under.fog_rgb.iter())
            .chain(under.depth_tint_rgb.iter())
        {
            assert!((0.0..=4.0).contains(c));
        }
        // Deeper water: stronger tint, more fog, less sun.
        let deeper = surface.underwater_from(DEFAULT_WATER_TINT_RGB, 24.0);
        assert!(deeper.sun_intensity < under.sun_intensity);
        assert!(deeper.fog_density >= under.fog_density - 1e-6);
        // The zero-arg preset stays a harmonized teal.
        let preset = AtmosphereParams::underwater();
        assert!(preset.fog_rgb[1] > preset.fog_rgb[0]);
        assert!(preset.fog_rgb[2] >= preset.fog_rgb[0]);
    }

    #[test]
    fn blend_water_transition_glides_without_snapping() {
        let above = AtmosphereParams::default();
        let under = above.underwater_from(DEFAULT_WATER_TINT_RGB, 12.0);
        let close = |p: &AtmosphereParams, q: &AtmosphereParams| {
            p.sky_zenith_rgb
                .iter()
                .chain(p.sky_horizon_rgb.iter())
                .chain(p.fog_rgb.iter())
                .chain(p.depth_tint_rgb.iter())
                .chain(p.ambient_rgb.iter())
                .zip(
                    q.sky_zenith_rgb
                        .iter()
                        .chain(q.sky_horizon_rgb.iter())
                        .chain(q.fog_rgb.iter())
                        .chain(q.depth_tint_rgb.iter())
                        .chain(q.ambient_rgb.iter()),
                )
                .all(|(a, b)| (a - b).abs() < 1e-5)
                && (p.fog_density - q.fog_density).abs() < 1e-6
                && (p.depth_tint_strength - q.depth_tint_strength).abs() < 1e-6
                && (p.sun_intensity - q.sun_intensity).abs() < 1e-6
        };
        let dry = blend_water_transition(&above, &under, 0.0);
        let wet = blend_water_transition(&above, &under, 1.0);
        assert!(close(&dry, &above.sanitized()));
        assert!(close(&wet, &under.sanitized()));
        // Midway sits strictly between on a monotone channel.
        let mid = blend_water_transition(&above, &under, 0.5);
        assert!(mid.fog_density > above.fog_density && mid.fog_density < under.fog_density);
        // Smoothstep keeps the centre off the linear midpoint.
        let linear = (above.fog_density + under.fog_density) * 0.5;
        assert!((mid.fog_density - linear).abs() < 0.05);
        // Clamped inputs and hostile values stay finite.
        let over = blend_water_transition(&above, &under, 2.0);
        assert!(close(&over, &under.sanitized()));
        let nan = blend_water_transition(&above, &under, f32::NAN);
        assert!(close(&nan, &above.sanitized()));
    }

    #[test]
    fn with_time_of_day_tints_sky_and_dims_storm_sun() {
        let noonish = AtmosphereParams::default().with_time_of_day(6_000, 0.0);
        // Neutral temperature barely moves the noon palette.
        assert!((noonish.sky_zenith_rgb[0] - 0.30).abs() < 0.06);
        let dusk = AtmosphereParams::default().with_time_of_day(12_000, 0.0);
        assert!(dusk.sky_horizon_rgb[0] > dusk.sky_horizon_rgb[2],
            "dusk horizon must lean warm");
        let storm = AtmosphereParams::default().with_time_of_day(6_000, 1.0);
        assert!(storm.sun_intensity < AtmosphereParams::default().sun_intensity,
            "storm dims the sun through the tint luminance");
    }

    #[test]
    fn cloud_horizon_fade_melts_between_start_and_end() {
        assert_eq!(cloud_horizon_fade(10.0, 48.0, 78.0), 1.0);
        assert_eq!(cloud_horizon_fade(90.0, 48.0, 78.0), 0.0);
        let mid = cloud_horizon_fade(63.0, 48.0, 78.0);
        assert!((0.0..1.0).contains(&mid) && (mid - 0.5).abs() < 1e-4);
        // Monotone decreasing across the band.
        let mut prev = 1.0f32;
        for i in 0..=20 {
            let f = cloud_horizon_fade(48.0 + i as f32 * 1.5, 48.0, 78.0);
            assert!(f <= prev + 1e-6);
            prev = f;
        }
        // Degenerate range: hard cutoff, still bounded.
        assert_eq!(cloud_horizon_fade(50.0, 48.0, 48.0), 0.0);
        // Hostile inputs fail closed into a bounded 0..=1.
        let nan = cloud_horizon_fade(f32::NAN, f32::NAN, f32::NAN);
        assert!((0.0..=1.0).contains(&nan));
        assert_eq!(cloud_horizon_fade(f32::NAN, 10.0, 100.0), 1.0);
    }

    #[test]
    fn styled_cloud_geometry_batches_by_deck_and_melts_at_horizon() {
        let cells = generate_layered_voxel_clouds(&cloud_cfg(3), 0.0, 0.0, 6_000);
        assert!(!cells.is_empty());
        let lighting = compute_cloud_lighting(0.8, 0.0, 0.0);

        let style = CloudGeometryStyle {
            layers: 3,
            viewer_xz: [0.0, 0.0],
            horizon_fade_start: 10.0,
            horizon_fade_end: 80.0,
        };
        let batches = voxel_clouds_to_geometry_styled(&cells, &lighting, &style);
        assert!(!batches.is_empty());
        // Every batch carries valid alpha and indices in range.
        for b in &batches {
            assert!((0.0..=1.0).contains(&b.alpha) && b.alpha > 0.0);
            assert!(!b.vertices.is_empty() && !b.indices.is_empty());
            let vmax = b.vertices.len() as u32;
            assert!(b.indices.iter().all(|&i| i < vmax));
            assert!(b.fade_band >= 1 && b.fade_band <= 4);
            // Albedo stays in the shaded 0..=1 range even with the lining.
            assert!(b.vertices.iter().all(|v| v.albedo().iter().all(|c| (0.0..=1.0).contains(c))));
        }
        // Deck translucency: a cumulus batch out-alphas a cirrus batch when
        // both exist at full band.
        let cum_alpha = batches.iter().filter(|b| b.layer == 0).map(|b| b.alpha).fold(0.0f32, f32::max);
        if let Some(cir) = batches.iter().filter(|b| b.layer == 2).map(|b| b.alpha).reduce(f32::max) {
            assert!(cum_alpha > cir, "cumulus must stay more opaque than cirrus");
        }

        // A viewer very far away melts everything past the fade end.
        let far = CloudGeometryStyle {
            viewer_xz: [10_000.0, 0.0],
            ..style
        };
        assert!(voxel_clouds_to_geometry_styled(&cells, &lighting, &far).is_empty());

        // With a huge fade window nothing melts: the crisp band reproduces
        // the classic geometry quad count.
        let crisp = CloudGeometryStyle {
            horizon_fade_start: 1.0e6,
            horizon_fade_end: 2.0e6,
            ..style
        };
        let crisp_batches = voxel_clouds_to_geometry_styled(&cells, &lighting, &crisp);
        let styled_quads: usize = crisp_batches.iter().map(|b| b.indices.len() / 6).sum();
        let (_, classic_idx) = voxel_clouds_to_geometry(&cells, &lighting);
        assert_eq!(styled_quads, classic_idx.len() / 6);
    }

    /// Nether-ish destination palette for the crossfade tests: crimson
    /// haze, dim ambient — far enough from [`AtmosphereParams::default`]
    /// that a wrong blend endpoint or t direction is immediately visible.
    fn nether_atmosphere() -> AtmosphereParams {
        AtmosphereParams {
            sky_zenith_rgb: [0.35, 0.05, 0.04],
            sky_horizon_rgb: [0.55, 0.10, 0.06],
            fog_rgb: [0.55, 0.10, 0.06],
            fog_density: 0.05,
            depth_tint_rgb: [0.9, 0.4, 0.3],
            depth_tint_strength: 0.2,
            ambient_rgb: [0.30, 0.12, 0.10],
            sun_intensity: 0.4,
        }
    }

    #[test]
    fn blend_dimension_crossfade_hits_exact_endpoints() {
        let from = AtmosphereParams::default();
        let to = nether_atmosphere();
        for progress in [f32::NEG_INFINITY, -1.0, -0.0, 0.0] {
            assert_eq!(
                blend_dimension_crossfade(&from, &to, progress),
                from,
                "progress {progress} must pin `from`"
            );
        }
        for progress in [1.0, 1.5, f32::INFINITY] {
            assert_eq!(
                blend_dimension_crossfade(&from, &to, progress),
                to,
                "progress {progress} must pin `to`"
            );
        }
    }

    #[test]
    fn blend_dimension_crossfade_midpoint_is_strictly_intermediate_and_finite() {
        let from = AtmosphereParams::default();
        let to = nether_atmosphere();
        let mid = blend_dimension_crossfade(&from, &to, 0.5);
        // Smoothstep(0.5) == 0.5 exactly, so each channel sits at the
        // arithmetic midpoint; strict bounds + finiteness still asserted.
        let channels = |p: &AtmosphereParams| {
            [
                p.sky_zenith_rgb[0],
                p.sky_zenith_rgb[1],
                p.sky_zenith_rgb[2],
                p.sky_horizon_rgb[0],
                p.sky_horizon_rgb[1],
                p.sky_horizon_rgb[2],
                p.fog_rgb[0],
                p.fog_rgb[1],
                p.fog_rgb[2],
                p.fog_density,
                p.depth_tint_rgb[0],
                p.depth_tint_rgb[1],
                p.depth_tint_rgb[2],
                p.depth_tint_strength,
                p.ambient_rgb[0],
                p.ambient_rgb[1],
                p.ambient_rgb[2],
                p.sun_intensity,
            ]
        };
        let (a, b, m) = (channels(&from), channels(&to), channels(&mid));
        for i in 0..a.len() {
            assert!(m[i].is_finite(), "mid channel {i} must be finite");
            let (lo, hi) = (a[i].min(b[i]), a[i].max(b[i]));
            assert!(
                m[i] > lo && m[i] < hi,
                "channel {i} must sit strictly between {} and {}, got {}",
                a[i],
                b[i],
                m[i]
            );
            let expected = (a[i] + b[i]) * 0.5;
            assert!(
                (m[i] - expected).abs() < 1e-6,
                "smoothstep(0.5)=0.5 ⇒ midpoint channel {i}: {} vs {expected}",
                m[i]
            );
        }
    }

    #[test]
    fn blend_dimension_crossfade_stays_finite_on_hostile_input() {
        let from = AtmosphereParams::default();
        let to = nether_atmosphere();
        for progress in [f32::NAN, -f32::NAN, f32::EPSILON, 0.999_999] {
            let blended = blend_dimension_crossfade(&from, &to, progress);
            let p = blended.sanitized();
            assert_eq!(blended, p, "blend output must already be sanitized");
        }
    }

    #[test]
    fn weather_cloud_mood_darkens_softly_and_stays_bounded() {
        let base = AtmosphereParams::default();
        // Fair-weather conditions leave the palette untouched.
        let clear = base.apply_weather_cloud_mood(&CloudSkyConditions::default());
        assert_eq!(clear, base.sanitized());

        // Gathering storm: zenith eases toward slate, sun dims, fog
        // thickens — but never blacks out.
        let storm = base.apply_weather_cloud_mood(&CloudSkyConditions {
            broken_cloud_coverage: 0.85,
            underside_darkness: 0.8,
            silver_lining_strength: 0.3,
            pre_rain_wind_boost: 1.6,
        });
        for i in 0..3 {
            assert!(
                storm.sky_zenith_rgb[i] < base.sky_zenith_rgb[i],
                "channel {i} must darken under a storm deck"
            );
        }
        assert!(
            storm.sky_zenith_rgb[2] > base.sky_zenith_rgb[2] * 0.5,
            "darkening must stay comfortable, not harsh"
        );
        assert!(storm.sun_intensity < base.sun_intensity);
        assert!(storm.fog_density > base.fog_density);
        for c in storm
            .sky_zenith_rgb
            .iter()
            .chain(storm.sky_horizon_rgb.iter())
            .chain(storm.fog_rgb.iter())
            .chain(storm.ambient_rgb.iter())
        {
            assert!((0.0..=1.0).contains(c), "channel {c} must stay in 0..=1");
        }

        // Parting sunbeams: a silver-lining rim lifts the horizon where
        // the sun still leaks between broken decks.
        let parting = base.apply_weather_cloud_mood(&CloudSkyConditions {
            broken_cloud_coverage: 0.55,
            underside_darkness: 0.3,
            silver_lining_strength: 0.9,
            pre_rain_wind_boost: 1.2,
        });
        let dark_only = base.apply_weather_cloud_mood(&CloudSkyConditions {
            broken_cloud_coverage: 0.55,
            underside_darkness: 0.3,
            silver_lining_strength: 0.0,
            pre_rain_wind_boost: 1.2,
        });
        for i in 0..3 {
            assert!(parting.sky_horizon_rgb[i] > dark_only.sky_horizon_rgb[i]);
        }
        // Hostile NaN conditions fail closed to the clear palette.
        let nan = base.apply_weather_cloud_mood(&CloudSkyConditions {
            broken_cloud_coverage: f32::NAN,
            underside_darkness: f32::NAN,
            silver_lining_strength: f32::NAN,
            pre_rain_wind_boost: f32::NAN,
        });
        assert_eq!(nan, base.sanitized());
    }

    /// Deterministic cloud field: one contiguous 6x5 slab at a
    /// fractional scroll offset plus two scattered cells, with
    /// `exposed_faces` derived from the occupancy grid exactly the way
    /// `generate_layered_voxel_clouds` computes them.
    fn pinned_cloud_field() -> Vec<VoxelCloudCell> {
        let mut grid: BTreeSet<(i64, i64)> = BTreeSet::new();
        for gx in -2..4 {
            for gz in 0..5 {
                grid.insert((gx, gz));
            }
        }
        grid.insert((7, 1));
        grid.insert((-5, -3));
        let drift = 0.31;
        grid.iter()
            .map(|&(gx, gz)| {
                let mut exposed = FACE_POS_Y | FACE_NEG_Y;
                if !grid.contains(&(gx + 1, gz)) {
                    exposed |= FACE_POS_X;
                }
                if !grid.contains(&(gx - 1, gz)) {
                    exposed |= FACE_NEG_X;
                }
                if !grid.contains(&(gx, gz + 1)) {
                    exposed |= FACE_POS_Z;
                }
                if !grid.contains(&(gx, gz - 1)) {
                    exposed |= FACE_NEG_Z;
                }
                VoxelCloudCell {
                    min: [gx as f32 * 12.0 + drift, 192.0, gz as f32 * 12.0],
                    size: [12.0, 4.0, 12.0],
                    layer: 0,
                    exposed_faces: exposed,
                }
            })
            .collect()
    }

    /// World-space area of one emitted quad face.
    fn face_area(face: usize, min: [f32; 3], max: [f32; 3]) -> f64 {
        let d = [
            f64::from(max[0] - min[0]),
            f64::from(max[1] - min[1]),
            f64::from(max[2] - min[2]),
        ];
        match face {
            0 | 1 => d[2] * d[1],
            2 | 3 => d[0] * d[2],
            _ => d[0] * d[1],
        }
    }

    /// Exposed surface area of the unmerged one-quad-per-face baseline.
    fn unmerged_area(cells: &[VoxelCloudCell]) -> f64 {
        cells
            .iter()
            .flat_map(|cell| {
                (0..6).filter(move |&f| cell.exposed_faces & CLOUD_FACE_BITS[f] != 0).map(
                    move |f| {
                        face_area(
                            f,
                            cell.min,
                            [
                                cell.min[0] + cell.size[0],
                                cell.min[1] + cell.size[1],
                                cell.min[2] + cell.size[2],
                            ],
                        )
                    },
                )
            })
            .sum()
    }

    #[test]
    fn greedy_cloud_meshing_dramatically_reduces_quads_preserving_area() {
        let cells = pinned_cloud_field();
        let unmerged_quads: usize = cells.iter().map(|c| c.quad_count() as usize).sum();
        let merged = merged_cloud_quads(&cells);
        let merged_area: f64 = merged.iter().map(|q| face_area(q.face, q.min, q.max)).sum();
        // f32 world-space re-association (base + gx*size vs per-cell min)
        // can shift the last ulp; the coverage stays identical.
        assert!(
            (merged_area - unmerged_area(&cells)).abs()
                < unmerged_area(&cells) * 1.0e-6 + 1.0e-3,
            "merged area {merged_area} must equal unmerged {}",
            unmerged_area(&cells),
        );
        eprintln!(
            "pinned field: {unmerged_quads} quads -> {} ({:.1}% reduction)",
            merged.len(),
            100.0 * (1.0 - merged.len() as f64 / unmerged_quads as f64),
        );
        assert!(
            merged.len() * 2 <= unmerged_quads,
            "greedy mesher emitted {} quads vs unmerged {unmerged_quads}",
            merged.len(),
        );

        // Real generator output gets the same guarantee.
        let config = VanillaPlusNatureConfig {
            enabled: true,
            layered_voxel_clouds: true,
            cloud_layers: 3,
            cloud_height: 192.0,
            ..VanillaPlusNatureConfig::default()
        };
        let generated = generate_layered_voxel_clouds(&config, 8.0, 30.0, 6000);
        assert!(!generated.is_empty(), "cloud field should emit cells");
        let gen_unmerged: usize =
            generated.iter().map(|c| c.quad_count() as usize).sum();
        let gen_merged = merged_cloud_quads(&generated);
        let gen_area: f64 = gen_merged
            .iter()
            .map(|q| face_area(q.face, q.min, q.max))
            .sum();
        assert!(
            (gen_area - unmerged_area(&generated)).abs()
                < unmerged_area(&generated) * 1.0e-6 + 1.0e-3,
            "generator field area drifted: {gen_area} vs {}",
            unmerged_area(&generated),
        );
        eprintln!(
            "generated field: {gen_unmerged} quads -> {} ({:.1}% reduction)",
            gen_merged.len(),
            100.0 * (1.0 - gen_merged.len() as f64 / gen_unmerged as f64),
        );
        assert!(
            gen_merged.len() * 2 <= gen_unmerged,
            "generated field merged to {} quads vs unmerged {gen_unmerged}",
            gen_merged.len(),
        );

        // Geometry buffers shrink proportionally and every vertex carries
        // the requested material flag (0 for vanilla, MAT_FLAG_CLOUD for
        // the hybrid path).
        let lighting = CloudLighting {
            top_rgb: [0.95, 0.96, 1.0],
            side_rgb: [0.78, 0.82, 0.9],
            bottom_rgb: [0.55, 0.58, 0.66],
            rim_warmth: 0.0,
        };
        let (verts, idx) =
            voxel_clouds_to_geometry_flagged(&cells, &lighting, MAT_FLAG_CLOUD);
        assert_eq!(verts.len(), merged.len() * 4);
        assert_eq!(idx.len(), merged.len() * 6);
        assert!(
            verts
                .iter()
                .all(|v| v.material_flags() == MAT_FLAG_CLOUD),
            "flagged clouds must tag every vertex MAT_FLAG_CLOUD",
        );
        let (vanilla_verts, _) = voxel_clouds_to_geometry(&cells, &lighting);
        assert_eq!(vanilla_verts.len(), verts.len());
        assert!(
            vanilla_verts.iter().all(|v| v.material_flags() == 0),
            "vanilla clouds must keep material flags 0",
        );
    }

    /// `ClientLevel.getCloudColor` (`fzf.h(F)` offsets 0-285) worked by hand at
    /// four clock angles plus the rain and thunder blends. Every expectation is
    /// the bytecode's own arithmetic, so a regression to a constant white deck
    /// (the pre-fix shape) or to the linear tick phase fails here.
    #[test]
    fn cloud_color_is_get_cloud_color_over_time_rain_and_thunder() {
        // Noon: `f3 = 1`, so every channel keeps `f3 * 0.9 + 0.1` == 1.
        let noon = vanilla_cloud_color(6_000, 0.0, 0.0);
        for channel in noon {
            assert!((channel - 1.0).abs() < 1.0e-6, "noon cloud {noon:?}");
        }
        // Midnight: `f3 = clamp(cos(0.5τ) * 2 + 0.5) = 0`, so the deck keeps
        // only the `0.1 / 0.1 / 0.15` floors — vanilla clouds go near-black.
        let midnight = vanilla_cloud_color(18_000, 0.0, 0.0);
        for (channel, expected) in midnight.iter().zip([0.10f32, 0.10, 0.15]) {
            assert!(
                (channel - expected).abs() < 1.0e-5,
                "midnight cloud {midnight:?} must be the vanilla floor"
            );
        }
        // Dawn and dusk share one elevation in vanilla's `timeOfDay`:
        // `f3 = cos(0.784518·τ)·2 + 0.5 = 0.930371`.
        for ticks in [0, 12_000] {
            let horizon = vanilla_cloud_color(ticks, 0.0, 0.0);
            let expected = [0.937_334f32, 0.937_334, 0.940_816];
            for (channel, expected) in horizon.iter().zip(expected) {
                assert!(
                    (channel - expected).abs() < 1.0e-5,
                    "tick {ticks} cloud {horizon:?} must match the horizon ramp"
                );
            }
        }
        // Full rain at noon: `k = 0.05`, `l = 0.6`, so every channel lands on
        // `1·0.05 + 0.6·0.95 = 0.62`.
        let overcast = vanilla_cloud_color(6_000, 1.0, 0.0);
        for channel in overcast {
            assert!((channel - 0.62).abs() < 1.0e-6, "rain blend {overcast:?}");
        }
        // Thunder then blends the *already rain-darkened* colour toward 20 %
        // of its own luminance: `0.62·0.05 + 0.124·0.95 = 0.1488`.
        let storm = vanilla_cloud_color(6_000, 1.0, 1.0);
        for channel in storm {
            assert!((channel - 0.1488).abs() < 1.0e-4, "thunder blend {storm:?}");
        }
        // Thunder alone is a distinct lane, not a rain alias.
        let thunder_only = vanilla_cloud_color(6_000, 0.0, 1.0);
        for channel in thunder_only {
            assert!((channel - 0.24).abs() < 1.0e-6, "thunder-only {thunder_only:?}");
        }
        // The retired deck ignored the clock outright.
        assert_ne!(vanilla_cloud_color(18_000, 0.0, 0.0), [1.0, 1.0, 1.0]);
    }

    /// The intermediate is the pass's own `rgba16float` storage target at the
    /// half-resolution the raymarch dispatches over — the pair
    /// `VOLUMETRIC_RAYMARCH_WGSL` writes and `VOLUMETRIC_BILATERAL_UPSAMPLE_WGSL`
    /// reads. A size or format mismatch here is a validation error at bind
    /// time, so it is pinned rather than inferred from the encode path.
    #[test]
    fn volumetric_scatter_target_is_halfres_rgba16float() {
        let Some(ctx) = crate::renderer::gpu_device_for_test(
            megu_client_mesh::RenderBackendPreference::Auto,
        ) else {
            return;
        };
        let pass = VolumetricLightPass::new(
            &ctx.device,
            128,
            64,
            wgpu::TextureFormat::Rgba16Float,
            ctx.pipeline_cache(),
        );
        assert_eq!(pass.half_size(), (64, 32));
        let scatter = pass.scatter_texture();
        assert_eq!(scatter.width(), 64);
        assert_eq!(scatter.height(), 32);
        assert_eq!(scatter.format(), wgpu::TextureFormat::Rgba16Float);
        assert_eq!(scatter.depth_or_array_layers(), 1);
        // Odd extents round up, so a 1px-wide viewport still marches 1px.
        let odd = VolumetricLightPass::new(
            &ctx.device,
            3,
            1,
            wgpu::TextureFormat::Rgba16Float,
            ctx.pipeline_cache(),
        );
        assert_eq!(odd.half_size(), (2, 1));
        assert_eq!(odd.scatter_texture().width(), 2);
    }
}

// ---------------------------------------------------------------------------
// W6 MeguNatural root-fix isolation & physical-response tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod megu_natural_atmosphere_tests {
    use super::*;

    const TICKS: u64 = 24_000;

    /// The author's ruling: the vanilla sky/fog channel is the kernel's own
    /// output, so it must be *bit-identical* to the kernel producer for the
    /// same input no matter what the Megu palette does. This is the "zero leak
    /// into `VisualStylePreset::Vanilla`" contract expressed against the
    /// authority, not against a frozen constant.
    #[test]
    fn vanilla_sky_channel_is_the_kernel_producer_bit_for_bit() {
        for ticks in [0u64, 1_300, 6_000, 11_999, 18_000, 23_999] {
            for rain in [0.0f32, 0.35, 1.0] {
                let input = VanillaAtmosphereInput {
                    time_of_day_ticks: ticks,
                    rain_strength: rain,
                    ..VanillaAtmosphereInput::default()
                };
                let state = resolve_vanilla_sky(input);
                let time_of_day = megu_kernel::vanilla_time_of_day(ticks as i64);
                let expected = megu_kernel::vanilla_sky_color(
                    input.biome_sky_rgb,
                    time_of_day,
                    input.rain_strength,
                    input.thunder_strength,
                    input.sky_flash_ticks,
                    0.0,
                );
                assert_eq!(
                    state.sky_rgb, expected,
                    "getSkyColor must stay the kernel producer at tick {ticks} rain {rain}",
                );
                assert_eq!(
                    state.fog_range,
                    megu_kernel::entity_interp::vanilla_fog_distances(
                        megu_kernel::entity_interp::VanillaFogKind::Air { thick_fog: false },
                        input.render_distance_blocks,
                    ),
                    "setupFog must stay the kernel producer at tick {ticks}",
                );
            }
        }
    }

    /// `setupFog` publishes a `FogShape` alongside the range, and the branch
    /// that resolves one resolves the other. This pins the per-medium shape
    /// the renderer transmits in `env.atmo.z`: ordinary air is vanilla's
    /// cylinder, and lava, powder snow, the Nether's thick fog, blindness and
    /// darkness keep the `FOG_SPHERE` seed (`ger$c.<init>` offsets 4-8,
    /// `fav.a`).
    #[test]
    fn fog_shape_is_published_per_medium_with_the_range() {
        use megu_kernel::entity_interp::VanillaFogShape::{Cylindrical, Spherical};

        let air = resolve_vanilla_sky(VanillaAtmosphereInput::default());
        // `rd - clamp(rd / 10, 4, 64) .. rd` at the 12-chunk default.
        assert!(
            (air.fog_range.0 - 172.8).abs() < 1.0e-3,
            "{:?}",
            air.fog_range
        );
        assert_eq!(air.fog_range.1, 192.0);
        assert_eq!(air.fog_shape, Cylindrical);
        assert_eq!(air.sky_fog_shape, Cylindrical);

        let nether = resolve_vanilla_sky(VanillaAtmosphereInput {
            dimension: VanillaDimension::Nether,
            ..VanillaAtmosphereInput::default()
        });
        assert_eq!(nether.fog_shape, Spherical, "thick fog keeps the seed");
        assert_eq!(nether.sky_fog_shape, Spherical);

        for (fog_override, label) in [
            (VanillaFogOverride::Lava, "lava"),
            (VanillaFogOverride::PowderSnow, "powder snow"),
            (
                VanillaFogOverride::Blindness {
                    ticks_remaining: 200,
                },
                "blindness",
            ),
            (
                VanillaFogOverride::Darkness {
                    ticks_remaining: 200,
                },
                "darkness",
            ),
        ] {
            let state = resolve_vanilla_sky(VanillaAtmosphereInput {
                fog_override,
                ..VanillaAtmosphereInput::default()
            });
            assert_eq!(state.fog_shape, Spherical, "{label} must stay spherical");
        }

        // Water is the one medium whose shape depends on the clamp: the
        // `CYLINDER` write lives inside `if (end > renderDistance)`, so a
        // view shorter than the `96 * vision * breathing` end is cylindrical
        // and a longer one is not.
        let underwater = resolve_vanilla_sky(VanillaAtmosphereInput {
            fog_override: VanillaFogOverride::Underwater {
                biome_tint: [0.1, 0.2, 0.3],
                depth_blocks: 0.0,
            },
            render_distance_blocks: 48.0,
            ..VanillaAtmosphereInput::default()
        });
        assert_eq!(underwater.fog_shape, Cylindrical);
        let deep_view = resolve_vanilla_sky(VanillaAtmosphereInput {
            fog_override: VanillaFogOverride::Underwater {
                biome_tint: [0.1, 0.2, 0.3],
                depth_blocks: 0.0,
            },
            render_distance_blocks: 192.0,
            ..VanillaAtmosphereInput::default()
        });
        assert_eq!(deep_view.fog_shape, Spherical);

        // The vocabulary wrapper and the kernel triple agree, and the range a
        // caller reads through the triple is the published one.
        for override_value in [
            VanillaFogOverride::None,
            VanillaFogOverride::Lava,
            VanillaFogOverride::PowderSnow,
            VanillaFogOverride::Underwater {
                biome_tint: [0.1, 0.2, 0.3],
                depth_blocks: 0.0,
            },
        ] {
            let (start, end, _shape) =
                vanilla_fog_params(VanillaDimension::Overworld, override_value, 1.0, 128.0);
            assert_eq!(
                (start, end),
                vanilla_fog_distances(VanillaDimension::Overworld, override_value, 1.0, 128.0),
                "{override_value:?}"
            );
        }
    }

    /// Night used to keep ~`0.83` of its noon magnitude because the palette was
    /// only hue-tinted; vanilla's own daylight weight hands midnight `0.0`, so
    /// the honest reading is a ~14x error. The gain is now anchored to that
    /// weight with a moonlit floor, which is both continuous and monotone
    /// across twilight.
    #[test]
    fn night_radiance_is_anchored_to_the_vanilla_daylight_weight() {
        assert_eq!(moonlit_radiance_gain(6_000), 1.0, "noon is full radiance");
        assert_eq!(
            moonlit_radiance_gain(18_000),
            MOONLIT_NIGHT_RADIANCE_FLOOR,
            "midnight sits exactly on the moonlit floor",
        );
        assert_eq!(vanilla_daylight_weight(18_000), 0.0, "vanilla midnight is dark");
        assert_eq!(vanilla_daylight_weight(6_000), 1.0, "vanilla noon is full");

        // Dusk keeps most of the day; the floor only bites at deep night.
        let dusk = moonlit_radiance_gain(12_000);
        assert!((0.9..1.0).contains(&dusk), "dusk radiance {dusk} must stay near daylight");

        // Ten ticks is 0.15 degrees: the gain may not step more than a couple
        // of percent, so no threshold can show up as a visible sky pop.
        let mut previous = moonlit_radiance_gain(0);
        for tick in (10..TICKS).step_by(10) {
            let gain = moonlit_radiance_gain(tick);
            assert!(gain.is_finite() && (0.0..=1.0).contains(&gain));
            assert!((gain - previous).abs() < 0.02, "radiance jumped at tick {tick}");
            previous = gain;
        }

        // End to end: the authored noon sky is untouched, midnight is dark.
        let noon = AtmosphereParams::default().with_time_of_day(6_000, 0.0);
        let midnight = AtmosphereParams::default().with_time_of_day(18_000, 0.0);
        assert!((noon.sky_zenith_rgb[0] - 0.30).abs() < 1.0e-6, "noon is untouched");
        for (night_channel, noon_channel) in midnight
            .sky_zenith_rgb
            .iter()
            .zip(noon.sky_zenith_rgb.iter())
        {
            let ratio = night_channel / noon_channel;
            assert!(
                (ratio - MOONLIT_NIGHT_RADIANCE_FLOOR).abs() < 0.25,
                "night ratio {ratio} must land near the moonlit floor",
            );
        }
        assert!(
            midnight.sky_zenith_rgb[0] < noon.sky_zenith_rgb[0] * 0.2,
            "the washed-out night is gone",
        );
        // Dusk still leans warm: the radiance multiply is a single scalar.
        let dusk_params = AtmosphereParams::default().with_time_of_day(12_000, 0.0);
        assert!(
            dusk_params.sky_horizon_rgb[0] > dusk_params.sky_horizon_rgb[2],
            "dusk must keep its warm red-over-blue rim",
        );
    }

    /// A sealed cave sees no sky. The rich channel now asks the shadow module's
    /// vanilla light-map ramp instead of carrying its own opinion, so a roofed
    /// cell cannot glow and cannot be sunlit.
    #[test]
    fn sealed_caves_lose_both_the_sun_and_the_sky_ambient() {
        let noon = AtmosphereParams::default().with_time_of_day(6_000, 0.0);
        let sealed = noon.apply_sky_light(0.0);
        assert_eq!(sealed.sun_intensity, 0.0, "sky_light == 0 kills the sun");
        assert_eq!(sealed.ambient_rgb, [0.0; 3], "sky_light == 0 kills sky ambient");
        // Sky and fog colour stay: a cave mouth still sees the same sky.
        assert_eq!(sealed.sky_zenith_rgb, noon.sky_zenith_rgb);
        assert_eq!(sealed.fog_rgb, noon.fog_rgb);

        // Open sky reproduces the input exactly.
        let open = noon.apply_sky_light(15.0);
        assert_eq!(open, noon.sanitized());

        // Monotone in between, and it *is* the shadow module's gate.
        let mut previous = -1.0f32;
        for level in 0..=15u8 {
            let gated = noon.apply_sky_light(f32::from(level));
            assert!(
                gated.sun_intensity >= previous,
                "the sun gate must not fall as sky_light rises (level {level})",
            );
            previous = gated.sun_intensity;
            assert!(
                gated.ambient_rgb.iter().all(|c| c.is_finite() && *c >= 0.0),
                "ambient must stay finite and non-negative at level {level}",
            );
        }
        assert_eq!(
            noon.apply_sky_light(9.0).sun_intensity,
            noon.sun_intensity
                * megu_client_mesh::builtin_shadow_wgsl::compute_direct_light_gate(9.0),
            "one authority: the shadow module owns the ramp",
        );

        // Hostile inputs fail closed to the sealed-cave answer.
        for hostile in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -4.0] {
            let gated = noon.apply_sky_light(hostile);
            assert_eq!(gated.sun_intensity, 0.0, "hostile sky_light {hostile} fails closed");
            assert_eq!(gated.ambient_rgb, [0.0; 3]);
        }
    }

    /// The Nether draws no sky dome and the End draws a cube instead of one, so
    /// no Overworld sky/sun enhancement may reach either dimension: their rich
    /// atmosphere must ignore the clock, the weather and the lightning lane.
    #[test]
    fn nether_and_end_ignore_overworld_sky_enhancements() {
        for dimension in [VanillaDimension::Nether, VanillaDimension::End] {
            let baseline = resolve_vanilla_sky(VanillaAtmosphereInput {
                dimension,
                ..VanillaAtmosphereInput::default()
            });
            assert_eq!(baseline.atmosphere.sun_intensity, 0.0, "no sun in that dimension");
            for (ticks, rain, snow, flash) in [
                (0u64, 0.0f32, 0.0f32, 0.0f32),
                (6_000, 1.0, 1.0, 1.0),
                (18_000, 0.0, 0.0, 1.0),
                (12_000, 0.9, 0.4, 0.6),
            ] {
                let moved = resolve_vanilla_sky(VanillaAtmosphereInput {
                    dimension,
                    time_of_day_ticks: ticks,
                    rain_strength: rain,
                    snow_strength: snow,
                    lightning_flash: flash,
                    ..VanillaAtmosphereInput::default()
                });
                assert_eq!(
                    moved.atmosphere, baseline.atmosphere,
                    "{dimension:?} rich atmosphere must not follow {ticks}/{rain}/{snow}/{flash}",
                );
                assert_eq!(moved.sky_kind, baseline.sky_kind);
            }
        }

        // Non-vacuous: the Overworld *does* respond to the same lanes.
        let noon = resolve_vanilla_sky(VanillaAtmosphereInput::default());
        let midnight = resolve_vanilla_sky(VanillaAtmosphereInput {
            time_of_day_ticks: 18_000,
            ..VanillaAtmosphereInput::default()
        });
        assert_ne!(noon.atmosphere.sky_zenith_rgb, midnight.atmosphere.sky_zenith_rgb);
        let flash = resolve_vanilla_sky(VanillaAtmosphereInput {
            lightning_flash: 1.0,
            ..VanillaAtmosphereInput::default()
        });
        assert!(
            flash.atmosphere.sky_zenith_rgb[0] > noon.atmosphere.sky_zenith_rgb[0],
            "an Overworld flash still lifts the sky",
        );
    }

    /// Physical sweep: every tick of the day, four rain levels and every cave
    /// depth must stay finite, non-negative and inside the linear-light bound.
    /// A single NaN or a negative albedo here paints a black or neon frame.
    #[test]
    fn megu_palette_stays_finite_bounded_and_linear_over_a_whole_day() {
        for tick in 0..TICKS {
            for rain in [0.0f32, 0.35, 0.75, 1.0] {
                let p = AtmosphereParams::default().with_time_of_day(tick, rain);
                for channel in p
                    .sky_zenith_rgb
                    .iter()
                    .chain(p.sky_horizon_rgb.iter())
                    .chain(p.fog_rgb.iter())
                    .chain(p.ambient_rgb.iter())
                {
                    assert!(
                        channel.is_finite() && *channel >= 0.0 && *channel <= 1.0 + 1.0e-6,
                        "tick {tick} rain {rain} produced {channel}",
                    );
                }
                assert!(
                    p.sun_intensity.is_finite()
                        && (0.0..=1.0 + 1.0e-6).contains(&p.sun_intensity),
                );
                assert!(p.depth_tint_rgb.iter().all(|c| *c > 0.0), "water stays physical");
                assert!((0.0..=1.0).contains(&p.depth_tint_strength));

                // Cave, night and dimension combinations must not resurrect a
                // channel the sweep above just bounded.
                let gated = p.apply_sky_light(0.0);
                assert_eq!(gated.sun_intensity, 0.0);
                assert_eq!(gated.ambient_rgb, [0.0; 3]);
            }
        }
    }

    /// `DimensionSpecialEffects.getSunriseColor` is a `[-0.4, 0.4]` window on
    /// `cos(tod · τ)`: dawn (tick 0) and dusk (tick 12000) sit inside it,
    /// noon and midnight outside. The End overrides the ramp to `null`;
    /// the Nether inherits the base implementation.
    #[test]
    fn vanilla_sunrise_color_windows_dawn_and_dusk_per_dimension() {
        use megu_kernel::vanilla_time_of_day;
        for (ticks, expect) in [(0u64, true), (6_000, false), (12_000, true), (18_000, false)] {
            let tod = vanilla_time_of_day(ticks as i64);
            let color = vanilla_sunrise_color(VanillaDimension::Overworld, tod);
            assert_eq!(color.is_some(), expect, "tick {ticks} tod {tod}");
            if let Some([r, g, b, a]) = color {
                assert!(r > 0.0 && g > 0.0 && b > 0.0 && a > 0.0);
                assert!(a <= 1.0);
            }
        }
        // EndEffects returns null at every tick; the Nether inherits the ramp.
        let dawn = vanilla_time_of_day(0);
        assert_eq!(vanilla_sunrise_color(VanillaDimension::End, dawn), None);
        assert!(vanilla_sunrise_color(VanillaDimension::Nether, dawn).is_some());
    }

    /// `geo.a(FF)` evaluated the way the bytecode does it: `g = Mth.cos(tod ·
    /// τ)` (offsets 3..12), `i = (g - (-0.0)) / 0.4 * 0.5 + 0.5` (34..48),
    /// `(i·0.3 + 0.7, i²·0.7 + 0.2, i²·0 + 0.2, alpha²)` (74..133). Vanilla's
    /// dawn/dusk therefore paints the bright end of the ramp; the mirrored
    /// cosine the producer used to run lands on `1 - i` instead, which is the
    /// negative control asserted below.
    #[test]
    fn vanilla_sunrise_ramp_matches_the_bytecode_offsets() {
        use megu_kernel::vanilla_time_of_day;

        let dawn_tod = vanilla_time_of_day(0);
        let dawn = vanilla_sunrise_color(VanillaDimension::Overworld, dawn_tod)
            .expect("tick 0 is inside the dawn window");
        // Reference evaluation at `tod = 0.78452`: `g = +0.21519`,
        // `i = 0.76898`, `alpha = 0.44498`.
        for (channel, expected) in dawn
            .iter()
            .zip([0.930_694_7f32, 0.613_933_74, 0.2, 0.444_981_5])
        {
            assert!(
                (channel - expected).abs() < 1.0e-5,
                "dawn ramp {dawn:?} drifted from the bytecode evaluation",
            );
        }
        // Dusk is the symmetric side of the same cosine window.
        let dusk = vanilla_sunrise_color(VanillaDimension::Overworld, vanilla_time_of_day(12_000))
            .expect("tick 12000 is inside the dusk window");
        for (a, b) in dawn.iter().zip(dusk.iter()) {
            assert!(
                (a - b).abs() < 1.0e-5,
                "dawn {dawn:?} and dusk {dusk:?} are mirror ticks",
            );
        }
        // Negative control: negating the cosine (`g -> -g`, i.e. `i -> 1 - i`)
        // is the ramp the retired implementation read, and the two colours are
        // far apart — which is why the window test above could not catch it.
        assert!(
            dawn[0] > 0.9 && dawn[1] > 0.6,
            "dawn is the bright end of the ramp: {dawn:?}",
        );
        let mirrored_red = (1.0 - 0.768_98_f32) * 0.3 + 0.7;
        assert!(
            (dawn[0] - mirrored_red).abs() > 0.15,
            "the mirrored ramp index is a different colour: {mirrored_red}",
        );
    }

    /// `FogRenderer.setupColor`'s medium overrides: lava stores
    /// `(0.6f, 0.1f, 0.0f)` (offsets 273..287) and powder snow
    /// `(0.623f, 0.734f, 0.785f)` (offsets 304..322 — the same triple it hands
    /// to `RenderSystem.clearColor`). The atmosphere palette publishes those
    /// constants, not a hand-mixed saturation of them.
    #[test]
    fn lava_and_powder_snow_fog_publish_the_setup_color_constants() {
        for (fog_override, expected) in [
            (VanillaFogOverride::Lava, [0.6f32, 0.1, 0.0]),
            (VanillaFogOverride::PowderSnow, [0.623, 0.734, 0.785]),
        ] {
            let state = resolve_vanilla_sky(VanillaAtmosphereInput {
                fog_override,
                ..VanillaAtmosphereInput::default()
            });
            assert_eq!(
                state.atmosphere.fog_rgb, expected,
                "{fog_override:?} paints the setupColor fog colour",
            );
        }
    }

    /// `FogRenderer.setupColor` blends the fog toward the sunrise colour only
    /// when `look · (sign(sin(sunAngle)), 0, 0) > 0`. At dawn the axis is
    /// `+X`; at dusk it flips to `-X`. A zero look vector — the default for
    /// callers without a camera — must leave the fog bit-identical.
    #[test]
    fn sunrise_fog_tint_follows_the_camera_look_axis() {
        let dawn = VanillaAtmosphereInput {
            time_of_day_ticks: 0,
            ..VanillaAtmosphereInput::default()
        };
        let noon = VanillaAtmosphereInput {
            time_of_day_ticks: 6_000,
            ..VanillaAtmosphereInput::default()
        };
        let toward = resolve_vanilla_sky(VanillaAtmosphereInput {
            camera_forward: [1.0, 0.0, 0.0],
            ..dawn
        });
        let away = resolve_vanilla_sky(VanillaAtmosphereInput {
            camera_forward: [-1.0, 0.0, 0.0],
            ..dawn
        });
        let unset = resolve_vanilla_sky(dawn);
        assert_eq!(
            unset.fog_rgb,
            resolve_vanilla_sky(VanillaAtmosphereInput {
                time_of_day_ticks: 0,
                camera_forward: [0.0; 3],
                ..VanillaAtmosphereInput::default()
            })
            .fog_rgb,
            "the default look vector keeps dawn fog untouched",
        );
        assert_ne!(
            toward.fog_rgb, unset.fog_rgb,
            "looking down the dawn axis must tint the fog",
        );
        assert_eq!(
            away.fog_rgb, unset.fog_rgb,
            "looking away from the dawn axis leaves the fog alone",
        );
        // Noon has no sunrise colour regardless of where the camera looks.
        let noon_toward = resolve_vanilla_sky(VanillaAtmosphereInput {
            camera_forward: [1.0, 0.0, 0.0],
            ..noon
        });
        assert_eq!(noon_toward.fog_rgb, resolve_vanilla_sky(noon).fog_rgb);
        // The End never tints, even at dawn looking down the axis.
        let end = resolve_vanilla_sky(VanillaAtmosphereInput {
            dimension: VanillaDimension::End,
            time_of_day_ticks: 0,
            camera_forward: [1.0, 0.0, 0.0],
            ..VanillaAtmosphereInput::default()
        });
        let end_plain = resolve_vanilla_sky(VanillaAtmosphereInput {
            dimension: VanillaDimension::End,
            time_of_day_ticks: 0,
            ..VanillaAtmosphereInput::default()
        });
        assert_eq!(end.fog_rgb, end_plain.fog_rgb);
    }

    /// `GameRenderer.getNightVisionScale` lifts the fog toward white inside
    /// `setupColor`; `0.0` — the default — must keep the colour bit-identical.
    #[test]
    fn night_vision_scale_lifts_fog_only_when_supplied() {
        let night = VanillaAtmosphereInput {
            time_of_day_ticks: 18_000,
            ..VanillaAtmosphereInput::default()
        };
        let plain = resolve_vanilla_sky(night);
        let lit = resolve_vanilla_sky(VanillaAtmosphereInput {
            night_vision_scale: 1.0,
            ..night
        });
        assert_eq!(plain.fog_rgb, resolve_vanilla_sky(VanillaAtmosphereInput {
            time_of_day_ticks: 18_000,
            night_vision_scale: 0.0,
            ..VanillaAtmosphereInput::default()
        }).fog_rgb, "inactive night vision is bit-identical");
        for (a, b) in lit.fog_rgb.iter().zip(plain.fog_rgb.iter()) {
            assert!(a >= b, "night vision lifts every channel: {lit:?} vs {plain:?}");
        }
        assert_ne!(
            lit.fog_rgb, plain.fog_rgb,
            "a supplied scale must actually lift the midnight fog",
        );
    }
}
