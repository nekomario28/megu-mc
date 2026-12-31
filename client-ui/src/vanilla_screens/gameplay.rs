// SPDX-License-Identifier: LGPL-3.0-or-later
#![forbid(unsafe_code)]

//! Vanilla 1.21.1 gameplay overlays, toasts, and extra options subscreens:
//! - `GameModeSwitcherScreen` (`F3+F4`)
//! - `SpectatorGui`
//! - `ShareToLanScreen`
//! - `MinecartCommandBlockEditScreen`
//! - `AdvancementToast`, `RecipeToast`, `TutorialToast`
//! - `MouseSettingsScreen`, `FontOptionsScreen` (`OptionsSubScreen`)

use crate::draw::{palette, text_width, UiColor, UiDrawList, UiRect};
use crate::vanilla_screens::{header_footer_single_btn, render_transparent_background};
use crate::vanilla_widgets::{draw_vanilla_button, VanillaButtonState, VanillaWidgets};

/// Vanilla `GameModeSwitcherScreen` constants (`GameModeSwitcherScreen.java:32-36`).
pub const GMS_SLOT_AREA: u32 = 26;
pub const GMS_SLOT_PITCH: i32 = 31;
pub const GMS_ALL_SLOTS_WIDTH: i32 = 4 * 31 - 5; // 119

/// Vanilla `Toast` card dimensions (`Toast.java`: `160 × 32`).
pub const TOAST_WIDTH: u32 = 160;
pub const TOAST_HEIGHT: u32 = 32;

/// Renders Vanilla 1.21.1 `GameModeSwitcherScreen` (`F3+F4`) with `selected_idx` (`0..4`) highlighted.
pub fn render_game_mode_switcher_selected(
    w: u32,
    h: u32,
    selected_idx: usize,
    list: &mut UiDrawList,
) -> Vec<(String, UiRect)> {
    let wi = w as i32;
    let hi = h as i32;
    let start_x = wi / 2 - GMS_ALL_SLOTS_WIDTH / 2;
    let y = hi / 2 - 31;
    let names = [
        ("gm_creative", "Creative"),
        ("gm_survival", "Survival"),
        ("gm_adventure", "Adventure"),
        ("gm_spectator", "Spectator"),
    ];
    let sel = selected_idx.min(names.len() - 1);
    let mut out = Vec::with_capacity(4);
    for (i, (id, _)) in names.iter().enumerate() {
        let r = UiRect::new(start_x + (i as i32) * GMS_SLOT_PITCH, y, GMS_SLOT_AREA, GMS_SLOT_AREA);
        list.fill_rect(r, UiColor::rgba(0x20, 0x20, 0x20, 0xD0));
        list.border_rect(
            r,
            if i == sel { UiColor::rgb(255, 255, 255) } else { palette::PANEL_BORDER },
            1,
        );
        out.push(((*id).to_owned(), r));
    }
    let header = names[sel].1;
    let hw = text_width(header, 1) as i32;
    list.text_shadowed(wi / 2 - hw / 2, y - 14, 1, UiColor::rgb(255, 255, 255), header);
    let tip = "[ F4 ] Next";
    let tw = text_width(tip, 1) as i32;
    list.text_shadowed(wi / 2 - tw / 2, hi / 2 + 5, 1, UiColor::rgb(255, 255, 255), tip);
    out
}

/// Renders gameplay overlay/toast/options screens matching Vanilla 1.21.1 coordinates.
pub fn render_gameplay_surface(
    key: &str,
    w: u32,
    h: u32,
    list: &mut UiDrawList,
) -> Option<Vec<(String, UiRect)>> {
    let kit = VanillaWidgets::new(1);
    let wi = w as i32;
    let hi = h as i32;

    match key {
        "game_mode_switcher" => Some(render_game_mode_switcher_selected(w, h, 0, list)),
        "spectator_gui" => {
            // SpectatorGui.java:70-72 — hotbar `(w/2 - 91, h - 22, 182, 22)` + selection `(w/2 - 92, h - 23, 24, 23)`
            let bar = UiRect::new(wi / 2 - 91, hi - 22, 182, 22);
            let sel = UiRect::new(wi / 2 - 92, hi - 23, 24, 23);
            list.fill_rect(bar, UiColor::rgba(0x18, 0x18, 0x18, 0xCC));
            list.border_rect(sel, UiColor::rgb(255, 255, 255), 1);
            Some(vec![("spectator_hotbar".into(), bar), ("spectator_selection".into(), sel)])
        }
        "share_to_lan" => {
            // ShareToLanScreen.java:50-84
            render_transparent_background(w, h, list);
            let gm = UiRect::new(wi / 2 - 155, 100, 150, 20);
            let cmd = UiRect::new(wi / 2 + 5, 100, 150, 20);
            let port = UiRect::new(wi / 2 - 75, 160, 150, 20);
            let start = UiRect::new(wi / 2 - 155, hi - 28, 150, 20);
            let cancel = UiRect::new(wi / 2 + 5, hi - 28, 150, 20);
            draw_vanilla_button(list, &kit, gm.x, gm.y, gm.w, "Game Mode: Survival", VanillaButtonState::Normal);
            draw_vanilla_button(list, &kit, cmd.x, cmd.y, cmd.w, "Allow Commands: OFF", VanillaButtonState::Normal);
            list.fill_rect(port, UiColor::rgba(0, 0, 0, 255));
            list.border_rect(port, UiColor::rgb(0xA0, 0xA0, 0xA0), 1);
            draw_vanilla_button(list, &kit, start.x, start.y, start.w, "Start LAN World", VanillaButtonState::Normal);
            draw_vanilla_button(list, &kit, cancel.x, cancel.y, cancel.w, "Cancel", VanillaButtonState::Normal);
            Some(vec![
                ("game_mode".into(), gm),
                ("allow_commands".into(), cmd),
                ("port_edit".into(), port),
                ("start_lan".into(), start),
                ("cancel".into(), cancel),
            ])
        }
        "minecart_command_block" => {
            // AbstractCommandBlockEditScreen.java / MinecartCommandBlockEditScreen.java
            render_transparent_background(w, h, list);
            let edit = UiRect::new(wi / 2 - 150, 50, 300, 20);
            let done = UiRect::new(wi / 2 - 154, hi / 4 + 132, 150, 20);
            let cancel = UiRect::new(wi / 2 + 4, hi / 4 + 132, 150, 20);
            list.fill_rect(edit, UiColor::rgba(0, 0, 0, 255));
            list.border_rect(edit, UiColor::rgb(0xA0, 0xA0, 0xA0), 1);
            draw_vanilla_button(list, &kit, done.x, done.y, done.w, "Done", VanillaButtonState::Normal);
            draw_vanilla_button(list, &kit, cancel.x, cancel.y, cancel.w, "Cancel", VanillaButtonState::Normal);
            Some(vec![("command_edit".into(), edit), ("done".into(), done), ("cancel".into(), cancel)])
        }
        "toast_advancement" | "toast_recipe" | "toast_tutorial" => {
            let card = UiRect::new(wi - TOAST_WIDTH as i32, 0, TOAST_WIDTH, TOAST_HEIGHT);
            list.fill_rect(card, UiColor::rgba(0x28, 0x28, 0x28, 0xF0));
            list.border_rect(card, palette::PANEL_BORDER, 1);
            let title = match key {
                "toast_advancement" => "Advancement Made!",
                "toast_recipe" => "New Recipes Unlocked!",
                _ => "Move with W A S D",
            };
            list.text(card.x + 30, card.y + 7, 1, UiColor::rgb(0xFF, 0xFF, 0x00), title);
            let mut out = vec![("toast_card".into(), card)];
            if key == "toast_tutorial" {
                // TutorialToast.java:18-21,51-58 — progress bar `(3, 28, 154, 1)` inside toast
                let bar = UiRect::new(card.x + 3, card.y + 28, 154, 1);
                list.fill_rect(bar, UiColor::rgb(255, 255, 255));
                list.fill_rect(UiRect::new(bar.x, bar.y, 77, 1), UiColor::rgb(0x55, 0xFF, 0x55));
                out.push(("tutorial_progress".into(), bar));
            }
            Some(out)
        }
        "mouse_settings" | "font_options" => {
            // OptionsSubScreen: HeaderAndFooterLayout + Done (w/2-100, h-27, 200, 20)
            render_transparent_background(w, h, list);
            let title = if key == "mouse_settings" { "Mouse Settings" } else { "Font Settings" };
            let tw = text_width(title, 1) as i32;
            list.text_shadowed(wi / 2 - tw / 2, 12, 1, UiColor::rgb(255, 255, 255), title);
            let done = header_footer_single_btn(w, h);
            draw_vanilla_button(list, &kit, done.x, done.y, done.w, "Done", VanillaButtonState::Normal);
            Some(vec![("done".into(), done)])
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_mode_switcher_uses_vanilla_119px_all_slots_width() {
        let mut dl = UiDrawList::new();
        let ws = render_gameplay_surface("game_mode_switcher", 640, 360, &mut dl).unwrap();
        assert_eq!(ws.len(), 4);
        assert_eq!(ws[0].1, UiRect::new(320 - 59, 180 - 31, 26, 26));
        assert_eq!(ws[1].1.x - ws[0].1.x, 31);
    }

    #[test]
    fn share_to_lan_matches_vanilla_bounds() {
        let mut dl = UiDrawList::new();
        let ws = render_gameplay_surface("share_to_lan", 640, 360, &mut dl).unwrap();
        assert_eq!(ws[0].1, UiRect::new(165, 100, 150, 20));
        assert_eq!(ws[2].1, UiRect::new(245, 160, 150, 20));
        assert_eq!(ws[3].1, UiRect::new(165, 332, 150, 20));
    }
}
