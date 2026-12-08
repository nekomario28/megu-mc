// SPDX-License-Identifier: LGPL-3.0-or-later
#![deny(unsafe_code)]
//! Clean-room models for in-game text entry: the four-line sign editor and
//! the chat/command input line.
//!
//! [`SignEditorState`] mirrors the Vanilla 1.21.1 sign editing surface —
//! four lines of at most [`SIGN_MAX_LINE_CHARS`] characters each — as a
//! pure state machine. [`ChatInputState`] models the Java Edition chat box:
//! a bounded sent-message history with Up/Down recall (including draft
//! restoration), a 256-character buffer, and Tab completion over built-in
//! Vanilla/Megu commands plus the online player list.
//!
//! Both types are UTF-8 safe: every cursor position is maintained on a
//! `char` boundary, so multi-byte input (Japanese, emoji, …) edits and
//! deletes cleanly.

use std::collections::VecDeque;

/// Number of editable lines on a sign.
pub const SIGN_LINE_COUNT: usize = 4;

/// Vanilla sign line cap: 384 px of text at the default glyph advance
/// works out to 45 characters on the clean-room model.
pub const SIGN_MAX_LINE_CHARS: usize = 45;

/// Vanilla chat input cap, in characters (not bytes).
pub const CHAT_MAX_CHARS: usize = 256;

/// Maximum number of sent messages retained for Up/Down recall.
pub const CHAT_HISTORY_CAP: usize = 64;

// ---------------------------------------------------------------------------
// Sign editor
// ---------------------------------------------------------------------------

/// Byte offset of character column `col` inside `s` (`s.len()` when `col`
/// is past the end). Always a `char` boundary.
fn byte_of_char_col(s: &str, col: usize) -> usize {
    s.char_indices()
        .nth(col)
        .map(|(i, _)| i)
        .unwrap_or(s.len())
}

/// Character-column editing state for one sign block face.
///
/// `cursor_col` counts *characters*, not bytes, matching how the vanilla
/// client tracks the caret. `active_line` is always `< SIGN_LINE_COUNT`.
#[derive(Clone, Debug)]
pub struct SignEditorState {
    /// Block position being edited.
    pub pos: (i32, i32, i32),
    /// `true` for the front face, `false` for the back face.
    pub is_front: bool,
    lines: [String; SIGN_LINE_COUNT],
    active_line: usize,
    cursor_col: usize,
}

impl SignEditorState {
    /// Open the editor for the sign face at `pos`. `initial_lines` is
    /// padded/truncated to [`SIGN_LINE_COUNT`] entries of at most
    /// [`SIGN_MAX_LINE_CHARS`] characters.
    pub fn new(pos: (i32, i32, i32), is_front: bool, initial_lines: [String; SIGN_LINE_COUNT]) -> Self {
        let mut lines = [String::new(), String::new(), String::new(), String::new()];
        for (dst, src) in lines.iter_mut().zip(initial_lines) {
            *dst = src.chars().take(SIGN_MAX_LINE_CHARS).collect();
        }
        Self {
            pos,
            is_front,
            lines,
            active_line: 0,
            cursor_col: 0,
        }
    }

    /// The four line buffers, in display order.
    pub fn lines(&self) -> &[String; SIGN_LINE_COUNT] {
        &self.lines
    }

    /// Index of the line the caret is on (`0..SIGN_LINE_COUNT`).
    pub const fn active_line(&self) -> usize {
        self.active_line
    }

    /// Caret column in characters within the active line.
    pub const fn cursor_col(&self) -> usize {
        self.cursor_col
    }

    /// Insert `text` at the caret on the active line.
    ///
    /// Control characters (including `\n`/`\r`) are stripped and insertion
    /// stops once the line reaches [`SIGN_MAX_LINE_CHARS`] characters.
    pub fn insert_str(&mut self, text: &str) {
        let line_idx = self.active_line;
        for ch in text.chars() {
            if ch.is_control() {
                continue;
            }
            let line = &mut self.lines[line_idx];
            if line.chars().count() >= SIGN_MAX_LINE_CHARS {
                break;
            }
            let col = self.cursor_col.min(line.chars().count());
            let at = byte_of_char_col(line, col);
            line.insert(at, ch);
            self.cursor_col = col + 1;
        }
    }

    /// Delete the character before the caret. At column 0 this is a no-op.
    pub fn backspace(&mut self) {
        self.clamp_cursor();
        if self.cursor_col == 0 {
            return;
        }
        let line = &mut self.lines[self.active_line];
        let prev_col = self.cursor_col - 1;
        let at = byte_of_char_col(line, prev_col);
        let next = byte_of_char_col(line, self.cursor_col);
        line.replace_range(at..next, "");
        self.cursor_col = prev_col;
    }

    /// Move the caret one character left, staying on the same line.
    pub fn move_left(&mut self) {
        self.cursor_col = self.cursor_col.saturating_sub(1);
    }

    /// Move the caret one character right, clamped to the line length.
    pub fn move_right(&mut self) {
        let len = self.lines[self.active_line].chars().count();
        self.cursor_col = (self.cursor_col + 1).min(len);
    }

    /// Move the caret to the start of the line above, clamped at line 0.
    /// The column is preserved when possible and clamped to the shorter
    /// target line.
    pub fn move_up(&mut self) {
        if self.active_line > 0 {
            self.active_line -= 1;
        }
        self.clamp_cursor();
    }

    /// Move the caret to the start of the line below, clamped at the last
    /// line.
    pub fn move_down(&mut self) {
        if self.active_line + 1 < SIGN_LINE_COUNT {
            self.active_line += 1;
        }
        self.clamp_cursor();
    }

    /// Advance to the next line, resetting the caret to column 0.
    ///
    /// Returns `true` when Enter was pressed on the last line — the
    /// embedding app should treat that as "done editing" (vanilla
    /// finishes the sign there).
    pub fn enter(&mut self) -> bool {
        if self.active_line + 1 < SIGN_LINE_COUNT {
            self.active_line += 1;
            self.cursor_col = 0;
            false
        } else {
            true
        }
    }

    fn clamp_cursor(&mut self) {
        let len = self.lines[self.active_line].chars().count();
        self.cursor_col = self.cursor_col.min(len);
    }
}

// ---------------------------------------------------------------------------
// Chat input
// ---------------------------------------------------------------------------

/// Built-in command set: the Vanilla single-player/OP commands plus the
/// Megu network commands. Always offered to Tab completion; servers may
/// add more via [`ChatInputState::tab_complete`]'s `extra_commands`.
pub const DEFAULT_COMMANDS: &[&str] = &[
    "/help",
    "/list",
    "/say",
    "/tell",
    "/msg",
    "/tp",
    "/gamemode",
    "/give",
    "/time",
    "/weather",
    "/gamerule",
    "/seed",
    "/spawnpoint",
    "/setworldspawn",
    "/kick",
    "/ban",
    "/pardon",
    "/whitelist",
    "/op",
    "/deop",
    "/stop",
    "/megu",
    "/aero",
    "/hub",
    "/server",
    "/world",
];

/// Chat/command line state: editable buffer, bounded history, Tab
/// completion.
///
/// `cursor_byte` is a byte offset into `buffer` and is always kept on a
/// `char` boundary. `history` is ordered oldest → newest (`back()` is the
/// most recently sent message); `history_cursor` indexes into it while
/// recalling, and `draft_backup` preserves the in-progress message the
/// first time Up is pressed.
#[derive(Clone, Debug)]
pub struct ChatInputState {
    buffer: String,
    cursor_byte: usize,
    history: VecDeque<String>,
    history_cursor: Option<usize>,
    draft_backup: String,
    tab_matches: Vec<String>,
    tab_index: usize,
    tab_prefix_start: usize,
}

impl Default for ChatInputState {
    fn default() -> Self {
        Self::new()
    }
}

impl ChatInputState {
    /// Empty input line with no history.
    pub fn new() -> Self {
        Self {
            buffer: String::new(),
            cursor_byte: 0,
            history: VecDeque::new(),
            history_cursor: None,
            draft_backup: String::new(),
            tab_matches: Vec::new(),
            tab_index: 0,
            tab_prefix_start: 0,
        }
    }

    /// Current buffer contents.
    pub fn buffer(&self) -> &str {
        &self.buffer
    }

    /// Caret position as a byte offset into [`Self::buffer`].
    pub const fn cursor_byte(&self) -> usize {
        self.cursor_byte
    }

    /// Sent-message history, oldest first.
    pub fn history(&self) -> &VecDeque<String> {
        &self.history
    }

    /// Insert `text` at the caret. `\r`/`\n` are stripped and insertion
    /// stops at [`CHAT_MAX_CHARS`] characters.
    pub fn insert_str(&mut self, text: &str) {
        self.reset_completion();
        let room = CHAT_MAX_CHARS.saturating_sub(self.buffer.chars().count());
        if room == 0 {
            return;
        }
        let cleaned: String = text
            .chars()
            .filter(|c| *c != '\r' && *c != '\n')
            .take(room)
            .collect();
        if cleaned.is_empty() {
            return;
        }
        self.buffer
            .insert_str(self.cursor_byte, cleaned.as_str());
        self.cursor_byte += cleaned.len();
    }

    /// Delete the character before the caret.
    pub fn backspace(&mut self) {
        self.reset_completion();
        if self.cursor_byte == 0 {
            return;
        }
        let (start, ch) = self.buffer[..self.cursor_byte]
            .char_indices()
            .next_back()
            .expect("cursor_byte > 0 implies a preceding char");
        self.cursor_byte = start;
        self.buffer
            .replace_range(start..start + ch.len_utf8(), "");
    }

    /// Delete the character at the caret (vanilla Delete key).
    pub fn delete(&mut self) {
        self.reset_completion();
        if let Some(ch) = self.buffer[self.cursor_byte..].chars().next() {
            self.buffer
                .replace_range(self.cursor_byte..self.cursor_byte + ch.len_utf8(), "");
        }
    }

    /// Move the caret one character left.
    pub fn move_left(&mut self) {
        self.reset_completion();
        self.cursor_byte = self.buffer[..self.cursor_byte]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0);
    }

    /// Move the caret one character right.
    pub fn move_right(&mut self) {
        self.reset_completion();
        if let Some(ch) = self.buffer[self.cursor_byte..].chars().next() {
            self.cursor_byte += ch.len_utf8();
        }
    }

    /// Move the caret to the start of the buffer.
    pub fn home(&mut self) {
        self.reset_completion();
        self.cursor_byte = 0;
    }

    /// Move the caret to the end of the buffer.
    pub fn end(&mut self) {
        self.reset_completion();
        self.cursor_byte = self.buffer.len();
    }

    /// Send the current buffer.
    ///
    /// Whitespace-only input yields `None`. A non-empty message is pushed
    /// onto history unless it duplicates the most recent entry, history is
    /// capped at [`CHAT_HISTORY_CAP`], and the buffer plus all recall/Tab
    /// state are reset.
    pub fn submit(&mut self) -> Option<String> {
        let message = self.buffer.trim().to_string();
        if message.is_empty() {
            return None;
        }
        if self.history.back() != Some(&message) {
            if self.history.len() >= CHAT_HISTORY_CAP {
                self.history.pop_front();
            }
            self.history.push_back(message.clone());
        }
        self.buffer.clear();
        self.cursor_byte = 0;
        self.history_cursor = None;
        self.draft_backup.clear();
        self.reset_completion();
        Some(message)
    }

    /// Recall the previous sent message (Up arrow).
    ///
    /// The first press saves the current buffer as `draft_backup`; further
    /// presses walk toward older entries. At the oldest entry the caret
    /// stays put.
    pub fn history_up(&mut self) {
        if self.history.is_empty() {
            return;
        }
        self.history_cursor = match self.history_cursor {
            None => {
                self.draft_backup = self.buffer.clone();
                Some(self.history.len() - 1)
            }
            Some(0) => Some(0),
            Some(i) => Some(i - 1),
        };
        self.load_history_entry();
    }

    /// Recall the next sent message, or restore the saved draft once the
    /// walk reaches the newest entry (Down arrow past the bottom).
    pub fn history_down(&mut self) {
        let Some(i) = self.history_cursor else {
            return;
        };
        if i + 1 < self.history.len() {
            self.history_cursor = Some(i + 1);
            self.load_history_entry();
        } else {
            self.history_cursor = None;
            self.buffer = std::mem::take(&mut self.draft_backup);
            self.cursor_byte = self.buffer.len();
            self.reset_completion();
        }
    }

    /// Tab completion over commands and online players.
    ///
    /// When the caret sits on the first token and that token starts with
    /// `/`, candidates are [`DEFAULT_COMMANDS`] plus `extra_commands`
    /// (matched case-insensitively on the part after `/`). Otherwise
    /// candidates are `online_players` matched case-insensitively by
    /// prefix. Repeated calls cycle through the candidate list; any other
    /// edit clears the cycle.
    ///
    /// Returns the newly inserted candidate, or `None` when nothing
    /// matches.
    pub fn tab_complete(
        &mut self,
        online_players: &[String],
        extra_commands: &[String],
    ) -> Option<&str> {
        let (ts, te) = self.token_range();
        let token = &self.buffer[ts..te];

        // Continue an active cycle when the caret is still on the token we
        // last completed (the buffer segment equals the current match).
        if !self.tab_matches.is_empty()
            && ts == self.tab_prefix_start
            && token == self.tab_matches[self.tab_index]
        {
            self.tab_index = (self.tab_index + 1) % self.tab_matches.len();
            let candidate = self.tab_matches[self.tab_index].clone();
            self.buffer.replace_range(ts..te, candidate.as_str());
            self.cursor_byte = ts + candidate.len();
            return self.tab_matches.get(self.tab_index).map(String::as_str);
        }

        let matches = if ts == 0 && token.starts_with('/') {
            let prefix = token[1..].to_lowercase();
            let mut out: Vec<String> = Vec::new();
            for cmd in DEFAULT_COMMANDS
                .iter()
                .map(|s| s.to_string())
                .chain(extra_commands.iter().cloned())
            {
                let name = cmd.strip_prefix('/').unwrap_or(cmd.as_str());
                if name.to_lowercase().starts_with(&prefix) {
                    let display = if cmd.starts_with('/') {
                        cmd
                    } else {
                        format!("/{}", cmd)
                    };
                    if !out.contains(&display) {
                        out.push(display);
                    }
                }
            }
            out
        } else {
            let prefix = token.to_lowercase();
            online_players
                .iter()
                .filter(|p| p.to_lowercase().starts_with(&prefix))
                .cloned()
                .collect()
        };

        if matches.is_empty() {
            self.reset_completion();
            return None;
        }

        self.tab_matches = matches;
        self.tab_index = 0;
        self.tab_prefix_start = ts;
        let candidate = self.tab_matches[0].clone();
        self.buffer.replace_range(ts..te, candidate.as_str());
        self.cursor_byte = ts + candidate.len();
        Some(self.tab_matches[0].as_str())
    }

    /// Byte range `(start, end)` of the whitespace-delimited token around
    /// the caret.
    fn token_range(&self) -> (usize, usize) {
        let cursor = self.cursor_byte;
        let start = self.buffer[..cursor]
            .char_indices()
            .rev()
            .find(|(_, c)| c.is_whitespace())
            .map(|(i, c)| i + c.len_utf8())
            .unwrap_or(0);
        let end = self.buffer[cursor..]
            .char_indices()
            .find(|(_, c)| c.is_whitespace())
            .map(|(i, _)| cursor + i)
            .unwrap_or(self.buffer.len());
        (start, end)
    }

    fn load_history_entry(&mut self) {
        if let Some(i) = self.history_cursor {
            self.buffer = self.history[i].clone();
            self.cursor_byte = self.buffer.len();
        }
        self.reset_completion();
    }

    fn reset_completion(&mut self) {
        self.tab_matches.clear();
        self.tab_index = 0;
        self.tab_prefix_start = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sign() -> SignEditorState {
        SignEditorState::new((1, 64, -3), true, [
            "Hello".to_string(),
            String::new(),
            String::new(),
            String::new(),
        ])
    }

    fn blank_sign() -> SignEditorState {
        SignEditorState::new((0, 0, 0), true, [
            String::new(),
            String::new(),
            String::new(),
            String::new(),
        ])
    }

    fn chat() -> ChatInputState {
        ChatInputState::new()
    }

    fn players() -> Vec<String> {
        vec![
            "Steve".to_string(),
            "Alex".to_string(),
            "Notch".to_string(),
            "PlayerOne".to_string(),
            "Pluto".to_string(),
        ]
    }

    // -- SignEditorState ----------------------------------------------------

    #[test]
    fn sign_new_truncates_lines_and_sets_metadata() {
        let long = "x".repeat(SIGN_MAX_LINE_CHARS + 10);
        let s = SignEditorState::new((0, 0, 0), false, [
            long.clone(),
            "ok".to_string(),
            String::new(),
            String::new(),
        ]);
        assert_eq!(s.pos, (0, 0, 0));
        assert!(!s.is_front);
        assert_eq!(s.lines()[0].chars().count(), SIGN_MAX_LINE_CHARS);
        assert_eq!(s.lines()[1], "ok");
        assert_eq!(s.lines()[2], "");
        assert_eq!(s.active_line(), 0);
        assert_eq!(s.cursor_col(), 0);
    }

    #[test]
    fn sign_insert_and_backspace_ascii() {
        let mut s = sign();
        // Caret starts at column 0; walk to just before the final 'o'.
        for _ in 0..4 {
            s.move_right();
        }
        s.insert_str("LL");
        assert_eq!(s.lines()[0], "HellLLo");
        assert_eq!(s.cursor_col(), 6);
        s.backspace();
        assert_eq!(s.lines()[0], "HellLo");
        assert_eq!(s.cursor_col(), 5);
    }

    #[test]
    fn sign_backspace_at_col_zero_is_noop() {
        let mut s = sign();
        s.backspace();
        assert_eq!(s.lines()[0], "Hello");
        assert_eq!(s.cursor_col(), 0);
    }

    #[test]
    fn sign_utf8_japanese_insert_and_backspace() {
        let mut s = blank_sign();
        s.insert_str("こんにちは");
        assert_eq!(s.lines()[0], "こんにちは");
        assert_eq!(s.cursor_col(), 5);
        s.backspace();
        assert_eq!(s.lines()[0], "こんにち");
        assert_eq!(s.cursor_col(), 4);
        // Byte length is 15 for 5 chars × 3 bytes; caret stays on boundary.
        assert_eq!(s.lines()[0].len(), 12);
    }

    #[test]
    fn sign_line_cap_respected() {
        let mut s = blank_sign();
        s.insert_str(&"a".repeat(SIGN_MAX_LINE_CHARS + 20));
        assert_eq!(s.lines()[0].chars().count(), SIGN_MAX_LINE_CHARS);
        // Inserting more is fully rejected.
        s.insert_str("b");
        assert_eq!(s.lines()[0].chars().count(), SIGN_MAX_LINE_CHARS);
        // Multi-byte chars count once each against the cap.
        let mut s2 = blank_sign();
        s2.insert_str(&"あ".repeat(SIGN_MAX_LINE_CHARS));
        s2.insert_str("い");
        assert_eq!(s2.lines()[0].chars().count(), SIGN_MAX_LINE_CHARS);
    }

    #[test]
    fn sign_strips_control_chars_and_newlines() {
        let mut s = blank_sign();
        s.insert_str("a\nb\rc\u{7}d");
        assert_eq!(s.lines()[0], "abcd");
        assert_eq!(s.cursor_col(), 4);
    }

    #[test]
    fn sign_navigation_between_lines() {
        let mut s = sign(); // "Hello" on line 0
        s.move_down();
        assert_eq!(s.active_line(), 1);
        assert_eq!(s.cursor_col(), 0); // clamped: line 1 empty
        s.move_down();
        s.move_down();
        s.move_down(); // clamps at line 3
        assert_eq!(s.active_line(), 3);
        s.move_up();
        assert_eq!(s.active_line(), 2);
        s.move_up();
        s.move_up();
        s.move_up(); // clamps at line 0
        assert_eq!(s.active_line(), 0);
    }

    #[test]
    fn sign_move_preserves_column_when_possible() {
        let mut s = sign();
        s.move_right();
        s.move_right();
        s.move_right(); // col 3
        s.move_down(); // line 1 empty → col clamps to 0
        assert_eq!(s.cursor_col(), 0);
        s.insert_str("abcd");
        s.move_up(); // back to line 0 "Hello" (len 5)
        assert_eq!(s.cursor_col(), 4);
        s.move_up();
        assert_eq!(s.cursor_col(), 4);
    }

    #[test]
    fn sign_enter_advances_and_finishes_on_last_line() {
        let mut s = sign();
        assert!(!s.enter());
        assert_eq!(s.active_line(), 1);
        assert_eq!(s.cursor_col(), 0);
        assert!(!s.enter());
        assert!(!s.enter());
        assert_eq!(s.active_line(), 3);
        // Enter on line 3 signals done.
        assert!(s.enter());
        assert_eq!(s.active_line(), 3);
    }

    #[test]
    fn sign_insert_at_cursor_mid_line() {
        let mut s = sign();
        s.move_right();
        s.move_right();
        s.move_right(); // col 3, between 'l' and 'o'
        s.insert_str("X");
        assert_eq!(s.lines()[0], "HelXlo");
        assert_eq!(s.cursor_col(), 4);
    }

    // -- ChatInputState: editing --------------------------------------------

    #[test]
    fn chat_insert_and_cursor_moves_utf8() {
        let mut c = chat();
        c.insert_str("こんにちは");
        assert_eq!(c.buffer(), "こんにちは");
        assert_eq!(c.cursor_byte(), 15);
        c.move_left();
        assert_eq!(c.cursor_byte(), 12);
        c.insert_str("!");
        assert_eq!(c.buffer(), "こんにち!は");
        c.backspace();
        assert_eq!(c.buffer(), "こんにちは");
        assert_eq!(c.cursor_byte(), 12);
        c.home();
        assert_eq!(c.cursor_byte(), 0);
        c.delete();
        assert_eq!(c.buffer(), "んにちは");
        c.end();
        c.move_right(); // already at end: no-op
        assert_eq!(c.cursor_byte(), c.buffer().len());
    }

    #[test]
    fn chat_insert_strips_crlf_and_caps_at_256_chars() {
        let mut c = chat();
        c.insert_str("a\nb\rc");
        assert_eq!(c.buffer(), "abc");
        let mut c2 = chat();
        c2.insert_str(&"x".repeat(CHAT_MAX_CHARS + 50));
        assert_eq!(c2.buffer().chars().count(), CHAT_MAX_CHARS);
        // Room accounting is in chars, not bytes.
        let mut c3 = chat();
        c3.insert_str(&"あ".repeat(CHAT_MAX_CHARS));
        c3.insert_str("b");
        assert_eq!(c3.buffer().chars().count(), CHAT_MAX_CHARS);
    }

    #[test]
    fn chat_submit_history_dedup_and_cap() {
        let mut c = chat();
        assert_eq!(c.submit(), None); // empty
        c.insert_str("   ");
        assert_eq!(c.submit(), None); // whitespace-only

        c.insert_str("first");
        assert_eq!(c.submit(), Some("first".to_string()));
        assert_eq!(c.buffer(), "");
        assert_eq!(c.cursor_byte(), 0);

        // Duplicate of the last entry is not pushed again.
        c.insert_str("first");
        assert_eq!(c.submit(), Some("first".to_string()));
        assert_eq!(c.history().len(), 1);

        c.insert_str("second");
        c.submit();
        assert_eq!(c.history().len(), 2);
        assert_eq!(c.history()[0], "first");
        assert_eq!(c.history()[1], "second");

        // Cap at CHAT_HISTORY_CAP, evicting oldest.
        let mut c3 = chat();
        for i in 0..CHAT_HISTORY_CAP + 5 {
            c3.insert_str(&format!("msg{i}"));
            c3.submit();
        }
        assert_eq!(c3.history().len(), CHAT_HISTORY_CAP);
        // 69 pushes (msg0..=msg68); the oldest 5 are evicted, leaving
        // msg5 as the front.
        assert_eq!(c3.history()[0], "msg5");
    }

    #[test]
    fn chat_history_recall_and_draft_restore() {
        let mut c = chat();
        for msg in ["one", "two", "three"] {
            c.insert_str(msg);
            c.submit();
        }
        // Down with no recall active is a no-op.
        c.history_down();
        assert_eq!(c.buffer(), "");

        // Type a draft, then walk history.
        c.insert_str("draft");
        c.history_up();
        assert_eq!(c.buffer(), "three");
        c.history_up();
        assert_eq!(c.buffer(), "two");
        c.history_up();
        assert_eq!(c.buffer(), "one");
        c.history_up(); // oldest: stays
        assert_eq!(c.buffer(), "one");

        // Walk back down; past the newest entry restores the draft.
        c.history_down();
        assert_eq!(c.buffer(), "two");
        c.history_down();
        assert_eq!(c.buffer(), "three");
        c.history_down();
        assert_eq!(c.buffer(), "draft");
        c.history_down(); // recall ended
        assert_eq!(c.buffer(), "draft");

        // Caret lands at end after recall.
        c.history_up();
        assert_eq!(c.cursor_byte(), c.buffer().len());
    }

    // -- ChatInputState: tab completion -------------------------------------

    #[test]
    fn tab_completes_commands_and_cycles() {
        let mut c = chat();
        let p = players();
        c.insert_str("/h");
        // "/h" matches /help and /hub; first Tab inserts the first match.
        assert_eq!(c.tab_complete(&p, &[]), Some("/help"));
        assert_eq!(c.buffer(), "/help");
        // Second Tab cycles to /hub, third wraps to /help.
        assert_eq!(c.tab_complete(&p, &[]), Some("/hub"));
        assert_eq!(c.buffer(), "/hub");
        assert_eq!(c.tab_complete(&p, &[]), Some("/help"));
        assert_eq!(c.buffer(), "/help");
    }

    #[test]
    fn tab_command_matching_is_case_insensitive_and_uses_extras() {
        let mut c = chat();
        let p = players();
        c.insert_str("/ME");
        let extra = vec!["/megablast".to_string()];
        // "/me" prefix matches /megu, /msg? no — msg doesn't start with me.
        // Matches: /megu, plus extra /megablast (sorted? insertion order:
        // defaults first then extras).
        assert_eq!(c.tab_complete(&p, &extra), Some("/megu"));
        assert_eq!(c.tab_complete(&p, &extra), Some("/megablast"));
        assert_eq!(c.buffer(), "/megablast");
    }

    #[test]
    fn tab_no_match_returns_none_and_clears_state() {
        let mut c = chat();
        let p = players();
        c.insert_str("/zzz");
        assert_eq!(c.tab_complete(&p, &[]), None);
        assert_eq!(c.buffer(), "/zzz");

        // A later Tab with a valid prefix starts a fresh cycle.
        let mut c2 = chat();
        c2.insert_str("/he");
        assert_eq!(c2.tab_complete(&p, &[]), Some("/help"));
    }

    #[test]
    fn tab_completes_players_case_insensitively() {
        let mut c = chat();
        let p = players();
        c.insert_str("tell pl");
        // Candidates in online_players order: PlayerOne, Pluto.
        assert_eq!(c.tab_complete(&p, &[]), Some("PlayerOne"));
        assert_eq!(c.buffer(), "tell PlayerOne");
        assert_eq!(c.tab_complete(&p, &[]), Some("Pluto"));
        assert_eq!(c.buffer(), "tell Pluto");
        assert_eq!(c.tab_complete(&p, &[]), Some("PlayerOne"));
    }

    #[test]
    fn tab_player_completion_mid_sentence_and_slash_non_first_token() {
        let mut c = chat();
        let p = players();
        // Player completion works mid-sentence.
        c.insert_str("say hi Not");
        assert_eq!(c.tab_complete(&p, &[]), Some("Notch"));
        assert_eq!(c.buffer(), "say hi Notch");

        // A '/' token that is NOT the first token completes players, not
        // commands — "/he" matches no player name.
        let mut c2 = chat();
        c2.insert_str("say /he");
        assert_eq!(c2.tab_complete(&p, &[]), None);
        assert_eq!(c2.buffer(), "say /he");
    }

    #[test]
    fn tab_cycle_resets_on_any_edit() {
        let mut c = chat();
        let p = players();
        c.insert_str("/h");
        assert_eq!(c.tab_complete(&p, &[]), Some("/help"));
        // Edit breaks the cycle; next Tab starts fresh at index 0.
        c.insert_str("x"); // buffer "/helpx" — no matches now
        assert_eq!(c.tab_complete(&p, &[]), None);

        let mut c2 = chat();
        c2.insert_str("/h");
        assert_eq!(c2.tab_complete(&p, &[]), Some("/help"));
        // Three backspaces leave "/h", matching /help and /hub again.
        c2.backspace();
        c2.backspace();
        c2.backspace();
        assert_eq!(c2.buffer(), "/h");
        assert_eq!(c2.tab_complete(&p, &[]), Some("/help"));
        assert_eq!(c2.tab_complete(&p, &[]), Some("/hub"));
    }

    #[test]
    fn tab_completion_with_empty_prefix() {
        let mut c = chat();
        let p = players();
        // Bare "/" offers every command, cycling through all of them.
        c.insert_str("/");
        let first = c.tab_complete(&p, &[]).unwrap().to_string();
        assert_eq!(first, "/help");
        // Cycling eventually wraps through the whole DEFAULT_COMMANDS set.
        let mut seen = vec![first.clone()];
        for _ in 0..DEFAULT_COMMANDS.len() {
            seen.push(c.tab_complete(&p, &[]).unwrap().to_string());
        }
        assert_eq!(seen.last().unwrap(), &first);
        assert_eq!(seen.len(), DEFAULT_COMMANDS.len() + 1);

        // Trailing space + Tab on empty token completes players.
        let mut c2 = chat();
        c2.insert_str("msg ");
        assert_eq!(c2.tab_complete(&p, &[]), Some("Steve"));
    }
}

// ---------------------------------------------------------------------------
// `ChatOptionsScreen` / `AccessibilityOptionsScreen` chat policy
// ---------------------------------------------------------------------------
//
// Bytecode citations (megu-1.21.1.jar, javap):
// * `cmv` — `ChatVisiblity` { FULL(0), SYSTEM(1), HIDDEN(2) }, the codec
//   behind `options.chatVisibility`.
// * `fin.h()` — `ChatComponent.getScale()` returns `options.chatScale`
//   verbatim (no remap), and `fin.a(double)` derives the window width from
//   it.
// * `fin.a(...)`/`fin.getTimeFactor` — the message-age fade; the display
//   queue itself drains after `options.chatDelay` seconds.
// * `fzz.a(Component, boolean)` — `ChatListener.handleSystemMessage` drops
//   a message outright when `options.hideMatchedNames()` is on and the
//   `<Name>` sender resolves to a player the client hides.

/// What the chat HUD may paint for one `options.chatVisibility` value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatVisibilityPolicy {
    /// Everything (vanilla `FULL`).
    Everything,
    /// Only server/system lines — player chat is dropped (vanilla `SYSTEM`).
    SystemOnly,
    /// No chat HUD rows at all (vanilla `HIDDEN`); the input bar still opens.
    Hidden,
}

impl ChatVisibilityPolicy {
    /// Decode the stored `chatVisibility` id.
    pub const fn from_id(id: u8) -> Self {
        match id {
            1 => Self::SystemOnly,
            2 => Self::Hidden,
            _ => Self::Everything,
        }
    }

    /// `true` when the chat row block is fully suppressed.
    pub const fn hides_chat(self) -> bool {
        matches!(self, Self::Hidden)
    }

    /// `true` when a line of `is_system` origin survives the filter.
    pub const fn allows(self, is_system: bool) -> bool {
        match self {
            Self::Everything => true,
            Self::SystemOnly => is_system,
            Self::Hidden => false,
        }
    }
}

/// `ChatComponent.getScale()`: the raw `options.chatScale` multiplier.
///
/// `0.0` is vanilla's "OFF" (`options.chatTextSize` prints it instead of a
/// percent) and hides the chat block entirely.
pub fn chat_scale_factor(chat_scale: f64) -> f32 {
    if !chat_scale.is_finite() || chat_scale <= 0.0 {
        return 0.0;
    }
    chat_scale.clamp(0.0, 1.0) as f32
}

/// `fin.a(double)`'s `getWidth()` in screen pixels, scaled by
/// [`chat_scale_factor`] — `Mth.floor(scale * 280 + 40)` from the 40..=320
/// px track, then clamped to the viewport the caller can paint.
pub fn scaled_chat_window_width(chat_scale: f64, chat_width: f64, viewport_px: i32) -> i32 {
    let scale = chat_scale_factor(chat_scale);
    if scale <= 0.0 {
        return 0;
    }
    let base = crate::vanilla_options::chat_width_px(chat_width) as f32 * scale;
    (base.floor() as i32).min(viewport_px.max(0))
}

/// `ChatComponent.getLineHeight()` scaled by `options.chatScale`: the row
/// pitch shrinks with the chat text size, floored at one pixel so a
/// non-zero scale always paints.
pub fn scaled_chat_line_height(chat_scale: f64, line_height: i32) -> i32 {
    let scale = chat_scale_factor(chat_scale);
    if scale <= 0.0 {
        return 0;
    }
    ((line_height.max(1) as f32) * scale).round().max(1.0) as i32
}

/// Vanilla `ChatComponent.getLineHeight()` with `options.chatLineSpacing`
/// (`(int)(line_height * (chatLineSpacing + 1.0))`), scaled by `chatScale`.
pub fn scaled_chat_line_step(chat_scale: f64, chat_line_spacing: f64, base_line_height: i32) -> i32 {
    let spacing = if chat_line_spacing.is_finite() {
        chat_line_spacing.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let spaced = ((base_line_height.max(1) as f64) * (1.0 + spacing)).round() as i32;
    scaled_chat_line_height(chat_scale, spaced)
}

/// Vanilla `ChatComponent.getHeight()` (`chat_height_px(h) * chat_scale`).
pub fn scaled_chat_max_height(chat_scale: f64, chat_height: f64) -> i32 {
    let scale = chat_scale_factor(chat_scale);
    if scale <= 0.0 {
        return 0;
    }
    let clamped = if chat_height.is_finite() {
        chat_height.clamp(0.0, 1.0)
    } else {
        1.0
    };
    ((crate::vanilla_options::chat_height_px(clamped) as f32) * scale).floor() as i32
}

/// Vanilla `ChatComponent.render` text alpha: `chatOpacity * 0.9 + 0.1` mapped
/// to `0..=255` (`0.0` still leaves 10% legibility, matching vanilla).
pub fn chat_text_alpha(chat_opacity: f64) -> u8 {
    let op = if chat_opacity.is_finite() {
        chat_opacity.clamp(0.0, 1.0)
    } else {
        1.0
    };
    ((op * 0.9 + 0.1) * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Vanilla `Options.getBackgroundOpacity`: `text_background_opacity` (`0..=1`)
/// mapped to `0..=255`.
pub fn chat_background_alpha(text_background_opacity: f64) -> u8 {
    let op = if text_background_opacity.is_finite() {
        text_background_opacity.clamp(0.0, 1.0)
    } else {
        0.5
    };
    (op * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Vanilla `Options.backgroundForChatOnly`: returns `0.0` for non-chat HUD
/// text backdrops (actionbar, subtitles, overlays) when
/// `background_for_chat_only` is enabled, or the normalized
/// `text_background_opacity` (`0.0..=1.0`) when backdrops apply everywhere.
pub fn non_chat_background_alpha(opts: &crate::vanilla_options::VanillaOptions) -> f32 {
    if opts.background_for_chat_only {
        0.0
    } else {
        f32::from(chat_background_alpha(opts.text_background_opacity)) / 255.0
    }
}

/// Resolved vanilla chat layout and opacity parameters derived from
/// [`crate::vanilla_options::VanillaOptions`] (`ChatOptionsScreen` and
/// `AccessibilityOptionsScreen`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChatRenderOptions {
    pub visibility: ChatVisibilityPolicy,
    pub scale: f32,
    pub width_px: i32,
    pub max_height_focused_px: i32,
    pub max_height_unfocused_px: i32,
    pub line_step_px: i32,
    pub text_alpha: u8,
    pub background_alpha: u8,
    pub chat_delay_secs: f64,
    pub auto_suggest_commands: bool,
    pub hide_matched_names: bool,
    pub chat_links: bool,
    pub chat_links_prompt: bool,
    pub only_show_secure_chat: bool,
    pub narrator_mode: u8,
    pub narrator_hotkey: bool,
    pub non_chat_bg_alpha: f32,
}

impl ChatRenderOptions {
    /// Resolve all live chat layout/opacity fields from `opts` for a HUD
    /// viewport whose usable chat lane width is `viewport_px`.
    pub fn from_vanilla(
        opts: &crate::vanilla_options::VanillaOptions,
        base_line_height: i32,
        viewport_px: i32,
    ) -> Self {
        Self {
            visibility: ChatVisibilityPolicy::from_id(opts.chat_visibility),
            scale: chat_scale_factor(opts.chat_scale),
            width_px: scaled_chat_window_width(opts.chat_scale, opts.chat_width, viewport_px),
            max_height_focused_px: scaled_chat_max_height(
                opts.chat_scale,
                opts.chat_height_focused,
            ),
            max_height_unfocused_px: scaled_chat_max_height(
                opts.chat_scale,
                opts.chat_height_unfocused,
            ),
            line_step_px: scaled_chat_line_step(
                opts.chat_scale,
                opts.chat_line_spacing,
                base_line_height,
            ),
            text_alpha: chat_text_alpha(opts.chat_opacity),
            background_alpha: chat_background_alpha(opts.text_background_opacity),
            chat_delay_secs: if opts.chat_delay.is_finite() {
                opts.chat_delay.clamp(0.0, 6.0)
            } else {
                0.0
            },
            auto_suggest_commands: opts.auto_suggest_commands,
            hide_matched_names: opts.hide_matched_names,
            chat_links: opts.chat_links,
            chat_links_prompt: opts.chat_links_prompt,
            only_show_secure_chat: opts.only_show_secure_chat,
            narrator_mode: opts.narrator.min(crate::vanilla_options::NARRATOR_SYSTEM),
            narrator_hotkey: opts.narrator_hotkey,
            non_chat_bg_alpha: non_chat_background_alpha(opts),
        }
    }

    /// `true` when `line` contains an `http://` or `https://` URL and
    /// `Options.chatLinks` is enabled.
    pub fn contains_clickable_url(&self, line: &str) -> bool {
        self.chat_links && (line.contains("https://") || line.contains("http://"))
    }

    /// `true` when clicking a URL in `line` must open the vanilla
    /// confirmation prompt (`Options.chatLinksPrompt`).
    pub fn should_prompt_before_opening_url(&self, line: &str) -> bool {
        self.contains_clickable_url(line) && self.chat_links_prompt
    }

    /// `true` when a chat message passes `Options.onlyShowSecureChat`.
    pub const fn accepts_chat_message(&self, is_signed_secure: bool) -> bool {
        !self.only_show_secure_chat || is_signed_secure
    }

    /// `true` when `Options.narrator` should speak a chat (`is_system == false`)
    /// or system (`is_system == true`) message.
    pub const fn should_narrate(&self, is_system: bool) -> bool {
        match self.narrator_mode {
            crate::vanilla_options::NARRATOR_ALL => true,
            crate::vanilla_options::NARRATOR_CHAT => !is_system,
            crate::vanilla_options::NARRATOR_SYSTEM => is_system,
            _ => false,
        }
    }

    /// `true` when `Ctrl+B` toggles the narrator (`Options.narratorHotkey`).
    pub const fn allows_narrator_hotkey(&self) -> bool {
        self.narrator_hotkey
    }

    /// `true` when chat rows must not be painted (`Hidden` or `chat_scale == 0`).
    pub const fn is_hidden(&self) -> bool {
        self.visibility.hides_chat() || self.scale <= 0.0 || self.width_px <= 0
    }

    /// Maximum visible scrollback rows for the focused (`chat.open`) or
    /// unfocused HUD state.
    pub fn max_visible_lines(&self, focused: bool) -> usize {
        if self.is_hidden() || self.line_step_px <= 0 {
            return 0;
        }
        let max_h = if focused {
            self.max_height_focused_px
        } else {
            self.max_height_unfocused_px
        };
        (max_h / self.line_step_px).max(0) as usize
    }

    /// Apply `chat_opacity` to a base text color.
    pub const fn text_color(&self, base: crate::draw::UiColor) -> crate::draw::UiColor {
        let a = ((base.a as u16 * self.text_alpha as u16) + 127) / 255;
        crate::draw::UiColor::rgba(base.r, base.g, base.b, a as u8)
    }

    /// Apply `text_background_opacity` to a base row backdrop color.
    pub const fn background_color(&self, base: crate::draw::UiColor) -> crate::draw::UiColor {
        crate::draw::UiColor::rgba(base.r, base.g, base.b, self.background_alpha)
    }

    /// `true` when a scrollback line survives `chat_visibility` (`SystemOnly`
    /// drops `<Player>` chat lines while keeping server/system lines).
    pub fn allows_line(&self, line: &str) -> bool {
        let is_player_chat = line
            .strip_prefix('<')
            .is_some_and(|rest| rest.contains('>'));
        self.visibility.allows(!is_player_chat)
    }

    /// Number of chat entries released for display after `chat_delay_secs`
    /// seconds on the display tick clock.
    pub fn released_entries(&self, now_tick: u64, stamps: &[u64], len: usize) -> usize {
        released_chat_entries(self.chat_delay_secs, now_tick, stamps, len)
    }

    /// `true` when `line` survives both `chat_visibility` and
    /// `hide_matched_names` against `hidden_senders`.
    pub fn allows_line_with_hidden<'a>(
        &self,
        line: &str,
        hidden_senders: impl IntoIterator<Item = &'a String>,
    ) -> bool {
        if !self.allows_line(line) {
            return false;
        }
        if self.hide_matched_names && hides_matched_sender(line, hidden_senders) {
            return false;
        }
        true
    }

    /// `true` when the command auto-suggestion popup should show for `input`.
    /// Explicit Tab requests always open suggestions; passive typing of `/...`
    /// is gated on `auto_suggest_commands`.
    pub fn should_show_suggestions(&self, input: &str, explicit_tab: bool) -> bool {
        explicit_tab || self.auto_suggest_commands || !input.starts_with('/')
    }
}

/// `ChatListener.handleSystemMessage`'s `hideMatchedNames` gate: `true`
/// when the line's `<Name>` sender is one the client hides, so the whole
/// message never reaches the chat HUD.
///
/// `hidden_senders` is the Social Interactions block list. Megu has no
/// social screen yet (audited P2 gap), so the set is empty in production
/// and this predicate is a no-op there — the option is still honoured the
/// moment a sender is added.
pub fn hides_matched_sender<'a>(
    line: &str,
    hidden_senders: impl IntoIterator<Item = &'a String>,
) -> bool {
    let Some(rest) = line.strip_prefix('<') else {
        return false;
    };
    let Some((name, _)) = rest.split_once('>') else {
        return false;
    };
    hidden_senders.into_iter().any(|hidden| hidden == name)
}

/// Number of chat log entries the display queue has released, given the
/// `options.chatDelay` seconds-per-message drain and the entry stamps.
///
/// `ticks` is the display clock (`ChatSession::display_clock`); the
/// identity case (`delay == 0` or a clock that never advanced) releases
/// every entry, so a host that does not drive the clock never freezes
/// chat.
pub fn released_chat_entries(delay_secs: f64, now_tick: u64, stamps: &[u64], len: usize) -> usize {
    if delay_secs <= 0.0 || now_tick == 0 {
        return len;
    }
    let delay_ticks = (delay_secs.clamp(0.0, 6.0) * 20.0).round() as u64;
    if delay_ticks == 0 {
        return len;
    }
    let mut released = 0usize;
    for stamp in stamps.iter().take(len) {
        if now_tick >= *stamp + delay_ticks {
            released += 1;
        } else {
            break;
        }
    }
    released
}

#[cfg(test)]
mod chat_option_policy_tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn chat_visibility_filters_hidden_system_and_full() {
        // `cmv`: FULL keeps both origins, SYSTEM keeps only server/system
        // output (commands, join messages), HIDDEN keeps nothing.
        assert!(ChatVisibilityPolicy::from_id(0).allows(false));
        assert!(ChatVisibilityPolicy::from_id(0).allows(true));
        assert!(!ChatVisibilityPolicy::from_id(1).allows(false));
        assert!(ChatVisibilityPolicy::from_id(1).allows(true));
        assert!(!ChatVisibilityPolicy::from_id(2).allows(false));
        assert!(!ChatVisibilityPolicy::from_id(2).allows(true));
        assert!(ChatVisibilityPolicy::from_id(2).hides_chat());
        assert!(!ChatVisibilityPolicy::from_id(1).hides_chat());
        // Unknown ids fail closed to vanilla's Shown.
        assert!(!ChatVisibilityPolicy::from_id(7).hides_chat());
        assert!(ChatVisibilityPolicy::from_id(7).allows(true));
    }

    #[test]
    fn chat_scale_zero_is_off_and_one_is_the_full_window() {
        // `ChatComponent.getScale()` is the raw option; `0` captions OFF.
        assert_eq!(chat_scale_factor(0.0), 0.0);
        assert_eq!(chat_scale_factor(1.0), 1.0);
        assert_eq!(chat_scale_factor(0.5), 0.5);
        assert_eq!(chat_scale_factor(f64::NAN), 0.0);
        assert_eq!(chat_scale_factor(4.0), 1.0);

        // Full scale keeps the 320 px window `chatWidth` asks for.
        assert_eq!(scaled_chat_window_width(1.0, 1.0, 1000), 320);
        // Half scale halves it, and the viewport always wins.
        assert_eq!(scaled_chat_window_width(0.5, 1.0, 1000), 160);
        assert_eq!(scaled_chat_window_width(1.0, 1.0, 120), 120);
        assert_eq!(scaled_chat_window_width(0.0, 1.0, 1000), 0);

        assert_eq!(scaled_chat_line_height(1.0, 9), 9);
        assert_eq!(scaled_chat_line_height(0.5, 9), 5);
        assert_eq!(scaled_chat_line_height(0.0, 9), 0);
        // A non-zero scale always paints at least one pixel row.
        assert_eq!(scaled_chat_line_height(0.01, 9), 1);
    }

    #[test]
    fn hide_matched_names_only_drops_hidden_senders() {
        let mut hidden = BTreeSet::new();
        // No hidden players: vanilla's option is inert.
        assert!(!hides_matched_sender("<Steve> hi", &hidden));
        hidden.insert("Steve".to_string());
        assert!(hides_matched_sender("<Steve> hi", hidden.iter()));
        assert!(!hides_matched_sender("<Alex> hi", hidden.iter()));
        // Server/system lines carry no `<name>` prefix.
        assert!(!hides_matched_sender("Steve joined the game", hidden.iter()));
        assert!(!hides_matched_sender("<unterminated", hidden.iter()));
    }

    #[test]
    fn chat_delay_releases_entries_on_the_display_clock_only() {
        // A missing clock (`now == 0`) or a zero delay releases everything,
        // so chat can never freeze when the host does not tick.
        assert_eq!(released_chat_entries(2.0, 0, &[0, 0, 0], 3), 3);
        assert_eq!(released_chat_entries(0.0, 100, &[0, 0, 0], 3), 3);

        // 1 s = 20 ticks: a burst pushed at tick 5 is released at 25.
        let stamps = [5u64, 5, 30];
        assert_eq!(released_chat_entries(1.0, 5, &stamps, 3), 0);
        assert_eq!(released_chat_entries(1.0, 25, &stamps, 3), 2);
        assert_eq!(released_chat_entries(1.0, 50, &stamps, 3), 3);
    }

    #[test]
    fn chat_render_options_wires_vanilla_chat_and_accessibility_settings() {
        let mut opts = crate::vanilla_options::VanillaOptions::default();
        let full = ChatRenderOptions::from_vanilla(&opts, 10, 600);
        assert!(!full.is_hidden());
        assert_eq!(full.width_px, 320);
        assert_eq!(full.line_step_px, 10);
        assert_eq!(full.text_alpha, 255);
        assert_eq!(full.background_alpha, 128);
        assert!(full.max_visible_lines(true) > full.max_visible_lines(false));

        // Adjusting width, line spacing, opacity, and background opacity flows through.
        opts.chat_width = 0.5;
        opts.chat_line_spacing = 0.5;
        opts.chat_opacity = 0.0;
        opts.text_background_opacity = 0.25;
        let tuned = ChatRenderOptions::from_vanilla(&opts, 10, 600);
        assert_eq!(tuned.width_px, 180);
        assert_eq!(tuned.line_step_px, 15);
        assert_eq!(tuned.text_alpha, 26); // 0.1 * 255 rounded
        assert_eq!(tuned.background_alpha, 64);

        // SystemOnly filters `<Player>` chat while keeping system messages.
        opts.chat_visibility = crate::vanilla_options::CHAT_VISIBILITY_COMMANDS;
        let sys_only = ChatRenderOptions::from_vanilla(&opts, 10, 600);
        assert!(!sys_only.is_hidden());
        assert!(!sys_only.allows_line("<Steve> hello"));
        assert!(sys_only.allows_line("Steve joined the game"));

        // Hidden or chat_scale == 0 suppresses all chat rows.
        opts.chat_visibility = crate::vanilla_options::CHAT_VISIBILITY_HIDDEN;
        let hidden = ChatRenderOptions::from_vanilla(&opts, 10, 600);
        assert!(hidden.is_hidden());
        assert_eq!(hidden.max_visible_lines(true), 0);
    }

    #[test]
    fn chat_delay_auto_suggest_hide_matched_and_background_for_chat_only_wire() {
        let mut opts = crate::vanilla_options::VanillaOptions {
            chat_delay: 1.0,
            auto_suggest_commands: false,
            hide_matched_names: true,
            background_for_chat_only: true,
            text_background_opacity: 0.5,
            ..Default::default()
        };

        let resolved = ChatRenderOptions::from_vanilla(&opts, 10, 600);
        // chat_delay: 1s = 20 ticks before entry stamped at tick 10 is released.
        assert_eq!(resolved.released_entries(20, &[10, 10], 2), 0);
        assert_eq!(resolved.released_entries(30, &[10, 10], 2), 2);

        // auto_suggest_commands = false suppresses passive `/...` suggestions,
        // while explicit Tab still opens them.
        assert!(!resolved.should_show_suggestions("/give", false));
        assert!(resolved.should_show_suggestions("/give", true));
        opts.auto_suggest_commands = true;
        assert!(ChatRenderOptions::from_vanilla(&opts, 10, 600).should_show_suggestions("/give", false));

        // hide_matched_names filters hidden senders only when enabled.
        let hidden = vec!["Griefer".to_string()];
        assert!(!resolved.allows_line_with_hidden("<Griefer> spam", &hidden));
        assert!(resolved.allows_line_with_hidden("<Friend> hi", &hidden));
        opts.hide_matched_names = false;
        assert!(
            ChatRenderOptions::from_vanilla(&opts, 10, 600)
                .allows_line_with_hidden("<Griefer> spam", &hidden)
        );

        // background_for_chat_only zeroes non-chat HUD backdrop alpha.
        assert_eq!(non_chat_background_alpha(&opts), 0.0);
        opts.background_for_chat_only = false;
        assert!((non_chat_background_alpha(&opts) - 128.0 / 255.0).abs() < 1e-4);
    }
}
