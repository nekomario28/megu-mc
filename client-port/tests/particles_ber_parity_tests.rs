// SPDX-License-Identifier: LGPL-3.0-or-later

use megu_client_mesh::ber_instancing::{
    build_ber_mesh, build_extended_ber_mesh, BerBellMount, BerChestKind, BerDyeColor, BerSkullKind,
    VanillaBerExtendedKind, VanillaBerExtendedState, VanillaBerFacing, VanillaLevelParticleBurst,
    VanillaParticleKind, VanillaParticlePayload, VanillaParticlePayloadKind, VanillaParticleWorld,
    MAX_VANILLA_PARTICLES, PROTOCOL767_PARTICLE_COUNT, PROTOCOL767_PARTICLE_KINDS,
};
use megu_client_mesh::tactile_effects::{
    FluidEntryBody, GroundSurfaceKind, ImpactMaterial, TactileEffectsConfig, TactileEffectsSim,
    TactileParticleKind, MAX_BLOCK_CRACK_FEEDBACK,
};
use megu_client_mesh::vfx_engine::VfxHardwareTier;

const EXPECTED_PROTOCOL767_NAMES: [&str; PROTOCOL767_PARTICLE_COUNT] = [
    "angry_villager", "block", "block_marker", "bubble", "cloud", "crit", "damage_indicator",
    "dragon_breath", "dripping_lava", "falling_lava", "landing_lava", "dripping_water",
    "falling_water", "dust", "dust_color_transition", "effect", "elder_guardian", "enchanted_hit",
    "enchant", "end_rod", "entity_effect", "explosion_emitter", "explosion", "gust", "small_gust",
    "gust_emitter_large", "gust_emitter_small", "sonic_boom", "falling_dust", "firework", "fishing",
    "flame", "infested", "cherry_leaves", "sculk_soul", "sculk_charge", "sculk_charge_pop",
    "soul_fire_flame", "soul", "flash", "happy_villager", "composter", "heart", "instant_effect",
    "item", "vibration", "item_slime", "item_cobweb", "item_snowball", "large_smoke", "lava",
    "mycelium", "note", "poof", "portal", "rain", "smoke", "white_smoke", "sneeze", "spit",
    "squid_ink", "sweep_attack", "totem_of_undying", "underwater", "splash", "witch", "bubble_pop",
    "current_down", "bubble_column_up", "nautilus", "dolphin", "campfire_cosy_smoke",
    "campfire_signal_smoke", "dripping_honey", "falling_honey", "landing_honey", "falling_nectar",
    "falling_spore_blossom", "ash", "crimson_spore", "warped_spore", "spore_blossom_air",
    "dripping_obsidian_tear", "falling_obsidian_tear", "landing_obsidian_tear", "reverse_portal",
    "white_ash", "small_flame", "snowflake", "dripping_dripstone_lava", "falling_dripstone_lava",
    "dripping_dripstone_water", "falling_dripstone_water", "glow_squid_ink", "glow", "wax_on",
    "wax_off", "electric_spark", "scrape", "shriek", "egg_crack", "dust_plume",
    "trial_spawner_detected_player", "trial_spawner_detected_player_ominous", "vault_connection",
    "dust_pillar", "ominous_spawning", "raid_omen", "trial_omen",
];

fn assert_finite_positions(positions: &[[f32; 3]; 4]) {
    assert!(positions.iter().flatten().all(|v| v.is_finite()));
}

fn quad_area(positions: &[[f32; 3]; 4]) -> f32 {
    let a = [
        positions[1][0] - positions[0][0],
        positions[1][1] - positions[0][1],
        positions[1][2] - positions[0][2],
    ];
    let b = [
        positions[3][0] - positions[0][0],
        positions[3][1] - positions[0][1],
        positions[3][2] - positions[0][2],
    ];
    let cross = [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ];
    (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt()
}

fn representative_states() -> Vec<VanillaBerExtendedState> {
    vec![
        VanillaBerExtendedState::Chest { lid_open: 0.8, double: true, facing: VanillaBerFacing::East, chest: BerChestKind::Trapped },
        VanillaBerExtendedState::Chest { lid_open: 0.4, double: false, facing: VanillaBerFacing::North, chest: BerChestKind::Ender },
        VanillaBerExtendedState::ShulkerBox { open_progress: 0.75, facing: VanillaBerFacing::Up, dye: BerDyeColor::Lime },
        VanillaBerExtendedState::Bed { is_head: true, facing: VanillaBerFacing::South, dye: BerDyeColor::Cyan },
        VanillaBerExtendedState::Bed { is_head: false, facing: VanillaBerFacing::West, dye: BerDyeColor::Black },
        VanillaBerExtendedState::Sign { wall: false, hanging: false, glowing: true, facing_yaw: 0.6 },
        VanillaBerExtendedState::Sign { wall: true, hanging: true, glowing: false, facing_yaw: -1.2 },
        VanillaBerExtendedState::Banner { wall: false, sway_rad: 0.12, facing_yaw: 2.1, dye: BerDyeColor::Blue },
        VanillaBerExtendedState::Banner { wall: true, sway_rad: -0.12, facing_yaw: 0.0, dye: BerDyeColor::Yellow },
        VanillaBerExtendedState::Bell { mount: BerBellMount::Floor, facing: VanillaBerFacing::North, swing_rad: 0.45 },
        VanillaBerExtendedState::Bell { mount: BerBellMount::Wall, facing: VanillaBerFacing::East, swing_rad: -0.45 },
        VanillaBerExtendedState::EnchantingTable { facing_yaw: 0.2, book_yaw_rad: 1.4, page_open: 0.9 },
        VanillaBerExtendedState::Beacon { beam_height: 24.0, active: true, rgb: [0.2, 0.6, 1.0], beam_yaw: 0.8 },
        VanillaBerExtendedState::Conduit { cage_yaw_rad: 1.1, eye_open: 1.0 },
        VanillaBerExtendedState::Campfire { lit: true, item_count: 4, soul: false },
        VanillaBerExtendedState::Campfire { lit: true, item_count: 2, soul: true },
        VanillaBerExtendedState::Lectern { has_book: true, facing: VanillaBerFacing::East },
        VanillaBerExtendedState::DecoratedPot { facing: VanillaBerFacing::South, wobble: 0.08, sherds: [1, 2, 3, 4] },
        VanillaBerExtendedState::BrushableSand { dusted: 3, item_id: 7, facing: VanillaBerFacing::Up },
        VanillaBerExtendedState::BrushableGravel { dusted: 2, item_id: 3, facing: VanillaBerFacing::North },
        VanillaBerExtendedState::TrialSpawner { spin_rad: 1.2, active: true, ominous: true, mob_scale: 0.8 },
        VanillaBerExtendedState::Vault { spin_rad: 2.3, active: true, ominous: false },
        VanillaBerExtendedState::MovingPiston { facing: VanillaBerFacing::East, sticky: true, extension_progress: 0.7 },
        VanillaBerExtendedState::Skull { skull: BerSkullKind::EnderDragon, wall: false, yaw_deg: 75.0, jaw_open: 0.8 },
        VanillaBerExtendedState::Skull { skull: BerSkullKind::Piglin, wall: true, yaw_deg: -30.0, jaw_open: 0.0 },
        VanillaBerExtendedState::ItemFrame { facing: VanillaBerFacing::North, glow: true, rotation: 5 },
        VanillaBerExtendedState::BrewingStand { bottle_mask: 0b101 },
        VanillaBerExtendedState::EndPortal,
        VanillaBerExtendedState::EndGateway { spin_rad: 1.9, active: true },
        VanillaBerExtendedState::EndGateway { spin_rad: 0.0, active: false },
    ]
}

#[test]
fn protocol767_registry_is_contiguous_complete_and_named() {
    assert_eq!(PROTOCOL767_PARTICLE_KINDS.len(), 109);
    for (id, (kind, expected_name)) in PROTOCOL767_PARTICLE_KINDS
        .iter()
        .copied()
        .zip(EXPECTED_PROTOCOL767_NAMES)
        .enumerate()
    {
        assert_eq!(kind.protocol_id() as usize, id, "{expected_name}");
        assert_eq!(kind.registry_name(), expected_name);
        assert_eq!(VanillaParticleKind::from_protocol_id(id as u8), Some(kind));
        assert_eq!(VanillaParticleKind::from_registry_name(expected_name), Some(kind));
        assert_eq!(VanillaParticleKind::from_registry_name(&format!("minecraft:{expected_name}")), Some(kind));
        let spec = kind.spec();
        assert_eq!(spec.protocol_id as usize, id);
        assert_eq!(spec.registry_name, expected_name);
        assert!(spec.min_lifetime_ticks > 0);
        assert!(spec.max_lifetime_ticks >= spec.min_lifetime_ticks);
        // `explosion_emitter` is vanilla's `NO_RENDER` shell
        // (`HugeExplosionSeedParticle`) and is the one kind without a sprite.
        assert_eq!(
            spec.base_radius > 0.0,
            kind != VanillaParticleKind::ExplosionEmitter,
            "{expected_name}"
        );
        assert!(spec.base_radius.is_finite() && spec.base_radius >= 0.0);
        assert!(spec.tint_rgba.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
        assert!(spec.drag_per_sec.is_finite() && spec.gravity_per_sec2.is_finite());
    }
    assert_eq!(VanillaParticleKind::from_protocol_id(109), None);
    assert_eq!(VanillaParticleKind::from_registry_name("not_a_particle"), None);
    assert_eq!(
        VanillaParticleKind::from_registry_name("trial_spawner_detection"),
        Some(VanillaParticleKind::TrialSpawnerDetectedPlayer)
    );
}

#[test]
fn protocol_payload_shapes_are_exact_and_validated() {
    for kind in PROTOCOL767_PARTICLE_KINDS {
        let payload_kind = kind.spec().payload_kind;
        let expected = match kind.registry_name() {
            "block" | "block_marker" | "falling_dust" | "dust_pillar" => VanillaParticlePayloadKind::BlockState,
            "item" => VanillaParticlePayloadKind::ItemStack,
            "dust" => VanillaParticlePayloadKind::Dust,
            "dust_color_transition" => VanillaParticlePayloadKind::DustColorTransition,
            "vibration" => VanillaParticlePayloadKind::Vibration,
            "entity_effect" => VanillaParticlePayloadKind::EntityEffect,
            "sculk_charge" => VanillaParticlePayloadKind::SculkCharge,
            "shriek" => VanillaParticlePayloadKind::Shriek,
            _ => VanillaParticlePayloadKind::None,
        };
        assert_eq!(payload_kind, expected, "{}", kind.registry_name());
    }
    let mut world = VanillaParticleWorld::new();
    assert!(!world.spawn_with_payload(
        VanillaParticleKind::Dust,
        [0.0; 3],
        [0.0; 3],
        [1.0; 4],
        1.0,
        VanillaParticlePayload::BlockState(4),
    ));
    assert!(world.spawn_with_payload(
        VanillaParticleKind::Dust,
        [0.0; 3],
        [0.0; 3],
        [1.0; 4],
        1.0,
        VanillaParticlePayload::Dust { rgb: [0.2, 0.4, 0.8], scale: 2.0 },
    ));
    assert!(!world.spawn_with_payload(
        VanillaParticleKind::Dust,
        [0.0; 3],
        [0.0; 3],
        [1.0; 4],
        1.0,
        VanillaParticlePayload::Dust { rgb: [f32::NAN; 3], scale: 1.0 },
    ));
}

#[test]
fn tactile_impacts_follow_the_protocol_particle_registry() {
    for (id, kind) in PROTOCOL767_PARTICLE_KINDS.into_iter().enumerate() {
        let expected = match id {
            5 | 6 | 17 => Some(ImpactMaterial::CriticalHit),
            22 => Some(ImpactMaterial::OreOrStone),
            _ => None,
        };
        assert_eq!(
            ImpactMaterial::for_vanilla_particle(kind),
            expected,
            "{id}: {kind:?}"
        );
    }
}

#[test]
fn particle_payloads_drive_travel_delay_and_billboard_roll() {
    let mut world = VanillaParticleWorld::new();
    let origin = [2.0, -3.0, 4.0];
    let destination = [6.0, -1.0, 8.0];
    let mut spawn = |kind: VanillaParticleKind, payload| {
        assert!(world.spawn_protocol(kind.protocol_id(), origin, [0.0; 3], 0, payload));
    };
    spawn(
        VanillaParticleKind::Vibration,
        VanillaParticlePayload::Vibration {
            origin,
            destination,
            travel_ticks: 20,
        },
    );
    spawn(
        VanillaParticleKind::Shriek,
        VanillaParticlePayload::Shriek { delay_ticks: 15 },
    );
    spawn(
        VanillaParticleKind::SculkCharge,
        VanillaParticlePayload::SculkCharge {
            roll: std::f32::consts::FRAC_PI_2,
        },
    );
    let right = [1.0, 0.0, 0.0];
    let up = [0.0, 1.0, 0.0];
    let initial = world.billboard_quads(right, up);
    assert_eq!(initial.len(), 2);
    let rolled = &initial[1];
    assert_eq!(rolled.kind, VanillaParticleKind::SculkCharge);
    assert!(rolled.positions[0][0] > origin[0]);
    assert!(rolled.positions[0][1] < origin[1]);

    world.step(0.5);
    let traveling = &world.particles()[0];
    assert_eq!(traveling.pos, [4.0, -2.0, 6.0]);
    assert_eq!(traveling.vel, [4.0, 2.0, 4.0]);
    assert!(world
        .billboard_quads(right, up)
        .iter()
        .all(|q| q.kind != VanillaParticleKind::Shriek));
    world.step(0.3);
    assert!(world
        .billboard_quads(right, up)
        .iter()
        .any(|q| q.kind == VanillaParticleKind::Shriek));
    world.step(0.2);
    assert!(world
        .particles()
        .iter()
        .all(|p| p.kind != VanillaParticleKind::Vibration));
}

#[test]
fn shulker_lid_moves_along_facing_and_has_separate_face_uvs() {
    for (facing, axis, sign) in [
        (VanillaBerFacing::Up, 1, 1.0),
        (VanillaBerFacing::Down, 1, -1.0),
        (VanillaBerFacing::East, 0, 1.0),
        (VanillaBerFacing::West, 0, -1.0),
        (VanillaBerFacing::South, 2, 1.0),
        (VanillaBerFacing::North, 2, -1.0),
    ] {
        let state = |open_progress| VanillaBerExtendedState::ShulkerBox {
            facing,
            open_progress,
            dye: BerDyeColor::Cyan,
        };
        let closed = build_extended_ber_mesh(VanillaBerExtendedKind::ShulkerBox, state(0.0));
        let open = build_extended_ber_mesh(VanillaBerExtendedKind::ShulkerBox, state(1.0));
        let lid_center = |mesh: &megu_client_mesh::vanilla_plus_3d::ExtrudedMesh| {
            let lid = &mesh.quads[12..18];
            lid.iter()
                .flat_map(|q| q.positions)
                .map(|p| p[axis])
                .sum::<f32>()
                / 24.0
        };
        assert!(((lid_center(&open) - lid_center(&closed)) * sign - 0.14).abs() < 1e-5);
        for (i, face) in open.quads[..6].iter().enumerate() {
            assert_eq!(face.tint_index, BerDyeColor::Cyan.tint_index());
            assert!(face.uv.iter().flatten().all(|v| (0.0..=1.0).contains(v)));
            assert!(open.quads[..i].iter().all(|earlier| earlier.uv != face.uv));
        }
    }
}

#[test]
fn all_protocol_particles_simulate_and_billboard_without_degenerates() {
    let mut world = VanillaParticleWorld::new();
    for kind in PROTOCOL767_PARTICLE_KINDS {
        assert!(world.spawn_protocol(
            kind.protocol_id(),
            [0.25, 1.5, -0.5],
            [0.15, 0.4, -0.1],
            0x1234_5678 + u64::from(kind.protocol_id()),
            VanillaParticlePayload::None,
        ));
    }
    assert_eq!(world.len(), PROTOCOL767_PARTICLE_COUNT);
    // Nothing has ticked yet, so each kind still contributes exactly one
    // billboard — except the emitter, which vanilla renders as nothing.
    assert_eq!(
        world
            .billboard_quads([1.0, 0.0, 0.0], [0.0, 1.0, 0.0])
            .len(),
        PROTOCOL767_PARTICLE_COUNT - 1
    );
    world.step(1.0 / 60.0);
    world.step(1.0 / 30.0);
    let quads = world.billboard_quads([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
    assert!(
        quads
            .iter()
            .all(|quad| quad.kind != VanillaParticleKind::ExplosionEmitter),
        "explosion_emitter must never render a sprite of its own"
    );
    assert!(quads.len() >= PROTOCOL767_PARTICLE_COUNT - 1);
    for quad in quads {
        assert_finite_positions(&quad.positions);
        assert!(quad.color.iter().all(|v| v.is_finite()));
        assert!(quad_area(&quad.positions) > 1.0e-8, "{:?}", quad.kind);
    }
    let axes = VanillaParticleWorld::billboard_axes([1.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
    assert!(axes.0.iter().chain(axes.1.iter()).all(|v| v.is_finite()));
}

#[test]
fn particle_pool_is_bounded_fifo_and_rejects_nan() {
    let mut world = VanillaParticleWorld::new();
    assert!(!world.spawn(
        VanillaParticleKind::Flame,
        [f32::NAN, 0.0, 0.0],
        [0.0; 3],
        [1.0; 4],
        1.0,
    ));
    for i in 0..(MAX_VANILLA_PARTICLES + 257) {
        assert!(world.spawn(
            VanillaParticleKind::Smoke,
            [i as f32 * 0.001, 0.0, 0.0],
            [0.0, 0.1, 0.0],
            [1.0; 4],
            60.0,
        ));
    }
    assert_eq!(world.len(), MAX_VANILLA_PARTICLES);
    assert_eq!(world.particles()[0].pos[0], 257.0 * 0.001);
}

#[test]
fn extended_ber_catalog_covers_all_kinds_and_states() {
    for state in representative_states() {
        let kind = state.kind();
        let mesh = build_extended_ber_mesh(kind, state);
        assert!(!mesh.quads.is_empty(), "{kind:?}");
        assert!(mesh.quads.len() <= megu_client_mesh::vanilla_plus_3d::MAX_UPGRADE_QUADS);
        for quad in &mesh.quads {
            assert!(quad.positions.iter().flatten().all(|v| v.is_finite()));
            assert!(quad_area(&quad.positions) > 1.0e-8, "{kind:?} degenerate quad");
        }
        let generic = build_ber_mesh(kind, state);
        assert_eq!(generic, mesh);
    }
    for kind in megu_client_mesh::ber_instancing::VANILLA_EXTENDED_BER_KINDS {
        assert!(representative_states().iter().any(|state| state.kind() == kind), "missing {kind:?}");
    }
}

#[test]
fn ber_animation_state_changes_geometry_and_materials() {
    let chest_closed = build_extended_ber_mesh(
        VanillaBerExtendedKind::Chest,
        VanillaBerExtendedState::Chest { lid_open: 0.0, double: false, facing: VanillaBerFacing::North, chest: BerChestKind::Normal },
    );
    let chest_open = build_extended_ber_mesh(
        VanillaBerExtendedKind::Chest,
        VanillaBerExtendedState::Chest { lid_open: 1.0, double: false, facing: VanillaBerFacing::North, chest: BerChestKind::Normal },
    );
    assert_ne!(chest_closed, chest_open);

    let mut dye_tints = std::collections::BTreeSet::new();
    for dye in BerDyeColor::ALL {
        let mesh = build_extended_ber_mesh(
            VanillaBerExtendedKind::ShulkerBox,
            VanillaBerExtendedState::ShulkerBox { open_progress: 0.2, facing: VanillaBerFacing::Up, dye },
        );
        assert!(mesh.quads.iter().any(|q| q.tint_index == dye.tint_index()));
        dye_tints.insert(dye.tint_index());
    }
    assert_eq!(dye_tints.len(), 16);

    let piston_in = build_extended_ber_mesh(
        VanillaBerExtendedKind::MovingPiston,
        VanillaBerExtendedState::MovingPiston { facing: VanillaBerFacing::North, sticky: true, extension_progress: 0.0 },
    );
    let piston_out = build_extended_ber_mesh(
        VanillaBerExtendedKind::MovingPiston,
        VanillaBerExtendedState::MovingPiston { facing: VanillaBerFacing::North, sticky: true, extension_progress: 1.0 },
    );
    assert_ne!(piston_in, piston_out);

    for stage in 0..=3 {
        let mesh = build_extended_ber_mesh(
            VanillaBerExtendedKind::BrushableSand,
            VanillaBerExtendedState::BrushableSand { dusted: stage, item_id: 2, facing: VanillaBerFacing::Up },
        );
        assert!(!mesh.quads.is_empty());
    }

    let shulker_closed = build_extended_ber_mesh(
        VanillaBerExtendedKind::ShulkerBox,
        VanillaBerExtendedState::ShulkerBox { open_progress: 0.0, facing: VanillaBerFacing::Up, dye: BerDyeColor::Red },
    );
    let shulker_spun = build_extended_ber_mesh(
        VanillaBerExtendedKind::ShulkerBox,
        VanillaBerExtendedState::ShulkerBox { open_progress: 1.0, facing: VanillaBerFacing::Up, dye: BerDyeColor::Red },
    );
    assert_ne!(shulker_closed, shulker_spun);

    let beam_a = build_extended_ber_mesh(
        VanillaBerExtendedKind::Beacon,
        VanillaBerExtendedState::Beacon { beam_height: 8.0, active: true, rgb: [1.0; 3], beam_yaw: 0.0 },
    );
    let beam_b = build_extended_ber_mesh(
        VanillaBerExtendedKind::Beacon,
        VanillaBerExtendedState::Beacon { beam_height: 8.0, active: true, rgb: [1.0; 3], beam_yaw: 0.4 },
    );
    assert_ne!(beam_a, beam_b);
    assert!(beam_a.quads.iter().flat_map(|q| q.positions.iter().flatten()).any(|v| *v > 8.0));

    let spawner_a = build_extended_ber_mesh(
        VanillaBerExtendedKind::TrialSpawner,
        VanillaBerExtendedState::TrialSpawner { spin_rad: 0.0, active: true, ominous: false, mob_scale: 0.8 },
    );
    let spawner_b = build_extended_ber_mesh(
        VanillaBerExtendedKind::TrialSpawner,
        VanillaBerExtendedState::TrialSpawner { spin_rad: 0.9, active: true, ominous: false, mob_scale: 0.8 },
    );
    assert_ne!(spawner_a, spawner_b);

    for skull in [
        BerSkullKind::Player, BerSkullKind::Skeleton, BerSkullKind::WitherSkeleton,
        BerSkullKind::Zombie, BerSkullKind::Creeper, BerSkullKind::Piglin, BerSkullKind::EnderDragon,
    ] {
        let mesh = build_extended_ber_mesh(
            VanillaBerExtendedKind::Skull,
            VanillaBerExtendedState::Skull { skull, wall: false, yaw_deg: 0.0, jaw_open: 0.5 },
        );
        assert!(!mesh.quads.is_empty());
    }
}

#[test]
fn vanilla_tactile_feedback_is_available_when_cosmetic_preset_is_off() {
    let mut sim = TactileEffectsSim::new(TactileEffectsConfig::default(), VfxHardwareTier::Balanced);
    assert!(!sim.config().preset.is_active());
    let pos = [4.0, 65.0, -3.0];
    for stage in 0..=9 {
        assert!(sim.set_block_crack_stage(pos, [0.0, 1.0, 0.0], stage));
        assert_eq!(sim.crack_feedback()[0].stage, stage);
        assert_eq!(sim.crack_feedback()[0].progress(), f32::from(stage) / 10.0);
    }
    assert!(sim.emit_block_break_debris(pos, [0.4, 0.3, 0.2], 12, 7) > 0);
    assert!(sim.emit_footstep_dust(pos, GroundSurfaceKind::Sand, 8) > 0);
    assert!(sim.emit_landing_puffs(pos, GroundSurfaceKind::Gravel, 8.0, 9) > 0);
    assert!(sim.emit_water_entry_splash(pos, 5.0, FluidEntryBody::PlayerOrMediumMob, 10) > 0);
    assert!(sim.emit_sword_sweep_arc(pos, 0.4, 1.0, 11) == 7);
    assert!(sim.emit_critical_hit_sparks(pos, 12) == 8);
    assert!(sim.emit_mace_smash_shockwave(pos, 12.0, 13) > 0);
    assert!(sim.particles().iter().any(|p| matches!(p.kind, TactileParticleKind::BlockBreakDebris)));
    assert!(sim.particles().iter().any(|p| matches!(p.kind, TactileParticleKind::SwordSweepArc)));
    assert!(sim.particles().iter().any(|p| matches!(p.kind, TactileParticleKind::CriticalHitSpark)));
    assert!(sim.particles().iter().any(|p| matches!(p.kind, TactileParticleKind::MaceSmashShockwaveRing { .. })));
    assert!(sim.len() <= sim.particle_cap());
    sim.step(1.0 / 20.0);
    assert!(sim.particles().iter().all(|p| p.pos.iter().chain(p.vel.iter()).all(|v| v.is_finite())));
}

#[test]
fn crack_feedback_capacity_is_bounded() {
    let mut sim = TactileEffectsSim::default();
    for i in 0..(MAX_BLOCK_CRACK_FEEDBACK + 4) {
        assert!(sim.set_block_crack_stage([i as f32, 0.0, 0.0], [0.0, 1.0, 0.0], i as u8));
    }
    assert_eq!(sim.crack_feedback().len(), MAX_BLOCK_CRACK_FEEDBACK);
    assert_eq!(sim.crack_feedback()[0].pos[0], 4.0);
}

#[test]
fn rotating_ber_parts_stay_finite_nondegenerate_across_animation_range() {
    use megu_client_mesh::ber_instancing::VanillaBerExtendedState as S;
    for step in 0..=16 {
        let f = step as f32 / 16.0;
        let angle = f * std::f32::consts::TAU;
        let states = [
            S::ShulkerBox { open_progress: f, facing: VanillaBerFacing::Up, dye: BerDyeColor::Red },
            S::Sign { wall: false, hanging: false, glowing: false, facing_yaw: angle },
            S::Banner { wall: false, sway_rad: f - 0.5, facing_yaw: angle, dye: BerDyeColor::White },
            S::EnchantingTable { facing_yaw: angle, book_yaw_rad: angle * 1.7, page_open: f },
            S::Beacon { beam_height: 12.0, active: true, rgb: [1.0, 0.2, 0.2], beam_yaw: angle },
            S::Conduit { cage_yaw_rad: angle, eye_open: f },
            S::TrialSpawner { spin_rad: angle, active: true, ominous: step % 2 == 0, mob_scale: 0.2 + 0.8 * f },
            S::Vault { spin_rad: angle, active: true, ominous: step % 2 == 0 },
            S::Skull { skull: BerSkullKind::EnderDragon, wall: step % 2 == 0, yaw_deg: angle.to_degrees(), jaw_open: f },
        ];
        for state in states {
            let mesh = build_extended_ber_mesh(state.kind(), state);
            assert!(!mesh.quads.is_empty(), "{state:?}");
            for quad in &mesh.quads {
                assert!(quad.positions.iter().flatten().all(|v| v.is_finite()));
                assert!(quad_area(&quad.positions) > 1.0e-8, "{state:?} degenerate at step {step}");
            }
        }
    }
}

#[test]
fn extended_ber_classifier_covers_vanilla_registry_families() {
    use megu_client_mesh::ber_instancing::{
        classify_vanilla_ber_extended, default_extended_ber_state,
    };
    let cases = [
        ("minecraft:chest", VanillaBerExtendedKind::Chest),
        ("trapped_chest", VanillaBerExtendedKind::Chest),
        ("ender_chest", VanillaBerExtendedKind::Chest),
        ("red_shulker_box", VanillaBerExtendedKind::ShulkerBox),
        ("red_bed", VanillaBerExtendedKind::Bed),
        ("oak_sign", VanillaBerExtendedKind::Sign),
        ("oak_wall_sign", VanillaBerExtendedKind::Sign),
        ("oak_hanging_sign", VanillaBerExtendedKind::Sign),
        ("red_banner", VanillaBerExtendedKind::Banner),
        ("red_wall_banner", VanillaBerExtendedKind::Banner),
        ("bell", VanillaBerExtendedKind::Bell),
        ("enchanting_table", VanillaBerExtendedKind::EnchantingTable),
        ("beacon", VanillaBerExtendedKind::Beacon),
        ("conduit", VanillaBerExtendedKind::Conduit),
        ("soul_campfire", VanillaBerExtendedKind::Campfire),
        ("lectern", VanillaBerExtendedKind::Lectern),
        ("decorated_pot", VanillaBerExtendedKind::DecoratedPot),
        ("suspicious_sand", VanillaBerExtendedKind::BrushableSand),
        ("suspicious_gravel", VanillaBerExtendedKind::BrushableGravel),
        ("trial_spawner", VanillaBerExtendedKind::TrialSpawner),
        ("vault", VanillaBerExtendedKind::Vault),
        ("moving_piston", VanillaBerExtendedKind::MovingPiston),
        ("piston_head", VanillaBerExtendedKind::MovingPiston),
        ("minecraft:piston", VanillaBerExtendedKind::MovingPiston),
        ("end_portal", VanillaBerExtendedKind::EndPortal),
        ("minecraft:end_gateway", VanillaBerExtendedKind::EndGateway),
        ("dragon_head", VanillaBerExtendedKind::Skull),
        ("piglin_wall_head", VanillaBerExtendedKind::Skull),
        ("brewing_stand", VanillaBerExtendedKind::BrewingStand),
    ];
    for (id, kind) in cases {
        assert_eq!(classify_vanilla_ber_extended(id), Some(kind), "{id}");
        let state = default_extended_ber_state(kind);
        assert_eq!(state.kind(), kind);
        if matches!(
            kind,
            VanillaBerExtendedKind::Lectern
                | VanillaBerExtendedKind::Campfire
                | VanillaBerExtendedKind::Beacon
        ) {
            // All three are state-gated in Vanilla: `LecternRenderer.render`
            // returns before drawing when `HAS_BOOK` is false,
            // `CampfireRenderer.render` draws only the slots of `Items`, and
            // `BeaconRenderer.render` draws one beam per
            // `BeaconBlockEntity` beam section, which an unpowered beacon has
            // none of. The stateless template is therefore legitimately empty
            // and the positive cases live in
            // `ber_draws_only_what_the_block_model_does_not`.
            continue;
        }
        assert!(
            !build_extended_ber_mesh(kind, state).quads.is_empty(),
            "{id}"
        );
    }
    assert_eq!(classify_vanilla_ber_extended("minecraft:stone"), None);
}

/// A BER draws only the part its block model does not.
///
/// The jar is the contract, and both halves are checkable from it:
///
/// * `models/block/lectern.json` carries 3 elements and
///   `LecternRenderer.render` (`ghk.a`) opens with
///   `if (!state.getValue(LecternBlock.HAS_BOOK)) return;` before drawing the
///   single `BookModel` with `EnchantTableRenderer.BOOK_LOCATION`.
/// * `models/block/enchanting_table.json` carries 1 element and
///   `EnchantTableRenderer.render` (`ghi.a`) draws the book at
///   `translate(0.5, 0.75, 0.5)` + `Mth.sin(f * 0.1f) * 0.01f` and nothing
///   else.
/// * `models/block/beacon.json` carries 3 elements and `BeaconRenderer`
///   draws only the beam, coloured by the packed rgb the block entity
///   reports.
/// * `models/block/template_campfire.json` carries 7 elements and
///   `CampfireRenderer.render` (`ghe.a`) walks `Items` — four `ber_box`es and
///   nothing else. A soul campfire is that same model with
///   `fire`/`lit_log` swapped for `soul_fire`/`soul_lit_log`, so it has no
///   renderer branch of its own.
///
/// Drawing the model-owned body here would put a second copy inside the jar
/// model's own volume, and the depth winner would decide which one is seen.
#[test]
fn ber_draws_only_what_the_block_model_does_not() {
    use megu_client_mesh::ber_instancing::{ber_packed_rgb, BER_PACKED_RGB_FLAG};

    let tints = |kind: VanillaBerExtendedKind, state: VanillaBerExtendedState| -> Vec<i32> {
        let mut ids: Vec<i32> = build_extended_ber_mesh(kind, state)
            .quads
            .iter()
            .map(|quad| quad.tint_index)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    };

    let book_only = vec![62, 63];
    assert_eq!(
        tints(
            VanillaBerExtendedKind::Lectern,
            VanillaBerExtendedState::Lectern {
                has_book: true,
                facing: VanillaBerFacing::South
            }
        ),
        book_only,
        "a lectern with a book emits the book and no base, column or desk"
    );
    assert!(
        tints(
            VanillaBerExtendedKind::Lectern,
            VanillaBerExtendedState::Lectern {
                has_book: false,
                facing: VanillaBerFacing::South
            }
        )
        .is_empty(),
        "`LecternRenderer` returns before drawing when `HAS_BOOK` is false"
    );

    assert_eq!(
        tints(
            VanillaBerExtendedKind::EnchantingTable,
            VanillaBerExtendedState::EnchantingTable {
                facing_yaw: 0.0,
                book_yaw_rad: 0.0,
                page_open: 0.5
            }
        ),
        vec![42, 43],
        "an enchanting table emits the book and no table body"
    );

    let beam = tints(
        VanillaBerExtendedKind::Beacon,
        VanillaBerExtendedState::Beacon {
            beam_height: 12.0,
            active: true,
            rgb: [1.0, 0.0, 0.0],
            beam_yaw: 0.0,
        },
    );
    assert!(
        !beam.is_empty() && beam.iter().all(|id| id & BER_PACKED_RGB_FLAG != 0),
        "an active beacon emits only the packed-colour beam, got {beam:?}"
    );
    assert_eq!(
        beam,
        vec![ber_packed_rgb([1.0, 0.0, 0.0])],
        "the beam's material is the block entity's own colour word"
    );
    assert!(
        tints(
            VanillaBerExtendedKind::Beacon,
            VanillaBerExtendedState::Beacon {
                beam_height: 12.0,
                active: false,
                rgb: [1.0, 0.0, 0.0],
                beam_yaw: 0.0
            }
        )
        .is_empty(),
        "an inactive beacon draws no beam and owns no base geometry"
    );

    for soul in [false, true] {
        assert_eq!(
            tints(
                VanillaBerExtendedKind::Campfire,
                VanillaBerExtendedState::Campfire {
                    lit: true,
                    item_count: 2,
                    soul
                }
            ),
            vec![55, 56],
            "a campfire emits one box per held item; soul={soul} is a \
             block-model texture swap, not a renderer branch"
        );
        assert!(
            tints(
                VanillaBerExtendedKind::Campfire,
                VanillaBerExtendedState::Campfire {
                    lit: true,
                    item_count: 0,
                    soul
                }
            )
            .is_empty(),
            "an empty campfire has no BER geometry; soul={soul}"
        );
    }
}

/// R-1: a catalogue mesh names a material per quad, and the ids must be the
/// distinct per-part selectors Vanilla's `MultiBufferSource` would use — one
/// per chest type, one per pot side sherd, and a packed rgb word for a beacon
/// beam rather than a sheet id.
#[test]
fn extended_ber_meshes_emit_per_part_material_ids() {
    use megu_client_mesh::ber_instancing::{
        ber_packed_rgb, VanillaBerExtendedState, BER_PACKED_RGB_FLAG,
    };
    let pot = build_extended_ber_mesh(
        VanillaBerExtendedKind::DecoratedPot,
        VanillaBerExtendedState::DecoratedPot {
            facing: VanillaBerFacing::North,
            wobble: 0.0,
            sherds: [1, 2, 3, 4],
        },
    );
    let mut side_ids: Vec<i32> = pot
        .quads
        .iter()
        .map(|quad| quad.tint_index)
        .filter(|id| *id >= 140)
        .collect();
    side_ids.sort_unstable();
    side_ids.dedup();
    assert_eq!(
        side_ids,
        vec![141, 158, 175, 192],
        "one material per pot side, keyed by sherd"
    );
    assert!(pot.quads.iter().any(|quad| quad.tint_index == 64));

    let ender = build_extended_ber_mesh(
        VanillaBerExtendedKind::Chest,
        VanillaBerExtendedState::Chest {
            lid_open: 0.5,
            double: false,
            facing: VanillaBerFacing::North,
            chest: BerChestKind::Ender,
        },
    );
    assert!(ender.quads.iter().any(|quad| quad.tint_index == 12));
    assert!(ender.quads.iter().any(|quad| quad.tint_index == 14));
    assert!(!ender.quads.iter().any(|quad| quad.tint_index == 10));

    let beam = build_extended_ber_mesh(
        VanillaBerExtendedKind::Beacon,
        VanillaBerExtendedState::Beacon {
            beam_height: 4.0,
            active: true,
            rgb: [1.0, 0.0, 0.0],
            beam_yaw: 0.0,
        },
    );
    let packed: Vec<i32> = beam
        .quads
        .iter()
        .map(|quad| quad.tint_index)
        .filter(|id| id & BER_PACKED_RGB_FLAG != 0)
        .collect();
    assert_eq!(packed.first().copied(), Some(ber_packed_rgb([1.0, 0.0, 0.0])));
}

#[test]
fn vfx_adapter_preserves_protocol_lifetime_bounds_and_fullbright_flags() {
    use megu_client_mesh::vfx_engine::{vanilla_particle_emitter_spec, vanilla_particle_is_fullbright};
    for kind in PROTOCOL767_PARTICLE_KINDS {
        let spec = vanilla_particle_emitter_spec(kind, [0.0; 3], [0.0; 3]);
        assert_eq!(spec.particle_lifetime_ticks, kind.spec().max_lifetime_ticks);
        assert!(spec.drag.is_finite() && (0.0..=1.0).contains(&spec.drag));
        assert!(spec.gravity_per_tick.is_finite());
        // `explosion_emitter` has no sprite of its own, so its size curve
        // legitimately starts at zero.
        assert_eq!(
            spec.size.sample(0.0) > 0.0,
            kind != VanillaParticleKind::ExplosionEmitter,
            "{}",
            kind.registry_name()
        );
        assert_eq!(vanilla_particle_is_fullbright(kind), kind.spec().fullbright, "{}", kind.registry_name());
    }
}

/// One `level_particles` body with no particle-specific payload.
fn level_particle_burst(
    protocol_id: u8,
    pos: [f64; 3],
    spread: [f32; 3],
    max_speed: f32,
    count: i32,
    seed: u64,
) -> VanillaLevelParticleBurst {
    VanillaLevelParticleBurst {
        protocol_id,
        pos,
        spread,
        max_speed,
        count,
        seed,
        payload: VanillaParticlePayload::None,
    }
}

/// `count == 0` is vanilla's directional burst: one particle exactly at the
/// packet position, velocity `max_speed * (xDist, yDist, zDist)`.
#[test]
fn level_particle_packet_count_zero_spawns_the_directional_burst() {
    let mut world = VanillaParticleWorld::new();
    assert_eq!(
        world.spawn_level_particle(level_particle_burst(
            31,
            [1.0, 64.0, -2.0],
            [0.25, -0.5, 1.0],
            0.4,
            0,
            7,
        )),
        1
    );
    assert_eq!(world.len(), 1);
    let particle = world.particles().front().unwrap();
    assert_eq!(particle.kind, VanillaParticleKind::Flame);
    assert_eq!(particle.pos, [1.0, 64.0, -2.0]);
    assert_eq!(particle.vel, [0.1, -0.2, 0.4]);
}

/// `count > 0` draws six independent standard normals per particle: three
/// position offsets scaled by the axis spread, three velocities scaled by
/// `max_speed` (`ClientPacketListener.handleParticleEvent`).
#[test]
fn level_particle_packet_burst_draws_six_standard_normals() {
    let mut world = VanillaParticleWorld::new();
    let count = 4096;
    assert_eq!(
        world.spawn_level_particle(level_particle_burst(
            55,
            [0.0; 3],
            [0.5; 3],
            0.25,
            count,
            0x5eed,
        )),
        count as usize
    );
    assert_eq!(world.len(), count as usize);
    let mut sum = [0.0f64; 6];
    let mut squares = [0.0f64; 6];
    for particle in world.particles() {
        let channels = [
            f64::from(particle.pos[0]) / 0.5,
            f64::from(particle.pos[1]) / 0.5,
            f64::from(particle.pos[2]) / 0.5,
            f64::from(particle.vel[0]) / 0.25,
            f64::from(particle.vel[1]) / 0.25,
            f64::from(particle.vel[2]) / 0.25,
        ];
        for (channel, value) in channels.into_iter().enumerate() {
            sum[channel] += value;
            squares[channel] += value * value;
        }
    }
    for channel in 0..6 {
        let mean = sum[channel] / f64::from(count);
        let variance = squares[channel] / f64::from(count) - mean * mean;
        assert!(mean.abs() < 0.1, "channel {channel} mean {mean}");
        assert!(
            (0.8..1.2).contains(&variance),
            "channel {channel} variance {variance}"
        );
    }
}

/// Unknown ids, non-finite packet fields and a negative count spawn nothing,
/// and the per-packet loop is bounded by the store cap.
#[test]
fn level_particle_packet_bounds_ids_count_and_input() {
    let mut world = VanillaParticleWorld::new();
    for (id, pos, count) in [
        (109u8, [0.0, 0.0, 0.0], 4i32),
        (5, [f64::NAN, 0.0, 0.0], 4),
        (5, [0.0, 0.0, 0.0], -1),
    ] {
        assert_eq!(
            world.spawn_level_particle(level_particle_burst(id, pos, [0.5; 3], 0.25, count, 1)),
            0,
            "id {id} count {count} pos {pos:?}"
        );
    }
    assert!(world.is_empty());
    assert_eq!(
        world.spawn_level_particle(level_particle_burst(
            5,
            [0.0; 3],
            [0.0; 3],
            0.0,
            i32::MAX,
            1,
        )),
        MAX_VANILLA_PARTICLES
    );
    assert_eq!(world.len(), MAX_VANILLA_PARTICLES);
}

/// The jitter stream is deterministic per seed (replayable packets) and
/// distinct between seeds (two identical packets still differ).
#[test]
fn level_particle_packet_jitter_is_deterministic_per_seed() {
    let sample = |seed: u64| {
        let mut world = VanillaParticleWorld::new();
        world.spawn_level_particle(level_particle_burst(
            21,
            [0.0; 3],
            [1.0; 3],
            0.5,
            8,
            seed,
        ));
        world
            .particles()
            .iter()
            .map(|particle| (particle.pos, particle.vel))
            .collect::<Vec<_>>()
    };
    assert_eq!(sample(99), sample(99));
    assert_ne!(sample(99), sample(100));
}

/// `HugeExplosionSeedParticle` (`explosion_emitter`): eight ticks of life,
/// six `explosion` children per tick, each axis offset by `(rand - rand) * 4.0`,
/// and no sprite of its own — vanilla registers it `NO_RENDER`.
#[test]
fn explosion_emitter_spawns_six_children_per_tick_and_renders_nothing() {
    let mut world = VanillaParticleWorld::new();
    let emitter = VanillaParticleKind::ExplosionEmitter;
    assert!(world.spawn_protocol(
        emitter.protocol_id(),
        [4.0, 70.0, -2.0],
        [1.0, 0.0, 0.0],
        0x5eed,
        VanillaParticlePayload::None,
    ));
    assert!(world.billboard_quads([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]).is_empty());
    assert_eq!(world.particles().front().unwrap().max_age_secs, 0.4);

    // One 20 Hz step per tick. No child can expire before its sixth tick, so
    // the first six ticks count exactly: six children per tick plus the seed.
    for tick in 1..=6 {
        world.step(0.05);
        assert_eq!(
            world.len(),
            tick * 6 + 1,
            "tick {tick} must add exactly six children"
        );
    }
    // The seed emits its last six on the tick that also removes it.
    world.step(0.05);
    world.step(0.05);
    assert!(
        world
            .particles()
            .iter()
            .all(|particle| particle.kind != emitter),
        "the seed removes itself at eight ticks"
    );
    assert!(
        (36..=48).contains(&world.len()),
        "eight ticks of six children, less any that already expired: {}",
        world.len()
    );
    for particle in world.particles() {
        assert_eq!(particle.kind, VanillaParticleKind::Explosion);
        for axis in 0..3 {
            assert!(
                (particle.pos[axis] - [4.0, 70.0, -2.0][axis]).abs() <= 4.0,
                "child offset on axis {axis} stays inside the triangular ±4 spread"
            );
        }
        // Vanilla passes `age / lifetime` as `xd` and discards the velocity.
        assert!(particle.vel.iter().all(|value| *value == 0.0));
    }
    // Every child is gone two seconds later, and no further one appears.
    for _ in 0..40 {
        world.step(0.05);
    }
    assert!(world.is_empty());
}

/// `HugeExplosionParticle` (`explosion`): `lifetime = 6 + rand(4)`, one grey
/// `0.4 + rand * 0.6` for all three channels, full-bright, static, and a
/// constant `2.0F * (1.0F - xd * 0.5F)` quad size taken from `xd`.
#[test]
fn huge_explosion_particle_takes_its_quad_size_from_the_spawn_velocity() {
    let mut world = VanillaParticleWorld::new();
    let explosion = VanillaParticleKind::Explosion;
    assert!(world.spawn_protocol(
        explosion.protocol_id(),
        [0.0, 64.0, 0.0],
        [0.0, 0.0, 0.0],
        7,
        VanillaParticlePayload::None,
    ));
    assert!(world.spawn_protocol(
        explosion.protocol_id(),
        [8.0, 64.0, 0.0],
        [1.0, 0.0, 0.0],
        11,
        VanillaParticlePayload::None,
    ));
    let particles = world.particles();
    let (fresh, spent) = (particles[0].clone(), particles[1].clone());
    assert!((6..=9).contains(&((fresh.max_age_secs * 20.0).round() as i32)));
    assert!((6..=9).contains(&((spent.max_age_secs * 20.0).round() as i32)));
    assert_eq!(fresh.vel, [0.0; 3]);
    assert!(fresh.color[..3].iter().all(|channel| (0.4..=1.0).contains(channel)));
    assert_eq!(fresh.color[0], fresh.color[1]);
    assert_eq!(fresh.color[1], fresh.color[2]);
    assert!(explosion.spec().fullbright);

    let half = |world: &VanillaParticleWorld, index: usize| {
        world.particles()[index].billboard_half_size()
    };
    // `xd = 0` keeps vanilla's full `2.0` half size, `xd = 1.0` halves it.
    assert!((half(&world, 0) - 2.0).abs() < 1.0e-5);
    assert!((half(&world, 1) - 1.0).abs() < 1.0e-5);
    assert_eq!(
        world
            .billboard_quads([1.0, 0.0, 0.0], [0.0, 1.0, 0.0])
            .len(),
        2
    );

    // Static and unshrinking: the quad size does not follow the age.
    for _ in 0..2 {
        world.step(0.05);
    }
    assert!((half(&world, 0) - 2.0).abs() < 1.0e-5);
    assert!((world.particles()[0].pos[0] - 0.0).abs() < 1.0e-5);
}

/// Dust-family payload colours are gamma-encoded bytes on the wire
/// (`DustParticleOptions` builds `red/255, green/255, blue/255`) and vanilla
/// multiplies them into a gamma sprite. The sprite here is sRGB-decoded, so the
/// payload lanes have to cross the boundary once, at the producer, while the
/// alpha lane never does.
#[test]
fn dust_payload_colours_are_decoded_into_linear_light() {
    let spawn_dust = |rgb: [f32; 3]| {
        let mut world = VanillaParticleWorld::new();
        let burst = VanillaLevelParticleBurst {
            protocol_id: VanillaParticleKind::Dust.protocol_id(),
            pos: [0.0; 3],
            spread: [0.0; 3],
            max_speed: 0.0,
            count: 0,
            seed: 11,
            payload: VanillaParticlePayload::Dust { rgb, scale: 1.0 },
        };
        assert_eq!(world.spawn_level_particle(burst), 1);
        world.particles().front().cloned().expect("spawned")
    };
    // Pure red is invariant under the transfer; a mid grey is not.
    let red = spawn_dust([1.0, 0.0, 0.0]);
    assert_eq!(red.color[0], 1.0);
    assert_eq!(red.color[1], 0.0);
    let grey = spawn_dust([0.501_960_8, 0.501_960_8, 0.501_960_8]);
    // 0x80 sRGB is 0.2159 in linear light, not 0.502.
    assert!(
        (grey.color[0] - 0.215_860_5).abs() < 1.0e-5,
        "{:?}",
        grey.color
    );
    assert_eq!(grey.color[3], 1.0);
    let aged = grey.color_at_age();
    assert!((aged[0] - 0.215_860_5).abs() < 1.0e-5, "{aged:?}");
    assert_eq!(aged[3], grey.color[3]);
}

/// `dust_color_transition` interpolates the two payload colours in vanilla's
/// gamma space and decodes the interpolated value, so the transition timing is
/// unchanged and only the space of the multiply moves.
#[test]
fn dust_color_transition_decodes_after_the_vanilla_interpolation() {
    let mut world = VanillaParticleWorld::new();
    let burst = VanillaLevelParticleBurst {
        protocol_id: VanillaParticleKind::DustColorTransition.protocol_id(),
        pos: [0.0; 3],
        spread: [0.0; 3],
        max_speed: 0.0,
        count: 0,
        seed: 3,
        payload: VanillaParticlePayload::DustColorTransition {
            from_rgb: [0.0, 0.0, 0.0],
            to_rgb: [0.501_960_8, 0.0, 1.0],
            scale: 1.0,
        },
    };
    assert_eq!(world.spawn_level_particle(burst), 1);
    let mut particle = world.particles().front().cloned().expect("spawned");
    assert_eq!(particle.color[..3], [0.0, 0.0, 0.0]);
    // At the end of life the transition has reached its target colour; the
    // decoded value is what the fragment multiplies into the sprite.
    particle.age_secs = particle.max_age_secs;
    let aged = particle.color_at_age();
    assert!((aged[0] - 0.215_860_5).abs() < 1.0e-4, "{aged:?}");
    assert_eq!(aged[1], 0.0);
    assert_eq!(aged[2], 1.0);
    // Half way through, vanilla's gamma-space lerp of 0 and 0.502 is 0.251,
    // whose linear value is 0.0513 — not the 0.126 a linear lerp would give.
    particle.age_secs = particle.max_age_secs * 0.5;
    let half = particle.color_at_age();
    assert!((half[0] - 0.051_269_4).abs() < 1.0e-4, "{half:?}");
}

/// `entity_effect` carries an RGBA payload: the RGB lanes are gamma bytes, the
/// alpha lane is plain coverage and stays untouched.
#[test]
fn entity_effect_payload_decodes_rgb_and_keeps_alpha_raw() {
    let mut world = VanillaParticleWorld::new();
    let burst = VanillaLevelParticleBurst {
        protocol_id: VanillaParticleKind::EntityEffect.protocol_id(),
        pos: [0.0; 3],
        spread: [0.0; 3],
        max_speed: 0.0,
        count: 0,
        seed: 5,
        payload: VanillaParticlePayload::EntityEffect {
            rgba: [1.0, 0.501_960_8, 0.0, 0.25],
        },
    };
    assert_eq!(world.spawn_level_particle(burst), 1);
    let particle = world.particles().front().cloned().expect("spawned");
    assert_eq!(particle.color[0], 1.0);
    assert!(
        (particle.color[1] - 0.215_860_5).abs() < 1.0e-5,
        "{:?}",
        particle.color
    );
    assert_eq!(particle.color[2], 0.0);
    assert_eq!(particle.color[3], 0.25, "alpha is never gamma-encoded");
}
