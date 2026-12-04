// SPDX-License-Identifier: LGPL-3.0-or-later
//! W7-MEGUNATURAL-VOLUMETRIC-GODRAYS-CAUSTICS coverage:
//!
//! * real `wgpu::naga` parse + validation of [`VOLUMETRIC_RAYMARCH_WGSL`] and
//!   [`VOLUMETRIC_BILATERAL_UPSAMPLE_WGSL`] with entry-point pins;
//! * [`henyey_greenstein_phase`] forward-peak, strict finiteness over the
//!   whole `(cos_theta, g)` domain and sphere normalization;
//! * the `VisualStylePreset::Vanilla` zero-density contract — every density
//!   channel resolves to exactly `0.0` and the resolved params are inert;
//! * a real-GPU synthetic cave-skylight test: an opaque ceiling shadow map
//!   with a central aperture must produce bright shaft pixels through the
//!   aperture and near-zero scattering behind the solid roof, with zero
//!   NaN/Inf in the readback.

use megu_client_gpu::atmosphere::{
    henyey_greenstein_phase, VolumetricCaustics, VolumetricFrame, VolumetricLightConfig,
    VolumetricLightPass, VOLUMETRIC_BILATERAL_UPSAMPLE_WGSL, VOLUMETRIC_RAYMARCH_WGSL,
};
use megu_client_gpu::gpu_texture::shadow_compare_sampler;
use megu_client_gpu::renderer::gpu_device_for_test;
use megu_client_mesh::RenderBackendPreference;
use megu_ui::state::VisualStylePreset;
use wgpu::naga::front::wgsl;
use wgpu::naga::valid::{Capabilities, ValidationFlags, Validator};
use wgpu::naga::ShaderStage;

fn compile_and_validate(name: &str, source: &str) -> wgpu::naga::Module {
    let module = wgsl::parse_str(source)
        .unwrap_or_else(|err| panic!("{name}: naga parse failed:\n{}", err.emit_to_string(source)));
    Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .unwrap_or_else(|err| {
            panic!("{name}: naga validation failed:\n{}", err.emit_to_string(source))
        });
    module
}

fn has_entry_point(module: &wgpu::naga::Module, stage: ShaderStage, name: &str) -> bool {
    module
        .entry_points
        .iter()
        .any(|ep| ep.stage == stage && ep.name == name)
}

#[test]
fn volumetric_wgsl_modules_validate_with_real_naga() {
    let raymarch = compile_and_validate("VOLUMETRIC_RAYMARCH_WGSL", VOLUMETRIC_RAYMARCH_WGSL);
    assert!(has_entry_point(&raymarch, ShaderStage::Compute, "cs_volumetric"));
    // Contract pins: the march must read the CSM depth array through a
    // comparison sampler and write half-res rgba16float storage.
    assert!(VOLUMETRIC_RAYMARCH_WGSL.contains("texture_depth_2d_array"));
    assert!(VOLUMETRIC_RAYMARCH_WGSL.contains("sampler_comparison"));
    assert!(VOLUMETRIC_RAYMARCH_WGSL.contains("textureSampleCompareLevel"));
    assert!(VOLUMETRIC_RAYMARCH_WGSL.contains("texture_storage_2d<rgba16float, write>"));
    assert!(VOLUMETRIC_RAYMARCH_WGSL.contains("fn henyey_greenstein"));
    assert!(VOLUMETRIC_RAYMARCH_WGSL.contains("fn caustics_2layer"));

    let upsample =
        compile_and_validate("VOLUMETRIC_BILATERAL_UPSAMPLE_WGSL", VOLUMETRIC_BILATERAL_UPSAMPLE_WGSL);
    assert!(has_entry_point(&upsample, ShaderStage::Vertex, "vs_fullscreen"));
    assert!(has_entry_point(&upsample, ShaderStage::Fragment, "fs_upsample"));
    assert!(VOLUMETRIC_BILATERAL_UPSAMPLE_WGSL.contains("texture_depth_2d"));
}

#[test]
fn henyey_greenstein_phase_peaks_forward_and_stays_finite() {
    // g = 0 is isotropic: the phase is the constant 1/(4 pi) everywhere.
    let isotropic = 1.0 / (4.0 * std::f32::consts::PI);
    for cos in [-1.0f32, -0.5, 0.0, 0.5, 1.0] {
        let p = henyey_greenstein_phase(cos, 0.0);
        assert!((p - isotropic).abs() < 1.0e-6, "g=0 must be isotropic, got {p}");
    }

    // MeguNatural band: strong forward lobe, ordering forward > side > back.
    for g in [0.65f32, 0.74, 0.82] {
        let forward = henyey_greenstein_phase(1.0, g);
        let side = henyey_greenstein_phase(0.0, g);
        let back = henyey_greenstein_phase(-1.0, g);
        assert!(forward > side && side > back, "g={g}: {forward} {side} {back}");
        assert!(forward.is_finite() && forward > 0.0);
    }

    // Strict finiteness + strict positivity over the whole clamped domain,
    // including the cos_theta = +/-1 poles and hostile inputs.
    for gi in -19..=19 {
        let g = gi as f32 * 0.05;
        for ci in -20..=20 {
            let cos = ci as f32 / 20.0;
            let p = henyey_greenstein_phase(cos, g);
            assert!(
                p.is_finite() && p > 0.0,
                "phase not finite/positive at g={g} cos={cos}: {p}"
            );
        }
    }
    for hostile in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert!(henyey_greenstein_phase(hostile, 0.74).is_finite());
        assert!(henyey_greenstein_phase(0.5, hostile).is_finite());
    }
    // Out-of-range g clamps into the finite domain rather than diverging.
    assert!(henyey_greenstein_phase(1.0, 0.999).is_finite());
    assert!(henyey_greenstein_phase(-1.0, -0.999).is_finite());

    // Normalization: int_{-1}^{1} P(cos) dcos = 1/(2 pi) because
    // int p dOmega = 1 over the sphere. 2000-slice quadrature.
    for g in [0.0f32, 0.5, 0.74, -0.6] {
        let n = 2000usize;
        let mut acc = 0.0f64;
        for i in 0..n {
            let cos = -1.0 + (i as f64 + 0.5) * (2.0 / n as f64);
            acc += henyey_greenstein_phase(cos as f32, g) as f64;
        }
        acc *= 2.0 / n as f64;
        let expected = 1.0 / (2.0 * std::f64::consts::PI);
        assert!(
            (acc - expected).abs() < 0.002,
            "g={g}: quadrature {acc} vs {expected}"
        );
    }
}

#[test]
fn vanilla_preset_has_zero_volumetric_density() {
    let vanilla = VolumetricLightConfig::for_visual_style(VisualStylePreset::Vanilla);
    assert!(!vanilla.enabled);
    assert_eq!(vanilla.density_air, 0.0);
    assert_eq!(vanilla.density_cave_mist, 0.0);
    assert_eq!(vanilla.density_underwater, 0.0);
    let resolved = vanilla.resolve();
    assert!(resolved.is_inert(), "Vanilla must resolve inert");

    // Even a hostile hand-built config with every density zeroed stays
    // inert — the GPU encode gate and the WGSL both see black.
    let mut forced = VolumetricLightConfig::megu_natural();
    forced.density_air = 0.0;
    forced.density_cave_mist = 0.0;
    forced.density_underwater = 0.0;
    assert!(forced.resolve().is_inert());

    // MeguNatural is the live preset: enabled, g inside the authored
    // 0.65..=0.82 band, near fade at least 2.0 blocks.
    let natural = VolumetricLightConfig::for_visual_style(VisualStylePreset::MeguNatural);
    let resolved = natural.resolve();
    assert!(resolved.enabled && !resolved.is_inert());
    assert!((0.65..=0.82).contains(&resolved.scattering_g));
    assert!(resolved.near_fade_distance >= 2.0);
    assert!((8..=16).contains(&resolved.steps));

    // Hostile scalars fail closed inside the documented clamps.
    let hostile = VolumetricLightConfig {
        enabled: true,
        steps: 0,
        max_distance: f32::NAN,
        scattering_g: f32::INFINITY,
        density_air: -3.0,
        density_cave_mist: f32::NAN,
        density_underwater: 1.0,
        near_fade_distance: 0.1,
        intensity_cap: f32::NAN,
    };
    let resolved = hostile.resolve();
    assert_eq!(resolved.steps, 8);
    assert!(resolved.max_distance.is_finite());
    assert!((resolved.scattering_g.abs() <= 0.95) && resolved.scattering_g.is_finite());
    assert_eq!(resolved.density_air, 0.0);
    assert_eq!(resolved.density_cave_mist, 0.0);
    assert!(resolved.near_fade_distance >= 2.0);
    assert!(resolved.intensity_cap.is_finite());
}

/// IEEE-754 binary16 -> f32 for the `Rgba16Float` readback.
fn f16_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits >> 15);
    let exp = u32::from((bits >> 10) & 0x1f);
    let mant = u32::from(bits & 0x3ff);
    let magnitude = if exp == 0 {
        (mant as f32) * (2.0f32).powi(-24)
    } else if exp == 31 {
        if mant == 0 {
            f32::INFINITY
        } else {
            f32::NAN
        }
    } else {
        (1.0 + mant as f32 / 1024.0) * (2.0f32).powi(exp as i32 - 15)
    };
    if sign == 1 {
        -magnitude
    } else {
        magnitude
    }
}

fn readback_rgba16(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    mut encoder: wgpu::CommandEncoder,
    texture: &wgpu::Texture,
    width: u32,
    height: u32,
) -> Vec<[f32; 4]> {
    let bpp = 8u32; // Rgba16Float
    let row = width * bpp;
    let padded = row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("volumetric-readback"),
        size: u64::from(padded) * u64::from(height),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: Some(height),
            },
        },
        texture.size(),
    );
    queue.submit([encoder.finish()]);
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_secs(30)),
        })
        .expect("poll device");
    let slice = buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = tx.send(result);
    });
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_secs(30)),
        })
        .expect("poll readback");
    rx.recv_timeout(std::time::Duration::from_secs(30))
        .expect("readback channel")
        .expect("map readback");
    let mapped = slice.get_mapped_range().expect("mapped range");
    let mut out = Vec::with_capacity((width * height) as usize);
    for y in 0..height as usize {
        let row_start = y * padded as usize;
        for x in 0..width as usize {
            let at = row_start + x * 8;
            let mut px = [0.0f32; 4];
            for c in 0..4 {
                let bits = u16::from_le_bytes([mapped[at + c * 2], mapped[at + c * 2 + 1]]);
                px[c] = f16_to_f32(bits);
            }
            out.push(px);
        }
    }
    drop(mapped);
    buffer.unmap();
    out
}

/// Upload `f32` depth data into a `Depth32Float` texture via a fullscreen
/// depth-write pass (WebGPU/wgpu forbids `copy_buffer_to_texture` directly onto
/// `Depth32Float`).
fn upload_depth_f32(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    encoder: &mut wgpu::CommandEncoder,
    texture: &wgpu::Texture,
    width: u32,
    height: u32,
    depths: &[f32],
) {
    assert_eq!(depths.len(), (width * height) as usize);
    let src_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("depth-upload-r32f"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R32Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &src_tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        bytemuck::cast_slice(depths),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    const DEPTH_BLIT_WGSL: &str = r#"
@group(0) @binding(0) var src: texture_2d<f32>;
@vertex fn vs_main(@builtin(vertex_index) vid: u32) -> @builtin(position) vec4<f32> {
    let x = f32(i32(vid & 1u) * 4 - 1);
    let y = f32(i32((vid >> 1u) & 1u) * 4 - 1);
    return vec4<f32>(x, y, 0.0, 1.0);
}
@fragment fn fs_main(@builtin(position) pos: vec4<f32>) -> @builtin(frag_depth) f32 {
    return textureLoad(src, vec2<i32>(i32(pos.x), i32(pos.y)), 0).r;
}
"#;
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("depth-upload-blit"),
        source: wgpu::ShaderSource::Wgsl(DEPTH_BLIT_WGSL.into()),
    });
    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("depth-upload-bgl"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        }],
    });
    let src_view = src_tex.create_view(&wgpu::TextureViewDescriptor::default());
    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("depth-upload-bg"),
        layout: &bgl,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(&src_view),
        }],
    });
    let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("depth-upload-pl"),
        bind_group_layouts: &[Some(&bgl)],
        immediate_size: 0,
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("depth-upload-pipeline"),
        layout: Some(&pl),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[],
        }),
        multiview_mask: None,
        cache: None,
    });
    let dst_view = texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2),
        base_array_layer: 0,
        array_layer_count: Some(1),
        ..Default::default()
    });
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("depth-upload-pass"),
        color_attachments: &[],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &dst_view,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Clear(1.0),
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&pipeline);
    pass.set_bind_group(0, &bg, &[]);
    pass.draw(0..3, 0..1);
}

#[test]
fn gpu_cave_skylight_aperture_shaft_vs_solid_roof() {
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let device = &ctx.device;
    let queue = &ctx.queue;

    const W: u32 = 128;
    const H: u32 = 64;
    const SMAP: u32 = 64;

    let pass = VolumetricLightPass::new(device, W, H, wgpu::TextureFormat::Rgba16Float, None);
    assert_eq!(pass.half_size(), (W / 2, H / 2));

    // --- Synthetic CSM -------------------------------------------------
    // Top-down skylight: the light_view_proj maps world (x, y, z) so that
    // clip.x = x/32, clip.y = z/32, clip.z = (16 - y)/32, w = 1 — a
    // heightmap over the (x, z) plane with smaller clip.z = nearer the sun
    // at +Y. Texel (tx, ty) therefore covers world
    // x = tx - 31.5, z = 31.5 - ty.
    //
    // Scene: an opaque cave ceiling plane at y = +4 (clip.z = 26/60)
    // covering the whole map except a skylight aperture disc at
    // (x = 2, z = -2), r = 1.5, where the column falls through to the
    // cave floor at y = -12 (clip.z = 42/60).
    let shadow_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("volumetric-test-shadow-depth"),
        size: wgpu::Extent3d {
            width: SMAP,
            height: SMAP,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let shadow_view = shadow_tex.create_view(&wgpu::TextureViewDescriptor {
        label: Some("volumetric-test-shadow-array-view"),
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    });
    let ceiling_depth = 26.0f32 / 60.0;
    let floor_depth = 42.0f32 / 60.0;
    let mut depths = vec![ceiling_depth; (SMAP * SMAP) as usize];
    for ty in 0..SMAP {
        for tx in 0..SMAP {
            let x = tx as f32 - 31.5;
            let z = 31.5 - ty as f32;
            let dx = x - 2.0;
            let dz = z - (-2.0);
            if dx * dx + dz * dz < 1.5 * 1.5 {
                depths[(ty * SMAP + tx) as usize] = floor_depth; // aperture -> floor
            }
        }
    }

    // Scene depth for the bilateral term: gentle horizontal ramp so the
    // depth-similarity weight actually varies across the frame.
    let scene_depth_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("volumetric-test-scene-depth"),
        size: wgpu::Extent3d {
            width: W,
            height: H,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let scene_depth_view = scene_depth_tex.create_view(&wgpu::TextureViewDescriptor {
        label: Some("volumetric-test-scene-depth-view"),
        dimension: Some(wgpu::TextureViewDimension::D2),
        ..Default::default()
    });
    let mut scene_depths = vec![0.0f32; (W * H) as usize];
    for y in 0..H {
        for x in 0..W {
            scene_depths[(y * W + x) as usize] = 0.35 + 0.3 * (x as f32 / (W - 1) as f32);
        }
    }

    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("volumetric-test-target"),
        size: wgpu::Extent3d {
            width: W,
            height: H,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target_view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let compare_sampler = device.create_sampler(&shadow_compare_sampler());

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("volumetric-test-encoder"),
    });
    upload_depth_f32(device, queue, &mut encoder, &shadow_tex, SMAP, SMAP, &depths);
    upload_depth_f32(device, queue, &mut encoder, &scene_depth_tex, W, H, &scene_depths);

    // --- Frame: camera inside the cave below the ceiling, aimed up at the
    // aperture. water_level_y = 3.0 puts the whole scattering sheet below
    // y ~= 3.35 — strictly under the ceiling plane at y = 4 — so the
    // sun-biased receiver can never report "lit" for a sample sitting
    // above the roof, and roof pixels get exactly zero inscatter.
    // clip.x = x/32, clip.y = z/32 keep the (x, z) heightmap coverage at
    // +/-32 with texel (tx, ty) -> world (tx - 31.5, 31.5 - ty); the depth
    // axis alone uses clip.z = (30 - y)/60 so every march sample
    // (y in [-25, 25]) stays inside the [0, 1] depth range and "outside
    // the map" can never masquerade as "lit" for the roof pixels.
    let light_view_proj = [
        [1.0 / 32.0, 0.0, 0.0, 0.0],   // col0: world x -> clip.x
        [0.0, 0.0, -1.0 / 60.0, 0.0],   // col1: world y -> clip.z (negated: +Y is near)
        [0.0, 1.0 / 32.0, 0.0, 0.0],   // col2: world z -> clip.y
        [0.0, 0.0, 0.5, 1.0],          // col3: clip.z offset + w = 1
    ];
    let mut frame = VolumetricFrame {
        // Place the camera well back inside the cave so the vertical skylight
        // column at world (2, y, -2) (radius 1.5) sits squarely in the centre
        // of the frame and all four screen corners stay strictly under the
        // solid ceiling for the entire march.
        camera_pos: [-8.0, -4.0, 8.0],
        forward: [0.6917, 0.2075, -0.6917],
        right: [std::f32::consts::FRAC_1_SQRT_2, 0.0, std::f32::consts::FRAC_1_SQRT_2],
        up: [-0.1467, 0.9782, 0.1467],
        tan_half_fov_x: 0.5,
        tan_half_fov_y: 0.38,
        time_sec: 12.5,
        sun_direction: [0.309, 0.928, -0.206],
        sun_color_rgb: [1.0, 0.96, 0.88],
        sun_intensity: 1.2,
        config: VolumetricLightConfig {
            enabled: true,
            steps: 12,
            max_distance: 25.0,
            scattering_g: 0.74,
            density_air: 0.0,
            density_cave_mist: 0.0,
            density_underwater: 0.12,
            near_fade_distance: 2.0,
            intensity_cap: 4.0,
        },
        water_level_y: 3.0,
        sea_level_y: 63.0,
        cave_amount: 0.0,
        height_scale: 48.0,
        light_view_proj: [light_view_proj, [[0.0; 4]; 4], [[0.0; 4]; 4]],
        cascade_count: 1,
        shadow_resolution: SMAP as f32,
        cascade_splits: [0.0, 0.0],
        caustics: VolumetricCaustics {
            strength: 0.5,
            scale: 0.85,
            speed: 1.0,
        },
        uw_absorption: 0.6,
        depth_sigma: 60.0,
    };
    // cascade_count = 1 means only layer 0 is ever sampled; keep the other
    // two slots identity so a stray index cannot project to garbage.
    for slot in frame.light_view_proj.iter_mut().skip(1) {
        *slot = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
    }

    pass.encode(
        device,
        &mut encoder,
        queue,
        &frame,
        &shadow_view,
        &compare_sampler,
        &scene_depth_view,
        &target_view,
        wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
    );
    assert_eq!(
        pass.dispatch_counts(),
        (1, 1),
        "both volumetric passes must dispatch exactly once"
    );
    queue.submit([encoder.finish()]);

    // --- Vanilla gate: an inert config must not dispatch at all.
    let vanilla_frame = VolumetricFrame {
        config: VolumetricLightConfig::for_visual_style(VisualStylePreset::Vanilla),
        ..frame
    };
    let mut encoder2 = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("volumetric-test-encoder-vanilla"),
    });
    pass.encode(
        device,
        &mut encoder2,
        queue,
        &vanilla_frame,
        &shadow_view,
        &compare_sampler,
        &scene_depth_view,
        &target_view,
        wgpu::LoadOp::Load,
    );
    assert_eq!(
        pass.dispatch_counts(),
        (1, 1),
        "inert Vanilla config must early-out before dispatching"
    );
    queue.submit([encoder2.finish()]);

    // --- Readback + assertions -----------------------------------------
    let encoder3 = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("volumetric-test-readback-encoder"),
    });
    let pixels = readback_rgba16(device, queue, encoder3, &target, W, H);
    assert_eq!(pixels.len(), (W * H) as usize);

    let lum = |p: [f32; 4]| (p[0] + p[1] + p[2]) / 3.0;
    let mut max_lum = 0.0f32;
    let mut bright = 0usize;
    let mut sum_lum = 0.0f64;
    let mut sum_x = 0.0f64;
    let mut sum_y = 0.0f64;
    for (i, p) in pixels.iter().enumerate() {
        for c in p {
            assert!(c.is_finite(), "non-finite channel {c:?} at pixel {i}");
        }
        let l = lum(*p);
        assert!(l.is_finite() && l >= 0.0, "bad luminance {l} at pixel {i}");
        sum_lum += l as f64;
        if l > max_lum {
            max_lum = l;
        }
    }
    assert!(max_lum > 0.1, "aperture shaft must be clearly visible, max {max_lum}");

    for (i, p) in pixels.iter().enumerate() {
        let l = lum(*p);
        if l > max_lum * 0.3 {
            bright += 1;
            let x = (i % W as usize) as f64;
            let y = (i / W as usize) as f64;
            sum_x += x;
            sum_y += y;
        }
    }
    assert!(
        bright > 0 && bright < (W * H) as usize / 3,
        "shaft should cover a minority of the frame, got {bright}/{}",
        W * H
    );
    // The shaft must cluster around the aperture's screen position —
    // central-ish, never smeared to the borders.
    let cx = sum_x / bright as f64;
    let cy = sum_y / bright as f64;
    assert!(
        (cx - W as f64 * 0.5).abs() < W as f64 * 0.3
            && (cy - H as f64 * 0.5).abs() < H as f64 * 0.3,
        "shaft centroid ({cx:.1}, {cy:.1}) drifted off-centre"
    );

    // Corners look away from the aperture / behind solid roof: their rays
    // either leave the map's depth range or sit under the ceiling, so they
    // must stay near zero — the "no scattering behind the roof" half of
    // the contract.
    let corner_idx = |x: u32, y: u32| (y * W + x) as usize;
    for (x, y) in [(2u32, 2u32), (W - 3, 2), (2, H - 3), (W - 3, H - 3)] {
        let l = lum(pixels[corner_idx(x, y)]);
        assert!(
            l < max_lum * 0.05,
            "corner ({x},{y}) lit {l} vs shaft max {max_lum} — roof leaked"
        );
    }
    let mean = sum_lum / (W * H) as f64;
    assert!(mean < max_lum as f64 * 0.5, "frame too uniformly lit: mean {mean}");
}
