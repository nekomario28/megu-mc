// SPDX-License-Identifier: LGPL-3.0-or-later
//! Shared logical-pixel metrics, the `lr` rect shorthand, and the
//! `OptionsList` cell slots every settings page paints into.

use crate::state::{SettingKey, WidgetId};
use crate::draw::UiRect;
use super::*;

/// Scale one logical-pixel layout rectangle at the physical output boundary.
///
/// HUD geometry is authored and intersected in logical pixels; embedding
/// renderers call this only when converting the final rectangle to physical
/// pixels so drawing, hit testing, occupancy reservations, and overlay
/// placement cannot drift through independently scaled intermediates.
pub fn logical_rect_to_physical(rect: UiRect, scale: i32) -> UiRect {
    let scale = scale.max(1);
    UiRect::new(
        rect.x * scale,
        rect.y * scale,
        (rect.w as i32 * scale).max(0) as u32,
        (rect.h as i32 * scale).max(0) as u32,
    )
}

/// Logical-px rect shorthand for widget call sites.
pub(crate) const fn lr(x: i32, y: i32, w: i32, h: i32) -> UiRect {
    UiRect::new(
        x,
        y,
        if w < 0 { 0 } else { w as u32 },
        if h < 0 { 0 } else { h as u32 },
    )
}

/// Height of the sub-screen header band (`HeaderAndFooterLayout`).
pub(crate) const OPT_HEADER_H: i32 = 33;

/// Height of the sub-screen footer band.
pub(crate) const OPT_FOOTER_H: i32 = 33;

/// `LanguageSelectScreen` (`frd`) reserves a 53px footer band carrying the
/// translation-accuracy warning above `Done`.
pub(crate) const OPT_LANG_FOOTER_H: i32 = 53;

/// `OptionsList.getRowWidth()`.
pub(crate) const OPT_ROW_W: i32 = 310;

/// `OptionsList` item height (25px, 5px of that is the inter-row gutter).
pub(crate) const OPT_ROW_PITCH: i32 = 25;

/// First row's top edge inside the list viewport (`getRowTop()`).
pub(crate) const OPT_ROW_INSET: i32 = 4;

/// First row's top edge on a vanilla 1.21.1 sub-screen: the header band
/// plus `OptionsList`'s own inset, with no tab strip in between. Mirrors
/// `state::OPT_SUB_FIRST_ROW_Y`, which bounds the same viewport.
pub(crate) const OPT_SUB_LIST_TOP: i32 = OPT_HEADER_H + OPT_ROW_INSET;

/// The `150×20` widget size every vanilla options row uses.
pub(crate) const OPT_W: i32 = 150;

pub(crate) const OPT_H: i32 = 20;

/// Key cell width of one Key Binds row (vanilla `KeyBindsList` uses 75).
pub(crate) const KEYBIND_CELL_W: i32 = 75;

/// Per-row `Reset` button width on the Key Binds list.
pub(crate) const KEYBIND_RESET_W: i32 = 44;

/// Advance from one row column to the next: `Entry` adds a flat `160`.
pub(crate) const OPT_COL_ADVANCE: i32 = 160;

/// Width of the `Done` button every options sub-screen puts in its footer.
pub(crate) const OPT_DONE_W: i32 = 200;

/// Width of the list scroller column and its distance right of the row
/// rectangle (`getScrollbarPosition() == rowRight + 10`).
pub(crate) const OPT_SCROLL_W: i32 = 6;

pub(crate) const OPT_SCROLL_GAP: i32 = 10;

/// `LanguageSelectScreen` row metrics (`itemHeight = 18`, row width
/// `220 + 50`).
pub(crate) const OPT_LANG_ROW_H: i32 = 18;

pub(crate) const OPT_LANG_ROW_W: i32 = 270;

/// Left edge of options row `col`: `width / 2 - 155 + col * 160`.
pub(crate) fn opt_col_x(w: i32, col: i32) -> i32 {
    w / 2 - OPT_ROW_W / 2 + col * OPT_COL_ADVANCE
}

/// Top edge of row `i`; `y0` is already the scrolled first-row top.
pub(crate) fn opt_row_y(y0: i32, i: i32) -> i32 {
    y0 + i * OPT_ROW_PITCH
}

/// One `150×20` options cell at row `i`, column `col`.
pub(crate) fn opt_rect(w: i32, y0: i32, i: i32, col: i32) -> UiRect {
    lr(opt_col_x(w, col), opt_row_y(y0, i), OPT_W, OPT_H)
}

/// The `row(i, col)` cell closure every options page body opens with, so a
/// page binds the viewport and its first-row `y0` once instead of repeating
/// the [`opt_rect`] call at each row.
pub(crate) fn row_slots(ctx: &Ctx, y0: i32) -> impl Fn(i32, i32) -> UiRect {
    let w = ctx.w;
    move |i, col| opt_rect(w, y0, i, col)
}

/// Where an options row gets its value from. `Live` rows drive real state
/// and carry the session dirty marker; `Inert` rows are the vanilla layout
/// of an option whose state is not wired yet — same chrome, no hit region.
#[derive(Clone, Copy)]
pub(crate) enum OptSlot {
    Live(WidgetId, SettingKey),
    Inert,
}
