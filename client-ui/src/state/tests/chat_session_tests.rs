// SPDX-License-Identifier: LGPL-3.0-or-later
//! Chat input editing, history, and suggestions.

use super::*;

fn session_with_history() -> ChatSession {
    let mut s = ChatSession::default();
    for msg in ["first", "second", "third"] {
        s.set_text(msg.to_string());
        assert_eq!(s.submit().as_deref(), Some(msg));
    }
    s
}

#[test]
fn chat_history_up_down_preserves_unsent_draft() {
    let mut s = session_with_history();
    // Type an unsent draft, then recall: Up must save it.
    s.set_text("unsent draft".to_string());
    s.history_up();
    assert_eq!(s.text(), "third");
    s.history_up();
    assert_eq!(s.text(), "second");
    s.history_up();
    assert_eq!(s.text(), "first");
    // At the oldest entry further Ups stay put (vanilla clamps).
    s.history_up();
    assert_eq!(s.text(), "first");
    // Down walks forward and past the newest entry restores the draft.
    s.history_down();
    assert_eq!(s.text(), "second");
    s.history_down();
    assert_eq!(s.text(), "third");
    s.history_down();
    assert_eq!(s.text(), "unsent draft");
    assert_eq!(s.history_pos(), None);
    // Submitting pushes onto the ring and clears the buffer.
    s.set_text("fourth".to_string());
    assert_eq!(s.submit().as_deref(), Some("fourth"));
    assert_eq!(s.text(), "");
    s.history_up();
    assert_eq!(s.text(), "fourth");
}

#[test]
fn chat_history_dedupes_consecutive_submits() {
    let mut s = ChatSession::default();
    s.set_text("same".to_string());
    assert_eq!(s.submit().as_deref(), Some("same"));
    s.set_text("same".to_string());
    assert_eq!(s.submit().as_deref(), Some("same"));
    assert_eq!(s.history().len(), 1);
}

#[test]
fn chat_tab_completes_common_prefix_then_cycles() {
    let players = vec!["PlayerOne".to_string(), "Pluto".to_string()];
    let mut s = ChatSession::default();
    s.set_text("tell pl".to_string());
    // First Tab extends to the shared prefix "Pl" (case-corrected).
    let t = s.tab(true, &players, &[]).expect("completion");
    assert_eq!(t, "tell Pl");
    // Next Tabs cycle the sorted candidates.
    assert_eq!(
        s.tab(true, &players, &[]).as_deref(),
        Some("tell PlayerOne")
    );
    assert_eq!(s.tab(true, &players, &[]).as_deref(), Some("tell Pluto"));
    // Wraps forward…
    assert_eq!(
        s.tab(true, &players, &[]).as_deref(),
        Some("tell PlayerOne")
    );
    // …and backward.
    assert_eq!(s.tab(false, &players, &[]).as_deref(), Some("tell Pluto"));
    // An edit breaks the cycle: typing re-prefixes and re-extends.
    s.insert_str("x");
    assert_eq!(s.tab(true, &players, &[]), None);
}

#[test]
fn chat_tab_cycles_slash_commands() {
    let mut s = ChatSession::default();
    s.set_text("/h".to_string());
    let mut seen = Vec::new();
    for _ in 0..8 {
        if let Some(t) = s.tab(true, &[], &[]) {
            seen.push(t);
        } else {
            break;
        }
    }
    assert!(seen.iter().any(|t| t.starts_with("/help")), "{seen:?}");
    // All completions stay commands (start with '/').
    assert!(seen.iter().all(|t| t.starts_with('/')));
}

#[test]
fn chat_suggestion_window_caps_at_ten_rows_and_scrolls() {
    // 12 players sharing prefix "p" → 12 candidates > 10-row window.
    let players: Vec<String> = (0..12).map(|i| format!("p{i:02}")).collect();
    let mut s = ChatSession::default();
    s.set_text("p".to_string());
    // First Tab completes common prefix "p" is already the whole
    // token... candidates share only "p" → common == token → cycle.
    let _ = s.tab(true, &players, &[]);
    assert_eq!(s.suggestions().len(), 12);
    // Cycle far enough to force the window to scroll.
    for _ in 0..11 {
        let _ = s.tab(true, &players, &[]);
    }
    let (start, end) = s.suggestion_rows();
    assert!(end - start <= CHAT_SUGGESTION_MAX_ROWS);
    let sel = s.selected_suggestion().unwrap();
    assert!(
        sel >= start && sel < end,
        "selected {sel} outside {start}..{end}"
    );
    // Window never exceeds the vanilla 10-row cap.
    assert!(end - start <= 10);
}

#[test]
fn chat_log_entries_carry_trust_badges() {
    let mut s = ChatSession::default();
    s.push_chat_line("<a> hi", ChatTrustBadge::Secure);
    s.push_chat_line("<b> edited", ChatTrustBadge::Modified);
    s.push_chat_line("<c> raw", ChatTrustBadge::NotSecure);
    s.push_chat_line("Joined the game", ChatTrustBadge::System);
    let log: Vec<(String, ChatTrustBadge)> = s
        .chat_log()
        .iter()
        .map(|e| (e.text.clone(), e.badge))
        .collect();
    assert_eq!(log.len(), 4);
    assert_eq!(log[0].1, ChatTrustBadge::Secure);
    assert_eq!(log[3].1.label(), "System");
    assert_eq!(ChatTrustBadge::NotSecure.label(), "NotSecure");
    assert_eq!(ChatTrustBadge::Modified.label(), "Modified");
    // Cap enforced.
    for i in 0..CHAT_SESSION_LOG_CAP + 10 {
        s.push_chat_line(format!("line {i}"), ChatTrustBadge::System);
    }
    assert_eq!(s.chat_log().len(), CHAT_SESSION_LOG_CAP);
    assert_eq!(
        s.chat_log().back().unwrap().text,
        format!("line {}", CHAT_SESSION_LOG_CAP + 9)
    );
}

#[test]
fn chat_session_via_ui_state_field_exists() {
    let ui = UiState::new();
    assert!(ui.chat_session.text().is_empty());
}

#[test]
fn menu_blur_state_reports_screen_and_option() {
    let mut ui = UiState::new();
    // The in-game HUD never blurs; the raw 0..=10 option rides along.
    assert_eq!(ui.menu_blur_state(), (false, MENU_BLUR_BLURRINESS_DEFAULT));
    ui.settings.video.menu_background_blurriness = 7;
    assert_eq!(ui.menu_blur_state(), (false, 7));
    // Any non-HUD screen counts as a menu screen, vanilla-style.
    ui.navigate(Screen::Settings(SettingsTab::Video));
    assert_eq!(ui.menu_blur_state(), (true, 7));
    ui.navigate(Screen::Pause);
    assert_eq!(ui.menu_blur_state(), (true, 7));
    // A modal over the HUD still counts as a menu screen.
    ui.navigate(Screen::InGameHud);
    ui.modal = Some(UiModal::ConfirmResetDefaults);
    assert_eq!(ui.menu_blur_state(), (true, 7));
    ui.modal = None;
    assert_eq!(ui.menu_blur_state(), (false, 7));
}

#[test]
fn settings_layout_defaults_to_the_vanilla_options_grid() {
    let mut ui = UiState::new();
    assert_eq!(
        ui.settings_layout_mode(),
        SettingsLayoutMode::VanillaOptionsGrid
    );
    // Every Settings entry point lands on the grid root, even after
    // the session left Megu's extras screen open.
    ui.navigate(Screen::Settings(SettingsTab::Video));
    assert_eq!(
        ui.settings_layout_mode(),
        SettingsLayoutMode::VanillaOptionsGrid
    );
    let rect = UiRect::new(0, 0, 100, 20);
    ui.activate(WidgetId::SettingsMeguSettings, 0, 0, rect);
    assert_eq!(ui.settings_layout_mode(), SettingsLayoutMode::MeguTabbed);
    ui.navigate(Screen::Title);
    ui.navigate(Screen::Settings(SettingsTab::Video));
    assert_eq!(
        ui.settings_layout_mode(),
        SettingsLayoutMode::VanillaOptionsGrid
    );
}

#[test]
fn vanilla_grid_entries_open_vanilla_sub_screens_and_done_returns() {
    let mut ui = UiState::new();
    ui.navigate(Screen::Settings(SettingsTab::Video));
    let rect = UiRect::new(0, 0, 100, 20);
    // A grid entry opens that category's vanilla sub-screen.
    ui.activate(WidgetId::OptionsGridTab(SettingsTab::Audio), 0, 0, rect);
    assert_eq!(
        ui.settings_layout_mode(),
        SettingsLayoutMode::VanillaSubScreen
    );
    assert_eq!(ui.screen, Screen::Settings(SettingsTab::Audio));
    // `Done` on a vanilla sub-screen returns to the grid and keeps
    // Settings open; `Done` on the grid leaves Settings.
    ui.navigate(Screen::Title);
    ui.navigate(Screen::Settings(SettingsTab::Audio));
    ui.activate(WidgetId::OptionsGridTab(SettingsTab::Audio), 0, 0, rect);
    assert_eq!(ui.activate(WidgetId::SettingsDone, 0, 0, rect), Vec::new());
    assert_eq!(
        ui.settings_layout_mode(),
        SettingsLayoutMode::VanillaOptionsGrid
    );
    assert!(matches!(ui.screen, Screen::Settings(_)));
    assert_eq!(
        ui.activate(WidgetId::SettingsDone, 0, 0, rect),
        vec![UiAction::Back]
    );
    assert_eq!(ui.screen, Screen::Title);
}

#[test]
fn megu_settings_toggle_round_trips_through_the_grid() {
    let mut ui = UiState::new();
    ui.navigate(Screen::Settings(SettingsTab::Video));
    let rect = UiRect::new(0, 0, 100, 20);
    // The grid's one Megu entry opens the tabbed extras screen.
    ui.activate(WidgetId::SettingsMeguSettings, 0, 0, rect);
    assert_eq!(ui.settings_layout_mode(), SettingsLayoutMode::MeguTabbed);
    // Escape and the footer toggle both return to the grid without
    // leaving Settings.
    ui.activate(WidgetId::SettingsLayoutToggle, 0, 0, rect);
    assert_eq!(
        ui.settings_layout_mode(),
        SettingsLayoutMode::VanillaOptionsGrid
    );
    ui.activate(WidgetId::SettingsMeguSettings, 0, 0, rect);
    assert_eq!(
        ui.handle_input(UiInputEvent::KeyPressed(UiKey::Escape)),
        Vec::new()
    );
    assert_eq!(
        ui.settings_layout_mode(),
        SettingsLayoutMode::VanillaOptionsGrid
    );
    assert!(matches!(ui.screen, Screen::Settings(_)));
    // A second Escape leaves Settings.
    assert_eq!(
        ui.handle_input(UiInputEvent::KeyPressed(UiKey::Escape)),
        vec![UiAction::Back]
    );
    assert_eq!(ui.screen, Screen::Title);
}

#[test]
fn only_the_vanilla_categories_own_a_sub_screen() {
    let mut ui = UiState::new();
    for tab in [
        SettingsTab::Video,
        SettingsTab::Audio,
        SettingsTab::Controls,
        SettingsTab::Language,
        SettingsTab::SkinCustomization,
        SettingsTab::Online,
        SettingsTab::ChatSettings,
        SettingsTab::AccessibilitySettings,
        SettingsTab::Telemetry,
    ] {
        assert!(ui.has_vanilla_sub_screen(tab), "{tab:?} has one");
        // The page mapping round-trips to the tab it paints.
        assert_eq!(VanillaPage::of(tab).map(VanillaPage::tab), Some(tab));
    }
    // Megu's own pages never route to a vanilla sub-screen: a stale
    // grid id opens the tabbed extras screen instead, so the painted
    // surface and its scroll bounds always agree.
    let rect = UiRect::new(0, 0, 100, 20);
    for tab in [
        SettingsTab::Shaders,
        SettingsTab::Qol,
        SettingsTab::FairPlay,
    ] {
        assert!(!ui.has_vanilla_sub_screen(tab), "{tab:?} has none");
        ui.navigate(Screen::Title);
        ui.navigate(Screen::Settings(tab));
        ui.activate(WidgetId::OptionsGridTab(tab), 0, 0, rect);
        assert_eq!(
            ui.settings_layout_mode(),
            SettingsLayoutMode::MeguTabbed,
            "{tab:?} must keep the tab strip"
        );
        assert_eq!(ui.screen, Screen::Settings(tab));
    }
    // The four vanilla categories still open their sub-screen.
    ui.navigate(Screen::Title);
    ui.navigate(Screen::Settings(SettingsTab::Video));
    ui.activate(WidgetId::OptionsGridTab(SettingsTab::Video), 0, 0, rect);
    assert_eq!(
        ui.settings_layout_mode(),
        SettingsLayoutMode::VanillaSubScreen
    );
}

#[test]
fn vanilla_options_grid_sliders_drive_fov_and_menu_blur() {
    let mut ui = UiState::new();
    ui.navigate(Screen::Settings(SettingsTab::Video));
    ui.settings.fov_deg = 70;
    ui.settings.video.menu_background_blurriness = 5;
    let rect = UiRect::new(0, 0, 100, 20);
    // Slider clicks map x onto the vanilla tracks: FOV 30..=110,
    // menu blur 0..=10.
    ui.activate(WidgetId::OptionsFov, 50, 0, rect);
    assert_eq!(ui.settings.fov_deg, 70);
    ui.activate(WidgetId::OptionsFov, 0, 0, rect);
    assert_eq!(ui.settings.fov_deg, 30);
    ui.activate(WidgetId::OptionsFov, 100, 0, rect);
    assert_eq!(ui.settings.fov_deg, 110);
    ui.activate(WidgetId::VideoMenuBlur, 50, 0, rect);
    assert_eq!(ui.settings.video.menu_background_blurriness, 5);
    ui.activate(WidgetId::VideoMenuBlur, 100, 0, rect);
    assert_eq!(ui.settings.video.menu_background_blurriness, 10);
    assert_eq!(ui.settings.video.preset, VideoPreset::Custom);
    // Arrow-key adjust steps one degree / one blur stop, clamped.
    ui.adjust(WidgetId::OptionsFov, 1);
    assert_eq!(ui.settings.fov_deg, 110);
    ui.adjust(WidgetId::OptionsFov, -1);
    assert_eq!(ui.settings.fov_deg, 109);
    ui.adjust(WidgetId::VideoMenuBlur, -1);
    assert_eq!(ui.settings.video.menu_background_blurriness, 9);
    // Both edits undo through the shared settings history.
    assert!(!ui.settings_tx.undo_stack.is_empty());
    while !ui.settings_tx.undo_stack.is_empty() {
        ui.undo_settings();
    }
    assert_eq!(ui.settings.fov_deg, 70);
    assert_eq!(ui.settings.video.menu_background_blurriness, 5);
}
