// SPDX-License-Identifier: LGPL-3.0-or-later
//! Integrated-server launch flow: pending launch, world list, world rename/delete and host anticheat.

use super::*;

// ---------------------------------------------------------------------------
// Off-thread singleplayer launch
// ---------------------------------------------------------------------------

/// Stage one singleplayer launch worker publishes to the UI thread. `S` is the
/// launched server guard; the parameter keeps the state machine testable
/// without spawning a real `megu` child process.
pub(in crate::window) enum SingleplayerLaunchProgress<S> {
    /// Still running; the text is the human-readable step in progress.
    Launching(String),
    Ready(Box<S>),
    Failed(String),
}

/// One [`PendingSingleplayerLaunch::poll`] result.
pub(in crate::window) enum LaunchStep<S> {
    /// Still launching — carries the status text only when it just changed, so
    /// a multi-second spawn does not rewrite the status line every turn.
    Working(Option<String>),
    Ready(Box<S>),
    Failed(String),
}

/// Pollable handle for the launch worker `start_singleplayer_world` starts.
///
/// `integrated::launch` performs the HTTP `blocks_1211.json` bootstrap, spawns
/// the `megu` child and polls its loopback socket for up to 15 s. Running that
/// on the winit thread is what made Wayland and Windows mark the window "Not
/// Responding", so every one of those steps lives on `megu-sp-launch` and the
/// event loop only ever reads the published stage.
pub(in crate::window) struct PendingSingleplayerLaunch<S = integrated::SingleplayerServer> {
    pub(in crate::window) world: String,
    stage: Arc<Mutex<SingleplayerLaunchProgress<S>>>,
    /// Last stage line already shown, so identical text is not re-reported.
    reported: Option<String>,
}

impl<S> PendingSingleplayerLaunch<S> {
    pub(in crate::window) fn new(world: String, stage: Arc<Mutex<SingleplayerLaunchProgress<S>>>) -> Self {
        Self {
            world,
            stage,
            reported: None,
        }
    }

    /// Non-blocking read of the worker's stage. A terminal stage is taken
    /// exactly once — the slot resets to `Launching` — so a repeated poll can
    /// never hand the same server guard out twice. A poisoned lock (the worker
    /// panicked mid-publish) is tolerated: the published stage is the data the
    /// UI needs, not an invariant worth aborting the world launch over.
    pub(in crate::window) fn poll(&mut self) -> LaunchStep<S> {
        let mut guard = self.stage.lock().unwrap_or_else(|err| err.into_inner());
        match std::mem::replace(
            &mut *guard,
            SingleplayerLaunchProgress::Launching(String::new()),
        ) {
            SingleplayerLaunchProgress::Launching(text) => {
                let changed = !text.is_empty() && self.reported.as_deref() != Some(text.as_str());
                if changed {
                    self.reported = Some(text.clone());
                }
                *guard = SingleplayerLaunchProgress::Launching(text.clone());
                if changed {
                    LaunchStep::Working(Some(text))
                } else {
                    LaunchStep::Working(None)
                }
            }
            SingleplayerLaunchProgress::Ready(server) => LaunchStep::Ready(server),
            SingleplayerLaunchProgress::Failed(reason) => LaunchStep::Failed(reason),
        }
    }
}

impl PendingSingleplayerLaunch<integrated::SingleplayerServer> {
    /// Start the `megu-sp-launch` worker for `world`. Every blocking step runs
    /// there; the returned handle is polled from `about_to_wait`. A worker that
    /// cannot start publishes `Failed` instead, so the launch still reports a
    /// reason rather than hanging in `Launching` forever.
    fn begin(
        world: String,
        config: GpuCliConfig,
        settings: ClientSettings,
        options: WorldLaunchOptions,
        blocks_json: Option<std::path::PathBuf>,
        previous_teardown: Option<std::thread::JoinHandle<()>>,
    ) -> Self {
        let stage = Arc::new(Mutex::new(SingleplayerLaunchProgress::Launching(format!(
            "Starting world '{world}' — launching the integrated server"
        ))));
        let worker_stage = Arc::clone(&stage);
        let worker_world = world.clone();
        // Process-global policy env is set here, on the UI thread, before the
        // worker exists; `megu` inherits it when the worker spawns the child.
        GpuApp::apply_integrated_server_env(&settings);
        let spawned = thread::Builder::new()
            .name("megu-sp-launch".to_owned())
            .spawn(move || {
                // Wait for any previous singleplayer world save/exit off the UI
                // thread so two servers can never overlap the same world dir.
                if let Some(prev) = previous_teardown {
                    let _ = prev.join();
                }
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    GpuApp::launch_singleplayer_with_blocks(
                        &config,
                        &worker_world,
                        &settings,
                        options,
                        blocks_json.as_deref(),
                    )
                }));
                let progress = match outcome {
                    Ok(Ok(server)) => SingleplayerLaunchProgress::Ready(Box::new(server)),
                    Ok(Err(reason)) => SingleplayerLaunchProgress::Failed(reason),
                    Err(_) => SingleplayerLaunchProgress::Failed(
                        "the singleplayer launch worker crashed".to_owned(),
                    ),
                };
                *worker_stage.lock().unwrap_or_else(|err| err.into_inner()) = progress;
            })
            .is_ok();
        if !spawned {
            *stage.lock().unwrap_or_else(|err| err.into_inner()) =
                SingleplayerLaunchProgress::Failed(
                    "the singleplayer launch thread could not start".to_owned(),
                );
        }
        Self::new(world, stage)
    }
}

/// Human-readable integrated-launch failure. The zero-setup runtime needs both
/// a 1.21.1 client JAR and `blocks_1211.json`; naming whichever is missing (and
/// the bootstrap error that produced it) is what turns a raw "no runtime root"
/// string into a message the player can act on.
pub(in crate::window) fn singleplayer_launch_error_message(
    vanilla_jar_missing: bool,
    blocks_error: Option<&str>,
    launch_error: &str,
) -> String {
    if vanilla_jar_missing {
        format!(
            "Minecraft 1.21.1 client JAR not found — Megu downloads it on first \
             launch, so check the connection and retry ({launch_error})"
        )
    } else if let Some(blocks_error) = blocks_error {
        format!(
            "blocks_1211.json could not be downloaded — check the connection and \
             retry ({blocks_error}; {launch_error})"
        )
    } else {
        launch_error.to_owned()
    }
}

/// World folder names under `<gameDir>/saves/` — the Singleplayer
/// screen's world list. `game_dir` defaults to `.` like the launcher's
/// `--gameDir` fallback; missing/unreadable `saves/` yields an empty
/// list (the "Create New World" path still works). Sorted by name for
/// deterministic presentation.
pub(in crate::window) fn list_saved_worlds(game_dir: Option<&std::path::Path>) -> Vec<String> {
    let saves = game_dir
        .unwrap_or_else(|| std::path::Path::new("."))
        .join("saves");
    list_saved_worlds_at(&saves)
}

/// The scan behind [`list_saved_worlds`], taking the `saves/` path directly so
/// the disk lane can run it for one snapshot per refresh.
pub(in crate::window) fn list_saved_worlds_at(saves: &std::path::Path) -> Vec<String> {
    let mut worlds: Vec<String> = match std::fs::read_dir(saves) {
        Ok(entries) => entries
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect(),
        Err(_) => Vec::new(),
    };
    worlds.sort();
    worlds
}

impl GpuApp {
    /// Launch the integrated server for world `world` (validated by
    /// `integrated::launch`, which also resolves the server binary and
    /// runtime assets) and return the running guard.
    pub(in crate::window) fn launch_singleplayer(
        config: &GpuCliConfig,
        world: &str,
        settings: &ClientSettings,
        game_mode: Option<&str>,
        difficulty: Option<&str>,
        hardcore: bool,
    ) -> Result<integrated::SingleplayerServer, String> {
        Self::apply_integrated_server_env(settings);
        let mode = if hardcore {
            megu_ui::state::SingleplayerGameMode::Hardcore
        } else {
            match game_mode {
                Some("creative") => megu_ui::state::SingleplayerGameMode::Creative,
                _ => megu_ui::state::SingleplayerGameMode::Survival,
            }
        };
        let diff = match difficulty {
            Some("peaceful") => megu_ui::state::SingleplayerDifficulty::Peaceful,
            Some("easy") => megu_ui::state::SingleplayerDifficulty::Easy,
            Some("hard") => megu_ui::state::SingleplayerDifficulty::Hard,
            _ => megu_ui::state::SingleplayerDifficulty::Normal,
        };
        let options = WorldLaunchOptions {
            game_mode: mode,
            difficulty: diff,
            allow_commands: !hardcore && mode == megu_ui::state::SingleplayerGameMode::Creative,
            world_type: megu_ui::state::SingleplayerWorldType::Default,
            generate_structures: true,
            bonus_chest: false,
        };
        Self::launch_singleplayer_with_blocks(config, world, settings, options, None)
    }

    /// Policy environment every spawned `megu` child inherits: the
    /// `MEGU_DIRECTIONAL_SHADOW_LIGHT` the server reads at boot
    /// (`[server] directional_shadow_light` in server.toml fills the same var)
    /// and the opt-in unloaded-chunk catch-up lane `MEGU_LAZY_CATCHUP`. The
    /// spawn path is shared by singleplayer, friend-relay hosting and world
    /// restarts, so the Settings toggles reach all of them with no config-file
    /// edit.
    ///
    /// Called on the thread that owns the spawn decision, never from inside a
    /// worker: `std::env::set_var` mutates process-global state that other
    /// threads read concurrently.
    fn apply_integrated_server_env(settings: &ClientSettings) {
        std::env::set_var(
            "MEGU_DIRECTIONAL_SHADOW_LIGHT",
            directional_shadow_light_env_value(settings.directional_shadow_gameplay),
        );
        std::env::set_var(
            "MEGU_LAZY_CATCHUP",
            lazy_catchup_env_value(settings.lazy_catchup_gameplay),
        );
    }

    /// [`Self::launch_singleplayer`] with an already-bootstrapped
    /// `blocks_1211.json`. `Some(path)` reuses the table
    /// `poll_server_blocks_bootstrap` finished downloading; `None` resolves it
    /// inline, which is what `--quickPlaySingleplayer` startup and world
    /// restarts still need.
    ///
    /// A failed resolution is carried into the returned error instead of being
    /// dropped with `.ok()`: `launch_with_runtime_assets` can then only report
    /// a missing runtime root, which names neither the missing client JAR nor
    /// the failed metadata download that actually caused it.
    ///
    /// The caller applies [`Self::apply_integrated_server_env`] first, so this
    /// body is safe to run on `megu-sp-launch`.
    fn launch_singleplayer_with_blocks(
        config: &GpuCliConfig,
        world: &str,
        settings: &ClientSettings,
        options: WorldLaunchOptions,
        blocks_json: Option<&std::path::Path>,
    ) -> Result<integrated::SingleplayerServer, String> {
        let mut cli = megu_client::cli::CliConfig::default();
        cli.quick_play_singleplayer = Some(world.to_owned());
        // Preserve the player's actual identity (from Official Launcher
        // `--username`/`--uuid` or CLI flags) so `ops.json` grants operator
        // permissions to the real host instead of the default `"SpinePlayer"`.
        cli.username = config.username.clone();
        cli.uuid = config.uuid.clone();
        // Forward the configured render distance so the integrated server's
        // `MEGU_VIEW_DISTANCE` matches the client's Video Settings instead of
        // silently clamping every singleplayer world to the server default (8).
        cli.view_distance = settings.view_distance as i8;
        cli.view_distance_explicit = true;
        cli.server_bin = config.server_bin.clone();
        cli.game_dir = config.game_dir.clone();
        cli.seed = config.seed;
        let (game_mode, difficulty, hardcore) = Self::singleplayer_wire_options(options);
        cli.game_mode = Some(game_mode.to_owned());
        cli.difficulty = Some(difficulty.to_owned());
        cli.hardcore = hardcore;
        // Create New World's "Allow Commands" decides whether the host gets an
        // `ops.json` entry; without this line the toggle never reached the
        // integrated server's seeding step.
        cli.allow_commands = Some(options.allow_commands);
        // The World tab's generator and world options, forwarded as
        // `MEGU_LEVEL_TYPE` / `MEGU_GENERATE_STRUCTURES` / `MEGU_BONUS_CHEST`.
        cli.world_type = Some(options.world_type.level_type().to_owned());
        cli.generate_structures = Some(options.generate_structures);
        cli.bonus_chest = Some(options.bonus_chest);
        cli.client_settings = settings.clone();
        if integrated::has_complete_runtime(&cli) {
            return integrated::launch(&cli);
        }
        let session_paths = SessionPaths {
            game_dir: config.game_dir.clone(),
            assets_dir: config.assets_dir.clone(),
            asset_index: config.asset_index.clone(),
            version_id: config.version_id.clone(),
            resource_pack_dir: config.resource_pack_dir.clone(),
            server_mods_dir: None,
        };
        let vanilla_jar = crate::vanilla_bootstrap::discover_local_vanilla_jar(&session_paths);
        let game_dir = cli
            .game_dir
            .clone()
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        let (resolved_blocks, blocks_error) = match blocks_json {
            Some(path) => (Some(path.to_path_buf()), None),
            None => match crate::vanilla_bootstrap::discover_or_bootstrap_blocks_json(&game_dir) {
                Ok(path) => (Some(path), None),
                Err(reason) => (None, Some(reason)),
            },
        };
        integrated::launch_with_runtime_assets(
            &cli,
            vanilla_jar.as_deref(),
            resolved_blocks.as_deref(),
        )
        .map_err(|launch_error| {
            singleplayer_launch_error_message(
                vanilla_jar.is_none(),
                blocks_error.as_deref(),
                &launch_error,
            )
        })
    }

    /// Title Singleplayer: launch the integrated loopback world named by
    /// `--quickPlaySingleplayer` (or `New World`), then connect to it.
    pub(in crate::window) fn start_singleplayer(&mut self) -> Result<(), String> {
        let world = self
            .config
            .quick_play_singleplayer
            .clone()
            .unwrap_or_else(|| "New World".to_owned());
        self.start_singleplayer_world(&world, None, None)
    }

    fn singleplayer_wire_options(
        options: WorldLaunchOptions,
    ) -> (&'static str, &'static str, bool) {
        let game_mode = match options.game_mode {
            megu_ui::state::SingleplayerGameMode::Survival => "survival",
            megu_ui::state::SingleplayerGameMode::Creative => "creative",
            megu_ui::state::SingleplayerGameMode::Hardcore => "survival",
        };
        let difficulty = match options.difficulty {
            megu_ui::state::SingleplayerDifficulty::Peaceful => "peaceful",
            megu_ui::state::SingleplayerDifficulty::Easy => "easy",
            megu_ui::state::SingleplayerDifficulty::Normal => "normal",
            megu_ui::state::SingleplayerDifficulty::Hard => "hard",
        };
        let hardcore = options.game_mode == megu_ui::state::SingleplayerGameMode::Hardcore;
        (game_mode, difficulty, hardcore)
    }

    /// Singleplayer world-select/"Create & Play": start the integrated server
    /// for `world` on `megu-sp-launch` (fail-closed `validate_world_name` runs
    /// here first), honoring the UI seed when given and falling back to
    /// `--seed` otherwise. New-world launches carry the Create World form's
    /// game-mode/difficulty payload; preexisting world-row launches keep the
    /// historical UI defaults.
    ///
    /// The spawn itself — `blocks_1211.json` bootstrap, `megu` child, bounded
    /// loopback readiness probe — is blocking work the winit thread must never
    /// do: [`Self::poll_pending_singleplayer_launch`] connects once it lands.
    pub(in crate::window) fn start_singleplayer_world(
        &mut self,
        world: &str,
        seed: Option<i64>,
        create_options: Option<WorldLaunchOptions>,
    ) -> Result<(), String> {
        // A second Play click while a launch is in flight would spawn a second
        // `megu` child on the same world save. Ignoring the click is the
        // correct answer, not an error banner.
        if self.pending_singleplayer_launch.is_some() {
            return Ok(());
        }
        // Fail closed before any thread exists: an invalid name can only end in
        // a worker that dies on its own validation.
        integrated::validate_world_name(world)?;
        // First launch downloads the 1.21.1 client JAR in the background. The
        // zero-setup runtime cannot boot without it, so say exactly that
        // instead of letting the launch worker fail with "no runtime root".
        if self.vanilla_bootstrap.is_some() {
            let message =
                "Downloading Minecraft 1.21.1 assets — please wait a moment and try again";
            self.status_line(message);
            return Err(message.to_owned());
        }
        let mut config = self.config.clone();
        config.seed = seed.or(config.seed);
        let options = create_options.unwrap_or_else(|| self.ui.singleplayer.launch_options());
        self.status_line(format!("Starting world '{world}'..."));
        let previous_teardown = self.pending_world_teardown.take();
        self.pending_singleplayer_launch = Some(PendingSingleplayerLaunch::begin(
            world.to_owned(),
            config,
            self.persisted_settings.clone(),
            options,
            self.bootstrapped_blocks_json.clone(),
            previous_teardown,
        ));
        Ok(())
    }

    /// Non-blocking poll of [`Self::start_singleplayer_world`]'s worker, called
    /// once per event-loop turn from `about_to_wait`. `Ready` attaches the
    /// server, mirrors the world's host settings and connects; `Failed` reports
    /// the reason through the same status line the synchronous path used.
    /// Whether a background singleplayer launch worker is currently in flight.
    pub fn has_pending_singleplayer_launch(&self) -> bool {
        self.pending_singleplayer_launch.is_some()
    }

    /// Advance an in-flight background singleplayer launch, attaching the
    /// server or publishing its failure once the worker settles.
    pub fn poll_pending_singleplayer_launch(&mut self) {
        let Some(step) = self
            .pending_singleplayer_launch
            .as_mut()
            .map(PendingSingleplayerLaunch::poll)
        else {
            return;
        };
        let Some(world) = self
            .pending_singleplayer_launch
            .as_ref()
            .map(|pending| pending.world.clone())
        else {
            return;
        };
        match step {
            LaunchStep::Working(Some(line)) => self.status_line(line),
            LaunchStep::Working(None) => {}
            LaunchStep::Ready(server) => {
                self.pending_singleplayer_launch = None;
                let addr = server.addr();
                self.singleplayer_server = Some(*server);
                self.active_singleplayer_world = Some(world.clone());
                self.load_host_anticheat_for_world(&world);
                self.connect_to(addr.ip().to_string(), addr.port());
                self.maybe_start_friend_share();
            }
            LaunchStep::Failed(reason) => {
                self.pending_singleplayer_launch = None;
                self.status_line(format!("Singleplayer {world:?}: {reason}"));
            }
        }
    }

    /// `<gameDir>/saves/<world>` for the currently hosted singleplayer
    /// world — the directory the integrated server runs in, so its
    /// `server.toml` is the per-world host settings file.
    fn host_anticheat_world_dir(&self) -> Option<std::path::PathBuf> {
        let world = self.active_singleplayer_world.as_ref()?;
        let game_dir = self
            .config
            .game_dir
            .clone()
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        integrated::world_save_dir(&game_dir, world).ok()
    }

    /// File → UI: mirror the hosted world's `[anticheat]` toggles into
    /// the Fair-Play tab so the settings screen shows what the server
    /// will actually boot with.
    pub(in crate::window) fn load_host_anticheat_for_world(&mut self, world: &str) {
        let game_dir = self
            .config
            .game_dir
            .clone()
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        let Ok(world_dir) = integrated::world_save_dir(&game_dir, world) else {
            return;
        };
        let cfg = integrated::read_world_anticheat(&world_dir);
        let fp = &mut self.ui.settings.fair_play;
        fp.host_anti_xray = cfg.anti_xray;
        fp.host_hide_underground = cfg.hide_underground;
        fp.host_anti_fullbright = cfg.anti_fullbright;
    }

    /// UI → file: write the Fair-Play tab's per-world `[anticheat]`
    /// toggles into the hosted world's `server.toml`. A running
    /// integrated server re-reads the file on `/reload`
    /// (`ac_reload_quiet`), so toggles apply without a world restart;
    /// the next launch reads them at boot either way.
    pub(in crate::window) fn sync_host_anticheat_toggles(&mut self) {
        let Some(world_dir) = self.host_anticheat_world_dir() else {
            return;
        };
        let fp = &self.ui.settings.fair_play;
        let cfg = integrated::WorldHostAntiCheat {
            anti_xray: fp.host_anti_xray,
            hide_underground: fp.host_hide_underground,
            anti_fullbright: fp.host_anti_fullbright,
        };
        match integrated::write_world_anticheat(&world_dir, &cfg) {
            Ok(true) => {
                if let Some(live) = self.live.as_mut() {
                    live.send_chat("/reload");
                }
            }
            Ok(false) => {}
            Err(err) => self.status_line(format!("server.toml anticheat: {err}")),
        }
    }

    /// Re-scan `<gameDir>/saves/` (`.` when `--gameDir` is unset) for the
    /// Singleplayer screen. The scan runs on the disk lane and
    /// [`GpuApp::apply_saved_worlds`] lands its sorted snapshot, so opening the
    /// screen or renaming a world never blocks on `read_dir`.
    pub(in crate::window) fn refresh_singleplayer_worlds(&mut self) {
        let saves = self.saves_dir();
        self.post_disk_job(DiskJob::ScanWorlds { saves });
    }

    /// Land a completed world-list snapshot, keeping the selection in range.
    pub(in crate::window) fn apply_saved_worlds(&mut self, worlds: Vec<String>) {
        self.ui.singleplayer.worlds = worlds;
        if self
            .ui
            .singleplayer
            .selected
            .is_some_and(|i| i >= self.ui.singleplayer.worlds.len())
        {
            self.ui.singleplayer.selected = None;
        }
    }

    fn saves_dir(&self) -> std::path::PathBuf {
        self.config
            .game_dir
            .clone()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join("saves")
    }

    fn validate_safe_world_name(name: &str) -> Result<&str, String> {
        let trimmed = name.trim();
        if trimmed.is_empty()
            || trimmed == "."
            || trimmed == ".."
            || trimmed.contains("..")
            || trimmed.contains('/')
            || trimmed.contains('\\')
            || trimmed.contains('\0')
            || trimmed.chars().any(char::is_control)
        {
            return Err(format!("invalid world folder name: {name:?}"));
        }
        Ok(trimmed)
    }

    pub(in crate::window) fn rename_singleplayer_world(
        &mut self,
        old_name: &str,
        new_name: &str,
    ) -> Result<(), String> {
        let old_clean = Self::validate_safe_world_name(old_name)?;
        let new_clean = Self::validate_safe_world_name(new_name)?;
        if old_clean == new_clean {
            return Ok(());
        }
        let saves = self.saves_dir();
        let old_path = saves.join(old_clean);
        let new_path = saves.join(new_clean);
        let meta = std::fs::symlink_metadata(&old_path)
            .map_err(|e| format!("world {old_clean:?} not found: {e}"))?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(format!("world {old_clean:?} is not a regular directory"));
        }
        if new_path.exists() {
            return Err(format!("world {new_clean:?} already exists"));
        }
        std::fs::rename(&old_path, &new_path)
            .map_err(|e| format!("failed to rename {old_clean:?} to {new_clean:?}: {e}"))?;
        // Reflect the rename immediately — a lane rescan confirms it later.
        self.ui
            .singleplayer
            .worlds
            .retain(|world| world != old_clean);
        self.ui.singleplayer.worlds.push(new_clean.to_owned());
        self.ui.singleplayer.worlds.sort();
        self.refresh_singleplayer_worlds();
        self.status_line(format!("Renamed world {old_clean} to {new_clean}"));
        Ok(())
    }

    pub(in crate::window) fn delete_singleplayer_world(&mut self, name: &str) -> Result<(), String> {
        let clean = Self::validate_safe_world_name(name)?;
        let target = self.saves_dir().join(clean);
        let meta = std::fs::symlink_metadata(&target)
            .map_err(|e| format!("world {clean:?} not found: {e}"))?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(format!("world {clean:?} is not a regular directory"));
        }
        std::fs::remove_dir_all(&target)
            .map_err(|e| format!("failed to delete world {clean:?}: {e}"))?;
        // Reflect the delete immediately — a lane rescan confirms it later.
        self.ui.singleplayer.worlds.retain(|world| world != clean);
        self.refresh_singleplayer_worlds();
        self.status_line(format!("Deleted world {clean}"));
        Ok(())
    }

    /// Vanilla `Minecraft.setScreen`'s singleplayer pause: the world tick loop
    /// lives in the integrated child, so the pause screen's state is pushed to
    /// it over the stdin channel `SingleplayerServer::set_paused` owns.
    ///
    /// A shared world keeps ticking: an open LAN / friend-relay world is still
    /// ticking for its guests, exactly like vanilla's `IntegratedServer` staying
    /// unpaused while other players are connected. `set_paused` deduplicates, so
    /// a steady frame writes nothing.
    pub(in crate::window) fn sync_singleplayer_pause(&mut self) {
        let paused = self.paused;
        let shared = self.friend_share.is_some() || self.friend_host.is_some();
        let Some(server) = self.singleplayer_server.as_mut() else {
            return;
        };
        server.set_paused(paused && !shared);
    }
}
