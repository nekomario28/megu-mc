// SPDX-License-Identifier: LGPL-3.0-or-later
//! 6-DOF rigid-body sub-world rendering for Create contraptions and
//! Aeronautics airships/spacecraft, plus GPU-instanced mechanical part
//! batching (cogwheels, shafts, chests).
//!
//! CPU side: [`SubWorldTransform`] (quaternion -> column-major `mat4x4`),
//! [`SubWorldRenderEntry`]/[`SubWorldRenderBank`] (the authoritative
//! sub-world scene table), and [`InstancedPartRecord`]/[`InstancedPartBatch`]
//! (the `client-port::ber_instancing`-style shared-template instance stream).
//!
//! GPU side: [`SubWorldGpuCache`] keeps one vertex/index buffer pair per
//! live sub-world plus one instance buffer per `mesh_kind`, re-uploading only
//! entries whose `dirty` flag is set, so a steady frame allocates nothing.
//!
//! The WGSL modules [`COMPOSITE_TERRAIN_WGSL`] and [`COMPOSITE_LIT_WGSL`]
//! drive the composed frame: packed-vertex terrain with smooth chunk fade
//! and VFX1 colored point lights, and `TerrainVertex` sub-world/cloud/planet
//! geometry transformed by a per-draw `view_proj * model` uniform.

use std::borrow::Cow;
use std::collections::BTreeMap;

use bytemuck::{Pod, Zeroable};
use megu_client_mesh::ber_instancing::VanillaParticleQuad;
use megu_client_mesh::builtin_shadow_wgsl::VfxLightUniforms;
use megu_client_mesh::dir_basis::DIR_BASIS;
use megu_client_mesh::compact_vertex::{
    pack_baked_quad, BakedQuadInput, CompactVoxelVertex, PACKED_BAKED_QUAD_BYTES,
    PACKED_BAKED_QUAD_WORDS,
};
use megu_client_mesh::{BerInstanceData, Direction, SectionCoord, EDGE};
use megu_core::coords::CoordMap;
use megu_proto::subworld_wire::{
    pivot_adjusted_position, SubworldFrameMode, SubworldSyncFrame as WireSubworldSyncFrame,
};

use crate::subworld_sync::{SubWorldPose, SubWorldPoseInterpolator, SubWorldSyncFrame};

use crate::{mat4_mul, Mat4};

// ---------------------------------------------------------------------------
// Shared lit-geometry vertex (`position`/`normal`/`albedo`/`uv`)
// ---------------------------------------------------------------------------

/// World-space lit vertex for sub-worlds, voxel clouds, and cubic
/// planets/suns. 32 bytes — down from the original 48 — cutting vertex
/// bandwidth and VRAM per lit vertex by a third; bound as
/// `@location(0..2, 7..8)` inputs in [`COMPOSITE_LIT_WGSL`].
///
/// `position`/`uv` keep full `f32` precision (any quantization error
/// there is a silhouette seam or a texture swim, both pixel-visible);
/// `normal`/`albedo` pack into one `u32` each because lighting tolerates
/// byte-precision direction and color error far below display
/// quantization.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct TerrainVertex {
    /// Position in the draw's model space (blocks).
    pub position: [f32; 3],
    /// Unit outward normal in model space, octahedral-encoded into two
    /// `unorm16` lanes (`x` in bits 0..16, `y` in bits 16..32).
    /// [`pack_normal_octahedral`]/[`unpack_normal_octahedral`] round-trip
    /// it; the vertex shader's `unpack_oct_normal` decodes the same
    /// words.
    pub packed_normal: u32,
    /// Linear-ish albedo `0.0..=1.0` per channel as `unorm8x3` rgb
    /// (bytes 0..3), plus a material-flags byte (bits 24..32) reserved
    /// for cutout/emissive tagging — `0` today.
    pub packed_albedo: u32,
    /// Original unwrapped sprite UV, including fractional texel geometry.
    pub uv: [f32; 2],
    /// Index into the uploaded atlas rectangle table. `u32::MAX` is untextured.
    pub atlas_index: u32,
}

const _: () = assert!(
    std::mem::size_of::<TerrainVertex>() == 32,
    "TerrainVertex must stay 32 bytes"
);

impl TerrainVertex {
    /// Full-precision constructor: quantizes `normal`/`albedo` into their
    /// packed GPU words. Non-finite inputs fail closed — a non-finite or
    /// zero normal packs as `+Y`, non-finite albedo channels as `0`.
    pub fn new(
        position: [f32; 3],
        normal: [f32; 3],
        albedo: [f32; 3],
        uv: [f32; 2],
        atlas_index: u32,
    ) -> Self {
        Self {
            position,
            packed_normal: pack_normal_octahedral(normal),
            packed_albedo: pack_albedo_unorm8x4(albedo, 0),
            uv,
            atlas_index,
        }
    }

    /// Unpacked unit model-space normal (`+Y` when `packed_normal` is a
    /// degenerate word).
    pub fn normal(&self) -> [f32; 3] {
        unpack_normal_octahedral(self.packed_normal)
    }

    /// Re-pack `normal` into `packed_normal` (the read-modify-write path
    /// the CPU-side vertex reorientation helpers take).
    pub fn set_normal(&mut self, normal: [f32; 3]) {
        self.packed_normal = pack_normal_octahedral(normal);
    }

    /// Unpacked `0.0..=1.0` albedo rgb.
    pub fn albedo(&self) -> [f32; 3] {
        unpack_albedo_unorm8x4(self.packed_albedo)
    }

    /// Re-pack `albedo` into `packed_albedo`, preserving the reserved
    /// material-flags byte.
    pub fn set_albedo(&mut self, albedo: [f32; 3]) {
        self.packed_albedo = pack_albedo_unorm8x4(albedo, self.material_flags());
    }

    /// Reserved material-flags byte (`packed_albedo` bits 24..32).
    ///
    /// Shaped-terrain vertices spend the same byte on their raw world
    /// light instead — see [`Self::set_world_light`]; the per-draw
    /// `CompositeDrawUniforms::params[2]` mode word selects which
    /// reading `lit_fs` uses.
    pub fn material_flags(&self) -> u8 {
        (self.packed_albedo >> 24) as u8
    }

    /// Write the material-flags byte, preserving packed rgb.
    pub fn set_material_flags(&mut self, flags: u8) {
        self.packed_albedo = (self.packed_albedo & 0x00ff_ffff) | (u32::from(flags) << 24);
    }

    /// Raw world light for this vertex as `(block_light, sky_light)`
    /// nibbles — the `UV2` pair Vanilla's terrain vertex carries.
    pub fn world_light(&self) -> (u8, u8) {
        let byte = self.material_flags();
        (byte >> 4, byte & 0x0f)
    }

    /// Store the raw `(block_light, sky_light)` nibbles this vertex
    /// samples the light map at, in the flags byte: the 32-byte record
    /// has no other spare lane, and `lit_fs` only reads the byte as
    /// material flags for draws that do not opt into vertex lighting.
    pub fn set_world_light(&mut self, block_light: u8, sky_light: u8) {
        self.set_material_flags((block_light.min(15) << 4) | sky_light.min(15));
    }
}

/// Shaped-terrain `atlas_index` flag selecting vanilla
/// `RenderType.cutoutMipped()`'s `0.5` alpha test instead of
/// `RenderType.cutout()`'s `0.1`.
///
/// The vertex record has no spare flags bit in that lane — the shaped
/// terrain upload spends `packed_albedo`'s whole flags byte on the raw
/// `(block, sky)` light nibbles — so the render type rides above the
/// sprite index, which never reaches this bit (see
/// [`SHAPED_SPRITE_INDEX_MASK`]). `ItemBlockRenderTypes` resolves the bit
/// per block state, data-driven, and the shaped fragment selects the
/// threshold from it exactly like `cutout_mipped.fsh`.
pub const SHAPED_CUTOUT_MIPPED_BIT: u32 = 1 << 31;

/// Mask separating the shaped-terrain sprite index from
/// [`SHAPED_CUTOUT_MIPPED_BIT`].
pub const SHAPED_SPRITE_INDEX_MASK: u32 = SHAPED_CUTOUT_MIPPED_BIT - 1;

/// Vanilla `Direction` face-diffuse table in the atlas face-slot order
/// (Down, Up, North, South, West, East): `{0.5, 1.0, 0.8, 0.8, 0.6, 0.6}`.
/// The composed-terrain WGSL mirrors it as `FACE_SHADE` (guarded by
/// `face_shade_is_the_vanilla_direction_table`), and the CPU bake in
/// [`crate::renderer`] indexes this array through [`vanilla_face_shade`].
pub const VANILLA_FACE_SHADE: [f32; 6] = [0.5, 1.0, 0.8, 0.8, 0.6, 0.6];

/// The `constantAmbientLight` face shade Vanilla substitutes for DOWN and
/// UP (`ClientLevel.getShade`, and the unshaded row too).
pub const CONSTANT_AMBIENT_FACE_SHADE: f32 = 0.9;

/// Vanilla `ClientLevel.getShade(Direction, boolean shaded)`.
///
/// `flag = level.effects().constantAmbientLight()` — set by the Nether's
/// `NetherEffects` and by nothing else:
///
/// ```text
/// if (!shaded) return flag ? 0.9 : 1.0;
/// DOWN/UP     -> flag ? 0.9 : table
/// N/S, W/E    -> table            (never overridden)
/// ```
///
/// `direction` is the atlas face-slot index; out-of-range values clamp to
/// East rather than panicking.
pub fn vanilla_face_shade(direction: u32, shaded: bool, constant_ambient_light: bool) -> f32 {
    if !shaded {
        return if constant_ambient_light {
            CONSTANT_AMBIENT_FACE_SHADE
        } else {
            1.0
        };
    }
    let dir = (direction as usize).min(VANILLA_FACE_SHADE.len() - 1);
    if constant_ambient_light && dir <= 1 {
        return CONSTANT_AMBIENT_FACE_SHADE;
    }
    VANILLA_FACE_SHADE[dir]
}

/// Octahedral-encode a (not necessarily unit) direction into two
/// `unorm16` lanes packed in one `u32`. The lower hemisphere folds onto
/// the upper octahedron face; degenerate inputs pack as `+Y`. Quantizing
/// at 16 bits per axis keeps the worst-case angular error near 3e-5 rad —
/// two orders of magnitude below `snorm8`.
pub fn pack_normal_octahedral(normal: [f32; 3]) -> u32 {
    let len = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
    let (x, y, z) = if len.is_finite() && len > 1.0e-12 {
        (normal[0] / len, normal[1] / len, normal[2] / len)
    } else {
        (0.0, 1.0, 0.0)
    };
    // Project onto the octahedron: divide by the L1 norm, then fold the
    // lower hemisphere over the diagonal edges.
    let inv_l1 = (x.abs() + y.abs() + z.abs()).recip();
    let (mut ex, mut ey) = (x * inv_l1, y * inv_l1);
    if z < 0.0 {
        let sx = if ex >= 0.0 { 1.0 } else { -1.0 };
        let sy = if ey >= 0.0 { 1.0 } else { -1.0 };
        let folded = ((1.0 - ey.abs()) * sx, (1.0 - ex.abs()) * sy);
        ex = folded.0;
        ey = folded.1;
    }
    let quantize =
        |v: f32| -> u32 { ((v.clamp(-1.0, 1.0) * 0.5 + 0.5) * 65535.0).round() as u32 & 0xffff };
    quantize(ex) | (quantize(ey) << 16)
}

/// Inverse of [`pack_normal_octahedral`]: decode the two `unorm16` lanes,
/// unfold the lower hemisphere, and renormalize. A degenerate decoded
/// vector returns `+Y` so a zeroed vertex still shades sanely.
pub fn unpack_normal_octahedral(packed: u32) -> [f32; 3] {
    let ex = (packed & 0xffff) as f32 * (2.0 / 65535.0) - 1.0;
    let ey = (packed >> 16) as f32 * (2.0 / 65535.0) - 1.0;
    let mut n = [ex, ey, 1.0 - ex.abs() - ey.abs()];
    let t = (-n[2]).max(0.0);
    n[0] += if n[0] >= 0.0 { -t } else { t };
    n[1] += if n[1] >= 0.0 { -t } else { t };
    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if len.is_finite() && len > 1.0e-12 {
        [n[0] / len, n[1] / len, n[2] / len]
    } else {
        [0.0, 1.0, 0.0]
    }
}

/// Material-flags byte tag for the cubic x realistic hybrid cloud path:
/// cloud deck vertices carry this bit so the lit fragment shader can
/// branch into the analytic cloud optics (forward-scatter silver lining,
/// crown-to-belly vertical shading, wispy shimmer, radial horizon
/// dissolve) while every other lit draw keeps the plain pipeline.
/// Vanilla-mode clouds leave the byte `0`.
pub const MAT_FLAG_CLOUD: u8 = 0x01;

/// `unorm8x3` rgb + flags byte (bits 24..32) — the CPU twin of the
/// vertex shader's `unpack_unorm8_albedo`.
fn pack_albedo_unorm8x4(albedo: [f32; 3], flags: u8) -> u32 {
    let quantize = |v: f32| -> u32 {
        if v.is_finite() {
            (v.clamp(0.0, 1.0) * 255.0).round() as u32
        } else {
            0
        }
    };
    quantize(albedo[0])
        | (quantize(albedo[1]) << 8)
        | (quantize(albedo[2]) << 16)
        | (u32::from(flags) << 24)
}

/// Unpack the `unorm8x3` albedo bytes of `packed_albedo`.
fn unpack_albedo_unorm8x4(packed: u32) -> [f32; 3] {
    [
        (packed & 0xff) as f32 / 255.0,
        ((packed >> 8) & 0xff) as f32 / 255.0,
        ((packed >> 16) & 0xff) as f32 / 255.0,
    ]
}

const LIT_VERTEX_ATTRS: [wgpu::VertexAttribute; 5] = [
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x3,
        offset: 0,
        shader_location: 0,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Uint32,
        offset: 12,
        shader_location: 1,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Uint32,
        offset: 16,
        shader_location: 2,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x2,
        offset: 20,
        shader_location: 7,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Uint32,
        offset: 28,
        shader_location: 8,
    },
];

/// `TerrainVertex` buffer layout for the lit/instanced pipelines.
pub const LIT_VERTEX_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<TerrainVertex>() as wgpu::BufferAddress,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &LIT_VERTEX_ATTRS,
};

/// One screen-space-expanded debug segment. Every vertex of a segment carries
/// both endpoints; the vertex stage builds the quad from `vertex_index % 6`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct DebugLineVertex {
    pub start: [f32; 3],
    pub end: [f32; 3],
    pub color: [f32; 4],
}

const DEBUG_LINE_ATTRS: [wgpu::VertexAttribute; 3] = [
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x3,
        offset: 0,
        shader_location: 0,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x3,
        offset: 12,
        shader_location: 1,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset: 24,
        shader_location: 2,
    },
];

pub const DEBUG_LINE_VERTEX_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<DebugLineVertex>() as wgpu::BufferAddress,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &DEBUG_LINE_ATTRS,
};

pub const DEBUG_LINE_WGSL: &str = r#"
struct FrameUniforms {
    view_proj: mat4x4<f32>,
    camera_pos: vec3<f32>,
    fog_start: f32,
    fog_color: vec3<f32>,
    fog_end: f32,
    _pad: vec2<f32>,
};
@group(0) @binding(0) var<uniform> frame: FrameUniforms;

// `LineStateShard`: `.x` is the logical width `RenderSystem.lineWidth`
// publishes (max(2.5, 2.5 * window width / 1920)), `.yz` the framebuffer.
struct LineUniforms { params: vec4<f32> };
@group(1) @binding(0) var<uniform> line: LineUniforms;

struct LineInput {
    @location(0) start: vec3<f32>,
    @location(1) end: vec3<f32>,
    @location(2) color: vec4<f32>,
};
struct LineOutput {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
};

// (along, side) per quad vertex: two triangles, six vertices per segment.
const LINE_CORNERS: array<vec2<f32>, 6> = array<vec2<f32>, 6>(
    vec2<f32>(0.0, -1.0), vec2<f32>(0.0, 1.0), vec2<f32>(1.0, -1.0),
    vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0),
);

@vertex
fn debug_line_vs(input: LineInput, @builtin(vertex_index) index: u32) -> LineOutput {
    let clip_start = frame.view_proj * vec4<f32>(input.start, 1.0);
    let clip_end = frame.view_proj * vec4<f32>(input.end, 1.0);
    let screen = max(line.params.yz, vec2<f32>(1.0));
    let w_start = select(clip_start.w, 1.0, abs(clip_start.w) < 1e-6);
    let w_end = select(clip_end.w, 1.0, abs(clip_end.w) < 1e-6);
    // `rendertype_lines.vsh`: the perpendicular is measured after projecting
    // both endpoints into screen space, so a segment keeps its width whatever
    // its depth or orientation.
    let screen_delta = (clip_end.xy / w_end - clip_start.xy / w_start) * screen;
    let projected = length(screen_delta);
    // A zero-length segment divides by 1 instead of normalising a zero vector,
    // collapsing its quad to no fragments rather than to an infinite offset.
    let direction = screen_delta / select(projected, 1.0, projected <= 1e-6);
    let perpendicular = vec2<f32>(-direction.y, direction.x);

    let corner = LINE_CORNERS[index % 6u];
    let at_end = corner.x > 0.5;
    let point = select(clip_start, clip_end, at_end);
    let w = select(w_start, w_end, at_end);
    // A pixel offset becomes `2 / screen` in NDC, and each side sits half a
    // line width off the centre line.
    let offset = perpendicular * (corner.y * line.params.x / screen);
    var output: LineOutput;
    output.clip = vec4<f32>((point.xy / w + offset) * point.w, point.z, point.w);
    output.color = input.color;
    return output;
}
@fragment
fn debug_line_fs(input: LineOutput) -> @location(0) vec4<f32> {
    return input.color;
}
"#;

// ---------------------------------------------------------------------------
// SubWorldTransform: 6-DOF rigid transform (position + quaternion + scale)
// ---------------------------------------------------------------------------

/// Position + unit quaternion + uniform scale for one rigid sub-world body
/// (a moving Create contraption, a 6-DOF Aeronautics airship, a hanging sky
/// body). Non-finite fields fail closed: identity rotation, unit scale,
/// origin position.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SubWorldTransform {
    /// World-space translation in blocks.
    pub position: [f32; 3],
    /// Rotation quaternion `(x, y, z, w)`; renormalized on read, identity
    /// on zero/NaN input.
    pub quaternion: [f32; 4],
    /// Uniform scale; non-finite or non-positive reads as `1.0`.
    pub scale: f32,
}

impl SubWorldTransform {
    /// The static world grid transform.
    pub const IDENTITY: Self = Self {
        position: [0.0; 3],
        quaternion: [0.0, 0.0, 0.0, 1.0],
        scale: 1.0,
    };

    /// The quaternion normalized for matrix math; `(0,0,0,1)` when the
    /// stored quaternion is zero-length or non-finite.
    pub fn normalized_quaternion(&self) -> [f32; 4] {
        let q = self.quaternion;
        let len2 = q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3];
        if len2.is_finite() && len2 > 1.0e-12 {
            let inv = len2.sqrt().recip();
            [q[0] * inv, q[1] * inv, q[2] * inv, q[3] * inv]
        } else {
            [0.0, 0.0, 0.0, 1.0]
        }
    }

    /// Finite, positive-scale, normalized view of this transform used by
    /// interpolation and point transforms. Invalid fields fail closed to
    /// origin/identity/unit scale rather than propagating NaN.
    fn sanitized(self) -> Self {
        let position = if self.position.iter().all(|v| v.is_finite()) {
            self.position
        } else {
            [0.0; 3]
        };
        let scale = if self.scale.is_finite() && self.scale > 1.0e-6 {
            self.scale
        } else {
            1.0
        };
        Self {
            position,
            quaternion: self.normalized_quaternion(),
            scale,
        }
    }

    /// Render-rate interpolation between two rigid-body poses. Rotation uses
    /// shortest-arc quaternion SLERP (hemisphere flip on negative dot, linear
    /// normalized fallback above 0.9995); position and uniform scale lerp.
    /// Non-finite `alpha` fails closed to the previous pose and invalid input
    /// fields sanitize exactly like [`SubWorldTransform::model_matrix`].
    pub fn lerp_slerp(prev: &Self, curr: &Self, alpha: f32) -> Self {
        let t = if alpha.is_finite() {
            alpha.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let a = (*prev).sanitized();
        let b = (*curr).sanitized();
        let mut position = [0.0; 3];
        for (i, slot) in position.iter_mut().enumerate() {
            *slot = a.position[i] + (b.position[i] - a.position[i]) * t;
        }
        let scale = a.scale + (b.scale - a.scale) * t;
        let qa = a.quaternion;
        let mut qb = b.quaternion;
        let mut dot: f32 = qa.iter().zip(qb.iter()).map(|(x, y)| x * y).sum();
        if dot < 0.0 {
            dot = -dot;
            for value in &mut qb {
                *value = -*value;
            }
        }
        let quaternion = if dot > 0.9995 {
            let mut q = [0.0; 4];
            for i in 0..4 {
                q[i] = qa[i] + (qb[i] - qa[i]) * t;
            }
            normalize_quat_or_identity(q)
        } else {
            let theta = dot.clamp(-1.0, 1.0).acos();
            let sin_theta = theta.sin();
            if sin_theta <= 1.0e-7 || !sin_theta.is_finite() {
                qa
            } else {
                let wa = ((1.0 - t) * theta).sin() / sin_theta;
                let wb = (t * theta).sin() / sin_theta;
                let mut q = [0.0; 4];
                for i in 0..4 {
                    q[i] = qa[i] * wa + qb[i] * wb;
                }
                normalize_quat_or_identity(q)
            }
        };
        Self {
            position,
            quaternion,
            scale: if scale.is_finite() && scale > 1.0e-6 {
                scale
            } else {
                1.0
            },
        }
    }

    /// Transform a model-space point into world space:
    /// `position + rotate(quaternion, local * scale)`. Invalid input fails
    /// closed to the transform origin.
    pub fn transform_point(&self, local: [f32; 3]) -> [f32; 3] {
        let transform = (*self).sanitized();
        if !local.iter().all(|v| v.is_finite()) {
            return transform.position;
        }
        let scaled = [
            local[0] * transform.scale,
            local[1] * transform.scale,
            local[2] * transform.scale,
        ];
        let rotated = rotate_unit_quaternion(transform.quaternion, scaled);
        let world = [
            transform.position[0] + rotated[0],
            transform.position[1] + rotated[1],
            transform.position[2] + rotated[2],
        ];
        if world.iter().all(|v| v.is_finite()) {
            world
        } else {
            transform.position
        }
    }

    /// Inverse of [`SubWorldTransform::transform_point`] for rider-camera
    /// local locking. Invalid input or a degenerate scale fails closed to
    /// the model origin.
    pub fn inverse_transform_point(&self, world: [f32; 3]) -> [f32; 3] {
        let transform = (*self).sanitized();
        if !world.iter().all(|v| v.is_finite()) {
            return [0.0; 3];
        }
        let delta = [
            world[0] - transform.position[0],
            world[1] - transform.position[1],
            world[2] - transform.position[2],
        ];
        let inverse = [
            -transform.quaternion[0],
            -transform.quaternion[1],
            -transform.quaternion[2],
            transform.quaternion[3],
        ];
        let unrotated = rotate_unit_quaternion(inverse, delta);
        let local = [
            unrotated[0] / transform.scale,
            unrotated[1] / transform.scale,
            unrotated[2] / transform.scale,
        ];
        if local.iter().all(|v| v.is_finite()) {
            local
        } else {
            [0.0; 3]
        }
    }

    /// Column-major `mat4x4<f32>` model matrix:
    /// `translate(position) * rotate(quaternion) * scale(scale)`.
    pub fn model_matrix(&self) -> Mat4 {
        let [x, y, z, w] = self.normalized_quaternion();
        let s = if self.scale.is_finite() && self.scale > 0.0 {
            self.scale
        } else {
            1.0
        };
        let pos = if self.position.iter().all(|v| v.is_finite()) {
            self.position
        } else {
            [0.0; 3]
        };
        let (x2, y2, z2) = (x + x, y + y, z + z);
        let (xx, xy, xz) = (x * x2, x * y2, x * z2);
        let (yy, yz, zz) = (y * y2, y * z2, z * z2);
        let (wx, wy, wz) = (w * x2, w * y2, w * z2);
        [
            [(1.0 - (yy + zz)) * s, (xy + wz) * s, (xz - wy) * s, 0.0],
            [(xy - wz) * s, (1.0 - (xx + zz)) * s, (yz + wx) * s, 0.0],
            [(xz + wy) * s, (yz - wx) * s, (1.0 - (xx + yy)) * s, 0.0],
            [pos[0], pos[1], pos[2], 1.0],
        ]
    }

    /// `view_proj * model_matrix()` — the `mvp` the draw uniform carries.
    pub fn mvp(&self, view_proj: &Mat4) -> Mat4 {
        mat4_mul(view_proj, &self.model_matrix())
    }

    /// `true` when this placement only translates: the rotation is the
    /// identity and the scale is unit, so world space is exactly
    /// `position + local` and no per-section matrix is needed.
    ///
    /// The GPU-driven baked-quad batch folds a pure translation into its
    /// per-section metadata (`origin`) and shares one identity-model draw
    /// uniform; anything else keeps a matrix of its own, because the batched
    /// shader applies no rotation/scale.
    ///
    /// The sanitizing rules are [`Self::model_matrix`]'s exactly — a
    /// non-finite position, a non-finite/non-positive scale or a rotation that
    /// is not the identity all fail closed to "needs a matrix", so the fast
    /// path can never disagree with the model it replaces.
    pub fn is_pure_translation(&self) -> bool {
        if !self.position.iter().all(|value| value.is_finite()) {
            return false;
        }
        let scale = if self.scale.is_finite() && self.scale > 0.0 {
            self.scale
        } else {
            1.0
        };
        let [x, y, z, w] = self.normalized_quaternion();
        let rotation_is_identity = x == 0.0 && y == 0.0 && z == 0.0 && w.abs() == 1.0;
        rotation_is_identity && scale == 1.0
    }
}

impl Default for SubWorldTransform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

fn normalize_quat_or_identity(q: [f32; 4]) -> [f32; 4] {
    let len2 = q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3];
    if len2.is_finite() && len2 > 1.0e-12 {
        let inv = len2.sqrt().recip();
        [q[0] * inv, q[1] * inv, q[2] * inv, q[3] * inv]
    } else {
        [0.0, 0.0, 0.0, 1.0]
    }
}

fn rotate_unit_quaternion(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let qv = [q[0], q[1], q[2]];
    let cross = |a: [f32; 3], b: [f32; 3]| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let uv = cross(qv, v);
    let uuv = cross(qv, uv);
    [
        v[0] + 2.0 * (q[3] * uv[0] + uuv[0]),
        v[1] + 2.0 * (q[3] * uv[1] + uuv[1]),
        v[2] + 2.0 * (q[3] * uv[2] + uuv[2]),
    ]
}

/// Axis-angle constructor (radians) for ergonomic test/demo authoring.
/// `axis` need not be normalized; zero/NaN yields identity rotation.
pub fn quat_from_axis_angle(axis: [f32; 3], radians: f32) -> [f32; 4] {
    let len2 = axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2];
    if !(len2.is_finite() && len2 > 1.0e-12 && radians.is_finite()) {
        return [0.0, 0.0, 0.0, 1.0];
    }
    let inv = len2.sqrt().recip();
    let (sin, cos) = (radians * 0.5).sin_cos();
    [
        axis[0] * inv * sin,
        axis[1] * inv * sin,
        axis[2] * inv * sin,
        cos,
    ]
}

fn sw6d_hull_cell(state: u32) -> SubWorldCell {
    // Deterministic untextured placeholder material. The wire carries block
    // state ids rather than a render palette; a gentle hash keeps adjacent
    // states distinguishable without pretending to resolve modded textures.
    let hash = state.wrapping_mul(0x9e37_79b1).rotate_left(13);
    let shade = 0.45 + f32::from((hash >> 16) as u8) / 510.0;
    SubWorldCell {
        albedo: [shade, shade * 0.92 + 0.04, shade * 0.82 + 0.08],
        material_flags: 0,
        atlas_index: u32::MAX,
    }
}

/// Mesh a sparse SW6D voxel hull in normalized, non-negative mesh space and
/// return the minimum original voxel coordinate subtracted during that
/// normalization. `pivot - origin` is therefore the pivot in mesh space.
fn voxel_hull_mesh_from_sw6d(voxels: &[([i16; 3], u32)]) -> (SubWorldMesh, [f32; 3]) {
    if voxels.is_empty() {
        return (SubWorldMesh::default(), [0.0; 3]);
    }
    let mut min = [i16::MAX; 3];
    let mut max = [i16::MIN; 3];
    for (offset, _) in voxels {
        for axis in 0..3 {
            min[axis] = min[axis].min(offset[axis]);
            max[axis] = max[axis].max(offset[axis]);
        }
    }
    let dims = std::array::from_fn(|axis| usize::from((max[axis] - min[axis]) as u16) + 1);
    let mut cells = std::collections::BTreeMap::new();
    for &(offset, state) in voxels {
        let local = std::array::from_fn(|axis| usize::from((offset[axis] - min[axis]) as u16));
        cells.insert(local, sw6d_hull_cell(state));
    }
    let mesh = greedy_voxel_hull_mesh(dims, |x, y, z| cells.get(&[x, y, z]).copied());
    (mesh, [min[0] as f32, min[1] as f32, min[2] as f32])
}

// ---------------------------------------------------------------------------
// CPU-side sub-world bank (authoritative scene table)
// ---------------------------------------------------------------------------

/// Ownership provenance for a render-bank entry. Network entries are scoped
/// by dimension and carry the latest accepted SW6D revision; local entries
/// are owned by client-side contraption/geometry systems and are never
/// removed by network snapshot reconciliation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum SubworldOwner {
    /// Client-local render geometry (Create-style contraptions, tests, debug).
    #[default]
    Local,
    /// Server-owned SW6D network hull in one logical dimension.
    Network { dim_id: u32, revision: u64 },
}

/// One rigid sub-world's render payload: shared `TerrainVertex` geometry
/// plus the transform placing it this frame. `dirty` marks geometry the GPU
/// cache must re-upload; transform changes alone never set it.
#[derive(Clone, Debug)]
pub struct SubWorldRenderEntry {
    /// Stable sub-world id (contraption/airship handle).
    pub id: u64,
    /// Local or dimension-scoped network ownership.
    pub owner: SubworldOwner,
    /// Minimum voxel-grid coordinate subtracted when a sparse SW6D hull was
    /// normalized into mesh space. The render pivot is `wire_pivot - origin`.
    pub voxel_origin: [f32; 3],
    /// 6-DOF placement for the next frame.
    pub transform: SubWorldTransform,
    /// Placement before the latest tick update. Render-rate consumers use
    /// [`SubWorldRenderEntry::interpolated_transform`] instead of stepping
    /// directly from this pose to `transform`.
    pub prev_transform: SubWorldTransform,
    /// Conservative non-negative model-space expansion applied by culling
    /// for geometry protruding outside its nominal bounds (oversized Create
    /// wheels, modded blocks). Negative or non-finite values read as zero.
    pub protrusion_margin: f32,
    /// Model-space lit vertices.
    pub vertices: Vec<TerrainVertex>,
    /// `u32` index buffer into `vertices`.
    pub indices: Vec<u32>,
    /// Global alpha multiplier (`1.0` opaque; clouds use `< 1`).
    pub alpha: f32,
    /// Packed world-light word the composed pass reads out of
    /// [`CompositeDrawUniforms::params2`]`[2]`: `block_light` nibble at
    /// bits 0..4, `sky_light` nibble at bits 4..8, [`SUBWORLD_LIGHT_ENABLED`]
    /// at bit 8. `0` keeps the legacy env-only shading — `(0, 0)` is a
    /// valid pitch-black sample, never a disable.
    pub world_light: u32,
    /// Portal half-space clip for this body's draws
    /// ([`crate::renderer::portal_half_space_clip_plane`]), mirrored into
    /// [`CompositeDrawUniforms::clip_keep`]. [`PORTAL_CLIP_DISABLED`] means
    /// the body is not straddling a gate, which is the vanilla default.
    pub clip_keep: [f32; 4],
    /// Set when `vertices`/`indices` changed since the last GPU sync.
    pub dirty: bool,
}

/// Enable bit in the packed world-light word (`SubWorldRenderEntry::
/// world_light` and `CompositeDrawUniforms::params2` bitcast `z`).
pub const SUBWORLD_LIGHT_ENABLED: u32 = 1 << 8;

/// Pack a nibble `(block_light, sky_light)` sample into the enabled
/// world-light word.
pub fn pack_subworld_light(block_light: u8, sky_light: u8) -> u32 {
    u32::from(block_light.min(15)) | (u32::from(sky_light.min(15)) << 4) | SUBWORLD_LIGHT_ENABLED
}

/// Inverse of [`pack_subworld_light`]: `Some((block_light, sky_light))`
/// when the enable bit is set, `None` for the disabled (`0`) word.
pub fn unpack_subworld_light(word: u32) -> Option<(u8, u8)> {
    if word & SUBWORLD_LIGHT_ENABLED == 0 {
        return None;
    }
    Some(((word & 0xf) as u8, ((word >> 4) & 0xf) as u8))
}

impl SubWorldRenderEntry {
    /// New dirty entry at `transform`.
    pub fn new(
        id: u64,
        transform: SubWorldTransform,
        vertices: Vec<TerrainVertex>,
        indices: Vec<u32>,
    ) -> Self {
        Self {
            id,
            owner: SubworldOwner::Local,
            voxel_origin: [0.0; 3],
            transform,
            prev_transform: transform,
            protrusion_margin: 0.0,
            vertices,
            indices,
            alpha: 1.0,
            world_light: 0,
            clip_keep: PORTAL_CLIP_DISABLED,
            dirty: true,
        }
    }

    /// Interpolated pose for the current render frame. The bank keeps tick
    /// endpoints in `prev_transform`/`transform`; callers vary `alpha` at
    /// display rate so 20 TPS contraptions remain smooth at high Hz.
    pub fn interpolated_transform(&self, alpha: f32) -> SubWorldTransform {
        SubWorldTransform::lerp_slerp(&self.prev_transform, &self.transform, alpha)
    }

    /// Fail-closed culling expansion: only finite, non-negative margins count.
    pub fn effective_protrusion_margin(&self) -> f32 {
        if self.protrusion_margin.is_finite() && self.protrusion_margin >= 0.0 {
            self.protrusion_margin
        } else {
            0.0
        }
    }
}

/// GPU-instanced mechanical-part record: one shared-template instance
/// (cogwheel, shaft, chest shell). 48 bytes — the same stride
/// `KineticInstanceGpu`/`BlockEntityInstanceGpu` use in client-port, so the
/// instance stream matches the `ber_instancing` contract.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct InstancedPartRecord {
    /// `xyz` = instance origin in model space, `w` = uniform scale.
    pub pos_scale: [f32; 4],
    /// `xyz` = Euler rotation in radians (applied X then Y then Z in the
    /// vertex shader), `w` = animation/atlas frame index.
    pub rot_uv_frame: [f32; 4],
    /// Packed light: block-light nibble | sky-light nibble `<< 4`.
    pub packed_light: u32,
    /// RGBA tint, one byte per channel (R in bits 0..8).
    pub tint_rgba: u32,
    /// Shared mesh template this instance draws.
    pub mesh_kind: u32,
    /// Sub-world slot; `0` is the static world grid.
    pub subworld_id: u32,
}

impl From<BerInstanceData> for InstancedPartRecord {
    /// Lift a `ber_instancing` shell record into the render stream; the
    /// caller supplies `mesh_kind`/`subworld_id` (the batching keys).
    fn from(data: BerInstanceData) -> Self {
        Self {
            pos_scale: data.pos_scale,
            rot_uv_frame: data.rot_uv_frame,
            packed_light: data.packed_light,
            tint_rgba: data.tint_rgba,
            mesh_kind: 0,
            subworld_id: 0,
        }
    }
}

const PART_INSTANCE_ATTRS: [wgpu::VertexAttribute; 4] = [
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset: 0,
        shader_location: 3,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset: 16,
        shader_location: 4,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Uint32x2,
        offset: 32,
        shader_location: 5,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Uint32x2,
        offset: 40,
        shader_location: 6,
    },
];

/// Per-instance stream layout (buffer slot 1 of the instanced pipeline).
pub const PART_INSTANCE_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<InstancedPartRecord>() as wgpu::BufferAddress,
    step_mode: wgpu::VertexStepMode::Instance,
    attributes: &PART_INSTANCE_ATTRS,
};

// ---------------------------------------------------------------------------
// GPU-instanced particle billboards
// ---------------------------------------------------------------------------

/// Static unit-quad corners the billboard vertex shader expands per
/// instance — same order `VanillaParticleWorld::billboard_quads` emits
/// (`(-1,-1) (1,-1) (1,1) (-1,1)`, CCW).
pub const PARTICLE_BILLBOARD_CORNERS: [[f32; 2]; 4] =
    [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]];

/// Triangle list for the billboard unit quad — identical winding to
/// `append_dynamic_quad`'s `[base, base+1, base+2, base, base+2, base+3]`.
pub const PARTICLE_BILLBOARD_INDICES: [u32; 6] = [0, 1, 2, 0, 2, 3];

/// One particle's billboard record (76 B — replaces the 216 B of
/// CPU-expanded quad vertices+indices the old path uploaded per particle).
/// `axis_u`/`axis_v` are the quad's half-edge vectors: for a
/// camera-facing quad they are the view right/up scaled by the half
/// extents, so the vertex shader's
/// `center + corner.x*axis_u + corner.y*axis_v` reproduces the original
/// CPU-expanded corner positions. `VanillaParticleQuad` carries no
/// explicit rotation field — in-plane rotation and shear are baked into
/// the axis vectors.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct ParticleInstance {
    /// World-space quad center.
    pub center: [f32; 3],
    /// Half-edge toward the quad's +u corners (camera-right × half-width
    /// for screen-facing billboards).
    pub axis_u: [f32; 3],
    /// Half-edge toward the +v corners (camera-up × half-height).
    pub axis_v: [f32; 3],
    /// Affine UV basis — `uv = uv_origin + c.x*uv_du + c.y*uv_dv` with `c`
    /// the unit corner coordinate `(corner + 1) / 2`. Reproduces any
    /// per-corner `[[f32; 2]; 4]` assignment exactly.
    pub uv_origin: [f32; 2],
    pub uv_du: [f32; 2],
    pub uv_dv: [f32; 2],
    /// `rgb` albedo tint; `a` is the per-particle alpha the CPU path
    /// pushed through per-draw dynamic-offset uniform slots.
    pub color: [f32; 4],
}

/// `corner` slot for the billboard unit quad (buffer 0).
const PARTICLE_QUAD_ATTRS: [wgpu::VertexAttribute; 1] = [wgpu::VertexAttribute {
    format: wgpu::VertexFormat::Float32x2,
    offset: 0,
    shader_location: 0,
}];

/// Static unit-quad stream (buffer slot 0 of the billboard pipeline).
pub const PARTICLE_QUAD_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<[f32; 2]>() as wgpu::BufferAddress,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &PARTICLE_QUAD_ATTRS,
};

/// `@location(1..7)` mirror of [`ParticleInstance`].
const PARTICLE_INSTANCE_ATTRS: [wgpu::VertexAttribute; 7] = [
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x3,
        offset: 0,
        shader_location: 1,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x3,
        offset: 12,
        shader_location: 2,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x3,
        offset: 24,
        shader_location: 3,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x2,
        offset: 36,
        shader_location: 4,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x2,
        offset: 44,
        shader_location: 5,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x2,
        offset: 52,
        shader_location: 6,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset: 60,
        shader_location: 7,
    },
];

/// Per-instance billboard stream (buffer slot 1 of the billboard pipeline).
pub const PARTICLE_INSTANCE_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<ParticleInstance>() as wgpu::BufferAddress,
    step_mode: wgpu::VertexStepMode::Instance,
    attributes: &PARTICLE_INSTANCE_ATTRS,
};

/// How one CPU-expanded `VanillaParticleQuad` packs for the instanced
/// billboard path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ParticleBillboardPack {
    /// Not renderable on either path — non-finite fields or a degenerate
    /// quad, the same inputs `set_particle_billboards` already skips.
    Skip,
    /// Packed billboard instance.
    Instanced(ParticleInstance),
    /// Renderable but outside the bilinear-billboard model
    /// (non-parallelogram positions or non-affine UV corners). The caller
    /// must route the whole call through the CPU quad path so draw order
    /// and output stay identical.
    CpuOnly,
}

/// Pack one CPU-expanded `VanillaParticleQuad` into a [`ParticleInstance`].
/// Mirrors the skip conditions of the `TerrainVertex` staging path:
/// non-finite color, degenerate quad, or non-finite positions/UVs are
/// dropped; quads outside the parallelogram/affine-UV model report
/// [`ParticleBillboardPack::CpuOnly`].
pub fn pack_particle_billboard(quad: &VanillaParticleQuad) -> ParticleBillboardPack {
    if !quad.color.iter().all(|v| v.is_finite()) {
        return ParticleBillboardPack::Skip;
    }
    let p = &quad.positions;
    let u = [p[1][0] - p[0][0], p[1][1] - p[0][1], p[1][2] - p[0][2]];
    let v = [p[3][0] - p[0][0], p[3][1] - p[0][1], p[3][2] - p[0][2]];
    let n = [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ];
    let length = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if !length.is_finite() || length <= f32::EPSILON {
        return ParticleBillboardPack::Skip;
    }
    if !p
        .iter()
        .flatten()
        .chain(quad.uv.iter().flatten())
        .all(|value| value.is_finite())
    {
        return ParticleBillboardPack::Skip;
    }
    let uv_du = [quad.uv[1][0] - quad.uv[0][0], quad.uv[1][1] - quad.uv[0][1]];
    let uv_dv = [quad.uv[3][0] - quad.uv[0][0], quad.uv[3][1] - quad.uv[0][1]];
    let edge_len = (u[0] * u[0] + u[1] * u[1] + u[2] * u[2]).sqrt()
        + (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
        + 1e-3;
    let pos_dev = (p[2][0] - (p[0][0] + u[0] + v[0]))
        .abs()
        .max((p[2][1] - (p[0][1] + u[1] + v[1])).abs())
        .max((p[2][2] - (p[0][2] + u[2] + v[2])).abs());
    let uv_len = uv_du[0].abs() + uv_du[1].abs() + uv_dv[0].abs() + uv_dv[1].abs() + 1e-3;
    let uv_dev = (quad.uv[2][0] - (quad.uv[0][0] + uv_du[0] + uv_dv[0]))
        .abs()
        .max((quad.uv[2][1] - (quad.uv[0][1] + uv_du[1] + uv_dv[1])).abs());
    if pos_dev > 1e-4 * edge_len || uv_dev > 1e-4 * uv_len {
        return ParticleBillboardPack::CpuOnly;
    }
    ParticleBillboardPack::Instanced(ParticleInstance {
        center: [
            (p[0][0] + p[2][0]) * 0.5,
            (p[0][1] + p[2][1]) * 0.5,
            (p[0][2] + p[2][2]) * 0.5,
        ],
        axis_u: [u[0] * 0.5, u[1] * 0.5, u[2] * 0.5],
        axis_v: [v[0] * 0.5, v[1] * 0.5, v[2] * 0.5],
        uv_origin: quad.uv[0],
        uv_du,
        uv_dv,
        color: [
            quad.color[0].clamp(0.0, 1.0),
            quad.color[1].clamp(0.0, 1.0),
            quad.color[2].clamp(0.0, 1.0),
            quad.color[3].clamp(0.0, 1.0),
        ],
    })
}

/// One shared-template instanced batch: every record draws the same
/// `template` mesh, so a thousand cogwheels cost one draw call.
#[derive(Clone, Debug)]
pub struct InstancedPartBatch {
    /// Shared template id (`mesh_kind`).
    pub mesh_kind: u32,
    /// Template geometry in model space.
    pub template_vertices: Vec<TerrainVertex>,
    /// Template index buffer.
    pub template_indices: Vec<u32>,
    /// Per-instance records.
    pub instances: Vec<InstancedPartRecord>,
    /// Batch-level model transform (usually identity or the owning
    /// airship's sub-world matrix).
    pub transform: SubWorldTransform,
    /// Portal half-space clip shared by every instance of this batch — a
    /// batch has one `transform`, so it can only be clipped as a unit.
    /// [`PORTAL_CLIP_DISABLED`] keeps the vanilla draw.
    pub clip_keep: [f32; 4],
    /// Template geometry changed since last GPU sync.
    pub geometry_dirty: bool,
    /// Instance list changed since last GPU sync.
    pub instances_dirty: bool,
}

impl InstancedPartBatch {
    /// New fully-dirty batch with an empty instance list.
    pub fn new(
        mesh_kind: u32,
        template_vertices: Vec<TerrainVertex>,
        template_indices: Vec<u32>,
    ) -> Self {
        Self {
            mesh_kind,
            template_vertices,
            template_indices,
            instances: Vec::new(),
            transform: SubWorldTransform::IDENTITY,
            clip_keep: PORTAL_CLIP_DISABLED,
            geometry_dirty: true,
            instances_dirty: true,
        }
    }
}

/// The authoritative sub-world scene table. Entries and batches are keyed
/// maps so a steady frame iterates in deterministic order and uploads
/// nothing.
type SubworldBankKey = (u64, Option<u32>);

fn bank_key(entry: &SubWorldRenderEntry) -> SubworldBankKey {
    match entry.owner {
        SubworldOwner::Local => (entry.id, None),
        SubworldOwner::Network { dim_id, .. } => (entry.id, Some(dim_id)),
    }
}

#[derive(Clone, Debug, Default)]
pub struct SubWorldRenderBank {
    entries: BTreeMap<SubworldBankKey, SubWorldRenderEntry>,
    batches: BTreeMap<u32, InstancedPartBatch>,
    pose_interpolator: SubWorldPoseInterpolator,
    /// Raw `DimId` slot of the dimension the local viewer currently renders,
    /// when known. Network entries carry their own `dim_id`; local entries
    /// have no wire dimension, so the GPU cache stamps them with this value
    /// to keep composed portal-destination passes from drawing viewer-side
    /// geometry into a foreign dimension's view.
    view_dim: Option<u32>,
}

impl SubWorldRenderBank {
    /// Empty bank.
    pub fn new() -> Self {
        Self::default()
    }

    /// The raw dimension slot the viewer is currently rendering, if known.
    pub fn view_dim(&self) -> Option<u32> {
        self.view_dim
    }

    /// Record which raw dimension slot the viewer renders. `live_session`
    /// refreshes this every poll from the dimension name (vanilla dims) and
    /// the accepted SW6D record stream (custom dims).
    pub fn set_view_dim(&mut self, dim: Option<u32>) {
        self.view_dim = dim;
    }

    /// Ingest the canonical SW6D v2 contract, preserving ownership,
    /// dimension scope, monotonic hull revisions, pivot-adjusted asymmetric
    /// voxel geometry and pose-only deltas. Baseline reconciliation removes
    /// only network entries in dimensions represented by that baseline;
    /// local entries and entries in other dimensions survive verbatim.
    pub fn apply_sync_frame_detailed(&mut self, frame: &WireSubworldSyncFrame) {
        let mut accepted_poses = Vec::new();

        if frame.mode == SubworldFrameMode::Baseline {
            let dims: std::collections::BTreeSet<u32> = frame
                .records
                .iter()
                .map(|record| record.dimension_id)
                .collect();
            if !dims.is_empty() {
                let live: std::collections::BTreeSet<(u64, u32)> = frame
                    .records
                    .iter()
                    .map(|record| (record.subworld_id, record.dimension_id))
                    .collect();
                self.entries.retain(|_, entry| match entry.owner {
                    SubworldOwner::Local => true,
                    SubworldOwner::Network { dim_id, .. } => {
                        !dims.contains(&dim_id) || live.contains(&(entry.id, dim_id))
                    }
                });
            }
        }

        for record in &frame.records {
            let key = (record.subworld_id, Some(record.dimension_id));
            if frame.mode == SubworldFrameMode::Despawn {
                if matches!(
                    self.entries.get(&key).map(|entry| entry.owner),
                    Some(SubworldOwner::Network { .. })
                ) {
                    self.entries.remove(&key);
                }
                continue;
            }

            let stale = matches!(
                self.entries.get(&key).map(|entry| entry.owner),
                Some(SubworldOwner::Network { revision, .. }) if revision > record.revision
            );
            if stale {
                continue;
            }

            let exists = self.entries.contains_key(&key);
            if frame.mode == SubworldFrameMode::Pose && !exists {
                // Pose deltas are strictly pose-only. They must not mint an
                // empty visible hull for an unknown or already-despawned id.
                continue;
            }

            let mut voxel_origin = self
                .entries
                .get(&key)
                .map(|entry| entry.voxel_origin)
                .unwrap_or([0.0; 3]);
            let mut geometry = None;
            if !record.voxels.is_empty()
                && matches!(
                    frame.mode,
                    SubworldFrameMode::Baseline | SubworldFrameMode::Spawn
                )
            {
                let (mesh, origin) = voxel_hull_mesh_from_sw6d(&record.voxels);
                voxel_origin = origin;
                geometry = Some(mesh);
            }
            let effective_pivot = [
                record.pivot[0] - voxel_origin[0],
                record.pivot[1] - voxel_origin[1],
                record.pivot[2] - voxel_origin[2],
            ];
            let render_pos = pivot_adjusted_position(record.pos, record.quat, effective_pivot);
            let transform = SubWorldTransform {
                position: render_pos.map(|value| value as f32),
                quaternion: record.quat,
                scale: 1.0,
            };
            accepted_poses.push(SubWorldPose {
                subworld_id: record.subworld_id,
                dimension_id: record.dimension_id,
                pos: render_pos,
                quat: record.quat,
                vel: record.vel,
                ang_vel: record.ang_vel,
                flags: record.flags,
            });

            let entry = self.entries.entry(key).or_insert_with(|| {
                let mut entry =
                    SubWorldRenderEntry::new(record.subworld_id, transform, Vec::new(), Vec::new());
                entry.owner = SubworldOwner::Network {
                    dim_id: record.dimension_id,
                    revision: record.revision,
                };
                entry
            });
            entry.owner = SubworldOwner::Network {
                dim_id: record.dimension_id,
                revision: record.revision,
            };
            entry.voxel_origin = voxel_origin;
            let jump = entry
                .transform
                .position
                .iter()
                .zip(transform.position.iter())
                .map(|(a, b)| f64::from(b - a))
                .map(|d| d * d)
                .sum::<f64>()
                .sqrt()
                > 32.0;
            if jump {
                entry.prev_transform = transform;
            } else {
                entry.prev_transform = entry.transform;
            }
            entry.transform = transform;
            if let Some(mesh) = geometry {
                // Geometry revisions replace the hull in place. Pose-only
                // frames never clear or replace the existing mesh.
                entry.vertices = mesh.vertices;
                entry.indices = mesh.indices;
                entry.dirty = true;
            }
        }

        self.pose_interpolator.ingest(&SubWorldSyncFrame {
            poses: accepted_poses,
        });
    }

    /// Apply an interpolated point between the previous and current SW6D
    /// snapshots. `alpha` is clamped to `[0, 1]`; callers can run this once
    /// per render frame while server snapshots arrive at 20 Hz. The lookup
    /// is the exact `(id, dim)` bank key — the unscoped `find_key` preference
    /// order would let a same-id entry in another dimension (a stale ghost
    /// or a synthetic portal mirror) receive this dimension's motion.
    pub fn interpolate_poses(&mut self, alpha: f32) {
        for (key, _) in self.pose_interpolator.poses() {
            if let Some(pose) = self.pose_interpolator.interpolate(key, alpha) {
                if let Some(entry) = self.entries.get_mut(&(key.0, Some(key.1))) {
                    entry.transform.position = pose.pos.map(|value| value as f32);
                    entry.transform.quaternion = pose.quat;
                }
            }
        }
    }

    fn find_key(&self, id: u64) -> Option<SubworldBankKey> {
        if self.entries.contains_key(&(id, None)) {
            return Some((id, None));
        }
        if self.entries.contains_key(&(id, Some(0))) {
            return Some((id, Some(0)));
        }
        self.entries.keys().find(|key| key.0 == id).copied()
    }

    /// Insert or replace an entry; the geometry is (re)uploaded on the next
    /// GPU sync only when `entry.dirty` is set.
    pub fn upsert(&mut self, entry: SubWorldRenderEntry) {
        let key = bank_key(&entry);
        self.entries.insert(key, entry);
    }

    /// Insert or update a rotating Create contraption — a windmill or
    /// mechanical-bearing assembly spun `angle_rad` radians about `axis`
    /// (the bearing's local axis, passed through
    /// [`quat_from_axis_angle`]) and anchored at world-space `origin`.
    /// `blocks_mesh` is the contraption's model-space lit
    /// `(vertices, indices)` geometry, authored around the pivot.
    ///
    /// Cheap per-tick path: calling this every rotation tick with the
    /// same mesh updates only the transform — geometry re-uploads only
    /// when the mesh itself changes, so a spinning water wheel costs
    /// zero vertex writes.
    pub fn upsert_contraption_subworld(
        &mut self,
        id: u64,
        origin: [f32; 3],
        axis: [f32; 3],
        angle_rad: f32,
        blocks_mesh: &(Vec<TerrainVertex>, Vec<u32>),
    ) {
        let transform = SubWorldTransform {
            position: origin,
            quaternion: quat_from_axis_angle(axis, angle_rad),
            scale: 1.0,
        };
        match self.entries.get_mut(&(id, None)) {
            Some(entry) => {
                entry.prev_transform = entry.transform;
                entry.transform = transform;
                if entry.vertices != blocks_mesh.0 || entry.indices != blocks_mesh.1 {
                    entry.vertices = blocks_mesh.0.clone();
                    entry.indices = blocks_mesh.1.clone();
                    entry.dirty = true;
                }
            }
            None => {
                self.entries.insert(
                    (id, None),
                    SubWorldRenderEntry::new(
                        id,
                        transform,
                        blocks_mesh.0.clone(),
                        blocks_mesh.1.clone(),
                    ),
                );
            }
        }
    }

    /// Update an entry's transform without dirtying its geometry.
    /// Returns `false` for an unknown id.
    pub fn set_transform(&mut self, id: u64, transform: SubWorldTransform) -> bool {
        match self.find_key(id).and_then(|key| self.entries.get_mut(&key)) {
            Some(entry) => {
                entry.prev_transform = entry.transform;
                entry.transform = transform;
                true
            }
            None => false,
        }
    }

    /// Snap directly to `transform` with no interpolation smear. Teleports
    /// and large server corrections use this instead of [`Self::set_transform`].
    pub fn snap_transform(&mut self, id: u64, transform: SubWorldTransform) -> bool {
        match self.find_key(id).and_then(|key| self.entries.get_mut(&key)) {
            Some(entry) => {
                entry.prev_transform = transform;
                entry.transform = transform;
                true
            }
            None => false,
        }
    }

    /// Render-rate interpolated transform for `id`, if present.
    pub fn interpolated_transform(&self, id: u64, alpha: f32) -> Option<SubWorldTransform> {
        self.find_key(id)
            .and_then(|key| self.entries.get(&key))
            .map(|entry| entry.interpolated_transform(alpha))
    }

    /// Set the conservative culling protrusion margin for modded oversized
    /// geometry. Values are stored verbatim but non-finite/negative values
    /// fail closed to zero when read. Returns `false` for an unknown id.
    pub fn set_protrusion_margin(&mut self, id: u64, margin: f32) -> bool {
        match self.find_key(id).and_then(|key| self.entries.get_mut(&key)) {
            Some(entry) => {
                entry.protrusion_margin = margin;
                true
            }
            None => false,
        }
    }

    /// Replace an entry's geometry and mark it dirty. Returns `false` for
    /// an unknown id.
    pub fn set_geometry(
        &mut self,
        id: u64,
        vertices: Vec<TerrainVertex>,
        indices: Vec<u32>,
    ) -> bool {
        match self.find_key(id).and_then(|key| self.entries.get_mut(&key)) {
            Some(entry) => {
                entry.vertices = vertices;
                entry.indices = indices;
                entry.dirty = true;
                true
            }
            None => false,
        }
    }

    /// Assign a real world `(block_light, sky_light)` nibble sample to a
    /// sub-world: the composed pass folds it into the draw uniform so a
    /// moving contraption or airship darkens in caves and brightens
    /// beside torches instead of keeping fixed env ambient+sun. The
    /// update lands through the draw-uniform pool — geometry stays
    /// clean (no re-upload). Returns `false` for an unknown id.
    pub fn set_subworld_light(&mut self, id: u64, block_light: u8, sky_light: u8) -> bool {
        match self.find_key(id).and_then(|key| self.entries.get_mut(&key)) {
            Some(entry) => {
                entry.world_light = pack_subworld_light(block_light, sky_light);
                true
            }
            None => false,
        }
    }

    /// Drop a sub-world's world-light override back to the legacy
    /// env-only shading. Returns `false` for an unknown id.
    pub fn clear_subworld_light(&mut self, id: u64) -> bool {
        match self.find_key(id).and_then(|key| self.entries.get_mut(&key)) {
            Some(entry) => {
                entry.world_light = 0;
                true
            }
            None => false,
        }
    }

    /// Drop a sub-world; its GPU buffers release on the next sync.
    pub fn remove(&mut self, id: u64) -> bool {
        self.find_key(id)
            .is_some_and(|key| self.entries.remove(&key).is_some())
    }

    /// Read an entry by id.
    pub fn get(&self, id: u64) -> Option<&SubWorldRenderEntry> {
        self.find_key(id).and_then(|key| self.entries.get(&key))
    }

    /// Read the network-owned entry scoped to one SW6D dimension.
    pub fn get_network(&self, id: u64, dim_id: u32) -> Option<&SubWorldRenderEntry> {
        self.entries.get(&(id, Some(dim_id))).filter(|entry| {
            matches!(entry.owner, SubworldOwner::Network { dim_id: owner_dim, .. } if owner_dim == dim_id)
        })
    }

    /// All entries in ascending id order (deterministic draw order).
    pub fn entries(&self) -> impl Iterator<Item = &SubWorldRenderEntry> {
        self.entries.values()
    }

    /// Live sub-world count.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// `true` when no sub-worlds are registered.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Insert or replace an instanced batch.
    pub fn upsert_batch(&mut self, batch: InstancedPartBatch) {
        self.batches.insert(batch.mesh_kind, batch);
    }

    /// Replace a batch's instance list (geometry untouched). Returns
    /// `false` for an unknown `mesh_kind`.
    pub fn set_batch_instances(
        &mut self,
        mesh_kind: u32,
        instances: Vec<InstancedPartRecord>,
    ) -> bool {
        match self.batches.get_mut(&mesh_kind) {
            Some(batch) => {
                batch.instances = instances;
                batch.instances_dirty = true;
                true
            }
            None => false,
        }
    }

    /// Drop an instanced batch; its buffers release on the next sync.
    pub fn remove_batch(&mut self, mesh_kind: u32) -> bool {
        self.batches.remove(&mesh_kind).is_some()
    }

    /// All instanced batches in ascending `mesh_kind` order.
    pub fn batches(&self) -> impl Iterator<Item = &InstancedPartBatch> {
        self.batches.values()
    }

    /// Key-aware entry access for the GPU mirror: the key carries the
    /// dimension scope so same-id hulls in different dimensions never
    /// collide in the device-side cache.
    pub(crate) fn keyed_entries(
        &self,
    ) -> impl Iterator<Item = (SubworldBankKey, &SubWorldRenderEntry)> {
        self.entries.iter().map(|(&key, entry)| (key, entry))
    }

    pub(crate) fn keyed_entries_mut(
        &mut self,
    ) -> impl Iterator<Item = (SubworldBankKey, &mut SubWorldRenderEntry)> {
        self.entries.iter_mut().map(|(&key, entry)| (key, entry))
    }

    pub(crate) fn batches_mut(&mut self) -> impl Iterator<Item = &mut InstancedPartBatch> {
        self.batches.values_mut()
    }
}

#[cfg(test)]
mod subworld_sync_tests {
    use super::*;
    use crate::subworld_sync::{SubWorldPose, SubWorldSyncFrame};
    use megu_proto::subworld_wire::SubworldPoseRecord;

    impl SubWorldRenderBank {
        fn apply_sync_frame(&mut self, frame: &SubWorldSyncFrame) {
            let records = frame
                .poses
                .iter()
                .map(|pose| SubworldPoseRecord {
                    subworld_id: pose.subworld_id,
                    dimension_id: pose.dimension_id,
                    revision: 0,
                    pos: pose.pos,
                    quat: pose.quat,
                    vel: pose.vel,
                    ang_vel: pose.ang_vel,
                    pivot: [0.0; 3],
                    flags: pose.flags,
                    voxels: Vec::new(),
                })
                .collect();
            self.apply_sync_frame_detailed(&WireSubworldSyncFrame {
                mode: SubworldFrameMode::Baseline,
                records,
            });
        }
    }

    fn pose(id: u64, x: f64, quat: [f32; 4]) -> SubWorldPose {
        SubWorldPose {
            subworld_id: id,
            dimension_id: 0,
            pos: [x, 0.0, 0.0],
            quat,
            vel: [0.0; 3],
            ang_vel: [0.0; 3],
            flags: 0,
        }
    }

    #[test]
    fn sync_snapshot_inserts_updates_removes_and_interpolates() {
        let mut bank = SubWorldRenderBank::new();
        bank.apply_sync_frame(&SubWorldSyncFrame {
            poses: vec![
                pose(1, 0.0, [0.0, 0.0, 0.0, 1.0]),
                pose(2, 8.0, [0.0, 0.0, 0.0, 1.0]),
            ],
        });
        assert_eq!(bank.len(), 2);
        bank.apply_sync_frame(&SubWorldSyncFrame {
            poses: vec![pose(1, 10.0, [0.0, 0.0, 1.0, 0.0])],
        });
        assert_eq!(bank.len(), 1);
        assert!(bank.get(2).is_none());
        bank.interpolate_poses(0.5);
        let transform = bank.get(1).unwrap().transform;
        assert!((transform.position[0] - 5.0).abs() < 1e-5);
        assert!((transform.quaternion.iter().map(|v| v * v).sum::<f32>() - 1.0).abs() < 1e-5);
    }

    /// `SubWorldGpuCache::sync` runs once per composed frame and documents that
    /// a steady frame allocates nothing, so its live-id snapshots are retained
    /// buffers rather than two `collect()`s per frame. The removal pass reads
    /// the same (sorted, deduped) view of the bank either way.
    #[test]
    fn live_id_snapshots_reuse_their_buffers() {
        let mut bank = SubWorldRenderBank::new();
        bank.apply_sync_frame(&SubWorldSyncFrame {
            poses: vec![
                pose(1, 0.0, [0.0, 0.0, 0.0, 1.0]),
                pose(2, 8.0, [0.0, 0.0, 0.0, 1.0]),
            ],
        });
        let mut keys: Vec<SubworldBankKey> = Vec::new();
        collect_live_keys(&bank, &mut keys);
        assert_eq!(keys.len(), 2);
        let capacity = keys.capacity();
        assert!(capacity >= 2);

        // A second frame into the grown buffer reuses it.
        collect_live_keys(&bank, &mut keys);
        assert_eq!(keys.capacity(), capacity);

        // Removal shrinks the snapshot but keeps the allocation.
        bank.apply_sync_frame(&SubWorldSyncFrame {
            poses: vec![pose(1, 0.0, [0.0, 0.0, 0.0, 1.0])],
        });
        collect_live_keys(&bank, &mut keys);
        assert_eq!(keys.len(), 1);
        assert_eq!(keys.capacity(), capacity);

        // Batch kinds follow the same retained path.
        let mut kinds: Vec<u32> = Vec::new();
        collect_live_batch_kinds(&bank, &mut kinds);
        let kinds_len = kinds.len();
        collect_live_batch_kinds(&bank, &mut kinds);
        assert_eq!(kinds.len(), kinds_len);
    }

    /// Same sub-world id live in two dimensions at once (a stale ghost plus
    /// the authoritative hull): a pose delta routed under one dimension must
    /// move only that dimension's entry. The interpolator is keyed
    /// `(id, dim)` and `interpolate_poses` applies the exact bank key — an
    /// id-only lookup would prefer `(id, Some(0))` and drag the ghost with
    /// the other dimension's motion while the real hull stays tick-snapped.
    #[test]
    fn interpolate_poses_scopes_same_id_entries_by_dimension() {
        fn wire_record(
            id: u64,
            dim: u32,
            x: f64,
            mode: SubworldFrameMode,
        ) -> WireSubworldSyncFrame {
            WireSubworldSyncFrame {
                mode,
                records: vec![SubworldPoseRecord {
                    subworld_id: id,
                    dimension_id: dim,
                    revision: 1,
                    pos: [x, 0.0, 0.0],
                    quat: [0.0, 0.0, 0.0, 1.0],
                    vel: [0.0; 3],
                    ang_vel: [0.0; 3],
                    pivot: [0.0; 3],
                    flags: 0,
                    voxels: Vec::new(),
                }],
            }
        }

        let mut bank = SubWorldRenderBank::new();
        bank.apply_sync_frame_detailed(&wire_record(5, 0, 10.0, SubworldFrameMode::Spawn));
        bank.apply_sync_frame_detailed(&wire_record(5, 1, 110.0, SubworldFrameMode::Spawn));
        assert!(bank.get_network(5, 0).is_some());
        assert!(bank.get_network(5, 1).is_some());

        // A 10-block delta stays under the 32-block snap threshold, so the
        // interpolated pose lands halfway between the spawn and pose poses.
        bank.apply_sync_frame_detailed(&wire_record(5, 1, 120.0, SubworldFrameMode::Pose));
        bank.interpolate_poses(0.5);

        let ghost = bank.get_network(5, 0).expect("dim-0 entry survives");
        let real = bank.get_network(5, 1).expect("dim-1 entry updated");
        assert!(
            (ghost.transform.position[0] - 10.0).abs() < 1e-4,
            "the dim-0 entry must not inherit the dim-1 pose stream: {:?}",
            ghost.transform.position
        );
        assert!(
            (real.transform.position[0] - 115.0).abs() < 1e-4,
            "the dim-1 entry interpolates its own record: {:?}",
            real.transform.position
        );
    }

    #[test]
    fn subworld_light_packs_decodes_and_clears() {
        // The packed word round-trips and defaults to disabled.
        assert_eq!(
            unpack_subworld_light(pack_subworld_light(14, 9)),
            Some((14, 9))
        );
        assert_eq!(
            unpack_subworld_light(pack_subworld_light(0, 0)),
            Some((0, 0))
        );
        assert_eq!(unpack_subworld_light(0), None);
        assert_eq!(pack_subworld_light(255, 255) & 0xff, 0xff);

        let mut bank = SubWorldRenderBank::new();
        let mesh = box_mesh([0.0; 3], [1.0; 3], [1.0; 3]);
        bank.upsert_contraption_subworld(7, [0.0; 3], [0.0, 1.0, 0.0], 0.0, &mesh);
        // Unknown ids fail cleanly; known ids accept the sample without
        // touching the geometry-dirty flag (draw-uniform carry).
        assert!(!bank.set_subworld_light(99, 15, 15));
        assert!(bank.set_subworld_light(7, 4, 15));
        let entry = bank.get(7).unwrap();
        assert_eq!(unpack_subworld_light(entry.world_light), Some((4, 15)));
        assert!(entry.dirty);
        // A pitch-black cave sample stays enabled — `0` is not a disable.
        assert!(bank.set_subworld_light(7, 0, 0));
        assert_eq!(
            unpack_subworld_light(bank.get(7).unwrap().world_light),
            Some((0, 0))
        );
        assert!(bank.clear_subworld_light(7));
        assert_eq!(
            unpack_subworld_light(bank.get(7).unwrap().world_light),
            None
        );
        assert!(!bank.clear_subworld_light(99));
        // Entries minted through the sync path default to env-only shading.
        bank.apply_sync_frame(&SubWorldSyncFrame {
            poses: vec![pose(11, 0.0, [0.0, 0.0, 0.0, 1.0])],
        });
        assert_eq!(
            unpack_subworld_light(bank.get(11).unwrap().world_light),
            None
        );
    }

    #[test]
    fn transform_lerp_slerp_uses_shortest_arc_and_is_nan_safe() {
        let prev = SubWorldTransform::IDENTITY;
        let mut curr = SubWorldTransform::IDENTITY;
        curr.quaternion = quat_from_axis_angle([0.0, 1.0, 0.0], 350.0f32.to_radians());
        curr.position = [10.0, 2.0, -4.0];
        curr.scale = 2.0;
        let mid = SubWorldTransform::lerp_slerp(&prev, &curr, 0.5);
        assert_eq!(mid.position, [5.0, 1.0, -2.0]);
        assert!((mid.scale - 1.5).abs() < 1e-6);
        assert!(
            mid.quaternion[1] < 0.0,
            "350 degrees must interpolate as -10 degrees, not the long way: {:?}",
            mid.quaternion
        );
        assert!((mid.quaternion.iter().map(|v| v * v).sum::<f32>() - 1.0).abs() < 1e-5);

        let at_prev = SubWorldTransform::lerp_slerp(&prev, &curr, f32::NAN);
        assert_eq!(at_prev.position, prev.position);
        let mut bad = curr;
        bad.position[0] = f32::NAN;
        bad.quaternion = [f32::NAN; 4];
        bad.scale = -1.0;
        let sanitized = SubWorldTransform::lerp_slerp(&prev, &bad, 0.5);
        assert!(sanitized.position.iter().all(|v| v.is_finite()));
        assert!(sanitized.quaternion.iter().all(|v| v.is_finite()));
        assert!(sanitized.scale.is_finite() && sanitized.scale > 0.0);
    }

    #[test]
    fn rider_local_lock_point_round_trip() {
        let transform = SubWorldTransform {
            position: [12.5, 70.0, -8.25],
            quaternion: quat_from_axis_angle([0.3, 1.0, -0.2], 67.0f32.to_radians()),
            scale: 1.75,
        };
        let local = [1.25, -0.5, 3.0];
        let world = transform.transform_point(local);
        let round_trip = transform.inverse_transform_point(world);
        for index in 0..3 {
            assert!(
                (round_trip[index] - local[index]).abs() < 2.0e-5,
                "axis {index}: {round_trip:?} != {local:?}"
            );
        }
        assert_eq!(transform.transform_point([f32::NAN; 3]), transform.position);
        assert_eq!(transform.inverse_transform_point([f32::NAN; 3]), [0.0; 3]);
    }

    #[test]
    fn bank_preserves_tick_endpoints_interpolates_and_snaps_teleports() {
        let mut bank = SubWorldRenderBank::new();
        let mesh = box_mesh([0.0; 3], [1.0; 3], [1.0; 3]);
        bank.upsert_contraption_subworld(9, [0.0; 3], [0.0, 1.0, 0.0], 0.0, &mesh);
        let mut target = SubWorldTransform::IDENTITY;
        target.position = [10.0, 0.0, 0.0];
        assert!(bank.set_transform(9, target));
        let mid = bank.interpolated_transform(9, 0.5).unwrap();
        assert_eq!(mid.position, [5.0, 0.0, 0.0]);
        assert_eq!(bank.get(9).unwrap().prev_transform.position, [0.0; 3]);

        let teleport = SubWorldTransform {
            position: [80.0, 0.0, 0.0],
            ..SubWorldTransform::IDENTITY
        };
        assert!(bank.snap_transform(9, teleport));
        let entry = bank.get(9).unwrap();
        assert_eq!(entry.prev_transform.position, [80.0, 0.0, 0.0]);
        assert_eq!(entry.interpolated_transform(0.0).position, [80.0, 0.0, 0.0]);

        assert!(bank.set_protrusion_margin(9, 2.5));
        assert_eq!(bank.get(9).unwrap().effective_protrusion_margin(), 2.5);
        assert!(bank.set_protrusion_margin(9, f32::NAN));
        assert_eq!(bank.get(9).unwrap().effective_protrusion_margin(), 0.0);
        assert!(bank.set_protrusion_margin(9, -1.0));
        assert_eq!(bank.get(9).unwrap().effective_protrusion_margin(), 0.0);
    }
}

// ---------------------------------------------------------------------------
// GPU-side cache: one buffer pair per sub-world, one stream per batch
// ---------------------------------------------------------------------------

/// GPU-resident copy of one [`SubWorldRenderEntry`].
pub struct GpuSubWorldEntry {
    /// Sub-world id mirrored from the bank (cloud decks and shadow
    /// filters key on it).
    pub id: u64,
    /// Raw `DimId` slot this entry renders in: the network owner's
    /// `dim_id`, or the bank's `view_dim` for local entries. Composed
    /// passes compare it against the pass's dimension so foreign-dimension
    /// geometry (including synthetic portal mirrors and stale ghosts) never
    /// draws into the wrong view.
    pub dim: Option<u32>,
    /// Transform mirrored from the bank.
    pub transform: SubWorldTransform,
    /// Global alpha multiplier.
    pub alpha: f32,
    /// Packed world-light word mirrored from the bank (`0` = disabled).
    pub world_light: u32,
    /// Portal half-space clip mirrored from the bank.
    pub clip_keep: [f32; 4],
    /// Conservative culling expansion mirrored from the bank.
    pub protrusion_margin: f32,
    /// Index count in `indices`.
    pub index_count: u32,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    vertex_capacity: usize,
    index_capacity: usize,
}

/// GPU-resident copy of one [`InstancedPartBatch`].
pub struct GpuInstancedBatch {
    /// Shared template id.
    pub mesh_kind: u32,
    /// Raw `DimId` slot the batch renders in (the bank's `view_dim` —
    /// instanced parts are always viewer-side geometry). Composed passes
    /// compare it against the pass's dimension like [`GpuSubWorldEntry::dim`].
    pub dim: Option<u32>,
    /// Batch model transform.
    pub transform: SubWorldTransform,
    /// Portal half-space clip mirrored from the bank batch.
    pub clip_keep: [f32; 4],
    /// Template index count.
    pub index_count: u32,
    /// Live instance count in `instances`.
    pub instance_count: u32,
    template_vertices: wgpu::Buffer,
    template_indices: wgpu::Buffer,
    instances: wgpu::Buffer,
    vertex_capacity: usize,
    index_capacity: usize,
    instance_capacity: usize,
}

impl GpuSubWorldEntry {
    /// Vertex buffer accessor for the render pass.
    pub fn vertex_buffer(&self) -> &wgpu::Buffer {
        &self.vertices
    }

    /// Index buffer accessor for the render pass.
    pub fn index_buffer(&self) -> &wgpu::Buffer {
        &self.indices
    }
}

impl GpuInstancedBatch {
    /// Template vertex buffer accessor.
    pub fn template_vertex_buffer(&self) -> &wgpu::Buffer {
        &self.template_vertices
    }

    /// Template index buffer accessor.
    pub fn template_index_buffer(&self) -> &wgpu::Buffer {
        &self.template_indices
    }

    /// Instance record buffer accessor.
    pub fn instance_buffer(&self) -> &wgpu::Buffer {
        &self.instances
    }
}

fn vertex_upload_buffer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    verts: &[TerrainVertex],
    existing: Option<(wgpu::Buffer, usize)>,
) -> (wgpu::Buffer, usize) {
    let needed = verts.len();
    if let Some((buffer, capacity)) = existing {
        if capacity >= needed {
            if needed > 0 {
                queue.write_buffer(&buffer, 0, bytemuck::cast_slice(verts));
            }
            return (buffer, capacity);
        }
    }
    let capacity = needed.max(16) + needed / 2;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: (capacity * std::mem::size_of::<TerrainVertex>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    if needed > 0 {
        queue.write_buffer(&buffer, 0, bytemuck::cast_slice(verts));
    }
    (buffer, capacity)
}

fn index_upload_buffer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    indices: &[u32],
    existing: Option<(wgpu::Buffer, usize)>,
) -> (wgpu::Buffer, usize) {
    let needed = indices.len();
    if let Some((buffer, capacity)) = existing {
        if capacity >= needed {
            if needed > 0 {
                queue.write_buffer(&buffer, 0, bytemuck::cast_slice(indices));
            }
            return (buffer, capacity);
        }
    }
    let capacity = needed.max(16) + needed / 2;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: (capacity * std::mem::size_of::<u32>()) as u64,
        usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    if needed > 0 {
        queue.write_buffer(&buffer, 0, bytemuck::cast_slice(indices));
    }
    (buffer, capacity)
}

fn instance_upload_buffer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    records: &[InstancedPartRecord],
    existing: Option<(wgpu::Buffer, usize)>,
) -> (wgpu::Buffer, usize) {
    let needed = records.len();
    if let Some((buffer, capacity)) = existing {
        if capacity >= needed {
            if needed > 0 {
                queue.write_buffer(&buffer, 0, bytemuck::cast_slice(records));
            }
            return (buffer, capacity);
        }
    }
    let capacity = needed.max(16) + needed / 2;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: (capacity * std::mem::size_of::<InstancedPartRecord>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    if needed > 0 {
        queue.write_buffer(&buffer, 0, bytemuck::cast_slice(records));
    }
    (buffer, capacity)
}

/// Fill `live` with the bank's sorted entry keys, reusing its allocation.
fn collect_live_keys(bank: &SubWorldRenderBank, live: &mut Vec<SubworldBankKey>) {
    live.clear();
    live.extend(bank.keyed_entries().map(|(key, _)| key));
}

/// Fill `live` with the bank's sorted batch kinds, reusing its allocation.
fn collect_live_batch_kinds(bank: &SubWorldRenderBank, live: &mut Vec<u32>) {
    live.clear();
    live.extend(bank.batches().map(|batch| batch.mesh_kind));
}

/// GPU-resident mirror of [`SubWorldRenderBank`]: per-entry vertex/index
/// buffers and per-batch template/instance buffers. `sync` re-uploads only
/// dirty payloads and releases removed ids, so a steady frame allocates
/// nothing and touches no geometry.
#[derive(Default)]
pub struct SubWorldGpuCache {
    entries: BTreeMap<SubworldBankKey, GpuSubWorldEntry>,
    batches: BTreeMap<u32, GpuInstancedBatch>,
    /// The bank's `view_dim` at the last `sync`, mirrored so composed passes
    /// can tag the main view without reaching back into the bank.
    view_dim: Option<u32>,
    /// Retained live-id scratch, so a steady [`Self::sync`] allocates nothing.
    live_scratch: Vec<SubworldBankKey>,
    live_batch_scratch: Vec<u32>,
}

impl SubWorldGpuCache {
    /// Empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// The raw dimension slot the main composed pass renders, if known.
    pub fn view_dim(&self) -> Option<u32> {
        self.view_dim
    }

    /// Uploaded sub-world count.
    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    /// Uploaded instanced-batch count.
    pub fn batch_count(&self) -> usize {
        self.batches.len()
    }

    /// GPU entries in id order (draw order).
    pub fn entries(&self) -> impl Iterator<Item = &GpuSubWorldEntry> {
        self.entries.values()
    }

    /// GPU batches in `mesh_kind` order (draw order).
    pub fn batches(&self) -> impl Iterator<Item = &GpuInstancedBatch> {
        self.batches.values()
    }

    /// Mirror `bank` onto the device: upload dirty geometry/instance
    /// payloads, refresh transforms/alphas, release removed ids, and clear
    /// the bank's dirty flags.
    pub fn sync(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        bank: &mut SubWorldRenderBank,
    ) {
        let view_dim = bank.view_dim();
        self.view_dim = view_dim;
        // Drop GPU entries whose sub-world was removed (both sides are
        // sorted, so binary search keeps this O(n log n)). The live-id lists
        // are reused rather than collected, because the doc invariant above is
        // that a steady frame allocates nothing and this runs every frame.
        collect_live_keys(bank, &mut self.live_scratch);
        let live = &self.live_scratch;
        self.entries.retain(|key, _| live.binary_search(key).is_ok());
        collect_live_batch_kinds(bank, &mut self.live_batch_scratch);
        let live_batches = &self.live_batch_scratch;
        self.batches
            .retain(|kind, _| live_batches.binary_search(kind).is_ok());

        for (key, entry) in bank.keyed_entries_mut() {
            let entry_dim = match entry.owner {
                SubworldOwner::Network { dim_id, .. } => Some(dim_id),
                SubworldOwner::Local => view_dim,
            };
            let gpu = match self.entries.remove(&key) {
                Some(mut gpu) => {
                    if entry.dirty {
                        let (vbuf, vcap) = vertex_upload_buffer(
                            device,
                            queue,
                            "subworld-verts",
                            &entry.vertices,
                            Some((gpu.vertices, gpu.vertex_capacity)),
                        );
                        gpu.vertices = vbuf;
                        gpu.vertex_capacity = vcap;
                        let (ibuf, icap) = index_upload_buffer(
                            device,
                            queue,
                            "subworld-indices",
                            &entry.indices,
                            Some((gpu.indices, gpu.index_capacity)),
                        );
                        gpu.indices = ibuf;
                        gpu.index_capacity = icap;
                    }
                    gpu
                }
                None => {
                    let (vertices, vertex_capacity) = vertex_upload_buffer(
                        device,
                        queue,
                        "subworld-verts",
                        &entry.vertices,
                        None,
                    );
                    let (indices, index_capacity) = index_upload_buffer(
                        device,
                        queue,
                        "subworld-indices",
                        &entry.indices,
                        None,
                    );
                    GpuSubWorldEntry {
                        id: entry.id,
                        dim: entry_dim,
                        transform: entry.transform,
                        alpha: entry.alpha,
                        world_light: entry.world_light,
                        clip_keep: entry.clip_keep,
                        protrusion_margin: entry.effective_protrusion_margin(),
                        index_count: entry.indices.len() as u32,
                        vertices,
                        indices,
                        vertex_capacity,
                        index_capacity,
                    }
                }
            };
            let mut gpu = gpu;
            gpu.dim = entry_dim;
            gpu.transform = entry.transform;
            gpu.alpha = entry.alpha;
            gpu.world_light = entry.world_light;
            gpu.clip_keep = entry.clip_keep;
            gpu.protrusion_margin = entry.effective_protrusion_margin();
            gpu.index_count = entry.indices.len() as u32;
            entry.dirty = false;
            self.entries.insert(key, gpu);
        }

        for batch in bank.batches_mut() {
            let gpu = match self.batches.remove(&batch.mesh_kind) {
                Some(mut gpu) => {
                    if batch.geometry_dirty {
                        let (vbuf, vcap) = vertex_upload_buffer(
                            device,
                            queue,
                            "part-template-verts",
                            &batch.template_vertices,
                            Some((gpu.template_vertices, gpu.vertex_capacity)),
                        );
                        gpu.template_vertices = vbuf;
                        gpu.vertex_capacity = vcap;
                        let (ibuf, icap) = index_upload_buffer(
                            device,
                            queue,
                            "part-template-indices",
                            &batch.template_indices,
                            Some((gpu.template_indices, gpu.index_capacity)),
                        );
                        gpu.template_indices = ibuf;
                        gpu.index_capacity = icap;
                    }
                    if batch.instances_dirty {
                        let (buf, cap) = instance_upload_buffer(
                            device,
                            queue,
                            "part-instances",
                            &batch.instances,
                            Some((gpu.instances, gpu.instance_capacity)),
                        );
                        gpu.instances = buf;
                        gpu.instance_capacity = cap;
                    }
                    gpu
                }
                None => {
                    let (template_vertices, vertex_capacity) = vertex_upload_buffer(
                        device,
                        queue,
                        "part-template-verts",
                        &batch.template_vertices,
                        None,
                    );
                    let (template_indices, index_capacity) = index_upload_buffer(
                        device,
                        queue,
                        "part-template-indices",
                        &batch.template_indices,
                        None,
                    );
                    let (instances, instance_capacity) = instance_upload_buffer(
                        device,
                        queue,
                        "part-instances",
                        &batch.instances,
                        None,
                    );
                    GpuInstancedBatch {
                        mesh_kind: batch.mesh_kind,
                        dim: view_dim,
                        transform: batch.transform,
                        clip_keep: batch.clip_keep,
                        index_count: batch.template_indices.len() as u32,
                        instance_count: batch.instances.len() as u32,
                        template_vertices,
                        template_indices,
                        instances,
                        vertex_capacity,
                        index_capacity,
                        instance_capacity,
                    }
                }
            };
            let mut gpu = gpu;
            gpu.dim = view_dim;
            gpu.transform = batch.transform;
            gpu.clip_keep = batch.clip_keep;
            gpu.index_count = batch.template_indices.len() as u32;
            gpu.instance_count = batch.instances.len() as u32;
            batch.geometry_dirty = false;
            batch.instances_dirty = false;
            self.batches.insert(batch.mesh_kind, gpu);
        }
    }
}

// ---------------------------------------------------------------------------
// Uniform mirrors (Pod) for the composed pass
// ---------------------------------------------------------------------------

/// Per-draw uniform record: `view_proj * model` (pre-composed on the CPU so
/// the shader costs one multiply) plus the model matrix for world-space
/// normals, the chunk-fade alpha, and a global alpha multiplier. Padded to
/// exactly [`DRAW_UNIFORM_STRIDE`] bytes so the scratch vec writes into the
/// dynamic-offset pool at the stride the offsets index.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct CompositeDrawUniforms {
    /// `view_proj * model` clip transform.
    pub mvp: Mat4,
    /// Model matrix for world-space position/normal.
    pub model: Mat4,
    /// `x` = chunk-fade alpha, `y` = global alpha multiplier, `z` = vertex
    /// light-mode word (`1` = the `packed_albedo` flags byte holds raw
    /// `(block << 4 | sky)` nibbles and `lit_fs` shades through the 16x16
    /// light map, `0` = the byte stays material flags).
    pub params: [f32; 4],
    /// `xy` = per-draw dynamic-light mask (bitcast `u64`, `0` =
    /// check-all); `z` = bitcast packed sub-world world-light word
    /// ([`pack_subworld_light`], `0` = disabled); `w` reserved.
    pub params2: [f32; 4],
    /// Two-side portal half-space clip, reclaimed from the stride padding
    /// so the record keeps its [`DRAW_UNIFORM_STRIDE`] size: `xyz` is the
    /// unit keep normal and `w` is `-dot(xyz, plane_point)`, both built by
    /// [`crate::renderer::portal_half_space_clip_plane`].
    /// [`PORTAL_CLIP_DISABLED`] (the [`Default`]) leaves the vanilla draw
    /// path byte-identical; otherwise `lit_fs` discards every fragment with
    /// `dot(world, xyz) + w < 0.0` — the side a straddling Create
    /// contraption / Aeronautics airship must not rasterize into.
    pub clip_keep: [f32; 4],
    /// Stride padding: 176 bytes of data + 80 bytes pad = 256.
    pub _stride_pad: [f32; 20],
}

/// A draw with no half-space clip: the vanilla default, and the
/// fail-closed value [`crate::renderer::portal_half_space_clip_plane`]
/// returns for a degenerate plane.
pub const PORTAL_CLIP_DISABLED: [f32; 4] = [0.0; 4];

/// Byte stride the dynamic-offset draw uniform pool steps by (the wgpu
/// minimum uniform offset alignment on all primary backends).
pub const DRAW_UNIFORM_STRIDE: u32 = 256;

const _: () = assert!(
    std::mem::size_of::<CompositeDrawUniforms>() == DRAW_UNIFORM_STRIDE as usize,
    "CompositeDrawUniforms must pack to the dynamic-offset stride"
);

/// Shared environment uniform: sun, hemisphere ambient, fog density/shape,
/// and the underwater/cave depth tint the [`crate::atmosphere::BiomeAtmosphereBlender`]
/// resolves each frame.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct CompositeEnvUniforms {
    /// `xyz` = unit direction toward the sun, `w` = sun intensity.
    pub sun: [f32; 4],
    /// `rgb` = hemisphere ambient, `w` = exposure/brightness scale.
    pub ambient: [f32; 4],
    /// `x`/`y` are reserved zero: vanilla's fog metric is the pure
    /// `smoothstep` over `frame.fog_start..frame.fog_end`, so no
    /// density/exponential lane is published at all. `z` = `1.0` selects
    /// vanilla's `FogShape.CYLINDER` metric `max(length(xz), |y|)` and `0.0`
    /// the `FogShape.SPHERE` `length(pos)` that lava, powder snow, the
    /// Nether's thick fog, blindness and darkness keep. `w` = the frame's
    /// `level.effects().constantAmbientLight()` bit (`1.0` in the Nether),
    /// which the terrain vertex stage folds into `ClientLevel.getShade`.
    pub atmo: [f32; 4],
    /// `rgb` = depth tint color, `w` = depth tint strength.
    pub depth_tint: [f32; 4],
    /// `x` = the Sky Quality tier also written to the sky UBO's
    /// `render_params.x` (`0` = vanilla parity, no grade; `>= 1` = graded),
    /// `y` = precipitation wetness `0..=1` for the enhanced-tier wet-rock
    /// specular lane (producers currently write `0.0`), `z`/`w` reserved.
    pub tone: [f32; 4],
}

/// `Pod` mirror of client-port's `GpuPointLight` (32 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuPointLightGpu {
    /// `xyz` = light position, `w` = radius.
    pub position_radius: [f32; 4],
    /// `rgb` = color, `w` = intensity.
    pub color_intensity: [f32; 4],
}

/// `Pod` mirror of client-port's [`VfxLightUniforms`]: 64 point lights plus
/// a count word — the binding [`COMPOSITE_LIT_WGSL`] and
/// [`COMPOSITE_TERRAIN_WGSL`] share.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct VfxLightsGpu {
    /// `x` = live light count.
    pub light_count: [u32; 4],
    /// Packed point lights.
    pub lights: [GpuPointLightGpu; 64],
}

impl From<&VfxLightUniforms> for VfxLightsGpu {
    fn from(src: &VfxLightUniforms) -> Self {
        let mut out = Self {
            light_count: src.light_count,
            lights: [GpuPointLightGpu::default(); 64],
        };
        for (dst, src) in out.lights.iter_mut().zip(src.lights.iter()) {
            *dst = GpuPointLightGpu {
                position_radius: src.position_radius,
                color_intensity: src.color_intensity,
            };
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Geometry helpers
// ---------------------------------------------------------------------------

const BOX_FACE_CORNER_STEPS: [(usize, usize); 4] = [(0, 0), (1, 0), (1, 1), (0, 1)];
const BOX_FACE_BASIS_ROTATIONS: [(usize, usize); 6] = [
    (Direction::East as usize, 0),
    (Direction::West as usize, 1),
    (Direction::Up as usize, 0),
    (Direction::Down as usize, 3),
    (Direction::South as usize, 0),
    (Direction::North as usize, 3),
];

/// Face table for one axis-aligned box: `(outward normal, four corners)`
/// per face in `+X, -X, +Y, -Y, +Z, -Z` order — the same order
/// `vanilla_plus_nature`'s `FACE_POS_X..FACE_NEG_Z` bit flags enumerate.
/// Corners wind counter-clockwise seen from outside.
pub(crate) fn box_face_corners(min: [f32; 3], max: [f32; 3]) -> [([f32; 3], [[f32; 3]; 4]); 6] {
    std::array::from_fn(|face| {
        let (basis_index, rotation) = BOX_FACE_BASIS_ROTATIONS[face];
        let basis = &DIR_BASIS[basis_index];
        let corners = std::array::from_fn(|corner| {
            let (u, v) = BOX_FACE_CORNER_STEPS[(corner + rotation) % BOX_FACE_CORNER_STEPS.len()];
            std::array::from_fn(|axis| {
                let unit = basis.origin[axis] as i8
                    + u as i8 * basis.u_axis[axis]
                    + v as i8 * basis.v_axis[axis];
                debug_assert!(matches!(unit, 0 | 1));
                if unit == 1 { max[axis] } else { min[axis] }
            })
        });
        (basis.n.map(|n| n as f32), corners)
    })
}

/// Emit one axis-aligned box as a [`TerrainVertex`] mesh (positions in
/// `min..=max`, outward unit normals, uniform `albedo`). Returns
/// `(vertices, indices)` — 24 verts / 36 indices — for airship hulls,
/// cloud cells, and instanced mechanical-part templates.
pub fn box_mesh(min: [f32; 3], max: [f32; 3], albedo: [f32; 3]) -> (Vec<TerrainVertex>, Vec<u32>) {
    let faces = box_face_corners(min, max);
    let mut vertices = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(36);
    for (normal, corners) in faces {
        let base = vertices.len() as u32;
        for (corner, position) in corners.into_iter().enumerate() {
            vertices.push(TerrainVertex::new(
                position,
                normal,
                albedo,
                [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]][corner],
                u32::MAX,
            ));
        }
        indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    (vertices, indices)
}

/// One filled voxel of a sub-world hull grid (a Create contraption block or
/// an Aeronautics airship deck block): the material every exposed face of
/// the cell carries verbatim — albedo color, the `TerrainVertex`
/// material-flags byte, and the atlas tile (`u32::MAX` = untextured).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SubWorldCell {
    /// Linear-ish albedo rgb.
    pub albedo: [f32; 3],
    /// Material-flags byte in `TerrainVertex::packed_albedo` bits 24..32.
    pub material_flags: u8,
    /// Index into the uploaded atlas rectangle table; `u32::MAX` untextured.
    pub atlas_index: u32,
}

/// Greedy-merged voxel-hull geometry: [`TerrainVertex`] vertices plus `u32`
/// indices — the exact layout [`box_mesh`] and the lit pipeline consume.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SubWorldMesh {
    /// Merged-quad vertices, four per quad.
    pub vertices: Vec<TerrainVertex>,
    /// Two triangles per quad.
    pub indices: Vec<u32>,
}

/// 6-axis 2D greedy voxel-hull mesher for Create contraption and
/// Aeronautics airship sub-worlds.
///
/// `cell_at` samples the bounded `dims` grid: `Some(cell)` is a solid voxel,
/// `None` empty space. A cell face is exposed exactly when the neighbour
/// along its normal is empty or outside the grid — shared interior faces
/// are culled on both sides. Exposed faces are then greedy-merged into
/// maximal coplanar rectangles whose cells carry the identical
/// [`SubWorldCell`] material, so the emitted hull preserves the exact
/// exposed surface area, outward normals, material flags and per-block UV
/// tiling of the naive one-quad-per-face mesh (merged quads keep
/// world-proportional tangent-plane UVs, like the cloud mesher).
pub fn greedy_voxel_hull_mesh(
    dims: [usize; 3],
    mut cell_at: impl FnMut(usize, usize, usize) -> Option<SubWorldCell>,
) -> SubWorldMesh {
    let mut mesh = SubWorldMesh::default();
    if dims.contains(&0) {
        return mesh;
    }
    let mut mask: Vec<Option<SubWorldCell>> = Vec::new();
    for axis in 0..3 {
        let u_ax = (axis + 1) % 3;
        let v_ax = (axis + 2) % 3;
        let (nu, nv) = (dims[u_ax], dims[v_ax]);
        for step in [-1i32, 1] {
            // `box_face_corners` order is +X,-X,+Y,-Y,+Z,-Z.
            let face_index = axis * 2 + usize::from(step < 0);
            for slice in 0..dims[axis] {
                mask.clear();
                mask.resize(nu * nv, None);
                for v in 0..nv {
                    for u in 0..nu {
                        let mut p = [0usize; 3];
                        p[axis] = slice;
                        p[u_ax] = u;
                        p[v_ax] = v;
                        let Some(cell) = cell_at(p[0], p[1], p[2]) else {
                            continue;
                        };
                        let next = p[axis] as i32 + step;
                        let exposed = !(0..dims[axis] as i32).contains(&next) || {
                            let mut q = p;
                            q[axis] = next as usize;
                            cell_at(q[0], q[1], q[2]).is_none()
                        };
                        if exposed {
                            mask[v * nu + u] = Some(cell);
                        }
                    }
                }
                for v in 0..nv {
                    for u in 0..nu {
                        let index = v * nu + u;
                        let Some(cell) = mask[index] else {
                            continue;
                        };
                        let mut width = 1usize;
                        while u + width < nu && mask[v * nu + u + width] == Some(cell) {
                            width += 1;
                        }
                        let mut height = 1usize;
                        'grow: while v + height < nv {
                            for k in 0..width {
                                if mask[(v + height) * nu + u + k] != Some(cell) {
                                    break 'grow;
                                }
                            }
                            height += 1;
                        }
                        for dv in 0..height {
                            mask[(v + dv) * nu + u..(v + dv) * nu + u + width].fill(None);
                        }
                        let mut min = [0.0f32; 3];
                        let mut max = [0.0f32; 3];
                        min[axis] = (slice as i32 + i32::from(step > 0)) as f32;
                        max[axis] = min[axis];
                        min[u_ax] = u as f32;
                        max[u_ax] = (u + width) as f32;
                        min[v_ax] = v as f32;
                        max[v_ax] = (v + height) as f32;
                        let (normal, corners) = box_face_corners(min, max)[face_index];
                        let base = mesh.vertices.len() as u32;
                        for position in corners {
                            let mut vertex = TerrainVertex::new(
                                position,
                                normal,
                                cell.albedo,
                                [position[u_ax], position[v_ax]],
                                cell.atlas_index,
                            );
                            vertex.set_material_flags(cell.material_flags);
                            mesh.vertices.push(vertex);
                        }
                        mesh.indices
                            .extend([base, base + 1, base + 2, base, base + 2, base + 3]);
                    }
                }
            }
        }
    }
    mesh
}

// ---------------------------------------------------------------------------
// Composed-pass WGSL modules
// ---------------------------------------------------------------------------

/// Packed-vertex terrain for the composed frame: the same 16-byte
/// `PackedVertex` decode as the built-in opaque shader, plus a per-draw
/// `fade_alpha` dissolve (new chunks blend in from the fog color instead of
/// popping), the vanilla `FogShape`-selected `smoothstep` fog, depth tint, and
/// the shared VFX1 dynamic colored point lights.
///
/// Bind groups: `0` = `frame` + `section` uniforms (the existing terrain
/// bind groups), `1` = [`CompositeDrawUniforms`] via dynamic offset,
/// `2` = [`CompositeEnvUniforms`] + [`VfxLightsGpu`].
pub const COMPOSITE_TERRAIN_WGSL: &str = megu_client_mesh::wgsl_with_srgb_decode!(
    "\
// Composed-pass opaque terrain: packed vertex + fade + lights + vanilla fog.
struct FrameUniforms {
    view_proj: mat4x4<f32>,
    camera_pos: vec3<f32>,
    fog_start: f32,
    fog_color: vec3<f32>,
    fog_end: f32,
    _pad: vec4<f32>,
    // Camera-relative lane: `camera_pos = camera_anchor + camera_frac`
    // splits the eye into an exact integer block anchor plus a sub-block
    // fraction, so `section.origin_i - camera_anchor` stays a small exact
    // integer difference at any world coordinate. `view_proj_rel` is
    // `view_proj * T(camera_pos)` — it maps camera-relative positions
    // straight to clip space, keeping far-world vertices at f32
    // sub-millimeter precision instead of jittering on the 0.0625-block
    // quantum an absolute `vec3<f32>` position carries at X/Z = 1e6.
    camera_anchor: vec3<i32>,
    _pad_anchor: i32,
    camera_frac: vec3<f32>,
    _pad_frac: f32,
    view_proj_rel: mat4x4<f32>,
};

struct SectionUniforms {
    origin: vec3<f32>,
    _pad0: f32,
    biome_tint: vec3<f32>,
    biome_tint_strength: f32,
    // Exact integer section min (`coord * 16`) — the camera-relative
    // decode subtracts `frame.camera_anchor` in i32 before widening to
    // f32, so the origin never passes through an absolute f32.
    origin_i: vec3<i32>,
    _pad_origin_i: i32,
};

struct DrawUniforms {
    mvp: mat4x4<f32>,
    model: mat4x4<f32>,
    params: vec4<f32>,
    params2: vec4<f32>,
};

struct EnvUniforms {
    sun: vec4<f32>,
    ambient: vec4<f32>,
    atmo: vec4<f32>,
    depth_tint: vec4<f32>,
    // Sky Quality tier, the same value the sky UBO carries in
    // `render_params.x`: `0` is vanilla parity (no grade at all).
    tone: vec4<f32>,
};

struct PointLight {
    position_radius: vec4<f32>,
    color_intensity: vec4<f32>,
};

struct DynamicLights {
    light_count: vec4<u32>,
    lights: array<PointLight, 64>,
};

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(0) @binding(1) var<uniform> section: SectionUniforms;
@group(1) @binding(0) var<uniform> draw: DrawUniforms;
@group(2) @binding(0) var<uniform> env: EnvUniforms;
@group(2) @binding(1) var<uniform> dyn_lights: DynamicLights;
// One slot per atlas sprite: `rect` is the active `.mcmeta` frame window
// (whole-strip rect for static sprites) and `anim` carries the next
// slot's top edge plus the `interpolate` blend factor.
struct SpriteFrame {
    rect: vec4<f32>,
    anim: vec4<f32>,
};
struct AtlasRects { rects: array<SpriteFrame> };
@group(2) @binding(2) var atlas_tex: texture_2d<f32>;
@group(2) @binding(3) var atlas_sampler: sampler;
@group(2) @binding(4) var<storage, read> atlas_rects: AtlasRects;
struct AtlasStates { sprites: array<u32> };
@group(2) @binding(5) var<storage, read> atlas_states: AtlasStates;
// Vanilla `LightTexture`: a 16x16 table indexed by `(block, sky)`, rebuilt
// on the CPU whenever `sky_darken`, gamma or the dimension ambient moves.
@group(2) @binding(6) var lightmap_tex: texture_2d<f32>;
@group(2) @binding(7) var lightmap_sampler: sampler;

struct TerrainVertex {
    @location(0) packed_pos: u32,
    @location(1) state_id: u32,
    @location(2) attributes: u32,
    @location(3) tint: u32,
};

struct TerrainFragment {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) albedo: vec3<f32>,
    @location(3) light: vec3<f32>,
    @location(4) uv: vec2<f32>,
    @location(5) @interpolate(flat) atlas_rect: vec4<f32>,
    @location(6) fog: f32,
    @location(7) @interpolate(flat) atlas_anim: vec4<f32>,
    // `(fluid_kind, direction, sin(flow), cos(flow))` — `x == 0` for every
    // non-fluid quad, which keeps the plain `tiled_uv` path unchanged.
    @location(8) @interpolate(flat) fluid: vec4<f32>,
    // Quantised flow byte: `0` marks a still cell, which Vanilla samples with
    // the whole still sprite instead of the rotated middle half.
    @location(9) @interpolate(flat) fluid_flow: f32,
    // Per-vertex world `(block, sky)` light nibble decoded in `terrain_vs`;
    // sky-gated optical terms read `0` inside sealed caves.
    @location(10) sky_light: f32,
};

// Vanilla `Direction.getShade` table (Down, Up, North, South, West,
// East): mirrored from `VANILLA_FACE_SHADE` in this module.
const FACE_SHADE = array<f32, 6>(0.5, 1.0, 0.8, 0.8, 0.6, 0.6);
const AO_SHADE = array<f32, 4>(0.4, 0.6, 0.8, 1.0);
// `LiquidBlockRenderer.a`'s `0.001F`: every fluid face is pulled back along
// its own normal so it never shares a plane with the block face it touches.
const FLUID_FACE_INSET = 0.001;

// The encode half of the IEC 61966-2-1 sRGB transfer pair, matching
// `viewmodel_pass.rs` / `entity_fx_pass.rs`. Vanilla tier 0 (`env.tone.x < 1`)
// multiplies texel, vertex tint/shade, lightmap, and fog in sRGB (`GL_RGBA8`)
// before display output.
fn linear_to_srgb_rgb(rgb: vec3<f32>) -> vec3<f32> {
    let power_base = max(rgb, vec3<f32>(0.0));
    return select(
        1.055 * pow(power_base, vec3<f32>(1.0 / 2.4)) - 0.055,
        rgb * 12.92,
        rgb <= vec3<f32>(0.0031308),
    );
}

// `level.effects().constantAmbientLight()` for this frame — true only in
// the Nether (`NetherEffects`). `env.atmo.w` carries the bit.
fn constant_ambient_light() -> bool {
    return env.atmo.w >= 0.5;
}

// Vanilla `ClientLevel.getShade(Direction, shaded)`. The
// `constantAmbientLight` override covers DOWN and UP only; North, South,
// West and East keep their table entry in every dimension.
fn face_shade(direction: u32) -> f32 {
    let dir = min(direction, 5u);
    if constant_ambient_light() && dir < 2u {
        return 0.9;
    }
    return FACE_SHADE[dir];
}

// Vanilla `sample_lightmap` (`minecraft:light.glsl`): UV2 carries
// `(block_light * 16, sky_light * 16)` and the 16x16 table is sampled at
// the clamped texel centers. Vanilla calls this from the vertex stage of
// `rendertype_solid.vsh` / `rendertype_translucent.vsh` and interpolates
// the resulting colour, so the caller must be a `@vertex` entry point.
fn sample_lightmap(uv: vec2<f32>) -> vec3<f32> {
    return textureSampleLevel(
        lightmap_tex,
        lightmap_sampler,
        clamp(uv / 256.0, vec2<f32>(0.5 / 16.0), vec2<f32>(15.5 / 16.0)),
        0.0,
    ).rgb;
}

fn world_light_uv(block_light: f32, sky_light: f32) -> vec2<f32> {
    return vec2<f32>(block_light, sky_light) * 16.0;
}

fn face_normal(dir: u32) -> vec3<f32> {
    switch dir {
        case 0u: { return vec3<f32>(0.0, -1.0, 0.0); }
        case 1u: { return vec3<f32>(0.0, 1.0, 0.0); }
        case 2u: { return vec3<f32>(0.0, 0.0, -1.0); }
        case 3u: { return vec3<f32>(0.0, 0.0, 1.0); }
        case 4u: { return vec3<f32>(-1.0, 0.0, 0.0); }
        default: { return vec3<f32>(1.0, 0.0, 0.0); }
    }
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> vec3<f32> {
    let i = floor(h * 6.0);
    let f = h * 6.0 - i;
    let p = v * (1.0 - s);
    let q = v * (1.0 - f * s);
    let t = v * (1.0 - (1.0 - f) * s);
    let sector = i32(i) % 6;
    if sector == 0 { return vec3<f32>(v, t, p); }
    if sector == 1 { return vec3<f32>(q, v, p); }
    if sector == 2 { return vec3<f32>(p, v, t); }
    if sector == 3 { return vec3<f32>(p, q, v); }
    if sector == 4 { return vec3<f32>(t, p, v); }
    return vec3<f32>(v, p, q);
}

fn palette_color(state_id: u32) -> vec3<f32> {
    return hsv_to_rgb(fract(f32(state_id) * 0.618033988749895), 0.5, 0.85);
}

// Vanilla `FaceBakery` unit-cube UV projection: texture `v` runs downward
// (`0` at block top, `1` at block bottom), and each face orients `u` left-to-right
// when viewed from outside the block.
fn tiled_uv(p: vec3<f32>, direction: u32) -> vec2<f32> {
    switch direction {
        case 0u: { return vec2<f32>(p.x, -p.z); }
        case 1u: { return vec2<f32>(p.x, p.z); }
        case 2u: { return vec2<f32>(-p.x, -p.y); }
        case 3u: { return vec2<f32>(p.x, -p.y); }
        case 4u: { return vec2<f32>(p.z, -p.y); }
        default: { return vec2<f32>(-p.z, -p.y); }
    }
}

// ---------------------------------------------------------------------------
// Vanilla liquid UVs (`LiquidBlockRenderer.tesselate`). The flow angle rides
// in attributes bits 20..27 for `MEGU_LAYER_FLUID` quads (`packed.rs`
// `FLUID_FLOW_SHIFT`); lava reuses the same rule, only its sprites differ.
// ---------------------------------------------------------------------------

/// One 1/256 turn per byte, matching the CPU-side quantiser.
const FLUID_FLOW_SCALE = 6.2831855 / 256.0;

/// `(sin f, cos f)` for one packed flow byte, `f = atan2(flow.z, flow.x) -
/// PI/2`; `packed.rs` `fluid_flow_byte` quantises that to 1/256 turn per byte
/// and reserves `0` for a still cell.
fn fluid_flow_trig(byte: u32) -> vec2<f32> {
    let angle = f32(byte) * FLUID_FLOW_SCALE;
    return vec2<f32>(sin(angle), cos(angle));
}

/// `±Y` faces of a *flowing* cell: the flow-rotated sprite sample, per block.
/// Vanilla maps the middle half of the sprite onto one fluid cell with the
/// corners at `u = 0.5 -+ 0.25(sin f + cos f)`, `v = 0.5 -+ 0.25(sin f -
/// cos f)`; the linear form below is that mapping, evaluated per pixel so
/// greedy-merged sheets still tile one sprite per block.
fn fluid_top_uv(p: vec2<f32>, trig: vec2<f32>) -> vec2<f32> {
    let s = trig.x;
    let c = trig.y;
    let cell = fract(p);
    return vec2<f32>(
        0.5 - 0.25 * (s + c) + 0.5 * s * cell.x + 0.5 * c * cell.y,
        0.5 + 0.25 * (c - s) - 0.5 * c * cell.x + 0.5 * s * cell.y,
    );
}

/// Side faces: `u` spans half the sprite and `v` half a sprite per block, from
/// the cell floor (`0.5`) up to the fluid surface (`0.5 - 0.5 * height`).
///
/// `rectangle_y` orders the four quad corners by the direction's `(u, v)`
/// tangents while Vanilla emits the left edge first, so which corner sits on
/// the `u = 0.5` edge and which pair is the top edge both flip per direction:
/// North/East pair corner 0 with 1, South/West pair 0 with 3.
fn fluid_side_corner(corner: u32, direction: u32) -> vec2<f32> {
    // x = sprite `u`, y = `1` on the quad's top pair.
    if direction == 2u || direction == 5u {
        return vec2<f32>(
            select(0.0, 0.5, corner >= 2u),
            select(0.0, 1.0, corner == 1u || corner == 2u),
        );
    }
    return vec2<f32>(
        select(0.5, 0.0, corner == 1u || corner == 2u),
        select(0.0, 1.0, corner >= 2u),
    );
}

fn fluid_side_uv(p: vec3<f32>, direction: u32, corner: u32) -> vec2<f32> {
    let cu = fluid_side_corner(corner, direction);
    var v = 0.5;
    if cu.y > 0.5 {
        // The surface vertex sits at `cell_floor + height`, so its height is
        // the fractional part of its own Y — except at `height == 1`, where
        // the vertex lands exactly on the next integer and `fract` wraps. A
        // zero-height corner emits no side face, so an exact integer can only
        // mean a full cell.
        let f = fract(p.y);
        v = 0.5 * (1.0 - select(f, 1.0, f <= 0.0));
    }
    return vec2<f32>(cu.x, v);
}

/// Whether this fragment is a flowing fluid `+Y` face — the only case the
/// rotated `fluid_top_uv` mapping applies. `LiquidBlockRenderer` branches on
/// its flow vector being exactly zero: a still cell stretches the whole still
/// sprite over the block, a flowing one samples the rotated middle half — for
/// the `+Y` face only. The `-Y` face keeps the unrotated
/// `getU(0)/getV(0)/getV(1)/getU(1)` rectangle of `sprites[0]` however the
/// cell flows.
fn fluid_top_flowing(fluid: vec4<f32>, flow: f32) -> bool {
    return fluid.x > 0.0 && fluid.y == 1.0 && flow >= 0.5;
}

/// Final sprite UV for one terrain fragment: the vanilla fluid mapping for
/// fluid quads, the world-anchored `tiled_uv` otherwise.
fn fluid_sample_uv(uv: vec2<f32>, fluid: vec4<f32>, flow: f32) -> vec2<f32> {
    if !fluid_top_flowing(fluid, flow) {
        return uv;
    }
    return fluid_top_uv(uv, fluid.zw);
}

/// `dpdx`/`dpdy` of the rotated fluid UV, taken from the *unwrapped* cell
/// coordinate `p`. `fluid_top_uv` wraps `fract(p)` inside each block, so
/// differentiating its result jumps at every block boundary and pins the
/// atlas to the coarsest mip — a blurry seam on every flowing-fluid edge. The
/// mapping is affine, so the true screen-space derivative is the constant
/// flow rotation applied to `p`'s own smooth derivative; returns
/// `(d_uv/dx, d_uv/dy)` in the same cell space `atlas_sample_rect` expects.
fn fluid_top_grad(px: vec2<f32>, py: vec2<f32>, trig: vec2<f32>) -> vec4<f32> {
    let s = trig.x;
    let c = trig.y;
    return vec4<f32>(
        0.5 * (s * px.x + c * px.y),
        0.5 * (-c * px.x + s * px.y),
        0.5 * (s * py.x + c * py.y),
        0.5 * (-c * py.x + s * py.y),
    );
}

/// Vertex-stage UV. Fluid side faces are fully determined per vertex: the face
/// is one block wide, so the u tangent fraction is the packed corner's edge,
/// and the vertical span follows the column height above the cell floor. The
/// `±Y` faces keep the raw cell coordinate for the fragment's per-pixel
/// rotation, which is what lets merged sheets tile.
fn fluid_uv_stage(p: vec3<f32>, direction: u32, corner: u32, fluid: bool) -> vec2<f32> {
    if !fluid || direction < 2u {
        return tiled_uv(p, direction);
    }
    return fluid_side_uv(p, direction, corner);
}

// Face slots are Down, Up, North, South, West, East. Bit 31 suppresses tint
// and bit 30 marks vanilla `RenderType.cutoutMipped()` (leaves); the remaining
// bits index the atlas rect table.
fn atlas_face_material(state_id: u32, direction: u32) -> u32 {
    if state_id >= arrayLength(&atlas_states.sprites) / 6u || direction >= 6u {
        // Every index bit set: `atlas_frame_for` lands past the table, and both
        // material bits stay clear — the same tinted, sprite-less fallback the
        // pre-bit-30 sentinel produced.
        return 0x3fffffffu;
    }
    return atlas_states.sprites[state_id * 6u + direction];
}

/// `LiquidBlockRenderer.tesselate` picks the sprite per **quad**, not per
/// state: a flowing cell's `+Y` face samples `sprites[1]` — the flow sprite —
/// through the rotated UVs, while a still cell and every `-Y` face sample
/// `sprites[0]` (the `+Y` still branch at offsets 780-834 against the rotated
/// branch at 837-1018; the `-Y` block reads only `sprites[0]`'s
/// `getU(0)/getV(0)/getV(1)/getU(1)`).
///
/// The per-state table keeps Vanilla's layout — still on `±Y`, flow on all
/// four sides (`fluid_face_sprites`, pinned by
/// `fluid_states_resolve_still_up_and_flow_sides`) — so a flowing top borrows
/// the side sprite instead of needing a second sprite lane in the vertex.
fn fluid_face_material(state_id: u32, direction: u32, fluid: bool, flow_byte: u32) -> u32 {
    if fluid && direction == 1u && flow_byte != 0u {
        return atlas_face_material(state_id, 2u);
    }
    return atlas_face_material(state_id, direction);
}

fn atlas_frame_for(material: u32) -> SpriteFrame {
    let sprite_id = material & 0x3fffffffu;
    if sprite_id >= arrayLength(&atlas_rects.rects) {
        return SpriteFrame(vec4<f32>(0.0), vec4<f32>(0.0));
    }
    var frame = atlas_rects.rects[sprite_id];
    // The material's cutout-mipped bit rides to the fragment in the frame's
    // free `anim.z` lane — `.mcmeta` playback only uses `.x`/`.y`.
    frame.anim.z = select(0.0, 1.0, (material & 0x40000000u) != 0u);
    return frame;
}

fn terrain_albedo(state_id: u32, tint: u32, rect: vec4<f32>) -> vec3<f32> {
    if tint != 0u {
        return packed_srgb_rgb8_to_linear(tint);
    }
    if rect.z > 0.0 && rect.w > 0.0 {
        return vec3<f32>(1.0);
    }
    return palette_color(state_id) * mix(vec3<f32>(1.0), section.biome_tint, section.biome_tint_strength);
}

// `anim` is (next slot's v0, interpolate blend): the second fetch only
// runs for `.mcmeta` sprites mid-transition, so static terrain stays a
// single texture fetch. `duv_dx`/`duv_dy` are the screen-space derivatives
// of `uv` in cell space; callers whose UV mapping wraps per block (the
// rotated fluid top) pass the smooth unwrapped derivative instead of
// `dpdx(uv)`, which would explode on every block boundary.
fn atlas_sample_rect_grad(
    rect: vec4<f32>,
    anim: vec4<f32>,
    uv: vec2<f32>,
    duv_dx: vec2<f32>,
    duv_dy: vec2<f32>,
) -> vec4<f32> {
    if rect.z <= 0.0 || rect.w <= 0.0 {
        return vec4<f32>(1.0);
    }
    let texel_dx = duv_dx * rect.zw;
    let texel_dy = duv_dy * rect.zw;
    let cur = textureSampleGrad(
        atlas_tex, atlas_sampler,
        rect.xy + fract(uv) * rect.zw,
        texel_dx, texel_dy,
    );
    if anim.y <= 0.0 {
        return cur;
    }
    let next = textureSampleGrad(
        atlas_tex, atlas_sampler,
        vec2<f32>(rect.x + fract(uv.x) * rect.z,
                  anim.x + fract(uv.y) * rect.w),
        texel_dx, texel_dy,
    );
    return mix(cur, next, anim.y);
}

fn atlas_sample_rect(rect: vec4<f32>, anim: vec4<f32>, uv: vec2<f32>) -> vec4<f32> {
    return atlas_sample_rect_grad(rect, anim, uv, dpdx(uv), dpdy(uv));
}

/// Terrain atlas fetch: `atlas_sample_rect` plus the flowing-fluid `+Y`
/// derivative fix. `p` is the continuous world-anchored cell coordinate —
/// never the `fract`-wrapped `fluid_top_uv` output — so `fluid_top_grad`
/// stays smooth across block boundaries.
fn terrain_atlas_sample(
    rect: vec4<f32>,
    anim: vec4<f32>,
    p: vec2<f32>,
    fluid: vec4<f32>,
    flow: f32,
) -> vec4<f32> {
    let px = dpdx(p);
    let py = dpdy(p);
    if fluid_top_flowing(fluid, flow) {
        let grad = fluid_top_grad(px, py, fluid.zw);
        return atlas_sample_rect_grad(rect, anim, fluid_top_uv(p, fluid.zw), grad.xy, grad.zw);
    }
    return atlas_sample_rect_grad(rect, anim, p, px, py);
}

// Vanilla `fog.glsl`: the `fog_distance` metric selected by
// `FogRenderer.setupFog`'s `FogShape`, then `linear_fog`'s `smoothstep` over
// `frame.fog_start..frame.fog_end`. `env.atmo.z` carries the frame's shape bit
// (`1.0` = `FOG_CYLINDER`'s `max(length(xz), |y|)`, `0.0` =
// `FOG_SPHERE`'s `length(pos)`), so lava, powder snow, the Nether's thick fog,
// blindness and darkness measure the sphere vanilla gives them. There is no
// second, exponential term: vanilla's metric is this `smoothstep` alone.
fn fog_factor_at(world_rel: vec3<f32>) -> f32 {
    // `world_rel` is already camera-relative (`world - camera_pos`), so the
    // distance metric runs on small exact coordinates at any world origin.
    let offset = world_rel;
    var dist = length(offset);
    if (env.atmo.z >= 0.5) {
        dist = max(length(offset.xz), abs(offset.y));
    }
    return clamp(smoothstep(frame.fog_start, frame.fog_end, dist), 0.0, 1.0);
}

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

// Draw-scoped light mask: the prefix over `count` admitted lights ANDed
// by the shared union mask in light_count.yz (zero = no shared culling)
// and this draw record's region mask packed into params2.xy (zero =
// check-all for this draw). The walk below visits only bits that could
// reach the drawn AABB.
fn draw_light_mask(count: u32) -> vec2<u32> {
    var mask = light_mask_prefix(count);
    let region = dyn_lights.light_count.yz;
    if (region.x != 0u || region.y != 0u) {
        mask = mask & region;
    }
    let per_draw = vec2<u32>(
        bitcast<u32>(draw.params2.x),
        bitcast<u32>(draw.params2.y),
    );
    if (per_draw.x != 0u || per_draw.y != 0u) {
        mask = mask & per_draw;
    }
    return mask;
}

// Apply one luminance-independent shoulder to preserve highlight chromaticity.
fn filmic(color: vec3<f32>) -> vec3<f32> {
    let peak = max(max(color.r, color.g), color.b);
    let mapped = min((peak * (2.51 * peak + 0.03)) /
        max(peak * (2.43 * peak + 0.59) + 0.14, 0.00001), 1.0);
    return color * (mapped / max(peak, 0.00001));
}

// Display grade for this module, on the sky tier's own lane (`env.tone.x` is
// `render_params.x`, the value `MEGU_SKY_ATMOSPHERE_WGSL` and
// `MEGU_TERRAIN_LIT_WGSL` grade against). Tier 0 is `Shadows: Off` — vanilla
// parity — and the fragment must emit exactly what it computed, because
// 1.21.1 has no tone map at all. When `env.tone.z >= 0.5`, the HDR post-FX
// chain owns AgX tonemapping for this frame so `filmic()` is bypassed to
// avoid double-tonemapping. Every `f16` fragment twin is spliced after
// this prefix and calls the same helper, so the two paths cannot drift.
fn grade(color: vec3<f32>) -> vec3<f32> {
    if (env.tone.x < 1.0) {
        return color;
    }
    if (env.tone.z >= 0.5) {
        return color;
    }
    return filmic(color);
}

@vertex
fn terrain_vs(in: TerrainVertex) -> TerrainFragment {
    let lx = f32(in.packed_pos & 0x1fu);
    let lz = f32((in.packed_pos >> 5u) & 0x1fu);
    let ly = f32(in.packed_pos >> 10u) / 1024.0;
    let attr = in.attributes;
    let direction = attr & 0x7u;
    let ao = (attr >> 3u) & 0x3u;
    let block_light = f32((attr >> 5u) & 0xfu);
    let sky_light = f32((attr >> 9u) & 0xfu);
    let layer = (attr >> 13u) & 0x3u;
    let fluid_kind = (attr >> 15u) & 0x3u;
    let corner = (attr >> 30u) & 0x3u;
    let fluid = layer == 3u;
    // Vanilla `LiquidBlockRenderer` insets every fluid face 0.001 along its
    // own normal — the `+Y` quad's corners drop to `height - 0.001`, a `-Y`
    // quad sits at `y + 0.001`, a side face at `p + 0.001` / `p + 1 - 0.001` —
    // so a fluid face never z-fights the block face it touches. The packed
    // cell coordinate has no lane for a 0.001 offset, so the vertex stage
    // applies it to the whole coplanar quad.
    // Camera-relative decode: `origin_i - camera_anchor` is an exact i32
    // difference (both integer block coordinates), `camera_frac` carries
    // the eye's sub-block offset, and `view_proj_rel` maps the result to
    // clip space — no absolute f32 position ever enters the transform.
    let world_rel = vec3<f32>(section.origin_i - frame.camera_anchor)
        + vec3<f32>(lx, ly, lz) - frame.camera_frac
        - face_normal(direction) * select(0.0, FLUID_FACE_INSET, fluid);

    let flow_byte = (attr >> 20u) & 0xffu;
    let material = fluid_face_material(in.state_id, direction, fluid, flow_byte);
    let sprite = atlas_frame_for(material);
    let tint = select(in.tint, 0u, (material & 0x80000000u) != 0u);
    let albedo = terrain_albedo(in.state_id, tint, sprite.rect);

    // The light map owns every light-level response: this corner samples
    // its own clamped `UV2` texel and the rasterizer interpolates the
    // resulting colour, which is Vanilla's vertex-stage shape.
    let shade = face_shade(direction) * AO_SHADE[min(ao, 3u)];

    var light_uv = world_light_uv(block_light, sky_light);
    if fluid && fluid_kind == 2u {
        // Vanilla `LevelRenderer.getLightColor` short-circuits emissive
        // renders (lava) to the full-bright light map texel.
        light_uv = world_light_uv(15.0, 15.0);
    }

    var out: TerrainFragment;
    out.clip = frame.view_proj_rel * vec4<f32>(world_rel, 1.0);
    out.world = world_rel;
    out.normal = face_normal(direction);
    // Vanilla `rendertype_solid` multiplies tint and directional/AO shade in
    // sRGB (`GL_RGBA8`) and interpolates that vertex color across the quad;
    // enhanced tiers (`env.tone.x >= 1.0`) shade in linear light.
    if (env.tone.x < 1.0) {
        out.albedo = linear_to_srgb_rgb(albedo) * shade;
    } else {
        out.albedo = albedo * srgb_to_linear_rgb(vec3<f32>(shade));
    }
    out.light = sample_lightmap(light_uv);
    out.uv = fluid_uv_stage(vec3<f32>(lx, ly, lz), direction, corner, fluid);
    out.atlas_rect = sprite.rect;
    out.atlas_anim = sprite.anim;
    out.fluid = vec4<f32>(
        select(0.0, f32(fluid_kind), fluid),
        f32(direction),
        fluid_flow_trig(flow_byte),
    );
    out.fluid_flow = f32(flow_byte);
    out.sky_light = sky_light;
    out.fog = fog_factor_at(world_rel);
    return out;
}

struct TranslucentVertex {
    @location(0) packed_pos: u32,
    @location(1) state_id: u32,
    @location(2) attributes: u32,
    @location(3) tint: u32,
};

struct TranslucentFragment {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) albedo: vec3<f32>,
    @location(3) alpha: f32,
    @location(4) uv: vec2<f32>,
    @location(5) @interpolate(flat) atlas_rect: vec4<f32>,
    @location(6) fog: f32,
    @location(7) @interpolate(flat) atlas_anim: vec4<f32>,
    @location(8) light: vec3<f32>,
    // Same `(fluid_kind, direction, sin(flow), cos(flow))` and flow-byte lanes
    // as the opaque fragment; `x > 0` selects the vanilla liquid UV rule.
    @location(9) @interpolate(flat) fluid: vec4<f32>,
    @location(10) @interpolate(flat) fluid_flow: f32,
    // Same per-vertex `(block, sky)` nibble lane as `TerrainFragment`.
    @location(11) sky_light: f32,
};

@vertex
fn terrain_translucent_vs(in: TranslucentVertex) -> TranslucentFragment {
    let lx = f32(in.packed_pos & 0x1fu);
    let lz = f32((in.packed_pos >> 5u) & 0x1fu);
    let ly = f32(in.packed_pos >> 10u) / 1024.0;
    let attr = in.attributes;
    let direction = attr & 0x7u;
    let ao = (attr >> 3u) & 0x3u;
    let block_light = f32((attr >> 5u) & 0xfu);
    let sky_light = f32((attr >> 9u) & 0xfu);
    let layer = (attr >> 13u) & 0x3u;
    let fluid_kind = (attr >> 15u) & 0x3u;
    let corner = (attr >> 30u) & 0x3u;
    let fluid = layer == 3u;
    let lava = fluid && fluid_kind == 2u;
    // Same `LiquidBlockRenderer` face inset as the opaque stage: every fluid
    // face is pulled 0.001 back along its own normal so it never z-fights the
    // block face it touches.
    // Same camera-relative decode as `terrain_vs` — see the comment there.
    let world_rel = vec3<f32>(section.origin_i - frame.camera_anchor)
        + vec3<f32>(lx, ly, lz) - frame.camera_frac
        - face_normal(direction) * select(0.0, FLUID_FACE_INSET, fluid);

    let flow_byte = (attr >> 20u) & 0xffu;
    let material = fluid_face_material(in.state_id, direction, fluid, flow_byte);
    let sprite = atlas_frame_for(material);
    let tint = select(in.tint, 0u, (material & 0x80000000u) != 0u);
    let albedo = terrain_albedo(in.state_id, tint, sprite.rect);

    // Vanilla `rendertype_translucent`: the out alpha is the sprite's own texel
    // alpha (`water_still`/`water_flow` are 180/255, `glass.png` frame pixels
    // are 0xFF and pane interiors 0x00). Only untextured synthetic demo quads
    // (where no atlas rect is bound) keep the 0.55 fallback alpha.
    var alpha = 0.55;
    if fluid || (sprite.rect.z > 0.0 && sprite.rect.w > 0.0) {
        alpha = 1.0;
    }
    var light_uv = world_light_uv(block_light, sky_light);
    if lava {
        light_uv = world_light_uv(15.0, 15.0);
    }

    let shade = face_shade(direction) * AO_SHADE[min(ao, 3u)];

    var out: TranslucentFragment;
    out.clip = frame.view_proj_rel * vec4<f32>(world_rel, 1.0);
    out.world = world_rel;
    out.normal = face_normal(direction);
    if (env.tone.x < 1.0) {
        out.albedo = linear_to_srgb_rgb(albedo) * shade;
    } else {
        out.albedo = albedo * srgb_to_linear_rgb(vec3<f32>(shade));
    }
    out.alpha = alpha;
    out.uv = fluid_uv_stage(vec3<f32>(lx, ly, lz), direction, corner, fluid);
    out.atlas_rect = sprite.rect;
    out.atlas_anim = sprite.anim;
    out.fog = fog_factor_at(world_rel);
    out.light = sample_lightmap(light_uv);
    out.fluid = vec4<f32>(
        select(0.0, f32(fluid_kind), fluid),
        f32(direction),
        fluid_flow_trig(flow_byte),
    );
    out.fluid_flow = f32(flow_byte);
    out.sky_light = sky_light;
    return out;
}

alias DynLightVec = vec3<f32>;
alias DynLightScalar = f32;

// 64-light accumulate shared by both f32 and `SHADER_F16` builds:
// `terrain_wgsl_f16` swaps only the two aliases above to `vec3<f16>`/`f16`
// while keeping world-coordinate subtraction in `f32` clamped into finite
// `f16` range (±32000; real light radii are orders of magnitude smaller).
// Every fragment stage stays one source of truth, so f16 can never drift on
// fluid sampling, mip gradients, or the cutout_mipped threshold.
fn accumulate_dyn_lights(world_rel: vec3<f32>, n: vec3<f32>, surface: vec3<f32>) -> vec3<f32> {
    var light_mask = draw_light_mask(min(dyn_lights.light_count.x, 64u));
    var acc = DynLightVec(0.0);
    let n_l = DynLightVec(n);
    let surface_l = DynLightVec(surface);
    loop {
        let i = light_mask_take(&light_mask);
        if (i >= 64u) {
            break;
        }
        let pl = dyn_lights.lights[i];
        // `world_rel` is camera-relative while light positions stay
        // absolute — rebase the eye once per light instead of once per
        // fragment so the subtraction happens in small coordinates.
        let delta = DynLightVec(clamp(
            pl.position_radius.xyz - frame.camera_pos - world_rel,
            vec3<f32>(-32000.0),
            vec3<f32>(32000.0),
        ));
        let radius = DynLightScalar(max(pl.position_radius.w, 0.01));
        let dist_sq = dot(delta, delta);
        // Outside the bounding sphere the falloff is exactly zero —
        // skip before paying the sqrt.
        if (dist_sq >= radius * radius) {
            continue;
        }
        let dist = sqrt(max(dist_sq, DynLightScalar(0.0001)));
        let t = max(DynLightScalar(1.0) - dist * (DynLightScalar(1.0) / radius), DynLightScalar(0.0));
        let falloff = t * t;
        let diffuse = max(dot(n_l, delta / dist), DynLightScalar(0.0));
        acc += surface_l * DynLightVec(pl.color_intensity.xyz)
            * DynLightScalar(pl.color_intensity.w) * diffuse * falloff;
    }
    return vec3<f32>(acc);
}

// Enhanced natural optics helpers — the WGSL body of
// `builtin_shadow_wgsl::MEGU_ENHANCED_OPTICS_WGSL`, kept byte-identical so
// the parity test can pin one source. Every call site below gates on
// `env.tone.x >= 1.0`, so tier 0 (vanilla parity) never executes them.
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

@fragment
fn terrain_fs(in: TerrainFragment) -> @location(0) vec4<f32> {
    let n = normalize(in.normal);
    let texel = terrain_atlas_sample(in.atlas_rect, in.atlas_anim, in.uv, in.fluid, in.fluid_flow);
    // Vanilla picks the alpha test from the block's render type, not the
    // sprite: `rendertype_cutout` discards `< 0.1` and
    // `rendertype_cutout_mipped` — `ItemBlockRenderTypes` resolves that one
    // from `LeavesBlock` alone — discards `< 0.5`. A mip-diluted leaf texel
    // between the two must erase, and a plant/crop texel must not.
    if texel.a < select(0.1, 0.5, in.atlas_anim.z > 0.5) {
        discard;
    }
    var color = in.albedo;
    let lightmap = in.light;
    if (env.tone.x < 1.0) {
        // Vanilla `rendertype_solid` / `rendertype_cutout_mipped` (`GL_RGBA8`):
        // multiply texel, vertex color (tint * shade), and lightmap in sRGB
        // and mix fog in sRGB before the `_SRGB` render-target encode.
        let tex_srgb = linear_to_srgb_rgb(texel.rgb);
        let lm_srgb = linear_to_srgb_rgb(lightmap);
        let color_srgb = clamp(in.albedo * tex_srgb * lm_srgb, vec3<f32>(0.0), vec3<f32>(1.0));
        let surface_lin = srgb_to_linear_rgb(color_srgb);
        var lit_lin = surface_lin + accumulate_dyn_lights(in.world, n, surface_lin);
        lit_lin = mix(lit_lin, lit_lin * env.depth_tint.rgb, env.depth_tint.w);
        let fog_srgb = linear_to_srgb_rgb(frame.fog_color);
        let out_srgb = mix(linear_to_srgb_rgb(lit_lin), fog_srgb, in.fog);
        let fade = clamp(draw.params.x, 0.0, 1.0);
        return vec4<f32>(srgb_to_linear_rgb(mix(fog_srgb, out_srgb, fade)), 1.0);
    }
    let surface = in.albedo * texel.rgb * lightmap;
    color *= texel.rgb * lightmap;
    color += accumulate_dyn_lights(in.world, n, surface);
    // Enhanced natural optics — the same sky-tier gate `grade` reads, so
    // tier 0 (`env.tone.x < 1.0`) emits exactly the vanilla receive above.
    if (env.tone.x >= 1.0) {
        // `in.world` is camera-relative, so the fragment-to-camera vector
        // is just `-in.world`; the safe-length form keeps a fragment on
        // the eye from producing NaN.
        let to_cam = -in.world;
        let view_dir = to_cam / max(length(to_cam), 0.001);
        let sun_dir = normalize(env.sun.xyz);
        let sun_color = vec3<f32>(env.sun.w);
        // `atlas_anim.z` is the cutout-mipped bit — leaves are the only
        // vanilla render type that sets it, so foliage SSS rides the
        // resolved leaf albedo (texture × biome/season tint) with no
        // per-species table: oak, cherry, Quark blossom and BoP leaves
        // all glow in their own true colour.
        if (in.atlas_anim.z > 0.5) {
            color += foliage_backlit_sss(
                in.albedo * texel.rgb,
                sun_dir,
                view_dir,
                in.sky_light,
                1.0,
                sun_color,
                0.85,
            );
        }
        // Hemisphere sky-bounce GI: a subtle lift for sky-lit surfaces,
        // exactly zero when the vertex light nibble says sealed cave.
        color += surface
            * vec3<f32>(0.45, 0.60, 0.85)
            * hemisphere_sky_bounce(in.normal, in.sky_light, env.sun.y);
        // Wet-rock specular: `env.tone.y` is the precipitation wetness
        // lane (0..=1, currently producer-driven); gate by upward normal and
        // open sky light (matching `MEGU_TERRAIN_LIT_WGSL`) so cave walls,
        // ceilings and indoor floors stay dry.
        if (in.fluid.x == 0.0 && env.tone.y > 0.0) {
            let rain_exposure = smoothstep(0.7, 1.0, n.y)
                * smoothstep(12.75, 15.0, in.sky_light);
            if (rain_exposure > 0.0) {
                // Safe-length half vector: `sun_dir + view_dir` can degenerate
                // when the eye looks straight down the sun axis.
                let half_vec = sun_dir + view_dir;
                let wet = wet_surface_specular(
                    env.tone.y * rain_exposure,
                    clamp(dot(n, view_dir), 0.0, 1.0),
                    clamp(dot(n, half_vec / max(length(half_vec), 0.001)), 0.0, 1.0),
                );
                color += sun_color * wet.y * 0.35;
            }
        }
    }
    color = mix(color, color * env.depth_tint.rgb, env.depth_tint.w);
    color = mix(color, frame.fog_color, in.fog);
    let fade = clamp(draw.params.x, 0.0, 1.0);
    color = mix(frame.fog_color, color, fade);
    return vec4<f32>(grade(color), 1.0);
}

// Vanilla LightTexture `l / (4 - 3l)` curve matching `MEGU_TERRAIN_LIT_WGSL`:
// keeps sealed cave water (`sky_light == 0`) strictly free of daytime caustics.
fn sky_light_curve(sky_light: f32) -> f32 {
    let l = clamp(sky_light / 15.0, 0.0, 1.0);
    return l / (4.0 - 3.0 * l);
}

@fragment
fn terrain_translucent_fs(in: TranslucentFragment) -> @location(0) vec4<f32> {
    var n = normalize(in.normal);
    let texel = terrain_atlas_sample(in.atlas_rect, in.atlas_anim, in.uv, in.fluid, in.fluid_flow);
    if (env.tone.x < 1.0) {
        let tex_srgb = linear_to_srgb_rgb(texel.rgb);
        let lm_srgb = linear_to_srgb_rgb(in.light);
        let color_srgb = clamp(in.albedo * tex_srgb * lm_srgb, vec3<f32>(0.0), vec3<f32>(1.0));
        let surface_lin = srgb_to_linear_rgb(color_srgb);
        var lit_lin = surface_lin + accumulate_dyn_lights(in.world, n, surface_lin);
        lit_lin = mix(lit_lin, lit_lin * env.depth_tint.rgb, env.depth_tint.w);
        let fog_srgb = linear_to_srgb_rgb(frame.fog_color);
        let fog_smooth = in.fog * in.fog * (3.0 - 2.0 * in.fog);
        let out_srgb = mix(linear_to_srgb_rgb(lit_lin), fog_srgb, fog_smooth);
        let fade = clamp(draw.params.x, 0.0, 1.0);
        return vec4<f32>(
            srgb_to_linear_rgb(mix(fog_srgb, out_srgb, fade)),
            in.alpha * texel.a * (1.0 - 0.35 * fog_smooth) * fade,
        );
    }
    let surface = in.albedo * texel.rgb * in.light;
    var color = surface;
    // Enhanced water optics — the same sky-tier gate as the opaque lane;
    // only the water skin (`fluid_kind == 1` on the `+Y` face) ripples
    // and caustics, lava and glass keep their authored look.
    if (env.tone.x >= 1.0 && in.fluid.x == 1.0 && in.fluid.y == 1.0) {
        // `in.world` is camera-relative; re-adding the eye anchors the
        // wave/caustic pattern to the world so it cannot swim with the
        // camera. The pattern only feeds smooth trig, so the far-field
        // f32 phase noise stays sub-texel.
        let wave_xz = in.world.xz + frame.camera_pos.xz;
        let wave = water_wave_normal(wave_xz, frame._pad.x, 0.4);
        n = normalize(n + (wave - vec3<f32>(0.0, 1.0, 0.0)) * 0.7);
        // Gate daytime caustics by sky exposure and positive sun elevation so
        // underground cave water and night water never glow with sun caustics.
        let caustic_gate = sky_light_curve(in.sky_light) * max(env.sun.y, 0.0);
        if (caustic_gate > 0.0) {
            color += vec3<f32>(env.sun.w)
                * water_caustics_intensity(wave_xz, frame._pad.x, 1.5, 1.0)
                * caustic_gate
                * 0.6;
        }
    }
    color += accumulate_dyn_lights(in.world, n, surface);
    color = mix(color, color * env.depth_tint.rgb, env.depth_tint.w);
    let fog_smooth = in.fog * in.fog * (3.0 - 2.0 * in.fog);
    color = mix(color, frame.fog_color, fog_smooth);
    let fade = clamp(draw.params.x, 0.0, 1.0);
    color = mix(frame.fog_color, color, fade);
    return vec4<f32>(grade(color), in.alpha * texel.a * (1.0 - 0.35 * fog_smooth) * fade);
}
"
);

/// Lit `TerrainVertex` geometry (sub-worlds, clouds, planets) plus the
/// shared-template instanced mechanical-part path. `lit_vs` applies the
/// per-draw `model`/`mvp`; `inst_vs` rotates/scales each instance by its
/// [`InstancedPartRecord`] stream then applies the batch's `model`/`mvp`;
/// `lit_fs` is the shared shaded fragment (hemisphere ambient + sun +
/// VFX1 point lights + depth tint + exp fog + fade/alpha).
///
/// Bind groups: `0` = `frame`, `1` = [`CompositeDrawUniforms`] via dynamic
/// offset, `2` = [`CompositeEnvUniforms`] + [`VfxLightsGpu`].
pub const COMPOSITE_LIT_WGSL: &str = "\
// Composed-pass lit geometry + instanced mechanical parts.
struct FrameUniforms {
    view_proj: mat4x4<f32>,
    camera_pos: vec3<f32>,
    fog_start: f32,
    fog_color: vec3<f32>,
    fog_end: f32,
    _pad: vec2<f32>,
};

struct DrawUniforms {
    mvp: mat4x4<f32>,
    model: mat4x4<f32>,
    params: vec4<f32>,
    params2: vec4<f32>,
    // Two-side portal half-space clip, filling the stride padding the
    // record already reserved: `xyz` is the unit keep normal, `w` is
    // `-dot(xyz, point)`. `(0, 0, 0, 0)` disables the clip, which is what
    // every non-straddling draw keeps.
    clip_keep: vec4<f32>,
};

struct EnvUniforms {
    sun: vec4<f32>,
    ambient: vec4<f32>,
    atmo: vec4<f32>,
    depth_tint: vec4<f32>,
    // Sky Quality tier, the same value the sky UBO carries in
    // `render_params.x`: `0` is vanilla parity (no grade at all).
    tone: vec4<f32>,
};

struct PointLight {
    position_radius: vec4<f32>,
    color_intensity: vec4<f32>,
};

struct DynamicLights {
    light_count: vec4<u32>,
    lights: array<PointLight, 64>,
};

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(0) var<uniform> draw: DrawUniforms;
@group(2) @binding(0) var<uniform> env: EnvUniforms;
@group(2) @binding(1) var<uniform> dyn_lights: DynamicLights;
// Same `SpriteFrame` layout the packed-terrain module declares: `rect` is
// the active `.mcmeta` frame window, `anim` the next slot's v0 + blend.
struct SpriteFrame {
    rect: vec4<f32>,
    anim: vec4<f32>,
};
struct AtlasRects { rects: array<SpriteFrame> };
@group(2) @binding(2) var atlas_tex: texture_2d<f32>;
@group(2) @binding(3) var atlas_sampler: sampler;
@group(2) @binding(4) var<storage, read> atlas_rects: AtlasRects;
// The 16x16 Vanilla light map the terrain lanes sample instead of a baked
// per-vertex light scalar.
@group(2) @binding(6) var lightmap_tex: texture_2d<f32>;
@group(2) @binding(7) var lightmap_sampler: sampler;

struct LitVertex {
    @location(0) position: vec3<f32>,
    @location(1) packed_normal: u32,
    @location(2) packed_albedo: u32,
    @location(7) uv: vec2<f32>,
    @location(8) atlas_index: u32,
};

struct PartInstance {
    @location(3) pos_scale: vec4<f32>,
    @location(4) rot: vec4<f32>,
    @location(5) light_tint: vec2<u32>,
    @location(6) kind_sub: vec2<u32>,
};

struct LitFragment {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) albedo: vec3<f32>,
    @location(3) light_add: f32,
    @location(4) uv: vec2<f32>,
    @location(5) @interpolate(flat) atlas_index: u32,
    @location(6) alpha: f32,
    @location(7) @interpolate(flat) mat_flags: u32,
    @location(8) light: vec3<f32>,
    // Vertex-stage `(block, sky)` nibble for world-light draws; `15` for
    // env-model draws. Sky-gated optical terms read it for cave sealing.
    @location(9) sky_light: f32,
    // Chunk fade-in of the geometry this fragment belongs to. Vanilla mixes
    // the shaded colour toward the fog colour *and* scales coverage by it, so
    // it is not an alpha-lane value and every lane carries it as its own
    // varying. `flat` because it is constant per draw (or per baked section)
    // and must reach the fragment stage bit-exactly.
    @location(10) @interpolate(flat) fade: f32,
    // Global per-draw/per-section alpha multiplier. `lit_emit` writes the
    // neutral `1.0`; the packed baked-quad stage refills it from the
    // section's GPU metadata, so a whole arena-wide batch can share one draw
    // uniform and still honour each section's own alpha.
    @location(11) @interpolate(flat) alpha_scale: f32,
};

// `draw.params.z` selects the vertex-light mode: `1` = this draw's
// vertices carry raw `(block, sky)` nibbles in the `packed_albedo` flags
// byte and shade through the light map (shaped terrain), `0` = the byte
// stays material flags and the environment/sun model shades as before.
// `2` is the auxiliary entity lane and `3` the translucent BER lane below.
// Each predicate states its own upper bound, so `3` never also reads as `1`.
fn vertex_light_mode() -> bool {
    return draw.params.z >= 0.5 && draw.params.z < 2.5;
}

// `params.z = 2` is vanilla's entity auxiliary lane (`renderFlame` and the
// other per-entity billboards): the vertices carry the same raw `(block,
// sky)` nibbles *and* keep the cutout atlas sample, which vanilla gets by
// hard-coding `setLight(240)` on a quad that is otherwise an ordinary
// block-atlas sprite. Neither the plain material lane (no light map) nor
// the shaped-terrain lane (which spends the whole byte on light, so no
// room for the texture bit) can express both at once.
fn auxiliary_light_mode() -> bool {
    return draw.params.z >= 1.5 && draw.params.z < 2.5;
}

// `params.z = 3` is the translucent BER lane — vanilla's `beaconBeam`,
// `endPortal` and `endGateway` render types. The `packed_albedo` flags byte
// is then vanilla's `FastColor.ARGB32` **alpha** byte instead of material
// flags (`lit_vs`), the surface is unlit because `rendertype_beacon_beam`
// samples neither the light map nor the dynamic lights, and the draw runs on
// the `lit_alpha` pipeline (no depth write, `translucent_transparency`
// blend) — `RenderType.beaconBeam`'s `COLOR_WRITE` shard set.
fn translucent_ber_mode() -> bool {
    return draw.params.z >= 2.5;
}

// Bit 0 of the packed_albedo flags byte — MAT_FLAG_CLOUD on the CPU
// side. Cloud-tagged fragments take the analytic hybrid optics branch
// in `lit_fs`; every other material keeps the plain lit path.
const MAT_FLAG_CLOUD_BIT: u32 = 1u;
// Bit 1 tags a quad whose UVs are already in atlas space, so `lit_fs`
// samples the sheet directly and applies vanilla's 0.1 cutout test.
const MAT_FLAG_ENTITY_TEXTURE_BIT: u32 = 2u;
// Bit 2 tags foliage so `lit_fs` can apply the backlit subsurface-
// scattering term; producers set it from the resolved material, never
// from a block-name table.
const MAT_FLAG_FOLIAGE_BIT: u32 = 4u;

// Vanilla `sample_lightmap` (`minecraft:light.glsl`): UV2 is
// `(block_light * 16, sky_light * 16)` and the table is sampled at the
// clamped texel centers. Vanilla resolves it once per vertex and
// interpolates the colour, so this must only be called from a `@vertex`
// stage (`lit_emit`).
fn sample_lightmap(uv: vec2<f32>) -> vec3<f32> {
    return textureSampleLevel(
        lightmap_tex,
        lightmap_sampler,
        clamp(uv / 256.0, vec2<f32>(0.5 / 16.0), vec2<f32>(15.5 / 16.0)),
        0.0,
    ).rgb;
}

// `(block << 4 | sky)` flags byte -> the `(block * 16, sky * 16)` UV2 pair.
fn packed_world_light_uv(packed_light: u32) -> vec2<f32> {
    return vec2<f32>(
        f32((packed_light >> 4u) & 0xfu),
        f32(packed_light & 0xfu),
    ) * 16.0;
}

// GPU-instanced particle billboards: a static unit quad (slot 0) plus
// per-instance center/axis records (slot 1). The VS expands corners with
// the quad's billboard axes — the camera right/up vectors the producer
// scaled by half extent — so no world positions are built on the CPU.
struct BillboardQuadVertex {
    @location(0) corner: vec2<f32>,
};

struct BillboardInstance {
    @location(1) center: vec3<f32>,
    @location(2) axis_u: vec3<f32>,
    @location(3) axis_v: vec3<f32>,
    @location(4) uv_origin: vec2<f32>,
    @location(5) uv_du: vec2<f32>,
    @location(6) uv_dv: vec2<f32>,
    @location(7) color: vec4<f32>,
};

fn atlas_sample(sprite_id: u32, uv: vec2<f32>) -> vec3<f32> {
    if sprite_id >= arrayLength(&atlas_rects.rects) {
        return vec3<f32>(1.0);
    }
    let frame = atlas_rects.rects[sprite_id];
    let rect = frame.rect;
    let duv_dx = dpdx(uv) * rect.zw;
    let duv_dy = dpdy(uv) * rect.zw;
    let cur = textureSampleGrad(
        atlas_tex, atlas_sampler,
        rect.xy + fract(uv) * rect.zw,
        duv_dx, duv_dy,
    ).rgb;
    if frame.anim.y <= 0.0 {
        return cur;
    }
    let next = textureSampleGrad(
        atlas_tex, atlas_sampler,
        vec2<f32>(rect.x + fract(uv.x) * rect.z,
                  frame.anim.x + fract(uv.y) * rect.w),
        duv_dx, duv_dy,
    ).rgb;
    return mix(cur, next, frame.anim.y);
}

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

// Draw-scoped light mask: the prefix over `count` admitted lights ANDed
// by the shared union mask in light_count.yz (zero = no shared culling)
// and this draw record's region mask packed into params2.xy (zero =
// check-all for this draw).
fn draw_light_mask(count: u32) -> vec2<u32> {
    var mask = light_mask_prefix(count);
    let region = dyn_lights.light_count.yz;
    if (region.x != 0u || region.y != 0u) {
        mask = mask & region;
    }
    let per_draw = vec2<u32>(
        bitcast<u32>(draw.params2.x),
        bitcast<u32>(draw.params2.y),
    );
    if (per_draw.x != 0u || per_draw.y != 0u) {
        mask = mask & per_draw;
    }
    return mask;
}

fn filmic(color: vec3<f32>) -> vec3<f32> {
    let peak = max(max(color.r, color.g), color.b);
    let mapped = min((peak * (2.51 * peak + 0.03)) /
        max(peak * (2.43 * peak + 0.59) + 0.14, 0.00001), 1.0);
    return color * (mapped / max(peak, 0.00001));
}

// Same display grade as the terrain module's: the sky tier decides whether a
// curve runs at all (`env.tone.x` = `render_params.x`; `0` = vanilla parity),
// and `env.tone.z >= 0.5` bypasses `filmic()` while the HDR post-FX chain owns
// AgX tonemapping for the frame. Entities, particles and clouds sit in the
// same frame as the dome, so they have to take the same rung.
fn grade(color: vec3<f32>) -> vec3<f32> {
    if (env.tone.x < 1.0) {
        return color;
    }
    if (env.tone.z >= 0.5) {
        return color;
    }
    return filmic(color);
}

fn rotate_euler(p: vec3<f32>, rot: vec3<f32>) -> vec3<f32> {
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

fn tint_rgb(tint: u32) -> vec3<f32> {
    return vec3<f32>(
        f32(tint & 0xffu) / 255.0,
        f32((tint >> 8u) & 0xffu) / 255.0,
        f32((tint >> 16u) & 0xffu) / 255.0,
    );
}

// Octahedral `unorm16x2` normal decode — the exact inverse of the
// CPU-side `pack_normal_octahedral`: biased unorm16 lanes, lower-
// hemisphere unfold over the diagonal edges, then renormalize.
fn unpack_oct_normal(packed: u32) -> vec3<f32> {
    let ex = f32(packed & 0xffffu) * (2.0 / 65535.0) - 1.0;
    let ey = f32(packed >> 16u) * (2.0 / 65535.0) - 1.0;
    var n = vec3<f32>(ex, ey, 1.0 - abs(ex) - abs(ey));
    let t = max(-n.z, 0.0);
    n.x += select(t, -t, n.x >= 0.0);
    n.y += select(t, -t, n.y >= 0.0);
    return normalize(n);
}

// `unorm8x3` albedo bytes — the vertex shader's twin of the CPU-side
// `pack_albedo_unorm8x4` (byte 3 is the material-flags byte: bit 0 is
// MAT_FLAG_CLOUD and switches `lit_fs` into the hybrid cloud optics).
fn unpack_unorm8_albedo(packed: u32) -> vec3<f32> {
    return vec3<f32>(
        f32(packed & 0xffu) / 255.0,
        f32((packed >> 8u) & 0xffu) / 255.0,
        f32((packed >> 16u) & 0xffu) / 255.0,
    );
}

fn lit_emit(
    clip: vec4<f32>,
    world: vec3<f32>,
    normal: vec3<f32>,
    albedo: vec3<f32>,
    light_add: f32,
    uv: vec2<f32>,
    atlas_index: u32,
    alpha: f32,
    mat_flags: u32,
    light_uv: vec2<f32>,
    sky_light: f32,
) -> LitFragment {
    var out: LitFragment;
    out.clip = clip;
    out.world = world;
    out.normal = normal;
    out.albedo = albedo;
    out.light_add = light_add;
    out.uv = uv;
    out.atlas_index = atlas_index;
    out.alpha = alpha;
    out.mat_flags = mat_flags;
    out.light = sample_lightmap(light_uv);
    out.sky_light = sky_light;
    // The chunk fade lives in this draw's uniform, so handing it to the
    // fragment stage as a varying is the same value by construction — the
    // packed baked-quad stage overrides it per section instead.
    out.fade = draw.params.x;
    out.alpha_scale = 1.0;
    return out;
}

@vertex
fn lit_vs(in: LitVertex) -> LitFragment {
    let world = (draw.model * vec4<f32>(in.position, 1.0)).xyz;
    let nrm = normalize((draw.model * vec4<f32>(unpack_oct_normal(in.packed_normal), 0.0)).xyz);
    // Shaped terrain spends the flags byte on raw world light; every other
    // draw keeps it as material flags. The auxiliary lane is the one draw
    // that needs both at once: the byte is light, and the sheet it samples is
    // a cutout atlas sprite (vanilla `renderFlame`).
    let packed = (in.packed_albedo >> 24u) & 0xffu;
    let vertex_light = vertex_light_mode();
    let material = select(packed, 0u, vertex_light);
    // Translucent BER: the same byte is vanilla's ARGB32 alpha byte, so it
    // reaches the fragment stage as the output alpha and the cutout/foliage
    // material bits are off (a beam or portal surface takes neither branch).
    let translucent_ber = translucent_ber_mode();
    return lit_emit(
        draw.mvp * vec4<f32>(in.position, 1.0),
        world,
        nrm,
        unpack_unorm8_albedo(in.packed_albedo),
        0.0,
        in.uv,
        in.atlas_index,
        select(1.0, f32(packed) / 255.0, translucent_ber),
        select(
            select(material, MAT_FLAG_ENTITY_TEXTURE_BIT, auxiliary_light_mode()),
            0u,
            translucent_ber,
        ),
        select(
            select(vec2<f32>(0.0), packed_world_light_uv(packed), vertex_light),
            vec2<f32>(0.0),
            translucent_ber,
        ),
        // `packed` spends bits 0..3 on sky light in the vertex-light lane;
        // env-model draws have no per-vertex light and read as fully open.
        select(select(15.0, f32(packed & 0xfu), vertex_light), 15.0, translucent_ber),
    );
}

@vertex
fn inst_vs(in: LitVertex, inst: PartInstance) -> LitFragment {
    let local = rotate_euler(in.position * inst.pos_scale.w, inst.rot.xyz);
    let nrm = rotate_euler(unpack_oct_normal(in.packed_normal), inst.rot.xyz);
    let base = inst.pos_scale.xyz + local;
    let world = (draw.model * vec4<f32>(base, 1.0)).xyz;
    let n_world = normalize((draw.model * vec4<f32>(nrm, 0.0)).xyz);
    let light = f32(max(inst.light_tint.x & 0xfu, (inst.light_tint.x >> 4u) & 0xfu))
        / 15.0;
    let albedo = unpack_unorm8_albedo(in.packed_albedo) * tint_rgb(inst.light_tint.y);
    return lit_emit(
        draw.mvp * vec4<f32>(base, 1.0),
        world,
        n_world,
        albedo,
        max(light, 0.25),
        in.uv,
        in.atlas_index,
        1.0,
        (in.packed_albedo >> 24u) & 0xffu,
        vec2<f32>(0.0),
        15.0,
    );
}

@vertex
fn billboard_vs(quad: BillboardQuadVertex, inst: BillboardInstance) -> LitFragment {
    let c = quad.corner * vec2<f32>(0.5) + vec2<f32>(0.5);
    let base = inst.center + quad.corner.x * inst.axis_u + quad.corner.y * inst.axis_v;
    let world = (draw.model * vec4<f32>(base, 1.0)).xyz;
    let n = cross(inst.axis_u, inst.axis_v);
    let nrm = normalize((draw.model * vec4<f32>(n, 0.0)).xyz);
    return lit_emit(
        draw.mvp * vec4<f32>(base, 1.0),
        world,
        nrm,
        inst.color.rgb,
        0.0,
        inst.uv_origin + c.x * inst.uv_du + c.y * inst.uv_dv,
        0xFFFFFFFFu,
        inst.color.a,
        0u,
        vec2<f32>(0.0),
        15.0,
    );
}

alias DynLightVec = vec3<f32>;
alias DynLightScalar = f32;

// 64-light accumulate shared by both f32 and `SHADER_F16` builds (`lit_wgsl_f16`
// swaps only the two aliases above to `vec3<f16>`/`f16`). Keeping one `lit_fs`
// guarantees the shadow-sampling splice (`composed_shadow_wgsl`) and every
// cutout/fog/grade rule match across both precision tiers by construction.
fn accumulate_dyn_lights(world_rel: vec3<f32>, n: vec3<f32>, surface: vec3<f32>) -> vec3<f32> {
    var light_mask = draw_light_mask(min(dyn_lights.light_count.x, 64u));
    var acc = DynLightVec(0.0);
    let n_l = DynLightVec(n);
    let surface_l = DynLightVec(surface);
    loop {
        let i = light_mask_take(&light_mask);
        if (i >= 64u) {
            break;
        }
        let pl = dyn_lights.lights[i];
        // `world_rel` is camera-relative while light positions stay
        // absolute — rebase the eye once per light instead of once per
        // fragment so the subtraction happens in small coordinates.
        let delta = DynLightVec(clamp(
            pl.position_radius.xyz - frame.camera_pos - world_rel,
            vec3<f32>(-32000.0),
            vec3<f32>(32000.0),
        ));
        let radius = DynLightScalar(max(pl.position_radius.w, 0.01));
        let dist_sq = dot(delta, delta);
        if (dist_sq >= radius * radius) {
            continue;
        }
        let dist = sqrt(max(dist_sq, DynLightScalar(0.0001)));
        let t = max(DynLightScalar(1.0) - dist * (DynLightScalar(1.0) / radius), DynLightScalar(0.0));
        let falloff = t * t;
        let diffuse = max(dot(n_l, delta / dist), DynLightScalar(0.0));
        acc += surface_l * DynLightVec(pl.color_intensity.xyz)
            * DynLightScalar(pl.color_intensity.w) * diffuse * falloff;
    }
    return vec3<f32>(acc);
}

// Enhanced natural optics helpers — the WGSL body of
// `builtin_shadow_wgsl::MEGU_ENHANCED_OPTICS_WGSL`, kept byte-identical so
// the parity test can pin one source. Every call site below gates on
// `env.tone.x >= 1.0`, so tier 0 (vanilla parity) never executes them.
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

@fragment
fn lit_fs(in: LitFragment) -> @location(0) vec4<f32> {
    // Two-side portal half-space clip. A sub-world straddling a seamless
    // gate is drawn once per dimension, and each half carries the half-space
    // the other pass must not paint, so both halves rasterize up to exactly
    // the portal plane and no fragment bleeds across the seam. The plane
    // arrives as `xyz = n`, `w = -dot(n, p)`; `(0, 0, 0, 0)` is the vanilla
    // no-clip draw, so a frame with no armed gate clips nothing.
    if (dot(draw.clip_keep.xyz, draw.clip_keep.xyz) > 0.0) {
        if (dot(in.world, draw.clip_keep.xyz) + draw.clip_keep.w < 0.0) {
            discard;
        }
    }
    let n = normalize(in.normal);
    var texel = vec4<f32>(atlas_sample(in.atlas_index, in.uv), 1.0);
    if translucent_ber_mode() {
        // The flags byte is the alpha byte in this lane, so the sheet read is
        // unconditional: the producer already mapped this quad's UVs into its
        // atlas window (`vanilla_ber_appearance_uv`), and the beam/portal
        // sheets keep vanilla's 0.1 cutout. `RenderType.beaconBeam` and
        // `endPortal` both build `TextureStateShard(texture, false, false)` —
        // GL_NEAREST with no mip levels at all — so the sheet is read at LOD 0
        // instead of letting the block atlas's mip chain average a 16-texel
        // beam sheet into one flat texel at distance. An explicit level also
        // keeps the sample out of the undefined-derivative case, since the
        // branch is not uniform control flow.
        texel = textureSampleLevel(atlas_tex, atlas_sampler, in.uv, 0.0);
        if texel.a < 0.1 {
            discard;
        }
    } else if (in.mat_flags & MAT_FLAG_ENTITY_TEXTURE_BIT) != 0u {
        // `entity_cutout`/`cutout` ship the same `(false, false)` texture
        // state, so entity sprites and the burning-entity flame sheets are
        // nearest, LOD 0 — never the block atlas's mip chain, which would
        // dissolve a 16×16 flame into a flat blob as soon as the billboard
        // tilts away from the eye.
        texel = textureSampleLevel(atlas_tex, atlas_sampler, in.uv, 0.0);
        // Entity/BER geometry and the shaped cutout splice are vanilla
        // `cutout`/`entity_cutout`, where every block keeps the 0.1 alpha
        // test; `cutout_mipped` is a chunk-render-type decision, so the
        // leaves-only 0.5 threshold lives in `terrain_fs`. The f16 `lit_fs`
        // below mirrors this line.
        if texel.a < 0.1 {
            discard;
        }
    } else if draw.params2.w > 1.5 {
        // Procedural particles and precipitation use a negative UV sentinel.
        texel = vec4<f32>(1.0);
        if all(in.uv >= vec2<f32>(0.0)) {
            texel = textureSampleLevel(atlas_tex, atlas_sampler, in.uv, 0.0);
        }
    }
    let surface = in.albedo * texel.rgb;
    // Vanilla `rendertype_beacon_beam` / `rendertype_end_portal` are unlit:
    // the translucent BER surface is `vertexColor * texture *
    // ColorModulator`, with no light map, no ambient+sun model and no
    // dynamic lights. `RenderType.beaconBeam` reaches the frame with its own
    // vertex alpha (32 for the glow planes), which `lit_vs` carried here.
    let unlit = translucent_ber_mode();
    let is_cloud = (in.mat_flags & MAT_FLAG_CLOUD_BIT) != 0u;
    var light: vec3<f32>;
    if unlit || is_cloud {
        // Clouds already carry directional `CloudLighting` baked into vertex
        // albedo by `emit_cloud_quads`; multiplying by `env.ambient + env.sun`
        // would double-darken their undersides and sides.
        light = vec3<f32>(1.0);
    } else if vertex_light_mode() {
        // Vanilla terrain: the 16x16 light map is the whole light-level
        // response, so sky darkness, gamma and the dimension ambient floor
        // all reach the surface without a CPU re-mesh. The lookup happens
        // per vertex in `lit_emit` and is interpolated from there.
        light = in.light;
    } else {
        light = env.ambient.rgb * mix(0.55, 1.0, n.y * 0.5 + 0.5)
            * env.ambient.w;
        light += vec3<f32>(env.sun.w) * max(dot(n, normalize(env.sun.xyz)), 0.0);
        light += vec3<f32>(in.light_add);
        // Per-sub-world world light: `params2.z` bitcasts to the packed word
        // (block nibble | sky nibble << 4 | enable bit 8) the CPU writes for
        // `SubWorldRenderEntry` draws — `0` keeps the legacy env-only
        // shading. The vanilla `l / (3 - 2l)` brightness ramp scales
        // ambient+sun; the 64 dynamic lights still accumulate on top below.
        let wlight = bitcast<u32>(draw.params2.z);
        if (wlight & 0x100u) != 0u {
            let wb = f32(wlight & 0xfu) / 15.0;
            let ws = f32((wlight >> 4u) & 0xfu) / 15.0;
            let wday = clamp(env.sun.y * 2.0 + 0.2, 0.0, 1.0);
            let wblock = wb / (3.0 - 2.0 * wb);
            let wsky = ws / (3.0 - 2.0 * ws) * wday;
            light *= clamp(max(wblock, wsky), 0.06, 1.0);
        }
    }
    var color = surface * light;
    // Lit vertices stay absolute (`draw.model` carries world-space
    // translations), so rebase to the shared camera-relative light walk.
    // The unlit translucent BER lane takes no dynamic light, exactly like
    // the two vanilla shaders it mirrors.
    if !unlit {
        color += accumulate_dyn_lights(in.world - frame.camera_pos, n, surface);
    }
    // Enhanced natural optics — the same sky-tier gate `grade` reads, so
    // tier 0 leaves `color` exactly as the vanilla receive computed it.
    if (env.tone.x >= 1.0) {
        let to_cam = frame.camera_pos - in.world;
        let view_dir = to_cam / max(length(to_cam), 0.001);
        let sun_dir = normalize(env.sun.xyz);
        // The `params2.z` sub-world light word carries its own sky nibble
        // when enabled; otherwise the vertex-stage nibble (or the `15`
        // env-model default) seals or opens the sky-gated terms.
        let wlight_word = bitcast<u32>(draw.params2.z);
        let sky_lvl = select(
            in.sky_light,
            f32((wlight_word >> 4u) & 0xfu),
            (wlight_word & 0x100u) != 0u,
        );
        if ((in.mat_flags & MAT_FLAG_FOLIAGE_BIT) != 0u) {
            color += foliage_backlit_sss(
                in.albedo * texel.rgb,
                sun_dir,
                view_dir,
                sky_lvl,
                1.0,
                vec3<f32>(env.sun.w),
                0.85,
            );
        }
        if ((in.mat_flags & (MAT_FLAG_FOLIAGE_BIT | MAT_FLAG_CLOUD_BIT)) == 0u) {
            color += surface
                * vec3<f32>(0.45, 0.60, 0.85)
                * hemisphere_sky_bounce(in.normal, sky_lvl, env.sun.y);
            // `env.tone.y` is the precipitation wetness lane (0..=1);
            // gate by upward normal and open sky light (matching
            // `MEGU_TERRAIN_LIT_WGSL`) so cave walls/ceilings and indoor
            // surfaces stay dry.
            let rain_exposure = smoothstep(0.7, 1.0, n.y)
                * smoothstep(12.75, 15.0, sky_lvl);
            if (env.tone.y > 0.0 && rain_exposure > 0.0) {
                let half_vec = sun_dir + view_dir;
                let wet = wet_surface_specular(
                    env.tone.y * rain_exposure,
                    clamp(dot(n, view_dir), 0.0, 1.0),
                    clamp(dot(n, half_vec / max(length(half_vec), 0.001)), 0.0, 1.0),
                );
                color += vec3<f32>(env.sun.w) * wet.y * 0.35;
            }
        }
    }
    color = mix(color, color * env.depth_tint.rgb, env.depth_tint.w);
    // Cubic x realistic hybrid cloud optics: crisp voxel silhouettes
    // shaded by analytic light transport — a Henyey-Greenstein
    // forward-scatter silver lining, a crown-to-belly vertical gradient,
    // an ultra-subtle living wisp shimmer and a seamless radial horizon
    // dissolve. Zero raymarching, zero noise textures; `frame._pad.x`
    // carries world seconds for the shimmer.
    var cloud_alpha = 1.0;
    if (in.mat_flags & MAT_FLAG_CLOUD_BIT) != 0u {
        let to_frag = in.world - frame.camera_pos;
        let view_dir = to_frag / max(length(to_frag), 0.001);
        let sun_dir = normalize(env.sun.xyz);
        let cos_theta = clamp(dot(view_dir, sun_dir), -1.0, 1.0);
        // HG phase (g = 0.56) renormalized so the forward peak is 1.0 —
        // `silver` stays a bounded multiplier for any sun angle.
        let g = 0.56;
        let hg_den = max(1.0 + g * g - 2.0 * g * cos_theta, 0.0001);
        let hg = (1.0 - g * g) / (hg_den * sqrt(hg_den));
        let hg_peak = (1.0 + g) / ((1.0 - g) * (1.0 - g));
        let silver = clamp(hg / hg_peak, 0.0, 1.0);
        let edge_glow = pow(1.0 - abs(dot(view_dir, n)), 2.0);
        let dusk = 1.0 - smoothstep(0.0, 0.45, abs(sun_dir.y));
        let warm = vec3<f32>(1.0, 0.62, 0.38);
        color += in.albedo
            * mix(vec3<f32>(1.0), warm, dusk * 0.8)
            * silver * (0.35 + 0.65 * edge_glow) * env.sun.w * 0.30;
        // Crown-to-belly shading: tops lean sunlit-sky, undersides pick
        // up ambient plus a warm low-sun under-glow.
        let crown = clamp(n.y * 0.5 + 0.5, 0.0, 1.0);
        color += in.albedo * env.ambient.rgb * crown * 0.08;
        color += in.albedo * warm * (1.0 - crown) * dusk * 0.18;
        // Wispy shimmer: two slow trig waves over world xz — ±3.5%
        // luminance and a soft alpha breath, calm not dizzying.
        let t = frame._pad.x;
        let wisp = sin(in.world.x * 0.061 + t * 0.55)
            + sin(in.world.z * 0.047 - t * 0.41);
        color *= 1.0 + wisp * 0.0175;
        cloud_alpha = 1.0 + wisp * 0.0125;
        // Radial horizon dissolve melts all decks into the sky/fog
        // scaled from `frame.fog_end` (clamped to a 96-block floor) so clouds
        // match the active render distance smoothly.
        let dist_xz = length(in.world.xz - frame.camera_pos.xz);
        let cloud_fade_end = max(frame.fog_end * 1.15, 96.0);
        let cloud_fade_start = min(max(frame.fog_end * 0.65, 60.0), cloud_fade_end - 1.0);
        cloud_alpha *= 1.0 - smoothstep(cloud_fade_start, cloud_fade_end, dist_xz);
    }
    // Vanilla `fog.glsl` shape: `smoothstep` over the metric the frame's
    // `FogShape` bit (`env.atmo.z`) selects, exactly as the terrain stage
    // computes it — one metric, one range, no second fog term.
    let offset = in.world - frame.camera_pos;
    var dist = length(offset);
    if (env.atmo.z >= 0.5) {
        dist = max(length(offset.xz), abs(offset.y));
    }
    let fog_factor = smoothstep(frame.fog_start, frame.fog_end, dist);
    color = mix(color, frame.fog_color, clamp(fog_factor, 0.0, 1.0));
    // The chunk fade arrives as a per-fragment varying (`lit_emit` copies this
    // draw's `params.x` into it), so the baked-quad batch can carry one fade
    // per section while sharing a single draw uniform.
    let fade = clamp(in.fade, 0.0, 1.0);
    color = mix(frame.fog_color, color, fade);
    return vec4<f32>(grade(color), draw.params.y * in.alpha_scale * fade * in.alpha * cloud_alpha * texel.a);
}
";

/// `COMPOSITE_LIT_WGSL` with `enable f16;` and half-precision dynamic-light
/// accumulation — derived from the single `COMPOSITE_LIT_WGSL` source by
/// swapping `DynLightVec`/`DynLightScalar` to `vec3<f16>`/`f16`. Keeping one
/// fragment source guarantees `lit_fs` and the shadow-sampling splice
/// ([`crate::renderer::composed_shadow_wgsl`]) can never drift across f32/f16.
pub fn lit_wgsl_f16() -> String {
    let source = COMPOSITE_LIT_WGSL.replace(
        "alias DynLightVec = vec3<f32>;\nalias DynLightScalar = f32;",
        "alias DynLightVec = vec3<f16>;\nalias DynLightScalar = f16;",
    );
    assert_ne!(
        source, COMPOSITE_LIT_WGSL,
        "COMPOSITE_LIT_WGSL dyn-light alias anchor missing"
    );
    format!("enable f16;\n{source}")
}

/// Capability-gated sub-world lit WGSL, the same gate
/// [`crate::renderer::terrain_wgsl`] applies to the terrain module: the
/// `enable f16;` fragment variant when the device granted `SHADER_F16`
/// ([`crate::renderer::AdapterReport::shader_f16`]), the baseline `f32`
/// module everywhere else. Both branches feed the same pipeline
/// signature — vertex buffers, varyings and outputs are identical — so
/// the fallback is a pure module swap.
pub fn lit_wgsl(shader_f16: bool) -> Cow<'static, str> {
    if shader_f16 {
        Cow::Owned(lit_wgsl_f16())
    } else {
        Cow::Borrowed(COMPOSITE_LIT_WGSL)
    }
}

#[cfg(test)]
mod light_parity_tests {
    use super::*;

    /// The `FACE_SHADE` array literal the terrain WGSL must declare,
    /// rendered from the shared Rust table so drift fails here.
    fn face_shade_wgsl() -> String {
        let values: Vec<String> = VANILLA_FACE_SHADE
            .iter()
            .map(|shade| format!("{shade:?}"))
            .collect();
        format!("const FACE_SHADE = array<f32, 6>({});", values.join(", "))
    }

    #[test]
    fn face_shade_is_the_vanilla_direction_table() {
        assert_eq!(VANILLA_FACE_SHADE, [0.5, 1.0, 0.8, 0.8, 0.6, 0.6]);
        assert_eq!(
            face_shade_wgsl(),
            "const FACE_SHADE = array<f32, 6>(0.5, 1.0, 0.8, 0.8, 0.6, 0.6);"
        );
        // The composed-terrain module mirrors the shared constant verbatim,
        // so a table edit cannot land in Rust and miss the WGSL.
        assert!(
            COMPOSITE_TERRAIN_WGSL.contains(&face_shade_wgsl()),
            "terrain WGSL drifted from VANILLA_FACE_SHADE"
        );
    }

    /// Audit LGHT-4: `ClientLevel.getShade(Direction, shaded)` against the
    /// `constantAmbientLight` flag, whose only `true` producer is the
    /// Nether's `NetherEffects`.
    #[test]
    fn vanilla_face_shade_matches_client_level_get_shade() {
        // Direction order is Down, Up, North, South, West, East.
        for (dir, table_shade) in VANILLA_FACE_SHADE.iter().enumerate() {
            let dir = dir as u32;
            let overridden = dir <= 1;
            // Overworld and End: the plain `Direction` table.
            assert_eq!(vanilla_face_shade(dir, true, false), *table_shade);
            // Nether: DOWN and UP flatten to 0.9, N/S/W/E are untouched.
            let expected = if overridden {
                CONSTANT_AMBIENT_FACE_SHADE
            } else {
                *table_shade
            };
            assert_eq!(vanilla_face_shade(dir, true, true), expected);
        }
        // `!shaded` is 1.0, or the override value under `constantAmbientLight`.
        assert_eq!(vanilla_face_shade(0, false, false), 1.0);
        assert_eq!(vanilla_face_shade(3, false, false), 1.0);
        assert_eq!(vanilla_face_shade(0, false, true), 0.9);
        assert_eq!(vanilla_face_shade(3, false, true), 0.9);
        // Out-of-range directions clamp to East instead of panicking.
        assert_eq!(vanilla_face_shade(99, true, false), 0.6);
        assert_eq!(vanilla_face_shade(99, true, true), 0.6);
    }

    /// The terrain WGSL must implement the same branch with the same
    /// constant and read the flag from the frame env uniform.
    #[test]
    fn the_terrain_wgsl_implements_the_nether_shade_override() {
        let terrain = COMPOSITE_TERRAIN_WGSL;
        assert!(terrain.contains("fn face_shade(direction: u32) -> f32"));
        assert!(terrain.contains(&format!("return {CONSTANT_AMBIENT_FACE_SHADE:?};")));
        assert!(terrain.contains("if constant_ambient_light() && dir < 2u"));
        assert!(terrain.contains("return env.atmo.w >= 0.5;"));
        // The unconditional table lookup is gone: DOWN and UP must route
        // through `face_shade` so the Nether row can apply.
        assert!(!terrain.contains("FACE_SHADE[min(direction, 5u)]"));
        assert!(terrain.contains("let shade = face_shade(direction) * AO_SHADE[min(ao, 3u)];"));
    }

    /// `fog.glsl`'s metric is selected by `FogRenderer.setupFog`'s `FogShape`,
    /// transported in `env.atmo.z`. Both composed stages that fog (terrain
    /// vertex share and the cloud/celestial fragment stage) must read that
    /// bit, and neither may keep a second fog term: the retired exponential
    /// lane had no producer, so a documented-but-unreachable `env.atmo.y`
    /// branch would be a silent approximation the vanilla metric never uses.
    #[test]
    fn the_composed_fog_metric_reads_the_published_fog_shape() {
        for source in [COMPOSITE_TERRAIN_WGSL, COMPOSITE_LIT_WGSL] {
            // The shape bit switches the metric; both the cylinder and the
            // sphere arm have to exist in the stage that fogs.
            assert!(
                source.contains("if (env.atmo.z >= 0.5) {"),
                "both fog stages must switch the metric on the shape bit"
            );
            assert!(source.contains("dist = max(length(offset.xz), abs(offset.y));"));
            // Vanilla's `linear_fog` and nothing else: one smoothstep over the
            // frame range, no density/exponential term.
            assert!(
                source.contains("smoothstep(frame.fog_start, frame.fog_end, dist)"),
                "the vanilla fog curve must survive the shape switch"
            );
            assert!(
                !source.contains("env.atmo.y"),
                "the retired exponential-fog lane must not survive in the WGSL"
            );
            assert!(
                !source.contains("env.atmo.x"),
                "the reserved density lane must not be read"
            );
            assert!(
                !source.contains("1.0 - exp(-dist"),
                "no second fog term may be mixed into the vanilla metric"
            );
        }
        // The spherical arm is the seed: it must not be gated behind the
        // cylinder test, or every medium would end up cylindrical again.
        assert!(COMPOSITE_TERRAIN_WGSL
            .contains("let offset = world_rel;\n    var dist = length(offset);"));
        assert!(COMPOSITE_LIT_WGSL
            .contains("let offset = in.world - frame.camera_pos;\n    var dist = length(offset);"));
    }

    /// FLD-6. Vanilla `LiquidBlockRenderer` applies `0.001F` to all four
    /// corners of the `+Y` quad, to a `-Y` quad's `y`, and to each side face's
    /// plane coordinate — in every case pulling the face 0.001 back along its
    /// own normal, which is `- face_normal(direction) * 0.001F`. Without it a
    /// fluid face sits exactly on the plane of the block face it touches (ice,
    /// glass, a wall at the shoreline) and the two z-fight.
    #[test]
    fn every_terrain_stage_insets_a_fluid_face_along_its_normal() {
        let terrain = COMPOSITE_TERRAIN_WGSL;
        assert!(terrain.contains("const FLUID_FACE_INSET = 0.001;"));
        // Both vertex stages that can carry a `Layer::Fluid` quad — the opaque
        // lava stream and the translucent water stream — build `world` through
        // the inset.
        assert_eq!(
            terrain
                .matches("- face_normal(direction) * select(0.0, FLUID_FACE_INSET, fluid);")
                .count(),
            2,
            "every terrain vertex stage must inset a fluid face"
        );
        // No stage may keep the un-inset plane: that is the pre-fix shape.
        assert!(
            !terrain.contains("let world = section.origin + vec3<f32>(lx, ly, lz);"),
            "a vertex stage still places its face exactly on the cell plane"
        );
        // The inset is a fluid fact only: block-model faces keep the plane
        // their model put them on.
        assert!(
            !terrain.contains("vec3<f32>(lx, ly, lz) - face_normal(direction) * FLUID_FACE_INSET;")
        );
    }

    /// Split a module at its first `@fragment` entry point and count
    /// `needle` in the vertex-side prefix and the fragment-side suffix.
    fn call_sites(source: &str, needle: &str) -> (usize, usize) {
        let split = source
            .find("@fragment")
            .expect("module declares a fragment entry point");
        (
            source[..split].matches(needle).count(),
            source[split..].matches(needle).count(),
        )
    }

    /// Audit LGHT-6. Vanilla `rendertype_solid.vsh` and
    /// `rendertype_translucent.vsh` call
    /// `minecraft_sample_lightmap(Sampler2, UV2)` in the *vertex* stage and
    /// hand the resulting colour to the rasterizer as a varying, so every
    /// terrain module — the f32 pair and their `SHADER_F16` fragment twins —
    /// must resolve the lookup before `@fragment` and interpolate `in.light`.
    #[test]
    fn every_terrain_module_samples_the_lightmap_per_vertex() {
        let terrain_f16 = crate::renderer::terrain_wgsl_f16();
        let lit_f16 = lit_wgsl_f16();
        // Two opaque/translucent corners in the packed module, one
        // `lit_emit` for the shaped module.
        let terrain_call = "out.light = sample_lightmap(";
        let lit_call = "out.light = sample_lightmap(light_uv);";
        for (name, source, call, vertex_calls) in [
            (
                "COMPOSITE_TERRAIN_WGSL",
                COMPOSITE_TERRAIN_WGSL,
                terrain_call,
                2,
            ),
            ("terrain_wgsl_f16", terrain_f16.as_str(), terrain_call, 2),
            ("COMPOSITE_LIT_WGSL", COMPOSITE_LIT_WGSL, lit_call, 1),
            ("lit_wgsl_f16", lit_f16.as_str(), lit_call, 1),
        ] {
            assert!(
                source.contains("@group(2) @binding(6) var lightmap_tex: texture_2d<f32>;"),
                "{name}: light map texture binding missing"
            );
            assert!(
                source.contains("@group(2) @binding(7) var lightmap_sampler: sampler;"),
                "{name}: light map sampler binding missing"
            );
            assert!(
                source.contains("fn sample_lightmap(uv: vec2<f32>) -> vec3<f32>"),
                "{name}: light map helper missing"
            );
            assert_eq!(
                call_sites(source, call),
                (vertex_calls, 0),
                "{name}: the light map lookup must live in the vertex stage"
            );
        }
        // Terrain resolves the raw nibble pair into Vanilla's UV2 and
        // samples the table instead of baking `max(block, sky)`.
        let terrain = COMPOSITE_TERRAIN_WGSL;
        assert!(terrain.contains("var light_uv = world_light_uv(block_light, sky_light);"));
        assert!(
            terrain.contains("light_uv = world_light_uv(15.0, 15.0);"),
            "lava must short-circuit to the Vanilla emissive light map texel"
        );
        assert!(terrain.contains("out.light = sample_lightmap(light_uv);"));
        assert!(terrain.contains("let lightmap = in.light;"));
        assert!(!terrain.contains("0.25 + 0.75 * light"));
        assert!(!terrain.contains("max(block_light, sky_light)"));
        // The lit module drives the same lane for shaped terrain, and both
        // fragment twins consume the interpolated colour instead of a UV.
        let lit = COMPOSITE_LIT_WGSL;
        assert!(lit.contains("fn vertex_light_mode() -> bool"));
        assert!(lit.contains("light = in.light;"));
        assert!(!lit.contains("0.25 + 0.75 * light"));
        assert!(terrain_f16.contains("let lightmap = in.light;"));
        assert!(lit_f16.contains("light = in.light;"));
    }

    /// TF-1's other half: the entity/BER lanes sample the *block* atlas, which
    /// carries a real mip chain (`Options.mipmapLevels`, 4 levels) behind a
    /// linear mip filter, while every vanilla consumer of an entity sheet binds
    /// `TextureStateShard(location, false, false)` — `GL_NEAREST`, no mip
    /// levels. An implicit-LOD `textureSample` in those two branches dissolved a
    /// 16×16 flame/beam sheet into a flat blob once the billboard tilted away
    /// from the eye, and asked for derivatives inside non-uniform control flow.
    /// Every atlas read in the module is an explicit LOD 0 instead, which is
    /// also what the particle branch already did.
    #[test]
    fn entity_and_ber_lanes_read_the_atlas_at_lod_zero() {
        for (name, source) in [
            ("f32", COMPOSITE_LIT_WGSL),
            ("f16", lit_wgsl_f16().as_ref()),
        ] {
            assert!(
                !source.contains("textureSample(atlas_tex"),
                "{name}: an implicit-LOD atlas sample came back"
            );
            assert!(
                source
                    .contains("texel = textureSampleLevel(atlas_tex, atlas_sampler, in.uv, 0.0);"),
                "{name}: both atlas-space lanes must pin LOD 0"
            );
        }
        // The lanes sample the block atlas, so a zero LOD is only `GL_NEAREST`
        // while that atlas keeps its mip chain: the sampler must stay the
        // mipmapped one, not a nearest-mip sampler with clamped levels.
        const {
            assert!(
                crate::gpu_texture::VANILLA_BLOCK_ATLAS_MAX_MIP_LEVEL > 0.0,
                "a zero-mip atlas would make LOD 0 indistinguishable from a nearest-mip sampler"
            )
        };
        assert_eq!(
            crate::gpu_texture::block_atlas_sampler().mag_filter,
            wgpu::FilterMode::Nearest
        );
        // The 0.1 coverage test stays on the texel the branch actually read.
        assert!(COMPOSITE_LIT_WGSL.contains("if texel.a < 0.1 {"));
    }

    /// Audits TM-2/LGHT-1: baked-model AO rides the per-corner albedo and the
    /// per-corner light rides the raw nibble byte, so the shaped-terrain vertex
    /// stage must resolve its light map UV from the vertex's own nibbles and
    /// the lit module must not grow a second AO table.
    #[test]
    fn the_shaped_lit_vertex_stage_reads_each_vertex_own_light_nibbles() {
        let lit_f16 = lit_wgsl_f16();
        for (name, source) in [
            ("COMPOSITE_LIT_WGSL", COMPOSITE_LIT_WGSL),
            ("lit_wgsl_f16", lit_f16.as_str()),
        ] {
            let split = source
                .find("@fragment")
                .expect("module declares a fragment entry point");
            let vertex = &source[..split];
            assert!(
                vertex.contains("let packed = (in.packed_albedo >> 24u) & 0xffu;"),
                "{name}: the flags byte must be read per vertex"
            );
            assert!(
                vertex.contains(
                    "select(vec2<f32>(0.0), packed_world_light_uv(packed), vertex_light)"
                ),
                "{name}: the light map UV must come from this vertex's own nibbles"
            );
            assert!(
                !source.contains("AO_SHADE"),
                "{name}: baked AO belongs in the per-corner albedo, not a shader table"
            );
        }
    }

    #[test]
    fn a_vertex_carries_its_raw_world_light_nibbles() {
        let mut vertex =
            TerrainVertex::new([1.0, 2.0, 3.0], [0.0, 1.0, 0.0], [1.0; 3], [0.0; 2], 5);
        assert_eq!(vertex.world_light(), (0, 0));
        vertex.set_world_light(12, 7);
        assert_eq!(vertex.world_light(), (12, 7));
        // Out-of-range nibbles clamp; packed rgb and the sprite index survive.
        vertex.set_world_light(200, 200);
        assert_eq!(vertex.world_light(), (15, 15));
        assert_eq!(vertex.albedo(), [1.0, 1.0, 1.0]);
        assert_eq!(vertex.atlas_index, 5);
        assert_eq!(std::mem::size_of::<TerrainVertex>(), 32);
    }

    /// The `f16` lit variant swaps only the dynamic-light precision aliases,
    /// so its entire `@fragment fn lit_fs` body is byte-identical to the f32
    /// baseline — no copy-pasted twin can drift on cutout, lighting, or grade.
    #[test]
    fn the_lit_f16_twin_inherits_the_tier_graded_display() {
        let f16_src = lit_wgsl_f16();
        assert!(f16_src.starts_with("enable f16;\n"));
        assert!(f16_src.contains("alias DynLightVec = vec3<f16>;"));
        assert_eq!(f16_src.matches("fn grade(color: vec3<f32>) -> vec3<f32>").count(), 1);
        assert_eq!(f16_src.matches("grade(color),").count(), 1);
        let anchor = "@fragment\nfn lit_fs(in: LitFragment)";
        let f32_frag = &COMPOSITE_LIT_WGSL[COMPOSITE_LIT_WGSL.find(anchor).expect("f32 anchor")..];
        let f16_frag = &f16_src[f16_src.find(anchor).expect("f16 anchor")..];
        assert_eq!(f16_frag, f32_frag, "f16 lit_fs must stay byte-identical to f32");
    }
}

#[cfg(test)]
mod voxel_hull_tests {
    use super::*;

    const DECK: SubWorldCell = SubWorldCell {
        albedo: [0.45, 0.32, 0.18],
        material_flags: 0,
        atlas_index: 7,
    };
    const CABIN: SubWorldCell = SubWorldCell {
        albedo: [0.7, 0.68, 0.6],
        material_flags: 2,
        atlas_index: 11,
    };

    /// Naive per-cell exposed-face counts, one entry per
    /// `box_face_corners` face (`+X, -X, +Y, -Y, +Z, -Z`).
    fn naive_exposed_faces(
        dims: [usize; 3],
        mut cell_at: impl FnMut(usize, usize, usize) -> Option<SubWorldCell>,
    ) -> [usize; 6] {
        let mut counts = [0usize; 6];
        for z in 0..dims[2] {
            for y in 0..dims[1] {
                for x in 0..dims[0] {
                    if cell_at(x, y, z).is_none() {
                        continue;
                    }
                    for axis in 0..3 {
                        for step in [-1i32, 1] {
                            let mut n = [x as i32, y as i32, z as i32];
                            n[axis] += step;
                            let exposed = !(0..dims[axis] as i32).contains(&n[axis])
                                || cell_at(n[0] as usize, n[1] as usize, n[2] as usize).is_none();
                            if exposed {
                                counts[axis * 2 + usize::from(step < 0)] += 1;
                            }
                        }
                    }
                }
            }
        }
        counts
    }

    /// Planar-quad area + normal classification for one emitted quad.
    fn quad_area_and_face(quad: &[TerrainVertex]) -> (f32, usize) {
        let mut min = [f32::MAX; 3];
        let mut max = [f32::MIN; 3];
        for vertex in quad {
            for (axis, &p) in vertex.position.iter().enumerate() {
                min[axis] = min[axis].min(p);
                max[axis] = max[axis].max(p);
            }
        }
        let normal = quad[0].normal();
        let (axis, sign) = (0..3)
            .map(|axis| (axis, normal[axis]))
            .find(|(_, n)| n.abs() > 0.5)
            .expect("quad has an axis normal");
        assert!(quad.iter().all(|v| v.normal() == normal));
        let mut area = 1.0f32;
        for a in 0..3 {
            if a != axis {
                area *= max[a] - min[a];
            }
        }
        (area, axis * 2 + usize::from(sign < 0.0))
    }

    /// Per-face area totals of the merged mesh, keyed like
    /// [`naive_exposed_faces`].
    fn merged_areas(mesh: &SubWorldMesh) -> [f32; 6] {
        assert_eq!(mesh.vertices.len() % 4, 0);
        assert_eq!(mesh.indices.len() / 6, mesh.vertices.len() / 4);
        let mut areas = [0.0f32; 6];
        for quad in mesh.vertices.as_chunks::<4>().0 {
            let (area, face) = quad_area_and_face(quad);
            areas[face] += area;
        }
        areas
    }

    fn grid(
        dims: [usize; 3],
        filled: impl Fn(usize, usize, usize) -> bool,
    ) -> Vec<Option<SubWorldCell>> {
        let mut cells = vec![None; dims[0] * dims[1] * dims[2]];
        for z in 0..dims[2] {
            for y in 0..dims[1] {
                for x in 0..dims[0] {
                    if filled(x, y, z) {
                        cells[(z * dims[1] + y) * dims[0] + x] = Some(DECK);
                    }
                }
            }
        }
        cells
    }

    fn airship_hull(dims: [usize; 3]) -> Vec<Option<SubWorldCell>> {
        let mut cells = vec![None; dims[0] * dims[1] * dims[2]];
        let mut put = |x: usize, y: usize, z: usize, cell: SubWorldCell| {
            cells[(z * dims[1] + y) * dims[0] + x] = Some(cell);
        };
        // Keel, flared lower hull, two full main decks, tapered upper
        // deck, a cabin block and a mast — a multi-deck airship hull.
        for z in 3..6 {
            for x in 4..8 {
                put(x, 0, z, DECK);
            }
        }
        for z in 2..7 {
            for x in 2..10 {
                put(x, 1, z, DECK);
            }
        }
        for y in 2..=3 {
            for z in 1..8 {
                for x in 0..12 {
                    put(x, y, z, DECK);
                }
            }
        }
        for z in 2..7 {
            for x in 1..11 {
                put(x, 4, z, DECK);
            }
        }
        for z in 3..6 {
            for x in 5..8 {
                put(x, 5, z, CABIN);
            }
        }
        put(6, 6, 4, CABIN);
        cells
    }

    #[test]
    fn box_mesh_derived_faces_pin_positions_normals_uvs_and_winding() {
        let (x0, y0, z0) = (2.0f32, -3.0, 7.0);
        let (x1, y1, z1) = (5.0f32, 4.0, 11.0);
        let min = [x0, y0, z0];
        let max = [x1, y1, z1];
        let expected: [([f32; 3], [[f32; 3]; 4]); 6] = [
            (
                [1.0, 0.0, 0.0],
                [[x1, y0, z0], [x1, y1, z0], [x1, y1, z1], [x1, y0, z1]],
            ),
            (
                [-1.0, 0.0, 0.0],
                [[x0, y0, z1], [x0, y1, z1], [x0, y1, z0], [x0, y0, z0]],
            ),
            (
                [0.0, 1.0, 0.0],
                [[x0, y1, z0], [x0, y1, z1], [x1, y1, z1], [x1, y1, z0]],
            ),
            (
                [0.0, -1.0, 0.0],
                [[x0, y0, z1], [x0, y0, z0], [x1, y0, z0], [x1, y0, z1]],
            ),
            (
                [0.0, 0.0, 1.0],
                [[x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1]],
            ),
            (
                [0.0, 0.0, -1.0],
                [[x1, y0, z0], [x0, y0, z0], [x0, y1, z0], [x1, y1, z0]],
            ),
        ];
        let (vertices, indices) = box_mesh(min, max, [1.0; 3]);
        assert_eq!(vertices.len(), 24);
        assert_eq!(indices.len(), 36);
        for (face, (normal, positions)) in expected.into_iter().enumerate() {
            let base = (face * 4) as u32;
            assert_eq!(
                indices[face * 6..face * 6 + 6],
                [base, base + 1, base + 2, base, base + 2, base + 3]
            );
            for (corner, position) in positions.into_iter().enumerate() {
                let vertex = vertices[face * 4 + corner];
                assert_eq!(vertex.position, position, "face {face} corner {corner}");
                assert_eq!(
                    vertex.packed_normal,
                    pack_normal_octahedral(normal),
                    "face {face} normal"
                );
                assert_eq!(
                    vertex.uv,
                    [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]][corner],
                    "face {face} uv {corner}"
                );
            }
            let edge0 = [
                positions[1][0] - positions[0][0],
                positions[1][1] - positions[0][1],
                positions[1][2] - positions[0][2],
            ];
            let edge1 = [
                positions[2][0] - positions[0][0],
                positions[2][1] - positions[0][1],
                positions[2][2] - positions[0][2],
            ];
            let cross = [
                edge0[1] * edge1[2] - edge0[2] * edge1[1],
                edge0[2] * edge1[0] - edge0[0] * edge1[2],
                edge0[0] * edge1[1] - edge0[1] * edge1[0],
            ];
            let parity = cross[0] * normal[0] + cross[1] * normal[1] + cross[2] * normal[2];
            assert!(parity > 0.0, "face {face} winding is inward");
        }
    }

    #[test]
    fn subworld_single_voxel_emits_six_unit_faces() {
        let dims = [1, 1, 1];
        let cells = grid(dims, |_, _, _| true);
        let mesh = greedy_voxel_hull_mesh(dims, |x, y, z| cells[(z * dims[1] + y) * dims[0] + x]);
        assert_eq!(mesh.vertices.len(), 24);
        assert_eq!(mesh.indices.len(), 36);
        let areas = merged_areas(&mesh);
        assert_eq!(areas, [1.0; 6]);
        // Untextured cells keep `u32::MAX` and the exact material byte.
        assert!(mesh
            .vertices
            .iter()
            .all(|v| v.atlas_index == 7 && v.material_flags() == 0));
    }

    #[test]
    fn subworld_empty_and_degenerate_grids_emit_nothing() {
        let mesh = greedy_voxel_hull_mesh([4, 4, 4], |_, _, _| None);
        assert!(mesh.vertices.is_empty() && mesh.indices.is_empty());
        for dims in [[0, 4, 4], [4, 0, 4], [4, 4, 0]] {
            let mesh = greedy_voxel_hull_mesh(dims, |_, _, _| Some(DECK));
            assert!(mesh.vertices.is_empty() && mesh.indices.is_empty());
        }
    }

    #[test]
    fn subworld_solid_cube_collapses_to_six_quads() {
        let dims = [4, 4, 4];
        let cells = grid(dims, |_, _, _| true);
        let mesh = greedy_voxel_hull_mesh(dims, |x, y, z| cells[(z * dims[1] + y) * dims[0] + x]);
        assert_eq!(mesh.vertices.len(), 24);
        assert_eq!(merged_areas(&mesh), [16.0; 6]);
        assert_eq!(
            naive_exposed_faces(dims, |x, y, z| { cells[(z * dims[1] + y) * dims[0] + x] }),
            [16; 6]
        );
    }

    #[test]
    fn subworld_airship_hull_reduces_quads_and_preserves_area() {
        let dims = [12, 7, 9];
        let cells = airship_hull(dims);
        let naive = naive_exposed_faces(dims, |x, y, z| cells[(z * dims[1] + y) * dims[0] + x]);
        let naive_total: usize = naive.iter().sum();
        let mesh = greedy_voxel_hull_mesh(dims, |x, y, z| cells[(z * dims[1] + y) * dims[0] + x]);
        let merged_quads = mesh.vertices.len() / 4;
        assert!(
            merged_quads * 4 <= naive_total,
            "expected >= 75% quad reduction: {merged_quads} vs naive {naive_total}"
        );
        // Exact exposed surface area, per direction and overall.
        let areas = merged_areas(&mesh);
        for face in 0..6 {
            assert_eq!(areas[face], naive[face] as f32, "face {face} area drifted");
        }
        // Two materials survive on the merged hull: cabin quads carry the
        // cabin flags/atlas, deck quads the deck ones.
        let cabin_quads = mesh
            .vertices
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|q| q[0].material_flags() == 2)
            .count();
        assert!(cabin_quads >= 6);
        assert!(mesh
            .vertices
            .iter()
            .all(|v| v.atlas_index == if v.material_flags() == 2 { 11 } else { 7 }));
    }

    #[test]
    fn subworld_material_boundaries_stop_merging() {
        // A 4x2 deck whose right half is a different material: the top
        // must split into exactly two 2x2 quads, never one 4x2.
        let dims = [4, 1, 2];
        let mut cells = [None; 8];
        for z in 0..2 {
            for x in 0..4 {
                cells[z * 4 + x] = Some(if x < 2 { DECK } else { CABIN });
            }
        }
        let mesh = greedy_voxel_hull_mesh(dims, |x, y, z| cells[(z * dims[1] + y) * dims[0] + x]);
        let tops: Vec<_> = mesh
            .vertices
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|q| q[0].normal()[1] > 0.5)
            .collect();
        assert_eq!(tops.len(), 2);
        for quad in tops {
            let (area, _) = quad_area_and_face(quad);
            assert_eq!(area, 4.0);
            let want_cabin = quad.iter().all(|v| v.position[0] >= 2.0);
            assert_eq!(
                quad[0].material_flags(),
                if want_cabin { 2 } else { 0 },
                "material flags leaked across the boundary"
            );
        }
    }

    #[test]
    fn subworld_contraption_l_shape_keeps_exact_area() {
        // Stepped contraption platform: two offset slabs sharing a side.
        let dims = [6, 3, 4];
        let cells = grid(dims, |x, y, z| {
            (x < 4 && y == 0 && z < 4) || (x >= 2 && y == 1 && z < 2)
        });
        let naive = naive_exposed_faces(dims, |x, y, z| cells[(z * dims[1] + y) * dims[0] + x]);
        let mesh = greedy_voxel_hull_mesh(dims, |x, y, z| cells[(z * dims[1] + y) * dims[0] + x]);
        let areas = merged_areas(&mesh);
        for face in 0..6 {
            assert_eq!(areas[face], naive[face] as f32, "face {face} area drifted");
        }
    }
}

/// Vanilla liquid UV / alpha parity for the default fluid tier, pinned
/// against `LiquidBlockRenderer.tesselate`'s own corner expressions.
#[cfg(test)]
mod fluid_parity_tests {
    use super::COMPOSITE_TERRAIN_WGSL;
    use std::f32::consts::{FRAC_PI_2, TAU};

    /// Direction values (`Down, Up, North, South, West, East`).
    const DOWN: u32 = 0;
    const UP: u32 = 1;
    const NORTH: u32 = 2;
    const SOUTH: u32 = 3;
    const WEST: u32 = 4;
    const EAST: u32 = 5;

    /// The four `(u, v)` corners Vanilla computes for a `±Y` fluid face, one
    /// per quad corner in `(0,0), (0,1), (1,1), (1,0)` order:
    /// `g = cos f * 0.25`, `h = sin f * 0.25`,
    /// `u = {0.5 - h - g, 0.5 - h + g, 0.5 + h + g, 0.5 + h - g}`,
    /// `v = {0.5 - h + g, 0.5 + h + g, 0.5 + h - g, 0.5 - h - g}`.
    fn vanilla_top_corners(sin_f: f32, cos_f: f32) -> [[f32; 2]; 4] {
        let g = cos_f * 0.25;
        let h = sin_f * 0.25;
        [
            [0.5 + (-h - g), 0.5 + (-h + g)],
            [0.5 + (-h + g), 0.5 + (h + g)],
            [0.5 + (h + g), 0.5 + (h - g)],
            [0.5 + (h - g), 0.5 + (-h - g)],
        ]
    }

    /// Rust mirror of the WGSL `fluid_top_uv` closed form.
    fn fluid_top_uv(cell: [f32; 2], sin_f: f32, cos_f: f32) -> [f32; 2] {
        let (s, c) = (sin_f, cos_f);
        [
            0.5 - 0.25 * (s + c) + 0.5 * s * cell[0] + 0.5 * c * cell[1],
            0.5 + 0.25 * (c - s) - 0.5 * c * cell[0] + 0.5 * s * cell[1],
        ]
    }

    /// Rust mirror of the WGSL `fluid_sample_uv`.
    fn fluid_sample_uv(uv: [f32; 2], fluid: [f32; 4], flow: f32) -> [f32; 2] {
        if fluid[0] <= 0.0 || fluid[1] >= 2.0 {
            return uv;
        }
        if flow < 0.5 || fluid[1] != 1.0 {
            return uv;
        }
        fluid_top_uv(uv, fluid[2], fluid[3])
    }

    /// Rust mirror of the WGSL `fluid_top_grad` Jacobian: the affine extension
    /// of `fluid_top_uv` (the same formula evaluated on the *unwrapped* cell
    /// coordinate) has the constant derivative `M · dp`, which is what
    /// `textureSampleGrad` must see — `dpdx` of the `fract`-wrapped result
    /// explodes on every block boundary.
    fn fluid_top_jacobian(sin_f: f32, cos_f: f32) -> [[f32; 2]; 2] {
        [[0.5 * sin_f, 0.5 * cos_f], [-0.5 * cos_f, 0.5 * sin_f]]
    }

    /// Rust mirror of the WGSL `fluid_face_material`: the still/flow choice is
    /// per quad, so a flowing cell's `+Y` face takes the side sprite slot that
    /// `fluid_face_sprites` fills with the flow sprite.
    fn fluid_face_material(direction: u32, fluid: bool, flow_byte: u32, sprites: [u32; 6]) -> u32 {
        if fluid && direction == UP && flow_byte != 0 {
            return sprites[NORTH as usize];
        }
        sprites[direction as usize]
    }

    /// Rust mirror of the WGSL `fluid_side_corner`: `(sprite u, is top vertex)`.
    fn fluid_side_corner(corner: u32, direction: u32) -> [f32; 2] {
        let pair = corner == 1 || corner == 2;
        if direction == NORTH || direction == EAST {
            return [
                if corner >= 2 { 0.5 } else { 0.0 },
                if pair { 1.0 } else { 0.0 },
            ];
        }
        [
            if pair { 0.0 } else { 0.5 },
            if corner >= 2 { 1.0 } else { 0.0 },
        ]
    }

    /// Vanilla side-face `(sprite u, is top vertex)` per packed corner, derived
    /// from `LiquidBlockRenderer`'s emission order. It emits the `u = 0` edge
    /// first and walks the horizontal pair 0→1 (North, East) or 1→0 (South,
    /// West); `tesselate`'s four corner-height slots map onto `rectangle_y`'s
    /// `(u, v)` tangent order, which is what flips the top pair from `{1, 2}`
    /// on North/East to `{2, 3}` on South/West.
    const VANILLA_SIDE_CORNERS: [(u32, [f32; 4], [bool; 4]); 4] = [
        (NORTH, [0.0, 0.0, 0.5, 0.5], [false, true, true, false]),
        (SOUTH, [0.5, 0.0, 0.0, 0.5], [false, false, true, true]),
        (WEST, [0.5, 0.0, 0.0, 0.5], [false, false, true, true]),
        (EAST, [0.0, 0.0, 0.5, 0.5], [false, true, true, false]),
    ];

    #[test]
    fn flow_rotated_top_uv_matches_the_vanilla_corner_expressions() {
        // Sweep the whole flow circle: the closed form is only valid if it
        // reproduces all four Vanilla corners at every angle.
        for step in 0..=16 {
            let angle = -FRAC_PI_2 + TAU * (step as f32) / 17.0;
            let (s, c) = (angle.sin(), angle.cos());
            let expected = vanilla_top_corners(s, c);
            let corners = [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]]
                .map(|cell| fluid_top_uv(cell, s, c));
            for (index, (actual, want)) in corners.iter().zip(expected.iter()).enumerate() {
                assert!(
                    (actual[0] - want[0]).abs() < 1e-6 && (actual[1] - want[1]).abs() < 1e-6,
                    "corner {index} at angle {angle}: got {actual:?}, want {want:?}"
                );
            }
        }
        // A rotated cell still lands inside the sprite's middle half.
        for cell in [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]] {
            let uv = fluid_top_uv(cell, 0.0, 1.0);
            assert!((0.25..=0.75).contains(&uv[0]) && (0.25..=0.75).contains(&uv[1]));
        }
    }

    #[test]
    fn still_cells_stretch_the_whole_sprite_and_flowing_ones_the_middle_half() {
        let water = [1.0, 1.0, 0.0, 1.0];
        let cell = [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]];
        // `flow.getX() == 0 && flow.getZ() == 0`: Vanilla samples the still
        // sprite's full `0..1` range across the block, which is the identity
        // here because `atlas_sample_rect` maps cell space through the rect.
        for uv in cell {
            assert_eq!(fluid_sample_uv(uv, water, 0.0), uv, "still {uv:?}");
        }
        // Any flowing byte rotates the middle half instead.
        for uv in cell {
            let sampled = fluid_sample_uv(uv, water, 192.0);
            assert_ne!(sampled, uv, "flowing {uv:?} must be rotated");
        }
        // Side faces are already resolved in the vertex stage.
        for uv in cell {
            assert_eq!(fluid_sample_uv(uv, [1.0, NORTH as f32, 0.0, 1.0], 192.0), uv);
        }
        // The `-Y` face never rotates: `LiquidBlockRenderer` samples the still
        // sprite's own `getU(0)/getV(0)/getV(1)/getU(1)` rectangle there, so a
        // flowing column's underside keeps the whole sprite.
        for uv in cell {
            assert_eq!(
                fluid_sample_uv(uv, [1.0, DOWN as f32, 0.0, 1.0], 192.0),
                uv,
                "down face of a flowing cell must stay unrotated"
            );
        }
        // Non-fluid quads ignore the lane entirely.
        for uv in cell {
            assert_eq!(fluid_sample_uv(uv, [0.0, 0.0, 0.0, 1.0], 192.0), uv);
        }
    }

    #[test]
    fn flowing_top_gradient_is_the_unwrapped_affine_jacobian() {
        // `textureSampleGrad` must see the derivative of the *unwrapped*
        // affine extension of `fluid_top_uv`: constant `M` everywhere,
        // including across block boundaries where the sampled `fract(p)`
        // coordinate jumps. Finite-difference the affine map and compare.
        let unwrapped = |p: [f32; 2], s: f32, c: f32| {
            [
                0.5 - 0.25 * (s + c) + 0.5 * s * p[0] + 0.5 * c * p[1],
                0.5 + 0.25 * (c - s) - 0.5 * c * p[0] + 0.5 * s * p[1],
            ]
        };
        for step in 0..=8 {
            let angle = -FRAC_PI_2 + TAU * (step as f32) / 9.0;
            let (s, c) = (angle.sin(), angle.cos());
            let j = fluid_top_jacobian(s, c);
            // Probe points on both sides of a block boundary: the derivative
            // must be identical — that is what keeps the mip level stable.
            for p in [[0.5, 0.5], [0.999, 0.001], [3.0, -2.0]] {
                let base = unwrapped(p, s, c);
                let dx = unwrapped([p[0] + 1.0, p[1]], s, c);
                let dy = unwrapped([p[0], p[1] + 1.0], s, c);
                for (got, want) in [
                    (dx[0] - base[0], j[0][0]),
                    (dx[1] - base[1], j[1][0]),
                    (dy[0] - base[0], j[0][1]),
                    (dy[1] - base[1], j[1][1]),
                ] {
                    assert!(
                        (got - want).abs() < 1e-5,
                        "angle {angle} p {p:?}: {got} vs {want}"
                    );
                }
            }
        }
        // The sampled coordinate still wraps per block — every cell reads the
        // same rotated middle half — while the affine extension differs by
        // exactly `M · n`, which is the smooth derivative `textureSampleGrad`
        // consumes.
        let (s, c) = (0.6f32, 0.8f32);
        let j = fluid_top_jacobian(s, c);
        let wrap = |p: [f32; 2]| [p[0].fract(), p[1].fract()];
        let a = fluid_top_uv(wrap([0.25, 0.75]), s, c);
        let b = fluid_top_uv(wrap([1.25, 0.75]), s, c);
        assert_eq!(a, b, "neighbouring cells sample the same rotated region");
        let unwrapped = |p: [f32; 2]| {
            [
                0.5 - 0.25 * (s + c) + 0.5 * s * p[0] + 0.5 * c * p[1],
                0.5 + 0.25 * (c - s) - 0.5 * c * p[0] + 0.5 * s * p[1],
            ]
        };
        let (u0, u1) = (unwrapped([0.25, 0.75]), unwrapped([1.25, 0.75]));
        assert!((u1[0] - u0[0] - j[0][0]).abs() < 1e-5);
        assert!((u1[1] - u0[1] - j[1][0]).abs() < 1e-5);
    }

    /// `LiquidBlockRenderer` chooses `sprites[0]`/`sprites[1]` per quad, so a
    /// flowing cell's `+Y` face must sample the flow sprite while its `-Y`
    /// face and every still cell keep `sprites[0]`. Until this rule existed
    /// every `±Y` fluid face sampled `water_still`, so a flowing surface — the
    /// one place vanilla animates the flow sprite on top — read as a still
    /// pool.
    #[test]
    fn flowing_top_faces_borrow_the_flow_sprite_and_still_ones_do_not() {
        // A water state's table row: still on `±Y`, flow on the four sides.
        let water = [7u32, 7, 9, 9, 9, 9];
        let lava = [8u32, 8, 10, 10, 10, 10];
        for (sprites, still, flow) in [(water, 7u32, 9u32), (lava, 8u32, 10u32)] {
            // Flowing: the top takes the flow slot, the bottom the still slot.
            assert_eq!(fluid_face_material(UP, true, 192, sprites), flow);
            assert_eq!(fluid_face_material(DOWN, true, 192, sprites), still);
            // Still: the whole face set is the table's own answer.
            for direction in [DOWN, UP, NORTH, SOUTH, WEST, EAST] {
                assert_eq!(
                    fluid_face_material(direction, true, 0, sprites),
                    sprites[direction as usize],
                    "still direction {direction}"
                );
            }
            // Non-fluid quads never borrow a neighbour slot.
            assert_eq!(fluid_face_material(UP, false, 192, sprites), still);
        }
    }

    #[test]
    fn side_faces_follow_the_vanilla_corner_and_height_rules() {
        for (direction, expected_u, expected_top) in VANILLA_SIDE_CORNERS {
            for corner in 0..4u32 {
                let [u, top] = fluid_side_corner(corner, direction);
                assert_eq!(
                    u, expected_u[corner as usize],
                    "direction {direction} corner {corner} u"
                );
                assert_eq!(
                    top > 0.5,
                    expected_top[corner as usize],
                    "direction {direction} corner {corner} top pair"
                );
            }
        }

        // `v` runs from the sprite middle at the cell floor to
        // `(1 - height) * 0.5` at the surface.
        let side_v = |corner: u32, height: f32| {
            let top = fluid_side_corner(corner, NORTH)[1] > 0.5;
            if !top {
                return 0.5;
            }
            // The surface vertex sits at `cell_floor + height`; at exactly
            // `1` it lands on the next integer, where `fract` wraps.
            let y = 3.0 + height;
            let f = y.fract();
            let height = if f <= 0.0 { 1.0 } else { f };
            0.5 * (1.0 - height)
        };
        for height in [0.25f32, 0.5, 0.888_888_9, 1.0] {
            let want = 0.5 * (1.0 - height);
            assert!(
                (side_v(1, height) - want).abs() < 1e-6,
                "height {height}: top vertex v {}, want {want}",
                side_v(1, height)
            );
            assert_eq!(side_v(0, height), 0.5, "height {height}: floor vertex v");
        }
        // An exact integer is the one ambiguous Y, and only a full cell can
        // produce it: a zero-height corner emits no side face at all.
        assert_eq!(side_v(1, 0.0), side_v(1, 1.0));
    }

    #[test]
    fn shader_carries_the_vanilla_liquid_rules() {
        let terrain = COMPOSITE_TERRAIN_WGSL;
        // The rotated `±Y` mapping and the byte-derived angle.
        assert!(terrain.contains("fn fluid_flow_trig(byte: u32) -> vec2<f32>"));
        assert!(terrain.contains("const FLUID_FLOW_SCALE = 6.2831855 / 256.0;"));
        assert!(terrain.contains("0.5 - 0.25 * (s + c) + 0.5 * s * cell.x"));
        assert!(terrain.contains("0.5 + 0.25 * (c - s) - 0.5 * c * cell.x"));
        // Still cells take the whole sprite, flowing ones the rotated half —
        // on the `+Y` face only; the `-Y` face never rotates.
        assert!(terrain.contains("fn fluid_top_flowing(fluid: vec4<f32>, flow: f32) -> bool"));
        assert!(terrain.contains("if !fluid_top_flowing(fluid, flow) {"));
        // The rotated top's mip gradient comes from the unwrapped cell
        // coordinate, not `dpdx` of the `fract`-wrapped sample UV — that is
        // what keeps flowing-fluid block boundaries off the coarsest mip.
        assert!(terrain.contains("fn fluid_top_grad(px: vec2<f32>, py: vec2<f32>, trig: vec2<f32>) -> vec4<f32>"));
        assert!(terrain.contains("let px = dpdx(p);"));
        assert!(terrain.contains("fn atlas_sample_rect_grad("));
        assert!(terrain.contains("fn terrain_atlas_sample("));
        assert!(terrain.contains(
            "atlas_sample_rect_grad(rect, anim, fluid_top_uv(p, fluid.zw), grad.xy, grad.zw)"
        ));
        // The still/flow sprite choice is per quad, so a flowing top borrows
        // the side slot `fluid_face_sprites` fills with the flow sprite.
        assert!(terrain.contains(
            "fn fluid_face_material(state_id: u32, direction: u32, fluid: bool, flow_byte: u32) -> u32"
        ));
        assert!(terrain.contains("if fluid && direction == 1u && flow_byte != 0u {"));
        assert_eq!(
            terrain
                .matches("fluid_face_material(in.state_id, direction, fluid, flow_byte)")
                .count(),
            2,
            "both terrain stages must resolve the fluid sprite per quad"
        );
        // Side faces: half the sprite, and the `u` edge / top pair the packed
        // corner order dictates for each horizontal direction.
        assert!(terrain.contains("fn fluid_side_corner(corner: u32, direction: u32) -> vec2<f32>"));
        assert!(terrain.contains("if direction == 2u || direction == 5u {"));
        assert!(terrain.contains("select(0.0, 0.5, corner >= 2u),"));
        assert!(terrain.contains("select(0.5, 0.0, corner == 1u || corner == 2u),"));
        assert!(terrain.contains("v = 0.5 * (1.0 - select(f, 1.0, f <= 0.0));"));
        // Alpha is the sprite's own texel alpha for fluids and textured
        // translucent blocks (`glass.png`): no synthetic 0.55 constant.
        assert!(terrain.contains(
            "if fluid || (sprite.rect.z > 0.0 && sprite.rect.w > 0.0) {\n        alpha = 1.0;\n    }"
        ));
        assert!(!terrain.contains("select(0.75, 0.95, fluid_kind == 2u)"));
        // Lava short-circuits to the emissive light map texel.
        assert!(terrain.contains("light_uv = world_light_uv(15.0, 15.0);"));
        // The vanilla tier samples the atlas through the animated frame
        // window, so `.mcmeta` ticking reaches water and lava — and both
        // fragment stages route through `terrain_atlas_sample` so the fluid
        // derivative fix cannot be bypassed on one pass.
        assert_eq!(
            terrain
                .matches("terrain_atlas_sample(in.atlas_rect, in.atlas_anim, in.uv, in.fluid, in.fluid_flow)")
                .count(),
            2,
            "both terrain fragment stages must use terrain_atlas_sample"
        );
    }
}

// ---------------------------------------------------------------------------
// W6 MeguNatural root-fix: vanilla pass isolation + f32/f16 single source
// ---------------------------------------------------------------------------

#[cfg(test)]
mod megu_natural_isolation_tests {
    use super::*;

    const F32_ALIAS_FRAGMENT: &str =
        "alias DynLightVec = vec3<f32>;\nalias DynLightScalar = f32;";
    const F16_ALIAS_FRAGMENT: &str =
        "alias DynLightVec = vec3<f16>;\nalias DynLightScalar = f16;";

    /// The f32 and f16 lit modules must stay one source with one swapped
    /// fragment. Any other difference means `lit_fs` and the shadow-sampling
    /// splice can drift apart across capabilities.
    #[test]
    fn f32_and_f16_lit_modules_differ_only_in_the_alias_fragment() {
        assert_eq!(
            lit_wgsl(false).as_ref(),
            COMPOSITE_LIT_WGSL,
            "the baseline branch must be the single f32 source verbatim",
        );
        let f16_source = lit_wgsl_f16();
        let body = f16_source
            .strip_prefix("enable f16;\n")
            .expect("the f16 module is the f32 module plus `enable f16;`");
        assert_eq!(
            body,
            COMPOSITE_LIT_WGSL.replace(F32_ALIAS_FRAGMENT, F16_ALIAS_FRAGMENT),
            "the f16 module may only swap the dyn-light alias fragment",
        );
        // Exactly one alias site, so no stray hand-written vec3<f16> can exist.
        assert_eq!(COMPOSITE_LIT_WGSL.matches(F32_ALIAS_FRAGMENT).count(), 1);
        assert!(!COMPOSITE_LIT_WGSL.contains(F16_ALIAS_FRAGMENT));
    }

    /// MeguNatural's water optics (Fresnel, refraction, reflection) live in the
    /// opt-in water pass. The vanilla terrain and lit passes must not grow one,
    /// or turning the preset off would still shade vanilla water with it.
    #[test]
    fn vanilla_terrain_pass_carries_no_water_optics() {
        for shader in [COMPOSITE_TERRAIN_WGSL, COMPOSITE_LIT_WGSL, DEBUG_LINE_WGSL] {
            for needle in ["fresnel", "Fresnel", "refract", "reflection", "Snell"] {
                assert!(
                    !shader.contains(needle),
                    "`{needle}` belongs to the opt-in water pass, not vanilla terrain",
                );
            }
        }
        // The opt-in water pass is a separate module, so the gate is structural.
        let water = megu_client_mesh::builtin_shadow_wgsl::MEGU_WATER_SURFACE_WGSL;
        assert!(water.contains("fresnel"), "the water pass owns the Fresnel term");
        assert_ne!(water, COMPOSITE_TERRAIN_WGSL);
    }

    /// The world-light decode stays two independent nibbles: a MeguNatural
    /// ambient term must never be able to stand in for the vanilla sky sample.
    #[test]
    fn vanilla_light_decode_keeps_block_and_sky_independent() {
        let word = pack_subworld_light(9, 3);
        assert_eq!(unpack_subworld_light(word), Some((9, 3)));
        assert_eq!(word & 0x00ff, 9 | (3 << 4));
        assert_eq!(
            pack_subworld_light(15, 0) & 0x00ff,
            u32::from(15u8),
            "a torch in a sealed cave keeps block light 15 and sky light 0",
        );
        assert_eq!(unpack_subworld_light(0), None, "an unpacked nibble pair is not a sample");
    }
}

#[cfg(test)]
mod natural_optics_wiring_tests {
    use super::*;
    use megu_client_mesh::builtin_shadow_wgsl::{
        MEGU_ENHANCED_OPTICS_WGSL, VOXEL_POINT_SHADOW_WGSL,
    };

    /// Both world modules must carry the shared optics block byte-for-byte —
    /// the const in `builtin_shadow_wgsl` is the single source, so a drift
    /// between the CPU reference docs and the shader twins fails here.
    #[test]
    fn both_world_modules_carry_the_shared_optics_block() {
        let body = MEGU_ENHANCED_OPTICS_WGSL.trim();
        assert!(
            COMPOSITE_TERRAIN_WGSL.contains(body),
            "terrain module lost the shared optics block"
        );
        assert!(
            COMPOSITE_LIT_WGSL.contains(body),
            "lit module lost the shared optics block"
        );
    }

    /// Every optical call site sits behind the enhanced-tier gate
    /// (`env.tone.x >= 1.0`), the same rung `grade` reads: tier 0 is
    /// vanilla parity and must emit the untouched receive.
    #[test]
    fn optics_calls_are_gated_on_the_enhanced_tier() {
        for (name, src, gated_blocks, calls) in [
            (
                "terrain",
                COMPOSITE_TERRAIN_WGSL,
                2usize,
                &[
                    "color += foliage_backlit_sss(",
                    "= water_wave_normal(",
                    "water_caustics_intensity(",
                    "= wet_surface_specular(",
                    "hemisphere_sky_bounce(",
                ][..],
            ),
            (
                "lit",
                COMPOSITE_LIT_WGSL,
                1usize,
                &[
                    "color += foliage_backlit_sss(",
                    "= wet_surface_specular(",
                    "hemisphere_sky_bounce(",
                ][..],
            ),
        ] {
            assert_eq!(
                src.matches("if (env.tone.x >= 1.0").count(),
                gated_blocks,
                "{name}: optics gate count drifted"
            );
            for call in calls {
                assert!(src.contains(call), "{name}: {call} has no call site");
            }
        }
        // The lit module carries the whole shared block for single-source
        // parity; its water terms stay dormant there (no fluid lane).
        assert!(!COMPOSITE_LIT_WGSL.contains("= water_wave_normal("));
        assert!(!COMPOSITE_LIT_WGSL.contains("water_caustics_intensity(wave_xz"));
        // The voxel-DDA helper stays a standalone library in this wave —
        // no composite module may grow an unbound storage read.
        for src in [COMPOSITE_TERRAIN_WGSL, COMPOSITE_LIT_WGSL] {
            assert!(!src.contains("dda_voxel_shadow_visibility"));
            assert!(!src.contains("voxel_bits"));
        }
        assert!(VOXEL_POINT_SHADOW_WGSL.contains("fn dda_voxel_shadow_visibility"));
        assert!(VOXEL_POINT_SHADOW_WGSL.contains("MAX_STEPS: u32 = 16u"));
    }

    /// Sky light must reach the fragment stage on every receiver that can
    /// grow a sky-gated term: the terrain pair via the `(block, sky)` nibble
    /// attribute, `lit_fs` via the `packed_albedo` flags byte / params2.z
    /// word / `15` env-model default.
    #[test]
    fn sky_light_reaches_every_optics_receiver() {
        assert!(COMPOSITE_TERRAIN_WGSL.contains("@location(10) sky_light: f32"));
        assert!(COMPOSITE_TERRAIN_WGSL.contains("@location(11) sky_light: f32"));
        assert_eq!(
            COMPOSITE_TERRAIN_WGSL
                .matches("out.sky_light = sky_light;")
                .count(),
            2,
            "both terrain vertex stages must forward the sky nibble"
        );
        assert!(COMPOSITE_LIT_WGSL.contains("@location(9) sky_light: f32"));
        assert!(COMPOSITE_LIT_WGSL.contains("out.sky_light = sky_light;"));
        assert!(COMPOSITE_LIT_WGSL.contains("MAT_FLAG_FOLIAGE_BIT: u32 = 4u"));
        // Sealed-cave contract: every sky-gated term bottoms out in a
        // `sky_light <= 0.0` early-out inside the shared block.
        let body = MEGU_ENHANCED_OPTICS_WGSL;
        assert!(body.contains("if (sky_light <= 0.0)"));
    }

    /// The f16 alias swap must still be the *only* f32/f16 difference in
    /// both world modules — the optics block is pure f32 and rides both.
    #[test]
    fn f16_variants_keep_the_optics_block_identical() {
        let terrain_f16 = crate::renderer::terrain_wgsl_f16();
        let lit_f16 = lit_wgsl_f16();
        for (name, f16_src, f32_src) in [
            ("terrain", terrain_f16.as_str(), COMPOSITE_TERRAIN_WGSL),
            ("lit", lit_f16.as_str(), COMPOSITE_LIT_WGSL),
        ] {
            let body = MEGU_ENHANCED_OPTICS_WGSL.trim();
            assert!(
                f16_src.contains(body),
                "{name} f16 twin lost the optics block"
            );
            assert_eq!(
                f16_src.matches(body).count(),
                1,
                "{name} f16 twin duplicated the optics block"
            );
            assert!(f32_src.contains(body));
        }
    }

    #[test]
    fn wet_specular_water_caustics_and_clouds_respect_cave_and_fog_gates() {
        // Both terrain and lit modules gate rain wetness by upward normal and sky light.
        assert!(COMPOSITE_TERRAIN_WGSL.contains("smoothstep(0.7, 1.0, n.y)"));
        assert!(COMPOSITE_TERRAIN_WGSL.contains("smoothstep(12.75, 15.0, in.sky_light)"));
        assert!(COMPOSITE_LIT_WGSL.contains("smoothstep(0.7, 1.0, n.y)"));
        assert!(COMPOSITE_LIT_WGSL.contains("smoothstep(12.75, 15.0, sky_lvl)"));

        // Daytime water caustics are gated by vanilla sky_light_curve and sun elevation.
        assert!(COMPOSITE_TERRAIN_WGSL.contains("fn sky_light_curve(sky_light: f32) -> f32"));
        assert!(
            COMPOSITE_TERRAIN_WGSL.contains("sky_light_curve(in.sky_light) * max(env.sun.y, 0.0)")
        );

        // Clouds skip redundant env.ambient + env.sun shading and dissolve with frame.fog_end.
        assert!(COMPOSITE_LIT_WGSL.contains("if unlit || is_cloud {"));
        assert!(COMPOSITE_LIT_WGSL.contains("max(frame.fog_end * 1.15, 96.0)"));
        assert!(!COMPOSITE_LIT_WGSL.contains("smoothstep(60.0, 96.0, dist_xz)"));
    }
}

// ---------------------------------------------------------------------------
// Packed baked-quad arena: vertex-pulled shaped terrain
// ---------------------------------------------------------------------------
//
// Every baked model face used to reach the device as four 32-byte
// `TerrainVertex` records in a per-section vertex buffer plus six `u32`
// indices in a per-section index buffer: 152 B and two `wgpu::Buffer`
// objects per face. A face is a quad, so both were redundant.
//
// `BakedQuadArena` is one grow-only storage buffer holding compact
// `megu_client_mesh::compact_vertex` records, and `ShapedPackedGpu` mirrors
// the shaped-terrain bank onto it with one stable span per section. The
// shaped pipeline then pulls six corners per record with
// `@builtin(vertex_index)`, so it needs no vertex buffer and no index buffer,
// and a section respan is a `write_buffer` at an offset rather than a buffer
// creation.

/// Vertex-pulling span allocator over a grow-only quad arena.
///
/// The arena owns the record buffer only: group 3 binds it beside the
/// section metadata table, so [`ShapedPackedGpu`] owns the single bind group
/// that pairs the two.
#[derive(Default)]
pub struct BakedQuadArena {
    buffer: Option<wgpu::Buffer>,
    quad_capacity: u32,
    /// Sorted, coalesced `(start_quad, quad_count)` free runs.
    free: Vec<(u32, u32)>,
    /// One past the highest quad ever handed out.
    high_water: u32,
    /// Bytes pushed into `buffer` since it was created.
    uploaded_bytes: u64,
}

impl BakedQuadArena {
    /// Reserve `quads` consecutive records, reusing the first free run that
    /// fits and bumping the high-water mark otherwise.
    pub fn alloc(&mut self, quads: u32) -> u32 {
        if quads == 0 {
            return 0;
        }
        if let Some(index) = self.free.iter().position(|&(_, len)| len >= quads) {
            let (start, len) = self.free[index];
            if len == quads {
                self.free.remove(index);
            } else {
                self.free[index] = (start + quads, len - quads);
            }
            return start;
        }
        let start = self.high_water;
        self.high_water += quads;
        start
    }

    /// Return a span to the free list, coalescing both neighbours so a
    /// section that comes back at the same size reuses its old offset.
    pub fn release(&mut self, start: u32, quads: u32) {
        if quads == 0 {
            return;
        }
        let mut run = (start, quads);
        let mut index = self.free.partition_point(|&(offset, _)| offset < start);
        if let Some(&(next_start, next_len)) = self.free.get(index) {
            if run.0 + run.1 == next_start {
                run.1 += next_len;
                self.free.remove(index);
            }
        }
        if index > 0 {
            let (prev_start, prev_len) = self.free[index - 1];
            if prev_start + prev_len == run.0 {
                run = (prev_start, run.1 + prev_len);
                index -= 1;
                self.free.remove(index);
            }
        }
        if run.0 + run.1 == self.high_water {
            self.high_water = run.0;
        } else {
            self.free.insert(index, run);
        }
    }

    /// Grow the backing buffer until it holds `needed` records, returning
    /// `true` when the buffer was created or re-created. Growing replaces the
    /// buffer, so the caller must repack every span afterwards — and must
    /// rebuild the group-3 bind group, which is what the flag reports.
    pub fn ensure_capacity(&mut self, device: &wgpu::Device, needed: u32) -> bool {
        let needed = needed.max(1);
        if self.buffer.is_some() && self.quad_capacity >= needed {
            return false;
        }
        let capacity = needed.max(64) + needed / 2;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("shaped-baked-quad-arena"),
            size: u64::from(capacity) * PACKED_BAKED_QUAD_BYTES as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.buffer = Some(buffer);
        self.quad_capacity = capacity;
        true
    }

    /// Push `records` at `start_quad`. One `write_buffer` at an offset — no
    /// buffer creation, no per-section index buffer.
    pub fn write(
        &mut self,
        queue: &wgpu::Queue,
        start_quad: u32,
        records: &[[u32; PACKED_BAKED_QUAD_WORDS]],
    ) {
        if records.is_empty() {
            return;
        }
        let Some(buffer) = self.buffer.as_ref() else {
            return;
        };
        queue.write_buffer(
            buffer,
            u64::from(start_quad) * PACKED_BAKED_QUAD_BYTES as u64,
            bytemuck::cast_slice(records),
        );
        self.uploaded_bytes += (records.len() * PACKED_BAKED_QUAD_BYTES) as u64;
    }

    /// The record buffer group 3 binding 0 points at, once the arena has been
    /// sized.
    pub fn buffer(&self) -> Option<&wgpu::Buffer> {
        self.buffer.as_ref()
    }

    /// Record capacity in quads.
    pub fn quad_capacity(&self) -> u32 {
        self.quad_capacity
    }

    /// Bytes uploaded since the buffer was created.
    pub fn uploaded_bytes(&self) -> u64 {
        self.uploaded_bytes
    }

    /// Live free runs, for the allocator's unit tests and diagnostics.
    pub fn free_runs(&self) -> &[(u32, u32)] {
        &self.free
    }

    /// High-water mark in quads.
    pub fn high_water(&self) -> u32 {
        self.high_water
    }
}

// ---------------------------------------------------------------------------
// Shared translucent terrain arena: the GPU-driven glass/water submit
// ---------------------------------------------------------------------------
//
// Translucent terrain was the last per-section terrain lane. Every section with
// water, ice or stained-glass geometry owned its own vertex and index
// `wgpu::Buffer`, its own section uniform, its own `draw_ubo` record and its own
// `draw_indexed` — hundreds of each per frame in an ocean, a river, or a
// stained-glass build.
//
// `TranslucentArena` is the shared destination the opaque region arena and the
// `BakedQuadArena` already use, extended to the one stream whose *order* is
// content: the per-section back-to-front translucent index list. A section owns
// one grow-only span in each of two arenas (vertices in 12-byte
// `CompactVoxelVertex` units, indices in `u32` units), and its section-local
// index stream stays section-local because the draw args pass the span as
// `base_vertex` — so a camera re-sort overwrites the section's own slices in
// place instead of allocating anything.

/// Vertex stride of the translucent arena: the 12-byte `CompactVoxelVertex`
/// record `TERRAIN_VERTEX_LAYOUT` fetches, one byte-compatible unit for the
/// arena's span arithmetic and the shader's `packed_pos`/`state_id` words.
pub const TRANSLUCENT_VERTEX_BYTES: usize = std::mem::size_of::<CompactVoxelVertex>();

/// Bytes one [`TranslucentSectionGpuMeta`] record occupies — the array stride
/// WGSL derives for `array<TranslucentSectionMeta>` (three 16-byte-aligned
/// fields).
pub const TRANSLUCENT_SECTION_META_BYTES: usize = 48;

/// Bytes one [`TranslucentDrawIndexedIndirectArgs`] record occupies — WebGPU's
/// `DrawIndexedIndirectArgs` layout, five tightly packed `u32`/`i32` words.
pub const TRANSLUCENT_INDIRECT_ARGS_BYTES: usize = 20;

/// Floor vertex capacity of [`TranslucentArena`]'s vertex buffer: growth is
/// geometric from here, so the first resident section does not pin a
/// per-section allocation profile.
const TRANSLUCENT_VERTEX_FLOOR_BYTES: u64 = 64 * 1024;

/// Floor index capacity of [`TranslucentArena`]'s index buffer.
const TRANSLUCENT_INDEX_FLOOR_BYTES: u64 = 32 * 1024;

/// One visible translucent section's metadata record in the group-3 table.
///
/// The batch shares one draw uniform and one section binding, so everything
/// that used to reach the shaders through a per-section `SectionUniforms`
/// arrives here instead: the section minimum the camera-relative decode
/// subtracts (exact `i32`, never an absolute `f32`), the chunk fade-in, and the
/// biome tint the synthetic-palette fallback mixes with. Sections are selected
/// by `@builtin(instance_index)`, which the draw args pin to this record's
/// slot.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct TranslucentSectionGpuMeta {
    /// `xyz` = the section's exact integer minimum in blocks
    /// (`coord * 16`) — the same value `SectionUniforms::origin_i` carried, so
    /// the camera-relative decode `origin_i - frame.camera_anchor` stays an
    /// exact integer difference; `w` reserved zero.
    pub origin_block: [i32; 4],
    /// `x` = the chunk fade-in the fragment mixes colour and coverage with;
    /// `y` = the biome tint strength; `zw` reserved zero.
    pub fade_tint: [f32; 4],
    /// `rgb` = the frame's biome tint (the exact `SectionUniforms::biome_tint`
    /// every per-section bind group carried), `a` reserved zero.
    pub biome_tint: [f32; 4],
}

/// One indirect draw record: the section's `index_count` indices starting at
/// its arena index span, one instance, and `first_instance` naming the
/// [`TranslucentSectionGpuMeta`] slot the vertex stage reads.
///
/// Field order and width match WebGPU's `DrawIndexedIndirectArgs` exactly, so
/// the buffer is handed to `multi_draw_indexed_indirect` with no repacking.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct TranslucentDrawIndexedIndirectArgs {
    /// Indices this draw rasterizes.
    pub index_count: u32,
    /// Instances — always `1` for a section.
    pub instance_count: u32,
    /// First index inside the shared index buffer.
    pub first_index: u32,
    /// Added to every fetched index, so a section's index stream stays
    /// section-local.
    pub base_vertex: i32,
    /// Metadata slot (`@builtin(instance_index)`).
    pub first_instance: u32,
}

const _: () = assert!(
    std::mem::size_of::<TranslucentSectionGpuMeta>() == TRANSLUCENT_SECTION_META_BYTES,
    "TranslucentSectionGpuMeta must keep the WGSL array stride"
);
const _: () = assert!(
    std::mem::size_of::<TranslucentDrawIndexedIndirectArgs>() == TRANSLUCENT_INDIRECT_ARGS_BYTES,
    "TranslucentDrawIndexedIndirectArgs must keep the WebGPU DrawIndexedIndirectArgs layout"
);
const _: () = assert!(
    std::mem::align_of::<TranslucentDrawIndexedIndirectArgs>() == 4,
    "indirect args must be four-byte aligned words"
);

/// Coalescing span free-list over a grow-only arena, in caller-chosen units
/// (12-byte vertices or `u32` indices).
///
/// The same first-fit/bump bookkeeping [`BakedQuadArena`] runs, factored out so
/// the translucent arena's two streams cannot drift on coalescing: releasing a
/// span merges it with both neighbours, so a section that comes back at the
/// same size reuses its exact old offset and needs no buffer churn.
#[derive(Default)]
pub struct SpanAllocator {
    /// Sorted, coalesced `(start, unit_count)` free runs.
    free: Vec<(u32, u32)>,
    /// One past the highest unit ever handed out.
    high_water: u32,
}

impl SpanAllocator {
    /// Reserve `units` consecutive units, reusing the first free run that fits
    /// and bumping the high-water mark otherwise.
    pub fn alloc(&mut self, units: u32) -> u32 {
        if units == 0 {
            return 0;
        }
        if let Some(index) = self.free.iter().position(|&(_, len)| len >= units) {
            let (start, len) = self.free[index];
            if len == units {
                self.free.remove(index);
            } else {
                self.free[index] = (start + units, len - units);
            }
            return start;
        }
        let start = self.high_water;
        self.high_water += units;
        start
    }

    /// Return a span, coalescing both neighbours.
    pub fn release(&mut self, start: u32, units: u32) {
        if units == 0 {
            return;
        }
        let mut run = (start, units);
        let mut index = self.free.partition_point(|&(offset, _)| offset < start);
        if let Some(&(next_start, next_len)) = self.free.get(index) {
            if run.0 + run.1 == next_start {
                run.1 += next_len;
                self.free.remove(index);
            }
        }
        if index > 0 {
            let (prev_start, prev_len) = self.free[index - 1];
            if prev_start + prev_len == run.0 {
                run = (prev_start, run.1 + prev_len);
                index -= 1;
                self.free.remove(index);
            }
        }
        self.free.insert(index, run);
    }

    /// Live free runs, for the allocator's unit tests and diagnostics.
    pub fn free_runs(&self) -> &[(u32, u32)] {
        &self.free
    }

    /// High-water mark in units — the prefix a growth copy must preserve.
    pub fn high_water(&self) -> u32 {
        self.high_water
    }
}

/// One section's span in the shared translucent arena.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TranslucentArenaSlot {
    /// First vertex the section owns; the indirect args pass it as
    /// `base_vertex`.
    pub first_vertex: u32,
    /// Vertices reserved for the section (`>= vertex_count`), so a respan of
    /// the same size never touches the free list.
    pub vertex_capacity: u32,
    /// Vertices the section's current geometry uses.
    pub vertex_count: u32,
    /// First `u32` index the section owns.
    pub first_index: u32,
    /// Indices reserved for the section (`>= index_count`).
    pub index_capacity: u32,
    /// Indices the section's current back-to-front order uses.
    pub index_count: u32,
}

/// One visible translucent section staged for the batched submit.
///
/// The renderer resolves culling, the far-to-near order and the chunk fade,
/// then hands the list to [`TranslucentArena::prepare_batches`], which owns the
/// metadata table and the indirect args.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TranslucentSectionDraw {
    /// Section the draw addresses — the metadata record's origin.
    pub coord: SectionCoord,
    /// Chunk fade-in alpha for the section's column.
    pub fade: f32,
    /// First vertex the section owns in the arena.
    pub first_vertex: u32,
    /// First index the section owns in the arena.
    pub first_index: u32,
    /// Indices this draw rasterizes, in the section's sorted order.
    pub index_count: u32,
}

/// The shared translucent terrain arena.
///
/// Steady-state frames allocate nothing: both streams, the metadata table, the
/// indirect args buffer and every staging vec are grow-only, and a camera
/// re-sort rewrites one section's own slices in place.
#[derive(Default)]
pub struct TranslucentArena {
    vertices: Option<wgpu::Buffer>,
    vertex_capacity: u32,
    vertex_spans: SpanAllocator,
    indices: Option<wgpu::Buffer>,
    index_capacity: u32,
    index_spans: SpanAllocator,
    /// One [`TranslucentSectionGpuMeta`] per draw, indexed by
    /// `@builtin(instance_index)`.
    section_meta_buffer: Option<wgpu::Buffer>,
    meta_capacity: usize,
    /// Group 3 = the section metadata table.
    bind_group: Option<wgpu::BindGroup>,
    indirect_buffer: Option<wgpu::Buffer>,
    indirect_capacity: usize,
    slots: CoordMap<SectionCoord, TranslucentArenaSlot>,
    /// Retained per-frame staging: metadata, then the draw args.
    meta_scratch: Vec<TranslucentSectionGpuMeta>,
    indirect_scratch: Vec<TranslucentDrawIndexedIndirectArgs>,
    /// The coords the staged draw args address, in submission order — the
    /// far-to-near order vanilla requires, kept for the order tests and for
    /// diagnostics so a submission never has to be read back to prove it.
    order_scratch: Vec<SectionCoord>,
    /// In-place order rewrites that reused a resident span (test/telemetry).
    in_place_resorts: u64,
    /// Draws a section's span could not name because `base_vertex` is `i32`
    /// and the arena had passed `i32::MAX` vertices. Unreachable on any
    /// device (25 GiB of vertices), so a non-zero value is a defect signal
    /// rather than a silent fallback.
    base_vertex_clamps: u64,
    /// Bytes uploaded into the vertex stream since construction.
    uploaded_vertex_bytes: u64,
    /// Bytes uploaded into the index stream since construction.
    uploaded_index_bytes: u64,
}

impl TranslucentArena {
    /// Empty arena.
    pub fn new() -> Self {
        Self::default()
    }

    /// Resident section's span, if any.
    pub fn slot(&self, coord: SectionCoord) -> Option<&TranslucentArenaSlot> {
        self.slots.get(&coord)
    }

    /// Resident sections.
    pub fn section_count(&self) -> usize {
        self.slots.len()
    }

    /// Vertex capacity in 12-byte records.
    pub fn vertex_capacity(&self) -> usize {
        self.vertex_capacity as usize
    }

    /// Index capacity in `u32` units.
    pub fn index_capacity(&self) -> usize {
        self.index_capacity as usize
    }

    /// In-place order rewrites that reused a resident span.
    pub fn in_place_resorts(&self) -> u64 {
        self.in_place_resorts
    }

    /// Spans the `base_vertex` guard refused (defect signal, expected zero).
    pub fn base_vertex_clamps(&self) -> u64 {
        self.base_vertex_clamps
    }

    /// Bytes uploaded into the vertex stream.
    pub fn uploaded_vertex_bytes(&self) -> u64 {
        self.uploaded_vertex_bytes
    }

    /// Bytes uploaded into the index stream.
    pub fn uploaded_index_bytes(&self) -> u64 {
        self.uploaded_index_bytes
    }

    /// Live vertex free runs (allocator diagnostics).
    pub fn free_vertex_runs(&self) -> &[(u32, u32)] {
        self.vertex_spans.free_runs()
    }

    /// Live index free runs (allocator diagnostics).
    pub fn free_index_runs(&self) -> &[(u32, u32)] {
        self.index_spans.free_runs()
    }

    /// The shared vertex buffer the batched submit binds at slot 0.
    pub fn vertex_buffer(&self) -> Option<&wgpu::Buffer> {
        self.vertices.as_ref()
    }

    /// The shared index buffer the batched submit binds.
    pub fn index_buffer(&self) -> Option<&wgpu::Buffer> {
        self.indices.as_ref()
    }

    /// The group-3 metadata binding, once a batch has been staged.
    pub fn bind_group(&self) -> Option<&wgpu::BindGroup> {
        self.bind_group.as_ref()
    }

    /// The indirect args buffer the batched submit reads.
    pub fn indirect_buffer(&self) -> Option<&wgpu::Buffer> {
        self.indirect_buffer.as_ref()
    }

    /// Draw args staged by the last [`Self::prepare_batches`], far-to-near.
    pub fn draw_args(&self) -> &[TranslucentDrawIndexedIndirectArgs] {
        &self.indirect_scratch
    }

    /// The coords those args address, in submission order.
    pub fn staged_order(&self) -> &[SectionCoord] {
        &self.order_scratch
    }

    /// Drop `coord`'s spans back to both free lists.
    pub fn release(&mut self, coord: SectionCoord) {
        let Some(slot) = self.slots.remove(&coord) else {
            return;
        };
        self.vertex_spans
            .release(slot.first_vertex, slot.vertex_capacity);
        self.index_spans.release(slot.first_index, slot.index_capacity);
    }

    /// Store (or replace) `coord`'s translucent streams.
    ///
    /// `vertices` is the serialized 12-byte `CompactVoxelVertex` stream and
    /// `indices` is the section-local back-to-front index list. A section whose
    /// stream fits its reserved spans keeps its offsets, so a re-upload of an
    /// unchanged mesh is two `write_buffer`s under the same handles; anything
    /// larger frees both spans and takes two fresh ones.
    pub fn insert(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        coord: SectionCoord,
        vertices: &[u8],
        indices: &[u32],
    ) {
        let vertex_count = (vertices.len() / TRANSLUCENT_VERTEX_BYTES) as u32;
        let index_count = indices.len() as u32;
        if index_count == 0 || vertex_count == 0 {
            // No translucent geometry left: the spans go back to the free
            // lists so an ocean that drained releases its arena footprint.
            self.release(coord);
            return;
        }
        let reuse = self.slots.get(&coord).copied().filter(|slot| {
            slot.vertex_capacity >= vertex_count && slot.index_capacity >= index_count
        });
        let slot = match reuse {
            Some(mut slot) => {
                slot.vertex_count = vertex_count;
                slot.index_count = index_count;
                slot
            }
            None => {
                self.release(coord);
                let first_vertex = self.vertex_spans.alloc(vertex_count);
                let first_index = self.index_spans.alloc(index_count);
                TranslucentArenaSlot {
                    first_vertex,
                    vertex_capacity: vertex_count,
                    vertex_count,
                    first_index,
                    index_capacity: index_count,
                    index_count,
                }
            }
        };
        if slot.first_vertex > i32::MAX as u32 {
            // `base_vertex` is `i32`: a span past it cannot be named by an
            // indirect record. Refuse the residency instead of staging an
            // out-of-range draw, and keep the refusal observable.
            self.base_vertex_clamps += 1;
            self.release(coord);
            return;
        }
        let vertex_needed = self.vertex_spans.high_water();
        let index_needed = self.index_spans.high_water();
        self.ensure_vertex_capacity(device, queue, vertex_needed);
        self.ensure_index_capacity(device, queue, index_needed);
        if let Some(buffer) = self.vertices.as_ref() {
            queue.write_buffer(
                buffer,
                u64::from(slot.first_vertex) * TRANSLUCENT_VERTEX_BYTES as u64,
                vertices,
            );
        }
        if let Some(buffer) = self.indices.as_ref() {
            queue.write_buffer(
                buffer,
                u64::from(slot.first_index) * std::mem::size_of::<u32>() as u64,
                bytemuck::cast_slice(indices),
            );
        }
        self.uploaded_vertex_bytes += vertices.len() as u64;
        self.uploaded_index_bytes += std::mem::size_of_val(indices) as u64;
        self.slots.insert(coord, slot);
    }

    /// Rewrite a resident section's streams for a new camera sort order,
    /// in place.
    ///
    /// The translucent order changes both the index list and the vertex order
    /// (each quad owns its four vertices), but never their sizes, so a re-sort
    /// is exactly two `write_buffer`s at the section's existing offsets — no
    /// buffer creation and no free-list churn. Returns `false` when the section
    /// is not arena-resident or its stream sizes moved, which is a re-upload
    /// the caller already knows how to do.
    pub fn resort(
        &mut self,
        queue: &wgpu::Queue,
        coord: SectionCoord,
        vertices: &[u8],
        indices: &[u32],
    ) -> bool {
        let Some(slot) = self.slots.get(&coord).copied() else {
            return false;
        };
        if (vertices.len() / TRANSLUCENT_VERTEX_BYTES) as u32 != slot.vertex_count
            || indices.len() as u32 != slot.index_count
        {
            return false;
        }
        let (Some(vertex_buffer), Some(index_buffer)) =
            (self.vertices.as_ref(), self.indices.as_ref())
        else {
            return false;
        };
        queue.write_buffer(
            vertex_buffer,
            u64::from(slot.first_vertex) * TRANSLUCENT_VERTEX_BYTES as u64,
            vertices,
        );
        queue.write_buffer(
            index_buffer,
            u64::from(slot.first_index) * std::mem::size_of::<u32>() as u64,
            bytemuck::cast_slice(indices),
        );
        self.uploaded_vertex_bytes += vertices.len() as u64;
        self.uploaded_index_bytes += std::mem::size_of_val(indices) as u64;
        self.in_place_resorts += 1;
        true
    }

    /// Geometric capacity for `needed` units: at least the floor, doubling
    /// until it covers the request.
    fn grown_capacity(current: u32, needed: u32, floor: u32) -> u32 {
        let mut capacity = current.max(floor);
        while capacity < needed {
            capacity = capacity.saturating_mul(2);
        }
        capacity
    }

    /// Grow the vertex buffer to cover `needed` vertices, preserving the live
    /// prefix with a buffer-to-buffer copy.
    ///
    /// The arena retains no CPU copy of any section's vertices, so a growth
    /// realloc moves the bytes on the GPU instead of repacking from host
    /// memory — one copy of the live prefix, once per doubling.
    fn ensure_vertex_capacity(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, needed: u32) {
        let floor = (TRANSLUCENT_VERTEX_FLOOR_BYTES / TRANSLUCENT_VERTEX_BYTES as u64) as u32;
        if self.vertices.is_some() && self.vertex_capacity >= needed.max(1) {
            return;
        }
        let capacity = Self::grown_capacity(self.vertex_capacity, needed.max(1), floor.max(1));
        let size = u64::from(capacity) * TRANSLUCENT_VERTEX_BYTES as u64;
        let copy_units = self.vertex_capacity.min(capacity);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("translucent-arena-vertices"),
            size,
            // `COPY_SRC` is what lets a growth realloc move the live prefix on
            // the GPU instead of repacking it from host memory the arena does
            // not keep.
            usage: wgpu::BufferUsages::VERTEX
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        if let Some(old) = self.vertices.as_ref().filter(|_| copy_units > 0) {
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("translucent-arena-vertex-growth"),
            });
            encoder.copy_buffer_to_buffer(
                old,
                0,
                &buffer,
                0,
                u64::from(copy_units) * TRANSLUCENT_VERTEX_BYTES as u64,
            );
            queue.submit(std::iter::once(encoder.finish()));
        }
        self.vertices = Some(buffer);
        self.vertex_capacity = capacity;
    }

    /// Grow the index buffer to cover `needed` indices, preserving the live
    /// prefix the same way.
    fn ensure_index_capacity(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, needed: u32) {
        let index_bytes = std::mem::size_of::<u32>() as u64;
        let floor = (TRANSLUCENT_INDEX_FLOOR_BYTES / index_bytes) as u32;
        if self.indices.is_some() && self.index_capacity >= needed.max(1) {
            return;
        }
        let capacity = Self::grown_capacity(self.index_capacity, needed.max(1), floor.max(1));
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("translucent-arena-indices"),
            size: u64::from(capacity) * index_bytes,
            usage: wgpu::BufferUsages::INDEX
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let copy_units = self.index_capacity.min(capacity);
        if let Some(old) = self.indices.as_ref().filter(|_| copy_units > 0) {
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("translucent-arena-index-growth"),
            });
            encoder.copy_buffer_to_buffer(old, 0, &buffer, 0, u64::from(copy_units) * index_bytes);
            queue.submit(std::iter::once(encoder.finish()));
        }
        self.indices = Some(buffer);
        self.index_capacity = capacity;
    }

    /// Grow the metadata table to `needed` records (at least one, so the
    /// group-3 binding is never empty). Returns `true` when it was created or
    /// replaced — the bind group must be rebuilt then.
    fn ensure_section_meta(&mut self, device: &wgpu::Device, needed: usize) -> bool {
        let needed = needed.max(1);
        if self.section_meta_buffer.is_some() && self.meta_capacity >= needed {
            return false;
        }
        let mut capacity = self.meta_capacity.max(16);
        while capacity < needed {
            capacity = capacity.saturating_mul(2);
        }
        self.section_meta_buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("translucent-arena-section-meta"),
            size: (capacity * TRANSLUCENT_SECTION_META_BYTES) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }));
        self.meta_capacity = capacity;
        true
    }

    /// Grow the indirect args buffer to `needed` records. Returns `true` when
    /// it was created or replaced.
    fn ensure_indirect(&mut self, device: &wgpu::Device, needed: usize) -> bool {
        let needed = needed.max(1);
        if self.indirect_buffer.is_some() && self.indirect_capacity >= needed {
            return false;
        }
        let mut capacity = self.indirect_capacity.max(16);
        while capacity < needed {
            capacity = capacity.saturating_mul(2);
        }
        self.indirect_buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("translucent-arena-indirect-args"),
            size: (capacity * TRANSLUCENT_INDIRECT_ARGS_BYTES) as u64,
            usage: wgpu::BufferUsages::INDIRECT | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }));
        self.indirect_capacity = capacity;
        true
    }

    /// Rebuild the group-3 bind group against the current metadata table.
    fn rebuild_bind_group(&mut self, device: &wgpu::Device, layout: &wgpu::BindGroupLayout) {
        let Some(meta) = self.section_meta_buffer.as_ref() else {
            return;
        };
        self.bind_group = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("translucent-arena-meta"),
            layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: meta.as_entire_binding(),
            }],
        }));
    }

    /// Stage one frame's batch: the metadata table and the indirect args, in
    /// the far-to-near order `staged` arrives in.
    ///
    /// Called before the world render pass opens (buffer growth needs the
    /// device, `queue.write_buffer` needs `&mut self`), so the recording phase
    /// only reads the staged records. Steady frames reuse both buffers and both
    /// staging vecs outright: zero buffer creation, zero per-frame heap
    /// allocation, one upload each.
    ///
    /// Returns the number of draws staged.
    pub fn prepare_batches(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
        staged: &[TranslucentSectionDraw],
        biome_tint: [f32; 3],
        biome_tint_strength: f32,
    ) -> u32 {
        self.meta_scratch.clear();
        self.indirect_scratch.clear();
        self.order_scratch.clear();
        for draw in staged {
            if draw.index_count == 0 {
                continue;
            }
            if draw.first_vertex > i32::MAX as u32 {
                self.base_vertex_clamps += 1;
                continue;
            }
            let slot = self.meta_scratch.len() as u32;
            self.meta_scratch.push(TranslucentSectionGpuMeta {
                origin_block: [draw.coord.0 * 16, draw.coord.1 * 16, draw.coord.2 * 16, 0],
                fade_tint: [draw.fade, biome_tint_strength, 0.0, 0.0],
                biome_tint: [biome_tint[0], biome_tint[1], biome_tint[2], 0.0],
            });
            self.indirect_scratch
                .push(TranslucentDrawIndexedIndirectArgs {
                    index_count: draw.index_count,
                    instance_count: 1,
                    first_index: draw.first_index,
                    base_vertex: draw.first_vertex as i32,
                    first_instance: slot,
                });
            self.order_scratch.push(draw.coord);
        }
        let draws = self.indirect_scratch.len() as u32;
        let meta_resized = self.ensure_section_meta(device, self.meta_scratch.len());
        self.ensure_indirect(device, self.indirect_scratch.len());
        if meta_resized {
            self.rebuild_bind_group(device, layout);
        }
        if let Some(meta) = self.section_meta_buffer.as_ref().filter(|_| draws > 0) {
            queue.write_buffer(meta, 0, bytemuck::cast_slice(&self.meta_scratch));
        }
        if let Some(indirect) = self.indirect_buffer.as_ref().filter(|_| draws > 0) {
            queue.write_buffer(indirect, 0, bytemuck::cast_slice(&self.indirect_scratch));
        }
        draws
    }
}

/// Bytes one [`BakedSectionGpuMeta`] record occupies — the array stride WGSL
/// derives for `array<BakedSectionMeta>` (two `vec4<f32>`, 16-byte aligned).
pub const BAKED_SECTION_META_BYTES: usize = 32;

/// Bytes one [`BakedDrawIndirectArgs`] record occupies — WebGPU's
/// `DrawIndirectArgs` layout, four tightly packed `u32`.
pub const BAKED_INDIRECT_ARGS_BYTES: usize = 16;

/// One shaped-terrain section's metadata record in the group-3 table.
///
/// The batch shares a single draw uniform (identity `model`, `view_proj` as
/// `mvp`, unit fade/alpha), so everything that used to differ per section
/// arrives here instead: where the section sits, how far its chunk has faded
/// in, and its global alpha. Sections are selected by
/// `@builtin(instance_index)`, which the draw args pin to this record's slot.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct BakedSectionGpuMeta {
    /// `xyz` = section world origin (zero when the transform is not a pure
    /// translation and the section carries its own `model` matrix instead);
    /// `w` = the chunk fade-in the fragment stage mixes colour and coverage
    /// with.
    pub origin_fade: [f32; 4],
    /// `x` = the section's global alpha multiplier (`1.0` opaque, `< 1`
    /// translucent); `y` = `1.0` when the section's placement is not a pure
    /// translation, so the vertex stage must transform through the draw
    /// uniform's `model` matrix instead of `origin_fade.xyz` (vanilla shaped
    /// terrain always leaves this `0.0`); `zw` reserved zero.
    pub alpha_pad: [f32; 4],
}

/// One indirect draw record: `entry.quad_count * 6` vertices starting at the
/// section's first arena record, one instance, and `first_instance` naming the
/// [`BakedSectionGpuMeta`] slot the shader reads.
///
/// Field order and width match WebGPU's `DrawIndirectArgs` exactly, so the
/// buffer can be handed to `multi_draw_indirect` without any repacking.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct BakedDrawIndirectArgs {
    /// Vertices this draw rasterizes (six per baked quad).
    pub vertex_count: u32,
    /// Instances — always `1` for a section.
    pub instance_count: u32,
    /// First vertex index; includes the section's arena offset because
    /// `@builtin(vertex_index)` starts at `first_vertex`.
    pub first_vertex: u32,
    /// Metadata slot (`@builtin(instance_index)`).
    pub first_instance: u32,
}

const _: () = assert!(
    std::mem::size_of::<BakedSectionGpuMeta>() == BAKED_SECTION_META_BYTES,
    "BakedSectionGpuMeta must keep the WGSL array stride"
);
const _: () = assert!(
    std::mem::size_of::<BakedDrawIndirectArgs>() == BAKED_INDIRECT_ARGS_BYTES,
    "BakedDrawIndirectArgs must keep the WebGPU DrawIndirectArgs layout"
);
const _: () = assert!(
    std::mem::align_of::<BakedDrawIndirectArgs>() == 4,
    "indirect args must be four-byte aligned u32 fields"
);

/// One visible shaped-terrain section staged for the batched submit.
///
/// The renderer resolves culling and the chunk fade, then hands the list to
/// [`ShapedPackedGpu::prepare_draw_batches`], which owns the translation/
/// rotation split and the opaque/translucent partition.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BakedSectionDraw {
    /// Section placement mirrored from the bank.
    pub transform: SubWorldTransform,
    /// Chunk fade-in alpha for the section's column.
    pub fade: f32,
    /// Global alpha (`1.0` opaque, `< 1` translucent).
    pub alpha: f32,
    /// First record the section owns in the arena.
    pub first_quad: u32,
    /// Records the section draws.
    pub quad_count: u32,
}

impl BakedSectionDraw {
    /// `true` when this section belongs to the translucent phase — the exact
    /// split [`ShapedPackedGpu::prepare_draw_batches`] applies.
    pub fn is_translucent(&self) -> bool {
        self.alpha < 0.999
    }
}

/// What [`ShapedPackedGpu::prepare_draw_batches`] staged for this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BakedBatchPlan {
    /// Opaque/cutout sections, in the indirect buffer's first run.
    pub opaque_count: u32,
    /// Translucent sections, in the run that follows.
    pub alpha_count: u32,
    /// Byte offset of the alpha run inside the indirect buffer (the opaque
    /// run starts at zero, so both live in one contiguous submission).
    pub alpha_offset: u64,
}

impl BakedBatchPlan {
    /// Sections staged across both phases.
    pub fn section_count(&self) -> u32 {
        self.opaque_count + self.alpha_count
    }

    /// `true` when neither phase staged a section.
    pub fn is_empty(&self) -> bool {
        self.opaque_count == 0 && self.alpha_count == 0
    }
}

/// One shaped-terrain section's span in the shared baked-quad arena.
pub struct ShapedPackedEntry {
    /// Stable shaped-terrain id (`SHAPED_TERRAIN_ID_BASE | coord | layer`).
    pub id: u64,
    /// Section the entry's geometry belongs to: culling and chunk fade key
    /// on it.
    pub coord: SectionCoord,
    /// Section transform mirrored from the bank.
    pub transform: SubWorldTransform,
    /// Global alpha (`1.0` opaque, `< 1` translucent) — the same split the
    /// legacy per-section draw used.
    pub alpha: f32,
    /// First record this section owns in the arena.
    pub first_quad: u32,
    /// Records this section draws.
    pub quad_count: u32,
    /// Reserved records (`>= quad_count`); a smaller respan reuses it.
    quad_capacity: u32,
}

/// GPU mirror of the shaped-terrain bank on the packed arena.
///
/// Steady-state frames allocate nothing: the arena, the section-metadata
/// table, the indirect args buffer and every staging vec are grow-only.
#[derive(Default)]
pub struct ShapedPackedGpu {
    entries: BTreeMap<u64, ShapedPackedEntry>,
    arena: BakedQuadArena,
    /// One [`BakedSectionGpuMeta`] per section, indexed by
    /// `@builtin(instance_index)`. Always holds at least one record while the
    /// arena exists, so group-3 binding 1 is never an empty binding.
    section_meta_buffer: Option<wgpu::Buffer>,
    /// Capacity of [`Self::section_meta_buffer`] in records.
    section_meta_cap: usize,
    /// One contiguous `DrawIndirectArgs` buffer: the opaque run first, the
    /// translucent run after it.
    indirect_buffer: Option<wgpu::Buffer>,
    /// Capacity of [`Self::indirect_buffer`] in draw records.
    indirect_cap: usize,
    /// Group 3 = (0) the quad arena, (1) the section metadata table.
    bind_group: Option<wgpu::BindGroup>,
    /// Retained per-frame staging: metadata, then both indirect runs.
    meta_scratch: Vec<BakedSectionGpuMeta>,
    opaque_indirect_scratch: Vec<BakedDrawIndirectArgs>,
    alpha_indirect_scratch: Vec<BakedDrawIndirectArgs>,
    /// Staged positions of sections that could not use the translation fast
    /// path (indices into the slice handed to
    /// [`Self::prepare_draw_batches`]).
    matrix_fallback: Vec<u32>,
    /// Quads whose encoding clamped a coordinate out of the representable
    /// range. A clamp is a visual defect, so it is counted instead of hidden;
    /// vanilla model geometry never triggers one.
    quantize_clamps: u64,
    /// Retained live/stale id scratch for [`Self::sync`], so the doc invariant
    /// above (a steady frame allocates nothing) holds for the removal pass too.
    live_scratch: Vec<u64>,
    stale_scratch: Vec<u64>,
    /// Records packed since construction.
    packed_quads: u64,
    scratch: Vec<[u32; PACKED_BAKED_QUAD_WORDS]>,
}

impl ShapedPackedGpu {
    /// Empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sections resident in the arena (draw order).
    pub fn entries(&self) -> impl Iterator<Item = &ShapedPackedEntry> {
        self.entries.values()
    }

    /// Resident section count.
    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    /// Records every resident section draws.
    pub fn quad_count(&self) -> u32 {
        self.entries.values().map(|entry| entry.quad_count).sum()
    }

    /// Group-3 storage bind group for the packed shaped pipeline: the shared
    /// quad arena plus the section metadata table.
    pub fn bind_group(&self) -> Option<&wgpu::BindGroup> {
        self.bind_group.as_ref()
    }

    /// The indirect args buffer the batched submits read, once staged.
    pub fn indirect_buffer(&self) -> Option<&wgpu::Buffer> {
        self.indirect_buffer.as_ref()
    }

    /// Sections the last [`Self::prepare_draw_batches`] could not fold into
    /// the shared identity-model uniform because their transform is not a
    /// pure translation. Indices address the slice that was staged, so the
    /// caller can rebuild each one's `model` matrix and draw it directly.
    /// Empty for every vanilla shaped section (`shaped_section_transform` is a
    /// pure translation), so this is an observable fallback rather than a
    /// path.
    pub fn matrix_fallback_indices(&self) -> &[u32] {
        &self.matrix_fallback
    }

    /// Opaque/cutout indirect records staged by the last
    /// [`Self::prepare_draw_batches`].
    pub fn opaque_draw_args(&self) -> &[BakedDrawIndirectArgs] {
        &self.opaque_indirect_scratch
    }

    /// Translucent indirect records staged by the last
    /// [`Self::prepare_draw_batches`].
    pub fn alpha_draw_args(&self) -> &[BakedDrawIndirectArgs] {
        &self.alpha_indirect_scratch
    }

    /// Grow the section metadata table to `needed` records (at least one, so
    /// binding 1 is always a valid non-empty binding). Returns `true` when the
    /// buffer was created or replaced.
    fn ensure_section_meta(&mut self, device: &wgpu::Device, needed: usize) -> bool {
        let needed = needed.max(1);
        if self.section_meta_buffer.is_some() && self.section_meta_cap >= needed {
            return false;
        }
        let capacity = needed.max(64) + needed / 2;
        self.section_meta_buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("shaped-baked-section-meta"),
            size: (capacity * BAKED_SECTION_META_BYTES) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }));
        self.section_meta_cap = capacity;
        true
    }

    /// Grow the indirect args buffer to `needed` records. Returns `true` when
    /// the buffer was created or replaced.
    fn ensure_indirect(&mut self, device: &wgpu::Device, needed: usize) -> bool {
        let needed = needed.max(1);
        if self.indirect_buffer.is_some() && self.indirect_cap >= needed {
            return false;
        }
        let capacity = needed.max(64) + needed / 2;
        self.indirect_buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("shaped-baked-indirect-args"),
            size: (capacity * BAKED_INDIRECT_ARGS_BYTES) as u64,
            usage: wgpu::BufferUsages::INDIRECT | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }));
        self.indirect_cap = capacity;
        true
    }

    /// Rebuild the group-3 bind group against the current arena and metadata
    /// buffers. A no-op until both exist.
    fn rebuild_bind_group(&mut self, device: &wgpu::Device, layout: &wgpu::BindGroupLayout) {
        let (Some(quads), Some(meta)) = (self.arena.buffer(), self.section_meta_buffer.as_ref())
        else {
            return;
        };
        self.bind_group = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shaped-baked-quad-arena"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: quads.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: meta.as_entire_binding(),
                },
            ],
        }));
    }

    /// Stage this frame's visible sections into the metadata table and the
    /// indirect args buffer and upload both.
    ///
    /// Called before the world render pass opens (buffer growth needs the
    /// device and `queue.write_buffer` needs `&mut self`), so the recording
    /// phase only reads the staged records. Steady frames reuse the retained
    /// staging vecs, the metadata table and the args buffer outright: zero
    /// buffer creation, zero per-frame heap allocation, one upload per run.
    ///
    /// A section whose transform is not a pure translation cannot use the
    /// shared identity-model uniform; it still gets a metadata slot (with no
    /// origin) and is reported through [`Self::matrix_fallback_indices`] so
    /// the caller draws it with its own matrix.
    pub fn prepare_draw_batches(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
        visible: &[BakedSectionDraw],
    ) -> BakedBatchPlan {
        self.meta_scratch.clear();
        self.opaque_indirect_scratch.clear();
        self.alpha_indirect_scratch.clear();
        self.matrix_fallback.clear();
        for (index, section) in visible.iter().enumerate() {
            // The metadata slot is the section's position in the staged slice,
            // so a fallback draw can address both its own metadata (fade,
            // alpha) and its own transform without a second index.
            let translated = section.transform.is_pure_translation();
            let origin = if translated {
                section.transform.position
            } else {
                [0.0; 3]
            };
            self.meta_scratch.push(BakedSectionGpuMeta {
                origin_fade: [origin[0], origin[1], origin[2], section.fade],
                // `alpha_pad.y` selects the transform source: `0.0` folds the
                // pure translation above, `1.0` tells the vertex stage to
                // apply the draw uniform's `model` matrix instead.
                alpha_pad: [
                    section.alpha,
                    if translated { 0.0 } else { 1.0 },
                    0.0,
                    0.0,
                ],
            });
            if section.quad_count == 0 {
                continue;
            }
            if !translated {
                self.matrix_fallback.push(index as u32);
                continue;
            }
            let args = BakedDrawIndirectArgs {
                vertex_count: section.quad_count * 6,
                instance_count: 1,
                first_vertex: section.first_quad * 6,
                first_instance: index as u32,
            };
            if section.is_translucent() {
                self.alpha_indirect_scratch.push(args);
            } else {
                self.opaque_indirect_scratch.push(args);
            }
        }
        let plan = BakedBatchPlan {
            opaque_count: self.opaque_indirect_scratch.len() as u32,
            alpha_count: self.alpha_indirect_scratch.len() as u32,
            alpha_offset: self.opaque_indirect_scratch.len() as u64
                * BAKED_INDIRECT_ARGS_BYTES as u64,
        };
        if !self.meta_scratch.is_empty() {
            let meta_resized = self.ensure_section_meta(device, self.meta_scratch.len());
            let indirect_needed =
                self.opaque_indirect_scratch.len() + self.alpha_indirect_scratch.len();
            let indirect_resized = self.ensure_indirect(device, indirect_needed);
            if meta_resized || indirect_resized {
                self.rebuild_bind_group(device, layout);
            }
            let Some(meta) = self.section_meta_buffer.as_ref() else {
                return plan;
            };
            queue.write_buffer(meta, 0, bytemuck::cast_slice(&self.meta_scratch));
            if let Some(indirect) = self.indirect_buffer.as_ref() {
                if !self.opaque_indirect_scratch.is_empty() {
                    queue.write_buffer(
                        indirect,
                        0,
                        bytemuck::cast_slice(&self.opaque_indirect_scratch),
                    );
                }
                if !self.alpha_indirect_scratch.is_empty() {
                    queue.write_buffer(
                        indirect,
                        plan.alpha_offset,
                        bytemuck::cast_slice(&self.alpha_indirect_scratch),
                    );
                }
            }
        }
        plan
    }

    /// Quads whose encoding clamped a coordinate (always `0` for vanilla
    /// model geometry).
    pub fn quantize_clamps(&self) -> u64 {
        self.quantize_clamps
    }

    /// Records packed since construction.
    pub fn packed_quads(&self) -> u64 {
        self.packed_quads
    }

    /// Bytes uploaded into the arena.
    pub fn arena_uploaded_bytes(&self) -> u64 {
        self.arena.uploaded_bytes()
    }

    /// Arena capacity in records.
    pub fn arena_capacity_quads(&self) -> u32 {
        self.arena.quad_capacity()
    }

    /// Mirror `bank` onto the arena: reserve a span for every new section,
    /// repack only the sections whose geometry changed, and release the spans
    /// of removed sections.
    pub fn sync(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
        bank: &mut SubWorldRenderBank,
    ) {
        // Both live-id lists and the stale list are retained: this runs once
        // per composed frame, and a steady frame must touch no allocator.
        self.live_scratch.clear();
        self.live_scratch
            .extend(bank.entries().map(|entry| entry.id));
        self.live_scratch.sort_unstable();
        self.live_scratch.dedup();
        self.stale_scratch.clear();
        let live = &self.live_scratch;
        self.stale_scratch.extend(
            self.entries
                .keys()
                .copied()
                .filter(|id| live.binary_search(id).is_err()),
        );
        for index in 0..self.stale_scratch.len() {
            let id = self.stale_scratch[index];
            if let Some(entry) = self.entries.remove(&id) {
                self.arena.release(entry.first_quad, entry.quad_capacity);
            }
        }
        for (_, source) in bank.keyed_entries() {
            let quads = shaped_quad_count(source);
            if let Some(target) = self.entries.get_mut(&source.id) {
                if quads > target.quad_capacity {
                    self.arena.release(target.first_quad, target.quad_capacity);
                    target.first_quad = self.arena.alloc(quads);
                    target.quad_capacity = quads;
                }
                continue;
            }
            let first_quad = self.arena.alloc(quads);
            self.entries.insert(
                source.id,
                ShapedPackedEntry {
                    id: source.id,
                    coord: shaped_coord(source.transform),
                    transform: source.transform,
                    alpha: source.alpha,
                    first_quad,
                    // Start at 0 so a brand-new non-empty section always packs
                    // into its freshly allocated span even if `source.dirty`
                    // was cleared upstream.
                    quad_count: 0,
                    quad_capacity: quads,
                },
            );
        }
        // Size the arena from the post-alloc high-water mark so every new and
        // grown span is guaranteed in bounds before any `queue.write_buffer`.
        let needed = self.arena.high_water().max(1);
        let recreated = self.arena.ensure_capacity(device, needed);
        // Group 3 pairs the arena with the metadata table, so binding 1 must
        // exist before the bind group can be built — and the bind group must
        // be rebuilt whenever either buffer is replaced.
        let meta_created = self.ensure_section_meta(device, 1);
        if recreated || meta_created {
            self.rebuild_bind_group(device, layout);
        }

        let mut scratch = std::mem::take(&mut self.scratch);
        for (_, source) in bank.keyed_entries_mut() {
            let quads = shaped_quad_count(source);
            let Some(target) = self.entries.get_mut(&source.id) else {
                continue;
            };
            target.coord = shaped_coord(source.transform);
            target.transform = source.transform;
            target.alpha = source.alpha;
            let repack = source.dirty || recreated || quads != target.quad_count;
            source.dirty = false;
            if !repack {
                continue;
            }
            scratch.clear();
            pack_shaped_quads(&source.vertices, &mut scratch, &mut self.quantize_clamps);
            self.arena.write(queue, target.first_quad, &scratch);
            target.quad_count = quads;
            self.packed_quads += u64::from(quads);
        }
        self.scratch = scratch;
    }
}

/// Records one shaped entry's vertex stream holds (`4` vertices per quad).
fn shaped_quad_count(entry: &SubWorldRenderEntry) -> u32 {
    (entry.vertices.len() / 4) as u32
}

/// Section coordinate a shaped entry's transform encodes.
fn shaped_coord(transform: SubWorldTransform) -> SectionCoord {
    let edge = EDGE as f32;
    SectionCoord(
        (transform.position[0] / edge).floor() as i32,
        (transform.position[1] / edge).floor() as i32,
        (transform.position[2] / edge).floor() as i32,
    )
}

/// Pack a shaped entry's `TerrainVertex` stream into arena records.
///
/// The four vertices of one quad carry the same `atlas_index` and
/// `packed_normal`, per-corner albedo `unorm8x3`, and the per-corner
/// `(block, sky)` light byte the shaped lane already spends `packed_albedo`'s
/// flags byte on — so the record preserves vertex colour, the vanilla
/// `AO`/shade product and the raw `UV2` pair bit-for-bit.
fn pack_shaped_quads(
    vertices: &[TerrainVertex],
    out: &mut Vec<[u32; PACKED_BAKED_QUAD_WORDS]>,
    clamps: &mut u64,
) {
    for corners in vertices.as_chunks::<4>().0 {
        let input = BakedQuadInput {
            sprite_and_flags: corners[0].atlas_index,
            packed_normal: corners[0].packed_normal,
            positions: std::array::from_fn(|corner| corners[corner].position),
            uvs: std::array::from_fn(|corner| corners[corner].uv),
            albedo_rgb: std::array::from_fn(|corner| corners[corner].packed_albedo & 0x00ff_ffff),
            light: std::array::from_fn(|corner| (corners[corner].packed_albedo >> 24) as u8),
        };
        let packed = pack_baked_quad(&input);
        if packed.clamped {
            *clamps += 1;
        }
        out.push(packed.record);
    }
}
