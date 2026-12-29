// SPDX-License-Identifier: LGPL-3.0-or-later
//! `live_session` physics regression tests.

#![allow(unused_imports)]

use super::super::*;
use super::*;

/// Vanilla `Entity.noPhysics` on the client: `LocalPlayer` copies
/// `isSpectator()`, and `Entity.move`'s first branch then skips the collide
/// call, so a spectator flies through blocks instead of rubber-banding.
#[test]
fn spectator_sets_entity_no_physics() {
    assert_eq!(GAME_MODE_SPECTATOR, 3);
    let mut live = live_flat_session();
    live.game_mode = 0;
    assert!(!live.no_physics(), "survival collides");
    live.game_mode = 1;
    assert!(!live.no_physics(), "creative still collides");
    live.game_mode = 2;
    assert!(!live.no_physics(), "adventure still collides");
    live.game_mode = GAME_MODE_SPECTATOR;
    assert!(live.no_physics(), "spectator has no physics");
}

/// A placed canvas becomes a wall quad input in the session's own
/// dimension, with the anchor's light; a canvas whose asset never arrived
/// is reported as missing instead of drawn blank.
#[test]
fn media_canvases_place_and_remove_through_the_wire() {
    use mod_adapter_core::custom_media::{
        CanvasFacing, CanvasPlacement, MediaPos, MediaWireMessage,
    };

    let mut live = live_flat_session();
    let digest = [7u8; 32];
    let placement = CanvasPlacement {
        id: 41,
        dim: live.world.dimension.name.clone(),
        pos: MediaPos::new(4, 70, -9),
        facing: CanvasFacing::North,
        width_blocks: 3,
        height_blocks: 2,
        media_sha256: digest,
    };
    let frame = MediaWireMessage::CanvasPlace(placement.clone())
        .encode()
        .expect("canvas placement encodes");
    live.apply_custom(ClientCustomChannelEvent::Unknown {
        channel: MEDIA_CHANNEL.to_string(),
        payload: frame,
    })
    .expect("the media channel accepts a placement");
    assert_eq!(live.media.placed_canvases, 1);
    assert_eq!(
        live.media
            .canvases_in_dimension(&live.world.dimension.name)
            .count(),
        1
    );

    let inputs = live.media_canvas_inputs();
    assert_eq!(inputs.len(), 1);
    let input = inputs[0];
    assert_eq!(input.canvas_id, 41);
    assert_eq!(input.pos, [4, 70, -9]);
    assert_eq!(input.facing, Direction::North);
    assert_eq!((input.width_blocks, input.height_blocks), (3, 2));
    assert_eq!(input.digest, digest);

    // Nothing decoded yet: the batch draws no quad and asks for the asset
    // at the tier the canvas's distance selects.
    let mut batch = live.media_canvas_batch([4.0, 70.0, -9.0], 1);
    assert!(batch.quads.is_empty());
    assert_eq!(batch.missing_digests, vec![digest]);
    batch.groups.clear();
    let requests = live.media_asset_request_frames(&batch, [4.0, 70.0, -9.0]);
    assert_eq!(requests.len(), 1);
    assert_eq!(
        MediaWireMessage::decode(&requests[0]).expect("request decodes"),
        MediaWireMessage::RequestAsset {
            digest,
            lod: mod_adapter_core::custom_media::MediaLodTier::Full,
        },
        "a canvas at the camera wants native resolution"
    );

    // A malformed frame is counted, never silently swallowed.
    live.apply_custom(ClientCustomChannelEvent::Unknown {
        channel: MEDIA_CHANNEL.to_string(),
        payload: vec![0u8; 3],
    })
    .expect("a malformed frame is not an error for the session");
    assert_eq!(live.media.dropped_frames, 1);

    let removal = MediaWireMessage::CanvasRemove { canvas_id: 41 }
        .encode()
        .expect("removal encodes");
    live.apply_custom(ClientCustomChannelEvent::Unknown {
        channel: MEDIA_CHANNEL.to_string(),
        payload: removal,
    })
    .expect("the media channel accepts a removal");
    assert_eq!(live.media.removed_canvases, 1);
    assert!(live.media_canvas_inputs().is_empty());

    // `Up`/`Down` is not a wall canvas: the emitter counts it as a skip.
    live.apply_custom(ClientCustomChannelEvent::Unknown {
        channel: MEDIA_CHANNEL.to_string(),
        payload: MediaWireMessage::CanvasPlace(CanvasPlacement {
            facing: CanvasFacing::Up,
            ..placement
        })
        .encode()
        .expect("ceiling placement encodes"),
    })
    .expect("the media channel accepts a ceiling canvas");
    let batch = live.media_canvas_batch([4.0, 70.0, -9.0], 2);
    assert!(batch.quads.is_empty());
    assert_eq!(batch.skipped_canvases, 1);
}

#[test]
fn w17_auto_jump_triggers_on_one_block_step_and_suppresses_when_blocked_or_sneaking() {
    let mut live = LiveSession::offline_with_null_audio();
    let state_count = live.world.state_count.max(4);
    live.world.state_count = state_count;
    seed_air_column(&mut live, state_count);
    live.physics_state.on_ground = true;
    // Place a 1-block solid obstacle at (0, 64, 1) in front of yaw=0 (+Z).
    live.world.apply_block_update([0, 64, 1], 1).unwrap();

    let feet = [0.5, 64.0, 0.7];
    assert!(
        !live.try_auto_jump(feet, 0.0, 1.0, false, false),
        "disabled by default"
    );

    let opts = megu_ui::vanilla_options::VanillaOptions {
        auto_jump: true,
        ..Default::default()
    };
    live.set_vanilla_gameplay_options(&opts);

    assert!(
        live.try_auto_jump(feet, 0.0, 1.0, false, false),
        "auto_jump must trigger for a 1-block solid step with open headroom"
    );
    assert!(
        !live.try_auto_jump(feet, 0.0, 1.0, true, false),
        "sneaking suppresses auto_jump"
    );
    assert!(
        !live.try_auto_jump(feet, 0.0, 1.0, false, true),
        "explicit jump suppresses duplicate auto_jump"
    );

    // Blocking headroom at (0, 65, 1) suppresses auto_jump.
    live.world.apply_block_update([0, 65, 1], 1).unwrap();
    assert!(
        !live.try_auto_jump(feet, 0.0, 1.0, false, false),
        "2-block wall must not trigger auto_jump"
    );

    // Rotated yaw (90 deg faces -X in vanilla) probes via `relative_input`.
    live.world.apply_block_update([1, 64, 2], 1).unwrap();
    let west_feet = [2.3, 64.0, 2.5];
    assert!(
        live.try_auto_jump(west_feet, 90.0, 1.0, false, false),
        "yaw=90 (-X) must detect 1-block obstacle at x=1"
    );
    assert!(
        !live.try_auto_jump(west_feet, -90.0, 1.0, false, false),
        "yaw=-90 (+X) must not trigger on obstacle behind the player"
    );
}

#[test]
fn w18_interaction_range_uses_synced_server_attributes_with_gamemode_fallback() {
    use megu_client::protocol::{WireAttribute, WireAttributeModifier};

    let mut live = LiveSession::offline_with_null_audio();
    live.hud.game_mode = 0;
    assert_eq!(live.block_interaction_range(), 4.5);
    assert_eq!(live.entity_interaction_range(), 3.0);

    live.hud.game_mode = 1;
    assert_eq!(live.block_interaction_range(), 5.0);
    assert_eq!(live.entity_interaction_range(), 5.0);

    live.hud.game_mode = 0;
    live.world.local_player_entity_id = Some(11);
    live.world.entity_attributes.insert(
        11,
        vec![
            WireAttribute {
                attribute: WorldState::vanilla_attribute_id(
                    "minecraft:player.block_interaction_range",
                )
                .unwrap(),
                base: 4.5,
                modifiers: vec![WireAttributeModifier {
                    id: "test:reach_boost".into(),
                    amount: 3.0,
                    operation: 0,
                }],
            },
            WireAttribute {
                attribute: WorldState::vanilla_attribute_id(
                    "minecraft:player.entity_interaction_range",
                )
                .unwrap(),
                base: 3.0,
                modifiers: vec![WireAttributeModifier {
                    id: "test:entity_reach".into(),
                    amount: 1.5,
                    operation: 0,
                }],
            },
        ],
    );
    assert!((live.block_interaction_range() - 7.5).abs() < 1e-9);
    assert!((live.entity_interaction_range() - 4.5).abs() < 1e-9);
}

#[test]
fn local_physics_interpolates_and_queues_tick_poses_after_server_teleport() {
    let (_tx, incoming) = mpsc::sync_channel(1);
    let (outgoing, rx) = mpsc::sync_channel(8);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.status = SessionStatus::Playing;
    let teleport = |x| {
        ClientPlayEvent::Play(PlayEvent::Teleport(TeleportSync {
            x,
            y: 64.0,
            z: 0.0,
            yaw: 0.0,
            pitch: 0.0,
            flags: 0,
            teleport_id: 1,
        }))
    };
    live.apply_event(teleport(0.0)).unwrap();
    live.physics_state.vel[1] = -0.1;

    let mut frames = Vec::new();
    let mut packet_frames = Vec::new();
    for frame in 0..125 {
        let yaw = if frame < 6 {
            180.0
        } else {
            180.0 + frame as f32
        };
        let output = live
            .step_local_player_physics(0.016, 0.0, 1.0, false, true, false, yaw, -5.0)
            .unwrap();
        assert_eq!((output.pose.yaw, output.pose.pitch), (yaw, -5.0));
        frames.push(output);
        if let Ok(command) = rx.try_recv() {
            let WorkerCommand::Movement { movement, .. } = command else {
                panic!("expected a movement command");
            };
            assert_eq!(movement.pose, live.pose.unwrap());
            assert_eq!(movement.strafe, 1.0);
            packet_frames.push(frame);
        }
        assert!(rx.try_recv().is_err());
    }
    assert_eq!(packet_frames.len(), 40);
    assert_eq!(&packet_frames[..3], &[3, 6, 9]);
    assert!(frames[4].pose.feet[0] > frames[3].pose.feet[0]);
    assert!(frames[3].pose.feet[1] > frames[4].pose.feet[1]);
    assert!(frames[4].pose.feet[1] > frames[5].pose.feet[1]);
    assert!(frames[3].eye_height > frames[4].eye_height);
    assert!(frames[4].eye_height > frames[5].eye_height);
    assert!(frames[5].eye_height > 1.27);

    live.apply_event(teleport(100.0)).unwrap();
    let snapped = live
        .step_local_player_physics(0.016, 0.0, 0.0, false, false, false, 160.0, -12.0)
        .unwrap();
    assert_eq!(snapped.pose.feet, [100.0, 64.0, 0.0]);
    // `0x40` position sync snaps feet/look without resetting the player's
    // crouched eye height back to standing `1.62` (Vanilla `handleMovePlayer`).
    assert!(
        (snapped.eye_height - 1.27).abs() < 1e-4,
        "{}",
        snapped.eye_height
    );
    assert_eq!(snapped.walk_bob, (0.0, 0.0));
    assert!(rx.try_recv().is_err());
}

/// Vanilla `Player.tryToStartFallFlying` sets shared flag 7 locally, so the
/// glide starts before the server answers; the server's entity data stays
/// authoritative and reconciles the prediction.
#[test]
fn elytra_deploy_is_predicted_locally_and_reconciled_by_entity_data() {
    let (mut live, _tx, rx) = session_with_commands();
    live.status = SessionStatus::Playing;
    live.player_entity_id = Some(11);
    live.pose = Some(PlayerPose {
        feet: [0.5, 70.0, 0.5],
        yaw: 0.0,
        pitch: 0.0,
    });
    // 432 is the elytra's durability, not its protocol-767 item id; resolve
    // the registry id so the fixture tracks the shipped table.
    let elytra_id =
        megu_proto::item_id_by_name("minecraft:elytra").expect("protocol-767 elytra id");
    assert_eq!(
        crate::recipe_ingest::item_name_for_id(elytra_id),
        "minecraft:elytra"
    );
    live.player_inventory.insert(
        6,
        ItemStackComponents {
            count: 1,
            item_id: elytra_id as i32,
            added: Vec::new(),
            removed: Vec::new(),
        },
    );

    // Grounded: vanilla's `!onGround()` gate refuses the deployment.
    live.physics_state.on_ground = true;
    live.try_start_elytra();
    assert!(!live.start_elytra_requested);
    assert!(rx.try_recv().is_err());

    // Riding and levitation are the other two vanilla gates.
    live.physics_state.on_ground = false;
    live.riding_vehicle = Some(21);
    live.try_start_elytra();
    assert!(!live.start_elytra_requested);
    live.riding_vehicle = None;
    live.apply_event(ClientPlayEvent::Play(PlayEvent::UpdateMobEffect {
        eid: 11,
        effect_id: 24,
        amplifier: 0,
        duration: 200,
        flags: 0,
    }))
    .unwrap();
    live.try_start_elytra();
    assert!(!live.start_elytra_requested);
    live.apply_event(ClientPlayEvent::Play(PlayEvent::RemoveMobEffect {
        eid: 11,
        effect_id: 24,
    }))
    .unwrap();

    // Airborne: the command still leaves and the next tick deploys the
    // glider locally.
    live.try_start_elytra();
    assert!(live.start_elytra_requested);
    assert!(matches!(
        rx.try_recv(),
        Ok(WorkerCommand::PlayerCommand { action: 8, .. })
    ));
    live.step_local_player_physics(0.05, 0.0, 0.0, false, false, false, 0.0, 0.0)
        .expect("glide tick");
    assert!(live.physics_state.elytra_flying);
    assert!(!live.start_elytra_requested);

    // An entry the packet does not carry must not re-apply a stale flags
    // byte over the fresh prediction.
    let mut health_only = vec![0x09, 0x03]; // index 9 float: living health
    health_only.extend_from_slice(&20.0f32.to_be_bytes());
    health_only.push(0xFF);
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetEntityData {
        eid: 11,
        raw_entries: health_only,
    }))
    .unwrap();
    assert!(live.physics_state.elytra_flying);

    // The server's shared flags win: 0x00 ends the glide, 0x80 confirms it.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetEntityData {
        eid: 11,
        raw_entries: vec![0x00, 0x00, 0x00, 0xFF],
    }))
    .unwrap();
    assert!(!live.physics_state.elytra_flying);
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetEntityData {
        eid: 11,
        raw_entries: vec![0x00, 0x00, 0x80, 0xFF],
    }))
    .unwrap();
    assert!(live.physics_state.elytra_flying);
}

/// The mirror half must recover the gate's size ratio, rotate the
/// mesh-space pivot with the transferred orientation, and cancel a
/// nonzero voxel origin exactly — all at once. Expectations are rebuilt
/// from the owning kernel contract (`RigidBodyPose::transfer` +
/// `quaternion_apply`), not from the client's own mirror math.
#[test]
fn straddling_mirror_recovers_gate_scale_with_rotated_pose_and_offset_voxels() {
    let (mut live, _tx) = session();
    // 90° about +Y: the hull's long local axis lands on world -Z, so the
    // aperture straddle and the pivot rotation are both exercised.
    let quat = [
        0.0f32,
        std::f32::consts::FRAC_1_SQRT_2,
        0.0,
        std::f32::consts::FRAC_1_SQRT_2,
    ];
    // Voxel cells start at x=5 — `voxel_origin` is [5,0,0], far from the
    // mesh-space origin a naive implementation would assume.
    let voxels = vec![([5, 0, 0], 1), ([5, 1, 0], 1), ([6, 1, 0], 1)];
    let pivot = [5.5f32, 0.5, 0.5];
    live.apply_event(framed(
        SUBWORLD_SYNC_CHANNEL,
        &sw6d_portal_record_frame(Sw6dPortalRecordSpec {
            subworld_id: 77,
            dimension_id: 0,
            pos: [0.5, 0.5, 0.3],
            quat,
            vel: [0.0, 0.0, -0.1],
            pivot,
            voxels: voxels.clone(),
            revision: 1,
        }),
    ))
    .unwrap();

    use mod_offload::portal_link::{PortalGateLink, PortalPlaneFrame};
    let frame_at = |origin| {
        PortalPlaneFrame::new(origin, [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], 2.0, 3.0)
            .expect("valid portal test frame")
    };
    let gate = PortalGateLink::new(
        7,
        0,
        1,
        frame_at([0.5, 0.5, 0.0]),
        frame_at([0.5, 0.5, 100.0]),
    )
    .expect("valid portal test gate")
    .with_scale(2.0)
    .expect("a positive scale re-validates");
    let mut table = PortalLinkTable::new();
    table.upsert_gate(gate).expect("valid portal test link");
    assert_eq!(live.apply_portal_links_payload(&table.encode()), Ok(1));

    let mirror = live
        .subworlds
        .get_network(77, 1)
        .expect("synthesized target-dimension mirror");
    assert!(
        (f64::from(mirror.transform.scale) - 2.0).abs() < 1.0e-6,
        "the mirror model scale must recover the gate ratio: {:?}",
        mirror.transform
    );

    // Independent expectation: source COM -> kernel transfer -> render
    // origin = mirror COM - R_mirror * (mesh pivot * recovered scale).
    let gate_ref = live
        .portal_link_table()
        .gate(7)
        .expect("installed portal test gate");
    let source_pose = RigidBodyPose {
        dim: 0,
        pos: [0.5, 0.5, 0.3],
        vel: [0.0, 0.0, -0.1],
        omega: [0.0; 3],
        quat: quat.map(f64::from),
        half_extents: sw6d_portal_half_extents(&voxels, pivot.map(f64::from)),
    };
    let mirror_pose = source_pose
        .transfer(gate_ref, false)
        .expect("forward portal transfer");
    let center_local =
        std::array::from_fn(|axis| f64::from(pivot[axis]) - f64::from([5.0f32, 0.0, 0.0][axis]));
    let rotated = portal_quaternion_apply(
        mirror_pose.quat,
        center_local.map(|component| component * 2.0),
    )
    .expect("unit mirror orientation rotates the pivot");
    let expected_origin: [f64; 3] =
        std::array::from_fn(|axis| mirror_pose.pos[axis] - rotated[axis]);
    for axis in 0..3 {
        assert!(
                (f64::from(mirror.transform.position[axis]) - expected_origin[axis]).abs()
                    < 1.0e-4,
                "mirror render origin must be mirror COM minus the scaled, rotated, origin-shifted pivot: {:?} vs {expected_origin:?}",
                mirror.transform.position
            );
        assert!(
            (f64::from(mirror.transform.quaternion[axis]) - mirror_pose.quat[axis]).abs() < 1.0e-6,
            "mirror orientation must be the kernel-transferred quaternion"
        );
    }
}

#[test]
fn modded_open_screen_uses_generic_fallback_geometry() {
    let (mut live, _tx) = session();
    // `menu_type` 42 is outside Vanilla's 0..=24 registry table.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::OpenScreen {
        window_id: 9,
        menu_type: 42,
        title_nbt: Vec::new(),
    }))
    .unwrap();
    let screen = live.open_screen.as_ref().expect("modded screen opens");
    assert_eq!(screen.menu_type, 42);
    assert_eq!(screen.content_slot_count, None);
    let schema = megu_ui::container_screen::menu_schema_or_generic(
        screen.menu_type,
        screen.content_slot_count,
    )
    .expect("modded menu has a generic fallback");
    assert_eq!(schema.menu_id, 2, "generic 9x3 until content arrives");

    // The server's `container_set_content` count sizes the fallback grid:
    // 54 container slots + the conventional 36 player slots.
    let mut payload = vec![0u8; 90];
    payload.push(0); // carried
    live.apply_event(ClientPlayEvent::Play(PlayEvent::ContainerSetContent {
        window_id: 9,
        state_id: 1,
        slot_count: 90,
        raw_payload: payload,
    }))
    .unwrap();
    let screen = live.open_screen.as_ref().unwrap();
    assert_eq!(screen.content_slot_count, Some(90));
    let schema = megu_ui::container_screen::menu_schema_or_generic(
        screen.menu_type,
        screen.content_slot_count,
    )
    .unwrap();
    assert_eq!(schema.menu_id, 5, "9x6 fallback for a 54-slot container");
    assert_eq!(schema.slot_count, 90);
}

/// The same arbitrary modded block without a JAR model still draws — through
/// the procedural fallback — and the fallback is observable.
#[test]
fn kinetic_fallback_template_is_used_only_without_a_jar_block_model() {
    let (mut live, _tx) = session();
    let rows = [(MRS1_WATER_WHEEL_STATE_ID, "zzzmod:rotary_kiln", "y")];
    load_mrs1_fixture_rows(&mut live, &rows);
    live.apply_event(ClientPlayEvent::Play(PlayEvent::BlockUpdate {
        pos: [7, 64, 3],
        state_id: MRS1_WATER_WHEEL_STATE_ID,
    }))
    .unwrap();
    let mut payload = vec![1];
    for value in [0_i32, 7, 64, 3] {
        payload.extend_from_slice(&value.to_be_bytes());
    }
    for value in [16.0_f32, 100.0, 20.0] {
        payload.extend_from_slice(&value.to_be_bytes());
    }
    payload.push(0);
    live.apply_event(framed(CHANNEL_CREATE_KINETIC_SYNC, &payload))
        .unwrap();

    assert_eq!(live.kinetic_template_source_counts(), (0, 1));
    assert_eq!(
        live.kinetic_fallback_block_names().collect::<Vec<_>>(),
        vec!["zzzmod:rotary_kiln"]
    );
    let spec = live
        .kinetic_parts
        .values()
        .next()
        .expect("one part")
        .clone();
    assert!(kinetic_family_mesh_kind(spec.mesh_kind));
    let batch = live
        .subworlds
        .batches()
        .find(|batch| batch.mesh_kind == spec.mesh_kind)
        .expect("the family template batch is resident");
    let (_, max) = template_bounds(&batch.template_vertices);
    // Unknown names get the generic rotor: a hub plus a marker blade, which
    // is wider than the kiln element above.
    assert!(max[0] > 0.25, "{max:?}");
}

#[test]
fn live_tab_team_and_combat_packets_update_the_hud_and_death_fallback() {
    let (_tx, incoming) = mpsc::sync_channel(8);
    let (outgoing, _rx) = mpsc::sync_channel(8);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.status = SessionStatus::Playing;
    let mut apply = |event| live.apply_event(ClientPlayEvent::Play(event)).unwrap();
    apply(PlayEvent::JoinGame {
        entity_id: 11,
        dimension: DimensionMeta::default(),
        hardcore: false,
        game_mode: 0,
    });
    apply(PlayEvent::TabList {
        header_nbt: death_message_nbt("Lobby"),
        footer_nbt: death_message_nbt("Server 1"),
    });
    apply(PlayEvent::PlayerInfo {
        actions: 0x19,
        entries: vec![PlayerInfoUpdateEntry {
            uuid: [88; 16],
            name: Some("Alex".into()),
            properties: vec![],
            chat_session: None,
            game_mode: None,
            listed: Some(true),
            latency: Some(40),
            display_name_nbt: None,
        }],
    });
    apply(PlayEvent::SetPlayerTeam {
        name: "red".into(),
        mode: 0,
        info: Some(Box::new(megu_client::protocol::PlayerTeamInfo {
            display_name_nbt: death_message_nbt("Red"),
            friendly_flags: 0,
            nametag_visibility: "always".into(),
            collision_rule: "never".into(),
            color: 12,
            prefix_nbt: death_message_nbt("["),
            suffix_nbt: death_message_nbt("]"),
        })),
        entities: vec!["Alex".into()],
    });
    apply(PlayEvent::PlayerCombatEnter);
    assert_eq!(live.hud.tab_header, "Lobby");
    assert_eq!(live.hud.tab_footer, "Server 1");
    assert_eq!(live.hud.players, vec![("[Alex]".into(), 40)]);
    assert_eq!(live.hud.player_colors, vec![Some([255, 85, 85])]);
    add_entity(&mut live, 88, 128, [0.0, 64.0, 8.0]);
    assert_eq!(
        live.entity_nametag(88, "Steve")
            .map(|(text, color)| (text.into_owned(), color)),
        Some(("[Alex]".into(), Some([255, 85, 85])))
    );
    assert!(live.hud.combat.in_combat);
    live.last_vfx_tick = Instant::now() - Duration::from_millis(150);
    live.poll([0.0; 3], &[]);
    assert!(live.hud.combat.ticks >= 3);
    let mut apply = |event| live.apply_event(ClientPlayEvent::Play(event)).unwrap();
    apply(PlayEvent::DamageEvent {
        eid: 11,
        source_type: 0,
        source_cause: 89,
        source_direct: 89,
        source_position: None,
    });
    apply(PlayEvent::PlayerCombatEnd { duration: 42 });
    apply(PlayEvent::SetHealth {
        health: 0.0,
        food: 20,
        saturation: 0.0,
    });
    assert!(!live.hud.combat.in_combat);
    assert_eq!(live.hud.combat.ticks, 42);
    assert_eq!(live.hud.combat.last_attacker_id, Some(88));
    assert_eq!(
        live.death_screen_state().unwrap().cause_message.as_deref(),
        Some("Last attacker: Alex")
    );
    live.apply_event(ClientPlayEvent::Play(PlayEvent::Respawn {
        dimension: DimensionMeta::default(),
        game_mode: 0,
    }))
    .unwrap();
    assert_eq!(live.hud.combat, HudCombat::default());
    assert_eq!(
        live.hud.tab_header, "Lobby",
        "tab list persists across dimension changes"
    );
}

/// Vanilla `MultiPlayerGameMode.performUseItemOn`: sneaking with a stack
/// in either hand suppresses the block's own interaction, so only the
/// face-adjacent cell is predicted; an empty-handed sneak still predicts
/// the clicked cell (chest/door use is not skipped).
#[test]
fn sneak_with_an_item_skips_the_block_use_prediction() {
    let (_tx, incoming) = mpsc::sync_channel(8);
    let (outgoing, _rx) = mpsc::sync_channel(16);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.status = SessionStatus::Playing;
    live.hud.hotbar = std::array::from_fn(|_| None);
    live.hud.offhand = None;
    live.hud.selected_slot = 0;

    // Empty hands: `isHandsEmpty()` keeps `skip_block_use` false even
    // while sneaking, so the clicked cell stays predicted.
    live.sneaking = true;
    assert!(live.hands_empty());
    assert!(!live.skips_block_use());
    live.use_item_on(
        LiveSession::MAIN_HAND,
        [10, 64, -3],
        3,
        [0.5, 0.0, 0.5],
        false,
    );
    let sequence = live.use_item_sequence;
    assert_eq!(
        live.pending_interaction_seqs.get(&sequence),
        Some(&vec![[10, 64, -3], [10, 64, -2]]),
        "empty-hand sneak keeps the block interaction prediction"
    );

    // Main hand holding a block: sneak-place skips the block use.
    live.hud.hotbar[0] = Some("minecraft:stone".to_owned());
    assert!(!live.hands_empty());
    assert!(live.skips_block_use());
    live.use_item_on(
        LiveSession::MAIN_HAND,
        [10, 64, -3],
        3,
        [0.5, 0.0, 0.5],
        false,
    );
    let sequence = live.use_item_sequence;
    assert_eq!(
        live.pending_interaction_seqs.get(&sequence),
        Some(&vec![[10, 64, -2]]),
        "sneak-place predicts only the item's face-adjacent cell"
    );

    // Not sneaking: the block interaction runs again.
    live.sneaking = false;
    assert!(!live.skips_block_use());
    live.use_item_on(
        LiveSession::MAIN_HAND,
        [10, 64, -3],
        3,
        [0.5, 0.0, 0.5],
        false,
    );
    let sequence = live.use_item_sequence;
    assert_eq!(
        live.pending_interaction_seqs.get(&sequence),
        Some(&vec![[10, 64, -3], [10, 64, -2]])
    );

    // Off hand only: the `[0, 1]` fallback resolves hand 1, and the
    // sneak rule already covers either hand.
    live.hud.hotbar[0] = None;
    live.hud.offhand = Some("minecraft:torch".to_owned());
    assert_eq!(live.use_hand(), LiveSession::OFF_HAND);
    live.sneaking = true;
    assert!(live.skips_block_use());
}

/// `LivingEntity.getAttackAnim(partial)` for the local player: the
/// stored `attackAnim` is a `swingTime / duration` sawtooth — it
/// never holds `1.0`; the negative-delta wrap renders the
/// `5/6 → 0` tick reset as the final climb to `1.0` and the pose is
/// back at `0` the tick after. The retired frame-clock ramp reached
/// `1.0` in 6 ticks and snapped; vanilla spends a first tick at `0`
/// and completes on tick 7 of the swing.
#[test]
fn local_swing_progress_follows_vanilla_attack_anim_wrap() {
    let (mut live, _tx) = session();
    live.trigger_arm_swing_for(LiveSession::MAIN_HAND);
    // `swing()` installs `swingTime = -1`; each `tick_gameplay_frame`
    // at dt 0.05 fires exactly one 20 Hz entity tick.
    for _ in 0..6 {
        live.tick_gameplay_frame(0.05);
    }
    // Ticks 1-6: swingTime 0→5, attackAnim 0→5/6, oAttackAnim trails
    // one tick behind; at alpha≈0 the render value is oAttackAnim.
    assert!((live.local_swing_progress() - 4.0 / 6.0).abs() < 1e-6);
    live.tick_gameplay_frame(0.05);
    // Tick 7 wraps swingTime 6→0: attackAnim 0 with oAttackAnim 5/6 —
    // the wrap delta (+1/6) climbs through the tick to exactly 1.0.
    live.physics_accumulator = 0.0;
    assert!((live.local_swing_progress() - 5.0 / 6.0).abs() < 1e-6);
    live.physics_accumulator = 0.03;
    let mid = live.local_swing_progress();
    assert!((mid - (5.0 / 6.0 + (1.0 / 6.0) * 0.6)).abs() < 1e-6);
    live.tick_gameplay_frame(0.05);
    assert_eq!(live.local_swing_progress(), 0.0);
}

/// `Entity.getEyeHeight` for the local player: the session's
/// per-tick `eye_height` resolves `Player.updatePlayerPose`, and
/// `SLEEPING` outranks every movement pose in vanilla's cascade —
/// the pose-blind `entity_eye_height` fallback (standing 1.62) is
/// what the light probe used to sample while sneaking or swimming.
#[test]
fn local_eye_height_follows_pose_and_sleeping() {
    let (mut live, _tx) = session();
    assert_eq!(live.local_eye_height(), 1.62);
    live.eye_height = 1.27;
    assert_eq!(live.local_eye_height(), 1.27, "sneak tick value");
    live.eye_height = 0.4;
    assert_eq!(live.local_eye_height(), 0.4, "swim/elytra tick value");
    live.set_sleeping(true);
    assert_eq!(
        live.local_eye_height(),
        PlayerPoseKind::Sleeping.dimensions().eye_height,
        "sleeping outranks the movement pose"
    );
    live.set_sleeping(false);
    assert_eq!(live.local_eye_height(), 0.4);
}

/// Vanilla `LocalPlayer.aiStep` sprint: the sprint *state* — not the raw
/// key — owns the physics flag and the START/STOP_SPRINTING wire packet.
/// Covers the held-key start, the forward-release stop, the double-tap
/// window and the food gate.
#[test]
fn sprint_state_machine_gates_and_wire_flag() {
    let (mut live, _tx, rx) = session_with_commands();
    live.status = SessionStatus::Playing;
    live.player_entity_id = Some(11);
    live.hud.hunger = 20;
    live.physics_state.on_ground = true;
    while rx.try_recv().is_ok() {}

    // Held sprint key + forward impulse starts the sprint and emits
    // START_SPRINTING (entity action 3) exactly once on the transition.
    live.update_sprinting(1.0, 0.0, true, false);
    assert!(live.sprinting, "sprint key + forward must engage sprint");
    live.update_sprinting(1.0, 0.0, true, false);
    assert!(live.sprinting);
    let mut starts = 0;
    while let Ok(cmd) = rx.try_recv() {
        if matches!(cmd, WorkerCommand::PlayerCommand { action: 3, .. }) {
            starts += 1;
        }
    }
    assert_eq!(starts, 1, "START_SPRINTING rides the state edge once");

    // Releasing forward ends the sprint and emits STOP_SPRINTING (4).
    live.update_sprinting(0.0, 0.0, true, false);
    assert!(!live.sprinting, "no forward impulse stops the sprint");
    assert!(matches!(
        rx.try_recv(),
        Ok(WorkerCommand::PlayerCommand { action: 4, .. })
    ));

    // Plain walking (holding W continuously without releasing or holding Ctrl)
    // must NEVER auto-trigger sprint on tick 2 when the double-tap window is armed.
    for tick in 0..15 {
        live.update_sprinting(1.0, 0.0, false, false);
        assert!(
            !live.sprinting,
            "holding W continuously must stay walking (failed on tick {tick})"
        );
    }
    live.update_sprinting(0.0, 0.0, false, false);

    // Double-tap forward engages sprint with no sprint key: first press
    // arms the window, the second press inside it consumes into sprint.
    live.update_sprinting(1.0, 0.0, false, false); // press 1: arm
    assert!(!live.sprinting);
    live.update_sprinting(0.0, 0.0, false, false); // release
    live.update_sprinting(1.0, 0.0, false, false); // press 2: sprint
    assert!(live.sprinting, "double-tap forward must engage sprint");
    live.update_sprinting(0.0, 0.0, false, false); // release -> stop
    assert!(!live.sprinting);

    // Starving below the food gate blocks both triggers.
    live.hud.hunger = 4;
    live.update_sprinting(1.0, 0.0, true, false);
    live.update_sprinting(0.0, 0.0, false, false);
    live.update_sprinting(1.0, 0.0, false, false);
    live.update_sprinting(0.0, 0.0, false, false);
    live.update_sprinting(1.0, 0.0, false, false);
    assert!(!live.sprinting, "food <= 6 must block sprint");
}

#[test]
fn player_abilities_syncs_flags_speeds_and_physics() {
    let (mut live, _tx, _rx) = session_with_commands();
    live.status = SessionStatus::Playing;
    live.apply_event(ClientPlayEvent::Play(PlayEvent::PlayerAbilities {
        flags: 0x0f, // invulnerable + flying + may_fly + instabuild
        flying_speed: 0.1,
        walking_speed: 0.2,
    }))
    .unwrap();
    assert!(live.player_abilities.may_fly());
    assert!(live.player_abilities.flying());
    assert!(live.player_abilities.invulnerable());
    assert!(live.player_abilities.instabuild());
    assert_eq!(live.player_abilities.flying_speed, 0.1);
    assert_eq!(live.player_abilities.walking_speed, 0.2);
    assert!(live.physics_state.is_creative_flying);
    assert_eq!(
        live.physics_state.flying_speed, 0.1,
        "the kernel's creative acceleration tracks the synced ability"
    );

    // A revoke (survival gamemode switch) force-drops flight in the
    // physics mirror too.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::PlayerAbilities {
        flags: 0x00,
        flying_speed: 0.05,
        walking_speed: 0.1,
    }))
    .unwrap();
    assert!(!live.player_abilities.may_fly());
    assert!(!live.physics_state.is_creative_flying);
    assert_eq!(live.physics_state.flying_speed, 0.05);
}

/// `LivingEntity.aiStep` asks `strideDistance` for `min(0.1, speed)` only
/// while the entity stands on ground and is neither swimming nor flying;
/// every other state asks for `0`, so the camera bob decays out through a
/// jump instead of swinging. `walkDist` is the entity's own distance
/// accumulator and keeps advancing whatever the state.
#[test]
fn walk_stride_decays_while_airborne_swimming_and_flying() {
    let (mut live, _tx) = session();
    live.physics_state.on_ground = true;
    live.advance_walk_bob_facts(0.2);
    assert!((live.stride_distance - 0.04).abs() < 1.0e-6);
    let stepped = live.walk_distance;
    live.physics_state.on_ground = false;
    live.advance_walk_bob_facts(0.2);
    assert!(
        live.stride_distance > 0.0 && live.stride_distance < 0.04,
        "an airborne tick chases 0 smoothly, got {}",
        live.stride_distance
    );
    assert!(
        live.walk_distance > stepped,
        "walkDist keeps the limb swing moving in mid-air"
    );
    for _ in 0..24 {
        live.advance_walk_bob_facts(0.2);
    }
    assert!(
        live.stride_distance < 1.0e-6,
        "the stride reaches rest in mid-air, got {}",
        live.stride_distance
    );
    // Swimming and creative flight ask for 0 even on solid footing.
    for (swimming, flying) in [(true, false), (false, true)] {
        live.physics_state.on_ground = true;
        live.physics_state.swimming = swimming;
        live.physics_state.is_creative_flying = flying;
        live.stride_distance = 0.1;
        live.advance_walk_bob_facts(0.2);
        assert!(
            live.stride_distance < 0.1,
            "swimming={swimming} flying={flying} must decay the stride"
        );
    }
}

#[test]
fn sprint_attack_applies_vanilla_06x_slowdown_and_clears_sprint() {
    let (mut live, _tx, _rx) = session_with_commands();
    live.sprinting = true;
    live.physics_state.vel = [0.25, 0.1, -0.2];
    // Fully charged attack (> 0.9) while sprinting slows horizontal vel by 0.6 and ends sprint.
    live.advance_attack_strength(20);
    live.attack_entity(42);
    assert!(!live.sprinting);
    assert!((live.physics_state.vel[0] - 0.15).abs() < 1.0e-9);
    assert!((live.physics_state.vel[1] - 0.1).abs() < 1.0e-9);
    assert!((live.physics_state.vel[2] + 0.12).abs() < 1.0e-9);
    // Uncharged attack while sprinting does not apply sprint-knockback slowdown.
    live.sprinting = true;
    live.physics_state.vel = [0.25, 0.0, 0.0];
    live.reset_attack_strength_ticker();
    live.attack_entity(42);
    assert!(live.sprinting);
    assert!((live.physics_state.vel[0] - 0.25).abs() < 1.0e-9);
}
