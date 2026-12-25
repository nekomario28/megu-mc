// SPDX-License-Identifier: LGPL-3.0-or-later
//! Escape handling in the sign editor.

use super::*;
use crate::sign_and_chat::SignEditorState;

fn hud_with_sign() -> UiState {
    let mut ui = UiState::new();
    ui.navigate(Screen::InGameHud);
    ui.sign_editor = Some(SignEditorState::new(
        (1, 2, 3),
        true,
        [
            "line one".to_string(),
            "line two".to_string(),
            "line three".to_string(),
            "line four".to_string(),
        ],
    ));
    ui
}

#[test]
fn sign_editor_escape_commits_like_done() {
    // Vanilla `AbstractSignEditScreen.onClose`/`removed` sends
    // `ServerboundSignUpdatePacket` on EVERY exit — Escape must emit
    // the same [`UiAction::CloseSignEditor`] the `[Done]` widget does,
    // not navigate to Pause underneath the editor.
    let mut ui = hud_with_sign();
    let actions = ui.handle_input(UiInputEvent::KeyPressed(UiKey::Escape));
    assert_eq!(actions, vec![UiAction::CloseSignEditor]);
    // The editor stays open until the host applies the action
    // (window.rs `finish_sign_editor` sends the packet then closes).
    assert!(ui.sign_editor.is_some());
    assert_eq!(ui.screen, Screen::InGameHud);
}

#[test]
fn sign_editor_gamepad_east_and_start_also_commit() {
    for btn in [GamepadButton::East, GamepadButton::Start] {
        let mut ui = hud_with_sign();
        let actions = ui.handle_input(UiInputEvent::GamepadPressed(btn));
        assert_eq!(actions, vec![UiAction::CloseSignEditor], "{btn:?}");
    }
}

#[test]
fn escape_without_sign_editor_still_opens_pause() {
    let mut ui = UiState::new();
    ui.navigate(Screen::InGameHud);
    let actions = ui.handle_input(UiInputEvent::KeyPressed(UiKey::Escape));
    assert_eq!(actions, vec![UiAction::OpenScreen(Screen::Pause)]);
    assert_eq!(ui.screen, Screen::Pause);
}
