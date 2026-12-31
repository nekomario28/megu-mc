// SPDX-License-Identifier: LGPL-3.0-or-later
#![forbid(unsafe_code)]

//! Unified declarative Vanilla 1.21.1 dialog, progress, warning, and online screen engine.
//!
//! Eliminates code duplication across all 28 Vanilla status, alert, confirmation,
//! warning (`WarningScreen`), social, reporting, onboarding, and attribution screens
//! by composing shared layout templates directly over [`crate::vanilla_components`] and
//! [`crate::vanilla_widgets`].

use crate::draw::{palette, text_width, UiColor, UiDrawList, UiRect};
use crate::vanilla_components::{LoadingDotsWidget, MultiLineTextWidget, StringWidget};
use crate::vanilla_screens::{
    header_footer_single_btn, header_footer_two_btns, render_transparent_background,
};
use crate::vanilla_widgets::{draw_vanilla_button, VanillaButtonState, VanillaWidgets};

/// Renders any of the 28 declarative Vanilla 1.21.1 dialog/progress/online screens.
pub fn render_dialog_screen(
    key: &str,
    w: u32,
    h: u32,
    tick: u64,
    list: &mut UiDrawList,
) -> Option<Vec<(String, UiRect)>> {
    let kit = VanillaWidgets::new(1);
    let wi = w as i32;
    let hi = h as i32;

    match key {
        // --- Status & Progress (7) ---
        "connect" => {
            render_transparent_background(w, h, list);
            draw_centered_title(list, wi, hi / 2 - 50, "Connecting to the server...");
            let cancel = UiRect::new(wi / 2 - 100, hi / 4 + 132, 200, 20);
            draw_vanilla_button(list, &kit, cancel.x, cancel.y, cancel.w, "Cancel", VanillaButtonState::Normal);
            Some(vec![("cancel".into(), cancel)])
        }
        "receiving_level" => {
            render_transparent_background(w, h, list);
            let sw = StringWidget::new(wi / 2 - 100, hi / 2 - 50, 200, "Loading terrain...");
            sw.render(list);
            Some(vec![("status_text".into(), sw.rect)])
        }
        "level_loading" => {
            render_transparent_background(w, h, list);
            let grid = UiRect::new(wi / 2 - 30, hi / 2 - 30, 60, 60);
            list.fill_rect(grid, UiColor::rgba(0x18, 0x18, 0x18, 0xFF));
            list.border_rect(grid, palette::PANEL_BORDER, 1);
            draw_centered_title(list, wi, hi / 2 - 50, "0%");
            Some(vec![("chunk_progress_map".into(), grid)])
        }
        "progress" => {
            render_transparent_background(w, h, list);
            let header = StringWidget::new(wi / 2 - 100, 70, 200, "Saving world");
            header.render(list);
            draw_centered_title(list, wi, 90, "0%");
            Some(vec![("progress_header".into(), header.rect)])
        }
        "generic_message" => {
            render_transparent_background(w, h, list);
            let sw = StringWidget::new(wi / 2 - 100, hi / 2 - 4, 200, "Saving level");
            sw.render(list);
            Some(vec![("message_text".into(), sw.rect)])
        }
        "generic_waiting" => {
            render_transparent_background(w, h, list);
            draw_centered_title(list, wi, 80, "Waiting...");
            LoadingDotsWidget::new(wi / 2, 120, "").render(tick, list);
            let y = 140.min(hi - 40);
            let cancel = UiRect::new((wi - 150) / 2, y, 150, 20);
            draw_vanilla_button(list, &kit, cancel.x, cancel.y, cancel.w, "Cancel", VanillaButtonState::Normal);
            Some(vec![("cancel".into(), cancel)])
        }
        "server_reconfig" => {
            render_transparent_background(w, h, list);
            draw_centered_title(list, wi, hi / 2 - 24, "Reconfiguring...");
            let disc = UiRect::new((wi - 150) / 2, hi / 2 + 20, 150, 20);
            draw_vanilla_button(list, &kit, disc.x, disc.y, disc.w, "Disconnect", VanillaButtonState::Normal);
            Some(vec![("disconnect".into(), disc)])
        }

        // --- Alert / Confirm / Warning / Popup (11) ---
        "alert" => {
            render_transparent_background(w, h, list);
            draw_centered_title(list, wi, 70, "Alert");
            let y = 120.clamp(hi / 6 + 96, hi - 24);
            let ok = UiRect::new((wi - 150) / 2, y, 150, 20);
            draw_vanilla_button(list, &kit, ok.x, ok.y, ok.w, "Proceed", VanillaButtonState::Normal);
            Some(vec![("ok".into(), ok)])
        }
        "error" => {
            render_transparent_background(w, h, list);
            draw_centered_title(list, wi, 90, "Error");
            let cancel = UiRect::new(wi / 2 - 100, 140, 200, 20);
            draw_vanilla_button(list, &kit, cancel.x, cancel.y, cancel.w, "Cancel", VanillaButtonState::Normal);
            Some(vec![("cancel".into(), cancel)])
        }
        "out_of_memory" => {
            render_transparent_background(w, h, list);
            draw_centered_title(list, wi, 12, "Out of Memory!");
            MultiLineTextWidget::focusable(wi / 2 - 150, 48, 300, "Minecraft has run out of memory.", false).render(list);
            let (to_title, quit) = header_footer_two_btns(w, h);
            draw_vanilla_button(list, &kit, to_title.x, to_title.y, to_title.w, "Back to Title Screen", VanillaButtonState::Normal);
            draw_vanilla_button(list, &kit, quit.x, quit.y, quit.w, "Quit Game", VanillaButtonState::Normal);
            Some(vec![("to_title".into(), to_title), ("quit".into(), quit)])
        }
        "backup_confirm" => {
            render_transparent_background(w, h, list);
            draw_centered_title(list, wi, 50, "Do you really want to load this world?");
            let erase = UiRect::new(wi / 2 - 75, 96, 150, 20);
            let confirm = UiRect::new(wi / 2 - 155, 124, 150, 20);
            let skip = UiRect::new(wi / 2 + 5, 124, 150, 20);
            let cancel = UiRect::new(wi / 2 - 75, 148, 150, 20);
            draw_vanilla_button(list, &kit, erase.x, erase.y, erase.w, "Erase cached data", VanillaButtonState::Normal);
            draw_vanilla_button(list, &kit, confirm.x, confirm.y, confirm.w, "Backup and Load", VanillaButtonState::Normal);
            draw_vanilla_button(list, &kit, skip.x, skip.y, skip.w, "I know what I'm doing!", VanillaButtonState::Normal);
            draw_vanilla_button(list, &kit, cancel.x, cancel.y, cancel.w, "Cancel", VanillaButtonState::Normal);
            Some(vec![
                ("erase_cache".into(), erase),
                ("backup_join".into(), confirm),
                ("skip_backup".into(), skip),
                ("cancel".into(), cancel),
            ])
        }
        "confirm_experimental" => {
            render_transparent_background(w, h, list);
            draw_centered_title(list, wi, 12, "Experimental World Settings");
            let (proceed, back) = header_footer_two_btns(w, h);
            draw_vanilla_button(list, &kit, proceed.x, proceed.y, proceed.w, "Proceed", VanillaButtonState::Normal);
            draw_vanilla_button(list, &kit, back.x, back.y, back.w, "Back", VanillaButtonState::Normal);
            Some(vec![("proceed".into(), proceed), ("back".into(), back)])
        }
        "datapack_load_failure" => {
            render_transparent_background(w, h, list);
            draw_centered_title(list, wi, 70, "Errors in currently selected data packs");
            let safe = UiRect::new(wi / 2 - 155, hi / 6 + 96, 150, 20);
            let back = UiRect::new(wi / 2 + 5, hi / 6 + 96, 150, 20);
            draw_vanilla_button(list, &kit, safe.x, safe.y, safe.w, "Safe Mode", VanillaButtonState::Normal);
            draw_vanilla_button(list, &kit, back.x, back.y, back.w, "Back to Title Screen", VanillaButtonState::Normal);
            Some(vec![("safe_mode".into(), safe), ("back".into(), back)])
        }
        "optimize_world" => {
            render_transparent_background(w, h, list);
            draw_centered_title(list, wi, 20, "Upgrading World");
            let cancel = UiRect::new(wi / 2 - 100, hi / 4 + 150, 200, 20);
            draw_vanilla_button(list, &kit, cancel.x, cancel.y, cancel.w, "Cancel", VanillaButtonState::Normal);
            Some(vec![("cancel".into(), cancel)])
        }
        "recover_world_data" | "notice_with_link" => {
            render_transparent_background(w, h, list);
            let (t, l1, l2, id1, id2) = if key == "recover_world_data" {
                ("World Data Recovery", "Bugtracker", "Restore Backup", "bugtracker", "restore")
            } else {
                ("Notice", "Open in Browser", "Copy Link", "open_browser", "copy_link")
            };
            draw_centered_title(list, wi, hi / 2 - 48, t);
            let b1 = UiRect::new(wi / 2 - 154, hi / 2 + 20, 150, 20);
            let b2 = UiRect::new(wi / 2 + 4, hi / 2 + 20, 150, 20);
            let back = UiRect::new(wi / 2 - 60, hi / 2 + 48, 120, 20);
            draw_vanilla_button(list, &kit, b1.x, b1.y, b1.w, l1, VanillaButtonState::Normal);
            draw_vanilla_button(list, &kit, b2.x, b2.y, b2.w, l2, VanillaButtonState::Normal);
            draw_vanilla_button(list, &kit, back.x, back.y, back.w, "Back", VanillaButtonState::Normal);
            Some(vec![(id1.into(), b1), (id2.into(), b2), ("back".into(), back)])
        }
        "unsupported_graphics" => {
            render_transparent_background(w, h, list);
            draw_centered_title(list, wi, hi / 2 - 40, "Unsupported Graphics Device");
            let cont = UiRect::new(wi / 2 - 100, hi / 2 + 30, 200, 20);
            draw_vanilla_button(list, &kit, cont.x, cont.y, cont.w, "Continue", VanillaButtonState::Normal);
            Some(vec![("continue".into(), cont)])
        }
        "popup" => {
            // PopupScreen.java:30-35,79-80 — POPUP_DEFAULT_WIDTH = 250, BUTTON_SPACING = 6
            render_transparent_background(w, h, list);
            let card = UiRect::new(wi / 2 - 125, hi / 2 - 60, 250, 120);
            list.fill_rect(card, UiColor::rgba(0x18, 0x18, 0x18, 0xF0));
            list.border_rect(card, palette::PANEL_BORDER, 1);
            let ok = UiRect::new(wi / 2 - 121, hi / 2 + 32, 118, 20);
            let cancel = UiRect::new(wi / 2 + 3, hi / 2 + 32, 118, 20);
            draw_vanilla_button(list, &kit, ok.x, ok.y, ok.w, "OK", VanillaButtonState::Normal);
            draw_vanilla_button(list, &kit, cancel.x, cancel.y, cancel.w, "Cancel", VanillaButtonState::Normal);
            Some(vec![("popup_card".into(), card), ("ok".into(), ok), ("cancel".into(), cancel)])
        }

        // --- Online / Social / Reporting / Onboarding / Credits (10) ---
        "credits_and_attribution" => {
            render_transparent_background(w, h, list);
            draw_centered_title(list, wi, 12, "Credits & Attribution");
            let c1 = UiRect::new(wi / 2 - 105, 60, 210, 20);
            let c2 = UiRect::new(wi / 2 - 105, 88, 210, 20);
            let c3 = UiRect::new(wi / 2 - 105, 116, 210, 20);
            let done = header_footer_single_btn(w, h);
            draw_vanilla_button(list, &kit, c1.x, c1.y, c1.w, "Credits", VanillaButtonState::Normal);
            draw_vanilla_button(list, &kit, c2.x, c2.y, c2.w, "Attribution", VanillaButtonState::Normal);
            draw_vanilla_button(list, &kit, c3.x, c3.y, c3.w, "Licenses", VanillaButtonState::Normal);
            draw_vanilla_button(list, &kit, done.x, done.y, done.w, "Done", VanillaButtonState::Normal);
            Some(vec![
                ("credits".into(), c1),
                ("attribution".into(), c2),
                ("licenses".into(), c3),
                ("done".into(), done),
            ])
        }
        "server_links" | "accessibility_onboarding" => {
            render_transparent_background(w, h, list);
            let (title, id, lbl) = if key == "server_links" {
                ("Server Links", "back", "Back")
            } else {
                ("Accessibility Onboarding", "continue", "Continue")
            };
            draw_centered_title(list, wi, 12, title);
            let btn = header_footer_single_btn(w, h);
            draw_vanilla_button(list, &kit, btn.x, btn.y, btn.w, lbl, VanillaButtonState::Normal);
            Some(vec![(id.into(), btn)])
        }
        "social_interactions" => {
            // SocialInteractionsScreen.java:54,113,133 — IMAGE_WIDTH=238, searchBox=(marginX+28, 74, 200, 15)
            render_transparent_background(w, h, list);
            draw_centered_title(list, wi, 12, "Social Interactions");
            let margin_x = (wi - 238) / 2;
            let search = UiRect::new(margin_x + 28, 74, 200, 15);
            let done = header_footer_single_btn(w, h);
            list.fill_rect(search, UiColor::rgba(0, 0, 0, 255));
            list.border_rect(search, UiColor::rgb(0xA0, 0xA0, 0xA0), 1);
            draw_vanilla_button(list, &kit, done.x, done.y, done.w, "Done", VanillaButtonState::Normal);
            Some(vec![("search_box".into(), search), ("done".into(), done)])
        }
        "chat_selection" => {
            // ChatSelectionScreen.java:72-76
            render_transparent_background(w, h, list);
            draw_centered_title(list, wi, 10, "Select Chat Messages to Report");
            let back = UiRect::new(wi / 2 - 155, hi - 32, 150, 20);
            let done = UiRect::new(wi / 2 + 5, hi - 32, 150, 20);
            draw_vanilla_button(list, &kit, back.x, back.y, back.w, "Back", VanillaButtonState::Normal);
            draw_vanilla_button(list, &kit, done.x, done.y, done.w, "Done", VanillaButtonState::Normal);
            Some(vec![("back".into(), back), ("done".into(), done)])
        }
        "report_player" => {
            render_transparent_background(w, h, list);
            draw_centered_title(list, wi, hi / 2 - 64, "Report Player");
            let b1 = UiRect::new(wi / 2 - 75, hi / 2 - 36, 150, 20);
            let b2 = UiRect::new(wi / 2 - 75, hi / 2 - 10, 150, 20);
            let b3 = UiRect::new(wi / 2 - 75, hi / 2 + 16, 150, 20);
            let cancel = UiRect::new(wi / 2 - 75, hi / 2 + 48, 150, 20);
            draw_vanilla_button(list, &kit, b1.x, b1.y, b1.w, "Report Chat", VanillaButtonState::Normal);
            draw_vanilla_button(list, &kit, b2.x, b2.y, b2.w, "Report Skin", VanillaButtonState::Normal);
            draw_vanilla_button(list, &kit, b3.x, b3.y, b3.w, "Report Name", VanillaButtonState::Normal);
            draw_vanilla_button(list, &kit, cancel.x, cancel.y, cancel.w, "Cancel", VanillaButtonState::Normal);
            Some(vec![
                ("report_chat".into(), b1),
                ("report_skin".into(), b2),
                ("report_name".into(), b3),
                ("cancel".into(), cancel),
            ])
        }
        "report_reason_selection" => {
            render_transparent_background(w, h, list);
            draw_centered_title(list, wi, 12, "Select Report Category");
            let (back, done) = header_footer_two_btns(w, h);
            draw_vanilla_button(list, &kit, back.x, back.y, back.w, "Back", VanillaButtonState::Normal);
            draw_vanilla_button(list, &kit, done.x, done.y, done.w, "Done", VanillaButtonState::Normal);
            Some(vec![("back".into(), back), ("done".into(), done)])
        }
        "safety" | "discard_report_warning" => {
            // WarningScreen.java:54 + SafetyScreen / DiscardReportWarningScreen
            render_transparent_background(w, h, list);
            let title = if key == "safety" {
                "Caution: Third-Party Online Play"
            } else {
                "Discard Report?"
            };
            draw_centered_title(list, wi, hi / 2 - 56, title);
            let check = UiRect::new(wi / 2 - 75, hi / 2 + 4, 150, 20);
            let (proceed, back) = header_footer_two_btns(w, h);
            draw_vanilla_button(list, &kit, check.x, check.y, check.w, "Do not show again", VanillaButtonState::Normal);
            draw_vanilla_button(list, &kit, proceed.x, proceed.y, proceed.w, "Proceed", VanillaButtonState::Normal);
            draw_vanilla_button(list, &kit, back.x, back.y, back.w, "Back", VanillaButtonState::Normal);
            Some(vec![("stop_showing".into(), check), ("proceed".into(), proceed), ("back".into(), back)])
        }
        "demo_intro" => {
            // DemoIntroScreen.java:29-36 — `(w/2 - 116, h/2 + 46, 114, 20)` & `(w/2 + 2, h/2 + 46, 114, 20)`
            render_transparent_background(w, h, list);
            let buy = UiRect::new(wi / 2 - 116, hi / 2 + 46, 114, 20);
            let later = UiRect::new(wi / 2 + 2, hi / 2 + 46, 114, 20);
            draw_vanilla_button(list, &kit, buy.x, buy.y, buy.w, "Purchase Now!", VanillaButtonState::Normal);
            draw_vanilla_button(list, &kit, later.x, later.y, later.w, "Continue Playing!", VanillaButtonState::Normal);
            Some(vec![("buy".into(), buy), ("later".into(), later)])
        }
        _ => None,
    }
}

fn draw_centered_title(list: &mut UiDrawList, screen_w: i32, y: i32, title: &str) {
    let tw = text_width(title, 1) as i32;
    list.text_shadowed(screen_w / 2 - tw / 2, y, 1, UiColor::rgb(255, 255, 255), title);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_28_declarative_dialogs_render_non_empty_draw_lists() {
        let keys = [
            "connect", "receiving_level", "level_loading", "progress", "generic_message",
            "generic_waiting", "server_reconfig", "alert", "error", "out_of_memory",
            "backup_confirm", "confirm_experimental", "datapack_load_failure", "optimize_world",
            "recover_world_data", "notice_with_link", "unsupported_graphics", "popup",
            "credits_and_attribution", "server_links", "social_interactions", "chat_selection",
            "report_player", "report_reason_selection", "discard_report_warning", "safety",
            "accessibility_onboarding", "demo_intro",
        ];
        assert_eq!(keys.len(), 28);
        for k in keys {
            let mut dl = UiDrawList::new();
            let ws = render_dialog_screen(k, 640, 360, 12, &mut dl).expect(k);
            assert!(!ws.is_empty(), "{k} emitted no widgets");
            assert!(!dl.commands.is_empty(), "{k} emitted no draw commands");
        }
    }
}
