// SPDX-License-Identifier: LGPL-3.0-or-later
//! Title screen, branding, panorama splash and end-credits handshake.

use super::*;

/// Whether the title UI should reveal the active panorama behind its overlay.
pub fn title_panorama_is_visible(screen: Screen, panorama_active: bool) -> bool {
    screen == Screen::Title && panorama_active
}

/// Vanilla 1.21.1 `Screen.renderBackground` renders the rotating panorama
/// behind every out-of-world menu screen (`Title`, `Singleplayer`,
/// `Multiplayer`, `Options`, `ResourcePacks`, `Disconnected`, …), which
/// `MenuBlur` then blurs on every non-Title menu before `menu_background`
/// tints it by 25 % black.
pub fn menu_panorama_is_visible(screen: Screen, panorama_active: bool) -> bool {
    panorama_active
        && !matches!(
            screen,
            Screen::InGameHud | Screen::Pause | Screen::Death
        )
}

/// GPU-side state that exists only once the window + surface are up.
pub(in crate::window) struct ActiveWindow {
    pub(in crate::window) window: Arc<Window>,
    pub(in crate::window) surface: wgpu::Surface<'static>,
    pub(in crate::window) renderer: GpuRenderer,
    pub(in crate::window) surface_format: wgpu::TextureFormat,
    pub(in crate::window) size: PhysicalSize<u32>,
    pub(in crate::window) surface_copy_src_supported: bool,
    pub(in crate::window) title_branding_frame: Option<TitleBrandingFrame>,
    pub(in crate::window) debug_overlay: FrameDebugOverlay,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::window) enum TitleBrandingFrame {
    Hidden,
    Visible {
        viewport: [u32; 2],
        gui_scale: u32,
        font_revision: u64,
        /// `SplashRenderer` pulse phase (`Util.getMillis() % 1000`): the
        /// splash scale changes every frame, so the cached branding mesh must
        /// re-tessellate with it instead of holding a static pose.
        splash_millis: u32,
        /// `Options.hideSplashTexts`: hides the yellow splash overlay while
        /// keeping the wordmark + edition banner intact.
        hide_splash: bool,
    },
}

/// Deterministic per-session splash seed: FNV-1a over the launch
/// config's identity fields (`username`/`--version`/`--gameDir`) — zero
/// `SystemTime`, stable across the whole run.
pub(in crate::window) fn splash_seed_for(config: &GpuCliConfig) -> u64 {
    let mut hash = Fnv1a64::new();
    hash.update(config.username.as_bytes());
    if let Some(id) = config.version_id.as_deref() {
        hash.update_str(id);
    }
    if let Some(dir) = config.game_dir.as_deref() {
        hash.update(dir.to_string_lossy().as_bytes());
    }
    hash.finish()
}

/// The built-in `client-ui` title wordmark/tagline `Text` commands the
/// GPU banner replaces while the local JAR supplies real branding.
/// Matched by payload (never position) so a client-ui layout change
/// degrades to "both drawn", never to a panic.
pub(in crate::window) fn is_builtin_title_text(command: &UiCommand) -> bool {
    matches!(
        command,
        UiCommand::Text { text, .. }
            if matches!(
                text.as_str(),
                "MINECRAFT" | "MEGU EDITION" | "clean-room native client"
                    | "クリーンルーム ネイティブクライアント"
            )
    )
}

pub const MEGU_WEBSITE_URL: &str = "https://megu.megumin.tech/";

pub const MEGU_SUPPORT_URL: &str = "https://megu.megumin.tech/#support";

pub const MEGU_CONTRIBUTE_URL: &str = "https://github.com/nekomario28/megu-mc";

pub const MEGU_REPORT_URL: &str = "https://megu.megumin.tech/#report";

/// Populate the official Megu links on a windowed [`UiState`] without
/// altering [`UiState::default`] (which stays URL-empty for `client-ui` tests).
pub fn apply_megu_default_links(ui: &mut UiState) {
    ui.website_url = MEGU_WEBSITE_URL.to_owned();
    ui.support_url = MEGU_SUPPORT_URL.to_owned();
    ui.contribute_url = MEGU_CONTRIBUTE_URL.to_owned();
    ui.report_url = MEGU_REPORT_URL.to_owned();
}

impl GpuApp {
    pub(in crate::window) fn active_title_jar(&self) -> Option<std::path::PathBuf> {
        self.title_branding
            .source_jar
            .as_ref()
            .filter(|jar| jar.is_file())
            .cloned()
            .or_else(|| resolve_title_jar(&self.session_paths))
    }

    pub(in crate::window) fn load_title_branding(&mut self, jar: &std::path::Path) {
        if self.title_branding.source_jar.as_deref() == Some(jar) {
            return;
        }
        self.title_branding = crate::title_branding::load_title_branding_from_jar(
            jar,
            &title_mod_jars(&self.session_paths),
        );
        self.ui_translations_locale = None;
        self.refresh_vanilla_locales_and_translations();
        self.vanilla_official_extras = None;
        if let Some(active) = self.active.as_mut() {
            active.title_branding_frame = None;
            let b = &self.title_branding;
            active.renderer.set_title_branding_filtered(b.logo.as_ref(), b.logo_blur, b.edition.as_ref(), b.edition_blur);
        }
    }

    pub fn upload_title_panorama_visuals(
        paths: &SessionPaths,
        jar: Option<&std::path::Path>,
        resource_packs: &[std::path::PathBuf],
        extras: &VanillaOfficialExtras,
        renderer: &mut GpuRenderer,
    ) -> bool {
        let gui_assets =
            crate::title_branding::load_title_panorama_assets(paths, jar, resource_packs);
        // The overlay participates in the same pack > jar > asset-index
        // resolution as the cubemap faces: `named_textures` already
        // folded every enabled resource pack, so a pack-supplied
        // `panorama_overlay.png` wins. The extras catalog (JAR + object
        // store only, no packs) stays the fallback for installs where
        // the GUI stack did not decode it.
        let overlay = gui_assets
            .named_texture("title/background/panorama_overlay.png")
            .map(|image| (image.rgba.as_slice(), image.width, image.height))
            .or_else(|| {
                extras
                    .gui_sprite_rgba("title/background/panorama_overlay.png")
                    .map(|image| (image.rgba.as_slice(), image.width, image.height))
            });
        renderer.upload_title_panorama(&gui_assets, overlay)
    }

    pub(in crate::window) fn apply_official_window_icon(&mut self) {
        let Some(extras) = self.vanilla_official_extras.as_ref() else {
            return;
        };
        let Some(icon) = build_winit_window_icon(extras) else {
            return;
        };
        if let Some(active) = self.active.as_ref() {
            active.window.set_window_icon(Some(icon));
        }
    }

    /// Runtime `MEGU EDITION` title branding assets loaded at boot —
    /// [`TitleBrandingAssets::fallback`] state (built-in splashes, no
    /// banner) when no local client JAR was discoverable.
    pub fn title_branding(&self) -> &TitleBrandingAssets {
        &self.title_branding
    }

    /// The session-deterministic title splash line from the merged
    /// pool (local JAR + mod JARs + built-in Megu set).
    pub fn active_splash(&self) -> &str {
        self.title_branding.select_splash(self.splash_seed)
    }

    /// Consume the live session's win-game edge and open localized credits.
    pub fn activate_pending_credits(&mut self) -> bool {
        let pending = self
            .live
            .as_mut()
            .is_some_and(LiveSession::take_pending_end_credits);
        if !pending {
            return false;
        }
        let mut credits = megu_ui::gameplay_screens::EndCreditsState::default();
        if let Some(texts) = self
            .vanilla_runtime_assets
            .as_ref()
            .map(|assets| &assets.i18n.texts_and_fonts)
        {
            if let Some(extras) = self.vanilla_official_extras.as_ref() {
                let merged = merged_end_credits_lines(texts, extras);
                if !merged.is_empty() {
                    credits.lines = merged;
                }
            } else {
                credits.load_text(
                    texts.end_text.as_deref().unwrap_or(""),
                    texts.postcredits_text.as_deref().unwrap_or(""),
                );
            }
        }
        self.credits_screen = Some(credits);
        self.paused = true;
        true
    }

    /// Close the credits screen and notify the server that the player is
    /// done. The same `client_command` packet doubles as the end-of-credits
    /// respawn; if the bounded worker queue is momentarily full or not yet
    /// live, `credits_ack_pending` keeps the close retryable on later frames.
    pub fn finish_end_credits_screen(&mut self) -> bool {
        if self.credits_screen.take().is_none() {
            return false;
        }
        self.paused = false;
        self.credits_ack_pending = true;
        self.service_end_credits_ack();
        true
    }

    /// Escape-close the credits overlay through the same acknowledgement
    /// path the natural scroll end uses. Public so platform/input adapters
    /// and integration tests exercise the exact wired behavior.
    pub fn escape_end_credits_screen(&mut self) -> bool {
        let closed = self.finish_end_credits_screen();
        if closed {
            self.maybe_regrab();
        }
        closed
    }

    /// Advance the credits overlay; when the scroll passes the end this
    /// closes through the same server acknowledgement path as Escape.
    /// `height` is the GUI-unit viewport height the painter lays the lines
    /// out in. Returns `true` while the overlay remains open afterwards.
    pub fn tick_end_credits_screen(&mut self, dt: f32, height: u32, fast_forward: bool) -> bool {
        if let Some(credits) = self.credits_screen.as_mut() {
            credits.tick(dt, fast_forward);
            if credits.finished(height) {
                self.finish_end_credits_screen();
            }
        }
        self.credits_screen.is_some()
    }

    pub(in crate::window) fn service_end_credits_ack(&mut self) {
        if !self.credits_ack_pending {
            return;
        }
        let Some(live) = self.live.as_mut() else {
            self.credits_ack_pending = false;
            return;
        };
        if live.send_end_credits_complete() {
            self.credits_ack_pending = false;
        }
    }

    #[doc(hidden)]
    pub fn end_credits_ack_pending(&self) -> bool {
        self.credits_ack_pending
    }

    pub fn credits_screen_open(&self) -> bool {
        self.credits_screen.is_some()
    }

    pub(in crate::window) fn update_frame_title_branding(&mut self, viewport: [u32; 2], font_revision: u64) {
        let active = self
            .active
            .as_mut()
            .expect("visible frame has an active window");
        let [w, h] = viewport;
        let gui_scale = self.ui.effective_scale(h);
        // `SplashRenderer` pulses on `Util.getMillis() % 1000`; the session's
        // monotonic epoch supplies the same phase without a wall-clock read.
        let splash_millis = self
            .frame_start
            .saturating_duration_since(self.ui_anim_epoch)
            .as_millis() as u64;
        // The screen list is freshly built, so remove its fallback text
        // even when the renderer already holds the matching banner mesh.
        let banner = self
            .title_branding
            .logo
            .as_ref()
            .zip(self.title_branding.edition.as_ref())
            .filter(|_| self.ui.screen == Screen::Title);
        let hide_splash = self.ui.settings.vanilla.hide_splash_texts;
        let key = if banner.is_some() {
            self.ui_draw_list
                .commands
                .retain(|c| !is_builtin_title_text(c));
            TitleBrandingFrame::Visible {
                viewport,
                gui_scale,
                font_revision,
                splash_millis: if hide_splash {
                    0
                } else {
                    (splash_millis % 1000) as u32
                },
                hide_splash,
            }
        } else {
            TitleBrandingFrame::Hidden
        };
        if active.title_branding_frame == Some(key) {
            return;
        }
        active.title_branding_frame = Some(key);

        if banner.is_some() {
            let layout = crate::title_branding::title_brand_layout(w, h, gui_scale);
            let splash_mesh = if hide_splash {
                None
            } else {
                let splash = self.title_branding.select_splash(self.splash_seed);
                // `SplashRenderer.render` (`fjq.a`) draws
                // `drawCenteredString(font, splash, 0, -8, 0xFFFF00)` inside its
                // translate/rotate/scale pose: author the glyphs around the pose
                // origin at the GUI scale, then bake the pose into the vertices.
                let text_px = text_width(splash, 1);
                let mut splash_list = UiDrawList::new();
                splash_list.text_shadowed_str(
                    -((text_px / 2) as i32 * gui_scale as i32),
                    crate::title_branding::SPLASH_TEXT_Y_OFFSET * gui_scale as i32,
                    gui_scale,
                    UiColor::rgb(255, 255, 0),
                    splash,
                );
                let mut mesh = tessellate_draw_list(w, h, &splash_list);
                let transform = crate::title_branding::splash_transform(
                    [layout.splash_anchor_x as f32, layout.splash_y as f32],
                    text_px,
                    splash_millis,
                );
                for vertex in &mut mesh.vertices {
                    vertex.position = transform.apply(vertex.position);
                }
                Some(mesh)
            };
            active.renderer.update_title_branding(
                Some(layout.logo_rect),
                Some(layout.edition_rect),
                splash_mesh.as_ref(),
            );
        } else {
            active.renderer.update_title_branding(None, None, None);
        }
    }
}
