// SPDX-License-Identifier: LGPL-3.0-or-later
//! Depth-stencil/blend state presets and shared frame-relative WGSL.

use super::*;

/// Depth-store policy for the final world pass. Tile-based deferred
/// renderers keep the depth attachment in on-chip tile memory: when no
/// later pass or readback consumes it, `Discard` skips the depth
/// writeback entirely. Everywhere else (and whenever a consumer exists)
/// the attachment is stored as before.
pub fn select_depth_store_op(
    paradigm: GpuComputeParadigm,
    needs_depth_readback: bool,
) -> wgpu::StoreOp {
    if needs_depth_readback {
        return wgpu::StoreOp::Store;
    }
    match paradigm {
        GpuComputeParadigm::TileBasedTbdr => wgpu::StoreOp::Discard,
        _ => wgpu::StoreOp::Store,
    }
}

/// Composed-world depth-store policy with explicit first-frame consumers.
/// `graph_depth_consumed` is the compiled render-graph answer once a frame
/// has run; before that, an active Hi-Z build or world-environment pass is
/// itself proof that depth must be stored. This keeps TBDR from discarding
/// the depth tile on the first frame before `world_env_pass` samples it.
pub fn select_composed_depth_store_op(
    paradigm: GpuComputeParadigm,
    graph_depth_consumed: Option<bool>,
    gpu_hiz_active: bool,
    world_env_active: bool,
) -> wgpu::StoreOp {
    let consumed = graph_depth_consumed.unwrap_or(gpu_hiz_active || world_env_active);
    select_depth_store_op(paradigm, consumed)
}

/// Minimal view of the shared frame UBO the shadow casters need: the
/// camera anchor/fraction pair (and `camera_pos` for absolute-space
/// consumers) at the same offsets `FrameUniforms` declares. The struct
/// deliberately stops before `view_proj_rel`/`shadow_rel` — casters read
/// their cascade matrices from the `shadow_rel` tail on their own group-0
/// uniform instead.
pub(super) const CASTER_FRAME_REL_WGSL: &str = r#"
struct FrameRelUniforms {
    view_proj: mat4x4<f32>,
    camera_pos: vec3<f32>,
    fog_start: f32,
    fog_color: vec3<f32>,
    fog_end: f32,
    _pad: vec4<f32>,
    camera_anchor: vec3<i32>,
    _pad_anchor: i32,
    camera_frac: vec3<f32>,
    _pad_frac: f32,
};
@group(1) @binding(0) var<uniform> frame_rel: FrameRelUniforms;
"#;

pub(crate) const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// Offscreen/UI-framebuffer pixel format.
pub const OFFSCREEN_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

pub(crate) fn depth_state(write: bool) -> wgpu::DepthStencilState {
    wgpu::DepthStencilState {
        format: DEPTH_FORMAT,
        depth_write_enabled: Some(write),
        depth_compare: Some(wgpu::CompareFunction::LessEqual),
        stencil: wgpu::StencilState::default(),
        bias: wgpu::DepthBiasState::default(),
    }
}

/// The distant LOD ring's depth state: test, write, and always lose.
///
/// The LOD pass draws after the opaque terrain and before the translucent
/// water, and its plates are coplanar with the real terrain they summarize
/// (a column's top face sits exactly where the summary's top quad does) plus
/// a `y + 1.0` skirt the `y + 0.875` water surface lives under. `LessEqual`
/// with no bias therefore let the summary overwrite real leaves and grass and
/// hide the water beneath it. A strict `Less` never wins the equal-depth
/// contest, and the positive bias (`constant: 2`, `slope_scale: 1.0`, no
/// clamp) pushes every surviving LOD fragment a little further back so a real
/// surface on either side always wins. Depth is still written, so the
/// translucent pass keeps testing against the LOD surface.
pub(super) fn lod_terrain_depth_stencil() -> wgpu::DepthStencilState {
    wgpu::DepthStencilState {
        format: DEPTH_FORMAT,
        depth_write_enabled: Some(true),
        depth_compare: Some(wgpu::CompareFunction::Less),
        stencil: wgpu::StencilState::default(),
        bias: wgpu::DepthBiasState {
            constant: 2,
            slope_scale: 1.0,
            clamp: 0.0,
        },
    }
}

/// `RenderType.lines()` depth state: vanilla layers line geometry with
/// `RenderStateShard.VIEW_OFFSET_Z_LAYERING` (`gfg$aF`), whose
/// `LayeringStateShard` scales the model-view matrix by `0.99975586`
/// (`1 - 1/4096`) so the outline wins the coplanar depth test against the
/// block face it traces. wgpu has no model-view stack, so the same pull
/// rides the depth bias: `-2` constant plus `-1.0` slope scale, clamped
/// at zero — a consistent near bias on every fragment of the quad.
pub(super) fn debug_line_depth_stencil() -> wgpu::DepthStencilState {
    wgpu::DepthStencilState {
        bias: wgpu::DepthBiasState {
            constant: -2,
            slope_scale: -1.0,
            clamp: 0.0,
        },
        ..depth_state(false)
    }
}

/// Squared distance from `camera` to the centre of section `coord`
/// (`coord * 16 + 8` per axis) — the translucent pass's far-to-near key.
pub(super) fn translucent_section_distance2(coord: SectionCoord, camera: [f32; 3]) -> f32 {
    let dx = coord.0 as f32 * 16.0 + 8.0 - camera[0];
    let dy = coord.1 as f32 * 16.0 + 8.0 - camera[1];
    let dz = coord.2 as f32 * 16.0 + 8.0 - camera[2];
    dx * dx + dy * dy + dz * dz
}

/// Far-to-near translucent order: descending squared centre distance,
/// ascending `coord` on ties so `HashMap` iteration order cannot leak
/// into the draw order.
pub(super) fn translucent_section_order(
    a: &(f32, SectionCoord),
    b: &(f32, SectionCoord),
) -> std::cmp::Ordering {
    b.0.partial_cmp(&a.0)
        .unwrap_or(std::cmp::Ordering::Equal)
        .then_with(|| a.1.cmp(&b.1))
}

pub(super) const ALPHA_BLEND: wgpu::BlendState = wgpu::BlendState {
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
};
