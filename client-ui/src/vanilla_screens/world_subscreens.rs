// SPDX-License-Identifier: LGPL-3.0-or-later
#![forbid(unsafe_code)]

//! Vanilla 1.21.1 World Creation subscreens:
//! - `CreateFlatWorldScreen`
//! - `PresetFlatWorldScreen`
//! - `CreateBuffetWorldScreen`
//! - `EditGameRulesScreen`
//! - `ExperimentsScreen`

use crate::draw::{text_width, UiColor, UiDrawList, UiRect};
use crate::vanilla_screens::{header_footer_two_btns, render_transparent_background};
use crate::vanilla_widgets::{draw_vanilla_button, VanillaButtonState, VanillaWidgets};

/// Renders any of the 5 Vanilla 1.21.1 world creation subscreens with exact Vanilla bounds.
pub fn render_world_subscreen(
    key: &str,
    w: u32,
    h: u32,
    list: &mut UiDrawList,
) -> Option<Vec<(String, UiRect)>> {
    let kit = VanillaWidgets::new(1);
    let wi = w as i32;
    let hi = h as i32;

    match key {
        "create_flat_world" => {
            // CreateFlatWorldScreen.java:76-90
            render_transparent_background(w, h, list);
            let title = "Superflat Customization";
            let tw = text_width(title, 1) as i32;
            list.text_shadowed(wi / 2 - tw / 2, 8, 1, UiColor::rgb(255, 255, 255), title);
            let remove = UiRect::new(wi / 2 - 155, hi - 52, 150, 20);
            let presets = UiRect::new(wi / 2 + 5, hi - 52, 150, 20);
            let done = UiRect::new(wi / 2 - 155, hi - 28, 150, 20);
            let cancel = UiRect::new(wi / 2 + 5, hi - 28, 150, 20);
            draw_vanilla_button(list, &kit, remove.x, remove.y, remove.w, "Remove Layer", VanillaButtonState::Normal);
            draw_vanilla_button(list, &kit, presets.x, presets.y, presets.w, "Presets", VanillaButtonState::Normal);
            draw_vanilla_button(list, &kit, done.x, done.y, done.w, "Done", VanillaButtonState::Normal);
            draw_vanilla_button(list, &kit, cancel.x, cancel.y, cancel.w, "Cancel", VanillaButtonState::Normal);
            Some(vec![
                ("remove_layer".into(), remove),
                ("presets".into(), presets),
                ("done".into(), done),
                ("cancel".into(), cancel),
            ])
        }
        "preset_flat_world" => {
            // PresetFlatWorldScreen.java:166-185
            render_transparent_background(w, h, list);
            let title = "Select a Preset";
            let tw = text_width(title, 1) as i32;
            list.text_shadowed(wi / 2 - tw / 2, 8, 1, UiColor::rgb(255, 255, 255), title);
            let edit = UiRect::new(50, 40, w.saturating_sub(100), 20);
            let select = UiRect::new(wi / 2 - 155, hi - 28, 150, 20);
            let cancel = UiRect::new(wi / 2 + 5, hi - 28, 150, 20);
            list.fill_rect(edit, UiColor::rgba(0, 0, 0, 255));
            list.border_rect(edit, UiColor::rgb(0xA0, 0xA0, 0xA0), 1);
            draw_vanilla_button(list, &kit, select.x, select.y, select.w, "Use Preset", VanillaButtonState::Normal);
            draw_vanilla_button(list, &kit, cancel.x, cancel.y, cancel.w, "Cancel", VanillaButtonState::Normal);
            Some(vec![("preset_edit".into(), edit), ("select".into(), select), ("cancel".into(), cancel)])
        }
        "create_buffet_world" | "edit_game_rules" | "experiments" => {
            // HeaderAndFooterLayout + 2-button horizontal footer (Done / Cancel)
            render_transparent_background(w, h, list);
            let title = match key {
                "create_buffet_world" => "Single Biome World",
                "edit_game_rules" => "Edit Game Rules",
                _ => "Experiments",
            };
            let tw = text_width(title, 1) as i32;
            list.text_shadowed(wi / 2 - tw / 2, 12, 1, UiColor::rgb(255, 255, 255), title);
            let (done, cancel) = header_footer_two_btns(w, h);
            draw_vanilla_button(list, &kit, done.x, done.y, done.w, "Done", VanillaButtonState::Normal);
            draw_vanilla_button(list, &kit, cancel.x, cancel.y, cancel.w, "Cancel", VanillaButtonState::Normal);
            Some(vec![("done".into(), done), ("cancel".into(), cancel)])
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_subscreens_emit_exact_vanilla_footer_rects() {
        let mut dl = UiDrawList::new();
        let flat = render_world_subscreen("create_flat_world", 640, 360, &mut dl).unwrap();
        assert_eq!(flat.len(), 4);
        assert_eq!(flat[2].1, UiRect::new(165, 332, 150, 20));
        let exp = render_world_subscreen("experiments", 640, 360, &mut dl).unwrap();
        assert_eq!(exp[0].1, UiRect::new(166, 334, 150, 20));
        assert_eq!(exp[1].1, UiRect::new(324, 334, 150, 20));
    }
}
