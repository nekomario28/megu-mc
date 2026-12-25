// SPDX-License-Identifier: LGPL-3.0-or-later
//! `live_session::survival_wiring_tests` regression suite.

#![allow(unused_imports)]

use super::super::*;
use super::*;

use super::*;

use megu_client::world::BlockBreakProgress;

fn ticks_frozen_entries(ticks: i32) -> Vec<u8> {
    let mut bytes = vec![
        meta_index::entity::TICKS_FROZEN,
        megu_proto::entity_metadata::MetaSerializer::Int as u8,
    ];
    let mut value = ticks as u32;
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            bytes.push(byte);
            break;
        }
        bytes.push(byte | 0x80);
    }
    bytes.push(0xff);
    bytes
}

#[test]
fn powder_snow_ticks_drive_the_frost_overlay_and_frozen_hearts() {
    let mut live = LiveSession::offline_with_null_audio();
    let player = 7;
    live.player_entity_id = Some(player);

    // No exposure yet: vanilla draws neither the frost outline nor the
    // frozen hearts, so the vanilla default is exactly zero.
    live.tick_gameplay_frame(0.05);
    assert_eq!(live.hud.screen_overlay.freezing_alpha, 0.0);
    assert!(!live.hud.fully_frozen);

    // `getPercentFrozen()` = `clamp(ticksFrozen, 0, 140) / 140`; the heart
    // family flips at `isFullyFrozen()` (`>= 140`), not at 50%.
    for (ticks, alpha, fully_frozen) in [(70, 0.5, false), (139, 139.0 / 140.0, false)] {
        live.apply_event(ClientPlayEvent::Play(PlayEvent::SetEntityData {
            eid: player,
            raw_entries: ticks_frozen_entries(ticks),
        }))
        .expect("entity data applies");
        live.tick_gameplay_frame(0.05);
        assert!(
            (live.hud.screen_overlay.freezing_alpha - alpha).abs() < 1e-6,
            "ticksFrozen {ticks} produced freezing_alpha {}",
            live.hud.screen_overlay.freezing_alpha
        );
        assert_eq!(live.hud.fully_frozen, fully_frozen, "ticksFrozen {ticks}");
    }

    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetEntityData {
        eid: player,
        raw_entries: ticks_frozen_entries(140),
    }))
    .expect("entity data applies");
    live.tick_gameplay_frame(0.05);
    assert_eq!(live.hud.screen_overlay.freezing_alpha, 1.0);
    assert!(live.hud.fully_frozen);
    // The camera overlay the renderer consumes is the same value.
    assert_eq!(
        live.gameplay_screen_overlay(true, false).freezing_alpha,
        1.0
    );

    // A respawn builds a fresh player entity, so the frost clears.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::Respawn {
        dimension: live.world.dimension.clone(),
        game_mode: 0,
    }))
    .expect("respawn applies");
    live.tick_gameplay_frame(0.05);
    assert_eq!(live.hud.screen_overlay.freezing_alpha, 0.0);
    assert!(!live.hud.fully_frozen);
}

#[test]
fn player_look_at_turns_camera_toward_world_target_smoothly() {
    let mut live = LiveSession::offline_with_null_audio();
    live.pose = Some(PlayerPose {
        feet: [0.0, 64.0, 0.0],
        yaw: 90.0,
        pitch: 0.0,
    });
    live.eye_height = 1.62;
    live.apply_play(
        PlayEvent::PlayerLookAt {
            anchor: 1,
            target: [0.0, 65.62, 10.0],
            entity: None,
        },
        None,
    )
    .unwrap();
    let (yaw, pitch) = live
        .poll_player_look_at(90.0, 0.0, 0.05)
        .expect("look-at target armed");
    assert!(yaw < 90.0 && yaw > 0.0, "unexpected eased yaw {yaw}");
    assert!(pitch.abs() < 0.001);
}

#[test]
fn survival_state_reaches_hud_and_statistics_summary() {
    let mut live = LiveSession::offline_with_null_audio();
    live.pose = Some(PlayerPose {
        feet: [0.0, 64.0, 0.0],
        yaw: 0.0,
        pitch: 0.0,
    });
    live.world.difficulty = Some((2, true));
    live.world.server_tick_rate = 15.0;
    live.world.server_ticks_frozen = true;
    live.world.server_tick_steps = 3;
    live.world.default_spawn_position = Some(([0, 64, 10], 0.0));
    live.world.statistics.insert((8, 25), 123);
    live.world.statistics.insert((0, 7), 9);
    live.magic.mana = 9.0;
    live.magic.max_mana = 20.0;
    live.tick_gameplay_frame(0.05);
    assert_eq!(live.hud.server_difficulty, Some((2, true)));
    assert_eq!(live.hud.server_tick_rate, 15.0);
    assert!(live.hud.server_ticks_frozen);
    assert_eq!(live.hud.server_tick_steps, 3);
    let bearing = live.hud.spawn_compass_bearing_deg.unwrap();
    assert!(bearing < 3.0 || bearing > 357.0, "bearing {bearing}");
    assert_eq!(live.hud.magic.mana, 9.0);
    let summary = live.statistics_summary();
    assert!(summary.contains("2 entries"));
    assert!(summary.contains("custom 1"));
    assert!(summary.contains("largest 8#25=123"));
}

#[test]
fn matching_pong_response_records_real_rtt() {
    let mut live = LiveSession::offline_with_null_audio();
    live.pending_ping_probe = Some((7, Instant::now()));
    live.apply_play(PlayEvent::PongResponse { id: 7 }, None)
        .unwrap();
    assert!(live.pong_rtt_ms.is_some_and(|rtt| rtt <= 5));
    assert!(live.pending_ping_probe.is_none());
}

pub(super) fn flat_dimension() -> DimensionMeta {
    DimensionMeta {
        name: "megu:test_flat".to_string(),
        min_y: 0,
        height: 16,
        has_skylight: false,
    }
}

pub(super) fn flat_chunk(cx: i32, cz: i32) -> megu_client::protocol::DecodedChunk {
    use megu_client::protocol::{DecodedChunk, DecodedLightData, DecodedSection};
    DecodedChunk {
        cx,
        cz,
        sections: vec![DecodedSection {
            non_air: SECTION_CELLS as i16,
            states: Box::new([1; SECTION_CELLS]),
            biomes: [0; 64],
        }],
        block_entities: Vec::new(),
        light: DecodedLightData {
            sky_mask: Vec::new(),
            block_mask: Vec::new(),
            empty_sky_mask: Vec::new(),
            empty_block_mask: Vec::new(),
            sky_arrays: Vec::new(),
            block_arrays: Vec::new(),
        },
    }
}

fn open_chest_screen(live: &mut LiveSession, window_id: i32) {
    live.apply_play(
        PlayEvent::OpenScreen {
            window_id,
            menu_type: 0,
            title_nbt: vec![8, 0, 5, b'C', b'h', b'e', b's', b't'],
        },
        None,
    )
    .unwrap();
    assert_eq!(
        live.open_screen.as_ref().map(|s| s.window_id),
        Some(window_id)
    );
}

#[test]
fn same_dimension_respawn_keeps_terrain_and_resets_the_local_player() {
    let mut live = live_flat_session();
    open_chest_screen(&mut live, 3);
    live.riding_vehicle = Some(21);
    live.item_cooldowns.insert(
        5,
        ItemCooldown {
            remaining_ticks: 40,
            total_ticks: 40,
        },
    );
    live.apply_event(ClientPlayEvent::Play(PlayEvent::Respawn {
        dimension: flat_dimension(),
        game_mode: 0,
    }))
    .unwrap();

    assert!(
        live.world.columns.contains_key(&(0, 0)),
        "a same-dimension respawn keeps the loaded level"
    );
    assert!(
        live.open_screen.is_none(),
        "`handleRespawn` sets `minecraft.screen = null` on every respawn"
    );
    assert!(
        live.riding_vehicle.is_none(),
        "the fresh player has no vehicle"
    );
    assert!(live.item_cooldowns.is_empty(), "cooldowns are player state");
}

#[test]
fn respawn_data_kept_gates_tracked_data_and_clears_pending_acks() {
    let mut live = live_flat_session();
    live.sneaking = true;
    live.entity_metadata.insert(
        11,
        LiveEntityMeta {
            flags: Some(0x02),
            ..LiveEntityMeta::default()
        },
    );
    live.pending_interaction_seqs.insert(1, vec![[0, 64, 0]]);

    live.apply_event_with_respawn_data(
        ClientPlayEvent::Play(PlayEvent::Respawn {
            dimension: flat_dimension(),
            game_mode: 0,
        }),
        Some(RESPAWN_KEEP_ATTRIBUTES),
    )
    .unwrap();

    assert!(
        live.world.columns.contains_key(&(0, 0)),
        "a same-dimension respawn keeps the loaded level"
    );
    assert!(
        !live.sneaking && !live.entity_metadata.contains_key(&11),
        "without KEEP_TRACKED_DATA the fresh player drops sneak/metadata"
    );
    assert!(
        live.pending_interaction_seqs.is_empty(),
        "respawn retires every in-flight prediction sequence"
    );

    live.sneaking = true;
    live.entity_metadata.insert(
        11,
        LiveEntityMeta {
            flags: Some(0x02),
            ..LiveEntityMeta::default()
        },
    );
    live.apply_event_with_respawn_data(
        ClientPlayEvent::Play(PlayEvent::Respawn {
            dimension: flat_dimension(),
            game_mode: 0,
        }),
        Some(RESPAWN_KEEP_ALL),
    )
    .unwrap();
    assert!(live.sneaking, "KEEP_TRACKED_DATA keeps the sneak flag");
    assert!(
        live.entity_metadata.contains_key(&11),
        "KEEP_TRACKED_DATA keeps local entity metadata"
    );
}

#[test]
fn no_respawn_block_game_event_posts_localized_chat_line() {
    let mut live = live_flat_session();
    live.set_ui_locale("en_us");
    live.apply_event(ClientPlayEvent::Play(PlayEvent::GameEvent {
        event: 0,
        value: 0.0,
    }))
    .unwrap();
    assert_eq!(
        live.hud.chat_lines.last().map(String::as_str),
        Some("You have no home bed or charged respawn anchor, or it was obstructed")
    );

    live.set_ui_locale("ja_jp");
    live.apply_event(ClientPlayEvent::Play(PlayEvent::GameEvent {
        event: 0,
        value: 0.0,
    }))
    .unwrap();
    assert_eq!(
            live.hud.chat_lines.last().map(String::as_str),
            Some("ベッドもしくはチャージされたリスポーンアンカーが存在しないか、あるいは塞がれています。")
        );
}

#[test]
fn cross_dimension_respawn_drops_terrain_and_visual_residuals() {
    let mut live = live_flat_session();
    live.entity_equipment.insert(
        (21, 0),
        ItemStackComponents {
            count: 1,
            item_id: 5,
            added: Vec::new(),
            removed: Vec::new(),
        },
    );
    live.riding_vehicle = Some(21);
    live.world.block_destructions.insert(
        21,
        BlockBreakProgress {
            pos: [4, 5, 6],
            stage: 3,
        },
    );
    live.item_cooldowns.insert(
        5,
        ItemCooldown {
            remaining_ticks: 40,
            total_ticks: 40,
        },
    );
    let nether = DimensionMeta {
        name: "minecraft:the_nether".to_string(),
        min_y: 0,
        height: 256,
        has_skylight: false,
    };
    live.apply_event(ClientPlayEvent::Play(PlayEvent::Respawn {
        dimension: nether,
        game_mode: 0,
    }))
    .unwrap();

    assert!(
        live.world.columns.is_empty(),
        "a dimension change swaps the level"
    );
    assert!(
        live.entity_equipment.is_empty(),
        "old models' gear must not leak"
    );
    assert!(live.riding_vehicle.is_none(), "no dead vehicle anchor");
    assert!(
        live.world.block_destructions.is_empty(),
        "crack overlays are dimension-scoped"
    );
    assert!(
        live.item_cooldowns.is_empty(),
        "cooldowns do not cross worlds"
    );
}

#[test]
fn container_close_closes_the_open_screen_whatever_the_packet_id() {
    let mut live = live_flat_session();
    open_chest_screen(&mut live, 3);
    live.apply_event(ClientPlayEvent::Play(PlayEvent::ContainerClose {
        window_id: 9,
    }))
    .unwrap();
    assert!(
        live.open_screen.is_none(),
        "a mismatched window id still closes the open container"
    );
}

#[test]
fn refused_container_click_is_counted_for_the_window_to_resync() {
    // A two-slot worker queue: the overflow clicks are refused, exactly
    // the `Err(TrySendError::Full)` the ghost-item guard keys off.
    let (_incoming_tx, incoming) = mpsc::sync_channel(2);
    let (outgoing, _outgoing_rx) = mpsc::sync_channel(2);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    open_chest_screen(&mut live, 3);
    let attempts = 8u64;
    let mut queued = 0;
    for _ in 0..attempts {
        if live.container_click(3, 0, 5, 0, 0, vec![(5, vec![1, 0, 1])], vec![1, 0, 0]) {
            queued += 1;
        }
    }
    assert!(queued >= 1, "at least one click fits the bounded queue");
    assert!(
        live.dropped_container_clicks >= 1,
        "overflowing clicks are counted for the resync"
    );
    assert_eq!(
        queued + live.dropped_container_clicks,
        attempts,
        "every attempt is either queued or counted as dropped"
    );
}
