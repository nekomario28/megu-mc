// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla word wrapping (`StringSplitter`) driven through the production text
//! layout, not through an isolated helper.
//!
//! Every assertion reads the pen the screens read — [`text_width`],
//! [`glyph_advance`], `wrap_text_px` (the tooltip/overlay wrap) and
//! [`layout_screen`] with `Screen::InGameHud` (the chat rows actually drawn) —
//! against the installed provider advance table. The table is process-wide, so
//! the tests in this binary serialize on [`PIPELINE`].
//!
//! The bytecode contract being pinned (`StringSplitter` / `LineBreakFinder`,
//! `audit/gfx-font-text-shaping-jar-audit-20261129.md` TXT-WRAP-1/2):
//!
//! * rows break at the last space and the breaking space is consumed, so no
//!   row starts or ends with a separator and no word is cut while a space is
//!   available;
//! * only a word wider than the budget falls back to `breakHere(index)` — the
//!   overflowing glyph opens the next row;
//! * the running width is a `float` compared strictly, and the check arms only
//!   after a non-zero advance, so a row can end exactly on the budget and a
//!   zero-width joiner cannot open one;
//! * chat wraps at `ChatComponent.getWidth()` (320 px at the shipped setting),
//!   rows step by `getLineHeight()` (9 px) and the window is
//!   `getHeight()/getLineHeight()` rows tall (20).

use std::sync::{Mutex, MutexGuard};

use megu_client_ui::draw::{
    clear_text_metrics, glyph_advance, install_text_metrics, palette, text_width, TextMetrics,
    UiCommand,
};
use megu_client_ui::layout::layout_screen;
use megu_client_ui::state::{Screen, UiState};
use megu_client_ui::vanilla_metrics as vm;
use megu_client_ui::vanilla_widgets::wrap_text_px;

/// Serializes the process-wide advance table the production path reads.
static PIPELINE: Mutex<()> = Mutex::new(());

fn pipeline() -> MutexGuard<'static, ()> {
    PIPELINE.lock().unwrap_or_else(|error| error.into_inner())
}

/// The shipped provider chain's advances for the fixture alphabet: Latin
/// bitmap cells at 6 px, the `space` provider's 4 px, a zero-width joiner's 0,
/// and the 16-px Unihex cell's `width / 2 + 1 = 9` for kana.
fn installed_table() -> TextMetrics {
    let mut metrics = TextMetrics::vanilla().with_advance('\u{200c}', 0);
    for c in "abcdef".chars() {
        metrics = metrics.with_advance(c, 6);
    }
    metrics.with_advance(' ', 4).with_advance('あ', 9)
}

fn hud(lines: &[&str]) -> UiState {
    let mut ui = UiState::new();
    ui.screen = Screen::InGameHud;
    ui.hud.chat_lines = lines.iter().map(|line| (*line).to_owned()).collect();
    ui
}

/// The chat rows the HUD actually painted, top row first, with the physical
/// scale folded out: `(logical y, text)`.
fn chat_rows(ui: &UiState, w: u32, h: u32) -> Vec<(i32, String)> {
    let scale = ui.effective_scale(h) as i32;
    let (draw, _) = layout_screen(ui, w, h);
    let chat_x = 4 * scale;
    let mut rows: Vec<(i32, String)> = draw
        .commands
        .iter()
        .filter_map(|cmd| match cmd {
            UiCommand::Text {
                x,
                y,
                scale: cmd_scale,
                color,
                text,
                ..
            } if *x == chat_x && *color == palette::TEXT && *cmd_scale == scale as u32 => {
                (!text.is_empty()).then(|| (*y / scale, text.clone()))
            }
            _ => None,
        })
        .collect();
    rows.sort_by_key(|(y, _)| *y);
    rows
}

/// Chat window width the splitter wraps against (`ChatComponent.getWidth`).
const CHAT_WINDOW_PX: usize = 320;

/// Thirteen 4-letter words = 360 px: wider than the 320 px chat window, so the
/// splitter must produce two rows.
const WIDE: &str = "aaaa bbbb cccc dddd eeee ffff aaaa bbbb cccc dddd eeee ffff aaaa";
/// [`WIDE`]'s first row: the eleven words up to 304 px.
const WIDE_HEAD: &str = "aaaa bbbb cccc dddd eeee ffff aaaa bbbb cccc dddd eeee";
/// [`WIDE`]'s second row: what is left after the consumed break space.
const WIDE_TAIL: &str = "ffff aaaa";

/// Newer one-row messages under a wrapped one. They lift its rows above the
/// vitals band the HUD shortens chat rows in, so the width assertions below
/// measure the chat window budget itself.
const LIFTERS: [&str; 3] = ["<Steve> x", "<Alex> x", "<Megu> x"];

fn chat_with(message: &str) -> UiState {
    let mut lines = vec![message];
    lines.extend(LIFTERS);
    hud(&lines)
}

#[test]
fn words_break_at_the_last_space_and_the_breaking_space_is_consumed() {
    let _guard = pipeline();
    install_text_metrics(installed_table());

    // Vanilla's fixture: 6-px letters, 4-px space, so 44 px holds two words
    // but not the third.
    assert_eq!(text_width("aaaa bbbb", 1), 52);
    let rows = wrap_text_px("aaaa bbbb cccc", 44);
    assert_eq!(
        rows,
        ["aaaa", "bbbb", "cccc"],
        "the splitter must break at the last space, not mid-word"
    );
    for (i, row) in rows.iter().enumerate() {
        assert!(
            !row.starts_with(' ') && !row.ends_with(' '),
            "row {i} kept the consumed separator: {row:?}"
        );
        assert!(
            text_width(row, 1) as usize <= 44,
            "row {i} overflows its budget: {row:?} = {} px",
            text_width(row, 1)
        );
    }
    // Only the consumed separators are missing from the reassembled text.
    assert_eq!(rows.join(" "), "aaaa bbbb cccc");

    // The greedy per-character walk this replaced emitted mid-word rows such
    // as ["aaaa bb", "b cccc"], which is exactly what the assertions above
    // reject.
    assert_ne!(rows, ["aaaa bb", "b cccc"]);

    clear_text_metrics();
}

#[test]
fn overwide_word_hard_breaks_before_the_overflowing_glyph() {
    let _guard = pipeline();
    install_text_metrics(installed_table());

    // No space to break at: seven glyphs fill 42 px, the eighth would be 48,
    // so `breakHere(index)` opens the next row with it.
    assert_eq!(wrap_text_px("aaaaaaaaaaaa", 44), ["aaaaaaa", "aaaaa"]);

    // Strict `>`: a row may end exactly on the budget.
    assert_eq!(wrap_text_px("aaaaaa", 36), ["aaaaaa"]);
    assert_eq!(wrap_text_px("aaaaaaa", 36), ["aaaaaa", "a"]);

    // The width check only arms after a non-zero advance, so a zero-width
    // joiner can never open a row — it rides along on the first row instead.
    assert_eq!(wrap_text_px("\u{200c}aaa", 6), ["\u{200c}a", "a", "a"]);

    clear_text_metrics();
}

#[test]
fn chat_messages_wrap_into_rows_inside_the_chat_window() {
    let _guard = pipeline();
    install_text_metrics(installed_table());

    assert_eq!(
        text_width(WIDE, 1),
        360,
        "fixture must be wider than the chat window"
    );
    let ui = chat_with(WIDE);
    let rows = chat_rows(&ui, 1280, 720);

    // The wrapped message's 2 rows above the three one-row messages.
    assert_eq!(rows.len(), 5, "drawn chat rows: {rows:?}");
    let texts: Vec<&str> = rows.iter().map(|(_, text)| text.as_str()).collect();
    assert_eq!(
        texts,
        [WIDE_HEAD, WIDE_TAIL, LIFTERS[0], LIFTERS[1], LIFTERS[2]]
    );
    assert_eq!(texts.join(" "), ui.hud.chat_lines.join(" "));

    for (y, text) in &rows {
        let width = text_width(text, 1) as usize;
        assert!(
            width <= CHAT_WINDOW_PX,
            "chat row {text:?} at y={y} is {width} px, past the {CHAT_WINDOW_PX} px window"
        );
    }

    // Rows step by `ChatComponent.getLineHeight()` (9 px), not by the old
    // 10 px HUD rhythm, and the window is `getHeight()/getLineHeight()` rows.
    let pitch = vm::chat_line_height(vm::CHAT_LINE_SPACING_DEFAULT);
    assert_eq!(pitch, 9);
    assert_eq!(
        vm::chat_visible_rows(
            vm::chat_window_height(vm::CHAT_HEIGHT_SETTING_DEFAULT),
            pitch
        ),
        20
    );
    for pair in rows.windows(2) {
        assert_eq!(
            pair[1].0 - pair[0].0,
            pitch,
            "row pitch must be the line height: {:?} then {:?}",
            pair[0].1,
            pair[1].1
        );
    }
    // The newest row sits at Vanilla `ChatComponent.render`'s baseline
    // (`guiHeight - 40 - lineHeight`, i.e. `hy - 18 - pitch`) in logical px.
    let scale = ui.effective_scale(720) as i32;
    let logical_h = (720 + scale - 1) / scale;
    assert_eq!(rows.last().unwrap().0, logical_h - 40 - pitch);

    clear_text_metrics();
}

#[test]
fn an_unbroken_chat_word_wraps_instead_of_running_past_the_window() {
    let _guard = pipeline();
    install_text_metrics(installed_table());

    // 60 letters = 360 px: 53 glyphs (318 px) fill the window and the rest
    // hard-breaks, where the old path emitted one 360 px row and clipped it by
    // the viewport's 8-px cell count.
    let word = "a".repeat(60);
    let rows = chat_rows(&chat_with(&word), 1280, 720);
    let texts: Vec<&str> = rows.iter().map(|(_, text)| text.as_str()).collect();
    assert_eq!(texts.len(), 5, "drawn chat rows: {texts:?}");
    assert_eq!(texts[0], "a".repeat(53));
    assert_eq!(texts[1], "a".repeat(7));
    assert_eq!(texts[0].len() + texts[1].len(), 60);
    for text in &texts {
        assert!(text_width(text, 1) as usize <= CHAT_WINDOW_PX);
    }

    clear_text_metrics();
}

#[test]
fn a_newline_in_a_chat_message_becomes_a_second_row() {
    let _guard = pipeline();
    install_text_metrics(installed_table());

    let rows = chat_rows(&hud(&["aaaa\nbbbb"]), 1280, 720);
    let texts: Vec<&str> = rows.iter().map(|(_, text)| text.as_str()).collect();
    assert_eq!(
        texts,
        ["aaaa", "bbbb"],
        "an embedded newline is a hard row break, never flattened into one row"
    );

    // Any *other* control character stays flattened, so a hostile packet
    // string cannot wrap the HUD.
    let texts: Vec<String> = chat_rows(&hud(&["aa\u{7}aa"]), 1280, 720)
        .into_iter()
        .map(|(_, text)| text)
        .collect();
    assert_eq!(texts, ["aa aa"]);

    clear_text_metrics();
}

#[test]
fn cjk_rows_use_the_installed_unihex_advance() {
    let _guard = pipeline();
    install_text_metrics(installed_table());

    // A 16-px Unihex glyph advances `width / 2 + 1` = 9 px, so the 320 px
    // window holds 35 glyphs — a 12-px full-width cell guess would hold 26.
    assert_eq!(glyph_advance('あ'), 9);
    assert_eq!(text_width("ああ", 1), 18);

    let kana = "あ".repeat(40);
    let rows = chat_rows(&chat_with(&kana), 1280, 720);
    let texts: Vec<&str> = rows.iter().map(|(_, text)| text.as_str()).collect();
    assert_eq!(texts.len(), 5, "drawn chat rows: {texts:?}");
    assert_eq!(texts[0].chars().count(), 35);
    assert_eq!(texts[1].chars().count(), 5);
    assert_eq!(
        texts[0].chars().count() + texts[1].chars().count(),
        kana.chars().count(),
        "no kana lost between the rows"
    );
    for text in &texts {
        assert!(text_width(text, 1) as usize <= CHAT_WINDOW_PX);
    }
    for text in &texts[..2] {
        assert_eq!(
            text_width(text, 1),
            9 * text.chars().count() as u32,
            "the row is measured with the Unihex advance, not an 8-px cell"
        );
    }

    clear_text_metrics();
}
