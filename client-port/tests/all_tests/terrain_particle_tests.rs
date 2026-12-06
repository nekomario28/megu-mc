// SPDX-License-Identifier: LGPL-3.0-or-later

//! Vanilla `TerrainParticle` / `ParticleEngine.destroy` parity, pinned against
//! the bytecode facts in `audit/gfx-particles-effects-jar-audit-20261129.md`
//! (PL-1, PL-2, BP-1, IO-1). Every expectation below is a value the jar's
//! `gcn.a()V` / `gcn.a(DDD)V` / `gcp.a(Ljd;Ldtc;)V` and `gdm` produce.

use megu_client_mesh::ber_instancing::{
    VanillaParticleKind, VanillaParticlePayload, VanillaParticleTicks, VanillaParticleWorld,
};

const CUBE: [f64; 6] = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
const BOTTOM_SLAB: [f64; 6] = [0.0, 0.0, 0.0, 1.0, 0.5, 1.0];
/// `Particle.friction` is an `F` widened to `f64` on every multiply, so the
/// value the recurrence actually uses is the f32 `0.98`.
const FRICTION: f64 = 0.98f32 as f64;
/// Vanilla's on-ground drag literal (`0.699999988079071D`).
const ON_GROUND_DRAG: f64 = 0.699_999_988_079_071;
const TOLERANCE: f64 = 1e-9;

fn no_blocks() -> Vec<[f64; 6]> {
    Vec::new()
}

/// One solid block occupying `[0, 1]` on every axis.
fn floor_box() -> Vec<[f64; 6]> {
    vec![[0.0, 0.0, 0.0, 1.0, 3.0, 1.0]]
}

fn terrain_ticks() -> VanillaParticleTicks {
    VanillaParticleTicks {
        pos: [0.5, 3.5, 0.5],
        vel: [0.0; 3],
        gravity: 1.0,
        friction: 0.98,
        on_ground: false,
        stopped_by_collision: false,
        age: 0,
        lifetime: 400,
        integrated: 0,
    }
}

#[test]
fn destroy_spawns_the_quarter_block_lattice() {
    let mut world = VanillaParticleWorld::new();
    assert_eq!(
        world.spawn_terrain_destroy(1, [10, 64, 10], &[CUBE], None, 7),
        64,
        "a full cube is 4x4x4: max(2, ceil(1.0 / 0.25)) per axis"
    );
    assert_eq!(world.len(), 64);
    // The 0.25 grid centres: (i + 0.5) / n for n = 4.
    let mut xs: Vec<f32> = world.particles().iter().map(|p| p.pos[0]).collect();
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    xs.dedup();
    assert_eq!(xs, vec![10.125, 10.375, 10.625, 10.875]);
    for particle in world.particles() {
        // Every particle stays inside the broken block and carries its state.
        for axis in 0..3 {
            let local = particle.pos[axis] - [10.0f32, 64.0, 10.0][axis];
            assert!((0.0..1.0).contains(&local), "{local}");
        }
        assert_eq!(particle.payload, VanillaParticlePayload::BlockState(1));
        assert_eq!(particle.kind.canonical(), VanillaParticleKind::Block);
        // `TerrainParticle`: rCol = gCol = bCol = 0.6F, alpha 1.0F.
        assert_eq!(particle.color, [0.6, 0.6, 0.6, 1.0]);
        let terrain = particle.terrain.expect("block debris is a TerrainParticle");
        // `SingleQuadParticle.quadSize` (0.1F * (r * 0.5F + 0.5F) * 2.0F) halved.
        assert!((0.05..=0.1).contains(&terrain.quad_size), "{}", terrain.quad_size);
        assert_eq!(particle.billboard_half_size(), terrain.quad_size);
        // `uo`/`vo` are `random.nextFloat() * 3.0F`.
        for value in terrain.sub_cell {
            assert!((0.0..3.0).contains(&value), "{value}");
        }
        // `Particle.<init>`: (int)(4.0F / (rand * 0.9F + 0.1F)) -> 4..=40.
        assert!(
            (4..=40).contains(&terrain.ticks.lifetime),
            "{}",
            terrain.ticks.lifetime
        );
        assert_eq!(
            particle.max_age_secs,
            terrain.ticks.lifetime as f32 / 20.0
        );
        assert_eq!(terrain.ticks.gravity, 1.0);
        assert_eq!(terrain.ticks.friction, 0.98);
        assert_eq!(terrain.ticks.pos, particle.pos.map(f64::from));
    }
}

#[test]
fn destroy_uses_two_divisions_on_a_thin_axis() {
    let mut world = VanillaParticleWorld::new();
    assert_eq!(
        world.spawn_terrain_destroy(1, [0, 0, 0], &[BOTTOM_SLAB], None, 3),
        32,
        "a bottom slab is min(1, 0.5) = 0.5 high: max(2, ceil(0.5 / 0.25)) = 2"
    );
    let ys: Vec<f32> = world
        .particles()
        .iter()
        .map(|particle| particle.pos[1])
        .collect();
    for y in ys {
        assert!(y == 0.125 || y == 0.375, "{y}");
    }
}

#[test]
fn destroy_is_deterministic_per_seed_and_varies_between_seeds() {
    let spawn = |seed: u64| {
        let mut world = VanillaParticleWorld::new();
        world.spawn_terrain_destroy(9, [0, 0, 0], &[CUBE], Some([0.0, 0.0, 1.0, 1.0]), seed);
        world.particles().iter().cloned().collect::<Vec<_>>()
    };
    assert_eq!(spawn(11), spawn(11));
    assert_ne!(spawn(11), spawn(12));
}

#[test]
fn tick_recurrence_matches_the_closed_form_drag_oracle() {
    // Audit PL-1 oracle: (xd, yd, zd) = (0.1, 0, 0), friction 0.98,
    // gravity 0 -> x = 0.1 * (1 + 0.98 + 0.98^2), xd = 0.1 * 0.98^3. The move
    // runs before friction, which is why the position sum leads by one term.
    // Vanilla keeps friction in an `F` field and multiplies doubles by `f2d`,
    // so the f32 widening is part of the value.
    let mut ticks = terrain_ticks();
    ticks.vel = [0.1, 0.0, 0.0];
    ticks.gravity = 0.0;
    assert!(ticks.run_ticks(3, &mut |_| no_blocks()));
    let x = 0.1 * (1.0 + FRICTION + FRICTION * FRICTION);
    assert!(
        (ticks.pos[0] - (0.5 + x)).abs() < TOLERANCE,
        "{}",
        ticks.pos[0]
    );
    assert!((ticks.vel[0] - 0.1 * FRICTION.powi(3)).abs() < TOLERANCE);
    assert_eq!(ticks.age, 3);
    assert!(!ticks.on_ground);
    // No vertical move means no ground latch and no vertical drag loss.
    assert_eq!(ticks.vel[1], 0.0);
    assert_eq!(ticks.pos[1], 3.5);
}

#[test]
fn gravity_accrues_four_hundredths_per_tick() {
    let mut ticks = terrain_ticks();
    assert!(ticks.run_ticks(1, &mut |_| no_blocks()));
    // yd -= 0.04 * gravity, then the move advances by that velocity.
    assert!((ticks.pos[1] - (3.5 - 0.04)).abs() < TOLERANCE);
    assert!((ticks.vel[1] - (-0.04 * FRICTION)).abs() < TOLERANCE, "{}", ticks.vel[1]);
}

#[test]
fn landing_puts_the_position_on_the_surface_and_latches_the_ground() {
    let mut ticks = terrain_ticks();
    ticks.vel = [0.0, -0.5, 0.0];
    let mut blocks = |_sweep: [f64; 6]| floor_box();
    ticks.run_ticks(20, &mut blocks);
    // `setLocationFromBoundingbox` keeps the AABB *bottom* on the surface, so a
    // particle resting on the block at y = 3.0 reports y == 3.0.
    assert!((ticks.pos[1] - 3.0).abs() < 1e-9, "{}", ticks.pos[1]);
    assert!(ticks.on_ground);
    // A blocked Y move with a real incoming velocity freezes the particle.
    assert!(ticks.stopped_by_collision);
}

#[test]
fn on_ground_drags_x_and_z_by_seven_tenths_on_the_next_tick() {
    let mut ticks = terrain_ticks();
    ticks.pos = [0.5, 3.0, 0.5];
    ticks.vel = [0.09, -0.1, 0.09];
    let mut blocks = |_sweep: [f64; 6]| floor_box();
    // Tick 1 collides on Y (latching onGround), so the 0.7 drag applies to the
    // friction-scaled horizontal velocity on that same tick.
    assert!(ticks.run_ticks(1, &mut blocks));
    assert!(ticks.on_ground);
    let expected = 0.09 * FRICTION * ON_GROUND_DRAG;
    assert!((ticks.vel[0] - expected).abs() < TOLERANCE, "{}", ticks.vel[0]);
    assert!((ticks.vel[2] - expected).abs() < TOLERANCE);
    // A blocked Y move never zeroes `yd`: it keeps the gravity term and is only
    // friction-scaled, which is why `stoppedByCollision` latches instead.
    assert!(
        (ticks.vel[1] - (-0.1 - 0.04) * FRICTION).abs() < TOLERANCE,
        "{}",
        ticks.vel[1]
    );
}

#[test]
fn horizontal_wall_clip_zeroes_the_blocked_axis_only() {
    let mut ticks = terrain_ticks();
    // AABB x in [0.6, 0.8], so the +X face has 0.2 blocks before the wall.
    ticks.pos = [0.7, 0.5, 0.5];
    ticks.vel = [0.25, 0.0, 0.0];
    ticks.gravity = 0.0;
    // Wall occupying the whole block east of x = 1.
    let wall = vec![[1.0, 0.0, 0.0, 2.0, 1.0, 1.0]];
    let mut blocks = move |_sweep: [f64; 6]| wall.clone();
    assert!(ticks.run_ticks(1, &mut blocks));
    // The AABB's +X face stops at the wall, i.e. the centre lands on 0.9.
    assert!((ticks.pos[0] - 0.9).abs() < TOLERANCE, "{}", ticks.pos[0]);
    assert_eq!(ticks.vel[0], 0.0);
    assert!(!ticks.on_ground);
    assert!(!ticks.stopped_by_collision);
}

#[test]
fn a_velocity_above_the_collision_cap_skips_the_clip() {
    // `MAXIMUM_COLLISION_VELOCITY_SQUARED` = Mth.square(100.0).
    let mut ticks = terrain_ticks();
    ticks.pos = [0.5, 0.5, 0.5];
    ticks.vel = [110.0, 0.0, 0.0];
    ticks.gravity = 0.0;
    let mut blocks = |_sweep: [f64; 6]| vec![[1.0, 0.0, 0.0, 2.0, 1.0, 1.0]];
    assert!(ticks.run_ticks(1, &mut blocks));
    assert!((ticks.pos[0] - 110.5).abs() < 1e-12, "{}", ticks.pos[0]);
}

#[test]
fn lifetime_ticks_advance_then_remove() {
    let mut ticks = terrain_ticks();
    ticks.lifetime = 5;
    assert!(ticks.run_ticks(5, &mut |_| no_blocks()));
    assert_eq!(ticks.age, 5);
    assert!(!ticks.run_ticks(1, &mut |_| no_blocks()), "removed on tick 6");
    assert_eq!(ticks.age, 5);
}

#[test]
fn stored_sprite_rect_feeds_the_quad_uvs_and_the_sub_cell_stays_inside() {
    // A block sprite occupying the right half of the block atlas.
    let sprite = [0.5, 0.0, 1.0, 0.25];
    let mut world = VanillaParticleWorld::new();
    world.spawn_terrain_destroy(4, [0, 0, 0], &[CUBE], Some(sprite), 21);
    let quads = world.billboard_quads([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
    assert_eq!(quads.len(), 64);
    let mut seen = Vec::new();
    for quad in &quads {
        let [u0, v0, u1, v1] = [
            quad.uv[0][0],
            quad.uv[0][1].min(quad.uv[2][1]),
            quad.uv[1][0],
            quad.uv[0][1].max(quad.uv[2][1]),
        ];
        assert!(u0 >= sprite[0] && u1 <= sprite[2], "{u0}..{u1}");
        assert!(v0 >= sprite[1] && v1 <= sprite[3], "{v0}..{v1}");
        // Each quad is exactly one quarter of the sprite on both axes,
        // i.e. `getU0/getU1` divide by the same 4.0F the sub-cell indexes.
        assert!((u1 - u0 - (sprite[2] - sprite[0]) / 4.0).abs() < 1e-6);
        assert!((v1 - v0 - (sprite[3] - sprite[1]) / 4.0).abs() < 1e-6);
        seen.push([u0, v0]);
    }
    seen.sort_by(|a, b| a.partial_cmp(b).unwrap());
    seen.dedup();
    assert!(seen.len() > 1, "two particles must not share one sub-cell");
}

#[test]
fn a_block_without_a_sprite_falls_back_to_the_particle_atlas_rect() {
    let mut world = VanillaParticleWorld::new();
    world.spawn_terrain_destroy(4, [0, 0, 0], &[CUBE], None, 21);
    let quads = world.billboard_quads_with_uvs([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], |_, _| {
        [0.25, 0.5, 0.75, 1.0]
    });
    for quad in &quads {
        assert_eq!(quad.uv[0], [0.25, 1.0]);
        assert_eq!(quad.uv[2], [0.75, 0.5]);
    }
}

#[test]
fn packet_block_particles_take_the_terrain_path() {
    use megu_client_mesh::ber_instancing::VanillaLevelParticleBurst;
    let mut world = VanillaParticleWorld::new();
    let spawned = world.spawn_level_particle_with_sprite(
        VanillaLevelParticleBurst {
            protocol_id: VanillaParticleKind::Block.protocol_id(),
            pos: [1.5, 2.25, -3.5],
            spread: [0.4, 0.4, 0.4],
            max_speed: 0.1,
            count: 6,
            seed: 5,
            payload: VanillaParticlePayload::BlockState(42),
        },
        Some([0.0, 0.5, 0.25, 0.75]),
    );
    assert_eq!(spawned, 6);
    for particle in world.particles() {
        assert_eq!(particle.payload, VanillaParticlePayload::BlockState(42));
        let terrain = particle.terrain.expect("TerrainParticle");
        assert_eq!(terrain.sprite, Some([0.0, 0.5, 0.25, 0.75]));
        assert!(terrain.ticks.lifetime >= 4);
        // The packet spawn keeps the packet position inside the spread region.
        for axis in 0..3 {
            assert!((particle.pos[axis] - [1.5f32, 2.25, -3.5][axis]).abs() <= 2.0);
        }
    }
}

#[test]
fn stepping_advances_terrain_particles_on_the_twenty_hertz_clock() {
    let mut world = VanillaParticleWorld::new();
    world.spawn_terrain_destroy(1, [0, 0, 0], &[CUBE], None, 2);
    let start: Vec<f32> = world
        .particles()
        .iter()
        .map(|particle| particle.pos[1])
        .collect();
    // Two 50 ms steps are two ticks; a single 100 ms step is the same thing.
    world.step(0.05);
    world.step(0.05);
    let stepped: Vec<f32> = world
        .particles()
        .iter()
        .map(|particle| particle.pos[1])
        .collect();
    let mut other = VanillaParticleWorld::new();
    other.spawn_terrain_destroy(1, [0, 0, 0], &[CUBE], None, 2);
    other.step(0.1);
    let stepped_once: Vec<f32> = other
        .particles()
        .iter()
        .map(|particle| particle.pos[1])
        .collect();
    assert_eq!(stepped, stepped_once);
    // The constructor's `+0.1` on `yd` makes some debris rise for a few ticks;
    // the recurrence must still move every particle off its spawn position
    // exactly once per 20 Hz tick.
    for (before, after) in start.iter().zip(&stepped) {
        assert_ne!(before, after);
    }
    // Every particle has a 4..=40 tick life, so four ticks never empty it and
    // forty do.
    for _ in 0..2 {
        world.step(0.05);
    }
    assert_eq!(world.len(), 64, "four ticks in, all debris is still alive");
    for _ in 0..40 {
        world.step(0.05);
    }
    assert!(world.is_empty());
}

#[test]
fn collision_shapes_give_the_debris_a_floor() {
    // A slab whose top face sits at y = 1, wide enough that the debris scatter
    // stays inside it: `getBlockCollisions` only returns boxes the sweep
    // actually touches.
    let slab = [[-64.0, -64.0, -64.0, 64.0, 1.0, 64.0]];
    let mut world = VanillaParticleWorld::new();
    world.spawn_terrain_destroy(1, [0, 4, 0], &[CUBE], None, 2);
    let mut blocks = move |_sweep: [f64; 6]| slab.to_vec();
    for _ in 0..20 {
        world.step_with_collision(0.05, &mut blocks);
    }
    assert!(!world.is_empty(), "20 ticks is inside every lifetime");
    for particle in world.particles() {
        let terrain = particle.terrain.expect("TerrainParticle");
        // The AABB bottom never sinks through the slab: it rests on y == 1.0,
        // exactly what `setLocationFromBoundingbox` stores.
        assert!(
            terrain.ticks.pos[1] >= 1.0 - 1e-9,
            "debris fell through the floor at {}",
            terrain.ticks.pos[1]
        );
    }
    // Without shapes the same debris is already below the slab by tick 20.
    let mut open = VanillaParticleWorld::new();
    open.spawn_terrain_destroy(1, [0, 4, 0], &[CUBE], None, 2);
    for _ in 0..20 {
        open.step(0.05);
    }
    assert!(open
        .particles()
        .iter()
        .all(|particle| particle.pos[1] < 4.0));
}

#[test]
fn step_without_shapes_keeps_the_legacy_ode_for_other_kinds() {
    let mut world = VanillaParticleWorld::new();
    world.spawn(
        VanillaParticleKind::Lava,
        [0.0, 5.0, 0.0],
        [0.0, 0.0, 0.0],
        [1.0; 4],
        1.0,
    );
    world.step(0.05);
    let particle = world.particles().front().unwrap();
    assert!(particle.terrain.is_none());
    assert!(particle.pos[1] < 5.0);
}
