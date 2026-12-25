// SPDX-License-Identifier: LGPL-3.0-or-later
//! Mod-sync consent prompt rows and decisions.

use super::*;

#[test]
fn prompt_actions_are_explicit_and_cancellation_returns_to_title() {
    let mut ui = UiState::default();
    ui.open_mod_sync_prompt(ModSyncPromptState {
        server_address: "example.test:25565".into(),
        rows: vec![ModSyncPromptRow {
            mod_id: "example".into(),
            required_version: "2".into(),
            installed_version: None,
            sha512: None,
            sha256: None,
            modrinth_slug: None,
        }],
        progress_label: "Waiting for confirmation".into(),
        progress_percent: None,
    });
    assert_eq!(ui.screen, Screen::ModSyncPrompt);
    let list = ui.render(800, 600);
    assert!(list.commands.iter().any(|command| matches!(command, crate::draw::UiCommand::Text { text, .. } if text.contains("example.test"))));
    assert!(ui
        .hit_regions
        .iter()
        .any(|region| region.id == WidgetId::ModSyncPromptConfirm));
    assert!(ui
        .hit_regions
        .iter()
        .any(|region| region.id == WidgetId::ModSyncPromptCancel));
    assert_eq!(
        ui.activate(
            WidgetId::ModSyncPromptConfirm,
            0,
            0,
            UiRect::new(0, 0, 0, 0)
        ),
        vec![UiAction::ConfirmModSyncDownload]
    );
    assert_eq!(
        ui.activate(WidgetId::ModSyncPromptCancel, 0, 0, UiRect::new(0, 0, 0, 0)),
        vec![UiAction::CancelModSync]
    );
    assert_eq!(ui.screen, Screen::Title);
}

#[test]
fn pause_replay_widget_emits_save_action() {
    let mut ui = UiState {
        screen: Screen::Pause,
        ..UiState::default()
    };
    let list = ui.render(800, 600);
    // The vanilla 4-row pause grid no longer advertises Save Replay —
    // the widget id stays a programmatic path for hosts/keybinds.
    assert!(!list.commands.iter().any(|command| matches!(command, crate::draw::UiCommand::Text { text, .. } if text.contains("Save Replay"))));
    assert!(!ui
        .hit_regions
        .iter()
        .any(|region| region.id == WidgetId::PauseSaveReplay));
    assert_eq!(
        ui.activate(WidgetId::PauseSaveReplay, 0, 0, UiRect::new(0, 0, 0, 0)),
        vec![UiAction::SaveInstantReplay]
    );
}
