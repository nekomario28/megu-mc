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
//! `megu_client_mesh::entity_aux_visuals::lightning_bolt_quads`; this pass is
//! the render-type-faithful consumer of those [`EntityAuxQuad`]s.
//!
//! Deferred: `entity_smooth_cutout` (end-crystal beam),
//! `entity_cutout_no_cull` (guardian beam), `energy_swirl` (charged creeper)
//! and `entity_translucent` (slime outer shell) — the textured/lightmapped
//! lanes that share this module's staging shape.

use megu_client_mesh::entity_aux_visuals::EntityAuxQuad;

use crate::entity_overlay_pass::{overlay_uniforms, EntityOverlayUniforms, DEFAULT_GLINT_OPTIONS};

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
        let vertices = &mut geometry.lightning_vertices;
        let indices = &mut geometry.lightning_indices;
        for quad in quads {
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
        geometry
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

/// GPU-resident lightning lane: one vertex/index ring plus the uniform.
pub struct EntityFxPass {
    pipeline: wgpu::RenderPipeline,
    uniform_buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    ring: Option<EntityFxRing>,
    quad_count: usize,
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
    /// Build the lightning pipeline against `target_format` with the composed
    /// pass's depth contract.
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
                        std::mem::size_of::<EntityOverlayUniforms>() as u64,
                    ),
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("entity-fx-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("entity-fx-wgsl"),
            source: wgpu::ShaderSource::Wgsl(ENTITY_FX_WGSL.into()),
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
            cache: None,
        });
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("entity-fx-uniforms"),
            size: std::mem::size_of::<EntityOverlayUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let uniforms = EntityOverlayUniforms::default();
        queue.write_buffer(&uniform_buffer, 0, bytemuck::bytes_of(&uniforms));
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("entity-fx-bg"),
            layout: &bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buffer.as_entire_binding(),
            }],
        });
        Self {
            pipeline,
            uniform_buffer,
            bind_group,
            ring: None,
            quad_count: 0,
        }
    }

    /// Stage one frame of lightning quads. An empty slice clears the lane —
    /// no bolt geometry is ever invented for an entity that is not a bolt.
    pub fn stage(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, quads: &[EntityAuxQuad]) {
        let geometry = EntityFxGeometry::build_lightning(quads);
        self.quad_count = geometry.lightning_vertices.len() / 4;
        if geometry.lightning_indices.is_empty() {
            if let Some(ring) = self.ring.as_mut() {
                ring.index_count = 0;
            }
            return;
        }
        let ring = self.ring.get_or_insert_with(|| EntityFxRing {
            vertices: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("entity-fx-lightning"),
                size: (geometry.lightning_vertices.len() * std::mem::size_of::<EntityFxVertex>())
                    as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            indices: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("entity-fx-lightning"),
                size: (geometry.lightning_indices.len() * std::mem::size_of::<u32>()) as u64,
                usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            vertex_capacity: geometry.lightning_vertices.len(),
            index_capacity: geometry.lightning_indices.len(),
            index_count: 0,
        });
        ring.write(
            device,
            queue,
            &geometry.lightning_vertices,
            &geometry.lightning_indices,
        );
    }

    /// Quad count currently staged.
    pub fn quad_count(&self) -> usize {
        self.quad_count
    }

    /// Write the per-frame matrix. The bolt has no texture scroll, but the
    /// fog fade still needs this frame's span — rewritten every frame beside
    /// the overlay lane's uniform for the same reason.
    pub fn write_frame_uniforms(
        &mut self,
        queue: &wgpu::Queue,
        view_proj: [[f32; 4]; 4],
        camera_pos: [f32; 3],
        clock_secs: f32,
        fog: (f32, f32),
    ) {
        let uniforms = overlay_uniforms(
            view_proj,
            camera_pos,
            clock_secs,
            fog,
            DEFAULT_GLINT_OPTIONS,
        );
        queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));
    }

    /// Record the lane into the composed world pass. Returns `1` when a draw
    /// was emitted so the caller can report diagnostics.
    pub fn encode(&self, pass: &mut wgpu::RenderPass<'_>) -> u64 {
        let Some(ring) = self.ring.as_ref() else {
            return 0;
        };
        if ring.index_count == 0 {
            return 0;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_vertex_buffer(0, ring.vertices.slice(..));
        pass.set_index_buffer(ring.indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..ring.index_count, 0, 0..1);
        1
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
}
