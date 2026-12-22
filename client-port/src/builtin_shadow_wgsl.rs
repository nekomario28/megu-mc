// SPDX-License-Identifier: LGPL-3.0-or-later

//! Optional, clean-room Megu Enhanced shaders and deterministic CPU math.
//! The default is Off, and this module never allocates or submits GPU work.

use crate::gpu_pipeline::{GpuCapabilities, GpuVendor};
use crate::vfx_engine::DynamicColoredLight;
use std::f32::consts::{PI, TAU};

/// Ordering is a capability/cost rank for `negotiate_builtin_shadow_quality`:
/// `Feather` sits below `Low` so it never negotiates up to a shadow-map preset,
/// while `Natural` sits between `Low` and `Medium`. The serialized `index()`
/// values of `Off`/`Low`/`Medium`/`High` (0, 1, 2, 3) are unchanged; the two
/// new presets append at 4 and 5 for backward compatibility.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, PartialOrd, Ord)]
pub enum BuiltinShadowQuality {
    #[default]
    Off,
    /// Zero shadow-map cascades and zero shadow draw calls: purely analytical
    /// block-face directional shading, hemisphere sky/ground bounce, crisp
    /// natural water, horizon aerial fog, and VFX1 dynamic colored lights.
    Feather,
    Low,
    /// Recommended Vanilla+ preset: block-faithful soft PCF shadows, voxel
    /// cloud shading, natural clear water, hemisphere bounce, dynamic lights,
    /// subtle vanilla-faithful pixel stars, and zero camera post-FX gimmicks.
    Natural,
    Medium,
    High,
}

impl BuiltinShadowQuality {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Feather => "feather",
            Self::Low => "low",
            Self::Natural => "natural",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }

    pub const fn index(self) -> u32 {
        match self {
            Self::Off => 0,
            Self::Low => 1,
            Self::Medium => 2,
            Self::High => 3,
            Self::Feather => 4,
            Self::Natural => 5,
        }
    }

    pub const fn config(self) -> CascadeConfig {
        match self {
            Self::Off => CascadeConfig::new(self, 0, 0, 0, 0, 0, false),
            Self::Feather => CascadeConfig::new(self, 0, 0, 0, 16, 2, false),
            Self::Low => CascadeConfig::new(self, 1, 1024, 4, 8, 1, false),
            Self::Natural => CascadeConfig::new(self, 2, 1536, 9, 32, 2, false),
            Self::Medium => CascadeConfig::new(self, 2, 2048, 9, 32, 2, false),
            Self::High => CascadeConfig::new(self, 3, 2048, 16, 64, 3, true),
        }
    }
}

/// Conservative quality ceiling derived from existing GPU capabilities.
/// Device memory and texture-array limits are not present in these flags.
/// The GPU resource allocator must also validate those limits and fall back.
pub fn negotiate_builtin_shadow_quality(
    requested: BuiltinShadowQuality,
    caps: &GpuCapabilities,
) -> BuiltinShadowQuality {
    if requested == BuiltinShadowQuality::Off {
        return BuiltinShadowQuality::Off;
    }
    let supported = match caps.vendor {
        GpuVendor::Nvidia | GpuVendor::Amd if caps.mesh_shader_adequate() => {
            BuiltinShadowQuality::High
        }
        GpuVendor::Nvidia | GpuVendor::Amd | GpuVendor::Apple if caps.supports_compute_shaders => {
            BuiltinShadowQuality::Medium
        }
        GpuVendor::Intel => BuiltinShadowQuality::Low,
        GpuVendor::Other if !caps.supports_compute_shaders => BuiltinShadowQuality::Off,
        _ => BuiltinShadowQuality::Low,
    };
    requested.min(supported)
}

/// Per-preset static budgets. A 32-bit depth array is assumed.
/// `cascade_count == 0` (Off and Feather) produces no shadow map or draw call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CascadeConfig {
    pub quality: BuiltinShadowQuality,
    pub cascade_count: u32,
    pub map_resolution: u32,
    pub pcf_taps: u32,
    pub max_dynamic_lights: u32,
    /// Feature tier written to `render_params.x`: PCF kernel selection,
    /// water/sky detail, and the dynamic-light cap. Matches `index()` for
    /// Off/Low/Medium/High; Feather and Natural reuse established tiers.
    pub shader_tier: u32,
    /// Cinematic post effects opt-in flag, published for documentation and
    /// preset table symmetry only: no built-in pass reads it. The grade and
    /// the sun-shaft hint it once gated are driven by `render_params.x`
    /// (`>= 2.0` shafts, `>= 3.0` ACES) plus the host's `VisualStylePreset`,
    /// which owns the HDR/AgX/bloom chain — so a shadow preset never decides
    /// whether the frame is graded, and the Vanilla+ presets leave this false.
    pub camera_post_fx: bool,
}

impl CascadeConfig {
    const fn new(
        quality: BuiltinShadowQuality,
        cascade_count: u32,
        map_resolution: u32,
        pcf_taps: u32,
        max_dynamic_lights: u32,
        shader_tier: u32,
        camera_post_fx: bool,
    ) -> Self {
        Self {
            quality,
            cascade_count,
            map_resolution,
            pcf_taps,
            max_dynamic_lights,
            shader_tier,
            camera_post_fx,
        }
    }

    pub const fn depth_array_bytes(self) -> u64 {
        self.cascade_count as u64 * self.map_resolution as u64 * self.map_resolution as u64 * 4
    }
}

/// Practical logarithmic-linear splits for 1 to 3 cascades.
/// Invalid clip planes and a disabled preset produce an empty vector.
pub fn compute_cascade_splits(near: f32, far: f32, count: u32, lambda: f32) -> Vec<f32> {
    if !near.is_finite() || !far.is_finite() || near <= 0.0 || far <= near || count == 0 {
        return Vec::new();
    }
    let blend = if lambda.is_finite() {
        lambda.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let count = count.min(3);
    let mut splits = Vec::with_capacity(count as usize);
    for i in 1..=count {
        let t = i as f32 / count as f32;
        let logarithmic = ((1.0 - t) * near.ln() + t * far.ln()).exp();
        let linear = near * (1.0 - t) + far * t;
        splits.push((blend * logarithmic + (1.0 - blend) * linear).clamp(near, far));
    }
    if let Some(end) = splits.last_mut() {
        *end = far;
    }
    splits
}

/// A normalized sun vector, with noon at tick 6000 and midnight at 18000.
/// The moon is visible along the opposite ray.
pub fn compute_sun_direction(world_time_ticks: u64) -> [f32; 3] {
    let phase = (world_time_ticks % 24_000) as f32 * (TAU / 24_000.0);
    [phase.cos(), phase.sin(), 0.0]
}

/// Deterministic In'ei (layered shadow) balance, mirrored in terrain WGSL.
/// Visibility is the shadow-map fraction and elevation is the sun's Y component.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IneiShadowBalance {
    pub sky_ambient_scale: f32,
    pub warm_bounce_scale: f32,
    pub shadow_desaturation: f32,
    pub lantern_presence_boost: f32,
}

pub fn compute_inei_shadow_balance(visibility: f32, sun_elevation: f32) -> IneiShadowBalance {
    let visibility = if visibility.is_finite() {
        visibility.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let daylight = if sun_elevation.is_finite() {
        (sun_elevation * 1.5).clamp(0.0, 1.0)
    } else {
        0.0
    };
    IneiShadowBalance {
        sky_ambient_scale: 0.42 + 0.58 * visibility,
        warm_bounce_scale: 1.15 - 0.15 * visibility,
        shadow_desaturation: (1.0 - visibility) * 0.22,
        lantern_presence_boost: 1.38 - 0.38 * visibility * daylight,
    }
}

/// Yūgen: distance mist gathers in low valleys and thickens at dawn and dusk.
/// The same height and phase curves are used by the terrain shader.
pub fn compute_yugen_valley_mist(
    world_y: f32,
    camera_y: f32,
    view_distance: f32,
    base_fog_density: f32,
    day_phase: f32,
) -> f32 {
    let world_y = if world_y.is_finite() { world_y } else { 96.0 };
    let camera_y = if camera_y.is_finite() { camera_y } else { 96.0 };
    let distance = if view_distance.is_finite() {
        view_distance.max(0.0)
    } else {
        0.0
    };
    let base_density = if base_fog_density.is_finite() {
        base_fog_density.max(0.0)
    } else {
        0.0
    };
    if distance <= 0.0 || base_density <= 0.0 {
        return 0.0;
    }
    let phase = if day_phase.is_finite() {
        day_phase.rem_euclid(1.0)
    } else {
        0.25
    };
    let valley = 1.0 - smooth01((world_y - 63.0) / 33.0);
    let camera_proximity = 1.0 - smooth01(((camera_y - world_y).abs() / 128.0).min(1.0));
    let twilight = 1.0 - smooth01((phase * TAU).sin().abs() / 0.28);
    let density = base_density
        * (0.32 + valley * (0.78 + 0.22 * camera_proximity) * (0.80 + 0.50 * twilight));
    (1.0 - (-distance * density).exp()).clamp(0.0, 0.92)
}

/// Komorebi: two smooth, world-block-scaled waves suggest moving leaf shade.
/// The caller applies the factor only in penumbra or the Feather tier.
pub fn compute_komorebi_dapple(world_pos: [f32; 3], day_phase: f32, sun_elevation: f32) -> f32 {
    if !world_pos[0].is_finite()
        || !world_pos[2].is_finite()
        || !day_phase.is_finite()
        || !sun_elevation.is_finite()
        || sun_elevation <= 0.08
    {
        return 1.0;
    }
    let drift = (day_phase.rem_euclid(1.0) * TAU).sin() * 0.35;
    let x = world_pos[0];
    let z = world_pos[2];
    let broad = (x * 0.31 + z * 0.21 + drift).sin() * (z * 0.27 - x * 0.17 - drift * 0.7).sin();
    let fine =
        (x * 0.62 - z * 0.42 + drift * 1.7).sin() * (z * 0.54 + x * 0.34 - drift * 1.3).sin();
    let daylight = smooth01((sun_elevation - 0.08) / 0.12);
    1.0 + daylight * (-0.03 + 0.11 * (0.72 * broad + 0.28 * fine))
}

/// Nure-iro: porous surfaces darken slightly when wet, with a grazing sky sheen.
/// Moisture is normalized to 0..=1 and does not depend on wall-clock time.
pub fn compute_nure_iro_patina(
    albedo: [f32; 3],
    normal_y: f32,
    wetness: f32,
    view_dot_normal: f32,
) -> ([f32; 3], f32) {
    let wetness = if wetness.is_finite() {
        wetness.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if wetness <= 0.0 {
        return (albedo, 0.0);
    }
    let albedo = albedo.map(|channel| {
        if channel.is_finite() {
            channel.clamp(0.0, 1.0)
        } else {
            0.0
        }
    });
    let luma = albedo[0] * 0.2126 + albedo[1] * 0.7152 + albedo[2] * 0.0722;
    let scale = 1.0 - 0.18 * wetness;
    let rich_albedo = albedo.map(|channel| {
        (channel * (1.0 + (channel - luma) * 0.08 * wetness) * scale).clamp(0.0, 1.0)
    });
    let normal_y = if normal_y.is_finite() {
        normal_y.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let facing = if view_dot_normal.is_finite() {
        view_dot_normal.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let sheen = (1.0 - facing).powi(4) * 0.12 * wetness * normal_y;
    (rich_albedo, sheen)
}

/// Rain wetness is restricted to upward faces with a nearly full sky view.
/// `sky_exposure` and `rain` are normalized to `0..=1` independently of the
/// packed vanilla skylight range.
pub fn compute_sky_rain_wetness(normal_y: f32, sky_exposure: f32, rain: f32) -> f32 {
    let normal_y = if normal_y.is_finite() {
        normal_y.clamp(-1.0, 1.0)
    } else {
        -1.0
    };
    let sky = if sky_exposure.is_finite() {
        sky_exposure.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let rain = if rain.is_finite() {
        rain.clamp(0.0, 1.0)
    } else {
        0.0
    };
    smooth01((normal_y - 0.7) / 0.3) * smooth01((sky - 0.85) / 0.15) * rain
}

/// Two-octave drifting cloud attenuation mirrored by the terrain WGSL.
/// Closed interiors return neutral light. The explicit coverage parameter is
/// available to callers that have explicit weather data; the live shader
/// scales its procedural cloud coverage with the rain lane in the shadow UBO.
pub fn compute_cloud_shadow_attenuation(
    world_xz: [f32; 2],
    time: f32,
    sky_exposure: f32,
    coverage: f32,
) -> f32 {
    if !world_xz.iter().all(|v| v.is_finite()) || !time.is_finite() {
        return 1.0;
    }
    let sky = if sky_exposure.is_finite() {
        smooth01((sky_exposure.clamp(0.0, 1.0) - 0.72) / 0.28)
    } else {
        0.0
    };
    let coverage = if coverage.is_finite() {
        coverage.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if sky <= 0.0 || coverage <= 0.0 {
        return 1.0;
    }
    let drift = time * 0.013;
    let p0 = [
        world_xz[0] * 0.018 + drift * 0.72,
        world_xz[1] * 0.018 + drift * 0.31,
    ];
    let broad = (p0[0] * 1.31 + p0[1] * 0.73).sin()
        * (p0[0] * -0.49 + p0[1] * 1.17).cos();
    let p1 = [
        world_xz[0] * 0.044 - drift * 0.53,
        world_xz[1] * 0.044 + drift * 0.37,
    ];
    let fine = (p1[0] * 2.47 - p1[1] * 1.81).sin()
        * (p1[0] * 1.63 + p1[1] * 2.09).cos();
    let field = 0.68 * broad + 0.32 * fine;
    let cloud = smooth01((field + 0.20) / 0.82);
    (1.0 - 0.65 * sky * cloud * coverage).clamp(0.35, 1.0)
}

/// Animated concentric ring energy for rain ripples, gated by open-sky
/// wetness. Mirrors the inexpensive procedural pattern in the terrain WGSL.
pub fn compute_sky_rain_ripple(
    world_xz: [f32; 2],
    time: f32,
    normal_y: f32,
    sky_exposure: f32,
    rain: f32,
) -> f32 {
    if !world_xz.iter().all(|v| v.is_finite()) || !time.is_finite() {
        return 0.0;
    }
    let wetness = compute_sky_rain_wetness(normal_y, sky_exposure, rain);
    if wetness <= 0.0 {
        return 0.0;
    }
    let p = [
        world_xz[0] * 0.72 + time * 0.031,
        world_xz[1] * 0.72 - time * 0.021,
    ];
    let cell = [p[0].floor(), p[1].floor()];
    let seed = fract((cell[0] * 17.13 + cell[1] * 91.77).sin() * 31313.7);
    let center = [fract(seed * 17.0), fract(seed * 71.0)];
    let local = [fract(p[0]) - center[0], fract(p[1]) - center[1]];
    let age = fract(time * 0.05 + seed);
    let radius = age * 0.58;
    let distance = (local[0] * local[0] + local[1] * local[1]).sqrt();
    let ring = 1.0 - smooth01(((distance - radius).abs() - 0.025) / 0.045);
    wetness * ring * (1.0 - age)
}

fn fract(value: f32) -> f32 {
    value - value.floor()
}

#[derive(Clone, Copy, Debug)]
pub struct ShadowCamera {
    pub position: [f32; 3],
    pub forward: [f32; 3],
    pub up: [f32; 3],
    pub fov_y_radians: f32,
    pub aspect_ratio: f32,
    pub near: f32,
    pub far: f32,
}

impl Default for ShadowCamera {
    fn default() -> Self {
        Self {
            position: [0.0; 3],
            forward: [0.0, 0.0, 1.0],
            up: [0.0, 1.0, 0.0],
            fov_y_radians: PI / 3.0,
            aspect_ratio: 16.0 / 9.0,
            near: 0.1,
            far: 192.0,
        }
    }
}

/// Column-major matrices and vec4 fields correspond exactly to WGSL layout.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowUniforms {
    pub light_view_proj: [[[f32; 4]; 4]; 3],
    pub camera_view_proj: [[f32; 4]; 4],
    pub cascade_splits: [f32; 4],
    /// xyz = direction toward sun; w = live normalized rain wetness.
    pub sun_direction: [f32; 4],
    pub sun_color: [f32; 4],
    pub moon_color: [f32; 4],
    pub camera_position: [f32; 4],
    /// xyz = view forward; w = packed lighting-feature bits
    /// ([`pack_lighting_feature_flags`]). `MEGU_TERRAIN_LIT_WGSL` reads the
    /// lane as `feature_bits` (bit 0 comfort roll-off, bit 1 indirect
    /// multi-bounce); every other consumer indexes `.xyz` only, so the
    /// default `0.0` is the vanilla receiver: both invented terms off.
    pub camera_forward: [f32; 4],
    pub camera_right: [f32; 4],
    pub camera_up: [f32; 4],
    /// Depth-map resolution, cascade count, PCF samples, active depth layer.
    pub shadow_params: [f32; 4],
    /// Shader feature tier, tick-based day phase, fog density, exposure.
    pub render_params: [f32; 4],
    /// Star visibility, eclipse corona boost, lunar shadow strength, eclipse dim.
    pub celestial_params: [f32; 4],
}

impl ShadowUniforms {
    pub fn with_active_cascade(mut self, layer: u32) -> Self {
        let count = self.shadow_params[1] as u32;
        self.shadow_params[3] = layer.min(count.saturating_sub(1)) as f32;
        self
    }
}

/// `camera_forward.w` bit 0: enables the eye-comfort highlight roll-off in
/// `MEGU_TERRAIN_LIT_WGSL` (Settings -> Video `comfort_exposure`).
pub const RENDER_FLAG_ENABLE_COMFORT_EXPOSURE: u32 = 1 << 0;
/// `camera_forward.w` bit 1: enables the dynamic-light indirect multi-bounce
/// lobe in `MEGU_TERRAIN_LIT_WGSL` (Settings -> Video
/// `indirect_light_bounce`).
pub const RENDER_FLAG_ENABLE_INDIRECT_BOUNCE: u32 = 1 << 1;

/// Pack the two live lighting toggles into the `camera_forward.w` feature
/// lane.
///
/// `MEGU_TERRAIN_LIT_WGSL` reads the lane as `feature_bits`; every other
/// consumer indexes `.xyz` only, and the live `camera_forward` writer keeps
/// `.xyz` separate, so the lane is free to carry the flags. Positive *enable*
/// bits, so `0.0` — the only value a writer with no settings can produce —
/// means both invented terms are off and the `terrain-lit` receiver
/// degenerates to vanilla's lightmap multiply. The terms are enhancements, not
/// part of vanilla shading, so absence of configuration must select vanilla
/// identity rather than the enhancement.
pub fn pack_lighting_feature_flags(comfort_exposure: bool, indirect_light_bounce: bool) -> f32 {
    let mut bits = 0u32;
    if comfort_exposure {
        bits |= RENDER_FLAG_ENABLE_COMFORT_EXPOSURE;
    }
    if indirect_light_bounce {
        bits |= RENDER_FLAG_ENABLE_INDIRECT_BOUNCE;
    }
    bits as f32
}

/// The terrain shader's std140-compatible 32-byte point-light record.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GpuPointLight {
    pub position_radius: [f32; 4],
    pub color_intensity: [f32; 4],
}

/// The terrain shader's fixed 64-light uniform buffer.
#[repr(C, align(16))]
#[derive(Clone, Debug, PartialEq)]
pub struct VfxLightUniforms {
    pub light_count: [u32; 4],
    pub lights: [GpuPointLight; 64],
}

impl Default for VfxLightUniforms {
    fn default() -> Self {
        Self {
            light_count: [0; 4],
            lights: [GpuPointLight::default(); 64],
        }
    }
}

impl VfxLightUniforms {
    /// Stamp a [`compute_region_light_mask`] result into `light_count[1..=2]`
    /// (lo/hi u32) so the WGSL walk visits only lights intersecting the
    /// meshed region. The fixed binding layout is unchanged: `yz` was
    /// previously always zero, and a zero `yz` is the shader's "no culling"
    /// fallback, so packing an empty mask is a perf no-op, never a
    /// correctness change.
    pub fn with_region_light_mask(mut self, mask: u64) -> Self {
        self.light_count[1] = mask as u32;
        self.light_count[2] = (mask >> 32) as u32;
        self
    }
}

/// Packs already-validated VFX1 dynamic colored lights into the WGSL binding.
/// Invalid external values are skipped, and the selected quality caps uploads.
pub fn pack_vfx1_lights(
    source: &[DynamicColoredLight],
    quality: BuiltinShadowQuality,
) -> VfxLightUniforms {
    let mut result = VfxLightUniforms::default();
    let limit = quality.config().max_dynamic_lights as usize;
    for light in source {
        if result.light_count[0] as usize == limit {
            break;
        }
        if !light
            .pos
            .iter()
            .chain(light.rgb.iter())
            .all(|v| v.is_finite())
            || !light.radius.is_finite()
            || light.radius <= 0.0
            || !light.intensity.is_finite()
            || light.intensity < 0.0
        {
            continue;
        }
        let index = result.light_count[0] as usize;
        result.lights[index] = GpuPointLight {
            position_radius: [light.pos[0], light.pos[1], light.pos[2], light.radius],
            color_intensity: [light.rgb[0], light.rgb[1], light.rgb[2], light.intensity],
        };
        result.light_count[0] += 1;
    }
    result
}

/// Region→light culling bit mask for the terrain shader's u64 capability
/// mask. Bit `i` is set exactly when the `i`-th packed light's bounding
/// sphere (`position_radius.xyz`, `.w` radius) intersects the
/// `region_aabb_min`/`region_aabb_max` AABB. The mask is meant to be packed
/// into `VfxLightUniforms::light_count[1..=2]` (lo/hi u32) so the WGSL
/// `light_mask_take`/`countTrailingZeros` walk touches only intersecting
/// lights. At most 64 lights are considered; non-finite or inverted bounds
/// and non-finite/negative radii fail closed to that light's bit cleared.
pub fn compute_region_light_mask(
    region_aabb_min: [f32; 3],
    region_aabb_max: [f32; 3],
    lights: &[GpuPointLight],
) -> u64 {
    if !region_aabb_min
        .iter()
        .chain(region_aabb_max.iter())
        .all(|v| v.is_finite())
    {
        return 0;
    }
    let mut mask = 0u64;
    for (index, light) in lights.iter().take(64).enumerate() {
        let pos = light.position_radius;
        let radius = pos[3];
        if !radius.is_finite() || radius < 0.0 {
            continue;
        }
        let mut distance_sq = 0.0f32;
        for axis in 0..3 {
            let lo = region_aabb_min[axis].min(region_aabb_max[axis]);
            let hi = region_aabb_min[axis].max(region_aabb_max[axis]);
            let delta = pos[axis] - pos[axis].clamp(lo, hi);
            distance_sq += delta * delta;
        }
        if distance_sq.is_finite() && distance_sq <= radius * radius {
            mask |= 1u64 << index;
        }
    }
    mask
}

/// CPU mirror of the per-light scalar terms in the `MEGU_TERRAIN_LIT_WGSL`
/// dynamic point-light loop: `(direct, indirect_bounce)`, the two
/// multipliers applied to `color * intensity * inei_boost`.
///
/// `direct` is the wrapped diffuse lobe (`wrap = 0.28`) under the quadratic
/// `falloff`; it reaches `0.0` once `n_dot_l <= -0.28` or the fragment
/// leaves `radius`. `indirect_bounce` is the subtle multi-bounce lobe that
/// keeps walls and faces turned away from a held torch softly lit instead
/// of pitch black: strongest on back-facing surfaces and fading to `0.0`
/// just past the direct radius (`distance >= radius * 1.15`).
pub fn dynamic_light_direct_and_bounce(
    n_dot_l: f32,
    distance: f32,
    radius: f32,
) -> (f32, f32) {
    let n_dot_l = if n_dot_l.is_finite() {
        n_dot_l.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    // The shader never sees a non-finite distance (it is a sqrt), so any
    // non-finite input is treated as infinitely far: no light contribution.
    let distance = if distance.is_finite() {
        distance.max(0.0)
    } else {
        f32::INFINITY
    };
    let radius = if radius.is_finite() && radius > 0.0 {
        radius
    } else {
        0.01
    };
    let falloff = {
        let f = 1.0 - distance / radius;
        let f = f.max(0.0);
        f * f
    };
    let wrapped_diffuse = ((n_dot_l + 0.28) / 1.28).clamp(0.0, 1.0);
    let bounce_falloff = {
        let f = 1.0 - distance / (radius * 1.15);
        let f = f.max(0.0);
        f * f
    };
    let indirect_bounce = 0.14 * (0.55 + 0.45 * (1.0 - n_dot_l.max(0.0))) * bounce_falloff;
    (wrapped_diffuse * falloff, indirect_bounce)
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale(a: [f32; 3], amount: f32) -> [f32; 3] {
    [a[0] * amount, a[1] * amount, a[2] * amount]
}

fn normalize(a: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let square = dot(a, a);
    if square.is_finite() && square > 1.0e-12 {
        scale(a, square.sqrt().recip())
    } else {
        fallback
    }
}

fn smooth01(t: f32) -> f32 {
    let t = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    t * t * (3.0 - 2.0 * t)
}

/// Opt-in eclipse lighting. `None` preserves the 100% vanilla sun/moon orbit.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum EclipseMode {
    /// Vanilla orbit: eclipses never occur.
    #[default]
    None,
    /// The moon occludes the sun. `coverage` is 0 (no eclipse) to 1 (total).
    SolarEclipse { coverage: f32 },
    /// The moon passes through Earth's shadow. `progress` is 0 to 1 over the
    /// event; mid-progress is totality (the blood-moon tint).
    TotalLunarEclipse { progress: f32 },
}

/// CPU-side celestial light state shared by every builtin pass.
/// All fields are finite multipliers/tints in the 0.0..=1.0 visual range.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CelestialLightingState {
    /// Daylight multiplier (1.0 normally; dips during a solar eclipse).
    pub sun_illuminance: f32,
    /// Cool-silver moonlight tint; shifts copper during a lunar eclipse.
    pub moon_color: [f32; 3],
    /// Moonlight strength from the 8-phase lunar cycle (1.0 full, ~0 new).
    pub moon_illuminance: f32,
    /// How strongly the shared shadow map darkens moonlit surfaces.
    pub lunar_shadow_strength: f32,
    /// Extra PCF softening while a solar eclipse dims the disc.
    pub shadow_softness: f32,
    /// Solar-eclipse corona ring intensity, peaking at totality.
    pub corona_boost: f32,
    /// Crisp pixel-star intensity: 0 by day, rising at night and during a
    /// total solar eclipse.
    pub star_visibility: f32,
    /// Overall eclipse dimming of sky and ambient light (0..=1).
    pub eclipse_dim: f32,
}

/// Vanilla 8-phase lunar contrast shared by the CPU uniforms and the WGSL
/// lunar terms: `moon_phase` wraps modulo 8 like the vanilla
/// `level.getMoonPhase()`/`day % 8` cycle — phase 0 (full moon) returns
/// `1.0`, phase 4 (new moon) returns near-zero, so a full moon keeps crisp
/// silver-blue moon shadows while a new moon leaves only starlight and
/// torches.
pub fn moon_phase_intensity(moon_phase: u8) -> f32 {
    const PHASE_LIGHT: [f32; 8] = [1.0, 0.78, 0.55, 0.32, 0.06, 0.32, 0.55, 0.78];
    PHASE_LIGHT[(moon_phase % 8) as usize]
}

/// Vanilla 8-phase lunar cycle: `moon_phase` wraps modulo 8 like the vanilla
/// `level.getMoonPhase()` (0 = full moon, 4 = new moon).
pub fn compute_celestial_lighting(
    world_time_ticks: u64,
    moon_phase: u8,
    eclipse: EclipseMode,
) -> CelestialLightingState {
    let phase_strength = moon_phase_intensity(moon_phase);
    let sun = compute_sun_direction(world_time_ticks);
    let mut state = CelestialLightingState {
        sun_illuminance: 1.0,
        moon_color: [0.62, 0.70, 0.92],
        moon_illuminance: phase_strength,
        lunar_shadow_strength: 0.55 * phase_strength,
        shadow_softness: 0.0,
        corona_boost: 0.0,
        star_visibility: smooth01((0.06 - sun[1]) / 0.24),
        eclipse_dim: 0.0,
    };
    match eclipse {
        EclipseMode::None => {}
        EclipseMode::SolarEclipse { coverage } => {
            let occlusion = smooth01((coverage.clamp(0.0, 1.0) - 0.5) / 0.5);
            state.sun_illuminance = 1.0 - 0.94 * occlusion;
            state.shadow_softness = occlusion;
            state.corona_boost = smooth01((coverage.clamp(0.0, 1.0) - 0.9) / 0.1);
            state.eclipse_dim = occlusion * 0.75;
            state.star_visibility = state.star_visibility.max(occlusion * 0.85);
        }
        EclipseMode::TotalLunarEclipse { progress } => {
            let p = progress.clamp(0.0, 1.0);
            let copper = smooth01(p);
            state.moon_color = [
                0.62 + (0.85 - 0.62) * copper,
                0.70 + (0.30 - 0.70) * copper,
                0.92 + (0.13 - 0.92) * copper,
            ];
            state.moon_illuminance *= 1.0 - 0.55 * copper;
            state.lunar_shadow_strength *= 1.0 - 0.5 * copper;
        }
    }
    state
}

/// Deep-cave floor ambient mirrored by the `MEGU_TERRAIN_LIT_WGSL` ambient
/// floor: a sealed-off space (`sky_light == 0`) rests just above a crushed
/// black, so torch and moon light read as real pools of colour.
pub const INEI_DEEP_CAVE_AMBIENT: [f32; 3] = [0.008, 0.009, 0.014];

/// Non-linear sky-light falloff `pow(sky_light / 15, 1.8)` over the vanilla
/// `0..=15` range. The WGSL `sky_light_factor` mirrors the same curve and
/// gates sky ambient plus the cave-entrance indirect bounce.
pub fn compute_sky_light_factor(sky_light: f32) -> f32 {
    let n = if sky_light.is_finite() {
        (sky_light / 15.0).clamp(0.0, 1.0)
    } else {
        0.0
    };
    if n <= 0.0 {
        0.0
    } else {
        n.powf(1.8)
    }
}

/// Vanilla `LightTexture.getBrightness(0.0, level)` — the `l / (4 - 3l)`
/// ramp over `l = level / 15`.
///
/// This crate is dependency-free, so the curve is restated here rather than
/// imported from `megu_client_gpu::lightmap` (whose `light_curve` is the same
/// function); the shadow module stays the authority for the *shader* side and
/// the light map for the *sampled* side.
pub fn vanilla_sky_light_response(sky_light: f32) -> f32 {
    let l = if sky_light.is_finite() {
        (sky_light / 15.0).clamp(0.0, 1.0)
    } else {
        0.0
    };
    l / (4.0 - 3.0 * l)
}

/// Underground direct-light gate: the Vanilla light-map response
/// [`vanilla_sky_light_response`] of `sky_light`.
///
/// A sealed cave (`sky_light == 0`) returns exactly `0.0`, so sun and moon
/// direct light can never bleed through rock even where the shadow map or a
/// missing cascade still reports `visibility == 1.0`. Because the gate *is*
/// the Vanilla ramp, a roofed cell leaks exactly as much direct sun as a
/// Vanilla light-map texel does: `sky_light == 1` is `1.8%`, where the
/// retired `smoothstep(0, 2, sky_light)` gate leaked `50%`.
pub fn compute_direct_light_gate(sky_light: f32) -> f32 {
    vanilla_sky_light_response(sky_light)
}

/// How much of the sky a column actually sees: `smoothstep(12, 15,
/// sky_light)`.
///
/// Outside the last shadow cascade the map has no answer, and the retired
/// fallback returned `1.0` — "fully sunlit" — for every one of those pixels.
/// Sampling this factor instead keeps genuinely open ground (`sky_light ==
/// 15`) at `1.0` while a roofed or cave cell fades toward the shadowed
/// value, so rock never leaks a sunlit rim past the cascade edge.
pub fn compute_sky_openness(sky_light: f32) -> f32 {
    if !sky_light.is_finite() {
        return 0.0;
    }
    smooth01((sky_light - 12.0) / 3.0)
}

/// Sun/moon handover weights for one `sun_elevation` (`sun_direction.y`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TwilightHandover {
    /// Weight of the shadow map against "fully lit" (`0.0` = no shadows).
    pub shadow_weight: f32,
    /// Scale applied to the sun's directional colour.
    pub sun_scale: f32,
}

/// Caster elevation (in `|sun_direction.y|`) at which the shadow map reaches
/// full strength; below it the weight ramps down to exactly zero *at* the
/// horizon.
pub const SHADOW_HANDOVER_ELEVATION: f32 = 0.12;

/// Smooth sun / moon shadow handover across the horizon.
///
/// The light-space matrix flips the caster from the sun to the real moon at
/// `sun_direction.y == 0.0`, a 180-degree rotation of every shadow. The
/// retired weight `smoothstep(0.02, 0.08, |y|)` parked a dead band around that
/// flip — roughly 8 seconds twice a day with the sun still near 60% and no
/// shadow at all — then snapped the map back on.
///
/// * `shadow_weight` ramps `smoothstep(0.0, 0.12, |sun_elevation|)`: zero
///   exactly at the flip, full once the caster is 0.12 (about 7 degrees)
///   above the horizon, continuous in between — so the crossover is a ramp.
/// * `sun_scale` ramps `smoothstep(-0.06, 0.14, sun_elevation)`: the sun's
///   own directional colour dims through the same window, so a fading shadow
///   map never leaves bright shadeless sunlight behind. Terrain keeps a warm
///   residual glow at the horizon (`0.216` of nominal), which is what reads
///   as twilight.
pub fn compute_twilight_handover(sun_elevation: f32) -> TwilightHandover {
    let elevation = if sun_elevation.is_finite() {
        sun_elevation.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    TwilightHandover {
        shadow_weight: smooth01(elevation.abs() / SHADOW_HANDOVER_ELEVATION),
        sun_scale: smooth01((elevation + 0.06) / 0.20),
    }
}

/// `FogRenderer.setupFog` terrain range `(start, end)` in blocks for an
/// Overworld-style dimension: `end == view`, `start == view - clamp(view /
/// 10, 4, 64)`.
///
/// Mirrors `megu_kernel::entity_interp::vanilla_fog_distances`
/// (`VanillaFogKind::Air { thick_fog: false }`); this crate is
/// dependency-free, so the two-term range is restated and cross-checked
/// against the kernel in `client-gpu/tests/sky_atmosphere_tests.rs`.
pub fn vanilla_air_fog_range(render_distance_blocks: f32) -> (f32, f32) {
    let view = if render_distance_blocks.is_finite() {
        render_distance_blocks.clamp(1.0, 4096.0)
    } else {
        128.0
    };
    (view - (view / 10.0).clamp(4.0, 64.0), view)
}

/// `FogRenderer.setupFog` `FOG_SKY` range `(start, end)` in blocks for
/// Overworld-style air: `(0.0, view)` on the *raw* render distance — the
/// sky call is the one `renderLevel` makes without the `32.0` floor.
///
/// Mirrors `megu_kernel::entity_interp::vanilla_sky_fog_distances`
/// (`VanillaFogKind::Air { thick_fog: false }`); cross-checked against the
/// kernel in `client-gpu/tests/sky_atmosphere_tests.rs`.
pub fn vanilla_sky_air_fog_range(render_distance_blocks: f32) -> (f32, f32) {
    let view = if render_distance_blocks.is_finite() {
        render_distance_blocks.clamp(1.0, 4096.0)
    } else {
        128.0
    };
    (0.0, view)
}

/// `-ln(1 - 0.92)`: the optical depth at which the terrain mist
/// ([`compute_yugen_valley_mist`] and its WGSL twin) reaches the `0.92`
/// ceiling it clamps at.
pub const RICH_MIST_OPTICAL_DEPTH: f32 = 2.525_728_6;

/// Mist density that saturates the terrain haze exactly at the Vanilla fog
/// end (`fog_range.1`), so the rich atmosphere dissolves terrain at the same
/// distance `FogRenderer.setupFog` does instead of a fixed magic density that
/// over-fogs long view distances and under-fogs short ones.
pub fn rich_mist_density(fog_range: (f32, f32)) -> f32 {
    let end = if fog_range.1.is_finite() {
        fog_range.1
    } else {
        0.0
    };
    if end <= 0.0 {
        return 0.0;
    }
    RICH_MIST_OPTICAL_DEPTH / end
}

/// Warm blackbody-style block-light temperature, mirrored by the WGSL
/// `color_temp`: incandescent gold beside a torch or lantern, deepening to
/// amber-orange as the light level falls off.
pub fn compute_block_light_color_temp(block_light: f32) -> [f32; 3] {
    let n = if block_light.is_finite() {
        (block_light / 15.0).clamp(0.0, 1.0)
    } else {
        0.0
    };
    [1.0, 0.32 + 0.55 * n, 0.08 + 0.42 * n * n]
}

/// Cave-entrance indirect bounce tint, mirrored by the WGSL
/// `cave_bounce_color`: warm daylight scatter by day, akane-iro depth at
/// dusk, and a quiet silver-blue under moonlight. `sun_elevation` is
/// `sun_direction.y`; `moon_strength` is `moon_color.w`.
pub fn compute_cave_bounce_color(sun_elevation: f32, moon_strength: f32) -> [f32; 3] {
    let elevation = if sun_elevation.is_finite() {
        sun_elevation
    } else {
        0.0
    };
    let moon = if moon_strength.is_finite() {
        moon_strength.clamp(0.0, 4.0)
    } else {
        0.0
    };
    let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let day = smooth01((elevation + 0.12) / 0.24);
    let twilight = 1.0 - smooth01(elevation.abs() / 0.28);
    let mut out = [0.0; 3];
    for (index, channel) in out.iter_mut().enumerate() {
        let day_bounce = mix(
            mix([0.26, 0.18, 0.11][index], [0.16, 0.20, 0.30][index], 0.55),
            [0.30, 0.13, 0.06][index],
            twilight * 0.6,
        );
        let moon_bounce = [0.035, 0.05, 0.10][index] * (0.3 + moon);
        *channel = mix(moon_bounce, day_bounce, day);
    }
    out
}

/// Sanitized `sky_light`/`block_light` pair with every A1 term the
/// `MEGU_TERRAIN_LIT_WGSL` fragment stage derives — a CPU mirror used to
/// verify the shader math without a GPU.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IneiSkyBlockLight {
    /// `sky_light` clamped into the vanilla `0..=15` range.
    pub sky_light: f32,
    /// `block_light` clamped into the vanilla `0..=15` range.
    pub block_light: f32,
    /// `pow(sky_light / 15, 1.8)`: gates sky ambient and entrance bounce.
    pub sky_factor: f32,
    /// `smoothstep(0, 2, sky_light)`: zero direct sun/moon in sealed caves.
    pub direct_gate: f32,
    /// Time-of-day tinted cave-entrance bounce colour.
    pub cave_bounce: [f32; 3],
    /// Warm blackbody block-light colour under quadratic falloff.
    pub block_rgb: [f32; 3],
}

/// Mirror of the light fields the packed terrain vertex already carries
/// (`block_light << 5 | sky_light << 9` inside `attributes`): unpacks both
/// channels and derives every sky/block lighting term the terrain shader
/// consumes.
pub fn compute_inei_sky_block_light(
    sky_light: f32,
    block_light: f32,
    sun_elevation: f32,
    moon_strength: f32,
) -> IneiSkyBlockLight {
    let sanitize = |value: f32| {
        if value.is_finite() {
            value.clamp(0.0, 15.0)
        } else {
            0.0
        }
    };
    let sky = sanitize(sky_light);
    let block = sanitize(block_light);
    let block_n = block / 15.0;
    IneiSkyBlockLight {
        sky_light: sky,
        block_light: block,
        sky_factor: compute_sky_light_factor(sky),
        direct_gate: compute_direct_light_gate(sky),
        cave_bounce: compute_cave_bounce_color(sun_elevation, moon_strength),
        block_rgb: scale(
            compute_block_light_color_temp(block),
            block_n * block_n,
        ),
    }
}

/// Multiplicative transmission RGB for one stained-glass colour index —
/// the CPU mirror of the WGSL `stained_glass_transmission_rgb` table in
/// [`MEGU_STAINED_GLASS_SHADOW_COLOR_WGSL`]. Indices follow the vanilla
/// `DyeColor` order (0 = white, 15 = black); anything else clamps to the
/// table ends instead of guessing a tint.
pub fn stained_glass_transmission_rgb(color_idx: u8) -> [f32; 3] {
    const TABLE: [[f32; 3]; 16] = [
        [0.97, 0.97, 0.97], // white
        [0.95, 0.52, 0.14], // orange
        [0.86, 0.30, 0.80], // magenta
        [0.36, 0.68, 0.92], // light blue
        [0.98, 0.84, 0.16], // yellow
        [0.52, 0.86, 0.14], // lime
        [0.95, 0.60, 0.72], // pink
        [0.34, 0.36, 0.38], // gray
        [0.64, 0.66, 0.68], // light gray
        [0.13, 0.60, 0.62], // cyan
        [0.56, 0.26, 0.76], // purple
        [0.22, 0.32, 0.86], // blue
        [0.46, 0.29, 0.17], // brown
        [0.36, 0.56, 0.13], // green
        [0.86, 0.14, 0.13], // red
        [0.09, 0.09, 0.10], // black
    ];
    TABLE[usize::from(color_idx.min(15))]
}

/// Eye-comfort highlight roll-off mirrored by the WGSL
/// `comfort_soft_shoulder` helper in [`MEGU_TERRAIN_LIGHTING_WGSL`], which
/// every terrain receiver splices. Colours
/// whose Rec.709 luma sits at or below the 0.72 knee pass through 1:1 so
/// vanilla block albedo keeps its iconic warmth and crisp contrast;
/// brighter lumas ease toward the 0.97 ceiling along a rational,
/// hue-preserving shoulder, so noon snow, quartz and sand roll off
/// softly instead of clipping to a flat, glaring white.
pub fn comfort_soft_shoulder(rgb: [f32; 3]) -> [f32; 3] {
    const KNEE: f32 = 0.72;
    const CEILING: f32 = 0.97;
    let color = rgb.map(|channel| {
        if channel.is_finite() {
            channel.max(0.0)
        } else {
            0.0
        }
    });
    let luma = color[0] * 0.2126 + color[1] * 0.7152 + color[2] * 0.0722;
    if luma <= 0.0 {
        return [0.0; 3];
    }
    let over = luma - KNEE;
    let compressed = if over > 0.0 {
        let span = CEILING - KNEE;
        KNEE + span * over / (over + span)
    } else {
        luma
    };
    color.map(|channel| (channel * (compressed / luma)).clamp(0.0, 1.0))
}

/// Optical air-mass transmittance mirrored by the WGSL
/// `atmosphere_sun_transmittance` helper shared by
/// [`MEGU_TERRAIN_LIT_WGSL`] and [`MEGU_SKY_ATMOSPHERE_WGSL`]. Rayleigh
/// lambda^-4 extinction slides direct sunlight from crisp warm-white at
/// the zenith to soft honey-amber at low elevation. The dawn/dusk
/// asymmetry tints overnight-settled, moist morning air toward pastel
/// rose-apricot while aerosol-rich evening air deepens to amber-copper.
/// Below the horizon the same curve crossfades (-0.18..0.08) into a
/// silvery-blue Purkinje moonlight so night silhouettes stay readable.
pub fn atmospheric_sun_transmittance(sun_dir: [f32; 3]) -> [f32; 3] {
    const RAYLEIGH_EXTINCTION: [f32; 3] = [0.16, 0.38, 0.88];
    const DUSK_TINT: [f32; 3] = [1.02, 0.88, 0.64];
    const DAWN_TINT: [f32; 3] = [1.01, 0.94, 0.86];
    const MOON_TINT: [f32; 3] = [0.62, 0.80, 1.12];
    let sun = normalize(sun_dir, [0.0, 1.0, 0.0]);
    let elevation = sun[1].max(0.0);
    let air_mass = 1.0 / (elevation + 0.085);
    let horizon = 1.0 - smooth01(elevation / 0.42);
    let dawn_factor = smooth01((sun[0] + 0.25) / 0.5);
    let mut transmittance = [0.0f32; 3];
    for (channel, coefficient) in RAYLEIGH_EXTINCTION.iter().copied().enumerate() {
        let tint =
            DUSK_TINT[channel] + (DAWN_TINT[channel] - DUSK_TINT[channel]) * dawn_factor;
        transmittance[channel] =
            (-air_mass * 0.13 * coefficient).exp() * (1.0 + (tint - 1.0) * horizon);
    }
    let night = 1.0 - smooth01((sun[1] + 0.18) / 0.26);
    let moon_mass = 1.0 / ((-sun[1]).max(0.0) + 0.085);
    for (channel, coefficient) in RAYLEIGH_EXTINCTION.iter().copied().enumerate() {
        let moonlight = (-moon_mass * 0.13 * coefficient).exp() * MOON_TINT[channel];
        transmittance[channel] =
            (transmittance[channel] * (1.0 - night) + moonlight * night).clamp(0.0, 4.0);
    }
    transmittance
}

/// Snell-refraction water optics mirrored by [`MEGU_WATER_SURFACE_WGSL`]:
/// returns `(optical_depth, fresnel)` for a view-to-normal incidence
/// cosine and a normalized water-column depth. `underwater` flips the
/// interface to water->air where incidence inside the 48.6-degree
/// critical cone (cos >= 0.661) transmits the Snell window and past it
/// total internal reflection returns `fresnel = 1.0`. The path length
/// follows the Snell-bent ray, so a face-on look reads as crystal-clear
/// shallows while a grazing look crosses a longer, more absorbing column.
pub fn water_refracted_optical_depth_and_fresnel(
    cos_theta: f32,
    depth: f32,
    underwater: bool,
) -> (f32, f32) {
    const F0: f32 = 0.0204;
    const CRITICAL_COS: f32 = 0.661;
    let cos_theta = if cos_theta.is_finite() {
        cos_theta.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let depth = if depth.is_finite() {
        depth.clamp(0.0, 4.0)
    } else {
        0.0
    };
    let fresnel = F0 + (1.0 - F0) * (1.0 - cos_theta).powi(5);
    if underwater {
        if cos_theta < CRITICAL_COS {
            // Total internal reflection: the underside of the surface
            // mirrors deep teal instead of transmitting the sky.
            return (depth / 0.30, 1.0);
        }
        // Inside Snell's window the ray already travels through water,
        // so its column length is the incidence path itself.
        return (depth / cos_theta.max(0.30), fresnel);
    }
    // Air -> water bends toward the normal (eta = 1 / 1.333).
    let eta = 1.0 / 1.333;
    let sin2_t = eta * eta * (1.0 - cos_theta * cos_theta);
    let cos_t = (1.0 - sin2_t).max(0.0).sqrt();
    (depth / cos_t.max(0.30), fresnel)
}

// ---------------------------------------------------------------------------
// Enhanced natural optics — CPU reference math + WGSL building blocks.
//
// Every function in this section is a pure optical term: it reads only its
// arguments, never allocates, and fails closed to `0.0`/neutral on
// non-finite input. The WGSL twins live in [`MEGU_ENHANCED_OPTICS_WGSL`]
// (pure helpers) and [`VOXEL_POINT_SHADOW_WGSL`] (voxel-DDA point-light
// shadows); consumers gate them on the enhanced tier so the vanilla
// receiver stays bit-identical.
// ---------------------------------------------------------------------------

/// Backlit foliage subsurface scattering. `albedo_rgb` must be the
/// *resolved* leaf colour — texture texel times biome/season tint — so
/// vanilla oak/cherry and every modded tree (Quark blossom, BoP, etc.)
/// glow in its own true colour with no per-species table.
///
/// Returns `pow(clamp(dot(-view_dir, sun_dir), 0, 1), 3) * translucency *
/// albedo * sun_color * sky_gate * shadow_factor`, where `sky_gate` is
/// `smoothstep(0.5, 10, sky_light)` — exactly `0.0` in a sealed cave
/// (`sky_light == 0`) and for any non-finite input.
pub fn foliage_backlit_sss(
    albedo_rgb: [f32; 3],
    sun_dir: [f32; 3],
    view_dir: [f32; 3],
    sky_light: f32,
    shadow_factor: f32,
    sun_color: [f32; 3],
    translucency: f32,
) -> [f32; 3] {
    let clean = |v: [f32; 3]| {
        v.map(|c| {
            if c.is_finite() {
                c.max(0.0)
            } else {
                0.0
            }
        })
    };
    let albedo = clean(albedo_rgb);
    let sun = normalize(sun_dir, [0.0, 1.0, 0.0]);
    let view = normalize(view_dir, [0.0, 0.0, 1.0]);
    let sun_color = clean(sun_color);
    if !sky_light.is_finite() || sky_light <= 0.0 {
        return [0.0; 3];
    }
    let sky_gate = smooth01((sky_light.clamp(0.0, 15.0) - 0.5) / 9.5);
    let shadow = if shadow_factor.is_finite() {
        shadow_factor.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let translucency = if translucency.is_finite() && translucency > 0.0 {
        translucency
    } else {
        0.0
    };
    let through = dot(scale(view, -1.0), sun).clamp(0.0, 1.0).powi(3);
    let gain = through * translucency * sky_gate * shadow;
    std::array::from_fn(|i| (gain * albedo[i] * sun_color[i]).clamp(0.0, 4.0))
}

/// Two-layer world-space wave normal for water surfaces. `world_xz` is the
/// fragment's world XZ in blocks, `time_sec` any monotonic clock, and
/// `strength` a `0..=1` amplitude clamp. Always returns a finite unit
/// vector with `y > 0` — the perturbation tilts `+Y` without ever flipping
/// the surface.
pub fn water_wave_normal(world_xz: [f32; 2], time_sec: f32, strength: f32) -> [f32; 3] {
    if !world_xz.iter().all(|v| v.is_finite()) || !time_sec.is_finite() {
        return [0.0, 1.0, 0.0];
    }
    let s = if strength.is_finite() {
        strength.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (px, py) = (world_xz[0], world_xz[1]);
    let w1x = (px * 1.7 + time_sec * 1.3).sin() + (py * 1.3 - time_sec * 0.9).sin();
    let w1z = (px * 1.1 - time_sec * 1.1).cos() + (py * 1.9 + time_sec * 0.7).sin();
    let w2x = (px * 3.1 - time_sec * 2.2).sin() + (py * 2.7 + time_sec * 1.4).cos();
    let w2z = (px * 2.3 + time_sec * 1.8).cos() + (py * 3.3 - time_sec * 1.2).sin();
    let gx = (w1x * 0.65 + w2x * 0.35) * s;
    let gz = (w1z * 0.65 + w2z * 0.35) * s;
    normalize([-gx, 1.0, -gz], [0.0, 1.0, 0.0])
}

/// One ridged two-sine interference layer of the caustic pattern, shared by
/// [`water_caustics_intensity`] at two world scales.
fn water_caustics_layer(p: [f32; 2]) -> f32 {
    let a = (p[0] * 2.1 + p[1] * 1.3).sin() * (p[1] * 2.7 - p[0] * 0.9).sin();
    let b = (p[0] * 4.3 - p[1] * 2.9 + 1.7).sin() * (p[1] * 3.9 + p[0] * 1.1 - 0.6).sin();
    (0.5 + 0.5 * a * b).clamp(0.0, 1.0).powi(6)
}

/// Projected shallow-water caustic intensity for a surface fragment.
/// `depth_blocks` is the water column estimate (`0` = touching bottom,
/// clamped at `6`); `shadow_factor` dims the pattern inside shadowed water.
/// Always finite and bounded `0..=0.5`.
pub fn water_caustics_intensity(
    world_xz: [f32; 2],
    time_sec: f32,
    depth_blocks: f32,
    shadow_factor: f32,
) -> f32 {
    if !world_xz.iter().all(|v| v.is_finite()) || !time_sec.is_finite() {
        return 0.0;
    }
    let depth = if depth_blocks.is_finite() {
        depth_blocks.clamp(0.0, 6.0)
    } else {
        6.0
    };
    let shadow = if shadow_factor.is_finite() {
        shadow_factor.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let drift = [time_sec * 0.11, -time_sec * 0.07];
    let c1 = water_caustics_layer([
        world_xz[0] * 0.55 + drift[0],
        world_xz[1] * 0.55 + drift[1],
    ]);
    let c2 = water_caustics_layer([
        world_xz[0] * 1.35 - time_sec * 0.17 + 17.0,
        world_xz[1] * 1.35 + time_sec * 0.13,
    ]);
    let pattern = c1 * 0.65 + c2 * 0.35;
    (pattern * (-depth * 0.55).exp() * shadow * 0.5).clamp(0.0, 0.5)
}

/// Wet-rock specular response: `(roughness_multiplier, sheen)`.
///
/// `wetness` is `0..=1` (rain or water adjacency); `0.0` returns exactly
/// `(1.0, 0.0)` — a dry surface keeps its authored roughness and gains no
/// lobe. Wet surfaces get a smoother effective roughness (multiplier down
/// to `0.2`) and a Blinn-Phong sheen peaked on the sun half-vector,
/// strengthened at grazing view angles and bounded `0..=1`.
pub fn wet_surface_specular(
    wetness: f32,
    view_dot_normal: f32,
    sun_dot_half: f32,
) -> (f32, f32) {
    let wet = if wetness.is_finite() {
        wetness.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if wet <= 0.0 {
        return (1.0, 0.0);
    }
    let ndv = if view_dot_normal.is_finite() {
        view_dot_normal.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let ndh = if sun_dot_half.is_finite() {
        sun_dot_half.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let spec = ndh.powf(42.0);
    let grazing = 0.30 + 0.70 * (1.0 - ndv);
    let sheen = (wet * wet * spec * (0.35 + 0.65 * grazing)).clamp(0.0, 1.0);
    ((1.0 - 0.80 * wet).clamp(0.2, 1.0), sheen)
}

/// Subtle hemisphere sky-bounce GI lift for cave-opening walls. Returns a
/// scalar `0..~0.2` the caller tints with sky/ambient colour; `sky_light`
/// uses the same `n^1.8` falloff as [`compute_sky_light_factor`], so a
/// sealed cave (`sky_light == 0`) returns exactly `0.0` and can never be
/// lit from above.
pub fn hemisphere_sky_bounce(normal: [f32; 3], sky_light: f32, sun_elevation: f32) -> f32 {
    if !sky_light.is_finite() || sky_light <= 0.0 {
        return 0.0;
    }
    let sky = compute_sky_light_factor(sky_light.clamp(0.0, 15.0));
    let ny = if normal[1].is_finite() {
        normal[1].clamp(0.0, 1.0)
    } else {
        0.0
    };
    let up = 0.30 + 0.70 * ny;
    let day = if sun_elevation.is_finite() {
        smooth01((sun_elevation.clamp(-1.0, 1.0) + 0.10) / 0.35)
    } else {
        0.0
    };
    sky * up * day * 0.16
}

/// Maximum Amanatides-Woo cell steps for [`dda_voxel_shadow_visibility`]
/// and its WGSL twin: a 16-block torch throw crosses at most ~16 cells
/// diagonally, so 16 steps resolve the whole penumbra reach while staying
/// cheap enough for a per-light per-fragment call.
pub const VOXEL_POINT_SHADOW_MAX_STEPS: u32 = 16;

/// Fast voxel-DDA visibility for one coloured point light: `1.0` clear,
/// `0.0` blocked. `voxel_bits` is the 1-bit packed occupancy volume in the
/// exact [`crate::voxel_dda_shadows`] layout (`word = idx >> 5`,
/// `bit = idx & 31`, `idx = x + 64 * (z + 64 * y)`, `1` = opaque); short or
/// missing words read as air. `from`/`to` are voxel-local coordinates with
/// `to` the light position — the cell containing `to` never counts as an
/// occluder, so a torch inside its own cell cannot shadow itself.
///
/// The march is a plain Amanatides-Woo traversal capped at
/// [`VOXEL_POINT_SHADOW_MAX_STEPS`] cells: rays that leave the volume, miss
/// it, degenerate (`from == to`, non-finite), or exhaust the step budget
/// all return `1.0` — never a panic, never fabricated darkness.
pub fn dda_voxel_shadow_visibility(
    voxel_bits: &[u32],
    from: [f32; 3],
    to: [f32; 3],
) -> f32 {
    const DIM: i32 = crate::voxel_dda_shadows::VOXEL_GRID_DIM as i32;
    const BIG_T: f32 = f32::MAX;
    const EPS: f32 = 1.0e-6;
    let opaque = |x: i32, y: i32, z: i32| -> bool {
        if x < 0 || y < 0 || z < 0 || x >= DIM || y >= DIM || z >= DIM {
            return false;
        }
        let idx = (x + DIM * (z + DIM * y)) as usize;
        if idx >> 5 >= voxel_bits.len() {
            return false;
        }
        (voxel_bits[idx >> 5] >> (idx & 31)) & 1 != 0
    };
    if !from.iter().chain(to.iter()).all(|v| v.is_finite()) {
        return 1.0;
    }
    let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if !len.is_finite() || len < EPS {
        return 1.0;
    }
    let dir = [d[0] / len, d[1] / len, d[2] / len];
    let mut cell = [
        from[0].floor() as i32,
        from[1].floor() as i32,
        from[2].floor() as i32,
    ];
    let end_cell = [to[0].floor() as i32, to[1].floor() as i32, to[2].floor() as i32];
    let mut step = [0i32; 3];
    let mut t_delta = [BIG_T; 3];
    let mut t_max = [BIG_T; 3];
    for a in 0..3 {
        if dir[a] > EPS {
            step[a] = 1;
            t_delta[a] = 1.0 / dir[a];
            t_max[a] = (cell[a] as f32 + 1.0 - from[a]) / dir[a];
        } else if dir[a] < -EPS {
            step[a] = -1;
            t_delta[a] = -1.0 / dir[a];
            t_max[a] = (cell[a] as f32 - from[a]) / dir[a];
        }
    }
    for _ in 0..VOXEL_POINT_SHADOW_MAX_STEPS {
        if cell == end_cell {
            return 1.0;
        }
        if opaque(cell[0], cell[1], cell[2]) {
            return 0.0;
        }
        // Amanatides-Woo: cross the nearest axis plane; lowest axis wins
        // ties, identical to the WGSL twin.
        let mut axis = 0usize;
        let mut t_next = t_max[0];
        if t_max[1] < t_next {
            axis = 1;
            t_next = t_max[1];
        }
        if t_max[2] < t_next {
            axis = 2;
        }
        cell[axis] += step[axis];
        t_max[axis] += t_delta[axis];
        if cell[0] < 0 || cell[1] < 0 || cell[2] < 0
            || cell[0] >= DIM
            || cell[1] >= DIM
            || cell[2] >= DIM
        {
            // The volume boundary is open air: nothing beyond it occludes.
            return 1.0;
        }
    }
    1.0
}

/// Why a cached shadow map can no longer be reused this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShadowDirtyReason {
    /// No frame has rendered into the cache yet.
    FirstFrame,
    /// The active quality preset changed since the last shadow render.
    PresetChanged,
    /// `world_revision` advanced: blocks inside the shadow radius changed.
    WorldEdited,
    /// The sun moved at least `angle_threshold_deg` from the cached pass.
    SunMoved,
    /// The camera crossed into a different snapped chunk region.
    CameraCrossedSnapRegion,
}

/// Result of [`DirtyOnlyShadowCache::should_rerender_shadow_map`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShadowCacheDecision {
    /// The previous depth pass still covers this frame; skip it entirely.
    ReuseCached,
    /// The depth pass must run again for the recorded reason.
    Rerender(ShadowDirtyReason),
}

/// Dirty-only shadow map cache. Skipping the depth pass whenever the sun,
/// camera snap region, and world edits allow it structurally cuts shadow
/// cost by 4x-8x on a typical play session. Sun drift accumulates against
/// the *rendered* direction, so slow motion still refreshes at the angular
/// threshold; nothing in here reads a wall clock.
#[derive(Clone, Debug)]
pub struct DirtyOnlyShadowCache {
    /// Normalized sun direction used by the last rendered depth pass.
    pub last_sun_dir: [f32; 3],
    /// Snapped camera cell used by the last rendered depth pass.
    pub last_camera_chunk: [i32; 3],
    /// World revision counter used by the last rendered depth pass.
    pub last_world_revision: u64,
    /// Angular movement required before the sun invalidates the cache.
    pub angle_threshold_deg: f32,
    last_quality: BuiltinShadowQuality,
    primed: bool,
}

impl Default for DirtyOnlyShadowCache {
    fn default() -> Self {
        Self::new()
    }
}

impl DirtyOnlyShadowCache {
    /// Default angular threshold: 0.75 degrees of sun travel.
    pub const DEFAULT_ANGLE_THRESHOLD_DEG: f32 = 0.75;

    pub fn new() -> Self {
        Self {
            last_sun_dir: [0.0; 3],
            last_camera_chunk: [0; 3],
            last_world_revision: 0,
            angle_threshold_deg: Self::DEFAULT_ANGLE_THRESHOLD_DEG,
            last_quality: BuiltinShadowQuality::Off,
            primed: false,
        }
    }

    /// Force the next call to return `Rerender(FirstFrame)`, e.g. after the
    /// depth array was resized or re-created.
    pub fn invalidate(&mut self) {
        self.primed = false;
    }

    /// Decide whether the shadow depth pass must run this frame.
    /// `camera_chunk` is the camera position already snapped by the caller
    /// (e.g. block position divided by the snap radius). `world_revision`
    /// increments whenever blocks inside the shadow radius change. On
    /// `Rerender` the supplied values become the new cached frame.
    pub fn should_rerender_shadow_map(
        &mut self,
        sun_dir: [f32; 3],
        camera_chunk: [i32; 3],
        world_revision: u64,
        quality: BuiltinShadowQuality,
    ) -> ShadowCacheDecision {
        let decision = self.decide(sun_dir, camera_chunk, world_revision, quality);
        if let ShadowCacheDecision::Rerender(_) = decision {
            self.last_sun_dir = sun_dir;
            self.last_camera_chunk = camera_chunk;
            self.last_world_revision = world_revision;
            self.last_quality = quality;
            self.primed = true;
        }
        decision
    }

    fn decide(
        &self,
        sun_dir: [f32; 3],
        camera_chunk: [i32; 3],
        world_revision: u64,
        quality: BuiltinShadowQuality,
    ) -> ShadowCacheDecision {
        if !self.primed {
            return ShadowCacheDecision::Rerender(ShadowDirtyReason::FirstFrame);
        }
        if quality != self.last_quality {
            return ShadowCacheDecision::Rerender(ShadowDirtyReason::PresetChanged);
        }
        if world_revision != self.last_world_revision {
            return ShadowCacheDecision::Rerender(ShadowDirtyReason::WorldEdited);
        }
        // Zero-cascade presets own no shadow map, so drift is irrelevant.
        if quality.config().cascade_count == 0 {
            return ShadowCacheDecision::ReuseCached;
        }
        let threshold = if self.angle_threshold_deg.is_finite() && self.angle_threshold_deg > 0.0 {
            self.angle_threshold_deg
        } else {
            Self::DEFAULT_ANGLE_THRESHOLD_DEG
        };
        if !sun_dir.iter().all(|v| v.is_finite()) {
            return ShadowCacheDecision::Rerender(ShadowDirtyReason::SunMoved);
        }
        let a = normalize(self.last_sun_dir, [1.0, 0.0, 0.0]);
        let b = normalize(sun_dir, [1.0, 0.0, 0.0]);
        if dot(a, b).clamp(-1.0, 1.0).acos().to_degrees() >= threshold {
            return ShadowCacheDecision::Rerender(ShadowDirtyReason::SunMoved);
        }
        if camera_chunk != self.last_camera_chunk {
            return ShadowCacheDecision::Rerender(ShadowDirtyReason::CameraCrossedSnapRegion);
        }
        ShadowCacheDecision::ReuseCached
    }
}

/// Fixed render-scale presets. Deterministic by design: there is no dynamic
/// resolution feedback loop, only these five steps.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RenderScalePreset {
    /// 100% - default, UI and world both at native resolution.
    #[default]
    Native100,
    /// 85%
    Quality85,
    /// 75%
    Balanced75,
    /// 67%
    Performance67,
    /// 50%
    UltraPerf50,
}

impl RenderScalePreset {
    pub const fn percent(self) -> u32 {
        match self {
            Self::Native100 => 100,
            Self::Quality85 => 85,
            Self::Balanced75 => 75,
            Self::Performance67 => 67,
            Self::UltraPerf50 => 50,
        }
    }

    /// Deterministic floor-scaled render target size, clamped to at least
    /// 1x1. Never upscales because every preset is at or under 100%.
    pub fn scaled_dimensions(self, width: u32, height: u32) -> (u32, u32) {
        let pct = self.percent() as u64;
        let w = (width as u64 * pct / 100).clamp(1, u32::MAX as u64);
        let h = (height as u64 * pct / 100).clamp(1, u32::MAX as u64);
        (w as u32, h as u32)
    }
}

fn camera_axes(camera: &ShadowCamera) -> ([f32; 3], [f32; 3], [f32; 3]) {
    let forward = normalize(camera.forward, [0.0, 0.0, 1.0]);
    let desired_up = normalize(camera.up, [0.0, 1.0, 0.0]);
    let chosen_up = if dot(forward, desired_up).abs() > 0.99 {
        if forward[1].abs() < 0.99 {
            [0.0, 1.0, 0.0]
        } else {
            [0.0, 0.0, 1.0]
        }
    } else {
        desired_up
    };
    let right = normalize(cross(forward, chosen_up), [1.0, 0.0, 0.0]);
    let up = normalize(cross(right, forward), [0.0, 1.0, 0.0]);
    (forward, right, up)
}

fn camera_matrix(
    position: [f32; 3],
    axes: ([f32; 3], [f32; 3], [f32; 3]),
    near: f32,
    far: f32,
    tan_half_fov: f32,
    aspect: f32,
) -> [[f32; 4]; 4] {
    let (forward, right, up) = axes;
    let x_scale = 1.0 / (tan_half_fov * aspect);
    let y_scale = 1.0 / tan_half_fov;
    let z_scale = far / (far - near);
    [
        [
            right[0] * x_scale,
            up[0] * y_scale,
            forward[0] * z_scale,
            forward[0],
        ],
        [
            right[1] * x_scale,
            up[1] * y_scale,
            forward[1] * z_scale,
            forward[1],
        ],
        [
            right[2] * x_scale,
            up[2] * y_scale,
            forward[2] * z_scale,
            forward[2],
        ],
        [
            -dot(position, right) * x_scale,
            -dot(position, up) * y_scale,
            -dot(position, forward) * z_scale - near * z_scale,
            -dot(position, forward),
        ],
    ]
}

/// Stable frustum-fitted light projections snapped to whole shadow texels.
/// No wall-clock input, allocation of GPU resources, or unsafe type casting.
/// The moon phase follows the vanilla `day % 8` cycle; eclipses stay opt-in
/// through [`build_shadow_uniforms_celestial`].
pub fn build_shadow_uniforms(
    camera: ShadowCamera,
    config: CascadeConfig,
    world_time_ticks: u64,
) -> ShadowUniforms {
    let moon_phase = ((world_time_ticks / 24_000) % 8) as u8;
    build_shadow_uniforms_celestial(
        camera,
        config,
        world_time_ticks,
        moon_phase,
        EclipseMode::None,
    )
}

/// [`build_shadow_uniforms`] with an explicit 8-phase moon and an opt-in
/// eclipse mode. Everything [`compute_celestial_lighting`] derives is folded
/// into the uniform block here, so the shaders stay branch-light.
pub fn build_shadow_uniforms_celestial(
    camera: ShadowCamera,
    config: CascadeConfig,
    world_time_ticks: u64,
    moon_phase: u8,
    eclipse: EclipseMode,
) -> ShadowUniforms {
    let position = if camera.position.iter().all(|v| v.is_finite()) {
        camera.position
    } else {
        [0.0; 3]
    };
    let (forward, right, up) = camera_axes(&camera);
    let near = if camera.near.is_finite() {
        camera.near.max(0.01)
    } else {
        0.1
    };
    let far = if camera.far.is_finite() {
        camera.far.max(near + 1.0)
    } else {
        192.0
    };
    let fov = if camera.fov_y_radians.is_finite() {
        camera.fov_y_radians.clamp(0.1, PI - 0.1)
    } else {
        PI / 3.0
    };
    let aspect = if camera.aspect_ratio.is_finite() {
        camera.aspect_ratio.clamp(0.25, 8.0)
    } else {
        16.0 / 9.0
    };
    let tan_half_fov = (fov * 0.5).tan();
    let sun = compute_sun_direction(world_time_ticks);
    // Sun by day, moon by night: below the horizon the shadow caster is the
    // real moon at -sun instead of a disabled map. The solar arc lies in
    // XY, so Z stays a continuous light-space reference at noon and
    // midnight alike; switching axes would rotate shadows.
    let caster = if sun[1] >= 0.0 {
        sun
    } else {
        scale(sun, -1.0)
    };
    let light_right = normalize(cross([0.0, 0.0, 1.0], caster), [1.0, 0.0, 0.0]);
    let light_up = cross(caster, light_right);
    let count = config.cascade_count.min(3);
    let splits = compute_cascade_splits(near, far, count, 0.65);
    let mut matrices = [[[0.0; 4]; 4]; 3];
    let mut split_uniform = [far; 4];
    for (index, &end) in splits.iter().enumerate() {
        let start = if index == 0 { near } else { splits[index - 1] };
        let center = add(position, scale(forward, (start + end) * 0.5));
        let mut radius_squared = 0.0f32;
        for distance in [start, end] {
            let h = tan_half_fov * distance;
            let w = h * aspect;
            let face_center = add(position, scale(forward, distance));
            for x in [-1.0, 1.0] {
                for y in [-1.0, 1.0] {
                    let corner = add(add(face_center, scale(right, x * w)), scale(up, y * h));
                    let delta = add(corner, scale(center, -1.0));
                    radius_squared = radius_squared.max(dot(delta, delta));
                }
            }
        }
        // Stable extent quantized to a sixteenth of a world block.
        let radius = (radius_squared.sqrt() * 16.0).ceil().max(16.0) / 16.0;
        let texel = 2.0 * radius / config.map_resolution.max(1) as f32;
        let snap = |coordinate: f32| (coordinate / texel).round() * texel;
        let cx = snap(dot(center, light_right));
        let cy = snap(dot(center, light_up));
        let cz = snap(dot(center, caster));
        let depth_radius = radius * 4.0;
        let inverse_depth = 1.0 / (2.0 * depth_radius);
        matrices[index] = [
            [
                light_right[0] / radius,
                light_up[0] / radius,
                -caster[0] * inverse_depth,
                0.0,
            ],
            [
                light_right[1] / radius,
                light_up[1] / radius,
                -caster[1] * inverse_depth,
                0.0,
            ],
            [
                light_right[2] / radius,
                light_up[2] / radius,
                -caster[2] * inverse_depth,
                0.0,
            ],
            [
                -cx / radius,
                -cy / radius,
                (depth_radius + cz) * inverse_depth,
                1.0,
            ],
        ];
        split_uniform[index] = end;
    }

    let celestial = compute_celestial_lighting(world_time_ticks, moon_phase, eclipse);
    let daylight = ((sun[1] + 0.12) / 0.24).clamp(0.0, 1.0);
    // Muted akane-iro sunlight near the horizon, without a sudden color step.
    let twilight = 1.0 - smooth01(sun[1].abs() / 0.28);
    let day_phase = (world_time_ticks % 24_000) as f32 / 24_000.0;
    // Shared sun/moon handover: the map weight ramps to zero exactly at the
    // caster flip and the sun dims through the same window, so a fading map
    // never leaves bright shadeless sunlight behind.
    let handover = compute_twilight_handover(sun[1]);
    // Moonlight ramps in just past the crossing, on the same envelope.
    let horizon_fade = handover.shadow_weight;
    let moon_strength = (1.0 - daylight) * celestial.moon_illuminance * horizon_fade;
    // The rich mist saturates at the Vanilla fog end for this view distance
    // (`vanilla_far_plane` is the render distance x4) instead of a fixed
    // density that over-fogs long views and under-fogs short ones.
    let mist_density = rich_mist_density(vanilla_air_fog_range(far * 0.25));
    ShadowUniforms {
        light_view_proj: matrices,
        camera_view_proj: camera_matrix(
            position,
            (forward, right, up),
            near,
            far,
            tan_half_fov,
            aspect,
        ),
        cascade_splits: split_uniform,
        sun_direction: [sun[0], sun[1], sun[2], 0.0],
        sun_color: [
            (0.95 + 0.16 * twilight) * daylight * celestial.sun_illuminance * handover.sun_scale,
            (0.92 - 0.18 * twilight) * daylight * celestial.sun_illuminance * handover.sun_scale,
            (0.85 - 0.40 * twilight) * daylight * celestial.sun_illuminance * handover.sun_scale,
            1.0,
        ],
        moon_color: [
            celestial.moon_color[0] * 0.19,
            celestial.moon_color[1] * 0.24,
            celestial.moon_color[2] * 0.34,
            moon_strength,
        ],
        camera_position: [position[0], position[1], position[2], 1.0],
        camera_forward: [forward[0], forward[1], forward[2], 0.0],
        camera_right: [right[0], right[1], right[2], tan_half_fov * aspect],
        camera_up: [up[0], up[1], up[2], tan_half_fov],
        shadow_params: [
            config.map_resolution as f32,
            count as f32,
            config.pcf_taps as f32,
            0.0,
        ],
        render_params: [config.shader_tier as f32, day_phase, mist_density, 1.0],
        celestial_params: [
            celestial.star_visibility,
            celestial.corona_boost,
            celestial.lunar_shadow_strength,
            celestial.eclipse_dim,
        ],
    }
}

/// Depth-only shadow caster. The renderer chooses the array layer via w.
pub const MEGU_SHADOW_DEPTH_WGSL: &str = r#"
struct ShadowUniforms {
    light_view_proj: array<mat4x4<f32>, 3>,
    camera_view_proj: mat4x4<f32>,
    cascade_splits: vec4<f32>,
    sun_direction: vec4<f32>,
    sun_color: vec4<f32>,
    moon_color: vec4<f32>,
    camera_position: vec4<f32>,
    camera_forward: vec4<f32>,
    camera_right: vec4<f32>,
    camera_up: vec4<f32>,
    shadow_params: vec4<f32>,
    render_params: vec4<f32>,
    celestial_params: vec4<f32>,
};
@group(0) @binding(0) var<uniform> shadow: ShadowUniforms;

struct DepthInput {
    @location(0) world_position: vec3<f32>,
};
@vertex
fn vs_main(input: DepthInput) -> @builtin(position) vec4<f32> {
    let cascade = min(u32(shadow.shadow_params.w), 2u);
    return shadow.light_view_proj[cascade] * vec4<f32>(input.world_position, 1.0);
}
@fragment
fn fs_main() {}
"#;

/// Additional depth-only vertex inputs for packed terrain, transformed
/// sub-world meshes and instanced parts. Appended to the built-in depth WGSL
/// by the GPU renderer so all three draw paths share the cascade matrices.
pub const MEGU_SHADOW_CASTERS_WGSL: &str = r#"
struct ShadowSection {
    origin: vec3<f32>,
    _pad0: f32,
    biome_tint: vec3<f32>,
    biome_tint_strength: f32,
};
struct ShadowDraw {
    mvp: mat4x4<f32>,
    model: mat4x4<f32>,
    params: vec4<f32>,
    params2: vec4<f32>,
};
@group(1) @binding(1) var<uniform> section: ShadowSection;
@group(2) @binding(0) var<uniform> draw: ShadowDraw;

@vertex
fn vs_terrain(@location(0) packed_pos: u32) -> @builtin(position) vec4<f32> {
    let local = vec3<f32>(f32(packed_pos & 31u),
        f32(packed_pos >> 10u) / 1024.0, f32((packed_pos >> 5u) & 31u));
    let world = section.origin + local;
    return shadow.light_view_proj[u32(shadow.shadow_params.w)] * vec4<f32>(world, 1.0);
}

@vertex
fn vs_lit(@location(0) position: vec3<f32>) -> @builtin(position) vec4<f32> {
    return shadow.light_view_proj[u32(shadow.shadow_params.w)]
        * draw.model * vec4<f32>(position, 1.0);
}

fn shadow_rotate_euler(p: vec3<f32>, rot: vec3<f32>) -> vec3<f32> {
    let cx = cos(rot.x);
    let sx = sin(rot.x);
    let cy = cos(rot.y);
    let sy = sin(rot.y);
    let cz = cos(rot.z);
    let sz = sin(rot.z);
    var v = vec3<f32>(p.x, p.y * cx - p.z * sx, p.y * sx + p.z * cx);
    v = vec3<f32>(v.x * cy + v.z * sy, v.y, v.z * cy - v.x * sy);
    v = vec3<f32>(v.x * cz - v.y * sz, v.x * sz + v.y * cz, v.z);
    return v;
}

@vertex
fn vs_inst(
    @location(0) position: vec3<f32>,
    @location(3) pos_scale: vec4<f32>,
    @location(4) rot: vec4<f32>,
) -> @builtin(position) vec4<f32> {
    let local = shadow_rotate_euler(position * pos_scale.w, rot.xyz) + pos_scale.xyz;
    return shadow.light_view_proj[u32(shadow.shadow_params.w)]
        * draw.model * vec4<f32>(local, 1.0);
}
"#;

/// Added to the composed opaque terrain and lit shaders when shadow maps
/// are enabled. Shadow bindings occupy group 3; the zero-cascade pipelines
/// contain neither these bindings nor texture sampling instructions.
pub const MEGU_SHADOW_SAMPLING_WGSL: &str = r#"
struct ShadowUniforms {
    light_view_proj: array<mat4x4<f32>, 3>,
    camera_view_proj: mat4x4<f32>,
    cascade_splits: vec4<f32>,
    sun_direction: vec4<f32>,
    sun_color: vec4<f32>,
    moon_color: vec4<f32>,
    camera_position: vec4<f32>,
    camera_forward: vec4<f32>,
    camera_right: vec4<f32>,
    camera_up: vec4<f32>,
    shadow_params: vec4<f32>,
    render_params: vec4<f32>,
    celestial_params: vec4<f32>,
};
@group(3) @binding(0) var<uniform> shadow: ShadowUniforms;
@group(3) @binding(1) var shadow_depth: texture_depth_2d_array;
@group(3) @binding(2) var shadow_compare: sampler_comparison;

// Compile-time Vogel disk: point i sits at radius sqrt((i + 0.5) / 16)
// along golden angle i * 2.39996323. Rescaling by 4 * inverseSqrt(taps)
// reproduces the exact sqrt((i + 0.5) / taps) footprint for any tap count
// <= 16, so the loop below needs no per-tap sqrt/sin/cos.
const VOGEL_16 = array<vec2<f32>, 16>(
    vec2<f32>(0.1767766922712326, 0.0),
    vec2<f32>(-0.2257721722126007, 0.206825852394104),
    vec2<f32>(0.03455798327922821, -0.3937712013721466),
    vec2<f32>(0.28457140922546387, 0.37117263674736023),
    vec2<f32>(-0.522223174571991, -0.09237373620271683),
    vec2<f32>(0.4946953356266022, -0.31468483805656433),
    vec2<f32>(-0.16546531021595, 0.6155251860618591),
    vec2<f32>(-0.31556200981140137, -0.6075941324234009),
    vec2<f32>(0.6846423149108887, 0.25002971291542053),
    vec2<f32>(-0.7122558951377869, 0.29400935769081116),
    vec2<f32>(0.343354195356369, -0.7337287664413452),
    vec2<f32>(0.253730446100235, 0.8089319467544556),
    vec2<f32>(-0.7647467851638794, -0.4431843161582947),
    vec2<f32>(0.8971335887908936, -0.19723407924175262),
    vec2<f32>(-0.5475055575370789, 0.7787731885910034),
    vec2<f32>(-0.1264883130788803, -0.9760894775390625)
);

// Eight precomputed rotation directions keep this shared shader free of
// per-fragment trigonometry while varying the disk orientation by position.
const SHADOW_ROTATIONS = array<vec2<f32>, 8>(
    vec2<f32>(1.0, 0.0),
    vec2<f32>(0.70710677, 0.70710677),
    vec2<f32>(0.0, 1.0),
    vec2<f32>(-0.70710677, 0.70710677),
    vec2<f32>(-1.0, 0.0),
    vec2<f32>(-0.70710677, -0.70710677),
    vec2<f32>(0.0, -1.0),
    vec2<f32>(0.70710677, -0.70710677)
);

// Day casts from the sun, night casts from the real moon at -sun — the
// shadow map stays live through the whole day cycle instead of disabling
// at dusk. The caller fades the horizon handover via `caster_shadow_weight`.
fn shadow_caster_direction() -> vec3<f32> {
    let sun = normalize(shadow.sun_direction.xyz);
    return select(-sun, sun, sun.y >= 0.0);
}

// Sun/moon handover weight: zero exactly at the crossing (where the light
// space flips 180 degrees) and full once the caster is 0.12 above the
// horizon, so the swap is a ramp instead of a dead band plus a snap.
fn caster_shadow_weight(sun_elevation: f32) -> f32 {
    return smoothstep(0.0, 0.12, abs(sun_elevation));
}

// How much of the sky a column sees. Outside the last cascade the map has no
// answer; this decision factor keeps open ground lit while a roofed or cave
// cell fades toward shadow instead of defaulting to 1.0.
fn sky_openness(sky_light: f32) -> f32 {
    return smoothstep(12.0, 15.0, sky_light);
}

fn shadow_cascade_visibility(world: vec3<f32>, n: vec3<f32>, layer: u32,
                             disk_rot: mat2x2<f32>, sky_open: f32) -> f32 {
    let caster = shadow_caster_direction();
    let incidence = clamp(dot(n, caster), 0.0, 1.0);
    let receiver = world + n * (0.015 + 0.05 * (1.0 - incidence));
    let clip = shadow.light_view_proj[layer] * vec4<f32>(receiver, 1.0);
    let uv = clip.xy * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    if (any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0))
        || clip.z <= 0.0 || clip.z >= 1.0) {
        return sky_open;
    }
    let resolution = max(shadow.shadow_params.x, 1.0);
    let taps = max(1u, min(u32(shadow.shadow_params.z), 16u));
    let bias = 0.00035 + (1.0 - incidence) * 0.0015;
    // sqrt((i + 0.5) / taps) == VOGEL_16[i].xy * 4 / sqrt(taps): a single
    // inverseSqrt per pixel replaces per-tap radius/trigonometric work.
    let disk_scale = 4.0 * inverseSqrt(f32(taps)) * 1.7 / resolution;
    var visibility = 0.0;
    for (var i = 0u; i < taps; i = i + 1u) {
        let offset = disk_rot * (VOGEL_16[i] * disk_scale);
        visibility += textureSampleCompareLevel(shadow_depth, shadow_compare,
            uv + offset, i32(layer), clip.z - bias);
    }
    return visibility / f32(taps);
}

fn shadow_visibility(world: vec3<f32>, n: vec3<f32>) -> f32 {
    // No vertex sky block light on this entry point (composite receivers keep
    // their own light attributes): assume open sky, the historical contract.
    return shadow_visibility_open(world, n, 1.0);
}

fn shadow_visibility_open(world: vec3<f32>, n: vec3<f32>, sky_open: f32) -> f32 {
    // Horizon handover: the map weight ramps to zero exactly at the caster
    // flip and back up once the sun or moon is 0.12 above the horizon, so
    // neither the swap nor a dead band ever pops a hard shadow edge.
    let horizon_fade = caster_shadow_weight(shadow.sun_direction.y);
    if (horizon_fade <= 0.0) { return 1.0; }
    let count = u32(shadow.shadow_params.y);
    if (count == 0u) { return 1.0; }
    // Zero configured filter taps means the preset bought no soft-shadow
    // budget. The lit-terrain receiver (`sample_cascade`) already answers
    // "unshadowed" for that case, so this composite receiver must agree
    // instead of clamping the tap count up to one and running a biased tap —
    // two receivers of the same map disagreeing is how a single stale tap
    // shows up as acne on one pass and not the other.
    if (u32(clamp(shadow.shadow_params.z, 0.0, 32.0)) == 0u) { return 1.0; }
    // Caster-backface early-out: a face strictly turned away from the
    // active caster — the sun by day, the moon at -sun by night — is
    // self-shadowed by its own block, so no shadow tap is ever needed.
    if (dot(n, shadow_caster_direction()) <= 0.0) { return 0.0; }
    // Interleaved-gradient hash chooses a fixed 45-degree rotation once
    // per fragment, even when a cascade blend needs two PCF evaluations.
    // Include world.y so vertical walls vary across height, and mask with
    // `& 7u` so floating-point rounding near 1.0 can never index OOB `8u`.
    // `hash_world` stays in absolute world space (rewritten to
    // `world + shadow.camera_position.xyz` for camera-relative terrain) so
    // the PCF disk never swims when the camera moves.
    let hash_world = world;
    let hash = fract(52.9829189 * fract(dot(hash_world,
                                          vec3<f32>(0.06711056, 0.04393123, 0.00583715))));
    let axis = SHADOW_ROTATIONS[u32(hash * 8.0) & 7u];
    let disk_rot = mat2x2<f32>(axis, vec2<f32>(-axis.y, axis.x));
    let distance_along_view = dot(world - shadow.camera_position.xyz,
                                    shadow.camera_forward.xyz);
    var layer = 0u;
    if (count > 1u && distance_along_view > shadow.cascade_splits.x) { layer = 1u; }
    if (count > 2u && distance_along_view > shadow.cascade_splits.y) { layer = 2u; }
    var visibility = shadow_cascade_visibility(world, n, layer, disk_rot, sky_open);
    if (layer + 1u < count) {
        var start = 0.1;
        if (layer > 0u) {
            start = shadow.cascade_splits[layer - 1u];
        }
        let end = shadow.cascade_splits[layer];
        let band = max((end - start) * 0.08, 0.01);
        let blend = smoothstep(end - band, end, distance_along_view);
        // Next-cascade guard: blend == 0 contributes nothing, so the second
        // cascade PCF only runs inside the ~8% blend band.
        if (blend > 0.001) {
            visibility = mix(visibility,
                shadow_cascade_visibility(world, n, layer + 1u, disk_rot, sky_open),
                blend);
        }
    }
    return mix(1.0, visibility, horizon_fade);
}
"#;

/// Shared WGSL for the two Settings -> Video terrain-light toggles plus the
/// drifting cloud-shadow deck: the eye-comfort highlight roll-off
/// ([`comfort_soft_shoulder`]), the two-layer cloud coverage field and the soft
/// cloud-shadow visibility curve.
///
/// Two receivers splice this *same* literal, and neither needs a new binding:
/// `MEGU_TERRAIN_LIT_WGSL` (the shadow-mapped entity/BER terrain path, which
/// reads precipitation from its own `shadow.sun_direction.w` lane) and
/// `COMPOSITE_TERRAIN_WGSL` (section terrain, which reads the same facts from
/// the shared `env` uniform). Precipitation and deck coverage are therefore
/// parameters instead of binding reads — one definition, two uniform owners,
/// no second hand-maintained copy. The Rust twin is
/// [`comfort_soft_shoulder`].
#[macro_export]
macro_rules! megu_terrain_lighting_wgsl {
    () => {
        r#"
// Eye-comfort highlight roll-off, mirrored by the Rust
// `comfort_soft_shoulder`: albedo under the knee passes through 1:1 so
// block textures keep their warmth and contrast, while brighter lumas
// ease toward the ceiling along a hue-preserving rational shoulder —
// noon snow and sand never clip to a flat, glaring white.
fn comfort_soft_shoulder(c: vec3<f32>) -> vec3<f32> {
    let luma = dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
    if (luma <= 0.0) {
        return vec3<f32>(0.0);
    }
    let knee = 0.72;
    let span = 0.97 - knee;
    let over = luma - knee;
    var compressed = luma;
    if (over > 0.0) {
        compressed = knee + span * over / (over + span);
    }
    return clamp(c * (compressed / luma), vec3<f32>(0.0), vec3<f32>(1.0));
}
// Two low-cost cloud layers drift with the same day clock as the sky dome.
// Their soft coverage both shades exposed terrain and leaves luminous gaps
// for the atmospheric shaft hint below.
fn cloud_coverage(world_xz: vec2<f32>, day_phase: f32) -> f32 {
    let phase = day_phase * 6.2831853;
    let drift = phase * 0.013;
    let p0 = world_xz * 0.018 + vec2<f32>(drift * 0.72, drift * 0.31);
    let broad = sin(dot(p0, vec2<f32>(1.31, 0.73)))
        * cos(dot(p0, vec2<f32>(-0.49, 1.17)));
    let p1 = world_xz * 0.044 + vec2<f32>(drift * -0.53, drift * 0.37);
    let fine = sin(dot(p1, vec2<f32>(2.47, -1.81)))
        * cos(dot(p1, vec2<f32>(1.63, 2.09)));
    let field = 0.68 * broad + 0.32 * fine;
    return smoothstep(-0.20, 0.62, field);
}
// Soft cloud-shadow visibility in `0.35..=1.0`: `precipitation` is the live
// rain ramp (it thickens the deck), `coverage` the deck occupancy the owner
// publishes (`1.0` when its field already carries the weather ramp).
fn cloud_shadow_visibility(world_xz: vec2<f32>, day_phase: f32,
                           sky_light: f32, precipitation: f32,
                           coverage: f32) -> f32 {
    let sky_open = smoothstep(10.8, 14.25, sky_light);
    let rain = clamp(precipitation, 0.0, 1.0);
    let deck = cloud_coverage(world_xz, day_phase) * (0.45 + 0.55 * rain)
        * clamp(coverage, 0.0, 1.0);
    return mix(1.0, 1.0 - 0.65 * deck, sky_open);
}
"#
    };
}

/// The `megu_terrain_lighting_wgsl!` block as an addressable string, for
/// hosts that assemble WGSL at run time.
pub const MEGU_TERRAIN_LIGHTING_WGSL: &str = megu_terrain_lighting_wgsl!();

/// Lit terrain with cascaded comparison samplers, quality-dependent PCF,
/// hemisphere and warm bounce ambient, atmospheric fog and colored VFX lights.
///
/// The comfort roll-off and cloud-shadow helpers are prepended from the single
/// shared `megu_terrain_lighting_wgsl!` literal rather than repeated here.
pub const MEGU_TERRAIN_LIT_WGSL: &str = concat!(
    megu_terrain_lighting_wgsl!(),
    r#"
struct ShadowUniforms {
    light_view_proj: array<mat4x4<f32>, 3>,
    camera_view_proj: mat4x4<f32>,
    cascade_splits: vec4<f32>,
    sun_direction: vec4<f32>,
    sun_color: vec4<f32>,
    moon_color: vec4<f32>,
    camera_position: vec4<f32>,
    camera_forward: vec4<f32>,
    camera_right: vec4<f32>,
    camera_up: vec4<f32>,
    shadow_params: vec4<f32>,
    render_params: vec4<f32>,
    celestial_params: vec4<f32>,
};
struct PointLight {
    position_radius: vec4<f32>,
    color_intensity: vec4<f32>,
};
struct DynamicLights {
    light_count: vec4<u32>,
    lights: array<PointLight, 64>,
};
@group(0) @binding(0) var<uniform> shadow: ShadowUniforms;
@group(0) @binding(1) var shadow_depth: texture_depth_2d_array;
@group(0) @binding(2) var depth_comparison: sampler_comparison;
@group(0) @binding(3) var<uniform> dynamic_lights: DynamicLights;

struct TerrainInput {
    @location(0) world_position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) albedo: vec3<f32>,
    // Packed terrain attribute word matching PackedVertex.attributes:
    // block_light at bits 5..8, sky_light at bits 9..12.
    @location(3) light_attr: u32,
};
struct TerrainOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) world_position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) albedo: vec3<f32>,
    // x = sky_light (0..15), y = block_light (0..15).
    @location(3) sky_block_light: vec2<f32>,
};
@vertex
fn vs_main(input: TerrainInput) -> TerrainOutput {
    var out: TerrainOutput;
    out.position = shadow.camera_view_proj * vec4<f32>(input.world_position, 1.0);
    out.world_position = input.world_position;
    out.normal = input.normal;
    out.albedo = input.albedo;
    out.sky_block_light = vec2<f32>(f32((input.light_attr >> 9u) & 0xfu),
                                    f32((input.light_attr >> 5u) & 0xfu));
    return out;
}
fn poisson(i: u32) -> vec2<f32> {
    let points = array<vec2<f32>, 9>(
        vec2<f32>(-0.71, 0.18), vec2<f32>(0.23, 0.66),
        vec2<f32>(0.81, -0.19), vec2<f32>(-0.25, -0.78),
        vec2<f32>(0.09, 0.03), vec2<f32>(-0.87, -0.52),
        vec2<f32>(0.61, 0.73), vec2<f32>(0.39, -0.91),
        vec2<f32>(-0.40, 0.85)
    );
    return points[i];
}
// Compile-time Vogel disk: point i sits at radius sqrt((i + 0.5) / 16)
// along golden angle i * 2.3999632. Rescaling by 4 * inverseSqrt(taps)
// reproduces the exact sqrt((i + 0.5) / taps) footprint for any tap count
// <= 16, so the loop below needs no per-tap sqrt/sin/cos.
const VOGEL_16 = array<vec2<f32>, 16>(
    vec2<f32>(0.1767766922712326, 0.0),
    vec2<f32>(-0.2257721722126007, 0.206825852394104),
    vec2<f32>(0.03455798327922821, -0.3937712013721466),
    vec2<f32>(0.28457140922546387, 0.37117263674736023),
    vec2<f32>(-0.522223174571991, -0.09237373620271683),
    vec2<f32>(0.4946953356266022, -0.31468483805656433),
    vec2<f32>(-0.16546531021595, 0.6155251860618591),
    vec2<f32>(-0.31556200981140137, -0.6075941324234009),
    vec2<f32>(0.6846423149108887, 0.25002971291542053),
    vec2<f32>(-0.7122558951377869, 0.29400935769081116),
    vec2<f32>(0.343354195356369, -0.7337287664413452),
    vec2<f32>(0.253730446100235, 0.8089319467544556),
    vec2<f32>(-0.7647467851638794, -0.4431843161582947),
    vec2<f32>(0.8971335887908936, -0.19723407924175262),
    vec2<f32>(-0.5475055575370789, 0.7787731885910034),
    vec2<f32>(-0.1264883130788803, -0.9760894775390625)
);

// Per-pixel interleaved-gradient rotation seed for the disk.
fn ign(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
}

fn pow2(x: f32) -> f32 { return x * x; }
fn pow3(x: f32) -> f32 { return x * x * x; }
fn pow4(x: f32) -> f32 { let x2 = x * x; return x2 * x2; }
fn pow12(x: f32) -> f32 { let x4 = pow4(x); return x4 * x4 * x4; }
fn pow24(x: f32) -> f32 { let x12 = pow12(x); return x12 * x12; }

// Prefix mask over the first `count` of 64 dynamic lights (u64 as lo/hi).
fn light_mask_prefix(count: u32) -> vec2<u32> {
    if (count >= 64u) {
        return vec2<u32>(0xFFFFFFFFu, 0xFFFFFFFFu);
    }
    if (count == 32u) {
        return vec2<u32>(0xFFFFFFFFu, 0u);
    }
    if (count > 32u) {
        return vec2<u32>(0xFFFFFFFFu, (1u << (count - 32u)) - 1u);
    }
    if (count == 0u) {
        return vec2<u32>(0u, 0u);
    }
    return vec2<u32>((1u << count) - 1u, 0u);
}

// Removes and returns the lowest set bit index of the u64 mask
// (lo = x, hi = y), or 64 when empty — one countTrailingZeros per light.
fn light_mask_take(mask: ptr<function, vec2<u32>>) -> u32 {
    if ((*mask).x != 0u) {
        let i = countTrailingZeros((*mask).x);
        (*mask).x = (*mask).x & ((*mask).x - 1u);
        return i;
    }
    if ((*mask).y != 0u) {
        let i = countTrailingZeros((*mask).y);
        (*mask).y = (*mask).y & ((*mask).y - 1u);
        return 32u + i;
    }
    return 64u;
}

// Day casts from the sun, night casts from the real moon at -sun.
fn shadow_caster_direction() -> vec3<f32> {
    let sun = normalize(shadow.sun_direction.xyz);
    return select(-sun, sun, sun.y >= 0.0);
}

fn sample_cascade(position: vec3<f32>, normal: vec3<f32>, cascade: u32,
                  sky_open: f32) -> f32 {
    // Caster-backface early-out: a face strictly turned away from the
    // active caster — the sun by day, the moon at -sun by night — is
    // self-shadowed, so no tap is needed.
    let caster = shadow_caster_direction();
    if (dot(normal, caster) <= 0.0) {
        return 0.0;
    }
    let quality = u32(shadow.render_params.x);
    // A solar eclipse softens penumbrae by widening the filter footprint.
    let texel = (1.0 + shadow.celestial_params.w * 1.5)
        / max(shadow.shadow_params.x, 1.0);
    let incidence = abs(dot(normal, caster));
    let receiver = position + normal * (0.012 + 0.06 * (1.0 - incidence));
    let clip = shadow.light_view_proj[cascade] * vec4<f32>(receiver, 1.0);
    let uv = clip.xy * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5, 0.5);
    if (any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0))
        || clip.z <= 0.0 || clip.z >= 1.0) {
        // Past the last cascade: only a column that actually sees the sky is
        // treated as sunlit, so rock never leaks a lit rim.
        return sky_open;
    }
    let taps = min(u32(shadow.shadow_params.z), 16u);
    if (taps == 0u) {
        return 1.0;
    }
    // Interleaved-gradient per-pixel rotation, applied as one mat2x2:
    // a single sin/cos pair per pixel replaces per-tap trigonometry.
    let rotation = ign(position.xz) * 6.2831853;
    let c = cos(rotation);
    let s = sin(rotation);
    let disk_rot = mat2x2<f32>(c, s, -s, c);
    // sqrt((i + 0.5) / taps) == VOGEL_16[i].xy * 4 / sqrt(taps).
    let disk_scale = 4.0 * inverseSqrt(f32(taps));
    var visibility = 0.0;
    for (var i = 0u; i < taps; i = i + 1u) {
        var offset: vec2<f32>;
        if (quality <= 1u) {
            offset = vec2<f32>(f32(i % 2u), f32(i / 2u)) * 2.0 - vec2<f32>(1.0);
        } else if (quality == 2u) {
            offset = disk_rot * poisson(i);
        } else {
            offset = disk_rot * VOGEL_16[i] * disk_scale * 1.8;
        }
        visibility += textureSampleCompareLevel(shadow_depth, depth_comparison,
                                                uv + offset * texel, i32(cascade),
                                                clip.z - 0.0004);
    }
    visibility = visibility / f32(taps);
    if (quality >= 3u) {
        // Extra sub-texel depth check hints at short contact occlusion.
        let contact = textureSampleCompareLevel(shadow_depth, depth_comparison,
                                                uv + normal.xz * texel * 0.35,
                                                i32(cascade), clip.z - 0.00015);
        visibility = mix(visibility, min(visibility, contact), 0.18);
    }
    return visibility;
}
fn aces(color: vec3<f32>) -> vec3<f32> {
    let a = color * (2.51 * color + vec3<f32>(0.03));
    let b = color * (2.43 * color + vec3<f32>(0.59)) + vec3<f32>(0.14);
    return clamp(a / b, vec3<f32>(0.0), vec3<f32>(1.0));
}
fn yugen_valley_mist(world_y: f32, camera_y: f32, view_distance: f32,
                     base_fog_density: f32, day_phase: f32) -> f32 {
    let valley = 1.0 - smoothstep(63.0, 96.0, world_y);
    let camera_proximity = 1.0 - smoothstep(0.0, 128.0, abs(camera_y - world_y));
    let twilight = 1.0 - smoothstep(0.0, 0.28, abs(sin(day_phase * 6.2831853)));
    let density = max(base_fog_density, 0.0)
        * (0.32 + valley * (0.78 + 0.22 * camera_proximity) * (0.80 + 0.50 * twilight));
    return clamp(1.0 - exp(-max(view_distance, 0.0) * density), 0.0, 0.92);
}
fn komorebi_dapple(world_xz: vec2<f32>, day_phase: f32, sun_elevation: f32) -> f32 {
    let drift = sin(day_phase * 6.2831853) * 0.35;
    let x = world_xz.x;
    let z = world_xz.y;
    let broad = sin(x * 0.31 + z * 0.21 + drift)
        * sin(z * 0.27 - x * 0.17 - drift * 0.7);
    let fine = sin(x * 0.62 - z * 0.42 + drift * 1.7)
        * sin(z * 0.54 + x * 0.34 - drift * 1.3);
    let daylight = smoothstep(0.08, 0.20, sun_elevation);
    return 1.0 + daylight * (-0.03 + 0.11 * (0.72 * broad + 0.28 * fine));
}
fn rain_ripple(world_xz: vec2<f32>, time: f32, wetness: f32) -> f32 {
    let p = world_xz * 0.72 + vec2<f32>(time * 0.031, -time * 0.021);
    let cell = floor(p);
    let seed = fract(sin(dot(cell, vec2<f32>(17.13, 91.77))) * 31313.7);
    let center = vec2<f32>(fract(seed * 17.0), fract(seed * 71.0));
    let local = fract(p) - center;
    let age = fract(time * 0.05 + seed);
    let radius = age * 0.58;
    let ring = 1.0 - smoothstep(0.025, 0.07, abs(length(local) - radius));
    return wetness * ring * (1.0 - age);
}
// A1: non-linear sky-light falloff n^1.8 as a single exp2/log2 pair
// — the dark-vision curve that lets cave depth swallow skylight fast.
fn sky_light_factor(sky_light: f32) -> f32 {
    let n = clamp(sky_light / 15.0, 0.0, 1.0);
    return exp2(1.8 * log2(max(n, 0.00001)));
}
// Vanilla LightTexture `l / (4 - 3l)`: the direct-sun gate matches the light
// map texel a roofed cell samples, so `sky_light == 1` leaks 1.8% instead of
// the retired `smoothstep(0, 2, sky_light)` half-sun.
fn sky_light_curve(sky_light: f32) -> f32 {
    let l = clamp(sky_light / 15.0, 0.0, 1.0);
    return l / (4.0 - 3.0 * l);
}
// Shares the sky ramp: only a genuinely open column reads as sunlit outside
// the cascade range, everything roofed fades toward shadow instead of 1.0.
fn sky_openness(sky_light: f32) -> f32 {
    return smoothstep(12.0, 15.0, sky_light);
}
// Sun/moon handover weight: zero exactly at the caster flip, full once the
// caster is 0.12 above the horizon — a ramp, never a dead band plus a snap.
fn caster_shadow_weight(sun_elevation: f32) -> f32 {
    return smoothstep(0.0, 0.12, abs(sun_elevation));
}
// A1: warm blackbody-style temperature for baked block light —
// incandescent gold beside a torch, deep amber-orange farther out.
fn color_temp(block_light: f32) -> vec3<f32> {
    let n = clamp(block_light / 15.0, 0.0, 1.0);
    return vec3<f32>(1.0, 0.32 + 0.55 * n, 0.08 + 0.42 * pow2(n));
}
// A1: cave-entrance indirect bounce tint — warm daylight scatter by day,
// akane-iro depth at dusk, quiet silver-blue under moonlight.
fn cave_bounce_color() -> vec3<f32> {
    let day = smoothstep(-0.12, 0.12, shadow.sun_direction.y);
    let twilight = 1.0 - smoothstep(0.0, 0.28, abs(shadow.sun_direction.y));
    var day_bounce = mix(vec3<f32>(0.26, 0.18, 0.11),
                         vec3<f32>(0.16, 0.20, 0.30), 0.55);
    day_bounce = mix(day_bounce, vec3<f32>(0.30, 0.13, 0.06), twilight * 0.6);
    let moon_bounce = vec3<f32>(0.035, 0.05, 0.10) * (0.3 + shadow.moon_color.w);
    return mix(moon_bounce, day_bounce, day);
}
// Optical air-mass transmittance, mirrored by the Rust
// `atmospheric_sun_transmittance`: Rayleigh extinction slides the sun
// from crisp warm-white at noon to honey-amber at low elevation, the
// dawn/dusk asymmetry separates moist rose-apricot mornings from
// aerosol-rich amber-copper evenings, and below the horizon a smooth
// crossfade hands off to silvery-blue Purkinje moonlight.
fn atmosphere_sun_transmittance(sun_dir: vec3<f32>) -> vec3<f32> {
    let sun = normalize(sun_dir);
    let elevation = max(sun.y, 0.0);
    let air_mass = 1.0 / (elevation + 0.085);
    let horizon = 1.0 - smoothstep(0.0, 0.42, elevation);
    let dawn_factor = smoothstep(-0.25, 0.25, sun.x);
    let tint = mix(vec3<f32>(1.02, 0.88, 0.64),
                   vec3<f32>(1.01, 0.94, 0.86), dawn_factor);
    let daylight = exp(vec3<f32>(-air_mass * 0.13)
                       * vec3<f32>(0.16, 0.38, 0.88))
                   * mix(vec3<f32>(1.0), tint, horizon);
    let night = 1.0 - smoothstep(-0.18, 0.08, sun.y);
    let moon_mass = 1.0 / (max(-sun.y, 0.0) + 0.085);
    let moonlight = exp(vec3<f32>(-moon_mass * 0.13)
                        * vec3<f32>(0.16, 0.38, 0.88))
                    * vec3<f32>(0.62, 0.80, 1.12);
    return mix(daylight, moonlight, night);
}
@fragment
fn fs_main(input: TerrainOutput) -> @location(0) vec4<f32> {
    let normal = normalize(input.normal);
    let to_sun = normalize(shadow.sun_direction.xyz);
    let air_tint = atmosphere_sun_transmittance(to_sun);
    let sun_power = max(dot(normal, to_sun), 0.0);
    let moon_power = max(dot(normal, -to_sun), 0.0);
    // A1: vertex sky/block light drive the physical cave light model. Read
    // before the cascade so the map's out-of-range fallback can consult it.
    let sky_light = clamp(input.sky_block_light.x, 0.0, 15.0);
    let block_light = clamp(input.sky_block_light.y, 0.0, 15.0);
    let sky_factor = sky_light_factor(sky_light);
    // Strict underground gate: sealed caves receive exactly zero direct
    // sun/moon, and a roofed cell leaks only what the Vanilla light map
    // would leak, even where the shadow map reports visibility = 1.
    let direct_gate = sky_light_curve(sky_light);
    let sky_open = sky_openness(sky_light);
    var visibility = 1.0;
    let view_offset = input.world_position - shadow.camera_position.xyz;
    let view_distance = length(view_offset);
    let view_depth = dot(view_offset, shadow.camera_forward.xyz);
    let cascade_count = u32(shadow.shadow_params.y);
    // The shadow map weight tracks the caster's own elevation: zero exactly
    // at the sun/moon flip, full 0.12 above the horizon. Skip all PCF work
    // when it is zero.
    let shadow_strength = caster_shadow_weight(shadow.sun_direction.y);
    if (cascade_count > 0u && shadow_strength > 0.0) {
        var layer = 0u;
        if (cascade_count > 1u && view_depth > shadow.cascade_splits.x) {
            layer = 1u;
        }
        if (cascade_count > 2u && view_depth > shadow.cascade_splits.y) {
            layer = 2u;
        }
        visibility = sample_cascade(input.world_position, normal, layer, sky_open);
        // Ramp the map in with the caster so the handover never pops.
        visibility = mix(1.0, visibility, shadow_strength);
    }
    let sky_ambient = mix(vec3<f32>(0.11, 0.14, 0.23),
                          vec3<f32>(0.31, 0.37, 0.50), max(normal.y, 0.0));
    let bounce = mix(vec3<f32>(0.19, 0.12, 0.09), vec3<f32>(0.0),
                      max(normal.y, 0.0));
    // Noki: let deep eaves absorb cool sky while retaining warm indirect light.
    let shadow_sky_scale = mix(0.42, 1.0, visibility);
    let warm_bounce_scale = mix(1.15, 1.0, visibility);
    // An eclipse dims hemisphere ambient too, not just the disc light.
    let ambient_dim = 1.0 - shadow.celestial_params.w * 0.55;
    // Lunar shadow strength lets moonlight share the shadow map softly.
    let lunar_visibility = mix(1.0, visibility, shadow.celestial_params.z);
    // The sky_light gradient carries the outside sky into enclosed spaces
    // as entrance bounce before dissolving into deep cave darkness.
    let enclosure = 1.0 - smoothstep(12.0, 15.0, sky_light);
    let entrance_bounce = cave_bounce_color() * sky_factor * enclosure
                          * (0.6 + 0.4 * max(normal.y, 0.0));
    let ambient = max(((sky_ambient * shadow_sky_scale
                        + bounce * warm_bounce_scale) * sky_factor
                       + entrance_bounce) * ambient_dim,
                      vec3<f32>(0.008, 0.009, 0.014));
    let quality = shadow.render_params.x;
    // Live Settings -> Video lighting toggles ride the documented
    // camera_forward.w feature lane as enable bits, so 0 selects no invented
    // term and the receiver stays on vanilla's lightmap multiply.
    let feature_bits = u32(max(shadow.camera_forward.w, 0.0) + 0.5);
    let use_comfort = (feature_bits & 1u) != 0u;
    let use_bounce = (feature_bits & 2u) != 0u;
    var cloud_shadow = 1.0;
    if (quality >= 2.0) {
        // Precipitation comes from this pass's own `sun_direction.w` lane and
        // the deck coverage from the live weather ramp — the shared helper
        // takes both as parameters so the composite terrain receiver can use
        // the identical curve with its own `env` lanes.
        cloud_shadow = cloud_shadow_visibility(
            input.world_position.xz,
            shadow.render_params.y,
            sky_light,
            shadow.sun_direction.w,
            1.0,
        );
    }
    // Komorebi is real leaf cutout + wind caster geometry whenever the
    // shadow map is live; the analytic dapple survives only as the
    // map-free fallback so walls never show fake wave artifacts.
    var komorebi = 1.0;
    if (cascade_count == 0u) {
        komorebi = komorebi_dapple(input.world_position.xz, shadow.render_params.y,
                                   shadow.sun_direction.y);
    }
    // Baked block light burns warm through the deepest dark.
    let block_glow = color_temp(block_light) * pow2(block_light / 15.0) * 0.85;
    let sun_warmth = 1.0 - smoothstep(0.06, 0.46, max(shadow.sun_direction.y, 0.0));
    let sun_temperature = mix(vec3<f32>(1.0, 0.99, 0.96),
                              vec3<f32>(1.0, 0.64, 0.38), sun_warmth);
    // Air-mass transmittance tints sun and moonlight alike: warm-white
    // at noon, honey-amber at low sun, silvery-blue past the horizon.
    let light = ambient + shadow.sun_color.xyz * sun_temperature * air_tint
                          * sun_power * visibility * komorebi * cloud_shadow
                          * direct_gate
                + shadow.moon_color.xyz * air_tint * moon_power
                  * shadow.moon_color.w * lunar_visibility * direct_gate
                + block_glow;
    let view_dir = -view_offset / max(view_distance, 0.0001);
    // The unused sun-direction w lane carries live precipitation. Both sky
    // exposure and upward normal gate it, so roofs and cave ceilings stay dry.
    // render_params.z is fog density (let wetness = clamp(shadow.render_params.z * 24.0, 0.0, 1.0));
    // precipitation instead comes from sun_direction.w below.
    var wetness = 0.0;
    if (quality >= 2.0) {
        wetness = clamp(shadow.sun_direction.w, 0.0, 1.0)
            * smoothstep(0.7, 1.0, normal.y)
            * smoothstep(12.75, 15.0, sky_light);
    }
    let wet_luma = dot(input.albedo, vec3<f32>(0.2126, 0.7152, 0.0722));
    let rich_albedo = clamp(input.albedo
        * (vec3<f32>(1.0) + (input.albedo - vec3<f32>(wet_luma)) * (0.08 * wetness))
        * (1.0 - 0.18 * wetness), vec3<f32>(0.0), vec3<f32>(1.0));
    var rain_rings = 0.0;
    if (quality >= 2.0) {
        rain_rings = rain_ripple(input.world_position.xz,
                                 shadow.render_params.y * 24000.0, wetness);
    }
    let grazing_sheen = pow4(1.0 - clamp(dot(normal, view_dir), 0.0, 1.0))
        * (0.12 + 0.035 * rain_rings) * wetness * max(normal.y, 0.0);
    // Quiet the darkest saturated materials before warm lamplight returns.
    var lit_color = rich_albedo * light;
    let luma = dot(lit_color, vec3<f32>(0.299, 0.587, 0.114));
    let shibumi = (1.0 - visibility) * 0.22;
    lit_color = mix(lit_color, vec3<f32>(luma) * vec3<f32>(0.96, 0.95, 1.02), shibumi);
    lit_color += vec3<f32>(0.10, 0.14, 0.17) * (grazing_sheen + rain_rings * 0.018);
    var lantern_light = vec3<f32>(0.0);
    var lacquer_sheen = vec3<f32>(0.0);
    let inei_boost = mix(1.38, 1.0,
                         visibility * clamp(shadow.sun_direction.y * 1.5, 0.0, 1.0));
    var limit = 8u;
    if (shadow.render_params.x >= 2.0) { limit = 32u; }
    if (shadow.render_params.x >= 3.0) { limit = 64u; }
    // The loop walks a u64 capability mask (lo = x, hi = y) over the first
    // `light_limit` admitted lights; an optional region mask packed into
    // light_count.yz by `compute_region_light_mask` narrows the walk to the
    // lights intersecting the meshed region. The fixed 64-slot binding
    // layout is unchanged.
    let light_limit = min(dynamic_lights.light_count.x, limit);
    var light_mask = light_mask_prefix(light_limit);
    let region_mask = dynamic_lights.light_count.yz;
    if (region_mask.x != 0u || region_mask.y != 0u) {
        light_mask = light_mask & region_mask;
    }
    loop {
        let i = light_mask_take(&light_mask);
        if (i >= 64u) {
            break;
        }
        let point = dynamic_lights.lights[i];
        let displacement = point.position_radius.xyz - input.world_position;
        let radius = max(point.position_radius.w, 0.01);
        let distance_sq = max(dot(displacement, displacement), 0.0001);
        let distance = sqrt(distance_sq);
        let falloff = pow2(max(1.0 - distance / radius, 0.0));
        let L_dir = displacement / distance;
        let wrap = 0.28;
        let wrapped_diffuse = clamp((dot(normal, L_dir) + wrap) / (1.0 + wrap), 0.0, 1.0);
        let radiance = point.color_intensity.xyz * point.color_intensity.w
                       * falloff * inei_boost;
        lantern_light += radiance * wrapped_diffuse;
        if (use_bounce) {
            // Indirect multi-bounce lobe: light scattered off neighbouring
            // surfaces still reaches faces turned away from the emitter, so a
            // room lit by a held torch never drops to pitch black. The lobe
            // extends slightly past the direct radius and peaks on back-facing
            // surfaces while staying far below the direct term on lit faces.
            let bounce_falloff = pow2(max(1.0 - distance / (radius * 1.15), 0.0));
            let indirect_bounce = 0.14 * (0.55 + 0.45 * (1.0 - max(dot(normal, L_dir), 0.0)))
                                  * bounce_falloff;
            lantern_light += point.color_intensity.xyz * point.color_intensity.w
                             * indirect_bounce * inei_boost;
        }
        // A small muted lacquer/aged-wood glint around nearby warm light.
        let half_vector = L_dir + view_dir;
        let half_vec = half_vector / max(length(half_vector), 0.0001);
        lacquer_sheen += radiance * vec3<f32>(1.0, 0.78, 0.52)
                         * pow12(max(dot(normal, half_vec), 0.0)) * 0.08;
    }
    // Cozy lantern stacking: a packed room of torches pools into a warm,
    // readable golden glow instead of a blinding whiteout.
    let cozy_lantern = lantern_light / (vec3<f32>(1.0) + lantern_light * 0.42);
    lantern_light = cozy_lantern;
    lit_color += rich_albedo * lantern_light + lacquer_sheen
                 + sky_ambient * grazing_sheen;
    let atmosphere = yugen_valley_mist(input.world_position.y, shadow.camera_position.y,
                                       view_distance, shadow.render_params.z,
                                       shadow.render_params.y);
    let daylight = smoothstep(-0.12, 0.12, shadow.sun_direction.y);
    let twilight = 1.0 - smoothstep(0.0, 0.28, abs(shadow.sun_direction.y));
    let gaze = view_offset / max(view_distance, 0.0001);
    let horizon_mist = pow3(1.0 - abs(gaze.y));
    let toward_sun = pow4(max(dot(gaze, to_sun), 0.0));
    let indigo_fog = mix(vec3<f32>(0.075, 0.095, 0.17),
                         vec3<f32>(0.50, 0.59, 0.68), daylight);
    let mist = twilight * horizon_mist;
    let fog = mix(indigo_fog, vec3<f32>(0.28, 0.22, 0.25), mist * 0.25)
              + vec3<f32>(0.18, 0.075, 0.04) * mist * toward_sun;
    var color = mix(lit_color, fog, atmosphere);
    if (shadow.render_params.x >= 2.0) {
        // Screen-direction sun-shaft hint, without a volumetric buffer.
        let toward = view_offset / max(view_distance, 0.0001);
        let beam = pow24(max(dot(toward, to_sun), 0.0));
        let opening = 1.0 - cloud_coverage(input.world_position.xz, shadow.render_params.y);
        let shafts = beam * atmosphere * opening * direct_gate * 0.055;
        color += shadow.sun_color.xyz * sun_temperature * air_tint * shafts;
    }
    if (shadow.render_params.x >= 3.0) {
        if (use_comfort) {
            // High keeps its ACES grade but eases it toward the comfort
            // roll-off so long sessions stay gentle on the eyes.
            color = mix(comfort_soft_shoulder(color), aces(color), 0.55);
        } else {
            // Comfort off at High: the raw ACES grade passes through.
            color = aces(color);
        }
    } else if (use_comfort) {
        color = comfort_soft_shoulder(color);
    }
    // Comfort off below High: linear color passes through untouched.
    //
    // No encode here: the pipeline is only ever built against
    // `GpuRenderer::target_format` (`renderer.rs`), an `_SRGB` attachment that
    // performs the transfer on store. Vanilla 1.21.1 never encodes either, and
    // a second `pow(1/2.2)` would show a linear 0.2 as 185 instead of 124.
    return vec4<f32>(max(color, vec3<f32>(0.0)), 1.0);
}
"#,
);

/// Screen-filling atmospheric dome with Rayleigh/Mie phase approximations,
/// warm twilight, sun and moon discs, crisp pixel stars, opt-in eclipse
/// dimming/corona and an inexpensive Low gradient.
pub const MEGU_SKY_ATMOSPHERE_WGSL: &str = crate::wgsl_with_srgb_decode!(
    r#"
alias SkyColor = vec3<f32>;
alias SkyWeight = f32;
struct ShadowUniforms {
    light_view_proj: array<mat4x4<f32>, 3>,
    camera_view_proj: mat4x4<f32>,
    cascade_splits: vec4<f32>,
    sun_direction: vec4<f32>,
    sun_color: vec4<f32>,
    moon_color: vec4<f32>,
    camera_position: vec4<f32>,
    camera_forward: vec4<f32>,
    camera_right: vec4<f32>,
    camera_up: vec4<f32>,
    shadow_params: vec4<f32>,
    render_params: vec4<f32>,
    celestial_params: vec4<f32>,
};
@group(0) @binding(0) var<uniform> shadow: ShadowUniforms;

// `LevelRenderer.renderSky`'s dimension branch, the vanilla
// `ClientLevel.getSkyColor` the sky disc is tinted with, and the
// `FogRenderer` output the `position` shader fades that disc toward.
// `color.rgb` and `fog.rgb` are sRGB; `color.a` is the sky kind: 0 Overworld
// dome, 1 no dome (Nether, or a medium/mob effect that blocks the sky), 2 End
// cube only. `fog.a` is vanilla's `FogColor.a` and `fog_range.xy` the
// `FogMode.FOG_SKY` `(start, end)` in blocks.
struct SkyFrame {
    color: vec4<f32>,
    fog: vec4<f32>,
    fog_range: vec4<f32>,
};
@group(0) @binding(1) var<uniform> sky_frame: SkyFrame;

// Vanilla `LevelRenderer.buildSkyDisc`: the Overworld sky is one TRIANGLE_FAN
// `POSITION` vertex buffer whose centre sits `SKY_DISC_HEIGHT` blocks above the
// camera and whose rim, `SKY_DISC_RADIUS` blocks out, stays on that same plane
// (the fan is `Math.signum(f) * 512` across `x`, `512` across `z`, `f` = 16).
// Its vertices carry no tint or alpha, so the zenith-to-horizon ramp is not
// baked anywhere: it is the `position` shader's `linear_fog` term over that
// fan, which is why the numbers below reproduce geometry and a fog distance
// rather than a colour profile.
const SKY_DISC_HEIGHT: f32 = 16.0;
const SKY_DISC_RADIUS: f32 = 512.0;

// `fog.glsl::fog_distance` for `FogShape.CYLINDER`, the shape
// `FogRenderer.setupFog` binds: `max(length(pos.xz), abs(pos.y))`. `pos` is the
// disc point a unit view direction meets at `t = SKY_DISC_HEIGHT / view.y`, so
// its radius is `sqrt(t * t - SKY_DISC_HEIGHT * SKY_DISC_HEIGHT)` and the
// fan's own vertex distance is `max(radius, SKY_DISC_HEIGHT)` — flat at
// `SKY_DISC_HEIGHT` for the whole upper 45 degrees, then opening out to the
// rim.
fn sky_disc_fog_distance(disc_distance: f32) -> f32 {
    let radius_xz = sqrt(max(disc_distance * disc_distance
                             - SKY_DISC_HEIGHT * SKY_DISC_HEIGHT, 0.0));
    return max(radius_xz, SKY_DISC_HEIGHT);
}

// `fog.glsl::linear_fog`'s fog value: the weight the disc blends toward
// `FogColor` with. `start < end` holds after the two early-outs, so
// `smoothstep` never sees a degenerate range.
fn sky_fog_value(distance: f32, start: f32, end: f32) -> f32 {
    if (distance <= start) {
        return 0.0;
    }
    if (distance >= end) {
        return 1.0;
    }
    return smoothstep(start, end, distance);
}

fn pow3(x: f32) -> f32 { return x * x * x; }
fn pow4(x: f32) -> f32 { let x2 = x * x; return x2 * x2; }

// Optical air-mass transmittance, mirrored by the Rust
// `atmospheric_sun_transmittance`: Rayleigh extinction slides the sun
// from crisp warm-white at noon to honey-amber at low elevation, the
// dawn/dusk asymmetry separates moist rose-apricot mornings from
// aerosol-rich amber-copper evenings, and below the horizon a smooth
// crossfade hands off to silvery-blue Purkinje moonlight.
fn atmosphere_sun_transmittance(sun_dir: vec3<f32>) -> vec3<f32> {
    let sun = normalize(sun_dir);
    let elevation = max(sun.y, 0.0);
    let air_mass = 1.0 / (elevation + 0.085);
    let horizon = 1.0 - smoothstep(0.0, 0.42, elevation);
    let dawn_factor = smoothstep(-0.25, 0.25, sun.x);
    let tint = mix(vec3<f32>(1.02, 0.88, 0.64),
                   vec3<f32>(1.01, 0.94, 0.86), dawn_factor);
    let daylight = exp(vec3<f32>(-air_mass * 0.13)
                       * vec3<f32>(0.16, 0.38, 0.88))
                   * mix(vec3<f32>(1.0), tint, horizon);
    let night = 1.0 - smoothstep(-0.18, 0.08, sun.y);
    let moon_mass = 1.0 / (max(-sun.y, 0.0) + 0.085);
    let moonlight = exp(vec3<f32>(-moon_mass * 0.13)
                        * vec3<f32>(0.16, 0.38, 0.88))
                    * vec3<f32>(0.62, 0.80, 1.12);
    return mix(daylight, moonlight, night);
}

struct SkyOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};
@vertex
fn vs_main(@builtin(vertex_index) vertex_index: u32) -> SkyOutput {
    let points = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0)
    );
    var out: SkyOutput;
    out.ndc = points[vertex_index];
    out.position = vec4<f32>(out.ndc, 1.0, 1.0);
    return out;
}
@fragment
fn fs_main(input: SkyOutput) -> @location(0) vec4<f32> {
    // `renderSky` returns before the sky disc for a `SkyType.NONE` dimension
    // (the Nether), for the End (whose cube `world_env_pass` draws instead)
    // and for a medium or mob effect that blocks the sky. Discarding leaves
    // the `setupColor` clear colour showing through — exactly what vanilla
    // shows when it draws no disc.
    if (sky_frame.color.a >= 0.5) {
        discard;
    }
    let view = normalize(shadow.camera_forward.xyz
                         + shadow.camera_right.xyz * input.ndc.x * shadow.camera_right.w
                         + shadow.camera_up.xyz * input.ndc.y * shadow.camera_up.w);
    let sun = normalize(shadow.sun_direction.xyz);
    let mu = clamp(dot(view, sun), -1.0, 1.0);
    let horizon = pow3(1.0 - abs(view.y));
    let day = smoothstep(-0.12, 0.12, sun.y);
    let air_tint = atmosphere_sun_transmittance(sun);
    let dawn_factor = smoothstep(-0.25, 0.25, sun.x);
    // Tasogare: ai-iro above, restrained akane by the horizon.
    let twilight = 1.0 - smoothstep(0.0, 0.28, abs(sun.y));
    // Vanilla `ClientLevel.getSkyColor`: the dome's base is the colour
    // `renderSky` tints its sky disc with, so the biome, the time of day and
    // the weather all reach the sky through one producer. The retired
    // palette baked the plains colours in as constants.
    //
    // Over that uniform tint vanilla draws the disc unblended and lets the
    // `position` shader's fog term do the shading: the rim sits 512 blocks
    // out on the `y = +16` plane, so a view direction meets it at
    // `t = 16 / view.y` and its fog distance grows from `16` at the zenith to
    // `512` at the rim, then leaves the fan entirely below the rim elevation.
    // Reproduce exactly that: `FOG_SKY`'s range over the frame's own fog
    // colour. Below the rim the fan covers nothing, so the horizon is the
    // fog colour outright — the clear colour vanilla leaves there.
    let sky_rim_y = SKY_DISC_HEIGHT
                    * inverseSqrt(SKY_DISC_HEIGHT * SKY_DISC_HEIGHT
                                  + SKY_DISC_RADIUS * SKY_DISC_RADIUS);
    var sky_fog = 1.0;
    if (view.y >= sky_rim_y) {
        sky_fog = sky_frame.fog.a
                  * sky_fog_value(sky_disc_fog_distance(SKY_DISC_HEIGHT / view.y),
                                  sky_frame.fog_range.x,
                                  sky_frame.fog_range.y);
    }
    var color = SkyColor(mix(srgb_to_linear_rgb(sky_frame.color.rgb),
                             srgb_to_linear_rgb(sky_frame.fog.rgb),
                             sky_fog));
    let toward_sun = pow4(max(mu, 0.0));
    // Non-vanilla "rich sky" tier (`render_params.x >= 1`): the atmospheric
    // veils layer on top of the vanilla base instead of replacing it, so tier
    // 0 draws exactly what vanilla draws and a higher tier keeps the artistic
    // dome.
    if (shadow.render_params.x >= 1.0) {
        color = mix(color, SkyColor(vec3<f32>(0.025, 0.040, 0.13)),
                    SkyWeight(twilight * 0.85));
        color = mix(color, SkyColor(vec3<f32>(0.19, 0.18, 0.27)),
                    SkyWeight(twilight * 0.72 * horizon));
    }
    if (shadow.render_params.x >= 2.0) {
        let rayleigh = (1.0 + mu * mu) * 0.75;
        let mie_g = 0.72;
        let denom = max(1.0 + mie_g * mie_g - 2.0 * mie_g * mu, 0.01);
        let mie = (1.0 - mie_g * mie_g) / (denom * sqrt(denom));
        // Air-mass extinction tints the in-scatter so the dome warms
        // toward honey-amber near the horizon instead of a flat blue;
        // dusk aerosols thicken the forward Mie lobe while cool, moist
        // dawn air keeps it thinner.
        let scatter = day * max(twilight, pow4(toward_sun));
        color += SkyColor(vec3<f32>(0.025, 0.072, 0.15) * air_tint)
                 * SkyWeight(rayleigh * scatter * (1.0 - twilight * 0.65));
        color += SkyColor(vec3<f32>(0.10, 0.075, 0.045) * air_tint)
                 * SkyWeight(mie * scatter * 0.1 * (1.0 + (1.0 - dawn_factor) * twilight * 0.5));
    }
    if (shadow.render_params.x >= 1.0) {
        // Asa-moya lends the twilight horizon a moist, low-contrast veil.
        color = mix(color, SkyColor(0.24, 0.21, 0.23), SkyWeight(twilight * horizon * 0.16));
        // Dawn rises as a soft rose-apricot veil; dusk deepens into a
        // richer amber-copper glow from the day's convective aerosols.
        let dusk_glow = vec3<f32>(1.10, 0.92, 0.72);
        let dawn_glow = vec3<f32>(0.94, 1.10, 1.14);
        color += SkyColor(vec3<f32>(0.42, 0.17, 0.10) * mix(dusk_glow, dawn_glow, dawn_factor))
                 * SkyWeight(twilight * horizon * toward_sun);
    }
    // Vanilla's Overworld sky is a gradient, full stop. `renderSky` tints one
    // sky disc with `ClientLevel.getSkyColor` and lets the `position` shader's
    // `FOG_SKY` term blend it toward `FogColor`; the 1500-star buffer and the
    // two textured celestial quads are separate draws, and this pass owns
    // neither them nor their content. Painting procedural copies here produced
    // a second star field and a second, differently sized sun and moon in the
    // same frame (audit P0-1) — the dome's invented bodies are gone rather than
    // merely re-gated, because the opt-in celestial looks already live in
    // `STELLAR_SKY_WGSL` and the eclipse lanes behind `VisualStylePreset`
    // profiles. `world_env_pass` draws the vanilla sun, moon and star buffer.
    return vec4<f32>(max(vec3<f32>(color), vec3<f32>(0.0)), 1.0);
}
"#
);

/// The four `celestial_params` lanes a Vanilla sky dome consumes: none.
///
/// [`MEGU_SKY_ATMOSPHERE_WGSL`] reads no celestial lane at all. Vanilla
/// `LevelRenderer.renderSky` draws the Overworld dome as a gradient and hands
/// the star buffer and both celestial quads to their own draws, which
/// `client-gpu`'s environment pass reproduces from `sun.png`, `moon_phases.png`
/// and the deterministic 1500-star field. A non-zero lane here is therefore
/// always an invented body on the vanilla path; the exotic ones (solar corona,
/// eclipse dimming) belong to the opt-in `VisualStylePreset` profiles that own
/// `STELLAR_SKY_WGSL`.
pub const VANILLA_DOME_CELESTIAL_PARAMS: [f32; 4] = [0.0; 4];

/// Animated wave normals, Schlick Fresnel sky reflection, sun glitter,
/// depth-based absorption and high-quality shallow-water caustic detail.
pub const MEGU_WATER_SURFACE_WGSL: &str = r#"
struct ShadowUniforms {
    light_view_proj: array<mat4x4<f32>, 3>,
    camera_view_proj: mat4x4<f32>,
    cascade_splits: vec4<f32>,
    sun_direction: vec4<f32>,
    sun_color: vec4<f32>,
    moon_color: vec4<f32>,
    camera_position: vec4<f32>,
    camera_forward: vec4<f32>,
    camera_right: vec4<f32>,
    camera_up: vec4<f32>,
    shadow_params: vec4<f32>,
    render_params: vec4<f32>,
    celestial_params: vec4<f32>,
};
@group(0) @binding(0) var<uniform> shadow: ShadowUniforms;

fn pow3(x: f32) -> f32 { return x * x * x; }
fn pow4(x: f32) -> f32 { let x2 = x * x; return x2 * x2; }
fn pow5(x: f32) -> f32 { return pow4(x) * x; }
fn pow72(x: f32) -> f32 {
    // x^72 = x^48 * x^24 through a pure doubling chain.
    let x3 = x * x * x;
    let x6 = x3 * x3;
    let x12 = x6 * x6;
    let x24 = x12 * x12;
    let x48 = x24 * x24;
    return x48 * x24;
}
fn pow180(x: f32) -> f32 {
    // x^180 = x^144 * x^36 through a pure doubling chain.
    let x2 = x * x;
    let x4 = x2 * x2;
    let x8 = x4 * x4;
    let x9 = x8 * x;
    let x18 = x9 * x9;
    let x36 = x18 * x18;
    let x72 = x36 * x36;
    let x144 = x72 * x72;
    return x144 * x36;
}

struct WaterInput {
    @location(0) world_position: vec3<f32>,
    @location(1) depth_hint: f32,
};
struct WaterOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) world_position: vec3<f32>,
    @location(1) depth_hint: f32,
};
@vertex
fn vs_main(input: WaterInput) -> WaterOutput {
    var out: WaterOutput;
    out.position = shadow.camera_view_proj * vec4<f32>(input.world_position, 1.0);
    out.world_position = input.world_position;
    out.depth_hint = input.depth_hint;
    return out;
}
fn wave_normal(position: vec2<f32>, phase: f32, quality: f32) -> vec3<f32> {
    let w0 = position.x * 0.42 + position.y * 0.23 + phase * 2.0;
    let w1 = position.x * -0.19 + position.y * 0.56 - phase;
    var slope = vec2<f32>(cos(w0) * 0.10, cos(w1) * 0.08);
    if (quality >= 3.0) {
        let w2 = position.x * 1.72 - position.y * 1.12 + phase * 3.0;
        let w3 = position.x * -2.30 + position.y * 1.91 - phase * 4.0;
        slope += vec2<f32>(cos(w2), sin(w3)) * 0.035;
    }
    return normalize(vec3<f32>(-slope.x, 1.0, -slope.y));
}
fn water_body_tint(day: f32, twilight: f32) -> vec3<f32> {
    // Matches the built-in underwater atmosphere's overworld teal at noon,
    // shifting smoothly toward a cool silver-blue body tint at night.
    let underwater_teal = vec3<f32>(0.10, 0.30, 0.42);
    let moon_blue = vec3<f32>(0.055, 0.105, 0.20);
    let dusk_teal = vec3<f32>(0.16, 0.24, 0.34);
    let time_tint = mix(mix(moon_blue, underwater_teal, day), dusk_teal, twilight * 0.55);
    // camera_right is unused by this water pass; the renderer places the
    // same biome depth tint/filter here that underwater fog applies.
    let biome_filter = mix(vec3<f32>(1.0), shadow.camera_right.xyz,
                           clamp(shadow.camera_right.w, 0.0, 1.0));
    return time_tint * biome_filter;
}
fn water_cloud_openness(world_xz: vec2<f32>, phase: f32) -> f32 {
    let p = world_xz * 0.018 + vec2<f32>(phase * 0.009, phase * 0.004);
    let a = sin(dot(p, vec2<f32>(1.31, 0.73))) * cos(dot(p, vec2<f32>(-0.49, 1.17)));
    let q = world_xz * 0.044 + vec2<f32>(-phase * 0.005, phase * 0.003);
    let b = sin(dot(q, vec2<f32>(2.47, -1.81))) * cos(dot(q, vec2<f32>(1.63, 2.09)));
    return 1.0 - smoothstep(-0.20, 0.62, 0.68 * a + 0.32 * b);
}
fn water_rain_ripple(world_xz: vec2<f32>, time: f32, wetness: f32) -> f32 {
    let p = world_xz * 0.72 + vec2<f32>(time * 0.031, -time * 0.021);
    let cell = floor(p);
    let seed = fract(sin(dot(cell, vec2<f32>(17.13, 91.77))) * 31313.7);
    let center = vec2<f32>(fract(seed * 17.0), fract(seed * 71.0));
    let local = fract(p) - center;
    let age = fract(time * 0.05 + seed);
    let radius = age * 0.58;
    let ring = 1.0 - smoothstep(0.025, 0.07, abs(length(local) - radius));
    return wetness * ring * (1.0 - age);
}
@fragment
fn fs_main(input: WaterOutput) -> @location(0) vec4<f32> {
    let quality = shadow.render_params.x;
    let day = smoothstep(-0.12, 0.12, shadow.sun_direction.y);
    let twilight = 1.0 - smoothstep(0.0, 0.28, abs(shadow.sun_direction.y));
    let depth = clamp(input.depth_hint, 0.0, 1.0);
    let phase = shadow.render_params.y * 6.2831853;
    let flow = vec2<f32>(0.78, 0.31);
    let flowed_position = input.world_position.xz + flow * phase * 1.7;
    let normal = wave_normal(flowed_position, phase, quality);
    var rain_rings = 0.0;
    if (quality >= 2.0) {
        let sky_exposure = smoothstep(0.85, 1.0, 1.0 - depth);
        rain_rings = water_rain_ripple(input.world_position.xz,
            shadow.render_params.y * 24000.0,
            clamp(shadow.sun_direction.w, 0.0, 1.0) * sky_exposure);
    }
    let to_camera = shadow.camera_position.xyz - input.world_position;
    let view = to_camera / max(length(to_camera), 0.0001);
    let reflected = reflect(-view, normal);
    // Snell refraction at the air->water boundary (n = 1.333): eta =
    // 1/1.333 = 0.7501875, normal-incidence Fresnel F0 = 0.0204. The
    // refracted ray's angle sets the water column it crosses, so looking
    // straight down reads as crystal-clear shallows while grazing views
    // cross a longer, stronger Beer-Lambert column.
    let refracted_view = refract(-view, normal, 0.7501875);
    let optical_depth = depth / max(abs(refracted_view.y), 0.30);
    let absorption = exp(-optical_depth * vec3<f32>(2.25, 1.18, 0.62));
    let body_tint = water_body_tint(day, twilight);
    let seabed = vec3<f32>(0.12, 0.36, 0.31)
        * (0.42 + 0.58 * max(shadow.sun_direction.y, 0.0));
    var color = seabed * absorption + body_tint * (vec3<f32>(1.0) - absorption);
    // Suigetsu: moonlight gathers into a rippling silver-blue path after sunset.
    var suigetsu = vec3<f32>(0.0);
    if (shadow.sun_direction.y < 0.0) {
        let moon_axis = -normalize(shadow.sun_direction.xyz);
        let lunar_path = pow72(max(dot(reflected, moon_axis), 0.0));
        let ripple = 0.70 + 0.30
            * sin(input.world_position.x * 0.83 + phase * 1.8)
            * sin(input.world_position.z * 0.91 - phase * 1.4);
        let rise = smoothstep(0.0, 0.16, -shadow.sun_direction.y);
        suigetsu = vec3<f32>(0.36, 0.45, 0.62) * lunar_path * ripple
            * rise * shadow.moon_color.w;
    }
    // Distance fog: match the terrain horizon fog when the water UBO carries
    // linear fog RGB in `camera_up` (`w >= 0.5`) and `(fog_start, fog_end,
    // cylindrical)` in `cascade_splits`, falling back to `render_params.z`
    // exponential fog density for standalone water packs.
    let fog_dist = select(
        length(to_camera),
        max(length(to_camera.xz), abs(to_camera.y)),
        shadow.cascade_splits.z >= 0.5,
    );
    var fog_factor = 0.0;
    var fog_color = mix(
        vec3<f32>(0.075, 0.095, 0.17),
        vec3<f32>(0.50, 0.59, 0.68),
        day,
    );
    if (shadow.camera_up.w >= 0.5 && shadow.cascade_splits.y > shadow.cascade_splits.x) {
        let raw_fog = clamp(
            smoothstep(shadow.cascade_splits.x, shadow.cascade_splits.y, fog_dist),
            0.0,
            1.0,
        );
        fog_factor = raw_fog * raw_fog * (3.0 - 2.0 * raw_fog);
        fog_color = shadow.camera_up.xyz;
    } else if (shadow.render_params.z > 0.0) {
        fog_factor = clamp(1.0 - exp(-fog_dist * shadow.render_params.z), 0.0, 0.92);
    }
    if (quality <= 1.0) {
        let low_color = mix(color + suigetsu, fog_color, fog_factor);
        return vec4<f32>(low_color, 0.88 * (1.0 - 0.35 * fog_factor));
    }
    // Schlick dielectric Fresnel retains low reflectance face-on and a
    // strong sky reflection at grazing angles (water F0 = 0.0204).
    let cos_theta = clamp(dot(normal, view), 0.0, 1.0);
    let fresnel = 0.0204 + 0.9796 * pow5(1.0 - cos_theta);
    color += vec3<f32>(0.10, 0.15, 0.18) * rain_rings * 0.045;
    let sun_warmth = (1.0 - smoothstep(0.06, 0.46, max(shadow.sun_direction.y, 0.0))) * day;
    let sun_temperature = mix(vec3<f32>(1.0, 0.99, 0.96),
                              vec3<f32>(1.0, 0.64, 0.38), sun_warmth);
    let cloud_open = water_cloud_openness(input.world_position.xz, phase);
    let day_sky = mix(vec3<f32>(0.18, 0.38, 0.62),
                      vec3<f32>(0.42, 0.56, 0.70), twilight);
    let night_sky = vec3<f32>(0.035, 0.065, 0.13) + shadow.moon_color.xyz * 0.22;
    let sky = mix(night_sky, day_sky * sun_temperature, day);
    let sky_reflection = mix(sky * 0.58, sky, clamp(reflected.y, 0.0, 1.0))
        * mix(0.72, 1.0, cloud_open) * (1.0 - shadow.celestial_params.w * 0.55);
    if (view.y < 0.0) {
        // Snell's window seen from underwater: inside the 48.6-degree
        // critical cone (cos ~ 0.661) bright sky transmits, while past
        // it total internal reflection shows only deep teal.
        let under_cos = clamp(dot(view, -normal), 0.0, 1.0);
        let snell_window = smoothstep(0.58, 0.72, under_cos);
        color = mix(body_tint * vec3<f32>(0.30, 0.45, 0.55),
                    sky_reflection * 1.25, snell_window);
        color += suigetsu / (vec3<f32>(1.0) + suigetsu * 0.85) * 0.5;
    } else {
        let half_vector = view + normalize(shadow.sun_direction.xyz);
        let halfway = half_vector / max(length(half_vector), 0.0001);
        let sparkle = pow180(max(dot(normal, halfway), 0.0));
        let moon_reflection = shadow.moon_color.xyz * pow72(max(dot(reflected,
            -normalize(shadow.sun_direction.xyz)), 0.0)) * (1.0 - day);
        if (quality >= 2.0) {
            // Seabed caustics drift along the Snell-refracted sun ray
            // and fade with optical depth and sun elevation.
            let refracted_sun = refract(-shadow.sun_direction.xyz, normal,
                                        0.7501875);
            let shift = refracted_sun.xz
                * (depth / max(abs(refracted_sun.y), 0.30));
            let caustic_pos = flowed_position + shift;
            let caustic_a = sin(dot(caustic_pos, vec2<f32>(1.7, 1.15)) + phase * 2.2)
                * sin(dot(caustic_pos, vec2<f32>(-1.1, 1.9)) - phase * 1.4);
            let caustic_b = sin(dot(caustic_pos * 1.83, vec2<f32>(1.2, -1.7)) - phase * 2.8)
                * sin(dot(caustic_pos * 1.83, vec2<f32>(1.9, 0.8)) + phase * 1.9);
            let web_a = pow3(max(caustic_a, 0.0));
            let web_b = pow3(max(caustic_b, 0.0));
            let caustic = (0.62 * web_a + 0.38 * web_b) * (1.0 - depth)
                * exp(-optical_depth * 0.8)
                * max(shadow.sun_direction.y, 0.0) * cloud_open;
            color += vec3<f32>(0.05, 0.15, 0.13) * caustic;
            // The water stream exposes sky-light depth rather than a scene-depth
            // texture. This narrow, soft band uses that existing shallow-depth
            // proxy for restrained edge foam without adding a binding.
            let shallow_edge = exp(-abs(depth - 0.12) * 28.0);
            let foam_breakup = smoothstep(0.05, 0.72,
                sin(dot(caustic_pos, vec2<f32>(3.1, 2.7)))
                * sin(dot(caustic_pos, vec2<f32>(-2.4, 3.6))));
            let foam = shallow_edge * foam_breakup * 0.12;
            color = mix(color, vec3<f32>(0.84, 0.91, 0.94), foam);
        }
        var spec = shadow.sun_color.xyz * sun_temperature * sparkle * day * 0.8
            + moon_reflection + suigetsu;
        // Anti-glare soft cap keeps sun and moon glints lively, never
        // a blinding flash.
        spec = spec / (vec3<f32>(1.0) + spec * 0.85);
        color = mix(color, sky_reflection, fresnel) + spec;
    }
    color = mix(color, fog_color, fog_factor);
    return vec4<f32>(pow(max(color, vec3<f32>(0.0)),
                         vec3<f32>(1.0 / 2.2)), 0.93 * (1.0 - 0.35 * fog_factor));
}
"#;

/// Pure WGSL optical helpers for the enhanced natural tier — the shader
/// twins of [`foliage_backlit_sss`], [`water_wave_normal`],
/// [`water_caustics_intensity`], [`wet_surface_specular`] and
/// [`hemisphere_sky_bounce`]. No bindings and no entry points: splice the
/// whole block into a fragment module that already carries `env`-style
/// uniforms, then gate every call site on the enhanced tier (`0` = vanilla
/// parity, bit-identical output).
///
/// A macro rather than only a string so a downstream WGSL module composes it
/// into its own `concat!` at compile time — one literal, so there is no second
/// hand-maintained copy of this math to drift.
#[macro_export]
macro_rules! megu_enhanced_optics_wgsl {
    () => {
        r#"
// Enhanced natural optics helpers (CPU twins in this module).
// Callers gate on the enhanced tier; tier 0 never executes these.

fn foliage_backlit_sss(albedo: vec3<f32>, sun_dir: vec3<f32>, view_dir: vec3<f32>,
                       sky_light: f32, shadow_factor: f32, sun_color: vec3<f32>,
                       translucency: f32) -> vec3<f32> {
    if (sky_light <= 0.0) {
        return vec3<f32>(0.0);
    }
    let through = clamp(dot(-view_dir, sun_dir), 0.0, 1.0);
    let sky_gate = smoothstep(0.5, 10.0, sky_light);
    let shadow = clamp(shadow_factor, 0.0, 1.0);
    return clamp(pow(through, 3.0) * max(translucency, 0.0) * albedo
                  * max(sun_color, vec3<f32>(0.0)) * sky_gate * shadow,
                  vec3<f32>(0.0), vec3<f32>(4.0));
}

fn water_wave_normal(world_xz: vec2<f32>, time_sec: f32, strength: f32) -> vec3<f32> {
    let p = world_xz;
    let w1x = sin(p.x * 1.7 + time_sec * 1.3) + sin(p.y * 1.3 - time_sec * 0.9);
    let w1z = cos(p.x * 1.1 - time_sec * 1.1) + sin(p.y * 1.9 + time_sec * 0.7);
    let w2x = sin(p.x * 3.1 - time_sec * 2.2) + cos(p.y * 2.7 + time_sec * 1.4);
    let w2z = cos(p.x * 2.3 + time_sec * 1.8) + sin(p.y * 3.3 - time_sec * 1.2);
    let grad = vec2<f32>(w1x * 0.65 + w2x * 0.35, w1z * 0.65 + w2z * 0.35)
               * clamp(strength, 0.0, 1.0);
    return normalize(vec3<f32>(-grad.x, 1.0, -grad.y));
}

fn water_caustics_layer(p: vec2<f32>) -> f32 {
    let a = sin(p.x * 2.1 + p.y * 1.3) * sin(p.y * 2.7 - p.x * 0.9);
    let b = sin(p.x * 4.3 - p.y * 2.9 + 1.7) * sin(p.y * 3.9 + p.x * 1.1 - 0.6);
    return pow(clamp(0.5 + 0.5 * a * b, 0.0, 1.0), 6.0);
}

fn water_caustics_intensity(world_xz: vec2<f32>, time_sec: f32, depth_blocks: f32,
                             shadow_factor: f32) -> f32 {
    let depth = clamp(depth_blocks, 0.0, 6.0);
    let c1 = water_caustics_layer(world_xz * 0.55
                                  + vec2<f32>(time_sec * 0.11, -time_sec * 0.07));
    let c2 = water_caustics_layer(world_xz * 1.35
                                  + vec2<f32>(-time_sec * 0.17 + 17.0, time_sec * 0.13));
    let pattern = c1 * 0.65 + c2 * 0.35;
    return clamp(pattern * exp(-depth * 0.55) * clamp(shadow_factor, 0.0, 1.0) * 0.5,
                 0.0, 0.5);
}

// Returns (effective roughness multiplier, grazing sheen); x = 1 and y = 0
// at wetness 0 so a dry surface is untouched.
fn wet_surface_specular(wetness: f32, view_dot_normal: f32, sun_dot_half: f32) -> vec2<f32> {
    let wet = clamp(wetness, 0.0, 1.0);
    if (wet <= 0.0) {
        return vec2<f32>(1.0, 0.0);
    }
    let ndv = clamp(view_dot_normal, 0.0, 1.0);
    let ndh = clamp(sun_dot_half, 0.0, 1.0);
    let spec = pow(ndh, 42.0);
    let grazing = 0.30 + 0.70 * (1.0 - ndv);
    let sheen = clamp(wet * wet * spec * (0.35 + 0.65 * grazing), 0.0, 1.0);
    return vec2<f32>(1.0 - 0.80 * wet, sheen);
}

fn hemisphere_sky_bounce(normal: vec3<f32>, sky_light: f32, sun_elevation: f32) -> f32 {
    if (sky_light <= 0.0) {
        return 0.0;
    }
    let n = clamp(sky_light / 15.0, 0.0, 1.0);
    let sky = pow(n, 1.8);
    let up = 0.30 + 0.70 * clamp(normal.y, 0.0, 1.0);
    let day = smoothstep(-0.10, 0.25, sun_elevation);
    return sky * up * day * 0.16;
}
"#
    };
}

/// The `megu_enhanced_optics_wgsl!` block as an addressable string, for
/// hosts that assemble WGSL at run time.
pub const MEGU_ENHANCED_OPTICS_WGSL: &str = megu_enhanced_optics_wgsl!();

/// WGSL voxel-DDA coloured point-light shadow helper — the GPU twin of
/// [`dda_voxel_shadow_visibility`], capped at
/// [`VOXEL_POINT_SHADOW_MAX_STEPS`] Amanatides-Woo cell steps.
///
/// Splice-ready fragment/compute library: it declares one binding,
/// `@group(0) @binding(0) var<storage, read> voxel_bits: array<u32>` —
/// the 1-bit packed occupancy volume in the exact
/// `VoxelOccupancyGrid::words` layout (`word = idx >> 5`, `bit = idx & 31`,
/// `idx = x + 64 * (z + 64 * y)`, `1` = opaque). Call
/// `dda_voxel_shadow_visibility(from, to)` per light per fragment with
/// `to` the light position; the returned `1.0`/`0.0` multiplies the
/// light's colour so torches, lanterns, held lights and burning mobs cast
/// crisp voxel shadows. Out-of-volume cells, degenerate rays and step
/// exhaustion all return `1.0`.
pub const VOXEL_POINT_SHADOW_WGSL: &str = r#"
// Megu voxel-DDA coloured point-light shadow helper (max 16 steps).
// Bit-packed 64^3 opaque-voxel occupancy grid, identical layout to
// VoxelOccupancyGrid::words / dda_voxel_shadow_visibility on the CPU side.

@group(0) @binding(0) var<storage, read> voxel_bits: array<u32>;

const VOXEL_DIM: i32 = 64;
const VOXEL_WORDS: u32 = 8192u;
const BIG_T: f32 = 3.402823e+38;
const DDA_EPS: f32 = 1e-6;
const MAX_STEPS: u32 = 16u;

fn dda_voxel_opaque(v: vec3<i32>) -> bool {
    if (any(v < vec3<i32>(0)) || any(v >= vec3<i32>(VOXEL_DIM))) {
        return false;
    }
    let idx = u32(v.x + VOXEL_DIM * (v.z + VOXEL_DIM * v.y));
    if (idx >= VOXEL_WORDS * 32u) {
        return false;
    }
    return ((voxel_bits[idx >> 5u] >> (idx & 31u)) & 1u) != 0u;
}

// Amanatides-Woo 3D DDA, line-for-line identical to
// dda_voxel_shadow_visibility(): same start/end cells, same lowest-axis
// tie-break, same 16-step cap, same open-boundary exit.
fn dda_voxel_shadow_visibility(from: vec3<f32>, to: vec3<f32>) -> f32 {
    let d = to - from;
    let len = length(d);
    if (!(len > DDA_EPS && len < BIG_T)) {
        return 1.0;
    }
    let dir = d / len;
    var cell = vec3<i32>(floor(from));
    let end_cell = vec3<i32>(floor(to));
    var cell_step = vec3<i32>(0);
    var t_delta = vec3<f32>(BIG_T);
    var t_max = vec3<f32>(BIG_T);
    for (var a = 0; a < 3; a++) {
        if (dir[a] > DDA_EPS) {
            cell_step[a] = 1;
            t_delta[a] = 1.0 / dir[a];
            t_max[a] = (f32(cell[a]) + 1.0 - from[a]) / dir[a];
        } else if (dir[a] < -DDA_EPS) {
            cell_step[a] = -1;
            t_delta[a] = -1.0 / dir[a];
            t_max[a] = (f32(cell[a]) - from[a]) / dir[a];
        }
    }
    for (var i = 0u; i < MAX_STEPS; i++) {
        if (cell == end_cell) {
            return 1.0;
        }
        if (dda_voxel_opaque(cell)) {
            return 0.0;
        }
        var axis = 0;
        var t_next = t_max.x;
        if (t_max.y < t_next) {
            axis = 1;
            t_next = t_max.y;
        }
        if (t_max.z < t_next) {
            axis = 2;
        }
        cell[axis] = cell[axis] + cell_step[axis];
        t_max[axis] = t_max[axis] + t_delta[axis];
        if (any(cell < vec3<i32>(0)) || any(cell >= vec3<i32>(VOXEL_DIM))) {
            return 1.0;
        }
    }
    return 1.0;
}
"#;

/// Edge-adaptive 5-tap spatial sharpening for a fixed render-scale preset.
/// A fullscreen triangle upscales the sub-native scene target; sharpening
/// is gated by local luma contrast and halo-clamped so it crisps block
/// edges without ringing. The UI stays at native 100% on top.
pub const MEGU_SPATIAL_SHARPEN_WGSL: &str = r#"
struct SharpenUniforms {
    // xy: 1.0 / scene target size, z: strength, w: halo clamp.
    texel_strength: vec4<f32>,
};
@group(0) @binding(0) var<uniform> sharpen: SharpenUniforms;
@group(0) @binding(1) var scene_tex: texture_2d<f32>;
@group(0) @binding(2) var scene_sampler: sampler;

struct SharpenOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vertex_index: u32) -> SharpenOutput {
    let points = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0)
    );
    var out: SharpenOutput;
    let clip = points[vertex_index];
    out.position = vec4<f32>(clip, 0.0, 1.0);
    out.uv = clip * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5, 0.5);
    return out;
}

fn luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

@fragment
fn fs_main(input: SharpenOutput) -> @location(0) vec4<f32> {
    let texel = sharpen.texel_strength.xy;
    let strength = sharpen.texel_strength.z;
    let halo = sharpen.texel_strength.w;
    let center = textureSampleLevel(scene_tex, scene_sampler,
                                    input.uv, 0.0).rgb;
    let north = textureSampleLevel(scene_tex, scene_sampler,
        input.uv + vec2<f32>(0.0, -texel.y), 0.0).rgb;
    let south = textureSampleLevel(scene_tex, scene_sampler,
        input.uv + vec2<f32>(0.0, texel.y), 0.0).rgb;
    let west = textureSampleLevel(scene_tex, scene_sampler,
        input.uv + vec2<f32>(-texel.x, 0.0), 0.0).rgb;
    let east = textureSampleLevel(scene_tex, scene_sampler,
        input.uv + vec2<f32>(texel.x, 0.0), 0.0).rgb;
    let cross_avg = (north + south + west + east) * 0.25;
    // High-contrast neighborhoods already look sharp; backing off there
    // removes halos while flat areas still recover upscaled detail.
    let contrast = abs(luma(cross_avg) - luma(center));
    let adaptive = max(strength, 0.0) / (1.0 + contrast * 12.0);
    var detail = (center - cross_avg) * adaptive;
    let cap = max(halo, 0.0);
    detail = clamp(detail, vec3<f32>(-cap), vec3<f32>(cap));
    let sharpened = center + detail;
    // Clamping into the 5-tap neighborhood range is a second halo guard:
    // the output can never overshoot past a color the scene already had.
    let lo = min(center, min(min(north, south), min(west, east)));
    let hi = max(center, max(max(north, south), max(west, east)));
    return vec4<f32>(clamp(sharpened, lo, hi), 1.0);
}
"#;

/// Lightweight alpha-test shadow depth caster for cutout blocks — window
/// glass panes, iron bars, trapdoors, flowers, and leaves. Transparent
/// texels `discard`, so sun- and moonlight pass through real openings
/// while frames, mullions and leaf texels still write depth. The optional
/// `sway_kind` vertex input (`0` = rigid) applies the same
/// [`crate::vanilla_plus_nature::MEGU_WIND_SWAY_WGSL_FN`] motion the main
/// pass uses, so leaf shadows sway in sync with the visible canopy — the
/// real-geometry komorebi source.
///
/// Bindings: `0/0` shared [`ShadowUniforms`], `1/1` section origin,
/// `3/0..3` atlas texture + sampler + rect/state storage buffers. The
/// renderer chooses the cascade layer via `shadow_params.w` exactly like
/// [`MEGU_SHADOW_DEPTH_WGSL`].
pub const MEGU_SHADOW_CUTOUT_DEPTH_WGSL: &str = r#"
struct ShadowUniforms {
    light_view_proj: array<mat4x4<f32>, 3>,
    camera_view_proj: mat4x4<f32>,
    cascade_splits: vec4<f32>,
    sun_direction: vec4<f32>,
    sun_color: vec4<f32>,
    moon_color: vec4<f32>,
    camera_position: vec4<f32>,
    camera_forward: vec4<f32>,
    camera_right: vec4<f32>,
    camera_up: vec4<f32>,
    shadow_params: vec4<f32>,
    render_params: vec4<f32>,
    celestial_params: vec4<f32>,
};
struct ShadowSection {
    origin: vec3<f32>,
    _pad0: f32,
    biome_tint: vec3<f32>,
    biome_tint_strength: f32,
};
// One slot per atlas sprite: `rect` is the active `.mcmeta` frame window
// (whole-strip rect for static sprites) and `anim` carries the next
// slot's top edge plus the `interpolate` blend factor.
struct SpriteFrame {
    rect: vec4<f32>,
    anim: vec4<f32>,
};
struct AtlasRects { rects: array<SpriteFrame> };
struct AtlasStates { sprites: array<u32> };
@group(0) @binding(0) var<uniform> shadow: ShadowUniforms;
@group(1) @binding(1) var<uniform> section: ShadowSection;
@group(3) @binding(0) var atlas_tex: texture_2d<f32>;
@group(3) @binding(1) var atlas_sampler: sampler;
@group(3) @binding(2) var<storage, read> atlas_rects: AtlasRects;
@group(3) @binding(3) var<storage, read> atlas_states: AtlasStates;

fn megu_wind_sway(local_pos: vec3<f32>, block_phase: f32, time_sec: f32,
                  strength: f32, kind: u32) -> vec3<f32> {
    let phase = time_sec * 1.4 + block_phase;
    let s0 = sin(phase);
    let s1 = sin(phase * 0.63 + 1.3);
    // Anchor sway weight to the per-block fractional Y (`0..1`) rather than
    // section-local Y (`0..16`), so plant roots stay pinned on all 16 Y-layers.
    let block_y = fract(local_pos.y);
    var attach = block_y;
    var amp = strength * 0.12;
    if (kind == 2u) {
        attach = 1.0;
        amp = strength * 0.05;
    } else if (kind == 3u) {
        attach = 1.0 - block_y;
        amp = strength * 0.10;
    }
    if (kind == 2u) {
        // Purely continuous phase-driven rustle so adjacent leaf faces share
        // identical vertex offsets across block and section boundaries.
        return vec3<f32>(amp * sin(phase * 1.7),
                         amp * 0.4 * cos(phase * 1.9 + 0.8),
                         amp * sin(phase * 1.6 + 1.7));
    }
    return vec3<f32>(amp * attach * s0, 0.0, amp * attach * s1 * 0.6);
}

// Continuous world-position sway phase so neighbouring faces never crack.
fn cutout_block_phase(block: vec3<f32>) -> f32 {
    return dot(block, vec3<f32>(0.73, 0.41, 0.59));
}

fn cutout_tiled_uv(p: vec3<f32>, direction: u32) -> vec2<f32> {
    if direction < 2u { return p.xz; }
    if direction < 4u { return p.xy; }
    return p.zy;
}

struct CutoutInput {
    @location(0) packed_pos: u32,
    @location(1) state_id: u32,
    @location(2) attributes: u32,
    // 0 = rigid (panes, bars); 1/2/3 = the WindSwayCategory discriminants
    // (grass / leaves / hanging) shared with the main wind pass.
    @location(3) sway_kind: u32,
};
struct CutoutOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) sprite_id: u32,
};

@vertex
fn vs_cutout(input: CutoutInput) -> CutoutOutput {
    let local = vec3<f32>(f32(input.packed_pos & 31u),
        f32(input.packed_pos >> 10u) / 1024.0,
        f32((input.packed_pos >> 5u) & 31u));
    var world = section.origin + local;
    // Optional wind sway: rigid casters (kind 0) skip the offset entirely,
    // so window glass stays fixed while leaves rustle the sun's shadow.
    if (input.sway_kind != 0u) {
        let wind_time = shadow.render_params.y * 1200.0;
        world = world + megu_wind_sway(local, cutout_block_phase(world),
                                       wind_time, 0.35, input.sway_kind);
    }
    var out: CutoutOutput;
    out.position = shadow.light_view_proj[
        min(u32(shadow.shadow_params.w), 2u)] * vec4<f32>(world, 1.0);
    out.uv = cutout_tiled_uv(local, input.attributes & 0x7u);
    out.sprite_id = input.state_id;
    return out;
}

fn sample_atlas_alpha(sprite_id: u32, uv: vec2<f32>) -> f32 {
    if (sprite_id >= arrayLength(&atlas_states.sprites)) {
        return 1.0;
    }
    let mapped = atlas_states.sprites[sprite_id];
    if (mapped >= arrayLength(&atlas_rects.rects)) {
        return 1.0;
    }
    let frame = atlas_rects.rects[mapped];
    let rect = frame.rect;
    var alpha = textureSampleLevel(atlas_tex, atlas_sampler,
        rect.xy + fract(uv) * rect.zw, 0.0).a;
    // Interpolated `.mcmeta` sprites blend the next strip slot's alpha so
    // the cutout mask matches the frame the colour pass renders.
    if (frame.anim.y > 0.0) {
        let next = textureSampleLevel(atlas_tex, atlas_sampler,
            vec2<f32>(rect.x + fract(uv.x) * rect.z,
                      frame.anim.x + fract(uv.y) * rect.w), 0.0).a;
        alpha = mix(alpha, next, frame.anim.y);
    }
    return alpha;
}

@fragment
fn fs_cutout(input: CutoutOutput) {
    let atlas_alpha = sample_atlas_alpha(input.sprite_id, input.uv);
    if (atlas_alpha < 0.5) { discard; }
}
"#;

/// Lightweight color-transmission shadow caster for stained glass. It
/// renders into a small `Rgba8Unorm` shadow-color map under multiplicative
/// blending (`Dst` factor), so layered panes compose physically and sun-
/// or moonlight arrives tinted on interior floors and walls. The pass
/// runs only when a stained-glass caster exists in the covered cascades —
/// with none present its cost is exactly zero.
///
/// Bindings: `0/0` shared [`ShadowUniforms`]; the color index arrives as a
/// flat vertex attribute following the vanilla `DyeColor` order.
pub const MEGU_STAINED_GLASS_SHADOW_COLOR_WGSL: &str = r#"
struct ShadowUniforms {
    light_view_proj: array<mat4x4<f32>, 3>,
    camera_view_proj: mat4x4<f32>,
    cascade_splits: vec4<f32>,
    sun_direction: vec4<f32>,
    sun_color: vec4<f32>,
    moon_color: vec4<f32>,
    camera_position: vec4<f32>,
    camera_forward: vec4<f32>,
    camera_right: vec4<f32>,
    camera_up: vec4<f32>,
    shadow_params: vec4<f32>,
    render_params: vec4<f32>,
    celestial_params: vec4<f32>,
};
@group(0) @binding(0) var<uniform> shadow: ShadowUniforms;

// Multiplicative light transmission per vanilla dye index (0 = white ..
// 15 = black); the CPU mirror is `stained_glass_transmission_rgb`.
fn stained_glass_transmission_rgb(color_idx: u32) -> vec3<f32> {
    let table = array<vec3<f32>, 16>(
        vec3<f32>(0.97, 0.97, 0.97), // white
        vec3<f32>(0.95, 0.52, 0.14), // orange
        vec3<f32>(0.86, 0.30, 0.80), // magenta
        vec3<f32>(0.36, 0.68, 0.92), // light blue
        vec3<f32>(0.98, 0.84, 0.16), // yellow
        vec3<f32>(0.52, 0.86, 0.14), // lime
        vec3<f32>(0.95, 0.60, 0.72), // pink
        vec3<f32>(0.34, 0.36, 0.38), // gray
        vec3<f32>(0.64, 0.66, 0.68), // light gray
        vec3<f32>(0.13, 0.60, 0.62), // cyan
        vec3<f32>(0.56, 0.26, 0.76), // purple
        vec3<f32>(0.22, 0.32, 0.86), // blue
        vec3<f32>(0.46, 0.29, 0.17), // brown
        vec3<f32>(0.36, 0.56, 0.13), // green
        vec3<f32>(0.86, 0.14, 0.13), // red
        vec3<f32>(0.09, 0.09, 0.10)  // black
    );
    return table[min(color_idx, 15u)];
}

struct StainedInput {
    @location(0) world_position: vec3<f32>,
    @location(1) color_idx: u32,
};
struct StainedOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) color_idx: u32,
};

@vertex
fn vs_stained(input: StainedInput) -> StainedOutput {
    var out: StainedOutput;
    // The same light-space projection as the depth casters, so the
    // transmission tint lands exactly where the depth map says light was
    // blocked.
    out.position = shadow.light_view_proj[
        min(u32(shadow.shadow_params.w), 2u)]
        * vec4<f32>(input.world_position, 1.0);
    out.color_idx = input.color_idx;
    return out;
}

@fragment
fn fs_stained(input: StainedOutput) -> @location(0) vec4<f32> {
    // Rgba8Unorm target under multiplicative blending: each fragment
    // multiplies the running transmission colour.
    return vec4<f32>(stained_glass_transmission_rgb(input.color_idx), 1.0);
}
"#;

/// Optional shadow casters published alongside the builtin pack. The five
/// [`BUILTIN_SHADOW_SHADERS`] passes are always present; these two are
/// wired only when the scene actually has cutout or stained-glass casters,
/// so they cost nothing otherwise.
pub const BUILTIN_SHADOW_CASTER_SHADERS: [(&str, &str); 2] = [
    ("shadow_cutout_depth.wgsl", MEGU_SHADOW_CUTOUT_DEPTH_WGSL),
    (
        "shadow_stained_glass_color.wgsl",
        MEGU_STAINED_GLASS_SHADOW_COLOR_WGSL,
    ),
];

/// File names and sources accepted by the native shaderpack loader.
pub const BUILTIN_SHADOW_SHADERS: [(&str, &str); 5] = [
    ("shadow_depth.wgsl", MEGU_SHADOW_DEPTH_WGSL),
    ("terrain_lit.wgsl", MEGU_TERRAIN_LIT_WGSL),
    ("sky_atmosphere.wgsl", MEGU_SKY_ATMOSPHERE_WGSL),
    ("water_surface.wgsl", MEGU_WATER_SURFACE_WGSL),
    ("spatial_sharpen.wgsl", MEGU_SPATIAL_SHARPEN_WGSL),
];

/// Existing native loader schema, with metadata for the selected preset.
/// Manifest generation alone performs no GPU work, including for Off.
pub fn builtin_megu_shader_toml(quality: BuiltinShadowQuality) -> String {
    format!(
        r#"[pack]
name = "Megu Enhanced"
author = "Megu"
version = "0.1.0"
api_version = 1
requires_compute = false
requires_ssbo = false
supports_lod = false
quality = "{}"

[pass.shadow_depth]
stage = "shadow"
kind = "graphics"
file = "shadow_depth.wgsl"

[pass.terrain_lit]
stage = "gbuffers"
kind = "graphics"
file = "terrain_lit.wgsl"
targets = ["colortex0"]

[pass.sky_atmosphere]
stage = "begin"
kind = "graphics"
file = "sky_atmosphere.wgsl"
targets = ["colortex0"]

[pass.water_surface]
stage = "translucent"
kind = "graphics"
file = "water_surface.wgsl"
targets = ["colortex0"]

[pass.spatial_sharpen]
stage = "final"
kind = "graphics"
file = "spatial_sharpen.wgsl"
targets = ["colortex0"]
"#,
        quality.as_str()
    )
}

#[cfg(test)]
mod realism_wgsl_tests {
    use super::{
        compute_cloud_shadow_attenuation, compute_sky_rain_ripple, compute_sky_rain_wetness,
    };

    #[test]
    fn rain_wetness_and_ripples_require_open_sky_and_rain() {
        assert_eq!(compute_sky_rain_wetness(1.0, 0.0, 1.0), 0.0);
        assert_eq!(
            compute_sky_rain_ripple([12.5, -4.0], 3.0, 1.0, 0.0, 1.0),
            0.0
        );
        assert_eq!(compute_sky_rain_wetness(0.69, 1.0, 1.0), 0.0);
        assert_eq!(compute_sky_rain_wetness(1.0, 1.0, 0.0), 0.0);
        assert!(compute_sky_rain_wetness(1.0, 1.0, 1.0) > 0.0);
        assert!(compute_sky_rain_ripple([2.0, 5.0], 3.0, 1.0, 1.0, 1.0) > 0.0);
    }

    #[test]
    fn cloud_shadow_is_bounded_weather_responsive_and_smooth() {
        let position = [317.0, -81.0];
        let clear = compute_cloud_shadow_attenuation(position, 0.4, 1.0, 0.0);
        let cloudy = compute_cloud_shadow_attenuation(position, 0.4, 1.0, 1.0);
        let nearby = compute_cloud_shadow_attenuation(
            [position[0] + 0.01, position[1] - 0.01],
            0.4,
            1.0,
            1.0,
        );
        assert_eq!(clear, 1.0);
        assert!(cloudy < clear);
        assert!((0.35..=1.0).contains(&cloudy));
        assert!((cloudy - nearby).abs() < 0.01);
        assert_eq!(
            compute_cloud_shadow_attenuation(position, 0.4, 0.0, 1.0),
            1.0
        );
        for x in -32..32 {
            let factor = compute_cloud_shadow_attenuation(
                [x as f32 * 7.3, x as f32 * -3.1],
                x as f32 * 0.037,
                1.0,
                1.0,
            );
            assert!((0.35..=1.0).contains(&factor));
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dynamic_light_bounce_never_leaves_back_faces_pitch_black() {
        // A surface facing the light is far brighter than one turned away,
        // yet the back-facing surface still catches indirect bounce light.
        let (face_direct, face_bounce) = dynamic_light_direct_and_bounce(1.0, 2.0, 8.0);
        let (back_direct, back_bounce) = dynamic_light_direct_and_bounce(-1.0, 2.0, 8.0);
        assert!(face_direct > 0.0);
        assert!(face_direct + face_bounce > back_direct + back_bounce);
        assert_eq!(back_direct, 0.0, "wrapped diffuse dies past n_dot_l = -0.28");
        assert!(back_bounce > 0.0, "bounce must never collapse to 0.0 in radius");
        assert!(back_bounce > face_bounce, "bounce peaks on back-facing surfaces");

        // Past the direct radius but inside the extended bounce reach, only
        // the indirect lobe survives.
        let (direct, bounce) = dynamic_light_direct_and_bounce(-1.0, 8.5, 8.0);
        assert_eq!(direct, 0.0);
        assert!(bounce > 0.0);

        // At and beyond radius * 1.15 the contribution is exactly zero.
        assert_eq!(dynamic_light_direct_and_bounce(-1.0, 8.0 * 1.15, 8.0), (0.0, 0.0));
        assert_eq!(dynamic_light_direct_and_bounce(1.0, 20.0, 8.0), (0.0, 0.0));
        // A degenerate/non-finite radius or distance fails closed, never NaN.
        assert_eq!(dynamic_light_direct_and_bounce(1.0, 2.0, 0.0), (0.0, 0.0));
        assert_eq!(
            dynamic_light_direct_and_bounce(0.5, f32::NAN, 8.0),
            (0.0, 0.0)
        );
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let (d, b) = dynamic_light_direct_and_bounce(bad, 2.0, 8.0);
            assert!(d.is_finite() && b.is_finite() && d >= 0.0 && b >= 0.0);
            let (d, b) = dynamic_light_direct_and_bounce(1.0, 2.0, bad);
            assert!(d.is_finite() && b.is_finite() && d >= 0.0 && b >= 0.0);
        }
    }

    #[test]
    fn comfort_soft_shoulder_rolls_off_highlights_without_whiteout() {
        // Monotone non-decreasing, finite, and capped even far beyond
        // the display range: a stacked-light whiteout can never form.
        let mut previous = [0.0f32; 3];
        for step in 0..=200 {
            let v = step as f32 * 0.05;
            let out = comfort_soft_shoulder([v, v, v]);
            assert!(out.iter().all(|c| c.is_finite()), "v {v}: {out:?}");
            assert!(
                out.iter().all(|c| (0.0..=1.0).contains(c)),
                "v {v}: {out:?}"
            );
            for (now, before) in out.iter().zip(previous) {
                assert!(*now >= before - 1e-6, "not monotonic at {v}: {out:?}");
            }
            previous = out;
        }
        let blinding = comfort_soft_shoulder([5.0, 5.0, 5.0]);
        assert!(blinding.iter().all(|c| *c <= 1.0));
        assert!(blinding.iter().all(|c| *c < 0.97));
        // Neutral input stays neutral through the shoulder.
        assert_eq!(blinding, [blinding[0]; 3]);
        // Midtone Minecraft colours sit far under the knee: exact 1:1
        // fidelity, far below the 2% allowed drift.
        let mid = [0.4, 0.5, 0.3];
        let out = comfort_soft_shoulder(mid);
        assert_eq!(out, mid);
        for (mapped, original) in out.iter().zip(mid) {
            assert!((mapped - original).abs() / original < 0.02);
        }
        // Non-finite input fails closed to finite, capped output.
        let wild = comfort_soft_shoulder([f32::NAN, 1.0, f32::INFINITY]);
        assert!(wild.iter().all(|c| c.is_finite() && (0.0..=1.0).contains(c)));
        // The WGSL helper is present and uses the same knee/ceiling.
        assert!(MEGU_TERRAIN_LIT_WGSL.contains("fn comfort_soft_shoulder("));
        assert!(MEGU_TERRAIN_LIT_WGSL.contains("let knee = 0.72;"));
        assert!(MEGU_TERRAIN_LIT_WGSL.contains("0.97 - knee"));
        assert!(MEGU_TERRAIN_LIT_WGSL
            .contains("lantern_light / (vec3<f32>(1.0) + lantern_light * 0.42)"));
    }

    #[test]
    fn atmospheric_transmittance_separates_noon_dawn_dusk_and_night() {
        // Noon is near-neutral balanced daylight, not a heavy colour cast.
        let noon = atmospheric_sun_transmittance([0.0, 1.0, 0.0]);
        assert!(
            noon.iter().all(|c| (0.85..=1.0).contains(c)),
            "noon {noon:?}"
        );
        let noon_ratio = noon[0] / noon[2];
        assert!(noon_ratio < 1.15, "noon stays balanced: {noon:?}");

        // Low sun: Rayleigh extinction boosts the red-to-blue ratio.
        // (Azimuth-neutral direction: sun.x = 0 sits between dawn/dusk.)
        let low = atmospheric_sun_transmittance([0.0, 0.15, 0.98]);
        let low_ratio = low[0] / low[2];
        assert!(
            low_ratio > noon_ratio * 1.3,
            "Rayleigh: low {low_ratio}, noon {noon_ratio}"
        );

        // Dawn vs dusk asymmetry: same elevation, opposite azimuths.
        let dawn = atmospheric_sun_transmittance([0.98, 0.15, 0.0]);
        let dusk = atmospheric_sun_transmittance([-0.98, 0.15, 0.0]);
        assert_ne!(dawn, dusk);
        // Dusk burns deeper amber-copper; dawn keeps a softer pastel
        // rose-apricot with more surviving blue.
        assert!(
            dusk[0] / dusk[2] > dawn[0] / dawn[2],
            "dawn {dawn:?} vs dusk {dusk:?}"
        );
        assert!(dawn[2] > dusk[2], "dawn {dawn:?} vs dusk {dusk:?}");

        // Deep night lands on silvery-blue Purkinje moonlight.
        let night = atmospheric_sun_transmittance([0.0, -1.0, 0.0]);
        assert!(night[2] > night[0], "Purkinje blue shift: {night:?}");
        // The horizon crossfade is smooth: no harsh flip. (Non-vertical
        // directions keep their low elevation after normalization.)
        let above = atmospheric_sun_transmittance([0.0, 0.05, 0.98]);
        let below = atmospheric_sun_transmittance([0.0, -0.05, 0.98]);
        for (a, b) in above.iter().zip(below) {
            assert!((a - b).abs() < 0.35, "{above:?} vs {below:?}");
        }
        // Non-finite direction fails to the neutral noon fallback.
        assert!(atmospheric_sun_transmittance([f32::NAN; 3])
            .iter()
            .all(|c| c.is_finite()));
        // The shared WGSL helper exists in both scene passes.
        for src in [MEGU_TERRAIN_LIT_WGSL, MEGU_SKY_ATMOSPHERE_WGSL] {
            assert!(src.contains("fn atmosphere_sun_transmittance("));
            assert!(src.contains("1.0 / (elevation + 0.085)"));
            assert!(src.contains("smoothstep(-0.25, 0.25, sun.x)"));
            assert!(src.contains("smoothstep(-0.18, 0.08, sun.y)"));
        }
    }

    #[test]
    fn terrain_wgsl_bounce_lobe_keeps_bindings_and_direct_term() {
        let terrain = MEGU_TERRAIN_LIT_WGSL;
        for needle in [
            "let bounce_falloff = pow2(max(1.0 - distance / (radius * 1.15), 0.0));",
            "let indirect_bounce = 0.14 * (0.55 + 0.45 * (1.0 - max(dot(normal, L_dir), 0.0)))",
            "* indirect_bounce * inei_boost;",
            // The crisp direct term is untouched.
            "(dot(normal, L_dir) + wrap) / (1.0 + wrap)",
            "lantern_light += radiance * wrapped_diffuse;",
        ] {
            assert!(terrain.contains(needle), "terrain WGSL missing {needle}");
        }
        assert_eq!(
            terrain.matches("@binding(").count(),
            4,
            "no new uniform bindings allowed"
        );
        assert!(terrain.contains("array<PointLight, 64>"));
    }

    /// Vanilla never encodes — `rendertype_*` write exactly the value they
    /// computed — and this pipeline only ever targets `GpuRenderer`'s
    /// `target_format`, an `_SRGB` attachment that performs the transfer on
    /// store. A second `pow(1/2.2)` displayed a linear `0.2` as `185` instead
    /// of `124`; the water module already had that splice, this one had not.
    #[test]
    fn terrain_lit_wgsl_does_not_self_encode_into_an_srgb_target() {
        let fragment = MEGU_TERRAIN_LIT_WGSL
            .rsplit("@fragment")
            .next()
            .expect("at least one fragment entry point");
        assert!(
            !fragment.contains("1.0 / 2.2"),
            "the terrain-lit fragment still encodes its own output"
        );
        assert!(fragment.contains("return vec4<f32>(max(color, vec3<f32>(0.0)), 1.0);"));
        // The graded rungs stay on the shared `render_params.x` lane, so the
        // dome and the receiver path cannot grade on different tiers.
        assert!(MEGU_TERRAIN_LIT_WGSL.contains("if (shadow.render_params.x >= 3.0)"));
        assert!(MEGU_TERRAIN_LIT_WGSL.contains("color = aces(color);"));
        assert!(MEGU_TERRAIN_LIT_WGSL.contains("color = comfort_soft_shoulder(color);"));
        // The dome, which shares the frame and the same tier lane, has no
        // encode either: it writes the linear value and the target encodes.
        assert!(!MEGU_SKY_ATMOSPHERE_WGSL.contains("1.0 / 2.2"));
    }

    /// The vanilla dome is a gradient and only a gradient.
    ///
    /// `LevelRenderer.renderSky` draws the Overworld sky from
    /// `ClientLevel.getSkyColor` and hands the star buffer and both celestial
    /// quads to their own draws; `client-gpu`'s environment pass owns those
    /// (`sun.png`, `moon_phases.png`, the deterministic 1500-star field). The
    /// dome's procedural copies were a second star field and a second sun/moon
    /// in the same frame (audit P0-1), so they must not come back — not even
    /// behind a `celestial_params` gate, which is a live clock lane rather than
    /// a preset.
    #[test]
    fn vanilla_dome_draws_no_celestial_bodies() {
        let dome = MEGU_SKY_ATMOSPHERE_WGSL;
        for body in [
            // hashed star field + twinkle
            "floor(view * 42.0)",
            "43758.55",
            "let twinkle =",
            // analytic sun disc
            "let sun_disc =",
            // analytic moon disc + lunar terminator
            "let moon_disc =",
            "let terminator =",
            "let moon_lit =",
            "// The eclipse corona appears",
        ] {
            assert!(
                !dome.contains(body),
                "the vanilla dome still paints an invented body: {body}"
            );
        }
        // Nothing in the dome may branch on a celestial lane: that is what
        // turned a live clock into a duplicate-body switch.
        assert!(
            !dome.contains("shadow.celestial_params"),
            "the vanilla dome must consume no celestial_params lane"
        );
        assert_eq!(
            VANILLA_DOME_CELESTIAL_PARAMS,
            [0.0; 4],
            "the vanilla dome's celestial lanes are all zero"
        );
        // The gradient itself — and the tier-gated veils the dome is allowed to
        // keep — are still there.
        for gradient in [
            "@group(0) @binding(1) var<uniform> sky_frame: SkyFrame;",
            "var color = SkyColor(mix(srgb_to_linear_rgb(sky_frame.color.rgb),",
            "if (sky_frame.color.a >= 0.5) {",
            "return vec4<f32>(max(vec3<f32>(color), vec3<f32>(0.0)), 1.0);",
            "if (shadow.render_params.x >= 1.0) {",
        ] {
            assert!(dome.contains(gradient), "missing dome term {gradient}");
        }
    }

    #[test]
    fn lighting_feature_flags_are_enable_bits_so_no_config_is_vanilla() {
        // 0.0 is what any writer without settings produces, and it must mean
        // "no invented term": both features off.
        assert_eq!(pack_lighting_feature_flags(false, false), 0.0);
        assert_eq!(
            pack_lighting_feature_flags(true, false),
            RENDER_FLAG_ENABLE_COMFORT_EXPOSURE as f32
        );
        assert_eq!(
            pack_lighting_feature_flags(false, true),
            RENDER_FLAG_ENABLE_INDIRECT_BOUNCE as f32
        );
        assert_eq!(pack_lighting_feature_flags(true, true), 3.0);
        // The terrain shader decodes the same bits from camera_forward.w.
        for needle in [
            "let feature_bits = u32(max(shadow.camera_forward.w, 0.0) + 0.5);",
            "let use_comfort = (feature_bits & 1u) != 0u;",
            "let use_bounce = (feature_bits & 2u) != 0u;",
            "if (use_bounce) {",
            "color = aces(color);",
        ] {
            assert!(MEGU_TERRAIN_LIT_WGSL.contains(needle), "missing {needle}");
        }
        // Builders emit the zero lane, which the decode now reads as off.
        let uniforms = build_shadow_uniforms(
            ShadowCamera::default(),
            BuiltinShadowQuality::High.config(),
            6000,
        );
        assert_eq!(uniforms.camera_forward[3], 0.0);
        let bits = uniforms.camera_forward[3] as u32;
        assert_eq!(bits & RENDER_FLAG_ENABLE_COMFORT_EXPOSURE, 0);
        assert_eq!(bits & RENDER_FLAG_ENABLE_INDIRECT_BOUNCE, 0);
    }

    #[test]
    fn water_optics_obey_snell_fresnel_and_total_internal_reflection() {
        // Face-on air -> water: F0 = 0.0204, the column stays unbent.
        let (optical, fresnel) =
            water_refracted_optical_depth_and_fresnel(1.0, 0.6, false);
        assert!((fresnel - 0.0204).abs() < 1e-4, "{fresnel}");
        assert!((optical - 0.6).abs() < 1e-4, "{optical}");
        // Grazing air -> water: much stronger reflection and a longer
        // Beer-Lambert column than the face-on look.
        let (grazing_optical, grazing_fresnel) =
            water_refracted_optical_depth_and_fresnel(0.15, 0.6, false);
        assert!(grazing_fresnel > 0.45, "{grazing_fresnel}");
        assert!(
            grazing_optical > optical,
            "{grazing_optical} vs {optical}"
        );
        // Underwater past the 48.6-degree critical angle: total internal
        // reflection.
        let (_, tir) = water_refracted_optical_depth_and_fresnel(0.50, 0.6, true);
        assert!(tir >= 0.99, "{tir}");
        // Inside Snell's window the sky transmits instead.
        let (window_optical, window_fresnel) =
            water_refracted_optical_depth_and_fresnel(0.95, 0.6, true);
        assert!(window_fresnel < 0.05, "{window_fresnel}");
        assert!(window_optical.is_finite() && window_optical >= 0.6);
        // Sanitization keeps every input finite-safe.
        let (o, f) =
            water_refracted_optical_depth_and_fresnel(f32::NAN, f32::INFINITY, false);
        assert!(o.is_finite() && f.is_finite());
        // The WGSL pass carries the same Snell/Fresnel terms.
        let water = MEGU_WATER_SURFACE_WGSL;
        for needle in [
            "refract(-view, normal, 0.7501875)",
            "depth / max(abs(refracted_view.y), 0.30)",
            "vec3<f32>(2.25, 1.18, 0.62)",
            "0.0204 + 0.9796 * pow5(1.0 - cos_theta)",
            "smoothstep(0.58, 0.72, under_cos)",
            "spec / (vec3<f32>(1.0) + spec * 0.85)",
            "refract(-shadow.sun_direction.xyz, normal,",
        ] {
            assert!(water.contains(needle), "water WGSL missing {needle}");
        }
    }
}

// ---------------------------------------------------------------------------
// Enhanced preset root-fix: one authority per physical fact
// ---------------------------------------------------------------------------

#[cfg(test)]
mod megu_natural_shadow_tests {
    use super::*;

    /// The sealed-cave contract, stated once: `sky_light == 0` means zero direct
    /// sun *and* the shader must read that same gate. Before this guard the
    /// atmosphere channel carried its own opinion and a roofed cell could still
    /// be lit from above.
    #[test]
    fn cave_gate_is_the_vanilla_ramp_and_the_shader_reads_it() {
        assert_eq!(compute_direct_light_gate(0.0), 0.0, "sealed cave: zero sun");
        assert_eq!(compute_sky_light_factor(0.0), 0.0, "sealed cave: zero sky ambient");
        assert_eq!(compute_direct_light_gate(f32::NAN), 0.0, "non-finite fails closed");
        assert_eq!(compute_sky_openness(0.0), 0.0);

        let mut previous = -1.0f32;
        for level in 0..=15u8 {
            let level = f32::from(level);
            let gate = compute_direct_light_gate(level);
            assert_eq!(
                gate,
                vanilla_sky_light_response(level),
                "the gate must *be* the vanilla light-map ramp at {level}",
            );
            assert!(gate >= previous, "the gate must not fall as sky_light rises");
            previous = gate;
        }
        assert_eq!(compute_direct_light_gate(15.0), 1.0, "open sky: full sun");

        // The lit terrain shader derives its direct term from the same curve,
        // and no retired loose threshold may come back.
        assert!(
            MEGU_TERRAIN_LIT_WGSL.contains("let direct_gate = sky_light_curve(sky_light);"),
            "the shader must gate direct light on the vanilla ramp",
        );
        assert!(
            !MEGU_TERRAIN_LIT_WGSL.contains("smoothstep(0.0, 2.0, sky_light)"),
            "the retired `smoothstep(0, 2, sky_light)` gate leaked 50% into caves",
        );
    }

    /// Two receivers read one shadow map. A preset with zero filter taps must
    /// produce the same answer on both, or one pass shows acne the other never
    /// gets.
    #[test]
    fn both_shadow_receivers_agree_on_zero_taps() {
        assert!(
            MEGU_SHADOW_SAMPLING_WGSL
                .contains("if (u32(clamp(shadow.shadow_params.z, 0.0, 32.0)) == 0u) { return 1.0; }"),
            "the composite receiver must answer unshadowed for zero taps",
        );
        assert!(
            MEGU_TERRAIN_LIT_WGSL.contains("if (taps == 0u)"),
            "the lit receiver already answers unshadowed for zero taps",
        );
    }

    /// Grazing-angle water: `dot(N, V) -> 0` must not hand a NaN or an
    /// out-of-range reflectance to the water pass, and reflectance must rise
    /// monotonically toward the horizon (Fresnel), never spike.
    #[test]
    fn water_fresnel_is_monotone_and_finite_at_grazing_incidence() {
        let mut previous = f32::INFINITY;
        for step in 0..=200u32 {
            // Includes exactly cos == 0.0: the true grazing view.
            let cos = step as f32 / 200.0;
            for underwater in [false, true] {
                let (depth, fresnel) = water_refracted_optical_depth_and_fresnel(cos, 3.0, underwater);
                assert!(depth.is_finite() && depth >= 0.0, "depth {depth} at cos {cos}");
                assert!(
                    fresnel.is_finite() && (0.0..=1.0).contains(&fresnel),
                    "fresnel {fresnel} at cos {cos} underwater {underwater}",
                );
            }
            let (_, air) = water_refracted_optical_depth_and_fresnel(cos, 3.0, false);
            assert!(
                air <= previous + 1.0e-9,
                "air-side reflectance must fall as the view turns head-on (cos {cos})",
            );
            previous = air;
        }
        let (_, grazing) = water_refracted_optical_depth_and_fresnel(0.0, 3.0, false);
        assert!((grazing - 1.0).abs() < 1.0e-6, "grazing view is near-total reflectance");
        let (_, head_on) = water_refracted_optical_depth_and_fresnel(1.0, 3.0, false);
        assert!((head_on - 0.0204).abs() < 1.0e-6, "head-on view is the F0 water minimum");
        // Total internal reflection saturates instead of dividing by zero.
        let (tir_depth, tir_fresnel) = water_refracted_optical_depth_and_fresnel(0.0, 4.0, true);
        assert_eq!(tir_fresnel, 1.0);
        assert!(tir_depth.is_finite() && tir_depth > 0.0);
    }

    /// Hostile geometry never reaches a frame uniform through the shared
    /// helpers this module owns.
    #[test]
    fn shared_optical_helpers_stay_bounded_on_hostile_input() {
        for hostile in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -8.0, 1.0e12] {
            let transmittance = atmospheric_sun_transmittance([hostile, hostile, hostile]);
            assert!(transmittance
                .iter()
                .all(|c| c.is_finite() && *c >= 0.0));
            let shoulder = comfort_soft_shoulder([hostile; 3]);
            assert!(shoulder.iter().all(|c| c.is_finite() && (0.0..=1.0).contains(c)));
            let mist = compute_yugen_valley_mist(hostile, hostile, hostile, hostile, hostile);
            assert!(mist.is_finite() && (0.0..=0.92).contains(&mist));
            let ripple = compute_sky_rain_ripple([hostile; 2], hostile, hostile, hostile, hostile);
            assert!(ripple.is_finite() && (0.0..=1.0).contains(&ripple));
            let wetness = compute_sky_rain_wetness(hostile, hostile, hostile);
            assert!(wetness.is_finite() && (0.0..=1.0).contains(&wetness));
        }
    }
}

#[cfg(test)]
mod natural_optics_tests {
    use super::*;

    /// (a) Backlit foliage SSS peaks when the view looks through leaves
    /// toward the sun and is exactly zero in a sealed cave.
    #[test]
    fn foliage_sss_peaks_toward_sun_and_never_lights_sealed_caves() {
        let albedo = [0.2, 0.7, 0.15]; // resolved leaf colour, e.g. tinted oak
        let sun = [0.0, 0.3, 0.95]; // mostly horizontal, slightly up
        let sun_color = [1.0, 0.95, 0.85];
        let view_toward_sun = [-0.05, -0.1, -0.99]; // camera behind the leaf
        let view_away = [0.0, 0.0, 0.99];

        let toward = foliage_backlit_sss(
            albedo,
            sun,
            view_toward_sun,
            15.0,
            1.0,
            sun_color,
            0.8,
        );
        let away = foliage_backlit_sss(albedo, sun, view_away, 15.0, 1.0, sun_color, 0.8);
        assert!(
            toward.iter().all(|c| c.is_finite() && *c > 0.0),
            "backlit leaves must glow: {toward:?}"
        );
        assert!(
            toward.iter().zip(away.iter()).all(|(t, a)| t > a),
            "SSS must peak toward the sun: toward={toward:?} away={away:?}"
        );
        // Colour comes from the resolved albedo × sun colour — a blossom
        // tree's pink and an oak's green both ride their own channel.
        assert!(toward[1] > toward[0] && toward[1] > toward[2]);

        for sky in [0.0, -1.0, f32::NAN] {
            let sealed = foliage_backlit_sss(albedo, sun, view_toward_sun, sky, 1.0, sun_color, 0.8);
            assert_eq!(sealed, [0.0; 3], "sky_light={sky} must be sealed");
        }
        // Partial sky dims smoothly; full shadow factor zeroes it.
        let dim = foliage_backlit_sss(albedo, sun, view_toward_sun, 4.0, 1.0, sun_color, 0.8);
        assert!(dim.iter().all(|c| *c < toward[1]));
        let shadowed = foliage_backlit_sss(albedo, sun, view_toward_sun, 15.0, 0.0, sun_color, 0.8);
        assert_eq!(shadowed, [0.0; 3]);
        // Hostile scalars fail closed, never NaN.
        let hostile = foliage_backlit_sss(
            [f32::NAN; 3],
            sun,
            view_toward_sun,
            15.0,
            1.0,
            sun_color,
            f32::INFINITY,
        );
        assert!(hostile.iter().all(|c| c.is_finite() && *c >= 0.0));
    }

    /// (b) Water wave normals stay finite/unit with positive Y everywhere;
    /// caustics stay finite, bounded, and deepen with shallower water.
    #[test]
    fn water_optics_stay_finite_normalized_and_bounded() {
        for x in [-50.0f32, 0.0, 17.25, 300.5] {
            for z in [-50.0f32, 0.0, 9.75, 300.5] {
                for t in [0.0f32, 1.3, 40.0] {
                    let n = water_wave_normal([x, z], t, 1.0);
                    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
                    assert!(n.iter().all(|c| c.is_finite()), "non-finite normal at {x},{z},{t}");
                    assert!((len - 1.0).abs() < 1.0e-5, "normal not unit: {n:?}");
                    assert!(n[1] > 0.0, "wave normal must never flip underwater");
                    let c = water_caustics_intensity([x, z], t, 1.0, 1.0);
                    assert!(c.is_finite() && (0.0..=0.5).contains(&c), "caustic {c}");
                }
            }
        }
        let p = [12.0f32, -4.0];
        let shallow = water_caustics_intensity(p, 7.0, 0.0, 1.0);
        let deep = water_caustics_intensity(p, 7.0, 6.0, 1.0);
        assert!(deep <= shallow, "deep water must attenuate caustics");
        assert_eq!(water_caustics_intensity(p, 7.0, 1.0, 0.0), 0.0);
        for hostile in [f32::NAN, f32::INFINITY] {
            let n = water_wave_normal([hostile, 0.0], 1.0, 1.0);
            assert_eq!(n, [0.0, 1.0, 0.0]);
            assert_eq!(water_caustics_intensity([hostile, 0.0], 1.0, 1.0, 1.0), 0.0);
        }
    }

    /// (c) Wet-rock specular is exactly the identity at dry and stays
    /// bounded at grazing angles when wet.
    #[test]
    fn wet_rock_specular_is_identity_when_dry_and_bounded_when_wet() {
        assert_eq!(wet_surface_specular(0.0, 0.2, 1.0), (1.0, 0.0));
        assert_eq!(wet_surface_specular(-1.0, 0.2, 1.0), (1.0, 0.0));
        for wet in [0.25f32, 0.7, 1.0] {
            for ndv in [0.0f32, 0.3, 1.0] {
                for ndh in [0.0f32, 0.6, 1.0] {
                    let (rough, sheen) = wet_surface_specular(wet, ndv, ndh);
                    assert!(rough.is_finite() && (0.2..=1.0).contains(&rough));
                    assert!(sheen.is_finite() && (0.0..=1.0).contains(&sheen));
                    assert!(rough < 1.0, "wet rock must smooth its roughness");
                }
            }
        }
        // Grazing + aligned half-vector is the strongest sheen.
        let (_, grazing) = wet_surface_specular(1.0, 0.0, 1.0);
        let (_, head_on) = wet_surface_specular(1.0, 1.0, 1.0);
        assert!(grazing > head_on);
        assert!(grazing <= 1.0);
        for hostile in [f32::NAN, f32::INFINITY, -f32::INFINITY] {
            let (rough, sheen) = wet_surface_specular(hostile, hostile, hostile);
            assert!(rough.is_finite() && sheen.is_finite());
        }
    }

    /// Hemisphere sky-bounce GI: zero in sealed caves, subtle lift for
    /// up-facing cave mouths under daylight.
    #[test]
    fn hemisphere_bounce_never_lights_sealed_caves() {
        assert_eq!(hemisphere_sky_bounce([0.0, 1.0, 0.0], 0.0, 1.0), 0.0);
        assert_eq!(hemisphere_sky_bounce([0.0, 1.0, 0.0], f32::NAN, 1.0), 0.0);
        let open = hemisphere_sky_bounce([0.0, 1.0, 0.0], 15.0, 1.0);
        let wall = hemisphere_sky_bounce([1.0, 0.0, 0.0], 15.0, 1.0);
        let night = hemisphere_sky_bounce([0.0, 1.0, 0.0], 15.0, -1.0);
        assert!(open > 0.0 && open <= 0.2, "open sky bounce {open}");
        assert!(open > wall, "up-facing surfaces bounce more sky");
        assert_eq!(night, 0.0, "no sun elevation means no sky bounce");
    }

    /// (d) Voxel-DDA point-light shadows: clear air is fully lit, an opaque
    /// block between surface and light is fully shadowed, and every
    /// degenerate/out-of-range case fails open to 1.0.
    #[test]
    fn dda_voxel_shadow_visibility_clear_open_blocked() {
        let mut words = vec![0u32; 8192];
        let from = [10.5f32, 10.5, 10.5];
        let to = [30.5f32, 10.5, 10.5]; // +x ray, 20 cells
        assert_eq!(dda_voxel_shadow_visibility(&words, from, to), 1.0);

        // Opaque cell (20, 10, 10): idx = 20 + 64*(10 + 64*10) = 41620.
        let idx = 41620usize;
        words[idx >> 5] |= 1u32 << (idx & 31);
        assert_eq!(dda_voxel_shadow_visibility(&words, from, to), 0.0);

        // A ray that stops before the block stays lit.
        assert_eq!(
            dda_voxel_shadow_visibility(&words, from, [18.5, 10.5, 10.5]),
            1.0
        );
        // The light's own cell never occludes itself.
        assert_eq!(
            dda_voxel_shadow_visibility(&words, [19.5, 10.5, 10.5], [20.5, 10.5, 10.5]),
            1.0
        );
        // Diagonal occlusion resolves too: the (5.5,10.5,10.5)->(15.5,10.5,15.5)
        // ray crosses cell (10,10,12) — idx = 10 + 64*(12 + 64*10) = 41738.
        words.fill(0);
        let idx2 = 41738usize;
        words[idx2 >> 5] |= 1u32 << (idx2 & 31);
        assert_eq!(
            dda_voxel_shadow_visibility(&words, [5.5, 10.5, 10.5], [15.5, 10.5, 15.5]),
            0.0
        );

        // Fail-open cases: degenerate, non-finite, outside the volume, and
        // beyond the 16-step budget all return 1.0.
        words.fill(0);
        assert_eq!(dda_voxel_shadow_visibility(&words, from, from), 1.0);
        assert_eq!(
            dda_voxel_shadow_visibility(&words, [f32::NAN, 0.0, 0.0], to),
            1.0
        );
        assert_eq!(
            dda_voxel_shadow_visibility(&words, [-5.5, 10.5, 10.5], [-1.5, 10.5, 10.5]),
            1.0
        );
        assert_eq!(
            dda_voxel_shadow_visibility(&words, from, [200.5, 10.5, 10.5]),
            1.0,
            "a ray longer than the step budget must fail open"
        );
        // Missing words read as air.
        assert_eq!(dda_voxel_shadow_visibility(&[], from, to), 1.0);
    }

    /// The WGSL twins exist, stay inside their own consts, and carry the
    /// same step cap / bit layout as the CPU reference.
    #[test]
    fn wgsl_optics_blocks_carry_the_cpu_contract() {
        for (name, src) in [
            ("optics", MEGU_ENHANCED_OPTICS_WGSL),
            ("voxel_shadow", VOXEL_POINT_SHADOW_WGSL),
        ] {
            assert!(!src.trim().is_empty(), "{name} block is empty");
        }
        // Tier-neutral by contract: the optics block names no preset and
        // gates purely on the caller's `env.tone.x` lane.
        assert!(MEGU_ENHANCED_OPTICS_WGSL.contains("enhanced tier"));
        assert!(MEGU_ENHANCED_OPTICS_WGSL.contains("fn foliage_backlit_sss"));
        assert!(MEGU_ENHANCED_OPTICS_WGSL.contains("fn water_wave_normal"));
        assert!(MEGU_ENHANCED_OPTICS_WGSL.contains("fn water_caustics_intensity"));
        assert!(MEGU_ENHANCED_OPTICS_WGSL.contains("fn wet_surface_specular"));
        assert!(MEGU_ENHANCED_OPTICS_WGSL.contains("fn hemisphere_sky_bounce"));
        assert!(VOXEL_POINT_SHADOW_WGSL.contains("fn dda_voxel_shadow_visibility"));
        assert!(VOXEL_POINT_SHADOW_WGSL.contains("MAX_STEPS: u32 = 16u"));
        assert!(VOXEL_POINT_SHADOW_WGSL.contains("idx >> 5u"));
        assert!(VOXEL_POINT_SHADOW_WGSL.contains("idx & 31u"));
        // The voxel-DDA WGSL must not drag in the opaque-shadow-map lane.
        assert!(!VOXEL_POINT_SHADOW_WGSL.contains("shadow_map"));
    }

    /// The comfort/cloud-shadow helpers exist once, as one literal, and the
    /// lit module splices that literal instead of repeating it. `pow(` stays
    /// out of the shared block so the lit module's single-exponent pin holds,
    /// and the deck curve must be parameterized rather than reading a binding
    /// the composite terrain receiver does not have.
    #[test]
    fn terrain_lighting_block_is_the_only_comfort_and_cloud_copy() {
        let shared = MEGU_TERRAIN_LIGHTING_WGSL;
        assert!(shared.contains("fn comfort_soft_shoulder"));
        assert!(shared.contains("fn cloud_coverage"));
        assert!(shared.contains("fn cloud_shadow_visibility"));
        assert!(
            shared.contains("coverage: f32) -> f32 {"),
            "deck coverage is a parameter, not a binding read"
        );
        assert!(
            !shared.contains("shadow."),
            "the shared block cannot touch a receiver's binding"
        );
        assert!(!shared.contains("pow("), "no exponent in the shared block");
        assert!(MEGU_TERRAIN_LIT_WGSL.contains(shared.trim()));
        // Exactly one definition in the composed lit module: the splice.
        assert_eq!(
            MEGU_TERRAIN_LIT_WGSL
                .matches("fn comfort_soft_shoulder")
                .count(),
            1
        );
        assert_eq!(
            MEGU_TERRAIN_LIT_WGSL
                .matches("fn cloud_shadow_visibility")
                .count(),
            1
        );
    }
}
