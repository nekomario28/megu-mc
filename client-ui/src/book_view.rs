// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla `BookViewScreen` — the screen a lectern opens (menu 17).
//!
//! Vanilla's `LecternScreen` is *not* an `AbstractContainerScreen`: it
//! extends `BookViewScreen` and only mixes in `MenuAccess<LecternMenu>` so the
//! server can sync the book. There is no container panel, no slot and no
//! title bar — the screen blits `textures/gui/book.png`'s 192×192 page frame
//! at `((width - 192) / 2, 2)`, wraps the current page's text at 114 px inside
//! it, and paints the two `widget/page_*` arrows at `(bookX + 43, 159)` and
//! `(bookX + 116, 159)`.
//!
//! The jar has no `container/lectern.png`; the pre-fix Megu screen invented a
//! 120×96 container schema for this menu. This module owns the page view, and
//! [`crate::container_screen::ContainerScreenState`] owns the menu the server
//! opened into it (the `MenuAccess` half).
//!
//! The visible page is the menu's `DATA_PAGE` (`LecternMenu`), not local
//! state: `LecternScreen.pageBack/pageForward` send `container_button_click`
//! ids `1`/`2` and the server answers with the new page, which is what
//! [`BookView::page`] reproduces from `ContainerScreenState::property(0)`.

use crate::draw::{
    gui_sprite_ids, gui_texture_ids, palette, split_lines, text_width, GuiSpriteAtlas, UiDrawList,
    UiRect,
};
use crate::state::UiLang;
use crate::vanilla_metrics as vm;

/// `LecternMenu`'s page-back button id (`LecternScreen.pageBack`).
pub const BOOK_BUTTON_PAGE_BACK: i32 = 1;
/// `LecternMenu`'s page-forward button id (`LecternScreen.pageForward`).
pub const BOOK_BUTTON_PAGE_FORWARD: i32 = 2;
/// `LecternMenu.DATA_PAGE` — the synchronized page property.
pub const BOOK_PAGE_PROPERTY: i16 = 0;

/// `BookViewScreen.BookAccess`: the page list of the book sitting on the
/// lectern. Empty when the slot holds no readable book.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BookView {
    pages: Vec<String>,
}

/// Everything one `BookViewScreen` paint reads: the page frame the container
/// screen publishes, the viewport in GUI units, the menu's synchronized page,
/// the pointer for the arrow hover states, the UI language and the atlas that
/// owns `book.png`.
#[derive(Clone, Copy, Debug)]
pub struct BookViewPaint<'a> {
    /// The 192×192 page frame, `((width - 192) / 2, 2)` at this screen's size.
    pub frame: UiRect,
    /// `(width, height)` in GUI units — the transparent backdrop's extent.
    pub viewport: (i32, i32),
    /// `LecternMenu.DATA_PAGE`, already clamped by [`BookView::page`].
    pub page: usize,
    pub pointer: Option<(i32, i32)>,
    pub lang: UiLang,
    pub atlas: Option<&'a GuiSpriteAtlas>,
}

impl BookView {
    pub fn new() -> Self {
        Self::default()
    }

    /// Install the decoded page list (`WrittenBookContent`/`WritableBookContent`).
    pub fn set_pages(&mut self, pages: Vec<String>) {
        self.pages = pages;
    }

    pub fn pages(&self) -> &[String] {
        &self.pages
    }

    /// `BookViewScreen.getNumPages`.
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// `BookViewScreen.setPage`'s clamp of the menu's requested page.
    ///
    /// `Mth.clamp(i, 0, getNumPages() - 1)` with an empty book lands on page
    /// `0`, so an unreadable book still paints an empty page frame instead of
    /// disappearing.
    pub fn page(&self, requested: i32) -> usize {
        let last = self.pages.len().saturating_sub(1);
        (requested.max(0) as usize).min(last)
    }

    /// `book.pageIndicator`: `"Page <n> of <pages>"`, with the page count
    /// floored at one exactly as vanilla does (`Math.max(getNumPages(), 1)`).
    pub fn page_indicator(&self, page: usize, lang: UiLang) -> String {
        let pages = self.pages.len().max(1);
        match lang {
            UiLang::Ja => format!("ページ {} / {}", page + 1, pages),
            UiLang::En => format!("Page {} of {}", page + 1, pages),
        }
    }

    /// One `PageButton`'s rect from its in-frame x offset (`bookX + offset`).
    pub fn button_rect(frame: UiRect, offset_x: i32) -> UiRect {
        UiRect::new(
            frame.x + offset_x,
            frame.y + vm::PAGE_BUTTON_Y,
            vm::PAGE_BUTTON.0 as u32,
            vm::PAGE_BUTTON.1 as u32,
        )
    }

    /// Backward arrow rect (`bookX + 43, 159`).
    pub fn backward_rect(frame: UiRect) -> UiRect {
        Self::button_rect(frame, vm::PAGE_BACKWARD_X)
    }

    /// Forward arrow rect (`bookX + 116, 159`).
    pub fn forward_rect(frame: UiRect) -> UiRect {
        Self::button_rect(frame, vm::PAGE_FORWARD_X)
    }

    /// Paint the screen in GUI units with `paint.frame` as the page frame — the
    /// rect [`crate::container_screen::ContainerScreenState::panel_rect`]
    /// publishes for this screen.
    ///
    /// Order matches `Screen.render` → `BookViewScreen.render`: the
    /// transparent backdrop, the page sheet, the page buttons, then the page
    /// text and the indicator on top.
    pub fn render(&self, paint: BookViewPaint<'_>, out: &mut UiDrawList) {
        let BookViewPaint {
            frame,
            viewport,
            page,
            pointer,
            lang,
            atlas,
        } = paint;
        let (viewport_w, viewport_h) = viewport;
        if viewport_w <= 0 || viewport_h <= 0 {
            return;
        }
        // `Screen.renderTransparentBackground`.
        out.fill_rect(
            UiRect::new(0, 0, viewport_w as u32, viewport_h as u32),
            palette::BACKGROUND_BOTTOM,
        );
        match atlas.and_then(|atlas| atlas.named_sprite(gui_texture_ids::BOOK)) {
            Some(sheet) => out.texture_uv(frame, sheet),
            // The page frame is what makes the text readable; a vector frame
            // keeps the page legible when the host has no `book.png` instead
            // of painting the page text straight onto the world.
            None => {
                out.fill_rect(frame, palette::PANEL);
                out.border_rect(frame, palette::PANEL_BORDER, 1);
            }
        }
        let backward = Self::backward_rect(frame);
        let forward = Self::forward_rect(frame);
        Self::draw_page_button(
            atlas,
            out,
            backward,
            false,
            pointer.is_some_and(|(x, y)| backward.contains(x, y)),
        );
        Self::draw_page_button(
            atlas,
            out,
            forward,
            true,
            pointer.is_some_and(|(x, y)| forward.contains(x, y)),
        );

        let indicator = self.page_indicator(page, lang);
        out.text(
            frame.x + vm::BOOK_PAGE
                - vm::BOOK_INDICATOR_RIGHT_INSET
                - text_width(&indicator, 1) as i32,
            frame.y + vm::BOOK_INDICATOR_Y,
            1,
            palette::BOOK_INK,
            indicator,
        );
        let Some(text) = self.pages.get(page) else {
            return;
        };
        let rows = split_lines(text, vm::BOOK_TEXT_WIDTH as usize);
        let pitch = crate::draw::line_height() as i32;
        let budget = (vm::BOOK_TEXT_HEIGHT / pitch.max(1)).max(0) as usize;
        for (index, row) in rows.iter().take(budget).enumerate() {
            out.text(
                frame.x + vm::BOOK_TEXT_X,
                frame.y + vm::BOOK_TEXT_Y + index as i32 * pitch,
                1,
                palette::BOOK_INK,
                (*row).to_owned(),
            );
        }
    }

    /// One `PageButton`: `widget/page_forward[_highlighted]` or its backward
    /// twin, 23×13 at the button origin.
    fn draw_page_button(
        atlas: Option<&GuiSpriteAtlas>,
        out: &mut UiDrawList,
        rect: UiRect,
        forward: bool,
        hovered: bool,
    ) {
        let key = match (forward, hovered) {
            (true, true) => gui_sprite_ids::PAGE_FORWARD_HIGHLIGHTED,
            (true, false) => gui_sprite_ids::PAGE_FORWARD,
            (false, true) => gui_sprite_ids::PAGE_BACKWARD_HIGHLIGHTED,
            (false, false) => gui_sprite_ids::PAGE_BACKWARD,
        };
        if let Some(sprite) = atlas.and_then(|atlas| atlas.named_sprite(key)) {
            out.texture_uv(rect, sprite);
            return;
        }
        // Unbound arrow art: the button still has to read as a control, so it
        // keeps a vector face and its glyph instead of vanishing.
        out.fill_rect(rect, palette::BUTTON);
        out.border_rect(rect, palette::BUTTON_BORDER, 1);
        let glyph = if forward { ">" } else { "<" };
        let glyph_x = rect.x + (rect.w as i32 - text_width(glyph, 1) as i32) / 2;
        out.text(glyph_x, rect.y + 3, 1, palette::TEXT, glyph);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_book_keeps_page_zero_and_a_single_page_indicator() {
        let view = BookView::new();
        assert_eq!(view.page(7), 0);
        assert_eq!(view.page_indicator(0, UiLang::En), "Page 1 of 1");
        assert_eq!(view.page_indicator(0, UiLang::Ja), "ページ 1 / 1");
    }

    #[test]
    fn pages_clamp_to_the_last_decoded_page() {
        let mut view = BookView::new();
        view.set_pages(vec!["a".into(), "b".into(), "c".into()]);
        assert_eq!(view.page(-4), 0);
        assert_eq!(view.page(1), 1);
        assert_eq!(view.page(9), 2);
        assert_eq!(view.page_indicator(2, UiLang::En), "Page 3 of 3");
    }

    #[test]
    fn page_buttons_sit_at_the_jar_frame_offsets() {
        // bookX at 272 GUI units is (272 - 192) / 2 == 40, bookY == 2, and
        // `LecternScreen.init` puts the arrows at the absolute y 159.
        let frame = UiRect::new(40, 2, 192, 192);
        assert_eq!(BookView::backward_rect(frame), UiRect::new(83, 159, 23, 13));
        assert_eq!(BookView::forward_rect(frame), UiRect::new(156, 159, 23, 13));
    }
}
