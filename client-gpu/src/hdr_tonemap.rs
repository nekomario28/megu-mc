// SPDX-License-Identifier: LGPL-3.0-or-later
//! MeguNatural Next-Gen linear HDR post pipeline (W7-MEGUNATURAL-HDR).
//!
//! Clean-room original WGSL + wgpu runtime (no code ported from any external
//! shader/mod). The pipeline consumes a linear `Rgba16Float` frame and
//! produces display-ready `Rgba8UnormSrgb`:
//!
//! 1. **Log-luminance histogram auto-exposure** — a compute pass bins every
//!    pixel's Rec.709 log2 luminance into [`TONEMAP_HISTOGRAM_BINS`] buckets.
//!    [`compute_target_exposure_from_histogram`] trims the bottom/top 5%
//!    percentiles (pure-black voids and tiny outlier glints never steer the
//!    meter) and averages the surviving log luminance toward
//!    [`MIDDLE_GRAY`]; [`step_adapted_exposure`] then chases that target EV
//!    with asymmetric exponential adaptation — brightening (dark cave -> sky)
//!    uses `adapt_speed_up`, darkening uses the slower `adapt_speed_down`,
//!    matching the human pupil's fast constrict / slow dilate response.
//! 2. **5-level Dual Kawase bloom** — five downsample passes (pass 0 applies a
//!    Karis brightness-weighted average plus a soft-knee luminance threshold
//!    so fireflies cannot shimmer and sub-threshold rock stays dark) followed
//!    by five upsample passes reconstructing a full-res bloom buffer.
//! 3. **Tonemap composite** — linear HDR * exposure + bloom is routed through
//!    AgX or ACES Filmic and written to an sRGB target, or passed through
//!    untouched when [`TonemapMode::VanillaBypass`] (or `hdr_enabled ==
//!    false`) so the vanilla look remains bit-exact.
//!
//! The bypass branch treats the input as display-referred sRGB and decodes it
//! to linear before the write, so the hardware's linear->sRGB encode on the
//! `Rgba8UnormSrgb` target restores the original byte values.

use std::borrow::Cow;

use bytemuck::{Pod, Zeroable};

/// Bloom pyramid depth: downsamples at 1/2, 1/4, 1/8, 1/16 and 1/32 scale,
/// then upsamples back to full resolution.
pub const TONEMAP_BLOOM_MIP_COUNT: usize = 5;

/// Log-luminance histogram resolution.
pub const TONEMAP_HISTOGRAM_BINS: usize = 256;

/// Histogram covers log2(luminance) in `[LOG_LUMINANCE_MIN, LOG_LUMINANCE_MAX)`:
/// ~0.00098 to ~256. Values outside clamp into the edge bins.
pub const LOG_LUMINANCE_MIN: f32 = -10.0;
pub const LOG_LUMINANCE_MAX: f32 = 8.0;

/// Fraction of histogram mass trimmed from each tail before averaging, so a
/// tiny cave skylight or a single specular glint cannot dominate the meter.
pub const HISTOGRAM_TRIM_FRACTION: f32 = 0.05;

/// Scene luminance the auto-exposure aims to place at this linear value.
pub const MIDDLE_GRAY: f32 = 0.18;

/// Hard cap on `bloom_intensity` — keeps bloom from washing out gameplay.
pub const MAX_BLOOM_INTENSITY: f32 = 2.0;

/// Default linear luminance threshold above which bloom begins contributing.
/// Sits above SDR white (`1.0`) with [`BLOOM_KNEE`] so ordinary white blocks
/// (snow, quartz, clouds in `0.75..=1.0`) never halo while HDR emissives bloom.
const DEFAULT_BLOOM_THRESHOLD: f32 = 1.20;

/// Soft-knee half-width fed to the bloom threshold (linear luminance units).
/// The threshold ramps with `smoothstep(threshold - knee, threshold + knee)`
/// so sub-threshold SDR surfaces (`<= 1.05` at default) contribute zero.
const BLOOM_KNEE: f32 = 0.15;

/// Linear HDR input format the pipeline samples.
pub const HDR_INPUT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Display-ready sRGB output format the composite renders into.
pub const HDR_OUTPUT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

// ---------------------------------------------------------------------------
// Configuration + CPU auto-exposure
// ---------------------------------------------------------------------------

/// Tonemap operator selected by [`HdrTonemapConfig::mode`]. The WGSL index
/// written into the composite uniform is the declaration order value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TonemapMode {
    /// No tonemap and no exposure: the composite decodes the input as
    /// display-referred sRGB and lets the target re-encode it, so pixels pass
    /// through untouched (the vanilla framebuffer path).
    #[default]
    VanillaBypass = 0,
    /// AgX (Troy Sobotka / Blender-Filament Rec.2020 variant).
    Agx = 1,
    /// ACES Filmic (RRT + ODT fit with ACES AP1 in/out matrices).
    AcesFilmic = 2,
}

impl TonemapMode {
    /// Index stored in `CompositeUniforms.params0.z`.
    pub fn wgsl_index(self) -> f32 {
        self as u32 as f32
    }
}

/// Runtime configuration for [`HdrPostPipeline`]. All fields are sanitized by
/// [`HdrTonemapConfig::normalized`]; `set_config` stores the normalized copy.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HdrTonemapConfig {
    /// Tonemap operator (ignored while `hdr_enabled == false`).
    pub mode: TonemapMode,
    /// Extra exposure in EV stops applied on top of the adapted EV
    /// (`final_exposure = 2^(adapted_ev + exposure_compensation)`).
    pub exposure_compensation: f32,
    /// Lower/upper clamps for the adapted EV (scene exposure range).
    pub min_ev: f32,
    pub max_ev: f32,
    /// Exponential adaptation rate (1/s) when the scene *brightens* — the
    /// dark-adapted -> bright transition (target EV drops below current EV).
    /// Human pupils constrict quickly; default 3.0/s.
    pub adapt_speed_up: f32,
    /// Exponential adaptation rate (1/s) when the scene *darkens* — the
    /// bright -> dark transition. Pupil dilation is slower; default 1.2/s.
    pub adapt_speed_down: f32,
    /// Linear luminance above which bloom begins contributing (soft knee).
    pub bloom_threshold: f32,
    /// Bloom energy added back into the HDR image pre-tonemap, clamped to
    /// [`MAX_BLOOM_INTENSITY`].
    pub bloom_intensity: f32,
    /// Master switch: `false` forces the passthrough composite regardless of
    /// `mode`.
    pub hdr_enabled: bool,
}

impl Default for HdrTonemapConfig {
    fn default() -> Self {
        Self {
            mode: TonemapMode::Agx,
            exposure_compensation: 0.0,
            min_ev: -8.0,
            max_ev: 8.0,
            adapt_speed_up: 3.0,
            adapt_speed_down: 1.2,
            bloom_threshold: DEFAULT_BLOOM_THRESHOLD,
            bloom_intensity: 0.5,
            hdr_enabled: true,
        }
    }
}

impl HdrTonemapConfig {
    /// Clamp every field into its safe range and return the sanitized copy.
    pub fn normalized(&self) -> Self {
        let (min_ev, max_ev) = if self.min_ev <= self.max_ev {
            (self.min_ev, self.max_ev)
        } else {
            (self.max_ev, self.min_ev)
        };
        Self {
            mode: self.mode,
            exposure_compensation: if self.exposure_compensation.is_finite() {
                self.exposure_compensation.clamp(-16.0, 16.0)
            } else {
                0.0
            },
            min_ev: if min_ev.is_finite() { min_ev } else { -8.0 },
            max_ev: if max_ev.is_finite() { max_ev } else { 8.0 },
            adapt_speed_up: if self.adapt_speed_up.is_finite() {
                self.adapt_speed_up.max(0.0)
            } else {
                3.0
            },
            adapt_speed_down: if self.adapt_speed_down.is_finite() {
                self.adapt_speed_down.max(0.0)
            } else {
                1.2
            },
            bloom_threshold: if self.bloom_threshold.is_finite() {
                self.bloom_threshold.max(0.0)
            } else {
                DEFAULT_BLOOM_THRESHOLD
            },
            bloom_intensity: if self.bloom_intensity.is_finite() {
                self.bloom_intensity.clamp(0.0, MAX_BLOOM_INTENSITY)
            } else {
                0.0
            },
            hdr_enabled: self.hdr_enabled,
        }
    }

    /// `true` when the composite should run the full HDR path (histogram,
    /// bloom, tonemap). `false` selects the passthrough branch.
    pub fn hdr_path_active(&self) -> bool {
        self.hdr_enabled && self.mode != TonemapMode::VanillaBypass
    }
}

/// Rec.709 log2 luminance of an RGB triple; black floors at 1e-6 so `log2`
/// never sees zero.
pub fn scene_log_luminance(rgb: [f32; 3]) -> f32 {
    let lum = (rgb[0] * 0.2126 + rgb[1] * 0.7152 + rgb[2] * 0.0722).max(1e-6);
    lum.log2()
}

/// Histogram bucket for a log2 luminance, clamped into `[0, BINS)`.
pub fn histogram_bin(log_luminance: f32) -> usize {
    let t = ((log_luminance - LOG_LUMINANCE_MIN) / (LOG_LUMINANCE_MAX - LOG_LUMINANCE_MIN))
        .clamp(0.0, 1.0);
    (t * (TONEMAP_HISTOGRAM_BINS as f32 - 1.0)).round() as usize
}

/// Representative log2 luminance of a histogram bin center.
pub fn histogram_bin_log_center(bin: usize) -> f32 {
    LOG_LUMINANCE_MIN
        + (bin.min(TONEMAP_HISTOGRAM_BINS - 1) as f32 / (TONEMAP_HISTOGRAM_BINS as f32 - 1.0))
            * (LOG_LUMINANCE_MAX - LOG_LUMINANCE_MIN)
}

/// Target exposure EV from a filled log-luminance histogram.
///
/// Trims [`HISTOGRAM_TRIM_FRACTION`] of the mass from each tail (so pure
/// black voids and single-pixel glints cannot steer the meter — looking at a
/// tiny cave skylight still exposes the skylight while rock stays deep),
/// averages the surviving bins' log luminance, and returns the EV that maps
/// that average to [`MIDDLE_GRAY`]. Returns `None` for an empty/degenerate
/// histogram so callers keep the previous adaptation instead of snapping.
pub fn compute_target_exposure_from_histogram(bins: &[u32]) -> Option<f32> {
    if bins.len() != TONEMAP_HISTOGRAM_BINS {
        return None;
    }
    let total: u64 = bins.iter().map(|&b| u64::from(b)).sum();
    if total == 0 {
        return None;
    }
    let trim = (total as f64 * f64::from(HISTOGRAM_TRIM_FRACTION)) as u64;
    let keep_hi = total.saturating_sub(trim);

    // Walk cumulative mass to find the [trim, total-trim) index window.
    let mut cumulative = 0u64;
    let mut lo = 0usize;
    let mut hi = TONEMAP_HISTOGRAM_BINS - 1;
    for (index, &count) in bins.iter().enumerate() {
        let next = cumulative + u64::from(count);
        if lo == 0 && cumulative < trim && next > trim {
            lo = index;
        }
        if cumulative <= keep_hi && next > keep_hi {
            hi = index;
            break;
        }
        cumulative = next;
    }
    if hi < lo {
        hi = lo;
    }

    let mut weighted = 0.0f64;
    let mut mass = 0.0f64;
    for (index, &count) in bins.iter().enumerate().take(hi + 1).skip(lo) {
        if count == 0 {
            continue;
        }
        let w = f64::from(count);
        weighted += w * f64::from(histogram_bin_log_center(index));
        mass += w;
    }
    if mass <= 0.0 {
        return None;
    }
    let avg_log_lum = (weighted / mass) as f32;
    if !avg_log_lum.is_finite() {
        return None;
    }
    Some(MIDDLE_GRAY.log2() - avg_log_lum)
}

/// Time constant of the low-pass on the histogram meter's target EV.
///
/// `compute_target_exposure_from_histogram` answers *this frame's* trimmed
/// percentile luminance, and that quantity flutters: the trim window's edges
/// move by whole bins whenever a few leaves, a cloud edge or a particle enter
/// the frame, so the raw target steps by a large fraction of an EV between
/// frames. Eye adaptation chasing that raw target is what made MeguNatural
/// shimmer; a fifth of a second still lets a real scene change (a cave mouth,
/// a sunset) arrive at full speed within a dozen frames.
pub const TARGET_EV_SMOOTHING_SECS: f32 = 0.2;

/// Advance the histogram meter's low-passed target EV one frame.
///
/// The step is the frame-rate independent exponential
/// `1 - exp(-dt / TARGET_EV_SMOOTHING_SECS)`, so a frame that took twice as
/// long moves twice as far and the meter reads the same at the same wall time
/// whatever the present rate. Non-finite inputs keep the previous target.
pub fn smooth_target_ev(previous: f32, measured: f32, dt_secs: f32) -> f32 {
    if !measured.is_finite() {
        return previous;
    }
    if !previous.is_finite() {
        return measured;
    }
    let dt = if dt_secs.is_finite() {
        dt_secs.max(0.0)
    } else {
        0.0
    };
    let k = 1.0 - (-dt / TARGET_EV_SMOOTHING_SECS).exp();
    let next = previous + (measured - previous) * k;
    if next.is_finite() {
        next
    } else {
        previous
    }
}

/// Advance the adapted exposure EV one frame.
///
/// `target_ev` below `current_ev` means the scene brightened (the eye leaves
/// a dark cave for the sky), which uses `adapt_speed_up`; the reverse uses
/// `adapt_speed_down`. The step is exponential (`1 - exp(-speed*dt)`), so the
/// approach is frame-rate independent, and the result is clamped to
/// `[min_ev, max_ev]`. Non-finite inputs fall back to the current EV.
pub fn step_adapted_exposure(
    current_ev: f32,
    target_ev: f32,
    dt_secs: f32,
    config: &HdrTonemapConfig,
) -> f32 {
    let config = config.normalized();
    if !current_ev.is_finite() {
        return if target_ev.is_finite() {
            target_ev.clamp(config.min_ev, config.max_ev)
        } else {
            0.0
        };
    }
    let target = if target_ev.is_finite() {
        target_ev
    } else {
        current_ev
    };
    let dt = if dt_secs.is_finite() {
        dt_secs.max(0.0)
    } else {
        0.0
    };
    // Scene brightening (target EV drops) adapts quickly; darkening slowly.
    let speed = if target < current_ev {
        config.adapt_speed_up
    } else {
        config.adapt_speed_down
    };
    let k = 1.0 - (-speed * dt).exp();
    let next = current_ev + (target - current_ev) * k;
    next.clamp(config.min_ev, config.max_ev)
}

/// Final linear exposure multiplier for an adapted EV:
/// `2^(adapted_ev + exposure_compensation)`, hard-clamped to `[2^-24, 2^24]`
/// so a pathological histogram can never produce Inf/NaN in the shader.
pub fn exposure_multiplier(adapted_ev: f32, config: &HdrTonemapConfig) -> f32 {
    let config = config.normalized();
    let ev = (if adapted_ev.is_finite() { adapted_ev } else { 0.0 })
        + config.exposure_compensation;
    2.0f32.powf(ev.clamp(-24.0, 24.0))
}

// ---------------------------------------------------------------------------
// CPU reference mirrors of the WGSL tonemaps (kept in sync for tests)
// ---------------------------------------------------------------------------

fn mat3_vec(m: [[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    // Column-major (`m[col][row]`), matching WGSL `mat3x3<f32>(col0, col1, col2) * v`.
    [
        m[0][0] * v[0] + m[1][0] * v[1] + m[2][0] * v[2],
        m[0][1] * v[0] + m[1][1] * v[1] + m[2][1] * v[2],
        m[0][2] * v[0] + m[1][2] * v[1] + m[2][2] * v[2],
    ]
}

/// ACES Filmic (RRT + ODT fit) — CPU mirror of `aces_filmic` in
/// [`HDR_COMPOSITE_WGSL`]. Input is linear sRGB, output is linear sRGB in
/// `[0, 1]` (the sRGB target performs the display encode).
pub fn aces_filmic_tonemap(rgb: [f32; 3]) -> [f32; 3] {
    // sRGB -> ACES AP1 (D60)
    const ACES_INPUT: [[f32; 3]; 3] = [
        [0.59719, 0.07600, 0.02840],
        [0.35458, 0.90834, 0.13383],
        [0.04823, 0.01566, 0.83777],
    ];
    // ACES AP1 (D60) -> sRGB
    const ACES_OUTPUT: [[f32; 3]; 3] = [
        [1.60475, -0.10208, -0.00327],
        [-0.53108, 1.10813, -0.07276],
        [-0.07367, -0.00605, 1.07602],
    ];
    // The 1/0.6 input scale is part of the ACES RRT+ODT fit convention.
    let v = mat3_vec(ACES_INPUT, rgb.map(|c| c / 0.6));
    let mut fit = [0.0; 3];
    for i in 0..3 {
        // RRTAndODTFit
        let a = v[i] * (v[i] + 0.0245786) - 0.000090537;
        let b = v[i] * (0.983729 * v[i] + 0.432_951) + 0.238081;
        fit[i] = a / b;
    }
    let out = mat3_vec(ACES_OUTPUT, fit);
    [
        out[0].clamp(0.0, 1.0),
        out[1].clamp(0.0, 1.0),
        out[2].clamp(0.0, 1.0),
    ]
}

fn agx_sigmoid(x: [f32; 3]) -> [f32; 3] {
    let mut out = [0.0; 3];
    for i in 0..3 {
        let x2 = x[i] * x[i];
        let x4 = x2 * x2;
        out[i] = 15.5 * x4 * x2 - 40.14 * x4 * x[i] + 31.96 * x4 - 6.868 * x2 * x[i]
            + 0.4298 * x2
            + 0.1191 * x[i]
            - 0.00232;
    }
    out
}

/// AgX — CPU mirror of `agx_tonemap` in [`HDR_COMPOSITE_WGSL`]. Linear sRGB
/// in, linear sRGB out in `[0, 1]`.
pub fn agx_tonemap(rgb: [f32; 3]) -> [f32; 3] {
    const SRGB_TO_REC2020: [[f32; 3]; 3] = [
        [0.6274, 0.0691, 0.0164],
        [0.3293, 0.9195, 0.0880],
        [0.0433, 0.0113, 0.8956],
    ];
    const AGX_INSET: [[f32; 3]; 3] = [
        [0.856_627_17, 0.137_318_97, 0.111_898_21],
        [0.095_121_24, 0.761_242, 0.076_799_415],
        [0.048_251_607, 0.101_439_04, 0.811_302_36],
    ];
    const AGX_OUTSET: [[f32; 3]; 3] = [
        [1.127_100_6, -0.141_329_77, -0.141_329_77],
        [-0.110_606_64, 1.157_823_7, -0.110_606_64],
        [-0.016_493_939, -0.016_493_939, 1.251_936_4],
    ];
    const REC2020_TO_SRGB: [[f32; 3]; 3] = [
        [1.6605, -0.1246, -0.0182],
        [-0.5876, 1.1329, -0.1006],
        [-0.0728, -0.0083, 1.1187],
    ];
    const AGX_MIN_EV: f32 = -12.47393;
    const AGX_MAX_EV: f32 = 4.026069;

    let c = rgb.map(|v| if v.is_finite() { v.max(0.0) } else { 0.0 });
    let mut v = mat3_vec(AGX_INSET, mat3_vec(SRGB_TO_REC2020, c));
    for c in &mut v {
        *c = c.max(1e-10).log2();
        *c = ((*c - AGX_MIN_EV) / (AGX_MAX_EV - AGX_MIN_EV)).clamp(0.0, 1.0);
    }
    let v = agx_sigmoid(v);
    let out = mat3_vec(REC2020_TO_SRGB, mat3_vec(AGX_OUTSET, v));
    [
        out[0].clamp(0.0, 1.0),
        out[1].clamp(0.0, 1.0),
        out[2].clamp(0.0, 1.0),
    ]
}

// ---------------------------------------------------------------------------
// WGSL modules (clean-room original)
// ---------------------------------------------------------------------------

/// Shared fullscreen-triangle vertex stage prepended to every post module:
/// emits clip position and a 0..1 texture coordinate for one `draw(0..3)`.
macro_rules! hdr_module {
    ($fragment:literal) => {
        concat!(
            r#"
struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vertex_index: u32) -> VsOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let ndc = positions[vertex_index];
    var out: VsOut;
    out.position = vec4<f32>(ndc, 0.0, 1.0);
    out.uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    return out;
}
"#,
            $fragment
        )
    };
}

/// Dual Kawase downsample. Four diagonal taps at `params.y` source texels,
/// averaged. `params.x > 0.5` selects the Karis brightness-weighted average
/// (`1/(1 + 0.25*luma)` per tap, normalized) used on pass 0 to suppress
/// firefly shimmer; `params.z`/`params.w` carry the soft-knee luminance
/// threshold applied per tap (0 disables it on deeper levels).
pub const KAWASE_DOWNSAMPLE_WGSL: &str = hdr_module!(r#"
struct KawaseDownUniforms {
    src_size: vec4<f32>,
    dst_size: vec4<f32>,
    params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: KawaseDownUniforms;
@group(0) @binding(1) var tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;

fn hdr_luma(c: vec3<f32>) -> f32 {
    return dot(max(c, vec3<f32>(0.0)), vec3<f32>(0.2126, 0.7152, 0.0722));
}

fn soft_threshold(c: vec4<f32>, threshold: f32, knee: f32) -> vec4<f32> {
    if (threshold <= 0.0) {
        return c;
    }
    let l = hdr_luma(c.rgb);
    let w = smoothstep(threshold - knee, threshold + knee, l);
    return vec4<f32>(c.rgb * w, c.a);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let offset = (vec2<f32>(1.0) / u.src_size.xy) * u.params.y;
    var taps = array<vec4<f32>, 4>(
        soft_threshold(textureSample(tex, samp, in.uv + vec2<f32>(-offset.x, -offset.y)), u.params.z, u.params.w),
        soft_threshold(textureSample(tex, samp, in.uv + vec2<f32>( offset.x, -offset.y)), u.params.z, u.params.w),
        soft_threshold(textureSample(tex, samp, in.uv + vec2<f32>(-offset.x,  offset.y)), u.params.z, u.params.w),
        soft_threshold(textureSample(tex, samp, in.uv + vec2<f32>( offset.x,  offset.y)), u.params.z, u.params.w),
    );
    if (u.params.x > 0.5) {
        // Karis brightness-weighted average: each tap contributes inversely
        // to its luminance so single-pixel fireflies cannot dominate.
        var sum = vec3<f32>(0.0);
        var wsum = 0.0;
        for (var i = 0; i < 4; i = i + 1) {
            let w = 1.0 / (1.0 + hdr_luma(taps[i].rgb) * 0.25);
            sum += taps[i].rgb * w;
            wsum += w;
        }
        return vec4<f32>(sum / max(wsum, 1e-5), 1.0);
    }
    return vec4<f32>(
        (taps[0].rgb + taps[1].rgb + taps[2].rgb + taps[3].rgb) * 0.25,
        1.0,
    );
}
"#);

/// Dual Kawase upsample: four taps of the smaller mip at `params.y` source
/// texels, averaged back up a pyramid level.
pub const KAWASE_UPSAMPLE_WGSL: &str = hdr_module!(r#"
struct KawaseUpUniforms {
    src_size: vec4<f32>,
    dst_size: vec4<f32>,
    params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: KawaseUpUniforms;
@group(0) @binding(1) var tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let offset = (vec2<f32>(1.0) / u.src_size.xy) * u.params.y;
    let sum =
        textureSample(tex, samp, in.uv + vec2<f32>(-offset.x, -offset.y)) +
        textureSample(tex, samp, in.uv + vec2<f32>( offset.x, -offset.y)) +
        textureSample(tex, samp, in.uv + vec2<f32>(-offset.x,  offset.y)) +
        textureSample(tex, samp, in.uv + vec2<f32>( offset.x,  offset.y));
    // Weighted contribution for additive pyramid accumulation (`mip[k] += 0.35 * up(mip[k+1])`),
    // preserving tight near-source halos without flat wide-mip washout.
    return vec4<f32>(sum.rgb * (0.25 * 0.35), 1.0);
}
"#);

/// Composite: `hdr * exposure + bloom * intensity` -> AgX / ACES Filmic ->
/// linear sRGB out (the `Rgba8UnormSrgb` target performs the display encode).
/// `params0.z` selects the operator. The bypass branch (`mode <= 0.5`)
/// treats the input as display-referred sRGB and decodes to linear so the
/// target's encode restores the original values untouched.
pub const HDR_COMPOSITE_WGSL: &str = hdr_module!(r#"
struct CompositeUniforms {
    params0: vec4<f32>,
    params1: vec4<f32>,
    params2: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: CompositeUniforms;
@group(0) @binding(1) var hdr_tex: texture_2d<f32>;
@group(0) @binding(2) var bloom_tex: texture_2d<f32>;
@group(0) @binding(3) var samp: sampler;

fn srgb_to_linear_channel(c: f32) -> f32 {
    if (c <= 0.04045) {
        return c / 12.92;
    }
    return pow((c + 0.055) / 1.055, 2.4);
}

fn aces_rrt_odt(v: vec3<f32>) -> vec3<f32> {
    let a = v * (v + vec3<f32>(0.0245786)) - vec3<f32>(0.000090537);
    let b = v * (vec3<f32>(0.983729) * v + vec3<f32>(0.4329510)) + vec3<f32>(0.238081);
    return a / b;
}

fn aces_filmic(color: vec3<f32>) -> vec3<f32> {
    const ACES_INPUT = mat3x3<f32>(
        vec3<f32>(0.59719, 0.07600, 0.02840),
        vec3<f32>(0.35458, 0.90834, 0.13383),
        vec3<f32>(0.04823, 0.01566, 0.83777),
    );
    const ACES_OUTPUT = mat3x3<f32>(
        vec3<f32>(1.60475, -0.10208, -0.00327),
        vec3<f32>(-0.53108, 1.10813, -0.07276),
        vec3<f32>(-0.07367, -0.00605, 1.07602),
    );
    // The 1/0.6 input scale is part of the ACES RRT+ODT fit convention.
    var v = ACES_INPUT * (color / vec3<f32>(0.6));
    v = aces_rrt_odt(v);
    v = ACES_OUTPUT * v;
    return clamp(v, vec3<f32>(0.0), vec3<f32>(1.0));
}

fn agx_sigmoid(x: vec3<f32>) -> vec3<f32> {
    let x2 = x * x;
    let x4 = x2 * x2;
    return 15.5 * x4 * x2 - 40.14 * x4 * x + 31.96 * x4
        - 6.868 * x2 * x + 0.4298 * x2 + 0.1191 * x - vec3<f32>(0.00232);
}

fn agx_tonemap(color: vec3<f32>) -> vec3<f32> {
    const SRGB_TO_REC2020 = mat3x3<f32>(
        vec3<f32>(0.6274, 0.0691, 0.0164),
        vec3<f32>(0.3293, 0.9195, 0.0880),
        vec3<f32>(0.0433, 0.0113, 0.8956),
    );
    const AGX_INSET = mat3x3<f32>(
        vec3<f32>(0.856627153315983, 0.137318972929847, 0.11189821299995),
        vec3<f32>(0.0951212405381588, 0.761241990602591, 0.0767994186031903),
        vec3<f32>(0.0482516061458583, 0.101439036467562, 0.811302368396859),
    );
    const AGX_OUTSET = mat3x3<f32>(
        vec3<f32>(1.1271005818144368, -0.1413297634984383, -0.14132976349843826),
        vec3<f32>(-0.11060664309660323, 1.157823702216272, -0.11060664309660294),
        vec3<f32>(-0.016493938717834573, -0.016493938717834257, 1.2519364065950405),
    );
    const REC2020_TO_SRGB = mat3x3<f32>(
        vec3<f32>(1.6605, -0.1246, -0.0182),
        vec3<f32>(-0.5876, 1.1329, -0.1006),
        vec3<f32>(-0.0728, -0.0083, 1.1187),
    );
    const AGX_MIN_EV: f32 = -12.47393;
    const AGX_MAX_EV: f32 = 4.026069;

    var v = SRGB_TO_REC2020 * max(color, vec3<f32>(0.0));
    v = AGX_INSET * v;
    v = log2(max(v, vec3<f32>(1e-10)));
    v = clamp((v - vec3<f32>(AGX_MIN_EV)) / (AGX_MAX_EV - AGX_MIN_EV), vec3<f32>(0.0), vec3<f32>(1.0));
    v = agx_sigmoid(v);
    v = AGX_OUTSET * v;
    v = REC2020_TO_SRGB * max(v, vec3<f32>(0.0));
    return clamp(v, vec3<f32>(0.0), vec3<f32>(1.0));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let hdr = textureSample(hdr_tex, samp, in.uv);
    if (u.params0.z <= 0.5) {
        // VanillaBypass: input is display-referred sRGB; decode so the
        // target's linear->sRGB encode restores the original bytes.
        let c = hdr.rgb;
        return vec4<f32>(
            vec3<f32>(
                srgb_to_linear_channel(c.r),
                srgb_to_linear_channel(c.g),
                srgb_to_linear_channel(c.b),
            ),
            hdr.a,
        );
    }
    var color = max(hdr.rgb * u.params0.x, vec3<f32>(0.0));
    color += textureSample(bloom_tex, samp, in.uv).rgb * u.params0.y;
    if (u.params0.z < 1.5) {
        color = agx_tonemap(color);
    } else {
        color = aces_filmic(color);
    }
    return vec4<f32>(clamp(color, vec3<f32>(0.0), vec3<f32>(1.0)), hdr.a);
}
"#);

/// Log-luminance histogram compute pass. One thread per 8x8 tile of the HDR
/// input; each pixel's Rec.709 log2 luminance lands in one of
/// [`TONEMAP_HISTOGRAM_BINS`] atomic counters.
pub const HISTOGRAM_WGSL: &str = r#"
struct HistogramUniforms {
    tex_size: vec4<f32>,
    range: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: HistogramUniforms;
@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var<storage, read_write> bins: array<atomic<u32>>;

@compute @workgroup_size(8, 8, 1)
fn histogram_main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= u32(u.tex_size.x) || id.y >= u32(u.tex_size.y)) {
        return;
    }
    let c = textureLoad(src, vec2<i32>(id.xy), 0).rgb;
    let lum = max(dot(c, vec3<f32>(0.2126, 0.7152, 0.0722)), 1e-6);
    let log_lum = log2(lum);
    let t = clamp(
        (log_lum - u.range.x) / (u.range.y - u.range.x),
        0.0,
        1.0,
    );
    let bin = u32(t * (u.range.z - 1.0) + 0.5);
    atomicAdd(&bins[bin], 1u);
}
"#;

// ---------------------------------------------------------------------------
// Uniform block layouts (must mirror the WGSL structs field-for-field)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct KawaseUniforms {
    src_size: [f32; 4],
    dst_size: [f32; 4],
    params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct CompositeUniforms {
    params0: [f32; 4],
    params1: [f32; 4],
    params2: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct HistogramUniforms {
    tex_size: [f32; 4],
    range: [f32; 4],
}

// Uniform buffer slots: histogram, downsample 0..5, upsample 0..5, composite.
const HISTOGRAM_ZERO_BYTES: [u8; TONEMAP_HISTOGRAM_BINS * 4] = [0; TONEMAP_HISTOGRAM_BINS * 4];
const HIST_UNIFORM: usize = 0;
const DOWN_UNIFORM_BASE: usize = 1;
const UP_UNIFORM_BASE: usize = 1 + TONEMAP_BLOOM_MIP_COUNT;
const COMPOSITE_UNIFORM: usize = 1 + 2 * TONEMAP_BLOOM_MIP_COUNT;
const UNIFORM_COUNT: usize = COMPOSITE_UNIFORM + 1;

// ---------------------------------------------------------------------------
// Static Kawase uniform write cache
// ---------------------------------------------------------------------------

/// Everything the ten dual-Kawase down/up uniforms are a pure function of: the
/// input and output texel sizes, plus the bloom threshold the first downsample
/// pass folds into its Karis average. Nothing else in a frame reaches those
/// bytes — exposure, adapted EV and bloom intensity live in the composite
/// uniform.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct KawaseUniformKey {
    input: (u32, u32),
    output: (u32, u32),
    /// `HdrTonemapConfig::bloom_threshold` in `f32::to_bits` form, so the key
    /// stays `Eq` and two configs with the same threshold never differ.
    bloom_threshold_bits: u32,
}

impl KawaseUniformKey {
    fn new(input: (u32, u32), output: (u32, u32), config: &HdrTonemapConfig) -> Self {
        Self {
            input,
            output,
            bloom_threshold_bits: config.bloom_threshold.to_bits(),
        }
    }
}

/// Write cache for the static Kawase uniforms. The GPU already holds exactly
/// these bytes whenever the key matches, so a steady frame skips all ten
/// `queue.write_buffer` calls instead of re-uploading constants.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct KawaseUniformCache {
    /// Key of the bytes the GPU holds, `None` before the first write.
    written: Option<KawaseUniformKey>,
}

impl KawaseUniformCache {
    /// `true` when the GPU does not already hold `key`'s uniforms — the caller
    /// must rewrite them. The new key is recorded either way, so a steady
    /// frame answers `false` forever after.
    fn needs_write(&mut self, key: KawaseUniformKey) -> bool {
        if self.written == Some(key) {
            return false;
        }
        self.written = Some(key);
        true
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Fail-closed HDR post-pipeline error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HdrTonemapError {
    /// A texture dimension was zero.
    InvalidSize,
    /// The internal bloom targets were missing after [`HdrTonemap::apply`]
    /// rebuilt them. Reported rather than asserted so a driver-side allocation
    /// failure skips one frame instead of taking the client down.
    TargetsMissing,
}

impl std::fmt::Display for HdrTonemapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidSize => write!(f, "hdr tonemap requires nonzero texture dimensions"),
            Self::TargetsMissing => write!(f, "hdr tonemap bloom targets were not built"),
        }
    }
}

impl std::error::Error for HdrTonemapError {}

// ---------------------------------------------------------------------------
// Bloom pyramid targets
// ---------------------------------------------------------------------------

fn mip_size(dim: u32, level: u32) -> u32 {
    (dim >> level).max(1)
}

/// Pyramid textures + views + prebuilt bind groups for the internal bloom
/// passes. Rebuilt only when the working size changes.
struct BloomTargets {
    width: u32,
    height: u32,
    /// Views of the downsampled mips: index k has size `out/(2^(k+1))`,
    /// k in 0..5. The views keep their textures alive.
    mip_views: Vec<wgpu::TextureView>,
    /// View of the full-resolution reconstructed bloom buffer consumed by
    /// the composite.
    bloom_out_view: wgpu::TextureView,
    /// Bind groups for downsample passes 1..5 (pass 0 binds the caller's
    /// input per frame) — stable across frames, rebuilt on resize.
    down_tail_bind_groups: Vec<wgpu::BindGroup>,
    /// Bind groups for all five upsample passes — stable across frames.
    up_bind_groups: Vec<wgpu::BindGroup>,
}

/// Bind groups created per frame because they reference caller-owned views.
struct FrameBindings {
    histogram: wgpu::BindGroup,
    down0: wgpu::BindGroup,
    composite: wgpu::BindGroup,
}

/// Histogram readback pipeline counters — diagnostics and the test seam
/// proving the asynchronous readback actually runs (and how often the
/// in-flight throttle skips a submit).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HistogramReadbackCounters {
    /// Histogram dispatches submitted.
    pub submitted: u64,
    /// Readbacks whose bins landed and fed eye adaptation.
    pub completed: u64,
    /// Readbacks that failed (poll/map error); adaptation holds the last
    /// good bins rather than dropping the frame.
    pub failed: u64,
    /// Frames that skipped a histogram submit because the previous
    /// readback was still in flight — the self-throttle keeping a
    /// backed-up GPU queue from accumulating readback work.
    pub skipped_in_flight: u64,
}

/// The MeguNatural HDR post pipeline. Owns the histogram compute pass, the
/// Dual Kawase bloom pyramid, the tonemap composite, and the temporal
/// eye-adaptation state (`adapted_ev`).
pub struct HdrPostPipeline {
    config: HdrTonemapConfig,
    adapted_ev: f32,
    /// The histogram meter's low-passed target EV — `None` until the first
    /// readback lands, and cleared by [`Self::reset_adaptation`]. The meter
    /// chases this instead of the raw per-frame percentile, so a histogram
    /// trim-window flutter cannot reach the exposure. See
    /// [`smooth_target_ev`].
    target_ev: Option<f32>,
    sampler: wgpu::Sampler,
    kawase_layout: wgpu::BindGroupLayout,
    composite_layout: wgpu::BindGroupLayout,
    histogram_layout: wgpu::BindGroupLayout,
    down_pipeline: wgpu::RenderPipeline,
    up_pipeline: wgpu::RenderPipeline,
    composite_pipeline: wgpu::RenderPipeline,
    histogram_pipeline: wgpu::ComputePipeline,
    uniforms: Vec<wgpu::Buffer>,
    hist_storage: wgpu::Buffer,
    hist_readback: wgpu::Buffer,
    /// At most one `map_async` is ever outstanding on `hist_readback`:
    /// [`Self::submit_histogram`] skips while this is armed, so a
    /// backed-up GPU queue can never accumulate readback work and the
    /// render thread never parks on a drain.
    hist_pending: Option<std::sync::mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>>,
    /// Newest landed histogram bins — always at least one frame old.
    /// Eye adaptation is an exponential smoother, so the lag is
    /// imperceptible; `None` until the first readback lands.
    hist_latest_bins: Option<[u32; TONEMAP_HISTOGRAM_BINS]>,
    hist_counters: HistogramReadbackCounters,
    targets: Option<BloomTargets>,
    /// Which frame shape the ten static Kawase uniforms currently on the GPU
    /// were written for; steady frames skip the rewrite.
    kawase_cache: KawaseUniformCache,
}

impl HdrPostPipeline {
    /// Build the pipeline for [`HDR_INPUT_FORMAT`] -> [`HDR_OUTPUT_FORMAT`].
    /// Pyramid textures are allocated lazily on the first [`Self::apply`].
    pub fn new(
        device: &wgpu::Device,
        config: HdrTonemapConfig,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let config = config.normalized();

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("hdr-tonemap-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });

        let uniform_entry = |binding: u32, stage: wgpu::ShaderStages| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: stage,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let texture_entry = |binding: u32, filterable: bool, stage: wgpu::ShaderStages| {
            wgpu::BindGroupLayoutEntry {
                binding,
                visibility: stage,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }
        };
        let sampler_entry = |binding: u32, stage: wgpu::ShaderStages| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: stage,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        };

        // Kawase (down + up share the same binding shape).
        let kawase_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("hdr-kawase-bind-group-layout"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::FRAGMENT),
                texture_entry(1, true, wgpu::ShaderStages::FRAGMENT),
                sampler_entry(2, wgpu::ShaderStages::FRAGMENT),
            ],
        });
        let kawase_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("hdr-kawase-pipeline-layout"),
                bind_group_layouts: &[Some(&kawase_layout)],
                immediate_size: 0,
            });
        let make_render_pipeline = |label: &str,
                                    source: &'static str,
                                    layout: &wgpu::PipelineLayout,
                                    format: wgpu::TextureFormat,
                                    additive: bool| {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(source)),
            });
            let blend = additive.then_some(wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent::REPLACE,
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: pipeline_cache,
            })
        };
        let down_pipeline = make_render_pipeline(
            "hdr-kawase-downsample",
            KAWASE_DOWNSAMPLE_WGSL,
            &kawase_pipeline_layout,
            HDR_INPUT_FORMAT,
            false,
        );
        let up_pipeline = make_render_pipeline(
            "hdr-kawase-upsample",
            KAWASE_UPSAMPLE_WGSL,
            &kawase_pipeline_layout,
            HDR_INPUT_FORMAT,
            true,
        );

        // Composite layout: uniform + two textures + sampler.
        let composite_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("hdr-composite-bind-group-layout"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::FRAGMENT),
                texture_entry(1, true, wgpu::ShaderStages::FRAGMENT),
                texture_entry(2, true, wgpu::ShaderStages::FRAGMENT),
                sampler_entry(3, wgpu::ShaderStages::FRAGMENT),
            ],
        });
        let composite_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("hdr-composite-pipeline-layout"),
                bind_group_layouts: &[Some(&composite_layout)],
                immediate_size: 0,
            });
        let composite_pipeline = make_render_pipeline(
            "hdr-composite",
            HDR_COMPOSITE_WGSL,
            &composite_pipeline_layout,
            HDR_OUTPUT_FORMAT,
            false,
        );

        // Histogram compute: uniform + non-filterable texture + storage bins.
        let histogram_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("hdr-histogram-bind-group-layout"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::COMPUTE),
                texture_entry(1, false, wgpu::ShaderStages::COMPUTE),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let histogram_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("hdr-histogram-pipeline-layout"),
                bind_group_layouts: &[Some(&histogram_layout)],
                immediate_size: 0,
            });
        let histogram_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("hdr-histogram"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(HISTOGRAM_WGSL)),
        });
        let histogram_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("hdr-histogram"),
                layout: Some(&histogram_pipeline_layout),
                module: &histogram_module,
                entry_point: Some("histogram_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                cache: pipeline_cache,
            });

        // 64-byte uniform buffers cover the largest block (48 bytes).
        let uniforms = (0..UNIFORM_COUNT)
            .map(|_| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("hdr-tonemap-uniform"),
                    size: 64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            })
            .collect();
        let hist_bytes = (TONEMAP_HISTOGRAM_BINS * 4) as u64;
        let hist_storage = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("hdr-histogram-bins"),
            size: hist_bytes,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let hist_readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("hdr-histogram-readback"),
            size: hist_bytes,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Self {
            config,
            adapted_ev: 0.0,
            target_ev: None,
            sampler,
            kawase_layout,
            composite_layout,
            histogram_layout,
            down_pipeline,
            up_pipeline,
            composite_pipeline,
            histogram_pipeline,
            uniforms,
            hist_storage,
            hist_readback,
            hist_pending: None,
            hist_latest_bins: None,
            hist_counters: HistogramReadbackCounters::default(),
            targets: None,
            kawase_cache: KawaseUniformCache::default(),
        }
    }

    /// Replace the runtime config (normalized before storing). The static
    /// Kawase uniforms are keyed on the bloom threshold, so the next
    /// [`Self::apply`] rewrites them only if the normalized threshold moved.
    pub fn set_config(&mut self, config: HdrTonemapConfig) {
        self.config = config.normalized();
    }

    /// The stored (normalized) config.
    pub fn config(&self) -> &HdrTonemapConfig {
        &self.config
    }

    /// Current adapted exposure in EV (for diagnostics/tests).
    pub fn adapted_ev(&self) -> f32 {
        self.adapted_ev
    }

    /// Histogram readback pipeline counters — the test/diagnostic seam
    /// proving the asynchronous readback runs off the frame path.
    pub fn histogram_readback_counters(&self) -> HistogramReadbackCounters {
        self.hist_counters
    }

    /// Reset eye adaptation to 0 EV (e.g. on world/session change). The
    /// newest landed bins are dropped too — they describe the pre-reset
    /// scene and must not steer the fresh meter; an in-flight readback
    /// cannot be cancelled and lands once more before the pipeline
    /// re-converges on the new scene.
    pub fn reset_adaptation(&mut self) {
        self.adapted_ev = 0.0;
        self.target_ev = None;
        self.hist_latest_bins = None;
    }

    /// The histogram meter's low-passed target EV, for diagnostics/tests.
    pub fn smoothed_target_ev(&self) -> Option<f32> {
        self.target_ev
    }

    /// Run histogram -> bloom -> composite over `input`, writing `output`.
    /// `input` must be [`HDR_INPUT_FORMAT`], `output` [`HDR_OUTPUT_FORMAT`].
    /// `dt_secs` drives eye adaptation; pass 0 on the first frame.
    #[allow(clippy::too_many_arguments)]
    pub fn apply(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        input: &wgpu::TextureView,
        input_size: (u32, u32),
        output: &wgpu::TextureView,
        output_size: (u32, u32),
        dt_secs: f32,
    ) -> Result<(), HdrTonemapError> {
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("hdr-tonemap-encoder"),
        });
        let arm_hist = self.encode_into(
            device,
            queue,
            &mut encoder,
            input,
            input_size,
            output,
            output_size,
            dt_secs,
        )?;
        queue.submit([encoder.finish()]);
        if arm_hist {
            self.arm_histogram_readback();
        }
        Ok(())
    }

    /// Encode histogram + bloom + composite passes into the caller's frame
    /// `encoder` without submitting. Returns `true` when the histogram readback
    /// buffer was written in `encoder` and [`Self::arm_histogram_readback`]
    /// must be called immediately after the caller submits `encoder`.
    #[expect(clippy::too_many_arguments)]
    pub fn encode_into(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        input: &wgpu::TextureView,
        input_size: (u32, u32),
        output: &wgpu::TextureView,
        output_size: (u32, u32),
        dt_secs: f32,
    ) -> Result<bool, HdrTonemapError> {
        // Collect the in-flight histogram readback WITHOUT blocking —
        // runs even while the HDR path is off or this call early-returns,
        // so a pending map cannot linger across a preset toggle or an
        // error frame.
        self.service_histogram_readback(device);

        if input_size.0 == 0
            || input_size.1 == 0
            || output_size.0 == 0
            || output_size.1 == 0
        {
            return Err(HdrTonemapError::InvalidSize);
        }
        self.ensure_targets(device, output_size.0, output_size.1);
        let frame = self
            .build_frame_bindings(device, input)
            .ok_or(HdrTonemapError::TargetsMissing)?;

        let mut arm_hist = false;
        if self.config.hdr_path_active() {
            // Eye adaptation consumes the newest LANDED histogram — at
            // least one frame old. The meter is an exponential smoother,
            // so the lag is imperceptible, and the render thread never
            // parks on the full-queue drain the old synchronous readback
            // forced every frame.
            if let Some(bins) = &self.hist_latest_bins {
                if let Some(measured) = compute_target_exposure_from_histogram(bins) {
                    // Low-pass the *target*, not the adapted value: the raw
                    // per-frame percentile flutters by whole histogram bins
                    // (see [`smooth_target_ev`]), and adaptation chasing that
                    // flutter is a per-frame brightness shimmer.
                    let target = match self.target_ev {
                        Some(previous) => smooth_target_ev(previous, measured, dt_secs),
                        // First landed histogram: adopt it outright so a fresh
                        // scene does not fade in from an invented 0 EV.
                        None => measured,
                    };
                    self.target_ev = Some(target);
                    self.adapted_ev =
                        step_adapted_exposure(self.adapted_ev, target, dt_secs, &self.config);
                }
            }
            arm_hist = self.encode_histogram(encoder, queue, &frame.histogram, input_size);
        }

        let exposure = if self.config.hdr_path_active() {
            exposure_multiplier(self.adapted_ev, &self.config)
        } else {
            1.0
        };
        let mode_index = if self.config.hdr_path_active() {
            self.config.mode.wgsl_index()
        } else {
            TonemapMode::VanillaBypass.wgsl_index()
        };

        // The ten dual-Kawase blur uniforms are a pure function of the two
        // sizes and the bloom threshold, so they are written on creation, on a
        // resize and on a bloom-config change only — a steady frame skips all
        // ten `write_buffer` calls. The composite uniform carries the
        // per-frame exposure meter and always uploads.
        let kawase_key = KawaseUniformKey::new(input_size, output_size, &self.config);
        if self.kawase_cache.needs_write(kawase_key) {
            self.write_kawase_uniforms(input_size, output_size, queue);
        }
        self.write_composite_uniform(exposure, mode_index, queue);

        if self.config.hdr_path_active() && self.encode_bloom(encoder, &frame.down0).is_none() {
            return Err(HdrTonemapError::TargetsMissing);
        }
        self.encode_composite(encoder, output, &frame.composite);
        Ok(arm_hist)
    }

    fn ensure_targets(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        if let Some(targets) = &self.targets {
            if targets.width == width && targets.height == height {
                return;
            }
        }
        let usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT;
        let make_tex = |label: &str, w: u32, h: u32| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: HDR_INPUT_FORMAT,
                usage,
                view_formats: &[],
            })
        };
        let mut mip_views = Vec::with_capacity(TONEMAP_BLOOM_MIP_COUNT);
        for level in 1..=TONEMAP_BLOOM_MIP_COUNT as u32 {
            let tex = make_tex(
                "hdr-bloom-mip",
                mip_size(width, level),
                mip_size(height, level),
            );
            mip_views.push(tex.create_view(&wgpu::TextureViewDescriptor::default()));
        }
        let bloom_out = make_tex("hdr-bloom-out", width, height);
        let bloom_out_view = bloom_out.create_view(&wgpu::TextureViewDescriptor::default());

        // Internal-pass bind groups reference only mip views + uniform
        // buffers, so they are built once per resize (uniform *contents* are
        // rewritten through `write_kawase_uniforms` when the size or bloom
        // threshold moves).
        let mut down_tail_bind_groups = Vec::with_capacity(TONEMAP_BLOOM_MIP_COUNT - 1);
        for i in 1..TONEMAP_BLOOM_MIP_COUNT {
            down_tail_bind_groups.push(self.kawase_bind_group(
                device,
                DOWN_UNIFORM_BASE + i,
                &mip_views[i - 1],
            ));
        }
        let mut up_bind_groups = Vec::with_capacity(TONEMAP_BLOOM_MIP_COUNT);
        for i in 0..TONEMAP_BLOOM_MIP_COUNT {
            up_bind_groups.push(self.kawase_bind_group(
                device,
                UP_UNIFORM_BASE + i,
                &mip_views[TONEMAP_BLOOM_MIP_COUNT - 1 - i],
            ));
        }

        self.targets = Some(BloomTargets {
            width,
            height,
            mip_views,
            bloom_out_view,
            down_tail_bind_groups,
            up_bind_groups,
        });
    }

    fn kawase_bind_group(
        &self,
        device: &wgpu::Device,
        uniform_index: usize,
        src_view: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("hdr-kawase-bind-group"),
            layout: &self.kawase_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniforms[uniform_index].as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(src_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        })
    }

    /// Write the histogram uniform; must land before the histogram submit.
    fn write_histogram_uniform(&self, input_size: (u32, u32), queue: &wgpu::Queue) {
        let hist = HistogramUniforms {
            tex_size: [
                input_size.0 as f32,
                input_size.1 as f32,
                0.0,
                0.0,
            ],
            range: [
                LOG_LUMINANCE_MIN,
                LOG_LUMINANCE_MAX,
                TONEMAP_HISTOGRAM_BINS as f32,
                0.0,
            ],
        };
        queue.write_buffer(
            &self.uniforms[HIST_UNIFORM],
            0,
            bytemuck::bytes_of(&hist),
        );
    }

    /// Write the static dual-Kawase bloom uniforms for this frame shape.
    /// Contents depend only on the input/output sizes and the bloom threshold,
    /// so [`Self::apply`] calls this through [`KawaseUniformCache`] — creation,
    /// resize and bloom-config change only. Must land before the main encoder
    /// submit.
    fn write_kawase_uniforms(
        &self,
        input_size: (u32, u32),
        output_size: (u32, u32),
        queue: &wgpu::Queue,
    ) {
        for i in 0..TONEMAP_BLOOM_MIP_COUNT {
            // Downsample pass i: src is input (i==0) or mip i-1; dst is mip i.
            let (src_w, src_h) = if i == 0 {
                input_size
            } else {
                (
                    mip_size(output_size.0, i as u32),
                    mip_size(output_size.1, i as u32),
                )
            };
            let (dst_w, dst_h) = (
                mip_size(output_size.0, (i + 1) as u32),
                mip_size(output_size.1, (i + 1) as u32),
            );
            let down = KawaseUniforms {
                src_size: [src_w as f32, src_h as f32, 0.0, 0.0],
                dst_size: [dst_w as f32, dst_h as f32, 0.0, 0.0],
                params: [
                    if i == 0 { 1.0 } else { 0.0 }, // Karis average on pass 0
                    1.0,                            // offset in source texels
                    if i == 0 {
                        self.config.bloom_threshold
                    } else {
                        0.0
                    },
                    BLOOM_KNEE,
                ],
            };
            queue.write_buffer(
                &self.uniforms[DOWN_UNIFORM_BASE + i],
                0,
                bytemuck::bytes_of(&down),
            );

            // Up pass i reads mips[4-i] and writes mips[3-i] (last -> bloom_out).
            let up_src_level = (TONEMAP_BLOOM_MIP_COUNT - i) as u32; // 5,4,3,2,1
            let (us_w, us_h) = (
                mip_size(output_size.0, up_src_level),
                mip_size(output_size.1, up_src_level),
            );
            let (ud_w, ud_h) = if i + 1 == TONEMAP_BLOOM_MIP_COUNT {
                output_size
            } else {
                (
                    mip_size(output_size.0, up_src_level - 1),
                    mip_size(output_size.1, up_src_level - 1),
                )
            };
            let up = KawaseUniforms {
                src_size: [us_w as f32, us_h as f32, 0.0, 0.0],
                dst_size: [ud_w as f32, ud_h as f32, 0.0, 0.0],
                params: [0.0, 1.0, 0.0, 0.0],
            };
            queue.write_buffer(
                &self.uniforms[UP_UNIFORM_BASE + i],
                0,
                bytemuck::bytes_of(&up),
            );
        }
    }

    /// Write the composite uniform: exposure, bloom intensity and the tonemap
    /// mode. These change every frame (the exposure meter is temporal), so this
    /// one always uploads — it is a single 48-byte write. Must land before the
    /// main encoder submit.
    fn write_composite_uniform(&self, exposure: f32, mode_index: f32, queue: &wgpu::Queue) {
        let composite = CompositeUniforms {
            params0: [exposure, self.config.bloom_intensity, mode_index, 0.0],
            params1: [0.0; 4],
            params2: [0.0; 4],
        };
        queue.write_buffer(
            &self.uniforms[COMPOSITE_UNIFORM],
            0,
            bytemuck::bytes_of(&composite),
        );
    }

    /// Build the per-frame bind groups that reference caller-owned views.
    /// Internal bloom passes reuse the resize-stable groups in `targets`.
    fn build_frame_bindings(
        &self,
        device: &wgpu::Device,
        input: &wgpu::TextureView,
    ) -> Option<FrameBindings> {
        let targets = self.targets.as_ref()?;

        let histogram = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("hdr-histogram-bind-group"),
            layout: &self.histogram_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniforms[HIST_UNIFORM].as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(input),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.hist_storage.as_entire_binding(),
                },
            ],
        });

        let down0 = self.kawase_bind_group(device, DOWN_UNIFORM_BASE, input);

        let composite = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("hdr-composite-bind-group"),
            layout: &self.composite_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniforms[COMPOSITE_UNIFORM].as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(input),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&targets.bloom_out_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });

        Some(FrameBindings {
            histogram,
            down0,
            composite,
        })
    }

    fn encode_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::RenderPipeline,
        dst_view: &wgpu::TextureView,
        bind_group: &wgpu::BindGroup,
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("hdr-tonemap-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: dst_view,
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
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    fn encode_bloom(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        down0: &wgpu::BindGroup,
    ) -> Option<()> {
        let targets = self.targets.as_ref()?;
        // Downsample: pass 0 binds the caller's input; passes 1..5 reuse the
        // resize-stable groups (pass i writes mip i).
        self.encode_pass(
            encoder,
            &self.down_pipeline,
            &targets.mip_views[0],
            down0,
        );
        for i in 1..TONEMAP_BLOOM_MIP_COUNT {
            self.encode_pass(
                encoder,
                &self.down_pipeline,
                &targets.mip_views[i],
                &targets.down_tail_bind_groups[i - 1],
            );
        }
        // Upsample: pass i reads mips[4-i]; intermediate passes additively blend
        // into mips[3-i] so tight near-source halos survive alongside wider mips;
        // the final pass clears and writes into `bloom_out_view`.
        for i in 0..TONEMAP_BLOOM_MIP_COUNT {
            let is_final = i + 1 == TONEMAP_BLOOM_MIP_COUNT;
            let dst: &wgpu::TextureView = if is_final {
                &targets.bloom_out_view
            } else {
                &targets.mip_views[TONEMAP_BLOOM_MIP_COUNT - 2 - i]
            };
            if is_final {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("hdr-bloom-final-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: dst,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&self.up_pipeline);
                pass.set_bind_group(0, &targets.up_bind_groups[i], &[]);
                pass.draw(0..3, 0..1);
            } else {
                self.encode_pass(
                    encoder,
                    &self.up_pipeline,
                    dst,
                    &targets.up_bind_groups[i],
                );
            }
        }
        Some(())
    }

    fn encode_composite(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        output: &wgpu::TextureView,
        composite_bind: &wgpu::BindGroup,
    ) {
        self.encode_pass(encoder, &self.composite_pipeline, output, composite_bind);
    }

    /// Service the in-flight histogram readback without blocking:
    /// `Poll` drives wgpu's map callbacks for already-finished work and
    /// returns immediately; `try_recv` takes the result only when the GPU
    /// already completed the copy. A still-running readback stays pending
    /// and the next frame's pass retries — the render thread never waits.
    fn service_histogram_readback(&mut self, device: &wgpu::Device) {
        let Some(pending) = self.hist_pending.take() else {
            return;
        };
        if device.poll(wgpu::PollType::Poll).is_err() {
            // Device-level failure: the map can never land. Count it and
            // release the slot — the next submit re-arms the pipeline.
            self.hist_counters.failed += 1;
            return;
        }
        match pending.try_recv() {
            Ok(Ok(())) => {
                // The map succeeded, so the buffer IS mapped — the range
                // read is infallible for a full slice; unmap regardless
                // of its outcome to release the buffer for the next
                // submit.
                let bins = self
                    .hist_readback
                    .slice(..)
                    .get_mapped_range()
                    .ok()
                    .map(|mapped| {
                        let mut bins = [0u32; TONEMAP_HISTOGRAM_BINS];
                        for (i, chunk) in mapped.as_chunks::<4>().0.iter().enumerate() {
                            bins[i] = u32::from_le_bytes(*chunk);
                        }
                        bins
                    });
                self.hist_readback.unmap();
                match bins {
                    Some(bins) => {
                        self.hist_latest_bins = Some(bins);
                        self.hist_counters.completed += 1;
                    }
                    None => self.hist_counters.failed += 1,
                }
            }
            Ok(Err(_)) => self.hist_counters.failed += 1,
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.hist_pending = Some(pending);
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.hist_counters.failed += 1;
            }
        }
    }

    /// Submit this frame's histogram dispatch and stage its readback —
    /// WITHOUT waiting. The bins land in `hist_readback`; the `map_async`
    /// result is collected by a later [`Self::service_histogram_readback`]
    /// pass, so eye adaptation runs a frame or more behind the image
    /// instead of parking the render thread on a full queue drain. While
    /// a previous readback is still in flight the submit is skipped
    /// entirely: piling histogram work onto an already-backed-up queue is
    /// exactly the stall this path exists to remove.
    fn encode_histogram(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        queue: &wgpu::Queue,
        histogram_bind: &wgpu::BindGroup,
        input_size: (u32, u32),
    ) -> bool {
        if self.hist_pending.is_some() {
            self.hist_counters.skipped_in_flight += 1;
            return false;
        }
        // Zero the bin counters, dispatch, copy to the readback buffer.
        queue.write_buffer(&self.hist_storage, 0, &HISTOGRAM_ZERO_BYTES);
        self.write_histogram_uniform(input_size, queue);

        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("hdr-histogram-pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.histogram_pipeline);
            pass.set_bind_group(0, histogram_bind, &[]);
            pass.dispatch_workgroups(
                input_size.0.div_ceil(8),
                input_size.1.div_ceil(8),
                1,
            );
        }
        encoder.copy_buffer_to_buffer(
            &self.hist_storage,
            0,
            &self.hist_readback,
            0,
            (TONEMAP_HISTOGRAM_BINS * 4) as u64,
        );
        true
    }

    /// Arm the asynchronous readback map for a histogram copy encoded by
    /// [`Self::encode_into`]; call immediately after submitting that encoder.
    pub fn arm_histogram_readback(&mut self) {
        if self.hist_pending.is_some() {
            return;
        }
        let slice = self.hist_readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
        self.hist_pending = Some(rx);
        self.hist_counters.submitted += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_ev_low_pass_absorbs_histogram_flutter() {
        // One frame of a single-bin target: the filter must not jump to it.
        let first = smooth_target_ev(0.0, 1.0, 1.0 / 60.0);
        assert!(first > 0.0 && first < 0.2, "one frame moved {first} EV");

        // The same wall time in two frames of half the length lands on the same
        // value: the step is exponential in `dt`, not per frame.
        let at_60 = smooth_target_ev(0.0, 1.0, 1.0 / 60.0);
        let at_120 = smooth_target_ev(smooth_target_ev(0.0, 1.0, 1.0 / 120.0), 1.0, 1.0 / 120.0);
        assert!((at_60 - at_120).abs() < 1.0e-5, "{at_60} != {at_120}");

        // A long frame converges on the measurement instead of oscillating.
        let settled = smooth_target_ev(0.0, 1.0, TARGET_EV_SMOOTHING_SECS * 8.0);
        assert!((settled - 1.0).abs() < 1.0e-3, "settled at {settled}");

        // Alternating raw targets (the bin-edge flutter) stay inside a fraction
        // of an EV once settled instead of following the raw series.
        let mut value = 0.0f32;
        let mut seen = Vec::new();
        for frame in 0..120 {
            let measured = if frame % 2 == 0 { 0.75 } else { 1.25 };
            value = smooth_target_ev(value, measured, 1.0 / 60.0);
            if frame >= 60 {
                seen.push(value);
            }
        }
        let spread = seen.iter().cloned().fold(f32::NEG_INFINITY, f32::max)
            - seen.iter().cloned().fold(f32::INFINITY, f32::min);
        assert!(
            spread < 0.05,
            "the flutter must be filtered, spread {spread} EV over {} frames",
            seen.len()
        );
        assert!(
            (value - 1.0).abs() < 0.05,
            "the alternation has to settle on its mean, got {value}"
        );

        // Non-finite measurements keep the previous target.
        assert_eq!(smooth_target_ev(0.5, f32::NAN, 1.0 / 60.0), 0.5);
        assert_eq!(smooth_target_ev(f32::NAN, 0.5, 1.0 / 60.0), 0.5);
    }

    #[test]
    fn default_bloom_threshold_keeps_sdr_white_blocks_halo_free() {
        let cfg = HdrTonemapConfig::default();
        assert!(
            cfg.bloom_threshold - BLOOM_KNEE > 1.0,
            "SDR white (<= 1.0) must sit strictly below threshold - knee: threshold={} knee={}",
            cfg.bloom_threshold,
            BLOOM_KNEE
        );
        let repaired = HdrTonemapConfig {
            bloom_threshold: f32::NAN,
            ..cfg
        }
        .normalized();
        assert_eq!(repaired.bloom_threshold, DEFAULT_BLOOM_THRESHOLD);
    }
}

/// The static dual-Kawase uniforms are the largest block of per-frame
/// `queue.write_buffer` calls in the HDR post chain (ten of them). These tests
/// pin the write-cache contract that lets a steady frame skip all ten.
#[cfg(test)]
mod kawase_uniform_cache_tests {
    use super::*;

    fn key(input: (u32, u32), output: (u32, u32), config: &HdrTonemapConfig) -> KawaseUniformKey {
        KawaseUniformKey::new(input, output, config)
    }

    #[test]
    fn steady_frames_write_the_static_kawase_uniforms_once() {
        let config = HdrTonemapConfig::default();
        let mut cache = KawaseUniformCache::default();
        let frame = key((1920, 1080), (1920, 1080), &config);

        assert!(
            cache.needs_write(frame),
            "the first frame has nothing on the GPU and must upload the ten Kawase uniforms"
        );
        for frame_index in 1..=120 {
            assert!(
                !cache.needs_write(frame),
                "frame {frame_index} at an unchanged size and bloom config must skip the upload"
            );
        }
        assert_eq!(
            cache.written,
            Some(frame),
            "the cache must still describe the bytes the GPU holds"
        );
    }

    #[test]
    fn resize_invalidates_the_kawase_uniform_cache_at_every_size() {
        let config = HdrTonemapConfig::default();
        let mut cache = KawaseUniformCache::default();

        let mut written = 0;
        for (width, height) in [(1280u32, 720u32), (1600, 900), (3840, 2160)] {
            let frame = key((width, height), (width, height), &config);
            assert!(
                cache.needs_write(frame),
                "{width}x{height} must rewrite the size-dependent Kawase uniforms"
            );
            written += 1;
            assert!(
                !cache.needs_write(frame),
                "{width}x{height} must settle after the first write"
            );
        }
        assert_eq!(written, 3, "one write per distinct size");
    }

    #[test]
    fn input_size_and_bloom_change_invalidate_the_kawase_uniform_cache() {
        let config = HdrTonemapConfig::default();
        let mut cache = KawaseUniformCache::default();

        let full = key((1600, 900), (1600, 900), &config);
        assert!(cache.needs_write(full));
        assert!(!cache.needs_write(full));

        // Pass 0 samples the caller's input, so a half-resolution input must
        // rewrite the uniforms even at an unchanged output size.
        let downsampled = key((800, 450), (1600, 900), &config);
        assert!(
            cache.needs_write(downsampled),
            "an input size change must rewrite the Kawase uniforms"
        );
        assert!(!cache.needs_write(downsampled));

        // The first downsample folds the bloom threshold into its Karis
        // average, so a config change must invalidate — and an equal value
        // must not.
        let brighter = HdrTonemapConfig {
            bloom_threshold: config.bloom_threshold + 1.0,
            ..config
        }
        .normalized();
        assert_ne!(brighter.bloom_threshold, config.bloom_threshold);
        let after = key((800, 450), (1600, 900), &brighter);
        assert!(
            cache.needs_write(after),
            "a bloom threshold change must rewrite the Kawase uniforms"
        );
        assert!(!cache.needs_write(after));
    }

    #[test]
    fn bloom_intensity_alone_does_not_invalidate_the_kawase_uniforms() {
        // Bloom intensity lands in the composite uniform, which every frame
        // rewrites, so it must not drag the ten static uniforms along.
        let config = HdrTonemapConfig::default();
        let mut cache = KawaseUniformCache::default();
        let frame = key((640, 360), (640, 360), &config);
        assert!(cache.needs_write(frame));

        let boosted = HdrTonemapConfig {
            bloom_intensity: (config.bloom_intensity * 2.0).min(MAX_BLOOM_INTENSITY),
            ..config
        }
        .normalized();
        assert_ne!(boosted.bloom_intensity, config.bloom_intensity);
        assert!(
            !cache.needs_write(key((640, 360), (640, 360), &boosted)),
            "bloom intensity belongs to the composite uniform, not the Kawase set"
        );
    }
}
