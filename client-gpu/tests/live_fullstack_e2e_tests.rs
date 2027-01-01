// SPDX-License-Identifier: LGPL-3.0-or-later
//! Live Multi-Process Full-Stack E2E Proof (`T3_LIVE_E2E`):
//!
//! Spawns a REAL `target/profiling/megu` server process on an ephemeral TCP port
//! (`MEGU_MGP2=1`, `MEGU_SAVE_FORMAT=mdw1`, `MEGU_POP_WAVE_COLORED=1`), connects
//! a REAL `megu-client-gpu::LiveSession` over TCP loopback, streams real Overworld
//! chunks + negotiates `MGP2` + meshes & renders the live-streamed world + Create
//! analytical rotating parts + live UI on real hardware Vulkan (`GpuRenderer`),
//! measures live `1280x720` frame pacing (`p50`/`p95`/`p99`), persists via real
//! `MDW1` (`save-all` + `stop`), restarts the server on the same world directory,
//! and verifies clean reconnect & chunk streaming.

#![forbid(unsafe_code)]

use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use megu_client_gpu::atmosphere::{AtmosphereParams, BiomeAtmosphereBlender, ChunkFadeTracker};
use megu_client_gpu::live_session::{KineticPartSpec, LiveSession};
use megu_client_gpu::renderer::{gpu_device_for_test, GpuRenderer, OFFSCREEN_FORMAT};
use megu_client_gpu::subworld_render::box_mesh;
use megu_client_gpu::Camera;
use megu_client_mesh::RenderBackendPreference;

const E2E_SEED: u64 = 4242;
const BENCH_W: u32 = 1280;
const BENCH_H: u32 = 720;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn find_server_bin(root: &Path) -> PathBuf {
    if let Some(p) = std::env::var_os("MEGU_E2E_SERVER_BIN") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return pb;
        }
    }
    for rel in [
        "target/profiling/megu",
        "target/release/megu",
        "target/fast/megu",
    ] {
        let pb = root.join(rel);
        if pb.is_file() {
            return pb;
        }
    }
    panic!("server binary not found; build via `bash tools/cargo_memsafe.sh build --profile profiling --offline --bin megu`");
}

fn free_port() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    l.local_addr().unwrap().port()
}

fn mgp2_epoch_hash(seed: u64) -> [u8; 8] {
    let mut input = Vec::with_capacity(24);
    input.extend_from_slice(b"megu-1.21.1-v1");
    input.extend_from_slice(&seed.to_be_bytes());
    let digest = megu_core::crypto::sha256(&input);
    let mut out = [0u8; 8];
    out.copy_from_slice(&digest[..8]);
    out
}

struct ServerGuard(Option<Child>);

impl Drop for ServerGuard {
    fn drop(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn spawn_megu_server(bin: &Path, root: &Path, world_dir: &Path, port: u16) -> ServerGuard {
    let child = Command::new(bin)
        .current_dir(root)
        .env("MEGU_BIND_ADDR", "127.0.0.1")
        .env("MEGU_PORT", port.to_string())
        .env("MEGU_WORLD_DIR", world_dir)
        .env("MEGU_SINGLEPLAYER_INTEGRATED", "1")
        .env("MEGU_SEED", E2E_SEED.to_string())
        .env("MEGU_VIEW_DISTANCE", "6")
        .env("MEGU_COMPRESSION_THRESHOLD", "-1")
        .env("MEGU_MGP2", "1")
        .env("MEGU_SAVE_FORMAT", "mdw1")
        .env("MEGU_POP_WAVE_COLORED", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn megu server");

    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return ServerGuard(Some(child));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("megu server failed to listen on 127.0.0.1:{port} within 15s");
}

fn stop_megu_server(mut guard: ServerGuard) {
    if let Some(mut child) = guard.0.take() {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = writeln!(stdin, "save-all");
            let _ = writeln!(stdin, "stop");
            let _ = stdin.flush();
        }
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Ok(Some(_)) = child.try_wait() {
                break;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }
}

fn percentile_ms(samples: &mut [f64], p: f64) -> f64 {
    samples.sort_by(|a, b| a.total_cmp(b));
    let n = samples.len().max(1);
    let idx = (((n - 1) as f64) * p).round() as usize;
    samples[idx.min(n - 1)]
}

#[test]
fn live_multiprocess_server_client_vulkan_mgp2_mdw1_e2e() {
    // The client must opt into MGP2 channel registration before the first
    // poll processes the Connected message (flush_channel_registration reads
    // MEGU_MGP2 at that point). Scope the var so parallel tests are unaffected.
    struct Mgp2EnvGuard(Option<String>);
    impl Drop for Mgp2EnvGuard {
        fn drop(&mut self) {
            match self.0.take() {
                Some(prev) => std::env::set_var("MEGU_MGP2", prev),
                None => std::env::remove_var("MEGU_MGP2"),
            }
        }
    }
    let _mgp2_guard = Mgp2EnvGuard(std::env::var("MEGU_MGP2").ok());
    std::env::set_var("MEGU_MGP2", "1");

    let root = repo_root();
    let bin = find_server_bin(&root);
    let world_dir = std::env::temp_dir().join(format!(
        "megu-live-fullstack-e2e-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&world_dir);
    std::fs::create_dir_all(&world_dir).expect("create temp world dir");

    let port1 = free_port();
    let t_boot = Instant::now();
    let server1 = spawn_megu_server(&bin, &root, &world_dir, port1);
    let server_boot_ms = t_boot.elapsed().as_secs_f64() * 1000.0;

    // 1. Connect real LiveSession over TCP loopback & negotiate MGP2 + stream real chunks.
    let mut live = LiveSession::connect(
        "127.0.0.1".to_owned(),
        port1,
        "MeguE2E".to_owned(),
        "767".to_owned(),
    );
    let epoch_hash = mgp2_epoch_hash(E2E_SEED);
    let mut sent_hello = false;
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        let eye = live
            .camera_sync
            .map(|c| [c.feet[0] as f32, c.feet[1] as f32 + 1.62, c.feet[2] as f32])
            .unwrap_or([0.0, 80.0, 0.0]);
        live.poll(eye, &[]);
        if !sent_hello && live.camera_sync.is_some() {
            let _ = live.send_mgp2_hello(epoch_hash);
            sent_hello = true;
        }
        if live.world.loaded_chunks() >= 9
            && live.camera_sync.is_some()
            && live.server_supports_mgp2()
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    let chunks_streamed = live.world.loaded_chunks();
    let mgp2_negotiated = live.server_supports_mgp2();
    let spawn_feet = live
        .camera_sync
        .expect("server must deliver player spawn TeleportSync")
        .feet;
    assert!(
        chunks_streamed >= 9,
        "expected >=9 live TCP chunks streamed from server, got {chunks_streamed}"
    );
    assert!(
        mgp2_negotiated,
        "expected live TCP MGP2 opt-in negotiation to succeed"
    );

    // 2. Mesh live-streamed server chunks & upload to real Vulkan GpuRenderer.
    let eye_pos = [
        spawn_feet[0] as f32,
        spawn_feet[1] as f32 + 18.0,
        spawn_feet[2] as f32,
    ];
    for _ in 0..32 {
        if live.world.pending_mesh_sections() == 0 {
            break;
        }
        live.world
            .rebuild_dirty_bounded(256, eye_pos)
            .expect("mesh live chunks");
    }

    // Add live Create analytical rotating parts near spawn on top of the real streamed world.
    let (shaft_v, shaft_i) =
        box_mesh([-0.4, -0.15, -0.15], [0.4, 0.15, 0.15], [0.82, 0.58, 0.28]);
    live.register_kinetic_template(1, shaft_v, shaft_i);
    for ix in -4..4 {
        for iz in -4..4 {
            live.register_kinetic_part(KineticPartSpec {
                mesh_kind: 1,
                position: [
                    eye_pos[0] + ix as f32 * 1.5,
                    eye_pos[1] - 4.0,
                    eye_pos[2] - 8.0 + iz as f32 * 1.5,
                ],
                axis: [0.0, 1.0, 0.0],
                ratio: 1.0,
                phase0: (ix + iz) as f32 * 0.2,
                scale: 1.0,
                packed_light: 0xff,
                tint_rgba: 0xffff_ffff,
                subworld_id: 0,
            });
        }
    }
    assert!(live.sync_kinetic_network_analytical(64.0));

    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        panic!("real Vulkan/wgpu adapter required for live fullstack E2E proof");
    };
    let device = ctx.device.clone();
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    let camera = Camera {
        position: eye_pos,
        yaw_deg: 0.0,
        pitch_deg: -35.0,
        fov_deg: 70.0,
        ..Camera::default()
    };
    let atmosphere = BiomeAtmosphereBlender::new(AtmosphereParams::default());
    let fades = ChunkFadeTracker::new();

    // Baseline sky capture BEFORE uploading live terrain.
    let sky_frame = renderer
        .capture_frame_view(640, 360, &camera, &atmosphere, &fades, 6_000, &[], 0.0)
        .expect("capture empty sky");

    renderer.update_live_terrain(&live.world);
    renderer.sync_subworlds(&mut live.subworlds);
    for _ in 0..16 {
        if renderer.live_section_count() >= 9 {
            break;
        }
        let _ = renderer.capture_frame_view(160, 90, &camera, &atmosphere, &fades, 6_000, &[], 0.0);
    }
    let sections_gpu = renderer.live_section_count();
    assert!(
        sections_gpu >= 9,
        "expected >=9 live server terrain sections GPU resident, got {sections_gpu}"
    );

    // Verify real server terrain + Create parts rendered onto Vulkan framebuffer!
    let live_frame = renderer
        .capture_frame_view(640, 360, &camera, &atmosphere, &fades, 6_000, &[], 0.0)
        .expect("capture live server world");
    let non_sky_px = live_frame
        .rgba
        .chunks_exact(4)
        .zip(sky_frame.rgba.chunks_exact(4))
        .filter(|(a, b)| {
            a[0].abs_diff(b[0]) > 4 || a[1].abs_diff(b[1]) > 4 || a[2].abs_diff(b[2]) > 4
        })
        .count();
    assert!(
        non_sky_px >= 5_000,
        "real server terrain + Create parts must render >=5000 non-sky pixels on Vulkan (got {non_sky_px})"
    );
    assert!(
        renderer.instanced_kinetic_draws >= 1,
        "live Create kinetic batch must draw on GPU"
    );

    // Time 64 steady 1280x720 Vulkan frames on the real live-streamed server world.
    let target_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("live-fullstack-e2e-1280x720"),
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
    let sky = renderer.set_camera(&camera, BENCH_W as f32 / BENCH_H as f32);
    for i in 0..8u64 {
        renderer.render_to_view_with_env_and_rain(
            &view,
            BENCH_W,
            BENCH_H,
            &sky,
            &atmosphere,
            &fades,
            6_000 + i,
            &[],
            0.0,
        );
    }
    let _ = device.poll(wgpu::PollType::Wait {
        submission_index: None,
        timeout: Some(Duration::from_secs(10)),
    });
    let mut samples_ms = Vec::with_capacity(64);
    for i in 0..64u64 {
        let t0 = Instant::now();
        assert!(!live.sync_kinetic_network_analytical(64.0));
        renderer.render_to_view_with_env_and_rain(
            &view,
            BENCH_W,
            BENCH_H,
            &sky,
            &atmosphere,
            &fades,
            6_100 + i,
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

    // 3. Graceful server MDW1 save & stop -> verify megu_delta_world exists on disk!
    drop(live);
    stop_megu_server(server1);
    let mdw1_dir = world_dir.join("megu_delta_world");
    let mdw1_persisted = mdw1_dir.is_dir();
    assert!(
        mdw1_persisted,
        "server with MEGU_SAVE_FORMAT=mdw1 must persist megu_delta_world/ on save-all/stop"
    );

    // 4. Restart server on the exact same MDW1 world directory & verify clean reconnect + streaming!
    let port2 = free_port();
    let server2 = spawn_megu_server(&bin, &root, &world_dir, port2);
    let mut live2 = LiveSession::connect(
        "127.0.0.1".to_owned(),
        port2,
        "MeguE2E".to_owned(),
        "767".to_owned(),
    );
    let deadline2 = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline2 {
        live2.poll([0.0, 80.0, 0.0], &[]);
        if live2.world.loaded_chunks() >= 9 && live2.camera_sync.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    let restarted_chunks = live2.world.loaded_chunks();
    assert!(
        restarted_chunks >= 9,
        "restarted MDW1 server must stream >=9 chunks on reconnect (got {restarted_chunks})"
    );
    drop(live2);
    stop_megu_server(server2);
    let _ = std::fs::remove_dir_all(&world_dir);

    println!(
        "LIVE_FULLSTACK_E2E adapter=\"{}\" boot_ms={:.1} chunks={} gpu_sections={} mgp2={} non_sky_px={} p50_ms={:.3} p95_ms={:.3} p99_ms={:.3} mdw1_restart_chunks={}",
        live_frame.meta.adapter,
        server_boot_ms,
        chunks_streamed,
        sections_gpu,
        mgp2_negotiated,
        non_sky_px,
        p50,
        p95,
        p99,
        restarted_chunks
    );

    if let Some(dir) = std::env::var_os("MEGU_LIVE_E2E_REPORT_DIR") {
        let dp = PathBuf::from(dir);
        let _ = std::fs::create_dir_all(&dp);
        let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        let json = format!(
            "{{\"schema\":\"megu-live-fullstack-e2e/1\",\"pass\":true,\"adapter\":\"{}\",\"metrics\":{{\"server_boot_ms\":{:.2},\"chunks_streamed\":{},\"sections_gpu\":{},\"mgp2_negotiated\":{},\"non_sky_px\":{},\"live_e2e_p50_ms\":{:.4},\"live_e2e_p95_ms\":{:.4},\"live_e2e_p99_ms\":{:.4},\"mdw1_persisted\":{},\"restarted_chunks\":{}}}}}\n",
            esc(&live_frame.meta.adapter),
            server_boot_ms,
            chunks_streamed,
            sections_gpu,
            mgp2_negotiated,
            non_sky_px,
            p50,
            p95,
            p99,
            mdw1_persisted,
            restarted_chunks,
        );
        let _ = std::fs::write(dp.join("live_fullstack_e2e.json"), json);
    }
}
