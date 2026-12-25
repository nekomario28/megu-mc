// SPDX-License-Identifier: LGPL-3.0-or-later
//! Field-driven actions: join, create world, and block editors.

use super::hud::invite_code_parse;
use super::input::UiAction;
use super::screens::{
    parse_server_address, seed_from_text, CreateWorldPayload, MultiplayerSubView,
    SingleplayerSubView, StructureBlockAction,
};
use super::ui_state::UiState;

impl UiState {
    pub(super) fn try_join(&mut self) -> Vec<UiAction> {
        let text = self.join_code_text.trim();
        // A pasted `megu-friend:` guest link takes the 128-bit-token join
        // path; the host re-parses it (fail-closed) before connecting.
        if text.to_ascii_lowercase().starts_with("megu-friend:") {
            self.join_error = false;
            return vec![UiAction::JoinGuestLink {
                link: text.to_string(),
            }];
        }
        match invite_code_parse(&self.join_code_text) {
            Some(code) => {
                self.join_error = false;
                vec![UiAction::JoinWithCode(code)]
            }
            None => {
                self.join_error = true;
                Vec::new()
            }
        }
    }

    /// Friends `[Add]` (or Enter on the `megu-id:` field): emits the
    /// pairing request; the host validates fail-closed (bad checksum,
    /// duplicate, self-key) and reports through `friends.add_error`.
    pub(super) fn try_add_friend(&mut self) -> Vec<UiAction> {
        let name = self.friends.add_name_text.trim();
        let friend_id = self.friends.add_id_text.trim();
        if friend_id.is_empty() {
            self.friends.add_error = Some(self.status_line(
                "Paste a megu-id: to add",
                "追加する megu-id: を貼り付けてください",
            ));
            return Vec::new();
        }
        let name = if name.is_empty() {
            // Unnamed friends display as their truncated id until the
            // player renames them (no rename UI yet).
            friend_id.chars().take(16).collect::<String>()
        } else {
            name.to_string()
        };
        self.friends.add_error = None;
        vec![UiAction::AddFriend {
            name,
            friend_id: friend_id.to_string(),
        }]
    }

    /// "Create & Play" (or Enter on the seed field): the name the field
    /// shows trimmed — an empty field falls back to the `"New World"`
    /// default — plus the parsed seed. The host re-checks the name with
    /// `validate_world_name` and reports failures through the visible
    /// `title_status` line, so nothing here fails silently.
    pub(super) fn try_create_world(&mut self) -> Vec<UiAction> {
        let trimmed = self.singleplayer.new_name.trim();
        let name = if trimmed.is_empty() {
            "New World".to_string()
        } else {
            trimmed.to_string()
        };
        vec![UiAction::PlayWorld {
            name,
            seed: seed_from_text(&self.singleplayer.seed_text),
        }]
    }

    /// Read the create-and-play payload that corresponds to the current
    /// Singleplayer form. Hosts use this together with
    /// `UiAction::PlayWorld` so game-mode/difficulty survive the stable
    /// cross-crate action contract.
    pub fn create_world_payload(&self) -> CreateWorldPayload {
        let trimmed = self.singleplayer.new_name.trim();
        CreateWorldPayload {
            name: if trimmed.is_empty() {
                "New World".to_string()
            } else {
                trimmed.to_string()
            },
            seed: seed_from_text(&self.singleplayer.seed_text),
            game_mode: self.singleplayer.game_mode,
            difficulty: self.singleplayer.difficulty,
            allow_commands: self.singleplayer.effective_allow_commands(),
            world_type: self.singleplayer.world_type,
            generate_structures: self.singleplayer.generate_structures,
            bonus_chest: self.singleplayer.bonus_chest,
        }
    }

    /// Multiplayer Join (or Enter on the direct-connect field): the
    /// typed `host[:port]` wins over the highlighted row, matching
    /// vanilla's "type an address, press Join" flow. Bad input lands on
    /// the inline status banner instead of failing silently.
    pub(super) fn try_join_server(&mut self) -> Vec<UiAction> {
        let direct = self.multiplayer.address_text.trim();
        if !direct.is_empty() {
            return match parse_server_address(direct) {
                Some((address, port)) => {
                    self.multiplayer.status = None;
                    vec![UiAction::JoinServer { address, port }]
                }
                None => {
                    self.multiplayer.status = Some(
                        self.status_line("Invalid server address", "サーバーアドレスが無効です"),
                    );
                    Vec::new()
                }
            };
        }
        match self
            .multiplayer
            .selected
            .and_then(|i| self.multiplayer.servers.get(i))
        {
            Some(entry) => {
                self.multiplayer.status = None;
                vec![UiAction::JoinServer {
                    address: entry.address.clone(),
                    port: entry.port,
                }]
            }
            None => {
                self.multiplayer.status = Some(self.status_line(
                    "Select a server or enter an address",
                    "サーバーかアドレスを入力してください",
                ));
                Vec::new()
            }
        }
    }

    /// Multiplayer Add: persist the typed `host[:port]` through the
    /// host's store (`name` mirrors the typed text until a rename UI
    /// exists — the row stays honest about what it connects to).
    pub(super) fn try_add_server(&mut self) -> Vec<UiAction> {
        let direct = self.multiplayer.address_text.trim();
        match parse_server_address(direct) {
            Some((address, port)) => {
                self.multiplayer.status = None;
                vec![UiAction::SaveServer {
                    name: direct.to_string(),
                    address,
                    port,
                }]
            }
            None => {
                self.multiplayer.status =
                    Some(self.status_line("Invalid server address", "サーバーアドレスが無効です"));
                Vec::new()
            }
        }
    }

    pub(super) fn unfocus_fields(&mut self) {
        self.fps_field_focused = false;
        self.join_field_focused = false;
        self.singleplayer.name_focused = false;
        self.singleplayer.seed_focused = false;
        self.singleplayer.edit_name_focused = false;
        self.multiplayer.address_focused = false;
        self.multiplayer.edit_name_focused = false;
        self.multiplayer.edit_address_focused = false;
        self.friends.name_focused = false;
        self.friends.id_focused = false;
        self.friends.relay_focused = false;
        self.command_block.command_focused = false;
        self.structure_block.name_focused = false;
        self.structure_block.seed_focused = false;
        self.jigsaw_block.focused_field = None;
    }

    pub(super) fn try_save_edit_world(&mut self) -> Vec<UiAction> {
        let SingleplayerSubView::EditWorld(index) = self.singleplayer.sub_view else {
            return Vec::new();
        };
        let Some(old_name) = self.singleplayer.worlds.get(index).cloned() else {
            self.singleplayer.sub_view = SingleplayerSubView::List;
            return Vec::new();
        };
        let new_name = self.singleplayer.edit_name_text.trim().to_string();
        if new_name.is_empty() {
            self.title_status = Some(
                self.status_line("World name cannot be empty", "ワールド名を入力してください"),
            );
            return Vec::new();
        }
        self.title_status = None;
        self.singleplayer.sub_view = SingleplayerSubView::List;
        self.singleplayer.edit_name_focused = false;
        if old_name == new_name {
            return Vec::new();
        }
        if let Some(slot) = self.singleplayer.worlds.get_mut(index) {
            *slot = new_name.clone();
        }
        vec![UiAction::RenameWorld { old_name, new_name }]
    }

    pub(super) fn try_direct_connect_server(&mut self) -> Vec<UiAction> {
        let direct = self.multiplayer.address_text.trim();
        match parse_server_address(direct) {
            Some((address, port)) => {
                self.multiplayer.status = None;
                self.multiplayer.sub_view = MultiplayerSubView::List;
                vec![UiAction::JoinServer { address, port }]
            }
            None => {
                self.multiplayer.status =
                    Some(self.status_line("Invalid server address", "サーバーアドレスが無効です"));
                Vec::new()
            }
        }
    }

    pub(super) fn try_save_edit_server(&mut self) -> Vec<UiAction> {
        let MultiplayerSubView::EditServer(index) = self.multiplayer.sub_view else {
            return Vec::new();
        };
        if index >= self.multiplayer.servers.len() {
            self.multiplayer.sub_view = MultiplayerSubView::List;
            return Vec::new();
        }
        let raw_addr = self.multiplayer.edit_address_text.trim();
        match parse_server_address(raw_addr) {
            Some((address, port)) => {
                let trimmed_name = self.multiplayer.edit_name_text.trim();
                let name = if trimmed_name.is_empty() {
                    address.clone()
                } else {
                    trimmed_name.to_string()
                };
                if let Some(entry) = self.multiplayer.servers.get_mut(index) {
                    entry.name = name.clone();
                    entry.address = address.clone();
                    entry.port = port;
                }
                self.multiplayer.status = None;
                self.multiplayer.sub_view = MultiplayerSubView::List;
                vec![UiAction::EditServer {
                    index,
                    name,
                    address,
                    port,
                }]
            }
            None => {
                self.multiplayer.status =
                    Some(self.status_line("Invalid server address", "サーバーアドレスが無効です"));
                Vec::new()
            }
        }
    }

    pub(super) fn commit_command_block(&mut self) -> Vec<UiAction> {
        let snapshot = self.command_block.clone();
        let mut actions = vec![UiAction::SaveCommandBlock(snapshot)];
        actions.extend(self.back_action());
        actions
    }

    pub(super) fn commit_structure_block(&mut self, action: StructureBlockAction) -> Vec<UiAction> {
        let snapshot = self.structure_block.clone();
        let mut actions = vec![UiAction::SaveStructureBlock {
            state: snapshot,
            action,
        }];
        actions.extend(self.back_action());
        actions
    }

    pub(super) fn commit_jigsaw_block(&mut self) -> Vec<UiAction> {
        let snapshot = self.jigsaw_block.clone();
        let mut actions = vec![UiAction::SaveJigsawBlock(snapshot)];
        actions.extend(self.back_action());
        actions
    }
}
