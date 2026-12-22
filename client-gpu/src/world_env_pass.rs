// SPDX-License-Identifier: LGPL-3.0-or-later
//! Standalone textured world-environment passes.
//!
//! These passes own their textures, pipelines and GPU buffers independently of
//! [`crate::renderer::GpuRenderer`]. Construction may upload or replace asset
//! pixels; steady-state `encode` calls only write into preallocated buffers.

use bytemuck::{Pod, Zeroable};
use megu_client_mesh::builtin_shadow_wgsl::compute_sun_direction;

use crate::Camera;
use crate::atmosphere::{CLOUD_RENDER_ALPHA, vanilla_cloud_color};
use crate::renderer::GameplayScreenOverlay;
use crate::vanilla_world_assets::{
    DecodedRgbaTexture, VanillaEnvTexture, VanillaMiscOverlay, VanillaWorldAssets,
    moon_phase_uv_rect,
};

/// Depth format expected by [`TexturedCelestialWeatherPass`].
pub const WORLD_ENV_PASS_DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// Dimension id for the Overworld in [`CelestialWeatherFrame`].
pub const DIMENSION_KIND_OVERWORLD: u32 = 0;
/// Dimension id for the Nether in [`CelestialWeatherFrame`].
pub const DIMENSION_KIND_NETHER: u32 = 1;
/// Dimension id for The End in [`CelestialWeatherFrame`].
pub const DIMENSION_KIND_END: u32 = 2;

const TEXTURE_SUN: f32 = 0.0;
const TEXTURE_MOON: f32 = 1.0;
const TEXTURE_CLOUDS: f32 = 2.0;
const TEXTURE_RAIN: f32 = 3.0;
const TEXTURE_SNOW: f32 = 4.0;
const TEXTURE_END_SKY: f32 = 5.0;

/// Synthetic texture index for a Vanilla star sprite (plain white, alpha
/// from `sky_params.x`).
const TEXTURE_STAR: f32 = 6.0;
/// Synthetic texture index for the sunrise/sunset horizon fan (plain white,
/// alpha per vertex).
const TEXTURE_SUNRISE: f32 = 7.0;
/// Synthetic texture index for the dark void plane
/// (`LevelRenderer.renderSky`'s `setShaderColor(0, 0, 0, 1)` black disc, drawn
/// through `buildSkyDisc`'s untextured `POSITION` buffer). The shader returns
/// opaque black and ignores the bound sheet.
const TEXTURE_VOID_PLANE: f32 = 8.0;

const END_FACE_COUNT: usize = 6;
const CLOUD_QUAD_COUNT: usize = 1;
/// World altitude of the Overworld cloud deck's bottom face.
///
/// Vanilla owner: `DimensionSpecialEffects$OverworldEffects.getCloudHeight()`
/// (`192.0F`) plus `renderClouds`'s `0.33F` render offset, i.e. the slab
/// `192.33 .. 196.33`. It is a *dimension* fact, never a camera fact: vanilla
/// translates the deck by `getCloudHeight() - camY` inside a camera-relative
/// pose, which is this same absolute world altitude in Megu's world-space pass.
/// Megu owner: [`vanilla_cloud_deck_plane`], the one place the deck's altitude
/// is decided.
pub(crate) const VANILLA_CLOUD_HEIGHT: f32 = 192.33;
const CLOUD_EXTENT: f32 = 512.0;
/// Vanilla `LevelRenderer.renderSnowAndRain` half-window in chunks when
/// `Minecraft.useFancyGraphics()` is on: `l = 10` → `21 × 21` columns.
///
/// Bytecode (`gex.a(Lgey;FDDD)V`, pinned 1.21.1 client jar, offsets 71-82).
pub const PRECIPITATION_COLUMN_RADIUS_FANCY: i32 = 10;
/// Vanilla column half-window with Fast graphics: `l = 5` → `11 × 11` columns.
pub const PRECIPITATION_COLUMN_RADIUS_FAST: i32 = 5;
/// Edge length of the largest Vanilla column window (`2 * l + 1`).
const PRECIPITATION_COLUMN_WINDOW_EDGE: i32 = 2 * PRECIPITATION_COLUMN_RADIUS_FANCY + 1;
/// One quad slot per column of the largest Vanilla window (`21 × 21 = 441`).
/// Vanilla emits at most one quad per column, and only for `Rain`/`Snow`
/// columns that are not fully occluded.
pub const PRECIPITATION_COLUMN_QUAD_CAPACITY: usize =
    (PRECIPITATION_COLUMN_WINDOW_EDGE * PRECIPITATION_COLUMN_WINDOW_EDGE) as usize;

/// Vanilla's game clock runs 20 ticks per second.
const VANILLA_TICKS_PER_SECOND: f32 = 20.0;
// The constants below are the *formula* constants of
// `LevelRenderer.renderSnowAndRain`, read from the pinned 1.21.1 bytecode (each
// one cites its `gex.a` offset). They are algorithm, not content: no block, item,
// biome or asset list is encoded here, and the per-column facts they operate on
// arrive as data through [`PrecipitationColumn`]. Extractor debt: lane A5 owns
// `tools/vanilla_graphics_facts.py` → `assets/vanilla_graphics_facts_1211.json`,
// which must start emitting this `renderSnowAndRain` window/streak block so these
// literals can be loaded with provenance instead of restated.
/// Vanilla rain streak base length: `3.0f + random.nextFloat()`
/// (`gex.a` offset 475-486).
const VANILLA_RAIN_STREAK_BASE: f32 = 3.0;
/// Vanilla rain streak scroll scale: `-((ticks & 131071) + phase + partial)
/// / 32.0f * streak`, wrapped with `% 32.0f` (`gex.a` offsets 488-512).
const VANILLA_RAIN_SCROLL_SCALE: f32 = 32.0;
/// Vanilla snow scroll scale: `-((ticks & 511) + partial) / 512.0f`
/// (`gex.a` offsets 944-958).
const VANILLA_SNOW_SCROLL_SCALE: f32 = 512.0;
/// Vanilla per-column texture-V scale: `(float)y * 0.25f` (`gex.a` offsets
/// 639-645 and 1187-1193).
const VANILLA_PRECIPITATION_UV_SCALE: f32 = 0.25;
/// Vanilla rain distance falloff: `0.5f + (1 - f * f) * 0.5f`
/// (`gex.a` offsets 558-575).
const VANILLA_RAIN_DISTANCE_ALPHA_SCALE: f32 = 0.5;
/// Vanilla snow distance falloff: `0.5f + (1 - f * f) * 0.3f`
/// (`gex.a` offsets 1060-1077).
const VANILLA_SNOW_DISTANCE_ALPHA_SCALE: f32 = 0.3;
/// `ticks & 131071` in the rain scroll phase (`gex.a` offset 426-434).
const VANILLA_RAIN_TICK_MASK: i32 = (1 << 17) - 1;
/// `ticks & 511` in the snow scroll phase (`gex.a` offset 944-951).
const VANILLA_SNOW_TICK_MASK: i32 = (1 << 9) - 1;
/// `(...) & 255` in the rain streak phase (`gex.a` offset 469-473).
const VANILLA_RAIN_PHASE_MASK: i32 = 255;

const CELESTIAL_QUAD_COUNT: usize = 2;
/// Vanilla's horizon fan is 16 triangles: one quad slot per segment, the
/// second triangle of each slot degenerate.
const SUNRISE_QUAD_COUNT: usize = SUNRISE_FAN_SEGMENTS;
/// `LevelRenderer.buildSkyDisc` (`gex` `private static fbh a(fbk,float)`,
/// offsets 32-83) is a `TRIANGLE_FAN`: the disc centre followed by nine rim
/// points at `i = -180, -135, … , 180` degrees, i.e. **eight** triangles. Each
/// one occupies its own quad slot with the second triangle degenerate, exactly
/// like [`SUNRISE_QUAD_COUNT`], so it can share the pass's static index buffer.
const VOID_PLANE_QUAD_COUNT: usize = 8;
const TOTAL_QUAD_COUNT: usize = END_FACE_COUNT
    + CLOUD_QUAD_COUNT
    + PRECIPITATION_COLUMN_QUAD_CAPACITY
    + CELESTIAL_QUAD_COUNT
    + SUNRISE_QUAD_COUNT
    + VOID_PLANE_QUAD_COUNT;
const TOTAL_VERTEX_COUNT: usize = TOTAL_QUAD_COUNT * 4;
const TOTAL_INDEX_COUNT: usize = TOTAL_QUAD_COUNT * 6;

/// Radius of vanilla's celestial plane: `LevelRenderer.renderSky` builds both
/// quads at frame `y = ±100.0f` (`gex.a(Matrix4f,Matrix4f,float,Camera,boolean,
/// Runnable)`, javap offsets 640/663/686/709).
///
/// The four `renderSky`/`buildClouds` literals below are the *geometry* of the
/// vanilla sky, so they are algorithm-shaped, but they are still jar facts.
/// Extractor debt: `tools/vanilla_graphics_facts.py` must emit a `sky` section
/// (celestial radius, both quad half extents, the four cloud face shades) into
/// `assets/vanilla_graphics_facts_1211.json` so these load with provenance
/// instead of being restated; lane GFX-F owns that extractor.
pub const VANILLA_CELESTIAL_RADIUS: f32 = 100.0;
/// Sun quad half extent: `ldc_w 30.0f` (`renderSky` offset 600), corners
/// `(±30, +100, ±30)`.
pub const VANILLA_SUN_QUAD_HALF_SIZE: f32 = 30.0;
/// Moon quad half extent: `ldc_w 20.0f` (offset 733), corners
/// `(±20, -100, ±20)`.
pub const VANILLA_MOON_QUAD_HALF_SIZE: f32 = 20.0;
/// `buildClouds`' face shade for the slab's `+Y` face (offsets 585-596 use the
/// `getCloudColor` result verbatim).
pub const VANILLA_CLOUD_SHADE_TOP: f32 = 1.0;
/// `buildClouds`' face shade for both `±X` faces (`f19..f21 = colour * 0.9f`,
/// offsets 69-91).
pub const VANILLA_CLOUD_SHADE_X: f32 = 0.9;
/// `buildClouds`' face shade for both `±Z` faces (`f25..f27 = colour * 0.8f`,
/// offsets 117-139).
pub const VANILLA_CLOUD_SHADE_Z: f32 = 0.8;
/// `buildClouds`' face shade for the slab's `-Y` face (`f22..f24 =
/// colour * 0.7f`, offsets 93-115).
pub const VANILLA_CLOUD_SHADE_BOTTOM: f32 = 0.7;
/// Vanilla `end_sky.png` tiles 16 times across each cube face.
pub const END_SKY_TILES: f32 = 16.0;
/// Vanilla The End sky darkening tint, `0x282828` = `40 / 255` per channel.
pub const END_SKY_TINT: f32 = 40.0 / 255.0;
/// Vanilla's End sky cube is a fixed `±100` box around the camera.
pub const VANILLA_END_SKY_EXTENT: f32 = 100.0;

// ---------------------------------------------------------------------------
// Vanilla dark void plane (`LevelRenderer.renderSky`'s dark-sky disc)
// ---------------------------------------------------------------------------

/// The `y` `buildSkyDisc` bakes into the dark-sky mesh:
/// `renderSky` (`gex.a(org.joml.Matrix4f, org.joml.Matrix4f, float, ffy,
/// boolean, java.lang.Runnable)`, offset 1088-1093) draws the prebuilt
/// `LevelRenderer.DARK_SKY` buffer, and that buffer is built once as
/// `buildSkyDisc(tessellator, -16.0f)`.
pub const VANILLA_DARK_SKY_DISC_Y: f32 = -16.0;
/// `renderSky`'s `poseStack.translate(0.0, 12.0, 0.0)` before the dark-sky
/// draw (offsets 1067-1074), so the disc lands at
/// `camera.y + 12 - 16 = camera.y - 4`.
pub const VANILLA_DARK_SKY_TRANSLATE_Y: f32 = 12.0;
/// `buildSkyDisc`'s rim radius (`ldc 512.0f`, offsets 8-10 and 59-72).
pub const VANILLA_DARK_SKY_RADIUS: f32 = 512.0;
/// `buildSkyDisc`'s rim step: `for (i = -180; i <= 180; i += 45)` — nine rim
/// points, hence eight fan triangles (`VOID_PLANE_QUAD_COUNT`).
pub const VANILLA_DARK_SKY_RIM_STEP_DEG: i32 = 45;

/// `DimensionSpecialEffects.getHorizonHeight(LevelHeightAccessor)` for the
/// Overworld effects (`geo`'s `getHorizonHeight`, `ldc2_w 63.0`): sea level.
///
/// The base class returns `0.0`, which is why the Nether and The End (both of
/// which also draw their own sky, or none) take
/// [`VANILLA_DEFAULT_HORIZON_HEIGHT`] instead. Extractor debt: lane GFX-F's
/// `tools/vanilla_graphics_facts.py` should emit this per-dimension pair so it
/// loads with provenance instead of being restated.
pub const VANILLA_OVERWORLD_HORIZON_HEIGHT: f32 = 63.0;
/// `DimensionSpecialEffects.getHorizonHeight`'s base-class return.
pub const VANILLA_DEFAULT_HORIZON_HEIGHT: f32 = 0.0;

/// `ClientLevel.getHorizonHeight` from the dimension id this module already
/// distinguishes: the Overworld reports sea level, every other dimension the
/// base-class zero.
pub fn vanilla_horizon_height(dimension_kind: u32) -> f32 {
    if dimension_kind == DIMENSION_KIND_OVERWORLD {
        VANILLA_OVERWORLD_HORIZON_HEIGHT
    } else {
        VANILLA_DEFAULT_HORIZON_HEIGHT
    }
}

/// `renderSky`'s dark-sky gate: `camera.y - level.getHorizonHeight(level) < 0`.
///
/// Vanilla only paints the black disc once the eye is *below* the dimension's
/// horizon (a player in the void), so an ordinary frame emits nothing. `None`
/// means the caller did not supply a horizon height; the gate then stays shut
/// and [`CelestialWeatherDrawStats::void_plane_quads`] reports `0`.
pub fn vanilla_void_plane_visible(camera_y: f32, horizon_height: Option<f32>) -> bool {
    let Some(horizon) = horizon_height.filter(|height| height.is_finite()) else {
        return false;
    };
    camera_y.is_finite() && camera_y - horizon < 0.0
}


/// Vanilla `SkyRenderer` star count: 1500 candidates from
/// `RandomSource.create(10842L)`, minus the ones that fail the
/// inside-the-unit-sphere rejection.
pub const VANILLA_STAR_COUNT: usize = 1500;
/// Seed of the deterministic star field.
pub const VANILLA_STAR_SEED: u64 = 10842;
/// Star sphere radius in blocks.
pub const VANILLA_STAR_RADIUS: f32 = 100.0;
/// Smallest star half size (`0.15 + rnd * 0.1` spans this plus the jitter).
pub const VANILLA_STAR_SIZE_BASE: f32 = 0.15;
/// Star half-size jitter added to [`VANILLA_STAR_SIZE_BASE`].
pub const VANILLA_STAR_SIZE_JITTER: f32 = 0.1;

/// Vanilla sunrise/sunset fan segments.
pub const SUNRISE_FAN_SEGMENTS: usize = 16;
/// Horizon fan radius (`sin/cos * 120`).
pub const SUNRISE_FAN_RADIUS: f32 = 120.0;
/// Horizon fan bulge (`-cos * 40 * alpha`).
pub const SUNRISE_FAN_DEPTH: f32 = 40.0;
/// Centre height of the horizon fan.
pub const SUNRISE_FAN_CENTRE_HEIGHT: f32 = 100.0;

/// WGSL for the textured celestial/weather pass. Every environment texture is
/// sampled unconditionally and the per-primitive texture index selects the
/// result, keeping derivative-using texture lookups in uniform control flow.
pub const CELESTIAL_WEATHER_WGSL: &str = megu_client_mesh::wgsl_with_srgb_decode!(r#"
struct EnvironmentUniform {
    view_proj: mat4x4<f32>,
    // `xyz` = camera position, `w` = cloud fade range.
    camera_cloud_range: vec4<f32>,
    // `x` = star brightness, `y` = sunrise/sunset glow, `z` = End sky tint,
    // `w` = star-field spin: vanilla's `getTimeOfDay · τ` (radians).
    sky_params: vec4<f32>,
    // `xyz` = current Vanilla sRGB sky color (`ClientLevel.getSkyColor`),
    // used to compute the exact linear-space additive delta for sun/moon/stars
    // that reproduces Vanilla's `GL_RGBA8` sRGB additive blend.
    sky_rgb: vec4<f32>,
};

@group(0) @binding(0) var<uniform> environment: EnvironmentUniform;
@group(0) @binding(1) var sun_texture: texture_2d<f32>;
@group(0) @binding(2) var moon_texture: texture_2d<f32>;
@group(0) @binding(3) var clouds_texture: texture_2d<f32>;
@group(0) @binding(4) var rain_texture: texture_2d<f32>;
@group(0) @binding(5) var snow_texture: texture_2d<f32>;
@group(0) @binding(6) var end_sky_texture: texture_2d<f32>;
@group(0) @binding(7) var environment_sampler: sampler;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) alpha: f32,
    @location(3) world_position: vec3<f32>,
    @location(2) @interpolate(flat) texture_index: u32,
    // Precipitation columns carry the lightmap sample of their own column;
    // every other primitive carries white.
    @location(4) tint: vec3<f32>,
};

@vertex
fn vs_main(
    @location(0) position: vec4<f32>,
    @location(1) data: vec4<f32>,
    @location(2) tint: vec4<f32>,
) -> VertexOutput {
    var out: VertexOutput;
    let texture_index = u32(round(data.z));
    var world = position.xyz;
    // Vanilla `LevelRenderer.renderSky` draws one static star buffer inside its
    // celestial pose: `R_yp(-90°)` first, then `R_xp(getTimeOfDay · 360°)`
    // (javap offsets 549-562 and 565-587), so a star at `p` lands at
    // `(-(p.y·s + p.z·c), p.y·c - p.z·s, p.x)` where `(s, c)` is the sine and
    // cosine of that angle. Reproducing both halves matters: the yaw is what
    // puts the field the right way round and the `timeOfDay` clock is what
    // makes the spin match the sun rather than the raw tick counter.
    if (texture_index == 6u) {
        let angle = environment.sky_params.w;
        let sin_angle = sin(angle);
        let cos_angle = cos(angle);
        let rotated = vec3<f32>(
            -(world.y * sin_angle + world.z * cos_angle),
            world.y * cos_angle - world.z * sin_angle,
            world.x,
        );
        world = environment.camera_cloud_range.xyz + rotated;
    }
    out.position = environment.view_proj * vec4<f32>(world, 1.0);
    // `LevelRenderer.renderSky` draws all sky-dome primitives (sun, moon,
    // End sky, stars, sunrise/sunset fan, dark void plane) behind all world
    // geometry (depthMask false before terrain); pinning them to the far plane
    // keeps `LessEqual` painting only untouched sky pixels so stars (>100
    // blocks) and sun/moon (>384 blocks) never draw in front of distant terrain.
    if (texture_index == 0u
        || texture_index == 1u
        || texture_index == 5u
        || texture_index == 6u
        || texture_index == 7u
        || texture_index == 8u)
    {
        out.position.z = out.position.w;
    }
    out.world_position = world;
    out.uv = data.xy;
    out.alpha = clamp(data.w, 0.0, 1.0);
    out.texture_index = texture_index;
    out.tint = tint.rgb;
    return out;
}

// Vanilla composites every primitive of this pass into a `GL_RGBA8`
// framebuffer, so the factors it multiplies a sprite with — `getCloudColor`,
// the `buildClouds` face shade, `renderEndSky`'s `setShaderColor` and
// `getSunriseColor` — are *display-space* (sRGB-encoded) byte values. This
// pass samples its sprites through `Rgba8UnormSrgb` views, so `texture.rgb`
// is already linear light and the render target re-encodes on store, which
// means a display-space factor has to be decoded once before it can scale
// linear light. Reproducing the byte-space product exactly needs
// `linear(c · t)`, and the sRGB EOTF is multiplicative everywhere above its
// linear toe (`linear(c · t) = linear(c) · linear(t)`), which is the whole
// range `getCloudColor` and the cloud shades produce; without the decode a
// midnight deck tint of `0.07` writes byte `74` instead of vanilla's `18`.
fn display_tint_to_linear(tint: vec3<f32>) -> vec3<f32> {
    return srgb_to_linear_rgb(clamp(tint, vec3<f32>(0.0), vec3<f32>(1.0)));
}

// Scalar form for a `setShaderColor` factor that arrives in the uniform
// rather than in the per-vertex tint lane (the End sky's `0x282828`).
fn display_scale_to_linear(scale: f32) -> f32 {
    return srgb_to_linear_rgb(vec3<f32>(clamp(scale, 0.0, 1.0))).x;
}

@fragment
fn fs_main(input: VertexOutput) -> @location(0) vec4<f32> {
    let sun = textureSample(sun_texture, environment_sampler, input.uv);
    let moon = textureSample(moon_texture, environment_sampler, input.uv);
    let clouds = textureSample(clouds_texture, environment_sampler, input.uv);
    let rain = textureSample(rain_texture, environment_sampler, input.uv);
    let snow = textureSample(snow_texture, environment_sampler, input.uv);
    let end_sky = textureSample(end_sky_texture, environment_sampler, input.uv);

    var color = sun;
    var opacity = input.alpha;
    // Precipitation columns carry the light map sample of their own column,
    // which is already linear light; the cloud deck, the End sky and the
    // sunrise fan carry vanilla display-space factors and are decoded below.
    var tint = input.tint;
    if (input.texture_index == 1u) {
        color = moon;
    }
    if (input.texture_index == 2u) {
        color = clouds;
        // `ClientLevel.getCloudColor · buildClouds`' bottom-face shade.
        tint = display_tint_to_linear(tint);
        let distance_to_camera = distance(input.world_position, environment.camera_cloud_range.xyz);
        let range = environment.camera_cloud_range.w;
        opacity *= 1.0 - smoothstep(range * 0.75, range, distance_to_camera);
    }
    if (input.texture_index == 3u) {
        color = rain;
    }
    if (input.texture_index == 4u) {
        color = snow;
    }
    if (input.texture_index == 5u) {
        // Vanilla tints the tiled End sky by `0x282828` (40/255 per channel)
        // through `setShaderColor`, i.e. in display space.
        color = vec4<f32>(
            end_sky.rgb * display_scale_to_linear(environment.sky_params.z),
            end_sky.a,
        );
    }
    // Sun (0) and Moon (1) are uploaded as `Rgba8Unorm` (raw sRGB bytes) and
    // blended additively over the sky. Vanilla's `GL_RGBA8` additive blend
    // (`SRC_ALPHA, ONE`) computes `min(1, sky_srgb + src_srgb * a)` in sRGB;
    // on a linear sRGB target we emit the exact linear increment
    // `srgb_to_linear(min(1, base + add)) - srgb_to_linear(base)` with alpha 1
    // so soft glow halos (like `sun.png`'s outer skirt) are never gamma-crushed.
    if (input.texture_index == 0u || input.texture_index == 1u) {
        let base_srgb = clamp(environment.sky_rgb.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
        let add_srgb = color.rgb * clamp(color.a * opacity, 0.0, 1.0);
        let delta_lin = srgb_to_linear_rgb(min(base_srgb + add_srgb, vec3<f32>(1.0)))
            - srgb_to_linear_rgb(base_srgb);
        return vec4<f32>(max(delta_lin, vec3<f32>(0.0)), 1.0);
    }
    if (input.texture_index == 6u) {
        // Vanilla `LevelRenderer.renderSky`: `setShaderColor(f, f, f, f)` with
        // `SRC_ALPHA, ONE` adds `f * f` in sRGB (`0.25` = 64/255 at midnight).
        let f = clamp(environment.sky_params.x, 0.0, 1.0);
        let base_srgb = clamp(environment.sky_rgb.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
        let add_srgb = vec3<f32>(f * f);
        let delta_lin = srgb_to_linear_rgb(min(base_srgb + add_srgb, vec3<f32>(1.0)))
            - srgb_to_linear_rgb(base_srgb);
        return vec4<f32>(max(delta_lin, vec3<f32>(0.0)), 1.0);
    }
    if (input.texture_index == 7u) {
        // The sunrise/sunset horizon fan: `input.tint` carries
        // `vanilla_sunrise_color` RGB and `opacity` carries per-vertex alpha.
        // `getSunriseColor` is a display-space colour vanilla draws with
        // `setShaderColor`, so the fan decodes it like the cloud deck.
        tint = display_tint_to_linear(tint);
        color = vec4<f32>(1.0, 1.0, 1.0, 1.0);
    }
    if (input.texture_index == 8u) {
        // Vanilla's dark void plane: `setShaderColor(0, 0, 0, 1)` over
        // `buildSkyDisc`'s untextured disc, i.e. opaque black.
        color = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    // `color.rgb` is the sprite colour; `tint` is the per-vertex lane — the
    // linear light map sample for precipitation, the decoded Vanilla
    // display-space factor for the cloud deck, End sky and sunrise fan.
    return vec4<f32>(color.rgb * tint, clamp(color.a * opacity, 0.0, 1.0));
}
"#);

/// WGSL for the textured full-screen gameplay overlay pass.
///
/// The overlay sprites are uploaded as `Rgba8Unorm` (see the texture creation
/// further down this module) because two of them are *masks*, not colours:
/// vanilla reads `vignette.png`'s red channel as a multiplicative darkening and
/// `nausea.png`'s red channel as an additive weight, both straight off a gamma
/// PNG. Flipping the textures to `Rgba8UnormSrgb` would decode those masks and
/// silently change their strength. So the format stays, and the *colour* lanes
/// (`underwater`, `pumpkin`, `powder_snow`, `spyglass`) are decoded here instead
/// — they feed `overlay_mix` against a linear frame.
pub const TEXTURED_OVERLAY_WGSL: &str = megu_client_mesh::wgsl_with_srgb_decode!(r#"
// `effects_a`: hurt, fire, underwater, (reserved: portal-alpha, deferred).
// `effects_b`: freezing, pumpkin, vignette darkening, spyglass.
// `screen`: width, height, time, confusion intensity.
struct OverlayUniform {
    effects_a: vec4<f32>,
    effects_b: vec4<f32>,
    screen: vec4<f32>,
};

@group(0) @binding(0) var<uniform> overlay: OverlayUniform;
@group(0) @binding(1) var underwater_texture: texture_2d<f32>;
@group(0) @binding(2) var pumpkin_texture: texture_2d<f32>;
@group(0) @binding(3) var powder_snow_texture: texture_2d<f32>;
@group(0) @binding(4) var nausea_texture: texture_2d<f32>;
@group(0) @binding(5) var vignette_texture: texture_2d<f32>;
@group(0) @binding(6) var spyglass_texture: texture_2d<f32>;
@group(0) @binding(7) var overlay_sampler: sampler;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vertex_index: u32) -> VertexOutput {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    var uvs = array<vec2<f32>, 3>(
        vec2<f32>(0.0, 1.0),
        vec2<f32>(2.0, 1.0),
        vec2<f32>(0.0, -1.0),
    );
    var out: VertexOutput;
    out.position = vec4<f32>(positions[vertex_index], 0.0, 1.0);
    out.uv = uvs[vertex_index];
    return out;
}

fn overlay_mix(base: vec4<f32>, rgb: vec3<f32>, amount: f32) -> vec4<f32> {
    let src_alpha = clamp(amount, 0.0, 1.0);
    let out_alpha = src_alpha + base.a * (1.0 - src_alpha);
    if (out_alpha <= 0.0) {
        return vec4<f32>(0.0);
    }
    let out_rgb = (rgb * src_alpha + base.rgb * base.a * (1.0 - src_alpha)) / out_alpha;
    return vec4<f32>(out_rgb, out_alpha);
}

@fragment
fn fs_main(input: VertexOutput) -> @location(0) vec4<f32> {
    let uv = clamp(input.uv, vec2<f32>(0.0), vec2<f32>(1.0));
    let centered = uv * 2.0 - vec2<f32>(1.0);
    let time = overlay.screen.z;
    let aspect = overlay.screen.x / max(overlay.screen.y, 1.0);

    let water_uv = vec2<f32>(
        uv.x * aspect * 4.0 + time * 0.018,
        uv.y * 4.0 - time * 0.032,
    );
    let underwater = textureSample(underwater_texture, overlay_sampler, water_uv);
    let pumpkin = textureSample(pumpkin_texture, overlay_sampler, uv);
    let powder_snow = textureSample(powder_snow_texture, overlay_sampler, uv);
    // Colour lanes: gamma PNG bytes lifted into linear light once, here.
    let underwater_rgb = srgb_to_linear_rgb(underwater.rgb);
    let pumpkin_rgb = srgb_to_linear_rgb(pumpkin.rgb);
    let powder_snow_rgb = srgb_to_linear_rgb(powder_snow.rgb);

    // Vanilla order inside one frame: `ScreenEffectRenderer` draws water then
    // fire in the world pass, `GameRenderer.renderConfusionOverlay` follows with
    // an additive green nausea blit, and only then does `Gui.renderCameraOverlays`
    // darken the frame with the vignette (and paint the pumpkin/powder-snow/
    // portal blits on top of it).
    var color = vec4<f32>(0.0);
    color = overlay_mix(
        color,
        underwater_rgb,
        underwater.a * overlay.effects_a.z * 0.82,
    );

    let fire_band = 1.0 - smoothstep(0.02, 0.46, 1.0 - uv.y);
    let fire_wave = 0.62
        + 0.24 * sin(uv.x * 39.0 + time * 6.2)
        + 0.14 * sin(uv.x * 17.0 - time * 3.7);
    let fire_mask = clamp(fire_band * fire_wave, 0.0, 1.0) * overlay.effects_a.y;
    color = overlay_mix(
        color,
        vec3<f32>(1.0, 0.24 + 0.42 * fire_mask, 0.015),
        fire_mask * 0.86,
    );

    // `GameRenderer.renderConfusionOverlay`: the nausea sprite is magnified
    // about the screen centre by `Mth.lerp(intensity, 2.0, 1.0)` and added with
    // `blendFuncSeparate(ONE, ONE, ONE, ONE)` at `setColor(0.2, 0.4, 0.2) *
    // intensity`. The sprite is vanilla's greyscale `misc/nausea.png`, so its
    // single channel is the additive weight. Vanilla's destination alpha
    // saturates under ONE/ONE; the composited frame stays opaque here.
    let confusion = clamp(overlay.screen.w, 0.0, 1.0);
    if confusion > 0.0 {
        let confusion_scale = max(2.0 - confusion, 0.0001);
        let confusion_uv = clamp(
            centered / confusion_scale * 0.5 + vec2<f32>(0.5),
            vec2<f32>(0.0),
            vec2<f32>(1.0),
        );
        let nausea = textureSample(nausea_texture, overlay_sampler, confusion_uv);
        // `nausea.r` is a coverage weight, not a colour: raw, never decoded.
        color = vec4<f32>(
            color.rgb + nausea.r * vec3<f32>(0.2, 0.4, 0.2) * confusion,
            color.a,
        );
    }

    // `Gui.renderVignette` blends with
    // `blendFuncSeparate(ZERO, ONE_MINUS_SRC_COLOR, ONE, ZERO)`, so the frame is
    // scaled by `1 - texel * vignetteBrightness`: a multiplication, not an
    // alpha-over tint. vignette.png is greyscale with white edges, so `1 - a`
    // on the sampled red channel * brightness is the whole effect.
    let vignette = textureSample(vignette_texture, overlay_sampler, uv);
    // `vignette.r` is a darkening weight, not a colour: raw, never decoded.
    let darkening = clamp(vignette.r * overlay.effects_b.z, 0.0, 1.0);
    color = vec4<f32>(color.rgb * (1.0 - darkening), color.a);

    // The Nether-portal overlay is not drawn: its alpha needs `PortalProcessor`
    // state and its sprite is the nether-portal particle icon, neither of which
    // the session carries yet (audit OVL-2). Everything below is the ordinary
    // camera-overlay order.
    color = overlay_mix(
        color,
        powder_snow_rgb,
        powder_snow.a * overlay.effects_b.x,
    );
    color = overlay_mix(
        color,
        pumpkin_rgb,
        pumpkin.a * overlay.effects_b.y,
    );

    let edge = max(abs(centered.x), abs(centered.y));
    let hurt_mask = smoothstep(0.68, 0.73, edge) * overlay.effects_a.x;
    color = overlay_mix(color, vec3<f32>(0.92, 0.015, 0.005), hurt_mask * 0.72);

    // Fit the square spyglass texture into the largest centered square that
    // fits the viewport. Everything outside that square is an opaque black
    // bar; there is intentionally no global alpha cap on the final overlay.
    let square_half = vec2<f32>(
        min(overlay.screen.y, overlay.screen.x) / max(overlay.screen.x, 1.0),
        min(overlay.screen.y, overlay.screen.x) / max(overlay.screen.y, 1.0),
    ) * 0.5;
    let inside_square = abs(centered.x) <= square_half.x * 2.0
        && abs(centered.y) <= square_half.y * 2.0;
    let scope_active = overlay.effects_b.w > 0.0;
    if scope_active && !inside_square {
        color = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    } else if scope_active {
        let scope_uv = vec2<f32>(
            centered.x / max(square_half.x * 2.0, 0.0001) * 0.5 + 0.5,
            centered.y / max(square_half.y * 2.0, 0.0001) * 0.5 + 0.5,
        );
        let scoped = textureSample(spyglass_texture, overlay_sampler, scope_uv);
        color = overlay_mix(
            color,
            srgb_to_linear_rgb(scoped.rgb),
            scoped.a * overlay.effects_b.w,
        );
    }

    return vec4<f32>(color.rgb, clamp(color.a, 0.0, 1.0));
}
"#);

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct EnvironmentUniform {
    view_proj: [[f32; 4]; 4],
    camera_cloud_range: [f32; 4],
    sky_params: [f32; 4],
    sky_rgb: [f32; 4],
}

/// Uniform payload for [`TEXTURED_OVERLAY_WGSL`]: `effects_a` is hurt, fire,
/// underwater and the reserved (deferred) portal alpha, `effects_b` is
/// freezing, pumpkin, vignette darkening and spyglass, and `screen` is
/// `(width, height, time_secs, confusion_intensity)`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct OverlayUniform {
    effects_a: [f32; 4],
    effects_b: [f32; 4],
    screen: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct WeatherVertex {
    position: [f32; 4],
    data: [f32; 4],
    /// Per-vertex linear light tint. Vanilla's particle shader samples the
    /// lightmap with the per-vertex `.light(...)` value; the only primitive
    /// that varies it is the precipitation column, which carries its column's
    /// lightmap sample from [`PrecipitationColumn::light_rgb`].
    tint: [f32; 4],
}

const ZERO_VERTEX: WeatherVertex = WeatherVertex {
    position: [0.0; 4],
    data: [0.0; 4],
    tint: [1.0; 4],
};

const WEATHER_VERTEX_ATTRIBUTES: [wgpu::VertexAttribute; 3] = [
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset: 0,
        shader_location: 0,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset: 16,
        shader_location: 1,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset: 32,
        shader_location: 2,
    },
];

const WEATHER_VERTEX_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<WeatherVertex>() as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &WEATHER_VERTEX_ATTRIBUTES,
};

/// Per-frame camera, celestial and precipitation inputs for the textured
/// environment pass. Effect alphas and precipitation times are sanitized;
/// callers are expected to provide a finite camera pose.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CelestialWeatherFrame {
    pub camera: Camera,
    pub aspect: f32,
    pub world_time_ticks: u64,
    pub moon_phase: u8,
    pub dimension_kind: u32,
    pub rain_level: f32,
    /// `ClientLevel.getThunderLevel(float)` — vanilla's already rain-scaled
    /// thunder level. `getCloudColor` blends the deck's luma toward
    /// `luma · 0.2` by this amount, on top of the rain blend.
    pub thunder_level: f32,
    pub snowy: bool,
    pub cloud_alpha: f32,
    pub cloud_height: f32,
    pub time_secs: f32,
    /// `ClientLevel.getHorizonHeight(level)` — see
    /// [`vanilla_horizon_height`]. `None` means the caller supplied no horizon
    /// fact, so the dark void plane's gate stays shut.
    pub horizon_height: Option<f32>,
    /// Current Vanilla sRGB sky color (`ClientLevel.getSkyColor`), used by the
    /// additive sun/moon/star pass to reproduce Vanilla's `GL_RGBA8` sRGB
    /// additive blend on a linear sRGB render target.
    pub sky_rgb: [f32; 3],
}

impl Default for CelestialWeatherFrame {
    fn default() -> Self {
        Self {
            camera: Camera::default().with_vanilla_clip_planes(),
            aspect: 16.0 / 9.0,
            world_time_ticks: 6_000,
            moon_phase: 0,
            dimension_kind: DIMENSION_KIND_OVERWORLD,
            rain_level: 0.0,
            thunder_level: 0.0,
            snowy: false,
            cloud_alpha: 1.0,
            cloud_height: VANILLA_CLOUD_HEIGHT,
            time_secs: 0.0,
            horizon_height: None,
            sky_rgb: megu_kernel::VANILLA_PLAINS_SKY_RGB,
        }
    }
}

/// Draw counts from one environment encode call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CelestialWeatherDrawStats {
    pub alpha_quads: u32,
    pub additive_quads: u32,
    pub written_vertices: u32,
    /// Precipitation column quads, `rain` + `snow`.
    pub precipitation_quads: u32,
    /// Columns that emitted a rain quad.
    pub rain_quads: u32,
    /// Columns that emitted a snow quad.
    pub snow_quads: u32,
    /// Fan quads the dark void plane contributed: `0` unless the eye is below
    /// the dimension's horizon ([`vanilla_void_plane_visible`]), otherwise
    /// [`VOID_PLANE_QUAD_COUNT`].
    pub void_plane_quads: u32,
}

/// Normalized UV rectangle for one cell of Vanilla's 4×2 moon phase sheet.
pub fn moon_phase_uv(phase: u8) -> [f32; 4] {
    moon_phase_uv_rect(phase)
}

/// Whether the tiled `end_sky.png` cube replaces the ordinary celestial sky.
pub fn end_sky_enabled(dimension_kind: u32) -> bool {
    dimension_kind == DIMENSION_KIND_END
}

/// Scrolling UV offset for the auxiliary precipitation sheet.
///
/// This is **not** the vanilla `LevelRenderer.renderSnowAndRain` scroll: that
/// one is per column and derived from the column seed (see
/// [`write_precipitation_columns`]). The helper is kept for callers that need a
/// plain wrapped scroll offset; it plays no part in the vanilla weather path.
/// Rain has a fast vertical scroll; snow drifts gently in both axes. The result
/// is wrapped to `0..1`.
pub fn precipitation_scroll(time_secs: f32, snowy: bool) -> [f32; 2] {
    let t = finite_or_zero(time_secs).max(0.0);
    if snowy {
        [
            (t * 0.045 + (t * 0.31).sin() * 0.08).rem_euclid(1.0),
            (t * 0.11).rem_euclid(1.0),
        ]
    } else {
        [(t * 0.025).rem_euclid(1.0), (t * 1.35).rem_euclid(1.0)]
    }
}

/// Whether any textured gameplay overlay or the spyglass matte is visible.
///
/// `portal_alpha` is deliberately not a trigger: the Nether-portal blit is
/// deferred (audit OVL-2), so the shader paints nothing for it.
pub fn overlay_effects_active(overlay: &GameplayScreenOverlay, spyglass_alpha: f32) -> bool {
    [
        overlay.hurt_alpha,
        overlay.fire_alpha,
        overlay.underwater_alpha,
        overlay.freezing_alpha,
        overlay.pumpkin_alpha,
        overlay.vignette_alpha,
        overlay.confusion_alpha,
        spyglass_alpha,
    ]
    .iter()
    .any(|&value| clean_alpha(value) > 0.0)
}

fn finite_or_zero(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}

fn clean_alpha(value: f32) -> f32 {
    finite_or_zero(value).clamp(0.0, 1.0)
}

fn clean_vec3(value: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    if value.iter().all(|component| component.is_finite()) {
        value
    } else {
        fallback
    }
}

fn normalize_or(value: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let value = clean_vec3(value, fallback);
    let length_sq = value[0] * value[0] + value[1] * value[1] + value[2] * value[2];
    if length_sq <= 1.0e-8 || !length_sq.is_finite() {
        fallback
    } else {
        let inv = 1.0 / length_sq.sqrt();
        [value[0] * inv, value[1] * inv, value[2] * inv]
    }
}

fn valid_decoded_texture(device: &wgpu::Device, image: &DecodedRgbaTexture) -> bool {
    let max_dim = device.limits().max_texture_dimension_2d;
    image.width > 0
        && image.height > 0
        && image.width <= max_dim
        && image.height <= max_dim
        && u64::from(image.width)
            .checked_mul(u64::from(image.height))
            .and_then(|pixels| pixels.checked_mul(4))
            .and_then(|bytes| usize::try_from(bytes).ok())
            == Some(image.rgba.len())
}

fn upload_texture_or_fallback(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    image: Option<&DecodedRgbaTexture>,
    fallback_rgba: [u8; 4],
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    let use_image = image.is_some_and(|image| valid_decoded_texture(device, image));
    let (width, height, rgba) = if use_image {
        let image = image.expect("use_image implies an image");
        (image.width, image.height, image.rgba.as_slice())
    } else {
        (1, 1, fallback_rgba.as_slice())
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    texture
}

fn create_texture_views(textures: &[wgpu::Texture; 6]) -> [wgpu::TextureView; 6] {
    std::array::from_fn(|index| {
        textures[index].create_view(&wgpu::TextureViewDescriptor::default())
    })
}

fn repeating_sampler(
    device: &wgpu::Device,
    label: &str,
    filter: wgpu::FilterMode,
    mipmap_filter: wgpu::MipmapFilterMode,
) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some(label),
        address_mode_u: wgpu::AddressMode::Repeat,
        address_mode_v: wgpu::AddressMode::Repeat,
        address_mode_w: wgpu::AddressMode::Repeat,
        mag_filter: filter,
        min_filter: filter,
        mipmap_filter,
        ..wgpu::SamplerDescriptor::default()
    })
}

fn texture_layout_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn sampler_layout_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

fn uniform_layout_entry(binding: u32, size: usize) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(size as u64),
        },
        count: None,
    }
}

fn textured_pass_layout_entries(uniform_size: usize) -> [wgpu::BindGroupLayoutEntry; 8] {
    [
        uniform_layout_entry(0, uniform_size),
        texture_layout_entry(1),
        texture_layout_entry(2),
        texture_layout_entry(3),
        texture_layout_entry(4),
        texture_layout_entry(5),
        texture_layout_entry(6),
        sampler_layout_entry(7),
    ]
}

fn textured_pass_bind_entries<'a>(
    uniform_buffer: &'a wgpu::Buffer,
    texture_views: &'a [wgpu::TextureView; 6],
    sampler: &'a wgpu::Sampler,
) -> [wgpu::BindGroupEntry<'a>; 8] {
    [
        wgpu::BindGroupEntry {
            binding: 0,
            resource: uniform_buffer.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 1,
            resource: wgpu::BindingResource::TextureView(&texture_views[0]),
        },
        wgpu::BindGroupEntry {
            binding: 2,
            resource: wgpu::BindingResource::TextureView(&texture_views[1]),
        },
        wgpu::BindGroupEntry {
            binding: 3,
            resource: wgpu::BindingResource::TextureView(&texture_views[2]),
        },
        wgpu::BindGroupEntry {
            binding: 4,
            resource: wgpu::BindingResource::TextureView(&texture_views[3]),
        },
        wgpu::BindGroupEntry {
            binding: 5,
            resource: wgpu::BindingResource::TextureView(&texture_views[4]),
        },
        wgpu::BindGroupEntry {
            binding: 6,
            resource: wgpu::BindingResource::TextureView(&texture_views[5]),
        },
        wgpu::BindGroupEntry {
            binding: 7,
            resource: wgpu::BindingResource::Sampler(sampler),
        },
    ]
}

fn standard_alpha_blend() -> wgpu::BlendState {
    wgpu::BlendState {
        color: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::SrcAlpha,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        },
        alpha: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        },
    }
}

fn additive_celestial_blend() -> wgpu::BlendState {
    wgpu::BlendState {
        color: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::SrcAlpha,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        },
        alpha: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::SrcAlpha,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        },
    }
}

fn create_environment_pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    target_format: wgpu::TextureFormat,
    blend: wgpu::BlendState,
    label: &str,
    pipeline_cache: Option<&wgpu::PipelineCache>,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("vs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[Some(WEATHER_VERTEX_LAYOUT)],
        },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some("fs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: Some(blend),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            cull_mode: None,
            ..wgpu::PrimitiveState::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: WORLD_ENV_PASS_DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: pipeline_cache,
    })
}

fn write_quad(
    vertices: &mut [WeatherVertex; TOTAL_VERTEX_COUNT],
    quad_cursor: &mut usize,
    corners: [[f32; 3]; 4],
    uvs: [[f32; 2]; 4],
    texture_index: f32,
    alpha: f32,
) {
    write_quad_tinted(
        vertices,
        quad_cursor,
        corners,
        uvs,
        texture_index,
        alpha,
        [1.0, 1.0, 1.0],
    );
}

/// [`write_quad`] with an explicit per-vertex light tint. Used by the
/// precipitation columns, whose light is a per-column fact rather than a
/// constant.
fn write_quad_tinted(
    vertices: &mut [WeatherVertex; TOTAL_VERTEX_COUNT],
    quad_cursor: &mut usize,
    corners: [[f32; 3]; 4],
    uvs: [[f32; 2]; 4],
    texture_index: f32,
    alpha: f32,
    tint: [f32; 3],
) {
    let tint = clean_vec3(tint, [1.0, 1.0, 1.0]);
    debug_assert!(*quad_cursor < TOTAL_QUAD_COUNT);
    let base = *quad_cursor * 4;
    for corner in 0..4 {
        vertices[base + corner] = WeatherVertex {
            position: [
                corners[corner][0],
                corners[corner][1],
                corners[corner][2],
                1.0,
            ],
            data: [
                uvs[corner][0],
                uvs[corner][1],
                texture_index,
                clean_alpha(alpha),
            ],
            tint: [
                tint[0].clamp(0.0, 4.0),
                tint[1].clamp(0.0, 4.0),
                tint[2].clamp(0.0, 4.0),
                1.0,
            ],
        };
    }
    *quad_cursor += 1;
}

fn add3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale3(value: [f32; 3], scale: f32) -> [f32; 3] {
    [value[0] * scale, value[1] * scale, value[2] * scale]
}

fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// The in-plane axes of vanilla's celestial frame.
///
/// `renderSky`'s pose is `R_yp(-90°) · R_xp(getTimeOfDay · 360°)`. The first
/// rotation maps the frame's `+X` onto world `+Z` and the second leaves that
/// axis untouched, so the frame's `+X` is world `+Z` at every clock value; the
/// frame's `+Z` is the remaining in-plane axis, `+X × direction`. Both quads —
/// the sun at `+100` and the moon at `-100` — are built in this one frame, so
/// they share these axes and therefore tilt with the sky instead of facing the
/// camera (the retired camera billboard swung the sprite with the screen).
fn celestial_frame_axes(direction: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let right = [0.0, 0.0, 1.0];
    (
        right,
        normalize_or(cross3(right, direction), [0.0, 1.0, 0.0]),
    )
}

/// Four corners of one celestial quad, in vanilla's own vertex order:
/// `(x, z) = (-h, -h), (+h, -h), (+h, +h), (-h, +h)` around `center`.
fn celestial_quad_corners(
    center: [f32; 3],
    right: [f32; 3],
    up: [f32; 3],
    half_size: f32,
) -> [[f32; 3]; 4] {
    let right = scale3(right, half_size);
    let up = scale3(up, half_size);
    [
        [
            center[0] - right[0] - up[0],
            center[1] - right[1] - up[1],
            center[2] - right[2] - up[2],
        ],
        [
            center[0] + right[0] - up[0],
            center[1] + right[1] - up[1],
            center[2] + right[2] - up[2],
        ],
        [
            center[0] + right[0] + up[0],
            center[1] + right[1] + up[1],
            center[2] + right[2] + up[2],
        ],
        [
            center[0] - right[0] + up[0],
            center[1] - right[1] + up[1],
            center[2] - right[2] + up[2],
        ],
    ]
}

/// Radius of the plane [`write_celestial_billboards`] places the sun and moon
/// on.
///
/// `camera_far` is the *clip* far plane the renderer stages on
/// `CelestialWeatherFrame::camera` (`Camera::with_vanilla_clip_planes`, i.e.
/// `renderDistance * 16 * 4` — 768 blocks at vanilla RD 12) and never the fog
/// render distance from `Camera::live_render_distance_blocks` (192 blocks at
/// RD 12), which belongs to the sky/fog resolver alone. Only the plane's
/// distance changes with the radius: the half extents are scaled with it, so
/// the sun keeps vanilla's `2·atan(30/100) = 33.4°` span at any radius. The
/// `min(384)` ceiling keeps the plane inside the smallest clip range, and the
/// plane is never moved closer than that: this pass depth-tests after terrain,
/// where a nearer plane would let hills occlude the sun (vanilla's sky phase
/// draws with depth writes off).
fn sky_distance(camera_far: f32) -> f32 {
    if camera_far.is_finite() && camera_far > 1.0 {
        (camera_far * 0.60).min(384.0)
    } else {
        32.0
    }
}

/// One star of Vanilla's deterministic field.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VanillaStar {
    /// Unit direction on the star sphere.
    pub direction: [f32; 3],
    /// Half size of the star quad (`0.15 + rnd * 0.1`).
    pub size: f32,
    /// Local roll (`nextDouble * TAU`) that keeps the square from repeating.
    pub roll: f32,
}

/// Vanilla's star field: 1500 candidates off `RandomSource.create(10842L)`,
/// each rejected when its squared radius falls outside `0.01..1.0` — exactly
/// the generator, draw order and rejection in `SkyRenderer`. Deterministic
/// across runs and platforms.
pub fn vanilla_star_field() -> Vec<VanillaStar> {
    let mut rng = megu_core::random::LegacyRandom::new(VANILLA_STAR_SEED);
    let mut stars = Vec::with_capacity(VANILLA_STAR_COUNT);
    for _ in 0..VANILLA_STAR_COUNT {
        let x = rng.next_float() * 2.0 - 1.0;
        let y = rng.next_float() * 2.0 - 1.0;
        let z = rng.next_float() * 2.0 - 1.0;
        let size = VANILLA_STAR_SIZE_BASE + rng.next_float() * VANILLA_STAR_SIZE_JITTER;
        let length_sq = x * x + y * y + z * z;
        if length_sq <= 0.01 || length_sq >= 1.0 {
            continue;
        }
        let inverse = 1.0 / length_sq.sqrt();
        let roll = (rng.next_double() * std::f64::consts::PI * 2.0) as f32;
        stars.push(VanillaStar {
            direction: [x * inverse, y * inverse, z * inverse],
            size,
            roll,
        });
    }
    stars
}

/// `DimensionType.timeOfDay(long)`: vanilla's non-linear day fraction, `0` at
/// noon, `0.5` at midnight, `~0.7845` at sunrise and `~0.2155` at sunset.
///
/// Bytecode (`dwy.a(J)`, offsets 0-52): `d = frac(dayTime / 24000 - 0.25)`,
/// `eased = 0.5 - cos(d·π) / 2`, `return (2d + eased) / 3`. The renderer's
/// clock is the raw tick counter, so every celestial angle in this pass —
/// the star spin, the star brightness and the cloud brightness — must go
/// through this conversion; the linear `ticks / 24000` phase is up to 12.4° of
/// solar elevation away from it.
pub fn vanilla_time_of_day(world_time_ticks: u64) -> f32 {
    megu_kernel::vanilla_time_of_day(world_time_ticks as i64)
}

/// Vanilla `renderSky`'s star-buffer spin: `getTimeOfDay(partialTick) · 360°`
/// in radians (`gex.a(…)` javap offsets 565-587), the second half of the
/// `R_yp(-90°) · R_xp(spin)` pose the dome-independent star shader applies.
pub fn vanilla_star_spin_angle(world_time_ticks: u64) -> f32 {
    vanilla_time_of_day(world_time_ticks) * std::f32::consts::TAU
}

/// Vanilla `ClientLevel.getStarBrightness(float)`: `0` by day, up to `0.5` at
/// midnight. The rendered star alpha is this times `1 - rain`.
///
/// Bytecode (`fzf.i(F)`, offsets 1979-2008): `f3 = 1 - (cos(timeOfDay · τ) · 2
/// + 0.25)`, clamped to `0..=1`, then `f3² · 0.5`. The `timeOfDay` inside the
/// cosine is [`vanilla_time_of_day`], not the linear phase: with the linear
/// phase this returned `0.281` at both dawn and dusk where vanilla has already
/// almost extinguished the field (`0.051`).
pub fn vanilla_star_brightness(world_time_ticks: u64) -> f32 {
    let time_of_day = vanilla_time_of_day(world_time_ticks);
    let mut brightness = 1.0 - ((time_of_day * std::f32::consts::TAU).cos() * 2.0 + 0.25);
    brightness = brightness.clamp(0.0, 1.0);
    brightness * brightness * 0.5
}

/// The scalar `renderSky` multiplies the whole star buffer by:
/// `getStarBrightness(partialTick) * (1 - getRainLevel(partialTick))`
/// (`gex.a(…)` javap offsets 929-957), i.e. vanilla's own rain suppression of
/// the night sky.
pub fn vanilla_star_alpha(world_time_ticks: u64, rain_level: f32) -> f32 {
    vanilla_star_brightness(world_time_ticks) * (1.0 - clean_alpha(rain_level))
}

/// Sunrise/sunset horizon glow `0..=1`: peaks while the sun crosses the
/// horizon, fades out once it is well up or well down, and is suppressed by
/// rain.
///
/// The falloff is the cubic shoulder `t*t*(3 - 2t)` on
/// `t = 1 - |elevation| / 0.35`, not the retired straight line: a linear ramp
/// leaves a visible crease in the fan where it reaches zero, and a fan that
/// dies on a crease reads as a hard band across the horizon. The shoulder
/// reaches `0.0` with zero slope at the same 0.35 elevation, so the glow
/// dissolves into the sky instead of ending.
pub fn sunrise_sunset_alpha(world_time_ticks: u64, rain_level: f32) -> f32 {
    let sun = compute_sun_direction(world_time_ticks);
    let elevation = if sun[1].is_finite() {
        sun[1].clamp(-1.0, 1.0)
    } else {
        0.0
    };
    const GLOW_BAND: f32 = 0.35;
    let t = (1.0 - elevation.abs() / GLOW_BAND).clamp(0.0, 1.0);
    let glow = t * t * (3.0 - 2.0 * t);
    glow * (1.0 - clean_alpha(rain_level))
}

/// Local basis of one star quad: `R_align * R_z(roll)` applied to the local
/// `x`/`y` axes, where `R_align` is the shortest-arc rotation taking `-Z` onto
/// the star direction.
fn star_quad_basis(direction: [f32; 3], roll: f32) -> ([f32; 3], [f32; 3]) {
    let to = normalize_or(direction, [0.0, 0.0, -1.0]);
    let from = [0.0, 0.0, -1.0];
    let cosine = from[0] * to[0] + from[1] * to[1] + from[2] * to[2];
    let axis = cross3(from, to);
    let sine = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt();
    let (sin_roll, cos_roll) = roll.sin_cos();
    let local_x = [cos_roll, sin_roll, 0.0];
    let local_y = [-sin_roll, cos_roll, 0.0];
    // Degenerate alignments: parallel keeps identity, antiparallel flips
    // about the world X axis.
    let rotate = |p: [f32; 3]| -> [f32; 3] {
        if sine <= 1.0e-6 {
            if cosine >= 0.0 {
                return p;
            }
            return [p[0], -p[1], -p[2]];
        }
        let k = [axis[0] / sine, axis[1] / sine, axis[2] / sine];
        let cross = cross3(k, p);
        let dot = k[0] * p[0] + k[1] * p[1] + k[2] * p[2];
        let w = 1.0 - cosine;
        [
            p[0] * cosine + cross[0] * sine + k[0] * dot * w,
            p[1] * cosine + cross[1] * sine + k[1] * dot * w,
            p[2] * cosine + cross[2] * sine + k[2] * dot * w,
        ]
    };
    (rotate(local_x), rotate(local_y))
}

/// Static star vertex stream: two triangles per star, positions relative to
/// the camera (the vertex shader adds the camera and spins by the day phase).
fn build_star_vertices() -> Vec<WeatherVertex> {
    let stars = vanilla_star_field();
    let mut vertices = Vec::with_capacity(stars.len() * 6);
    for star in &stars {
        let (u, v) = star_quad_basis(star.direction, star.roll);
        let center = star.direction.map(|axis| axis * VANILLA_STAR_RADIUS);
        let half = star.size;
        let corner = |a: f32, b: f32| -> [f32; 3] {
            [
                center[0] + u[0] * a * half + v[0] * b * half,
                center[1] + u[1] * a * half + v[1] * b * half,
                center[2] + u[2] * a * half + v[2] * b * half,
            ]
        };
        let quad = [
            corner(1.0, -1.0),
            corner(1.0, 1.0),
            corner(-1.0, 1.0),
            corner(-1.0, -1.0),
        ];
        for index in [0usize, 1, 2, 0, 2, 3] {
            vertices.push(WeatherVertex {
                position: [quad[index][0], quad[index][1], quad[index][2], 1.0],
                data: [0.0, 0.0, TEXTURE_STAR, 1.0],
                tint: [1.0; 4],
            });
        }
    }
    vertices
}

fn write_end_sky_cube(
    vertices: &mut [WeatherVertex; TOTAL_VERTEX_COUNT],
    quad_cursor: &mut usize,
    camera_position: [f32; 3],
    half_size: f32,
) {
    for face in 0..6 {
        let axis = face / 2;
        let positive = face % 2 == 0;
        let side = if positive { half_size } else { -half_size };
        let mut corners = [[0.0; 3]; 4];
        for (corner_index, corner) in corners.iter_mut().enumerate() {
            let a = if corner_index == 1 || corner_index == 2 {
                half_size
            } else {
                -half_size
            };
            let b = if corner_index >= 2 {
                half_size
            } else {
                -half_size
            };
            *corner = match axis {
                0 => [side, a, b],
                1 => [a, side, b],
                _ => [a, b, side],
            };
            *corner = add3(*corner, camera_position);
        }
        write_quad(
            vertices,
            quad_cursor,
            corners,
            [
                [0.0, 0.0],
                [END_SKY_TILES, 0.0],
                [END_SKY_TILES, END_SKY_TILES],
                [0.0, END_SKY_TILES],
            ],
            TEXTURE_END_SKY,
            1.0,
        );
    }
}

/// Vanilla `DimensionSpecialEffects.getSunriseColor(timeOfDay)` RGBA ramp.
///
/// Active while `cos(timeOfDay * TAU) ∈ [-0.4, 0.4]`; returns the warm
/// dawn/dusk RGB and squared sine alpha used by `LevelRenderer.renderSky`.
fn vanilla_sunrise_color(world_time_ticks: u64) -> Option<[f32; 4]> {
    let time_of_day = vanilla_time_of_day(world_time_ticks);
    if !time_of_day.is_finite() {
        return None;
    }
    let g = (time_of_day * std::f32::consts::TAU).cos();
    if !(-0.4..=0.4).contains(&g) {
        return None;
    }
    let i = g / 0.4 * 0.5 + 0.5;
    let mut alpha = 1.0 - (1.0 - (i * std::f32::consts::PI).sin()) * 0.99;
    alpha *= alpha;
    Some([i * 0.3 + 0.7, i * i * 0.7 + 0.2, 0.2, alpha])
}

/// Vanilla's sunrise/sunset horizon fan (`LevelRenderer.renderSky`): a centre
/// vertex at local `(0, 100, 0)` and 16 rim triangles at `(sin, cos) * 120`
/// with a `-cos * 40 * alpha` probe, rotated by `R_x(90°) · R_z(90° + 180°·[sin(sun_angle) < 0])`
/// onto the East (`+X`, sunrise) or West (`-X`, sunset) horizon and tinted
/// with `vanilla_sunrise_color` RGB.
fn write_sunrise_sunset_fan(
    vertices: &mut [WeatherVertex; TOTAL_VERTEX_COUNT],
    quad_cursor: &mut usize,
    camera_position: [f32; 3],
    world_time_ticks: u64,
    rain_level: f32,
) {
    let Some([r, g, b, raw_alpha]) = vanilla_sunrise_color(world_time_ticks) else {
        return;
    };
    let alpha = clean_alpha(raw_alpha * (1.0 - clean_alpha(rain_level)));
    if alpha <= 0.0 {
        return;
    }
    let sun_angle = vanilla_time_of_day(world_time_ticks) * std::f32::consts::TAU;
    // `sin(sun_angle) < 0` is dawn (East, +X); `>= 0` is dusk (West, -X).
    // Applying `R_x(90°) · R_z(90° + (sin < 0 ? 180° : 0°))` maps local
    // `(lx, ly, lz)` to `(east_west * ly, -lz, -east_west * lx)`.
    let east_west = if sun_angle.sin() < 0.0 { 1.0 } else { -1.0 };
    let orient = |[lx, ly, lz]: [f32; 3]| -> [f32; 3] {
        add3(camera_position, [east_west * ly, -lz, -east_west * lx])
    };
    let center = orient([0.0, SUNRISE_FAN_CENTRE_HEIGHT, 0.0]);
    let rim = |segment: usize| -> [f32; 3] {
        let angle = segment as f32 * (std::f32::consts::TAU / SUNRISE_FAN_SEGMENTS as f32);
        let (sin, cos) = angle.sin_cos();
        orient([
            sin * SUNRISE_FAN_RADIUS,
            cos * SUNRISE_FAN_RADIUS,
            -cos * SUNRISE_FAN_DEPTH * alpha,
        ])
    };
    let tint = [r, g, b, 1.0];
    for segment in 0..SUNRISE_FAN_SEGMENTS {
        debug_assert!(*quad_cursor < TOTAL_QUAD_COUNT);
        let base = *quad_cursor * 4;
        let corners = [center, rim(segment), rim(segment + 1), rim(segment + 1)];
        let alphas = [alpha, 0.0, 0.0, 0.0];
        for corner in 0..4 {
            vertices[base + corner] = WeatherVertex {
                position: [
                    corners[corner][0],
                    corners[corner][1],
                    corners[corner][2],
                    1.0,
                ],
                data: [0.0, 0.0, TEXTURE_SUNRISE, alphas[corner]],
                tint,
            };
        }
        *quad_cursor += 1;
    }
}

/// `LevelRenderer.renderSky`'s dark-sky disc: `buildSkyDisc(tessellator,
/// -16.0f)` drawn after `poseStack.translate(0.0, 12.0, 0.0)` while
/// `camera.y - level.getHorizonHeight(level) < 0`, with
/// `RenderSystem.setShaderColor(0, 0, 0, 1)`.
///
/// The disc is a `TRIANGLE_FAN` (centre + nine rim points at 45° steps), so it
/// is written as [`VOID_PLANE_QUAD_COUNT`] quad slots whose second triangle is
/// degenerate — the same encoding [`write_sunrise_sunset_fan`] uses for its
/// fan. Returns the number of quads written.
fn write_void_plane_slice(
    vertices: &mut [WeatherVertex],
    quad_cursor: &mut usize,
    camera_position: [f32; 3],
) -> usize {
    let max_quads = vertices.len() / 4;
    let y = camera_position[1] + VANILLA_DARK_SKY_TRANSLATE_Y + VANILLA_DARK_SKY_DISC_Y;
    // `buildSkyDisc` scales the rim x by `signum(y) * 512`; the disc is
    // symmetric, so the sign only mirrors the rim ordering.
    let radius = VANILLA_DARK_SKY_RADIUS * VANILLA_DARK_SKY_DISC_Y.signum();
    let center = [camera_position[0], y, camera_position[2]];
    let rim = |step: i32| -> [f32; 3] {
        let degrees = -180.0 + step as f32 * VANILLA_DARK_SKY_RIM_STEP_DEG as f32;
        let (sin, cos) = degrees.to_radians().sin_cos();
        [
            camera_position[0] + radius * cos,
            y,
            camera_position[2] + VANILLA_DARK_SKY_RADIUS * sin,
        ]
    };
    let mut written = 0usize;
    for step in 0..VOID_PLANE_QUAD_COUNT as i32 {
        if *quad_cursor >= max_quads {
            break;
        }
        let base = *quad_cursor * 4;
        let next = rim(step + 1);
        // `[centre, rim(n), rim(n+1), rim(n+1)]`: the canonical
        // `[0,1,2,0,2,3]` index pattern then draws exactly the fan's one
        // triangle plus a degenerate one.
        let corners = [center, rim(step), next, next];
        for corner in 0..4 {
            vertices[base + corner] = WeatherVertex {
                position: [
                    corners[corner][0],
                    corners[corner][1],
                    corners[corner][2],
                    1.0,
                ],
                // The untextured disc ignores the sheet and its UVs.
                data: [0.0, 0.0, TEXTURE_VOID_PLANE, 1.0],
                tint: [1.0; 4],
            };
        }
        *quad_cursor += 1;
        written += 1;
    }
    written
}

fn write_void_plane(
    vertices: &mut [WeatherVertex; TOTAL_VERTEX_COUNT],
    quad_cursor: &mut usize,
    camera_position: [f32; 3],
) -> usize {
    write_void_plane_slice(vertices.as_mut_slice(), quad_cursor, camera_position)
}

/// World-space corners of Vanilla's cloud deck plane, centred on the camera's
/// own column, or `None` when the dimension has no cloud height.
///
/// Vanilla owner: `LevelRenderer.renderClouds` translates the cloud mesh by
/// `getCloudHeight() - camY` inside a camera-relative pose and wraps the whole
/// pass in `if (!Float.isNaN(getCloudHeight()))`. Both halves are altitude
/// facts here: the deck sits on the dimension's `getCloudHeight()` — Megu
/// carries it as `VANILLA_CLOUD_HEIGHT` for the Overworld — so an eye above it
/// sees the slab's top face (or, above `getCloudHeight() + 4`, nothing at all)
/// and never an upward-facing bottom plane; and a dimension without a cloud
/// height draws no deck instead of borrowing the Overworld's. Megu owner: this
/// function, so the deck's altitude cannot drift back into a camera-relative
/// placement.
///
/// The corners are the slab's bottom face `CLOUD_EXTENT` either side of the
/// camera column, in Vanilla's own winding order (`-x-z, +x-z, +x+z, -x+z`).
pub fn vanilla_cloud_deck_plane(
    camera_position: [f32; 3],
    cloud_height: f32,
) -> Option<[[f32; 3]; 4]> {
    if !cloud_height.is_finite() {
        return None;
    }
    let center_x = finite_or_zero(camera_position[0]);
    let center_z = finite_or_zero(camera_position[2]);
    let (x0, x1) = (center_x - CLOUD_EXTENT, center_x + CLOUD_EXTENT);
    let (z0, z1) = (center_z - CLOUD_EXTENT, center_z + CLOUD_EXTENT);
    Some([
        [x0, cloud_height, z0],
        [x1, cloud_height, z0],
        [x1, cloud_height, z1],
        [x0, cloud_height, z1],
    ])
}

fn write_cloud_deck(
    vertices: &mut [WeatherVertex; TOTAL_VERTEX_COUNT],
    quad_cursor: &mut usize,
    frame: &CelestialWeatherFrame,
) {
    let alpha = clean_alpha(frame.cloud_alpha);
    if alpha <= 0.0
        || frame.dimension_kind == DIMENSION_KIND_END
        || frame.dimension_kind == DIMENSION_KIND_NETHER
    {
        return;
    }
    let Some(corners) = vanilla_cloud_deck_plane(frame.camera.position, frame.cloud_height) else {
        return;
    };
    // Each of the 256 source texels covers a 12-block Vanilla cloud cell.
    let uv_scale = 1.0 / 3072.0;
    let drift = finite_or_zero(frame.time_secs) * (0.6 / 3072.0);
    // `renderClouds` multiplies the deck by `ClientLevel.getCloudColor`
    // (offsets 173-182) and `buildClouds` bakes a per-face shade into every
    // vertex. This quad is vanilla's slab *bottom* plane — `getCloudHeight()`
    // plus the `+0.33f` render offset — so it carries the bottom row of that
    // table; the top/±X/±Z rows belong to the 4-block slab (audit P2-1).
    let tint = scale3(
        vanilla_cloud_color(
            frame.world_time_ticks,
            frame.rain_level,
            frame.thunder_level,
        ),
        VANILLA_CLOUD_SHADE_BOTTOM,
    );
    let uvs = corners.map(|corner| [corner[0] * uv_scale + drift, corner[2] * uv_scale]);
    write_quad_tinted(
        vertices,
        quad_cursor,
        corners,
        uvs,
        TEXTURE_CLOUDS,
        alpha * CLOUD_RENDER_ALPHA,
        tint,
    );
}

/// Vanilla `Biome.Precipitation` for one precipitation column.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ColumnPrecipitation {
    /// `!biome.hasPrecipitation()` or `biome.getPrecipitationAt(pos) == NONE`
    /// (desert, savanna, badlands, nether and end biomes all report `NONE`).
    #[default]
    None,
    Rain,
    Snow,
}

/// Per-column precipitation facts for one frame.
///
/// Vanilla's `LevelRenderer.renderSnowAndRain` reads these from the client
/// level (`level.getHeight(Heightmap.Types.MOTION_BLOCKING, x, z)`,
/// `biome.getPrecipitationAt(...)`, `getLightColor(level, pos)`). Level storage
/// is not owned by this crate, so the renderer supplies them per column through
/// [`TexturedCelestialWeatherPass::encode_with_columns`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PrecipitationColumn {
    /// Column X (the integer block column, not the camera-relative index).
    pub x: i32,
    /// Column Z.
    pub z: i32,
    /// `level.getHeight(MOTION_BLOCKING, x, z)`: the first non-passable
    /// surface. Vanilla clamps the column's bottom onto it, which is what stops
    /// rain/snow from falling through roofs and overhangs.
    pub surface_y: i32,
    /// The column's precipitation at `(x, max(surface_y, floor(camY)), z)`.
    pub kind: ColumnPrecipitation,
    /// Linear lightmap tint at `(x, max(surface_y, floor(camY)), z)` — vanilla's
    /// `getLightColor(level, pos)` sample for this column. `[1.0; 3]` is full
    /// daylight; a cave or night column is correspondingly dark.
    pub light_rgb: [f32; 3],
}

/// Quad counts written by [`write_precipitation_columns`], split by kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PrecipitationQuadCounts {
    /// Columns that emitted a rain quad.
    pub rain: u32,
    /// Columns that emitted a snow quad.
    pub snow: u32,
}

impl PrecipitationQuadCounts {
    /// Quads emitted by both kinds together.
    pub fn total(&self) -> u32 {
        self.rain + self.snow
    }
}

/// Vanilla's precipitation animation clock, `(float)this.ticks + partialTick`.
#[derive(Clone, Copy, Debug)]
struct PrecipitationTickClock {
    /// Whole ticks (`LevelRenderer.ticks`).
    whole: i32,
    /// Sub-tick remainder (`partialTick`).
    partial: f32,
    /// `(float)whole + partial`, vanilla's `f1`.
    continuous: f32,
}

fn precipitation_tick_clock(frame: &CelestialWeatherFrame) -> PrecipitationTickClock {
    // Megu transports the animation clock as `time_secs`; vanilla's `ticks` is
    // the 20 Hz game clock derived from it, and the fractional remainder is the
    // `partialTick` that vanilla receives from `renderLevel`.
    let ticks = (finite_or_zero(frame.time_secs) * VANILLA_TICKS_PER_SECOND).max(0.0);
    let whole = ticks.floor();
    let whole_i32 = (whole as i64).clamp(0, i64::from(i32::MAX)) as i32;
    let partial = (ticks - whole).clamp(0.0, 1.0);
    PrecipitationTickClock {
        whole: whole_i32,
        partial,
        continuous: whole + partial,
    }
}

/// `java.util.Random`'s 48-bit LCG — the generator behind vanilla's
/// `RandomSource.create(long)` (`LegacyRandomSource`).
///
/// `LevelRenderer.renderSnowAndRain` seeds one generator per column and uses it
/// for the rain streak length (`nextFloat`, `gex.a` offsets 317-486) and the
/// snow drift phase (`nextDouble`/`nextGaussian`, offsets 961-1014). The
/// algorithm is `java.util.Random`'s, which is a documented generator, not game
/// content.
struct PrecipitationRandom {
    seed: u64,
    cached_gaussian: f64,
    has_cached_gaussian: bool,
}

const JAVA_RANDOM_MASK: u64 = (1 << 48) - 1;
const JAVA_RANDOM_MULTIPLIER: u64 = 0x0005_deec_e66d;
const JAVA_RANDOM_ADDEND: u64 = 0x0b;
/// `java.util.Random`'s `DOUBLE_UNIT` (`0x1.0p-53`).
const JAVA_RANDOM_DOUBLE_UNIT: f64 = 1.0 / 9_007_199_254_740_992.0;

impl PrecipitationRandom {
    /// `RandomSource.create(long)`: `new Random(seed)`, which scrambles the
    /// seed with the LCG multiplier.
    fn new(seed: i64) -> Self {
        Self {
            seed: ((seed as u64) ^ JAVA_RANDOM_MULTIPLIER) & JAVA_RANDOM_MASK,
            cached_gaussian: 0.0,
            has_cached_gaussian: false,
        }
    }

    fn next_bits(&mut self, bits: u32) -> i32 {
        self.seed = self
            .seed
            .wrapping_mul(JAVA_RANDOM_MULTIPLIER)
            .wrapping_add(JAVA_RANDOM_ADDEND)
            & JAVA_RANDOM_MASK;
        (self.seed >> (48 - bits)) as i32
    }

    fn next_float(&mut self) -> f32 {
        self.next_bits(24) as f32 / 16_777_216.0
    }

    fn next_double(&mut self) -> f64 {
        let high = i64::from(self.next_bits(26)) << 27;
        let low = i64::from(self.next_bits(27));
        (high + low) as f64 * JAVA_RANDOM_DOUBLE_UNIT
    }

    /// `Random.nextGaussian()`: Box-Muller with `java.util.Random`'s cached
    /// second variate.
    fn next_gaussian(&mut self) -> f64 {
        if self.has_cached_gaussian {
            self.has_cached_gaussian = false;
            return self.cached_gaussian;
        }
        loop {
            let v1 = 2.0 * self.next_double() - 1.0;
            let v2 = 2.0 * self.next_double() - 1.0;
            let s = v1 * v1 + v2 * v2;
            if s < 1.0 && s != 0.0 {
                let multiplier = (-2.0 * s.ln() / s).sqrt();
                self.cached_gaussian = v2 * multiplier;
                self.has_cached_gaussian = true;
                return v1 * multiplier;
            }
        }
    }
}

/// Vanilla's per-column generator seed (`gex.a` offsets 317-354):
/// `(x * x * 3121 + x * 45238971) ^ (z * z * 418711 + z * 13761)` in wrapping
/// `int` arithmetic, sign-extended into the `long` handed to
/// `RandomSource.create(long)`.
fn precipitation_column_seed(x: i32, z: i32) -> i64 {
    let x_term = x
        .wrapping_mul(x)
        .wrapping_mul(3121)
        .wrapping_add(x.wrapping_mul(45_238_971));
    let z_term = z
        .wrapping_mul(z)
        .wrapping_mul(418_711)
        .wrapping_add(z.wrapping_mul(13_761));
    i64::from(x_term ^ z_term)
}

/// Vanilla's per-column streak phase (`gex.a` offsets 426-473): the same
/// expression *added* instead of XORed, masked to eight bits.
fn precipitation_column_phase(x: i32, z: i32) -> i32 {
    let value = x
        .wrapping_mul(x)
        .wrapping_mul(3121)
        .wrapping_add(x.wrapping_mul(45_238_971))
        .wrapping_add(z.wrapping_mul(z).wrapping_mul(418_711))
        .wrapping_add(z.wrapping_mul(13_761));
    value & VANILLA_RAIN_PHASE_MASK
}

/// Vanilla `LevelRenderer.renderSnowAndRain` column geometry.
///
/// Reproduces `gex.a(Lgey;FDDD)V` from the pinned 1.21.1 client jar:
///
/// * `l = Minecraft.useFancyGraphics() ? 10 : 5` (offsets 71-82), then
///   `for (z = floor(camZ) - l; z <= floor(camZ) + l; z++)`
///   `for (x = floor(camX) - l; x <= floor(camX) + l; x++)` (offsets 119-147).
/// * The per-column diagonal basis is the `rainSizeX`/`rainSizeZ` table built in
///   `gex.<init>` (offsets 237-320):
///   `rainSizeX[(dz + 16) * 32 + dx + 16] = -dz / len`,
///   `rainSizeZ[...] = dx / len`, `len = Mth.sqrt(dx * dx + dz * dz)`, both
///   read back and halved at offsets 175-201. The quad is therefore one block
///   wide, perpendicular to the camera-to-column direction.
/// * `j2 = max(floor(camY) - l, surface)`, `k2 = max(floor(camY) + l, surface)`
///   (offsets 259-293); the column is skipped when `j2 == k2` (offsets
///   310-314), which is the "player is under a roof / the column is fully
///   buried" case.
/// * `l2 = max(surface, floor(camY))` (offsets 295-308) is the height vanilla
///   samples the column's light at.
/// * Rain: streak `3.0f + nextFloat()` and UV scroll
///   `-((ticks & 131071) + phase + partial) / 32.0f * streak`, `% 32.0f`
///   (offsets 475-512); alpha `(0.5f + (1 - f * f) * 0.5f) * rainLevel`
///   (offsets 537-575); UVs `(0, yBottom * 0.25f + scroll)` /
///   `(1, yTop * 0.25f + scroll)` (offsets 599-890).
/// * Snow: scroll `-((ticks & 511) + partial) / 512.0f` plus the
///   `nextDouble()`/`nextGaussian()` drift offsets (offsets 944-1014); alpha
///   `(0.5f + (1 - f * f) * 0.3f) * rainLevel` (offsets 1039-1077).
///
/// `column` is called once per column of the window, in vanilla's own loop order
/// (Z outer, X inner), so a caller can answer from a chunk heightmap without
/// allocating.
fn write_precipitation_columns<F>(
    vertices: &mut [WeatherVertex; TOTAL_VERTEX_COUNT],
    quad_cursor: &mut usize,
    frame: &CelestialWeatherFrame,
    radius: i32,
    column: F,
) -> PrecipitationQuadCounts
where
    F: Fn(i32, i32) -> PrecipitationColumn,
{
    let mut counts = PrecipitationQuadCounts::default();
    let rain_level = finite_or_zero(frame.rain_level);
    debug_assert!(
        radius <= PRECIPITATION_COLUMN_RADIUS_FANCY,
        "the vertex buffer is sized for the {PRECIPITATION_COLUMN_QUAD_CAPACITY}-quad window"
    );
    // Vanilla: `if (f <= 0.0f) return;` (offsets 13-20). `radius` is at least
    // `l = 5` in vanilla; a non-positive radius has no column window.
    if rain_level <= 0.0 || radius <= 0 {
        return counts;
    }
    let camera = frame.camera.position;
    let cam_x = f64::from(finite_or_zero(camera[0]));
    let cam_y = f64::from(finite_or_zero(camera[1]));
    let cam_z = f64::from(finite_or_zero(camera[2]));
    let floor_x = cam_x.floor() as i32;
    let floor_y = cam_y.floor() as i32;
    let floor_z = cam_z.floor() as i32;
    let radius_f = radius as f32;
    let clock = precipitation_tick_clock(frame);
    for z in (floor_z - radius)..=(floor_z + radius) {
        for x in (floor_x - radius)..=(floor_x + radius) {
            let facts = column(x, z);
            debug_assert!(
                facts.x == x && facts.z == z,
                "precipitation column query must echo the requested column"
            );
            let x = facts.x;
            let z = facts.z;
            if facts.kind == ColumnPrecipitation::None {
                continue;
            }
            let surface = facts.surface_y;
            let mut bottom = floor_y - radius;
            if bottom < surface {
                bottom = surface;
            }
            let mut top = floor_y + radius;
            if top < surface {
                top = surface;
            }
            if bottom == top {
                continue;
            }
            // `rainSizeX`/`rainSizeZ` for this column: the half-width basis of
            // the quad, a unit perpendicular in the XZ plane scaled by `0.5`.
            let dx = (x - floor_x) as f32;
            let dz = (z - floor_z) as f32;
            let length = (dx * dx + dz * dz).sqrt();
            // Vanilla divides by this length unconditionally, so the column
            // directly under the camera (`dx == dz == 0`) writes a NaN quad
            // that rasterises nothing. A zero half-width keeps the same
            // invisible column without poisoning the shared vertex buffer.
            let (rain_size_x, rain_size_z) = if length > 0.0 {
                (-(dz / length), dx / length)
            } else {
                (0.0, 0.0)
            };
            let half_x = f64::from(rain_size_x * 0.5);
            let half_z = f64::from(rain_size_z * 0.5);
            let offset_x = x as f64 - cam_x;
            let offset_z = z as f64 - cam_z;
            let x_negative = (offset_x - half_x + 0.5) as f32;
            let x_positive = (offset_x + half_x + 0.5) as f32;
            let z_negative = (offset_z - half_z + 0.5) as f32;
            let z_positive = (offset_z + half_z + 0.5) as f32;
            let y_top = (top as f64 - cam_y) as f32;
            let y_bottom = (bottom as f64 - cam_y) as f32;
            // Vanilla's distance falloff, `f = sqrt(dx² + dz²) / (float)l`,
            // measured from the column centre in the camera frame.
            let centre_x = offset_x + 0.5;
            let centre_z = offset_z + 0.5;
            let distance = ((centre_x * centre_x + centre_z * centre_z).sqrt() as f32) / radius_f;
            let falloff = 1.0 - distance * distance;
            let seed = precipitation_column_seed(x, z);
            let (uvs, texture_index, alpha) = match facts.kind {
                ColumnPrecipitation::Rain => {
                    // `f36 = 3.0f + random.nextFloat()`: the streak length.
                    let streak =
                        VANILLA_RAIN_STREAK_BASE + PrecipitationRandom::new(seed).next_float();
                    // Vanilla adds the column phase to the masked tick counter
                    // as `int`s before widening to `float`.
                    let tick_sum = (clock.whole & VANILLA_RAIN_TICK_MASK)
                        .wrapping_add(precipitation_column_phase(x, z));
                    let streak_scroll =
                        -((tick_sum as f32 + clock.partial) / VANILLA_RAIN_SCROLL_SCALE) * streak;
                    let scroll = streak_scroll % VANILLA_RAIN_SCROLL_SCALE;
                    let v_top = bottom as f32 * VANILLA_PRECIPITATION_UV_SCALE + scroll;
                    let v_bottom = top as f32 * VANILLA_PRECIPITATION_UV_SCALE + scroll;
                    let alpha = (0.5 + falloff * VANILLA_RAIN_DISTANCE_ALPHA_SCALE) * rain_level;
                    (
                        [[0.0, v_top], [1.0, v_top], [1.0, v_bottom], [0.0, v_bottom]],
                        TEXTURE_RAIN,
                        alpha,
                    )
                }
                ColumnPrecipitation::Snow => {
                    let mut random = PrecipitationRandom::new(seed);
                    // `f11 = (float)(nextDouble() + f1 * 0.01 * (float)nextGaussian())`.
                    let u_offset = (random.next_double()
                        + (f64::from(clock.continuous) * 0.01)
                            * f64::from(random.next_gaussian() as f32))
                        as f32;
                    // `f12 = (float)(nextDouble() + (f1 * (float)nextGaussian()) * 1.0E-3)`.
                    let v_offset = (random.next_double()
                        + f64::from(clock.continuous * (random.next_gaussian() as f32)) * 0.001)
                        as f32;
                    let scroll = -((clock.whole & VANILLA_SNOW_TICK_MASK) as f32 + clock.partial)
                        / VANILLA_SNOW_SCROLL_SCALE;
                    let v_top = bottom as f32 * VANILLA_PRECIPITATION_UV_SCALE + scroll + v_offset;
                    let v_bottom = top as f32 * VANILLA_PRECIPITATION_UV_SCALE + scroll + v_offset;
                    let alpha = (0.5 + falloff * VANILLA_SNOW_DISTANCE_ALPHA_SCALE) * rain_level;
                    (
                        [
                            [u_offset, v_top],
                            [1.0 + u_offset, v_top],
                            [1.0 + u_offset, v_bottom],
                            [u_offset, v_bottom],
                        ],
                        TEXTURE_SNOW,
                        alpha,
                    )
                }
                // Skipped above; this arm only keeps the match exhaustive.
                ColumnPrecipitation::None => continue,
            };
            write_quad_tinted(
                vertices,
                quad_cursor,
                [
                    [x_negative, y_top, z_negative],
                    [x_positive, y_top, z_positive],
                    [x_positive, y_bottom, z_positive],
                    [x_negative, y_bottom, z_negative],
                ],
                uvs,
                texture_index,
                alpha,
                facts.light_rgb,
            );
            match facts.kind {
                ColumnPrecipitation::Rain => counts.rain += 1,
                ColumnPrecipitation::Snow => counts.snow += 1,
                ColumnPrecipitation::None => {}
            }
        }
    }
    counts
}

/// Open-sky column query for callers that have not yet wired live
/// `MOTION_BLOCKING` heightmaps and biome precipitation into
/// [`TexturedCelestialWeatherPass::encode_with_columns`].
///
/// Every column is open sky, so vanilla's heightmap clamp degenerates to the
/// full `floor(camY) ± radius` span, and the only precipitation fact the frame
/// carries is its `snowy` flag. Dimensions other than the Overworld report
/// `has_precipitation: false` in their biome data, so this fallback emits
/// nothing there rather than inventing weather.
///
/// This is the *fallback* path, not parity: `renderer.rs` should pass real
/// per-column facts (see the lane report for the exact call site).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenSkyPrecipitationColumns {
    floor_camera_y: i32,
    radius: i32,
    snowy: bool,
    dimension_kind: u32,
}

impl OpenSkyPrecipitationColumns {
    /// Build the fallback query for one frame and column radius.
    pub fn for_frame(frame: &CelestialWeatherFrame, radius: i32) -> Self {
        Self {
            floor_camera_y: finite_or_zero(frame.camera.position[1]).floor() as i32,
            radius: radius.max(0),
            snowy: frame.snowy,
            dimension_kind: frame.dimension_kind,
        }
    }

    /// The fallback facts for one column: open sky, frame-level snow flag, and
    /// the full-daylight lightmap tint (`[1.0; 3]`).
    pub fn column(&self, x: i32, z: i32) -> PrecipitationColumn {
        let kind = if self.dimension_kind != DIMENSION_KIND_OVERWORLD {
            ColumnPrecipitation::None
        } else if self.snowy {
            ColumnPrecipitation::Snow
        } else {
            ColumnPrecipitation::Rain
        };
        PrecipitationColumn {
            x,
            z,
            surface_y: self.floor_camera_y - self.radius,
            kind,
            light_rgb: [1.0, 1.0, 1.0],
        }
    }
}

/// Vanilla's two textured celestial quads.
///
/// `LevelRenderer.renderSky` builds both in one rotated frame at
/// `(±30, +100, ±30)` and `(±20, -100, ±20)` (`gex.a(…)` javap offsets 600-926),
/// textured with `sun.png` and one cell of the `moon_phases.png` sheet. Only the
/// plane's *ratio* survives a change of sky distance: at
/// [`VANILLA_CELESTIAL_RADIUS`] the sun spans `2·atan(30/100) = 33.4°` and the
/// moon `2·atan(20/100) = 22.6°`, so this pass keeps
/// [`sky_distance`] as the plane radius and scales the half extents by
/// `half_extent / 100`.
fn write_celestial_billboards(
    vertices: &mut [WeatherVertex; TOTAL_VERTEX_COUNT],
    quad_cursor: &mut usize,
    frame: &CelestialWeatherFrame,
) {
    if frame.dimension_kind == DIMENSION_KIND_END || frame.dimension_kind == DIMENSION_KIND_NETHER {
        return;
    }
    let camera = frame.camera;
    let radius = sky_distance(camera.far);
    let sun_direction = normalize_or(
        compute_sun_direction(frame.world_time_ticks),
        [0.0, 1.0, 0.0],
    );
    let (right, up) = celestial_frame_axes(sun_direction);
    let position = camera.position;
    let sun_center = add3(position, scale3(sun_direction, radius));
    let moon_center = add3(position, scale3(sun_direction, -radius));
    let sun_half = radius * (VANILLA_SUN_QUAD_HALF_SIZE / VANILLA_CELESTIAL_RADIUS);
    let moon_half = radius * (VANILLA_MOON_QUAD_HALF_SIZE / VANILLA_CELESTIAL_RADIUS);

    // `(-30,100,-30)→(0,0)`, `(+30,100,-30)→(1,0)`, `(+30,100,+30)→(1,1)`,
    // `(-30,100,+30)→(0,1)` (offsets 633-724).
    write_quad(
        vertices,
        quad_cursor,
        celestial_quad_corners(sun_center, right, up, sun_half),
        [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
        TEXTURE_SUN,
        1.0,
    );

    // The moon's sheet is mirrored in u and flipped in v relative to the sun:
    // `(-20,-100,+20)→(u1,v1)`, `(+20,-100,+20)→(u0,v1)`,
    // `(+20,-100,-20)→(u0,v0)`, `(-20,-100,-20)→(u1,v0)` (offsets 821-926), so
    // the phase waxes the way vanilla's does.
    let moon_uv = moon_phase_uv(frame.moon_phase);
    write_quad(
        vertices,
        quad_cursor,
        celestial_quad_corners(moon_center, right, up, moon_half),
        [
            [moon_uv[2], moon_uv[1]],
            [moon_uv[0], moon_uv[1]],
            [moon_uv[0], moon_uv[3]],
            [moon_uv[2], moon_uv[3]],
        ],
        TEXTURE_MOON,
        1.0,
    );
}

/// Standalone textured celestial, cloud and precipitation pass.
///
/// Construction uploads six Vanilla environment textures and allocates one
/// fixed-capacity vertex buffer, one fixed-capacity index buffer and one
/// uniform buffer. `encode` writes into those existing buffers and performs no
/// heap allocation in this module.
pub struct TexturedCelestialWeatherPass {
    queue: wgpu::Queue,
    alpha_pipeline: wgpu::RenderPipeline,
    additive_pipeline: wgpu::RenderPipeline,
    vertex_buffer: wgpu::Buffer,
    void_plane_vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    /// Static Vanilla star field (two triangles per star, camera relative).
    /// Written once at construction, never per frame.
    star_buffer: wgpu::Buffer,
    star_vertex_count: u32,
    uniform_buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    _sampler: wgpu::Sampler,
    _textures: [wgpu::Texture; 6],
    _texture_views: [wgpu::TextureView; 6],
}

impl TexturedCelestialWeatherPass {
    /// Build the pass and upload `sun`, `moon_phases`, `clouds`, `rain`,
    /// `snow` and `end_sky`; invalid or absent entries use 1×1 fallbacks.
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_format: wgpu::TextureFormat,
        assets: &VanillaWorldAssets,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let environment_textures = [
            (VanillaEnvTexture::Sun, "world-env-sun", [255, 210, 70, 255]),
            (
                VanillaEnvTexture::MoonPhases,
                "world-env-moon-phases",
                [205, 210, 220, 255],
            ),
            (
                VanillaEnvTexture::Clouds,
                "world-env-clouds",
                [255, 255, 255, 0],
            ),
            (
                VanillaEnvTexture::Rain,
                "world-env-rain",
                [140, 170, 220, 96],
            ),
            (
                VanillaEnvTexture::Snow,
                "world-env-snow",
                [240, 248, 255, 128],
            ),
            (
                VanillaEnvTexture::EndSky,
                "world-env-end-sky",
                [10, 4, 24, 255],
            ),
        ]
        .map(|(key, label, fallback)| {
            let format = match key {
                // Sun and moon carry sRGB glow skirts blended additively in
                // sRGB by Vanilla's `GL_RGBA8` framebuffer; `CELESTIAL_WEATHER_WGSL`
                // decodes the exact sRGB additive delta against `sky_rgb`.
                VanillaEnvTexture::Sun | VanillaEnvTexture::MoonPhases => {
                    wgpu::TextureFormat::Rgba8Unorm
                }
                _ => wgpu::TextureFormat::Rgba8UnormSrgb,
            };
            upload_texture_or_fallback(
                device,
                queue,
                label,
                assets.env_textures.get(&key),
                fallback,
                format,
            )
        });
        let texture_views = create_texture_views(&environment_textures);
        let sampler = repeating_sampler(
            device,
            "world-env-sampler",
            wgpu::FilterMode::Nearest,
            wgpu::MipmapFilterMode::Nearest,
        );
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("world-env-uniform"),
            size: std::mem::size_of::<EnvironmentUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut indices = [0u32; TOTAL_INDEX_COUNT];
        for quad in 0..TOTAL_QUAD_COUNT {
            let vertex_base = (quad * 4) as u32;
            let index_base = quad * 6;
            indices[index_base..index_base + 6].copy_from_slice(&[
                vertex_base,
                vertex_base + 1,
                vertex_base + 2,
                vertex_base,
                vertex_base + 2,
                vertex_base + 3,
            ]);
        }
        let vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("world-env-vertices"),
            size: (std::mem::size_of::<WeatherVertex>() * TOTAL_VERTEX_COUNT) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let index_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("world-env-indices"),
            size: (std::mem::size_of::<u32>() * TOTAL_INDEX_COUNT) as u64,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&index_buffer, 0, bytemuck::cast_slice(&indices));
        let star_vertices = build_star_vertices();
        let star_vertex_count = star_vertices.len();
        let star_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("world-env-stars"),
            size: (std::mem::size_of::<WeatherVertex>() * star_vertices.len().max(1)) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        if !star_vertices.is_empty() {
            queue.write_buffer(&star_buffer, 0, bytemuck::cast_slice(&star_vertices));
        }

        let layout_entries =
            textured_pass_layout_entries(std::mem::size_of::<EnvironmentUniform>());
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("world-env-bind-layout"),
            entries: &layout_entries,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("world-env-bind-group"),
            layout: &bind_group_layout,
            entries: &textured_pass_bind_entries(&uniform_buffer, &texture_views, &sampler),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("world-env-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("world-env-celestial-weather"),
            source: wgpu::ShaderSource::Wgsl(CELESTIAL_WEATHER_WGSL.into()),
        });
        let alpha_pipeline = create_environment_pipeline(
            device,
            &module,
            &pipeline_layout,
            target_format,
            standard_alpha_blend(),
            "world-env-alpha-pipeline",
            pipeline_cache,
        );
        let additive_pipeline = create_environment_pipeline(
            device,
            &module,
            &pipeline_layout,
            target_format,
            additive_celestial_blend(),
            "world-env-additive-pipeline",
            pipeline_cache,
        );
        let void_plane_vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("world-env-void-plane-vertices"),
            size: (VOID_PLANE_QUAD_COUNT * 4 * std::mem::size_of::<WeatherVertex>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            queue: queue.clone(),
            alpha_pipeline,
            additive_pipeline,
            vertex_buffer,
            void_plane_vertex_buffer,
            index_buffer,
            star_buffer,
            star_vertex_count: star_vertex_count as u32,
            uniform_buffer,
            bind_group,
            _sampler: sampler,
            _textures: environment_textures,
            _texture_views: texture_views,
        }
    }

    fn environment_uniform(frame: &CelestialWeatherFrame) -> EnvironmentUniform {
        EnvironmentUniform {
            view_proj: frame.camera.view_projection(frame.aspect),
            camera_cloud_range: [
                frame.camera.position[0],
                frame.camera.position[1],
                frame.camera.position[2],
                finite_or_zero(frame.camera.far).clamp(1.0, CLOUD_EXTENT),
            ],
            sky_params: [
                // `renderSky` offsets 929-957: `getStarBrightness(partial) *
                // (1 - rainLevel)`, one shader colour for the whole buffer.
                if frame.dimension_kind != DIMENSION_KIND_NETHER
                    && frame.dimension_kind != DIMENSION_KIND_END
                {
                    vanilla_star_alpha(frame.world_time_ticks, frame.rain_level)
                } else {
                    0.0
                },
                sunrise_sunset_alpha(frame.world_time_ticks, frame.rain_level),
                END_SKY_TINT,
                vanilla_star_spin_angle(frame.world_time_ticks),
            ],
            sky_rgb: [
                finite_or_zero(frame.sky_rgb[0]).clamp(0.0, 1.0),
                finite_or_zero(frame.sky_rgb[1]).clamp(0.0, 1.0),
                finite_or_zero(frame.sky_rgb[2]).clamp(0.0, 1.0),
                0.0,
            ],
        }
    }

    /// Record vanilla's dark void plane (`LevelRenderer.renderSky`'s
    /// `darkBuffer`) inside the world render pass right after the sky dome and
    /// BEFORE entities, translucent terrain, and particles.
    ///
    /// Running the opaque black void plane in the sky phase — instead of the
    /// post-world weather pass — matches `LevelRenderer.renderLevel` so
    /// depth-tested opaque terrain below `horizon_height` is never occluded
    /// (`out.position.z = out.position.w`) AND depth-write-off translucents
    /// and particles composite cleanly on top of the dark void sky.
    pub fn record_sky_void_plane(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        frame: &CelestialWeatherFrame,
    ) -> u32 {
        let camera_position = clean_vec3(frame.camera.position, [0.0; 3]);
        if !vanilla_void_plane_visible(camera_position[1], frame.horizon_height) {
            return 0;
        }
        let mut vertices = [ZERO_VERTEX; VOID_PLANE_QUAD_COUNT * 4];
        let mut cursor = 0usize;
        let quads = write_void_plane_slice(&mut vertices, &mut cursor, camera_position);
        if quads == 0 {
            return 0;
        }
        let uniform = Self::environment_uniform(frame);
        self.queue
            .write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&uniform));
        self.queue.write_buffer(
            &self.void_plane_vertex_buffer,
            0,
            bytemuck::cast_slice(&vertices[..quads * 4]),
        );
        pass.set_pipeline(&self.alpha_pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_vertex_buffer(0, self.void_plane_vertex_buffer.slice(..));
        pass.set_index_buffer(self.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..(quads * 6) as u32, 0, 0..1);
        quads as u32
    }

    /// Encode the pass with the open-sky precipitation fallback.
    ///
    /// Additive sun/moon billboards use `SRC_ALPHA, ONE` color blending first;
    /// alpha-blended End sky, clouds and precipitation then composite over
    /// them.
    ///
    /// The fallback query ([`OpenSkyPrecipitationColumns`]) has no heightmap, so
    /// rain/snow falls through roofs. `renderer.rs` should call
    /// [`Self::encode_with_columns`] with real `MOTION_BLOCKING` surfaces and
    /// biome precipitation instead; this entry point exists so callers that
    /// have no world data yet keep compiling.
    pub fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        color_view: &wgpu::TextureView,
        depth_view: &wgpu::TextureView,
        frame: &CelestialWeatherFrame,
    ) -> CelestialWeatherDrawStats {
        let open_sky =
            OpenSkyPrecipitationColumns::for_frame(frame, PRECIPITATION_COLUMN_RADIUS_FANCY);
        self.encode_with_columns(
            encoder,
            color_view,
            depth_view,
            frame,
            PRECIPITATION_COLUMN_RADIUS_FANCY,
            |x, z| open_sky.column(x, z),
        )
    }

    /// Encode the pass with live per-column precipitation facts.
    ///
    /// `radius` is vanilla's `l` ([`PRECIPITATION_COLUMN_RADIUS_FANCY`] or
    /// [`PRECIPITATION_COLUMN_RADIUS_FAST`]); `columns` answers one
    /// [`PrecipitationColumn`] per column of the `(2 * radius + 1)²` window, in
    /// vanilla's Z-then-X order, from the caller's `Heightmap.Types`
    /// `MOTION_BLOCKING` data and biome precipitation. A caller with no `Vec`
    /// query can answer straight from its own chunk storage — the builder never
    /// allocates.
    ///
    /// Additive sun/moon billboards use `SRC_ALPHA, ONE` color blending first;
    /// alpha-blended End sky, clouds and precipitation then composite over
    /// them.
    pub fn encode_with_columns<F>(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        color_view: &wgpu::TextureView,
        depth_view: &wgpu::TextureView,
        frame: &CelestialWeatherFrame,
        radius: i32,
        columns: F,
    ) -> CelestialWeatherDrawStats
    where
        F: Fn(i32, i32) -> PrecipitationColumn,
    {
        let mut vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];
        let mut alpha_quads = 0usize;
        let camera_position = clean_vec3(frame.camera.position, [0.0; 3]);
        // `renderSky` paints the sky disc first, so the dark void plane
        // precedes the End cube / clouds / precipitation that composite over it.
        let void_plane_quads = if vanilla_void_plane_visible(
            camera_position[1],
            frame.horizon_height,
        ) {
            write_void_plane(&mut vertices, &mut alpha_quads, camera_position)
        } else {
            0
        };
        if end_sky_enabled(frame.dimension_kind) {
            // Vanilla's End sky is a fixed 100-block box around the camera,
            // clamped inside the depth range so it can never be clipped out.
            let depth_range = finite_or_zero(frame.camera.far).max(1.0) * 0.9;
            write_end_sky_cube(
                &mut vertices,
                &mut alpha_quads,
                camera_position,
                VANILLA_END_SKY_EXTENT.min(depth_range),
            );
        }
        if frame.dimension_kind == DIMENSION_KIND_OVERWORLD {
            write_sunrise_sunset_fan(
                &mut vertices,
                &mut alpha_quads,
                camera_position,
                frame.world_time_ticks,
                frame.rain_level,
            );
        }
        write_cloud_deck(&mut vertices, &mut alpha_quads, frame);
        let precipitation =
            write_precipitation_columns(&mut vertices, &mut alpha_quads, frame, radius, columns);

        let mut total_quads = alpha_quads;
        write_celestial_billboards(&mut vertices, &mut total_quads, frame);
        let additive_quads = total_quads - alpha_quads;
        let written_vertices = total_quads * 4;
        let stats = CelestialWeatherDrawStats {
            alpha_quads: alpha_quads as u32,
            additive_quads: additive_quads as u32,
            written_vertices: written_vertices as u32,
            precipitation_quads: precipitation.total(),
            rain_quads: precipitation.rain,
            snow_quads: precipitation.snow,
            void_plane_quads: void_plane_quads as u32,
        };
        if total_quads == 0 && self.star_vertex_count == 0 {
            return stats;
        }

        let uniform = Self::environment_uniform(frame);
        self.queue
            .write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&uniform));
        if written_vertices > 0 {
            self.queue.write_buffer(
                &self.vertex_buffer,
                0,
                bytemuck::cast_slice(&vertices[..written_vertices]),
            );
        }

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("textured-celestial-weather-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: color_view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
        pass.set_index_buffer(self.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        pass.set_bind_group(0, &self.bind_group, &[]);
        if additive_quads > 0 {
            let start = (alpha_quads * 6) as u32;
            let end = ((alpha_quads + additive_quads) * 6) as u32;
            pass.set_pipeline(&self.additive_pipeline);
            pass.draw_indexed(start..end, 0, 0..1);
        }
        if self.star_vertex_count > 0 && uniform.sky_params[0] > 0.0 {
            // The static Vanilla star field rides the additive pipeline from
            // its own buffer: `2` triangles per star, no index buffer.
            pass.set_pipeline(&self.additive_pipeline);
            pass.set_vertex_buffer(0, self.star_buffer.slice(..));
            pass.draw(0..self.star_vertex_count, 0..1);
            pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
        }
        if alpha_quads > 0 {
            pass.set_pipeline(&self.alpha_pipeline);
            pass.draw_indexed(0..(alpha_quads * 6) as u32, 0, 0..1);
        }
        drop(pass);
        stats
    }
}

/// Standalone textured full-screen gameplay overlay pass.
pub struct TexturedGameplayOverlayPass {
    queue: wgpu::Queue,
    pipeline: wgpu::RenderPipeline,
    uniform_buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    _sampler: wgpu::Sampler,
    _textures: [wgpu::Texture; 6],
    _texture_views: [wgpu::TextureView; 6],
}

impl TexturedGameplayOverlayPass {
    /// Build the overlay pass and upload Vanilla misc overlay textures.
    /// Invalid or absent entries use small deterministic fallback pixels.
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_format: wgpu::TextureFormat,
        assets: &VanillaWorldAssets,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let overlay_textures = [
            (
                VanillaMiscOverlay::Underwater,
                "overlay-underwater",
                [22, 88, 128, 112],
            ),
            (
                VanillaMiscOverlay::PumpkinBlur,
                "overlay-pumpkinblur",
                [24, 12, 2, 224],
            ),
            (
                VanillaMiscOverlay::PowderSnowOutline,
                "overlay-powder-snow-outline",
                [190, 232, 255, 128],
            ),
            (
                VanillaMiscOverlay::Nausea,
                "overlay-nausea",
                [92, 24, 150, 96],
            ),
            (
                VanillaMiscOverlay::Vignette,
                "overlay-vignette",
                // The vignette is a *multiplicative* greyscale mask, so a flat
                // fallback cannot stand in for it: without the jar the sampled
                // red channel is zero and the darkening is a no-op.
                [0, 0, 0, 176],
            ),
            (
                VanillaMiscOverlay::SpyglassScope,
                "overlay-spyglass-scope",
                [0, 0, 0, 208],
            ),
        ]
        .map(|(key, label, fallback)| {
            upload_texture_or_fallback(
                device,
                queue,
                label,
                assets.misc_overlays.get(&key),
                fallback,
                wgpu::TextureFormat::Rgba8Unorm,
            )
        });
        let texture_views = create_texture_views(&overlay_textures);
        let sampler = repeating_sampler(
            device,
            "gameplay-overlay-sampler",
            wgpu::FilterMode::Linear,
            wgpu::MipmapFilterMode::Linear,
        );
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gameplay-overlay-uniform"),
            size: std::mem::size_of::<OverlayUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let layout_entries = textured_pass_layout_entries(std::mem::size_of::<OverlayUniform>());
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gameplay-overlay-bind-layout"),
            entries: &layout_entries,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gameplay-overlay-bind-group"),
            layout: &bind_group_layout,
            entries: &textured_pass_bind_entries(&uniform_buffer, &texture_views, &sampler),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("gameplay-overlay-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gameplay-textured-overlay"),
            source: wgpu::ShaderSource::Wgsl(TEXTURED_OVERLAY_WGSL.into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("gameplay-textured-overlay-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(standard_alpha_blend()),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..wgpu::PrimitiveState::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: pipeline_cache,
        });
        Self {
            queue: queue.clone(),
            pipeline,
            uniform_buffer,
            bind_group,
            _sampler: sampler,
            _textures: overlay_textures,
            _texture_views: texture_views,
        }
    }

    /// Fast-path predicate used by `encode` before touching GPU command state.
    pub fn effects_active(overlay: &GameplayScreenOverlay, spyglass_alpha: f32) -> bool {
        overlay_effects_active(overlay, spyglass_alpha)
    }

    /// Encode the overlay when any effect alpha is non-zero. Returns `false`
    /// without opening a render pass when the screen overlay is fully inactive.
    pub fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        color_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        overlay: &GameplayScreenOverlay,
        spyglass_alpha: f32,
    ) -> bool {
        if !Self::effects_active(overlay, spyglass_alpha) {
            return false;
        }
        let uniform = OverlayUniform {
            effects_a: [
                clean_alpha(overlay.hurt_alpha),
                clean_alpha(overlay.fire_alpha),
                clean_alpha(overlay.underwater_alpha),
                clean_alpha(overlay.portal_alpha),
            ],
            effects_b: [
                clean_alpha(overlay.freezing_alpha),
                clean_alpha(overlay.pumpkin_alpha),
                clean_alpha(overlay.vignette_alpha),
                clean_alpha(spyglass_alpha),
            ],
            screen: [
                width.max(1) as f32,
                height.max(1) as f32,
                finite_or_zero(overlay.time_secs),
                clean_alpha(overlay.confusion_alpha),
            ],
        };
        self.queue
            .write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&uniform));
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("textured-gameplay-overlay-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: color_view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.draw(0..3, 0..1);
        drop(pass);
        true
    }
}

// ---------------------------------------------------------------------------
// Hybrid cubic clouds + procedural stellar sky (opt-in, off by default)
// ---------------------------------------------------------------------------
//
// The hybrid cloud face evaluator and the drifting ground-shadow sampler
// live in `client-port`'s nature pack (the owning abstraction for opt-in
// ambience); they are re-exported here so GPU-side callers reach the whole
// feature through one module. `VisualStylePreset::Vanilla` never enables
// them: every term below is gated on an explicit profile/`enabled` flag.

pub use megu_client_mesh::vanilla_plus_nature::{
    evaluate_hybrid_cubic_cloud_face, sample_cloud_shadow_attenuation,
    sample_cloud_shadow_attenuation_with, HybridCloudShadingParams,
    CLOUD_SHADOW_ATTENUATION_FLOOR,
};

/// Dimension selector carried by [`StellarSkyProfile`]. The numeric
/// [`DIMENSION_KIND_*`] constants map onto it via
/// [`StellarSkyProfile::for_dimension_kind`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StellarDimensionKind {
    /// The Overworld: full starfield, tilted Milky Way, cold-biome aurora.
    Overworld,
    /// The End: dense starfield, faint band, no aurora (no atmosphere).
    TheEnd,
    /// Any other dimension id: caller-tuned profile, conservative defaults.
    Custom,
}

/// Opt-in procedural night-sky profile (Stellar View-inspired).
///
/// `Default` is fully disabled: `enabled == false` makes
/// [`evaluate_stellar_sky`] return black and writes `enabled == 0` into the
/// shader gates, so the vanilla style stays pixel-pure. `exposure_ev` is fed
/// from HDR auto-exposure: negative EV (dark adaptation) lifts the gain so
/// the full Milky Way and faint magnitudes resolve, while a bright scene
/// (`ev > +2`, e.g. torch-lit) suppresses everything below first magnitude.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StellarSkyProfile {
    /// Master switch. `false` zeroes every term.
    pub enabled: bool,
    pub dimension_kind: StellarDimensionKind,
    /// Starfield density `0..=1` (thins faint magnitudes first).
    pub star_density: f32,
    /// Milky Way band intensity `0..=1`.
    pub milky_way_intensity: f32,
    /// Aurora curtain strength `0..=1`; additionally gated by the frame's
    /// cold-biome factor and night factor, so it is exactly zero in warm
    /// biomes and by day.
    pub aurora_strength: f32,
    /// Meteor event rate `0..=1`.
    pub meteor_rate: f32,
    /// Milky Way / nebula tint, linear-ish RGB.
    pub nebula_tint_rgb: [f32; 3],
    /// Exposure value from HDR auto-exposure, clamped to `-8..=8`.
    pub exposure_ev: f32,
    /// Solar corona glow strength `0..=2` (day-side only).
    pub solar_corona_strength: f32,
    /// Moon earthshine: faint glow around the moon plus a cool night fill.
    pub moon_earthshine_strength: f32,
}

impl Default for StellarSkyProfile {
    fn default() -> Self {
        Self {
            enabled: false,
            dimension_kind: StellarDimensionKind::Overworld,
            star_density: 0.0,
            milky_way_intensity: 0.0,
            aurora_strength: 0.0,
            meteor_rate: 0.0,
            nebula_tint_rgb: [0.55, 0.62, 0.95],
            exposure_ev: 0.0,
            solar_corona_strength: 0.0,
            moon_earthshine_strength: 0.0,
        }
    }
}

impl StellarSkyProfile {
    /// Shipping Overworld night-sky look.
    pub fn overworld() -> Self {
        Self {
            enabled: true,
            dimension_kind: StellarDimensionKind::Overworld,
            star_density: 0.85,
            milky_way_intensity: 0.7,
            aurora_strength: 0.5,
            meteor_rate: 0.35,
            nebula_tint_rgb: [0.55, 0.62, 0.95],
            exposure_ev: 0.0,
            solar_corona_strength: 0.8,
            moon_earthshine_strength: 0.6,
        }
    }

    /// The End: airless, so a denser starfield and band but no aurora.
    pub fn the_end() -> Self {
        Self {
            enabled: true,
            dimension_kind: StellarDimensionKind::TheEnd,
            star_density: 1.0,
            milky_way_intensity: 0.9,
            aurora_strength: 0.0,
            meteor_rate: 0.2,
            nebula_tint_rgb: [0.7, 0.75, 1.0],
            exposure_ev: 0.0,
            solar_corona_strength: 1.1,
            moon_earthshine_strength: 0.8,
        }
    }

    /// Conservative profile for unclassified dimensions: stars only, no
    /// band, aurora, meteors or coronae.
    pub fn custom() -> Self {
        Self {
            enabled: true,
            dimension_kind: StellarDimensionKind::Custom,
            star_density: 0.6,
            milky_way_intensity: 0.25,
            aurora_strength: 0.0,
            meteor_rate: 0.1,
            nebula_tint_rgb: [0.6, 0.65, 0.9],
            exposure_ev: 0.0,
            solar_corona_strength: 0.3,
            moon_earthshine_strength: 0.4,
        }
    }

    /// Map a [`DIMENSION_KIND_*`] id onto a profile. The Nether maps to a
    /// `Custom` profile whose strengths are all ~0 — its ceiling is opaque
    /// rock, so the dome contributes nothing either way.
    pub fn for_dimension_kind(kind: u32) -> Self {
        match kind {
            DIMENSION_KIND_END => Self::the_end(),
            DIMENSION_KIND_NETHER => Self {
                dimension_kind: StellarDimensionKind::Custom,
                ..Self::default()
            },
            _ => Self::overworld(),
        }
    }

    /// Clamp every field into its documented range; non-finite values fall
    /// back to the disabled/neutral value.
    pub fn sanitized(&self) -> Self {
        Self {
            enabled: self.enabled,
            dimension_kind: self.dimension_kind,
            star_density: finite_or_zero(self.star_density).clamp(0.0, 1.0),
            milky_way_intensity: finite_or_zero(self.milky_way_intensity).clamp(0.0, 1.5),
            aurora_strength: finite_or_zero(self.aurora_strength).clamp(0.0, 1.0),
            meteor_rate: finite_or_zero(self.meteor_rate).clamp(0.0, 1.0),
            nebula_tint_rgb: [
                finite_or_zero(self.nebula_tint_rgb[0]).clamp(0.0, 1.5),
                finite_or_zero(self.nebula_tint_rgb[1]).clamp(0.0, 1.5),
                finite_or_zero(self.nebula_tint_rgb[2]).clamp(0.0, 1.5),
            ],
            exposure_ev: finite_or_zero(self.exposure_ev).clamp(-8.0, 8.0),
            solar_corona_strength: finite_or_zero(self.solar_corona_strength).clamp(0.0, 2.0),
            moon_earthshine_strength: finite_or_zero(self.moon_earthshine_strength)
                .clamp(0.0, 2.0),
        }
    }
}

/// Per-frame facts [`evaluate_stellar_sky`] needs beyond the profile: the
/// day/night gate, cloud occlusion, cold-biome aurora gate, luminary
/// directions and the animation clock. All fields sanitize in place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StellarSkyFrame {
    /// `0` full day .. `1` full night (driven by sun elevation upstream).
    pub night_factor: f32,
    /// `0` clear .. `1` fully overcast/rain. Stars never shine through it.
    pub cloud_occlusion: f32,
    /// `0..=1` cold-biome amount gating the aurora (taiga/snowy biomes).
    pub cold_biome: f32,
    /// Normalized direction toward the sun.
    pub sun_dir: [f32; 3],
    /// Sun elevation `-1..=1` (gates the solar corona).
    pub sun_elevation: f32,
    /// Normalized direction toward the moon.
    pub moon_dir: [f32; 3],
    /// Seconds; drives twinkle, aurora motion and meteor timing.
    pub time_sec: f32,
}

impl Default for StellarSkyFrame {
    fn default() -> Self {
        Self {
            night_factor: 1.0,
            cloud_occlusion: 0.0,
            cold_biome: 0.0,
            sun_dir: [0.0, -1.0, 0.0],
            sun_elevation: -1.0,
            moon_dir: [0.0, 1.0, 0.0],
            time_sec: 0.0,
        }
    }
}

impl StellarSkyFrame {
    /// Full-night, clear-sky frame.
    pub fn night() -> Self {
        Self::default()
    }

    /// Full-day, clear-sky frame (stars evaluate to zero).
    pub fn day() -> Self {
        Self {
            night_factor: 0.0,
            sun_dir: [0.0, 1.0, 0.0],
            sun_elevation: 1.0,
            moon_dir: [0.0, -1.0, 0.0],
            ..Self::default()
        }
    }

    /// Sanitize all fields into their documented ranges.
    pub fn sanitized(&self) -> Self {
        Self {
            night_factor: finite_or_zero(self.night_factor).clamp(0.0, 1.0),
            cloud_occlusion: finite_or_zero(self.cloud_occlusion).clamp(0.0, 1.0),
            cold_biome: finite_or_zero(self.cold_biome).clamp(0.0, 1.0),
            sun_dir: normalize_or(self.sun_dir, [0.0, 1.0, 0.0]),
            sun_elevation: finite_or_zero(self.sun_elevation).clamp(-1.0, 1.0),
            moon_dir: normalize_or(self.moon_dir, [0.0, -1.0, 0.0]),
            time_sec: finite_or_zero(self.time_sec).max(0.0),
        }
    }
}

/// WGSL for the opt-in procedural stellar sky dome.
///
/// Fullscreen-triangle fragment shader (no textures, no samplers — every
/// term is procedural) that must be drawn with an additive blend
/// (`SRC_ALPHA, ONE`): `alpha` carries the peak channel so dim emitters
/// composite correctly. Field order of [`StellarSkyGpuUniform`] is mirrored
/// by the `StellarSkyUniform` struct below; keep them in sync.
///
/// Terms: multi-magnitude blackbody starfield with pixel-friendly points
/// and gentle twinkle, tilted Milky Way band with fbm dust lanes,
/// cold-biome aurora curtains, rare meteors, HDR solar corona and moon
/// earthshine. Night-side emitters are multiplied by
/// `night * (1 - cloud_occlusion)` and the exposure gain `2^-ev`, so they
/// can never appear by day or through rain overcast, and dark adaptation
/// (`ev < 0`) reveals the faint field while a bright scene (`ev > +2`)
/// suppresses everything below first magnitude.
pub const STELLAR_SKY_WGSL: &str = r#"
// Uniform block — field order MUST match `StellarSkyGpuUniform` in
// world_env_pass.rs (nine vec4 lanes, 144 bytes).
struct StellarSkyUniform {
    cam_forward: vec4<f32>, // xyz forward, w = tan(half vertical fov)
    cam_right: vec4<f32>,   // xyz right,   w = aspect
    cam_up: vec4<f32>,      // xyz up,      w = time_sec
    gates: vec4<f32>,       // x enabled, y night, z cloud_occlusion, w cold_biome
    style: vec4<f32>,       // x star_density, y milky_way, z aurora, w meteor_rate
    exposure: vec4<f32>,    // x exposure_ev, y solar_corona, z moon_earthshine, w reserved
    sun_dir: vec4<f32>,     // xyz toward sun, w = sun_elevation
    moon_dir: vec4<f32>,    // xyz toward moon
    nebula: vec4<f32>,      // xyz milky-way tint
};

@group(0) @binding(0) var<uniform> sky: StellarSkyUniform;

struct StellarSkyVertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vertex_index: u32) -> StellarSkyVertexOutput {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    var out: StellarSkyVertexOutput;
    out.position = vec4<f32>(positions[vertex_index], 0.0, 1.0);
    out.ndc = positions[vertex_index];
    return out;
}

fn view_dir(ndc: vec2<f32>) -> vec3<f32> {
    let tan_fov = max(sky.cam_forward.w, 0.05);
    let aspect = max(sky.cam_right.w, 0.05);
    let dir = sky.cam_forward.xyz
        + sky.cam_right.xyz * (ndc.x * tan_fov * aspect)
        + sky.cam_up.xyz * (ndc.y * tan_fov);
    return normalize(dir);
}

fn hash13(p: vec3<f32>) -> f32 {
    var q = fract(p * 0.1031);
    let d = dot(q, q.yzx + vec3<f32>(33.33));
    q = fract(q + vec3<f32>(d));
    return fract((q.x + q.y) * q.z);
}

fn hash12(p: vec2<f32>) -> f32 {
    var q = fract(p * vec2<f32>(0.1031));
    let d = dot(q, q.yx + vec2<f32>(33.33));
    q = fract(q + vec2<f32>(d));
    return fract(q.x * q.y);
}

fn vnoise2(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = hash12(i);
    let b = hash12(i + vec2<f32>(1.0, 0.0));
    let c = hash12(i + vec2<f32>(0.0, 1.0));
    let d = hash12(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

fn fbm2(p: vec2<f32>) -> f32 {
    var sum = 0.0;
    var amp = 0.5;
    var q = p;
    for (var k = 0; k < 3; k = k + 1) {
        sum = sum + amp * vnoise2(q);
        q = q * 2.03 + vec2<f32>(17.3, 9.1);
        amp = amp * 0.5;
    }
    return sum;
}

// Blackbody temperature -> linear-ish RGB via the standard Planckian
// locus approximation (Tanner-Helland style): O/B blue-white, A white,
// F/G golden, K/M warm orange-red.
fn star_blackbody_rgb(temp_k: f32) -> vec3<f32> {
    let t = clamp(temp_k, 1000.0, 40000.0) / 100.0;
    var r: f32;
    var g: f32;
    var b: f32;
    if (t <= 66.0) {
        r = 255.0;
        g = clamp(99.4708025861 * log(t) - 161.1195681661, 0.0, 255.0);
        b = select(
            0.0,
            clamp(138.5177312231 * log(t - 10.0) - 305.0447927307, 0.0, 255.0),
            t > 19.0,
        );
    } else {
        r = clamp(329.698727446 * pow(t - 60.0, -0.1332047592), 0.0, 255.0);
        g = clamp(288.1221695283 * pow(t - 60.0, -0.0755148492), 0.0, 255.0);
        b = 255.0;
    }
    return vec3<f32>(r, g, b) * (1.0 / 255.0);
}

// Three cell-hash layers of point stars: each cell of `dir * freq` may
// hold one star whose flux follows a skewed magnitude distribution (rare
// bright, many faint) and whose colour follows a blackbody temperature.
fn star_field(dir: vec3<f32>, density: f32, gain: f32, time: f32) -> vec3<f32> {
    var acc = vec3<f32>(0.0);
    let freqs = array<f32, 3>(26.0, 48.0, 84.0);
    let gains = array<f32, 3>(1.0, 0.45, 0.22);
    for (var i = 0; i < 3; i = i + 1) {
        let freq = freqs[i];
        let cell = floor(dir * freq);
        let h1 = hash13(cell + vec3<f32>(17.0, 31.0, 7.0));
        let h2 = hash13(cell + vec3<f32>(71.0, 13.0, 43.0));
        let h3 = hash13(cell + vec3<f32>(5.0, 59.0, 23.0));
        let jitter = vec3<f32>(h1, h2, h3) - vec3<f32>(0.5);
        let star_dir = normalize((cell + vec3<f32>(0.5) + jitter * 0.85) / freq);
        let sep = 1.0 - dot(dir, star_dir);
        let radius = 0.06 / (freq * freq);
        let core = 1.0 - smoothstep(0.0, radius, sep);
        if (core > 0.001) {
            let mag = mix(-0.6, 6.8, pow(h3, 1.7));
            var flux = pow(2.0, 1.4 - mag) * gains[i];
            flux = flux * density * mix(0.3, 1.0, h2);
            let boosted = flux * gain;
            // Dark-adaptation knee: faint members only appear once the
            // exposure gain lifts them over the visible floor, so a bright
            // scene keeps only the first-magnitude outliers.
            let visible = boosted * smoothstep(0.012, 0.09, boosted);
            let temp = 2300.0 + 39000.0 * pow(h1, 2.2);
            let twinkle = 0.72 + 0.28 * sin(time * (1.5 + 4.0 * h2) + h3 * 40.0);
            acc = acc + star_blackbody_rgb(temp) * (visible * core * core * twinkle);
        }
    }
    return acc;
}

// Tilted galactic plane with fbm dust lanes carved out of the band.
fn milky_way(dir: vec3<f32>, intensity: f32, time: f32, tint: vec3<f32>) -> vec3<f32> {
    let normal = normalize(vec3<f32>(0.35, 0.80, 0.49));
    let lat = dot(dir, normal);
    let band = exp(-lat * lat / 0.10);
    let axis = normalize(cross(normal, vec3<f32>(0.0, 1.0, 0.0)));
    let binormal = cross(normal, axis);
    let uv = vec2<f32>(dot(dir, axis), dot(dir, binormal)) * 6.0;
    let glow_noise = fbm2(uv + vec2<f32>(time * 0.004, 0.0));
    let dust = fbm2(uv * 1.7 + vec2<f32>(4.2, 9.7));
    let lane = smoothstep(0.45, 0.75, dust) * band;
    let glow = band * (0.35 + 0.65 * glow_noise);
    let core = exp(-lat * lat / 0.015);
    let col = mix(
        vec3<f32>(0.45, 0.55, 0.95),
        vec3<f32>(1.0, 0.80, 0.58),
        0.3 + 0.7 * core,
    );
    return col * tint * glow * intensity * (1.0 - lane * 0.85);
}

// Cold-biome aurora curtains: a wavy band at mid/high elevation with
// vertical green->violet gradient and fine ray striations. Callers gate
// `strength` by cold biome and night; this function additionally refuses
// directions below the horizon.
fn aurora(dir: vec3<f32>, strength: f32, time: f32) -> vec3<f32> {
    if (dir.y < 0.02 || strength <= 0.0) {
        return vec3<f32>(0.0);
    }
    let az = atan2(dir.z, dir.x);
    let wave = sin(az * 3.0 + time * 0.22) * 0.5 + sin(az * 7.0 - time * 0.13) * 0.3;
    let curtain = smoothstep(0.10, 0.42, dir.y + wave * 0.18)
        * smoothstep(0.98, 0.55, dir.y);
    let rays = 0.55 + 0.45 * sin(az * 24.0 + time * 0.9 + dir.y * 9.0);
    let vertical = mix(
        vec3<f32>(0.10, 1.0, 0.42),
        vec3<f32>(0.55, 0.25, 1.0),
        smoothstep(0.35, 0.9, dir.y),
    );
    return vertical * curtain * rays * strength;
}

// Rare directional meteor: one hashed event per `period` seconds, visible
// for `life` of the period as a gaussian streak whose head slides across
// the tangent plane.
fn meteor(dir: vec3<f32>, rate: f32, time: f32) -> f32 {
    if (rate <= 0.001) {
        return 0.0;
    }
    let period = 24.0 / max(rate, 0.05);
    let bucket = floor(time / period);
    let h = hash13(vec3<f32>(bucket, 11.3, 5.7));
    if (h > rate * 0.06) {
        return 0.0;
    }
    let phase = fract(time / period);
    let life = 0.7;
    if (phase > life) {
        return 0.0;
    }
    let az = h * 6.2831853;
    let el = 0.35 + 0.5 * fract(h * 7.31);
    let ev_dir = normalize(vec3<f32>(cos(az) * cos(el), sin(el), sin(az) * cos(el)));
    let up_ref = select(
        vec3<f32>(0.0, 1.0, 0.0),
        vec3<f32>(1.0, 0.0, 0.0),
        abs(ev_dir.y) > 0.9,
    );
    let streak_tangent = normalize(cross(ev_dir, up_ref));
    let streak_normal = cross(ev_dir, streak_tangent);
    let tangent = dir - ev_dir * dot(dir, ev_dir);
    let tl = length(tangent);
    if (tl < 1.0e-4) {
        return 0.0;
    }
    let tnorm = tangent / tl;
    let x = dot(tnorm, streak_tangent);
    let y = dot(tnorm, streak_normal);
    let head = mix(0.9, -0.9, phase / life);
    let dx = x - head;
    let streak = exp(-dx * dx / 0.012) * exp(-y * y / 0.0007) * (1.0 - phase / life);
    return streak * 2.4;
}

// HDR solar corona: tight hot core plus a wide warm halo around the sun.
fn sun_corona(dir: vec3<f32>, sun_dir: vec3<f32>, strength: f32, dayness: f32) -> vec3<f32> {
    let mu = clamp(dot(dir, sun_dir), 0.0, 1.0);
    let glow = pow(mu, 350.0) * 2.4 + pow(mu, 24.0) * 0.30;
    return vec3<f32>(1.0, 0.85, 0.60) * glow * strength * dayness;
}

// Moon earthshine: a tight cool glow on the lunar disc plus a faint blue
// fill over the whole night hemisphere.
fn moon_earthshine(dir: vec3<f32>, moon_dir: vec3<f32>, strength: f32, night: f32) -> vec3<f32> {
    let mu = clamp(dot(dir, moon_dir), 0.0, 1.0);
    let glow = pow(mu, 500.0) * 1.4 + pow(mu, 30.0) * 0.12;
    let fill = vec3<f32>(0.05, 0.08, 0.16) * (0.6 + 0.4 * mu);
    return (vec3<f32>(0.75, 0.82, 1.0) * glow + fill) * strength * night;
}

@fragment
fn fs_main(input: StellarSkyVertexOutput) -> @location(0) vec4<f32> {
    let dir = view_dir(input.ndc);
    let enabled = sky.gates.x;
    let night = clamp(sky.gates.y, 0.0, 1.0);
    let cloud = clamp(sky.gates.z, 0.0, 1.0);
    let cold = clamp(sky.gates.w, 0.0, 1.0);
    // Stars, the Milky Way, aurora and meteors are night-side emitters:
    // `darkness` suppresses all of them by day AND by overcast cloud, so
    // they can never shine through a rain deck.
    let darkness = night * (1.0 - cloud);
    let gain = clamp(pow(2.0, -clamp(sky.exposure.x, -8.0, 8.0)), 0.02, 50.0);
    var rgb = vec3<f32>(0.0);
    if (enabled > 0.5) {
        let time = sky.cam_up.w;
        rgb = rgb + star_field(dir, clamp(sky.style.x, 0.0, 1.0), gain, time) * darkness;
        rgb = rgb + milky_way(
            dir,
            clamp(sky.style.y, 0.0, 1.5),
            time,
            sky.nebula.rgb,
        ) * gain * darkness;
        let aurora_strength = clamp(sky.style.z, 0.0, 1.0) * cold;
        rgb = rgb + aurora(dir, aurora_strength, time) * gain * darkness * 1.2;
        rgb = rgb + vec3<f32>(0.75, 0.85, 1.0)
            * meteor(dir, clamp(sky.style.w, 0.0, 1.0), time) * gain * darkness * 2.0;
        let sun_day = smoothstep(-0.05, 0.15, sky.sun_dir.w);
        rgb = rgb + sun_corona(
            dir,
            sky.sun_dir.xyz,
            clamp(sky.exposure.y, 0.0, 2.0),
            sun_day,
        ) * (1.0 - cloud * 0.6);
        rgb = rgb + moon_earthshine(
            dir,
            sky.moon_dir.xyz,
            clamp(sky.exposure.z, 0.0, 2.0),
            night,
        ) * (1.0 - cloud * 0.5);
    }
    let peak = max(rgb.r, max(rgb.g, rgb.b));
    return vec4<f32>(rgb, clamp(peak, 0.0, 1.0));
}
"#;

/// GPU uniform payload for [`STELLAR_SKY_WGSL`]. Field order mirrors the
/// `StellarSkyUniform` struct in the shader; `bytemuck::bytes_of` uploads it
/// directly.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct StellarSkyGpuUniform {
    pub cam_forward: [f32; 4],
    pub cam_right: [f32; 4],
    pub cam_up: [f32; 4],
    pub gates: [f32; 4],
    pub style: [f32; 4],
    pub exposure: [f32; 4],
    pub sun_dir: [f32; 4],
    pub moon_dir: [f32; 4],
    pub nebula: [f32; 4],
}

/// Build the [`StellarSkyGpuUniform`] for one frame. `forward`/`right`/`up`
/// are the camera basis (normalized), `tan_half_fov` the tangent of the
/// half vertical field of view, `aspect` width/height.
pub fn stellar_sky_gpu_uniform(
    profile: &StellarSkyProfile,
    frame: &StellarSkyFrame,
    forward: [f32; 3],
    right: [f32; 3],
    up: [f32; 3],
    tan_half_fov: f32,
    aspect: f32,
) -> StellarSkyGpuUniform {
    let p = profile.sanitized();
    let f = frame.sanitized();
    let forward = normalize_or(forward, [0.0, 0.0, -1.0]);
    let right = normalize_or(right, [1.0, 0.0, 0.0]);
    let up = normalize_or(up, [0.0, 1.0, 0.0]);
    StellarSkyGpuUniform {
        cam_forward: [
            forward[0],
            forward[1],
            forward[2],
            if tan_half_fov.is_finite() {
                tan_half_fov.max(0.05)
            } else {
                0.7
            },
        ],
        cam_right: [
            right[0],
            right[1],
            right[2],
            if aspect.is_finite() {
                aspect.max(0.05)
            } else {
                1.0
            },
        ],
        cam_up: [up[0], up[1], up[2], f.time_sec],
        gates: [
            if p.enabled { 1.0 } else { 0.0 },
            f.night_factor,
            f.cloud_occlusion,
            f.cold_biome,
        ],
        style: [
            p.star_density,
            p.milky_way_intensity,
            p.aurora_strength,
            p.meteor_rate,
        ],
        exposure: [
            p.exposure_ev,
            p.solar_corona_strength,
            p.moon_earthshine_strength,
            0.0,
        ],
        sun_dir: [f.sun_dir[0], f.sun_dir[1], f.sun_dir[2], f.sun_elevation],
        moon_dir: [f.moon_dir[0], f.moon_dir[1], f.moon_dir[2], 0.0],
        nebula: [p.nebula_tint_rgb[0], p.nebula_tint_rgb[1], p.nebula_tint_rgb[2], 0.0],
    }
}

// ---------------------------------------------------------------------------
// CPU mirror of STELLAR_SKY_WGSL
// ---------------------------------------------------------------------------
//
// `evaluate_stellar_sky` replays the shader's math on the CPU so tests (and
// any future CPU fallback) see identical gating: `enabled == false`, day
// (`night_factor == 0`) and overcast (`cloud_occlusion == 1`) all evaluate
// to exactly black, and `exposure_ev` drives the same `2^-ev` gain.

fn stellar_lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn stellar_smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn stellar_dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn stellar_fract(x: f32) -> f32 {
    x - x.floor()
}

fn stellar_hash13(p: [f32; 3]) -> f32 {
    let mut q = [
        stellar_fract(p[0] * 0.1031),
        stellar_fract(p[1] * 0.1031),
        stellar_fract(p[2] * 0.1031),
    ];
    let d = q[0] * (q[1] + 33.33) + q[1] * (q[2] + 33.33) + q[2] * (q[0] + 33.33);
    q = [
        stellar_fract(q[0] + d),
        stellar_fract(q[1] + d),
        stellar_fract(q[2] + d),
    ];
    stellar_fract((q[0] + q[1]) * q[2])
}

fn stellar_hash12(p: [f32; 2]) -> f32 {
    let mut q = [stellar_fract(p[0] * 0.1031), stellar_fract(p[1] * 0.1031)];
    let d = q[0] * (q[1] + 33.33) + q[1] * (q[0] + 33.33);
    q = [stellar_fract(q[0] + d), stellar_fract(q[1] + d)];
    stellar_fract(q[0] * q[1])
}

fn stellar_vnoise2(p: [f32; 2]) -> f32 {
    let i = [p[0].floor(), p[1].floor()];
    let f = [stellar_fract(p[0]), stellar_fract(p[1])];
    let u = [f[0] * f[0] * (3.0 - 2.0 * f[0]), f[1] * f[1] * (3.0 - 2.0 * f[1])];
    let a = stellar_hash12(i);
    let b = stellar_hash12([i[0] + 1.0, i[1]]);
    let c = stellar_hash12([i[0], i[1] + 1.0]);
    let d = stellar_hash12([i[0] + 1.0, i[1] + 1.0]);
    stellar_lerp(stellar_lerp(a, b, u[0]), stellar_lerp(c, d, u[0]), u[1])
}

fn stellar_fbm2(p: [f32; 2]) -> f32 {
    let mut sum = 0.0;
    let mut amp = 0.5;
    let mut q = p;
    for _ in 0..3 {
        sum += amp * stellar_vnoise2(q);
        q = [q[0] * 2.03 + 17.3, q[1] * 2.03 + 9.1];
        amp *= 0.5;
    }
    sum
}

/// Blackbody temperature (`1000..=40000` K clamped) to linear-ish RGB via
/// the Planckian-locus approximation — the CPU twin of the WGSL
/// `star_blackbody_rgb`: O/B blue-white, A white, F/G golden, K/M orange-red.
pub fn star_blackbody_rgb(temp_k: f32) -> [f32; 3] {
    let t = if temp_k.is_finite() {
        temp_k.clamp(1000.0, 40000.0) / 100.0
    } else {
        65.0
    };
    let (r, g, b) = if t <= 66.0 {
        let g = (99.470_8 * t.ln() - 161.119_57).clamp(0.0, 255.0);
        let b = if t > 19.0 {
            (138.517_73 * (t - 10.0).ln() - 305.044_8).clamp(0.0, 255.0)
        } else {
            0.0
        };
        (255.0, g, b)
    } else {
        let r = (329.698_73 * (t - 60.0).powf(-0.133_204_76)).clamp(0.0, 255.0);
        let g = (288.122_16 * (t - 60.0).powf(-0.075_514_846)).clamp(0.0, 255.0);
        (r, g, 255.0)
    };
    [r / 255.0, g / 255.0, b / 255.0]
}

/// Exposure gain shared by the shader and this mirror: `2^-ev` clamped to
/// `0.02..=50`. Dark adaptation (`ev < 0`) amplifies faint emitters; a
/// bright-torch exposure (`ev > +2`) crushes them below the visibility knee.
pub fn stellar_exposure_gain(exposure_ev: f32) -> f32 {
    let ev = finite_or_zero(exposure_ev).clamp(-8.0, 8.0);
    (2.0f32).powf(-ev).clamp(0.02, 50.0)
}

fn stellar_star_field(dir: [f32; 3], density: f32, gain: f32, time: f32) -> [f32; 3] {
    const FREQS: [f32; 3] = [26.0, 48.0, 84.0];
    const GAINS: [f32; 3] = [1.0, 0.45, 0.22];
    let mut acc = [0.0; 3];
    for i in 0..3 {
        let freq = FREQS[i];
        let cell = [
            (dir[0] * freq).floor(),
            (dir[1] * freq).floor(),
            (dir[2] * freq).floor(),
        ];
        let h1 = stellar_hash13([cell[0] + 17.0, cell[1] + 31.0, cell[2] + 7.0]);
        let h2 = stellar_hash13([cell[0] + 71.0, cell[1] + 13.0, cell[2] + 43.0]);
        let h3 = stellar_hash13([cell[0] + 5.0, cell[1] + 59.0, cell[2] + 23.0]);
        let jitter = [h1 - 0.5, h2 - 0.5, h3 - 0.5];
        let star_dir = normalize_or(
            [
                (cell[0] + 0.5 + jitter[0] * 0.85) / freq,
                (cell[1] + 0.5 + jitter[1] * 0.85) / freq,
                (cell[2] + 0.5 + jitter[2] * 0.85) / freq,
            ],
            dir,
        );
        let sep = 1.0 - stellar_dot(dir, star_dir);
        let radius = 0.06 / (freq * freq);
        let core = 1.0 - stellar_smoothstep(0.0, radius, sep);
        if core > 0.001 {
            let mag = stellar_lerp(-0.6, 6.8, h3.powf(1.7));
            let mut flux = 2.0f32.powf(1.4 - mag) * GAINS[i];
            flux *= density * stellar_lerp(0.3, 1.0, h2);
            let boosted = flux * gain;
            let visible = boosted * stellar_smoothstep(0.012, 0.09, boosted);
            let temp = 2300.0 + 39000.0 * h1.powf(2.2);
            let twinkle = 0.72 + 0.28 * (time * (1.5 + 4.0 * h2) + h3 * 40.0).sin();
            let rgb = star_blackbody_rgb(temp);
            let k = visible * core * core * twinkle;
            for c in 0..3 {
                acc[c] += rgb[c] * k;
            }
        }
    }
    acc
}

fn stellar_milky_way(dir: [f32; 3], intensity: f32, time: f32, tint: [f32; 3]) -> [f32; 3] {
    let normal = normalize_or([0.35, 0.80, 0.49], [0.0, 1.0, 0.0]);
    let lat = stellar_dot(dir, normal);
    let band = (-lat * lat / 0.10).exp();
    // In-plane basis for the dust coordinates.
    let up_ref = if normal[1].abs() > 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let axis = normalize_or(cross3(normal, up_ref), [1.0, 0.0, 0.0]);
    let binormal = cross3(normal, axis);
    let uv = [
        stellar_dot(dir, axis) * 6.0,
        stellar_dot(dir, binormal) * 6.0,
    ];
    let glow_noise = stellar_fbm2([uv[0] + time * 0.004, uv[1]]);
    let dust = stellar_fbm2([uv[0] * 1.7 + 4.2, uv[1] * 1.7 + 9.7]);
    let lane = stellar_smoothstep(0.45, 0.75, dust) * band;
    let glow = band * (0.35 + 0.65 * glow_noise);
    let core = (-lat * lat / 0.015).exp();
    let edge = [0.45, 0.55, 0.95];
    let core_col = [1.0, 0.80, 0.58];
    let mut col = [0.0; 3];
    for c in 0..3 {
        col[c] = stellar_lerp(edge[c], core_col[c], 0.3 + 0.7 * core) * tint[c];
    }
    let k = glow * intensity * (1.0 - lane * 0.85);
    [col[0] * k, col[1] * k, col[2] * k]
}

fn stellar_aurora(dir: [f32; 3], strength: f32, time: f32) -> [f32; 3] {
    if dir[1] < 0.02 || strength <= 0.0 {
        return [0.0; 3];
    }
    let az = dir[2].atan2(dir[0]);
    let wave = (az * 3.0 + time * 0.22).sin() * 0.5 + (az * 7.0 - time * 0.13).sin() * 0.3;
    let curtain = stellar_smoothstep(0.10, 0.42, dir[1] + wave * 0.18)
        * stellar_smoothstep(0.98, 0.55, dir[1]);
    let rays = 0.55 + 0.45 * (az * 24.0 + time * 0.9 + dir[1] * 9.0).sin();
    let t = stellar_smoothstep(0.35, 0.9, dir[1]);
    let green = [0.10, 1.0, 0.42];
    let violet = [0.55, 0.25, 1.0];
    let k = curtain * rays * strength;
    [
        stellar_lerp(green[0], violet[0], t) * k,
        stellar_lerp(green[1], violet[1], t) * k,
        stellar_lerp(green[2], violet[2], t) * k,
    ]
}

fn stellar_meteor(dir: [f32; 3], rate: f32, time: f32) -> f32 {
    if rate <= 0.001 {
        return 0.0;
    }
    let period = 24.0 / rate.max(0.05);
    let bucket = (time / period).floor();
    let h = stellar_hash13([bucket, 11.3, 5.7]);
    if h > rate * 0.06 {
        return 0.0;
    }
    let phase = stellar_fract(time / period);
    let life = 0.7;
    if phase > life {
        return 0.0;
    }
    let az = h * std::f32::consts::TAU;
    let el = 0.35 + 0.5 * stellar_fract(h * 7.31);
    let ev_dir = normalize_or(
        [(az.cos() * el.cos()), el.sin(), (az.sin() * el.cos())],
        [0.0, 1.0, 0.0],
    );
    let up_ref = if ev_dir[1].abs() > 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let streak_tangent = normalize_or(cross3(ev_dir, up_ref), [1.0, 0.0, 0.0]);
    let streak_normal = cross3(ev_dir, streak_tangent);
    let tangent = [
        dir[0] - ev_dir[0] * stellar_dot(dir, ev_dir),
        dir[1] - ev_dir[1] * stellar_dot(dir, ev_dir),
        dir[2] - ev_dir[2] * stellar_dot(dir, ev_dir),
    ];
    let tl = (stellar_dot(tangent, tangent)).sqrt();
    if tl < 1.0e-4 {
        return 0.0;
    }
    let tnorm = [tangent[0] / tl, tangent[1] / tl, tangent[2] / tl];
    let x = stellar_dot(tnorm, streak_tangent);
    let y = stellar_dot(tnorm, streak_normal);
    let head = stellar_lerp(0.9, -0.9, phase / life);
    let dx = x - head;
    ((-dx * dx / 0.012).exp() * (-y * y / 0.0007).exp() * (1.0 - phase / life)) * 2.4
}

fn stellar_sun_corona(dir: [f32; 3], sun_dir: [f32; 3], strength: f32, dayness: f32) -> [f32; 3] {
    let mu = stellar_dot(dir, sun_dir).clamp(0.0, 1.0);
    let glow = mu.powf(350.0) * 2.4 + mu.powf(24.0) * 0.30;
    let k = glow * strength * dayness;
    [k, k * 0.85, k * 0.60]
}

fn stellar_moon_earthshine(
    dir: [f32; 3],
    moon_dir: [f32; 3],
    strength: f32,
    night: f32,
) -> [f32; 3] {
    let mu = stellar_dot(dir, moon_dir).clamp(0.0, 1.0);
    let glow = mu.powf(500.0) * 1.4 + mu.powf(30.0) * 0.12;
    let k = strength * night;
    [
        (0.75 * glow + 0.05 * (0.6 + 0.4 * mu)) * k,
        (0.82 * glow + 0.08 * (0.6 + 0.4 * mu)) * k,
        (1.00 * glow + 0.16 * (0.6 + 0.4 * mu)) * k,
    ]
}

/// CPU mirror of [`STELLAR_SKY_WGSL`]'s `fs_main`: evaluates the procedural
/// night-sky radiance for a unit `view_dir`. Returns linear-ish HDR RGB;
/// disabled profiles, full day and full overcast all return exact black.
pub fn evaluate_stellar_sky(
    profile: &StellarSkyProfile,
    frame: &StellarSkyFrame,
    view_dir: [f32; 3],
) -> [f32; 3] {
    let p = profile.sanitized();
    let f = frame.sanitized();
    let dir = normalize_or(view_dir, [0.0, 0.0, -1.0]);
    if !p.enabled {
        return [0.0; 3];
    }
    let darkness = f.night_factor * (1.0 - f.cloud_occlusion);
    let gain = stellar_exposure_gain(p.exposure_ev);
    let time = f.time_sec;
    let mut rgb = [0.0; 3];
    let stars = stellar_star_field(dir, p.star_density, gain, time);
    let mw = stellar_milky_way(dir, p.milky_way_intensity, time, p.nebula_tint_rgb);
    let aurora = stellar_aurora(
        dir,
        p.aurora_strength * f.cold_biome,
        time,
    );
    let meteor = stellar_meteor(dir, p.meteor_rate, time);
    for c in 0..3 {
        rgb[c] += (stars[c] + mw[c] * gain + aurora[c] * gain * 1.2)
            * darkness
            + [0.75, 0.85, 1.0][c] * meteor * gain * darkness * 2.0;
    }
    let sun_day = stellar_smoothstep(-0.05, 0.15, f.sun_elevation);
    let corona = stellar_sun_corona(dir, f.sun_dir, p.solar_corona_strength, sun_day);
    let earthshine = stellar_moon_earthshine(
        dir,
        f.moon_dir,
        p.moon_earthshine_strength,
        f.night_factor,
    );
    for c in 0..3 {
        rgb[c] += corona[c] * (1.0 - f.cloud_occlusion * 0.6)
            + earthshine[c] * (1.0 - f.cloud_occlusion * 0.5);
    }
    rgb
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `ClientLevel.getThunderLevel` reaches `getCloudColor`: a thunderstorm
    /// must darken the deck on top of the rain blend. This fails against the
    /// retired `CLOUD_THUNDER_LEVEL_UNAVAILABLE` carrier, which pinned the
    /// thunder lane at zero.
    #[test]
    fn cloud_deck_applies_the_thunder_blend() {
        let mut rainy = CelestialWeatherFrame {
            rain_level: 1.0,
            ..CelestialWeatherFrame::default()
        };
        let mut vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];
        let mut cursor = 0usize;
        write_cloud_deck(&mut vertices, &mut cursor, &rainy);
        assert_eq!(cursor, 1, "one cloud deck quad");
        let rain_tint = vertices[0].tint;
        let rain_luma = rain_tint[0] + rain_tint[1] + rain_tint[2];

        rainy.thunder_level = 1.0;
        let mut vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];
        let mut cursor = 0usize;
        write_cloud_deck(&mut vertices, &mut cursor, &rainy);
        assert_eq!(cursor, 1);
        let storm_tint = vertices[0].tint;
        let storm_luma = storm_tint[0] + storm_tint[1] + storm_tint[2];
        assert!(
            storm_luma < rain_luma - 0.01,
            "a thunderstorm deck must be darker than rain alone: {storm_tint:?} vs {rain_tint:?}"
        );
        // Every channel keeps the deck's bottom-face shade (`0.7`) applied.
        assert!(storm_tint.iter().all(|channel| *channel > 0.0));
    }

    /// `renderSky`'s dark void plane: the gate is `camera.y - horizon < 0`, and
    /// the disc is `buildSkyDisc(tessellator, -16.0f)` translated by `12`.
    #[test]
    fn void_plane_gate_matches_render_sky() {
        assert_eq!(vanilla_horizon_height(DIMENSION_KIND_OVERWORLD), 63.0);
        assert_eq!(vanilla_horizon_height(DIMENSION_KIND_NETHER), 0.0);
        assert_eq!(vanilla_horizon_height(DIMENSION_KIND_END), 0.0);
        // A normal Overworld frame sits above sea level: nothing draws.
        assert!(!vanilla_void_plane_visible(70.0, Some(63.0)));
        // A player in the void is below the horizon and sees the disc.
        assert!(vanilla_void_plane_visible(20.0, Some(63.0)));
        // No horizon fact supplied -> the gate stays shut (observable `0` quads).
        assert!(!vanilla_void_plane_visible(20.0, None));
        assert_eq!(
            vanilla_horizon_height(DIMENSION_KIND_OVERWORLD),
            VANILLA_OVERWORLD_HORIZON_HEIGHT
        );
    }

    /// The disc's geometry: eight fan triangles at `camera.y + 12 - 16`, rim
    /// radius `512`, opaque black, on the dedicated void-plane texture lane.
    #[test]
    fn void_plane_geometry_matches_build_sky_disc() {
        let camera = [10.0f32, 20.0, -5.0];
        let mut vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];
        let mut cursor = 0usize;
        let written = write_void_plane(&mut vertices, &mut cursor, camera);
        assert_eq!(written, VOID_PLANE_QUAD_COUNT);
        assert_eq!(VOID_PLANE_QUAD_COUNT, 8, "nine rim points = eight triangles");
        let y = 20.0 + VANILLA_DARK_SKY_TRANSLATE_Y + VANILLA_DARK_SKY_DISC_Y;
        assert!((y - 16.0).abs() < 1.0e-6, "camera.y - 4");
        let mut max_radius: f32 = 0.0;
        for vertex in vertices.iter().take(written * 4) {
            assert!((vertex.position[1] - y).abs() < 1.0e-6, "flat disc");
            assert_eq!(vertex.data[2], TEXTURE_VOID_PLANE);
            assert_eq!(vertex.data[3], 1.0, "opaque alpha");
            let dx = vertex.position[0] - camera[0];
            let dz = vertex.position[2] - camera[2];
            max_radius = max_radius.max(dx.hypot(dz));
        }
        assert!(
            (max_radius - VANILLA_DARK_SKY_RADIUS).abs() < 1.0e-3,
            "rim radius must be 512 blocks, got {max_radius}"
        );
    }


    fn camera_frame(position: [f32; 3], rain_level: f32) -> CelestialWeatherFrame {
        CelestialWeatherFrame {
            camera: Camera {
                position,
                ..Camera::default()
            },
            rain_level,
            ..CelestialWeatherFrame::default()
        }
    }

    #[test]
    fn vanilla_cloud_deck_spans_twelve_blocks_per_texel_and_drifts() {
        let mut frame = CelestialWeatherFrame::default();
        let mut vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];
        let mut quads = 0;
        write_cloud_deck(&mut vertices, &mut quads, &frame);
        assert_eq!(quads, 1);
        assert_eq!(vertices[0].position[1], 192.33);
        assert_eq!(vertices[0].data[3], 0.8);
        let width = vertices[1].position[0] - vertices[0].position[0];
        let uv_width = vertices[1].data[0] - vertices[0].data[0];
        assert!((uv_width * 3072.0 - width).abs() < 0.001);

        let original_u = vertices[0].data[0];
        frame.time_secs = 20.0;
        quads = 0;
        write_cloud_deck(&mut vertices, &mut quads, &frame);
        assert!(((vertices[0].data[0] - original_u) * 3072.0 - 12.0).abs() < 0.001);
    }

    /// Vanilla `renderClouds` is wrapped in `if (!Float.isNaN(getCloudHeight()))`
    /// (`DimensionSpecialEffects` subclasses that have no cloud layer return
    /// `NaN`), so a dimension with no cloud height draws no deck. Substituting
    /// the Overworld altitude there would paint a cloud plane in a sky that
    /// vanilla leaves empty.
    #[test]
    fn cloud_deck_needs_a_finite_dimension_height() {
        let mut frame = CelestialWeatherFrame {
            cloud_height: f32::NAN,
            ..CelestialWeatherFrame::default()
        };
        let mut vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];
        let mut quads = 0;
        write_cloud_deck(&mut vertices, &mut quads, &frame);
        assert_eq!(quads, 0, "NaN cloud height must emit no deck");
        assert!(vanilla_cloud_deck_plane(frame.camera.position, frame.cloud_height).is_none());

        frame.cloud_height = f32::INFINITY;
        quads = 0;
        write_cloud_deck(&mut vertices, &mut quads, &frame);
        assert_eq!(quads, 0, "infinite cloud height must emit no deck");
    }

    /// Vanilla `renderSnowAndRain` walks one `(2 * l + 1)²` window of integer
    /// columns: nothing outside `floor(camX) ± l`, and at most one quad per
    /// column (offsets 119-147).
    #[test]
    fn precipitation_window_is_the_vanilla_21x21_column_grid() {
        let frame = camera_frame([0.5, 64.0, 0.5], 1.0);
        let open_sky =
            OpenSkyPrecipitationColumns::for_frame(&frame, PRECIPITATION_COLUMN_RADIUS_FANCY);
        let mut vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];
        let mut quads = 0;
        let counts = write_precipitation_columns(
            &mut vertices,
            &mut quads,
            &frame,
            PRECIPITATION_COLUMN_RADIUS_FANCY,
            |x, z| open_sky.column(x, z),
        );
        assert_eq!(quads, PRECIPITATION_COLUMN_QUAD_CAPACITY);
        assert_eq!(counts.rain, PRECIPITATION_COLUMN_QUAD_CAPACITY as u32);
        assert_eq!(counts.snow, 0);
        assert_eq!(counts.total(), quads as u32);
        // Fast graphics halves the window to `11 × 11`.
        let mut fast_vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];
        let mut fast_quads = 0;
        let fast = write_precipitation_columns(
            &mut fast_vertices,
            &mut fast_quads,
            &frame,
            PRECIPITATION_COLUMN_RADIUS_FAST,
            |x, z| open_sky.column(x, z),
        );
        assert_eq!(fast.total(), 121);
        assert_eq!(fast_quads, 121);

        // Every quad is one block wide, centred on its own column, and every
        // vertex is finite (the column under the camera is the `dx == dz == 0`
        // case vanilla divides by zero on).
        for quad in 0..quads {
            let base = quad * 4;
            let corners = [
                vertices[base].position,
                vertices[base + 1].position,
                vertices[base + 2].position,
                vertices[base + 3].position,
            ];
            for corner in corners {
                assert!(
                    corner[0].is_finite() && corner[1].is_finite() && corner[2].is_finite(),
                    "column quad {quad} must be finite, got {corner:?}"
                );
            }
            let span_x = corners[1][0] - corners[0][0];
            let span_z = corners[1][2] - corners[0][2];
            let width = (span_x * span_x + span_z * span_z).sqrt();
            assert!(width <= 1.0 + 1.0e-5, "column quad {quad} width {width}");
            let centre_x = (corners[0][0] + corners[1][0]) * 0.5;
            let centre_z = (corners[0][2] + corners[1][2]) * 0.5;
            assert!(centre_x.abs() <= 10.5, "column {quad} left the x window");
            assert!(centre_z.abs() <= 10.5, "column {quad} left the z window");
            // Vanilla's own vertical span: the column is clipped to the camera
            // box, so no quad reaches past `floor(camY) ± l`.
            assert_eq!(corners[0][1], 10.0);
            assert_eq!(corners[2][1], -10.0);
        }
    }

    /// The `MOTION_BLOCKING` clamp: a roof column emits nothing, an adjacent
    /// open-sky column emits a quad that starts strictly above the surface
    /// (offsets 259-314).
    #[test]
    fn precipitation_columns_are_clipped_to_the_motion_blocking_surface() {
        let frame = camera_frame([0.5, 64.0, 0.5], 1.0);
        let roof = 84; // floor(camY) + 20: a solid roof two chunks up.
        let open_sky = 44; // floor(camY) - 20: an open column below the camera.
        let mut vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];
        let mut quads = 0;
        let counts = write_precipitation_columns(
            &mut vertices,
            &mut quads,
            &frame,
            PRECIPITATION_COLUMN_RADIUS_FANCY,
            |x, z| {
                let kind = if x == 0 && z == 0 {
                    ColumnPrecipitation::Rain
                } else {
                    ColumnPrecipitation::None
                };
                PrecipitationColumn {
                    x,
                    z,
                    surface_y: roof,
                    kind,
                    light_rgb: [1.0; 3],
                }
            },
        );
        assert_eq!(counts.total(), 0, "rain must not fall indoors");
        assert_eq!(quads, 0);

        let mut quads = 0;
        let counts = write_precipitation_columns(
            &mut vertices,
            &mut quads,
            &frame,
            PRECIPITATION_COLUMN_RADIUS_FANCY,
            |x, z| {
                let kind = if x == 0 && z == 0 {
                    ColumnPrecipitation::Rain
                } else {
                    ColumnPrecipitation::None
                };
                PrecipitationColumn {
                    x,
                    z,
                    surface_y: open_sky,
                    kind,
                    light_rgb: [1.0; 3],
                }
            },
        );
        assert_eq!(counts.rain, 1);
        // `j2 = max(floor(camY) - l, surface_y)` = 54, `k2 = floor(camY) + l` =
        // 74, so the quad spans camera-relative `-10..10`, strictly above the
        // surface at 44.
        assert_eq!(vertices[0].position[1], 10.0);
        assert_eq!(vertices[2].position[1], -10.0);
        assert!(
            54 > open_sky,
            "the quad must start above the heightmap surface"
        );
    }

    /// `Rain` and `Snow` columns write their own texture index and geometry;
    /// `None` (desert, savanna, nether, end) writes nothing.
    #[test]
    fn precipitation_kinds_pick_their_own_geometry_and_none_emits_nothing() {
        let frame = camera_frame([0.5, 64.0, 0.5], 1.0);
        let kinds = [
            (0, 0, ColumnPrecipitation::Rain),
            (1, 0, ColumnPrecipitation::Snow),
            (2, 0, ColumnPrecipitation::None),
            (3, 0, ColumnPrecipitation::Rain),
        ];
        let mut vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];
        let mut quads = 0;
        let counts = write_precipitation_columns(
            &mut vertices,
            &mut quads,
            &frame,
            PRECIPITATION_COLUMN_RADIUS_FANCY,
            |x, z| {
                let kind = kinds
                    .iter()
                    .find(|entry| entry.0 == x && entry.1 == z)
                    .map(|entry| entry.2)
                    .unwrap_or(ColumnPrecipitation::None);
                PrecipitationColumn {
                    x,
                    z,
                    surface_y: 44,
                    kind,
                    light_rgb: [0.25, 0.5, 0.75],
                }
            },
        );
        assert_eq!(counts.rain, 2);
        assert_eq!(counts.snow, 1);
        assert_eq!(counts.total(), 3);
        assert_eq!(quads, 3);
        // Write order is vanilla's: Z outer, X inner.
        assert_eq!(vertices[0].data[2], TEXTURE_RAIN);
        assert_eq!(vertices[4].data[2], TEXTURE_SNOW);
        assert_eq!(vertices[8].data[2], TEXTURE_RAIN);
        // The column's lightmap sample reaches every vertex of its own quad.
        for quad in 0..quads {
            for corner in 0..4 {
                let tint = vertices[quad * 4 + corner].tint;
                assert_eq!([tint[0], tint[1], tint[2]], [0.25, 0.5, 0.75]);
            }
        }
        // Vanilla's distance falloff: `(0.5 + (1 - f * f) * 0.5) * rainLevel`
        // for rain at the column centre, `* 0.3` for snow one block out.
        assert!((vertices[0].data[3] - 1.0).abs() < 1.0e-6);
        assert!((vertices[4].data[3] - 0.797).abs() < 1.0e-6);
        // A zero rain level is vanilla's early return (offsets 13-20).
        let dry = camera_frame([0.5, 64.0, 0.5], 0.0);
        let mut quads = 0;
        let counts = write_precipitation_columns(
            &mut vertices,
            &mut quads,
            &dry,
            PRECIPITATION_COLUMN_RADIUS_FANCY,
            |x, z| PrecipitationColumn {
                x,
                z,
                surface_y: 44,
                kind: ColumnPrecipitation::Rain,
                light_rgb: [1.0; 3],
            },
        );
        assert_eq!(counts.total(), 0);
        assert_eq!(quads, 0);
    }

    /// Negative control: the invented 12-quad camera ring is gone. Columns the
    /// world says are dry emit nothing at all (the ring emitted twelve quads
    /// whatever the world contained), and the surviving quads use vanilla's
    /// column UVs (`0`/`1` across one block) instead of the ring's spiral.
    #[test]
    fn precipitation_is_column_driven_not_a_camera_ring() {
        let frame = camera_frame([0.5, 64.0, 0.5], 1.0);
        let mut vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];
        let mut quads = 0;
        let counts = write_precipitation_columns(
            &mut vertices,
            &mut quads,
            &frame,
            PRECIPITATION_COLUMN_RADIUS_FANCY,
            |x, z| PrecipitationColumn {
                x,
                z,
                surface_y: 64,
                kind: ColumnPrecipitation::None,
                light_rgb: [1.0; 3],
            },
        );
        assert_eq!(counts.total(), 0, "no world precipitation means no quads");
        assert_eq!(quads, 0);

        let open_sky =
            OpenSkyPrecipitationColumns::for_frame(&frame, PRECIPITATION_COLUMN_RADIUS_FANCY);
        let mut quads = 0;
        write_precipitation_columns(
            &mut vertices,
            &mut quads,
            &frame,
            PRECIPITATION_COLUMN_RADIUS_FANCY,
            |x, z| open_sky.column(x, z),
        );
        assert_eq!(quads, 441, "vanilla emits one quad per column of 21 x 21");
        assert_ne!(
            quads, 12,
            "the old ring emitted twelve camera-centred quads"
        );
        for quad in 0..quads {
            let u0 = vertices[quad * 4].data[0];
            let u1 = vertices[quad * 4 + 1].data[0];
            assert_eq!((u0, u1), (0.0, 1.0), "column {quad} must use vanilla UVs");
        }

        // The Nether and The End have `has_precipitation: false` in their biome
        // data, so the data-free fallback invents nothing there.
        for dimension_kind in [DIMENSION_KIND_NETHER, DIMENSION_KIND_END] {
            let mut frame = frame;
            frame.dimension_kind = dimension_kind;
            let fallback =
                OpenSkyPrecipitationColumns::for_frame(&frame, PRECIPITATION_COLUMN_RADIUS_FANCY);
            let mut quads = 0;
            let counts = write_precipitation_columns(
                &mut vertices,
                &mut quads,
                &frame,
                PRECIPITATION_COLUMN_RADIUS_FANCY,
                |x, z| fallback.column(x, z),
            );
            assert_eq!(counts.total(), 0);
            assert_eq!(quads, 0);
        }
    }

    /// The per-column generator is `java.util.Random` (vanilla's
    /// `RandomSource.create(long)`), pinned against the JDK's own sequence so a
    /// wrong LCG or gaussian cache cannot slip through unnoticed.
    #[test]
    fn precipitation_random_matches_java_util_random() {
        let mut random = PrecipitationRandom::new(0);
        // `new Random(0)`, `nextInt(31)` (`next(31)`) sequence.
        assert_eq!(random.next_bits(31), 1_569_741_360);
        assert_eq!(random.next_bits(31), 1_785_505_948);
        assert_eq!(random.next_bits(31), 516_548_029);
        assert_eq!(random.next_bits(31), 1_302_116_447);

        let mut random = PrecipitationRandom::new(42);
        // `new Random(42).nextFloat()` and the two following values.
        assert_eq!(random.next_float(), 0.727_563_7_f32);
        assert_eq!(random.next_float(), 0.054_665_208_f32);
        assert_eq!(random.next_float(), 0.683_223_4_f32);

        // `new Random(0).nextGaussian()`: the cached second variate must be
        // returned by the next call without consuming more state.
        let mut random = PrecipitationRandom::new(0);
        let first = random.next_gaussian();
        let cached = random.next_gaussian();
        assert!((first - 0.8025330637390305).abs() < 1.0e-9);
        assert!((cached + 0.9015460884175122).abs() < 1.0e-9);
    }

    /// `ClientLevel.getStarBrightness` (`fzf.i(F)` offsets 1979-2008) at the
    /// four angles the day turns on: dawn, noon, dusk and midnight. The retired
    /// linear `frac(ticks / 24000 - 0.25)` phase returned `0.281` at dawn/dusk
    /// (5.5x vanilla), so those rows fail against the old architecture rather
    /// than merely pinning a new constant.
    #[test]
    fn star_brightness_is_get_star_brightness_at_four_angles() {
        let dawn = vanilla_star_brightness(0);
        let noon = vanilla_star_brightness(6_000);
        let dusk = vanilla_star_brightness(12_000);
        let midnight = vanilla_star_brightness(18_000);
        assert!((dawn - 0.051_081).abs() < 1.0e-5, "dawn {dawn}");
        assert_eq!(noon, 0.0, "the sun is overhead at tick 6000");
        assert!((dusk - 0.051_081).abs() < 1.0e-5, "dusk {dusk}");
        assert!((midnight - 0.5).abs() < 1.0e-6, "midnight {midnight}");
        // Dawn and dusk are the same elevation in `DimensionType.timeOfDay`.
        assert!((dawn - dusk).abs() < 1.0e-6);
        // Rows where the linear phase was visibly wrong: 11_500 kept a tenth
        // of the field and 13_000 sat at the night clamp.
        let pre_dawn = vanilla_star_brightness(11_500);
        let after_dusk = vanilla_star_brightness(13_000);
        assert!((pre_dawn - 0.001_943).abs() < 1.0e-5, "11500 {pre_dawn}");
        assert!((after_dusk - 0.379_497).abs() < 1.0e-5, "13000 {after_dusk}");
        assert!(dawn < 0.1, "the retired linear phase returned 0.281 here");
        assert!(pre_dawn < 0.05, "the retired linear phase returned 0.120 here");
        // Rain suppression is `getStarBrightness * (1 - rainLevel)`
        // (`renderSky` offsets 929-957).
        assert!((vanilla_star_alpha(18_000, 0.0) - 0.5).abs() < 1.0e-6);
        assert!((vanilla_star_alpha(18_000, 0.5) - 0.25).abs() < 1.0e-6);
        assert_eq!(vanilla_star_alpha(18_000, 1.0), 0.0);
        // Non-finite rain falls back to dry rather than poisoning the lane.
        assert!((vanilla_star_alpha(18_000, f32::NAN) - 0.5).abs() < 1.0e-6);
    }

    /// `renderSky` spins the star buffer by `getTimeOfDay * 360°`
    /// (`gex.a(…)` javap offsets 565-587) and the vertex shader applies the
    /// `R_yp(-90°)` half of the pose before it, so both the angle and the
    /// transform have to be vanilla's.
    #[test]
    fn star_field_spins_with_the_dimension_type_clock() {
        let tau = std::f32::consts::TAU;
        assert!((vanilla_star_spin_angle(6_000)).abs() < 1.0e-6);
        assert!((vanilla_star_spin_angle(18_000) - tau * 0.5).abs() < 1.0e-5);
        // Dawn sits at `0.784518 * 360° = 282.4°`, replacing the linear phase's
        // `0°`.
        assert!(
            (vanilla_star_spin_angle(0).to_degrees() - 282.426).abs() < 0.01,
            "dawn spin {}",
            vanilla_star_spin_angle(0).to_degrees()
        );
        assert!(
            (vanilla_star_spin_angle(12_000).to_degrees() - 77.574).abs() < 0.01,
            "dusk spin {}",
            vanilla_star_spin_angle(12_000).to_degrees()
        );
        let shader = CELESTIAL_WEATHER_WGSL;
        for term in [
            "let angle = environment.sky_params.w;",
            "let sin_angle = sin(angle);",
            "-(world.y * sin_angle + world.z * cos_angle)",
            "world.y * cos_angle - world.z * sin_angle",
            "world = environment.camera_cloud_range.xyz + rotated;",
        ] {
            assert!(shader.contains(term), "missing star transform {term}");
        }
        // The retired spin rotated in the XY plane only and dropped the yaw.
        assert!(!shader.contains("spin.x * world.x - spin.y * world.y"));
    }

    /// The sun and moon quads are vanilla's celestial-plane quads, not camera
    /// billboards: same half extents over the same radius
    /// (`renderSky` offsets 600/640/733/828), same in-plane basis, and vanilla's
    /// own UV mapping (the moon sheet mirrored in u and flipped in v).
    #[test]
    fn celestial_quads_match_render_sky_geometry() {
        assert!((VANILLA_CELESTIAL_RADIUS - 100.0).abs() < 1.0e-6);
        assert!((VANILLA_SUN_QUAD_HALF_SIZE - 30.0).abs() < 1.0e-6);
        assert!((VANILLA_MOON_QUAD_HALF_SIZE - 20.0).abs() < 1.0e-6);

        let frame = CelestialWeatherFrame {
            camera: Camera {
                position: [8.0, 70.0, -3.0],
                far: 2_048.0,
                ..Camera::default()
            },
            world_time_ticks: 6_000,
            moon_phase: 1,
            ..CelestialWeatherFrame::default()
        };
        let mut vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];
        let mut quads = 0;
        write_celestial_billboards(&mut vertices, &mut quads, &frame);
        assert_eq!(quads, CELESTIAL_QUAD_COUNT);

        let radius = sky_distance(frame.camera.far);
        let sun_direction = compute_sun_direction(frame.world_time_ticks);
        let sun_center = add3(frame.camera.position, scale3(sun_direction, radius));
        let sun_half = radius * 0.3;
        for (corner, vertex) in vertices.iter().enumerate().take(4) {
            let p = &vertex.position;
            let offset = [
                p[0] - sun_center[0],
                p[1] - sun_center[1],
                p[2] - sun_center[2],
            ];
            // Every corner sits in the plane perpendicular to the sun.
            let planar = offset[0] * sun_direction[0]
                + offset[1] * sun_direction[1]
                + offset[2] * sun_direction[2];
            assert!(planar.abs() < 1.0e-3, "corner {corner} left the plane: {planar}");
            // `|offset| = radius * sqrt(2 * 0.3²)` — vanilla's `(±30, ±30)`
            // square at radius 100 scales exactly this way.
            let length = (offset[0] * offset[0] + offset[1] * offset[1] + offset[2] * offset[2])
                .sqrt();
            let expected = (2.0f32).sqrt() * sun_half;
            assert!(
                (length - expected).abs() < 1.0e-3,
                "corner {corner} distance {length} != {expected}"
            );
        }
        assert_eq!(vertices[0].data[2], TEXTURE_SUN);
        // Vanilla sun UVs: `(0,0), (1,0), (1,1), (0,1)` in corner order.
        assert_eq!((vertices[0].data[0], vertices[0].data[1]), (0.0, 0.0));
        assert_eq!((vertices[1].data[0], vertices[1].data[1]), (1.0, 0.0));
        assert_eq!((vertices[2].data[0], vertices[2].data[1]), (1.0, 1.0));
        assert_eq!((vertices[3].data[0], vertices[3].data[1]), (0.0, 1.0));

        // Moon: half extents 20/100 of the radius at `-radius`, u mirrored and
        // v flipped relative to the sun (`renderSky` offsets 821-926).
        let moon_uv = moon_phase_uv(frame.moon_phase);
        assert_eq!(vertices[4].data[2], TEXTURE_MOON);
        let moon_center = add3(frame.camera.position, scale3(sun_direction, -radius));
        let moon_half = radius * 0.2;
        for corner in 0..4 {
            let p = &vertices[4 + corner].position;
            let offset = [
                p[0] - moon_center[0],
                p[1] - moon_center[1],
                p[2] - moon_center[2],
            ];
            let planar = offset[0] * sun_direction[0]
                + offset[1] * sun_direction[1]
                + offset[2] * sun_direction[2];
            assert!(planar.abs() < 1.0e-3, "moon corner {corner} left the plane");
            let length = (offset[0] * offset[0] + offset[1] * offset[1] + offset[2] * offset[2])
                .sqrt();
            let expected = (2.0f32).sqrt() * moon_half;
            assert!(
                (length - expected).abs() < 1.0e-3,
                "moon corner {corner} distance {length} != {expected}"
            );
        }
        // Corner order `(-h,-h), (+h,-h), (+h,+h), (-h,+h)` → `(u1,v0), (u0,v0),
        // (u0,v1), (u1,v1)`.
        assert_eq!(
            (vertices[4].data[0], vertices[4].data[1]),
            (moon_uv[2], moon_uv[1])
        );
        assert_eq!(
            (vertices[5].data[0], vertices[5].data[1]),
            (moon_uv[0], moon_uv[1])
        );
        assert_eq!(
            (vertices[6].data[0], vertices[6].data[1]),
            (moon_uv[0], moon_uv[3])
        );
        assert_eq!(
            (vertices[7].data[0], vertices[7].data[1]),
            (moon_uv[2], moon_uv[3])
        );
        // The retired billboard was `0.075 / 0.058` of the distance — a 3.9x
        // smaller sun and a 3.4x smaller moon.
        assert!(sun_half > radius * 0.075 * 3.0);
        assert!(moon_half > radius * 0.058 * 3.0);
    }

    /// The cloud deck carries `getCloudColor · buildClouds`' bottom-face shade,
    /// so it darkens through the night and the overcast instead of staying
    /// white.
    #[test]
    fn cloud_deck_carries_get_cloud_color_and_the_face_shade() {
        assert!((VANILLA_CLOUD_SHADE_TOP - 1.0).abs() < 1.0e-6);
        assert!((VANILLA_CLOUD_SHADE_X - 0.9).abs() < 1.0e-6);
        assert!((VANILLA_CLOUD_SHADE_Z - 0.8).abs() < 1.0e-6);
        assert!((VANILLA_CLOUD_SHADE_BOTTOM - 0.7).abs() < 1.0e-6);

        let mut frame = CelestialWeatherFrame {
            camera: Camera {
                position: [0.0, 64.0, 0.0],
                ..Camera::default()
            },
            world_time_ticks: 18_000,
            ..CelestialWeatherFrame::default()
        };
        let mut vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];
        let mut quads = 0;
        write_cloud_deck(&mut vertices, &mut quads, &frame);
        assert_eq!(quads, 1);
        // Midnight: `getCloudColor` is `[0.1, 0.1, 0.15]`, times the 0.7
        // bottom shade.
        for (channel, expected) in vertices[0].tint.iter().zip([0.07f32, 0.07, 0.105]) {
            assert!(
                (channel - expected).abs() < 1.0e-5,
                "midnight deck tint {:?}",
                vertices[0].tint
            );
        }

        frame.world_time_ticks = 6_000;
        frame.rain_level = 1.0;
        quads = 0;
        write_cloud_deck(&mut vertices, &mut quads, &frame);
        // Noon rain: `0.62 * 0.7` on every channel.
        for (channel, expected) in vertices[0].tint.iter().zip([0.434f32, 0.434, 0.434]) {
            assert!(
                (channel - expected).abs() < 1.0e-5,
                "rain deck tint {:?}",
                vertices[0].tint
            );
        }
        // The deck's own alpha is still vanilla's `0.8`.
        assert!((vertices[0].data[3] - 0.8).abs() < 1.0e-6);
    }

    /// Vanilla multiplies the cloud deck, the End sky and the sunrise fan by
    /// `setShaderColor` / `getCloudColor` factors in a `GL_RGBA8` *display-space*
    /// framebuffer, while this pass samples an `Rgba8UnormSrgb` sprite (already
    /// linear light) and writes an sRGB target. Scaling linear light by the raw
    /// byte factor therefore brightens the result: the midnight deck's `0.07`
    /// writes byte `74` instead of vanilla's `18`. The shader decodes those
    /// three lanes once (`display_tint_to_linear`) so the product lands back on
    /// the byte-space result, and leaves precipitation's light-map tint (already
    /// linear) untouched.
    #[test]
    fn display_space_tints_are_decoded_before_scaling_linear_sprites() {
        // sRGB OETF, i.e. what the attachment's store does to a linear value.
        let encode = |linear: f32| {
            if linear <= 0.003_130_8 {
                linear * 12.92
            } else {
                1.055 * linear.powf(1.0 / 2.4) - 0.055
            }
        };
        let decode = megu_client_mesh::color::srgb_to_linear;
        // A white cloud texel is linear `1.0`; the deck's midnight tint is
        // `getCloudColor[0.1] · bottomShade[0.7] = 0.07` in display space.
        let tint = 0.07_f32;
        let decoded = encode(1.0 * decode(tint));
        let raw = encode(1.0 * tint);
        assert!(
            (decoded - tint).abs() < 1.5 / 255.0,
            "decoded deck writes byte {}, vanilla writes {}",
            (decoded * 255.0).round(),
            (tint * 255.0).round()
        );
        // The retired path is the failure this test is meant to catch.
        assert!(
            (raw * 255.0).round() >= 70.0,
            "raw byte factor must be visibly brighter, got {}",
            (raw * 255.0).round()
        );

        // The shader applies the decode to exactly the display-space lanes.
        for term in [
            "fn display_tint_to_linear(tint: vec3<f32>) -> vec3<f32>",
            "tint = display_tint_to_linear(tint);",
            "end_sky.rgb * display_scale_to_linear(environment.sky_params.z)",
            "return vec4<f32>(color.rgb * tint, clamp(color.a * opacity, 0.0, 1.0));",
        ] {
            assert!(
                CELESTIAL_WEATHER_WGSL.contains(term),
                "missing display-space decode term {term}"
            );
        }
        // Two lanes decode the per-vertex tint (clouds, sunrise fan), the End
        // sky decodes its uniform factor, and the exit consumes the local.
        assert_eq!(
            CELESTIAL_WEATHER_WGSL
                .matches("display_tint_to_linear")
                .count(),
            3
        );
        assert!(!CELESTIAL_WEATHER_WGSL.contains("color.rgb * input.tint"));
    }

    #[test]
    fn sunrise_sunset_fan_orients_to_east_west_horizon_with_vanilla_tint() {
        let camera = [10.0f32, 70.0, -20.0];
        let mut vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];

        // Dawn (tick 0): fan centre sits on the East (+X) horizon at camera.y,
        // never overhead at the zenith, and carries warm vanilla_sunrise_color RGB.
        let mut dawn_quads = 0;
        write_sunrise_sunset_fan(&mut vertices, &mut dawn_quads, camera, 0, 0.0);
        assert_eq!(dawn_quads, SUNRISE_FAN_SEGMENTS);
        let dawn_center = vertices[0].position;
        assert!((dawn_center[0] - (camera[0] + SUNRISE_FAN_CENTRE_HEIGHT)).abs() < 1e-4);
        assert!((dawn_center[1] - camera[1]).abs() < 1e-4);
        assert!((dawn_center[2] - camera[2]).abs() < 1e-4);
        assert!(vertices[0].tint[0] > 0.7 && vertices[0].tint[2] <= 0.25);
        assert!(vertices[0].data[3] > 0.0);

        // Dusk (tick 12_000): fan centre sits on the West (-X) horizon.
        let mut dusk_quads = 0;
        write_sunrise_sunset_fan(&mut vertices, &mut dusk_quads, camera, 12_000, 0.0);
        assert_eq!(dusk_quads, SUNRISE_FAN_SEGMENTS);
        let dusk_center = vertices[0].position;
        assert!((dusk_center[0] - (camera[0] - SUNRISE_FAN_CENTRE_HEIGHT)).abs() < 1e-4);
        assert!((dusk_center[1] - camera[1]).abs() < 1e-4);

        // Noon and full rain suppress the fan completely.
        let mut noon_quads = 0;
        write_sunrise_sunset_fan(&mut vertices, &mut noon_quads, camera, 6_000, 0.0);
        assert_eq!(noon_quads, 0);
        let mut rain_quads = 0;
        write_sunrise_sunset_fan(&mut vertices, &mut rain_quads, camera, 0, 1.0);
        assert_eq!(rain_quads, 0);
    }

    #[test]
    fn sky_dome_primitives_pin_depth_to_far_plane() {
        for idx in ["0u", "1u", "5u", "6u", "7u", "8u"] {
            assert!(
                CELESTIAL_WEATHER_WGSL.contains(&format!("texture_index == {idx}")),
                "sky-dome depth pin missing texture_index == {idx}"
            );
        }
        assert!(CELESTIAL_WEATHER_WGSL.contains("out.position.z = out.position.w;"));
    }
}
