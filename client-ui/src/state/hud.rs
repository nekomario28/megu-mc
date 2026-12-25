// SPDX-License-Identifier: LGPL-3.0-or-later
//! HUD, scoreboard, title, overlay, and startup-timeline state.


/// Neutral public name for the core compact telemetry overlay configuration.
pub type CompactDebugHudConfig = megu_core::sys_metrics::MiniHudConfig;
/// Neutral public name for the core compact telemetry overlay frame data.
pub type CompactDebugHudData = megu_core::sys_metrics::MiniHudData;
/// Neutral public name for the core compact telemetry overlay anchor.
pub type CompactDebugHudAnchor = megu_core::sys_metrics::MiniHudAnchor;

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
pub(super) const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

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
