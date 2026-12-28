// SPDX-License-Identifier: LGPL-3.0-or-later

use std::f32::consts::FRAC_PI_2;

use megu_client_mesh::entity_rig::{
    build_entity_from_cem_boxes, build_entity_rig_mesh, build_entity_rig_mesh_with_pose,
    classify_entity_rig, entity_mesh_fingerprint, entity_rig_facts, CemBox, EntityPose,
    EntityRigArchetype, EntityRigPart, EntityRigPose, PLAYER_PARTS_ALL, PLAYER_PART_HAT,
};
use megu_client_mesh::vanilla_plus_3d::ExtrudedMesh;

fn verify_mesh(mesh: &ExtrudedMesh) {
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

fn y_extent(mesh: &ExtrudedMesh) -> f32 {
    mesh.quads
        .iter()
        .flat_map(|q| q.positions.iter().map(|p| p[1]))
        .fold(f32::NEG_INFINITY, f32::max)
}

#[test]
fn all_130_entity_ids_have_finite_ccw_meshes_and_exact_boundaries() {
    for id in 0..=129 {
        let spec = classify_entity_rig(id).expect("protocol 767 entity must exist");
        assert_eq!(spec.entity_type_id, id);
        assert!(spec.name.starts_with("minecraft:"));
        assert!(spec.width >= 0.0 && spec.height >= 0.0);
        let mesh = build_entity_rig_mesh(spec, EntityPose::default());
        verify_mesh(&mesh);
        assert_eq!(
            mesh,
            build_entity_rig_mesh(spec, EntityPose::default()),
            "id {id}"
        );
        assert_eq!(
            entity_mesh_fingerprint(&mesh),
            entity_mesh_fingerprint(&build_entity_rig_mesh(spec, EntityPose::default()))
        );
    }
    assert!(classify_entity_rig(130).is_none());
    assert!(classify_entity_rig(u16::MAX).is_none());
}

#[test]
fn canonical_registry_dimensions_and_flags() {
    let player = classify_entity_rig(128).unwrap();
    if entity_rig_facts()
        .and_then(|facts| facts.entity(128))
        .is_some()
    {
        assert_eq!(player.name, "minecraft:player");
    } else {
        assert_eq!(player.name, "minecraft:unknown");
    }
    assert_eq!((player.width, player.height), (0.6, 1.8));
    assert_eq!(player.archetype, EntityRigArchetype::Biped);
    assert!(player.is_player);
    assert_eq!(classify_entity_rig(9).unwrap().width, 0.0);
    assert_eq!(classify_entity_rig(31).unwrap().width, 16.0);
    assert_eq!(classify_entity_rig(14).unwrap().height, 2.375);
    assert!(classify_entity_rig(93).unwrap().translucent_shell);
    assert!(!classify_entity_rig(67).unwrap().translucent_shell);
}

#[test]
fn eight_archetypes_are_distinct_and_representative() {
    use EntityRigArchetype::*;
    let cases = [
        (128, Biped),
        (22, Quadruped),
        (19, Avian),
        (100, Arthropod),
        (93, SlimeCube),
        (20, Aquatic),
        (4, ProjectileOrItem),
        (10, VehicleOrHanging),
    ];
    for (id, expected) in cases {
        let spec = classify_entity_rig(id).unwrap();
        assert_eq!(spec.archetype, expected);
        verify_mesh(&build_entity_rig_mesh(spec, EntityPose::default()));
    }
}

#[test]
fn rig_proportions_control_geometry() {
    // Non-player biped (Zombie, id 124) derives part sizes from `proportions`;
    // the player (128) uses Vanilla 1.21.1's fixed `PlayerModel` pixel scale (`0.9375/16`).
    let base = classify_entity_rig(124).unwrap();
    let mut modified = base;
    modified.proportions.head *= 0.8;
    let original_mesh = build_entity_rig_mesh(base, EntityPose::default());
    let modified_mesh = build_entity_rig_mesh(modified, EntityPose::default());
    assert_ne!(original_mesh, modified_mesh);
    verify_mesh(&modified_mesh);
}

#[test]
fn walk_attack_swim_sneak_elytra_and_hurt_are_deterministic() {
    let spec = classify_entity_rig(128).unwrap();
    let base = EntityPose {
        limb_swing_amount: 1.0,
        ..EntityPose::default()
    };
    let walk0 = build_entity_rig_mesh(spec, base);
    let walk1 = build_entity_rig_mesh(
        spec,
        EntityPose {
            limb_swing: FRAC_PI_2,
            ..base
        },
    );
    assert_ne!(walk0, walk1);
    let effects = [
        EntityPose {
            swing_progress: 0.5,
            ..base
        },
        EntityPose {
            sneaking: true,
            ..base
        },
        EntityPose {
            swimming: true,
            swim_amount: 1.0,
            ..base
        },
        EntityPose {
            elytra_flying: true,
            ..base
        },
        EntityPose {
            head_yaw_deg: 45.0,
            head_pitch_deg: 20.0,
            ..base
        },
        EntityPose {
            hurt_flash: true,
            ..base
        },
    ];
    for pose in effects {
        let changed = build_entity_rig_mesh(spec, pose);
        assert_ne!(changed, walk0);
        assert_eq!(changed, build_entity_rig_mesh(spec, pose));
        verify_mesh(&changed);
    }
    assert!(build_entity_rig_mesh(spec, effects[5])
        .quads
        .iter()
        .all(|q| q.tint_index == 1));
}

#[test]
fn animated_archetype_limbs_and_tail_move() {
    for id in [22_u16, 19, 100, 20] {
        let spec = classify_entity_rig(id).unwrap();
        let before = build_entity_rig_mesh(
            spec,
            EntityPose {
                limb_swing_amount: 1.0,
                age_ticks: 0.0,
                ..EntityPose::default()
            },
        );
        let after = build_entity_rig_mesh(
            spec,
            EntityPose {
                limb_swing_amount: 1.0,
                limb_swing: FRAC_PI_2,
                age_ticks: 11.0,
                ..EntityPose::default()
            },
        );
        assert_ne!(before, after, "id {id}");
        verify_mesh(&after);
    }
}

#[test]
fn baby_is_shorter_and_skin_overlay_adds_quads() {
    for id in [128, 22, 19, 100, 20] {
        let spec = classify_entity_rig(id).unwrap();
        let adult = build_entity_rig_mesh(spec, EntityPose::default());
        let baby = build_entity_rig_mesh(
            spec,
            EntityPose {
                baby: true,
                ..EntityPose::default()
            },
        );
        assert!(y_extent(&baby) < y_extent(&adult), "id {id}");
        verify_mesh(&baby);
    }
    for id in [128, 124, 91] {
        let spec = classify_entity_rig(id).unwrap();
        let base = build_entity_rig_mesh(spec, EntityPose::default());
        let layered = build_entity_rig_mesh(
            spec,
            EntityPose {
                enable_skin_3d_layers: true,
                ..EntityPose::default()
            },
        );
        assert_eq!(layered.quad_count(), base.quad_count() + 36);
        verify_mesh(&layered);
    }
}

/// `PlayerRenderer.setModelProperties` (`gpo` 79-100): the `cmy` mask gates
/// each `PlayerModel.createMesh` second-layer box independently — mask `0`
/// drops all six overlays, a single bit keeps exactly its own cube.
#[test]
fn player_model_parts_mask_gates_the_second_layer() {
    let spec = classify_entity_rig(128).unwrap();
    let base_pose = EntityPose {
        enable_skin_3d_layers: true,
        ..EntityPose::default()
    };
    let rig = |mask: u8| {
        build_entity_rig_mesh_with_pose(
            spec,
            EntityRigPose {
                base: base_pose,
                player_parts_mask: mask,
                ..EntityRigPose::default()
            },
        )
    };
    let unlayered = build_entity_rig_mesh(spec, EntityPose::default());
    let full = rig(PLAYER_PARTS_ALL);
    assert_eq!(full.quad_count(), unlayered.quad_count() + 36);
    assert_eq!(rig(0).quad_count(), unlayered.quad_count());
    // One box is six quads: the hat bit alone adds exactly its cube.
    assert_eq!(
        rig(PLAYER_PART_HAT).quad_count(),
        unlayered.quad_count() + 6
    );
    verify_mesh(&rig(PLAYER_PART_HAT));
}

/// `LivingEntity.getMainArm()`: the held-item prism rides the dominant arm —
/// left-handed mirrors it to the rig's `LeftArm` (negative X).
#[test]
fn main_hand_left_mirrors_the_held_item_prism() {
    let spec = classify_entity_rig(128).unwrap();
    let rig = |left: bool| {
        build_entity_rig_mesh_with_pose(
            spec,
            EntityRigPose {
                main_hand_item: true,
                main_hand_left: left,
                ..EntityRigPose::default()
            },
        )
    };
    let prism_x = |mesh: &ExtrudedMesh| -> Vec<f32> {
        mesh.quads
            .iter()
            .filter(|quad| quad.tint_index == 18)
            .flat_map(|quad| quad.positions.iter().map(|p| p[0]))
            .collect()
    };
    let right = prism_x(&rig(false));
    let left = prism_x(&rig(true));
    assert!(!right.is_empty() && !left.is_empty());
    assert!(right.iter().all(|x| *x > 0.0), "right hand: {right:?}");
    assert!(left.iter().all(|x| *x < 0.0), "left hand: {left:?}");
    verify_mesh(&rig(true));
}

#[test]
fn non_finite_pose_values_fail_safe_without_panics() {
    let spec = classify_entity_rig(128).unwrap();
    let bad = EntityPose {
        limb_swing: f32::NAN,
        limb_swing_amount: f32::INFINITY,
        head_yaw_deg: f32::NEG_INFINITY,
        head_pitch_deg: f32::NAN,
        swing_progress: f32::INFINITY,
        age_ticks: f32::NAN,
        ..EntityPose::default()
    };
    let expected = build_entity_rig_mesh(spec, EntityPose::default());
    let actual = build_entity_rig_mesh(spec, bad);
    assert_eq!(actual, expected);
    verify_mesh(&actual);
}

#[test]
fn cem_boxes_replace_base_mesh_and_preserve_animation() {
    let spec = classify_entity_rig(128).unwrap();
    let box_part = CemBox::from_model_pixels(
        EntityRigPart::RightArm,
        [4.0, 8.0, -2.0],
        [4.0, 12.0, 4.0],
        [6.0, 20.0, 0.0],
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 16.0, 16.0],
        [64.0, 64.0],
    )
    .unwrap();
    let pose = EntityPose {
        limb_swing_amount: 1.0,
        ..EntityPose::default()
    };
    let overridden = build_entity_from_cem_boxes(spec, pose, &[box_part]);
    assert_eq!(overridden.quad_count(), 6);
    verify_mesh(&overridden);
    assert_ne!(
        overridden,
        build_entity_from_cem_boxes(
            spec,
            EntityPose {
                limb_swing: FRAC_PI_2,
                ..pose
            },
            &[box_part]
        )
    );
    assert_eq!(
        overridden,
        build_entity_from_cem_boxes(spec, pose, &[box_part])
    );
    assert_eq!(
        build_entity_from_cem_boxes(spec, pose, &[]),
        build_entity_rig_mesh(spec, pose)
    );
    let mut invalid = box_part;
    invalid.origin[1] = f32::NAN;
    assert_eq!(
        build_entity_from_cem_boxes(spec, pose, &[invalid]),
        build_entity_rig_mesh(spec, pose)
    );
    assert!(CemBox::from_model_pixels(
        EntityRigPart::Other,
        [0.0; 3],
        [1.0; 3],
        [0.0; 3],
        [0.0; 3],
        [0.0, 0.0, 1.0, 1.0],
        [f32::NAN, 64.0]
    )
    .is_none());
}

#[test]
fn golden_fingerprints_cover_all_eight_templates() {
    let ids = [128_u16, 22, 19, 100, 93, 20, 4, 10];
    let hashes = ids.map(|id| {
        let spec = classify_entity_rig(id).unwrap();
        entity_mesh_fingerprint(&build_entity_rig_mesh(spec, EntityPose::default()))
    });
    assert_eq!(
        hashes,
        // Positions, normals and the per-face Vanilla UV layout are hashed.
        // The player (128) moved when PlayerModel adopted Vanilla 1.21.1's
        // exact `PlayerRenderer.scale(0.9375F)` model-pixel geometry +
        // `HumanoidModel.setupAnim` static `±0.005F` leg yaw/roll.
        [
            6996374252026375369,
            15085160042208170496,
            10736852550645372078,
            // Spider (100) moved when PAR-3 authored Vanilla 1.21.1's 21-part
            // `SpiderModel` silhouette (splayed legs + claws).
            11692723472323213371,
            // Slime (93) moved when the rig grew vanilla's `SlimeOuterLayer`
            // translucent shell quads — the pin now covers them.
            6103862331236024879,
            // Aquatic (20) and ProjectileOrItem (4) moved when Wave 71 upgraded
            // all 130/130 rigs to Vanilla UV atlas layouts; Boat (10) moved
            // when PAR-3 authored Vanilla 1.21.1's 11-part hollow `BoatModel`.
            5673176279704591674,
            4468029731603237717,
            6404829146849605635,
        ]
    );
}

/// Classification coverage guard driven by the generated artifact, not a
/// hand-maintained mob list: `entity_types[].max_health` is emitted only
/// for `LivingEntity` registrations, so it is the artifact's own living/mob
/// split. Every living row — the hostile and passive mobs, the aquatic and
/// ambient creatures, the armor stand, the golems, the villager and the
/// player — must classify into one of the six mob archetypes; every
/// non-living row (projectiles, vehicles, displays, markers) must stay in
/// `ProjectileOrItem`/`VehicleOrHanging`. A mob id drifting into the
/// catch-all, or a projectile claiming a mob rig, fails here; a clean-room
/// checkout skips instead of passing vacuously.
#[test]
fn living_entities_classify_into_mob_archetypes() {
    const MOB_ARCHETYPES: [EntityRigArchetype; 6] = [
        EntityRigArchetype::Biped,
        EntityRigArchetype::Quadruped,
        EntityRigArchetype::Avian,
        EntityRigArchetype::Arthropod,
        EntityRigArchetype::SlimeCube,
        EntityRigArchetype::Aquatic,
    ];
    const NON_LIVING_ARCHETYPES: [EntityRigArchetype; 2] = [
        EntityRigArchetype::ProjectileOrItem,
        EntityRigArchetype::VehicleOrHanging,
    ];
    let Some(facts) = entity_rig_facts() else {
        eprintln!("skip: vanilla_world_facts_1211.json is not generated");
        return;
    };
    if facts.len() < 130 {
        eprintln!("skip: partial EntityRigFacts installed concurrently");
        return;
    }
    let mut living = 0usize;
    for id in 0..=129u16 {
        let Some(row) = facts.entity(id) else {
            continue;
        };
        let spec = classify_entity_rig(id).expect("protocol id must classify");
        if row.max_health.is_some() {
            living += 1;
            assert!(
                MOB_ARCHETYPES.contains(&spec.archetype),
                "{} (id {id}) is a living entity but classified {:?}",
                row.id,
                spec.archetype
            );
        } else {
            assert!(
                NON_LIVING_ARCHETYPES.contains(&spec.archetype),
                "{} (id {id}) is not a living entity but classified {:?}",
                row.id,
                spec.archetype
            );
        }
    }
    // The pinned 1.21.1 jar registers 84 living entity types; a count drift
    // means the extractor's `max_health` field moved, not that the mob set
    // shrank.
    assert_eq!(living, 84, "living entity rows in the pinned artifact");
}
