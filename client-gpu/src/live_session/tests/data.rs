// SPDX-License-Identifier: LGPL-3.0-or-later
//! `live_session` data regression tests.

#![allow(unused_imports)]

use super::super::*;
use super::*;

/// The classifier this replaced was a hand-written `match` of vanilla
/// climbable names (`minecraft:ladder`, `minecraft:vine`,
/// `minecraft:scaffolding`, …) beside `client-app`'s copy. Membership now
/// comes from the datapack-verbatim tag table, so the assertion is read
/// off the pinned `#minecraft:climbable` artifact itself: every member
/// classifies as a climb surface (with its own physics class), no
/// non-member does, and modded analogues resolve by the same rule.
#[test]
#[cfg(megu_vanilla_data)]
fn climbable_surfaces_match_the_vanilla_tag_artifact() {
    use megu_core::json::JsonValue;
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../datapacks/vanilla/data/minecraft/tags/block/climbable.json");
    let text =
        std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display()));
    let JsonValue::Object(fields) = megu_core::json::parse_json(&text).expect("tag json") else {
        panic!("a tag file is a JSON object");
    };
    let values = fields
        .iter()
        .find_map(|(key, value)| match (key.as_str(), value) {
            ("values", JsonValue::Array(values)) => Some(values),
            _ => None,
        })
        .expect("a tag file carries a `values` array");
    assert!(
        values.len() >= 9,
        "the vanilla climbable tag lists 9 blocks: {}",
        values.len()
    );
    for value in values {
        let JsonValue::String(name) = value else {
            panic!("a tag entry is a resource location");
        };
        let kind = surface_kind_by_name(name);
        assert!(
            matches!(
                kind,
                SurfaceKind::Ladder | SurfaceKind::Vine | SurfaceKind::Scaffolding
            ),
            "{name} is in #minecraft:climbable but classified {kind:?}"
        );
        // A property-suffixed state name classifies identically.
        assert_eq!(
            surface_kind_by_name(&format!("{name}[waterlogged=false]")),
            kind
        );
    }
    // The tag itself cannot say which climb physics a member uses, so the
    // per-block class survives the projection.
    assert_eq!(
        surface_kind_by_name("minecraft:ladder"),
        SurfaceKind::Ladder
    );
    assert_eq!(
        surface_kind_by_name("minecraft:scaffolding"),
        SurfaceKind::Scaffolding
    );
    assert_eq!(
        surface_kind_by_name("minecraft:cave_vines_plant"),
        SurfaceKind::Vine
    );
    // Non-members stay off the climb gate (the old substring matcher let
    // `divine` through as a vine and had no namespace rule at all).
    for name in [
        "minecraft:stone",
        "minecraft:oak_planks",
        "minecraft:divine",
        "mymod:lattice",
        "mymod:vined_wood",
    ] {
        assert!(
            !matches!(
                surface_kind_by_name(name),
                SurfaceKind::Ladder | SurfaceKind::Vine | SurfaceKind::Scaffolding
            ),
            "{name} must not climb"
        );
    }
    // Modded analogues carry no tag data on the wire yet, so the
    // namespace-agnostic family rule (CLN-1's) answers for them.
    for (name, expected) in [
        ("create:andesite_ladder", SurfaceKind::Ladder),
        ("acme:steel_ladders", SurfaceKind::Ladder),
        ("other_lib:rope-ladder-top", SurfaceKind::Ladder),
        ("foo:bamboo_scaffolding", SurfaceKind::Scaffolding),
        ("zzzmod:cave_vines_plant", SurfaceKind::Vine),
        ("quark:frosted_packed_ice", SurfaceKind::PackedIce),
        ("mymod:black_ice", SurfaceKind::Ice),
        ("mymod:soul_sand", SurfaceKind::SoulSand),
        ("mymod:cobweb", SurfaceKind::Cobweb),
    ] {
        assert_eq!(surface_kind_by_name(name), expected, "{name}");
    }
}

/// `BlockState.getParticleIcon` is the block model's `particle` material,
/// and `TerrainParticle` samples the `/4` sub-cells of that atlas rect —
/// the sprite a broken block's debris is cut from (BP-1/IO-1).
#[test]
fn block_particle_sprite_resolves_the_particle_material_and_atlas_rect() {
    use megu_client_mesh::model_baker::RawModelJson;

    let stone =
        RawModelJson::parse(r##"{"textures":{"particle":"stone","all":"stone"}}"##).unwrap();
    let meta = CompiledAssetMeta {
        atlas_width: 256,
        atlas_height: 128,
        placements: BTreeMap::from([(
            "stone".to_string(),
            SpritePlacement {
                x: 32,
                y: 16,
                width: 16,
                height: 16,
            },
        )]),
        blockstates: BTreeMap::from([(
            "minecraft:stone".into(),
            BlockStateDef::parse(r#"{"variants":{"":{"model":"block/stone"}}}"#).unwrap(),
        )]),
        model_stack: ResourcePackModelStack::new()
            .with_pack(BTreeMap::from([("block/stone".into(), stone)])),
        ..CompiledAssetMeta::default()
    };
    let has_sprite = |name: &str| sprite_placement(&meta.placements, name).is_some();
    let sprite = block_particle_sprite(&meta, "minecraft:stone", has_sprite)
        .expect("the model's particle material");
    assert_eq!(sprite, "stone");
    assert_eq!(
        sprite_uv_rect(&meta, &sprite),
        Some([32.0 / 256.0, 16.0 / 128.0, 48.0 / 256.0, 32.0 / 128.0])
    );
    // An unpacked state and an unknown sprite resolve to nothing, which
    // leaves the particle on its own atlas frame.
    assert!(block_particle_sprite(&meta, "minecraft:dirt", has_sprite).is_none());
    assert_eq!(sprite_uv_rect(&meta, "dirt"), None);
}

#[test]
fn workstation_actions_reach_the_protocol_worker_queue() {
    let (incoming_tx, incoming) = mpsc::sync_channel(8);
    let (outgoing, rx) = mpsc::sync_channel(8);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    drop(incoming_tx);

    assert!(live.dispatch_workstation_action(
        &megu_ui::container_screen::WorkstationAction::RenameItem("Repairable tool".into())
    ));
    assert!(live.dispatch_workstation_action(
        &megu_ui::container_screen::WorkstationAction::SelectTrade(2)
    ));
    assert!(!live.select_trade(-1));
    assert!(live.dispatch_workstation_action(
        &megu_ui::container_screen::WorkstationAction::SetBeacon {
            primary: Some(5),
            secondary: Some(12),
        }
    ));
    assert_eq!(live.toggle_crafter_slot(4, 8), Some(true));
    assert_eq!(live.toggle_crafter_slot(4, 8), Some(false));
    assert_eq!(live.toggle_crafter_slot(4, 9), None);

    assert!(
        matches!(rx.recv().unwrap(), WorkerCommand::RenameItem(name) if name == "Repairable tool")
    );
    assert!(matches!(
        rx.recv().unwrap(),
        WorkerCommand::SelectTrade { index: 2 }
    ));
    assert!(matches!(
        rx.recv().unwrap(),
        WorkerCommand::SetBeacon {
            primary: Some(5),
            secondary: Some(12)
        }
    ));
    assert!(matches!(
        rx.recv().unwrap(),
        WorkerCommand::ContainerSlotStateChanged {
            slot_id: 8,
            window_id: 4,
            state: false
        }
    ));
    assert!(matches!(
        rx.recv().unwrap(),
        WorkerCommand::ContainerSlotStateChanged {
            slot_id: 8,
            window_id: 4,
            state: true
        }
    ));
    assert!(rx.try_recv().is_err());
}

#[test]
fn apply_event_records_stable_compact_block_update() {
    let (mut live, _) = session();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::BlockUpdate {
        pos: [12, 64, -3],
        state_id: 0x1234,
    }))
    .unwrap();
    let frame = live
        .replay_ring
        .frames()
        .back()
        .expect("captured play event");
    assert_eq!(frame.packet_id, 0x4d52_0009);
    assert_eq!(frame.payload.len(), 16);
    assert_eq!(&frame.payload[0..4], &12i32.to_le_bytes());
    assert_eq!(&frame.payload[4..8], &64i32.to_le_bytes());
    assert_eq!(&frame.payload[8..12], &(-3i32).to_le_bytes());
    assert_eq!(&frame.payload[12..16], &0x1234u32.to_le_bytes());
}

#[test]
fn mrs1_frame_updates_registry_and_counts_rejects() {
    let (mut live, _tx) = session();
    assert!(live.mod_registry.is_none());
    live.apply_event(framed(CHANNEL_MOD_REGISTRY_SYNC, &mrs1_frame()))
        .unwrap();
    let registry = live.mod_registry.as_ref().unwrap();
    assert_eq!(registry.base_block_state_id, MRS1_WATER_WHEEL_STATE_ID);
    assert_eq!(
        registry.block_state_name(MRS1_WATER_WHEEL_STATE_ID),
        Some("create:water_wheel")
    );
    assert_eq!(registry.item_name(9_000), Some("create:wrench"));

    let mut bad = mrs1_frame();
    let last = bad.len() - 1;
    bad[last] ^= 0xFF;
    live.apply_event(framed(CHANNEL_MOD_REGISTRY_SYNC, &bad))
        .unwrap();
    assert_eq!(live.mod_registry_rejected, 1);
    // The rejected frame never clobbers the stored registry.
    assert_eq!(
        live.mod_registry
            .as_ref()
            .unwrap()
            .block_state_name(MRS1_WATER_WHEEL_STATE_ID),
        Some("create:water_wheel")
    );
}

#[test]
fn goggles_display_name_uses_loaded_mod_lang_table() {
    let dir = std::env::temp_dir().join(format!("megu-live-mrs1-goggles-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("mods")).expect("create mod dir");
    write_test_jar(
        &dir.join("mods/00-create.jar"),
        &[
            (
                "assets/create/lang/en_us.json",
                br#"{"block.create.water_wheel":"Water Wheel"}"#,
            ),
            (
                "assets/create/lang/ja_jp.json",
                "{\"block.create.water_wheel\":\"水車\"}".as_bytes(),
            ),
        ],
    );
    let mut live = LiveSession::offline_with_paths(SessionPaths {
        game_dir: Some(dir.clone()),
        ..SessionPaths::default()
    });
    live.set_ui_locale("ja-JP");
    load_mrs1_fixture(&mut live);
    live.apply_event(ClientPlayEvent::Play(PlayEvent::BlockUpdate {
        pos: [7, 64, 3],
        state_id: MRS1_WATER_WHEEL_STATE_ID,
    }))
    .unwrap();
    let mut payload = vec![1];
    for value in [0_i32, 7, 64, 3] {
        payload.extend_from_slice(&value.to_be_bytes());
    }
    for value in [64.0_f32, 100.0, 20.0] {
        payload.extend_from_slice(&value.to_be_bytes());
    }
    payload.push(0);
    live.apply_event(framed(CHANNEL_CREATE_KINETIC_SYNC, &payload))
        .unwrap();

    let telemetry = live.block_inspector_telemetry_at((7, 64, 3)).unwrap();
    assert_eq!(telemetry.block_id, "create:water_wheel");
    assert_eq!(telemetry.display_name.as_deref(), Some("水車"));
    // The Japanese table sticks to the resolved locale; switching the
    // UI locale back marks it stale so the next lookup reloads.
    live.set_ui_locale("en_us");
    let telemetry = live.block_inspector_telemetry_at((7, 64, 3)).unwrap();
    assert_eq!(telemetry.display_name.as_deref(), Some("Water Wheel"));
    std::fs::remove_dir_all(&dir).expect("remove temp dir");
}

/// `Explosion.finalizeExplosion(true)` picks the large emitter only for a
/// blast of at least 2.0 power that can break blocks, and always spawns it
/// with the packet's literal `(1.0, 0.0, 0.0)` velocity argument.
#[test]
fn explosion_spawns_the_packet_particle_selected_by_power_and_interaction() {
    let cases = [
        // (power, block_interaction, expected kind, expected protocol id)
        (1.0, 1, VanillaParticleKind::Explosion, 22),
        (4.0, 0, VanillaParticleKind::Explosion, 22),
        (4.0, 2, VanillaParticleKind::ExplosionEmitter, 21),
    ];
    for (power, block_interaction, kind, id) in cases {
        let (mut live, _tx) = session();
        live.apply_event(ClientPlayEvent::Play(PlayEvent::Explosion {
            x: 2.0,
            y: 64.0,
            z: 6.0,
            power,
            records: Vec::new(),
            knockback: [0.0; 3],
            block_interaction,
            small_particle_id: 22,
            large_particle_id: 21,
            sound_name: None,
            sound_id: Some(1),
        }))
        .unwrap();
        assert_eq!(live.vanilla_particles.len(), 1, "power {power}");
        let particle = live.vanilla_particles.particles().front().unwrap();
        assert_eq!(particle.kind, kind, "power {power}");
        assert_eq!(particle.kind.protocol_id(), id, "power {power}");
        assert_eq!(particle.pos, [2.0, 64.0, 6.0], "power {power}");
    }
}

/// `count == 0` is vanilla's single directional burst: one particle at
/// the packet position whose velocity is `max_speed * offset`.
#[test]
fn level_particles_count_zero_spawns_one_particle_at_the_packet_position() {
    let (mut live, _tx) = session();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::LevelParticles {
        particle_id: 31, // flame
        long_distance: true,
        x: 4.5,
        y: 70.0,
        z: -2.25,
        offset_x: 0.25,
        offset_y: -0.5,
        offset_z: 1.0,
        max_speed: 0.4,
        count: 0,
        particle_data: Vec::new(),
    }))
    .unwrap();
    assert_eq!(live.vanilla_particles.len(), 1);
    let particle = live.vanilla_particles.particles().front().unwrap();
    assert_eq!(particle.kind, VanillaParticleKind::Flame);
    assert_eq!(particle.pos, [4.5, 70.0, -2.25]);
    assert_eq!(particle.vel, [0.1, -0.2, 0.4]);
}

/// The ids the old spark-only stage dropped now reach the billboard
/// store, and `count > 0` spawns that many particles — vanilla's six
/// independent Gaussian draws per particle around the packet position.
#[test]
fn previously_dropped_level_particle_ids_reach_the_billboard_store() {
    for (particle_id, kind) in [
        (4u32, VanillaParticleKind::Cloud),
        (31, VanillaParticleKind::Flame),
        (55, VanillaParticleKind::Rain),
        (88, VanillaParticleKind::Snowflake),
        (63, VanillaParticleKind::Underwater),
    ] {
        let (mut live, _tx) = session();
        live.apply_event(ClientPlayEvent::Play(PlayEvent::LevelParticles {
            particle_id: particle_id as i32,
            long_distance: false,
            x: 2.0,
            y: 64.0,
            z: 9.0,
            offset_x: 0.5,
            offset_y: 0.25,
            offset_z: 0.5,
            max_speed: 0.1,
            count: 12,
            particle_data: Vec::new(),
        }))
        .unwrap();
        assert_eq!(live.vanilla_particles.len(), 12, "{kind:?}");
        for particle in live.vanilla_particles.particles() {
            assert_eq!(particle.kind, kind);
            // Gaussian offsets stay inside a few standard deviations of
            // the packet position; a dropped id would spawn nothing.
            assert!((particle.pos[0] - 2.0).abs() < 4.0 * 0.5);
            assert!((particle.pos[1] - 64.0).abs() < 4.0 * 0.25);
            assert!((particle.pos[2] - 9.0).abs() < 4.0 * 0.5);
            assert!(particle.vel.iter().all(|value| value.abs() < 4.0 * 0.1));
        }
        assert!(
            !live
                .vanilla_particles
                .billboard_quads([1.0, 0.0, 0.0], [0.0, 1.0, 0.0])
                .is_empty(),
            "{kind:?} must reach the billboard path"
        );
    }
}

/// Ids outside the bounded 1.21.1 table (a Mod particle, `109..` or a
/// negative id) render nothing, and the per-packet loop is bounded by
/// the store cap so a hostile `count` cannot allocate without limit.
#[test]
fn level_particles_bound_ids_and_count() {
    let (mut live, _tx) = session();
    live.apply_event(level_particles(109, 8, [0.0, 64.0, 0.0]))
        .unwrap();
    live.apply_event(level_particles(4096, 8, [0.0, 64.0, 0.0]))
        .unwrap();
    assert!(live.vanilla_particles.is_empty());
    // The world decoder rejects a negative palette id before the render
    // half ever sees it.
    assert!(live
        .apply_event(level_particles(-1, 8, [0.0, 64.0, 0.0]))
        .is_err());
    // Vanilla spawns nothing for a negative count either.
    live.apply_event(level_particles(31, -3, [0.0, 64.0, 0.0]))
        .unwrap();
    assert!(live.vanilla_particles.is_empty());

    live.apply_event(level_particles(31, i32::MAX, [0.0, 64.0, 0.0]))
        .unwrap();
    assert_eq!(
        live.vanilla_particles.len(),
        megu_client_mesh::ber_instancing::MAX_VANILLA_PARTICLES
    );
}

#[test]
fn sign_update_packet_id_matches_registered_tables() {
    // `proto/src/data_v767.rs`: play/serverbound sign_update = 0x35;
    // `proto/src/data_v777.rs`: same name at 0x3e.
    assert_eq!(
        sign_update_packet_id(megu_proto::ProtocolVersion::V1_21_1),
        0x35
    );
    assert_eq!(
        sign_update_packet_id(megu_proto::ProtocolVersion::V26_3),
        0x3e
    );
}

/// `#minecraft:sword_efficient` membership is the pinned tag's, and the
/// production derivation reads it out of the generated `material` column:
/// every block of `assets/blocks_1211.json` classifies exactly as the
/// datapack tag says, so the old 11-name list (which missed 76 of the
/// tag's 87 members) cannot come back.
#[test]
fn sword_efficiency_matches_the_vanilla_tag_artifact() {
    let Some(tag) = vanilla_block_tag("sword_efficient") else {
        return;
    };
    let Some(blocks) = pinned_asset("assets/blocks_1211.json") else {
        return;
    };
    let text = String::from_utf8_lossy(&blocks).into_owned();
    let megu_core::json::JsonValue::Array(entries) =
        megu_core::json::parse_json(&text).expect("blocks json")
    else {
        panic!("blocks_1211.json is an array");
    };
    let mut compared = 0usize;
    for entry in &entries {
        let name = entry
            .get_str("name")
            .unwrap_or_else(|| panic!("a block row carries a string `name`"))
            .to_owned();
        let meta = vanilla_block_mining_meta(&name);
        assert!(
            !meta.material.is_empty(),
            "{name} must have a generated mining row"
        );
        assert_eq!(
            sword_efficient_block(&meta, &name),
            tag.contains(&name),
            "{name}: material `{}` disagrees with #minecraft:sword_efficient",
            meta.material
        );
        compared += 1;
    }
    assert_eq!(compared, entries.len());
    assert!(
        compared > 1_000,
        "the pinned pack carries the whole registry, got {compared}"
    );
    // A block with no row is modded: the leaf convention is all there is.
    let modded = vanilla_block_mining_meta("mymod:rubber_leaves");
    assert!(modded.material.is_empty());
    assert!(sword_efficient_block(&modded, "rubber_leaves"));
    assert!(!sword_efficient_block(
        &vanilla_block_mining_meta("mymod:andesite_lamp"),
        "andesite_lamp"
    ));
}

/// The looking-at tool hint is the block's `#minecraft:mineable/<tool>`
/// class from the generated rows — including the two cases the deleted
/// keyword list needed explicit overrides for — and a block with no row
/// reports no family instead of a substring guess.
#[test]
fn harvest_tool_hint_comes_from_the_mining_rows() {
    for (block, tool) in [
        ("minecraft:stone", HarvestTool::Pickaxe),
        ("minecraft:oak_log", HarvestTool::Axe),
        ("minecraft:dirt", HarvestTool::Shovel),
        ("minecraft:hay_block", HarvestTool::Hoe),
        // `sandstone` is pickaxe-class, not shovel, though the word
        // starts with sand; `ender_chest` is pickaxe-class, not axe.
        ("minecraft:sandstone", HarvestTool::Pickaxe),
        ("minecraft:ender_chest", HarvestTool::Pickaxe),
        // …and `concrete_powder` is shovel-class inside `concrete`.
        ("minecraft:white_concrete_powder", HarvestTool::Shovel),
        // State ids keep the base block's family.
        ("minecraft:oak_slab[type=top]", HarvestTool::Axe),
    ] {
        assert_eq!(preferred_harvest_tool(block), Some(tool), "{block}");
    }
    // No `mineable` tag: vanilla gives no tool family, so neither do we.
    for block in ["minecraft:torch", "minecraft:water", "minecraft:white_wool"] {
        assert_eq!(preferred_harvest_tool(block), None, "{block}");
    }
    // A modded block's family is its own datapack tag, which the client
    // cannot see yet: no invented family from the name.
    for modded in ["mymod:andesite_lamp", "mymod:brass_log", "mymod:brass_ore"] {
        assert_eq!(preferred_harvest_tool(modded), None, "{modded}");
    }
}

/// `MobEffectInstance.BlendState` through the session: a fresh darkness
/// effect ramps `factor` at `1/22` per tick toward `1.0`, holds while the
/// duration is outside the last-22-tick window, and fades back to `0`;
/// `getBlendFactor`'s partialTick lerp reads the pair.
#[test]
fn darkness_blend_factor_ramps_fades_and_holds() {
    let (mut live, _tx) = session();
    let player = 7;
    live.player_entity_id = Some(player);
    // Duration 400 -> outside the fade window for the whole ramp.
    live.mob_effects.entry(player).or_default().insert(
        DARKNESS_EFFECT_ID,
        LiveMobEffect {
            amplifier: 0,
            duration: 400,
            flags: 0,
            blend_factor: 0.0,
            blend_factor_previous: 0.0,
        },
    );
    // Eleven 50 ms frames = eleven game ticks: `factor` reached 11/22 =
    // 0.5 and `factorPreviousFrame` trails at 10/22. At a tick boundary
    // `partialTick` is 0, so `getBlendFactor` reads the previous frame.
    for _ in 0..11 {
        live.tick_gameplay_frame(0.05);
    }
    let (blindness, darkness, blend) = live.fog_mob_effect_state();
    assert_eq!(blindness, None);
    assert_eq!(darkness, Some(389));
    assert!(
        (blend - (10.0 / 22.0)).abs() < 1e-3,
        "11 ticks into the 22-tick ramp must read the previous frame's 10/22: {blend}"
    );
    // Halfway through the next tick the lerp sits between the pair.
    live.status_effect_accumulator = 0.025;
    let (_, _, blend) = live.fog_mob_effect_state();
    assert!(
        (blend - (21.0 / 44.0)).abs() < 1e-3,
        "partialTick 0.5 lerp of 10/22 -> 11/22: {blend}"
    );
    live.status_effect_accumulator = 0.0;
    // Run to saturation: the ramp completes at tick 22 and holds.
    for _ in 0..30 {
        live.tick_gameplay_frame(0.05);
    }
    let (_, _, blend) = live.fog_mob_effect_state();
    assert!(
        (blend - 1.0).abs() < 1e-3,
        "sustained darkness reads 1.0: {blend}"
    );
    // Drain past expiry: the last-22-tick window chases the factor to 0
    // and the retained-out effect leaves the neutral blend.
    for _ in 0..400 {
        live.tick_gameplay_frame(0.05);
    }
    let (_, darkness, blend) = live.fog_mob_effect_state();
    assert_eq!(darkness, None, "the effect expired and was retained out");
    assert_eq!(blend, 1.0, "no darkness effect -> neutral blend");
}

/// A `0x40` position sync is `Entity.absMoveTo`: it rewrites the pose pair
/// so the next frame draws the authoritative position exactly, and leaves
/// the walk facts and the pose eye height alone. Only a fresh
/// `LocalPlayer`/dimension reset zeroes those.
#[test]
fn position_sync_snaps_the_pose_without_resetting_the_walk_facts() {
    let (mut live, _tx) = session();
    live.physics_state.on_ground = true;
    live.advance_walk_bob_facts(0.2);
    live.eye_height = 1.27;
    live.snapshot_physics_pose();
    let (walk, stride) = (live.walk_distance, live.stride_distance);
    live.snap_pose_interpolation([8.0, 64.0, 8.0], 45.0, 10.0);
    let pose = PlayerPose {
        feet: [8.0, 64.0, 8.0],
        yaw: 45.0,
        pitch: 10.0,
    };
    assert_eq!(live.pose, Some(pose));
    assert_eq!(
        live.prev_pose,
        Some(pose),
        "the snap must not interpolate from the pre-sync pose"
    );
    assert_eq!(live.eye_height(), 1.27, "the pose eye height survives");
    assert_eq!(live.walk_distance, walk);
    assert_eq!(live.stride_distance, stride);
    assert!(
        !live.view_bob().camera.is_rest(),
        "the camera bob survives the sync"
    );
}

/// Every pinned `assets/blocks_1211.json` row must parse. The table used to
/// drop unparseable rows silently, so a broken pin looked like a modded block;
/// `vanilla_block_mining_rejected_rows` now counts them and the table must
/// cover every non-empty row.
#[test]
fn vanilla_block_mining_rows_all_parse() {
    let rows = VANILLA_BLOCK_MINING_ROWS
        .split('\n')
        .filter(|row| !row.trim().is_empty())
        .count();
    let table = vanilla_block_mining_table();
    assert_eq!(
        vanilla_block_mining_rejected_rows(),
        0,
        "pinned mining rows failed to parse — regenerate assets/blocks_1211.json"
    );
    assert_eq!(table.len(), rows, "one indexed block per pinned row");
    assert!(
        table.contains_key("stone"),
        "the pinned table must carry vanilla block paths"
    );
}
