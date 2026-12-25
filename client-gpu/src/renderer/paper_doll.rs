// SPDX-License-Identifier: LGPL-3.0-or-later
//! Inventory paper-doll rendering, debug-line geometry, and the block
//! selection outline.

use super::*;

/// The real `wgpu` renderer: terrain (opaque + translucent), UI blit, depth.
///
/// Owns device-independent state for one color format (`target_format`):
/// the swapchain path passes the surface format, the offscreen path passes
/// [`OFFSCREEN_FORMAT`].
/// Build a block-atlas sampler descriptor honoring Vanilla
/// `Options.mipmapLevels` (`0..=4`). Level `0` disables mip blending
/// (`Nearest` + `lod_max_clamp = 0.0`); levels `1..=4` keep linear mipmap
/// filtering clamped to that LOD.
pub fn block_atlas_sampler_for_mipmap_levels(levels: u8) -> wgpu::SamplerDescriptor<'static> {
    let clamped = levels.min(4);
    let mut desc = block_atlas_sampler();
    desc.lod_max_clamp = f32::from(clamped);
    if clamped == 0 {
        desc.mipmap_filter = wgpu::MipmapFilterMode::Nearest;
    }
    desc
}

/// Vanilla `Lighting.<clinit>` field `e` (`INVENTORY_DIFFUSE_LIGHT_0`,
/// `new Vector3f(0.2F, -1.0F, 1.0F).normalize()`) and field `f`
/// (`INVENTORY_DIFFUSE_LIGHT_1`, `(-0.2F, -1.0F, 0.0F)`) — the pair
/// `Lighting.setupForEntityInInventory()` binds while
/// `InventoryScreen.renderBg` / `CreativeModeInventoryScreen.renderBg` draw
/// the player model into their preview well.
///
/// They are *view space* vectors, exactly like
/// [`crate::entity_fx_pass::ENTITY_DIFFUSE_LIGHT_0`]; the paper doll's camera
/// is the identity view (looking down `-Z`, `+Y` up, `+X` right), so the
/// rig-space normals dot against them directly.
///
/// Provenance debt: [`crate::entity_fx_pass`] owns the same `Lighting` block
/// and documents the extractor that would carry it as data
/// (`assets/vanilla_graphics_facts_1211.json` → `Lighting.<clinit>`). These
/// two values exist here only because the GUI-preview pair is not exported
/// there yet; when that block reads the artifact, this pair must read it too
/// instead of keeping a second copy.
pub const INVENTORY_PREVIEW_LIGHT_0: [f32; 3] = [0.140_028_01, -0.700_140_04, 0.700_140_04];

pub const INVENTORY_PREVIEW_LIGHT_1: [f32; 3] = [-0.196_116_14, -0.980_580_7, 0.0];

/// `shaders/include/light.glsl`'s `minecraft_mix_light` constants.
pub(super) const MINECRAFT_LIGHT_POWER: f32 = 0.6;

pub(super) const MINECRAFT_AMBIENT_LIGHT: f32 = 0.4;

/// `light.glsl`'s `minecraft_mix_light` diffuse factor for one normal:
/// `min(1, (max(0, dot(L0, n)) + max(0, dot(L1, n))) * MINECRAFT_LIGHT_POWER +
/// MINECRAFT_AMBIENT_LIGHT)`.
///
/// Baked per vertex because the preview well is lit by a fixed view-space
/// pair — there is no light map, no fog and no block light in the GUI entity
/// pass, so the shader owns nothing but the atlas sample.
pub fn inventory_paper_doll_light(normal: [f32; 3]) -> f32 {
    let lambert = |light: [f32; 3]| {
        (light[0] * normal[0] + light[1] * normal[1] + light[2] * normal[2]).max(0.0)
    };
    let accumulated = (lambert(INVENTORY_PREVIEW_LIGHT_0) + lambert(INVENTORY_PREVIEW_LIGHT_1))
        * MINECRAFT_LIGHT_POWER
        + MINECRAFT_AMBIENT_LIGHT;
    accumulated.clamp(0.0, 1.0)
}

/// One paper-doll vertex: entity-space position (blocks, feet at `y = 0`),
/// atlas UV already remapped into its sheet window, and the albedo already
/// multiplied by [`inventory_paper_doll_light`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct InventoryPaperDollVertex {
    pub position: [f32; 3],
    pub uv: [f32; 2],
    pub tint: [f32; 3],
}

pub(super) const INVENTORY_PAPER_DOLL_VERTEX_ATTRS: [wgpu::VertexAttribute; 3] = [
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
        format: wgpu::VertexFormat::Float32x3,
        offset: 20,
        shader_location: 2,
    },
];

pub(super) const INVENTORY_PAPER_DOLL_VERTEX_LAYOUT: wgpu::VertexBufferLayout<'static> =
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<InventoryPaperDollVertex>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &INVENTORY_PAPER_DOLL_VERTEX_ATTRS,
    };

/// One frame of inventory paper-doll geometry: where the well is on the
/// target, the orthographic clip matrix built for it, and the player's rig
/// layers already flattened into one triangle list.
///
/// The window owns the CPU side (`PlayerPaperDollView` → `EntityRigPose` →
/// `build_entity_rig_mesh_with_pose` → this), so the renderer never re-derives
/// a pose, a well rect or a scale.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InventoryPaperDollDraw {
    /// Scissor/viewport `[x, y, w, h]` in physical device pixels. Clamped to
    /// the surface by [`clamp_paper_doll_viewport`] before it reaches wgpu, so
    /// a partially off-screen well can never out-of-bounds the pass.
    pub viewport_px: [f32; 4],
    /// Column-major `clip = view_proj * vec4(position, 1)` for the well.
    pub view_proj: Mat4,
    pub vertices: Vec<InventoryPaperDollVertex>,
    pub indices: Vec<u32>,
}

impl InventoryPaperDollDraw {
    /// Drop last frame's geometry, keeping both buffers' capacity.
    pub fn clear(&mut self) {
        self.vertices.clear();
        self.indices.clear();
    }

    /// `true` when nothing would be drawn.
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty() || self.vertices.is_empty()
    }
}

/// Physical-pixel `[x, y, w, h]` → `[x, y, width, height]` render area wholly
/// inside `surface`, or `None` when no part of the well is on screen.
///
/// wgpu validates both the viewport and the scissor against the attachment,
/// and a zero-sized either is a validation error rather than a no-op draw —
/// so a well that is entirely off-screen, degenerate, or non-finite has to
/// answer `None` here instead of reaching `set_viewport`.
pub fn clamp_paper_doll_viewport(rect: [f32; 4], surface: (u32, u32)) -> Option<[u32; 4]> {
    if !rect.iter().all(|value| value.is_finite()) {
        return None;
    }
    let [x, y, w, h] = rect;
    let (surface_w, surface_h) = (surface.0 as f32, surface.1 as f32);
    if surface_w < 1.0 || surface_h < 1.0 || w <= 0.0 || h <= 0.0 {
        return None;
    }
    // Intersect the well with the surface, then floor inward so the render
    // area never grows past either.
    let left = x.clamp(0.0, surface_w).floor();
    let top = y.clamp(0.0, surface_h).floor();
    let right = (x + w).clamp(0.0, surface_w).floor();
    let bottom = (y + h).clamp(0.0, surface_h).floor();
    if right - left < 1.0 || bottom - top < 1.0 {
        return None;
    }
    Some([
        left as u32,
        top as u32,
        (right - left) as u32,
        (bottom - top) as u32,
    ])
}

/// The paper-doll uniform: the well's clip matrix.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub(super) struct InventoryPaperDollUniforms {
    pub(super) view_proj: Mat4,
}

impl Default for InventoryPaperDollUniforms {
    fn default() -> Self {
        Self {
            view_proj: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
        }
    }
}

/// The paper doll's WGSL: the atlas sample times the baked `mix_light` albedo.
///
/// `RenderType.entityCutoutNoCull` is the player renderer's render type, so
/// the fragment stage discards the alpha cutout and the pipeline draws both
/// faces — a sleeve seen from inside the well must not vanish.
pub(super) const INVENTORY_PAPER_DOLL_WGSL: &str = r#"
struct PaperDollFrame {
    view_proj: mat4x4<f32>,
};

@group(0) @binding(0) var<uniform> frame: PaperDollFrame;
@group(0) @binding(1) var doll_atlas: texture_2d<f32>;
@group(0) @binding(2) var doll_sampler: sampler;

struct DollVertex {
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) tint: vec3<f32>,
};

struct DollFragment {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) tint: vec3<f32>,
};

@vertex
fn vs_main(vertex: DollVertex) -> DollFragment {
    var out: DollFragment;
    out.clip = frame.view_proj * vec4<f32>(vertex.position, 1.0);
    out.uv = vertex.uv;
    out.tint = vertex.tint;
    return out;
}

@fragment
fn fs_main(in: DollFragment) -> @location(0) vec4<f32> {
    let texel = textureSample(doll_atlas, doll_sampler, in.uv);
    // `ALPHA_CUTOUT`: vanilla's entity cutout render type discards below 0.1
    // rather than blending, which keeps a skin's transparent texels from
    // darkening the shell behind them.
    if (texel.a < 0.1) {
        discard;
    }
    return vec4<f32>(texel.rgb * in.tint, 1.0);
}
"#;

/// A complete player rig — body, second skin layer, hat, cape, armor shells and
/// trim shells — is well under a thousand quads, so the ring opens at a
/// capacity that never has to grow for a vanilla doll.
pub(super) const PAPER_DOLL_MIN_VERTICES: usize = 1024;

pub(super) const PAPER_DOLL_MIN_INDICES: usize = 1536;

/// Grow-only vertex/index pair for the paper doll: a steady inventory screen
/// rewrites the same buffers every frame instead of allocating.
pub(super) struct PaperDollRing {
    pub(super) vertices: wgpu::Buffer,
    pub(super) indices: wgpu::Buffer,
    pub(super) vertex_capacity: usize,
    pub(super) index_capacity: usize,
    pub(super) index_count: u32,
}

impl PaperDollRing {
    fn new(device: &wgpu::Device) -> Self {
        Self {
            vertices: typed_buffer::<InventoryPaperDollVertex>(
                device,
                "inventory-paper-doll-vertices",
                wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                PAPER_DOLL_MIN_VERTICES,
            ),
            indices: typed_buffer::<u32>(
                device,
                "inventory-paper-doll-indices",
                wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                PAPER_DOLL_MIN_INDICES,
            ),
            vertex_capacity: PAPER_DOLL_MIN_VERTICES,
            index_capacity: PAPER_DOLL_MIN_INDICES,
            index_count: 0,
        }
    }

    fn write(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        vertices: &[InventoryPaperDollVertex],
        indices: &[u32],
    ) {
        if self.vertex_capacity < vertices.len() || self.index_capacity < indices.len() {
            let vertex_capacity =
                grow_capacity(vertices.len(), Some(self.vertex_capacity), PAPER_DOLL_MIN_VERTICES);
            let index_capacity =
                grow_capacity(indices.len(), Some(self.index_capacity), PAPER_DOLL_MIN_INDICES);
            self.vertices = typed_buffer::<InventoryPaperDollVertex>(
                device,
                "inventory-paper-doll-vertices",
                wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                vertex_capacity,
            );
            self.indices = typed_buffer::<u32>(
                device,
                "inventory-paper-doll-indices",
                wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                index_capacity,
            );
            self.vertex_capacity = vertex_capacity;
            self.index_capacity = index_capacity;
        }
        queue.write_buffer(&self.vertices, 0, bytemuck::cast_slice(vertices));
        queue.write_buffer(&self.indices, 0, bytemuck::cast_slice(indices));
        self.index_count = indices.len() as u32;
    }
}

/// `InventoryScreen`'s 3-D player preview: one pipeline, one atlas binding, one
/// grow-only geometry ring and one dedicated depth attachment.
///
/// Vanilla owns the well in `renderEntityInInventoryFollowsMouse` and the
/// model in `PlayerRenderer`; Megu owns the well rect in
/// `megu_ui::container_screen::PlayerPaperDollView` and the model in
/// `megu_client_mesh::entity_rig`. This pass is the only link between them: it
/// consumes the rig vertices and the well's clip matrix, and it draws *after*
/// the UI panel pass with its own cleared depth inside the scissor, so the
/// doll can neither be painted over by the panel background nor leak outside
/// the well.
///
/// Vanilla paints the entity in `renderBg`, i.e. before `renderLabels` and
/// `renderTooltip`; Megu's panel is one tessellated draw list, so the doll
/// lands on top of it. The well rect holds no slot, label or icon on either
/// screen, so the only overlap this ordering can produce is a tooltip or a
/// carried stack dragged across the well — where the doll wins one corner
/// instead of the panel background winning it.
pub struct InventoryPaperDollPass {
    pub(super) layout: wgpu::BindGroupLayout,
    pub(super) pipeline: wgpu::RenderPipeline,
    pub(super) uniform_buffer: wgpu::Buffer,
    pub(super) sampler: wgpu::Sampler,
    pub(super) atlas_bind_group: wgpu::BindGroup,
    /// `false` until [`Self::set_entity_atlas`] binds the loaded entity atlas:
    /// the 1×1 fallback texel never paints a player.
    pub(super) atlas_resident: bool,
    pub(super) ring: Option<PaperDollRing>,
    pub(super) index_count: u32,
    pub(super) viewport_px: [f32; 4],
    /// The depth format the pipeline was built against; the attachment below
    /// uses the same value so the two can never disagree.
    pub(super) depth_format: wgpu::TextureFormat,
    pub(super) depth_texture: Option<wgpu::Texture>,
    pub(super) depth_view: Option<wgpu::TextureView>,
    pub(super) depth_size: (u32, u32),
}

impl InventoryPaperDollPass {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_format: wgpu::TextureFormat,
        depth_format: wgpu::TextureFormat,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("inventory-paper-doll-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<
                            InventoryPaperDollUniforms,
                        >() as u64),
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
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("inventory-paper-doll-pipeline-layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("inventory-paper-doll-wgsl"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(INVENTORY_PAPER_DOLL_WGSL)),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("inventory-paper-doll-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[Some(INVENTORY_PAPER_DOLL_VERTEX_LAYOUT)],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                // `entityCutoutNoCull`: the player model draws both faces.
                cull_mode: None,
                ..wgpu::PrimitiveState::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: depth_format,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: pipeline_cache,
        });
        let uniforms = InventoryPaperDollUniforms::default();
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("inventory-paper-doll-uniforms"),
            size: std::mem::size_of::<InventoryPaperDollUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&uniform_buffer, 0, bytemuck::bytes_of(&uniforms));
        // The player rig resolves its skin, armor sheets and trim sprites in
        // the same packed entity atlas the lit entity stream samples, so the
        // doll binds that atlas with the same pixel-art sampler.
        let sampler = device.create_sampler(&pixel_art_sampler(wgpu::AddressMode::ClampToEdge));
        let fallback = create_srgb_color_texture(device, "inventory-paper-doll-fallback", 1, 1, 1);
        write_rgba8_subresource(
            queue,
            fallback.as_image_copy(),
            fallback.size(),
            &[255, 255, 255, 255],
        );
        let atlas_bind_group = Self::bind_group(
            device,
            &layout,
            &uniform_buffer,
            &fallback.create_view(&wgpu::TextureViewDescriptor::default()),
            &sampler,
            "inventory-paper-doll-fallback-bg",
        );
        Self {
            layout,
            pipeline,
            uniform_buffer,
            sampler,
            atlas_bind_group,
            atlas_resident: false,
            ring: None,
            index_count: 0,
            viewport_px: [0.0; 4],
            depth_format,
            depth_texture: None,
            depth_view: None,
            depth_size: (0, 0),
        }
    }

    fn bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        uniform_buffer: &wgpu::Buffer,
        view: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
        label: &str,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        })
    }

    /// Bind the entity atlas the rig's UV windows resolve in. Called from
    /// [`GpuRenderer::upload_entity_texture_atlas`], which recreates that
    /// texture on every appearance upload.
    pub fn set_entity_atlas(&mut self, device: &wgpu::Device, texture: &wgpu::Texture) {
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.atlas_bind_group = Self::bind_group(
            device,
            &self.layout,
            &self.uniform_buffer,
            &view,
            &self.sampler,
            "inventory-paper-doll-atlas-bg",
        );
        self.atlas_resident = true;
    }

    /// `true` once a real entity atlas is bound.
    pub fn atlas_loaded(&self) -> bool {
        self.atlas_resident
    }

    /// Indices staged for the next frame's draw (`0` when the well is closed).
    pub fn index_count(&self) -> u32 {
        self.index_count
    }

    /// The well rect the staged geometry was built for.
    pub fn viewport_px(&self) -> [f32; 4] {
        self.viewport_px
    }

    /// Stage one frame: the clip matrix, the well rect and the rig geometry.
    /// An empty draw (or a non-finite well) clears the lane rather than
    /// leaving last frame's doll on screen.
    pub fn stage(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        draw: &InventoryPaperDollDraw,
    ) {
        if draw.is_empty() || !draw.viewport_px.iter().all(|value| value.is_finite()) {
            self.clear();
            return;
        }
        let uniforms = InventoryPaperDollUniforms {
            view_proj: draw.view_proj,
        };
        queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));
        if self.ring.is_none() {
            self.ring = Some(PaperDollRing::new(device));
        }
        if let Some(ring) = self.ring.as_mut() {
            ring.write(device, queue, &draw.vertices, &draw.indices);
            self.index_count = ring.index_count;
        }
        self.viewport_px = draw.viewport_px;
    }

    /// Drop the staged geometry. The buffers and the depth attachment stay
    /// resident: reopening the inventory reuses them.
    pub fn clear(&mut self) {
        if let Some(ring) = self.ring.as_mut() {
            ring.index_count = 0;
        }
        self.index_count = 0;
    }

    /// Grow-only depth attachment for the well. The doll needs its own cleared
    /// depth: it draws *after* the UI panel has painted the well's backdrop, so
    /// the world's depth buffer no longer describes anything it must respect —
    /// and a shared buffer's `LoadOp::Clear` would either wipe the world depth
    /// or keep a previous frame's values in the well.
    pub(in crate::renderer) fn ensure_depth(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        let size = (width.max(1), height.max(1));
        if self.depth_size == size && self.depth_view.is_some() {
            return;
        }
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("inventory-paper-doll-depth"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.depth_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        self.depth_view = Some(texture.create_view(&wgpu::TextureViewDescriptor::default()));
        self.depth_texture = Some(texture);
        self.depth_size = size;
    }

    /// Record the draw into its own scissored, depth-cleared pass. The caller
    /// clamps the render area against `surface` first, and the atlas has to be
    /// resident.
    pub(in crate::renderer) fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        surface: (u32, u32),
    ) {
        let Some(depth) = self.depth_view.as_ref() else {
            return;
        };
        let Some([x, y, width, height]) = clamp_paper_doll_viewport(self.viewport_px, surface)
        else {
            return;
        };
        let Some(ring) = self.ring.as_ref() else {
            return;
        };
        if ring.index_count == 0 || !self.atlas_resident {
            return;
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("inventory-paper-doll"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_viewport(
            x as f32,
            y as f32,
            width as f32,
            height as f32,
            0.0,
            1.0,
        );
        pass.set_scissor_rect(x, y, width, height);
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.atlas_bind_group, &[]);
        pass.set_vertex_buffer(0, ring.vertices.slice(..));
        pass.set_index_buffer(ring.indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..ring.index_count, 0, 0..1);
    }
}

pub const MAX_DEBUG_LINES: usize = 65_536;

/// Vertices each debug-line segment occupies: one quad split into two
/// triangles. The vertex stage reads the corner as `vertex_index % 6`.
pub const DEBUG_LINE_QUAD_VERTICES: usize = 6;

/// Screen-space expansion needs triangles; `LineList` is one pixel wide on
/// every wgpu backend.
pub const DEBUG_LINE_TOPOLOGY: wgpu::PrimitiveTopology = wgpu::PrimitiveTopology::TriangleList;

/// `group(1)` uniform of the debug-line vertex stage: the line width
/// `RenderSystem.lineWidth` publishes plus the framebuffer the perpendicular
/// is measured against.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct DebugLineUniforms {
    /// `[line width in physical pixels, framebuffer width, framebuffer height, 0]`.
    pub params: [f32; 4],
}

/// The width `LineStateShard`'s setup lambda asks for when the render type
/// carries `OptionalDouble.empty()`:
/// `RenderSystem.lineWidth(Math.max(2.5F, 2.5F * window.getWidth() / 1920.0F))`.
/// The linear term keeps 2.5 px per 1920 columns, so the outline scales with the
/// framebuffer instead of staying a hairline on 4K.
pub fn debug_line_width_px(framebuffer_width: u32) -> f32 {
    let scaled = 2.5 * framebuffer_width as f32 / 1920.0;
    scaled.max(2.5)
}

/// The full-voxel shape a block state without an extracted shape falls back
/// to — the outline Megu drew for every target before the shape data landed.
pub(super) const FULL_VOXEL_SHAPE: Aabb = Aabb {
    min: [0.0; 3],
    max: [1.0; 3],
};

/// The block outline's `setColor(0, 0, 0, 0.4f)` byte alpha:
/// `LevelRenderer.renderHitOutline` (`gex.a(gfh, ..., bsr, ...)`) calls
/// `RenderSystem.setShaderColor(0.0f, 0.0f, 0.0f, 0.4f)`, and `(int)(0.4 * 255)`
/// truncates to `102`. Pinned by `selection_outline_uses_the_vanilla_alpha`.
pub const SELECTION_OUTLINE_ALPHA: u8 = 102;

pub(super) const SELECTION_OUTLINE_RGBA: [u8; 4] = [0, 0, 0, SELECTION_OUTLINE_ALPHA];

/// World-space outline of the targeted block's real selection shape:
/// `LevelRenderer.renderHitOutline` draws
/// `state.getShape(level, pos, CollisionContext.of(entity))` through
/// `renderShape`, whose `VoxelShape.forAllEdges` walk is
/// [`megu_kernel::debug_chords::voxel_shape_edges`]. `boxes` are that shape in
/// local voxel coordinates; an empty shape outlines the full voxel.
pub fn block_selection_outline_lines(pos: [i32; 3], boxes: &[Aabb]) -> Vec<DebugLine> {
    let origin = [pos[0] as f32, pos[1] as f32, pos[2] as f32];
    let shape: &[Aabb] = if boxes.is_empty() {
        std::slice::from_ref(&FULL_VOXEL_SHAPE)
    } else {
        boxes
    };
    voxel_shape_edges(shape)
        .into_iter()
        .map(|(start, end)| DebugLine {
            start: [
                start[0] + origin[0],
                start[1] + origin[1],
                start[2] + origin[2],
            ],
            end: [end[0] + origin[0], end[1] + origin[1], end[2] + origin[2]],
            rgba: SELECTION_OUTLINE_RGBA,
        })
        .collect()
}
