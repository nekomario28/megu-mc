// SPDX-License-Identifier: LGPL-3.0-or-later
//! Arrow/slider adjustment and the numeric step helpers.

use super::input::UiAction;
use super::settings_video::{
    AttackIndicator, VideoPreset, VideoSettings, FPS_CAP_STEPS, MAX_CHAT_HISTORY,
    MAX_CONCURRENT_SAME_SOUND, MAX_VIEW_DISTANCE, MIN_CHAT_HISTORY, MIN_CONCURRENT_SAME_SOUND,
    MIN_VIEW_DISTANCE,
};
use super::tabs::{Screen, SettingsTab};
use super::ui_state::UiState;
use super::widget::WidgetId;

impl UiState {
    /// Left/Right (or click on cyclers/toggles): `dir` = -1 or +1.
    pub(super) fn adjust(&mut self, id: WidgetId, dir: i32) -> Vec<UiAction> {
        // Language cycling touches `language` + `locale` together, so it
        // can't live inside the field-split match below.
        if id == WidgetId::LanguageChoice {
            let prior = self.settings.clone();
            self.cycle_language(dir);
            if self.settings != prior {
                self.push_settings_undo(prior);
                return vec![UiAction::SettingsChanged];
            }
            return Vec::new();
        }
        // The FPS slider manages its own undo snapshot inside
        // `set_fps_step`, so it must bypass the shared prior-state tail.
        if id == WidgetId::VideoFpsSlider {
            let next = {
                let v = &self.settings.video;
                let i = v.fps_step_index() as i32;
                let n = FPS_CAP_STEPS.len() as i32;
                (i + dir).rem_euclid(n) as usize
            };
            return self.set_fps_step(next);
        }
        // Friends-screen controls own `self.friends`, not `self.settings` —
        // handle them before the settings-snapshot helpers below.
        if let Some(actions) = self.adjust_friends(id, dir) {
            return actions;
        }
        if let Some(actions) = self.adjust_mod_manager(id) {
            return actions;
        }
        if id == WidgetId::JigsawLevels {
            self.jigsaw_block.levels =
                (i32::from(self.jigsaw_block.levels) + dir).clamp(0, 20) as u8;
            return Vec::new();
        }
        let prior = self.settings.clone();
        let changed = self.adjust_video(id, dir)
            || self.adjust_audio(id, dir)
            || self.adjust_visual(id, dir)
            || self.adjust_qol(id, dir)
            || self.adjust_controls(id, dir)
            || self.adjust_fair_play(id, dir)
            || self.adjust_vanilla_opt(id, dir);
        if changed {
            self.push_settings_undo(prior);
            vec![UiAction::SettingsChanged]
        } else {
            Vec::new()
        }
    }

    /// Friends allowlist/share controls — they mutate `self.friends`,
    /// not `self.settings`, so they return actions instead of `changed`.
    pub(super) fn adjust_friends(&mut self, id: WidgetId, dir: i32) -> Option<Vec<UiAction>> {
        match id {
            WidgetId::FriendsShareMode => {
                let next = self.friends.share_mode.step(dir);
                if next == self.friends.share_mode {
                    Some(Vec::new())
                } else {
                    self.friends.share_mode = next;
                    self.friends.status = None;
                    Some(vec![UiAction::SetFriendShareMode(next)])
                }
            }
            WidgetId::FriendSelected(index) => Some(match self.friends.friends.get_mut(index) {
                Some(entry) => {
                    entry.selected_for_share = !entry.selected_for_share;
                    vec![UiAction::SetFriendSelected {
                        friend_id: entry.friend_id.clone(),
                        selected: entry.selected_for_share,
                    }]
                }
                None => Vec::new(),
            }),
            _ => None,
        }
    }

    /// Built-in mod-manager toggles that alias settings fields plus the
    /// "open settings" shortcuts into specific tabs.
    pub(super) fn adjust_mod_manager(&mut self, id: WidgetId) -> Option<Vec<UiAction>> {
        match id {
            WidgetId::ModManager(crate::mod_manager::ModManagerWidgetId::BuiltinToggle(index)) => {
                let changed = match index {
                    0 => {
                        self.settings.qol.recipe_overlay_enabled =
                            !self.settings.qol.recipe_overlay_enabled;
                        true
                    }
                    1 => {
                        self.settings.inventory_drag_controls =
                            !self.settings.inventory_drag_controls;
                        true
                    }
                    2 => {
                        self.settings.qol.compact_debug_hud.enabled =
                            !self.settings.qol.compact_debug_hud.enabled;
                        true
                    }
                    3 => {
                        let enabled = !(self.settings.qol.quick_stack_nearby
                            && self.settings.qol.auto_replenish);
                        self.settings.qol.quick_stack_nearby = enabled;
                        self.settings.qol.auto_replenish = enabled;
                        true
                    }
                    4 => {
                        let enabled = !self.mod_manager.plamo_panel.auto_pack_enabled;
                        self.mod_manager.plamo_panel.auto_pack_enabled = enabled;
                        self.settings.plamo_auto_translation_pack = enabled;
                        return Some(vec![
                            UiAction::ModManager(
                                crate::mod_manager::ModManagerAction::ToggleAutoTranslationPack(
                                    enabled,
                                ),
                            ),
                            UiAction::SettingsChanged,
                        ]);
                    }
                    5 => {
                        // See-through dimension gates: one settings flag, no
                        // paired helper, so the toggle is a plain flip.
                        self.settings.qol.seamless_portals = !self.settings.qol.seamless_portals;
                        true
                    }
                    _ => false,
                };
                Some(if changed {
                    vec![UiAction::SettingsChanged]
                } else {
                    Vec::new()
                })
            }
            WidgetId::ModManager(crate::mod_manager::ModManagerWidgetId::BuiltinOpenSettings(
                index,
            )) => {
                let tab = match index {
                    // Every seamless opt-in lives on the QoL tab, including
                    // the Seamless Portals module (index 5).
                    0 | 1 | 3 | 5 => SettingsTab::Qol,
                    2 => SettingsTab::Video,
                    4 => SettingsTab::Language,
                    _ => SettingsTab::Qol,
                };
                let screen = Screen::Settings(tab);
                self.navigate(screen);
                Some(vec![UiAction::OpenScreen(screen)])
            }
            _ => None,
        }
    }

    /// Apply `f` to the video settings, then mark the preset Custom —
    /// the shared tail of most Video-tab adjust arms.
    pub(super) fn edit_video(&mut self, f: impl FnOnce(&mut VideoSettings)) -> bool {
        f(&mut self.settings.video);
        self.settings.video.preset = VideoPreset::Custom;
        true
    }

    /// Video tab: preset/LOD/backend cycles, toggles, and the display
    /// widgets (fullscreen, invert-Y, gamma, GUI scale) that live
    /// directly on [`UiSettings`].
    pub(super) fn adjust_video(&mut self, id: WidgetId, dir: i32) -> bool {
        match id {
            WidgetId::VideoFullscreen => flip(&mut self.settings.fullscreen),
            WidgetId::VideoInvertY => flip(&mut self.settings.mouse_invert_y),
            WidgetId::VideoGamma => {
                self.settings.gamma_pct =
                    clamp_i(self.settings.gamma_pct as i32 + 5 * dir, 50, 200) as u16;
                true
            }
            WidgetId::VideoGuiScale => {
                self.settings.gui_scale = (self.settings.gui_scale % 5 + 1) % 5;
                true
            }
            WidgetId::VideoPreset => {
                // Cycle the four real bundles (`Fast -> Balanced -> High ->
                // Ultra`, either direction) and apply every field each one
                // owns. Cycling only the label was the old defect: the row
                // said `High` while the sliders underneath still held the
                // previous preset's values, and `High`/`Ultra` were
                // indistinguishable.
                let next = self.settings.video.preset.cycle_bundle(dir);
                self.settings.video.apply_preset(next);
                true
            }
            WidgetId::VideoViewDistance => {
                let v = &mut self.settings.video;
                let d = v.view_distance as i32 + dir;
                v.view_distance = d.clamp(MIN_VIEW_DISTANCE as i32, MAX_VIEW_DISTANCE as i32) as u8;
                v.preset = VideoPreset::Custom;
                true
            }
            WidgetId::VideoLod => self.edit_video(|v| v.lod = v.lod.next()),
            WidgetId::VideoGpuBackend => self.edit_video(|v| v.gpu_backend = v.gpu_backend.next()),
            WidgetId::VideoBackgroundFps => self.edit_video(|v| {
                v.background_fps = if v.background_fps == 15 { 0 } else { 15 };
            }),
            WidgetId::VideoVsync => self.edit_video(|v| v.vsync = !v.vsync),
            WidgetId::VideoSmoothLighting => {
                self.edit_video(|v| v.smooth_lighting = !v.smooth_lighting)
            }
            WidgetId::VideoClouds => self.edit_video(|v| v.clouds = v.clouds.next()),
            WidgetId::VideoEntityShadows => {
                self.edit_video(|v| v.entity_shadows = !v.entity_shadows)
            }
            WidgetId::VideoComfortExposure => {
                self.edit_video(|v| v.comfort_exposure = !v.comfort_exposure)
            }
            WidgetId::VideoDynamicLights => {
                self.edit_video(|v| v.dynamic_lights = !v.dynamic_lights)
            }
            WidgetId::VideoEnchantmentGlint => {
                self.edit_video(|v| v.enchantment_glint = !v.enchantment_glint)
            }
            WidgetId::VideoIndirectLightBounce => {
                self.edit_video(|v| v.indirect_light_bounce = !v.indirect_light_bounce)
            }
            WidgetId::VideoDirectionalShadowGameplay => self.edit_video(|v| {
                v.directional_shadow_gameplay = !v.directional_shadow_gameplay;
            }),
            WidgetId::VideoLazyCatchupGameplay => self.edit_video(|v| {
                v.lazy_catchup_gameplay = !v.lazy_catchup_gameplay;
            }),
            WidgetId::VideoLazyCaveMeshing => self.edit_video(|v| {
                v.lazy_cave_meshing = !v.lazy_cave_meshing;
            }),
            WidgetId::VideoRamBudget => {
                let v = &mut self.settings.video;
                let next = v.ram_budget_step(dir);
                if next == v.ram_budget_mib {
                    false
                } else {
                    v.ram_budget_mib = next;
                    v.preset = VideoPreset::Custom;
                    true
                }
            }
            WidgetId::VideoMenuBlur => {
                let v = &mut self.settings.video;
                let next = v.menu_blur_step(dir);
                if next == v.menu_background_blurriness {
                    false
                } else {
                    v.menu_background_blurriness = next;
                    v.preset = VideoPreset::Custom;
                    true
                }
            }
            WidgetId::OptionsFov => {
                // Vanilla `Options.fov` arrow step is one degree.
                let next = self.settings.fov_deg as i32 + dir;
                let next = next.clamp(30, 110) as u16;
                if next == self.settings.fov_deg {
                    false
                } else {
                    self.settings.set_fov_deg(next);
                    true
                }
            }
            WidgetId::VideoGraphicsMode => {
                vanilla_enum_step(&mut self.settings.vanilla.graphics_mode, dir, 2)
            }
            WidgetId::VideoAttackIndicator => {
                let v = &mut self.settings.vanilla;
                let next = AttackIndicator::from_id(v.attack_indicator).step(dir);
                if next.id() == v.attack_indicator {
                    false
                } else {
                    v.attack_indicator = next.id();
                    true
                }
            }
            WidgetId::VideoParticles => {
                vanilla_enum_step(&mut self.settings.vanilla.particles, dir, 2)
            }
            WidgetId::VideoPrioritizeChunkUpdates => {
                vanilla_enum_step(&mut self.settings.vanilla.prioritize_chunk_updates, dir, 2)
            }
            WidgetId::VideoSimulationDistance => {
                let range = crate::vanilla_options::SIMULATION_DISTANCE_RANGE;
                vanilla_int_step(
                    &mut self.settings.vanilla.simulation_distance,
                    dir,
                    range.0,
                    range.1,
                )
            }
            WidgetId::VideoEntityDistanceScaling => {
                let range = crate::vanilla_options::ENTITY_DISTANCE_SCALING_RANGE;
                vanilla_f64_step(
                    &mut self.settings.vanilla.entity_distance_scaling,
                    dir,
                    range.0,
                    range.1,
                    0.25,
                )
            }
            WidgetId::VideoMipmapLevels => {
                let range = crate::vanilla_options::MIPMAP_LEVELS_RANGE;
                vanilla_int_step(
                    &mut self.settings.vanilla.mipmap_levels,
                    dir,
                    range.0,
                    range.1,
                )
            }
            WidgetId::VideoBiomeBlendRadius => {
                let range = crate::vanilla_options::BIOME_BLEND_RADIUS_RANGE;
                vanilla_int_step(
                    &mut self.settings.vanilla.biome_blend_radius,
                    dir,
                    range.0,
                    range.1,
                )
            }
            WidgetId::VideoViewBobbing => flip(&mut self.settings.vanilla.view_bobbing),
            WidgetId::VideoAutosaveIndicator => {
                flip(&mut self.settings.vanilla.show_autosave_indicator)
            }
            WidgetId::VideoScreenEffectScale => vanilla_f64_step(
                &mut self.settings.vanilla.screen_effect_scale,
                dir,
                0.0,
                1.0,
                0.01,
            ),
            WidgetId::VideoFovEffectScale => vanilla_f64_step(
                &mut self.settings.vanilla.fov_effect_scale,
                dir,
                0.0,
                1.0,
                0.01,
            ),
            WidgetId::VideoGlintSpeed => {
                vanilla_f64_step(&mut self.settings.vanilla.glint_speed, dir, 0.0, 1.0, 0.01)
            }
            WidgetId::VideoGlintStrength => vanilla_f64_step(
                &mut self.settings.vanilla.glint_strength,
                dir,
                0.0,
                1.0,
                0.01,
            ),
            _ => false,
        }
    }

    pub(super) fn adjust_audio(&mut self, id: WidgetId, dir: i32) -> bool {
        match id {
            WidgetId::AudioMaster => pct_step(&mut self.settings.audio.master, dir),
            WidgetId::AudioMusic => pct_step(&mut self.settings.audio.music, dir),
            WidgetId::AudioRecord => pct_step(&mut self.settings.audio.record, dir),
            WidgetId::AudioWeather => pct_step(&mut self.settings.audio.weather, dir),
            WidgetId::AudioBlocks => pct_step(&mut self.settings.audio.blocks, dir),
            WidgetId::AudioHostile => pct_step(&mut self.settings.audio.hostile, dir),
            WidgetId::AudioFriendly => pct_step(&mut self.settings.audio.friendly, dir),
            WidgetId::AudioPlayers => pct_step(&mut self.settings.audio.players, dir),
            WidgetId::AudioAmbient => pct_step(&mut self.settings.audio.ambient, dir),
            WidgetId::AudioVoice => pct_step(&mut self.settings.audio.voice, dir),
            WidgetId::AudioDirectional => flip(&mut self.settings.audio.directional_audio),
            WidgetId::AudioMaxVolumeCap => pct_step(&mut self.settings.audio.max_volume_cap, dir),
            WidgetId::AudioMaxConcurrent => {
                let a = &mut self.settings.audio;
                a.max_concurrent_same_sound = clamp_i(
                    a.max_concurrent_same_sound as i32 + dir,
                    MIN_CONCURRENT_SAME_SOUND as i32,
                    MAX_CONCURRENT_SAME_SOUND as i32,
                );
                true
            }
            WidgetId::AudioProximityVoice => flip(&mut self.settings.audio.proximity_voice_enabled),
            WidgetId::AudioVoicePushToTalk => flip(&mut self.settings.audio.voice_push_to_talk),
            WidgetId::AudioVoiceMicMute => flip(&mut self.settings.audio.voice_mic_muted),
            _ => false,
        }
    }

    /// Shaders tab plus the visual-style toggles (incl. the audio-tab's
    /// spatial-audio switch, which lives on [`VisualStyleSettings`]).
    pub(super) fn adjust_visual(&mut self, id: WidgetId, dir: i32) -> bool {
        match id {
            WidgetId::ShadersEnabled => flip(&mut self.settings.shader_quick.shaders_enabled),
            WidgetId::VisualPreset => {
                self.settings.visual.preset = self.settings.visual.preset.step(dir);
                true
            }
            WidgetId::VisualBlocks3d => flip(&mut self.settings.visual.blocks_and_skins_3d),
            WidgetId::VisualWorldEffects => flip(&mut self.settings.visual.world_effects),
            WidgetId::VisualCameraMotion => flip(&mut self.settings.visual.camera_micro_motion),
            WidgetId::VisualNightSky => {
                flip(&mut self.settings.visual.world_effects_detail.night_sky)
            }
            WidgetId::VisualCubic3dFlora => flip(&mut self.settings.visual.cubic_3d_flora),
            WidgetId::VisualCubic3dBlocks => flip(&mut self.settings.visual.cubic_3d_blocks),
            WidgetId::VisualHybridCubicClouds => {
                flip(&mut self.settings.visual.hybrid_cubic_clouds)
            }
            WidgetId::VisualStellarNightSky => flip(&mut self.settings.visual.stellar_night_sky),
            WidgetId::AudioSpatial3d => flip(&mut self.settings.visual.spatial_audio_3d),
            _ => false,
        }
    }

    pub(super) fn adjust_qol(&mut self, id: WidgetId, dir: i32) -> bool {
        match id {
            WidgetId::QolBuiltin(index) => match index {
                0 => flip(&mut self.settings.qol_looking_at_hud),
                1 => flip(&mut self.settings.inventory_drag_controls),
                2 => flip(&mut self.settings.qol_inventory_sort),
                3 => flip(&mut self.settings.zsh_command_bar),
                _ => false,
            },
            WidgetId::CompactDebugHudSegment(index) => {
                if index >= 9 {
                    false
                } else {
                    let compact_debug_hud = &mut self.settings.qol.compact_debug_hud;
                    compact_debug_hud.enabled = true;
                    let enabled = match index {
                        0 => &mut compact_debug_hud.show_fps,
                        1 => &mut compact_debug_hud.show_coords,
                        2 => &mut compact_debug_hud.show_biome,
                        3 => &mut compact_debug_hud.show_facing,
                        4 => &mut compact_debug_hud.show_ping,
                        5 => &mut compact_debug_hud.show_mspt_tps,
                        6 => &mut compact_debug_hud.show_light_level,
                        7 => &mut compact_debug_hud.show_chunks_entities,
                        _ => &mut compact_debug_hud.show_ram,
                    };
                    *enabled = !*enabled;
                    true
                }
            }
            WidgetId::QolSmoothZoom => flip(&mut self.settings.qol.smooth_zoom),
            WidgetId::QolToolWarn => pct_step(&mut self.settings.qol.tool_warn_percent, dir),
            WidgetId::QolPreventBreak => flip(&mut self.settings.qol.prevent_tool_break),
            WidgetId::QolChatHistory => {
                let step = if dir >= 0 { 100 } else { -100 };
                let v0 = self.settings.qol.chat_history_lines as i64 + step;
                self.settings.qol.chat_history_lines =
                    (v0.clamp(MIN_CHAT_HISTORY as i64, MAX_CHAT_HISTORY as i64)) as usize;
                true
            }
            WidgetId::QolRetainChat => flip(&mut self.settings.qol.retain_chat_on_reconnect),
            WidgetId::QolCrashMode => {
                self.settings.qol.crash_report_mode = self.settings.qol.crash_report_mode.next();
                true
            }
            WidgetId::QolShowSupportLinks => flip(&mut self.settings.qol.show_support_links),
            WidgetId::QolCompactDebugHud => {
                self.settings.qol.cycle_compact_debug_hud();
                true
            }
            WidgetId::QolSubtitles => flip(&mut self.settings.qol.show_subtitles),
            WidgetId::QolAutoReconnect => {
                self.settings.qol.auto_reconnect = !self.settings.qol.auto_reconnect;
                // Toggling off mid-countdown cancels any pending redial.
                self.auto_reconnect.enabled = self.settings.qol.auto_reconnect;
                true
            }
            WidgetId::QolAutoReplenish => flip(&mut self.settings.qol.auto_replenish),
            WidgetId::QolQuickStack => flip(&mut self.settings.qol.quick_stack_nearby),
            WidgetId::QolFoodPreview => flip(&mut self.settings.qol.food_saturation_preview),
            WidgetId::QolShulkerPeek => flip(&mut self.settings.qol.shulker_tooltip_peek),
            WidgetId::QolChatScrollLock => {
                self.settings.qol.chat_scroll_lock = !self.settings.qol.chat_scroll_lock;
                // Disabling the lock drops any stale scroll offset so
                // chat returns to bottom-pinned immediately.
                self.chat_scroll.scroll_to_bottom();
                true
            }
            WidgetId::QolToasts => {
                self.settings.qol.toast_notifications = !self.settings.qol.toast_notifications;
                if !self.settings.qol.toast_notifications {
                    self.toasts.clear();
                }
                true
            }
            WidgetId::QolRecipeOverlay => flip(&mut self.settings.qol.recipe_overlay_enabled),
            _ => false,
        }
    }

    /// Controls tab: vanilla's mouse-sensitivity slider.
    pub(super) fn adjust_controls(&mut self, id: WidgetId, dir: i32) -> bool {
        match id {
            WidgetId::ControlSensitivity => {
                // Vanilla `Options.sensitivity` steps 0.01 of the raw option
                // and captions `option * 200 %`, so one key step is 2 %.
                let before = self.settings.mouse_sensitivity_pct;
                let pct = before as i32 + 2 * dir;
                self.settings
                    .set_mouse_sensitivity_pct(pct.clamp(10, 200) as u16);
                self.settings.mouse_sensitivity_pct != before
            }
            WidgetId::ControlOperatorItemsTab => {
                flip(&mut self.settings.vanilla.operator_items_tab)
            }
            WidgetId::ControlRawMouseInput => flip(&mut self.settings.vanilla.raw_mouse_input),
            WidgetId::ControlDiscreteScroll => {
                flip(&mut self.settings.vanilla.discrete_mouse_scroll)
            }
            WidgetId::ControlMouseWheel => {
                let range = crate::vanilla_options::MOUSE_WHEEL_SENSITIVITY_RANGE;
                vanilla_f64_step(
                    &mut self.settings.vanilla.mouse_wheel_sensitivity,
                    dir,
                    range.0,
                    range.1,
                    0.01,
                )
            }
            _ => false,
        }
    }

    /// Vanilla sub-screen rows (`WidgetId::VanillaOpt`): sliders step by
    /// their domain, cycles wrap — same code path as a click.
    pub(super) fn adjust_vanilla_opt(&mut self, id: WidgetId, dir: i32) -> bool {
        let WidgetId::VanillaOpt(opt) = id else {
            return false;
        };
        opt.adjust(&mut self.settings, dir)
    }

    pub(super) fn adjust_fair_play(&mut self, id: WidgetId, _dir: i32) -> bool {
        match id {
            WidgetId::FpMinimapMode => {
                self.settings.fair_play.minimap_mode = self.settings.fair_play.minimap_mode.next();
                true
            }
            WidgetId::FpCaveMap => flip(&mut self.settings.fair_play.allow_cave_map),
            WidgetId::FpMobRadar => flip(&mut self.settings.fair_play.allow_mob_radar),
            WidgetId::FpRadarScope => {
                self.settings.fair_play.player_radar_scope =
                    self.settings.fair_play.player_radar_scope.next();
                true
            }
            WidgetId::FpWaypointTeleport => {
                flip(&mut self.settings.fair_play.allow_waypoint_teleport)
            }
            WidgetId::FpAntiXray => flip(&mut self.settings.fair_play.host_anti_xray),
            WidgetId::FpHideUnderground => flip(&mut self.settings.fair_play.host_hide_underground),
            WidgetId::FpAntiFullbright => flip(&mut self.settings.fair_play.host_anti_fullbright),
            _ => false,
        }
    }

    pub(super) fn set_fps_step(&mut self, idx: usize) -> Vec<UiAction> {
        let idx = idx.min(FPS_CAP_STEPS.len() - 1);
        let next = FPS_CAP_STEPS[idx];
        let next_vsync = match next {
            crate::state::FPS_CAP_UNLIMITED => false,
            crate::state::FPS_CAP_MATCH_MONITOR => true,
            _ => self.settings.video.vsync,
        };
        if self.settings.video.fps_cap == next
            && self.settings.video.vsync == next_vsync
            && self.settings.video.preset == VideoPreset::Custom
        {
            return Vec::new();
        }
        let prior = self.settings.clone();
        self.settings.video.fps_cap = next;
        self.settings.video.vsync = next_vsync;
        self.settings.video.preset = VideoPreset::Custom;
        self.push_settings_undo(prior);
        vec![UiAction::SettingsChanged]
    }

    pub(super) fn select_tab(&mut self, tab: SettingsTab) -> Vec<UiAction> {
        self.screen = Screen::Settings(tab);
        self.focus_index = None;
        Vec::new()
    }
}

pub(super) fn clamp_i(v: i32, lo: i32, hi: i32) -> u8 {
    v.clamp(lo, hi) as u8
}

/// `!slot` — the adjust helpers' `changed` contract for bool toggles.
pub(super) fn flip(slot: &mut bool) -> bool {
    *slot = !*slot;
    true
}

/// `slot += 5 * dir` clamped to `0..=100` — volume/percent sliders.
pub(super) fn pct_step(slot: &mut u8, dir: i32) -> bool {
    *slot = clamp_i(*slot as i32 + 5 * dir, 0, 100);
    true
}

/// Step an int-range vanilla option (`fgr.f` int slider) by `dir` inside
/// `min..=max`, quantized to whole stops.
pub(super) fn vanilla_int_step(slot: &mut u8, dir: i32, min: u8, max: u8) -> bool {
    let next = clamp_i(i32::from(*slot) + dir, i32::from(min), i32::from(max));
    if next == *slot {
        false
    } else {
        *slot = next;
        true
    }
}

/// Step a continuous vanilla option (`fgr.f`/`Codec.doubleRange` slider)
/// by `dir` inside `min..=max` at `step` resolution. The value is rounded
/// to three decimals so repeated steps land on the same stops vanilla's
/// slider does instead of drifting.
pub(super) fn vanilla_f64_step(slot: &mut f64, dir: i32, min: f64, max: f64, step: f64) -> bool {
    let next = ((*slot + f64::from(dir) * step) * 1000.0).round() / 1000.0;
    let next = next.clamp(min, max);
    if next == *slot {
        false
    } else {
        *slot = next;
        true
    }
}

/// Cycle a `0..=max` int-enum vanilla option (the `fgr.e`
/// `Codec.INT.xmap` shape) with `CycleButton` wrapping.
pub(super) fn vanilla_enum_step(slot: &mut u8, dir: i32, max: u8) -> bool {
    let span = i32::from(max) + 1;
    *slot = (i32::from(*slot) + dir).rem_euclid(span) as u8;
    true
}
