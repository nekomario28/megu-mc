// SPDX-License-Identifier: LGPL-3.0-or-later
//! Exhaustive play-event dispatch and its themed handlers.

use super::*;

// Vanilla `game_event` ids beyond the weather quad `world.rs` already
// mirrors (1/2/7/8). The session layer owns the mode flip, the win and
// demo events, the respawn-screen flag, and the player-source stingers.
pub(in crate::live_session) const GAME_EVENT_NO_RESPAWN_BLOCK: u8 = 0;

pub(in crate::live_session) const GAME_EVENT_CHANGE_GAME_MODE: u8 = 3;

pub(in crate::live_session) const GAME_EVENT_WIN_GAME: u8 = 4;

pub(in crate::live_session) const GAME_EVENT_DEMO: u8 = 5;

pub(in crate::live_session) const GAME_EVENT_ARROW_HIT_PLAYER: u8 = 6;

pub(in crate::live_session) const GAME_EVENT_PUFFERFISH_STING: u8 = 9;

pub(in crate::live_session) const GAME_EVENT_ELDER_GUARDIAN_APPEARANCE: u8 = 10;

pub(in crate::live_session) const GAME_EVENT_ENABLE_RESPAWN_SCREEN: u8 = 11;

/// Chat hint text for the `game_event` id-5 demo event values (vanilla
/// `DemoMode` steps; the intro value `0` opens a screen this client has
/// no surface for, so it gets a line instead).
pub(in crate::live_session) fn demo_hint_line(value: i32) -> Option<&'static str> {
    Some(match value {
        0 => "Demo mode: this world is a trial",
        101 => "Demo: use W, A, S and D to move around",
        102 => "Demo: move the mouse to look around",
        103 => "Demo: press Space to jump",
        104 => "Demo: press E to open the inventory",
        _ => return None,
    })
}

impl LiveSession {
    pub(in crate::live_session) fn on_play_set_title(
        &mut self,
        fade_in: i32,
        stay: i32,
        fade_out: i32,
    ) {
        self.title_times = Some([fade_in, stay, fade_out]);
        self.bump_title_revisions();
    }

    pub(in crate::live_session) fn on_play_set_title_text(&mut self, nbt_bytes: Vec<u8>) {
        self.title_text = nbt_text(&nbt_bytes);
        self.title_text_nbt = Some(nbt_bytes);
        self.bump_title_revisions();
    }

    pub(in crate::live_session) fn on_play_set_subtitle_text(&mut self, nbt_bytes: Vec<u8>) {
        self.subtitle_text = nbt_text(&nbt_bytes);
        self.subtitle_text_nbt = Some(nbt_bytes);
        self.bump_title_revisions();
    }

    pub(in crate::live_session) fn on_play_clear_titles(&mut self) {
        // `clear_titles` hides the live overlay immediately; the
        // stored fade/stay defaults stay armed for the next
        // `set_title_text`.
        self.title_text = None;
        self.subtitle_text = None;
        self.title_text_nbt = None;
        self.subtitle_text_nbt = None;
        self.bump_title_revisions();
    }

    pub(in crate::live_session) fn on_play_boss_event(
        &mut self,
        uuid: [u8; 16],
        action: i32,
        raw_payload: Vec<u8>,
    ) {
        if action == 1 {
            self.boss_bars.remove(&uuid);
        } else {
            let bar = self.boss_bars.entry(uuid).or_insert_with(|| LiveBossBar {
                action,
                raw_payload: Vec::new(),
                title: String::new(),
                health: 1.0,
                color: 0,
                divisions: 0,
                flags: 0,
            });
            bar.action = action;
            decode_boss_event_payload(bar, &raw_payload);
            bar.raw_payload = raw_payload;
        }
        self.sync_hud_bossbars();
        self.bump_hud_revision();
    }

    pub(in crate::live_session) fn on_play_player_info(
        &mut self,
        actions: u8,
        entries: Vec<PlayerInfoUpdateEntry>,
    ) {
        for update in &entries {
            let entry =
                self.player_info
                    .entry(update.uuid)
                    .or_insert_with(|| PlayerInfoUpdateEntry {
                        uuid: update.uuid,
                        name: None,
                        properties: Vec::new(),
                        chat_session: None,
                        game_mode: None,
                        listed: None,
                        latency: None,
                        display_name_nbt: None,
                    });
            if actions & 0x01 != 0 {
                entry.name = update.name.clone();
                entry.properties = update.properties.clone();
            }
            if actions & 0x02 != 0 {
                entry.chat_session = update.chat_session.clone();
            }
            if actions & 0x04 != 0 {
                entry.game_mode = update.game_mode;
            }
            if actions & 0x08 != 0 {
                entry.listed = update.listed;
            }
            if actions & 0x10 != 0 {
                entry.latency = update.latency;
            }
            if actions & 0x20 != 0 {
                entry.display_name_nbt = update.display_name_nbt.clone();
            }
        }
        self.sync_hud_players();
        self.bump_hud_revision();
    }

    pub(in crate::live_session) fn on_play_player_info_remove(&mut self, uuids: Vec<[u8; 16]>) {
        for uuid in &uuids {
            self.player_info.remove(uuid);
        }
        self.sync_hud_players();
        self.bump_hud_revision();
    }

    pub(in crate::live_session) fn on_play_set_objective(
        &mut self,
        objective: String,
        mode: i8,
        display_name_nbt: Option<Vec<u8>>,
        render_type: Option<i32>,
        number_format_kind: Option<i32>,
    ) {
        if mode == 1 {
            self.scoreboard.objectives.remove(&objective);
            self.scoreboard
                .scores
                .retain(|(obj, _), _| obj != &objective);
            self.scoreboard
                .display_slots
                .retain(|_, obj| obj != &objective);
        } else {
            self.scoreboard.objectives.insert(
                objective,
                (
                    display_name_nbt,
                    render_type.unwrap_or(0),
                    number_format_kind,
                ),
            );
        }
        self.bump_hud_revision();
    }

    pub(in crate::live_session) fn on_play_set_score(
        &mut self,
        owner: String,
        objective: String,
        value: i32,
    ) {
        self.scoreboard.scores.insert((objective, owner), value);
        self.bump_hud_revision();
    }

    pub(in crate::live_session) fn on_play_set_display_objective(
        &mut self,
        slot: i32,
        objective: String,
    ) {
        self.scoreboard.display_slots.insert(slot, objective);
        self.bump_hud_revision();
    }

    pub(in crate::live_session) fn on_play_reset_score(
        &mut self,
        owner: String,
        objective: Option<String>,
    ) {
        match objective {
            Some(objective) => self
                .scoreboard
                .scores
                .retain(|(obj, who), _| obj != &objective || who != &owner),
            None => self.scoreboard.scores.retain(|(_, who), _| who != &owner),
        }
        self.bump_hud_revision();
    }

    // `WorldState::apply_play_event` already owns the per-breaker
    // `block_destructions` map this branch used to mirror;
    // `block_break_stage_targets` reads it directly.
    pub(in crate::live_session) fn on_play_block_destruction(&mut self) {}

    #[allow(clippy::too_many_arguments)]
    pub(in crate::live_session) fn on_play_explosion(
        &mut self,
        x: f64,
        y: f64,
        z: f64,
        power: f32,
        records: Vec<[i8; 3]>,
        knockback: [f32; 3],
        block_interaction: i32,
        small_particle_id: i32,
        large_particle_id: i32,
        sound_name: Option<String>,
        sound_id: Option<u32>,
    ) {
        // Knockback delta applies to the local player's motion
        // like vanilla's `setDeltaMovement` on the packet. That plus
        // the ordinary damage tilt is the whole camera-visible
        // response: vanilla applies no explosion camera kick.
        for (v, k) in self.physics_state.vel.iter_mut().zip(knockback.iter()) {
            *v += f64::from(*k);
        }
        // `apply_play_event` already wrote the destruction
        // records into the world as air; mark every touched
        // section (plus face neighbours) for mesh rebuild and
        // re-sync acoustics once per touched chunk column.
        let base = [x.floor() as i32, y.floor() as i32, z.floor() as i32];
        let mut touched = BTreeSet::new();
        for r in &records {
            let pos = [
                base[0] + i32::from(r[0]),
                base[1] + i32::from(r[1]),
                base[2] + i32::from(r[2]),
            ];
            self.evict_kinetic_part((pos[0], pos[1], pos[2]));
            self.mark_block_dirty(pos);
            touched.insert((pos[0].div_euclid(16), pos[2].div_euclid(16)));
        }
        for (cx, cz) in touched {
            self.acoustic_world.sync_chunk(&self.world, cx, cz);
        }
        if !records.is_empty() {
            self.audio.mixer.refresh_acoustics();
            self.terrain_dirty = true;
        }
        // `Explosion.finalizeExplosion(true)` spawns the packet's
        // emitter for the blast centre — the large one only when the
        // blast is at least 2.0 power *and* can break blocks — always
        // with the literal `(1.0, 0.0, 0.0)` velocity argument.
        let center = [x as f32, y as f32, z as f32];
        let particle_id = if power >= 2.0 && block_interaction != 0 {
            large_particle_id
        } else {
            small_particle_id
        };
        if self.within_simulation_distance(x, z) {
            if let Ok(protocol_id) = u8::try_from(particle_id) {
                let seed = self.next_particle_seed([x, y, z]);
                self.vanilla_particles.spawn_protocol(
                    protocol_id,
                    center,
                    [1.0, 0.0, 0.0],
                    seed,
                    VanillaParticlePayload::None,
                );
            }
        }
        let pitch = explosion_sound_pitch(self.next_particle_seed([x, y, z]));
        match (sound_name, sound_id) {
            (Some(name), _) => self.emit_effect_sound(&name, 4, 4.0, pitch, center),
            (None, Some(id)) => self.emit_registry_sound(id, 4, 4.0, pitch, center),
            (None, None) => {
                self.emit_effect_sound("minecraft:entity.generic.explode", 4, 4.0, pitch, center)
            }
        }
        // Blast burst: a crisp spark core at the centre plus a
        // sprinkle at a bounded sample of destroyed blocks.
        let tick = self.next_tactile_event_tick();
        self.tactile_sim.emit_impact_sparks(
            center,
            [0.0, 1.0, 0.0],
            ImpactMaterial::CriticalHit,
            tick,
        );
        for r in records.iter().take(6) {
            let pos = [
                (base[0] + i32::from(r[0])) as f32 + 0.5,
                (base[1] + i32::from(r[1])) as f32 + 0.5,
                (base[2] + i32::from(r[2])) as f32 + 0.5,
            ];
            self.tactile_sim.emit_impact_sparks(
                pos,
                [0.0, 1.0, 0.0],
                ImpactMaterial::OreOrStone,
                tick,
            );
        }
    }

    pub(in crate::live_session) fn on_play_level_event(
        &mut self,
        event: i32,
        pos: [i32; 3],
        data: i32,
    ) {
        self.apply_level_event(event, pos, data);
    }

    pub(in crate::live_session) fn on_play_block_event(
        &mut self,
        pos: [i32; 3],
        action: u8,
        parameter: u8,
        block_type: i32,
    ) {
        self.apply_block_event(pos, action, parameter, block_type);
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::live_session) fn on_play_level_particles(
        &mut self,
        particle_id: i32,
        x: f64,
        y: f64,
        z: f64,
        offset_x: f32,
        offset_y: f32,
        offset_z: f32,
        max_speed: f32,
        count: i32,
    ) {
        self.apply_level_particles(
            particle_id,
            count,
            [x, y, z],
            [offset_x, offset_y, offset_z],
            max_speed,
        );
    }
}
