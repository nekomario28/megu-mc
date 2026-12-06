// SPDX-License-Identifier: LGPL-3.0-or-later

//! Vanilla firework visual parity: `FireworkParticles.Starter` / `$SparkParticle`
//! / `$OverlayParticle` from the pinned 1.21.1 client jar (`gbx$e`, `gbx$c`,
//! `gbx$b`), plus `ClientLevel.createFireworks` (`fzf`) and the rocket's own
//! trail (`cnk`).
//!
//! Every number below is either a literal read out of the jar's bytecode or a
//! count the jar's loops produce. The shape table is *not* re-derived here —
//! this file builds the same table the generated artifact carries, so the
//! assertions exercise the production path
//! (`VanillaParticleWorld::spawn_firework_starter` → `step`).

use megu_client_mesh::ber_instancing::{
    VanillaParticleKind, VanillaParticlePayload, VanillaParticleWorld, MAX_VANILLA_PARTICLES,
};
use megu_client_mesh::firework_particles::{
    FireworkCue, FireworkExplosion, FireworkFacts, FireworkFlashSpawn, FireworkRng,
    FireworkRuntime, FireworkShape, FireworkShapeSpawn, FireworkSpawn, FireworkSparkSpawn,
    FireworkStarter, SPARK_LIFETIME_BASE_TICKS, SPARK_LIFETIME_JITTER_TICKS,
    SPARK_QUAD_SIZE_SCALE, TWINKLE_DELAY_TICKS, VanillaFireworkSpark, VanillaFireworkState,
};

/// `FireworkExplosion$Shape` ids (`cxl$a.<clinit>`), serialized names, and the
/// `Starter.tick` case arguments for each one. The coordinates are the two
/// `double[][]` static tables `Starter.<clinit>` builds.
fn facts() -> FireworkFacts {
    FireworkFacts::new(vec![
        FireworkShape {
            id: 0,
            name: "small_ball".into(),
            spawn: FireworkShapeSpawn::Ball {
                radius: 0.25,
                steps: 2,
            },
        },
        FireworkShape {
            id: 1,
            name: "large_ball".into(),
            spawn: FireworkShapeSpawn::Ball {
                radius: 0.5,
                steps: 4,
            },
        },
        FireworkShape {
            id: 2,
            name: "star".into(),
            spawn: FireworkShapeSpawn::Shape {
                scale: 0.5,
                mirror: false,
                coords: vec![
                    [0.0, 1.0],
                    [0.3455, 0.309],
                    [0.9511, 0.309],
                    [0.379_591_836_734_693_9, -0.126_530_612_244_897_95],
                    [0.612_244_897_959_183_7, -0.804_081_632_653_061_2],
                    [0.0, -0.359_183_673_469_387_73],
                ],
            },
        },
        FireworkShape {
            id: 3,
            name: "creeper".into(),
            spawn: FireworkShapeSpawn::Shape {
                scale: 0.5,
                mirror: true,
                coords: vec![
                    [0.0, 0.2],
                    [0.2, 0.2],
                    [0.2, 0.6],
                    [0.6, 0.6],
                    [0.6, 0.2],
                    [0.2, 0.2],
                    [0.2, 0.0],
                    [0.4, 0.0],
                    [0.4, -0.6],
                    [0.2, -0.6],
                    [0.2, -0.4],
                    [0.0, -0.4],
                ],
            },
        },
        FireworkShape {
            id: 4,
            name: "burst".into(),
            spawn: FireworkShapeSpawn::Burst,
        },
    ])
    .expect("the vanilla shape table is valid")
}

fn explosion(shape: i32, trail: bool, flicker: bool) -> FireworkExplosion {
    FireworkExplosion {
        shape,
        // `0xFF0000`: red, so the packed-colour boundary is visible in the
        // spark tint.
        colors: vec![0x00ff_0000],
        fade_colors: Vec::new(),
        trail,
        flicker,
    }
}

fn starter(explosions: Vec<FireworkExplosion>) -> FireworkStarter {
    FireworkStarter::new([0.5, 64.0, 0.5], [0.0, 0.4, 0.0], explosions, 0x1234_5678)
        .expect("a non-empty explosion list builds a starter")
}

fn run(starter: &mut FireworkStarter, ticks: u32) -> FireworkSpawn {
    let mut out = FireworkSpawn::default();
    starter.tick(&facts(), ticks, &mut out);
    out
}

#[test]
fn starter_lifetime_is_two_ticks_per_explosion_minus_one() {
    // `gbx$e.<init>`: `this.t = explosions.size() * 2 - 1`, plus 15 when any
    // explosion twinkles (`G = true; t += 15; break`).
    assert_eq!(starter(vec![explosion(0, false, false)]).lifetime_ticks(), 1);
    assert_eq!(
        starter(vec![explosion(0, false, false), explosion(4, false, false)]).lifetime_ticks(),
        3
    );
    assert_eq!(
        starter(vec![
            explosion(0, false, false),
            explosion(1, true, true),
            explosion(2, false, false),
        ])
        .lifetime_ticks(),
        5 + TWINKLE_DELAY_TICKS
    );
}

#[test]
fn an_empty_explosion_list_is_not_a_starter() {
    // `throw new IllegalArgumentException("Cannot create firework starter with
    // no explosions")` — the caller's cloud branch owns that case.
    assert!(FireworkStarter::new([0.0; 3], [0.0; 3], Vec::new(), 1).is_none());
}

#[test]
fn blast_and_twinkle_cues_land_on_the_vanilla_ticks() {
    let mut rocket = starter(vec![explosion(4, false, true)]);
    let lifetime = rocket.lifetime_ticks();
    let mut out = FireworkSpawn::default();
    rocket.tick(
        &facts(),
        u32::try_from(lifetime + 1).expect("small"),
        &mut out,
    );
    // One blast on `life == 0`, one twinkle on the tick the starter removes
    // itself, and nothing else.
    let blasts = out
        .cues
        .iter()
        .filter(|cue| matches!(cue, FireworkCue::Blast { .. }))
        .count();
    let twinkles = out
        .cues
        .iter()
        .filter(|cue| matches!(cue, FireworkCue::Twinkle { .. }))
        .count();
    assert_eq!((blasts, twinkles), (1, 1));
    assert!(rocket.is_finished());

    // No twinkling explosion means no twinkle cue at all.
    let mut quiet = starter(vec![explosion(4, false, false)]);
    let quiet_lifetime = quiet.lifetime_ticks();
    let mut quiet_out = FireworkSpawn::default();
    quiet.tick(
        &facts(),
        u32::try_from(quiet_lifetime + 1).expect("small"),
        &mut quiet_out,
    );
    assert!(!quiet_out
        .cues
        .iter()
        .any(|cue| matches!(cue, FireworkCue::Twinkle { .. })));
}

#[test]
fn a_blast_is_large_for_three_explosions_or_any_large_ball() {
    fn large(out: &FireworkSpawn) -> bool {
        out.cues
            .iter()
            .any(|cue| matches!(cue, FireworkCue::Blast { big: true, .. }))
    }

    // `explosions.size() >= 3`.
    let mut three = starter(vec![
        explosion(0, false, false),
        explosion(0, false, false),
        explosion(0, false, false),
    ]);
    assert!(large(&run(&mut three, 1)));

    // One `LARGE_BALL` is enough on its own.
    let mut one_large = starter(vec![explosion(1, false, false)]);
    assert!(large(&run(&mut one_large, 1)));

    let mut small = starter(vec![explosion(0, false, false)]);
    assert!(!large(&run(&mut small, 1)));
}

#[test]
fn shape_spark_counts_follow_the_vanilla_loops() {
    // `createParticleShape`: one spark on the first point, then three rotated
    // copies of `(points - 1)` segments sampled at 0.25/0.5/0.75/1.0 and
    // mirrored on both sides.
    let mut star = starter(vec![explosion(2, false, false)]);
    assert_eq!(run(&mut star, 1).sparks.len(), 1 + 3 * 5 * 4 * 2);

    let mut creeper = starter(vec![explosion(3, false, false)]);
    assert_eq!(run(&mut creeper, 1).sparks.len(), 1 + 3 * 11 * 4 * 2);

    // `createParticleBurst`: 70 sparks.
    let mut burst = starter(vec![explosion(4, false, false)]);
    assert_eq!(run(&mut burst, 1).sparks.len(), 70);

    // `createParticleBall` walks a *shell*: an interior `(i, j)` lane jumps the
    // inner axis by `2 * steps`, so `steps = 2` tops out at 98 sparks and
    // `steps = 4` at 386. A `nextGaussian()` speed divisor can put a spark at a
    // zero or negative speed near the centre and vanilla's `createParticle`
    // does not test for it, so the count is an upper bound here.
    let mut small_ball = starter(vec![explosion(0, false, false)]);
    let small_ball_count = run(&mut small_ball, 1).sparks.len();
    assert!(
        (90..=98).contains(&small_ball_count),
        "small_ball emitted {small_ball_count}"
    );

    let mut large_ball = starter(vec![explosion(1, false, false)]);
    let large_ball_count = run(&mut large_ball, 1).sparks.len();
    assert!(
        (378..=386).contains(&large_ball_count),
        "large_ball emitted {large_ball_count}"
    );
    assert!(large_ball_count < MAX_VANILLA_PARTICLES);
}

#[test]
fn each_explosion_fires_on_its_own_even_tick_with_a_centre_flash() {
    let mut rocket = starter(vec![explosion(4, false, false), explosion(4, false, false)]);
    let out = run(&mut rocket, 4);
    // `life % 2 == 0 && life / 2 < size`: explosions at life 0 and 2 only.
    assert_eq!(out.flashes.len(), 2);
    assert_eq!(out.sparks.len(), 140);
    for flash in out.flashes {
        // The flash takes the explosion's *first* colour (`colors.getInt(0)`).
        assert_eq!(flash.color, [1.0, 0.0, 0.0]);
        assert_eq!(flash.pos, [0.5, 64.0, 0.5]);
    }
}

#[test]
fn an_explosion_without_colours_uses_the_white_firework_colour() {
    let mut rocket = starter(vec![FireworkExplosion {
        shape: 4,
        colors: Vec::new(),
        fade_colors: Vec::new(),
        trail: false,
        flicker: false,
    }]);
    let out = run(&mut rocket, 1);
    assert!(!out.sparks.is_empty());
    // `IntList.of(DyeColor.WHITE.getFireworkColor())` — `0xFFFFFF`.
    assert_eq!(out.sparks[0].color, [1.0, 1.0, 1.0]);
}

#[test]
fn sparks_carry_the_trail_and_flicker_flags_and_a_bounded_quad_size() {
    let mut rocket = starter(vec![explosion(4, true, true)]);
    let out = run(&mut rocket, 1);
    for spark in &out.sparks {
        assert!(spark.trail);
        assert!(spark.twinkle);
        // `gda.<init>`: `0.1F * (nextFloat() * 0.5F + 0.5F) * 2.0F`, then
        // `gbx$c`'s `*= 0.75F` — so `0.075..=0.15`.
        let peak = 0.1 * 2.0 * SPARK_QUAD_SIZE_SCALE;
        assert!(spark.quad_size > peak * 0.5 && spark.quad_size <= peak);
        assert!(
            (SPARK_LIFETIME_BASE_TICKS..SPARK_LIFETIME_BASE_TICKS + SPARK_LIFETIME_JITTER_TICKS)
                .contains(&spark.lifetime_ticks)
        );
        assert_eq!(spark.initial_age_ticks, 0);
    }
}

#[test]
fn sparks_apply_their_fade_target_after_half_life() {
    let mut rocket = starter(vec![FireworkExplosion {
        shape: 4,
        colors: vec![0x00ff_0000],
        fade_colors: vec![0x0000_00ff],
        trail: false,
        flicker: false,
    }]);
    let out = run(&mut rocket, 1);
    let spark = out.sparks[0];
    assert_eq!(spark.fade, Some([0.0, 0.0, 1.0]));
    let state = VanillaFireworkSpark {
        trail: spark.trail,
        twinkle: spark.twinkle,
        spawn_color: spark.color,
        fade_color: spark.fade,
        quad_size: spark.quad_size,
        rng_seed: 1,
    };
    let lifetime = u32::from(spark.lifetime_ticks);
    // Before half life the colour is exactly the explosion colour…
    assert_eq!(state.color_at(0, lifetime), [1.0, 0.0, 0.0]);
    // …and after it, one `0.2` step per tick toward the fade target.
    let faded = state.color_at(lifetime / 2 + 1, lifetime);
    assert!(faded[0] < 1.0 && faded[2] > 0.0);
}

#[test]
fn the_world_spawns_and_steps_a_firework_explosion() {
    let mut world = VanillaParticleWorld::new();
    // No facts installed: the documented no-fact path refuses the explosion.
    assert!(!world.spawn_firework_starter(
        [0.0; 3],
        [0.0; 3],
        vec![explosion(4, false, false)],
        7
    ));

    world.set_firework_facts(facts());
    assert!(world.spawn_firework_starter(
        [0.0, 64.0, 0.0],
        [0.0, 0.2, 0.0],
        vec![explosion(4, false, false)],
        7
    ));
    assert_eq!(world.firework_starters(), 1);

    // One 20 Hz step replays the starter's `life == 0` tick: 70 sparks plus the
    // centre flash land in the same FIFO the renderer draws.
    world.step(0.05);
    assert_eq!(world.firework_starters(), 1);
    let flashes = world
        .particles()
        .iter()
        .filter(|particle| particle.kind == VanillaParticleKind::Flash)
        .count();
    let sparks = world
        .particles()
        .iter()
        .filter(|particle| particle.kind == VanillaParticleKind::Firework)
        .count();
    assert_eq!((flashes, sparks), (1, 70));

    // The explosion is over after `lifetime + 1` ticks; the starter itself is
    // dropped and the sparks age out on their own 48–59 tick lifetime.
    for _ in 0..3 {
        world.step(0.05);
    }
    assert_eq!(world.firework_starters(), 0);
}

#[test]
fn the_world_flash_is_the_four_tick_overlay() {
    let mut world = VanillaParticleWorld::new();
    assert!(world.spawn_firework_flash(FireworkFlashSpawn {
        pos: [0.0, 64.0, 0.0],
        color: [1.0, 0.0, 0.0],
    }));
    let flash = &world.particles()[0];
    assert_eq!(flash.kind, VanillaParticleKind::Flash);
    assert!(matches!(
        flash.firework,
        Some(VanillaFireworkState::Flash { .. })
    ));
    // `gbx$b.<init>`: `this.t = 4`.
    assert_eq!(flash.max_age_secs, 0.2);
    // The overlay's own quad schedule, not the shared size family:
    // `7.1F * sin((age + partial - 1) * 0.25F * PI)` is `-5.0205` at the spawn
    // tick. Vanilla multiplies that sign into `Vector3f.mul` against corners
    // that are centre-symmetric, so the sheet is already on screen — mirrored —
    // and the store carries the extent.
    let spawn_half_size = flash.billboard_half_size();
    assert!(
        (spawn_half_size - 5.020_458).abs() < 1.0e-4,
        "the spawn overlay draws a 5.02 half extent, not {spawn_half_size}"
    );
    world.step(0.05);
    // One whole tick in: `sin(0)` is the zero crossing, so the sheet is still
    // dark. The frame-time fraction leaves a hair of `sin` off the crossing,
    // hence the tolerance rather than `== 0.0`.
    assert!(world.particles()[0].billboard_half_size() < 1e-3);
    world.step(0.05);
    let growing = world.particles()[0].billboard_half_size();
    assert!(growing > 0.0, "the overlay grows after its second tick");
    // Four ticks of life, then `Particle.tick`'s age test removes it.
    for _ in 0..4 {
        world.step(0.05);
    }
    assert!(world.is_empty(), "the overlay is a four-tick particle");
}

#[test]
fn protocol_firework_and_flash_take_the_firework_state() {
    let mut world = VanillaParticleWorld::new();
    assert!(world.spawn_protocol(
        VanillaParticleKind::Firework.protocol_id(),
        [0.0, 64.0, 0.0],
        [0.0, 0.1, 0.0],
        11,
        VanillaParticlePayload::None,
    ));
    let spark = &world.particles()[0];
    assert_eq!(spark.kind, VanillaParticleKind::Firework);
    let Some(VanillaFireworkState::Spark {
        spark: state,
        ticks,
    }) = spark.firework
    else {
        panic!("a packet-spawned firework is a SparkParticle");
    };
    // An `addParticle` spark has neither flag and the default lifetime draw.
    assert!(!state.trail && !state.twinkle);
    assert!(
        (u32::from(SPARK_LIFETIME_BASE_TICKS)
            ..u32::from(SPARK_LIFETIME_BASE_TICKS + SPARK_LIFETIME_JITTER_TICKS))
            .contains(&ticks.lifetime)
    );
    // `SimpleAnimatedParticle`'s builder gravity and friction.
    assert_eq!(ticks.gravity, 0.1);
    assert_eq!(ticks.friction, 0.91);

    assert!(world.spawn_protocol(
        VanillaParticleKind::Flash.protocol_id(),
        [0.0, 64.0, 0.0],
        [0.0; 3],
        12,
        VanillaParticlePayload::None,
    ));
    let flash = &world.particles()[1];
    assert!(matches!(
        flash.firework,
        Some(VanillaFireworkState::Flash { .. })
    ));
    assert_eq!(flash.max_age_secs, 0.2);
}

#[test]
fn trail_children_follow_the_vanilla_tick_condition() {
    let trail = VanillaFireworkSpark {
        trail: true,
        twinkle: false,
        spawn_color: [1.0; 3],
        fade_color: None,
        quad_size: 0.1,
        rng_seed: 1,
    };
    // `trail && age < lifetime / 2 && (age + lifetime) % 2 == 0`.
    assert!(trail.trail_child_due(0, 48));
    assert!(!trail.trail_child_due(1, 48));
    assert!(trail.trail_child_due(2, 48));
    assert!(!trail.trail_child_due(24, 48), "half life ends the trail");
    let plain = VanillaFireworkSpark {
        trail: false,
        ..trail
    };
    assert!(!plain.trail_child_due(0, 48));
}

#[test]
fn a_trail_spark_spawns_children_and_they_are_born_at_half_life() {
    let mut world = VanillaParticleWorld::new();
    assert!(world.spawn_firework_spark(FireworkSparkSpawn {
        pos: [0.0, 64.0, 0.0],
        vel: [0.0; 3],
        color: [1.0, 0.0, 0.0],
        fade: None,
        trail: true,
        twinkle: false,
        quad_size: 0.1,
        lifetime_ticks: 48,
        initial_age_ticks: 0,
    }));
    assert_eq!(world.len(), 1);
    // Eight ticks: `(age + 48) % 2 == 0` on every even age while `age < 24`.
    for _ in 0..8 {
        world.step(0.05);
    }
    assert!(world.len() > 1, "a trailed spark spawns children");
    // Every child is born past half its own life (vanilla writes `age =
    // lifetime / 2` directly), while the parent is only eight ticks old.
    let children = world
        .particles()
        .iter()
        .filter(|particle| match particle.firework {
            Some(VanillaFireworkState::Spark { ticks, .. }) => ticks.age >= ticks.lifetime / 2,
            _ => false,
        })
        .count();
    assert!(children >= 1, "trail children are born at half life");
}

#[test]
fn flicker_hides_every_other_third_of_the_lifetime() {
    let mut world = VanillaParticleWorld::new();
    assert!(world.spawn_firework_spark(FireworkSparkSpawn {
        pos: [0.0, 64.0, 0.0],
        vel: [0.0; 3],
        color: [1.0; 3],
        fade: None,
        trail: false,
        twinkle: true,
        quad_size: 0.1,
        lifetime_ticks: 60,
        initial_age_ticks: 0,
    }));
    let mut hidden = 0;
    let mut shown = 0;
    for _ in 0..60 {
        world.step(0.05);
        let Some(particle) = world.particles().front() else {
            break;
        };
        if particle.billboard_half_size() > 0.0 {
            shown += 1;
        } else {
            hidden += 1;
        }
    }
    assert!(shown > 0 && hidden > 0, "flicker must blink on and off");
}

#[test]
fn spark_alpha_drains_only_after_half_life() {
    let mut runtime = FireworkRuntime::default();
    runtime.set_facts(std::sync::Arc::new(facts()));
    assert!(runtime.spawn_starter(
        [0.0, 64.0, 0.0],
        [0.0; 3],
        vec![explosion(4, false, false)],
        3
    ));
    let mut sparks = Vec::new();
    let mut flashes = Vec::new();
    runtime.advance(0.05, &mut sparks, &mut flashes);
    let spark = sparks[0];
    assert_eq!(spark.color, [1.0, 0.0, 0.0]);

    let mut world = VanillaParticleWorld::new();
    assert!(world.spawn_firework_spark(spark));
    // At spawn the alpha is the constructor's `0.99F`.
    let first = world.particles()[0].color_at_age();
    assert!((first[3] - 0.99).abs() < 1e-6);
    // Past half life `SimpleAnimatedParticle.tick` walks it down.
    for _ in 0..u32::from(spark.lifetime_ticks) / 2 + 4 {
        world.step(0.05);
    }
    let Some(particle) = world.particles().front() else {
        panic!("the spark outlives half its lifetime");
    };
    let later = particle.color_at_age();
    assert!(later[3] < first[3], "alpha {} vs {}", later[3], first[3]);
}

#[test]
fn the_runtime_clock_replays_one_starter_tick_per_step() {
    let mut runtime = FireworkRuntime::default();
    runtime.set_facts(std::sync::Arc::new(facts()));
    assert!(runtime.spawn_starter(
        [0.0; 3],
        [0.0; 3],
        vec![explosion(4, false, false)],
        5
    ));
    let mut sparks = Vec::new();
    let mut flashes = Vec::new();
    // A frame shorter than a tick must not replay a tick.
    runtime.advance(0.01, &mut sparks, &mut flashes);
    assert_eq!(runtime.clock_ticks(), 0);
    assert!(sparks.is_empty());
    // The production cadence is one fixed 0.05 s step per 20 Hz tick.
    runtime.advance(0.05, &mut sparks, &mut flashes);
    assert_eq!(runtime.clock_ticks(), 1);
    assert_eq!(sparks.len(), 70);
    runtime.advance(0.05, &mut sparks, &mut flashes);
    assert_eq!(runtime.clock_ticks(), 2);
}

#[test]
fn rocket_trail_sparks_use_the_rockets_own_velocity_and_the_next_tick() {
    let mut runtime = FireworkRuntime::default();
    runtime.set_facts(std::sync::Arc::new(facts()));
    runtime.queue_rocket_trail([1.0, 70.0, 1.0], [0.2, 0.8, 0.0], 9);
    assert_eq!(runtime.queued_trails(), 1);
    let mut sparks = Vec::new();
    let mut flashes = Vec::new();
    // No tick came due, so the queue is not drained into a frame.
    runtime.advance(0.01, &mut sparks, &mut flashes);
    assert_eq!(runtime.queued_trails(), 1);
    runtime.advance(0.05, &mut sparks, &mut flashes);
    assert_eq!(runtime.queued_trails(), 0);
    assert_eq!(sparks.len(), 1);
    // `(gauss * 0.05, -yd * 0.5, gauss * 0.05)`.
    assert_eq!(sparks[0].vel[1], -0.4);
    assert_eq!(sparks[0].pos, [1.0, 70.0, 1.0]);
    assert!(!sparks[0].trail && !sparks[0].twinkle);
    assert!(sparks[0].fade.is_none());
}

#[test]
fn facts_refuse_degenerate_shapes() {
    assert!(FireworkFacts::new(Vec::new()).is_none());
    let duplicated = vec![
        FireworkShape {
            id: 0,
            name: "small_ball".into(),
            spawn: FireworkShapeSpawn::Burst,
        },
        FireworkShape {
            id: 0,
            name: "large_ball".into(),
            spawn: FireworkShapeSpawn::Burst,
        },
    ];
    assert!(FireworkFacts::new(duplicated).is_none());
    let degenerate = vec![FireworkShape {
        id: 0,
        name: "small_ball".into(),
        spawn: FireworkShapeSpawn::Ball {
            radius: 0.0,
            steps: 2,
        },
    }];
    assert!(FireworkFacts::new(degenerate).is_none());
}

#[test]
fn the_rng_stays_inside_its_declared_distributions() {
    let mut rng = FireworkRng::new(42);
    for _ in 0..1_000 {
        let unit = rng.next_double();
        assert!((0.0..1.0).contains(&unit));
        let float = rng.next_float();
        assert!((0.0..1.0).contains(&float));
        assert!(rng.next_gaussian().is_finite());
        assert!(rng.next_int(12) < 12);
    }
}
