// SPDX-License-Identifier: LGPL-3.0-or-later
//! Screens, settings tabs, and the vanilla page table they route to.

use super::language::{tr, UiLang};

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
            Self::Telemetry => tr(
                lang,
                "Telemetry Data Collection",
                "テレメトリーデータの収集",
            ),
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
    /// Vanilla 1.21.1 `SelectWorldScreen`: the saved-world list plus its
    /// two-row `Play Selected World` / `Create New World` / `Edit` /
    /// `Delete` / `Re-Create` / `Cancel` footer — reached from the Title
    /// `Singleplayer` button; the host fills [`UiState::singleplayer`] from
    /// `<gameDir>/saves/`.
    Singleplayer,
    /// Vanilla 1.21.1 `CreateWorldScreen`: the world-name, game-mode,
    /// difficulty, seed and world-type form on its own surface, with
    /// `Create New World` / `Cancel` in the footer. Reached from
    /// [`Screen::Singleplayer`]'s `Create New World` (and `Re-Create`)
    /// buttons; `Cancel`/Escape return to the world list.
    CreateWorld,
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
    /// Vanilla 1.21.1 `StatsScreen` — `General` / `Items` / `Mobs` tabs over the
    /// server's `award_stats` counters, driven by [`UiState::statistics`].
    Statistics,
    /// Vanilla 1.21.1 `ShareToLanScreen` — opened from Pause menu's `Open to LAN`.
    ShareToLan,
    /// Vanilla 1.21.1 `CreditsAndAttributionScreen` — opened from Options grid cell 9.
    CreditsAndAttribution,
}
