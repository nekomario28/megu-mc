// SPDX-License-Identifier: LGPL-3.0-or-later
//! Chat log, input editing, and trust badges.

// ---------------------------------------------------------------------------
// ChatSession — vanilla `ChatScreen`/`CommandSuggestions` input model
// ---------------------------------------------------------------------------
//
// Bytecode citations (megu-1.21.1.jar, javap):
// * `djd`/`ChatScreen` — Up/Down recall over the recent-chat ring,
//   `historyPos`/`historyDraft` preserving the unsent buffer.
// * `djn`/`CommandSuggestions` + `djm`/`SuggestionsList` — `Tab` cycles
//   `CommandSuggestions.CycleState` (input text + caret + index);
//   `SuggestionsList` renders at most 10 rows behind a scroll window;
//   `fillNode` first extends to the longest common prefix of all
//   candidates, then cycles sorted suggestions.
// * `giq`/`MessageSignature` trust badges — `Secure`, `Modified`,
//   `NotSecure`, `System` per chat line.

/// Vanilla chat input char cap (`ChatScreen`'s 256-char buffer).
pub const CHAT_SESSION_MAX_CHARS: usize = 256;
/// Bound on the recall ring; vanilla recalls from the chat-history
/// window (`chatHistoryLines`), we bound it deterministically.
pub const CHAT_SESSION_HISTORY_CAP: usize = 256;
/// Vanilla `SuggestionsList` visible-row cap (the 10-row window).
pub const CHAT_SUGGESTION_MAX_ROWS: usize = 10;
/// Bound on the trust-badged chat-log mirror.
pub const CHAT_SESSION_LOG_CAP: usize = 1024;

/// Vanilla message trust badge (`MessageSignature`/`ChatTrustLevel`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatTrustBadge {
    /// Fully signed message (`Secure`).
    Secure,
    /// Edited after send (`Modified`).
    Modified,
    /// Unsigned / stripped signature (`NotSecure`).
    NotSecure,
    /// Client/system line — commands, join/leave notices (`System`).
    System,
}

impl ChatTrustBadge {
    /// Short label rendered next to the line.
    pub fn label(self) -> &'static str {
        match self {
            Self::Secure => "Secure",
            Self::Modified => "Modified",
            Self::NotSecure => "NotSecure",
            Self::System => "System",
        }
    }
}

/// One chat-log line: display text plus its trust badge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatLogEntry {
    /// Rendered line text (badge drawn separately).
    pub text: String,
    /// `MessageSignature` trust level.
    pub badge: ChatTrustBadge,
    /// Display clock stamp taken at push time — the `options.chatDelay`
    /// drain measures each entry's age against it.
    pub display_tick: u64,
}

/// Deterministic chat-input session: editable buffer + caret, Up/Down
/// history recall with draft preservation, `CommandSuggestions` Tab
/// cycling with common-prefix completion and the 10-row scroll window,
/// and the trust-badged chat log. The host mirrors [`Self::text`] into
/// `hud.chat_input` for drawing — same split as the live
/// `ZshCommandBar` already uses.
#[derive(Clone, Debug, Default)]
pub struct ChatSession {
    pub(super) text: String,
    /// Monotonic 20 Hz display clock for the `options.chatDelay` drain.
    pub(super) display_clock: u64,
    /// Caret position in *chars* (matches `ChatInputOverlay::cursor_chars`).
    pub(super) cursor_chars: usize,
    /// Recall ring, oldest first.
    pub(super) history: std::collections::VecDeque<String>,
    /// `ChatScreen.historyPos`: `Some(i)` = currently recalling
    /// `history[i]`; `None` = editing the live buffer.
    pub(super) history_pos: Option<usize>,
    /// `ChatScreen.historyDraft`: buffer saved when recall started.
    pub(super) draft: String,
    /// Sorted candidate texts for the token under the caret.
    pub(super) suggestions: Vec<String>,
    /// `CommandSuggestions.CycleState` — `(input_text, cursor_chars,
    /// tab_index)` recorded at the last applied completion. A Tab press
    /// only continues the cycle while the buffer is untouched since;
    /// any edit resets it. `tab_index == -1` = common-prefix phase.
    pub(super) cycle: Option<(String, usize, isize)>,
    /// Scroll offset keeping the selected suggestion inside the
    /// [`CHAT_SUGGESTION_MAX_ROWS`]-row window.
    pub(super) suggestion_scroll: usize,
    /// `SuggestionsList` candidates are stale until the next
    /// [`Self::refresh_suggestions`] (edits/history mark them dirty).
    pub(super) suggestions_dirty: bool,
    /// Trust-badged chat log, oldest first.
    pub(super) chat_log: std::collections::VecDeque<ChatLogEntry>,
}

impl ChatSession {
    /// Current buffer text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Caret position in chars.
    pub fn cursor_chars(&self) -> usize {
        self.cursor_chars
    }

    /// Recall ring, oldest first.
    pub fn history(&self) -> &std::collections::VecDeque<String> {
        &self.history
    }

    /// Active recall index (`None` = editing the live buffer).
    pub fn history_pos(&self) -> Option<usize> {
        self.history_pos
    }

    /// All suggestion candidates for the current token.
    pub fn suggestions(&self) -> &[String] {
        &self.suggestions
    }

    /// `true` when the buffer/caret changed since the last
    /// [`Self::refresh_suggestions`] — the host should refresh before
    /// drawing the popup (mirrors vanilla's `updateCommandInfo` on edit).
    pub fn suggestions_stale(&self) -> bool {
        self.suggestions_dirty
    }

    /// Global index of the Tab-selected suggestion, if cycling.
    pub fn selected_suggestion(&self) -> Option<usize> {
        self.cycle
            .as_ref()
            .and_then(|(_, _, i)| usize::try_from(*i).ok())
            .filter(|i| *i < self.suggestions.len())
    }

    /// `(start, end)` indices into [`Self::suggestions`] for the visible
    /// [`CHAT_SUGGESTION_MAX_ROWS`]-row window; the selected row is
    /// always inside.
    pub fn suggestion_rows(&self) -> (usize, usize) {
        let len = self.suggestions.len();
        let start = self.suggestion_scroll.min(len);
        (start, (start + CHAT_SUGGESTION_MAX_ROWS).min(len))
    }

    /// Trust-badged chat log, oldest first.
    pub fn chat_log(&self) -> &std::collections::VecDeque<ChatLogEntry> {
        &self.chat_log
    }

    /// Advance the chat display clock by `ticks` 20 Hz ticks. Hosts call
    /// this from their game-tick accumulator; a host that never calls it
    /// leaves the clock at `0`, which makes `options.chatDelay` a no-op
    /// instead of a frozen log (see
    /// [`crate::sign_and_chat::released_chat_entries`]).
    pub fn advance_display_clock(&mut self, ticks: u32) {
        self.display_clock = self.display_clock.saturating_add(u64::from(ticks));
    }

    /// How many log entries the `options.chatDelay` drain has released.
    /// Equals [`Self::chat_log`]`.len()` whenever the delay is `0` or no
    /// host drives the display clock.
    pub fn released_chat_entries(&self, chat_delay_secs: f64) -> usize {
        let stamps: Vec<u64> = self.chat_log.iter().map(|e| e.display_tick).collect();
        crate::sign_and_chat::released_chat_entries(
            chat_delay_secs,
            self.display_clock,
            &stamps,
            stamps.len(),
        )
    }

    /// Append a rendered chat line with its trust badge.
    pub fn push_chat_line(&mut self, text: impl Into<String>, badge: ChatTrustBadge) {
        self.chat_log.push_back(ChatLogEntry {
            text: text.into(),
            badge,
            display_tick: self.display_clock,
        });
        while self.chat_log.len() > CHAT_SESSION_LOG_CAP {
            self.chat_log.pop_front();
        }
    }

    /// Replace the whole buffer (host-side paste/import); caret moves to
    /// the end and suggestions are invalidated.
    pub fn set_text(&mut self, text: String) {
        self.cursor_chars = text.chars().count();
        self.text = text.chars().take(CHAT_SESSION_MAX_CHARS).collect();
        self.cursor_chars = self.text.chars().count();
        self.invalidate_completion();
        self.history_pos = None;
    }

    /// Insert `s` at the caret (typed input); `\r`/`\n` are stripped and
    /// the buffer caps at [`CHAT_SESSION_MAX_CHARS`].
    pub fn insert_str(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        let clean: String = s.chars().filter(|c| *c != '\r' && *c != '\n').collect();
        if clean.is_empty() {
            return;
        }
        let remaining = CHAT_SESSION_MAX_CHARS.saturating_sub(self.text.chars().count());
        let insert: String = clean.chars().take(remaining).collect();
        if insert.is_empty() {
            return;
        }
        let byte = self.byte_of_char(self.cursor_chars);
        self.text.insert_str(byte, &insert);
        self.cursor_chars += insert.chars().count();
        self.invalidate_completion();
        self.history_pos = None;
    }

    /// Backspace at the caret.
    pub fn backspace(&mut self) {
        if self.cursor_chars == 0 {
            return;
        }
        let byte = self.byte_of_char(self.cursor_chars - 1);
        let end = self.byte_of_char(self.cursor_chars);
        self.text.replace_range(byte..end, "");
        self.cursor_chars -= 1;
        self.invalidate_completion();
        self.history_pos = None;
    }

    /// Delete forward at the caret.
    pub fn delete(&mut self) {
        if self.cursor_chars >= self.text.chars().count() {
            return;
        }
        let byte = self.byte_of_char(self.cursor_chars);
        let end = self.byte_of_char(self.cursor_chars + 1);
        self.text.replace_range(byte..end, "");
        self.invalidate_completion();
        self.history_pos = None;
    }

    /// Caret left, right, Home, End — movement changes the token under the
    /// caret, so candidates go stale (vanilla `updateCommandInfo` runs on
    /// caret moves too); the Tab cycle itself is also invalidated.
    pub fn move_left(&mut self) {
        self.cursor_chars = self.cursor_chars.saturating_sub(1);
        self.invalidate_completion();
    }

    pub fn move_right(&mut self) {
        let len = self.text.chars().count();
        self.cursor_chars = (self.cursor_chars + 1).min(len);
        self.invalidate_completion();
    }

    pub fn move_home(&mut self) {
        self.cursor_chars = 0;
        self.invalidate_completion();
    }

    pub fn move_end(&mut self) {
        self.cursor_chars = self.text.chars().count();
        self.invalidate_completion();
    }

    /// `ChatScreen` Up: recall the previous history entry, saving the
    /// live buffer as the draft on the first step back.
    pub fn history_up(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let next = match self.history_pos {
            None => {
                self.draft = self.text.clone();
                self.history.len() - 1
            }
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.history_pos = Some(next);
        self.text = self.history[next].clone();
        self.cursor_chars = self.text.chars().count();
        self.invalidate_completion();
    }

    /// `ChatScreen` Down: toward the live buffer; stepping past the
    /// newest entry restores the saved draft.
    pub fn history_down(&mut self) {
        let Some(pos) = self.history_pos else {
            return;
        };
        if pos + 1 >= self.history.len() {
            self.text = std::mem::take(&mut self.draft);
            self.history_pos = None;
        } else {
            self.history_pos = Some(pos + 1);
            self.text = self.history[pos + 1].clone();
        }
        self.cursor_chars = self.text.chars().count();
        self.invalidate_completion();
    }

    /// `ChatScreen` submit: trim, dedupe a repeat of the last entry,
    /// push onto the recall ring (capped), clear the buffer. Returns the
    /// message to send, `None` when blank.
    pub fn submit(&mut self) -> Option<String> {
        let message = self.text.trim().to_string();
        self.text.clear();
        self.cursor_chars = 0;
        self.history_pos = None;
        self.draft.clear();
        self.invalidate_completion();
        if message.is_empty() {
            return None;
        }
        if self.history.back().map(String::as_str) != Some(message.as_str()) {
            self.history.push_back(message.clone());
            while self.history.len() > CHAT_SESSION_HISTORY_CAP {
                self.history.pop_front();
            }
        }
        Some(message)
    }

    /// Recompute `CommandSuggestions` candidates for the token under the
    /// caret. `players` = online player names (Brigadier
    /// `PlayerNameSuggestions`), `extra_commands` = host command names
    /// beyond [`crate::sign_and_chat::DEFAULT_COMMANDS`] (vanilla's
    /// Brigadier tree); both matched case-insensitively on the token
    /// prefix and returned sorted for a deterministic cycle order.
    pub fn refresh_suggestions(&mut self, players: &[String], extra_commands: &[String]) {
        self.suggestions.clear();
        self.suggestion_scroll = 0;
        self.cycle = None;
        let (start, end) = self.token_bounds();
        let token: String = self.text.chars().skip(start).take(end - start).collect();
        if token.is_empty() {
            self.suggestions_dirty = false;
            return;
        }
        if let Some(stripped) = token.strip_prefix('/') {
            let prefix = stripped.to_lowercase();
            for cmd in crate::sign_and_chat::DEFAULT_COMMANDS
                .iter()
                .map(|s| s.to_string())
                .chain(extra_commands.iter().cloned())
            {
                let name = cmd.trim_start_matches('/');
                if name.to_lowercase().starts_with(&prefix) {
                    let shown = if cmd.starts_with('/') {
                        cmd
                    } else {
                        format!("/{cmd}")
                    };
                    if !self.suggestions.contains(&shown) {
                        self.suggestions.push(shown);
                    }
                }
            }
        } else {
            let prefix = token.to_lowercase();
            for player in players {
                if player.to_lowercase().starts_with(&prefix) && !self.suggestions.contains(player)
                {
                    self.suggestions.push(player.clone());
                }
            }
        }
        self.suggestions.sort();
        self.suggestions_dirty = false;
    }

    /// `CommandSuggestions` Tab. `forward` = Tab, `!forward` =
    /// Shift-Tab. First extends the token to the longest common prefix
    /// of all candidates; once the buffer already equals it, cycles the
    /// sorted candidates. Returns the new buffer text when a completion
    /// was applied, `None` when there is nothing to complete.
    ///
    /// Only an *unedited* buffer continues a previous cycle — vanilla's
    /// `CycleState` stores `(input, caret, index)` and resets on any
    /// `updateCommandInfo`.
    pub fn tab(
        &mut self,
        forward: bool,
        players: &[String],
        extra_commands: &[String],
    ) -> Option<String> {
        if self.suggestions_dirty {
            self.refresh_suggestions(players, extra_commands);
        }
        if self.suggestions.is_empty() {
            return None;
        }
        let (start, end) = self.token_bounds();
        let token: String = self.text.chars().skip(start).take(end - start).collect();
        let continuing = self
            .cycle
            .as_ref()
            .is_some_and(|(t, c, _)| *t == self.text && *c == self.cursor_chars);
        if !continuing {
            // `fillNode`: extend to the longest common prefix first.
            let common = longest_common_prefix(&self.suggestions);
            if !common.is_empty() && common != token {
                self.apply_completion(start, end, &common);
                self.cycle = Some((self.text.clone(), self.cursor_chars, -1));
                self.update_suggestion_scroll();
                return Some(self.text.clone());
            }
        }
        // Cycle through sorted candidates, wrapping both directions.
        let len = self.suggestions.len() as isize;
        let next = match self.cycle.as_ref().filter(|_| continuing) {
            Some((_, _, i)) => {
                if forward {
                    (*i + 1).rem_euclid(len)
                } else {
                    (*i - 1).rem_euclid(len)
                }
            }
            _ => {
                if forward {
                    0
                } else {
                    len - 1
                }
            }
        };
        let candidate = self.suggestions[next as usize].clone();
        self.apply_completion(start, end, &candidate);
        self.cycle = Some((self.text.clone(), self.cursor_chars, next));
        self.update_suggestion_scroll();
        Some(self.text.clone())
    }

    pub(super) fn token_bounds(&self) -> (usize, usize) {
        // Token = maximal non-whitespace run ending at the caret.
        let chars: Vec<char> = self.text.chars().collect();
        let mut end = self.cursor_chars.min(chars.len());
        let mut start = end;
        while start > 0 && !chars[start - 1].is_whitespace() {
            start -= 1;
        }
        while end < chars.len() && !chars[end].is_whitespace() {
            end += 1;
        }
        (start, end)
    }

    pub(super) fn apply_completion(&mut self, start: usize, end: usize, completion: &str) {
        let chars: Vec<char> = self.text.chars().collect();
        let byte_start = chars[..start].iter().collect::<String>().len();
        let byte_end = chars[..end].iter().collect::<String>().len();
        self.text.replace_range(byte_start..byte_end, completion);
        self.cursor_chars = start + completion.chars().count();
        // Deliberately NOT `invalidate_completion`: vanilla keeps the
        // `CommandSuggestions` list stable while `CycleState` walks it —
        // dirtying here would recompute candidates for the completed
        // token and collapse the cycle to a single match.
    }

    pub(super) fn invalidate_completion(&mut self) {
        self.suggestions_dirty = true;
        self.cycle = None;
    }

    pub(super) fn update_suggestion_scroll(&mut self) {
        let len = self.suggestions.len();
        let max_start = len.saturating_sub(CHAT_SUGGESTION_MAX_ROWS);
        if let Some(sel) = self.selected_suggestion() {
            if sel < self.suggestion_scroll {
                self.suggestion_scroll = sel;
            }
            if sel >= self.suggestion_scroll + CHAT_SUGGESTION_MAX_ROWS {
                self.suggestion_scroll = sel + 1 - CHAT_SUGGESTION_MAX_ROWS;
            }
        }
        self.suggestion_scroll = self.suggestion_scroll.min(max_start);
    }

    pub(super) fn byte_of_char(&self, char_idx: usize) -> usize {
        self.text
            .char_indices()
            .nth(char_idx)
            .map_or(self.text.len(), |(b, _)| b)
    }
}

/// Longest common prefix of all candidates (vanilla
/// `CommandSuggestions`/`StringUtil.getCommonPrefix`); `""` when the
/// candidate set is empty or shares nothing.
pub(super) fn longest_common_prefix(candidates: &[String]) -> String {
    let Some(first) = candidates.first() else {
        return String::new();
    };
    let mut end = first.len();
    for cand in &candidates[1..] {
        end = end.min(cand.len());
        let mut i = 0;
        while i < end && first.as_bytes()[i] == cand.as_bytes()[i] {
            i += 1;
        }
        end = i;
        if end == 0 {
            break;
        }
    }
    // Never split a UTF-8 boundary.
    while !first.is_char_boundary(end) {
        end -= 1;
    }
    first[..end].to_string()
}
