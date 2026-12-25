// SPDX-License-Identifier: LGPL-3.0-or-later
//! Japanese/locale rendering and tofu-glyph regressions.

use crate::state::{KeyBindsView, Screen, SettingsTab, UiLang};
use crate::draw::UiCommand;
use crate::qol_helpers::KeyBindings;
use super::*;

#[test]
fn ja_menu_labels_never_fall_back_to_english() {
    // English phrases a Japanese build shipped before they were
    // translated — the exact regression fingerprints.
    const KNOWN_LEAKS: &[&str] = &[
        "Master Volume",
        "Hostile Mobs",
        "Friendly Mobs",
        "Same-Sound",
        "Forward",
        "Swap Offhand",
        "Advancements",
        "Sort Inventory",
        "Fullscreen:",
        "Brightness:",
        "GUI Scale:",
        "Invert Y:",
        "Looking-at HUD",
        "Inventory Drag Controls",
        "Inventory sort",
        "Press any key",
    ];
    // Latin tokens that are legitimate on Japanese screens (brand,
    // units, feature names, and the few real English proper nouns).
    const ALLOWED_LATIN: &[&str] = &[
        "MINECRAFT",
        "MEGU",
        "EDITION",
        "ENHANCED",
        // Vanilla `TitleScreen.COPYRIGHT_TEXT` is an untranslated
        // literal in every locale.
        "Copyright",
        "Mojang",
        "not",
        "distribute",
        "Megu",
        "Minecraft",
        "Mod",
        "Mods",
        "Modrinth",
        "Recommended",
        "VSync",
        "FPS",
        "TPS",
        "MSPT",
        "BGM",
        "RAM",
        "GPU",
        "LOD",
        "GUI",
        "HUD",
        "LAN",
        "ID",
        "OK",
        "SHA",
        "ON",
        "OFF",
        "E2EE",
        "LGPL",
        "QoL",
        "later",
        "ms",
        "fps",
        "id",
        "v",
        "tick",
        "MiB",
        "GiB",
        "KiB",
        "c",
        "dB",
        // Locale autonyms render natively regardless of UI language.
        "English",
        "Deutsch",
        "Fran",
        "Espa",
        "Italiano",
        "Polski",
        "json",
        // Short key-name forms emitted by `format_key_label`.
        "Ctrl",
        "Super",
        "Esc",
        "BS",
        "Caps",
        "Ins",
        "Del",
        "Pg",
        "Enter",
        "LMB",
        "RMB",
        "MMB",
    ];
    let mut screens = vec![
        ("Title".to_string(), Screen::Title),
        ("AboutMegu".to_string(), Screen::AboutMegu),
        ("Pause".to_string(), Screen::Pause),
        ("ModSyncPrompt".to_string(), Screen::ModSyncPrompt),
    ];
    screens.extend(
        SettingsTab::ALL
            .into_iter()
            .map(|tab| (format!("Settings({tab:?})"), Screen::Settings(tab))),
    );
    for (name, screen) in screens {
        for (w, h) in [(1280u32, 720u32), (640u32, 360u32)] {
            let ui = menu_state(UiLang::Ja, screen);
            for text in rendered_texts(&ui, w, h) {
                for leak in KNOWN_LEAKS {
                    assert!(
                        !text.contains(leak),
                        "{name} {w}x{h} JA label fell back to {leak:?} in {text:?}"
                    );
                }
                // Generic fallback catch: no run of Latin letters
                // (a whole untranslated word) outside the allowlist.
                // SDL-style bound-key names (`KeyW`, `ShiftLeft`,
                // `F11`, `Space`) are host data, not chrome.
                fn key_name(word: &str) -> bool {
                    word.starts_with("Key")
                        || word.starts_with("Mouse")
                        || word.starts_with("Arrow")
                        || word.starts_with("Num")
                        || word.starts_with("Shift")
                        || word.starts_with("Control")
                        || word.starts_with("Alt")
                        || word.starts_with("Page")
                        || word.starts_with("F")
                            && word[1..].chars().all(|c| c.is_ascii_digit())
                        || matches!(
                            word,
                            "Space"
                                | "Slash"
                                | "Tab"
                                | "Backspace"
                                | "CapsLock"
                                | "Return"
                                | "Escape"
                                | "Grave"
                                | "Minus"
                                | "Equal"
                                | "Comma"
                                | "Period"
                                | "Semicolon"
                                | "Apostrophe"
                                | "Backslash"
                                | "Delete"
                                | "Insert"
                                | "Home"
                                | "End"
                        )
                }
                fn locale_word(word: &str) -> bool {
                    megu_core::i18n::ALL_BUILTIN_LOCALES.iter().any(|locale| {
                        locale
                            .native_name()
                            .split(|c: char| !c.is_ascii_alphabetic())
                            .any(|part| part == word)
                    })
                }
                for word in text
                    .split(|c: char| !c.is_ascii_alphabetic())
                    .filter(|s| s.len() >= 3 && !key_name(s) && !locale_word(s))
                {
                    assert!(
                        ALLOWED_LATIN
                            .iter()
                            .any(|allowed| word.contains(allowed) || allowed.contains(word)),
                        "{name} {w}x{h} JA label has untranslated word \
                         {word:?} in {text:?}"
                    );
                }
            }
        }
    }
    // While a rebinding capture is armed the focused key button itself
    // prompts in Japanese, never in English. The longer explanatory line
    // is below the vanilla bind grid and may require scrolling; the visible
    // capture affordance is the row label.
    let mut ui = menu_state(UiLang::Ja, Screen::Settings(SettingsTab::Controls));
    // Pin the scale the full Controls column fits without scrolling.
    ui.ui_scale = 2;
    ui.capturing_key_binding = Some(0);
    let texts = rendered_texts(&ui, 1280, 720);
    assert!(
        texts.iter().any(|t| t.contains("キーを押す")),
        "Controls capture button is not Japanese: {texts:?}"
    );
    assert!(
        !texts.iter().any(|t| t.contains("Press any key")),
        "Controls capture prompt leaked English: {texts:?}"
    );
}

#[test]
fn every_ja_screen_has_zero_tofu_glyphs() {
    use std::collections::BTreeSet;
    let mut uncovered: BTreeSet<char> = BTreeSet::new();
    let mut offenders: Vec<String> = Vec::new();
    for (name, screen) in menu_screens() {
        for (w, h) in [(1280u32, 720u32), (640u32, 360u32)] {
            let ui = menu_state(UiLang::Ja, screen);
            for text in rendered_texts(&ui, w, h) {
                if text.chars().any(|c| !crate::draw::glyph_is_covered(c)) {
                    uncovered
                        .extend(text.chars().filter(|c| !crate::draw::glyph_is_covered(*c)));
                    offenders.push(format!("{name} {w}x{h}: {text:?}"));
                }
            }
        }
    }
    assert!(
        uncovered.is_empty(),
        "JA tofu glyphs: {:?} (U+{:04X?}) — offenders: {:?}",
        uncovered,
        uncovered.iter().map(|c| *c as u32).collect::<Vec<_>>(),
        offenders
    );
}

// -------------------------------------------------------------------
// Vanilla 1.21.1 OptionsScreen grid + ChatSession popup pins.
// -------------------------------------------------------------------

#[test]
fn key_binds_list_ja_labels_are_fully_covered_by_the_font() {
    // Regression: a category header or reset caption in a glyph the
    // bitmap font lacks would ship as tofu on the Key Binds screen.
    let mut ui = menu_state(UiLang::Ja, Screen::Settings(SettingsTab::Controls));
    ui.keybinds = KeyBindings::vanilla_defaults();
    ui.register_mod_keybinds(&[jetpack_descriptor()]);
    ui.keybinds_view = KeyBindsView::Binds;
    let mut offenders: Vec<String> = Vec::new();
    for (w, h) in [(1280u32, 720u32), (640u32, 360u32)] {
        let _ = ui.render(w, h);
        ui.scroll_menu(10_000);
        let (draw, _) = layout_screen(&ui, w, h);
        for command in &draw.commands {
            if let UiCommand::Text { text, .. } = command {
                if text.chars().any(|c| !crate::draw::glyph_is_covered(c)) {
                    offenders.push(format!("{w}x{h}: {text:?}"));
                }
            }
        }
    }
    assert!(offenders.is_empty(), "JA tofu on Key Binds: {offenders:?}");
}

#[test]
fn advancements_screen_ja_has_zero_tofu_glyphs() {
    let mut ui = menu_state(UiLang::Ja, Screen::Advancements);
    for tab in crate::state::AdvancementTab::ALL {
        ui.advancements.set_tab(tab);
        let (draw, _) = layout_screen(&ui, 1280, 720);
        for command in &draw.commands {
            if let UiCommand::Text { text, .. } = command {
                assert!(
                    text.chars().all(crate::draw::glyph_is_covered),
                    "JA tofu on Advancements tab {tab:?}: {text:?}"
                );
            }
        }
    }
}

/// The actionbar is the caller that overflows visibly: both its centred
/// rect (`cx - width / 2`) and the occupancy rectangle mirrors use the
/// *unclamped* measured width, so an over-budget line reports a box that
/// starts left of the viewport and ends past its right edge — which then
/// mis-drives the subtitle lift and the chat-scrollback width.
#[test]
fn japanese_actionbar_occupancy_stays_inside_the_viewport() {
    let mut ui = menu_state(UiLang::Ja, Screen::InGameHud);
    let w = 320u32;
    let h = 240u32;
    ui.hud.actionbar = "あいうえおかきくけこさしすせそたちつてとなにぬねの".repeat(4);
    let mut rects = Vec::new();
    hud_occupied_rects_into(&ui, w, h, &mut rects);
    let band_y = (h as i32) - ACTIONBAR_Y_FROM_BOTTOM;
    let row = rects
        .iter()
        .copied()
        .filter(|r| r.y == band_y)
        .max_by_key(|r| r.w);
    let Some(r) = row else {
        panic!("actionbar occupancy row missing for a {w}x{h} viewport");
    };
    assert!(r.x >= 0, "actionbar starts off-screen at x = {}", r.x);
    assert!(
        r.right() <= w as i32,
        "actionbar occupancy {} overflows the {} px viewport",
        r.right(),
        w
    );
    assert!(
        r.w <= w - 8,
        "actionbar box {} overruns its own cell budget",
        r.w
    );
}

// -------------------------------------------------------------------
// Tab player list: 8x8 heads, team columns, 20-row wrapping
// -------------------------------------------------------------------
