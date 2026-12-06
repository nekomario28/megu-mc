// SPDX-License-Identifier: LGPL-3.0-or-later

use megu_client::protocol::{ClientPlayEvent, PlayEvent};
use megu_client_gpu::live_session::LiveSession;

#[test]
fn win_game_is_consumed_once_and_game_mode_updates_hud() {
    let mut session = LiveSession::offline_with_null_audio();
    session
        .apply_event(ClientPlayEvent::Play(PlayEvent::GameEvent {
            event: 3,
            value: 1.0,
        }))
        .unwrap();
    assert_eq!(session.hud.game_mode, 1);

    session
        .apply_event(ClientPlayEvent::Play(PlayEvent::GameEvent {
            event: 4,
            value: 1.0,
        }))
        .unwrap();
    assert!(session.take_pending_end_credits());
    assert!(!session.take_pending_end_credits());
}

#[test]
fn remote_block_break_overlay_tracks_stages_and_clear() {
    let mut session = LiveSession::offline_with_null_audio();
    // `LevelRenderer` iterates `BlockDestructionProgress` by position and draws
    // `SortedSet.last()`; the camera sits inside the 32-block cull radius.
    let camera = [1.5, 64.5, -1.5];
    session
        .apply_event(ClientPlayEvent::Play(PlayEvent::BlockDestruction {
            breaker_eid: 7,
            pos: [1, 64, -2],
            stage: 4,
        }))
        .unwrap();
    assert_eq!(
        session.block_break_stage_targets(camera),
        vec![([1, 64, -2], 4)]
    );

    session
        .apply_event(ClientPlayEvent::Play(PlayEvent::BlockDestruction {
            breaker_eid: 7,
            pos: [1, 64, -2],
            stage: 10,
        }))
        .unwrap();
    assert!(session.block_break_stage_targets(camera).is_empty());
}

#[test]
fn concurrent_breakers_share_one_position_at_the_highest_stage() {
    let mut session = LiveSession::offline_with_null_audio();
    let camera = [0.5, 64.5, 0.5];
    for (breaker_eid, stage) in [(4, 2i8), (9, 7)] {
        session
            .apply_event(ClientPlayEvent::Play(PlayEvent::BlockDestruction {
                breaker_eid,
                pos: [0, 64, 0],
                stage,
            }))
            .unwrap();
    }
    assert_eq!(
        session.block_break_stage_targets(camera),
        vec![([0, 64, 0], 7)],
        "the highest progress wins, not the last packet"
    );

    // A breaker that retargets moves its record instead of leaving a ghost.
    session
        .apply_event(ClientPlayEvent::Play(PlayEvent::BlockDestruction {
            breaker_eid: 9,
            pos: [2, 64, 0],
            stage: 3,
        }))
        .unwrap();
    assert_eq!(
        session.block_break_stage_targets(camera),
        vec![([0, 64, 0], 2), ([2, 64, 0], 3)]
    );
}

#[test]
fn crack_targets_are_culled_beyond_vanilla_thirty_two_blocks() {
    let mut session = LiveSession::offline_with_null_audio();
    session
        .apply_event(ClientPlayEvent::Play(PlayEvent::BlockDestruction {
            breaker_eid: 3,
            pos: [33, 64, 0],
            stage: 6,
        }))
        .unwrap();
    // Vanilla's `if (d² > 1024.0) continue` keeps a target exactly 32 blocks
    // away and drops one 33 blocks away.
    assert_eq!(
        session.block_break_stage_targets([1.0, 64.0, 0.0]),
        vec![([33, 64, 0], 6)]
    );
    assert!(session
        .block_break_stage_targets([0.0, 64.0, 0.0])
        .is_empty());
}

#[test]
fn gameplay_frame_projects_overlay_and_ui_click_is_safe_without_pose() {
    let mut session = LiveSession::offline_with_null_audio();
    session.tick_gameplay_frame(0.05);
    let overlay = session.gameplay_screen_overlay(true, false);
    assert_eq!(overlay.hurt_alpha, 0.0);
    session.play_ui_click();
}
