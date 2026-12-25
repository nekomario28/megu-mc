// SPDX-License-Identifier: LGPL-3.0-or-later
//! Chat bar, IME, clipboard and sign-editor tests.

use super::*;

/// `key.chat` is the player's slot, not a hard-coded `T`.
#[test]
pub(in crate::window) fn rebinding_chat_moves_the_chat_bar_off_its_default_key() {
    let mut settings = ClientSettings::default();
    settings.set_action_binding(VanillaAction::Chat, "KeyG");
    // Keep `T` alive on another action so the old default is genuinely
    // resolved and only the *surface* decision can keep chat closed.
    settings.set_action_binding(VanillaAction::Zoom, "KeyT");

    let mut app = surface_app(settings);
    press_surface(&mut app, "KeyG");
    assert_eq!(
        app.chat_bar.as_ref().map(|bar| bar.text()),
        Some(""),
        "the rebound `key.chat` opens the chat bar with no prefill"
    );

    app.chat_bar = None;
    press_surface(&mut app, "KeyT");
    assert!(app.chat_bar.is_none(), "`T` is no longer `key.chat`");
}

/// A failed bootstrap is named in the launch error instead of being dropped
/// with `.ok()`, which used to leave only "no runtime root" behind.
#[test]
pub(in crate::window) fn a_launch_failure_names_the_missing_runtime_input() {
    assert_eq!(
        singleplayer_launch_error_message(false, None, "no runtime root"),
        "no runtime root"
    );
    let missing_jar =
        singleplayer_launch_error_message(true, Some("offline"), "no runtime root");
    assert!(missing_jar.contains("Minecraft 1.21.1 client JAR"), "{missing_jar}");
    assert!(missing_jar.contains("no runtime root"), "{missing_jar}");
    let missing_blocks = singleplayer_launch_error_message(
        false,
        Some("blocks_1211.json SHA-256 mismatch"),
        "no runtime root",
    );
    assert!(
        missing_blocks.contains("blocks_1211.json could not be downloaded"),
        "{missing_blocks}"
    );
    assert!(missing_blocks.contains("SHA-256 mismatch"), "{missing_blocks}");
}

/// Opt-in chat scroll lock: a reader scrolled up keeps their place while
/// live messages land, and vanilla (lock off) stays pinned to the newest
/// line.
#[test]
pub(in crate::window) fn live_chat_arrivals_keep_a_scroll_locked_reader_in_place() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    let mut live = LiveSession::offline_with_null_audio();
    live.push_chat_line("<Steve> one".to_string());
    app.attach_live(live);
    app.sync_live_hud(0.05, 0.05);
    app.ui.chat_scroll.scroll_by(2);

    // Vanilla: the newest line wins, so the offset never moves.
    app.live
        .as_mut()
        .expect("live session")
        .push_chat_line("<Alex> two".to_string());
    app.sync_live_hud(0.05, 0.05);
    assert_eq!(app.ui.chat_scroll.scroll_offset, 2);
    assert_eq!(app.ui.chat_scroll.unread_while_scrolled, 0);

    // Opted in: the reader keeps their place and the badge counts up.
    app.ui.settings.qol.chat_scroll_lock = true;
    app.live
        .as_mut()
        .expect("live session")
        .push_chat_line("<Steve> three".to_string());
    app.sync_live_hud(0.05, 0.05);
    assert!(app.ui.chat_scroll.unread_while_scrolled >= 1);
    assert!(app.ui.chat_scroll.scroll_offset > 2);
}

#[test]
pub(in crate::window) fn fullscreen_and_invert_y_helpers_change_runtime_input_state() {
    let mut settings = UiSettings::default();
    toggle_fullscreen_setting(&mut settings);
    assert!(settings.fullscreen);
    toggle_fullscreen_setting(&mut settings);
    assert!(!settings.fullscreen);
    assert_eq!(mouse_pitch_delta(3.5, false), 3.5);
    assert_eq!(mouse_pitch_delta(3.5, true), -3.5);
    assert_eq!(effective_camera_far(8, LodMode::Off), 128.0);
    assert_eq!(effective_camera_far(8, LodMode::Medium), 1024.0);
    assert_eq!(effective_camera_far(8, LodMode::Far), 2048.0);
    assert_eq!(resolve_lod_config(8, LodMode::Off), None);
    let med = resolve_lod_config(8, LodMode::Medium).expect("Medium LOD config");
    assert_eq!(med.full_detail_radius, 8);
    assert_eq!(med.fine_lod_radius, 36);
    assert_eq!(med.coarse_lod_radius, 64);
    assert_eq!(med.max_memory_bytes, LOD_MEDIUM_BUDGET_BYTES);
    assert!(
        med.full_detail_radius <= med.fine_lod_radius
            && med.fine_lod_radius <= med.coarse_lod_radius
    );
    let far = resolve_lod_config(8, LodMode::Far).expect("Far LOD config");
    assert_eq!(far.full_detail_radius, 8);
    assert_eq!(far.fine_lod_radius, 68);
    assert_eq!(far.coarse_lod_radius, 128);
    assert_eq!(far.max_memory_bytes, LOD_FAR_BUDGET_BYTES);
    let wide_med = resolve_lod_config(32, LodMode::Medium).expect("Wide Medium LOD");
    assert!(
        wide_med.full_detail_radius <= wide_med.fine_lod_radius
            && wide_med.fine_lod_radius <= wide_med.coarse_lod_radius
    );
    let chat = vec!["old line".to_owned()];
    assert_eq!(retained_chat_on_reconnect(true, &chat), chat);
    assert!(retained_chat_on_reconnect(false, &chat).is_empty());
}

/// C3 regression: debug-chord chat lands in `live.hud` once, the
/// per-frame HUD sync mirrors it wholesale, and repeated "frames"
/// never duplicate or grow the line list past the 100-line cap.
#[test]
pub(in crate::window) fn chat_lines_bounded_and_never_duplicated_across_frames() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.attach_live(LiveSession::offline_with_null_audio());
    app.ui.settings.qol.chat_history_lines = 100;
    let settings = app.ui.settings.clone();
    app.apply_settings(&settings);
    for i in 0..140 {
        app.dispatch_input(WindowInputEvent::DebugChord(
            DebugChordAction::ChatFeedback(format!("line {i}")),
        ));
    }
    // Simulate 300 rendered frames worth of HUD syncs.
    for _ in 0..300 {
        app.live.as_mut().unwrap().sync_hud_to(&mut app.ui.hud);
    }
    assert!(
        app.ui.hud.chat_lines.len() <= 100,
        "chat_lines must stay bounded, got {}",
        app.ui.hud.chat_lines.len()
    );
    assert_eq!(
        app.ui
            .hud
            .chat_lines
            .iter()
            .filter(|l| l.as_str() == "line 139")
            .count(),
        1,
        "each chat line must appear exactly once no matter how many frames render"
    );
    assert!(
        app.ui.hud.chat_lines.iter().all(|l| l.starts_with("line ")),
        "no stale/duplicated lines may ride along: {:?}",
        app.ui.hud.chat_lines
    );
}

/// C3: the offline (no live session) path keeps the same bound.
#[test]
pub(in crate::window) fn offline_chat_lines_stay_bounded() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.ui.settings.qol.chat_history_lines = 100;
    let settings = app.ui.settings.clone();
    app.apply_settings(&settings);
    for i in 0..140 {
        app.dispatch_input(WindowInputEvent::DebugChord(
            DebugChordAction::ChatFeedback(format!("line {i}")),
        ));
    }
    assert!(app.ui.hud.chat_lines.len() <= 100);
    assert_eq!(app.debug_messages.len(), 100);
    assert_eq!(
        app.ui.hud.chat_lines.first().map(String::as_str),
        Some("line 40")
    );
}

#[test]
pub(in crate::window) fn f3_copy_and_gamemode_actions_reach_clipboard_and_network() {
    use crate::live_session::WorkerCommand;
    let (_tx, incoming) = std::sync::mpsc::sync_channel(1);
    let (outgoing, rx) = std::sync::mpsc::sync_channel(4);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.status = SessionStatus::Playing;
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.clipboard = SystemClipboard::in_memory();
    app.attach_live(live);
    // Attaching seeds the changed `client_information` tuple, which
    // flushes one legitimate announce command — drain it so the
    // assertions below observe only the action under test.
    while rx.try_recv().is_ok() {}
    app.dispatch_input(WindowInputEvent::DebugChord(
        DebugChordAction::ClipboardCommand("/tp @s 1 2 3".to_owned()),
    ));
    assert_eq!(app.clipboard.get_text().as_deref(), Some("/tp @s 1 2 3"));
    app.dispatch_input(WindowInputEvent::DebugChord(
        DebugChordAction::SendGameModeCommand(DebugGameMode::Spectator),
    ));
    assert!(
        matches!(rx.try_recv(), Ok(WorkerCommand::Chat(text)) if text == "/gamemode spectator")
    );
}

#[test]
pub(in crate::window) fn status_messages_do_not_enter_chat_before_or_after_attach() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.status_line("asset loading");
    app.attach_live(LiveSession::offline_with_null_audio());
    app.status_line("settings saved");
    assert!(app.ui.hud.chat_lines.is_empty());
    assert!(app.live.as_ref().unwrap().hud.chat_lines.is_empty());
    assert!(app
        .debug_messages
        .iter()
        .any(|line| line == "asset loading"));
}

/// The `megu:mod_menu_open_v1` (`DMO1`) seam, end to end: a mod's own
/// descriptor opens a runtime container screen with that menu's slots and
/// bars, its `DataSlot`s fill the bars through the shared
/// `apply_dynamic_data_slot` mapping, and a declared panel texture the
/// sprite atlas lacks is reported. No mod menu name is spelled anywhere in
/// the production path, so the frame below invents one.
#[test]
pub(in crate::window) fn mod_menu_open_frame_opens_the_runtime_container_screen() {
    use megu_client::protocol::{ClientPlayEvent, PlayEvent};
    use megu_ui::container_screen::{PropertyBarKind, SlotKind};
    use megu_ui::gui_bridge::{
        encode_dynamic_menu_open, DynamicMenuBar, DynamicMenuOpen, DynamicMenuSlot,
        DYNAMIC_MENU_OPEN_CHANNEL,
    };

    let mut app = GpuApp::new(GpuCliConfig::default());
    let (_tx, incoming) = std::sync::mpsc::sync_channel(8);
    let (outgoing, _rx) = std::sync::mpsc::sync_channel(8);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.status = SessionStatus::Playing;
    app.attach_live(live);
    app.ui.screen = Screen::InGameHud;

    let open = DynamicMenuOpen {
        menu_id: "zzzmod:rotary_kiln".to_owned(),
        window_id: 7,
        title: "Rotary Kiln".to_owned(),
        panel_w: 176,
        panel_h: 166,
        texture: Some("zzzmod/gui/rotary_kiln".to_owned()),
        slots: vec![
            DynamicMenuSlot {
                index: 0,
                x: 44,
                y: 17,
                kind: SlotKind::Input,
            },
            DynamicMenuSlot {
                index: 1,
                x: 116,
                y: 35,
                kind: SlotKind::Output,
            },
        ],
        bars: vec![
            DynamicMenuBar {
                property: 0,
                max_property: 1,
                kind: PropertyBarKind::Arrow,
                x: 76,
                y: 35,
                w: 24,
                h: 17,
            },
            DynamicMenuBar {
                property: 2,
                max_property: 3,
                kind: PropertyBarKind::Energy,
                x: 8,
                y: 60,
                w: 24,
                h: 12,
            },
        ],
    };
    let wire = encode_dynamic_menu_open(&open).expect("encodable");
    app.live
        .as_mut()
        .expect("live session")
        .ingest_custom_channel_payload_for_test(DYNAMIC_MENU_OPEN_CHANNEL, &wire);
    app.sync_container_screen();

    let screen = app.container_screen.as_ref().expect("runtime menu open");
    assert_eq!(screen.menu_resource_id(), Some("zzzmod:rotary_kiln"));
    assert_eq!(screen.window_id, 7);
    assert_eq!(screen.slot_count(), 2, "the frame's own slot table");
    assert_eq!(screen.dynamic_schema().map(|schema| schema.slot_count()), Some(2));
    // The declared background is not in the GUI sprite atlas: the open is
    // reported, never silently swapped for vector chrome.
    assert!(
        app.debug_messages
            .iter()
            .any(|line| line.contains("zzzmod/gui/rotary_kiln")),
        "an unresolved panel texture must be observable: {:?}",
        app.debug_messages
    );

    // `DataSlot` updates route through the one `DataSlot → bar fill`
    // owner; the arrow is the (0, 1) pair, the tank the (2, 3) pair.
    for (property, value) in [(1, 200), (0, 30), (3, 16_000), (2, 4_000)] {
        app.live
            .as_mut()
            .expect("live session")
            .apply_event(ClientPlayEvent::Play(PlayEvent::ContainerSetData {
                window_id: 7,
                property,
                value,
            }))
            .unwrap();
    }
    app.sync_container_screen();
    let progress = app
        .dynamic_menu_bar_fills
        .iter()
        .rev()
        .find(|(index, _)| *index == 0)
        .map(|(_, fill)| *fill)
        .expect("the progress bar is bound to DataSlot pair (0, 1)");
    assert!((progress - 0.15).abs() < 1e-6, "30 of 200: {progress}");
    let energy = app
        .dynamic_menu_bar_fills
        .iter()
        .rev()
        .find(|(index, _)| *index == 1)
        .map(|(_, fill)| *fill)
        .expect("the tank is bound to DataSlot pair (2, 3)");
    assert!((energy - 0.25).abs() < 1e-6, "4000 of 16000: {energy}");

    // A server `open_screen` for the same window must not tear the runtime
    // screen down every frame: it borrows the shared static shell, so only
    // `matches_dynamic_open` can identify it.
    app.live
        .as_mut()
        .expect("live session")
        .apply_event(ClientPlayEvent::Play(PlayEvent::OpenScreen {
            window_id: 7,
            menu_type: 42,
            title_nbt: Vec::new(),
        }))
        .unwrap();
    app.sync_container_screen();
    app.sync_container_screen();
    assert_eq!(
        app.container_screen
            .as_ref()
            .and_then(|screen| screen.menu_resource_id()),
        Some("zzzmod:rotary_kiln"),
        "the descriptor keeps ownership of the modded window"
    );
}

/// `UiAction::CopyInvite` writes through the clipboard backend and
/// the status line honestly reports which store took the text —
/// `SystemClipboard::in_memory` pins the fallback path so the test
/// is deterministic on both desktops and headless CI.
#[test]
pub(in crate::window) fn copy_invite_writes_clipboard_and_reports_store() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.clipboard = SystemClipboard::in_memory();

    app.dispatch_ui_action(&UiAction::CopyInvite("MEGU-ABCD-1234".to_string()));
    assert_eq!(app.clipboard.get_text().as_deref(), Some("MEGU-ABCD-1234"));
    assert!(
        app.status_messages()
            .iter()
            .any(|m| m.contains("MEGU-ABCD-1234") && m.contains("in-app buffer")),
        "fallback store must be reported honestly: {:?}",
        app.status_messages()
    );
}

/// `Ctrl+C` on the chat bar copies the draft and reports which
/// store actually holds the text.
#[test]
pub(in crate::window) fn copy_reports_clipboard_outcome() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.clipboard = SystemClipboard::in_memory();
    let mut bar = ZshCommandBar::new();
    bar.set_text("/say hi");
    app.chat_bar = Some(bar);

    app.clipboard_copy();
    assert_eq!(app.clipboard.get_text().as_deref(), Some("/say hi"));
    assert!(app
        .status_messages()
        .iter()
        .any(|m| m.contains("in-app buffer")));
}

/// `Ctrl`+`A` then `Ctrl`+`X`: vanilla `EditBox` cuts the selected range
/// and empties the line, and `Ctrl`+`C` with a selection copies just
/// that range. A collapsed caret cuts nothing.
#[test]
pub(in crate::window) fn select_all_then_cut_copies_and_empties_the_chat_line() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.clipboard = SystemClipboard::in_memory();
    let mut bar = ZshCommandBar::new();
    bar.set_text("/say hi");
    bar.select_all();
    app.chat_bar = Some(bar);

    app.clipboard_copy();
    assert_eq!(
        app.clipboard.get_text().as_deref(),
        Some("/say hi"),
        "copy with a selection must take the selected range"
    );

    app.clipboard_cut();
    assert_eq!(app.clipboard.get_text().as_deref(), Some("/say hi"));
    assert_eq!(app.chat_bar.as_ref().map(|bar| bar.text()), Some(""));

    // No selection: vanilla cut is a no-op, so the draft survives.
    let mut bar = ZshCommandBar::new();
    bar.set_text("half typed");
    app.chat_bar = Some(bar);
    app.clipboard_cut();
    assert_eq!(
        app.chat_bar.as_ref().map(|bar| bar.text()),
        Some("half typed"),
        "cut must not destroy a draft the user never selected"
    );
}

/// `Ime::Commit` text routes into the active text surface exactly
/// like typed characters: a focused UI field takes the full UTF-8
/// string (the world-name field accepts CJK), the chat bar takes it
/// byte-for-byte, and no character is dropped.
#[test]
pub(in crate::window) fn ime_commit_feeds_japanese_text_into_focused_inputs() {
    let mut app = GpuApp::new(GpuCliConfig::default());

    // World-name field on the Create New World screen.
    app.dispatch_ui_action(&UiAction::OpenScreen(Screen::CreateWorld));
    let _ = app.ui.render(1280, 720);
    let hit = app
        .ui
        .hit_regions
        .iter()
        .find(|h| h.id == megu_ui::state::WidgetId::SingleplayerNameField)
        .cloned()
        .expect("name field hit region");
    for action in app.ui.handle_input(UiInputEvent::Click {
        x: hit.rect.x + 2,
        y: hit.rect.y + 2,
    }) {
        app.dispatch_ui_action(&action);
    }
    assert!(app.ui.world_name_field_active());
    app.ui.singleplayer.new_name.clear();
    app.dispatch_committed_text("こんにちは");
    assert_eq!(app.ui.singleplayer.new_name, "こんにちは");

    // The in-game chat bar takes the same commit verbatim.
    app.chat_bar = Some(ZshCommandBar::new());
    app.dispatch_committed_text("こんにちは世界");
    assert_eq!(
        app.chat_bar.as_ref().map(|b| b.text()),
        Some("こんにちは世界")
    );

    // Control characters inside a commit never reach the buffer.
    app.chat_bar.as_mut().unwrap().clear();
    app.dispatch_committed_text("ab\ncd\x07ef");
    assert_eq!(app.chat_bar.as_ref().map(|b| b.text()), Some("abcdef"));
}

/// `set_ime_allowed` tracks text-entry state: off during raw WASD
/// gameplay (the IME can never hijack movement keys), on for the
/// chat bar and focused UI fields, off again once they close.
#[test]
pub(in crate::window) fn ime_allowed_tracks_text_entry_not_gameplay() {
    let mut app = GpuApp::new(GpuCliConfig::default());

    // Live 3D gameplay: IME stays off.
    app.ui.screen = Screen::InGameHud;
    app.update_ime();
    assert!(!app.ime_allowed);

    // Opening the chat bar enables it; closing disables it again.
    app.chat_bar = Some(ZshCommandBar::new());
    app.update_ime();
    assert!(app.ime_allowed);
    app.chat_bar = None;
    app.update_ime();
    assert!(!app.ime_allowed);

    // A focused UI text field (Direct Connect address box) also enables it.
    app.dispatch_ui_action(&UiAction::OpenScreen(Screen::Multiplayer));
    app.ui.multiplayer.sub_view = megu_ui::state::MultiplayerSubView::DirectConnect;
    let _ = app.ui.render(1280, 720);
    let hit = app
        .ui
        .hit_regions
        .iter()
        .find(|h| h.id == megu_ui::state::WidgetId::MultiplayerAddressField)
        .cloned()
        .expect("address field hit region");
    for action in app.ui.handle_input(UiInputEvent::Click {
        x: hit.rect.x + 2,
        y: hit.rect.y + 2,
    }) {
        app.dispatch_ui_action(&action);
    }
    assert!(app.ui.server_address_field_active());
    app.update_ime();
    assert!(app.ime_allowed);

    // Escape out of the field -> back to no-IME.
    for action in app.ui.handle_input(UiInputEvent::KeyPressed(UiKey::Escape)) {
        app.dispatch_ui_action(&action);
    }
    app.update_ime();
    assert!(!app.ime_allowed);
}

/// `Ctrl+V` path: clipboard text is sanitized for the single-line
/// chat bar (`\r\n` stripped) and capped at the vanilla chat
/// length — never a mid-commit panic or a doubled paste.
#[test]
pub(in crate::window) fn paste_sanitizes_newlines_and_caps_chat_length() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.clipboard = SystemClipboard::in_memory();
    app.chat_bar = Some(ZshCommandBar::new());

    app.clipboard.set_text("megu.example.com\r\n:25565");
    let actions = app.clipboard_paste_actions();
    assert!(actions.is_empty());
    assert_eq!(
        app.chat_bar.as_ref().map(|b| b.text()),
        Some("megu.example.com:25565")
    );

    // The vanilla 256-char cap truncates, never overflows.
    let long = "x".repeat(CHAT_FIELD_MAX_CHARS + 40);
    app.clipboard.set_text(&long);
    let actions = app.clipboard_paste_actions();
    assert!(actions.is_empty());
    assert_eq!(
        app.chat_bar.as_ref().unwrap().text().chars().count(),
        CHAT_FIELD_MAX_CHARS
    );
}

/// The `Ctrl`/`Cmd` chord only fires while a text surface owns
/// typing — raw gameplay keeps `V`/`C` free for their real
/// bindings.
#[test]
pub(in crate::window) fn clipboard_chord_requires_text_surface_and_modifier() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.modifiers = ModifiersState::CONTROL;
    app.ui.screen = Screen::InGameHud;
    // No text surface in raw gameplay.
    assert!(!app.clipboard_chord(KeyCode::KeyV, ElementState::Pressed));
    app.chat_bar = Some(ZshCommandBar::new());
    assert!(app.clipboard_chord(KeyCode::KeyV, ElementState::Pressed));
    assert!(app.clipboard_chord(KeyCode::KeyC, ElementState::Pressed));
    // A released modifier drops the chord; a release event never
    // counts as a press.
    app.modifiers = ModifiersState::empty();
    assert!(!app.clipboard_chord(KeyCode::KeyV, ElementState::Pressed));
    app.modifiers = ModifiersState::CONTROL;
    assert!(!app.clipboard_chord(KeyCode::KeyV, ElementState::Released));
}

/// A platform that re-reports the committed string as
/// `KeyEvent.text` triggers the swallow exactly once — a second
/// identical echo (or a genuinely typed repeat) is never
/// suppressed.
#[test]
pub(in crate::window) fn ime_echo_swallow_is_single_shot() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.last_ime_commit = Some(("あ".to_string(), Instant::now()));
    assert!(app.swallow_ime_echo("あ"));
    assert!(!app.swallow_ime_echo("あ"));
    assert!(!app.swallow_ime_echo("い"));
}

/// The `WindowEvent::Ime` state update tracks the full composition
/// lifecycle in `ime_state`: `Enabled`/`Preedit`/`Commit`/`Disabled`
/// transition deterministically, committed text is returned exactly
/// once for the shared text-insertion route (multi-byte Japanese
/// survives byte-for-byte), and an empty commit inserts nothing and
/// arms no echo swallow.
#[test]
pub(in crate::window) fn ime_event_state_tracks_composition_and_commit() {
    let mut app = GpuApp::new(GpuCliConfig::default());

    assert_eq!(app.on_ime_event(Ime::Enabled), None);
    assert!(app.ime_state.active);

    assert_eq!(
        app.on_ime_event(Ime::Preedit("にほん".to_string(), Some((1, 4)))),
        None
    );
    assert_eq!(app.ime_state.preedit, "にほん");
    assert_eq!(app.ime_state.cursor_byte_range, Some((0, 3)));

    // A cleared preedit arrives as an empty string.
    assert_eq!(app.on_ime_event(Ime::Preedit(String::new(), None)), None);
    assert_eq!(app.ime_state.preedit, "");

    // Commit returns the composed string for the text surface and
    // latches it for the `KeyEvent.text` echo swallow.
    assert_eq!(
        app.on_ime_event(Ime::Commit("日本".to_string())),
        Some("日本".to_string())
    );
    assert_eq!(app.ime_state.preedit, "");
    assert!(app.swallow_ime_echo("日本"));
    assert!(!app.swallow_ime_echo("日本"));

    // An empty commit inserts nothing and arms no swallow.
    app.last_ime_commit = None;
    assert_eq!(app.on_ime_event(Ime::Commit(String::new())), None);
    assert!(app.last_ime_commit.is_none());

    app.on_ime_event(Ime::Preedit("かな".to_string(), Some((0, 3))));
    assert_eq!(app.on_ime_event(Ime::Disabled), None);
    assert!(!app.ime_state.active);
    assert_eq!(app.ime_state.preedit, "");
}

/// `update_ime` pushes a candidate-window anchor that tracks the
/// text surface: the chat strip when the chat bar is open, the
/// focused widget's hit region for UI fields — and dropping the
/// text surface clears composition state.
#[test]
pub(in crate::window) fn ime_cursor_area_tracks_active_text_surface() {
    let mut app = GpuApp::new(GpuCliConfig::default());

    // No window: there is no framebuffer to anchor against, so the anchor
    // collapses to a unit rect rather than inventing a GUI space from a
    // 0×0 extent (it used to report `(4, 0, 40, 10)` there).
    app.chat_bar = Some(ZshCommandBar::new());
    assert_eq!(app.ime_cursor_area(), (0, 0, 1, 1));
    app.chat_bar = None;

    // A focused UI text field (Direct Connect address box) anchors to its own hit region.
    app.dispatch_ui_action(&UiAction::OpenScreen(Screen::Multiplayer));
    app.ui.multiplayer.sub_view = megu_ui::state::MultiplayerSubView::DirectConnect;
    let _ = app.ui.render(1280, 720);
    let hit = app
        .ui
        .hit_regions
        .iter()
        .find(|h| h.id == megu_ui::state::WidgetId::MultiplayerAddressField)
        .cloned()
        .expect("address field hit region");
    for action in app.ui.handle_input(UiInputEvent::Click {
        x: hit.rect.x + 2,
        y: hit.rect.y + 2,
    }) {
        app.dispatch_ui_action(&action);
    }
    assert!(app.ui.server_address_field_active());
    let area = app.ime_cursor_area();
    assert_eq!(area.0, hit.rect.x);
    assert_eq!(area.1, hit.rect.y);
    assert_eq!(area.2, hit.rect.w);

    // `update_ime` records the same anchor into `ime_state`.
    app.update_ime();
    assert!(app.ime_allowed);
    assert_eq!(app.ime_state.ime_cursor_area, area);

    // Leaving the text surface clears the tracked composition.
    app.ime_state.on_enabled();
    app.ime_state.on_preedit("かな", Some((0, 3)));
    for action in app.ui.handle_input(UiInputEvent::KeyPressed(UiKey::Escape)) {
        app.dispatch_ui_action(&action);
    }
    app.update_ime();
    assert!(!app.ime_allowed);
    assert!(!app.ime_state.active);
    assert_eq!(app.ime_state.preedit, "");
}

/// `open_sign_editor` lifts into `ui.sign_editor` via
/// `sync_sign_editor`, which also turns `text_input_active` on so
/// IME stays enabled and WASD is not routed to `self.keys`.
#[test]
pub(in crate::window) fn sign_editor_opens_on_server_packet_and_claims_text_input() {
    use megu_client::protocol::{ClientPlayEvent, PlayEvent};
    let mut app = GpuApp::new(GpuCliConfig::default());
    let (_tx, incoming) = std::sync::mpsc::sync_channel(8);
    let (outgoing, _rx) = std::sync::mpsc::sync_channel(8);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.status = SessionStatus::Playing;
    app.attach_live(live);
    app.ui.screen = Screen::InGameHud;
    assert!(!app.text_input_active());

    app.live
        .as_mut()
        .unwrap()
        .apply_event(ClientPlayEvent::Play(PlayEvent::OpenSignEditor {
            pos: [10, 64, -20],
            front_side: true,
        }))
        .unwrap();
    app.sync_sign_editor();

    let editor = app.ui.sign_editor.as_ref().expect("sign editor open");
    assert_eq!(editor.pos, (10, 64, -20));
    assert!(editor.is_front);
    assert!(app.text_input_active());
    assert!(
        !app.keys.forward && !app.keys.sprint,
        "movement keys must be released while the editor owns input"
    );
}

/// A second `open_sign_editor` re-arms the pending slot even while a
/// first editor is still open (server-side re-open).
#[test]
pub(in crate::window) fn sign_editor_reopen_replaces_pending() {
    use megu_client::protocol::{ClientPlayEvent, PlayEvent};
    let mut app = GpuApp::new(GpuCliConfig::default());
    let (_tx, incoming) = std::sync::mpsc::sync_channel(8);
    let (outgoing, _rx) = std::sync::mpsc::sync_channel(8);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.status = SessionStatus::Playing;
    app.attach_live(live);
    for pos in [[1, 2, 3], [4, 5, 6]] {
        app.live
            .as_mut()
            .unwrap()
            .apply_event(ClientPlayEvent::Play(PlayEvent::OpenSignEditor {
                pos,
                front_side: false,
            }))
            .unwrap();
    }
    app.sync_sign_editor();
    assert_eq!(app.ui.sign_editor.as_ref().unwrap().pos, (4, 5, 6));
}

/// Enter runs the chat draft through vanilla `normalizeChatMessage`
/// (trim + `normalizeSpace` + the 256-char cap) before it reaches the
/// wire, keeps the normalized line for Up recall, and never sends a
/// line that normalizes to nothing.
#[test]
pub(in crate::window) fn enter_sends_normalized_chat_and_drops_whitespace_only_lines() {
    use crate::live_session::WorkerCommand;
    let mut app = GpuApp::new(GpuCliConfig::default());
    let (_tx, incoming) = std::sync::mpsc::sync_channel(8);
    let (outgoing, rx) = std::sync::mpsc::sync_channel(8);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.status = SessionStatus::Playing;
    app.attach_live(live);
    // Attaching seeds the changed `client_information` tuple, which
    // flushes one legitimate announce command — drain it so the
    // assertions below observe only the action under test.
    while rx.try_recv().is_ok() {}
    app.ui.screen = Screen::InGameHud;

    let mut bar = ZshCommandBar::new();
    bar.set_text("   /give   @p \t stone  ");
    app.chat_bar = Some(bar);
    assert!(app.submit_chat_bar());
    match rx.try_recv() {
        Ok(WorkerCommand::Chat(message)) => assert_eq!(message, "/give @p stone"),
        Ok(_) => panic!("expected a chat command, got a different worker command"),
        Err(err) => panic!("expected a chat command, got {err:?}"),
    }
    assert_eq!(
        app.chat_bar.as_ref().unwrap().history().last(),
        Some("/give @p stone"),
        "recent chat keeps the normalized line, like addRecentChat"
    );

    // Whitespace-only input normalizes to nothing: no packet, no
    // history entry.
    let mut bar = ZshCommandBar::new();
    bar.set_text("   \t  ");
    app.chat_bar = Some(bar);
    assert!(!app.submit_chat_bar());
    assert!(rx.try_recv().is_err());
    assert_eq!(app.chat_bar.as_ref().unwrap().history_len(), 0);
}

/// Vanilla `EditBox.insertText` runs pastes and IME commits through
/// `StringUtil.filterText`, so a section sign, a tab or DEL never
/// reaches the chat buffer.
#[test]
pub(in crate::window) fn chat_input_filters_section_signs_and_control_chars() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.chat_bar = Some(ZshCommandBar::new());
    app.dispatch_committed_text("\u{a7}cRED\ttext\u{7f}");
    assert_eq!(
        app.chat_bar.as_ref().map(|bar| bar.text()),
        Some("cREDtext")
    );
}

/// IME-committed Japanese text lands in the active sign line, then
/// close ships `sign_update` with the full 4-line payload and drops
/// `text_input_active` again.
#[test]
pub(in crate::window) fn sign_editor_ime_commit_and_finish_sends_update() {
    use crate::live_session::WorkerCommand;
    let mut app = GpuApp::new(GpuCliConfig::default());
    let (_tx, incoming) = std::sync::mpsc::sync_channel(8);
    let (outgoing, rx) = std::sync::mpsc::sync_channel(8);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.status = SessionStatus::Playing;
    app.attach_live(live);
    // Attaching seeds the changed `client_information` tuple, which
    // flushes one legitimate announce command — drain it so the
    // assertions below observe only the action under test.
    while rx.try_recv().is_ok() {}
    app.ui.screen = Screen::InGameHud;
    app.ui.sign_editor = Some(SignEditorState::new((1, 64, 1), true, Default::default()));

    // Ime::Commit path: multi-byte UTF-8 inserts intact.
    app.dispatch_committed_text("看板");
    app.dispatch_committed_text("テキスト");
    {
        let editor = app.ui.sign_editor.as_ref().unwrap();
        assert_eq!(editor.lines()[0], "看板テキスト");
        assert_eq!(editor.cursor_col(), 6);
    }
    // Paste path: `insert_str` feeds the active line (control chars
    // like `\n` are stripped by the state model).
    {
        let editor = app.ui.sign_editor.as_mut().unwrap();
        editor.move_down();
        editor.insert_str("売店");
        editor.move_down();
        editor.insert_str("open");
        editor.move_down();
        editor.insert_str("24h");
        assert_eq!(editor.lines()[1], "売店");
        assert_eq!(editor.lines()[2], "open");
        assert_eq!(editor.lines()[3], "24h");
    }

    app.finish_sign_editor(true);
    assert!(app.ui.sign_editor.is_none());
    assert!(!app.text_input_active());
    match rx.try_recv() {
        Ok(WorkerCommand::UpdateSign {
            pos,
            is_front,
            lines,
        }) => {
            assert_eq!(pos, (1, 64, 1));
            assert!(is_front);
            assert_eq!(
                lines,
                [
                    "看板テキスト".to_owned(),
                    "売店".to_owned(),
                    "open".to_owned(),
                    "24h".to_owned(),
                ]
            );
        }
        _ => panic!("expected UpdateSign command"),
    }
}

/// The UI-side Done button reaches the host as a notification action and
/// uses the same save-and-close path as Enter-on-last-line.
#[test]
pub(in crate::window) fn close_sign_editor_action_ships_done_payload() {
    use crate::live_session::WorkerCommand;
    let mut app = GpuApp::new(GpuCliConfig::default());
    let (_tx, incoming) = std::sync::mpsc::sync_channel(8);
    let (outgoing, rx) = std::sync::mpsc::sync_channel(8);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.status = SessionStatus::Playing;
    app.attach_live(live);
    // Attaching seeds the changed `client_information` tuple, which
    // flushes one legitimate announce command — drain it so the
    // assertions below observe only the action under test.
    while rx.try_recv().is_ok() {}
    app.ui.sign_editor = Some(SignEditorState::new((2, 64, 3), false, Default::default()));
    app.ui
        .sign_editor
        .as_mut()
        .expect("sign editor")
        .insert_str("done");

    app.dispatch_ui_action(&UiAction::CloseSignEditor);

    assert!(app.ui.sign_editor.is_none());
    match rx.try_recv() {
        Ok(WorkerCommand::UpdateSign {
            pos,
            is_front,
            lines,
        }) => {
            assert_eq!(pos, (2, 64, 3));
            assert!(!is_front);
            assert_eq!(lines[0], "done");
        }
        _ => panic!("CloseSignEditor must queue the sign update"),
    }
}

/// The `sign_update` WorkerCommand encodes through to a wire body the
/// worker's `send_raw` path writes verbatim.
#[test]
pub(in crate::window) fn update_sign_command_encodes_wire_payload() {
    let payload = crate::live_session::encode_sign_update_payload(
        (-300, 64, 12345),
        false,
        &[
            "看板".to_owned(),
            String::new(),
            "l3".to_owned(),
            String::new(),
        ],
    );
    let mut r = megu_client::protocol::WireReader::new(&payload);
    assert_eq!(r.read_position().unwrap(), [-300, 64, 12345]);
    assert!(!r.read_bool().unwrap());
    assert_eq!(r.read_string(384).unwrap(), "看板");
    assert_eq!(r.read_string(384).unwrap(), "");
    assert_eq!(r.read_string(384).unwrap(), "l3");
    assert_eq!(r.read_string(384).unwrap(), "");
    assert_eq!(r.remaining(), 0);
}

#[test]
pub(in crate::window) fn boot_recipe_ingest_stays_out_of_title_status_and_hud_chat() {
    let game = std::env::temp_dir().join(format!("megu-recipe-status-{}", std::process::id()));
    let recipes = game.join("saves/world/datapacks/test/data/test/recipe");
    std::fs::create_dir_all(&recipes).unwrap();
    std::fs::write(
        recipes.join("press.json"),
        br#"{"type":"test:pressing","ingredients":[{"item":"test:raw"}],"results":[{"id":"test:plate"}]}"#,
    )
    .unwrap();
    let app = GpuApp::new(GpuCliConfig {
        game_dir: Some(game.clone()),
        ..Default::default()
    });
    std::fs::remove_dir_all(game).unwrap();

    // The vanilla JAR resolves through the unified resolver, so hosts
    // with a real launcher install legitimately ingest the full vanilla
    // recipe set on top of the one datapack recipe.
    assert!(app.recipe_ingest_report().recipes_loaded >= 1);
    assert!(app
        .ui
        .title_status
        .as_deref()
        .is_none_or(|line| !line.starts_with("Recipe ingest:")));
    assert!(app
        .ui
        .hud
        .chat_lines
        .iter()
        .all(|line| !line.starts_with("Recipe ingest:")));
}

/// Opted in, a one-way End entry arms the arrival comfort settle and the
/// closing rift, and both run to completion on their own clocks: the
/// 0.40 s settle hands the camera back first, the 0.55 s seal finishes
/// after it, and a finished effect is dropped rather than staged.
#[test]
pub(in crate::window) fn seamless_one_way_end_arrival_arms_and_settles_to_completion() {
    use megu_proto::seamless_portal::{encode_seamless_portal_packet, SeamlessDimCommit};
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.ui.settings.qol.seamless_portals = true;
    let mut end_gate = portal_gate(41, "minecraft:overworld", "minecraft:the_end");
    end_gate.half_width = 2.0;
    end_gate.half_height = 2.0;
    app.portal_world.register_gate(end_gate);

    // The walk-through resolves as a one-way End crossing and takes the
    // gate out of the registry as it does.
    let (crossing, gate) = app
        .portal_world
        .detect_crossing_with_gate(
            "minecraft:overworld",
            [0.0, 64.0, 0.6],
            [0.0, 64.0, -0.4],
        )
        .expect("the segment crosses the End gate");
    assert!(crossing.one_way);
    assert!(!app.portal_world.contains_gate(41));
    app.arm_seamless_one_way_arrival(Some(gate));

    let rift = app.closing_rift.expect("a one-way entry seals behind you");
    assert_eq!(rift.gate_id(), 41);
    assert_eq!(rift.center(), [0.0, 64.0, 0.0]);
    assert!(rift.is_active());
    assert!((rift.aperture() - 1.0).abs() <= 1e-6, "a fresh seal is open");
    // The settle starts from the vertical-fall stance: the platform
    // facing with the pitch still level -90.
    let stance = app
        .end_arrival_camera_stance()
        .expect("the settle drives the frame camera while it is armed");
    assert!((stance.0 - 90.0).abs() <= 1e-4);
    assert!((stance.1 + 90.0).abs() <= 1e-4);
    assert!(stance.2.abs() <= 1e-6);

    // Four 0.1 s frames finish the 0.40 s settle but leave the 0.55 s
    // seal still collapsing.
    for _ in 0..4 {
        app.advance_seamless_one_way_effects(0.1);
    }
    assert!(
        app.end_arrival_comfort.is_none(),
        "the arrival settle is over"
    );
    assert!(app.end_arrival_camera_stance().is_none());
    let collapsing = app.closing_rift.expect("the seal is still running");
    assert!(collapsing.is_active());
    let aperture = collapsing.aperture();
    assert!(
        aperture > 0.0 && aperture < 1.0,
        "the seal is mid-collapse, not open and not sealed: {aperture}"
    );

    // Two more frames seal it; a finished rift is dropped rather than
    // staged.
    app.advance_seamless_one_way_effects(0.1);
    app.advance_seamless_one_way_effects(0.1);
    assert!(app.closing_rift.is_none(), "a sealed rift stages nothing");

    // The server's own arrival commit re-arms both from the pending
    // one-way rectangle and consumes it, so nothing stale can seal a
    // later transfer.
    app.seamless_one_way_gate = Some(portal_gate(43, "minecraft:overworld", "minecraft:the_end"));
    let commit = SeamlessPortalPacket::CommitTransfer(SeamlessDimCommit {
        transfer_id: 77,
        target_dim_id: END_DIM_ID.to_string(),
        landing_pos: END_PORTAL_PLATFORM_LANDING,
        landing_vel: [0.0; 3],
        landing_yaw: 90.0,
        landing_pitch: 0.0,
        crossfade_ms: 0,
        keep_momentum: false,
    });
    assert!(app.apply_seamless_portal_channel(
        SEAMLESS_PORTAL_CHANNEL,
        &encode_seamless_portal_packet(&commit),
    ));
    assert!(
        app.seamless_one_way_gate.is_none(),
        "the pending one-way rectangle is consumed by its transfer"
    );
    assert!(app.end_arrival_comfort.is_some());
    assert_eq!(
        app.closing_rift.map(|rift| rift.gate_id()),
        Some(43),
        "the arrival seals the gate the player actually came through"
    );

    // Turning the module off mid-transition clears whatever is left, so
    // an opt-out never keeps a camera stance or a rift alive.
    app.ui.settings.qol.seamless_portals = false;
    app.advance_seamless_one_way_effects(0.0);
    assert!(app.end_arrival_comfort.is_none());
    assert!(app.closing_rift.is_none());
    assert!(app.seamless_one_way_gate.is_none());
}

/// W10: a live winter `SSN1` frame plus full rain updates BOTH the
/// spatial [`AcousticEnvironment`] (`humidity`, `snow_acoustic_absorption`)
/// and the [`AmbientVfxDirector`] season signal through the same season
/// source — while the seasonless fallback stays the neutral identity.
#[test]
pub(in crate::window) fn winter_rain_updates_acoustic_environment_and_ambient_signal() {
    use megu_client_mesh::vanilla_plus_nature::ActiveSeasonKind;

    // Winter sub-season (index 10) with the server snow override and
    // full rain — the exact live inputs the window derives per frame.
    let winter = SeasonAmbienceInput {
        season: ActiveSeasonKind::Winter,
        sub_season_index: 10,
        sub_season_progress: 0.5,
        is_tropical: false,
        is_seasonless: false,
        foliage_tint: [0.85, 0.95, 1.1],
        grass_tint: [0.9, 0.95, 1.0],
        snow_override: true,
    };
    let signal = ambient_season_signal(&winter);
    // Year phase lands inside the winter band `[0.75, 1.0)` and the
    // snow override reads fully engaged for both consumers.
    assert!((0.75..1.0).contains(&signal.season_phase));
    assert!(signal.snow_amount() > 0.5);
    assert!(signal.dust_mote_scale() < 0.5);

    // The acoustic snapshot couples rain humidity with the same snow
    // amount — damp winter air, not a parallel hand-tuned table.
    let env = acoustic_environment_snapshot(1.0, &winter, &[]);
    assert!((env.humidity - 0.9).abs() < 1e-6);
    assert!(env.snow_acoustic_absorption > 0.5);
    let dry = acoustic_environment_snapshot(0.0, &winter, &[]);
    assert!((dry.humidity - 0.35).abs() < 1e-6);
    assert!(dry.snow_acoustic_absorption > 0.5);

    // Feeding the signal into the director drifts winter snow motes —
    // the same coupling `stage_live_scene_assets` performs live.
    let mut director =
        AmbientVfxDirector::new(AmbientVfxPreset::Natural, VfxBudgetTier::Balanced);
    director.set_anchor([0.0, 70.0, 0.0]);
    director.set_season_signal(signal);
    // Snow motes spawn on the director's own tick cadence with a
    // finite TTL — scan every pass so an early spawn that already
    // expired still counts as evidence the signal drove it.
    let mut saw_snow_mote = false;
    for _ in 0..240 {
        director.tick(0.05);
        saw_snow_mote |= director
            .particles()
            .iter()
            .any(|p| matches!(p.kind, AmbientParticleKind::SnowMote { .. }));
    }
    assert!(
        saw_snow_mote,
        "winter signal must drift snow motes through AmbientVfxDirector"
    );

    // Seasonless input is the neutral mid-summer identity — identical
    // to running no season mod, so `Vanilla` stays untouched.
    assert_eq!(
        ambient_season_signal(&SeasonAmbienceInput::seasonless()),
        AmbientSeasonSignal::default()
    );
    let clear_env = acoustic_environment_snapshot(0.0, &SeasonAmbienceInput::seasonless(), &[]);
    assert_eq!(clear_env.snow_acoustic_absorption, 0.0);
}

/// The IME candidate anchor is consumed by `set_ime_cursor_area`, which
/// takes **physical** pixels: the GUI-unit chat box has to be scaled, or
/// the Fcitx5/IBus popup lands `gui_scale` times too low.
#[test]
pub(in crate::window) fn ime_anchor_scales_the_chat_box_into_device_pixels() {
    // 1280x720 at GUI scale 2 → 640x360 GUI units: the input strip starts
    // `h - 13` lines down and is three fifths of the width, so its device
    // rect is (2, 347, 384, 11) * 2. Reporting the GUI-unit rectangle
    // unscaled put the popup at y = 644 instead of 694.
    let anchor = ime_anchor_device_rect(ImeAnchorSource::ChatInput, 1280, 720, 2)
        .expect("a live viewport resolves a GUI space");
    assert_eq!(anchor, (4, 694, 768, 22));

    // Scale 1 leaves the same box untouched (240 GUI lines tall).
    let anchor =
        ime_anchor_device_rect(ImeAnchorSource::ChatInput, 320, 240, 1).expect("scale 1");
    assert_eq!(anchor, (2, 227, 192, 11));

    // A degenerate framebuffer invents no coordinate space.
    assert!(ime_anchor_device_rect(ImeAnchorSource::ChatInput, 0, 0, 2).is_none());
}

/// The chat-input box the anchor hugs is `layout::hud_chat_input`'s:
/// `x = 2`, `h - 13`, three fifths of the viewport clamped into
/// `80..=w-8`, height 11.
#[test]
pub(in crate::window) fn chat_input_anchor_rect_matches_the_painted_strip() {
    let wide = chat_input_logical_rect(640, 360);
    assert_eq!((wide.x, wide.y, wide.w, wide.h), (2, 347, 384, 11));
    // Narrow viewport: the three-fifths width clamps up to the 80 px
    // minimum, which itself is clamped by `w - 8`.
    let narrow = chat_input_logical_rect(100, 200);
    assert_eq!((narrow.x, narrow.y, narrow.w, narrow.h), (2, 187, 80, 11));
}

/// A focused widget's hit region is already device pixels, so the anchor
/// must pass it through instead of double-scaling it.
#[test]
pub(in crate::window) fn ime_anchor_passes_device_pixel_widget_regions_through() {
    let rect = UiRect::new(300, 120, 200, 20);
    let anchor = ime_anchor_device_rect(ImeAnchorSource::Widget(rect), 1280, 720, 3)
        .expect("widget regions need no GUI space");
    assert_eq!(anchor, (300, 120, 200, 20));
}

/// The in-game HUD is painted on `layout_scale`, which clamps vanilla's
/// scale by the hotbar width; the chat strip can therefore sit one step
/// below `effective_scale` and the anchor must follow it.
#[test]
pub(in crate::window) fn ime_gui_scale_follows_the_hud_hotbar_width_clamp() {
    // 400 px of width fits one 211 px hotbar block, so scale 2 becomes 1.
    assert_eq!(ime_gui_scale(400, 2, true), 1);
    // Wide enough for two blocks: the requested scale survives.
    assert_eq!(ime_gui_scale(1280, 2, true), 2);
    // Non-HUD screens never take the hotbar clamp.
    assert_eq!(ime_gui_scale(400, 2, false), 2);
    // A degenerate width still answers at least scale 1.
    assert_eq!(ime_gui_scale(0, 3, true), 1);
}

/// Item names are installed under their `getDescriptionId` spelling and the
/// tab titles under `itemGroup.*`, which is exactly what the screen's label
/// lookup reads.
#[test]
pub(in crate::window) fn translation_rows_cover_items_and_tab_titles() {
    let items = registry("minecraft:item");
    let language = VanillaLanguageTable::default();
    let rows = creative_translation_rows(&language, &items);
    assert!(rows.len() >= items.len());
    // The item keys are the `getDescriptionId` spelling the jar's language
    // file uses, so an installed locale answers them directly; with no
    // language loaded the provider's own fallback still reads as words.
    let apple = rows
        .iter()
        .find(|(key, _)| key == "minecraft:apple")
        .expect("item row missing");
    assert_eq!(apple.1, "Apple");
    // Tab titles are looked up under their own `itemGroup.*` key, which is
    // the one row shape the screen cannot derive from an item id.
    for tab in CreativeTab::ALL {
        assert!(
            tab.title_key().starts_with("itemGroup."),
            "{} is not an itemGroup key",
            tab.title_key()
        );
    }
    assert!(rows.iter().all(|(key, _)| !key.is_empty()));
}
