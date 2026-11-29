// SPDX-License-Identifier: LGPL-3.0-or-later
//!
//! Two device probes that pin the colour-space facts the producer-side
//! migration depends on. Both are skipped (not failed) when the build has no
//! adapter, exactly like `planar_quad_pulling_tests`.

use wgpu::util::DeviceExt;
use megu_client_gpu::renderer::skip_without_gpu;

const LINEAR_MID: f64 = 0.5;

fn request_device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let backends = wgpu::Backends::VULKAN & wgpu::Instance::enabled_backend_features();
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapters = pollster::block_on(instance.enumerate_adapters(backends));
    let adapter = adapters.into_iter().min_by_key(|adapter| {
        match adapter.get_info().device_type {
            wgpu::DeviceType::DiscreteGpu => 0,
            wgpu::DeviceType::IntegratedGpu => 1,
            wgpu::DeviceType::Cpu => 3,
            _ => 2,
        }
    })?;
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).ok()?;
    Some((device, queue))
}

/// Read one texel back as raw bytes.
fn read_pixel(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
) -> [u8; 4] {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: 256,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("readback"),
    });
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: Some(1),
            },
        },
        wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    let slice = buffer.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    let mut pixel = [0u8; 4];
    let mapped = slice.get_mapped_range().expect("mapped");
    pixel.copy_from_slice(&mapped[..4]);
    drop(mapped);
    buffer.unmap();
    pixel
}

fn target_texture(device: &wgpu::Device, format: wgpu::TextureFormat) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("probe-target"),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

/// CSP-3: wgpu specifies `LoadOp::Clear` values for `_SRGB` attachments in
/// **linear** light and converts them on store, so a gamma fog triple has to be
/// decoded before it reaches a clear.
///
/// A linear `0.5` clear on `Rgba8UnormSrgb` must land on byte `188`
/// (`encode(0.5)`). If it landed on `128` the clear value would already be
/// treated as encoded and CSP-3 would not be a defect — this probe is the
/// observation the audit asked for, and it is why the fix decodes the clear.
#[test]
fn srgb_clear_values_are_linear_and_converted_on_store() {
    let Some((device, _queue)) = request_device() else {
        skip_without_gpu("no Vulkan adapter");
        return;
    };
    let srgb = target_texture(&device, wgpu::TextureFormat::Rgba8UnormSrgb);
    let linear = target_texture(&device, wgpu::TextureFormat::Rgba8Unorm);
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("clear-probe"),
    });
    for texture in [&srgb, &linear] {
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: LINEAR_MID,
                        g: LINEAR_MID,
                        b: LINEAR_MID,
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    }
    _queue.submit([encoder.finish()]);
    let srgb_pixel = read_pixel(&device, &_queue, &srgb);
    let linear_pixel = read_pixel(&device, &_queue, &linear);
    eprintln!("clear 0.5 -> srgb {srgb_pixel:?}, unorm {linear_pixel:?}");
    // The non-sRGB attachment stores the clear value verbatim.
    assert_eq!(linear_pixel[0], 128);
    // The sRGB attachment encodes it: 0.5 linear is 0.7354, i.e. byte 188.
    assert_eq!(srgb_pixel[0], 188, "CSP-3 disconfirmed: clear was verbatim");
    assert_eq!(srgb_pixel[3], 255);
}

/// CSP-1: the light map is sampled through an `Rgba8Unorm` texture, so a stored
/// byte arrives *undecoded*, and the `_SRGB` target encodes the product once.
/// A white albedo times a stored `8` therefore displays `51` — vanilla's gamma
/// byte for a `0.2` texel — where the old table stored `51` and displayed
/// `149`.
#[test]
fn an_unorm_lightmap_byte_reaches_the_screen_through_one_encode() {
    let Some((device, queue)) = request_device() else {
        skip_without_gpu("no Vulkan adapter");
        return;
    };
    const SHADER: &str = r#"
@group(0) @binding(0) var lightmap_tex: texture_2d<f32>;
@group(0) @binding(1) var lightmap_sampler: sampler;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VertexOutput {
    // One oversized triangle covering the whole attachment.
    var out: VertexOutput;
    let x = f32((index << 1u) & 2u) * 2.0 - 1.0;
    let y = f32(index & 2u) * 2.0 - 1.0;
    out.position = vec4<f32>(x, y, 0.0, 1.0);
    out.uv = vec2<f32>(0.5, 0.5);
    return out;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    // White albedo: the fragment is the light map texel, nothing else.
    let texel = textureSampleLevel(lightmap_tex, lightmap_sampler, in.uv, 0.0);
    return vec4<f32>(vec3<f32>(1.0) * texel.rgb, 1.0);
}
"#;
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("lightmap-probe"),
        source: wgpu::ShaderSource::Wgsl(SHADER.into()),
    });

    // The linear table stores `round(srgb_to_linear(51/255) * 255)` = 8 for
    // vanilla's gamma byte 51.
    let stored = 8u8;
    let lightmap = device.create_texture_with_data(
        &queue,
        &wgpu::TextureDescriptor {
            label: Some("lightmap"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        &[stored, stored, stored, 255],
    );
    let view = lightmap.create_view(&wgpu::TextureViewDescriptor::default());
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("nearest"),
        mag_filter: wgpu::FilterMode::Nearest,
        min_filter: wgpu::FilterMode::Nearest,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        ..Default::default()
    });
    let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("lightmap"),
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
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("lightmap"),
        layout: &bind_group_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
        ],
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("lightmap"),
        bind_group_layouts: &[Some(&bind_group_layout)],
        immediate_size: 0,
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("lightmap"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });

    let target = target_texture(&device, wgpu::TextureFormat::Rgba8UnormSrgb);
    let target_view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("lightmap-probe"),
    });
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("lightmap-probe"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target_view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
    queue.submit([encoder.finish()]);
    let pixel = read_pixel(&device, &queue, &target);
    eprintln!("lightmap byte {stored} -> displayed {pixel:?}");
    // `encode(8/255) * 255` = 51: vanilla's gamma byte, not the old 149.
    assert!(
        (49..=52).contains(&pixel[0]),
        "a vanilla 0.2 texel must display near 51, got {}",
        pixel[0]
    );
    assert!(pixel[0] < 100, "the shadow lift (+98) is back");
}
