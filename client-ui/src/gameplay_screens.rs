// SPDX-License-Identifier: LGPL-3.0-or-later
//! Small gameplay overlays whose ownership is attached to `UiState` by hosts.

use crate::container_screen::GuiSpace;
use crate::draw::{
    first_px, gui_texture_ids, palette, text_width, GuiSpriteAtlas, UiColor, UiDrawList, UiRect,
};
use crate::state::{tr, UiLang};
use megu_core::ui_contract::SpriteId;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BedSleepOverlay {
    pub visible: bool,
}
impl BedSleepOverlay {
    /// Vanilla 1.21.1 `InBedChatScreen.init:25`: `bounds(width / 2 - 100, height - 40, 200, 20)`.
    fn button_rect(w: u32, h: u32) -> UiRect {
        let bw = 200.min((w as i32 - 8).max(48));
        let bx = (w as i32 - bw) / 2;
        let by = (h as i32 - 40).max(4);
        UiRect::new(bx, by, bw as u32, 20)
    }
    /// Returns true when the GUI-unit pointer is over the leave-bed control;
    /// all other input can be passed through to chat/gameplay by the host.
    pub fn click(&self, x: i32, y: i32, w: u32, h: u32) -> bool {
        self.visible && Self::button_rect(w, h).contains(x, y)
    }
    /// [`Self::click`] with the physical pointer — divided by the same
    /// [`GuiSpace`] the overlay paints through.
    pub fn click_device(&self, space: GuiSpace, x: i32, y: i32) -> bool {
        let (lx, ly) = space.to_logical_point(x, y);
        let (w, h) = space.logical_size();
        self.click(lx, ly, w, h)
    }
    /// Render into GUI units (`guiScaledWidth`/`guiScaledHeight`).
    pub fn render(&self, w: u32, h: u32, out: &mut UiDrawList) {
        self.render_with_atlas(w, h, UiLang::En, None, out);
    }
    /// Render into GUI units with Vanilla button sprites and locale labels.
    pub fn render_with_atlas(
        &self,
        w: u32,
        h: u32,
        lang: UiLang,
        atlas: Option<&GuiSpriteAtlas>,
        out: &mut UiDrawList,
    ) {
        if !self.visible {
            return;
        }
        out.fill_rect(UiRect::new(0, 0, w, h), UiColor::rgba(0, 0, 0, 150));
        let title = tr(lang, "Sleeping...", "就寝中...");
        let title_w = text_width(title, 2) as i32;
        out.text_shadowed(
            w as i32 / 2 - title_w / 2,
            h as i32 / 2 - 14,
            2,
            palette::TEXT,
            title,
        );
        let r = Self::button_rect(w, h);
        if atlas.is_some_and(|a| a.has(SpriteId::Button)) {
            out.sprite_scaled(r, SpriteId::Button, 1);
        } else {
            out.fill_rect(r, palette::BUTTON);
            out.border_rect(r, palette::BUTTON_BORDER, 1);
        }
        let leave = tr(lang, "Leave Bed", "ベッドから出る");
        let leave_w = text_width(leave, 1) as i32;
        out.text_shadowed(
            r.x + ((r.w as i32 - leave_w) / 2).max(2),
            r.y + 6,
            1,
            palette::TEXT,
            leave,
        );
    }
    /// [`Self::render`] projected to device pixels through the coordinate
    /// owner — the framebuffer never reaches the GUI-unit layout.
    pub fn render_device(&self, space: GuiSpace, out: &mut UiDrawList) {
        self.render_device_with_atlas(space, UiLang::En, None, out);
    }
    /// [`Self::render_with_atlas`] projected to device pixels.
    pub fn render_device_with_atlas(
        &self,
        space: GuiSpace,
        lang: UiLang,
        atlas: Option<&GuiSpriteAtlas>,
        out: &mut UiDrawList,
    ) {
        let mut gui = UiDrawList::new();
        let (w, h) = space.logical_size();
        self.render_with_atlas(w, h, lang, atlas, &mut gui);
        space.project(gui, out);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BookEditorAction {
    Save {
        slot: i16,
        pages: Vec<String>,
        title: Option<String>,
    },
    Close,
}

/// Legacy semantic click targets retained for existing hosts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BookEditorClick {
    Previous,
    Next,
    Done,
    SignAndClose,
}

/// Mode separating page-body editing from title signing. `Written` is a
/// clean read-only viewer for signed books.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BookEditorMode {
    #[default]
    Edit,
    Signing,
    Written,
}

/// Explicit clickable controls shared by the editor, signing page, and
/// written-book viewer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BookEditorButton {
    Sign,
    Done,
    Cancel,
    PrevPage,
    NextPage,
}

impl BookEditorButton {
    pub const ALL: [Self; 5] = [
        Self::PrevPage,
        Self::NextPage,
        Self::Done,
        Self::Sign,
        Self::Cancel,
    ];
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BookEditorState {
    pub slot: i16,
    pub pages: Vec<String>,
    pub page: usize,
    pub title: String,
    /// Backward-compatible mirror of `mode == Signing` used by the current host.
    pub title_entry: bool,
    pub mode: BookEditorMode,
    pub author: String,
    pub lang: UiLang,
}

impl Default for BookEditorState {
    fn default() -> Self {
        Self::new(0)
    }
}

impl BookEditorState {
    // Vanilla 1.21.1 `BookViewScreen` / `BookEditScreen`: 192x192 parchment at `((w - 192) / 2, 2)`.
    const PANEL_W: i32 = 192;
    const PANEL_H: i32 = 192;

    pub fn new(slot: i16) -> Self {
        Self {
            slot,
            pages: vec![String::new()],
            page: 0,
            title: String::new(),
            title_entry: false,
            mode: BookEditorMode::Edit,
            author: String::new(),
            lang: UiLang::En,
        }
    }

    /// Open a signed/written book in read-only viewing mode.
    pub fn new_written(
        slot: i16,
        pages: Vec<String>,
        title: impl Into<String>,
        author: impl Into<String>,
    ) -> Self {
        let mut state = Self::new(slot);
        state.pages = if pages.is_empty() { vec![String::new()] } else { pages };
        state.title = title.into();
        state.author = author.into();
        state.mode = BookEditorMode::Written;
        state
    }

    pub fn set_language(&mut self, lang: UiLang) {
        self.lang = lang;
    }

    pub fn is_read_only(&self) -> bool {
        self.mode == BookEditorMode::Written
    }

    fn set_mode(&mut self, mode: BookEditorMode) {
        self.mode = mode;
        self.title_entry = mode == BookEditorMode::Signing;
    }

    pub fn type_char(&mut self, c: char) {
        if self.is_read_only() || c.is_control() {
            return;
        }
        match self.mode {
            BookEditorMode::Signing => {
                if self.title.chars().count() < 16 {
                    self.title.push(c);
                }
            }
            BookEditorMode::Edit => {
                if self.page_text().chars().count() < 1024 {
                    self.page_text_mut().push(c);
                }
            }
            BookEditorMode::Written => {}
        }
    }

    pub fn backspace(&mut self) {
        if self.is_read_only() {
            return;
        }
        match self.mode {
            BookEditorMode::Signing => {
                self.title.pop();
            }
            BookEditorMode::Edit => {
                self.page_text_mut().pop();
            }
            BookEditorMode::Written => {}
        }
    }

    /// Insert a page-body newline. This deliberately does not save; saving is
    /// owned exclusively by the explicit Done/Sign buttons.
    pub fn newline(&mut self) {
        if self.mode == BookEditorMode::Edit && self.page_text().chars().count() < 1024 {
            self.page_text_mut().push('\n');
        }
    }

    /// Keyboard Enter semantics: newline while editing the page body, submit
    /// only while the separate signing prompt is active.
    pub fn press_enter(&mut self) -> Option<BookEditorAction> {
        match self.mode {
            BookEditorMode::Edit => {
                self.newline();
                None
            }
            BookEditorMode::Signing => Some(self.submit_title()),
            BookEditorMode::Written => None,
        }
    }

    fn page_text(&self) -> &str {
        self.pages.get(self.page).map(String::as_str).unwrap_or("")
    }

    fn page_text_mut(&mut self) -> &mut String {
        if self.pages.is_empty() {
            self.pages.push(String::new());
            self.page = 0;
        } else if self.page >= self.pages.len() {
            self.page = self.pages.len() - 1;
        }
        &mut self.pages[self.page]
    }

    fn previous_page(&mut self) {
        self.page = self.page.saturating_sub(1);
    }

    fn next_page(&mut self) {
        if self.is_read_only() {
            if self.page + 1 < self.pages.len() {
                self.page += 1;
            }
        } else if self.page + 1 < 100 {
            if self.page + 1 == self.pages.len() {
                self.pages.push(String::new());
            }
            self.page += 1;
        }
    }

    pub fn click(&mut self, click: BookEditorClick) -> Option<BookEditorAction> {
        match click {
            BookEditorClick::Previous => {
                self.previous_page();
                None
            }
            BookEditorClick::Next => {
                self.next_page();
                None
            }
            BookEditorClick::Done => self.click_button(BookEditorButton::Done),
            BookEditorClick::SignAndClose => self.click_button(BookEditorButton::Sign),
        }
    }

    /// Activate one explicit on-screen button. Signing-mode `Cancel` returns
    /// to page editing (matching Vanilla); edit-mode `Cancel` closes without
    /// saving. Written-book `Done`/`Cancel` close the read-only viewer.
    pub fn click_button(&mut self, button: BookEditorButton) -> Option<BookEditorAction> {
        match button {
            BookEditorButton::PrevPage => {
                self.previous_page();
                None
            }
            BookEditorButton::NextPage => {
                self.next_page();
                None
            }
            BookEditorButton::Sign => match self.mode {
                BookEditorMode::Edit => {
                    self.set_mode(BookEditorMode::Signing);
                    None
                }
                BookEditorMode::Signing if !self.title.is_empty() => Some(self.submit_title()),
                BookEditorMode::Signing | BookEditorMode::Written => None,
            },
            BookEditorButton::Done => match self.mode {
                BookEditorMode::Edit => Some(BookEditorAction::Save {
                    slot: self.slot,
                    pages: self.pages.clone(),
                    title: None,
                }),
                BookEditorMode::Signing => Some(self.submit_title()),
                BookEditorMode::Written => Some(BookEditorAction::Close),
            },
            BookEditorButton::Cancel => match self.mode {
                BookEditorMode::Edit | BookEditorMode::Written => Some(BookEditorAction::Close),
                BookEditorMode::Signing => {
                    self.set_mode(BookEditorMode::Edit);
                    None
                }
            },
        }
    }

    pub fn submit_title(&mut self) -> BookEditorAction {
        self.set_mode(BookEditorMode::Edit);
        BookEditorAction::Save {
            slot: self.slot,
            pages: self.pages.clone(),
            title: Some(self.title.clone()),
        }
    }

    pub fn close(&self) -> BookEditorAction {
        BookEditorAction::Close
    }

    pub fn panel_rect(&self, w: u32, h: u32) -> UiRect {
        let pw = (w as i32).min(Self::PANEL_W).max(1);
        let ph = (h as i32).min(Self::PANEL_H).max(1);
        UiRect::new(
            (w as i32 - pw) / 2,
            2.min((h as i32 - ph).max(0)),
            pw as u32,
            ph as u32,
        )
    }

    /// Exact Vanilla 1.21.1 button rectangles (`BookViewScreen.java:93,97-100`,
    /// `BookEditScreen.java:120-135`), shared by drawing and hit-testing.
    pub fn button_rect(&self, button: BookEditorButton, w: u32, h: u32) -> UiRect {
        let panel = self.panel_rect(w, h);
        let cx = w as i32 / 2;
        let footer_y = 196.min((h as i32 - 22).max(panel.bottom()));
        let page_y = (panel.y + 157).min((panel.bottom() - 15).max(panel.y));
        match button {
            BookEditorButton::PrevPage => UiRect::new(panel.x + 43, page_y, 23, 13),
            BookEditorButton::NextPage => UiRect::new(panel.x + 116, page_y, 23, 13),
            BookEditorButton::Done => {
                if self.is_read_only() {
                    let bw = 200.min((w as i32 - 8).max(48));
                    UiRect::new(cx - bw / 2, footer_y, bw as u32, 20)
                } else {
                    UiRect::new(cx + 2, footer_y, 98, 20)
                }
            }
            BookEditorButton::Sign => UiRect::new(cx - 100, footer_y, 98, 20),
            BookEditorButton::Cancel => UiRect::new(cx + 2, footer_y, 98, 20),
        }
    }

    pub fn hit_test_button(&self, x: i32, y: i32, w: u32, h: u32) -> Option<BookEditorButton> {
        let candidates: &[BookEditorButton] = if self.is_read_only() {
            &[
                BookEditorButton::PrevPage,
                BookEditorButton::NextPage,
                BookEditorButton::Done,
            ]
        } else if self.mode == BookEditorMode::Signing {
            &[BookEditorButton::Sign, BookEditorButton::Cancel]
        } else {
            &[
                BookEditorButton::PrevPage,
                BookEditorButton::NextPage,
                BookEditorButton::Sign,
                BookEditorButton::Done,
            ]
        };
        candidates
            .iter()
            .copied()
            .find(|&button| self.button_rect(button, w, h).contains(x, y))
    }

    /// [`Self::hit_test_button`] with the physical pointer — the book panel is
    /// GUI units, so the pointer is divided by the same [`GuiSpace`] the
    /// painter projects through.
    pub fn hit_test_button_device(
        &self,
        space: GuiSpace,
        x: i32,
        y: i32,
    ) -> Option<BookEditorButton> {
        let (lx, ly) = space.to_logical_point(x, y);
        let (w, h) = space.logical_size();
        self.hit_test_button(lx, ly, w, h)
    }

    /// The centered panel in device pixels, for hosts that dock chrome beside
    /// it without re-deriving the centering.
    pub fn panel_rect_device(&self, space: GuiSpace) -> UiRect {
        let (w, h) = space.logical_size();
        space.to_device_rect(self.panel_rect(w, h))
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_button(
        &self,
        out: &mut UiDrawList,
        w: u32,
        h: u32,
        button: BookEditorButton,
        label: &str,
        enabled: bool,
        atlas: Option<&GuiSpriteAtlas>,
    ) {
        let r = self.button_rect(button, w, h);
        let sprite = if enabled {
            SpriteId::Button
        } else {
            SpriteId::ButtonDisabled
        };
        if atlas.is_some_and(|a| a.has(sprite)) {
            out.sprite_scaled(r, sprite, 1);
        } else {
            out.fill_rect(
                r,
                if enabled {
                    palette::BUTTON
                } else {
                    palette::BUTTON_DISABLED
                },
            );
            out.border_rect(r, palette::BUTTON_BORDER, 1);
        }
        let clipped = first_px(label, r.w.saturating_sub(4).max(4) as usize);
        let width = text_width(clipped, 1) as i32;
        out.text_shadowed(
            r.x + ((r.w as i32 - width) / 2).max(2),
            r.y + 4,
            1,
            if enabled {
                palette::TEXT
            } else {
                palette::BUTTON_DISABLED_TEXT
            },
            clipped,
        );
    }

    pub fn render(&self, w: u32, h: u32, out: &mut UiDrawList) {
        self.render_with_atlas(w, h, None, out);
    }

    pub fn render_with_atlas(
        &self,
        w: u32,
        h: u32,
        atlas: Option<&GuiSpriteAtlas>,
        out: &mut UiDrawList,
    ) {
        let r = self.panel_rect(w, h);
        // Vanilla `BookViewScreen` / `BookEditScreen`: `Screen.renderTransparentBackground` gradient
        out.fill_gradient(
            UiRect::new(0, 0, w, h),
            UiColor::rgba(16, 16, 16, 192),
            UiColor::rgba(16, 16, 16, 208),
        );
        let book_uv = atlas.and_then(|a| a.named_sprite(gui_texture_ids::BOOK));
        let parchment = book_uv.is_some();
        if let Some(uv) = book_uv {
            out.texture_uv(r, uv);
        } else {
            out.fill_rect(r, palette::PANEL);
            out.border_rect(r, palette::PANEL_BORDER, 1);
        }
        let ink = if parchment {
            palette::TEXT_DARK
        } else {
            palette::TEXT
        };
        let ink_dim = if parchment {
            UiColor::rgb(96, 86, 72)
        } else {
            palette::TEXT_DIM
        };
        let lang = self.lang;

        if self.mode == BookEditorMode::Signing {
            out.text(
                r.x + 28,
                r.y + 26,
                1,
                ink,
                tr(lang, "Enter Book Title:", "本のタイトル:"),
            );
            let title_box = UiRect::new(r.x + 28, r.y + 44, r.w.saturating_sub(56), 16);
            out.fill_rect(title_box, palette::TOOLTIP_BG);
            out.border_rect(title_box, palette::TEXT_FOCUSED, 1);
            out.text(
                title_box.x + 4,
                title_box.y + 4,
                1,
                palette::TEXT,
                format!("{}|", self.title),
            );
        } else {
            let left_margin = if parchment { 32 } else { 12 };
            let right_margin = if parchment { 32 } else { 12 };
            if self.mode == BookEditorMode::Written {
                let title = if self.title.is_empty() {
                    tr(lang, "Written Book", "記入済みの本")
                } else {
                    self.title.as_str()
                };
                out.text(
                    r.x + left_margin,
                    r.y + 14,
                    1,
                    ink,
                    first_px(title, (r.w as i32 - left_margin - right_margin).max(16) as usize)
                        .to_owned(),
                );
                if !self.author.is_empty() {
                    out.text(
                        r.x + left_margin,
                        r.y + 25,
                        1,
                        ink_dim,
                        format!("{} {}", tr(lang, "by", "作者:"), self.author),
                    );
                }
            }
            let body_top = r.y + if self.mode == BookEditorMode::Written { 38 } else { 18 };
            let body_bottom = r.bottom() - 46;
            let max_width = (r.w as i32 - left_margin - right_margin).max(1) as usize;
            let mut y = body_top;
            for logical_line in self.page_text().lines().chain(std::iter::once("")) {
                let mut rest = logical_line;
                loop {
                    let line = first_px(rest, max_width);
                    if y + 8 > body_bottom {
                        break;
                    }
                    out.text(r.x + left_margin, y, 1, ink, line.to_owned());
                    y += 10;
                    if line.len() == rest.len() || rest.is_empty() {
                        break;
                    }
                    rest = &rest[line.len()..];
                }
                if y + 8 > body_bottom {
                    break;
                }
            }
            let page_label = format!(
                "{} {}/{}",
                tr(lang, "Page", "ページ"),
                self.page + 1,
                self.pages.len().max(1)
            );
            out.text(r.x + left_margin, r.bottom() - 44, 1, ink_dim, page_label);
        }

        let signing = self.mode == BookEditorMode::Signing;
        let written = self.mode == BookEditorMode::Written;
        if !signing {
            self.draw_button(
                out,
                w,
                h,
                BookEditorButton::PrevPage,
                tr(lang, "Prev", "前へ"),
                self.page > 0,
                atlas,
            );
            self.draw_button(
                out,
                w,
                h,
                BookEditorButton::NextPage,
                tr(lang, "Next", "次へ"),
                if written {
                    self.page + 1 < self.pages.len()
                } else {
                    self.page + 1 < 100
                },
                atlas,
            );
            self.draw_button(
                out,
                w,
                h,
                BookEditorButton::Done,
                tr(lang, "Done", "完了"),
                true,
                atlas,
            );
            if !written {
                self.draw_button(
                    out,
                    w,
                    h,
                    BookEditorButton::Sign,
                    tr(lang, "Sign", "署名"),
                    true,
                    atlas,
                );
            }
        } else {
            self.draw_button(
                out,
                w,
                h,
                BookEditorButton::Sign,
                tr(lang, "Sign and Close", "署名して閉じる"),
                !self.title.is_empty(),
                atlas,
            );
            self.draw_button(
                out,
                w,
                h,
                BookEditorButton::Cancel,
                tr(lang, "Cancel", "キャンセル"),
                true,
                atlas,
            );
        }
    }

    /// [`Self::render`] projected to device pixels through the coordinate
    /// owner — `w`/`h` are GUI units, never the framebuffer.
    pub fn render_device(&self, space: GuiSpace, out: &mut UiDrawList) {
        self.render_device_with_atlas(space, None, out);
    }

    /// [`Self::render_with_atlas`] projected to device pixels.
    pub fn render_device_with_atlas(
        &self,
        space: GuiSpace,
        atlas: Option<&GuiSpriteAtlas>,
        out: &mut UiDrawList,
    ) {
        let mut gui = UiDrawList::new();
        let (w, h) = space.logical_size();
        self.render_with_atlas(w, h, atlas, &mut gui);
        space.project(gui, out);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EndCreditsAction {
    Finished,
}
#[derive(Clone, Debug, PartialEq)]
pub struct EndCreditsState {
    pub lines: Vec<String>,
    pub scroll: f32,
    pub speed: f32,
}
impl Default for EndCreditsState {
    fn default() -> Self {
        Self {
            lines: Self::fallback_lines(),
            scroll: 0.0,
            speed: 12.0,
        }
    }
}
impl EndCreditsState {
    /// Neutral placeholder shown only until the player's own credits arrive.
    ///
    /// Vanilla owner: `EndCreditsScreen` renders the jar's `texts/end.txt`
    /// poem followed by `texts/postcredits.txt`; Megu owner:
    /// [`Self::load_text`], which the asset loader feeds from that same pair.
    /// This fallback therefore carries no vanilla poem text and no authorship
    /// line — inventing an attribution for credits that simply have not loaded
    /// is worse than naming the missing asset.
    pub fn fallback_lines() -> Vec<String> {
        [
            "The End",
            "",
            "Credits",
            "",
            "(waiting for the credits text from the game assets)",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    }
    pub fn load_text(&mut self, end: &str, postcredits: &str) {
        let lines = end
            .lines()
            .chain(postcredits.lines())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if !lines.is_empty() {
            self.lines = lines;
        }
    }
    pub fn tick(&mut self, dt: f32, space: bool) {
        self.scroll += dt.max(0.0) * self.speed * if space { 8.0 } else { 1.0 };
    }
    pub fn key_escape(&mut self) -> EndCreditsAction {
        EndCreditsAction::Finished
    }
    pub fn finished(&self, h: u32) -> bool {
        self.scroll > (self.lines.len() as f32 * 12.0 + h as f32)
    }
    pub fn render(&self, w: u32, h: u32, out: &mut UiDrawList) {
        out.fill_rect(UiRect::new(0, 0, w, h), UiColor::rgb(0, 0, 0));
        let scroll_px = self.scroll.max(0.0).floor() as i32;
        for (i, line) in self.lines.iter().enumerate() {
            let y = h as i32 + (i as i32) * 12 - scroll_px;
            if y < -12 {
                continue;
            }
            if y > h as i32 {
                break;
            }
            // Center on rendered glyph advance, not UTF-8 byte length. CJK
            // glyphs are full-width and `line.len()` would push them left.
            let text_w = text_width(line, 1) as i32;
            out.text(w as i32 / 2 - text_w / 2, y, 1, palette::TEXT, line);
        }
    }

    /// [`Self::render`] projected to device pixels through the coordinate
    /// owner — the scroll offset is GUI units, so the line pitch stays vanilla
    /// at every `guiScale` instead of shrinking by `1/scale`.
    pub fn render_device(&self, space: GuiSpace, out: &mut UiDrawList) {
        let mut gui = UiDrawList::new();
        let (w, h) = space.logical_size();
        self.render(w, h, &mut gui);
        space.project(gui, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The asset-less fallback must stay attribution-free: the real credits
    /// roll is the player's own `end.txt`/`postcredits.txt`, and no poem or
    /// authorship line may be invented while those are missing.
    #[test]
    fn fallback_credits_carry_no_invented_content_or_authorship() {
        let lines = EndCreditsState::fallback_lines();
        assert!(!lines.is_empty(), "the credit roll must render something");
        let joined = lines.join("\n").to_ascii_lowercase();
        for forbidden in ["minecraft", "mojang", "microsoft", "written by"] {
            assert!(
                !joined.contains(forbidden),
                "fallback credits must not embed `{forbidden}`: {joined}"
            );
        }
    }

    /// `load_text` owns the real content: once the asset text lands, the
    /// fallback is replaced wholesale and never merged into it.
    #[test]
    fn loaded_credits_replace_the_fallback() {
        let mut credits = EndCreditsState::default();
        credits.load_text("poem line\npoem tail\n", "post credits\n");
        assert_eq!(
            credits.lines,
            vec!["poem line", "poem tail", "post credits"]
        );
    }
}
