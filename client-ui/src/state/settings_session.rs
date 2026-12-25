// SPDX-License-Identifier: LGPL-3.0-or-later
//! Every player-facing setting plus the settings undo/redo session.

use super::language::LanguageSetting;
use super::screens::normalize_locale_code;
use super::settings_audio::AudioSettings;
use super::settings_qol::{FairPlaySettings, QolSettings};
use super::settings_video::VideoSettings;
use super::settings_visual::{
    KeyBindings, ShaderQuickSettings, VisualStyleSettings,
    KEYBIND_MEGU_CLAIMS, KEYBIND_MEGU_CLAIMS_DEFAULT, KEYBIND_VOICE_MUTE,
    KEYBIND_VOICE_MUTE_DEFAULT, KEYBIND_VOICE_PTT, KEYBIND_VOICE_PTT_DEFAULT,
};
use crate::vanilla_options::VanillaOptions;
use megu_core::i18n::BuiltinLocale;

/// Everything the settings screens can change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiSettings {
    pub video: VideoSettings,
    pub fullscreen: bool,
    pub mouse_invert_y: bool,
    pub gamma_pct: u16,
    /// `0` = automatic, `1..=4` are fixed UI scale factors.
    pub gui_scale: u8,
    pub keys: KeyBindings,
    /// Bindings outside the legacy [`KeyBindings`] slots — the rest of the
    /// vanilla 1.21.1 action set plus every registered mod `KeyMapping`,
    /// keyed by canonical `key.*` translation key. Mirrors the persisted
    /// `client-app` `extra_keybinds` map 1:1; the host syncs both ways.
    pub extra_keybinds: std::collections::BTreeMap<String, String>,
    pub audio: AudioSettings,
    pub shader_quick: ShaderQuickSettings,
    pub qol: QolSettings,
    /// Camera field of view in degrees (`30..=110`).
    pub fov_deg: u16,
    /// Mouse sensitivity as the percent vanilla's options screen prints next
    /// to the slider (`10..=200`; `100` is the vanilla default). Vanilla
    /// stores `Options.sensitivity` as `percent / 200` and shows it as
    /// `option * 200 %`, so this percent is already `2 ×` the raw option;
    /// vanilla's `0 %` ("too slow") position is floored at `10` here so the
    /// camera never freezes. The degrees-per-pixel curve itself lives with
    /// the camera in `megu_client_gpu` (`vanilla_mouse_deg_per_px`).
    pub mouse_sensitivity_pct: u16,
    /// Zoom divisor in tenths (`15..=100`, where 40 = 4.0x).
    pub zoom_divisor_tenths: u16,
    /// Built-in Jade-style looking-at HUD, yielded when Jade is installed.
    /// `false` by default so the out-of-box HUD is pure vanilla.
    pub qol_looking_at_hud: bool,
    /// Built-in inventory drag controls, yielded when an external
    /// drag-controls mod is installed. `false` by default — Mouse Tweaks
    /// owns this interaction in vanilla-modded play.
    pub inventory_drag_controls: bool,
    /// Built-in inventory sorting, yielded when Inventory Sort is
    /// installed. `false` by default — vanilla 1.21.1 has no sort key.
    pub qol_inventory_sort: bool,
    /// Zsh-style command bar with ghost completions and 8x8 inline badges.
    /// `false` by default — vanilla's chat/command field is the default.
    pub zsh_command_bar: bool,
    /// Generated PLaMo 3 auto-translation resource pack enabled.
    pub plamo_auto_translation_pack: bool,
    pub fair_play: FairPlaySettings,
    pub language: LanguageSetting,
    /// Full-fidelity locale selection (16 Tier-1 built-ins); the legacy
    /// [`LanguageSetting`] above stays synchronized for backward
    /// compatibility — `ja_jp` maps to `Japanese`, `en_us` to
    /// `English`, every other locale reports `Auto`.
    pub locale: BuiltinLocale,
    /// Full Vanilla locale code (covering all 145 official `pack.mcmeta`
    /// locales such as `"en_gb"`, `"uk_ua"`, `"tok"`, `"lol_us"`). When
    /// `None`, falls back to [`Self::locale`] / [`Self::language`].
    pub locale_code: Option<String>,
    /// Visual-style preset and the four OFF/ON experience toggles.
    pub visual: VisualStyleSettings,
    /// The vanilla `Options` fields owned by the five options
    /// sub-screens (`fri`/`frf`/`frb`/`fra`/`fsz`), persisted through
    /// `options.txt`'s own key/value codec.
    pub vanilla: VanillaOptions,
    /// Optional local custom skin PNG path (`None` = Mojang/default skin).
    pub custom_skin_path: Option<String>,
    /// Player arm model override (`"auto"`, `"wide"`, or `"slim"`).
    pub skin_model: String,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            video: VideoSettings::default(),
            fullscreen: false,
            mouse_invert_y: false,
            gamma_pct: 100,
            gui_scale: 0,
            keys: KeyBindings::default(),
            extra_keybinds: Self::builtin_extra_keybinds(),
            audio: AudioSettings::default(),
            shader_quick: ShaderQuickSettings::default(),
            qol: QolSettings::default(),
            fov_deg: 70,
            mouse_sensitivity_pct: 100,
            zoom_divisor_tenths: 40,
            qol_looking_at_hud: false,
            inventory_drag_controls: false,
            qol_inventory_sort: false,
            zsh_command_bar: false,
            plamo_auto_translation_pack: false,
            fair_play: FairPlaySettings::default(),
            language: LanguageSetting::Auto,
            locale: BuiltinLocale::EnUs,
            locale_code: None,
            visual: VisualStyleSettings::default(),
            vanilla: VanillaOptions::default(),
            custom_skin_path: None,
            skin_model: "auto".to_owned(),
        }
    }
}

impl UiSettings {
    /// The bindings installed outside the legacy [`KeyBindings`] seventeen:
    /// Megu's own actions that ship with a real default key, so
    /// [`KEYBIND_MEGU_CLAIMS`] is live out of the box and `Reset All`
    /// restores it instead of leaving the action bound to nothing.
    ///
    /// [`KEYBIND_VOICE_PTT`] and [`KEYBIND_VOICE_MUTE`] are registered the
    /// same way but stay inert while `Proximity Voice` is off — the
    /// default binding exists so a player who opts in needs no trip
    /// through the Key Binds list first.
    pub fn builtin_extra_keybinds() -> std::collections::BTreeMap<String, String> {
        std::collections::BTreeMap::from([
            (
                KEYBIND_MEGU_CLAIMS.to_owned(),
                KEYBIND_MEGU_CLAIMS_DEFAULT.to_owned(),
            ),
            (
                KEYBIND_VOICE_PTT.to_owned(),
                KEYBIND_VOICE_PTT_DEFAULT.to_owned(),
            ),
            (
                KEYBIND_VOICE_MUTE.to_owned(),
                KEYBIND_VOICE_MUTE_DEFAULT.to_owned(),
            ),
        ])
    }
}

/// Replace the first `key:` line of an `options.txt` body in place, or
/// append it when absent — the preserve-everything-else merge step for
/// keys [`UiSettings`] owns outside [`VanillaOptions`].
pub(super) fn options_txt_upsert(body: &str, key: &str, value: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut replaced = false;
    for line in body.lines() {
        if !replaced && line.split_once(':').is_some_and(|(k, _)| k.trim() == key) {
            lines.push(format!("{key}:{value}"));
            replaced = true;
        } else {
            lines.push(line.to_string());
        }
    }
    if !replaced {
        lines.push(format!("{key}:{value}"));
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

impl UiSettings {
    /// Effective camera FOV in degrees, bounded even if a public field was set directly.
    pub fn fov_f32(&self) -> f32 {
        self.fov_deg.clamp(30, 110) as f32
    }

    /// Effective mouse sensitivity multiplier (`0.10..=2.00`) — the slider
    /// percent relative to vanilla's `100 %` default, which is also
    /// [`Self::mouse_sensitivity_option`]`× 2`. The camera turns it back into
    /// the raw vanilla option before applying the cubic degrees-per-pixel
    /// curve.
    pub fn mouse_sensitivity_f32(&self) -> f32 {
        self.mouse_sensitivity_pct.clamp(10, 200) as f32 / 100.0
    }

    /// Vanilla `Options.sensitivity` value the slider percent stands for
    /// (`0.05..=1.0`, `100 %` = the vanilla `0.5` default) — the argument
    /// `megu_client_gpu::vanilla_mouse_deg_per_px` expects.
    pub fn mouse_sensitivity_option(&self) -> f32 {
        self.mouse_sensitivity_pct.clamp(10, 200) as f32 / 200.0
    }

    /// Effective camera zoom divisor (`1.5..=10.0`).
    pub fn zoom_divisor_f32(&self) -> f32 {
        self.zoom_divisor_tenths.clamp(15, 100) as f32 / 10.0
    }

    /// `options.txt` import for the five vanilla options sub-screens.
    /// Every key goes through [`VanillaOptions`] except the two that
    /// alias state Megu already owns — `showSubtitles` rides
    /// [`QolSettings::show_subtitles`] and `menuBackgroundBlurriness`
    /// rides [`VideoSettings::menu_background_blurriness`] — handled
    /// here so each option keeps exactly one source of truth.
    pub fn apply_options_txt(&mut self, text: &str) -> bool {
        let mut applied = false;
        for line in text.lines() {
            let line = line.trim();
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let value = value.trim().trim_matches('"');
            match key.trim() {
                "showSubtitles" => {
                    self.qol.show_subtitles = value.eq_ignore_ascii_case("true");
                    applied = true;
                }
                "menuBackgroundBlurriness" => {
                    if let Ok(v) = value.trim_matches('"').parse::<u32>() {
                        self.video.menu_background_blurriness = v.min(10);
                        applied = true;
                    }
                }
                "lang" => {
                    if let Some(code) = normalize_locale_code(value) {
                        self.locale_code = Some(code.clone());
                        if let Some(locale) = megu_core::i18n::parse_locale_code(&code) {
                            self.locale = locale;
                            self.language = match locale {
                                BuiltinLocale::EnUs => LanguageSetting::English,
                                BuiltinLocale::JaJp => LanguageSetting::Japanese,
                                _ => LanguageSetting::Auto,
                            };
                        } else {
                            self.locale = BuiltinLocale::EnUs;
                            self.language = LanguageSetting::Auto;
                        }
                        applied = true;
                    }
                }
                _ => {}
            }
        }
        // The opt-in Proximity Voice block's three Megu extension keys;
        // absent from a vanilla file, which leaves the shipped
        // `false` / `true` / `false` defaults in place.
        for line in text.lines() {
            let Some((key, value)) = line.trim().split_once(':') else {
                continue;
            };
            if crate::vanilla_options::apply_megu_voice_pair(
                &mut self.audio,
                key.trim(),
                value.trim(),
            ) {
                applied = true;
            }
        }
        self.vanilla.apply_options_txt(text) || applied
    }

    /// `options.txt` export for the five vanilla options sub-screens:
    /// [`VanillaOptions::merge_options_txt`] plus the aliased keys
    /// (`showSubtitles`, `menuBackgroundBlurriness`, `lang`) and the three
    /// proximity-voice extension keys, replacing owned keys in place and
    /// preserving everything else.
    pub fn merge_options_txt(&self, existing: &str) -> String {
        let mut body = self.vanilla.merge_options_txt(existing);
        body = options_txt_upsert(
            &body,
            "showSubtitles",
            if self.qol.show_subtitles {
                "true"
            } else {
                "false"
            },
        );
        body = options_txt_upsert(
            &body,
            "menuBackgroundBlurriness",
            &self.video.menu_background_blurriness.to_string(),
        );
        for (key, value) in crate::vanilla_options::megu_voice_options_txt_lines(&self.audio) {
            body = options_txt_upsert(&body, &key, &value);
        }
        options_txt_upsert(&body, "lang", self.active_locale_code())
    }

    /// Canonical lowercase Vanilla locale code (`"en_us"`, `"ja_jp"`, `"uk_ua"`, ...).
    pub fn active_locale_code(&self) -> &str {
        if let Some(code) = self.locale_code.as_deref() {
            if !code.is_empty() {
                return code;
            }
        }
        if self.locale == BuiltinLocale::EnUs && self.language == LanguageSetting::Japanese {
            return "ja_jp";
        }
        self.locale.code()
    }

    pub fn set_fov_deg(&mut self, value: u16) {
        self.fov_deg = value.clamp(30, 110);
    }

    pub fn set_mouse_sensitivity_pct(&mut self, value: u16) {
        self.mouse_sensitivity_pct = value.clamp(10, 200);
    }

    pub fn set_zoom_divisor_tenths(&mut self, value: u16) {
        self.zoom_divisor_tenths = value.clamp(15, 100);
    }

    /// Enable the built-in looking-at HUD only if Jade does not own it.
    pub fn builtin_looking_at_hud_active(&self, jade_installed: bool) -> bool {
        self.qol_looking_at_hud && !jade_installed
    }

    /// Enable the built-in drag behavior only if an external drag-controls mod does not own it.
    pub fn builtin_inventory_drag_controls_active(
        &self,
        external_drag_controls_installed: bool,
    ) -> bool {
        self.inventory_drag_controls && !external_drag_controls_installed
    }

    /// Enable the built-in sorting only if Inventory Sort does not own it.
    pub fn builtin_inventory_sort_active(&self, inventory_sort_installed: bool) -> bool {
        self.qol_inventory_sort && !inventory_sort_installed
    }

    /// Built-in hotbar refill runs only when the player opted in AND no
    /// dedicated inventory-management mod owns
    /// the feature AND the joined server is not fair-play strict —
    /// inventory automation on a strict server trips Watchdog/Grim-style
    /// anti-cheat, so Megu yields automatically.
    pub fn builtin_auto_replenish_active(
        &self,
        inventory_mod_installed: bool,
        fair_play_strict: bool,
    ) -> bool {
        self.qol.auto_replenish && !inventory_mod_installed && !fair_play_strict
    }

    /// Built-in Quick Stack runs only when the player opted in AND no
    /// dedicated inventory mod owns it AND the joined server is not
    /// fair-play strict (same anti-cheat yield as
    /// [`builtin_auto_replenish_active`](Self::builtin_auto_replenish_active)).
    pub fn builtin_quick_stack_active(
        &self,
        inventory_mod_installed: bool,
        fair_play_strict: bool,
    ) -> bool {
        self.qol.quick_stack_nearby && !inventory_mod_installed && !fair_play_strict
    }

    /// Built-in food-value preview runs only when the player opted in
    /// AND a dedicated food-stats mod does not already own the tooltip —
    /// a modded client sees exactly one hunger preview, never two.
    pub fn builtin_food_preview_active(&self, mod_installed: bool) -> bool {
        self.qol.food_saturation_preview && !mod_installed
    }
}

// ---------------------------------------------------------------------------
// Settings session transaction (undo/redo + per-item revert + guarded reset)
// ---------------------------------------------------------------------------

/// A point-in-time copy of every player-facing setting.
pub type SettingsSnapshot = UiSettings;

/// Hard cap on the undo/redo history kept per settings session.
pub const SETTINGS_SESSION_UNDO_CAP: usize = 64;

/// Identifies one revertable setting for dirty tracking and
/// [`UiState::revert_single_setting`]. `Language` deliberately covers
/// both [`UiSettings::language`] and [`UiSettings::locale`] so the two
/// synchronized fields always move together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingKey {
    VideoPreset,
    VideoViewDistance,
    VideoLod,
    VideoGpuBackend,
    VideoFpsCap,
    VideoBackgroundFps,
    VideoVsync,
    VideoSmoothLighting,
    VideoClouds,
    VideoEntityShadows,
    VideoComfortExposure,
    VideoDynamicLights,
    VideoEnchantmentGlint,
    VideoIndirectLightBounce,
    VideoDirectionalShadowGameplay,
    VideoLazyCatchupGameplay,
    VideoLazyCaveMeshing,
    VideoRamBudget,
    /// Vanilla `Options.menuBackgroundBlurriness` (`0..=10`).
    VideoMenuBlur,
    /// Vanilla `Options.graphicsMode` (`Fast`/`Fancy`/`Fabulous!`).
    VideoGraphicsMode,
    /// Vanilla `Options.attackIndicator` (`ffx`).
    VideoAttackIndicator,
    /// Vanilla `Options.particles` (`fgt`).
    VideoParticles,
    /// Vanilla `Options.prioritizeChunkUpdates` (`fgv`).
    VideoPrioritizeChunkUpdates,
    /// Vanilla `Options.simulationDistance` (`5..=32`).
    VideoSimulationDistance,
    /// Vanilla `Options.entityDistanceScaling` (`0.5..=5.0`).
    VideoEntityDistanceScaling,
    /// Vanilla `Options.mipmapLevels` (`0..=4`).
    VideoMipmapLevels,
    /// Vanilla `Options.biomeBlendRadius` (`0..=7`).
    VideoBiomeBlendRadius,
    /// Vanilla `Options.bobView`.
    VideoViewBobbing,
    /// Vanilla `Options.autosaveIndicator`.
    VideoAutosaveIndicator,
    /// Vanilla `Options.screenEffectScale` — the accessibility slider that
    /// aliases [`UiSettings::vanilla`]'s own field.
    VideoScreenEffectScale,
    /// Vanilla `Options.fovEffectScale`.
    VideoFovEffectScale,
    /// Vanilla `Options.glintSpeed`.
    VideoGlintSpeed,
    /// Vanilla `Options.glintStrength`.
    VideoGlintStrength,
    DisplayFullscreen,
    DisplayInvertY,
    DisplayGamma,
    DisplayGuiScale,
    KeyBindings,
    /// Vanilla `Options.operatorItemsTab`.
    ControlOperatorItemsTab,
    /// Vanilla `Options.rawMouseInput`.
    ControlRawMouseInput,
    /// Vanilla `Options.mouseWheelSensitivity`.
    ControlMouseWheelSensitivity,
    /// Vanilla `Options.discrete_mouse_scroll`.
    ControlDiscreteMouseScroll,
    /// Vanilla `Options.toggleCrouch`.
    ControlToggleCrouch,
    /// Vanilla `Options.toggleSprint`.
    ControlToggleSprint,
    /// Vanilla `Options.autoJump`.
    ControlAutoJump,
    AudioMaster,
    AudioMusic,
    /// `soundCategory.record` (`avq.c`).
    AudioRecord,
    /// `soundCategory.weather` (`avq.d`).
    AudioWeather,
    AudioBlocks,
    AudioHostile,
    AudioFriendly,
    /// `soundCategory.player` (`avq.h`).
    AudioPlayers,
    /// `soundCategory.ambient` (`avq.i`).
    AudioAmbient,
    /// `soundCategory.voice` (`avq.j`).
    AudioVoice,
    /// `Options.directionalAudio`.
    AudioDirectional,
    AudioMaxVolumeCap,
    AudioMaxConcurrentSameSound,
    AudioSpatial3d,
    /// `Proximity Voice` (`VCR1`) master switch.
    AudioProximityVoice,
    /// `Voice Mode` — PTT vs Voice Activity.
    AudioVoicePushToTalk,
    /// `Microphone` — Active vs Muted.
    AudioVoiceMicMute,
    ShadersEnabled,
    VisualStylePreset,
    ExternalShaderPack,
    BlocksAndSkins3d,
    WorldEffects,
    WorldEffectsDetail,
    CameraMicroMotion,
    Cubic3dFlora,
    Cubic3dBlocks,
    HybridCubicClouds,
    StellarNightSky,
    FovDeg,
    MouseSensitivityPct,
    ZoomDivisorTenths,
    QolLookingAtHud,
    QolInventoryDragControls,
    QolInventorySort,
    ZshCommandBar,
    QolSmoothZoom,
    QolToolWarnPercent,
    QolPreventToolBreak,
    QolChatHistoryLines,
    QolRetainChatOnReconnect,
    QolCrashReportMode,
    QolShowSupportLinks,
    QolCompactDebugHud,
    QolShowSubtitles,
    QolAutoReconnect,
    QolAutoReplenish,
    QolQuickStack,
    QolFoodPreview,
    QolShulkerPeek,
    QolChatScrollLock,
    QolToastNotifications,
    QolRecipeOverlay,
    FpMinimapMode,
    FpAllowCaveMap,
    FpAllowMobRadar,
    FpPlayerRadarScope,
    FpAllowWaypointTeleport,
    FpHostAntiXray,
    FpHostHideUnderground,
    FpHostAntiFullbright,
    Language,
}

/// The open-settings-session bookkeeping: the snapshot taken on entry
/// plus the bounded undo/redo history built by edits inside the
/// session. Even a confirmed reset-to-defaults stays one Undo away.
#[derive(Clone, Debug, Default)]
pub struct SettingsTransaction {
    /// What the settings looked like when `Screen::Settings(_)` opened.
    pub opened_snapshot: SettingsSnapshot,
    /// Prior states, oldest first; drops the front past
    /// [`SETTINGS_SESSION_UNDO_CAP`].
    pub undo_stack: Vec<SettingsSnapshot>,
    /// States recoverable via redo; cleared by every fresh edit.
    pub redo_stack: Vec<SettingsSnapshot>,
}

/// Declare every revertable setting exactly once: its [`SettingKey`]
/// name plus the [`UiSettings`] field path(s) that key owns.
///
/// Both [`SettingsTransaction`] queries are generated from this single
/// list — "does this field still match the session-open snapshot?"
/// (`field_equal`) and "put this field back" (`restore_field`) — so a
/// key can never compare in one direction and restore in the other, and
/// adding a setting is a one-line change. Keys owning more than one
/// field (`Language` moves `language`, `locale`, and `locale_code`
/// together) list every path in brackets.
macro_rules! setting_fields {
    ($( $key:ident => [ $( $($field:ident).+ ),+ $(,)? ] ),+ $(,)?) => {
        impl SettingsTransaction {
            /// `true` when `key`'s field(s) in `current` equal the
            /// session-open snapshot.
            pub(super) fn field_equal(&self, current: &UiSettings, key: SettingKey) -> bool {
                let opened = &self.opened_snapshot;
                match key {
                    $(
                        SettingKey::$key => {
                            let mut eq = true;
                            $( eq &= current.$($field).+ == opened.$($field).+; )+
                            eq
                        }
                    )+
                }
            }

            /// Put `key`'s field(s) in `current` back to the
            /// session-open snapshot.
            pub(super) fn restore_field(&self, current: &mut UiSettings, key: SettingKey) {
                let opened = &self.opened_snapshot;
                match key {
                    $(
                        SettingKey::$key => {
                            $( current.$($field).+ = opened.$($field).+.clone(); )+
                        }
                    )+
                }
            }
        }
    };
}

setting_fields! {
    VideoPreset                    => [video.preset],
    VideoViewDistance              => [video.view_distance],
    VideoLod                       => [video.lod],
    VideoGpuBackend                => [video.gpu_backend],
    VideoFpsCap                    => [video.fps_cap],
    VideoBackgroundFps             => [video.background_fps],
    VideoVsync                     => [video.vsync],
    VideoSmoothLighting            => [video.smooth_lighting],
    VideoClouds                    => [video.clouds],
    VideoEntityShadows             => [video.entity_shadows],
    VideoComfortExposure           => [video.comfort_exposure],
    VideoDynamicLights             => [video.dynamic_lights],
    VideoEnchantmentGlint          => [video.enchantment_glint],
    VideoIndirectLightBounce       => [video.indirect_light_bounce],
    VideoDirectionalShadowGameplay => [video.directional_shadow_gameplay],
    VideoLazyCatchupGameplay       => [video.lazy_catchup_gameplay],
    VideoLazyCaveMeshing           => [video.lazy_cave_meshing],
    VideoRamBudget                 => [video.ram_budget_mib],
    VideoMenuBlur                  => [video.menu_background_blurriness],
    VideoGraphicsMode              => [vanilla.graphics_mode],
    VideoAttackIndicator           => [vanilla.attack_indicator],
    VideoParticles                 => [vanilla.particles],
    VideoPrioritizeChunkUpdates    => [vanilla.prioritize_chunk_updates],
    VideoSimulationDistance        => [vanilla.simulation_distance],
    VideoEntityDistanceScaling     => [vanilla.entity_distance_scaling],
    VideoMipmapLevels              => [vanilla.mipmap_levels],
    VideoBiomeBlendRadius          => [vanilla.biome_blend_radius],
    VideoViewBobbing               => [vanilla.view_bobbing],
    VideoAutosaveIndicator         => [vanilla.show_autosave_indicator],
    VideoScreenEffectScale         => [vanilla.screen_effect_scale],
    VideoFovEffectScale            => [vanilla.fov_effect_scale],
    VideoGlintSpeed                => [vanilla.glint_speed],
    VideoGlintStrength             => [vanilla.glint_strength],
    DisplayFullscreen              => [fullscreen],
    DisplayInvertY                 => [mouse_invert_y],
    DisplayGamma                   => [gamma_pct],
    DisplayGuiScale                => [gui_scale],
    KeyBindings                    => [keys],
    ControlOperatorItemsTab        => [vanilla.operator_items_tab],
    ControlRawMouseInput           => [vanilla.raw_mouse_input],
    ControlMouseWheelSensitivity   => [vanilla.mouse_wheel_sensitivity],
    ControlDiscreteMouseScroll     => [vanilla.discrete_mouse_scroll],
    ControlToggleCrouch            => [vanilla.toggle_crouch],
    ControlToggleSprint            => [vanilla.toggle_sprint],
    ControlAutoJump                => [vanilla.auto_jump],
    AudioMaster                    => [audio.master],
    AudioMusic                     => [audio.music],
    AudioRecord                    => [audio.record],
    AudioWeather                   => [audio.weather],
    AudioBlocks                    => [audio.blocks],
    AudioHostile                   => [audio.hostile],
    AudioFriendly                  => [audio.friendly],
    AudioPlayers                   => [audio.players],
    AudioAmbient                   => [audio.ambient],
    AudioVoice                     => [audio.voice],
    AudioDirectional               => [audio.directional_audio],
    AudioMaxVolumeCap              => [audio.max_volume_cap],
    AudioMaxConcurrentSameSound    => [audio.max_concurrent_same_sound],
    AudioSpatial3d                 => [visual.spatial_audio_3d],
    AudioProximityVoice            => [audio.proximity_voice_enabled],
    AudioVoicePushToTalk           => [audio.voice_push_to_talk],
    AudioVoiceMicMute              => [audio.voice_mic_muted],
    ShadersEnabled                 => [shader_quick.shaders_enabled],
    VisualStylePreset              => [visual.preset],
    ExternalShaderPack             => [visual.external_shader_pack_name],
    BlocksAndSkins3d               => [visual.blocks_and_skins_3d],
    WorldEffects                   => [visual.world_effects],
    WorldEffectsDetail             => [visual.world_effects_detail],
    CameraMicroMotion              => [visual.camera_micro_motion],
    Cubic3dFlora                   => [visual.cubic_3d_flora],
    Cubic3dBlocks                  => [visual.cubic_3d_blocks],
    HybridCubicClouds              => [visual.hybrid_cubic_clouds],
    StellarNightSky                => [visual.stellar_night_sky],
    FovDeg                         => [fov_deg],
    MouseSensitivityPct            => [mouse_sensitivity_pct],
    ZoomDivisorTenths              => [zoom_divisor_tenths],
    QolLookingAtHud                => [qol_looking_at_hud],
    QolInventoryDragControls       => [inventory_drag_controls],
    QolInventorySort               => [qol_inventory_sort],
    ZshCommandBar                  => [zsh_command_bar],
    QolSmoothZoom                  => [qol.smooth_zoom],
    QolToolWarnPercent             => [qol.tool_warn_percent],
    QolPreventToolBreak            => [qol.prevent_tool_break],
    QolChatHistoryLines            => [qol.chat_history_lines],
    QolRetainChatOnReconnect       => [qol.retain_chat_on_reconnect],
    QolCrashReportMode             => [qol.crash_report_mode],
    QolShowSupportLinks            => [qol.show_support_links],
    QolCompactDebugHud             => [qol.compact_debug_hud],
    QolShowSubtitles               => [qol.show_subtitles],
    QolAutoReconnect               => [qol.auto_reconnect],
    QolAutoReplenish               => [qol.auto_replenish],
    QolQuickStack                  => [qol.quick_stack_nearby],
    QolFoodPreview                 => [qol.food_saturation_preview],
    QolShulkerPeek                 => [qol.shulker_tooltip_peek],
    QolChatScrollLock              => [qol.chat_scroll_lock],
    QolToastNotifications          => [qol.toast_notifications],
    QolRecipeOverlay               => [qol.recipe_overlay_enabled],
    FpMinimapMode                  => [fair_play.minimap_mode],
    FpAllowCaveMap                 => [fair_play.allow_cave_map],
    FpAllowMobRadar                => [fair_play.allow_mob_radar],
    FpPlayerRadarScope             => [fair_play.player_radar_scope],
    FpAllowWaypointTeleport        => [fair_play.allow_waypoint_teleport],
    FpHostAntiXray                 => [fair_play.host_anti_xray],
    FpHostHideUnderground          => [fair_play.host_hide_underground],
    FpHostAntiFullbright           => [fair_play.host_anti_fullbright],
    Language                       => [language, locale, locale_code],
}
