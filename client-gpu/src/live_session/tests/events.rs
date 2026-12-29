// SPDX-License-Identifier: LGPL-3.0-or-later
//! `live_session` events regression tests.

#![allow(unused_imports)]

use super::super::*;
use super::*;

/// The display mob comes out of the block entity's own NBT, in both the
/// `SpawnData` and `SpawnPotentials` spellings, and a payload that names
/// no entity yields `None` rather than a guessed mob.
#[test]
fn spawner_mob_id_decodes_from_nbt() {
    // NBT writers for the three shapes the parser resolves.
    fn name_bytes(name: &str) -> Vec<u8> {
        let mut out = (name.len() as u16).to_be_bytes().to_vec();
        out.extend_from_slice(name.as_bytes());
        out
    }
    fn compound_payload(entries: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        for entry in entries {
            out.extend_from_slice(entry);
        }
        out.push(0x00);
        out
    }
    fn named_compound(name: &str, entries: &[Vec<u8>]) -> Vec<u8> {
        let mut out = vec![0x0a];
        out.extend_from_slice(&name_bytes(name));
        out.extend_from_slice(&compound_payload(entries));
        out
    }
    fn string_tag(name: &str, value: &str) -> Vec<u8> {
        let mut out = vec![0x08];
        out.extend_from_slice(&name_bytes(name));
        out.extend_from_slice(&(value.len() as u16).to_be_bytes());
        out.extend_from_slice(value.as_bytes());
        out
    }
    fn entity_compound(id: &str) -> Vec<u8> {
        named_compound("entity", &[string_tag("id", id)])
    }
    fn root(entries: &[Vec<u8>]) -> Vec<u8> {
        // Protocol 767 network NBT: unnamed root compound (`0x0a` followed
        // directly by entries and `0x00`, with no 2-byte root name length).
        let mut out = vec![0x0a];
        out.extend_from_slice(&compound_payload(entries));
        out
    }

    // `{ SpawnData: { entity: { id: "minecraft:zombie" } } }`.
    let spawn_data = root(&[named_compound(
        "SpawnData",
        &[entity_compound("minecraft:zombie")],
    )]);
    assert_eq!(
        parse_spawner_mob_id(&spawn_data).as_deref(),
        Some("minecraft:zombie")
    );

    // `SpawnPotentials: [{ data: { entity: { id: "minecraft:blaze" } } }]`.
    let entry = compound_payload(&[named_compound(
        "data",
        &[entity_compound("minecraft:blaze")],
    )]);
    let mut list = vec![0x09];
    list.extend_from_slice(&name_bytes("SpawnPotentials"));
    list.push(0x0a);
    list.extend_from_slice(&1i32.to_be_bytes());
    list.extend_from_slice(&entry);
    assert_eq!(
        parse_spawner_mob_id(&root(&[list])).as_deref(),
        Some("minecraft:blaze")
    );

    // Nothing to show: an empty payload, a bare compound, and a payload
    // whose `entity` carries no `id`.
    assert_eq!(parse_spawner_mob_id(&[]), None);
    assert_eq!(parse_spawner_mob_id(&root(&[])), None);
    assert_eq!(
        parse_spawner_mob_id(&root(&[named_compound(
            "SpawnData",
            &[named_compound("entity", &[])]
        )])),
        None
    );
}

/// `megu:gui_v1` (`GGB1`) is the Tier-2 mod GUI lane: a valid batch is
/// decoded and handed to the window, a malformed one is counted and never
/// reaches the draw list, and a vanilla session holds no batch at all.
#[test]
fn gui_bridge_batch_decodes_the_g1_widget_wire_on_the_live_session() {
    use megu_ui::gui_bridge::GuiBridgeDrawOp;

    let (mut live, _tx) = session();
    // Vanilla: nothing published, nothing to lower.
    assert!(live.take_gui_bridge_batch().is_none());

    let batch = megu_ui::gui_bridge::GuiBridgeBatch::new(vec![
        GuiBridgeDrawOp::FillRect {
            x: 4,
            y: 6,
            w: 32,
            h: 18,
            rgba: [10, 20, 30, 255],
        },
        GuiBridgeDrawOp::DrawText {
            x: 8,
            y: 8,
            scale: 1,
            rgba: [255; 4],
            text: "furnace".to_owned(),
        },
    ]);
    let payload = megu_ui::gui_bridge::encode_batch(&batch).expect("a well-formed batch encodes");
    live.ingest_custom_channel_payload_for_test(GUI_BRIDGE_CHANNEL, &payload);
    let decoded = live
        .take_gui_bridge_batch()
        .expect("the session hands the batch to the window");
    assert_eq!(decoded.ops, batch.ops);
    // Taken once: the window installs it, the session does not replay it.
    assert!(live.take_gui_bridge_batch().is_none());
    assert_eq!(live.gui_bridge_frames_rejected, 0);

    // A truncated frame is refused by the codec and counted, never queued.
    live.ingest_custom_channel_payload_for_test(GUI_BRIDGE_CHANNEL, b"GGB1\x01");
    assert!(live.take_gui_bridge_batch().is_none());
    assert_eq!(live.gui_bridge_frames_rejected, 1);
}

#[test]
fn w15_set_entity_motion_updates_local_player_velocity_and_ignores_other_eids() {
    let mut live = LiveSession::offline_with_null_audio();
    live.player_entity_id = Some(42);
    live.physics_state.on_ground = true;
    live.physics_state.vel = [0.0, 0.0, 0.0];

    live.apply_play(
        PlayEvent::SetEntityMotion {
            eid: 99,
            vx: 0.5,
            vy: 0.4,
            vz: -0.25,
        },
        None,
    )
    .expect("apply other eid motion");
    assert_eq!(live.physics_state.vel, [0.0, 0.0, 0.0]);
    assert!(live.physics_state.on_ground);

    live.apply_play(
        PlayEvent::SetEntityMotion {
            eid: 42,
            vx: 0.5,
            vy: 0.4,
            vz: -0.25,
        },
        None,
    )
    .expect("apply local player motion");
    assert!((live.physics_state.vel[0] - 0.5).abs() < 1e-9);
    assert!((live.physics_state.vel[1] - 0.4).abs() < 1e-9);
    assert!((live.physics_state.vel[2] - (-0.25)).abs() < 1e-9);
    assert!(!live.physics_state.on_ground);
}

#[test]
fn kinetic_wire_parts_rotate_independently_feed_goggles_and_evict() {
    let (mut live, tx) = session();
    let mut payload = vec![2];
    for (x, rpm) in [(4, 60.0_f32), (5, -30.0_f32)] {
        for value in [0_i32, x, 64, 8] {
            payload.extend_from_slice(&value.to_be_bytes());
        }
        for value in [rpm, 100.0, 45.0] {
            payload.extend_from_slice(&value.to_be_bytes());
        }
        payload.push(u8::from(x == 5));
    }
    tx.send(WorkerMessage::Play(framed(
        CHANNEL_CREATE_KINETIC_SYNC,
        &payload,
    )))
    .unwrap();
    live.poll([0.0; 3], &[]);
    assert_eq!(live.kinetic_part_count(), 2);
    // No world block state under the parts: both register the generic
    // rotor template (axle + hub + marker blade = 3 boxes = 72 verts)
    // keyed `family 6 * 4 + axis Y slot 1`.
    let batch = live.subworlds.batches().next().unwrap();
    assert_eq!(batch.mesh_kind, 25);
    assert_eq!(batch.template_vertices.len(), 72);
    assert_eq!(live.kinetic_pos_to_id.get(&(0, (4, 64, 8))), Some(&0));
    assert_eq!(live.kinetic_pos_to_id.get(&(0, (5, 64, 8))), Some(&1));
    let first = live.block_inspector_telemetry_at((4, 64, 8)).unwrap();
    let second = live.block_inspector_telemetry_at((5, 64, 8)).unwrap();
    assert_eq!((first.rpm, second.rpm), (60.0, -30.0));
    assert_eq!(second.network_stress_used, 45.0);
    assert!(second.overstressed);

    live.sync_kinetic_live_parts(1.0);
    assert_eq!(live.subworlds.batches().next().unwrap().instances.len(), 2);
    assert!((live.kinetic_live_angles[&0] - std::f32::consts::TAU).abs() < 1e-5);
    assert!((live.kinetic_live_angles[&1] + std::f32::consts::PI).abs() < 1e-5);
    live.apply_event(ClientPlayEvent::Play(PlayEvent::BlockUpdate {
        pos: [4, 64, 8],
        state_id: 0,
    }))
    .unwrap();
    assert_eq!(live.kinetic_part_count(), 1);
    assert!(live.block_inspector_telemetry_at((4, 64, 8)).is_none());
    live.apply_event(ClientPlayEvent::Play(PlayEvent::UnloadChunk {
        cx: 0,
        cz: 0,
    }))
    .unwrap();
    assert_eq!(live.kinetic_part_count(), 0);
}

#[test]
fn generic_mod_channels_reach_the_custom_payload_inbox() {
    let (mut live, _tx) = session();
    live.ingest_custom_channel_payload_for_test("mymod:sync", &[1, 2, 3]);
    assert_eq!(live.custom_payload_inbox.queued_len(), 1);
    assert_eq!(live.custom_payload_inbox.entries()[0].channel, "mymod:sync");
    assert_eq!(
        live.custom_payload_inbox.entries()[0].payload,
        vec![1, 2, 3]
    );
    // `minecraft:register` is tracked as channel negotiation, not queued.
    live.ingest_custom_channel_payload_for_test("minecraft:register", b"mymod:sync\0");
    assert!(live.custom_payload_inbox.is_registered("mymod:sync"));
    assert_eq!(live.custom_payload_inbox.queued_len(), 1);
    // A malformed channel is counted, never queued or panicked on.
    live.ingest_custom_channel_payload_for_test("mymod", &[0]);
    assert_eq!(
        live.custom_payload_inbox.stats().rejected_malformed_channel,
        1
    );
}

#[test]
#[cfg(megu_vanilla_data)]
fn held_map_snapshot_resolves_inventory_component_and_live_patches() {
    let (mut live, _tx) = session();
    let patch = |map_id, color| {
        ClientPlayEvent::Play(PlayEvent::MapItemData {
            map_id,
            scale: 2,
            locked: false,
            icons: None,
            columns: 1,
            rows: 1,
            x: 0,
            y: 0,
            colors: vec![color],
        })
    };
    live.apply_event(patch(19, 18)).unwrap();
    assert!(live.hud.held_map.is_none());
    let id = megu_proto::ProtocolTable::v767_builtin()
        .registry_id("minecraft:item", "minecraft:filled_map")
        .unwrap();
    let mut stack = vec![1];
    write_varint(&mut stack, id as i32);
    stack.extend([1, 0, 26, 19]); // added=1, removed=0, map_id=19
    live.apply_event(ClientPlayEvent::Play(PlayEvent::ContainerSetSlot {
        window_id: 0,
        state_id: 1,
        slot: 36,
        raw_item: stack,
    }))
    .unwrap();
    let first = live.hud.held_map.clone().unwrap();
    assert_eq!(first.id, 19);
    assert_eq!(first.pixels[0], [255, 0, 0, 255]);
    live.apply_event(patch(21, 6)).unwrap();
    assert!(Arc::ptr_eq(live.hud.held_map.as_ref().unwrap(), &first));
    live.apply_event(patch(19, 6)).unwrap();
    assert_eq!(
        live.hud.held_map.as_ref().unwrap().pixels[0],
        [127, 178, 56, 255]
    );
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetCarriedItem(1)))
        .unwrap();
    assert!(live.hud.held_map.is_none());
}

/// Every gameplay `LiveSession` producer must enqueue its
/// `WorkerCommand` — the window's dig/place/attack/hotbar/sneak
/// dispatch rides on these.
#[test]
fn gameplay_producers_enqueue_worker_commands() {
    let (_tx, incoming) = mpsc::sync_channel(8);
    let (outgoing, rx) = mpsc::sync_channel(16);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.status = SessionStatus::Playing;
    live.apply_event(ClientPlayEvent::Play(PlayEvent::JoinGame {
        entity_id: 11,
        dimension: DimensionMeta::default(),
        hardcore: false,
        game_mode: 0,
    }))
    .unwrap();
    // JoinGame -> reset_dimension clears the pose; re-set after join.
    live.pose = Some(PlayerPose {
        feet: [1.0, 64.0, 1.0],
        yaw: 90.0,
        pitch: -10.0,
    });
    live.sneaking = true;

    live.attack_entity(42);
    live.interact_entity(42, Some([1.0, 2.0, 3.0]), LiveSession::MAIN_HAND);
    live.dig_start([10, 64, -3], 1);
    live.dig_abort([10, 64, -3], 1);
    live.dig_finish([10, 64, -3], 1);
    live.set_carried_item(4);
    live.player_command(0); // start sneak
    live.player_command(3); // start sprint
    live.use_item(0);
    live.use_item_on(0, [10, 64, -3], 1, [0.5, 0.0, 0.5], false);
    live.swing(0);

    let mut commands = Vec::new();
    while let Ok(cmd) = rx.try_recv() {
        commands.push(cmd);
    }
    assert!(
        commands.iter().any(|c| matches!(
            c,
            WorkerCommand::Interact {
                target: 42,
                action: 1,
                sneaking: true,
                ..
            }
        )),
        "attack must enqueue Interact action 1"
    );
    assert!(commands.iter().any(|c| matches!(
        c,
        WorkerCommand::Interact {
            target: 42,
            action: 2,
            at: Some(_),
            ..
        }
    )));
    for status in [0, 1, 2] {
        assert!(
            commands.iter().any(|c| matches!(
                c,
                WorkerCommand::PlayerAction { status: s, .. } if *s == status
            )),
            "dig status {status} missing"
        );
    }
    assert!(commands
        .iter()
        .any(|c| matches!(c, WorkerCommand::SetCarriedItem { slot: 4 })));
    for action in [0, 3] {
        assert!(commands.iter().any(|c| matches!(
            c,
            WorkerCommand::PlayerCommand {
                entity_id: 11,
                action: a,
                ..
            } if *a == action
        )));
    }
    assert!(commands
        .iter()
        .any(|c| matches!(c, WorkerCommand::UseItem { .. })));
    assert!(commands
        .iter()
        .any(|c| matches!(c, WorkerCommand::UseItemOn { .. })));
    assert!(commands
        .iter()
        .any(|c| matches!(c, WorkerCommand::Swing { hand: 0 })));

    // Movement carries the sneak bit through to `player_input`.
    live.send_movement(PlayerMovement {
        pose: PlayerPose {
            feet: [1.0, 64.0, 2.0],
            yaw: 0.0,
            pitch: 0.0,
        },
        strafe: 0.0,
        forward: 1.0,
        jump: false,
        sneak: true,
    });
    assert!(live.sneaking);
    let Ok(WorkerCommand::Movement { movement: m, .. }) = rx.try_recv() else {
        panic!("expected Movement command");
    };
    assert!(m.sneak);
}

/// Vanilla `ClientPacketListener.handleLogin` constructs `LocalPlayer`
/// client-side — no `add_entity` ever names it — so the session mirrors
/// the spawn facts the entity draw chain consumes into
/// [`Self::local_player_tracked`]. This pins the spawn -> tracked row ->
/// render-entry leg of the player model chain: without it
/// `entity_render_entries` skips the local player forever and the model
/// never reaches the draw set (the beta.3 invisible-player defect).
#[test]
fn local_player_joins_render_entries_without_add_entity() {
    let (mut live, _tx) = session();
    live.player_entity_id = Some(7);
    // No pose yet: nothing mirrored, nothing to draw.
    assert_eq!(live.local_player_render_eid(), None);
    live.pose = Some(PlayerPose {
        feet: [1.5, 64.0, -2.5],
        yaw: 90.0,
        pitch: 10.0,
    });
    live.tick_gameplay_frame(0.05);

    assert_eq!(live.local_player_render_eid(), Some(7));
    let entries: Vec<_> = live.entity_render_entries().collect();
    let (_, spec, pos, tracked) = entries
        .iter()
        .find(|(eid, ..)| *eid == 7)
        .expect("the local player must join the render entries");
    assert!(spec.is_player);
    assert_eq!(*pos, [1.5, 64.0, -2.5]);
    let tracked = tracked.expect("the mirror carries a tracked row");
    assert_eq!(tracked.pos, [1.5, 64.0, -2.5]);
    assert_eq!(tracked.head_yaw_deg, 90.0);
    assert_eq!(tracked.pitch_deg, 10.0);

    // Held and worn stacks mirror into the equipment map the appearance
    // pass reads: hotbar slot 36 main hand, container slot 6 chest
    // armor -> wire equipment slot 4.
    let torch = megu_proto::item_id_by_name("minecraft:torch").expect("torch id") as i32;
    let chest =
        megu_proto::item_id_by_name("minecraft:diamond_chestplate").expect("chestplate id") as i32;
    for (slot, id) in [(36, torch), (6, chest)] {
        live.player_inventory.insert(
            slot,
            ItemStackComponents {
                count: 1,
                item_id: id,
                added: Vec::new(),
                removed: Vec::new(),
            },
        );
    }
    live.tick_gameplay_frame(0.05);
    assert_eq!(
        live.entity_equipment_stack(7, 0).map(|stack| stack.item_id),
        Some(torch)
    );
    assert_eq!(
        live.entity_equipment_stack(7, 4).map(|stack| stack.item_id),
        Some(chest)
    );
    let tracked = live.local_player_tracked.as_ref().expect("mirror row");
    // `equipment_slots` bit i is wire slot i — mainhand 0, chest 4.
    assert_eq!(
        tracked.equipment_slots & ((1 << 0) | (1 << 4)),
        (1 << 0) | (1 << 4)
    );

    // A wire `add_entity` under the player's own id must not
    // double-draw: the mirror yields to the server-spawned row.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::AddEntity {
        eid: 7,
        uuid: [9; 16],
        entity_type: i32::from(megu_client_mesh::entity_rig::PLAYER_ENTITY_TYPE_ID),
        x: 1.5,
        y: 64.0,
        z: -2.5,
        pitch: 0.0,
        yaw: 0.0,
        head_yaw: 0.0,
        data: 0,
        vx: 0.0,
        vy: 0.0,
        vz: 0.0,
    }))
    .unwrap();
    assert_eq!(live.local_player_render_eid(), None);
    assert_eq!(
        live.entity_render_entries()
            .filter(|(eid, ..)| *eid == 7)
            .count(),
        1,
        "the server-spawned row is the only draw for the shared id"
    );
}

#[test]
fn action_commands_encode_through_the_worker_channel() {
    let (tx, incoming) = mpsc::sync_channel(8);
    let (outgoing, rx) = mpsc::sync_channel(8);
    let _ = tx;
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.status = SessionStatus::Playing;
    live.pose = Some(PlayerPose {
        feet: [0.0; 3],
        yaw: 90.0,
        pitch: 10.0,
    });

    live.send_chat("hello world");
    live.use_item(0);
    live.drop_item(false);
    live.drop_item(true);
    live.swap_offhand();
    live.swing(1);
    live.container_close(3);

    let cmd = rx.recv().unwrap();
    assert!(matches!(cmd, WorkerCommand::Chat(ref m) if m == "hello world"));
    assert!(matches!(
        rx.recv().unwrap(),
        WorkerCommand::UseItem {
            hand: 0,
            sequence: 1,
            yaw,
            pitch,
        } if yaw == 90.0 && pitch == 10.0
    ));
    assert!(matches!(
        rx.recv().unwrap(),
        WorkerCommand::PlayerAction {
            status: 4,
            sequence: 2,
            ..
        }
    ));
    assert!(matches!(
        rx.recv().unwrap(),
        WorkerCommand::PlayerAction {
            status: 3,
            sequence: 3,
            ..
        }
    ));
    assert!(matches!(
        rx.recv().unwrap(),
        WorkerCommand::PlayerAction {
            status: 6,
            sequence: 4,
            ..
        }
    ));
    assert!(matches!(
        rx.recv().unwrap(),
        WorkerCommand::Swing { hand: 1 }
    ));
    assert!(matches!(
        rx.recv().unwrap(),
        WorkerCommand::ContainerClose { window_id: 3 }
    ));
}

#[test]
fn play_ping_is_recorded_session_side() {
    let (mut live, _tx, _rx) = session_with_commands();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::Ping(42)))
        .unwrap();
    assert_eq!(live.last_server_ping, Some(42));
}

#[test]
fn resend_client_information_emits_only_on_change_while_playing() {
    let (mut live, _tx, rx) = session_with_commands();
    // Still connecting: resends must not fire before play.
    live.resend_client_information(12);
    assert!(rx.try_recv().is_err());

    live.status = SessionStatus::Playing;
    live.client_view_distance = 10;
    live.resend_client_information(10); // unchanged: no packet
    assert!(rx.try_recv().is_err());
    live.resend_client_information(12);
    match rx.try_recv() {
        Ok(WorkerCommand::ClientInformation {
            view_distance,
            options,
        }) => {
            assert_eq!(view_distance, 12);
            assert_eq!(options, ClientInformationOptions::default());
        }
        _ => panic!("expected ClientInformation"),
    }
    assert_eq!(live.client_view_distance, 12);
    live.resend_client_information(12); // second identical call no-ops
    assert!(rx.try_recv().is_err());
}

#[test]
fn client_information_options_seeded_pre_play_flush_on_connected() {
    let (mut live, tx, rx) = session_with_commands();
    let options = ClientInformationOptions {
        skin_parts: 0x41, // cape + hat only (`cmy` bits 0 and 6)
        main_hand: 0,     // left (`btg.a`)
        chat_visibility: 2,
        ..ClientInformationOptions::default()
    };
    // The settings screen seeds while the handshake/configuration
    // phase is still running: the tuple is stored but nothing is
    // sent before `Playing`.
    live.sync_client_information(10, options.clone());
    assert_eq!(live.client_information_options, options);
    assert!(rx.try_recv().is_err());

    tx.send(WorkerMessage::Connected).unwrap();
    live.poll([0.0; 3], &[]);
    assert_eq!(live.status, SessionStatus::Playing);
    match rx.try_recv() {
        Ok(WorkerCommand::ClientInformation {
            view_distance,
            options: sent,
        }) => {
            assert_eq!(view_distance, 10);
            assert_eq!(sent, options);
        }
        _ => panic!("expected ClientInformation"),
    }
    // The flush is one-shot: further polls never re-announce.
    live.poll([0.0; 3], &[]);
    while let Ok(cmd) = rx.try_recv() {
        assert!(
            !matches!(cmd, WorkerCommand::ClientInformation { .. }),
            "duplicate client_information"
        );
    }
}

#[test]
fn client_information_payload_encodes_vanilla_field_order() {
    let options = ClientInformationOptions {
        language: "ja_jp".to_string(),
        chat_visibility: 2,
        chat_colors: false,
        skin_parts: 0x41,
        main_hand: 0,
        allow_server_listings: false,
    };
    // Protocol 767 has no `split_particle_status` tail.
    let payload = encode_client_information(12, &options, megu_proto::ProtocolVersion::V1_21_1);
    let mut expected = vec![0x05];
    expected.extend_from_slice(b"ja_jp");
    expected.extend_from_slice(&[12, 0x02, 0x00, 0x41, 0x00, 0x00, 0x00]);
    assert_eq!(payload, expected);
    // 26.3 appends the particle-status varint.
    let payload_777 = encode_client_information(12, &options, megu_proto::ProtocolVersion::V26_3);
    let mut expected_777 = expected.clone();
    expected_777.push(0x00);
    assert_eq!(payload_777, expected_777);
}

#[test]
fn kernel_probe_dispatches_challenger_and_switches_on_real_timings() {
    let (mut live, _tx) = session();
    let selected = live.active_kernel_mode();
    let challenger = match selected {
        ComputeKernelMode::LutBatch => ComputeKernelMode::RecomputeSwar,
        ComputeKernelMode::RecomputeSwar => ComputeKernelMode::LutBatch,
    };

    // Ordinary polls dispatch the incumbent mode.
    for _ in 0..KERNEL_PROBE_INTERVAL_POLLS - 1 {
        assert_eq!(live.dispatch_kernel_mode(), selected);
    }
    assert_eq!(live.kernel_probe_count(), 0);
    // Every interval-th poll arms a single challenger dispatch so the
    // non-selected arm receives real measurements.
    assert_eq!(live.dispatch_kernel_mode(), challenger);
    assert_eq!(live.executed_kernel_mode(), challenger);
    assert_eq!(live.kernel_probe_count(), 1);
    assert_eq!(live.dispatch_kernel_mode(), selected);
    assert_eq!(live.executed_kernel_mode(), selected);

    // The switch can only ever happen because probes feed challenger
    // timings: consistently faster challenger samples flip the
    // selection after four qualifying observations.
    for _ in 0..8 {
        live.kernel_autotuner.observe_sample(selected, 20_000_000);
        live.kernel_autotuner.observe_sample(challenger, 2_000_000);
    }
    assert_eq!(
        live.active_kernel_mode(),
        challenger,
        "consistently faster challenger timings must flip selected_mode"
    );
}

/// Vsync-locked cheap frames: the adaptive work budgets must price
/// frame WORK (5 ms here), never the 16.67 ms period vsync pins — a
/// period-fed P95 sits inside every controller's hold band forever and
/// the budget PID's wound-up integral ratchets `budget_scale` to its
/// floor, the chronic mesh starvation behind visible stutter.
#[test]
fn frame_budgets_consume_work_time_not_vsync_period() {
    let (mut live, _tx) = session();
    let mut ui = UiState::new();
    // 240 vsync-locked 60 Hz frames whose real work is only 5 ms.
    for _ in 0..240 {
        live.record_frame_and_refresh_compact_debug_hud(1.0 / 60.0, 0.005, &mut ui);
    }
    let p95 = live
        .p95_frame_ms()
        .expect("P² P95 bootstraps on work samples");
    assert!(
        p95 < 10.0,
        "P95 must track frame WORK (~5 ms), got {p95} ms — a \
             period-fed signal would read ~16.7 ms here"
    );
    assert!(
        live.frame_budget_scale() > 0.9,
        "cheap vsync-locked frames must keep the PID at full budget, \
             got {}",
        live.frame_budget_scale()
    );
    // The HUD fps ring still records the real period — 60 fps, not 200.
    assert!(
        (live.frame_timings.frame_ms_avg() - 1000.0 / 60.0).abs() < 0.5,
        "HUD timing keeps the frame period: {}",
        live.frame_timings.frame_ms_avg()
    );
}

/// `game_event` session ids: mode flip mirrors into both the session
/// and `hud.game_mode` (the layout vitals gate), `win_game` records
/// the credits request, `enable_respawn_screen` flips the flag, and
/// the demo event surfaces its hint as a chat line.
#[test]
fn game_event_feeds_game_mode_respawn_flag_and_demo_hints() {
    let (mut live, _tx) = session();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::GameEvent {
        event: 3,
        value: 1.0,
    }))
    .unwrap();
    assert_eq!(live.game_mode, 1);
    assert_eq!(live.hud.game_mode, 1);

    live.apply_event(ClientPlayEvent::Play(PlayEvent::GameEvent {
        event: 4,
        value: 1.0,
    }))
    .unwrap();
    assert!(live.pending_end_credits);

    live.apply_event(ClientPlayEvent::Play(PlayEvent::GameEvent {
        event: 11,
        value: 0.0,
    }))
    .unwrap();
    assert!(!live.respawn_screen_enabled);

    let chat_before = live.hud.chat_lines.len();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::GameEvent {
        event: 5,
        value: 103.0,
    }))
    .unwrap();
    assert_eq!(live.hud.chat_lines.len(), chat_before + 1);
    assert!(live.hud.chat_lines[chat_before].contains("jump"));

    // `reset_dimension` (respawn/login) clears the credits request.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::Respawn {
        dimension: DimensionMeta::default(),
        game_mode: 0,
    }))
    .unwrap();
    assert!(!live.pending_end_credits);
}

/// `level_event` 2001 is `ClientLevel.addDestroyBlockEffect` ->
/// `ParticleEngine.destroy`: a `0.25`-block lattice of `TerrainParticle`s
/// seeded from the destroyed state's own shape boxes. Megu used to emit a
/// fixed `OreOrStone` spark burst here instead (BP-1).
#[test]
fn block_break_level_event_spawns_the_vanilla_debris_lattice() {
    let (mut live, _tx) = session();
    // Builtin fallback table: state 1 is an opaque cube with the unit box.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::LevelEvent {
        event: 2001,
        pos: [4, 64, -3],
        data: 1,
        disable_relative_volume: false,
    }))
    .unwrap();
    assert_eq!(live.vanilla_particles.len(), 64);
    for particle in live.vanilla_particles.particles() {
        assert_eq!(particle.kind.canonical(), VanillaParticleKind::Block);
        assert_eq!(particle.payload, VanillaParticlePayload::BlockState(1));
        let terrain = particle.terrain.expect("TerrainParticle");
        assert_eq!(terrain.ticks.gravity, 1.0);
        assert_eq!(terrain.ticks.friction, 0.98);
        for axis in 0..3 {
            let local = particle.pos[axis] - [4.0f32, 64.0, -3.0][axis];
            assert!((0.0..1.0).contains(&local), "{local}");
        }
    }
    // Vanilla spawns no sparks for a block break: the debris *is* the FX.
    assert!(
        live.tactile_sim().particles().is_empty(),
        "the hardcoded spark burst is gone"
    );
}

/// Air has no shape boxes, so `forAllBoxes` visits nothing and vanilla
/// spawns nothing at all.
#[test]
fn block_break_level_event_on_air_spawns_nothing() {
    let (mut live, _tx) = session();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::LevelEvent {
        event: 2001,
        pos: [0, 64, 0],
        data: 0,
        disable_relative_volume: false,
    }))
    .unwrap();
    assert!(live.vanilla_particles.is_empty());
}

#[test]
fn sign_update_payload_decodes_to_position_face_and_lines() {
    // Vanilla `ServerboundSignUpdatePacket` body layout: Position
    // (packed i64, x:26|z:26|y:12), is_front bool, then four
    // VarInt-prefixed UTF-8 strings — including multi-byte CJK.
    let lines: [String; 4] = [
        "看板のテキスト".to_owned(),
        "line2".to_owned(),
        "san行目".to_owned(),
        String::new(),
    ];
    let payload = encode_sign_update_payload((-300, 64, 12345), true, &lines);
    let mut r = WireReader::new(&payload);
    assert_eq!(r.read_position().unwrap(), [-300, 64, 12345]);
    assert!(r.read_bool().unwrap());
    for want in &lines {
        assert_eq!(&r.read_string(384).unwrap(), want);
    }
    assert_eq!(r.remaining(), 0);

    // is_front=false round-trips the face flag.
    let payload = encode_sign_update_payload((0, -60, 0), false, &lines);
    let mut r = WireReader::new(&payload);
    assert_eq!(r.read_position().unwrap(), [0, -60, 0]);
    assert!(!r.read_bool().unwrap());
}

#[test]
fn permission_events_only_apply_to_local_player() {
    let mut live = LiveSession::offline_with_null_audio();
    live.player_entity_id = Some(7);
    live.apply_play(PlayEvent::EntityEvent { eid: 8, status: 28 }, None)
        .unwrap();
    assert_eq!(live.permission_level, 0);
    live.apply_play(PlayEvent::EntityEvent { eid: 7, status: 26 }, None)
        .unwrap();
    assert_eq!(live.permission_level, 2);
    live.apply_play(PlayEvent::EntityEvent { eid: 7, status: 2 }, None)
        .unwrap();
    assert_eq!(live.permission_level, 2);
}

#[test]
fn join_game_and_respawn_propagate_creative_game_mode_to_hud() {
    let mut live = LiveSession::offline_with_null_audio();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::JoinGame {
        entity_id: 7,
        dimension: DimensionMeta::default(),
        hardcore: false,
        game_mode: 1,
    }))
    .unwrap();
    assert_eq!(live.game_mode, 1, "JoinGame must carry Creative mode");
    assert_eq!(
        live.hud.game_mode, 1,
        "HUD must hide survival vitals in Creative"
    );

    live.apply_event(ClientPlayEvent::Play(PlayEvent::Respawn {
        dimension: DimensionMeta::default(),
        game_mode: 2,
    }))
    .unwrap();
    assert_eq!(live.game_mode, 2, "Respawn must carry Adventure mode");
    assert_eq!(live.hud.game_mode, 2);
}

#[test]
fn seeded_dispatcher_omits_non_vanilla_navigation_commands() {
    let dispatcher = seeded_command_dispatcher();
    for cmd in ["megu", "aero", "hub", "server", "world"] {
        // Brigadier completes on the typed prefix — the chat bar
        // asks at the cursor, so a one-letter head must offer it.
        let prefix = &cmd[..1];
        let suggestions = dispatcher
            .complete_suggestions(prefix, prefix.len())
            .unwrap_or_else(|_| panic!("suggestions for {cmd}"));
        assert!(
            !(0..suggestions.len()).any(|i| suggestions.get(i) == Some(cmd)),
            "seeded dispatcher must not invent /{cmd}"
        );
    }
}

#[test]
fn add_experience_orb_wires_position_value_rig_and_remove_prunes_value() {
    let (mut live, _tx) = session();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::AddExperienceOrb {
        eid: 42,
        x: 10.5,
        y: 65.0,
        z: -3.25,
        amount: 17,
    }))
    .unwrap();
    assert_eq!(live.entity_positions.get(&42), Some(&[10.5, 65.0, -3.25]));
    assert_eq!(live.experience_orb_value(42), Some(17));
    assert_eq!(
        live.entity_rigs.get(&42).map(|spec| spec.entity_type_id),
        Some(megu_client_mesh::entity_rig::EXPERIENCE_ORB_ENTITY_TYPE_ID)
    );
    live.apply_event(ClientPlayEvent::Play(PlayEvent::RemoveEntities {
        eids: vec![42],
    }))
    .unwrap();
    assert_eq!(live.experience_orb_value(42), None);
    assert!(!live.entity_rigs.contains_key(&42));
}

#[test]
fn merchant_offers_bump_hud_revision_only_for_matching_open_window() {
    let (mut live, _tx) = session();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::OpenScreen {
        window_id: 5,
        menu_type: 19,
        title_nbt: Vec::new(),
    }))
    .unwrap();
    let before = live.hud_revision;
    live.apply_event(ClientPlayEvent::Play(PlayEvent::MerchantOffers {
        window_id: 9,
        offers: Vec::new(),
        villager_level: 1,
        villager_xp: 0,
        show_progress: true,
        can_restock: false,
    }))
    .unwrap();
    assert_eq!(live.hud_revision, before);
    live.apply_event(ClientPlayEvent::Play(PlayEvent::MerchantOffers {
        window_id: 5,
        offers: Vec::new(),
        villager_level: 2,
        villager_xp: 10,
        show_progress: true,
        can_restock: true,
    }))
    .unwrap();
    assert!(live.hud_revision > before);
    assert_eq!(
        live.world.merchant_panels.get(&5).map(|p| p.villager_level),
        Some(2)
    );
}

#[test]
fn set_entity_link_detaches_on_zero_and_prunes_removed_holder() {
    let (mut live, _tx) = session();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetEntityLink {
        source: 10,
        destination: 20,
    }))
    .unwrap();
    assert_eq!(live.world.entity_links.get(&10), Some(&20));
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetEntityLink {
        source: 10,
        destination: 0,
    }))
    .unwrap();
    assert!(!live.world.entity_links.contains_key(&10));
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetEntityLink {
        source: 11,
        destination: 20,
    }))
    .unwrap();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::RemoveEntities {
        eids: vec![20],
    }))
    .unwrap();
    assert!(!live.world.entity_links.contains_key(&11));
}
