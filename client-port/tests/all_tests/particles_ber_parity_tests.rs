// SPDX-License-Identifier: LGPL-3.0-or-later

use megu_client_mesh::ber_instancing::{
    build_ber_mesh, build_extended_ber_mesh, moving_piston_offset_blocks, sign_text_metrics,
    BerBellMount, BerChestKind, BerDyeColor, BerSkullKind,
    VanillaBerExtendedKind, VanillaBerExtendedState, VanillaBerFacing, VanillaLevelParticleBurst,
    VanillaParticleKind, VanillaParticlePayload, VanillaParticlePayloadKind, VanillaParticleWorld,
    MAX_VANILLA_PARTICLES, PROTOCOL767_PARTICLE_COUNT, PROTOCOL767_PARTICLE_KINDS,
};
use megu_client_mesh::tactile_effects::{
    FluidEntryBody, GroundSurfaceKind, ImpactMaterial, TactileEffectsConfig, TactileEffectsSim,
    TactileParticleKind, MAX_BLOCK_CRACK_FEEDBACK,
};
use megu_client_mesh::vanilla_plus_3d::ExtrudedMesh;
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

fn mesh_extents(mesh: &ExtrudedMesh) -> [[f32; 3]; 2] {
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for quad in &mesh.quads {
        for corner in &quad.positions {
            for axis in 0..3 {
                lo[axis] = lo[axis].min(corner[axis]);
                hi[axis] = hi[axis].max(corner[axis]);
            }
        }
    }
    [lo, hi]
}

fn tint_extents(mesh: &ExtrudedMesh, tint: i32) -> [[f32; 3]; 2] {
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for quad in mesh.quads.iter().filter(|quad| quad.tint_index == tint) {
        for corner in &quad.positions {
            for axis in 0..3 {
                lo[axis] = lo[axis].min(corner[axis]);
                hi[axis] = hi[axis].max(corner[axis]);
            }
        }
    }
    [lo, hi]
}

fn tint_centroid(mesh: &ExtrudedMesh, tint: i32) -> [f32; 3] {
    let mut sum = [0.0_f32; 3];
    let mut count = 0.0_f32;
    for quad in mesh.quads.iter().filter(|quad| quad.tint_index == tint) {
        for corner in &quad.positions {
            for axis in 0..3 {
                sum[axis] += corner[axis];
            }
            count += 1.0;
        }
    }
    sum.map(|value| value / count)
}

fn assert_close(actual: f32, expected: f32, tolerance: f32, what: &str) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{what}: expected {expected} +/- {tolerance}, got {actual}"
    );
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
        VanillaBerExtendedState::BeaconSections {
            sections: [megu_client_mesh::ber_instancing::BeamSection::new(2, [1.0, 0.4, 0.1]); 10],
            count: 3,
            beam_yaw: -0.7,
        },
        VanillaBerExtendedState::Conduit { cage_yaw_rad: 1.1, eye_open: 1.0 },
        VanillaBerExtendedState::Campfire { lit: true, item_count: 4, soul: false },
        VanillaBerExtendedState::Campfire { lit: true, item_count: 2, soul: true },
        VanillaBerExtendedState::CampfireFacing {
            lit: true,
            item_count: 3,
            soul: false,
            facing: VanillaBerFacing::West,
        },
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
        assert!(((lid_center(&open) - lid_center(&closed)) * sign - 0.5).abs() < 1e-5);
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
    use megu_client_mesh::vanilla_plus_3d::beacon_beam_glow_tint;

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
    let mut expected_beam = vec![
        ber_packed_rgb([1.0, 0.0, 0.0]),
        beacon_beam_glow_tint([1.0, 0.0, 0.0]),
    ];
    expected_beam.sort_unstable();
    assert_eq!(
        beam, expected_beam,
        "the beam emits inner opaque and outer translucent glow colour words"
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

/// W3-GFX-BER-VISUAL-STATE-SEAM-2 / `LecternRenderer.render` (`ghk`): the book
/// is the renderer's only geometry, and its box rides
/// `translate(0.5, 1.0625, 0.5) * Ry(-facing.getClockWise().toYRot()) *
/// Rz(67.5) * translate(0, -0.125, 0)`. The pinned extents are
/// `LecternBookModel`'s `-6..6 x, -5..5 y, -1.005..1.005 z` model box through
/// that pose, in block units.
#[test]
fn lectern_book_rides_the_has_book_pose_and_its_67_5_degree_tilt() {
    let book = |facing| {
        build_extended_ber_mesh(
            VanillaBerExtendedKind::Lectern,
            VanillaBerExtendedState::Lectern {
                has_book: true,
                facing,
            },
        )
    };
    let south = book(VanillaBerFacing::South);
    let [lo, hi] = mesh_extents(&south);
    for (axis, expected) in [
        (0.4372_f32, 0.5628_f32),
        (0.5486, 1.4807),
        (0.1833, 1.0477),
    ]
    .into_iter()
    .enumerate()
    {
        assert_close(lo[axis], expected.0, 2.0e-3, "lectern book min");
        assert_close(hi[axis], expected.1, 2.0e-3, "lectern book max");
    }
    // The 67.5 degree Z tilt is what lifts the book off the desk: a
    // block-local book that only yawed would stay inside `0..=1`.
    assert!(
        hi[2] > 1.0,
        "the tilted book overhangs the desk, got {}",
        hi[2]
    );

    // `facing.getClockWise()`: south -> west (`toYRot 90`) puts the book's
    // width on X; east -> south (`toYRot 0`) swaps the horizontal extents.
    let east = book(VanillaBerFacing::East);
    let [elo, ehi] = mesh_extents(&east);
    assert_close(elo[0], 0.1833, 2.0e-3, "east book min x");
    assert_close(ehi[0], 1.0477, 2.0e-3, "east book max x");
    assert_close(elo[2], 0.4372, 2.0e-3, "east book min z");
    assert_close(ehi[2], 0.5628, 2.0e-3, "east book max z");
    assert_close(elo[1], lo[1], 2.0e-3, "the tilt is facing independent");

    let empty = build_extended_ber_mesh(
        VanillaBerExtendedKind::Lectern,
        VanillaBerExtendedState::Lectern {
            has_book: false,
            facing: VanillaBerFacing::South,
        },
    );
    assert!(
        empty.quads.is_empty(),
        "`LecternRenderer.render` returns at its `HAS_BOOK` read"
    );

    let mut tints: Vec<i32> = south.quads.iter().map(|quad| quad.tint_index).collect();
    tints.sort_unstable();
    tints.dedup();
    assert_eq!(
        tints,
        vec![62, 63],
        "covers/pages and the `seam` spine are the book's two materials"
    );
}

/// W3-GFX-BER-VISUAL-STATE-SEAM-2 / `BeaconRenderer.render` (`ggv`, BEA-1):
/// every `BeamSection` contributes one rotating inner (`beamRadius 0.2`) and
/// one glow (`glowRadius 0.25`) segment, the y offset advances by each
/// section's own height, and the last section is capped at
/// `MAX_RENDER_Y = 1024`.
#[test]
fn beacon_beam_sections_stack_coloured_segments_to_the_render_cap() {
    use megu_client_mesh::ber_instancing::{
        beacon_beam_yaw, ber_packed_rgb, BeamSection, BEACON_BEAM_RADIUS, BEACON_GLOW_RADIUS,
        BER_PACKED_RGB_FLAG, MAX_BEACON_BEAM_SECTIONS, MAX_RENDER_Y,
    };
    assert_eq!(MAX_RENDER_Y, 1024, "`ggv.b` MAX_RENDER_Y");
    assert_eq!(MAX_BEACON_BEAM_SECTIONS, 10, "`dqc` beam-section scan");
    assert_eq!(BEACON_BEAM_RADIUS, 0.2, "`renderBeaconBeam` beamRadius");
    assert_eq!(BEACON_GLOW_RADIUS, 0.25, "`renderBeaconBeam` glowRadius");

    // One section = four inner planes plus four glow planes, and the last
    // section's height is substituted with `MAX_RENDER_Y`.
    let single = build_extended_ber_mesh(
        VanillaBerExtendedKind::Beacon,
        VanillaBerExtendedState::Beacon {
            beam_height: 6.0,
            active: true,
            rgb: [1.0, 1.0, 1.0],
            beam_yaw: 0.0,
        },
    );
    assert_eq!(single.quads.len(), 8, "one inner + one glow segment");
    let inner_tint = ber_packed_rgb([1.0, 1.0, 1.0]);
    let glow_tint = megu_client_mesh::vanilla_plus_3d::beacon_beam_glow_tint([1.0, 1.0, 1.0]);
    assert!(single.quads[..4]
        .iter()
        .all(|quad| quad.tint_index == inner_tint));
    assert!(single.quads[4..]
        .iter()
        .all(|quad| quad.tint_index == glow_tint));
    let [lo, hi] = mesh_extents(&single);
    assert_close(lo[1], 0.0, 1.0e-4, "the beam starts at the block's own y");
    assert_close(
        hi[1],
        MAX_RENDER_Y as f32,
        1.0e-3,
        "the last section reaches MAX_RENDER_Y",
    );
    assert_close(lo[0], 0.5 - BEACON_GLOW_RADIUS, 1.0e-5, "glow radius");
    assert_close(hi[0], 0.5 + BEACON_GLOW_RADIUS, 1.0e-5, "glow radius");

    // Sections stack: each segment's own height is the next one's offset.
    let red = [1.0, 0.0, 0.0];
    let green = [0.0, 1.0, 0.0];
    let blue = [0.0, 0.0, 1.0];
    let sections = [
        BeamSection::new(3, red),
        BeamSection::new(5, green),
        BeamSection::new(7, blue),
    ];
    let stacked = megu_client_mesh::ber_instancing::build_beacon_beam_sections(
        &sections[..2],
        0.0,
    );
    assert_eq!(stacked.quads.len(), 16, "two sections = two segment pairs");
    let [red_lo, red_hi] = tint_extents(&stacked, ber_packed_rgb(red));
    assert_close(red_lo[1], 0.0, 1.0e-4, "first section bottom");
    assert_close(red_hi[1], 3.0, 1.0e-4, "first section top");
    let [green_lo, green_hi] = tint_extents(&stacked, ber_packed_rgb(green));
    assert_close(green_lo[1], 3.0, 1.0e-4, "second section starts at y=3");
    assert_close(
        green_hi[1],
        3.0 + MAX_RENDER_Y as f32,
        1.0e-3,
        "the last section runs to the render cap",
    );

    // A middle section keeps its own height and only the last one is capped.
    let three = megu_client_mesh::ber_instancing::build_beacon_beam_sections(&sections, 0.0);
    assert_eq!(three.quads.len(), 24);
    let [middle_lo, middle_hi] = tint_extents(&three, ber_packed_rgb(green));
    assert_close(middle_lo[1], 3.0, 1.0e-4, "middle section bottom");
    assert_close(middle_hi[1], 8.0, 1.0e-4, "middle section top");
    let [last_lo, last_hi] = tint_extents(&three, ber_packed_rgb(blue));
    assert_close(last_lo[1], 8.0, 1.0e-4, "capped section bottom");
    assert_close(
        last_hi[1],
        8.0 + MAX_RENDER_Y as f32,
        1.0e-3,
        "the capped section reaches the render cap",
    );

    // `renderBeaconBeam` spins the column by `f * 2.25 - 45` degrees.
    assert_close(
        beacon_beam_yaw(0, 0.0).to_degrees(),
        -45.0,
        1.0e-4,
        "tick 0 sits on the -45 degree offset",
    );
    assert_close(
        beacon_beam_yaw(40, 0.0).to_degrees(),
        -45.0,
        1.0e-4,
        "the 40 tick cycle wraps",
    );
    let turned = build_extended_ber_mesh(
        VanillaBerExtendedKind::Beacon,
        VanillaBerExtendedState::BeaconSections {
            sections: [BeamSection::new(6, [1.0, 1.0, 1.0]); MAX_BEACON_BEAM_SECTIONS],
            count: 1,
            beam_yaw: beacon_beam_yaw(10, 0.0),
        },
    );
    assert_ne!(turned, single, "the column rotates with the tick clock");
    let [turned_lo, turned_hi] = mesh_extents(&turned);
    assert_close(
        turned_lo[0] + turned_hi[0],
        1.0,
        1.0e-5,
        "the beam stays centred on the block",
    );
    assert!(
        turned
            .quads
            .iter()
            .all(|quad| quad.tint_index & BER_PACKED_RGB_FLAG != 0),
        "the glow keeps the beam's own colour word"
    );

    // An empty section list is an inactive beacon: no beam at all.
    let none = build_extended_ber_mesh(
        VanillaBerExtendedKind::Beacon,
        VanillaBerExtendedState::BeaconSections {
            sections: [BeamSection::new(4, [1.0, 0.0, 0.0]); MAX_BEACON_BEAM_SECTIONS],
            count: 0,
            beam_yaw: 0.0,
        },
    );
    assert!(none.quads.is_empty());
}

/// W3-GFX-BER-VISUAL-STATE-SEAM-2 / `CampfireRenderer.render` (`ghe`, CAM-1):
/// the four cooking slots sit on `(0.5, 0.44921875, 0.5)`, are scaled by
/// `0.375`, and are yawed by
/// `-(facing + slot).toYRot()` after an `Rx(90)`.
#[test]
fn campfire_items_sit_on_the_vanilla_corner_offsets() {
    let items = |facing, count| {
        build_extended_ber_mesh(
            VanillaBerExtendedKind::Campfire,
            VanillaBerExtendedState::CampfireFacing {
                lit: true,
                item_count: count,
                soul: false,
                facing,
            },
        )
    };
    let four = items(VanillaBerFacing::South, 4);
    // `Direction.from2DDataValue((slot + SOUTH.get2DDataValue()) % 4)` gives
    // SOUTH, WEST, NORTH, EAST, and each one carries the item centre
    // `0.125` towards its own corner.
    let expected = [
        [0.375_f32, 0.375_f32],
        [0.625, 0.375],
        [0.625, 0.625],
        [0.375, 0.625],
    ];
    for (slot, corner) in expected.into_iter().enumerate() {
        let centre = tint_centroid(&four, 55 + slot as i32);
        assert_close(centre[0], corner[0], 1.0e-5, "campfire slot x");
        assert_close(centre[2], corner[1], 1.0e-5, "campfire slot z");
        assert_close(
            centre[1],
            0.44921875,
            1.0e-5,
            "campfire slot anchor height",
        );
        let [lo, hi] = tint_extents(&four, 55 + slot as i32);
        assert_close(hi[0] - lo[0], 0.375, 1.0e-5, "item scale x");
        assert_close(hi[2] - lo[2], 0.375, 1.0e-5, "item scale z");
        assert_close(
            hi[1] - lo[1],
            0.375 * 0.0625,
            1.0e-5,
            "the item plate is flat after Rx(90)",
        );
    }

    // The slot ring follows `facing`: `Direction.from2DDataValue` rotates the
    // ring, so the same slot index lands on a different corner.
    let west = items(VanillaBerFacing::West, 1);
    let south_first = tint_centroid(&four, 55);
    let west_first = tint_centroid(&west, 55);
    assert_close(west_first[0], 0.625, 1.0e-5, "west slot 0 corner");
    assert_close(west_first[2], 0.375, 1.0e-5, "west slot 0 corner");
    assert_ne!(south_first, west_first);

    // Three items leave the `NORTH` slot empty; an empty campfire draws none.
    let three = items(VanillaBerFacing::South, 3);
    assert_eq!(three.quads.len(), 3 * 6);
    assert!(three.quads.iter().all(|quad| quad.tint_index < 58));
    assert!(items(VanillaBerFacing::South, 0).quads.is_empty());
}

/// W3-GFX-BER-VISUAL-STATE-SEAM-2 / `BedRenderer.renderPiece` (`ggw`, BED-1)
/// and `BannerRenderer.render` (`ggu`, BAN-1): the bed's platform top is the
/// pose's `0.5625` translate and head/foot differ by which end carries the
/// legs; a standing banner carries its 1.75-high pole, a wall banner drops to
/// the `-0.16666667`/`-0.3125`/`-0.4375` anchor and hides the pole.
#[test]
fn bed_and_banner_orientations_follow_the_vanilla_piece_pose() {
    let bed = |is_head, facing| {
        build_extended_ber_mesh(
            VanillaBerExtendedKind::Bed,
            VanillaBerExtendedState::Bed {
                is_head,
                facing,
                dye: BerDyeColor::Cyan,
            },
        )
    };
    let head = bed(true, VanillaBerFacing::South);
    let foot = bed(false, VanillaBerFacing::South);
    for (label, mesh) in [("head", &head), ("foot", &foot)] {
        let mattress = tint_extents(mesh, BerDyeColor::Cyan.tint_index());
        assert_close(
            mattress[1][1],
            0.5625,
            1.0e-6,
            &format!("{label} platform top is the pose's 0.5625 translate"),
        );
    }
    // `bed/head` carries its legs at the head end, `bed/foot` at the foot end,
    // so the two pieces mirror about the block centre.
    let head_legs = tint_centroid(&head, 21);
    let foot_legs = tint_centroid(&foot, 21);
    assert!(
        head_legs[2] < 0.5 && foot_legs[2] > 0.5,
        "head legs {} and foot legs {} must sit at opposite ends",
        head_legs[2],
        foot_legs[2]
    );
    assert_close(
        head_legs[2] + foot_legs[2],
        1.0,
        1.0e-5,
        "the head and foot pieces are mirror halves",
    );
    assert!(
        head.quads.iter().any(|quad| quad.tint_index == 22),
        "only the head piece carries the pillow slab"
    );
    assert!(!foot.quads.iter().any(|quad| quad.tint_index == 22));
    // `facing` is a `-toYRot()` yaw, so north mirrors the legs back.
    let north = bed(true, VanillaBerFacing::North);
    let north_legs = tint_centroid(&north, 21);
    assert_close(north_legs[2], 1.0 - head_legs[2], 1.0e-5, "north yaw");
    let east = bed(true, VanillaBerFacing::East);
    let east_legs = tint_centroid(&east, 21);
    assert_close(
        east_legs[0],
        head_legs[2],
        1.0e-5,
        "east is a +90 degree yaw, so the head end lands on -X",
    );
    assert_close(east_legs[2], 0.5, 1.0e-5, "east yaw keeps the legs centred on Z");

    let banner = |wall, facing_yaw| {
        build_extended_ber_mesh(
            VanillaBerExtendedKind::Banner,
            VanillaBerExtendedState::Banner {
                wall,
                sway_rad: 0.0,
                facing_yaw,
                dye: BerDyeColor::White,
            },
        )
    };
    let standing = banner(false, 0.0);
    let [lo, hi] = mesh_extents(&standing);
    assert_close(lo[1], 0.0, 1.0e-4, "the standing pole reaches the floor");
    assert_close(hi[1], 1.8333333, 2.0e-3, "the standing bar tops the pole");
    assert_close(lo[0], 0.0833333, 2.0e-3, "the flag spans 20 model units");
    assert_close(hi[0], 0.9166667, 2.0e-3, "the flag spans 20 model units");
    assert_close(lo[2], 0.4583333, 2.0e-3, "the pole is centred on the block");
    assert_close(hi[2], 0.5833333, 2.0e-3, "the cloth hangs in front");

    let wall = banner(true, 0.0);
    let [wall_lo, wall_hi] = mesh_extents(&wall);
    assert_close(wall_lo[1], -0.8125, 2.0e-3, "the wall cloth hangs lower");
    assert_close(wall_hi[1], 0.8541667, 2.0e-3, "the wall bar is below the top");
    assert_close(wall_lo[2], 0.0208333, 2.0e-3, "the wall anchor pulls it north");
    assert_close(wall_hi[2], 0.1458333, 2.0e-3, "the wall flag keeps its depth");
    // Only the bar is left once `pole.visible` is cleared.
    let [bar_lo, bar_hi] = tint_extents(&wall, 33);
    assert_close(bar_lo[1], 0.7708333, 2.0e-3, "wall bar bottom");
    assert_close(bar_hi[1], 0.8541667, 2.0e-3, "wall bar top");
    let [pole_lo, pole_hi] = tint_extents(&standing, 33);
    assert_close(pole_lo[1], 0.0, 1.0e-4, "standing pole bottom");
    assert_close(pole_hi[1], 1.8333333, 2.0e-3, "standing pole and bar top");

    // `WallBannerBlock.FACING` mirrors the anchor to the other block face.
    let wall_north = banner(true, (-180.0_f32).to_radians());
    let [north_lo, north_hi] = mesh_extents(&wall_north);
    assert_close(north_lo[2], 0.8541667, 2.0e-3, "north-facing cloth depth");
    assert_close(north_hi[2], 0.9791667, 2.0e-3, "north-facing cloth depth");

    // `AbstractBannerBlock.ROTATION` is a quarter-turn of the whole banner.
    let turned = banner(false, std::f32::consts::FRAC_PI_2);
    let [turned_lo, turned_hi] = mesh_extents(&turned);
    assert_close(turned_lo[0], 0.4583333, 2.0e-3, "a quarter turn swaps x/z");
    assert_close(turned_hi[0], 0.5833333, 2.0e-3, "a quarter turn swaps x/z");
    assert_close(turned_lo[2], 0.0833333, 2.0e-3, "a quarter turn swaps x/z");
    assert_close(turned_hi[2], 0.9166667, 2.0e-3, "a quarter turn swaps x/z");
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

#[test]
fn sign_text_metrics_match_the_vanilla_board_constants() {
    // `ghn` (standing/wall): lineHeight 10, width budget 90, board scale 2/3.
    let standing = sign_text_metrics(false);
    assert_eq!(standing.line_height_px, 10.0);
    assert_eq!(standing.max_width_px, 90.0);
    assert!((standing.px_to_block - 0.015625 * (2.0 / 3.0)).abs() < 1e-7);
    assert!((standing.board_scale - 2.0 / 3.0).abs() < 1e-6);
    assert_eq!(standing.plane_offset, [0.0, -0.32, 0.073]);

    // `ghj` (hanging): lineHeight 9, width budget 60, board scale 1.0.
    let hanging = sign_text_metrics(true);
    assert_eq!(hanging.line_height_px, 9.0);
    assert_eq!(hanging.max_width_px, 60.0);
    assert!((hanging.px_to_block - 0.015625 * 0.9).abs() < 1e-7);
    assert_eq!(hanging.board_scale, 1.0);
    assert_eq!(hanging.plane_offset, [0.0, -0.32, 0.073]);
}

#[test]
fn sign_text_boards_emit_front_and_back_carriers_with_dye_and_glow() {
    let mesh = build_extended_ber_mesh(
        VanillaBerExtendedKind::Sign,
        VanillaBerExtendedState::SignText {
            wall: false,
            hanging: false,
            glowing: false,
            facing_yaw: 0.0,
            dye: BerDyeColor::Blue,
            front_lines: 4,
            back_lines: 2,
        },
    );
    let tint = BerDyeColor::Blue.tint_index();
    let carriers: Vec<_> = mesh
        .quads
        .iter()
        .filter(|quad| quad.tint_index == tint)
        .collect();
    // One carrier per non-empty side.
    assert_eq!(carriers.len(), 2, "front+back text carriers expected");

    let metrics = sign_text_metrics(false);
    let width = metrics.max_width_px * metrics.px_to_block;
    let front_height = 4.0 * metrics.line_height_px * metrics.px_to_block;
    let back_height = 2.0 * metrics.line_height_px * metrics.px_to_block;
    let text_z = megu_client_mesh::ber_vanilla_parity::SIGN_TEXT_OFFSET[2];
    for quad in &carriers {
        let z = quad.positions[0][2];
        let ys: Vec<f32> = quad.positions.iter().map(|p| p[1]).collect();
        let height = ys.iter().cloned().fold(f32::NEG_INFINITY, f32::max)
            - ys.iter().cloned().fold(f32::INFINITY, f32::min);
        if (z - (0.5 + text_z)).abs() < 1e-4 {
            // Front carrier faces +z on the board's front face.
            assert!(quad.normal[2] > 0.9, "front carrier normal {:?}", quad.normal);
            assert!((height - front_height).abs() < 1e-4, "front height {height}");
        } else {
            assert!((z - (0.5 - text_z)).abs() < 1e-4, "back carrier z {z}");
            assert!(quad.normal[2] < -0.9, "back carrier normal {:?}", quad.normal);
            assert!((height - back_height).abs() < 1e-4, "back height {height}");
        }
        let xs: Vec<f32> = quad.positions.iter().map(|p| p[0]).collect();
        let quad_width = xs.iter().cloned().fold(f32::NEG_INFINITY, f32::max)
            - xs.iter().cloned().fold(f32::INFINITY, f32::min);
        assert!((quad_width - width).abs() < 1e-4, "carrier width {quad_width}");
    }

    // Glowing text rides the fullbright dye lane, not the plain dye tint.
    let glow = build_extended_ber_mesh(
        VanillaBerExtendedKind::Sign,
        VanillaBerExtendedState::SignText {
            wall: false,
            hanging: false,
            glowing: true,
            facing_yaw: 0.0,
            dye: BerDyeColor::Blue,
            front_lines: 1,
            back_lines: 0,
        },
    );
    assert!(glow
        .quads
        .iter()
        .any(|quad| quad.tint_index == 213 + BerDyeColor::Blue as i32));
    assert!(!glow.quads.iter().any(|quad| quad.tint_index == tint));

    // A wall sign keeps its bracket and still carries both text boards.
    let wall = build_extended_ber_mesh(
        VanillaBerExtendedKind::Sign,
        VanillaBerExtendedState::SignText {
            wall: true,
            hanging: false,
            glowing: false,
            facing_yaw: 0.0,
            dye: BerDyeColor::Red,
            front_lines: 4,
            back_lines: 4,
        },
    );
    assert_eq!(
        wall.quads
            .iter()
            .filter(|quad| quad.tint_index == BerDyeColor::Red.tint_index())
            .count(),
        2
    );

    // Empty sides emit no carrier at all.
    let blank = build_extended_ber_mesh(
        VanillaBerExtendedKind::Sign,
        VanillaBerExtendedState::SignText {
            wall: false,
            hanging: false,
            glowing: false,
            facing_yaw: 0.0,
            dye: BerDyeColor::White,
            front_lines: 0,
            back_lines: 0,
        },
    );
    assert!(!blank
        .quads
        .iter()
        .any(|quad| quad.tint_index == BerDyeColor::White.tint_index()));
}

#[test]
fn moving_piston_head_offset_follows_the_vanilla_progress_curve() {
    // `dsy.e(F)`: extending -> progress - 1, retracting -> 1 - progress.
    for (progress, extending, expected_z) in [
        (0.0, true, -1.0),
        (0.5, true, -0.5),
        (1.0, true, 0.0),
        (0.0, false, 1.0),
        (0.5, false, 0.5),
        (1.0, false, 0.0),
    ] {
        let offset = moving_piston_offset_blocks(VanillaBerFacing::South, progress, extending);
        assert!((offset[2] - expected_z).abs() < 1e-6, "{progress}/{extending}: {offset:?}");
        assert_eq!(offset[0], 0.0);
        assert_eq!(offset[1], 0.0);
    }
    // `dsy.a(F)` clamps only the upper bound.
    let over = moving_piston_offset_blocks(VanillaBerFacing::South, 1.7, true);
    assert_eq!(over, [0.0, 0.0, 0.0]);
    let under = moving_piston_offset_blocks(VanillaBerFacing::South, -0.25, true);
    assert!((under[2] - -1.25).abs() < 1e-6);

    // Cardinal facings map the travel onto the right world axis.
    assert_eq!(
        moving_piston_offset_blocks(VanillaBerFacing::North, 0.5, true),
        [0.0, 0.0, 0.5]
    );
    assert_eq!(
        moving_piston_offset_blocks(VanillaBerFacing::East, 0.5, true),
        [-0.5, 0.0, 0.0]
    );
    assert_eq!(
        moving_piston_offset_blocks(VanillaBerFacing::Up, 0.5, false),
        [0.0, 0.5, 0.0]
    );

    // The emitted head plate rides the interpolated travel: at progress 0.5
    // extending the plate sits centered on z = -0.5 along +z local space.
    let mesh = |progress: f32| {
        build_extended_ber_mesh(
            VanillaBerExtendedKind::MovingPiston,
            VanillaBerExtendedState::MovingPistonHead {
                facing: VanillaBerFacing::South,
                progress,
                extending: true,
                short_arm: false,
                sticky: false,
            },
        )
    };
    let head_z = |m: &ExtrudedMesh| tint_extents(m, 91)[1][2];
    let start = mesh(0.0);
    let mid = mesh(0.5);
    let end = mesh(1.0);
    assert!(head_z(&start) < head_z(&mid));
    assert!(head_z(&mid) < head_z(&end));
    // Plate leading face: travel + 0.16 (plate depth).
    assert_close(head_z(&mid), -0.5 + 0.16, 1e-4, "mid plate z");
    assert_close(head_z(&end), 0.16, 1e-4, "end plate z");

    // `short_arm` shortens only the rear arm, not the plate.
    let long = build_extended_ber_mesh(
        VanillaBerExtendedKind::MovingPiston,
        VanillaBerExtendedState::MovingPistonHead {
            facing: VanillaBerFacing::South,
            progress: 1.0,
            extending: true,
            short_arm: false,
            sticky: false,
        },
    );
    let short = build_extended_ber_mesh(
        VanillaBerExtendedKind::MovingPiston,
        VanillaBerExtendedState::MovingPistonHead {
            facing: VanillaBerFacing::South,
            progress: 1.0,
            extending: true,
            short_arm: true,
            sticky: true,
        },
    );
    assert!(tint_extents(&long, 92)[0][2] < tint_extents(&short, 93)[0][2] - 0.2);
    assert_eq!(head_z(&long), head_z(&short));
}
