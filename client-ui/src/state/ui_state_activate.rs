// SPDX-License-Identifier: LGPL-3.0-or-later
//! Widget activation: clicks and Enter land in one dispatch.

use super::hud::{invite_code_display, next_invite_code};
use super::input::UiAction;
use super::language::{tr, UiLang};
use super::screens::{
    JigsawField, MultiplayerSubView,
    SingleplayerDifficulty, SingleplayerGameMode, SingleplayerSubView,
    StructureBlockAction, StructureBlockMode,
};
use super::settings_qol::CrashReportMode;
use super::settings_video::{
    VideoPreset, FPS_CAP_STEPS, MAX_CHAT_HISTORY, MAX_VIEW_DISTANCE, MIN_CHAT_HISTORY,
    MIN_VIEW_DISTANCE,
};
use super::tabs::{KeyBindsView, Screen, SettingsLayoutMode, SettingsTab};
use super::ui_state::UiState;
use super::widget::{UiModal, WidgetId};
use crate::draw::UiRect;
use megu_core::i18n::BuiltinLocale;

impl UiState {
    pub(super) fn escape(&mut self) -> Vec<UiAction> {
        if self.modal.take().is_some() {
            return Vec::new(); // modal dismissed only
        }
        // The Key Binds list closes back to the Controls overview, exactly like
        // vanilla's `KeyBindsScreen.onClose`.
        if self.keybinds_view == KeyBindsView::Binds && matches!(self.screen, Screen::Settings(_)) {
            self.keybinds_view = KeyBindsView::Overview;
            self.capturing_keybind_id = None;
            self.focus_index = None;
            return Vec::new();
        }
        // A Settings child surface (a vanilla sub-screen or Megu's extras
        // screen) closes to the vanilla options grid, exactly like
        // vanilla's `OptionsSubScreen.onClose` returning to
        // `OptionsScreen` — it must not pop Settings itself.
        if self.screen == Screen::Singleplayer
            && self.singleplayer.sub_view != SingleplayerSubView::List
        {
            self.singleplayer.sub_view = SingleplayerSubView::List;
            self.unfocus_fields();
            self.focus_index = None;
            return Vec::new();
        }
        // `CreateWorldScreen.onClose` returns to the world list it was opened
        // from — never straight to the Title (the nav stack holds
        // `SelectWorldScreen` for exactly that hop).
        if self.screen == Screen::CreateWorld {
            self.unfocus_fields();
            self.focus_index = None;
            return self.back_action();
        }
        if self.screen == Screen::Multiplayer
            && self.multiplayer.sub_view != MultiplayerSubView::List
        {
            self.multiplayer.sub_view = MultiplayerSubView::List;
            self.multiplayer.status = None;
            self.unfocus_fields();
            self.focus_index = None;
            return Vec::new();
        }
        if matches!(self.screen, Screen::Settings(_))
            && self.settings_layout != SettingsLayoutMode::VanillaOptionsGrid
        {
            self.settings_layout = SettingsLayoutMode::VanillaOptionsGrid;
            self.focus_index = None;
            return Vec::new();
        }
        match self.screen {
            // Death is absorbing: vanilla's DeathScreen ignores Escape —
            // only the Respawn/Title buttons (or server recovery) leave it.
            Screen::Title | Screen::CrashRecovery | Screen::Death => Vec::new(),
            Screen::InGameHud => {
                self.navigate(Screen::Pause);
                vec![UiAction::OpenScreen(Screen::Pause)]
            }
            _ => self.back_action(),
        }
    }

    pub(super) fn focus_step(&mut self, dir: i32) {
        if self.hit_regions.is_empty() {
            self.focus_index = None;
            return;
        }
        let n = self.hit_regions.len() as i32;
        let i = self
            .focus_index
            .map(|i| (i as i32 + dir).rem_euclid(n))
            .unwrap_or(if dir >= 0 { 0 } else { n - 1 });
        self.focus_index = Some(i as usize);
        let wid = self.hit_regions[i as usize].id;
        if let Some(narr) = self.widget_narration(wid) {
            self.side_effects.narration.push(narr);
        }
    }

    pub(super) fn arrow_adjust(&mut self, dir: i32) -> Vec<UiAction> {
        match self.focused() {
            Some(id) if id.adjustable() => self.adjust(id, dir),
            Some(_) | None => {
                self.focus_step(dir);
                Vec::new()
            }
        }
    }

    pub(super) fn activate_focused(&mut self) -> Vec<UiAction> {
        let Some(i) = self.focus_index else {
            return Vec::new();
        };
        let Some(region) = self.hit_regions.get(i).copied() else {
            return Vec::new();
        };
        self.activate(region.id, region.rect.x, region.rect.y, region.rect)
    }

    /// `true` for the widgets painted as a continuous track — `Ctx::slider`
    /// and the `OptSlot` slider rows. A press anchors the pointer
    /// ([`UiState::pointer_capture`]) and every drag step goes through
    /// [`set_slider_track`](Self::set_slider_track), so a click and a drag that
    /// pass the same `x` can never produce different values.
    pub(super) fn is_slider_track(id: WidgetId) -> bool {
        match id {
            WidgetId::OptionsFov
            | WidgetId::VideoMenuBlur
            | WidgetId::VideoEntityDistanceScaling
            | WidgetId::VideoFpsSlider
            | WidgetId::VideoRamBudget
            | WidgetId::VideoBiomeBlendRadius
            | WidgetId::VideoGamma
            | WidgetId::VideoMipmapLevels
            | WidgetId::VideoScreenEffectScale
            | WidgetId::VideoSimulationDistance
            | WidgetId::VideoViewDistance
            | WidgetId::VideoFovEffectScale
            | WidgetId::VideoGlintSpeed
            | WidgetId::VideoGlintStrength
            | WidgetId::AudioMaster
            | WidgetId::AudioMusic
            | WidgetId::AudioRecord
            | WidgetId::AudioWeather
            | WidgetId::AudioBlocks
            | WidgetId::AudioHostile
            | WidgetId::AudioFriendly
            | WidgetId::AudioPlayers
            | WidgetId::AudioAmbient
            | WidgetId::AudioVoice
            | WidgetId::AudioMaxVolumeCap
            | WidgetId::ControlSensitivity
            | WidgetId::QolToolWarn
            | WidgetId::QolChatHistory
            | WidgetId::JigsawLevels => true,
            WidgetId::VanillaOpt(opt) => opt.is_slider(),
            _ => false,
        }
    }

    /// The single slider mapping: set the track's value from the pointer
    /// position `x` inside `rect`.
    ///
    /// The click path ([`activate`](Self::activate)) and the drag path
    /// (`UiInputEvent::MouseMove` while [`UiState::pointer_capture`] holds the
    /// track) both land here, so the two agree by construction. `rect` is the
    /// painted hit region, i.e. the same track the knob is drawn on.
    pub(super) fn set_slider_track(&mut self, id: WidgetId, x: i32, rect: UiRect) -> Vec<UiAction> {
        let scale = if self.render_h > 0 {
            self.effective_scale(self.render_h)
        } else {
            1
        };
        let frac = crate::vanilla_components::controls::slider_value_from_pointer(x, rect, scale);
        match id {
            WidgetId::AudioMaster
            | WidgetId::AudioMusic
            | WidgetId::AudioRecord
            | WidgetId::AudioWeather
            | WidgetId::AudioBlocks
            | WidgetId::AudioHostile
            | WidgetId::AudioFriendly
            | WidgetId::AudioPlayers
            | WidgetId::AudioAmbient
            | WidgetId::AudioVoice
            | WidgetId::AudioMaxVolumeCap => {
                let pct = (frac * 100.0).round().clamp(0.0, 100.0) as u8;
                self.edit_settings(|s| match id {
                    WidgetId::AudioMaster => s.audio.master = pct,
                    WidgetId::AudioMusic => s.audio.music = pct,
                    WidgetId::AudioRecord => s.audio.record = pct,
                    WidgetId::AudioWeather => s.audio.weather = pct,
                    WidgetId::AudioBlocks => s.audio.blocks = pct,
                    WidgetId::AudioHostile => s.audio.hostile = pct,
                    WidgetId::AudioFriendly => s.audio.friendly = pct,
                    WidgetId::AudioPlayers => s.audio.players = pct,
                    WidgetId::AudioAmbient => s.audio.ambient = pct,
                    WidgetId::AudioVoice => s.audio.voice = pct,
                    WidgetId::AudioMaxVolumeCap => s.audio.max_volume_cap = pct,
                    _ => {}
                })
            }
            WidgetId::OptionsFov => {
                // Vanilla `fov` slider: `Mth.lerp(frac, 30, 110)`.
                let deg = (30.0 + frac * 80.0).round() as u16;
                self.edit_settings(|s| s.set_fov_deg(deg))
            }
            WidgetId::VideoMenuBlur => self.edit_settings(|s| {
                s.video.set_menu_blur_frac(frac);
                s.video.preset = VideoPreset::Custom;
            }),
            WidgetId::VideoEntityDistanceScaling => {
                // Vanilla `entityDistanceScaling` (`doubleRange(0.5, 5.0)` in
                // 0.25 stops = 50%..=500% in 25% steps).
                let stops = (frac * 18.0).round() as i32;
                let next = (0.5 + f64::from(stops) * 0.25).clamp(0.5, 5.0);
                self.edit_settings(|s| s.vanilla.entity_distance_scaling = next)
            }
            WidgetId::VideoFpsSlider => {
                // Nearest slider stop on the painted track.
                let idx = ((frac * (FPS_CAP_STEPS.len() - 1) as f32).round() as usize)
                    .min(FPS_CAP_STEPS.len() - 1);
                self.set_fps_step(idx)
            }
            WidgetId::VideoRamBudget => self.edit_settings(|s| {
                // 512-MiB stop grid (0 = Auto).
                s.video.set_ram_budget_frac(frac);
                s.video.preset = VideoPreset::Custom;
            }),
            WidgetId::VideoBiomeBlendRadius => {
                // Painted as `radius / 7`.
                let (lo, hi) = crate::vanilla_options::BIOME_BLEND_RADIUS_RANGE;
                let radius = (frac * f32::from(hi)).round() as u8;
                self.edit_settings(|s| s.vanilla.biome_blend_radius = radius.clamp(lo, hi))
            }
            WidgetId::VideoViewDistance => {
                // Painted as `(view_distance - 2) / 30`.
                let distance = (2.0 + frac * 30.0).round() as u8;
                self.edit_settings(|s| {
                    s.video.view_distance = distance.clamp(MIN_VIEW_DISTANCE, MAX_VIEW_DISTANCE);
                    s.video.preset = VideoPreset::Custom;
                })
            }
            WidgetId::VideoSimulationDistance => {
                // Painted across the declared simulation-distance range.
                let (lo, hi) = crate::vanilla_options::SIMULATION_DISTANCE_RANGE;
                let distance = (f32::from(lo) + frac * f32::from(hi - lo)).round() as u8;
                self.edit_settings(|s| s.vanilla.simulation_distance = distance.clamp(lo, hi))
            }
            WidgetId::VideoMipmapLevels => {
                // Painted as `mipmap_levels / 4`.
                let (lo, hi) = crate::vanilla_options::MIPMAP_LEVELS_RANGE;
                let levels = (frac * f32::from(hi)).round() as u8;
                self.edit_settings(|s| s.vanilla.mipmap_levels = levels.clamp(lo, hi))
            }
            WidgetId::VideoGamma => {
                // Painted as `gamma_pct / 100`, so the track denotes
                // `0..=100`% and the knob always lands under the pointer. The
                // 50% floor belongs to `adjust_video`'s arrow step, not to the
                // track's domain.
                let pct = (frac * 100.0).round() as u16;
                self.edit_settings(|s| s.gamma_pct = pct)
            }
            WidgetId::VideoScreenEffectScale => {
                // Painted as the value itself (`0.0..=1.0`).
                self.edit_settings(|s| s.vanilla.screen_effect_scale = f64::from(frac))
            }
            WidgetId::VideoFovEffectScale => {
                self.edit_settings(|s| s.vanilla.fov_effect_scale = f64::from(frac))
            }
            WidgetId::VideoGlintSpeed => {
                self.edit_settings(|s| s.vanilla.glint_speed = f64::from(frac))
            }
            WidgetId::VideoGlintStrength => {
                self.edit_settings(|s| s.vanilla.glint_strength = f64::from(frac))
            }
            WidgetId::ControlSensitivity => {
                // The painted track spans the 10..=200 percent range; the
                // integrated `pct / 200` option owns the rest.
                let pct = (10.0 + frac * 190.0).round() as u16;
                self.edit_settings(|s| s.set_mouse_sensitivity_pct(pct))
            }
            WidgetId::QolToolWarn => {
                // Painted as `tool_warn_percent / 100`.
                let pct = (frac * 100.0).round() as u8;
                self.edit_settings(|s| s.qol.tool_warn_percent = pct)
            }
            WidgetId::QolChatHistory => {
                // Painted as `(lines - MIN) / (MAX - MIN)`.
                let span = (MAX_CHAT_HISTORY - MIN_CHAT_HISTORY) as f32;
                let lines = MIN_CHAT_HISTORY + (frac * span).round().max(0.0) as usize;
                self.edit_settings(|s| {
                    s.qol.chat_history_lines = lines.clamp(MIN_CHAT_HISTORY, MAX_CHAT_HISTORY)
                })
            }
            WidgetId::JigsawLevels => {
                // Painted as `levels / 20`.
                self.jigsaw_block.levels = (frac * 20.0).round().clamp(0.0, 20.0) as u8;
                Vec::new()
            }
            WidgetId::VanillaOpt(opt) => {
                let prior = self.settings.clone();
                if opt.apply_activation(&mut self.settings, Some(frac)) {
                    self.push_settings_undo(prior);
                    vec![UiAction::SettingsChanged]
                } else {
                    Vec::new()
                }
            }
            _ => Vec::new(),
        }
    }

    /// Continue a captured drag: re-apply the slider mapping (`x`) or scrollbar mapping (`y`).
    /// A capture whose track is no longer painted (the screen changed under
    /// the pointer) is dropped instead of dragging a widget that is gone.
    pub(super) fn drag_pointer(&mut self, id: WidgetId, x: i32, y: i32) -> Vec<UiAction> {
        let Some(rect) = self
            .hit_regions
            .iter()
            .find(|region| region.id == id)
            .map(|region| region.rect)
        else {
            if Self::is_slider_track(id) || id == WidgetId::SettingsScrollbar {
                self.pointer_capture = None;
            }
            return Vec::new();
        };
        if id == WidgetId::SettingsScrollbar {
            self.set_scrollbar_from_pointer(y, rect);
            return Vec::new();
        }
        self.set_slider_track(id, x, rect)
    }

    pub(super) fn set_scrollbar_from_pointer(&mut self, y: i32, track_rect: UiRect) {
        let scale = if self.render_h > 0 {
            self.effective_scale(self.render_h)
        } else {
            1
        };
        let lw = if self.render_w > 0 {
            (self.render_w / scale.max(1)) as i32
        } else {
            640
        };
        let lh = if self.render_h > 0 {
            (self.render_h / scale.max(1)) as i32
        } else {
            360
        };
        let max_scroll = self.active_menu_scroll_limit(lw, lh) as i32;
        let next = crate::vanilla_components::controls::scrollbar_scroll_from_pointer(
            y,
            track_rect,
            max_scroll,
            scale,
        );
        if let Some(slot) = self.active_menu_scroll_mut() {
            *slot = next;
        }
    }

    /// Navigate to `screen` and report the transition as an action —
    /// the dominant activate pattern.
    pub(super) fn open_screen(&mut self, screen: Screen) -> Vec<UiAction> {
        self.navigate(screen);
        vec![UiAction::OpenScreen(screen)]
    }

    /// Vanilla `Create New World` on `SelectWorldScreen`: push the separate
    /// [`Screen::CreateWorld`] with a fresh form (the jar's
    /// `selectWorld.newWorld` default name and a blank seed), never a
    /// leftover from the previous world.
    pub(super) fn open_create_world(&mut self) -> Vec<UiAction> {
        let default_name = self
            .translate("selectWorld.newWorld", "New World")
            .to_string();
        self.singleplayer.new_name = default_name;
        self.singleplayer.seed_text.clear();
        self.title_status = None;
        self.unfocus_fields();
        self.open_screen(Screen::CreateWorld)
    }

    /// Vanilla `AddServerScreen`'s add callback. The address parser and the
    /// [`UiAction::SaveServer`] builder stay with `try_add_server`, so the form
    /// only contributes the display name — and a nameless row keeps the
    /// endpoint as its name, exactly like vanilla's own screen.
    pub(super) fn commit_add_server(&mut self) -> Vec<UiAction> {
        let typed_name = self.multiplayer.edit_name_text.trim().to_string();
        self.multiplayer.address_text = self.multiplayer.edit_address_text.clone();
        let mut actions = self.try_add_server();
        self.multiplayer.address_text.clear();
        let Some(UiAction::SaveServer { name, .. }) = actions.first_mut() else {
            // `try_add_server` refused the endpoint and raised its status.
            return Vec::new();
        };
        if !typed_name.is_empty() {
            *name = typed_name;
        }
        self.multiplayer.edit_name_text.clear();
        self.multiplayer.edit_address_text.clear();
        self.multiplayer.sub_view = MultiplayerSubView::List;
        self.unfocus_fields();
        actions
    }

    /// `go_title()` plus one follow-up action (leave-world, cancel, ...).
    pub(super) fn title_action(&mut self, action: UiAction) -> Vec<UiAction> {
        self.go_title();
        vec![action]
    }

    /// `url` as an [`UiAction::OpenUrl`], or nothing when the URL is
    /// empty — and, for `title_gated` links, when the Title-screen QoL
    /// toggle hides support links.
    pub(super) fn link_action(&self, url: &str, title_gated: bool) -> Vec<UiAction> {
        if url.is_empty()
            || (title_gated
                && self.screen == Screen::Title
                && !self.settings.qol.show_support_links)
        {
            Vec::new()
        } else {
            vec![UiAction::OpenUrl(url.to_string())]
        }
    }

    /// Unfocus every text field, then focus the one `focus` selects.
    pub(super) fn focus_field(&mut self, focus: impl FnOnce(&mut UiState)) -> Vec<UiAction> {
        self.unfocus_fields();
        focus(self);
        Vec::new()
    }

    /// Scroll a menu list up one row.
    pub(super) fn scroll_up(scroll: &mut usize) -> Vec<UiAction> {
        *scroll = scroll.saturating_sub(1);
        Vec::new()
    }

    /// Scroll a menu list down one row, clamped to `len` entries.
    pub(super) fn scroll_down(scroll: &mut usize, len: usize) -> Vec<UiAction> {
        *scroll = (*scroll + 1).min(len.saturating_sub(1));
        Vec::new()
    }

    /// [`UiAction::CopyText`] for a non-empty clipboard payload.
    pub(super) fn copy_text(&self, text: &str) -> Vec<UiAction> {
        if text.is_empty() {
            Vec::new()
        } else {
            vec![UiAction::CopyText(text.to_string())]
        }
    }

    /// Localized inline-status line for the Friends/Multiplayer screens.
    pub(super) fn status_line(&self, en: &'static str, ja: &'static str) -> String {
        tr(self.lang(), en, ja).to_string()
    }

    /// Click-activation dispatch: `x`/`y` matter for sliders.
    pub(super) fn activate(
        &mut self,
        id: WidgetId,
        x: i32,
        y: i32,
        rect: UiRect,
    ) -> Vec<UiAction> {
        // The Resource Packs screen's rows, arrows and footer buttons are its
        // own hits: keyboard/gamepad focus activation runs the same
        // `apply_hit` path the pointer does.
        if let WidgetId::ResourcePack(hit) = id {
            return match self.resource_packs.apply_hit(hit) {
                Some(action) => self.dispatch_resource_packs_action(action),
                None => Vec::new(),
            };
        }
        // Slider tracks and scrollbars resolve through the one mapping the drag
        // path also uses, so press and drag agree by construction.
        if Self::is_slider_track(id) {
            return self.set_slider_track(id, x, rect);
        }
        if id == WidgetId::SettingsScrollbar {
            self.set_scrollbar_from_pointer(y, rect);
            return Vec::new();
        }
        if let Some(actions) = self.activate_title(id) {
            return actions;
        }
        if let Some(actions) = self.activate_links(id) {
            return actions;
        }
        if let Some(actions) = self.activate_singleplayer(id) {
            return actions;
        }
        if let Some(actions) = self.activate_multiplayer(id) {
            return actions;
        }
        if let Some(actions) = self.activate_friends(id) {
            return actions;
        }
        if let Some(actions) = self.activate_settings(id) {
            return actions;
        }
        if let Some(actions) = self.activate_technical_blocks(id) {
            return actions;
        }
        if let Some(actions) = self.activate_statistics(id) {
            return actions;
        }
        if let Some(actions) = self.activate_overlays(id) {
            return actions;
        }
        // Adjustable widgets activate as a "+1" cycle/slider click.
        self.adjust(id, 1)
    }

    pub(super) fn activate_title(&mut self, id: WidgetId) -> Option<Vec<UiAction>> {
        Some(match id {
            WidgetId::TitleSingleplayer => {
                self.singleplayer.scroll = 0;
                self.singleplayer.selected = None;
                self.singleplayer.search_text.clear();
                self.singleplayer.sub_view = SingleplayerSubView::List;
                self.open_screen(Screen::Singleplayer)
            }
            WidgetId::TitleMultiplayer => {
                self.multiplayer.scroll = 0;
                self.multiplayer.friend_lan_scroll = 0;
                self.multiplayer.sub_view = MultiplayerSubView::List;
                self.multiplayer.status = None;
                self.open_screen(Screen::Multiplayer)
            }
            WidgetId::TitleFriends => self.open_screen(Screen::Friends),
            WidgetId::TitleMods => self.open_mod_manager(),
            WidgetId::TitleSettings => self.open_screen(Screen::Settings(SettingsTab::Video)),
            WidgetId::TitleQuit => vec![UiAction::QuitGame],
            WidgetId::TitleLanguage => {
                // Vanilla-globe 1-click flip between the two resolved UI
                // languages.
                let next = if self.lang() == UiLang::Ja {
                    BuiltinLocale::EnUs
                } else {
                    BuiltinLocale::JaJp
                };
                self.set_locale(next);
                vec![UiAction::SettingsChanged]
            }
            WidgetId::TitleAbout => self.open_screen(Screen::AboutMegu),
            _ => return None,
        })
    }

    /// External links — they appear on several screens, so they get
    /// their own group rather than living under Title.
    pub(super) fn activate_links(&mut self, id: WidgetId) -> Option<Vec<UiAction>> {
        Some(match id {
            WidgetId::WebsiteLink => self.link_action(&self.website_url, false),
            WidgetId::SupportLink => self.link_action(&self.support_url, true),
            WidgetId::ContributeLink => self.link_action(&self.contribute_url, true),
            WidgetId::ReportLink | WidgetId::PauseReportBug => {
                self.link_action(&self.report_url, false)
            }
            _ => return None,
        })
    }

    pub(super) fn activate_singleplayer(&mut self, id: WidgetId) -> Option<Vec<UiAction>> {
        Some(match id {
            WidgetId::SingleplayerWorld(i) => match self.singleplayer.worlds.get(i) {
                Some(name) if self.singleplayer.selected == Some(i) => vec![UiAction::PlayWorld {
                    name: name.clone(),
                    seed: None,
                }],
                Some(_) => {
                    self.singleplayer.selected = Some(i);
                    self.title_status = None;
                    Vec::new()
                }
                None => Vec::new(),
            },
            WidgetId::SingleplayerEdit => match self.singleplayer.selected {
                Some(i) if i < self.singleplayer.worlds.len() => {
                    self.singleplayer.edit_name_text = self.singleplayer.worlds[i].clone();
                    self.singleplayer.sub_view = SingleplayerSubView::EditWorld(i);
                    self.title_status = None;
                    self.focus_field(|s| s.singleplayer.edit_name_focused = true)
                }
                _ => {
                    self.title_status = Some(self.status_line(
                        "Select a world to edit",
                        "編集するワールドを選択してください",
                    ));
                    Vec::new()
                }
            },
            WidgetId::SingleplayerDelete => match self.singleplayer.selected {
                Some(i) if i < self.singleplayer.worlds.len() => {
                    self.singleplayer.sub_view = SingleplayerSubView::ConfirmDeleteWorld(i);
                    self.title_status = None;
                    self.unfocus_fields();
                    Vec::new()
                }
                _ => {
                    self.title_status = Some(self.status_line(
                        "Select a world to delete",
                        "削除するワールドを選択してください",
                    ));
                    Vec::new()
                }
            },
            WidgetId::SingleplayerEditNameField => {
                self.focus_field(|s| s.singleplayer.edit_name_focused = true)
            }
            WidgetId::SingleplayerEditSave => self.try_save_edit_world(),
            WidgetId::SingleplayerEditCancel => {
                self.singleplayer.sub_view = SingleplayerSubView::List;
                self.unfocus_fields();
                Vec::new()
            }
            WidgetId::SingleplayerDeleteConfirm => {
                let SingleplayerSubView::ConfirmDeleteWorld(index) = self.singleplayer.sub_view
                else {
                    return Some(Vec::new());
                };
                self.singleplayer.sub_view = SingleplayerSubView::List;
                self.singleplayer.selected = None;
                match self.singleplayer.worlds.get(index).cloned() {
                    Some(name) => vec![UiAction::DeleteWorld { name }],
                    None => Vec::new(),
                }
            }
            WidgetId::SingleplayerDeleteCancel => {
                self.singleplayer.sub_view = SingleplayerSubView::List;
                Vec::new()
            }
            WidgetId::SingleplayerNameField => {
                self.focus_field(|s| s.singleplayer.name_focused = true)
            }
            WidgetId::SingleplayerSeedField => {
                self.focus_field(|s| s.singleplayer.seed_focused = true)
            }
            WidgetId::SingleplayerSearchField => {
                self.focus_field(|s| s.singleplayer.search_focused = true)
            }
            // `selectWorld.create` is one button across two screens: on the
            // list it opens `CreateWorldScreen`, on that screen it creates and
            // launches the world.
            WidgetId::SingleplayerCreate | WidgetId::SingleplayerOpenCreate
                if self.screen != Screen::CreateWorld =>
            {
                self.open_create_world()
            }
            WidgetId::SingleplayerPlay => match self.singleplayer.selected {
                Some(i) if i < self.singleplayer.worlds.len() => vec![UiAction::PlayWorld {
                    name: self.singleplayer.worlds[i].clone(),
                    seed: None,
                }],
                _ => {
                    self.title_status = Some(self.status_line(
                        "Select a world to play",
                        "遊ぶワールドを選択してください",
                    ));
                    Vec::new()
                }
            },
            WidgetId::SingleplayerRecreate => match self.singleplayer.selected {
                Some(i) if i < self.singleplayer.worlds.len() => {
                    // Vanilla `SelectWorldScreen.recreateWorld`: reopen
                    // `CreateWorldScreen` pre-filled from the highlighted
                    // world, so creating it reuses that save folder.
                    self.singleplayer.new_name = self.singleplayer.worlds[i].clone();
                    self.singleplayer.seed_text.clear();
                    self.title_status = None;
                    self.unfocus_fields();
                    self.open_screen(Screen::CreateWorld)
                }
                _ => {
                    self.title_status = Some(self.status_line(
                        "Select a world to re-create",
                        "再生成するワールドを選択してください",
                    ));
                    Vec::new()
                }
            },
            WidgetId::SingleplayerCreate => self.try_create_world(),
            WidgetId::SingleplayerGameMode => {
                self.singleplayer.game_mode = match self.singleplayer.game_mode {
                    SingleplayerGameMode::Survival => SingleplayerGameMode::Creative,
                    SingleplayerGameMode::Creative => SingleplayerGameMode::Hardcore,
                    SingleplayerGameMode::Hardcore => SingleplayerGameMode::Survival,
                };
                // Vanilla: "Allow Commands" re-syncs to the mode's default
                // until the user overrides it; cycling into Hardcore
                // forces it back off either way.
                if !self.singleplayer.allow_commands_overridden
                    || self.singleplayer.game_mode == SingleplayerGameMode::Hardcore
                {
                    self.singleplayer.allow_commands =
                        self.singleplayer.game_mode.vanilla_allow_commands();
                }
                Vec::new()
            }
            WidgetId::SingleplayerAllowCommands => {
                // Hardcore locks cheats off on creation; the layout omits
                // the hit region, and a synthetic activate() stays a no-op
                // instead of resurrecting the toggle.
                if self.singleplayer.game_mode != SingleplayerGameMode::Hardcore {
                    self.singleplayer.allow_commands = !self.singleplayer.allow_commands;
                    self.singleplayer.allow_commands_overridden = true;
                }
                Vec::new()
            }
            WidgetId::SingleplayerDifficulty => {
                self.singleplayer.difficulty = match self.singleplayer.difficulty {
                    SingleplayerDifficulty::Peaceful => SingleplayerDifficulty::Easy,
                    SingleplayerDifficulty::Easy => SingleplayerDifficulty::Normal,
                    SingleplayerDifficulty::Normal => SingleplayerDifficulty::Hard,
                    SingleplayerDifficulty::Hard => SingleplayerDifficulty::Peaceful,
                };
                Vec::new()
            }
            WidgetId::SingleplayerWorldType => {
                self.singleplayer.world_type = self.singleplayer.world_type.next();
                Vec::new()
            }
            WidgetId::SingleplayerGenerateStructures => {
                self.singleplayer.generate_structures = !self.singleplayer.generate_structures;
                Vec::new()
            }
            WidgetId::SingleplayerBonusChest => {
                self.singleplayer.bonus_chest = !self.singleplayer.bonus_chest;
                Vec::new()
            }
            WidgetId::SingleplayerBack => self.back_action(),
            WidgetId::SingleplayerListUp => Self::scroll_up(&mut self.singleplayer.scroll),
            WidgetId::SingleplayerListDown => {
                let len = self.singleplayer.visible_world_count();
                Self::scroll_down(&mut self.singleplayer.scroll, len)
            }
            _ => return None,
        })
    }

    pub(super) fn activate_multiplayer(&mut self, id: WidgetId) -> Option<Vec<UiAction>> {
        Some(match id {
            WidgetId::MultiplayerServer(i) => {
                self.multiplayer.selected = (i < self.multiplayer.servers.len()).then_some(i);
                self.multiplayer.status = None;
                Vec::new()
            }
            WidgetId::MultiplayerAddressField => {
                self.focus_field(|s| s.multiplayer.address_focused = true)
            }
            WidgetId::MultiplayerJoin => self.try_join_server(),
            WidgetId::MultiplayerDirectConnect => {
                self.multiplayer.sub_view = MultiplayerSubView::DirectConnect;
                self.multiplayer.status = None;
                self.focus_field(|s| s.multiplayer.address_focused = true)
            }
            WidgetId::MultiplayerDirectJoin => self.try_direct_connect_server(),
            WidgetId::MultiplayerDirectCancel => {
                self.multiplayer.sub_view = MultiplayerSubView::List;
                self.multiplayer.status = None;
                // Vanilla's `DirectJoinServerScreen` owns its `EditBox`; closing
                // it discards the typed host so a stale address can never
                // outlive the field's own screen.
                self.multiplayer.address_text.clear();
                self.unfocus_fields();
                Vec::new()
            }
            WidgetId::MultiplayerAdd => {
                // Vanilla `selectServer.add` opens `AddServerScreen`, not an
                // inline address row.
                self.multiplayer.edit_name_text.clear();
                self.multiplayer.edit_address_text.clear();
                self.multiplayer.sub_view = MultiplayerSubView::AddServer;
                self.multiplayer.status = None;
                self.focus_field(|s| s.multiplayer.edit_name_focused = true)
            }
            WidgetId::MultiplayerRefresh => {
                // `selectServer.refresh` re-runs the host's server-list and
                // presence scan; `Screen::Multiplayer` is not pushed again.
                self.multiplayer.status = None;
                self.open_screen(Screen::Multiplayer)
            }
            WidgetId::MultiplayerEdit => match self.multiplayer.selected {
                Some(index) => match self.multiplayer.servers.get(index) {
                    Some(entry) => {
                        self.multiplayer.edit_name_text = entry.name.clone();
                        self.multiplayer.edit_address_text = if entry.port == 25565 {
                            entry.address.clone()
                        } else {
                            format!("{}:{}", entry.address, entry.port)
                        };
                        self.multiplayer.sub_view = MultiplayerSubView::EditServer(index);
                        self.multiplayer.status = None;
                        self.focus_field(|s| s.multiplayer.edit_name_focused = true)
                    }
                    None => Vec::new(),
                },
                None => {
                    self.multiplayer.status = Some(self.status_line(
                        "Select a server to edit",
                        "編集するサーバーを選択してください",
                    ));
                    Vec::new()
                }
            },
            WidgetId::MultiplayerEditNameField => {
                self.focus_field(|s| s.multiplayer.edit_name_focused = true)
            }
            WidgetId::MultiplayerEditAddressField => {
                self.focus_field(|s| s.multiplayer.edit_address_focused = true)
            }
            WidgetId::MultiplayerEditSave => {
                if self.multiplayer.sub_view == MultiplayerSubView::AddServer {
                    self.commit_add_server()
                } else {
                    self.try_save_edit_server()
                }
            }
            WidgetId::MultiplayerEditCancel => {
                self.multiplayer.sub_view = MultiplayerSubView::List;
                self.multiplayer.status = None;
                self.unfocus_fields();
                Vec::new()
            }
            WidgetId::MultiplayerDelete => match self.multiplayer.selected {
                Some(index) if index < self.multiplayer.servers.len() => {
                    self.multiplayer.sub_view = MultiplayerSubView::ConfirmDeleteServer(index);
                    self.multiplayer.status = None;
                    self.unfocus_fields();
                    Vec::new()
                }
                _ => {
                    self.multiplayer.status = Some(self.status_line(
                        "Select a server to delete",
                        "削除するサーバーを選択してください",
                    ));
                    Vec::new()
                }
            },
            WidgetId::MultiplayerDeleteConfirm => {
                let MultiplayerSubView::ConfirmDeleteServer(index) = self.multiplayer.sub_view
                else {
                    return Some(Vec::new());
                };
                self.multiplayer.sub_view = MultiplayerSubView::List;
                self.multiplayer.selected = None;
                if index < self.multiplayer.servers.len() {
                    vec![UiAction::DeleteServer { index }]
                } else {
                    Vec::new()
                }
            }
            WidgetId::MultiplayerDeleteCancel => {
                self.multiplayer.sub_view = MultiplayerSubView::List;
                self.multiplayer.status = None;
                Vec::new()
            }
            WidgetId::MultiplayerListUp => Self::scroll_up(&mut self.multiplayer.scroll),
            WidgetId::MultiplayerListDown => {
                Self::scroll_down(&mut self.multiplayer.scroll, self.multiplayer.servers.len())
            }
            WidgetId::MultiplayerFriendWorld(index) => {
                if index < self.multiplayer.friend_worlds.len() {
                    vec![UiAction::JoinFriendWorld { index }]
                } else {
                    Vec::new()
                }
            }
            WidgetId::MultiplayerLanWorld(index) => match self.multiplayer.lan_worlds.get(index) {
                Some(entry) => vec![UiAction::JoinServer {
                    address: entry.address.clone(),
                    port: entry.port,
                }],
                None => Vec::new(),
            },
            WidgetId::MultiplayerFriendLanUp => {
                Self::scroll_up(&mut self.multiplayer.friend_lan_scroll)
            }
            WidgetId::MultiplayerFriendLanDown => {
                let total =
                    self.multiplayer.friend_worlds.len() + self.multiplayer.lan_worlds.len();
                Self::scroll_down(&mut self.multiplayer.friend_lan_scroll, total)
            }
            WidgetId::MultiplayerManageFriends => self.open_screen(Screen::Friends),
            WidgetId::MultiplayerBack => self.back_action(),
            _ => return None,
        })
    }

    pub(super) fn activate_technical_blocks(&mut self, id: WidgetId) -> Option<Vec<UiAction>> {
        Some(match id {
            WidgetId::CommandBlockInput => {
                self.focus_field(|s| s.command_block.command_focused = true)
            }
            WidgetId::CommandBlockMode => {
                self.command_block.mode = self.command_block.mode.next();
                Vec::new()
            }
            WidgetId::CommandBlockConditional => {
                self.command_block.conditional = !self.command_block.conditional;
                Vec::new()
            }
            WidgetId::CommandBlockAlwaysActive => {
                self.command_block.always_active = !self.command_block.always_active;
                Vec::new()
            }
            WidgetId::CommandBlockTrackOutput => {
                self.command_block.track_output = !self.command_block.track_output;
                Vec::new()
            }
            WidgetId::CommandBlockDone => self.commit_command_block(),
            WidgetId::CommandBlockCancel => self.back_action(),
            WidgetId::StructureBlockNameField => {
                self.focus_field(|s| s.structure_block.name_focused = true)
            }
            WidgetId::StructureBlockSeedField => {
                self.focus_field(|s| s.structure_block.seed_focused = true)
            }
            WidgetId::StructureBlockMode => {
                self.structure_block.mode = self.structure_block.mode.next();
                Vec::new()
            }
            WidgetId::StructureBlockMirror => {
                self.structure_block.mirror = self.structure_block.mirror.next();
                Vec::new()
            }
            WidgetId::StructureBlockRotation => {
                self.structure_block.rotation = self.structure_block.rotation.next();
                Vec::new()
            }
            WidgetId::StructureBlockIgnoreEntities => {
                self.structure_block.ignore_entities = !self.structure_block.ignore_entities;
                Vec::new()
            }
            WidgetId::StructureBlockShowAir => {
                self.structure_block.show_air = !self.structure_block.show_air;
                Vec::new()
            }
            WidgetId::StructureBlockShowBoundingBox => {
                self.structure_block.show_bounding_box = !self.structure_block.show_bounding_box;
                Vec::new()
            }
            WidgetId::StructureBlockDetect => {
                self.commit_structure_block(StructureBlockAction::DetectSize)
            }
            WidgetId::StructureBlockSaveOrLoad => {
                let action = match self.structure_block.mode {
                    StructureBlockMode::Load => StructureBlockAction::Load,
                    _ => StructureBlockAction::Save,
                };
                self.commit_structure_block(action)
            }
            WidgetId::StructureBlockDone => {
                self.commit_structure_block(StructureBlockAction::Update)
            }
            WidgetId::StructureBlockCancel => self.back_action(),
            WidgetId::JigsawPoolField => {
                self.focus_field(|s| s.jigsaw_block.focused_field = Some(JigsawField::TargetPool))
            }
            WidgetId::JigsawNameField => {
                self.focus_field(|s| s.jigsaw_block.focused_field = Some(JigsawField::Name))
            }
            WidgetId::JigsawTargetField => {
                self.focus_field(|s| s.jigsaw_block.focused_field = Some(JigsawField::Target))
            }
            WidgetId::JigsawFinalStateField => {
                self.focus_field(|s| s.jigsaw_block.focused_field = Some(JigsawField::FinalState))
            }
            WidgetId::JigsawJoint => {
                self.jigsaw_block.joint = self.jigsaw_block.joint.next();
                Vec::new()
            }
            WidgetId::JigsawKeepJigsaws => {
                self.jigsaw_block.keep_jigsaws = !self.jigsaw_block.keep_jigsaws;
                Vec::new()
            }
            WidgetId::JigsawGenerate => {
                let mut actions = vec![UiAction::GenerateJigsaw {
                    block_pos: self.jigsaw_block.block_pos,
                    levels: self.jigsaw_block.levels,
                    keep_jigsaws: self.jigsaw_block.keep_jigsaws,
                }];
                actions.extend(self.back_action());
                actions
            }
            WidgetId::JigsawDone => self.commit_jigsaw_block(),
            WidgetId::JigsawCancel => self.back_action(),
            WidgetId::AdvancementTab(tab) => {
                self.advancements.set_tab(tab);
                Vec::new()
            }
            WidgetId::AdvancementNode(idx) => {
                if idx < self.advancements.nodes.len() {
                    self.advancements.selected_node = Some(idx);
                }
                Vec::new()
            }
            WidgetId::AdvancementsDone => self.back_action(),
            _ => return None,
        })
    }

    /// `StatsScreen` interactions: the three footer tabs, the row pager and the
    /// footer `Done` (vanilla `onClose` → the screen that opened it).
    pub(super) fn activate_statistics(&mut self, id: WidgetId) -> Option<Vec<UiAction>> {
        Some(match id {
            WidgetId::StatisticsTab(tab) => {
                self.statistics.set_tab(tab);
                Vec::new()
            }
            WidgetId::StatisticsDone => self.back_action(),
            WidgetId::StatisticsListUp | WidgetId::StatisticsListDown => {
                let logical_h = self.statistics_logical_h();
                let limit = self.statistics_scroll_limit(logical_h) as i32;
                let page = (self.statistics_visible_rows(logical_h).1
                    - self.statistics_visible_rows(logical_h).0)
                    .max(1) as i32;
                let dir = if id == WidgetId::StatisticsListUp {
                    -page
                } else {
                    page
                };
                self.statistics.scroll_by(dir, limit);
                Vec::new()
            }
            _ => return None,
        })
    }

    pub(super) fn activate_friends(&mut self, id: WidgetId) -> Option<Vec<UiAction>> {
        Some(match id {
            WidgetId::FriendsJoinField => {
                self.join_field_focused = true;
                self.fps_field_focused = false;
                Vec::new()
            }
            WidgetId::FriendsJoin => self.try_join(),
            WidgetId::FriendsGenerate => {
                let v = next_invite_code(&mut self.invite_counter);
                let v = v ^ self.invite_seed.wrapping_add(0x5f5f_5f5f_5f5f);
                self.active_invite = Some(v & 0xff_ffff_ffff);
                vec![UiAction::GenerateInvite]
            }
            WidgetId::FriendsCopy => match self.active_invite {
                Some(code) => vec![UiAction::CopyInvite(invite_code_display(code))],
                None => Vec::new(),
            },
            WidgetId::FriendsRevoke => {
                if self.active_invite.take().is_some() {
                    vec![UiAction::RevokeInvite]
                } else {
                    Vec::new()
                }
            }
            WidgetId::FriendsBack => self.back_action(),
            WidgetId::FriendsCopyId => self.copy_text(&self.friends.my_friend_id),
            WidgetId::FriendsAddNameField => self.focus_field(|s| s.friends.name_focused = true),
            WidgetId::FriendsAddIdField => self.focus_field(|s| s.friends.id_focused = true),
            WidgetId::FriendsAdd => self.try_add_friend(),
            WidgetId::FriendRow(index) => {
                self.friends.selected = (index < self.friends.friends.len()).then_some(index);
                Vec::new()
            }
            WidgetId::FriendRemove(index) => match self.friends.friends.get(index) {
                Some(entry) => {
                    let friend_id = entry.friend_id.clone();
                    if self.friends.selected == Some(index) {
                        self.friends.selected = None;
                    }
                    vec![UiAction::RemoveFriend { friend_id }]
                }
                None => Vec::new(),
            },
            WidgetId::FriendsRelayField => self.focus_field(|s| s.friends.relay_focused = true),
            WidgetId::FriendsGenerateGuestLink => self.generate_guest_link(),
            WidgetId::FriendsCopyGuestLink => match self.friends.guest_link.clone() {
                Some(link) => vec![UiAction::CopyText(link)],
                None => Vec::new(),
            },
            WidgetId::FriendsListUp => Self::scroll_up(&mut self.friends.scroll),
            WidgetId::FriendsListDown => {
                Self::scroll_down(&mut self.friends.scroll, self.friends.friends.len())
            }
            _ => return None,
        })
    }

    /// `[Generate Guest Link]`: mint a one-off token for the selected
    /// friend row; a missing/stale selection surfaces an inline status.
    pub(super) fn generate_guest_link(&mut self) -> Vec<UiAction> {
        let entry = self
            .friends
            .selected
            .and_then(|index| self.friends.friends.get(index));
        match entry {
            Some(entry) => vec![UiAction::GenerateGuestLink {
                friend_id: entry.friend_id.clone(),
            }],
            None => {
                if self.friends.selected.is_some() {
                    self.friends.selected = None;
                }
                self.friends.status = Some(self.status_line(
                    "Select a friend row first",
                    "先にフレンド行を選択してください",
                ));
                Vec::new()
            }
        }
    }

    pub(super) fn activate_settings(&mut self, id: WidgetId) -> Option<Vec<UiAction>> {
        Some(match id {
            // `Done` is the root grid's exit and the child surfaces'
            // way back: a vanilla sub-screen or Megu's extras screen
            // closes to the grid, and the grid itself leaves Settings.
            WidgetId::SettingsDone => match self.settings_layout {
                SettingsLayoutMode::VanillaOptionsGrid => self.back_action(),
                SettingsLayoutMode::VanillaSubScreen | SettingsLayoutMode::MeguTabbed => {
                    self.settings_layout = SettingsLayoutMode::VanillaOptionsGrid;
                    self.focus_index = None;
                    Vec::new()
                }
            },
            WidgetId::AboutBack => self.back_action(),
            WidgetId::SettingsAboutMegu => self.open_screen(Screen::AboutMegu),
            WidgetId::SettingsMods => self.open_mod_manager(),
            WidgetId::SettingsResourcePacks => self.open_resource_packs(),
            WidgetId::TabVideo => self.select_tab(SettingsTab::Video),
            WidgetId::TabAudio => self.select_tab(SettingsTab::Audio),
            WidgetId::TabShaders => self.select_tab(SettingsTab::Shaders),
            WidgetId::TabQol => self.select_tab(SettingsTab::Qol),
            WidgetId::TabFairPlay => self.select_tab(SettingsTab::FairPlay),
            WidgetId::TabLanguage => self.select_tab(SettingsTab::Language),
            WidgetId::TabControls => self.select_tab(SettingsTab::Controls),
            WidgetId::OptionsGridTab(tab) => {
                // Vanilla `OptionsScreen` sub-screen buttons: the grid
                // entry opens that category's vanilla 1.21.1 sub-screen,
                // whose `Done` returns here. A stale id for one of Megu's
                // own pages opens the tabbed screen instead, so the surface
                // and the scroll bounds never disagree.
                self.settings_layout = if self.has_vanilla_sub_screen(tab) {
                    SettingsLayoutMode::VanillaSubScreen
                } else {
                    SettingsLayoutMode::MeguTabbed
                };
                self.select_tab(tab)
            }
            // The grid's single Megu entry: every non-vanilla setting
            // lives on the five-tab extras screen behind it. If the active
            // tab was a pure-Vanilla page (Language/Controls/Chat/etc.),
            // snap to `SettingsTab::Video` so Megu Settings always opens on
            // a real Megu tab.
            WidgetId::SettingsMeguSettings => {
                self.settings_layout = SettingsLayoutMode::MeguTabbed;
                if let Screen::Settings(tab) = self.screen {
                    if !SettingsTab::ALL.contains(&tab) {
                        self.screen = Screen::Settings(SettingsTab::Video);
                    }
                }
                self.focus_index = None;
                Vec::new()
            }
            WidgetId::SettingsLayoutToggle => {
                self.settings_layout = match self.settings_layout {
                    SettingsLayoutMode::VanillaOptionsGrid => {
                        if let Screen::Settings(tab) = self.screen {
                            if !SettingsTab::ALL.contains(&tab) {
                                self.screen = Screen::Settings(SettingsTab::Video);
                            }
                        }
                        SettingsLayoutMode::MeguTabbed
                    }
                    SettingsLayoutMode::VanillaSubScreen | SettingsLayoutMode::MeguTabbed => {
                        SettingsLayoutMode::VanillaOptionsGrid
                    }
                };
                self.focus_index = None;
                Vec::new()
            }
            WidgetId::ShadersOpenOptions => vec![UiAction::OpenShaderOptions],
            WidgetId::ControlKey(index) => {
                self.capturing_key_binding = (index < 17).then_some(index);
                Vec::new()
            }
            WidgetId::ControlKeyBinds => {
                self.keybinds_view = KeyBindsView::Binds;
                self.capturing_keybind_id = None;
                Vec::new()
            }
            WidgetId::KeyBindBack => {
                self.keybinds_view = KeyBindsView::Overview;
                self.capturing_keybind_id = None;
                Vec::new()
            }
            WidgetId::KeyBindRow(index) => {
                // Clicking a bind cell starts capture for that action; the
                // host completes it on the next physical key.
                self.capturing_keybind_id = self.keybind_id_at(index).filter(|id| !id.is_empty());
                Vec::new()
            }
            WidgetId::KeyBindReset(index) => {
                let Some(id) = self.keybind_id_at(index) else {
                    return Some(Vec::new());
                };
                let prior = self.settings.clone();
                if !self.reset_keybind(&id) || self.settings == prior {
                    return Some(Vec::new());
                }
                self.push_settings_undo(prior);
                vec![UiAction::SettingsChanged]
            }
            WidgetId::KeyBindResetAll => {
                let prior = self.settings.clone();
                self.reset_all_keybinds();
                if self.settings == prior {
                    return Some(Vec::new());
                }
                self.push_settings_undo(prior);
                vec![UiAction::SettingsChanged]
            }
            WidgetId::SettingsUndo => self.undo_settings(),
            WidgetId::SettingsRedo => self.redo_settings(),
            WidgetId::SettingsDiscard => self.discard_settings_session(),
            WidgetId::SettingsResetDefaults => self.request_reset_defaults(),
            WidgetId::LanguageDetectOs => {
                let prior = self.settings.clone();
                self.detect_and_apply_os_locale();
                if self.settings != prior {
                    self.push_settings_undo(prior);
                    vec![UiAction::SettingsChanged]
                } else {
                    Vec::new()
                }
            }
            WidgetId::LanguageLocale(index) => match self.available_locales.get(index) {
                Some(entry) => {
                    let code = entry.code.clone();
                    let prior = self.settings.clone();
                    self.set_locale_code(&code);
                    if self.settings == prior {
                        Vec::new()
                    } else {
                        self.push_settings_undo(prior);
                        vec![UiAction::SettingsChanged]
                    }
                }
                None => Vec::new(),
            },
            WidgetId::BootBadge => {
                if self.startup_timeline.is_some() {
                    self.modal = Some(UiModal::StartupTimeline);
                }
                Vec::new()
            }
            WidgetId::VideoFpsField => {
                self.fps_field_focused = true;
                self.join_field_focused = false;
                self.fps_field_text.clear();
                self.fps_field_error = false;
                Vec::new()
            }
            WidgetId::VanillaOpt(opt) => {
                // Slider rows are resolved by `set_slider_track` before this
                // dispatch, so only the `CycleButton` rows reach here: one
                // step forward, exactly like a click on `CycleButton`.
                let prior = self.settings.clone();
                if opt.apply_activation(&mut self.settings, None) {
                    self.push_settings_undo(prior);
                    vec![UiAction::SettingsChanged]
                } else {
                    Vec::new()
                }
            }
            WidgetId::SkinModel => {
                let prior = self.settings.clone();
                self.settings.skin_model = match self
                    .settings
                    .skin_model
                    .trim()
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "wide" | "classic" | "steve" => "slim".to_owned(),
                    "slim" | "alex" => "auto".to_owned(),
                    _ => "wide".to_owned(),
                };
                self.push_settings_undo(prior);
                vec![UiAction::SettingsChanged]
            }
            WidgetId::CustomSkin => {
                let prior = self.settings.clone();
                let next = if self.custom_skin_candidates.is_empty() {
                    None
                } else {
                    match self.settings.custom_skin_path.as_deref() {
                        None => self.custom_skin_candidates.first().cloned(),
                        Some(cur) => {
                            match self.custom_skin_candidates.iter().position(|p| p == cur) {
                                Some(idx) if idx + 1 < self.custom_skin_candidates.len() => {
                                    Some(self.custom_skin_candidates[idx + 1].clone())
                                }
                                Some(_) => None,
                                None => self.custom_skin_candidates.first().cloned(),
                            }
                        }
                    }
                };
                if next != self.settings.custom_skin_path {
                    self.settings.custom_skin_path = next;
                    self.push_settings_undo(prior);
                    vec![UiAction::SettingsChanged]
                } else {
                    Vec::new()
                }
            }
            WidgetId::TelemetryPrivacy => vec![UiAction::OpenUrl(
                "http://go.microsoft.com/fwlink/?LinkId=521839".to_string(),
            )],
            WidgetId::TelemetryFeedback => {
                vec![UiAction::OpenUrl(
                    "https://aka.ms/javafeedback?ref=game".to_string(),
                )]
            }
            // `ad.k().a(session)` opens vanilla's telemetry-data screen;
            // Megu collects no telemetry, so the button stays inert.
            WidgetId::TelemetryShowData => Vec::new(),
            WidgetId::AccessibilityLink => vec![UiAction::OpenUrl(
                "https://aka.ms/MinecraftJavaAccessibility".to_string(),
            )],
            _ => return None,
        })
    }

    /// Session overlays: mod-sync prompt, pause menu, disconnected,
    /// crash recovery, death screen, sign editor, and modals.
    pub(super) fn activate_overlays(&mut self, id: WidgetId) -> Option<Vec<UiAction>> {
        Some(match id {
            WidgetId::DisconnectedBack => self.title_action(UiAction::OpenScreen(Screen::Title)),
            WidgetId::ModSyncAccept => {
                self.mod_sync_decision = Some(true);
                let entries = std::mem::take(&mut self.pending_mod_sync);
                vec![UiAction::ApplyModSync(entries)]
            }
            WidgetId::ModSyncDecline => {
                self.mod_sync_decision = Some(false);
                vec![UiAction::DeclineModSync]
            }
            WidgetId::ModSyncDownloadMissing => {
                if self.missing_mod_deps.is_empty() {
                    Vec::new()
                } else {
                    vec![UiAction::DownloadMissingFromModrinth(
                        self.missing_mod_deps.clone(),
                    )]
                }
            }
            WidgetId::ModSyncPromptConfirm => vec![UiAction::ConfirmModSyncDownload],
            WidgetId::ModSyncPromptCancel => self.title_action(UiAction::CancelModSync),
            WidgetId::PauseBackToGame
            | WidgetId::RecipeBrowserDone
            | WidgetId::CreditsDone
            | WidgetId::ShareToLanCancel
            | WidgetId::ShareToLanStart => self.back_action(),
            WidgetId::OptionsCreditsAndAttribution => {
                self.open_screen(Screen::CreditsAndAttribution)
            }
            WidgetId::ShareToLanGameMode | WidgetId::ShareToLanCommands => Vec::new(),
            WidgetId::PauseSettings => self.open_screen(Screen::Settings(SettingsTab::Video)),
            WidgetId::PauseAdvancements => vec![UiAction::ShowAdvancements],
            WidgetId::PauseStatistics => vec![UiAction::ShowStatistics],
            WidgetId::PauseRecipeBrowser => self.open_recipe_browser(),
            WidgetId::PauseSaveReplay => vec![UiAction::SaveInstantReplay],
            WidgetId::PauseInvite => self.open_screen(Screen::ShareToLan),
            WidgetId::PauseSaveQuit => {
                // `LeaveWorld` tears the live session down before the
                // title screen lands — like `DeathTitleScreen`, leaving
                // world must drop the connection, not leak it.
                self.title_action(UiAction::LeaveWorld)
            }
            WidgetId::CrashSendReport => {
                if self.crash_sent
                    || self.crash.is_none()
                    || self.settings.qol.crash_report_mode == CrashReportMode::Off
                {
                    Vec::new()
                } else {
                    self.modal = Some(UiModal::ConfirmSendCrashReport);
                    Vec::new()
                }
            }
            WidgetId::CrashCopyReport => self
                .crash
                .as_ref()
                .map(|crash| UiAction::CopyText(crash.markdown_summary()))
                .into_iter()
                .collect(),
            WidgetId::CrashReturnTitle => self.title_action(UiAction::OpenScreen(Screen::Title)),
            WidgetId::DeathRespawn => {
                // The layout only emits a live region when
                // `can_respawn()` holds; re-check here so a stale focus
                // activation can never send a hardcore/cooldown request.
                if self.death.can_respawn() && self.death_buttons_enabled() {
                    vec![UiAction::PerformRespawn]
                } else {
                    Vec::new()
                }
            }
            WidgetId::DeathTitleScreen => self.title_action(UiAction::LeaveWorld),
            WidgetId::ModalOk => self.modal_confirm(),
            WidgetId::ModalCancel => {
                self.modal = None;
                Vec::new()
            }
            WidgetId::SignEditorDone => vec![UiAction::CloseSignEditor],
            WidgetId::CraftConflictNext => {
                let overlay = &mut self.hud.crafting_conflict;
                if overlay.is_active() {
                    overlay.selected_index =
                        (overlay.selected_index + 1) % overlay.total_candidates;
                    vec![UiAction::CycleCraftingConflict]
                } else {
                    Vec::new()
                }
            }
            _ => return None,
        })
    }

    /// `[OK]` on the active modal: confirm-send-report, confirm-reset,
    /// or plain dismiss for the startup timeline.
    pub(super) fn modal_confirm(&mut self) -> Vec<UiAction> {
        match self.modal {
            Some(UiModal::ConfirmSendCrashReport) => {
                self.modal = None;
                self.crash_sent = true;
                vec![UiAction::SubmitCrashReport]
            }
            Some(UiModal::ConfirmResetDefaults) => {
                self.modal = None;
                // Even a confirmed reset stays 1-click Undo-recoverable.
                let prior = std::mem::take(&mut self.settings);
                self.push_settings_undo(prior);
                vec![UiAction::SettingsChanged]
            }
            Some(UiModal::StartupTimeline) | None => {
                self.modal = None;
                Vec::new()
            }
        }
    }
}
