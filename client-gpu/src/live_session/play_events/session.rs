// SPDX-License-Identifier: LGPL-3.0-or-later
//! Exhaustive play-event dispatch and its themed handlers.

use super::*;

impl LiveSession {
    /// End-credits completion: Protocol 767 uses the same `client_command`
    /// action (`PERFORM_RESPAWN = 0`) as death respawn, but vanilla sends it
    /// while the player is still alive when the credits close or when the
    /// server emits `WIN_GAME` with value `0`. It is intentionally independent
    /// of [`DeathLoopState`]'s death guard and remains retryable.
    pub fn send_end_credits_complete(&mut self) -> bool {
        if !matches!(self.status, SessionStatus::Playing) {
            return false;
        }
        let accepted = self.send_cmd(WorkerCommand::ClientCommand { action: 0 });
        if accepted {
            self.pending_end_credits = false;
        }
        accepted
    }

    pub(in crate::live_session) fn on_play_player_combat_kill(&mut self) {
        // `death.apply` above already folded the kill into the
        // death loop (dead + cause + victim id); the UI sync
        // turns it into `Screen::Death`.
        self.sync_hud_combat();
    }

    pub(in crate::live_session) fn on_play_transfer(&mut self, host: String, port: i32) {
        match handle_transfer_packet(&host, port) {
            Ok(target) => self.pending_transfer = Some(target),
            Err(reason) => {
                self.status = SessionStatus::Disconnected(reason);
            }
        };
    }

    pub(in crate::live_session) fn on_play_ping(&mut self, id: i32) {
        // The worker answers the `pong` at read time (never gated
        // on render-thread drain); this records the probe so the
        // event is observably consumed session-side too.
        self.last_server_ping = Some(id);
    }

    pub(in crate::live_session) fn on_play_cookie_request(&mut self, key: String) {
        // The worker answers `cookie_response` at read time from
        // `PlayClient::cookies`; record the latest requested key
        // session-side as well.
        self.last_cookie_request = Some(key);
    }

    pub(in crate::live_session) fn on_play_store_cookie(&mut self, key: String, payload: Vec<u8>) {
        if payload.len() <= 5120
            && (self.server_cookies.contains_key(&key) || self.server_cookies.len() < 256)
        {
            self.server_cookies.insert(key, payload);
        };
    }

    pub(in crate::live_session) fn on_play_player_abilities(
        &mut self,
        flags: u8,
        flying_speed: f32,
        walking_speed: f32,
    ) {
        // The server is authoritative: a flag sync can grant or
        // revoke `may_fly` (game-mode change) and force-drop
        // `flying`, so fold the whole byte in and mirror the
        // flying bit into the local physics prediction.
        // `Abilities.flying` is the movement gate (`Player.travel`
        // and `Player.getFlyingSpeed` read only that bit); `may_fly`
        // only licenses the double-jump toggle in `toggle_flight`.
        self.player_abilities = LivePlayerAbilities {
            flags,
            flying_speed,
            walking_speed,
        };
        self.physics_state.is_creative_flying =
            self.player_abilities.flying() && self.riding_vehicle.is_none();
        // `flying_speed` is the kernel's `Player.getFlyingSpeed`
        // acceleration, so it travels with the flag mirror.
        self.physics_state.flying_speed = flying_speed;
    }

    pub(in crate::live_session) fn on_play_resource_pack_push(
        &mut self,
        uuid: [u8; 16],
        forced: bool,
        url: String,
    ) {
        // Track the pushed pack, then answer promptly. The client
        // never downloads arbitrary remote URLs; acknowledging
        // with ACCEPTED + SUCCESSFULLY_LOADED keeps required-pack
        // servers from timing the client out, and the `forced`
        // flag is surfaced through the recorded stack.
        if self.server_resource_packs.len() >= 32 {
            self.server_resource_packs.pop_front();
        }
        self.server_resource_packs.push_back(uuid);
        self.send_resource_pack_response(uuid, megu_client::protocol::RESOURCE_PACK_ACCEPTED);
        self.send_resource_pack_response(
            uuid,
            megu_client::protocol::RESOURCE_PACK_SUCCESSFULLY_LOADED,
        );
        let _ = (forced, url);
    }

    pub(in crate::live_session) fn on_play_resource_pack_pop(&mut self, uuid: Option<[u8; 16]>) {
        match uuid {
            Some(uuid) => {
                // A targeted pop removes just that pack; the
                // DISCARDED echo tells the server the pack is
                // gone client-side.
                self.server_resource_packs.retain(|known| *known != uuid);
                self.send_resource_pack_response(
                    uuid,
                    megu_client::protocol::RESOURCE_PACK_DISCARDED,
                );
            }
            None => {
                // UUID-less pops clear every server pack (vanilla
                // applies the same all-or-nothing rule).
                let drained: Vec<[u8; 16]> = self.server_resource_packs.drain(..).collect();
                for uuid in drained {
                    self.send_resource_pack_response(
                        uuid,
                        megu_client::protocol::RESOURCE_PACK_DISCARDED,
                    );
                }
            }
        };
    }

    pub(in crate::live_session) fn on_play_disconnect(&mut self, reason: String) {
        // The next connection builds a fresh player entity, so no
        // frost state may survive the dead session.
        self.ticks_frozen = 0;
        self.status = SessionStatus::Disconnected(reason);
    }

    pub fn take_pending_end_credits(&mut self) -> bool {
        std::mem::replace(&mut self.pending_end_credits, false)
    }
}
