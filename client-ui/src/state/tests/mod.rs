// SPDX-License-Identifier: LGPL-3.0-or-later
//! Unit tests for the client UI state machine.

use super::chat_session::*;
use super::hud::*;
use super::input::*;
use super::language::*;
use super::screens::*;
use super::settings_audio::*;
use super::settings_qol::*;
use super::settings_session::*;
use super::settings_video::*;
use super::settings_visual::*;
use super::tabs::*;
use super::ui_state::*;
use super::ui_state_adjust::*;
use super::widget::*;
use crate::draw::UiRect;
use megu_core::i18n::BuiltinLocale;

mod chat_session_tests;
mod friends_screen_tests;
mod keybind_registry_tests;
mod mod_sync_prompt_tests;
mod resource_packs_screen_state_tests;
mod sign_editor_escape_tests;
mod sign_editor_overlay_tests;
mod core;
mod vanilla_option_settings_tests;
