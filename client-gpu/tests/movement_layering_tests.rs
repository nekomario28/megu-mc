// SPDX-License-Identifier: LGPL-3.0-or-later
//! Layer decomposition for the local movement pipeline.
//!
//! Movement complaints ("it goes backwards", "it stutters") collapse different
//! layers onto one symptom, so these tests pin each seam separately and name
//! the layer in the failure message:
//!
//! * the input vector's sign/axis and the camera yaw basis — the walk axis
//!   must land on `RenderFramePose::look_vector`, and the strafe axis on the
//!   camera's right, at every yaw, which distinguishes a reversed input from a
//!   180°-rotated camera basis;
//! * the two documented strafe conventions (window right-positive, vanilla
//!   left-positive) — both must name the same world side;
//! * client prediction plus partial ticks — the rendered pose must advance
//!   monotonically and at a uniform per-frame rate inside a physics tick, which
//!   distinguishes a simulation-tick stall from interpolation/pacing sawtooth.

use megu_client_gpu::live_session::{
    LiveSession, PlayerPose, RenderFramePose, SessionStatus, SurvivalMovementInput,
};

const TICK: f32 = 0.05;

fn playing_at(yaw: f32) -> LiveSession {
    let mut live = LiveSession::offline_with_null_audio();
    live.status = SessionStatus::Playing;
    live.pose = Some(PlayerPose {
        feet: [0.5, 96.0, 0.5],
        yaw,
        pitch: 0.0,
    });
    live
}

/// One window-frame of right-positive lateral input through the session's
/// window entry point; returns the rendered feet.
fn frame(live: &mut LiveSession, dt: f32, forward: f32, strafe: f32, yaw: f32) -> [f64; 3] {
    live.step_local_player_physics(dt, forward, strafe, false, false, false, yaw, 0.0)
        .expect("a playing session steps physics")
        .pose
        .feet
}

/// Horizontal unit direction of one press held for a few frames, measured
/// after the first tick so the partial-tick interpolation has a previous pose.
fn pressed_direction(yaw: f32, forward: f32, strafe: f32) -> [f64; 2] {
    let mut live = playing_at(yaw);
    for _ in 0..4 {
        frame(&mut live, 1.0 / 60.0, forward, strafe, yaw);
    }
    let start = live.pose.expect("pose").feet;
    for _ in 0..20 {
        frame(&mut live, 1.0 / 60.0, forward, strafe, yaw);
    }
    let end = live.pose.expect("pose").feet;
    let (dx, dz) = (end[0] - start[0], end[2] - start[2]);
    let length = dx.hypot(dz);
    assert!(
        length > 0.05,
        "input f={forward} s={strafe} at yaw {yaw} must move the player, moved {length}"
    );
    [dx / length, dz / length]
}

fn near(actual: [f64; 2], expected: [f64; 2]) -> bool {
    (actual[0] - expected[0]).abs() < 0.01 && (actual[1] - expected[1]).abs() < 0.01
}

/// The walk axis must be the vanilla look vector and the strafe axis the
/// camera's right — `MoveInput::strafe` is right-positive, and vanilla's
/// right-hand side is the cross of look with world up. A 180° camera-basis
/// inversion passes a "forward moves" check but fails these axes.
#[test]
fn forward_and_strafe_follow_the_vanilla_look_basis_at_every_yaw() {
    for yaw in [0.0f32, 90.0, 180.0, 270.0] {
        let look = RenderFramePose::look_vector(yaw, 0.0);
        let look = [look[0], look[2]];
        // right = look x world-up, reduced to the XZ plane.
        let right = [-look[1], look[0]];
        let forward = pressed_direction(yaw, 1.0, 0.0);
        assert!(
            near(forward, look),
            "yaw {yaw}: W must walk along the look vector {look:?}, walked {forward:?}"
        );
        let back = pressed_direction(yaw, -1.0, 0.0);
        assert!(
            near(back, [-look[0], -look[1]]),
            "yaw {yaw}: S must walk against the look vector, walked {back:?}"
        );
        let strafe_right = pressed_direction(yaw, 0.0, 1.0);
        assert!(
            near(strafe_right, right),
            "yaw {yaw}: D must strafe to the camera right {right:?}, moved {strafe_right:?}"
        );
        let strafe_left = pressed_direction(yaw, 0.0, -1.0);
        assert!(
            near(strafe_left, [-right[0], -right[1]]),
            "yaw {yaw}: A must strafe to the camera left, moved {strafe_left:?}"
        );
    }
}

/// A diagonal is the normalized sum of the two pressed axes, so a sign error
/// on one axis swings it to the neighbouring quadrant instead of mirroring it.
#[test]
fn diagonal_input_lands_between_the_two_pressed_axes() {
    let yaw = 0.0;
    let forward = pressed_direction(yaw, 1.0, 0.0);
    let right = pressed_direction(yaw, 0.0, 1.0);
    let diagonal = pressed_direction(yaw, 1.0, 1.0);
    let expected = [
        (forward[0] + right[0]) / 2f64.sqrt(),
        (forward[1] + right[1]) / 2f64.sqrt(),
    ];
    assert!(
        near(diagonal, expected),
        "W+D must split the two axes {expected:?}, walked {diagonal:?}"
    );
}

/// `SurvivalMovementInput` documents vanilla's left-positive strafe while the
/// window's `strafe` argument is right-positive; the bridge between them must
/// keep both naming the same world side.
#[test]
fn survival_and_window_strafe_conventions_name_the_same_world_side() {
    let yaw = 0.0;
    let window_left = pressed_direction(yaw, 0.0, -1.0);

    let mut live = playing_at(yaw);
    let input = SurvivalMovementInput {
        strafe: 1.0,
        yaw,
        ..SurvivalMovementInput::default()
    };
    for _ in 0..4 {
        live.step_live_survival_movement(1.0 / 60.0, input)
            .expect("survival frame");
    }
    let start = live.pose.expect("pose").feet;
    for _ in 0..20 {
        live.step_live_survival_movement(1.0 / 60.0, input)
            .expect("survival frame");
    }
    let end = live.pose.expect("pose").feet;
    let (dx, dz) = (end[0] - start[0], end[2] - start[2]);
    let length = dx.hypot(dz);
    let survival_left = [dx / length, dz / length];
    assert!(
        near(survival_left, window_left),
        "left-positive survival strafe must match the window's left key \
         (window {window_left:?}, survival {survival_left:?})"
    );
}

/// Per-frame rendered displacement while walking forward at a fixed frame
/// rate. A correct partial tick advances every frame by the same fraction of
/// one tick's motion; a stalled/stale pose shows up as zero steps, and a
/// double-applied or extrapolated pose as a jump and a reversal.
fn steady_state_steps(dt: f32, warmup: usize, measured: usize) -> Vec<f64> {
    let mut live = playing_at(0.0);
    // Always compare rendered poses: the authoritative tick pose is one tick
    // ahead of what the frame drew, so mixing the two is a test defect.
    let mut previous = frame(&mut live, dt, 1.0, 0.0, 0.0)[2];
    for _ in 0..warmup {
        previous = frame(&mut live, dt, 1.0, 0.0, 0.0)[2];
    }
    let mut steps = Vec::with_capacity(measured);
    for _ in 0..measured {
        let z = frame(&mut live, dt, 1.0, 0.0, 0.0)[2];
        steps.push(z - previous);
        previous = z;
    }
    steps
}

fn assert_uniform_forward_motion(label: &str, steps: &[f64]) {
    let min = steps.iter().copied().fold(f64::INFINITY, f64::min);
    let max = steps.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    assert!(
        min > 0.0,
        "{label}: every rendered frame must advance, slowest step {min}"
    );
    // The residual growth is the drag curve still converging on the terminal
    // velocity; a stale pose that only catches up once per tick spreads the
    // same motion over one of three (60 Hz) frames instead, a ratio near 3.
    assert!(
        max / min < 1.10,
        "{label}: the per-frame step must stay uniform inside a tick \
         (min {min}, max {max}) — a stall-then-jump is a partial-tick or \
         frame-pacing defect, not an input one"
    );
}

#[test]
fn partial_tick_keeps_rendering_uniform_per_frame_motion() {
    // 60 Hz is exactly three frames per tick; 144 Hz drifts the partial tick
    // phase every tick, which is where a non-resetting alpha shows up.
    assert_uniform_forward_motion("60 Hz", &steady_state_steps(1.0 / 60.0, 360, 120));
    assert_uniform_forward_motion("144 Hz", &steady_state_steps(1.0 / 144.0, 860, 290));
}

#[test]
fn jittered_frame_pacing_never_plays_the_pose_backwards() {
    let dts = [0.0069f32, 0.0098, 0.0041, 0.0167, 0.0132, 0.0075];
    let mut live = playing_at(0.0);
    let mut previous = frame(&mut live, 1.0 / 60.0, 1.0, 0.0, 0.0)[2];
    for _ in 0..200 {
        for dt in dts {
            previous = frame(&mut live, dt, 1.0, 0.0, 0.0)[2];
        }
    }
    for (index, dt) in dts.iter().cycle().take(200).enumerate() {
        let z = frame(&mut live, *dt, 1.0, 0.0, 0.0)[2];
        assert!(
            z >= previous,
            "frame {index}: a jittery frame time must never move the pose \
             backwards ({previous} -> {z})"
        );
        previous = z;
    }
}

/// A released key must not keep the pose advancing on a stale velocity, and
/// the drag owned by the kernel must not overshoot into a backwards step.
#[test]
fn releasing_the_key_stops_the_prediction_without_a_back_step() {
    let mut live = playing_at(0.0);
    let mut previous = frame(&mut live, TICK, 1.0, 0.0, 0.0)[2];
    for _ in 0..40 {
        previous = frame(&mut live, TICK, 1.0, 0.0, 0.0)[2];
    }
    let mut last_step = f64::INFINITY;
    let mut first_step = None;
    for index in 0..40 {
        let z = frame(&mut live, TICK, 0.0, 0.0, 0.0)[2];
        let step = z - previous;
        assert!(
            step >= 0.0,
            "frame {index} after the release reversed ({previous} -> {z})"
        );
        assert!(
            step <= last_step + 1e-9,
            "frame {index}: the released velocity must only decay \
             ({last_step} -> {step})"
        );
        last_step = step;
        first_step.get_or_insert(step);
        previous = z;
    }
    // The kernel's 0.91 air drag keeps the last frames moving, so the correct
    // assertion is the decay ratio, not a stop.
    assert!(
        last_step < first_step.unwrap() * 0.1,
        "a released key must decay instead of coasting ({} -> {last_step})",
        first_step.unwrap()
    );
}
