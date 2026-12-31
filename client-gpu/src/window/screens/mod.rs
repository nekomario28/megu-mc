// SPDX-License-Identifier: LGPL-3.0-or-later
//! Screen-state plumbing: which screen owns input, death/disconnect mirrors and frame UI assembly.

use super::*;

pub(in crate::window) mod book;
pub(in crate::window) mod container;
pub(in crate::window) mod creative;
pub(in crate::window) mod recipe;

use self::container::*;

/// Which gameplay screen owns the frame.
///
/// Vanilla has exactly one screen at a time: a container, the creative
/// catalog, the book editor, the credits roll, the shader options and every
/// `UiState` screen are all `Minecraft.screen`. Megu keeps those states in
/// separate host fields, so this enum is the single answer to "what is
/// painting right now" and [`GpuApp::transition_to_ui_screen`] is the single
/// door into a non-HUD [`Screen`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::window) enum ActiveGameplayScreen {
    Hud,
    UiScreen(Screen),
    Container,
    Creative,
    BookEditor,
    Credits,
    ShaderOptions,
}

impl GpuApp {
    /// The gameplay screen that owns the frame.
    ///
    /// Precedence follows vanilla's owner chain: a non-HUD [`Screen`] is the
    /// top of the stack (and [`Self::transition_to_ui_screen`] keeps any
    /// gameplay modal from surviving underneath it), then the overlays in the
    /// order `build_gameplay_overlay` composites them.
    pub(in crate::window) fn active_gameplay_screen(&self) -> ActiveGameplayScreen {
        if self.ui.screen != Screen::InGameHud {
            return ActiveGameplayScreen::UiScreen(self.ui.screen);
        }
        if self.shader_options_open {
            return ActiveGameplayScreen::ShaderOptions;
        }
        if self.credits_screen.is_some() {
            return ActiveGameplayScreen::Credits;
        }
        if self.book_editor.is_some() {
            return ActiveGameplayScreen::BookEditor;
        }
        if self.creative_inventory.is_some() {
            return ActiveGameplayScreen::Creative;
        }
        if self.container_screen.is_some() {
            return ActiveGameplayScreen::Container;
        }
        ActiveGameplayScreen::Hud
    }

    /// Close every gameplay modal that is not a [`Screen`].
    ///
    /// The single owner for the teardown half of the exclusivity rule. Each
    /// state closes through its own path rather than being dropped here:
    /// the container surface through [`Self::close_container_surface`] (it owns
    /// the `container_close` packet, window `0` for the client-side inventory
    /// and the server's window id otherwise) and the credits roll through
    /// [`Self::finish_end_credits_screen`] (it owns the end-of-credits
    /// acknowledgement). The runtime-menu descriptor goes with the container
    /// that borrowed it, so a stale `DataSlot` table can never drive a later
    /// screen on the same id.
    pub(in crate::window) fn close_all_gameplay_modals(&mut self) {
        if self.container_screen.is_some() || self.own_inventory_open {
            self.close_container_surface();
        }
        self.close_runtime_menu();
        self.container_suspended_for_recipe = false;
        self.close_creative_inventory();
        self.book_editor = None;
        if self.credits_screen.is_some() {
            self.finish_end_credits_screen();
        }
        self.shader_options_open = false;
        self.maybe_regrab();
    }

    /// The only door into a non-`InGameHud` [`Screen`].
    ///
    /// Vanilla's `Minecraft.setScreen` replaces the one screen; Megu's modals
    /// live in host fields *beside* `ui.screen`, so a menu that navigated
    /// without retiring them painted on top of a live container — two screens
    /// at once. [`Self::close_all_gameplay_modals`] runs before the navigation,
    /// so no frame can observe the overlap.
    pub(in crate::window) fn transition_to_ui_screen(&mut self, screen: Screen) {
        debug_assert_ne!(
            screen,
            Screen::InGameHud,
            "returning to the HUD is not a UI-screen transition"
        );
        self.close_all_gameplay_modals();
        self.ui.navigate(screen);
        self.maybe_regrab();
    }

    /// `E` opens the window-0 player inventory: a 46-slot
    /// [`ContainerScreenState`] fed by `live.player_inventory`, the mirror
    /// the server's window-0 `container_set_content`/`set_slot` packets
    /// keep current even with no `open_screen`.
    pub(in crate::window) fn open_own_inventory(&mut self) {
        let title = self.localized_menu_title(u32::MAX, "Inventory");
        let runtime_assets = self.vanilla_runtime_assets.as_ref();
        let mut screen = ContainerScreenState::new(&PLAYER_INVENTORY_SCHEMA, 0, 0, title);
        if let Some(live) = &self.live {
            screen.state_id = live.player_inventory_state_id;
            for (index, stack) in &live.player_inventory {
                if let Ok(index) = usize::try_from(*index) {
                    screen.set_slot(
                        index,
                        Self::localized_item_stack(runtime_assets, stack.item_id, stack.count),
                    );
                }
            }
            screen.set_cursor(live.player_carried.as_ref().map(|carried| {
                Self::localized_item_stack(runtime_assets, carried.item_id, carried.count)
            }));
        }
        self.container_screen = Some(screen);
        self.close_runtime_menu();
        self.own_inventory_open = true;
        self.set_cursor_grab(false);
    }

    /// `L` toggles the advancements screen; vanilla announces the screen
    /// through `seen_advancements` on open (`Some(tab)`) and close (`None`).
    ///
    /// Opening is a screen transition like any other, so it goes through
    /// [`Self::transition_to_ui_screen`]: a container, the creative catalog,
    /// the book editor or the shader options can never stay alive underneath
    /// the tree. The retired host-side overlay flag is not a second open state
    /// — `Screen::Advancements` alone decides.
    pub(in crate::window) fn toggle_advancements(&mut self) {
        if self.ui.screen == Screen::Advancements {
            self.ui.navigate(Screen::InGameHud);
            if let Some(live) = &mut self.live {
                live.seen_advancements(None);
            }
            self.maybe_regrab();
        } else {
            self.transition_to_ui_screen(Screen::Advancements);
            self.dispatch_ui_action(&UiAction::ShowAdvancements);
        }
    }

    /// Death loop: `player_combat_kill`/`set_health(<=0)` flipped
    /// `live.death` dead -> put the death screen up (refreshing the
    /// cause/score line while it stays up); `respawn`/`set_health(>0)`
    /// clears it back onto the HUD. The screen replaces
    /// pause/inventory/chat overlays — those belong to the living
    /// player. Called from `render_frame` before the occlusion
    /// early-return so a hidden frame can never miss the transition.
    pub(in crate::window) fn sync_death_screen(&mut self) {
        let Some(live) = &mut self.live else {
            return;
        };
        match live.death_screen_state() {
            Some(state) => {
                if self.ui.screen == Screen::Death {
                    self.ui.update_death(state);
                } else {
                    // The death screen is a screen like any other: the
                    // exclusivity owner retires every gameplay modal first
                    // (`UiState::show_death` then owns the death state and the
                    // nav-stack drop).
                    self.transition_to_ui_screen(Screen::Death);
                    self.ui.show_death(state);
                    self.paused = false;
                    self.chat_bar = None;
                    self.ui.sign_editor = None;
                    self.keys = Keys::default();
                    self.update_ime();
                    self.maybe_regrab();
                }
            }
            None if self.ui.screen == Screen::Death => {
                self.ui.clear_death();
                self.maybe_regrab();
            }
            None => {}
        }
    }

    /// `PlayEvent::Disconnect` / an unexpected session drop: route a
    /// recognizable missing-mod manifest to the explicit Modrinth prompt,
    /// otherwise show the exact disconnect reason.
    /// Called after `live.poll` each frame so kicks surface within one
    /// frame; the pause/container/chat/cursor state cannot survive it.
    pub(in crate::window) fn sync_disconnected_screen(&mut self) {
        let reason = match self.live.as_ref().map(|live| &live.status) {
            Some(SessionStatus::Disconnected(reason)) => reason.clone(),
            Some(SessionStatus::Failed(reason)) => {
                let context = megu_core::crash_report::CrashContext::new(
                    "session_error",
                    "client-gpu",
                    &self.config.mc_version,
                    reason,
                )
                .redacted();
                // Abandon the broken simulation before presenting a menu;
                // the back stack must not reopen it. The GPU stays alive for UI.
                self.ui.go_title();
                self.ui.show_crash(context);
                self.leave_world_for_title();
                debug_assert_eq!(self.ui.screen, Screen::CrashRecovery);
                return;
            }
            _ => return,
        };
        let missing_mods = parse_missing_mod_disconnect(&reason);
        // Opt-in auto-reconnect: an unexpected drop schedules the bounded
        // backoff ladder for the server we just lost. While the toggle is off
        // (vanilla) nothing is scheduled and the vanilla disconnect screen is
        // the whole response; server refusals (bans, kicks, whitelist,
        // version/login refusals) are refused by the controller itself.
        if self.ui.settings.qol.auto_reconnect {
            self.ui.auto_reconnect.enabled = true;
            if let Some((host, port)) = self
                .last_server_address
                .as_deref()
                .and_then(megu_ui::state::parse_server_address)
            {
                self.ui
                    .auto_reconnect
                    .on_unexpected_disconnect(&host, port, &reason);
            }
        }
        self.spectator_view = None;
        self.release_world_terrain();
        let live = self.live.take();
        // The one-way End arrival and its closing rift belong to the session
        // that armed them.
        self.clear_seamless_one_way_effects();
        // The Tier-2 mod GUI batch belongs to the session that produced it.
        self.set_gui_bridge_batch(GuiBridgeBatch::default());
        let server = self.singleplayer_server.take();
        self.retire_world_in_background(live, server);
        // `live` is already gone, so the container/credits paths send nothing;
        // the teardown is still the exclusivity owner's, not a second copy.
        self.close_all_gameplay_modals();
        self.chat_bar = None;
        self.ui.sign_editor = None;
        self.paused = false;
        self.keys = Keys::default();
        self.update_ime();
        if let Some(requirements) = missing_mods.filter(|items| !items.is_empty()) {
            let address = self.last_server_address.clone().unwrap_or_default();
            self.open_mod_sync_prompt(address, &requirements, &std::collections::BTreeMap::new());
            debug_assert_eq!(self.ui.screen, Screen::ModSyncPrompt);
        } else {
            self.ui.show_disconnected(DisconnectedScreenState {
                title: "Disconnected".to_owned(),
                reason,
            });
            debug_assert_eq!(self.ui.screen, Screen::Disconnected);
        }
        self.maybe_regrab();
    }

    /// Install the newest Tier-2 mod GUI widget batch (`megu:gui_v1`) the
    /// session decoded. `None` — no mod published a batch, the vanilla
    /// case — leaves the HUD's batch untouched, so `refresh_mod_overlay`
    /// never even looks at the lowering hook.
    pub(in crate::window) fn sync_gui_bridge_batch(&mut self) {
        let batch = self
            .live
            .as_mut()
            .and_then(LiveSession::take_gui_bridge_batch);
        if let Some(batch) = batch {
            self.set_gui_bridge_batch(batch);
        }
    }

    /// Opt-in auto-reconnect countdown (`qol.auto_reconnect`).
    ///
    /// The controller mirrors the toggle every frame — flipping it off
    /// mid-countdown cancels the dial — and its own ladder caps the attempts
    /// at `MAX_RECONNECT_ATTEMPTS`. Off (the default) the controller stays
    /// inert, so a vanilla disconnect shows the vanilla screen and dials
    /// nothing.
    pub(in crate::window) fn tick_auto_reconnect(&mut self, dt: f32) {
        self.ui.auto_reconnect.enabled = self.ui.settings.qol.auto_reconnect;
        if !self.ui.auto_reconnect.enabled {
            if self.ui.auto_reconnect.is_reconnecting() {
                self.ui.auto_reconnect.cancel();
            }
            return;
        }
        let dt_ms = (dt * 1000.0).clamp(0.0, 1_000.0).round() as u32;
        if !self.ui.auto_reconnect.tick(dt_ms) {
            return;
        }
        let Some((host, port)) = self
            .ui
            .auto_reconnect
            .dial_target()
            .map(|(host, port)| (host.to_owned(), port))
        else {
            return;
        };
        // A dial that fails lands back on the disconnect path, which
        // schedules the next rung of the same ladder.
        self.connect_to(host, port);
        self.ui.auto_reconnect.state = megu_ui::qol_helpers::AutoReconnectState::Idle;
    }

    pub(in crate::window) fn build_frame_ui(
        &mut self,
        viewport: [u32; 2],
        font_revision: u64,
        live_hud_metadata: Option<&LiveHudMetadata>,
        goggles_draw: Option<UiDrawList>,
    ) -> bool {
        let screen_rebuilt = self.build_screen_ui(viewport, live_hud_metadata);
        self.update_frame_title_branding(viewport, font_revision);
        self.build_mod_hud(goggles_draw);
        self.build_gameplay_overlay(viewport);
        screen_rebuilt
    }

    /// Compute a compact dirty-key hash for steady `Screen::InGameHud` frames
    /// so unchanged gameplay frames skip rebuilding `self.ui_draw_list` and
    /// re-fingerprinting `UiLayer::Screen`. Returns `None` on menus or while
    /// any animated/transient overlay is active so those frames always rebuild.
    fn screen_ui_dirty_key(
        &self,
        [w, h]: [u32; 2],
        metadata: Option<&LiveHudMetadata>,
    ) -> Option<u64> {
        if self.ui.screen != Screen::InGameHud
            || self.ui.modal.is_some()
            || self.ui.sign_editor.is_some()
            || self.ui.claims_ui.is_some()
            || self.ui.bed_sleep_overlay.is_some()
            || self.ui.book_editor.is_some()
            || self.ui.end_credits.is_some()
            || !self.ui.toasts.is_empty()
        {
            return None;
        }
        let hud = &self.ui.hud;
        if hud.title_overlay.is_active()
            || !hud.subtitle_hud.is_empty()
            || !hud.subtitles.is_empty()
            || hud.debug_overlay.enabled
            || hud.show_player_list
            || hud.chat_input.open
            || !hud.entity_nametags.is_empty()
            || hud.held_map.is_some()
            || hud.crafting_conflict.is_active()
            || !hud.magic.is_empty()
            || hud.combat.in_combat
            || self.ui.settings.qol.compact_debug_hud.enabled
            || hud.looking_at.enabled
        {
            return None;
        }
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        w.hash(&mut hasher);
        h.hash(&mut hasher);
        self.ui.effective_scale(h).hash(&mut hasher);
        self.gui_sprites_loaded.hash(&mut hasher);
        self.ui.settings.locale.code().hash(&mut hasher);
        self.ui.settings.vanilla.main_hand_right.hash(&mut hasher);
        self.ui.settings.qol.show_subtitles.hash(&mut hasher);
        hud.hud_hidden.hash(&mut hasher);
        if hud.hud_hidden {
            return Some(hasher.finish());
        }
        hud.game_mode.hash(&mut hasher);
        hud.health.to_bits().hash(&mut hasher);
        hud.max_health.to_bits().hash(&mut hasher);
        std::mem::discriminant(&hud.heart_style).hash(&mut hasher);
        hud.hardcore.hash(&mut hasher);
        hud.fully_frozen.hash(&mut hasher);
        hud.absorption.to_bits().hash(&mut hasher);
        hud.armor.hash(&mut hasher);
        hud.hunger.hash(&mut hasher);
        if let Some(preview) = &hud.food_saturation_preview {
            true.hash(&mut hasher);
            preview.food_level.hash(&mut hasher);
            preview.saturation.to_bits().hash(&mut hasher);
        } else {
            false.hash(&mut hasher);
        }
        hud.xp_level.hash(&mut hasher);
        hud.xp_progress.to_bits().hash(&mut hasher);
        hud.air.hash(&mut hasher);
        hud.attack_cooldown.to_bits().hash(&mut hasher);
        self.ime_state.active.hash(&mut hasher);
        self.ime_state.preedit.hash(&mut hasher);
        self.ime_state.ime_cursor_area.hash(&mut hasher);
        if let Some((cur, max)) = hud.mount_health {
            true.hash(&mut hasher);
            cur.to_bits().hash(&mut hasher);
            max.to_bits().hash(&mut hasher);
        } else {
            false.hash(&mut hasher);
        }
        hud.mount_jump_charge.map(f32::to_bits).hash(&mut hasher);
        hud.selected_slot.hash(&mut hasher);
        hud.actionbar.hash(&mut hasher);
        hud.world_border_warning_intensity
            .to_bits()
            .hash(&mut hasher);
        hud.world_border_distance_blocks
            .map(f32::to_bits)
            .hash(&mut hasher);
        hud.spawn_compass_bearing_deg
            .map(f32::to_bits)
            .hash(&mut hasher);
        let ov = &hud.screen_overlay;
        ov.hurt_alpha.to_bits().hash(&mut hasher);
        ov.fire_alpha.to_bits().hash(&mut hasher);
        ov.underwater_alpha.to_bits().hash(&mut hasher);
        ov.portal_alpha.to_bits().hash(&mut hasher);
        ov.freezing_alpha.to_bits().hash(&mut hasher);
        ov.pumpkin_blur.hash(&mut hasher);
        ov.vignette_alpha.to_bits().hash(&mut hasher);
        ov.confusion_alpha.to_bits().hash(&mut hasher);
        hud.hotbar.hash(&mut hasher);
        hud.offhand.hash(&mut hasher);
        hud.item_cooldowns.len().hash(&mut hasher);
        for (item, frac) in &hud.item_cooldowns {
            item.hash(&mut hasher);
            frac.to_bits().hash(&mut hasher);
        }
        hud.status_effects.len().hash(&mut hasher);
        for eff in &hud.status_effects {
            eff.effect_id.hash(&mut hasher);
            eff.amplifier.hash(&mut hasher);
            eff.duration_ticks.hash(&mut hasher);
            eff.ambient.hash(&mut hasher);
            eff.name.hash(&mut hasher);
        }
        hud.bossbars.len().hash(&mut hasher);
        for (title, frac) in &hud.bossbars {
            title.hash(&mut hasher);
            frac.to_bits().hash(&mut hasher);
        }
        hud.bossbar_colors.len().hash(&mut hasher);
        for color in &hud.bossbar_colors {
            std::mem::discriminant(color).hash(&mut hasher);
        }
        hud.chat_lines.len().hash(&mut hasher);
        self.ui.chat_scroll.scrolled_up.hash(&mut hasher);
        self.ui.chat_scroll.scroll_offset.hash(&mut hasher);
        self.ui.chat_scroll.unread_while_scrolled.hash(&mut hasher);
        let chat_start = hud.chat_lines.len().saturating_sub(24);
        for line in &hud.chat_lines[chat_start..] {
            line.hash(&mut hasher);
        }
        hud.scoreboard.visible.hash(&mut hasher);
        if hud.scoreboard.visible {
            hud.scoreboard.objective_title.hash(&mut hasher);
            hud.scoreboard.entries.len().hash(&mut hasher);
            for entry in &hud.scoreboard.entries {
                entry.label.hash(&mut hasher);
                entry.score.hash(&mut hasher);
            }
        }
        if let Some((hotbar, offhand, bossbars)) = metadata {
            true.hash(&mut hasher);
            for slot in hotbar {
                slot.map(|m| (m.count, m.damage, m.max_damage))
                    .hash(&mut hasher);
            }
            offhand
                .map(|m| (m.count, m.damage, m.max_damage))
                .hash(&mut hasher);
            for bar in bossbars {
                bar.map(|b| (b.color, b.divisions)).hash(&mut hasher);
            }
        } else {
            false.hash(&mut hasher);
        }
        self.input_router
            .debug_chords
            .gamemode_switcher
            .as_ref()
            .map(std::mem::discriminant)
            .hash(&mut hasher);
        self.input_router.debug_chords.fps_tps_chart.hash(&mut hasher);
        self.input_router.debug_chords.net_chart.hash(&mut hasher);
        Some(hasher.finish())
    }

    pub(in crate::window) fn build_screen_ui(&mut self, [w, h]: [u32; 2], metadata: Option<&LiveHudMetadata>) -> bool {
        let dirty_key = self.screen_ui_dirty_key([w, h], metadata);
        if dirty_key.is_some() && self.screen_ui_dirty_key == dirty_key {
            return false;
        }
        self.screen_ui_dirty_key = dirty_key;
        // Pooled draw list (C4): `render_into` clears + refills
        // `self.ui_draw_list` in place so steady frames allocate
        // nothing (text payloads recycle inside the list). The command
        // stream is identical to `self.ui.render(w, h)` — the
        // fingerprint below feeds the same dirty-check either way.
        // `PackSelectionScreen` paints its backdrop from `Minecraft.level !=
        // null` and derives every row/button highlight from the live pointer, so
        // both travel into the screen state here. Without the pointer sync a
        // reopened screen kept the white `Done` hover skin the last time the
        // cursor was over it, until the mouse moved again.
        if self.ui.screen == Screen::ResourcePacks {
            let (mouse_x, mouse_y) = self.mouse_pos;
            self.ui
                .resource_packs
                .hover_at(mouse_x as f32, mouse_y as f32, w as f32, h as f32);
            self.ui.resource_packs.set_in_world(self.live.is_some());
        }
        self.ui.render_into_with_gui_atlas(
            w,
            h,
            &mut self.ui_draw_list,
            self.gui_sprites_loaded.then_some(&self.gui_sprite_atlas),
        );
        if self.ui.screen == Screen::InGameHud && !self.ui.hud.hud_hidden {
            if let Some((hotbar, offhand, bossbars)) = metadata {
                apply_live_hotbar_metadata(
                    w,
                    h,
                    self.ui.effective_scale(h),
                    hotbar,
                    offhand.as_ref(),
                    self.ui.hud.game_mode,
                    self.ui.settings.vanilla.main_hand_right,
                    &mut self.ui_draw_list,
                );
                apply_live_bossbar_metadata(w, bossbars, &mut self.ui_draw_list);
            }
            let autosave_active = self.singleplayer_server.is_some()
                && self
                    .live
                    .as_ref()
                    .is_some_and(|live| live.world.world_age > 0 && live.world.world_age % 6000 < 40);
            let hud_widgets = megu_ui::hud_widgets::HudWidgetsRenderer::with_gui_scale(
                self.ui.effective_scale(h),
            );
            let _ = hud_widgets.render_autosave_indicator(
                autosave_active,
                &self.ui.settings.vanilla,
                w,
                h,
                &mut self.ui_draw_list,
            );
            // Live F3+F4 GameModeSwitcherScreen & F3+2/F3+3 Debug Telemetry Charts
            // wired directly to `client-ui::vanilla_screens` & `vanilla_components`.
            let chords = &self.input_router.debug_chords;
            if chords.gamemode_switcher.is_some() || chords.fps_tps_chart || chords.net_chart {
                let scale = self.ui.effective_scale(h).max(1);
                let gui_w = w.div_ceil(scale);
                let gui_h = h.div_ceil(scale);
                let mut logical = megu_ui::draw::UiDrawList::new();
                if let Some(gm) = chords.gamemode_switcher {
                    let sel = match gm {
                        DebugGameMode::Creative => 0,
                        DebugGameMode::Survival => 1,
                        DebugGameMode::Adventure => 2,
                        DebugGameMode::Spectator => 3,
                    };
                    let _ = megu_ui::vanilla_screens::gameplay::render_game_mode_switcher_selected(
                        gui_w,
                        gui_h,
                        sel,
                        &mut logical,
                    );
                }
                if chords.fps_tps_chart {
                    use megu_ui::vanilla_components::debug_charts::{DebugChartKind, DebugChartRenderer};
                    let cw = DebugChartRenderer::chart_width(gui_w / 2);
                    let frame_ms = f64::from(self.ui.hud.debug_overlay.frame_ms.unwrap_or(16.6)).clamp(1.0, 100.0);
                    DebugChartRenderer::new(DebugChartKind::Fps, vec![frame_ms; 40])
                        .render(0, cw, gui_h, &mut logical);
                    DebugChartRenderer::new(DebugChartKind::Tps, vec![50.0; 40])
                        .render(gui_w as i32 - cw as i32, cw, gui_h, &mut logical);
                }
                if chords.net_chart {
                    use megu_ui::vanilla_components::debug_charts::{DebugChartKind, DebugChartRenderer};
                    let cw = DebugChartRenderer::chart_width(gui_w / 2);
                    DebugChartRenderer::new(DebugChartKind::Ping, vec![20.0; 40])
                        .render(0, cw, gui_h, &mut logical);
                    DebugChartRenderer::new(DebugChartKind::Bandwidth, vec![4096.0; 40])
                        .render(gui_w as i32 - cw as i32, cw, gui_h, &mut logical);
                }
                megu_ui::vanilla_screens::append_scaled_logical_draw_list(
                    &logical,
                    scale,
                    &mut self.ui_draw_list,
                );
            }
        }
        // Unified IME preedit pill: whenever an OS IME is actively composing
        // Japanese/CJK text in ANY text surface (Chat, Sign, Book, Anvil,
        // Creative/Recipe Search, Command Block, UI field), paint the live
        // preedit with an underline right above the active IME cursor anchor.
        if self.ime_state.active && !self.ime_state.preedit.is_empty() {
            let preedit = self.ime_state.preedit.clone();
            let scale = ime_gui_scale(w as i32, u32::from(self.ui.settings.gui_scale), true).max(1);
            let text_px = (8 * scale) as i32;
            let pad = (4 * scale) as i32;
            let est_w = ((preedit.chars().count().max(1) as i32 * text_px) + pad * 2)
                .min((w as i32 - 16).max(16));
            let box_h = text_px + pad * 2;
            let (raw_x, raw_y, raw_w, raw_h) = self.ime_state.ime_cursor_area;
            let (ax, ay) = if raw_w > 1 || raw_h > 1 {
                (raw_x, (raw_y - box_h - 4).max(8))
            } else {
                (16, (h as i32 - box_h - 36).max(8))
            };
            let bx = ax.clamp(8, (w as i32 - est_w - 8).max(8));
            let by = ay.clamp(8, (h as i32 - box_h - 8).max(8));
            let rect = UiRect::new(bx, by, est_w as u32, box_h as u32);
            self.ui_draw_list.fill_rect(rect, UiColor::rgba(16, 16, 22, 232));
            self.ui_draw_list
                .border_rect(rect, UiColor::rgba(160, 210, 255, 220), 1);
            self.ui_draw_list.text(
                bx + pad,
                by + pad,
                scale,
                UiColor::rgba(255, 255, 220, 255),
                preedit,
            );
            self.ui_draw_list.fill_rect(
                UiRect::new(bx + pad, by + box_h - 3, (est_w - pad * 2).max(4) as u32, 2),
                UiColor::rgba(140, 210, 255, 240),
            );
        }
        true
    }
}
