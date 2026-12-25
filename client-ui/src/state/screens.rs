// SPDX-License-Identifier: LGPL-3.0-or-later
//! Per-screen working state (singleplayer, multiplayer, friends, advancements).

use super::language::{tr, UiLang};
use megu_core::i18n::ALL_BUILTIN_LOCALES;

/// The [`Screen::Singleplayer`] world select flow and the
/// [`Screen::CreateWorld`] form it opens.
///
/// The host fills `worlds` from `<gameDir>/saves/` (sorted
/// deterministically) each time the screen opens; the fields are pure
/// UI-side text the host reads back through [`UiAction::PlayWorld`].
#[derive(Clone, Debug)]
pub struct SingleplayerState {
    /// Discovered world folder names, sorted deterministically.
    pub worlds: Vec<String>,
    /// `selectWorld.search` filter text; blank shows every world.
    pub search_text: String,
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
    pub(super) name_focused: bool,
    pub(super) seed_focused: bool,
    pub(super) edit_name_focused: bool,
    pub(super) search_focused: bool,
}

/// Active sub-surface on [`Screen::Singleplayer`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SingleplayerSubView {
    /// The vanilla `WorldSelectionList` plus its two-row footer.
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
    /// `true` while the `selectWorld.search` box owns typing.
    pub fn search_field_active(&self) -> bool {
        self.search_focused
    }

    /// `true` when `name` survives the vanilla `selectWorld.search` filter —
    /// an empty query matches every world, and matching folds case so
    /// `alpha` finds `Alpha`.
    pub fn matches_search(&self, name: &str) -> bool {
        let needle = self.search_text.trim().to_lowercase();
        needle.is_empty() || name.to_lowercase().contains(needle.as_str())
    }

    /// Rows the filtered `WorldSelectionList` shows — the pager keys and the
    /// painter read this one count.
    pub fn visible_world_count(&self) -> usize {
        self.worlds
            .iter()
            .filter(|name| self.matches_search(name.as_str()))
            .count()
    }

    /// The Create New World form is the whole surface of
    /// [`Screen::CreateWorld`]. This predicate keeps the form's scroll
    /// plumbing explicit and leaves room for a collapsed panel without
    /// changing callers.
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
            search_text: String::new(),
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
            search_focused: false,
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
    /// Highlighted row — the `Join Server` footer button's target.
    pub selected: Option<usize>,
    /// Editable direct-connect `host[:port]` text.
    pub address_text: String,
    /// First visible row in `servers` when the list overflows the panel.
    pub scroll: usize,
    /// First visible row across `friend_worlds` + `lan_worlds` in the
    /// friend/LAN group when it overflows.
    pub friend_lan_scroll: usize,
    /// Active sub-view (`List`, `DirectConnect`, `AddServer`,
    /// `EditServer`, or `ConfirmDeleteServer`).
    pub sub_view: MultiplayerSubView,
    /// Editable server display name while the Add/Edit Server form is open.
    pub edit_name_text: String,
    /// Editable `host[:port]` while the Add/Edit Server form is open.
    pub edit_address_text: String,
    /// Last inline status/error line (invalid input, store failure) —
    /// rendered as a banner so joins never fail silently.
    pub status: Option<String>,
    pub(super) address_focused: bool,
    pub(super) edit_name_focused: bool,
    pub(super) edit_address_focused: bool,
}

/// Active sub-surface on [`Screen::Multiplayer`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MultiplayerSubView {
    /// The vanilla `JoinMultiplayerScreen` list plus its two-row footer.
    #[default]
    List,
    /// Vanilla `DirectJoinServerScreen` modal.
    DirectConnect,
    /// Vanilla `AddServerScreen`: name/address for a brand-new row.
    AddServer,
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

    /// `true` while the Edit/Add Server name field owns typing.
    pub fn edit_name_field_active(&self) -> bool {
        self.edit_name_focused
    }

    /// `true` while the Edit/Add Server address field owns typing.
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
    pub(super) command_focused: bool,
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
    pub(super) name_focused: bool,
    pub(super) seed_focused: bool,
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
    pub(super) focused_field: Option<JigsawField>,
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

    /// Vanilla `advancements.<category>.root.title` key the window header
    /// reads. The shipped language table turns it into
    /// `Minecraft`/`Nether`/`The End`/`Adventure`/`Husbandry` in `en_us` and
    /// `Minecraft`/`ネザー`/`ジ・エンド`/`冒険`/`農業` in `ja_jp`, so no tab
    /// name is transcribed here.
    pub const fn title_key(self) -> &'static str {
        match self {
            Self::Story => "advancements.story.root.title",
            Self::Nether => "advancements.nether.root.title",
            Self::TheEnd => "advancements.end.root.title",
            Self::Adventure => "advancements.adventure.root.title",
            Self::Husbandry => "advancements.husbandry.root.title",
        }
    }

    /// `en_us` value of [`title_key`](Self::title_key), used only when no
    /// language table is loaded (headless layout, pre-asset boot).
    pub const fn default_title(self) -> &'static str {
        match self {
            Self::Story => "Minecraft",
            Self::Nether => "Nether",
            Self::TheEnd => "The End",
            Self::Adventure => "Adventure",
            Self::Husbandry => "Husbandry",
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
    /// Icon item resource id from the display's `icon` slot
    /// (`minecraft:grass_block`); painted through `UiCommand::ItemIcon` the
    /// way vanilla's `AdvancementWidget.draw` blits `DisplayInfo.getIcon()`.
    /// `None` when the wire slot is empty.
    pub icon_item_id: Option<String>,
    /// Background texture resource location from the display flags' `0x01`
    /// bit (`minecraft:textures/gui/advancements/backgrounds/stone.png`).
    /// Only the five tab roots carry one.
    pub background: Option<String>,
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

/// Vanilla 1.21.1 `StatsScreen` tabs — `stat.generalButton`,
/// `stat.itemsButton`, `stat.mobsButton`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum StatisticsTab {
    /// `Stats.CUSTOM` counters (`stat.minecraft.<path>`).
    #[default]
    General,
    /// Block and item counters (`mined`, `crafted`, `used`, `broken`,
    /// `picked_up`, `dropped`).
    Items,
    /// Entity counters (`killed`, `killed_by`).
    Mobs,
}

impl StatisticsTab {
    /// All three tabs in vanilla button order.
    pub const ALL: [Self; 3] = [Self::General, Self::Items, Self::Mobs];

    /// Vanilla footer-button translation key.
    pub const fn button_key(self) -> &'static str {
        match self {
            Self::General => "stat.generalButton",
            Self::Items => "stat.itemsButton",
            Self::Mobs => "stat.mobsButton",
        }
    }

    /// `en_us` caption of [`button_key`](Self::button_key), used only when no
    /// language table is loaded.
    pub const fn default_label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Items => "Items",
            Self::Mobs => "Mobs",
        }
    }

    /// Tab that lists `stat_type` rows, from the `minecraft:stat_type`
    /// registry name the wire category id resolves to. `None` for an unknown
    /// (modded) stat type, which the caller reports instead of filing the row
    /// under an invented tab.
    pub fn from_stat_type(stat_type: &str) -> Option<Self> {
        let path = stat_type.strip_prefix("minecraft:").unwrap_or(stat_type);
        match path {
            "custom" => Some(Self::General),
            "mined" | "crafted" | "used" | "broken" | "picked_up" | "dropped" => Some(Self::Items),
            "killed" | "killed_by" => Some(Self::Mobs),
            _ => None,
        }
    }
}

/// One row of the [`Screen::Statistics`] list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatisticRow {
    /// Vanilla `stat_type.minecraft.<path>` key describing the counter
    /// (`Times Mined`); empty for `custom` rows, whose label is the subject.
    pub stat_type_key: String,
    /// Translation key of the row label — `stat.minecraft.deaths` for a
    /// custom stat, `block.minecraft.dirt` / `item.minecraft.diamond` for an
    /// item counter, `entity.minecraft.zombie` for a mob counter.
    pub label_key: String,
    /// Registry-derived `en_us` label, used when the active language table has
    /// no entry for `label_key`.
    pub label: String,
    /// Vanilla tab that lists the row.
    pub tab: StatisticsTab,
    /// Counter value.
    pub value: i64,
}

/// Vanilla 1.21.1 `StatsScreen` geometry. The screen is vanilla
/// `HeaderAndFooterLayout(33, 58)` over a full-width 14-px-row list, with the
/// tab buttons and the `Done` button in the footer.
pub const STATS_HEADER_H: i32 = 33;
pub const STATS_FOOTER_H: i32 = 58;
pub const STATS_ROW_H: i32 = 14;
pub const STATS_TAB_W: i32 = 120;
pub const STATS_DONE_W: i32 = 200;
/// Scrollbar gutter `AbstractSelectionList` reserves on the right edge.
pub const STATS_SCROLLBAR_W: i32 = 6;

/// State backing [`Screen::Statistics`] (`StatsScreen`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatisticsState {
    /// Active vanilla tab.
    pub tab: StatisticsTab,
    /// Every synced row across the three tabs, sorted by label.
    pub entries: Vec<StatisticRow>,
    /// First visible row of the active tab.
    pub scroll: i32,
}

impl StatisticsState {
    /// Replace the synced rows. The active tab is kept while it still has
    /// rows, so a stats refresh does not yank the player to another tab.
    pub fn sync(&mut self, mut entries: Vec<StatisticRow>) {
        entries.sort_by(|a, b| {
            (a.tab as u8, a.label.to_lowercase(), a.stat_type_key.as_str()).cmp(&(
                b.tab as u8,
                b.label.to_lowercase(),
                b.stat_type_key.as_str(),
            ))
        });
        if self.entries == entries {
            // A refresh that changed nothing keeps the player's tab and scroll.
            return;
        }
        self.entries = entries;
        self.scroll = 0;
        if self.tab_rows(self.tab).is_empty() {
            self.tab = StatisticsTab::ALL
                .into_iter()
                .find(|tab| !self.tab_rows(*tab).is_empty())
                .unwrap_or_default();
        }
    }

    /// Rows of `tab`, in list order.
    pub fn tab_rows(&self, tab: StatisticsTab) -> Vec<&StatisticRow> {
        self.entries.iter().filter(|row| row.tab == tab).collect()
    }

    /// Switch tabs, resetting the scroll like vanilla's `setActiveList`.
    pub fn set_tab(&mut self, tab: StatisticsTab) {
        if self.tab != tab {
            self.tab = tab;
            self.scroll = 0;
        }
    }

    /// Scroll the active tab's list by `delta` rows, clamped to `limit`.
    pub fn scroll_by(&mut self, delta: i32, limit: i32) {
        self.scroll = (self.scroll + delta).clamp(0, limit.max(0));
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
    pub(super) name_focused: bool,
    pub(super) id_focused: bool,
    pub(super) relay_focused: bool,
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
pub(super) const SERVER_ADDRESS_FIELD_MAX_LEN: usize = 260;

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
