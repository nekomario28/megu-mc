// SPDX-License-Identifier: LGPL-3.0-or-later
//! Client UI screen state machine and input router.
//!
//! [`UiState`] owns *what* is on screen — the current [`Screen`], every
//! player-facing setting, navigation history, modal state, and the small
//! per-screen working state (invite codes, join field, pending mod-sync
//! consent, crash report). [`crate::layout::layout_screen`] decides *where*
//! everything sits; this module decides *what happens* when input arrives.
//!
//! Input is deliberately device-agnostic: [`UiInputEvent`] covers mouse
//! clicks, keys, typed characters, and gamepad buttons, and
//! [`UiState::handle_input`] maps all of them onto the same
//! [`UiAction`]s. Widgets that only change settings mutate
//! [`UiState::settings`] in place and report [`UiAction::SettingsChanged`];
//! anything the embedding app must act on (navigation, clipboard, network
//! join, mod install, crash submit) is a dedicated action — so the UI can
//! never e.g. send a crash report without the app routing
//! [`UiAction::SubmitCrashReport`] itself, and that action is only ever
//! produced after the explicit `"Send OK?"` confirmation modal.
//!
//! All copy is bilingual-ready: [`UiLang`] selects English or Japanese and
//! every label goes through [`tr`]. The built-in bitmap font covers ASCII,
//! so Japanese strings render as fallback glyphs in the software
//! rasterizer — the string data stays correct for richer GPU atlases.
//!
//! Submodules below own one cohesive slice of the state machine; every
//! name they declare is re-exported here, so `state::*` stays the whole
//! surface it was when this file held all of it.

mod chat_session;
mod hud;
mod input;
mod keybinds;
mod language;
mod screens;
mod settings_audio;
mod settings_qol;
mod settings_session;
mod settings_video;
mod settings_visual;
mod tabs;
#[cfg(test)]
mod tests;
mod ui_state;
mod ui_state_activate;
mod ui_state_adjust;
mod ui_state_core;
mod ui_state_fields;
mod ui_state_input;
mod widget;

pub use chat_session::*;
pub use hud::*;
pub use input::*;
pub use language::*;
pub use screens::*;
pub use settings_audio::*;
pub use settings_qol::*;
pub use settings_session::*;
pub use settings_video::*;
pub use settings_visual::*;
pub use tabs::*;
pub use ui_state::*;
pub use widget::*;

/// Re-export for tests/embedders: privacy redaction of free-form text.
pub use megu_core::crash_report::redact_sensitive as ui_redact_sensitive;
