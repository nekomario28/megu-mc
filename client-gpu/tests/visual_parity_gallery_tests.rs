// SPDX-License-Identifier: LGPL-3.0-or-later
//! W8-VISUAL-SCREENSHOT-VERIFY-HARNESS: deterministic real-GPU visual
//! verification gallery.
//!
//! Four offscreen renders through the production paths, each with
//! quantitative pixel invariants and — when `MEGU_DUMP_GALLERY=<dir>` is
//! set — labeled PNG dumps for direct human/agent inspection:
//!
//! * `gallery_01_vanilla_title_and_hud_gui` — `UiState` title screen and
//!   the populated in-game HUD composited by `GpuRenderer`'s offscreen
//!   pass; checks non-blank frames, alpha coverage, text/widget edge
//!   contrast (`01_vanilla_gui.png`, `01_vanilla_hud.png`) **and** that those
//!   frames drew their chrome through real uploaded GUI-sprite / item-icon
//!   atlases (`gui_sprite_atlas_bound`, `item_icon_atlas_bound`,
//!   `ui_textured_quads`), not through flat fallback rectangles.
//! * `gallery_02_vanilla_day_vs_night_world` — the demo chunk scene
//!   (terrain, grass, water, trees, sky) at vanilla noon (`t=6000`) and
//!   midnight (`t=18000`); checks blue daylight vs dark night
//!   (`02_vanilla_day.png`, `02_vanilla_night.png`). When the pinned client
//!   JAR is discoverable the chunk uses that JAR's baked-model textures;
//!   stripped checkouts keep the deterministic procedural fixture.
//! * `gallery_03_megu_natural_cave_skylight_hdr_volumetric` — a synthetic
//!   cave-rock HDR frame with a diagonal skylight aperture run through the
//!   real `VolumetricLightPass` (MeguNatural vs Vanilla configs) and the
//!   real `HdrPostPipeline` (histogram auto-exposure + AgX + Dual Kawase
//!   bloom); checks dark rock framing, a bright diagonal shaft, a soft
//!   volumetric halo delta over the vanilla reference, and zero NaN /
//!   white-out (`03_megu_natural_cave_skylight.png`,
//!   `03_vanilla_reference.png`).
//! * `gallery_04_menu_blur_and_entity_outline_postchain` — `MenuBlur`
//!   radius 5 vs radius 0 step-edge smoothness plus the vanilla
//!   `entity_outline` post chain's glowing silhouette border, composited
//!   side-by-side (`04_menu_blur_and_outline.png`).
//! * `gallery_05_vanilla_client_jar_textured_sky_frame` — the same capture
//!   path with `VanillaWorldAssets` decoded from the user's own client JAR
//!   instead of the procedural fallback: it proves the JAR's texels reach the
//!   GPU (the celestial billboards, the biome-tint sampler and the block-break
//!   strip) and dumps `05_vanilla_jar_sun.png`. Without a local client JAR the
//!   fixture captures nothing and asserts nothing, so a clean-room checkout
//!   stays green.
//!
//! Every GPU test acquires its device through
//! [`megu_client_gpu::renderer::gpu_device_for_test`], the single skip
//! owner `tools/gpu_skip_audit.py` accepts.

use std::path::{Path, PathBuf};

use megu_client_gpu::atmosphere::{
    AtmosphereParams, BiomeAtmosphereBlender, CameraFluid, ChunkFadeTracker, VolumetricCaustics,
    VolumetricFrame, VolumetricLightConfig, VolumetricLightPass,
};
use megu_client_gpu::crack_overlay_pass::pack_destroy_stage_strip;
use megu_client_gpu::gpu_texture::shadow_compare_sampler;
use megu_client_gpu::hdr_tonemap::{
    compute_target_exposure_from_histogram, histogram_bin, scene_log_luminance, HdrPostPipeline,
    HdrTonemapConfig, TonemapMode, HDR_OUTPUT_FORMAT, TONEMAP_HISTOGRAM_BINS,
};
use megu_client_gpu::live_session::SessionPaths;
use megu_client_gpu::menu_blur::MenuBlur;
use megu_client_gpu::post_chain::{
    PostChainInput, PostChainRuntime, PostChainSpec, ProgramSpec, VANILLA_ENTITY_OUTLINE_POST_JSON,
};
use megu_client_gpu::renderer::{
    gpu_device_for_test, write_rgba_png, CaptureFrameMeta, CapturedFrame, GpuDevice, GpuRenderer,
    OFFSCREEN_FORMAT,
};
use megu_client::world::BlockTable;
use megu_client_gpu::vanilla_bootstrap::{is_valid_jar_candidate, VanillaAssetResolver};
use megu_client_gpu::vanilla_jar::vanilla_jar_texture_layer;
use megu_client_gpu::vanilla_gui_sprites::load_gui_stack;
use megu_client_gpu::vanilla_world_assets::{
    sample_colormap_tint, VanillaColormap, VanillaEnvTexture, VanillaMiscOverlay,
    VanillaWorldAssets,
};
use megu_client_gpu::{
    aligned_copy_bytes_per_row, build_demo_scene, build_vanilla_demo_scene, Camera, DemoBlockTable,
    DemoScene,
};
use megu_client_mesh::asset_pipeline::CompiledAssetBundle;
use megu_client_mesh::{Direction, RenderBackendPreference};
use megu_core::json::parse_json;
use megu_core::rev::{UiLayer, UiLayerBus};
use megu_core::ui_contract::SpriteId;
use megu_ui::draw::{
    hud_sprite_ids, GuiSpriteAtlas, GuiSpriteEntry, ItemIconAtlas, ItemIconAtlasBuilder, UiDrawList,
};
use megu_ui::hud_sprite_catalog;
use megu_ui::retained_cache::UiRetainedCache;
use megu_ui::state::{HudState, Screen, UiState, VisualStylePreset};
use wgpu::TextureFormat;

// ---------------------------------------------------------------------------
// Gallery dump plumbing
// ---------------------------------------------------------------------------

/// `MEGU_DUMP_GALLERY=<dir>` opts into labeled PNG dumps; unset means the
/// pixel invariants still run but nothing touches the filesystem.
fn gallery_dir() -> Option<PathBuf> {
    std::env::var_os("MEGU_DUMP_GALLERY")
        .map(PathBuf::from)
        .filter(|dir| !dir.as_os_str().is_empty())
}

fn dump_gallery(name: &str, width: u32, height: u32, rgba: &[u8]) {
    let Some(dir) = gallery_dir() else {
        return;
    };
    let path = dir.join(name);
    write_rgba_png(&path, width, height, rgba)
        .unwrap_or_else(|error| panic!("MEGU_DUMP_GALLERY write of {name} failed: {error}"));
    eprintln!("gallery dump: {}", path.display());
}

/// Write the `<stem>.meta.json` sidecar `tools/pixel_parity.py` requires next
/// to a dumped frame: the pixels alone are not evidence unless the adapter,
/// shader variant and camera that produced them travel with them.
fn dump_gallery_meta(name: &str, frame: &CapturedFrame) {
    let Some(dir) = gallery_dir() else {
        return;
    };
    let path = dir.join(name).with_extension("meta.json");
    let json = frame.meta.to_json(name);
    std::fs::write(&path, json)
        .unwrap_or_else(|error| panic!("MEGU_DUMP_GALLERY meta write of {name} failed: {error}"));
    eprintln!("gallery meta: {}", path.display());
}

// ---------------------------------------------------------------------------
// Pixel helpers
// ---------------------------------------------------------------------------

fn pixel_at(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let at = ((y * width + x) * 4) as usize;
    [rgba[at], rgba[at + 1], rgba[at + 2], rgba[at + 3]]
}

/// Rec.709 luma of an 8-bit pixel, 0..=255.
fn luma8(px: [u8; 4]) -> f32 {
    0.2126 * f32::from(px[0]) + 0.7152 * f32::from(px[1]) + 0.0722 * f32::from(px[2])
}

fn mean_luma(rgba: &[u8]) -> f64 {
    let mut sum = 0.0f64;
    let mut count = 0usize;
    for px in rgba.as_chunks::<4>().0 {
        sum += f64::from(luma8(*px));
        count += 1;
    }
    sum / count.max(1) as f64
}

fn count_matching(rgba: &[u8], predicate: impl Fn([u8; 4]) -> bool) -> usize {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .filter(|px| predicate(**px))
        .count()
}

/// Horizontal neighbor pairs whose luma jumps by more than `threshold` —
/// the crisp-edge census for text/widget borders.
fn count_crisp_edges(rgba: &[u8], width: u32, height: u32, threshold: f32) -> usize {
    let mut count = 0usize;
    for y in 0..height {
        for x in 0..width.saturating_sub(1) {
            let a = pixel_at(rgba, width, x, y);
            let b = pixel_at(rgba, width, x + 1, y);
            if (luma8(a) - luma8(b)).abs() > threshold {
                count += 1;
            }
        }
    }
    count
}

// ---------------------------------------------------------------------------
// GPU readback helpers (same contract as the HDR/volumetric test files)
// ---------------------------------------------------------------------------

fn readback_rgba8(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let padded = aligned_copy_bytes_per_row(width);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("gallery-rgba8-readback"),
        size: u64::from(padded) * u64::from(height),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("gallery-rgba8-readback-encoder"),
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
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height as usize {
        let start = y * padded as usize;
        rgba.extend_from_slice(&mapped[start..start + (width * 4) as usize]);
    }
    drop(mapped);
    buffer.unmap();
    rgba
}

/// IEEE-754 binary16 -> f32 for `Rgba16Float` readback.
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

/// IEEE-754 binary32 -> binary16 bits (round-to-nearest-even; every test
/// value sits well inside the normal f16 range).
fn f32_to_f16(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let biased = ((bits >> 23) & 0xff) as i32;
    let mant = bits & 0x007f_ffff;
    if biased == 0 || biased == 0xff {
        return if biased == 0xff {
            sign | 0x7c00 | ((mant != 0) as u16)
        } else {
            sign
        };
    }
    let exp = biased - 127 + 15;
    if exp <= 0 {
        return sign;
    }
    if exp >= 31 {
        return sign | 0x7c00;
    }
    let mut m = mant >> 13;
    let rem = mant & 0x1fff;
    if rem > 0x1000 || (rem == 0x1000 && (m & 1) == 1) {
        m += 1;
        if m == 0x400 {
            return sign | (((exp + 1) as u16) << 10);
        }
    }
    sign | ((exp as u16) << 10) | m as u16
}

fn readback_rgba16(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    width: u32,
    height: u32,
) -> Vec<[f32; 4]> {
    let bpp = 8u32; // Rgba16Float
    let row = width * bpp;
    let padded =
        row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("gallery-f16-readback"),
        size: u64::from(padded) * u64::from(height),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("gallery-f16-readback-encoder"),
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

/// Upload `f32` depth data into a `Depth32Float` texture through a
/// fullscreen depth-write pass (`copy_buffer_to_texture` cannot target
/// depth formats directly).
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
        label: Some("gallery-depth-upload-r32f"),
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
        label: Some("gallery-depth-upload-blit"),
        source: wgpu::ShaderSource::Wgsl(DEPTH_BLIT_WGSL.into()),
    });
    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("gallery-depth-upload-bgl"),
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
        label: Some("gallery-depth-upload-bg"),
        layout: &bgl,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(&src_view),
        }],
    });
    let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("gallery-depth-upload-pl"),
        bind_group_layouts: &[Some(&bgl)],
        immediate_size: 0,
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("gallery-depth-upload-pipeline"),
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
        label: Some("gallery-depth-upload-pass"),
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

/// Build an authentic [`CapturedFrame`] provenance wrapper for standalone GPU
/// pass probes (`gallery_03`, `gallery_04`) that execute production passes
/// directly on [`GpuDevice`] instead of [`GpuRenderer::capture_frame_view`].
fn probe_captured_frame(
    ctx: &GpuDevice,
    width: u32,
    height: u32,
    preset: VisualStylePreset,
    world_time_ticks: u64,
    camera: Camera,
    rgba: Vec<u8>,
) -> CapturedFrame {
    let meta = CaptureFrameMeta {
        width,
        height,
        preset,
        render_scale_percent: 100,
        sample_count: 1,
        adapter: ctx.report.name.clone(),
        backend: format!("{:?}", ctx.report.backend),
        driver: ctx.report.driver.clone(),
        driver_info: ctx.report.driver_info.clone(),
        vendor_id: ctx.report.vendor_id,
        device_id: ctx.report.device_id,
        shader_f16: ctx.report.shader_f16,
        subgroup_ops: ctx.report.subgroup_ops,
        world_time_ticks,
        camera,
        gui_sprite_atlas_bound: false,
        item_icon_atlas_bound: false,
        ui_sprite_quads: 0,
        ui_item_icon_quads: 0,
        ui_textured_quads: 0,
        ui_solid_quads: 0,
        rgba_sha256: megu_core::crypto::sha256_hex(&rgba),
    };
    CapturedFrame {
        width,
        height,
        rgba,
        meta,
    }
}

/// Upload one `UiState` draw list through the production retained-UI seam:
/// `UiRetainedCache::begin_frame` → `update_layer` → `composite` →
/// `GpuRenderer::update_ui_mesh_parts`.
///
/// `window::upload_retained_ui` runs exactly this pair on every displayed
/// frame, and `record_ui_overlay` draws the result as tessellated quads. The
/// legacy `update_ui_framebuffer` seam this gallery used before took a CPU
/// raster of the draw list, which cannot draw sprites at all (`megu_ui::draw`
/// has no `UiCommand::Sprite` rasterizer), so a frame produced through it
/// proved nothing about the GUI the window shows.
///
/// `icons`/`sprites` are the atlases the window passes here
/// (`window::upload_retained_ui` forwards its resident `item_icon_atlas` and
/// `gui_sprite_atlas`). Empty atlases silently degrade the mesh — sprite
/// commands emit no geometry at all and item icons emit a swatch fallback — so
/// the caller owns proving they are the real packed atlases.
///
/// Returns the uploaded index count: `0` means the tessellator produced no
/// geometry, and the caller must fail instead of dumping a world-only frame.
fn upload_retained_ui(
    renderer: &mut GpuRenderer,
    cache: &mut UiRetainedCache,
    bus: &mut UiLayerBus,
    list: &UiDrawList,
    viewport: [u32; 2],
    icons: &ItemIconAtlas,
    sprites: &GuiSpriteAtlas,
) -> usize {
    let [width, height] = viewport;
    // `window::build_screen_ui` funnels the whole vanilla screen/HUD command
    // stream into the `Screen` layer; the other six layers stay empty for a
    // HUD-only frame.
    let layer = UiLayer::Screen;
    layer.bump(bus);
    let dirty = cache.begin_frame(bus);
    assert!(
        dirty.contains(layer.index()),
        "retained UI layer was not dirty after its bus bump"
    );
    cache.update_layer(layer, list, width, height, icons, sprites);
    let (vertices, indices) = cache.composite();
    let index_count = indices.len();
    assert!(
        index_count > 0 && index_count.is_multiple_of(6),
        "retained UI tessellation must emit whole quads (2 triangles = 6 indices), got {index_count}"
    );
    renderer.update_ui_mesh_parts(width, height, vertices, indices);
    cache.mark_uploaded();
    index_count
}

// ---------------------------------------------------------------------------
// Deterministic GUI-sprite / item-icon atlases
// ---------------------------------------------------------------------------
//
// The gallery runs without a client JAR, so it cannot use the decoded vanilla
// `widget/*` art. What fixture 01 has to prove is that the production seam
// *uploads and samples* a packed atlas for the sprites the title screen and the
// HUD emit — the property that was silently absent while the fixture passed
// empty atlases and the HUD drew vector chrome. The pixels below are therefore
// synthetic but deterministic, and the key set is derived from
// `megu_core::ui_contract::SpriteId::ALL` and `client-ui`'s HUD sprite catalog
// rather than re-typed here.

/// Edge of one packed atlas cell, in texels.
const ATLAS_CELL: u32 = 16;
/// Columns in the synthetic atlas grid.
const ATLAS_COLS: u32 = 8;
/// Colour every synthetic cell carries in its core. It is in no UI palette
/// entry and in no demo-scene material, so a frame that contains it sampled a
/// packed atlas texel: flat fallback rectangles cannot produce it.
const ATLAS_SIGNATURE: [u8; 4] = [232, 74, 200, 255];

/// One deterministic `ATLAS_CELL`² cell: dark frame, key-derived body,
/// signature core.
fn atlas_cell(index: usize) -> Vec<u8> {
    let mut cell = vec![0u8; (ATLAS_CELL * ATLAS_CELL * 4) as usize];
    for y in 0..ATLAS_CELL {
        for x in 0..ATLAS_CELL {
            let at = ((y * ATLAS_CELL + x) * 4) as usize;
            let edge = x == 0 || y == 0 || x + 1 == ATLAS_CELL || y + 1 == ATLAS_CELL;
            let core = (4..ATLAS_CELL - 4).contains(&x) && (4..ATLAS_CELL - 4).contains(&y);
            let px = if core {
                ATLAS_SIGNATURE
            } else if edge {
                [24, 24, 28, 255]
            } else {
                // Subtle per-texel bevel shading around the signature core so
                // textured sprite quads carry multi-toned pixel art (like real
                // vanilla button chrome) rather than a 3-color flat stamp.
                let bevel = ((x + y) % 8) as u8 * 4;
                [
                    (40 + (index * 37 % 120) as u8).saturating_add(bevel),
                    (40 + (index * 61 % 120) as u8).saturating_add(bevel / 2),
                    (40 + (index * 97 % 120) as u8).saturating_add((x % 4) as u8 * 3),
                    255,
                ]
            };
            cell[at..at + 4].copy_from_slice(&px);
        }
    }
    cell
}

/// Shelf-pack `count` deterministic cells and return the image plus each cell's
/// placement in grid order.
fn pack_cells(count: usize) -> (u32, u32, Vec<u8>, Vec<GuiSpriteEntry>) {
    let rows = (count as u32).div_ceil(ATLAS_COLS).max(1);
    let (width, height) = (ATLAS_COLS * ATLAS_CELL, rows * ATLAS_CELL);
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    let mut entries = Vec::with_capacity(count);
    for index in 0..count {
        let (cx, cy) = (
            (index as u32 % ATLAS_COLS) * ATLAS_CELL,
            (index as u32 / ATLAS_COLS) * ATLAS_CELL,
        );
        let cell = atlas_cell(index);
        for row in 0..ATLAS_CELL {
            let src = (row * ATLAS_CELL * 4) as usize;
            let dst = (((cy + row) * width + cx) * 4) as usize;
            let span = (ATLAS_CELL * 4) as usize;
            rgba[dst..dst + span].copy_from_slice(&cell[src..src + span]);
        }
        // Half-texel inset so the 9-slice/crop consumers never sample a
        // neighbouring cell's edge.
        entries.push(GuiSpriteEntry {
            uv_min: [
                (cx as f32 + 0.5) / width as f32,
                (cy as f32 + 0.5) / height as f32,
            ],
            uv_max: [
                (cx as f32 + ATLAS_CELL as f32 - 0.5) / width as f32,
                (cy as f32 + ATLAS_CELL as f32 - 0.5) / height as f32,
            ],
            width: ATLAS_CELL,
            height: ATLAS_CELL,
            nine_slice_border: [0; 4],
        });
    }
    (width, height, rgba, entries)
}

/// Every stable HUD sprite key `client-ui` can ask for: the `hud_sprite_ids`
/// constants the HUD painters gate on, the full heart-key inventory the archive
/// ships, the hunger mob-effect trio and the attack-indicator gauges.
fn hud_sprite_keys() -> Vec<String> {
    let mut keys: Vec<String> = [
        hud_sprite_ids::HOTBAR,
        hud_sprite_ids::HOTBAR_SELECTION,
        hud_sprite_ids::CROSSHAIR,
        hud_sprite_ids::EXPERIENCE_BAR_BACKGROUND,
        hud_sprite_ids::EXPERIENCE_BAR_PROGRESS,
        hud_sprite_ids::HEART_CONTAINER,
        hud_sprite_ids::HEART_FULL,
        hud_sprite_ids::HEART_HALF,
        hud_sprite_ids::FOOD_EMPTY,
        hud_sprite_ids::FOOD_FULL,
        hud_sprite_ids::FOOD_HALF,
        hud_sprite_ids::ARMOR_EMPTY,
        hud_sprite_ids::ARMOR_FULL,
        hud_sprite_ids::ARMOR_HALF,
        hud_sprite_ids::AIR,
        hud_sprite_ids::EFFECT_BACKGROUND,
        hud_sprite_catalog::HUD_AIR_BURSTING,
        hud_sprite_catalog::CROSSHAIR_ATTACK_INDICATOR_BACKGROUND,
        hud_sprite_catalog::CROSSHAIR_ATTACK_INDICATOR_PROGRESS,
        hud_sprite_catalog::HOTBAR_ATTACK_INDICATOR_BACKGROUND,
        hud_sprite_catalog::HOTBAR_ATTACK_INDICATOR_PROGRESS,
    ]
    .iter()
    .map(|key| (*key).to_string())
    .collect();
    keys.extend(
        hud_sprite_catalog::HEART_SPRITE_KEYS
            .iter()
            .map(|key| (*key).to_string()),
    );
    keys.extend(hud_sprite_catalog::hunger_food_keys());
    keys.sort();
    keys.dedup();
    keys
}

/// The packed GUI-sprite atlas the title screen and HUD draw from: every
/// `SpriteId` in the control-plane contract (the widget kit's
/// `atlas.has(sprite)` gate) plus every HUD sprite key, one cell each.
fn gallery_sprite_atlas() -> GuiSpriteAtlas {
    let typed: Vec<SpriteId> = SpriteId::ALL.to_vec();
    let keys = hud_sprite_keys();
    let (width, height, rgba, entries) = pack_cells(typed.len() + keys.len());
    assert_eq!(
        entries.len(),
        typed.len() + keys.len(),
        "every typed sprite and HUD key needs its own cell"
    );
    let mut atlas = GuiSpriteAtlas::from_packed(
        width,
        height,
        rgba,
        typed.iter().copied().zip(entries.iter().copied()).collect(),
    );
    for (key, entry) in keys.into_iter().zip(entries[typed.len()..].iter().copied()) {
        atlas.insert_named_sprite(key, entry);
    }
    assert_eq!(
        atlas.len(),
        typed.len(),
        "every SpriteId in the contract must pack, or a widget silently falls back"
    );
    atlas
}

/// The packed item-icon atlas for the item ids the session HUD carries. The
/// production window uploads the JAR-packed atlas through the same
/// `ItemIconAtlasBuilder` → `GpuRenderer::upload_item_icon_atlas` seam.
///
/// Today's HUD paints hotbar/offhand slot items as text glyphs
/// (`layout::slot_cell` → `hud_text`), so this fixture's ids emit no
/// `UiCommand::ItemIcon` and the HUD frame reports `ui_item_icon_quads == 0`.
/// The atlas is still uploaded — a JAR-less client binds it exactly like a
/// loader host — so a future icon-bearing HUD frame proves its binding instead
/// of silently sampling the transparent placeholder.
fn gallery_item_icon_atlas(hud: &HudState) -> ItemIconAtlas {
    let ids: Vec<&str> = hud
        .hotbar
        .iter()
        .flatten()
        .chain(hud.offhand.iter())
        .map(String::as_str)
        .collect();
    assert!(
        !ids.is_empty(),
        "the demo HUD must carry hotbar items, or the icon coverage is vacuous"
    );
    let mut builder = ItemIconAtlasBuilder::new();
    for (index, id) in ids.iter().enumerate() {
        assert!(
            builder.add(id, ATLAS_CELL, ATLAS_CELL, &atlas_cell(index)),
            "item icon atlas rejected {id}"
        );
    }
    let atlas = builder.finish();
    assert_eq!(atlas.len(), ids.len(), "every carried item id must pack");
    atlas
}

/// Pixels that differ between two same-extent frames.
fn count_differing(a: &[u8], b: &[u8]) -> usize {
    assert_eq!(a.len(), b.len(), "frames must share an extent");
    a.as_chunks::<4>()
        .0
        .iter()
        .zip(b.as_chunks::<4>().0.iter())
        .filter(|(left, right)| left != right)
        .count()
}

/// Keys `tools/pixel_parity.py` requires before it will trust a frame; a
/// sidecar that loses one must fail the gallery, not silently degrade the
/// gate to a pixel-only comparison. The `ui_*` keys are the GUI-evidence half
/// of the contract: a frame whose chrome sampled nothing reports zero textured
/// quads, and the comparator fails a GUI frame on exactly that.
const PIXEL_PARITY_META_KEYS: [&str; 16] = [
    "schema",
    "frame",
    "width",
    "height",
    "preset",
    "adapter",
    "shader_f16",
    "subgroup_ops",
    "render_scale_percent",
    "rgba_sha256",
    "gui_sprite_atlas_bound",
    "item_icon_atlas_bound",
    "ui_sprite_quads",
    "ui_item_icon_quads",
    "ui_textured_quads",
    "ui_solid_quads",
];

fn assert_meta_sidecar_complete(frame: &CapturedFrame, name: &str) {
    let json = frame.meta.to_json(name);
    for key in PIXEL_PARITY_META_KEYS {
        assert!(
            json.contains(&format!("\"{key}\":")),
            "frame.meta.json for {name} is missing {key}: {json}"
        );
    }
    assert_eq!(frame.meta.width, frame.width);
    assert_eq!(frame.meta.height, frame.height);
    assert_eq!(
        frame.meta.rgba_sha256.len(),
        64,
        "capture metadata must carry a SHA-256 of its own pixels"
    );
}

// ---------------------------------------------------------------------------
// gallery_01 — Vanilla title screen + HUD through the real GPU composite
// ---------------------------------------------------------------------------

#[test]
fn gallery_01_vanilla_title_and_hud_gui() {
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let (w, h) = (320u32, 180u32);
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    let _jar_terrain = upload_gallery_demo_scene(&mut renderer, [8.0, 16.0, 26.0]);
    renderer.upload_world_env_assets(&VanillaWorldAssets::fallback());
    renderer.set_world_is_flat(true);
    // Pin the frame's determinism inputs through the live wiring, not through
    // constants: the window's frame clock is *derived* from the sun vector
    // (`live_day_time_ticks`), so a noon sun is what makes the resolved sky,
    // the world clock and the shadow cascade all read 6000.
    renderer.set_visual_style(VisualStylePreset::Vanilla);
    renderer.set_world_env_frame(
        0,
        0.0,
        0.0,
        0,
        CameraFluid::None,
        false,
        0,
        [0.0, 1.0, 0.0],
        0.0,
    );

    let camera = Camera {
        position: [8.0, 16.0, 26.0],
        yaw_deg: 0.0,
        pitch_deg: -12.0,
        ..Camera::default()
    };
    let atmosphere = BiomeAtmosphereBlender::new(AtmosphereParams::default());
    // An empty tracker is the settled state (`tick` is the only clock), so
    // every chunk renders fully opaque and no frame depends on wall time.
    let fades = ChunkFadeTracker::new();
    let mut retained = UiRetainedCache::new();
    let mut bus = UiLayerBus::new();

    // The atlases the window binds before it draws any chrome: the GUI-sprite
    // atlas every `UiCommand::Sprite` / `@gui_uv` blit samples, and the
    // item-icon atlas `UiCommand::ItemIcon` samples. Both are session state in
    // the window — uploaded once, not per screen — so they come from the HUD
    // state whose item ids the session carries.
    let (sprite_atlas, jar_gui_loaded) = if let Some(jar) = gallery_client_jar() {
        let gui_assets = load_gui_stack(Some(&jar), &[]);
        (gui_assets.build_full_atlas().to_gui_sprite_atlas_with_hud(), true)
    } else {
        (gallery_sprite_atlas(), false)
    };
    let demo_hud = HudState::demo();
    let hud_state = if jar_gui_loaded {
        HudState::default()
    } else {
        demo_hud.clone()
    };
    let icon_atlas = gallery_item_icon_atlas(&demo_hud);

    // Title screen (Screen::Title is the UiState default).
    let mut ui = UiState::new();
    assert_eq!(ui.screen, Screen::Title);
    // `window::build_screen_ui` renders with the resident atlas so the widget
    // kit takes its textured branch; rendering with `None` is the vector-chrome
    // path that made the old fixture's pixels meaningless.
    let mut list = UiDrawList::new();
    ui.render_into_with_gui_atlas(w, h, &mut list, Some(&sprite_atlas));
    let title_quads = upload_retained_ui(
        &mut renderer,
        &mut retained,
        &mut bus,
        &list,
        [w, h],
        &icon_atlas,
        &sprite_atlas,
    );
    assert!(title_quads > 0, "title UI tessellated no GPU quad geometry");

    // Control frame: the same tessellated draw list with only the 1×1
    // transparent placeholders bound, which is what the old fixture's empty
    // atlases produced. It must NOT claim GUI-sprite provenance, and it must
    // differ from the textured frame or the upload proved nothing.
    let control = renderer
        .capture_frame_view(w, h, &camera, &atmosphere, &fades, 6_000, &[], 0.0)
        .expect("title control frame");
    assert!(
        !control.meta.gui_sprite_atlas_bound && !control.meta.item_icon_atlas_bound,
        "no atlas was uploaded yet, so the capture must not report one: sprite={} icon={}",
        control.meta.gui_sprite_atlas_bound,
        control.meta.item_icon_atlas_bound
    );
    assert!(
        control.meta.ui_sprite_quads > 0 && control.meta.ui_textured_quads > 0,
        "the tessellated draw list must contain sprite quads, got sprite={} textured={}",
        control.meta.ui_sprite_quads,
        control.meta.ui_textured_quads
    );

    // Upload both atlases through the production upload seam, exactly like
    // `window::upload_runtime_assets_to_renderer` / the item-icon upload.
    renderer.upload_gui_sprite_atlas(&sprite_atlas);
    renderer.upload_item_icon_atlas(&icon_atlas);
    let quads_before = renderer.ui_gpu_quad_frames;
    let title = renderer
        .capture_frame_view(w, h, &camera, &atmosphere, &fades, 6_000, &[], 0.0)
        .expect("title capture frame");
    assert!(
        renderer.ui_gpu_quad_frames > quads_before,
        "capture never drew the tessellated UI overlay"
    );
    assert_eq!(
        renderer.ui_cpu_raster_uploads, 0,
        "capture used the CPU-raster UI seam instead of the quad overlay"
    );
    assert_eq!(title.meta.preset, VisualStylePreset::Vanilla);
    // GUI-sprite provenance: a real packed atlas is bound and this frame drew
    // textured quads through it.
    assert!(
        title.meta.gui_sprite_atlas_bound,
        "the uploaded GUI-sprite atlas is not reported as bound"
    );
    assert!(
        title.meta.item_icon_atlas_bound,
        "the uploaded item-icon atlas is not reported as bound"
    );
    assert!(
        title.meta.ui_textured_quads > 0,
        "title frame drew no atlas-sampled quad: sprite={} icon={} solid={}",
        title.meta.ui_sprite_quads,
        title.meta.ui_item_icon_quads,
        title.meta.ui_solid_quads
    );
    assert_eq!(
        title.meta.ui_textured_quads,
        title.meta.ui_sprite_quads + title.meta.ui_item_icon_quads,
        "textured quads must be the sprite + item-icon census"
    );
    // The bound atlas has to change pixels: the control frame sampled
    // transparent texels, so every sprite quad's area differs once the real
    // atlas is bound. A frame that merely drew the same rectangles twice
    // (vector chrome, or untextured fallback fills) cannot pass this.
    let differ = count_differing(&title.rgba, &control.rgba);
    let signature = count_matching(&title.rgba, |px| px == ATLAS_SIGNATURE);
    assert_eq!(
        count_matching(&control.rgba, |px| px == ATLAS_SIGNATURE),
        0,
        "the control frame cannot contain atlas texels"
    );
    assert!(
        differ > 200,
        "binding the sprite atlas changed only {differ} pixels — the UI did not sample it"
    );
    if jar_gui_loaded {
        assert_eq!(
            signature, 0,
            "JAR-backed GUI frame leaked {signature} synthetic magenta atlas texels"
        );
    } else {
        assert!(
            signature > 20,
            "the textured frame carries only {signature} atlas texels — sprite quads sampled \
             something else"
        );
    }
    assert_meta_sidecar_complete(&title, "01_vanilla_gui.png");
    dump_gallery("01_vanilla_gui.png", w, h, &title.rgba);
    dump_gallery_meta("01_vanilla_gui.png", &title);
    let title = title.rgba;
    assert_eq!(title.len(), (w * h * 4) as usize);
    assert!(
        title.as_chunks::<4>().0.iter().all(|px| px[3] == 255),
        "composited GUI frame must stay opaque"
    );
    let distinct = count_matching(&title, |px| px[0] != 0 || px[1] != 0 || px[2] != 0);
    assert!(
        distinct > (w * h) as usize / 2,
        "title frame is nearly blank"
    );
    let bright = count_matching(&title, |px| luma8(px) > 200.0);
    let dark = count_matching(&title, |px| luma8(px) < 50.0);
    assert!(
        bright > 100 && dark > 2_000,
        "title GUI lacks text/widget contrast: bright={bright} dark={dark}"
    );
    let edges = count_crisp_edges(&title, w, h, 90.0);
    assert!(
        edges > 200,
        "title GUI has no crisp widget/text edges: {edges}"
    );

    // In-game survival HUD over the demo world at noon.
    let mut ui = UiState::new();
    ui.screen = Screen::InGameHud;
    ui.hud = hud_state;
    let mut list = UiDrawList::new();
    ui.render_into_with_gui_atlas(w, h, &mut list, Some(&sprite_atlas));
    let hud_quads = upload_retained_ui(
        &mut renderer,
        &mut retained,
        &mut bus,
        &list,
        [w, h],
        &icon_atlas,
        &sprite_atlas,
    );
    assert!(hud_quads > 0, "HUD UI tessellated no GPU quad geometry");
    let quads_before = renderer.ui_gpu_quad_frames;
    let hud = renderer
        .capture_frame_view(w, h, &camera, &atmosphere, &fades, 6_000, &[], 0.0)
        .expect("HUD capture frame");
    assert!(
        renderer.ui_gpu_quad_frames > quads_before,
        "HUD capture never drew the tessellated UI overlay"
    );
    assert_eq!(
        renderer.ui_cpu_raster_uploads, 0,
        "HUD capture used the CPU-raster UI seam instead of the quad overlay"
    );
    // The HUD's hotbar, hearts, hunger/armour/air rows and XP gauge all resolve
    // through `GuiSpriteAtlas::named_sprite`, so they draw only when that atlas
    // is bound and populated — the failure mode that let a vector-chrome HUD
    // pass as GUI proof.
    assert!(
        hud.meta.gui_sprite_atlas_bound && hud.meta.item_icon_atlas_bound,
        "the HUD frame does not report both bound atlases: sprite={} icon={}",
        hud.meta.gui_sprite_atlas_bound,
        hud.meta.item_icon_atlas_bound
    );
    assert!(
        hud.meta.ui_sprite_quads > 0,
        "HUD drew no GUI-sprite quad: solid={} icon={}",
        hud.meta.ui_solid_quads,
        hud.meta.ui_item_icon_quads
    );
    assert!(
        hud.meta.ui_textured_quads > 0,
        "HUD drew no atlas-sampled quad at all"
    );
    let hud_signature = count_matching(&hud.rgba, |px| px == ATLAS_SIGNATURE);
    if jar_gui_loaded {
        assert_eq!(
            hud_signature, 0,
            "JAR-backed HUD frame leaked {hud_signature} synthetic magenta atlas texels"
        );
    } else {
        assert!(
            hud_signature > 20,
            "HUD frame carries only {hud_signature} atlas texels — hotbar/vitals sampled \
             something else"
        );
    }
    assert_meta_sidecar_complete(&hud, "01_vanilla_hud.png");
    assert_eq!(hud.rgba.len(), (w * h * 4) as usize);
    dump_gallery("01_vanilla_hud.png", w, h, &hud.rgba);
    dump_gallery_meta("01_vanilla_hud.png", &hud);
    let hud = hud.rgba;
    let hud_bright = count_matching(&hud, |px| luma8(px) > 200.0);
    let hud_dark = count_matching(&hud, |px| luma8(px) < 50.0);
    assert!(
        hud_bright > 20 && hud_dark > 500,
        "HUD frame lacks readable contrast: bright={hud_bright} dark={hud_dark}"
    );
    // Bottom strip (hotbar + vitals row) must not be a flat field.
    let strip_start = (h as usize * 4 / 5) * (w as usize) * 4;
    let strip = &hud[strip_start..];
    let strip_mean = mean_luma(strip);
    let strip_var = strip
        .as_chunks::<4>()
        .0
        .iter()
        .map(|px| {
            let d = f64::from(luma8(*px)) - strip_mean;
            d * d
        })
        .sum::<f64>()
        / (strip.len() / 4).max(1) as f64;
    assert!(
        strip_var > 200.0,
        "HUD bottom strip (hotbar/vitals) is flat: var={strip_var}"
    );
}


// ---------------------------------------------------------------------------
// Jar-backed gallery terrain
// ---------------------------------------------------------------------------
//
// Frames 01/02 are superflat Overworld captures (`tools/cf5_vanilla_capture.py`):
// `set_world_is_flat(true)` owns both the flat-world clear-color scale and
// `ClientLevelData.getHorizonHeight` (`minBuildHeight`), so the fixture passes
// real Overworld dimension `0` and keeps full Overworld stars and atmosphere.

/// One face of the gallery's direction-split material id, derived from the
/// client JAR's baked block model. `tinted` is the model face's own
/// `tintindex` fact: grass side texels are untinted while the top and the
/// leaf sheets take the biome tint carried by the meshed quad.
#[derive(Clone, Debug)]
struct GalleryFaceMaterial {
    texture: String,
    tinted: bool,
}

/// `(block id, default state id)` rows from the sibling vanilla registry
/// artifact. `DemoBlockTable::from_registry` deliberately owns mesh facts,
/// but its first-state-per-block lookup can select an orientation other than
/// the block's default (`oak_log[axis=x]` before `axis=y`); the demo's role
/// geometry is the default cube/tree form, so the material resolver reads
/// the registry's own `defaultState` instead of restating those properties.
fn gallery_registry_default_states(blocks_path: &Path) -> Vec<(String, u32)> {
    let text = std::fs::read_to_string(blocks_path)
        .unwrap_or_else(|error| panic!("read {}: {error}", blocks_path.display()));
    let json = parse_json(&text)
        .unwrap_or_else(|error| panic!("parse {}: {error}", blocks_path.display()));
    json.as_array()
        .unwrap_or_else(|| panic!("{} root is not an array", blocks_path.display()))
        .iter()
        .filter_map(|entry| {
            let name = entry.get_str("name")?;
            let default_state = entry.get("defaultState")?.as_u64()?;
            let id = u32::try_from(default_state).ok()?;
            Some((
                if name.contains(':') {
                    name.to_owned()
                } else {
                    format!("minecraft:{name}")
                },
                id,
            ))
        })
        .collect()
}

fn gallery_state_props(state_name: &str) -> (String, Vec<(String, String)>) {
    let Some((base, props)) = state_name.split_once('[') else {
        return (state_name.to_owned(), Vec::new());
    };
    let props = props
        .trim_end_matches(']')
        .split(',')
        .filter_map(|part| {
            part.split_once('=')
                .map(|(key, value)| (key.to_owned(), value.to_owned()))
        })
        .collect();
    (base.to_owned(), props)
}

fn baked_face_direction(
    cullface: Option<Direction>,
    normal: [f32; 3],
) -> Option<Direction> {
    cullface.or_else(|| {
        const NORMALS: [[f32; 3]; 6] = [
            [0.0, -1.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, -1.0],
            [0.0, 0.0, 1.0],
            [-1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
        ];
        Direction::ALL
            .into_iter()
            .find(|direction| NORMALS[*direction as usize] == normal)
    })
}

/// Resolve the jar model's first material for each `Direction` slot of one
/// demo role. The state name (including its properties) comes from the pinned
/// registry artifact, so variant selection is data-driven rather than a
/// gallery-local copy of vanilla's state table.
fn gallery_baked_face_materials(
    bundle: &CompiledAssetBundle,
    block_table: &BlockTable,
    default_states: &[(String, u32)],
    role: megu_client_gpu::DemoBlockRole,
) -> [Option<GalleryFaceMaterial>; 6] {
    let registry_name = role.registry_name();
    let state_id = default_states
        .iter()
        .find_map(|(name, state_id)| (name.as_str() == registry_name).then_some(*state_id))
        .unwrap_or_else(|| panic!("registry artifact has no default state for {registry_name}"));
    let state_name = block_table
        .state_name(state_id)
        .unwrap_or_else(|| panic!("registry has no name for default state {state_id}"));
    let (block, props) = gallery_state_props(state_name);
    let prop_refs: Vec<(&str, &str)> = props
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    let baked = bundle
        .bake_block_with_uvs(&block, &prop_refs, [0, 0, 0])
        .unwrap_or_else(|error| panic!("client JAR cannot bake {state_name}: {error}"));
    let mut faces = <[Option<GalleryFaceMaterial>; 6]>::default();
    for quad in &baked {
        let Some(direction) = baked_face_direction(quad.cullface, quad.normal) else {
            continue;
        };
        let face = &mut faces[direction as usize];
        if face.is_none() {
            *face = Some(GalleryFaceMaterial {
                texture: quad.texture.clone(),
                tinted: quad.tintindex >= 0,
            });
        }
    }
    assert!(
        faces.iter().all(Option::is_some),
        "client JAR model for {state_name} does not cover every cube face: {faces:?}"
    );
    faces
}

/// Vanilla `LiquidBlockRenderer.setupSprites`: still on ±Y, flow on the four
/// sides. Fluid blocks have element-less models, so the model baker cannot
/// carry this fact; these two sprite ids are the small oracle pair already
/// pinned by the generated graphics-facts artifact (`fluid_sprites/water`).
fn gallery_water_face_materials() -> [Option<GalleryFaceMaterial>; 6] {
    let material = |texture: &str| {
        Some(GalleryFaceMaterial {
            texture: texture.to_owned(),
            tinted: true,
        })
    };
    let mut faces = <[Option<GalleryFaceMaterial>; 6]>::default();
    for direction in Direction::ALL {
        faces[direction as usize] = material(match direction {
            Direction::Down | Direction::Up => "minecraft:block/water_still",
            _ => "minecraft:block/water_flow",
        });
    }
    faces
}

fn gallery_material_slot(material_base: u32, role_index: usize, direction: Direction) -> u32 {
    material_base + role_index as u32 * Direction::ALL.len() as u32 + direction as u32
}

/// Build the demo chunk from the pinned registry, upload the client JAR's
/// block atlas, and retarget the demo quads to a tiny direction-split material
/// band. The production state→face table is crate-private because live
/// sessions own it; the gallery cannot call that seam from an integration
/// test. Splitting the fixture's material ids by face exercises the same
/// production atlas lookup in the terrain shader without duplicating mesh
/// facts or hardcoding per-state ids.
fn upload_jar_vanilla_demo_scene(
    renderer: &mut GpuRenderer,
    camera: [f32; 3],
) -> Option<DemoScene> {
    let jar = gallery_client_jar()?;
    let table_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../assets/block_states_1211.json");
    let blocks_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../assets/blocks_1211.json");
    if !table_path.is_file() || !blocks_path.is_file() {
        eprintln!(
            "gallery terrain: {} or {} is absent; using the procedural demo palette",
            table_path.display(),
            blocks_path.display()
        );
        return None;
    }
    let block_table = BlockTable::from_json_file(&table_path)
        .unwrap_or_else(|error| panic!("parse {}: {error}", table_path.display()));
    let default_states = gallery_registry_default_states(&blocks_path);
    let demo_table = DemoBlockTable::from_registry(&block_table)
        .expect("every demo role is a vanilla block");
    let mut scene = build_vanilla_demo_scene(camera, &block_table)
        .expect("registry-backed demo scene");

    let world_assets = VanillaWorldAssets::load_from_jar_and_packs(Some(&jar), &[]);
    let pack_rgb = |rgb: [u8; 3]| {
        (u32::from(rgb[0]) << 16) | (u32::from(rgb[1]) << 8) | u32::from(rgb[2])
    };
    // Vanilla Plains biome (temperature 0.8, downfall 0.4) sampled directly
    // from the client JAR's `grass.png` and `foliage.png` colormaps.
    let plains_grass_tint = pack_rgb(world_assets.sample_biome_tint(0.8, 0.4));
    let plains_foliage_tint = pack_rgb(sample_colormap_tint(
        world_assets.colormap(VanillaColormap::Foliage),
        0.8,
        0.4,
    ));

    let (layer, report) = vanilla_jar_texture_layer(&jar)
        .unwrap_or_else(|error| panic!("read client JAR {}: {error}", jar.display()));
    assert!(
        report.entries_loaded > 0,
        "client JAR {} supplied no block asset entries",
        jar.display()
    );
    let bundle = CompiledAssetBundle::build(&[layer])
        .unwrap_or_else(|error| panic!("compile client JAR {} block atlas: {error}", jar.display()));
    renderer
        .upload_block_atlas(&bundle.atlas, &bundle.mipmaps)
        .expect("upload vanilla block atlas");
    let animated = renderer.set_atlas_animations(&bundle.animations, &bundle.atlas, &bundle.mipmaps, 0);
    assert!(
        animated > 0,
        "the vanilla block atlas carries no animated sprite playback tables"
    );

    let mut role_faces = Vec::with_capacity(megu_client_gpu::DemoBlockRole::ALL.len());
    for role in megu_client_gpu::DemoBlockRole::ALL {
        role_faces.push(if role == megu_client_gpu::DemoBlockRole::Water {
            gallery_water_face_materials()
        } else {
            gallery_baked_face_materials(&bundle, &block_table, &default_states, role)
        });
    }

    let material_base = block_table.state_names().len() as u32;
    let mut assignments = Vec::new();
    for (role_index, faces) in role_faces.iter().enumerate() {
        for direction in Direction::ALL {
            let material = faces[direction as usize]
                .as_ref()
                .expect("every demo face material resolved above");
            assignments.push((
                gallery_material_slot(material_base, role_index, direction),
                material.texture.clone(),
            ));
        }
    }
    let assignment_refs: Vec<(u32, &str)> = assignments
        .iter()
        .map(|(state, texture)| (*state, texture.as_str()))
        .collect();
    renderer
        .set_block_state_sprites(&assignment_refs)
        .expect("bind direction-split vanilla demo materials");

    for quad in scene
        .opaque_quads
        .iter_mut()
        .chain(scene.translucent_quads.iter_mut())
    {
        let mut retargeted = false;
        for (role_index, role) in megu_client_gpu::DemoBlockRole::ALL.into_iter().enumerate() {
            if quad.state_id != demo_table.state_id(role) {
                continue;
            }
            let direction = quad.direction;
            quad.state_id = gallery_material_slot(material_base, role_index, direction);
            if !role_faces[role_index][direction as usize]
                .as_ref()
                .expect("face material")
                .tinted
            {
                quad.tint = 0;
            } else if role == megu_client_gpu::DemoBlockRole::Grass {
                quad.tint = plains_grass_tint;
            } else if role == megu_client_gpu::DemoBlockRole::Leaves {
                quad.tint = plains_foliage_tint;
            }
            retargeted = true;
            break;
        }
        assert!(
            retargeted,
            "registry demo emitted state {} outside its owning demo table",
            quad.state_id
        );
    }
    Some(scene)
}

fn upload_gallery_demo_scene(renderer: &mut GpuRenderer, camera: [f32; 3]) -> bool {
    let Some(scene) = upload_jar_vanilla_demo_scene(renderer, camera) else {
        renderer
            .upload_scene(&build_demo_scene(camera))
            .expect("demo scene upload");
        return false;
    };
    renderer.upload_scene(&scene).expect("demo scene upload");
    true
}

// ---------------------------------------------------------------------------
// gallery_02 — Vanilla world at noon vs midnight
// ---------------------------------------------------------------------------

#[test]
fn gallery_02_vanilla_day_vs_night_world() {
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let (w, h) = (160u32, 90u32);
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    let camera = Camera {
        position: [8.0, 15.0, 26.0],
        yaw_deg: 0.0,
        pitch_deg: -16.0,
        ..Camera::default()
    };
    let jar_terrain = upload_gallery_demo_scene(&mut renderer, camera.position);
    renderer.upload_world_env_assets(&VanillaWorldAssets::fallback());

    renderer.set_visual_style(VisualStylePreset::Vanilla);
    renderer.set_world_is_flat(true);
    let atmosphere = BiomeAtmosphereBlender::new(AtmosphereParams::default());
    let fades = ChunkFadeTracker::new();
    let render = |renderer: &mut GpuRenderer, ticks: u64, sun_dir: [f32; 3]| {
        renderer.set_world_env_frame(
            0,
            0.0,
            0.0,
            0,
            CameraFluid::None,
            false,
            0,
            sun_dir,
            0.0,
        );
        renderer
            .capture_frame_view(w, h, &camera, &atmosphere, &fades, ticks, &[], 0.0)
            .expect("world captured frame")
    };

    let day_frame = render(&mut renderer, 6_000, [0.0, 1.0, 0.0]);
    let night_frame = render(&mut renderer, 18_000, [0.0, -1.0, 0.0]);
    assert_meta_sidecar_complete(&day_frame, "02_vanilla_day.png");
    assert_meta_sidecar_complete(&night_frame, "02_vanilla_night.png");
    let day = &day_frame.rgba;
    let night = &night_frame.rgba;
    assert_eq!(day.len(), (w * h * 4) as usize);
    assert_eq!(night.len(), day.len());

    for (name, frame) in [("day", day), ("night", night)] {
        assert!(
            count_matching(frame, |px| px[0] != 0 || px[1] != 0 || px[2] != 0)
                > (w * h) as usize / 4,
            "{name} world frame is nearly black"
        );
    }

    if jar_terrain {
        // The procedural palette is one colour per face. Real 16×16 atlas art
        // keeps high-frequency texel detail even after lighting and the fixed
        // offscreen pipeline, so the foreground-third colour census separates
        // "the JAR atlas reached the terrain shader" from a flat debug quad
        // without pinning any vanilla texture byte values.
        let bottom = &day[(w as usize * (h as usize * 2 / 3)) * 4..];
        let distinct = bottom
            .as_chunks::<4>()
            .0
            .iter()
            .map(|px| [px[0], px[1], px[2]])
            .collect::<std::collections::BTreeSet<_>>()
            .len();
        assert!(
            distinct > 300,
            "JAR-backed terrain still looks like flat palette fills: {distinct} distinct RGB values"
        );
    }

    // Noon: bright blue sky — the top of the frame must be clearly blue
    // (blue channel dominates red) and luminous.
    let top_strip = &day[..(w as usize * 12) * 4];
    let mut top_r = 0.0f64;
    let mut top_g = 0.0f64;
    let mut top_b = 0.0f64;
    let mut top_lum = 0.0f64;
    for px in top_strip.as_chunks::<4>().0 {
        top_r += f64::from(px[0]);
        top_g += f64::from(px[1]);
        top_b += f64::from(px[2]);
        top_lum += f64::from(luma8(*px));
    }
    let n = top_strip.len() / 4;
    assert!(
        top_b / n as f64 > top_r / n as f64 + 15.0,
        "noon sky is not blue-dominant: r={} g={} b={}",
        top_r / n as f64,
        top_g / n as f64,
        top_b / n as f64
    );
    assert!(
        top_lum / n as f64 > 90.0,
        "noon sky is not bright daylight: lum={}",
        top_lum / n as f64
    );

    // The fixed pose puts rows 24..32 of the centre column just across the
    // horizon. Vanilla superflat keeps the lower hemisphere in the sky/fog
    // gradient there; the Overworld sea-level horizon defect instead draws
    // the black void disc across those exact pixels. Keep this resolution-
    // local because the camera, terrain and output size are all pinned.
    let mut lower_horizon_blue = 0usize;
    for y in 24usize..32 {
        for x in (w as usize / 2 - 4)..(w as usize / 2 + 5) {
            let base = (y * w as usize + x) * 4;
            let px = [
                day[base],
                day[base + 1],
                day[base + 2],
                day[base + 3],
            ];
            if px[2] > px[0].saturating_add(15) && luma8(px) > 80.0 {
                lower_horizon_blue += 1;
            }
        }
    }
    assert!(
        lower_horizon_blue > 30,
        "superflat lower horizon is not sky/fog blue (void disc regression): {lower_horizon_blue}"
    );

    // Midnight: the whole frame must be far darker than noon, with a dim
    // night sky (no blue daylight cast).
    let day_mean = mean_luma(day);
    let night_mean = mean_luma(night);
    assert!(
        night_mean * 2.0 < day_mean,
        "midnight frame is not dark: day={day_mean} night={night_mean}"
    );
    let night_top = mean_luma(&night[..(w as usize * 12) * 4]);
    assert!(night_top < 70.0, "midnight sky is not dark: {night_top}");
    let changed = day
        .as_chunks::<4>()
        .0
        .iter()
        .zip(night.as_chunks::<4>().0.iter())
        .filter(|(a, b)| a != b)
        .count();
    assert!(
        changed > (w * h) as usize / 4,
        "day/night frames barely differ"
    );

    dump_gallery("02_vanilla_day.png", w, h, &day_frame.rgba);
    dump_gallery_meta("02_vanilla_day.png", &day_frame);
    dump_gallery("02_vanilla_night.png", w, h, &night_frame.rgba);
    dump_gallery_meta("02_vanilla_night.png", &night_frame);
}

// ---------------------------------------------------------------------------
// gallery_03 — MeguNatural cave skylight: VolumetricLightPass + HDR pipeline
// ---------------------------------------------------------------------------

const SKY_W: u32 = 128;
const SKY_H: u32 = 64;
const SKY_SMAP: u32 = 64;

/// Main-diagonal band distance `|nx - ny|` for the skylight aperture.
fn band_dist(x: u32, y: u32) -> f32 {
    let nx = x as f32 / (SKY_W - 1) as f32;
    let ny = y as f32 / (SKY_H - 1) as f32;
    (nx - ny).abs()
}

/// Deterministic per-pixel hash in `[0, 1)` for rock texture variation.
fn rock_hash(x: u32, y: u32) -> f32 {
    let mut h = x.wrapping_mul(0x9E37_79B1) ^ y.wrapping_mul(0x85EB_CA77);
    h ^= h >> 16;
    h = h.wrapping_mul(0xC2B2_AE3D);
    h ^= h >> 13;
    (h % 1024) as f32 / 1024.0
}

/// The synthetic cave scene in linear HDR: near-black rock with a smooth
/// diagonal skylight aperture band (bright core + faint outer glow).
fn cave_scene_hdr() -> Vec<[f32; 4]> {
    let mut pixels = Vec::with_capacity((SKY_W * SKY_H) as usize);
    for y in 0..SKY_H {
        for x in 0..SKY_W {
            let n = rock_hash(x, y);
            // Deep cave rock: ~0.001 luminance, cool grey-blue, textured.
            let rock = 0.0009 * (0.75 + 0.5 * n);
            let mut rgb = [rock * 0.85, rock * 0.95, rock * 1.15];
            let d = band_dist(x, y);
            // Bright aperture core: |d| < ~0.03, smooth falloff to 0.05.
            let core = ((0.030 - d) / 0.020).clamp(0.0, 1.0);
            // Faint glow skirt out to |d| ~ 0.14.
            let glow = ((0.140 - d) / 0.110).clamp(0.0, 1.0);
            let core_rgb = [6.0f32, 7.5, 10.0];
            let glow_rgb = [0.35f32, 0.5, 0.75];
            for c in 0..3 {
                rgb[c] += core_rgb[c] * core * core + glow_rgb[c] * glow * 0.35;
            }
            pixels.push([rgb[0], rgb[1], rgb[2], 1.0]);
        }
    }
    pixels
}

fn hdr_texture_f16(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    pixels: &[[f32; 4]],
) -> wgpu::Texture {
    let mut data = Vec::with_capacity(pixels.len() * 8);
    for px in pixels {
        for c in px {
            data.extend_from_slice(&f32_to_f16(*c).to_le_bytes());
        }
    }
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: SKY_W,
            height: SKY_H,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(SKY_W * 8),
            rows_per_image: Some(SKY_H),
        },
        wgpu::Extent3d {
            width: SKY_W,
            height: SKY_H,
            depth_or_array_layers: 1,
        },
    );
    texture
}

fn srgb_output(device: &wgpu::Device, label: &str) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: SKY_W,
            height: SKY_H,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: HDR_OUTPUT_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

/// Histogram target EV of an HDR frame, computed with the same public
/// helpers the GPU histogram path uses — deterministic because the input
/// pixels are fixed.
fn histogram_target_ev(pixels: &[[f32; 4]]) -> f32 {
    let mut bins = [0u32; TONEMAP_HISTOGRAM_BINS];
    for px in pixels {
        bins[histogram_bin(scene_log_luminance([px[0], px[1], px[2]]))] += 1;
    }
    compute_target_exposure_from_histogram(&bins).expect("nonempty histogram")
}

/// Run the real auto-exposure + AgX + bloom composite until the adapted EV
/// converges on this frame's histogram target, then return the sRGB output.
fn run_hdr_gallery(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    input: &wgpu::TextureView,
    target_ev: f32,
) -> (Vec<u8>, f32) {
    // compensation cancels the scene EV so the converged exposure lands at
    // ~1.0 — absolute sRGB thresholds then measure the scene, not the meter.
    let config = HdrTonemapConfig {
        mode: TonemapMode::Agx,
        exposure_compensation: -target_ev,
        min_ev: -12.0,
        max_ev: 12.0,
        bloom_threshold: 1.0,
        bloom_intensity: 0.9,
        hdr_enabled: true,
        ..HdrTonemapConfig::default()
    };
    let mut pipeline = HdrPostPipeline::new(device, config, None);
    let output = srgb_output(device, "gallery-hdr-output");
    let output_view = output.create_view(&wgpu::TextureViewDescriptor::default());
    // dt=0.5s per step: exponential adaptation converges within a few
    // steps; 24 steps leave <1e-3 EV of residual regardless of direction.
    for _ in 0..24 {
        pipeline
            .apply(
                device,
                queue,
                input,
                (SKY_W, SKY_H),
                &output_view,
                (SKY_W, SKY_H),
                0.5,
            )
            .expect("hdr gallery apply");
    }
    let adapted = pipeline.adapted_ev();
    assert!(
        (adapted - target_ev).abs() < 0.05,
        "auto-exposure did not converge: adapted={adapted} target={target_ev}"
    );
    let rgba = readback_rgba8(device, queue, &output, SKY_W, SKY_H);
    (rgba, adapted)
}

#[test]
fn gallery_03_megu_natural_cave_skylight_hdr_volumetric() {
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let device = &ctx.device;
    let queue = &ctx.queue;

    let scene = cave_scene_hdr();
    assert_eq!(scene.len(), (SKY_W * SKY_H) as usize);

    // --- Volumetric inputs: synthetic CSM with a central skylight aperture
    // (same proven geometry as volumetric_and_lighting_tests) plus a gentle
    // scene-depth ramp for the bilateral upsample.
    let shadow_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("gallery-shadow-depth"),
        size: wgpu::Extent3d {
            width: SKY_SMAP,
            height: SKY_SMAP,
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
        label: Some("gallery-shadow-array-view"),
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    });
    // Ceiling at y = 20.0 (depth = (30 - 20)/60) so the entire 25-block
    // upward march stays strictly inside the cave below the solid roof.
    let ceiling_depth = 10.0f32 / 60.0;
    let floor_depth = 42.0f32 / 60.0;
    let mut depths = vec![ceiling_depth; (SKY_SMAP * SKY_SMAP) as usize];
    for ty in 0..SKY_SMAP {
        for tx in 0..SKY_SMAP {
            let x = tx as f32 - 31.5;
            let z = 31.5 - ty as f32;
            let dx = x - 2.0;
            let dz = z - (-2.0);
            if dx * dx + dz * dz < 2.4 * 2.4 {
                depths[(ty * SKY_SMAP + tx) as usize] = floor_depth;
            }
        }
    }

    let scene_depth_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("gallery-scene-depth"),
        size: wgpu::Extent3d {
            width: SKY_W,
            height: SKY_H,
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
        label: Some("gallery-scene-depth-view"),
        dimension: Some(wgpu::TextureViewDimension::D2),
        ..Default::default()
    });
    let mut scene_depths = vec![0.0f32; (SKY_W * SKY_H) as usize];
    for y in 0..SKY_H {
        for x in 0..SKY_W {
            scene_depths[(y * SKY_W + x) as usize] = 0.35 + 0.3 * (x as f32 / (SKY_W - 1) as f32);
        }
    }

    // Two HDR targets: identical cave scene, one receives MeguNatural
    // volumetric shafts, the other the inert Vanilla config (scene only).
    let hdr_natural = hdr_texture_f16(device, queue, "gallery-hdr-natural", &scene);
    let hdr_vanilla = hdr_texture_f16(device, queue, "gallery-hdr-vanilla", &scene);
    let natural_view = hdr_natural.create_view(&wgpu::TextureViewDescriptor::default());
    let vanilla_view = hdr_vanilla.create_view(&wgpu::TextureViewDescriptor::default());

    let light_view_proj = [
        [1.0 / 32.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, -1.0 / 60.0, 0.0],
        [0.0, 1.0 / 32.0, 0.0, 0.0],
        [0.0, 0.0, 0.5, 1.0],
    ];
    let mut base_frame = VolumetricFrame {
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
        // Far below every march sample: `underwater_factor` resolves to 0
        // for the whole sheet, so the water absorption tint and caustic
        // term stay out of the cave-mist shaft measurement.
        water_level_y: -1000.0,
        sea_level_y: 63.0,
        cave_amount: 1.0,
        height_scale: 48.0,
        light_view_proj: [light_view_proj, [[0.0; 4]; 4], [[0.0; 4]; 4]],
        cascade_count: 1,
        shadow_resolution: SKY_SMAP as f32,
        cascade_splits: [0.0, 0.0],
        caustics: VolumetricCaustics {
            strength: 0.0,
            scale: 0.85,
            speed: 1.0,
        },
        uw_absorption: 0.6,
        depth_sigma: 60.0,
        ..VolumetricFrame::default()
    };
    for slot in base_frame.light_view_proj.iter_mut().skip(1) {
        *slot = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
    }
    let mut natural_config =
        VolumetricLightConfig::for_visual_style(VisualStylePreset::MeguNatural);
    // Pure cave-mist shafts: no air/underwater density, and the 25-block
    // march (the proven aperture geometry) keeps every sample inside the
    // shadow map's +/-32 coverage so off-map can never read as "lit".
    natural_config.density_air = 0.0;
    natural_config.density_cave_mist = 0.10;
    natural_config.density_underwater = 0.0;
    natural_config.max_distance = 25.0;
    natural_config.near_fade_distance = 2.0;
    natural_config.intensity_cap = 4.0;
    let natural_frame = VolumetricFrame {
        config: natural_config,
        ..base_frame
    };
    let vanilla_frame = VolumetricFrame {
        config: VolumetricLightConfig::for_visual_style(VisualStylePreset::Vanilla),
        ..base_frame
    };

    let pass = VolumetricLightPass::new(device, SKY_W, SKY_H, TextureFormat::Rgba16Float, None);
    let compare_sampler = device.create_sampler(&shadow_compare_sampler());

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("gallery-volumetric-encoder"),
    });
    upload_depth_f32(
        device,
        queue,
        &mut encoder,
        &shadow_tex,
        SKY_SMAP,
        SKY_SMAP,
        &depths,
    );
    upload_depth_f32(
        device,
        queue,
        &mut encoder,
        &scene_depth_tex,
        SKY_W,
        SKY_H,
        &scene_depths,
    );
    let counts_before = pass.dispatch_counts();
    pass.encode(
        device,
        &mut encoder,
        queue,
        &natural_frame,
        &shadow_view,
        &compare_sampler,
        &scene_depth_view,
        &natural_view,
        wgpu::LoadOp::Load,
    );
    pass.encode(
        device,
        &mut encoder,
        queue,
        &vanilla_frame,
        &shadow_view,
        &compare_sampler,
        &scene_depth_view,
        &vanilla_view,
        wgpu::LoadOp::Load,
    );
    queue.submit([encoder.finish()]);
    let (raymarches, upsamples) = pass.dispatch_counts();
    assert_eq!(
        (raymarches - counts_before.0, upsamples - counts_before.1),
        (1, 1),
        "MeguNatural volumetric pass must dispatch exactly once; Vanilla must not"
    );

    // HDR readback: proves the volumetric+scene frame is finite before the
    // tonemap and feeds the CPU-side histogram mirror.
    let natural_hdr = readback_rgba16(device, queue, &hdr_natural, SKY_W, SKY_H);
    let vanilla_hdr = readback_rgba16(device, queue, &hdr_vanilla, SKY_W, SKY_H);
    assert_eq!(natural_hdr.len(), (SKY_W * SKY_H) as usize);
    for (i, px) in natural_hdr.iter().enumerate() {
        for c in px {
            assert!(
                c.is_finite() && *c >= 0.0,
                "non-finite HDR channel {c} at {i}"
            );
        }
    }

    let natural_ev = histogram_target_ev(&natural_hdr);
    let vanilla_ev = histogram_target_ev(&vanilla_hdr);
    let (nat, nat_adapted) = run_hdr_gallery(device, queue, &natural_view, natural_ev);
    let (van, _van_adapted) = run_hdr_gallery(device, queue, &vanilla_view, vanilla_ev);
    assert!(nat_adapted.is_finite());

    // --- Pixel masks -----------------------------------------------------
    // Rock: far from the aperture band AND far from frame centre (the
    // volumetric shaft clusters mid-frame).
    let is_rock = |x: u32, y: u32| {
        let nx = x as f32 / (SKY_W - 1) as f32;
        let ny = y as f32 / (SKY_H - 1) as f32;
        band_dist(x, y) > 0.5 && (nx - 0.5) * (nx - 0.5) + (ny - 0.5) * (ny - 0.5) > 0.09
    };
    let is_shaft = |x: u32, y: u32| band_dist(x, y) < 0.022;
    let is_halo = |x: u32, y: u32| {
        let d = band_dist(x, y);
        let nx = x as f32 / (SKY_W - 1) as f32;
        let ny = y as f32 / (SKY_H - 1) as f32;
        (0.17..0.32).contains(&d) && (nx - 0.5) * (nx - 0.5) + (ny - 0.5) * (ny - 0.5) < 0.20
    };
    let mean_over = |frame: &[u8], mask: &dyn Fn(u32, u32) -> bool| -> (f64, usize, u8) {
        let mut sum = 0.0f64;
        let mut max = 0u8;
        let mut n = 0usize;
        for y in 0..SKY_H {
            for x in 0..SKY_W {
                if mask(x, y) {
                    let px = pixel_at(frame, SKY_W, x, y);
                    sum += f64::from(luma8(px));
                    max = max.max(px[0].max(px[1]).max(px[2]));
                    n += 1;
                }
            }
        }
        (sum / n.max(1) as f64, n, max)
    };

    // Zero NaN / full-frame white-out on the tonemapped output (only the
    // narrow skylight aperture itself may peak near white, < 4% of the frame).
    let white = count_matching(&nat, |px| px[0] > 250 && px[1] > 250 && px[2] > 250);
    assert!(
        white * 25 < (SKY_W * SKY_H) as usize,
        "HDR output white-out: {white} pure-white pixels"
    );
    assert!(
        mean_luma(&nat) < 235.0,
        "HDR output mean luminance runaway: {}",
        mean_luma(&nat)
    );

    // Dark rock framing: < 60 sRGB (deep silhouette vs >180 skylight shaft).
    let (rock_mean, rock_n, rock_max) = mean_over(&nat, &is_rock);
    assert!(rock_n > 200, "rock mask too small: {rock_n}");
    assert!(
        rock_mean < 60.0,
        "cave rock framing is not dark: mean={rock_mean} max={rock_max}"
    );
    assert!(rock_max < 160, "rock framing has a hot pixel: {rock_max}");

    // Bright diagonal skylight shaft: > 180 sRGB along the band core.
    let (shaft_mean, shaft_n, shaft_max) = mean_over(&nat, &is_shaft);
    assert!(shaft_n > 50, "shaft mask too small: {shaft_n}");
    assert!(
        shaft_mean > 180.0,
        "skylight shaft is not bright: mean={shaft_mean} max={shaft_max}"
    );
    assert!(shaft_max > 200, "shaft has no >200 peak: {shaft_max}");

    // The shaft really is diagonal: the main-diagonal band must dwarf the
    // anti-diagonal band (both pass through frame centre, so a central
    // volumetric shaft lifts them equally and cannot fake the delta).
    let band_mean = |frame: &[u8], anti: bool| -> f64 {
        let mut sum = 0.0f64;
        let mut n = 0usize;
        for y in 0..SKY_H {
            for x in 0..SKY_W {
                let nx = x as f32 / (SKY_W - 1) as f32;
                let ny = y as f32 / (SKY_H - 1) as f32;
                let d = if anti {
                    (nx + ny - 1.0).abs()
                } else {
                    band_dist(x, y)
                };
                if d < 0.05 {
                    sum += f64::from(luma8(pixel_at(frame, SKY_W, x, y)));
                    n += 1;
                }
            }
        }
        sum / n.max(1) as f64
    };
    let main_band = band_mean(&nat, false);
    let anti_band = band_mean(&nat, true);
    assert!(
        main_band > anti_band + 60.0,
        "skylight is not diagonal: main={main_band} anti={anti_band}"
    );

    // Soft volumetric halo: the ring just outside the aperture band is
    // lifted by MeguNatural inscatter far more than by the vanilla scene.
    let (halo_nat, _, _) = mean_over(&nat, &is_halo);
    let (halo_van, halo_van_n, _) = mean_over(&van, &is_halo);
    assert!(halo_van_n > 50, "halo mask too small: {halo_van_n}");
    assert!(
        halo_nat > halo_van + 8.0,
        "MeguNatural volumetric halo missing: nat={halo_nat} vanilla={halo_van}"
    );
    assert!(
        halo_nat > rock_mean + 15.0,
        "halo is not visibly lifted over rock: halo={halo_nat} rock={rock_mean}"
    );

    let cave_camera = Camera {
        position: base_frame.camera_pos,
        ..Camera::default()
    };
    let nat_frame = probe_captured_frame(
        &ctx,
        SKY_W,
        SKY_H,
        VisualStylePreset::MeguNatural,
        6_000,
        cave_camera,
        nat,
    );
    let van_frame = probe_captured_frame(
        &ctx,
        SKY_W,
        SKY_H,
        VisualStylePreset::Vanilla,
        6_000,
        cave_camera,
        van,
    );
    assert_meta_sidecar_complete(&nat_frame, "03_megu_natural_cave_skylight.png");
    assert_meta_sidecar_complete(&van_frame, "03_vanilla_reference.png");
    dump_gallery("03_megu_natural_cave_skylight.png", SKY_W, SKY_H, &nat_frame.rgba);
    dump_gallery_meta("03_megu_natural_cave_skylight.png", &nat_frame);
    dump_gallery("03_vanilla_reference.png", SKY_W, SKY_H, &van_frame.rgba);
    dump_gallery_meta("03_vanilla_reference.png", &van_frame);
}

// ---------------------------------------------------------------------------
// gallery_04 — MenuBlur radius 5 vs 0 + entity_outline glowing border
// ---------------------------------------------------------------------------

const BLUR_W: u32 = 96;
const BLUR_H: u32 = 64;
const OUTLINE_W: u32 = 64;
const OUTLINE_H: u32 = 64;
const PROBE_FORMAT: TextureFormat = TextureFormat::Rgba8Unorm;

fn gallery_input_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> wgpu::Texture {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: PROBE_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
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
    texture
}

fn gallery_output_texture(
    device: &wgpu::Device,
    label: &str,
    width: u32,
    height: u32,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: PROBE_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

/// A fake menu background: dark panel left, lighter page right, one bright
/// "button" rectangle — hard edges for the blur to soften.
fn menu_probe_frame() -> Vec<u8> {
    let mut frame = vec![0u8; (BLUR_W * BLUR_H * 4) as usize];
    for y in 0..BLUR_H {
        for x in 0..BLUR_W {
            let at = ((y * BLUR_W + x) * 4) as usize;
            let (r, g, b) = if (56..76).contains(&x) && (18..32).contains(&y) {
                (228, 232, 240) // bright button
            } else if x < BLUR_W * 2 / 3 {
                (26, 30, 42) // dark menu panel
            } else {
                (96, 104, 122) // lighter page
            };
            frame[at..at + 4].copy_from_slice(&[r, g, b, 255]);
        }
    }
    frame
}

/// Largest horizontal luminance step between adjacent texels.
fn max_horizontal_step(rgba: &[u8], width: u32, height: u32) -> f32 {
    let mut max_step = 0.0f32;
    for y in 0..height {
        for x in 0..width.saturating_sub(1) {
            let a = pixel_at(rgba, width, x, y);
            let b = pixel_at(rgba, width, x + 1, y);
            max_step = max_step.max((luma8(a) - luma8(b)).abs());
        }
    }
    max_step
}

#[test]
fn gallery_04_menu_blur_and_entity_outline_postchain() {
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let device = &ctx.device;
    let queue = &ctx.queue;
    let software = ctx.report.device_type == wgpu::DeviceType::Cpu;

    // --- MenuBlur: radius 5 vs radius 0 -------------------------------
    let frame = menu_probe_frame();
    let input = gallery_input_texture(device, queue, "gallery-blur-input", BLUR_W, BLUR_H, &frame);
    let input_view = input.create_view(&wgpu::TextureViewDescriptor::default());

    let mut blurred_out = None;
    for (label, blurriness) in [("gallery-blur-5", 5.0f32), ("gallery-blur-0", 0.0f32)] {
        let mut blur = MenuBlur::new(device, PROBE_FORMAT, software, None);
        blur.set_blurriness(blurriness);
        let expected_radius = if software {
            blurriness * 0.5
        } else {
            blurriness
        };
        assert!(
            (blur.effective_radius() - expected_radius).abs() < 1.0e-6,
            "{label}: effective radius"
        );
        let output = gallery_output_texture(device, label, BLUR_W, BLUR_H);
        let output_view = output.create_view(&wgpu::TextureViewDescriptor::default());
        blur.apply(
            device,
            queue,
            &input_view,
            (BLUR_W, BLUR_H),
            &output_view,
            (BLUR_W, BLUR_H),
        )
        .expect("menu blur apply");
        let rgba = readback_rgba8(device, queue, &output, BLUR_W, BLUR_H);
        if blurriness > 0.0 {
            blurred_out = Some(rgba);
        } else {
            // Radius 0 is a single blit; allow ±1 LSB of unorm round-trip.
            let max_diff = rgba
                .iter()
                .zip(frame.iter())
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap_or(0);
            assert!(
                max_diff <= 1,
                "radius-0 menu blur must be a passthrough: max_diff={max_diff}"
            );
        }
    }
    let blurred = blurred_out.expect("blurred frame");

    // Step-edge smoothness: the radius-5 blur must shrink the largest
    // adjacent-texel jump and produce intermediate values along edges.
    let sharp_step = max_horizontal_step(&frame, BLUR_W, BLUR_H);
    let blur_step = max_horizontal_step(&blurred, BLUR_W, BLUR_H);
    assert!(
        blur_step * 2.0 < sharp_step,
        "blur did not soften the step edge: sharp={sharp_step} blurred={blur_step}"
    );
    let mut intermediates = 0usize;
    for y in 0..BLUR_H {
        for x in 1..BLUR_W {
            let a = pixel_at(&frame, BLUR_W, x - 1, y);
            let b = pixel_at(&frame, BLUR_W, x, y);
            let lo = luma8(a).min(luma8(b));
            let hi = luma8(a).max(luma8(b));
            if hi - lo > 60.0 {
                let mid = pixel_at(&blurred, BLUR_W, x, y);
                let l = luma8(mid);
                if l > lo + 8.0 && l < hi - 8.0 {
                    intermediates += 1;
                }
            }
        }
    }
    assert!(
        intermediates > 20,
        "blur produced too few intermediate edge texels: {intermediates}"
    );

    // --- entity_outline post chain -------------------------------------
    let (ow, oh) = (OUTLINE_W, OUTLINE_H);
    let mut main = vec![0u8; (ow * oh * 4) as usize];
    for px in main.as_chunks_mut::<4>().0 {
        px.copy_from_slice(&[96, 96, 96, 255]);
    }
    let mut mask = vec![0u8; (ow * oh * 4) as usize];
    for y in 18..46u32 {
        for x in 20..44u32 {
            let at = ((y * ow + x) * 4) as usize;
            mask[at..at + 4].copy_from_slice(&[255, 255, 255, 255]);
        }
    }
    let spec = PostChainSpec::parse("entity_outline", VANILLA_ENTITY_OUTLINE_POST_JSON)
        .expect("entity_outline parses");
    let programs = ProgramSpec::vanilla_defaults();
    let runtime =
        PostChainRuntime::new(device, queue, &spec, &programs, ow, oh, PROBE_FORMAT, None)
            .expect("entity_outline runtime builds");
    assert_eq!(runtime.pass_count(), 4);
    assert_eq!(runtime.last_outtarget(), "final");
    let outline = runtime
        .run(
            device,
            queue,
            &[
                PostChainInput {
                    target: "minecraft:main",
                    rgba: main.as_slice(),
                },
                PostChainInput {
                    target: "final",
                    rgba: mask.as_slice(),
                },
            ],
        )
        .expect("entity_outline chain runs");
    assert_eq!(outline.rgba.len(), (ow * oh * 4) as usize);

    // Deep inside the mask and far outside it the Sobel alpha is zero.
    assert_eq!(
        pixel_at(&outline.rgba, ow, 32, 32)[3],
        0,
        "mask centre stays dark"
    );
    assert_eq!(
        pixel_at(&outline.rgba, ow, 2, 2)[3],
        0,
        "far field stays dark"
    );
    // The silhouette border glows: alpha rises in the ring just outside
    // the mask edge.
    let mut glowing = 0u32;
    let mut max_border = 0u8;
    for y in 0..oh {
        for x in 0..ow {
            let inside = (20..44).contains(&x) && (18..46).contains(&y);
            let ring = (16..20).contains(&x)
                || (44..48).contains(&x)
                || (14..18).contains(&y)
                || (46..50).contains(&y);
            if ring && !inside {
                let px = pixel_at(&outline.rgba, ow, x, y);
                if px[3] > 0 {
                    glowing += 1;
                    max_border = max_border.max(px[3]);
                }
            }
        }
    }
    assert!(glowing > 20, "entity_outline border too thin: {glowing}");
    assert!(max_border > 100, "outline halo is not bright: {max_border}");

    // --- Composite gallery PNG: blurred menu | glowing outline ---------
    let mut sheet = vec![0u8; ((BLUR_W + OUTLINE_W) * BLUR_H * 4) as usize];
    for y in 0..BLUR_H {
        for x in 0..BLUR_W {
            let src = ((y * BLUR_W + x) * 4) as usize;
            let dst = ((y * (BLUR_W + OUTLINE_W) + x) * 4) as usize;
            sheet[dst..dst + 4].copy_from_slice(&blurred[src..src + 4]);
        }
        for x in 0..OUTLINE_W {
            let src = ((y * OUTLINE_W + x) * 4) as usize;
            let dst = ((y * (BLUR_W + OUTLINE_W) + BLUR_W + x) * 4) as usize;
            // Composite the entity-outline alpha mask over an opaque dark
            // backdrop, matching how the post chain blends over the scene.
            let a = u16::from(outline.rgba[src + 3]);
            sheet[dst] = ((u16::from(outline.rgba[src]) * a + 127) / 255) as u8;
            sheet[dst + 1] = ((u16::from(outline.rgba[src + 1]) * a + 127) / 255) as u8;
            sheet[dst + 2] = ((u16::from(outline.rgba[src + 2]) * a + 127) / 255) as u8;
            sheet[dst + 3] = 255;
        }
    }
    let sheet_frame = probe_captured_frame(
        &ctx,
        BLUR_W + OUTLINE_W,
        BLUR_H,
        VisualStylePreset::Vanilla,
        0,
        Camera::default(),
        sheet,
    );
    assert_meta_sidecar_complete(&sheet_frame, "04_menu_blur_and_outline.png");
    dump_gallery(
        "04_menu_blur_and_outline.png",
        BLUR_W + OUTLINE_W,
        BLUR_H,
        &sheet_frame.rgba,
    );
    dump_gallery_meta("04_menu_blur_and_outline.png", &sheet_frame);
}

// ---------------------------------------------------------------------------
// gallery_05 — the client JAR's own texels behind the same capture path
// ---------------------------------------------------------------------------
//
// Frames 01-04 render from `VanillaWorldAssets::fallback()`: deterministic
// procedural art that proves the composite path, the UI atlas seam and the post
// chain, never that a decoded vanilla texture reached the GPU. This frame
// closes that gap where the host can answer it — a local client JAR — and
// asserts nothing about pixels when there is no JAR to sample, so a clean-room
// checkout stays green.

/// The client JAR this host can prove the textured path with, if any.
///
/// `MEGU_VANILLA_CLIENT_JAR` is checked first because the Python corpus oracles
/// (`tools/parity_corpus/jar.py`) read that name, so one export serves both
/// toolchains. An exported JAR that is not readable is a broken environment
/// rather than an absent one: failing here keeps a fixture that silently
/// measured nothing from reading as green.
fn gallery_client_jar() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("MEGU_VANILLA_CLIENT_JAR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
    {
        assert!(
            is_valid_jar_candidate(&path),
            "MEGU_VANILLA_CLIENT_JAR={} is not a readable client JAR",
            path.display()
        );
        return Some(path);
    }
    // The production chain: launcher `versions/<id>/<id>.jar` and metadata
    // library slots, then Megu's own bootstrap cache.
    VanillaAssetResolver::for_session(&SessionPaths::default()).resolve_jar()
}

#[test]
fn gallery_05_vanilla_client_jar_textured_sky_frame() {
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    // A client JAR is a user-supplied local input, not repository data, so its
    // absence is an ordinary precondition of this fixture and not a GPU skip.
    let Some(jar) = gallery_client_jar() else {
        eprintln!(
            "gallery 05: no vanilla client JAR (MEGU_VANILLA_CLIENT_JAR or a launcher cache); \
             the jar-backed textured frame was not captured"
        );
        return;
    };

    let jar_assets = VanillaWorldAssets::load_from_jar_and_packs(Some(&jar), &[]);
    let fallback_assets = VanillaWorldAssets::fallback();

    // Premise 1: the loader decoded the archive. A catalogued texture that still
    // reports `from_jar == false` is a procedural stand-in where vanilla art
    // belongs, and every pixel drawn from it would be approximate.
    let mut approximate: Vec<String> = Vec::new();
    for id in VanillaEnvTexture::ALL {
        if !jar_assets.env_texture(id).from_jar {
            approximate.push(id.path().to_owned());
        }
    }
    for id in VanillaColormap::ALL {
        if !jar_assets.colormap(id).from_jar {
            approximate.push(id.path().to_owned());
        }
    }
    for id in VanillaMiscOverlay::ALL {
        if !jar_assets.misc_overlay(id).from_jar {
            approximate.push(id.path().to_owned());
        }
    }
    for (stage, texture) in jar_assets.destroy_stages.iter().enumerate() {
        if !texture.from_jar {
            approximate.push(format!("destroy stage {stage}"));
        }
    }
    assert!(
        approximate.is_empty(),
        "the client JAR {} did not supply {}; loader notes: {:?}",
        jar.display(),
        approximate.join(", "),
        jar_assets.notes
    );

    // Premise 2: the production tint sampler returns the JAR's texels. Vanilla
    // indexes `grass.png` at `(1 - temperature, 1 - downfall * temperature)`;
    // reading the loaded sheet at that coordinate is what separates "the seam
    // samples the decoded art" from "the seam computes a plausible green".
    let grass = jar_assets.colormap(VanillaColormap::Grass);
    assert_eq!(
        (grass.width, grass.height),
        (256, 256),
        "a vanilla colormap sheet is 256x256 texels"
    );
    let mut sampled = 0usize;
    let mut differing = 0usize;
    for temperature_step in 0..16u32 {
        for downfall_step in 0..16u32 {
            let (temperature, downfall) =
                (temperature_step as f32 / 15.0, downfall_step as f32 / 15.0);
            let x = ((1.0 - temperature) * 255.0) as u32;
            let y = ((1.0 - downfall * temperature) * 255.0) as u32;
            let at = (y as usize * grass.width as usize + x as usize) * 4;
            let texel = [grass.rgba[at], grass.rgba[at + 1], grass.rgba[at + 2]];
            assert_eq!(
                jar_assets.sample_biome_tint(temperature, downfall),
                texel,
                "biome tint at ({temperature}, {downfall}) is not the JAR texel"
            );
            sampled += 1;
            if fallback_assets.sample_biome_tint(temperature, downfall) != texel {
                differing += 1;
            }
        }
    }
    assert!(
        differing * 2 > sampled,
        "the procedural colormap agrees with the JAR sheet at {differing}/{sampled} samples, \
         so this comparison cannot tell decoded art from the fallback"
    );

    // Premise 3: the RGBA strip the block-break pass samples carries the JAR's
    // ten crack sheets instead of this module's fracture fallback.
    let strip = pack_destroy_stage_strip(&jar_assets);
    assert!(
        !strip.fallback_stages.iter().any(|fallback| *fallback),
        "a destroy stage in the GPU strip is procedural, not the JAR sheet"
    );
    let (tile_width, tile_height) = (strip.tile_width as usize, strip.height as usize);
    for (stage, source) in jar_assets.destroy_stages.iter().enumerate() {
        assert_eq!(
            (source.width as usize, source.height as usize),
            (tile_width, tile_height),
            "stage {stage} does not match the strip's packed tile size"
        );
        for row in 0..tile_height {
            let src = row * tile_width * 4;
            let dst = (row * strip.width as usize + stage * tile_width) * 4;
            assert_eq!(
                &strip.rgba[dst..dst + tile_width * 4],
                &source.rgba[src..src + tile_width * 4],
                "destroy stage {stage} row {row} in the GPU strip is not the JAR texel"
            );
        }
    }

    // Noon puts the sun overhead (`compute_sun_direction(6_000)` is `[0, 1, 0]`)
    // and the camera is pitched up at it, so the sun's 33.4° billboard covers a
    // fifth of the frame: the frame's pixels are the uploaded
    // `environment/sun.png` texels, magnified across the screen.
    let (w, h) = (160u32, 90u32);
    let camera = Camera {
        position: [8.0, 200.0, 26.0],
        yaw_deg: 0.0,
        pitch_deg: 75.0,
        ..Camera::default()
    };
    let atmosphere = BiomeAtmosphereBlender::new(AtmosphereParams::default());
    let fades = ChunkFadeTracker::new();
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    renderer
        .upload_scene(&build_demo_scene(camera.position))
        .expect("demo scene upload");
    renderer.set_visual_style(VisualStylePreset::Vanilla);
    let capture = |renderer: &mut GpuRenderer, assets: &VanillaWorldAssets| {
        renderer.upload_world_env_assets(assets);
        renderer.set_world_env_frame(
            0,
            0.0,
            0.0,
            0,
            CameraFluid::None,
            false,
            0,
            [0.0, 1.0, 0.0],
            0.0,
        );
        renderer
            .capture_frame_view(w, h, &camera, &atmosphere, &fades, 6_000, &[], 0.0)
            .expect("sky captured frame")
    };
    let fallback_frame = capture(&mut renderer, &fallback_assets);
    let jar_frame = capture(&mut renderer, &jar_assets);
    for (label, frame) in [("fallback", &fallback_frame), ("jar", &jar_frame)] {
        assert_eq!(frame.meta.preset, VisualStylePreset::Vanilla);
        assert_eq!(frame.rgba.len(), (w * h * 4) as usize);
        assert!(
            frame.rgba.as_chunks::<4>().0.iter().all(|px| px[3] == 255),
            "{label} sky frame must stay opaque"
        );
    }
    // The celestial billboards sample the uploaded textures directly, so the
    // same scene carrying the JAR's texels cannot render the same pixels as the
    // procedural ones. Identical pixels would mean the upload never reached the
    // pass — exactly the defect this frame exists to catch.
    let differ = count_differing(&jar_frame.rgba, &fallback_frame.rgba);
    assert!(
        differ > 100,
        "the jar-backed frame differs from the fallback frame in only {differ} pixels: the \
         uploaded environment texels never reached the celestial pass"
    );
    assert_meta_sidecar_complete(&jar_frame, "05_vanilla_jar_sun.png");
    dump_gallery("05_vanilla_jar_sun.png", w, h, &jar_frame.rgba);
    dump_gallery_meta("05_vanilla_jar_sun.png", &jar_frame);
}
