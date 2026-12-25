// SPDX-License-Identifier: LGPL-3.0-or-later
use super::*;

fn mesh_bounds(mesh: &ExtrudedMesh) -> ([f32; 3], [f32; 3]) {
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for quad in &mesh.quads {
        for p in &quad.positions {
            for axis in 0..3 {
                lo[axis] = lo[axis].min(p[axis]);
                hi[axis] = hi[axis].max(p[axis]);
            }
        }
    }
    (lo, hi)
}

/// Same outward-CCW / finite / unit-normal contract the integration
/// suite enforces on every one of the 130 rigs.
fn assert_valid_mesh(mesh: &ExtrudedMesh) {
    assert!(!mesh.quads.is_empty());
    for quad in &mesh.quads {
        assert!(quad.positions.iter().flatten().all(|v| v.is_finite()));
        assert!(quad.normal.iter().all(|v| v.is_finite()));
        assert!(quad
            .uv
            .iter()
            .flatten()
            .all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
        let [a, b, c, _] = quad.positions;
        let x = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let y = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let cross = [
            x[1] * y[2] - x[2] * y[1],
            x[2] * y[0] - x[0] * y[2],
            x[0] * y[1] - x[1] * y[0],
        ];
        let dot = cross
            .iter()
            .zip(quad.normal)
            .map(|(a, b)| a * b)
            .sum::<f32>();
        assert!(dot > 0.0, "quad is not outward CCW");
        let normal_len = quad.normal.iter().map(|v| v * v).sum::<f32>().sqrt();
        assert!((normal_len - 1.0).abs() < 1e-4, "non-unit normal");
    }
}

#[test]
fn walk_phase_stays_continuous_across_unbounded_limb_swing() {
    // Vanilla `WalkAnimationState.position` grows without bound and the limb
    // pose is `cos(limbSwing * 0.6662F)`. Wrapping `limbSwing` at `2PI` before
    // that multiply put a `TAU * 0.6662` (~120.5 deg) step in every limb, so
    // the `2PI` boundary and the real `2PI / 0.6662` phase boundary must both
    // be smooth. The pose goes through the production builder, which runs the
    // same `EntityPose::sanitized` gate a live entity does.
    let eps = 1.0e-4_f32;
    let player = classify_entity_rig(PLAYER_ENTITY_TYPE_ID).expect("player rig");
    let limb_vertices = |limb_swing: f32| -> Vec<[f32; 3]> {
        build_entity_rig_mesh(
            player,
            EntityPose {
                limb_swing,
                limb_swing_amount: 1.0,
                ..EntityPose::default()
            },
        )
        .quads
        .iter()
        .flat_map(|quad| quad.positions)
        .collect()
    };
    let boundaries = [
        TAU,
        TAU / 0.6662,
        2.0 * TAU,
        2.0 * TAU / 0.6662,
        64.0 * TAU,
        64.0 * TAU / 0.6662,
    ];
    for boundary in boundaries {
        let before = limb_vertices(boundary - eps);
        let after = limb_vertices(boundary + eps);
        assert_eq!(before.len(), after.len(), "vertex count at {boundary}");
        let worst = before
            .iter()
            .zip(&after)
            .map(|(a, b)| {
                (0..3)
                    .map(|axis| (a[axis] - b[axis]).abs())
                    .fold(0.0, f32::max)
            })
            .fold(0.0, f32::max);
        assert!(
            worst < 1.0e-2,
            "rig geometry snaps at limb_swing = {boundary}: {worst} blocks"
        );
    }
    // The retired wrap folded `TAU + eps` back to `eps` — a `TAU * 0.6662`
    // phase jump. Prove the samples are not trivially equal, i.e. that the
    // phase really does keep advancing across a full period.
    let across = limb_vertices(TAU + eps)
        .iter()
        .zip(limb_vertices(eps))
        .map(|(a, b)| {
            (0..3)
                .map(|axis| (a[axis] - b[axis]).abs())
                .fold(0.0, f32::max)
        })
        .fold(0.0, f32::max);
    assert!(
        across > 1.0e-2,
        "the walk phase must advance across a period, not fold: {across}"
    );
}

/// Vanilla `Player.moveCloak` (`cmx.x`) advance: the render-only cloak anchor
/// chases the body by a quarter of the gap per 20 Hz tick, and a gap wider
/// than ten blocks is a teleport rather than drag. Returns the `xCloakO`/
/// `yCloakO`/`zCloakO` snapshot the tick started from, which is the `O` copy
/// `CapeLayer.doRender` interpolates.
fn move_cloak_tick(pos: [f64; 3], cloak: &mut [f64; 3]) -> [f64; 3] {
    let previous = *cloak;
    for axis in 0..3 {
        let delta = pos[axis] - cloak[axis];
        if delta.abs() > 10.0 {
            cloak[axis] = pos[axis];
        } else {
            cloak[axis] += delta * 0.25;
        }
    }
    previous
}

#[test]
fn move_cloak_spring_billows_the_cape_while_sprinting() {
    // A vanilla sprint covers ~5.612 blocks/s, i.e. `0.2806` blocks per tick.
    const SPRINT_TICK: f64 = 0.2806;
    // `LivingEntity.bob`'s sprint target: `min(0.1, speed)`.
    let stride = 0.1_f32;
    let mut pos = [0.0_f64; 3];
    let mut cloak = [0.0_f64; 3];
    let mut walk_distance = 0.0_f32;
    // `CapeLayer.doRender` reads `lerp(pt, xCloakO, xCloak) - lerp(pt, xo, x)`,
    // so `pt = 0` is the previous tick's pair: the cloak's own lag.
    let mut delta = [0.0_f32; 3];
    for _ in 0..400 {
        let previous_pos = pos;
        pos[2] += SPRINT_TICK;
        let previous_cloak = move_cloak_tick(pos, &mut cloak);
        walk_distance += 0.6 * SPRINT_TICK as f32;
        delta = [
            (previous_cloak[0] - previous_pos[0]) as f32,
            (previous_cloak[1] - previous_pos[1]) as f32,
            (previous_cloak[2] - previous_pos[2]) as f32,
        ];
    }
    assert!(
        (delta[2] + 0.84).abs() < 0.02,
        "a sprint leaves a three-tick cloak lag, got {delta:?}"
    );
    let walk_bob = (walk_distance * 6.0).sin() * 32.0 * stride;
    let [pitch, roll, yaw] = vanilla_cape_angles(delta, 0.0, false, walk_bob);
    // `lean` is `-delta.z * 100` (84, far below its 150 clamp), so half of it
    // plus the `6` base and the `±3.2` bob envelope is a natural billow —
    // nothing like the `+0.3` deg a lag-free smoother produced.
    assert!(
        (40.0..56.0).contains(&pitch),
        "sprinting cape pitch must billow, got {pitch}"
    );
    assert!(
        roll.abs() < 1.0e-6,
        "straight-line sprint has no roll: {roll}"
    );
    assert!((yaw - 180.0).abs() < 1.0e-6, "yaw {yaw}");
}

#[test]
fn move_cloak_fall_lifts_the_cape_flap() {
    // The same steady sprint, kicked into a `0.42` blocks/tick fall: the cloak
    // keeps its altitude while the body drops, which is the `d1` term
    // `CapeLayer` scales by ten.
    const SPRINT_TICK: f64 = 0.2806;
    let level = [0.0, 0.0, -3.0 * SPRINT_TICK as f32];
    let falling = [0.0, 3.0 * 0.42, level[2]];
    let [level_pitch, _, _] = vanilla_cape_angles(level, 0.0, false, 0.0);
    let [fall_pitch, _, _] = vanilla_cape_angles(falling, 0.0, false, 0.0);
    assert!(
        fall_pitch - level_pitch > 6.0,
        "a fall must lift the flap by more than 6 deg, got {level_pitch} -> {fall_pitch}"
    );
    // The flap saturates at the bytecode's `32.0` clamp, and a teleport-sized
    // vertical gap is still only that clamp (`6 + 32`).
    let [saturated, _, _] = vanilla_cape_angles([0.0, 20.0, 0.0], 0.0, false, 0.0);
    assert!((saturated - 38.0).abs() < 1.0e-6, "flap clamp {saturated}");
}

#[test]
fn cape_rotation_order_swings_backward_behind_torso_not_into_chest() {
    let spec = classify_entity_rig(128).expect("minecraft:player must classify");
    let px = 0.9375 / 16.0;
    let torso_back_z = 2.0 * px;

    let mut rest_pose = EntityRigPose::from(EntityPose::default());
    rest_pose.cape_visible = true;
    let [rp, rr, ry] = vanilla_cape_angles([0.0; 3], 0.0, false, 0.0);
    rest_pose.cape_pitch_deg = rp;
    rest_pose.cape_roll_deg = rr;
    rest_pose.cape_yaw_deg = ry;
    let rest_cape = cape_shell_mesh(&build_entity_rig_mesh_with_pose(spec, rest_pose));
    let (_, rest_hi) = mesh_bounds(&rest_cape);
    let (rest_lo, _) = mesh_bounds(&rest_cape);
    assert!(
        rest_lo[2] >= torso_back_z - 1e-3,
        "at rest (6 deg, 180 yaw) cape must sit behind torso back z={torso_back_z}, got min z={}",
        rest_lo[2]
    );
    assert!(
        rest_hi[2] > torso_back_z + px,
        "at rest cape bottom must lean slightly backward (+Z), got max z={}",
        rest_hi[2]
    );

    // Running forward: pitch increases to ~60 deg -> bottom edge must swing
    // further BACKWARD (+Z), never forward (-Z) into the player's chest.
    let mut run_pose = rest_pose;
    run_pose.cape_pitch_deg = 60.0;
    let run_cape = cape_shell_mesh(&build_entity_rig_mesh_with_pose(spec, run_pose));
    let (run_lo, run_hi) = mesh_bounds(&run_cape);
    assert!(
        run_lo[2] >= torso_back_z - 1e-3,
        "running cape must never stab forward into torso (min z={}, torso back={})",
        run_lo[2],
        torso_back_z
    );
    assert!(
        run_hi[2] > rest_hi[2] + 6.0 * px,
        "running cape must billow backward (+Z): rest_max_z={}, run_max_z={}",
        rest_hi[2],
        run_hi[2]
    );
}

#[test]
fn fox_snow_golem_and_projectiles_classify_and_build_valid_meshes() {
    for (id, name) in [
        (42_u16, "minecraft:fox"),
        (96, "minecraft:snow_golem"),
        (97, "minecraft:snowball"),
        (28, "minecraft:egg"),
        (32, "minecraft:ender_pearl"),
        (117, "minecraft:wind_charge"),
        (62, "minecraft:fireball"),
        (94, "minecraft:small_fireball"),
    ] {
        let spec = classify_entity_rig(id).expect("entity id must classify");
        if !canonical_entity_type_order().is_empty() {
            assert_eq!(spec.name, name);
        }
        assert_eq!(spec.entity_type_id, id);
        let mesh = build_entity_rig_mesh(spec, EntityPose::default());
        assert_valid_mesh(&mesh);
        let (lo, hi) = mesh_bounds(&mesh);
        assert!(lo.iter().chain(hi.iter()).all(|v| v.is_finite()));
        // Feet rest at y = 0 and the body stays within a generous
        // multiple of the collision box on every axis.
        assert!(lo[1] >= -0.05 && lo[1] <= 0.05, "id {id} feet y");
        let span = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
        assert!(span[0] <= spec.width * 2.0 + 0.05, "id {id} x span");
        assert!(span[2] <= spec.width * 2.0 + 0.05, "id {id} z span");
        assert!(span[1] <= spec.height * 1.75 + 0.05, "id {id} y span");
    }
}

#[test]
fn projectile_mesh_is_layered_not_a_single_box() {
    // The old generic template emitted exactly one 6-quad box; the
    // thrown-projectile proxy emits three boxes (shell, rotated inner,
    // core) with per-family accent tints.
    for id in [97_u16, 28, 32, 117, 62, 94] {
        let spec = classify_entity_rig(id).unwrap();
        let mesh = build_entity_rig_mesh(spec, EntityPose::default());
        assert_eq!(mesh.quads.len(), 18, "id {id}");
        let tints: std::collections::BTreeSet<i32> =
            mesh.quads.iter().map(|q| q.tint_index).collect();
        assert!(tints.iter().all(|t| *t > 0), "id {id} tints {tints:?}");
    }
    // Snowball reads as ice white: its shell/core share one slot and
    // the rotated inner facet a second.
    let snowball = classify_entity_rig(97).unwrap();
    let mesh = build_entity_rig_mesh(snowball, EntityPose::default());
    assert!(mesh.quads.iter().any(|q| q.tint_index == 2));
    assert!(mesh.quads.iter().any(|q| q.tint_index == 3));
}

#[test]
fn fox_mouth_item_adds_geometry_and_changes_fingerprint() {
    let spec = classify_entity_rig(42).unwrap();
    let pose = EntityPose::default();
    let empty = build_entity_rig_mesh_with_mouth_item(spec, pose, None);
    let base = build_entity_rig_mesh(spec, pose);
    assert_eq!(empty, base, "None mouth item must equal the base rig");

    let rgb = [200_u8, 40, 30];
    let held = build_entity_rig_mesh_with_mouth_item(spec, pose, Some(rgb));
    assert_eq!(held.quads.len(), empty.quads.len() + 6);
    assert_valid_mesh(&held);
    assert_ne!(
        entity_mesh_fingerprint(&held),
        entity_mesh_fingerprint(&empty)
    );
    // The held prism carries the packed RGB tint on every one of its
    // quads and sits forward of the snout (negative Z).
    let expected_tint = MOUTH_ITEM_TINT_FLAG
        | (i32::from(rgb[0]) << 16)
        | (i32::from(rgb[1]) << 8)
        | i32::from(rgb[2]);
    let item_quads: Vec<_> = held
        .quads
        .iter()
        .filter(|q| q.tint_index == expected_tint)
        .collect();
    assert_eq!(item_quads.len(), 6);
    for (i, face) in item_quads.iter().enumerate() {
        assert!(item_quads[..i].iter().all(|earlier| earlier.uv != face.uv));
    }
    let extended = EntityRigPose::from(EntityPose {
        head_yaw_deg: 25.0,
        ..pose
    });
    let turned = build_entity_rig_mesh_with_pose_and_mouth_item(spec, extended, Some(rgb));
    assert_ne!(turned, held);
    assert_eq!(
        turned
            .quads
            .iter()
            .filter(|q| q.tint_index == expected_tint)
            .count(),
        6
    );
    assert!(item_quads
        .iter()
        .flat_map(|q| q.positions.iter())
        .all(|p| p[2] < -spec.width * 0.4));
    // A different item color changes the fingerprint again.
    let other = build_entity_rig_mesh_with_mouth_item(spec, pose, Some([1, 2, 3]));
    assert_ne!(
        entity_mesh_fingerprint(&other),
        entity_mesh_fingerprint(&held)
    );
    // Mouth items on non-fox entities are ignored.
    let zombie = classify_entity_rig(124).unwrap();
    assert_eq!(
        build_entity_rig_mesh_with_mouth_item(zombie, pose, Some(rgb)),
        build_entity_rig_mesh(zombie, pose)
    );
}

#[test]
fn fox_and_snow_golem_have_distinct_part_layouts() {
    let fox = classify_entity_rig(42).unwrap();
    let cow = classify_entity_rig(22).unwrap();
    assert_ne!(
        build_entity_rig_mesh(fox, EntityPose::default()),
        build_entity_rig_mesh(cow, EntityPose::default())
    );
    // The fox tail sways with age while the generic quadruped has no
    // Tail-bound boxes beyond the aquatic template.
    let pose_a = EntityPose {
        age_ticks: 0.0,
        ..EntityPose::default()
    };
    let pose_b = EntityPose {
        age_ticks: 9.0,
        ..EntityPose::default()
    };
    assert_ne!(
        build_entity_rig_mesh(fox, pose_a),
        build_entity_rig_mesh(fox, pose_b)
    );

    let golem = classify_entity_rig(96).unwrap();
    let zombie = classify_entity_rig(124).unwrap();
    assert_ne!(
        build_entity_rig_mesh(golem, EntityPose::default()),
        build_entity_rig_mesh(zombie, EntityPose::default())
    );
    // Pumpkin head carries the accent tint slot.
    assert!(build_entity_rig_mesh(golem, EntityPose::default())
        .quads
        .iter()
        .any(|q| q.tint_index == 7));
}

#[test]
fn dedicated_rigs_surpass_legacy_proxy_density() {
    // The old coarse templates topped out at one box per major body part.
    // Dedicated vanilla rigs must remain richer than those proxies while
    // preserving the same finite/CCW mesh contract.
    let expected_minimums = [
        (128_u16, 36_usize),
        (22, 36),
        (19, 24),
        (100, 66),
        (93, 12),
        (20, 30),
        (10, 12),
        (4, 6),
    ];
    for (id, minimum_quads) in expected_minimums {
        let spec = classify_entity_rig(id).unwrap();
        let mesh = build_entity_rig_mesh(spec, EntityPose::default());
        assert!(
            mesh.quads.len() >= minimum_quads,
            "id {id}: {} < {minimum_quads}",
            mesh.quads.len()
        );
        assert_valid_mesh(&mesh);
    }
}
