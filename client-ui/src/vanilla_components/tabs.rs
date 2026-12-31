// SPDX-License-Identifier: LGPL-3.0-or-later
#![forbid(unsafe_code)]

//! Vanilla 1.21.1 Tab Navigation system:
//! `TabNavigationBar`, `TabButton`, `TabManager`, and `GridLayoutTab`
//! (`net.minecraft.client.gui.components.tabs.*` & `TabButton.java`).

use crate::draw::{palette, text_width, UiColor, UiDrawList, UiRect};
use crate::vanilla_metrics::FONT_LINE_HEIGHT;

/// Vanilla `TabNavigationBar` constants (`TabNavigationBar.java:37-40`).
pub const TAB_NAV_MAX_WIDTH: i32 = 400;
pub const TAB_NAV_HEIGHT: u32 = 24;
pub const TAB_NAV_MARGIN: i32 = 14;

/// Vanilla `TabButton` constants (`TabButton.java:24-28`).
pub const TAB_BUTTON_SELECTED_OFFSET: i32 = 3;
pub const TAB_BUTTON_UNDERLINE_HEIGHT: u32 = 1;
pub const TAB_BUTTON_UNDERLINE_MARGIN_X: i32 = 4;
pub const TAB_BUTTON_UNDERLINE_MARGIN_BOTTOM: i32 = 2;

/// Vanilla `Mth.roundToward(value, step)`: rounds `value` up to a multiple of `step`.
#[inline]
fn round_toward(value: i32, step: i32) -> i32 {
    if step <= 1 {
        return value;
    }
    ((value + step - 1) / step) * step
}

/// Vanilla `GridLayoutTab` (`GridLayoutTab.java`): named tab with aligned content area.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GridLayoutTab {
    pub id: String,
    pub title: String,
}

impl GridLayoutTab {
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self { id: id.into(), title: title.into() }
    }

    /// Vanilla `GridLayoutTab.doLayout`: `FrameLayout.alignInRectangle(layout, area, 0.5f, 1/6f)`.
    pub fn content_origin(&self, area: UiRect, content_w: u32, content_h: u32) -> (i32, i32) {
        let x = area.x + ((area.w as i32 - content_w as i32) as f32 * 0.5) as i32;
        let y = area.y + ((area.h as i32 - content_h as i32) as f32 * (1.0 / 6.0)) as i32;
        (x, y)
    }
}

/// Vanilla `TabManager` (`TabManager.java`): tracks active tab index & content rectangle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabManager {
    pub current_index: usize,
    pub tab_area: UiRect,
}

impl TabManager {
    pub fn new(tab_area: UiRect) -> Self {
        Self { current_index: 0, tab_area }
    }

    pub fn set_current(&mut self, index: usize, tab_count: usize) {
        if tab_count > 0 {
            self.current_index = index.min(tab_count - 1);
        }
    }
}

/// Single rendered `TabButton` rectangle computed by [`TabNavigationBar::layout_tabs`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabButton {
    pub id: String,
    pub title: String,
    pub rect: UiRect,
    pub selected: bool,
    pub focused: bool,
}

impl TabButton {
    /// Mirrors `TabButton.renderWidget` + `renderFocusUnderline` (`TabButton.java:39-68`).
    pub fn render(&self, list: &mut UiDrawList) {
        let face = if self.selected {
            palette::BUTTON_HOVER
        } else {
            palette::BUTTON
        };
        list.fill_rect(self.rect, face);
        list.border_rect(self.rect, palette::PANEL_BORDER, 1);

        let tw = text_width(&self.title, 1) as i32;
        let text_x = self.rect.x + ((self.rect.w as i32 - tw) / 2).max(2);
        let text_y = self.rect.y + ((self.rect.h as i32 - FONT_LINE_HEIGHT as i32) / 2)
            + if self.selected { 0 } else { TAB_BUTTON_SELECTED_OFFSET / 2 };
        let color = if self.selected { UiColor::rgb(255, 255, 255) } else { UiColor::rgb(0xA0, 0xA0, 0xA0) };
        list.text_shadowed(text_x, text_y, 1, color, &self.title);

        if self.selected {
            let uw = (text_width(&self.title, 1) as i32).min(self.rect.w as i32 - TAB_BUTTON_UNDERLINE_MARGIN_X).max(4);
            let ux = self.rect.x + (self.rect.w as i32 - uw) / 2;
            let uy = self.rect.bottom() - TAB_BUTTON_UNDERLINE_MARGIN_BOTTOM;
            list.fill_rect(
                UiRect::new(ux, uy, uw as u32, TAB_BUTTON_UNDERLINE_HEIGHT),
                color,
            );
        }
    }
}

/// Vanilla `TabNavigationBar` (`TabNavigationBar.java:144-153`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabNavigationBar {
    pub screen_width: u32,
    pub tabs: Vec<GridLayoutTab>,
    pub manager: TabManager,
}

impl TabNavigationBar {
    pub fn new(screen_width: u32, screen_height: u32, tabs: Vec<GridLayoutTab>) -> Self {
        let tab_area = UiRect::new(0, TAB_NAV_HEIGHT as i32, screen_width, screen_height.saturating_sub(TAB_NAV_HEIGHT + 36));
        Self { screen_width, tabs, manager: TabManager::new(tab_area) }
    }

    /// Vanilla `TabNavigationBar.arrangeElements`:
    /// `usable = min(400, width) - 28`, `tabW = roundToward(usable / n, 2)`,
    /// `barX = roundToward((width - tabW * n) / 2, 2)`, `barY = 0`, `h = 24`.
    pub fn layout_tabs(&self) -> (UiRect, Vec<TabButton>) {
        let n = self.tabs.len().max(1) as i32;
        let usable = (TAB_NAV_MAX_WIDTH.min(self.screen_width as i32) - TAB_NAV_MARGIN * 2).max(n * 2);
        let tab_w = round_toward(usable / n, 2).max(2);
        let total_w = tab_w * n;
        let start_x = round_toward(((self.screen_width as i32 - total_w) / 2).max(0), 2);
        let bar_rect = UiRect::new(start_x, 0, total_w as u32, TAB_NAV_HEIGHT);
        let buttons = self
            .tabs
            .iter()
            .enumerate()
            .map(|(i, tab)| TabButton {
                id: format!("tab_{}", tab.id),
                title: tab.title.clone(),
                rect: UiRect::new(start_x + (i as i32) * tab_w, 0, tab_w as u32, TAB_NAV_HEIGHT),
                selected: i == self.manager.current_index,
                focused: false,
            })
            .collect();
        (bar_rect, buttons)
    }

    pub fn render(&self, list: &mut UiDrawList) -> Vec<(String, UiRect)> {
        let (bar_rect, buttons) = self.layout_tabs();
        // Header separator lines flanking the tab bar (`TabNavigationBar.java:130-132`)
        let sep_y = bar_rect.bottom() - 2;
        if bar_rect.x > 0 {
            list.fill_rect(UiRect::new(0, sep_y, bar_rect.x as u32, 2), UiColor::rgba(0, 0, 0, 0xB0));
        }
        if bar_rect.right() < self.screen_width as i32 {
            list.fill_rect(
                UiRect::new(bar_rect.right(), sep_y, (self.screen_width as i32 - bar_rect.right()) as u32, 2),
                UiColor::rgba(0, 0, 0, 0xB0),
            );
        }
        let mut out = vec![("tab_navigation_bar".into(), bar_rect)];
        for btn in &buttons {
            btn.render(list);
            out.push((btn.id.clone(), btn.rect));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_navigation_bar_matches_vanilla_centered_24px_layout() {
        let nav = TabNavigationBar::new(
            640,
            360,
            vec![
                GridLayoutTab::new("game", "Game"),
                GridLayoutTab::new("world", "World"),
                GridLayoutTab::new("more", "More"),
            ],
        );
        let (bar, btns) = nav.layout_tabs();
        // usable = min(400, 640) - 28 = 372; tab_w = round_toward(372/3=124, 2) = 124
        assert_eq!(bar.h, 24);
        assert_eq!(bar.y, 0);
        assert_eq!(btns.len(), 3);
        assert_eq!(btns[0].rect.w, 124);
        assert_eq!(btns[1].rect.x, btns[0].rect.right());
        assert_eq!(btns[2].rect.x, btns[1].rect.right());
    }
}
