// SPDX-License-Identifier: LGPL-3.0-or-later
//! Exhaustive play-event dispatch and its themed handlers.

use super::*;
use megu_client::protocol::{WireAdvancement, WireAdvancementProgress, WireSuggestion};

impl LiveSession {
    /// Session-side effects for survival state packets whose persistent
    /// world mirror is maintained by `WorldState::apply_play_event` above.
    pub(in crate::live_session) fn on_play_initialize_border(&mut self) {
        self.sync_survival_hud();
        self.bump_hud_revision();
    }

    pub(in crate::live_session) fn on_play_set_border_center(&mut self) {
        self.sync_survival_hud();
        self.bump_hud_revision();
    }

    pub(in crate::live_session) fn on_play_set_border_size(&mut self) {
        self.sync_survival_hud();
        self.bump_hud_revision();
    }

    pub(in crate::live_session) fn on_play_set_border_lerp_size(&mut self) {
        self.sync_survival_hud();
        self.bump_hud_revision();
    }

    pub(in crate::live_session) fn on_play_set_border_warning_distance(&mut self) {
        self.sync_survival_hud();
        self.bump_hud_revision();
    }

    pub(in crate::live_session) fn on_play_set_border_warning_delay(&mut self) {
        self.sync_survival_hud();
        self.bump_hud_revision();
    }

    pub(in crate::live_session) fn on_play_set_default_spawn_position(&mut self) {
        self.sync_survival_hud();
        self.bump_hud_revision();
    }

    pub(in crate::live_session) fn on_play_award_stats(&mut self) {
        self.sync_survival_hud();
        self.bump_hud_revision();
    }

    pub(in crate::live_session) fn on_play_change_difficulty(&mut self) {
        self.sync_survival_hud();
        self.bump_hud_revision();
    }

    pub(in crate::live_session) fn on_play_player_look_at(
        &mut self,
        anchor: i32,
        target: [f64; 3],
        entity: Option<(i32, i32)>,
    ) {
        self.apply_player_look_at(anchor, target, entity);
        self.sync_survival_hud();
        self.bump_hud_revision();
    }

    pub(in crate::live_session) fn on_play_ticking_state(&mut self) {
        self.sync_survival_hud();
        self.bump_hud_revision();
    }

    pub(in crate::live_session) fn on_play_ticking_step(&mut self) {
        self.sync_survival_hud();
        self.bump_hud_revision();
    }

    pub(in crate::live_session) fn on_play_server_data(&mut self) {
        self.sync_survival_hud();
        self.bump_hud_revision();
    }

    pub(in crate::live_session) fn on_play_chunk_batch_start(&mut self) {
        self.chunk_batch_started_at = Some(Instant::now());
        self.sync_survival_hud();
        self.bump_hud_revision();
    }

    pub(in crate::live_session) fn on_play_chunk_batch_finished(&mut self) {
        if let Some(started) = self.chunk_batch_started_at.take() {
            self.chunk_batch_last_ms =
                Some(started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32);
        };
        self.sync_survival_hud();
        self.bump_hud_revision();
    }

    pub(in crate::live_session) fn on_play_pong_response(&mut self, id: i64) {
        if self
            .pending_ping_probe
            .is_some_and(|(pending_id, _)| pending_id == id)
        {
            let (_, sent_at) = self.pending_ping_probe.take().expect("checked above");
            let rtt = sent_at.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
            self.pong_rtt_ms = Some(rtt);
        };
        self.sync_survival_hud();
        self.bump_hud_revision();
    }

    /// Mirror survival/session facts into the canonical HUD state every
    /// client frame; the world packet handlers own the underlying data.
    pub(in crate::live_session) fn sync_survival_hud(&mut self) {
        let before = (
            self.hud.world_border_warning_intensity,
            self.hud.world_border_distance_blocks,
            self.hud.spawn_compass_bearing_deg,
            self.hud.server_difficulty,
            self.hud.server_tick_rate,
            self.hud.server_ticks_frozen,
            self.hud.server_tick_steps,
            self.hud.pong_rtt_ms,
            self.hud.chunk_batch_active,
            self.hud.chunk_batch_last_ms,
            self.hud.server_motd.clone(),
            self.hud.server_enforces_secure_chat,
        );
        let before_frozen = self.hud.fully_frozen;
        let magic_changed = self.hud.magic != self.magic;
        let pose = self.pose;
        if let Some(pose) = pose {
            let (distance, intensity) = self
                .world
                .world_border
                .warning_at(pose.feet[0], pose.feet[2]);
            self.hud.world_border_distance_blocks = Some(distance);
            self.hud.world_border_warning_intensity = intensity;
        } else {
            self.hud.world_border_distance_blocks = None;
            self.hud.world_border_warning_intensity = 0.0;
        }
        self.hud.spawn_compass_bearing_deg = pose.and_then(|pose| {
            self.world
                .default_spawn_position
                .map(|([x, _y, z], _angle)| {
                    let dx = f64::from(x) + 0.5 - pose.feet[0];
                    let dz = f64::from(z) + 0.5 - pose.feet[2];
                    (-dx).atan2(dz).to_degrees().rem_euclid(360.0) as f32
                })
        });
        self.hud.server_difficulty = self.world.difficulty;
        self.hud.server_tick_rate = self.world.server_tick_rate;
        self.hud.server_ticks_frozen = self.world.server_ticks_frozen;
        self.hud.server_tick_steps = self.world.server_tick_steps;
        self.hud.pong_rtt_ms = self.pong_rtt_ms;
        self.hud.compact_debug_hud_data.ping_ms =
            self.pong_rtt_ms.map(|ms| ms.min(u32::from(u16::MAX)));
        self.hud.chunk_batch_active = self.world.chunk_batch_active;
        self.hud.chunk_batch_last_ms = self.chunk_batch_last_ms;
        self.hud.server_motd = self.world.server_motd.clone();
        self.hud.server_enforces_secure_chat = self.world.server_enforces_secure_chat;
        // `Entity.isFullyFrozen()`: `ticksFrozen >= getTicksRequiredToFreeze()`
        // (140). It selects the frozen heart family, and is a different
        // question from `HudScreenOverlay::freezing_alpha`'s partial frost.
        self.hud.fully_frozen =
            self.ticks_frozen >= megu_ui::screen_effects::TICKS_REQUIRED_TO_FREEZE;
        self.hud.magic = self.magic.clone();
        let after = (
            self.hud.world_border_warning_intensity,
            self.hud.world_border_distance_blocks,
            self.hud.spawn_compass_bearing_deg,
            self.hud.server_difficulty,
            self.hud.server_tick_rate,
            self.hud.server_ticks_frozen,
            self.hud.server_tick_steps,
            self.hud.pong_rtt_ms,
            self.hud.chunk_batch_active,
            self.hud.chunk_batch_last_ms,
            self.hud.server_motd.clone(),
            self.hud.server_enforces_secure_chat,
        );
        if before != after || before_frozen != self.hud.fully_frozen || magic_changed {
            self.bump_hud_revision();
        }
    }

    pub(in crate::live_session) fn on_play_set_health(
        &mut self,
        health: f32,
        food: i32,
        saturation: f32,
    ) {
        if health < self.hud.health {
            self.hurt_flash_alpha = 1.0;
        }
        self.hud.health = health;
        self.hud.hunger = food.clamp(0, 20) as u8;
        // Vanilla's HUD never draws saturation; carrying the
        // authoritative value lets the opt-in preview read it
        // instead of re-deriving it from the drumstick count.
        self.food_saturation = if saturation.is_finite() {
            saturation.max(0.0)
        } else {
            0.0
        };
        self.bump_hud_revision();
    }

    pub(in crate::live_session) fn on_play_set_experience(&mut self, bar: f32, level: i32) {
        // `total` already fed the death screen's Score line via
        // `death.apply`; the HUD wants bar progress + level.
        self.hud.xp_progress = bar.clamp(0.0, 1.0);
        self.hud.xp_level = level.max(0) as u32;
        self.bump_hud_revision();
    }

    pub(in crate::live_session) fn on_play_system_chat(&mut self, text: String, overlay: bool) {
        if overlay {
            self.hud.actionbar = text.clone();
            self.bump_hud_revision();
        } else {
            self.push_chat_line(text.clone());
        }
        self.chat_message = Some(text);
    }

    pub(in crate::live_session) fn on_play_set_action_bar_text(&mut self, nbt_bytes: Vec<u8>) {
        self.hud.actionbar = nbt_text(&nbt_bytes).unwrap_or_default();
        self.actionbar_nbt = Some(nbt_bytes);
        self.bump_hud_revision();
    }

    pub(in crate::live_session) fn on_play_player_chat(
        &mut self,
        sender: [u8; 16],
        index: i32,
        signature: Option<[u8; 256]>,
        text: String,
    ) {
        // Vanilla renders `<sender> message` for the default
        // chat type; the display name wins when the tab list
        // has one for this sender UUID.
        let name = self
            .player_info
            .get(&sender)
            .and_then(|entry| {
                entry
                    .display_name_nbt
                    .as_deref()
                    .and_then(nbt_text)
                    .or_else(|| entry.name.clone())
            })
            .unwrap_or_else(|| uuid_label(&sender));
        self.push_chat_line_keyed(
            format!("<{name}> {text}"),
            Some(ChatMessageKey { index, signature }),
        );
        self.chat_message = Some(text);
    }

    pub(in crate::live_session) fn on_play_disguised_chat(&mut self, text: String) {
        // The sender is already baked into the undecorated text
        // (team/system chat type) — show it verbatim.
        self.push_chat_line(text.clone());
        self.chat_message = Some(text);
    }

    pub(in crate::live_session) fn on_play_command_suggestions(
        &mut self,
        transaction_id: i32,
        start: i32,
        length: i32,
        matches: Vec<WireSuggestion>,
    ) {
        self.apply_command_suggestions(ServerCommandSuggestions {
            transaction_id,
            start,
            length,
            matches: matches.iter().map(|m| m.text.clone()).collect(),
        });
    }

    pub(in crate::live_session) fn on_play_chat_completions(
        &mut self,
        action: i32,
        entries: Vec<String>,
    ) {
        self.apply_chat_completions(action, &entries);
    }

    pub(in crate::live_session) fn on_play_cooldown(&mut self, item: i32, ticks: i32) {
        self.apply_cooldown(item, ticks);
    }

    pub(in crate::live_session) fn on_play_delete_chat(
        &mut self,
        message_index: Option<i32>,
        signature: Option<[u8; 256]>,
    ) {
        self.apply_delete_chat(message_index, signature);
    }

    pub(in crate::live_session) fn on_play_reset_chat(&mut self) {
        self.apply_reset_chat();
    }

    pub(in crate::live_session) fn on_play_update_advancements(
        &mut self,
        reset: bool,
        advancements: Vec<WireAdvancement>,
        removed: Vec<String>,
        progress: Vec<WireAdvancementProgress>,
    ) {
        if reset {
            self.advancements.clear();
            self.advancement_progress.clear();
        }
        for key in &removed {
            self.advancements.remove(key);
            self.advancement_progress.remove(key);
        }
        for wire in &advancements {
            let (title, description, frame_type, hidden, x, y) = match &wire.display {
                Some(display) => (
                    nbt_text(&display.title_nbt).unwrap_or_default(),
                    nbt_text(&display.description_nbt).unwrap_or_default(),
                    display.frame_type,
                    display.flags & 0x04 != 0,
                    display.x,
                    display.y,
                ),
                None => (String::new(), String::new(), 0, false, 0.0, 0.0),
            };
            // The display `icon` is a full `Slot`; its registry id resolves
            // through the pinned item table so the tab/node item icon paints
            // from the same names the HUD stacks use.
            let (icon_item_id, background) = match &wire.display {
                Some(display) => (
                    decode_item_stack_components(&display.icon_slot_wire)
                        .ok()
                        .filter(|(stack, _)| stack.count > 0 && stack.item_id != 0)
                        .map(|(stack, _)| {
                            crate::recipe_ingest::item_name_for_id(stack.item_id as u32)
                        }),
                    display.background.clone(),
                ),
                None => (None, None),
            };
            self.advancements.insert(
                wire.key.clone(),
                LiveAdvancement {
                    key: wire.key.clone(),
                    parent_id: wire.parent_id.clone(),
                    title,
                    description,
                    frame_type,
                    hidden,
                    x,
                    y,
                    criteria_total: wire
                        .requirements
                        .iter()
                        .map(|group| group.len().max(1))
                        .sum(),
                    icon_item_id,
                    background,
                },
            );
        }
        for wire in &progress {
            let entry = self
                .advancement_progress
                .entry(wire.key.clone())
                .or_default();
            let mut done = 0usize;
            for (criterion, achieved) in &wire.criteria {
                let got = achieved.is_some();
                if got {
                    done += 1;
                }
                entry.criteria.push((criterion.clone(), got));
            }
            entry.done = done;
        }
    }

    pub(in crate::live_session) fn on_play_select_advancements_tab(&mut self, tab: Option<String>) {
        self.advancements_tab = tab;
    }
}
