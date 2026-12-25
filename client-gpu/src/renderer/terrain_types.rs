// SPDX-License-Identifier: LGPL-3.0-or-later
//! Terrain vertex formats, terrain/water pipelines, the LOD terrain pass,
//! and entity nameplates.

use super::*;

/// Outcome of offering a Megu native WGSL pack to the real `wgpu::Device`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShaderpackAttempt {
    /// At least one pack pass became a usable terrain pipeline.
    Active {
        /// Pass that replaced the built-in terrain pipeline.
        terrain_pass: String,
        /// Total WGSL modules the device accepted.
        modules_compiled: usize,
    },
    /// Built-in pipeline kept; `notice` explains why (compatibility,
    /// structural validation, or a device rejection).
    Fallback { notice: String },
}

/// Pipelines an external `MeguWgslPack` `gbuffers_subworld`/
/// `gbuffers_entities`-style pass supplies for Create sub-worlds,
/// kinetic parts and entities — built against
/// [`CompositeGpu::pack_lit_layout`] so the module reads the exact
/// frame/draw/environment(+atlas)/shadow-receiver uniforms the built-in
/// `COMPOSITE_LIT_WGSL` draws see. Every slot is independently
/// optional: whichever pipeline the device rejected keeps its built-in
/// counterpart (`gpu.lit_pipeline`/`gpu.instanced_pipeline`/
/// `gpu.lit_alpha_pipeline`, or `shadow.lit_color`/
/// `shadow.instanced_color`/`shadow.lit_alpha_color` while cascades are
/// active). `needs_shadow` records that the module declared group-3
/// bindings — such pipelines only draw on shadow-active frames, since a
/// shadow-free frame never binds the receiver group.
pub(super) struct PackSubworldGpu {
    /// Pass that produced the module (`gbuffers_subworld`, ...).
    pub(super) pass_name: String,
    /// `TerrainVertex` draws (opaque sub-worlds, entities/BER).
    pub(super) lit: Option<wgpu::RenderPipeline>,
    /// Alpha-blended `TerrainVertex` draws (translucent sub-worlds,
    /// particles).
    pub(super) lit_alpha: Option<wgpu::RenderPipeline>,
    /// Shared-template instanced draws (cogwheels, water wheels,
    /// shafts).
    pub(super) instanced: Option<wgpu::RenderPipeline>,
    /// Module binds `@group(3)` — draw only while the shadow receiver
    /// bind group is live.
    pub(super) needs_shadow: bool,
}

/// `gbuffers_*` program names a [`MeguWgslPack`] may dedicate to
/// sub-worlds, kinetic parts and entities. The first Naga-clean pass the
/// device accepts replaces the matching built-in lit pipelines; these
/// names are excluded from terrain candidacy since they shade a
/// different geometry class.
pub(super) const PACK_SUBWORLD_PASS_NAMES: &[&str] = &[
    "gbuffers_subworld",
    "gbuffers_contraption",
    "gbuffers_entities",
    "gbuffers_block",
];

/// Per-uploaded-scene GPU buffers.
pub(super) struct TerrainBuffers {
    pub(super) opaque_vertices: wgpu::Buffer,
    pub(super) opaque_indices: wgpu::Buffer,
    pub(super) opaque_index_count: u32,
    pub(super) translucent_vertices: wgpu::Buffer,
    pub(super) translucent_indices: wgpu::Buffer,
    pub(super) translucent_index_count: u32,
    /// Cutout-quad indices into `opaque_vertices` (shadow-pass only).
    pub(super) cutout_indices: wgpu::Buffer,
    pub(super) cutout_index_count: u32,
    /// Decoded `MEGU_WATER_SURFACE_WGSL` stream (world pos + depth hint).
    pub(super) water_vertices: wgpu::Buffer,
    pub(super) water_indices: wgpu::Buffer,
    pub(super) water_index_count: u32,
}

/// Decoded water-surface vertex for `MEGU_WATER_SURFACE_WGSL`
/// (world blocks, a depth hint in `0..=1`, and packed biome RGB).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WaterVertex {
    /// World-space position in blocks.
    pub position: [f32; 3],
    /// Inverted packed skylight `0.0..=1.0`, used as a shallow/deep color
    /// proxy. This is not physical water depth or scene depth.
    pub depth_hint: f32,
    /// Biome water color in sRGB (0xRRGGBB).
    pub tint: u32,
}

// bytemuck Pod/Zeroable for direct buffer upload.
unsafe impl bytemuck::Pod for WaterVertex {}

unsafe impl bytemuck::Zeroable for WaterVertex {}

/// Vanilla `LiquidBlockRenderer.a`'s `0.001F` fluid face inset: every fluid
/// face is pulled back along its outward normal so it never shares a plane
/// with an adjacent solid block face (matching `terrain_vs`/`terrain_translucent_vs`).
pub(super) const WATER_FACE_INSET: f32 = 0.001;

pub(super) fn decode_water_vertex(vertex: &PackedVertex, origin_blocks: [f32; 3]) -> WaterVertex {
    let local = decode_packed_local(vertex.position);
    // Match `face_normal(direction)` in `COMPOSITE_TERRAIN_WGSL`:
    // 0 = -Y, 1 = +Y, 2 = -Z, 3 = +Z, 4 = -X, 5 = +X.
    let normal = match vertex.attributes & 0x7 {
        0 => [0.0, -1.0, 0.0],
        1 => [0.0, 1.0, 0.0],
        2 => [0.0, 0.0, -1.0],
        3 => [0.0, 0.0, 1.0],
        4 => [-1.0, 0.0, 0.0],
        _ => [1.0, 0.0, 0.0],
    };
    // Open water reads 15, shaded water dims. This is a depth proxy
    // because the water pass does not bind the scene depth texture.
    let sky_light = ((vertex.attributes >> 9) & 0xf) as f32 / 15.0;
    WaterVertex {
        position: std::array::from_fn(|axis| {
            origin_blocks[axis] + local[axis] - normal[axis] * WATER_FACE_INSET
        }),
        depth_hint: 1.0 - sky_light,
        tint: vertex.tint,
    }
}

/// World-space vertex for `MEGU_TERRAIN_LIT_WGSL`: position, normal,
/// albedo and the packed light word (`block_light` bits 5..8,
/// `sky_light` bits 9..12 — the shader decodes both).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LitTerrainVertex {
    /// World-space position in blocks.
    pub position: [f32; 3],
    /// Unit outward normal.
    pub normal: [f32; 3],
    /// Linear-ish albedo `0.0..=1.0` per channel.
    pub albedo: [f32; 3],
    /// `PackedVertex::attributes`-compatible light word.
    pub light_attr: u32,
}

// bytemuck Pod/Zeroable for direct buffer upload.
unsafe impl bytemuck::Pod for LitTerrainVertex {}

unsafe impl bytemuck::Zeroable for LitTerrainVertex {}

/// World-space stained-glass caster for
/// `MEGU_STAINED_GLASS_SHADOW_COLOR_WGSL` (`@location(1)` carries the
/// vanilla `DyeColor` index `0..=15`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StainedCasterVertex {
    /// World-space position in blocks.
    pub position: [f32; 3],
    /// Vanilla dye index `0..=15` (white .. black).
    pub color_idx: u32,
}

// bytemuck Pod/Zeroable for direct buffer upload.
unsafe impl bytemuck::Pod for StainedCasterVertex {}

unsafe impl bytemuck::Zeroable for StainedCasterVertex {}

/// GPU mirror of [`megu_client_mesh::lod::LodVertex`].
///
/// The mesh crate is dependency-free by contract (no `bytemuck`), so it cannot
/// carry `Pod`. This crate mirrors the two-array layout, proves it with
/// [`LOD_TERRAIN_VERTEX_BYTES`], and converts on upload.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct LodTerrainVertex {
    /// World-space position in blocks.
    pub position: [f32; 3],
    /// sRGB RGBA the builder already shaded (vanilla face diffuse × the packed
    /// light ramp). The vertex shader converts it to linear before the fog
    /// blend, matching the linear `fog_color` the frame UBO carries.
    pub color: [f32; 4],
}

/// Bytes one [`LodTerrainVertex`] occupies. Equals
/// `size_of::<megu_client_mesh::lod::LodVertex>()` — a 12-byte position
/// followed by a 16-byte color, no interior padding — which is what makes the
/// field-by-field conversion in `LodTerrainPass::upload` lossless.
pub const LOD_TERRAIN_VERTEX_BYTES: usize = std::mem::size_of::<LodTerrainVertex>();

/// `Float32x3` position at offset 0 plus `Float32x4` shaded color at offset 12.
pub const LOD_TERRAIN_VERTEX_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: LOD_TERRAIN_VERTEX_BYTES as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &[
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x3,
            offset: 0,
            shader_location: 0,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x4,
            offset: 12,
            shader_location: 1,
        },
    ],
};

/// Distant-horizon LOD terrain: one shaded-RGBA stream, faded into the frame's
/// own `FogRenderer` horizon.
///
/// `group(0)` is the shared [`FrameUniforms`] layout every world pipeline
/// binds, so this pass reads the frame UBO's `view_proj_rel`/`camera_pos`
/// (camera-relative clip, millimetric at any world coordinate) and the
/// **linear** `fog_color`/`fog_start`/`fog_end` the full-detail terrain fogs
/// with. The ramp measures the `Cylindrical` metric `fog.glsl` uses and
/// smoothsteps over it, so the far ring dissolves into the horizon instead of
/// ending on a hard `fog_end` edge.
pub const LOD_TERRAIN_WGSL: &str = r#"
// Composed-pass distant terrain: pre-lit vertex stream + vanilla fog blend.
struct FrameUniforms {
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
    view_proj_rel: mat4x4<f32>,
};

@group(0) @binding(0) var<uniform> frame: FrameUniforms;

struct LodVertex {
    @location(0) position: vec3<f32>,
    @location(1) color: vec4<f32>,
};

struct LodFragment {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) world_pos: vec3<f32>,
    @location(2) relative: vec3<f32>,
    @location(3) fog: f32,
};

// sRGB -> linear: the shader twin of the CPU `srgb_rgb_to_linear` the frame
// UBO applies to `fog_color`. The mesh crate shades in sRGB (the space vanilla
// stores block and biome colours in), so the blend runs in linear light.
fn lod_srgb_to_linear(srgb: vec3<f32>) -> vec3<f32> {
    let low = srgb / 12.92;
    let high = pow((srgb + 0.055) / 1.055, vec3<f32>(2.4));
    return select(high, low, srgb <= vec3<f32>(0.04045));
}

// `FogShape.CYLINDRICAL`: air/terrain fog measures the horizontal
// eye-to-fragment distance, the same metric `fog.glsl`'s terrain branch uses,
// with a subtle distant aerial-perspective haze before the main fog edge.
fn lod_fog_factor(relative: vec3<f32>) -> f32 {
    let horiz = length(relative.xz);
    let span = max(frame.fog_end - frame.fog_start, 1.0e-3);
    let linear = clamp((horiz - frame.fog_start) / span, 0.0, 1.0);
    let smooth_fog = linear * linear * (3.0 - 2.0 * linear);
    let aerial = clamp((horiz - frame.fog_start * 0.45) / max(frame.fog_end, 64.0), 0.0, 1.0) * 0.16;
    return clamp(max(smooth_fog, aerial), 0.0, 1.0);
}

// Deterministic integer hash for Distant-Horizons-style per-block micro-grain,
// breaking up flat untextured planes into crisp voxel texture.
fn lod_voxel_noise(cell: vec3<f32>) -> f32 {
    let p = fract(cell * vec3<f32>(0.1031, 0.1030, 0.0973));
    let p2 = p + vec3<f32>(dot(p, p.yzx + vec3<f32>(33.33)));
    return fract((p2.x + p2.y) * p2.z) * 2.0 - 1.0;
}

@vertex
fn lod_terrain_vs(vertex: LodVertex) -> LodFragment {
    var out: LodFragment;
    let relative = vertex.position - frame.camera_pos;
    out.clip = frame.view_proj_rel * vec4<f32>(relative, 1.0);
    out.color = vertex.color;
    out.world_pos = vertex.position;
    out.relative = relative;
    out.fog = lod_fog_factor(relative);
    return out;
}

@fragment
fn lod_terrain_fs(fragment: LodFragment) -> @location(0) vec4<f32> {
    // Reconstruct geometric face normal in world space with zero extra vertex
    // attributes; flip toward the eye because the pass is double-sided.
    let dpx = dpdx(fragment.relative);
    let dpy = dpdy(fragment.relative);
    let cross_n = cross(dpx, dpy);
    let n_len = length(cross_n);
    var n = select(vec3<f32>(0.0, 1.0, 0.0), cross_n / max(n_len, 1.0e-6), n_len > 1.0e-6);
    if dot(n, -fragment.relative) < 0.0 {
        n = -n;
    }

    // Distance-attenuated voxel micro-grain (±4.5% near the LOD border, fading
    // out smoothly past ~450 blocks to avoid far-horizon shimmer).
    let horiz_dist = length(fragment.relative.xz);
    let grain_fade = 1.0 - smoothstep(140.0, 520.0, horiz_dist);
    let voxel = floor(fragment.world_pos - n * 0.01);
    let grain = 1.0 + lod_voxel_noise(voxel) * 0.048 * grain_fade;

    // Gentle directional sun/sky separation: warm sunlit slopes, cool sky fill
    // on tops, crisper ridge contrast than flat diffuse alone.
    let sun_dir = normalize(vec3<f32>(0.42, 0.82, 0.39));
    let sun_lift = 0.96 + 0.08 * max(dot(n, sun_dir), 0.0);
    let sky_tint = mix(vec3<f32>(0.97, 0.98, 1.02), vec3<f32>(1.01, 1.00, 0.98), max(n.y, 0.0));

    let shaded_srgb = clamp(fragment.color.rgb * grain * sun_lift * sky_tint, vec3<f32>(0.0), vec3<f32>(1.0));
    let albedo = lod_srgb_to_linear(shaded_srgb);
    return vec4<f32>(mix(albedo, frame.fog_color, fragment.fog), fragment.color.a);
}
"#;

/// Self-contained far-terrain draw: the grow-only vertex/index stream plus the
/// pipeline [`LOD_TERRAIN_WGSL`] needs.
///
/// Built lazily by [`GpuRenderer::stage_lod_mesh`] on the first non-empty ring
/// and never torn down. A frame that stages nothing keeps `index_count` at `0`
/// and records no draw at all, so `LodMode::Off` costs zero allocations in this
/// pass — no buffer, no pipeline, no draw call.
pub(super) struct LodTerrainPass {
    pub(super) pipeline: wgpu::RenderPipeline,
    pub(super) vertex_buffer: Option<wgpu::Buffer>,
    pub(super) vertex_capacity: u64,
    pub(super) index_buffer: Option<wgpu::Buffer>,
    pub(super) index_capacity: u64,
    pub(super) index_count: u32,
    /// Retained `LodVertex` → [`LodTerrainVertex`] conversion scratch, so
    /// re-staging an identical ring allocates nothing.
    pub(super) vertex_scratch: Vec<LodTerrainVertex>,
}

impl LodTerrainPass {
    pub(in crate::renderer) fn new(
        device: &wgpu::Device,
        frame_layout: &wgpu::BindGroupLayout,
        target_format: wgpu::TextureFormat,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("lod-terrain"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(LOD_TERRAIN_WGSL)),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("lod-terrain-pipeline-layout"),
            bind_group_layouts: &[Some(frame_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("lod-terrain"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("lod_terrain_vs"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[Some(LOD_TERRAIN_VERTEX_LAYOUT)],
            },
            // The builder emits vanilla quad winding, but one dropped back face
            // at the horizon is a hole in the silhouette, so the distant pass
            // stays double-sided: depth, not culling, is its gate.
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..wgpu::PrimitiveState::default()
            },
            // The distant ring is a stand-in for terrain that does not exist
            // yet, so it must never beat geometry that does. A strict `<`
            // comparison loses every coplanar contest to the opaque terrain
            // pass, and the positive bias pushes what survives a little
            // further back in depth — a real leaf, grass or water surface
            // still wins, and the `y + 1.0` LOD plate cannot occlude the
            // `y + 0.875` water surface it overlaps. Depth is still written so
            // the translucent/water passes test against the LOD surface.
            depth_stencil: Some(lod_terrain_depth_stencil()),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("lod_terrain_fs"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: pipeline_cache,
        });
        Self {
            pipeline,
            vertex_buffer: None,
            vertex_capacity: 0,
            index_buffer: None,
            index_capacity: 0,
            index_count: 0,
            vertex_scratch: Vec::new(),
        }
    }

    /// Grow-only upload: each buffer reaches the next power of two above the
    /// staged size and keeps that allocation, so a camera-driven LOD ring
    /// rebuild never re-creates a GPU buffer.
    pub(in crate::renderer) fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        vertices: &[megu_client_mesh::lod::LodVertex],
        indices: &[u32],
    ) {
        if vertices.is_empty() || indices.is_empty() {
            self.index_count = 0;
            return;
        }
        self.vertex_scratch.clear();
        self.vertex_scratch
            .extend(vertices.iter().map(|vertex| LodTerrainVertex {
                position: vertex.position,
                color: vertex.color,
            }));
        let vertex_bytes: &[u8] = bytemuck::cast_slice(&self.vertex_scratch);
        let needed = vertex_bytes.len() as u64;
        if needed > self.vertex_capacity {
            self.vertex_capacity = needed.next_power_of_two();
            self.vertex_buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("lod-terrain-vertices"),
                size: self.vertex_capacity,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        if let Some(buffer) = self.vertex_buffer.as_ref() {
            queue.write_buffer(buffer, 0, vertex_bytes);
        }
        let index_bytes: &[u8] = bytemuck::cast_slice(indices);
        let needed = index_bytes.len() as u64;
        if needed > self.index_capacity {
            self.index_capacity = needed.next_power_of_two();
            self.index_buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("lod-terrain-indices"),
                size: self.index_capacity,
                usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        if let Some(buffer) = self.index_buffer.as_ref() {
            queue.write_buffer(buffer, 0, index_bytes);
        }
        self.index_count = indices.len().min(u32::MAX as usize) as u32;
    }

    /// Record the single far-terrain draw. `group(0)` must already be the
    /// shared frame bind group.
    pub(in crate::renderer) fn record(&self, pass: &mut wgpu::RenderPass<'_>) {
        let (Some(vertices), Some(indices)) =
            (self.vertex_buffer.as_ref(), self.index_buffer.as_ref())
        else {
            return;
        };
        pass.set_pipeline(&self.pipeline);
        pass.set_vertex_buffer(0, vertices.slice(..));
        pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..self.index_count, 0, 0..1);
    }
}

/// `EntityRenderer.renderNameTag`'s `poseStack.scale(0.025F, -0.025F, 0.025F)`
/// (`gki`, `protected void a(T, wz, fbi, gez, int, float)`, offsets 120-128):
/// one font pixel is `0.025` blocks, and the negative `y` is what flips the
/// font's downward text space into world-up.
pub const VANILLA_NAME_TAG_SCALE: f32 = 0.025;

/// The same method's early-out: `this.entityRenderDispatcher.distanceToSqr(
/// entity)` above `4096.0` (`dcmpg` on offsets 10-19) draws no name tag, i.e.
/// 64 blocks. Note the value is the **squared** distance.
pub const VANILLA_NAME_TAG_DISTANCE_SQR: f64 = 4096.0;

/// `Font.LINE_HEIGHT` — the plate and the glyph run are nine pixels tall.
pub const VANILLA_NAME_TAG_LINE_HEIGHT_PX: f32 = 9.0;

/// `(int)(Minecraft.getInstance().options.getBackgroundOpacity(0.25F) * 255.0F)
/// << 24` (offsets 140-164). `getBackgroundOpacity(0.25F)` returns `0.25F`
/// while `minecraftTextBackgroundOpacity` is on (its default), and `f2i`
/// truncates `63.75` to `63`, so the plate is `0x3F000000` — **not** the
/// `0x40000000` the audit report rounded to.
pub const VANILLA_NAME_TAG_BACKGROUND_ARGB: u32 = 0x3F00_0000;

/// The first (see-through) pass' colour word, `ldc_w 553648127` (offset 192):
/// white at alpha `0x20` = 12.5 %.
pub const VANILLA_NAME_TAG_SEE_THROUGH_ARGB: u32 = 0x20FF_FFFF;

/// The second (opaque) pass' colour word, `iconst_m1` (offset 235): opaque
/// white. It runs only while the entity is **not** sneaking.
pub const VANILLA_NAME_TAG_OPAQUE_ARGB: u32 = 0xFFFF_FFFF;

/// `EntityAttachments.createDefault`/`getNameTagOffset`: the name-tag anchor is
/// the entity's attachment point, and `renderNameTag` adds `0.5` to its `y`
/// (offsets 86-108), so a standard mob's plate sits `bb_height + 0.5` above its
/// feet.
pub const VANILLA_NAME_TAG_VERTICAL_OFFSET: f64 = 0.5;

/// Per-frame ceiling on staged name plates — one plate is a few hundred glyph
/// triangles, and a crowded server must not flood the entity pass.
pub const MAX_ENTITY_NAMEPLATES: usize = 256;

/// Per-frame ceiling on staged nameplate triangles.
pub const MAX_ENTITY_NAMEPLATE_QUADS: usize = 8192;

/// One entity's vanilla name tag, as the session resolved it.
///
/// Vanilla owner: `EntityRenderer.renderNameTag` for the layout and colours,
/// and `EntityRenderer.shouldShowName` (`gki.b(T)`) for *which* entities have
/// one. Megu owner: [`crate::live_session::LiveSession::entity_nameplates`]
/// collects these from live metadata (player list names, `CustomName`,
/// `CustomNameVisible`, the crosshair target, sneaking, invisibility and the
/// squared-distance gate), and [`nameplate_quads`] turns each one into
/// billboard geometry.
#[derive(Clone, Debug, PartialEq)]
pub struct EntityNameplate {
    /// Server entity id the plate belongs to.
    pub entity_id: i32,
    /// Display text: the player-list name or the entity's custom name, with the
    /// scoreboard team's prefix/suffix already applied.
    pub text: String,
    /// World-space anchor: the entity's feet plus `bb_height` plus
    /// [`VANILLA_NAME_TAG_VERTICAL_OFFSET`].
    pub anchor: [f64; 3],
    /// `Entity.isDiscrete()` (`bsr.bZ()` → `bsr.bW()` →
    /// `getSharedFlag(1)`), i.e. the entity is sneaking. Vanilla then skips the
    /// opaque second pass, so the name reads as a ghost.
    pub sneaking: bool,
    /// Team colour the text is drawn in; `None` is vanilla white.
    pub text_color: Option<[u8; 3]>,
}

/// One world-space triangle vertex of a nameplate billboard: position, font
/// atlas uv (`x < 0` marks an untextured fill, the plate background) and a
/// straight-alpha colour.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct NameplateQuad {
    pub position: [f32; 3],
    pub uv: [f32; 2],
    pub color: [f32; 4],
}

/// `FastColor.ARGB32` word → straight-alpha `[r, g, b, a]` in `0..=1`.
pub fn argb_to_rgba(argb: u32) -> [f32; 4] {
    let channel = |shift: u32| ((argb >> shift) & 0xff) as f32 / 255.0;
    [channel(16), channel(8), channel(0), channel(24)]
}

/// The uv a plate's untextured fill vertex carries: no real font-atlas uv is
/// negative, so the shader treats it as a solid colour (`Font`'s background
/// `fill` is one flat rect, not a glyph).
pub const NAMEPLATE_FILL_UV: [f32; 2] = [-1.0; 2];

/// Emit one billboarded quad in the plate's own pixel space.
///
/// `(px, py)` is a font pixel: `px` grows along the camera's right vector and
/// `py` **downward** (vanilla's text space), so the world offset is
/// `right * px * 0.025 - up * py * 0.025`.
pub(super) fn push_nameplate_quad(
    out: &mut Vec<NameplateQuad>,
    anchor: [f32; 3],
    right: [f32; 3],
    up: [f32; 3],
    corners: [[f32; 2]; 4],
    uvs: [[f32; 2]; 4],
    color: [f32; 4],
) {
    if out.len() + 6 > MAX_ENTITY_NAMEPLATE_QUADS * 6 {
        return;
    }
    let world = |pixel: [f32; 2]| -> [f32; 3] {
        let u = pixel[0] * VANILLA_NAME_TAG_SCALE;
        let v = pixel[1] * VANILLA_NAME_TAG_SCALE;
        [
            anchor[0] + right[0] * u - up[0] * v,
            anchor[1] + right[1] * u - up[1] * v,
            anchor[2] + right[2] * u - up[2] * v,
        ]
    };
    for corner in [0usize, 1, 2, 0, 2, 3] {
        out.push(NameplateQuad {
            position: world(corners[corner]),
            uv: uvs[corner],
            color,
        });
    }
}

/// Vanilla `EntityRenderer.renderNameTag` geometry for one frame of plates.
///
/// Per plate, in vanilla's draw order:
/// 1. the `Font` background rect (`x - 1 .. x + width + 1`,
///    `y - 1 .. y + 9 + 1`), filled with
///    [`VANILLA_NAME_TAG_BACKGROUND_ARGB`];
/// 2. the `textSeeThrough` glyph run at [`VANILLA_NAME_TAG_SEE_THROUGH_ARGB`];
/// 3. the opaque glyph run at [`VANILLA_NAME_TAG_OPAQUE_ARGB`], skipped when the
///    entity is sneaking (`isDiscrete()`).
///
/// Text is centred on the anchor (`x = -font.width(text) / 2`, offsets
/// 166-183) and starts at the anchor's `y` (the `deadmau5` -10 px joke offset
/// is not reproduced: it is an easter egg on one Mojang account name, not a
/// renderer fact).
pub fn nameplate_quads(plates: &[EntityNameplate], camera: &Camera) -> Vec<NameplateQuad> {
    let right = camera.right_vector();
    let up = camera.up_vector();
    let mut out: Vec<NameplateQuad> = Vec::new();
    let mut list = megu_ui::draw::UiDrawList::default();
    let mut mesh: megu_ui::draw::UiMesh;
    for plate in plates.iter().take(MAX_ENTITY_NAMEPLATES) {
        if !plate
            .anchor
            .iter()
            .all(|value| value.is_finite())
            || !right.iter().chain(up.iter()).all(|value| value.is_finite())
        {
            continue;
        }
        let anchor = plate.anchor.map(|value| value as f32);
        let width_px = megu_ui::draw::text_width(&plate.text, 1) as f32;
        if width_px <= 0.0 {
            continue;
        }
        let left = -width_px * 0.5;
        // The plate: `Font.drawInBatch` fills `x - 1 .. x + width + 1` by
        // `y - 1 .. y + 9 + 1`.
        push_nameplate_quad(
            &mut out,
            anchor,
            right,
            up,
            [
                [left - 1.0, -1.0],
                [left + width_px + 1.0, -1.0],
                [left + width_px + 1.0, VANILLA_NAME_TAG_LINE_HEIGHT_PX + 1.0],
                [left - 1.0, VANILLA_NAME_TAG_LINE_HEIGHT_PX + 1.0],
            ],
            [NAMEPLATE_FILL_UV; 4],
            argb_to_rgba(VANILLA_NAME_TAG_BACKGROUND_ARGB),
        );
        // The glyph run: tessellate the label once in its own pixel space and
        // re-use the mesh for both passes.
        list.commands.clear();
        list.text_str(
            0,
            0,
            1,
            megu_ui::draw::UiColor::rgba(255, 255, 255, 255),
            &plate.text,
        );
        mesh = megu_ui::draw::tessellate_draw_list(
            width_px as u32 + 4,
            VANILLA_NAME_TAG_LINE_HEIGHT_PX as u32 + 4,
            &list,
        );
        let tint = plate.text_color.unwrap_or([255, 255, 255]);
        let passes: &[u32] = if plate.sneaking {
            &[VANILLA_NAME_TAG_SEE_THROUGH_ARGB]
        } else {
            &[VANILLA_NAME_TAG_SEE_THROUGH_ARGB, VANILLA_NAME_TAG_OPAQUE_ARGB]
        };
        for argb in passes {
            let mut color = argb_to_rgba(*argb);
            for channel in 0..3 {
                color[channel] *= f32::from(tint[channel]) / 255.0;
            }
            let mut index = 0usize;
            while index + 2 < mesh.indices.len() {
                let corners = [
                    mesh.vertices[mesh.indices[index] as usize],
                    mesh.vertices[mesh.indices[index + 1] as usize],
                    mesh.vertices[mesh.indices[index + 2] as usize],
                ];
                for vertex in corners {
                    if out.len() >= MAX_ENTITY_NAMEPLATE_QUADS * 6 {
                        break;
                    }
                    out.push(NameplateQuad {
                        position: [
                            anchor[0]
                                + right[0] * (left + vertex.position[0]) * VANILLA_NAME_TAG_SCALE
                                - up[0] * vertex.position[1] * VANILLA_NAME_TAG_SCALE,
                            anchor[1]
                                + right[1] * (left + vertex.position[0]) * VANILLA_NAME_TAG_SCALE
                                - up[1] * vertex.position[1] * VANILLA_NAME_TAG_SCALE,
                            anchor[2]
                                + right[2] * (left + vertex.position[0]) * VANILLA_NAME_TAG_SCALE
                                - up[2] * vertex.position[1] * VANILLA_NAME_TAG_SCALE,
                        ],
                        uv: vertex.uv,
                        color,
                    });
                }
                index += 3;
            }
        }
    }
    out
}

/// WGSL for the vanilla 3-D nameplate lane (`EntityRenderer.renderNameTag`).
///
/// One draw: world-space billboard triangles sampled from the shared font
/// atlas, depth-tested against the scene (so a plate hides behind the block
/// that occludes it, exactly like `RenderType.text`) and alpha-blended over
/// whatever is behind. `uv.x < 0` marks the plate's untextured fill
/// ([`NAMEPLATE_FILL_UV`]), which is a flat `Font` background rect rather than
/// a glyph.
pub const NAMEPLATE_WGSL: &str = r#"
struct NameplateUniforms {
    view_proj: mat4x4<f32>,
};

@group(0) @binding(0) var<uniform> uniforms: NameplateUniforms;
@group(0) @binding(1) var atlas_texture: texture_2d<f32>;
@group(0) @binding(2) var atlas_sampler: sampler;

struct NameplateInput {
    @location(0) world_position: vec3<f32>,
    @location(1) atlas_uv: vec2<f32>,
    @location(2) color: vec4<f32>,
};

struct NameplateOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) atlas_uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};

@vertex
fn vs_nameplate(input: NameplateInput) -> NameplateOutput {
    var out: NameplateOutput;
    out.clip_position = uniforms.view_proj * vec4<f32>(input.world_position, 1.0);
    out.atlas_uv = input.atlas_uv;
    out.color = input.color;
    return out;
}

@fragment
fn fs_nameplate(input: NameplateOutput) -> @location(0) vec4<f32> {
    if (input.atlas_uv.x < 0.0) {
        return input.color;
    }
    let texel = textureSample(atlas_texture, atlas_sampler, input.atlas_uv);
    return vec4<f32>(texel.rgb * input.color.rgb, texel.a * input.color.a);
}
"#;

/// Vertex layout of [`NameplateQuad`]: position, font-atlas uv, colour.
pub(super) const NAMEPLATE_VERTEX_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<NameplateQuad>() as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &[
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x3,
            offset: 0,
            shader_location: 0,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x2,
            offset: 12,
            shader_location: 1,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x4,
            offset: 20,
            shader_location: 2,
        },
    ],
};

/// `group(0)` uniform of [`NAMEPLATE_WGSL`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct NameplateUniforms {
    pub view_proj: [[f32; 4]; 4],
}

/// GPU state of the 3-D nameplate lane: one pipeline, the shared font atlas and
/// a per-frame vertex stream. Created lazily on the first frame that actually
/// has a plate, so a server with nametags off pays nothing.
pub(super) struct NameplateGpu {
    pub(super) pipeline: wgpu::RenderPipeline,
    pub(super) bind_group: wgpu::BindGroup,
    pub(super) uniform: wgpu::Buffer,
    pub(super) vertices: wgpu::Buffer,
    pub(super) vertex_count: u32,
}

/// `translucent_transparency` (straight alpha) for the nameplate lane:
/// `blendFuncSeparate(SRC_ALPHA, ONE_MINUS_SRC_ALPHA, ONE, ONE_MINUS_SRC_ALPHA)`.
pub(super) const NAMEPLATE_BLEND: wgpu::BlendState = wgpu::BlendState {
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

/// Build the nameplate pipeline and its font-atlas bind group.
///
/// The atlas is the same `megu_ui::draw::font_atlas()` sheet the UI pass binds,
/// so a glyph's uv resolves identically in world space and in the HUD; nothing
/// here re-tessellates or re-uploads it.
pub(super) fn create_nameplate_gpu(
    device: &wgpu::Device,
    target_format: wgpu::TextureFormat,
    font_view: &wgpu::TextureView,
    font_sampler: wgpu::Sampler,
    pipeline_cache: Option<&wgpu::PipelineCache>,
) -> NameplateGpu {
    let uniform = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("entity-nameplate-uniforms"),
        size: std::mem::size_of::<NameplateUniforms>() as wgpu::BufferAddress,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("entity-nameplate-layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(
                        std::mem::size_of::<NameplateUniforms>() as u64,
                    ),
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("entity-nameplate-bind-group"),
        layout: &bind_group_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(font_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(&font_sampler),
            },
        ],
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("entity-nameplate-pipeline-layout"),
        bind_group_layouts: &[Some(&bind_group_layout)],
        immediate_size: 0,
    });
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("entity-nameplate"),
        source: wgpu::ShaderSource::Wgsl(NAMEPLATE_WGSL.into()),
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("entity-nameplate"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs_nameplate"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[Some(NAMEPLATE_VERTEX_LAYOUT)],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            cull_mode: None,
            ..wgpu::PrimitiveState::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            // `RenderType.text` tests depth but never writes it, so a plate
            // behind a wall is hidden and a nearer one covers no geometry.
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs_nameplate"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: Some(NAMEPLATE_BLEND),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: pipeline_cache,
    });
    let vertices = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("entity-nameplate-vertices"),
        size: (std::mem::size_of::<NameplateQuad>() * 6).max(64) as wgpu::BufferAddress,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    NameplateGpu {
        pipeline,
        bind_group,
        uniform,
        vertices,
        vertex_count: 0,
    }
}
