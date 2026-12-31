// SPDX-License-Identifier: LGPL-3.0-or-later
//! GPU bring-up, frame submission and pacing: `wgpu` init, present/draw/dump, the frame-budget governor and the host RAM guard.

use super::*;

/// Event-loop wake interval while the surface is occluded: slow enough for
/// zero-GPU sleep, fast enough to keep a live session's network pump alive.
pub(in crate::window) const OCCLUDED_TICK: Duration = Duration::from_millis(50);

/// Dirty terrain sections staged into the renderer per frame. A flight at
/// 64 chunks/tick or one `SectionBlocksUpdate` wave can mark thousands of
/// sections; staging them all in one frame stalls it, so the remainder
/// stays in `LiveSession::dirty_terrain_coords` for the next frame.
pub(in crate::window) const MAX_DIRTY_SECTIONS_PER_FRAME: usize = 64;

/// Chunk-column radius around the player whose dirty sections always bypass
/// the per-frame budget, so breaking and placing blocks reacts immediately
/// no matter how large the backlog is.
pub(in crate::window) const IMMEDIATE_DIRTY_CHUNK_RADIUS: i32 = 2;

/// Vertex budget for the enhanced stained-glass shadow-caster list: the colour
/// transmission pass is a Megu opt-in, so its per-frame upload stays bounded
/// (1024 cube faces) instead of growing with the loaded scene.
pub(in crate::window) const MAX_STAINED_CASTER_VERTICES: usize = 6144;

/// Enhanced stained-glass colour transmission gate.
///
/// Vanilla has no shadow-colour channel: `MEGU_STAINED_GLASS_SHADOW_COLOR_WGSL`
/// is a Megu invention behind the `MeguNatural` style plus a shadow-map
/// quality. On `Vanilla` — or with shadows `Off` — the caster list is published
/// empty and the renderer never allocates the colour targets, which is exactly
/// the stock cost.
pub(in crate::window) fn stained_glass_transmission_enabled(
    preset: VisualStylePreset,
    shadow_quality: BuiltinShadowQuality,
) -> bool {
    preset == VisualStylePreset::MeguNatural && shadow_quality != BuiltinShadowQuality::Off
}

/// `MEGU_DISABLE_OCCLUSION_SLEEP` latched once — `true` keeps the frame loop
/// (and the GPU) working while the surface is occluded.
///
/// Every `std::env::var_os` call allocates the key, copies the value and takes
/// the process environment lock, so reading these switches inline put an
/// allocation on every `about_to_wait` iteration and on every presented frame.
/// Each one is set once by the operator before launch and never mutated at
/// runtime, so the first read is latched and steady work compares a `bool`.
pub(in crate::window) fn occlusion_sleep_disabled() -> bool {
    static DISABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *DISABLED.get_or_init(|| std::env::var_os("MEGU_DISABLE_OCCLUSION_SLEEP").is_some())
}

/// `MEGU_FPS_LOG` latched once — see [`occlusion_sleep_disabled`].
pub(in crate::window) fn fps_log_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("MEGU_FPS_LOG").is_some())
}

/// `MEGU_FRAME_DUMP` latched once — see [`occlusion_sleep_disabled`]. `None`
/// means the one-shot capture is off, which is the steady state.
pub(in crate::window) fn frame_dump_path() -> Option<&'static str> {
    static PATH: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    PATH.get_or_init(|| std::env::var("MEGU_FRAME_DUMP").ok())
        .as_deref()
}

/// `MEGU_PERF_CSV` latched once — opt-in per-frame telemetry CSV path.
/// `None` in steady state (zero overhead when unset).
pub(in crate::window) fn perf_csv_path() -> Option<&'static str> {
    static PATH: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    PATH.get_or_init(|| std::env::var("MEGU_PERF_CSV").ok())
        .as_deref()
}

/// `view_distance` at or above which `MeguNatural`'s `Custom` video preset is
/// treated as a far-view configuration and takes the top shadow tier, because
/// far shadows are the case the extra cascades exist for.
pub(in crate::window) const MEGU_NATURAL_FAR_VIEW_DISTANCE: u8 = 20;

/// Exposure compensation (EV stops) the `High` `MeguNatural` HDR grade adds on
/// top of [`HdrTonemapConfig::default`], and the bloom energy it spends.
pub(in crate::window) const HDR_HIGH_EXPOSURE_COMPENSATION: f32 = 0.15;

pub(in crate::window) const HDR_HIGH_BLOOM_INTENSITY: f32 = 0.6;

/// The `Ultra` grade's slightly wider budget over `High`.
pub(in crate::window) const HDR_ULTRA_EXPOSURE_COMPENSATION: f32 = 0.25;

pub(in crate::window) const HDR_ULTRA_BLOOM_INTENSITY: f32 = 0.75;

/// `VisualStylePreset::MeguNatural`'s shadow tier for one [`VideoPreset`].
///
/// The quality ladder itself is [`BuiltinShadowQuality`]'s (`config()` owns
/// cascade count, map resolution, PCF taps and dynamic-light count), so the
/// video preset only picks the rung: `Fast` the cheapest single cascade,
/// `Balanced` the recommended natural pair, `High` the wider 2-cascade map,
/// `Ultra` the 3-cascade / 16-tap / 64-light top, and `Custom` the natural
/// rung unless the player also pushed the view distance into the far band.
///
/// Every rung is `Off` while no shadow consumer is on — the dedicated
/// `Shadows` toggle and the local shadow-light gameplay opt-in are the only
/// two, and vanilla shadows cost a cascaded map per frame.
pub(in crate::window) fn megu_natural_shadow_quality(
    preset: VideoPreset,
    view_distance: u8,
    consumers_on: bool,
) -> BuiltinShadowQuality {
    if !consumers_on {
        return BuiltinShadowQuality::Off;
    }
    match preset {
        VideoPreset::Fast => BuiltinShadowQuality::Low,
        VideoPreset::Balanced => BuiltinShadowQuality::Natural,
        VideoPreset::High => BuiltinShadowQuality::Medium,
        VideoPreset::Ultra => BuiltinShadowQuality::High,
        VideoPreset::Custom => {
            if view_distance >= MEGU_NATURAL_FAR_VIEW_DISTANCE {
                BuiltinShadowQuality::High
            } else {
                BuiltinShadowQuality::Natural
            }
        }
    }
}

/// `MeguNatural`'s HDR grade per [`VideoPreset`].
///
/// `Fast`/`Balanced`/`Custom` keep [`HdrTonemapConfig::default`] — the AgX
/// curve with the reference bloom threshold — so the recommended preset is
/// the untouched vanilla-plus grade. `High`/`Ultra` spend a slightly richer
/// exposure and bloom budget, which is what the extra GPU headroom of those
/// presets buys; the config is still the renderer's own sanitized shape, so a
/// future field cannot be set to an unusable value here.
pub(in crate::window) fn hdr_tonemap_config_for(preset: VideoPreset) -> HdrTonemapConfig {
    let mut config = HdrTonemapConfig::default();
    match preset {
        VideoPreset::Fast | VideoPreset::Balanced | VideoPreset::Custom => {}
        VideoPreset::High => {
            config.exposure_compensation = HDR_HIGH_EXPOSURE_COMPENSATION;
            config.bloom_intensity = HDR_HIGH_BLOOM_INTENSITY;
        }
        VideoPreset::Ultra => {
            config.exposure_compensation = HDR_ULTRA_EXPOSURE_COMPENSATION;
            config.bloom_intensity = HDR_ULTRA_BLOOM_INTENSITY;
        }
    }
    config
}

/// Milliseconds between host-RAM guard samples (~2 Hz — cheap enough to
/// ride the frame accumulator, fast enough to beat the OOM killer).
pub(in crate::window) const HOST_RAM_GUARD_INTERVAL_MS: f32 = 500.0;

/// The one host-metrics sample every consumer reads.
///
/// `sample_host_metrics` walks `/proc/self/status`, `/proc/meminfo`,
/// `/proc/stat` and `/sys/class/drm/**` on every call. The live OOM guard
/// (`poll_host_ram_guard`) and the F3 `Mem:` lines need the same numbers at
/// very different cadences, and the overlay now refreshes every frame — a
/// sampler of its own would walk sysfs at 60 Hz+. The guard owns the cadence
/// (`HOST_RAM_GUARD_INTERVAL_MS`) and publishes here; every other reader only
/// reads, so one walk per sample interval feeds all of them.
struct HostMetricsCache {
    /// CPU delta baseline; only the publishing sampler feeds it.
    probe: CpuSampler,
    snapshot: Option<HostMetricsSnapshot>,
}

fn host_metrics_cache() -> &'static std::sync::Mutex<HostMetricsCache> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<HostMetricsCache>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        std::sync::Mutex::new(HostMetricsCache {
            probe: CpuSampler::new(),
            snapshot: None,
        })
    })
}

/// Publish one freshly sampled host-metrics snapshot for every reader
/// ([`host_metrics_snapshot`]).
pub(in crate::window) fn publish_host_metrics(snapshot: HostMetricsSnapshot) {
    let mut cache = host_metrics_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache.snapshot = Some(snapshot);
}

/// The last published host-metrics snapshot, or the shared sampler's own
/// sample when nothing has published yet (the first frame, before
/// `poll_host_ram_guard` has run a single interval). The published sample is
/// reused as-is: the guard owns when host facts are re-read.
pub(in crate::window) fn host_metrics_snapshot() -> Option<HostMetricsSnapshot> {
    let mut cache = host_metrics_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if cache.snapshot.is_none() {
        cache.snapshot = Some(sample_host_metrics(&mut cache.probe));
    }
    cache.snapshot.clone()
}

/// Host-memory pressure verdict for one [`HostMetricsSnapshot`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::window) enum HostRamPressure {
    /// Comfortable headroom: no shedding.
    Clear,
    /// Available RAM under the reserve floor, or the process RSS over
    /// its budget: shed the `>view_distance+2` chunk fringe.
    Trim,
    /// Available RAM under half the reserve (or a 256 MiB absolute
    /// floor): pull the keep radius in so only the immediate surround
    /// stays resident.
    Emergency,
}

/// Classify one host snapshot against the RAM budget. `budget_mib == 0`
/// is Auto: the runtime's sane share is a quarter of host RAM clamped
/// to `[1 GiB, 8 GiB]`. The guard never pre-allocates and never trusts
/// the cap — pressure is judged on *available* host RAM plus the
/// process RSS, so a user who slides the cap to the host total still
/// gets protection. A host that reports no available-RAM figure is
/// judged on its own RSS alone: the missing reading must not also
/// discard the over-budget trim.
pub(in crate::window) fn host_ram_pressure(
    snap: &HostMetricsSnapshot,
    budget_mib: u32,
    host_total_mib: u32,
) -> HostRamPressure {
    let total_mib = snap
        .mem_total_mib
        .map(|mib| mib.min(u64::from(u32::MAX)))
        .unwrap_or(u64::from(host_total_mib.max(1)));
    let budget_mib = if budget_mib == 0 {
        // Auto share: quarter of host RAM, clamped to a sane band.
        (total_mib / 4).clamp(1024, 8192).min(u64::from(u32::MAX)) as u32
    } else {
        budget_mib
    };
    let rss_over_budget = snap
        .process_rss_mib
        .is_some_and(|rss| rss > u64::from(budget_mib));
    // Without an available-RAM reading the reserve floor cannot be judged,
    // but the process RSS still can.
    let Some(available) = snap.mem_available_mib else {
        return if rss_over_budget {
            HostRamPressure::Trim
        } else {
            HostRamPressure::Clear
        };
    };
    // Proportional reserve: 10% of host RAM clamped to [512 MiB, 4 GiB]
    // — small machines keep a real floor, big ones are not forced to
    // hold tens of GiB idle.
    let reserve_mib = (total_mib / 10).clamp(512, 4096);
    if available < 256 || available * 2 < reserve_mib {
        return HostRamPressure::Emergency;
    }
    if available < reserve_mib || rss_over_budget {
        HostRamPressure::Trim
    } else {
        HostRamPressure::Clear
    }
}

pub(in crate::window) fn ui_gpu_backend(backend: GpuBackend) -> megu_client_mesh::RenderBackendPreference {
    match backend {
        GpuBackend::Auto => megu_client_mesh::RenderBackendPreference::Auto,
        GpuBackend::MeshShader => megu_client_mesh::RenderBackendPreference::MeshShader,
        GpuBackend::ComputeIndirect => megu_client_mesh::RenderBackendPreference::ComputeIndirect,
        GpuBackend::Classic => megu_client_mesh::RenderBackendPreference::Classic,
        GpuBackend::ClassicLowSpec => megu_client_mesh::RenderBackendPreference::ClassicLowSpec,
    }
}

/// Safely query the OS/display server for the active monitor's refresh rate
/// (in whole Hz) via `winit`. Checks `current_monitor()`, then
/// `primary_monitor()`, then the highest valid rate in `available_monitors()`,
/// filtering every raw millihertz reading through
/// [`megu_client::render::millihertz_to_safe_hz`].
pub(in crate::window) fn detect_window_monitor_refresh_hz(window: &Window) -> Option<u32> {
    let from_handle = |m: winit::monitor::MonitorHandle| {
        m.refresh_rate_millihertz()
            .and_then(megu_client::render::millihertz_to_safe_hz)
    };
    window
        .current_monitor()
        .and_then(from_handle)
        .or_else(|| window.primary_monitor().and_then(from_handle))
        .or_else(|| window.available_monitors().filter_map(from_handle).max())
}

impl GpuApp {
    /// Refresh the cached OS monitor refresh rate from the active window and
    /// mirror it to the UI label and frame governor (when `Match Monitor` is
    /// selected). Never alters `render_config.vsync`.
    pub(in crate::window) fn refresh_monitor_refresh_hz(&mut self) {
        let detected = self
            .active
            .as_ref()
            .and_then(|active| detect_window_monitor_refresh_hz(&active.window));
        if self.monitor_refresh_hz == detected
            && self.ui.settings.video.detected_monitor_hz == detected
        {
            return;
        }
        self.monitor_refresh_hz = detected;
        self.ui.settings.video.detected_monitor_hz = detected;
        if self.render_config.max_fps == Some(megu_client::settings::MAX_FPS_MATCH_MONITOR) {
            let hz = megu_client::render::resolve_monitor_refresh_hz(detected);
            self.governor = FrameBudgetGovernor::new(Some(hz));
        }
    }
    /// Feed the frame's Tier-2 mod GUI batch (`gui_bridge` ABI) into the
    /// HUD pass. An empty batch is free: the lowering hook skips it
    /// before touching the draw list.
    pub fn set_gui_bridge_batch(&mut self, batch: GuiBridgeBatch) {
        self.gui_bridge_batch = batch;
        self.mod_overlay_layout = None;
    }

    /// Surface the renderer's pending notice on the status line, if any.
    ///
    /// [`GpuRenderer::take_notice`] drains, so each record is published once —
    /// a per-frame drain cannot repeat a line, and a notice the renderer
    /// records mid-frame (HDR/outline/blur chain failure) reaches the player on
    /// the frame that recorded it.
    pub(in crate::window) fn surface_renderer_notice(&mut self) {
        let Some(notice) = self
            .active
            .as_mut()
            .and_then(|active| active.renderer.take_notice())
        else {
            return;
        };
        self.status_line(notice);
    }

    pub(in crate::window) fn init_gpu(&mut self, event_loop: &ActiveEventLoop) -> Result<(), String> {
        let local_jar = self.active_title_jar();
        if let Some(jar) = &local_jar {
            self.load_title_branding(jar);
        }
        self.ensure_vanilla_official_extras();
        let size = PhysicalSize::new(
            self.config.width.unwrap_or(1280).max(1),
            self.config.height.unwrap_or(720).max(1),
        );
        let mut attrs = WindowAttributes::default()
            .with_title(WINDOW_TITLE)
            .with_inner_size(size)
            .with_resizable(true);
        // Wayland `app_id` and X11 `WM_CLASS` share one
        // `platform_specific.name` slot in winit 0.30, so the detected
        // compositor picks the `(general, instance)` pair the active
        // backend consumes — `app_id` for `.desktop`/`StartupWMClass`
        // matching on Wayland, `WM_CLASS(STRING)` on X11.
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let compositor = self.tiling_grab_policy.compositor();
            let (general, instance) = crate::linux_desktop::window_name_hints(compositor);
            attrs = if compositor.is_wayland() {
                WindowAttributesExtWayland::with_name(attrs, general, instance)
            } else {
                WindowAttributesExtX11::with_name(attrs, general, instance)
            };
        }
        if self.config.fullscreen {
            attrs = attrs.with_fullscreen(Some(winit::window::Fullscreen::Borderless(None)));
        }
        let window = Arc::new(
            event_loop
                .create_window(attrs)
                .map_err(|e| format!("create_window: {e}"))?,
        );
        // Instance bound to this event loop's display, then adapter + device,
        // then a surface the selected adapter can present to.
        let ctx = request_gpu_device(
            self.render_config.gpu_backend,
            Some(event_loop.owned_display_handle()),
            None,
        )
        .map_err(|e| e.to_string())?;
        let surface = ctx
            .instance
            .create_surface(window.clone())
            .map_err(|e| format!("create_surface: {e}"))?;
        let caps = surface.get_capabilities(&ctx.adapter);
        if caps.formats.is_empty() {
            return Err(format!(
                "adapter {:?} cannot present to this surface",
                ctx.report.backend
            ));
        }
        let surface_format = caps
            .formats
            .iter()
            .copied()
            .find(|f| f.is_srgb())
            .unwrap_or(caps.formats[0]);
        let size = window.inner_size();
        let mut active = ActiveWindow {
            window,
            surface,
            renderer: { GpuRenderer::new(ctx, surface_format) },
            surface_format,
            size,
            surface_copy_src_supported: caps.usages.contains(wgpu::TextureUsages::COPY_SRC),
            title_branding_frame: None,
            debug_overlay: FrameDebugOverlay::BlockOutline(None),
        };
        if let Some(icon) = self
            .vanilla_official_extras
            .as_ref()
            .and_then(build_winit_window_icon)
        {
            active.window.set_window_icon(Some(icon));
        }
        let detected_hz = detect_window_monitor_refresh_hz(&active.window);
        self.monitor_refresh_hz = detected_hz;
        self.ui.settings.video.detected_monitor_hz = detected_hz;
        if self.render_config.max_fps == Some(megu_client::settings::MAX_FPS_MATCH_MONITOR) {
            let hz = megu_client::render::resolve_monitor_refresh_hz(detected_hz);
            self.governor = FrameBudgetGovernor::new(Some(hz));
        }
        let config = surface_config_for(
            self.render_config.vsync,
            self.render_config
                .effective_fps_cap_for_monitor(self.focused, self.monitor_refresh_hz),
            &self.policy,
            active.surface_format,
            active.size,
            &caps,
        );
        active
            .surface
            .configure(&active.renderer.gpu().device, &config);
        self.baseline_upload_budget = Some(active.renderer.upload_budget().clone());
        // Zero-manual-step vanilla JAR bootstrap — kept in `init_gpu`
        // (the real window path) rather than `GpuApp::new` so headless
        // construction never scans host launcher dirs or hits the
        // network. Step 1: an Official/Prism/Modrinth install of the
        // same version (or Megu's own bootstrap cache) can satisfy
        // branding and textures with no download at all. Step 2: still
        // no client JAR anywhere -> manifest fetch + SHA-1 download in
        // the background, like Paper/NeoForge; `poll_vanilla_bootstrap`
        // hot-reloads textures + branding on `Ready`. Skipped while a
        // bootstrap is already running, and attempted only once per
        // process so a failed download isn't retried on every surface
        // re-creation.
        if self.vanilla_bootstrap.is_none() {
            match local_jar {
                Some(_) => {
                    self.bootstrap_attempted = true;
                }
                None if !self.bootstrap_attempted => {
                    self.bootstrap_attempted = true;
                    if crate::vanilla_bootstrap::auto_fetch_enabled() {
                        if let Some(version_id) =
                            crate::live_session::jar_version_ids(&self.session_paths)
                                .last()
                                .cloned()
                        {
                            if let Some(dest) =
                                crate::vanilla_bootstrap::bootstrap_dest_dir(&self.session_paths)
                            {
                                if let Some(handle) =
                                    crate::vanilla_bootstrap::spawn_vanilla_jar_bootstrap(
                                        &version_id,
                                        &dest,
                                    )
                                {
                                    self.status_line(format!(
                                        "Downloading Minecraft {version_id} assets in the background..."
                                    ));
                                    self.bootstrap_version = version_id;
                                    self.vanilla_bootstrap = Some(handle);
                                }
                            }
                        }
                    }
                    if self.vanilla_bootstrap.is_none() {
                        self.status_line(
                            "Vanilla client assets not found — using fallback textures",
                        );
                    }
                }
                None => {}
            }
        }
        self.ensure_vanilla_assets_bootstrap();
        // The same JAR feeds the GUI-sprite atlas (`widget/*` chrome →
        // `ui_quad` binding 5). First call decodes; later `init_gpu`s
        // just re-upload the resident atlas after device/surface loss.
        if !self.gui_sprites_loaded {
            self.load_gui_sprite_atlas();
        }
        if let Some(assets) = &self.vanilla_runtime_assets {
            Self::upload_runtime_assets_to_renderer(assets, &mut active.renderer);
            if let Some(extras) = self.vanilla_official_extras.as_ref() {
                let packs = self.runtime_resource_pack_paths();
                Self::upload_title_panorama_visuals(
                    &self.session_paths,
                    self.title_branding.source_jar.as_deref(),
                    &packs,
                    extras,
                    &mut active.renderer,
                );
            }
        }
        // One-time PCIe upload of the runtime `MEGU EDITION` banner
        // textures (wordmark + patched edition strip); the CPU copies
        // stay resident in `title_branding` for a later surface loss.
        if self.title_branding.has_banner() {
            let b = &self.title_branding;
            active.renderer.set_title_branding_filtered(b.logo.as_ref(), b.logo_blur, b.edition.as_ref(), b.edition_blur);
        }
        // Title screen renders the Vanilla 1.21.1 panorama, never the synthetic
        // 16x16 test cube (`build_demo_scene`). Uploading a demo scene here
        // left it permanently resident at world origin (0, 0, 0) inside live
        // singleplayer/multiplayer worlds.
        if self.persisted_settings.shaders_enabled {
            if let Some(pack) = self.persisted_settings.shader_pack.as_deref() {
                let path = resolve_shaderpack_path(self.config.game_dir.as_deref(), pack);
                // The boot pack goes through the same verdict-first publish as
                // the settings path: a pack the device refused must not claim
                // the frame on a device that never accepted it, or the built-in
                // stellar night sky and hybrid cubic clouds would have stood
                // down for nothing. The notice is drained below, once the new
                // window is published.
                let attempt = active.renderer.load_shaderpack(std::path::Path::new(&path));
                let _ = Self::publish_external_shader_pack(
                    &mut self.ui.settings.visual,
                    &mut self.ui.active_shaderpack_name,
                    Some(path.as_str()),
                    Some(&attempt),
                    "",
                );
                self.active_shaderpack_path = Some(path);
            }
        }
        // Fresh `GpuRenderer` (first `resumed`, device loss, surface
        // re-create): re-arm the compute-strategy push so the next live
        // frame re-applies indirect/Hi-Z/MDI policy to the new device.
        self.live_strategy_pending = true;
        self.active = Some(active);
        self.surface_renderer_notice();
        let settings = self.ui.settings.clone();
        self.apply_settings(&settings);
        // Same local-install scan feeds the font pipeline: a real
        // `ascii.png` + Unifont `.hex` upgrade text rendering to the
        // authentic vanilla font when the host has 1.21.1 installed.
        // Runs only after `self.active` is published — the probe commits
        // the baked sheet and its GPU upload as one unit. Silent no-op on
        // offline hosts / CI.
        self.maybe_load_vanilla_fonts();
        self.maybe_regrab();
        Ok(())
    }

    pub(in crate::window) fn upload_retained_ui(
        &mut self,
        [w, h]: [u32; 2],
        font_revision: u64,
        screen_rebuilt: bool,
        mod_overlay_rebuilt: bool,
    ) {
        // Retained per-layer upload: fingerprint each layer's list and
        // bump its `UiLayer` revision only when content moved — the
        // retained cache then re-tessellates just the dirty layers into
        // warm buffers and uploads the single merged batch only when the
        // composite actually differs (`renderer.ui_cpu_raster_uploads`
        // stays at zero either way).
        let screen_font_changed = self.ui_screen_font_revision != Some(font_revision);
        if screen_font_changed {
            self.ui_screen_font_revision = Some(font_revision);
        }
        let layer_lists: [(UiLayer, &UiDrawList); 4] = [
            (UiLayer::Screen, &self.ui_draw_list),
            (UiLayer::ModHud, &self.ui_modhud_list),
            (UiLayer::Overlay, &self.ui_overlay_list),
            (UiLayer::ModOverlay, &self.ui_modoverlay_list),
        ];
        for (layer, list) in layer_lists {
            if layer == UiLayer::ModOverlay && !mod_overlay_rebuilt {
                continue;
            }
            if layer == UiLayer::Screen && !screen_rebuilt && !screen_font_changed {
                continue;
            }
            let mut fp = fingerprint_draw_list(w, h, list);
            if layer == UiLayer::Screen {
                fp ^= font_revision.wrapping_mul(FNV1A64_PRIME);
            }
            if self.ui_layer_fps[layer.index()] != fp {
                self.ui_layer_fps[layer.index()] = fp;
                layer.bump(&mut self.ui_layer_bus);
            }
        }
        let dirty = self.ui_retained.begin_frame(&self.ui_layer_bus);
        if dirty.is_empty() && !self.ui_retained.gpu_upload_needed() {
            return;
        }
        for index in dirty.iter() {
            let Some((layer, list)) = layer_lists.iter().find(|(layer, _)| layer.index() == index)
            else {
                continue;
            };
            self.ui_retained.update_layer(
                *layer,
                list,
                w,
                h,
                &self.item_icon_atlas,
                &self.gui_sprite_atlas,
            );
        }
        let _ = self.ui_retained.composite();
        if self.ui_retained.gpu_upload_needed() {
            let (vertices, indices) = self.ui_retained.composite();
            self.active
                .as_mut()
                .expect("visible frame has an active window")
                .renderer
                .update_ui_mesh_parts(w, h, vertices, indices);
            self.ui_retained.mark_uploaded();
        }
    }

    pub(in crate::window) fn submit_surface_frame(
        &mut self,
        viewport: [u32; 2],
        camera: &Camera,
        eye_f64: [f64; 3],
        rain_wetness: f32,
    ) {
        let active = self
            .active
            .as_mut()
            .expect("visible frame has an active window");

        let [w, h] = viewport;
        // `ClientLevelData.isFlat` rides the protocol client's
        // login/respawn spawn info through `LiveSession::world_is_flat`;
        // it must land before `set_camera_precise` resolves this frame's sky.
        if let Some(live) = &self.live {
            active.renderer.set_world_is_flat(live.world_is_flat());
        }
        let sky = active
            .renderer
            .set_camera_precise(camera, eye_f64, w as f32 / h as f32);
        // Vsync/Fifo backpressure parks the render thread inside this call —
        // time it separately so `observe_frame_budget` can price frame WORK
        // instead of the pacing wait.
        let acquire_start = Instant::now();
        let surface_frame = active.surface.get_current_texture();
        self.swapchain_acquire_wait = acquire_start.elapsed();
        match surface_frame {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
                let view = frame
                    .texture
                    .create_view(&wgpu::TextureViewDescriptor::default());

                let draw_start = perf_csv_path().is_some().then(Instant::now);
                self.draw_surface_frame(viewport, &view, camera, &sky, rain_wetness);
                if let Some(draw_start) = draw_start {
                    self.frame_phase_us[4] = draw_start.elapsed().as_micros() as u32;
                }
                self.present_surface_frame(viewport, frame);
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {}
            surface_kind @ (wgpu::CurrentSurfaceTexture::Outdated
            | wgpu::CurrentSurfaceTexture::Lost
            | wgpu::CurrentSurfaceTexture::Validation) => {
                let caps = active
                    .surface
                    .get_capabilities(&active.renderer.gpu().adapter);
                let cfg = surface_config_for(
                    self.render_config.vsync,
                    self.render_config
                        .effective_fps_cap_for_monitor(self.focused, self.monitor_refresh_hz),
                    &self.policy,
                    active.surface_format,
                    active.size,
                    &caps,
                );
                active
                    .surface
                    .configure(&active.renderer.gpu().device, &cfg);
                if matches!(surface_kind, wgpu::CurrentSurfaceTexture::Lost) {
                    // The atlas pixel payloads were dropped after upload;
                    // re-derive them on demand instead of keeping a CPU
                    // duplicate resident for a loss that may never come.
                    if let Some(live) = &mut self.live {
                        live.request_atlas_reload();
                    }
                }
            }
        }
    }

    fn draw_surface_frame(
        &mut self,
        [w, h]: [u32; 2],
        view: &wgpu::TextureView,
        render_camera: &Camera,
        sky: &SkyFogOutput,
        rain_wetness: f32,
    ) {
        let active = self
            .active
            .as_mut()
            .expect("visible frame has an active window");
        match &self.live {
            Some(live) => {
                // One `frame_output` snapshot feeds both the
                // light UBO (`dynamic_colored_lights` did the
                // same call and discarded the rest) and the
                // particle staging below.
                let mut vfx_frame = live.vfx.frame_output(render_camera.forward_vector());
                // Gameplay dynamic lights (held torches, glowing
                // mobs, dropped glow items) share the 64-light
                // WGSL UBO with the server VFX1 lights —
                // nearest-first, budget-capped inside
                // `collect_dynamic_lights`, empty while the
                // world-effects setting is Off. The
                // `video.dynamic_lights` switch skips the collect
                // outright so the toggle kills every gameplay
                // light the same frame it flips.
                if self.ui.settings.video.dynamic_lights {
                    vfx_frame
                        .lights
                        .extend(live.collect_dynamic_lights(render_camera.position));
                }
                Self::stage_live_particles(
                    live,
                    &vfx_frame,
                    render_camera,
                    &mut self.particle_scratch,
                    &mut self.live_particles_staged,
                    &mut active.renderer,
                    &self.ambient_vfx,
                    &self.entity_render_cache.entity_aux_quads,
                );
                // Phase-1 seamless dimension transfer: while the
                // committed crossfade is in flight, fold its eased
                // sky/fog into this frame's atmosphere so the swap
                // glides instead of hard-cutting; while the
                // committed dimension's loading screen stays
                // suppressed, the per-chunk arrival dissolve is
                // swapped for an instantly-settled tracker so
                // prefetched terrain pops in with zero black beat.
                //
                // The crossfade drives the atmosphere blender's ambient,
                // depth tint and sky-tier channels only: the frame's fog
                // colour has a single producer (`FogRenderer.setupColor`,
                // resolved in `set_camera` before this point), so a
                // crossfade cannot tint it without reintroducing the second
                // write the sky/fog audit removed.
                //
                // Off means off: with the Seamless Portals module disabled
                // the live biome blender is the whole atmosphere, exactly
                // like vanilla.
                let seamless_portals = seamless_portals_active(&self.ui.settings);
                let portal_atmosphere = if seamless_portals {
                    self.seamless_portal.blended_sky_and_fog().map(
                        |(sky_rgb, fog_rgb, progress)| {
                            let from = live.atmosphere_blender.current();
                            let mut to = from;
                            to.sky_zenith_rgb = sky_rgb;
                            to.sky_horizon_rgb = sky_rgb;
                            to.fog_rgb = fog_rgb;
                            BiomeAtmosphereBlender::new(blend_dimension_crossfade(
                                &from, &to, progress,
                            ))
                        },
                    )
                } else {
                    None
                };
                let atmosphere = portal_atmosphere
                    .as_ref()
                    .unwrap_or(&live.atmosphere_blender);
                // Seamless gate portal views: stage this frame's *recursive*
                // view stack for the gates sourced in the live dimension —
                // `plan_recursive_portal_views` walks the portal-in-portal
                // chain (`MAX_PORTAL_RECURSION_DEPTH`) and every planned level
                // becomes one destination pass (the renderer caps the stack at
                // `MAX_SEAMLESS_PORTAL_VIEWS` and drops recursion-degenerate
                // entries). While the module is off the helper answers `&[]`,
                // so the renderer stages nothing at all. `tick_frame` clears
                // `portal_world` on dimension change before draining MSP1
                // payloads so frame-1 `RegisterGate` packets are kept; keep
                // the guard here as well for any render path without a tick.
                let dim = live.world.dimension.name.as_str();
                if self.portal_world_dim.as_deref() != Some(dim) {
                    self.portal_world.clear();
                    self.portal_world_dim = Some(dim.to_string());
                    self.portal_prev_eye = None;
                }
                let aspect = w as f32 / h.max(1) as f32;
                let portal_configs = seamless_portal_pass_configs(
                    &self.ui.settings,
                    &self.portal_world,
                    dim,
                    render_camera,
                    aspect,
                    &|gate_id| {
                        live.portal_link_table()
                            .gate(gate_id)
                            .and_then(|gate| u32::try_from(gate.target_dim).ok())
                    },
                );
                active
                    .renderer
                    .set_seamless_portal_recursive_views(&portal_configs);
                // The one-way closing rift rides the same gate composite: it
                // only ever paints over a gate this frame already staged, and
                // `None` — the module off, no one-way transfer, or a seal that
                // has run its course — is the plain full-frame composite.
                let closing_rift = if seamless_portals {
                    self.closing_rift.filter(ClosingRiftEffect::is_active)
                } else {
                    None
                };
                active
                    .renderer
                    .set_seamless_portal_closing_rift(closing_rift);
                let empty_fades;
                let chunk_fades = if seamless_portals
                    && self
                        .seamless_portal
                        .should_suppress_loading_screen(&live.world.dimension.name)
                {
                    empty_fades = ChunkFadeTracker::new();
                    &empty_fades
                } else {
                    &live.chunk_fades
                };
                active.renderer.render_to_view_with_env_and_rain(
                    view,
                    w,
                    h,
                    sky,
                    atmosphere,
                    chunk_fades,
                    live.world_time_ticks(),
                    &vfx_frame.lights,
                    rain_wetness,
                );
            }
            None => {
                // No live world: no gate to render through and no rift to
                // seal, so the renderer's portal ring is emptied outright.
                active.renderer.set_seamless_portal_recursive_views(&[]);
                active.renderer.set_seamless_portal_closing_rift(None);
                active.renderer.render_to_view(view, w, h, sky);
            }
        }
    }

    fn present_surface_frame(&mut self, viewport: [u32; 2], frame: wgpu::SurfaceTexture) {
        let active = self
            .active
            .as_mut()
            .expect("visible frame has an active window");
        // Wayland `wl_surface.frame` pacing: notify the compositor
        // right before present so frame callbacks align with the
        // actual swap (a no-op everywhere else; the policy gates
        // it). `--vsync off` skips the notify entirely — an
        // `Immediate`/`Mailbox` swap must not wait on a frame
        // callback the compositor only schedules for vsync clients.
        if self.policy.call_pre_present_notify
            && crate::should_call_pre_present_notify(self.render_config.vsync)
        {
            active.window.pre_present_notify();
        }

        Self::dump_surface_frame(&active.renderer, viewport, &frame.texture);
        self.save_pending_screenshot(viewport, &frame.texture);
        let active = self
            .active
            .as_mut()
            .expect("visible frame has an active window");
        active.renderer.gpu().queue.present(frame);
        if fps_log_enabled() {
            static FPS: std::sync::OnceLock<std::sync::Mutex<(std::time::Instant, u32)>> =
                std::sync::OnceLock::new();
            let st = FPS.get_or_init(|| std::sync::Mutex::new((std::time::Instant::now(), 0)));
            let mut g = st.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            g.1 += 1;
            let el = g.0.elapsed();
            if el >= std::time::Duration::from_secs(5) {
                eprintln!(
                    "[fps] {:.1} fps ({} frames / {:.1}s)",
                    g.1 as f64 / el.as_secs_f64(),
                    g.1,
                    el.as_secs_f64()
                );
                *g = (std::time::Instant::now(), 0);
            }
        }
        if let Some(csv_path) = perf_csv_path() {
            let stats = active.renderer.f3_section_stats();
            self.record_perf_csv_frame(csv_path, stats);
        }
    }

    fn record_perf_csv_frame(&self, csv_path: &str, stats: crate::renderer::F3SectionStats) {
        use std::io::Write as _;
        struct CsvSink {
            writer: std::io::BufWriter<std::fs::File>,
            start: std::time::Instant,
            frame: u64,
        }
        static CSV: std::sync::OnceLock<std::sync::Mutex<Option<CsvSink>>> =
            std::sync::OnceLock::new();
        let slot = CSV.get_or_init(|| {
            let opened = std::fs::File::create(csv_path).ok().and_then(|file| {
                let mut writer = std::io::BufWriter::with_capacity(64 * 1024, file);
                writeln!(
                    writer,
                    "frame,elapsed_ms,work_ms,acquire_ms,adv_us,sync_us,stage_us,ui_us,draw_us,rss_mib,loaded_chunks,rendered_sec,total_sec,culled_sec,hiz_culled,subpixel_culled,pending_uploads,deferred_uploads,staging_up,staging_fb,staging_defer,staging_poll_waits,staging_poll_us,light_cols,light_kib,lod_req,lod_srv,lod_stored,lod_fine,lod_coarse,lod_skip_full"
                )
                .ok()?;
                let _ = writer.flush();
                Some(CsvSink {
                    writer,
                    start: std::time::Instant::now(),
                    frame: 0,
                })
            });
            std::sync::Mutex::new(opened)
        });
        let Ok(mut guard) = slot.lock() else {
            return;
        };
        let Some(sink) = guard.as_mut() else {
            return;
        };
        sink.frame += 1;
        let rss_mib = host_metrics_snapshot()
            .and_then(|h| h.process_rss_mib)
            .unwrap_or(0);
        let (loaded_chunks, light_cols, light_kib, lod_srv) = self
            .live
            .as_ref()
            .map(|live| {
                (
                    live.world.loaded_chunks(),
                    live.world.light_engine_loaded_chunk_count(),
                    live.world.light_engine_heap_bytes() / 1024,
                    live.lod_server_columns().len(),
                )
            })
            .unwrap_or((0, 0, 0, 0));
        let lod_s = self
            .lod_manager
            .as_ref()
            .map(|lod| lod.stats())
            .unwrap_or_default();
        let _ = writeln!(
            sink.writer,
            "{},{:.3},{:.3},{:.3},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
            sink.frame,
            sink.start.elapsed().as_secs_f64() * 1_000.0,
            self.last_frame_work.as_secs_f64() * 1_000.0,
            self.swapchain_acquire_wait.as_secs_f64() * 1_000.0,
            self.frame_phase_us[0],
            self.frame_phase_us[1],
            self.frame_phase_us[2],
            self.frame_phase_us[3],
            self.frame_phase_us[4],
            rss_mib,
            loaded_chunks,
            stats.rendered,
            stats.total,
            stats.culled,
            stats.hiz_culled,
            stats.subpixel_culled,
            stats.pending_uploads,
            stats.deferred_uploads,
            stats.staging_ring_uploads,
            stats.staging_ring_fallbacks,
            stats.staging_ring_dma_defers,
            stats.staging_ring_poll_waits,
            stats.staging_ring_poll_wait_us,
            light_cols,
            light_kib,
            self.lod_requested_columns.len(),
            lod_srv,
            lod_s.stored_columns,
            lod_s.fine_drawn,
            lod_s.coarse_drawn,
            lod_s.skipped_full_detail,
        );
        if sink.frame.is_multiple_of(60) {
            let _ = sink.writer.flush();
        }
    }

    fn dump_surface_frame(renderer: &GpuRenderer, [w, h]: [u32; 2], texture: &wgpu::Texture) {
        // One-shot ground-truth readback for capture debugging:
        // MEGU_FRAME_DUMP=/path.ppm copies the presented surface into
        // a CPU buffer on present #30 and writes a binary PPM.
        if let Some(path) = frame_dump_path() {
            static DUMPED: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);
            static PN0: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let pn = PN0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if pn >= 30 && !DUMPED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                let dev = &renderer.gpu().device;
                let queue = &renderer.gpu().queue;
                let row = w * 4;
                let padded = row.div_ceil(256) * 256;
                let buf = dev.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("frame-dump"),
                    size: (padded * h) as u64,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                });
                let mut enc = dev.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("frame-dump"),
                });
                enc.copy_texture_to_buffer(
                    wgpu::TexelCopyTextureInfo {
                        texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyBufferInfo {
                        buffer: &buf,
                        layout: wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(padded),
                            rows_per_image: Some(h),
                        },
                    },
                    wgpu::Extent3d {
                        width: w,
                        height: h,
                        depth_or_array_layers: 1,
                    },
                );
                queue.submit([enc.finish()]);
                let slice = buf.slice(..);
                let (tx2, rx2) = std::sync::mpsc::channel();
                slice.map_async(wgpu::MapMode::Read, move |r| {
                    let _ = tx2.send(r);
                });
                let _ = dev.poll(wgpu::PollType::Wait {
                    submission_index: None,
                    timeout: Some(std::time::Duration::from_secs(10)),
                });
                // Bounded like the poll above: a map that outlives its
                // budget must fail the dump, never park the render thread.
                if let Ok(Ok(())) = rx2.recv_timeout(std::time::Duration::from_secs(10)) {
                    match slice.get_mapped_range() {
                        Ok(data) => {
                            let mut img = format!("P6\n{} {}\n255\n", w, h).into_bytes();
                            for y in 0..h as usize {
                                let start = y * padded as usize;
                                img.extend_from_slice(&data[start..start + row as usize]);
                            }
                            drop(data);
                            buf.unmap();
                            let _ = std::fs::write(path, &img);
                            eprintln!("[dump] wrote {} ({} bytes)", path, img.len());
                        }
                        Err(err) => {
                            buf.unmap();
                            eprintln!("[dump] mapped frame buffer was unavailable: {err}");
                        }
                    }
                }
            }
        }
    }

    fn save_pending_screenshot(&mut self, [w, h]: [u32; 2], texture: &wgpu::Texture) {
        let active = self
            .active
            .as_mut()
            .expect("visible frame has an active window");
        if self.screenshot_pending {
            self.screenshot_pending = false;
            let game_dir = self
                .config
                .game_dir
                .as_deref()
                .unwrap_or(std::path::Path::new("."));
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            let mut sequence = self.screenshot_sequence;
            let mut path =
                crate::renderer::screenshot_output_path(game_dir, now.saturating_add(sequence));
            while path.exists() && sequence < u64::MAX - now {
                sequence += 1;
                path =
                    crate::renderer::screenshot_output_path(game_dir, now.saturating_add(sequence));
            }
            self.screenshot_sequence = sequence.saturating_add(1);
            let result = (|| {
                if !active.surface_copy_src_supported {
                    return Err("surface does not support screenshot readback".to_owned());
                }
                let bgra = matches!(
                    active.surface_format,
                    wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
                );
                if !bgra
                    && !matches!(
                        active.surface_format,
                        wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Rgba8UnormSrgb
                    )
                {
                    return Err(format!(
                        "unsupported screenshot surface format {:?}",
                        active.surface_format
                    ));
                }
                let mut rgba = active.renderer.read_texture_rgba(texture, w, h)?;
                if bgra {
                    for pixel in rgba.as_chunks_mut::<4>().0 {
                        pixel.swap(0, 2);
                    }
                }
                crate::renderer::spawn_rgba_png_write(path, w, h, rgba)
            })();
            if let Err(error) = result {
                eprintln!("[screenshot] failed: {error}");
            }
        }
    }

    pub(in crate::window) fn observe_frame_budget(&mut self, frame_begin: Instant) {
        // Frame WORK = render-loop elapsed minus the swapchain acquire's
        // vsync/Fifo backpressure. Every adaptive work budget below prices
        // this, never the raw elapsed: under vsync the elapsed sits at the
        // refresh interval regardless of how cheap the frame was, which
        // pins each controller's hold band and lets the budget PID's
        // wound-up integral ratchet `budget_scale` to its floor.
        let frame_work = frame_begin
            .elapsed()
            .saturating_sub(self.swapchain_acquire_wait);
        self.last_frame_work = frame_work;
        let stage = self.governor.observe_frame(frame_work);
        // Live P95 feedback edge: the session's real measured frame-WORK
        // window feeds the renderer's adaptive upload-budget controller —
        // `upload_budget_p95_observations` counts each observation so the
        // loop is provably live, not dead code. The Jain–Chlamtac P²
        // streaming P95 is the primary source once its five markers
        // bootstrap; the ring-window P95 covers startup. While any
        // observation exists it owns `ChunkUploadBudget::adapt` — the
        // renderer's own render-interval P95 is vsync-quantized like the
        // frame period and yields to this feed.
        if let (Some(live), Some(active)) = (&mut self.live, &mut self.active) {
            let p95_ms = live
                .p95_frame_ms()
                .unwrap_or_else(|| live.frame_timings.frame_ms_p95());
            if p95_ms.is_finite() && p95_ms > 0.0 {
                active.renderer.observe_frame_p95_ms(p95_ms);
            }
            // The same measured work-P95 feeds the mesher-side upload
            // budget inside the live world —
            // `MeshCache::report_frame_time_p95_us` adapts
            // `MeshCache::upload_budget`. While the session's work window
            // has produced no sample yet, the renderer's own measured
            // upload-frame P95 stands in — the same arbitration
            // `begin_render_upload_frame` applies internally before the
            // external feed latches.
            let mesh_p95_us = if p95_ms.is_finite() && p95_ms > 0.0 {
                p95_ms * 1_000.0
            } else {
                active.renderer.last_upload_frame_p95_us()
            };
            if mesh_p95_us.is_finite() && mesh_p95_us > 0.0 {
                live.world.mesh_cache.report_frame_time_p95_us(mesh_p95_us);
            }
        }
        self.apply_governor_stage(stage);
    }

    /// Live OOM guard driven by the `ram_budget_mib` setting: resample
    /// host memory at ~2 Hz and, when available RAM drops under the
    /// reserve floor (or the process outgrows its budget), shed distant
    /// chunk columns early — RAM-only eviction, chunks re-stream on
    /// demand — so the kernel OOM killer never picks Megu even when the
    /// user slides the cap to the host total.
    pub(in crate::window) fn poll_host_ram_guard(&mut self, dt_ms: f32) {
        self.host_ram_sample_accum_ms += dt_ms.max(0.0);
        if self.host_ram_sample_accum_ms < HOST_RAM_GUARD_INTERVAL_MS {
            return;
        }
        self.host_ram_sample_accum_ms = 0.0;
        // Track monitor switches (e.g. Wayland output enter without a `Moved`
        // event) at the same 2 Hz cadence as the host RAM probe.
        self.refresh_monitor_refresh_hz();
        let snap = sample_host_metrics(&mut self.host_ram_probe);
        // This sample is the frame's host truth for every reader: the F3
        // overlay's `Mem:` line reads it back through `host_metrics_snapshot`
        // instead of walking `/proc` and `/sys/class/drm` again.
        publish_host_metrics(snap.clone());
        let budget_mib = self.ui.settings.video.ram_budget_mib;
        let host_total_mib = self.ui.settings.video.host_total_ram_mib;
        let pressure = host_ram_pressure(&snap, budget_mib, host_total_mib);
        if pressure == HostRamPressure::Clear {
            return;
        }
        let Some(live) = self.live.as_mut() else {
            return;
        };
        let center_x = (self.camera.position[0] / 16.0).floor() as i32;
        let center_z = (self.camera.position[2] / 16.0).floor() as i32;
        let view = i32::from(live.client_view_distance.clamp(6, 32));
        // Normal pressure sheds only the `>view_distance+2` fringe (the
        // same hysteresis band vanilla keeps); emergency pressure pulls
        // the keep radius in a few chunks so the nearest surround stays.
        let effective_view = if pressure == HostRamPressure::Emergency {
            view.saturating_sub(4).max(2)
        } else {
            view
        };
        live.world
            .evict_far_chunks(center_x, center_z, effective_view);
        if pressure == HostRamPressure::Emergency {
            // CPU-side mesh copies VRAM already owns are the cheapest
            // RAM to give back under real duress.
            if let Some(active) = self.active.as_mut() {
                live.release_uploaded_cpu_copies(&mut active.renderer);
            }
        }
    }

    /// Apply the governor's throttle stage live: `Full` restores the
    /// baseline upload budget, user shadow quality and user render
    /// scale; `TrimRebuilds` caps uploads at one section / 32 KiB per
    /// frame and clamps the dirty rebuild allowance; `TrimLod` adds
    /// shadow shutdown; `MinBudget` drops the 3D viewport to the 50%
    /// rung of the render-scale ladder (UI still renders at native) unless
    /// the Vanilla style or vsync makes that rung pure blur.
    fn apply_governor_stage(&mut self, stage: ThrottleStage) {
        // Quality throttling is never silent: one line per stage transition
        // (never per frame), so a sustained `TrimLod`/`MinBudget` hold is
        // visible in the log instead of only being felt as stutter.
        let stage_changed = self.governor_stage != Some(stage);
        if stage_changed {
            eprintln!(
                "megu: frame budget governor stage {} (0 full, 1 trim rebuilds, 2 trim lod, 3 min budget, frame work {} ms)",
                stage.stage(),
                self.last_frame_work.as_secs_f64() * 1_000.0,
            );
            self.governor_stage = Some(stage);
        }
        if stage == ThrottleStage::Full {
            if let Some(active) = &mut self.active {
                if stage_changed {
                    if let Some(budget) = self.baseline_upload_budget.clone() {
                        active.renderer.set_upload_budget(budget);
                    }
                }
                active.renderer.set_shadow_quality(self.user_shadow_quality);
                active.renderer.set_render_scale(self.user_render_scale);
            }
            if let Some(live) = &mut self.live {
                live.governor_rebuild_cap = usize::MAX;
            }
            return;
        }
        let Some(active) = &mut self.active else {
            return;
        };
        // Never choke streaming down to 2 sections / 256 KiB per frame (which
        // starves real-chunk loading during flight and leaves visible holes).
        // Scale down smoothly while keeping near-player chunk streaming brisk.
        let (throttled_budget, rebuild_cap) = if stage == ThrottleStage::TrimRebuilds {
            (
                ChunkUploadBudget::with_limits(8, 1024 * 1024, 2_500).with_target_frame_us(16_667),
                16,
            )
        } else {
            (
                ChunkUploadBudget::with_limits(6, 768 * 1024, 1_800).with_target_frame_us(16_667),
                10,
            )
        };
        if stage_changed {
            active.renderer.set_upload_budget(throttled_budget);
        }
        if let Some(live) = &mut self.live {
            live.governor_rebuild_cap = rebuild_cap;
        }
        if stage == ThrottleStage::TrimRebuilds {
            return;
        }
        active
            .renderer
            .set_shadow_quality(BuiltinShadowQuality::Off);
        if stage == ThrottleStage::TrimLod {
            return;
        }
        // The 50 % rung halves the 3D viewport, i.e. the whole world renders
        // blurred and then upscales. Under the Vanilla style the frame cost
        // this rung would buy back is not Megu's to trim, and with vsync the
        // budget is the display's refresh interval rather than the frame's
        // work — so in both cases it costs sharpness and returns nothing.
        // Keep (and restore) the player's own scale instead of halving
        // resolution behind their back.
        if self.ui.settings.visual.preset == VisualStylePreset::Vanilla
            || self.render_config.vsync
        {
            active.renderer.set_render_scale(self.user_render_scale);
            return;
        }
        active
            .renderer
            .set_render_scale(RenderScalePreset::UltraPerf50);
    }

    pub(in crate::window) fn reconfigure(&mut self, size: PhysicalSize<u32>) {
        let Some(active) = &mut self.active else {
            return;
        };
        // Record the reported extent *before* the zero check: `render_viewport`
        // skips all GPU work on a collapsed `active.size`, so keeping the last
        // non-zero size here would leave the frame presenting into a `0x0`
        // swapchain — exactly the DXGI `ResizeBuffers` / `vkCreateSwapchainKHR`
        // panic the zero-extent guard exists to prevent (a minimized Windows
        // window reports `0x0` through this event).
        if !record_window_extent(&mut active.size, size) {
            return;
        }
        let caps = active
            .surface
            .get_capabilities(&active.renderer.gpu().adapter);
        let cfg = surface_config_for(
            self.render_config.vsync,
            self.render_config
                .effective_fps_cap_for_monitor(self.focused, self.monitor_refresh_hz),
            &self.policy,
            active.surface_format,
            active.size,
            &caps,
        );
        active
            .surface
            .configure(&active.renderer.gpu().device, &cfg);
    }
}
