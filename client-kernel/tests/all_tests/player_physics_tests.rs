// SPDX-License-Identifier: LGPL-3.0-or-later
use megu_kernel::player_physics::{
    apply_knockback, relative_input, step_player_physics, PlayerInputState, PlayerPhysicsState,
    SurfaceKind,
};
use megu_kernel::{Aabb, Error, FluidCell, FluidKind};

fn bounds(min: [f64; 3], max: [f64; 3]) -> Aabb {
    Aabb { min, max }
}

fn floor() -> Vec<Aabb> {
    vec![bounds([-100.0, -1.0, -100.0], [100.0, 0.0, 100.0])]
}

fn grounded() -> PlayerPhysicsState {
    PlayerPhysicsState {
        on_ground: true,
        ..PlayerPhysicsState::default()
    }
}

fn tick(
    state: PlayerPhysicsState,
    input: PlayerInputState,
    surface: SurfaceKind,
    shapes: &[Aabb],
) -> megu_kernel::player_physics::PhysicsStepOutcome {
    step_player_physics(state, input, surface, shapes, |_, _, _| {
        Ok(FluidCell::default())
    })
    .unwrap()
}

#[test]
fn flat_walk_stays_on_floor_and_diagonal_normalizes() {
    let ground = floor();
    let mut walking = grounded();
    let mut diagonal = grounded();
    for _ in 0..20 {
        walking = tick(
            walking,
            PlayerInputState {
                forward: 1.0,
                ..PlayerInputState::default()
            },
            SurfaceKind::Normal,
            &ground,
        )
        .state;
        diagonal = tick(
            diagonal,
            PlayerInputState {
                forward: 1.0,
                strafe: 1.0,
                ..PlayerInputState::default()
            },
            SurfaceKind::Normal,
            &ground,
        )
        .state;
        assert!(walking.on_ground);
        assert_eq!(walking.pos[1], 0.0);
    }
    assert!(walking.pos[2] > 2.0);
    // Vanilla `LivingEntity.aiStep` scales inputs by 0.98f before `Entity.getInputVector`:
    // straight input has length 0.98 (<= 1.0, unnormalized), while diagonal (0.98, 0.98)
    // has squared length 1.9208 > 1.0 and normalizes to length 1.0 (the 1.0/0.98 diagonal ratio).
    assert!(
        (diagonal.pos[0].hypot(diagonal.pos[2]) - walking.pos[2] / 0.98).abs() < 1e-4,
        "diagonal={} walking={} expected_ratio={}",
        diagonal.pos[0].hypot(diagonal.pos[2]),
        walking.pos[2],
        1.0 / 0.98
    );
}

#[test]
fn sprint_increases_ground_speed_and_jump_adds_forward_impulse() {
    let ground = floor();
    let mut walking = grounded();
    let mut sprinting = grounded();
    for _ in 0..30 {
        walking = tick(
            walking,
            PlayerInputState {
                forward: 1.0,
                ..PlayerInputState::default()
            },
            SurfaceKind::Normal,
            &ground,
        )
        .state;
        sprinting = tick(
            sprinting,
            PlayerInputState {
                forward: 1.0,
                sprint: true,
                ..PlayerInputState::default()
            },
            SurfaceKind::Normal,
            &ground,
        )
        .state;
    }
    let ratio = sprinting.pos[2] / walking.pos[2];
    assert!(ratio > 1.28 && ratio < 1.32, "sprint/walk = {ratio}");

    let walk_jump = tick(
        grounded(),
        PlayerInputState {
            jump: true,
            ..PlayerInputState::default()
        },
        SurfaceKind::Normal,
        &ground,
    )
    .state;
    let sprint_jump = tick(
        grounded(),
        PlayerInputState {
            jump: true,
            sprint: true,
            ..PlayerInputState::default()
        },
        SurfaceKind::Normal,
        &ground,
    )
    .state;
    assert_eq!(walk_jump.pos[1], sprint_jump.pos[1]);
    assert!(sprint_jump.pos[2] > walk_jump.pos[2] + 0.19);
}

#[test]
fn jump_apex_matches_1211_and_landing_tracks_fall() {
    let ground = floor();
    let mut state = grounded();
    let mut apex: f64 = 0.0;
    let mut landed = false;
    for i in 0..40 {
        let outcome = tick(
            state,
            PlayerInputState {
                jump: i == 0,
                ..PlayerInputState::default()
            },
            SurfaceKind::Normal,
            &ground,
        );
        state = outcome.state;
        apex = apex.max(state.pos[1]);
        if i > 1 && state.on_ground {
            landed = true;
            assert!(outcome.landed_fall_distance > 0.0);
            assert_eq!(state.fall_distance, 0.0);
            break;
        }
    }
    assert!((apex - 1.2522).abs() < 0.0002, "apex = {apex}");
    assert!(landed);
}

#[test]
fn climbs_half_slab_without_penetrating_wall() {
    let mut shapes = floor();
    shapes.push(bounds([1.0, 0.0, -1.0], [10.0, 0.5, 1.0]));
    let mut state = grounded();
    let mut stepped = false;
    for _ in 0..25 {
        let outcome = tick(
            state,
            PlayerInputState {
                strafe: 1.0,
                ..PlayerInputState::default()
            },
            SurfaceKind::Normal,
            &shapes,
        );
        stepped |= outcome.stepped_up;
        state = outcome.state;
    }
    assert!(stepped, "never stepped up onto half slab");
    assert!(state.pos[0] > 1.0);
    assert!((state.pos[1] - 0.5).abs() < 1e-7);
}

#[test]
fn sneaking_does_not_walk_off_a_cliff() {
    let cliff = [bounds([-10.0, -1.0, -10.0], [0.5, 0.0, 10.0])];
    let mut state = grounded();
    for _ in 0..100 {
        state = tick(
            state,
            PlayerInputState {
                strafe: 1.0,
                sneak: true,
                ..PlayerInputState::default()
            },
            SurfaceKind::Normal,
            &cliff,
        )
        .state;
        assert!(state.on_ground, "walked off at x {}", state.pos[0]);
        assert_eq!(state.pos[1], 0.0);
    }
    assert!(state.pos[0] > 0.0);
    assert!(state.pos[0] < 0.81);
}

#[test]
fn ice_retains_more_momentum_than_stone() {
    let ground = floor();
    let mut stone = grounded();
    let mut ice = grounded();
    let mut stone_at_release = 0.0;
    let mut ice_at_release = 0.0;
    for i in 0..55 {
        let input = PlayerInputState {
            forward: if i < 20 { 1.0 } else { 0.0 },
            ..PlayerInputState::default()
        };
        stone = tick(stone, input, SurfaceKind::Normal, &ground).state;
        ice = tick(ice, input, SurfaceKind::Ice, &ground).state;
        if i == 19 {
            stone_at_release = stone.pos[2];
            ice_at_release = ice.pos[2];
        }
    }
    assert!(ice.vel[2] > stone.vel[2]);
    assert!(ice.pos[2] - ice_at_release > stone.pos[2] - stone_at_release);
}

#[test]
fn cobweb_damps_velocity_and_resets_fall_distance() {
    let state = PlayerPhysicsState {
        pos: [0.0, 5.0, 0.0],
        vel: [1.0, -0.4, 1.0],
        fall_distance: 3.0,
        ..PlayerPhysicsState::default()
    };
    let result = tick(state, PlayerInputState::default(), SurfaceKind::Cobweb, &[]);
    assert!(result.state.pos[0] < 0.26);
    assert!(result.state.pos[1] > 4.97);
    assert_eq!(result.state.fall_distance, 0.0);
}

#[test]
fn ladder_climb_jump_and_sneak_hold() {
    let state = PlayerPhysicsState {
        pos: [0.0, 1.0, 0.0],
        vel: [0.8, -0.8, 0.7],
        ..PlayerPhysicsState::default()
    };
    let climb = tick(
        state,
        PlayerInputState {
            jump: true,
            ..PlayerInputState::default()
        },
        SurfaceKind::Ladder,
        &[],
    )
    .state;
    assert!(climb.pos[1] >= 1.2);
    assert!(climb.pos[0] <= 0.15 && climb.pos[2] <= 0.15);
    let hold = tick(
        state,
        PlayerInputState {
            sneak: true,
            ..PlayerInputState::default()
        },
        SurfaceKind::Ladder,
        &[],
    )
    .state;
    assert_eq!(hold.pos[1], state.pos[1]);
    assert_eq!(hold.fall_distance, 0.0);
}

#[test]
fn water_push_jump_and_air_supply() {
    let ground = floor();
    let water = |_: i32, y: i32, _: i32| {
        Ok(FluidCell {
            kind: (0..4).contains(&y).then_some(FluidKind::Water),
            amount: if (0..4).contains(&y) { 8 } else { 0 },
            ..FluidCell::default()
        })
    };
    let first = step_player_physics(
        grounded(),
        PlayerInputState {
            jump: true,
            ..PlayerInputState::default()
        },
        SurfaceKind::Normal,
        &ground,
        water,
    )
    .unwrap();
    assert!(first.state.in_water && first.state.eye_in_water);
    assert_eq!(first.state.air_supply, 299);
    assert!(first.state.pos[1] > 0.0);

    let mut state = grounded();
    for _ in 0..310 {
        state = step_player_physics(
            state,
            PlayerInputState::default(),
            SurfaceKind::Normal,
            &ground,
            water,
        )
        .unwrap()
        .state;
    }
    assert_eq!(state.air_supply, 0);
    assert!(state.in_water);
    state.pos[1] = 5.0;
    state = step_player_physics(
        state,
        PlayerInputState::default(),
        SurfaceKind::Normal,
        &[],
        water,
    )
    .unwrap()
    .state;
    assert_eq!(state.air_supply, 4);
}

#[test]
fn elytra_pitch_changes_lift_and_water_ends_glide() {
    let state = PlayerPhysicsState {
        pos: [0.0, 50.0, 0.0],
        vel: [0.0, -0.1, 1.0],
        elytra_flying: true,
        ..PlayerPhysicsState::default()
    };
    let dive = tick(
        state,
        PlayerInputState {
            pitch_deg: 40.0,
            ..PlayerInputState::default()
        },
        SurfaceKind::Normal,
        &[],
    )
    .state;
    let climb = tick(
        state,
        PlayerInputState {
            pitch_deg: -40.0,
            ..PlayerInputState::default()
        },
        SurfaceKind::Normal,
        &[],
    )
    .state;
    assert!((climb.pos[1] - dive.pos[1]).abs() > 0.01);
    assert!(dive.elytra_flying && climb.elytra_flying);
    let wet = step_player_physics(
        state,
        PlayerInputState::default(),
        SurfaceKind::Normal,
        &[],
        |_, y, _| {
            Ok(FluidCell {
                kind: (50..53).contains(&y).then_some(FluidKind::Water),
                amount: if (50..53).contains(&y) { 8 } else { 0 },
                ..FluidCell::default()
            })
        },
    )
    .unwrap();
    assert!(!wet.state.elytra_flying);
}

#[test]
fn level_elytra_glide_matches_1211_lift_and_float_drag() {
    let state = PlayerPhysicsState {
        pos: [0.0, 50.0, 0.0],
        vel: [0.0, 0.0, 1.0],
        elytra_flying: true,
        ..PlayerPhysicsState::default()
    };
    let result = tick(state, PlayerInputState::default(), SurfaceKind::Normal, &[]);
    // LivingEntity.travel at zero pitch: -0.02 gravity, +0.002 sinking lift,
    // +0.002 forward lift, then 10% horizontal look alignment. The glide vector
    // is multiplied by (0.99, 0.98, 0.99) *before* `Entity.move`, so the tick
    // moves the dragged displacement and stores it unchanged.
    let dragged_y = -0.018 * 0.9800000190734863;
    let dragged_z = 1.0018 * 0.9900000095367432;
    assert!((result.state.pos[1] - (50.0 + dragged_y)).abs() < 1e-9);
    assert!((result.state.pos[2] - dragged_z).abs() < 1e-9);
    assert!((result.state.vel[1] - dragged_y).abs() < 1e-9);
    assert!((result.state.vel[2] - dragged_z).abs() < 1e-9);
    // With no collision the stored velocity *is* the displacement; dragging
    // after the move instead flew 1-2 % further each tick than it stored.
    assert!((result.state.pos[1] - 50.0 - result.state.vel[1]).abs() < 1e-12);
    assert!((result.state.pos[2] - result.state.vel[2]).abs() < 1e-12);
}

#[test]
fn knockback_has_vanilla_direction_and_ground_lift_cap() {
    let mut state = grounded();
    state.vel = [0.3, 0.0, -0.4];
    apply_knockback(&mut state, 1.0, 3.0, 4.0);
    assert!((state.vel[0] + 0.45).abs() < 1e-9);
    assert!((state.vel[2] + 1.0).abs() < 1e-9);
    assert_eq!(state.vel[1], 0.4);
    let expected = state;
    apply_knockback(&mut state, f64::INFINITY, 3.0, 4.0);
    apply_knockback(&mut state, 1.0, 0.0, 0.0);
    assert_eq!(state, expected);
}

#[test]
fn nonfinite_values_and_invalid_shapes_fail_without_panicking() {
    let invalid = [f64::NAN, f64::INFINITY, f64::NEG_INFINITY];
    for value in invalid {
        let state = PlayerPhysicsState {
            pos: [value, 0.0, 0.0],
            ..grounded()
        };
        assert_eq!(
            step_player_physics(
                state,
                PlayerInputState::default(),
                SurfaceKind::Normal,
                &[],
                |_, _, _| Ok(FluidCell::default())
            ),
            Err(Error::InvalidArgument)
        );
        let state = PlayerPhysicsState {
            vel: [0.0, value, 0.0],
            ..grounded()
        };
        assert_eq!(
            step_player_physics(
                state,
                PlayerInputState::default(),
                SurfaceKind::Normal,
                &[],
                |_, _, _| Ok(FluidCell::default())
            ),
            Err(Error::InvalidArgument)
        );
    }
    for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let input = PlayerInputState {
            forward: value,
            ..PlayerInputState::default()
        };
        assert_eq!(
            step_player_physics(grounded(), input, SurfaceKind::Normal, &[], |_, _, _| Ok(
                FluidCell::default()
            )),
            Err(Error::InvalidArgument)
        );
        let input = PlayerInputState {
            yaw_deg: value,
            ..PlayerInputState::default()
        };
        assert_eq!(
            step_player_physics(grounded(), input, SurfaceKind::Normal, &[], |_, _, _| Ok(
                FluidCell::default()
            )),
            Err(Error::InvalidArgument)
        );
    }
    let input = PlayerInputState {
        forward: 200.0,
        ..PlayerInputState::default()
    };
    let normal = tick(
        grounded(),
        PlayerInputState {
            forward: 1.0,
            ..PlayerInputState::default()
        },
        SurfaceKind::Normal,
        &floor(),
    );
    assert_eq!(
        tick(grounded(), input, SurfaceKind::Normal, &floor())
            .state
            .pos,
        normal.state.pos
    );
    assert_eq!(
        step_player_physics(
            grounded(),
            PlayerInputState::default(),
            SurfaceKind::Normal,
            &[bounds([0.0; 3], [0.0; 3])],
            |_, _, _| Ok(FluidCell::default())
        ),
        Err(Error::InvalidArgument)
    );
}

// ---------------------------------------------------------------------------
// Vanilla 1.21.1 steady-state ground movement.
//
// `LivingEntity.travel` splits the per-tick ground response in two:
//
//   acceleration  a = getSpeed() * (0.21600002 / f³)   with the *raw* friction f
//   drag          g = f * 0.91                          applied after `move`
//
// so a tick advances the position by the pre-drag delta and stores
// `delta * g`. That recurses to the fixed point `u = a / (1 - f * 0.91)`, which on
// normal ground (f = 0.6, a = 0.1) is 0.2202643 blocks/tick, i.e. 4.405287 m/s.
// Cubing the drag instead of the friction made the old code 32.7% too fast
// (0.2923 blocks/tick, 5.845 m/s).
//
// The commonly quoted "vanilla walking is 4.317 m/s / 0.21585 blocks/tick" figure
// is exactly 0.98 of this value: it matches clients that smooth the movement input
// by 0.98 before the tick, which 1.21.1's `KeyboardInput`/`Input.tick` path does
// not do. The kernel models the entity side, so the parity target is the 0.22026
// fixed point above.
// ---------------------------------------------------------------------------

/// Vanilla ground drag for the default 0.6 friction.
const GROUND_DRAG: f64 = 0.6 * 0.91;

fn walk_input() -> PlayerInputState {
    PlayerInputState {
        forward: 1.0,
        ..PlayerInputState::default()
    }
}

/// Mean blocks travelled along +Z per tick once the acceleration ramp has settled.
fn steady_forward_speed(surface: SurfaceKind, input: PlayerInputState) -> f64 {
    const WARMUP: usize = 60;
    const SAMPLES: usize = 240;
    let ground = floor();
    let mut state = grounded();
    let mut travelled = 0.0;
    for index in 0..WARMUP + SAMPLES {
        let before = state.pos[2];
        state = tick(state, input, surface, &ground).state;
        if index >= WARMUP {
            travelled += state.pos[2] - before;
        }
    }
    travelled / SAMPLES as f64
}

#[test]
fn ground_walk_steady_state_matches_vanilla_1211() {
    let walk = steady_forward_speed(SurfaceKind::Normal, walk_input());
    let sprint = steady_forward_speed(
        SurfaceKind::Normal,
        PlayerInputState {
            sprint: true,
            ..walk_input()
        },
    );
    let walk_mps = walk * 20.0;
    let sprint_mps = sprint * 20.0;
    // Vanilla 1.21.1 `LivingEntity.aiStep` multiplies `xxa`/`zza` by `0.98F`:
    // walk = 0.98 * 0.1 / (1 - 0.546) = 0.2158590 blocks/tick (4.317 m/s),
    // sprint = 0.98 * 0.13 / (1 - 0.546) = 0.2806167 blocks/tick (5.612 m/s).
    assert!(
        (walk - 0.98 * 0.1 / (1.0 - GROUND_DRAG)).abs() < 1e-6,
        "walk per tick = {walk}"
    );
    assert!((walk - 0.215_859_0).abs() < 1e-6, "walk per tick = {walk}");
    assert!((walk_mps - 4.317_181).abs() < 1e-3, "walk = {walk_mps} m/s");
    assert!(
        (sprint - 0.98 * 0.13 / (1.0 - GROUND_DRAG)).abs() < 1e-6,
        "sprint per tick = {sprint}"
    );
    assert!((sprint_mps - 5.612_335).abs() < 1e-3, "sprint = {sprint_mps} m/s");
    // The drag-cubed regression walked 0.2923 blocks/tick; keep it extinct.
    assert!(walk < 0.23, "walk per tick regressed to {walk}");
}

#[test]
fn ice_and_blue_ice_keep_vanilla_slipperiness() {
    // Raw friction feeds the acceleration (scaled by `LivingEntity.aiStep`'s 0.98f),
    // and the following drag is f * 0.91 for the same raw f.
    for (surface, friction) in [
        (SurfaceKind::Normal, 0.6),
        (SurfaceKind::Ice, 0.98),
        (SurfaceKind::PackedIce, 0.98),
        (SurfaceKind::BlueIce, 0.989),
        (SurfaceKind::Slime, 0.8),
    ] {
        let speed = steady_forward_speed(surface, walk_input());
        let expected = 0.98 * 0.1 * (0.21600002 / (friction * friction * friction))
            / (1.0 - friction * 0.91);
        // Blue ice friction is 0.989, so the f32 multiply inside the kernel leaves
        // a ~1.5e-5 residue against the f64 closed form.
        assert!(
            (speed - expected).abs() < 1e-4,
            "{surface:?} per tick = {speed}, expected {expected}"
        );
    }
}

#[test]
fn soul_sand_and_honey_scale_velocity_after_the_move() {
    // `Entity.move` multiplies the horizontal delta by `Block.getSpeedFactor`
    // (0.4) after the collision sweep, so the displacement of the current tick is
    // only damped through the carried velocity, not by shrinking the input speed.
    for surface in [SurfaceKind::SoulSand, SurfaceKind::Honey] {
        let speed = steady_forward_speed(surface, walk_input());
        let expected = 0.98 * 0.1 / (1.0 - 0.4 * GROUND_DRAG);
        assert!(
            (speed - expected).abs() < 1e-6,
            "{surface:?} per tick = {speed}, expected {expected}"
        );
        assert!((speed - 0.125_383_8).abs() < 1e-6, "{surface:?} = {speed}");
    }
    // The two blocks differ only in jump factor and in honey's slide clamp.
    let honey = steady_forward_speed(SurfaceKind::Honey, walk_input());
    let soul_sand = steady_forward_speed(SurfaceKind::SoulSand, walk_input());
    assert!((honey - soul_sand).abs() < 1e-9, "{honey} vs {soul_sand}");
}

#[test]
fn honey_jump_uses_half_jump_factor_and_keeps_default_friction() {
    let honey = tick(
        grounded(),
        PlayerInputState {
            jump: true,
            ..PlayerInputState::default()
        },
        SurfaceKind::Honey,
        &floor(),
    )
    .state;
    // `getJumpPower` = 0.42 * Block.getJumpFactor() = 0.42 * 0.5.
    assert!((honey.pos[1] - 0.21).abs() < 1e-9, "jump = {}", honey.pos[1]);
    assert!((honey.vel[1] - (0.21 - 0.08) * 0.98).abs() < 1e-9);
    let normal = tick(
        grounded(),
        PlayerInputState {
            jump: true,
            ..PlayerInputState::default()
        },
        SurfaceKind::Normal,
        &floor(),
    )
    .state;
    assert!((normal.pos[1] - 0.42).abs() < 1e-9);
}

#[test]
fn slow_falling_caps_falling_gravity_to_a_hundredth() {
    let falling = PlayerPhysicsState {
        pos: [0.0, 50.0, 0.0],
        slow_falling: true,
        ..PlayerPhysicsState::default()
    };
    let capped = tick(falling, PlayerInputState::default(), SurfaceKind::Normal, &[]).state;
    // (0 - min(0.08, 0.01)) * 0.98
    assert!(
        (capped.vel[1] + 0.01 * 0.98).abs() < 1e-12,
        "vel = {}",
        capped.vel[1]
    );
    let uncapped = tick(
        PlayerPhysicsState {
            slow_falling: false,
            ..falling
        },
        PlayerInputState::default(),
        SurfaceKind::Normal,
        &[],
    )
    .state;
    assert!((uncapped.vel[1] + 0.08 * 0.98).abs() < 1e-12);
    // Rising motion is unaffected: the cap keys off `deltaMovement.y <= 0`.
    let rising = tick(
        PlayerPhysicsState {
            vel: [0.0, 0.1, 0.0],
            ..falling
        },
        PlayerInputState::default(),
        SurfaceKind::Normal,
        &[],
    )
    .state;
    assert!((rising.vel[1] - (0.1 - 0.08) * 0.98).abs() < 1e-12);
}

#[test]
fn powder_snow_and_sweet_berry_bush_scale_the_move_then_zero_velocity() {
    // `makeStuckInBlock` multipliers: the displacement shrinks per axis and the
    // stored velocity becomes zero before the tick's drag is applied.
    for (surface, expected) in [
        (SurfaceKind::PowderSnow, [0.9, 1.5, 0.9]),
        (SurfaceKind::SweetBerryBush, [0.8, 0.75, 0.8]),
    ] {
        let state = PlayerPhysicsState {
            pos: [0.0, 5.0, 0.0],
            vel: [0.5, -0.4, 0.5],
            fall_distance: 3.0,
            ..PlayerPhysicsState::default()
        };
        let moved = tick(state, PlayerInputState::default(), surface, &[]).state;
        for (axis, multiplier) in expected.iter().enumerate() {
            let expected_pos = state.pos[axis] + state.vel[axis] * multiplier;
            assert!(
                (moved.pos[axis] - expected_pos).abs() < 1e-12,
                "{surface:?} axis {axis}: {} != {expected_pos}",
                moved.pos[axis]
            );
        }
        assert_eq!(moved.vel[0], 0.0);
        assert_eq!(moved.vel[2], 0.0);
        assert!((moved.vel[1] + 0.08 * 0.98).abs() < 1e-12, "{}", moved.vel[1]);
        assert_eq!(moved.fall_distance, 0.0);
    }
}

#[test]
fn climbable_assigns_vanilla_vertical_velocity_on_horizontal_collision() {
    // Pressing into a ladder is what makes vanilla climb it: the collision assigns
    // 0.2 to the returned delta, which the following drag turns into 0.1176.
    let mut shapes = floor();
    shapes.push(bounds([0.3, -1.0, -5.0], [2.0, 3.0, 5.0]));
    let mut state = grounded();
    for _ in 0..5 {
        state = tick(
            state,
            PlayerInputState {
                strafe: 1.0,
                ..PlayerInputState::default()
            },
            SurfaceKind::Ladder,
            &shapes,
        )
        .state;
        assert!(
            (state.vel[1] - (0.2 - 0.08) * 0.98).abs() < 1e-9,
            "vel_y = {}",
            state.vel[1]
        );
    }
    // Without a wall there is no collision, so a still ladder player keeps sliding.
    let sliding = PlayerPhysicsState {
        pos: [0.0, 5.0, 0.0],
        vel: [0.0, -0.8, 0.0],
        ..PlayerPhysicsState::default()
    };
    let slide = tick(
        sliding,
        PlayerInputState::default(),
        SurfaceKind::Ladder,
        &[],
    )
    .state;
    assert!((slide.vel[1] + (0.15 + 0.08) * 0.98).abs() < 1e-9, "{}", slide.vel[1]);
}

#[test]
fn lava_splits_shallow_and_deep_drag_at_the_fluid_jump_threshold() {
    // `LivingEntity.getFluidJumpThreshold` is 0.4 for every moving pose (the
    // standing eye sits at 1.62), so lava shallower than that keeps the water-like
    // drag while deeper lava uses the heavier lava drag and gravity.
    let lava = |amount: u8| {
        move |_, y: i32, _| {
            Ok(FluidCell {
                kind: (y == 64).then_some(FluidKind::Lava),
                amount: if y == 64 { amount } else { 0 },
                ..FluidCell::default()
            })
        }
    };
    let submerged = |amount| {
        step_player_physics(
            PlayerPhysicsState {
                pos: [0.0, 64.0, 0.0],
                ..PlayerPhysicsState::default()
            },
            PlayerInputState::default(),
            SurfaceKind::Normal,
            &[],
            lava(amount),
        )
        .unwrap()
        .state
    };
    let deep = submerged(8);
    let shallow = submerged(2);
    assert!(deep.in_lava && shallow.in_lava);
    // Deep lava: `(0 - 0.08 / 4) * ...`; shallow: `(0 - 0.08 / 16)` under water drag.
    assert!(deep.vel[1] < shallow.vel[1], "{:?} {:?}", deep.vel, shallow.vel);
}

/// Water in exactly the listed block rows of every column. Horizontal
/// neighbours agree, so `FlowingFluid.getFlow` is zero and the fluid current
/// cannot move the player: only the travel branch under test changes the
/// velocity.
fn water_rows(rows: &'static [i32]) -> impl FnMut(i32, i32, i32) -> Result<FluidCell, Error> {
    move |_, y, _| {
        let wet = rows.contains(&y);
        Ok(FluidCell {
            kind: wet.then_some(FluidKind::Water),
            amount: if wet { 8 } else { 0 },
            ..FluidCell::default()
        })
    }
}

/// `Mth.sin` table value for 45 degrees: sin(45°) widened from the table's f32.
const LOOK_45: f64 = 0.707_106_769_084_930_4;

#[test]
fn crouched_diagonal_is_not_1414x_slow() {
    // `KeyboardInput.tick` multiplies the raw impulses by
    // `Attributes.SNEAKING_SPEED` (0.3) *before* `Entity.getInputVector`
    // normalizes, and a 0.3-length input stays under the `lengthSqr > 1` gate.
    // Vanilla's crouched diagonal therefore keeps the same per-axis speed as a
    // straight crouch and is 41.4 % longer. Scaling the speed after the
    // normalization instead made every crouched diagonal 41.4 % slow.
    let ground = floor();
    let straight = tick(
        grounded(),
        PlayerInputState {
            forward: 1.0,
            sneak: true,
            ..PlayerInputState::default()
        },
        SurfaceKind::Normal,
        &ground,
    )
    .state;
    let diagonal = tick(
        grounded(),
        PlayerInputState {
            forward: 1.0,
            strafe: 1.0,
            sneak: true,
            ..PlayerInputState::default()
        },
        SurfaceKind::Normal,
        &ground,
    )
    .state;
    // Yaw 0 faces +z, so the straight crouch is a pure z move and the diagonal
    // repeats that z component and adds an equal x component.
    assert!(
        (diagonal.vel[2] - straight.vel[2]).abs() < 1e-12,
        "diagonal z {} vs straight z {}",
        diagonal.vel[2],
        straight.vel[2]
    );
    assert!(
        diagonal.vel[0] > 0.0,
        "the diagonal needs a lateral component"
    );
    let ratio = diagonal.vel[0].hypot(diagonal.vel[2]) / straight.vel[2].abs();
    assert!(
        (ratio - 2.0f64.sqrt()).abs() < 1e-6,
        "crouched diagonal should be sqrt(2) longer, got {ratio}"
    );
    // The normalize-after-scaling variant would land on 1.0 here.
    assert!((ratio - 1.0).abs() > 0.3);
}

#[test]
fn swim_vertical_control_needs_fluid_above_or_a_jump() {
    // `Player.travel`'s swim branch steers only while the look vector points
    // down, the jump key is held, or the block 0.9 above the feet holds fluid.
    // Looking up out of open water has to keep the velocity so the player can
    // break the surface.
    let swim = |rows: &'static [i32], jump: bool| {
        step_player_physics(
            PlayerPhysicsState {
                pos: [0.0, 0.5, 0.0],
                swimming: true,
                ..PlayerPhysicsState::default()
            },
            PlayerInputState {
                jump,
                sprint: true,
                pitch_deg: -45.0,
                ..PlayerInputState::default()
            },
            SurfaceKind::Normal,
            &[],
            water_rows(rows),
        )
        .unwrap()
        .state
    };
    // Only row 0 is wet, so the gate block (floor(0.5 + 0.9) = 1) is air while
    // the feet still sit inside the source block's 8/9 height.
    // Swimming requires `sprint: true`, which suppresses the `-gravity / 16` sink.
    let gate_closed = swim(&[0], false);
    assert!(
        gate_closed.vel[1].abs() < 1e-9,
        "the swim blend must not fire without fluid above, got {}",
        gate_closed.vel[1]
    );
    // Fluid at the gate block lets the same look pull the velocity up.
    let gate_open = swim(&[0, 1], false);
    let expected = LOOK_45 * 0.06 * 0.8;
    assert!(
        (gate_open.vel[1] - expected).abs() < 1e-7,
        "expected {expected}, got {}",
        gate_open.vel[1]
    );
    // Holding jump opens the gate even with air above the feet.
    let jumping = swim(&[0], true);
    assert!(
        jumping.vel[1] > 0.02 && jumping.vel[1] > gate_closed.vel[1] + 0.02,
        "jump should open the swim gate, got {}",
        jumping.vel[1]
    );
}

#[test]
fn swim_dive_blends_harder_than_the_ascent() {
    // `Player.travel`: `d1 = look.y < -0.2 ? 0.085 : 0.06`.
    let step = |pitch| {
        step_player_physics(
            PlayerPhysicsState {
                pos: [0.0, 0.95, 0.0],
                swimming: true,
                ..PlayerPhysicsState::default()
            },
            PlayerInputState {
                sprint: true,
                pitch_deg: pitch,
                ..PlayerInputState::default()
            },
            SurfaceKind::Normal,
            &[],
            water_rows(&[0, 1]),
        )
        .unwrap()
        .state
    };
    // Positive pitch looks down, so `look.y` is negative and the dive blend is
    // 0.085; looking up uses 0.06. Both then take the 0.8 water drag (sprinting
    // suppresses the `-gravity / 16` sink term).
    let dive = step(45.0);
    let rise = step(-45.0);
    let expected_dive = (-LOOK_45 * 0.085) * 0.8;
    let expected_rise = (LOOK_45 * 0.06) * 0.8;
    assert!(
        (dive.vel[1] - expected_dive).abs() < 1e-7,
        "dive {}",
        dive.vel[1]
    );
    assert!(
        (rise.vel[1] - expected_rise).abs() < 1e-7,
        "rise {}",
        rise.vel[1]
    );
}

#[test]
fn depth_strider_and_dolphins_grace_blend_the_water_drag() {
    // `Attributes.WATER_MOVEMENT_EFFICIENCY` (a third per Depth Strider level)
    // fades both the 0.8 drag towards 0.54600006 and the 0.02 amount towards the
    // movement speed, halved while airborne; Dolphin's Grace overrides the drag
    // to 0.96. The kernel used to ignore both.
    let run = |efficiency: f32, grace: bool| {
        step_player_physics(
            PlayerPhysicsState {
                pos: [0.0, 0.95, 0.0],
                water_movement_efficiency: efficiency,
                dolphins_grace: grace,
                ..PlayerPhysicsState::default()
            },
            PlayerInputState {
                forward: 1.0,
                ..PlayerInputState::default()
            },
            SurfaceKind::Normal,
            &[],
            water_rows(&[0, 1]),
        )
        .unwrap()
        .state
    };
    let plain = run(0.0, false);
    let enchanted = run(1.0, false);
    let grace = run(1.0, true);
    assert!((plain.vel[2] - 0.98 * 0.02 * 0.8).abs() < 1e-7);
    // Airborne efficiency halves: 1.0 -> 0.5.
    let amount = 0.02 + (0.1 - 0.02) * 0.5;
    let drag = 0.8 + (0.54600006 - 0.8) * 0.5;
    assert!(
        (enchanted.vel[2] - 0.98 * amount * drag).abs() < 1e-6,
        "expected 0.98 * {amount} * {drag}, got {}",
        enchanted.vel[2]
    );
    assert!(
        (grace.vel[2] - 0.98 * amount * 0.96).abs() < 1e-6,
        "dolphins grace should drag 0.96, got {}",
        grace.vel[2]
    );
    assert!(enchanted.vel[2] > plain.vel[2] * 2.0);
}

#[test]
fn slow_falling_in_water_snaps_to_the_fluid_terminal_frame() {
    // `getFluidFallingAdjustedMovement` snaps the sink rate to -0.003 when it
    // lands within 0.003 of `gravity / 16`. Under Slow Falling the capped
    // gravity is 0.01, so a stationary swimmer snaps instead of drifting by
    // -0.000625.
    let swim = |slow_falling: bool, sprint: bool| {
        step_player_physics(
            PlayerPhysicsState {
                pos: [0.0, 0.95, 0.0],
                slow_falling,
                ..PlayerPhysicsState::default()
            },
            PlayerInputState {
                sprint,
                ..PlayerInputState::default()
            },
            SurfaceKind::Normal,
            &[],
            water_rows(&[0, 1]),
        )
        .unwrap()
        .state
    };
    let snapped = swim(true, false);
    assert!(
        (snapped.vel[1] + 0.003).abs() < 1e-12,
        "expected the -0.003 terminal frame, got {}",
        snapped.vel[1]
    );
    // Without the effect the sink term is the 0.005 probe itself, outside the band.
    let plain = swim(false, false);
    assert!((plain.vel[1] + 0.005).abs() < 1e-12);
    // Sprinting skips the whole adjustment.
    let sprinting = swim(true, true);
    assert_eq!(sprinting.vel[1], 0.0);
}

#[test]
fn blocked_swim_with_clearance_climbs_out_at_three_tenths() {
    // `LivingEntity.travel`'s fluid branches: after a blocked horizontal move,
    // a box shifted 0.6 up that is collision free snaps the vertical velocity to
    // 0.3 so the player climbs out of the water instead of sticking to the wall.
    let wall = [bounds([0.4, 0.0, -2.0], [3.0, 2.0, 2.0])];
    let swum = |shapes: &[Aabb]| {
        step_player_physics(
            PlayerPhysicsState {
                pos: [0.0, 0.0, 0.0],
                vel: [0.2, 0.0, 0.0],
                ..PlayerPhysicsState::default()
            },
            PlayerInputState::default(),
            SurfaceKind::Normal,
            shapes,
            water_rows(&[0, 1]),
        )
        .unwrap()
    };
    let open = swum(&wall);
    assert!(open.collided_horizontal, "the wall must block the swim");
    // The lift is the widened `0.3F` float, not the double 0.3.
    assert!(
        (open.state.vel[1] - f64::from(0.3f32)).abs() < 1e-12,
        "expected the 0.3 climb-out, got {}",
        open.state.vel[1]
    );
    // A ceiling inside the 0.6 probe leaves no clearance, so nothing snaps.
    let mut capped = wall.to_vec();
    capped.push(bounds([-3.0, 2.0, -3.0], [3.0, 3.0, 3.0]));
    let blocked = swum(&capped);
    assert!(blocked.collided_horizontal);
    assert!(
        (blocked.state.vel[1] + 0.005).abs() < 1e-12,
        "no clearance means no climb-out, got {}",
        blocked.state.vel[1]
    );
}

#[test]
fn gliding_steps_up_onto_a_slab() {
    // `Entity.collide` gates the step-up on `maxUpStep() > 0` — the player's
    // STEP_HEIGHT attribute — and has no fall-flying exemption, so a descending
    // glide steps onto a slab like a walk does. The kernel passed a zero step
    // height while gliding, which stopped elytra flight dead against any lip.
    let mut shapes = floor();
    shapes.push(bounds([1.0, 0.0, -1.0], [10.0, 0.5, 1.0]));
    // One tick of glide reaches the slab lip while the descent is still blocked
    // by the floor, so the state is gliding for the whole sweep: the step-up
    // gate, not a cleared elytra flag, is what this pins.
    let mut state = PlayerPhysicsState {
        pos: [0.5, 0.0, 0.0],
        vel: [0.3, -0.02, 0.0],
        elytra_flying: true,
        ..PlayerPhysicsState::default()
    };
    let mut stepped = false;
    for _ in 0..20 {
        let outcome = tick(
            state,
            PlayerInputState {
                yaw_deg: -90.0,
                ..PlayerInputState::default()
            },
            SurfaceKind::Normal,
            &shapes,
        );
        stepped |= outcome.stepped_up;
        state = outcome.state;
        if state.pos[1] > 0.4 {
            break;
        }
    }
    assert!(stepped, "gliding never stepped up onto the slab");
    assert!(
        (state.pos[1] - 0.5).abs() < 1e-6,
        "expected the slab top, got {}",
        state.pos[1]
    );
}

/// `Entity.getInputVector` is the only owner of the forward/strafe -> world
/// rotation: `xxa` is left-positive, `zza` walks toward the crosshair, and the
/// vanilla yaw turns the pair (yaw 0 faces `+Z`, yaw increases to the right).
/// A sign flip here reverses every movement path that funnels through it.
#[test]
fn input_vector_uses_vanilla_strafe_sign_and_yaw_sense() {
    let near = |actual: [f64; 3], expected: [f64; 3]| {
        (0..3).all(|axis| (actual[axis] - expected[axis]).abs() < 1e-6)
    };
    // Walk: yaw 0 -> +Z, 90 -> -X, 180 -> -Z, 270 -> +X.
    for (yaw, expected) in [
        (0.0, [0.0, 0.0, 1.0]),
        (90.0, [-1.0, 0.0, 0.0]),
        (180.0, [0.0, 0.0, -1.0]),
        (270.0, [1.0, 0.0, 0.0]),
    ] {
        let walked = relative_input(0.0, 1.0, 1.0, yaw);
        assert!(
            near(walked, expected),
            "forward at yaw {yaw} must walk {expected:?}, got {walked:?}"
        );
    }
    // Left-positive strafe: the left key is the camera's left at every yaw.
    for (yaw, expected) in [
        (0.0, [1.0, 0.0, 0.0]),
        (90.0, [0.0, 0.0, 1.0]),
        (180.0, [-1.0, 0.0, 0.0]),
        (270.0, [0.0, 0.0, -1.0]),
    ] {
        let strafed = relative_input(1.0, 0.0, 1.0, yaw);
        assert!(
            near(strafed, expected),
            "left strafe at yaw {yaw} must move {expected:?}, got {strafed:?}"
        );
        let mirrored = relative_input(-1.0, 0.0, 1.0, yaw);
        assert!(
            near(mirrored, [-expected[0], 0.0, -expected[2]]),
            "right strafe at yaw {yaw} must mirror the left axis, got {mirrored:?}"
        );
    }
    // A positive yaw turns the walk vector toward -X: yaw increases to the
    // right, so a negated or left-hand-rule yaw would land at +X here.
    let turned = relative_input(0.0, 1.0, 1.0, 10.0);
    assert!(turned[0] < -0.17 && turned[2] > 0.98, "yaw sense: {turned:?}");
    // Diagonals normalize before the scale, so a crouch diagonal keeps the
    // full `amount` length instead of the `sqrt(2)` overshoot.
    let diagonal = relative_input(1.0, 1.0, 0.1, 0.0);
    let length = diagonal[0].hypot(diagonal[2]);
    assert!(
        (length - 0.1).abs() < 1e-6,
        "diagonal must normalize to amount, got {length}"
    );
    // An empty input is exactly zero instead of a NaN direction.
    assert_eq!(relative_input(0.0, 0.0, 0.1, 42.0), [0.0; 3]);
}
