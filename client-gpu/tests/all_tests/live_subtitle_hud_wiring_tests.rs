// SPDX-License-Identifier: LGPL-3.0-or-later
//! Live subtitle wiring: drained spatial audio cues reach
//! `SubtitleHudState` and the in-game HUD draw list through
//! `record_frame_and_refresh_compact_debug_hud` + `UiState::render`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use megu_client::protocol::{ClientPlayEvent, PlayEvent, TeleportSync, WireSoundEvent};
use megu_client::spatial_audio::SpatialAudioPreset;
use megu_client_gpu::live_session::LiveSession;
use megu_ui::draw::UiCommand;
use megu_ui::state::{Screen, UiState};
use megu_ui::subtitle_hud::SubtitleArrow;

fn install_subtitle_fixture(session: &mut LiveSession, tag: &str) {
    const HASH: &str = "0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b";
    let root: PathBuf = std::env::temp_dir().join(format!(
        "megu-sub-wiring-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("indexes")).expect("create indexes");
    std::fs::create_dir_all(root.join("objects").join(&HASH[..2])).expect("create objects");
    std::fs::write(
        root.join("indexes/17.json"),
        format!(r#"{{"objects":{{"minecraft/sounds.json":{{"hash":"{HASH}"}}}}}}"#),
    )
    .expect("write index");
    std::fs::write(
        root.join("objects").join(&HASH[..2]).join(HASH),
        r#"{
            "block.stone.break": {
                "subtitle": "subtitles.block.generic.break",
                "sounds": [{"name": "dig/stone1"}]
            },
            "ui.button.click": {
                "sounds": [{"name": "ui/button/click"}]
            }
        }"#,
    )
    .expect("write sounds.json");
    session.session_paths.assets_dir = Some(root);
    session.session_paths.asset_index = Some("17".to_owned());
    session.refresh_asset_layers();
    session.set_subtitle_translations(Arc::new(HashMap::from([(
        "subtitles.block.generic.break".to_owned(),
        "Block broken".to_owned(),
    )])));
}

fn pump_until_subtitle_count(session: &mut LiveSession, expected: u64) {
    for _ in 0..200 {
        session.pump_audio_frames(480);
        if session.audio_stats().subtitle_cues >= expected {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn teleport_session(tag: &str) -> LiveSession {
    let mut session = LiveSession::offline_with_null_audio();
    install_subtitle_fixture(&mut session, tag);
    session.set_spatial_audio_preset(SpatialAudioPreset::Off);
    session
        .apply_event(ClientPlayEvent::Play(PlayEvent::Teleport(TeleportSync {
            x: -2.0,
            y: 2.0,
            z: 8.0,
            yaw: 0.0,
            pitch: 0.0,
            flags: 0,
            teleport_id: 1,
        })))
        .unwrap();
    session
}

fn sound_event() -> WireSoundEvent {
    WireSoundEvent {
        name: Some("minecraft:block.stone.break".to_string()),
        registry_id: None,
        category: 4,
        position: Some([18.0, 3.62, 8.0]),
        entity_id: None,
        volume: 1.0,
        pitch: 1.0,
        seed: 0,
        fixed_range: None,
    }
}

fn playing_ui() -> UiState {
    let mut ui = UiState::new();
    ui.navigate(Screen::InGameHud);
    ui.settings.qol.show_subtitles = true;
    ui
}

#[test]
fn drained_spatial_cues_reach_subtitle_hud_state() {
    let mut session = teleport_session("reach");
    session.ingest_sound_event(sound_event());
    pump_until_subtitle_count(&mut session, 1);

    let mut ui = playing_ui();
    // Mirror the window loop: clone the live HUD snapshot, then refresh.
    ui.hud = session.hud.clone();
    session.record_frame_and_refresh_compact_debug_hud(1.0 / 60.0, 1.0 / 60.0, &mut ui);

    assert_eq!(ui.hud.subtitle_hud.len(), 1, "spatial cue feeds the HUD");
    let entry = &ui.hud.subtitle_hud.entries()[0];
    assert_eq!(entry.id, "subtitles.block.generic.break");
    assert_eq!(entry.label, "Block broken");
    // Source sits to the listener's left at yaw 0 — directional even under Vanilla Off preset.
    assert_eq!(entry.arrow, SubtitleArrow::Left);
    assert_eq!(entry.ttl_secs, entry.max_ttl_secs);
    assert_eq!(entry.count, 1);
}

#[test]
fn repeat_sound_dedups_onto_one_row_and_ttl_ticks_down() {
    let mut session = teleport_session("dedup");
    session.ingest_sound_event(sound_event());
    session.ingest_sound_event(sound_event());
    pump_until_subtitle_count(&mut session, 2);

    let mut ui = playing_ui();
    ui.hud = session.hud.clone();
    session.record_frame_and_refresh_compact_debug_hud(0.5, 0.5, &mut ui);
    assert_eq!(ui.hud.subtitle_hud.len(), 1);
    assert_eq!(ui.hud.subtitle_hud.entries()[0].count, 2);
    let first_ttl = ui.hud.subtitle_hud.entries()[0].ttl_secs;

    session.record_frame_and_refresh_compact_debug_hud(1.0, 1.0, &mut ui);
    let entry = &ui.hud.subtitle_hud.entries()[0];
    assert!(entry.ttl_secs < first_ttl, "frame clock drains the row");
    assert!((entry.ttl_secs - (first_ttl - 1.0)).abs() < 1e-4);
}

#[test]
fn subtitle_rows_appear_in_live_hud_draw_list() {
    let mut session = teleport_session("draw");
    let mut ui = playing_ui();
    ui.hud = session.hud.clone();
    session.record_frame_and_refresh_compact_debug_hud(1.0 / 60.0, 1.0 / 60.0, &mut ui);
    let baseline = ui.render(1280, 720);

    session.ingest_sound_event(sound_event());
    pump_until_subtitle_count(&mut session, 1);
    session.record_frame_and_refresh_compact_debug_hud(1.0 / 60.0, 1.0 / 60.0, &mut ui);
    let with_cue = ui.render(1280, 720);

    assert!(with_cue.commands.len() > baseline.commands.len());
    let has_subtitle_text = with_cue.commands.iter().any(|cmd| match cmd {
        UiCommand::Text { text, .. } => text.contains("Block broken"),
        _ => false,
    });
    assert!(
        has_subtitle_text,
        "subtitle row text lands in the draw list"
    );
}

#[test]
fn subtitles_stay_hidden_when_opt_in_is_off() {
    let mut session = teleport_session("hidden");
    session.ingest_sound_event(sound_event());
    pump_until_subtitle_count(&mut session, 1);

    let mut ui = UiState::new();
    ui.navigate(Screen::InGameHud);
    ui.hud = session.hud.clone();
    session.record_frame_and_refresh_compact_debug_hud(1.0 / 60.0, 1.0 / 60.0, &mut ui);
    assert_eq!(ui.hud.subtitle_hud.len(), 1, "state still tracks cues");

    let list = ui.render(1280, 720);
    let has_subtitle_text = list.commands.iter().any(|cmd| match cmd {
        UiCommand::Text { text, .. } => text.contains("Block broken"),
        _ => false,
    });
    assert!(!has_subtitle_text, "opt-in gate keeps rows undrawn");
}
