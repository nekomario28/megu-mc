// SPDX-License-Identifier: LGPL-3.0-or-later
//! Live-GPU T2 promotion suite: real Vulkan/wgpu pixel-level verification &
//! hardware frame-time telemetry (`p50`/`p95`/`p99`) across 3 domains:
//!
//! 1. `live_gpu_full_lod_boundary_zero_blackhole_and_p99` (`render-lod` + `perf` T2):
//!    Full 3x3 chunk plateau surrounded by an outer LoD ring (`-4..=4` excluding
//!    `-1..=1`). Verifies zero sky-leak black-hole pixels across the Full<->LoD
//!    seam, proves negative-mutation sensitivity when LoD is removed, and times
//!    128 real 1280x720 GPU frames (`p50`/`p95`/`p99` ms).
//! 2. `live_gpu_create_xl_analytical_instancing_and_p99` (`create` T2):
//!    2,000 hardware-instanced analytical GPU-rotating Create shafts/cogs +
//!    a moving 6-DOF contraption subworld. Verifies zero steady-frame CPU
//!    instance uploads (`sync_kinetic_network_analytical == false`), real GPU
//!    pixel rotation between `t = 0s` and `t = 0.5s`, and real 1280x720 Create
//!    XL GPU frame latency (`create.xl_client_p99_ms`).
//! 3. `live_gpu_ui_hover_fill_and_cjk_pixels` (`gui` T2):
//!    Real GPU framebuffer rendering of `ContainerScreenState` (`UiLang::Ja`)
//!    verifying Vanilla 16x16 inner translucent slot hover fill (NOT a hollow
//!    outline), zero spillover into adjacent unhovered slots, and crisp CJK
//!    glyph pixels.
//!
//! When `MEGU_LIVE_GPU_REPORT_DIR` is set, each test writes a compact JSON
//! telemetry file (`<scene>.json`) consumed by `tools/megu perf-lab --live-gpu`
//! and `tools/megu ledger`.

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use megu_client::protocol::{decode_chunk_packet, ClientPlayEvent, PlayEvent, TeleportSync};
use megu_client_gpu::atmosphere::{AtmosphereParams, BiomeAtmosphereBlender, ChunkFadeTracker};
use megu_client_gpu::live_session::{KineticPartSpec, LiveSession};
use megu_client_gpu::renderer::{
    gpu_device_for_test, CaptureFrameMeta, GpuRenderer, OFFSCREEN_FORMAT,
};
use megu_client_gpu::subworld_render::{box_mesh, quat_from_axis_angle, SubWorldTransform};
use megu_client_gpu::window::{PLAYER_INVENTORY_MENU_ID, PLAYER_INVENTORY_SCHEMA};
use megu_client_gpu::Camera;
use megu_client_mesh::lod::LodVertex;
use megu_client_mesh::RenderBackendPreference;
use megu_core::rev::{UiLayer, UiLayerBus};
use megu_ui::container_screen::{ContainerScreenState, GuiSpace, UiItemStack};
use megu_ui::draw::{GuiSpriteAtlas, GuiSpriteEntry, ItemIconAtlasBuilder, UiDrawList};
use megu_ui::retained_cache::UiRetainedCache;
use megu_ui::state::UiLang;

const BENCH_W: u32 = 1280;
const BENCH_H: u32 = 720;
const BENCH_WARMUP: usize = 16;
const BENCH_FRAMES: usize = 128;

fn report_dir() -> Option<PathBuf> {
    std::env::var_os("MEGU_LIVE_GPU_REPORT_DIR").map(PathBuf::from)
}

fn write_report_json(scene: &str, adapter: &str, backend: &str, fields: &[(&str, f64)]) {
    let Some(dir) = report_dir() else {
        return;
    };
    std::fs::create_dir_all(&dir).expect("create MEGU_LIVE_GPU_REPORT_DIR");
    let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    let mut json = format!(
        "{{\"schema\":\"megu-live-gpu-t2/1\",\"scene\":\"{}\",\"pass\":true,\"adapter\":\"{}\",\"backend\":\"{}\",\"metrics\":{{",
        esc(scene),
        esc(adapter),
        esc(backend),
    );
    for (idx, (k, v)) in fields.iter().enumerate() {
        if idx > 0 {
            json.push(',');
        }
        json.push('"');
        json.push_str(k);
        json.push_str("\":");
        json.push_str(&format!("{v:.4}"));
    }
    json.push_str("}}\n");
    std::fs::write(dir.join(format!("{scene}.json")), json).expect("write live GPU report JSON");
}

fn percentile_ms(samples_ms: &mut [f64], p: f64) -> f64 {
    samples_ms.sort_by(|a, b| a.total_cmp(b));
    let n = samples_ms.len().max(1);
    let idx = (((n - 1) as f64) * p).round() as usize;
    samples_ms[idx.min(n - 1)]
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
        sections.push(0);
        varint(&mut sections, if filled { 1 } else { 0 });
        varint(&mut sections, 0);
        sections.push(0);
        varint(&mut sections, 0);
        varint(&mut sections, 0);
    }
    let mut body = Vec::new();
    body.extend_from_slice(&cx.to_be_bytes());
    body.extend_from_slice(&cz.to_be_bytes());
    body.extend_from_slice(&[10, 0]);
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
        pitch: -30.0,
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

/// Build an outer LoD ring (`-4..=4` chunks strictly excluding `-1..=1` full radius)
/// matching the plateau's top surface `y = 16.0`, with downward skirts so the
/// Full<->LoD boundary is watertight without overlapping full chunks.
fn build_outer_lod_ring(top_y: f32) -> (Vec<LodVertex>, Vec<u32>) {
    let mut verts = Vec::new();
    let mut indices = Vec::new();
    let color = [0.46, 0.56, 0.36, 1.0];
    let skirt_color = [0.34, 0.42, 0.28, 1.0];
    let skirt_y = top_y - 16.0;

    let mut push_quad = |p0: [f32; 3], p1: [f32; 3], p2: [f32; 3], p3: [f32; 3], c: [f32; 4]| {
        let base = verts.len() as u32;
        verts.push(LodVertex { position: p0, color: c });
        verts.push(LodVertex { position: p1, color: c });
        verts.push(LodVertex { position: p2, color: c });
        verts.push(LodVertex { position: p3, color: c });
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    };

    for cx in -5..=5 {
        for cz in -5..=5 {
            // Strict full-radius exclusion: never draw LoD inside loaded full chunks.
            if (-1..=1).contains(&cx) && (-1..=1).contains(&cz) {
                continue;
            }
            let x0 = (cx * 16) as f32;
            let z0 = (cz * 16) as f32;
            let x1 = x0 + 16.0;
            let z1 = z0 + 16.0;
            // Top face (+Y, CCW viewed from above)
            push_quad(
                [x0, top_y, z0],
                [x0, top_y, z1],
                [x1, top_y, z1],
                [x1, top_y, z0],
                color,
            );
            // Inner boundary skirts flush against full chunk borders
            if cx == -2 || cx == 2 || cz == -2 || cz == 2 {
                push_quad(
                    [x0, top_y, z0],
                    [x1, top_y, z0],
                    [x1, skirt_y, z0],
                    [x0, skirt_y, z0],
                    skirt_color,
                );
                push_quad(
                    [x1, top_y, z1],
                    [x0, top_y, z1],
                    [x0, skirt_y, z1],
                    [x1, skirt_y, z1],
                    skirt_color,
                );
            }
        }
    }
    (verts, indices)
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
    (frame.rgba, frame.meta)
}

fn time_gpu_frames_1280x720(
    renderer: &mut GpuRenderer,
    device: &wgpu::Device,
    camera: &Camera,
    mut on_tick: impl FnMut(&mut GpuRenderer, u64),
) -> (f64, f64, f64) {
    let target_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("live-gpu-bench-1280x720"),
        size: wgpu::Extent3d {
            width: BENCH_W,
            height: BENCH_H,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: OFFSCREEN_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = target_tex.create_view(&wgpu::TextureViewDescriptor::default());
    let atmosphere = BiomeAtmosphereBlender::new(AtmosphereParams::default());
    let fades = ChunkFadeTracker::new();
    let sky = renderer.set_camera(camera, BENCH_W as f32 / BENCH_H as f32);

    for i in 0..BENCH_WARMUP {
        let tick = 6_000 + i as u64;
        on_tick(renderer, tick);
        renderer.render_to_view_with_env_and_rain(
            &view,
            BENCH_W,
            BENCH_H,
            &sky,
            &atmosphere,
            &fades,
            tick,
            &[],
            0.0,
        );
    }
    let _ = device.poll(wgpu::PollType::Wait {
        submission_index: None,
        timeout: Some(Duration::from_secs(10)),
    });

    let mut samples_ms = Vec::with_capacity(BENCH_FRAMES);
    for i in 0..BENCH_FRAMES {
        let tick = 6_100 + i as u64;
        let t0 = Instant::now();
        on_tick(renderer, tick);
        renderer.render_to_view_with_env_and_rain(
            &view,
            BENCH_W,
            BENCH_H,
            &sky,
            &atmosphere,
            &fades,
            tick,
            &[],
            0.0,
        );
        let _ = device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(10)),
        });
        samples_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    let p50 = percentile_ms(&mut samples_ms, 0.50);
    let p95 = percentile_ms(&mut samples_ms, 0.95);
    let p99 = percentile_ms(&mut samples_ms, 0.99);
    (p50, p95, p99)
}

fn count_sky_matches_in_band(
    rgba: &[u8],
    sky_rgba: &[u8],
    width: u32,
    y_start: u32,
    y_end: u32,
    x_margin: u32,
) -> (usize, usize) {
    let mut leaks = 0usize;
    let mut black = 0usize;
    for y in y_start..y_end {
        for x in x_margin..(width - x_margin) {
            let i = ((y * width + x) * 4) as usize;
            let r = rgba[i];
            let g = rgba[i + 1];
            let b = rgba[i + 2];
            if r == 0 && g == 0 && b == 0 {
                black += 1;
            }
            let dr = r.abs_diff(sky_rgba[i]);
            let dg = g.abs_diff(sky_rgba[i + 1]);
            let db = b.abs_diff(sky_rgba[i + 2]);
            if dr <= 3 && dg <= 3 && db <= 3 {
                leaks += 1;
            }
        }
    }
    (leaks, black)
}

#[test]
fn live_gpu_full_lod_boundary_zero_blackhole_and_p99() {
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        panic!("hardware/software Vulkan GPU adapter required for live-GPU T2 proof");
    };
    let device = ctx.device.clone();
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);

    // Camera elevated over the full 3x3 plateau looking down/across the Full<->LoD boundary.
    let camera = Camera {
        position: [8.0, 42.0, -4.0],
        yaw_deg: 0.0,
        pitch_deg: -36.0,
        fov_deg: 70.0,
        ..Camera::default()
    };
    const W: u32 = 640;
    const H: u32 = 360;

    // 1. Baseline empty-sky capture with the exact same camera.
    let (sky_rgba, _) = capture_rgba_at(&mut renderer, W, H, &camera, 6_000);

    // 2. Load real 3x3 full terrain plateau + outer LoD ring (-5..=5 excluding -1..=1).
    let live = session_with_3x3_stone_plateau([8.0, 22.0, 8.0]);
    renderer.update_live_terrain(&live.world);
    let (lod_verts, lod_indices) = build_outer_lod_ring(16.0);
    renderer.stage_lod_mesh(&lod_verts, &lod_indices);
    assert!(renderer.lod_index_count() > 0, "LoD ring must be staged on GPU");

    for _ in 0..16 {
        if renderer.live_section_count() >= 9 {
            break;
        }
        let _ = capture_rgba_at(&mut renderer, 160, 90, &camera, 6_000);
    }
    assert!(renderer.live_section_count() >= 9, "3x3 full plateau must be GPU resident");

    let (full_lod_rgba, meta) = capture_rgba_at(&mut renderer, W, H, &camera, 6_000);
    // Seam band: y in [180..350] straddles both the outer LoD ring (top of band)
    // and the Full 3x3 stone plateau (bottom of band).
    let (seam_sky_leaks, seam_black_px) = count_sky_matches_in_band(&full_lod_rgba, &sky_rgba, W, 180, 350, 40);
    assert_eq!(
        seam_sky_leaks, 0,
        "Full<->LoD boundary must have 0 sky-leak black-hole pixels (got {seam_sky_leaks})"
    );
    assert_eq!(
        seam_black_px, 0,
        "Full<->LoD boundary must have 0 pure-black/NaN pixels (got {seam_black_px})"
    );

    // 3. Negative mutation proof: dropping the outer LoD ring MUST trigger sky-leak black holes
    //    in the exact same seam band, proving the pixel oracle catches real LoD holes.
    renderer.stage_lod_mesh(&[], &[]);
    let (mutant_rgba, _) = capture_rgba_at(&mut renderer, W, H, &camera, 6_000);
    let (mutant_leaks, _) = count_sky_matches_in_band(&mutant_rgba, &sky_rgba, W, 180, 350, 40);
    assert!(
        mutant_leaks >= 500,
        "mutation sanity failed: removing LoD ring only exposed {mutant_leaks} sky pixels"
    );

    // 4. Restore LoD ring and measure real 1280x720 GPU frame pacing (p50/p95/p99 ms).
    renderer.stage_lod_mesh(&lod_verts, &lod_indices);
    let (p50, p95, p99) = time_gpu_frames_1280x720(&mut renderer, &device, &camera, |_, _| {});

    println!(
        "LIVE_GPU_FULL_LOD adapter=\"{}\" backend={} seam_leaks={} seam_black={} mutant_leaks={} p50_ms={:.3} p95_ms={:.3} p99_ms={:.3}",
        meta.adapter, meta.backend, seam_sky_leaks, seam_black_px, mutant_leaks, p50, p95, p99
    );
    write_report_json(
        "live_gpu_full_lod",
        &meta.adapter,
        &meta.backend,
        &[
            ("seam_sky_leaks", seam_sky_leaks as f64),
            ("seam_black_px", seam_black_px as f64),
            ("mutant_leaks", mutant_leaks as f64),
            ("gpu_live_frame_p50_ms", p50),
            ("gpu_live_frame_p95_ms", p95),
            ("gpu_live_frame_p99_ms", p99),
        ],
    );
}

#[test]
fn live_gpu_create_xl_analytical_instancing_and_p99() {
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        panic!("hardware/software Vulkan GPU adapter required for Create XL GPU T2 proof");
    };
    let device = ctx.device.clone();
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    let mut live = LiveSession::offline_with_null_audio();

    // Register real asymmetric rectangular Create rotor templates (so rotation visibly changes silhouette).
    let (shaft_v, shaft_i) = box_mesh([-0.42, -0.14, -0.14], [0.42, 0.14, 0.14], [0.78, 0.56, 0.28]);
    let (cog_v, cog_i) = box_mesh([-0.48, -0.12, -0.22], [0.48, 0.12, 0.22], [0.62, 0.44, 0.24]);
    live.register_kinetic_template(1, shaft_v, shaft_i);
    live.register_kinetic_template(2, cog_v, cog_i);

    // Populate 2,000 spinning Create kinetic parts in a dense 3D factory grid (25 x 4 x 20).
    let mut count = 0usize;
    for gx in 0..25 {
        for gy in 0..4 {
            for gz in 0..20 {
                let axis = match (gx + gy + gz) % 3 {
                    0 => [0.0, 1.0, 0.0],
                    1 => [1.0, 0.0, 0.0],
                    _ => [0.0, 0.0, 1.0],
                };
                let mesh_kind = if (gx + gz) % 2 == 0 { 1 } else { 2 };
                let ratio = if (gx + gz) % 2 == 0 { 1.0 } else { -1.0 };
                live.register_kinetic_part(KineticPartSpec {
                    mesh_kind,
                    position: [gx as f32 * 1.25 - 15.0, gy as f32 * 1.4 + 1.5, gz as f32 * 1.25 + 3.0],
                    axis,
                    ratio,
                    phase0: ((gx * 7 + gz * 3) as f32) * 0.15,
                    scale: 1.0,
                    packed_light: 0xff,
                    tint_rgba: 0xffff_ffff,
                    subworld_id: 0,
                });
                count += 1;
            }
        }
    }
    assert_eq!(count, 2_000);

    // Add a moving 6-DOF Create contraption subworld above the factory floor.
    let (cw_v, cw_i) = box_mesh([-1.5, -0.5, -1.5], [1.5, 0.5, 1.5], [0.85, 0.65, 0.25]);
    live.upsert_live_contraption_subworld(
        42,
        SubWorldTransform {
            position: [0.0, 8.5, 10.0],
            quaternion: quat_from_axis_angle([0.0, 1.0, 0.0], 0.0),
            scale: 1.0,
        },
        cw_v,
        cw_i,
    );

    // Initial analytical upload: uploads once.
    let first_upload = live.sync_kinetic_network_analytical(64.0);
    assert!(first_upload, "initial analytical sync must upload 2,000 kinetic instances");
    renderer.sync_subworlds(&mut live.subworlds);

    // Steady-state frames: 0 CPU instance rebuilds and 0 GPU instance buffer uploads!
    let mut steady_cpu_uploads = 0usize;
    for _ in 0..16 {
        if live.sync_kinetic_network_analytical(64.0) {
            steady_cpu_uploads += 1;
        }
    }
    assert_eq!(
        steady_cpu_uploads, 0,
        "steady RPM frames must perform 0 CPU instance re-uploads"
    );

    let camera = Camera {
        position: [0.0, 9.5, 32.0],
        yaw_deg: 0.0,
        pitch_deg: -18.0,
        fov_deg: 70.0,
        ..Camera::default()
    };

    // Capture at t = 0.0s (tick 0) and t = 0.25s (tick 5 -> ~96 deg rotation at 64 RPM)
    // WITHOUT calling sync_subworlds or touching any GPU instance buffer!
    let (frame_t0, meta0) = capture_rgba_at(&mut renderer, 640, 360, &camera, 0);
    let instanced_draws = renderer.instanced_kinetic_draws;
    assert!(
        instanced_draws >= 2,
        "expected >=2 hardware-instanced kinetic draw batches, got {instanced_draws}"
    );
    let (frame_t1, _) = capture_rgba_at(&mut renderer, 640, 360, &camera, 5);
    let rotated_px = frame_t0
        .chunks_exact(4)
        .zip(frame_t1.chunks_exact(4))
        .filter(|(a, b)| a[0].abs_diff(b[0]) > 4 || a[1].abs_diff(b[1]) > 4 || a[2].abs_diff(b[2]) > 4)
        .count();
    assert!(
        rotated_px >= 500,
        "GPU analytical inst_vs must visibly rotate 2,000 Create parts with 0 CPU uploads (rotated_px={rotated_px})"
    );

    // Measure true 1280x720 GPU Create XL frame time (p50/p95/p99 ms) with steady
    // analytical GPU rotation + contraption pose update per frame.
    let (p50, p95, p99) = time_gpu_frames_1280x720(&mut renderer, &device, &camera, |r, tick| {
        let angle = (tick as f32) * 0.05;
        live.set_live_contraption_transform(
            42,
            SubWorldTransform {
                position: [angle.sin() * 1.5, 8.5, 10.0],
                quaternion: quat_from_axis_angle([0.0, 1.0, 0.0], angle),
                scale: 1.0,
            },
        );
        // Zero-upload analytical steady check: returns false!
        assert!(!live.sync_kinetic_network_analytical(64.0));
        r.sync_subworlds(&mut live.subworlds);
    });

    println!(
        "LIVE_GPU_CREATE_XL adapter=\"{}\" backend={} instances={} instanced_draws={} steady_cpu_uploads={} rotated_px={} p50_ms={:.3} p95_ms={:.3} p99_ms={:.3}",
        meta0.adapter, meta0.backend, count, instanced_draws, steady_cpu_uploads, rotated_px, p50, p95, p99
    );
    write_report_json(
        "live_gpu_create_xl",
        &meta0.adapter,
        &meta0.backend,
        &[
            ("instances", count as f64),
            ("instanced_draws", instanced_draws as f64),
            ("steady_cpu_uploads", steady_cpu_uploads as f64),
            ("rotated_px", rotated_px as f64),
            ("create_xl_client_p50_ms", p50),
            ("create_xl_client_p95_ms", p95),
            ("create_xl_client_p99_ms", p99),
        ],
    );
}

#[test]
fn live_gpu_ui_hover_fill_and_cjk_pixels() {
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        panic!("hardware/software Vulkan GPU adapter required for GUI T2 GPU proof");
    };
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);

    // Minimal deterministic GUI atlas + item icon atlas (clean-room, zero Mojang assets).
    let inv_panel = GuiSpriteEntry {
        uv_min: [0.0, 0.0],
        uv_max: [1.0, 1.0],
        width: 64,
        height: 64,
        nine_slice_border: [0; 4],
    };
    let sprites = GuiSpriteAtlas::from_packed_with_container_panels(
        64,
        64,
        vec![198u8; 64 * 64 * 4],
        Vec::new(),
        vec![(PLAYER_INVENTORY_MENU_ID, inv_panel)],
    );
    let mut ib = ItemIconAtlasBuilder::new();
    let _ = ib.add("minecraft:oak_planks", 16, 16, &[180, 140, 80, 255].repeat(16 * 16));
    let icons = ib.finish();

    const W: u32 = 854;
    const H: u32 = 480;
    let space = GuiSpace::from_physical(W as f32, H as f32, 2).expect("valid gui space");

    let mut screen = ContainerScreenState::new(&PLAYER_INVENTORY_SCHEMA, 0, 0, "クラフト");
    screen.set_ui_language(UiLang::Ja);
    screen.set_slot(
        36,
        UiItemStack::new(1, 32)
            .with_namespaced_id("minecraft:oak_planks")
            .with_name("オークの板材"),
    );

    let render_ui = |r: &mut GpuRenderer, sc: &ContainerScreenState| -> (Vec<u8>, CaptureFrameMeta) {
        let mut list = UiDrawList::new();
        sc.render_device(space, None, &sprites, &mut list);
        let mut cache = UiRetainedCache::new();
        let mut bus = UiLayerBus::new();
        let layer = UiLayer::Screen;
        layer.bump(&mut bus);
        cache.begin_frame(&bus);
        cache.update_layer(layer, &list, W, H, &icons, &sprites);
        let (verts, idxs) = cache.composite();
        r.upload_gui_sprite_atlas(&sprites);
        r.upload_item_icon_atlas(&icons);
        r.update_ui_mesh_parts(W, H, verts, idxs);
        let cam = Camera {
            position: [8.0, 24.0, 8.0],
            yaw_deg: 0.0,
            pitch_deg: 20.0,
            ..Camera::default()
        };
        capture_rgba_at(r, W, H, &cam, 6_000)
    };

    // Frame A: no slot hovered.
    screen.hovered_slot = None;
    let (base_rgba, _) = render_ui(&mut renderer, &screen);

    // Frame B: hotbar slot 36 hovered -> Vanilla 16x16 inner translucent white fill (#80FFFFFF).
    screen.hovered_slot = Some(36);
    let (hover_rgba, meta) = render_ui(&mut renderer, &screen);

    let panel_logical = screen.panel_rect(space.logical_w(), space.logical_h());
    let slot36_dev = space.to_device_rect(screen.slot_rect(36, panel_logical).expect("slot 36"));
    let slot37_dev = space.to_device_rect(screen.slot_rect(37, panel_logical).expect("slot 37"));

    // Inspect interior of slot 36 (excluding 2px edge to prove it is an INNER FILL, not a hollow border!)
    let mut interior_total = 0usize;
    let mut interior_brightened = 0usize;
    for y in (slot36_dev.y + 4)..(slot36_dev.y + slot36_dev.h as i32 - 4) {
        for x in (slot36_dev.x + 4)..(slot36_dev.x + slot36_dev.w as i32 - 4) {
            interior_total += 1;
            let i = ((y as u32 * W + x as u32) * 4) as usize;
            let l0 = u16::from(base_rgba[i]) + u16::from(base_rgba[i + 1]) + u16::from(base_rgba[i + 2]);
            let l1 = u16::from(hover_rgba[i]) + u16::from(hover_rgba[i + 1]) + u16::from(hover_rgba[i + 2]);
            if l1 > l0 + 18 {
                interior_brightened += 1;
            }
        }
    }
    let interior_fill_pct = (interior_brightened as f64 / interior_total.max(1) as f64) * 100.0;
    assert!(
        interior_fill_pct >= 80.0,
        "hovered slot 36 must be filled across its 16x16 interior, not a hollow border (brightened={interior_brightened}/{interior_total} = {interior_fill_pct:.1}%)"
    );

    // Adjacent unhovered slot 37 must have ZERO spillover pixels.
    let mut neighbor_spill = 0usize;
    for y in (slot37_dev.y + 2)..(slot37_dev.y + slot37_dev.h as i32 - 2) {
        for x in (slot37_dev.x + 2)..(slot37_dev.x + slot37_dev.w as i32 - 2) {
            let i = ((y as u32 * W + x as u32) * 4) as usize;
            if base_rgba[i..i + 3] != hover_rgba[i..i + 3] {
                neighbor_spill += 1;
            }
        }
    }
    assert_eq!(neighbor_spill, 0, "unhovered adjacent slot 37 must have 0 changed pixels");

    // Verify Japanese CJK title ("クラフト") rasterized crisp non-background foreground pixels inside the panel header.
    let panel_dev = space.to_device_rect(panel_logical);
    let mut cjk_dark_px = 0usize;
    for y in (panel_dev.y + 6)..(panel_dev.y + 42) {
        for x in (panel_dev.x + 120)..(panel_dev.x + panel_dev.w as i32 - 10) {
            let i = ((y as u32 * W + x as u32) * 4) as usize;
            let luma = (u16::from(base_rgba[i]) + u16::from(base_rgba[i + 1]) + u16::from(base_rgba[i + 2])) / 3;
            if luma < 110 {
                cjk_dark_px += 1;
            }
        }
    }
    assert!(
        cjk_dark_px >= 40,
        "Japanese CJK label 'クラフト' must render visible glyph pixels on GPU (found {cjk_dark_px})"
    );

    println!(
        "LIVE_GPU_UI_HOVER_CJK adapter=\"{}\" backend={} interior_fill_pct={:.1} neighbor_spill={} cjk_dark_px={}",
        meta.adapter, meta.backend, interior_fill_pct, neighbor_spill, cjk_dark_px
    );
    write_report_json(
        "live_gpu_ui_hover_cjk",
        &meta.adapter,
        &meta.backend,
        &[
            ("interior_fill_pct", interior_fill_pct),
            ("neighbor_spill", neighbor_spill as f64),
            ("cjk_dark_px", cjk_dark_px as f64),
        ],
    );
}
