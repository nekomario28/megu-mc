// SPDX-License-Identifier: LGPL-3.0-or-later
//! Compact `wgpu` construction helpers.
//!
//! The renderer builds several dozen pipelines and bind groups, and each one
//! spelled out the same layout entries, the same shader-module call and the same
//! buffer descriptor. These helpers keep that boilerplate in one place so a
//! pipeline site reads as the states it actually differs in.


/// Everything a render pipeline needs, with the renderer's usual defaults.
pub struct RenderPipelineDesc<'a> {
    /// Debug label; also the label of the pipeline itself.
    pub label: &'a str,
    /// Layout built by [`make_pipeline_layout`] (or the device's auto layout).
    pub layout: &'a wgpu::PipelineLayout,
    /// Vertex stage, including the vertex buffer layouts.
    pub vertex: wgpu::VertexState<'a>,
    /// Fragment stage; `None` for a depth-only caster pass.
    pub fragment: Option<wgpu::FragmentState<'a>>,
    /// Primitive topology and culling.
    pub primitive: wgpu::PrimitiveState,
    /// Depth/stencil state; `None` for a pass without a depth attachment.
    pub depth_stencil: Option<wgpu::DepthStencilState>,
    /// Multisample state; single-sample by default.
    pub multisample: wgpu::MultisampleState,
    /// Multiview mask, for the shadow cascades written in one pass.
    pub multiview_mask: Option<std::num::NonZeroU32>,
    /// Driver pipeline cache, when the adapter advertised one.
    pub cache: Option<&'a wgpu::PipelineCache>,
}

impl RenderPipelineDesc<'_> {
    /// A descriptor with no culling, no depth, no multisampling and no cache —
    /// the shape a full-screen composite pass wants.
    pub fn basic<'a>(
        label: &'a str,
        layout: &'a wgpu::PipelineLayout,
        vertex: wgpu::VertexState<'a>,
        fragment: wgpu::FragmentState<'a>,
    ) -> RenderPipelineDesc<'a> {
        RenderPipelineDesc {
            label,
            layout,
            vertex,
            fragment: Some(fragment),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        }
    }
}

/// Build a render pipeline from a [`RenderPipelineDesc`].
pub fn build_render_pipeline(
    device: &wgpu::Device,
    desc: RenderPipelineDesc<'_>,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(desc.label),
        layout: Some(desc.layout),
        vertex: desc.vertex,
        primitive: desc.primitive,
        depth_stencil: desc.depth_stencil,
        multisample: desc.multisample,
        fragment: desc.fragment,
        multiview_mask: desc.multiview_mask,
        cache: desc.cache,
    })
}

/// A uniform buffer binding entry at `binding`.
pub fn uniform_bgl_entry(
    binding: u32,
    visibility: wgpu::ShaderStages,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

/// A sampled texture binding entry at `binding`.
pub fn texture_bgl_entry(
    binding: u32,
    visibility: wgpu::ShaderStages,
    sample_type: wgpu::TextureSampleType,
    view_dimension: wgpu::TextureViewDimension,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Texture {
            sample_type,
            view_dimension,
            multisampled: false,
        },
        count: None,
    }
}

/// A filtering sampler binding entry at `binding`.
pub fn sampler_bgl_entry(
    binding: u32,
    visibility: wgpu::ShaderStages,
    filtering: bool,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Sampler(if filtering {
            wgpu::SamplerBindingType::Filtering
        } else {
            wgpu::SamplerBindingType::NonFiltering
        }),
        count: None,
    }
}

/// A storage buffer binding entry at `binding`.
pub fn storage_bgl_entry(
    binding: u32,
    visibility: wgpu::ShaderStages,
    read_only: bool,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

/// A bind group layout over `entries`.
pub fn make_bind_group_layout(
    device: &wgpu::Device,
    label: &str,
    entries: &[wgpu::BindGroupLayoutEntry],
) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(label),
        entries,
    })
}

/// A bind group binding `entries` against `layout`.
pub fn make_bind_group(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::BindGroupLayout,
    entries: &[wgpu::BindGroupEntry<'_>],
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries,
    })
}

/// A shader module compiled from WGSL `source`.
pub fn make_shader(device: &wgpu::Device, label: &str, source: &str) -> wgpu::ShaderModule {
    device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    })
}

/// A pipeline layout over `bind_group_layouts` with no push constants.
pub fn make_pipeline_layout(
    device: &wgpu::Device,
    label: &str,
    bind_group_layouts: &[Option<&wgpu::BindGroupLayout>],
) -> wgpu::PipelineLayout {
    device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts,
        immediate_size: 0,
    })
}

/// A `COPY_DST` uniform buffer of `size_bytes`.
pub fn make_uniform_buffer(device: &wgpu::Device, label: &str, size_bytes: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: size_bytes,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// A vertex buffer of `size_bytes`.
pub fn make_vertex_buffer(device: &wgpu::Device, label: &str, size_bytes: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: size_bytes,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// An index buffer of `size_bytes`.
pub fn make_index_buffer(device: &wgpu::Device, label: &str, size_bytes: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: size_bytes,
        usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}
