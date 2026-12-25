// SPDX-License-Identifier: LGPL-3.0-or-later
//! Seamless portal gates: stencil passes, composite WGSL, and the
//! half-space clip plane that keeps a portal view inside its aperture.

use super::*;

/// Maximum seamless gates one frame may stage into the portal pass —
/// mirrors the window's `PortalWorldView` registry cap; extra configs are
/// dropped at [`GpuRenderer::set_seamless_portal_pass_configs`], never
/// queued.
pub const MAX_SEAMLESS_PORTAL_GATES: usize = 8;

/// Maximum staged portal *views* one frame may hold: every
/// [`MAX_SEAMLESS_PORTAL_GATES`] gate at every
/// [`megu_proto::seamless_portal::MAX_PORTAL_RECURSION_DEPTH`] level. This is
/// the bound on [`GpuRenderer::portal_targets`], so a recursive staging set can
/// never ask for more destination targets than the renderer pre-allocates.
pub const MAX_SEAMLESS_PORTAL_VIEWS: usize =
    MAX_SEAMLESS_PORTAL_GATES * megu_proto::seamless_portal::MAX_PORTAL_RECURSION_DEPTH as usize;

/// WGSL for the seamless-gate stencil pass: rasterizes each registered
/// gate's aperture quad — already projected into main-camera NDC by
/// [`build_portal_camera_uniforms`] — into the pass's depth/stencil
/// attachment. One instanced draw per gate writes that gate's slot
/// (`instance_index` selects the uniform entry; the draw's instance range
/// start is the slot) as the stencil reference via `Replace`, so a later
/// masked pass can test `stencil == slot` per gate. No color attachment
/// and no fragment stage: the pass exists purely to mark the aperture
/// silhouette.
pub const PORTAL_STENCIL_WGSL: &str = r#"
struct PortalGate {
    view_proj: mat4x4<f32>,
    camera_pos: vec4<f32>,
    aperture_01: vec4<f32>,
    aperture_23: vec4<f32>,
    params: vec4<f32>,
};
struct PortalPassUniforms {
    header: vec4<u32>,
    gates: array<PortalGate, 8>,
};
@group(0) @binding(0) var<uniform> portal: PortalPassUniforms;

struct PortalVertexOut {
    @builtin(position) position: vec4<f32>,
};

// Quad corner order: bottom-left, bottom-right, top-right, top-left —
// triangles (0,1,2) and (0,2,3) cover the aperture exactly once.
const PORTAL_QUAD_ORDER: array<u32, 6> = array<u32, 6>(
    0u, 1u, 2u,
    0u, 2u, 3u,
);

@vertex fn vs_main(
    @builtin(vertex_index) vertex: u32,
    @builtin(instance_index) gate: u32,
) -> PortalVertexOut {
    // Off-screen sentinel: a gate index past `header.x` (or a degenerate
    // aperture the builder collapsed to (2, 2)) lands outside the clip
    // volume, so it rasterizes zero fragments and writes no stencil.
    var corner = vec2<f32>(2.0, 2.0);
    if gate < portal.header.x {
        let index = PORTAL_QUAD_ORDER[min(vertex, 5u)];
        let g = portal.gates[gate];
        switch index {
            case 0u: { corner = g.aperture_01.xy; }
            case 1u: { corner = g.aperture_01.zw; }
            case 2u: { corner = g.aperture_23.xy; }
            default: { corner = g.aperture_23.zw; }
        }
    }
    var out: PortalVertexOut;
    out.position = vec4<f32>(corner, 0.0, 1.0);
    return out;
}
"#;

/// WGSL for the seamless-gate composite pass: one fullscreen triangle
/// per gate samples that gate's destination-view texture and writes it
/// only where the stencil pass marked the aperture (`stencil == slot`,
/// set via `set_stencil_reference`). Depth testing is deliberately off —
/// the frame depth attachment (`Depth32Float`) carries no stencil plane,
/// so near-field occlusion of the portal image is a known wave-slice
/// limitation tracked for the depth-format unification follow-up.
/// Blend is disabled: the portal image is opaque scene content.
///
/// The same shader also draws the one-way *closing spatial rift*
/// ([`ClosingRiftEffect`]) for the gate it composites: `rift.params.x`
/// is the normalized aperture, so `1.0` (or an inactive
/// `rift.params.y == 0.0`) is byte-for-byte the plain full-frame portal
/// image, while `0.0 < aperture < 1.0` collapses the visible window
/// toward the aperture centre, discards everything outside it and tints
/// the surviving rim. The stencil mask still owns the exact aperture
/// silhouette; `rift.rect_ndc` only normalizes the collapse coordinate.
pub const PORTAL_COMPOSITE_WGSL: &str = r#"
@group(0) @binding(0) var portal_tex: texture_2d<f32>;
@group(0) @binding(1) var portal_samp: sampler;

// One-way seal state for the gate this composite group draws; see
// `PortalRiftUniformGpu` for the host-side layout.
struct PortalRift {
    // xy = aperture AABB min in NDC, zw = aperture AABB max in NDC.
    rect_ndc: vec4<f32>,
    // x = aperture (`1.0` open .. `0.0` sealed), y = active flag,
    // z = rim glow strength, w = rim width as a fraction of the aperture.
    params: vec4<f32>,
};
@group(0) @binding(2) var<uniform> rift: PortalRift;

struct PortalCompositeOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex fn vs_main(@builtin(vertex_index) vertex: u32) -> PortalCompositeOut {
    // Single oversized triangle covering the whole target.
    var corner = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let ndc = corner[vertex];
    var out: PortalCompositeOut;
    out.position = vec4<f32>(ndc, 0.0, 1.0);
    out.uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    return out;
}

@fragment fn fs_main(in: PortalCompositeOut) -> @location(0) vec4<f32> {
    let aperture = clamp(rift.params.x, 0.0, 1.0);
    if (rift.params.y > 0.5 && aperture < 1.0) {
        // Aperture-local coordinate: `0` at the rectangle centre, `±1` on
        // its edge.
        let span = max(rift.rect_ndc.zw - rift.rect_ndc.xy, vec2<f32>(1.0e-4, 1.0e-4));
        let ndc = vec2<f32>(in.uv.x * 2.0 - 1.0, 1.0 - in.uv.y * 2.0);
        let centred = (ndc - rift.rect_ndc.xy) / span * 2.0 - vec2<f32>(1.0);
        let outside = max(abs(centred.x), abs(centred.y));
        if (outside > aperture) {
            discard;
        }
        // Everything within one rim width of the surviving edge glows.
        let rim = 1.0 - smoothstep(0.0, max(rift.params.w, 1.0e-3), aperture - outside);
        let base = textureSample(portal_tex, portal_samp, in.uv).rgb;
        return vec4<f32>(mix(base, vec3<f32>(0.62, 0.24, 0.94), rim * rift.params.z), 1.0);
    }
    return textureSample(portal_tex, portal_samp, in.uv);
}
"#;

/// Rim glow strength the closing rift mixes into the aperture edge
/// (`rift.params.z`): a soft violet bloom, not a hard outline.
pub(super) const PORTAL_RIFT_RIM_GLOW: f32 = 0.55;

/// Rim width, as a fraction of the half aperture, that the closing rift
/// fades across (`rift.params.w`).
pub(super) const PORTAL_RIFT_RIM_WIDTH: f32 = 0.30;

/// `rift` uniform for [`PORTAL_COMPOSITE_WGSL`], field-for-field the WGSL
/// `PortalRift` struct: two `vec4` = 32 B, 16 B aligned.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub(super) struct PortalRiftUniformGpu {
    pub(super) rect_ndc: [f32; 4],
    pub(super) params: [f32; 4],
}

/// Pack the closing-rift composite uniform for one gate.
///
/// `rift == None` (or a finished effect) yields the inactive form —
/// `params.y == 0.0` — which the shader reads as "plain full-frame portal",
/// so the default path costs one 32 B uniform write and no extra pass.
/// `aperture_ndc` is that gate's four NDC aperture corners; their axis-aligned
/// span is the collapse coordinate's normalization window.
pub(super) fn pack_portal_rift_uniform(
    rift: Option<&ClosingRiftEffect>,
    aperture_ndc: &[[f32; 2]; 4],
) -> PortalRiftUniformGpu {
    let mut min = [f32::INFINITY; 2];
    let mut max = [f32::NEG_INFINITY; 2];
    for corner in aperture_ndc {
        for axis in 0..2 {
            if corner[axis] < min[axis] {
                min[axis] = corner[axis];
            }
            if corner[axis] > max[axis] {
                max[axis] = corner[axis];
            }
        }
    }
    if !min.iter().chain(max.iter()).all(|v| v.is_finite()) {
        min = [0.0; 2];
        max = [0.0; 2];
    }
    let active = match rift {
        Some(effect) if effect.is_active() => effect,
        _ => {
            return PortalRiftUniformGpu {
                rect_ndc: [min[0], min[1], max[0], max[1]],
                params: [1.0, 0.0, 0.0, 0.0],
            };
        }
    };
    PortalRiftUniformGpu {
        rect_ndc: [min[0], min[1], max[0], max[1]],
        params: [
            active.aperture(),
            1.0,
            PORTAL_RIFT_RIM_GLOW,
            PORTAL_RIFT_RIM_WIDTH,
        ],
    }
}

/// One seamless gate's destination-view configuration for the portal
/// render pass, built by [`build_portal_camera_uniforms`] (a view seen
/// directly from the frame camera) or [`build_nested_portal_camera_uniforms`]
/// (a view nested inside another staged view).
#[derive(Clone, Copy, Debug, Default)]
pub struct SeamlessPortalPassConfig {
    /// `SeamlessGateSpec::gate_id` — selects the stencil slot (`index + 1`).
    pub gate_id: u64,
    /// Destination camera `projection * view`, column-major [`Mat4`]
    /// (WGSL `mat4x4<f32>` upload order) with the oblique near plane
    /// already folded into row 2 by [`oblique_clip_projection`].
    pub view_proj: Mat4,
    /// Virtual camera eye in destination-dimension coordinates.
    pub camera_pos: [f32; 3],
    /// Chain position inside this frame's staging set: `0` is a view seen
    /// directly from the frame camera, `n + 1` is seen through the staged
    /// view at depth `n`. Every level is a full destination render pass,
    /// so the renderer renders deepest-first and composites each level
    /// into the level above it.
    pub depth: u8,
    /// Index, in this frame's staged set, of the view this one is nested
    /// inside; ignored at `depth == 0`. [`GpuRenderer::set_seamless_portal_recursive_views`]
    /// relies on it to schedule the nested composites.
    pub parent_index: usize,
    /// Recursion budget the gate granted: `spec.max_recursion.min(2)` —
    /// every level is a full destination render pass, so the client
    /// clamps harder than the wire cap (`MAX_GATE_RECURSION = 8`).
    pub recursion_depth: u8,
    /// Destination view camera in [`Camera`] form (position, yaw/pitch
    /// and roll reconstructed from the virtual basis) — feeds
    /// [`ComposedWorldTarget::camera`] for the portal scene pass; its
    /// `view_projection` is *not* used for draws (`view_proj` above
    /// carries the oblique clip instead).
    pub camera: Camera,
    /// Source-gate aperture as four NDC-space `(x, y)` corners under the
    /// observing camera (the frame camera at `depth == 0`, the parent
    /// view's destination camera deeper in) — the stencil silhouette. A
    /// gate whose rectangle is degenerate or fully behind the eye
    /// collapses to an off-screen point and rasterizes nothing.
    pub aperture_ndc: [[f32; 2]; 4],
    /// Raw `DimId` slot of the dimension this destination view renders —
    /// stamped by the window from the PLK1 gate table (`gate.target_dim`),
    /// `None` when the gate has no aeronautics link. Feeds
    /// [`ComposedWorldTarget::subworld_dim`] so sub-world geometry outside
    /// the destination dimension is skipped.
    pub subworld_dim: Option<u32>,
}

/// Rebuild a [`Camera`] from a [`PortalVirtualCamera`]: yaw/pitch come
/// from the forward axis exactly like [`Camera::forward_vector`] inverts
/// them, and `roll_rad` is the signed angle between the virtual right
/// axis and the roll-free camera basis — the same quantity
/// [`Camera::view_matrix`]'s roll rotation reproduces. FOV and clip
/// planes inherit `template` (already vanilla-normalized by the caller).
pub(super) fn camera_from_portal_virtual(vcam: &PortalVirtualCamera, template: &Camera) -> Camera {
    let f = vcam.forward;
    let pitch_deg = f[1].clamp(-1.0, 1.0).asin().to_degrees();
    let yaw_deg = f[0].atan2(-f[2]).to_degrees();
    let probe = Camera {
        position: template.position,
        yaw_deg,
        pitch_deg,
        fov_deg: template.fov_deg,
        roll_rad: 0.0,
        near: template.near,
        far: template.far,
    };
    let s0 = probe.right_vector();
    let u0 = probe.up_vector();
    let roll_rad = vcam
        .right
        .iter()
        .zip(u0.iter())
        .map(|(a, b)| a * b)
        .sum::<f32>()
        .atan2(
            vcam.right
                .iter()
                .zip(s0.iter())
                .map(|(a, b)| a * b)
                .sum::<f32>(),
        );
    Camera {
        position: vcam.pos.map(|v| v as f32),
        yaw_deg,
        pitch_deg,
        roll_rad,
        ..probe
    }
}

/// `gates[i]` entry of [`PortalPassUniformBlock`], field-for-field the
/// WGSL `PortalGate` struct: `mat4x4` (64 B) + `vec4` (16 B) +
/// `array<vec2<f32>, 4>` (32 B) + `vec4` (16 B) = 128 B, 16 B aligned.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(super) struct PortalGateUniformGpu {
    pub(super) view_proj: [[f32; 4]; 4],
    pub(super) camera_pos: [f32; 4],
    pub(super) aperture: [f32; 8],
    pub(super) params: [f32; 4],
}

/// `portal` uniform for [`PORTAL_STENCIL_WGSL`]: `header.x` is the active
/// gate count, `header.yzw` reserved; `gates` is fixed at
/// [`MAX_SEAMLESS_PORTAL_GATES`] entries so the WGSL array bound and the
/// host stride can never disagree. 16 + 8 * 128 = 1040 B, 16 B aligned.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(super) struct PortalPassUniformBlock {
    pub(super) header: [u32; 4],
    pub(super) gates: [PortalGateUniformGpu; MAX_SEAMLESS_PORTAL_GATES],
}

/// GPU resources for the seamless portal passes: the stencil-mask
/// pipeline + uniform block + bind group, the composite blit pipeline +
/// texture bind-group layout + sampler (created once), the shared
/// [`PortalRiftUniformGpu`] buffer every composite bind group binds, and the
/// per-size `Depth24PlusStencil8` aperture-mask attachment.
pub(super) struct SeamlessPortalPassGpu {
    pub(super) stencil_pipeline: wgpu::RenderPipeline,
    pub(super) stencil_uniforms: wgpu::Buffer,
    pub(super) stencil_bind_group: wgpu::BindGroup,
    pub(super) composite_pipeline: wgpu::RenderPipeline,
    pub(super) composite_layout: wgpu::BindGroupLayout,
    pub(super) sampler: wgpu::Sampler,
    /// Closing-rift state for whichever one-way gate the current composite
    /// group draws; the inactive form renders the plain full-frame portal.
    pub(super) rift_uniforms: wgpu::Buffer,
    // `stencil_view` keeps the `Depth24PlusStencil8` texture alive — no
    // separate `wgpu::Texture` handle is retained.
    pub(super) stencil_view: wgpu::TextureView,
    pub(super) size: (u32, u32),
}

/// One gate's destination-view render target: an RGBA texture at the
/// world-pass resolution plus the composite bind group sampling it.
/// Entries persist across frames and grow/shrink with the active gate
/// count — a gate that vanishes simply stops being drawn.
pub(super) struct PortalTargetGpu {
    // `view`/`bind_group` keep the RGBA texture alive — no separate
    // `wgpu::Texture` handle is retained.
    pub(super) view: wgpu::TextureView,
    pub(super) bind_group: wgpu::BindGroup,
    pub(super) size: (u32, u32),
}

/// Which staged views one masked composite group draws onto a single target.
///
/// A group is the whole set a target needs: the shallowest depth for the frame
/// target, or one level's children for a parent's destination target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PortalGroupSelect {
    /// Views seen directly from the frame camera, at this depth — the group
    /// composited onto the frame (or reduced-resolution world) target.
    Root { depth: u8 },
    /// Views nested inside the staged view at `parent`, one level deeper.
    Children { parent: usize, depth: u8 },
}

/// Whether `config` belongs to the masked composite group `select`.
pub(super) fn portal_group_matches(select: PortalGroupSelect, config: &SeamlessPortalPassConfig) -> bool {
    match select {
        PortalGroupSelect::Root { depth } => config.depth == depth,
        PortalGroupSelect::Children { parent, depth } => {
            config.depth == depth && config.parent_index == parent
        }
    }
}

/// Depth window a staged view set spans: `(shallowest, deepest)`, or `None`
/// when nothing is staged.
///
/// Views at the shallowest level composite onto the frame target; every deeper
/// level composites into its parent's destination target, deepest first — the
/// order [`GpuRenderer::encode_seamless_portal_destination_passes`] walks.
/// A flat staging set (the non-recursive path) answers `(d, d)` for its single
/// level, so the recursive machinery degenerates to exactly the old one hop.
pub(super) fn portal_depth_bounds(configs: &[SeamlessPortalPassConfig]) -> Option<(u8, u8)> {
    let mut shallowest: Option<u8> = None;
    let mut deepest: Option<u8> = None;
    for config in configs {
        shallowest = Some(shallowest.map_or(config.depth, |depth: u8| depth.min(config.depth)));
        deepest = Some(deepest.map_or(config.depth, |depth: u8| depth.max(config.depth)));
    }
    Some((shallowest?, deepest?))
}

/// `gates[slot]` uniform for one staged view: field-for-field the WGSL
/// `PortalGate` struct, aperture corners included in
/// `PORTAL_QUAD_ORDER`.
pub(super) fn portal_gate_uniform(config: &SeamlessPortalPassConfig) -> PortalGateUniformGpu {
    let mut gate = PortalGateUniformGpu {
        view_proj: config.view_proj,
        camera_pos: [
            config.camera_pos[0],
            config.camera_pos[1],
            config.camera_pos[2],
            0.0,
        ],
        aperture: [0.0; 8],
        params: [f32::from(config.recursion_depth), 0.0, 0.0, 0.0],
    };
    for (corner, xy) in gate
        .aperture
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip(config.aperture_ndc)
    {
        corner.copy_from_slice(&xy);
    }
    gate
}

/// Half-space clip plane for a body straddling a seamless gate, in the
/// `clip_keep` convention of [`CompositeDrawUniforms`] and the `lit_fs`
/// discard guard.
///
/// `keep_normal` points into the half-space that survives and
/// `plane_point` is any point on the cut plane. The result is the unit
/// normal plus `w = -dot(xyz, plane_point)`, so a fragment at world `p` is
/// kept exactly when `dot(p, xyz) + w >= 0.0` — the expression the
/// fragment stage evaluates before it discards. Because the two halves of
/// a straddling airship/contraption carry opposite normals, both rasterize
/// up to the same plane and the seam stays single-writer.
///
/// A degenerate plane — zero-length, non-finite normal, or a non-finite
/// point — returns [`PORTAL_CLIP_DISABLED`]: a body that cannot state a
/// plane is drawn whole on the vanilla path, never as a silently clipped
/// half.
pub fn portal_half_space_clip_plane(plane_point: [f32; 3], keep_normal: [f32; 3]) -> [f32; 4] {
    let len_sq = keep_normal.iter().map(|c| c * c).sum::<f32>();
    if !len_sq.is_finite() || len_sq <= f32::EPSILON * f32::EPSILON {
        return PORTAL_CLIP_DISABLED;
    }
    if !plane_point.iter().all(|c| c.is_finite()) {
        return PORTAL_CLIP_DISABLED;
    }
    let inv = 1.0 / len_sq.sqrt();
    let n = [
        keep_normal[0] * inv,
        keep_normal[1] * inv,
        keep_normal[2] * inv,
    ];
    let w = -(n[0] * plane_point[0] + n[1] * plane_point[1] + n[2] * plane_point[2]);
    if !n.iter().all(|c| c.is_finite()) || !w.is_finite() {
        return PORTAL_CLIP_DISABLED;
    }
    [n[0], n[1], n[2], w]
}

/// Compute the destination camera + stencil aperture for one seamless
/// gate against `main_camera` — the frame's render camera *before*
/// [`Camera::with_vanilla_clip_planes`]; the clip-plane normalization is
/// applied here so the projection matches `set_camera`'s frame UBO
/// exactly.
///
/// The destination `view_proj` comes from
/// [`portal_virtual_camera`] (exact depth-mirroring portal transform)
/// followed by [`oblique_clip_projection`] with the gate plane expressed
/// in the virtual camera's own view space — the destination world is
/// clipped at the portal rectangle with no depth leak. `aspect` is the
/// render target's width/height.
///
/// Returns `None` only when the result would carry a non-finite matrix —
/// the proto helpers are total (they sanitize degenerate gate frames to a
/// canonical `+Z` rectangle), so a `None` means the inputs were beyond
/// repair rather than merely unusual.
pub fn build_portal_camera_uniforms(
    main_camera: &Camera,
    gate: &SeamlessGateSpec,
    aspect: f32,
) -> Option<SeamlessPortalPassConfig> {
    build_portal_view_config(main_camera, gate, aspect, 0, 0)
}

/// Compute the destination camera + stencil aperture for a seamless gate
/// seen *through* another staged view — the recursive-portal sibling of
/// [`build_portal_camera_uniforms`].
///
/// `observer` is the camera that looks through the gate: the parent view's
/// destination [`SeamlessPortalPassConfig::camera`] for a nested level, so the
/// new view's `view_proj` and its aperture both come out in the *parent's*
/// frame — exactly what the nested composite pass needs. `depth` and
/// `parent_index` are carried into the config for
/// [`GpuRenderer::set_seamless_portal_recursive_views`].
pub fn build_nested_portal_camera_uniforms(
    observer: &Camera,
    gate: &SeamlessGateSpec,
    aspect: f32,
    depth: u8,
    parent_index: usize,
) -> Option<SeamlessPortalPassConfig> {
    build_portal_view_config(observer, gate, aspect, depth, parent_index)
}

/// Shared body of [`build_portal_camera_uniforms`] and
/// [`build_nested_portal_camera_uniforms`]: one destination view, clipped at
/// the gate rectangle, with `observer` as the eye that looks through it.
pub(super) fn build_portal_view_config(
    observer: &Camera,
    gate: &SeamlessGateSpec,
    aspect: f32,
    depth: u8,
    parent_index: usize,
) -> Option<SeamlessPortalPassConfig> {
    let observer_clip = observer.with_vanilla_clip_planes();
    let vcam = portal_virtual_camera(
        observer.position.map(f64::from),
        observer.forward_vector(),
        observer.up_vector(),
        gate,
    );
    // Destination view matrix, the same column-major layout
    // `Camera::view_matrix` emits: columns are (right, up, -forward) and
    // the translation row is -dot(axis, eye) / +dot(forward, eye).
    let (f, u, s) = (vcam.forward, vcam.up, vcam.right);
    let e = vcam.pos.map(|v| v as f32);
    let view: Mat4 = [
        [s[0], u[0], -f[0], 0.0],
        [s[1], u[1], -f[1], 0.0],
        [s[2], u[2], -f[2], 0.0],
        [
            -(s[0] * e[0] + s[1] * e[1] + s[2] * e[2]),
            -(u[0] * e[0] + u[1] * e[1] + u[2] * e[2]),
            f[0] * e[0] + f[1] * e[1] + f[2] * e[2],
            1.0,
        ],
    ];
    let proj = observer_clip.projection_matrix(aspect);
    let clipped_proj_rm =
        oblique_clip_projection(view_proj_row_major(&proj), vcam.near_clip_plane_view);
    // Back to column-major before multiplying with `view` for WGSL `mat4x4<f32>` upload.
    let mut clipped_proj: Mat4 = [[0.0f32; 4]; 4];
    for col in 0..4 {
        for row in 0..4 {
            clipped_proj[col][row] = clipped_proj_rm[row][col];
        }
    }
    let view_proj_out = mat4_mul(&clipped_proj, &view);
    // Source-gate rectangle corners -> observing camera clip -> NDC: the
    // stencil silhouette is exactly the aperture as the observer sees it.
    // Corner order is gate-local (right, up): bottom-left, bottom-right,
    // top-right, top-left — matching PORTAL_QUAD_ORDER.
    let frame = gate.source_frame();
    let main_view_proj = mat4_mul(&proj, &observer_clip.view_matrix());
    let mut aperture_ndc = [[2.0f32; 2]; 4];
    let mut degenerate = !e.iter().all(|v| v.is_finite());
    for (i, (sx, sy)) in [(-1.0f32, -1.0f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
        .iter()
        .enumerate()
    {
        let corner = [
            frame.center[0]
                + f64::from(frame.right[0]) * f64::from(frame.half_width) * f64::from(*sx)
                + f64::from(frame.up[0]) * f64::from(frame.half_height) * f64::from(*sy),
            frame.center[1]
                + f64::from(frame.right[1]) * f64::from(frame.half_width) * f64::from(*sx)
                + f64::from(frame.up[1]) * f64::from(frame.half_height) * f64::from(*sy),
            frame.center[2]
                + f64::from(frame.right[2]) * f64::from(frame.half_width) * f64::from(*sx)
                + f64::from(frame.up[2]) * f64::from(frame.half_height) * f64::from(*sy),
        ];
        let clip = mat4_mul_vec4(
            &main_view_proj,
            [corner[0] as f32, corner[1] as f32, corner[2] as f32, 1.0],
        );
        // `w <= 0` puts the corner behind the eye: extrapolating NDC would
        // mirror the silhouette, so the whole quad collapses off-screen
        // instead — a partially-visible gate is a server-side contract
        // violation this pass refuses to guess at.
        let in_front = clip[3] > 0.0;
        if !in_front || !clip.iter().all(|v| v.is_finite()) {
            degenerate = true;
            break;
        }
        aperture_ndc[i] = [clip[0] / clip[3], clip[1] / clip[3]];
    }
    if degenerate {
        aperture_ndc = [[2.0; 2]; 4];
    }
    if !view_proj_out.iter().flatten().all(|v| v.is_finite()) {
        return None;
    }
    Some(SeamlessPortalPassConfig {
        gate_id: gate.gate_id,
        view_proj: view_proj_out,
        camera_pos: e,
        depth,
        parent_index,
        recursion_depth: gate.max_recursion.min(2),
        camera: camera_from_portal_virtual(&vcam, &observer_clip),
        aperture_ndc,
        // Stamped by the caller that owns the portal link table; the bare
        // camera-uniform builder has no dimension authority of its own.
        subworld_dim: None,
    })
}
