// SPDX-License-Identifier: LGPL-3.0-or-later
//! `live_session` hud regression tests.

#![allow(unused_imports)]

use super::super::*;
use super::*;

/// Vanilla `OverlayTexture` is generated, not loaded: the sheet's two row
/// bands and the `u` ramp are the whole asset, so they are pinned here
/// against `gqc`'s constructor bytecode.
#[test]
fn overlay_texture_matches_the_generated_sheet() {
    // `NO_OVERLAY = pack(0, 10)`.
    assert_eq!(VANILLA_OVERLAY_NONE, 10 << 16);
    assert_eq!(vanilla_overlay_coords(false, 0.0), VANILLA_OVERLAY_NONE);
    assert_eq!(vanilla_overlay_pack(0, 10), VANILLA_OVERLAY_NONE);
    // A hurt entity reads row 3, everything else row 10.
    assert_eq!(vanilla_overlay_v(true), 3);
    assert_eq!(vanilla_overlay_v(false), 10);
    assert_eq!(vanilla_overlay_coords(true, 0.0), 3 << 16);
    // `u(float)` truncates, so 0.5 * 15 = 7.5 lands on 7.
    assert_eq!(vanilla_overlay_u(0.0), 0);
    assert_eq!(vanilla_overlay_u(0.5), 7);
    assert_eq!(vanilla_overlay_u(1.0), 15);
    assert_eq!(vanilla_overlay_u(f32::NAN), 0);
    assert_eq!(vanilla_overlay_u(3.0), 15, "clamped, not wrapped");
    // Rows 0..8 are 0xB20000FF: red at 178/255.
    let red = vanilla_overlay_texel(0, VANILLA_OVERLAY_RED_V);
    assert_eq!(red, [1.0, 0.0, 0.0, 178.0 / 255.0]);
    assert_eq!(vanilla_overlay_texel(15, 3), red, "constant across u");
    // Rows 8..16 are white ramping 255/255 -> 63/255 across the columns.
    let opaque = vanilla_overlay_texel(0, VANILLA_OVERLAY_WHITE_V);
    assert_eq!(opaque[..3], [1.0, 1.0, 1.0]);
    assert_eq!(opaque[3], 1.0);
    let faded = vanilla_overlay_texel(15, VANILLA_OVERLAY_WHITE_V);
    assert_eq!(faded[3], 63.0 / 255.0, "63 is the creeper flash's floor");
    // Monotone fade: a creeper flash never brightens as it progresses.
    let mut previous = 2.0f32;
    for u in 0..16u8 {
        let alpha = vanilla_overlay_texel(u, VANILLA_OVERLAY_WHITE_V)[3];
        assert!(alpha <= previous, "the flash rose at column {u}");
        previous = alpha;
    }
    // The sheet is 16x16 and the packed word addresses it directly.
    assert_eq!(VANILLA_OVERLAY_TEXTURE_SIZE, 16);
    assert_eq!(VANILLA_OVERLAY_NO_WHITE_U, 0);
    assert_eq!(VANILLA_OVERLAY_WHITE_V, 10);
}

/// A world with no entities resolves no plates, and the collector never
/// emits the local player's own name.
#[test]
fn entity_nameplates_skip_the_local_player() {
    let live = live_flat_session();
    let plates = live.entity_nameplates("Steve", [8.0, 65.0, 24.0]);
    assert!(plates.is_empty(), "{plates:?}");
    assert_eq!(
        crate::renderer::VANILLA_NAME_TAG_DISTANCE_SQR,
        4096.0,
        "vanilla's renderNameTag gate is 64 blocks squared"
    );
}

#[test]
fn basic_and_advanced_compact_debug_hud_receive_frame_and_host_telemetry() {
    let (mut live, _) = session();
    let mut ui = UiState::new();
    ui.settings.qol.compact_debug_hud.enabled = false;
    live.record_frame_and_refresh_compact_debug_hud(0.02, 0.02, &mut ui);
    assert_eq!(live.frame_timings.frame_count(), 1);
    assert_eq!(ui.hud.compact_debug_hud_data.fps, None);

    ui.settings.qol.cycle_compact_debug_hud();
    assert_eq!(
        ui.settings.qol.compact_debug_hud_preset(),
        CompactDebugHudPreset::Basic
    );
    live.record_frame_and_refresh_compact_debug_hud(0.02, 0.02, &mut ui);
    assert!((ui.hud.compact_debug_hud_data.fps.unwrap() - 50.0).abs() < 0.01);
    assert!((ui.hud.compact_debug_hud_data.fps_one_percent_low.unwrap() - 50.0).abs() < 0.01);
    assert_eq!(ui.hud.compact_debug_hud_data.loaded_chunks, Some(0));

    ui.settings.qol.cycle_compact_debug_hud();
    assert_eq!(
        ui.settings.qol.compact_debug_hud_preset(),
        CompactDebugHudPreset::Advanced
    );
    live.record_frame_and_refresh_compact_debug_hud(0.04, 0.04, &mut ui);
    assert_eq!(live.frame_timings.frame_count(), 3);
    assert!((live.frame_timings.frame_ms_avg() - 26.666_666).abs() < 0.001);
    assert!((ui.hud.compact_debug_hud_data.fps.unwrap() - 37.5).abs() < 0.01);
    assert!((ui.hud.compact_debug_hud_data.fps_one_percent_low.unwrap() - 25.0).abs() < 0.01);
}

#[test]
fn worker_messages_and_hud_play_events() {
    let (mut live, tx) = session();
    tx.send(WorkerMessage::Connected).unwrap();
    tx.send(WorkerMessage::Play(ClientPlayEvent::Play(
        PlayEvent::SetHealth {
            health: 14.0,
            food: 12,
            saturation: 2.0,
        },
    )))
    .unwrap();
    tx.send(WorkerMessage::Play(ClientPlayEvent::Play(
        PlayEvent::SystemChat {
            text: "server ready".into(),
            overlay: false,
        },
    )))
    .unwrap();
    live.poll([0.0; 3], &[]);
    assert_eq!(live.status, SessionStatus::Playing);
    assert_eq!(live.hud.health, 14.0);
    assert_eq!(live.hud.hunger, 12);
    assert_eq!(live.hud.chat_lines.last().unwrap(), "server ready");
    tx.send(WorkerMessage::Closed("test disconnect".into()))
        .unwrap();
    live.poll([0.0; 3], &[]);
    assert_eq!(
        live.status,
        SessionStatus::Disconnected("test disconnect".into())
    );
}

#[test]
fn play_events_drive_scoreboard_bossbar_tablist_and_titles() {
    let (mut live, _tx) = session();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetObjective {
        objective: "kills".into(),
        mode: 0,
        display_name_nbt: Some(vec![8, 0, 0, 0]),
        render_type: Some(0),
        number_format_kind: None,
        number_format_nbt: None,
    }))
    .unwrap();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetScore {
        owner: "Steve".into(),
        objective: "kills".into(),
        value: 42,
        display_nbt: None,
        number_format_kind: None,
    }))
    .unwrap();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetDisplayObjective {
        slot: 1,
        objective: "kills".into(),
    }))
    .unwrap();
    assert!(live.scoreboard.objectives.contains_key("kills"));
    assert_eq!(
        live.scoreboard
            .scores
            .get(&("kills".to_string(), "Steve".to_string())),
        Some(&42)
    );
    assert_eq!(
        live.scoreboard.display_slots.get(&1).map(String::as_str),
        Some("kills")
    );

    live.apply_event(ClientPlayEvent::Play(PlayEvent::ResetScore {
        owner: "Steve".into(),
        objective: Some("kills".into()),
    }))
    .unwrap();
    assert!(live.scoreboard.scores.is_empty());
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetObjective {
        objective: "kills".into(),
        mode: 1,
        display_name_nbt: None,
        render_type: None,
        number_format_kind: None,
        number_format_nbt: None,
    }))
    .unwrap();
    assert!(live.scoreboard.objectives.is_empty());
    assert!(live.scoreboard.display_slots.is_empty());

    let uuid = [7u8; 16];
    live.apply_event(ClientPlayEvent::Play(PlayEvent::BossEvent {
        uuid,
        action: 0,
        // Anonymous empty string name, zero progress/style, and no flags.
        raw_payload: vec![8, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    }))
    .unwrap();
    assert_eq!(live.boss_bars[&uuid].action, 0);
    live.apply_event(ClientPlayEvent::Play(PlayEvent::BossEvent {
        uuid,
        action: 1,
        raw_payload: Vec::new(),
    }))
    .unwrap();
    assert!(live.boss_bars.is_empty());

    live.apply_event(ClientPlayEvent::Play(PlayEvent::PlayerInfo {
        actions: 0x19,
        entries: vec![PlayerInfoUpdateEntry {
            uuid,
            name: Some("Alex".into()),
            properties: Vec::new(),
            chat_session: None,
            game_mode: None,
            listed: Some(true),
            latency: Some(17),
            display_name_nbt: None,
        }],
    }))
    .unwrap();
    assert_eq!(live.player_info[&uuid].name.as_deref(), Some("Alex"));
    assert_eq!(live.player_info[&uuid].listed, Some(true));
    assert_eq!(live.player_info[&uuid].latency, Some(17));
    live.apply_event(ClientPlayEvent::Play(PlayEvent::PlayerInfoRemove {
        uuids: vec![uuid],
    }))
    .unwrap();
    assert!(live.player_info.is_empty());

    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetTitle {
        fade_in: 5,
        stay: 30,
        fade_out: 10,
    }))
    .unwrap();
    assert_eq!(live.title_times, Some([5, 30, 10]));
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetActionBarText {
        nbt_bytes: vec![9, 9],
    }))
    .unwrap();
    assert_eq!(live.actionbar_nbt.as_deref(), Some(&[9, 9][..]));
}

/// Chat, roster, boss bars, inventory and held-slot packets must all
/// land in the HUD channels the window copies each frame — the P0
/// "half-wired" gap the vertical audit counts.
#[test]
fn play_events_feed_hud_chat_players_bossbars_and_inventory() {
    let (mut live, _tx) = session();
    let uuid = [9u8; 16];

    // Tab roster -> hud.players.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::PlayerInfo {
        actions: 0x19,
        entries: vec![PlayerInfoUpdateEntry {
            uuid,
            name: Some("Alex".into()),
            properties: Vec::new(),
            chat_session: None,
            game_mode: None,
            listed: Some(true),
            latency: Some(17),
            display_name_nbt: None,
        }],
    }))
    .unwrap();
    assert_eq!(live.hud.players, vec![("Alex".to_string(), 17u16)]);

    // PlayerChat renders `<sender> text`; DisguisedChat verbatim.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::PlayerChat {
        sender: uuid,
        index: 0,
        signature: None,
        text: "hello".into(),
        nbt_bytes: Vec::new(),
    }))
    .unwrap();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::DisguisedChat {
        text: "<Alex> disguised".into(),
        nbt_bytes: Vec::new(),
    }))
    .unwrap();
    assert!(
        live.hud.chat_lines.iter().any(|l| l == "<Alex> hello"),
        "player chat must name the roster sender: {:?}",
        live.hud.chat_lines
    );
    assert!(live.hud.chat_lines.iter().any(|l| l == "<Alex> disguised"));

    // Boss bar add: title NBT + f32 health + color + division + flags.
    let mut boss_payload = death_message_nbt("Boss");
    boss_payload.extend_from_slice(&0.5f32.to_be_bytes());
    boss_payload.extend_from_slice(&[0, 0, 0]);
    live.apply_event(ClientPlayEvent::Play(PlayEvent::BossEvent {
        uuid,
        action: 0,
        raw_payload: boss_payload,
    }))
    .unwrap();
    assert_eq!(
        live.hud.bossbars,
        vec![("Boss".to_string(), 0.5)],
        "boss bar title/health must reach the HUD rows"
    );
    live.apply_event(ClientPlayEvent::Play(PlayEvent::BossEvent {
        uuid,
        action: 2,
        raw_payload: 0.25f32.to_be_bytes().to_vec(),
    }))
    .unwrap();
    assert_eq!(live.hud.bossbars[0].1, 0.25);

    // Window-0 inventory: hotbar slot 36 = torch (291), offhand slot
    // 45 = shield (1162), chest slot 6 = diamond chestplate (869).
    let stack = |count: u8, id: i32| {
        let mut v = vec![count];
        let mut id_bytes = Vec::new();
        write_varint(&mut id_bytes, id);
        v.extend_from_slice(&id_bytes);
        v.extend_from_slice(&[0, 0]);
        v
    };
    let mut slots = Vec::new();
    for index in 0..46 {
        match index {
            6 => slots.extend(stack(1, 869)),
            36 => slots.extend(stack(3, 291)),
            45 => slots.extend(stack(1, 1162)),
            _ => slots.push(0),
        }
    }
    slots.push(0); // carried
    live.apply_event(ClientPlayEvent::Play(PlayEvent::ContainerSetContent {
        window_id: 0,
        state_id: 7,
        slot_count: 46,
        raw_payload: slots,
    }))
    .unwrap();
    assert_eq!(
        live.hud.hotbar[0].as_deref(),
        Some("minecraft:torch"),
        "hotbar slot 36 must feed hud.hotbar[0]: {:?}",
        live.hud.hotbar
    );
    assert_eq!(live.hud.offhand.as_deref(), Some("minecraft:shield"));
    assert_eq!(live.hud.armor, 8, "diamond chestplate = 8 defense");

    // Server-forced held slot -> hud.selected_slot.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetCarriedItem(3)))
        .unwrap();
    assert_eq!(live.hud.selected_slot, 3);

    // The local player's index-1 air + index-14 absorption metadata
    // drive the HUD bubble/heart rows.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::JoinGame {
        entity_id: 11,
        dimension: DimensionMeta::default(),
        hardcore: false,
        game_mode: 0,
    }))
    .unwrap();
    let mut meta = vec![0x00, 0x00, 0x02]; // index 0 byte: sneaking flag
    meta.extend_from_slice(&[0x01, 0x01]); // index 1 varint air
    meta.extend_from_slice(&[0xAC, 0x02]); // varint 300
    meta.push(0x0E); // index 14 float absorption
    meta.push(0x03);
    meta.extend_from_slice(&6.0f32.to_be_bytes());
    meta.push(0xFF);
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetEntityData {
        eid: 11,
        raw_entries: meta,
    }))
    .unwrap();
    assert_eq!(live.hud.air, 300);
    assert_eq!(live.hud.absorption, 6.0);
    let stored = &live.entity_metadata[&11];
    assert_eq!(stored.flags, Some(0x02));
    assert_eq!(stored.air, Some(300));
    assert_eq!(stored.absorption, Some(6.0));

    // Mob-effect add/remove lands in the per-entity effect map.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::UpdateMobEffect {
        eid: 11,
        effect_id: 10,
        amplifier: 1,
        duration: 200,
        flags: 0x02,
    }))
    .unwrap();
    assert_eq!(live.mob_effects[&11][&10].duration, 200);
    live.apply_event(ClientPlayEvent::Play(PlayEvent::RemoveMobEffect {
        eid: 11,
        effect_id: 10,
    }))
    .unwrap();
    assert!(live.mob_effects[&11].is_empty());
}

#[test]
#[cfg(megu_vanilla_data)]
fn play_events_drive_screens_equipment_rigs_and_transfers() {
    let (mut live, _tx) = session();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::OpenScreen {
        window_id: 3,
        menu_type: 0,
        title_nbt: Vec::new(),
    }))
    .unwrap();
    // Two empty slots (`0x00` count) plus the carried slot at the tail.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::ContainerSetContent {
        window_id: 3,
        state_id: 11,
        slot_count: 2,
        raw_payload: vec![0, 0, 0],
    }))
    .unwrap();
    let screen = live.open_screen.as_ref().unwrap();
    assert_eq!(screen.state_id, 11);
    assert_eq!(screen.slots.len(), 2);
    assert!(screen.carried.is_some());

    // Slot 1 gains a real stack (count 1, item id 5, no patches).
    live.apply_event(ClientPlayEvent::Play(PlayEvent::ContainerSetSlot {
        window_id: 3,
        state_id: 12,
        slot: 1,
        raw_item: vec![1, 5, 0, 0],
    }))
    .unwrap();
    assert_eq!(live.open_screen.as_ref().unwrap().slots[&1].item_id, 5);
    live.apply_event(ClientPlayEvent::Play(PlayEvent::ContainerClose {
        window_id: 3,
    }))
    .unwrap();
    assert!(live.open_screen.is_none());

    // Equipment: zombie rig (id 124) + one slot decoded from wire bytes.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::AddEntity {
        eid: 9,
        uuid: [1; 16],
        entity_type: 124,
        x: 1.0,
        y: 64.0,
        z: 2.0,
        pitch: 0.0,
        yaw: 0.0,
        head_yaw: 0.0,
        data: 0,
        vx: 0.0,
        vy: 0.0,
        vz: 0.0,
    }))
    .unwrap();
    assert_eq!(live.entity_rigs[&9].name, "minecraft:zombie");
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetEquipment {
        eid: 9,
        entries: vec![EquipmentEntry {
            slot: 0,
            item_wire: vec![1, 5, 0, 0],
        }],
    }))
    .unwrap();
    assert_eq!(live.entity_equipment[&(9, 0)].item_id, 5);
    live.apply_event(ClientPlayEvent::Play(PlayEvent::RemoveEntities {
        eids: vec![9],
    }))
    .unwrap();
    assert!(live.entity_rigs.is_empty());
    assert!(live.entity_equipment.is_empty());

    live.apply_event(ClientPlayEvent::Play(PlayEvent::Transfer {
        host: "hub.example".into(),
        port: 25565,
    }))
    .unwrap();
    assert_eq!(live.pending_transfer.as_ref().map(|t| t.port), Some(25565));
    live.apply_event(ClientPlayEvent::Play(PlayEvent::Transfer {
        host: String::new(),
        port: 0,
    }))
    .unwrap();
    assert!(matches!(live.status, SessionStatus::Disconnected(_)));
}

#[test]
fn horse_screen_open_drives_mount_inventory() {
    let (mut live, _tx) = session();
    // Track the mount so the screen title resolves its entity name.
    let horse_type = i32::try_from(
        megu_proto::ProtocolTable::v767_builtin()
            .registry_id("minecraft:entity_type", "minecraft:horse")
            .expect("horse entity type"),
    )
    .unwrap();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::AddEntity {
        eid: 9,
        uuid: [7; 16],
        entity_type: horse_type,
        x: 0.0,
        y: 64.0,
        z: 0.0,
        pitch: 0.0,
        yaw: 0.0,
        head_yaw: 0.0,
        data: 0,
        vx: 0.0,
        vy: 0.0,
        vz: 0.0,
    }))
    .unwrap();

    // Plain horse: `slots = 2` → sentinel menu 1000, 38 window slots.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::HorseScreenOpen {
        window_id: 4,
        slots: 2,
        entity_id: 9,
    }))
    .unwrap();
    let screen = live.open_screen.as_ref().unwrap();
    assert_eq!(screen.window_id, 4);
    assert_eq!(screen.menu_type, 1000);
    assert_eq!(screen.title_text.as_deref(), Some("Horse"));
    let schema = megu_ui::container_screen::menu_schema(screen.menu_type as u32)
        .expect("mount schema resolves");
    assert_eq!(schema.slot_count, 38);
    assert_eq!(schema.inventory_start, 2);

    // Saddle (0) + armor (1) populated, the 36 player slots empty,
    // then the carried slot at the tail.
    let mut payload = vec![1, 5, 0, 0, 1, 6, 0, 0];
    payload.extend(std::iter::repeat_n(0u8, 36));
    payload.push(0);
    live.apply_event(ClientPlayEvent::Play(PlayEvent::ContainerSetContent {
        window_id: 4,
        state_id: 9,
        slot_count: 38,
        raw_payload: payload,
    }))
    .unwrap();
    let screen = live.open_screen.as_ref().unwrap();
    assert_eq!(screen.state_id, 9);
    assert_eq!(screen.slots[&0].item_id, 5);
    assert_eq!(screen.slots[&1].item_id, 6);
    assert!(screen.slots[&2].item_id == 0 || !screen.slots.contains_key(&2));

    // A player-inventory slot patch lands on the same window.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::ContainerSetSlot {
        window_id: 4,
        state_id: 10,
        slot: 20,
        raw_item: vec![1, 7, 0, 0],
    }))
    .unwrap();
    assert_eq!(live.open_screen.as_ref().unwrap().slots[&20].item_id, 7);
    live.apply_event(ClientPlayEvent::Play(PlayEvent::ContainerClose {
        window_id: 4,
    }))
    .unwrap();
    assert!(live.open_screen.is_none());

    // Chested donkey/mule: `slots = 17` → sentinel menu 1005, chest
    // slots 2..=16 fill through `container_set_slot`.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::HorseScreenOpen {
        window_id: 5,
        slots: 17,
        entity_id: 9,
    }))
    .unwrap();
    let screen = live.open_screen.as_ref().unwrap();
    assert_eq!(screen.window_id, 5);
    assert_eq!(screen.menu_type, 1005);
    live.apply_event(ClientPlayEvent::Play(PlayEvent::ContainerSetSlot {
        window_id: 5,
        state_id: 1,
        slot: 16,
        raw_item: vec![1, 8, 0, 0],
    }))
    .unwrap();
    assert_eq!(live.open_screen.as_ref().unwrap().slots[&16].item_id, 8);
    live.apply_event(ClientPlayEvent::Play(PlayEvent::ContainerClose {
        window_id: 5,
    }))
    .unwrap();
    assert!(live.open_screen.is_none());
}

#[test]
fn title_packets_decode_text_and_feed_hud_snapshot() {
    let (mut live, _tx) = session();
    // Anonymous NBT compound: {"text": "Hello"} — tag 0x0a root, one
    // string entry named "text", End terminator.
    let nbt: Vec<u8> = vec![
        0x0a, 0x08, 0x00, 0x04, b't', b'e', b'x', b't', 0x00, 0x05, b'H', b'e', b'l', b'l', b'o',
        0x00,
    ];
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetTitle {
        fade_in: 5,
        stay: 40,
        fade_out: 15,
    }))
    .unwrap();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetTitleText {
        nbt_bytes: nbt.clone(),
    }))
    .unwrap();
    assert_eq!(live.title_text.as_deref(), Some("Hello"));
    assert_eq!(live.title_revision, 2);

    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetSubtitleText {
        nbt_bytes: nbt,
    }))
    .unwrap();
    assert_eq!(live.subtitle_text.as_deref(), Some("Hello"));
    assert_eq!(live.title_revision, 3);

    let feed = live.hud_feed();
    assert_eq!(feed.title_revision, 3);
    assert_eq!(feed.title_times, Some([5, 40, 15]));
    assert_eq!(feed.title_text.as_deref(), Some("Hello"));
    assert!(feed.looking_at_block.is_none());
    // Malformed NBT fails closed: text stays None, packet still counted.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetTitleText {
        nbt_bytes: vec![0xff, 0x01],
    }))
    .unwrap();
    assert_eq!(live.title_text, None);
}

/// The session half of the death loop: `set_health(0)` marks dead
/// even with no kill packet (the fallback), the kill packet fills
/// the death screen's cause/score fields, movement+prediction lock
/// while dead, `request_respawn` queues `client_command(0)`, and
/// `respawn`/`set_health(>0)` recovery restores the alive path.
#[test]
fn death_loop_drives_screen_snapshot_and_respawn_command() {
    let (tx, incoming) = mpsc::sync_channel(8);
    let (outgoing, rx) = mpsc::sync_channel(8);
    let _ = tx;
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.status = SessionStatus::Playing;
    live.pose = Some(PlayerPose {
        feet: [1.0, 64.0, 1.0],
        yaw: 0.0,
        pitch: 0.0,
    });
    let move_cmd = |feet| PlayerMovement {
        pose: PlayerPose {
            feet,
            yaw: 0.0,
            pitch: 0.0,
        },
        strafe: 0.0,
        forward: 1.0,
        jump: false,
        sneak: false,
    };

    // Alive: movement reaches the worker queue.
    live.send_movement(move_cmd([1.0, 64.0, 2.0]));
    assert!(matches!(rx.recv().unwrap(), WorkerCommand::Movement { .. }));

    // Zero health without a kill packet: the fallback marks death.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetHealth {
        health: 0.0,
        food: 19,
        saturation: 4.5,
    }))
    .unwrap();
    assert!(live.is_dead());
    assert!(live.death_screen_state().unwrap().cause_message.is_none());

    // Gameplay input is locked while dead: neither movement packets
    // nor physics prediction advance.
    live.send_movement(move_cmd([1.0, 64.0, 3.0]));
    assert!(rx.try_recv().is_err(), "dead player must not move");
    assert!(live
        .predict_movement(0.0, 1.0, false, false, false, 0.0, 0.0)
        .is_none());

    // The kill packet enriches the snapshot with the death message.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::PlayerCombatKill {
        player_id: 11,
        message_nbt: death_message_nbt("Tester was slain by Creeper"),
    }))
    .unwrap();
    let state = live.death_screen_state().unwrap();
    assert_eq!(
        state.cause_message.as_deref(),
        Some("Tester was slain by Creeper")
    );
    assert!(!state.hardcore);

    // Respawn click -> `client_command(0)`; the pending flag blocks a
    // duplicate request until the server acknowledges.
    assert!(live.request_respawn());
    assert!(matches!(
        rx.recv().unwrap(),
        WorkerCommand::ClientCommand { action: 0 }
    ));
    assert!(live.death.respawn_pending());
    assert!(!live.request_respawn(), "pending request must not resend");

    // Server recovery: respawn + positive health clear the loop.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::Respawn {
        dimension: DimensionMeta::default(),
        game_mode: 0,
    }))
    .unwrap();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetHealth {
        health: 20.0,
        food: 20,
        saturation: 5.0,
    }))
    .unwrap();
    assert!(!live.is_dead());
    assert!(live.death_screen_state().is_none());

    // `Respawn` drops the pose like vanilla (position re-arrives via
    // the follow-up teleport), then movement flows again once alive.
    live.pose = Some(PlayerPose {
        feet: [8.0, 70.0, 8.0],
        yaw: 45.0,
        pitch: -10.0,
    });
    live.send_movement(move_cmd([1.0, 64.0, 4.0]));
    assert!(matches!(rx.recv().unwrap(), WorkerCommand::Movement { .. }));
}

/// A `JoinGame` with `hardcore` set makes the death screen
/// spectate-only: `death_screen_state` reports the flag and
/// `request_respawn` is refused outright.
#[test]
fn hardcore_death_refuses_respawn_request() {
    let (tx, incoming) = mpsc::sync_channel(8);
    let (outgoing, rx) = mpsc::sync_channel(8);
    let _ = tx;
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.status = SessionStatus::Playing;

    live.apply_event(ClientPlayEvent::Play(PlayEvent::JoinGame {
        entity_id: 11,
        dimension: DimensionMeta::default(),
        hardcore: true,
        game_mode: 0,
    }))
    .unwrap();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetHealth {
        health: 0.0,
        food: 20,
        saturation: 5.0,
    }))
    .unwrap();
    assert!(live.is_dead());
    assert!(live.death_screen_state().unwrap().hardcore);
    assert!(!live.request_respawn(), "hardcore never requests respawn");
    assert!(rx.try_recv().is_err());
}

/// `clear_titles` hides the live overlay immediately: text and raw
/// NBT drop while the fade/stay timing state stays armed for the
/// next `set_title_text`.
#[test]
fn clear_titles_clears_overlay_fields_and_bumps_revisions() {
    let (mut live, _tx) = session();
    let nbt: Vec<u8> = vec![
        0x0a, 0x08, 0x00, 0x04, b't', b'e', b'x', b't', 0x00, 0x05, b'H', b'e', b'l', b'l', b'o',
        0x00,
    ];
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetTitleText {
        nbt_bytes: nbt.clone(),
    }))
    .unwrap();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetSubtitleText {
        nbt_bytes: nbt,
    }))
    .unwrap();
    assert_eq!(live.title_text.as_deref(), Some("Hello"));
    assert_eq!(live.subtitle_text.as_deref(), Some("Hello"));
    let title_rev = live.title_revision;
    let hud_rev = live.hud_revision;

    live.apply_event(ClientPlayEvent::Play(PlayEvent::ClearTitles))
        .unwrap();
    assert_eq!(live.title_text, None);
    assert_eq!(live.subtitle_text, None);
    assert_eq!(live.title_text_nbt, None);
    assert_eq!(live.subtitle_text_nbt, None);
    assert!(live.title_revision > title_rev);
    assert!(live.hud_revision > hud_rev);
}

/// `enable_respawn_screen(0)` is vanilla's immediate respawn: the
/// moment death lands the client queues `client_command(0)` itself —
/// no death screen, no click.
#[test]
fn respawn_screen_disabled_auto_requests_on_death() {
    let (mut live, _tx, rx) = session_with_commands();
    live.status = SessionStatus::Playing;
    live.apply_event(ClientPlayEvent::Play(PlayEvent::GameEvent {
        event: 11,
        value: 0.0,
    }))
    .unwrap();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetHealth {
        health: 0.0,
        food: 20,
        saturation: 5.0,
    }))
    .unwrap();
    assert!(live.is_dead());
    assert!(matches!(
        rx.recv().unwrap(),
        WorkerCommand::ClientCommand { action: 0 }
    ));
}
