// SPDX-License-Identifier: LGPL-3.0-or-later
//! Gameplay tick, game-mode sync and interaction tracking.

use super::*;

/// Apply the seasonal ambience state to an untinted atmosphere base: the
/// foliage multiplier leans gently on ambient/horizon/fog, and active snow
/// adds a soft haze plus a slight crisp ambient cool-down. A seasonless
/// input returns the base untouched.
pub(in crate::live_session) fn seasonal_atmosphere(
    base: AtmosphereParams,
    season: &SeasonAmbienceInput,
) -> AtmosphereParams {
    let s = season.sanitized();
    if s.is_seasonless {
        return base;
    }
    let mut out = base;
    let blend = |v: f32, t: f32, k: f32| (v * (1.0 + (t - 1.0) * k)).clamp(0.0, 4.0);
    for i in 0..3 {
        out.ambient_rgb[i] = blend(out.ambient_rgb[i], s.foliage_tint[i], 0.40);
        out.sky_horizon_rgb[i] = blend(out.sky_horizon_rgb[i], s.foliage_tint[i], 0.18);
        out.fog_rgb[i] = blend(out.fog_rgb[i], s.foliage_tint[i], 0.18);
        out.sky_zenith_rgb[i] = blend(out.sky_zenith_rgb[i], s.foliage_tint[i], 0.10);
        out.depth_tint_rgb[i] = blend(out.depth_tint_rgb[i], s.grass_tint[i], 0.10);
    }
    let snow = s.snow_amount();
    if snow > 0.0 {
        out.fog_density = (out.fog_density * (1.0 + 0.30 * snow)).clamp(0.0, 4.0);
        out.sun_intensity = (out.sun_intensity * (1.0 - 0.12 * snow)).clamp(0.0, 16.0);
        for i in 0..3 {
            out.ambient_rgb[i] += ([0.55, 0.62, 0.75][i] - out.ambient_rgb[i]) * 0.12 * snow;
        }
    }
    out.sanitized()
}

pub fn magic_hud_from_sync(sync: &DecodedMagicSync) -> MagicHudState {
    MagicHudState {
        mana: sync.mana,
        max_mana: sync.max_mana,
        active_cast: sync.cast.as_ref().map(|cast| {
            let (elapsed, total, channeled) = match cast.state {
                DecodedMagicCastState::CastTime {
                    total_ticks,
                    elapsed_ticks,
                } => (elapsed_ticks, total_ticks, false),
                DecodedMagicCastState::Channeled {
                    max_ticks,
                    elapsed_ticks,
                    ..
                } => (elapsed_ticks, max_ticks, true),
            };
            CastBarState {
                spell_label: cast.spell_id.clone(),
                progress: if total == 0 {
                    0.0
                } else {
                    elapsed as f32 / total as f32
                },
                channeled,
                interrupted_flash_ticks: 0,
            }
        }),
        cooldowns: sync
            .cooldowns
            .iter()
            .map(|(label, &ticks)| CooldownSlotState {
                spell_label: label.clone(),
                remaining_ticks: ticks,
                total_ticks: ticks,
            })
            .collect(),
        custom_statuses: sync
            .statuses
            .iter()
            .map(|status| StatusBadgeState {
                label: status.id.clone(),
                remaining_ticks: status.remaining_ticks,
                amplifier: status.amplifier,
                is_harmful: false,
                shield_amount: (status.absorption_remaining > 0.0)
                    .then_some(status.absorption_remaining),
            })
            .collect(),
    }
}

impl LiveSession {
    /// `command_suggestion` C2S — ask the server to tab-complete `text`
    /// (the full chat-bar buffer, `/` included). Returns the
    /// `transaction_id` the [`PlayEvent::CommandSuggestions`] reply will
    /// echo — `None` while not playing or when the outgoing queue is
    /// full (the caller falls back to local completion).
    pub fn request_command_suggestion(&mut self, text: &str) -> Option<i32> {
        if !matches!(self.status, SessionStatus::Playing) {
            return None;
        }
        self.command_suggestion_tx = self.command_suggestion_tx.wrapping_add(1);
        let transaction_id = self.command_suggestion_tx;
        if !self.send_cmd(WorkerCommand::CommandSuggestion {
            transaction_id,
            text: text.to_string(),
        }) {
            return None;
        }
        Some(transaction_id)
    }

    /// `player_command` — entity action id (0 start-sneak, 1 stop-sneak,
    /// 3 start-sprint, 4 stop-sprint, 8 start-flying-elytra). Needs the
    /// player entity id from `login` — no-ops until that lands.
    pub fn player_command(&mut self, action: i32) {
        let Some(entity_id) = self.player_entity_id else {
            return;
        };
        let _ = self.send_cmd(WorkerCommand::PlayerCommand {
            entity_id,
            action,
            jump_boost: 0,
        });
    }

    /// The frame pose every pick path consumes: the pose the window
    /// installed for the frame being drawn, else one derived from the raw
    /// simulation pose so headless callers and the first frame still work.
    pub fn render_frame_pose(&self) -> Option<RenderFramePose> {
        self.render_frame_pose.or_else(|| {
            let pose = self.pose?;
            Some(RenderFramePose::new(
                pose.feet,
                self.eye_height,
                pose.yaw,
                pose.pitch,
            ))
        })
    }

    /// Install the frame's single [`RenderFramePose`] — the eye origin and
    /// look vector the render camera uses, so the crosshair picks against
    /// exactly what the player sees this frame.
    pub fn set_render_pose(&mut self, pose: RenderFramePose) {
        self.render_frame_pose = Some(pose);
    }

    /// `set_local_player_uuid` — inject the account uuid for sessions not
    /// built by [`Self::connect_with_paths_and_auth`] (offline fixtures,
    /// window-attached hosts) so the local player's skin/slim parity
    /// resolves against the same identity the server saw at login.
    pub fn set_local_player_uuid(&mut self, uuid: [u8; 16]) {
        self.local_player_uuid = Some(uuid);
    }

    /// Record block positions a just-sent interaction sequence may have
    /// predicted — see [`Self::pending_interaction_seqs`]. Bounded: the
    /// map never exceeds 256 in-flight sequences (oldest evicted, same
    /// bound vanilla's pending-prediction ledger keeps).
    pub(in crate::live_session) fn track_pending_interaction(
        &mut self,
        sequence: i32,
        positions: &[[i32; 3]],
    ) {
        const MAX_PENDING_INTERACTIONS: usize = 256;
        self.pending_interaction_seqs
            .entry(sequence)
            .or_default()
            .extend_from_slice(positions);
        while self.pending_interaction_seqs.len() > MAX_PENDING_INTERACTIONS {
            self.pending_interaction_seqs.pop_first();
        }
    }

    pub(in crate::live_session) fn sync_game_mode_from_world(&mut self) {
        if let Some(mode) = self.world.game_mode {
            self.game_mode = i32::from(mode);
            self.hud.game_mode = i32::from(mode);
            self.hud_revision = self.hud_revision.wrapping_add(1);
        }
    }

    /// Advance per-frame gameplay animation, overlay, effect and ambience state.
    pub fn tick_gameplay_frame(&mut self, dt_secs: f32) {
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return;
        }
        let dt = dt_secs.min(0.25);
        // The local player's render mirror decays hurt/swing state the
        // packet path never delivers — refresh it on the frame clock.
        self.sync_local_player_render();
        // The attack indicator is `Player.getAttackStrengthScale(partialTick)`:
        // the ticker advanced in the physics lane, lerped by the same partial
        // tick the frame's pose uses. It is not advanced here — a frame must
        // never fill the charge, and `LivingEntity.swing` never resets it.
        self.hud.attack_cooldown = self.attack_strength_scale(self.tick_phase());
        self.hurt_flash_alpha = (self.hurt_flash_alpha - dt * 1.8).max(0.0);
        if let Some(hurt) = &mut self.local_hurt {
            hurt.elapsed_secs += dt;
            if hurt.elapsed_secs >= LocalHurtAnimation::DURATION_SECS {
                self.local_hurt = None;
            }
        }
        self.thunder_flash = (self.thunder_flash - dt * 1.5).max(0.0);
        self.ambient_bgm_clock += dt;
        self.status_effect_accumulator += dt;
        let effect_ticks = (self.status_effect_accumulator / 0.05).floor() as i32;
        if !self.physics_clock_active {
            self.entity_motion_accumulator += dt;
            let motion_ticks = (self.entity_motion_accumulator / 0.05).floor() as i32;
            if motion_ticks > 0 {
                self.entity_motion_accumulator -= motion_ticks as f32 * 0.05;
                self.tick_entity_motion_facts(motion_ticks as u32);
                self.tick_local_swing(motion_ticks as u32);
            }
        }
        if effect_ticks > 0 {
            self.status_effect_accumulator -= effect_ticks as f32 * 0.05;
            if let Some(effects) = self
                .player_entity_id
                .and_then(|id| self.mob_effects.get_mut(&id))
            {
                // `MobEffects.DARKNESS`'s `setBlendDuration(22)` — the only
                // effect whose `BlendState` ramps; every other effect's
                // blend duration of 0 pins `factor` at 1.0.
                const DARKNESS_BLEND_TICKS: u8 = 22;
                let darkness_id = visual_facts::active()
                    .and_then(|facts| facts.effect_ordinal("darkness"))
                    .unwrap_or(DARKNESS_EFFECT_ID);
                for _ in 0..effect_ticks {
                    for (effect_id, effect) in effects.iter_mut() {
                        if effect.duration > 0 {
                            effect.duration = (effect.duration - 1).max(0);
                        }
                        // `BlendState.tick`: `factorPreviousFrame` trails one
                        // tick, then `factor` chases its target — `1.0`
                        // unless the effect ends within the blend window
                        // (`endsWithin(22)`), `0.0` — at `1/22` per tick.
                        effect.blend_factor_previous = effect.blend_factor;
                        if Some(*effect_id) != Some(darkness_id) {
                            effect.blend_factor = 1.0;
                            continue;
                        }
                        let target = if effect.duration < 0
                            || effect.duration > i32::from(DARKNESS_BLEND_TICKS)
                        {
                            1.0
                        } else {
                            0.0
                        };
                        if effect.blend_factor != target {
                            let step = 1.0 / f32::from(DARKNESS_BLEND_TICKS);
                            effect.blend_factor +=
                                (target - effect.blend_factor).clamp(-step, step);
                        }
                    }
                }
                effects.retain(|_, effect| effect.duration != 0);
                self.sync_hud_status_effects();
            }
            // Vanilla steps both overlay channels once per game tick:
            // `LocalPlayer.aiStep` ramps `spinningEffectIntensity` and
            // `Gui.tick` chases `vignetteBrightness`. Running them off the
            // same 20 Hz accumulator keeps the 0.01/tick decay frame-rate
            // independent.
            let input = self.screen_effect_input();
            self.screen_effects.tick(effect_ticks as u32, &input);
            for _ in 0..effect_ticks {
                self.tick_music_manager();
                // The ambience lanes ride the same 20 Hz clock vanilla's
                // `ClientLevel.tickTime` hands `AmbientSoundHandler.tick` and
                // `LevelRenderer.tickRain`.
                self.tick_ambient_sounds();
            }
        }
        self.hud.screen_overlay = self.hud_screen_overlay();
        self.maybe_send_ping_probe();
        self.sync_survival_hud();
    }

    /// Opt-in auto-replenish plan (`seamless_qol.auto_replenish`): the
    /// player-inventory slot that can refill the selected hotbar slot after
    /// it ran out of `depleted_item`, plus the hotbar index to swap it into.
    ///
    /// `None` while the toggle is off — a vanilla session never touches the
    /// inventory — and whenever nothing carried matches. The window applies
    /// the plan through the container screen's vanilla hotbar-swap mode, so
    /// the server stays the inventory's owner.
    pub fn plan_auto_replenish(
        &self,
        auto_replenish: bool,
        depleted_item: Option<&str>,
    ) -> Option<(i16, u8)> {
        if !auto_replenish {
            return None;
        }
        let depleted = depleted_item?.trim();
        if depleted.is_empty() {
            return None;
        }
        let hotbar_index = u8::try_from(self.hud.selected_slot.min(8)).ok()?;
        // The main inventory (vanilla `Inventory` slots 9..=35) refills the
        // hotbar; the hotbar row itself is never shuffled, so the helper
        // cannot move a stack the player is already holding.
        let names: Vec<Option<(String, u8)>> = (9..36)
            .map(|slot| {
                self.player_inventory
                    .get(&slot)
                    .filter(|stack| stack.count > 0)
                    .and_then(|stack| {
                        let item_id = u32::try_from(stack.item_id).ok()?;
                        Some((
                            crate::recipe_ingest::item_name_for_id(item_id),
                            stack.count.clamp(0, 255) as u8,
                        ))
                    })
            })
            .collect();
        let candidates: Vec<Option<(&str, u8)>> = names
            .iter()
            .map(|entry| entry.as_ref().map(|(name, count)| (name.as_str(), *count)))
            .collect();
        let picked = megu_ui::qol_helpers::plan_auto_replenish(
            depleted,
            usize::from(hotbar_index),
            &candidates,
        )?;
        let slot = 9i16.checked_add(i16::try_from(picked).ok()?)?;
        Some((slot, hotbar_index))
    }

    /// Opt-in quick-stack plan (`seamless_qol.quick_stack_nearby`): the
    /// player-inventory slots whose item the open container already holds,
    /// so a vanilla quick-move (shift-click) deposits them.
    ///
    /// Empty while the toggle is off — a vanilla session never deposits
    /// anything — and while no container screen is open.
    pub fn plan_quick_stack(&self, quick_stack_nearby: bool) -> Vec<i16> {
        if !quick_stack_nearby {
            return Vec::new();
        }
        let Some(screen) = &self.open_screen else {
            return Vec::new();
        };
        // Player slots in `Inventory` order: the hotbar first (36..=44) so
        // the shared planner's `0..=8 == hotbar` contract holds, then the
        // main inventory (9..=35).
        let player_slots: Vec<i16> = (36..=44).chain(9..=35).collect();
        let player_names: Vec<Option<(String, u8)>> = player_slots
            .iter()
            .map(|slot| {
                self.player_inventory
                    .get(&i32::from(*slot))
                    .filter(|stack| stack.count > 0)
                    .and_then(|stack| {
                        let item_id = u32::try_from(stack.item_id).ok()?;
                        Some((
                            crate::recipe_ingest::item_name_for_id(item_id),
                            stack.count.clamp(0, 255) as u8,
                        ))
                    })
            })
            .collect();
        let container_names: Vec<(String, u8)> = screen
            .slots
            .values()
            .filter(|stack| stack.count > 0)
            .filter_map(|stack| {
                let item_id = u32::try_from(stack.item_id).ok()?;
                Some((
                    crate::recipe_ingest::item_name_for_id(item_id),
                    stack.count.clamp(0, 255) as u8,
                ))
            })
            .collect();
        let player_view: Vec<Option<(&str, u8)>> = player_names
            .iter()
            .map(|entry| entry.as_ref().map(|(name, count)| (name.as_str(), *count)))
            .collect();
        let container_view: Vec<Option<(&str, u8)>> = container_names
            .iter()
            .map(|(name, count)| Some((name.as_str(), *count)))
            .collect();
        // Any positive amount means "this stack belongs in the container":
        // the vanilla quick-move decides where it lands, so the plan only
        // names the source slots and never invents a destination.
        let mut slots: Vec<i16> =
            megu_ui::qol_helpers::plan_quick_stack(&player_view, &container_view, 64)
                .into_iter()
                .filter(|(_from, _to, amount)| *amount > 0)
                .filter_map(|(from, _to, _amount)| player_slots.get(from).copied())
                .collect();
        slots.sort_unstable();
        slots.dedup();
        slots
    }

    /// Route one decoded `SSN1` frame into the live season state: update
    /// `latest_season`/`season_ambience`/`nature_env.season` and retint the
    /// atmosphere blend target with the seasonal foliage tint. Reapplying a
    /// frame never compounds the tint — it is always recomputed from the
    /// stored untinted base, which is itself refreshed when another path
    /// installed a target since the last season frame.
    pub(in crate::live_session) fn apply_season_sync(&mut self, sync: &SeasonWireSync) {
        self.latest_season = Some(sync.clone());
        let ambience = SeasonAmbienceInput::from_wire_sync(
            sync.sub_season_idx,
            sync.progress_in_sub_season,
            sync.tropical_dim,
            sync.snow_enabled,
            sync.foliage_rgb,
            sync.grass_rgb,
        );
        self.season_ambience = ambience;
        self.nature_env.season = ambience;

        // If the blender target still equals what the previous season frame
        // installed, the stored untinted base is current; otherwise another
        // path (biome/dimension change) installed a new base to adopt.
        let current_target = self.atmosphere_blender.target();
        if self.seasoned_atmosphere_target != Some(current_target) {
            self.base_atmosphere_target = current_target;
        }
        let tinted = seasonal_atmosphere(self.base_atmosphere_target, &ambience);
        self.atmosphere_blender.set_target(tinted);
        self.seasoned_atmosphere_target = Some(tinted);
    }
}
