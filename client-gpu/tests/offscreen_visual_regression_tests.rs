// SPDX-License-Identifier: LGPL-3.0-or-later
//! Automated offscreen GPU visual regression & pixel-invariant test suite.
//!
//! Renders real production scenes through `GpuRenderer::capture_frame_view`
//! (without requiring a desktop window or human playtest) and asserts
//! structural pixel invariants that catch real visual defects:
//!
//! 1. `offscreen_terrain_no_xray` — solid 3×3 terrain must stay 100% resident
//!    and leak zero background-sky X-ray pixels through the solid ground cone.
//! 2. `offscreen_stationary_camera_zero_jitter` — an alive, stationary camera
//!    stepped across 20 Hz tick boundaries via `CameraController::tick_on_session_clock`
//!    must keep exact FOV stability (`delta == 0.0`) and produce bit-identical
//!    GPU frames (`changed_px == 0`, `max_channel_diff == 0`).
//! 3. `offscreen_ui_inventory_recipe_book` — `ContainerScreenState` with
//!    `PLAYER_INVENTORY_SCHEMA` + Recipe Book must emit a single title (never
//!    duplicate `"Inventory"`), data-driven item icons on recipe book category
//!    tabs, zero `"!"` text stamps over slots, and real GPU contrast.
//! 4. `offscreen_ui_resource_packs_inworld_legibility` — in-world
//!    `ResourcePacksState` over a bright daytime sky must darken the scrim and
//!    maintain crisp foreground/background luma contrast.
//! 5. `offscreen_ui_gameplay_screens_polished` — `BedSleepOverlay`,
//!    `BookEditorState` (with `"book"` parchment sprite), `ShaderPackScreenState`,
//!    and `Screen::CommandBlock` must render Vanilla sprites + Japanese labels
//!    with crisp GPU contrast.
//!
//! When `MEGU_OFFSCREEN_QA_DIR` is set, every scene writes `<scene>.png` and
//! `<scene>.json` (`megu-offscreen-visual-qa-scene/1`) for `tools/offscreen_visual_qa.py`
//! to validate and diff against golden captures.

use std::path::PathBuf;

use megu_client::protocol::{decode_chunk_packet, ClientPlayEvent, PlayEvent, TeleportSync};
use megu_client_gpu::atmosphere::{AtmosphereParams, BiomeAtmosphereBlender, ChunkFadeTracker};
use megu_client_gpu::live_session::LiveSession;
use megu_client_gpu::renderer::{
    gpu_device_for_test, CaptureFrameMeta, GpuRenderer, OFFSCREEN_FORMAT,
};
use megu_client_gpu::window::{CameraController, PLAYER_INVENTORY_MENU_ID, PLAYER_INVENTORY_SCHEMA};
use megu_client_gpu::Camera;
use megu_client_mesh::RenderBackendPreference;
use megu_kernel::debug_chords::build_chunk_border_lines;
use megu_core::rev::{UiLayer, UiLayerBus};
use megu_core::ui_contract::SpriteId;
use megu_ui::container_screen::{
    ContainerScreenState, GuiSpace, RecipeBookEntry, RecipeBookKind, RecipeBookTab,
    RecipeBookUiState, UiItemStack,
};
use megu_ui::draw::{
    encode_png_rgba, gui_texture_ids, GuiSpriteAtlas, GuiSpriteEntry, ItemIconAtlas,
    ItemIconAtlasBuilder, UiCommand, UiDrawList, UiVertex,
};
use megu_ui::gameplay_screens::{BedSleepOverlay, BookEditorState};
use megu_ui::resource_packs_screen::{
    ResourcePackEntry, ResourcePacksState, UNKNOWN_PACK_SPRITE_KEY,
};
use megu_ui::retained_cache::UiRetainedCache;
use megu_ui::shader_screen::{
    ShaderOptionKind, ShaderOptionRow, ShaderPackScreenDefinition, ShaderPackScreenState,
};
use megu_ui::state::{CommandBlockState, Screen, UiLang, UiState};

const QA_SCENE_SCHEMA: &str = "megu-offscreen-visual-qa-scene/1";
const FRAME_W: u32 = 640;
const FRAME_H: u32 = 360;
const UI_FRAME_W: u32 = 854;
const UI_FRAME_H: u32 = 480;

fn qa_out_dir() -> Option<PathBuf> {
    std::env::var_os("MEGU_OFFSCREEN_QA_DIR").map(PathBuf::from)
}

fn write_scene_artifacts(
    scene: &str,
    width: u32,
    height: u32,
    rgba: &[u8],
    metrics: &[(&str, f64)],
    adapter: &str,
) {
    let Some(dir) = qa_out_dir() else {
        return;
    };
    std::fs::create_dir_all(&dir).expect("create MEGU_OFFSCREEN_QA_DIR");
    let png = encode_png_rgba(width, height, rgba);
    std::fs::write(dir.join(format!("{scene}.png")), png).expect("write scene PNG");

    let mut body = String::from("{\"schema\":\"");
    body.push_str(QA_SCENE_SCHEMA);
    body.push_str("\",\"scene\":\"");
    body.push_str(scene);
    body.push_str("\",\"status\":\"pass\",\"width\":");
    body.push_str(&width.to_string());
    body.push_str(",\"height\":");
    body.push_str(&height.to_string());
    body.push_str(",\"adapter\":\"");
    for ch in adapter.chars() {
        match ch {
            '"' => body.push_str("\\\""),
            '\\' => body.push_str("\\\\"),
            c if (c as u32) < 0x20 => body.push_str(&format!("\\u{:04x}", c as u32)),
            c => body.push(c),
        }
    }
    body.push_str("\",\"metrics\":{");
    for (index, (key, value)) in metrics.iter().enumerate() {
        if index > 0 {
            body.push(',');
        }
        assert!(value.is_finite(), "metric {key} must be finite, got {value}");
        body.push('"');
        body.push_str(key);
        body.push_str("\":");
        body.push_str(&format!("{value}"));
    }
    body.push_str("}}");
    std::fs::write(dir.join(format!("{scene}.json")), body).expect("write scene JSON");
}

fn varint(bytes: &mut Vec<u8>, mut value: u32) {
    loop {
        let part = (value & 0x7f) as u8;
        value >>= 7;
        bytes.push(part | if value == 0 { 0 } else { 0x80 });
        if value == 0 {
            break;
        }
    }
}

fn solid_stone_chunk_body(cx: i32, cz: i32, stone_section: i32) -> Vec<u8> {
    let mut sections = Vec::new();
    for section in 0..24 {
        let filled = section == stone_section;
        sections.extend_from_slice(&(if filled { 4096i16 } else { 0 }).to_be_bytes());
        sections.push(0); // single-valued block palette
        varint(&mut sections, if filled { 1 } else { 0 });
        varint(&mut sections, 0);
        sections.push(0); // single-valued biome palette
        varint(&mut sections, 0);
        varint(&mut sections, 0);
    }
    let mut body = Vec::new();
    body.extend_from_slice(&cx.to_be_bytes());
    body.extend_from_slice(&cz.to_be_bytes());
    body.extend_from_slice(&[10, 0]); // empty heightmap NBT
    varint(&mut body, sections.len() as u32);
    body.extend_from_slice(&sections);
    for _ in 0..7 {
        varint(&mut body, 0);
    }
    body
}

fn session_with_3x3_stone_plateau(feet: [f64; 3]) -> LiveSession {
    let mut live = LiveSession::offline_with_null_audio();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::Teleport(TeleportSync {
        x: feet[0],
        y: feet[1],
        z: feet[2],
        yaw: 0.0,
        pitch: -35.0,
        flags: 0,
        teleport_id: 1,
    })))
    .unwrap();
    for cx in -1..=1 {
        for cz in -1..=1 {
            let chunk = decode_chunk_packet(&solid_stone_chunk_body(cx, cz, 4), 24, 64)
                .expect("decode stone chunk");
            live.apply_event(ClientPlayEvent::Play(PlayEvent::ChunkData(Box::new(chunk))))
                .unwrap();
        }
    }
    for _ in 0..16 {
        if live.world.pending_mesh_sections() == 0 {
            break;
        }
        live.world
            .rebuild_dirty_bounded(256, [feet[0] as f32, feet[1] as f32, feet[2] as f32])
            .expect("mesh rebuild");
    }
    assert_eq!(live.world.pending_mesh_sections(), 0);
    live
}

fn capture_rgba_at(
    renderer: &mut GpuRenderer,
    width: u32,
    height: u32,
    camera: &Camera,
    world_time_ticks: u64,
) -> (Vec<u8>, CaptureFrameMeta) {
    let atmosphere = BiomeAtmosphereBlender::new(AtmosphereParams::default());
    let fades = ChunkFadeTracker::new();
    let frame = renderer
        .capture_frame_view(
            width,
            height,
            camera,
            &atmosphere,
            &fades,
            world_time_ticks,
            &[],
            0.0,
        )
        .expect("capture_frame_view must succeed");
    assert_eq!(frame.rgba.len(), (width * height * 4) as usize);
    (frame.rgba, frame.meta)
}

fn capture_rgba(
    renderer: &mut GpuRenderer,
    width: u32,
    height: u32,
    camera: &Camera,
) -> (Vec<u8>, CaptureFrameMeta) {
    capture_rgba_at(renderer, width, height, camera, 6000)
}

fn render_viewmodel_offscreen(
    ctx: &megu_client_gpu::renderer::GpuDevice,
    pass: &mut megu_client_gpu::viewmodel_pass::FirstPersonViewmodelPass,
    vm: &megu_client_gpu::renderer::FirstPersonViewmodel,
    width: u32,
    height: u32,
) -> Vec<u8> {
    assert_eq!(
        (width * 4) % 256,
        0,
        "viewmodel readback row must be 256-byte aligned"
    );
    let size = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let make_texture = |label: &str,
                        format: wgpu::TextureFormat,
                        usage: wgpu::TextureUsages| {
        ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    };
    let target = make_texture(
        "scene10-viewmodel-target",
        wgpu::TextureFormat::Rgba8UnormSrgb,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
    );
    let depth = make_texture(
        "scene10-viewmodel-depth",
        wgpu::TextureFormat::Depth32Float,
        wgpu::TextureUsages::RENDER_ATTACHMENT,
    );
    let target_view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let depth_view = depth.create_view(&wgpu::TextureViewDescriptor::default());
    let readback = ctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("scene10-viewmodel-readback"),
        size: u64::from(width * height * 4),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = ctx
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("scene10-viewmodel-encoder"),
        });
    {
        let _clear = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("scene10-viewmodel-clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target_view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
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
    pass.encode(
        &ctx.queue,
        &mut encoder,
        &target_view,
        &depth_view,
        vm,
        width as f32 / height as f32,
        [1.0; 3],
        None,
        false,
        0.0,
    );
    encoder.copy_texture_to_buffer(
        target.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
        },
        size,
    );
    ctx.queue.submit([encoder.finish()]);
    let slice = readback.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        tx.send(result).expect("scene10 map callback");
    });
    ctx.device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_secs(30)),
        })
        .expect("scene10 viewmodel readback poll");
    rx.recv_timeout(std::time::Duration::from_secs(30))
        .expect("scene10 viewmodel map callback timed out")
        .expect("scene10 viewmodel map failed");
    let mapped = slice.get_mapped_range().expect("scene10 mapped range");
    let bytes = mapped.to_vec();
    drop(mapped);
    readback.unmap();
    bytes
}

fn pixel_at(rgba: &[u8], idx: usize) -> [u8; 4] {
    let base = idx * 4;
    [rgba[base], rgba[base + 1], rgba[base + 2], rgba[base + 3]]
}

fn luma(px: [u8; 4]) -> u32 {
    (u32::from(px[0]) * 299 + u32::from(px[1]) * 587 + u32::from(px[2]) * 114) / 1000
}

fn max_channel_diff(a: &[u8], b: &[u8]) -> u8 {
    a.iter()
        .zip(b.iter())
        .map(|(&x, &y)| x.abs_diff(y))
        .max()
        .unwrap_or(0)
}

fn count_differing(a: &[u8], b: &[u8], tol: u8) -> usize {
    (0..a.len() / 4)
        .filter(|&i| {
            let pa = pixel_at(a, i);
            let pb = pixel_at(b, i);
            pa[0].abs_diff(pb[0]) > tol
                || pa[1].abs_diff(pb[1]) > tol
                || pa[2].abs_diff(pb[2]) > tol
        })
        .count()
}

fn upload_and_capture_ui(
    renderer: &mut GpuRenderer,
    width: u32,
    height: u32,
    list: &UiDrawList,
    icons: &ItemIconAtlas,
    sprites: &GuiSpriteAtlas,
) -> (Vec<u8>, CaptureFrameMeta, Vec<UiVertex>) {
    let mut cache = UiRetainedCache::new();
    let mut bus = UiLayerBus::new();
    let layer = UiLayer::Screen;
    layer.bump(&mut bus);
    cache.begin_frame(&bus);
    cache.update_layer(layer, list, width, height, icons, sprites);
    let (vertices, indices) = cache.composite();
    let verts_copy = vertices.to_vec();
    renderer.upload_gui_sprite_atlas(sprites);
    renderer.upload_item_icon_atlas(icons);
    renderer.update_ui_mesh_parts(width, height, vertices, indices);
    cache.mark_uploaded();
    let camera = Camera {
        position: [8.0, 24.0, 8.0],
        yaw_deg: 0.0,
        pitch_deg: 20.0, // bright daytime sky backdrop
        ..Camera::default()
    };
    let (rgba, meta) = capture_rgba(renderer, width, height, &camera);
    (rgba, meta, verts_copy)
}

/// Synthetic deterministic GUI sprite atlas covering buttons, inventory panel,
/// recipe book chrome, parchment book frame, and unknown_pack icon so clean-room
/// CI exercises the exact skinned sprite code paths without Mojang JAR assets.
fn synthetic_gui_atlas() -> GuiSpriteAtlas {
    const W: u32 = 256;
    const H: u32 = 256;
    let mut rgba = vec![0u8; (W * H * 4) as usize];
    let mut paint_cell = |x0: u32, y0: u32, cw: u32, ch: u32, fill: [u8; 4], border: [u8; 4]| {
        for y in y0..(y0 + ch).min(H) {
            for x in x0..(x0 + cw).min(W) {
                let edge = x == x0 || y == y0 || x + 1 == x0 + cw || y + 1 == y0 + ch;
                let c = if edge { border } else { fill };
                let idx = ((y * W + x) * 4) as usize;
                rgba[idx..idx + 4].copy_from_slice(&c);
            }
        }
        GuiSpriteEntry {
            uv_min: [x0 as f32 / W as f32, y0 as f32 / H as f32],
            uv_max: [(x0 + cw) as f32 / W as f32, (y0 + ch) as f32 / H as f32],
            width: cw,
            height: ch,
            nine_slice_border: [0; 4],
        }
    };

    let mut btn = paint_cell(0, 0, 32, 20, [118, 118, 124, 255], [40, 40, 44, 255]);
    btn.nine_slice_border = [3, 3, 3, 3];
    let mut btn_hi = paint_cell(32, 0, 32, 20, [136, 146, 178, 255], [240, 240, 255, 255]);
    btn_hi.nine_slice_border = [3, 3, 3, 3];
    let mut btn_dis = paint_cell(64, 0, 32, 20, [74, 74, 78, 255], [32, 32, 36, 255]);
    btn_dis.nine_slice_border = [3, 3, 3, 3];
    let inv_panel = paint_cell(0, 24, 96, 96, [198, 198, 198, 255], [64, 64, 64, 255]);
    let rb_panel = paint_cell(96, 24, 64, 64, [186, 186, 186, 255], [58, 58, 58, 255]);
    let rb_tab = paint_cell(160, 24, 32, 24, [148, 148, 148, 255], [50, 50, 50, 255]);
    let rb_tab_sel = paint_cell(192, 24, 32, 24, [202, 202, 202, 255], [60, 60, 60, 255]);
    let rb_slot = paint_cell(160, 48, 24, 24, [140, 140, 140, 255], [68, 68, 68, 255]);
    let rb_filter = paint_cell(184, 48, 24, 16, [120, 160, 120, 255], [40, 60, 40, 255]);
    let book_uv = paint_cell(0, 124, 96, 96, [238, 224, 190, 255], [120, 92, 54, 255]);
    let unknown_pack = paint_cell(96, 124, 32, 32, [132, 114, 98, 255], [52, 44, 38, 255]);
    let armor_uv = paint_cell(128, 124, 16, 16, [110, 114, 122, 255], [64, 68, 76, 255]);

    let entries = vec![
        (SpriteId::Button, btn),
        (SpriteId::ButtonHighlighted, btn_hi),
        (SpriteId::ButtonDisabled, btn_dis),
    ];
    let panels = vec![(PLAYER_INVENTORY_MENU_ID, inv_panel)];
    let mut atlas =
        GuiSpriteAtlas::from_packed_with_container_panels(W, H, rgba, entries, panels);
    for (k, uv) in [
        ("recipe_book/panel", rb_panel),
        ("recipe_book/tab", rb_tab),
        ("recipe_book/tab_selected", rb_tab_sel),
        ("recipe_book/slot_craftable", rb_slot),
        ("recipe_book/slot_uncraftable", rb_slot),
        ("recipe_book/filter_enabled", rb_filter),
        ("recipe_book/filter_disabled", rb_filter),
        (gui_texture_ids::BOOK, book_uv),
        (UNKNOWN_PACK_SPRITE_KEY, unknown_pack),
        ("item/empty_armor_slot_helmet", armor_uv),
        ("item/empty_armor_slot_chestplate", armor_uv),
        ("item/empty_armor_slot_leggings", armor_uv),
        ("item/empty_armor_slot_boots", armor_uv),
        ("item/empty_armor_slot_shield", armor_uv),
    ] {
        atlas.insert_named_sprite(k, uv);
    }
    atlas
}

fn synthetic_item_icon_atlas() -> ItemIconAtlas {
    let mut builder = ItemIconAtlasBuilder::new();
    for (name, color) in [
        ("minecraft:oak_planks", [188u8, 152, 98, 255]),
        ("minecraft:crafting_table", [156, 108, 62, 255]),
        ("minecraft:iron_sword", [210, 218, 226, 255]),
        ("minecraft:stone", [132, 132, 136, 255]),
        ("minecraft:stick", [140, 102, 58, 255]),
    ] {
        let mut cell = vec![0u8; 16 * 16 * 4];
        for y in 2..14 {
            for x in 2..14 {
                let idx = (y * 16 + x) * 4;
                cell[idx..idx + 4].copy_from_slice(&color);
            }
        }
        assert!(builder.add(name, 16, 16, &cell));
    }
    builder.finish()
}

// ---------------------------------------------------------------------------
// Scene 1: Solid terrain must leak zero background-sky X-ray pixels.
// ---------------------------------------------------------------------------

#[test]
fn offscreen_terrain_no_xray() {
    let live = session_with_3x3_stone_plateau([8.0, 22.0, 8.0]);
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    let uploaded = renderer.update_live_terrain(&live.world);
    assert!(uploaded >= 1, "update_live_terrain must queue section uploads");

    // Looking steeply down onto the center of the 3×3 stone plateau (48×48 blocks):
    // the entire center cone is covered by solid stone with zero sky visibility.
    let camera = Camera {
        position: [8.0, 24.0, 8.0],
        yaw_deg: 0.0,
        pitch_deg: -75.0,
        ..Camera::default()
    };
    let mut drains = 0usize;
    while renderer.live_section_count() < 9 && drains < 16 {
        let _ = capture_rgba(&mut renderer, 160, 90, &camera);
        drains += 1;
    }
    assert_eq!(
        renderer.live_section_count(),
        9,
        "all 9 stone sections must stay GPU-resident"
    );

    let (terrain_px, meta) = capture_rgba(&mut renderer, FRAME_W, FRAME_H, &camera);

    let baseline_ctx = gpu_device_for_test(RenderBackendPreference::Auto)
        .expect("baseline adapter must exist when primary did");
    let mut baseline = GpuRenderer::new(baseline_ctx, OFFSCREEN_FORMAT);
    let (sky_px, _) = capture_rgba(&mut baseline, FRAME_W, FRAME_H, &camera);

    let total_px = (FRAME_W * FRAME_H) as usize;
    let terrain_diff_px = count_differing(&terrain_px, &sky_px, 10);
    assert!(
        terrain_diff_px * 100 >= total_px * 35,
        "solid plateau must cover >=35% of frame, got {terrain_diff_px}/{total_px}"
    );

    // Center 40% × 40% box looks straight into the solid stone plateau:
    // any pixel matching the empty sky baseline indicates an X-ray hole.
    let x0 = (FRAME_W * 30 / 100) as usize;
    let x1 = (FRAME_W * 70 / 100) as usize;
    let y0 = (FRAME_H * 30 / 100) as usize;
    let y1 = (FRAME_H * 70 / 100) as usize;
    let mut xray_sky_leak_px = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let idx = y * FRAME_W as usize + x;
            let tp = pixel_at(&terrain_px, idx);
            let sp = pixel_at(&sky_px, idx);
            if tp[0].abs_diff(sp[0]) <= 3
                && tp[1].abs_diff(sp[1]) <= 3
                && tp[2].abs_diff(sp[2]) <= 3
            {
                xray_sky_leak_px += 1;
            }
        }
    }
    assert_eq!(
        xray_sky_leak_px, 0,
        "solid plateau center cone must have 0 X-ray sky-leak pixels, found {xray_sky_leak_px}"
    );

    write_scene_artifacts(
        "offscreen_terrain_no_xray",
        FRAME_W,
        FRAME_H,
        &terrain_px,
        &[
            ("sections_resident", renderer.live_section_count() as f64),
            ("terrain_diff_px", terrain_diff_px as f64),
            ("xray_sky_leak_px", xray_sky_leak_px as f64),
        ],
        meta.adapter.as_str(),
    );
}

// ---------------------------------------------------------------------------
// Scene 2: Stationary alive camera must have 0 FOV jitter and 0 changed pixels.
// ---------------------------------------------------------------------------

#[test]
fn offscreen_stationary_camera_zero_jitter() {
    let mut controller = CameraController::new(70.0, 1.0, 4.0);
    let mut fovs = Vec::with_capacity(30);
    for frame in 0..30u32 {
        let phase = ((frame % 3) as f32) / 3.0 + 0.05;
        let ticks = u32::from(frame % 3 == 0);
        let fov = controller.tick_on_session_clock(1.0 / 60.0, phase, ticks, false);
        fovs.push(fov);
    }
    let min_fov = fovs.iter().copied().fold(f32::INFINITY, f32::min);
    let max_fov = fovs.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let max_fov_delta = f64::from(max_fov - min_fov);
    assert!(
        max_fov_delta < 1e-5,
        "alive stationary camera FOV must stay flat across 20Hz ticks (min={min_fov}, max={max_fov})"
    );

    let live = session_with_3x3_stone_plateau([8.0, 22.0, 8.0]);
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    renderer.update_live_terrain(&live.world);
    let mut camera = Camera {
        position: [8.0, 26.0, 24.0],
        yaw_deg: 0.0,
        pitch_deg: -40.0,
        fov_deg: fovs[0],
        ..Camera::default()
    };
    for _ in 0..16 {
        if renderer.live_section_count() >= 9 {
            break;
        }
        let _ = capture_rgba(&mut renderer, 160, 90, &camera);
    }

    // Frame A at early tick phase (0.05) vs Frame B at late tick phase (0.85).
    camera.fov_deg = controller.tick_on_session_clock(1.0 / 60.0, 0.05, 1, false);
    let (frame_a, _) = capture_rgba(&mut renderer, FRAME_W, FRAME_H, &camera);
    camera.fov_deg = controller.tick_on_session_clock(1.0 / 60.0, 0.85, 0, false);
    let (frame_b, meta) = capture_rgba(&mut renderer, FRAME_W, FRAME_H, &camera);

    let changed_px = count_differing(&frame_a, &frame_b, 0);
    let max_diff = max_channel_diff(&frame_a, &frame_b);
    assert_eq!(
        changed_px, 0,
        "stationary alive GPU frames across 20Hz tick phases must be bit-identical \
         (changed_px={changed_px}, max_channel_diff={max_diff})"
    );

    write_scene_artifacts(
        "offscreen_stationary_camera_zero_jitter",
        FRAME_W,
        FRAME_H,
        &frame_a,
        &[
            ("max_fov_delta_deg", max_fov_delta),
            ("changed_px", changed_px as f64),
            ("max_channel_diff", f64::from(max_diff)),
        ],
        meta.adapter.as_str(),
    );
}

// ---------------------------------------------------------------------------
// Scene 3: Inventory + Recipe Book — single title, tab item icons, no "!" stamp.
// ---------------------------------------------------------------------------

#[test]
fn offscreen_ui_inventory_recipe_book() {
    let sprites = synthetic_gui_atlas();
    let icons = synthetic_item_icon_atlas();

    let mut screen = ContainerScreenState::new(&PLAYER_INVENTORY_SCHEMA, 0, 0, "クラフト");
    screen.set_ui_language(UiLang::Ja);
    screen.set_slot(
        36,
        UiItemStack::new(1, 32)
            .with_namespaced_id("minecraft:oak_planks")
            .with_name("オークの板材"),
    );
    screen.set_slot(
        37,
        UiItemStack::new(2, 1)
            .with_namespaced_id("minecraft:iron_sword")
            .with_name("鉄の剣"),
    );
    let mut book = RecipeBookUiState::new(RecipeBookKind::Crafting, UiLang::Ja);
    book.open = true;
    book.tabs = vec![
        RecipeBookTab::all(UiLang::Ja),
        RecipeBookTab {
            id: "building".to_owned(),
            label: "建築".to_owned(),
        },
        RecipeBookTab {
            id: "equipment".to_owned(),
            label: "装備".to_owned(),
        },
    ];
    book.entries = vec![
        RecipeBookEntry {
            id: "minecraft:crafting_table".to_owned(),
            output: "minecraft:crafting_table".to_owned(),
            output_name: "作業台".to_owned(),
            output_count: 1,
            tab: "building".to_owned(),
            craftable: true,
            grid: Vec::new(),
        },
        RecipeBookEntry {
            id: "minecraft:iron_sword".to_owned(),
            output: "minecraft:iron_sword".to_owned(),
            output_name: "鉄の剣".to_owned(),
            output_count: 1,
            tab: "equipment".to_owned(),
            craftable: false,
            grid: Vec::new(),
        },
    ];
    book.highlighted.insert("minecraft:crafting_table".to_owned());
    screen.set_recipe_book(book);

    let space = GuiSpace::from_physical(UI_FRAME_W as f32, UI_FRAME_H as f32, 2).expect("valid space");
    let mut list = UiDrawList::new();
    screen.render_device(space, None, &sprites, &mut list);

    let mut duplicate_inv_label = 0usize;
    let mut bang_markers = 0usize;
    let mut icon_cmds = 0usize;
    for cmd in &list.commands {
        match cmd {
            UiCommand::Text { text, .. } => {
                if text == "Inventory" || text == "インベントリ" {
                    duplicate_inv_label += 1;
                }
                if text == "!" {
                    bang_markers += 1;
                }
            }
            UiCommand::ItemIcon { item_id, .. } if !item_id.starts_with("@gui_uv:") => {
                icon_cmds += 1;
            }
            _ => {}
        }
    }
    assert_eq!(
        duplicate_inv_label, 0,
        "InventoryScreen must not stamp a second Inventory label over the paper doll"
    );
    assert_eq!(
        bang_markers, 0,
        "highlighted recipes must not stamp '!' over item sprites"
    );
    // 2 inventory stacks + 2 recipe grid entries + 3 category tab icons = 7 item icons.
    assert!(
        icon_cmds >= 7,
        "Inventory + Recipe Book tabs must emit >=7 ItemIcon commands (2 slots + 2 grid + 3 tabs), got {icon_cmds}"
    );

    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    let (rgba, meta, verts) =
        upload_and_capture_ui(&mut renderer, UI_FRAME_W, UI_FRAME_H, &list, &icons, &sprites);
    let icon_quads = verts
        .as_chunks::<4>().0.iter()
        .filter(|q| q.iter().all(|v| v.uv[0] < -1.0 && v.uv[0] >= -3.0))
        .count();
    assert!(icon_quads >= 7, "expected >=7 GPU item-icon quads, got {icon_quads}");

    write_scene_artifacts(
        "offscreen_ui_inventory_recipe_book",
        UI_FRAME_W,
        UI_FRAME_H,
        &rgba,
        &[
            ("duplicate_inv_label", duplicate_inv_label as f64),
            ("bang_markers", bang_markers as f64),
            ("icon_quads", icon_quads as f64),
        ],
        meta.adapter.as_str(),
    );
}

// ---------------------------------------------------------------------------
// Scene 4: In-world Resource Packs screen legibility over bright daytime sky.
// ---------------------------------------------------------------------------

#[test]
fn offscreen_ui_resource_packs_inworld_legibility() {
    let sprites = synthetic_gui_atlas();
    let icons = synthetic_item_icon_atlas();

    let state = ResourcePacksState {
        in_world: true,
        available: vec![
            ResourcePackEntry::new(
                "high_contrast",
                "High Contrast",
                "Enhances the contrast of UI elements",
            ),
            ResourcePackEntry::new(
                "programmer_art",
                "Programmer Art",
                "The classic look of Minecraft",
            ),
        ],
        selected: vec![ResourcePackEntry::vanilla_builtin()],
        ..ResourcePacksState::default()
    };

    let mut list = UiDrawList::new();
    state.render_with_atlas(
        UI_FRAME_W as f32,
        UI_FRAME_H as f32,
        UiLang::Ja,
        Some(&sprites),
        &mut list,
    );

    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    let (rgba, meta, _verts) =
        upload_and_capture_ui(&mut renderer, UI_FRAME_W, UI_FRAME_H, &list, &icons, &sprites);

    // Measure header + list zone (top 75% of viewport): in-world scrim must
    // darken bright daytime sky (mean luma < 140) while shadowed header/title/desc
    // text supplies bright legible pixels (p99/max luma >= 190).
    let inspect_h = (UI_FRAME_H * 75 / 100) as usize;
    let mut sum_luma = 0u64;
    let mut bright_text_px = 0usize;
    let mut max_luma = 0u32;
    let count = inspect_h * UI_FRAME_W as usize;
    for idx in 0..count {
        let y = luma(pixel_at(&rgba, idx));
        sum_luma += u64::from(y);
        if y > 180 {
            bright_text_px += 1;
        }
        if y > max_luma {
            max_luma = y;
        }
    }
    let mean_luma = sum_luma as f64 / count as f64;
    let contrast_gap = f64::from(max_luma) - mean_luma;
    assert!(
        mean_luma < 140.0,
        "in-world resource pack scrim must darken daytime sky (mean_luma={mean_luma:.1})"
    );
    assert!(
        bright_text_px >= 150 && contrast_gap >= 80.0,
        "resource pack text must have crisp contrast over scrim \
         (bright_text_px={bright_text_px}, contrast_gap={contrast_gap:.1})"
    );

    write_scene_artifacts(
        "offscreen_ui_resource_packs_inworld_legibility",
        UI_FRAME_W,
        UI_FRAME_H,
        &rgba,
        &[
            ("mean_luma", mean_luma),
            ("bright_text_px", bright_text_px as f64),
            ("contrast_gap", contrast_gap),
        ],
        meta.adapter.as_str(),
    );
}

// ---------------------------------------------------------------------------
// Scene 5: Polished gameplay overlays (Bed, Book parchment, Shader, CommandBlock).
// ---------------------------------------------------------------------------

#[test]
fn offscreen_ui_gameplay_screens_polished() {
    let sprites = synthetic_gui_atlas();
    let icons = synthetic_item_icon_atlas();
    let space = GuiSpace::from_physical(UI_FRAME_W as f32, UI_FRAME_H as f32, 2).expect("valid space");

    // 1. BedSleepOverlay (localized JA + Vanilla button sprite)
    let bed = BedSleepOverlay { visible: true };
    let mut bed_list = UiDrawList::new();
    bed.render_device_with_atlas(space, UiLang::Ja, Some(&sprites), &mut bed_list);
    assert!(
        bed_list.commands.iter().any(|c| matches!(c, UiCommand::Sprite { .. })),
        "BedSleepOverlay must emit Vanilla button sprite when atlas is packed"
    );
    assert!(
        bed_list
            .commands
            .iter()
            .any(|c| matches!(c, UiCommand::Text { text, .. } if text == "ベッドから出る")),
        "BedSleepOverlay must emit localized Japanese leave-bed label"
    );

    // 2. BookEditorState (parchment `"book"` sprite + Vanilla buttons)
    let mut book = BookEditorState::new(0);
    book.set_language(UiLang::Ja);
    book.pages = vec!["テストページ".to_owned()];
    let mut book_list = UiDrawList::new();
    book.render_device_with_atlas(space, Some(&sprites), &mut book_list);
    assert!(
        book_list
            .commands
            .iter()
            .any(|c| matches!(c, UiCommand::ItemIcon { item_id, .. } if item_id.starts_with("@gui_uv:"))),
        "BookEditorState must blit the Vanilla parchment book sprite when packed"
    );

    // 3. ShaderPackScreenState (localized JA + Vanilla buttons)
    let mut shader = ShaderPackScreenState::new(vec![ShaderPackScreenDefinition {
        id: "demo_pack".to_owned(),
        title: "Demo Pack".to_owned(),
        options: vec![ShaderOptionRow {
            key: "SHADOWS".to_owned(),
            kind: ShaderOptionKind::Toggle { default: true },
        }],
        ..ShaderPackScreenDefinition::default()
    }]);
    shader.focused_row = 0;
    let (shader_list, _) =
        shader.render_with_atlas(FRAME_W, FRAME_H, UiLang::Ja, Some(&sprites));
    assert!(
        shader_list
            .commands
            .iter()
            .any(|c| matches!(c, UiCommand::Sprite { .. })),
        "ShaderPackScreenState must emit Vanilla button sprites when atlas is packed"
    );
    assert!(
        shader_list
            .commands
            .iter()
            .any(|c| matches!(c, UiCommand::Text { text, .. } if text.contains("シェーダーパック"))),
        "ShaderPackScreenState must localize fallback title to Japanese"
    );

    // 4. CommandBlock screen (routes through Vanilla `advMode.*` translations)
    let mut ui = UiState::new();
    ui.settings.language = megu_ui::state::LanguageSetting::Japanese;
    ui.translations
        .insert("advMode.mode.conditional".to_owned(), "条件付き".to_owned());
    let mut cb = CommandBlockState::default();
    cb.command = "/say hello".to_owned();
    cb.conditional = true;
    ui.open_command_block(cb);
    assert_eq!(ui.screen, Screen::CommandBlock);
    let mut cmd_list = UiDrawList::new();
    ui.render_into_with_gui_atlas(UI_FRAME_W, UI_FRAME_H, &mut cmd_list, Some(&sprites));
    assert!(
        cmd_list
            .commands
            .iter()
            .any(|c| matches!(c, UiCommand::Text { text, .. } if text == "条件付き")),
        "CommandBlock must resolve Vanilla translation 'advMode.mode.conditional'"
    );

    // Capture the skinned BookEditorState frame on the GPU as the visual artifact.
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    let (rgba, meta, verts) =
        upload_and_capture_ui(&mut renderer, UI_FRAME_W, UI_FRAME_H, &book_list, &icons, &sprites);
    let sprite_quads = verts
        .as_chunks::<4>().0.iter()
        .filter(|q| q.iter().all(|v| v.uv[0] < -3.0))
        .count();
    assert!(
        sprite_quads >= 5,
        "skinned BookEditorState must emit >=5 GPU sprite quads (parchment + buttons), got {sprite_quads}"
    );

    write_scene_artifacts(
        "offscreen_ui_gameplay_screens_polished",
        UI_FRAME_W,
        UI_FRAME_H,
        &rgba,
        &[
            ("book_sprite_quads", sprite_quads as f64),
            ("screens_verified", 4.0),
        ],
        meta.adapter.as_str(),
    );
}

// ---------------------------------------------------------------------------
// Scene 6: F3+G chunk borders inside a chunk (endpoints behind camera) must
// clip cleanly against the near plane and render as crisp 1px Vanilla hairlines
// without behind-camera ribbon explosions.
// ---------------------------------------------------------------------------

#[test]
fn offscreen_f3g_chunk_borders_crisp_hairlines() {
    let live = session_with_3x3_stone_plateau([8.0, 22.0, 8.0]);
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    renderer.update_live_terrain(&live.world);
    // Camera stands INSIDE chunk (0, 0) looking steeply down: every vertical
    // pillar from y=-64..=320 crosses behind the camera's near plane.
    let camera = Camera {
        position: [8.0, 24.0, 8.0],
        yaw_deg: 25.0,
        pitch_deg: -45.0,
        ..Camera::default()
    };
    for _ in 0..16 {
        if renderer.live_section_count() >= 9 {
            break;
        }
        let _ = capture_rgba(&mut renderer, 160, 90, &camera);
    }

    renderer.set_debug_hairlines(&[]);
    let (base_px, _) = capture_rgba(&mut renderer, FRAME_W, FRAME_H, &camera);

    let border_lines = build_chunk_border_lines(0, 0, -64, 319);
    assert!(
        border_lines.len() >= 100,
        "chunk border grid must emit full Vanilla perimeter"
    );
    renderer.set_debug_hairlines(&border_lines);
    let (border_px, meta) = capture_rgba(&mut renderer, FRAME_W, FRAME_H, &camera);

    let total_px = (FRAME_W * FRAME_H) as usize;
    let line_diff_px = count_differing(&base_px, &border_px, 10);
    let line_coverage_pct = (100.0 * line_diff_px as f64) / total_px as f64;
    assert!(
        line_diff_px >= 1_200,
        "F3+G chunk borders must render visibly inside chunk (line_diff_px={line_diff_px})"
    );
    assert!(
        line_coverage_pct <= 14.0,
        "F3+G hairlines must stay crisp without behind-camera ribbon explosions \
         (line_coverage_pct={line_coverage_pct:.2}%, line_diff_px={line_diff_px})"
    );

    write_scene_artifacts(
        "offscreen_f3g_chunk_borders_crisp_hairlines",
        FRAME_W,
        FRAME_H,
        &border_px,
        &[
            ("line_diff_px", line_diff_px as f64),
            ("line_coverage_pct", line_coverage_pct),
        ],
        meta.adapter.as_str(),
    );
}

// ---------------------------------------------------------------------------
// Scene 7: Distant-horizon Voxy/DH-grade multi-layer LOD: rolling grass hills
// with earthy dirt/stone cliff sides, floating tree canopies over shaded forest
// floor, and seamless depth-graded lake water across chunk boundaries.
// ---------------------------------------------------------------------------

#[test]
fn offscreen_lod_horizon_voxy_quality() {
    use megu_client_mesh::lod::{
        build_lod_column_mesh_rich, LodCell, LodFaceColors, LodNeighborHeights, LodRichCell,
        LOD_FINE,
    };

    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);

    // Build a 4x4 chunk horizon landscape (chunks 2..=5 x 2..=5):
    //   state 1 = grass (green top + earthy dirt side)
    //   state 2 = stone/dirt cliff subsurface
    //   state 3 = oak leaves canopy
    //   state 4 = water (depth 1..=14 over sand state 5)
    //   state 5 = sand shoreline/seabed
    const GRASS: u32 = 1;
    const CLIFF: u32 = 2;
    const LEAVES: u32 = 3;
    const WATER: u32 = 4;
    const SAND: u32 = 5;

    let mut grids: std::collections::HashMap<(i32, i32), Vec<LodRichCell>> =
        std::collections::HashMap::new();
    for cz in 2..=5 {
        for cx in 2..=5 {
            let mut cells = vec![LodRichCell::EMPTY; LOD_FINE * LOD_FINE];
            for gz in 0..LOD_FINE {
                for gx in 0..LOD_FINE {
                    let wx = cx * 16 + gx as i32;
                    let wz = cz * 16 + gz as i32;
                    let mut cell = LodRichCell::EMPTY;
                    // Lake basin in western half (wx < 62), forested rolling hill in eastern half.
                    let dx = (wx - 50) as f32;
                    let dz = (wz - 62) as f32;
                    let basin = (dx * dx + dz * dz).sqrt();
                    if basin < 18.0 {
                        let depth = ((18.0 - basin) * 0.85).clamp(1.0, 14.0) as u8;
                        cell.surface = LodCell::new(WATER, 0, 62, 0xf0);
                        cell.water_depth = depth;
                        cell.sub_state_id = SAND;
                    } else {
                        let hill = ((wx as f32 * 0.09).sin() * 7.0
                            + (wz as f32 * 0.08).cos() * 6.0
                            + ((wx - 64).max(0) as f32) * 0.35)
                            .round() as i16;
                        let top_y = (63 + hill).clamp(63, 96);
                        let shore = basin < 21.0 && top_y <= 64;
                        cell.surface = LodCell::new(if shore { SAND } else { GRASS }, 0, top_y, 0xf0);
                        cell.sub_state_id = CLIFF;
                        // Scattered multi-block tree crowns hovering 3..5 blocks above forest floor.
                        let tx = wx.rem_euclid(7) - 3;
                        let tz = wz.rem_euclid(7) - 3;
                        if !shore && wx >= 56 && tx * tx + tz * tz <= 4 {
                            cell.canopy_state_id = LEAVES;
                            cell.canopy_bottom_y = top_y + 3;
                            cell.canopy_top_y = top_y + 5 - ((tx.abs() + tz.abs()) as i16 / 2);
                            cell.canopy_light = 0xf0;
                        }
                    }
                    cells[gz * LOD_FINE + gx] = cell;
                }
            }
            grids.insert((cx, cz), cells);
        }
    }

    let colors_of = |sid: u32, _tint: u32| -> LodFaceColors {
        match sid {
            GRASS => LodFaceColors {
                top: [0.46, 0.68, 0.30, 1.0],
                side: [0.51, 0.38, 0.25, 1.0],
            },
            CLIFF => LodFaceColors::uniform([0.48, 0.47, 0.46, 1.0]),
            LEAVES => LodFaceColors {
                top: [0.30, 0.52, 0.20, 1.0],
                side: [0.25, 0.44, 0.16, 1.0],
            },
            WATER => LodFaceColors::uniform([0.23, 0.46, 0.80, 1.0]),
            SAND => LodFaceColors::uniform([0.84, 0.80, 0.61, 1.0]),
            _ => LodFaceColors::TRANSPARENT,
        }
    };

    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for cz in 2..=5 {
        for cx in 2..=5 {
            let cells = &grids[&(cx, cz)];
            let edge_strip = |ncx: i32, ncz: i32, take_x: Option<usize>, take_z: Option<usize>| {
                grids.get(&(ncx, ncz)).map(|g| {
                    let mut s = [-1i16; LOD_FINE];
                    for (i, slot) in s.iter_mut().enumerate() {
                        let (gx, gz) = match (take_x, take_z) {
                            (Some(x), None) => (x, i),
                            (None, Some(z)) => (i, z),
                            _ => unreachable!(),
                        };
                        *slot = g[gz * LOD_FINE + gx].surface.top_y;
                    }
                    s
                })
            };
            let nx = edge_strip(cx - 1, cz, Some(LOD_FINE - 1), None);
            let px = edge_strip(cx + 1, cz, Some(0), None);
            let nz = edge_strip(cx, cz - 1, None, Some(LOD_FINE - 1));
            let pz = edge_strip(cx, cz + 1, None, Some(0));
            build_lod_column_mesh_rich(
                [cx, cz],
                0,
                LOD_FINE,
                cells,
                LodNeighborHeights {
                    neg_x: nx.as_ref().map(|a| a.as_slice()),
                    pos_x: px.as_ref().map(|a| a.as_slice()),
                    neg_z: nz.as_ref().map(|a| a.as_slice()),
                    pos_z: pz.as_ref().map(|a| a.as_slice()),
                },
                colors_of,
                &mut vertices,
                &mut indices,
            );
        }
    }

    renderer.stage_lod_mesh(&vertices, &indices);
    let camera = Camera {
        position: [26.0, 96.0, 26.0],
        yaw_deg: 135.0,
        pitch_deg: -28.0,
        far: 512.0,
        ..Camera::default()
    };
    let (lod_px, meta) = capture_rgba(&mut renderer, FRAME_W, FRAME_H, &camera);

    // Count distinct visual material regions (water blue, foliage/grass green,
    // earthy cliff brown/stone) to verify rich multi-material horizon output.
    let mut water_px = 0usize;
    let mut green_px = 0usize;
    let mut earth_px = 0usize;
    let mut unique_luma = std::collections::BTreeSet::new();
    for px in lod_px.as_chunks::<4>().0 {
        let (r, g, b) = (px[0], px[1], px[2]);
        if b > r.saturating_add(25) && b > g.saturating_add(5) && g < 185 {
            water_px += 1;
        } else if g > r.saturating_add(12) && g > b.saturating_add(15) {
            green_px += 1;
        } else if r > b.saturating_add(15) && r > 50 && g > 40 && r < 220 {
            earth_px += 1;
        }
        let luma = ((u32::from(r) * 54 + u32::from(g) * 183 + u32::from(b) * 19) >> 8) as u8;
        unique_luma.insert(luma);
    }

    assert!(
        water_px >= 1_500 && green_px >= 8_000 && earth_px >= 800,
        "LOD horizon must render depth-shaded water ({water_px}), forest/grass ({green_px}), and earthy cliff sides ({earth_px})"
    );
    assert!(
        unique_luma.len() >= 45,
        "LOD horizon must have rich AO + micro-grain + depth luminance variation (unique_luma={})",
        unique_luma.len()
    );

    write_scene_artifacts(
        "offscreen_lod_horizon_voxy_quality",
        FRAME_W,
        FRAME_H,
        &lod_px,
        &[
            ("water_px", water_px as f64),
            ("green_px", green_px as f64),
            ("earth_px", earth_px as f64),
            ("unique_luma", unique_luma.len() as f64),
        ],
        meta.adapter.as_str(),
    );
}

// ---------------------------------------------------------------------------
// Scene 8: Unified world-space textured items (3D dropped multi-face block
// cube + flat alpha-cutout item card) alongside a first-person multi-face
// held block sampling the real `block-atlas` per face.
// ---------------------------------------------------------------------------

#[test]
fn offscreen_world_items_and_multiface_hand() {
    use megu_client_gpu::renderer::{FirstPersonViewmodel, MapStageVertex};
    use megu_client_mesh::atlas::{PackedAtlas, SpritePlacement};
    use std::collections::BTreeMap;

    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);

    // 32x32 2x2 synthetic block atlas:
    //   (0,0) = bright grass green top
    //   (16,0) = earthy brown side
    //   (0,16) = warm gold front (crafting table / furnace style)
    //   (16,16) = stone gray bottom
    let mut rgba = vec![0u8; 32 * 32 * 4];
    let fill_tile = |buf: &mut [u8], tx: usize, ty: usize, col: [u8; 4]| {
        for y in 0..16 {
            for x in 0..16 {
                let idx = ((ty + y) * 32 + (tx + x)) * 4;
                buf[idx..idx + 4].copy_from_slice(&col);
            }
        }
    };
    fill_tile(&mut rgba, 0, 0, [70, 210, 60, 255]);
    fill_tile(&mut rgba, 16, 0, [185, 115, 55, 255]);
    fill_tile(&mut rgba, 0, 16, [235, 185, 45, 255]);
    fill_tile(&mut rgba, 16, 16, [135, 140, 150, 255]);
    let mut placements = BTreeMap::new();
    placements.insert("minecraft:block/top".to_owned(), SpritePlacement { x: 0, y: 0, width: 16, height: 16 });
    placements.insert("minecraft:block/side".to_owned(), SpritePlacement { x: 16, y: 0, width: 16, height: 16 });
    placements.insert("minecraft:block/front".to_owned(), SpritePlacement { x: 0, y: 16, width: 16, height: 16 });
    placements.insert("minecraft:block/bottom".to_owned(), SpritePlacement { x: 16, y: 16, width: 16, height: 16 });
    let block_atlas = PackedAtlas {
        width: 32,
        height: 32,
        padding: 0,
        mip_levels: 0,
        rgba,
        placements,
    };
    renderer
        .upload_block_atlas(&block_atlas, &[])
        .expect("upload synthetic block atlas");

    // Synthetic item icon atlas with a crisp cyan diamond blade surrounded by
    // fully transparent pixels (verifying alpha-cutout discard in MAP_STAGE_WGSL).
    let mut icon_builder = ItemIconAtlasBuilder::new();
    let mut sword_px = vec![0u8; 16 * 16 * 4];
    for i in 2..14 {
        for off in 0..3 {
            let x = (i + off).min(15);
            let y = 15 - i;
            let idx = (y * 16 + x) * 4;
            sword_px[idx..idx + 4].copy_from_slice(&[55, 225, 245, 255]);
        }
    }
    assert!(icon_builder.add("minecraft:diamond_sword", 16, 16, &sword_px));
    let icon_atlas = icon_builder.finish();
    let sword_uv = icon_atlas.uv("minecraft:diamond_sword").expect("sword uv");
    renderer.upload_item_icon_atlas(&icon_atlas);

    let dir_uvs = renderer
        .resolve_block_face_uvs([
            Some("minecraft:block/bottom"),
            Some("minecraft:block/top"),
            Some("minecraft:block/front"),
            Some("minecraft:block/side"),
            Some("minecraft:block/side"),
            Some("minecraft:block/front"),
        ])
        .expect("resolve 6-face block atlas UVs");
    renderer.set_viewmodel_face_uvs(true, Some(GpuRenderer::held_face_uvs_from_directions(dir_uvs)));
    renderer.set_first_person_viewmodel(FirstPersonViewmodel {
        visible: true,
        held_item_name: Some("minecraft:grass_block".to_owned()),
        held_color_rgb: [1.0, 1.0, 1.0],
        is_block: true,
        ..FirstPersonViewmodel::default()
    });

    // Stage one 3D multi-face dropped block cube + one alpha-cutout world sword card
    // in front of the camera (yaw=180 looks down -Z).
    let mut block_verts: Vec<MapStageVertex> = Vec::new();
    let push_quad = |out: &mut Vec<MapStageVertex>, p: [[f32; 3]; 4], uv: [f32; 4], shade: f32| {
        let c = [shade, shade, shade, 1.0];
        let uvs = [[uv[0], uv[1]], [uv[2], uv[1]], [uv[2], uv[3]], [uv[0], uv[3]]];
        for i in [0, 1, 2, 0, 2, 3] {
            out.push(MapStageVertex { position: p[i], uv: uvs[i], color: c });
        }
    };
    let top_uv = dir_uvs[1];
    let front_uv = dir_uvs[2];
    let side_uv = dir_uvs[3];
    // Cube centered near (-0.75, -0.05, -2.5)
    let (cx, cy, cz, h) = (-0.75_f32, -0.05_f32, -2.5_f32, 0.42_f32);
    push_quad(
        &mut block_verts,
        [
            [cx - h, cy + h, cz - h],
            [cx + h, cy + h, cz - h],
            [cx + h, cy + h, cz + h],
            [cx - h, cy + h, cz + h],
        ],
        top_uv,
        1.0,
    );
    push_quad(
        &mut block_verts,
        [
            [cx - h, cy + h, cz + h],
            [cx + h, cy + h, cz + h],
            [cx + h, cy - h, cz + h],
            [cx - h, cy - h, cz + h],
        ],
        front_uv,
        0.85,
    );
    push_quad(
        &mut block_verts,
        [
            [cx + h, cy + h, cz + h],
            [cx + h, cy + h, cz - h],
            [cx + h, cy - h, cz - h],
            [cx + h, cy - h, cz + h],
        ],
        side_uv,
        0.72,
    );

    let mut item_verts: Vec<MapStageVertex> = Vec::new();
    let (ix, iy, iz, ih) = (0.35_f32, 0.05_f32, -2.2_f32, 0.58_f32);
    push_quad(
        &mut item_verts,
        [
            [ix - ih, iy + ih, iz],
            [ix + ih, iy + ih, iz],
            [ix + ih, iy - ih, iz],
            [ix - ih, iy - ih, iz],
        ],
        sword_uv,
        1.0,
    );
    renderer.stage_world_item_batches(&item_verts, &block_verts);

    let camera = Camera {
        position: [0.0, 0.85, 0.35],
        yaw_deg: 0.0,
        pitch_deg: -20.0,
        far: 128.0,
        ..Camera::default()
    };
    let (px, meta) = capture_rgba(&mut renderer, FRAME_W, FRAME_H, &camera);

    let mut green_px = 0usize;
    let mut gold_brown_px = 0usize;
    let mut cyan_sword_px = 0usize;
    for p in px.as_chunks::<4>().0 {
        let (r, g, b) = (p[0], p[1], p[2]);
        if g > r.saturating_add(40) && g > b.saturating_add(40) {
            green_px += 1;
        } else if r > 120 && g > 70 && b < 85 && r > b.saturating_add(45) {
            gold_brown_px += 1;
        } else if g > 160 && b > 175 && r < 110 {
            cyan_sword_px += 1;
        }
    }
    assert!(
        green_px >= 500 && gold_brown_px >= 1_500 && cyan_sword_px >= 600,
        "Scene 8 must show distinct multi-face green top ({green_px}), gold/brown sides ({gold_brown_px}), and cyan cutout sword ({cyan_sword_px})"
    );

    write_scene_artifacts(
        "offscreen_world_items_and_multiface_hand",
        FRAME_W,
        FRAME_H,
        &px,
        &[
            ("green_px", green_px as f64),
            ("gold_brown_px", gold_brown_px as f64),
            ("cyan_sword_px", cyan_sword_px as f64),
        ],
        meta.adapter.as_str(),
    );
}

// ---------------------------------------------------------------------------
// Scene 9: Oriented single + double Chest BERs and a standing oak Sign BER
// rendering real `font/ascii.png` glyphs packed into the entity atlas.
// ---------------------------------------------------------------------------

#[test]
fn offscreen_ber_chests_and_sign_text() {
    use megu_client_gpu::entity_appearance::RuntimeEntityAppearanceAtlas;
    use megu_client_gpu::renderer::BerMaterialSlot;
    use megu_client_gpu::vanilla_atlas_extras::VanillaAtlasExtras;
    use megu_client_gpu::vanilla_jar::load_vanilla_entity_atlas_from_jar_bytes;
    use megu_client_gpu::vanilla_official_extras::VanillaOfficialExtras;
    use megu_client_mesh::ber_instancing::{
        build_extended_ber_mesh, build_sign_ber_mesh_with_glyphs, BerChestKind, BerDyeColor,
        VanillaBerExtendedKind, VanillaBerExtendedState, VanillaBerFacing,
    };

    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);

    // Pack builtin `font/ascii.png` into the entity appearance atlas via the
    // real production path (`VanillaAtlasExtras::fallback` -> `RuntimeEntityAppearanceAtlas`).
    let base = load_vanilla_entity_atlas_from_jar_bytes(&[], &[]);
    let extras = VanillaOfficialExtras::default();
    let atlas_extras = VanillaAtlasExtras::fallback();
    let appearance =
        RuntimeEntityAppearanceAtlas::new_with_atlas_extras(&base, &extras, Some(&atlas_extras));
    let font_uv = appearance
        .texture_uv("font/ascii.png")
        .expect("font/ascii.png must always be packed into RuntimeEntityAppearanceAtlas");
    renderer.upload_entity_texture_atlas(appearance.atlas());

    // Build an oriented open double chest, an oriented closed single chest, and
    // a standing sign with bold high-contrast text rendered via `font/ascii.png`.
    let double_chest = build_extended_ber_mesh(
        VanillaBerExtendedKind::Chest,
        VanillaBerExtendedState::Chest {
            lid_open: 0.65,
            double: true,
            facing: VanillaBerFacing::South,
            chest: BerChestKind::Normal,
        },
    );
    let single_chest = build_extended_ber_mesh(
        VanillaBerExtendedKind::Chest,
        VanillaBerExtendedState::Chest {
            lid_open: 0.0,
            double: false,
            facing: VanillaBerFacing::West,
            chest: BerChestKind::Ender,
        },
    );
    let sign_mesh = build_sign_ber_mesh_with_glyphs(
        false,
        false,
        false,
        false,
        0.0,
        BerDyeColor::Black,
        &["MEGU", "1.21.1", "HELLO", "SIGN"],
        &[],
    );
    assert!(
        double_chest.quads.len() > 6 && sign_mesh.quads.len() > 10,
        "double chest and glyph sign meshes must carry full multi-part geometry"
    );

    // Map only the SignText glyph material slot (`BerDyeColor::Black.tint_index()`)
    // to `font/ascii.png`, leaving the oak board (30) and post (32) unpainted wood.
    let sign_glyph_mat = u16::try_from(BerDyeColor::Black.tint_index()).unwrap();
    let sign_slots = [BerMaterialSlot {
        material: sign_glyph_mat,
        uv_rect: Some(font_uv),
        tint: Some([0.08, 0.08, 0.08]),
    }];

    renderer.set_entity_and_ber_meshes_textured(
        vec![
            (&double_chest, [-2.2, 0.0, -3.2], [0.76, 0.56, 0.30], None, Some((15, 15)), None),
            (&single_chest, [1.4, 0.0, -3.0], [0.22, 0.34, 0.38], None, Some((15, 15)), None),
            (
                &sign_mesh,
                [-0.1, 0.0, -2.0],
                [0.84, 0.72, 0.52],
                None,
                Some((15, 15)),
                Some(sign_slots.as_slice()),
            ),
        ],
        |_, _, _| (15, 15),
    );

    let camera = Camera {
        position: [0.0, 1.05, 0.6],
        yaw_deg: 0.0,
        pitch_deg: -10.0,
        far: 128.0,
        ..Camera::default()
    };
    let (px, meta) = capture_rgba(&mut renderer, FRAME_W, FRAME_H, &camera);

    let mut wood_px = 0usize;
    let mut ender_teal_px = 0usize;
    let mut dark_glyph_px = 0usize;
    for y in (FRAME_H / 4)..(FRAME_H * 3 / 4) {
        for x in (FRAME_W / 6)..(FRAME_W * 5 / 6) {
            let idx = ((y * FRAME_W + x) * 4) as usize;
            let (r, g, b) = (px[idx], px[idx + 1], px[idx + 2]);
            if r > 110 && g > 75 && b < 110 && r > b.saturating_add(25) {
                wood_px += 1;
            } else if b > r.saturating_add(12) && g > r.saturating_add(10) && r < 95 && b < 140 {
                ender_teal_px += 1;
            } else if r < 65 && g < 65 && b < 65 {
                dark_glyph_px += 1;
            }
        }
    }
    assert!(
        wood_px >= 4_000 && ender_teal_px >= 600 && dark_glyph_px >= 80,
        "Scene 9 must render double chest + oak sign ({wood_px}), ender chest ({ender_teal_px}), and crisp dark sign text ({dark_glyph_px})"
    );

    write_scene_artifacts(
        "offscreen_ber_chests_and_sign_text",
        FRAME_W,
        FRAME_H,
        &px,
        &[
            ("wood_px", wood_px as f64),
            ("ender_teal_px", ender_teal_px as f64),
            ("dark_glyph_px", dark_glyph_px as f64),
        ],
        meta.adapter.as_str(),
    );
}

// ---------------------------------------------------------------------------
// Scene 10: Real `FirstPersonViewmodelPass` on an offscreen GPU target,
// rendering a held block with six distinct block-atlas face UVs plus the
// ShieldBlock and TridentThrow use branches.
// ---------------------------------------------------------------------------

#[test]
fn offscreen_first_person_multiface_hand_and_shield() {
    use megu_client_gpu::renderer::{FirstPersonUseKind, FirstPersonViewmodel};
    use megu_client_gpu::viewmodel_pass::{
        FirstPersonViewmodelPass, HandUseAnim, HeldFaceUvs,
    };

    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let mut pass = FirstPersonViewmodelPass::new(
        &ctx.device,
        wgpu::TextureFormat::Rgba8UnormSrgb,
        wgpu::TextureFormat::Depth32Float,
        ctx.pipeline_cache(),
    );

    // 32x32 2x2 synthetic block atlas:
    //   (0,0) green top, (16,0) brown side, (0,16) gold side, (16,16) gray bottom
    let mut atlas_rgba = vec![0u8; 32 * 32 * 4];
    for y in 0..32 {
        for x in 0..32 {
            let color = match (x < 16, y < 16) {
                (true, true) => [70u8, 210, 60, 255],
                (false, true) => [185, 115, 55, 255],
                (true, false) => [235, 185, 45, 255],
                (false, false) => [135, 140, 150, 255],
            };
            let idx = ((y * 32 + x) * 4) as usize;
            atlas_rgba[idx..idx + 4].copy_from_slice(&color);
        }
    }
    let atlas_texture = ctx.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("scene10-synthetic-block-atlas"),
        size: wgpu::Extent3d {
            width: 32,
            height: 32,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    ctx.queue.write_texture(
        atlas_texture.as_image_copy(),
        &atlas_rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(32 * 4),
            rows_per_image: Some(32),
        },
        wgpu::Extent3d {
            width: 32,
            height: 32,
            depth_or_array_layers: 1,
        },
    );
    let atlas_view = atlas_texture.create_view(&wgpu::TextureViewDescriptor::default());
    pass.set_block_atlas_view(&ctx.device, &atlas_view);

    let top_green = [0.0, 0.0, 0.5, 0.5];
    let bottom_gray = [0.5, 0.5, 1.0, 1.0];
    let brown = [0.5, 0.0, 1.0, 0.5];
    let gold = [0.0, 0.5, 0.5, 1.0];
    pass.set_pending_face_uvs(Some(HeldFaceUvs([
        top_green,
        bottom_gray,
        brown,
        brown,
        gold,
        gold,
    ])));

    let held = FirstPersonViewmodel {
        visible: true,
        held_item_name: Some("minecraft:grass_block".to_owned()),
        held_color_rgb: [1.0, 1.0, 1.0],
        is_block: true,
        equip_progress: 1.0,
        ..FirstPersonViewmodel::default()
    };
    let vm_px = render_viewmodel_offscreen(&ctx, &mut pass, &held, FRAME_W, FRAME_H);

    let mut top_green_px = 0usize;
    let mut side_px = 0usize;
    for p in vm_px.as_chunks::<4>().0 {
        if p[3] < 128 {
            continue;
        }
        let (r, g, b) = (p[0], p[1], p[2]);
        if g > r.saturating_add(35) && g > b.saturating_add(35) {
            top_green_px += 1;
        } else if r > g && g >= b && r > b.saturating_add(25) && r > 70 {
            side_px += 1;
        }
    }
    assert!(
        top_green_px >= 200 && side_px >= 200,
        "FirstPersonViewmodelPass must render green top ({top_green_px}) and gold/brown sides ({side_px}) from the 2x2 block atlas"
    );

    // `item_predicate_value` is private to viewmodel_pass, so exercise the
    // public use-kind -> hand-animation mapping and render both branches.
    assert_eq!(
        HandUseAnim::from_using_kind(FirstPersonUseKind::ShieldBlock),
        HandUseAnim::Block
    );
    assert_eq!(
        HandUseAnim::from_using_kind(FirstPersonUseKind::TridentThrow),
        HandUseAnim::Spear
    );
    let shield_vm = FirstPersonViewmodel {
        using_kind: FirstPersonUseKind::ShieldBlock,
        ..held.clone()
    };
    let shield_px = render_viewmodel_offscreen(&ctx, &mut pass, &shield_vm, FRAME_W, FRAME_H);
    let shield_block_px = shield_px.as_chunks::<4>().0.iter().filter(|p| p[3] >= 128).count();
    let trident_vm = FirstPersonViewmodel {
        using_kind: FirstPersonUseKind::TridentThrow,
        use_ticks: 5.0,
        use_duration_ticks: 10.0,
        ..held.clone()
    };
    let trident_px = render_viewmodel_offscreen(&ctx, &mut pass, &trident_vm, FRAME_W, FRAME_H);
    let trident_throw_px = trident_px.as_chunks::<4>().0.iter().filter(|p| p[3] >= 128).count();
    assert!(
        shield_block_px >= 100 && trident_throw_px >= 100,
        "ShieldBlock ({shield_block_px}) and TridentThrow ({trident_throw_px}) viewmodel frames must stay visible"
    );

    write_scene_artifacts(
        "offscreen_first_person_multiface_hand_and_shield",
        FRAME_W,
        FRAME_H,
        &vm_px,
        &[
            ("top_green_px", top_green_px as f64),
            ("side_px", side_px as f64),
            ("shield_block_px", shield_block_px as f64),
            ("trident_throw_px", trident_throw_px as f64),
        ],
        ctx.report.name.as_str(),
    );
}

// ---------------------------------------------------------------------------
// Scene 11: Real-chunk fog preservation under a stretched LOD far plane,
// underwater fog blue tint, and noon/midnight luminance separation.
// ---------------------------------------------------------------------------

#[test]
fn offscreen_underwater_and_night_fog_atmosphere() {
    use megu_client_gpu::atmosphere::CameraFluid;
    use megu_client_mesh::builtin_shadow_wgsl::compute_sun_direction;

    let live = session_with_3x3_stone_plateau([8.0, 22.0, 8.0]);
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    renderer.update_live_terrain(&live.world);
    let fog_camera = Camera {
        position: [8.0, 24.0, 28.0],
        yaw_deg: 0.0,
        pitch_deg: -25.0,
        far: 512.0,
        ..Camera::default()
    };
    for _ in 0..16 {
        if renderer.live_section_count() >= 9 {
            break;
        }
        let _ = capture_rgba(&mut renderer, 160, 90, &fog_camera);
    }
    assert_eq!(renderer.live_section_count(), 9);

    // (a) Distant-Horizon stretched camera.far must keep real-chunk fog pinned
    // to set_fog_view_distance_blocks while no LOD is staged.
    renderer.set_fog_view_distance_blocks(Some(32.0));
    assert_eq!(renderer.lod_index_count(), 0);
    let aspect = FRAME_W as f32 / FRAME_H as f32;
    let sky_pinned = renderer.set_camera(&fog_camera, aspect);
    assert!(
        sky_pinned.fog_end <= 32.0 + 1e-3 && sky_pinned.fog_end > 0.0,
        "real-chunk fog end must stay pinned to 32 blocks when camera.far=512 (got {})",
        sky_pinned.fog_end
    );
    let (fog_px, _) = capture_rgba(&mut renderer, FRAME_W, FRAME_H, &fog_camera);
    renderer.set_fog_view_distance_blocks(None);
    let sky_unpinned = renderer.set_camera(&fog_camera, aspect);
    assert!(
        sky_unpinned.fog_end > sky_pinned.fog_end + 100.0,
        "clearing fog view distance must restore the camera.far fog span ({:?} vs {:?})",
        sky_unpinned.fog_end,
        sky_pinned.fog_end
    );
    let (unpinned_px, _) = capture_rgba(&mut renderer, FRAME_W, FRAME_H, &fog_camera);
    let fog_shift_px = count_differing(&fog_px, &unpinned_px, 3);
    assert!(
        fog_shift_px >= 1_000,
        "pinned 32-block fog must visibly blend the far plateau (changed_px={fog_shift_px})"
    );

    renderer.set_fog_view_distance_blocks(Some(32.0));

    // (b) Underwater fog (CameraFluid::Water).
    renderer.set_world_env_frame(
        0,
        0.0,
        0.0,
        0,
        CameraFluid::Water,
        false,
        0,
        compute_sun_direction(6_000),
        0.0,
    );
    let (water_px, water_meta) =
        capture_rgba_at(&mut renderer, FRAME_W, FRAME_H, &fog_camera, 6_000);
    let total = (FRAME_W * FRAME_H) as f64;
    let mut red_sum = 0u64;
    let mut blue_sum = 0u64;
    for p in water_px.as_chunks::<4>().0 {
        red_sum += u64::from(p[0]);
        blue_sum += u64::from(p[2]);
    }
    let blue_minus_red = blue_sum as f64 / total - red_sum as f64 / total;
    assert!(
        blue_minus_red >= 20.0,
        "underwater fog must tint the frame blue (mean_blue - mean_red = {blue_minus_red:.2})"
    );

    // (c) Noon vs Midnight (18_000 ticks) at CameraFluid::None.
    renderer.set_world_env_frame(
        0,
        0.0,
        0.0,
        0,
        CameraFluid::None,
        false,
        0,
        compute_sun_direction(6_000),
        0.0,
    );
    let (noon_px, _) = capture_rgba_at(&mut renderer, FRAME_W, FRAME_H, &fog_camera, 6_000);
    renderer.set_world_env_frame(
        0,
        0.0,
        0.0,
        0,
        CameraFluid::None,
        false,
        0,
        compute_sun_direction(18_000),
        0.0,
    );
    let (night_px, _) = capture_rgba_at(&mut renderer, FRAME_W, FRAME_H, &fog_camera, 18_000);

    let mean_luma = |rgba: &[u8]| -> f64 {
        let sum: u64 = rgba
            .as_chunks::<4>().0.iter()
            .map(|p| u64::from(luma([p[0], p[1], p[2], p[3]])))
            .sum();
        sum as f64 / total
    };
    let noon_luma = mean_luma(&noon_px);
    let night_luma = mean_luma(&night_px);
    let noon_minus_night_luma = noon_luma - night_luma;
    assert!(
        noon_minus_night_luma >= 25.0,
        "midnight (18000 ticks) must be darker than noon (luma {noon_luma:.1} vs {night_luma:.1})"
    );

    write_scene_artifacts(
        "offscreen_underwater_and_night_fog_atmosphere",
        FRAME_W,
        FRAME_H,
        &water_px,
        &[
            ("blue_minus_red", blue_minus_red),
            ("noon_minus_night_luma", noon_minus_night_luma),
        ],
        water_meta.adapter.as_str(),
    );
}

// ---------------------------------------------------------------------------
// Scene 12: Open double chest, red bed head/foot pair, and a blue standing
// banner BER rendered together with per-material tint slots.
// ---------------------------------------------------------------------------

#[test]
fn offscreen_double_chest_bed_and_banner_bers() {
    use megu_client_gpu::renderer::BerMaterialSlot;
    use megu_client_mesh::ber_instancing::{
        build_extended_ber_mesh, BerChestKind, BerDyeColor, VanillaBerExtendedKind,
        VanillaBerExtendedState, VanillaBerFacing,
    };

    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);

    let double_chest = build_extended_ber_mesh(
        VanillaBerExtendedKind::Chest,
        VanillaBerExtendedState::Chest {
            lid_open: 0.5,
            double: true,
            facing: VanillaBerFacing::South,
            chest: BerChestKind::Normal,
        },
    );
    let bed_head = build_extended_ber_mesh(
        VanillaBerExtendedKind::Bed,
        VanillaBerExtendedState::Bed {
            is_head: true,
            facing: VanillaBerFacing::East,
            dye: BerDyeColor::Red,
        },
    );
    let bed_foot = build_extended_ber_mesh(
        VanillaBerExtendedKind::Bed,
        VanillaBerExtendedState::Bed {
            is_head: false,
            facing: VanillaBerFacing::East,
            dye: BerDyeColor::Red,
        },
    );
    let banner = build_extended_ber_mesh(
        VanillaBerExtendedKind::Banner,
        VanillaBerExtendedState::Banner {
            wall: false,
            sway_rad: 0.0,
            facing_yaw: 0.0,
            dye: BerDyeColor::Blue,
        },
    );
    assert!(
        double_chest.quads.len() > 6
            && bed_head.quads.len() > 6
            && bed_foot.quads.len() > 6
            && banner.quads.len() > 6,
        "chest, bed head/foot, and banner BER meshes must carry multi-part geometry"
    );

    let bed_red_material = u16::try_from(BerDyeColor::Red.tint_index()).unwrap();
    let banner_blue_material = u16::try_from(BerDyeColor::Blue.tint_index()).unwrap();
    let chest_slots = [
        BerMaterialSlot {
            material: 10,
            uv_rect: None,
            tint: Some([0.72, 0.52, 0.28]),
        },
        BerMaterialSlot {
            material: 1,
            uv_rect: None,
            tint: Some([0.30, 0.22, 0.12]),
        },
    ];
    let bed_slots = [
        BerMaterialSlot {
            material: 20,
            uv_rect: None,
            tint: Some([0.62, 0.45, 0.26]),
        },
        BerMaterialSlot {
            material: 21,
            uv_rect: None,
            tint: Some([0.48, 0.34, 0.20]),
        },
        BerMaterialSlot {
            material: 22,
            uv_rect: None,
            tint: Some([0.88, 0.84, 0.74]),
        },
        BerMaterialSlot {
            material: bed_red_material,
            uv_rect: None,
            tint: Some([0.80, 0.12, 0.12]),
        },
    ];
    let banner_slots = [
        BerMaterialSlot {
            material: 33,
            uv_rect: None,
            tint: Some([0.62, 0.47, 0.28]),
        },
        BerMaterialSlot {
            material: banner_blue_material,
            uv_rect: None,
            tint: Some([0.12, 0.22, 0.82]),
        },
    ];

    renderer.set_entity_and_ber_meshes_textured(
        vec![
            (
                &double_chest,
                [-2.0, 0.0, -3.2],
                [1.0, 1.0, 1.0],
                None,
                Some((15, 15)),
                Some(chest_slots.as_slice()),
            ),
            (
                &bed_foot,
                [1.2, 0.0, -3.0],
                [1.0, 1.0, 1.0],
                None,
                Some((15, 15)),
                Some(bed_slots.as_slice()),
            ),
            (
                &bed_head,
                [2.2, 0.0, -3.0],
                [1.0, 1.0, 1.0],
                None,
                Some((15, 15)),
                Some(bed_slots.as_slice()),
            ),
            (
                &banner,
                [-0.2, 0.0, -2.2],
                [1.0, 1.0, 1.0],
                None,
                Some((15, 15)),
                Some(banner_slots.as_slice()),
            ),
        ],
        |_, _, _| (15, 15),
    );

    let camera = Camera {
        position: [0.0, 1.05, 0.6],
        yaw_deg: 0.0,
        pitch_deg: -10.0,
        far: 128.0,
        ..Camera::default()
    };
    let (px, meta) = capture_rgba(&mut renderer, FRAME_W, FRAME_H, &camera);

    let mut wood_px = 0usize;
    let mut red_bed_px = 0usize;
    let mut blue_banner_px = 0usize;
    for p in px.as_chunks::<4>().0 {
        let (r, g, b) = (p[0], p[1], p[2]);
        if r > 140 && r > g.saturating_add(60) && r > b.saturating_add(60) {
            red_bed_px += 1;
        } else if b > 140 && b > r.saturating_add(50) && b > g.saturating_add(40) {
            blue_banner_px += 1;
        } else if r > 85
            && g > 55
            && b < 235
            && r > b.saturating_add(15)
            && g > b.saturating_add(5)
            && r <= g.saturating_add(50)
        {
            wood_px += 1;
        }
    }
    assert!(
        wood_px >= 2_000 && red_bed_px >= 500 && blue_banner_px >= 300,
        "Scene 12 must render chest/bed/banner wood ({wood_px}), red bed ({red_bed_px}), and blue banner ({blue_banner_px})"
    );

    write_scene_artifacts(
        "offscreen_double_chest_bed_and_banner_bers",
        FRAME_W,
        FRAME_H,
        &px,
        &[
            ("wood_px", wood_px as f64),
            ("red_bed_px", red_bed_px as f64),
            ("blue_banner_px", blue_banner_px as f64),
        ],
        meta.adapter.as_str(),
    );
}

// ---------------------------------------------------------------------------
// Scene 13: Upright living zombie vs 90-degree Z-rotated dying zombie with a
// red hurt/death tint.
// ---------------------------------------------------------------------------

#[test]
fn offscreen_entity_death_tilt_and_hurt_overlay() {
    use megu_client_mesh::entity_rig::{
        build_entity_rig_mesh_with_pose, classify_entity_rig, EntityRigPose,
    };

    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    let zombie_spec = classify_entity_rig(124).expect("zombie rig (protocol id 124) must classify");

    let living = build_entity_rig_mesh_with_pose(zombie_spec, EntityRigPose::default());
    let mut dying = build_entity_rig_mesh_with_pose(zombie_spec, EntityRigPose::default());
    dying.affine(
        [[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
        [0.0; 3],
        [0.0; 3],
    );

    let camera = Camera {
        position: [0.0, 1.1, 1.0],
        yaw_deg: 0.0,
        pitch_deg: -5.0,
        far: 128.0,
        ..Camera::default()
    };

    renderer.set_entity_and_ber_meshes_textured(Vec::new(), |_, _, _| (15, 15));
    let (background_px, _) = capture_rgba(&mut renderer, FRAME_W, FRAME_H, &camera);

    renderer.set_entity_and_ber_meshes_textured(
        vec![
            (
                &living,
                [-1.5, 0.0, -3.2],
                [1.0, 1.0, 1.0],
                None,
                Some((15, 15)),
                None,
            ),
            (
                &dying,
                [3.0, 0.4, -3.2],
                [1.0, 0.35, 0.35],
                None,
                Some((15, 15)),
                None,
            ),
        ],
        |_, _, _| (15, 15),
    );
    let (px, meta) = capture_rgba(&mut renderer, FRAME_W, FRAME_H, &camera);

    let mut left_mob_px = 0usize;
    let mut right_red_px = 0usize;
    let mid_x = FRAME_W / 2;
    for y in 0..FRAME_H {
        for x in 0..FRAME_W {
            let idx = (y * FRAME_W + x) as usize;
            let p = pixel_at(&px, idx);
            let b = pixel_at(&background_px, idx);
            let differs = p[0].abs_diff(b[0]) > 8
                || p[1].abs_diff(b[1]) > 8
                || p[2].abs_diff(b[2]) > 8;
            if !differs {
                continue;
            }
            if x < mid_x {
                left_mob_px += 1;
            } else if p[0] > p[1].saturating_add(25) && p[0] > p[2].saturating_add(25) {
                right_red_px += 1;
            }
        }
    }
    assert!(
        left_mob_px >= 1_000 && right_red_px >= 1_000,
        "Scene 13 must show the upright left zombie ({left_mob_px} px) and the 90-degree right dying zombie with red hurt tint ({right_red_px} px)"
    );

    write_scene_artifacts(
        "offscreen_entity_death_tilt_and_hurt_overlay",
        FRAME_W,
        FRAME_H,
        &px,
        &[
            ("left_mob_px", left_mob_px as f64),
            ("right_red_px", right_red_px as f64),
        ],
        meta.adapter.as_str(),
    );
}

#[test]
fn offscreen_nether_portal_overlay_idle_and_active() {
    use megu_client_gpu::renderer::GameplayScreenOverlay;
    use megu_ui::screen_effects::portal_overlay_alpha;

    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    let camera = Camera {
        position: [0.0, 80.0, 0.0],
        yaw_deg: 0.0,
        pitch_deg: 0.0,
        ..Camera::default()
    };

    // Baseline clean sky frame with zero overlays.
    renderer.set_gameplay_screen_overlay(GameplayScreenOverlay::default());
    let (baseline_px, _) = capture_rgba(&mut renderer, FRAME_W, FRAME_H, &camera);

    // Idle frame outside a Nether portal (`spinning == 0.0`) must resolve to
    // alpha 0.0 and leave the framebuffer bit-identical to baseline (guards
    // against permanent purple-tint regressions).
    let idle_alpha = portal_overlay_alpha(0.0, false);
    assert_eq!(idle_alpha, 0.0, "idle portal_overlay_alpha must be 0.0");
    renderer.set_gameplay_screen_overlay(GameplayScreenOverlay {
        portal_alpha: idle_alpha,
        ..GameplayScreenOverlay::default()
    });
    let (idle_px, _) = capture_rgba(&mut renderer, FRAME_W, FRAME_H, &camera);
    let mut idle_diff_px = 0usize;
    for i in 0..(FRAME_W * FRAME_H) as usize {
        if pixel_at(&idle_px, i) != pixel_at(&baseline_px, i) {
            idle_diff_px += 1;
        }
    }
    assert_eq!(
        idle_diff_px, 0,
        "idle frame outside portal must not tint any pixel (got {idle_diff_px})"
    );

    // Active Nether-portal frame (`spinning == 0.95`, `OVL-2`) must draw the
    // textured purple portal swirl across the viewport.
    let active_alpha = portal_overlay_alpha(0.95, false);
    assert!(active_alpha > 0.8, "active portal alpha expected >0.8, got {active_alpha}");
    renderer.set_gameplay_screen_overlay(GameplayScreenOverlay {
        portal_alpha: active_alpha,
        time_secs: 1.25,
        ..GameplayScreenOverlay::default()
    });
    let (portal_px, meta) = capture_rgba(&mut renderer, FRAME_W, FRAME_H, &camera);
    let mut portal_diff_px = 0usize;
    let mut portal_purple_px = 0usize;
    for i in 0..(FRAME_W * FRAME_H) as usize {
        let p = pixel_at(&portal_px, i);
        let b = pixel_at(&baseline_px, i);
        if p[0].abs_diff(b[0]) > 10 || p[1].abs_diff(b[1]) > 10 || p[2].abs_diff(b[2]) > 10 {
            portal_diff_px += 1;
        }
        if p[0] > p[1].saturating_add(10) && p[2] > p[1].saturating_add(20) {
            portal_purple_px += 1;
        }
    }
    assert!(
        portal_diff_px >= 50_000 && portal_purple_px >= 50_000,
        "Scene 14 must render active Nether-portal swirl across viewport (diff={portal_diff_px}, purple={portal_purple_px})"
    );

    write_scene_artifacts(
        "offscreen_nether_portal_overlay_idle_and_active",
        FRAME_W,
        FRAME_H,
        &portal_px,
        &[
            ("idle_diff_px", idle_diff_px as f64),
            ("portal_diff_px", portal_diff_px as f64),
            ("portal_purple_px", portal_purple_px as f64),
        ],
        meta.adapter.as_str(),
    );
}
