// SPDX-License-Identifier: LGPL-3.0-or-later
//! Widget ids, hit regions, modals, and the layout constants they share.

use super::screens::{AdvancementTab, StatisticsTab};
use super::tabs::SettingsTab;
use crate::draw::UiRect;
use crate::vanilla_options::VanillaOpt;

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
    /// `selectWorld.search` — the `SelectWorldScreen` list filter box.
    SingleplayerSearchField,
    /// `selectWorld.select` — play the highlighted world (vanilla's
    /// `Play Selected World`).
    SingleplayerPlay,
    /// `selectWorld.create` on `SelectWorldScreen`: opens the separate
    /// [`Screen::CreateWorld`]. The same id on that screen creates and
    /// launches the world.
    SingleplayerCreate,
    /// `selectWorld.create` on `SelectWorldScreen` when nothing is
    /// highlighted — the `Create New World` footer button.
    SingleplayerOpenCreate,
    /// `selectWorld.recreate` — reopen [`Screen::CreateWorld`] pre-filled
    /// from the highlighted world.
    SingleplayerRecreate,
    SingleplayerNameField,
    SingleplayerSeedField,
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
    /// `selectServer.refresh` — re-runs the host's server/presence scan.
    MultiplayerRefresh,
    MultiplayerBack,
    /// A friend-hosted world row in the list's friend/LAN group; `0`
    /// indexes `multiplayer.friend_worlds`. Click = 1-click E2EE join.
    MultiplayerFriendWorld(usize),
    /// A LAN-discovered world row; `0` indexes `multiplayer.lan_worlds`.
    MultiplayerLanWorld(usize),
    /// Friend/LAN group pager.
    MultiplayerFriendLanUp,
    MultiplayerFriendLanDown,
    /// Shortcut into `Screen::Friends` — the header band's `Friends...` chip.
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
    // Statistics screen (`StatsScreen`)
    /// One footer tab button of `StatsScreen` (`stat.generalButton`,
    /// `stat.itemsButton`, `stat.mobsButton`).
    StatisticsTab(StatisticsTab),
    /// `StatsScreen`'s footer `Done` button.
    StatisticsDone,
    /// Row pager of the statistics list; the wheel and `StatisticsListUp` /
    /// `StatisticsListDown` both move `StatisticsState::scroll`.
    StatisticsListUp,
    StatisticsListDown,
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
    /// Interactive 6px Vanilla `AbstractSelectionList` scrollbar in Options screens.
    SettingsScrollbar,
    /// Vanilla `OptionsScreen` grid cell 9: `Credits & Attribution...`.
    OptionsCreditsAndAttribution,
    /// Vanilla `ShareToLanScreen` controls.
    ShareToLanGameMode,
    ShareToLanCommands,
    ShareToLanStart,
    ShareToLanCancel,
    /// Vanilla `CreditsAndAttributionScreen` Done footer button.
    CreditsDone,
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
                | Self::SingleplayerSearchField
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
pub(super) const FPS_FIELD_MAX_LEN: usize = 4;
/// Largest accepted join field text — a `MEGU-XXXX-XXXX` invite code or
/// a `megu-friend:megu-id:<58>:<8>:<26>` guest link (≈115 chars + slack).
pub(super) const JOIN_FIELD_MAX_LEN: usize = 128;
/// Largest accepted add-friend display-name text.
pub(super) const FRIEND_NAME_FIELD_MAX_LEN: usize = 32;
/// Largest accepted add-friend `megu-id:` text (8 + 58 + slack).
pub(super) const FRIEND_ID_FIELD_MAX_LEN: usize = 80;
/// Largest accepted saved-relay `host:port` text.
pub(super) const RELAY_FIELD_MAX_LEN: usize = 260;
/// Largest accepted world-name field text on [`Screen::CreateWorld`].
pub(super) const WORLD_NAME_FIELD_MAX_LEN: usize = 64;
/// Largest accepted seed field text on [`Screen::CreateWorld`].
pub(super) const WORLD_SEED_FIELD_MAX_LEN: usize = 64;
/// Largest accepted `selectWorld.search` filter text.
pub(super) const WORLD_SEARCH_FIELD_MAX_LEN: usize = 48;
/// Vanilla cycle-button / edit-box height on `CreateWorldScreen`.
pub const CREATE_ROW_H: i32 = 20;
/// `CreateWorldScreen` header band: the title strip plus its 2-px
/// `header_separator` rule.
pub const CREATE_HEADER_H: i32 = 24;
/// `CreateWorldScreen` footer band: the 2-px `footer_separator` and the single
/// 20-px button row vanilla anchors under it.
pub const CREATE_FOOTER_H: i32 = 33;
/// Height of the `CreateWorldScreen` form column: World Name / Game Mode /
/// Difficulty / Seed / World Type, then the World tab's generator, structure
/// toggle, bonus-chest toggle and Allow Commands toggle — one full-width row
/// each, because a half-column cell cannot hold those captions in either
/// language.
///
/// `crate::layout` paints exactly this box and
/// [`UiState::active_menu_scroll_limit`] clamps the wheel against it, so the
/// painted form and the scroll range read one number.
pub const CREATE_BLOCK_H: i32 = 208;
/// Gap between the create form and the footer band it clears.
pub const CREATE_FOOTER_GAP: i32 = 4;
/// Smallest y the create form may rise to.
pub const CREATE_TOP_MIN: i32 = 36;

/// Top edge of [`Screen::CreateWorld`]'s centered form column, before the
/// wheel's scroll offset: the column centers in the band between the header
/// strip and the footer band and never rises above [`CREATE_TOP_MIN`].
pub fn create_form_top(logical_h: i32) -> i32 {
    let band = logical_h - CREATE_FOOTER_H - CREATE_HEADER_H - CREATE_FOOTER_GAP;
    (CREATE_HEADER_H + (band - CREATE_BLOCK_H) / 2).max(CREATE_TOP_MIN)
}

/// Crash report preview cap: 4 KiB of already-redacted markdown.
pub const CRASH_PREVIEW_MAX_BYTES: usize = 4096;
