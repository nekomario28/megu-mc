// SPDX-License-Identifier: LGPL-3.0-or-later
//! Client UI screen state machine and input router.
//!
//! [`UiState`] owns *what* is on screen — the current [`Screen`], every
//! player-facing setting, navigation history, modal state, and the small
//! per-screen working state (invite codes, join field, pending mod-sync
//! consent, crash report). [`crate::layout::layout_screen`] decides *where*
//! everything sits; this module decides *what happens* when input arrives.
//!
//! Input is deliberately device-agnostic: [`UiInputEvent`] covers mouse
//! clicks, keys, typed characters, and gamepad buttons, and
//! [`UiState::handle_input`] maps all of them onto the same
//! [`UiAction`]s. Widgets that only change settings mutate
//! [`UiState::settings`] in place and report [`UiAction::SettingsChanged`];
//! anything the embedding app must act on (navigation, clipboard, network
//! join, mod install, crash submit) is a dedicated action — so the UI can
//! never e.g. send a crash report without the app routing
//! [`UiAction::SubmitCrashReport`] itself, and that action is only ever
//! produced after the explicit `"Send OK?"` confirmation modal.
//!
//! All copy is bilingual-ready: [`UiLang`] selects English or Japanese and
//! every label goes through [`tr`]. The built-in bitmap font covers ASCII,
//! so Japanese strings render as fallback glyphs in the software
//! rasterizer — the string data stays correct for richer GPU atlases.

use megu_core::crash_report::CrashContext;
use megu_core::i18n::{ALL_BUILTIN_LOCALES, BuiltinLocale, I18nCatalog, UiTextKey};
use megu_core::sys_metrics::{CpuSampler, sample_host_metrics};

/// Neutral public name for the core compact telemetry overlay configuration.
pub type CompactDebugHudConfig = megu_core::sys_metrics::MiniHudConfig;
/// Neutral public name for the core compact telemetry overlay frame data.
pub type CompactDebugHudData = megu_core::sys_metrics::MiniHudData;
/// Neutral public name for the core compact telemetry overlay anchor.
pub type CompactDebugHudAnchor = megu_core::sys_metrics::MiniHudAnchor;
use std::collections::HashMap;

use crate::draw::UiRect;
use crate::layout;
use crate::vanilla_options::{VanillaOpt, VanillaOptions};

// ---------------------------------------------------------------------------
// Language
// ---------------------------------------------------------------------------

/// Resolved display language.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UiLang {
    /// English labels.
    #[default]
    En,
    /// Japanese labels (rendered with fallback glyphs until a CJK atlas is
    /// wired in; the strings themselves are complete).
    Ja,
}

/// The player's language *preference* (`Auto` resolves to [`UiLang::En`]
/// deterministically — there is no OS locale dependency in this crate).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LanguageSetting {
    /// Follow the (deterministic) built-in default: English.
    #[default]
    Auto,
    /// Always English.
    English,
    /// Always Japanese.
    Japanese,
}

impl LanguageSetting {
    /// All selectable values, in cycle order.
    pub const ALL: [Self; 3] = [Self::Auto, Self::English, Self::Japanese];

    pub fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }

    fn index(self) -> usize {
        match self {
            Self::Auto => 0,
            Self::English => 1,
            Self::Japanese => 2,
        }
    }

    /// The language actually used for rendering.
    pub const fn resolve(self) -> UiLang {
        match self {
            Self::Auto | Self::English => UiLang::En,
            Self::Japanese => UiLang::Ja,
        }
    }

    pub const fn label_en(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::English => "English",
            Self::Japanese => "Japanese",
        }
    }
}

/// Bilingual label selection: `tr(lang, "English text", "日本語テキスト")`.
pub fn tr<'a>(lang: UiLang, en: &'a str, ja: &'a str) -> &'a str {
    match lang {
        UiLang::En => en,
        UiLang::Ja => ja,
    }
}

// ---------------------------------------------------------------------------
// Screens and tabs
// ---------------------------------------------------------------------------

/// Which settings tab is visible.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsTab {
    /// Preset, view distance, LOD, GPU backend, FPS cap, background FPS,
    /// VSync, smooth lighting.
    #[default]
    Video,
    /// Per-source volumes plus the max-volume limiter and sound
    /// coalescing caps.
    Audio,
    /// Shaderpack controls and the host shader options editor.
    Shaders,
    /// Quality-of-life: zoom, tool-durability warnings, chat history,
    /// crash-report mode.
    Qol,
    /// Opt-in host fair-play switches for worlds this client hosts.
    FairPlay,
    /// UI language.
    Language,
    /// Rebindable gameplay controls.
    Controls,
    /// `SkinCustomizationScreen` — vanilla grid entry, not a Megu tab.
    SkinCustomization,
    /// `OnlineOptionsScreen` — vanilla grid entry, not a Megu tab.
    Online,
    /// `ChatOptionsScreen` — vanilla grid entry, not a Megu tab.
    ChatSettings,
    /// `AccessibilityOptionsScreen` — vanilla grid entry, not a Megu tab.
    AccessibilitySettings,
    /// `TelemetryInfoScreen` — vanilla grid entry, not a Megu tab.
    Telemetry,
}

impl SettingsTab {
    /// Megu-exclusive settings tabs, left to right (`Megu Settings...`).
    /// Pure-Vanilla pages (`Language`, `Controls`, `SkinCustomization`,
    /// `Online`, `ChatSettings`, `AccessibilitySettings`, `Telemetry`) live
    /// exclusively under the Vanilla `OptionsScreen` grid and never mix into
    /// Megu Settings.
    pub const ALL: [Self; 5] = [
        Self::Video,
        Self::Audio,
        Self::Shaders,
        Self::Qol,
        Self::FairPlay,
    ];

    pub fn label(self, lang: UiLang) -> &'static str {
        match self {
            Self::Video => tr(lang, "Video", "ビデオ"),
            Self::Audio => tr(lang, "Audio", "サウンド"),
            Self::Shaders => tr(lang, "Shaders", "シェーダ"),
            Self::Qol => tr(lang, "QoL", "QoL"),
            Self::FairPlay => tr(lang, "Fair-Play", "フェア"),
            Self::Language => tr(lang, "Language", "言語"),
            Self::Controls => tr(lang, "Controls", "操作設定"),
            Self::SkinCustomization => tr(lang, "Skin Customization...", "スキンのカスタマイズ..."),
            Self::Online => tr(lang, "Online...", "オンライン..."),
            Self::ChatSettings => tr(lang, "Chat Settings...", "チャット設定..."),
            Self::AccessibilitySettings => tr(lang, "Accessibility Settings...", "ユーザー補助..."),
            Self::Telemetry => tr(lang, "Telemetry...", "テレメトリー..."),
        }
    }
}

/// The four categories that own a vanilla 1.21.1 sub-screen —
/// `VideoSettingsScreen`, `SoundOptionsScreen`, `ControlsScreen`,
/// `LanguageSelectScreen`. Megu's shader, QoL and fair-play pages have no
/// vanilla counterpart, so the type makes "vanilla sub-screen for a Megu
/// page" unrepresentable and keeps the predicate in one place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VanillaPage {
    Video,
    Audio,
    Controls,
    Language,
    SkinCustomization,
    Online,
    ChatSettings,
    AccessibilitySettings,
    Telemetry,
}

impl VanillaPage {
    /// The vanilla sub-screen for `tab`, or `None` when `tab` is one of
    /// Megu's own pages (those always render the tab strip).
    pub const fn of(tab: SettingsTab) -> Option<Self> {
        match tab {
            SettingsTab::Video => Some(Self::Video),
            SettingsTab::Audio => Some(Self::Audio),
            SettingsTab::Controls => Some(Self::Controls),
            SettingsTab::Language => Some(Self::Language),
            SettingsTab::SkinCustomization => Some(Self::SkinCustomization),
            SettingsTab::Online => Some(Self::Online),
            SettingsTab::ChatSettings => Some(Self::ChatSettings),
            SettingsTab::AccessibilitySettings => Some(Self::AccessibilitySettings),
            SettingsTab::Telemetry => Some(Self::Telemetry),
            SettingsTab::Shaders | SettingsTab::Qol | SettingsTab::FairPlay => None,
        }
    }

    /// The [`SettingsTab`] this page paints.
    pub const fn tab(self) -> SettingsTab {
        match self {
            Self::Video => SettingsTab::Video,
            Self::Audio => SettingsTab::Audio,
            Self::Controls => SettingsTab::Controls,
            Self::Language => SettingsTab::Language,
            Self::SkinCustomization => SettingsTab::SkinCustomization,
            Self::Online => SettingsTab::Online,
            Self::ChatSettings => SettingsTab::ChatSettings,
            Self::AccessibilitySettings => SettingsTab::AccessibilitySettings,
            Self::Telemetry => SettingsTab::Telemetry,
        }
    }

    /// Vanilla sub-screen title (`options.videoTitle`,
    /// `options.sounds.title`, `controls.title`, `options.language.title`).
    pub fn title(self, lang: UiLang) -> &'static str {
        match self {
            Self::Video => tr(lang, "Video Settings", "ビデオ設定"),
            Self::Audio => tr(lang, "Music & Sound Options", "音楽とサウンド設定"),
            Self::Controls => tr(lang, "Controls", "操作設定"),
            Self::Language => tr(lang, "Language", "言語"),
            Self::SkinCustomization => tr(lang, "Skin Customization", "スキンのカスタマイズ"),
            Self::Online => tr(lang, "Online Options", "オンライン設定"),
            Self::ChatSettings => tr(lang, "Chat Settings", "チャット設定"),
            Self::AccessibilitySettings => tr(lang, "Accessibility Settings", "ユーザー補助"),
            Self::Telemetry => tr(lang, "Telemetry Data Collection", "テレメトリーデータの収集"),
        }
    }
}

/// Which chrome [`Screen::Settings`] paints. Settings is a two-level
/// stack, exactly like vanilla's `OptionsScreen` → `OptionsSubScreen`
/// pair: the vanilla 1.21.1 options grid is the root, one vanilla
/// sub-screen (or Megu's extras screen) sits on top of it, and both
/// return to the grid on `Done`/Escape.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsLayoutMode {
    /// Vanilla 1.21.1 `OptionsScreen` — the `FOV` slider over the
    /// authentic two-column grid of sub-screen buttons, plus Megu's
    /// single `Megu Settings...` entry. This is the root every
    /// `Settings` entry point opens.
    #[default]
    VanillaOptionsGrid,
    /// One vanilla 1.21.1 sub-screen for the active [`SettingsTab`]
    /// (`VideoSettingsScreen`, `SoundOptionsScreen`, `ControlsScreen`,
    /// `LanguageSelectScreen`): title header, vanilla two-column rows,
    /// and a bottom `Done` back to the grid. No Megu tab strip and no
    /// Megu-only rows — those live behind the grid's `Megu Settings...`.
    VanillaSubScreen,
    /// Megu's five-tab extras screen — Megu-only video extras, Megu audio
    /// extras, shaders/visual style, QoL, and fair-play. Zero vanilla
    /// Minecraft settings are mixed in; reached only from the grid's
    /// `Megu Settings...` button.
    MeguTabbed,
}

/// Which half of the Controls page is painted.
///
/// Vanilla's `ControlsScreen` opens `KeyBindsScreen` as its own surface; this
/// client keeps the overview (mouse settings, sensitivity, the two column
/// bind preview) in place and swaps in the full category-grouped Key Binds
/// list when the player presses `Key Binds...`. The overview keeps the row
/// layout the shipped tests pin, and the list gets the scrolling it needs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KeyBindsView {
    /// `ControlsScreen`: pointer settings plus the shipped bind grid.
    #[default]
    Overview,
    /// `KeyBindsScreen`: every vanilla and mod bind, grouped by category.
    Binds,
}

/// One row of the Controls → Key Binds list: the registry row merged with the
/// live binding the settings own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeybindRow {
    /// Canonical action id (`key.forward`, `key.zzzmod.toggle_jetpack`).
    pub id: String,
    /// Display name of the action.
    pub action: String,
    /// Category header key the row groups under.
    pub category: String,
    /// Live binding (canonical input name, or `Unbound`).
    pub key: String,
    /// The binding `Reset` restores.
    pub default_key: String,
    /// Namespace of the registering mod, if any.
    pub mod_id: Option<String>,
    /// The binding competes for its physical input with another row.
    pub conflicted: bool,
    /// The player is capturing a new binding for this row.
    pub capturing: bool,
}

/// One category header of the Key Binds list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeybindCategory {
    /// Category key (`key.categories.movement`, `key.categories.zzzmod`).
    pub category: String,
    /// Rows under this header, in registration order.
    pub rows: Vec<KeybindRow>,
}

/// The top-level screen the UI is showing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Screen {
    /// Main menu: Singleplayer / Multiplayer / Play with Friends /
    /// Mods & Packs / Settings / Quit (+ quiet optional corner links).
    #[default]
    Title,
    /// Singleplayer world select + "Create New World" — reached from the
    /// Title `Singleplayer` button; the host fills
    /// [`UiState::singleplayer`] from `<gameDir>/saves/`.
    Singleplayer,
    /// Multiplayer server list + direct-connect — reached from the Title
    /// `Multiplayer` button; the host fills [`UiState::multiplayer`] from
    /// its server-list store (`<gameDir>/megu_servers.toml`).
    Multiplayer,
    /// Settings: [`UiState::settings_layout`] picks the surface painted
    /// (the vanilla options grid root, one vanilla sub-screen, or Megu's
    /// tabbed extras) and [`SettingsTab`] picks the category it shows.
    Settings(SettingsTab),
    /// Megu details, license, and configured project links.
    AboutMegu,
    /// Host invite codes + guest join field.
    Friends,
    /// Explicit consent gate before a server's mod list is applied.
    ModSyncConsent,
    /// Per-server missing/version-mismatched mod diagnosis and download.
    ModSyncPrompt,
    /// Integrated ModManager-style Mods & Packs manager — draw and input are
    /// delegated to [`UiState::mod_manager`].
    ModManager,
    /// recipe and resource browser — draw and input are delegated
    /// to [`UiState::recipe_browser`].
    RecipeBrowser,
    /// Vanilla 1.21.1 `PackSelectionScreen` (Resource Packs): the available ⇄
    /// selected pack lists — draw and input are delegated to
    /// [`UiState::resource_packs`], and `Done` reports
    /// [`UiAction::ApplyResourcePacks`].
    ResourcePacks,
    /// In-game HUD (hotbar, vitals, bossbars, chat, tab list).
    InGameHud,
    /// Death & respawn screen (vanilla `DeathScreen`): driven by
    /// [`UiState::death`], entered via [`UiState::show_death`], left via
    /// [`UiAction::PerformRespawn`] / [`UiAction::LeaveWorld`].
    Death,
    /// Kicked/dropped connection screen (vanilla `DisconnectedScreen`):
    /// driven by [`UiState::disconnected`], entered via
    /// [`UiState::show_disconnected`], left via the back button
    /// ([`WidgetId::DisconnectedBack`]) or Escape.
    Disconnected,
    /// Pause menu.
    Pause,
    /// NotEnoughCrashes-style recovery screen after a caught crash.
    CrashRecovery,
    /// Vanilla 1.21.1 `CommandBlockEditScreen` — driven by
    /// [`UiState::command_block`].
    CommandBlock,
    /// Vanilla 1.21.1 `StructureBlockEditScreen` — driven by
    /// [`UiState::structure_block`].
    StructureBlock,
    /// Vanilla 1.21.1 `JigsawBlockEditScreen` — driven by
    /// [`UiState::jigsaw_block`].
    JigsawBlock,
    /// Vanilla 1.21.1 `AdvancementsScreen` — 5-tab node-graph tree driven by
    /// [`UiState::advancements`].
    Advancements,
}

// ---------------------------------------------------------------------------
// Settings model
// ---------------------------------------------------------------------------

/// Named graphics bundle (mirrors `client-app`'s preset semantics).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VideoPreset {
    Fast,
    #[default]
    Balanced,
    High,
    Ultra,
    /// At least one field was tuned away from a preset.
    Custom,
}

impl VideoPreset {
    pub const ALL: [Self; 5] = [
        Self::Fast,
        Self::Balanced,
        Self::High,
        Self::Ultra,
        Self::Custom,
    ];

    /// The next label in [`Self::ALL`], `Custom` included.
    ///
    /// This is the exhaustive label cycle. The Video tab's `Preset` row uses
    /// [`Self::next_bundle`] instead, so a click can never select `Custom`
    /// (which would apply nothing).
    pub fn next(self) -> Self {
        let i = Self::ALL.iter().position(|p| *p == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    /// The next *real* bundle: `Fast -> Balanced -> High -> Ultra -> Fast`.
    ///
    /// The Video tab's `Preset` row uses this instead of [`Self::next`]:
    /// `Custom` is not a bundle a player can select, it is the marker that
    /// at least one field was tuned away from a bundle, so cycling into it
    /// would leave the row showing a preset that applies nothing. `Custom`
    /// therefore re-enters the cycle at `Fast`.
    pub fn next_bundle(self) -> Self {
        self.cycle_bundle(1)
    }

    /// Walk the four-bundle ring in either direction: `dir >= 0` forward
    /// (`Fast -> Balanced -> High -> Ultra`), `dir < 0` backward
    /// (`Ultra -> High -> Balanced -> Fast`). `Custom` re-enters the ring at
    /// `Fast` going forward and at `Ultra` going backward, so the first
    /// press after a hand-tuned setting always lands on a real bundle.
    pub fn cycle_bundle(self, dir: i32) -> Self {
        match (self, dir < 0) {
            (Self::Fast, false) => Self::Balanced,
            (Self::Balanced, false) => Self::High,
            (Self::High, false) => Self::Ultra,
            (Self::Ultra | Self::Custom, false) => Self::Fast,
            (Self::Fast | Self::Custom, true) => Self::Ultra,
            (Self::Balanced, true) => Self::Fast,
            (Self::High, true) => Self::Balanced,
            (Self::Ultra, true) => Self::High,
        }
    }

    /// The concrete settings this bundle writes, `None` for `Custom`
    /// (which owns no values of its own).
    ///
    /// This is the single source of truth for what a named preset means;
    /// [`VideoSettings::apply_preset`] and
    /// [`VideoSettings::matches_preset`] are both defined in terms of it, so
    /// the row's label, the applied values and the "is this still that
    /// preset?" test can never drift apart.
    pub const fn bundle(self) -> Option<VideoBundle> {
        match self {
            Self::Fast => Some(VideoBundle {
                view_distance: 8,
                smooth_lighting: false,
                clouds: CloudSetting::Fast,
                entity_shadows: false,
                lod: LodMode::Off,
            }),
            Self::Balanced => Some(VideoBundle {
                view_distance: 12,
                smooth_lighting: true,
                clouds: CloudSetting::Fancy,
                entity_shadows: true,
                lod: LodMode::Off,
            }),
            Self::High => Some(VideoBundle {
                view_distance: 16,
                smooth_lighting: true,
                clouds: CloudSetting::Fancy,
                entity_shadows: true,
                lod: LodMode::Medium,
            }),
            Self::Ultra => Some(VideoBundle {
                view_distance: 24,
                smooth_lighting: true,
                clouds: CloudSetting::Fancy,
                entity_shadows: true,
                lod: LodMode::Far,
            }),
            Self::Custom => None,
        }
    }

    pub const fn label(self, lang: UiLang) -> &'static str {
        match (self, lang) {
            (Self::Fast, UiLang::En) => "Fast",
            (Self::Balanced, UiLang::En) => "Balanced",
            (Self::High, UiLang::En) => "High",
            (Self::Ultra, UiLang::En) => "Ultra",
            (Self::Custom, UiLang::En) => "Custom",
            (Self::Fast, UiLang::Ja) => "高速",
            (Self::Balanced, UiLang::Ja) => "バランス",
            (Self::High, UiLang::Ja) => "高",
            (Self::Ultra, UiLang::Ja) => "最高",
            (Self::Custom, UiLang::Ja) => "カスタム",
        }
    }
}

/// The video fields one named [`VideoPreset`] owns, as a value.
///
/// Splitting the bundle out of [`VideoSettings`] lets the four named presets
/// be compared, applied and audited without cloning a whole settings struct
/// (which also carries host facts like the detected RAM total).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoBundle {
    /// View distance in chunks, inside `MIN_VIEW_DISTANCE..=MAX_VIEW_DISTANCE`.
    pub view_distance: u8,
    /// Vanilla `Options.smoothCamera`-style smooth (interpolated) lighting.
    pub smooth_lighting: bool,
    /// Cloud deck detail (`Off`/`Fast`/`Fancy`).
    pub clouds: CloudSetting,
    /// Vanilla `Options.entityShadows`.
    pub entity_shadows: bool,
    /// Extended far-plane / haze tier.
    pub lod: LodMode,
}

/// Far-plane/haze tier beyond full-detail view distance.
///
/// TODO(W12-LOD): this currently only widens `camera.far` (and the
/// matching haze falloff) — it draws no LOD geometry. Real LOD columns
/// should come from `client-port/src/lod.rs` `summarize_column` output
/// (already summarized by `client-app`'s `LodManager`); wire those cells
/// into the renderer before re-advertising this as "LOD".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LodMode {
    /// No extended far plane.
    #[default]
    Off,
    /// Far plane out to 64 chunks.
    Medium,
    /// Far plane out to 128 chunks.
    Far,
}

impl LodMode {
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::Medium,
            Self::Medium => Self::Far,
            Self::Far => Self::Off,
        }
    }

    pub const fn label(self, lang: UiLang) -> &'static str {
        match (self, lang) {
            (Self::Off, UiLang::En) => "Off",
            (Self::Medium, UiLang::En) => "Medium (64c)",
            (Self::Far, UiLang::En) => "Far (128c)",
            (Self::Off, UiLang::Ja) => "オフ",
            (Self::Medium, UiLang::Ja) => "中 (64c)",
            (Self::Far, UiLang::Ja) => "遠 (128c)",
        }
    }
}

/// GPU pipeline preference (mirrors `client-port`'s negotiation order).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GpuBackend {
    /// Negotiate from hardware capabilities.
    #[default]
    Auto,
    /// Require task+mesh shader path.
    MeshShader,
    /// Require compute culling + multi-draw-indirect-count.
    ComputeIndirect,
    /// Plain vertex pipeline; always available.
    Classic,
    /// Minimal-hardware path for legacy iGPUs (GL 3.3 / Vulkan 1.1).
    ClassicLowSpec,
}

impl GpuBackend {
    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::MeshShader,
            Self::MeshShader => Self::ComputeIndirect,
            Self::ComputeIndirect => Self::Classic,
            Self::Classic => Self::ClassicLowSpec,
            Self::ClassicLowSpec => Self::Auto,
        }
    }

    pub const fn label(self, lang: UiLang) -> &'static str {
        match (self, lang) {
            (Self::Auto, UiLang::En) => "Auto",
            (Self::MeshShader, UiLang::En) => "Mesh Shader",
            (Self::ComputeIndirect, UiLang::En) => "Compute",
            (Self::Classic, UiLang::En) => "Classic",
            (Self::ClassicLowSpec, UiLang::En) => "Low-Spec",
            (Self::Auto, UiLang::Ja) => "自動",
            (Self::MeshShader, UiLang::Ja) => "メッシュ",
            (Self::ComputeIndirect, UiLang::Ja) => "コンピュート",
            (Self::Classic, UiLang::Ja) => "クラシック",
            (Self::ClassicLowSpec, UiLang::Ja) => "低スペック",
        }
    }
}

/// FPS-cap slider stops, in order. `0` renders as "Unlimited".
pub const FPS_CAP_STEPS: [u32; 14] = [
    30, 60, 90, 120, 144, 165, 240, 280, 320, 360, 480, 540, 600, 0,
];
/// Smallest accepted custom FPS cap (`0` also means unlimited).
pub const CUSTOM_FPS_MIN: u32 = 10;
/// Largest accepted custom FPS cap.
pub const CUSTOM_FPS_MAX: u32 = 2000;
/// Selectable background-FPS values: throttle to 15 or disable (`0`).
pub const BACKGROUND_FPS_STEPS: [u16; 2] = [15, 0];

/// Minimum view distance (chunks).
pub const MIN_VIEW_DISTANCE: u8 = 6;
/// Maximum view distance (chunks).
pub const MAX_VIEW_DISTANCE: u8 = 32;
/// Chat history ring bounds (lines).
pub const MIN_CHAT_HISTORY: usize = 100;
pub const MAX_CHAT_HISTORY: usize = 5000;
/// Sound-coalescing cap bounds.
pub const MIN_CONCURRENT_SAME_SOUND: u8 = 1;
pub const MAX_CONCURRENT_SAME_SOUND: u8 = 32;
/// Host-RAM cache-budget slider step (MiB). `0` on the setting is `Auto`;
/// every other stop adds one step up to the detected host total — there
/// is deliberately no artificial ceiling below it.
pub const RAM_BUDGET_STEP_MIB: u32 = 512;
/// Fallback total host RAM (MiB) when `megu_core::sys_metrics` cannot
/// detect it (tests, unknown platforms).
pub const DEFAULT_HOST_TOTAL_RAM_MIB: u32 = 8192;
/// Vanilla `Options.menuBackgroundBlurriness` bounds: the shipped
/// `options.txt` value is `5` inside the `0..=10` int range.
pub const MENU_BLUR_BLURRINESS_DEFAULT: u32 = 5;
pub const MENU_BLUR_BLURRINESS_MAX: u32 = 10;

/// Total host RAM in MiB via `megu_core::sys_metrics`, falling back to
/// [`DEFAULT_HOST_TOTAL_RAM_MIB`] when the platform probe reports
/// nothing. The probe is fail-safe: it never panics and simply yields
/// `None` fields on unsupported platforms.
pub fn detect_host_total_ram_mib() -> u32 {
    let mut probe = CpuSampler::new();
    sample_host_metrics(&mut probe)
        .mem_total_mib
        .and_then(|mib| u32::try_from(mib).ok())
        .filter(|&mib| mib > 0)
        .unwrap_or(DEFAULT_HOST_TOTAL_RAM_MIB)
}

/// Cloud draw mode (mirrors `ClientSettings.clouds` / vanilla
/// `options.txt` `clouds`): `Off` draws nothing, `Fast` keeps the single
/// vanilla deck, `Fancy` allows the richer layered decks under the Megu
/// visual styles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CloudSetting {
    /// No cloud decks.
    Off,
    /// Single vanilla cubic deck.
    Fast,
    /// Full deck detail (default).
    #[default]
    Fancy,
}

impl CloudSetting {
    /// All values in cycle order.
    pub const ALL: [Self; 3] = [Self::Off, Self::Fast, Self::Fancy];

    pub fn next(self) -> Self {
        let i = Self::ALL.iter().position(|c| *c == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    pub fn label(self, lang: UiLang) -> &'static str {
        match (self, lang) {
            (Self::Off, UiLang::En) => "Off",
            (Self::Off, UiLang::Ja) => "オフ",
            (Self::Fast, UiLang::En) => "Fast",
            (Self::Fast, UiLang::Ja) => "高速",
            (Self::Fancy, UiLang::En) => "Fancy",
            (Self::Fancy, UiLang::Ja) => "描画優先",
        }
    }
}

/// `Options.attackIndicator` (`ffx`) as the UI cycles it.
///
/// Vanilla `Gui.renderCrosshair` reads it twice: `OFF` skips the
/// crosshair-adjacent attack plate, `CROSSHAIR` draws
/// `hud/crosshair_attack_indicator_*` under the crosshair, `HOTBAR` moves
/// the same gauge into the hotbar's right end (`Gui.renderItemHotbar`).
/// The numeric ids are the wire/codec ids (`options.txt` `attackIndicator`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AttackIndicator {
    /// `ffx.a` — no indicator.
    Off,
    /// `ffx.b` — the shipped default.
    #[default]
    Crosshair,
    /// `ffx.c` — the hotbar gauge.
    Hotbar,
}

impl AttackIndicator {
    /// Every constant in `ffx` declaration order.
    pub const ALL: [Self; 3] = [Self::Off, Self::Crosshair, Self::Hotbar];

    /// Decode the stored `options.txt`/`VanillaOptions` id.
    pub const fn from_id(id: u8) -> Self {
        match id {
            0 => Self::Off,
            2 => Self::Hotbar,
            _ => Self::Crosshair,
        }
    }

    /// The stored id (`ffx` ordinal).
    pub const fn id(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::Crosshair => 1,
            Self::Hotbar => 2,
        }
    }

    /// `CycleButton` step, wrapping like vanilla.
    pub fn step(self, dir: i32) -> Self {
        let index = Self::ALL
            .iter()
            .position(|v| *v == self)
            .unwrap_or(Self::ALL.len() - 1) as i32;
        let next = (index + dir).rem_euclid(Self::ALL.len() as i32);
        Self::ALL[next as usize]
    }

    /// `options.attackIndicator.*` value text.
    pub fn label(self, lang: UiLang) -> &'static str {
        match self {
            Self::Off => tr(lang, "OFF", "オフ"),
            Self::Crosshair => tr(lang, "Crosshair", "クロスヘア"),
            Self::Hotbar => tr(lang, "Hotbar", "ホットバー"),
        }
    }

    /// `true` while the crosshair-adjacent plate may paint.
    pub const fn draws_crosshair_plate(self) -> bool {
        matches!(self, Self::Crosshair)
    }

    /// `true` while the hotbar gauge may paint.
    pub const fn draws_hotbar_gauge(self) -> bool {
        matches!(self, Self::Hotbar)
    }
}

/// Video settings page state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoSettings {
    pub preset: VideoPreset,
    /// `6..=32` chunks.
    pub view_distance: u8,
    pub lod: LodMode,
    pub gpu_backend: GpuBackend,
    /// `0` = unlimited; otherwise `10..=2000` fps.
    pub fps_cap: u32,
    /// `15` = throttle unfocused window, `0` = no throttling.
    pub background_fps: u16,
    pub vsync: bool,
    pub smooth_lighting: bool,
    /// Cloud deck detail (`Off`/`Fast`/`Fancy`, default `Fancy`).
    pub clouds: CloudSetting,
    /// Vanilla `Options.entityShadows` (`Shadows`, default `true`; the
    /// `Fast` preset drops it). Arms the sun/moon shadow map; the invented
    /// ground quads under entities follow the `Megu Natural` visual style
    /// instead, never this toggle.
    pub entity_shadows: bool,
    /// Eye-comfort exposure limiter (soft glow instead of glare on
    /// snow/sand/stacked torches). Default `false`: vanilla has no such
    /// shoulder, so "no configuration" must mean vanilla.
    pub comfort_exposure: bool,
    /// Dynamic colored lights from Vanilla + Redstone + modded
    /// blocks/items/mobs. Default `false`: vanilla 1.21.1 lights the world
    /// with the baked lightmap alone, so colored block lights stay opt-in.
    pub dynamic_lights: bool,
    /// 3D & 2D enchanted item/armor shimmer. Default `true`.
    pub enchantment_glint: bool,
    /// Soft indirect bounce & hemisphere reflection so shadowed surfaces
    /// never drop to pitch black. Default `false`: vanilla shades them with
    /// the lightmap alone.
    pub indirect_light_bounce: bool,
    /// Opt-in realistic shadow-light gameplay for Singleplayer / Friends
    /// Host worlds (mob spawning, undead daylight burn, crop growth,
    /// dynamic-light spawn suppression). Remote servers keep their host
    /// settings. Default `false`.
    pub directional_shadow_gameplay: bool,
    /// Opt-in O(1) unloaded-chunk catch-up for Singleplayer / Friends
    /// Host worlds (furnaces, crops, headless factories tick while their
    /// chunk stays unloaded). Remote servers keep their host settings.
    /// Default `false`.
    pub lazy_catchup_gameplay: bool,
    /// Opt-in lazy cave meshing (Megu Settings → Video): unreachable
    /// sections stay queued instead of meshing eagerly. Default `false`
    /// pending central measurement.
    pub lazy_cave_meshing: bool,
    /// Free host-RAM cache budget in MiB (`ram_budget_mib`): `0` = Auto
    /// lets the runtime pick a sane share of the detected host RAM;
    /// `> 0` caps how much RAM the chunk/asset caches may hold. The live
    /// OOM guard trims distant caches early whenever host available RAM
    /// drops low, so a high cap can never get the process OOM-killed —
    /// the budget never pre-allocates anything.
    pub ram_budget_mib: u32,
    /// Detected total host RAM in MiB — populated from
    /// [`detect_host_total_ram_mib`] ([`DEFAULT_HOST_TOTAL_RAM_MIB`]
    /// fallback). Bounds the [`Self::ram_budget_mib`] slider; not a
    /// persisted setting.
    pub host_total_ram_mib: u32,
    /// Vanilla `Options.menuBackgroundBlurriness` — the `0..=10` int
    /// option `GameRenderer.processBlurEffect` feeds to the blur
    /// post-chain's `Radius` uniform. `0` disables the menu-background
    /// blur; the shipped default is `5`.
    pub menu_background_blurriness: u32,
}

impl Default for VideoSettings {
    fn default() -> Self {
        Self {
            preset: VideoPreset::Balanced,
            view_distance: 12,
            lod: LodMode::Off,
            gpu_backend: GpuBackend::Auto,
            fps_cap: 0,
            background_fps: 15,
            vsync: true,
            smooth_lighting: true,
            clouds: CloudSetting::Fancy,
            entity_shadows: true,
            comfort_exposure: false,
            dynamic_lights: false,
            enchantment_glint: true,
            indirect_light_bounce: false,
            directional_shadow_gameplay: false,
            lazy_catchup_gameplay: false,
            lazy_cave_meshing: false,
            ram_budget_mib: 0,
            host_total_ram_mib: detect_host_total_ram_mib(),
            menu_background_blurriness: MENU_BLUR_BLURRINESS_DEFAULT,
        }
    }
}

impl VideoSettings {
    /// Apply a named preset bundle: every field in
    /// [`VideoPreset::bundle`] is written from it, and `preset` records the
    /// selection.
    ///
    /// Field ownership is deliberately narrow. The bundle owns only
    /// [`view_distance`](Self::view_distance),
    /// [`smooth_lighting`](Self::smooth_lighting), [`clouds`](Self::clouds),
    /// [`entity_shadows`](Self::entity_shadows) and [`lod`](Self::lod); every
    /// opt-in extra ([`comfort_exposure`](Self::comfort_exposure),
    /// [`dynamic_lights`](Self::dynamic_lights),
    /// [`indirect_light_bounce`](Self::indirect_light_bounce), the gameplay
    /// optimizations, the RAM budget, the frame cap and the backend) keeps
    /// the player's value, so picking `Balanced` on a vanilla-fresh client
    /// still leaves every invented effect off. `Custom` owns no values: it
    /// only records that the player tuned something by hand.
    pub fn apply_preset(&mut self, preset: VideoPreset) {
        if let Some(bundle) = preset.bundle() {
            self.view_distance = bundle.view_distance;
            self.smooth_lighting = bundle.smooth_lighting;
            self.clouds = bundle.clouds;
            self.entity_shadows = bundle.entity_shadows;
            self.lod = bundle.lod;
        }
        self.preset = preset;
    }

    /// `true` while every bundle-owned field still equals `preset`'s
    /// [`VideoPreset::bundle`]. `Custom` owns no values, so it only matches
    /// itself.
    pub fn matches_preset(&self, preset: VideoPreset) -> bool {
        match preset.bundle() {
            Some(bundle) => {
                bundle.view_distance == self.view_distance
                    && bundle.smooth_lighting == self.smooth_lighting
                    && bundle.clouds == self.clouds
                    && bundle.entity_shadows == self.entity_shadows
                    && bundle.lod == self.lod
            }
            None => self.preset == VideoPreset::Custom,
        }
    }

    /// Slider step index closest to the current `fps_cap`.
    pub fn fps_step_index(&self) -> usize {
        if self.fps_cap == 0 {
            return FPS_CAP_STEPS.len() - 1;
        }
        FPS_CAP_STEPS
            .iter()
            .position(|&s| s == self.fps_cap)
            .unwrap_or_else(|| {
                // Custom value: nearest named step for the slider thumb.
                FPS_CAP_STEPS
                    .iter()
                    .enumerate()
                    .filter(|(_, &s)| s != 0)
                    .min_by_key(|(_, &s)| s.abs_diff(self.fps_cap))
                    .map(|(i, _)| i)
                    .unwrap_or(FPS_CAP_STEPS.len() - 1)
            })
    }

    /// Display string for the current cap (`"Unlimited"`/`"無制限"` for `0`).
    pub fn fps_cap_label(&self, lang: UiLang) -> String {
        if self.fps_cap == 0 {
            tr(lang, "Unlimited", "無制限").to_string()
        } else {
            self.fps_cap.to_string()
        }
    }

    /// Slider fraction `0.0..=1.0` for [`Self::ram_budget_mib`]: `0`
    /// (Auto) sits at the left edge, the detected host total at `1.0`.
    pub fn ram_budget_frac(&self) -> f32 {
        let host = self.host_total_ram_mib.max(1) as f32;
        (self.ram_budget_mib as f32 / host).clamp(0.0, 1.0)
    }

    /// Snap a slider fraction `0.0..=1.0` onto the
    /// [`RAM_BUDGET_STEP_MIB`] stop grid (`0` stays Auto); the result is
    /// clamped to `0..=host_total_ram_mib`.
    pub fn set_ram_budget_frac(&mut self, frac: f32) {
        let host = self.host_total_ram_mib.max(1);
        let raw = (frac.clamp(0.0, 1.0) * host as f32).round() as u32;
        let steps = (f64::from(raw) / f64::from(RAM_BUDGET_STEP_MIB)).round() as u32;
        self.ram_budget_mib = steps.saturating_mul(RAM_BUDGET_STEP_MIB).min(host);
    }

    /// Arrow-key/click step for [`Self::ram_budget_mib`]: `dir` moves one
    /// [`RAM_BUDGET_STEP_MIB`] stop; `0` (Auto) is the bottom stop and
    /// the detected host total the top one.
    pub fn ram_budget_step(&self, dir: i32) -> u32 {
        let host = self.host_total_ram_mib.max(1);
        let max_index = i64::from(host.div_ceil(RAM_BUDGET_STEP_MIB));
        let index = if self.ram_budget_mib == 0 {
            0
        } else {
            i64::from(self.ram_budget_mib.div_ceil(RAM_BUDGET_STEP_MIB))
        };
        let next = (index + i64::from(dir)).clamp(0, max_index);
        if next <= 0 {
            0
        } else {
            (next as u32).saturating_mul(RAM_BUDGET_STEP_MIB).min(host)
        }
    }

    /// Human-readable budget readout: `Auto` at `0`, otherwise the size
    /// in GB (MiB below 1 GiB), suffixed with an OS-RAM caution only
    /// when the budget exceeds 80% of the detected host total.
    pub fn ram_budget_label(&self, lang: UiLang) -> String {
        let mib = self.ram_budget_mib;
        if mib == 0 {
            return tr(lang, "Auto", "自動（おすすめ）").to_string();
        }
        let size = if mib < 1024 {
            format!("{mib} MiB")
        } else {
            format!("{:.1} GB", f64::from(mib) / 1024.0)
        };
        if u64::from(mib) * 100 > u64::from(self.host_total_ram_mib.max(1)) * 80 {
            format!("{size}{}", tr(lang, " (! OS RAM)", " (! OS RAM不足)"))
        } else {
            size
        }
    }

    /// Slider fraction `0.0..=1.0` for [`Self::menu_background_blurriness`]
    /// across the vanilla `0..=10` int range.
    pub fn menu_blur_frac(&self) -> f32 {
        (self.menu_background_blurriness.min(MENU_BLUR_BLURRINESS_MAX) as f32
            / MENU_BLUR_BLURRINESS_MAX as f32)
            .clamp(0.0, 1.0)
    }

    /// Snap a slider fraction `0.0..=1.0` onto the `0..=10` stop grid.
    pub fn set_menu_blur_frac(&mut self, frac: f32) {
        self.menu_background_blurriness = (frac.clamp(0.0, 1.0)
            * MENU_BLUR_BLURRINESS_MAX as f32)
            .round() as u32;
    }

    /// Arrow-key step for [`Self::menu_background_blurriness`]: `dir`
    /// moves one stop inside `0..=10`.
    pub fn menu_blur_step(&self, dir: i32) -> u32 {
        (self.menu_background_blurriness as i32 + dir)
            .clamp(0, MENU_BLUR_BLURRINESS_MAX as i32) as u32
    }
}

/// Vanilla `SoundSource` (`avq`) — the ten per-category volume buses the
/// `SoundOptionsScreen` sliders and `SetVolumes` gain table are indexed by.
///
/// Named `SoundBus` rather than `SoundSource` because
/// `megu_client::spatial_audio::SoundSource` is the 3D *emitter* record;
/// the discriminants here are the wire ids `avq.ordinal()` produces, which
/// is exactly the index `megu_client::audio_out` already uses for its
/// `categories: [f32; 10]` gain table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoundBus {
    /// `avq.a` — the master bus (also `AudioSettings::master`).
    Master,
    /// `avq.b` — `soundCategory.music`.
    Music,
    /// `avq.c` — `soundCategory.record` (jukebox/note blocks).
    Record,
    /// `avq.d` — `soundCategory.weather`.
    Weather,
    /// `avq.e` — `soundCategory.block`.
    Blocks,
    /// `avq.f` — `soundCategory.hostile`.
    Hostile,
    /// `avq.g` — `soundCategory.neutral`.
    Neutral,
    /// `avq.h` — `soundCategory.player`.
    Players,
    /// `avq.i` — `soundCategory.ambient`.
    Ambient,
    /// `avq.j` — `soundCategory.voice`.
    Voice,
}

impl SoundBus {
    /// All ten buses in `avq` declaration order.
    pub const ALL: [Self; 10] = [
        Self::Master,
        Self::Music,
        Self::Record,
        Self::Weather,
        Self::Blocks,
        Self::Hostile,
        Self::Neutral,
        Self::Players,
        Self::Ambient,
        Self::Voice,
    ];

    /// The `avq` ordinal — the index into the mixer's `categories` table.
    pub const fn id(self) -> usize {
        match self {
            Self::Master => 0,
            Self::Music => 1,
            Self::Record => 2,
            Self::Weather => 3,
            Self::Blocks => 4,
            Self::Hostile => 5,
            Self::Neutral => 6,
            Self::Players => 7,
            Self::Ambient => 8,
            Self::Voice => 9,
        }
    }

    /// `soundCategory.*` caption (`options.generic_value` of the slider).
    pub fn label(self, lang: UiLang) -> &'static str {
        match self {
            Self::Master => tr(lang, "Master Volume", "マスター音量"),
            Self::Music => tr(lang, "Music", "音楽"),
            Self::Record => tr(lang, "Jukebox/Note Blocks", "ジュークボックス/音符"),
            Self::Weather => tr(lang, "Weather", "天候"),
            Self::Blocks => tr(lang, "Blocks", "ブロック"),
            Self::Hostile => tr(lang, "Hostile Creatures", "敵対クリーチャー"),
            Self::Neutral => tr(lang, "Friendly Creatures", "友好クリーチャー"),
            Self::Players => tr(lang, "Players", "プレイヤー"),
            Self::Ambient => tr(lang, "Ambient/Environment", "環境音"),
            Self::Voice => tr(lang, "Voice/Speech", "ボイス/スピーチ"),
        }
    }
}

/// Audio settings page state (volumes in percent `0..=100`).
///
/// One field per vanilla `SoundSource` (`avq`) bus, so a `soundCategory.*`
/// slider always has a persisted owner. `master` is `SoundBus::Master`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioSettings {
    pub master: u8,
    pub music: u8,
    /// `soundCategory.record` — the jukebox/note-block bus (`avq.c`).
    pub record: u8,
    /// `soundCategory.weather` (`avq.d`).
    pub weather: u8,
    pub blocks: u8,
    pub hostile: u8,
    /// `soundCategory.neutral` (`avq.g`). Kept under its historical Megu
    /// name — the TOML key `volume_friendly` and every `client-gpu` read
    /// site use it.
    pub friendly: u8,
    /// `soundCategory.player` (`avq.h`).
    pub players: u8,
    /// `soundCategory.ambient` (`avq.i`).
    pub ambient: u8,
    /// `soundCategory.voice` (`avq.j`).
    pub voice: u8,
    /// `Options.directionalAudio` — vanilla's HRTF/panning toggle. Megu
    /// owns the *same* knob under this name so the Sound screen has one
    /// directional-audio row; the opt-in `SpatialAudioPreset` engine is a
    /// separate, stronger Megu extra.
    pub directional_audio: bool,
    /// Hard ceiling for the mixed buffer, percent `0..=100`. Vanilla ships
    /// no limiter, so `100` (unity) is the default and limiting engages
    /// only when the player dials it below 100.
    pub max_volume_cap: u8,
    /// Max instances of the same `(sound, cell)` per tick, `1..=32`.
    pub max_concurrent_same_sound: u8,
    /// `Proximity Voice` (`VCR1`) — the opt-in native spatial voice chat
    /// master switch. Default `false`: a pure-vanilla client captures no
    /// microphone, draws no voice HUD and sends no voice packets, and the
    /// two companion rows below stay off the Audio page entirely until
    /// the player turns this on.
    pub proximity_voice_enabled: bool,
    /// `Voice Mode` — `true` Push-to-Talk (mic open only while the
    /// [`KEYBIND_VOICE_PTT`] hold is down), `false` Voice Activity.
    pub voice_push_to_talk: bool,
    /// `Microphone` — `true` mutes local capture without leaving
    /// proximity voice, so the player keeps hearing nearby voices.
    pub voice_mic_muted: bool,
    /// Whisper channel — `true` routes speech to the nearest listener
    /// only, at reduced range. Default `false` (normal speak range).
    pub voice_whisper: bool,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            // Pure vanilla `SoundOptionsScreen`: every bus, master and
            // music included, ships at unity gain, and the Megu limiter
            // sits at 100 % (off — nothing is attenuated). Dialing any bus
            // down, or the cap below 100, enables limiting from the live
            // slider value alone.
            master: 100,
            music: 100,
            record: 100,
            weather: 100,
            blocks: 100,
            hostile: 100,
            friendly: 100,
            players: 100,
            ambient: 100,
            voice: 100,
            directional_audio: false,
            max_volume_cap: 100,
            max_concurrent_same_sound: 4,
            // Pure vanilla by default: no microphone capture, no voice
            // HUD, no extra Audio rows. Turning `Proximity Voice` on is
            // the only way to reach the two companion toggles.
            proximity_voice_enabled: false,
            voice_push_to_talk: true,
            voice_mic_muted: false,
            voice_whisper: false,
        }
    }
}

impl AudioSettings {
    /// Read one bus in percent.
    pub const fn bus_percent(&self, bus: SoundBus) -> u8 {
        match bus {
            SoundBus::Master => self.master,
            SoundBus::Music => self.music,
            SoundBus::Record => self.record,
            SoundBus::Weather => self.weather,
            SoundBus::Blocks => self.blocks,
            SoundBus::Hostile => self.hostile,
            SoundBus::Neutral => self.friendly,
            SoundBus::Players => self.players,
            SoundBus::Ambient => self.ambient,
            SoundBus::Voice => self.voice,
        }
    }

    /// Write one bus in percent (clamped to `0..=100`).
    pub fn set_bus_percent(&mut self, bus: SoundBus, percent: u8) {
        let value = percent.min(100);
        match bus {
            SoundBus::Master => self.master = value,
            SoundBus::Music => self.music = value,
            SoundBus::Record => self.record = value,
            SoundBus::Weather => self.weather = value,
            SoundBus::Blocks => self.blocks = value,
            SoundBus::Hostile => self.hostile = value,
            SoundBus::Neutral => self.friendly = value,
            SoundBus::Players => self.players = value,
            SoundBus::Ambient => self.ambient = value,
            SoundBus::Voice => self.voice = value,
        }
    }

    /// The canonical `(master, categories[10])` gain pair the mixer applies
    /// — `categories` indexed by [`SoundBus::id`], each bus scaled only by
    /// its own slider (vanilla `SoundSource` gains multiply independently;
    /// `master` is folded in separately by the limiter path).
    ///
    /// This is the single owner of the percent→gain mapping; hosts apply
    /// it through `AudioRuntime::set_volume_profile`.
    pub fn category_gains(&self) -> (f32, [f32; 10]) {
        let to_gain = |percent: u8| f32::from(percent.min(100)) / 100.0;
        let mut categories = [1.0f32; 10];
        for bus in SoundBus::ALL {
            if bus == SoundBus::Master {
                continue;
            }
            categories[bus.id()] = to_gain(self.bus_percent(bus));
        }
        (to_gain(self.master), categories)
    }

    /// Intuitive readout for the loud-sound limiter: `OFF` at `100`,
    /// `Muted` at `0`, otherwise a Gentle/Medium/Strong band label with
    /// the equivalent attenuation in dB (`20·log10(cap)`), so the slider
    /// shows *how much* the guard turns loud sounds down instead of a
    /// bare percent.
    pub fn max_volume_cap_label(&self, lang: UiLang) -> String {
        let cap = self.max_volume_cap.min(100);
        if cap == 100 {
            return tr(lang, "OFF (No Limit)", "OFF（制限なし）").to_string();
        }
        if cap == 0 {
            return tr(lang, "Muted", "ミュート").to_string();
        }
        let (en, ja) = match cap {
            80..=99 => ("Gentle", "軽"),
            60..=79 => ("Medium", "中"),
            _ => ("Strong", "重"),
        };
        let db = 20.0 * (f32::from(cap) / 100.0).log10();
        format!("{} ({db:.1} dB)", tr(lang, en, ja))
    }
}

/// When (and whether) a crash report may leave the machine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CrashReportMode {
    /// Always ask first (the default; the recovery screen gates on it).
    #[default]
    Ask,
    /// Send automatically, but only for hard crashes.
    AutoCrashOnly,
    /// Never send.
    Off,
}

impl CrashReportMode {
    pub fn next(self) -> Self {
        match self {
            Self::Ask => Self::AutoCrashOnly,
            Self::AutoCrashOnly => Self::Off,
            Self::Off => Self::Ask,
        }
    }

    pub const fn label(self, lang: UiLang) -> &'static str {
        match (self, lang) {
            (Self::Ask, UiLang::En) => "Ask",
            (Self::AutoCrashOnly, UiLang::En) => "Auto (crashes only)",
            (Self::Off, UiLang::En) => "Off",
            (Self::Ask, UiLang::Ja) => "確認",
            (Self::AutoCrashOnly, UiLang::Ja) => "クラッシュ時のみ",
            (Self::Off, UiLang::Ja) => "オフ",
        }
    }
}

/// Quality-of-life settings page state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QolSettings {
    /// Smooth scroll-zoom on a held key. `false` by default: vanilla 1.21.1
    /// has no zoom key at all, so even the eased version is an opt-in.
    pub smooth_zoom: bool,
    /// Warn when tool durability drops below this percent (`0..=100`).
    /// `0` (off) by default — vanilla paints no durability overlay.
    pub tool_warn_percent: u8,
    /// Opt-in guard blocking the swing that would break a tool.
    pub prevent_tool_break: bool,
    /// Chat ring capacity `100..=5000` lines.
    pub chat_history_lines: usize,
    /// Keep chat history across disconnects/reconnects.
    pub retain_chat_on_reconnect: bool,
    pub crash_report_mode: CrashReportMode,
    /// Whether the Support button is clickable from the Title screen.
    ///
    /// Vanilla 1.21.1 renders no support/contribute links on its title
    /// screen at all, so this flag cannot add any: it only gates the
    /// click-through of a button the About/Pause surface paints, and the
    /// project's own links live there. `UiState::link_action` reads it for
    /// the title-gated variant.
    pub show_support_links: bool,
    /// Opt-in Compact Debug HUD overlay; `enabled` stays `false` by default so the
    /// vanilla-style HUD is untouched until the player turns it on.
    pub compact_debug_hud: CompactDebugHudConfig,
    /// Directional accessibility subtitles — opt-in (`false` by default).
    pub show_subtitles: bool,
    /// Opt-in auto-reconnect on unexpected drops
    /// ([`crate::qol_helpers::AutoReconnectController`]) — `false` by
    /// default so public servers never see an unattended redial.
    pub auto_reconnect: bool,
    /// Opt-in hotbar refill from the inventory on stack depletion —
    /// `false` by default (opinionated gameplay helper).
    pub auto_replenish: bool,
    /// Opt-in quick-stack-to-nearby-chests helper — `false` by
    /// default (opinionated gameplay helper).
    pub quick_stack_nearby: bool,
    /// Opt-in hunger/saturation preview on food tooltips — `false` by
    /// default (yields to a dedicated food-stats mod install).
    pub food_saturation_preview: bool,
    /// Shulker Box / Bundle contents inside the item tooltip — `false`
    /// by default (yields to dedicated shulker-tooltip mods; kept only
    /// for settings-file backward compatibility and programmatic
    /// toggles — the QoL settings tab no longer surfaces it).
    pub shulker_tooltip_peek: bool,
    /// Chat scroll-lock: reading older chat is never yanked to the
    /// bottom by new messages. `false` by default — vanilla always pins
    /// the newest line, so the lock is an explicit opt-in.
    pub chat_scroll_lock: bool,
    /// Top-right toast stack. `false` by default: vanilla 1.21.1 has no
    /// toast surface outside its own advancement/recipe toasts.
    pub toast_notifications: bool,
    /// Recipe browser side panels beside open container
    /// screens — `false` by default (opt-in; `Ctrl+O` toggles it
    /// in-game too).
    pub recipe_overlay_enabled: bool,
    /// See-through Seamless Portals dimension gates — built-in module #6
    /// in the Mods screen. `false` by default: vanilla 1.21.1 hard-cuts at
    /// a portal, so the see-through gate passes stay off until a player
    /// asks for them.
    pub seamless_portals: bool,
    /// Player names the client hides, feeding vanilla
    /// `options.hideMatchedNames` (`ChatListener.handleSystemMessage`).
    /// Empty until the Social Interactions screen exists (audited P2 gap);
    /// `hide_matched_names` is a no-op while it stays empty, exactly like
    /// vanilla with no hidden players.
    pub blocked_chat_senders: std::collections::BTreeSet<String>,
}

impl Default for QolSettings {
    fn default() -> Self {
        Self {
            smooth_zoom: false,
            tool_warn_percent: 0,
            prevent_tool_break: false,
            // Vanilla defaults: 100-line chat ring, no cross-reconnect
            // retention, no Support/Contribute chrome.
            chat_history_lines: 100,
            retain_chat_on_reconnect: false,
            crash_report_mode: CrashReportMode::Ask,
            show_support_links: false,
            compact_debug_hud: CompactDebugHudConfig::default(),
            show_subtitles: false,
            // Every seamless helper is strictly opt-in. The mod-overlapping
            // four (replenish / quick-stack / food preview / shulker peek)
            // yield to the dedicated community mods; chat scroll-lock and
            // toasts are Megu inventions vanilla never had, so they start
            // off too and only a player who turned them on ever sees them.
            auto_reconnect: false,
            auto_replenish: false,
            quick_stack_nearby: false,
            food_saturation_preview: false,
            shulker_tooltip_peek: false,
            chat_scroll_lock: false,
            toast_notifications: false,
            recipe_overlay_enabled: false,
            // Vanilla 1.21.1 hard-cuts at a portal; the see-through gates
            // are an explicit opt-in built-in module.
            seamless_portals: false,
            blocked_chat_senders: std::collections::BTreeSet::new(),
        }
    }
}

/// Coarse Compact Debug HUD preset the QoL toggle cycles through.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CompactDebugHudPreset {
    /// Overlay hidden (default).
    #[default]
    Off,
    /// Basic segments only: fps, coords, facing, biome, ping.
    Basic,
    /// Basic plus every Advanced segment (1% low, MSPT/TPS, RAM, CPU,
    /// GPU, VRAM, chunks/entities, light, shader/audio).
    Advanced,
}

impl QolSettings {
    /// The preset the QoL Compact Debug HUD toggle reports: `Off` while
    /// `compact_debug_hud.enabled` is `false`, `Advanced` when every advanced
    /// segment is on, `Basic` otherwise.
    pub fn compact_debug_hud_preset(&self) -> CompactDebugHudPreset {
        if !self.compact_debug_hud.enabled {
            CompactDebugHudPreset::Off
        } else if self.compact_debug_hud_is_advanced() {
            CompactDebugHudPreset::Advanced
        } else {
            CompactDebugHudPreset::Basic
        }
    }

    fn compact_debug_hud_is_advanced(&self) -> bool {
        let m = &self.compact_debug_hud;
        m.show_one_percent_low
            && m.show_mspt_tps
            && m.show_ram
            && m.show_cpu
            && m.show_gpu
            && m.show_vram
            && m.show_chunks_entities
            && m.show_light_level
            && m.show_shader_audio_status
    }

    /// Cycle the Compact Debug HUD Off → Basic → Advanced → Off, preserving the
    /// configured anchor and the player's individual segment choices
    /// while the overlay stays enabled.
    pub fn cycle_compact_debug_hud(&mut self) {
        match self.compact_debug_hud_preset() {
            CompactDebugHudPreset::Off => {
                self.compact_debug_hud = CompactDebugHudConfig {
                    enabled: true,
                    anchor: self.compact_debug_hud.anchor,
                    ..CompactDebugHudConfig::default()
                };
            }
            CompactDebugHudPreset::Basic => {
                let m = &mut self.compact_debug_hud;
                m.show_one_percent_low = true;
                m.show_mspt_tps = true;
                m.show_ram = true;
                m.show_cpu = true;
                m.show_gpu = true;
                m.show_vram = true;
                m.show_chunks_entities = true;
                m.show_light_level = true;
                m.show_shader_audio_status = true;
            }
            CompactDebugHudPreset::Advanced => {
                self.compact_debug_hud.enabled = false;
            }
        }
    }
}

/// How much map-mod feature surface a hosted world permits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MinimapMode {
    /// Map mods run with every feature enabled (default).
    #[default]
    Unrestricted,
    /// Maps run gated by the `allow_*` switches.
    FairPlay,
    /// No minimap/world-map features at all.
    Disabled,
}

impl MinimapMode {
    pub fn next(self) -> Self {
        match self {
            Self::Unrestricted => Self::FairPlay,
            Self::FairPlay => Self::Disabled,
            Self::Disabled => Self::Unrestricted,
        }
    }

    pub const fn label(self, lang: UiLang) -> &'static str {
        match (self, lang) {
            (Self::Unrestricted, UiLang::En) => "Unrestricted",
            (Self::FairPlay, UiLang::En) => "Fair-Play",
            (Self::Disabled, UiLang::En) => "Disabled",
            (Self::Unrestricted, UiLang::Ja) => "無制限",
            (Self::FairPlay, UiLang::Ja) => "フェアプレイ",
            (Self::Disabled, UiLang::Ja) => "無効",
        }
    }
}

/// Who may appear on a player's radar in a hosted world.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlayerRadarScope {
    /// Every player (default).
    #[default]
    All,
    /// Self, operators, and party members only.
    PartyOnly,
    /// Self and operators only.
    None,
}

impl PlayerRadarScope {
    pub fn next(self) -> Self {
        match self {
            Self::All => Self::PartyOnly,
            Self::PartyOnly => Self::None,
            Self::None => Self::All,
        }
    }

    pub const fn label(self, lang: UiLang) -> &'static str {
        match (self, lang) {
            (Self::All, UiLang::En) => "All",
            (Self::PartyOnly, UiLang::En) => "Party Only",
            (Self::None, UiLang::En) => "None",
            (Self::All, UiLang::Ja) => "すべて",
            (Self::PartyOnly, UiLang::Ja) => "パーティーのみ",
            (Self::None, UiLang::Ja) => "なし",
        }
    }
}

/// Host fair-play switches applied to worlds this client hosts
/// (integrated server, LAN share, friend relay). All-opt-in: defaults
/// permit everything, matching the server's `OPS-4` keys.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FairPlaySettings {
    pub minimap_mode: MinimapMode,
    pub allow_cave_map: bool,
    pub allow_mob_radar: bool,
    pub player_radar_scope: PlayerRadarScope,
    pub allow_waypoint_teleport: bool,
    /// Per-world `[anticheat]` toggles for worlds this client hosts —
    /// session state mirrored into the world's `server.toml`, never
    /// persisted into the global client settings.
    pub host_anti_xray: bool,
    pub host_hide_underground: bool,
    pub host_anti_fullbright: bool,
}

impl Default for FairPlaySettings {
    fn default() -> Self {
        Self {
            minimap_mode: MinimapMode::Unrestricted,
            allow_cave_map: true,
            allow_mob_radar: true,
            player_radar_scope: PlayerRadarScope::All,
            allow_waypoint_teleport: true,
            host_anti_xray: false,
            host_hide_underground: false,
            host_anti_fullbright: false,
        }
    }
}

/// Quick shader controls. The host owns the full shaderpack option editor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShaderQuickSettings {
    pub shaders_enabled: bool,
}

// ---------------------------------------------------------------------------
// Visual style & experience settings (zero-jargon, mistake-proof controls)
// ---------------------------------------------------------------------------

/// Built-in visual style preset. Three plain-language stops — no
/// confusing names (`Feather`) or jargon (`陰翳礼讃`) in the UI.
///
/// The ordering is deliberate: lightest first, richest last, with
/// `Vanilla` as the 100%-pure-vanilla default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VisualStylePreset {
    /// Pure vanilla rendering — nothing extra drawn (default).
    #[default]
    Vanilla,
    /// Full Megu lighting, shadows, reflections, and atmosphere.
    MeguNatural,
}

impl VisualStylePreset {
    /// All presets in their fixed cycle order.
    pub const ALL: [Self; 2] = [Self::Vanilla, Self::MeguNatural];

    pub fn next(self) -> Self {
        self.step(1)
    }

    /// Cycle forward (`dir > 0`) or backward (`dir < 0`) through [`Self::ALL`].
    pub fn step(self, dir: i32) -> Self {
        let i = Self::ALL.iter().position(|p| *p == self).unwrap_or(0) as i32;
        Self::ALL[(i + dir).rem_euclid(Self::ALL.len() as i32) as usize]
    }

    pub const fn label(self, lang: UiLang) -> &'static str {
        match (self, lang) {
            (Self::Vanilla, UiLang::En) => "Vanilla",
            (Self::Vanilla, UiLang::Ja) => "バニラ",
            (Self::MeguNatural, _) => "Megu Natural",
        }
    }
}

/// Individual world-effect sub-toggles. The single `World Effects`
/// ON/OFF switch gates them all; these let a player keep e.g. water
/// ripples while dropping falling leaves without leaving the config.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorldEffectsDetail {
    pub water_splash: bool,
    pub ripples: bool,
    pub cherry_leaves: bool,
    pub autumn_leaves: bool,
    pub cold_breath: bool,
    pub night_sky: bool,
}

impl Default for WorldEffectsDetail {
    fn default() -> Self {
        Self {
            water_splash: true,
            ripples: true,
            cherry_leaves: true,
            autumn_leaves: true,
            cold_breath: true,
            night_sky: true,
        }
    }
}

/// The spatial-audio tracer always runs this many rays internally —
/// frame-budget pacing smooths the cost, so the UI offers a simple
/// ON/OFF with no ray-count dropdown.
pub const SPATIAL_AUDIO_3D_RAYS: u32 = 64;

/// The four clean two-way experience toggles plus the visual-style
/// preset. Every toggle is a plain `bool` — no four-level ladders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisualStyleSettings {
    /// Built-in style preset (`Vanilla` by default).
    pub preset: VisualStylePreset,
    /// When the host installed an external Minecraft shader pack it
    /// always wins: `Some(name)` shows a status line and yields every
    /// built-in visual shader to it.
    pub external_shader_pack_name: Option<String>,
    /// `3D Blocks & Skins` — OFF/ON.
    pub blocks_and_skins_3d: bool,
    /// `World Effects` — OFF/ON master switch for [`Self::world_effects_detail`].
    pub world_effects: bool,
    /// Per-effect sub-toggles under the `World Effects` switch.
    pub world_effects_detail: WorldEffectsDetail,
    /// `3D Audio` — OFF/ON. Internally [`SPATIAL_AUDIO_3D_RAYS`] rays.
    pub spatial_audio_3d: bool,
    /// `Camera Motion` — OFF/ON, independent of every other effect and
    /// default `false` for motion-sickness safety.
    pub camera_micro_motion: bool,
    /// `3D Flora & Crops` — OFF/ON. Independent opt-in cubic flora and
    /// crop meshes; freely combinable with [`VisualStylePreset::MeguNatural`].
    pub cubic_3d_flora: bool,
    /// `3D Blocks & Relief` — OFF/ON. Independent opt-in cubic block
    /// relief pass; freely combinable with [`VisualStylePreset::MeguNatural`].
    pub cubic_3d_blocks: bool,
    /// `Hybrid Cubic Clouds` — OFF/ON. Independent opt-in upgrade of the
    /// cloud deck; freely combinable with [`VisualStylePreset::MeguNatural`].
    pub hybrid_cubic_clouds: bool,
    /// `Stellar Night Sky` — OFF/ON. Independent opt-in starfield and
    /// Milky Way drama; freely combinable with [`VisualStylePreset::MeguNatural`].
    pub stellar_night_sky: bool,
}

/// Canonical translation key of Megu's own chunk-claims action — the
/// action id the Key Binds list, `options.txt`/`megu-client.toml` and the
/// host's input dispatch all agree on.
pub const KEYBIND_MEGU_CLAIMS: &str = "key.megu.claims";

/// Default binding of [`KEYBIND_MEGU_CLAIMS`] (canonical input name). `M`
/// is free in vanilla 1.21.1 (it only advances the debug-chart keys).
pub const KEYBIND_MEGU_CLAIMS_DEFAULT: &str = "KeyM";

/// Canonical translation key of the opt-in proximity-voice push-to-talk
/// hold — live only while `Proximity Voice` is on, and categorized under
/// `key.categories.megu` beside [`KEYBIND_MEGU_CLAIMS`] so it never
/// masquerades as a vanilla action.
pub const KEYBIND_VOICE_PTT: &str = "key.megu.voice_ptt";

/// Default binding of [`KEYBIND_VOICE_PTT`] — `V` is free in vanilla
/// 1.21.1 (nothing binds `KeyV` out of the box).
pub const KEYBIND_VOICE_PTT_DEFAULT: &str = "KeyV";

/// Canonical translation key of the proximity-voice microphone mute
/// toggle.
pub const KEYBIND_VOICE_MUTE: &str = "key.megu.voice_mute";

/// Default binding of [`KEYBIND_VOICE_MUTE`] — `N` is free in vanilla
/// 1.21.1 as well (no shipped `KeyMapping` binds it).
pub const KEYBIND_VOICE_MUTE_DEFAULT: &str = "KeyN";

/// UI mirror of the persisted physical gameplay bindings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyBindings {
    pub forward: String,
    pub back: String,
    pub left: String,
    pub right: String,
    pub jump: String,
    pub sneak: String,
    pub sprint: String,
    pub inventory: String,
    pub drop: String,
    pub swap_offhand: String,
    pub chat: String,
    pub command: String,
    pub zoom: String,
    pub camera_toggle: String,
    pub fullscreen: String,
    pub advancements: String,
    pub sort_inventory: String,
}

impl Default for KeyBindings {
    fn default() -> Self {
        Self {
            forward: "KeyW".into(),
            back: "KeyS".into(),
            left: "KeyA".into(),
            right: "KeyD".into(),
            jump: "Space".into(),
            sneak: "ShiftLeft".into(),
            sprint: "ControlLeft".into(),
            inventory: "KeyE".into(),
            drop: "KeyQ".into(),
            swap_offhand: "KeyF".into(),
            chat: "KeyT".into(),
            command: "Slash".into(),
            zoom: "KeyC".into(),
            camera_toggle: "F5".into(),
            fullscreen: "F11".into(),
            advancements: "KeyL".into(),
            sort_inventory: "KeyR".into(),
        }
    }
}

impl KeyBindings {
    pub fn get(&self, index: usize) -> Option<&str> {
        Some(String::as_str(match index {
            0 => &self.forward,
            1 => &self.back,
            2 => &self.left,
            3 => &self.right,
            4 => &self.jump,
            5 => &self.sneak,
            6 => &self.sprint,
            7 => &self.inventory,
            8 => &self.drop,
            9 => &self.swap_offhand,
            10 => &self.chat,
            11 => &self.command,
            12 => &self.zoom,
            13 => &self.camera_toggle,
            14 => &self.fullscreen,
            15 => &self.advancements,
            16 => &self.sort_inventory,
            _ => return None,
        }))
    }

    pub fn set(&mut self, index: usize, value: String) -> bool {
        let slot = match index {
            0 => &mut self.forward,
            1 => &mut self.back,
            2 => &mut self.left,
            3 => &mut self.right,
            4 => &mut self.jump,
            5 => &mut self.sneak,
            6 => &mut self.sprint,
            7 => &mut self.inventory,
            8 => &mut self.drop,
            9 => &mut self.swap_offhand,
            10 => &mut self.chat,
            11 => &mut self.command,
            12 => &mut self.zoom,
            13 => &mut self.camera_toggle,
            14 => &mut self.fullscreen,
            15 => &mut self.advancements,
            16 => &mut self.sort_inventory,
            _ => return false,
        };
        *slot = value;
        true
    }

    /// Index of the canonical `key.*` action id in the [`KeyBindings::get`] /
    /// [`KeyBindings::set`] order, or `None` when this struct does not store
    /// that action.
    ///
    /// The order is the wire order the controls UI and the host both use; the
    /// ids are the canonical translation keys, so one id names one slot
    /// everywhere (settings, `options.txt`, mod keybinds).
    pub fn index_of_id(&self, id: &str) -> Option<usize> {
        Some(match id {
            "key.forward" => 0,
            "key.back" => 1,
            "key.left" => 2,
            "key.right" => 3,
            "key.jump" => 4,
            "key.sneak" => 5,
            "key.sprint" => 6,
            "key.inventory" => 7,
            "key.drop" => 8,
            "key.swapOffhand" => 9,
            "key.chat" => 10,
            "key.command" => 11,
            "key.zoom" => 12,
            "key.togglePerspective" => 13,
            "key.fullscreen" => 14,
            "key.advancements" => 15,
            "key.sort_inventory" => 16,
            _ => return None,
        })
    }
}

impl Default for VisualStyleSettings {
    fn default() -> Self {
        Self {
            preset: VisualStylePreset::Vanilla,
            external_shader_pack_name: None,
            blocks_and_skins_3d: false,
            world_effects: false,
            world_effects_detail: WorldEffectsDetail::default(),
            spatial_audio_3d: false,
            camera_micro_motion: false,
            cubic_3d_flora: false,
            cubic_3d_blocks: false,
            hybrid_cubic_clouds: false,
            stellar_night_sky: false,
        }
    }
}

impl VisualStyleSettings {
    /// `true` while an external shader pack owns visual rendering and
    /// every built-in visual shader yields to it.
    pub fn builtin_shaders_yielded(&self) -> bool {
        self.external_shader_pack_name.is_some()
    }

    /// The clean status line shown while an external pack is active
    /// (`"External Shader Active: <name>"` / `"外部シェーダー優先中: <name>"`).
    pub fn external_shader_status(&self, lang: UiLang) -> Option<String> {
        self.external_shader_pack_name.as_ref().map(|name| {
            format!(
                "{}: {}",
                tr(lang, "External Shader Active", "外部シェーダー優先中"),
                name
            )
        })
    }
}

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
fn options_txt_upsert(body: &str, key: &str, value: &str) -> String {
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

impl SettingsTransaction {
    /// `true` when `key`'s field(s) in `current` equal the session-open
    /// snapshot.
    fn field_equal(&self, current: &UiSettings, key: SettingKey) -> bool {
        let opened = &self.opened_snapshot;
        use SettingKey as K;
        match key {
            K::VideoPreset => current.video.preset == opened.video.preset,
            K::VideoViewDistance => current.video.view_distance == opened.video.view_distance,
            K::VideoLod => current.video.lod == opened.video.lod,
            K::VideoGpuBackend => current.video.gpu_backend == opened.video.gpu_backend,
            K::VideoFpsCap => current.video.fps_cap == opened.video.fps_cap,
            K::VideoBackgroundFps => current.video.background_fps == opened.video.background_fps,
            K::VideoVsync => current.video.vsync == opened.video.vsync,
            K::VideoSmoothLighting => current.video.smooth_lighting == opened.video.smooth_lighting,
            K::VideoClouds => current.video.clouds == opened.video.clouds,
            K::VideoEntityShadows => current.video.entity_shadows == opened.video.entity_shadows,
            K::VideoComfortExposure => {
                current.video.comfort_exposure == opened.video.comfort_exposure
            }
            K::VideoDynamicLights => current.video.dynamic_lights == opened.video.dynamic_lights,
            K::VideoEnchantmentGlint => {
                current.video.enchantment_glint == opened.video.enchantment_glint
            }
            K::VideoIndirectLightBounce => {
                current.video.indirect_light_bounce == opened.video.indirect_light_bounce
            }
            K::VideoDirectionalShadowGameplay => {
                current.video.directional_shadow_gameplay
                    == opened.video.directional_shadow_gameplay
            }
            K::VideoLazyCatchupGameplay => {
                current.video.lazy_catchup_gameplay == opened.video.lazy_catchup_gameplay
            }
            K::VideoLazyCaveMeshing => {
                current.video.lazy_cave_meshing == opened.video.lazy_cave_meshing
            }
            K::VideoRamBudget => current.video.ram_budget_mib == opened.video.ram_budget_mib,
            K::VideoMenuBlur => {
                current.video.menu_background_blurriness
                    == opened.video.menu_background_blurriness
            }
            K::VideoGraphicsMode => current.vanilla.graphics_mode == opened.vanilla.graphics_mode,
            K::VideoAttackIndicator => {
                current.vanilla.attack_indicator == opened.vanilla.attack_indicator
            }
            K::VideoParticles => current.vanilla.particles == opened.vanilla.particles,
            K::VideoPrioritizeChunkUpdates => {
                current.vanilla.prioritize_chunk_updates == opened.vanilla.prioritize_chunk_updates
            }
            K::VideoSimulationDistance => {
                current.vanilla.simulation_distance == opened.vanilla.simulation_distance
            }
            K::VideoEntityDistanceScaling => {
                current.vanilla.entity_distance_scaling == opened.vanilla.entity_distance_scaling
            }
            K::VideoMipmapLevels => current.vanilla.mipmap_levels == opened.vanilla.mipmap_levels,
            K::VideoBiomeBlendRadius => {
                current.vanilla.biome_blend_radius == opened.vanilla.biome_blend_radius
            }
            K::VideoViewBobbing => current.vanilla.view_bobbing == opened.vanilla.view_bobbing,
            K::VideoAutosaveIndicator => {
                current.vanilla.show_autosave_indicator == opened.vanilla.show_autosave_indicator
            }
            K::VideoScreenEffectScale => {
                current.vanilla.screen_effect_scale == opened.vanilla.screen_effect_scale
            }
            K::VideoFovEffectScale => {
                current.vanilla.fov_effect_scale == opened.vanilla.fov_effect_scale
            }
            K::VideoGlintSpeed => current.vanilla.glint_speed == opened.vanilla.glint_speed,
            K::VideoGlintStrength => current.vanilla.glint_strength == opened.vanilla.glint_strength,
            K::DisplayFullscreen => current.fullscreen == opened.fullscreen,
            K::DisplayInvertY => current.mouse_invert_y == opened.mouse_invert_y,
            K::DisplayGamma => current.gamma_pct == opened.gamma_pct,
            K::DisplayGuiScale => current.gui_scale == opened.gui_scale,
            K::KeyBindings => current.keys == opened.keys,
            K::ControlOperatorItemsTab => {
                current.vanilla.operator_items_tab == opened.vanilla.operator_items_tab
            }
            K::ControlRawMouseInput => {
                current.vanilla.raw_mouse_input == opened.vanilla.raw_mouse_input
            }
            K::ControlMouseWheelSensitivity => {
                current.vanilla.mouse_wheel_sensitivity == opened.vanilla.mouse_wheel_sensitivity
            }
            K::ControlDiscreteMouseScroll => {
                current.vanilla.discrete_mouse_scroll == opened.vanilla.discrete_mouse_scroll
            }
            K::ControlToggleCrouch => {
                current.vanilla.toggle_crouch == opened.vanilla.toggle_crouch
            }
            K::ControlToggleSprint => {
                current.vanilla.toggle_sprint == opened.vanilla.toggle_sprint
            }
            K::ControlAutoJump => current.vanilla.auto_jump == opened.vanilla.auto_jump,
            K::AudioMaster => current.audio.master == opened.audio.master,
            K::AudioMusic => current.audio.music == opened.audio.music,
            K::AudioRecord => current.audio.record == opened.audio.record,
            K::AudioWeather => current.audio.weather == opened.audio.weather,
            K::AudioBlocks => current.audio.blocks == opened.audio.blocks,
            K::AudioHostile => current.audio.hostile == opened.audio.hostile,
            K::AudioFriendly => current.audio.friendly == opened.audio.friendly,
            K::AudioPlayers => current.audio.players == opened.audio.players,
            K::AudioAmbient => current.audio.ambient == opened.audio.ambient,
            K::AudioVoice => current.audio.voice == opened.audio.voice,
            K::AudioDirectional => current.audio.directional_audio == opened.audio.directional_audio,
            K::AudioMaxVolumeCap => current.audio.max_volume_cap == opened.audio.max_volume_cap,
            K::AudioMaxConcurrentSameSound => {
                current.audio.max_concurrent_same_sound == opened.audio.max_concurrent_same_sound
            }
            K::AudioSpatial3d => current.visual.spatial_audio_3d == opened.visual.spatial_audio_3d,
            K::AudioProximityVoice => {
                current.audio.proximity_voice_enabled == opened.audio.proximity_voice_enabled
            }
            K::AudioVoicePushToTalk => {
                current.audio.voice_push_to_talk == opened.audio.voice_push_to_talk
            }
            K::AudioVoiceMicMute => {
                current.audio.voice_mic_muted == opened.audio.voice_mic_muted
            }
            K::ShadersEnabled => {
                current.shader_quick.shaders_enabled == opened.shader_quick.shaders_enabled
            }
            K::VisualStylePreset => current.visual.preset == opened.visual.preset,
            K::ExternalShaderPack => {
                current.visual.external_shader_pack_name == opened.visual.external_shader_pack_name
            }
            K::BlocksAndSkins3d => {
                current.visual.blocks_and_skins_3d == opened.visual.blocks_and_skins_3d
            }
            K::WorldEffects => current.visual.world_effects == opened.visual.world_effects,
            K::WorldEffectsDetail => {
                current.visual.world_effects_detail == opened.visual.world_effects_detail
            }
            K::CameraMicroMotion => {
                current.visual.camera_micro_motion == opened.visual.camera_micro_motion
            }
            K::Cubic3dFlora => current.visual.cubic_3d_flora == opened.visual.cubic_3d_flora,
            K::Cubic3dBlocks => current.visual.cubic_3d_blocks == opened.visual.cubic_3d_blocks,
            K::HybridCubicClouds => {
                current.visual.hybrid_cubic_clouds == opened.visual.hybrid_cubic_clouds
            }
            K::StellarNightSky => {
                current.visual.stellar_night_sky == opened.visual.stellar_night_sky
            }
            K::FovDeg => current.fov_deg == opened.fov_deg,
            K::MouseSensitivityPct => current.mouse_sensitivity_pct == opened.mouse_sensitivity_pct,
            K::ZoomDivisorTenths => current.zoom_divisor_tenths == opened.zoom_divisor_tenths,
            K::QolLookingAtHud => current.qol_looking_at_hud == opened.qol_looking_at_hud,
            K::QolInventoryDragControls => {
                current.inventory_drag_controls == opened.inventory_drag_controls
            }
            K::QolInventorySort => current.qol_inventory_sort == opened.qol_inventory_sort,
            K::ZshCommandBar => current.zsh_command_bar == opened.zsh_command_bar,
            K::QolSmoothZoom => current.qol.smooth_zoom == opened.qol.smooth_zoom,
            K::QolToolWarnPercent => current.qol.tool_warn_percent == opened.qol.tool_warn_percent,
            K::QolPreventToolBreak => {
                current.qol.prevent_tool_break == opened.qol.prevent_tool_break
            }
            K::QolChatHistoryLines => {
                current.qol.chat_history_lines == opened.qol.chat_history_lines
            }
            K::QolRetainChatOnReconnect => {
                current.qol.retain_chat_on_reconnect == opened.qol.retain_chat_on_reconnect
            }
            K::QolCrashReportMode => current.qol.crash_report_mode == opened.qol.crash_report_mode,
            K::QolShowSupportLinks => {
                current.qol.show_support_links == opened.qol.show_support_links
            }
            K::QolCompactDebugHud => current.qol.compact_debug_hud == opened.qol.compact_debug_hud,
            K::QolShowSubtitles => current.qol.show_subtitles == opened.qol.show_subtitles,
            K::QolAutoReconnect => current.qol.auto_reconnect == opened.qol.auto_reconnect,
            K::QolAutoReplenish => current.qol.auto_replenish == opened.qol.auto_replenish,
            K::QolQuickStack => current.qol.quick_stack_nearby == opened.qol.quick_stack_nearby,
            K::QolFoodPreview => {
                current.qol.food_saturation_preview == opened.qol.food_saturation_preview
            }
            K::QolShulkerPeek => {
                current.qol.shulker_tooltip_peek == opened.qol.shulker_tooltip_peek
            }
            K::QolChatScrollLock => current.qol.chat_scroll_lock == opened.qol.chat_scroll_lock,
            K::QolToastNotifications => {
                current.qol.toast_notifications == opened.qol.toast_notifications
            }
            K::QolRecipeOverlay => {
                current.qol.recipe_overlay_enabled == opened.qol.recipe_overlay_enabled
            }
            K::FpMinimapMode => current.fair_play.minimap_mode == opened.fair_play.minimap_mode,
            K::FpAllowCaveMap => {
                current.fair_play.allow_cave_map == opened.fair_play.allow_cave_map
            }
            K::FpAllowMobRadar => {
                current.fair_play.allow_mob_radar == opened.fair_play.allow_mob_radar
            }
            K::FpPlayerRadarScope => {
                current.fair_play.player_radar_scope == opened.fair_play.player_radar_scope
            }
            K::FpAllowWaypointTeleport => {
                current.fair_play.allow_waypoint_teleport
                    == opened.fair_play.allow_waypoint_teleport
            }
            K::FpHostAntiXray => {
                current.fair_play.host_anti_xray == opened.fair_play.host_anti_xray
            }
            K::FpHostHideUnderground => {
                current.fair_play.host_hide_underground == opened.fair_play.host_hide_underground
            }
            K::FpHostAntiFullbright => {
                current.fair_play.host_anti_fullbright == opened.fair_play.host_anti_fullbright
            }
            K::Language => {
                current.language == opened.language
                    && current.locale == opened.locale
                    && current.locale_code == opened.locale_code
            }
        }
    }

    /// Copy `key`'s field(s) from the session-open snapshot into
    /// `current`. Callers push the prior state themselves.
    fn restore_field(&self, current: &mut UiSettings, key: SettingKey) {
        let opened = &self.opened_snapshot;
        use SettingKey as K;
        match key {
            K::VideoPreset => current.video.preset = opened.video.preset,
            K::VideoViewDistance => current.video.view_distance = opened.video.view_distance,
            K::VideoLod => current.video.lod = opened.video.lod,
            K::VideoGpuBackend => current.video.gpu_backend = opened.video.gpu_backend,
            K::VideoFpsCap => current.video.fps_cap = opened.video.fps_cap,
            K::VideoBackgroundFps => current.video.background_fps = opened.video.background_fps,
            K::VideoVsync => current.video.vsync = opened.video.vsync,
            K::VideoSmoothLighting => current.video.smooth_lighting = opened.video.smooth_lighting,
            K::VideoClouds => current.video.clouds = opened.video.clouds,
            K::VideoEntityShadows => current.video.entity_shadows = opened.video.entity_shadows,
            K::VideoComfortExposure => {
                current.video.comfort_exposure = opened.video.comfort_exposure
            }
            K::VideoDynamicLights => current.video.dynamic_lights = opened.video.dynamic_lights,
            K::VideoEnchantmentGlint => {
                current.video.enchantment_glint = opened.video.enchantment_glint
            }
            K::VideoIndirectLightBounce => {
                current.video.indirect_light_bounce = opened.video.indirect_light_bounce
            }
            K::VideoDirectionalShadowGameplay => {
                current.video.directional_shadow_gameplay = opened.video.directional_shadow_gameplay
            }
            K::VideoLazyCatchupGameplay => {
                current.video.lazy_catchup_gameplay = opened.video.lazy_catchup_gameplay
            }
            K::VideoLazyCaveMeshing => {
                current.video.lazy_cave_meshing = opened.video.lazy_cave_meshing
            }
            K::VideoRamBudget => current.video.ram_budget_mib = opened.video.ram_budget_mib,
            K::VideoMenuBlur => {
                current.video.menu_background_blurriness =
                    opened.video.menu_background_blurriness
            }
            K::VideoGraphicsMode => current.vanilla.graphics_mode = opened.vanilla.graphics_mode,
            K::VideoAttackIndicator => {
                current.vanilla.attack_indicator = opened.vanilla.attack_indicator
            }
            K::VideoParticles => current.vanilla.particles = opened.vanilla.particles,
            K::VideoPrioritizeChunkUpdates => {
                current.vanilla.prioritize_chunk_updates = opened.vanilla.prioritize_chunk_updates
            }
            K::VideoSimulationDistance => {
                current.vanilla.simulation_distance = opened.vanilla.simulation_distance
            }
            K::VideoEntityDistanceScaling => {
                current.vanilla.entity_distance_scaling = opened.vanilla.entity_distance_scaling
            }
            K::VideoMipmapLevels => current.vanilla.mipmap_levels = opened.vanilla.mipmap_levels,
            K::VideoBiomeBlendRadius => {
                current.vanilla.biome_blend_radius = opened.vanilla.biome_blend_radius
            }
            K::VideoViewBobbing => current.vanilla.view_bobbing = opened.vanilla.view_bobbing,
            K::VideoAutosaveIndicator => {
                current.vanilla.show_autosave_indicator = opened.vanilla.show_autosave_indicator
            }
            K::VideoScreenEffectScale => {
                current.vanilla.screen_effect_scale = opened.vanilla.screen_effect_scale
            }
            K::VideoFovEffectScale => {
                current.vanilla.fov_effect_scale = opened.vanilla.fov_effect_scale
            }
            K::VideoGlintSpeed => current.vanilla.glint_speed = opened.vanilla.glint_speed,
            K::VideoGlintStrength => current.vanilla.glint_strength = opened.vanilla.glint_strength,
            K::DisplayFullscreen => current.fullscreen = opened.fullscreen,
            K::DisplayInvertY => current.mouse_invert_y = opened.mouse_invert_y,
            K::DisplayGamma => current.gamma_pct = opened.gamma_pct,
            K::DisplayGuiScale => current.gui_scale = opened.gui_scale,
            K::KeyBindings => current.keys = opened.keys.clone(),
            K::ControlOperatorItemsTab => {
                current.vanilla.operator_items_tab = opened.vanilla.operator_items_tab
            }
            K::ControlRawMouseInput => {
                current.vanilla.raw_mouse_input = opened.vanilla.raw_mouse_input
            }
            K::ControlMouseWheelSensitivity => {
                current.vanilla.mouse_wheel_sensitivity = opened.vanilla.mouse_wheel_sensitivity
            }
            K::ControlDiscreteMouseScroll => {
                current.vanilla.discrete_mouse_scroll = opened.vanilla.discrete_mouse_scroll
            }
            K::ControlToggleCrouch => {
                current.vanilla.toggle_crouch = opened.vanilla.toggle_crouch
            }
            K::ControlToggleSprint => {
                current.vanilla.toggle_sprint = opened.vanilla.toggle_sprint
            }
            K::ControlAutoJump => current.vanilla.auto_jump = opened.vanilla.auto_jump,
            K::AudioMaster => current.audio.master = opened.audio.master,
            K::AudioMusic => current.audio.music = opened.audio.music,
            K::AudioRecord => current.audio.record = opened.audio.record,
            K::AudioWeather => current.audio.weather = opened.audio.weather,
            K::AudioBlocks => current.audio.blocks = opened.audio.blocks,
            K::AudioHostile => current.audio.hostile = opened.audio.hostile,
            K::AudioFriendly => current.audio.friendly = opened.audio.friendly,
            K::AudioPlayers => current.audio.players = opened.audio.players,
            K::AudioAmbient => current.audio.ambient = opened.audio.ambient,
            K::AudioVoice => current.audio.voice = opened.audio.voice,
            K::AudioDirectional => current.audio.directional_audio = opened.audio.directional_audio,
            K::AudioMaxVolumeCap => current.audio.max_volume_cap = opened.audio.max_volume_cap,
            K::AudioMaxConcurrentSameSound => {
                current.audio.max_concurrent_same_sound = opened.audio.max_concurrent_same_sound
            }
            K::AudioSpatial3d => current.visual.spatial_audio_3d = opened.visual.spatial_audio_3d,
            K::AudioProximityVoice => {
                current.audio.proximity_voice_enabled = opened.audio.proximity_voice_enabled
            }
            K::AudioVoicePushToTalk => {
                current.audio.voice_push_to_talk = opened.audio.voice_push_to_talk
            }
            K::AudioVoiceMicMute => current.audio.voice_mic_muted = opened.audio.voice_mic_muted,
            K::ShadersEnabled => {
                current.shader_quick.shaders_enabled = opened.shader_quick.shaders_enabled
            }
            K::VisualStylePreset => current.visual.preset = opened.visual.preset,
            K::ExternalShaderPack => {
                current.visual.external_shader_pack_name =
                    opened.visual.external_shader_pack_name.clone()
            }
            K::BlocksAndSkins3d => {
                current.visual.blocks_and_skins_3d = opened.visual.blocks_and_skins_3d
            }
            K::WorldEffects => current.visual.world_effects = opened.visual.world_effects,
            K::WorldEffectsDetail => {
                current.visual.world_effects_detail = opened.visual.world_effects_detail.clone()
            }
            K::CameraMicroMotion => {
                current.visual.camera_micro_motion = opened.visual.camera_micro_motion
            }
            K::Cubic3dFlora => current.visual.cubic_3d_flora = opened.visual.cubic_3d_flora,
            K::Cubic3dBlocks => current.visual.cubic_3d_blocks = opened.visual.cubic_3d_blocks,
            K::HybridCubicClouds => {
                current.visual.hybrid_cubic_clouds = opened.visual.hybrid_cubic_clouds
            }
            K::StellarNightSky => {
                current.visual.stellar_night_sky = opened.visual.stellar_night_sky
            }
            K::FovDeg => current.fov_deg = opened.fov_deg,
            K::MouseSensitivityPct => current.mouse_sensitivity_pct = opened.mouse_sensitivity_pct,
            K::ZoomDivisorTenths => current.zoom_divisor_tenths = opened.zoom_divisor_tenths,
            K::QolLookingAtHud => current.qol_looking_at_hud = opened.qol_looking_at_hud,
            K::QolInventoryDragControls => {
                current.inventory_drag_controls = opened.inventory_drag_controls
            }
            K::QolInventorySort => current.qol_inventory_sort = opened.qol_inventory_sort,
            K::ZshCommandBar => current.zsh_command_bar = opened.zsh_command_bar,
            K::QolSmoothZoom => current.qol.smooth_zoom = opened.qol.smooth_zoom,
            K::QolToolWarnPercent => current.qol.tool_warn_percent = opened.qol.tool_warn_percent,
            K::QolPreventToolBreak => {
                current.qol.prevent_tool_break = opened.qol.prevent_tool_break
            }
            K::QolChatHistoryLines => {
                current.qol.chat_history_lines = opened.qol.chat_history_lines
            }
            K::QolRetainChatOnReconnect => {
                current.qol.retain_chat_on_reconnect = opened.qol.retain_chat_on_reconnect
            }
            K::QolCrashReportMode => current.qol.crash_report_mode = opened.qol.crash_report_mode,
            K::QolShowSupportLinks => {
                current.qol.show_support_links = opened.qol.show_support_links
            }
            K::QolCompactDebugHud => {
                current.qol.compact_debug_hud = opened.qol.compact_debug_hud.clone()
            }
            K::QolShowSubtitles => current.qol.show_subtitles = opened.qol.show_subtitles,
            K::QolAutoReconnect => current.qol.auto_reconnect = opened.qol.auto_reconnect,
            K::QolAutoReplenish => current.qol.auto_replenish = opened.qol.auto_replenish,
            K::QolQuickStack => current.qol.quick_stack_nearby = opened.qol.quick_stack_nearby,
            K::QolFoodPreview => {
                current.qol.food_saturation_preview = opened.qol.food_saturation_preview
            }
            K::QolShulkerPeek => current.qol.shulker_tooltip_peek = opened.qol.shulker_tooltip_peek,
            K::QolChatScrollLock => current.qol.chat_scroll_lock = opened.qol.chat_scroll_lock,
            K::QolToastNotifications => {
                current.qol.toast_notifications = opened.qol.toast_notifications
            }
            K::QolRecipeOverlay => {
                current.qol.recipe_overlay_enabled = opened.qol.recipe_overlay_enabled
            }
            K::FpMinimapMode => current.fair_play.minimap_mode = opened.fair_play.minimap_mode,
            K::FpAllowCaveMap => current.fair_play.allow_cave_map = opened.fair_play.allow_cave_map,
            K::FpAllowMobRadar => {
                current.fair_play.allow_mob_radar = opened.fair_play.allow_mob_radar
            }
            K::FpPlayerRadarScope => {
                current.fair_play.player_radar_scope = opened.fair_play.player_radar_scope
            }
            K::FpAllowWaypointTeleport => {
                current.fair_play.allow_waypoint_teleport = opened.fair_play.allow_waypoint_teleport
            }
            K::FpHostAntiXray => current.fair_play.host_anti_xray = opened.fair_play.host_anti_xray,
            K::FpHostHideUnderground => {
                current.fair_play.host_hide_underground = opened.fair_play.host_hide_underground
            }
            K::FpHostAntiFullbright => {
                current.fair_play.host_anti_fullbright = opened.fair_play.host_anti_fullbright
            }
            K::Language => {
                current.language = opened.language;
                current.locale = opened.locale;
                current.locale_code = opened.locale_code.clone();
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Adaptive startup telemetry (instant boot + live loading timeline)
// ---------------------------------------------------------------------------

/// One measured stage of the client boot sequence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartupStageTiming {
    /// Short stage name (`"kernel-init"`, `"mod-scan"`, ...).
    pub stage: String,
    /// Wall time the stage consumed, milliseconds.
    pub duration_ms: u32,
    /// Optional extra context (`"42 mods"`, `"wgpu"`).
    pub detail: String,
}

/// Whole-boot timing the launcher fills in. Fast boots
/// (`total_ms < 250`) never show a splash; slower ones feed the live
/// progress overlay, and afterwards a compact `Boot: N ms` badge stays
/// available on Title/About.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StartupTimeline {
    /// End-to-end boot time, milliseconds.
    pub total_ms: u32,
    /// Per-stage breakdown, in execution order.
    pub stages: Vec<StartupStageTiming>,
    /// Mods that ran on the native hot path.
    pub native_mods: u32,
    /// Mods automatically routed onto the wgpu path.
    pub wgpu_routed_mods: u32,
    /// Mods quarantined by fault isolation during boot.
    pub quarantined_mods: u32,
}

/// Boot at or above this many milliseconds shows the live overlay.
pub const LIVE_LOADING_OVERLAY_MIN_MS: u32 = 250;

impl StartupTimeline {
    /// `true` only when the boot was slow enough to be worth a live
    /// splash (`>= 250 ms`); fast boots go straight to Title.
    pub fn should_show_live_overlay(&self) -> bool {
        self.total_ms >= LIVE_LOADING_OVERLAY_MIN_MS
    }
}

// ---------------------------------------------------------------------------
// Friends invite codes (MEGU-XXXX-XXXX, Crockford Base32)
// ---------------------------------------------------------------------------

/// Crockford Base32 alphabet: digits + letters minus ambiguous I/L/O/U.
const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Render a 40-bit code as `MEGU-XXXX-XXXX` (Crockford Base32).
pub fn invite_code_display(value: u64) -> String {
    let v = value & 0xff_ffff_ffff;
    let mut d = [b'0'; 8];
    for (i, ch) in d.iter_mut().enumerate() {
        *ch = CROCKFORD[((v >> (35 - 5 * i)) & 31) as usize];
    }
    let body = String::from_utf8_lossy(&d);
    format!("MEGU-{}-{}", &body[..4], &body[4..])
}

/// Tolerant-but-fail-closed `MEGU-XXXX-XXXX` parse: optional `MEGU`
/// prefix, optional hyphens, case-insensitive, `o→0`, `i/l→1`; anything
/// else is `None`.
pub fn invite_code_parse(text: &str) -> Option<u64> {
    let mut norm = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch == '-' {
            continue;
        }
        if !ch.is_ascii() {
            return None;
        }
        norm.push(ch.to_ascii_uppercase());
    }
    let body = norm.strip_prefix("MEGU").unwrap_or(&norm);
    if body.len() != 8 {
        return None;
    }
    let mut value = 0u64;
    for &b in body.as_bytes() {
        let digit = match b {
            b'O' => b'0',
            b'I' | b'L' => b'1',
            other => other,
        };
        let idx = CROCKFORD.iter().position(|&c| c == digit)? as u64;
        value = (value << 5) | idx;
    }
    Some(value)
}

/// Deterministic splitmix64 step for invite-code generation. The caller
/// supplies the seed (`UiState::invite_seed`) — this crate never reads a
/// clock, so generation order is fully reproducible for a given seed.
pub fn next_invite_code(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^= z >> 31;
    z & 0xff_ffff_ffff
}

// ---------------------------------------------------------------------------
// Mod sync consent
// ---------------------------------------------------------------------------

/// What the host wants to do with one mod.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModSyncChange {
    Added,
    Updated,
    Removed,
}

impl ModSyncChange {
    pub const fn marker(self) -> &'static str {
        match self {
            Self::Added => "+",
            Self::Updated => "~",
            Self::Removed => "-",
        }
    }
}

/// One pending mod change, shown verbatim in the consent list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModSyncEntry {
    pub name: String,
    /// Hex SHA-256 digest displayed (truncated) and carried to the
    /// installer so it can verify the staged file.
    pub sha256_hex: String,
    pub change: ModSyncChange,
}

/// One row in the one-screen reconnect diagnostic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModSyncPromptRow {
    pub mod_id: String,
    pub required_version: String,
    pub installed_version: Option<String>,
    pub sha512: Option<String>,
    pub sha256: Option<String>,
    pub modrinth_slug: Option<String>,
}

/// Host supplied display state for the explicit Modrinth download prompt.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModSyncPromptState {
    pub server_address: String,
    pub rows: Vec<ModSyncPromptRow>,
    pub progress_label: String,
    pub progress_percent: Option<u8>,
}

impl ModSyncEntry {
    pub fn added(name: impl Into<String>, sha256_hex: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            sha256_hex: sha256_hex.into(),
            change: ModSyncChange::Added,
        }
    }

    /// Short digest shown in the list (first 12 hex chars). Invalid or
    /// non-ASCII input yields an empty string instead of a byte-slice panic.
    pub fn short_sha(&self) -> &str {
        if !self.sha256_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return "";
        }
        let end = self
            .sha256_hex
            .char_indices()
            .nth(12)
            .map(|(i, _)| i)
            .unwrap_or(self.sha256_hex.len());
        &self.sha256_hex[..end]
    }
}

// ---------------------------------------------------------------------------
// HUD state
// ---------------------------------------------------------------------------

/// Where a HUD-subtitle sound originated, relative to the player.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubtitleDirection {
    /// Sound to the left — drawn `"< label"`.
    Left,
    /// Sound roughly centered — drawn `"label"`.
    Center,
    /// Sound to the right — drawn `"label >"`.
    Right,
    /// Sound behind the player — drawn `"v label"`.
    Behind,
}

/// One accessibility subtitle row; the game fills it, the HUD draws it
/// only when [`QolSettings::show_subtitles`] is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HudSubtitle {
    /// Sound label, e.g. `"Zombie groans"`.
    pub label: String,
    /// Direction marker to render.
    pub direction: SubtitleDirection,
}

/// Vanilla heart sprite family used for the health rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HeartStyle {
    #[default]
    Normal,
    Poisoned,
    Withered,
    Frozen,
    Hardcore,
}

/// Vanilla bossbar color names in protocol order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BossBarColor {
    #[default]
    Pink,
    Blue,
    Red,
    Green,
    Yellow,
    Purple,
    White,
}

impl BossBarColor {
    pub const ALL: [Self; 7] = [
        Self::Pink,
        Self::Blue,
        Self::Red,
        Self::Green,
        Self::Yellow,
        Self::Purple,
        Self::White,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Pink => "pink",
            Self::Blue => "blue",
            Self::Red => "red",
            Self::Green => "green",
            Self::Yellow => "yellow",
            Self::Purple => "purple",
            Self::White => "white",
        }
    }
}

/// A held map snapshot. The pixels are row-major RGBA in a 128×128 grid.
#[derive(Clone, Debug)]
pub struct HudMap {
    pub id: i32,
    pub scale: i8,
    pub locked: bool,
    pub pixels: std::sync::Arc<[[u8; 4]]>,
    pub icons: Vec<HudMapIcon>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HudMapIcon {
    pub kind: i32,
    pub x: i8,
    pub z: i8,
    pub direction: u8,
    pub label: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HudCombat {
    pub in_combat: bool,
    pub ticks: u32,
    pub last_attacker_id: Option<i32>,
}

/// An already projected world-space label, in normalized viewport coordinates.
#[derive(Clone, Debug)]
pub struct HudNametag {
    pub anchor: [f32; 2],
    pub text: String,
    pub color: Option<[u8; 3]>,
}

/// Opt-in hunger/saturation preview the vanilla HUD never paints
/// (`QolSettings::food_saturation_preview`).
///
/// Vanilla draws the drumstick bar alone, so the exact food level and the
/// hidden saturation behind it are carried here and drawn only after the
/// player opts in. The host fills it from the authoritative
/// `set_health` packet; while the toggle is off the field stays `None`
/// and the vanilla bar is untouched.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FoodSaturationPreview {
    /// Vanilla `FoodData.getFoodLevel()`, half-drumstick points (`0..=20`).
    pub food_level: u8,
    /// Vanilla `FoodData.getSaturationLevel()`, food-scale points.
    pub saturation: f32,
}

/// Everything the in-game HUD draws. `health`/`hunger`/`armor` are in
/// vanilla half-icon units (20 = full bar); `air` is in bubbles×30
/// (300 = full). Pure data — the game fills it, the HUD draws it.
#[derive(Clone, Debug)]
pub struct HudState {
    /// Hides every native HUD element (vanilla F1 state).
    pub hud_hidden: bool,
    /// The `shouldShowIcon`-filtered rows `Gui.renderEffects` paints.
    pub status_effects: Vec<LiveStatusEffect>,
    /// Every active effect instance, unfiltered — vanilla
    /// `Player.getActiveEffects()`. The inventory screen's effect column
    /// (`EffectRenderingInventoryScreen`) paints all of them, including the
    /// ones the HUD suppresses.
    pub active_effects: Vec<LiveStatusEffect>,
    pub attack_cooldown: f32,
    pub mount_health: Option<(f32, f32)>,
    pub mount_jump_charge: Option<f32>,
    pub screen_overlay: HudScreenOverlay,
    pub health: f32,
    /// Maximum health in half-heart units; vanilla players normally use
    /// 20, while attribute-modified/modded players can use multiple rows.
    pub max_health: f32,
    /// Heart sprite family for the health rows.
    pub heart_style: HeartStyle,
    /// Convenience hardcore flag kept separate from `heart_style` so a
    /// host can mark hardcore without understanding sprite selection.
    pub hardcore: bool,
    /// Vanilla `Entity.isFullyFrozen()` (`getTicksFrozen() >=
    /// getTicksRequiredToFreeze()`, i.e. 140 ticks): the gate
    /// `Gui$HeartType.a(cmx)` uses for the frozen heart family.
    ///
    /// Distinct from [`HudScreenOverlay::freezing_alpha`], which is the
    /// *partial* frost camera strength (`getPercentFrozen()`); a player can be
    /// visibly frosty long before `isFullyFrozen()` is true.
    pub fully_frozen: bool,
    pub absorption: f32,
    pub armor: u8,
    pub hunger: u8,
    /// Opt-in hunger/saturation preview ([`FoodSaturationPreview`]) —
    /// `None` (the default) means the vanilla drumstick bar is drawn alone,
    /// exactly as vanilla 1.21.1 does it.
    pub food_saturation_preview: Option<FoodSaturationPreview>,
    pub xp_level: u32,
    /// `0.0..=1.0` toward the next level.
    pub xp_progress: f32,
    /// `0..=300` air supply (bubbles hidden at 300).
    pub air: u16,
    /// Local player game mode: `0` survival, `1` creative, `2` adventure,
    /// `3` spectator. `layout::hud` uses it for the vanilla draw gates —
    /// creative and spectator hide the hearts/armor/hunger/air/XP rows,
    /// spectator also drops the hotbar and crosshair.
    pub game_mode: i32,
    /// `(title, fraction)` boss bars, top of screen.
    pub bossbars: Vec<(String, f32)>,
    /// Optional parallel color table for `bossbars`; missing entries use pink.
    pub bossbar_colors: Vec<BossBarColor>,
    /// Item names per hotbar slot (`None` = empty slot).
    pub hotbar: [Option<String>; 9],
    pub offhand: Option<String>,
    pub selected_slot: usize,
    /// Transient message above the hotbar.
    pub actionbar: String,
    /// Chat scrollback, oldest first.
    pub chat_lines: Vec<String>,
    /// Player-list overlay visibility (hold-tab semantics).
    pub show_player_list: bool,
    /// `(name, ping_ms)` for the tab list.
    pub players: Vec<(String, u16)>,
    /// Parallel to `players`; a missing tint uses the standard text color.
    pub player_colors: Vec<Option<[u8; 3]>>,
    pub tab_header: String,
    pub tab_footer: String,
    pub held_map: Option<std::sync::Arc<HudMap>>,
    pub combat: HudCombat,
    pub entity_nametags: Vec<HudNametag>,
    /// Optional mana, casting, cooldown, and custom status overlays.
    pub magic: crate::magic_hud::MagicHudState,
    /// Telemetry snapshot the opt-in Compact Debug HUD overlay reads.
    pub compact_debug_hud_data: CompactDebugHudData,
    /// Directional subtitle rows, newest last (drawn only when
    /// [`QolSettings::show_subtitles`] is on). Live sessions mirror the
    /// spatial subtitle feed here for compatibility; layout suppresses the
    /// legacy rows whenever the richer `subtitle_hud` panel is populated.
    pub subtitles: Vec<HudSubtitle>,
    /// Live spatial-subtitle panel state: the game feeds
    /// [`crate::subtitle_hud::SubtitleHudState::push`] from drained audio
    /// cues and ticks it on the frame clock; the HUD composites it via
    /// [`crate::layout::layout_subtitle_hud`] when `show_subtitles` is on.
    pub subtitle_hud: crate::subtitle_hud::SubtitleHudState,
    /// Crafting-conflict switcher: `total_candidates >= 2` draws one
    /// compact `< k/N >` cycle button; `<= 1` emits nothing at all.
    pub crafting_conflict: CraftingConflictOverlay,
    /// Scoreboard sidebar state (`hud.scoreboard`): objective title +
    /// sorted score entries; hidden until `visible` is set.
    pub scoreboard: ScoreboardState,
    /// Title/subtitle overlay (`hud.title`): vanilla fade timing driven
    /// by [`TitleOverlayState::tick`].
    pub title_overlay: TitleOverlayState,
    /// Jade/WAILA-style looking-at-block overlay (`hud.jade_looking_at`).
    pub looking_at: crate::magic_hud::LookingAtBlockState,
    /// Chat/command input bar mirror: the host fills `open`, `text`,
    /// `cursor` and the completion popup rows each frame while the chat
    /// bar is up; `layout::hud` draws the input box + suggestion popup
    /// bottom-left, vanilla style.
    pub chat_input: crate::hud_widgets::ChatInputOverlay,
    /// Vanilla-style two-column F3 debug overlay (`hud.debug_overlay`):
    /// the host fills it at its own refresh cadence and flips `enabled`
    /// with the F3 chord; `layout::hud` composites it over the HUD —
    /// the `actionbar` keeps carrying real game messages while F3 is up.
    pub debug_overlay: crate::hud_widgets::F3DebugOverlay,
    /// Item cooldown wipe per item name (the same registry id
    /// `hotbar` entries carry): `0.0..=1.0` fraction of the cooldown
    /// remaining. `layout::hud` darkens the top fraction of matching
    /// hotbar slots exactly like vanilla's descending curtain.
    pub item_cooldowns: std::collections::BTreeMap<String, f32>,
    /// Red edge-warning strength `0.0..=1.0` derived from the live world border.
    pub world_border_warning_intensity: f32,
    /// Signed horizontal distance to the nearest world-border wall in blocks.
    pub world_border_distance_blocks: Option<f32>,
    /// Bearing from the player eye position toward the world spawn, degrees.
    pub spawn_compass_bearing_deg: Option<f32>,
    /// `(difficulty, locked)` mirrored from the server's difficulty packet.
    pub server_difficulty: Option<(u8, bool)>,
    /// Server tick rate from `ticking_state` (vanilla default 20).
    pub server_tick_rate: f32,
    pub server_ticks_frozen: bool,
    pub server_tick_steps: i32,
    /// Round-trip time for the most recent play-phase ping probe.
    pub pong_rtt_ms: Option<u32>,
    /// Whether a chunk batch is actively streaming, and its last duration.
    pub chunk_batch_active: bool,
    pub chunk_batch_last_ms: Option<u32>,
    /// Live server MOTD plain-text mirror from `server_data`.
    pub server_motd: Option<String>,
    /// `None` means the negotiated protocol revision does not expose the bit.
    pub server_enforces_secure_chat: Option<bool>,
}

/// One active `MobEffectInstance` the client mirrors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveStatusEffect {
    pub effect_id: i32,
    /// Registry path of the effect (`textures/mob_effect/<name>.png`), the
    /// stable key the icon sprite is derived from.
    pub name: String,
    /// Vanilla `MobEffectInstance.getEffectName`: the localized
    /// `effect.<namespace>.<path>` display name plus the
    /// `enchantment.level.<n>` suffix for amplifiers `1..=9`. The host owns
    /// the language table, so it fills this; only the inventory effect column
    /// paints it.
    pub display_name: String,
    pub amplifier: u8,
    /// Remaining ticks; [`u32::MAX`] is the protocol's infinite sentinel.
    pub duration_ticks: u32,
    /// `MobEffectInstance.isAmbient()` — a beacon/conduit effect. One of the
    /// `MobEffectInstance.compareTo` sort keys the inventory column uses.
    pub ambient: bool,
    pub beneficial: bool,
}

impl LiveStatusEffect {
    /// `mob_effect/<name>` atlas key for this effect's icon, normalised to
    /// the sprite tree's lowercase snake-case spelling.
    pub fn icon_sprite_key(&self) -> String {
        format!(
            "{}{}",
            crate::draw::hud_sprite_ids::MOB_EFFECT_PREFIX,
            self.name.to_ascii_lowercase().replace(' ', "_")
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HudScreenOverlay {
    pub hurt_alpha: f32,
    pub fire_alpha: f32,
    pub underwater_alpha: f32,
    /// `Gui.renderPortalOverlay`'s post-curve alpha. Fed by the Nether
    /// portal transition intensity, never by a confusion or weather state.
    pub portal_alpha: f32,
    /// `Gui.renderCameraOverlays`' powder-snow outline strength, i.e. vanilla
    /// `Entity.getPercentFrozen()` = `min(ticksFrozen, ticksRequired) /
    /// ticksRequired`. It is the *partial* frost camera value, not
    /// [`HudState::fully_frozen`] (`isFullyFrozen()` is `>= 1.0` here).
    pub freezing_alpha: f32,
    pub pumpkin_blur: bool,
    /// `Gui.vignetteBrightness`: the darkening strength the vignette texture
    /// multiplies the frame by, *not* an alpha-over colour. Driven by
    /// [`crate::screen_effects::ScreenEffectsState`]; weather never writes it.
    pub vignette_alpha: f32,
    /// `GameRenderer.render`'s confusion blit intensity — the value vanilla
    /// also turns into its `2.0 -> 1.0` pose scale. Zero whenever the player
    /// has no `CONFUSION` effect or `Options.screenEffectScale` is at its
    /// default `1.0`; see [`crate::screen_effects::confusion_overlay_alpha`].
    pub confusion_alpha: f32,
}

/// Compact in-HUD recipe-conflict resolver state.
///
/// When a crafting station matches more than one recipe for the same
/// inputs (mod packs regularly create such collisions), the game fills
/// `total_candidates` and the HUD draws a single tiny cycle button —
/// the zero-clutter resolution path. `total_candidates <= 1` (or `0`)
/// emits no draw commands and no hit region, so a conflict-free HUD is
/// pixel-identical to vanilla.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CraftingConflictOverlay {
    /// Selected candidate, `0`-based; clicks wrap modulo
    /// `total_candidates`.
    pub selected_index: usize,
    /// Number of conflicting recipes the game reports; the switcher only
    /// exists while this is `>= 2`.
    pub total_candidates: usize,
}

impl CraftingConflictOverlay {
    /// `true` while the switcher must be drawn (two or more candidates).
    pub fn is_active(&self) -> bool {
        self.total_candidates >= 2
    }

    /// Selected candidate clamped into `0..total_candidates` for display.
    pub fn selected(&self) -> usize {
        self.selected_index
            .min(self.total_candidates.saturating_sub(1))
    }
}

// ---------------------------------------------------------------------------
// HUD feature states (scoreboard sidebar, title overlay)
// ---------------------------------------------------------------------------

/// Vanilla sidebar cap: an objective display renders at most 15 rows.
pub const SCOREBOARD_SIDEBAR_MAX_ROWS: usize = 15;

/// Sidebar scoreboard state (`hud.scoreboard`): an objective title plus
/// score entries the game fills from scoreboard S2C packets. Pure data —
/// [`ScoreboardState::sidebar`] converts to the
/// [`crate::hud_widgets::ScoreboardSidebar`] render model and
/// [`crate::layout::layout_scoreboard_sidebar`] draws it on the right
/// edge while [`visible`](Self::visible) is set.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScoreboardState {
    /// Sidebar title; `None` (or empty) draws rows without a header,
    /// matching vanilla's untitled sidebar.
    pub objective_title: Option<String>,
    /// Unsorted score entries; [`sorted_entries`](Self::sorted_entries)
    /// orders them score-descending (label ascending on ties) and caps
    /// at [`SCOREBOARD_SIDEBAR_MAX_ROWS`].
    pub entries: Vec<crate::hud_widgets::ScoreboardEntry>,
    /// Show/hide flag: `false` draws nothing even when populated.
    pub visible: bool,
}

impl ScoreboardState {
    pub fn new() -> Self {
        Self::default()
    }

    /// `true` when a non-empty title or at least one labelled entry
    /// exists to show.
    pub fn has_content(&self) -> bool {
        self.objective_title.as_ref().is_some_and(|t| !t.is_empty())
            || self.entries.iter().any(|e| !e.label.is_empty())
    }

    /// `true` while the sidebar should draw this frame.
    pub fn should_render(&self) -> bool {
        self.visible && self.has_content()
    }

    /// Entries sorted score-descending with label-ascending tie-break,
    /// truncated to the vanilla 15-row sidebar limit.
    pub fn sorted_entries(&self) -> Vec<crate::hud_widgets::ScoreboardEntry> {
        let mut rows = self.entries.clone();
        rows.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.label.cmp(&b.label)));
        rows.truncate(SCOREBOARD_SIDEBAR_MAX_ROWS);
        rows
    }

    /// Convert into the widget-pack render model consumed by
    /// [`crate::layout::layout_scoreboard_sidebar`].
    pub fn sidebar(&self) -> crate::hud_widgets::ScoreboardSidebar {
        crate::hud_widgets::ScoreboardSidebar {
            title: self.objective_title.clone().filter(|t| !t.is_empty()),
            entries: self.sorted_entries(),
        }
    }
}

/// Title/subtitle overlay state (`hud.title`) with vanilla's
/// fade-in / hold / fade-out tick timing. The game calls
/// [`show`](Self::show) when the Set Titles packet arrives and
/// [`tick`](Self::tick) once per client tick; the HUD composites
/// [`overlay`](Self::overlay) — a [`crate::hud_widgets::TitleOverlay`]
/// of [`TimedText`](crate::hud_widgets::TimedText) — while any part is
/// visible.
#[derive(Clone, Debug, PartialEq)]
pub struct TitleOverlayState {
    /// Big centered title; empty means no title line this overlay.
    pub title: String,
    /// Smaller line under the title.
    pub subtitle: String,
    /// Ticks spent fading in (vanilla default 10).
    pub fade_in_ticks: u32,
    /// Ticks held at full alpha (vanilla default 70).
    pub stay_ticks: u32,
    /// Ticks spent fading out (vanilla default 20).
    pub fade_out_ticks: u32,
    /// Ticks since [`show`](Self::show); saturates at `u32::MAX`.
    pub age_ticks: u32,
}

impl Default for TitleOverlayState {
    fn default() -> Self {
        Self::vanilla()
    }
}

impl TitleOverlayState {
    /// An idle overlay with vanilla 1.21.1 timing (10 in / 70 stay /
    /// 20 out ticks) and no text.
    pub fn vanilla() -> Self {
        Self {
            title: String::new(),
            subtitle: String::new(),
            fade_in_ticks: 10,
            stay_ticks: 70,
            fade_out_ticks: 20,
            age_ticks: 0,
        }
    }

    /// Show `title`/`subtitle` with explicit phase lengths and reset the
    /// clock. Empty strings omit that line.
    pub fn show(
        &mut self,
        title: impl Into<String>,
        subtitle: impl Into<String>,
        fade_in_ticks: u32,
        stay_ticks: u32,
        fade_out_ticks: u32,
    ) {
        self.title = title.into();
        self.subtitle = subtitle.into();
        self.fade_in_ticks = fade_in_ticks;
        self.stay_ticks = stay_ticks;
        self.fade_out_ticks = fade_out_ticks;
        self.age_ticks = 0;
    }

    /// [`show`](Self::show) with the vanilla 10/70/20 timing.
    pub fn show_vanilla(&mut self, title: impl Into<String>, subtitle: impl Into<String>) {
        self.show(title, subtitle, 10, 70, 20);
    }

    /// Hide the overlay immediately (next render emits nothing).
    pub fn clear(&mut self) {
        self.title.clear();
        self.subtitle.clear();
        self.age_ticks = 0;
    }

    /// Advance the overlay one client tick (20 ticks per second).
    pub fn tick(&mut self) {
        self.age_ticks = self.age_ticks.saturating_add(1);
    }

    /// Total lifetime in ticks: `fade_in + stay + fade_out`.
    pub fn total_ticks(&self) -> u32 {
        self.fade_in_ticks
            .saturating_add(self.stay_ticks)
            .saturating_add(self.fade_out_ticks)
    }

    /// `true` while title or subtitle text exists and the timing window
    /// has not fully elapsed.
    pub fn is_active(&self) -> bool {
        (!self.title.is_empty() || !self.subtitle.is_empty()) && self.age_ticks < self.total_ticks()
    }

    /// Convert into the widget-pack render model. Returns `None` once
    /// the overlay has fully expired; individual lines may still be
    /// mid-fade (alpha &lt; 1) or fully transparent on the first fade-in
    /// tick — the renderer filters those itself.
    pub fn overlay(&self) -> Option<crate::hud_widgets::TitleOverlay> {
        if !self.is_active() {
            return None;
        }
        let timed = |text: &str| {
            (!text.is_empty()).then(|| crate::hud_widgets::TimedText {
                text: text.to_string(),
                age_ticks: self.age_ticks,
                fade_in_ticks: self.fade_in_ticks,
                stay_ticks: self.stay_ticks,
                fade_out_ticks: self.fade_out_ticks,
            })
        };
        Some(crate::hud_widgets::TitleOverlay {
            title: timed(&self.title),
            subtitle: timed(&self.subtitle),
            actionbar: None,
        })
    }
}

impl Default for HudState {
    fn default() -> Self {
        Self {
            hud_hidden: false,
            status_effects: Vec::new(),
            active_effects: Vec::new(),
            attack_cooldown: 1.0,
            mount_health: None,
            mount_jump_charge: None,
            screen_overlay: HudScreenOverlay::default(),
            health: 20.0,
            max_health: 20.0,
            heart_style: HeartStyle::Normal,
            hardcore: false,
            fully_frozen: false,
            absorption: 0.0,
            armor: 0,
            hunger: 20,
            // Pure vanilla out of the box: the hunger/saturation preview is
            // an opt-in, so the untouched HUD carries no preview data.
            food_saturation_preview: None,
            xp_level: 0,
            xp_progress: 0.0,
            air: 300,
            game_mode: 0,
            bossbars: Vec::new(),
            bossbar_colors: Vec::new(),
            hotbar: Default::default(),
            offhand: None,
            selected_slot: 0,
            actionbar: String::new(),
            chat_lines: Vec::new(),
            show_player_list: false,
            players: Vec::new(),
            player_colors: Vec::new(),
            tab_header: String::new(),
            tab_footer: String::new(),
            held_map: None,
            combat: HudCombat::default(),
            entity_nametags: Vec::new(),
            magic: crate::magic_hud::MagicHudState::default(),
            compact_debug_hud_data: CompactDebugHudData::default(),
            subtitles: Vec::new(),
            subtitle_hud: crate::subtitle_hud::SubtitleHudState::default(),
            crafting_conflict: CraftingConflictOverlay::default(),
            scoreboard: ScoreboardState::default(),
            title_overlay: TitleOverlayState::default(),
            looking_at: crate::magic_hud::LookingAtBlockState::default(),
            chat_input: crate::hud_widgets::ChatInputOverlay::default(),
            debug_overlay: crate::hud_widgets::F3DebugOverlay::default(),
            item_cooldowns: std::collections::BTreeMap::new(),
            world_border_warning_intensity: 0.0,
            world_border_distance_blocks: None,
            spawn_compass_bearing_deg: None,
            server_difficulty: None,
            server_tick_rate: 20.0,
            server_ticks_frozen: false,
            server_tick_steps: 0,
            pong_rtt_ms: None,
            chunk_batch_active: false,
            chunk_batch_last_ms: None,
            server_motd: None,
            server_enforces_secure_chat: None,
        }
    }
}

impl HudState {
    /// A populated state for demos and tests — every bar filled, one
    /// bossbar, a chat line, and three tab-list players.
    pub fn demo() -> Self {
        let mut hotbar: [Option<String>; 9] = Default::default();
        hotbar[0] = Some("Sword".to_string());
        hotbar[1] = Some("Pick".to_string());
        hotbar[2] = Some("Torch".to_string());
        hotbar[8] = Some("Food".to_string());
        Self {
            hud_hidden: false,
            status_effects: Vec::new(),
            active_effects: Vec::new(),
            attack_cooldown: 0.75,
            mount_health: None,
            mount_jump_charge: None,
            screen_overlay: HudScreenOverlay::default(),
            health: 18.0,
            max_health: 20.0,
            heart_style: HeartStyle::Normal,
            hardcore: false,
            fully_frozen: false,
            absorption: 4.0,
            armor: 15,
            hunger: 19,
            food_saturation_preview: None,
            xp_level: 12,
            xp_progress: 0.6,
            air: 210,
            game_mode: 0,
            bossbars: vec![("Ender Dragon".to_string(), 0.65)],
            bossbar_colors: vec![BossBarColor::Pink],
            hotbar,
            offhand: Some("Shield".to_string()),
            selected_slot: 0,
            actionbar: "Demo HUD".to_string(),
            chat_lines: vec!["<Steve> hello".to_string(), "<Alex> hi!".to_string()],
            show_player_list: false,
            players: vec![
                ("Steve".to_string(), 12),
                ("Alex".to_string(), 34),
                ("Megu".to_string(), 88),
            ],
            player_colors: Vec::new(),
            tab_header: String::new(),
            tab_footer: String::new(),
            held_map: None,
            combat: HudCombat::default(),
            entity_nametags: Vec::new(),
            magic: crate::magic_hud::MagicHudState::default(),
            compact_debug_hud_data: CompactDebugHudData::default(),
            subtitles: Vec::new(),
            subtitle_hud: crate::subtitle_hud::SubtitleHudState::default(),
            crafting_conflict: CraftingConflictOverlay::default(),
            scoreboard: ScoreboardState::default(),
            title_overlay: TitleOverlayState::default(),
            looking_at: crate::magic_hud::LookingAtBlockState::default(),
            chat_input: crate::hud_widgets::ChatInputOverlay::default(),
            debug_overlay: crate::hud_widgets::F3DebugOverlay::default(),
            item_cooldowns: std::collections::BTreeMap::new(),
            world_border_warning_intensity: 0.0,
            world_border_distance_blocks: None,
            spawn_compass_bearing_deg: None,
            server_difficulty: None,
            server_tick_rate: 20.0,
            server_ticks_frozen: false,
            server_tick_steps: 0,
            pong_rtt_ms: None,
            chunk_batch_active: false,
            chunk_batch_last_ms: None,
            server_motd: None,
            server_enforces_secure_chat: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Input & actions
// ---------------------------------------------------------------------------

/// Keys the router understands (typing arrives as [`UiInputEvent::CharTyped`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiKey {
    Tab,
    Up,
    Down,
    Left,
    Right,
    Enter,
    Space,
    Escape,
    Backspace,
}

/// Gamepad buttons mapped onto the same navigation semantics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GamepadButton {
    DpadUp,
    DpadDown,
    DpadLeft,
    DpadRight,
    /// South face button (A / Cross): activate.
    South,
    /// East face button (B / Circle): back.
    East,
    /// Start / Menu: pause or back.
    Start,
}

/// Translate a [`crate::gamepad`] engine button into the nav-level
/// [`GamepadButton`] of [`UiInputEvent::GamepadPressed`]. `None` for
/// buttons with no UI navigation role (stick clicks, triggers,
/// shoulders, `Guide`, `West`/`North` face — those still flip
/// [`UiState::input_mode`] to gamepad via the engine's own event feed).
pub fn nav_button(btn: crate::gamepad::GamepadButton) -> Option<GamepadButton> {
    use crate::gamepad::GamepadButton as G;
    Some(match btn {
        G::DpadUp => GamepadButton::DpadUp,
        G::DpadDown => GamepadButton::DpadDown,
        G::DpadLeft => GamepadButton::DpadLeft,
        G::DpadRight => GamepadButton::DpadRight,
        G::South => GamepadButton::South,
        G::East => GamepadButton::East,
        G::Start => GamepadButton::Start,
        _ => return None,
    })
}

/// One device-agnostic input event.
#[derive(Clone, Debug, PartialEq)]
pub enum UiInputEvent {
    /// Mouse moved (updates hover highlight only).
    MouseMove { x: i32, y: i32 },
    /// Primary button pressed at `(x, y)`.
    Click { x: i32, y: i32 },
    /// A control key.
    KeyPressed(UiKey),
    /// A typed character (text fields only).
    CharTyped(char),
    /// A gamepad button press.
    GamepadPressed(GamepadButton),
}

/// What the embedding application must do after input. Pure settings
/// changes report the single marker [`UiAction::SettingsChanged`] — the
/// new value is read from [`UiState::settings`].
#[derive(Clone, Debug, PartialEq)]
pub enum UiAction {
    /// Replace the current screen, pushing it onto the nav stack.
    OpenScreen(Screen),
    /// Notification that the UI state already performed one Back
    /// transition. Hosts must not synthesize a second Escape/pop for it.
    Back,
    /// Quit the game.
    QuitGame,
    /// Start a singleplayer world.
    StartSingleplayer,
    /// Launch the named singleplayer world — a world-list row click
    /// (`seed: None`) or "Create & Play" (`seed` parsed from the seed
    /// field). The host validates `name` with `validate_world_name`.
    PlayWorld {
        /// World folder name under `<gameDir>/saves/`.
        name: String,
        /// Optional seed for a newly created world (`None` = default).
        seed: Option<i64>,
    },
    /// Open the server browser / connect flow.
    StartMultiplayer,
    /// Connect to `address:port` — the Multiplayer screen's Join button
    /// (selected row or the direct-connect field).
    JoinServer {
        /// Resolved host (DNS name or IP literal; never carries a port).
        address: String,
        /// Server port (`1..=65535`).
        port: u16,
    },
    /// Persist the Multiplayer screen's direct-connect field as a new
    /// saved-server row in the host's server-list store.
    SaveServer {
        /// Display name the new row gets.
        name: String,
        /// Resolved host.
        address: String,
        /// Server port (`1..=65535`).
        port: u16,
    },
    /// Rename an existing singleplayer world folder (`Edit World` -> `Save`).
    RenameWorld {
        /// Existing world folder name under `<gameDir>/saves/`.
        old_name: String,
        /// New requested world folder name.
        new_name: String,
    },
    /// Permanently delete a singleplayer world after explicit user confirmation.
    DeleteWorld {
        /// World folder name under `<gameDir>/saves/`.
        name: String,
    },
    /// Update saved-server row `index` in the host's server-list store.
    EditServer {
        /// Index into `multiplayer.servers` (store order).
        index: usize,
        /// Updated display name.
        name: String,
        /// Updated host.
        address: String,
        /// Updated server port (`1..=65535`).
        port: u16,
    },
    /// Remove saved-server row `index` from the host's server-list store.
    DeleteServer {
        /// Index into `multiplayer.servers` (store order).
        index: usize,
    },
    /// Show the advancements overlay (owned by the app layer).
    ShowAdvancements,
    /// Show the statistics screen (owned by the app layer).
    ShowStatistics,
    /// Open a configured URL in the system browser.
    OpenUrl(String),
    /// Open the host application's full shader option editor.
    OpenShaderOptions,
    /// Mint a new host invite code (result appears as `active_invite`).
    GenerateInvite,
    /// Copy `0`'s rendered code to the system clipboard.
    CopyInvite(String),
    /// Revoke the active invite code.
    RevokeInvite,
    /// Guest wants to join using this parsed code value.
    JoinWithCode(u64),
    /// Copy `0` to the system clipboard — the player's own `megu-id:` or
    /// a generated guest link (host reports when no clipboard backend).
    CopyText(String),
    /// Friends screen `[Add]`: pair `friend_id` (a `megu-id:` string)
    /// under `name`. The host validates fail-closed — bad checksum,
    /// duplicate key, or the player's own key are rejected into
    /// `friends.add_error`.
    AddFriend {
        /// Display name for the new friend row.
        name: String,
        /// The pasted `megu-id:` text.
        friend_id: String,
    },
    /// Friends row `[Remove]`: instantly revoke `friend_id` (a
    /// `megu-id:`) from `megu-friends.toml` and kick any live guest
    /// stream via the share session's allowlist refresh.
    RemoveFriend {
        /// Canonical `megu-id:` of the friend to drop.
        friend_id: String,
    },
    /// Host World Sharing cycle landed on a new mode; the host persists
    /// it to `megu-friends.toml` and starts/stops the E2EE share session.
    SetFriendShareMode(FriendShareMode),
    /// A friend row's Selected-Friends checkbox toggled; the host
    /// persists `selected_for_share` and refreshes the live allowlist.
    SetFriendSelected {
        /// Canonical `megu-id:` of the friend toggled.
        friend_id: String,
        /// New `selected_for_share` value.
        selected: bool,
    },
    /// The relay-address field committed; the host persists it to
    /// `megu-friends.toml` (`""` clears) — joins and sharing never need
    /// `--relay` once this is saved.
    SaveRelayAddr {
        /// The typed `host:port` text, verbatim.
        addr: String,
    },
    /// `[Generate Guest Link]`: mint a 128-bit one-off guest token bound
    /// to `friend_id` and compose the shareable `megu-friend:` link —
    /// admits a guest who is not on the always-on allowlist exactly once
    /// while the token entry lives.
    GenerateGuestLink {
        /// Canonical `megu-id:` of the friend the token binds to.
        friend_id: String,
    },
    /// A "Friends & LAN" friend-world row click: the host resolves row
    /// `index` of `multiplayer.friend_worlds` and opens the E2EE join
    /// (`FriendGuestBridge::start_e2ee_friend`).
    JoinFriendWorld {
        /// Index into `multiplayer.friend_worlds`.
        index: usize,
    },
    /// Guest pasted a `megu-friend:` guest link in the join field; the
    /// host parses host id + invite code + 128-bit token and opens the
    /// E2EE join (`start_e2ee_friend_with_token`).
    JoinGuestLink {
        /// The pasted `megu-friend:` link, verbatim.
        link: String,
    },
    /// Player explicitly accepted the pending mod sync; install `0`.
    ApplyModSync(Vec<ModSyncEntry>),
    /// Player explicitly requested the missing dependencies from Modrinth.
    DownloadMissingFromModrinth(Vec<String>),
    /// Player confirmed downloading the listed requirements and reconnecting.
    ConfirmModSyncDownload,
    /// Player cancelled the mod mismatch recovery flow.
    CancelModSync,
    /// Player declined the pending mod sync.
    DeclineModSync,
    /// Player explicitly confirmed `"Send OK?"` on the crash screen.
    SubmitCrashReport,
    /// Death-screen `Respawn` click: the host sends the play-phase
    /// `client_command` packet with action `0` (`PERFORM_RESPAWN`) and
    /// keeps [`Screen::Death`] up until the server's `respawn` /
    /// `set_health` recovery clears [`UiState::death`].
    PerformRespawn,
    /// Death-screen `Title Screen` click (also the only live escape on
    /// hardcore deaths): the host drops the live session and lands on
    /// [`Screen::Title`].
    LeaveWorld,
    /// Save the current bounded packet history to the game directory.
    SaveInstantReplay,
    /// The integrated Mods & Packs screen produced a host action (apply
    /// staged toggles, open the mods folder, fetch deps, ...). `Close`
    /// and `OpenUrl` are flattened into [`UiAction::Back`] /
    /// [`UiAction::OpenUrl`] instead of appearing here.
    ModManager(crate::mod_manager::ModManagerAction),
    /// The recipe & resource browser produced a host action (crafting
    /// grid transfer). `Close` is flattened into [`UiAction::Back`].
    RecipeBrowser(crate::recipe_browser::RecipeBrowserAction),
    /// Open the dedicated vanilla [`Screen::ResourcePacks`] screen — the
    /// Resource Packs entry of the settings grid, or a host hotkey/menu entry.
    OpenResourcePacks,
    /// The Resource Packs screen's `Done`: persist this ordered pack stack
    /// (`resourcePacks` in `options.txt`, highest priority first) and reload
    /// the resource manager.
    ApplyResourcePacks(Vec<String>),
    /// The Resource Packs screen's `Open Pack Folder`: open
    /// `<gameDir>/resourcepacks` in the OS file manager.
    OpenResourcePackFolder,
    /// The claim-map overlay asks the host to run a claims operation
    /// (`claim`/`unclaim`/`SetPlayerPermission`/`RevokePlayer`) on the
    /// `ClaimsWorld` channel. `Close` is flattened into an internal
    /// overlay close and never reaches the host.
    Claims(crate::claims_ui::ClaimsUiAction),
    /// A menu entry asks to open the claim map without knowing where the
    /// player is: the host resolves the dimension and the player's chunk,
    /// double-checks the session is claims-capable, then calls
    /// [`UiState::open_claims_ui`] and releases the mouse grab.
    ///
    /// This is the seam for a Pause-menu or Mods-screen `Claims` button.
    /// `client-ui` cannot raise it on its own — the chunk and the
    /// claims-capable-session check are host facts — and it deliberately
    /// does not add chrome to the vanilla Pause grid, which stays exactly
    /// vanilla (pinned by `pure_vanilla_parity_tests`). The in-game
    /// entrance is [`KEYBIND_MEGU_CLAIMS`] (`KeyM`), which the host
    /// dispatches straight to [`UiState::toggle_claims_ui`].
    OpenClaims,
    /// Player cycled the crafting-conflict switcher; the new candidate
    /// is `hud.crafting_conflict.selected_index`.
    CycleCraftingConflict,
    /// Server-driven sign editor `[Done]`: the host sends the edited sign
    /// text update and closes the edit surface.
    CloseSignEditor,
    /// Command block editor `[Done]`: host sends `set_command_block` packet.
    SaveCommandBlock(CommandBlockState),
    /// Structure block editor commit/action: host sends `set_structure_block`.
    SaveStructureBlock {
        /// Updated structure block configuration.
        state: StructureBlockState,
        /// Triggered Vanilla `UpdateType` (`Update`, `Save`, `Load`, `DetectSize`).
        action: StructureBlockAction,
    },
    /// Jigsaw block editor `[Done]`: host sends `set_jigsaw_block`.
    SaveJigsawBlock(JigsawBlockState),
    /// Jigsaw block editor `[Generate]`: host sends `jigsaw_generate`.
    GenerateJigsaw {
        /// Block coordinates of the edited jigsaw block.
        block_pos: [i32; 3],
        /// Generation depth (`0..=20`).
        levels: u8,
        /// Whether to retain jigsaw blocks in generated structures.
        keep_jigsaws: bool,
    },
    /// One or more settings changed; app should persist.
    SettingsChanged,
}

/// Every interactive element that can own a [`HitRegion`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WidgetId {
    // Title
    TitleSingleplayer,
    TitleMultiplayer,
    TitleFriends,
    TitleMods,
    TitleSettings,
    TitleQuit,
    /// 1-click EN/JA flip — vanilla's globe-button chip on the title
    /// bottom row.
    TitleLanguage,
    /// `?` chip on the title bottom row — opens [`Screen::AboutMegu`].
    TitleAbout,
    WebsiteLink,
    SupportLink,
    ContributeLink,
    ReportLink,
    // Singleplayer world select
    /// A row in the discovered-worlds list; `0` indexes
    /// `singleplayer.worlds`.
    SingleplayerWorld(usize),
    SingleplayerNameField,
    SingleplayerSeedField,
    SingleplayerCreate,
    SingleplayerGameMode,
    SingleplayerDifficulty,
    /// "Allow Commands" toggle on Create New World — disabled (locked
    /// off, no hit region) while `game_mode` is `Hardcore`.
    SingleplayerAllowCommands,
    /// World generator cycle on Create New World (`CreateWorldScreen`'s
    /// World tab).
    SingleplayerWorldType,
    /// "Generate Structures" toggle on Create New World.
    SingleplayerGenerateStructures,
    /// "Bonus Chest" toggle on Create New World.
    SingleplayerBonusChest,
    SingleplayerEdit,
    SingleplayerDelete,
    SingleplayerEditNameField,
    SingleplayerEditSave,
    SingleplayerEditCancel,
    SingleplayerDeleteConfirm,
    SingleplayerDeleteCancel,
    SingleplayerBack,
    SingleplayerListUp,
    SingleplayerListDown,
    // Multiplayer server select
    /// A row in `multiplayer.servers`; `0` indexes the store order the
    /// host loads.
    MultiplayerServer(usize),
    /// Direct-connect / quick-add `host[:port]` text field.
    MultiplayerAddressField,
    MultiplayerJoin,
    MultiplayerDirectConnect,
    MultiplayerDirectJoin,
    MultiplayerDirectCancel,
    MultiplayerAdd,
    MultiplayerEdit,
    MultiplayerEditNameField,
    MultiplayerEditAddressField,
    MultiplayerEditSave,
    MultiplayerEditCancel,
    MultiplayerDelete,
    MultiplayerDeleteConfirm,
    MultiplayerDeleteCancel,
    MultiplayerListUp,
    MultiplayerListDown,
    MultiplayerBack,
    /// A friend-hosted world row in the "Friends & LAN" section; `0`
    /// indexes `multiplayer.friend_worlds`. Click = 1-click E2EE join.
    MultiplayerFriendWorld(usize),
    /// A LAN-discovered world row; `0` indexes `multiplayer.lan_worlds`.
    MultiplayerLanWorld(usize),
    /// "Friends & LAN" section pager.
    MultiplayerFriendLanUp,
    MultiplayerFriendLanDown,
    /// Shortcut into `Screen::Friends` from the section header.
    MultiplayerManageFriends,
    // Technical block screens
    CommandBlockInput,
    CommandBlockMode,
    CommandBlockConditional,
    CommandBlockAlwaysActive,
    CommandBlockTrackOutput,
    CommandBlockDone,
    CommandBlockCancel,
    StructureBlockNameField,
    StructureBlockSeedField,
    StructureBlockMode,
    StructureBlockMirror,
    StructureBlockRotation,
    StructureBlockIgnoreEntities,
    StructureBlockShowAir,
    StructureBlockShowBoundingBox,
    StructureBlockDetect,
    StructureBlockSaveOrLoad,
    StructureBlockDone,
    StructureBlockCancel,
    JigsawPoolField,
    JigsawNameField,
    JigsawTargetField,
    JigsawFinalStateField,
    JigsawJoint,
    JigsawLevels,
    JigsawKeepJigsaws,
    JigsawGenerate,
    JigsawDone,
    JigsawCancel,
    // Advancements screen (`AdvancementsScreen`)
    AdvancementTab(AdvancementTab),
    AdvancementNode(usize),
    AdvancementsDone,
    // Disconnected screen
    DisconnectedBack,
    // Settings chrome
    SettingsDone,
    SettingsAboutMegu,
    SettingsMods,
    /// The vanilla options grid's `Resource Packs...` cell — opens the
    /// dedicated [`Screen::ResourcePacks`] screen (vanilla `PackSelectionScreen`),
    /// not the Mods & Packs manager.
    SettingsResourcePacks,
    // About Megu
    AboutBack,
    TabVideo,
    TabAudio,
    TabShaders,
    TabQol,
    TabFairPlay,
    TabLanguage,
    TabControls,
    ControlKey(usize),
    /// `ControlsScreen`'s `Key Binds...` button — swaps the Controls page to
    /// [`KeyBindsView::Binds`].
    ControlKeyBinds,
    /// One row of the Key Binds list (index into
    /// [`KeyBindsView`]'s flattened row order).
    KeyBindRow(usize),
    /// The per-row `Reset` button of the Key Binds list.
    KeyBindReset(usize),
    /// `Reset All` — restores every vanilla and mod default binding.
    KeyBindResetAll,
    /// `Done` on the Key Binds list, back to the Controls overview.
    KeyBindBack,
    /// Vanilla `Options.sensitivity()`: the percent slider over
    /// [`UiSettings::mouse_sensitivity_pct`] on the Controls tab. Its track
    /// is the `10..=200` percent the setting already prints, so a click maps
    /// its x onto that track through
    /// [`UiSettings::set_mouse_sensitivity_pct`] and Left/Right step one
    /// vanilla 2 % stop — the integrated `pct / 200` option mapping and the
    /// 10 % floor stay with the setting.
    ///
    /// `layout::controls_tab` paints this row through
    /// `OptSlot::Live(WidgetId::ControlSensitivity, SettingKey::MouseSensitivityPct)`.
    ControlSensitivity,
    QolBuiltin(usize),
    CompactDebugHudSegment(usize),
    VideoFullscreen,
    VideoInvertY,
    VideoGamma,
    VideoGuiScale,
    // Video tab
    VideoPreset,
    VideoViewDistance,
    VideoLod,
    VideoGpuBackend,
    VideoFpsSlider,
    VideoFpsField,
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
    /// Vanilla `Options.graphicsMode` cycle on the Video tab:
    /// `0` Fast / `1` Fancy / `2` Fabulous!, driving
    /// [`crate::vanilla_options::VanillaOptions::graphics_mode`].
    VideoGraphicsMode,
    /// Vanilla `Options.menuBackgroundBlurriness` slider on the Video
    /// tab — drives [`VideoSettings::menu_background_blurriness`]
    /// (`0..=10`) through `OptSlot::Live(WidgetId::VideoMenuBlur,
    /// SettingKey::VideoMenuBlur)`.
    VideoMenuBlur,
    /// Vanilla `Options.attackIndicator` cycle on the Video tab.
    VideoAttackIndicator,
    /// Vanilla `Options.particles` cycle.
    VideoParticles,
    /// Vanilla `Options.prioritizeChunkUpdates` cycle.
    VideoPrioritizeChunkUpdates,
    /// Vanilla `Options.simulationDistance` slider.
    VideoSimulationDistance,
    /// Vanilla `Options.entityDistanceScaling` slider.
    VideoEntityDistanceScaling,
    /// Vanilla `Options.mipmapLevels` slider.
    VideoMipmapLevels,
    /// Vanilla `Options.biomeBlendRadius` slider.
    VideoBiomeBlendRadius,
    /// Vanilla `Options.bobView` cycle.
    VideoViewBobbing,
    /// Vanilla `Options.autosaveIndicator` cycle.
    VideoAutosaveIndicator,
    /// Vanilla `Options.screenEffectScale` slider.
    VideoScreenEffectScale,
    /// Vanilla `Options.fovEffectScale` slider.
    VideoFovEffectScale,
    /// Vanilla `Options.glintSpeed` slider.
    VideoGlintSpeed,
    /// Vanilla `Options.glintStrength` slider.
    VideoGlintStrength,
    /// Vanilla `OptionsScreen`'s `FOV` slider, painted by the
    /// [`SettingsLayoutMode::VanillaOptionsGrid`] chrome. Click maps x
    /// onto the `30..=110` degree track [`UiSettings::fov_deg`] already
    /// clamps to.
    OptionsFov,
    /// One button of the vanilla options grid; the payload is the
    /// [`SettingsTab`] sub-screen it opens (the grid switches to
    /// [`SettingsLayoutMode::VanillaSubScreen`] so that category's
    /// vanilla rows paint).
    OptionsGridTab(SettingsTab),
    /// One `150×20` `OptionsList` cell on a vanilla options sub-screen
    /// (`fri`/`frf`/`frb`/`fra`). Carries the [`VanillaOpt`] so click and
    /// keyboard adjust share one dispatch.
    VanillaOpt(VanillaOpt),
    /// Cycle the local skin arm-width override (`auto` / `wide` / `slim`).
    SkinModel,
    /// Cycle the local custom PNG skin path (`None` + discovered `<game_dir>/skins/*.png`).
    CustomSkin,
    /// `fsz` footer buttons: privacy statement / feedback URLs and the
    /// telemetry-data screen entry (`ad.k().a(...)` — Megu has no
    /// telemetry data screen, so `TelemetryShowData` is painted but
    /// inert).
    TelemetryPrivacy,
    TelemetryFeedback,
    TelemetryShowData,
    /// `fra` footer `options.accessibility.link` → `axj.l`.
    AccessibilityLink,
    /// The grid's one Megu-specific entry, `Megu Settings...` — opens
    /// Megu's tabbed extras screen ([`SettingsLayoutMode::MeguTabbed`]),
    /// which hosts every non-vanilla setting (MeguNatural style,
    /// shaderpacks, spatial audio, QoL, fair-play, custom framerate).
    SettingsMeguSettings,
    /// Footer button on Megu's extras screen: `Vanilla UI` / `バニラ`
    /// returns to the vanilla options grid
    /// ([`SettingsLayoutMode::VanillaOptionsGrid`]).
    SettingsLayoutToggle,
    // Settings session toolbar (mistake-proof undo/redo/discard/reset)
    SettingsUndo,
    SettingsRedo,
    SettingsDiscard,
    SettingsResetDefaults,
    // Shaders tab
    ShadersEnabled,
    ShadersOpenOptions,
    VisualPreset,
    VisualBlocks3d,
    VisualWorldEffects,
    VisualCameraMotion,
    VisualNightSky,
    VisualCubic3dFlora,
    VisualCubic3dBlocks,
    VisualHybridCubicClouds,
    VisualStellarNightSky,
    // Audio tab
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
    /// `Options.directionalAudio` cycle on the Sound screen.
    AudioDirectional,
    AudioMaxVolumeCap,
    AudioMaxConcurrent,
    AudioSpatial3d,
    /// `Proximity Voice` — the opt-in (`VCR1`) native voice chat master
    /// switch at the bottom of the Audio page.
    AudioProximityVoice,
    /// `Voice Mode` — PTT vs Voice Activity. Painted only while
    /// [`AudioSettings::proximity_voice_enabled`] is on.
    AudioVoicePushToTalk,
    /// `Microphone` — Active vs Muted. Painted only while
    /// [`AudioSettings::proximity_voice_enabled`] is on.
    AudioVoiceMicMute,
    /// Vanilla `Options.operatorItemsTab` cycle on the Controls tab.
    ControlOperatorItemsTab,
    /// Vanilla `Options.rawMouseInput` cycle on the Controls tab.
    ControlRawMouseInput,
    /// Vanilla `Options.mouseWheelSensitivity` slider on the Controls tab.
    ControlMouseWheel,
    /// Vanilla `Options.discrete_mouse_scroll` cycle on the Controls tab.
    ControlDiscreteScroll,
    // QoL tab
    QolSmoothZoom,
    QolToolWarn,
    QolPreventBreak,
    QolChatHistory,
    QolRetainChat,
    QolCrashMode,
    QolShowSupportLinks,
    QolCompactDebugHud,
    QolSubtitles,
    QolAutoReconnect,
    QolAutoReplenish,
    QolQuickStack,
    QolFoodPreview,
    QolShulkerPeek,
    QolChatScrollLock,
    QolToasts,
    QolRecipeOverlay,
    // Fair-Play tab
    FpMinimapMode,
    FpCaveMap,
    FpMobRadar,
    FpRadarScope,
    FpWaypointTeleport,
    FpAntiXray,
    FpHideUnderground,
    FpAntiFullbright,
    // Language tab
    LanguageChoice,
    LanguageDetectOs,
    /// One `LanguageSelectScreen` row; `0` indexes
    /// `megu_core::i18n::ALL_BUILTIN_LOCALES` in the order
    /// `layout::language_tab` paints. Clicking selects that locale through
    /// [`UiState::set_locale`], exactly like the shipped screen's row click.
    ///
    /// `layout::language_tab` tags each row with this id so the click reaches
    /// the activation arm.
    LanguageLocale(usize),
    // Telemetry badge (Title/About bottom-right)
    BootBadge,
    // Friends
    FriendsGenerate,
    FriendsCopy,
    FriendsRevoke,
    FriendsJoinField,
    FriendsJoin,
    FriendsBack,
    /// `[Copy ID]` beside the player's own `megu-id:`.
    FriendsCopyId,
    /// Add-friend display-name text field.
    FriendsAddNameField,
    /// Add-friend `megu-id:` text field.
    FriendsAddIdField,
    /// `[Add]` — pair the typed `megu-id:` under the typed name.
    FriendsAdd,
    /// A friend row's name/id zone; `0` indexes `friends.friends`.
    /// Click selects the row for `[Generate Guest Link]`.
    FriendRow(usize),
    /// A friend row's Selected-Friends checkbox; `0` indexes
    /// `friends.friends`.
    FriendSelected(usize),
    /// A friend row's instant `[Remove]`; `0` indexes `friends.friends`.
    FriendRemove(usize),
    /// Host World Sharing cycle toggle (Off / Friends Only / Selected).
    FriendsShareMode,
    /// Saved `Relay Address` text field.
    FriendsRelayField,
    /// `[Generate 128-bit Guest Link]` — one-off token for the selected
    /// friend row.
    FriendsGenerateGuestLink,
    /// `[Copy Guest Link]` — copies `friends.guest_link`.
    FriendsCopyGuestLink,
    /// Friends allowlist pager.
    FriendsListUp,
    FriendsListDown,
    // Mod sync
    ModSyncAccept,
    ModSyncDecline,
    ModSyncDownloadMissing,
    ModSyncPromptConfirm,
    ModSyncPromptCancel,
    // Pause
    PauseBackToGame,
    PauseAdvancements,
    PauseSettings,
    PauseStatistics,
    PauseRecipeBrowser,
    PauseSaveReplay,
    PauseInvite,
    PauseSaveQuit,
    PauseReportBug,
    // Crash recovery (+ confirmation modal)
    CrashSendReport,
    CrashCopyReport,
    CrashReturnTitle,
    ModalOk,
    ModalCancel,
    // Embedded screens — every region the delegated sub-screens emit is
    // re-tagged into this id space so the unified router stays in charge.
    /// A widget inside the integrated Mods & Packs screen.
    ModManager(crate::mod_manager::ModManagerWidgetId),
    /// A widget inside the recipe & resource browser.
    Recipe(crate::recipe_browser::RecipeWidgetId),
    /// Native chrome on the recipe browser: the close/back button the
    /// sub-screen itself does not provide.
    RecipeBrowserDone,
    /// A widget inside the vanilla Resource Packs (`PackSelectionScreen`)
    /// screen — a pack row, one of its hover arrows, or a footer button.
    ResourcePack(crate::resource_packs_screen::PackHit),
    // Server-driven sign editor overlay chrome.
    SignEditorDone,
    // In-game HUD (present only while a crafting conflict is active)
    CraftConflictNext,
    // Death screen
    DeathRespawn,
    DeathTitleScreen,
}

impl WidgetId {
    /// `true` for widgets Left/Right arrows *adjust* instead of moving
    /// focus: sliders and cycle buttons.
    pub const fn adjustable(self) -> bool {
        matches!(
            self,
            Self::VideoPreset
                | Self::VideoViewDistance
                | Self::VideoLod
                | Self::VideoGpuBackend
                | Self::VideoFpsSlider
                | Self::VideoBackgroundFps
                | Self::VideoVsync
                | Self::VideoSmoothLighting
                | Self::VideoClouds
                | Self::VideoEntityShadows
                | Self::VideoRamBudget
                | Self::VideoMenuBlur
                | Self::VideoGraphicsMode
                | Self::VideoAttackIndicator
                | Self::VideoParticles
                | Self::VideoPrioritizeChunkUpdates
                | Self::VideoSimulationDistance
                | Self::VideoEntityDistanceScaling
                | Self::VideoMipmapLevels
                | Self::VideoBiomeBlendRadius
                | Self::VideoViewBobbing
                | Self::VideoAutosaveIndicator
                | Self::VideoScreenEffectScale
                | Self::VideoFovEffectScale
                | Self::VideoGlintSpeed
                | Self::VideoGlintStrength
                | Self::OptionsFov
                | Self::QolBuiltin(_)
                | Self::CompactDebugHudSegment(_)
                | Self::ShadersEnabled
                | Self::VisualPreset
                | Self::VisualBlocks3d
                | Self::VisualWorldEffects
                | Self::VisualCameraMotion
                | Self::VisualNightSky
                | Self::VisualCubic3dFlora
                | Self::VisualCubic3dBlocks
                | Self::VisualHybridCubicClouds
                | Self::VisualStellarNightSky
                | Self::AudioMaster
                | Self::AudioMusic
                | Self::AudioRecord
                | Self::AudioWeather
                | Self::AudioBlocks
                | Self::AudioHostile
                | Self::AudioFriendly
                | Self::AudioPlayers
                | Self::AudioAmbient
                | Self::AudioVoice
                | Self::AudioDirectional
                | Self::AudioMaxVolumeCap
                | Self::AudioMaxConcurrent
                | Self::AudioSpatial3d
                | Self::AudioProximityVoice
                | Self::AudioVoicePushToTalk
                | Self::AudioVoiceMicMute
                | Self::ControlOperatorItemsTab
                | Self::ControlRawMouseInput
                | Self::ControlMouseWheel
                | Self::ControlDiscreteScroll
                | Self::ControlSensitivity
                | Self::QolSmoothZoom
                | Self::QolToolWarn
                | Self::QolPreventBreak
                | Self::QolChatHistory
                | Self::QolRetainChat
                | Self::QolCrashMode
                | Self::QolShowSupportLinks
                | Self::QolCompactDebugHud
                | Self::QolSubtitles
                | Self::QolAutoReconnect
                | Self::QolAutoReplenish
                | Self::QolQuickStack
                | Self::QolFoodPreview
                | Self::QolShulkerPeek
                | Self::QolChatScrollLock
                | Self::QolToasts
                | Self::QolRecipeOverlay
                | Self::FpMinimapMode
                | Self::FpCaveMap
                | Self::FpMobRadar
                | Self::FpRadarScope
                | Self::FpWaypointTeleport
                | Self::FpAntiXray
                | Self::FpHideUnderground
                | Self::FpAntiFullbright
                | Self::LanguageChoice
                | Self::FriendsShareMode
                | Self::FriendSelected(_)
                | Self::VanillaOpt(_)
                | Self::SkinModel
                | Self::CustomSkin
                | Self::JigsawLevels
        )
    }

    /// `true` for editable text fields (typing routes to them).
    pub const fn is_text_field(self) -> bool {
        matches!(
            self,
            Self::VideoFpsField
                | Self::FriendsJoinField
                | Self::FriendsAddNameField
                | Self::FriendsAddIdField
                | Self::FriendsRelayField
                | Self::SingleplayerNameField
                | Self::SingleplayerSeedField
                | Self::SingleplayerEditNameField
                | Self::MultiplayerAddressField
                | Self::MultiplayerEditNameField
                | Self::MultiplayerEditAddressField
                | Self::CommandBlockInput
                | Self::StructureBlockNameField
                | Self::StructureBlockSeedField
                | Self::JigsawPoolField
                | Self::JigsawNameField
                | Self::JigsawTargetField
                | Self::JigsawFinalStateField
        )
    }
}

/// A clickable/focusable rectangle produced by the layout pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HitRegion {
    pub id: WidgetId,
    pub rect: UiRect,
    /// Modal regions: the only live regions while a modal is open.
    pub modal: bool,
}

impl HitRegion {
    pub const fn new(id: WidgetId, rect: UiRect) -> Self {
        Self {
            id,
            rect,
            modal: false,
        }
    }

    pub const fn modal(id: WidgetId, rect: UiRect) -> Self {
        Self {
            id,
            rect,
            modal: true,
        }
    }

    pub const fn contains(self, x: i32, y: i32) -> bool {
        self.rect.contains(x, y)
    }
}

/// Modal overlays (block input to the screen underneath).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiModal {
    /// `"Send OK?"` gate before a crash report leaves the machine.
    ConfirmSendCrashReport,
    /// `"Reset all settings to defaults?"` gate — a single accidental
    /// click can never wipe the session's settings.
    ConfirmResetDefaults,
    /// Per-stage boot timeline opened from the `Boot: N ms` badge.
    StartupTimeline,
}

// ---------------------------------------------------------------------------
// UI state
// ---------------------------------------------------------------------------

/// Largest accepted FPS field text (`"2000"`, `0` handled separately).
const FPS_FIELD_MAX_LEN: usize = 4;
/// Largest accepted join field text — a `MEGU-XXXX-XXXX` invite code or
/// a `megu-friend:megu-id:<58>:<8>:<26>` guest link (≈115 chars + slack).
const JOIN_FIELD_MAX_LEN: usize = 128;
/// Largest accepted add-friend display-name text.
const FRIEND_NAME_FIELD_MAX_LEN: usize = 32;
/// Largest accepted add-friend `megu-id:` text (8 + 58 + slack).
const FRIEND_ID_FIELD_MAX_LEN: usize = 80;
/// Largest accepted saved-relay `host:port` text.
const RELAY_FIELD_MAX_LEN: usize = 260;
/// Largest accepted world-name field text on [`Screen::Singleplayer`].
const WORLD_NAME_FIELD_MAX_LEN: usize = 64;
/// Largest accepted seed field text on [`Screen::Singleplayer`].
const WORLD_SEED_FIELD_MAX_LEN: usize = 64;
/// Vanilla cycle-button / edit-box height on `CreateWorldScreen`.
pub const CREATE_ROW_H: i32 = 20;
/// Height of the embedded Create New World form: World Name / Game Mode,
/// Seed / Difficulty, then the World tab's generator, structure toggle,
/// bonus-chest toggle and Allow Commands toggle — one full-column row each,
/// because a half-column cell cannot hold those captions in either language.
///
/// `crate::layout` paints exactly this box and
/// [`UiState::active_menu_scroll_limit`] clamps the wheel against it, so the
/// painted form and the scroll range read one number.
pub const CREATE_BLOCK_H: i32 = 168;
/// Gap between the create form and the footer band it anchors above.
pub const CREATE_FOOTER_GAP: i32 = 4;
/// Smallest y the create form may scroll up to when no saved worlds exist.
pub const CREATE_TOP_MIN: i32 = 36;
/// Smallest y the create form may anchor to when saved worlds exist: reserves
/// at least one 36-px world row (`48 + 4 + 36 = 88`) plus the 8-px heading gap
/// so a short viewport (e.g. 1280×720 at Auto scale 3 = 426×240 logical px)
/// never crushes the saved-world list to zero rows.
pub const CREATE_TOP_MIN_WITH_WORLDS: i32 = 96;
/// Crash report preview cap: 4 KiB of already-redacted markdown.
pub const CRASH_PREVIEW_MAX_BYTES: usize = 4096;

/// The [`Screen::Singleplayer`] world select & "Create New World" flow.
///
/// The host fills `worlds` from `<gameDir>/saves/` (sorted
/// deterministically) each time the screen opens; the fields are pure
/// UI-side text the host reads back through [`UiAction::PlayWorld`].
#[derive(Clone, Debug)]
pub struct SingleplayerState {
    /// Discovered world folder names, sorted deterministically.
    pub worlds: Vec<String>,
    /// Currently highlighted world row for Play / Edit / Delete flows.
    pub selected: Option<usize>,
    /// Active sub-view (`List`, `EditWorld`, or `ConfirmDeleteWorld`).
    pub sub_view: SingleplayerSubView,
    /// Editable target name while [`SingleplayerSubView::EditWorld`] is open.
    pub edit_name_text: String,
    /// Editable "World Name" text for a new world (default `"New World"`).
    pub new_name: String,
    /// Editable "Seed" text: blank = server default, a signed integer is
    /// used verbatim, anything else maps through Java's
    /// `String.hashCode()` — the same string-seed mapping vanilla world
    /// creation applies (see [`seed_from_text`]).
    pub seed_text: String,
    /// First visible row in `worlds` when the list overflows the panel.
    pub scroll: usize,
    pub game_mode: SingleplayerGameMode,
    pub difficulty: SingleplayerDifficulty,
    /// "Allow Commands" (cheats) toggle for the world being created.
    /// Defaults to the game mode's vanilla value
    /// ([`SingleplayerGameMode::vanilla_allow_commands`]) and re-syncs on
    /// every mode change until the user touches the toggle
    /// (`allow_commands_overridden`). Hardcore always resolves to `false`.
    pub allow_commands: bool,
    /// `true` once the user has explicitly toggled `allow_commands` —
    /// afterwards game-mode cycling leaves the choice alone. Vanilla
    /// still forces the toggle back off when cycling into Hardcore.
    pub allow_commands_overridden: bool,
    /// World tab: the generator preset the new world is created with.
    pub world_type: SingleplayerWorldType,
    /// World tab: vanilla `generate-structures` (jar default `true`).
    pub generate_structures: bool,
    /// World tab: vanilla bonus chest next to the spawn point (default off).
    pub bonus_chest: bool,
    name_focused: bool,
    seed_focused: bool,
    edit_name_focused: bool,
}

/// Active sub-surface on [`Screen::Singleplayer`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SingleplayerSubView {
    /// Main world list + Create New World form.
    #[default]
    List,
    /// Vanilla `EditWorldScreen` rename dialog for `worlds[index]`.
    EditWorld(usize),
    /// Vanilla `ConfirmScreen` delete confirmation for `worlds[index]`.
    ConfirmDeleteWorld(usize),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SingleplayerGameMode {
    #[default]
    Survival,
    Creative,
    Hardcore,
}

impl SingleplayerGameMode {
    /// Vanilla 1.21.1 "Allow Commands" default for this game mode —
    /// Creative ships with cheats on; Survival does not; Hardcore locks
    /// the toggle off entirely.
    pub const fn vanilla_allow_commands(self) -> bool {
        matches!(self, Self::Creative)
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SingleplayerDifficulty {
    Peaceful,
    Easy,
    #[default]
    Normal,
    Hard,
}

/// Vanilla `WorldPresets` entries `CreateWorldScreen`'s World tab offers, in
/// the order the screen cycles them.
///
/// The variants are the presets, not a registry copy: the host forwards
/// [`SingleplayerWorldType::level_type`] to the integrated server, which reads
/// the preset JSON (`worldgen/world_preset/<path>.json`) from the vanilla jar
/// the same way `DedicatedServerProperties` resolves `level-type`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SingleplayerWorldType {
    #[default]
    Default,
    Superflat,
    LargeBiomes,
    Amplified,
    SingleBiome,
}

impl SingleplayerWorldType {
    /// The cycle order the World tab's button walks.
    pub const ALL: [Self; 5] = [
        Self::Default,
        Self::Superflat,
        Self::LargeBiomes,
        Self::Amplified,
        Self::SingleBiome,
    ];

    /// The next preset in [`Self::ALL`].
    pub const fn next(self) -> Self {
        match self {
            Self::Default => Self::Superflat,
            Self::Superflat => Self::LargeBiomes,
            Self::LargeBiomes => Self::Amplified,
            Self::Amplified => Self::SingleBiome,
            Self::SingleBiome => Self::Default,
        }
    }

    /// `MEGU_LEVEL_TYPE`'s value for this preset. `default` is the server's own
    /// `minecraft:normal`; the rest are the wire spellings the integrated
    /// server's `resolve_overworld_generator` accepts.
    pub const fn level_type(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Superflat => "flat",
            Self::LargeBiomes => "large_biomes",
            Self::Amplified => "amplified",
            Self::SingleBiome => "single_biome",
        }
    }
}

/// Create-world options selected on the Singleplayer screen. Kept as a
/// small copyable payload because `UiAction::PlayWorld` is a stable
/// cross-crate contract; hosts forward this alongside that action.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorldLaunchOptions {
    pub game_mode: SingleplayerGameMode,
    pub difficulty: SingleplayerDifficulty,
    /// "Allow Commands" (cheats) as the create screen resolved it.
    pub allow_commands: bool,
    /// The World tab's generator preset.
    pub world_type: SingleplayerWorldType,
    /// Vanilla `generate-structures`.
    pub generate_structures: bool,
    /// Vanilla `LevelSettings#bonusChest`.
    pub bonus_chest: bool,
}

/// Full create-and-play payload after field validation/defaulting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateWorldPayload {
    pub name: String,
    pub seed: Option<i64>,
    pub game_mode: SingleplayerGameMode,
    pub difficulty: SingleplayerDifficulty,
    /// "Allow Commands" (cheats) exactly as the create screen resolved
    /// it — already forced `false` for Hardcore.
    pub allow_commands: bool,
    /// The World tab's generator preset.
    pub world_type: SingleplayerWorldType,
    /// Vanilla `generate-structures`.
    pub generate_structures: bool,
    /// Vanilla `LevelSettings#bonusChest`.
    pub bonus_chest: bool,
}

impl CreateWorldPayload {
    /// The cross-crate launch payload for `UiAction::PlayWorld`: everything the
    /// create screen chose that survives the stable action contract.
    pub fn launch_options(&self) -> WorldLaunchOptions {
        WorldLaunchOptions {
            game_mode: self.game_mode,
            difficulty: self.difficulty,
            allow_commands: self.allow_commands,
            world_type: self.world_type,
            generate_structures: self.generate_structures,
            bonus_chest: self.bonus_chest,
        }
    }
}

impl SingleplayerState {
    /// The Create New World form is part of the current singleplayer
    /// surface. This predicate keeps scroll plumbing explicit and leaves
    /// room for a future collapsed create panel without changing callers.
    pub fn create_expanded(&self) -> bool {
        true
    }

    /// The game-mode/difficulty pair currently selected in Create World.
    pub fn launch_options(&self) -> WorldLaunchOptions {
        WorldLaunchOptions {
            game_mode: self.game_mode,
            difficulty: self.difficulty,
            allow_commands: self.effective_allow_commands(),
            world_type: self.world_type,
            generate_structures: self.generate_structures,
            bonus_chest: self.bonus_chest,
        }
    }

    /// "Allow Commands" as it applies at world creation — Hardcore locks
    /// cheats off even when the stored flag was left on by a caller that
    /// bypassed the mode-cycle plumbing.
    pub fn effective_allow_commands(&self) -> bool {
        self.allow_commands && self.game_mode != SingleplayerGameMode::Hardcore
    }

    /// `true` while the Edit World name field owns typing.
    pub fn edit_name_field_active(&self) -> bool {
        self.edit_name_focused
    }
}

/// Vertical scroll offsets (logical px) for menu screens whose content
/// can exceed a high-GUI-scale viewport.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MenuScrollState {
    pub settings_video: usize,
    pub settings_audio: usize,
    pub settings_shaders: usize,
    pub settings_qol: usize,
    pub settings_fairplay: usize,
    pub settings_language: usize,
    pub settings_controls: usize,
    pub settings_skin_customization: usize,
    pub settings_online: usize,
    pub settings_chat: usize,
    pub settings_accessibility: usize,
    pub settings_telemetry: usize,
    pub singleplayer_create: usize,
    pub friends: usize,
}

impl Default for SingleplayerState {
    fn default() -> Self {
        Self {
            worlds: Vec::new(),
            selected: None,
            sub_view: SingleplayerSubView::List,
            edit_name_text: String::new(),
            new_name: "New World".to_string(),
            seed_text: String::new(),
            scroll: 0,
            game_mode: SingleplayerGameMode::Survival,
            difficulty: SingleplayerDifficulty::Normal,
            allow_commands: SingleplayerGameMode::Survival.vanilla_allow_commands(),
            allow_commands_overridden: false,
            world_type: SingleplayerWorldType::default(),
            generate_structures: true,
            bonus_chest: false,
            name_focused: false,
            seed_focused: false,
            edit_name_focused: false,
        }
    }
}

/// Resolve the optional seed field to a launch seed: blank (or
/// whitespace-only) is `None` — the server default — a signed integer
/// parses verbatim, and any other text maps through Java's
/// `String.hashCode()` semantics (UTF-16 code units, `h = 31*h + u`),
/// the same string-to-seed rule vanilla world creation uses.
pub fn seed_from_text(text: &str) -> Option<i64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(v) = trimmed.parse::<i64>() {
        return Some(v);
    }
    let mut h: i32 = 0;
    for u in trimmed.encode_utf16() {
        h = h.wrapping_mul(31).wrapping_add(i32::from(u));
    }
    Some(i64::from(h))
}

/// One saved-server row on [`Screen::Multiplayer`]. The host fills these
/// from its persistent store (`megu_servers.toml`) each time the screen
/// opens; `Multiplayer` never reads the disk itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultiplayerServerEntry {
    /// Display name the row shows first.
    pub name: String,
    /// Resolved host (DNS name or IP literal; never carries a port).
    pub address: String,
    /// Server port.
    pub port: u16,
}

/// The [`Screen::Multiplayer`] server select + direct-connect flow.
///
/// The host fills `servers` from its server-list store when the screen
/// opens and persists changes triggered by
/// [`UiAction::SaveServer`]/[`UiAction::DeleteServer`]; the fields are
/// pure UI-side text the host reads back through [`UiAction::JoinServer`]
/// / [`UiAction::SaveServer`].
#[derive(Clone, Debug, Default)]
pub struct MultiplayerScreenState {
    /// Saved servers in store order.
    pub servers: Vec<MultiplayerServerEntry>,
    /// Friend-hosted worlds currently online (host-filled presence feed).
    /// Row clicks are 1-click E2EE joins ([`UiAction::JoinFriendWorld`]).
    pub friend_worlds: Vec<FriendWorldEntry>,
    /// LAN-discovered worlds (host-filled discovery feed). Row clicks
    /// join `address`/`port` directly ([`UiAction::JoinServer`]).
    pub lan_worlds: Vec<LanWorldEntry>,
    /// Highlighted row — the Join button's target when the
    /// direct-connect field is blank.
    pub selected: Option<usize>,
    /// Editable direct-connect / quick-add `host[:port]` text.
    pub address_text: String,
    /// First visible row in `servers` when the list overflows the panel.
    pub scroll: usize,
    /// First visible row across `friend_worlds` + `lan_worlds` in the
    /// "Friends & LAN" section when it overflows its panel.
    pub friend_lan_scroll: usize,
    /// Active sub-view (`List`, `DirectConnect`, `EditServer`, or `ConfirmDeleteServer`).
    pub sub_view: MultiplayerSubView,
    /// Editable server display name while [`MultiplayerSubView::EditServer`] is open.
    pub edit_name_text: String,
    /// Editable `host[:port]` while [`MultiplayerSubView::EditServer`] is open.
    pub edit_address_text: String,
    /// Last inline status/error line (invalid input, store failure) —
    /// rendered as a banner so joins never fail silently.
    pub status: Option<String>,
    address_focused: bool,
    edit_name_focused: bool,
    edit_address_focused: bool,
}

/// Active sub-surface on [`Screen::Multiplayer`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MultiplayerSubView {
    /// Main server list + quick direct-connect bar.
    #[default]
    List,
    /// Vanilla `DirectJoinServerScreen` modal.
    DirectConnect,
    /// Vanilla `EditServerScreen` modal for `servers[index]`.
    EditServer(usize),
    /// Vanilla `ConfirmScreen` delete confirmation for `servers[index]`.
    ConfirmDeleteServer(usize),
}

impl MultiplayerScreenState {
    /// `true` while the direct-connect field owns typing.
    pub fn address_field_active(&self) -> bool {
        self.address_focused
    }

    /// `true` while the Edit Server name field owns typing.
    pub fn edit_name_field_active(&self) -> bool {
        self.edit_name_focused
    }

    /// `true` while the Edit Server address field owns typing.
    pub fn edit_address_field_active(&self) -> bool {
        self.edit_address_focused
    }
}

/// Vanilla 1.21.1 `CommandBlockEntity.Mode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CommandBlockMode {
    #[default]
    Impulse,
    Chain,
    Repeat,
}

impl CommandBlockMode {
    pub const fn next(self) -> Self {
        match self {
            Self::Impulse => Self::Chain,
            Self::Chain => Self::Repeat,
            Self::Repeat => Self::Impulse,
        }
    }
}

/// State backing [`Screen::CommandBlock`] (`CommandBlockEditScreen`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandBlockState {
    pub block_pos: [i32; 3],
    pub command: String,
    pub previous_output: String,
    pub mode: CommandBlockMode,
    pub conditional: bool,
    pub always_active: bool,
    pub track_output: bool,
    command_focused: bool,
}

impl Default for CommandBlockState {
    fn default() -> Self {
        Self {
            block_pos: [0, 0, 0],
            command: String::new(),
            previous_output: String::new(),
            mode: CommandBlockMode::Impulse,
            conditional: false,
            always_active: false,
            track_output: true,
            command_focused: true,
        }
    }
}

impl CommandBlockState {
    pub fn command_field_active(&self) -> bool {
        self.command_focused
    }
}

/// Vanilla 1.21.1 `StructureMode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StructureBlockMode {
    #[default]
    Save,
    Load,
    Corner,
    Data,
}

impl StructureBlockMode {
    pub const fn next(self) -> Self {
        match self {
            Self::Save => Self::Load,
            Self::Load => Self::Corner,
            Self::Corner => Self::Data,
            Self::Data => Self::Save,
        }
    }
}

/// Vanilla 1.21.1 `Mirror`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StructureMirror {
    #[default]
    None,
    LeftRight,
    FrontBack,
}

impl StructureMirror {
    pub const fn next(self) -> Self {
        match self {
            Self::None => Self::LeftRight,
            Self::LeftRight => Self::FrontBack,
            Self::FrontBack => Self::None,
        }
    }
}

/// Vanilla 1.21.1 `Rotation`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StructureRotation {
    #[default]
    None,
    Clockwise90,
    Clockwise180,
    Counterclockwise90,
}

impl StructureRotation {
    pub const fn next(self) -> Self {
        match self {
            Self::None => Self::Clockwise90,
            Self::Clockwise90 => Self::Clockwise180,
            Self::Clockwise180 => Self::Counterclockwise90,
            Self::Counterclockwise90 => Self::None,
        }
    }
}

/// Action kind carried by [`UiAction::SaveStructureBlock`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StructureBlockAction {
    #[default]
    Update,
    Save,
    Load,
    DetectSize,
}

/// State backing [`Screen::StructureBlock`] (`StructureBlockEditScreen`).
#[derive(Clone, Debug, PartialEq)]
pub struct StructureBlockState {
    pub block_pos: [i32; 3],
    pub name: String,
    pub offset: [i32; 3],
    pub size: [i32; 3],
    pub mode: StructureBlockMode,
    pub mirror: StructureMirror,
    pub rotation: StructureRotation,
    pub integrity: f32,
    pub seed: String,
    pub ignore_entities: bool,
    pub show_air: bool,
    pub show_bounding_box: bool,
    name_focused: bool,
    seed_focused: bool,
}

impl Default for StructureBlockState {
    fn default() -> Self {
        Self {
            block_pos: [0, 0, 0],
            name: String::new(),
            offset: [0, 1, 0],
            size: [0, 0, 0],
            mode: StructureBlockMode::Save,
            mirror: StructureMirror::None,
            rotation: StructureRotation::None,
            integrity: 1.0,
            seed: String::new(),
            ignore_entities: true,
            show_air: false,
            show_bounding_box: true,
            name_focused: true,
            seed_focused: false,
        }
    }
}

impl StructureBlockState {
    pub fn name_field_active(&self) -> bool {
        self.name_focused
    }

    pub fn seed_field_active(&self) -> bool {
        self.seed_focused
    }
}

/// Vanilla 1.21.1 `JigsawBlockEntity.JointType`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum JigsawJointType {
    #[default]
    Rollable,
    Aligned,
}

impl JigsawJointType {
    pub const fn next(self) -> Self {
        match self {
            Self::Rollable => Self::Aligned,
            Self::Aligned => Self::Rollable,
        }
    }
}

/// Focused text field inside [`Screen::JigsawBlock`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JigsawField {
    TargetPool,
    Name,
    Target,
    FinalState,
}

/// State backing [`Screen::JigsawBlock`] (`JigsawBlockEditScreen`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JigsawBlockState {
    pub block_pos: [i32; 3],
    pub target_pool: String,
    pub name: String,
    pub target: String,
    pub final_state: String,
    pub joint: JigsawJointType,
    pub levels: u8,
    pub keep_jigsaws: bool,
    focused_field: Option<JigsawField>,
}

impl Default for JigsawBlockState {
    fn default() -> Self {
        Self {
            block_pos: [0, 0, 0],
            target_pool: "minecraft:empty".to_string(),
            name: "minecraft:empty".to_string(),
            target: "minecraft:empty".to_string(),
            final_state: "minecraft:air".to_string(),
            joint: JigsawJointType::Rollable,
            levels: 0,
            keep_jigsaws: true,
            focused_field: Some(JigsawField::TargetPool),
        }
    }
}

impl JigsawBlockState {
    pub fn focused_field(&self) -> Option<JigsawField> {
        self.focused_field
    }
}

/// Vanilla 1.21.1 `AdvancementsScreen` root tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AdvancementTab {
    #[default]
    Story,
    Nether,
    TheEnd,
    Adventure,
    Husbandry,
}

impl AdvancementTab {
    /// All five vanilla 1.21.1 advancement tabs in shipped order.
    pub const ALL: [Self; 5] = [
        Self::Story,
        Self::Nether,
        Self::TheEnd,
        Self::Adventure,
        Self::Husbandry,
    ];

    /// Canonical root advancement resource key for this tab.
    pub const fn root_key(self) -> &'static str {
        match self {
            Self::Story => "minecraft:story/root",
            Self::Nether => "minecraft:nether/root",
            Self::TheEnd => "minecraft:end/root",
            Self::Adventure => "minecraft:adventure/root",
            Self::Husbandry => "minecraft:husbandry/root",
        }
    }

    /// Infer the owning vanilla tab from an advancement resource key.
    pub fn from_key(key: &str) -> Option<Self> {
        let path = key.strip_prefix("minecraft:").unwrap_or(key);
        let category = path.split('/').next()?;
        match category {
            "story" => Some(Self::Story),
            "nether" => Some(Self::Nether),
            "end" => Some(Self::TheEnd),
            "adventure" => Some(Self::Adventure),
            "husbandry" => Some(Self::Husbandry),
            _ => None,
        }
    }

    /// Bilingual tab label (every JA glyph covered by `font_cjk`).
    pub fn label(self, lang: UiLang) -> &'static str {
        match self {
            Self::Story => tr(lang, "Story", "ストーリー"),
            Self::Nether => tr(lang, "Nether", "ネザー"),
            Self::TheEnd => tr(lang, "The End", "ジ・エンド"),
            Self::Adventure => tr(lang, "Adventure", "アドベンチャー"),
            Self::Husbandry => tr(lang, "Husbandry", "のうぎょう"),
        }
    }
}

/// Vanilla 1.21.1 `AdvancementType` frame style (`0` Task, `1` Challenge,
/// `2` Goal).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AdvancementFrame {
    /// Square frame (standard progression step).
    #[default]
    Task,
    /// Spiked/ornate frame (high-difficulty challenge).
    Challenge,
    /// Rounded/chamfered frame (long-term milestone).
    Goal,
}

impl AdvancementFrame {
    /// Decode vanilla's `AdvancementType` wire ordinal (`0 = task`,
    /// `1 = challenge`, `2 = goal`).
    pub const fn from_id(id: i32) -> Self {
        match id {
            1 => Self::Challenge,
            2 => Self::Goal,
            _ => Self::Task,
        }
    }

    /// Bilingual frame type label for tooltips.
    pub fn label(self, lang: UiLang) -> &'static str {
        match self {
            Self::Task => tr(lang, "Task", "タスク"),
            Self::Challenge => tr(lang, "Challenge", "チャレンジ"),
            Self::Goal => tr(lang, "Goal", "ゴール"),
        }
    }
}

/// One node in the [`Screen::Advancements`] node-graph tree.
#[derive(Clone, Debug, PartialEq)]
pub struct AdvancementNode {
    /// Resource-location key (e.g. `minecraft:story/mine_stone`).
    pub key: String,
    /// Parent advancement key, or `None` for tab roots.
    pub parent_id: Option<String>,
    /// Tab that owns this node.
    pub tab: AdvancementTab,
    /// Display title.
    pub title: String,
    /// Display description shown in the hover/selected tooltip.
    pub description: String,
    /// Vanilla frame shape (`Task`, `Goal`, or `Challenge`).
    pub frame: AdvancementFrame,
    /// `true` when hidden until completed (`flags & 0x04`).
    pub hidden: bool,
    /// Tab-grid X coordinate (columns grow left→right).
    pub x: f32,
    /// Tab-grid Y coordinate (rows grow top→bottom).
    pub y: f32,
    /// Completed criteria count.
    pub done: usize,
    /// Total required criteria count.
    pub criteria_total: usize,
}

impl AdvancementNode {
    /// `true` when every required criterion is satisfied.
    pub fn is_complete(&self) -> bool {
        self.done >= self.criteria_total.max(1)
    }
}

/// State backing [`Screen::Advancements`] (`AdvancementsScreen`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AdvancementsState {
    /// Active root tab (`Story`, `Nether`, `The End`, `Adventure`, `Husbandry`).
    pub active_tab: AdvancementTab,
    /// All synced advancement nodes across tabs.
    pub nodes: Vec<AdvancementNode>,
    /// Horizontal pan offset in logical pixels.
    pub scroll_x: f32,
    /// Vertical pan offset in logical pixels.
    pub scroll_y: f32,
    /// Index into `nodes` of the clicked/selected node (fallback tooltip when
    /// no node is hovered).
    pub selected_node: Option<usize>,
}

impl AdvancementsState {
    /// Switch active tab and clear per-tab scroll/selection state.
    pub fn set_tab(&mut self, tab: AdvancementTab) {
        if self.active_tab != tab {
            self.active_tab = tab;
            self.scroll_x = 0.0;
            self.scroll_y = 0.0;
            self.selected_node = None;
        }
    }

    /// Replace the synced advancement set and optionally select a tab.
    pub fn sync(&mut self, nodes: Vec<AdvancementNode>, selected_tab: Option<AdvancementTab>) {
        self.nodes = nodes;
        if let Some(tab) = selected_tab {
            self.active_tab = tab;
        }
        self.selected_node = None;
    }

    /// Visible nodes belonging to `tab` (suppressing hidden incomplete nodes).
    pub fn tab_nodes(&self, tab: AdvancementTab) -> Vec<(usize, &AdvancementNode)> {
        self.nodes
            .iter()
            .enumerate()
            .filter(|(_, node)| node.tab == tab && (!node.hidden || node.is_complete()))
            .collect()
    }

    /// `(completed, total)` count of visible nodes on `tab`.
    pub fn tab_progress(&self, tab: AdvancementTab) -> (usize, usize) {
        let mut completed = 0usize;
        let mut total = 0usize;
        for (_, node) in self.tab_nodes(tab) {
            total += 1;
            if node.is_complete() {
                completed += 1;
            }
        }
        (completed, total)
    }
}

/// The [`Screen::Disconnected`] kick/disconnect reason view. The host
/// fills it when the live session reports `SessionStatus::Disconnected`
/// and drops the session before the screen renders.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DisconnectedScreenState {
    /// Banner title (e.g. `Disconnected`).
    pub title: String,
    /// Exact reason the server/session reported, verbatim.
    pub reason: String,
}

/// One friend-hosted live world row in the "Friends & LAN" section of
/// [`Screen::Multiplayer`]. The host fills these from its friend-presence
/// feed; a row click is a 1-click E2EE join ([`UiAction::JoinFriendWorld`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FriendWorldEntry {
    /// Display name of the hosting friend.
    pub friend_name: String,
    /// Canonical `megu-id:` of the host (pinned by the E2EE handshake).
    pub friend_id: String,
    /// World name the friend registered on the relay.
    pub world_name: String,
    /// Players currently in that world.
    pub online_players: u32,
    /// Host-declared guest cap.
    pub max_players: u32,
    /// Relay `host:port` the world is reachable through.
    pub relay_addr: String,
    /// Invite code the friend world published (`MEGU-XXXX-XXXX`).
    pub invite_code: String,
}

/// One LAN-discovered world row in the "Friends & LAN" section; a row
/// click joins `address`/`port` directly ([`UiAction::JoinServer`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LanWorldEntry {
    /// Display name of the LAN world.
    pub name: String,
    /// Resolved host (IP literal or DNS name).
    pub address: String,
    /// Server port.
    pub port: u16,
    /// Optional motd/player line the discovery feed reported.
    pub motd: String,
}

/// Who a hosted world is shared with over `FRL3-FRIEND`. Mirrors the
/// host's `megu-friends.toml` `share_mode`; strictly one hop — there is
/// no friends-of-friends expansion.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FriendShareMode {
    /// Friend hosting is disabled; the allowlist is always empty.
    #[default]
    Off,
    /// Every paired friend may join.
    FriendsOnly,
    /// Only friends flagged `selected_for_share` may join.
    SelectedFriends,
}

impl FriendShareMode {
    /// The next mode in the `Off → Friends Only → Selected Friends`
    /// cycle; `dir` steps backward when negative.
    pub fn step(self, dir: i32) -> Self {
        const ALL: [FriendShareMode; 3] = [
            FriendShareMode::Off,
            FriendShareMode::FriendsOnly,
            FriendShareMode::SelectedFriends,
        ];
        let i = ALL.iter().position(|m| *m == self).unwrap_or(0) as i32;
        ALL[(i + dir).rem_euclid(ALL.len() as i32) as usize]
    }

    /// Localized label for the cycle toggle.
    pub fn label(self, lang: UiLang) -> &'static str {
        match self {
            FriendShareMode::Off => tr(lang, "Off", "オフ"),
            FriendShareMode::FriendsOnly => tr(lang, "Friends Only", "フレンドのみ"),
            FriendShareMode::SelectedFriends => tr(lang, "Selected Friends", "選択したフレンド"),
        }
    }
}

/// One paired friend row on [`Screen::Friends`]. The host mirrors
/// `megu-friends.toml` here; runtime columns (`connected`, `sas_code`)
/// come from the live share/join sessions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FriendListEntry {
    /// Display name the player gave this friend.
    pub name: String,
    /// Canonical `megu-id:` (rendered truncated).
    pub friend_id: String,
    /// Admitted under [`FriendShareMode::SelectedFriends`].
    pub selected_for_share: bool,
    /// `true` while this friend holds a live guest stream on our world.
    pub connected: bool,
    /// Six-digit `FRL3-FRIEND` transcript SAS from a live pairing
    /// session, when one is known.
    pub sas_code: Option<u32>,
}

/// The [`Screen::Friends`] FRL3 identity + allowlist + host-sharing
/// state. Everything here is a host-maintained mirror of
/// `<gameDir>/megu-friends.toml` plus editable text fields; mutations
/// are emitted as [`UiAction`]s the host persists.
#[derive(Clone, Debug, Default)]
pub struct FriendsScreenState {
    /// The player's own full `megu-id:` (rendered truncated; copied whole).
    pub my_friend_id: String,
    /// Paired friends in store order.
    pub friends: Vec<FriendListEntry>,
    /// Row selected for `[Generate Guest Link]`, if any.
    pub selected: Option<usize>,
    /// Host World Sharing toggle mirror (host writes from the store).
    pub share_mode: FriendShareMode,
    /// `true` while the host's E2EE friend-share session is live.
    pub sharing_active: bool,
    /// Editable saved-relay `host:port` text (persisted via
    /// [`UiAction::SaveRelayAddr`]).
    pub relay_addr_text: String,
    /// Latest generated 128-bit guest link text, if any.
    pub guest_link: Option<String>,
    /// Add-friend display-name field.
    pub add_name_text: String,
    /// Add-friend `megu-id:` field.
    pub add_id_text: String,
    /// Fail-closed add-friend rejection text (bad checksum, duplicate,
    /// self-key) — rendered inline until the next input.
    pub add_error: Option<String>,
    /// Inline status line (share/relay/guest-link feedback).
    pub status: Option<String>,
    /// First visible row in `friends` when the list overflows the panel.
    pub scroll: usize,
    name_focused: bool,
    id_focused: bool,
    relay_focused: bool,
}

impl FriendsScreenState {
    /// `true` while the add-friend name field owns typing.
    pub fn add_name_field_active(&self) -> bool {
        self.name_focused
    }

    /// `true` while the add-friend `megu-id:` field owns typing.
    pub fn add_id_field_active(&self) -> bool {
        self.id_focused
    }

    /// `true` while the relay-address field owns typing.
    pub fn relay_field_active(&self) -> bool {
        self.relay_focused
    }
}

/// Largest accepted direct-connect text (`"[v6]:65535"` + slack).
const SERVER_ADDRESS_FIELD_MAX_LEN: usize = 260;

/// Parse the Multiplayer direct-connect field: `host`, `host:port`, or
/// `[v6]`/`[v6]:port`. A missing port defaults to vanilla's `25565`; a
/// port outside `1..=65535` or an empty host rejects.
pub fn parse_server_address(text: &str) -> Option<(String, u16)> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let (host, port_part) = rest.split_once(']')?;
        let port = match port_part.strip_prefix(':') {
            Some(p) => p.parse::<u16>().ok()?,
            None if port_part.is_empty() => 25565,
            None => return None,
        };
        return (!host.is_empty() && port != 0).then(|| (host.to_string(), port));
    }
    match trimmed.split_once(':') {
        Some((host, port_text)) if !port_text.contains(':') => {
            let port = port_text.parse::<u16>().ok()?;
            (!host.is_empty() && port != 0).then(|| (host.to_string(), port))
        }
        // Multiple colons with no brackets: treat as a bare IPv6 literal.
        Some(_) if trimmed.matches(':').count() > 1 => Some((trimmed.to_string(), 25565)),
        Some(_) => None,
        None => Some((trimmed.to_string(), 25565)),
    }
}

/// One selectable entry in Vanilla 1.21.1 `LanguageSelectScreen`: seeded from
/// the 16 built-in locales at boot and replaced by all installed Vanilla
/// `pack.mcmeta` languages (145 locales) once local Minecraft assets are
/// discovered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AvailableLocale {
    /// Canonical lowercase Vanilla locale code (e.g. `"en_us"`, `"ja_jp"`, `"uk_ua"`).
    pub code: String,
    /// Vanilla `LanguageInfo.toComponent()` display name (`"<name> (<region>)"`).
    pub display_name: String,
}

impl AvailableLocale {
    /// Default built-in locale entries used before local Vanilla assets load.
    pub fn builtin_defaults() -> Vec<Self> {
        ALL_BUILTIN_LOCALES
            .iter()
            .map(|locale| Self {
                code: locale.code().to_owned(),
                display_name: locale.native_name().to_owned(),
            })
            .collect()
    }
}

/// Validate a Vanilla lowercase `lang` code (`en_us`, `ja_jp`, `zlm_arab`, `tok`, ...).
pub fn normalize_locale_code(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()
        && trimmed.len() <= 64
        && trimmed
            .split('_')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric())))
    .then(|| trimmed.to_ascii_lowercase())
}

/// Format Vanilla `%s`, indexed `%1$s`, and escaped `%%` placeholders.
pub fn format_vanilla_translation(pattern: &str, args: &[&str]) -> String {
    let mut out = String::with_capacity(pattern.len());
    let b = pattern.as_bytes();
    let mut i = 0;
    let mut sequential = 0;
    while i < b.len() {
        if b[i] != b'%' {
            let c = pattern[i..].chars().next().unwrap_or('\u{fffd}');
            out.push(c);
            i += c.len_utf8();
            continue;
        }
        if b.get(i + 1) == Some(&b'%') {
            out.push('%');
            i += 2;
            continue;
        }
        let mut j = i + 1;
        let mut idx = None;
        let digits = j;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        if j > digits && b.get(j) == Some(&b'$') {
            idx = std::str::from_utf8(&b[digits..j])
                .ok()
                .and_then(|s| s.parse::<usize>().ok())
                .and_then(|v| v.checked_sub(1));
            j += 1;
        }
        if b.get(j) == Some(&b's') {
            let a = idx.unwrap_or_else(|| {
                let x = sequential;
                sequential += 1;
                x
            });
            if let Some(value) = args.get(a) {
                out.push_str(value);
            } else {
                out.push_str(&pattern[i..=j]);
            }
            i = j + 1;
        } else {
            out.push('%');
            i += 1;
        }
    }
    out
}

/// The whole client UI state machine.
#[derive(Clone, Debug)]
pub struct UiState {
    /// Runtime-provided vanilla or mod translation overrides.
    pub translations: HashMap<String, String>,
    /// Selectable locales shown in `LanguageSelectScreen` (all 145 Vanilla
    /// `pack.mcmeta` languages once local assets are discovered; defaults to
    /// the 16 built-ins).
    pub available_locales: Vec<AvailableLocale>,
    pub creative_inventory: crate::creative_screen::CreativeInventoryState,
    pub bed_sleep_overlay: Option<crate::gameplay_screens::BedSleepOverlay>,
    pub book_editor: Option<crate::gameplay_screens::BookEditorState>,
    pub end_credits: Option<crate::gameplay_screens::EndCreditsState>,
    /// Current screen.
    pub screen: Screen,
    /// Navigation stack for Back/Escape (`navigate` pushes).
    pub nav_stack: Vec<Screen>,
    /// All player-facing settings.
    pub settings: UiSettings,
    /// Which surface [`Screen::Settings`] paints — the vanilla 1.21.1
    /// options grid root (the default), one vanilla sub-screen, or
    /// Megu's tabbed extras. A session-local view choice, deliberately
    /// outside [`UiSettings`] so it never enters the undo/dirty snapshot.
    pub settings_layout: SettingsLayoutMode,
    /// Selected binding row while waiting for a physical key press.
    pub capturing_key_binding: Option<usize>,
    /// GUI scale: `0` = auto (`height/270`, clamped `1..=4`), else fixed.
    pub ui_scale: u8,
    /// Open modal, if any.
    pub modal: Option<UiModal>,
    /// Hit regions cached from the last [`UiState::render`].
    pub hit_regions: Vec<HitRegion>,
    /// Keyboard/gamepad focus: index into `hit_regions`.
    pub focus_index: Option<usize>,
    /// Widget under the mouse cursor.
    pub hover: Option<WidgetId>,

    /// Seed the deterministic invite-code generator starts from. The app
    /// fills this from its own entropy source — this crate reads no clock.
    pub invite_seed: u64,
    /// Generated-but-not-yet-revoked host invite code.
    pub active_invite: Option<u64>,
    /// Guest join field contents (raw text, parsed on Join).
    pub join_code_text: String,
    /// `true` after a failed join-code parse.
    pub join_error: bool,

    /// Pending mod-sync changes shown on [`Screen::ModSyncConsent`].
    pub pending_mod_sync: Vec<ModSyncEntry>,
    /// Missing dependency IDs available for an explicit Modrinth request.
    pub missing_mod_deps: Vec<String>,
    /// Mismatch diagnosis and download progress shown by `ModSyncPrompt`.
    pub mod_sync_prompt: ModSyncPromptState,
    /// `Some(true)` = accepted, `Some(false)` = declined.
    pub mod_sync_decision: Option<bool>,

    /// HUD data the game fills per frame.
    pub hud: HudState,
    /// Server-driven sign-edit session (S2C `open_sign_editor`): while
    /// `Some`, the HUD composites the 4-line editor overlay and the host
    /// routes all keyboard/IME/clipboard input into it.
    pub sign_editor: Option<crate::sign_and_chat::SignEditorState>,
    /// Claim-map overlay (OpenPAC/FTB-Chunks style): while `Some` it
    /// composites over the current screen and owns all input — its
    /// [`crate::claims_ui::ClaimsUiAction`]s surface to the host as
    /// [`UiAction::Claims`]. The host fills chunk/roster data from the
    /// `ClaimsWorld` sync feed and opens it through
    /// [`toggle_claims_ui`](Self::toggle_claims_ui) on
    /// [`KEYBIND_MEGU_CLAIMS`] (or on [`UiAction::OpenClaims`]).
    pub claims_ui: Option<crate::claims_ui::ClaimsUiState>,
    /// Which input family owns the UI right now — keyboard/mouse vs
    /// controller — fed by [`handle_input`](Self::handle_input) through
    /// the `gamepad` engine's tracker. Prompts stay keyboard/mouse until
    /// the first real pad activity arrives.
    pub input_mode: crate::gamepad::InputModeTracker,
    /// Last mouse position, for motion-delta source switching.
    last_mouse: Option<(i32, i32)>,
    /// Death-screen data the live session fills on `player_combat_kill` /
    /// `set_health(<=0)`; rendered while [`Screen::Death`] is up.
    pub death: crate::death_screen::DeathScreenState,
    /// Local anti-misclick countdown of the current death screen. Vanilla
    /// keeps the primary death button inert for the first twenty ticks so
    /// the click that killed the player cannot instantly respawn them; the
    /// countdown is reset by [`show_death`](Self::show_death) and advanced
    /// by [`tick_death`](Self::tick_death), never by a data-only refresh.
    /// It starts elapsed so a host that sets [`Screen::Death`] directly
    /// keeps the pre-existing "buttons live" behaviour.
    pub death_delay: crate::death_screen::DeathEnableDelay,

    /// Last status line the host reported (join failures, invite
    /// results, ...). Rendered on [`Screen::Title`] and
    /// [`Screen::Singleplayer`] so errors never fail silently; the HUD
    /// shows the same text through `hud.chat_lines` in game.
    pub title_status: Option<String>,
    /// `true` while the host composites the rotating 1.21.1 panorama
    /// behind the Title screen — `title()` then skips its opaque menu
    /// gradient so the 3D backdrop shows through (`false` = painted
    /// fallback, e.g. headless).
    pub title_panorama_active: bool,
    /// The [`Screen::Singleplayer`] world select & create state.
    pub singleplayer: SingleplayerState,
    /// The [`Screen::Multiplayer`] server select & direct-connect state.
    pub multiplayer: MultiplayerScreenState,
    /// The [`Screen::Friends`] FRL3 identity/allowlist/sharing state.
    pub friends: FriendsScreenState,
    /// The [`Screen::Disconnected`] kick/drop reason data.
    pub disconnected: DisconnectedScreenState,
    /// The [`Screen::CommandBlock`] editor state.
    pub command_block: CommandBlockState,
    /// The [`Screen::StructureBlock`] editor state.
    pub structure_block: StructureBlockState,
    /// The [`Screen::JigsawBlock`] editor state.
    pub jigsaw_block: JigsawBlockState,
    /// The [`Screen::Advancements`] 5-tab node-graph tree state.
    pub advancements: AdvancementsState,

    /// The crash being shown on [`Screen::CrashRecovery`].
    pub crash: Option<CrashContext>,
    /// `true` after the report was submitted once (button disables).
    pub crash_sent: bool,

    /// Optional link on the About screen — hidden when empty.
    pub support_url: String,
    /// Optional project website, shown on About when configured.
    pub website_url: String,
    /// Optional link on the About screen — hidden when empty.
    pub contribute_url: String,
    /// Optional bug report URL on About and Pause, hidden while empty.
    pub report_url: String,
    /// Current shaderpack display name, or empty for vanilla rendering.
    pub active_shaderpack_name: String,
    /// Current shaderpack profile label, if provided by the host.
    ///
    /// Host-supplied, not derived: [`Self::shader_packs`] carries the
    /// per-pack profile the player picked on the shaders screen, while this
    /// is the label of the profile the loader reports for the pack that
    /// actually owns the frame. `megu-client-gpu` fills
    /// [`Self::active_shaderpack_name`] from the resolved pack path but
    /// reports no profile yet, so `layout`'s extra profile row is absent in
    /// the shipped client until a host supplies one — the row and its
    /// `settings_list_bottom` line are driven purely by this field.
    pub active_shaderpack_profile: String,
    /// Shaderpack selection and options supplied by the host loader.
    pub shader_packs: crate::shader_screen::ShaderPackScreenState,

    /// Mistake-proof settings session: opened snapshot + bounded
    /// undo/redo history + dirty tracking backing [`is_setting_dirty`].
    pub settings_tx: SettingsTransaction,
    /// Optional external Minecraft `.json` language packs layered over
    /// the 16 built-in locales; [`UiState::ui_text`] resolves through it.
    pub i18n_catalog: Option<I18nCatalog>,
    /// Launcher-supplied boot timing; powers the live-loading decision
    /// and the `Boot: N ms` telemetry badge.
    pub startup_timeline: Option<StartupTimeline>,

    /// The integrated ModManager-style Mods & Packs screen
    /// ([`Screen::ModManager`]). The host fills `entries`; `lang`/`ui_scale`
    /// are re-synced from this state on every [`render`](Self::render).
    pub mod_manager: crate::mod_manager::ModManagerState,
    /// The integrated recipe & resource browser
    /// ([`Screen::RecipeBrowser`]). The host fills `index`/`machine_tutorial`;
    /// `lang`/`ui_scale` are re-synced every frame.
    pub recipe_browser: crate::recipe_browser::RecipeBrowserState,
    /// The vanilla Resource Packs screen ([`Screen::ResourcePacks`],
    /// `PackSelectionScreen`). The host fills `available`/`selected` from its
    /// pack discovery and performs [`UiAction::ApplyResourcePacks`];
    /// `ui_scale` is re-synced from this state on every
    /// [`render`](Self::render).
    pub resource_packs: crate::resource_packs_screen::ResourcePacksState,

    /// Bounded top-right toast stack
    /// ([`crate::qol_helpers::ToastQueue`]); rendered by
    /// [`crate::layout::layout_toast_stack`] while
    /// `settings.qol.toast_notifications` is on.
    pub toasts: crate::qol_helpers::ToastQueue,
    /// Controls-page binding table the host syncs; the QoL Controls
    /// section audits it with
    /// [`crate::qol_helpers::detect_keybind_conflicts`].
    pub keybinds: crate::qol_helpers::KeyBindings,
    /// Which Controls surface is painted — the overview or the
    /// category-grouped Key Binds list.
    pub keybinds_view: KeyBindsView,
    /// Action id waiting for a physical input while the Key Binds list is up.
    /// The host completes it; `Escape` unbinds the action instead.
    pub capturing_keybind_id: Option<String>,
    /// Opt-in auto-reconnect countdown state; the host ticks it and
    /// dials [`crate::qol_helpers::AutoReconnectController::dial_target`].
    pub auto_reconnect: crate::qol_helpers::AutoReconnectController,
    /// Chat scroll-lock: while the player reads older chat, incoming
    /// lines count unread instead of yanking the view to the bottom.
    pub chat_scroll: crate::qol_helpers::ChatScrollLockState,
    /// Vanilla `ChatScreen`/`CommandSuggestions` input model: recall
    /// history with draft preservation, Tab cycling + 10-row suggestion
    /// window, and the trust-badged chat log. The live
    /// `ZshCommandBar`/`hud.chat_input` path stays the editable mirror;
    /// this session is the deterministic model hosts/tests drive.
    pub chat_session: ChatSession,
    /// Vertical scroll offsets for scrollable menu screens.
    pub menu_scroll: MenuScrollState,
    /// Discovered local custom PNG skin paths (`<game_dir>/skins/*.png`) cycled
    /// by `WidgetId::CustomSkin`.
    pub custom_skin_candidates: Vec<String>,

    invite_counter: u64,
    fps_field_focused: bool,
    fps_field_text: String,
    fps_field_error: bool,
    join_field_focused: bool,
    /// Physical-pixel viewport of the last [`render`](Self::render), used
    /// to forward pointer input into the embedded screens.
    render_w: u32,
    render_h: u32,
}

/// Megu's own registered key bindings — the `KeyMapping`s the client ships
/// itself, described exactly like a mod's so they join the Controls list, the
/// conflict check and the `Reset` / `Reset All` rules.
///
/// [`KEYBIND_MEGU_CLAIMS`] lives in `key.categories.megu`, which
/// [`crate::layout`] labels `Megu`, so the entry never masquerades as a
/// vanilla action. The two proximity-voice holds ship in the same
/// category and register unconditionally — the opt-in gate is the
/// `Proximity Voice` switch, not the presence of the action.
pub fn megu_keybind_descriptors() -> Vec<crate::qol_helpers::ModKeybindDescriptor> {
    vec![
        crate::qol_helpers::ModKeybindDescriptor {
            mod_id: "megu".to_owned(),
            translation_key: KEYBIND_MEGU_CLAIMS.to_owned(),
            category_key: "key.categories.megu".to_owned(),
            default_key: KEYBIND_MEGU_CLAIMS_DEFAULT.to_owned(),
            context: crate::qol_helpers::KeybindContext::InGame,
        },
        crate::qol_helpers::ModKeybindDescriptor {
            mod_id: "megu".to_owned(),
            translation_key: KEYBIND_VOICE_PTT.to_owned(),
            category_key: "key.categories.megu".to_owned(),
            default_key: KEYBIND_VOICE_PTT_DEFAULT.to_owned(),
            context: crate::qol_helpers::KeybindContext::InGame,
        },
        crate::qol_helpers::ModKeybindDescriptor {
            mod_id: "megu".to_owned(),
            translation_key: KEYBIND_VOICE_MUTE.to_owned(),
            category_key: "key.categories.megu".to_owned(),
            default_key: KEYBIND_VOICE_MUTE_DEFAULT.to_owned(),
            context: crate::qol_helpers::KeybindContext::InGame,
        },
    ]
}

impl Default for UiState {
    fn default() -> Self {
        let mut keybinds = crate::qol_helpers::KeyBindings::vanilla_defaults();
        // Megu's own actions register in the same shape a mod's `KeyMapping`
        // arrives in, so the Controls list owns their rows and `Reset`,
        // `Reset All` and conflict detection all see them.
        keybinds.register_mods(&megu_keybind_descriptors());
        Self {
            translations: HashMap::new(),
            available_locales: AvailableLocale::builtin_defaults(),
            creative_inventory: crate::creative_screen::CreativeInventoryState::default(),
            bed_sleep_overlay: None,
            book_editor: None,
            end_credits: None,
            screen: Screen::Title,
            nav_stack: Vec::new(),
            settings: UiSettings::default(),
            settings_layout: SettingsLayoutMode::default(),
            capturing_key_binding: None,
            ui_scale: 0,
            modal: None,
            hit_regions: Vec::new(),
            focus_index: None,
            hover: None,
            invite_seed: 0,
            active_invite: None,
            join_code_text: String::new(),
            join_error: false,
            pending_mod_sync: Vec::new(),
            missing_mod_deps: Vec::new(),
            mod_sync_prompt: ModSyncPromptState::default(),
            mod_sync_decision: None,
            hud: HudState::default(),
            sign_editor: None,
            claims_ui: None,
            input_mode: crate::gamepad::InputModeTracker::default(),
            last_mouse: None,
            death: crate::death_screen::DeathScreenState::default(),
            death_delay: crate::death_screen::DeathEnableDelay::ELAPSED,
            title_status: None,
            title_panorama_active: false,
            singleplayer: SingleplayerState::default(),
            multiplayer: MultiplayerScreenState::default(),
            friends: FriendsScreenState::default(),
            disconnected: DisconnectedScreenState::default(),
            command_block: CommandBlockState::default(),
            structure_block: StructureBlockState::default(),
            jigsaw_block: JigsawBlockState::default(),
            advancements: AdvancementsState::default(),
            crash: None,
            crash_sent: false,
            support_url: String::new(),
            website_url: String::new(),
            contribute_url: String::new(),
            report_url: String::new(),
            active_shaderpack_name: String::new(),
            active_shaderpack_profile: String::new(),
            shader_packs: crate::shader_screen::ShaderPackScreenState::default(),
            settings_tx: SettingsTransaction::default(),
            i18n_catalog: None,
            startup_timeline: None,
            mod_manager: crate::mod_manager::ModManagerState::default(),
            recipe_browser: crate::recipe_browser::RecipeBrowserState::default(),
            resource_packs: crate::resource_packs_screen::ResourcePacksState::default(),
            toasts: crate::qol_helpers::ToastQueue::default(),
            keybinds,
            keybinds_view: KeyBindsView::Overview,
            capturing_keybind_id: None,
            auto_reconnect: crate::qol_helpers::AutoReconnectController::default(),
            chat_scroll: crate::qol_helpers::ChatScrollLockState::default(),
            chat_session: ChatSession::default(),
            menu_scroll: MenuScrollState::default(),
            custom_skin_candidates: Vec::new(),
            invite_counter: 0,
            fps_field_focused: false,
            fps_field_text: String::new(),
            fps_field_error: false,
            join_field_focused: false,
            render_w: 0,
            render_h: 0,
        }
    }
}

// ---------------------------------------------------------------------------
// Vanilla 1.21.1 options-list frame
// ---------------------------------------------------------------------------
//
// `client-ui/src/layout.rs` paints the shipped `HeaderAndFooterLayout` +
// `OptionsList` frame; these are the same numbers. The wheel clamp and the
// key-focus edge scroll read them so a row leaves the viewport exactly when
// the painter clips it — the two files must move together.

/// `HeaderAndFooterLayout` header band: the plain 9px title, and the top of
/// the Megu tab strip that stands in for vanilla's button grid.
const OPT_HEADER_H: i32 = 33;
/// `HeaderAndFooterLayout` footer band holding the `Done` button; the
/// scrolled options viewport ends on its top edge.
const OPT_FOOTER_H: i32 = 33;
/// `LanguageSelectScreen` (`frd`) uses a 53px footer band carrying the
/// translation-accuracy warning above `Done`.
const OPT_LANG_FOOTER_H: i32 = 53;
/// The `150×20` cell every options row uses; also the tab strip's height.
const OPT_ROW_H: i32 = 20;
/// `OptionsList` item pitch: a 25px row slot, 5px of it inter-row gutter.
const OPT_ROW_PITCH: i32 = 25;
/// First row's top edge below the viewport top (`getRowTop()`).
const OPT_ROW_INSET: i32 = 4;
/// Gutter between the tab strip and the options viewport.
const OPT_STRIP_GAP: i32 = 4;
/// `LanguageSelectScreen` row metrics (`itemHeight = 18`).
const OPT_LANG_ROW_H: i32 = 18;
/// A status/hint row paints one bitmap-font line this many px below its
/// row top (the `r.y + 6` the tab builders pass to `ctx.text`).
const OPT_ROW_LINE_DY: i32 = 6;
/// Bitmap-font line height the menus paint at scale 1.
const OPT_LINE_H: i32 = 8;
/// Top edge of row `0` above any scroll: strip, one button row, the gutter,
/// then `OptionsList`'s own inset.
const OPT_FIRST_ROW_Y: i32 = OPT_HEADER_H + OPT_ROW_H + OPT_STRIP_GAP + OPT_ROW_INSET;

/// Unscrolled bottom edge of options row `index` painted `h` px tall.
fn opt_row_bottom(index: i32, h: i32) -> i32 {
    OPT_FIRST_ROW_Y + index * OPT_ROW_PITCH + h
}

/// Top edge of row `0` on a vanilla 1.21.1 sub-screen: the header band
/// plus `OptionsList`'s own inset. No tab strip sits between them, so a
/// vanilla sub-screen starts one button row higher than Megu's tabs.
const OPT_SUB_FIRST_ROW_Y: i32 = OPT_HEADER_H + OPT_ROW_INSET;

/// Unscrolled bottom edge of vanilla sub-screen row `index`.
fn opt_sub_row_bottom(index: i32, h: i32) -> i32 {
    OPT_SUB_FIRST_ROW_Y + index * OPT_ROW_PITCH + h
}

/// Options row of the opt-in `Proximity Voice` master switch on the Megu
/// Audio tab — below the Megu 3D-audio toggle, the two Megu mixer sliders
/// and their hint line (`video_megu_rows`/`audio_megu_rows` start at row 0
/// with zero vanilla rows mixed in).
/// `crate::layout::audio_megu_rows` paints it, so both files move together.
pub const AUDIO_VOICE_SWITCH_ROW: i32 = 3;
/// Options row of the `Voice Mode` / `Microphone` companion pair, painted
/// beside the switch only while [`AudioSettings::proximity_voice_enabled`]
/// is on.
pub const AUDIO_VOICE_PAIR_ROW: i32 = 4;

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
    fn sync_recipe_browser_locale(&mut self) {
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
    fn cycle_language(&mut self, dir: i32) {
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
    fn begin_settings_session(&mut self) {
        self.settings_tx.opened_snapshot = self.settings.clone();
        self.settings_tx.undo_stack.clear();
        self.settings_tx.redo_stack.clear();
    }

    /// Record `prior` on the bounded undo stack and clear redo — every
    /// committed settings edit routes here.
    fn push_settings_undo(&mut self, prior: SettingsSnapshot) {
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
        if let Some(slot) = self.active_menu_scroll_mut() {
            *slot = (*slot as i32 + delta).clamp(0, limit) as usize;
        }
    }

    fn active_menu_scroll_mut(&mut self) -> Option<&mut usize> {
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
                (anchor + CREATE_BLOCK_H - band_top).max(0) as usize            }
            Screen::Friends => {
                let bottom = if logical_w < 360 { 438 } else { 292 };
                (bottom - (logical_h - 32)).max(0) as usize
            }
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
    fn settings_list_bottom(&self, tab: SettingsTab, logical_h: i32) -> i32 {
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
    fn vanilla_sub_list_bottom(&self, page: VanillaPage) -> i32 {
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
    fn back_action(&mut self) -> Vec<UiAction> {
        self.back();
        vec![UiAction::Back]
    }

    /// Route one input event; returns the actions the app must perform.
    pub fn handle_input(&mut self, ev: UiInputEvent) -> Vec<UiAction> {
        // Input-source tracking runs first so prompt glyphs switch the
        // instant the device family changes (whichever produced the last
        // event wins; small mouse jitter never flips the mode).
        match &ev {
            UiInputEvent::MouseMove { x, y } => {
                let (dx, dy) = self
                    .last_mouse
                    .map_or((0.0, 0.0), |(lx, ly)| ((*x - lx) as f32, (*y - ly) as f32));
                self.last_mouse = Some((*x, *y));
                self.input_mode.on_mouse_motion(dx, dy);
            }
            UiInputEvent::Click { .. } => {
                self.input_mode.on_mouse_button();
            }
            UiInputEvent::KeyPressed(_) | UiInputEvent::CharTyped(_) => {
                self.input_mode.on_keyboard_input();
            }
            UiInputEvent::GamepadPressed(_) => {
                self.input_mode.on_gamepad_input();
            }
        }
        // The claim-map overlay owns all input while open — its actions
        // translate to [`UiAction::Claims`] (or close internally).
        if self.claims_ui.is_some() {
            let actions = self
                .claims_ui
                .as_mut()
                .map(|claims| claims.handle_input(ev, self.render_w, self.render_h))
                .unwrap_or_default();
            return self.apply_claims_actions(actions);
        }
        // Sign-edit owns Escape while open: vanilla's
        // `AbstractSignEditScreen.onClose`/`removed` commits the four
        // edited lines on EVERY exit path — Done, Enter, and Escape
        // alike — via `ServerboundSignUpdatePacket`. So Escape reports
        // the same [`UiAction::CloseSignEditor`] the `[Done]` widget
        // emits rather than navigating Back/Pause underneath the editor.
        if self.sign_editor.is_some()
            && matches!(
                &ev,
                UiInputEvent::KeyPressed(UiKey::Escape)
                    | UiInputEvent::GamepadPressed(GamepadButton::East | GamepadButton::Start)
            )
        {
            return vec![UiAction::CloseSignEditor];
        }
        // Embedded screens own their hit-testing, search focus, and
        // scroll state — while one is up (and no modal blocks it) the
        // raw event is forwarded verbatim and its actions are translated
        // back into [`UiAction`]s.
        if self.modal.is_none() {
            match self.screen {
                Screen::ModManager => return self.forward_to_mod_manager(ev),
                Screen::RecipeBrowser => return self.forward_to_recipe_browser(ev),
                Screen::ResourcePacks => return self.forward_to_resource_packs(ev),
                _ => {}
            }
        }
        match ev {
            UiInputEvent::MouseMove { x, y } => {
                self.hover = self
                    .hit_regions
                    .iter()
                    .find(|r| r.contains(x, y))
                    .map(|r| r.id);
                Vec::new()
            }
            UiInputEvent::Click { x, y } => self.handle_click(x, y),
            UiInputEvent::KeyPressed(UiKey::Escape)
                if self.capturing_key_binding.take().is_some() =>
            {
                Vec::new()
            }
            // Vanilla's `KeyBindsList` sets the binding to `Not Bound` when
            // Escape lands while a rebind is capturing — it never restores the
            // previous key.
            UiInputEvent::KeyPressed(UiKey::Escape) if self.capturing_keybind_id.is_some() => {
                let Some(id) = self.capturing_keybind_id.take() else {
                    return Vec::new();
                };
                let prior = self.settings.clone();
                self.unbind_key(&id);
                if self.settings == prior {
                    return Vec::new();
                }
                self.push_settings_undo(prior);
                vec![UiAction::SettingsChanged]
            }
            UiInputEvent::KeyPressed(key) => self.handle_key(key),
            UiInputEvent::CharTyped(c) => self.handle_char(c),
            UiInputEvent::GamepadPressed(btn) => match btn {
                GamepadButton::DpadUp => self.handle_key(UiKey::Up),
                GamepadButton::DpadDown => self.handle_key(UiKey::Down),
                GamepadButton::DpadLeft => self.handle_key(UiKey::Left),
                GamepadButton::DpadRight => self.handle_key(UiKey::Right),
                GamepadButton::South => self.handle_key(UiKey::Enter),
                GamepadButton::East | GamepadButton::Start => self.handle_key(UiKey::Escape),
            },
        }
    }

    /// Bridge from the [`crate::gamepad`] engine: feed one physical
    /// button press edge. The press always flips
    /// [`UiState::input_mode`] to gamepad; buttons with a UI navigation
    /// role ([`nav_button`]) are then routed as
    /// [`UiInputEvent::GamepadPressed`] and produce their usual actions.
    /// `Start` still opens the pause/back path — D-pad hold-repeat stays
    /// with the engine's own `FocusJumped` feed.
    pub fn on_gamepad_button(&mut self, btn: crate::gamepad::GamepadButton) -> Vec<UiAction> {
        self.input_mode.on_gamepad_input();
        nav_button(btn)
            .map(|nav| self.handle_input(UiInputEvent::GamepadPressed(nav)))
            .unwrap_or_default()
    }

    /// Open the claim-map overlay, or re-sync it when it is already up.
    ///
    /// `dimension` and `center` are host facts: the server names the
    /// dimension and the host knows the player's chunk, so `client-ui`
    /// never guesses either. Language and GUI scale come from the local
    /// settings, so the overlay always paints in the language and scale the
    /// rest of the UI is using.
    ///
    /// Opening is not a snapshot reset: cells the host already synced stay,
    /// the map only recenters on the player (a dimension change does drop
    /// the previous dimension's cells — see
    /// [`ClaimsUiState::sync_from_host`](crate::claims_ui::ClaimsUiState::sync_from_host)).
    /// A closed overlay keeps nothing — closing drops its state — so the
    /// first open after a close starts empty and the host's answering
    /// snapshot fills it.
    pub fn open_claims_ui(&mut self, dimension: &str, center: (i32, i32)) {
        let lang = self.lang();
        let ui_scale = self.settings.gui_scale;
        match &mut self.claims_ui {
            Some(claims) => claims.sync_from_host(lang, ui_scale, dimension, center),
            None => {
                let mut claims = crate::claims_ui::ClaimsUiState::new();
                claims.sync_from_host(lang, ui_scale, dimension, center);
                self.claims_ui = Some(claims);
            }
        }
    }

    /// Toggle the claim-map overlay.
    ///
    /// Returns `true` when this call *opened* it — the host releases the
    /// mouse grab and asks the server for a `ClaimsWorld` sync on that
    /// edge — and `false` when it closed an already-open overlay.
    pub fn toggle_claims_ui(&mut self, dimension: &str, center: (i32, i32)) -> bool {
        if self.claims_ui.is_some() {
            self.claims_ui = None;
            return false;
        }
        self.open_claims_ui(dimension, center);
        true
    }

    /// Map the claim-map overlay's actions onto [`UiAction`]s —
    /// `Close` is handled internally, everything else reaches the host.
    fn apply_claims_actions(
        &mut self,
        actions: Vec<crate::claims_ui::ClaimsUiAction>,
    ) -> Vec<UiAction> {
        let mut out = Vec::with_capacity(actions.len());
        for action in actions {
            if action == crate::claims_ui::ClaimsUiAction::Close {
                self.claims_ui = None;
            } else {
                out.push(UiAction::Claims(action));
            }
        }
        out
    }

    /// Forward `ev` into [`crate::mod_manager::ModManagerState`] and map its
    /// actions back onto [`UiAction`]. Clicks on native chrome (any
    /// non-`ModManager` region) are routed by [`handle_click`](Self::handle_click)
    /// instead — everything else reaches the sub-screen untouched.
    fn forward_to_mod_manager(&mut self, ev: UiInputEvent) -> Vec<UiAction> {
        match ev {
            UiInputEvent::Click { x, y } => {
                if let Some(region) = self.hit_regions.iter().find(|r| r.contains(x, y)).copied() {
                    if !matches!(region.id, WidgetId::ModManager(_)) {
                        return self.handle_click(x, y);
                    }
                    if matches!(
                        region.id,
                        WidgetId::ModManager(
                            crate::mod_manager::ModManagerWidgetId::BuiltinToggle(_)
                        ) | WidgetId::ModManager(
                            crate::mod_manager::ModManagerWidgetId::BuiltinOpenSettings(_)
                        )
                    ) {
                        return self.activate(region.id, x, y, region.rect);
                    }
                }
            }
            UiInputEvent::MouseMove { x, y } => {
                self.hover = self
                    .hit_regions
                    .iter()
                    .find(|r| r.contains(x, y))
                    .map(|r| r.id);
            }
            _ => {}
        }
        let acts = self
            .mod_manager
            .handle_input(ev, self.render_w, self.render_h);
        let mut out = Vec::with_capacity(acts.len());
        for action in acts {
            match action {
                crate::mod_manager::ModManagerAction::Close => {
                    self.back();
                    out.push(UiAction::Back);
                }
                crate::mod_manager::ModManagerAction::OpenUrl(url) => {
                    out.push(UiAction::OpenUrl(url));
                }
                other => out.push(UiAction::ModManager(other)),
            }
        }
        out
    }

    /// Recipe-browser counterpart of [`forward_to_mod_manager`](Self::forward_to_mod_manager).
    fn forward_to_recipe_browser(&mut self, ev: UiInputEvent) -> Vec<UiAction> {
        match ev {
            UiInputEvent::Click { x, y } => {
                if let Some(region) = self.hit_regions.iter().find(|r| r.contains(x, y)).copied() {
                    if !matches!(region.id, WidgetId::Recipe(_)) {
                        return self.handle_click(x, y);
                    }
                }
            }
            UiInputEvent::MouseMove { x, y } => {
                self.hover = self
                    .hit_regions
                    .iter()
                    .find(|r| r.contains(x, y))
                    .map(|r| r.id);
            }
            _ => {}
        }
        let acts = self
            .recipe_browser
            .handle_input(ev, self.render_w, self.render_h);
        let mut out = Vec::with_capacity(acts.len());
        for action in acts {
            match action {
                crate::recipe_browser::RecipeBrowserAction::Close => {
                    self.back();
                    out.push(UiAction::Back);
                }
                other => out.push(UiAction::RecipeBrowser(other)),
            }
        }
        out
    }

    /// Resource-packs counterpart of
    /// [`forward_to_recipe_browser`](Self::forward_to_recipe_browser).
    /// `PackSelectionScreen` owns its rows, arrows and the footer pair, so the
    /// raw event goes to the screen and its three host-visible outcomes are
    /// translated here.
    fn forward_to_resource_packs(&mut self, ev: UiInputEvent) -> Vec<UiAction> {
        match ev {
            UiInputEvent::Click { x, y } => {
                if let Some(region) = self.hit_regions.iter().find(|r| r.contains(x, y)).copied() {
                    if !matches!(region.id, WidgetId::ResourcePack(_)) {
                        return self.handle_click(x, y);
                    }
                }
            }
            UiInputEvent::MouseMove { x, y } => {
                self.hover = self
                    .hit_regions
                    .iter()
                    .find(|r| r.contains(x, y))
                    .map(|r| r.id);
            }
            _ => {}
        }
        let acts = self
            .resource_packs
            .handle_input(ev, self.render_w, self.render_h);
        let mut out = Vec::with_capacity(acts.len());
        for action in acts {
            out.extend(self.dispatch_resource_packs_action(action));
        }
        out
    }

    /// Translate one `PackSelectionScreen` outcome into the host's
    /// [`UiAction`]s, performing the screen's own Back transition.
    fn dispatch_resource_packs_action(
        &mut self,
        action: crate::resource_packs_screen::ResourcePacksAction,
    ) -> Vec<UiAction> {
        match action {
            crate::resource_packs_screen::ResourcePacksAction::ApplyAndClose(selection) => {
                self.resource_packs.mark_clean();
                self.back();
                vec![UiAction::ApplyResourcePacks(selection), UiAction::Back]
            }
            crate::resource_packs_screen::ResourcePacksAction::OpenPackFolder => {
                vec![UiAction::OpenResourcePackFolder]
            }
            crate::resource_packs_screen::ResourcePacksAction::CloseNoChange => {
                self.back();
                vec![UiAction::Back]
            }
        }
    }

    fn handle_click(&mut self, x: i32, y: i32) -> Vec<UiAction> {
        let Some(region) = self.hit_regions.iter().find(|r| r.contains(x, y)).copied() else {
            // Click on empty space releases any text field.
            self.unfocus_fields();
            return Vec::new();
        };
        self.focus_index = self.hit_regions.iter().position(|r| r.id == region.id);
        if !region.id.is_text_field() {
            self.unfocus_fields();
        }
        self.activate(region.id, x, y, region.rect)
    }

    /// `true` while any editable text field owns typing.
    fn any_field_focused(&self) -> bool {
        self.fps_field_focused
            || self.join_field_focused
            || self.singleplayer.name_focused
            || self.singleplayer.seed_focused
            || self.singleplayer.edit_name_focused
            || self.multiplayer.address_focused
            || self.multiplayer.edit_name_focused
            || self.multiplayer.edit_address_focused
            || self.friends.name_focused
            || self.friends.id_focused
            || self.friends.relay_focused
            || (self.screen == Screen::CommandBlock && self.command_block.command_focused)
            || (self.screen == Screen::StructureBlock
                && (self.structure_block.name_focused || self.structure_block.seed_focused))
            || (self.screen == Screen::JigsawBlock && self.jigsaw_block.focused_field.is_some())
    }

    /// Scroll a menu when keyboard focus reaches the edge of the visible
    /// content viewport. Returns `true` when the key was consumed purely
    /// as a scroll step; after the next render the newly revealed control
    /// is focusable, which gives vanilla-style focus-scroll-into-view.
    fn keyboard_edge_scroll(&mut self, dir: i32) -> bool {
        let scale_u = self.effective_scale(self.render_h.max(1));
        let scale = scale_u as i32;
        let logical_h = if self.render_h == 0 {
            240
        } else {
            (self.render_h / scale_u) as i32
        };
        let logical_w = if self.render_w == 0 {
            320
        } else {
            (self.render_w / scale_u) as i32
        };
        let limit = self.active_menu_scroll_limit(logical_w, logical_h) as i32;
        // Settings scroll one vanilla `OptionsList` row per step inside the
        // 33px footer band (`OPT_FIRST_ROW_Y` is the unscrolled first-row
        // top); the other scrollable menus keep the approximations their own
        // layouts still use. Resolved before the scroll slot is borrowed
        // mutably, since both read `self`.
        let (content_top, content_bottom, step) = match self.screen {
            // Megu's tabbed screen starts below its tab strip; a vanilla
            // sub-screen starts one button row higher.
            Screen::Settings(tab)
                if self.settings_layout == SettingsLayoutMode::VanillaSubScreen
                    && self.has_vanilla_sub_screen(tab) =>
            {
                (OPT_SUB_FIRST_ROW_Y, logical_h - OPT_FOOTER_H, OPT_ROW_PITCH)
            }
            Screen::Settings(_) => (OPT_FIRST_ROW_Y, logical_h - OPT_FOOTER_H, OPT_ROW_PITCH),
            _ => (66, logical_h - 42, 24),
        };
        let Some(focus) = self
            .focus_index
            .and_then(|i| self.hit_regions.get(i).copied())
        else {
            return false;
        };
        let Some(slot) = self.active_menu_scroll_mut() else {
            return false;
        };
        let y = focus.rect.y / scale;
        let bottom = focus.rect.bottom() / scale;
        if dir > 0 && *slot < limit as usize && bottom >= content_bottom {
            *slot = (*slot as i32 + step).min(limit) as usize;
            return true;
        }
        if dir < 0 && *slot > 0 && y <= content_top {
            *slot = slot.saturating_sub(step as usize);
            return true;
        }
        false
    }

    fn handle_key(&mut self, key: UiKey) -> Vec<UiAction> {
        // While a text field owns typing, most keys feed the field.
        if self.any_field_focused() {
            return self.handle_key_in_field(key);
        }
        match key {
            UiKey::Escape => self.escape(),
            UiKey::Tab => {
                if self.screen == Screen::InGameHud {
                    self.hud.show_player_list = !self.hud.show_player_list;
                    Vec::new()
                } else {
                    self.focus_step(1);
                    Vec::new()
                }
            }
            UiKey::Up => {
                if !self.keyboard_edge_scroll(-1) {
                    self.focus_step(-1);
                }
                Vec::new()
            }
            UiKey::Down => {
                if !self.keyboard_edge_scroll(1) {
                    self.focus_step(1);
                }
                Vec::new()
            }
            UiKey::Left => self.arrow_adjust(-1),
            UiKey::Right => self.arrow_adjust(1),
            UiKey::Enter | UiKey::Space => self.activate_focused(),
            UiKey::Backspace => Vec::new(),
        }
    }

    fn handle_key_in_field(&mut self, key: UiKey) -> Vec<UiAction> {
        match key {
            UiKey::Enter => self.commit_fields(),
            UiKey::Escape => {
                self.unfocus_fields();
                Vec::new()
            }
            UiKey::Backspace => {
                if self.fps_field_focused {
                    self.fps_field_text.pop();
                } else if self.join_field_focused {
                    self.join_code_text.pop();
                    self.join_error = false;
                } else if self.singleplayer.name_focused {
                    self.singleplayer.new_name.pop();
                } else if self.singleplayer.seed_focused {
                    self.singleplayer.seed_text.pop();
                } else if self.singleplayer.edit_name_focused {
                    self.singleplayer.edit_name_text.pop();
                } else if self.multiplayer.address_focused {
                    self.multiplayer.address_text.pop();
                    self.multiplayer.status = None;
                } else if self.multiplayer.edit_name_focused {
                    self.multiplayer.edit_name_text.pop();
                    self.multiplayer.status = None;
                } else if self.multiplayer.edit_address_focused {
                    self.multiplayer.edit_address_text.pop();
                    self.multiplayer.status = None;
                } else if self.screen == Screen::CommandBlock && self.command_block.command_focused {
                    self.command_block.command.pop();
                } else if self.screen == Screen::StructureBlock && self.structure_block.name_focused {
                    self.structure_block.name.pop();
                } else if self.screen == Screen::StructureBlock && self.structure_block.seed_focused {
                    self.structure_block.seed.pop();
                } else if self.screen == Screen::JigsawBlock {
                    match self.jigsaw_block.focused_field {
                        Some(JigsawField::TargetPool) => {
                            self.jigsaw_block.target_pool.pop();
                        }
                        Some(JigsawField::Name) => {
                            self.jigsaw_block.name.pop();
                        }
                        Some(JigsawField::Target) => {
                            self.jigsaw_block.target.pop();
                        }
                        Some(JigsawField::FinalState) => {
                            self.jigsaw_block.final_state.pop();
                        }
                        None => {}
                    }
                } else if self.friends.name_focused {
                    self.friends.add_name_text.pop();
                    self.friends.add_error = None;
                } else if self.friends.id_focused {
                    self.friends.add_id_text.pop();
                    self.friends.add_error = None;
                } else if self.friends.relay_focused {
                    self.friends.relay_addr_text.pop();
                }
                Vec::new()
            }
            UiKey::Tab => {
                self.unfocus_fields();
                self.focus_step(1);
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn handle_char(&mut self, c: char) -> Vec<UiAction> {
        // Ctrl+Z / Ctrl+Y arrive as control characters when no text
        // field owns typing: session undo/redo on the settings screen.
        if self.modal.is_none()
            && !self.any_field_focused()
            && matches!(self.screen, Screen::Settings(_))
        {
            match c {
                '\u{1a}' => return self.undo_settings(),
                '\u{19}' => return self.redo_settings(),
                _ => {}
            }
        }
        if self.fps_field_focused {
            if c.is_ascii_digit() && self.fps_field_text.len() < FPS_FIELD_MAX_LEN {
                self.fps_field_text.push(c);
                self.fps_field_error = false;
            }
        } else if self.join_field_focused {
            if (c.is_ascii_alphanumeric() || c == '-' || c == ':')
                && self.join_code_text.len() < JOIN_FIELD_MAX_LEN
            {
                self.join_code_text.push(c.to_ascii_uppercase());
                self.join_error = false;
            }
        } else if self.friends.name_focused {
            if !c.is_control()
                && self.friends.add_name_text.chars().count() < FRIEND_NAME_FIELD_MAX_LEN
            {
                self.friends.add_name_text.push(c);
                self.friends.add_error = None;
            }
        } else if self.friends.id_focused {
            if (c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | ' '))
                && self.friends.add_id_text.len() < FRIEND_ID_FIELD_MAX_LEN
            {
                self.friends.add_id_text.push(c.to_ascii_uppercase());
                self.friends.add_error = None;
            }
        } else if self.friends.relay_focused {
            if (c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '[' | ']'))
                && self.friends.relay_addr_text.chars().count() < RELAY_FIELD_MAX_LEN
            {
                self.friends.relay_addr_text.push(c);
            }
        } else if self.singleplayer.name_focused {
            if !c.is_control()
                && self.singleplayer.new_name.chars().count() < WORLD_NAME_FIELD_MAX_LEN
            {
                self.singleplayer.new_name.push(c);
            }
        } else if self.singleplayer.seed_focused
            && !c.is_control()
            && self.singleplayer.seed_text.chars().count() < WORLD_SEED_FIELD_MAX_LEN
        {
            self.singleplayer.seed_text.push(c);
        } else if self.singleplayer.edit_name_focused {
            if !c.is_control()
                && self.singleplayer.edit_name_text.chars().count() < WORLD_NAME_FIELD_MAX_LEN
            {
                self.singleplayer.edit_name_text.push(c);
            }
        } else if self.multiplayer.address_focused
            && (c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '[' | ']'))
            && self.multiplayer.address_text.chars().count() < SERVER_ADDRESS_FIELD_MAX_LEN
        {
            self.multiplayer.address_text.push(c);
            self.multiplayer.status = None;
        } else if self.multiplayer.edit_name_focused {
            if !c.is_control()
                && self.multiplayer.edit_name_text.chars().count() < WORLD_NAME_FIELD_MAX_LEN
            {
                self.multiplayer.edit_name_text.push(c);
                self.multiplayer.status = None;
            }
        } else if self.multiplayer.edit_address_focused
            && (c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '[' | ']'))
            && self.multiplayer.edit_address_text.chars().count() < SERVER_ADDRESS_FIELD_MAX_LEN
        {
            self.multiplayer.edit_address_text.push(c);
            self.multiplayer.status = None;
        } else if self.screen == Screen::CommandBlock && self.command_block.command_focused {
            if !c.is_control() && self.command_block.command.chars().count() < 32_500 {
                self.command_block.command.push(c);
            }
        } else if self.screen == Screen::StructureBlock && self.structure_block.name_focused {
            if !c.is_control() && self.structure_block.name.chars().count() < 128 {
                self.structure_block.name.push(c);
            }
        } else if self.screen == Screen::StructureBlock && self.structure_block.seed_focused {
            if !c.is_control() && self.structure_block.seed.chars().count() < WORLD_SEED_FIELD_MAX_LEN
            {
                self.structure_block.seed.push(c);
            }
        } else if self.screen == Screen::JigsawBlock && !c.is_control() {
            match self.jigsaw_block.focused_field {
                Some(JigsawField::TargetPool)
                    if self.jigsaw_block.target_pool.chars().count() < 128 =>
                {
                    self.jigsaw_block.target_pool.push(c);
                }
                Some(JigsawField::Name) if self.jigsaw_block.name.chars().count() < 128 => {
                    self.jigsaw_block.name.push(c);
                }
                Some(JigsawField::Target) if self.jigsaw_block.target.chars().count() < 128 => {
                    self.jigsaw_block.target.push(c);
                }
                Some(JigsawField::FinalState)
                    if self.jigsaw_block.final_state.chars().count() < 128 =>
                {
                    self.jigsaw_block.final_state.push(c);
                }
                _ => {}
            }
        }
        Vec::new()
    }

    /// Commit whichever text field is focused; FPS validates `0` or
    /// `10..=2000`, join validates the `MEGU-XXXX-XXXX` shape.
    fn commit_fields(&mut self) -> Vec<UiAction> {
        if self.fps_field_focused {
            match self.fps_field_text.parse::<u32>() {
                Ok(v) if v == 0 || (CUSTOM_FPS_MIN..=CUSTOM_FPS_MAX).contains(&v) => {
                    let prior = self.settings.clone();
                    self.settings.video.fps_cap = v;
                    self.settings.video.preset = VideoPreset::Custom;
                    self.push_settings_undo(prior);
                    self.unfocus_fields();
                    vec![UiAction::SettingsChanged]
                }
                _ => {
                    self.fps_field_error = true;
                    Vec::new()
                }
            }
        } else if self.join_field_focused {
            self.unfocus_fields();
            self.try_join()
        } else if self.singleplayer.name_focused {
            // Form flow: Enter in the name field steps down to the seed
            // field instead of launching half-typed input.
            self.singleplayer.name_focused = false;
            self.singleplayer.seed_focused = true;
            Vec::new()
        } else if self.singleplayer.seed_focused {
            self.unfocus_fields();
            self.try_create_world()
        } else if self.singleplayer.edit_name_focused {
            self.unfocus_fields();
            self.try_save_edit_world()
        } else if self.multiplayer.address_focused {
            self.unfocus_fields();
            if self.multiplayer.sub_view == MultiplayerSubView::DirectConnect {
                self.try_direct_connect_server()
            } else {
                self.try_join_server()
            }
        } else if self.multiplayer.edit_name_focused {
            self.multiplayer.edit_name_focused = false;
            self.multiplayer.edit_address_focused = true;
            Vec::new()
        } else if self.multiplayer.edit_address_focused {
            self.unfocus_fields();
            self.try_save_edit_server()
        } else if self.screen == Screen::CommandBlock && self.command_block.command_focused {
            self.unfocus_fields();
            self.commit_command_block()
        } else if self.screen == Screen::StructureBlock
            && (self.structure_block.name_focused || self.structure_block.seed_focused)
        {
            self.unfocus_fields();
            self.commit_structure_block(StructureBlockAction::Update)
        } else if self.screen == Screen::JigsawBlock && self.jigsaw_block.focused_field.is_some() {
            self.unfocus_fields();
            self.commit_jigsaw_block()
        } else if self.friends.name_focused {
            // Form flow: Enter in the name field steps down to the
            // `megu-id:` field instead of adding half-typed input.
            self.friends.name_focused = false;
            self.friends.id_focused = true;
            Vec::new()
        } else if self.friends.id_focused {
            self.unfocus_fields();
            self.try_add_friend()
        } else if self.friends.relay_focused {
            self.unfocus_fields();
            vec![UiAction::SaveRelayAddr {
                addr: self.friends.relay_addr_text.trim().to_string(),
            }]
        } else {
            Vec::new()
        }
    }

    fn try_join(&mut self) -> Vec<UiAction> {
        let text = self.join_code_text.trim();
        // A pasted `megu-friend:` guest link takes the 128-bit-token join
        // path; the host re-parses it (fail-closed) before connecting.
        if text.to_ascii_lowercase().starts_with("megu-friend:") {
            self.join_error = false;
            return vec![UiAction::JoinGuestLink {
                link: text.to_string(),
            }];
        }
        match invite_code_parse(&self.join_code_text) {
            Some(code) => {
                self.join_error = false;
                vec![UiAction::JoinWithCode(code)]
            }
            None => {
                self.join_error = true;
                Vec::new()
            }
        }
    }

    /// Friends `[Add]` (or Enter on the `megu-id:` field): emits the
    /// pairing request; the host validates fail-closed (bad checksum,
    /// duplicate, self-key) and reports through `friends.add_error`.
    fn try_add_friend(&mut self) -> Vec<UiAction> {
        let name = self.friends.add_name_text.trim();
        let friend_id = self.friends.add_id_text.trim();
        if friend_id.is_empty() {
            self.friends.add_error = Some(self.status_line(
                "Paste a megu-id: to add",
                "追加する megu-id: を貼り付けてください",
            ));
            return Vec::new();
        }
        let name = if name.is_empty() {
            // Unnamed friends display as their truncated id until the
            // player renames them (no rename UI yet).
            friend_id.chars().take(16).collect::<String>()
        } else {
            name.to_string()
        };
        self.friends.add_error = None;
        vec![UiAction::AddFriend {
            name,
            friend_id: friend_id.to_string(),
        }]
    }

    /// "Create & Play" (or Enter on the seed field): the name the field
    /// shows trimmed — an empty field falls back to the `"New World"`
    /// default — plus the parsed seed. The host re-checks the name with
    /// `validate_world_name` and reports failures through the visible
    /// `title_status` line, so nothing here fails silently.
    fn try_create_world(&mut self) -> Vec<UiAction> {
        let trimmed = self.singleplayer.new_name.trim();
        let name = if trimmed.is_empty() {
            "New World".to_string()
        } else {
            trimmed.to_string()
        };
        vec![UiAction::PlayWorld {
            name,
            seed: seed_from_text(&self.singleplayer.seed_text),
        }]
    }

    /// Read the create-and-play payload that corresponds to the current
    /// Singleplayer form. Hosts use this together with
    /// `UiAction::PlayWorld` so game-mode/difficulty survive the stable
    /// cross-crate action contract.
    pub fn create_world_payload(&self) -> CreateWorldPayload {
        let trimmed = self.singleplayer.new_name.trim();
        CreateWorldPayload {
            name: if trimmed.is_empty() {
                "New World".to_string()
            } else {
                trimmed.to_string()
            },
            seed: seed_from_text(&self.singleplayer.seed_text),
            game_mode: self.singleplayer.game_mode,
            difficulty: self.singleplayer.difficulty,
            allow_commands: self.singleplayer.effective_allow_commands(),
            world_type: self.singleplayer.world_type,
            generate_structures: self.singleplayer.generate_structures,
            bonus_chest: self.singleplayer.bonus_chest,
        }
    }

    /// Multiplayer Join (or Enter on the direct-connect field): the
    /// typed `host[:port]` wins over the highlighted row, matching
    /// vanilla's "type an address, press Join" flow. Bad input lands on
    /// the inline status banner instead of failing silently.
    fn try_join_server(&mut self) -> Vec<UiAction> {
        let direct = self.multiplayer.address_text.trim();
        if !direct.is_empty() {
            return match parse_server_address(direct) {
                Some((address, port)) => {
                    self.multiplayer.status = None;
                    vec![UiAction::JoinServer { address, port }]
                }
                None => {
                    self.multiplayer.status = Some(
                        self.status_line("Invalid server address", "サーバーアドレスが無効です"),
                    );
                    Vec::new()
                }
            };
        }
        match self
            .multiplayer
            .selected
            .and_then(|i| self.multiplayer.servers.get(i))
        {
            Some(entry) => {
                self.multiplayer.status = None;
                vec![UiAction::JoinServer {
                    address: entry.address.clone(),
                    port: entry.port,
                }]
            }
            None => {
                self.multiplayer.status = Some(self.status_line(
                    "Select a server or enter an address",
                    "サーバーかアドレスを入力してください",
                ));
                Vec::new()
            }
        }
    }

    /// Multiplayer Add: persist the typed `host[:port]` through the
    /// host's store (`name` mirrors the typed text until a rename UI
    /// exists — the row stays honest about what it connects to).
    fn try_add_server(&mut self) -> Vec<UiAction> {
        let direct = self.multiplayer.address_text.trim();
        match parse_server_address(direct) {
            Some((address, port)) => {
                self.multiplayer.status = None;
                vec![UiAction::SaveServer {
                    name: direct.to_string(),
                    address,
                    port,
                }]
            }
            None => {
                self.multiplayer.status =
                    Some(self.status_line("Invalid server address", "サーバーアドレスが無効です"));
                Vec::new()
            }
        }
    }

    fn unfocus_fields(&mut self) {
        self.fps_field_focused = false;
        self.join_field_focused = false;
        self.singleplayer.name_focused = false;
        self.singleplayer.seed_focused = false;
        self.singleplayer.edit_name_focused = false;
        self.multiplayer.address_focused = false;
        self.multiplayer.edit_name_focused = false;
        self.multiplayer.edit_address_focused = false;
        self.friends.name_focused = false;
        self.friends.id_focused = false;
        self.friends.relay_focused = false;
        self.command_block.command_focused = false;
        self.structure_block.name_focused = false;
        self.structure_block.seed_focused = false;
        self.jigsaw_block.focused_field = None;
    }

    fn try_save_edit_world(&mut self) -> Vec<UiAction> {
        let SingleplayerSubView::EditWorld(index) = self.singleplayer.sub_view else {
            return Vec::new();
        };
        let Some(old_name) = self.singleplayer.worlds.get(index).cloned() else {
            self.singleplayer.sub_view = SingleplayerSubView::List;
            return Vec::new();
        };
        let new_name = self.singleplayer.edit_name_text.trim().to_string();
        if new_name.is_empty() {
            self.title_status = Some(self.status_line(
                "World name cannot be empty",
                "ワールド名を入力してください",
            ));
            return Vec::new();
        }
        self.title_status = None;
        self.singleplayer.sub_view = SingleplayerSubView::List;
        self.singleplayer.edit_name_focused = false;
        if old_name == new_name {
            return Vec::new();
        }
        if let Some(slot) = self.singleplayer.worlds.get_mut(index) {
            *slot = new_name.clone();
        }
        vec![UiAction::RenameWorld { old_name, new_name }]
    }

    fn try_direct_connect_server(&mut self) -> Vec<UiAction> {
        let direct = self.multiplayer.address_text.trim();
        match parse_server_address(direct) {
            Some((address, port)) => {
                self.multiplayer.status = None;
                self.multiplayer.sub_view = MultiplayerSubView::List;
                vec![UiAction::JoinServer { address, port }]
            }
            None => {
                self.multiplayer.status = Some(
                    self.status_line("Invalid server address", "サーバーアドレスが無効です"),
                );
                Vec::new()
            }
        }
    }

    fn try_save_edit_server(&mut self) -> Vec<UiAction> {
        let MultiplayerSubView::EditServer(index) = self.multiplayer.sub_view else {
            return Vec::new();
        };
        if index >= self.multiplayer.servers.len() {
            self.multiplayer.sub_view = MultiplayerSubView::List;
            return Vec::new();
        }
        let raw_addr = self.multiplayer.edit_address_text.trim();
        match parse_server_address(raw_addr) {
            Some((address, port)) => {
                let trimmed_name = self.multiplayer.edit_name_text.trim();
                let name = if trimmed_name.is_empty() {
                    address.clone()
                } else {
                    trimmed_name.to_string()
                };
                if let Some(entry) = self.multiplayer.servers.get_mut(index) {
                    entry.name = name.clone();
                    entry.address = address.clone();
                    entry.port = port;
                }
                self.multiplayer.status = None;
                self.multiplayer.sub_view = MultiplayerSubView::List;
                vec![UiAction::EditServer {
                    index,
                    name,
                    address,
                    port,
                }]
            }
            None => {
                self.multiplayer.status = Some(
                    self.status_line("Invalid server address", "サーバーアドレスが無効です"),
                );
                Vec::new()
            }
        }
    }

    fn commit_command_block(&mut self) -> Vec<UiAction> {
        let snapshot = self.command_block.clone();
        let mut actions = vec![UiAction::SaveCommandBlock(snapshot)];
        actions.extend(self.back_action());
        actions
    }

    fn commit_structure_block(&mut self, action: StructureBlockAction) -> Vec<UiAction> {
        let snapshot = self.structure_block.clone();
        let mut actions = vec![UiAction::SaveStructureBlock {
            state: snapshot,
            action,
        }];
        actions.extend(self.back_action());
        actions
    }

    fn commit_jigsaw_block(&mut self) -> Vec<UiAction> {
        let snapshot = self.jigsaw_block.clone();
        let mut actions = vec![UiAction::SaveJigsawBlock(snapshot)];
        actions.extend(self.back_action());
        actions
    }

    fn escape(&mut self) -> Vec<UiAction> {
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

    fn focus_step(&mut self, dir: i32) {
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
    }

    fn arrow_adjust(&mut self, dir: i32) -> Vec<UiAction> {
        match self.focused() {
            Some(id) if id.adjustable() => self.adjust(id, dir),
            Some(_) | None => {
                self.focus_step(dir);
                Vec::new()
            }
        }
    }

    fn activate_focused(&mut self) -> Vec<UiAction> {
        let Some(i) = self.focus_index else {
            return Vec::new();
        };
        let Some(region) = self.hit_regions.get(i).copied() else {
            return Vec::new();
        };
        self.activate(region.id, region.rect.x, region.rect.y, region.rect)
    }

    /// Navigate to `screen` and report the transition as an action —
    /// the dominant activate pattern.
    fn open_screen(&mut self, screen: Screen) -> Vec<UiAction> {
        self.navigate(screen);
        vec![UiAction::OpenScreen(screen)]
    }

    /// `go_title()` plus one follow-up action (leave-world, cancel, ...).
    fn title_action(&mut self, action: UiAction) -> Vec<UiAction> {
        self.go_title();
        vec![action]
    }

    /// `url` as an [`UiAction::OpenUrl`], or nothing when the URL is
    /// empty — and, for `title_gated` links, when the Title-screen QoL
    /// toggle hides support links.
    fn link_action(&self, url: &str, title_gated: bool) -> Vec<UiAction> {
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
    fn focus_field(&mut self, focus: impl FnOnce(&mut UiState)) -> Vec<UiAction> {
        self.unfocus_fields();
        focus(self);
        Vec::new()
    }

    /// Scroll a menu list up one row.
    fn scroll_up(scroll: &mut usize) -> Vec<UiAction> {
        *scroll = scroll.saturating_sub(1);
        Vec::new()
    }

    /// Scroll a menu list down one row, clamped to `len` entries.
    fn scroll_down(scroll: &mut usize, len: usize) -> Vec<UiAction> {
        *scroll = (*scroll + 1).min(len.saturating_sub(1));
        Vec::new()
    }

    /// [`UiAction::CopyText`] for a non-empty clipboard payload.
    fn copy_text(&self, text: &str) -> Vec<UiAction> {
        if text.is_empty() {
            Vec::new()
        } else {
            vec![UiAction::CopyText(text.to_string())]
        }
    }

    /// Localized inline-status line for the Friends/Multiplayer screens.
    fn status_line(&self, en: &'static str, ja: &'static str) -> String {
        tr(self.lang(), en, ja).to_string()
    }

    /// Click-activation dispatch: `x`/`y` matter for sliders.
    fn activate(&mut self, id: WidgetId, x: i32, _y: i32, rect: UiRect) -> Vec<UiAction> {
        // The Resource Packs screen's rows, arrows and footer buttons are its
        // own hits: keyboard/gamepad focus activation runs the same
        // `apply_hit` path the pointer does.
        if let WidgetId::ResourcePack(hit) = id {
            return match self.resource_packs.apply_hit(hit) {
                Some(action) => self.dispatch_resource_packs_action(action),
                None => Vec::new(),
            };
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
        if let Some(actions) = self.activate_settings(id, x, rect) {
            return actions;
        }
        if let Some(actions) = self.activate_technical_blocks(id, x, rect) {
            return actions;
        }
        if let Some(actions) = self.activate_overlays(id) {
            return actions;
        }
        // Adjustable widgets activate as a "+1" cycle/slider click.
        self.adjust(id, 1)
    }

    fn activate_title(&mut self, id: WidgetId) -> Option<Vec<UiAction>> {
        Some(match id {
            WidgetId::TitleSingleplayer => {
                self.singleplayer.scroll = 0;
                self.singleplayer.sub_view = SingleplayerSubView::List;
                self.open_screen(Screen::Singleplayer)
            }
            WidgetId::TitleMultiplayer => {
                self.multiplayer.scroll = 0;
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
    fn activate_links(&mut self, id: WidgetId) -> Option<Vec<UiAction>> {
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

    fn activate_singleplayer(&mut self, id: WidgetId) -> Option<Vec<UiAction>> {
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
            WidgetId::SingleplayerListDown => Self::scroll_down(
                &mut self.singleplayer.scroll,
                self.singleplayer.worlds.len(),
            ),
            _ => return None,
        })
    }

    fn activate_multiplayer(&mut self, id: WidgetId) -> Option<Vec<UiAction>> {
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
                self.unfocus_fields();
                Vec::new()
            }
            WidgetId::MultiplayerAdd => self.try_add_server(),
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
            WidgetId::MultiplayerEditSave => self.try_save_edit_server(),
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

    fn activate_technical_blocks(
        &mut self,
        id: WidgetId,
        x: i32,
        rect: UiRect,
    ) -> Option<Vec<UiAction>> {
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
            WidgetId::JigsawLevels => {
                let frac = ((x - rect.x) as f32 / rect.w.max(1) as f32).clamp(0.0, 1.0);
                self.jigsaw_block.levels = (frac * 20.0).round().clamp(0.0, 20.0) as u8;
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

    fn activate_friends(&mut self, id: WidgetId) -> Option<Vec<UiAction>> {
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
    fn generate_guest_link(&mut self) -> Vec<UiAction> {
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

    fn activate_settings(&mut self, id: WidgetId, x: i32, rect: UiRect) -> Option<Vec<UiAction>> {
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
            WidgetId::VideoEntityDistanceScaling => {
                // Vanilla `entityDistanceScaling` (`doubleRange(0.5, 5.0)` in
                // 0.25 stops = 50%..=500% in 25% steps).
                let frac = ((x - rect.x) as f32 / rect.w.max(1) as f32).clamp(0.0, 1.0);
                let stops = (frac * 18.0).round() as i32;
                let next = (0.5 + f64::from(stops) * 0.25).clamp(0.5, 5.0);
                let prior = self.settings.clone();
                self.settings.vanilla.entity_distance_scaling = next;
                if self.settings == prior {
                    Vec::new()
                } else {
                    self.push_settings_undo(prior);
                    vec![UiAction::SettingsChanged]
                }
            }
            WidgetId::OptionsFov => {
                // Slider click: map x onto the 30..=110 degree track.
                let frac = ((x - rect.x) as f32 / rect.w.max(1) as f32).clamp(0.0, 1.0);
                let deg = (30.0 + frac * 80.0).round() as u16;
                let prior = self.settings.clone();
                self.settings.set_fov_deg(deg);
                if self.settings == prior {
                    Vec::new()
                } else {
                    self.push_settings_undo(prior);
                    vec![UiAction::SettingsChanged]
                }
            }
            WidgetId::VideoMenuBlur => {
                // Slider click: map x onto the vanilla 0..=10 int stops.
                let frac = ((x - rect.x) as f32 / rect.w.max(1) as f32).clamp(0.0, 1.0);
                let prior = self.settings.clone();
                self.settings
                    .video
                    .set_menu_blur_frac(frac);
                self.settings.video.preset = VideoPreset::Custom;
                if self.settings == prior {
                    Vec::new()
                } else {
                    self.push_settings_undo(prior);
                    vec![UiAction::SettingsChanged]
                }
            }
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
            WidgetId::ControlSensitivity => {
                // Slider click: map x onto the 10..=200 percent track the
                // slider paints, then hand the percent to the integrated
                // `pct / 200` option mapping.
                let frac = ((x - rect.x) as f32 / rect.w.max(1) as f32).clamp(0.0, 1.0);
                let pct = (10.0 + frac * 190.0).round() as u16;
                let prior = self.settings.clone();
                self.settings.set_mouse_sensitivity_pct(pct);
                if self.settings == prior {
                    Vec::new()
                } else {
                    self.push_settings_undo(prior);
                    vec![UiAction::SettingsChanged]
                }
            }
            WidgetId::ShadersOpenOptions => vec![UiAction::OpenShaderOptions],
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
            WidgetId::VideoFpsSlider => {
                // Map click x to the nearest slider stop.
                let frac = ((x - rect.x) as f32 / rect.w.max(1) as f32).clamp(0.0, 1.0);
                let idx = ((frac * (FPS_CAP_STEPS.len() - 1) as f32).round() as usize)
                    .min(FPS_CAP_STEPS.len() - 1);
                self.set_fps_step(idx)
            }
            WidgetId::VideoRamBudget => {
                // Map click x onto the 512-MiB stop grid (0 = Auto).
                let frac = ((x - rect.x) as f32 / rect.w.max(1) as f32).clamp(0.0, 1.0);
                let prior = self.settings.clone();
                self.settings.video.set_ram_budget_frac(frac);
                self.settings.video.preset = VideoPreset::Custom;
                if self.settings == prior {
                    Vec::new()
                } else {
                    self.push_settings_undo(prior);
                    vec![UiAction::SettingsChanged]
                }
            }
            WidgetId::VideoFpsField => {
                self.fps_field_focused = true;
                self.join_field_focused = false;
                self.fps_field_text.clear();
                self.fps_field_error = false;
                Vec::new()
            }
            WidgetId::VanillaOpt(opt) => {
                // Slider rows take the click's x-fraction; cycle rows
                // advance one step (`CycleButton` semantics).
                let frac = opt
                    .is_slider()
                    .then(|| ((x - rect.x) as f32 / rect.w.max(1) as f32).clamp(0.0, 1.0));
                let prior = self.settings.clone();
                if opt.apply_activation(&mut self.settings, frac) {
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
                        Some(cur) => match self
                            .custom_skin_candidates
                            .iter()
                            .position(|p| p == cur)
                        {
                            Some(idx) if idx + 1 < self.custom_skin_candidates.len() => {
                                Some(self.custom_skin_candidates[idx + 1].clone())
                            }
                            Some(_) => None,
                            None => self.custom_skin_candidates.first().cloned(),
                        },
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
    fn activate_overlays(&mut self, id: WidgetId) -> Option<Vec<UiAction>> {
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
            WidgetId::PauseBackToGame | WidgetId::RecipeBrowserDone => self.back_action(),
            WidgetId::PauseSettings => self.open_screen(Screen::Settings(SettingsTab::Video)),
            WidgetId::PauseAdvancements => vec![UiAction::ShowAdvancements],
            WidgetId::PauseStatistics => vec![UiAction::ShowStatistics],
            WidgetId::PauseRecipeBrowser => self.open_recipe_browser(),
            WidgetId::PauseSaveReplay => vec![UiAction::SaveInstantReplay],
            WidgetId::PauseInvite => self.open_screen(Screen::Friends),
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
    fn modal_confirm(&mut self) -> Vec<UiAction> {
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

    /// Left/Right (or click on cyclers/toggles): `dir` = -1 or +1.
    fn adjust(&mut self, id: WidgetId, dir: i32) -> Vec<UiAction> {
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
    fn adjust_friends(&mut self, id: WidgetId, dir: i32) -> Option<Vec<UiAction>> {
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
    fn adjust_mod_manager(&mut self, id: WidgetId) -> Option<Vec<UiAction>> {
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
    fn edit_video(&mut self, f: impl FnOnce(&mut VideoSettings)) -> bool {
        f(&mut self.settings.video);
        self.settings.video.preset = VideoPreset::Custom;
        true
    }

    /// Video tab: preset/LOD/backend cycles, toggles, and the display
    /// widgets (fullscreen, invert-Y, gamma, GUI scale) that live
    /// directly on [`UiSettings`].
    fn adjust_video(&mut self, id: WidgetId, dir: i32) -> bool {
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
                vanilla_int_step(&mut self.settings.vanilla.mipmap_levels, dir, range.0, range.1)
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

    fn adjust_audio(&mut self, id: WidgetId, dir: i32) -> bool {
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
            WidgetId::AudioProximityVoice => {
                flip(&mut self.settings.audio.proximity_voice_enabled)
            }
            WidgetId::AudioVoicePushToTalk => flip(&mut self.settings.audio.voice_push_to_talk),
            WidgetId::AudioVoiceMicMute => flip(&mut self.settings.audio.voice_mic_muted),
            _ => false,
        }
    }

    /// Shaders tab plus the visual-style toggles (incl. the audio-tab's
    /// spatial-audio switch, which lives on [`VisualStyleSettings`]).
    fn adjust_visual(&mut self, id: WidgetId, dir: i32) -> bool {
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
            WidgetId::VisualStellarNightSky => {
                flip(&mut self.settings.visual.stellar_night_sky)
            }
            WidgetId::AudioSpatial3d => flip(&mut self.settings.visual.spatial_audio_3d),
            _ => false,
        }
    }

    fn adjust_qol(&mut self, id: WidgetId, dir: i32) -> bool {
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
    fn adjust_controls(&mut self, id: WidgetId, dir: i32) -> bool {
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
    fn adjust_vanilla_opt(&mut self, id: WidgetId, dir: i32) -> bool {
        let WidgetId::VanillaOpt(opt) = id else {
            return false;
        };
        opt.adjust(&mut self.settings, dir)
    }

    fn adjust_fair_play(&mut self, id: WidgetId, _dir: i32) -> bool {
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

    fn set_fps_step(&mut self, idx: usize) -> Vec<UiAction> {
        let idx = idx.min(FPS_CAP_STEPS.len() - 1);
        if self.settings.video.fps_cap == FPS_CAP_STEPS[idx]
            && self.settings.video.preset == VideoPreset::Custom
        {
            return Vec::new();
        }
        let prior = self.settings.clone();
        self.settings.video.fps_cap = FPS_CAP_STEPS[idx];
        self.settings.video.preset = VideoPreset::Custom;
        self.push_settings_undo(prior);
        vec![UiAction::SettingsChanged]
    }

    fn select_tab(&mut self, tab: SettingsTab) -> Vec<UiAction> {
        self.screen = Screen::Settings(tab);
        self.focus_index = None;
        Vec::new()
    }
}


// ---------------------------------------------------------------------------
// ChatSession — vanilla `ChatScreen`/`CommandSuggestions` input model
// ---------------------------------------------------------------------------
//
// Bytecode citations (megu-1.21.1.jar, javap):
// * `djd`/`ChatScreen` — Up/Down recall over the recent-chat ring,
//   `historyPos`/`historyDraft` preserving the unsent buffer.
// * `djn`/`CommandSuggestions` + `djm`/`SuggestionsList` — `Tab` cycles
//   `CommandSuggestions.CycleState` (input text + caret + index);
//   `SuggestionsList` renders at most 10 rows behind a scroll window;
//   `fillNode` first extends to the longest common prefix of all
//   candidates, then cycles sorted suggestions.
// * `giq`/`MessageSignature` trust badges — `Secure`, `Modified`,
//   `NotSecure`, `System` per chat line.

/// Vanilla chat input char cap (`ChatScreen`'s 256-char buffer).
pub const CHAT_SESSION_MAX_CHARS: usize = 256;
/// Bound on the recall ring; vanilla recalls from the chat-history
/// window (`chatHistoryLines`), we bound it deterministically.
pub const CHAT_SESSION_HISTORY_CAP: usize = 256;
/// Vanilla `SuggestionsList` visible-row cap (the 10-row window).
pub const CHAT_SUGGESTION_MAX_ROWS: usize = 10;
/// Bound on the trust-badged chat-log mirror.
pub const CHAT_SESSION_LOG_CAP: usize = 1024;

/// Vanilla message trust badge (`MessageSignature`/`ChatTrustLevel`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatTrustBadge {
    /// Fully signed message (`Secure`).
    Secure,
    /// Edited after send (`Modified`).
    Modified,
    /// Unsigned / stripped signature (`NotSecure`).
    NotSecure,
    /// Client/system line — commands, join/leave notices (`System`).
    System,
}

impl ChatTrustBadge {
    /// Short label rendered next to the line.
    pub fn label(self) -> &'static str {
        match self {
            Self::Secure => "Secure",
            Self::Modified => "Modified",
            Self::NotSecure => "NotSecure",
            Self::System => "System",
        }
    }
}

/// One chat-log line: display text plus its trust badge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatLogEntry {
    /// Rendered line text (badge drawn separately).
    pub text: String,
    /// `MessageSignature` trust level.
    pub badge: ChatTrustBadge,
    /// Display clock stamp taken at push time — the `options.chatDelay`
    /// drain measures each entry's age against it.
    pub display_tick: u64,
}

/// Deterministic chat-input session: editable buffer + caret, Up/Down
/// history recall with draft preservation, `CommandSuggestions` Tab
/// cycling with common-prefix completion and the 10-row scroll window,
/// and the trust-badged chat log. The host mirrors [`Self::text`] into
/// `hud.chat_input` for drawing — same split as the live
/// `ZshCommandBar` already uses.
#[derive(Clone, Debug, Default)]
pub struct ChatSession {
    text: String,
    /// Monotonic 20 Hz display clock for the `options.chatDelay` drain.
    display_clock: u64,
    /// Caret position in *chars* (matches `ChatInputOverlay::cursor_chars`).
    cursor_chars: usize,
    /// Recall ring, oldest first.
    history: std::collections::VecDeque<String>,
    /// `ChatScreen.historyPos`: `Some(i)` = currently recalling
    /// `history[i]`; `None` = editing the live buffer.
    history_pos: Option<usize>,
    /// `ChatScreen.historyDraft`: buffer saved when recall started.
    draft: String,
    /// Sorted candidate texts for the token under the caret.
    suggestions: Vec<String>,
    /// `CommandSuggestions.CycleState` — `(input_text, cursor_chars,
    /// tab_index)` recorded at the last applied completion. A Tab press
    /// only continues the cycle while the buffer is untouched since;
    /// any edit resets it. `tab_index == -1` = common-prefix phase.
    cycle: Option<(String, usize, isize)>,
    /// Scroll offset keeping the selected suggestion inside the
    /// [`CHAT_SUGGESTION_MAX_ROWS`]-row window.
    suggestion_scroll: usize,
    /// `SuggestionsList` candidates are stale until the next
    /// [`Self::refresh_suggestions`] (edits/history mark them dirty).
    suggestions_dirty: bool,
    /// Trust-badged chat log, oldest first.
    chat_log: std::collections::VecDeque<ChatLogEntry>,
}

impl ChatSession {
    /// Current buffer text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Caret position in chars.
    pub fn cursor_chars(&self) -> usize {
        self.cursor_chars
    }

    /// Recall ring, oldest first.
    pub fn history(&self) -> &std::collections::VecDeque<String> {
        &self.history
    }

    /// Active recall index (`None` = editing the live buffer).
    pub fn history_pos(&self) -> Option<usize> {
        self.history_pos
    }

    /// All suggestion candidates for the current token.
    pub fn suggestions(&self) -> &[String] {
        &self.suggestions
    }

    /// `true` when the buffer/caret changed since the last
    /// [`Self::refresh_suggestions`] — the host should refresh before
    /// drawing the popup (mirrors vanilla's `updateCommandInfo` on edit).
    pub fn suggestions_stale(&self) -> bool {
        self.suggestions_dirty
    }

    /// Global index of the Tab-selected suggestion, if cycling.
    pub fn selected_suggestion(&self) -> Option<usize> {
        self.cycle
            .as_ref()
            .and_then(|(_, _, i)| usize::try_from(*i).ok())
            .filter(|i| *i < self.suggestions.len())
    }

    /// `(start, end)` indices into [`Self::suggestions`] for the visible
    /// [`CHAT_SUGGESTION_MAX_ROWS`]-row window; the selected row is
    /// always inside.
    pub fn suggestion_rows(&self) -> (usize, usize) {
        let len = self.suggestions.len();
        let start = self.suggestion_scroll.min(len);
        (start, (start + CHAT_SUGGESTION_MAX_ROWS).min(len))
    }

    /// Trust-badged chat log, oldest first.
    pub fn chat_log(&self) -> &std::collections::VecDeque<ChatLogEntry> {
        &self.chat_log
    }

    /// Advance the chat display clock by `ticks` 20 Hz ticks. Hosts call
    /// this from their game-tick accumulator; a host that never calls it
    /// leaves the clock at `0`, which makes `options.chatDelay` a no-op
    /// instead of a frozen log (see
    /// [`crate::sign_and_chat::released_chat_entries`]).
    pub fn advance_display_clock(&mut self, ticks: u32) {
        self.display_clock = self.display_clock.saturating_add(u64::from(ticks));
    }

    /// How many log entries the `options.chatDelay` drain has released.
    /// Equals [`Self::chat_log`]`.len()` whenever the delay is `0` or no
    /// host drives the display clock.
    pub fn released_chat_entries(&self, chat_delay_secs: f64) -> usize {
        let stamps: Vec<u64> = self.chat_log.iter().map(|e| e.display_tick).collect();
        crate::sign_and_chat::released_chat_entries(
            chat_delay_secs,
            self.display_clock,
            &stamps,
            stamps.len(),
        )
    }

    /// Append a rendered chat line with its trust badge.
    pub fn push_chat_line(&mut self, text: impl Into<String>, badge: ChatTrustBadge) {
        self.chat_log.push_back(ChatLogEntry {
            text: text.into(),
            badge,
            display_tick: self.display_clock,
        });
        while self.chat_log.len() > CHAT_SESSION_LOG_CAP {
            self.chat_log.pop_front();
        }
    }

    /// Replace the whole buffer (host-side paste/import); caret moves to
    /// the end and suggestions are invalidated.
    pub fn set_text(&mut self, text: String) {
        self.cursor_chars = text.chars().count();
        self.text = text.chars().take(CHAT_SESSION_MAX_CHARS).collect();
        self.cursor_chars = self.text.chars().count();
        self.invalidate_completion();
        self.history_pos = None;
    }

    /// Insert `s` at the caret (typed input); `\r`/`\n` are stripped and
    /// the buffer caps at [`CHAT_SESSION_MAX_CHARS`].
    pub fn insert_str(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        let clean: String = s.chars().filter(|c| *c != '\r' && *c != '\n').collect();
        if clean.is_empty() {
            return;
        }
        let remaining = CHAT_SESSION_MAX_CHARS.saturating_sub(self.text.chars().count());
        let insert: String = clean.chars().take(remaining).collect();
        if insert.is_empty() {
            return;
        }
        let byte = self.byte_of_char(self.cursor_chars);
        self.text.insert_str(byte, &insert);
        self.cursor_chars += insert.chars().count();
        self.invalidate_completion();
        self.history_pos = None;
    }

    /// Backspace at the caret.
    pub fn backspace(&mut self) {
        if self.cursor_chars == 0 {
            return;
        }
        let byte = self.byte_of_char(self.cursor_chars - 1);
        let end = self.byte_of_char(self.cursor_chars);
        self.text.replace_range(byte..end, "");
        self.cursor_chars -= 1;
        self.invalidate_completion();
        self.history_pos = None;
    }

    /// Delete forward at the caret.
    pub fn delete(&mut self) {
        if self.cursor_chars >= self.text.chars().count() {
            return;
        }
        let byte = self.byte_of_char(self.cursor_chars);
        let end = self.byte_of_char(self.cursor_chars + 1);
        self.text.replace_range(byte..end, "");
        self.invalidate_completion();
        self.history_pos = None;
    }

    /// Caret left, right, Home, End — movement changes the token under the
    /// caret, so candidates go stale (vanilla `updateCommandInfo` runs on
    /// caret moves too); the Tab cycle itself is also invalidated.
    pub fn move_left(&mut self) {
        self.cursor_chars = self.cursor_chars.saturating_sub(1);
        self.invalidate_completion();
    }

    pub fn move_right(&mut self) {
        let len = self.text.chars().count();
        self.cursor_chars = (self.cursor_chars + 1).min(len);
        self.invalidate_completion();
    }

    pub fn move_home(&mut self) {
        self.cursor_chars = 0;
        self.invalidate_completion();
    }

    pub fn move_end(&mut self) {
        self.cursor_chars = self.text.chars().count();
        self.invalidate_completion();
    }

    /// `ChatScreen` Up: recall the previous history entry, saving the
    /// live buffer as the draft on the first step back.
    pub fn history_up(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let next = match self.history_pos {
            None => {
                self.draft = self.text.clone();
                self.history.len() - 1
            }
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.history_pos = Some(next);
        self.text = self.history[next].clone();
        self.cursor_chars = self.text.chars().count();
        self.invalidate_completion();
    }

    /// `ChatScreen` Down: toward the live buffer; stepping past the
    /// newest entry restores the saved draft.
    pub fn history_down(&mut self) {
        let Some(pos) = self.history_pos else {
            return;
        };
        if pos + 1 >= self.history.len() {
            self.text = std::mem::take(&mut self.draft);
            self.history_pos = None;
        } else {
            self.history_pos = Some(pos + 1);
            self.text = self.history[pos + 1].clone();
        }
        self.cursor_chars = self.text.chars().count();
        self.invalidate_completion();
    }

    /// `ChatScreen` submit: trim, dedupe a repeat of the last entry,
    /// push onto the recall ring (capped), clear the buffer. Returns the
    /// message to send, `None` when blank.
    pub fn submit(&mut self) -> Option<String> {
        let message = self.text.trim().to_string();
        self.text.clear();
        self.cursor_chars = 0;
        self.history_pos = None;
        self.draft.clear();
        self.invalidate_completion();
        if message.is_empty() {
            return None;
        }
        if self.history.back().map(String::as_str) != Some(message.as_str()) {
            self.history.push_back(message.clone());
            while self.history.len() > CHAT_SESSION_HISTORY_CAP {
                self.history.pop_front();
            }
        }
        Some(message)
    }

    /// Recompute `CommandSuggestions` candidates for the token under the
    /// caret. `players` = online player names (Brigadier
    /// `PlayerNameSuggestions`), `extra_commands` = host command names
    /// beyond [`crate::sign_and_chat::DEFAULT_COMMANDS`] (vanilla's
    /// Brigadier tree); both matched case-insensitively on the token
    /// prefix and returned sorted for a deterministic cycle order.
    pub fn refresh_suggestions(&mut self, players: &[String], extra_commands: &[String]) {
        self.suggestions.clear();
        self.suggestion_scroll = 0;
        self.cycle = None;
        let (start, end) = self.token_bounds();
        let token: String = self.text.chars().skip(start).take(end - start).collect();
        if token.is_empty() {
            self.suggestions_dirty = false;
            return;
        }
        if let Some(stripped) = token.strip_prefix('/') {
            let prefix = stripped.to_lowercase();
            for cmd in crate::sign_and_chat::DEFAULT_COMMANDS
                .iter()
                .map(|s| s.to_string())
                .chain(extra_commands.iter().cloned())
            {
                let name = cmd.trim_start_matches('/');
                if name.to_lowercase().starts_with(&prefix) {
                    let shown = if cmd.starts_with('/') {
                        cmd
                    } else {
                        format!("/{cmd}")
                    };
                    if !self.suggestions.contains(&shown) {
                        self.suggestions.push(shown);
                    }
                }
            }
        } else {
            let prefix = token.to_lowercase();
            for player in players {
                if player.to_lowercase().starts_with(&prefix) && !self.suggestions.contains(player)
                {
                    self.suggestions.push(player.clone());
                }
            }
        }
        self.suggestions.sort();
        self.suggestions_dirty = false;
    }

    /// `CommandSuggestions` Tab. `forward` = Tab, `!forward` =
    /// Shift-Tab. First extends the token to the longest common prefix
    /// of all candidates; once the buffer already equals it, cycles the
    /// sorted candidates. Returns the new buffer text when a completion
    /// was applied, `None` when there is nothing to complete.
    ///
    /// Only an *unedited* buffer continues a previous cycle — vanilla's
    /// `CycleState` stores `(input, caret, index)` and resets on any
    /// `updateCommandInfo`.
    pub fn tab(
        &mut self,
        forward: bool,
        players: &[String],
        extra_commands: &[String],
    ) -> Option<String> {
        if self.suggestions_dirty {
            self.refresh_suggestions(players, extra_commands);
        }
        if self.suggestions.is_empty() {
            return None;
        }
        let (start, end) = self.token_bounds();
        let token: String = self.text.chars().skip(start).take(end - start).collect();
        let continuing = self
            .cycle
            .as_ref()
            .is_some_and(|(t, c, _)| *t == self.text && *c == self.cursor_chars);
        if !continuing {
            // `fillNode`: extend to the longest common prefix first.
            let common = longest_common_prefix(&self.suggestions);
            if !common.is_empty() && common != token {
                self.apply_completion(start, end, &common);
                self.cycle = Some((self.text.clone(), self.cursor_chars, -1));
                self.update_suggestion_scroll();
                return Some(self.text.clone());
            }
        }
        // Cycle through sorted candidates, wrapping both directions.
        let len = self.suggestions.len() as isize;
        let next = match self.cycle.as_ref().filter(|_| continuing) {
            Some((_, _, i)) => {
                if forward {
                    (*i + 1).rem_euclid(len)
                } else {
                    (*i - 1).rem_euclid(len)
                }
            }
            _ => {
                if forward {
                    0
                } else {
                    len - 1
                }
            }
        };
        let candidate = self.suggestions[next as usize].clone();
        self.apply_completion(start, end, &candidate);
        self.cycle = Some((self.text.clone(), self.cursor_chars, next));
        self.update_suggestion_scroll();
        Some(self.text.clone())
    }

    fn token_bounds(&self) -> (usize, usize) {
        // Token = maximal non-whitespace run ending at the caret.
        let chars: Vec<char> = self.text.chars().collect();
        let mut end = self.cursor_chars.min(chars.len());
        let mut start = end;
        while start > 0 && !chars[start - 1].is_whitespace() {
            start -= 1;
        }
        while end < chars.len() && !chars[end].is_whitespace() {
            end += 1;
        }
        (start, end)
    }

    fn apply_completion(&mut self, start: usize, end: usize, completion: &str) {
        let chars: Vec<char> = self.text.chars().collect();
        let byte_start = chars[..start].iter().collect::<String>().len();
        let byte_end = chars[..end].iter().collect::<String>().len();
        self.text.replace_range(byte_start..byte_end, completion);
        self.cursor_chars = start + completion.chars().count();
        // Deliberately NOT `invalidate_completion`: vanilla keeps the
        // `CommandSuggestions` list stable while `CycleState` walks it —
        // dirtying here would recompute candidates for the completed
        // token and collapse the cycle to a single match.
    }

    fn invalidate_completion(&mut self) {
        self.suggestions_dirty = true;
        self.cycle = None;
    }

    fn update_suggestion_scroll(&mut self) {
        let len = self.suggestions.len();
        let max_start = len.saturating_sub(CHAT_SUGGESTION_MAX_ROWS);
        if let Some(sel) = self.selected_suggestion() {
            if sel < self.suggestion_scroll {
                self.suggestion_scroll = sel;
            }
            if sel >= self.suggestion_scroll + CHAT_SUGGESTION_MAX_ROWS {
                self.suggestion_scroll = sel + 1 - CHAT_SUGGESTION_MAX_ROWS;
            }
        }
        self.suggestion_scroll = self.suggestion_scroll.min(max_start);
    }

    fn byte_of_char(&self, char_idx: usize) -> usize {
        self.text
            .char_indices()
            .nth(char_idx)
            .map_or(self.text.len(), |(b, _)| b)
    }
}

/// Longest common prefix of all candidates (vanilla
/// `CommandSuggestions`/`StringUtil.getCommonPrefix`); `""` when the
/// candidate set is empty or shares nothing.
fn longest_common_prefix(candidates: &[String]) -> String {
    let Some(first) = candidates.first() else {
        return String::new();
    };
    let mut end = first.len();
    for cand in &candidates[1..] {
        end = end.min(cand.len());
        let mut i = 0;
        while i < end && first.as_bytes()[i] == cand.as_bytes()[i] {
            i += 1;
        }
        end = i;
        if end == 0 {
            break;
        }
    }
    // Never split a UTF-8 boundary.
    while !first.is_char_boundary(end) {
        end -= 1;
    }
    first[..end].to_string()
}

fn clamp_i(v: i32, lo: i32, hi: i32) -> u8 {
    v.clamp(lo, hi) as u8
}

// ---------------------------------------------------------------------------
// Key Binds registry (generic vanilla + mod rebinding)
// ---------------------------------------------------------------------------

impl UiState {
    /// Register the mod key bindings a jar scan discovered so they show up in
    /// Controls → Key Binds under their own category.
    ///
    /// Re-registering (a mod reload, a second scan) is idempotent and keeps the
    /// binding the player already chose; only identity, category, default and
    /// context are refreshed from the descriptor.
    pub fn register_mod_keybinds(&mut self, mods: &[crate::qol_helpers::ModKeybindDescriptor]) {
        self.keybinds.register_mods(mods);
    }

    /// Live binding of one action id: the legacy `[keys]` slot first, then the
    /// extra-keybind map, then the registry row's own value.
    pub fn keybind_binding(&self, id: &str) -> String {
        if let Some(index) = self.settings.keys.index_of_id(id) {
            if let Some(value) = self.settings.keys.get(index) {
                return value.to_string();
            }
        }
        if let Some(value) = self.settings.extra_keybinds.get(id) {
            return value.clone();
        }
        self.keybinds
            .index_of_id(id)
            .and_then(|index| self.keybinds.entries.get(index))
            .map(|entry| entry.key.clone())
            .unwrap_or_default()
    }

    /// Push the live bindings onto the registry rows so the Key Binds list and
    /// its conflict check see exactly what the game dispatches on. The host
    /// calls this after loading settings or importing an `options.txt`.
    pub fn sync_keybind_rows(&mut self) {
        for index in 0..self.keybinds.entries.len() {
            let id = self.keybinds.entries[index].id.clone();
            if id.is_empty() {
                continue;
            }
            let binding = self.keybind_binding(&id);
            if !binding.is_empty() {
                self.keybinds.entries[index].key = binding;
            }
        }
    }

    /// Bind action `id` (vanilla or mod) to `input`, writing the owning
    /// settings slot and the registry row together. Returns whether the action
    /// is known.
    pub fn rebind_key(&mut self, id: &str, input: &str) -> bool {
        let binding = crate::qol_helpers::canonical_binding_name(input);
        let legacy = self.settings.keys.index_of_id(id);
        if legacy.is_none() && self.keybinds.index_of_id(id).is_none() {
            return false;
        }
        match legacy {
            Some(index) => {
                self.settings.keys.set(index, binding.clone());
            }
            None => {
                self.settings
                    .extra_keybinds
                    .insert(id.to_string(), binding.clone());
            }
        }
        self.keybinds.rebind(id, &binding);
        if self.capturing_keybind_id.as_deref() == Some(id) {
            self.capturing_keybind_id = None;
        }
        true
    }

    /// Unbind action `id`. This is what `Escape` does while a rebind is
    /// capturing, exactly like vanilla's `KeyBindsList`.
    pub fn unbind_key(&mut self, id: &str) -> bool {
        self.rebind_key(id, crate::qol_helpers::UNBOUND_BINDING)
    }

    /// Restore one action's default binding — the legacy `[keys]` default for
    /// the original seventeen, the registered default for everything else
    /// (including mod binds).
    pub fn reset_keybind(&mut self, id: &str) -> bool {
        if let Some(index) = self.settings.keys.index_of_id(id) {
            let default = KeyBindings::default()
                .get(index)
                .unwrap_or_default()
                .to_string();
            return self.rebind_key(id, &default);
        }
        let Some(default) = self
            .keybinds
            .index_of_id(id)
            .and_then(|index| self.keybinds.entries.get(index))
            .map(|entry| entry.default_key.clone())
        else {
            return false;
        };
        self.rebind_key(id, &default)
    }

    /// Restore every vanilla and mod binding to its default.
    pub fn reset_all_keybinds(&mut self) {
        self.settings.keys = KeyBindings::default();
        // Not `clear()`: Megu's own actions ship a default binding (the
        // claims map on `KeyM`), and `Reset All` must land back on it.
        self.settings.extra_keybinds = UiSettings::builtin_extra_keybinds();
        self.keybinds.reset_all();
        self.capturing_keybind_id = None;
    }

    /// The Key Binds list: every registered row grouped by category, with the
    /// live binding and the conflict/capture state the painter needs.
    ///
    /// Category order is the registry's first-registration order, so vanilla
    /// categories keep vanilla's order and a mod category lands where its mod
    /// registered it — no hardcoded category list anywhere.
    pub fn keybind_categories(&self) -> Vec<KeybindCategory> {
        let conflicts = crate::qol_helpers::detect_keybind_conflicts(&self.keybinds);
        let conflicted = crate::qol_helpers::conflicted_bind_indices(&conflicts);
        let mut categories: Vec<KeybindCategory> = Vec::new();
        for (category, rows) in self.keybinds.category_groups() {
            let mut entries = Vec::with_capacity(rows.len());
            for index in rows {
                let Some(entry) = self.keybinds.entries.get(index) else {
                    continue;
                };
                let key = if entry.id.is_empty() {
                    entry.key.clone()
                } else {
                    self.keybind_binding(&entry.id)
                };
                entries.push(KeybindRow {
                    id: entry.id.clone(),
                    action: entry.action.clone(),
                    category: entry.category_key().to_string(),
                    key: if key.is_empty() { entry.key.clone() } else { key },
                    default_key: entry.default_key.clone(),
                    mod_id: entry.mod_id.clone(),
                    conflicted: conflicted.contains(&index),
                    capturing: !entry.id.is_empty()
                        && self.capturing_keybind_id.as_deref() == Some(entry.id.as_str()),
                });
            }
            categories.push(KeybindCategory {
                category,
                rows: entries,
            });
        }
        categories
    }

    /// Flattened Key Binds row order — the index space
    /// [`WidgetId::KeyBindRow`] and [`WidgetId::KeyBindReset`] use, shared by
    /// the painter and the click router so they cannot disagree.
    pub fn keybind_row_order(&self) -> Vec<String> {
        self.keybind_categories()
            .into_iter()
            .flat_map(|category| category.rows.into_iter().map(|row| row.id))
            .collect()
    }

    /// Canonical action id at `index` in [`Self::keybind_row_order`].
    pub fn keybind_id_at(&self, index: usize) -> Option<String> {
        self.keybind_row_order().into_iter().nth(index)
    }

    /// Lines the Key Binds list paints above its footer: one per category
    /// header plus one per binding row. Layout and the scroll limit both
    /// measure with it, so the last row can always be scrolled into view.
    pub fn keybind_list_lines(&self) -> i32 {
        self.keybind_categories()
            .iter()
            .map(|category| 1 + category.rows.len() as i32)
            .sum()
    }

    /// Index of the last row the Key Binds list paints: the `Reset All` / `Done`
    /// row, or the capture prompt below it while a rebind is armed.
    pub fn keybind_list_last_line(&self) -> i32 {
        let lines = self.keybind_list_lines();
        if self.capturing_keybind_id.is_some() {
            lines + 1
        } else {
            lines
        }
    }
}

/// `!slot` — the adjust helpers' `changed` contract for bool toggles.
fn flip(slot: &mut bool) -> bool {
    *slot = !*slot;
    true
}

/// `slot += 5 * dir` clamped to `0..=100` — volume/percent sliders.
fn pct_step(slot: &mut u8, dir: i32) -> bool {
    *slot = clamp_i(*slot as i32 + 5 * dir, 0, 100);
    true
}

/// Step an int-range vanilla option (`fgr.f` int slider) by `dir` inside
/// `min..=max`, quantized to whole stops.
fn vanilla_int_step(slot: &mut u8, dir: i32, min: u8, max: u8) -> bool {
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
fn vanilla_f64_step(slot: &mut f64, dir: i32, min: f64, max: f64, step: f64) -> bool {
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
fn vanilla_enum_step(slot: &mut u8, dir: i32, max: u8) -> bool {
    let span = i32::from(max) + 1;
    *slot = (i32::from(*slot) + dir).rem_euclid(span) as u8;
    true
}

/// Re-export for tests/embedders: privacy redaction of free-form text.
pub use megu_core::crash_report::redact_sensitive as ui_redact_sensitive;

#[cfg(test)]
mod mod_sync_prompt_tests {
    use super::*;

    #[test]
    fn prompt_actions_are_explicit_and_cancellation_returns_to_title() {
        let mut ui = UiState::default();
        ui.open_mod_sync_prompt(ModSyncPromptState {
            server_address: "example.test:25565".into(),
            rows: vec![ModSyncPromptRow {
                mod_id: "example".into(),
                required_version: "2".into(),
                installed_version: None,
                sha512: None,
                sha256: None,
                modrinth_slug: None,
            }],
            progress_label: "Waiting for confirmation".into(),
            progress_percent: None,
        });
        assert_eq!(ui.screen, Screen::ModSyncPrompt);
        let list = ui.render(800, 600);
        assert!(list.commands.iter().any(|command| matches!(command, crate::draw::UiCommand::Text { text, .. } if text.contains("example.test"))));
        assert!(
            ui.hit_regions
                .iter()
                .any(|region| region.id == WidgetId::ModSyncPromptConfirm)
        );
        assert!(
            ui.hit_regions
                .iter()
                .any(|region| region.id == WidgetId::ModSyncPromptCancel)
        );
        assert_eq!(
            ui.activate(
                WidgetId::ModSyncPromptConfirm,
                0,
                0,
                UiRect::new(0, 0, 0, 0)
            ),
            vec![UiAction::ConfirmModSyncDownload]
        );
        assert_eq!(
            ui.activate(WidgetId::ModSyncPromptCancel, 0, 0, UiRect::new(0, 0, 0, 0)),
            vec![UiAction::CancelModSync]
        );
        assert_eq!(ui.screen, Screen::Title);
    }

    #[test]
    fn pause_replay_widget_emits_save_action() {
        let mut ui = UiState {
            screen: Screen::Pause,
            ..UiState::default()
        };
        let list = ui.render(800, 600);
        // The vanilla 4-row pause grid no longer advertises Save Replay —
        // the widget id stays a programmatic path for hosts/keybinds.
        assert!(!list.commands.iter().any(|command| matches!(command, crate::draw::UiCommand::Text { text, .. } if text.contains("Save Replay"))));
        assert!(
            !ui.hit_regions
                .iter()
                .any(|region| region.id == WidgetId::PauseSaveReplay)
        );
        assert_eq!(
            ui.activate(WidgetId::PauseSaveReplay, 0, 0, UiRect::new(0, 0, 0, 0)),
            vec![UiAction::SaveInstantReplay]
        );
    }
}

#[cfg(test)]
mod friends_screen_tests {
    use super::*;

    const ZERO: UiRect = UiRect::new(0, 0, 0, 0);

    fn demo_friends() -> UiState {
        let mut ui = UiState {
            screen: Screen::Friends,
            ..UiState::default()
        };
        ui.friends.my_friend_id = "megu-id:TESTHOST".into();
        ui.friends.friends = vec![
            FriendListEntry {
                name: "Alice".into(),
                friend_id: "megu-id:ALICE".into(),
                selected_for_share: false,
                connected: true,
                sas_code: Some(123456),
            },
            FriendListEntry {
                name: "Bob".into(),
                friend_id: "megu-id:BOB".into(),
                selected_for_share: true,
                connected: false,
                sas_code: None,
            },
        ];
        ui
    }

    #[test]
    fn friends_identity_add_and_remove_actions() {
        let mut ui = demo_friends();

        // [Copy ID] emits the full megu-id, never the truncated display.
        assert_eq!(
            ui.activate(WidgetId::FriendsCopyId, 0, 0, ZERO),
            vec![UiAction::CopyText("megu-id:TESTHOST".into())]
        );
        ui.friends.my_friend_id.clear();
        assert!(ui.activate(WidgetId::FriendsCopyId, 0, 0, ZERO).is_empty());

        // [Add] fails closed on an empty id field.
        assert!(ui.activate(WidgetId::FriendsAdd, 0, 0, ZERO).is_empty());
        assert!(ui.friends.add_error.is_some());
        ui.friends.add_name_text = "Carol".into();
        ui.friends.add_id_text = "megu-id:CAROL".into();
        ui.friends.add_error = None;
        assert_eq!(
            ui.activate(WidgetId::FriendsAdd, 0, 0, ZERO),
            vec![UiAction::AddFriend {
                name: "Carol".into(),
                friend_id: "megu-id:CAROL".into(),
            }]
        );

        // Row [Remove] emits the instant-revoke action keyed by megu-id.
        ui.friends.selected = Some(0);
        assert_eq!(
            ui.activate(WidgetId::FriendRemove(0), 0, 0, ZERO),
            vec![UiAction::RemoveFriend {
                friend_id: "megu-id:ALICE".into(),
            }]
        );
        assert_eq!(ui.friends.selected, None);
        // Out-of-range rows never emit.
        assert!(
            ui.activate(WidgetId::FriendRemove(9), 0, 0, ZERO)
                .is_empty()
        );
    }

    #[test]
    fn friends_share_mode_cycles_and_checkbox_persists() {
        let mut ui = demo_friends();
        assert_eq!(ui.friends.share_mode, FriendShareMode::Off);
        assert_eq!(
            ui.activate(WidgetId::FriendsShareMode, 0, 0, ZERO),
            vec![UiAction::SetFriendShareMode(FriendShareMode::FriendsOnly)]
        );
        assert_eq!(
            ui.activate(WidgetId::FriendsShareMode, 0, 0, ZERO),
            vec![UiAction::SetFriendShareMode(
                FriendShareMode::SelectedFriends
            )]
        );
        assert_eq!(
            ui.activate(WidgetId::FriendsShareMode, 0, 0, ZERO),
            vec![UiAction::SetFriendShareMode(FriendShareMode::Off)]
        );

        // Selected-Friends checkbox toggles the row mirror and reports.
        assert_eq!(
            ui.activate(WidgetId::FriendSelected(0), 0, 0, ZERO),
            vec![UiAction::SetFriendSelected {
                friend_id: "megu-id:ALICE".into(),
                selected: true,
            }]
        );
        assert!(ui.friends.friends[0].selected_for_share);
        assert!(
            ui.activate(WidgetId::FriendSelected(9), 0, 0, ZERO)
                .is_empty()
        );
    }

    #[test]
    fn friends_guest_link_needs_a_selected_row() {
        let mut ui = demo_friends();

        // No row selected: fail-closed status, no action.
        assert!(
            ui.activate(WidgetId::FriendsGenerateGuestLink, 0, 0, ZERO)
                .is_empty()
        );
        assert!(ui.friends.status.is_some());

        ui.friends.status = None;
        ui.activate(WidgetId::FriendRow(1), 0, 0, ZERO);
        assert_eq!(ui.friends.selected, Some(1));
        assert_eq!(
            ui.activate(WidgetId::FriendsGenerateGuestLink, 0, 0, ZERO),
            vec![UiAction::GenerateGuestLink {
                friend_id: "megu-id:BOB".into(),
            }]
        );

        // Copy only fires once a link exists.
        assert!(
            ui.activate(WidgetId::FriendsCopyGuestLink, 0, 0, ZERO)
                .is_empty()
        );
        ui.friends.guest_link = Some("megu-friend:x:y:z".into());
        assert_eq!(
            ui.activate(WidgetId::FriendsCopyGuestLink, 0, 0, ZERO),
            vec![UiAction::CopyText("megu-friend:x:y:z".into())]
        );
    }

    #[test]
    fn friends_relay_field_commits_saved_address() {
        let mut ui = demo_friends();
        ui.activate(WidgetId::FriendsRelayField, 0, 0, ZERO);
        for c in "relay.example.net:25575".chars() {
            ui.handle_input(UiInputEvent::CharTyped(c));
        }
        let acts = ui.handle_input(UiInputEvent::KeyPressed(UiKey::Enter));
        assert_eq!(
            acts,
            vec![UiAction::SaveRelayAddr {
                addr: "relay.example.net:25575".into(),
            }]
        );
    }

    #[test]
    fn friends_join_field_routes_guest_links_to_token_join() {
        let mut ui = demo_friends();
        ui.activate(WidgetId::FriendsJoinField, 0, 0, ZERO);
        ui.join_code_text = "megu-friend:megu-id:HOSTKEY58:ABCDEFGH:TOKEN26CHARS".into();
        assert_eq!(
            ui.activate(WidgetId::FriendsJoin, 0, 0, ZERO),
            vec![UiAction::JoinGuestLink {
                link: "megu-friend:megu-id:HOSTKEY58:ABCDEFGH:TOKEN26CHARS".into(),
            }]
        );
    }

    #[test]
    fn multiplayer_friends_lan_rows_emit_join_actions() {
        let mut ui = UiState {
            screen: Screen::Multiplayer,
            ..UiState::default()
        };
        ui.multiplayer.friend_worlds = vec![FriendWorldEntry {
            friend_name: "Alice".into(),
            friend_id: "megu-id:ALICE".into(),
            world_name: "Skyblock".into(),
            online_players: 2,
            max_players: 8,
            relay_addr: "relay.example.net:25575".into(),
            invite_code: "MEGU-AAAA-BBBB".into(),
        }];
        ui.multiplayer.lan_worlds = vec![LanWorldEntry {
            name: "Kitchen LAN".into(),
            address: "192.168.1.20".into(),
            port: 25565,
            motd: "hi".into(),
        }];

        assert_eq!(
            ui.activate(WidgetId::MultiplayerFriendWorld(0), 0, 0, ZERO),
            vec![UiAction::JoinFriendWorld { index: 0 }]
        );
        assert_eq!(
            ui.activate(WidgetId::MultiplayerLanWorld(0), 0, 0, ZERO),
            vec![UiAction::JoinServer {
                address: "192.168.1.20".into(),
                port: 25565,
            }]
        );
        assert_eq!(
            ui.activate(WidgetId::MultiplayerManageFriends, 0, 0, ZERO),
            vec![UiAction::OpenScreen(Screen::Friends)]
        );
        assert_eq!(ui.screen, Screen::Friends);
    }

    #[test]
    fn friends_and_multiplayer_have_full_controls_at_ship_sizes() {
        let mut ui = demo_friends();
        ui.multiplayer.friend_worlds = vec![FriendWorldEntry {
            friend_name: "Alice".into(),
            friend_id: "megu-id:ALICE".into(),
            world_name: "Skyblock".into(),
            online_players: 1,
            max_players: 8,
            relay_addr: "r".into(),
            invite_code: "MEGU-AAAA-BBBB".into(),
        }];
        ui.multiplayer.lan_worlds = vec![LanWorldEntry {
            name: "L".into(),
            address: "10.0.0.1".into(),
            port: 25565,
            motd: String::new(),
        }];
        ui.multiplayer.servers = vec![MultiplayerServerEntry {
            name: "Hub".into(),
            address: "hub.example.net".into(),
            port: 25565,
        }];

        for &(w, h) in &[(854u32, 480u32), (1280, 720)] {
            // Pin scale 1: under the canonical vanilla formula 854x480
            // resolves to 2, halving logical space so the optional
            // share block sheds — the full-controls contract lives at
            // scale 1.
            ui.ui_scale = 1;
            ui.screen = Screen::Friends;
            ui.render(w, h);
            for id in [
                WidgetId::FriendsCopyId,
                WidgetId::FriendsAddNameField,
                WidgetId::FriendsAddIdField,
                WidgetId::FriendsAdd,
                WidgetId::FriendRow(0),
                WidgetId::FriendRemove(0),
                WidgetId::FriendsShareMode,
                WidgetId::FriendsRelayField,
                WidgetId::FriendsGenerateGuestLink,
                WidgetId::FriendsCopyGuestLink,
                WidgetId::FriendsGenerate,
                WidgetId::FriendsCopy,
                WidgetId::FriendsRevoke,
                WidgetId::FriendsJoinField,
                WidgetId::FriendsJoin,
                WidgetId::FriendsBack,
            ] {
                assert!(
                    ui.hit_regions.iter().any(|r| r.id == id),
                    "{id:?} missing on Friends @{w}x{h}"
                );
            }
            assert_no_overlap(&ui.hit_regions, w, h);

            ui.screen = Screen::Multiplayer;
            ui.render(w, h);
            for id in [
                WidgetId::MultiplayerFriendWorld(0),
                WidgetId::MultiplayerLanWorld(0),
                WidgetId::MultiplayerManageFriends,
                WidgetId::MultiplayerServer(0),
                WidgetId::MultiplayerAddressField,
                WidgetId::MultiplayerJoin,
                WidgetId::MultiplayerAdd,
                WidgetId::MultiplayerDelete,
                WidgetId::MultiplayerBack,
            ] {
                assert!(
                    ui.hit_regions.iter().any(|r| r.id == id),
                    "{id:?} missing on Multiplayer @{w}x{h}"
                );
            }
            assert_no_overlap(&ui.hit_regions, w, h);
        }
    }

    fn assert_no_overlap(regions: &[HitRegion], w: u32, h: u32) {
        for (i, a) in regions.iter().enumerate() {
            assert!(
                a.rect.x >= 0
                    && a.rect.y >= 0
                    && a.rect.right() <= w as i32
                    && a.rect.bottom() <= h as i32,
                "region outside {w}x{h}: {a:?}"
            );
            for b in &regions[i + 1..] {
                assert!(
                    !a.rect.intersects(b.rect),
                    "regions overlap: {a:?} vs {b:?}"
                );
            }
        }
    }
}

#[cfg(test)]
mod sign_editor_overlay_tests {
    use super::*;
    use crate::sign_and_chat::SignEditorState;

    /// Every draw command the sign-edit overlay emits must land inside
    /// the viewport — checked at the 854×480 minimum and a 4K extreme.
    #[test]
    fn sign_editor_overlay_stays_inside_viewport() {
        for &(w, h) in &[(854u32, 480u32), (3840, 2160), (640, 360)] {
            let mut ui = UiState::new();
            ui.screen = Screen::InGameHud;
            ui.sign_editor = Some(SignEditorState::new(
                (0, 64, 0),
                true,
                [
                    "Hello".to_owned(),
                    "看板のテキスト編集の長い行".to_owned(),
                    String::new(),
                    "x".repeat(400),
                ],
            ));
            let mut out = crate::draw::UiDrawList::new();
            assert!(
                crate::layout::layout_sign_editor(&ui, w, h, &mut out),
                "overlay must draw at {w}x{h}"
            );
            assert!(!out.commands.is_empty());
            for cmd in &out.commands {
                match cmd {
                    crate::draw::UiCommand::FillRect { rect, .. }
                    | crate::draw::UiCommand::BorderRect { rect, .. }
                    | crate::draw::UiCommand::ItemIcon { rect, .. }
                    | crate::draw::UiCommand::Sprite { rect, .. }
                    | crate::draw::UiCommand::ProgressBar { rect, .. } => {
                        assert!(
                            rect.x >= 0 && rect.y >= 0,
                            "{cmd:?} left/top overflow @{w}x{h}"
                        );
                        assert!(
                            rect.right() <= w as i32 && rect.bottom() <= h as i32,
                            "{cmd:?} right/bottom overflow @{w}x{h}"
                        );
                    }
                    crate::draw::UiCommand::Text {
                        x, y, scale, text, ..
                    } => {
                        assert!(*x >= 0 && *y >= 0, "{cmd:?} left/top overflow @{w}x{h}");
                        assert!(
                            *y + 8 * *scale as i32 <= h as i32,
                            "{cmd:?} bottom overflow @{w}x{h}"
                        );
                        assert!(
                            *x + crate::draw::text_width(text, *scale) as i32 <= w as i32,
                            "{cmd:?} right overflow @{w}x{h}"
                        );
                    }
                }
            }
        }
    }

    /// The overlay must also emit through `UiState::render` (the path the
    /// GPU window actually draws) and disappear with the editor.
    #[test]
    fn sign_editor_overlay_renders_through_ui_state() {
        let mut ui = UiState::new();
        ui.screen = Screen::InGameHud;
        ui.sign_editor = Some(SignEditorState::new((1, 2, 3), false, Default::default()));
        let with_editor = ui.render(854, 480);
        assert!(!with_editor.commands.is_empty());

        ui.sign_editor = None;
        let without_editor = ui.render(854, 480);
        assert!(
            with_editor.commands.len() > without_editor.commands.len(),
            "the open editor must add draw commands to the frame"
        );
    }

    /// The Japanese locale draws the localized panel title.
    #[test]
    fn sign_editor_overlay_uses_japanese_title() {
        let mut ui = UiState::new();
        ui.screen = Screen::InGameHud;
        ui.settings.language = LanguageSetting::Japanese;
        ui.sign_editor = Some(SignEditorState::new((0, 0, 0), true, Default::default()));
        let mut out = crate::draw::UiDrawList::new();
        assert!(crate::layout::layout_sign_editor(&ui, 1280, 720, &mut out));
        assert!(out.commands.iter().any(|cmd| matches!(
            cmd,
            crate::draw::UiCommand::Text { text, .. } if text == "看板のテキスト編集"
        )));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `CreateWorldScreen`'s World tab: the three controls must reach
    /// `CreateWorldPayload` and survive the trip to `WorldLaunchOptions`, the
    /// only structure `UiAction::PlayWorld` crosses the crate boundary in.
    #[test]
    fn create_world_world_tab_controls_reach_the_launch_payload() {
        let mut ui = UiState::new();
        ui.screen = Screen::Singleplayer;
        let defaults = ui.create_world_payload();
        assert_eq!(defaults.world_type, SingleplayerWorldType::Default);
        assert!(defaults.generate_structures, "vanilla default is on");
        assert!(!defaults.bonus_chest, "vanilla default is off");

        let _ = ui.activate(
            WidgetId::SingleplayerWorldType,
            0,
            0,
            UiRect::new(0, 0, 10, 10),
        );
        let _ = ui.activate(
            WidgetId::SingleplayerGenerateStructures,
            0,
            0,
            UiRect::new(0, 0, 10, 10),
        );
        let _ = ui.activate(
            WidgetId::SingleplayerBonusChest,
            0,
            0,
            UiRect::new(0, 0, 10, 10),
        );
        let payload = ui.create_world_payload();
        assert_eq!(payload.world_type, SingleplayerWorldType::Superflat);
        assert!(!payload.generate_structures);
        assert!(payload.bonus_chest);
        assert_eq!(payload.launch_options(), ui.singleplayer.launch_options());
        assert_eq!(payload.launch_options().world_type.level_type(), "flat");

        // The cycle order and the forwarded spellings are the wire contract.
        assert_eq!(
            SingleplayerWorldType::ALL.map(SingleplayerWorldType::level_type),
            [
                "default",
                "flat",
                "large_biomes",
                "amplified",
                "single_biome"
            ]
        );
        let mut walk = SingleplayerWorldType::Default;
        for expected in SingleplayerWorldType::ALL.into_iter().skip(1) {
            walk = walk.next();
            assert_eq!(walk, expected);
        }
        assert_eq!(walk.next(), SingleplayerWorldType::Default);
    }

    /// The wheel clamp and the painted create block read one height: a
    /// viewport tall enough for the form scrolls nothing, a short one scrolls
    /// exactly the overflow.
    #[test]
    fn create_world_scroll_limit_matches_the_painted_block() {
        let mut ui = UiState::new();
        ui.screen = Screen::Singleplayer;
        // 360 logical px: anchor = max(360 - 44 - 4 - 120, 36) = 192, so the
        // form's bottom row at 192 + 120 = 312 sits 4 px above the band.
        assert_eq!(ui.active_menu_scroll_limit(640, 360), 0);
        // Unclamped, the anchor is `band_top - 4 - block`, so the form always
        // fits when `h >= 44 + 4 + 168 + 36 = 252`; below that it hits the 36
        // px floor and scrolls exactly the overflow.
        assert_eq!(ui.active_menu_scroll_limit(640, 256), 0);
        let short = ui.active_menu_scroll_limit(640, 180);
        let band_top = 180 - 44;
        let anchor = (band_top - CREATE_FOOTER_GAP - CREATE_BLOCK_H).max(CREATE_TOP_MIN);
        assert_eq!(short as i32, (anchor + CREATE_BLOCK_H - band_top).max(0));
        assert!(short > 0, "a 180-px viewport must scroll the create form");
    }

    #[test]
    fn recipe_browser_locale_mirrors_the_selected_locale_on_every_frame() {
        let mut ui = UiState::new();
        ui.set_locale(BuiltinLocale::EnUs);
        ui.open_recipe_browser();
        assert_eq!(ui.recipe_browser.active_locale, "en_us");
        // The render-path mirror picks a locale change up without reopening.
        ui.set_locale(BuiltinLocale::ZhTw);
        ui.render(800, 480);
        assert_eq!(ui.recipe_browser.active_locale, "zh_tw");
        // …and steady frames keep it.
        ui.render(800, 480);
        assert_eq!(ui.recipe_browser.active_locale, "zh_tw");
    }

    #[test]
    fn qol_settings_seamless_defaults() {
        let q = QolSettings::default();
        // Every seamless helper is a strict opt-in: vanilla 1.21.1 has no
        // scroll-locked chat, no toast surface, no shulker tooltip preview
        // and no smooth zoom.
        assert!(!q.auto_reconnect);
        assert!(!q.auto_replenish);
        assert!(!q.quick_stack_nearby);
        assert!(!q.food_saturation_preview);
        assert!(!q.shulker_tooltip_peek);
        assert!(!q.chat_scroll_lock);
        assert!(!q.toast_notifications);
        assert!(!q.recipe_overlay_enabled);
        assert!(!q.seamless_portals);
        assert!(!q.smooth_zoom);
        assert_eq!(q.tool_warn_percent, 0);
    }

    /// Built-in module #6 (`Seamless Portals`) is the sixth row of the
    /// Mods screen; its ON/OFF button is the single `qol.seamless_portals`
    /// flag, and the row's live mirror follows that flag through
    /// `sync_builtin_modules`' sixth argument.
    #[test]
    fn builtin_module_six_toggles_seamless_portals() {
        use crate::mod_manager::{
            ModManagerWidgetId, BUILTIN_MODULE_COUNT, BUILTIN_MODULE_DESCRIPTIONS_EN,
            BUILTIN_MODULE_NAMES_EN,
        };

        let mut ui = UiState::new();
        assert_eq!(BUILTIN_MODULE_COUNT, 6);
        assert_eq!(BUILTIN_MODULE_NAMES_EN[5], "Seamless Portals");
        assert!(!BUILTIN_MODULE_DESCRIPTIONS_EN[5].is_empty());
        assert!(!ui.settings.qol.seamless_portals, "pure vanilla default");

        let zero = UiRect::new(0, 0, 0, 0);
        let toggle = WidgetId::ModManager(ModManagerWidgetId::BuiltinToggle(5));
        assert_eq!(
            ui.activate(toggle, 0, 0, zero),
            vec![UiAction::SettingsChanged],
            "the sixth row's ON/OFF button writes the settings flag"
        );
        assert!(ui.settings.qol.seamless_portals);
        assert_eq!(
            ui.activate(toggle, 0, 0, zero),
            vec![UiAction::SettingsChanged]
        );
        assert!(!ui.settings.qol.seamless_portals, "OFF returns to vanilla");

        // The Mods screen paints the row and mirrors the live flag
        // through the sixth `sync_builtin_modules` argument. The module
        // list scrolls, so walk it to the last page first.
        ui.settings.qol.seamless_portals = true;
        ui.open_mod_manager();
        ui.mod_manager
            .activate(ModManagerWidgetId::FilterBuiltinModules);
        for _ in 0..BUILTIN_MODULE_COUNT {
            ui.mod_manager.activate(ModManagerWidgetId::ListScrollDown);
        }
        let draw = ui.render(1280, 720);
        assert!(
            ui.mod_manager.builtin_module_enabled(5),
            "the render-path mirror must reflect qol.seamless_portals"
        );
        assert!(ui
            .hit_regions
            .iter()
            .any(|region| region.id == toggle));
        assert!(draw.commands.iter().any(|cmd| matches!(
            cmd,
            crate::draw::UiCommand::Text { text, .. } if text == "Seamless Portals"
        )));

        // The row's Configure shortcut lands on the QoL tab, where every
        // other seamless opt-in lives.
        let open = WidgetId::ModManager(ModManagerWidgetId::BuiltinOpenSettings(5));
        assert_eq!(
            ui.activate(open, 0, 0, zero),
            vec![UiAction::OpenScreen(Screen::Settings(SettingsTab::Qol))]
        );
        assert_eq!(ui.screen, Screen::Settings(SettingsTab::Qol));
    }

    /// `AGENTS.md`: the default path is vanilla, with every invented helper
    /// behind an explicit opt-in. `ClientSettings::default()` and this
    /// page state must agree entry for entry — the host mirrors one onto
    /// the other, so any drift silently resurrects a non-vanilla default.
    #[test]
    fn default_ui_settings_are_pure_vanilla_opt_in() {
        let s = UiSettings::default();

        assert!(!s.qol_looking_at_hud, "the Jade-style HUD is opt-in");
        assert!(!s.inventory_drag_controls, "drag controls are opt-in");
        assert!(!s.qol_inventory_sort, "built-in sorting is opt-in");
        assert!(!s.zsh_command_bar, "the zsh command bar is opt-in");
        assert!(!s.video.dynamic_lights, "colored dynamic lights are opt-in");
        assert!(!s.video.comfort_exposure);
        assert!(!s.video.indirect_light_bounce);
        assert!(!s.video.directional_shadow_gameplay);
        assert!(!s.video.lazy_catchup_gameplay);
        assert!(!s.video.lazy_cave_meshing);
        assert!(!s.qol.compact_debug_hud.enabled);
        assert!(!s.shader_quick.shaders_enabled);
        assert!(!s.qol.smooth_zoom, "vanilla 1.21.1 has no zoom key");
        assert_eq!(s.qol.tool_warn_percent, 0);
        assert!(!s.qol.prevent_tool_break);
        assert!(!s.qol.retain_chat_on_reconnect);
        assert!(!s.qol.auto_reconnect);
        assert!(!s.qol.auto_replenish);
        assert!(!s.qol.quick_stack_nearby);
        assert!(!s.qol.food_saturation_preview);
        assert!(!s.qol.shulker_tooltip_peek);
        assert!(!s.qol.chat_scroll_lock);
        assert!(!s.qol.toast_notifications);
        assert!(!s.qol.recipe_overlay_enabled);
        assert!(
            !s.qol.seamless_portals,
            "see-through dimension gates are opt-in; vanilla hard-cuts"
        );
        assert!(!s.qol.show_subtitles);
        assert!(!s.qol.show_support_links);
        assert!(!s.plamo_auto_translation_pack);
        assert!(!s.visual.blocks_and_skins_3d);
        assert!(!s.visual.world_effects);
        assert!(s.visual.external_shader_pack_name.is_none());

        // Genuine vanilla 1.21.1 options keep their vanilla values.
        assert_eq!(s.fov_deg, 70);
        assert_eq!(s.mouse_sensitivity_pct, 100);
        assert_eq!(s.gamma_pct, 100);
        assert_eq!(s.gui_scale, 0);
        assert!(!s.fullscreen);
        assert!(!s.mouse_invert_y);
        assert_eq!(s.video.view_distance, 12);
        assert!(s.video.smooth_lighting);
        assert!(s.video.entity_shadows);
        assert!(s.video.enchantment_glint);
        assert!(s.video.vsync);
        assert_eq!(s.video.fps_cap, 0);
        assert_eq!(s.audio.master, 100);
        assert_eq!(s.audio.music, 100);
        assert_eq!(
            s.audio.max_volume_cap, 100,
            "the Megu limiter must ship off so vanilla gain is untouched"
        );
        assert!(!s.audio.directional_audio);

        // …and the three mod-overlapping built-ins stay inert while off.
        assert!(!s.builtin_looking_at_hud_active(false));
        assert!(!s.builtin_inventory_drag_controls_active(false));
        assert!(!s.builtin_inventory_sort_active(false));
    }

    #[test]
    fn seamless_toggles_round_trip_through_adjust_and_undo() {
        let mut ui = UiState::new();
        ui.navigate(Screen::Settings(SettingsTab::Qol));
        let cases = [
            (WidgetId::QolAutoReconnect, SettingKey::QolAutoReconnect),
            (WidgetId::QolAutoReplenish, SettingKey::QolAutoReplenish),
            (WidgetId::QolQuickStack, SettingKey::QolQuickStack),
            (WidgetId::QolFoodPreview, SettingKey::QolFoodPreview),
            (WidgetId::QolShulkerPeek, SettingKey::QolShulkerPeek),
            (WidgetId::QolChatScrollLock, SettingKey::QolChatScrollLock),
            (WidgetId::QolToasts, SettingKey::QolToastNotifications),
        ];
        for (widget, key) in cases {
            let acts = ui.adjust(widget, 1);
            assert_eq!(acts, vec![UiAction::SettingsChanged], "{widget:?}");
            assert!(ui.is_setting_dirty(key), "{key:?} should be dirty");
            assert_eq!(
                ui.revert_single_setting(key),
                vec![UiAction::SettingsChanged]
            );
            assert!(!ui.is_setting_dirty(key), "{key:?} revert restores");
        }
        assert_eq!(ui.settings.qol, QolSettings::default());
    }

    #[test]
    fn auto_reconnect_toggle_syncs_controller_gate() {
        let mut ui = UiState::new();
        ui.navigate(Screen::Settings(SettingsTab::Qol));
        ui.adjust(WidgetId::QolAutoReconnect, 1);
        assert!(ui.settings.qol.auto_reconnect);
        assert!(ui.auto_reconnect.enabled);
        ui.auto_reconnect
            .on_unexpected_disconnect("example.org", 25565, "timed out");
        assert!(ui.auto_reconnect.is_reconnecting());
        ui.adjust(WidgetId::QolAutoReconnect, -1);
        assert!(!ui.auto_reconnect.enabled);
        assert!(!ui.auto_reconnect.tick(60_000));
    }

    #[test]
    fn inventory_helpers_yield_to_mods_and_strict_fair_play() {
        let mut s = UiSettings::default();
        s.qol.auto_replenish = true;
        s.qol.quick_stack_nearby = true;
        s.qol.food_saturation_preview = true;
        // Opted-in, no mod, permissive server -> built-ins run.
        assert!(s.builtin_auto_replenish_active(false, false));
        assert!(s.builtin_quick_stack_active(false, false));
        assert!(s.builtin_food_preview_active(false));
        // A dedicated mod installed -> built-ins yield (zero conflicts).
        assert!(!s.builtin_auto_replenish_active(true, false));
        assert!(!s.builtin_quick_stack_active(true, false));
        assert!(!s.builtin_food_preview_active(true));
        // Strict fair-play server -> inventory automation yields.
        assert!(!s.builtin_auto_replenish_active(false, true));
        assert!(!s.builtin_quick_stack_active(false, true));
        // Food preview is display-only — safe even on strict servers.
        assert!(s.builtin_food_preview_active(false));
        // Default settings: nothing runs even on permissive servers.
        let d = UiSettings::default();
        assert!(!d.builtin_auto_replenish_active(false, false));
        assert!(!d.builtin_quick_stack_active(false, false));
        assert!(!d.builtin_food_preview_active(false));
    }

    #[test]
    fn push_toast_respects_the_toggle() {
        let mut ui = UiState::new();
        // Toasts are opt-in, so the test arms the feature it exercises.
        ui.settings.qol.toast_notifications = true;
        ui.push_toast(crate::qol_helpers::ToastKind::Info, "hi", "");
        assert_eq!(ui.toasts.len(), 1);
        ui.settings.qol.toast_notifications = false;
        ui.push_toast(crate::qol_helpers::ToastKind::Info, "nope", "");
        assert_eq!(ui.toasts.len(), 1);
    }

    #[test]
    fn chat_scroll_lock_toggle_resets_stale_offset() {
        let mut ui = UiState::new();
        ui.navigate(Screen::Settings(SettingsTab::Qol));
        // The lock is opt-in, so the test arms the feature it exercises.
        ui.settings.qol.chat_scroll_lock = true;
        ui.chat_scroll.scroll_by(4);
        ui.on_chat_message(1);
        assert_eq!(ui.chat_scroll.unread_while_scrolled, 1);
        ui.adjust(WidgetId::QolChatScrollLock, 1);
        assert!(!ui.settings.qol.chat_scroll_lock);
        assert!(!ui.chat_scroll.scrolled_up);
        assert_eq!(ui.chat_scroll.scroll_offset, 0);
        // With the lock off, new messages no longer count unread.
        ui.on_chat_message(1);
        assert_eq!(ui.chat_scroll.unread_while_scrolled, 0);
    }

    /// The live host hands the scroll lock the number of lines that arrived
    /// this frame: vanilla (lock off) moves nothing, opted in it anchors the
    /// view and counts every line.
    #[test]
    fn chat_scroll_lock_anchors_every_arriving_line_only_when_opted_in() {
        let mut ui = UiState::new();
        ui.chat_scroll.scroll_by(3);
        // Vanilla: the newest line always wins, so arrivals move nothing.
        ui.on_chat_message(4);
        assert_eq!(ui.chat_scroll.scroll_offset, 3);
        assert_eq!(ui.chat_scroll.unread_while_scrolled, 0);
        // Opted in: the reader keeps their place and the badge counts up.
        ui.settings.qol.chat_scroll_lock = true;
        ui.on_chat_message(4);
        assert_eq!(ui.chat_scroll.scroll_offset, 7);
        assert_eq!(ui.chat_scroll.unread_while_scrolled, 4);
    }

    /// The hunger/saturation preview is opt-in data: the untouched HUD carries
    /// none, so a vanilla hunger bar has nothing to draw over it.
    #[test]
    fn hud_food_saturation_preview_is_opt_in_only() {
        assert!(HudState::default().food_saturation_preview.is_none());
        assert!(HudState::demo().food_saturation_preview.is_none());
        let hud = HudState {
            food_saturation_preview: Some(FoodSaturationPreview {
                food_level: 17,
                saturation: 4.5,
            }),
            ..HudState::default()
        };
        let preview = hud.food_saturation_preview.expect("opted-in preview data");
        assert_eq!(preview.food_level, 17);
        assert!((preview.saturation - 4.5).abs() < 1e-6);
    }

    #[test]
    fn toast_toggle_off_clears_queue() {
        let mut ui = UiState::new();
        ui.navigate(Screen::Settings(SettingsTab::Qol));
        // Toasts are opt-in, so the test arms the feature it exercises.
        ui.settings.qol.toast_notifications = true;
        ui.push_toast(crate::qol_helpers::ToastKind::Info, "a", "");
        assert_eq!(ui.toasts.len(), 1);
        ui.adjust(WidgetId::QolToasts, 1);
        assert!(ui.toasts.is_empty());
    }

    #[test]
    fn ui_state_defaults_carry_seamless_qol() {
        let ui = UiState::new();
        assert!(ui.toasts.is_empty());
        assert!(!ui.keybinds.entries.is_empty());
        assert!(crate::qol_helpers::detect_keybind_conflicts(&ui.keybinds).is_empty());
        assert_eq!(
            ui.chat_scroll,
            crate::qol_helpers::ChatScrollLockState::default()
        );
        assert!(!ui.auto_reconnect.is_reconnecting());
    }

    /// Each named preset writes its own concrete bundle: the label and the
    /// sliders underneath can no longer disagree, and `High`/`Ultra` are
    /// no longer the same settings under two names.
    #[test]
    fn video_preset_apply_distinguishes_fast_balanced_high_and_ultra() {
        let mut v = VideoSettings::default();
        assert_eq!(v.preset, VideoPreset::Balanced);
        // A vanilla-fresh default is entirely vanilla-safe: every invented
        // effect is off even though the preset is `Balanced`.
        assert!(!v.comfort_exposure);
        assert!(!v.dynamic_lights);
        assert!(!v.indirect_light_bounce);
        assert!(v.matches_preset(VideoPreset::Balanced));

        v.apply_preset(VideoPreset::Fast);
        assert_eq!(v.preset, VideoPreset::Fast);
        assert_eq!(v.view_distance, 8);
        assert!(!v.smooth_lighting);
        assert_eq!(v.clouds, CloudSetting::Fast);
        assert!(!v.entity_shadows);
        assert_eq!(v.lod, LodMode::Off);
        assert!(v.matches_preset(VideoPreset::Fast));

        v.apply_preset(VideoPreset::Balanced);
        assert_eq!(v.view_distance, 12);
        assert!(v.smooth_lighting);
        assert_eq!(v.clouds, CloudSetting::Fancy);
        assert!(v.entity_shadows);
        assert_eq!(v.lod, LodMode::Off);

        v.apply_preset(VideoPreset::High);
        assert_eq!(v.preset, VideoPreset::High);
        assert_eq!(v.view_distance, 16);
        assert!(v.smooth_lighting);
        assert_eq!(v.clouds, CloudSetting::Fancy);
        assert!(v.entity_shadows);
        assert_eq!(v.lod, LodMode::Medium);

        v.apply_preset(VideoPreset::Ultra);
        assert_eq!(v.preset, VideoPreset::Ultra);
        assert_eq!(v.view_distance, 24);
        assert_eq!(v.lod, LodMode::Far);
        assert!(v.matches_preset(VideoPreset::Ultra));

        // The four bundles are pairwise distinct — applying one is always
        // visible, which is exactly what the old label-only cycle was not.
        let bundles = [
            VideoPreset::Fast,
            VideoPreset::Balanced,
            VideoPreset::High,
            VideoPreset::Ultra,
        ]
        .map(|p| p.bundle().expect("named presets own a bundle"));
        for i in 0..bundles.len() {
            for j in i + 1..bundles.len() {
                assert_ne!(bundles[i], bundles[j], "bundles {i}/{j} are identical");
            }
        }
        assert_eq!(VideoPreset::Custom.bundle(), None);

        // Opt-in extras survive a preset change: a bundle never quietly
        // turns an invented effect on.
        v.dynamic_lights = true;
        v.apply_preset(VideoPreset::Fast);
        assert!(v.dynamic_lights, "the bundle does not own the opt-in extras");
        assert!(!v.comfort_exposure && !v.indirect_light_bounce);

        // `Custom` only records that the player tuned something by hand.
        let before = v.clone();
        v.apply_preset(VideoPreset::Custom);
        assert_eq!(v.preset, VideoPreset::Custom);
        assert_eq!(v.view_distance, before.view_distance);
        assert_eq!(v.clouds, before.clouds);
        assert_eq!(v.lod, before.lod);
        assert!(!v.matches_preset(VideoPreset::High));

        // The `Preset` row cycles the four real bundles and applies each
        // one; it never selects `Custom`, which applies nothing.
        let mut ui = UiState::new();
        ui.settings_layout = SettingsLayoutMode::MeguTabbed;
        ui.screen = Screen::Settings(SettingsTab::Video);
        let mut cycled = Vec::new();
        for _ in 0..4 {
            let actions = ui.adjust(WidgetId::VideoPreset, 1);
            assert_eq!(actions, vec![UiAction::SettingsChanged]);
            let preset = ui.settings.video.preset;
            assert_ne!(preset, VideoPreset::Custom, "the row never selects Custom");
            assert!(
                ui.settings.video.matches_preset(preset),
                "{preset:?} must apply its own bundle"
            );
            cycled.push(preset);
        }
        assert_eq!(
            cycled,
            vec![
                VideoPreset::High,
                VideoPreset::Ultra,
                VideoPreset::Fast,
                VideoPreset::Balanced,
            ]
        );

        // The reverse direction walks the same ring, and `Custom` re-enters
        // it rather than becoming a dead stop.
        assert_eq!(VideoPreset::Fast.cycle_bundle(-1), VideoPreset::Ultra);
        assert_eq!(VideoPreset::Ultra.cycle_bundle(-1), VideoPreset::High);
        assert_eq!(VideoPreset::Custom.cycle_bundle(1), VideoPreset::Fast);
        assert_eq!(VideoPreset::Custom.cycle_bundle(-1), VideoPreset::Ultra);
        for preset in [
            VideoPreset::Fast,
            VideoPreset::Balanced,
            VideoPreset::High,
            VideoPreset::Ultra,
        ] {
            assert_eq!(
                preset.cycle_bundle(-1).cycle_bundle(1),
                preset,
                "{preset:?} ring is not closed"
            );
        }
    }

    /// The claim map's entrance: the host's keybind path opens it with the
    /// local language/scale and the player's chunk, and re-opening keeps
    /// the synced cells instead of resetting them.
    #[test]
    fn open_and_toggle_claims_ui_syncs_lang_scale_and_center() {
        let mut ui = UiState::new();
        // The binding ships live, so `KeyM` reaches the host's dispatch
        // without any first-run setup.
        assert_eq!(ui.keybind_binding(KEYBIND_MEGU_CLAIMS), "KeyM");
        assert_eq!(
            ui.settings.extra_keybinds.get(KEYBIND_MEGU_CLAIMS),
            Some(&KEYBIND_MEGU_CLAIMS_DEFAULT.to_owned())
        );

        ui.settings.language = LanguageSetting::Japanese;
        ui.settings.gui_scale = 2;
        // `true` = "opened": the host releases the mouse grab and requests
        // a `ClaimsWorld` sync on that edge.
        assert!(ui.toggle_claims_ui("minecraft:overworld", (12, -7)));
        let claims = ui.claims_ui.as_ref().expect("overlay opened");
        assert_eq!(claims.lang, UiLang::Ja);
        assert_eq!(claims.ui_scale, 2);
        assert_eq!(claims.dimension, "minecraft:overworld");
        assert_eq!(claims.center, (12, -7));
        assert_eq!(claims.cursor, (12, -7));

        // Sync one cell while the overlay is up — what the host does with a
        // `claims_sync` batch.
        ui.claims_ui
            .as_mut()
            .expect("overlay open")
            .apply_chunk_update(
                12,
                -7,
                Some(crate::claims_ui::ClaimChunkCell {
                    state: crate::claims_ui::ChunkClaimState::OwnedBySelf,
                    forceloaded: false,
                    sub_claim: None,
                }),
            );
        assert!(!ui.toggle_claims_ui("minecraft:overworld", (12, -7)));
        assert!(ui.claims_ui.is_none(), "the second toggle closes it");

        // Closing drops the overlay state: the next open is a fresh surface
        // the host re-syncs, never a stale snapshot.
        assert!(ui.toggle_claims_ui("minecraft:overworld", (13, -7)));
        let claims = ui.claims_ui.as_ref().expect("overlay reopened");
        assert_eq!(claims.center, (13, -7));
        assert_eq!(
            claims.state_at(12, -7),
            crate::claims_ui::ChunkClaimState::Unclaimed,
            "a closed overlay keeps no claim data"
        );

        // Re-syncing the *open* overlay (`open_claims_ui` is also the
        // Refresh seam) keeps its cells and only recenters.
        ui.claims_ui
            .as_mut()
            .expect("overlay open")
            .apply_chunk_update(
                12,
                -7,
                Some(crate::claims_ui::ClaimChunkCell {
                    state: crate::claims_ui::ChunkClaimState::OwnedBySelf,
                    forceloaded: false,
                    sub_claim: None,
                }),
            );
        ui.open_claims_ui("minecraft:overworld", (14, -7));
        let claims = ui.claims_ui.as_ref().expect("overlay open");
        assert_eq!(claims.center, (14, -7));
        assert_eq!(
            claims.state_at(12, -7),
            crate::claims_ui::ChunkClaimState::OwnedBySelf
        );
        assert_eq!(claims.claims_used, 1, "re-syncing is not a snapshot reset");

        // A dimension change drops the previous dimension's cells.
        ui.open_claims_ui("minecraft:the_nether", (14, -7));
        let claims = ui.claims_ui.as_ref().expect("overlay open");
        assert_eq!(claims.dimension, "minecraft:the_nether");
        assert_eq!(
            claims.state_at(12, -7),
            crate::claims_ui::ChunkClaimState::Unclaimed
        );

        // `Reset All` restores the shipped default rather than unbinding it.
        assert!(ui.rebind_key(KEYBIND_MEGU_CLAIMS, "KeyN"));
        assert_eq!(ui.keybind_binding(KEYBIND_MEGU_CLAIMS), "KeyN");
        ui.reset_all_keybinds();
        assert_eq!(ui.keybind_binding(KEYBIND_MEGU_CLAIMS), "KeyM");
    }
}

#[cfg(test)]
mod chat_session_tests {
    use super::*;

    fn session_with_history() -> ChatSession {
        let mut s = ChatSession::default();
        for msg in ["first", "second", "third"] {
            s.set_text(msg.to_string());
            assert_eq!(s.submit().as_deref(), Some(msg));
        }
        s
    }

    #[test]
    fn chat_history_up_down_preserves_unsent_draft() {
        let mut s = session_with_history();
        // Type an unsent draft, then recall: Up must save it.
        s.set_text("unsent draft".to_string());
        s.history_up();
        assert_eq!(s.text(), "third");
        s.history_up();
        assert_eq!(s.text(), "second");
        s.history_up();
        assert_eq!(s.text(), "first");
        // At the oldest entry further Ups stay put (vanilla clamps).
        s.history_up();
        assert_eq!(s.text(), "first");
        // Down walks forward and past the newest entry restores the draft.
        s.history_down();
        assert_eq!(s.text(), "second");
        s.history_down();
        assert_eq!(s.text(), "third");
        s.history_down();
        assert_eq!(s.text(), "unsent draft");
        assert_eq!(s.history_pos(), None);
        // Submitting pushes onto the ring and clears the buffer.
        s.set_text("fourth".to_string());
        assert_eq!(s.submit().as_deref(), Some("fourth"));
        assert_eq!(s.text(), "");
        s.history_up();
        assert_eq!(s.text(), "fourth");
    }

    #[test]
    fn chat_history_dedupes_consecutive_submits() {
        let mut s = ChatSession::default();
        s.set_text("same".to_string());
        assert_eq!(s.submit().as_deref(), Some("same"));
        s.set_text("same".to_string());
        assert_eq!(s.submit().as_deref(), Some("same"));
        assert_eq!(s.history().len(), 1);
    }

    #[test]
    fn chat_tab_completes_common_prefix_then_cycles() {
        let players = vec!["PlayerOne".to_string(), "Pluto".to_string()];
        let mut s = ChatSession::default();
        s.set_text("tell pl".to_string());
        // First Tab extends to the shared prefix "Pl" (case-corrected).
        let t = s.tab(true, &players, &[]).expect("completion");
        assert_eq!(t, "tell Pl");
        // Next Tabs cycle the sorted candidates.
        assert_eq!(
            s.tab(true, &players, &[]).as_deref(),
            Some("tell PlayerOne")
        );
        assert_eq!(s.tab(true, &players, &[]).as_deref(), Some("tell Pluto"));
        // Wraps forward…
        assert_eq!(
            s.tab(true, &players, &[]).as_deref(),
            Some("tell PlayerOne")
        );
        // …and backward.
        assert_eq!(s.tab(false, &players, &[]).as_deref(), Some("tell Pluto"));
        // An edit breaks the cycle: typing re-prefixes and re-extends.
        s.insert_str("x");
        assert_eq!(s.tab(true, &players, &[]), None);
    }

    #[test]
    fn chat_tab_cycles_slash_commands() {
        let mut s = ChatSession::default();
        s.set_text("/h".to_string());
        let mut seen = Vec::new();
        for _ in 0..8 {
            if let Some(t) = s.tab(true, &[], &[]) {
                seen.push(t);
            } else {
                break;
            }
        }
        assert!(seen.iter().any(|t| t.starts_with("/help")), "{seen:?}");
        // All completions stay commands (start with '/').
        assert!(seen.iter().all(|t| t.starts_with('/')));
    }

    #[test]
    fn chat_suggestion_window_caps_at_ten_rows_and_scrolls() {
        // 12 players sharing prefix "p" → 12 candidates > 10-row window.
        let players: Vec<String> = (0..12).map(|i| format!("p{i:02}")).collect();
        let mut s = ChatSession::default();
        s.set_text("p".to_string());
        // First Tab completes common prefix "p" is already the whole
        // token... candidates share only "p" → common == token → cycle.
        let _ = s.tab(true, &players, &[]);
        assert_eq!(s.suggestions().len(), 12);
        // Cycle far enough to force the window to scroll.
        for _ in 0..11 {
            let _ = s.tab(true, &players, &[]);
        }
        let (start, end) = s.suggestion_rows();
        assert!(end - start <= CHAT_SUGGESTION_MAX_ROWS);
        let sel = s.selected_suggestion().unwrap();
        assert!(
            sel >= start && sel < end,
            "selected {sel} outside {start}..{end}"
        );
        // Window never exceeds the vanilla 10-row cap.
        assert!(end - start <= 10);
    }

    #[test]
    fn chat_log_entries_carry_trust_badges() {
        let mut s = ChatSession::default();
        s.push_chat_line("<a> hi", ChatTrustBadge::Secure);
        s.push_chat_line("<b> edited", ChatTrustBadge::Modified);
        s.push_chat_line("<c> raw", ChatTrustBadge::NotSecure);
        s.push_chat_line("Joined the game", ChatTrustBadge::System);
        let log: Vec<(String, ChatTrustBadge)> = s
            .chat_log()
            .iter()
            .map(|e| (e.text.clone(), e.badge))
            .collect();
        assert_eq!(log.len(), 4);
        assert_eq!(log[0].1, ChatTrustBadge::Secure);
        assert_eq!(log[3].1.label(), "System");
        assert_eq!(ChatTrustBadge::NotSecure.label(), "NotSecure");
        assert_eq!(ChatTrustBadge::Modified.label(), "Modified");
        // Cap enforced.
        for i in 0..CHAT_SESSION_LOG_CAP + 10 {
            s.push_chat_line(format!("line {i}"), ChatTrustBadge::System);
        }
        assert_eq!(s.chat_log().len(), CHAT_SESSION_LOG_CAP);
        assert_eq!(
            s.chat_log().back().unwrap().text,
            format!("line {}", CHAT_SESSION_LOG_CAP + 9)
        );
    }

    #[test]
    fn chat_session_via_ui_state_field_exists() {
        let ui = UiState::new();
        assert!(ui.chat_session.text().is_empty());
    }

    #[test]
    fn menu_blur_state_reports_screen_and_option() {
        let mut ui = UiState::new();
        // The in-game HUD never blurs; the raw 0..=10 option rides along.
        assert_eq!(
            ui.menu_blur_state(),
            (false, MENU_BLUR_BLURRINESS_DEFAULT)
        );
        ui.settings.video.menu_background_blurriness = 7;
        assert_eq!(ui.menu_blur_state(), (false, 7));
        // Any non-HUD screen counts as a menu screen, vanilla-style.
        ui.navigate(Screen::Settings(SettingsTab::Video));
        assert_eq!(ui.menu_blur_state(), (true, 7));
        ui.navigate(Screen::Pause);
        assert_eq!(ui.menu_blur_state(), (true, 7));
        // A modal over the HUD still counts as a menu screen.
        ui.navigate(Screen::InGameHud);
        ui.modal = Some(UiModal::ConfirmResetDefaults);
        assert_eq!(ui.menu_blur_state(), (true, 7));
        ui.modal = None;
        assert_eq!(ui.menu_blur_state(), (false, 7));
    }

    #[test]
    fn settings_layout_defaults_to_the_vanilla_options_grid() {
        let mut ui = UiState::new();
        assert_eq!(
            ui.settings_layout_mode(),
            SettingsLayoutMode::VanillaOptionsGrid
        );
        // Every Settings entry point lands on the grid root, even after
        // the session left Megu's extras screen open.
        ui.navigate(Screen::Settings(SettingsTab::Video));
        assert_eq!(
            ui.settings_layout_mode(),
            SettingsLayoutMode::VanillaOptionsGrid
        );
        let rect = UiRect::new(0, 0, 100, 20);
        ui.activate(WidgetId::SettingsMeguSettings, 0, 0, rect);
        assert_eq!(
            ui.settings_layout_mode(),
            SettingsLayoutMode::MeguTabbed
        );
        ui.navigate(Screen::Title);
        ui.navigate(Screen::Settings(SettingsTab::Video));
        assert_eq!(
            ui.settings_layout_mode(),
            SettingsLayoutMode::VanillaOptionsGrid
        );
    }

    #[test]
    fn vanilla_grid_entries_open_vanilla_sub_screens_and_done_returns() {
        let mut ui = UiState::new();
        ui.navigate(Screen::Settings(SettingsTab::Video));
        let rect = UiRect::new(0, 0, 100, 20);
        // A grid entry opens that category's vanilla sub-screen.
        ui.activate(
            WidgetId::OptionsGridTab(SettingsTab::Audio),
            0,
            0,
            rect,
        );
        assert_eq!(
            ui.settings_layout_mode(),
            SettingsLayoutMode::VanillaSubScreen
        );
        assert_eq!(ui.screen, Screen::Settings(SettingsTab::Audio));
        // `Done` on a vanilla sub-screen returns to the grid and keeps
        // Settings open; `Done` on the grid leaves Settings.
        ui.navigate(Screen::Title);
        ui.navigate(Screen::Settings(SettingsTab::Audio));
        ui.activate(
            WidgetId::OptionsGridTab(SettingsTab::Audio),
            0,
            0,
            rect,
        );
        assert_eq!(ui.activate(WidgetId::SettingsDone, 0, 0, rect), Vec::new());
        assert_eq!(
            ui.settings_layout_mode(),
            SettingsLayoutMode::VanillaOptionsGrid
        );
        assert!(matches!(ui.screen, Screen::Settings(_)));
        assert_eq!(
            ui.activate(WidgetId::SettingsDone, 0, 0, rect),
            vec![UiAction::Back]
        );
        assert_eq!(ui.screen, Screen::Title);
    }

    #[test]
    fn megu_settings_toggle_round_trips_through_the_grid() {
        let mut ui = UiState::new();
        ui.navigate(Screen::Settings(SettingsTab::Video));
        let rect = UiRect::new(0, 0, 100, 20);
        // The grid's one Megu entry opens the tabbed extras screen.
        ui.activate(WidgetId::SettingsMeguSettings, 0, 0, rect);
        assert_eq!(
            ui.settings_layout_mode(),
            SettingsLayoutMode::MeguTabbed
        );
        // Escape and the footer toggle both return to the grid without
        // leaving Settings.
        ui.activate(WidgetId::SettingsLayoutToggle, 0, 0, rect);
        assert_eq!(
            ui.settings_layout_mode(),
            SettingsLayoutMode::VanillaOptionsGrid
        );
        ui.activate(WidgetId::SettingsMeguSettings, 0, 0, rect);
        assert_eq!(
            ui.handle_input(UiInputEvent::KeyPressed(UiKey::Escape)),
            Vec::new()
        );
        assert_eq!(
            ui.settings_layout_mode(),
            SettingsLayoutMode::VanillaOptionsGrid
        );
        assert!(matches!(ui.screen, Screen::Settings(_)));
        // A second Escape leaves Settings.
        assert_eq!(
            ui.handle_input(UiInputEvent::KeyPressed(UiKey::Escape)),
            vec![UiAction::Back]
        );
        assert_eq!(ui.screen, Screen::Title);
    }

    #[test]
    fn only_the_vanilla_categories_own_a_sub_screen() {
        let mut ui = UiState::new();
        for tab in [
            SettingsTab::Video,
            SettingsTab::Audio,
            SettingsTab::Controls,
            SettingsTab::Language,
            SettingsTab::SkinCustomization,
            SettingsTab::Online,
            SettingsTab::ChatSettings,
            SettingsTab::AccessibilitySettings,
            SettingsTab::Telemetry,
        ] {
            assert!(ui.has_vanilla_sub_screen(tab), "{tab:?} has one");
            // The page mapping round-trips to the tab it paints.
            assert_eq!(VanillaPage::of(tab).map(VanillaPage::tab), Some(tab));
        }
        // Megu's own pages never route to a vanilla sub-screen: a stale
        // grid id opens the tabbed extras screen instead, so the painted
        // surface and its scroll bounds always agree.
        let rect = UiRect::new(0, 0, 100, 20);
        for tab in [
            SettingsTab::Shaders,
            SettingsTab::Qol,
            SettingsTab::FairPlay,
        ] {
            assert!(!ui.has_vanilla_sub_screen(tab), "{tab:?} has none");
            ui.navigate(Screen::Title);
            ui.navigate(Screen::Settings(tab));
            ui.activate(WidgetId::OptionsGridTab(tab), 0, 0, rect);
            assert_eq!(
                ui.settings_layout_mode(),
                SettingsLayoutMode::MeguTabbed,
                "{tab:?} must keep the tab strip"
            );
            assert_eq!(ui.screen, Screen::Settings(tab));
        }
        // The four vanilla categories still open their sub-screen.
        ui.navigate(Screen::Title);
        ui.navigate(Screen::Settings(SettingsTab::Video));
        ui.activate(
            WidgetId::OptionsGridTab(SettingsTab::Video),
            0,
            0,
            rect,
        );
        assert_eq!(
            ui.settings_layout_mode(),
            SettingsLayoutMode::VanillaSubScreen
        );
    }

    #[test]
    fn vanilla_options_grid_sliders_drive_fov_and_menu_blur() {
        let mut ui = UiState::new();
        ui.navigate(Screen::Settings(SettingsTab::Video));
        ui.settings.fov_deg = 70;
        ui.settings.video.menu_background_blurriness = 5;
        let rect = UiRect::new(0, 0, 100, 20);
        // Slider clicks map x onto the vanilla tracks: FOV 30..=110,
        // menu blur 0..=10.
        ui.activate(WidgetId::OptionsFov, 50, 0, rect);
        assert_eq!(ui.settings.fov_deg, 70);
        ui.activate(WidgetId::OptionsFov, 0, 0, rect);
        assert_eq!(ui.settings.fov_deg, 30);
        ui.activate(WidgetId::OptionsFov, 100, 0, rect);
        assert_eq!(ui.settings.fov_deg, 110);
        ui.activate(WidgetId::VideoMenuBlur, 50, 0, rect);
        assert_eq!(ui.settings.video.menu_background_blurriness, 5);
        ui.activate(WidgetId::VideoMenuBlur, 100, 0, rect);
        assert_eq!(ui.settings.video.menu_background_blurriness, 10);
        assert_eq!(ui.settings.video.preset, VideoPreset::Custom);
        // Arrow-key adjust steps one degree / one blur stop, clamped.
        ui.adjust(WidgetId::OptionsFov, 1);
        assert_eq!(ui.settings.fov_deg, 110);
        ui.adjust(WidgetId::OptionsFov, -1);
        assert_eq!(ui.settings.fov_deg, 109);
        ui.adjust(WidgetId::VideoMenuBlur, -1);
        assert_eq!(ui.settings.video.menu_background_blurriness, 9);
        // Both edits undo through the shared settings history.
        assert!(!ui.settings_tx.undo_stack.is_empty());
        while !ui.settings_tx.undo_stack.is_empty() {
            ui.undo_settings();
        }
        assert_eq!(ui.settings.fov_deg, 70);
        assert_eq!(ui.settings.video.menu_background_blurriness, 5);
    }
}

#[cfg(test)]
mod sign_editor_escape_tests {
    use super::*;
    use crate::sign_and_chat::SignEditorState;

    fn hud_with_sign() -> UiState {
        let mut ui = UiState::new();
        ui.navigate(Screen::InGameHud);
        ui.sign_editor = Some(SignEditorState::new(
            (1, 2, 3),
            true,
            [
                "line one".to_string(),
                "line two".to_string(),
                "line three".to_string(),
                "line four".to_string(),
            ],
        ));
        ui
    }

    #[test]
    fn sign_editor_escape_commits_like_done() {
        // Vanilla `AbstractSignEditScreen.onClose`/`removed` sends
        // `ServerboundSignUpdatePacket` on EVERY exit — Escape must emit
        // the same [`UiAction::CloseSignEditor`] the `[Done]` widget does,
        // not navigate to Pause underneath the editor.
        let mut ui = hud_with_sign();
        let actions = ui.handle_input(UiInputEvent::KeyPressed(UiKey::Escape));
        assert_eq!(actions, vec![UiAction::CloseSignEditor]);
        // The editor stays open until the host applies the action
        // (window.rs `finish_sign_editor` sends the packet then closes).
        assert!(ui.sign_editor.is_some());
        assert_eq!(ui.screen, Screen::InGameHud);
    }

    #[test]
    fn sign_editor_gamepad_east_and_start_also_commit() {
        for btn in [GamepadButton::East, GamepadButton::Start] {
            let mut ui = hud_with_sign();
            let actions = ui.handle_input(UiInputEvent::GamepadPressed(btn));
            assert_eq!(actions, vec![UiAction::CloseSignEditor], "{btn:?}");
        }
    }

    #[test]
    fn escape_without_sign_editor_still_opens_pause() {
        let mut ui = UiState::new();
        ui.navigate(Screen::InGameHud);
        let actions = ui.handle_input(UiInputEvent::KeyPressed(UiKey::Escape));
        assert_eq!(actions, vec![UiAction::OpenScreen(Screen::Pause)]);
        assert_eq!(ui.screen, Screen::Pause);
    }
}

#[cfg(test)]
mod keybind_registry_tests {
    use super::*;

    fn jetpack() -> crate::qol_helpers::ModKeybindDescriptor {
        crate::qol_helpers::ModKeybindDescriptor {
            mod_id: "zzzmod".to_string(),
            translation_key: "key.zzzmod.toggle_jetpack".to_string(),
            category_key: "key.categories.zzzmod".to_string(),
            default_key: "KeyG".to_string(),
            context: crate::qol_helpers::KeybindContext::InGame,
        }
    }

    #[test]
    fn registering_mod_keybinds_makes_them_visible_rebindable_and_resettable() {
        let mut ui = UiState::new();
        assert_eq!(ui.keybind_binding("key.forward"), "KeyW");
        ui.register_mod_keybinds(&[jetpack()]);

        // The row is listed under the mod's own category, exactly once.
        let categories = ui.keybind_categories();
        let group = categories
            .iter()
            .find(|category| category.category == "key.categories.zzzmod")
            .expect("mod category listed");
        assert_eq!(group.rows.len(), 1);
        assert_eq!(group.rows[0].id, "key.zzzmod.toggle_jetpack");
        assert_eq!(group.rows[0].key, "KeyG");
        assert_eq!(group.rows[0].default_key, "KeyG");
        assert!(!group.rows[0].conflicted);

        // Rebinding writes the extra map and the row together.
        assert!(ui.rebind_key("key.zzzmod.toggle_jetpack", "KeyJ"));
        assert_eq!(
            ui.settings
                .extra_keybinds
                .get("key.zzzmod.toggle_jetpack")
                .map(String::as_str),
            Some("KeyJ")
        );
        assert_eq!(ui.keybind_binding("key.zzzmod.toggle_jetpack"), "KeyJ");

        // Escape-on-capture unbinds rather than restoring.
        assert!(ui.unbind_key("key.zzzmod.toggle_jetpack"));
        assert_eq!(
            ui.keybind_binding("key.zzzmod.toggle_jetpack"),
            crate::qol_helpers::UNBOUND_BINDING
        );

        // Reset restores the mod default; Reset All restores everything.
        assert!(ui.reset_keybind("key.zzzmod.toggle_jetpack"));
        assert_eq!(ui.keybind_binding("key.zzzmod.toggle_jetpack"), "KeyG");
        assert!(ui.rebind_key("key.zzzmod.toggle_jetpack", "KeyJ"));
        ui.reset_all_keybinds();
        assert_eq!(ui.keybind_binding("key.zzzmod.toggle_jetpack"), "KeyG");
        // The mod row leaves the extra map; Megu's own default stays.
        assert!(!ui
            .settings
            .extra_keybinds
            .contains_key("key.zzzmod.toggle_jetpack"));
        assert_eq!(ui.keybind_binding(KEYBIND_MEGU_CLAIMS), "KeyM");
        // Unknown ids are rejected instead of inventing a row.
        assert!(!ui.rebind_key("key.nobody.nothing", "KeyP"));
    }

    #[test]
    fn legacy_binds_mirror_into_the_settings_slot() {
        let mut ui = UiState::new();
        assert!(ui.rebind_key("key.forward", "KeyI"));
        assert_eq!(ui.settings.keys.forward, "KeyI");
        assert_eq!(ui.keybind_binding("key.forward"), "KeyI");
        // A later host sync keeps the row and the settings slot in step.
        ui.sync_keybind_rows();
        let index = ui
            .keybinds
            .index_of_id("key.forward")
            .expect("forward row");
        assert_eq!(ui.keybinds.entries[index].key, "KeyI");
        assert!(ui.reset_keybind("key.forward"));
        assert_eq!(ui.settings.keys.forward, "KeyW");
    }

    #[test]
    fn escape_while_capturing_unbinds_then_closes_the_list() {
        let mut ui = UiState::new();
        ui.screen = Screen::Settings(SettingsTab::Controls);
        ui.keybinds_view = KeyBindsView::Binds;
        ui.capturing_keybind_id = Some("key.jump".to_string());
        let actions = ui.handle_input(UiInputEvent::KeyPressed(UiKey::Escape));
        assert!(
            matches!(actions.as_slice(), [UiAction::SettingsChanged]),
            "{actions:?}"
        );
        assert_eq!(ui.capturing_keybind_id, None);
        assert_eq!(ui.settings.keys.jump, "Unbound");
        assert_eq!(ui.keybind_binding("key.jump"), "Unbound");

        // The next Escape closes the list back to the Controls overview.
        let actions = ui.handle_input(UiInputEvent::KeyPressed(UiKey::Escape));
        assert!(actions.is_empty(), "{actions:?}");
        assert_eq!(ui.keybinds_view, KeyBindsView::Overview);
        assert_eq!(ui.screen, Screen::Settings(SettingsTab::Controls));
    }

    #[test]
    fn key_bind_rows_share_one_index_space_with_the_painter() {
        let mut ui = UiState::new();
        ui.register_mod_keybinds(&[jetpack()]);
        let order = ui.keybind_row_order();
        assert_eq!(
            order.last().map(String::as_str),
            Some("key.zzzmod.toggle_jetpack")
        );
        for (index, id) in order.iter().enumerate() {
            assert_eq!(ui.keybind_id_at(index).as_deref(), Some(id.as_str()));
        }
        // One line per category header plus one per row.
        let lines = ui.keybind_list_lines();
        let rows = order.len() as i32;
        let categories = ui.keybind_categories().len() as i32;
        assert_eq!(lines, rows + categories);
    }
}

#[cfg(test)]
mod vanilla_option_settings_tests {
    use super::*;

    #[test]
    fn attack_indicator_decodes_steps_and_selects_one_gauge() {
        // `ffx` ids: OFF=0, CROSSHAIR=1 (vanilla `fgs.<init>` default),
        // HOTBAR=2.
        assert_eq!(AttackIndicator::from_id(0), AttackIndicator::Off);
        assert_eq!(AttackIndicator::from_id(1), AttackIndicator::Crosshair);
        assert_eq!(AttackIndicator::from_id(2), AttackIndicator::Hotbar);
        // Out-of-range ids fail closed to the vanilla default.
        assert_eq!(AttackIndicator::from_id(9), AttackIndicator::Crosshair);
        assert_eq!(AttackIndicator::default(), AttackIndicator::Crosshair);

        // Exactly one mode owns each gauge, and OFF owns neither.
        assert!(!AttackIndicator::Off.draws_crosshair_plate());
        assert!(!AttackIndicator::Off.draws_hotbar_gauge());
        assert!(AttackIndicator::Crosshair.draws_crosshair_plate());
        assert!(!AttackIndicator::Crosshair.draws_hotbar_gauge());
        assert!(AttackIndicator::Hotbar.draws_hotbar_gauge());
        assert!(!AttackIndicator::Hotbar.draws_crosshair_plate());

        // `CycleButton` wrap: Crosshair -> Hotbar -> Off -> Crosshair.
        let mut kind = AttackIndicator::Crosshair;
        let mut seen = Vec::new();
        for _ in 0..4 {
            kind = kind.step(1);
            seen.push(kind);
        }
        assert_eq!(
            seen,
            vec![
                AttackIndicator::Hotbar,
                AttackIndicator::Off,
                AttackIndicator::Crosshair,
                AttackIndicator::Hotbar
            ]
        );
        assert_eq!(AttackIndicator::Off.step(-1), AttackIndicator::Hotbar);
    }

    #[test]
    fn ten_sound_buses_persist_and_scale_independently() {
        // `avq` ordinal order is the wire/category-table order.
        let expected: Vec<usize> = (0..10).collect();
        assert_eq!(
            SoundBus::ALL.iter().map(|b| b.id()).collect::<Vec<_>>(),
            expected
        );

        let mut audio = AudioSettings::default();
        // Vanilla ships every bus at 100 % — master and music included.
        for bus in SoundBus::ALL {
            assert_eq!(audio.bus_percent(bus), 100, "{bus:?}");
        }
        assert!(!audio.directional_audio, "vanilla defaults directionalAudio off");

        // Each slider moves only its own bus and its own gain slot.
        for bus in SoundBus::ALL {
            let mut one = AudioSettings::default();
            one.set_bus_percent(bus, 0);
            let (master, categories) = one.category_gains();
            let id = bus.id();
            if bus == SoundBus::Master {
                assert_eq!(master, 0.0);
                for other in SoundBus::ALL.into_iter().filter(|b| *b != SoundBus::Master) {
                    assert_eq!(
                        categories[other.id()],
                        AudioSettings::default().category_gains().1[other.id()],
                        "{other:?} must not follow master"
                    );
                }
            } else {
                assert_eq!(master, AudioSettings::default().category_gains().0);
                assert_eq!(categories[id], 0.0, "{bus:?}");
                for other in SoundBus::ALL.into_iter().filter(|b| *b != bus && *b != SoundBus::Master)
                {
                    assert_eq!(
                        categories[other.id()],
                        AudioSettings::default().category_gains().1[other.id()],
                        "{other:?} must not follow {bus:?}"
                    );
                }
            }
        }

        // out-of-range writes clamp instead of wrapping.
        audio.set_bus_percent(SoundBus::Voice, 250);
        assert_eq!(audio.voice, 100);
    }

    #[test]
    fn vanilla_step_helpers_clamp_and_reject_no_ops() {
        let mut int = 12;
        assert!(vanilla_int_step(&mut int, 1, 5, 32));
        assert_eq!(int, 13);
        int = 32;
        assert!(!vanilla_int_step(&mut int, 1, 5, 32));
        assert_eq!(int, 32);

        let mut frac = 0.5;
        assert!(vanilla_f64_step(&mut frac, 1, 0.5, 5.0, 0.25));
        assert_eq!(frac, 0.75);
        frac = 5.0;
        assert!(!vanilla_f64_step(&mut frac, 1, 0.5, 5.0, 0.25));
        assert_eq!(frac, 5.0);

        let mut kind = 2;
        assert!(vanilla_enum_step(&mut kind, 1, 2));
        assert_eq!(kind, 0, "enum cycles wrap");
    }

    #[test]
    fn chat_delay_drain_is_fail_open_without_a_host_clock() {
        let mut session = ChatSession::default();
        session.push_chat_line("<a> one", ChatTrustBadge::Secure);
        session.push_chat_line("<b> two", ChatTrustBadge::Secure);
        // No host clock and no delay: both entries are released.
        assert_eq!(session.released_chat_entries(0.0), 2);
        assert_eq!(session.released_chat_entries(2.0), 2);

        // With a clock, a 1 s (20 tick) delay holds the queued burst.
        let mut session = ChatSession::default();
        session.advance_display_clock(1);
        session.push_chat_line("<a> one", ChatTrustBadge::Secure);
        session.push_chat_line("<b> two", ChatTrustBadge::Secure);
        assert_eq!(session.released_chat_entries(1.0), 0);
        session.advance_display_clock(20);
        assert_eq!(session.released_chat_entries(1.0), 2);
    }

    #[test]
    fn options_txt_persists_and_restores_lang_locale() {
        let settings = UiSettings {
            locale: BuiltinLocale::JaJp,
            language: LanguageSetting::Japanese,
            ..UiSettings::default()
        };
        let merged = settings.merge_options_txt("fov:0.0\n");
        assert!(merged.contains("lang:ja_jp"), "{merged}");

        let mut restored = UiSettings::default();
        assert!(restored.apply_options_txt(&merged));
        assert_eq!(restored.locale, BuiltinLocale::JaJp);
        assert_eq!(restored.language, LanguageSetting::Japanese);
    }

    #[test]
    fn singleplayer_edit_and_delete_require_selection_and_confirmation() {
        let mut ui = UiState {
            screen: Screen::Singleplayer,
            ..UiState::default()
        };
        ui.singleplayer.worlds = vec!["Alpha".into(), "Beta".into()];
        ui.render(1280, 720);

        // First click selects Alpha; second click launches it.
        let r0 = ui
            .hit_regions
            .iter()
            .find(|r| r.id == WidgetId::SingleplayerWorld(0))
            .unwrap()
            .rect;
        let acts = ui.handle_input(UiInputEvent::Click {
            x: r0.x + 2,
            y: r0.y + 2,
        });
        assert!(acts.is_empty());
        assert_eq!(ui.singleplayer.selected, Some(0));

        // Edit World flow -> RenameWorld action.
        let edit_r = ui
            .hit_regions
            .iter()
            .find(|r| r.id == WidgetId::SingleplayerEdit)
            .unwrap()
            .rect;
        ui.handle_input(UiInputEvent::Click {
            x: edit_r.x + 2,
            y: edit_r.y + 2,
        });
        assert_eq!(
            ui.singleplayer.sub_view,
            SingleplayerSubView::EditWorld(0)
        );
        ui.singleplayer.edit_name_text = "Alpha Renamed".into();
        ui.render(1280, 720);
        let save_r = ui
            .hit_regions
            .iter()
            .find(|r| r.id == WidgetId::SingleplayerEditSave)
            .unwrap()
            .rect;
        let acts = ui.handle_input(UiInputEvent::Click {
            x: save_r.x + 2,
            y: save_r.y + 2,
        });
        assert_eq!(
            acts,
            vec![UiAction::RenameWorld {
                old_name: "Alpha".into(),
                new_name: "Alpha Renamed".into(),
            }]
        );
        assert_eq!(ui.singleplayer.sub_view, SingleplayerSubView::List);

        // Delete World flow requires confirmation before emitting DeleteWorld.
        ui.render(1280, 720);
        let del_r = ui
            .hit_regions
            .iter()
            .find(|r| r.id == WidgetId::SingleplayerDelete)
            .unwrap()
            .rect;
        let acts = ui.handle_input(UiInputEvent::Click {
            x: del_r.x + 2,
            y: del_r.y + 2,
        });
        assert!(acts.is_empty());
        assert_eq!(
            ui.singleplayer.sub_view,
            SingleplayerSubView::ConfirmDeleteWorld(0)
        );
        ui.render(1280, 720);
        let confirm_r = ui
            .hit_regions
            .iter()
            .find(|r| r.id == WidgetId::SingleplayerDeleteConfirm)
            .unwrap()
            .rect;
        let acts = ui.handle_input(UiInputEvent::Click {
            x: confirm_r.x + 2,
            y: confirm_r.y + 2,
        });
        assert_eq!(
            acts,
            vec![UiAction::DeleteWorld {
                name: "Alpha Renamed".into()
            }]
        );
        assert_eq!(ui.singleplayer.sub_view, SingleplayerSubView::List);
    }

    #[test]
    fn multiplayer_direct_connect_edit_and_delete_flows() {
        let mut ui = UiState {
            screen: Screen::Multiplayer,
            ..UiState::default()
        };
        ui.multiplayer.servers = vec![MultiplayerServerEntry {
            name: "Local".into(),
            address: "127.0.0.1".into(),
            port: 25565,
        }];
        ui.multiplayer.selected = Some(0);
        ui.render(1280, 720);

        // Direct Connect dialog -> JoinServer.
        let dc_r = ui
            .hit_regions
            .iter()
            .find(|r| r.id == WidgetId::MultiplayerDirectConnect)
            .unwrap()
            .rect;
        ui.handle_input(UiInputEvent::Click {
            x: dc_r.x + 2,
            y: dc_r.y + 2,
        });
        assert_eq!(ui.multiplayer.sub_view, MultiplayerSubView::DirectConnect);
        ui.multiplayer.address_text = "play.example.org:25570".into();
        ui.render(1280, 720);
        let join_r = ui
            .hit_regions
            .iter()
            .find(|r| r.id == WidgetId::MultiplayerDirectJoin)
            .unwrap()
            .rect;
        let acts = ui.handle_input(UiInputEvent::Click {
            x: join_r.x + 2,
            y: join_r.y + 2,
        });
        assert_eq!(
            acts,
            vec![UiAction::JoinServer {
                address: "play.example.org".into(),
                port: 25570,
            }]
        );
        assert_eq!(ui.multiplayer.sub_view, MultiplayerSubView::List);

        // Edit Server dialog -> EditServer.
        ui.render(1280, 720);
        let edit_r = ui
            .hit_regions
            .iter()
            .find(|r| r.id == WidgetId::MultiplayerEdit)
            .unwrap()
            .rect;
        ui.handle_input(UiInputEvent::Click {
            x: edit_r.x + 2,
            y: edit_r.y + 2,
        });
        assert_eq!(ui.multiplayer.sub_view, MultiplayerSubView::EditServer(0));
        ui.multiplayer.edit_name_text = "SMP".into();
        ui.multiplayer.edit_address_text = "smp.example.org:25566".into();
        ui.render(1280, 720);
        let save_r = ui
            .hit_regions
            .iter()
            .find(|r| r.id == WidgetId::MultiplayerEditSave)
            .unwrap()
            .rect;
        let acts = ui.handle_input(UiInputEvent::Click {
            x: save_r.x + 2,
            y: save_r.y + 2,
        });
        assert_eq!(
            acts,
            vec![UiAction::EditServer {
                index: 0,
                name: "SMP".into(),
                address: "smp.example.org".into(),
                port: 25566,
            }]
        );

        // Delete Server confirmation -> DeleteServer.
        ui.render(1280, 720);
        let del_r = ui
            .hit_regions
            .iter()
            .find(|r| r.id == WidgetId::MultiplayerDelete)
            .unwrap()
            .rect;
        let acts = ui.handle_input(UiInputEvent::Click {
            x: del_r.x + 2,
            y: del_r.y + 2,
        });
        assert!(acts.is_empty());
        assert_eq!(
            ui.multiplayer.sub_view,
            MultiplayerSubView::ConfirmDeleteServer(0)
        );
        ui.render(1280, 720);
        let confirm_r = ui
            .hit_regions
            .iter()
            .find(|r| r.id == WidgetId::MultiplayerDeleteConfirm)
            .unwrap()
            .rect;
        let acts = ui.handle_input(UiInputEvent::Click {
            x: confirm_r.x + 2,
            y: confirm_r.y + 2,
        });
        assert_eq!(acts, vec![UiAction::DeleteServer { index: 0 }]);
    }

    #[test]
    fn technical_block_screens_open_edit_and_commit() {
        let mut ui = UiState::default();
        ui.open_command_block(CommandBlockState {
            block_pos: [1, 64, -2],
            command: "/say hi".into(),
            ..CommandBlockState::default()
        });
        assert_eq!(ui.screen, Screen::CommandBlock);
        ui.render(1280, 720);
        let done_r = ui
            .hit_regions
            .iter()
            .find(|r| r.id == WidgetId::CommandBlockDone)
            .unwrap()
            .rect;
        let acts = ui.handle_input(UiInputEvent::Click {
            x: done_r.x + 2,
            y: done_r.y + 2,
        });
        assert!(matches!(acts.first(), Some(UiAction::SaveCommandBlock(_))));

        ui.open_structure_block(StructureBlockState {
            block_pos: [4, 70, 8],
            name: "minecraft:house".into(),
            ..StructureBlockState::default()
        });
        assert_eq!(ui.screen, Screen::StructureBlock);
        ui.render(1280, 720);
        let detect_r = ui
            .hit_regions
            .iter()
            .find(|r| r.id == WidgetId::StructureBlockDetect)
            .unwrap()
            .rect;
        let acts = ui.handle_input(UiInputEvent::Click {
            x: detect_r.x + 2,
            y: detect_r.y + 2,
        });
        assert!(matches!(
            acts.first(),
            Some(UiAction::SaveStructureBlock {
                action: StructureBlockAction::DetectSize,
                ..
            })
        ));

        ui.open_jigsaw_block(JigsawBlockState {
            block_pos: [10, 80, 12],
            levels: 3,
            ..JigsawBlockState::default()
        });
        assert_eq!(ui.screen, Screen::JigsawBlock);
        ui.render(1280, 720);
        let gen_r = ui
            .hit_regions
            .iter()
            .find(|r| r.id == WidgetId::JigsawGenerate)
            .unwrap()
            .rect;
        let acts = ui.handle_input(UiInputEvent::Click {
            x: gen_r.x + 2,
            y: gen_r.y + 2,
        });
        assert!(matches!(
            acts.first(),
            Some(UiAction::GenerateJigsaw {
                block_pos: [10, 80, 12],
                levels: 3,
                keep_jigsaws: true,
            })
        ));
    }

    #[test]
    fn advancements_screen_switches_tabs_and_selects_nodes() {
        let mut ui = UiState::default();
        ui.advancements.sync(
            vec![
                AdvancementNode {
                    key: "minecraft:story/root".into(),
                    parent_id: None,
                    tab: AdvancementTab::Story,
                    title: "Minecraft".into(),
                    description: "Root".into(),
                    frame: AdvancementFrame::Task,
                    hidden: false,
                    x: 0.0,
                    y: 0.0,
                    done: 1,
                    criteria_total: 1,
                },
                AdvancementNode {
                    key: "minecraft:nether/root".into(),
                    parent_id: None,
                    tab: AdvancementTab::Nether,
                    title: "Nether".into(),
                    description: "Bring summer clothes".into(),
                    frame: AdvancementFrame::Task,
                    hidden: false,
                    x: 0.0,
                    y: 0.0,
                    done: 0,
                    criteria_total: 1,
                },
            ],
            Some(AdvancementTab::Story),
        );
        ui.open_advancements();
        assert_eq!(ui.screen, Screen::Advancements);
        ui.render(1280, 720);
        let nether_tab = ui
            .hit_regions
            .iter()
            .find(|r| r.id == WidgetId::AdvancementTab(AdvancementTab::Nether))
            .unwrap()
            .rect;
        let _ = ui.handle_input(UiInputEvent::Click {
            x: nether_tab.x + 2,
            y: nether_tab.y + 2,
        });
        assert_eq!(ui.advancements.active_tab, AdvancementTab::Nether);
        assert_eq!(ui.advancements.tab_progress(AdvancementTab::Story), (1, 1));
        assert_eq!(ui.advancements.tab_progress(AdvancementTab::Nether), (0, 1));
    }
}

#[cfg(test)]
mod resource_packs_screen_state_tests {
    use super::*;

    #[test]
    fn opening_the_resource_packs_screen_navigates_and_escape_returns() {
        let mut ui = UiState::new();
        ui.navigate(Screen::Settings(SettingsTab::Video));
        let actions = ui.open_resource_packs();
        assert_eq!(actions, vec![UiAction::OpenScreen(Screen::ResourcePacks)]);
        assert_eq!(ui.screen, Screen::ResourcePacks);
        assert_eq!(ui.resource_packs.ui_scale, ui.ui_scale);
        // Vanilla `PackSelectionScreen` Escape: back one screen, pack stack
        // untouched.
        assert_eq!(
            ui.handle_input(UiInputEvent::KeyPressed(UiKey::Escape)),
            vec![UiAction::Back]
        );
        assert_eq!(ui.screen, Screen::Settings(SettingsTab::Video));
        assert!(!ui.resource_packs.dirty);
    }

    #[test]
    fn applying_the_resource_pack_stack_reports_the_host_action() {
        let mut ui = UiState::new();
        ui.navigate(Screen::Settings(SettingsTab::Video));
        ui.open_resource_packs();
        ui.resource_packs =
            crate::resource_packs_screen::ResourcePacksState::new(
                vec![crate::resource_packs_screen::ResourcePackEntry::new(
                    "file/alpha.zip",
                    "Alpha",
                    "Bright cartoon look",
                )],
                vec![
                    crate::resource_packs_screen::ResourcePackEntry::vanilla_builtin(),
                ],
            );
        assert!(ui.resource_packs.select_pack("file/alpha.zip"));
        assert!(ui.resource_packs.dirty);
        let selection = ui.resource_packs.selected_ids();
        let actions = ui.dispatch_resource_packs_action(
            crate::resource_packs_screen::ResourcePacksAction::ApplyAndClose(selection),
        );
        assert_eq!(
            actions,
            vec![
                UiAction::ApplyResourcePacks(vec![
                    "vanilla".to_owned(),
                    "file/alpha.zip".to_owned()
                ]),
                UiAction::Back,
            ]
        );
        assert!(!ui.resource_packs.dirty);
        assert_eq!(ui.screen, Screen::Settings(SettingsTab::Video));
    }

    #[test]
    fn the_open_pack_folder_action_reaches_the_host() {
        let mut ui = UiState::new();
        let actions = ui.dispatch_resource_packs_action(
            crate::resource_packs_screen::ResourcePacksAction::OpenPackFolder,
        );
        assert_eq!(actions, vec![UiAction::OpenResourcePackFolder]);
    }
}
