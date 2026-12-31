// SPDX-License-Identifier: LGPL-3.0-or-later
//! The [`UiState`] surface: fields, defaults, and i18n plumbing.

use super::chat_session::ChatSession;
use super::hud::{HudState, ModSyncEntry, ModSyncPromptState, StartupTimeline};
use super::screens::{
    AdvancementsState, AvailableLocale, CommandBlockState, DisconnectedScreenState,
    FriendsScreenState, JigsawBlockState, MenuScrollState, MultiplayerScreenState,
    SingleplayerState, StatisticsState, StructureBlockState,
};
use super::settings_session::{SettingsTransaction, UiSettings};
use super::settings_visual::{
    KEYBIND_MEGU_CLAIMS, KEYBIND_MEGU_CLAIMS_DEFAULT, KEYBIND_VOICE_MUTE,
    KEYBIND_VOICE_MUTE_DEFAULT, KEYBIND_VOICE_PTT, KEYBIND_VOICE_PTT_DEFAULT,
};
use super::tabs::{KeyBindsView, Screen, SettingsLayoutMode};
use super::widget::{HitRegion, UiModal, WidgetId};
use megu_core::crash_report::CrashContext;
use megu_core::i18n::I18nCatalog;
use std::collections::HashMap;

/// Host cursor shape requested by the active UI widget under the pointer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UiCursorShape {
    #[default]
    Default,
    IBeam,
}

/// Sound event triggered by a UI widget interaction (Vanilla `AbstractWidget.playDownSound`).
#[derive(Clone, Debug, PartialEq)]
pub struct UiSoundEffect {
    pub event: &'static str,
    pub pitch: f32,
    pub volume: f32,
}

/// Observable side effects emitted by [`UiState`] during input handling.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UiSideEffects {
    /// Sounds triggered during the current input step (e.g. `minecraft:ui.button.click`).
    pub sounds: Vec<UiSoundEffect>,
    /// Pointer cursor shape requested by the hovered/active widget.
    pub cursor_shape: UiCursorShape,
    /// Accessibility narration messages emitted during the current input step.
    pub narration: Vec<String>,
    /// Whether the currently focused `EditBox` has an active select-all highlight (`Ctrl+A`).
    pub text_selection_all: bool,
}

/// The whole client UI state machine.
#[derive(Clone, Debug)]
pub struct UiState {
    /// Observable side effects (sounds, cursor shape, narration, EditBox selection).
    pub side_effects: UiSideEffects,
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
    /// Widget that owns the pointer while a drag is in flight.
    ///
    /// Vanilla captures a slider on `mouseClicked` and keeps feeding it
    /// `mouseDragged` until `mouseReleased`, so a drag that leaves the track
    /// keeps adjusting (and stops the instant the button comes up). A press on
    /// a `layout` slider track sets this; `UiInputEvent::MouseMove` re-applies
    /// the same value mapping the click used, and
    /// [`pointer_up`](Self::pointer_up) clears it.
    pub pointer_capture: Option<WidgetId>,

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
    pub(super) last_mouse: Option<(i32, i32)>,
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
    /// The [`Screen::Statistics`] `StatsScreen` rows and active tab.
    pub statistics: StatisticsState,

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

    pub(super) invite_counter: u64,
    pub(super) fps_field_focused: bool,
    pub(super) fps_field_text: String,
    pub(super) fps_field_error: bool,
    pub(super) join_field_focused: bool,
    /// Physical-pixel viewport of the last [`render`](Self::render), used
    /// to forward pointer input into the embedded screens.
    pub(super) render_w: u32,
    pub(super) render_h: u32,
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
            side_effects: UiSideEffects::default(),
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
            pointer_capture: None,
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
            statistics: StatisticsState::default(),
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

// Geometry constants shared with `crate::layout::metrics` (single owner):
// scroll bounds and painter clip rects read the exact same numbers.
pub(super) use crate::layout::{
    OPT_FOOTER_H, OPT_H as OPT_ROW_H, OPT_HEADER_H, OPT_LANG_FOOTER_H, OPT_LANG_ROW_H,
    OPT_ROW_INSET, OPT_ROW_PITCH, OPT_SUB_LIST_TOP as OPT_SUB_FIRST_ROW_Y,
};
/// Gutter between the tab strip and the options viewport.
pub(super) const OPT_STRIP_GAP: i32 = 4;
/// A status/hint row paints one bitmap-font line this many px below its
/// row top (the `r.y + 6` the tab builders pass to `ctx.text`).
pub(super) const OPT_ROW_LINE_DY: i32 = 6;
/// Bitmap-font line height the menus paint at scale 1.
pub(super) const OPT_LINE_H: i32 = 8;
/// Top edge of row `0` above any scroll: strip, one button row, the gutter,
/// then `OptionsList`'s own inset.
pub(super) const OPT_FIRST_ROW_Y: i32 = OPT_HEADER_H + OPT_ROW_H + OPT_STRIP_GAP + OPT_ROW_INSET;

/// Unscrolled bottom edge of options row `index` painted `h` px tall.
pub(super) fn opt_row_bottom(index: i32, h: i32) -> i32 {
    OPT_FIRST_ROW_Y + index * OPT_ROW_PITCH + h
}

/// Unscrolled bottom edge of vanilla sub-screen row `index`.
pub(super) fn opt_sub_row_bottom(index: i32, h: i32) -> i32 {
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
