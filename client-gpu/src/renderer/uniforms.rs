// SPDX-License-Identifier: LGPL-3.0-or-later
//! Frame/section uniform packing and sky-grading tier selection.

use super::*;
use std::cell::Cell;

thread_local! {
    static LIVE_CLOCK_PARTIAL: Cell<f32> = const { Cell::new(0.0) };
}

/// Stage the frame clock's fractional tick for `calculateDarknessScale`'s
/// `(tickCount - partial) * PI * 0.025` cosine gate.
pub(in crate::renderer) fn set_live_clock_seconds(time_secs: f32) {
    let ticks = if time_secs.is_finite() {
        time_secs.max(0.0) * 20.0
    } else {
        0.0
    };
    let partial = (ticks - ticks.floor()).clamp(0.0, 1.0);
    LIVE_CLOCK_PARTIAL.with(|cell| cell.set(partial));
}

pub(in crate::renderer) fn live_clock_partial() -> f32 {
    LIVE_CLOCK_PARTIAL.with(|cell| cell.get())
}

/// `frame` uniform for both terrain WGSL modules. Mirrors `FrameUniforms`
/// in shaders.rs: WGSL rounds the struct to 16 B alignment, so the
/// camera-relative tail lands on the same 16 B boundaries here.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct FrameUniforms {
    pub view_proj: [[f32; 4]; 4],
    pub camera_pos: [f32; 3],
    pub fog_start: f32,
    pub fog_color: [f32; 3],
    pub fog_end: f32,
    pub _pad: [f32; 4],
    /// Camera-relative lane (WGSL `camera_anchor`/`camera_frac`): the eye
    /// split into an exact integer block anchor plus its sub-block
    /// fraction, so `section.origin_i - camera_anchor` is a small exact
    /// i32 difference at any world coordinate.
    pub camera_anchor: [i32; 3],
    pub _pad_anchor: i32,
    pub camera_frac: [f32; 3],
    pub _pad_frac: f32,
    /// `view_proj * T(camera_pos)` — maps camera-relative positions to
    /// clip space, keeping far-world terrain at f32 sub-millimeter
    /// precision instead of jittering on the absolute-position quantum.
    pub view_proj_rel: [[f32; 4]; 4],
}

/// `sky_frame` uniform (binding 1 of the sky dome's group 0): the vanilla
/// `ClientLevel.getSkyColor` the dome tints with, the `FogRenderer` output the
/// `position` shader fades that disc toward, and the `LevelRenderer.renderSky`
/// dimension branch.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(super) struct SkyFrameUniforms {
    /// `rgb` = `getSkyColor` in sRGB `0.0..=1.0` (the dome converts to
    /// linear), `a` = sky kind: `0` Overworld dome, `1` draw nothing (Nether
    /// or a sky-blocking medium), `2` End cube only.
    pub(super) color: [f32; 4],
    /// `rgb` = `FogRenderer.setupColor` in sRGB `0.0..=1.0` (its `FogColor`),
    /// `a` = `FogColor.a`, the weight `fog.glsl::linear_fog` scales the blend
    /// by.
    pub(super) fog: [f32; 4],
    /// `xy` = the `FogMode.FOG_SKY` `(start, end)` in blocks — the fog range
    /// `renderSky` runs before it draws the disc. `zw` unused.
    pub(super) fog_range: [f32; 4],
}

/// `sky_frame.color.a` lanes: the dome draws only for `0.0`; `1.0` is the
/// `SkyType.NONE` / sky-blocking-medium branch and `2.0` leaves the End cube
/// to `world_env_pass`.
pub(super) const SKY_KIND_NONE: f32 = 1.0;

pub(super) const SKY_KIND_END: f32 = 2.0;

/// Lowest block Y of the 1.21.1 Overworld/Nether height limits — the
/// `setupColor` void factor measures the eye against it.
pub(super) const VANILLA_MIN_BUILD_Y: i32 = -64;

/// The `SkyFogOutput` the frame UBO, the clear colour and the sky dome are all
/// built from, resolved once per frame. Falls back to the kernel's
/// `evaluate_sky_and_fog` sanitizer if any upstream channel is non-finite so
/// GPU frame uniforms can never be poisoned with `NaN`/`Inf`.
pub(super) fn frame_sky_output(state: &crate::atmosphere::VanillaSkyState, day_time: i64) -> SkyFogOutput {
    let finite_rgb = |rgb: [f32; 3]| rgb.iter().all(|c| c.is_finite());
    if !finite_rgb(state.sky_rgb)
        || !finite_rgb(state.fog_rgb)
        || !state.fog_range.0.is_finite()
        || !state.fog_range.1.is_finite()
    {
        return megu_kernel::entity_interp::evaluate_sky_and_fog(
            &megu_kernel::entity_interp::SkyFogInput {
                day_time,
                rain_level: 0.0,
                thunder_level: 0.0,
                view_distance: 192.0,
                biome_fog_color: [0.75, 0.85, 1.0],
                biome_fog_color_next: [0.75, 0.85, 1.0],
                biome_blend: 0.0,
                underwater: false,
                in_lava: false,
                powder_snow: false,
                blindness: 0.0,
                darkness: 0.0,
            },
        );
    }
    SkyFogOutput {
        celestial_angle: day_time.rem_euclid(24_000) as f32 / 24_000.0,
        star_brightness: crate::world_env_pass::vanilla_star_brightness(
            day_time.rem_euclid(24_000) as u64,
        ),
        sky_rgb: state.sky_rgb,
        fog_rgb: state.fog_rgb,
        fog_start: state.fog_range.0,
        fog_end: state.fog_range.1,
    }
}

/// `level.effects().constantAmbientLight()` as the `env.atmo.w` bit the
/// terrain vertex stage folds into `ClientLevel.getShade`: `1.0` in the
/// Nether's `NetherEffects`, `0.0` for every other dimension.
pub(super) fn constant_ambient_light_bit(dimension_kind: u8) -> f32 {
    if crate::lightmap::dimension_constant_ambient_light(dimension_kind) {
        1.0
    } else {
        0.0
    }
}

/// `FogRenderer.setupFog`'s `FogShape` as the `env.atmo.z` bit the terrain and
/// cloud fog stages switch the distance metric on: `1.0` selects vanilla's
/// `fog_cylindrical_distance = max(length(xz), abs(y))`, `0.0` the
/// `fog_spherical_distance = length(pos)` of everything that keeps the
/// `FOG_SPHERE` seed (lava, powder snow, the Nether's thick fog, blindness,
/// darkness).
pub(super) fn fog_shape_bit(shape: VanillaFogShape) -> f32 {
    match shape {
        VanillaFogShape::Cylindrical => 1.0,
        VanillaFogShape::Spherical => 0.0,
    }
}

/// The `CompositeEnvUniforms::atmo` lane for one frame.
///
/// `x`/`y` are reserved zero: the vanilla fog metric is the pure `smoothstep`
/// over `frame.fog_start..frame.fog_end` that `fog.glsl` applies, so no
/// density/exponential lane is published (the retired non-vanilla tier had no
/// producer and is gone rather than documented-but-unreachable). `z` carries
/// the frame's `FogShape` bit, `w` the `constantAmbientLight` bit the terrain
/// vertex stage folds into `ClientLevel.getShade`.
pub(super) fn composite_atmo_lane(fog_shape: VanillaFogShape, dimension_kind: u8) -> [f32; 4] {
    [
        0.0,
        0.0,
        fog_shape_bit(fog_shape),
        constant_ambient_light_bit(dimension_kind),
    ]
}

/// The live light-map state one frame resolves
/// [`crate::lightmap::LightTextureParams`] from.
///
/// Every field is a fact a producer already publishes, carried here explicitly
/// so the assembly of the light-map key has exactly one site:
///
/// * `world_time_ticks` — the world clock `ClientLevel.getSkyDarken` reads.
/// * `rain_level` / `thunder_level` — `ClientLevel.getRainLevel` /
///   `getThunderLevel`; both scale the sky brightness by `1 - level * 5/16`.
/// * `sky_flash_ticks` — `ClientLevel.getSkyFlashTime()`; non-zero forces the
///   sky term to `1.0` for the flash.
/// * `block_flicker`(+`_tick`) — `LightTexture.blockLightRedFlicker` and the
///   client tick it was advanced at, feeding `calculateDarknessScale`.
/// * `gamma_percent` — `Options.gamma` as the `50..=200` percentage.
/// * `night_vision` / `darkness` / `darken_world` — the three status-effect
///   lanes of [`GpuRenderer::set_light_effect_state`].
/// * `dimension_kind` — the `DimensionType` the ambient-light floor and
///   `forceBrightLightmap` come from.
#[derive(Clone, Copy, Debug)]
pub(super) struct LightTextureEnv {
    pub(super) world_time_ticks: u64,
    pub(super) rain_level: f32,
    pub(super) thunder_level: f32,
    pub(super) sky_flash_ticks: u32,
    pub(super) block_flicker: f32,
    pub(super) block_flicker_tick: u64,
    pub(super) gamma_percent: u16,
    pub(super) night_vision: f32,
    pub(super) darkness: f32,
    pub(super) darken_world: f32,
    pub(super) dimension_kind: u8,
}

impl Default for LightTextureEnv {
    /// The state a freshly built renderer starts from (clear Overworld noon,
    /// no weather, no effects) — the same values `GpuRenderer` is initialised
    /// with, so a test can vary one lane and keep the rest neutral.
    fn default() -> Self {
        Self {
            world_time_ticks: 6_000,
            rain_level: 0.0,
            thunder_level: 0.0,
            sky_flash_ticks: 0,
            block_flicker: 0.0,
            block_flicker_tick: 0,
            gamma_percent: 100,
            night_vision: 0.0,
            darkness: 0.0,
            darken_world: 0.0,
            dimension_kind: 0,
        }
    }
}

impl LightTextureEnv {
    /// `LightTexture.updateLightTexture`'s parameter block for this state.
    pub(in crate::renderer) fn params(self) -> crate::lightmap::LightTextureParams {
        let darkness_scale = 1.0_f32;
        crate::lightmap::LightTextureParams {
            // `getSkyDarken` folds both weather levels; `getSkyFlashTime() > 0`
            // then replaces the whole sky term with `1.0`.
            sky_darken: crate::lightmap::vanilla_sky_darken(
                self.world_time_ticks,
                self.rain_level,
                self.thunder_level,
            ),
            sky_flash: self.sky_flash_ticks > 0,
            block_flicker: self.block_flicker,
            gamma: crate::lightmap::LightTextureParams::gamma_from_percent(self.gamma_percent),
            night_vision_factor: self.night_vision,
            darkness_factor: self.darkness * darkness_scale,
            darkness_effect_scale: darkness_scale,
            darkness_pulse: crate::lightmap::darkness_pulse(
                self.block_flicker_tick,
                live_clock_partial(),
            ),
            darken_world: self.darken_world,
            ambient_light: crate::lightmap::dimension_ambient_light(self.dimension_kind),
            // The End's `forceBrightLightmap` gates the bright light map;
            // the Nether's `constantAmbientLight` is unrelated and reaches
            // the terrain stage through `env.atmo.w` instead.
            force_bright_lightmap: crate::lightmap::dimension_force_bright_lightmap(
                self.dimension_kind,
            ),
        }
    }
}

/// The Sky Quality tier, exactly as the sky/terrain-lit UBO publishes it in
/// `render_params.x` (`0` = `Shadows: Off`, the vanilla-parity rung).
///
/// This is the shadow preset's rung and nothing else; the composite world
/// reads the *visual style's* rung through [`effective_grading_tier`], which
/// is this value under `Vanilla` and floored at `2.0` under `MeguNatural`.
pub(super) fn sky_tier(quality: BuiltinShadowQuality) -> f32 {
    quality.config().shader_tier as f32
}

/// The grading rung a frame is *actually* shaded at, which is the shadow
/// preset's rung (`sky_tier`) except under `MeguNatural`.
///
/// `MeguNatural` presents every frame through the HDR/AgX/bloom chain, so its
/// receivers have to shade at a rung that chain was designed for: grading
/// vanilla's `Shadows: Off` output (tier `0`, no wetness, no foliage SSS, no
/// hemisphere bounce) through AgX + bloom is what washed the preset out. The
/// enhanced preset therefore floors the rung at `2.0` — shafts, wetness,
/// SSS and hemisphere bounce stay live with shadow maps off — while `Vanilla`
/// keeps `sky_tier` verbatim, i.e. exactly `0.0` at `Shadows: Off`.
///
/// This is the `CompositeEnvUniforms::tone.x` producer (both writers read it
/// and nothing else). The shadow UBO's `render_params.x` deliberately keeps
/// publishing the *preset's* rung: it is the shadow-mapped receiver's own
/// quality knob, and at `Shadows: Off` that receiver is not on this path at
/// all (the lightmap fallback tint runs instead).
pub(super) fn effective_grading_tier(style: VisualStylePreset, quality: BuiltinShadowQuality) -> f32 {
    match style {
        VisualStylePreset::Vanilla => sky_tier(quality),
        VisualStylePreset::MeguNatural => sky_tier(quality).max(2.0),
    }
}

/// Decode an sRGB-encoded `0.0..=1.0` RGB triple into linear light.
///
/// Vanilla's fog and clear colours are authored as `byte / 255`
/// (`Vec3.fromRGB24`, `FastColor.channelFromFloat`) and every consumer here is
/// linear: the frame uniform is mixed inside the world fragments and the
/// `_SRGB` attachment encodes the result once. So each producer decodes here,
/// at the boundary, and never in the shader.
pub(super) fn srgb_rgb_to_linear(rgb: [f32; 3]) -> [f32; 3] {
    rgb.map(megu_client_mesh::color::srgb_to_linear)
}

/// `section` uniform for both terrain WGSL modules (32 B).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct SectionUniforms {
    pub origin: [f32; 3],
    pub _pad0: f32,
    pub biome_tint: [f32; 3],
    pub biome_tint_strength: f32,
    /// Exact integer section min (`coord * EDGE`) — the camera-relative
    /// vertex decode subtracts `frame.camera_anchor` in i32 before
    /// widening to f32, so the origin never passes through an absolute
    /// f32 position.
    pub origin_i: [i32; 3],
    pub _pad_origin_i: i32,
}

pub(super) const TERRAIN_ATTRS: [wgpu::VertexAttribute; 3] = [
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Uint32,
        offset: 0,
        shader_location: 0,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Uint32,
        offset: 4,
        shader_location: 1,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Uint32,
        offset: 8,
        shader_location: 2,
    },
];

/// 12-byte `CompactVoxelVertex` stride -> `@location(0..2)` `u32` inputs —
/// the terrain pipelines' shared fetch format (`-25%` VRAM and vertex
/// fetch bandwidth vs the 16-byte `PackedVertex`). External shaderpack
/// modules authored against the old four-word input are rewritten to it
/// by [`compact_pack_terrain_wgsl`]; only packs without a matching
/// vertex input fall back to the built-in pipeline.
pub const TERRAIN_VERTEX_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<CompactVoxelVertex>() as wgpu::BufferAddress,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &TERRAIN_ATTRS,
};
