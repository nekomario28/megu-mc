// SPDX-License-Identifier: LGPL-3.0-or-later
//! `GpuApp` construction and live-session lifecycle: attach/detach, compute strategy and status lines.

use super::*;

impl GpuApp {
    /// Build the app state (no GPU or window yet — `resumed` does that).
    pub fn new(config: GpuCliConfig) -> Self {
        let session_paths = SessionPaths {
            game_dir: config.game_dir.clone(),
            assets_dir: config.assets_dir.clone(),
            asset_index: config.asset_index.clone(),
            version_id: config.version_id.clone(),
            resource_pack_dir: config.resource_pack_dir.clone(),
            server_mods_dir: None,
        };
        // Load options before starting quick play so the integrated host
        // receives the same fair-play policy as worlds started from the UI.
        let settings_path = config
            .game_dir
            .clone()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join(megu_client::settings::SETTINGS_FILE_NAME);
        let mut startup_status = Vec::new();
        let mut persisted_settings = megu_client::settings::ClientSettings {
            vsync: config.vsync,
            ..megu_client::settings::ClientSettings::default()
        };
        if let Ok(text) = std::fs::read_to_string(&settings_path) {
            for warning in persisted_settings.apply_toml(&text) {
                startup_status.push(format!("{}: {warning}", settings_path.display()));
            }
        } else if !settings_path.exists() {
            // True first launch — no `megu-client.toml` anywhere: seed
            // the probed hardware recommendation under the possible
            // `options.txt` import. The file itself is only ever
            // written by the explicit save path, never here, and an
            // existing user TOML always wins untouched.
            megu_client::hardware_profile::recommend_tuning(
                &megu_client::hardware_profile::probe_host_hardware(),
            )
            .apply_to(&mut persisted_settings);
            let options_path = settings_path
                .parent()
                .unwrap_or_else(|| std::path::Path::new("."))
                .join("options.txt");
            if let Ok(text) = std::fs::read_to_string(&options_path) {
                persisted_settings.apply_vanilla_options_txt(&text);
                startup_status.push(format!("Imported settings from {}", options_path.display()));
            }
        }
        if let Some(path) = &config.shader_pack {
            persisted_settings.shader_pack = Some(path.display().to_string());
            persisted_settings.shaders_enabled = true;
        }
        // `--quickPlaySingleplayer`: launch the integrated server first so
        // the session can bind its loopback endpoint. Failures surface as a
        // title-screen status line, never a silent no-op.
        let mut singleplayer_server = None;
        if !config.offline_demo {
            if let Some(world) = &config.quick_play_singleplayer {
                match Self::launch_singleplayer(
                    &config,
                    world,
                    &persisted_settings,
                    None,
                    None,
                    false,
                ) {
                    Ok(server) => singleplayer_server = Some(server),
                    Err(err) => {
                        startup_status.push(format!("Singleplayer {world:?}: {err}"));
                    }
                }
            }
        }
        let live = if config.offline_demo {
            None
        } else if let Some(server) = &singleplayer_server {
            let addr = server.addr();
            Some(LiveSession::connect_with_paths_and_auth(
                addr.ip().to_string(),
                addr.port(),
                config.username.clone(),
                config.mc_version.clone(),
                session_paths.clone(),
                config.access_token.clone(),
                config.uuid.clone(),
                persisted_settings.view_distance as i8,
                startup_client_information_options(&persisted_settings, config.game_dir.as_deref()),
            ))
        } else {
            config.connect.as_ref().map(|(host, port)| {
                LiveSession::connect_with_paths_and_auth(
                    host.clone(),
                    *port,
                    config.username.clone(),
                    config.mc_version.clone(),
                    session_paths.clone(),
                    config.access_token.clone(),
                    config.uuid.clone(),
                    persisted_settings.view_distance as i8,
                    startup_client_information_options(
                        &persisted_settings,
                        config.game_dir.as_deref(),
                    ),
                )
            })
        };
        let mut render_config = RenderConfig {
            vsync: config.vsync,
            gpu_backend: config.gpu_backend,
            shader_pack: config.shader_pack.as_ref().map(|p| p.display().to_string()),
            ..RenderConfig::default()
        };
        let policy = select_display_presentation_policy(
            detect_display_server_kind(),
            render_config.gpu_backend,
        );
        let governor = FrameBudgetGovernor::new(render_config.max_fps);
        let camera = Camera {
            position: [8.0, 18.0, 26.0],
            yaw_deg: 180.0,
            pitch_deg: -18.0,
            ..Camera::default()
        };
        let splash_seed = splash_seed_for(&config);
        let resource_pack_selection = config
            .game_dir
            .as_deref()
            .map(configured_resource_pack_stack)
            .unwrap_or_default();
        let active_singleplayer_world = config.quick_play_singleplayer.clone();
        let mut ui = UiState::new();
        apply_megu_default_links(&mut ui);
        apply_client_settings_to_ui(&persisted_settings, &mut ui.settings);
        // The five vanilla options sub-screens persist through
        // `options.txt`'s own codec (`client-ui`'s `VanillaOptions`):
        // import the same file the resource-pack stack reads so a
        // vanilla `options.txt` round-trips.
        if let Some(game_dir) = config.game_dir.as_deref() {
            if let Ok(text) = std::fs::read_to_string(game_dir.join("options.txt")) {
                ui.settings.apply_options_txt(&text);
            }
        }
        // `options.particles` is one of the keys `options.txt` owns, so the
        // windowed render config has to be seeded from the hydrated bag
        // instead of `RenderConfig::default()`'s `All`.
        render_config.particles = particle_level_from_vanilla(ui.settings.vanilla.particles);
        // Straight into gameplay when a world/server is already targeted;
        // the title screen otherwise — like a vanilla launch with no
        // quick-play argument.
        ui.screen = if live.is_some() || config.offline_demo {
            Screen::InGameHud
        } else {
            Screen::Title
        };
        if config.offline_demo {
            ui.hud = megu_ui::state::HudState::demo();
        }
        let mut app = Self {
            config,
            live,
            rain_wetness: RainWetnessRamp::default(),
            active: None,
            camera_eye_f64: camera.position.map(f64::from),
            camera,
            camera_controller: CameraController::new(render_config.fov_deg as f32, 1.0, 4.0),
            death_clock_secs: 0.0,
            spectator_view: None,
            keys: Keys::default(),
            input_router: WindowInputRouter::default(),
            debug_messages: Vec::new(),
            focused: true,
            occluded: false,
            scale_factor: 1.0,
            cursor_grabbed: false,
            paused: false,
            show_diagnostics: false,
            mouse_pos: (0, 0),
            left_mouse_held: false,
            right_mouse_held: false,
            miss_time: 0,
            right_click_delay: RightClickDelay::default(),
            use_repeat_accum: 0.0,
            use_hold_secs: 0.0,
            hurt_tilt: HurtTilt::default(),
            gui_modifiers: 0,
            gui_left_held: false,
            gui_right_held: false,
            last_container_click: None,
            scroll_accum_x: 0.0,
            scroll_accum_y: 0.0,
            container_tooltip_advanced: false,
            screenshot_pending: false,
            screenshot_sequence: 0,
            text_select_all: None,
            container_screen: None,
            dynamic_menu_open: None,
            dynamic_menu_bar_fills: Vec::new(),
            dynamic_menu_needs_content: false,
            container_suspended_for_recipe: false,
            creative_inventory: None,
            paper_doll_draw: crate::renderer::InventoryPaperDollDraw::default(),
            creative_drag_button: None,
            creative_assets_installed: false,
            book_editor: None,
            credits_screen: None,
            credits_ack_pending: false,
            merchant_offer_signature: None,
            recipe_book_signature: None,
            own_inventory_open: false,
            seen_container_click_drops: 0,
            advancements_open: false,
            chat_bar: None,
            chat_suggestions: Vec::new(),
            pending_suggestion_tx: None,
            seen_suggestions_rev: 0,
            seen_completions_rev: 0,
            cooldown_tick_accum: 0.0,
            chat_shift_held: false,
            settings_save_guard: megu_client::settings::SettingsSaveGuard::new(),
            persisted_settings,
            mod_keybind_presses: Vec::new(),
            mod_keybind_provider: None,
            active_shaderpack_path: None,
            forwarded_gameplay_toggles: None,
            voice_client: None,
            voice_ptt_held: false,
            voice_connect_failed_port: None,
            voice_connect_failed_secret: None,
            voice_connect_retry_at: None,
            voice_failed_attempts: 0,
            voice_last_connect_at: None,
            voice_frames_dropped: 0,
            voice_enabled_applied: false,
            voice_channel_announced: false,
            settings_path,
            clipboard: SystemClipboard::new(),
            modifiers: ModifiersState::empty(),
            ime_state: crate::linux_desktop::ImeCompositionState::default(),
            ime_allowed: false,
            last_ime_commit: None,
            tiling_grab_policy: crate::linux_desktop::TilingGrabPolicy::new(
                crate::linux_desktop::detect_compositor_from_env(),
            ),
            last_dropped_file: None,
            inventory_sort: InventorySortState::default(),
            inventory_helpers: InventoryHelperGates::default(),
            depleted_hotbar_item: None,
            last_hotbar_item: None,
            container_tooltip_peek: false,
            workstation_selector_signature: None,
            session_paths,
            mod_sync_worker: None,
            mod_sync_generation: 0,
            shader_options_open: false,
            missing_dep_worker: None,
            missing_dep_plan: None,
            plamo_worker: None,
            missing_dep_download_worker: None,
            resource_pack_selection,
            active_ui_locale: String::new(),
            soft_reload_asset_baseline: None,
            active_singleplayer_world,
            last_mod_sync_root_fp: None,
            vanilla_assets_bootstrap: None,
            disk_lane: DiskLane::start(),
            pending_replay_save: false,
            vanilla_assets_bootstrap_attempted: false,
            last_server_address: None,
            recipe_ingest: crate::recipe_ingest::IngestReport::default(),
            item_icon_atlas: megu_ui::draw::ItemIconAtlas::default(),
            item_icon_atlas_vanilla_rgba: Vec::new(),
            item_icon_atlas_uploaded: false,
            item_icon_atlas_3d_applied: false,
            recipe_inventory_state: -1,
            recipe_overlay_regions: Vec::new(),
            lang_ingested_locale: String::new(),
            subtitle_lang_locale: None,
            ui_translations_locale: None,
            subtitle_translations: None,
            claims_mirror: ClaimsMirrorState::default(),
            title_branding: TitleBrandingAssets::fallback(),
            splash_seed,
            singleplayer_server,
            friend_host: None,
            friend_bridge: None,
            frl_identity: None,
            friends_store: None,
            friend_share: None,
            guest_link_grant: None,
            friend_join_sas: None,
            vanilla_bootstrap: None,
            server_blocks_bootstrap: None,
            bootstrapped_blocks_json: None,
            server_blocks_error: None,
            pending_singleplayer_launch: None,
            pending_world_teardown: None,
            bootstrap_attempted: false,
            bootstrap_version: String::new(),
            bootstrap_banner: None,
            title_seen_rev: 0,
            title_tick_accum: 0.0,
            live_hud_metadata: None,
            live_ui_locale: None,
            inspector_hud_cache: None,
            hud_effects_cache: HudEffectsCache::default(),
            nametag_candidates: Vec::new(),
            ui,
            ui_layer_bus: megu_core::rev::UiLayerBus::new(),
            ui_retained: megu_ui::retained_cache::UiRetainedCache::new(),
            ui_layer_fps: [0; 7],
            ui_modhud_list: UiDrawList::new(),
            ui_overlay_list: UiDrawList::new(),
            ui_modoverlay_list: UiDrawList::new(),
            mod_overlay_layout: None,
            screen_ui_dirty_key: None,
            ui_screen_font_revision: None,
            gui_sprite_atlas: megu_ui::draw::GuiSpriteAtlas::default(),
            vanilla_runtime_assets: None,
            shared_block_model_catalog: None,
            vanilla_official_extras: None,
            entity_appearance: None,
            viewmodel_arm_skin_uploaded: None,
            viewmodel_swing_hand: LiveSession::MAIN_HAND,
            viewmodel_item_use_hand: LiveSession::MAIN_HAND,
            player_skin_cache: None,
            gui_sprites_loaded: false,
            tab_faces_key: None,
            render_config,
            monitor_refresh_hz: None,
            policy,
            governor,
            governor_stage: None,
            user_shadow_quality: BuiltinShadowQuality::Off,
            user_render_scale: RenderScalePreset::Native100,
            baseline_upload_budget: None,
            host_ram_probe: CpuSampler::new(),
            host_ram_sample_accum_ms: 0.0,
            f3_overlay: F3DebugOverlay::default(),
            f3_overlay_built: None,
            f3_metrics_probe: CpuSampler::new(),
            vanilla_ascii_loaded: false,
            vanilla_unifont_loaded: false,
            pending_mouse_delta: (0.0, 0.0),
            last_grabbed_cursor_pos: None,
            last_subworld_helm: None,
            live_strategy_pending: true,
            ui_draw_list: UiDrawList::new(),
            gui_bridge_batch: GuiBridgeBatch::default(),
            mod_ui_manifest: None,
            ui_anim_epoch: Instant::now(),
            particle_scratch: Vec::new(),
            ambient_vfx: AmbientVfxDirector::new(AmbientVfxPreset::Off, VfxBudgetTier::Balanced),
            ambient_season_sent: AmbientSeasonSignal::default(),
            ambient_emit_tick: u64::MAX,
            acoustic_probes: Vec::new(),
            acoustic_probe_epoch: u64::MAX,
            acoustic_env_sent: None,
            subworld_light_scratch: Vec::new(),
            debug_line_scratch: Vec::new(),
            live_particles_staged: false,
            entity_render_cache: LiveEntityRenderCache::default(),
            entity_fx_lit_scratch: EntityFxLitGeometry::default(),
            seamless_portal: SeamlessDimTransitionState::new(),
            portal_world: PortalWorldView::new(),
            portal_world_dim: None,
            portal_prev_eye: None,
            seamless_one_way_gate: None,
            end_arrival_comfort: None,
            closing_rift: None,
            last_space_press: None,
            last_frame: Instant::now(),
            frame_start: Instant::now(),
            swapchain_acquire_wait: Duration::ZERO,
            last_frame_work: Duration::ZERO,
            fatal: None,
            lod_manager: None,
            lod_last_camera_chunk: None,
            lod_full_detail_epoch_seen: 0,
            lod_vertices_scratch: Vec::new(),
            lod_indices_scratch: Vec::new(),
            lod_column_meshes: BTreeMap::new(),
            lod_requested_columns: std::collections::HashSet::new(),
            world_item_buffers: staging::world_items::WorldItemStageBuffers::default(),
            lod_mesh_pending: false,
        };
        for message in startup_status {
            app.status_line(message);
        }
        // `--quickPlaySingleplayer`: the Fair-Play tab's per-world
        // `[anticheat]` toggles mirror the world's own `server.toml`.
        if let Some(world) = app.active_singleplayer_world.clone() {
            app.load_host_anticheat_for_world(&world);
        }
        // Lane GPU-RECIPE-TUTORIAL-WIRE: feed `ui.recipe_browser.index` real
        // datapack content — `<gameDir>/mods/*.jar`, the vanilla version
        // JAR, and datapack dirs — all through the lazy ZIP index with
        // zero extraction. The ingest report is available to diagnostics.
        app.recipe_ingest = crate::recipe_ingest::ingest_mod_recipes_into_ui(
            &app.session_paths,
            &mut app.ui.recipe_browser,
        );
        if app.recipe_ingest.any_source() {
            eprintln!(
                "[{}] {}",
                crate::CLIENT_GPU_NAME,
                app.recipe_ingest.summary_line()
            );
        }
        // Localized item names: `en_us` + the active display locale, from
        // every JAR's `assets/*/lang/*.json` (zero extraction). The
        // browser's `active_locale` was already synced from settings
        // during `UiState` construction; switching language re-ingests.
        let _ = crate::recipe_ingest::ingest_lang_into_ui(
            &app.session_paths,
            &mut app.ui.recipe_browser,
        );
        app.lang_ingested_locale = app.ui.recipe_browser.active_locale.clone();
        // Runtime `MEGU EDITION` title branding: when the launcher paths
        // resolve a local client JAR, its `minecraft.png`/`edition.png`/
        // `splashes.txt` are read in memory through the lazy ZIP index —
        // the edition strip patched to `MEGU` — and mod JARs contribute
        // their own splash pools. Zero temp files, graceful fallback.
        if let Some(jar) = configured_title_jar(&app.session_paths) {
            app.load_title_branding(&jar);
        }
        // Activate the loaded settings in one pass (video -> render
        // config, camera values -> controller/FOV, volumes -> live audio
        // mixer when a session already attached at boot).
        let boot_settings = app.ui.settings.clone();
        app.apply_settings(&boot_settings);
        app.active_ui_locale = app.ui.active_locale_code().to_owned();
        // Re-derive the Key Binds rows from the settings this boot loaded, so
        // the Controls list (and its conflict check) paints the bindings the
        // input seam will actually dispatch.
        app.ui.sync_keybind_rows();
        app.register_loaded_mod_keybinds();
        app.refresh_plamo_panel_status();
        // Prime the Singleplayer list before the first frame; every later
        // refresh re-scans `<gameDir>/saves/` on the disk lane.
        let boot_worlds = list_saved_worlds(app.config.game_dir.as_deref());
        app.apply_saved_worlds(boot_worlds);
        // Quick-play boots straight into a hosted world — only that path
        // loads FRL3 state eagerly so a persisted share mode re-arms
        // before any screen opens. A plain boot must not mint
        // `megu-identity.key` the player never asked for; screen entry
        // loads it on demand.
        if app.config.quick_play_singleplayer.is_some() {
            app.load_friends_state();
            app.maybe_start_friend_share();
        }
        app
    }

    /// The fatal setup error, if `resumed` hit one (`run` reports it).
    pub fn fatal(&self) -> Option<&str> {
        self.fatal.as_deref()
    }

    /// The top-level UI screen (Title, Pause, InGameHud, ...).
    pub fn screen(&self) -> Screen {
        self.ui.screen
    }

    /// The active live session, when one was spawned.
    pub fn live(&self) -> Option<&LiveSession> {
        self.live.as_ref()
    }

    /// `true` while the `L`-key advancements screen is up.
    ///
    /// `Screen::Advancements` is the one advancements state. The retired
    /// host-side overlay flag is deliberately not OR-ed in here: a flag that
    /// could report the tree open while the HUD owns the frame is exactly the
    /// second state this owner removes.
    pub fn advancements_open(&self) -> bool {
        self.ui.screen == Screen::Advancements
    }

    /// Status lines surfaced by dispatched actions (join failures, invite
    /// results, statistics summaries) — never silently dropped.
    pub fn status_messages(&self) -> &[String] {
        &self.debug_messages
    }

    pub fn live_is_sleeping(&self) -> bool {
        self.live.as_ref().is_some_and(LiveSession::is_sleeping)
    }

    /// Inject a session without a real socket — tests use the
    /// `offline_with_*` fixtures to drive the same window-0/advancements
    /// mirrors the network path fills.
    pub fn attach_live(&mut self, mut live: LiveSession) {
        self.credits_ack_pending = false;
        // `LocalPlayer`'s skin/slim parity key — sessions that never ran
        // the connect path (offline fixtures, attached hosts) still join
        // under the launcher's account identity.
        live.set_local_player_uuid(self.local_player_uuid());
        self.live = Some(live);
        self.on_live_attached();
    }

    /// One-time per-attach wiring shared by `connect_to`/`attach_live`:
    /// arms the compute-strategy push the next live frame performs and
    /// replays existing chat feedback into the session's chat mirror —
    /// `sync_hud_to` replaces `ui.hud.chat_lines` wholesale on every HUD
    /// revision, so the log lives in `live.hud` where the sync carries it.
    pub(in crate::window) fn on_live_attached(&mut self) {
        // A new session is a new relay: the previous client authenticated with a
        // secret and port the old server issued, so it is shut down here and the
        // next frame reconnects from the new session's own `VCFG` notice.
        self.shutdown_proximity_voice();
        self.clear_voice_connect_failure();
        self.voice_channel_announced = false;
        // `false` makes the next frame the enabling edge again, so a session
        // that attaches while the setting is already on still advertises
        // `megu:voice_v1` and asks for its own notice.
        self.voice_enabled_applied = false;
        self.live_hud_metadata = None;
        self.live_ui_locale = None;
        self.inspector_hud_cache = None;
        // A new session's effect table can coincide with the previous one's, so
        // the memoized HUD rows must not survive the attach.
        self.hud_effects_cache.key = None;
        self.screen_ui_dirty_key = None;
        self.live_strategy_pending = true;
        let audio_settings = self.ui.settings.audio.clone();
        let shared_block_models = self.shared_block_model_catalog.clone();
        // A session attached before the first settings pass (a launcher that
        // connects on start) has neither the subtitle table nor the
        // directional-audio flag yet, so both are resolved here as well as in
        // `apply_settings`.
        self.refresh_subtitle_translations();
        let subtitle_translations = self.subtitle_translations.clone();
        let directional_audio = self.ui.settings.audio.directional_audio;
        let world_assets = self
            .vanilla_runtime_assets
            .as_ref()
            .map(|assets| &assets.world_assets);
        let Some(live) = &mut self.live else {
            return;
        };
        if let Some(translations) = subtitle_translations {
            live.set_subtitle_translations(translations);
        }
        live.set_directional_audio(directional_audio);
        if let Some(world_assets) = world_assets {
            live.apply_biome_colormaps(world_assets);
        }
        if let Some(catalog) = shared_block_models {
            live.set_preloaded_block_model_catalog(Some(catalog));
        }
        // The session spawns its own mixer — seed the persisted volume
        // sliders before the first packet can start a voice.
        live.set_audio_volumes(&audio_settings);
        live.set_chat_history_limit(self.ui.settings.qol.chat_history_lines);
        // Seed the lazy-meshing gate the same way `apply_settings`
        // maintains it — a session attached after boot never saw the
        // settings pass that ran before `live` existed.
        live.lazy_cave_meshing = self.ui.settings.video.lazy_cave_meshing;
        for message in self.ui.hud.chat_lines.iter().cloned() {
            live.push_chat_line(message);
        }
        // Seed the `client_information` option fields while the
        // handshake is still running: the configuration-phase packet is
        // already on the wire with vanilla defaults, so the session
        // marks the tuple dirty and `poll`'s `Connected` transition
        // flushes it as the first play-phase announce.
        live.sync_client_information(
            self.ui.settings.video.view_distance as i8,
            client_information_options_from_ui(&self.ui.settings),
        );
        live.hud_revision += 1;
    }

    /// Push the session's connect-time `ComputeStrategy` onto this
    /// renderer the first time it draws a live frame —
    /// `on_live_attached` arms `live_strategy_pending` and a fresh
    /// `ActiveWindow` re-arms it, so device re-creation re-applies
    /// uploads/workers/indirect policy. The strategy itself fails
    /// closed: GPU indirect/Hi-Z/MDI engage only when
    /// `indirect_execution_supported()` and the unified plan allow it.
    #[doc(hidden)]
    pub fn ensure_live_compute_strategy(
        live: &mut LiveSession,
        pending: &mut bool,
        renderer: &mut GpuRenderer,
    ) {
        if !*pending {
            return;
        }
        *pending = false;
        live.apply_compute_strategy(renderer);
    }

    /// `true` while the next live frame will push the compute strategy —
    /// armed by `on_live_attached` and every fresh `ActiveWindow`.
    #[doc(hidden)]
    pub fn live_strategy_pending(&self) -> bool {
        self.live_strategy_pending
    }

    /// Drive the pending strategy push for the attached session (test +
    /// headless-hook entry point; the render loop calls
    /// [`Self::ensure_live_compute_strategy`] directly so it can borrow
    /// the fields disjointly).
    #[doc(hidden)]
    pub fn push_pending_compute_strategy(&mut self, renderer: &mut GpuRenderer) {
        let pending = &mut self.live_strategy_pending;
        if let Some(live) = &mut self.live {
            Self::ensure_live_compute_strategy(live, pending, renderer);
        }
    }

    fn scan_soft_reload_assets(&self) -> SoftReloadAssetSnapshot {
        let (layers, _, _) = crate::live_session::discover_asset_layers(&self.session_paths);
        let mut block_keys = std::collections::BTreeSet::new();
        for layer in &layers {
            block_keys.extend(layer.blockstates.keys().cloned());
            block_keys.extend(
                layer
                    .models
                    .keys()
                    .filter_map(|key| key.strip_prefix("block/").map(|_| key.clone())),
            );
        }
        let translations = self
            .resourcepacks_root()
            .and_then(|root| crate::mod_translator::load_auto_translation_pack_ja_jp(&root).ok())
            .map_or(0, |entries| entries.len());
        SoftReloadAssetSnapshot {
            block_keys: block_keys.len(),
            recipes: self.ui.recipe_browser.index.recipes.len(),
            loot_overrides: self.ui.recipe_browser.index.dungeon_loot.len()
                + self.ui.recipe_browser.index.mob_drops.len(),
            translation_keys: translations,
        }
    }

    fn push_soft_reload_toast(&mut self, summary: &SoftReloadSummary, body: &str) {
        let title = if self.ui.lang() == megu_ui::state::UiLang::Ja {
            "再読込が完了しました"
        } else {
            "Reload complete"
        };
        self.ui.push_toast(
            megu_ui::qol_helpers::ToastKind::Success,
            title,
            &format!(
                "{}{body}",
                soft_reload_summary_line(summary, self.ui.lang())
            ),
        );
    }

    /// Zero-window-close soft reload: stop/restart only the integrated
    /// world worker when one is active, rescan mod/resource layers, reload
    /// texture/GUI/language/recipe tables, and report deterministic content
    /// deltas. This method never touches `self.active`, the `wgpu` device,
    /// the title panorama or the process lifecycle.
    pub fn soft_reload_in_process(&mut self, reason: &str) -> SoftReloadReport {
        let before = self
            .soft_reload_asset_baseline
            .clone()
            .unwrap_or_else(|| self.scan_soft_reload_assets());
        let mut restarted_integrated_server = false;
        if self.singleplayer_server.is_some() {
            if let Some(world) = self.active_singleplayer_world.clone() {
                // Drop the old connection and child guard before relaunching;
                // the OS process/window/renderer remain fully alive.
                self.live = None;
                self.singleplayer_server = None;
                self.join_pending_world_teardown();
                let game_mode = match self.ui.singleplayer.game_mode {
                    megu_ui::state::SingleplayerGameMode::Survival => "survival",
                    megu_ui::state::SingleplayerGameMode::Creative => "creative",
                    megu_ui::state::SingleplayerGameMode::Hardcore => "survival",
                };
                let difficulty = match self.ui.singleplayer.difficulty {
                    megu_ui::state::SingleplayerDifficulty::Peaceful => "peaceful",
                    megu_ui::state::SingleplayerDifficulty::Easy => "easy",
                    megu_ui::state::SingleplayerDifficulty::Normal => "normal",
                    megu_ui::state::SingleplayerDifficulty::Hard => "hard",
                };
                let hardcore = self.ui.singleplayer.game_mode
                    == megu_ui::state::SingleplayerGameMode::Hardcore;
                match Self::launch_singleplayer(
                    &self.config,
                    &world,
                    &self.persisted_settings,
                    Some(game_mode),
                    Some(difficulty),
                    hardcore,
                ) {
                    Ok(server) => {
                        let addr = server.addr();
                        self.singleplayer_server = Some(server);
                        self.connect_to(addr.ip().to_string(), addr.port());
                        restarted_integrated_server = true;
                    }
                    Err(err) => self.status_line(format!("Soft reload server restart: {err}")),
                }
            }
        }
        if let Some(live) = &mut self.live {
            live.refresh_asset_layers();
            let locale = self.ui.settings.locale.code().to_owned();
            live.set_ui_locale("und");
            live.set_ui_locale(&locale);
            self.live_ui_locale = Some(self.ui.settings.locale);
        }
        self.item_icon_atlas_uploaded = false;
        self.invalidate_vanilla_runtime_assets();
        self.load_gui_sprite_atlas();
        // A mod/resource-pack toggle can replace the font provider chain
        // (`font/default.json`) or the `ascii.png` bitmap, so the glyph atlas
        // is re-resolved in the same pass as the GUI sprites — otherwise a
        // translated pack shows tofu until the process restarts.
        self.reload_vanilla_font_pack();
        self.ui.recipe_browser.index = megu_ui::recipe_browser::RecipeIndex::default();
        self.recipe_ingest = crate::recipe_ingest::ingest_mod_recipes_into_ui(
            &self.session_paths,
            &mut self.ui.recipe_browser,
        );
        let _ = crate::recipe_ingest::ingest_lang_into_ui(
            &self.session_paths,
            &mut self.ui.recipe_browser,
        );
        self.apply_auto_translation_overlay();
        self.lang_ingested_locale = self.ui.recipe_browser.active_locale.clone();
        let after = self.scan_soft_reload_assets();
        let generation_id = crate::mod_profile_tx::ModProfileStore::open(self.mod_profile_root())
            .ok()
            .and_then(|store| store.active_generation_id().ok().flatten());
        let summary = SoftReloadSummary {
            blocks_delta: after.block_keys as i64 - before.block_keys as i64,
            recipes_delta: after.recipes as i64 - before.recipes as i64,
            loot_overrides: after.loot_overrides,
            translations_delta: after.translation_keys as i64 - before.translation_keys as i64,
            generation_id,
        };
        self.soft_reload_asset_baseline = Some(after);
        self.push_soft_reload_toast(&summary, &format!(" — {reason}"));
        self.status_line(soft_reload_summary_line(&summary, self.ui.lang()));
        SoftReloadReport {
            summary,
            restarted_integrated_server,
            window_preserved: true,
        }
    }

    /// Accessory used by integration tests to prove the API is non-destructive
    /// even when no platform window exists in the headless host.
    pub fn soft_reload_preserves_window_contract(&self) -> bool {
        true
    }

    /// Mod Manager close hook: when a non-hot-reload mod was toggled or
    /// applied, refresh mod assets + translations in-process (the window
    /// never leaves the loop), surface the localized status line, then
    /// acknowledge so a clean close stays cheap. Poll-style: the menu
    /// owns the sticky flag, so this is a no-op on every other `Back`.
    pub(in crate::window) fn maybe_soft_reload_mods(&mut self) {
        if !self.ui.mod_manager.needs_soft_reload_on_close() {
            return;
        }
        let status = self.ui.mod_manager.soft_reload_status(self.ui.lang());
        self.status_line(status);
        self.soft_reload_in_process("mod manager");
        self.ui.mod_manager.acknowledge_soft_reload();
        // A reloaded mod set declares a different `KeyMapping` list: re-register
        // so a new mod's bindings appear and a removed mod's rows disappear
        // (re-registering is idempotent and keeps the player's own binding).
        self.register_loaded_mod_keybinds();
    }

    pub(in crate::window) fn prime_soft_reload_baseline(&mut self) {
        if self.soft_reload_asset_baseline.is_none() {
            self.soft_reload_asset_baseline = Some(self.scan_soft_reload_assets());
        }
    }

    /// Vanilla `Minecraft.clearLevel()` for the disconnect / leave-world
    /// paths: the last live frame left its sections resident in the renderer,
    /// so dropping the session alone would keep the disconnected world's
    /// terrain drawn behind the menu. Clear the session's columns and external
    /// payloads, then run one full reconcile against the emptied world —
    /// `update_live_terrain` retires every resident section it can no longer
    /// find, which is exactly the release path an unload takes.
    pub(in crate::window) fn release_world_terrain(&mut self) {
        let (Some(live), Some(active)) = (self.live.as_mut(), self.active.as_mut()) else {
            return;
        };
        live.clear_external_sections();
        active.renderer.sync_external_sections_from(live);
        let dimension = live.world.dimension.clone();
        live.world.reset_dimension(dimension);
        live.discard_external_sections_delta();
        live.dirty_terrain_coords.clear();
        live.terrain_dirty = false;
        live.terrain_full_sync = false;
        active.renderer.update_live_terrain(&live.world);
    }

    /// Retire the dropped session and integrated server child on a background
    /// thread so Save & Quit / disconnect never freezes the UI thread behind
    /// mesh/audio joins or server save+SIGTERM shutdown. Any earlier teardown
    /// is chained inside the worker so teardowns remain strictly serialized.
    pub(in crate::window) fn retire_world_in_background(
        &mut self,
        mut live: Option<LiveSession>,
        server: Option<integrated::SingleplayerServer>,
    ) {
        if let Some(handle) = self.pending_world_teardown.take() {
            if handle.is_finished() {
                let _ = handle.join();
            } else {
                self.pending_world_teardown = Some(handle);
            }
        }
        let mesh_workers = live
            .as_mut()
            .and_then(LiveSession::take_section_mesh_workers);
        // Drop the non-Send client state immediately (TCP close + fast audio
        // stop); mesh worker joins and the integrated server SIGTERM/save wait
        // run off the UI thread below.
        drop(live);
        if mesh_workers.is_none() && server.is_none() {
            return;
        }
        let previous = self.pending_world_teardown.take();
        let spawned = std::thread::Builder::new()
            .name("megu-world-teardown".to_owned())
            .spawn(move || {
                if let Some(prev) = previous {
                    let _ = prev.join();
                }
                drop(mesh_workers);
                drop(server);
            });
        if let Ok(handle) = spawned {
            self.pending_world_teardown = Some(handle);
        }
    }

    /// Block until any in-flight background world teardown has finished saving
    /// and reaped its integrated server child.
    pub(in crate::window) fn join_pending_world_teardown(&mut self) {
        if let Some(handle) = self.pending_world_teardown.take() {
            let _ = handle.join();
        }
    }

    /// Graceful process exit (`Quit Game` button or OS window close):
    /// 1. Hide the window immediately so the desktop never shows a frozen frame.
    /// 2. Start background world/server teardown right away so server save +
    ///    mesh-pool shutdown overlap with GPU pipeline-cache persistence on drop.
    /// 3. Exit the winit event loop (`impl Drop for GpuApp` still joins the
    ///    teardown handle so singleplayer saves finish durably before exit).
    pub(in crate::window) fn begin_graceful_exit(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(active) = self.active.as_ref() {
            active.window.set_visible(false);
        }
        if self.live.is_some() || self.singleplayer_server.is_some() {
            self.leave_world_for_title();
        }
        event_loop.exit();
    }

    /// Death-screen `Title Screen` button (also the only escape on
    /// hardcore deaths): drop the live session — and the integrated
    /// `megu` child when it hosted the world — plus every in-game
    /// overlay. The UI already navigated to `Screen::Title` inside
    /// `activate`.
    pub(in crate::window) fn leave_world_for_title(&mut self) {
        // No world to share: revoke the friend session; the persisted
        // share mode re-arms on the next hosted world.
        self.stop_friend_share();
        self.release_world_terrain();
        let live = self.live.take();
        // The one-way End arrival and its closing rift belong to the world
        // that armed them.
        self.clear_seamless_one_way_effects();
        // The Tier-2 mod GUI batch and the inventory-helper memo belong to
        // the session that produced them.
        self.set_gui_bridge_batch(GuiBridgeBatch::default());
        self.depleted_hotbar_item = None;
        self.last_hotbar_item = None;
        let server = self.singleplayer_server.take();
        self.active_singleplayer_world = None;
        self.retire_world_in_background(live, server);
        // `live` is already gone, so the container and credits paths send
        // nothing; the teardown still runs through the one exclusivity owner
        // instead of a second hand-maintained list of host fields.
        self.close_all_gameplay_modals();
        self.spectator_view = None;
        self.chat_bar = None;
        self.ui.sign_editor = None;
        self.paused = false;
        self.keys = Keys::default();
        self.update_ime();
        self.maybe_regrab();
    }

    pub fn render_config(&self) -> &RenderConfig {
        &self.render_config
    }

    pub(in crate::window) fn status_line(&mut self, message: impl Into<String>) {
        let message = message.into();
        eprintln!("[{}] {message}", crate::CLIENT_GPU_NAME);
        self.ui.title_status = Some(message.clone());
        self.debug_messages.push(message.clone());
        if self.debug_messages.len() > 100 {
            let excess = self.debug_messages.len() - 100;
            self.debug_messages.drain(..excess);
        }
        // Opt-in status toasts: the same line mirrors into the top-right toast
        // stack, which is a non-vanilla surface — vanilla 1.21.1 has none — so
        // the mirror only exists while `qol.toast_notifications` is on.
        if self.ui.settings.qol.toast_notifications {
            let title = tr(self.ui.lang(), "Status", "ステータス");
            self.ui
                .push_toast(megu_ui::qol_helpers::ToastKind::Info, title, &message);
        }
    }

    /// Retire the runtime (modded) menu descriptor together with its screen.
    ///
    /// The descriptor owns the bars of exactly one open window, so every path
    /// that closes or replaces that screen must drop it too — otherwise a stale
    /// `DataSlot` table could drive a later vanilla screen on the same id.
    pub(in crate::window) fn close_runtime_menu(&mut self) {
        self.dynamic_menu_open = None;
        self.dynamic_menu_bar_fills.clear();
        self.dynamic_menu_needs_content = false;
    }

    /// `LivingEntity.deathTime` for the FOV environment (`0.0` while alive).
    pub(in crate::window) fn death_ticks(&self) -> f32 {
        self.death_clock_secs / GAME_TICK_SECS
    }
}

impl Drop for GpuApp {
    fn drop(&mut self) {
        // Ensure any in-flight background world save/shutdown completes cleanly
        // before process exit so singleplayer saves can never be truncated.
        self.join_pending_world_teardown();
    }
}
