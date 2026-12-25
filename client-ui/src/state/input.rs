// SPDX-License-Identifier: LGPL-3.0-or-later
//! Device-agnostic input events and the actions they produce.

use super::hud::ModSyncEntry;
use super::screens::{
    CommandBlockState, FriendShareMode, JigsawBlockState, JigsawField, StructureBlockAction,
    StructureBlockState,
};
use super::tabs::Screen;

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

/// Every editable single-line text field the UI state machine owns, named
/// once.
///
/// Vanilla has one `EditBox` implementation behind every field, so
/// `Ctrl`/`Cmd`+`A`/`C`/`X`/`V` work in all of them. Megu's fields are separate
/// flags on [`UiState`](crate::state::UiState), and the host used to keep its
/// own hand-maintained list of "which surface has the caret" — a list that
/// drifted, leaving `Ctrl+C`/`Ctrl+V` dead in the Friends fields (including the
/// `megu-id:` paste target) and in both multiplayer edit fields. This enum is
/// the single owner: [`UiState::focused_text_field`](crate::state::UiState::focused_text_field)
/// resolves the focused flags to one id, and every clipboard chord reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextFieldId {
    /// Custom FPS cap on the Video tab.
    FpsCap,
    /// Guest join-code / `megu-friend:` link field.
    JoinCode,
    /// Singleplayer new-world name.
    WorldName,
    /// Singleplayer new-world seed.
    WorldSeed,
    /// Singleplayer `Edit World` name.
    WorldEditName,
    /// Multiplayer direct-connect address.
    ServerAddress,
    /// Multiplayer `Edit Server` name.
    ServerEditName,
    /// Multiplayer `Edit Server` address.
    ServerEditAddress,
    /// Friends `Add Friend` display name.
    FriendName,
    /// Friends `Add Friend` `megu-id:` field.
    FriendId,
    /// Friends relay (`host:port`) field.
    RelayAddress,
    /// Command block editor command input.
    CommandBlockCommand,
    /// Structure block editor name.
    StructureBlockName,
    /// Structure block editor seed.
    StructureBlockSeed,
    /// Jigsaw block editor field.
    Jigsaw(JigsawField),
}

/// One device-agnostic input event.
///
/// `Click` is the button *press*; its matching release is
/// [`UiState::pointer_up`](crate::state::UiState::pointer_up) rather than a
/// fifth variant, because every embedded sub-screen
/// ([`crate::claims_ui`], [`crate::mod_manager`], ...) matches this enum
/// exhaustively and none of them owns a draggable track — a release is a
/// state-machine concern, not a per-screen one.
#[derive(Clone, Debug, PartialEq)]
pub enum UiInputEvent {
    /// Mouse moved (updates hover highlight; drags a captured slider).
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
