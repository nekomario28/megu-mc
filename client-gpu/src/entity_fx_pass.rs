// SPDX-License-Identifier: LGPL-3.0-or-later

//! The `RenderType.lightning()` lane: untextured, additive lightning-bolt
//! quads.
//!
//! Vanilla `LightningBoltRenderer` (`glj`) emits `POSITION_COLOR` quads into
//! `RenderType.lightning()` (`gfh.bH` / `gfh.q()`): the `rendertype_lightning`
//! shader pair is `vertexColor * ColorModulator * linear_fog_fade`, the
//! composite state binds `lightning_transparency`
//! (`blendFunc(SRC_ALPHA, ONE)`), `write_mask_state(writeColor = true,
//! writeDepth = true)`, the default depth test and face culling, and the
//! weather render target — which composites into the same framebuffer the
//! world pass owns here. There is no texture, no light map and no normal:
//! every vertex carries the authored `(0.45, 0.45, 0.5, 0.3)` colour.
//!
//! Before this lane existed the bolt staged as camera-facing particle
//! billboards on the soft particle sprite — a different shape (billboards
//! instead of the seeded quad strip) and a different blend. The geometry
//! itself was already a faithful `glj` port in
//! `megu_client_mesh::entity_aux_visuals::lightning_bolt_quads_into`; this pass is
//! the render-type-faithful consumer of those [`EntityAuxQuad`]s.
//!
//! Deferred: `energy_swirl` (charged creeper) rides the additive lane in
//! [`crate::entity_overlay_pass`]; `entity_translucent` (slime outer shell)
//! joins the lit lanes below.
//!
//! ## Lit textured lanes (`entity_smooth_cutout`, `entity_cutout_no_cull`,
//! `entity_translucent`)
//!
//! The three remaining entity render types share one shader contract —
//! `minecraft_mix_light` directional diffuse, `texelFetch` light map at
//! `UV2 / 16`, overlay mix (identity for `NO_OVERLAY`), `linear_fog` colour
//! mix and the `a < 0.1` discard — and differ only in blend state:
//!
//! * `entity_smooth_cutout` (`gfh.k`, `ges::J`): opaque cutout, used by the
//!   end-crystal beam (`gke.a` / `gkd`).
//! * `entity_cutout_no_cull` (`gfh.be`/`e`, `ges::D`): opaque cutout, no
//!   back-face culling, used by the guardian beam (`gkx`).
//! * `entity_translucent` (`gfh.i`/`c`, `ges::H`): `translucent_transparency`
//!   (`SRC_ALPHA, ONE_MINUS_SRC_ALPHA`), used by `SlimeOuterLayer` (`gpa`).
//!
//! `entity_smooth_cutout` binds no overlay texture where `entity_cutout_no_cull`
//! does, but both beams emit `NO_OVERLAY` coordinates — the overlay texel is
//! `(0, 0)` = white either way, so one `lit_fs` serves both pipelines. The
//! vanilla owners stay named per lane above; the Megu owner is this module.
//!
//! ## Frame lighting
//!
//! The two `Light0/1_Direction` lanes are frame state, not geometry: vanilla
//! re-binds them per frame from `com.mojang.blaze3d.platform.Lighting`, and
//! `LevelRenderer.renderLevel` picks the pair from
//! `level.effects().constantAmbientLight()` — `Lighting.setupNetherLevel()`
//! when set, `Lighting.setupLevel()` otherwise. The pairs live in
//! [`ENTITY_DIFFUSE_LIGHT_0`]/[`ENTITY_DIFFUSE_LIGHT_1`] and
//! [`ENTITY_NETHER_DIFFUSE_LIGHT_0`]/[`ENTITY_NETHER_DIFFUSE_LIGHT_1`];
//! [`entity_light_directions`] is the single selector and
//! [`EntityFxPass::set_constant_ambient_light`] carries the frame's bit.

use megu_client_mesh::entity_aux_visuals::EntityAuxQuad;
use megu_client_mesh::vanilla_plus_3d::ExtrudedMesh;

use crate::entity_overlay_pass::{overlay_uniforms, DEFAULT_GLINT_OPTIONS};

/// Per-frame quad ceiling for the lightning lane. One bolt emits at most
/// `4 layers · 3 branches · 8 segments · 4 corner quads = 384` quads; the
/// bound leaves room for a storm of simultaneous bolts without letting a
/// corrupt count grow the rings unboundedly.
pub const MAX_LIGHTNING_QUADS: usize = 8192;

/// `RenderType.lightning()`'s blend: `lightning_transparency` is
/// `blendFunc(SRC_ALPHA, ONE)` — the bolt's alpha scales its own colour
/// before the add, and the destination alpha accumulates the same way.
pub const LIGHTNING_BLEND: wgpu::BlendState = wgpu::BlendState {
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
};

/// One vertex of the lightning lane: world position plus the `POSITION_COLOR`
/// attribute. There is deliberately no UV, normal or light word — the
/// vanilla vertex format (`fbg.f`) carries exactly these two elements and the
/// shader never reads anything else.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct EntityFxVertex {
    pub position: [f32; 3],
    pub color: [f32; 4],
}

/// Vertex layout of [`EntityFxVertex`] — `POSITION` then `COLOR`, matching
/// `fbg.f`'s element order.
pub const ENTITY_FX_VERTEX_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<EntityFxVertex>() as u64,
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

/// Vertex/index pair for one staged lane.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EntityFxGeometry {
    pub lightning_vertices: Vec<EntityFxVertex>,
    pub lightning_indices: Vec<u32>,
}

impl EntityFxGeometry {
    /// Pack auxiliary quads into the lightning stream. Only callers that
    /// selected the lightning lane hand their quads here — the lane never
    /// re-classifies geometry, so a beam quad can never leak into the
    /// untextured bolt draw.
    pub fn build_lightning(quads: &[EntityAuxQuad]) -> Self {
        let mut geometry = Self::default();
        let mut order = Vec::new();
        let mut keys = Vec::new();
        Self::build_lightning_into(
            quads,
            None,
            &mut order,
            &mut keys,
            &mut geometry.lightning_vertices,
            &mut geometry.lightning_indices,
        );
        geometry
    }

    /// `RenderType.lightning()` sorts on upload (`gfh.bH`): when
    /// `sort_camera` is `Some`, order the quads far-to-near by squared
    /// distance from the camera to each quad's centroid — vanilla's
    /// `MeshData.sortQuads` centroid is the midpoint of vertices 0 and 2
    /// — so nearer bolt quads blend over farther ones. `None` keeps
    /// input order. `order`, `keys`, `vertices` and `indices` are
    /// caller-retained scratch, so the per-frame staging path allocates
    /// nothing once capacities warm up.
    pub fn build_lightning_into(
        quads: &[EntityAuxQuad],
        sort_camera: Option<[f32; 3]>,
        order: &mut Vec<u32>,
        keys: &mut Vec<f32>,
        vertices: &mut Vec<EntityFxVertex>,
        indices: &mut Vec<u32>,
    ) {
        vertices.clear();
        indices.clear();
        order.clear();
        keys.clear();
        order.extend(0..quads.len() as u32);
        if let Some(camera) = sort_camera {
            keys.reserve(quads.len());
            for quad in quads {
                let a = quad.vertices[0].position;
                let b = quad.vertices[2].position;
                let d = [
                    (a[0] + b[0]) * 0.5 - camera[0],
                    (a[1] + b[1]) * 0.5 - camera[1],
                    (a[2] + b[2]) * 0.5 - camera[2],
                ];
                keys.push(d[0] * d[0] + d[1] * d[1] + d[2] * d[2]);
            }
            // `VertexSorting.byDistance` merge-sorts descending distance;
            // `sort_by` is stable, so equal keys keep input order.
            order.sort_by(|&a, &b| keys[b as usize].total_cmp(&keys[a as usize]));
        }
        for &quad_index in order.iter() {
            let quad = &quads[quad_index as usize];
            if vertices.len() / 4 >= MAX_LIGHTNING_QUADS {
                break;
            }
            if !quad.vertices.iter().all(|v| {
                v.position.iter().all(|p| p.is_finite()) && v.color.iter().all(|c| c.is_finite())
            }) {
                continue;
            }
            let base = vertices.len() as u32;
            for vertex in &quad.vertices {
                vertices.push(EntityFxVertex {
                    position: vertex.position,
                    color: vertex.color,
                });
            }
            indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
}

/// The lightning lane's WGSL: `rendertype_lightning.{vsh,fsh}` reduced to its
/// two inputs.
///
/// `vertexColor` passes through untouched (vanilla's `ColorModulator` is the
/// identity for this render type), `linear_fog_fade` is the same cylindrical
/// `fog.glsl` metric the overlay lane uses, and the fragment emits
/// `vertexColor * fade` on all four channels exactly like the vanilla
/// `fragColor = vertexColor * ColorModulator * linear_fog_fade`.
pub const ENTITY_FX_WGSL: &str = r#"
struct FxFrame {
    view_proj: mat4x4<f32>,
    camera_pos: vec4<f32>,
    // Reuses the overlay uniform layout; the glint fields are unused here.
    glint: vec4<f32>,
    glint_roll: vec4<f32>,
    // x: fog start, y: fog end of the `linear_fog_fade` span.
    fog: vec4<f32>,
};

@group(0) @binding(0) var<uniform> frame: FxFrame;

struct FxVertex {
    @location(0) position: vec3<f32>,
    @location(1) color: vec4<f32>,
};

struct FxFragment {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) distance: f32,
};

@vertex
fn vs_main(vertex: FxVertex) -> FxFragment {
    var out: FxFragment;
    out.clip = frame.view_proj * vec4<f32>(vertex.position, 1.0);
    out.color = vertex.color;
    let relative = vertex.position - frame.camera_pos.xyz;
    out.distance = max(length(relative.xz), abs(relative.y));
    return out;
}

// `fog.glsl`'s `linear_fog_fade`: a multiplier, not a colour mix. A frame with
// no fog span (headless or demo paths) keeps the bolt at full strength.
fn linear_fog_fade(vertex_distance: f32, fog_start: f32, fog_end: f32) -> f32 {
    if (fog_end <= fog_start) {
        return 1.0;
    }
    if (vertex_distance <= fog_start) {
        return 1.0;
    }
    if (vertex_distance >= fog_end) {
        return 0.0;
    }
    return smoothstep(fog_end, fog_start, vertex_distance);
}

@fragment
fn lightning_fs(in: FxFragment) -> @location(0) vec4<f32> {
    let fade = linear_fog_fade(in.distance, frame.fog.x, frame.fog.y);
    return in.color * fade;
}
"#;

/// GPU-resident entity FX lanes: the untextured lightning ring plus the two
/// lit textured lanes (`entity_smooth_cutout`/`entity_cutout_no_cull` and
/// `entity_translucent`).
pub struct EntityFxPass {
    pipeline: wgpu::RenderPipeline,
    lit_pipelines: [wgpu::RenderPipeline; 2],
    uniform_buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    ring: Option<EntityFxRing>,
    lit_rings: [Option<EntityFxLitRing>; 2],
    quad_count: usize,
    lit_quad_counts: (usize, usize),
    atlas_sampler: wgpu::Sampler,
    lit_tex_layout: wgpu::BindGroupLayout,
    atlas_bind_group: Option<wgpu::BindGroup>,
    atlas_resident: bool,
    lightmap_bind_group: wgpu::BindGroup,
    lightmap_resident: bool,
    // The frame's `level.effects().constantAmbientLight()` bit — selects
    // between vanilla's level and Nether diffuse-light pairs. Frame state,
    // not per-vertex state, exactly like the `env.atmo.w` lane. Starts on the
    // level pair; `Renderer::set_world_env_frame` is the producer that flips
    // it for the Nether.
    constant_ambient_light: bool,
    // Retained CPU-side scratch for the lightning staging path — taking
    // and restoring these keeps their capacity across frames so a
    // steady-state `stage` allocates nothing.
    scratch_vertices: Vec<EntityFxVertex>,
    scratch_indices: Vec<u32>,
    sort_order: Vec<u32>,
    sort_keys: Vec<f32>,
}

struct EntityFxRing {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    vertex_capacity: usize,
    index_capacity: usize,
    index_count: u32,
}

impl EntityFxRing {
    fn write(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        vertices: &[EntityFxVertex],
        indices: &[u32],
    ) {
        if self.vertex_capacity < vertices.len() || self.index_capacity < indices.len() {
            let vertex_capacity = vertices.len().max(self.vertex_capacity * 2);
            let index_capacity = indices.len().max(self.index_capacity * 2);
            self.vertices = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("entity-fx-lightning"),
                size: (vertex_capacity * std::mem::size_of::<EntityFxVertex>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.indices = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("entity-fx-lightning"),
                size: (index_capacity * std::mem::size_of::<u32>()) as u64,
                usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.vertex_capacity = vertex_capacity;
            self.index_capacity = index_capacity;
        }
        queue.write_buffer(&self.vertices, 0, bytemuck::cast_slice(vertices));
        queue.write_buffer(&self.indices, 0, bytemuck::cast_slice(indices));
        self.index_count = indices.len() as u32;
    }
}

impl EntityFxPass {
    /// Build the lightning and lit pipelines against `target_format` with
    /// the composed pass's depth contract.
    ///
    /// `lightmap_view` is the composed pass's 16x16 `LightTexture` table —
    /// created once in `CompositeGpu` and rewritten in place, so the bind
    /// group stays valid for the renderer's lifetime.
    ///
    /// `RenderType.lightning()`'s fixed-function state, pinned for the
    /// contract test: `lightning_transparency` (`SRC_ALPHA, ONE`),
    /// `write_mask_state(writeColor = true, writeDepth = true)`, the default
    /// `LEQUAL` depth test, and vanilla's default back-face culling (the bolt
    /// geometry is emitted with vanilla winding, so `Back` keeps parity).
    pub const LIGHTNING_PIPELINE_STATE: (
        wgpu::BlendState,
        bool,
        wgpu::CompareFunction,
        Option<wgpu::Face>,
    ) = (
        LIGHTNING_BLEND,
        true,
        wgpu::CompareFunction::LessEqual,
        Some(wgpu::Face::Back),
    );

    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_format: wgpu::TextureFormat,
        lightmap_view: &wgpu::TextureView,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("entity-fx-layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(
                        std::mem::size_of::<EntityFxUniforms>() as u64,
                    ),
                },
                count: None,
            }],
        });
        let tex_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("entity-fx-lit-tex-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let lightmap_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("entity-fx-lit-lightmap-layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("entity-fx-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let lit_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("entity-fx-lit-pipeline-layout"),
            bind_group_layouts: &[
                Some(&bind_group_layout),
                Some(&tex_layout),
                Some(&lightmap_layout),
            ],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("entity-fx-wgsl"),
            source: wgpu::ShaderSource::Wgsl(ENTITY_FX_WGSL.into()),
        });
        let lit_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("entity-fx-lit-wgsl"),
            source: wgpu::ShaderSource::Wgsl(ENTITY_FX_LIT_WGSL.into()),
        });
        let (blend, depth_write, depth_compare, cull) = Self::LIGHTNING_PIPELINE_STATE;
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("entity-fx-lightning"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[Some(ENTITY_FX_VERTEX_LAYOUT)],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: cull,
                ..wgpu::PrimitiveState::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: crate::entity_overlay_pass::ENTITY_OVERLAY_DEPTH_FORMAT,
                depth_write_enabled: Some(depth_write),
                depth_compare: Some(depth_compare),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("lightning_fs"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(blend),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: pipeline_cache,
        });
        let lit_pipelines = EntityFxLitLane::ALL.map(|lane| {
            let (blend, depth_write, depth_compare, cull) = lane.pipeline_state();
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(match lane {
                    EntityFxLitLane::Cutout => "entity-fx-lit-cutout",
                    EntityFxLitLane::Translucent => "entity-fx-lit-translucent",
                }),
                layout: Some(&lit_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &lit_module,
                    entry_point: Some("lit_vs"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[Some(ENTITY_FX_LIT_VERTEX_LAYOUT)],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: cull,
                    ..wgpu::PrimitiveState::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: crate::entity_overlay_pass::ENTITY_OVERLAY_DEPTH_FORMAT,
                    depth_write_enabled: Some(depth_write),
                    depth_compare: Some(depth_compare),
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState::default(),
                }),
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &lit_module,
                    entry_point: Some("lit_fs"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target_format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: pipeline_cache,
            })
        });
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("entity-fx-uniforms"),
            size: std::mem::size_of::<EntityFxUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let uniforms = EntityFxUniforms::default();
        queue.write_buffer(&uniform_buffer, 0, bytemuck::bytes_of(&uniforms));
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("entity-fx-bg"),
            layout: &bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buffer.as_entire_binding(),
            }],
        });
        // The lit lanes sample the entity atlas through the same
        // `pixel_art_sampler(ClampToEdge)` the overlay emissive lane uses —
        // the beams' UVs are already wrapped into `[0, 1)` of their window.
        let atlas_sampler = device.create_sampler(&crate::gpu_texture::pixel_art_sampler(
            wgpu::AddressMode::ClampToEdge,
        ));
        let lightmap_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("entity-fx-lit-lightmap-bg"),
            layout: &lightmap_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(lightmap_view),
            }],
        });
        Self {
            pipeline,
            lit_pipelines,
            uniform_buffer,
            bind_group,
            ring: None,
            lit_rings: [None, None],
            quad_count: 0,
            lit_quad_counts: (0, 0),
            atlas_sampler,
            lit_tex_layout: tex_layout,
            atlas_bind_group: None,
            atlas_resident: false,
            lightmap_bind_group,
            lightmap_resident: true,
            constant_ambient_light: false,
            scratch_vertices: Vec::new(),
            scratch_indices: Vec::new(),
            sort_order: Vec::new(),
            sort_keys: Vec::new(),
        }
    }

    /// Bind the entity atlas texture the lit lanes sample. Until this runs
    /// the lit lanes draw nothing — a missing atlas is observable, never a
    /// substitute texture.
    pub fn set_entity_atlas(&mut self, device: &wgpu::Device, texture: &wgpu::Texture) {
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        // The bind group must be created against the *same* layout object the
        // lit pipeline layout references — a fresh identical descriptor is
        // not guaranteed compatible.
        self.atlas_bind_group = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("entity-fx-lit-atlas-bg"),
            layout: &self.lit_tex_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.atlas_sampler),
                },
            ],
        }));
        self.atlas_resident = true;
    }

    /// Stage one frame of lightning quads, depth-sorted far-to-near
    /// around `camera_position` exactly like vanilla's
    /// `RenderType.lightning()` `sortOnUpload` (`gfh.bH`). An empty slice
    /// clears the lane — no bolt geometry is ever invented for an entity
    /// that is not a bolt.
    pub fn stage(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        quads: &[EntityAuxQuad],
        camera_position: [f32; 3],
    ) {
        let mut vertices = std::mem::take(&mut self.scratch_vertices);
        let mut indices = std::mem::take(&mut self.scratch_indices);
        let mut order = std::mem::take(&mut self.sort_order);
        let mut keys = std::mem::take(&mut self.sort_keys);
        EntityFxGeometry::build_lightning_into(
            quads,
            Some(camera_position),
            &mut order,
            &mut keys,
            &mut vertices,
            &mut indices,
        );
        self.quad_count = vertices.len() / 4;
        if indices.is_empty() {
            if let Some(ring) = self.ring.as_mut() {
                ring.index_count = 0;
            }
        } else {
            let ring = self.ring.get_or_insert_with(|| EntityFxRing {
                vertices: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("entity-fx-lightning"),
                    size: (vertices.len() * std::mem::size_of::<EntityFxVertex>()) as u64,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                indices: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("entity-fx-lightning"),
                    size: (indices.len() * std::mem::size_of::<u32>()) as u64,
                    usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                vertex_capacity: vertices.len(),
                index_capacity: indices.len(),
                index_count: 0,
            });
            ring.write(device, queue, &vertices, &indices);
        }
        self.scratch_vertices = vertices;
        self.scratch_indices = indices;
        self.sort_order = order;
        self.sort_keys = keys;
    }

    /// Stage one frame of lit-lane geometry. An empty geometry clears both
    /// lit lanes — no beam or shell is ever invented for an entity that has
    /// none.
    pub fn stage_lit(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        geometry: &EntityFxLitGeometry,
    ) {
        self.lit_quad_counts = geometry.quad_counts();
        for lane in EntityFxLitLane::ALL {
            let (vertices, indices) = match lane {
                EntityFxLitLane::Cutout => (&geometry.cutout_vertices, &geometry.cutout_indices),
                EntityFxLitLane::Translucent => (
                    &geometry.translucent_vertices,
                    &geometry.translucent_indices,
                ),
            };
            if indices.is_empty() {
                if let Some(ring) = self.lit_rings[lane.slot()].as_mut() {
                    ring.index_count = 0;
                }
                continue;
            }
            let ring = self.lit_rings[lane.slot()].get_or_insert_with(|| EntityFxLitRing {
                vertices: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("entity-fx-lit"),
                    size: (vertices.len() * std::mem::size_of::<EntityFxLitVertex>()) as u64,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                indices: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("entity-fx-lit"),
                    size: (indices.len() * std::mem::size_of::<u32>()) as u64,
                    usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                vertex_capacity: vertices.len(),
                index_capacity: indices.len(),
                index_count: 0,
            });
            ring.write(device, queue, vertices, indices);
        }
    }

    /// Quad count currently staged on the lightning lane.
    pub fn quad_count(&self) -> usize {
        self.quad_count
    }

    /// Quad counts currently staged on the lit lanes `(cutout, translucent)`.
    pub fn lit_quad_counts(&self) -> (usize, usize) {
        self.lit_quad_counts
    }

    /// Write the per-frame matrix. The bolt has no texture scroll, but the
    /// fog fade still needs this frame's span — rewritten every frame beside
    /// the overlay lane's uniform for the same reason. `fog_color` is the
    /// linear fog colour + alpha the lit lanes' `linear_fog` mixes toward.
    ///
    /// The two `Light0/1_Direction` lanes carry the pair the frame's
    /// [`Self::constant_ambient_light`] selects — `Lighting.setupLevel()`'s
    /// `(0.2, 1, -0.7)` / `(-0.2, 1, 0.7)` for every dimension except the
    /// Nether, whose `Lighting.setupNetherLevel()` flips the *second* light's
    /// `y` to `-1` so undersides are lit from below.
    pub fn write_frame_uniforms(
        &mut self,
        queue: &wgpu::Queue,
        camera: &crate::Camera,
        view_proj: [[f32; 4]; 4],
        clock_secs: f32,
        fog: (f32, f32),
        fog_color: [f32; 3],
    ) {
        let uniforms = entity_fx_uniforms(
            camera,
            view_proj,
            clock_secs,
            fog,
            fog_color,
            self.constant_ambient_light,
        );
        queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));
    }

    /// `level.effects().constantAmbientLight()` for the frame being drawn —
    /// the same bit `Renderer` folds into `env.atmo.w` and into the terrain
    /// face shade.
    ///
    /// Vanilla consumes it in `LevelRenderer.renderLevel` (bytecode offsets
    /// 574–596): `constantAmbientLight()` selects
    /// `Lighting.setupNetherLevel()` (`faf.a:()V`, fields `c`/`d`) over
    /// `Lighting.setupLevel()` (`faf.b:()V`, fields `a`/`b`). The two pairs
    /// differ only in the second light's `y` sign, so a frame that keeps the
    /// level pair in the Nether loses the vanilla underside lighting.
    ///
    /// Defaults to `false` — the level pair, which is what the Overworld and
    /// the End bind. The frame's real bit is
    /// `Renderer::set_world_env_frame`'s `dimension_kind`; wiring that one
    /// call is what makes the Nether pair reachable in production, so until
    /// it lands [`Self::constant_ambient_light`] is the observable record of
    /// which pair the pass uploaded.
    pub fn set_constant_ambient_light(&mut self, constant_ambient_light: bool) {
        self.constant_ambient_light = constant_ambient_light;
    }

    /// The `constantAmbientLight` state the next [`Self::write_frame_uniforms`]
    /// uploads (`true` = the Nether pair). Exposed so a diagnostics readout
    /// can observe the selection instead of trusting the default.
    pub fn constant_ambient_light(&self) -> bool {
        self.constant_ambient_light
    }

    /// Record the lanes into the composed world pass. Returns how many draws
    /// were emitted so the caller can report diagnostics.
    pub fn encode(&self, pass: &mut wgpu::RenderPass<'_>) -> u64 {
        let mut draws = 0;
        if let Some(ring) = self.ring.as_ref() {
            if ring.index_count != 0 {
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &self.bind_group, &[]);
                pass.set_vertex_buffer(0, ring.vertices.slice(..));
                pass.set_index_buffer(ring.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..ring.index_count, 0, 0..1);
                draws += 1;
            }
        }
        if self.atlas_resident && self.lightmap_resident {
            if let Some(atlas_bg) = self.atlas_bind_group.as_ref() {
                for lane in EntityFxLitLane::ALL {
                    let Some(ring) = self.lit_rings[lane.slot()].as_ref() else {
                        continue;
                    };
                    if ring.index_count == 0 {
                        continue;
                    }
                    pass.set_pipeline(&self.lit_pipelines[lane.slot()]);
                    pass.set_bind_group(0, &self.bind_group, &[]);
                    pass.set_bind_group(1, atlas_bg, &[]);
                    pass.set_bind_group(2, &self.lightmap_bind_group, &[]);
                    pass.set_vertex_buffer(0, ring.vertices.slice(..));
                    pass.set_index_buffer(ring.indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..ring.index_count, 0, 0..1);
                    draws += 1;
                }
            }
        }
        draws
    }
}

// ---------------------------------------------------------------------------
// Lit textured lanes: `entity_smooth_cutout`, `entity_cutout_no_cull`,
// `entity_translucent`.
// ---------------------------------------------------------------------------

/// Which lit lane one staged draw belongs to. The shader is shared; only the
/// blend state differs — exactly like the vanilla composite states.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntityFxLitLane {
    /// `entity_smooth_cutout` (end-crystal beam, `gke.a`/`gkd`) and
    /// `entity_cutout_no_cull` (guardian beam, `gkx`): opaque cutout, no
    /// culling, depth written. The two vanilla render types share the
    /// `entity` shader source and both beams emit `NO_OVERLAY`, so one lane
    /// carries both — the owners stay named here.
    Cutout,
    /// `entity_translucent` (`gfh.i`, `ges::H`): `translucent_transparency`
    /// `SRC_ALPHA / ONE_MINUS_SRC_ALPHA`, depth written — the slime outer
    /// shell (`gpa`).
    Translucent,
}

impl EntityFxLitLane {
    pub const ALL: [Self; 2] = [Self::Cutout, Self::Translucent];

    /// `(blend, depth_write, depth_compare, cull)` — the vanilla composite
    /// state: no transparency shard for cutout, `h` =
    /// `translucent_transparency` for translucent, `av` = no cull, default
    /// `LEQUAL` depth test, and the default `aA` write mask (colour + depth).
    pub const fn pipeline_state(
        self,
    ) -> (
        Option<wgpu::BlendState>,
        bool,
        wgpu::CompareFunction,
        Option<wgpu::Face>,
    ) {
        match self {
            Self::Cutout => (None, true, wgpu::CompareFunction::LessEqual, None),
            Self::Translucent => (
                Some(TRANSLUCENT_BLEND),
                true,
                wgpu::CompareFunction::LessEqual,
                None,
            ),
        }
    }

    const fn slot(self) -> usize {
        match self {
            Self::Cutout => 0,
            Self::Translucent => 1,
        }
    }
}

/// `translucent_transparency` (`gfg.h`): vanilla binds
/// `blendFuncSeparate(SRC_ALPHA, ONE_MINUS_SRC_ALPHA, ONE, ONE_MINUS_SRC_ALPHA)`.
pub const TRANSLUCENT_BLEND: wgpu::BlendState = wgpu::BlendState {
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

/// `OverlayTexture` (`gqc`) sheet edge length.
pub const OVERLAY_EDGE: i32 = 16;
/// Rows `v < 8` of the sheet are one constant red: `gqc.<init>` stores
/// `ldc #36 // int -1308622593` for every cell of those rows.
pub const OVERLAY_RED_ROWS: i32 = 8;
/// `OverlayTexture.HURT_V` — `gqc.a(boolean)` returns `3` for a hurt entity.
pub const OVERLAY_HURT_V: i32 = 3;
/// `OverlayTexture.NORMAL_V` — `gqc.a(boolean)` returns `10` for a healthy
/// entity, and `NO_OVERLAY` (`gqc.d`) is `pack(0, 10)`.
pub const OVERLAY_NORMAL_V: i32 = 10;
/// `OverlayTexture.u(float)`: `(int)(f * 15.0f)`.
pub const OVERLAY_U_SCALE: f32 = 15.0;
/// `gqc.<init>`'s white-row alpha gain: `1.0f - u / 15.0f * 0.75f`.
pub const OVERLAY_WHITE_ALPHA_GAIN: f32 = 0.75;
/// The no-op overlay: the white `(0, 10)` `NO_OVERLAY` texel, whose
/// `mix(overlay.rgb, color.rgb, 1.0)` is the identity.
pub const OVERLAY_NO_OVERLAY: [f32; 4] = [1.0, 1.0, 1.0, 1.0];

/// `OverlayTexture.u(float whiteOverlayProgress)` (`gqc.a(F)`, offsets 0..5):
/// `(int)(f * 15.0f)` — Java's cast truncates, so `0.999` still reads `14`.
pub fn overlay_u(white_overlay_progress: f32) -> i32 {
    let progress = if white_overlay_progress.is_finite() {
        white_overlay_progress.clamp(0.0, 1.0)
    } else {
        0.0
    };
    (progress * OVERLAY_U_SCALE) as i32
}

/// `OverlayTexture.v(boolean hurt)` (`gqc.a(Z)`, offsets 0..10):
/// `hurt ? 3 : 10`. `EntityRenderer.getOverlayCoords` passes
/// `hurtTime > 0 || deathTime > 0`.
pub fn overlay_v(hurt: bool) -> i32 {
    if hurt {
        OVERLAY_HURT_V
    } else {
        OVERLAY_NORMAL_V
    }
}

/// `OverlayTexture.pack(int u, int v)` (`gqc.a(II)`, offsets 0..6):
/// `u | (v << 16)`. `NO_OVERLAY` (`gqc.d`) is `pack(0, 10) = 0x000a0000`.
pub fn overlay_pack(u: i32, v: i32) -> i32 {
    u | (v << 16)
}

/// The 16×16 `OverlayTexture` sheet's texel at `(u, v)` as the vertex colour
/// vanilla fetches it (`texelFetch(Sampler1, UV1, 0)`).
///
/// `gqc.<init>` fills the sheet in place (offsets 28..91): rows `v < 8` are
/// the constant `0xB20000FF`; rows `v >= 8` are white with
/// `alpha = (int)((1.0f - u / 15.0f * 0.75f) * 255.0f)`. The packed word is
/// `NativeImage`'s little-endian `ABGR`, so `0xB20000FF` is red `0xFF0000` at
/// alpha `0xB2` — the hurt tint, not a white one.
pub fn overlay_texel(u: i32, v: i32) -> [f32; 4] {
    let u = u.clamp(0, OVERLAY_EDGE - 1);
    let v = v.clamp(0, OVERLAY_EDGE - 1);
    let byte = |value: u8| f32::from(value) / 255.0;
    if v < OVERLAY_RED_ROWS {
        // `0xB20000FF` as ABGR: red `255`, green `0`, blue `0`, alpha `178`.
        [byte(255), byte(0), byte(0), byte(178)]
    } else {
        // `((int)((1.0f - (float)u / 15.0f * 0.75f) * 255.0f)) << 24 | 0xFFFFFF`.
        let alpha = (1.0 - (u as f32 / OVERLAY_U_SCALE) * OVERLAY_WHITE_ALPHA_GAIN) * 255.0;
        [byte(255), byte(255), byte(255), byte(alpha as u8)]
    }
}

/// `EntityRenderer.getOverlayCoords(entity, whiteOverlayProgress)` resolved
/// through the sheet: the overlay colour one entity's vertices carry for a
/// given hurt state and white-flash progress.
pub fn overlay_color(white_overlay_progress: f32, hurt: bool) -> [f32; 4] {
    let packed = overlay_pack(overlay_u(white_overlay_progress), overlay_v(hurt));
    overlay_texel(packed & 0xffff, packed >> 16)
}

/// `EntityRenderer.getOverlayCoords(entity, whiteOverlayProgress)` from the two
/// live entity facts a caller has: `hurt_ticks` is
/// `LivingEntity.hurtTime` (vanilla passes `hurtTime > 0 || deathTime > 0`) and
/// `white_overlay_progress` is `Creeper`/`PrimedTnt.getWhiteOverlayProgress`.
/// The hurt row ignores the progress (it has no `u` ramp), so a hurt entity is
/// the same red at every swell stage.
pub fn entity_overlay(hurt_ticks: u8, white_overlay_progress: f32) -> [f32; 4] {
    overlay_color(white_overlay_progress, hurt_ticks > 0)
}

/// `rendertype_entity_solid.fsh`: `color.rgb = mix(overlayColor.rgb,
/// color.rgb, overlayColor.a)`. The CPU twin of the shader term, used by the
/// tests that pin the hurt red and the white flash.
pub fn overlay_mix(overlay: [f32; 4], color: [f32; 3]) -> [f32; 3] {
    let alpha = if overlay[3].is_finite() {
        overlay[3].clamp(0.0, 1.0)
    } else {
        1.0
    };
    // `mix(rgb, color, 1.0) == color` bit-exactly, and the shader skips the
    // transfer-function round trip on the same predicate, so the no-op case is
    // the identity on both sides.
    if alpha >= 1.0 {
        return color;
    }
    [
        overlay[0] + (color[0] - overlay[0]) * alpha,
        overlay[1] + (color[1] - overlay[1]) * alpha,
        overlay[2] + (color[2] - overlay[2]) * alpha,
    ]
}

/// The hurt overlay colour every lit entity vertex carries while
/// `hurtTime > 0`: the sheet's red row (`0xB20000FF`, i.e. `(1, 0, 0, 178/255)`)
/// — read from [`overlay_texel`] so the red cannot drift from the sheet.
pub fn overlay_hurt_red() -> [f32; 4] {
    overlay_texel(0, OVERLAY_HURT_V)
}

/// Clamp one entity's overlay colour into the sheet's `0.0..=1.0` range, so an
/// alpha above `1.0` cannot extrapolate the `mix` past the albedo. A
/// non-finite channel fails closed to [`OVERLAY_NO_OVERLAY`] — the identity —
/// rather than letting a corrupt colour reach the shared vertex buffer.
fn sanitize_overlay(overlay: [f32; 4]) -> [f32; 4] {
    if !overlay.iter().all(|value| value.is_finite()) {
        return OVERLAY_NO_OVERLAY;
    }
    let mut out = OVERLAY_NO_OVERLAY;
    for (channel, value) in overlay.iter().enumerate() {
        out[channel] = value.clamp(0.0, 1.0);
    }
    out
}

/// One lit-lane vertex: world position, world normal, atlas UV, vertex colour,
/// the packed `LightTexture.pack` word and the vanilla `OverlayTexture`
/// colour — the `ENTITY` vertex format's `POSITION / NORMAL / UV0 / COLOR /
/// UV2 / UV1` reduced to what the shader reads. `light` rides a `Float32`
/// attribute: the bits are the packed word and the shader `bitcast`s them
/// back, keeping the vertex stage integer-free.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct EntityFxLitVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub color: [f32; 4],
    pub light: u32,
    /// [`OVERLAY_NO_OVERLAY`] for an unhurt, unflashing entity (the identity
    /// `mix`), [`OVERLAY_HURT_RED`] while `hurtTime > 0`, or the white flash
    /// row for creeper swell / TNT ignition.
    pub overlay: [f32; 4],
}

impl Default for EntityFxLitVertex {
    /// The no-op overlay, not the all-zero one: `vec4(0.0)` would `mix` the
    /// albedo to black (`mix(rgb, color, 0.0) == rgb`).
    fn default() -> Self {
        Self {
            position: [0.0; 3],
            normal: [0.0; 3],
            uv: [0.0; 2],
            color: [0.0; 4],
            light: 0,
            overlay: OVERLAY_NO_OVERLAY,
        }
    }
}

/// Vertex layout of [`EntityFxLitVertex`].
pub const ENTITY_FX_LIT_VERTEX_LAYOUT: wgpu::VertexBufferLayout<'static> =
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<EntityFxLitVertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &[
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
                format: wgpu::VertexFormat::Float32x2,
                offset: 24,
                shader_location: 2,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x4,
                offset: 32,
                shader_location: 3,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32,
                offset: 48,
                shader_location: 4,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x4,
                offset: 52,
                shader_location: 5,
            },
        ],
    };

/// `com.mojang.blaze3d.platform.Lighting.<clinit>` (`faf.<clinit>`, bytecode
/// offsets 0–106): the six unit vectors vanilla binds as
/// `Light0_Direction` / `Light1_Direction`, each
/// `new Vector3f(x, y, z).normalize()` on the literal below.
///
/// They are *view space* vectors: vanilla transforms entity normals into view
/// space and binds the directions unchanged, so they stay put on screen while
/// the camera turns. [`EntityFxPass::write_frame_uniforms`] rotates them into
/// world space once per frame (see [`entity_light_world_direction`]) so the
/// lit lanes can dot them against the world-space normals the staged geometry
/// carries — the same dot products vanilla forms in view space.
///
/// * `DIFFUSE_LIGHT_0` — field `a`, `(0.2, 1, -0.7)`: `Lighting.setupLevel()`.
/// * `DIFFUSE_LIGHT_1` — field `b`, `(-0.2, 1, 0.7)`: `Lighting.setupLevel()`.
/// * `NETHER_DIFFUSE_LIGHT_0` — field `c`, `(0.2, 1, -0.7)` (identical to
///   `DIFFUSE_LIGHT_0`): `Lighting.setupNetherLevel()`.
/// * `NETHER_DIFFUSE_LIGHT_1` — field `d`, `(-0.2, -1, 0.7)`: the Nether's
///   *second* light points down, so undersides receive its diffuse term.
///
/// The former values here (`[0.14002801, -0.70014004, 0.70014004]` /
/// `[-0.19611614, -0.98058068, 0.0]`) were `INVENTORY_DIFFUSE_LIGHT_0/1`
/// (fields `e`/`f`, `Lighting.setupForEntityInInventory()`) — the GUI entity
/// preview pair, which lights every in-world entity from *below*.
///
/// Provenance debt: these four triples are bytecode-verified (`javap -p -c
/// -constants` against the pinned 1.21.1 jar, sha1
/// `30c73b1c5da787909b2f73340419fdf13b9def88`, normalized with JOML
/// 1.10.5's `Math.fma` + `Math.invsqrt`), but they are still literals here
/// rather than a loaded fact. The `Lighting.<clinit>` extractor belongs in
/// `tools/vanilla_graphics_facts.py` →
/// `assets/vanilla_graphics_facts_1211.json`; when it lands, this block must
/// read that artifact instead of keeping its own copy.
pub const ENTITY_DIFFUSE_LIGHT_0: [f32; 3] = [0.16169041, 0.80845207, -0.565_916_4];
pub const ENTITY_DIFFUSE_LIGHT_1: [f32; 3] = [-0.16169041, 0.80845207, 0.565_916_4];
pub const ENTITY_NETHER_DIFFUSE_LIGHT_0: [f32; 3] = [0.16169041, 0.80845207, -0.565_916_4];
pub const ENTITY_NETHER_DIFFUSE_LIGHT_1: [f32; 3] = [-0.16169041, -0.80845207, 0.565_916_4];

/// The `(Light0_Direction, Light1_Direction)` pair vanilla binds for a frame:
/// `Lighting.setupNetherLevel()` when
/// `level.effects().constantAmbientLight()` is set, `Lighting.setupLevel()`
/// otherwise (`LevelRenderer.renderLevel`, offsets 574–596).
pub const fn entity_light_directions(constant_ambient_light: bool) -> ([f32; 3], [f32; 3]) {
    if constant_ambient_light {
        (ENTITY_NETHER_DIFFUSE_LIGHT_0, ENTITY_NETHER_DIFFUSE_LIGHT_1)
    } else {
        (ENTITY_DIFFUSE_LIGHT_0, ENTITY_DIFFUSE_LIGHT_1)
    }
}

/// Frame uniform of the lit lanes: the shared [`EntityOverlayUniforms`]
/// prefix (so the lightning lane's `FxFrame` keeps reading the same buffer)
/// plus the `linear_fog` colour and the two entity light directions.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct EntityFxUniforms {
    pub view_proj: [[f32; 4]; 4],
    pub camera_pos: [f32; 4],
    pub glint: [f32; 4],
    pub glint_roll: [f32; 4],
    pub fog: [f32; 4],
    /// `FogColor`: linear RGB + the fog alpha factor `linear_fog` multiplies.
    pub fog_color: [f32; 4],
    pub light0: [f32; 4],
    pub light1: [f32; 4],
}

impl Default for EntityFxUniforms {
    fn default() -> Self {
        Self {
            view_proj: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
            camera_pos: [0.0; 4],
            glint: [0.0; 4],
            glint_roll: [0.0; 4],
            fog: [0.0; 4],
            fog_color: [0.0; 4],
            light0: [0.0; 4],
            light1: [0.0; 4],
        }
    }
}

/// One vanilla view-space light direction carried into the world space the
/// staged entity normals live in: `world = s*x + u*y + back*z` for the
/// camera's orthonormal view basis `(s, u, back)`
/// ([`crate::Camera::view_basis`]).
///
/// [`crate::Camera::view_matrix`] dots world vectors against the same basis
/// (`view = (dot(s, p), dot(u, p), dot(back, p))`), so this is the exact
/// inverse of the transform vanilla applies to entity normals through
/// `ModelViewMat` — same handedness, no sign flip. `minecraft_mix_light`
/// (`shaders/include/light.glsl`) only ever sees `dot(LightN_Direction,
/// Normal)`, and a rotation preserves that dot product, so the two spaces
/// agree.
pub fn entity_light_world_direction(camera: &crate::Camera, view: [f32; 3]) -> [f32; 3] {
    let (s, u, back) = camera.view_basis();
    [
        s[0] * view[0] + u[0] * view[1] + back[0] * view[2],
        s[1] * view[0] + u[1] * view[1] + back[1] * view[2],
        s[2] * view[0] + u[2] * view[1] + back[2] * view[2],
    ]
}

/// [`entity_light_directions`] carried into world space for `camera`.
pub fn entity_light_world_directions(
    camera: &crate::Camera,
    constant_ambient_light: bool,
) -> ([f32; 3], [f32; 3]) {
    let (light0, light1) = entity_light_directions(constant_ambient_light);
    (
        entity_light_world_direction(camera, light0),
        entity_light_world_direction(camera, light1),
    )
}

/// Assemble the lit lanes' frame uniform.
///
/// Pure — no device, no queue — so the light-pair selection and the
/// view-space → world-space rotation are testable on their own, and so
/// [`EntityFxPass::write_frame_uniforms`] cannot upload a pair that no test
/// pins. `constant_ambient_light` is the frame's
/// `level.effects().constantAmbientLight()` bit.
fn entity_fx_uniforms(
    camera: &crate::Camera,
    view_proj: [[f32; 4]; 4],
    clock_secs: f32,
    fog: (f32, f32),
    fog_color: [f32; 3],
    constant_ambient_light: bool,
) -> EntityFxUniforms {
    let base = overlay_uniforms(
        view_proj,
        camera.position,
        clock_secs,
        fog,
        DEFAULT_GLINT_OPTIONS,
    );
    let (light0, light1) = entity_light_world_directions(camera, constant_ambient_light);
    EntityFxUniforms {
        view_proj: base.view_proj,
        camera_pos: base.camera_pos,
        glint: base.glint,
        glint_roll: base.glint_roll,
        fog: base.fog,
        fog_color: [fog_color[0], fog_color[1], fog_color[2], 1.0],
        // Vanilla binds `vec3` uniforms, so the fourth lane is unused and
        // stays neutral.
        light0: [light0[0], light0[1], light0[2], 0.0],
        light1: [light1[0], light1[1], light1[2], 0.0],
    }
}

/// CPU-side staging for the lit lanes — pure data, no GPU handles.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EntityFxLitGeometry {
    pub cutout_vertices: Vec<EntityFxLitVertex>,
    pub cutout_indices: Vec<u32>,
    pub translucent_vertices: Vec<EntityFxLitVertex>,
    pub translucent_indices: Vec<u32>,
}

/// Per-lane quad ceiling shared by both lit lanes.
pub const MAX_LIT_LANE_QUADS: usize = 16_384;

impl EntityFxLitGeometry {
    /// Quad counts `(cutout, translucent)`.
    pub fn quad_counts(&self) -> (usize, usize) {
        (
            self.cutout_vertices.len() / 4,
            self.translucent_vertices.len() / 4,
        )
    }

    /// Empty every lane while retaining buffer capacity — the per-frame
    /// staging path clears and refills one retained geometry instead of
    /// assigning a fresh `Default` each frame.
    pub fn clear(&mut self) {
        self.cutout_vertices.clear();
        self.cutout_indices.clear();
        self.translucent_vertices.clear();
        self.translucent_indices.clear();
    }

    fn lane_mut(&mut self, lane: EntityFxLitLane) -> (&mut Vec<EntityFxLitVertex>, &mut Vec<u32>) {
        match lane {
            EntityFxLitLane::Cutout => (&mut self.cutout_vertices, &mut self.cutout_indices),
            EntityFxLitLane::Translucent => (
                &mut self.translucent_vertices,
                &mut self.translucent_indices,
            ),
        }
    }

    /// Stage auxiliary quads — the end-crystal and guardian beams. Their UVs
    /// are model-texture space and can leave `[0, 1)` by design (the beams
    /// scroll past the sheet edge), so they wrap with `rem_euclid` before the
    /// atlas window, matching the vanilla `REPEAT` sampler.
    pub fn build_aux(&mut self, lane: EntityFxLitLane, quads: &[EntityAuxQuad], uv: [f32; 4]) {
        let [u0, v0, u1, v1] = uv;
        let (vertices, indices) = self.lane_mut(lane);
        for quad in quads {
            if vertices.len() / 4 >= MAX_LIT_LANE_QUADS {
                break;
            }
            if !quad.vertices.iter().all(|v| {
                v.position.iter().all(|p| p.is_finite())
                    && v.normal.iter().all(|n| n.is_finite())
                    && v.color.iter().all(|c| c.is_finite())
                    && v.uv.iter().all(|t| t.is_finite())
            }) {
                continue;
            }
            let base = vertices.len() as u32;
            for vertex in &quad.vertices {
                let [u, v] = vertex.uv;
                let atlas_uv = [
                    u0 + (u1 - u0) * u.rem_euclid(1.0),
                    v0 + (v1 - v0) * v.rem_euclid(1.0),
                ];
                vertices.push(EntityFxLitVertex {
                    position: vertex.position,
                    normal: vertex.normal,
                    uv: atlas_uv,
                    color: vertex.color,
                    light: vertex.light,
                    overlay: OVERLAY_NO_OVERLAY,
                });
            }
            indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }

    /// Stage a rig mesh — the slime outer shell. Positions are mesh-local and
    /// get `origin`; UVs map straight into the atlas window (model UVs are
    /// already `[0, 1)` of the entity sheet, no scroll on this render type);
    /// `resolve_tint` is the same `entity_quad_tint` rule the lit entity
    /// stream applies, and `packed_light` the entity's single
    /// `LightTexture.pack` word vanilla forwards to every layer.
    ///
    /// The overlay lane is [`OVERLAY_NO_OVERLAY`];
    /// [`Self::build_mesh_with_overlay`] carries a hurt/white-flash colour.
    #[allow(clippy::too_many_arguments)]
    pub fn build_mesh(
        &mut self,
        lane: EntityFxLitLane,
        mesh: &ExtrudedMesh,
        origin: [f32; 3],
        tint: [f32; 3],
        resolve_tint: &dyn Fn(i32, [f32; 3]) -> [f32; 3],
        uv: [f32; 4],
        packed_light: u32,
    ) {
        self.build_mesh_with_overlay(
            lane,
            mesh,
            origin,
            tint,
            resolve_tint,
            uv,
            packed_light,
            OVERLAY_NO_OVERLAY,
        );
    }

    /// [`Self::build_mesh`] with the vanilla `OverlayTexture` colour the
    /// entity's `getOverlayCoords` resolved —
    /// [`overlay_hurt_red`] while `hurtTime > 0`, [`overlay_color`] for a
    /// creeper-swell / TNT white flash, [`OVERLAY_NO_OVERLAY`] otherwise.
    /// Vanilla forwards one `UV1` overlay word to every layer of one entity, so
    /// the colour is per mesh, not per quad.
    #[allow(clippy::too_many_arguments)]
    pub fn build_mesh_with_overlay(
        &mut self,
        lane: EntityFxLitLane,
        mesh: &ExtrudedMesh,
        origin: [f32; 3],
        tint: [f32; 3],
        resolve_tint: &dyn Fn(i32, [f32; 3]) -> [f32; 3],
        uv: [f32; 4],
        packed_light: u32,
        overlay: [f32; 4],
    ) {
        if !origin.iter().all(|v| v.is_finite()) || !tint.iter().all(|v| v.is_finite()) {
            return;
        }
        let overlay = sanitize_overlay(overlay);
        let [u0, v0, u1, v1] = uv;
        let (vertices, indices) = self.lane_mut(lane);
        for quad in &mesh.quads {
            if vertices.len() / 4 >= MAX_LIT_LANE_QUADS {
                break;
            }
            let quad_tint = resolve_tint(quad.tint_index, tint);
            if !quad_tint.iter().all(|v| v.is_finite()) {
                continue;
            }
            let positions = quad.positions.map(|point| {
                [
                    point[0] + origin[0],
                    point[1] + origin[1],
                    point[2] + origin[2],
                ]
            });
            if !positions.iter().flatten().all(|v| v.is_finite())
                || !quad.normal.iter().all(|v| v.is_finite())
                || !quad.uv.iter().flatten().all(|v| v.is_finite())
            {
                continue;
            }
            let base = vertices.len() as u32;
            for (position, [u, v]) in positions.into_iter().zip(quad.uv) {
                vertices.push(EntityFxLitVertex {
                    position,
                    normal: quad.normal,
                    uv: [u0 + (u1 - u0) * u, v0 + (v1 - v0) * v],
                    color: [quad_tint[0], quad_tint[1], quad_tint[2], 1.0],
                    light: packed_light,
                    overlay,
                });
            }
            indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
}

/// The lit lanes' WGSL: `entity.vsh`/`entity.fsh` reduced to the inputs the
/// staged geometry carries.
///
/// `minecraft_mix_light` ports `light.glsl` verbatim: each dot is clamped at
/// `0.0` (`max(0.0, dot(lightDirN, normal))`), the sum scales by
/// `MINECRAFT_LIGHT_POWER = 0.6` and adds `MINECRAFT_AMBIENT_LIGHT = 0.4`, and
/// the total saturates at `1.0` — so an unlit face keeps the `0.4` ambient
/// floor and a fully lit face reaches `1.0`, exactly like vanilla.
/// `lightMapColor` is vanilla's
/// `texelFetch(Sampler2, UV2 / 16)` — the packed light word decodes to
/// `(block, sky)` nibbles and `textureLoad`s the 16x16 table; the overlay stage
/// is `rendertype_entity_solid.fsh`'s
/// `color.rgb = mix(overlayColor.rgb, color.rgb, overlayColor.a)` on the
/// per-vertex `OverlayTexture` colour ([`overlay_color`]), where
/// [`OVERLAY_NO_OVERLAY`] is the identity; `linear_fog` is `fog.glsl`'s
/// colour-mix fog on the cylindrical metric.
pub const ENTITY_FX_LIT_WGSL: &str = megu_client_mesh::wgsl_with_srgb_decode!(
    r#"
struct FxLitFrame {
    view_proj: mat4x4<f32>,
    camera_pos: vec4<f32>,
    glint: vec4<f32>,
    glint_roll: vec4<f32>,
    fog: vec4<f32>,
    fog_color: vec4<f32>,
    light0: vec4<f32>,
    light1: vec4<f32>,
};

// The encode half of the sRGB transfer pair. `wgsl_with_srgb_decode!` supplies
// `srgb_to_linear_rgb`; the hurt/flash overlay needs the other direction
// because vanilla mixes it against gamma-space pixels. Kept inline so this
// module stays one self-contained literal (`builtin_wgsl_naga_tests` compiles
// it standalone) and identical to `megu_client_mesh::wgsl_common`'s encoder.
fn linear_to_srgb_rgb(rgb: vec3<f32>) -> vec3<f32> {
    let power_base = max(rgb, vec3<f32>(0.0));
    return select(1.055 * pow(power_base, vec3<f32>(1.0 / 2.4)) - 0.055,
                  rgb * 12.92, rgb <= vec3<f32>(0.0031308));
}

@group(0) @binding(0) var<uniform> frame: FxLitFrame;
@group(1) @binding(0) var atlas_tex: texture_2d<f32>;
@group(1) @binding(1) var atlas_sampler: sampler;
@group(2) @binding(0) var lightmap_tex: texture_2d<f32>;

struct LitVertexIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
    @location(4) light: f32,
    // Vanilla `UV1` resolved to the `OverlayTexture` texel
    // (`texelFetch(Sampler1, UV1, 0)`).
    @location(5) overlay: vec4<f32>,
};

struct LitFragment {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) normal: vec3<f32>,
    @interpolate(flat) @location(3) light: u32,
    @location(4) distance: f32,
    @location(5) overlay: vec4<f32>,
};

@vertex
fn lit_vs(vertex: LitVertexIn) -> LitFragment {
    var out: LitFragment;
    out.clip = frame.view_proj * vec4<f32>(vertex.position, 1.0);
    out.uv = vertex.uv;
    out.color = vertex.color;
    out.normal = normalize(vertex.normal);
    out.light = bitcast<u32>(vertex.light);
    out.overlay = vertex.overlay;
    let relative = vertex.position - frame.camera_pos.xyz;
    out.distance = max(length(relative.xz), abs(relative.y));
    return out;
}

// `minecraft:light.glsl` `minecraft_mix_light`.
fn mix_light(dir0: vec3<f32>, dir1: vec3<f32>, normal: vec3<f32>, color: vec4<f32>) -> vec4<f32> {
    let l0 = max(dot(dir0, normal), 0.0);
    let l1 = max(dot(dir1, normal), 0.0);
    let accum = min(1.0, (l0 + l1) * 0.6 + 0.4);
    return vec4<f32>(color.rgb * accum, color.a);
}

// `fog.glsl` `linear_fog`: colour mix, alpha preserved.
fn linear_fog(color: vec4<f32>, dist: f32, start: f32, end: f32, fog_color: vec4<f32>) -> vec4<f32> {
    if (dist <= start) {
        return color;
    }
    var factor = 1.0;
    if (dist < end) {
        factor = smoothstep(start, end, dist);
    }
    return vec4<f32>(mix(color.rgb, fog_color.rgb, factor * fog_color.a), color.a);
}

@fragment
fn lit_fs(in: LitFragment) -> @location(0) vec4<f32> {
    var color = textureSample(atlas_tex, atlas_sampler, in.uv);
    // `if (color.a < 0.1) discard;`
    if (color.a < 0.1) {
        discard;
    }
    color = color * mix_light(frame.light0.xyz, frame.light1.xyz, in.normal, in.color);
    // `rendertype_entity_solid.fsh`:
    // `color.rgb = mix(overlayColor.rgb, color.rgb, overlayColor.a);` — after
    // the vertex colour, before `color *= lightMapColor`. Vanilla mixes gamma
    // bytes (the overlay sheet and the entity atlas are both `GL_RGBA8`);
    // Megu's atlas is `Rgba8UnormSrgb`, so the round trip through the transfer
    // function is what keeps a hurt mob's red the red vanilla draws instead of
    // a linear-light approximation of it. `NO_OVERLAY` (white, alpha 1) is the
    // identity, so an unhurt entity pays no pow at all.
    if (!all(in.overlay == vec4<f32>(1.0))) {
        color = vec4<f32>(
            srgb_to_linear_rgb(mix(in.overlay.rgb, linear_to_srgb_rgb(color.rgb), in.overlay.a)),
            color.a,
        );
    }
    let light_uv = vec2<i32>(
        i32((in.light >> 4u) & 15u),
        i32((in.light >> 20u) & 15u),
    );
    color = color * textureLoad(lightmap_tex, light_uv, 0);
    return linear_fog(color, in.distance, frame.fog.x, frame.fog.y, frame.fog_color);
}
"#
);

struct EntityFxLitRing {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    vertex_capacity: usize,
    index_capacity: usize,
    index_count: u32,
}

impl EntityFxLitRing {
    fn write(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        vertices: &[EntityFxLitVertex],
        indices: &[u32],
    ) {
        if self.vertex_capacity < vertices.len() || self.index_capacity < indices.len() {
            let vertex_capacity = vertices.len().max(self.vertex_capacity * 2);
            let index_capacity = indices.len().max(self.index_capacity * 2);
            self.vertices = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("entity-fx-lit"),
                size: (vertex_capacity * std::mem::size_of::<EntityFxLitVertex>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.indices = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("entity-fx-lit"),
                size: (index_capacity * std::mem::size_of::<u32>()) as u64,
                usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.vertex_capacity = vertex_capacity;
            self.index_capacity = index_capacity;
        }
        queue.write_buffer(&self.vertices, 0, bytemuck::cast_slice(vertices));
        queue.write_buffer(&self.indices, 0, bytemuck::cast_slice(indices));
        self.index_count = indices.len() as u32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use megu_client_mesh::entity_aux_visuals::{lightning_bolt_quads, EntityAuxVertex};

    /// `glj`'s per-vertex colour — `LightningBoltRenderer` emits
    /// `(0.45, 0.45, 0.5, 0.3)` on every bolt vertex.
    const BOLT_COLOR: [f32; 4] = [0.45, 0.45, 0.5, 0.3];

    fn aux_quad(seed_offset: usize) -> EntityAuxQuad {
        let v = |i: usize| EntityAuxVertex {
            position: [i as f32, seed_offset as f32, 0.0],
            normal: [0.0, 1.0, 0.0],
            uv: [0.0, 0.0],
            color: BOLT_COLOR,
            light: 0xF000F0,
        };
        EntityAuxQuad {
            vertices: [v(0), v(1), v(2), v(3)],
        }
    }

    /// `RenderType.lightning()` (`gfh.bH`): `lightning_transparency` is
    /// `blendFunc(SRC_ALPHA, ONE)`, `write_mask_state` keeps colour *and*
    /// depth writes on, and the default `LEQUAL` depth test stays — the
    /// pipeline the pass builds must pin exactly that.
    #[test]
    fn lightning_pipeline_state_matches_vanilla_render_type() {
        let (blend, depth_write, depth_compare, cull) = EntityFxPass::LIGHTNING_PIPELINE_STATE;
        assert_eq!(blend.color.src_factor, wgpu::BlendFactor::SrcAlpha);
        assert_eq!(blend.color.dst_factor, wgpu::BlendFactor::One);
        assert!(depth_write, "write_mask_state(writeDepth = true)");
        assert_eq!(depth_compare, wgpu::CompareFunction::LessEqual);
        assert_eq!(cull, Some(wgpu::Face::Back));
    }

    /// The production staging path: `lightning_bolt_quads` output feeds
    /// `EntityFxGeometry::build_lightning` — every vanilla vertex keeps its
    /// world position and `(0.45, 0.45, 0.5, 0.3)` colour, and each quad
    /// becomes two triangles.
    #[test]
    fn lightning_geometry_preserves_vanilla_vertex_data() {
        let quads = lightning_bolt_quads(42, [10.0, 64.0, -3.0]);
        assert!(!quads.is_empty(), "seeded bolt must emit quads");
        for quad in &quads {
            for vertex in &quad.vertices {
                assert_eq!(vertex.color, BOLT_COLOR);
            }
        }
        let geometry = EntityFxGeometry::build_lightning(&quads);
        assert_eq!(geometry.lightning_vertices.len(), quads.len() * 4);
        assert_eq!(geometry.lightning_indices.len(), quads.len() * 6);
        // Spot-check the first vertex round-trips position and colour.
        let first = quads[0].vertices[0];
        let staged = geometry.lightning_vertices[0];
        assert_eq!(staged.position, first.position);
        assert_eq!(staged.color, BOLT_COLOR);
    }

    /// Non-finite vertices are dropped instead of poisoning the buffer, and
    /// the quad cap bounds the ring.
    #[test]
    fn lightning_geometry_drops_non_finite_and_caps() {
        let mut bad = aux_quad(0);
        bad.vertices[0].position[0] = f32::NAN;
        let geometry = EntityFxGeometry::build_lightning(&[bad, aux_quad(1)]);
        assert_eq!(geometry.lightning_vertices.len(), 4);

        let many = vec![aux_quad(0); MAX_LIGHTNING_QUADS + 8];
        let geometry = EntityFxGeometry::build_lightning(&many);
        assert_eq!(geometry.lightning_vertices.len(), MAX_LIGHTNING_QUADS * 4);
    }

    /// `RenderType.lightning()`'s `sortOnUpload` (`gfh.bH` →
    /// `MeshData.sortQuads`): with a camera, quads emit far-to-near by
    /// squared centroid distance; the caller-retained scratch buffers
    /// rebuild contents on the next call.
    #[test]
    fn lightning_geometry_sorts_far_to_near_like_vanilla() {
        let near = aux_quad(1);
        let far = aux_quad(10);
        let mut order = Vec::new();
        let mut keys = Vec::new();
        let mut vertices = Vec::new();
        let mut indices = Vec::new();
        EntityFxGeometry::build_lightning_into(
            &[near, far],
            Some([0.0, 0.0, 0.0]),
            &mut order,
            &mut keys,
            &mut vertices,
            &mut indices,
        );
        assert_eq!(vertices.len(), 8);
        // Centroid of each `aux_quad` is (1, seed_offset, 0): the y=10
        // quad is farther and must emit first.
        assert_eq!(vertices[0].position, [0.0, 10.0, 0.0]);
        EntityFxGeometry::build_lightning_into(
            &[far, near],
            Some([0.0, 0.0, 0.0]),
            &mut order,
            &mut keys,
            &mut vertices,
            &mut indices,
        );
        assert_eq!(vertices.len(), 8);
        assert_eq!(vertices[0].position, [0.0, 10.0, 0.0]);
        // `None` keeps input order — the unsorted `build_lightning`
        // contract the other tests pin.
        let mut order = Vec::new();
        let mut keys = Vec::new();
        let mut vertices = Vec::new();
        let mut indices = Vec::new();
        EntityFxGeometry::build_lightning_into(
            &[near, far],
            None,
            &mut order,
            &mut keys,
            &mut vertices,
            &mut indices,
        );
        assert_eq!(vertices[0].position, [0.0, 1.0, 0.0]);
    }

    /// `entity_smooth_cutout` (`gfh.k`/`bk`, end-crystal beam) and
    /// `entity_cutout_no_cull` (`gfh.e`/`be`, guardian beam): both are
    /// opaque — no transparency shard / `no_transparency` — keep the
    /// default `LEQUAL` depth test, disable culling (`av`), and keep the
    /// default `aA` write mask (colour + depth). One `Cutout` lane carries
    /// both because they share the `entity` shader family and both beams
    /// emit `NO_OVERLAY`.
    #[test]
    fn lit_cutout_lane_matches_vanilla_render_types() {
        let (blend, depth_write, depth_compare, cull) = EntityFxLitLane::Cutout.pipeline_state();
        assert!(blend.is_none(), "both beams bind no transparency shard");
        assert!(depth_write, "default aA write mask writes depth");
        assert_eq!(depth_compare, wgpu::CompareFunction::LessEqual);
        assert_eq!(cull, None, "av disables culling for both render types");
    }

    /// `entity_translucent` (`gfh.i`/`bi`, slime outer shell `gpa`):
    /// `translucent_transparency` is `blendFuncSeparate(SRC_ALPHA,
    /// ONE_MINUS_SRC_ALPHA, ONE, ONE_MINUS_SRC_ALPHA)`, the default `aA`
    /// write mask still writes depth, `LEQUAL` stays, `av` disables cull.
    #[test]
    fn lit_translucent_lane_matches_vanilla_render_type() {
        let (blend, depth_write, depth_compare, cull) =
            EntityFxLitLane::Translucent.pipeline_state();
        let blend = blend.expect("entity_translucent binds translucent_transparency");
        assert_eq!(blend.color.src_factor, wgpu::BlendFactor::SrcAlpha);
        assert_eq!(blend.color.dst_factor, wgpu::BlendFactor::OneMinusSrcAlpha);
        assert_eq!(blend.alpha.src_factor, wgpu::BlendFactor::One);
        assert_eq!(blend.alpha.dst_factor, wgpu::BlendFactor::OneMinusSrcAlpha);
        assert!(depth_write);
        assert_eq!(depth_compare, wgpu::CompareFunction::LessEqual);
        assert_eq!(cull, None);
    }

    /// `gkx.a`/`gke.a` beam UVs leave `[0, 1)` by design (the beams scroll
    /// past the sheet edge): `build_aux` wraps them with `rem_euclid`
    /// before resolving the atlas window — the vanilla `REPEAT` sampler —
    /// while position, normal, colour and packed light pass through.
    #[test]
    fn lit_aux_geometry_wraps_uvs_and_preserves_vertex_facts() {
        let mut quad = aux_quad(0);
        quad.vertices[0].uv = [-0.25, 1.5];
        let mut geometry = EntityFxLitGeometry::default();
        geometry.build_aux(EntityFxLitLane::Cutout, &[quad], [0.1, 0.2, 0.3, 0.4]);
        assert_eq!(geometry.quad_counts(), (1, 0));
        let staged = geometry.cutout_vertices[0];
        // (-0.25, 1.5) rem_euclid -> (0.75, 0.5); window [0.1,0.3]x[0.2,0.4].
        assert!((staged.uv[0] - (0.1 + 0.2 * 0.75)).abs() < 1e-6);
        assert!((staged.uv[1] - (0.2 + 0.2 * 0.5)).abs() < 1e-6);
        assert_eq!(staged.color, BOLT_COLOR);
        assert_eq!(staged.light, 0xF000F0);
        assert_eq!(staged.normal, [0.0, 1.0, 0.0]);
        assert_eq!(geometry.cutout_indices.len(), 6);
    }

    /// `gpa`/`entity_translucent`: the slime shell re-stages rig quads —
    /// `build_mesh` offsets mesh-local positions by the entity origin,
    /// resolves the rig tint through the same `entity_quad_tint` rule the
    /// lit stream applies, maps model UVs into the atlas window, and
    /// stamps the entity's single packed-light word on every vertex.
    #[test]
    fn lit_mesh_geometry_offsets_tints_and_lights_shell_quads() {
        use megu_client_mesh::vanilla_plus_3d::{ExtrudedMesh, ExtrudedQuad};
        let mesh = ExtrudedMesh {
            quads: vec![ExtrudedQuad {
                positions: [
                    [0.0, 0.0, 0.0],
                    [1.0, 0.0, 0.0],
                    [1.0, 1.0, 0.0],
                    [0.0, 1.0, 0.0],
                ],
                normal: [0.0, 1.0, 0.0],
                uv: [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
                tint_index: 7,
            }],
        };
        let mut geometry = EntityFxLitGeometry::default();
        geometry.build_mesh(
            EntityFxLitLane::Translucent,
            &mesh,
            [10.0, 64.0, -2.0],
            [0.25, 0.5, 0.75],
            &|index, base| {
                assert_eq!(index, 7, "the rig's tint index reaches the resolver");
                [base[0] * 2.0, base[1], base[2]]
            },
            [0.2, 0.2, 0.6, 0.6],
            0xF000F0,
        );
        assert_eq!(geometry.quad_counts(), (0, 1));
        let staged = geometry.translucent_vertices[1];
        assert_eq!(staged.position, [11.0, 64.0, -2.0]);
        assert!((staged.color[0] - 0.5).abs() < 1e-6);
        assert_eq!(staged.color[3], 1.0);
        assert_eq!(staged.light, 0xF000F0);
        // uv (1.0, 0.0) -> window [0.2,0.2]-[0.6,0.6] -> (0.6, 0.2).
        assert!((staged.uv[0] - 0.6).abs() < 1e-6);
        assert!((staged.uv[1] - 0.2).abs() < 1e-6);
        assert_eq!(geometry.translucent_indices.len(), 6);
    }

    // -----------------------------------------------------------------
    // Vanilla `OverlayTexture` (`gqc`) — hurt red + white flash
    // -----------------------------------------------------------------

    /// `gqc`'s sheet, cell by cell: rows `v < 8` are the constant
    /// `0xB20000FF` (red `0xFF0000`, alpha `178/255 = 0.698`) with **no** `u`
    /// ramp, rows `v >= 8` are white with
    /// `alpha = (int)((1.0f - u/15.0f * 0.75f) * 255.0f)`. `NO_OVERLAY` is
    /// `pack(0, 10) = 0x000a0000` and the hurt/normal `v`s are `3`/`10`.
    #[test]
    fn overlay_texture_rows_match_the_pinned_bytecode() {
        assert_eq!(OVERLAY_EDGE, 16);
        assert_eq!(OVERLAY_RED_ROWS, 8);
        assert_eq!(overlay_v(true), 3);
        assert_eq!(overlay_v(false), 10);
        assert_eq!(overlay_pack(0, 10), 0x000a_0000);
        assert_eq!(overlay_pack(7, 3), 7 | (3 << 16));
        // `u(float)` is `(int)(f * 15)` — a truncating cast, not a round.
        assert_eq!(overlay_u(0.0), 0);
        assert_eq!(overlay_u(0.5), 7);
        assert_eq!(overlay_u(1.0), 15);
        assert_eq!(overlay_u(0.999), 14);
        assert_eq!(overlay_u(f32::NAN), 0);
        // The red rows: one constant texel, identical in every column.
        let hurt = [1.0, 0.0, 0.0, 178.0 / 255.0];
        for u in 0..16 {
            assert_eq!(overlay_texel(u, 3), hurt, "hurt row column {u}");
        }
        assert_eq!(overlay_hurt_red(), hurt);
        // The white rows: alpha falls as the flash progresses.
        assert_eq!(overlay_texel(0, 10), [1.0, 1.0, 1.0, 1.0]);
        assert_eq!(
            overlay_texel(15, 10),
            [1.0, 1.0, 1.0, 63.0 / 255.0],
            "u = 15 -> (1 - 0.75) * 255 = 63"
        );
        assert!((overlay_texel(15, 10)[3] - 0.247_058_82).abs() < 1.0e-6);
        // `getOverlayCoords`: healthy at progress 0 is the identity, hurt is
        // the red row whatever the flash progress is.
        assert_eq!(overlay_color(0.0, false), OVERLAY_NO_OVERLAY);
        assert_eq!(overlay_color(1.0, true), hurt);
        assert_eq!(overlay_color(1.0, false), overlay_texel(15, 10));
        // A hurt entity is the same red at every swell stage, and a healthy
        // one follows the white row.
        for step in 0..=10 {
            let progress = step as f32 / 10.0;
            assert_eq!(entity_overlay(10, progress), hurt);
            assert_eq!(entity_overlay(0, progress), overlay_color(progress, false));
        }
        assert_eq!(entity_overlay(0, 0.0), OVERLAY_NO_OVERLAY);
    }

    /// `rendertype_entity_solid.fsh`'s `mix(overlay.rgb, color.rgb,
    /// overlay.a)`: a hurt mob keeps `69.8%` albedo and gains `30.2%` pure red
    /// (the retired albedo *multiply* `[1, 0.45, 0.45]` made it dark pink),
    /// and the creeper/TNT white flash whitens by the `(1 - u/15 * 0.75)`
    /// complement.
    #[test]
    fn overlay_mix_is_vanilla_hurt_red_and_white_flash() {
        // Identity: `mix(white, color, 1.0) == color`.
        assert_eq!(
            overlay_mix(OVERLAY_NO_OVERLAY, [0.25, 0.5, 0.75]),
            [0.25, 0.5, 0.75]
        );
        // Hurt: `0.69803923` albedo + `0.30196078` red.
        let hurt = overlay_mix(overlay_hurt_red(), [0.5, 0.5, 0.5]);
        let alpha = 178.0 / 255.0;
        assert!((hurt[0] - (1.0 - 0.5 * alpha)).abs() < 1.0e-6, "{hurt:?}");
        assert!((hurt[1] - 0.5 * alpha).abs() < 1.0e-6, "{hurt:?}");
        assert!((hurt[2] - 0.5 * alpha).abs() < 1.0e-6, "{hurt:?}");
        // A black albedo becomes `30.2%` red, never black: the overlay is a
        // lerp toward red, not a multiply.
        let dark = overlay_mix(overlay_hurt_red(), [0.0, 0.0, 0.0]);
        assert!((dark[0] - (1.0 - alpha)).abs() < 1.0e-6, "{dark:?}");
        assert!(dark[0] > 0.29 && dark[0] < 0.31, "{dark:?}");
        // White flash at full swell: `alpha = 63/255` leaves `24.7%` albedo and
        // `75.3%` white.
        let flash = overlay_mix(overlay_color(1.0, false), [0.0, 0.0, 0.0]);
        let white = 63.0 / 255.0;
        assert!((flash[0] - (1.0 - white)).abs() < 1.0e-6, "{flash:?}");
        assert!((flash[1] - flash[0]).abs() < 1.0e-9);
        // No flash progress: the overlay is white with alpha 1 -> identity.
        assert_eq!(
            overlay_mix(overlay_color(0.0, false), [0.1, 0.2, 0.3]),
            [0.1, 0.2, 0.3]
        );
    }

    /// The staging path, not just the model: `build_mesh_with_overlay` stamps
    /// the hurt colour on every vertex of the mesh while `build_mesh` keeps
    /// `NO_OVERLAY`, and the vertex layout carries the new attribute at
    /// `@location(5)` so the shader can read it.
    #[test]
    fn lit_staging_carries_the_overlay_colour_per_vertex() {
        use megu_client_mesh::vanilla_plus_3d::{ExtrudedMesh, ExtrudedQuad};
        let mesh = ExtrudedMesh {
            quads: vec![ExtrudedQuad {
                positions: [
                    [0.0, 0.0, 0.0],
                    [1.0, 0.0, 0.0],
                    [1.0, 1.0, 0.0],
                    [0.0, 1.0, 0.0],
                ],
                normal: [0.0, 1.0, 0.0],
                uv: [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
                tint_index: -1,
            }],
        };
        let resolve = |_index: i32, base: [f32; 3]| base;
        let mut plain = EntityFxLitGeometry::default();
        plain.build_mesh(
            EntityFxLitLane::Translucent,
            &mesh,
            [0.0; 3],
            [1.0; 3],
            &resolve,
            [0.0, 0.0, 1.0, 1.0],
            0,
        );
        assert!(
            plain
                .translucent_vertices
                .iter()
                .all(|vertex| vertex.overlay == OVERLAY_NO_OVERLAY),
            "an unhurt shell must not gain an overlay"
        );
        let mut hurt = EntityFxLitGeometry::default();
        hurt.build_mesh_with_overlay(
            EntityFxLitLane::Translucent,
            &mesh,
            [0.0; 3],
            [1.0; 3],
            &resolve,
            [0.0, 0.0, 1.0, 1.0],
            0,
            overlay_hurt_red(),
        );
        assert_eq!(hurt.translucent_vertices.len(), 4);
        assert!(
            hurt.translucent_vertices
                .iter()
                .all(|vertex| vertex.overlay == overlay_hurt_red()),
            "every vertex of a hurt mesh carries the red row"
        );
        // A non-finite overlay fails closed to the identity rather than
        // poisoning the shared vertex buffer.
        let mut sanitized = EntityFxLitGeometry::default();
        sanitized.build_mesh_with_overlay(
            EntityFxLitLane::Translucent,
            &mesh,
            [0.0; 3],
            [1.0; 3],
            &resolve,
            [0.0, 0.0, 1.0, 1.0],
            0,
            [f32::NAN, 0.0, 0.0, 1.0],
        );
        assert!(sanitized
            .translucent_vertices
            .iter()
            .all(|vertex| vertex.overlay == OVERLAY_NO_OVERLAY));
        // The vertex stream carries the attribute the shader reads.
        let overlay_attr = ENTITY_FX_LIT_VERTEX_LAYOUT
            .attributes
            .iter()
            .find(|attr| attr.shader_location == 5)
            .expect("the overlay attribute must exist");
        assert_eq!(overlay_attr.format, wgpu::VertexFormat::Float32x4);
        assert_eq!(overlay_attr.offset, 52);
        assert_eq!(
            std::mem::size_of::<EntityFxLitVertex>(),
            ENTITY_FX_LIT_VERTEX_LAYOUT.array_stride as usize
        );
        for needle in [
            "@location(5) overlay: vec4<f32>,",
            "mix(in.overlay.rgb, linear_to_srgb_rgb(color.rgb), in.overlay.a)",
            "out.overlay = vertex.overlay;",
        ] {
            assert!(ENTITY_FX_LIT_WGSL.contains(needle), "WGSL lost `{needle}`");
        }
    }

    // -----------------------------------------------------------------
    // Entity two-light diffuse directions (`Lighting.<clinit>`)
    // -----------------------------------------------------------------

    /// The raw `new Vector3f(x, y, z)` literals `Lighting.<clinit>` feeds
    /// `Vector3f.normalize()`, in bytecode order (`javap -p -c -constants`
    /// against the pinned 1.21.1 jar, sha1
    /// `30c73b1c5da787909b2f73340419fdf13b9def88`, class `faf`, offsets
    /// 0–106). Kept here as the *oracle input*, never as production data.
    const VANILLA_LIGHTING_CLINIT_LITERALS: [(&str, [f32; 3]); 4] = [
        ("DIFFUSE_LIGHT_0 (field a)", [0.2, 1.0, -0.7]),
        ("DIFFUSE_LIGHT_1 (field b)", [-0.2, 1.0, 0.7]),
        ("NETHER_DIFFUSE_LIGHT_0 (field c)", [0.2, 1.0, -0.7]),
        ("NETHER_DIFFUSE_LIGHT_1 (field d)", [-0.2, -1.0, 0.7]),
    ];

    /// `java.lang.Math.fma` on f32 — `org.joml.Math.fma` delegates to it when
    /// `Runtime.HAS_Math_fma` is set, which it is on every JDK 9+ runtime
    /// 1.21.1 supports. An exact f32 product plus an f32 addend fits a
    /// `double` without rounding, so widening is a faithful fma.
    fn fma32(a: f32, b: f32, c: f32) -> f32 {
        (f64::from(a) * f64::from(b) + f64::from(c)) as f32
    }

    /// `org.joml.Vector3f.normalize()`: `1.0f / (float) Math.sqrt(lengthSquared())`
    /// (`org.joml.Math.invsqrt`) times each component, with
    /// `lengthSquared() = Math.fma(x, x, Math.fma(y, y, z * z))`.
    fn joml_normalize(v: [f32; 3]) -> [f32; 3] {
        let [x, y, z] = v;
        let length_sq = fma32(x, x, fma32(y, y, z * z));
        let inv = 1.0f32 / (length_sq as f64).sqrt() as f32;
        [x * inv, y * inv, z * inv]
    }

    /// `shaders/include/light.glsl` `minecraft_mix_light` — the CPU oracle for
    /// the `lit_fs` formula. `mix_light_formula_matches_vanilla_light_glsl`
    /// pins the WGSL source to the same expression so this port cannot drift
    /// away from the shader it stands in for.
    fn mix_light(dir0: [f32; 3], dir1: [f32; 3], normal: [f32; 3]) -> f32 {
        let dot = |d: [f32; 3], n: [f32; 3]| d[0] * n[0] + d[1] * n[1] + d[2] * n[2];
        let light0 = dot(dir0, normal).max(0.0);
        let light1 = dot(dir1, normal).max(0.0);
        ((light0 + light1) * 0.6 + 0.4).min(1.0)
    }

    fn bits(v: [f32; 3]) -> [u32; 3] {
        [v[0].to_bits(), v[1].to_bits(), v[2].to_bits()]
    }

    /// The four production constants are exactly
    /// `Lighting.<clinit>`'s `new Vector3f(...).normalize()` results — bit for
    /// bit, under JOML 1.10.5's `fma`/`invsqrt` normalization, not a
    /// re-derived approximation. The Nether's first light is the *same*
    /// object value as the level's first light (vanilla constructs it twice
    /// from the same literal) and only the second light's `y` flips.
    #[test]
    fn entity_light_directions_are_lighting_clinit_values() {
        let rows = [
            (
                "DIFFUSE_LIGHT_0 (field a)",
                VANILLA_LIGHTING_CLINIT_LITERALS[0].1,
                ENTITY_DIFFUSE_LIGHT_0,
            ),
            (
                "DIFFUSE_LIGHT_1 (field b)",
                VANILLA_LIGHTING_CLINIT_LITERALS[1].1,
                ENTITY_DIFFUSE_LIGHT_1,
            ),
            (
                "NETHER_DIFFUSE_LIGHT_0 (field c)",
                VANILLA_LIGHTING_CLINIT_LITERALS[2].1,
                ENTITY_NETHER_DIFFUSE_LIGHT_0,
            ),
            (
                "NETHER_DIFFUSE_LIGHT_1 (field d)",
                VANILLA_LIGHTING_CLINIT_LITERALS[3].1,
                ENTITY_NETHER_DIFFUSE_LIGHT_1,
            ),
        ];
        for (name, literal, actual) in rows {
            assert_eq!(bits(actual), bits(joml_normalize(literal)), "{name}");
        }
        assert_eq!(
            ENTITY_DIFFUSE_LIGHT_0, ENTITY_NETHER_DIFFUSE_LIGHT_0,
            "both dimensions share the first light"
        );
        assert_eq!(
            [
                ENTITY_DIFFUSE_LIGHT_1[0],
                -ENTITY_DIFFUSE_LIGHT_1[1],
                ENTITY_DIFFUSE_LIGHT_1[2]
            ],
            ENTITY_NETHER_DIFFUSE_LIGHT_1,
            "the Nether pair differs only in the second light's y sign"
        );
        for (name, v) in [
            ("DIFFUSE_LIGHT_0", ENTITY_DIFFUSE_LIGHT_0),
            ("DIFFUSE_LIGHT_1", ENTITY_DIFFUSE_LIGHT_1),
            ("NETHER_DIFFUSE_LIGHT_1", ENTITY_NETHER_DIFFUSE_LIGHT_1),
        ] {
            let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            assert!((len - 1.0).abs() < 1e-6, "{name} is unit length: {len}");
        }
        // The pair that was here before this fix: vanilla's *inventory*
        // (GUI entity preview) lights, which point down.
        let inventory = [
            joml_normalize([0.2, -1.0, 1.0]),
            joml_normalize([-0.2, -1.0, 0.0]),
        ];
        assert!(inventory[0][1] < 0.0 && inventory[1][1] < 0.0);
        assert!(
            bits(ENTITY_DIFFUSE_LIGHT_0) != bits(inventory[0]),
            "the level pair must not be the inventory pair"
        );
    }

    /// The selection helper follows the frame's `constantAmbientLight` bit:
    /// `false` → `Lighting.setupLevel()` (both lights above the horizon),
    /// `true` → `Lighting.setupNetherLevel()` (the second light points down).
    #[test]
    fn entity_light_pair_selection_follows_constant_ambient_light() {
        let level = entity_light_directions(false);
        assert_eq!(
            level,
            (ENTITY_DIFFUSE_LIGHT_0, ENTITY_DIFFUSE_LIGHT_1),
            "overworld/end bind DIFFUSE_LIGHT_0/1"
        );
        assert!(level.0[1] > 0.0 && level.1[1] > 0.0);

        let nether = entity_light_directions(true);
        assert_eq!(
            nether,
            (ENTITY_NETHER_DIFFUSE_LIGHT_0, ENTITY_NETHER_DIFFUSE_LIGHT_1),
            "the Nether binds NETHER_DIFFUSE_LIGHT_0/1"
        );
        assert!(nether.0[1] > 0.0 && nether.1[1] < 0.0);
        assert_ne!(level, nether);
    }

    /// Overworld/End: an upward-facing normal is fully lit (`1.0`) and a
    /// downward-facing one falls to the `0.4` ambient floor. The old
    /// inventory pair inverts this — top faces at `0.4`, undersides at `1.0`
    /// — so this test fails against the pre-fix constants (asserted below as
    /// an explicit negative control).
    #[test]
    fn overworld_up_face_is_brighter_than_down_face() {
        let (light0, light1) = entity_light_directions(false);
        let up = mix_light(light0, light1, [0.0, 1.0, 0.0]);
        let down = mix_light(light0, light1, [0.0, -1.0, 0.0]);
        assert!((up - 1.0).abs() < 1e-6, "up face saturates: {up}");
        assert!((down - 0.4).abs() < 1e-6, "down face keeps ambient: {down}");
        assert!(up > down, "{up} must exceed {down}");

        // Negative control: the retired inventory pair (vanilla's GUI entity
        // preview lights) produces the inverted result this fix removes.
        let inventory = [
            joml_normalize([0.2, -1.0, 1.0]),
            joml_normalize([-0.2, -1.0, 0.0]),
        ];
        let inventory_up = mix_light(inventory[0], inventory[1], [0.0, 1.0, 0.0]);
        let inventory_down = mix_light(inventory[0], inventory[1], [0.0, -1.0, 0.0]);
        assert!(
            inventory_up < inventory_down,
            "inventory lights lit from below: up {inventory_up} down {inventory_down}"
        );
    }

    /// Nether: the second light's `-1` y makes the response symmetric —
    /// upward and downward normals both receive one light's full diffuse
    /// term — so undersides are strictly brighter than the Overworld's `0.4`
    /// ambient floor while tops stay lit.
    #[test]
    fn nether_second_light_lights_undersides() {
        let (nether0, nether1) = entity_light_directions(true);
        let up = mix_light(nether0, nether1, [0.0, 1.0, 0.0]);
        let down = mix_light(nether0, nether1, [0.0, -1.0, 0.0]);
        assert!(
            (up - down).abs() < 1e-6,
            "the Nether's up/down response is symmetric: up {up} down {down}"
        );

        let (level0, level1) = entity_light_directions(false);
        let overworld_down = mix_light(level0, level1, [0.0, -1.0, 0.0]);
        assert!(
            down > overworld_down,
            "Nether underside {down} must beat the Overworld floor {overworld_down}"
        );
        assert!(
            up < mix_light(level0, level1, [0.0, 1.0, 0.0]),
            "one light per side is dimmer than the Overworld's two"
        );
    }

    /// The uniform the lit lanes upload carries the selected pair, rotated
    /// into world space. Two properties matter: the rotation preserves
    /// `dot(light, normal)` (so a world-space normal grades exactly like
    /// vanilla's view-space one), and the Nether bit really reaches the
    /// uniform.
    #[test]
    fn frame_uniform_carries_the_selected_pair_in_world_space() {
        let camera = crate::Camera {
            position: [8.0, 70.0, 8.0],
            yaw_deg: 35.0,
            pitch_deg: -22.0,
            roll_rad: 0.13,
            ..crate::Camera::default()
        };
        let view_proj = camera.view_matrix();
        let level = entity_fx_uniforms(
            &camera,
            view_proj,
            1.5,
            (32.0, 96.0),
            [0.5, 0.6, 0.9],
            false,
        );
        let nether =
            entity_fx_uniforms(&camera, view_proj, 1.5, (32.0, 96.0), [0.5, 0.6, 0.9], true);

        let assert_vec3_close = |actual: [f32; 4], expected: [f32; 3]| {
            for i in 0..3 {
                assert!(
                    (actual[i] - expected[i]).abs() <= 1e-6,
                    "axis {i}: actual={} expected={}",
                    actual[i],
                    expected[i]
                );
            }
            assert_eq!(actual[3], 0.0, "vanilla binds a vec3 uniform");
        };

        let expected = entity_light_world_directions(&camera, false);
        assert_vec3_close(level.light0, expected.0);
        assert_vec3_close(level.light1, expected.1);

        let expected_nether = entity_light_world_directions(&camera, true);
        assert_vec3_close(nether.light0, expected_nether.0);
        assert_vec3_close(nether.light1, expected_nether.1);
        assert_ne!(
            level.light1, nether.light1,
            "the Nether bit reaches the UBO"
        );

        // World-space normal of the world "up" axis, expressed in the view
        // space the vanilla directions live in.
        let (s, u, back) = camera.view_basis();
        let world_up = [0.0, 1.0, 0.0];
        let view_up = [
            s[0] * world_up[0] + s[1] * world_up[1] + s[2] * world_up[2],
            u[0] * world_up[0] + u[1] * world_up[1] + u[2] * world_up[2],
            back[0] * world_up[0] + back[1] * world_up[1] + back[2] * world_up[2],
        ];
        let view_accum = mix_light(ENTITY_DIFFUSE_LIGHT_0, ENTITY_DIFFUSE_LIGHT_1, view_up);
        let world_accum = mix_light(
            [level.light0[0], level.light0[1], level.light0[2]],
            [level.light1[0], level.light1[1], level.light1[2]],
            world_up,
        );
        assert!(
            (view_accum - world_accum).abs() < 1e-6,
            "view-space {view_accum} and world-space {world_accum} agree"
        );

        // With the camera looking level (view basis = world basis), a
        // world-up face is fully lit — vanilla's directions are view-space,
        // so this is the frame where the two spaces coincide exactly.
        let level_camera = crate::Camera {
            yaw_deg: 0.0,
            pitch_deg: 0.0,
            roll_rad: 0.0,
            ..crate::Camera::default()
        };
        let level_uniforms = entity_fx_uniforms(
            &level_camera,
            view_proj,
            1.5,
            (32.0, 96.0),
            [0.5, 0.6, 0.9],
            false,
        );
        let level_dirs = entity_light_world_directions(&level_camera, false);
        for (actual, expected) in [
            (
                [
                    level_uniforms.light0[0],
                    level_uniforms.light0[1],
                    level_uniforms.light0[2],
                ],
                ENTITY_DIFFUSE_LIGHT_0,
            ),
            (
                [
                    level_uniforms.light1[0],
                    level_uniforms.light1[1],
                    level_uniforms.light1[2],
                ],
                ENTITY_DIFFUSE_LIGHT_1,
            ),
        ] {
            for lane in 0..3 {
                assert!(
                    (actual[lane] - expected[lane]).abs() < 1e-6,
                    "a level camera leaves the view-space directions untouched: {actual:?} vs {expected:?}"
                );
            }
        }
        assert_eq!(
            level_dirs,
            entity_light_directions(false),
            "the world-space pair is the selected pair under a level camera"
        );
        let up = mix_light(
            [
                level_uniforms.light0[0],
                level_uniforms.light0[1],
                level_uniforms.light0[2],
            ],
            [
                level_uniforms.light1[0],
                level_uniforms.light1[1],
                level_uniforms.light1[2],
            ],
            world_up,
        );
        assert!(
            (up - 1.0).abs() < 1e-6,
            "a world-up face is fully lit: {up}"
        );
    }

    /// `lit_fs` reads exactly the two uniform lanes the builder writes, and
    /// its `mix_light` is vanilla `light.glsl` — per-light `max(0, dot)`
    /// clamps, `0.6` power, `0.4` ambient, `min(1.0)` saturation. This pins
    /// the CPU oracle above to the shader it stands in for.
    #[test]
    fn mix_light_formula_matches_vanilla_light_glsl() {
        let wgsl = ENTITY_FX_LIT_WGSL;
        for needle in [
            "let l0 = max(dot(dir0, normal), 0.0);",
            "let l1 = max(dot(dir1, normal), 0.0);",
            "let accum = min(1.0, (l0 + l1) * 0.6 + 0.4);",
            "mix_light(frame.light0.xyz, frame.light1.xyz, in.normal, in.color)",
        ] {
            assert!(wgsl.contains(needle), "WGSL lost `{needle}`");
        }
    }

    /// Production wiring: `write_frame_uniforms` uploads the uniform built by
    /// [`entity_fx_uniforms`] from `self.constant_ambient_light`, and the
    /// builder takes the pair from [`entity_light_world_directions`]. The
    /// pass itself needs a `wgpu` device, so this is the static half of the
    /// proof; `frame_uniform_carries_the_selected_pair_in_world_space` is the
    /// behavioural half.
    #[test]
    fn write_frame_uniforms_uploads_the_selected_light_pair() {
        let source = include_str!("entity_fx_pass.rs");
        let body = source
            .split("pub fn write_frame_uniforms(")
            .nth(1)
            .expect("write_frame_uniforms exists");
        let body = body
            .split("pub fn set_constant_ambient_light")
            .next()
            .unwrap();
        assert!(
            body.contains("entity_fx_uniforms("),
            "write_frame_uniforms must upload the tested builder"
        );
        assert!(
            body.contains("self.constant_ambient_light,"),
            "write_frame_uniforms must pass the frame's constantAmbientLight bit"
        );
        assert!(
            body.contains("bytemuck::bytes_of(&uniforms)"),
            "the built uniform is what reaches the buffer"
        );
        let builder = source
            .split("fn entity_fx_uniforms(")
            .nth(1)
            .expect("entity_fx_uniforms exists");
        let builder = builder.split("/// CPU-side staging").next().unwrap();
        assert!(
            builder.contains("entity_light_world_directions(camera, constant_ambient_light)"),
            "the builder must select the pair from the frame bit"
        );
    }
}
