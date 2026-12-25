// SPDX-License-Identifier: LGPL-3.0-or-later
//! Glyph-budget truncation and chat run/row wrapping helpers.

use crate::state::{ChatTrustBadge, HudState};
use crate::draw::text_width;
use crate::hud_widgets::ChatLine;

/// Visible row window of a fixed-height scrolling list panel:
/// `(visible rows, clamped first index)`. The pager chrome reserves one
/// extra row once the list overflows.
pub(crate) fn list_window(body_h: i32, row_h: i32, len: usize, scroll: usize) -> (usize, usize) {
    let mut visible = (body_h / row_h) as usize;
    if len > visible {
        visible = ((body_h - 18) / row_h).max(0) as usize;
    }
    (visible, scroll.min(len.saturating_sub(visible)))
}

pub(crate) fn first_chars(text: &str, limit: usize) -> &str {
    crate::draw::first_cells(text, limit)
}

/// Flatten control characters and clip `text` to `budget`, measured in
/// whatever unit `advance` reports for each glyph.
///
/// Both HUD truncators are this one loop: [`write_hud_str`] budgets in glyph
/// **cells** and [`hud_row`] in painted logical **px**. Cutting on the same
/// per-glyph unit the painter advances by is what keeps a "clipped" line
/// inside its budget — counting `char`s instead handed a CJK string twice
/// the cells it was allotted (12 px of pen per 8 px of budget), so a
/// hostile packet string could run out of its panel, and the actionbar even
/// started left of the viewport because its centred rect is
/// `cx - width / 2`.
fn clip_glyph_run(text: &str, budget: usize, advance: impl Fn(char) -> usize, out: &mut String) {
    out.clear();
    let mut used = 0usize;
    for c in text.chars() {
        let c = if c.is_control() { ' ' } else { c };
        let step = advance(c);
        if used + step > budget {
            break;
        }
        used += step;
        out.push(c);
    }
}

/// Host-supplied text (boss names, chat, actionbar, mod names, player
/// names): flatten control characters — a `\n` inside a hostile packet
/// string must never wrap the HUD — then clip to `limit` glyph cells.
pub(crate) fn hud_str(text: &str, limit: usize) -> String {
    let mut out = String::new();
    write_hud_str(text, limit, &mut out);
    out
}

/// Flatten control characters and clip to `limit` **glyph cells**.
///
/// The budget is a cell budget, not a character budget: every caller derives
/// `limit` from a pixel width as `px / 8`, i.e. one 8-px cell per unit, and a
/// full-width glyph occupies *two* cells. Cutting on
/// [`crate::draw::glyph_cells`] is the same rule
/// [`crate::draw::first_cells`] applies, so the budget means what it says and
/// the painted advance stays inside `limit * 8` px.
pub(crate) fn write_hud_str(text: &str, limit: usize, out: &mut String) {
    clip_glyph_run(text, limit, |c| crate::draw::glyph_cells(c) as usize, out);
}

/// One wrapped chat row, clipped to `budget_px` logical px.
///
/// The word breaks are already decided by [`crate::draw::split_lines`] at the
/// chat window width; a row that runs into another HUD element (vitals column,
/// actionbar, subtitle row) is shortened here instead of being re-wrapped, so
/// moving a subtitle never moves a line break. Control characters other than
/// the `'\n'` the splitter consumed are flattened: a hostile packet string must
/// not reach the painter.
pub(crate) fn hud_row(text: &str, budget_px: usize) -> String {
    let mut out = String::new();
    clip_glyph_run(
        text,
        budget_px,
        |c| crate::draw::glyph_advance(c) as usize,
        &mut out,
    );
    out
}

/// One style run's slice inside a painted chat row.
pub(crate) struct HudChatRun {
    /// Index into the line's `ChatLine::spans`.
    pub(crate) span: usize,
    /// Pen offset from the row's text origin, logical px.
    pub(crate) x: i32,
    pub(crate) text: String,
}

/// One painted chat row.
///
/// `runs` carries the span slices when the styled log supplied them; `text` is
/// what those runs spell (and the whole row when they did not). `line_index`
/// points back into `hud.chat_input.screen_lines`, which is how a click or a
/// hover resolves the run's `clickEvent` / `hoverEvent` / `insertion`.
pub(crate) struct HudChatRow {
    pub(crate) line_index: usize,
    pub(crate) text: String,
    pub(crate) runs: Vec<HudChatRun>,
    pub(crate) y: i32,
    pub(crate) width: i32,
    pub(crate) badge: Option<ChatTrustBadge>,
}

/// One chat run resolved from a logical-px point — Vanilla
/// `Screen.handleComponentClicked`'s result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChatSpanHit {
    /// Index into `hud.chat_lines` / `hud.chat_input.screen_lines`.
    pub line_index: usize,
    /// Index into that line's `ChatLine::spans`.
    pub span_index: usize,
}

/// Logical-px x of every chat row's text origin (`ChatComponent`'s 4 px inset).
pub(crate) const CHAT_TEXT_X: i32 = 4;

/// The styled chat log, only while it is index-parallel to `hud.chat_lines`.
///
/// A mirror that fell out of step would attach one message's `clickEvent` to
/// another message's glyphs, so a mismatch means "no styles", never "best
/// guess".
pub(crate) fn chat_span_lines(hud: &HudState) -> Option<&[ChatLine]> {
    let styled = &hud.chat_input.screen_lines;
    (!styled.is_empty() && styled.len() == hud.chat_lines.len()).then_some(styled.as_slice())
}

/// The wrapped rows of one chat line: style runs when the styled log supplied
/// them, else one plain run per `split_lines` piece.
///
/// A styled entry with no spans (a line the host recorded before the component
/// decoded, or a debug-chord line) is the plain path, never an empty row.
pub(crate) fn chat_wrapped_rows<'a>(
    styled: Option<&'a ChatLine>,
    line: &'a str,
    window_px: usize,
) -> Vec<Vec<(usize, &'a str)>> {
    match styled.filter(|styled| !styled.spans.is_empty()) {
        Some(styled) => wrap_chat_runs(styled, window_px as i32),
        None => crate::draw::split_lines(line, window_px)
            .into_iter()
            .map(|piece| vec![(0usize, piece)])
            .collect(),
    }
}

/// Wrap one styled line to `max_px`, keeping every piece attached to the span
/// index it came from.
///
/// The word-break rule is the same pen advance [`crate::draw::first_px`] uses,
/// so a styled line breaks exactly where the plain one would.
pub(crate) fn wrap_chat_runs<'a>(line: &'a ChatLine, max_px: i32) -> Vec<Vec<(usize, &'a str)>> {
    let max_px = max_px.max(1) as usize;
    let mut rows: Vec<Vec<(usize, &'a str)>> = vec![Vec::new()];
    let mut used = 0usize;
    for (index, span) in line.spans.iter().enumerate() {
        let mut rest = span.text.as_str();
        while !rest.is_empty() {
            let room = max_px.saturating_sub(used);
            if room == 0 {
                rows.push(Vec::new());
                used = 0;
                continue;
            }
            let mut take = crate::draw::first_px(rest, room);
            if take.is_empty() {
                // A single glyph wider than the window: take it whole instead of
                // spinning on a zero-length slice.
                let end = rest.chars().next().map_or(rest.len(), char::len_utf8);
                take = &rest[..end];
            }
            used += text_width(take, 1) as usize;
            if let Some(row) = rows.last_mut() {
                row.push((index, take));
            }
            rest = &rest[take.len()..];
        }
    }
    rows
}

/// Clip one wrapped row to `budget_px` and resolve each piece's pen offset.
///
/// `budget_px` is the width a row is *allowed* to paint: a row that runs into
/// the vitals column, the actionbar or a subtitle is shortened here rather than
/// re-wrapped, so moving another HUD element never moves a chat line break.
pub(crate) fn chat_row_runs(wrapped: &[(usize, &str)], budget_px: i32) -> Vec<HudChatRun> {
    let mut runs: Vec<HudChatRun> = Vec::with_capacity(wrapped.len());
    let mut x = 0i32;
    for &(span, text) in wrapped {
        let room = budget_px - x;
        if room <= 0 {
            break;
        }
        let piece = hud_row(text, room as usize);
        if piece.is_empty() {
            break;
        }
        let width = text_width(&piece, 1) as i32;
        runs.push(HudChatRun {
            span,
            x,
            text: piece,
        });
        x += width;
    }
    runs
}

/// Visible chat-input window plus caret x in logical px, measured with
/// real glyph advances (CJK = 12px, ASCII = 8px at scale 1). The window
/// scrolls just enough to keep the caret inside the box, then admits as
/// much text after the caret as fits.
///
/// Shared with [`crate::hud_widgets`]'s standalone input bar: the caret is a
/// pen position, so both painters must scroll and measure the same way
/// instead of advancing by a fixed cell width.
pub(crate) fn chat_input_window(
    text: &str,
    cursor_chars: usize,
    avail_px: usize,
) -> (String, i32) {
    let chars: Vec<char> = text.chars().collect();
    let cursor = cursor_chars.min(chars.len());
    let width = |slice: &[char]| -> usize {
        slice
            .iter()
            .map(|&c| crate::draw::glyph_advance(c) as usize)
            .sum()
    };
    let mut start = 0usize;
    while start < cursor && width(&chars[start..cursor]) > avail_px.saturating_sub(1) {
        start += 1;
    }
    let mut end = cursor;
    while end < chars.len() && width(&chars[start..=end]) <= avail_px {
        end += 1;
    }
    // If the caret is before the tail, prefer filling unused room with
    // earlier text too; this keeps editing in the middle stable.
    while start > 0 && width(&chars[start - 1..end]) <= avail_px {
        start -= 1;
    }
    (
        chars[start..end].iter().collect(),
        width(&chars[start..cursor]) as i32,
    )
}
