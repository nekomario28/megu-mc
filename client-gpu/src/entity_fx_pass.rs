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
    pub fn write_frame_uniforms(
        &mut self,
        queue: &wgpu::Queue,
        camera: &crate::Camera,
        view_proj: [[f32; 4]; 4],
        clock_secs: f32,
        fog: (f32, f32),
        fog_color: [f32; 3],
    ) {
        let base = overlay_uniforms(
            view_proj,
            camera.position,
            clock_secs,
            fog,
            DEFAULT_GLINT_OPTIONS,
        );
        // Vanilla's `Light0/1_Direction` uniforms live in view space; the
        // staged normals are world space, so the directions rotate by the
        // camera basis once per frame — `world = s*x + u*y + back*z` for an
        // orthonormal view basis `(s, u, back)`.
        let (s, u, back) = camera.view_basis();
        let to_world = |dir: [f32; 3]| {
            [
                s[0] * dir[0] + u[0] * dir[1] + back[0] * dir[2],
                s[1] * dir[0] + u[1] * dir[1] + back[1] * dir[2],
                s[2] * dir[0] + u[2] * dir[1] + back[2] * dir[2],
            ]
        };
        let light0 = to_world(ENTITY_LIGHT0_DIRECTION);
        let light1 = to_world(ENTITY_LIGHT1_DIRECTION);
        let uniforms = EntityFxUniforms {
            view_proj: base.view_proj,
            camera_pos: base.camera_pos,
            glint: base.glint,
            glint_roll: base.glint_roll,
            fog: base.fog,
            fog_color: [fog_color[0], fog_color[1], fog_color[2], 1.0],
            light0: [light0[0], light0[1], light0[2], 0.0],
            light1: [light1[0], light1[1], light1[2], 0.0],
        };
        queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));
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

/// One lit-lane vertex: world position, world normal, atlas UV, vertex colour
/// and the packed `LightTexture.pack` word — the `ENTITY` vertex format's
/// `POSITION / NORMAL / UV0 / COLOR / UV2` reduced to what the shader reads.
/// `light` rides a `Float32` attribute: the bits are the packed word and the
/// shader `bitcast`s them back, keeping the vertex stage integer-free.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct EntityFxLitVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub color: [f32; 4],
    pub light: u32,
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
        ],
    };

/// `Light0_Direction` / `Light1_Direction` as the entity render types bind
/// them (`setShaderLights(0.2, -1, 1, -0.2, -1, 0)` normalized): unit
/// vectors in *view* space — vanilla transforms entity normals into view
/// space, so these directions stay constant on screen while the camera
/// turns. [`EntityFxPass::write_frame_uniforms`] rotates them into world
/// space once per frame so the lit lanes can dot them against the
/// world-space normals the staged geometry carries.
pub const ENTITY_LIGHT0_DIRECTION: [f32; 3] = [0.14002801, -0.70014004, 0.70014004];
pub const ENTITY_LIGHT1_DIRECTION: [f32; 3] = [-0.19611614, -0.98058068, 0.0];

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
        if !origin.iter().all(|v| v.is_finite()) || !tint.iter().all(|v| v.is_finite()) {
            return;
        }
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
                });
            }
            indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
}

/// The lit lanes' WGSL: `entity.vsh`/`entity.fsh` reduced to the inputs the
/// staged geometry carries.
///
/// `minecraft_mix_light` ports `light.glsl` (`MINECRAFT_LIGHT_POWER = 0.6`,
/// `MINECRAFT_AMBIENT_LIGHT = 0.4`); `lightMapColor` is vanilla's
/// `texelFetch(Sampler2, UV2 / 16)` — the packed light word decodes to
/// `(block, sky)` nibbles and `textureLoad`s the 16x16 table; the overlay
/// stage is the identity because every staged draw emits `NO_OVERLAY`
/// (white `(0, 0)` texel) — the same value vanilla produces; `linear_fog` is
/// `fog.glsl`'s colour-mix fog on the cylindrical metric.
pub const ENTITY_FX_LIT_WGSL: &str = r#"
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
};

struct LitFragment {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) normal: vec3<f32>,
    @interpolate(flat) @location(3) light: u32,
    @location(4) distance: f32,
};

@vertex
fn lit_vs(vertex: LitVertexIn) -> LitFragment {
    var out: LitFragment;
    out.clip = frame.view_proj * vec4<f32>(vertex.position, 1.0);
    out.uv = vertex.uv;
    out.color = vertex.color;
    out.normal = normalize(vertex.normal);
    out.light = bitcast<u32>(vertex.light);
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
    // `NO_OVERLAY`: overlay texel `(0, 0)` is white, so the vanilla
    // `mix(overlayColor.rgb, color.rgb, overlayColor.a)` is the identity.
    let light_uv = ivec2<i32>(
        i32((in.light >> 4u) & 15u),
        i32((in.light >> 20u) & 15u),
    );
    color = color * textureLoad(lightmap_tex, light_uv, 0);
    return linear_fog(color, in.distance, frame.fog.x, frame.fog.y, frame.fog_color);
}
"#;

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
}
