// SPDX-License-Identifier: LGPL-3.0-or-later
#![forbid(unsafe_code)]

//! Bytecode-exact Vanilla 1.21.1 interactive control & tooltip geometry:
//! - `AbstractSliderButton` (`setValueFromMouse`, `keyPressed`, 8px handle inset)
//! - `AbstractSelectionList` (`SCROLLBAR_WIDTH = 6`, thumb clamp `32..=h-8`, drag & wheel)
//! - `TooltipRenderUtil.renderTooltipBackground` (3px outward frame + 1px lips + purple gradient)

use crate::draw::{UiColor, UiDrawList, UiRect};

/// Vanilla `AbstractSliderButton` handle width in logical px (`AbstractSliderButton.java:76`).
pub const VANILLA_SLIDER_HANDLE_W: i32 = 8;
/// Half handle width (`4` logical px) used by `AbstractSliderButton.setValueFromMouse:119`.
pub const VANILLA_SLIDER_HALF_HANDLE: i32 = 4;

/// Vanilla `AbstractSelectionList.SCROLLBAR_WIDTH = 6` (`AbstractSelectionList.java:32`).
pub const VANILLA_SCROLLBAR_W: i32 = 6;
/// Minimum scrollbar thumb height (`Mth.clamp(h*h/maxPos, 32, h-8)`).
pub const VANILLA_SCROLLBAR_MIN_THUMB: i32 = 32;

/// Vanilla `AbstractSliderButton.setValueFromMouse` (`AbstractSliderButton.java:119`):
/// `clamp((mouseX - (x + 4*s)) / (width - 8*s), 0.0, 1.0)`.
///
/// Keeping the 4px-per-side handle inset ensures the 8px knob stays centered under
/// the cursor across the full travel and naturally reaches `0.0` / `1.0` at the
/// track stops instead of requiring a pixel-perfect outer-border click.
#[inline]
pub fn slider_value_from_pointer(x: i32, rect: UiRect, scale: u32) -> f32 {
    let s = scale.max(1) as i32;
    let half_handle = VANILLA_SLIDER_HALF_HANDLE * s;
    let travel = rect.w as i32 - VANILLA_SLIDER_HANDLE_W * s;
    if travel <= 0 {
        return ((x - rect.x) as f32 / rect.w.max(1) as f32).clamp(0.0, 1.0);
    }
    ((x - (rect.x + half_handle)) as f32 / travel as f32).clamp(0.0, 1.0)
}

/// Vanilla `AbstractSliderButton.keyPressed` (`AbstractSliderButton.java:111`):
/// Left/Right arrow step is `1.0 / (width - 8)` in logical pixels.
#[inline]
pub fn slider_key_step(rect_w: u32, scale: u32) -> f32 {
    let logical_w = (rect_w / scale.max(1)) as i32;
    1.0 / (logical_w - VANILLA_SLIDER_HANDLE_W).max(1) as f32
}

/// Vanilla `AbstractSelectionList` scrollbar thumb `(thumb_y, thumb_h)`
/// (`AbstractSelectionList.java:183-185`):
/// `thumb_h = clamp(h * h / (h + max_scroll), min(32, h - 8), h - 8)`.
#[inline]
pub fn scrollbar_thumb(track_y: i32, track_h: i32, max_scroll: i32, scroll: i32) -> (i32, i32) {
    if track_h <= 0 || max_scroll <= 0 {
        return (track_y, track_h.max(0));
    }
    let thumb_max = (track_h - 8).max(8.min(track_h));
    let thumb_min = VANILLA_SCROLLBAR_MIN_THUMB.min(thumb_max);
    let content_h = (track_h + max_scroll).max(1);
    let thumb_h = ((track_h as i64 * track_h as i64) / content_h as i64)
        .clamp(thumb_min as i64, thumb_max as i64) as i32;
    let travel = (track_h - thumb_h).max(1);
    let thumb_y = track_y + (scroll.clamp(0, max_scroll) * travel) / max_scroll.max(1);
    (thumb_y, thumb_h)
}

/// Maps a pointer `y` along a physical scrollbar `track_rect` to a scroll offset
/// in `0..=max_scroll`, centering the drag handle under the cursor.
#[inline]
pub fn scrollbar_scroll_from_pointer(y: i32, track_rect: UiRect, max_scroll: i32, scale: u32) -> usize {
    if max_scroll <= 0 || track_rect.h == 0 {
        return 0;
    }
    let s = scale.max(1) as i32;
    let logical_h = (track_rect.h as i32 / s).max(1);
    let (_, thumb_h_logical) = scrollbar_thumb(0, logical_h, max_scroll, 0);
    let thumb_h_phys = thumb_h_logical * s;
    let travel = (track_rect.h as i32 - thumb_h_phys).max(1);
    let frac = ((y - (track_rect.y + thumb_h_phys / 2)) as f32 / travel as f32).clamp(0.0, 1.0);
    (frac * max_scroll as f32).round() as usize
}

/// Vanilla `TooltipRenderUtil.renderTooltipBackground(gg, x, y, content_w, content_h, z)`
/// (`TooltipRenderUtil.java:19-53`):
/// - Expands `3px` outward around `(x, y, content_w, content_h)` -> `(x-3, y-3, w+6, h+6)`
/// - Draws 1px top/bottom/left/right outer background lips (`0xF0100010`)
/// - Draws vertical purple gradient border (`0x505000FF -> 0x5028007F`)
pub fn draw_vanilla_tooltip_background(
    x: i32,
    y: i32,
    content_w: i32,
    content_h: i32,
    out: &mut UiDrawList,
) {
    let bx = x - 3;
    let by = y - 3;
    let bw = (content_w + 6).max(2) as u32;
    let bh = (content_h + 6).max(2) as u32;
    let bg = UiColor::rgba(16, 0, 16, 240);
    let border_top = UiColor::rgba(80, 0, 255, 80);
    let border_bot = UiColor::rgba(40, 0, 127, 80);

    // Outer 1px horizontal lips + main fill + outer 1px vertical lips (`TooltipRenderUtil.java:24-28`)
    out.fill_rect(UiRect::new(bx, by - 1, bw, 1), bg);
    out.fill_rect(UiRect::new(bx, by + bh as i32, bw, 1), bg);
    out.fill_rect(UiRect::new(bx, by, bw, bh), bg);
    out.fill_rect(UiRect::new(bx - 1, by, 1, bh), bg);
    out.fill_rect(UiRect::new(bx + bw as i32, by, 1, bh), bg);

    // Inner 1px purple gradient frame (`TooltipRenderUtil.java:32-37`)
    if bh >= 3 {
        out.fill_gradient(UiRect::new(bx, by + 1, 1, bh - 2), border_top, border_bot);
        out.fill_gradient(UiRect::new(bx + bw as i32 - 1, by + 1, 1, bh - 2), border_top, border_bot);
    }
    out.fill_rect(UiRect::new(bx, by, bw, 1), border_top);
    out.fill_rect(UiRect::new(bx, by + bh as i32 - 1, bw, 1), border_bot);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slider_pointer_respects_vanilla_8px_handle_inset() {
        let r = UiRect::new(100, 20, 150, 20);
        // At x + 4 -> exact 0.0; at x + w - 4 -> exact 1.0; center -> exact 0.5
        assert_eq!(slider_value_from_pointer(104, r, 1), 0.0);
        assert_eq!(slider_value_from_pointer(246, r, 1), 1.0);
        assert!((slider_value_from_pointer(175, r, 1) - 0.5).abs() < 1e-6);
        // Scaled 2x device pixels: inset is 8px per side, travel = 300 - 16 = 284
        let r2 = UiRect::new(200, 40, 300, 40);
        assert_eq!(slider_value_from_pointer(208, r2, 2), 0.0);
        assert_eq!(slider_value_from_pointer(492, r2, 2), 1.0);
    }

    #[test]
    fn scrollbar_thumb_matches_vanilla_clamp_32_to_h_minus_8() {
        let (y0, h0) = scrollbar_thumb(33, 200, 400, 0);
        assert_eq!(y0, 33);
        assert_eq!(h0, 66); // 200*200 / 600 = 66
        let (y_end, h_end) = scrollbar_thumb(33, 200, 400, 400);
        assert_eq!(h_end, 66);
        assert_eq!(y_end, 33 + (200 - 66));
        // Tiny content ratio clamps to 32px floor
        let (_, h_min) = scrollbar_thumb(33, 200, 5000, 0);
        assert_eq!(h_min, 32);
    }

    #[test]
    fn tooltip_background_emits_exact_9_vanilla_primitives() {
        let mut dl = UiDrawList::new();
        draw_vanilla_tooltip_background(260, 235, 42, 8, &mut dl);
        assert_eq!(dl.commands.len(), 9);
    }
}
