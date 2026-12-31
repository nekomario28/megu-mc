// SPDX-License-Identifier: LGPL-3.0-or-later
//! The per-frame [`Ctx`]: logical viewport, GUI scale, reserved bands and
//! the widget emitters that pair every draw command with its hit region.

use crate::state::{HitRegion, SettingKey, UiLang, UiState, WidgetId, tr};
use crate::draw::{GuiSpriteAtlas, UiColor, UiDrawList, UiRect, palette as pal, text_width};
use super::*;

pub(crate) struct Ctx<'a> {
    pub(crate) list: UiDrawList,
    pub(crate) regions: Vec<HitRegion>,
    pub(crate) hud_scratch: String,
    /// Button/tab captions that had to be clipped to fit their rect —
    /// collected for [`truncated_widget_labels`]; always-empty means no
    /// player-facing label truncates.
    pub(crate) truncated: Vec<String>,
    pub(crate) w: i32,
    pub(crate) h: i32,
    /// Physical-pixel viewport for the embedded sub-screens (they take
    /// raw framebuffer dims, not logical px).
    pub(crate) pw: u32,
    pub(crate) ph: u32,
    pub(crate) s: i32,
    pub(crate) lang: UiLang,
    pub(crate) state: &'a UiState,
    pub(crate) gui_atlas: Option<&'a GuiSpriteAtlas>,
    /// Reserved band top (logical px): content widgets that would cross
    /// it are dropped entirely so they can never collide with footer
    /// chrome. `i32::MAX` disables the band.
    pub(crate) band_top: i32,
    /// Top edge of a scrolling content viewport. Interactive widgets
    /// above it are dropped so scrolled content cannot collide with the
    /// fixed tab/header strip. Zero disables the extra clipping.
    pub(crate) clip_top: i32,
}

impl<'a> Ctx<'a> {
    /// Scale a logical rect to physical pixels, clipped to the
    /// framebuffer on the right/bottom. Odd dims (`ceil(w/s)` logical
    /// columns) map a fully-visible logical edge onto `w-1` overflow
    /// px, so the physical clip has to live here as well as in `vis`.
    pub(crate) fn phys(&self, r: UiRect) -> UiRect {
        let p = logical_rect_to_physical(r, self.s);
        UiRect::new(
            p.x,
            p.y,
            (p.right().min(self.pw as i32) - p.x).max(0) as u32,
            (p.bottom().min(self.ph as i32) - p.y).max(0) as u32,
        )
    }

    /// Intersect a logical rect with the viewport; `None` when nothing
    /// is left. Every rect-emitting helper routes through this so no
    /// command can land outside the framebuffer.
    pub(crate) fn vis(&self, r: UiRect) -> Option<UiRect> {
        let (x0, y0) = (r.x.max(0), r.y.max(0));
        let (x1, y1) = (r.right().min(self.w), r.bottom().min(self.h));
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        Some(UiRect::new(x0, y0, (x1 - x0) as u32, (y1 - y0) as u32))
    }

    pub(crate) fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, color: UiColor) {
        if let Some(r) = self.vis(lr(x, y, w, h)) {
            self.list.fill_rect(self.phys(r), color);
        }
    }

    pub(crate) fn fill_gradient(&mut self, x: i32, y: i32, w: i32, h: i32, top: UiColor, bottom: UiColor) {
        if let Some(r) = self.vis(lr(x, y, w, h)) {
            self.list.fill_gradient(self.phys(r), top, bottom);
        }
    }

    pub(crate) fn border(&mut self, x: i32, y: i32, w: i32, h: i32, color: UiColor) {
        if let Some(r) = self.vis(lr(x, y, w, h)) {
            self.list
                .border_rect(self.phys(r), color, self.s.max(1) as u32);
        }
    }

    /// Draw one stable logical HUD sprite. Returns `false` when the host
    /// atlas does not contain that key so callers emit their procedural
    /// fallback instead of an invisible sprite command.
    pub(crate) fn hud_sprite(&mut self, key: &str, x: i32, y: i32, w: i32, h: i32) -> bool {
        let Some(entry) = self.gui_atlas.and_then(|atlas| atlas.named_sprite(key)) else {
            return false;
        };
        if let Some(r) = self.vis(lr(x, y, w, h)) {
            self.list.texture_uv(self.phys(r), entry);
        }
        // The binding exists even when this frame clips it away; do not
        // draw fallback vectors underneath unrelated viewport content.
        true
    }

    /// [`hud_sprite`](Self::hud_sprite) composited with a colour multiplier —
    /// vanilla's `GuiGraphics.setColor`. Only the texture quads consume the
    /// tint; the alpha channel fades the sprite.
    pub(crate) fn hud_sprite_tinted(
        &mut self,
        key: &str,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        tint: UiColor,
    ) -> bool {
        let Some(entry) = self.gui_atlas.and_then(|atlas| atlas.named_sprite(key)) else {
            return false;
        };
        if let Some(r) = self.vis(lr(x, y, w, h)) {
            self.list.push(UiDrawList::texture_uv_tinted_command(
                self.phys(r),
                entry,
                tint,
            ));
        }
        true
    }

    /// Draw a pre-resolved sprite entry (used for cropped progress fills).
    pub(crate) fn hud_sprite_entry(
        &mut self,
        entry: crate::draw::GuiSpriteUv,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    ) {
        if let Some(r) = self.vis(lr(x, y, w, h)) {
            self.list.texture_uv(self.phys(r), entry);
        }
    }

    /// Textured progress bar: background sprite plus its fill cropped in
    /// source pixels to `frac`. Returns `false` when either sprite is
    /// missing from the host atlas so the caller emits its procedural
    /// fallback instead of an invisible bar.
    pub(crate) fn sprite_bar(&mut self, bg_key: &str, fill_key: &str, r: UiRect, frac: f32) -> bool {
        let Some((bg, fill)) = self
            .gui_atlas
            .and_then(|atlas| Some((atlas.named_sprite(bg_key)?, atlas.named_sprite(fill_key)?)))
        else {
            return false;
        };
        let (x, y, w, h) = (r.x, r.y, r.w as i32, r.h as i32);
        self.hud_sprite_entry(bg, x, y, w, h);
        let src_w = (fill.width as f32 * frac).round() as u32;
        let dst_w = ((w as f32) * frac).round() as i32;
        if src_w > 0 && dst_w > 0 {
            self.hud_sprite_entry(fill.subrect(0, 0, src_w, fill.height), x, y, dst_w, h);
        }
        true
    }

    pub(crate) fn text(&mut self, x: i32, y: i32, mult: u32, color: UiColor, s: &str) {
        if x < 0 || x >= self.w || y < self.clip_top || y + 8 * mult as i32 > self.h {
            return;
        }
        // Clip to whatever width remains in the viewport so a long label
        // can never spill past the right edge.
        let budget = ((self.w - x) / mult as i32).max(0) as usize;
        let s = crate::draw::first_px(s, budget);
        self.list
            .text_shadowed_str(x * self.s, y * self.s, mult * self.s as u32, color, s);
    }

    /// Centered text: `cx` is the logical center x. Strings wider than
    /// the viewport are clipped so they still fit.
    pub(crate) fn ctext(&mut self, cx: i32, y: i32, mult: u32, color: UiColor, s: &str) {
        if y < self.clip_top || y + 8 * mult as i32 > self.h {
            return;
        }
        let budget = ((self.w - 8) / mult as i32).max(0) as usize;
        let s = crate::draw::first_px(s, budget);
        let w = text_width(s, mult * self.s as u32) as i32;
        self.list.text_shadowed_str(
            (cx * self.s - w / 2).max(0),
            y * self.s,
            mult * self.s as u32,
            color,
            s,
        );
    }

    /// [`ctext`](Self::ctext) with vanilla's `shadow = false`: the caller
    /// paints its own outline (the XP level number does — see GUI-XP-1).
    pub(crate) fn ctext_flat(&mut self, cx: i32, y: i32, mult: u32, color: UiColor, s: &str) {
        if y < self.clip_top || y + 8 * mult as i32 > self.h {
            return;
        }
        let budget = ((self.w - 8) / mult as i32).max(0) as usize;
        let s = crate::draw::first_px(s, budget);
        let w = text_width(s, mult * self.s as u32) as i32;
        self.list.text_str(
            (cx * self.s - w / 2).max(0),
            y * self.s,
            mult * self.s as u32,
            color,
            s,
        );
    }

    pub(crate) fn hud_text(&mut self, x: i32, y: i32, mult: u32, color: UiColor, text: &str, limit: usize) {
        self.hud_scratch.clear();
        write_hud_str(text, limit, &mut self.hud_scratch);
        self.paint_hud_text(x, y, mult, color, i32::MAX);
    }

    pub(crate) fn paint_hud_text(&mut self, x: i32, y: i32, mult: u32, color: UiColor, width: i32) {
        if x < 0 || x >= self.w || y < 0 || y + 8 * mult as i32 > self.h {
            return;
        }
        let budget = ((self.w - x).min(width) / mult as i32).max(0) as usize;
        let clipped = crate::draw::first_px(&self.hud_scratch, budget);
        self.list
            .text_shadowed_str(x * self.s, y * self.s, mult * self.s as u32, color, clipped);
    }

    pub(crate) fn hud_ctext(&mut self, cx: i32, y: i32, mult: u32, color: UiColor, text: &str, limit: usize) {
        self.hud_scratch.clear();
        write_hud_str(text, limit, &mut self.hud_scratch);
        if y < 0 || y + 8 * mult as i32 > self.h {
            return;
        }
        let budget = ((self.w - 8) / mult as i32).max(0) as usize;
        let clipped = crate::draw::first_px(&self.hud_scratch, budget);
        let w = text_width(clipped, mult * self.s as u32) as i32;
        self.list.text_shadowed_str(
            (cx * self.s - w / 2).max(0),
            y * self.s,
            mult * self.s as u32,
            color,
            clipped,
        );
    }

    pub(crate) fn centered_in(&self, cx: i32, y: i32, h: i32, s: &str, mult: u32) -> (i32, i32) {
        let scale = mult * self.s as u32;
        let w = text_width(s, scale) as i32;
        // 8*scale px tall glyphs inside h logical px.
        let ty = y + (h - 8 * mult as i32) / 2;
        (cx - w / 2 / self.s, ty)
    }

    /// Tighter half-width caption advance when a button runs out of room.
    pub(crate) fn condensed_width(text: &str) -> i32 {
        text.chars().map(Self::condensed_advance).sum()
    }

    pub(crate) fn condensed_advance(ch: char) -> i32 {
        let advance = crate::draw::glyph_advance(ch) as i32;
        if advance <= 8 { advance.min(6) } else { advance }
    }

    pub(crate) fn condensed_text(&mut self, x: i32, y: i32, color: UiColor, text: &str) {
        let mut cx = x;
        for ch in text.chars() {
            let mut buf = [0u8; 4];
            self.text(cx, y, 1, color, ch.encode_utf8(&mut buf));
            cx += Self::condensed_advance(ch);
        }
    }

    pub(crate) fn hovered(&self, id: WidgetId) -> bool {
        self.state.hover == Some(id) || self.state.focused() == Some(id)
    }

    /// Register `r` (logical px) as `id`'s interactive region. The
    /// physical rect is clamped to the viewport and dropped when nothing
    /// is left, so degenerate viewports never emit dead hitboxes.
    pub(crate) fn region(&mut self, id: WidgetId, r: UiRect) {
        let p = self.phys(r);
        let (x0, y0) = (p.x.max(0), p.y.max(0));
        let (x1, y1) = (
            p.right().min(self.pw as i32),
            p.bottom().min(self.ph as i32),
        );
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        self.regions.push(HitRegion::new(
            id,
            UiRect::new(x0, y0, (x1 - x0) as u32, (y1 - y0) as u32),
        ));
    }

    /// A clickable button with label; `r` is in logical px. Buttons
    /// crossing the reserved band (settings footer) are not emitted.
    pub(crate) fn button(&mut self, id: WidgetId, r: UiRect, label: &str, enabled: bool) {
        if r.y < self.clip_top || r.bottom() > self.band_top {
            return;
        }
        self.button_unchecked(id, r, label, enabled);
    }

    /// Button emission without the reserved-band check — footer chrome.
    /// The rect is clipped to the logical viewport first so degenerate
    /// heights can never emit off-screen commands or dead regions.
    pub(crate) fn button_unchecked(&mut self, id: WidgetId, r: UiRect, label: &str, enabled: bool) {
        self.button_core(Some(id), r, label, enabled);
    }

    /// Vanilla button chrome with no hit region: a row whose state is not
    /// wired yet still reads exactly like its interactive twin.
    pub(crate) fn inert_button(&mut self, r: UiRect, label: &str) {
        if r.y < self.clip_top || r.bottom() > self.band_top {
            return;
        }
        self.button_core(None, r, label, true);
    }

    /// `button_unchecked` without a widget tag: `None` draws the same
    /// chrome and skips the hit region (see [`Ctx::inert_button`]).
    pub(crate) fn button_core(&mut self, tag: Option<WidgetId>, r: UiRect, label: &str, enabled: bool) {
        let (x0, y0) = (r.x.max(0), r.y.max(0));
        let (x1, y1) = (r.right().min(self.w), r.bottom().min(self.h));
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let (x, y, w, h) = (x0, y0, x1 - x0, y1 - y0);
        let hot = enabled && tag.is_some_and(|id| self.hovered(id));
        let sprite = if !enabled {
            megu_core::ui_contract::SpriteId::ButtonDisabled
        } else if hot {
            megu_core::ui_contract::SpriteId::ButtonHighlighted
        } else {
            megu_core::ui_contract::SpriteId::Button
        };
        let textured = self.gui_atlas.is_some_and(|atlas| atlas.has(sprite));
        if textured {
            self.list
                .sprite_scaled(self.phys(lr(x, y, w, h)), sprite, self.s.max(1) as u32);
        } else {
            let bg = if !enabled {
                pal::BUTTON_DISABLED
            } else if hot {
                pal::BUTTON_HOVER
            } else {
                pal::BUTTON
            };
            self.fill(x, y, w, h, bg);
            let edge = if hot {
                pal::BUTTON_BORDER_HOVER
            } else {
                pal::BUTTON_BORDER
            };
            self.border(x, y, w, h, edge);
            if enabled && w >= 4 && h >= 4 {
                // Subtle 3D bevel: light inner top/left edge, dark inner
                // bottom/right edge — crisp tactile depth on every button.
                let hi = if hot {
                    UiColor::rgba(255, 255, 255, 64)
                } else {
                    UiColor::rgba(255, 255, 255, 34)
                };
                self.fill(x + 1, y + 1, w - 2, 1, hi);
                self.fill(x + 1, y + 1, 1, h - 2, hi);
                let lo = UiColor::rgba(0, 0, 0, 75);
                self.fill(x + 1, y + h - 2, w - 2, 1, lo);
                self.fill(x + w - 2, y + 1, 1, h - 2, lo);
            }
        }
        let fg = if enabled { pal::TEXT } else { pal::TEXT_DIM };
        let normal_width = text_width(label, 1) as i32;
        let condensed_width = Self::condensed_width(label);
        let budget = w - 4;
        let use_condensed = normal_width > budget && condensed_width <= budget;
        let clipped = if use_condensed {
            label
        } else {
            crate::draw::first_px(label, budget.max(0) as usize)
        };
        if clipped.len() != label.len() {
            self.truncated.push(format!("{tag:?}: {label}"));
        }
        let ty = y + (h - 8) / 2;
        if use_condensed {
            let tx = x + (w - condensed_width) / 2;
            self.condensed_text(tx, ty, fg, clipped);
        } else {
            let (tx, ty) = self.centered_in(x + w / 2, y, h, clipped, 1);
            self.text(tx, ty, 1, fg, clipped);
        }
        if let Some(id) = tag {
            if enabled {
                self.region(id, r);
            }
        }
    }

    /// A button always enabled.
    pub(crate) fn btn(&mut self, id: WidgetId, r: UiRect, label: &str) {
        self.button(id, r, label, true);
    }

    /// Horizontal slider with Vanilla 1.21.1 track + 8×20 handle sprites
    /// (`widget/slider` + `widget/slider_handle`) and a centered caption.
    pub(crate) fn slider(&mut self, id: WidgetId, r: UiRect, frac: f32, label: &str) {
        self.slider_core(Some(id), r, frac, label);
    }

    /// Vanilla slider chrome with no hit region (see
    /// [`Ctx::inert_button`]).
    pub(crate) fn inert_slider(&mut self, r: UiRect, frac: f32, label: &str) {
        self.slider_core(None, r, frac, label);
    }

    pub(crate) fn slider_core(&mut self, tag: Option<WidgetId>, r: UiRect, frac: f32, label: &str) {
        if r.y < self.clip_top || r.bottom() > self.band_top {
            return;
        }
        let (x, y, w, h) = (r.x, r.y, r.w as i32, r.h as i32);
        let hot = tag.is_some_and(|id| self.hovered(id));
        let focused = tag.is_some_and(|id| self.state.focused() == Some(id));
        let track_sprite = if focused {
            megu_core::ui_contract::SpriteId::SliderHighlighted
        } else {
            megu_core::ui_contract::SpriteId::Slider
        };
        let handle_sprite = if hot {
            megu_core::ui_contract::SpriteId::SliderHandleHighlighted
        } else {
            megu_core::ui_contract::SpriteId::SliderHandle
        };
        let knob_w = 8.min(w);
        let travel = (w - knob_w).max(0);
        let kx = x + (travel as f32 * frac.clamp(0.0, 1.0)) as i32;

        if self.gui_atlas.is_some_and(|a| a.has(track_sprite)) {
            if let Some(v) = self.vis(lr(x, y, w, h)) {
                self.list
                    .sprite_scaled(self.phys(v), track_sprite, self.s.max(1) as u32);
            }
        } else {
            // Vanilla recessed dark slider track (no colored progress bar).
            self.fill(x, y, w, h, UiColor::rgb(30, 30, 30));
            self.border(
                x,
                y,
                w,
                h,
                if focused {
                    pal::BUTTON_BORDER_HOVER
                } else {
                    pal::BUTTON_BORDER
                },
            );
            if w >= 4 && h >= 4 {
                self.fill(x + 1, y + 1, w - 2, 1, UiColor::rgba(0, 0, 0, 120));
                self.fill(x + 1, y + 1, 1, h - 2, UiColor::rgba(0, 0, 0, 120));
            }
        }

        if self.gui_atlas.is_some_and(|a| a.has(handle_sprite)) {
            if let Some(v) = self.vis(lr(kx, y, knob_w, h)) {
                self.list
                    .sprite_scaled(self.phys(v), handle_sprite, self.s.max(1) as u32);
            }
        } else if knob_w >= 4 && h >= 4 {
            // Vanilla 8×20 beveled stone handle.
            let face = if hot { pal::BUTTON_HOVER } else { pal::BUTTON };
            let edge = if hot {
                pal::BUTTON_BORDER_HOVER
            } else {
                pal::BUTTON_BORDER
            };
            self.fill(kx, y, knob_w, h, face);
            self.border(kx, y, knob_w, h, edge);
            self.fill(
                kx + 1,
                y + 1,
                knob_w - 2,
                1,
                UiColor::rgba(255, 255, 255, if hot { 64 } else { 38 }),
            );
            self.fill(
                kx + 1,
                y + 1,
                1,
                h - 2,
                UiColor::rgba(255, 255, 255, if hot { 64 } else { 38 }),
            );
            self.fill(kx + 1, y + h - 2, knob_w - 2, 1, UiColor::rgba(0, 0, 0, 80));
            self.fill(
                kx + knob_w - 2,
                y + 1,
                1,
                h - 2,
                UiColor::rgba(0, 0, 0, 80),
            );
        }

        let normal_width = text_width(label, 1) as i32;
        let condensed_width = Self::condensed_width(label);
        let budget = w - 4;
        let use_condensed = normal_width > budget && condensed_width <= budget;
        let clipped = if use_condensed {
            label
        } else {
            crate::draw::first_px(label, budget.max(0) as usize)
        };
        if clipped.len() != label.len() {
            self.truncated.push(format!("{tag:?}: {label}"));
        }
        let ty = y + (h - 8) / 2;
        if use_condensed {
            let tx = x + (w - condensed_width) / 2;
            self.condensed_text(tx, ty, pal::TEXT, clipped);
        } else {
            let (tx, ty) = self.centered_in(x + w / 2, y, h, clipped, 1);
            self.text(tx, ty, 1, pal::TEXT, clipped);
        }
        if let Some(id) = tag {
            self.region(id, r);
        }
    }

    /// Editable text field (`EditBox` `fiv`).
    pub(crate) fn textfield(
        &mut self,
        id: WidgetId,
        r: UiRect,
        content: &str,
        focused: bool,
        placeholder: &str,
    ) {
        if r.y < self.clip_top || r.bottom() > self.band_top {
            return;
        }
        let (x, y, w, h) = (r.x, r.y, r.w as i32, r.h as i32);
        // Vanilla `EditBox`: clip background, text, and `RenderType.guiTextHighlight()`
        // selection box to the widget bounds.
        self.list.push_scissor(self.phys(r));
        let sprite = if focused {
            megu_core::ui_contract::SpriteId::TextFieldHighlighted
        } else {
            megu_core::ui_contract::SpriteId::TextField
        };
        let textured = self.gui_atlas.is_some_and(|atlas| atlas.has(sprite));
        if textured {
            if let Some(v) = self.vis(lr(x, y, w, h)) {
                self.list
                    .sprite_scaled(self.phys(v), sprite, self.s.max(1) as u32);
            }
        } else {
            self.fill(x, y, w, h, UiColor::rgb(0, 0, 0));
            self.border(
                x,
                y,
                w,
                h,
                if focused {
                    pal::BUTTON_BORDER_HOVER
                } else {
                    pal::TEXT_DIM
                },
            );
        }
        // Vanilla `EditBox`: text starts at `x + 4`, `#E0E0E0` text color.
        let pad = 4;
        let ty = y + (h - 8) / 2;
        if content.is_empty() && !focused {
            if !placeholder.is_empty() {
                self.text(x + pad, ty, 1, pal::TEXT_DIM, placeholder);
            }
        } else {
            let shown = if focused {
                format!("{content}_")
            } else {
                content.to_string()
            };
            let max_px = (w - 2 * pad).max(0) as usize;
            let clipped = crate::draw::first_px(&shown, max_px);
            self.text(x + pad, ty, 1, UiColor::rgb(0xE0, 0xE0, 0xE0), clipped);
            if focused && self.state.side_effects.text_selection_all && !content.is_empty() {
                // Vanilla `EditBox.renderHighlight`: `fill(RenderType.guiTextHighlight(), ..., -16776961)`.
                let sel_w = ((content.chars().count() as i32) * 6).max(6).min((w - 8).max(0));
                self.list.fill_gradient_layer(
                    self.phys(lr(x + 4, y + 5, sel_w, 10)),
                    UiColor::rgba(0, 0, 255, 255),
                    UiColor::rgba(0, 0, 255, 255),
                    crate::draw::UiRenderLayer::GuiTextHighlight,
                );
            }
        }
        self.list.pop_scissor();
        self.region(id, r);
    }

    /// Vanilla 1.21.1 `Screen.renderMenuBackground`: the translucent 25 %
    /// black tile (`gui/menu_background.png` / `inworld_menu_background.png`,
    /// uniform `rgba(0, 0, 0, 64)`) drawn over the blurred panorama or live
    /// 3D world.
    pub(crate) fn menu_background(&mut self) {
        let sprite = megu_core::ui_contract::SpriteId::MenuBackground;
        if self.gui_atlas.is_some_and(|atlas| atlas.has(sprite)) {
            if let Some(r) = self.vis(lr(0, 0, self.w, self.h)) {
                self.list
                    .sprite_scaled(self.phys(r), sprite, self.s.max(1) as u32);
            }
        } else {
            // Vanilla `Screen.renderTransparentBackground`: `fillGradient(0, 0, w, h, -1072689136, -804253680)`.
            self.fill_gradient(0, 0, self.w, self.h, UiColor::rgba(16, 16, 16, 192), UiColor::rgba(16, 16, 16, 208));
        }
    }

    /// Vanilla 1.21.1 `AbstractSelectionList` / `HeaderAndFooterLayout`
    /// separator rule: 2px `header_separator.png` (top white α0.20, bottom
    /// black α0.75) or `footer_separator.png` (flipped).
    pub(crate) fn separator_rule(&mut self, y: i32, footer: bool) {
        let sprite = if footer {
            megu_core::ui_contract::SpriteId::FooterSeparator
        } else {
            megu_core::ui_contract::SpriteId::HeaderSeparator
        };
        if self.gui_atlas.is_some_and(|atlas| atlas.has(sprite)) {
            if let Some(r) = self.vis(lr(0, y, self.w, 2)) {
                self.list
                    .sprite_scaled(self.phys(r), sprite, self.s.max(1) as u32);
            }
        } else {
            let (top_c, bot_c) = if footer {
                (UiColor::rgba(0, 0, 0, 191), UiColor::rgba(255, 255, 255, 51))
            } else {
                (UiColor::rgba(255, 255, 255, 51), UiColor::rgba(0, 0, 0, 191))
            };
            self.fill(0, y, self.w, 1, top_c);
            self.fill(0, y + 1, self.w, 1, bot_c);
        }
    }

    /// Vanilla 1.21.1 `AbstractSelectionList.renderListBackground` +
    /// `renderListSeparators`: dark translucent `menu_list_background`
    /// (`rgba(0, 0, 0, 112)`) across `list_top..list_bottom` flanked by 2px
    /// `header_separator` at `list_top - 2` and `footer_separator` at
    /// `list_bottom`.
    pub(crate) fn list_chrome(&mut self, list_top: i32, list_bottom: i32) {
        if list_bottom <= list_top {
            return;
        }
        let sprite = megu_core::ui_contract::SpriteId::MenuListBackground;
        if self.gui_atlas.is_some_and(|atlas| atlas.has(sprite)) {
            if let Some(r) = self.vis(lr(0, list_top, self.w, list_bottom - list_top)) {
                self.list
                    .sprite_scaled(self.phys(r), sprite, self.s.max(1) as u32);
            }
        } else {
            self.fill(
                0,
                list_top,
                self.w,
                list_bottom - list_top,
                UiColor::rgba(0, 0, 0, 112),
            );
        }
        self.separator_rule(list_top - 2, false);
        self.separator_rule(list_bottom, true);
    }

    pub(crate) fn panel(&mut self, x: i32, y: i32, w: i32, h: i32) {
        self.fill(x, y, w, h, pal::PANEL);
        self.border(x, y, w, h, pal::PANEL_BORDER);
    }

    /// Progress bar clipped to the viewport like `fill`/`border`.
    pub(crate) fn progress(&mut self, r: UiRect, frac: f32, fill: UiColor, back: UiColor, border: UiColor) {
        if let Some(r) = self.vis(r) {
            self.list
                .progress_bar(self.phys(r), frac, fill, back, border);
        }
    }

    /// One stone-tile slot: the `container/slot` sprite when the host
    /// atlas is packed, otherwise the same recessed square drawn
    /// procedurally. The world list's 32×32 icon cell uses it.
    pub(crate) fn slot_tile(&mut self, x: i32, y: i32, size: i32) {
        let sprite = megu_core::ui_contract::SpriteId::Slot;
        if self.gui_atlas.is_some_and(|atlas| atlas.has(sprite)) {
            if let Some(r) = self.vis(lr(x, y, size, size)) {
                self.list
                    .sprite_scaled(self.phys(r), sprite, self.s.max(1) as u32);
            }
            return;
        }
        self.fill(x, y, size, size, pal::SLOT);
        self.border(x, y, size, size, pal::PANEL_BORDER);
    }

    /// Resolve a Vanilla 1.21.1 translation key from the live loaded language
    /// table (all 145 `pack.mcmeta` locales), falling back to Megu's built-in
    /// English/Japanese string when no asset table is loaded.
    pub(crate) fn vtr(&self, key: &str, en: &'a str, ja: &'a str) -> &'a str {
        self.state.translate(key, tr(self.lang, en, ja))
    }

    /// Vanilla `options.generic_value` (`%s: %s`) formatted against the live
    /// language table.
    pub(crate) fn vopt_value(&self, key: &str, en: &str, ja: &str, value: &str) -> String {
        let label = self.state.translate(key, tr(self.lang, en, ja));
        self.state
            .translate_fmt("options.generic_value", "%s: %s", &[label, value])
    }

    /// Vanilla `options.percent_value` (`%s: %s%%`) formatted against the live
    /// language table.
    pub(crate) fn vopt_percent(&self, key: &str, en: &str, ja: &str, pct: i32) -> String {
        let label = self.state.translate(key, tr(self.lang, en, ja));
        let pct_str = pct.to_string();
        self.state
            .translate_fmt("options.percent_value", "%s: %s%%", &[label, &pct_str])
    }

    /// Vanilla `options.on` / `options.off` when a live language table is
    /// loaded; keeps bare `ON`/`OFF` when headless/untranslated so existing
    /// layout unit tests stay byte-identical.
    pub(crate) fn vonoff(&self, value: bool) -> &'a str {
        if self.state.translations.is_empty() {
            onoff(value)
        } else if value {
            self.vtr("options.on", "ON", "オン")
        } else {
            self.vtr("options.off", "OFF", "オフ")
        }
    }
}

impl Ctx<'_> {
    /// Button whose caption is one bilingual literal.
    pub(crate) fn tr_btn(&mut self, id: WidgetId, r: UiRect, en: &str, ja: &str) {
        self.btn(id, r, tr(self.lang, en, ja));
    }

    /// [`Ctx::tr_btn`] without the reserved-band check — footer chrome.
    pub(crate) fn tr_button_unchecked(&mut self, id: WidgetId, r: UiRect, en: &str, ja: &str) {
        self.button_unchecked(id, r, tr(self.lang, en, ja), true);
    }

    /// Up / `a-b` counter / Down pager chrome of one scrolling list
    /// panel, anchored to its `x`, `w` and row `y` in logical px.
    pub(crate) fn pager(
        &mut self,
        x: i32,
        w: i32,
        y: i32,
        up: WidgetId,
        down: WidgetId,
        span: (usize, usize),
    ) {
        let lang = self.lang;
        self.btn(up, lr(x + 4, y, 60, 16), tr(lang, "Up", "上"));
        self.ctext(
            x + w / 2,
            y + 4,
            1,
            pal::TEXT_DIM,
            &format!("{}-{}", span.0, span.1),
        );
        self.btn(down, lr(x + w - 64, y, 60, 16), tr(lang, "Down", "下"));
    }

    /// The `●` dirty marker drawn just right of a settings widget whose
    /// value differs from the session-open snapshot. Kept out of the
    /// widget label so button text stays byte-identical; off-viewport
    /// dots are dropped by [`Ctx::text`] like any other draw command.
    pub(crate) fn dirty_dot(&mut self, key: SettingKey, x: i32, y: i32) {
        // `Ctx::text` honours `clip_top` but not `band_top`; a dirty
        // marker beside a scrolled-out row must not bleed into the
        // footer band.
        if y < self.clip_top || y + 8 > self.band_top {
            return;
        }
        if self.state.is_setting_dirty(key) {
            self.text(x, y, 1, pal::WARNING, "●");
        }
    }
}
