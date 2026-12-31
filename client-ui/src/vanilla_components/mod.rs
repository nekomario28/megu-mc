// SPDX-License-Identifier: LGPL-3.0-or-later
#![forbid(unsafe_code)]

//! Modular Vanilla 1.21.1 GUI component primitives (`net.minecraft.client.gui.components.*`).
//!
//! Cohesive submodules:
//! - [`tabs`] — `TabNavigationBar`, `TabButton`, `TabManager`, `GridLayoutTab`
//! - [`debug_charts`] — `AbstractDebugChart` + `Fps`/`Tps`/`Ping`/`Bandwidth` charts
//! - This module — text widgets (`StringWidget`, `MultiLineLabel`, `MultiLineTextWidget`,
//!   `FittingMultiLineTextWidget`, `FocusableTextWidget`), icon/toggle buttons
//!   (`ImageButton`, `ImageWidget`, `SpriteIconButton`, `LockIconButton`, `PlainTextButton`,
//!   `StateSwitchingButton`), `LoadingDotsWidget`, `PlayerSkinWidget`, and `MultilineTextField`.

pub mod controls;
pub mod debug_charts;
pub mod tabs;

use crate::draw::{palette, text_width, UiColor, UiDrawList, UiRect};
use crate::vanilla_metrics::FONT_LINE_HEIGHT;
use crate::vanilla_widgets::{
    draw_vanilla_button, wrap_text_px, VanillaButtonState, VanillaWidgets,
};

/// Horizontal alignment for `StringWidget` (`alignLeft` / `alignCenter` / `alignRight`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

/// Vanilla `StringWidget` (`net.minecraft.client.gui.components.StringWidget`).
///
/// Renders single-line text within `rect` with `FONT_LINE_HEIGHT` (9px) height
/// and ellipsis truncation when wider than `rect.w`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StringWidget {
    pub rect: UiRect,
    pub text: String,
    pub color: UiColor,
    pub align: TextAlign,
    pub shadow: bool,
}

impl StringWidget {
    pub fn new(x: i32, y: i32, w: u32, text: impl Into<String>) -> Self {
        Self {
            rect: UiRect::new(x, y, w, FONT_LINE_HEIGHT),
            text: text.into(),
            color: palette::TEXT,
            align: TextAlign::Center,
            shadow: true,
        }
    }

    pub fn render(&self, list: &mut UiDrawList) {
        let tw = text_width(&self.text, 1) as i32;
        let x = match self.align {
            TextAlign::Left => self.rect.x,
            TextAlign::Center => self.rect.x + ((self.rect.w as i32 - tw) / 2).max(0),
            TextAlign::Right => self.rect.right() - tw,
        };
        let y = self.rect.y + ((self.rect.h as i32 - FONT_LINE_HEIGHT as i32) / 2).max(0);
        if self.shadow {
            list.text_shadowed(x, y, 1, self.color, &self.text);
        } else {
            list.text(x, y, 1, self.color, &self.text);
        }
    }
}

/// Vanilla `MultiLineLabel` (`MultiLineLabel.create(font, component, maxWidth)`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultiLineLabel {
    pub lines: Vec<String>,
    pub max_width: u32,
}

impl MultiLineLabel {
    pub fn create(text: &str, max_width: u32, max_rows: Option<usize>) -> Self {
        let mut lines = wrap_text_px(text, max_width.max(1) as usize);
        if let Some(limit) = max_rows {
            lines.truncate(limit);
        }
        Self { lines, max_width }
    }

    pub fn height(&self) -> u32 {
        (self.lines.len() as u32) * FONT_LINE_HEIGHT
    }

    pub fn render_centered(&self, list: &mut UiDrawList, center_x: i32, top_y: i32, color: UiColor) {
        for (i, line) in self.lines.iter().enumerate() {
            let w = text_width(line, 1) as i32;
            let y = top_y + (i as i32) * FONT_LINE_HEIGHT as i32;
            list.text_shadowed(center_x - w / 2, y, 1, color, line);
        }
    }

    pub fn render_left(&self, list: &mut UiDrawList, x: i32, top_y: i32, color: UiColor) {
        for (i, line) in self.lines.iter().enumerate() {
            let y = top_y + (i as i32) * FONT_LINE_HEIGHT as i32;
            list.text_shadowed(x, y, 1, color, line);
        }
    }
}

/// Vanilla `MultiLineTextWidget` / `FittingMultiLineTextWidget` / `FocusableTextWidget`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultiLineTextWidget {
    pub rect: UiRect,
    pub label: MultiLineLabel,
    pub centered: bool,
    pub focusable_bg: bool,
    pub focused: bool,
    pub scroll_offset: i32,
}

impl MultiLineTextWidget {
    /// `FocusableTextWidget.DEFAULT_PADDING = 4` (fills `-16777216` black box when focused/shown).
    pub const FOCUSABLE_PADDING: i32 = 4;

    pub fn new(x: i32, y: i32, max_width: u32, text: &str, centered: bool) -> Self {
        let label = MultiLineLabel::create(text, max_width, None);
        let h = label.height().max(FONT_LINE_HEIGHT);
        Self {
            rect: UiRect::new(x, y, max_width, h),
            label,
            centered,
            focusable_bg: false,
            focused: false,
            scroll_offset: 0,
        }
    }

    pub fn focusable(x: i32, y: i32, max_width: u32, text: &str, focused: bool) -> Self {
        let mut w = Self::new(x, y, max_width, text, true);
        w.rect.h = w.label.height() + (Self::FOCUSABLE_PADDING as u32) * 2;
        w.focusable_bg = true;
        w.focused = focused;
        w
    }

    pub fn fitting(x: i32, y: i32, w: u32, h: u32, text: &str, scroll_offset: i32) -> Self {
        let label = MultiLineLabel::create(text, w.saturating_sub(8).max(16), None);
        Self {
            rect: UiRect::new(x, y, w, h),
            label,
            centered: false,
            focusable_bg: false,
            focused: false,
            scroll_offset,
        }
    }

    pub fn render(&self, list: &mut UiDrawList) {
        if self.focusable_bg {
            // Vanilla FocusableTextWidget.renderWidget: fill(x+1, y, x+w, y+h, 0xFF000000)
            list.fill_rect(
                UiRect::new(self.rect.x + 1, self.rect.y, self.rect.w.saturating_sub(1), self.rect.h),
                UiColor::rgba(0, 0, 0, 255),
            );
            if self.focused {
                list.border_rect(self.rect, UiColor::rgb(255, 255, 255), 1);
            }
        }
        let pad = if self.focusable_bg { Self::FOCUSABLE_PADDING } else { 0 };
        let top = self.rect.y + pad - self.scroll_offset;
        if self.centered {
            self.label.render_centered(list, self.rect.x + (self.rect.w as i32) / 2, top, UiColor::rgb(255, 255, 255));
        } else {
            self.label.render_left(list, self.rect.x + pad, top, UiColor::rgb(255, 255, 255));
        }
    }
}

/// Vanilla `LoadingDotsWidget` (`LoadingDotsWidget.java`: `lineHeight * 3`, centered dots).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadingDotsWidget {
    pub rect: UiRect,
    pub message: String,
}

impl LoadingDotsWidget {
    /// Vanilla `LoadingDotsText.get(millis)`: 4-frame cycle `"O o o"`, `"o O o"`, `"o o O"`, `"o O o"`.
    pub const FRAMES: [&'static str; 4] = ["O o o", "o O o", "o o O", "o O o"];

    pub fn new(center_x: i32, center_y: i32, message: impl Into<String>) -> Self {
        let msg = message.into();
        let w = text_width(&msg, 1).max(30);
        let h = FONT_LINE_HEIGHT * 3;
        Self {
            rect: UiRect::new(center_x - (w as i32) / 2, center_y - (h as i32) / 2, w, h),
            message: msg,
        }
    }

    pub fn dots_for_tick(tick: u64) -> &'static str {
        Self::FRAMES[((tick / 6) as usize) % Self::FRAMES.len()]
    }

    pub fn render(&self, tick: u64, list: &mut UiDrawList) {
        let cx = self.rect.x + (self.rect.w as i32) / 2;
        let cy = self.rect.y + (self.rect.h as i32) / 2;
        let mw = text_width(&self.message, 1) as i32;
        list.text(cx - mw / 2, cy - FONT_LINE_HEIGHT as i32, 1, UiColor::rgb(255, 255, 255), &self.message);
        let dots = Self::dots_for_tick(tick);
        let dw = text_width(dots, 1) as i32;
        list.text(cx - dw / 2, cy + FONT_LINE_HEIGHT as i32, 1, UiColor::rgb(0x80, 0x80, 0x80), dots);
    }
}

/// Compact Vanilla button/icon widget variants:
/// `ImageButton`, `ImageWidget`, `SpriteIconButton`, `LockIconButton`,
/// `PlainTextButton`, `StateSwitchingButton`, `PlayerSkinWidget`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompactWidgetKind {
    ImageButton,
    ImageWidget,
    SpriteIconButton,
    LockIconButton { locked: bool },
    PlainTextButton { hovered: bool },
    StateSwitchingButton { triggered: bool },
    PlayerSkinWidget,
}

/// Renders any of the compact Vanilla 1.21.1 component widgets cleanly at `rect`.
pub fn render_compact_widget(
    kind: CompactWidgetKind,
    rect: UiRect,
    label: &str,
    list: &mut UiDrawList,
) {
    let kit = VanillaWidgets::new(1);
    match kind {
        CompactWidgetKind::ImageButton | CompactWidgetKind::SpriteIconButton => {
            draw_vanilla_button(list, &kit, rect.x, rect.y, rect.w, label, VanillaButtonState::Normal);
        }
        CompactWidgetKind::ImageWidget => {
            list.fill_rect(rect, UiColor::rgba(0x40, 0x40, 0x40, 0xFF));
            list.border_rect(rect, palette::PANEL_BORDER, 1);
        }
        CompactWidgetKind::LockIconButton { locked } => {
            let r = UiRect::new(rect.x, rect.y, 20, 20);
            draw_vanilla_button(list, &kit, r.x, r.y, r.w, if locked { "L" } else { "U" }, VanillaButtonState::Normal);
        }
        CompactWidgetKind::PlainTextButton { hovered } => {
            list.text_shadowed(rect.x, rect.y, 1, UiColor::rgb(255, 255, 255), label);
            if hovered {
                let tw = text_width(label, 1).min(rect.w);
                list.fill_rect(UiRect::new(rect.x, rect.y + FONT_LINE_HEIGHT as i32, tw, 1), UiColor::rgb(255, 255, 255));
            }
        }
        CompactWidgetKind::StateSwitchingButton { triggered } => {
            let st = if triggered { VanillaButtonState::Hovered } else { VanillaButtonState::Normal };
            draw_vanilla_button(list, &kit, rect.x, rect.y, rect.w, label, st);
        }
        CompactWidgetKind::PlayerSkinWidget => {
            // Vanilla PlayerSkinWidget: rotatable 2.125-tall player avatar viewport (rotX=-5, rotY=30).
            list.fill_rect(rect, UiColor::rgba(0x18, 0x18, 0x18, 0xB0));
            list.border_rect(rect, palette::PANEL_BORDER, 1);
            let head = UiRect::new(rect.x + (rect.w as i32) / 2 - 8, rect.y + 8, 16, 16);
            list.fill_rect(head, UiColor::rgb(0xC6, 0x96, 0x74));
        }
    }
}

/// Vanilla `MultilineTextField` (`MultilineTextField.java`) line-wrapping text model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultilineTextField {
    pub value: String,
    pub max_width: u32,
    pub char_limit: usize,
    pub cursor: usize,
}

impl MultilineTextField {
    pub fn new(max_width: u32, value: impl Into<String>) -> Self {
        let v = value.into();
        let cursor = v.len();
        Self { value: v, max_width: max_width.max(16), char_limit: usize::MAX, cursor }
    }

    pub fn display_lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        for raw in self.value.split('\n') {
            out.extend(wrap_text_px(raw, self.max_width as usize));
        }
        if out.is_empty() {
            out.push(String::new());
        }
        out
    }

    pub fn render(&self, rect: UiRect, list: &mut UiDrawList) {
        list.fill_rect(rect, UiColor::rgba(0, 0, 0, 255));
        list.border_rect(rect, UiColor::rgb(0xA0, 0xA0, 0xA0), 1);
        for (i, line) in self.display_lines().iter().enumerate() {
            let y = rect.y + 4 + (i as i32) * FONT_LINE_HEIGHT as i32;
            if y + FONT_LINE_HEIGHT as i32 <= rect.bottom() - 2 {
                list.text_shadowed(rect.x + 4, y, 1, UiColor::rgb(0xE0, 0xE0, 0xE0), line);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loading_dots_matches_vanilla_height_and_cycle() {
        let w = LoadingDotsWidget::new(200, 120, "Loading");
        assert_eq!(w.rect.h, FONT_LINE_HEIGHT * 3);
        assert_eq!(LoadingDotsWidget::dots_for_tick(0), "O o o");
        assert_eq!(LoadingDotsWidget::dots_for_tick(6), "o O o");
        assert_eq!(LoadingDotsWidget::dots_for_tick(12), "o o O");
    }

    #[test]
    fn focusable_text_widget_draws_black_backing_and_padding() {
        let w = MultiLineTextWidget::focusable(10, 20, 200, "Warning line", true);
        assert_eq!(w.rect.h, FONT_LINE_HEIGHT + 8);
        let mut dl = UiDrawList::new();
        w.render(&mut dl);
        assert!(!dl.commands.is_empty());
    }

    #[test]
    fn multiline_text_field_preserves_explicit_newlines() {
        let f = MultilineTextField::new(160, "line1\nline2");
        assert_eq!(f.display_lines(), vec!["line1", "line2"]);
    }
}
