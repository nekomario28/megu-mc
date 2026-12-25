// SPDX-License-Identifier: LGPL-3.0-or-later
//! Chat lines, command suggestions and item cooldowns.

use super::*;

/// Stored `command_suggestions` reply: the C2S `transaction_id` plus the
/// buffer range (`start`/`length`, char indices) the server completed
/// over and the candidate texts (tooltips already decoded away —
/// `WireSuggestion::tooltip_nbt` stays packet-side for now).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerCommandSuggestions {
    pub transaction_id: i32,
    pub start: i32,
    pub length: i32,
    pub matches: Vec<String>,
}

/// Deletion key for one chat line: `player_chat`'s global message index
/// and 256-byte signature, either of which `delete_chat` can name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChatMessageKey {
    pub index: i32,
    pub signature: Option<[u8; 256]>,
}

/// Drop the oldest `count` styled chat lines so the mirror stays aligned with
/// `hud.chat_lines`.
pub(in crate::live_session) fn drain_chat_prefix(lines: &mut Vec<ChatLine>, count: usize) {
    let count = count.min(lines.len());
    lines.drain(..count);
}

/// One `system_chat` component as the UI crate's display line.
///
/// The two span type families are the same seam the rest of the HUD uses
/// (`client-app` decodes the wire component into `megu_client::protocol` runs,
/// `client-ui` paints its own zero-dependency twins), so this is the one place
/// they are mapped. A component that fails to decode yields an empty line — the
/// row then paints through the plain `hud.chat_lines` text instead of losing
/// the message.
pub(in crate::live_session) fn chat_line_from_component(component_nbt: &[u8]) -> ChatLine {
    let spans = match megu_client::protocol::decode_chat_spans_nbt(component_nbt) {
        Ok(spans) => spans,
        Err(_) => return ChatLine::default(),
    };
    let mut line = ChatLine::default();
    for span in spans {
        let mut display = ChatSpan::plain(span.text);
        display.color = span.style.color.map(packed_rgb);
        display.bold = span.style.bold;
        display.italic = span.style.italic;
        display.underlined = span.style.underlined;
        display.strikethrough = span.style.strikethrough;
        display.insertion = span.style.insertion;
        display.click = span.style.click.map(chat_click_event);
        display.hover = span.style.hover.map(chat_hover_event);
        line.push(display);
    }
    line
}

pub(in crate::live_session) fn chat_click_event(
    event: megu_client::protocol::WireClickEvent,
) -> ChatClickEvent {
    use megu_client::protocol::WireClickEvent;
    match event {
        WireClickEvent::OpenUrl(url) => ChatClickEvent::OpenUrl(url),
        WireClickEvent::RunCommand(command) => ChatClickEvent::RunCommand(command),
        WireClickEvent::SuggestCommand(command) => ChatClickEvent::SuggestCommand(command),
        WireClickEvent::CopyToClipboard(text) => ChatClickEvent::CopyToClipboard(text),
    }
}

pub(in crate::live_session) fn chat_hover_event(
    event: megu_client::protocol::WireHoverEvent,
) -> ChatHoverEvent {
    use megu_client::protocol::WireHoverEvent;
    match event {
        WireHoverEvent::ShowText(lines) => ChatHoverEvent::ShowText(lines),
        WireHoverEvent::ShowItem { id, count } => ChatHoverEvent::ShowItem { id, count },
        WireHoverEvent::ShowEntity {
            name,
            entity_type,
            uuid,
        } => ChatHoverEvent::ShowEntity {
            name,
            entity_type,
            uuid,
        },
    }
}

/// Seed the session command dispatcher with the vanilla command-name set
/// (`zsh_command_bar`'s `COMMAND_SPECS`) so `complete_suggestions` answers the literals the bar
/// highlights before any `declare_commands`.
pub(in crate::live_session) fn seeded_command_dispatcher() -> CommandDispatcher {
    let mut dispatcher = CommandDispatcher::new();
    for name in megu_client::zsh_command_bar::vanilla_command_names() {
        let _ = dispatcher.register_literal(name);
    }
    dispatcher
}

impl LiveSession {
    /// One 20 Hz client tick of item cooldowns — the window drives this
    /// from the frame clock; expired entries drop out of
    /// `hud.item_cooldowns` so the hotbar wipe ends cleanly.
    pub fn tick_item_cooldowns(&mut self) {
        if self.item_cooldowns.is_empty() {
            return;
        }
        self.item_cooldowns.retain(|_, cd| {
            cd.remaining_ticks -= 1;
            cd.remaining_ticks > 0
        });
        self.sync_hud_item_cooldowns();
    }

    /// One chat line into the bounded HUD scrollback (vanilla's 100-line
    /// cap — oldest evicted first).
    pub fn push_chat_line(&mut self, line: String) {
        self.push_chat_line_keyed(line, None);
    }

    /// Wipe the HUD scrollback plus its retraction keys and styled mirror
    /// (debug clear / reconnect reset paths that host code owns).
    pub fn clear_chat_log(&mut self) {
        self.hud.chat_lines.clear();
        self.hud.chat_input.screen_lines.clear();
        self.chat_log_keys.clear();
        self.hud_revision += 1;
    }

    /// Apply the configured chat history capacity immediately, evicting
    /// oldest entries when the setting is reduced.
    pub fn set_chat_history_limit(&mut self, limit: usize) {
        self.chat_history_limit = limit.clamp(100, 5000);
        let excess = self
            .hud
            .chat_lines
            .len()
            .saturating_sub(self.chat_history_limit);
        if excess > 0 {
            self.hud.chat_lines.drain(..excess);
            drain_chat_prefix(&mut self.hud.chat_input.screen_lines, excess);
            self.chat_log_keys
                .drain(..excess.min(self.chat_log_keys.len()));
            self.hud_revision += 1;
        }
    }

    /// [`push_chat_line`](Self::push_chat_line) carrying the `player_chat`
    /// deletion key (`index` + `signature`) so `delete_chat` can retract
    /// the line later.
    pub(in crate::live_session) fn push_chat_line_keyed(
        &mut self,
        line: String,
        key: Option<ChatMessageKey>,
    ) {
        self.push_chat_line_styled(line, key, ChatLine::default());
    }

    /// [`push_chat_line_keyed`](Self::push_chat_line_keyed) with the line's
    /// style runs, which mirror into `hud.chat_input.screen_lines` index for
    /// index so the HUD can paint styles and resolve `clickEvent`s.
    pub(in crate::live_session) fn push_chat_line_styled(
        &mut self,
        line: String,
        key: Option<ChatMessageKey>,
        styled: ChatLine,
    ) {
        self.hud.chat_lines.push(line);
        self.hud.chat_input.screen_lines.push(styled);
        self.chat_log_keys.push_back(key);
        if self.hud.chat_lines.len() > self.chat_history_limit {
            let excess = self.hud.chat_lines.len() - self.chat_history_limit;
            self.hud.chat_lines.drain(..excess);
            drain_chat_prefix(&mut self.hud.chat_input.screen_lines, excess);
            self.chat_log_keys
                .drain(..excess.min(self.chat_log_keys.len()));
        }
        self.hud_revision += 1;
    }

    /// One `system_chat` packet: `text` is the flattened line the `PlayEvent`
    /// carries, `component_nbt` the same packet's anonymous-NBT component.
    ///
    /// The styled runs are kept only when the component decodes; a failure
    /// leaves an empty (aligned) line so the row still paints its plain text
    /// instead of losing the message.
    pub(in crate::live_session) fn apply_chat_line(
        &mut self,
        text: String,
        overlay: bool,
        component_nbt: &[u8],
    ) {
        if overlay {
            self.hud.actionbar = text.clone();
            self.hud_revision += 1;
            self.chat_message = Some(text);
            return;
        }
        let styled = chat_line_from_component(component_nbt);
        self.push_chat_line_styled(text.clone(), None, styled);
        self.chat_message = Some(text);
    }

    /// Keep `chat_log_keys` exactly parallel to `hud.chat_lines`: host
    /// code may append status lines to `hud.chat_lines` directly, so any
    /// surplus gets unsigned `None` keys on the right side.
    pub(in crate::live_session) fn reconcile_chat_keys(&mut self) {
        while self.chat_log_keys.len() < self.hud.chat_lines.len() {
            self.chat_log_keys.push_back(None);
        }
        while self.chat_log_keys.len() > self.hud.chat_lines.len() {
            self.chat_log_keys.pop_front();
        }
    }

    /// `command_suggestions` reply for a C2S request — stored for the
    /// window to fold into the chat bar's completion menu (matching
    /// `transaction_id` checked there; stale replies stay ignored).
    pub(in crate::live_session) fn apply_command_suggestions(
        &mut self,
        reply: ServerCommandSuggestions,
    ) {
        self.command_suggestions = Some(reply);
        self.command_suggestions_rev = self.command_suggestions_rev.wrapping_add(1);
    }

    /// `custom_chat_completions` (aka `chat_completions`) actions:
    /// 0 add, 1 remove, 2 set — the vanilla `CustomChatCompletions`
    /// word set merged into plain-chat tab completion.
    pub(in crate::live_session) fn apply_chat_completions(
        &mut self,
        action: i32,
        entries: &[String],
    ) {
        match action {
            0 => {
                for entry in entries {
                    self.custom_chat_completions.insert(entry.clone());
                }
            }
            1 => {
                for entry in entries {
                    self.custom_chat_completions.remove(entry);
                }
            }
            _ => {
                self.custom_chat_completions = entries.iter().cloned().collect();
            }
        }
        self.custom_chat_completions_rev = self.custom_chat_completions_rev.wrapping_add(1);
    }

    /// `cooldown` S2C: start (or replace) the cooldown on item registry
    /// `item` for `ticks` ticks at the 20 Hz client tick. `ticks <= 0`
    /// clears — the packet only ever carries positive durations, so a
    /// non-positive value is treated as a removal guard.
    pub(in crate::live_session) fn apply_cooldown(&mut self, item: i32, ticks: i32) {
        if ticks > 0 {
            self.item_cooldowns.insert(
                item,
                ItemCooldown {
                    remaining_ticks: ticks,
                    total_ticks: ticks,
                },
            );
        } else {
            self.item_cooldowns.remove(&item);
        }
        self.sync_hud_item_cooldowns();
    }

    /// Mirror `item_cooldowns` into `hud.item_cooldowns` keyed by the
    /// same registry name `sync_hud_inventory` writes into `hud.hotbar`
    /// — the layout's slot wipe matches on that name.
    pub(in crate::live_session) fn sync_hud_item_cooldowns(&mut self) {
        self.hud.item_cooldowns = self
            .item_cooldowns
            .iter()
            .filter(|(_, cd)| cd.remaining_ticks > 0)
            .map(|(item, cd)| {
                (
                    crate::recipe_ingest::item_name_for_id(*item as u32),
                    cd.remaining_ticks as f32 / i32::max(cd.total_ticks, 1) as f32,
                )
            })
            .collect();
        self.hud_revision += 1;
    }

    /// `delete_chat` S2C: retract the message the packet identifies —
    /// signature match when present, global chat index otherwise.
    pub(in crate::live_session) fn apply_delete_chat(
        &mut self,
        message_index: Option<i32>,
        signature: Option<[u8; 256]>,
    ) {
        self.reconcile_chat_keys();
        let position = self.chat_log_keys.iter().position(|key| {
            key.is_some_and(|key| match (signature, message_index) {
                (Some(sig), _) => key.signature == Some(sig),
                (None, Some(index)) => key.index == index,
                (None, None) => false,
            })
        });
        if let Some(position) = position {
            self.hud.chat_lines.remove(position);
            if position < self.hud.chat_input.screen_lines.len() {
                self.hud.chat_input.screen_lines.remove(position);
            }
            self.chat_log_keys.remove(position);
            self.hud_revision += 1;
        }
    }

    /// `reset_chat` S2C: the server cleared the whole chat history —
    /// drop every line plus its deletion key and its styled mirror (vanilla
    /// wipes the log).
    pub(in crate::live_session) fn apply_reset_chat(&mut self) {
        self.hud.chat_lines.clear();
        self.hud.chat_input.screen_lines.clear();
        self.chat_log_keys.clear();
        self.hud_revision += 1;
    }
}
