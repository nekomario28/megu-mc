// SPDX-License-Identifier: LGPL-3.0-or-later
//! Raytraced 3D spatial audio and acoustic simulation DSP engine.
//!
//! The engine couples a deterministic voxel raytracer (Amanatides-Woo DDA,
//! Fibonacci-sphere ray bundles, per-material acoustic coefficients) with a
//! real-time binaural signal path (Woodworth ITD, head-shadow ILD, occlusion
//! low-pass, Doppler, underwater muffle) plus an early-reflection multitap and
//! a Hadamard feedback-delay-network late reverb whose decay times come
//! straight out of the raytraced Sabine/Eyring estimates.
//!
//! Everything here is pure `std` Rust with no wall-clock access and no random
//! state: identical worlds, geometry, and inputs produce bit-identical output.
//! Callers amortize the expensive half themselves — [`SpatialAudioEngine::analyze`]
//! re-traces the scene and is meant to run on sound start or when the listener
//! crosses a cell boundary, while [`SpatialAudioEngine::process`] streams mono
//! PCM (world sounds or decoded `VCR1` voice frames) to stereo every audio
//! callback.
//!
//! Two rules shape the real-time cost of that second half. Spatial parameters
//! — yaw rotation, pan azimuth, tap gains, ear gains, occlusion/air/underwater
//! cutoffs, the delay-line read offset — are resolved once per
//! [`CONTROL_BLOCK_SAMPLES`] control block and linearly interpolated across it,
//! so no trig, `sqrt`, or distance curve runs in the 48 kHz sample loop and a
//! parameter change is a click-free ramp rather than a step. And the shared
//! reverb network is *dormant by shape*: below [`TAIL_SILENCE_DB`] it holds a
//! zero state and [`SharedListenerFdnBus::step_input`] returns zeros without
//! touching the delay lines, so an idle listener costs exactly zero.

use std::collections::{BTreeMap, VecDeque};
use std::f32::consts::PI;
use std::sync::atomic::{AtomicU64, Ordering};

/// Speed of sound in air at sea level (m/s). Minecraft blocks are one metre,
/// so path lengths in blocks convert directly to delay times.
pub const SPEED_OF_SOUND_M_S: f32 = 343.0;
/// Default PCM sample rate for [`SpatialAudioEngine`]; matches the `VCR1`
/// voice pipeline (960-sample frames = 20 ms).
pub const DEFAULT_SAMPLE_RATE: u32 = 48_000;
/// Most occluded direct-path cutoff: a thick stone wall leaves a deep rumble.
pub const OCCLUSION_MIN_CUTOFF_HZ: f32 = 350.0;
/// Clear-line-of-sight direct-path cutoff.
pub const OCCLUSION_MAX_CUTOFF_HZ: f32 = 20_000.0;
/// Hard ceiling on output sample magnitude after the soft limiter.
pub const OUTPUT_LIMIT: f32 = 0.98;
/// Early-reflection capture window: taps beyond 80 ms belong to the tail.
const EARLY_WINDOW_S: f32 = 0.08;
/// Strongest early reflections kept per scene.
const MAX_EARLY_TAPS: usize = 12;
/// Ray march limit; a ray surviving to this distance is "escaped to open sky".
const MAX_RAY_DIST_M: f32 = 80.0;
/// Woodworth spherical-head radius (m). ITD peaks at `r/c * (1 + pi/2)`, about
/// 0.68 ms — the classic ~32-sample interaural delay at 48 kHz.
const HEAD_RADIUS_M: f32 = 0.09;
/// Distance at which [`SpatialAudioEngine`] distance rolloff is unity.
const ROLLOFF_REF_M: f32 = 1.0;
/// Submerged listener muffle corner frequency.
const UNDERWATER_CUTOFF_HZ: f32 = 600.0;
/// Band-split corner between "low" and "mid" reverb energy (Hz).
const BAND_LOW_HZ: f32 = 300.0;
/// Band-split corner between "mid" and "high" reverb energy (Hz).
const BAND_HIGH_HZ: f32 = 4_000.0;
/// Golden angle `pi * (3 - sqrt(5))` for the deterministic Fibonacci-sphere
/// ray bundle (`f32::sqrt` is not const, so the literal is baked in).
const GOLDEN_ANGLE: f32 = 2.399_963_1;

/// Per-block spatial control cadence, in samples (1.33 ms at 48 kHz).
///
/// Every parameter that used to be recomputed per sample — listener-yaw
/// rotation, pan azimuth, band-weighted tap gains, ear/ILD gains, occlusion,
/// air and underwater cutoffs, the delay-line read offset — is resolved once
/// per control block and linearly interpolated across it. The public
/// `process` entry point slices whatever block the caller hands over onto this
/// cadence, and both production sizes are exact multiples of it (a 128-sample
/// real-time block and a 960-sample `VCR1` frame), so the emitted signal does
/// not depend on how the stream was chunked.
pub const CONTROL_BLOCK_SAMPLES: usize = 64;

/// First-order slew time constant applied to every filter-cutoff target.
///
/// `rate = 1 - exp(-Δt/τ)` glides a cutoff jump across ~6 control blocks,
/// which is what removes the zipper an instant jump leaves. A per-call
/// heuristic cannot do this: it has to saturate for large blocks exactly
/// when the real-time cadence needs it most.
const PARAMETER_SLEW_TAU_S: f32 = 0.015;

/// One-pole smoothing time constant for the delay-line read offset.
///
/// A geometry update can move the geometric delay by dozens of samples at
/// once (teleport, entity position packet, cell-boundary re-analysis).
/// Reading the ring at a discontinuous offset clicks; 8 ms of glide turns
/// that step into an inaudible pitch smear while still tracking a sprinting
/// listener.
const READ_OFFSET_SLEW_TAU_S: f32 = 0.008;

/// Reverb-tail silence floor, in dBFS.
///
/// Below this the wet field is inaudible in any mix (16-bit LSB is ~-90 dB,
/// and the tail is summed under the dry signal), so the shared network may
/// drop to a zero state and stop stepping — a strictly dormant bus.
pub const TAIL_SILENCE_DB: f32 = -72.0;

/// Linear amplitude of [`TAIL_SILENCE_DB`] (`10^(-72/20) ≈ 2.51e-4`).
/// `db_to_linear` takes a gain in dB, so the negative floor is negated.
pub fn tail_silence_linear() -> f32 {
    db_to_linear(-TAIL_SILENCE_DB)
}

/// Samples between FDN dormancy probes: one control block, so the transition
/// is decided on the same cadence every other parameter uses.
const DORMANCY_PROBE_SAMPLES: usize = CONTROL_BLOCK_SAMPLES;

fn sanitize_sample(x: f32) -> f32 {
    if x.is_finite() {
        x.clamp(-8.0, 8.0)
    } else {
        0.0
    }
}

/// Flush non-finite and denormal state so feedback paths can neither poison
/// the mix with NaN nor spend cycles on subnormal arithmetic.
fn guard_state(x: f32) -> f32 {
    if x.is_finite() && x.abs() >= 1e-24 {
        x
    } else {
        0.0
    }
}

/// Soft-clip knee: below this magnitude the limiter is a strict identity —
/// the vast majority of mixed samples never pay for the saturating branch.
const SOFT_CLIP_KNEE: f32 = 0.85;

/// Linear-guarded rational soft clipper. `|x| <= SOFT_CLIP_KNEE` returns `x`
/// bit-exactly; beyond the knee a first-order Padé saturator
/// `knee + h·u/(h + u)` (with `h = OUTPUT_LIMIT - knee`, `u = |x| - knee`)
/// takes over. The rational form is C1-continuous at the knee (both sides
/// have slope 1 there), monotone, and strictly bounded in
/// `(-OUTPUT_LIMIT, OUTPUT_LIMIT)` ⊂ `[-1.0, 1.0]` for any finite input — one
/// reciprocal replaces the transcendental `tanh`.
#[doc(hidden)]
#[inline]
pub fn soft_clip(x: f32) -> f32 {
    let ax = x.abs();
    if ax <= SOFT_CLIP_KNEE {
        x
    } else {
        let head = OUTPUT_LIMIT - SOFT_CLIP_KNEE;
        let u = ax - SOFT_CLIP_KNEE;
        (SOFT_CLIP_KNEE + head * u / (head + u)).copysign(x)
    }
}

fn db_to_linear(db: f32) -> f32 {
    10.0_f32.powf(-db / 20.0)
}

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn norm3(v: [f32; 3]) -> f32 {
    dot3(v, v).sqrt()
}

fn normalize3(v: [f32; 3]) -> [f32; 3] {
    let n = norm3(v);
    if n.is_finite() && n > 1e-9 {
        [v[0] / n, v[1] / n, v[2] / n]
    } else {
        [0.0, 0.0, 1.0]
    }
}

fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

// ---------------------------------------------------------------------------
// Quality tiers
// ---------------------------------------------------------------------------

/// Quality preset controlling ray count, bounce depth, reverb width, and the
/// optional Ultra-only physical extras. `Off` is a hard bypass: no voxel
/// queries, no DSP state touched, bit-exact mono→stereo passthrough.
///
/// Distance attenuation is the one audible property *every* enabled preset
/// changes: vanilla's single linear curve (`Channel.linearAttenuation` →
/// OpenAL `AL_LINEAR_DISTANCE`, i.e. `clamp(1 - d / range, 0, 1)`, rendered by
/// [`vanilla_spatial_gains`]) is replaced with an inverse-distance ×
/// linear-range product (see `SpatialAudioEngine::update_geometry`). An enabled
/// preset is therefore **not** vanilla audio and must stay behind an explicit
/// opt-in; `Off` is the parity path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SpatialAudioPreset {
    /// Zero raycasts and bit-exact passthrough — for minimal clients and to
    /// A/B against the unprocessed mix.
    Off,
    /// 16 rays × 2 bounces, 4-channel FDN, occlusion LP enabled.
    Performance,
    /// 32 rays × 3 bounces, 8-channel Hadamard FDN.
    Realistic,
    /// 64 Fibonacci rays × 4 bounces, 8-channel FDN, edge diffraction probes,
    /// and distance air absorption.
    Ultra,
}

impl SpatialAudioPreset {
    /// Fibonacci-sphere rays traced per [`AcousticTracer::compute_scene`].
    pub const fn ray_count(self) -> usize {
        match self {
            Self::Off => 0,
            Self::Performance => 16,
            Self::Realistic => 32,
            Self::Ultra => 64,
        }
    }

    /// Specular/diffuse bounces each ray may survive.
    pub const fn max_bounces(self) -> u32 {
        match self {
            Self::Off => 0,
            Self::Performance => 2,
            Self::Realistic => 3,
            Self::Ultra => 4,
        }
    }

    /// Feedback delay network channel count.
    pub const fn fdn_channels(self) -> usize {
        match self {
            Self::Off | Self::Performance => 4,
            Self::Realistic | Self::Ultra => 8,
        }
    }

    /// `true` on Ultra: orthogonal doorway/corner probes let occluded sources
    /// wrap around geometry instead of cutting out.
    pub const fn diffraction_enabled(self) -> bool {
        matches!(self, Self::Ultra)
    }

    /// `true` on every enabled preset: ISO-style distance air absorption.
    /// Only `Off` stays bit-exact vanilla.
    pub const fn air_absorption_enabled(self) -> bool {
        self.enabled()
    }

    /// `false` only for [`SpatialAudioPreset::Off`].
    pub const fn enabled(self) -> bool {
        !matches!(self, Self::Off)
    }
}

// ---------------------------------------------------------------------------
// Physical material acoustics
// ---------------------------------------------------------------------------

/// Frequency band of the three-band acoustic model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FreqBand {
    /// ~250 Hz region (below [`BAND_LOW_HZ`]).
    Low,
    /// ~1 kHz region.
    Mid,
    /// ~6 kHz region (above [`BAND_HIGH_HZ`]).
    High,
}

/// Broad acoustic behaviour class a block belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaterialClass {
    /// Open air: rays pass freely and escaping rays end the reverb budget.
    Air,
    /// Stone, deepslate, ores, terracotta, bricks — long bright reverb.
    StoneLike,
    /// Iron/copper/gold/anvil — ultra-low absorption, metallic sheen.
    Metal,
    /// Glass/ice/amethyst — reflective mids and highs, partial transmission.
    Glass,
    /// Planks/logs/bookshelves — warm balanced absorption.
    Wood,
    /// Dirt/grass/sand/gravel/snow — high absorption, dry outdoors.
    Earth,
    /// Wool/carpet/moss/leaves — near-anechoic damping for soundproof rooms.
    SoftAbsorber,
    /// Water/lava — passes rays but muffles high frequencies.
    Liquid,
}

impl MaterialClass {
    /// Stable 1-byte code used by `WorldAcousticSnapshot` histograms so the
    /// mixer and the GUI agree on which families dominate a scene without
    /// re-classifying names.
    pub const fn code(self) -> u8 {
        match self {
            Self::Air => 0,
            Self::StoneLike => 1,
            Self::Metal => 2,
            Self::Glass => 3,
            Self::Wood => 4,
            Self::Earth => 5,
            Self::SoftAbsorber => 6,
            Self::Liquid => 7,
        }
    }

    /// Inverse of [`Self::code`]; out-of-range codes read as `Air` so a
    /// truncated/older snapshot can never misclassify air as a solid.
    pub const fn from_code(code: u8) -> Self {
        match code {
            1 => Self::StoneLike,
            2 => Self::Metal,
            3 => Self::Glass,
            4 => Self::Wood,
            5 => Self::Earth,
            6 => Self::SoftAbsorber,
            7 => Self::Liquid,
            _ => Self::Air,
        }
    }
}

/// Ordered keyword rules mapping normalized block IDs (without namespace or
/// `[properties]`) to their canonical [`MaterialClass`]. Stone-like compound
/// guards run first so names like `bedrock` (`bed`), `sandstone` (`sand`), and
/// `mud_bricks` (`mud`) never fall into softer classes.
const MATERIAL_CLASS_RULES: &[(MaterialClass, &[&str])] = &[
    (
        MaterialClass::StoneLike,
        &[
            "bedrock",
            "sandstone",
            "mud_bricks",
            "terracotta",
            "tuff",
            "calcite",
            "deepslate",
        ],
    ),
    (
        MaterialClass::Liquid,
        &["water", "lava", "bubble_column", "kelp", "seagrass"],
    ),
    (
        MaterialClass::SoftAbsorber,
        &[
            "wool",
            "carpet",
            "moss",
            "hay_block",
            "leaves",
            "sponge",
            "cobweb",
            "vine",
        ],
    ),
    (
        MaterialClass::Glass,
        &["glass", "ice", "amethyst", "pane", "sea_lantern"],
    ),
    (
        MaterialClass::Metal,
        &[
            "iron",
            "copper",
            "gold",
            "anvil",
            "chain",
            "netherite",
            "bell",
            "lantern",
            "cauldron",
            "hopper",
            "minecart",
            "lodestone",
            // Modded metal families: Create's brass, alloy steels, common
            // ore metals. "casing" stays out — andesite_casing is stone.
            "brass",
            "bronze",
            "steel",
            "aluminum",
            "aluminium",
            "platinum",
            "metal",
        ],
    ),
    (
        MaterialClass::Wood,
        &["plank", "log", "stem", "hyphae", "wood", "sign", "door", "trapdoor", "fence"],
    ),
    (
        MaterialClass::Earth,
        &["dirt", "grass", "gravel", "snow", "clay", "mud", "sand"],
    ),
];

fn sound_facts_asset_path() -> Option<std::path::PathBuf> {
    const ARTIFACT: &str = "block_sound_facts_1211.json";
    if let Ok(dir) = std::env::var("MEGU_ASSETS_DIR") {
        if !dir.trim().is_empty() {
            let p = std::path::PathBuf::from(dir).join(ARTIFACT);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    for base in [
        std::path::PathBuf::from("assets"),
        std::path::PathBuf::from("../assets"),
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../assets"),
    ] {
        let p = base.join(ARTIFACT);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(4) {
            let p = ancestor.join("assets").join(ARTIFACT);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn material_class_from_sound_step(step: &str) -> Option<MaterialClass> {
    if step.contains("wood")
        || matches!(
            step,
            "block.ladder.step" | "block.scaffolding.step" | "block.stem.step"
        )
    {
        return Some(MaterialClass::Wood);
    }
    if matches!(
        step,
        "block.wool.step"
            | "block.moss.step"
            | "block.moss_carpet.step"
            | "block.azalea_leaves.step"
            | "block.cherry_leaves.step"
            | "block.vine.step"
            | "block.cobweb.step"
            | "block.sponge.step"
            | "block.wet_sponge.step"
            | "block.honey_block.step"
            | "block.slime_block.step"
    ) {
        return Some(MaterialClass::SoftAbsorber);
    }
    if step.contains("glass") || step.contains("amethyst") {
        return Some(MaterialClass::Glass);
    }
    if step.contains("metal")
        || step.contains("copper")
        || matches!(
            step,
            "block.anvil.step"
                | "block.chain.step"
                | "block.netherite_block.step"
                | "block.lantern.step"
                | "block.lodestone.step"
                | "block.heavy_core.step"
        )
    {
        return Some(MaterialClass::Metal);
    }
    if matches!(
        step,
        "block.gravel.step"
            | "block.sand.step"
            | "block.snow.step"
            | "block.powder_snow.step"
            | "block.mud.step"
            | "block.muddy_mangrove_roots.step"
            | "block.rooted_dirt.step"
            | "block.grass.step"
            | "block.soul_sand.step"
            | "block.soul_soil.step"
            | "block.wart_block.step"
    ) {
        return Some(MaterialClass::Earth);
    }
    None
}

fn parse_acoustic_classes_from_sound_facts(
    text: &str,
) -> std::collections::BTreeMap<String, MaterialClass> {
    let mut out = std::collections::BTreeMap::new();
    let Ok(doc) = megu_core::json::parse_json(text) else {
        return out;
    };
    let Some(groups) = doc
        .get("groups")
        .and_then(megu_core::json::JsonValue::as_array)
    else {
        return out;
    };
    let Some(blocks) = doc
        .get("blocks")
        .and_then(megu_core::json::JsonValue::as_array)
    else {
        return out;
    };
    let group_classes: Vec<Option<MaterialClass>> = groups
        .iter()
        .map(|g| g.get_str("step").and_then(material_class_from_sound_step))
        .collect();
    for entry in blocks {
        let Some(name) = entry.get_str("name") else {
            continue;
        };
        let Some(group_idx) = entry
            .get("group")
            .and_then(megu_core::json::JsonValue::as_u64)
            .and_then(|v| usize::try_from(v).ok())
        else {
            continue;
        };
        if let Some(Some(class)) = group_classes.get(group_idx) {
            out.insert(name.to_owned(), *class);
        }
    }
    out
}

fn vanilla_sound_material_classes() -> &'static std::collections::BTreeMap<String, MaterialClass> {
    static MAP: std::sync::OnceLock<std::collections::BTreeMap<String, MaterialClass>> =
        std::sync::OnceLock::new();
    MAP.get_or_init(|| {
        let Some(path) = sound_facts_asset_path() else {
            return std::collections::BTreeMap::new();
        };
        let Ok(text) = std::fs::read_to_string(path) else {
            return std::collections::BTreeMap::new();
        };
        parse_acoustic_classes_from_sound_facts(&text)
    })
}

fn classify_block_material(short: &str) -> MaterialClass {
    if matches!(short, "air" | "cave_air" | "void_air") {
        return MaterialClass::Air;
    }
    if short.contains("water") || short.contains("lava") {
        return MaterialClass::Liquid;
    }
    if short.contains("leaves") {
        return MaterialClass::SoftAbsorber;
    }
    if let Some(&class) = vanilla_sound_material_classes().get(short) {
        return class;
    }
    for &(class, keys) in MATERIAL_CLASS_RULES {
        if keys.iter().any(|key| short.contains(key)) {
            return class;
        }
    }
    MaterialClass::StoneLike
}

/// Per-material acoustic coefficients. Absorption and scattering follow the
/// Sabine convention (`0.0` = perfectly reflective, `1.0` = perfectly
/// absorptive/diffuse); `transmission_loss_db` is the broadband loss a direct
/// path pays per metre of the material traversed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AcousticMaterial {
    /// Behaviour class this coefficient set describes.
    pub class: MaterialClass,
    /// Sabine absorption around 250 Hz.
    pub absorption_low: f32,
    /// Sabine absorption around 1 kHz.
    pub absorption_mid: f32,
    /// Sabine absorption around 6 kHz.
    pub absorption_high: f32,
    /// Fraction of reflected energy scattered diffusely vs specular.
    pub scattering: f32,
    /// Occlusion loss per block of direct-path traversal (dB).
    pub transmission_loss_db: f32,
}

impl AcousticMaterial {
    /// Open air: no absorption, no occlusion. Escaping rays contribute zero
    /// reverb energy, which is why outdoors never sounds like a cave.
    pub const AIR: Self = Self {
        class: MaterialClass::Air,
        absorption_low: 0.0,
        absorption_mid: 0.0,
        absorption_high: 0.0,
        scattering: 0.0,
        transmission_loss_db: 0.0,
    };

    /// Canonical coefficient set for a [`MaterialClass`].
    pub const fn from_class(class: MaterialClass) -> Self {
        match class {
            MaterialClass::Air => Self::AIR,
            MaterialClass::StoneLike => Self {
                class,
                absorption_low: 0.04,
                absorption_mid: 0.06,
                absorption_high: 0.08,
                scattering: 0.35,
                transmission_loss_db: 12.0,
            },
            MaterialClass::Metal => Self {
                class,
                absorption_low: 0.05,
                absorption_mid: 0.04,
                absorption_high: 0.03,
                scattering: 0.50,
                transmission_loss_db: 14.0,
            },
            MaterialClass::Glass => Self {
                class,
                absorption_low: 0.18,
                absorption_mid: 0.06,
                absorption_high: 0.04,
                scattering: 0.15,
                transmission_loss_db: 8.0,
            },
            MaterialClass::Wood => Self {
                class,
                absorption_low: 0.18,
                absorption_mid: 0.22,
                absorption_high: 0.30,
                scattering: 0.30,
                transmission_loss_db: 7.0,
            },
            MaterialClass::Earth => Self {
                class,
                absorption_low: 0.45,
                absorption_mid: 0.60,
                absorption_high: 0.70,
                scattering: 0.60,
                transmission_loss_db: 9.0,
            },
            MaterialClass::SoftAbsorber => Self {
                class,
                absorption_low: 0.75,
                absorption_mid: 0.88,
                absorption_high: 0.92,
                scattering: 0.70,
                transmission_loss_db: 16.0,
            },
            MaterialClass::Liquid => Self {
                class,
                absorption_low: 0.08,
                absorption_mid: 0.12,
                absorption_high: 0.50,
                scattering: 0.10,
                transmission_loss_db: 1.0,
            },
        }
    }

    /// Map a Minecraft block id (`"minecraft:stone"`, `"stone"`, optionally
    /// with `[properties]`) to its acoustic material by keyword family.
    /// Unknown solid blocks default to [`MaterialClass::StoneLike`], matching
    /// the most common voxel in a cave.
    pub fn from_block_name(name: &str) -> Self {
        let short = name.rsplit(':').next().unwrap_or(name);
        let short = short.split('[').next().unwrap_or(short);
        Self::from_class(classify_block_material(short))
    }

    /// Absorption coefficient in one [`FreqBand`].
    pub fn absorption(&self, band: FreqBand) -> f32 {
        match band {
            FreqBand::Low => self.absorption_low,
            FreqBand::Mid => self.absorption_mid,
            FreqBand::High => self.absorption_high,
        }
    }

    /// Mean absorption across the three bands — used for Eyring RT60.
    pub fn mean_absorption(&self) -> f32 {
        (self.absorption_low + self.absorption_mid + self.absorption_high) / 3.0
    }

    /// `true` when the block stops a DDA ray (everything except air/liquid).
    pub fn is_solid(&self) -> bool {
        !matches!(self.class, MaterialClass::Air | MaterialClass::Liquid)
    }
}

// ---------------------------------------------------------------------------
// Next-generation physical acoustics (opt-in; `Off` never reaches this code)
// ---------------------------------------------------------------------------

/// Distance below which the long-range propagation delay stays at the
/// engine's ordinary geometric delay (blocks == metres).
pub const SPEED_OF_SOUND_FREE_RANGE_M: f32 = 24.0;
/// Hard cap on the extra distant-source arrival delay so pathological
/// coordinates can never stall a voice slot.
pub const SPEED_OF_SOUND_DELAY_CAP_S: f32 = 2.5;

/// Extra arrival delay in seconds for a distant source: sound beyond
/// [`SPEED_OF_SOUND_FREE_RANGE_M`] keeps travelling at
/// [`SPEED_OF_SOUND_M_S`] and the result is capped at
/// [`SPEED_OF_SOUND_DELAY_CAP_S`]. Non-finite or nearer distances are zero.
pub fn speed_of_sound_delay_seconds(distance_m: f32) -> f32 {
    if !distance_m.is_finite() || distance_m <= SPEED_OF_SOUND_FREE_RANGE_M {
        return 0.0;
    }
    ((distance_m - SPEED_OF_SOUND_FREE_RANGE_M) / SPEED_OF_SOUND_M_S)
        .min(SPEED_OF_SOUND_DELAY_CAP_S)
}

/// [`speed_of_sound_delay_seconds`] expressed in PCM samples. Fractional
/// samples are preserved — the engine's delay FIFO is sample-granular, so
/// callers round only when they need an integer tap delay.
pub fn speed_of_sound_delay_samples(distance_m: f32, sample_rate: u32) -> f32 {
    speed_of_sound_delay_seconds(distance_m) * sample_rate.max(1) as f32
}

/// Reference-condition air-absorption cutoff anchors: ~18 kHz in the
/// near field, ~2.5 kHz at 100 m and ~700 Hz at 300 m for mid humidity and
/// no snow cover. The curve is a smooth rational distance law (no per-sound
/// table); humidity scales the effective propagation distance and snow
/// absorption applies an additional high-frequency shelf reduction.
pub fn air_absorption_cutoff_hz(
    distance_m: f32,
    humidity: f32,
    snow_acoustic_absorption: f32,
) -> f32 {
    let distance = if distance_m.is_finite() && distance_m > 0.0 {
        distance_m
    } else {
        0.0
    };
    let humidity = if humidity.is_finite() {
        humidity.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let snow = if snow_acoustic_absorption.is_finite() {
        snow_acoustic_absorption.clamp(0.0, 1.0)
    } else {
        0.0
    };
    // Humidity 0.5 is the reference condition baked into the distance
    // anchors; drier air propagates highs farther, humid air muffles sooner.
    let humidity_distance_factor = 0.70 + 0.60 * humidity;
    let effective_distance = distance * humidity_distance_factor;
    let distance_term = effective_distance / 23.4;
    let reference_curve = 18_000.0 / (1.0 + distance_term.powf(1.2586));
    let snow_factor = 1.0 - 0.55 * snow;
    (reference_curve * snow_factor).clamp(250.0, 18_000.0)
}

/// How a positioned sound rolls off with distance. `Standard` keeps the
/// vanilla-bounded path; `LongRange` is for high-energy or mod-declared
/// emitters that should remain audible — with a smooth inverse-distance
/// law and a smooth fade to silence at their own maximum range.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum SoundAcousticClass {
    /// Ordinary sound: vanilla audible range and the engine's standard
    /// distance rolloff apply unchanged.
    #[default]
    Standard,
    /// Long-range emitter. `ref_distance` is the distance where the
    /// inverse rolloff equals one half; `max_range_blocks` is where the
    /// smooth terminal fade reaches zero (`INFINITY` = unbounded fade).
    LongRange {
        /// Audible extent in blocks before the terminal fade completes.
        max_range_blocks: f32,
        /// Inverse-distance reference distance in blocks/metres.
        ref_distance: f32,
    },
}

impl SoundAcousticClass {
    /// Attenuation for `distance_m` under this class — see
    /// [`long_range_attenuation`]. `Standard` returns `1.0` because the
    /// vanilla range law is applied separately by the caller.
    pub fn attenuation(self, distance_m: f32) -> f32 {
        long_range_attenuation(distance_m, self)
    }
}

/// Smooth `0..=1` cubic step used by every fade in this module.
fn smoothstep01(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Long-range distance attenuation for [`SoundAcousticClass::LongRange`]:
/// `1 / (1 + dist / ref_distance)` multiplied by a smoothstep fade that
/// reaches zero at `max_range_blocks`. Invalid ranges fall back to safe
/// defaults; `Standard` is a strict `1.0` passthrough so normal voices keep
/// their vanilla bound.
pub fn long_range_attenuation(distance_m: f32, class: SoundAcousticClass) -> f32 {
    let SoundAcousticClass::LongRange {
        max_range_blocks,
        ref_distance,
    } = class
    else {
        return 1.0;
    };
    let distance = if distance_m.is_finite() && distance_m > 0.0 {
        distance_m
    } else {
        0.0
    };
    let ref_distance = if ref_distance.is_finite() && ref_distance > 0.0 {
        ref_distance
    } else {
        16.0
    };
    let inverse = 1.0 / (1.0 + distance / ref_distance);
    if !max_range_blocks.is_finite() || max_range_blocks <= 0.0 {
        return inverse.clamp(0.0, 1.0);
    }
    // Last 20% of the declared range is the smooth terminal fade.
    let fade_start = max_range_blocks * 0.8;
    if distance <= fade_start {
        return inverse.clamp(0.0, 1.0);
    }
    if distance >= max_range_blocks {
        return 0.0;
    }
    let fade = 1.0 - smoothstep01((distance - fade_start) / (max_range_blocks - fade_start));
    (inverse * fade).clamp(0.0, 1.0)
}

/// One optional terrain/valley reflector probe: distance from the listener
/// to a ridge or cliff face and its compass azimuth. `azimuth_deg` uses the
/// engine convention — `0` faces +Z and positive rotates toward +X.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TerrainEchoProbe {
    /// Listener-to-reflector distance in blocks (useful range 60..=350).
    pub distance_blocks: f32,
    /// Reflector azimuth around the listener in degrees.
    pub azimuth_deg: f32,
}

/// A computed valley slapback tap: a delayed, directional, low-passed copy
/// of the direct sound arriving after bouncing off distant terrain.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TerrainEchoTap {
    /// Delay after the direct arrival, in samples at the engine rate.
    pub delay_samples: u32,
    /// Unit world-space direction from the listener toward the reflector.
    pub direction: [f32; 3],
    /// Linear tap gain before per-ear panning.
    pub gain: f32,
    /// One-pole low-pass corner applied to this tap (Hz).
    pub cutoff_hz: f32,
}

/// Generate up to two valley echo taps from optional surrounding
/// ridge/cliff probes. Only probes 60..=350 blocks away participate; each
/// candidate's delay is the exact extra path length
/// `|source→ridge| + |ridge→listener| - |source→listener|` over the speed of
/// sound, clamped into the 200 ms..=1.2 s slapback window. Longer delays are
/// darker and quieter, and the two strongest survivors are returned in
/// arrival order. No probes (or all out of range) yields an empty list.
pub fn compute_valley_echo_taps(
    listener: [f32; 3],
    source: [f32; 3],
    probes: &[TerrainEchoProbe],
    sample_rate: u32,
) -> Vec<TerrainEchoTap> {
    let direct_distance = norm3(sub3(source, listener));
    if !direct_distance.is_finite() || direct_distance < 1e-6 {
        return Vec::new();
    }
    let fs = sample_rate.max(1) as f32;
    let mut taps: Vec<TerrainEchoTap> = Vec::with_capacity(2);
    for probe in probes {
        if !probe.distance_blocks.is_finite()
            || !(60.0..=350.0).contains(&probe.distance_blocks)
            || !probe.azimuth_deg.is_finite()
        {
            continue;
        }
        let az = probe.azimuth_deg.to_radians();
        let (sin_az, cos_az) = az.sin_cos();
        let ridge_direction = [sin_az, 0.0, cos_az];
        let ridge_point = [
            listener[0] + ridge_direction[0] * probe.distance_blocks,
            listener[1],
            listener[2] + ridge_direction[2] * probe.distance_blocks,
        ];
        let extra_path =
            norm3(sub3(source, ridge_point)) + norm3(sub3(ridge_point, listener)) - direct_distance;
        if !extra_path.is_finite() || extra_path <= 0.05 {
            continue;
        }
        let delay_s = (extra_path / SPEED_OF_SOUND_M_S).clamp(0.2, 1.2);
        let delay_fade = ((1.2 - delay_s) / 1.0).clamp(0.0, 1.0);
        let distance_gain = (60.0 / probe.distance_blocks).sqrt();
        let near_field = (24.0 / (24.0 + direct_distance)).sqrt();
        let gain =
            (0.20 * distance_gain * near_field * (0.25 + 0.75 * delay_fade)).clamp(0.015, 0.20);
        let cutoff_hz = (2_600.0 - 1_400.0 * (delay_s - 0.2)).clamp(900.0, 2_600.0);
        taps.push(TerrainEchoTap {
            delay_samples: (delay_s * fs).round().max(1.0) as u32,
            direction: normalize3(sub3(ridge_point, listener)),
            gain,
            cutoff_hz,
        });
    }
    taps.sort_by(|a, b| {
        b.gain
            .partial_cmp(&a.gain)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    taps.truncate(2);
    taps.sort_by_key(|tap| tap.delay_samples);
    taps
}

/// Environment inputs the next-generation physical models consume. All
/// fields are `0..=1`-ish scalars or plain probe data — no per-sound tables.
#[derive(Clone, Debug, PartialEq)]
pub struct AcousticEnvironment {
    /// Relative humidity `0..=1`; rain/weather should raise it. `0.5` is the
    /// reference condition of [`air_absorption_cutoff_hz`]'s distance anchors.
    pub humidity: f32,
    /// Snow-cover acoustic absorption `0..=1` (from a season signal's
    /// `snow_acoustic_absorption`); snow damps high frequencies in winter.
    pub snow_acoustic_absorption: f32,
    /// Optional surrounding ridge/cliff probes for valley slapback taps.
    pub terrain_probes: Vec<TerrainEchoProbe>,
}

impl Default for AcousticEnvironment {
    fn default() -> Self {
        Self {
            humidity: 0.5,
            snow_acoustic_absorption: 0.0,
            terrain_probes: Vec::new(),
        }
    }
}

/// Blend a direct arrival direction toward a diffracted aperture direction.
/// `blend = 0` returns the direct direction, `blend = 1` the aperture
/// direction, and intermediate values follow the great-circle (slerp) path
/// so headphone lateralization never passes through a degenerate centre.
/// Non-finite or zero-length inputs degrade to the last valid direction.
pub fn reproject_diffracted_direction(
    direct_dir: [f32; 3],
    aperture_dir: [f32; 3],
    blend: f32,
) -> [f32; 3] {
    let direct = normalize3(direct_dir);
    let aperture = normalize3(aperture_dir);
    let t = if blend.is_finite() {
        blend.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if t <= 0.0 {
        return direct;
    }
    if t >= 1.0 {
        return aperture;
    }
    let dot = dot3(direct, aperture).clamp(-1.0, 1.0);
    if dot > 0.9995 {
        return normalize3([
            direct[0] * (1.0 - t) + aperture[0] * t,
            direct[1] * (1.0 - t) + aperture[1] * t,
            direct[2] * (1.0 - t) + aperture[2] * t,
        ]);
    }
    if dot < -0.9995 {
        // Opposite vectors have no unique great circle; pick the yaw-plane
        // perpendicular deterministically instead of collapsing to zero.
        let up = if direct[1].abs() < 0.9 {
            [0.0, 1.0, 0.0]
        } else {
            [1.0, 0.0, 0.0]
        };
        let perp = normalize3(cross3(direct, up));
        let angle = PI * t;
        return normalize3([
            direct[0] * angle.cos() + perp[0] * angle.sin(),
            direct[1] * angle.cos() + perp[1] * angle.sin(),
            direct[2] * angle.cos() + perp[2] * angle.sin(),
        ]);
    }
    let theta = dot.acos();
    let sin_theta = theta.sin();
    let a = ((1.0 - t) * theta).sin() / sin_theta;
    let b = (t * theta).sin() / sin_theta;
    normalize3([
        direct[0] * a + aperture[0] * b,
        direct[1] * a + aperture[1] * b,
        direct[2] * a + aperture[2] * b,
    ])
}

/// O(1) `block_state_id -> AcousticMaterial` table built once when the block
/// registry loads.
///
/// Vanilla block tags (`#minecraft:wool`, `#minecraft:leaves`,
/// `#minecraft:planks`, `#minecraft:impermeable`, `#c:storage_blocks/iron`,
/// `#minecraft:logs`...) resolve to the same keyword families
/// [`AcousticMaterial::from_block_name`] encodes — and the name fallback
/// keeps working for unknown Mod blocks (`create:brass_casing` → Metal,
/// `biomesoplenty:maple_leaves` → SoftAbsorber,
/// `chipped:stained_glass` → Glass). Classification runs once per state at
/// build time, so the DDA raytracer and the snapshot histogram only ever do
/// an indexed read.
#[derive(Clone, Debug, Default)]
pub struct AcousticMaterialLut {
    materials: Vec<AcousticMaterial>,
}

impl AcousticMaterialLut {
    /// Build the table from the per-state registry name slice; `names[i]`
    /// must be the name of state `i` (empty string when unknown).
    pub fn from_state_names(names: &[String]) -> Self {
        Self {
            materials: names
                .iter()
                .map(|n| {
                    if n.is_empty() {
                        // Never-named states (builtin fallback / sparse table)
                        // behave like the dominant solid, matching the legacy
                        // opaque-cube default — never air, which would let
                        // rays pierce real walls.
                        AcousticMaterial::from_class(MaterialClass::StoneLike)
                    } else {
                        AcousticMaterial::from_block_name(n)
                    }
                })
                .collect(),
        }
    }

    /// Single state-name convenience constructor (tests, tiny tables).
    pub fn from_names_iter<'a>(names: impl Iterator<Item = &'a str>) -> Self {
        Self {
            materials: names
                .map(|n| {
                    if n.is_empty() {
                        AcousticMaterial::from_class(MaterialClass::StoneLike)
                    } else {
                        AcousticMaterial::from_block_name(n)
                    }
                })
                .collect(),
        }
    }

    /// Material for `state_id`; out-of-range ids read as StoneLike.
    #[inline]
    pub fn get(&self, state_id: u32) -> AcousticMaterial {
        self.materials
            .get(state_id as usize)
            .copied()
            .unwrap_or_else(|| AcousticMaterial::from_class(MaterialClass::StoneLike))
    }

    /// Number of states the LUT covers.
    pub fn len(&self) -> usize {
        self.materials.len()
    }

    /// `true` when no registry names were supplied.
    pub fn is_empty(&self) -> bool {
        self.materials.is_empty()
    }
}

// ---------------------------------------------------------------------------
// Voxel world interface + dense test/offline grid
// ---------------------------------------------------------------------------

/// Read-only acoustic view of the voxel world. The live client implements
/// this over its section cache; tests use [`DenseVoxelGrid`]. Coordinates are
/// integer block cells; a cell occupies `[x, x+1)` on each axis.
pub trait VoxelAcousticWorld {
    /// Material of the block cell at `(x, y, z)`. Out-of-bounds cells should
    /// report [`AcousticMaterial::AIR`] so rays escaping the loaded region
    /// count as open sky rather than an invisible wall.
    fn acoustic_material(&self, x: i32, y: i32, z: i32) -> AcousticMaterial;

    /// Monotonic world-content epoch used by bounded ray-result caches.
    /// Implementations without mutation tracking may leave this unavailable.
    fn world_mutation_epoch(&self) -> Option<[u64; 4]> {
        None
    }

    /// Content revision for a section; `None` means unloaded or unknown.
    fn section_revision(&self, _cx: i32, _sy: i32, _cz: i32) -> Option<u64> {
        None
    }

    /// Material when every cell in a section is uniform.
    fn uniform_section_material(&self, _cx: i32, _sy: i32, _cz: i32) -> Option<AcousticMaterial> {
        None
    }

    /// `true` when a ray may travel through the cell (air or liquid).
    fn is_ray_open(&self, x: i32, y: i32, z: i32) -> bool {
        !self.acoustic_material(x, y, z).is_solid()
    }

    /// `true` when the whole 16×16×16-cell section `(sx, sy, sz)` — section
    /// coordinates, i.e. `cell.div_euclid(16)` — is uniform air. The DDA
    /// uses this as a second marching level: a ray inside a uniform-air
    /// section warps straight to its exit face instead of querying every
    /// cell. The default `false` keeps every existing implementation on the
    /// exact per-cell march, so adopting it is opt-in only.
    fn is_uniform_air_section(&self, _sx: i32, _sy: i32, _sz: i32) -> bool {
        self.uniform_section_material(_sx, _sy, _sz) == Some(AcousticMaterial::AIR)
    }
}

/// Simple bounds-checked dense voxel store — handy for tests, tools, and the
/// integration seam until the live section cache exposes block ids.
pub struct DenseVoxelGrid {
    origin: [i32; 3],
    sx: usize,
    sy: usize,
    sz: usize,
    cells: Vec<AcousticMaterial>,
}

impl DenseVoxelGrid {
    /// Grid covering `size` cells starting at integer cell `origin`, pre-filled
    /// with `fill`. Everything outside the bounds reports [`AcousticMaterial::AIR`].
    pub fn new(origin: [i32; 3], size: [usize; 3], fill: AcousticMaterial) -> Self {
        let len = size[0].saturating_mul(size[1]).saturating_mul(size[2]);
        Self {
            origin,
            sx: size[0],
            sy: size[1],
            sz: size[2],
            cells: vec![fill; len],
        }
    }

    /// Inclusive-inclusive box size helper: `[usize; 3]` cell extents.
    pub fn size(&self) -> [usize; 3] {
        [self.sx, self.sy, self.sz]
    }

    fn index(&self, x: i32, y: i32, z: i32) -> Option<usize> {
        let (lx, ly, lz) = (
            x.wrapping_sub(self.origin[0]),
            y.wrapping_sub(self.origin[1]),
            z.wrapping_sub(self.origin[2]),
        );
        if lx < 0 || ly < 0 || lz < 0 {
            return None;
        }
        let (ux, uy, uz) = (lx as usize, ly as usize, lz as usize);
        if ux >= self.sx || uy >= self.sy || uz >= self.sz {
            return None;
        }
        Some((uy * self.sz + uz) * self.sx + ux)
    }

    /// Material at a cell, or [`AcousticMaterial::AIR`] outside the grid.
    pub fn get(&self, x: i32, y: i32, z: i32) -> AcousticMaterial {
        self.index(x, y, z)
            .map(|i| self.cells[i])
            .unwrap_or(AcousticMaterial::AIR)
    }

    /// Set one cell; out-of-bounds writes are ignored.
    pub fn set(&mut self, x: i32, y: i32, z: i32, material: AcousticMaterial) {
        if let Some(i) = self.index(x, y, z) {
            self.cells[i] = material;
        }
    }

    /// Set one cell by block id (see [`AcousticMaterial::from_block_name`]).
    pub fn set_named(&mut self, x: i32, y: i32, z: i32, block_name: &str) {
        self.set(x, y, z, AcousticMaterial::from_block_name(block_name));
    }

    /// Fill the inclusive cell box `min..=max` with `material`.
    pub fn fill_box(&mut self, min: [i32; 3], max: [i32; 3], material: AcousticMaterial) {
        for y in min[1]..=max[1] {
            for z in min[2]..=max[2] {
                for x in min[0]..=max[0] {
                    self.set(x, y, z, material);
                }
            }
        }
    }

    /// Fill an inclusive cell box by block id.
    pub fn fill_box_named(&mut self, min: [i32; 3], max: [i32; 3], block_name: &str) {
        self.fill_box(min, max, AcousticMaterial::from_block_name(block_name));
    }
}

impl VoxelAcousticWorld for DenseVoxelGrid {
    fn acoustic_material(&self, x: i32, y: i32, z: i32) -> AcousticMaterial {
        self.get(x, y, z)
    }
}

// ---------------------------------------------------------------------------
// Raycast results, scene description
// ---------------------------------------------------------------------------

/// What happened to one cast ray: either it struck a solid block face or it
/// reached [`MAX_RAY_DIST_M`] in open cells and is counted as escaped sky.
enum CastResult {
    Hit {
        dist: f32,
        point: [f32; 3],
        normal: [f32; 3],
        material: AcousticMaterial,
        liquid_high_loss: f32,
    },
    Escaped,
}

/// Direct-path (listener ↔ source) occlusion summary.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OcclusionInfo {
    /// Effective transmission loss in dB after the best diffraction detour
    /// (equal to the raw loss when no detour helps).
    pub transmission_loss_db: f32,
    /// Raw straight-line loss before diffraction probes ran.
    pub direct_loss_db: f32,
    /// Frequency-dependent low-pass to apply to the direct path (Hz).
    pub cutoff_hz: f32,
    /// `true` when a bent path materially beat the straight-line path.
    pub diffracted: bool,
    /// `true` when even the best detour leaves >= 60 dB of loss — the direct
    /// voice of the source is effectively gone and only its reverb remains.
    pub blocked: bool,
}

impl OcclusionInfo {
    fn clear() -> Self {
        Self {
            transmission_loss_db: 0.0,
            direct_loss_db: 0.0,
            cutoff_hz: OCCLUSION_MAX_CUTOFF_HZ,
            diffracted: false,
            blocked: false,
        }
    }
}

/// One early-reflection image: a delayed, band-weighted copy arriving from
/// `direction` (unit vector in world space, pointing from the listener toward
/// the apparent reflector).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EarlyReflectionTap {
    /// Arrival delay relative to the direct path, in samples.
    pub delay_samples: u32,
    /// World-space direction the reflection appears to come from.
    pub direction: [f32; 3],
    /// Linear energy in the low band (0..1).
    pub energy_low: f32,
    /// Linear energy in the mid band (0..1).
    pub energy_mid: f32,
    /// Linear energy in the high band (0..1).
    pub energy_high: f32,
}

/// Full raytraced acoustic description of one (source, listener) pairing:
/// early taps, three-band RT60, wet send, openness, and direct occlusion.
#[derive(Clone, Debug)]
pub struct AcousticScene {
    /// Up to [`MAX_EARLY_TAPS`] strongest early reflections, loudest first.
    pub early_reflections: Vec<EarlyReflectionTap>,
    /// Eyring RT60 around 250 Hz (seconds).
    pub rt60_low_s: f32,
    /// Eyring RT60 around 1 kHz (seconds).
    pub rt60_mid_s: f32,
    /// Eyring RT60 around 6 kHz (seconds).
    pub rt60_high_s: f32,
    /// Late-reverb send level `0..=1` derived from confinement and
    /// reflectivity (dry outdoors ≈ 0, live cave ≈ 0.8+).
    pub wet_gain: f32,
    /// Fraction of rays that escaped to open sky (`0..=1`). Outdoors with a
    /// ground plane sits above 0.9; a sealed cave is ~0.
    pub outdoor_openness: f32,
    /// Direct-path occlusion between source and listener.
    pub occlusion: OcclusionInfo,
    /// Rays actually cast — always `preset.ray_count()`, `0` when
    /// [`SpatialAudioPreset::Off`] so tests can prove the bypass is free.
    pub rays_traced: u32,
    /// Unit world-space direction toward the winning diffraction aperture
    /// (doorway/portal/edge detour), when one beat the direct path. `None`
    /// means the direct path is the best arrival or no probe succeeded.
    pub aperture_direction: Option<[f32; 3]>,
    /// `0..=1` amount the perceived arrival direction should blend toward
    /// [`Self::aperture_direction`] — derived from the direct-vs-detour
    /// transmission improvement, never a per-sound constant.
    pub aperture_blend: f32,
}

impl Default for AcousticScene {
    /// Dry open-air scene: zero occlusion, zero reverb, fully open sky.
    fn default() -> Self {
        Self {
            early_reflections: Vec::new(),
            rt60_low_s: 0.0,
            rt60_mid_s: 0.0,
            rt60_high_s: 0.0,
            wet_gain: 0.0,
            outdoor_openness: 1.0,
            occlusion: OcclusionInfo::clear(),
            rays_traced: 0,
            aperture_direction: None,
            aperture_blend: 0.0,
        }
    }
}

/// One [`AcousticSceneCache`] slot.
struct SceneCacheEntry {
    /// World block revision the scene was traced against.
    revision: u64,
    /// Last-access stamp from the cache's monotonic logical clock.
    tick: u64,
    scene: AcousticScene,
}

/// Bounded LRU cache of raytraced [`AcousticScene`]s keyed by 2×2×2 m cell
/// and world block revision. Sound scenes change slowly — a listener pacing
/// inside the same cell re-hears the same room — so each cell pays for the
/// Fibonacci bundle once per world revision instead of once per `analyze`.
/// The clock is a purely logical counter (no `SystemTime`), so cache
/// behaviour is deterministic and replayable.
pub struct AcousticSceneCache {
    capacity: usize,
    clock: u64,
    hits: u64,
    misses: u64,
    map: BTreeMap<[i32; 3], SceneCacheEntry>,
}

impl AcousticSceneCache {
    /// Smallest accepted capacity — below this cells thrash anyway.
    pub const MIN_CAPACITY: usize = 64;
    /// Largest accepted capacity — bounds worst-case RAM per cache.
    pub const MAX_CAPACITY: usize = 256;

    /// Empty cache holding up to `capacity` cells (clamped to
    /// [`Self::MIN_CAPACITY`]..=[`Self::MAX_CAPACITY`]).
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.clamp(Self::MIN_CAPACITY, Self::MAX_CAPACITY),
            clock: 0,
            hits: 0,
            misses: 0,
            map: BTreeMap::new(),
        }
    }

    /// The 2×2×2 m cache cell containing `position`.
    pub fn cell_of(position: [f32; 3]) -> [i32; 3] {
        [
            (position[0] / 2.0).floor() as i32,
            (position[1] / 2.0).floor() as i32,
            (position[2] / 2.0).floor() as i32,
        ]
    }

    /// Configured capacity after clamping.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Cells currently cached.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// `true` when nothing is cached.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Successful lookups so far.
    pub fn hits(&self) -> u64 {
        self.hits
    }

    /// Failed lookups so far.
    pub fn misses(&self) -> u64 {
        self.misses
    }

    /// Look up `cell`; `None` when absent or traced against a different
    /// `world_block_revision` (a revision bump invalidates every stale
    /// entry on sight and on the next insert).
    pub fn get(&mut self, cell: [i32; 3], world_block_revision: u64) -> Option<&AcousticScene> {
        match self.map.get_mut(&cell) {
            Some(entry) if entry.revision == world_block_revision => {
                self.hits += 1;
                self.clock += 1;
                entry.tick = self.clock;
                Some(&entry.scene)
            }
            _ => {
                self.misses += 1;
                None
            }
        }
    }

    /// Cache `scene` for `cell` at `world_block_revision`, dropping every
    /// stale-revision entry and evicting the least-recently-used cell when
    /// full.
    pub fn insert(&mut self, cell: [i32; 3], world_block_revision: u64, scene: AcousticScene) {
        self.map
            .retain(|_, e| e.revision == world_block_revision);
        self.clock += 1;
        let tick = self.clock;
        if self.map.len() >= self.capacity && !self.map.contains_key(&cell) {
            if let Some((&victim, _)) = self
                .map
                .iter()
                .min_by_key(|(_, e)| e.tick)
            {
                self.map.remove(&victim);
            }
        }
        self.map.insert(
            cell,
            SceneCacheEntry {
                revision: world_block_revision,
                tick,
                scene,
            },
        );
    }

    /// Look up `cell`, tracing and caching with `trace` on a miss. The
    /// returned scene is always the one stored for the current revision.
    pub fn get_or_trace(
        &mut self,
        cell: [i32; 3],
        world_block_revision: u64,
        trace: impl FnOnce() -> AcousticScene,
    ) -> &AcousticScene {
        if self.map.get(&cell).is_some_and(|e| e.revision == world_block_revision) {
            // Reuse `get` for the tick/hit bookkeeping.
            return self.get(cell, world_block_revision).expect("checked above");
        }
        self.misses += 1;
        self.insert(cell, world_block_revision, trace());
        &self.map.get(&cell).expect("just inserted").scene
    }
}

// ---------------------------------------------------------------------------
// DDA raytracer
// ---------------------------------------------------------------------------

fn fibonacci_dirs(n: usize) -> Vec<[f32; 3]> {
    let mut dirs = Vec::with_capacity(n);
    for i in 0..n {
        let t = (i as f32 + 0.5) / n as f32;
        let y = 1.0 - 2.0 * t;
        let r = (1.0 - y * y).max(0.0).sqrt();
        let theta = i as f32 * GOLDEN_ANGLE;
        dirs.push([r * theta.cos(), y, r * theta.sin()]);
    }
    dirs
}

/// Deterministic unit vector used to perturb specular reflections by a
/// material's scattering coefficient — a keyed hash of (ray, bounce, face),
/// never RNG, so impulse responses reproduce exactly.
fn scatter_dir(normal: [f32; 3], seed: u32) -> [f32; 3] {
    let mut h = seed.wrapping_mul(0x9E37_79B9).wrapping_add(0x85EB_CA6B);
    h ^= h >> 16;
    h = h.wrapping_mul(0xC2B2_AE35);
    h ^= h >> 16;
    let u = (h & 0xFFFF) as f32 / 65_535.0;
    let v = (h >> 16) as f32 / 65_535.0;
    // Cosine-weighted hemisphere around `normal` via orthonormal basis.
    let r = u.sqrt();
    let theta = 2.0 * PI * v;
    let (tx, ty) = (r * theta.cos(), r * theta.sin());
    let up = if normal[1].abs() < 0.9 {
        [0.0, 1.0, 0.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let tangent = normalize3(cross3(normal, up));
    let bitangent = cross3(normal, tangent);
    normalize3([
        normal[0] * (1.0 - u).max(0.0).sqrt() + tx * tangent[0] + ty * bitangent[0],
        normal[1] * (1.0 - u).max(0.0).sqrt() + tx * tangent[1] + ty * bitangent[1],
        normal[2] * (1.0 - u).max(0.0).sqrt() + tx * tangent[2] + ty * bitangent[2],
    ])
}

/// Geometry of one diffraction probe candidate.
enum Bend {
    /// Single-bend detour through `p1`: enough for thin edges.
    One { p1: [f32; 3] },
    /// Two-bend detour through `p1` → `p2`: the path a portal or doorway
    /// actually takes — out of the direct line on both faces of the slab,
    /// travelling inside the opening between them.
    Two { p1: [f32; 3], p2: [f32; 3] },
}

// One scratch buffer per thread instead of a fresh 450-entry Vec per call:
// occlusion is queried once per audible source per frame.
thread_local! {
    static DIFFRACTION_SCRATCH: std::cell::RefCell<Vec<DiffractionCand>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// A diffraction probe candidate plus its lower bound on penalized loss:
/// the bend tax plus the detour penalty, before any traversal loss is known.
struct DiffractionCand {
    bend: Bend,
    /// `4.0 + 0.5·detour` (one bend) or `8.0 + 0.5·detour` (two bends) — the
    /// loss this path pays even if every leg crosses open air.
    lower_bound: f32,
    /// `(bent_len - seg_len).max(0)` — folded into the candidate loss.
    detour: f32,
}

/// Stateless DDA raytracer over a [`VoxelAcousticWorld`]. One tracer serves as
/// many `compute_scene` calls as needed; all cost is in the casts.
pub struct AcousticTracer<'w> {
    world: &'w dyn VoxelAcousticWorld,
    preset: SpatialAudioPreset,
    /// Telemetry: how many 16³ uniform-air sections the macro-DDA warped
    /// through instead of stepping cell by cell.
    macro_dda_skips: AtomicU64,
    /// Telemetry: `segment_loss_db` rays cast by the diffraction prober
    /// (excludes the initial straight-line cast).
    diffraction_rays_cast: AtomicU64,
}

impl<'w> AcousticTracer<'w> {
    /// Tracer bound to `world` casting at `preset` quality.
    pub fn new(world: &'w dyn VoxelAcousticWorld, preset: SpatialAudioPreset) -> Self {
        Self {
            world,
            preset,
            macro_dda_skips: AtomicU64::new(0),
            diffraction_rays_cast: AtomicU64::new(0),
        }
    }

    /// Uniform-air 16³ sections skipped by the two-level DDA so far.
    pub fn macro_dda_skips(&self) -> u64 {
        self.macro_dda_skips.load(Ordering::Relaxed)
    }

    /// Rays the diffraction prober has cast so far (branch-and-bound prunes
    /// candidates before they cost a ray; the count proves it).
    pub fn diffraction_rays_cast(&self) -> u64 {
        self.diffraction_rays_cast.load(Ordering::Relaxed)
    }

    /// Count one diffraction probe ray.
    #[inline]
    fn count_diffraction_ray(&self) {
        self.diffraction_rays_cast.fetch_add(1, Ordering::Relaxed);
    }

    /// Two-level DDA warp: when the cell `voxel` was just stepped into sits
    /// inside a 16³ section the world reports as uniform air, every remaining
    /// in-section cell is a guaranteed no-op. Rewind `voxel`/`t_max` to the
    /// bit-identical state the naive march would hold just before the
    /// section-exit crossing and return that crossing's parametric distance;
    /// `None` when the current section is not uniform air.
    ///
    /// Exactness: each axis's `t_max` only ever advances by `+= inv[a]`, so
    /// replaying the same additions in the same order reproduces the naive
    /// accumulator bitwise — including tie ordering, which keeps the loop's
    /// lowest-index argmin picking the same exit crossing and therefore the
    /// same hit cell, distance, and normal.
    fn section_warp(
        &self,
        step: [i32; 3],
        inv: [f32; 3],
        voxel: &mut [i32; 3],
        t_max: &mut [f32; 3],
    ) -> Option<f32> {
        let sec = [voxel[0] >> 4, voxel[1] >> 4, voxel[2] >> 4];
        if !self
            .world
            .is_uniform_air_section(sec[0], sec[1], sec[2])
        {
            return None;
        }
        self.macro_dda_skips.fetch_add(1, Ordering::Relaxed);

        // Per-axis accumulated distance to the crossing that leaves the
        // section: last inside cell on `a`, then `remaining` more `+= inv`
        // from the current pending distance.
        let mut exit_dist = [f32::INFINITY; 3];
        let mut last_in = [0_i32; 3];
        for a in 0..3 {
            last_in[a] = if step[a] > 0 {
                (sec[a] + 1) * 16 - 1
            } else {
                sec[a] * 16
            };
            if inv[a].is_finite() {
                let mut d = t_max[a];
                let interior = (last_in[a] - voxel[a]) * step[a];
                for _ in 0..interior {
                    d += inv[a];
                }
                exit_dist[a] = d;
            }
        }
        // Same lowest-index-wins tie order as the march loop.
        let a_star = if exit_dist[0] <= exit_dist[1] && exit_dist[0] <= exit_dist[2] {
            0
        } else if exit_dist[1] <= exit_dist[2] {
            1
        } else {
            2
        };
        let t_star = exit_dist[a_star];
        for a in 0..3 {
            if a == a_star {
                voxel[a] = last_in[a];
                t_max[a] = t_star;
            } else if inv[a].is_finite() {
                // Interior crossings strictly below `t_star` — plus, on lower
                // indices, the exact-tie crossings the naive march resolves
                // before the exit — are replayed with their `+= inv` adds so
                // the pending distances stay bit-identical. Crossings on
                // higher-index ties stay pending; the loop resolves them.
                while t_max[a] < t_star || (t_max[a] == t_star && a < a_star) {
                    t_max[a] += inv[a];
                    voxel[a] += step[a];
                }
            }
        }
        Some(t_star)
    }

    /// Amanatides-Woo DDA from `origin` along unit `dir`, stopping at the
    /// first solid cell or [`MAX_RAY_DIST_M`]. Liquids are traversable but
    /// bleed high-band energy per cell crossed.
    fn cast(&self, origin: [f32; 3], dir: [f32; 3]) -> CastResult {
        let mut voxel = [
            origin[0].floor() as i32,
            origin[1].floor() as i32,
            origin[2].floor() as i32,
        ];
        let step = [
            if dir[0] >= 0.0 { 1 } else { -1 },
            if dir[1] >= 0.0 { 1 } else { -1 },
            if dir[2] >= 0.0 { 1 } else { -1 },
        ];
        let inv = [
            if dir[0].abs() < 1e-9 {
                f32::INFINITY
            } else {
                1.0 / dir[0].abs()
            },
            if dir[1].abs() < 1e-9 {
                f32::INFINITY
            } else {
                1.0 / dir[1].abs()
            },
            if dir[2].abs() < 1e-9 {
                f32::INFINITY
            } else {
                1.0 / dir[2].abs()
            },
        ];
        let mut t_max = [f32::INFINITY; 3];
        for a in 0..3 {
            if inv[a].is_finite() {
                let boundary = if step[a] > 0 {
                    voxel[a] as f32 + 1.0 - origin[a]
                } else {
                    origin[a] - voxel[a] as f32
                };
                t_max[a] = boundary * inv[a];
            }
        }
        let mut liquid_high_loss = 1.0_f32;
        loop {
            let axis = if t_max[0] <= t_max[1] && t_max[0] <= t_max[2] {
                0
            } else if t_max[1] <= t_max[2] {
                1
            } else {
                2
            };
            let t = t_max[axis];
            if t > MAX_RAY_DIST_M {
                return CastResult::Escaped;
            }
            voxel[axis] += step[axis];
            t_max[axis] += inv[axis];
            let mut normal = [0.0_f32; 3];
            normal[axis] = -(step[axis] as f32);
            let material = self.world.acoustic_material(voxel[0], voxel[1], voxel[2]);
            match material.class {
                MaterialClass::Air => {
                    // Macro-DDA: a whole uniform-air section is crossed in
                    // one warp — bit-identical to stepping every cell.
                    if let Some(t_star) =
                        self.section_warp(step, inv, &mut voxel, &mut t_max)
                    {
                        if t_star > MAX_RAY_DIST_M {
                            return CastResult::Escaped;
                        }
                    }
                }
                MaterialClass::Liquid => {
                    // Water carries bass well but eats highs: ~5%/m.
                    liquid_high_loss *= 0.95;
                }
                _ => {
                    return CastResult::Hit {
                        dist: t,
                        point: [
                            origin[0] + dir[0] * t,
                            origin[1] + dir[1] * t,
                            origin[2] + dir[2] * t,
                        ],
                        normal,
                        material,
                        liquid_high_loss,
                    };
                }
            }
        }
    }

    /// Sum of `transmission_loss_db` over every cell the `from → to` segment
    /// enters. Air contributes 0 dB, liquids ~1 dB, solids their rated loss.
    fn segment_loss_db(&self, from: [f32; 3], to: [f32; 3]) -> f32 {
        let delta = sub3(to, from);
        let seg_len = norm3(delta);
        if seg_len < 1e-6 {
            return 0.0;
        }
        let dir = [delta[0] / seg_len, delta[1] / seg_len, delta[2] / seg_len];
        let mut voxel = [
            from[0].floor() as i32,
            from[1].floor() as i32,
            from[2].floor() as i32,
        ];
        let step = [
            if dir[0] >= 0.0 { 1 } else { -1 },
            if dir[1] >= 0.0 { 1 } else { -1 },
            if dir[2] >= 0.0 { 1 } else { -1 },
        ];
        let inv = [
            if dir[0].abs() < 1e-9 {
                f32::INFINITY
            } else {
                1.0 / dir[0].abs()
            },
            if dir[1].abs() < 1e-9 {
                f32::INFINITY
            } else {
                1.0 / dir[1].abs()
            },
            if dir[2].abs() < 1e-9 {
                f32::INFINITY
            } else {
                1.0 / dir[2].abs()
            },
        ];
        let mut t_max = [f32::INFINITY; 3];
        for a in 0..3 {
            if inv[a].is_finite() {
                let boundary = if step[a] > 0 {
                    voxel[a] as f32 + 1.0 - from[a]
                } else {
                    from[a] - voxel[a] as f32
                };
                t_max[a] = boundary * inv[a];
            }
        }
        let mut loss = 0.0_f32;
        // March until we reach the destination cell; each *entered* cell adds
        // its per-block transmission loss once.
        loop {
            let axis = if t_max[0] <= t_max[1] && t_max[0] <= t_max[2] {
                0
            } else if t_max[1] <= t_max[2] {
                1
            } else {
                2
            };
            let t = t_max[axis];
            if t >= seg_len || t > MAX_RAY_DIST_M {
                return loss;
            }
            voxel[axis] += step[axis];
            t_max[axis] += inv[axis];
            loss += self
                .world
                .acoustic_material(voxel[0], voxel[1], voxel[2])
                .transmission_loss_db;
            if loss > 240.0 {
                return loss;
            }
            // Macro-DDA through uniform-air sections: every skipped cell is
            // air (0 dB), so the accumulated loss is bit-identical.
            if let Some(t_star) = self.section_warp(step, inv, &mut voxel, &mut t_max) {
                if t_star >= seg_len || t_star > MAX_RAY_DIST_M {
                    return loss;
                }
            }
        }
    }

    /// Direct-path occlusion between two points, with optional single-bend
    /// diffraction probes (Ultra): orthogonal offsets around the segment
    /// midpoint stand in for doorway/portal openings, and a bent path that
    /// clears the wall beats the straight one by a bending penalty.
    ///
    /// Candidates are explored distance-ordered — lowest geometric lower
    /// bound (bend tax + detour penalty, before any traversal loss) first —
    /// and a candidate whose bound already meets the best loss found is
    /// pruned before it costs a single ray. Once the sorted order reaches a
    /// bound `>= effective`, every remaining candidate is pruned at once.
    /// The traversal-loss arithmetic and early-out tests are unchanged, so
    /// the result is exactly the exhaustive search's minimum.
    fn occlusion_between_inner(
        &self,
        from: [f32; 3],
        to: [f32; 3],
    ) -> (OcclusionInfo, Option<[f32; 3]>, f32) {
        if !self.preset.enabled() {
            return (OcclusionInfo::clear(), None, 0.0);
        }
        let direct = self.segment_loss_db(from, to);
        let mut effective = direct;
        let mut diffracted = false;
        let mut aperture: Option<[f32; 3]> = None;
        let mut aperture_blend = 0.0_f32;
        if self.preset.diffraction_enabled() && direct > 2.0 {
            let seg = sub3(to, from);
            let seg_len = norm3(seg);
            const FRACTIONS: [f32; 5] = [0.35, 0.5, 0.65, 0.8, 0.95];
            const OFFSETS: [f32; 5] = [1.0, 2.0, 3.0, 4.5, 6.0];
            let base_at = |f: f32| {
                [
                    from[0] + seg[0] * f,
                    from[1] + seg[1] * f,
                    from[2] + seg[2] * f,
                ]
            };
            DIFFRACTION_SCRATCH.with(|s| {
            let mut cands = s.borrow_mut();
            cands.clear();
            for &f in &FRACTIONS {
                for &mag in &OFFSETS {
                    for axis in 0..3 {
                        for &sign in &[-1.0_f32, 1.0] {
                            let mut p1 = base_at(f);
                            p1[axis] += sign * mag;
                            let bent_len =
                                norm3(sub3(p1, from)) + norm3(sub3(to, p1));
                            let detour = (bent_len - seg_len).max(0.0);
                            cands.push(DiffractionCand {
                                bend: Bend::One { p1 },
                                lower_bound: 4.0 + 0.5 * detour,
                                detour,
                            });
                        }
                    }
                }
            }
            for (fi, &f1) in FRACTIONS.iter().enumerate() {
                for &f2 in FRACTIONS.iter().skip(fi + 1) {
                    for &mag in &OFFSETS {
                        for axis in 0..3 {
                            for &sign in &[-1.0_f32, 1.0] {
                                let mut p1 = base_at(f1);
                                let mut p2 = base_at(f2);
                                p1[axis] += sign * mag;
                                p2[axis] += sign * mag;
                                let bent_len = norm3(sub3(p1, from))
                                    + norm3(sub3(p2, p1))
                                    + norm3(sub3(to, p2));
                                let detour = (bent_len - seg_len).max(0.0);
                                cands.push(DiffractionCand {
                                    bend: Bend::Two { p1, p2 },
                                    lower_bound: 8.0 + 0.5 * detour,
                                    detour,
                                });
                            }
                        }
                    }
                }
            }
            // Stable sort keeps build order inside equal bounds — fully
            // deterministic.
            cands.sort_by(|a, b| {
                a.lower_bound
                    .partial_cmp(&b.lower_bound)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            for cand in cands.iter() {
                // Sorted ascending: the first bound that already meets the
                // incumbent prunes every candidate after it in one test.
                if cand.lower_bound >= effective {
                    break;
                }
                match cand.bend {
                    Bend::One { p1 } => {
                        self.count_diffraction_ray();
                        let l1 = self.segment_loss_db(from, p1);
                        if l1 >= effective {
                            continue;
                        }
                        self.count_diffraction_ray();
                        let l2 = self.segment_loss_db(p1, to);
                        if l1 + l2 >= effective {
                            continue;
                        }
                        // Diffracted energy pays a ~4 dB bend tax plus mild
                        // extra-path absorption, so a clear doorway still
                        // beats a straight wall and never amplifies.
                        let candidate = l1 + l2 + 4.0 + 0.5 * cand.detour;
                        if candidate < effective {
                            effective = candidate;
                            diffracted = true;
                            aperture = Some(normalize3(sub3(p1, from)));
                            aperture_blend =
                                ((direct - candidate) / direct.max(1.0)).clamp(0.2, 0.85);
                        }
                    }
                    Bend::Two { p1, p2 } => {
                        self.count_diffraction_ray();
                        let l1 = self.segment_loss_db(from, p1);
                        if l1 >= effective {
                            continue;
                        }
                        self.count_diffraction_ray();
                        let l2 = self.segment_loss_db(p1, p2);
                        if l1 + l2 >= effective {
                            continue;
                        }
                        self.count_diffraction_ray();
                        let l3 = self.segment_loss_db(p2, to);
                        if l1 + l2 + l3 >= effective {
                            continue;
                        }
                        let candidate = l1 + l2 + l3 + 8.0 + 0.5 * cand.detour;
                        if candidate < effective {
                            effective = candidate;
                            diffracted = true;
                            let midpoint = [
                                (p1[0] + p2[0]) * 0.5,
                                (p1[1] + p2[1]) * 0.5,
                                (p1[2] + p2[2]) * 0.5,
                            ];
                            aperture = Some(normalize3(sub3(midpoint, from)));
                            aperture_blend =
                                ((direct - candidate) / direct.max(1.0)).clamp(0.2, 0.85);
                        }
                    }
                }
            }
            });
        }
        let cutoff = (OCCLUSION_MAX_CUTOFF_HZ * 2.0_f32.powf(-effective / 15.0))
            .clamp(OCCLUSION_MIN_CUTOFF_HZ, OCCLUSION_MAX_CUTOFF_HZ);
        (
            OcclusionInfo {
                transmission_loss_db: effective,
                direct_loss_db: direct,
                cutoff_hz: cutoff,
                diffracted,
                blocked: effective >= 60.0,
            },
            aperture,
            aperture_blend,
        )
    }

    /// Direct-path occlusion between two points, with optional one-/two-bend
    /// diffraction probes. The returned [`OcclusionInfo`] is identical to
    /// [`Self::occlusion_between_inner`]'s first component; callers that also
    /// need the winning aperture direction use the inner result through
    /// [`Self::compute_scene`].
    pub fn occlusion_between(&self, from: [f32; 3], to: [f32; 3]) -> OcclusionInfo {
        self.occlusion_between_inner(from, to).0
    }

    /// Reference exhaustive diffraction search — the pre-branch-and-bound
    /// enumeration of every one- and two-bend probe in fixed order. Kept as
    /// the executable spec the pruned search is verified against.
    #[doc(hidden)]
    pub fn occlusion_between_exhaustive(
        &self,
        from: [f32; 3],
        to: [f32; 3],
    ) -> OcclusionInfo {
        if !self.preset.enabled() {
            return OcclusionInfo::clear();
        }
        let direct = self.segment_loss_db(from, to);
        let mut effective = direct;
        let mut diffracted = false;
        if self.preset.diffraction_enabled() && direct > 2.0 {
            let seg = sub3(to, from);
            let seg_len = norm3(seg);
            const FRACTIONS: [f32; 5] = [0.35, 0.5, 0.65, 0.8, 0.95];
            const OFFSETS: [f32; 5] = [1.0, 2.0, 3.0, 4.5, 6.0];
            let base_at = |f: f32| {
                [
                    from[0] + seg[0] * f,
                    from[1] + seg[1] * f,
                    from[2] + seg[2] * f,
                ]
            };
            for &f in &FRACTIONS {
                for &mag in &OFFSETS {
                    for axis in 0..3 {
                        for &sign in &[-1.0_f32, 1.0] {
                            let mut probe = base_at(f);
                            probe[axis] += sign * mag;
                            self.count_diffraction_ray();
                            let l1 = self.segment_loss_db(from, probe);
                            if l1 >= effective {
                                continue;
                            }
                            self.count_diffraction_ray();
                            let l2 = self.segment_loss_db(probe, to);
                            if l1 + l2 >= effective {
                                continue;
                            }
                            let bent_len = norm3(sub3(probe, from)) + norm3(sub3(to, probe));
                            let candidate = l1 + l2 + 4.0 + 0.5 * (bent_len - seg_len).max(0.0);
                            if candidate < effective {
                                effective = candidate;
                                diffracted = true;
                            }
                        }
                    }
                }
            }
            for (fi, &f1) in FRACTIONS.iter().enumerate() {
                for &f2 in FRACTIONS.iter().skip(fi + 1) {
                    for &mag in &OFFSETS {
                        for axis in 0..3 {
                            for &sign in &[-1.0_f32, 1.0] {
                                let mut p1 = base_at(f1);
                                let mut p2 = base_at(f2);
                                p1[axis] += sign * mag;
                                p2[axis] += sign * mag;
                                self.count_diffraction_ray();
                                let l1 = self.segment_loss_db(from, p1);
                                if l1 >= effective {
                                    continue;
                                }
                                self.count_diffraction_ray();
                                let l2 = self.segment_loss_db(p1, p2);
                                if l1 + l2 >= effective {
                                    continue;
                                }
                                self.count_diffraction_ray();
                                let l3 = self.segment_loss_db(p2, to);
                                if l1 + l2 + l3 >= effective {
                                    continue;
                                }
                                let bent_len = norm3(sub3(p1, from))
                                    + norm3(sub3(p2, p1))
                                    + norm3(sub3(to, p2));
                                let candidate =
                                    l1 + l2 + l3 + 8.0 + 0.5 * (bent_len - seg_len).max(0.0);
                                if candidate < effective {
                                    effective = candidate;
                                    diffracted = true;
                                }
                            }
                        }
                    }
                }
            }
        }
        let cutoff = (OCCLUSION_MAX_CUTOFF_HZ * 2.0_f32.powf(-effective / 15.0))
            .clamp(OCCLUSION_MIN_CUTOFF_HZ, OCCLUSION_MAX_CUTOFF_HZ);
        OcclusionInfo {
            transmission_loss_db: effective,
            direct_loss_db: direct,
            cutoff_hz: cutoff,
            diffracted,
            blocked: effective >= 60.0,
        }
    }

    /// Trace the full acoustic scene: Fibonacci ray bundle for
    /// reflections/RT60/openness plus the listener↔source direct occlusion.
    /// `listener` is only used to compute early-tap directions of arrival.
    pub fn compute_scene(
        &self,
        source: [f32; 3],
        listener: [f32; 3],
        sample_rate: u32,
    ) -> AcousticScene {
        let mut scene = AcousticScene::default();
        if !self.preset.enabled() {
            return scene;
        }
        let (occlusion, aperture_direction, aperture_blend) =
            self.occlusion_between_inner(listener, source);
        scene.occlusion = occlusion;
        scene.aperture_direction = aperture_direction;
        scene.aperture_blend = aperture_blend;
        scene.rays_traced = self.preset.ray_count() as u32;

        // A source buried in solid geometry has no acoustic scene at all.
        let sv = [
            source[0].floor() as i32,
            source[1].floor() as i32,
            source[2].floor() as i32,
        ];
        if self.world.acoustic_material(sv[0], sv[1], sv[2]).is_solid() {
            scene.outdoor_openness = 0.0;
            return scene;
        }

        let dirs = fibonacci_dirs(self.preset.ray_count());
        let max_bounces = self.preset.max_bounces();
        let er_window_m = EARLY_WINDOW_S * SPEED_OF_SOUND_M_S;
        let direct_m = norm3(sub3(listener, source));

        let mut escaped = 0usize;
        let mut hits_total = 0usize;
        let mut path_sum = 0.0_f32;
        let mut alpha_sum = [0.0_f32; 3];
        let mut taps: Vec<EarlyReflectionTap> = Vec::with_capacity(MAX_EARLY_TAPS);

        for (ray_i, &dir0) in dirs.iter().enumerate() {
            let mut origin = source;
            let mut dir = dir0;
            let mut energy = [1.0_f32, 1.0, 1.0];
            let mut path = 0.0_f32;
            let mut did_escape = false;
            let mut done = false;

            for bounce in 0..=max_bounces {
                let cast_origin = [
                    origin[0] + dir[0] * 1e-4,
                    origin[1] + dir[1] * 1e-4,
                    origin[2] + dir[2] * 1e-4,
                ];
                match self.cast(cast_origin, dir) {
                    CastResult::Escaped => {
                        did_escape = true;
                        break;
                    }
                    CastResult::Hit {
                        dist,
                        point,
                        normal,
                        material,
                        liquid_high_loss,
                    } => {
                        path += dist;
                        hits_total += 1;
                        path_sum += dist;
                        alpha_sum[0] += material.absorption_low;
                        alpha_sum[1] += material.absorption_mid;
                        alpha_sum[2] += material.absorption_high;
                        for (b, e) in energy.iter_mut().enumerate() {
                            let alpha = match b {
                                0 => material.absorption_low,
                                1 => material.absorption_mid,
                                _ => material.absorption_high,
                            };
                            *e *= 1.0 - alpha;
                        }
                        energy[2] *= liquid_high_loss;

                        if path - direct_m >= 0.0
                            && path <= er_window_m + direct_m
                            && energy[1] > 0.01
                        {
                            // Spherical spreading: reflection energy falls off
                            // as 1/d^2, so a far wall bounce never drowns the
                            // direct path (amplitude ∝ 1/d after the sqrt in
                            // the tap reader).
                            let spread = if path > ROLLOFF_REF_M {
                                let s = ROLLOFF_REF_M / path;
                                s * s
                            } else {
                                1.0
                            };
                            if energy[1] * spread > 0.01 {
                                let doa = normalize3(sub3(point, listener));
                                taps.push(EarlyReflectionTap {
                                    delay_samples: ((path - direct_m).max(0.0) / SPEED_OF_SOUND_M_S
                                        * sample_rate as f32)
                                        as u32,
                                    direction: doa,
                                    energy_low: energy[0] * spread,
                                    energy_mid: energy[1] * spread,
                                    energy_high: energy[2] * spread,
                                });
                            }
                        }

                        if energy[1] < 0.005 {
                            done = true;
                            break;
                        }
                        if bounce == max_bounces {
                            break;
                        }
                        // Specular reflection blended toward a deterministic
                        // diffuse lobe by the material's scattering.
                        let d_dot_n = dot3(dir, normal);
                        let spec = [
                            dir[0] - 2.0 * d_dot_n * normal[0],
                            dir[1] - 2.0 * d_dot_n * normal[1],
                            dir[2] - 2.0 * d_dot_n * normal[2],
                        ];
                        let seed = (ray_i as u32) << 8 | bounce;
                        let diff = scatter_dir(normal, seed);
                        let s = material.scattering.clamp(0.0, 0.9);
                        let mut nd = normalize3([
                            spec[0] * (1.0 - s) + diff[0] * s,
                            spec[1] * (1.0 - s) + diff[1] * s,
                            spec[2] * (1.0 - s) + diff[2] * s,
                        ]);
                        if dot3(nd, normal) <= 0.02 {
                            nd = normal;
                        }
                        dir = nd;
                        origin = [
                            point[0] + normal[0] * 1e-4,
                            point[1] + normal[1] * 1e-4,
                            point[2] + normal[2] * 1e-4,
                        ];
                    }
                }
            }
            // Bounce budget exhausted mid-flight: one last cast decides
            // whether the surviving energy escapes or dies in the walls.
            if !did_escape && !done {
                let cast_origin = [
                    origin[0] + dir[0] * 1e-4,
                    origin[1] + dir[1] * 1e-4,
                    origin[2] + dir[2] * 1e-4,
                ];
                if matches!(self.cast(cast_origin, dir), CastResult::Escaped) {
                    did_escape = true;
                }
            }
            if did_escape {
                escaped += 1;
            }
        }

        scene.outdoor_openness = escaped as f32 / dirs.len().max(1) as f32;

        // Eyring RT60 per band: rt60 = -0.161*V / (S*ln(1-a)), and with the
        // diffuse-field mean free path L = 4V/S this collapses to
        // -0.04025*L / ln(1-a_band). Confinement (1 - openness) scales the
        // result so an open field never rings like a room.
        if hits_total > 0 {
            let mean_free_path = path_sum / hits_total as f32;
            let confinement = 1.0 - scene.outdoor_openness;
            let rt60 = |band: usize| {
                let a = (alpha_sum[band] / hits_total as f32).clamp(0.001, 0.999);
                (-0.040_25 * mean_free_path / (1.0 - a).ln() * confinement).clamp(0.0, 12.0)
            };
            scene.rt60_low_s = rt60(0);
            scene.rt60_mid_s = rt60(1);
            scene.rt60_high_s = rt60(2);
            let mean_alpha_mid = alpha_sum[1] / hits_total as f32;
            let liveness = 0.35 + 0.65 * (scene.rt60_mid_s / 2.5).clamp(0.0, 1.0);
            scene.wet_gain =
                (confinement * (1.0 - mean_alpha_mid.clamp(0.0, 1.0)) * liveness).clamp(0.0, 0.85);
        }

        // Keep the strongest MAX_EARLY_TAPS taps by mid-band energy.
        taps.sort_by(|a, b| {
            b.energy_mid
                .partial_cmp(&a.energy_mid)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        taps.truncate(MAX_EARLY_TAPS);
        taps.sort_by_key(|t| t.delay_samples);
        scene.early_reflections = taps;
        scene
    }
}

// ---------------------------------------------------------------------------
// Real-time DSP
// ---------------------------------------------------------------------------

/// Listener pose in world space. The engine's look convention is
/// `yaw_deg = 0` faces +Z with positive yaw rotating toward +X, and
/// `pitch_deg > 0` looks up — the exact negation of the vanilla wire
/// angles (vanilla yaw positive turns right toward -X, vanilla pitch
/// positive looks down). `AudioRuntime::update_listener` and
/// `AudioCmd::UpdateListener` negate the vanilla degrees at ingestion,
/// so producers always hand this struct engine-space angles.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ListenerPose {
    /// Ear position in block coordinates (typically eye height).
    pub position: [f32; 3],
    /// Horizontal facing, engine degrees; 0 = +Z, positive turns toward +X.
    pub yaw_deg: f32,
    /// Vertical facing, engine degrees; positive looks up.
    pub pitch_deg: f32,
    /// Velocity in blocks/second, for Doppler.
    pub velocity: [f32; 3],
    /// `true` when the listener's ears are submerged (water/lava) — applies
    /// the ~600 Hz underwater muffle to the whole mix.
    pub submerged: bool,
}

/// A positioned sound emitter in world space.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SoundSource {
    /// Emission point in block coordinates.
    pub position: [f32; 3],
    /// Velocity in blocks/second, for Doppler.
    pub velocity: [f32; 3],
}

/// One-pole low-pass with a per-frame slewed cutoff so parameter changes do
/// not zipper. Cutoffs at/above ~0.48·fs are treated as a true bypass.
#[doc(hidden)]
#[derive(Clone, Copy, Debug)]
pub struct OnePoleLp {
    y: f32,
    a: f32,
    cutoff: f32,
    target: f32,
}

impl OnePoleLp {
    /// Filter parked at `cutoff_hz` with zero state and no slew applied yet.
    pub fn new(cutoff_hz: f32) -> Self {
        Self {
            y: 0.0,
            a: 0.0,
            cutoff: cutoff_hz,
            target: cutoff_hz,
        }
    }

    /// Slew destination for [`Self::settle`], clamped to the audible band.
    pub fn set_target(&mut self, cutoff_hz: f32) {
        self.target = if cutoff_hz.is_finite() {
            cutoff_hz.clamp(20.0, OCCLUSION_MAX_CUTOFF_HZ)
        } else {
            OCCLUSION_MAX_CUTOFF_HZ
        };
    }

    /// Advance the cutoff toward the target; `rate` ~0..1 per frame.
    pub fn settle(&mut self, rate: f32, sample_rate: f32) {
        self.cutoff += (self.target - self.cutoff) * rate.clamp(0.0, 1.0);
        self.a = if self.cutoff >= 0.48 * sample_rate {
            1.0
        } else {
            1.0 - (-2.0 * PI * self.cutoff / sample_rate).exp()
        };
    }

    /// One sample through the filter. When the slewed cutoff has reached the
    /// bypass region (`a >= 1.0`, i.e. cutoff ≥ 0.48·fs) the filter is a
    /// bit-exact identity: `y + 1·(x − y)` is replaced by `x` directly, which
    /// is both faster and free of the residual rounding the general form
    /// leaves behind. State stays current so a later cutoff drop resumes the
    /// recursive form seamlessly.
    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        if self.a >= 1.0 {
            self.y = guard_state(x);
            return self.y;
        }
        self.y += self.a * (x - self.y);
        self.y = guard_state(self.y);
        self.y
    }

    /// Zero the recursion state, keeping the tuned cutoff. Used when a
    /// network is dropped to silence: a stale `y` would otherwise leak into
    /// the next excitation.
    fn reset_state(&mut self) {
        self.y = 0.0;
    }
}

/// Lightweight two-band elevation pinna cue. A ~4 kHz one-pole split feeds
/// independent low/high gains: overhead sounds (`elevation > 0`) get a
/// gentle high-band lift in the ~6–10 kHz presence region, while sounds
/// below the listener (`elevation < 0`) get low-mid emphasis and a warm
/// high-band reduction. `elevation == 0` is a bit-exact passthrough, and
/// the elevation parameter plus both band gains slew per control block so
/// moving sources never zipper.
#[derive(Clone, Copy, Debug)]
pub struct ElevationPinnaFilter {
    /// Low-pass leg of the two-band split (~4 kHz).
    split: OnePoleLp,
    /// Smoothed elevation `-1..=1` (`+1` = directly overhead).
    elevation: f32,
    /// Slew destination for [`Self::set_elevation`].
    target_elevation: f32,
    /// Low-band gain (< ~4 kHz).
    low_gain: f32,
    /// High-band gain (> ~4 kHz).
    high_gain: f32,
}

impl ElevationPinnaFilter {
    /// Filter parked at flat response with zero split state.
    pub fn new(sample_rate: u32) -> Self {
        Self {
            split: OnePoleLp::new((4_000.0_f32).min(sample_rate.max(1) as f32 * 0.35)),
            elevation: 0.0,
            target_elevation: 0.0,
            low_gain: 1.0,
            high_gain: 1.0,
        }
    }

    /// Set the desired elevation cue. `elevation_rad` is the source's
    /// elevation angle (`+` overhead); values are normalized by `π/2` and
    /// clamped to `-1..=1`. `0.0` restores the exact flat response.
    pub fn set_elevation(&mut self, elevation_rad: f32) {
        self.target_elevation = if elevation_rad.is_finite() {
            (elevation_rad / (PI * 0.5)).clamp(-1.0, 1.0)
        } else {
            0.0
        };
    }

    /// Advance elevation and band gains toward their targets; `rate` ~0..1
    /// per control block keeps parameter motion click-free.
    pub fn settle(&mut self, rate: f32, sample_rate: u32) {
        let rate = rate.clamp(0.0, 1.0);
        self.elevation += (self.target_elevation - self.elevation) * rate;
        self.split.settle(rate, sample_rate as f32);
        if self.target_elevation == 0.0 && self.elevation.abs() < 1.0e-6 {
            self.elevation = 0.0;
            self.low_gain = 1.0;
            self.high_gain = 1.0;
            return;
        }
        let e = self.elevation;
        if e >= 0.0 {
            // Overhead: presence shelf lift, slight low-band tuck.
            self.low_gain = 1.0 - 0.06 * e;
            self.high_gain = 1.0 + 0.55 * e;
        } else {
            // Below: warm low-mid emphasis with a high-band reduction —
            // the classic "under the floor / in a cavern" pinna cue.
            let a = -e;
            self.low_gain = 1.0 + 0.16 * a;
            self.high_gain = (1.0 - 0.55 * a).max(0.35);
        }
    }

    /// Process one sample through the two-band cue.
    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let low = self.split.process(x);
        if self.low_gain == 1.0 && self.high_gain == 1.0 {
            return x;
        }
        let high = x - low;
        guard_state(low * self.low_gain + high * self.high_gain)
    }
}

/// Hardcoded Sylvester Hadamard butterfly for power-of-two sizes (4 or 8).
/// Orthogonal mixing is what keeps the FDN from ringing metallically.
fn hadamard_apply(v: &mut [f32]) {
    let n = v.len();
    let mut h = 1;
    while h < n {
        let mut i = 0;
        while i < n {
            for j in i..i + h {
                let (x, y) = (v[j], v[j + h]);
                v[j] = x + y;
                v[j + h] = x - y;
            }
            i += 2 * h;
        }
        h *= 2;
    }
    let scale = 1.0 / (n as f32).sqrt();
    for x in v.iter_mut() {
        *x *= scale;
    }
}

fn is_prime(n: usize) -> bool {
    if n < 2 {
        return false;
    }
    if n.is_multiple_of(2) {
        return n == 2;
    }
    let mut d = 3usize;
    while d.saturating_mul(d) <= n {
        if n.is_multiple_of(d) {
            return false;
        }
        d += 2;
    }
    true
}

/// Smallest prime >= `n` — mutually prime delay-line lengths keep the FDN
/// echo density aperiodic.
fn next_prime(mut n: usize) -> usize {
    while !is_prime(n) {
        n += 1;
    }
    n
}

/// Maximum FDN lane count — every per-channel array is a fixed `[f32; 8]`
/// lane so the whole step loop is contiguous and auto-vectorizes.
const MAX_FDN_CHANNELS: usize = 8;

/// Feedback delay network late reverb: `n` mutually prime delay lines packed
/// into one flat buffer, a three-band damping split per channel driven by the
/// raytraced RT60s, and Hadamard feedback mixing. All per-channel state lives
/// in fixed lanes indexed `0..n` — no per-step pointer chasing.
struct Fdn {
    n: usize,
    /// All delay lines concatenated; `line_off[i]..line_off[i]+line_len[i]`
    /// is channel `i`'s ring.
    buf: Vec<f32>,
    line_off: [usize; MAX_FDN_CHANNELS],
    line_len: [usize; MAX_FDN_CHANNELS],
    pos: [usize; MAX_FDN_CHANNELS],
    g_lo: [f32; MAX_FDN_CHANNELS],
    g_mid: [f32; MAX_FDN_CHANNELS],
    g_hi: [f32; MAX_FDN_CHANNELS],
    split_lo: [OnePoleLp; MAX_FDN_CHANNELS],
    split_hi: [OnePoleLp; MAX_FDN_CHANNELS],
    in_w: [f32; MAX_FDN_CHANNELS],
    out_l: [f32; MAX_FDN_CHANNELS],
    out_r: [f32; MAX_FDN_CHANNELS],
    outs: [f32; MAX_FDN_CHANNELS],
    fb: [f32; MAX_FDN_CHANNELS],
    /// Largest magnitude that entered the network since [`Self::take_peak`].
    ///
    /// The dormancy probe reads this instead of the wet output: a freshly
    /// injected send is up to 90 ms (one delay line) away from producing any
    /// output at all, so "the wet output is zero" does not mean "the network
    /// is empty" — and mistaking the two would chop the tail right after the
    /// voice that fed it.
    peak: f32,
    /// Longest delay line, in samples: the time before a write is guaranteed
    /// to have come back around to the outputs. Nothing written into the
    /// network can be called silent before this much time has passed.
    max_line_len: usize,
}

impl Fdn {
    fn new(channels: usize, sample_rate: f32) -> Self {
        let n = channels.min(MAX_FDN_CHANNELS);
        let mut fdn = Self {
            n,
            buf: Vec::new(),
            line_off: [0; MAX_FDN_CHANNELS],
            line_len: [0; MAX_FDN_CHANNELS],
            pos: [0; MAX_FDN_CHANNELS],
            g_lo: [0.0; MAX_FDN_CHANNELS],
            g_mid: [0.0; MAX_FDN_CHANNELS],
            g_hi: [0.0; MAX_FDN_CHANNELS],
            split_lo: [OnePoleLp::new(BAND_LOW_HZ); MAX_FDN_CHANNELS],
            split_hi: [OnePoleLp::new(BAND_HIGH_HZ); MAX_FDN_CHANNELS],
            in_w: [0.0; MAX_FDN_CHANNELS],
            out_l: [0.0; MAX_FDN_CHANNELS],
            out_r: [0.0; MAX_FDN_CHANNELS],
            outs: [0.0; MAX_FDN_CHANNELS],
            fb: [0.0; MAX_FDN_CHANNELS],
            peak: 0.0,
            max_line_len: 0,
        };
        for c in &mut fdn.split_lo {
            c.settle(1.0, sample_rate);
        }
        for c in &mut fdn.split_hi {
            c.settle(1.0, sample_rate);
        }
        // Spread delay times 30..90 ms, then snap each up to a prime length.
        for i in 0..n {
            let ms = if n > 1 {
                30.0 + 60.0 * i as f32 / (n - 1) as f32
            } else {
                45.0
            };
            let len = next_prime((ms * sample_rate / 1000.0) as usize);
            fdn.line_off[i] = fdn.buf.len();
            fdn.line_len[i] = len;
            fdn.buf.resize(fdn.buf.len() + len, 0.0);
            // Alternate-sign input weights and equal-power pans decorrelate
            // the channels going in and recombine smoothly coming out.
            fdn.in_w[i] = if i % 2 == 0 { 1.0 } else { -1.0 };
            let pan = if n > 1 {
                -1.0 + 2.0 * i as f32 / (n - 1) as f32
            } else {
                0.0
            };
            fdn.out_l[i] = ((1.0 - pan) * 0.5).sqrt();
            fdn.out_r[i] = ((1.0 + pan) * 0.5).sqrt();
        }
        fdn.max_line_len = fdn.line_len[..n].iter().copied().max().unwrap_or(0);
        fdn
    }

    /// Convert Eyring RT60s into per-line, per-band feedback gains:
    /// `g = 10^(-3 d / (rt60 fs))` is the standard FDN decay mapping.
    fn set_rt60(&mut self, rt60: [f32; 3], sample_rate: f32) {
        let [rl, rm, rh] = rt60.map(|t| t.clamp(0.03, 10.0));
        for i in 0..self.n {
            let d = self.line_len[i] as f32;
            self.g_lo[i] = 10.0_f32.powf(-3.0 * d / (rl * sample_rate));
            self.g_mid[i] = 10.0_f32.powf(-3.0 * d / (rm * sample_rate));
            self.g_hi[i] = 10.0_f32.powf(-3.0 * d / (rh * sample_rate));
        }
    }

    /// One mono sample in → one decorrelated stereo reverb sample out.
    fn step(&mut self, input: f32) -> (f32, f32) {
        let n = self.n;
        let mut peak = self.peak;
        for i in 0..n {
            self.outs[i] = self.buf[self.line_off[i] + self.pos[i]];
        }
        for i in 0..n {
            let x = self.outs[i];
            let lo = self.split_lo[i].process(x);
            let rest = x - lo;
            let mid = self.split_hi[i].process(rest);
            let hi = rest - mid;
            self.fb[i] = guard_state(self.g_lo[i] * lo + self.g_mid[i] * mid + self.g_hi[i] * hi);
            peak = peak.max(self.fb[i].abs());
        }
        hadamard_apply(&mut self.fb[..n]);
        let mut wet_l = 0.0;
        let mut wet_r = 0.0;
        for i in 0..n {
            let write = guard_state(input * self.in_w[i] + self.fb[i]);
            peak = peak.max(write.abs());
            self.buf[self.line_off[i] + self.pos[i]] = write;
            self.pos[i] += 1;
            if self.pos[i] == self.line_len[i] {
                self.pos[i] = 0;
            }
            wet_l += self.outs[i] * self.out_l[i];
            wet_r += self.outs[i] * self.out_r[i];
        }
        self.peak = peak;
        let norm = 0.5 / (n as f32).sqrt();
        (wet_l * norm, wet_r * norm)
    }

    /// Largest magnitude that entered the network since the previous call,
    /// and reset the tracker. Every delay-line sample is a past write, so a
    /// peak below the silence floor proves the whole network is below it.
    #[inline]
    fn take_peak(&mut self) -> f32 {
        std::mem::take(&mut self.peak)
    }

    /// Drop the network to its zero state: delay lines, read/write cursors,
    /// band-split recursion and peak tracker. `step(0.0)` on a cleared
    /// network returns exactly `(0.0, 0.0)` forever, which is what makes a
    /// dormant bus free rather than merely quiet.
    fn clear(&mut self) {
        self.buf.fill(0.0);
        self.pos = [0; MAX_FDN_CHANNELS];
        self.outs = [0.0; MAX_FDN_CHANNELS];
        self.fb = [0.0; MAX_FDN_CHANNELS];
        for f in self.split_lo.iter_mut().chain(self.split_hi.iter_mut()) {
            f.reset_state();
        }
        self.peak = 0.0;
    }
}

/// One listener-shared 8-channel Hadamard FDN. Instead of paying one FDN per
/// concurrently sounding voice, the mixer accumulates every voice's
/// `s * wet_send` into a single reverb input and steps the shared network
/// once. Every stage of the FDN — delay lines, one-pole splits, feedback
/// gains, Hadamard mixing — is linear and time-invariant, so processing the
/// summed send yields the same wet field as summing N independent FDN
/// outputs: exact LTI superposition with a fraction of the state and CPU.
pub struct SharedListenerFdnBus {
    fdn: Fdn,
    in_acc: f32,
    sample_rate: f32,
    /// Samples stepped since the last dormancy probe.
    probe_elapsed: usize,
    /// `true` when anything inside the current probe window was nonzero: a
    /// driven network is never declared dormant, however quiet its output,
    /// so a tiny-but-live send cannot make the bus thrash between cleared
    /// and running states.
    probe_driven: bool,
    /// Largest wet magnitude the probe window produced. The state floor alone
    /// is not enough: up to eight lanes recombine into the stereo output, so a
    /// network whose every lane sits at the floor can still emit a wet sample
    /// above it. Requiring both keeps the go-dormant claim honest about what
    /// is actually audible.
    probe_out_peak: f32,
    /// Samples the bus refuses to sleep for: set to the longest delay line
    /// whenever an audible write entered the network, then counted down. An
    /// impulse written now cannot reach the output taps for up to one line
    /// period, so without this hold the bus would read "writes have stopped,
    /// output is zero" and clear the very echo it was supposed to keep — the
    /// hard chop the dormancy work exists to avoid.
    hold: usize,
    /// `true` when the network state and its output both sat below
    /// [`TAIL_SILENCE_DB`] for a whole probe window. `step_input(0.0)` then
    /// returns `(0.0, 0.0)` without touching the delay lines: an idle
    /// listener costs zero.
    dormant: bool,
}

impl SharedListenerFdnBus {
    /// Shared 8-channel bus at `sample_rate`, initially dry (zero RT60) and
    /// dormant — a zero network is exactly what "has never been excited"
    /// means, so nothing is skipped that would have produced a sample.
    pub fn new(sample_rate: u32) -> Self {
        let fs = sample_rate as f32;
        let mut fdn = Fdn::new(8, fs);
        fdn.set_rt60([0.0, 0.0, 0.0], fs);
        Self {
            fdn,
            in_acc: 0.0,
            sample_rate: fs,
            probe_elapsed: 0,
            probe_driven: false,
            probe_out_peak: 0.0,
            hold: 0,
            dormant: true,
        }
    }

    /// Update decay times from the listener's current scene RT60s
    /// (`[low, mid, high]` in seconds).
    pub fn set_rt60(&mut self, rt60_s: [f32; 3]) {
        self.fdn.set_rt60(rt60_s, self.sample_rate);
    }

    /// `true` when the bus is dormant: its state is zero, stepping it with
    /// silence returns exactly zero, and a caller may skip the tail loop
    /// entirely. A nonzero send wakes it on the next sample.
    pub fn is_dormant(&self) -> bool {
        self.dormant
    }

    /// Accumulate one voice's reverb send for the current sample. Cheap
    /// enough to call per voice per sample; [`Self::step`] runs once after
    /// all voices have contributed.
    #[inline]
    pub fn send(&mut self, sample: f32, wet_send: f32) {
        self.in_acc += sample * wet_send;
    }

    /// Advance the shared FDN one sample on the accumulated sends and return
    /// the `(left, right)` wet contribution. The accumulator resets to zero
    /// for the next sample.
    #[inline]
    pub fn step(&mut self) -> (f32, f32) {
        let input = std::mem::take(&mut self.in_acc);
        self.step_input(input)
    }

    /// Advance the shared FDN one sample on a pre-summed input (e.g. the
    /// per-sample accumulator the mixer fills from every voice's wet send)
    /// without touching [`Self::send`]/`in_acc`. The tail keeps decaying on
    /// `step_input(0.0)` after the last voice finishes — and once it has
    /// decayed below [`TAIL_SILENCE_DB`] the bus drops to a zero state and
    /// returns exactly `(0.0, 0.0)` without stepping, so a silent listener
    /// spends no cycles on a tail nobody can hear.
    #[inline]
    pub fn step_input(&mut self, input: f32) -> (f32, f32) {
        if self.dormant {
            if input == 0.0 {
                return (0.0, 0.0);
            }
            // A driven dormant bus is a cleared network: the new send excites
            // it from silence, exactly as if the inaudible residue had kept
            // decaying below the floor.
            self.dormant = false;
        }
        if input != 0.0 {
            self.probe_driven = true;
        }
        let out = self.fdn.step(input);
        self.probe_out_peak = self
            .probe_out_peak
            .max(out.0.abs())
            .max(out.1.abs());
        self.probe_elapsed += 1;
        if self.probe_elapsed >= DORMANCY_PROBE_SAMPLES {
            self.settle_dormancy();
        }
        out
    }

    /// Decide whether the last probe window ended in silence. Only an
    /// undriven window can go dormant, and three things have to agree: the
    /// network's internal peak, its wet output, and the delay-line hold (a
    /// write reaches the output taps no sooner than one line period later, so
    /// a silent *output* right after an audible write proves nothing).
    fn settle_dormancy(&mut self) {
        let driven = std::mem::take(&mut self.probe_driven);
        let out_peak = std::mem::take(&mut self.probe_out_peak);
        let elapsed = std::mem::take(&mut self.probe_elapsed);
        let state_peak = self.fdn.take_peak();
        let floor = tail_silence_linear();
        if state_peak >= floor || driven {
            self.hold = self.fdn.max_line_len;
        } else {
            self.hold = self.hold.saturating_sub(elapsed);
        }
        if !driven && state_peak < floor && out_peak < floor && self.hold == 0 {
            self.fdn.clear();
            self.dormant = true;
        }
    }
}

/// Direction buckets for automatic subtitle placement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubtitleDirection {
    /// Source sits left of the listener's facing.
    Left,
    /// Source sits roughly straight ahead.
    Center,
    /// Source sits right of the listener's facing.
    Right,
    /// Source sits behind the listener.
    Behind,
}

/// Direction bucket for a listener-relative azimuth in radians (`SubtitleOverlay`
/// — `+az` is to the listener's right, `0` straight ahead).
///
/// One law for every path: the spatialized engine
/// ([`SpatialAudioEngine::subtitle_cue`]) and the vanilla-mode cue
/// ([`vanilla_subtitle_cue`]) both bucket through here, so a positional sound
/// shows the same `<`/`>`/`v` arrow whether or not Megu 3D audio is enabled —
/// the vanilla default must not flatten every direction to `Center`.
pub fn subtitle_direction_from_azimuth(az: f32) -> SubtitleDirection {
    let az = if az.is_finite() { az } else { 0.0 };
    if az.abs() < 0.6 {
        SubtitleDirection::Center
    } else if az.abs() > 2.55 {
        SubtitleDirection::Behind
    } else if az > 0.0 {
        SubtitleDirection::Right
    } else {
        SubtitleDirection::Left
    }
}

/// What the client subtitle line needs: which side indicator to draw and how
/// loud the sound is perceived (after distance, occlusion, and reverb).
#[derive(Clone, Debug, PartialEq)]
pub struct SpatialSubtitleCue {
    /// Direction bucket for the `<`/`>` glyph.
    pub direction: SubtitleDirection,
    /// Perceived loudness `0..=1` of the direct path.
    pub loudness: f32,
    /// Listener↔source distance in blocks.
    pub distance_m: f32,
    /// Sound-event name for the HUD row (e.g. `entity.player.levelup`). The
    /// engine fills this empty — it knows geometry, not event names — and the
    /// mixer stamps the admitted event's label onto each queued cue.
    pub label: String,
}

/// Early-reflection tap resolved once per audio block: the history-ring read
/// offset plus the folded per-ear gains (band-weighted amplitude ×
/// equal-power pan), so the 48 kHz loop is two FMA ops per tap.
#[derive(Clone, Copy, Debug)]
struct PrecomputedTap {
    delay_off: f32,
    gain_l: f32,
    gain_r: f32,
}

impl PrecomputedTap {
    const ZERO: Self = Self {
        delay_off: 0.0,
        gain_l: 0.0,
        gain_r: 0.0,
    };
}

/// Resolve one direction/delay/amplitude into block-head delay + per-ear
/// gains. Shared by voxel early reflections and terrain echo taps.
#[inline]
fn precompute_spatial_tap(
    direction: [f32; 3],
    delay_samples: u32,
    amp: f32,
    yaw_deg: f32,
) -> PrecomputedTap {
    let safe_amp = if amp.is_finite() { amp.max(0.0) } else { 0.0 };
    let rel = rotate_yaw(direction, yaw_deg);
    let raw_pan = rel[0].atan2(rel[2]);
    let pan = if raw_pan.is_finite() {
        raw_pan.clamp(-PI * 0.5, PI * 0.5) / (PI * 0.5)
    } else {
        0.0
    };
    PrecomputedTap {
        delay_off: delay_samples as f32,
        gain_l: safe_amp * ((1.0 - pan) * 0.5).sqrt(),
        gain_r: safe_amp * ((1.0 + pan) * 0.5).sqrt(),
    }
}

/// Resolve one [`EarlyReflectionTap`] into block-head delay + per-ear gains.
/// Mirrors the math that used to run per sample — identical inputs give
/// identical gains, just hoisted out of the loop.
#[inline]
fn precompute_tap(tap: &EarlyReflectionTap, yaw_deg: f32) -> PrecomputedTap {
    let amp = (0.5 * tap.energy_mid + 0.3 * tap.energy_low + 0.2 * tap.energy_high).sqrt();
    precompute_spatial_tap(tap.direction, tap.delay_samples, amp, yaw_deg)
}

/// Resolve one [`TerrainEchoTap`] the same way; `gain` is already a linear
/// amplitude, not a three-band energy triple.
#[inline]
fn precompute_terrain_tap(tap: &TerrainEchoTap, yaw_deg: f32) -> PrecomputedTap {
    precompute_spatial_tap(tap.direction, tap.delay_samples, tap.gain, yaw_deg)
}

/// Test-facing view of the block-head early-reflection precompute: returns
/// `[delay_off, gain_l, gain_r]` per tap, in scene order.
#[doc(hidden)]
pub fn precomputed_er_gains(taps: &[EarlyReflectionTap], yaw_deg: f32) -> Vec<[f32; 3]> {
    taps.iter()
        .map(|t| {
            let p = precompute_tap(t, yaw_deg);
            [p.delay_off, p.gain_l, p.gain_r]
        })
        .collect()
}

/// Fractional read `off` samples behind `wpos` in a power-of-two history
/// ring (linear interpolation; two's-complement masking avoids division).
#[inline]
fn ring_read(hist: &[f32], mask: usize, wpos: usize, off: f32) -> f32 {
    debug_assert!(hist.len().is_power_of_two());
    let pos = wpos as f32 - off;
    let base = pos.floor();
    let i0 = (base as isize as usize) & mask;
    let i1 = (i0 + 1) & mask;
    let frac = (pos - base).clamp(0.0, 1.0);
    hist[i0] + (hist[i1] - hist[i0]) * frac
}

/// The real-time half of the engine. Owns all DSP state for one spatialized
/// sound: shared history buffer, per-ear filter chains, early taps, and the
/// FDN late field. Create one per concurrently sounding source (or per voice
/// channel), call [`Self::analyze`] when geometry or the world changes, then
/// drive [`Self::process`]/[`Self::process_voice_frame`] per audio block.
pub struct SpatialAudioEngine {
    sample_rate: f32,
    preset: SpatialAudioPreset,
    scene: AcousticScene,
    listener: ListenerPose,
    source: SoundSource,
    underwater: bool,
    hist: Vec<f32>,
    hist_mask: usize,
    wpos: usize,
    /// Fractional read offset behind the write head: propagation delay plus
    /// accumulated Doppler drift.
    read_off: f32,
    doppler_ratio: f32,
    hs_l: OnePoleLp,
    hs_r: OnePoleLp,
    oc_l1: OnePoleLp,
    oc_l2: OnePoleLp,
    oc_r1: OnePoleLp,
    oc_r2: OnePoleLp,
    air_l: OnePoleLp,
    air_r: OnePoleLp,
    uw_l1: OnePoleLp,
    uw_l2: OnePoleLp,
    uw_r1: OnePoleLp,
    uw_r2: OnePoleLp,
    fdn: Option<Fdn>,
    // Smoothed per-frame parameters.
    itd_l: f32,
    itd_r: f32,
    gain_l: f32,
    gain_r: f32,
    direct_gain: f32,
    wet_send: f32,
    er_gain: f32,
    az_rel: f32,
    distance_m: f32,
    base_delay: f32,
    /// Vanilla audible range (`attenuation_distance * max(volume, 1)` or the
    /// server `range` override). `INFINITY` disables range fading.
    max_range_m: f32,
    /// Parameter values the previous control block ended on. Each block
    /// glides from these to the freshly computed targets, so a scene or pose
    /// change is a ramp instead of a step — a hard `direct_gain` step is a
    /// click on every occlusion update.
    prev_gain_l: f32,
    prev_gain_r: f32,
    prev_direct_gain: f32,
    prev_er_gain: f32,
    prev_wet_send: f32,
    prev_itd_l: f32,
    prev_itd_r: f32,
    /// Previous block's early-reflection table, so taps glide by index: a tap
    /// that appeared fades in from zero, one the re-trace dropped fades out.
    prev_taps: [PrecomputedTap; MAX_EARLY_TAPS],
    prev_tap_count: usize,
    /// `false` until the first control block has run. With no previous
    /// parameters there is nothing to glide from, and a fresh voice must not
    /// fade in from stale values — so that one block snaps.
    ramp_primed: bool,
    /// Slewed delay-line read offset (see [`READ_OFFSET_SLEW_TAU_S`]).
    read_off_slew: f32,
    ray_cache: Option<AcousticRayCacheEntry>,
    /// Environment inputs for ISO air absorption and valley echo taps.
    environment: AcousticEnvironment,
    /// Per-voice attenuation class; `Standard` keeps the vanilla bound.
    acoustic_class: SoundAcousticClass,
    /// Distant-source arrival FIFO: raw input samples waiting out the
    /// speed-of-sound delay beyond the free range. Empty for `dist <= 24 m`
    /// or `preset == Off`.
    arrival_fifo: VecDeque<f32>,
    /// Target FIFO depth in samples (`speed_of_sound_delay_samples`, capped).
    arrival_delay_samples: usize,
    /// Two-band elevation pinna filters, one per ear.
    pinna_l: ElevationPinnaFilter,
    pinna_r: ElevationPinnaFilter,
    /// Up to two valley slapback taps resolved at the last geometry update.
    terrain_taps: [TerrainEchoTap; 2],
    terrain_tap_count: usize,
    /// Shared low-pass legs for the terrain echo bus (one per ear).
    terrain_lp_l: OnePoleLp,
    terrain_lp_r: OnePoleLp,
    /// Longer history ring for valley echoes: direct delay plus up to 1.2 s
    /// of slapback exceeds the 0.34 s early-reflection ring, so terrain taps
    /// read their own power-of-two buffer fed by the same delayed stream.
    terrain_hist: Vec<f32>,
    terrain_hist_mask: usize,
    terrain_wpos: usize,
    /// Previous block's terrain tap table for click-free index ramps.
    prev_terrain_taps: [PrecomputedTap; 2],
    prev_terrain_tap_count: usize,
}

#[derive(Clone)]
struct AcousticRayCacheEntry {
    key: AcousticRayCacheKey,
    epoch: [u64; 4],
    sections: Vec<((i32, i32, i32), Option<u64>)>,
    scene: AcousticScene,
    underwater: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct AcousticRayCacheKey {
    source: [i32; 3],
    listener: [i32; 3],
    preset: SpatialAudioPreset,
    sample_rate: u32,
    submerged: bool,
}

fn acoustic_cache_position(position: [f32; 3]) -> [i32; 3] {
    position.map(|v| (v * 16.0).floor() as i32)
}

struct TrackingAcousticWorld<'a> {
    world: &'a dyn VoxelAcousticWorld,
    touched: std::cell::RefCell<std::collections::BTreeSet<(i32, i32, i32)>>,
}

impl VoxelAcousticWorld for TrackingAcousticWorld<'_> {
    fn acoustic_material(&self, x: i32, y: i32, z: i32) -> AcousticMaterial {
        self.touched
            .borrow_mut()
            .insert((x.div_euclid(16), y.div_euclid(16), z.div_euclid(16)));
        self.world.acoustic_material(x, y, z)
    }

    fn world_mutation_epoch(&self) -> Option<[u64; 4]> {
        self.world.world_mutation_epoch()
    }
    fn section_revision(&self, x: i32, y: i32, z: i32) -> Option<u64> {
        self.touched.borrow_mut().insert((x, y, z));
        self.world.section_revision(x, y, z)
    }
    fn uniform_section_material(&self, x: i32, y: i32, z: i32) -> Option<AcousticMaterial> {
        self.touched.borrow_mut().insert((x, y, z));
        self.world.uniform_section_material(x, y, z)
    }
}

impl SpatialAudioEngine {
    /// Engine at `sample_rate` (e.g. 48 000 for `VCR1` PCM) and `preset`
    /// quality. DSP state starts silent; the first [`Self::analyze`] supplies
    /// real scene parameters, and before it the engine plays dry open air.
    pub fn new(sample_rate: u32, preset: SpatialAudioPreset) -> Self {
        let fs = sample_rate as f32;
        let hist_len = (sample_rate as usize / 3).next_power_of_two().max(1024);
        let fdn = if preset.enabled() {
            let mut f = Fdn::new(preset.fdn_channels(), fs);
            f.set_rt60([0.0, 0.0, 0.0], fs);
            Some(f)
        } else {
            None
        };
        Self {
            sample_rate: fs,
            preset,
            scene: AcousticScene::default(),
            listener: ListenerPose::default(),
            source: SoundSource::default(),
            underwater: false,
            hist: vec![0.0; hist_len],
            hist_mask: hist_len - 1,
            wpos: 0,
            read_off: 8.0,
            doppler_ratio: 1.0,
            hs_l: OnePoleLp::new(OCCLUSION_MAX_CUTOFF_HZ),
            hs_r: OnePoleLp::new(OCCLUSION_MAX_CUTOFF_HZ),
            oc_l1: OnePoleLp::new(OCCLUSION_MAX_CUTOFF_HZ),
            oc_l2: OnePoleLp::new(OCCLUSION_MAX_CUTOFF_HZ),
            oc_r1: OnePoleLp::new(OCCLUSION_MAX_CUTOFF_HZ),
            oc_r2: OnePoleLp::new(OCCLUSION_MAX_CUTOFF_HZ),
            air_l: OnePoleLp::new(OCCLUSION_MAX_CUTOFF_HZ),
            air_r: OnePoleLp::new(OCCLUSION_MAX_CUTOFF_HZ),
            uw_l1: OnePoleLp::new(OCCLUSION_MAX_CUTOFF_HZ),
            uw_l2: OnePoleLp::new(OCCLUSION_MAX_CUTOFF_HZ),
            uw_r1: OnePoleLp::new(OCCLUSION_MAX_CUTOFF_HZ),
            uw_r2: OnePoleLp::new(OCCLUSION_MAX_CUTOFF_HZ),
            fdn,
            itd_l: 0.0,
            itd_r: 0.0,
            gain_l: 1.0,
            gain_r: 1.0,
            direct_gain: 1.0,
            wet_send: 0.0,
            er_gain: 1.0,
            az_rel: 0.0,
            distance_m: 0.0,
            base_delay: 8.0,
            max_range_m: f32::INFINITY,
            prev_gain_l: 1.0,
            prev_gain_r: 1.0,
            prev_direct_gain: 1.0,
            prev_er_gain: 1.0,
            prev_wet_send: 0.0,
            prev_itd_l: 0.0,
            prev_itd_r: 0.0,
            prev_taps: [PrecomputedTap::ZERO; MAX_EARLY_TAPS],
            prev_tap_count: 0,
            ramp_primed: false,
            read_off_slew: 8.0,
            ray_cache: None,
            environment: AcousticEnvironment::default(),
            acoustic_class: SoundAcousticClass::Standard,
            arrival_fifo: VecDeque::new(),
            arrival_delay_samples: 0,
            pinna_l: ElevationPinnaFilter::new(sample_rate),
            pinna_r: ElevationPinnaFilter::new(sample_rate),
            terrain_taps: std::array::from_fn(|_| TerrainEchoTap {
                delay_samples: 0,
                direction: [0.0, 0.0, 0.0],
                gain: 0.0,
                cutoff_hz: OCCLUSION_MAX_CUTOFF_HZ,
            }),
            terrain_tap_count: 0,
            terrain_lp_l: OnePoleLp::new(OCCLUSION_MAX_CUTOFF_HZ),
            terrain_lp_r: OnePoleLp::new(OCCLUSION_MAX_CUTOFF_HZ),
            terrain_hist: Vec::new(),
            terrain_hist_mask: 0,
            terrain_wpos: 0,
            prev_terrain_taps: [PrecomputedTap::ZERO; 2],
            prev_terrain_tap_count: 0,
        }
    }

    /// Active quality tier.
    pub fn preset(&self) -> SpatialAudioPreset {
        self.preset
    }

    /// Engine sample rate.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate as u32
    }

    /// Scene captured by the last [`Self::analyze`] (or open-air default).
    pub fn scene(&self) -> &AcousticScene {
        &self.scene
    }

    /// Re-trace the world for this (source, listener) pairing. Amortize this —
    /// it is the expensive half — by calling on sound start, when either end
    /// crosses a cell boundary, or a few times per second for moving sources.
    /// Also auto-detects a submerged listener from the head cell material.
    pub fn analyze(
        &mut self,
        world: &dyn VoxelAcousticWorld,
        source: &SoundSource,
        listener: &ListenerPose,
    ) -> &AcousticScene {
        self.source = *source;
        self.listener = *listener;
        let key = AcousticRayCacheKey {
            source: acoustic_cache_position(source.position),
            listener: acoustic_cache_position(listener.position),
            preset: self.preset,
            sample_rate: self.sample_rate as u32,
            submerged: listener.submerged,
        };
        let epoch = world.world_mutation_epoch();
        if let (Some(epoch), Some(cached)) = (epoch, self.ray_cache.as_ref()) {
            let revisions_match = cached.epoch == epoch
                && cached.key == key
                && cached
                    .sections
                    .iter()
                    .all(|&(coord, rev)| world.section_revision(coord.0, coord.1, coord.2) == rev);
            if revisions_match {
                self.scene = cached.scene.clone();
                self.underwater = cached.underwater;
                if let Some(fdn) = &mut self.fdn {
                    fdn.set_rt60(
                        [
                            self.scene.rt60_low_s,
                            self.scene.rt60_mid_s,
                            self.scene.rt60_high_s,
                        ],
                        self.sample_rate,
                    );
                }
                self.update_geometry();
                return &self.scene;
            }
        }
        let tracked = TrackingAcousticWorld {
            world,
            touched: std::cell::RefCell::new(std::collections::BTreeSet::new()),
        };
        let head = listener.position;
        self.underwater = listener.submerged
            || matches!(
                tracked
                    .acoustic_material(
                        head[0].floor() as i32,
                        head[1].floor() as i32,
                        head[2].floor() as i32,
                    )
                    .class,
                MaterialClass::Liquid
            );
        let tracer = AcousticTracer::new(&tracked, self.preset);
        self.scene =
            tracer.compute_scene(source.position, listener.position, self.sample_rate as u32);
        if let Some(epoch) = epoch {
            let touched = tracked.touched.into_inner();
            let sections = touched
                .into_iter()
                .map(|coord| (coord, world.section_revision(coord.0, coord.1, coord.2)))
                .collect();
            self.ray_cache = Some(AcousticRayCacheEntry {
                key,
                epoch,
                sections,
                scene: self.scene.clone(),
                underwater: self.underwater,
            });
        } else {
            self.ray_cache = None;
        }
        if let Some(fdn) = &mut self.fdn {
            fdn.set_rt60(
                [
                    self.scene.rt60_low_s,
                    self.scene.rt60_mid_s,
                    self.scene.rt60_high_s,
                ],
                self.sample_rate,
            );
        }
        self.update_geometry();
        &self.scene
    }

    /// Swap in a scene traced elsewhere (e.g. cached per cell) without
    /// re-raytracing.
    ///
    /// Geometry targets are recomputed here: an occlusion result that arrived
    /// from a raytrace worker must take effect on the next control block even
    /// when the listener is standing still, and `set_listener` is the only
    /// other path that refreshes them.
    pub fn set_scene(&mut self, scene: AcousticScene) {
        if let Some(fdn) = &mut self.fdn {
            fdn.set_rt60(
                [scene.rt60_low_s, scene.rt60_mid_s, scene.rt60_high_s],
                self.sample_rate,
            );
        }
        self.scene = scene;
        self.update_geometry();
    }

    /// Cheap pose update — head turns never need a re-trace.
    pub fn set_listener(&mut self, listener: ListenerPose) {
        self.underwater = listener.submerged;
        self.listener = listener;
        self.update_geometry();
    }

    /// Cheap source update — moving emitters only need geometry, not rays.
    pub fn set_source(&mut self, source: SoundSource) {
        self.source = source;
        self.update_geometry();
    }

    /// Set the Vanilla audible range in blocks: `attenuation_distance *
    /// max(volume, 1.0)` computed by the caller (or the server's explicit
    /// `range` override). Beyond it the direct path and reverb send fade to
    /// silence; inside it the physical rolloff model runs unchanged.
    /// Non-finite or non-positive input disables range fading.
    pub fn set_max_range(&mut self, range_m: f32) {
        self.max_range_m = if range_m.is_finite() && range_m > 0.0 {
            range_m
        } else {
            f32::INFINITY
        };
        self.update_geometry();
    }

    /// Current audible range (`INFINITY` when unset).
    pub fn max_range(&self) -> f32 {
        self.max_range_m
    }

    /// Install the shared acoustic environment (humidity, snow absorption,
    /// terrain probes). Cheap — only geometry targets are recomputed.
    pub fn set_environment(&mut self, environment: AcousticEnvironment) {
        self.environment = environment;
        self.update_geometry();
    }

    /// Current acoustic environment.
    pub fn environment(&self) -> &AcousticEnvironment {
        &self.environment
    }

    /// Set this voice's distance-attenuation class. `Standard` preserves the
    /// vanilla audible-range bound; `LongRange` switches to the smooth
    /// inverse-distance law with its own terminal fade.
    pub fn set_acoustic_class(&mut self, class: SoundAcousticClass) {
        self.acoustic_class = class;
        self.update_geometry();
    }

    /// Current acoustic class.
    pub fn acoustic_class(&self) -> SoundAcousticClass {
        self.acoustic_class
    }

    /// Clear all delay rings, FDN reverb tail, arrival FIFO, filter states,
    /// and cached raytrace results — intended for dimension changes or
    /// disconnect teardown so stale ambient/reverb energy cannot bleed across
    /// worlds.
    pub fn reset(&mut self) {
        self.hist.fill(0.0);
        self.wpos = 0;
        self.terrain_hist.fill(0.0);
        self.terrain_wpos = 0;
        self.arrival_fifo.clear();
        self.arrival_delay_samples = 0;
        self.ray_cache = None;
        self.ramp_primed = false;
        self.prev_tap_count = 0;
        self.prev_terrain_tap_count = 0;
        self.terrain_tap_count = 0;
        if let Some(fdn) = &mut self.fdn {
            fdn.clear();
        }
        for f in [
            &mut self.hs_l,
            &mut self.hs_r,
            &mut self.oc_l1,
            &mut self.oc_l2,
            &mut self.oc_r1,
            &mut self.oc_r2,
            &mut self.air_l,
            &mut self.air_r,
            &mut self.uw_l1,
            &mut self.uw_l2,
            &mut self.uw_r1,
            &mut self.uw_r2,
            &mut self.terrain_lp_l,
            &mut self.terrain_lp_r,
        ] {
            f.reset_state();
        }
    }

    /// Azimuth/elevation of an arbitrary world-space direction in listener
    /// space. The vector need not be unit length; degenerate input maps to
    /// dead ahead.
    fn direction_spherical(&self, direction: [f32; 3]) -> (f32, f32) {
        let dist = norm3(direction);
        if dist < 1e-6 || !dist.is_finite() {
            return (0.0, 0.0);
        }
        let u = [direction[0] / dist, direction[1] / dist, direction[2] / dist];
        let (fwd, right, up) = listener_basis(self.listener.yaw_deg, self.listener.pitch_deg);
        let rel_x = dot3(u, right);
        let rel_y = dot3(u, up);
        let rel_z = dot3(u, fwd);
        (rel_x.atan2(rel_z), rel_y.clamp(-1.0, 1.0).asin())
    }

    /// Recompute every per-frame target from the stored geometry and scene:
    /// Woodworth ITD, head-shadow ILD, pinna/behind shading, distance rolloff,
    /// Doppler ratio, occlusion filter targets, and send levels.
    fn update_geometry(&mut self) {
        let source_delta = sub3(self.source.position, self.listener.position);
        let dist = norm3(source_delta);
        if !dist.is_finite() {
            self.az_rel = 0.0;
            self.distance_m = 0.0;
            self.itd_l = 0.0;
            self.itd_r = 0.0;
            self.gain_l = 1.0;
            self.gain_r = 1.0;
            self.direct_gain = 0.0;
            self.wet_send = 0.0;
            self.er_gain = 0.0;
            self.doppler_ratio = 1.0;
            self.arrival_delay_samples = 0;
            self.arrival_fifo.clear();
            self.terrain_tap_count = 0;
            return;
        }
        // Perceived arrival direction: when the direct path lost to a
        // diffraction detour, blend toward the aperture so headphones reveal
        // which doorway/cave mouth carries the sound. Distance and delay still
        // use the true source position.
        let mut arrival_dir = source_delta;
        if self.preset.enabled() && dist > 1e-6 && self.scene.occlusion.diffracted {
            if let Some(aperture) = self.scene.aperture_direction {
                arrival_dir = reproject_diffracted_direction(
                    [
                        source_delta[0] / dist,
                        source_delta[1] / dist,
                        source_delta[2] / dist,
                    ],
                    aperture,
                    self.scene.aperture_blend,
                );
            }
        }
        let (az, el) = self.direction_spherical(arrival_dir);
        self.az_rel = az;
        self.distance_m = dist;
        self.pinna_l.set_elevation(el);
        self.pinna_r.set_elevation(el);

        // Distant-source propagation delay beyond the 24 m free range. The
        // FIFO depth is the whole delay: samples sit unsanitized-for-DSP but
        // already NaN-guarded at input time, and shrinking distance drains the
        // oldest samples instead of bursting them.
        self.arrival_delay_samples = if self.preset.enabled() {
            speed_of_sound_delay_samples(dist, self.sample_rate as u32).round().max(0.0) as usize
        } else {
            0
        };
        if self.arrival_fifo.len() > self.arrival_delay_samples {
            let excess = self.arrival_fifo.len() - self.arrival_delay_samples;
            self.arrival_fifo.drain(..excess);
        }

        // Valley slapback taps come from the shared environment, not the
        // voxel scene: up to two delayed, directional, low-passed echoes for
        // thunder/explosions/train whistles crossing terrain.
        let mut next_terrain = std::array::from_fn(|_| TerrainEchoTap {
            delay_samples: 0,
            direction: [0.0, 0.0, 0.0],
            gain: 0.0,
            cutoff_hz: OCCLUSION_MAX_CUTOFF_HZ,
        });
        let mut next_terrain_count = 0usize;
        if self.preset.enabled() && !self.underwater {
            let taps = compute_valley_echo_taps(
                self.listener.position,
                self.source.position,
                &self.environment.terrain_probes,
                self.sample_rate as u32,
            );
            next_terrain_count = taps.len().min(2);
            for (slot, tap) in next_terrain.iter_mut().zip(taps.iter()) {
                *slot = *tap;
            }
        }
        if next_terrain != self.terrain_taps || next_terrain_count != self.terrain_tap_count {
            self.terrain_lp_l.reset_state();
            self.terrain_lp_r.reset_state();
        }
        self.terrain_taps = next_terrain;
        self.terrain_tap_count = next_terrain_count;
        if next_terrain_count > 0 {
            self.ensure_terrain_history();
        }
        let terrain_fc = (0..next_terrain_count)
            .map(|i| self.terrain_taps[i].cutoff_hz)
            .fold(OCCLUSION_MAX_CUTOFF_HZ, f32::min);
        self.terrain_lp_l.set_target(terrain_fc);
        self.terrain_lp_r.set_target(terrain_fc);

        // Woodworth spherical-head ITD: r/c * (az + sin az) up to pi/2,
        // mirrored beyond it. Peak ≈ 0.68 ms at az = 90 deg.
        let abs_az = az.abs();
        let eff = abs_az.min(PI - abs_az);
        let itd_s = HEAD_RADIUS_M / SPEED_OF_SOUND_M_S * (eff + eff.sin());
        let itd = (itd_s * self.sample_rate).max(0.0);
        // az > 0 → source on the right → right ear near, left ear delayed.
        if az >= 0.0 {
            self.itd_l = itd;
            self.itd_r = 0.0;
        } else {
            self.itd_l = 0.0;
            self.itd_r = itd;
        }

        // Head shadow: far-ear LP sweeps 19 kHz → ~1.4 kHz across the shadow.
        let shadow = eff.sin().clamp(0.0, 1.0);
        let far_cutoff = 19_000.0 + (1_400.0 - 19_000.0) * shadow;
        let (far_l, far_r) = if az >= 0.0 {
            (true, false)
        } else {
            (false, true)
        };
        self.hs_l
            .set_target(if far_l { far_cutoff } else { 19_000.0 });
        self.hs_r
            .set_target(if far_r { far_cutoff } else { 19_000.0 });

        // ILD: far ear loses up to ~8 dB broadband, plus the LP above.
        let far_gain = 1.0 - 0.6 * shadow;
        let mut gain_l = if far_l { far_gain } else { 1.0 };
        let mut gain_r = if far_r { far_gain } else { 1.0 };
        // Sources behind the head read slightly darker on both ears (pinna).
        let behind = (-az.cos()).clamp(0.0, 1.0);
        let behind_atten = 1.0 - 0.18 * behind;
        // Subtle elevation shelf: overhead a touch brighter, below duller.
        let pinna = 1.0 + 0.10 * el.sin();
        gain_l *= behind_atten * pinna;
        gain_r *= behind_atten * pinna;
        self.gain_l = gain_l;
        self.gain_r = gain_r;

        // Distance rolloff at a 1 m reference, plus the propagation delay.
        //
        // NON-VANILLA, opt-in only: `1 / (1 + (d - 1))` is an inverse-distance
        // law. Vanilla's only distance model is OpenAL `AL_LINEAR_DISTANCE`
        // (`Channel.linearAttenuation`, rolloff 1 / reference 0 / max = the
        // audible range), i.e. `clamp(1 - d / range, 0, 1)` — a straight line
        // with no inverse term. Multiplying it by `range_atten` below yields
        // 1/8 × 0.5 = 0.0625 at 8 of 16 blocks where vanilla is 0.5, which is
        // the divergence recorded for audit lane PSA-1 (P2-8). It is reachable
        // only through an enabled preset: `Off` renders through
        // `vanilla_spatial_gains`, which carries the vanilla curve alone.
        let rolloff = if dist > ROLLOFF_REF_M {
            ROLLOFF_REF_M / (ROLLOFF_REF_M + (dist - ROLLOFF_REF_M))
        } else {
            1.0
        };
        // Propagation delay is split at the 24 m free range: the history
        // ring carries the near-field part (≤ 24 m ≈ 70 ms) and the arrival
        // FIFO carries `speed_of_sound_delay_samples` for the rest, so the
        // total stays `dist / c` without growing the 0.34 s ring.
        let near_delay_m = dist.min(SPEED_OF_SOUND_FREE_RANGE_M);
        self.base_delay = (near_delay_m / SPEED_OF_SOUND_M_S * self.sample_rate)
            .clamp(8.0, (self.hist_mask - 64) as f32);

        // Occlusion: scene already folded diffraction into the effective dB.
        let occ = &self.scene.occlusion;
        let occ_lin = db_to_linear(occ.transmission_loss_db).max(0.001);
        for f in [
            &mut self.oc_l1,
            &mut self.oc_l2,
            &mut self.oc_r1,
            &mut self.oc_r2,
        ] {
            f.set_target(occ.cutoff_hz);
        }
        // Vanilla range cutoff: full attenuation once the listener leaves
        // `attenuation_distance * max(volume, 1)` (or the server range
        // override). The fade is linear like Vanilla's distance curve
        // applied to the audible range.
        let range_atten = if self.max_range_m.is_finite() {
            ((self.max_range_m - dist) / self.max_range_m).clamp(0.0, 1.0)
        } else {
            1.0
        };
        // Long-range emitters replace the vanilla bound with their own
        // inverse-distance law + terminal fade; every other voice keeps the
        // standard rolloff×range product untouched.
        let is_long_range = matches!(
            self.acoustic_class,
            SoundAcousticClass::LongRange { .. }
        );
        let long_atten = self.acoustic_class.attenuation(dist);
        let send_bound = if is_long_range { long_atten } else { range_atten };
        self.direct_gain = if is_long_range {
            (long_atten * occ_lin).clamp(0.0, 1.0)
        } else {
            (rolloff * occ_lin * range_atten).clamp(0.0, 1.0)
        };
        // Reflected energy sneaks around walls better than the direct path —
        // half-strength dB penalty on the reverb send, milder still on taps.
        // The audible window still gates all three paths: outside the voice's
        // attenuation range the sound is inaudible, and a reflection left
        // un-gated would let a sealed box echo audible past its own range.
        self.wet_send =
            self.scene.wet_gain * db_to_linear(occ.transmission_loss_db * 0.5) * send_bound;
        self.er_gain = db_to_linear(occ.transmission_loss_db * 0.33) * send_bound;

        // ISO-style air absorption: distance × humidity × snow rolls the
        // high band off smoothly on every enabled preset.
        let air_fc = if self.preset.air_absorption_enabled() {
            air_absorption_cutoff_hz(
                dist,
                self.environment.humidity,
                self.environment.snow_acoustic_absorption,
            )
        } else {
            OCCLUSION_MAX_CUTOFF_HZ
        };
        self.air_l.set_target(air_fc.max(UNDERWATER_CUTOFF_HZ));
        self.air_r.set_target(air_fc.max(UNDERWATER_CUTOFF_HZ));

        // Underwater muffle targets.
        let uw_fc = if self.underwater {
            UNDERWATER_CUTOFF_HZ
        } else {
            OCCLUSION_MAX_CUTOFF_HZ
        };
        for f in [
            &mut self.uw_l1,
            &mut self.uw_l2,
            &mut self.uw_r1,
            &mut self.uw_r2,
        ] {
            f.set_target(uw_fc);
        }

        // Doppler: radial closing speed → playback ratio, clamped so extreme
        // (but finite) velocities can never run the delay line off its ends.
        let rel_v = sub3(self.source.velocity, self.listener.velocity);
        let to_source = if dist > 1e-6 {
            let d = sub3(self.source.position, self.listener.position);
            [d[0] / dist, d[1] / dist, d[2] / dist]
        } else {
            [0.0, 0.0, 0.0]
        };
        let radial = dot3(rel_v, to_source);
        self.doppler_ratio = if !radial.is_finite() {
            1.0
        } else if SPEED_OF_SOUND_M_S + radial <= 1e-3 {
            1.8
        } else {
            (SPEED_OF_SOUND_M_S / (SPEED_OF_SOUND_M_S + radial)).clamp(0.5, 1.8)
        };
        // Re-anchor the read offset near its geometric delay; the drift term
        // continues from wherever Doppler left it. The lower bound keeps the
        // direct path from ever arriving more than 4 samples ahead of the
        // geometric delay (the pinned fresh-engine anchor is `base - 4`);
        // the upper bound is the history ring itself — the old fixed `+256`
        // cap (~5.3 ms) silently discarded legitimate receding-source delay
        // on every geometry update while a closer source was still free to
        // run to the ring edge.
        let max_off = (self.hist_mask - 64) as f32;
        let drift = self.read_off - self.base_delay;
        self.read_off =
            (self.base_delay + drift.clamp(-4.0, max_off - self.base_delay))
                .clamp(8.0, max_off);
    }

    /// Fractional read of the shared mono history `off` samples behind the
    /// write head (linear interpolation). The ring length is a power of two,
    /// so two's-complement masking replaces a 64-bit `rem_euclid` division.
    #[inline]
    fn hist_read(&self, off: f32) -> f32 {
        ring_read(&self.hist, self.hist_mask, self.wpos, off)
    }

    /// Allocate the longer terrain-echo history ring on first use. Voices
    /// with no valley probes never pay the ~2 s buffer.
    fn ensure_terrain_history(&mut self) {
        if self.terrain_hist.is_empty() {
            let len = (self.sample_rate as usize * 2).next_power_of_two().max(1024);
            self.terrain_hist = vec![0.0; len];
            self.terrain_hist_mask = len - 1;
            self.terrain_wpos = 0;
        }
    }

    /// Same fractional read for the longer terrain-echo history ring.
    #[inline]
    fn terrain_hist_read(&self, off: f32) -> f32 {
        ring_read(
            &self.terrain_hist,
            self.terrain_hist_mask,
            self.terrain_wpos,
            off,
        )
    }

    /// Per-control-block slew: filter cutoffs ease toward their targets so
    /// moving sources, closing doors, and occlusion changes do not zipper.
    ///
    /// The rate is an exponential time constant, not a fraction of the caller
    /// block: `1 - exp(-Δt/τ)` is the same glide whether the engine is driven
    /// 128 samples at a time or 960, and it never saturates to an instant snap
    /// (a per-call `0.01 * frames` heuristic does, at exactly the cadence the
    /// real-time mixer uses).
    fn settle_filters(&mut self, frame_len: usize) {
        let rate = (1.0 - (-(frame_len as f32) / (PARAMETER_SLEW_TAU_S * self.sample_rate)).exp())
            .clamp(0.0, 1.0);
        let fs = self.sample_rate;
        for f in [
            &mut self.hs_l,
            &mut self.hs_r,
            &mut self.oc_l1,
            &mut self.oc_l2,
            &mut self.oc_r1,
            &mut self.oc_r2,
            &mut self.air_l,
            &mut self.air_r,
            &mut self.uw_l1,
            &mut self.uw_l2,
            &mut self.uw_r1,
            &mut self.uw_r2,
            &mut self.terrain_lp_l,
            &mut self.terrain_lp_r,
        ] {
            f.settle(rate, fs);
        }
        self.pinna_l.settle(rate, self.sample_rate as u32);
        self.pinna_r.settle(rate, self.sample_rate as u32);
    }

    /// Process one mono PCM block into stereo. `out` is cleared and filled
    /// with `2 * input.len()` interleaved `[L, R, ...]` samples. `Off` preset
    /// is a bit-exact mono→stereo copy; every other path is fully sanitized
    /// and limited so pathological input can never emit NaN or exceed
    /// [`OUTPUT_LIMIT`]. Internally the block is sliced into
    /// [`CONTROL_BLOCK_SAMPLES`] control blocks, so the output depends only on
    /// the samples, not on how the caller chunked them.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        self.process_inner(input, out, None);
    }

    /// Like [`Self::process`], but instead of stepping this voice's private
    /// FDN it accumulates `s * wet_send * send_scale` per sample into
    /// `wet_send_acc` (length `input.len()`); `send_scale` carries the
    /// voice's mix gain that the old per-voice FDN output was multiplied by
    /// downstream. The mixer then runs one [`SharedListenerFdnBus`] per
    /// listener on the summed send, so the cave tail keeps decaying after
    /// short voices finish — and every voice reverberates through the same
    /// acoustic field.
    pub fn process_shared(
        &mut self,
        input: &[f32],
        out: &mut Vec<f32>,
        wet_send_acc: &mut [f32],
        send_scale: f32,
    ) {
        debug_assert_eq!(wet_send_acc.len(), input.len());
        self.process_inner(input, out, Some((wet_send_acc, send_scale)));
    }

    fn process_inner(
        &mut self,
        input: &[f32],
        out: &mut Vec<f32>,
        mut wet_acc: Option<(&mut [f32], f32)>,
    ) {
        out.clear();
        out.reserve(input.len() * 2);
        if !self.preset.enabled() {
            for &s in input {
                out.push(s);
                out.push(s);
            }
            return;
        }
        // Slice whatever the caller handed over onto the fixed control-block
        // cadence: parameters are resolved and interpolated every
        // CONTROL_BLOCK_SAMPLES samples no matter whether this is a 128-sample
        // real-time block or a 960-sample `VCR1` voice frame, both of which are
        // exact multiples of it. The signal is therefore identical either way.
        let frames = input.len();
        let mut off = 0;
        while off < frames {
            let n = (frames - off).min(CONTROL_BLOCK_SAMPLES);
            let wet = wet_acc
                .as_mut()
                .map(|(acc, scale)| (&mut acc[off..off + n], *scale));
            self.process_control_block(&input[off..off + n], out, wet);
            off += n;
        }
    }

    /// One control block: resolve every spatial parameter once, then run the
    /// sample loop with linear interpolation from the previous block's values
    /// to these targets. `input` holds 1..=[`CONTROL_BLOCK_SAMPLES`] samples.
    fn process_control_block(
        &mut self,
        input: &[f32],
        out: &mut Vec<f32>,
        mut wet_acc: Option<(&mut [f32], f32)>,
    ) {
        debug_assert!(!input.is_empty() && input.len() <= CONTROL_BLOCK_SAMPLES);
        self.settle_filters(input.len());

        // Block-head early-reflection precompute: listener-yaw rotation, pan
        // azimuth, band-weighted amplitude, and equal-power ear gains are
        // constant for the whole block, so the per-sample loop below only
        // reads the ring and runs two FMAs per tap.
        let mut er_taps = [PrecomputedTap::ZERO; MAX_EARLY_TAPS];
        let tap_count = self.scene.early_reflections.len().min(MAX_EARLY_TAPS);
        for (pre, tap) in er_taps
            .iter_mut()
            .zip(self.scene.early_reflections.iter())
        {
            *pre = precompute_tap(tap, self.listener.yaw_deg);
        }
        let mut terrain_pre = [PrecomputedTap::ZERO; 2];
        let terrain_count = if self.terrain_hist.is_empty() {
            0
        } else {
            self.terrain_tap_count.min(2)
        };
        for (pre, tap) in terrain_pre
            .iter_mut()
            .zip(self.terrain_taps.iter().take(terrain_count))
        {
            *pre = precompute_terrain_tap(tap, self.listener.yaw_deg);
        }

        if !self.ramp_primed {
            // No previous block to glide from: adopt the fresh targets, so a
            // new voice starts at its true geometry instead of fading in from
            // the constructor defaults.
            self.prev_gain_l = self.gain_l;
            self.prev_gain_r = self.gain_r;
            self.prev_direct_gain = self.direct_gain;
            self.prev_er_gain = self.er_gain;
            self.prev_wet_send = self.wet_send;
            self.prev_itd_l = self.itd_l;
            self.prev_itd_r = self.itd_r;
            self.read_off_slew = self.read_off;
            self.ramp_primed = true;
        }

        let inv = 1.0 / input.len() as f32;
        let d_gain_l = (self.gain_l - self.prev_gain_l) * inv;
        let d_gain_r = (self.gain_r - self.prev_gain_r) * inv;
        let d_direct = (self.direct_gain - self.prev_direct_gain) * inv;
        let d_er = (self.er_gain - self.prev_er_gain) * inv;
        let d_wet = (self.wet_send - self.prev_wet_send) * inv;
        let d_itd_l = (self.itd_l - self.prev_itd_l) * inv;
        let d_itd_r = (self.itd_r - self.prev_itd_r) * inv;

        let drift_per_sample = 1.0 - self.doppler_ratio;
        let max_off = (self.hist_mask - 64) as f32;
        let read_slew = 1.0 - (-1.0 / (READ_OFFSET_SLEW_TAU_S * self.sample_rate)).exp();

        // Early taps ramp by index over the union of this block's and the
        // previous block's tables: an unchanged tap ramps between equal values
        // (two adds of 0.0), an added tap fades in from zero gain at delay 0,
        // and a tap the re-trace dropped fades out the same way. A re-analysed
        // scene therefore cross-fades instead of clicking.
        let n_taps = tap_count.max(self.prev_tap_count);
        let mut tap_l = [0.0_f32; MAX_EARLY_TAPS];
        let mut tap_r = [0.0_f32; MAX_EARLY_TAPS];
        let mut tap_off = [0.0_f32; MAX_EARLY_TAPS];
        let mut tap_dl = [0.0_f32; MAX_EARLY_TAPS];
        let mut tap_dr = [0.0_f32; MAX_EARLY_TAPS];
        let mut tap_doff = [0.0_f32; MAX_EARLY_TAPS];
        for i in 0..n_taps {
            let cur = er_taps[i];
            let prev = self.prev_taps[i];
            tap_l[i] = prev.gain_l;
            tap_r[i] = prev.gain_r;
            tap_off[i] = prev.delay_off;
            tap_dl[i] = (cur.gain_l - prev.gain_l) * inv;
            tap_dr[i] = (cur.gain_r - prev.gain_r) * inv;
            tap_doff[i] = (cur.delay_off - prev.delay_off) * inv;
        }

        // Terrain echoes use the same index-ramp rule over their own two-tap
        // table so a re-traced valley cross-fades instead of clicking.
        let n_terrain = terrain_count.max(self.prev_terrain_tap_count);
        let mut terr_l = [0.0_f32; 2];
        let mut terr_r = [0.0_f32; 2];
        let mut terr_off = [0.0_f32; 2];
        let mut terr_dl = [0.0_f32; 2];
        let mut terr_dr = [0.0_f32; 2];
        let mut terr_doff = [0.0_f32; 2];
        for i in 0..n_terrain {
            let cur = terrain_pre[i];
            let prev = self.prev_terrain_taps[i];
            terr_l[i] = prev.gain_l;
            terr_r[i] = prev.gain_r;
            terr_off[i] = prev.delay_off;
            terr_dl[i] = (cur.gain_l - prev.gain_l) * inv;
            terr_dr[i] = (cur.gain_r - prev.gain_r) * inv;
            terr_doff[i] = (cur.delay_off - prev.delay_off) * inv;
        }

        let mut gain_l = self.prev_gain_l;
        let mut gain_r = self.prev_gain_r;
        let mut direct = self.prev_direct_gain;
        let mut er_gain = self.prev_er_gain;
        let mut wet_send = self.prev_wet_send;
        let mut itd_l = self.prev_itd_l;
        let mut itd_r = self.prev_itd_r;

        for (i, &raw) in input.iter().enumerate() {
            let s = sanitize_sample(raw);
            // Distant sources hold the sanitized input in the arrival FIFO
            // for the speed-of-sound delay beyond 24 m; nearer sources drain
            // it immediately (`delay == 0` ⇒ pop right after push).
            self.arrival_fifo.push_back(s);
            let stream = if self.arrival_fifo.len() > self.arrival_delay_samples {
                self.arrival_fifo.pop_front().unwrap_or(0.0)
            } else {
                0.0
            };
            self.hist[self.wpos] = stream;
            if !self.terrain_hist.is_empty() {
                self.terrain_hist[self.terrain_wpos] = stream;
                self.terrain_wpos = (self.terrain_wpos + 1) & self.terrain_hist_mask;
            }

            // Doppler: the read offset drifts toward/away from the write head.
            // The read position is a one-pole of that target so a geometry
            // re-anchor (teleport, entity packet, cell boundary) glides
            // instead of stepping the delay line.
            self.read_off = (self.read_off + drift_per_sample).clamp(8.0, max_off);
            self.read_off_slew += (self.read_off - self.read_off_slew) * read_slew;
            let off = self.read_off_slew;
            gain_l += d_gain_l;
            gain_r += d_gain_r;
            direct += d_direct;
            er_gain += d_er;
            wet_send += d_wet;
            itd_l += d_itd_l;
            itd_r += d_itd_r;

            // Direct path, per ear: fractional delay → head-shadow LP →
            // occlusion LP ×2 → air LP → ear gain.
            let mut l = self.hist_read(off + itd_l);
            let mut r = self.hist_read(off + itd_r);
            l = self.oc_l2.process(self.oc_l1.process(self.hs_l.process(l)));
            r = self.oc_r2.process(self.oc_r1.process(self.hs_r.process(r)));
            l = self.air_l.process(l);
            r = self.air_r.process(r);
            l = self.pinna_l.process(l) * gain_l;
            r = self.pinna_r.process(r) * gain_r;
            l *= direct;
            r *= direct;

            // Early reflections share the history buffer; each tap's per-ear
            // gain and delay came out of the block-head precompute, leaving
            // three adds, one ring read, and two FMAs per tap here.
            let mut er_l = 0.0;
            let mut er_r = 0.0;
            for t in 0..n_taps {
                tap_off[t] += tap_doff[t];
                tap_l[t] += tap_dl[t];
                tap_r[t] += tap_dr[t];
                let v = self.hist_read(off + tap_off[t]);
                er_l += v * tap_l[t];
                er_r += v * tap_r[t];
            }

            // Valley slapback echoes read the longer terrain ring: direct
            // arrival offset plus the tap's extra path delay, then one shared
            // low-pass per ear keeps the slapback dark and click-free.
            let mut echo_l = 0.0;
            let mut echo_r = 0.0;
            for t in 0..n_terrain {
                terr_off[t] += terr_doff[t];
                terr_l[t] += terr_dl[t];
                terr_r[t] += terr_dr[t];
                let v = self.terrain_hist_read(off + terr_off[t]);
                echo_l += v * terr_l[t];
                echo_r += v * terr_r[t];
            }
            if n_terrain > 0 {
                echo_l = self.terrain_lp_l.process(echo_l);
                echo_r = self.terrain_lp_r.process(echo_r);
            }

            // Late reverb: either the private FDN (standalone engine use) or
            // the shared listener bus (mixer path) fed by the same input.
            let (wet_l, wet_r) = if let Some((acc, scale)) = wet_acc.as_mut() {
                acc[i] += stream * wet_send * *scale;
                (0.0, 0.0)
            } else {
                match &mut self.fdn {
                    Some(fdn) => fdn.step(stream * wet_send),
                    None => (0.0, 0.0),
                }
            };

            // Valley echoes are delayed copies of the direct arrival, so they
            // inherit the direct path's audibility (`er_gain * direct`) — a
            // far valley slapback can never ring louder than the source.
            let echo_gain = er_gain * direct;
            let mut out_l = l + er_l * er_gain + echo_l * echo_gain + wet_l;
            let mut out_r = r + er_r * er_gain + echo_r * echo_gain + wet_r;
            out_l = self.uw_l2.process(self.uw_l1.process(out_l));
            out_r = self.uw_r2.process(self.uw_r1.process(out_r));
            out.push(soft_clip(out_l));
            out.push(soft_clip(out_r));

            self.wpos = (self.wpos + 1) & self.hist_mask;
        }

        // This block's targets become the next block's glide origin.
        self.prev_gain_l = self.gain_l;
        self.prev_gain_r = self.gain_r;
        self.prev_direct_gain = self.direct_gain;
        self.prev_er_gain = self.er_gain;
        self.prev_wet_send = self.wet_send;
        self.prev_itd_l = self.itd_l;
        self.prev_itd_r = self.itd_r;
        self.prev_taps = er_taps;
        self.prev_tap_count = tap_count;
        self.prev_terrain_taps = terrain_pre;
        self.prev_terrain_tap_count = terrain_count;
    }

    /// Convenience wrapper around [`Self::process`] returning the stereo
    /// interleaved block — the shape `VCR1` voice frames want (mono decoded
    /// PCM in, stereo `[L, R, ...]` out, e.g. 960 → 1920 samples).
    pub fn process_voice_frame(&mut self, mono_pcm: &[f32]) -> Vec<f32> {
        let mut out = Vec::with_capacity(mono_pcm.len() * 2);
        self.process(mono_pcm, &mut out);
        out
    }

    /// Directional + loudness summary for the client subtitle line, derived
    /// from the same geometry the DSP uses. Zero work when no analyze ran.
    pub fn subtitle_cue(&self) -> SpatialSubtitleCue {
        SpatialSubtitleCue {
            direction: subtitle_direction_from_azimuth(self.az_rel),
            loudness: (self.direct_gain * 1.6 + self.scene.wet_gain * 0.15).clamp(0.0, 1.0),
            distance_m: self.distance_m,
            label: String::new(),
        }
    }
}

/// Rotate a world-space direction into the listener's yaw plane: returns the
/// direction expressed with +Z = listener forward (used for tap panning).
fn rotate_yaw(dir: [f32; 3], yaw_deg: f32) -> [f32; 3] {
    let yaw = if yaw_deg.is_finite() { yaw_deg } else { 0.0 }.to_radians();
    let (sy, cy) = yaw.sin_cos();
    // Inverse of the forward/right basis used in `spherical` (pitch folded
    // away — panning is horizontal anyway).
    let fwd = [sy, 0.0, cy];
    let right = normalize3(cross3(fwd, [0.0, 1.0, 0.0]));
    [dot3(dir, right), dir[1], dot3(dir, fwd)]
}

/// Orthonormal listener look basis `(forward, right, up)` for engine-space
/// `yaw_deg`/`pitch_deg` (see [`ListenerPose`]). `right = cross(forward,
/// world_up)` so a source at `+right` lateralizes to the RIGHT ear; the
/// degenerate straight-up/down fallback keeps the same yaw-plane right
/// vector instead of mirroring the ears.
fn listener_basis(yaw_deg: f32, pitch_deg: f32) -> ([f32; 3], [f32; 3], [f32; 3]) {
    let yaw = if yaw_deg.is_finite() { yaw_deg } else { 0.0 }.to_radians();
    let pitch = if pitch_deg.is_finite() { pitch_deg } else { 0.0 }.to_radians();
    let (sy, cy) = yaw.sin_cos();
    let (sp, cp) = pitch.sin_cos();
    let fwd = [cp * sy, sp, cp * cy];
    let mut right = cross3(fwd, [0.0, 1.0, 0.0]);
    if norm3(right) < 1e-6 {
        // Looking straight up/down: `cross(fwd, up)` vanishes — fall back
        // to the yaw-plane right `[-cy, 0, sy]`, the `cp -> 0` limit of
        // `normalize3(cross3(fwd, up))`. (The previous `[cy, 0, -sy]`
        // fallback was its exact negation and swapped the ears at
        // pitch = +/-90 degrees.)
        right = [-cy, 0.0, sy];
    } else {
        right = normalize3(right);
    }
    let up = cross3(right, fwd);
    (fwd, right, up)
}

/// Vanilla-bypass spatialization for the `SpatialAudioPreset::Off` path:
/// linear distance attenuation `1 - dist / max_range_m` plus an
/// equal-power sin-azimuth stereo pan — the audible result of vanilla
/// OpenAL positional playback without any of the spatial DSP (no ITD,
/// no head shadow, no occlusion filters, no reverb). Returns
/// `(left_gain, right_gain)` already scaled by `voice_gain`.
///
/// This is the **default** (vanilla) distance law. Vanilla owner:
/// `Channel.linearAttenuation` switches the source to
/// `AL_DISTANCE_MODEL = AL_LINEAR_DISTANCE` and sets rolloff 1, reference
/// distance 0 and max distance to the range `SoundEngine.play` derived
/// (`max(volume, 1.0) * Sound.getAttenuationDistance()`, default 16), which
/// OpenAL evaluates as `clamp(1 - d / range, 0, 1)`. Java only clamps the gain
/// (`clamp(volume * categoryVolume, 0, 1)`) and the pitch
/// (`clamp(pitch, 0.5, 2.0)`). There is no inverse-distance term on this path;
/// the enhanced presets' `1 / (1 + d)` curve lives in
/// `SpatialAudioEngine::update_geometry` and is opt-in only.
///
/// A source due right (`az = +pi/2`) produces `R > L`, due left `L > R`,
/// and dead ahead/behind an identical `L == R` pair; `max_range_m`
/// non-finite or non-positive means "no range fade" (the same rule
/// `SpatialAudioEngine::set_max_range` applies). A source coincident with the
/// listener returns `voice_gain` on both channels (no pan, no fade) instead of
/// the equal-power split.
///
/// [`vanilla_spatial_image`] is the same law with the optional
/// `directionalAudio` interaural lag folded in; this pair-only form is the
/// pan without that cue (`directional = false`).
pub fn vanilla_spatial_gains(
    listener: &ListenerPose,
    source_pos: [f32; 3],
    max_range_m: f32,
    voice_gain: f32,
) -> (f32, f32) {
    vanilla_spatial_image(listener, source_pos, max_range_m, voice_gain, false, 0).gains()
}

/// Interaural-time-difference ceiling of the vanilla `directionalAudio` cue:
/// the far ear lags the near ear by at most the half path difference of a
/// human head (~0.63 ms ≈ 30 frames at 48 kHz), the bound OpenAL's HRTF
/// renderer works to. Vanilla owner: `options.directionalAudio` (the
/// `SoundOptionsScreen` toggle, `frj` in the audit trail) requests HRTF
/// rendering from the OpenAL device; Megu owner: [`vanilla_spatial_image`]'s
/// per-ear delay, which reproduces that stereo cue on top of the vanilla
/// linear distance law **without** any Megu ITD/ILD/occlusion/reverb DSP.
pub const VANILLA_MAX_ITD_SECONDS: f32 = 0.00063;

/// One vanilla positional voice's stereo image: the equal-power pan gains plus
/// the per-ear lag (in frames at the caller's sample rate) that carries the
/// `directionalAudio` HRTF cue. Both lags are `0.0` unless the caller asked for
/// the directional image, so the plain vanilla path stays a pure pan.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VanillaSpatialImage {
    /// Gain applied to the left ear.
    pub gain_l: f32,
    /// Gain applied to the right ear.
    pub gain_r: f32,
    /// Frames the left ear lags the mono source (`0.0` = near/centered ear).
    pub delay_l: f32,
    /// Frames the right ear lags the mono source.
    pub delay_r: f32,
}

impl VanillaSpatialImage {
    /// The pan pair, in [`vanilla_spatial_gains`] shape.
    pub fn gains(self) -> (f32, f32) {
        (self.gain_l, self.gain_r)
    }

    /// `true` when the `directionalAudio` cue delays an ear, i.e. the caller
    /// must render through an interaural history instead of a plain pan.
    pub fn is_delayed(&self) -> bool {
        self.delay_l > 0.0 || self.delay_r > 0.0
    }
}

/// Mono history frames a vanilla `directionalAudio` voice retains: one
/// maximum interaural lag ([`VANILLA_MAX_ITD_SECONDS`] at 48 kHz ≈ 31 frames)
/// plus interpolation slack, rounded up to a power of two so the wrap is a
/// mask. 256 bytes per voice — no allocation, no DSP state beyond this ring.
pub const VANILLA_ITD_RING: usize = 64;

/// Mono history that turns [`VanillaSpatialImage`]'s per-ear lags into the
/// vanilla `directionalAudio` HRTF cue: [`Self::frame`] takes one mono sample
/// and returns the pair each ear receives, the far ear lagging by its
/// fractional delay. Linear interpolation, no filter state — the vanilla path
/// gains a stereo cue and nothing else (still no occlusion, no reverb, no
/// head-shadow filter).
#[derive(Clone, Copy, Debug)]
pub struct InterauralDelay {
    hist: [f32; VANILLA_ITD_RING],
    wpos: usize,
}

impl Default for InterauralDelay {
    fn default() -> Self {
        Self {
            hist: [0.0; VANILLA_ITD_RING],
            wpos: 0,
        }
    }
}

impl InterauralDelay {
    /// Empty history.
    pub fn new() -> Self {
        Self::default()
    }

    /// Drop the retained history (voice re-admission).
    pub fn reset(&mut self) {
        self.hist = [0.0; VANILLA_ITD_RING];
        self.wpos = 0;
    }

    /// Push one mono frame and read back `(left, right)` for `image`'s per-ear
    /// lags. With both lags zero this returns the sample unchanged on both
    /// ears — bit-identical to the plain pan of [`vanilla_spatial_gains`].
    pub fn frame(&mut self, sample: f32, image: &VanillaSpatialImage) -> (f32, f32) {
        self.hist[self.wpos] = if sample.is_finite() { sample } else { 0.0 };
        let out = (self.read(image.delay_l), self.read(image.delay_r));
        self.wpos = (self.wpos + 1) & (VANILLA_ITD_RING - 1);
        out
    }

    /// Fractional read `delay` frames behind the newest sample.
    fn read(&self, delay: f32) -> f32 {
        let max = (VANILLA_ITD_RING - 2) as f32;
        let d = if delay.is_finite() {
            delay.clamp(0.0, max)
        } else {
            0.0
        };
        let whole = d.floor();
        let frac = d - whole;
        let idx0 = (self.wpos + VANILLA_ITD_RING - whole as usize) & (VANILLA_ITD_RING - 1);
        let idx1 = (idx0 + VANILLA_ITD_RING - 1) & (VANILLA_ITD_RING - 1);
        let a = self.hist[idx0];
        let b = self.hist[idx1];
        a + (b - a) * frac
    }
}

/// Full vanilla-mode positional image: the [`vanilla_spatial_gains`] pan pair
/// plus, when `directional` is set, the per-ear lag of the `directionalAudio`
/// HRTF cue. `sample_rate` is only read for that conversion. Everything else —
/// the linear range fade, the sin-azimuth pan, the coincident/non-finite
/// guards — is the vanilla OpenAL law documented on
/// [`vanilla_spatial_gains`], so both entry points stay one implementation.
pub fn vanilla_spatial_image(
    listener: &ListenerPose,
    source_pos: [f32; 3],
    max_range_m: f32,
    voice_gain: f32,
    directional: bool,
    sample_rate: u32,
) -> VanillaSpatialImage {
    let base_gain = if voice_gain.is_finite() {
        voice_gain.max(0.0)
    } else {
        0.0
    };
    let silent = VanillaSpatialImage {
        gain_l: 0.0,
        gain_r: 0.0,
        delay_l: 0.0,
        delay_r: 0.0,
    };
    let d = sub3(source_pos, listener.position);
    let dist = norm3(d);
    if !dist.is_finite() {
        return silent;
    }
    let max_lag = if directional {
        (VANILLA_MAX_ITD_SECONDS * sample_rate.max(1) as f32).max(0.0)
    } else {
        0.0
    };
    if dist < 1e-6 {
        // Coincident source: centered, no fade, no interaural difference.
        return VanillaSpatialImage {
            gain_l: base_gain,
            gain_r: base_gain,
            delay_l: 0.0,
            delay_r: 0.0,
        };
    }
    let u = [d[0] / dist, d[1] / dist, d[2] / dist];
    let (fwd, right, _) = listener_basis(listener.yaw_deg, listener.pitch_deg);
    let rel_x = dot3(u, right);
    let rel_z = dot3(u, fwd);
    // sin(azimuth): +1 dead right, -1 dead left, 0 both ahead and behind —
    // no rear branch-cut flip the way `atan2` panning has.
    let pan = (rel_x.atan2(rel_z)).sin().clamp(-1.0, 1.0);
    let range_fade = if max_range_m.is_finite() && max_range_m > 0.0 {
        (1.0 - dist / max_range_m).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let g = base_gain * range_fade;
    VanillaSpatialImage {
        gain_l: g * ((1.0 - pan) * 0.5).sqrt(),
        gain_r: g * ((1.0 + pan) * 0.5).sqrt(),
        // The far ear lags: `pan > 0` sits to the right, so the left ear
        // arrives later. The near ear keeps zero lag, so a centered source
        // stays phase-identical on both ears.
        delay_l: max_lag * pan.max(0.0),
        delay_r: max_lag * (-pan).max(0.0),
    }
}

/// Vanilla-mode subtitle cue for a positional voice: the listener-relative
/// azimuth bucket ([`subtitle_direction_from_azimuth`]) plus the linear
/// range-law loudness, straight from the (listener, source) pair.
///
/// A spatialized voice reads its cue off `SpatialAudioEngine::az_rel`, but a
/// `SpatialAudioPreset::Off` positional voice renders through
/// [`vanilla_spatial_image`] and owns no engine. Deriving the direction here
/// keeps the vanilla default honest: without it every subtitle collapsed to
/// `Center` and the `<` / `>` arrows never appeared for real positional
/// sounds. Relative/UI/global (2D) sounds have no direction at all and stay
/// `Center` on the caller's side.
pub fn vanilla_subtitle_cue(
    listener: &ListenerPose,
    source_pos: [f32; 3],
    max_range_m: f32,
    voice_gain: f32,
) -> SpatialSubtitleCue {
    let base_gain = if voice_gain.is_finite() {
        voice_gain.max(0.0)
    } else {
        0.0
    };
    let d = sub3(source_pos, listener.position);
    let dist = norm3(d);
    if !dist.is_finite() {
        return SpatialSubtitleCue {
            direction: SubtitleDirection::Center,
            loudness: 0.0,
            distance_m: 0.0,
            label: String::new(),
        };
    }
    let range_fade = if max_range_m.is_finite() && max_range_m > 0.0 {
        (1.0 - dist / max_range_m).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let loudness = (base_gain * range_fade).clamp(0.0, 1.0);
    if dist < 1e-6 {
        // Coincident with the listener: no direction to report.
        return SpatialSubtitleCue {
            direction: SubtitleDirection::Center,
            loudness,
            distance_m: 0.0,
            label: String::new(),
        };
    }
    let u = [d[0] / dist, d[1] / dist, d[2] / dist];
    let (fwd, right, _) = listener_basis(listener.yaw_deg, listener.pitch_deg);
    let az = dot3(u, right).atan2(dot3(u, fwd));
    SpatialSubtitleCue {
        direction: subtitle_direction_from_azimuth(az),
        loudness,
        distance_m: dist,
        label: String::new(),
    }
}

// ---------------------------------------------------------------------------
// DSP root-cause regression tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod dsp_root_cause_tests {
    use super::*;
    use std::f32::consts::PI;

    const FS: u32 = 48_000;

    fn impulse(n: usize) -> Vec<f32> {
        let mut v = vec![0.0; n];
        v[0] = 0.8;
        v
    }

    fn sine(freq: f32, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| (2.0 * PI * freq * i as f32 / FS as f32).sin() * 0.4)
            .collect()
    }

    fn channel(out: &[f32], ch: usize) -> Vec<f32> {
        out.iter().skip(ch).step_by(2).copied().collect()
    }

    fn rms(v: &[f32]) -> f32 {
        (v.iter().map(|s| s * s).sum::<f32>() / v.len().max(1) as f32).sqrt()
    }

    /// Index of the largest-|sample| peak in `v`.
    fn peak_index(v: &[f32]) -> usize {
        v.iter()
            .enumerate()
            .max_by(|a, b| {
                a.1.abs()
                    .partial_cmp(&b.1.abs())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(i, _)| i)
            .unwrap_or(0)
    }

    fn listener_at(yaw_deg: f32, pitch_deg: f32) -> ListenerPose {
        ListenerPose {
            position: [0.0, 0.0, 0.0],
            yaw_deg,
            pitch_deg,
            ..ListenerPose::default()
        }
    }

    fn engine_with(source_pos: [f32; 3], listener: ListenerPose) -> SpatialAudioEngine {
        let mut engine = SpatialAudioEngine::new(FS, SpatialAudioPreset::Performance);
        engine.set_listener(listener);
        engine.set_source(SoundSource {
            position: source_pos,
            ..SoundSource::default()
        });
        engine
    }

    /// A source due RIGHT of the listener (engine yaw 0 faces +Z, right =
    /// -X) must arrive earlier AND louder in the right channel; a source due
    /// LEFT mirrors it; dead ahead and dead behind must be bit-symmetric.
    #[test]
    fn ear_assignment_follows_source_side_with_correct_itd() {
        // --- Right side: -X at yaw 0. ---
        let mut right = engine_with([-4.0, 0.0, 0.0], listener_at(0.0, 0.0));
        let mut out = Vec::new();
        right.process(&impulse(4096), &mut out);
        let (l, r) = (channel(&out, 0), channel(&out, 1));
        let l_rms = rms(&l);
        let r_rms = rms(&r);
        assert!(
            r_rms > l_rms * 1.5,
            "right-side source must be louder in R: L={l_rms} R={r_rms}"
        );
        let (li, ri) = (peak_index(&l), peak_index(&r));
        let itd = li as i64 - ri as i64;
        // Woodworth ITD at az=90° is ~32 samples @48 kHz — the right ear
        // (near ear) must fire measurably first, not later or equal.
        assert!(
            (8..80).contains(&itd),
            "right ear should lead by ~32 samples, got L-R = {itd} (L@{li} R@{ri})"
        );

        // --- Left side: +X at yaw 0 mirrors. ---
        let mut left = engine_with([4.0, 0.0, 0.0], listener_at(0.0, 0.0));
        let mut out = Vec::new();
        left.process(&impulse(4096), &mut out);
        let (l, r) = (channel(&out, 0), channel(&out, 1));
        assert!(
            rms(&l) > rms(&r) * 1.5,
            "left-side source must be louder in L"
        );
        let (li, ri) = (peak_index(&l), peak_index(&r));
        let itd = ri as i64 - li as i64;
        assert!(
            (8..80).contains(&itd),
            "left ear should lead by ~32 samples, got R-L = {itd}"
        );

        // --- Dead ahead (+Z) and dead behind (-Z): identical ears, 0 ITD. ---
        for pos in [[0.0, 0.0, 4.0], [0.0, 0.0, -4.0]] {
            let mut e = engine_with(pos, listener_at(0.0, 0.0));
            let mut out = Vec::new();
            e.process(&impulse(4096), &mut out);
            let l = channel(&out, 0);
            let r = channel(&out, 1);
            let max_diff = l
                .iter()
                .zip(r.iter())
                .fold(0.0_f32, |m, (a, b)| m.max((a - b).abs()));
            assert!(
                max_diff < 1e-4,
                "center source {pos:?} must be ear-symmetric, max |L-R| = {max_diff}"
            );
            assert_eq!(peak_index(&l), peak_index(&r), "0 ITD dead ahead/behind");
        }
    }

    /// Nonzero engine yaw must rotate the basis consistently: facing +X
    /// (engine yaw 90), the listener's right is +Z, so a source at +Z must
    /// land in the RIGHT channel — this is the case the old mirrored-yaw
    /// basis got backwards.
    #[test]
    fn yaw_rotation_places_side_sources_on_the_correct_ear() {
        // Engine yaw 90 → fwd = +X, right = cross(fwd, up) = +Z.
        let mut e = engine_with([0.0, 0.0, 4.0], listener_at(90.0, 0.0));
        let mut out = Vec::new();
        e.process(&impulse(4096), &mut out);
        let (l, r) = (channel(&out, 0), channel(&out, 1));
        assert!(
            rms(&r) > rms(&l) * 1.5,
            "source on the listener's right (+Z at yaw 90) must favor R"
        );
        // And the source dead ahead (+X) stays symmetric.
        let mut e = engine_with([4.0, 0.0, 0.0], listener_at(90.0, 0.0));
        let mut out = Vec::new();
        e.process(&impulse(4096), &mut out);
        let l = channel(&out, 0);
        let r = channel(&out, 1);
        let max_diff = l
            .iter()
            .zip(r.iter())
            .fold(0.0_f32, |m, (a, b)| m.max((a - b).abs()));
        assert!(max_diff < 1e-4, "dead-ahead at yaw 90 must be symmetric");
    }

    /// Pitch = +/-90 deg degenerates `cross(forward, up)`; the fallback
    /// right vector must be the yaw-plane right, not its negation — the old
    /// code swapped the ears exactly when looking straight up/down.
    #[test]
    fn straight_up_down_pitch_does_not_mirror_ears() {
        for pitch in [90.0_f32, -90.0] {
            // Engine pitch +90 looks up; yaw 0 → yaw-plane right = -X.
            // Source at -X (the right side) must still favor R.
            let mut e = engine_with([-4.0, 1.0, 0.0], listener_at(0.0, pitch));
            let mut out = Vec::new();
            e.process(&impulse(4096), &mut out);
            let l = channel(&out, 0);
            let r = channel(&out, 1);
            assert!(
                rms(&r) > rms(&l) * 1.2,
                "pitch {pitch}: right-side source must favor R (L={} R={})",
                rms(&l),
                rms(&r)
            );
        }
    }

    /// Sweeping the listener yaw through a full turn must glide every
    /// parameter — no sample-to-sample steps, no NaN/Inf.
    #[test]
    fn full_360_yaw_sweep_is_click_free_and_finite() {
        let mut engine = SpatialAudioEngine::new(FS, SpatialAudioPreset::Realistic);
        engine.set_source(SoundSource {
            position: [-6.0, 1.0, 3.0],
            velocity: [0.4, 0.0, -0.2],
        });
        engine.set_listener(listener_at(0.0, 0.0));
        let input = sine(330.0, 16384);
        let mut all = Vec::with_capacity(input.len() * 2);
        for chunk in input.chunks(512) {
            // ~22.5 degrees per 512-sample chunk → full turn over the buffer.
            let t = all.len() as f32 / (input.len() * 2) as f32;
            engine.set_listener(listener_at(t * 360.0, 10.0 * (t * 2.0 - 1.0)));
            let mut out = Vec::new();
            engine.process(chunk, &mut out);
            all.extend_from_slice(&out);
        }
        assert!(
            all.iter().all(|s| s.is_finite()),
            "yaw sweep emitted non-finite samples"
        );
        let max_delta = all
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0_f32, f32::max);
        // A 0.4-amp 330 Hz sine steps ~0.017/sample; parameter zippering or
        // an ITD jump would produce deltas an order of magnitude larger.
        assert!(
            max_delta < 0.3,
            "yaw sweep produced a click: max sample delta {max_delta}"
        );
    }

    /// A solid wall must low-pass the occluded path: high-frequency energy
    /// is attenuated far more than low-frequency energy — a real LPF, not
    /// a flat gain drop.
    #[test]
    fn occlusion_is_a_lowpass_not_a_flat_attenuation() {
        // Single-block stone wall x∈[-12,11], y∈[-8,11], z=2 between the ends
        // (a 4-block stone bunker attenuates even 300 Hz by ~40 dB).
        let stone = AcousticMaterial::from_class(MaterialClass::StoneLike);
        let mut grid = DenseVoxelGrid::new([-24, -16, -24], [48, 32, 48], AcousticMaterial::AIR);
        grid.fill_box([-12, -8, 2], [11, 11, 2], stone);
        let listener = ListenerPose {
            position: [0.5, 0.5, -4.5],
            ..ListenerPose::default()
        };
        let source = SoundSource {
            position: [0.5, 0.5, 6.5],
            ..SoundSource::default()
        };

        let measure = |occluded: bool| -> (f32, f32) {
            let mut engine = SpatialAudioEngine::new(FS, SpatialAudioPreset::Ultra);
            if occluded {
                engine.analyze(&grid, &source, &listener);
            } else {
                engine.set_source(source);
                engine.set_listener(listener);
            }
            let mut lf = Vec::new();
            let mut hf = Vec::new();
            engine.process(&sine(300.0, 24576), &mut lf);
            engine.process(&sine(8000.0, 24576), &mut hf);
            // Skip the first ~100 ms so filter slew reaches steady state.
            (rms(&lf[9600..]), rms(&hf[9600..]))
        };

        let (clear_lf, clear_hf) = measure(false);
        let (occ_lf, occ_hf) = measure(true);
        assert!(
            occ_hf < occ_lf * 0.7,
            "occluded HF must be strongly LP'd: LF={occ_lf} HF={occ_hf}"
        );
        assert!(
            occ_hf < clear_hf * 0.8,
            "occlusion must cut HF vs clear path: clear HF={clear_hf} occ HF={occ_hf}"
        );
        // The low band survives mostly intact — occlusion is spectral, not a
        // blanket mute.
        assert!(
            occ_lf > clear_lf * 0.3,
            "occluded LF should retain energy: clear={clear_lf} occ={occ_lf}"
        );
    }

    /// The shared FDN tail must decay smoothly to silence — never grow,
    /// never DC-drift, never go non-finite.
    #[test]
    fn shared_fdn_tail_decays_monotonically_to_silence() {
        let mut bus = SharedListenerFdnBus::new(FS);
        bus.set_rt60([1.2, 0.9, 0.5]);
        // One loud impulse, then silence. The shortest delay line is ~30 ms,
        // so windowed energy legitimately *rises* until the first arrivals
        // land — decay is asserted from the peak window onward.
        let mut windows = Vec::new();
        let mut sent = false;
        for _ in 0..(FS as usize * 2 / 4096) {
            let mut e = 0.0_f32;
            for _ in 0..4096 {
                let input = if sent {
                    0.0
                } else {
                    sent = true;
                    0.9
                };
                let (l, r) = bus.step_input(input);
                e += l * l + r * r;
                assert!(l.is_finite() && r.is_finite(), "FDN emitted non-finite");
            }
            windows.push((e / 4096.0).sqrt());
        }
        let peak = windows
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(i, _)| i)
            .unwrap_or(0);
        assert!(windows[peak] > 1e-3, "impulse must excite the bus");
        for w in windows[peak..].windows(2) {
            assert!(
                w[1] <= w[0] * 1.25 + 1e-9,
                "reverb tail grew after its peak: {} -> {}",
                w[0],
                w[1]
            );
        }
        assert!(
            *windows.last().unwrap() < windows[peak] * 0.02,
            "tail did not decay: peak={} last={}",
            windows[peak],
            windows.last().unwrap()
        );
        // Long after the RT60 the bus reports dormant silence.
        for _ in 0..4096 {
            let (l, r) = bus.step_input(0.0);
            assert!(l.abs() < 1e-4 && r.abs() < 1e-4, "tail never reached silence");
        }
    }

    /// `vanilla_spatial_gains` is the Off-preset parity path: linear
    /// `1 - dist/max_range` fade plus equal-power sin-azimuth pan.
    #[test]
    fn vanilla_spatial_gains_match_openal_rolloff_and_pan() {
        let listener = listener_at(0.0, 0.0); // faces +Z, right = -X
        // Dead right (-X): R > L.
        let (l, r) = vanilla_spatial_gains(&listener, [-4.0, 0.0, 0.0], 16.0, 1.0);
        assert!(r > l && r > 0.5, "right source: l={l} r={r}");
        // Dead left (+X): L > R.
        let (l, r) = vanilla_spatial_gains(&listener, [4.0, 0.0, 0.0], 16.0, 1.0);
        assert!(l > r && l > 0.5, "left source: l={l} r={r}");
        // Dead ahead and dead behind: identical gains (sin pan has no rear
        // branch-cut flip).
        for pos in [[0.0, 0.0, 4.0], [0.0, 0.0, -4.0]] {
            let (l, r) = vanilla_spatial_gains(&listener, pos, 16.0, 1.0);
            assert!(
                (l - r).abs() < 1e-6,
                "center source {pos:?} must pan dead center: l={l} r={r}"
            );
        }
        // Vanilla linear rolloff: at half the audible range the summed
        // energy is ~half (equal-power pair sums to sqrt(2)·g·fade).
        let (l, r) = vanilla_spatial_gains(&listener, [0.0, 0.0, 8.0], 16.0, 1.0);
        let expected = (1.0 - 8.0 / 16.0) * std::f32::consts::FRAC_1_SQRT_2 * 2.0;
        assert!(
            ((l + r) - expected).abs() < 0.05,
            "range fade wrong: l={l} r={r} expected≈{expected}"
        );
        // At/past max_range the voice is silent.
        let (l, r) = vanilla_spatial_gains(&listener, [0.0, 0.0, 16.0], 16.0, 1.0);
        assert!(l == 0.0 && r == 0.0, "voice at max_range must be silent");
        let (l, r) = vanilla_spatial_gains(&listener, [0.0, 0.0, 20.0], 16.0, 1.0);
        assert!(l == 0.0 && r == 0.0, "voice past max_range must be silent");
        // Non-finite range disables fading entirely (unbounded voice).
        let (l, r) = vanilla_spatial_gains(&listener, [0.0, 0.0, 4.0], f32::INFINITY, 1.0);
        assert!(l > 0.6 && r > 0.6, "unbounded range must not fade: {l} {r}");
    }

    /// Vanilla's default distance law, sample-exact at 0, 8, 16 and 32 blocks
    /// for both volume regimes the wire can carry. The audible range is
    /// `attenuation_distance * max(volume, 1)` (16 × 1 = 16 for
    /// `volume = 1.0`, 16 × 2 = 32 for `volume = 2.0`) while the linear gain
    /// saturates at `clamp(volume * categoryVolume, 0, 1)` — so a `volume = 2.0`
    /// event keeps gain 1.0 and only reaches twice as far. Those two scalars are
    /// computed by the caller (`audio_out::sound_scalars` / `admit_voice`);
    /// this test feeds them in exactly as production does.
    #[test]
    fn vanilla_default_attenuation_is_the_openal_linear_rolloff() {
        let listener = listener_at(0.0, 0.0); // faces +Z ⇒ dead ahead, right = -X
        for (volume, range) in [(1.0_f32, 16.0_f32), (2.0_f32, 32.0_f32)] {
            let gain = volume.clamp(0.0, 1.0);
            // Coincident source: vanilla keeps full gain on both channels.
            let (l, r) = vanilla_spatial_gains(&listener, [0.0, 0.0, 0.0], range, gain);
            assert_eq!((l, r), (gain, gain), "coincident source, volume {volume}");
            for dist in [8.0_f32, 16.0, 32.0] {
                let fade = (1.0 - dist / range).clamp(0.0, 1.0);
                let expected = gain * fade * std::f32::consts::FRAC_1_SQRT_2;
                let (l, r) = vanilla_spatial_gains(&listener, [0.0, 0.0, dist], range, gain);
                assert!(
                    (l - r).abs() < 1e-6,
                    "dead-ahead source must pan center: {dist} m, volume {volume}"
                );
                assert!(
                    (l - expected).abs() < 1e-6 && (r - expected).abs() < 1e-6,
                    "vanilla linear rolloff at {dist} m, volume {volume}: \
                     got l={l} r={r}, want {expected}"
                );
            }
        }
        // The opt-in enhanced curve must never leak onto this path: at 8 of 16
        // blocks vanilla is exactly 0.5 linear, while the preset path's
        // inverse-distance × range product lands on 1/8 × 0.5.
        let (l, _) = vanilla_spatial_gains(&listener, [0.0, 0.0, 8.0], 16.0, 1.0);
        let vanilla = 0.5 * std::f32::consts::FRAC_1_SQRT_2;
        assert!(
            (l - vanilla).abs() < 1e-6,
            "vanilla default must be the linear fade: {l}"
        );
        assert!(
            (l - 0.0625 * std::f32::consts::FRAC_1_SQRT_2).abs() > 0.1,
            "vanilla path must not use the opt-in inverse-distance law: {l}"
        );
    }

    /// The enhanced distance laws stay opt-in: `Off` is the parity path,
    /// `Standard` voices are a strict passthrough for the caller's vanilla
    /// bound, and the inverse-distance law is a documented non-vanilla curve.
    #[test]
    fn enhanced_distance_laws_are_opt_in_only() {
        assert!(!SpatialAudioPreset::Off.enabled());
        for preset in [
            SpatialAudioPreset::Performance,
            SpatialAudioPreset::Realistic,
            SpatialAudioPreset::Ultra,
        ] {
            assert!(preset.enabled(), "{preset:?} is an opt-in tier");
        }
        // `Standard` must not attenuate on its own: the vanilla linear bound is
        // applied by [`vanilla_spatial_gains`] instead.
        assert_eq!(
            long_range_attenuation(8.0, SoundAcousticClass::Standard),
            1.0
        );
        assert_eq!(SoundAcousticClass::Standard.attenuation(8.0), 1.0);
        // The inverse-distance curve is explicitly non-vanilla: at 8 m the
        // linear law gives 0.5, this one gives 1 / (1 + 8 / 16) = 2/3.
        let long = SoundAcousticClass::LongRange {
            max_range_blocks: 16.0,
            ref_distance: 16.0,
        };
        assert!((long.attenuation(8.0) - 2.0 / 3.0).abs() < 1e-5);
        assert!((long.attenuation(8.0) - 0.5).abs() > 0.1);
    }

    /// Task 1: the free-range propagation law is exact — no delay inside
    /// 24 m, `(dist - 24) / 343` beyond it, and the 2.5 s cap for absurd
    /// coordinates.
    #[test]
    fn speed_of_sound_delay_samples_matches_free_range_law() {
        assert_eq!(speed_of_sound_delay_seconds(0.0), 0.0);
        assert_eq!(speed_of_sound_delay_seconds(24.0), 0.0);
        assert!(
            speed_of_sound_delay_seconds(24.0 + 1e-6) > 0.0
                && speed_of_sound_delay_seconds(24.0 + 1e-6) < 1e-6,
            "just past the free range must start the delay continuously"
        );
        let expected = (100.0 - SPEED_OF_SOUND_FREE_RANGE_M) / SPEED_OF_SOUND_M_S;
        assert!(
            (speed_of_sound_delay_seconds(100.0) - expected).abs() < 1e-6,
            "100 m delay must be (100-24)/343 s"
        );
        assert_eq!(
            speed_of_sound_delay_seconds(10_000.0),
            SPEED_OF_SOUND_DELAY_CAP_S,
            "extreme distance must cap at 2.5 s"
        );
        assert!(
            speed_of_sound_delay_samples(100.0, FS) > 10_000.0,
            "100 m must delay by thousands of samples at 48 kHz"
        );
    }

    /// Task 2: ISO-style distance×humidity×snow air absorption hits the
    /// reference anchors (~18 kHz near, ~2.5 kHz @100 m, ~700 Hz @300 m)
    /// and responds monotonically to humidity and snow cover.
    #[test]
    fn air_absorption_cutoff_hz_distance_humidity_snow_law() {
        let near = air_absorption_cutoff_hz(1.0, 0.5, 0.0);
        let d100 = air_absorption_cutoff_hz(100.0, 0.5, 0.0);
        let d300 = air_absorption_cutoff_hz(300.0, 0.5, 0.0);
        assert!(near > 17_000.0, "near field must stay ~18 kHz: {near}");
        assert!(
            (2_300.0..=2_700.0).contains(&d100),
            "100 m reference cutoff must be ~2.5 kHz: {d100}"
        );
        assert!(
            (650.0..=750.0).contains(&d300),
            "300 m reference cutoff must be ~700 Hz: {d300}"
        );
        assert!(d300 < d100 && d100 < near, "cutoff must fall with distance");
        let dry = air_absorption_cutoff_hz(100.0, 0.0, 0.0);
        let humid = air_absorption_cutoff_hz(100.0, 1.0, 0.0);
        assert!(
            humid < dry,
            "humid air must absorb highs sooner: dry={dry} humid={humid}"
        );
        let bare = air_absorption_cutoff_hz(100.0, 0.5, 0.0);
        let snow = air_absorption_cutoff_hz(100.0, 0.5, 1.0);
        assert!(
            snow < bare * 0.7,
            "full snow cover must damp highs strongly: bare={bare} snow={snow}"
        );
        assert!(air_absorption_cutoff_hz(f32::NAN, 0.5, 0.0).is_finite());
    }

    /// Task 3: valley probes produce at most two bounded, directional,
    /// low-passed slapback taps whose delays come from the extra path
    /// length — not a per-sound table.
    #[test]
    fn compute_valley_echo_taps_bounds_direction_and_delay() {
        let listener = [0.0, 0.0, 0.0];
        let source = [0.0, 0.0, -100.0];
        let probes = [
            // Ridge beyond the source on the -Z axis: short extra path.
            TerrainEchoProbe {
                distance_blocks: 120.0,
                azimuth_deg: 180.0,
            },
            // Ridge behind the listener on +Z: long extra path.
            TerrainEchoProbe {
                distance_blocks: 120.0,
                azimuth_deg: 0.0,
            },
            // Out-of-range probe must be ignored.
            TerrainEchoProbe {
                distance_blocks: 30.0,
                azimuth_deg: 90.0,
            },
        ];
        let taps = compute_valley_echo_taps(listener, source, &probes, FS);
        assert_eq!(taps.len(), 2, "only two strongest taps survive: {taps:?}");
        let first = taps[0];
        let second = taps[1];
        assert!(
            (first.delay_samples as f32 - 0.2 * FS as f32).abs() < 2.0,
            "near ridge should clamp to the 200 ms window: {}",
            first.delay_samples
        );
        assert!(
            (second.delay_samples as f32 - 0.7 * FS as f32).abs() < 64.0,
            "far ridge should land near 700 ms: {}",
            second.delay_samples
        );
        assert!(first.delay_samples < second.delay_samples);
        assert!(first.gain > second.gain, "shorter slapback stays stronger");
        assert!(first.gain > 0.0 && first.gain <= 0.2);
        assert!((0.9..=1.1).contains(&(first.direction[2].abs())));
        assert!(first.direction[2] < 0.0, "first ridge is on -Z");
        assert!(second.direction[2] > 0.0, "second ridge is on +Z");
        assert!(
            first.cutoff_hz >= 900.0 && first.cutoff_hz <= 2_600.0,
            "tap must be low-passed: {}",
            first.cutoff_hz
        );
        assert!(
            compute_valley_echo_taps(listener, source, &[], FS).is_empty(),
            "no probes must mean no echoes"
        );
    }

    /// Task 3 integration: installing valley probes on a live engine
    /// resolves taps, lazily allocates the long echo history, and the echo
    /// bus stays finite through a full impulse.
    #[test]
    fn valley_probes_wire_engine_echo_history() {
        let mut engine = engine_with([0.0, 0.0, -100.0], listener_at(0.0, 0.0));
        engine.set_environment(AcousticEnvironment {
            humidity: 0.5,
            snow_acoustic_absorption: 0.0,
            terrain_probes: vec![TerrainEchoProbe {
                distance_blocks: 120.0,
                azimuth_deg: 180.0,
            }],
        });
        assert!(
            engine.terrain_tap_count > 0,
            "a valid ridge probe must resolve at least one slapback tap"
        );
        assert!(
            !engine.terrain_hist.is_empty(),
            "the first resolved tap must allocate the long echo history"
        );
        let mut out = Vec::new();
        engine.process(&impulse(32768), &mut out);
        assert!(out.iter().all(|s| s.is_finite()));
        assert!(
            rms(&channel(&out, 0)) > 0.0 || rms(&channel(&out, 1)) > 0.0,
            "an impulse must still render through the echo-enabled engine"
        );
    }

    /// Task 4: `SoundAcousticClass::LongRange` is a smooth inverse-distance
    /// law with a smooth terminal fade — `Standard` never touches it.
    #[test]
    fn long_range_attenuation_inverse_distance_and_smooth_fade() {
        assert_eq!(
            long_range_attenuation(40.0, SoundAcousticClass::Standard),
            1.0
        );
        let class = SoundAcousticClass::LongRange {
            max_range_blocks: 100.0,
            ref_distance: 10.0,
        };
        assert!(
            (long_range_attenuation(0.0, class) - 1.0).abs() < 1e-6,
            "coincident long-range source must be unity"
        );
        let at_ref2 = long_range_attenuation(10.0, class);
        assert!(
            (at_ref2 - 0.5).abs() < 1e-5,
            "ref_distance is the half-gain point: {at_ref2}"
        );
        let before_fade = long_range_attenuation(80.0, class);
        let inside_fade = long_range_attenuation(95.0, class);
        let past_end = long_range_attenuation(100.0, class);
        assert!(inside_fade < before_fade, "terminal fade must reduce gain");
        assert_eq!(past_end, 0.0, "max_range must be silent");
        // Fade onset is smooth: gains just inside the window stay positive
        // and ordered, never a hard step.
        let a = long_range_attenuation(80.1, class);
        let b = long_range_attenuation(80.2, class);
        assert!(a > 0.0 && b > 0.0 && a >= b);
    }

    /// Task 5: aperture re-projection blends on the great-circle path,
    /// stays unit-length, and degrades safely for opposite vectors.
    #[test]
    fn reproject_diffracted_direction_blends_slerp_and_stays_unit() {
        let direct = [0.0, 0.0, 1.0];
        let aperture = [1.0, 0.0, 0.0];
        let d0 = reproject_diffracted_direction(direct, aperture, 0.0);
        let d1 = reproject_diffracted_direction(direct, aperture, 1.0);
        let dm = reproject_diffracted_direction(direct, aperture, 0.5);
        assert!((d0[2] - 1.0).abs() < 1e-6 && d0[0].abs() < 1e-6);
        assert!((d1[0] - 1.0).abs() < 1e-6 && d1[2].abs() < 1e-6);
        let expected = 0.5_f32.sqrt();
        assert!(
            (dm[0] - expected).abs() < 1e-4 && (dm[2] - expected).abs() < 1e-4,
            "45° slerp midpoint: {dm:?}"
        );
        let norm = norm3(dm);
        assert!((norm - 1.0).abs() < 1e-4, "reprojected direction must stay unit");
        let opposite = reproject_diffracted_direction([1.0, 0.0, 0.0], [-1.0, 0.0, 0.0], 0.5);
        assert!(opposite.iter().all(|v| v.is_finite()));
        assert!((norm3(opposite) - 1.0).abs() < 1e-4);
        let bad = reproject_diffracted_direction([f32::NAN; 3], aperture, 0.5);
        assert!(bad.iter().all(|v| v.is_finite()));
    }

    /// Task 6: the two-band elevation pinna is bit-flat at `elev == 0`,
    /// lifts the presence band overhead, and warms/lowers it below.
    #[test]
    fn elevation_pinna_filter_flat_at_zero_and_elevation_shelves() {
        let input = sine(8_000.0, 8192);
        let low_input = sine(500.0, 8192);
        // Flat: exact passthrough, not merely approximately unity.
        let mut flat = ElevationPinnaFilter::new(FS);
        flat.settle(1.0, FS);
        flat.set_elevation(0.0);
        flat.settle(1.0, FS);
        let mut out = Vec::with_capacity(input.len());
        for &s in &input {
            out.push(flat.process(s));
        }
        assert_eq!(
            out.iter().map(|s| s.to_bits()).collect::<Vec<_>>(),
            input.iter().map(|s| s.to_bits()).collect::<Vec<_>>(),
            "elevation 0 must be a bit-exact passthrough"
        );

        // Overhead: high band lifts, low band tucks slightly.
        let mut up = ElevationPinnaFilter::new(FS);
        up.set_elevation(PI * 0.5);
        up.settle(1.0, FS);
        let mut hf_out = Vec::new();
        for &s in &input {
            hf_out.push(up.process(s));
        }
        assert!(
            rms(&hf_out[2048..]) > rms(&input[2048..]) * 1.15,
            "overhead 8 kHz must get the presence lift"
        );
        let mut lf_out = Vec::new();
        for &s in &low_input {
            lf_out.push(up.process(s));
        }
        assert!(
            rms(&lf_out[2048..]) < rms(&low_input[2048..]) * 1.10,
            "overhead low band must not gain"
        );

        // Below: high band is cut, low-mid band emphasized.
        let mut down = ElevationPinnaFilter::new(FS);
        down.set_elevation(-PI * 0.5);
        down.settle(1.0, FS);
        let mut hf_down = Vec::new();
        for &s in &input {
            hf_down.push(down.process(s));
        }
        assert!(
            rms(&hf_down[2048..]) < rms(&input[2048..]) * 0.85,
            "below 8 kHz must be warm-filtered"
        );
        let mut lf_down = Vec::new();
        for &s in &low_input {
            lf_down.push(down.process(s));
        }
        assert!(
            rms(&lf_down[2048..]) > rms(&low_input[2048..]) * 1.10,
            "below low-mid band must be emphasized"
        );
    }

    /// Task 1 integration: a 100 m source's direct arrival lands at
    /// `dist / c` — the FIFO carries the beyond-24 m part while the history
    /// ring keeps only the near-field delay.
    #[test]
    fn distant_source_arrival_delay_matches_speed_of_sound() {
        let listener = listener_at(0.0, 0.0);
        let mut engine = engine_with([0.0, 0.0, 100.0], listener);
        let mut out = Vec::new();
        engine.process(&impulse(32768), &mut out);
        let l = channel(&out, 0);
        let peak = peak_index(&l);
        let expected = (100.0 / SPEED_OF_SOUND_M_S * FS as f32) as usize;
        assert!(
            peak.abs_diff(expected) < 80,
            "100 m impulse must arrive at ~{expected} samples, got {peak}"
        );
        assert!(
            rms(&l[..expected.saturating_sub(200)]) < rms(&l[expected - 40..expected + 40]) * 0.5,
            "distant source must stay silent before its arrival"
        );
    }

    /// Task 4 integration: a `volume > 1`-style long-range class stays
    /// audible past the vanilla linear range bound while `Standard` goes
    /// silent at the same bound.
    #[test]
    fn long_range_class_stays_audible_past_vanilla_bound() {
        let listener = listener_at(0.0, 0.0);
        let source = SoundSource {
            position: [0.0, 0.0, 40.0],
            ..SoundSource::default()
        };
        let mut standard = engine_with(source.position, listener);
        standard.set_max_range(32.0);
        let mut long = engine_with(source.position, listener);
        long.set_max_range(32.0);
        long.set_acoustic_class(SoundAcousticClass::LongRange {
            max_range_blocks: 64.0,
            ref_distance: 16.0,
        });
        let standard_loud = standard.subtitle_cue().loudness;
        let long_loud = long.subtitle_cue().loudness;
        assert!(
            standard_loud < 0.05,
            "standard voice must fade at the vanilla bound: {standard_loud}"
        );
        assert!(
            long_loud > 0.2,
            "long-range voice must remain audible at 40 m: {long_loud}"
        );
    }

    /// Task 6 integration + Off guarantee: even with every next-gen input
    /// installed, `SpatialAudioPreset::Off` is a bit-exact mono→stereo
    /// copy with zero DSP state touched.
    #[test]
    fn off_preset_stays_bit_clean_vanilla_with_next_gen_inputs() {
        let mut engine = SpatialAudioEngine::new(FS, SpatialAudioPreset::Off);
        engine.set_listener(listener_at(30.0, -20.0));
        engine.set_source(SoundSource {
            position: [10.0, -5.0, 80.0],
            velocity: [1.0, 0.0, 0.0],
        });
        engine.set_environment(AcousticEnvironment {
            humidity: 1.0,
            snow_acoustic_absorption: 1.0,
            terrain_probes: vec![TerrainEchoProbe {
                distance_blocks: 200.0,
                azimuth_deg: 45.0,
            }],
        });
        engine.set_acoustic_class(SoundAcousticClass::LongRange {
            max_range_blocks: 500.0,
            ref_distance: 8.0,
        });
        let input: Vec<f32> = (0..2048)
            .map(|i| ((i as f32) * 0.013).sin() * 0.37)
            .collect();
        let mut out = Vec::new();
        engine.process(&input, &mut out);
        assert_eq!(out.len(), input.len() * 2);
        for (i, &s) in input.iter().enumerate() {
            assert_eq!(
                out[2 * i].to_bits(),
                s.to_bits(),
                "Off left channel must be bit-exact at sample {i}"
            );
            assert_eq!(
                out[2 * i + 1].to_bits(),
                s.to_bits(),
                "Off right channel must be bit-exact at sample {i}"
            );
        }
    }

    #[test]
    fn acoustic_material_classifies_vanilla_and_compound_blocks() {
        for stone in [
            "minecraft:terracotta",
            "minecraft:tuff",
            "minecraft:calcite",
            "minecraft:deepslate",
            "minecraft:mud_bricks",
            "minecraft:sandstone",
            "minecraft:bedrock",
        ] {
            assert_eq!(
                AcousticMaterial::from_block_name(stone).class,
                MaterialClass::StoneLike,
                "{stone} must classify as StoneLike"
            );
        }
        assert_eq!(
            AcousticMaterial::from_block_name("minecraft:amethyst_block").class,
            MaterialClass::Glass
        );
        assert_eq!(
            AcousticMaterial::from_block_name("minecraft:oak_planks").class,
            MaterialClass::Wood
        );
        let parsed = parse_acoustic_classes_from_sound_facts(
            r#"{"groups":[{"step":"block.bamboo_wood.step"}],"blocks":[{"name":"bamboo_mosaic","group":0}]}"#,
        );
        assert_eq!(parsed.get("bamboo_mosaic"), Some(&MaterialClass::Wood));
        if !vanilla_sound_material_classes().is_empty() {
            assert_eq!(
                AcousticMaterial::from_block_name("minecraft:bamboo_mosaic").class,
                MaterialClass::Wood
            );
        }
        assert_eq!(
            AcousticMaterial::from_block_name("minecraft:mud").class,
            MaterialClass::Earth
        );
    }

    #[test]
    fn vanilla_spatial_gains_handles_coincident_and_non_finite_inputs() {
        let listener = ListenerPose {
            position: [1.0, 64.0, 2.0],
            yaw_deg: 0.0,
            pitch_deg: 0.0,
            ..ListenerPose::default()
        };
        assert_eq!(
            vanilla_spatial_gains(&listener, [1.0, 64.0, 2.0], 16.0, 0.75),
            (0.75, 0.75)
        );
        assert_eq!(
            vanilla_spatial_gains(&listener, [f32::NAN, 64.0, 2.0], 16.0, 1.0),
            (0.0, 0.0)
        );
        assert_eq!(
            vanilla_spatial_gains(&listener, [f32::INFINITY, 64.0, 2.0], 16.0, 1.0),
            (0.0, 0.0)
        );
        assert_eq!(
            vanilla_spatial_gains(&listener, [1.0, 64.0, 2.0], 16.0, f32::INFINITY),
            (0.0, 0.0)
        );
        assert_eq!(
            vanilla_spatial_gains(&listener, [1.0, 64.0, 2.0], 16.0, f32::NAN),
            (0.0, 0.0)
        );
        let nan_pose = ListenerPose {
            position: [0.0, 64.0, 0.0],
            yaw_deg: f32::NAN,
            pitch_deg: f32::INFINITY,
            ..ListenerPose::default()
        };
        let (l, r) = vanilla_spatial_gains(&nan_pose, [4.0, 64.0, 0.0], 16.0, 1.0);
        assert!(l.is_finite() && r.is_finite() && l >= 0.0 && r >= 0.0);
    }

    #[test]
    fn engine_update_geometry_and_reset_stay_finite_on_nan_and_inf() {
        let mut engine = SpatialAudioEngine::new(48_000, SpatialAudioPreset::Realistic);
        engine.set_listener(ListenerPose {
            position: [0.0, 64.0, 0.0],
            yaw_deg: f32::NAN,
            pitch_deg: f32::INFINITY,
            velocity: [f32::NAN, 0.0, 0.0],
            submerged: false,
        });
        engine.set_source(SoundSource {
            position: [f32::INFINITY, 64.0, 0.0],
            velocity: [0.0, f32::NAN, 0.0],
        });
        let input = [0.25f32; 64];
        let mut out = Vec::new();
        engine.process(&input, &mut out);
        assert!(
            out.iter().all(|s| s.is_finite()),
            "engine output must stay finite on NaN/Inf pose/source"
        );
        engine.reset();
        out.clear();
        engine.process(&[0.0f32; 64], &mut out);
        assert!(out.iter().all(|s| s.is_finite() && s.abs() < 1e-6));
    }
}
