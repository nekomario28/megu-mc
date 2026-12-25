// SPDX-License-Identifier: LGPL-3.0-or-later
//! Shared fixtures for the layout regression tests.

use crate::state::{Screen, SettingsLayoutMode, SettingsTab, UiLang, UiState};
use crate::draw::{UiDrawList, UiRect, UiCommand};
use crate::hud_widgets::TAB_HEAD_COLUMN;
use crate::qol_helpers::{KeyBindings, KeybindContext, ModKeybindDescriptor};
use super::*;

fn rect_of(cmd: &UiCommand) -> Option<UiRect> {
    match cmd {
        UiCommand::FillRect { rect, .. } | UiCommand::BorderRect { rect, .. } => Some(*rect),
        _ => None,
    }
}

fn hotbar_geometry_state(requested_scale: u8) -> UiState {
    let mut state = UiState::default();
    state.screen = Screen::InGameHud;
    state.ui_scale = requested_scale;
    state.hud.offhand = Some("Shield".to_string());
    state
}

/// Every menu screen a player can reach without live session data.
/// Embedded sub-screens (`ModManager`, `RecipeBrowser`) and the in-game
/// HUD render their own trees with dedicated test modules — this
/// list covers the native chrome and tab chrome.
fn menu_screens() -> Vec<(String, Screen)> {
    let mut out: Vec<(String, Screen)> = [
        Screen::Title,
        Screen::Singleplayer,
        Screen::CreateWorld,
        Screen::Multiplayer,
        Screen::AboutMegu,
        Screen::Friends,
        Screen::ModSyncConsent,
        Screen::ModSyncPrompt,
        Screen::Disconnected,
        Screen::Pause,
        Screen::Death,
        Screen::CrashRecovery,
        Screen::CommandBlock,
        Screen::StructureBlock,
        Screen::JigsawBlock,
        Screen::Advancements,
        Screen::Statistics,
    ]
    .into_iter()
    .map(|s| (format!("{s:?}"), s))
    .collect();
    for tab in SettingsTab::ALL {
        out.push((format!("Settings({tab:?})"), Screen::Settings(tab)));
    }
    out
}

/// State that exercises the *UI chrome*: every link row is populated,
/// while host-provided data (rebind action names are real English
/// identifiers the host ships regardless of locale) is emptied so the
/// guards pin layout strings, not host data.
fn menu_state(lang: UiLang, screen: Screen) -> UiState {
    let mut ui = UiState::default();
    if lang == UiLang::Ja {
        // The same code path the host takes on a locale pick: sets
        // both `settings.language` (tr) and `settings.locale`
        // (ui_text / i18n catalog).
        ui.set_locale(megu_core::i18n::BuiltinLocale::JaJp);
    }
    ui.keybinds = KeyBindings::default();
    ui.website_url = "https://megu.megumin.tech/".to_string();
    ui.support_url = "https://megu.megumin.tech/#support".to_string();
    ui.contribute_url = "https://github.com/nekomario28/megu-mc".to_string();
    ui.report_url = "https://megu.megumin.tech/#report".to_string();
    ui.navigate(screen);
    // A `Screen::Settings(_)` state opens on the vanilla options grid
    // root; these chrome guards pin Megu's tabbed extras screen, which
    // is the surface that hosts the per-tab pages.
    if matches!(screen, Screen::Settings(_)) {
        ui.settings_layout = SettingsLayoutMode::MeguTabbed;
    }
    ui
}

fn rendered_texts(state: &UiState, w: u32, h: u32) -> Vec<String> {
    let (draw, _) = layout_screen(state, w, h);
    draw.commands
        .iter()
        .filter_map(|c| match c {
            UiCommand::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn jetpack_descriptor() -> ModKeybindDescriptor {
    ModKeybindDescriptor {
        mod_id: "zzzmod".to_string(),
        translation_key: "key.zzzmod.toggle_jetpack".to_string(),
        category_key: "key.categories.zzzmod".to_string(),
        default_key: "KeyG".to_string(),
        context: KeybindContext::InGame,
    }
}

/// One `8x8` head placeholder and one name row from a `layout_screen`
/// draw list. The head is anchored to the name it belongs to, so another
/// `8x8` rect elsewhere in the HUD can never be mistaken for it.
fn tab_head_and_name(draw: &UiDrawList, name: &str) -> (UiRect, (i32, i32)) {
    let (x, y) = draw
        .commands
        .iter()
        .find_map(|cmd| match cmd {
            UiCommand::Text { x, y, text, .. } if text == name => Some((*x, *y)),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no tab row for {name:?}"));
    let head = draw
        .commands
        .iter()
        .find_map(|cmd| match cmd {
            UiCommand::FillRect { rect, .. }
                if rect.w == 8
                    && rect.h == 8
                    && rect.x == x - TAB_HEAD_COLUMN
                    && rect.y == y + 1 =>
            {
                Some(*rect)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no 8x8 head slot for {name:?}"));
    (head, (x, y))
}
mod hud;
mod menus;
mod settings;
mod i18n;
