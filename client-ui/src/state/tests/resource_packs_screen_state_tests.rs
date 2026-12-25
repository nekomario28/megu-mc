// SPDX-License-Identifier: LGPL-3.0-or-later
//! Resource pack screen selection and apply.

use super::*;

#[test]
fn opening_the_resource_packs_screen_navigates_and_escape_returns() {
    let mut ui = UiState::new();
    ui.navigate(Screen::Settings(SettingsTab::Video));
    let actions = ui.open_resource_packs();
    assert_eq!(actions, vec![UiAction::OpenScreen(Screen::ResourcePacks)]);
    assert_eq!(ui.screen, Screen::ResourcePacks);
    assert_eq!(ui.resource_packs.ui_scale, ui.ui_scale);
    // Vanilla `PackSelectionScreen` Escape: back one screen, pack stack
    // untouched.
    assert_eq!(
        ui.handle_input(UiInputEvent::KeyPressed(UiKey::Escape)),
        vec![UiAction::Back]
    );
    assert_eq!(ui.screen, Screen::Settings(SettingsTab::Video));
    assert!(!ui.resource_packs.dirty);
}

#[test]
fn applying_the_resource_pack_stack_reports_the_host_action() {
    let mut ui = UiState::new();
    ui.navigate(Screen::Settings(SettingsTab::Video));
    ui.open_resource_packs();
    ui.resource_packs = crate::resource_packs_screen::ResourcePacksState::new(
        vec![crate::resource_packs_screen::ResourcePackEntry::new(
            "file/alpha.zip",
            "Alpha",
            "Bright cartoon look",
        )],
        vec![crate::resource_packs_screen::ResourcePackEntry::vanilla_builtin()],
    );
    assert!(ui.resource_packs.select_pack("file/alpha.zip"));
    assert!(ui.resource_packs.dirty);
    let selection = ui.resource_packs.selected_ids();
    let actions = ui.dispatch_resource_packs_action(
        crate::resource_packs_screen::ResourcePacksAction::ApplyAndClose(selection),
    );
    assert_eq!(
        actions,
        vec![
            UiAction::ApplyResourcePacks(vec!["vanilla".to_owned(), "file/alpha.zip".to_owned()]),
            UiAction::Back,
        ]
    );
    assert!(!ui.resource_packs.dirty);
    assert_eq!(ui.screen, Screen::Settings(SettingsTab::Video));
}

#[test]
fn the_open_pack_folder_action_reaches_the_host() {
    let mut ui = UiState::new();
    let actions = ui.dispatch_resource_packs_action(
        crate::resource_packs_screen::ResourcePacksAction::OpenPackFolder,
    );
    assert_eq!(actions, vec![UiAction::OpenResourcePackFolder]);
}
