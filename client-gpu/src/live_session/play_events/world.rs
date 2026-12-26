// SPDX-License-Identifier: LGPL-3.0-or-later
//! Exhaustive play-event dispatch and its themed handlers.

use super::*;
use megu_client::protocol::DecodedChunk;

impl LiveSession {
    pub(in crate::live_session) fn on_play_join_game(&mut self, entity_id: i32) {
        self.player_entity_id = Some(entity_id);
        self.player_info.clear();
        self.sync_hud_tab_list();
        self.sync_hud_players();
        self.sync_hud_map();
        self.bump_hud_revision();
        self.reset_dimension(None);
        self.sync_game_mode_from_world();
    }

    pub(in crate::live_session) fn on_play_respawn(&mut self, respawn_data_kept: Option<u8>) {
        // `ClientPacketListener.handleRespawn` only rebuilds the
        // level — and calls `levelRenderer.allChanged()` — when the
        // packet's dimension differs from the current one; a
        // same-dimension respawn keeps every resident section and
        // resets just the local player.
        let data_kept = respawn_data_kept.unwrap_or(RESPAWN_KEEP_ALL);
        if self.world.take_respawn_changed_dimension() {
            self.reset_dimension(Some(data_kept));
        } else {
            self.reset_local_player_for_respawn(data_kept);
        }
        self.sync_game_mode_from_world();
    }

    pub(in crate::live_session) fn on_play_teleport(&mut self, teleport: TeleportSync) {
        let previous = self.pose;
        let pose = PlayerPose::from_teleport(&teleport, self.pose);
        if let Some(offset) = self.ride_setback_offset(pose.feet) {
            // While riding, this packet is the server restating the
            // seat (`Entity.positionRider`) the mount owns. Adopt it
            // as the passenger attachment instead of writing a second
            // pose, so the two owners agree instead of alternating.
            self.ride_setbacks = self.ride_setbacks.wrapping_add(1);
            self.ride_seat_offset = offset;
            eprintln!(
                "megu-client movement: seat correction while riding \
                 (setback {}, offset [{:.3}, {:.3}, {:.3}])",
                self.ride_setbacks, offset[0], offset[1], offset[2]
            );
            return;
        }
        if self.riding_vehicle.is_some() {
            // A packet the mount cannot explain is not a seat: vanilla
            // `handleMovePlayer` applies it and lets `positionRider`
            // win on the next tick, which is what the seat does here.
            self.ride_setbacks = self.ride_setbacks.wrapping_add(1);
            eprintln!(
                "megu-client movement: position packet while riding is \
                 not seat-shaped (setback {}), applying it for this tick",
                self.ride_setbacks
            );
        }
        if let Some(previous) = previous {
            self.last_motion_delta = [
                pose.feet[0] - previous.feet[0],
                pose.feet[2] - previous.feet[2],
            ];
        }
        self.camera_sync = Some(pose);
        self.physics_state.pos = pose.feet;
        self.physics_state.vel = [0.0; 3];
        self.physics_state.on_ground = false;
        self.physics_state.in_water = false;
        self.physics_state.in_lava = false;
        self.physics_state.eye_in_water = false;
        self.physics_state.swimming = false;
        self.physics_state.fall_distance = 0.0;
        // `handleMovePlayer` → `Entity.absMoveTo`: the packet moves the
        // pose, not the walk facts. A full
        // `reset_physics_interpolation` here would snap `eye_height`
        // back to standing and restart the bob on every server
        // correction, which vanilla never does.
        self.snap_pose_interpolation(pose.feet, pose.yaw, pose.pitch);
        self.was_on_ground = false;
        self.was_submerged = false;
        self.fall_velocity_y = 0.0;
        self.update_audio_listener();
        self.refresh_prefetcher();
    }

    fn note_acoustics_dirty(&mut self) {
        if self.defer_poll_side_effects {
            self.poll_acoustics_dirty = true;
        } else {
            self.audio.mixer.refresh_acoustics();
        }
    }

    fn note_prefetcher_dirty(&mut self) {
        if self.defer_poll_side_effects {
            self.poll_prefetcher_dirty = true;
        } else {
            self.refresh_prefetcher();
        }
    }

    #[allow(clippy::boxed_local)]
    pub(in crate::live_session) fn on_play_chunk_data(&mut self, chunk: Box<DecodedChunk>) {
        let (cx, cz) = (chunk.cx, chunk.cz);
        self.reconcile_kinetic_telemetry_chunk(cx, cz);
        self.acoustic_world.sync_chunk(&self.world, cx, cz);
        self.note_acoustics_dirty();
        self.chunk_fades.note_chunk(cx, cz);
        self.note_prefetcher_dirty();
        self.mark_chunk_column_dirty(cx, cz);
        self.terrain_dirty = true;
    }

    pub(in crate::live_session) fn on_play_block_update(&mut self, pos: [i32; 3], state_id: u32) {
        if self.world.blocks.is_air(state_id) {
            self.evict_kinetic_part((pos[0], pos[1], pos[2]));
        } else {
            self.reconcile_kinetic_telemetry_at((pos[0], pos[1], pos[2]));
        }
        self.acoustic_world.sync_block(&self.world, pos);
        self.note_acoustics_dirty();
        self.mark_block_dirty(pos);
        self.terrain_dirty = true;
    }

    pub(in crate::live_session) fn on_play_section_blocks_update(
        &mut self,
        changes: Vec<([i32; 3], u32)>,
    ) {
        for (pos, state_id) in &changes {
            if self.world.blocks.is_air(*state_id) {
                self.evict_kinetic_part((pos[0], pos[1], pos[2]));
            }
            self.acoustic_world.sync_block(&self.world, *pos);
            self.mark_block_dirty(*pos);
        }
        self.note_acoustics_dirty();
        if !changes.is_empty() {
            self.terrain_dirty = true;
        };
    }

    pub(in crate::live_session) fn on_play_update_light(&mut self, cx: i32, cz: i32) {
        self.mark_chunk_column_dirty(cx, cz);
        self.terrain_dirty = true;
    }

    pub(in crate::live_session) fn on_play_unload_chunk(&mut self, cx: i32, cz: i32) {
        self.evict_kinetic_chunk(cx, cz);
        self.acoustic_world.unload_chunk(cx, cz);
        self.note_acoustics_dirty();
        self.chunk_fades.forget(cx, cz);
        self.note_prefetcher_dirty();
        // The unloaded column's own sections leave tracking
        // entirely — in-flight SectionMesh results drain as stale.
        let min_sy = self.world.dimension.min_section_y();
        for sy in min_sy..min_sy + self.world.dimension.section_count() as i32 {
            let coord = SectionCoord(cx, sy, cz);
            self.section_mesh_lane.remove(coord);
            self.offthread_candidates.remove(&coord);
            self.remove_external_section(coord);
        }
        // World meshes of the unloaded column die with the chunk, so
        // the full-detail set moved even when no external entry did.
        self.bump_lod_full_detail_epoch();
        self.mark_unloaded_chunk_column_dirty(cx, cz);
        self.terrain_dirty = true;
    }

    pub(in crate::live_session) fn on_play_game_event(&mut self, event: u8, value: f32) {
        self.apply_game_event(event, value);
    }

    pub(in crate::live_session) fn on_play_block_changed_ack(&mut self, sequence: i32) {
        self.apply_block_changed_ack(sequence);
    }

    pub(in crate::live_session) fn on_play_set_center_chunk(&mut self, cx: i32, cz: i32) {
        self.apply_set_center_chunk(cx, cz);
    }

    pub(in crate::live_session) fn on_play_set_chunk_cache_radius(&mut self) {
        self.note_prefetcher_dirty();
    }

    /// Session-side `game_event` handling layered over the world's
    /// weather mirror: game-mode flips drive the HUD vitals gate,
    /// `enable_respawn_screen(0)` is vanilla immediate respawn, demo
    /// events surface as chat hints, and the arrow/pufferfish/guardian
    /// ids play their player-source stingers.
    pub(in crate::live_session) fn apply_game_event(&mut self, event: u8, value: f32) {
        match event {
            8 => self.thunder_flash = self.thunder_flash.max(value.clamp(0.0, 1.0)),
            GAME_EVENT_NO_RESPAWN_BLOCK => {
                // `block.minecraft.spawn.not_valid` — vanilla shows it
                // as a screen message when respawn finds no bed/anchor.
                let lang = if self.ui_locale.starts_with("ja") {
                    UiLang::Ja
                } else {
                    UiLang::En
                };
                self.push_chat_line(
                    tr(
                        lang,
                        "You have no home bed or charged respawn anchor, or it was obstructed",
                        "ベッドもしくはチャージされたリスポーンアンカーが存在しないか、あるいは塞がれています。",
                    )
                    .to_string(),
                );
            }
            GAME_EVENT_CHANGE_GAME_MODE => {
                let mode = if value.is_finite() { value as i32 } else { 0 };
                self.game_mode = mode;
                self.hud.game_mode = mode;
                self.hud_revision += 1;
            }
            GAME_EVENT_WIN_GAME => {
                // Protocol 767: value 0 immediately requests `PERFORM_RESPAWN`
                // so exiting the End never strands the player; value != 0 opens
                // the End Credits screen (respawn triggers on close/finish).
                if value == 0.0 {
                    self.pending_end_credits = false;
                    self.send_end_credits_complete();
                } else {
                    self.pending_end_credits = true;
                }
            }
            GAME_EVENT_DEMO => {
                if let Some(line) = demo_hint_line(value as i32) {
                    self.push_chat_line(line.to_string());
                }
            }
            GAME_EVENT_ARROW_HIT_PLAYER => {
                // `entity.arrow.hit_player` plays on the local player
                // (PLAYERS source), not at a world position.
                self.emit_player_sound("minecraft:entity.arrow.hit_player", 0.2, 1.0);
            }
            GAME_EVENT_PUFFERFISH_STING => {
                self.emit_player_sound("minecraft:entity.puffer_fish.sting", 1.0, 1.0);
            }
            GAME_EVENT_ELDER_GUARDIAN_APPEARANCE => {
                // Vanilla flashes the ghost elder-guardian overlay over
                // the HUD — there is no overlay channel for it yet, so
                // the curse stinger carries the whole effect.
                self.emit_player_sound("minecraft:entity.elder_guardian.curse", 1.0, 1.0);
            }
            GAME_EVENT_ENABLE_RESPAWN_SCREEN => {
                self.respawn_screen_enabled = value != 0.0;
                // Flipping to immediate respawn while already dead re-
                // requests `PERFORM_RESPAWN` on the spot.
                if !self.respawn_screen_enabled && self.death.is_dead() {
                    self.request_respawn();
                }
            }
            _ => {}
        }
    }
}
