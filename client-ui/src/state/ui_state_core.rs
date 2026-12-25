// SPDX-License-Identifier: LGPL-3.0-or-later
//! Settings session, i18n, navigation, and menu scroll arithmetic.

use super::hud::{invite_code_display, ModSyncPromptState, StartupTimeline};
use super::input::UiAction;
use super::language::{tr, LanguageSetting, UiLang};
use super::screens::{
    format_vanilla_translation, normalize_locale_code, AvailableLocale, CommandBlockState,
    DisconnectedScreenState, JigsawBlockState, JigsawField, StructureBlockState, STATS_FOOTER_H,
    STATS_HEADER_H, STATS_ROW_H,
};
use super::settings_session::{
    SettingKey, SettingsSnapshot, UiSettings, SETTINGS_SESSION_UNDO_CAP,
};
use super::tabs::{KeyBindsView, Screen, SettingsLayoutMode, SettingsTab, VanillaPage};
use super::ui_state::{
    opt_row_bottom, opt_sub_row_bottom, UiState, AUDIO_VOICE_PAIR_ROW, AUDIO_VOICE_SWITCH_ROW,
    OPT_FIRST_ROW_Y, OPT_FOOTER_H, OPT_LANG_FOOTER_H, OPT_LANG_ROW_H, OPT_LINE_H, OPT_ROW_H,
    OPT_ROW_INSET, OPT_ROW_LINE_DY, OPT_ROW_PITCH, OPT_SUB_FIRST_ROW_Y,
};
use super::widget::{
    HitRegion, UiModal, WidgetId, CRASH_PREVIEW_MAX_BYTES, CREATE_BLOCK_H, CREATE_FOOTER_GAP,
    CREATE_TOP_MIN, CREATE_TOP_MIN_WITH_WORLDS,
};
use crate::layout;
use megu_core::crash_report::CrashContext;
use megu_core::i18n::{BuiltinLocale, UiTextKey, ALL_BUILTIN_LOCALES};
use std::collections::HashMap;

impl UiState {
    pub fn set_translations(&mut self, map: HashMap<String, String>) {
        self.translations = map;
    }

    /// Replace the selectable language list (e.g. with all 145 Vanilla 1.21.1
    /// languages discovered from `pack.mcmeta`). Ignores empty lists so the
    /// built-in fallback never disappears.
    pub fn set_available_locales(&mut self, locales: Vec<AvailableLocale>) {
        if !locales.is_empty() {
            self.available_locales = locales;
        }
    }

    pub fn translate<'a>(&'a self, key: &str, fallback: &'a str) -> &'a str {
        self.translations
            .get(key)
            .map(String::as_str)
            .unwrap_or(fallback)
    }

    /// Translate `key` (falling back to `fallback`) and substitute Vanilla
    /// `%s` / `%1$s` / `%%` placeholders.
    pub fn translate_fmt(&self, key: &str, fallback: &str, args: &[&str]) -> String {
        let pattern = self.translate(key, fallback);
        format_vanilla_translation(pattern, args)
    }

    /// Active Vanilla locale code (all 145 `pack.mcmeta` languages supported).
    pub fn active_locale_code(&self) -> &str {
        self.settings.active_locale_code()
    }

    pub fn new() -> Self {
        Self::default()
    }

    /// Effective GUI scale for `height` px tall output (`1..=4`), resolved
    /// through the canonical vanilla port
    /// [`megu_core::ui_contract::compute_gui_scale`]. Once `render` runs the
    /// live output width comes from `render_w`; before any render the width
    /// is unconstrained so pre-render callers keep a height-only answer.
    pub fn effective_scale(&self, height: u32) -> u32 {
        megu_core::ui_contract::compute_gui_scale(
            if self.render_w == 0 {
                u32::MAX
            } else {
                self.render_w
            },
            height.max(1),
            u32::from(self.ui_scale),
        )
    }

    /// Resolved display language. Backward compatible with the legacy
    /// [`LanguageSetting`]: `Japanese` renders `Ja` exactly as before,
    /// and a directly selected `ja_jp` locale does too.
    pub fn lang(&self) -> UiLang {
        if let Some(code) = self.settings.locale_code.as_deref() {
            if code == "ja_jp" {
                return UiLang::Ja;
            }
            if code != "en_us" {
                return UiLang::En;
            }
        }
        if self.settings.locale == BuiltinLocale::JaJp
            || self.settings.language == LanguageSetting::Japanese
        {
            UiLang::Ja
        } else {
            UiLang::En
        }
    }

    /// Select any Vanilla locale code (including all 145 `pack.mcmeta`
    /// languages), keeping `settings.locale`, `settings.language`, and any
    /// loaded `i18n_catalog` synchronized.
    pub fn set_locale_code(&mut self, code: &str) {
        let Some(norm) = normalize_locale_code(code) else {
            return;
        };
        self.settings.locale_code = Some(norm.clone());
        if let Some(locale) = megu_core::i18n::parse_locale_code(&norm) {
            self.settings.locale = locale;
            self.settings.language = match locale {
                BuiltinLocale::EnUs => LanguageSetting::English,
                BuiltinLocale::JaJp => LanguageSetting::Japanese,
                _ => LanguageSetting::Auto,
            };
        } else {
            self.settings.locale = BuiltinLocale::EnUs;
            self.settings.language = LanguageSetting::Auto;
        }
        if let Some(catalog) = &mut self.i18n_catalog {
            let _ = catalog.set_locale(&norm);
        }
    }

    /// Select one of the 16 built-in locales directly, keeping the
    /// legacy [`LanguageSetting`] and any external pack in sync.
    pub fn set_locale(&mut self, locale: BuiltinLocale) {
        self.settings.locale = locale;
        self.settings.locale_code = Some(locale.code().to_owned());
        self.settings.language = match locale {
            BuiltinLocale::EnUs => LanguageSetting::English,
            BuiltinLocale::JaJp => LanguageSetting::Japanese,
            _ => LanguageSetting::Auto,
        };
        if let Some(catalog) = &mut self.i18n_catalog {
            // Built-in codes always parse; keep the catalog consistent.
            let _ = catalog.set_locale(locale.code());
        }
    }

    /// Mirror the selected locale into `recipe_browser.active_locale`.
    ///
    /// `active_locale_code` is already the lowercase `xx_yy` form the
    /// browser keys its localization tables by, so the render path needs
    /// neither `to_ascii_lowercase` nor a fresh `String` every frame: a
    /// steady frame compares only, and a real locale change rewrites the
    /// existing buffer in place.
    pub(super) fn sync_recipe_browser_locale(&mut self) {
        let code = self.settings.active_locale_code();
        if self.recipe_browser.active_locale.as_str() == code {
            return;
        }
        let code = code.to_owned();
        let active = &mut self.recipe_browser.active_locale;
        active.clear();
        active.push_str(&code);
    }

    /// Detect the OS locale and apply it as the player's language
    /// preference. The coarse En/Ja projection resolves through
    /// [`crate::qol_helpers::detect_system_language_from_env`]
    /// (`LC_ALL`/`LC_MESSAGES`/`LANG`/`LANGUAGE`, including
    /// Windows-style names like `Japanese_Japan.932` that the core
    /// catalog parser cannot read), while the full 16-locale `locale`
    /// field resolves through `megu_core::i18n`. Reports `Auto` in the
    /// legacy field because the choice was automatic.
    pub fn detect_and_apply_os_locale(&mut self) {
        let mut detected = megu_core::i18n::detect_os_locale();
        // A Japanese system language always wins `ja_jp` — the QoL
        // parser accepts Windows-style names (`Japanese_Japan.932`,
        // bare `japanese`) the stricter catalog parser falls back on.
        if detected != BuiltinLocale::JaJp
            && crate::qol_helpers::detect_system_language_from_env() == UiLang::Ja
        {
            detected = BuiltinLocale::JaJp;
        }
        self.set_locale(detected);
        self.settings.language = LanguageSetting::Auto;
    }

    /// The Language-tab label for the current selection: `"Auto"` while
    /// the auto default holds, otherwise the locale's native autonym.
    pub fn language_display_name(&self) -> String {
        if self.settings.language == LanguageSetting::Auto
            && self.settings.locale == BuiltinLocale::EnUs
            && self.settings.locale_code.is_none()
        {
            tr(self.lang(), "Auto", "自動").to_string()
        } else {
            let code = self.active_locale_code();
            self.available_locales
                .iter()
                .find(|entry| entry.code == code)
                .map(|entry| entry.display_name.clone())
                .unwrap_or_else(|| self.settings.locale.native_name().to_string())
        }
    }

    /// Cycle the language selection: `Auto → English → Japanese →`
    /// every remaining built-in locale in catalog order `→ Auto`.
    /// `dir` steps backward when negative. The legacy
    /// [`LanguageSetting`] stays a faithful projection of the cycle,
    /// so `Auto → English → Japanese → Auto` still takes three clicks.
    pub(super) fn cycle_language(&mut self, dir: i32) {
        // Step 0 is the Auto stop; steps 1..=16 index ALL_BUILTIN_LOCALES.
        let step: i32 = match (
            self.settings.language,
            self.settings.locale,
            self.settings.locale_code.as_deref(),
        ) {
            (LanguageSetting::Auto, BuiltinLocale::EnUs, None) => 0,
            (_, locale, _) => {
                1 + ALL_BUILTIN_LOCALES
                    .iter()
                    .position(|&l| l == locale)
                    .unwrap_or(0) as i32
            }
        };
        let next = (step + dir).rem_euclid(1 + ALL_BUILTIN_LOCALES.len() as i32);
        if next == 0 {
            self.settings.language = LanguageSetting::Auto;
            self.settings.locale = BuiltinLocale::EnUs;
            self.settings.locale_code = None;
            if let Some(catalog) = &mut self.i18n_catalog {
                let _ = catalog.set_locale("en_us");
            }
        } else {
            self.set_locale(ALL_BUILTIN_LOCALES[(next - 1) as usize]);
        }
    }

    /// Resolve built-in UI text for the active locale, layered under
    /// any externally loaded Minecraft `.json` language pack.
    pub fn ui_text(&self, key: UiTextKey) -> &str {
        match &self.i18n_catalog {
            Some(catalog) => catalog.resolve_key(key),
            None => key.builtin_text(self.settings.locale),
        }
    }

    // -- settings session transaction ----------------------------------

    /// `true` when `key`'s setting differs from the session-open
    /// snapshot — the `●` dirty indicator shown beside the widget.
    pub fn is_setting_dirty(&self, key: SettingKey) -> bool {
        !self.settings_tx.field_equal(&self.settings, key)
    }

    /// `true` when anything in the session differs from the snapshot.
    pub fn is_session_dirty(&self) -> bool {
        self.settings != self.settings_tx.opened_snapshot
    }

    /// The [`Screen::Settings`] chrome to paint this frame.
    pub fn settings_layout_mode(&self) -> SettingsLayoutMode {
        self.settings_layout
    }

    /// Inputs for the vanilla `GameRenderer.processBlurEffect` decision,
    /// as `(menu_screen_open, menu_background_blurriness)`:
    ///
    /// * `menu_screen_open` mirrors vanilla's per-screen
    ///   `Screen.renderBackground` → `applyBlur` gate: every menu screen
    ///   blurs behind its background except [`Screen::Title`] (the
    ///   panorama paints directly, no `renderBackground` blur), the
    ///   in-game HUD (no `Screen` owns the frame at all) and
    ///   [`Screen::Death`] (a flat gradient, like vanilla
    ///   `DeathScreen`). An open modal always counts — its own
    ///   `renderBackground` applies the blur even over the HUD.
    /// * the second element is the raw
    ///   [`VideoSettings::menu_background_blurriness`] option (`0..=10`);
    ///   the GPU side multiplies by zero-check / adapter scaling inside
    ///   `client_gpu::menu_blur`.
    ///
    /// `window.rs`/`renderer.rs` poll this once per frame and drive the
    /// `MenuBlur` pass set identically to vanilla.
    pub fn menu_blur_state(&self) -> (bool, u32) {
        let menu_open = self.modal.is_some()
            || !matches!(
                self.screen,
                Screen::Title | Screen::InGameHud | Screen::Death
            );
        (menu_open, self.settings.video.menu_background_blurriness)
    }

    /// Begin (or restart) a settings session: snapshot the current
    /// settings and clear the bounded undo/redo history.
    pub(super) fn begin_settings_session(&mut self) {
        self.settings_tx.opened_snapshot = self.settings.clone();
        self.settings_tx.undo_stack.clear();
        self.settings_tx.redo_stack.clear();
    }

    /// Record `prior` on the bounded undo stack and clear redo — every
    /// committed settings edit routes here.
    pub(super) fn push_settings_undo(&mut self, prior: SettingsSnapshot) {
        let tx = &mut self.settings_tx;
        if tx.undo_stack.len() >= SETTINGS_SESSION_UNDO_CAP {
            tx.undo_stack.remove(0);
        }
        tx.undo_stack.push(prior);
        tx.redo_stack.clear();
    }

    /// Commit an externally driven settings edit through the same undo/redo
    /// history and change notification as the built-in settings widgets.
    pub fn edit_settings(&mut self, edit: impl FnOnce(&mut UiSettings)) -> Vec<UiAction> {
        let prior = self.settings.clone();
        edit(&mut self.settings);
        if self.settings == prior {
            return Vec::new();
        }
        self.push_settings_undo(prior);
        vec![UiAction::SettingsChanged]
    }

    /// Restore ONLY `key`'s setting to the session-open snapshot,
    /// pushing the prior full state onto the undo stack first.
    pub fn revert_single_setting(&mut self, key: SettingKey) -> Vec<UiAction> {
        if !self.is_setting_dirty(key) {
            return Vec::new();
        }
        let prior = self.settings.clone();
        self.settings_tx.restore_field(&mut self.settings, key);
        self.push_settings_undo(prior);
        vec![UiAction::SettingsChanged]
    }

    /// `Ctrl+Z` / Undo: pop one prior state (also reachable via the
    /// settings toolbar button).
    pub fn undo_settings(&mut self) -> Vec<UiAction> {
        match self.settings_tx.undo_stack.pop() {
            Some(prev) => {
                let current = std::mem::replace(&mut self.settings, prev);
                self.settings_tx.redo_stack.push(current);
                vec![UiAction::SettingsChanged]
            }
            None => Vec::new(),
        }
    }

    /// `Ctrl+Y` / Redo: re-apply the last undone state.
    pub fn redo_settings(&mut self) -> Vec<UiAction> {
        match self.settings_tx.redo_stack.pop() {
            Some(next) => {
                let current = std::mem::replace(&mut self.settings, next);
                self.settings_tx.undo_stack.push(current);
                vec![UiAction::SettingsChanged]
            }
            None => Vec::new(),
        }
    }

    /// Restore the whole session-open snapshot; the discarded state is
    /// itself one Undo away.
    pub fn discard_settings_session(&mut self) -> Vec<UiAction> {
        if self.settings == self.settings_tx.opened_snapshot {
            return Vec::new();
        }
        let prior = std::mem::replace(&mut self.settings, self.settings_tx.opened_snapshot.clone());
        self.push_settings_undo(prior);
        vec![UiAction::SettingsChanged]
    }

    /// Open the [`UiModal::ConfirmResetDefaults`] gate — never resets on
    /// one accidental click.
    pub fn request_reset_defaults(&mut self) -> Vec<UiAction> {
        self.modal = Some(UiModal::ConfirmResetDefaults);
        Vec::new()
    }

    /// `true` only when the recorded boot took at least 250 ms — fast
    /// boots go straight to Title with zero splash wait.
    pub fn should_show_live_loading_overlay(&self) -> bool {
        self.startup_timeline
            .as_ref()
            .is_some_and(StartupTimeline::should_show_live_overlay)
    }

    /// Lay out the current screen, cache the hit regions, and return the
    /// draw list for this frame.
    pub fn render(&mut self, width: u32, height: u32) -> crate::draw::UiDrawList {
        let mut list = crate::draw::UiDrawList::new();
        self.render_into(width, height, &mut list);
        list
    }

    /// Queue a toast for the top-right stack — a no-op while
    /// `settings.qol.toast_notifications` is off, so hosts can report
    /// events unconditionally.
    pub fn push_toast(&mut self, kind: crate::qol_helpers::ToastKind, title: &str, body: &str) {
        if self.settings.qol.toast_notifications {
            self.toasts.push(kind, title, body);
        }
    }

    /// Record `lines` newly arrived chat lines under the scroll-lock
    /// contract: locked readers keep their place (the unread badge ticks
    /// up), bottom-pinned readers are untouched.
    ///
    /// The host calls this only while
    /// [`QolSettings::chat_scroll_lock`] is on; the gate is repeated here so
    /// an unconfigured host can never unpin a vanilla chat view — with the
    /// flag off a vanilla client always shows the newest line.
    pub fn on_chat_message(&mut self, lines: usize) {
        if !self.settings.qol.chat_scroll_lock {
            return;
        }
        for _ in 0..lines {
            self.chat_scroll.on_new_message();
        }
    }

    /// Buffer-reusing [`render`](Self::render): `out` is cleared and
    /// refilled (its `Text` payload buffers are recycled, so steady-state
    /// frames emit no text allocations), and `self.hit_regions` is rebuilt
    /// in place keeping its capacity.
    pub fn render_into(&mut self, width: u32, height: u32, out: &mut crate::draw::UiDrawList) {
        self.render_into_with_gui_atlas(width, height, out, None);
    }

    /// Buffer-reusing render with the host GUI atlas threaded into HUD
    /// sprite binding. Passing `None` is identical to [`Self::render_into`].
    pub fn render_into_with_gui_atlas(
        &mut self,
        width: u32,
        height: u32,
        out: &mut crate::draw::UiDrawList,
        gui_atlas: Option<&crate::draw::GuiSpriteAtlas>,
    ) {
        self.render_w = width;
        self.render_h = height;
        // One rendered frame advances the death screen's anti-misclick
        // countdown, so a host that only renders (and never ticks) still
        // unlocks the buttons after twenty frames.
        self.tick_death();
        // The embedded screens own their own language/scale mirrors so
        // they can also run standalone; when routed through `UiState`
        // this state is the source of truth.
        let lang = self.lang();
        self.mod_manager.lang = lang;
        self.mod_manager.ui_scale = self.ui_scale;
        self.settings.plamo_auto_translation_pack = self.mod_manager.plamo_panel.auto_pack_enabled;
        self.mod_manager.sync_builtin_modules(
            self.settings.qol.recipe_overlay_enabled,
            self.settings.inventory_drag_controls,
            self.settings.qol.compact_debug_hud.enabled,
            self.settings.qol.quick_stack_nearby && self.settings.qol.auto_replenish,
            self.mod_manager.plamo_panel.auto_pack_enabled,
            self.settings.qol.seamless_portals,
        );
        self.recipe_browser.lang = lang;
        self.recipe_browser.ui_scale = self.ui_scale;
        self.sync_recipe_browser_locale();
        self.resource_packs.ui_scale = self.ui_scale;
        let mut regions = std::mem::take(&mut self.hit_regions);
        layout::layout_screen_into_with_gui_atlas(
            self,
            width,
            height,
            out,
            &mut regions,
            gui_atlas,
        );
        if self.screen == Screen::InGameHud {
            layout::layout_subtitle_hud(self, &self.hud.subtitle_hud, width, height, out);
            layout::layout_scoreboard_sidebar(self, width, height, out);
            layout::layout_title_overlay(self, width, height, out);
            layout::layout_looking_at(self, width, height, out);
            layout::layout_debug_overlay(self, width, height, out);
        }
        // The sign-edit session composites over whatever screen is up —
        // the server owns its open/close lifecycle, not the nav stack.
        if let Some(done_rect) = layout::layout_sign_editor_region(self, width, height, out) {
            regions.push(HitRegion::new(WidgetId::SignEditorDone, done_rect));
        }
        // The claim-map overlay composites over everything else too —
        // the host owns its open/close lifecycle (map keybind, sync loss).
        if let Some(claims) = &self.claims_ui {
            let (list, _regions) = claims.render(width, height);
            out.commands.extend(list.commands);
        }
        if let Some(overlay) = &self.bed_sleep_overlay {
            overlay.render(width, height, out);
        }
        if let Some(editor) = &self.book_editor {
            editor.render(width, height, out);
        }
        if let Some(credits) = &self.end_credits {
            credits.render(width, height, out);
        }
        layout::layout_toast_stack(self, width, height, out);
        self.hit_regions = regions;
        if let Some(i) = self.focus_index {
            if i >= self.hit_regions.len() {
                self.focus_index = None;
            }
        }
    }

    /// Push `screen` and navigate to it.
    pub fn navigate(&mut self, screen: Screen) {
        // Entering Settings from outside snapshots the session so dirty
        // tracking, per-item revert, and Discard measure from this entry,
        // and always lands on the vanilla options grid root — every
        // vanilla Settings button opens `OptionsScreen`, never a deep page.
        if matches!(screen, Screen::Settings(_)) && !matches!(self.screen, Screen::Settings(_)) {
            self.begin_settings_session();
            self.settings_layout = SettingsLayoutMode::VanillaOptionsGrid;
        }
        if self.screen != screen {
            self.nav_stack.push(self.screen);
        }
        self.screen = screen;
        self.modal = None;
        self.focus_index = None;
    }

    /// Pop the nav stack; lands on Title when empty.
    pub fn back(&mut self) {
        self.screen = self.nav_stack.pop().unwrap_or(Screen::Title);
        self.modal = None;
        self.focus_index = None;
    }

    /// Abandon the stack and land on Title.
    pub fn go_title(&mut self) {
        self.nav_stack.clear();
        self.screen = Screen::Title;
        self.modal = None;
        self.focus_index = None;
    }

    /// Load a crash onto the recovery screen and navigate to it.
    pub fn show_crash(&mut self, ctx: CrashContext) {
        self.crash = Some(ctx);
        self.crash_sent = false;
        self.navigate(Screen::CrashRecovery);
    }

    /// Put the death screen up with `state`: the nav stack is dropped
    /// because death is a leaf the host alone resolves (vanilla's
    /// `DeathScreen` has no back path), and `Escape` stays inert.
    pub fn show_death(&mut self, state: crate::death_screen::DeathScreenState) {
        self.death = state;
        self.death_delay = crate::death_screen::DeathEnableDelay::new();
        self.nav_stack.clear();
        self.screen = Screen::Death;
        self.modal = None;
        self.focus_index = None;
    }

    /// Refresh the displayed death data while [`Screen::Death`] is up
    /// (e.g. the server-side cooldown ticked or the cause packet landed
    /// a frame after `set_health(0)` did).
    pub fn update_death(&mut self, state: crate::death_screen::DeathScreenState) {
        self.death = state;
    }

    /// Advance the death screen one client tick: arms the local
    /// anti-misclick delay twenty ticks after [`show_death`](Self::show_death)
    /// put the screen up. A no-op on every other screen.
    pub fn tick_death(&mut self) {
        if self.screen == Screen::Death {
            self.death_delay.tick();
        }
    }

    /// Whether the death screen is past the local anti-misclick delay —
    /// vanilla's `delayTicker >= 20` gate on `respawnButton`.
    pub fn death_buttons_enabled(&self) -> bool {
        self.death_delay.enabled()
    }

    /// Put the disconnected screen up with `state`: like death, the nav
    /// stack is dropped because the connection is already gone — only
    /// the back button (or Escape, landing on Title) leaves the screen.
    pub fn show_disconnected(&mut self, state: DisconnectedScreenState) {
        self.disconnected = state;
        self.nav_stack.clear();
        self.screen = Screen::Disconnected;
        self.modal = None;
        self.focus_index = None;
    }

    /// Open [`Screen::CommandBlock`] prefilled with `state`.
    pub fn open_command_block(&mut self, mut state: CommandBlockState) {
        self.unfocus_fields();
        state.command_focused = true;
        self.command_block = state;
        self.navigate(Screen::CommandBlock);
    }

    /// Open [`Screen::StructureBlock`] prefilled with `state`.
    pub fn open_structure_block(&mut self, mut state: StructureBlockState) {
        self.unfocus_fields();
        state.name_focused = true;
        state.seed_focused = false;
        self.structure_block = state;
        self.navigate(Screen::StructureBlock);
    }

    /// Open [`Screen::JigsawBlock`] prefilled with `state`.
    pub fn open_jigsaw_block(&mut self, mut state: JigsawBlockState) {
        self.unfocus_fields();
        state.focused_field = Some(JigsawField::TargetPool);
        self.jigsaw_block = state;
        self.navigate(Screen::JigsawBlock);
    }

    /// Open [`Screen::Advancements`] on the active tab.
    pub fn open_advancements(&mut self) {
        self.unfocus_fields();
        self.navigate(Screen::Advancements);
    }

    /// Open [`Screen::Statistics`] (`StatsScreen`). The host fills
    /// [`UiState::statistics`] from the session's `award_stats` counters first;
    /// the screen keeps the previously active tab when it still has rows.
    pub fn open_statistics(&mut self) {
        self.unfocus_fields();
        self.navigate(Screen::Statistics);
    }

    /// Open the explicit mod mismatch recovery screen and discard stale navigation.
    pub fn open_mod_sync_prompt(&mut self, state: ModSyncPromptState) {
        self.mod_sync_prompt = state;
        self.nav_stack.clear();
        self.screen = Screen::ModSyncPrompt;
        self.modal = None;
        self.focus_index = None;
    }

    /// Clear the death state after the server's respawn/health recovery;
    /// lands back on [`Screen::InGameHud`] when the death screen was up.
    pub fn clear_death(&mut self) {
        self.death = crate::death_screen::DeathScreenState::default();
        if self.screen == Screen::Death {
            self.screen = Screen::InGameHud;
            self.focus_index = None;
        }
    }

    /// Open the integrated Mods & Packs screen — the Title
    /// `"Mods & Packs"` button, the Settings `"Mods"` button, or a host
    /// hotkey. Pushes the nav stack so Back returns to the caller's
    /// screen; `lang`/`ui_scale` are copied across immediately (and kept
    /// in sync on every later render).
    pub fn open_mod_manager(&mut self) -> Vec<UiAction> {
        self.mod_manager.lang = self.lang();
        self.mod_manager.ui_scale = self.ui_scale;
        self.navigate(Screen::ModManager);
        vec![UiAction::OpenScreen(Screen::ModManager)]
    }

    /// Open the integrated recipe & resource browser — the Pause
    /// `"Recipe Browser"` button or a host hotkey (`R`/`U` over an item
    /// is a host-side binding). Pushes the nav stack so Back returns to
    /// the caller's screen.
    pub fn open_recipe_browser(&mut self) -> Vec<UiAction> {
        self.recipe_browser.lang = self.lang();
        self.recipe_browser.ui_scale = self.ui_scale;
        self.sync_recipe_browser_locale();
        self.navigate(Screen::RecipeBrowser);
        vec![UiAction::OpenScreen(Screen::RecipeBrowser)]
    }

    /// Open the vanilla Resource Packs screen (`PackSelectionScreen`) — the
    /// settings grid's `Resource Packs...` cell or a host menu entry. The
    /// screen resolves `ui_scale` from this state on every
    /// [`render`](Self::render); the host owns the pack lists themselves.
    pub fn open_resource_packs(&mut self) -> Vec<UiAction> {
        self.resource_packs.ui_scale = self.ui_scale;
        self.resource_packs.hovered = None;
        self.navigate(Screen::ResourcePacks);
        vec![UiAction::OpenScreen(Screen::ResourcePacks)]
    }

    /// The 4 KiB redacted crash report preview shown on
    /// [`Screen::CrashRecovery`] (empty without an active crash).
    pub fn crash_preview(&self) -> String {
        let Some(ctx) = &self.crash else {
            return String::new();
        };
        let md = ctx.markdown_summary(); // already redacted
        let mut end = md.len().min(CRASH_PREVIEW_MAX_BYTES);
        while end > 0 && !md.is_char_boundary(end) {
            end -= 1;
        }
        md[..end].to_string()
    }

    /// The fingerprint of the active crash (`""` without one).
    pub fn crash_fingerprint(&self) -> String {
        self.crash
            .as_ref()
            .map(CrashContext::fingerprint)
            .unwrap_or_default()
    }

    /// Focused widget id, if any.
    pub fn focused(&self) -> Option<WidgetId> {
        self.focus_index
            .and_then(|i| self.hit_regions.get(i))
            .map(|r| r.id)
    }

    /// `true` while the FPS custom field owns typing.
    pub fn fps_field_active(&self) -> bool {
        self.fps_field_focused
    }

    /// Current contents of the FPS custom field.
    pub fn fps_field_text(&self) -> &str {
        &self.fps_field_text
    }

    /// `true` after a rejected custom FPS entry.
    pub fn fps_field_error(&self) -> bool {
        self.fps_field_error
    }

    /// `true` while the join-code field owns typing.
    pub fn join_field_active(&self) -> bool {
        self.join_field_focused
    }

    /// `true` while the Singleplayer world-name field owns typing.
    pub fn world_name_field_active(&self) -> bool {
        self.singleplayer.name_focused
    }

    /// `true` while the Singleplayer seed field owns typing.
    pub fn world_seed_field_active(&self) -> bool {
        self.singleplayer.seed_focused
    }

    /// `true` while the Multiplayer direct-connect field owns typing.
    pub fn server_address_field_active(&self) -> bool {
        self.multiplayer.address_focused
    }

    /// The displayed invite code text, or `"-"` when none is active.
    pub fn invite_display(&self) -> String {
        self.active_invite
            .map(invite_code_display)
            .unwrap_or_else(|| "-".to_string())
    }

    // -- input ---------------------------------------------------------

    /// Scroll the active menu screen by signed logical pixels. Positive
    /// values move downward. Hosts without a device-agnostic wheel event
    /// can call this directly from their native wheel input.
    pub fn scroll_menu(&mut self, delta: i32) {
        let scale = self.effective_scale(self.render_h.max(1));
        let logical_w = if self.render_w == 0 {
            320
        } else {
            (self.render_w / scale) as i32
        };
        let logical_h = if self.render_h == 0 {
            240
        } else {
            (self.render_h / scale) as i32
        };
        let limit = self.active_menu_scroll_limit(logical_w, logical_h) as i32;
        if self.screen == Screen::Statistics {
            // The statistics list scrolls by whole rows and keeps its offset
            // in `StatisticsState`, not in the shared menu scroll table.
            let rows = if delta == 0 {
                0
            } else {
                delta.signum() * (delta.abs() + STATS_ROW_H - 1) / STATS_ROW_H
            };
            self.statistics.scroll_by(rows, limit);
            return;
        }
        if let Some(slot) = self.active_menu_scroll_mut() {
            *slot = (*slot as i32 + delta).clamp(0, limit) as usize;
        }
    }

    /// Rows of the active statistics tab below the last fully visible row —
    /// the wheel clamp and the painter read the same viewport height.
    pub fn statistics_scroll_limit(&self, logical_h: i32) -> usize {
        let viewport = (logical_h - STATS_HEADER_H - STATS_FOOTER_H).max(STATS_ROW_H);
        let visible = (viewport / STATS_ROW_H).max(1) as usize;
        self.statistics
            .tab_rows(self.statistics.tab)
            .len()
            .saturating_sub(visible)
    }

    /// `(first row, one-past-last row)` of the active statistics tab that the
    /// list shows at `logical_h`, after [`statistics_scroll_limit`] clamping.
    pub fn statistics_visible_rows(&self, logical_h: i32) -> (usize, usize) {
        let viewport = (logical_h - STATS_HEADER_H - STATS_FOOTER_H).max(STATS_ROW_H);
        let visible = (viewport / STATS_ROW_H).max(1) as usize;
        let rows = self.statistics.tab_rows(self.statistics.tab).len();
        let first = (self.statistics.scroll.max(0) as usize).min(rows);
        (first, (first + visible).min(rows))
    }

    /// Logical viewport height the statistics list is painted at, so the pager
    /// keys and the painter clip the same rows.
    pub(super) fn statistics_logical_h(&self) -> i32 {
        if self.render_h == 0 {
            240
        } else {
            (self.render_h / self.effective_scale(self.render_h.max(1))) as i32
        }
    }

    pub(super) fn active_menu_scroll_mut(&mut self) -> Option<&mut usize> {
        // The vanilla options grid has no scrolling list — the wheel is
        // inert there instead of moving an invisible tab offset.
        if self.settings_layout == SettingsLayoutMode::VanillaOptionsGrid
            && matches!(self.screen, Screen::Settings(_))
        {
            return None;
        }
        match self.screen {
            Screen::Settings(tab) => Some(match tab {
                SettingsTab::Video => &mut self.menu_scroll.settings_video,
                SettingsTab::Audio => &mut self.menu_scroll.settings_audio,
                SettingsTab::Shaders => &mut self.menu_scroll.settings_shaders,
                SettingsTab::Qol => &mut self.menu_scroll.settings_qol,
                SettingsTab::FairPlay => &mut self.menu_scroll.settings_fairplay,
                SettingsTab::Language => &mut self.menu_scroll.settings_language,
                SettingsTab::Controls => &mut self.menu_scroll.settings_controls,
                SettingsTab::SkinCustomization => &mut self.menu_scroll.settings_skin_customization,
                SettingsTab::Online => &mut self.menu_scroll.settings_online,
                SettingsTab::ChatSettings => &mut self.menu_scroll.settings_chat,
                SettingsTab::AccessibilitySettings => &mut self.menu_scroll.settings_accessibility,
                SettingsTab::Telemetry => &mut self.menu_scroll.settings_telemetry,
            }),
            Screen::Singleplayer => {
                if self.singleplayer.create_expanded() {
                    Some(&mut self.menu_scroll.singleplayer_create)
                } else {
                    None
                }
            }
            Screen::Friends => Some(&mut self.menu_scroll.friends),
            _ => None,
        }
    }

    /// Conservative content-overflow limit for the active menu screen.
    /// Layout uses the same helper so input and hit regions agree.
    ///
    /// Every settings tab scrolls the vanilla `OptionsList` frame, so its
    /// limit is how far the last painted row overflows the footer band's
    /// top edge. Measuring from the painted row rather than a fixed guess
    /// keeps the wheel from both stranding the bottom row under the footer
    /// and scrolling into empty space.
    pub fn active_menu_scroll_limit(&self, logical_w: i32, logical_h: i32) -> usize {
        if self.settings_layout == SettingsLayoutMode::VanillaOptionsGrid
            && matches!(self.screen, Screen::Settings(_))
        {
            return 0;
        }
        if let Screen::Settings(tab) = self.screen {
            let footer_h = if self.settings_layout == SettingsLayoutMode::VanillaSubScreen
                && tab == SettingsTab::Language
            {
                OPT_LANG_FOOTER_H
            } else {
                OPT_FOOTER_H
            };
            let footer_top = logical_h - footer_h;
            return (self.settings_list_bottom(tab, logical_h) - footer_top).max(0) as usize;
        }
        match self.screen {
            Screen::Singleplayer if self.singleplayer.create_expanded() => {
                // Mirror layout.rs: the create block anchors above the footer
                // (`band_top - CREATE_FOOTER_GAP - CREATE_BLOCK_H`, minimum
                // y=`CREATE_TOP_MIN`) and is `CREATE_BLOCK_H` tall.
                let band_top = logical_h - 44;
                let min_top = if self.singleplayer.worlds.is_empty() {
                    CREATE_TOP_MIN
                } else {
                    CREATE_TOP_MIN_WITH_WORLDS
                };
                let anchor = (band_top - CREATE_FOOTER_GAP - CREATE_BLOCK_H).max(min_top);
                (anchor + CREATE_BLOCK_H - band_top).max(0) as usize
            }
            Screen::Friends => {
                let bottom = if logical_w < 360 { 438 } else { 292 };
                (bottom - (logical_h - 32)).max(0) as usize
            }
            Screen::Statistics => self.statistics_scroll_limit(logical_h),
            _ => 0,
        }
    }

    /// Unscrolled bottom edge of the last row `tab` paints.
    ///
    /// The row counters mirror the per-tab builders in `crate::layout`
    /// (`video_tab`, `audio_tab`, `shaders_tab`, `qol_tab`,
    /// `fairplay_tab`, `language_tab`, `controls_tab`); the row model
    /// belongs to layout, so both files move together. Control rows fill
    /// the full 20px cell, status/hint rows paint one 8px line 6px below
    /// their row top.
    ///
    /// A vanilla sub-screen paints the vanilla half of the same builder
    /// one button row higher (no tab strip) and stops before the Megu
    /// block, so it measures through [`Self::vanilla_sub_list_bottom`].
    pub(super) fn settings_list_bottom(&self, tab: SettingsTab, logical_h: i32) -> i32 {
        if self.settings_layout == SettingsLayoutMode::VanillaSubScreen {
            if let Some(page) = VanillaPage::of(tab) {
                return self.vanilla_sub_list_bottom(page);
            }
        }
        let line_row = OPT_ROW_LINE_DY + OPT_LINE_H;
        match tab {
            // Megu-only Video tab: rows 0..=6 controls, row 7 scope/error hint
            // (zero vanilla Minecraft video rows mixed in).
            SettingsTab::Video => opt_row_bottom(7, line_row),
            // Megu-only Audio tab: row 0 3D Audio, row 1 Limiter/Same-Sound,
            // row 2 hint, row 3 Proximity Voice, optional row 4 PTT/Mute pair.
            SettingsTab::Audio => {
                let voice_last_row = if self.settings.audio.proximity_voice_enabled {
                    AUDIO_VOICE_PAIR_ROW
                } else {
                    AUDIO_VOICE_SWITCH_ROW
                };
                opt_row_bottom(voice_last_row, OPT_ROW_H).max(opt_row_bottom(2, line_row))
            }
            // Current pack, optional profile line, Shaders + Open Options,
            // optional selection line, visual style, then the four live visual
            // toggles (all wide buttons).
            SettingsTab::Shaders => {
                let status = i32::from(!self.active_shaderpack_profile.is_empty())
                    + i32::from(self.shader_packs.selected().is_some());
                opt_row_bottom(7 + status, OPT_ROW_H)
            }
            // Below 400 logical px the tab tightens to an 18px/16px rhythm
            // so every toggle plus the Compact Debug HUD chip grid clears
            // the footer. Vanilla Subtitles & Accessibility rows live on their
            // own Vanilla sub-screens, never duplicated here.
            SettingsTab::Qol => {
                let compact = logical_h < 400;
                let (step, row_h) = if compact {
                    (18, 16)
                } else {
                    (OPT_ROW_PITCH, OPT_ROW_H)
                };
                let top = OPT_FIRST_ROW_Y - if compact { 2 } else { 0 };
                let last_qol = if self.settings.qol.compact_debug_hud.enabled {
                    13
                } else {
                    10
                };
                top + last_qol * step + row_h
            }
            // Eight opt-in rows, then the scope note under the last one.
            SettingsTab::FairPlay => opt_row_bottom(4, line_row),
            // Vanilla-only pages never appear in MeguTabbed; fallback bounds
            // remain safe for any programmatic state transition.
            SettingsTab::Language => {
                let locales = self.available_locales.len() as i32;
                let list_bottom = OPT_FIRST_ROW_Y + locales * OPT_LANG_ROW_H + OPT_ROW_INSET;
                list_bottom + OPT_ROW_INSET + OPT_ROW_PITCH + line_row
            }
            SettingsTab::SkinCustomization
            | SettingsTab::Online
            | SettingsTab::ChatSettings
            | SettingsTab::AccessibilitySettings
            | SettingsTab::Telemetry => opt_row_bottom(0, OPT_ROW_H),
            SettingsTab::Controls => {
                if self.keybinds_view == KeyBindsView::Binds {
                    opt_row_bottom(self.keybind_list_last_line(), OPT_ROW_H)
                } else if self.capturing_key_binding.is_some() {
                    opt_row_bottom(14, line_row)
                } else {
                    opt_row_bottom(13, OPT_ROW_H)
                }
            }
        }
    }

    /// Unscrolled bottom edge of the last row `page`'s vanilla 1.21.1
    /// sub-screen paints.
    ///
    /// Mirrors `crate::layout`'s vanilla halves: `VideoSettingsScreen`
    /// starts with 310px `Biome Blend` (row 0) and ends on
    /// `Menu Background Blur` (row 12), `SoundOptionsScreen` starts with
    /// 310px `Master Volume` (row 0), 9 category sliders (rows 1..=5),
    /// 310px `Device` (row 6), and `Show Subtitles` / `Directional Audio`
    /// (row 7), `ControlsScreen` keeps the inline key-bind grid, and
    /// `LanguageSelectScreen` carries the locale list plus its two font
    /// toggles above its 53px footer.
    pub(super) fn vanilla_sub_list_bottom(&self, page: VanillaPage) -> i32 {
        match page {
            // `VideoSettingsScreen`: row 0 wide Biome Blend + rows 1..=12 pairs.
            VanillaPage::Video => opt_sub_row_bottom(12, OPT_ROW_H),
            // `SoundOptionsScreen`: row 0 wide Master, rows 1..=5 pairs,
            // row 6 wide Device, row 7 Subtitles + Directional Audio.
            VanillaPage::Audio => opt_sub_row_bottom(7, OPT_ROW_H),
            // Same row model as the tabbed page minus the Megu block.
            VanillaPage::Controls => {
                if self.keybinds_view == KeyBindsView::Binds {
                    opt_sub_row_bottom(self.keybind_list_last_line(), OPT_ROW_H)
                } else if self.capturing_key_binding.is_some() {
                    opt_sub_row_bottom(14, OPT_ROW_LINE_DY + OPT_LINE_H)
                } else {
                    opt_sub_row_bottom(13, OPT_ROW_H)
                }
            }
            // `LanguageSelectScreen`'s 18px locale rows followed by the two
            // vanilla font toggles (`forceUnicodeFont`, `japaneseGlyphVariants`).
            VanillaPage::Language => {
                OPT_SUB_FIRST_ROW_Y
                    + self.available_locales.len() as i32 * OPT_LANG_ROW_H
                    + OPT_ROW_INSET
                    + OPT_ROW_H
            }
            // `fri` rows 0..=3 (7 parts + main hand, two per row) plus Megu's
            // Skin Model / Custom Skin row (row 4) and hint line (row 5).
            VanillaPage::SkinCustomization => opt_sub_row_bottom(5, OPT_ROW_H),
            // `frf` row 0 only.
            VanillaPage::Online => opt_sub_row_bottom(0, OPT_ROW_H),
            // `frb`'s 17 options fill rows 0..=8.
            VanillaPage::ChatSettings => opt_sub_row_bottom(8, OPT_ROW_H),
            // `fra`'s 25 options fill rows 0..=12; `forceUnicodeFont` and
            // `japaneseGlyphVariants` join them as a 13th row.
            VanillaPage::AccessibilitySettings => opt_sub_row_bottom(13, OPT_ROW_H),
            // `fsz` is a plain `Screen` (no `OptionsList`); its content is
            // short enough that the scroll limit stays zero.
            VanillaPage::Telemetry => OPT_SUB_FIRST_ROW_Y,
        }
    }

    /// `true` when `tab` owns a vanilla 1.21.1 sub-screen. Grid activation
    /// routes through this predicate and the scroll bounds above measure
    /// through it, so the painted surface and its scroll limit can never
    /// disagree.
    pub fn has_vanilla_sub_screen(&self, tab: SettingsTab) -> bool {
        VanillaPage::of(tab).is_some()
    }

    /// One non-redundant menu back transition. `UiAction::Back` remains
    /// in the returned action stream for embedders built against the
    /// original contract.
    pub(super) fn back_action(&mut self) -> Vec<UiAction> {
        self.back();
        vec![UiAction::Back]
    }
}
