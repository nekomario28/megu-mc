// SPDX-License-Identifier: LGPL-3.0-or-later
//! Standalone textured world-environment passes.
//!
//! These passes own their textures, pipelines and GPU buffers independently of
//! [`crate::renderer::GpuRenderer`]. Construction may upload or replace asset
//! pixels; steady-state `encode` calls only write into preallocated buffers.

use bytemuck::{Pod, Zeroable};
use megu_client_mesh::builtin_shadow_wgsl::compute_sun_direction;

use crate::Camera;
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

const END_FACE_COUNT: usize = 6;
const CLOUD_QUAD_COUNT: usize = 1;
pub(crate) const VANILLA_CLOUD_HEIGHT: f32 = 192.33;
const CLOUD_EXTENT: f32 = 512.0;
const PRECIPITATION_CURTAIN_COUNT: usize = 12;
const CELESTIAL_QUAD_COUNT: usize = 2;
/// Vanilla's horizon fan is 16 triangles: one quad slot per segment, the
/// second triangle of each slot degenerate.
const SUNRISE_QUAD_COUNT: usize = SUNRISE_FAN_SEGMENTS;
const TOTAL_QUAD_COUNT: usize = END_FACE_COUNT
    + CLOUD_QUAD_COUNT
    + PRECIPITATION_CURTAIN_COUNT
    + CELESTIAL_QUAD_COUNT
    + SUNRISE_QUAD_COUNT;
const TOTAL_VERTEX_COUNT: usize = TOTAL_QUAD_COUNT * 4;
const TOTAL_INDEX_COUNT: usize = TOTAL_QUAD_COUNT * 6;

/// Vanilla `end_sky.png` tiles 16 times across each cube face.
pub const END_SKY_TILES: f32 = 16.0;
/// Vanilla The End sky darkening tint, `0x282828` = `40 / 255` per channel.
pub const END_SKY_TINT: f32 = 40.0 / 255.0;
/// Vanilla's End sky cube is a fixed `±100` box around the camera.
pub const VANILLA_END_SKY_EXTENT: f32 = 100.0;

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
pub const CELESTIAL_WEATHER_WGSL: &str = r#"
struct EnvironmentUniform {
    view_proj: mat4x4<f32>,
    // `xyz` = camera position, `w` = cloud fade range.
    camera_cloud_range: vec4<f32>,
    // `x` = star brightness, `y` = sunrise/sunset glow, `z` = End sky tint,
    // `w` = star-field rotation (the day phase, radians).
    sky_params: vec4<f32>,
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
};

@vertex
fn vs_main(
    @location(0) position: vec4<f32>,
    @location(1) data: vec4<f32>,
) -> VertexOutput {
    var out: VertexOutput;
    let texture_index = u32(round(data.z));
    var world = position.xyz;
    // Stars are a static camera-relative sphere: translate to the camera and
    // spin with the day phase so they stay locked to the sun and moon.
    if (texture_index == 6u) {
        let angle = environment.sky_params.w;
        let spin = vec2<f32>(cos(angle), sin(angle));
        let rotated = vec2<f32>(
            spin.x * world.x - spin.y * world.y,
            spin.y * world.x + spin.x * world.y,
        );
        world = environment.camera_cloud_range.xyz + vec3<f32>(rotated, world.z);
    }
    out.position = environment.view_proj * vec4<f32>(world, 1.0);
    out.world_position = world;
    out.uv = data.xy;
    out.alpha = clamp(data.w, 0.0, 1.0);
    out.texture_index = texture_index;
    return out;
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
    if (input.texture_index == 1u) {
        color = moon;
    }
    if (input.texture_index == 2u) {
        color = clouds;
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
        // Vanilla tints the tiled End sky by `0x282828` (40/255 per channel).
        color = vec4<f32>(end_sky.rgb * environment.sky_params.z, end_sky.a);
    }
    if (input.texture_index == 6u) {
        // A Vanilla star: white, brightness from the sky uniform.
        color = vec4<f32>(1.0, 1.0, 1.0, environment.sky_params.x);
    }
    if (input.texture_index == 7u) {
        // The sunrise/sunset horizon fan: white, alpha per vertex.
        color = vec4<f32>(1.0, 1.0, 1.0, 1.0);
    }
    return vec4<f32>(color.rgb, clamp(color.a * opacity, 0.0, 1.0));
}
"#;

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
}

const ZERO_VERTEX: WeatherVertex = WeatherVertex {
    position: [0.0; 4],
    data: [0.0; 4],
};

const WEATHER_VERTEX_ATTRIBUTES: [wgpu::VertexAttribute; 2] = [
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
    pub snowy: bool,
    pub cloud_alpha: f32,
    pub cloud_height: f32,
    pub time_secs: f32,
}

impl Default for CelestialWeatherFrame {
    fn default() -> Self {
        Self {
            camera: Camera::default(),
            aspect: 16.0 / 9.0,
            world_time_ticks: 6_000,
            moon_phase: 0,
            dimension_kind: DIMENSION_KIND_OVERWORLD,
            rain_level: 0.0,
            snowy: false,
            cloud_alpha: 1.0,
            cloud_height: VANILLA_CLOUD_HEIGHT,
            time_secs: 0.0,
        }
    }
}

/// Draw counts from one environment encode call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CelestialWeatherDrawStats {
    pub alpha_quads: u32,
    pub additive_quads: u32,
    pub written_vertices: u32,
}

/// Normalized UV rectangle for one cell of Vanilla's 4×2 moon phase sheet.
pub fn moon_phase_uv(phase: u8) -> [f32; 4] {
    moon_phase_uv_rect(phase)
}

/// Whether the tiled `end_sky.png` cube replaces the ordinary celestial sky.
pub fn end_sky_enabled(dimension_kind: u32) -> bool {
    dimension_kind == DIMENSION_KIND_END
}

/// Scrolling UV offset for precipitation curtains. Rain has a fast vertical
/// scroll; snow drifts gently in both axes. The result is wrapped to `0..1`.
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

fn camera_billboard_axes(camera: &Camera) -> ([f32; 3], [f32; 3]) {
    let forward = normalize_or(camera.forward_vector(), [0.0, 0.0, -1.0]);
    let mut right = normalize_or(cross3(forward, [0.0, 1.0, 0.0]), [1.0, 0.0, 0.0]);
    let mut up = cross3(right, forward);
    if camera.roll_rad.is_finite() && camera.roll_rad != 0.0 {
        let (sin, cos) = camera.roll_rad.sin_cos();
        let rolled_right = [
            right[0] * cos + up[0] * sin,
            right[1] * cos + up[1] * sin,
            right[2] * cos + up[2] * sin,
        ];
        up = [
            up[0] * cos - right[0] * sin,
            up[1] * cos - right[1] * sin,
            up[2] * cos - right[2] * sin,
        ];
        right = rolled_right;
    }
    (
        normalize_or(right, [1.0, 0.0, 0.0]),
        normalize_or(up, [0.0, 1.0, 0.0]),
    )
}

fn billboard_corners(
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

/// Vanilla `ClientLevel.getStarBrightness`: `0` by day, up to `0.5` at
/// midnight. The rendered star alpha is this times `1 - rain`.
pub fn vanilla_star_brightness(world_time_ticks: u64) -> f32 {
    let time_of_day =
        (world_time_ticks.rem_euclid(24_000) as f32 / 24_000.0 - 0.25).rem_euclid(1.0);
    let mut brightness = 1.0 - ((time_of_day * std::f32::consts::TAU).cos() * 2.0 + 0.25);
    brightness = brightness.clamp(0.0, 1.0);
    brightness * brightness * 0.5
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
                position: [
                    quad[index][0],
                    quad[index][1],
                    quad[index][2],
                    1.0,
                ],
                data: [0.0, 0.0, TEXTURE_STAR, 1.0],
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

/// Vanilla's sunrise/sunset horizon fan: a centre vertex at
/// `(0, 100, 0)` and 16 rim triangles at `(sin, cos) * 120` with a
/// `-cos * 40 * alpha` probe, each rim vertex fading to zero alpha.
fn write_sunrise_sunset_fan(
    vertices: &mut [WeatherVertex; TOTAL_VERTEX_COUNT],
    quad_cursor: &mut usize,
    camera_position: [f32; 3],
    alpha: f32,
) {
    let alpha = clean_alpha(alpha);
    if alpha <= 0.0 {
        return;
    }
    let center = add3(camera_position, [0.0, SUNRISE_FAN_CENTRE_HEIGHT, 0.0]);
    let rim = |segment: usize| -> [f32; 3] {
        let angle = segment as f32 * (std::f32::consts::TAU / SUNRISE_FAN_SEGMENTS as f32);
        let (sin, cos) = angle.sin_cos();
        add3(
            camera_position,
            [
                sin * SUNRISE_FAN_RADIUS,
                cos * SUNRISE_FAN_RADIUS,
                -cos * SUNRISE_FAN_DEPTH * alpha,
            ],
        )
    };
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
            };
        }
        *quad_cursor += 1;
    }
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
    let camera = frame.camera.position;
    let center_x = finite_or_zero(camera[0]);
    let center_z = finite_or_zero(camera[2]);
    let height = if frame.cloud_height.is_finite() {
        frame.cloud_height
    } else {
        VANILLA_CLOUD_HEIGHT
    };
    let extent = CLOUD_EXTENT;
    let x0 = center_x - extent;
    let x1 = center_x + extent;
    let z0 = center_z - extent;
    let z1 = center_z + extent;
    // Each of the 256 source texels covers a 12-block Vanilla cloud cell.
    let uv_scale = 1.0 / 3072.0;
    let drift = finite_or_zero(frame.time_secs) * (0.6 / 3072.0);
    write_quad(
        vertices,
        quad_cursor,
        [
            [x0, height, z0],
            [x1, height, z0],
            [x1, height, z1],
            [x0, height, z1],
        ],
        [
            [x0 * uv_scale + drift, z0 * uv_scale],
            [x1 * uv_scale + drift, z0 * uv_scale],
            [x1 * uv_scale + drift, z1 * uv_scale],
            [x0 * uv_scale + drift, z1 * uv_scale],
        ],
        TEXTURE_CLOUDS,
        alpha * 0.8,
    );
}

fn write_precipitation_curtains(
    vertices: &mut [WeatherVertex; TOTAL_VERTEX_COUNT],
    quad_cursor: &mut usize,
    frame: &CelestialWeatherFrame,
) {
    let intensity = clean_alpha(frame.rain_level);
    if intensity <= 0.01 {
        return;
    }
    let camera = frame.camera.position;
    let camera_x = finite_or_zero(camera[0]);
    let camera_y = finite_or_zero(camera[1]);
    let camera_z = finite_or_zero(camera[2]);
    let scroll = precipitation_scroll(frame.time_secs, frame.snowy);
    let texture = if frame.snowy {
        TEXTURE_SNOW
    } else {
        TEXTURE_RAIN
    };
    let half_width = if frame.snowy { 1.55 } else { 1.20 };
    let vertical_tiles = if frame.snowy { 2.0 } else { 4.0 };
    let alpha = intensity * if frame.snowy { 0.72 } else { 0.56 };
    for index in 0..PRECIPITATION_CURTAIN_COUNT {
        let angle = index as f32 * (std::f32::consts::TAU / PRECIPITATION_CURTAIN_COUNT as f32)
            + (index % 3) as f32 * 0.17;
        let radius = 4.0 + (index % 4) as f32 * 1.75;
        let (sin, cos) = angle.sin_cos();
        let center_x = camera_x + cos * radius;
        let center_z = camera_z + sin * radius;
        let tangent_x = -sin;
        let tangent_z = cos;
        let bottom = camera_y - 4.0;
        let top = camera_y + 8.0;
        let u0 = index as f32 * 0.37 + scroll[0];
        let u1 = u0 + 1.0;
        let v0 = scroll[1];
        let v1 = scroll[1] + vertical_tiles;
        write_quad(
            vertices,
            quad_cursor,
            [
                [
                    center_x - tangent_x * half_width,
                    bottom,
                    center_z - tangent_z * half_width,
                ],
                [
                    center_x + tangent_x * half_width,
                    bottom,
                    center_z + tangent_z * half_width,
                ],
                [
                    center_x + tangent_x * half_width,
                    top,
                    center_z + tangent_z * half_width,
                ],
                [
                    center_x - tangent_x * half_width,
                    top,
                    center_z - tangent_z * half_width,
                ],
            ],
            [[u0, v1], [u1, v1], [u1, v0], [u0, v0]],
            texture,
            alpha,
        );
    }
}

fn write_celestial_billboards(
    vertices: &mut [WeatherVertex; TOTAL_VERTEX_COUNT],
    quad_cursor: &mut usize,
    frame: &CelestialWeatherFrame,
) {
    if frame.dimension_kind == DIMENSION_KIND_END || frame.dimension_kind == DIMENSION_KIND_NETHER {
        return;
    }
    let camera = frame.camera;
    let distance = sky_distance(camera.far);
    let sun_direction = normalize_or(
        compute_sun_direction(frame.world_time_ticks),
        [0.0, 1.0, 0.0],
    );
    let moon_direction = scale3(sun_direction, -1.0);
    let (right, up) = camera_billboard_axes(&camera);
    let position = camera.position;
    let sun_center = add3(position, scale3(sun_direction, distance));
    let moon_center = add3(position, scale3(moon_direction, distance));

    write_quad(
        vertices,
        quad_cursor,
        billboard_corners(sun_center, right, up, distance * 0.075),
        [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]],
        TEXTURE_SUN,
        1.0,
    );

    let moon_uv = moon_phase_uv(frame.moon_phase);
    write_quad(
        vertices,
        quad_cursor,
        billboard_corners(moon_center, right, up, distance * 0.058),
        [
            [moon_uv[0], moon_uv[3]],
            [moon_uv[2], moon_uv[3]],
            [moon_uv[2], moon_uv[1]],
            [moon_uv[0], moon_uv[1]],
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
            upload_texture_or_fallback(
                device,
                queue,
                label,
                assets.env_textures.get(&key),
                fallback,
                wgpu::TextureFormat::Rgba8UnormSrgb,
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
        Self {
            queue: queue.clone(),
            alpha_pipeline,
            additive_pipeline,
            vertex_buffer,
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

    /// Encode the pass. Additive sun/moon billboards use `SRC_ALPHA, ONE`
    /// color blending first; alpha-blended End sky, clouds and precipitation
    /// then composite over them.
    pub fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        color_view: &wgpu::TextureView,
        depth_view: &wgpu::TextureView,
        frame: &CelestialWeatherFrame,
    ) -> CelestialWeatherDrawStats {
        let mut vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];
        let mut alpha_quads = 0usize;
        let camera_position = clean_vec3(frame.camera.position, [0.0; 3]);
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
        write_cloud_deck(&mut vertices, &mut alpha_quads, frame);
        write_precipitation_curtains(&mut vertices, &mut alpha_quads, frame);

        let mut total_quads = alpha_quads;
        write_celestial_billboards(&mut vertices, &mut total_quads, frame);
        if frame.dimension_kind == DIMENSION_KIND_OVERWORLD {
            write_sunrise_sunset_fan(
                &mut vertices,
                &mut total_quads,
                camera_position,
                sunrise_sunset_alpha(frame.world_time_ticks, frame.rain_level),
            );
        }
        let additive_quads = total_quads - alpha_quads;
        let written_vertices = total_quads * 4;
        let stats = CelestialWeatherDrawStats {
            alpha_quads: alpha_quads as u32,
            additive_quads: additive_quads as u32,
            written_vertices: written_vertices as u32,
        };
        if total_quads == 0 && self.star_vertex_count == 0 {
            return stats;
        }

        let sun = compute_sun_direction(frame.world_time_ticks);
        let day_phase = if sun[0].is_finite() && sun[1].is_finite() {
            sun[1].atan2(sun[0])
        } else {
            0.0
        };
        let uniform = EnvironmentUniform {
            view_proj: frame.camera.view_projection(frame.aspect),
            camera_cloud_range: [
                frame.camera.position[0],
                frame.camera.position[1],
                frame.camera.position[2],
                finite_or_zero(frame.camera.far).clamp(1.0, CLOUD_EXTENT),
            ],
            sky_params: [
                if frame.dimension_kind == DIMENSION_KIND_OVERWORLD {
                    vanilla_star_brightness(frame.world_time_ticks)
                        * (1.0 - clean_alpha(frame.rain_level))
                } else {
                    0.0
                },
                sunrise_sunset_alpha(frame.world_time_ticks, frame.rain_level),
                END_SKY_TINT,
                day_phase,
            ],
        };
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
        let g = (99.4708025861 * t.ln() - 161.1195681661).clamp(0.0, 255.0);
        let b = if t > 19.0 {
            (138.5177312231 * (t - 10.0).ln() - 305.0447927307).clamp(0.0, 255.0)
        } else {
            0.0
        };
        (255.0, g, b)
    } else {
        let r = (329.698727446 * (t - 60.0).powf(-0.1332047592)).clamp(0.0, 255.0);
        let g = (288.1221695283 * (t - 60.0).powf(-0.0755148492)).clamp(0.0, 255.0);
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
    let az = h * 6.2831853;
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
        frame.rain_level = 0.01;
        write_precipitation_curtains(&mut vertices, &mut quads, &frame);
        assert_eq!(quads, 1);
    }
}
