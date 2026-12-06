// SPDX-License-Identifier: LGPL-3.0-or-later

use megu_client_gpu::window::{CameraController, CameraMode, GpuApp};
use megu_client_gpu::{Camera, GpuCliConfig};
use megu_ui::state::{UiSettings, VideoPreset};

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// 60 fps frames one vanilla 20 Hz `GameRenderer.tick` spans.
const FRAMES_PER_GAME_TICK: usize = 3;

/// Advance `frames` 60 fps frames and report the last frame's FOV.
///
/// `GameRenderer.getFov` lerps the last two `getFieldOfViewModifier` ticks by
/// the partial tick, so a sample taken mid-tick reads the lerp, not the tick
/// value. Every caller passes a multiple of [`FRAMES_PER_GAME_TICK`] so the
/// assertion sits on a game-tick boundary.
fn tick_frames(controller: &mut CameraController, frames: usize, sprinting: bool) -> f32 {
    assert_eq!(
        frames % FRAMES_PER_GAME_TICK,
        0,
        "sample the FOV on a 20 Hz game-tick boundary"
    );
    let mut fov = controller.effective_fov_deg();
    for _ in 0..frames {
        fov = controller.tick(1.0 / 60.0, sprinting);
    }
    fov
}

#[test]
fn f5_cycles_all_three_modes_and_offsets_four_blocks() {
    let mut controller = CameraController::default();
    let player = Camera {
        position: [5.0, 10.0, -3.0],
        yaw_deg: 37.0,
        pitch_deg: -21.0,
        ..Camera::default()
    };
    assert_eq!(controller.mode(), CameraMode::FirstPerson);
    assert_eq!(controller.view_camera(&player).position, player.position);

    assert_eq!(controller.cycle_mode(), CameraMode::ThirdPersonBack);
    let back = controller.view_camera(&player);
    assert!((distance(back.position, player.position) - 4.0).abs() < 1e-5);
    let forward = player.forward_vector();
    let back_offset = [
        back.position[0] - player.position[0],
        back.position[1] - player.position[1],
        back.position[2] - player.position[2],
    ];
    assert!((dot(back_offset, forward) + 4.0).abs() < 1e-5);
    assert_eq!(back.yaw_deg, player.yaw_deg);
    assert_eq!(back.pitch_deg, player.pitch_deg);

    assert_eq!(controller.cycle_mode(), CameraMode::ThirdPersonFront);
    let front = controller.view_camera(&player);
    assert!((distance(front.position, player.position) - 4.0).abs() < 1e-5);
    let front_offset = [
        front.position[0] - player.position[0],
        front.position[1] - player.position[1],
        front.position[2] - player.position[2],
    ];
    assert!((dot(front_offset, forward) - 4.0).abs() < 1e-5);
    assert!((dot(front.forward_vector(), forward) + 1.0).abs() < 1e-5);
    assert!((front.pitch_deg + player.pitch_deg).abs() < f32::EPSILON);
    assert_eq!(player.position, [5.0, 10.0, -3.0]);

    assert_eq!(controller.cycle_mode(), CameraMode::FirstPerson);
    assert_eq!(controller.view_camera(&player).position, player.position);
}

#[test]
fn zoom_hold_release_and_mouse_sensitivity_interpolate_together() {
    let mut controller = CameraController::new(80.0, 1.5, 4.0);
    assert_eq!(controller.effective_fov_deg(), 80.0);
    assert_eq!(controller.effective_sensitivity(), 1.5);

    controller.set_zoomed(true);
    let first_zoom_frame = tick_frames(&mut controller, FRAMES_PER_GAME_TICK, false);
    assert!(first_zoom_frame < 80.0 && first_zoom_frame > 20.0);
    assert!(controller.effective_sensitivity() < 1.5);
    tick_frames(&mut controller, 120, false);
    assert!((controller.effective_fov_deg() - 20.0).abs() < 0.01);
    assert!((controller.effective_sensitivity() - 0.375).abs() < 0.001);

    let mut camera = Camera::default();
    controller.apply_mouse_look(&mut camera, 20.0, 0.0);
    let zoomed_yaw = camera.yaw_deg;
    assert!(zoomed_yaw > 0.0);
    assert!(zoomed_yaw < 20.0 * 0.12 * 1.5);

    controller.set_zoomed(false);
    let release_frame = tick_frames(&mut controller, FRAMES_PER_GAME_TICK, false);
    assert!(release_frame > 20.0 && release_frame < 80.0);
    tick_frames(&mut controller, 120, false);
    assert!((controller.effective_fov_deg() - 80.0).abs() < 0.01);
    assert!((controller.effective_sensitivity() - 1.5).abs() < 0.001);
}

#[test]
fn sprint_fov_rides_the_movement_speed_row_without_a_fov_rail() {
    let mut controller = CameraController::new(100.0, 1.0, 4.0);
    // A non-finite frame delta does not advance the 20 Hz FOV clock.
    assert_eq!(controller.tick(f32::NAN, true), 100.0);
    // `GameRenderer.tick` steps `getFieldOfViewModifier` at 20 Hz, so the
    // first tick still reports the old modifier; the retired build blended a
    // private 1.10 sprint boost on every frame.
    assert_eq!(
        tick_frames(&mut controller, FRAMES_PER_GAME_TICK, true),
        100.0
    );
    // The second tick moves the modifier half-way: `200 + (115 - 100) * 0.5`.
    assert!(
        (tick_frames(&mut controller, FRAMES_PER_GAME_TICK, true) - 107.5).abs() < 0.01,
        "vanilla halves the sprint modifier per 20 Hz tick"
    );
    tick_frames(&mut controller, 120, true);
    // Sprint is `Attributes.MOVEMENT_SPEED`'s `ADD_MULTIPLIED_TOTAL 0.3`, so
    // the sprint row is `((1.0 + 0.3) + 1) / 2 = 1.15`, not the private 1.10.
    assert!((controller.effective_fov_deg() - 115.0).abs() < 0.01);

    let first_release = tick_frames(&mut controller, 2 * FRAMES_PER_GAME_TICK, false);
    assert!(first_release < 115.0 && first_release > 100.0);
    tick_frames(&mut controller, 120, false);
    assert!((controller.effective_fov_deg() - 100.0).abs() < 0.01);

    // `Options.fov` is `OptionInstance.IntRange(30, 110)`, so a 120° request
    // lands on the 110° maximum; the modifier is still the only bound on the
    // *rendered* FOV, which sprints to `110 × 1.15`.
    controller.apply_settings(120.0, 1.0, 4.0);
    assert_eq!(controller.base_fov_deg(), 110.0);
    tick_frames(&mut controller, 120, true);
    assert!((controller.effective_fov_deg() - 126.5).abs() < 0.01);
    // The same int range sets the floor: 10° clamps to 30°, and the 10x zoom
    // divides the render to 3°. The tolerance carries the zoom ramp's
    // convergence slack, not a different FOV.
    controller.apply_settings(10.0, 1.0, 10.0);
    assert_eq!(controller.base_fov_deg(), 30.0);
    controller.set_zoomed(true);
    tick_frames(&mut controller, 120, false);
    assert!((controller.effective_fov_deg() - 3.0).abs() < 0.05);

    controller.apply_settings(f32::NAN, f32::INFINITY, f32::NEG_INFINITY);
    assert_eq!(controller.base_fov_deg(), 70.0);
    assert_eq!(controller.base_sensitivity(), 1.0);
    assert_eq!(controller.zoom_divisor(), 4.0);

    let mut sanitized = CameraController::default();
    sanitized.apply_settings(f32::NAN, f32::INFINITY, f32::NEG_INFINITY);
    for dt in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        // A non-finite delta freezes the clock instead of producing NaN, so
        // the frame keeps the setting FOV.
        assert_eq!(sanitized.tick(dt, true), 70.0);
    }
    sanitized.apply_settings(f32::INFINITY, f32::NAN, f32::NAN);
    assert_eq!(sanitized.effective_fov_deg(), 70.0);
}

#[test]
fn settings_change_updates_active_camera_values_and_pacing_without_window() {
    let cfg = GpuCliConfig {
        offline_demo: true,
        ..GpuCliConfig::default()
    };
    let mut app = GpuApp::new(cfg);

    app.apply_camera_settings(95.0, 1.7, 6.0);
    assert_eq!(app.camera_controller().base_fov_deg(), 95.0);
    assert_eq!(app.camera_controller().base_sensitivity(), 1.7);
    assert_eq!(app.camera_controller().zoom_divisor(), 6.0);
    assert_eq!(app.render_config().fov_deg, 95.0);

    let mut settings = UiSettings::default();
    settings.video.fps_cap = 144;
    settings.video.background_fps = 0;
    settings.video.vsync = false;
    settings.video.view_distance = 24;
    settings.video.preset = VideoPreset::Fast;
    // `apply_settings` owns the camera too — the Options widgets feed
    // the same values the manual `apply_camera_settings` call set.
    settings.fov_deg = 95;
    settings.mouse_sensitivity_pct = 170;
    settings.zoom_divisor_tenths = 60;
    app.apply_settings(&settings);
    assert!(!app.render_config().vsync);
    assert_eq!(app.render_config().max_fps, Some(144));
    assert_eq!(app.render_config().background_fps_limit, 0);
    assert_eq!(app.render_config().view_distance, Some(24));
    assert_eq!(app.camera_controller().base_fov_deg(), 95.0);
    assert_eq!(app.camera_controller().zoom_divisor(), 6.0);

    settings.qol.smooth_zoom = false;
    app.apply_settings(&settings);
    let mut snap_zoom = CameraController::default();
    snap_zoom.set_smooth_zoom(settings.qol.smooth_zoom);
    snap_zoom.set_zoomed(true);
    assert!((tick_frames(&mut snap_zoom, FRAMES_PER_GAME_TICK, false) - 17.5).abs() < 0.001);

    settings.video.fps_cap = 0;
    settings.video.vsync = true;
    app.apply_settings(&settings);
    assert!(app.render_config().vsync);
    assert_eq!(app.render_config().max_fps, None);
}
