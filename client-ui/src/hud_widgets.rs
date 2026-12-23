// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla 1.21.1 in-game HUD widgets: vitals, status-effect icons,
//! bossbars, scoreboard sidebar, title/subtitle/actionbar fades, the
//! hold-Tab player list, chat input with Brigadier tab-completion, and
//! the F3 debug overlay.
//!
//! This is a *standalone* widget pack: [`HudSnapshot`] is the pure-data
//! frame an embedder fills from the game state, and
//! [`HudWidgetsRenderer::render`] appends the frame's commands to any
//! [`UiDrawList`] — typically after [`crate::layout::layout_screen`]'s
//! own HUD pass. Nothing here touches `UiState`; the two HUDs can be
//! composited or used independently.
//!
//! Conventions mirror the rest of the crate:
//!
//! * Layout happens in *logical* pixels at an auto GUI scale
//!   ([`HudWidgetsRenderer::gui_scale`], `0` = auto), exactly like
//!   [`crate::magic_hud`] and [`crate::subtitle_hud`]; every emitted
//!   command is multiplied by the scale, so output is physical pixels.
//! * All host-supplied text is sanitized (control characters flattened,
//!   clipped to a cell budget), all counts are bounded by the `MAX_*`
//!   constants, and every emitted rectangle is clamped inside the
//!   viewport — a hostile or corrupt snapshot can never draw off-screen.
//! * Widgets are placed by a claim pass: each widget records the
//!   rectangle it occupies and later widgets are laid out around earlier
//!   claims, so the returned [`HudRegionReport`] is a machine-checkable
//!   non-overlap proof for any viewport.
//!
//! Vanilla anchors used (logical px, y down): bossbars stack from the
//! top edge, status effects fill the top-right in a two-row grid, the
//! debug overlay hugs both top corners, the tab list hangs below the
//! bossbars, title/subtitle center around the upper third, the actionbar
//! floats above the vitals, vitals flank a 224 px hotbar reservation at
//! the bottom edge, the scoreboard sidebar centers on the right edge,
//! and chat input/scrollback stack upward from above the actionbar on
//! the left.

use crate::draw::{palette, UiColor, UiDrawList, UiRect};
use megu_core::ui_contract::compute_gui_scale;

// ---------------------------------------------------------------------------
// Bounds and metrics (logical px unless noted)
// ---------------------------------------------------------------------------

/// Maximum bossbars rendered; extras are ignored.
pub const MAX_BOSSBARS: usize = 4;
/// Maximum scoreboard rows rendered (after sorting); extras drop off.
pub const MAX_SCOREBOARD_ROWS: usize = 15;
/// Maximum status-effect icons rendered; extras drop off.
pub const MAX_STATUS_EFFECTS: usize = 16;
/// Effect icons per grid row (16 icons = the vanilla two-row cap).
pub const STATUS_EFFECTS_PER_ROW: usize = 8;
/// Remaining ticks below which an effect icon blinks (vanilla flashes
/// expiring effects during their last ~10 s).
pub const EFFECT_BLINK_TICKS: u32 = 200;
/// Blink half-period in ticks while under [`EFFECT_BLINK_TICKS`].
pub const EFFECT_BLINK_PERIOD_TICKS: u32 = 10;
/// Maximum tab-list players considered (4 columns × 20 rows).
pub const MAX_TAB_ENTRIES: usize = 80;
/// Rows per tab-list column.
pub const TAB_ROWS_PER_COLUMN: usize = 20;
/// Maximum tab-list columns.
pub const MAX_TAB_COLUMNS: usize = 4;
/// Maximum stored chat history lines (oldest evicted first).
pub const MAX_CHAT_HISTORY: usize = 100;
/// Maximum stored chat scrollback lines.
pub const MAX_CHAT_SCROLLBACK: usize = 100;
/// Maximum stored completion candidates per refresh.
pub const MAX_CHAT_COMPLETIONS: usize = 64;
/// Maximum completion rows drawn above the chat input.
pub const MAX_CHAT_COMPLETION_ROWS: usize = 8;
/// Maximum scrollback lines drawn per frame.
pub const MAX_CHAT_SCROLLBACK_LINES: usize = 10;
/// Maximum characters kept in the chat input buffer.
pub const MAX_CHAT_INPUT_CELLS: usize = 256;
/// Maximum lines per debug column.
pub const MAX_DEBUG_LINES: usize = 16;
/// Sentinel for "no completion candidate applied yet".
pub const NO_COMPLETION: usize = usize::MAX;

const EDGE: i32 = 4;
const ROW_H: i32 = 10;
const BOSS_PITCH: i32 = 14;
const BOSS_W_MAX: i32 = 200;
/// Hotbar metrics alias [`crate::layout::HotbarLayout`] so HUD widgets,
/// the menu HUD, and the metadata overlay share one source of truth at
/// every GUI scale.
const HOTBAR_W: i32 = crate::layout::HotbarLayout::TOTAL_WIDTH;
/// Logical px reserved at the bottom for the hotbar itself (one slot
/// pitch plus the bottom margin): the vitals stack above it.
const HOTBAR_RESERVE: i32 = crate::layout::HotbarLayout::RESERVE;
const XP_BAR_W: i32 = 182;
const ACTIONBAR_LIFT: i32 = 64;
const CHAT_INPUT_W_MAX: i32 = 280;
const CHAT_INPUT_H: i32 = 10;
const EFFECT_CELL_W: i32 = 34;
const EFFECT_CELL_H: i32 = ROW_H;
const TAB_COL_EXTRA: i32 = 30;
const DEBUG_COL_GAP: i32 = 12;

/// Vanilla `DebugScreenOverlay`'s F3 edge margin: the left column starts at
/// `x = 2` and the right column's last glyph ends at `guiWidth - 2`.
pub const DEBUG_EDGE: i32 = 2;
/// Vanilla `DebugScreenOverlay`'s F3 line pitch: line `i` sits at `y = 2 + 9*i`.
pub const DEBUG_ROW_H: i32 = 9;
/// Vanilla `DebugScreenOverlay`'s per-line plate — `guiGraphics.fill(x - 1,
/// y - 1, x + width + 1, y + 9, 0x90505050)`: gray 80 at alpha 144.
pub const DEBUG_BACK: UiColor = UiColor::rgba(80, 80, 80, 144);
/// Vanilla `DebugScreenOverlay`'s F3 text colour `0xE0E0E0` — printed through
/// `drawString(..., false)`, so the lines carry no drop shadow.
pub const DEBUG_TEXT: UiColor = UiColor::rgb(224, 224, 224);

/// Longest cell budget for single-row labels (debug lines) — keeps the
/// two debug columns inside the free width.
const MAX_LABEL_CELLS: usize = 96;

// ---------------------------------------------------------------------------
// Shared sanitization helpers
// ---------------------------------------------------------------------------

/// Flatten control characters: a `\n` inside a hostile packet string must
/// never wrap a HUD row.
fn flatten_control(text: &str) -> String {
    text.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}

/// Flatten control characters (a `\n` inside a hostile packet string must
/// never wrap the HUD) and truncate to `max_cells` glyph cells, adding an
/// ellipsis when truncated — the same rule `magic_hud::clipped_label`
/// applies.
fn clip_cells(text: &str, max_cells: usize) -> String {
    let flat = flatten_control(text);
    let visible = crate::draw::first_cells(&flat, max_cells);
    if visible.len() < flat.len() && max_cells >= 3 {
        let mut clipped = crate::draw::first_cells(&flat, max_cells - 3).to_owned();
        clipped.push_str("...");
        clipped
    } else {
        visible.to_owned()
    }
}

/// Flatten control characters and clip to `budget_px` of *measured* text
/// advance.
///
/// This is the F3 overlay's line budget: it spends the real pixel width of the
/// proportional font instead of a fixed 8 px cell, so a Vanilla line keeps its
/// glyphs, and it never appends an ellipsis — Vanilla's
/// `DebugScreenOverlay` shortens nothing, so the only reason to end a line
/// early is a collision this clip prevents.
fn clip_px(text: &str, budget_px: i32) -> String {
    let flat = flatten_control(text);
    crate::draw::first_px(&flat, budget_px.max(0) as usize).to_owned()
}

/// `value` when finite, else `fallback` — NaN/inf can never reach layout.
fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

/// Fraction clamped to `0.0..=1.0`; NaN collapses to 0.
fn unit_frac(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Dark cell backing shared by every icon row (matches `layout.rs`).
const ICON_BACK: UiColor = palette::TOOLTIP_BG;

/// Translucent row backing shared by chat scrollback.
const ROW_BACK: UiColor = palette::OVERLAY_DIM.with_alpha(110);

/// First `limit` chars of `text` as a `&str` slice (no allocation).
fn first_chars(text: &str, limit: usize) -> &str {
    crate::draw::first_cells(text, limit)
}

// ---------------------------------------------------------------------------
// Vitals
// ---------------------------------------------------------------------------

/// Heart/armor icon style — vanilla swaps the heart texture for status
/// damage and game mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HeartStyle {
    /// Survival/normal red hearts.
    #[default]
    Normal,
    /// Poisoned: green hearts.
    Poison,
    /// Withered: dark hearts.
    Wither,
    /// Frozen: pale-blue hearts.
    Frozen,
    /// Hardcore world: darker red hearts.
    Hardcore,
}

impl HeartStyle {
    fn color(self) -> UiColor {
        match self {
            HeartStyle::Normal => palette::HEALTH,
            HeartStyle::Poison => palette::ACCENT,
            HeartStyle::Wither => palette::TEXT_DARK,
            HeartStyle::Frozen => palette::AIR,
            HeartStyle::Hardcore => palette::DANGER,
        }
    }
}

/// Survival vitals snapshot. Units follow vanilla:
///
/// * `health`/`max_health`/`absorption` — hit points (20 = full bar);
/// * `armor`/`food` — points, 2 per icon, 20 max;
/// * `saturation` — food-scale points overlaid on the food icons;
/// * `air`/`max_air` — air supply, `max_air = 300` = ten bubbles of 30;
/// * `xp_progress` — `0.0..=1.0` toward the next level.
///
/// `show_vitals` is the creative/spectator gate: when `false` the hearts,
/// armor, food, and air rows are omitted (the XP bar still renders, as in
/// vanilla creative).
#[derive(Clone, Debug, PartialEq)]
pub struct VitalsState {
    pub health: f32,
    pub max_health: f32,
    pub absorption: f32,
    pub heart_style: HeartStyle,
    pub armor: u8,
    pub food: u8,
    pub saturation: f32,
    pub air: u16,
    pub max_air: u16,
    pub xp_progress: f32,
    pub xp_level: u32,
    pub show_vitals: bool,
}

impl Default for VitalsState {
    fn default() -> Self {
        Self {
            health: 20.0,
            max_health: 20.0,
            absorption: 0.0,
            heart_style: HeartStyle::Normal,
            armor: 0,
            food: 20,
            saturation: 0.0,
            air: 300,
            max_air: 300,
            xp_progress: 0.0,
            xp_level: 0,
            show_vitals: true,
        }
    }
}

// ---------------------------------------------------------------------------
// Status effects
// ---------------------------------------------------------------------------

/// One active status effect. `amplifier` 0 means level I; `remaining_ticks`
/// drives both the duration label and the low-duration blink.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusEffectEntry {
    /// Dedup key (effect type id); repeats refresh in place.
    pub id: String,
    /// Short label kept for tooling/debug; the grid shows icon + duration.
    pub label: String,
    pub amplifier: u8,
    pub remaining_ticks: u32,
    pub beneficial: bool,
}

/// Bounded top-right effect grid. [`push`](Self::push) deduplicates on
/// `id` and evicts oldest-first past [`MAX_STATUS_EFFECTS`]; rendering
/// additionally takes only the first [`MAX_STATUS_EFFECTS`] entries so an
/// oversized snapshot stays bounded.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusEffectHud {
    pub entries: Vec<StatusEffectEntry>,
}

impl StatusEffectHud {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn entries(&self) -> &[StatusEffectEntry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Record an effect: an existing `id` refreshes duration/amplifier/
    /// polarity and moves to newest; a new id appends, evicting the
    /// oldest entry past [`MAX_STATUS_EFFECTS`].
    pub fn push(&mut self, entry: StatusEffectEntry) {
        let mut entry = entry;
        entry.label = clip_cells(&entry.label, MAX_LABEL_CELLS);
        if let Some(pos) = self.entries.iter().position(|e| e.id == entry.id) {
            self.entries.remove(pos);
        } else if self.entries.len() >= MAX_STATUS_EFFECTS {
            self.entries.remove(0);
        }
        self.entries.push(entry);
    }
}

/// Whether an effect icon is lit this frame. Entries at
/// `remaining_ticks >= EFFECT_BLINK_TICKS` always show; below that they
/// flash on a fixed [`EFFECT_BLINK_PERIOD_TICKS`] period — deterministic
/// from the snapshot, no frame clock needed.
pub fn effect_icon_visible(remaining_ticks: u32) -> bool {
    remaining_ticks > 0
        && (remaining_ticks >= EFFECT_BLINK_TICKS
            || (remaining_ticks / EFFECT_BLINK_PERIOD_TICKS).is_multiple_of(2))
}

/// Compact duration label: `"Ns"` under a minute, `"Nm"` under an hour,
/// `"Nh"` beyond (hours saturate at 99). Always ≤ 3 glyph cells.
fn effect_duration_label(ticks: u32) -> String {
    let secs = ticks.div_ceil(20);
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else {
        format!("{}h", (secs / 3600).min(99))
    }
}

// ---------------------------------------------------------------------------
// Bossbars
// ---------------------------------------------------------------------------

/// Vanilla bossbar colors (approximate palette mapping).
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
    fn color(self) -> UiColor {
        match self {
            BossBarColor::Pink => palette::HEALTH,
            BossBarColor::Blue => palette::AIR,
            BossBarColor::Red => palette::DANGER,
            BossBarColor::Green => palette::XP,
            BossBarColor::Yellow => palette::WARNING,
            BossBarColor::Purple => palette::ACCENT,
            BossBarColor::White => palette::TEXT,
        }
    }
}

/// One bossbar: centered name over a colored progress bar with optional
/// division notches (vanilla `NOTCHED_*` overlays). `notches` is the
/// number of divider ticks, clamped to `0..=20`; `0` is a solid bar.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BossBarEntry {
    pub title: String,
    /// Fill fraction; sanitized to `0.0..=1.0` at render.
    pub fraction: f32,
    pub color: BossBarColor,
    pub notches: u8,
}

// ---------------------------------------------------------------------------
// Scoreboard sidebar
// ---------------------------------------------------------------------------

/// One scoreboard row. Rendered sorted by `score` descending (ties by
/// label ascending for determinism), capped at [`MAX_SCOREBOARD_ROWS`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScoreboardEntry {
    pub label: String,
    pub score: i32,
}

/// Right-edge scoreboard sidebar: optional title line over sorted rows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScoreboardSidebar {
    pub title: Option<String>,
    pub entries: Vec<ScoreboardEntry>,
}

// ---------------------------------------------------------------------------
// Title / subtitle / actionbar
// ---------------------------------------------------------------------------

/// A text element with vanilla's fade-in / hold / fade-out alpha curve.
///
/// `alpha()` is a pure function of `age_ticks`:
///
/// * `age < fade_in` ramps `0 → 1` linearly (skipped when `fade_in = 0`),
/// * `fade_in ≤ age < fade_in + stay` holds at `1.0`,
/// * the final `fade_out` ticks ramp `1 → 0`, and
/// * `age ≥ fade_in + stay + fade_out` is fully transparent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TimedText {
    pub text: String,
    pub age_ticks: u32,
    /// Vanilla defaults: 10 ticks in, 70 held, 20 out.
    pub fade_in_ticks: u32,
    pub stay_ticks: u32,
    pub fade_out_ticks: u32,
}

impl TimedText {
    /// Vanilla 1.21.1 title/subtitle timing (10 / 70 / 20 ticks).
    pub fn vanilla(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            age_ticks: 0,
            fade_in_ticks: 10,
            stay_ticks: 70,
            fade_out_ticks: 20,
        }
    }

    /// Current alpha in `0.0..=1.0`.
    pub fn alpha(&self) -> f32 {
        let fi = self.fade_in_ticks as f32;
        let st = self.stay_ticks as f32;
        let fo = self.fade_out_ticks as f32;
        let total = fi + st + fo;
        if total <= 0.0 {
            return 0.0;
        }
        let age = self.age_ticks as f32;
        if age >= total {
            return 0.0;
        }
        if fi > 0.0 && age < fi {
            return (age / fi).clamp(0.0, 1.0);
        }
        if age < fi + st {
            return 1.0;
        }
        if fo > 0.0 {
            return ((total - age) / fo).clamp(0.0, 1.0);
        }
        0.0
    }

    /// `true` while any part of the element is visible.
    pub fn is_visible(&self) -> bool {
        self.alpha() > 0.0
    }
}

/// Title block (big centered title + subtitle) plus the transient
/// actionbar message above the hotbar. Each element carries its own
/// [`TimedText`] clock so they fade independently, like vanilla.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TitleOverlay {
    pub title: Option<TimedText>,
    pub subtitle: Option<TimedText>,
    pub actionbar: Option<TimedText>,
}

// ---------------------------------------------------------------------------
// Tab player list
// ---------------------------------------------------------------------------

/// One row of the hold-Tab player list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TabPlayerEntry {
    pub name: String,
    /// Round-trip milliseconds; drives the 5-bar latency indicator.
    pub ping_ms: u16,
    /// Vanilla hides unlisted players (`PlayerInfo::listed()`).
    pub listed: bool,
}

impl TabPlayerEntry {
    pub fn new(name: impl Into<String>, ping_ms: u16) -> Self {
        Self {
            name: name.into(),
            ping_ms,
            listed: true,
        }
    }
}

/// Hold-Tab overlay: up to [`MAX_TAB_COLUMNS`] columns of
/// [`TAB_ROWS_PER_COLUMN`] rows, centered below the bossbar stack.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TabPlayerList {
    pub entries: Vec<TabPlayerEntry>,
    /// Vanilla hold-Tab semantics: hidden unless the host sets this.
    pub visible: bool,
}

// ---------------------------------------------------------------------------
// Tab player list geometry (Vanilla `PlayerTabOverlay`)
// ---------------------------------------------------------------------------
//
// Vanilla's hold-Tab overlay is a column-major grid of `maxRowsPerColumn = 20`
// rows. Every row is an 8x8 player face, a 1 px gap, the team-formatted
// display name, and a right-aligned latency icon — so the face column is part
// of the row *pitch*, not a decoration the name can slide under. Both the live
// HUD (`layout::hud_player_list`) and the widget pack read the numbers from
// here instead of re-deriving the same three constants.

/// Vanilla `PlayerTabOverlay`: the face is eight pixels square.
pub const TAB_HEAD_SIZE: i32 = 8;
/// Gap between the face and the display name.
pub const TAB_HEAD_GAP: i32 = 1;
/// Horizontal space a row reserves before its name starts (face + gap).
pub const TAB_HEAD_COLUMN: i32 = TAB_HEAD_SIZE + TAB_HEAD_GAP;
/// Rows per tab-list column — Vanilla `PlayerTabOverlay.MAX_ROWS_PER_COLUMN`.
/// The widget pack's [`TAB_ROWS_PER_COLUMN`] is the same number for its own
/// layout pass; this name is the one the geometry helpers below are defined
/// against so a change lands in one place.
pub const MAX_ROWS_PER_COLUMN: usize = 20;

/// Logical sprite key prefix for one player's 8x8 face. The host binds
/// `player_face/<row label>` into the GUI sprite atlas; a missing binding makes
/// the live HUD draw its procedural head placeholder instead of nothing.
pub const TAB_FACE_SPRITE_PREFIX: &str = "player_face/";
/// Logical sprite key prefix for the face's hat overlay layer
/// (`PlayerFaceRenderer` draws the hat over the face at the same 8x8 rect).
pub const TAB_HAT_SPRITE_PREFIX: &str = "player_hat/";

/// Atlas key for one player's 8x8 face.
pub fn tab_face_sprite_key(label: &str) -> String {
    let mut key = String::with_capacity(TAB_FACE_SPRITE_PREFIX.len() + label.len());
    key.push_str(TAB_FACE_SPRITE_PREFIX);
    key.push_str(label);
    key
}

/// Atlas key for one player's hat overlay.
pub fn tab_hat_sprite_key(label: &str) -> String {
    let mut key = String::with_capacity(TAB_HAT_SPRITE_PREFIX.len() + label.len());
    key.push_str(TAB_HAT_SPRITE_PREFIX);
    key.push_str(label);
    key
}

/// The 8x8 face rect for one tab row: `(x, y, w, h)`, one pixel below the row
/// top so it sits centred under the name's glyph box.
pub fn tab_head_rect(row_x: i32, row_y: i32) -> (i32, i32, i32, i32) {
    (row_x, row_y + 1, TAB_HEAD_SIZE, TAB_HEAD_SIZE)
}

/// Rows one column holds for `entries` listed players: Vanilla
/// `Math.min(players.size(), MAX_ROWS_PER_COLUMN)`.
pub fn tab_rows_per_column(entries: usize) -> usize {
    entries.clamp(1, MAX_ROWS_PER_COLUMN)
}

/// Column count for `entries` listed players (`Lists.partition` over the
/// rows-per-column above), so 21 players already need two columns.
pub fn tab_column_count(entries: usize) -> usize {
    if entries == 0 {
        return 0;
    }
    entries.div_ceil(tab_rows_per_column(entries))
}

// ---------------------------------------------------------------------------
// Chat component interactive spans (Vanilla `Component` styles)
// ---------------------------------------------------------------------------
//
// The wire decoder (`client-app`'s `decode_chat_spans_*`) flattens a chat
// component into style-resolved runs; these are the display-side twins it hands
// to the HUD. The style is already inherited, so nothing here re-walks a tree —
// the HUD only has to paint runs, hit-test them and render their tooltips.

/// Maximum spans kept on one chat-screen line.
pub const MAX_CHAT_SPANS_PER_LINE: usize = 512;
/// Maximum rows a `show_text` tooltip may occupy.
pub const MAX_CHAT_TOOLTIP_LINES: usize = 12;
/// Cell budget for one tooltip row.
pub const MAX_CHAT_TOOLTIP_CELLS: usize = 96;

/// `ClickEvent.Action` cases this client can carry out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChatClickEvent {
    /// `open_url` — gated by [`chat_open_url_allowed`] at the click site.
    OpenUrl(String),
    /// `run_command` — sent to the server.
    RunCommand(String),
    /// `suggest_command` — replaces the chat input buffer.
    SuggestCommand(String),
    /// `copy_to_clipboard`.
    CopyToClipboard(String),
}

/// `HoverEvent.Action` cases with a tooltip rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChatHoverEvent {
    /// `show_text` — tooltip rows.
    ShowText(Vec<String>),
    /// `show_item` — the stack the tooltip stands for.
    ShowItem {
        /// Namespaced item id.
        id: String,
        /// Stack count.
        count: i32,
    },
    /// `show_entity` — the entity the tooltip stands for.
    ShowEntity {
        /// Display name (`name`); empty when the payload carried none.
        name: String,
        /// Entity type id.
        entity_type: String,
        /// Entity UUID in canonical dashed form.
        uuid: Option<String>,
    },
}

/// One style-resolved chat run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatSpan {
    pub text: String,
    /// `Style.getColor()` resolved to RGB; `None` keeps the row's colour.
    pub color: Option<[u8; 3]>,
    pub bold: bool,
    pub italic: bool,
    pub underlined: bool,
    pub strikethrough: bool,
    pub click: Option<ChatClickEvent>,
    pub hover: Option<ChatHoverEvent>,
    pub insertion: Option<String>,
}

impl ChatSpan {
    /// One unstyled run.
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }

    /// The colour this run prints with; `base` when it carries none.
    pub fn color_or(&self, base: UiColor) -> UiColor {
        self.color.map_or(base, |[r, g, b]| UiColor::rgb(r, g, b))
    }

    /// `true` when `other` paints with exactly this run's style, so the two can
    /// merge into one run.
    fn renders_like(&self, other: &ChatSpan) -> bool {
        self.color == other.color
            && self.bold == other.bold
            && self.italic == other.italic
            && self.underlined == other.underlined
            && self.strikethrough == other.strikethrough
            && self.click == other.click
            && self.hover == other.hover
            && self.insertion == other.insertion
    }
}

/// One chat-screen line: its ordered runs, oldest line first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatLine {
    pub spans: Vec<ChatSpan>,
}

impl ChatLine {
    /// A line with exactly one unstyled run.
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            spans: vec![ChatSpan::plain(text)],
        }
    }

    /// The line's text with every run concatenated — what a plain
    /// `hud.chat_lines` entry carries for the same line.
    pub fn text(&self) -> String {
        self.spans.iter().map(|span| span.text.as_str()).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.spans.iter().all(|span| span.text.is_empty())
    }

    /// Push one run, folding it into the previous run when both print
    /// identically — the same run-merging the flattener does implicitly, kept
    /// here so a payload that splits a word into per-character runs cannot
    /// grow the line past [`MAX_CHAT_SPANS_PER_LINE`].
    pub fn push(&mut self, span: ChatSpan) {
        if self.spans.last().is_some_and(|last| last.renders_like(&span)) {
            if let Some(last) = self.spans.last_mut() {
                last.text.push_str(&span.text);
            }
            return;
        }
        if self.spans.len() < MAX_CHAT_SPANS_PER_LINE {
            self.spans.push(span);
        }
    }

    /// The run index under `offset_px`, a pen offset from the row's text
    /// origin — Vanilla `Screen.handleComponentClicked` resolving the style at
    /// the clicked character. A click past the last glyph stays on the last
    /// run (the row's own background is drawn out to its padded edge).
    pub fn span_at_offset(&self, offset_px: i32) -> Option<usize> {
        if self.spans.is_empty() {
            return None;
        }
        let mut pen = 0i32;
        for (index, span) in self.spans.iter().enumerate() {
            pen += crate::draw::text_width(&span.text, 1) as i32;
            if offset_px < pen {
                return Some(index);
            }
        }
        Some(self.spans.len() - 1)
    }
}

/// `Screen.handleComponentClicked`'s `open_url` gate, fail-closed.
///
/// Only a plain `http://` or `https://` URL is handed to the OS browser: any
/// other scheme (`file:`, `javascript:`, `data:`), any control/whitespace
/// character, and any shell metacharacter rejects the whole URL instead of
/// being percent-escaped or trimmed into something openable. A server controls
/// this string, so a lenient parse here would be a remote "open this program"
/// primitive.
pub fn chat_open_url_allowed(url: &str) -> bool {
    let rest = match url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    {
        Some(rest) => rest,
        None => return false,
    };
    if rest.is_empty() || url.len() > MAX_CHAT_URL_BYTES {
        return false;
    }
    if url
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace() || ch == '\u{7f}')
    {
        return false;
    }
    if url.chars().any(|ch| {
        matches!(
            ch,
            '\\' | '|' | '`' | '$' | '<' | '>' | '"' | '\'' | ';' | '&' | '{' | '}'
        )
    }) {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    // Host must start with a name character (or an IPv6 bracket); a port-only
    // authority (`https://:8080/`) names no host.
    let host = authority.split(':').next().unwrap_or_default();
    if host.is_empty() {
        return false;
    }
    host.chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '[')
}

/// Longest `open_url` payload accepted, in bytes.
const MAX_CHAT_URL_BYTES: usize = 2048;

/// `Screen.renderComponentHoverEffect`'s tooltip rows for one hover event.
///
/// `show_text` prints the component's own lines. `show_item` and `show_entity`
/// name what they point at: the item id (this client carries no item language
/// table, so the id *is* the name) plus its count, and the entity name, type
/// and UUID. Every row is clipped to [`MAX_CHAT_TOOLTIP_CELLS`] cells and the
/// list to [`MAX_CHAT_TOOLTIP_LINES`] rows.
pub fn chat_hover_tooltip_lines(hover: &ChatHoverEvent) -> Vec<String> {
    let mut lines: Vec<String> = match hover {
        ChatHoverEvent::ShowText(rows) => rows.clone(),
        ChatHoverEvent::ShowItem { id, count } => {
            let mut rows = vec![id.clone()];
            if *count != 1 {
                rows.push(format!("x{count}"));
            }
            rows
        }
        ChatHoverEvent::ShowEntity {
            name,
            entity_type,
            uuid,
        } => {
            let mut rows = Vec::with_capacity(3);
            if !name.is_empty() {
                rows.push(name.clone());
            }
            if !entity_type.is_empty() {
                rows.push(entity_type.clone());
            }
            if let Some(uuid) = uuid.as_deref().filter(|uuid| !uuid.is_empty()) {
                rows.push(uuid.to_owned());
            }
            rows
        }
    };
    lines.retain(|line| !line.is_empty());
    lines.truncate(MAX_CHAT_TOOLTIP_LINES);
    lines
        .into_iter()
        .map(|line| clip_cells(&line, MAX_CHAT_TOOLTIP_CELLS))
        .collect()
}

/// Tooltip box size (`width`, `height`) for one block of already-clipped rows:
/// Vanilla's 4 px body padding plus the 2 px border on each side, one row
/// pitch per line.
pub fn chat_tooltip_size(lines: &[String]) -> (i32, i32) {
    let widest = lines
        .iter()
        .map(|line| crate::draw::text_width(line, 1) as i32)
        .max()
        .unwrap_or(0);
    let width = (widest + 8).max(16);
    let height = (lines.len() as i32 * ROW_H + 6).max(ROW_H + 6);
    (width, height)
}

// ---------------------------------------------------------------------------
// Chat input + Brigadier completion
// ---------------------------------------------------------------------------

/// Chat state: the input line, history recall, scrollback, and the
/// Brigadier-style tab-completion popup.
///
/// Editing methods are deterministic and bounded: the buffer caps at
/// [`MAX_CHAT_INPUT_CELLS`] chars, history/scrollback at
/// [`MAX_CHAT_HISTORY`]/[`MAX_CHAT_SCROLLBACK`] lines, and completions at
/// [`MAX_CHAT_COMPLETIONS`] candidates. `cycle_completion` replaces the
/// current token (text after the last whitespace) with the next
/// candidate, wrapping in both directions — the same contract vanilla's
/// suggestion box implements.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatInputOverlay {
    /// Chat screen open: draws the input box and completion popup.
    pub open: bool,
    /// Raw input buffer (rendering sanitizes for display).
    pub text: String,
    /// Caret position as a *char* index into `text`.
    pub cursor: usize,
    /// Submitted lines, oldest first.
    pub history: Vec<String>,
    /// `Some(i)` while browsing `history[i]`; `None` edits `text` live.
    pub history_pos: Option<usize>,
    /// Stashed live input while browsing history.
    pub draft: String,
    /// Current completion candidates (host-supplied via
    /// [`set_completions`](Self::set_completions)).
    pub completions: Vec<String>,
    /// Index of the applied candidate, or [`NO_COMPLETION`].
    pub completion_index: usize,
    /// Byte offset where the active completion token starts; `None` when
    /// no completion has been applied yet. Internal to the cycle logic —
    /// hosts should not set it.
    pub completion_span_start: Option<usize>,
    /// Recent chat lines, oldest first; the HUD draws the newest
    /// [`MAX_CHAT_SCROLLBACK_LINES`].
    pub scrollback: Vec<String>,
    /// Current display tick clock used by `ChatRenderOptions::released_entries`
    /// when `chat_delay > 0`.
    pub display_tick: u64,
    /// Arrival tick per `scrollback` line (same order as `scrollback`); empty
    /// fails open so callers without a tick clock display all lines immediately.
    pub scrollback_ticks: Vec<u64>,
    /// Social-interactions blocked sender names checked by
    /// `ChatRenderOptions::allows_line_with_hidden` when `hide_matched_names`
    /// is enabled.
    pub hidden_senders: Vec<String>,
    /// Style-resolved chat-screen lines, oldest first, index-parallel to
    /// [`crate::state::HudState::chat_lines`] while both logs hold the same
    /// number of lines. This is what carries Vanilla `Component` styles,
    /// `clickEvent`s, `hoverEvent`s and `insertion`s to the chat screen — the
    /// plain `chat_lines` string stays the text-only mirror every other
    /// consumer reads. The host pushes one line per chat entry and drops them
    /// with the same eviction the text log uses.
    pub screen_lines: Vec<ChatLine>,
    /// Logical-px pointer position while the chat screen is open (vanilla
    /// `Screen.mouseMoved`). The HUD resolves the hovered run from it and
    /// paints that run's tooltip; `None` paints no hover state at all.
    pub pointer: Option<[i32; 2]>,
}

impl ChatInputOverlay {
    pub fn new() -> Self {
        Self::default()
    }

    /// Character count of the input buffer.
    pub fn char_count(&self) -> usize {
        self.text.chars().count()
    }

    /// Caret clamped into the buffer.
    pub fn cursor(&self) -> usize {
        self.cursor.min(self.char_count())
    }

    fn reset_completion(&mut self) {
        self.completion_index = NO_COMPLETION;
        self.completion_span_start = None;
    }

    /// Insert `c` at the caret. Control characters are dropped; the
    /// buffer caps at [`MAX_CHAT_INPUT_CELLS`] chars.
    pub fn insert_char(&mut self, c: char) {
        if c.is_control() || self.char_count() >= MAX_CHAT_INPUT_CELLS {
            return;
        }
        let at = self.cursor();
        let mut text = String::with_capacity(self.text.len() + c.len_utf8());
        for (i, ch) in self.text.chars().enumerate() {
            if i == at {
                text.push(c);
            }
            text.push(ch);
        }
        if at == self.char_count() {
            text.push(c);
        }
        self.text = text;
        self.cursor = at + 1;
        self.reset_completion();
    }

    /// Delete the char before the caret.
    pub fn backspace(&mut self) {
        let at = self.cursor();
        if at == 0 {
            return;
        }
        let start = self
            .text
            .char_indices()
            .nth(at - 1)
            .map(|(i, _)| i)
            .unwrap_or(self.text.len());
        let end = self.text[start..]
            .chars()
            .next()
            .map(|c| start + c.len_utf8())
            .unwrap_or(self.text.len());
        self.text.replace_range(start..end, "");
        self.cursor = at - 1;
        self.reset_completion();
    }

    /// Replace the whole buffer (caret to end).
    pub fn set_text(&mut self, text: impl Into<String>) {
        self.text = text.into();
        self.cursor = self.char_count();
        self.reset_completion();
    }

    /// Older history entry, like vanilla's up-arrow recall. The live
    /// input is stashed in `draft` on the first step back.
    pub fn history_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }
        match self.history_pos {
            None => {
                self.draft = self.text.clone();
                self.history_pos = Some(self.history.len() - 1);
            }
            Some(pos) => self.history_pos = Some(pos.saturating_sub(1)),
        }
        let pos = self.history_pos.unwrap_or(0);
        self.text = self.history[pos].clone();
        self.cursor = self.char_count();
        self.reset_completion();
    }

    /// Newer history entry; stepping past the newest restores `draft`.
    pub fn history_next(&mut self) {
        match self.history_pos {
            None => return,
            Some(pos) => {
                if pos + 1 >= self.history.len() {
                    self.history_pos = None;
                    self.text = std::mem::take(&mut self.draft);
                } else {
                    self.history_pos = Some(pos + 1);
                    self.text = self.history[pos + 1].clone();
                }
            }
        }
        self.cursor = self.char_count();
        self.reset_completion();
    }

    /// Replace the completion candidate list (host refresh after every
    /// keystroke that changes the token). Candidates are sanitized,
    /// deduplicated, and capped at [`MAX_CHAT_COMPLETIONS`].
    pub fn set_completions(&mut self, candidates: impl IntoIterator<Item = impl Into<String>>) {
        let mut out: Vec<String> = Vec::new();
        for cand in candidates {
            let clean = clip_cells(&cand.into(), MAX_LABEL_CELLS);
            if clean.is_empty() || out.contains(&clean) {
                continue;
            }
            out.push(clean);
            if out.len() >= MAX_CHAT_COMPLETIONS {
                break;
            }
        }
        self.completions = out;
        self.reset_completion();
    }

    /// Index of the currently applied candidate for popup highlighting.
    pub fn selected_completion(&self) -> Option<usize> {
        (self.completion_index != NO_COMPLETION && self.completion_index < self.completions.len())
            .then_some(self.completion_index)
    }

    /// Tab / Shift-Tab: advance the candidate and apply it to the current
    /// token. With nothing applied yet, forward selects the first
    /// candidate and backward selects the last; afterwards the index
    /// wraps around the list.
    pub fn cycle_completion(&mut self, forward: bool) {
        let len = self.completions.len();
        if len == 0 {
            self.reset_completion();
            return;
        }
        let next = if self.completion_index == NO_COMPLETION || self.completion_index >= len {
            if forward {
                0
            } else {
                len - 1
            }
        } else if forward {
            (self.completion_index + 1) % len
        } else {
            (self.completion_index + len - 1) % len
        };
        self.completion_index = next;
        // The token span is fixed for the whole cycle: record where the
        // current token starts on the first application so repeated Tabs
        // replace the same span even when candidates contain spaces.
        let start = self.completion_span_start.unwrap_or_else(|| {
            let mut start = 0usize;
            for (i, c) in self.text.char_indices() {
                if c.is_whitespace() {
                    start = i + c.len_utf8();
                }
            }
            start
        });
        self.completion_span_start = Some(start);
        let candidate = self.completions[next].clone();
        let mut text = String::with_capacity(start + candidate.len() + 8);
        text.push_str(&self.text[..start]);
        text.push_str(&candidate);
        self.text = text;
        self.cursor = self.char_count();
    }

    /// Submit the buffer: appends to `history` and `scrollback` (both
    /// bounded), clears the input and completion state, and closes the
    /// chat screen — vanilla's Enter semantics.
    pub fn submit(&mut self) {
        let line = self.text.trim().to_string();
        if !line.is_empty() {
            self.history.push(line.clone());
            if self.history.len() > MAX_CHAT_HISTORY {
                let excess = self.history.len() - MAX_CHAT_HISTORY;
                self.history.drain(..excess);
            }
            self.scrollback.push(line);
            if self.scrollback.len() > MAX_CHAT_SCROLLBACK {
                let excess = self.scrollback.len() - MAX_CHAT_SCROLLBACK;
                self.scrollback.drain(..excess);
            }
        }
        self.text.clear();
        self.cursor = 0;
        self.history_pos = None;
        self.draft.clear();
        self.completions.clear();
        self.reset_completion();
        self.open = false;
    }
}

// ---------------------------------------------------------------------------
// F3 debug overlay
// ---------------------------------------------------------------------------

/// Structured F3 debug state — the vanilla 1.21.1 two-column screen.
/// Every field is optional so embedders only fill what the backend
/// knows; non-finite numbers and over-long strings are sanitized at
/// render. `enabled` is the F3 toggle.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct F3DebugOverlay {
    pub enabled: bool,
    /// e.g. `"1.21.1"` → renders `Minecraft 1.21.1` (vanilla F3); the
    /// `(Megu)` edition slot is opt-in via `MEGU_CUSTOM_BRANDING=1`.
    pub client_version: Option<String>,
    pub fps: Option<f32>,
    pub frame_ms: Option<f32>,
    /// `C:` line: rendered sections / tracked sections.
    pub visible_sections: Option<u32>,
    pub total_sections: Option<u32>,
    /// Vanilla `fgo.D` smart-cull flag: renders the `(s)` marker inside
    /// the `C:` line.
    pub section_smart_cull: Option<bool>,
    /// Vanilla `gia.a()` dispatcher stats (`pC: %03d, pU: %02d, aB: %02d`).
    pub section_dispatch_stats: Option<String>,
    /// Megu-only renderer counters appended below the vanilla lines —
    /// culled/Hi-Z/sub-pixel sections, pending mesh jobs, deferred
    /// uploads. Empty keeps the overlay purely vanilla.
    pub megu_debug_lines: Vec<String>,
    /// `L:` loaded chunk count, when known.
    pub loaded_chunks: Option<u32>,
    /// `D:` render distance in chunks.
    pub render_distance: Option<u32>,
    /// Dimension id (`minecraft:overworld`).
    pub dimension: Option<String>,
    pub position: Option<[f32; 3]>,
    /// Integer block coordinate under the crosshair's feet.
    pub block_pos: Option<[i32; 3]>,
    pub chunk: Option<(i32, i32)>,
    pub section_y: Option<i32>,
    /// Cardinal name (`south`).
    pub facing: Option<String>,
    /// Axis description (`Towards positive Z`).
    pub facing_axis: Option<String>,
    /// `(yaw, pitch)` degrees.
    pub look_deg: Option<[f32; 2]>,
    pub biome: Option<String>,
    pub sky_light: Option<u8>,
    pub block_light: Option<u8>,
    pub entity_count: Option<u32>,
    /// `(x, y, z, block_id)` under the crosshair, when a block is hit.
    pub target_block: Option<(i32, i32, i32, String)>,
    pub target_entity: Option<String>,
    /// Right column: platform/renderer/memory.
    pub os: Option<String>,
    /// `(width, height)` in physical px.
    pub display: Option<(u32, u32)>,
    /// GPU backend name (`Vulkan`, `wgpu`, …).
    pub backend: Option<String>,
    pub gpu: Option<String>,
    pub memory_used_mb: Option<u64>,
    pub memory_total_mb: Option<u64>,
    pub render_scale: Option<f32>,
    pub shadows: Option<bool>,
}

// ---------------------------------------------------------------------------
// Unified snapshot + renderer
// ---------------------------------------------------------------------------

/// One frame of HUD widget state — pure data, cheap to clone.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HudSnapshot {
    pub vitals: VitalsState,
    pub status_effects: StatusEffectHud,
    pub bossbars: Vec<BossBarEntry>,
    pub scoreboard: ScoreboardSidebar,
    pub title: TitleOverlay,
    pub tab_list: TabPlayerList,
    pub chat: ChatInputOverlay,
    pub debug: F3DebugOverlay,
}

/// Optional vehicle and attack indicators rendered alongside the core HUD.
/// Keeping this separate preserves existing [`HudSnapshot`] struct literals.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HudAuxiliaryState {
    pub mount_health: f32,
    pub mount_max_health: f32,
    pub jump_charge: f32,
    pub attack_cooldown: f32,
    /// Damage flash phase for mount hearts.
    pub damage_flash: bool,
}

impl HudSnapshot {
    /// A fully populated snapshot exercising every widget — useful for
    /// demos, screenshots, and the non-overlap test matrix.
    pub fn demo() -> Self {
        let mut effects = StatusEffectHud::new();
        for (i, (id, label, beneficial, ticks)) in [
            ("speed", "Speed", true, 1400u32),
            ("strength", "Strength", true, 1100),
            ("regen", "Regeneration", true, 800),
            ("poison", "Poison", false, 500),
            ("wither", "Wither", false, 150),
        ]
        .iter()
        .enumerate()
        {
            effects.push(StatusEffectEntry {
                id: (*id).to_string(),
                label: (*label).to_string(),
                amplifier: (i % 3) as u8,
                remaining_ticks: *ticks,
                beneficial: *beneficial,
            });
        }
        let mut chat = ChatInputOverlay::new();
        chat.open = true;
        chat.text = "/give @s diamond".into();
        chat.cursor = chat.char_count();
        chat.history = vec!["<Steve> hi".into(), "<Alex> yo".into()];
        chat.scrollback = vec![
            "<Steve> hello world".into(),
            "<Alex> hi!".into(),
            "Server: welcome".into(),
        ];
        chat.set_completions(["give", "gamemode", "gamerule"]);
        let mut title = TitleOverlay::default();
        let mut t = TimedText::vanilla("Welcome");
        t.age_ticks = 30;
        title.title = Some(t);
        let mut st = TimedText::vanilla("A subtitle");
        st.age_ticks = 25;
        title.subtitle = Some(st);
        let mut ab = TimedText::vanilla("Demo actionbar");
        ab.age_ticks = 20;
        ab.fade_in_ticks = 5;
        ab.stay_ticks = 60;
        ab.fade_out_ticks = 10;
        title.actionbar = Some(ab);
        let mut tab = TabPlayerList {
            visible: true,
            ..Default::default()
        };
        for i in 0..30 {
            tab.entries.push(TabPlayerEntry::new(
                format!("Player{i:02}"),
                (i as u16 * 37) % 400,
            ));
        }
        let mut scoreboard = ScoreboardSidebar {
            title: Some("Scores".into()),
            entries: Vec::new(),
        };
        for i in 0..12i32 {
            scoreboard.entries.push(ScoreboardEntry {
                label: format!("Player{i}"),
                score: i * 37 % 100 - 20,
            });
        }
        Self {
            vitals: VitalsState {
                health: 14.0,
                max_health: 20.0,
                absorption: 4.0,
                heart_style: HeartStyle::Normal,
                armor: 12,
                food: 17,
                saturation: 9.0,
                air: 240,
                max_air: 300,
                xp_progress: 0.55,
                xp_level: 7,
                show_vitals: true,
            },
            status_effects: effects,
            bossbars: vec![
                BossBarEntry {
                    title: "Ender Dragon".into(),
                    fraction: 0.65,
                    color: BossBarColor::Pink,
                    notches: 0,
                },
                BossBarEntry {
                    title: "Wither".into(),
                    fraction: 0.3,
                    color: BossBarColor::Purple,
                    notches: 10,
                },
            ],
            scoreboard,
            title,
            tab_list: tab,
            chat,
            debug: F3DebugOverlay {
                enabled: true,
                fps: Some(144.0),
                position: Some([123.456, 64.0, -789.012]),
                chunk: Some((7, -12)),
                section_y: Some(4),
                facing: Some("north".into()),
                biome: Some("minecraft:plains".into()),
                sky_light: Some(15),
                block_light: Some(0),
                entity_count: Some(137),
                target_entity: Some("Zombie".into()),
                os: Some("Linux".into()),
                gpu: Some("llvmpipe".into()),
                memory_used_mb: Some(1024),
                memory_total_mb: Some(8192),
                render_scale: Some(2.0),
                shadows: Some(true),
                ..Default::default()
            },
        }
    }
}

/// Bounding box of one widget's emitted region, in *physical* pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HudRegion {
    /// Stable widget name (`"vitals.left"`, `"bossbars"`, …).
    pub name: &'static str,
    pub rect: UiRect,
}

/// Every region the last [`HudWidgetsRenderer::render`] claimed.
/// [`is_disjoint`](Self::is_disjoint) is the non-overlap proof: pairwise
/// `UiRect::intersects` over all claims must be false.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HudRegionReport {
    regions: Vec<HudRegion>,
}

impl HudRegionReport {
    /// All claimed regions in claim order.
    pub fn regions(&self) -> &[HudRegion] {
        &self.regions
    }

    pub fn is_empty(&self) -> bool {
        self.regions.is_empty()
    }

    /// `true` when no two claimed regions share a pixel.
    pub fn is_disjoint(&self) -> bool {
        self.overlaps().is_empty()
    }

    /// Names of region pairs that intersect (empty when disjoint).
    pub fn overlaps(&self) -> Vec<(&'static str, &'static str)> {
        let mut out = Vec::new();
        for (i, a) in self.regions.iter().enumerate() {
            for b in &self.regions[i + 1..] {
                if a.rect.intersects(b.rect) {
                    out.push((a.name, b.name));
                }
            }
        }
        out
    }
}

/// Stateless-per-frame HUD widget renderer. Layout is a pure function of
/// `(snapshot, viewport)`; the only retained setting is `gui_scale`.
#[derive(Clone, Copy, Debug, Default)]
pub struct HudWidgetsRenderer {
    /// Fixed GUI scale `1..=4`; `0` (default) picks the auto scale
    /// (`min(h/360, w/320)` clamped, same formula as `magic_hud`).
    pub gui_scale: u32,
}

impl HudWidgetsRenderer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Renderer pinned to a fixed GUI scale.
    pub fn with_gui_scale(gui_scale: u32) -> Self {
        Self { gui_scale }
    }

    /// Bottom edge (logical px) of the F3 overlay's right-hand column
    /// when it renders standalone — i.e. with no status-effect claim
    /// above it — in a `logical_w`×`logical_h` viewport. Other surfaces
    /// anchoring widgets at the top-right corner (status-effect icons)
    /// drop below this value so the two never collide. Returns `0`
    /// while the overlay is off or the column is empty.
    pub fn debug_right_column_bottom(
        dbg: &F3DebugOverlay,
        logical_w: i32,
        logical_h: i32,
    ) -> i32 {
        if !dbg.enabled {
            return 0;
        }
        let right = debug_right_lines(dbg);
        if right.is_empty() {
            return 0;
        }
        let columns = DebugColumns::build(&[], &right, logical_w, logical_h, DEBUG_EDGE);
        if columns.right.is_empty() {
            return 0;
        }
        DEBUG_EDGE + DebugColumns::stack_h(columns.right.len())
    }

    /// Render mount hearts, mount jump charge, and the attack cooldown
    /// meter without changing the existing [`HudSnapshot`] contract.
    pub fn render_auxiliary(
        &self,
        state: &HudAuxiliaryState,
        viewport_w: u32,
        viewport_h: u32,
        out: &mut UiDrawList,
    ) -> HudRegionReport {
        self.render_auxiliary_inner(state, None, viewport_w, viewport_h, out)
    }

    /// [`render_auxiliary`](Self::render_auxiliary) respecting
    /// [`crate::vanilla_options::VanillaOptions::attack_indicator`]
    /// (`Off` / `Crosshair` / `Hotbar`) and `main_hand_right`.
    pub fn render_auxiliary_with_options(
        &self,
        state: &HudAuxiliaryState,
        options: &crate::vanilla_options::VanillaOptions,
        viewport_w: u32,
        viewport_h: u32,
        out: &mut UiDrawList,
    ) -> HudRegionReport {
        self.render_auxiliary_inner(state, Some(options), viewport_w, viewport_h, out)
    }

    fn render_auxiliary_inner(
        &self,
        state: &HudAuxiliaryState,
        options: Option<&crate::vanilla_options::VanillaOptions>,
        viewport_w: u32,
        viewport_h: u32,
        out: &mut UiDrawList,
    ) -> HudRegionReport {
        let mut report = HudRegionReport::default();
        // Canonical vanilla GUI scale — `0` requests auto, a fixed
        // request still yields to the 320×240 logical minimum.
        let s = compute_gui_scale(viewport_w, viewport_h, self.gui_scale);
        let lw = viewport_w / s;
        let lh = viewport_h / s;
        if lw < 96 || lh < 96 {
            return report;
        }
        let mut ctx = Ctx {
            out,
            s,
            w: lw as i32,
            h: lh as i32,
            claims: Vec::new(),
            top_left_reserve: 0,
            debug_left: &[],
            debug_right: &[],
        };
        ctx.auxiliary_with_options(state, options);
        report.regions = ctx
            .claims
            .iter()
            .map(|(name, rect)| HudRegion {
                name,
                rect: ctx.phys(*rect),
            })
            .collect();
        report
    }

    /// Render `snapshot` at `viewport_w`×`viewport_h` **physical** pixels,
    /// appending commands to `out` and returning the region report.
    pub fn render(
        &self,
        snapshot: &HudSnapshot,
        viewport_w: u32,
        viewport_h: u32,
        out: &mut UiDrawList,
    ) -> HudRegionReport {
        let mut report = HudRegionReport::default();
        self.render_into(snapshot, viewport_w, viewport_h, out, &mut report);
        report
    }

    /// [`render`](Self::render) applying live chat options from
    /// [`crate::vanilla_options::VanillaOptions`].
    pub fn render_with_options(
        &self,
        snapshot: &HudSnapshot,
        options: &crate::vanilla_options::VanillaOptions,
        viewport_w: u32,
        viewport_h: u32,
        out: &mut UiDrawList,
    ) -> HudRegionReport {
        let mut report = HudRegionReport::default();
        self.render_into_with_options(snapshot, options, viewport_w, viewport_h, out, &mut report);
        report
    }

    /// [`render`](Self::render) with a caller-owned report buffer: `report`
    /// is cleared and refilled, keeping its heap capacity across frames.
    pub fn render_into(
        &self,
        snapshot: &HudSnapshot,
        viewport_w: u32,
        viewport_h: u32,
        out: &mut UiDrawList,
        report: &mut HudRegionReport,
    ) {
        self.render_into_inner(snapshot, None, viewport_w, viewport_h, out, report);
    }

    /// [`render_into`](Self::render_into) applying live chat options from
    /// [`crate::vanilla_options::VanillaOptions`].
    pub fn render_into_with_options(
        &self,
        snapshot: &HudSnapshot,
        options: &crate::vanilla_options::VanillaOptions,
        viewport_w: u32,
        viewport_h: u32,
        out: &mut UiDrawList,
        report: &mut HudRegionReport,
    ) {
        self.render_into_inner(snapshot, Some(options), viewport_w, viewport_h, out, report);
    }

    fn render_into_inner(
        &self,
        snapshot: &HudSnapshot,
        options: Option<&crate::vanilla_options::VanillaOptions>,
        viewport_w: u32,
        viewport_h: u32,
        out: &mut UiDrawList,
        report: &mut HudRegionReport,
    ) {
        report.regions.clear();
        // Canonical vanilla GUI scale — `0` requests auto, a fixed
        // request still yields to the 320×240 logical minimum.
        let s = compute_gui_scale(viewport_w, viewport_h, self.gui_scale);
        let lw = viewport_w / s;
        let lh = viewport_h / s;
        // Degenerate viewports host nothing — below ~96 logical px the
        // top-edge lanes (effects, debug, bossbars) cannot all fit
        // without overlapping, so the frame is skipped entirely.
        if lw < 96 || lh < 96 {
            return;
        }
        // Format the F3 columns once per frame; every debug query below reads
        // these instead of rebuilding them.
        let (debug_left, debug_right) = if snapshot.debug.enabled {
            (
                debug_left_lines(&snapshot.debug),
                debug_right_lines(&snapshot.debug),
            )
        } else {
            (Vec::new(), Vec::new())
        };
        let mut ctx = Ctx {
            out,
            s,
            w: lw as i32,
            h: lh as i32,
            claims: Vec::new(),
            top_left_reserve: debug_left_reserve(&debug_left, &debug_right, lw as i32),
            debug_left: &debug_left,
            debug_right: &debug_right,
        };
        // Claim order = layout priority: top corners first, then the
        // top-center stack, bottom chrome, and finally the widgets that
        // flow around everything already claimed.
        ctx.effects(&snapshot.status_effects);
        ctx.debug_with_options(&snapshot.debug, options);
        ctx.bossbars(&snapshot.bossbars);
        ctx.actionbar_with_options(snapshot.title.actionbar.as_ref(), options);
        ctx.vitals(&snapshot.vitals);
        let chat_anchor = ctx.chat_chrome_with_options(&snapshot.chat, options);
        ctx.tab_list(&snapshot.tab_list);
        ctx.title_block(&snapshot.title);
        ctx.scoreboard(&snapshot.scoreboard);
        ctx.chat_scrollback_with_options(&snapshot.chat, chat_anchor, options);
        report.regions = ctx
            .claims
            .iter()
            .map(|(name, r)| HudRegion {
                name,
                rect: ctx.phys(*r),
            })
            .collect();
    }

    /// Render the vanilla bottom-right `"Saving World..."` indicator when
    /// `saving` is true and `options.show_autosave_indicator` is enabled.
    pub fn render_autosave_indicator(
        &self,
        saving: bool,
        options: &crate::vanilla_options::VanillaOptions,
        viewport_w: u32,
        viewport_h: u32,
        out: &mut UiDrawList,
    ) -> HudRegionReport {
        let mut report = HudRegionReport::default();
        if !saving || !options.show_autosave_indicator {
            return report;
        }
        let s = compute_gui_scale(viewport_w, viewport_h, self.gui_scale);
        let lw = viewport_w / s;
        let lh = viewport_h / s;
        if lw < 96 || lh < 96 {
            return report;
        }
        let mut ctx = Ctx {
            out,
            s,
            w: lw as i32,
            h: lh as i32,
            claims: Vec::new(),
            top_left_reserve: 0,
            debug_left: &[],
            debug_right: &[],
        };
        const LABEL: &str = "Saving World...";
        let tw = crate::draw::text_width(LABEL, 1) as i32;
        let w = (tw + 8).min(ctx.w - 2 * EDGE);
        let h = ROW_H + 2;
        let x = (ctx.w - EDGE - w).max(EDGE);
        let y = (ctx.h - EDGE - h).max(EDGE);
        ctx.fill(x, y, w, h, ROW_BACK);
        ctx.emit(x + 4, y + 1, 1, palette::TEXT, LABEL);
        ctx.claim("autosave_indicator", x, y, w, h);
        report.regions = ctx
            .claims
            .iter()
            .map(|(name, r)| HudRegion {
                name,
                rect: ctx.phys(*r),
            })
            .collect();
        report
    }
}

/// Scale a raw screen-effect overlay intensity (vignette, portal swirl,
/// nausea, freeze frost) by `options.screen_effect_scale`, clamped to
/// `0.0..=1.0`.
pub fn scaled_screen_effect_intensity(
    raw_intensity: f32,
    options: &crate::vanilla_options::VanillaOptions,
) -> f32 {
    if !raw_intensity.is_finite() || raw_intensity <= 0.0 || !options.screen_effect_scale.is_finite()
    {
        return 0.0;
    }
    let scale = options.screen_effect_scale.clamp(0.0, 1.0) as f32;
    (raw_intensity.clamp(0.0, 1.0) * scale).clamp(0.0, 1.0)
}

/// Scale a toast/notification display duration in milliseconds by Vanilla
/// `Options.notificationDisplayTime` (`0.5..=10.0`, default `1.0`).
pub fn scaled_toast_duration_ms(
    base_ms: u64,
    options: &crate::vanilla_options::VanillaOptions,
) -> u64 {
    let mult = if options.notifications_display_time.is_finite() {
        options.notifications_display_time.clamp(0.5, 10.0)
    } else {
        1.0
    };
    ((base_ms as f64) * mult).round().max(1.0) as u64
}

/// `true` when a Realms news/invite notification badge may be surfaced
/// (`Options.realmsNotifications`).
pub const fn show_realms_notification_badge(
    options: &crate::vanilla_options::VanillaOptions,
    has_unread_invite: bool,
) -> bool {
    options.realms_notifications && has_unread_invite
}

/// `true` when the client opts into appearing on multiplayer server status
/// player lists (`Options.allowServerListing`).
pub const fn allows_online_server_listing(
    options: &crate::vanilla_options::VanillaOptions,
) -> bool {
    options.allow_server_listing
}

/// `true` when optional telemetry events are enabled
/// (`Options.telemetryOptInExtra`).
pub const fn includes_optional_telemetry(
    options: &crate::vanilla_options::VanillaOptions,
) -> bool {
    options.telemetry_opt_in_extra
}

// ---------------------------------------------------------------------------
// Layout context
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Vanilla HOTBAR attack indicator (`Gui.renderItemHotbar`, `fhy`)
// ---------------------------------------------------------------------------

/// `Gui`'s `hud/hotbar_attack_indicator_*` sprites are 18×18.
pub const HOTBAR_ATTACK_INDICATOR_SIZE: i32 = 18;

/// `Gui.renderItemHotbar`'s progress scale: `(int)(strength * 19.0F)`.
pub const HOTBAR_ATTACK_INDICATOR_PROGRESS_SCALE: f32 = 19.0;

/// `Gui.renderItemHotbar`'s two HOTBAR-mode sprite rects.
///
/// Bytecode (`fhy`, `Options.attackIndicator() == ffx.c` branch):
///
/// ```text
/// int i = guiGraphics.guiHeight() - 20;
/// int j = screenWidth / 2 + 91 + 6;              // right hand
/// if (humanoidArm == btg.b /* left */) j = screenWidth / 2 - 91 - 22;
/// int k = (int)(attackStrengthScale * 19.0F);
/// guiGraphics.blitSprite(background, j, i, 18, 18);
/// guiGraphics.blit(progress, 18, 18, 0, 18 - k, j, i + 18 - k, 18, k);
/// ```
///
/// The background plate is drawn in full; the progress sprite is the
/// **bottom** `k` rows of the same 18×18 cell (`vOffset = 18 - k`,
/// `height = k`), so the gauge fills upward from the hotbar's bottom edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HotbarAttackIndicator {
    /// Full 18×18 plate at `(j, i)`.
    pub background: UiRect,
    /// The visible `18 × k` fill, bottom-anchored inside the plate.
    pub progress: UiRect,
    /// Source `v` offset the `progress` sprite is cropped from
    /// (`18 - k`), and its height (`k`).
    pub progress_crop: (u32, u32),
}

/// Resolved placement for `Options.attackIndicator` (`Off` / `Crosshair` /
/// `Hotbar`) given the player's current attack cooldown and `main_hand_right`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AttackIndicatorLayout {
    /// `ATTACK_INDICATOR_OFF` or no active recharge (`cooldown <= 0`).
    Hidden,
    /// `ATTACK_INDICATOR_CROSSHAIR`: compact bar under the screen-center crosshair.
    Crosshair { rect: UiRect, fill: f32 },
    /// `ATTACK_INDICATOR_HOTBAR`: vanilla 18×18 gauge beside the hotbar.
    Hotbar(HotbarAttackIndicator),
}

/// Shared attack-indicator router for `Options.attackIndicator`
/// (`ATTACK_INDICATOR_OFF` / `ATTACK_INDICATOR_CROSSHAIR` /
/// `ATTACK_INDICATOR_HOTBAR`), respecting `main_hand_right` in Hotbar mode.
pub fn resolve_attack_indicator(
    logical_w: i32,
    logical_h: i32,
    attack_cooldown: f32,
    attack_indicator: u8,
    main_hand_right: bool,
) -> AttackIndicatorLayout {
    let cooldown = unit_frac(attack_cooldown);
    if cooldown <= 0.0 {
        return AttackIndicatorLayout::Hidden;
    }
    match attack_indicator {
        crate::vanilla_options::ATTACK_INDICATOR_OFF => AttackIndicatorLayout::Hidden,
        crate::vanilla_options::ATTACK_INDICATOR_HOTBAR => {
            match hotbar_attack_indicator(logical_w, logical_h, cooldown, main_hand_right) {
                Some(gauge) => AttackIndicatorLayout::Hotbar(gauge),
                None => AttackIndicatorLayout::Hidden,
            }
        }
        _ => {
            let width = 18;
            let x = logical_w / 2 - width / 2;
            let y = logical_h / 2 + 14;
            AttackIndicatorLayout::Crosshair {
                rect: UiRect::new(x, y, width as u32, 3),
                fill: cooldown,
            }
        }
    }
}

/// Vanilla HOTBAR attack-indicator geometry, or `None` when the gauge must
/// not paint: the setting is not `Hotbar`, the strength is already `1.0`,
/// or the input is not finite.
pub fn hotbar_attack_indicator(
    logical_w: i32,
    logical_h: i32,
    attack_strength: f32,
    main_hand_right: bool,
) -> Option<HotbarAttackIndicator> {
    if !attack_strength.is_finite() {
        return None;
    }
    let strength = attack_strength.clamp(0.0, 1.0);
    if strength >= 1.0 {
        return None;
    }
    let cx = logical_w / 2;
    let x = if main_hand_right {
        cx + 91 + 6
    } else {
        cx - 91 - 22
    };
    let y = logical_h - 20;
    let background = UiRect::new(x, y, HOTBAR_ATTACK_INDICATOR_SIZE as u32, HOTBAR_ATTACK_INDICATOR_SIZE as u32);
    let filled = ((strength * HOTBAR_ATTACK_INDICATOR_PROGRESS_SCALE) as i32)
        .clamp(0, HOTBAR_ATTACK_INDICATOR_SIZE);
    let progress = UiRect::new(
        x,
        y + HOTBAR_ATTACK_INDICATOR_SIZE - filled,
        HOTBAR_ATTACK_INDICATOR_SIZE as u32,
        filled as u32,
    );
    Some(HotbarAttackIndicator {
        background,
        progress,
        progress_crop: (
            (HOTBAR_ATTACK_INDICATOR_SIZE - filled) as u32,
            filled as u32,
        ),
    })
}

/// Per-frame layout state: the draw list, GUI scale, logical viewport,
/// and the claim log (logical-px rects; converted to physical pixels for
/// the report at the end).
struct Ctx<'a> {
    out: &'a mut UiDrawList,
    s: u32,
    w: i32,
    h: i32,
    claims: Vec<(&'static str, UiRect)>,
    /// Logical px reserved at the top-left for the debug column: the
    /// status-effect grid must stay clear of it (computed before any
    /// claims exist, from the snapshot alone).
    top_left_reserve: i32,
    /// F3 debug columns for this frame, formatted once. Each
    /// `debug_{left,right}_lines` call builds a dozen `String`s, and the
    /// overlay used to rebuild them for every query it answered (reserve,
    /// reduced-info filter, draw, right-column clip) — five formats of the
    /// same lines per frame.
    debug_left: &'a [String],
    debug_right: &'a [String],
}

impl Ctx<'_> {
    /// Logical rect → physical pixels.
    fn phys(&self, r: UiRect) -> UiRect {
        let s = self.s as i32;
        UiRect::new(r.x * s, r.y * s, (r.w as i32 * s) as u32, (r.h as i32 * s) as u32)
    }

    /// Clamp a logical rect into the viewport; `None` when empty.
    fn clamp_lr(&self, x: i32, y: i32, w: i32, h: i32) -> Option<UiRect> {
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(self.w);
        let y1 = (y + h).min(self.h);
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        Some(UiRect::new(x0, y0, (x1 - x0) as u32, (y1 - y0) as u32))
    }

    /// Record `name`'s occupied logical rect (clamped; skipped when empty).
    fn claim(&mut self, name: &'static str, x: i32, y: i32, w: i32, h: i32) {
        if let Some(r) = self.clamp_lr(x, y, w, h) {
            self.claims.push((name, r));
        }
    }

    /// Bottom edge of the first claim with `name` (for stacking).
    fn claim_bottom(&self, name: &str) -> Option<i32> {
        self.claims
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, r)| r.bottom())
    }

    /// Filled rect, clamped to the viewport.
    fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, color: UiColor) {
        if let Some(r) = self.clamp_lr(x, y, w, h) {
            self.out.fill_rect(self.phys(r), color);
        }
    }

    /// Rect outline (`thickness` logical px), clamped.
    fn border(&mut self, x: i32, y: i32, w: i32, h: i32, color: UiColor, thickness: i32) {
        if let Some(r) = self.clamp_lr(x, y, w, h) {
            self.out.border_rect(
                self.phys(r),
                color,
                (thickness * self.s as i32).max(1) as u32,
            );
        }
    }

    /// Raw text emit at logical scale `m` (cell = `8*m` logical px).
    /// Caller guarantees the string fits; only the y bounds and left
    /// edge are checked — pre-clipped strings are the norm here.
    fn emit(&mut self, x: i32, y: i32, m: u32, color: UiColor, s: &str) {
        self.emit_with_shadow(x, y, m, color, s, false);
    }

    fn emit_with_shadow(&mut self, x: i32, y: i32, m: u32, color: UiColor, s: &str, shadow: bool) {
        let cell = 8 * m as i32;
        if x < 0 || y < 0 || y + cell > self.h || x >= self.w || s.is_empty() {
            return;
        }
        let (x, y, scale) = (x * self.s as i32, y * self.s as i32, m * self.s);
        if shadow {
            self.out.text_shadowed_str(x, y, scale, color, s);
        } else {
            self.out.text_str(x, y, scale, color, s);
        }
    }

    /// Left-aligned text clipped to the cells that fit before the
    /// viewport's right edge.
    fn text(&mut self, x: i32, y: i32, m: u32, color: UiColor, s: &str) {
        let cell = 8 * m as i32;
        if x < 0 || y < 0 || y + cell > self.h {
            return;
        }
        let cells = ((self.w - x) / cell).max(0) as usize;
        if cells == 0 {
            return;
        }
        self.emit(x, y, m, color, first_chars(s, cells));
    }

    /// Pre-clipped left-aligned text with vanilla's 1-px drop shadow.
    fn shadow(&mut self, x: i32, y: i32, m: u32, color: UiColor, s: &str) {
        self.emit_with_shadow(x, y, m, color, s, true);
    }

    /// Centered text on logical `cx`, clipped to `[EDGE, w-EDGE]`.
    fn ctext(&mut self, cx: i32, y: i32, m: u32, color: UiColor, s: &str) {
        let cell = 8 * m as i32;
        if y < 0 || y + cell > self.h {
            return;
        }
        let cells = (((self.w - 2 * EDGE) / cell).max(0)) as usize;
        let clipped = first_chars(s, cells);
        if clipped.is_empty() {
            return;
        }
        let tw = crate::draw::text_width(clipped, 1) as i32 * cell / 8;
        let x = (cx - tw / 2).clamp(EDGE, (self.w - EDGE - tw).max(EDGE));
        self.shadow(x, y, m, color, clipped);
    }

    /// Progress bar in logical coords.
    fn progress(&mut self, x: i32, y: i32, w: i32, h: i32, fraction: f32, fill: UiColor) {
        if let Some(r) = self.clamp_lr(x, y, w, h) {
            self.out.progress_bar(
                self.phys(r),
                unit_frac(fraction),
                fill,
                palette::SLOT_INNER_DARK,
                palette::BUTTON_BORDER,
            );
        }
    }

    /// `true` when logical rect `r` intersects any earlier claim.
    fn blocked(&self, r: UiRect) -> bool {
        self.claims.iter().any(|(_, c)| c.intersects(r))
    }

    /// Widest claim-free horizontal span overlapping the logical y-band
    /// `[y0, y1)`; prefers the gap containing screen center, else the
    /// widest gap. Used to keep centered widgets inside free lanes.
    fn free_span(&self, y0: i32, y1: i32) -> (i32, i32) {
        let mut iv: Vec<(i32, i32)> = self
            .claims
            .iter()
            .filter(|(_, r)| r.y < y1 && r.bottom() > y0)
            .map(|(_, r)| (r.x, r.right()))
            .collect();
        iv.sort_unstable();
        let mut gaps: Vec<(i32, i32)> = Vec::with_capacity(iv.len() + 1);
        let mut cur = 0i32;
        for (a, b) in iv {
            if a > cur {
                gaps.push((cur, a));
            }
            cur = cur.max(b);
        }
        gaps.push((cur, self.w));
        let cx = self.w / 2;
        gaps.iter()
            .copied()
            .find(|(a, b)| cx >= *a && cx < *b)
            .or_else(|| gaps.iter().copied().max_by_key(|(a, b)| b - a))
            .unwrap_or((cx, cx))
    }

    /// Vertical placement for a `height`-tall block whose x-range is
    /// `[x0, x1)`, centered as close to `center_y` as possible while
    /// avoiding every claim that horizontally overlaps it. Returns the
    /// top y, or `None` when no candidate fits `[lo, hi)`.
    fn fit_vertical(
        &self,
        center_y: i32,
        height: i32,
        x0: i32,
        x1: i32,
        lo: i32,
        hi: i32,
    ) -> Option<i32> {
        if height <= 0 || x1 <= x0 {
            return None;
        }
        let mut cands: Vec<i32> = vec![center_y - height / 2];
        for (_, r) in &self.claims {
            if r.x < x1 && r.right() > x0 {
                cands.push(r.bottom() + 3);
                cands.push(r.y - height - 3);
            }
        }
        cands.retain(|&t| t >= lo && t + height <= hi);
        cands.sort_by_key(|&t| (t + height / 2 - center_y).abs());
        cands.dedup();
        cands.into_iter().find(|&t| {
            let r = UiRect::new(x0, t, (x1 - x0) as u32, height as u32);
            !self.blocked(r)
        })
    }
}

// ---------------------------------------------------------------------------
// Widget: status effects (top-right grid)
// ---------------------------------------------------------------------------

impl Ctx<'_> {
    fn effects(&mut self, hud: &StatusEffectHud) {
        let mut visible: Vec<&StatusEffectEntry> = hud
            .entries
            .iter()
            .filter(|e| effect_icon_visible(e.remaining_ticks))
            .take(MAX_STATUS_EFFECTS)
            .collect();
        if visible.is_empty() {
            return;
        }
        visible.sort_by_key(|entry| !entry.beneficial);
        // The grid hugs the top-right corner but must stay clear of the
        // debug-left lane reserved before any claims existed. Columns
        // shrink to fit; entries past two rows are dropped so the grid
        // never grows taller than the vanilla two-row layout.
        let avail = self.w - 2 * EDGE - self.top_left_reserve;
        let per_row = (avail / EFFECT_CELL_W).clamp(0, STATUS_EFFECTS_PER_ROW as i32) as usize;
        if per_row == 0 {
            return;
        }
        let shown = visible.len().min(per_row * 2);
        let rows = shown.div_ceil(per_row);
        let grid_w = per_row as i32 * EFFECT_CELL_W;
        let grid_h = rows as i32 * EFFECT_CELL_H;
        let x0 = self.w - EDGE - grid_w;
        let y0 = EDGE;
        // +1 right covers the duration text's drop shadow on the last
        // cell (the grid hugs the viewport edge).
        self.claim("status_effects", x0, y0, grid_w + 1, grid_h);
        for (i, entry) in visible.iter().take(shown).enumerate() {
            let col = i % per_row;
            let row = i / per_row;
            let cx = x0 + col as i32 * EFFECT_CELL_W;
            let cy = y0 + row as i32 * EFFECT_CELL_H;
            let tint = if entry.beneficial {
                palette::AIR
            } else {
                palette::DANGER
            };
            // Icon: tinted cell with a lighter core.
            self.fill(cx, cy, 8, 8, tint.with_alpha(220));
            self.fill(cx + 1, cy + 1, 6, 6, palette::TEXT_FOCUSED);
            // Amplifier pips (level II+) along the icon's bottom edge.
            let pips = usize::from(entry.amplifier).min(4);
            for p in 0..pips {
                self.fill(
                    cx + p as i32 * 2,
                    cy + 6,
                    2,
                    2,
                    palette::TEXT,
                );
            }
            let dur = effect_duration_label(entry.remaining_ticks);
            self.shadow(cx + 10, cy + 1, 1, palette::TEXT_DIM, &dur);
        }
    }

    fn debug_with_options(
        &mut self,
        dbg: &F3DebugOverlay,
        options: Option<&crate::vanilla_options::VanillaOptions>,
    ) {
        if !dbg.enabled {
            return;
        }
        let reduced = options.is_some_and(|o| o.reduced_debug_info);
        // Right column drops below the status-effect grid when both are
        // present (they share the top-right corner).
        let right_y = self
            .claim_bottom("status_effects")
            .map(|b| (b + 2).max(DEBUG_EDGE))
            .unwrap_or(DEBUG_EDGE);
        let left: Vec<&str> = self
            .debug_left
            .iter()
            .filter(|line| !reduced || !is_reduced_debug_hidden_line(line))
            .map(String::as_str)
            .collect();
        // Both columns are clipped by measured pixel width — never by a fixed
        // 8 px cell — so a full Vanilla line survives and the two columns can
        // never reach each other (see `DebugColumns`).
        let columns = DebugColumns::build(&left, self.debug_right, self.w, self.h, right_y);
        if columns.left.is_empty() && columns.right.is_empty() {
            return;
        }
        // Vanilla paints a line's plate immediately before the line's own text,
        // so the plate always sits behind the glyphs it backs.
        for (i, line) in columns.left.iter().enumerate() {
            let y = DEBUG_EDGE + i as i32 * DEBUG_ROW_H;
            let w = crate::draw::text_width(line, 1) as i32;
            self.fill(DEBUG_EDGE - 1, y - 1, w + 2, DEBUG_ROW_H, DEBUG_BACK);
            self.emit(DEBUG_EDGE, y, 1, DEBUG_TEXT, line);
        }
        let left_w = columns.left_width();
        if left_w > 0 {
            self.claim(
                "debug.left",
                DEBUG_EDGE - 1,
                DEBUG_EDGE - 1,
                left_w + 2,
                DebugColumns::stack_h(columns.left.len()),
            );
        }
        // Vanilla right-aligns *each* line to `guiWidth - 2`, not the column to
        // its widest line, so the plates form a ragged left edge exactly as the
        // game's do.
        for (i, line) in columns.right.iter().enumerate() {
            let y = columns.right_y + i as i32 * DEBUG_ROW_H;
            let w = crate::draw::text_width(line, 1) as i32;
            let x = (self.w - DEBUG_EDGE - w).max(0);
            self.fill(x - 1, y - 1, w + 2, DEBUG_ROW_H, DEBUG_BACK);
            self.emit(x, y, 1, DEBUG_TEXT, line);
        }
        let right_w = columns.right_width();
        if right_w > 0 {
            self.claim(
                "debug.right",
                self.w - DEBUG_EDGE - 1 - right_w,
                columns.right_y - 1,
                right_w + 2,
                DebugColumns::stack_h(columns.right.len()),
            );
        }
    }
}

/// Custom Megu branding is opt-in, matching the title-screen contract
/// (`MEGU_CUSTOM_BRANDING=1` in `client-gpu::title_branding`): by default the
/// debug overlay shows the player's own edition, never Megu's.
/// Vanilla 1.21.1 `DebugScreenOverlay.showReducedDebugInfo()`: hides
/// world-coordinate, chunk, facing, biome, light, and targeted-block lines
/// while keeping version, FPS, memory, and hardware diagnostics visible.
pub fn is_reduced_debug_hidden_line(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with("XYZ:")
        || trimmed.starts_with("Block:")
        || trimmed.starts_with("Chunk:")
        || trimmed.starts_with("Facing:")
        || trimmed.starts_with("Biome:")
        || trimmed.starts_with("Light:")
        || trimmed.starts_with("Client Light:")
        || trimmed.starts_with("Looking at")
}

fn custom_branding_enabled() -> bool {
    std::env::var("MEGU_CUSTOM_BRANDING").is_ok_and(|value| value == "1")
}

/// First line of the left debug column.
///
/// Vanilla owner: `DebugScreenOverlay` renders
/// `"Minecraft " + version + " (" + versionType + ")"` — the parenthesised
/// slot is the *game version type* (`release`/`snapshot`), never a product
/// name. Megu owner: this function. Until the jar's `version.json` type is
/// ingested, an unbranded client renders the version alone rather than
/// borrowing vanilla's edition slot for Megu; `MEGU_CUSTOM_BRANDING=1` puts
/// Megu in that slot explicitly.
fn version_line(version: &str, branded: bool) -> String {
    let version = clip_cells(version, 16);
    if branded {
        format!("Minecraft {version} (Megu)")
    } else {
        format!("Minecraft {version}")
    }
}

/// Left debug column lines (vanilla 1.21.1 order).
fn debug_left_lines(d: &F3DebugOverlay) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(v) = &d.client_version {
        lines.push(version_line(v, custom_branding_enabled()));
    }
    if let Some(fps) = d.fps.filter(|v| v.is_finite() && *v >= 0.0) {
        let mut line = format!("{fps:.0} fps");
        if let Some(ms) = d.frame_ms.filter(|v| v.is_finite() && *v >= 0.0) {
            line.push_str(&format!(" ({ms:.1} ms)"));
        }
        lines.push(line);
    }
    if let (Some(rendered), Some(total)) = (d.visible_sections, d.total_sections) {
        // Vanilla `LevelRenderer.getSectionStatistics` (`gex.g`):
        // `String.format("C: %d/%d %sD: %d, %s", rendered, total,
        // smartCull ? "(s)" : "", lastViewDistance, dispatcherStats)`.
        let smart = if d.section_smart_cull.unwrap_or(false) {
            "(s)"
        } else {
            ""
        };
        let dist = d.render_distance.map_or("?".to_string(), |v| v.to_string());
        let stats = d.section_dispatch_stats.as_deref().unwrap_or("null");
        lines.push(format!("C: {rendered}/{total} {smart}D: {dist}, {stats}"));
        // `L:` is not part of vanilla's C line; keep it as its own line.
        if let Some(loaded) = d.loaded_chunks {
            lines.push(format!("L: {loaded}"));
        }
    } else if d.visible_sections.is_some() || d.total_sections.is_some() {
        let mut line = format!(
            "C: {} / {}",
            d.visible_sections
                .map_or("?".to_string(), |v| v.to_string()),
            d.total_sections.map_or("?".to_string(), |v| v.to_string())
        );
        if let Some(dist) = d.render_distance {
            line.push_str(&format!("  D: {dist}"));
        }
        if let Some(loaded) = d.loaded_chunks {
            line.push_str(&format!(", L: {loaded}"));
        }
        lines.push(line);
    } else if let Some(dist) = d.render_distance {
        lines.push(format!("D: {dist}"));
    }
    if let Some(n) = d.entity_count {
        lines.push(format!("E: {n}"));
    }
    if let Some(dim) = &d.dimension {
        lines.push(clip_cells(dim, 40));
    }
    if let Some(p) = d.position {
        if p.iter().all(|v| v.is_finite()) {
            lines.push(format!("XYZ: {:.3} / {:.5} / {:.3}", p[0], p[1], p[2]));
        }
    }
    let block = d.block_pos.or_else(|| {
        d.position.filter(|p| p.iter().all(|v| v.is_finite())).map(|p| {
            [
                p[0].floor() as i32,
                p[1].floor() as i32,
                p[2].floor() as i32,
            ]
        })
    });
    if let Some(b) = block {
        let rel = |v: i32| v.rem_euclid(16);
        lines.push(format!(
            "Block: {} {} {} [{} {} {}]",
            b[0],
            b[1],
            b[2],
            rel(b[0]),
            rel(b[1]),
            rel(b[2])
        ));
    }
    if let Some((cx, cz)) = d.chunk {
        let mut line = format!("Chunk: {cx}");
        if let Some(y) = d.section_y {
            line.push_str(&format!(" {y}"));
        } else {
            line.push_str(" ?");
        }
        lines.push(format!(
            "{line} {cz} in {} {}",
            cx.div_euclid(32),
            cz.div_euclid(32)
        ));
    }
    if d.facing.is_some() || d.look_deg.is_some() {
        let mut line = "Facing:".to_string();
        if let Some(facing) = &d.facing {
            line.push_str(&format!(" {}", clip_cells(facing, 24)));
        }
        if let Some(axis) = &d.facing_axis {
            line.push_str(&format!(" ({})", clip_cells(axis, 28)));
        }
        if let Some([yaw, pitch]) = d.look_deg {
            if yaw.is_finite() && pitch.is_finite() {
                line.push_str(&format!(" ({yaw:.1} / {pitch:.1})"));
            }
        }
        lines.push(line);
    }
    if d.sky_light.is_some() || d.block_light.is_some() {
        let sky = d.sky_light.unwrap_or(0);
        let block = d.block_light.unwrap_or(0);
        lines.push(format!(
            "Client Light: {} ({} sky, {} block)",
            sky.max(block),
            d.sky_light.map_or("?".to_string(), |v| v.to_string()),
            d.block_light.map_or("?".to_string(), |v| v.to_string())
        ));
    }
    if let Some(biome) = &d.biome {
        lines.push(format!("Biome: {}", clip_cells(biome, 40)));
    }
    if let Some((x, y, z, id)) = &d.target_block {
        lines.push(format!(
            "Targeted Block: {x}, {y}, {z} ({})",
            clip_cells(id, 40)
        ));
    }
    if let Some(target) = &d.target_entity {
        lines.push(format!(
            "Targeted Entity: {}",
            clip_cells(target, 32)
        ));
    }
    // Megu-only renderer diagnostics — only populated by embedders that
    // opt in, so the vanilla preset stays byte-identical.
    for line in &d.megu_debug_lines {
        lines.push(clip_cells(line, 48));
    }
    lines
}

/// Right debug column lines: platform / GPU / memory / render settings.
fn debug_right_lines(d: &F3DebugOverlay) -> Vec<String> {
    let mut lines = Vec::new();
    if custom_branding_enabled() {
        match &d.os {
            Some(os) => lines.push(format!("Megu Native Rust ({})", clip_cells(os, 24))),
            None => lines.push("Megu Native Rust".to_string()),
        }
    } else if let Some(os) = &d.os {
        // Vanilla `DebugScreenOverlay` prints the operating-system line here.
        lines.push(clip_cells(os, 24));
    }
    if d.memory_used_mb.is_some() || d.memory_total_mb.is_some() {
        lines.push(format!(
            "Mem: {} / {} MB",
            d.memory_used_mb.map_or("?".to_string(), |v| v.to_string()),
            d.memory_total_mb.map_or("?".to_string(), |v| v.to_string())
        ));
    }
    if let Some((w, h)) = d.display {
        let mut line = format!("Display: {w}x{h}");
        if let Some(backend) = &d.backend {
            line.push_str(&format!(" ({})", clip_cells(backend, 16)));
        }
        lines.push(line);
    }
    if let Some(gpu) = &d.gpu {
        lines.push(format!("GPU: {}", clip_cells(gpu, 40)));
    }
    if let Some(scale) = d.render_scale.filter(|v| v.is_finite() && *v > 0.0) {
        lines.push(format!("Render Scale: {scale:.2}"));
    }
    if let Some(shadows) = d.shadows {
        lines.push(format!("Shadows: {}", if shadows { "on" } else { "off" }));
    }
    lines
}

// ---------------------------------------------------------------------------
// F3 debug column geometry (Vanilla `DebugScreenOverlay`, `fiu`)
// ---------------------------------------------------------------------------
//
// Vanilla 1.21.1 lays the debug screen out as two independent columns, each
// line backed by its own plate:
//
// ```text
// int y = 2;
// for (String line : leftText) {
//     int w = font.width(line);
//     guiGraphics.fill(1, y - 1, 1 + w + 2, y + 9, 0x90505050);
//     guiGraphics.drawString(font, line, 2, y, 0xE0E0E0, false);
//     y += 9;
// }
// for (String line : rightText) {
//     int w = font.width(line);
//     int x = guiWidth - 2 - w;
//     guiGraphics.fill(x - 1, y - 1, x + w + 1, y + 9, 0x90505050);
//     guiGraphics.drawString(font, line, x, y, 0xE0E0E0, false);
//     y += 9;
// }
// ```
//
// Vanilla never shortens a line; the only thing Megu has to add is a guarantee
// that the two columns — and the widgets anchored around them — stay disjoint.
// That guarantee is the pixel budgets below, and they are why the columns clip
// by measured advance instead of by a fixed 8 px cell.

/// Pixel budget of the F3 right column. Vanilla clips nothing, so a column may
/// spend half the free width (less the inter-column gap) before this client
/// shortens it — roughly 38 proportional characters at 426 logical px, where
/// the old fixed 8 px cell budget allowed 25 and then appended `...`.
fn debug_right_budget(w: i32) -> i32 {
    ((w - 2 * DEBUG_EDGE - DEBUG_COL_GAP) / 2).max(1)
}

/// Pixel budget of the F3 left column: whatever the right column leaves inside
/// `w - 2 * DEBUG_EDGE`, less the inter-column gap. With no right column that
/// is the whole free width.
fn debug_left_budget(w: i32, right_w: i32) -> i32 {
    (w - 2 * DEBUG_EDGE - DEBUG_COL_GAP - right_w).max(1)
}

/// Lines one F3 column can hold from `top` before the actionbar band, capped at
/// [`MAX_DEBUG_LINES`].
fn debug_row_budget(h: i32, top: i32) -> usize {
    let rows = (h - ACTIONBAR_LIFT - DEBUG_EDGE - top) / DEBUG_ROW_H;
    (rows.max(0) as usize).min(MAX_DEBUG_LINES)
}

/// Widest already-clipped column line, in scale-1 px.
fn widest_line(lines: &[String]) -> i32 {
    lines
        .iter()
        .map(|line| crate::draw::text_width(line, 1) as i32)
        .max()
        .unwrap_or(0)
}

/// Measured width of `text` clipped to `budget_px` — the exact advance the
/// overlay will paint, so a column's claim covers the pixels it draws.
fn clip_width(text: &str, budget_px: i32) -> i32 {
    crate::draw::text_width(&clip_px(text, budget_px), 1) as i32
}

/// Clipped width of the F3 right column for a `w`-wide viewport.
///
/// Deliberately independent of the viewport height: the top-left reserve is
/// computed before any claim exists and cannot know how many right-hand rows
/// will fit, so the width it derives has to be the same one the draw pass uses
/// or the status-effect grid could be reserved too narrow and collide.
fn debug_right_width(right: &[String], w: i32) -> i32 {
    let budget = debug_right_budget(w);
    right
        .iter()
        .take(MAX_DEBUG_LINES)
        .map(|line| clip_width(line, budget))
        .max()
        .unwrap_or(0)
}

/// The F3 overlay's two clipped columns for one frame, plus the y the right
/// column starts at.
///
/// This is the single owner of the debug screen's horizontal budget: the draw
/// pass, the top-left reserve the status-effect grid keeps clear of, and
/// [`HudWidgetsRenderer::debug_right_column_bottom`] all read it, so they cannot
/// disagree about where a column ends.
struct DebugColumns {
    left: Vec<String>,
    right: Vec<String>,
    right_y: i32,
}

impl DebugColumns {
    /// Clip both columns for a `w`×`h` logical viewport whose right column
    /// starts at `right_y`. `left` is already reduced-info filtered.
    fn build(left: &[&str], right: &[String], w: i32, h: i32, right_y: i32) -> Self {
        let right_w = debug_right_width(right, w);
        let left_budget = debug_left_budget(w, right_w);
        let right_budget = debug_right_budget(w);
        // A line clipped to nothing paints neither plate nor glyph, exactly as
        // Vanilla's empty line does, so it is dropped before the plate pass.
        let right: Vec<String> = right
            .iter()
            .take(debug_row_budget(h, right_y))
            .map(|line| clip_px(line, right_budget))
            .filter(|line| !line.is_empty())
            .collect();
        let left: Vec<String> = left
            .iter()
            .take(debug_row_budget(h, DEBUG_EDGE))
            .map(|line| clip_px(line, left_budget))
            .filter(|line| !line.is_empty())
            .collect();
        Self {
            left,
            right,
            right_y,
        }
    }

    fn left_width(&self) -> i32 {
        widest_line(&self.left)
    }

    fn right_width(&self) -> i32 {
        widest_line(&self.right)
    }

    /// Vertical span of `rows` plates stacked from a column's top — Vanilla's
    /// `9 * rows`, starting one pixel above the first line.
    fn stack_h(rows: usize) -> i32 {
        rows as i32 * DEBUG_ROW_H
    }
}

/// Logical px reserved at the top-left edge for the debug column's claim (plate
/// pad + inter-column gap), or 0 when the column will not render. Computed
/// before any claims exist so the status-effect grid can keep clear; it derives
/// its width from the same [`DebugColumns`] budget the draw pass uses, so it may
/// overestimate (height-truncated tail lines) but never underestimate the drawn
/// claim.
fn debug_left_reserve(left: &[String], right: &[String], w: i32) -> i32 {
    if left.is_empty() {
        return 0;
    }
    let left_budget = debug_left_budget(w, debug_right_width(right, w));
    let left_w = left
        .iter()
        .take(MAX_DEBUG_LINES)
        .map(|line| clip_width(line, left_budget))
        .max()
        .unwrap_or(0);
    if left_w == 0 {
        0
    } else {
        left_w + 2 + DEBUG_COL_GAP
    }
}

// ---------------------------------------------------------------------------
// Widget: bossbars (top-center stack)
// ---------------------------------------------------------------------------

impl Ctx<'_> {
    fn bossbars(&mut self, bars: &[BossBarEntry]) {
        let bars: Vec<&BossBarEntry> = bars.iter().take(MAX_BOSSBARS).collect();
        if bars.is_empty() {
            return;
        }
        let n = bars.len() as i32;
        let stack_h = n * BOSS_PITCH;
        let (sx0, sx1) = self.free_span(EDGE, EDGE + stack_h);
        let bw = (sx1 - sx0 - 8).min(BOSS_W_MAX);
        if bw < 24 {
            return;
        }
        let cx = self.w / 2;
        let bar_x = (cx - bw / 2).clamp(sx0 + 2, (sx1 - 2 - bw).max(sx0 + 2));
        let name_cells = ((bw - 4) / 8).max(1) as usize;
        for (i, bar) in bars.iter().enumerate() {
            let y = EDGE + i as i32 * BOSS_PITCH;
            let title = clip_cells(&bar.title, name_cells);
            // Center the name over the bar (not the viewport) so it
            // stays inside the free span.
            let tw = crate::draw::text_width(&title, 1) as i32;
            let tx = (bar_x + bw / 2 - tw / 2).clamp(bar_x + 1, (bar_x + bw - 1 - tw).max(bar_x + 1));
            self.shadow(tx, y, 1, palette::TEXT, &title);
            let by = y + 9;
            self.progress(bar_x, by, bw, 5, bar.fraction, bar.color.color());
            // Division notches: evenly spaced 1-px ticks inside the bar.
            let notches = usize::from(bar.notches).min(20);
            for k in 1..=notches {
                let nx = bar_x + (bw as i64 * k as i64 / (notches as i64 + 1)) as i32;
                self.fill(nx, by, 1, 5, palette::SLOT_INNER_DARK);
            }
        }
        self.claim("bossbars", bar_x, EDGE, bw, stack_h);
    }
}

// ---------------------------------------------------------------------------
// Widget: vitals (bottom-center, above the hotbar reservation)
// ---------------------------------------------------------------------------

/// One 8×8 icon cell: dark backing plus a left-to-right fill of `frac`.
fn icon_cell(ctx: &mut Ctx<'_>, x: i32, y: i32, frac: f32, color: UiColor) {
    ctx.fill(x, y, 8, 8, ICON_BACK);
    let fw = (8.0 * unit_frac(frac)) as i32;
    if fw > 0 {
        ctx.fill(x, y, fw, 8, color);
    }
}

/// `ceil(value / per_icon)` icons, clamped to `0..=max_icons`.
fn icon_count(value: f32, per_icon: f32, max_icons: i32) -> i32 {
    if !value.is_finite() || value <= 0.0 {
        return 0;
    }
    ((value / per_icon).ceil() as i32).clamp(0, max_icons)
}

impl Ctx<'_> {
    fn auxiliary_with_options(
        &mut self,
        state: &HudAuxiliaryState,
        options: Option<&crate::vanilla_options::VanillaOptions>,
    ) {
        let max_health = finite_or(state.mount_max_health, 0.0).max(0.0);
        let health = finite_or(state.mount_health, 0.0).clamp(0.0, max_health);
        let hearts = icon_count(max_health, 2.0, 10);
        if hearts > 0 {
            let x0 = (self.w / 2 - hearts * 4).max(EDGE);
            let y = self.h - HOTBAR_RESERVE - 16;
            let color = if state.damage_flash {
                palette::DANGER
            } else {
                palette::HEALTH
            };
            for i in 0..hearts {
                let fill = ((health - i as f32 * 2.0) / 2.0).clamp(0.0, 1.0);
                icon_cell(self, x0 + i * 8, y, fill, color);
            }
            self.claim("mount_hearts", x0, y, hearts * 8, 8);
        }

        let jump = unit_frac(state.jump_charge);
        if jump > 0.0 {
            let width = 90;
            let x = self.w / 2 - width / 2;
            let y = self.h - HOTBAR_RESERVE - 28;
            self.progress(x, y, width, 4, jump, palette::XP);
            self.claim("mount_jump_charge", x, y, width, 4);
        }

        let (mode, main_hand_right) = match options {
            Some(opts) => (opts.attack_indicator, opts.main_hand_right),
            None => (crate::vanilla_options::ATTACK_INDICATOR_CROSSHAIR, true),
        };
        match resolve_attack_indicator(self.w, self.h, state.attack_cooldown, mode, main_hand_right)
        {
            AttackIndicatorLayout::Hidden => {}
            AttackIndicatorLayout::Crosshair { rect, fill } => {
                self.progress(rect.x, rect.y, rect.w as i32, rect.h as i32, fill, palette::ACCENT);
                self.claim("attack_cooldown", rect.x, rect.y, rect.w as i32, rect.h as i32);
            }
            AttackIndicatorLayout::Hotbar(gauge) => {
                self.fill(
                    gauge.background.x,
                    gauge.background.y,
                    gauge.background.w as i32,
                    gauge.background.h as i32,
                    ROW_BACK,
                );
                if gauge.progress.h > 0 {
                    self.fill(
                        gauge.progress.x,
                        gauge.progress.y,
                        gauge.progress.w as i32,
                        gauge.progress.h as i32,
                        palette::ACCENT,
                    );
                }
                self.claim(
                    "attack_cooldown",
                    gauge.background.x,
                    gauge.background.y,
                    gauge.background.w as i32,
                    gauge.background.h as i32,
                );
            }
        }
    }

    fn vitals(&mut self, v: &VitalsState) {
        let hotbar_top = self.h - HOTBAR_RESERVE;
        let cx = self.w / 2;
        let hb_left = cx - HOTBAR_W / 2;
        let hb_right = hb_left + HOTBAR_W;
        let mut left_top = i32::MAX;
        let mut left_bottom = i32::MIN;
        let mut left_x0 = i32::MAX;
        let mut right_top = i32::MAX;
        let mut right_bottom = i32::MIN;
        let mut right_x1 = i32::MIN;

        if v.show_vitals {
            // --- Left column: hearts (+absorption), armor -------------
            let max_health = {
                let m = finite_or(v.max_health, 20.0);
                if m > 0.0 {
                    m
                } else {
                    20.0
                }
            };
            let health = finite_or(v.health, 0.0).clamp(0.0, max_health);
            let absorption = finite_or(v.absorption, 0.0).max(0.0);
            let heart_icons = icon_count(max_health, 2.0, 10);
            let abs_icons = icon_count(absorption, 2.0, 10);
            let hearts_y = hotbar_top - 16;
            if heart_icons + abs_icons > 0 {
                let row_right = hb_left - 4;
                let total = heart_icons + abs_icons;
                let row_x = row_right - total * 8;
                for i in 0..heart_icons {
                    let frac = ((health - i as f32 * 2.0) / 2.0).clamp(0.0, 1.0);
                    icon_cell(self, row_x + i * 8, hearts_y, frac, v.heart_style.color());
                }
                for i in 0..abs_icons {
                    let frac = ((absorption - i as f32 * 2.0) / 2.0).clamp(0.0, 1.0);
                    icon_cell(
                        self,
                        row_x + (heart_icons + i) * 8,
                        hearts_y,
                        frac,
                        palette::ABSORPTION,
                    );
                }
                left_top = left_top.min(hearts_y);
                left_bottom = left_bottom.max(hearts_y + 8);
                left_x0 = left_x0.min(row_x);
            }
            // Armor row: 2 points per icon, proportional (empty at 0).
            let armor = f32::from(v.armor.min(20));
            let armor_icons = icon_count(armor, 2.0, 10);
            if armor_icons > 0 {
                let armor_y = hotbar_top - 26;
                let row_right = hb_left - 4;
                let row_x = row_right - armor_icons * 8;
                for i in 0..armor_icons {
                    let frac = ((armor - i as f32 * 2.0) / 2.0).clamp(0.0, 1.0);
                    icon_cell(self, row_x + i * 8, armor_y, frac, palette::ARMOR);
                }
                left_top = left_top.min(armor_y);
                left_bottom = left_bottom.max(armor_y + 8);
                left_x0 = left_x0.min(row_x);
            }

            // --- Right column: food (+saturation), air ---------------
            let food_y = hotbar_top - 16;
            let food = f32::from(v.food.min(20));
            let food_icons = icon_count(food, 2.0, 10);
            if food_icons > 0 {
                let row_x = hb_right + 4;
                let saturation = finite_or(v.saturation, 0.0).max(0.0);
                for i in 0..food_icons {
                    let x = row_x + i * 8;
                    let frac = ((food - i as f32 * 2.0) / 2.0).clamp(0.0, 1.0);
                    icon_cell(self, x, food_y, frac, palette::HUNGER);
                    // Saturation overlay: same half-unit scale as food.
                    let sat = ((saturation - i as f32 * 2.0) / 2.0).clamp(0.0, 1.0);
                    let sw = (8.0 * sat) as i32;
                    if sw > 0 {
                        self.fill(x, food_y + 6, sw, 2, palette::TEXT);
                    }
                }
                right_top = right_top.min(food_y);
                right_bottom = right_bottom.max(food_y + 8);
                right_x1 = right_x1.max(row_x + food_icons * 8);
            }
            // Air bubbles: only while the supply is depleted (vanilla
            // hides a full bar), 30 units per bubble.
            let max_air = u32::from(v.max_air);
            let air = u32::from(v.air).min(max_air);
            if max_air > 0 && air < max_air {
                let bubbles = max_air.div_ceil(30).min(10) as i32;
                let air_y = hotbar_top - 26;
                let row_x = hb_right + 4;
                for i in 0..bubbles {
                    let frac =
                        ((air as i32 - i * 30).max(0) as f32 / 30.0).clamp(0.0, 1.0);
                    icon_cell(self, row_x + i * 8, air_y, frac, palette::AIR);
                }
                right_top = right_top.min(air_y);
                right_bottom = right_bottom.max(air_y + 8);
                right_x1 = right_x1.max(row_x + bubbles * 8);
            }
        }

        if left_top != i32::MAX {
            self.claim(
                "vitals.left",
                left_x0,
                left_top,
                hb_left - 4 - left_x0,
                left_bottom - left_top,
            );
        }
        if right_top != i32::MAX {
            self.claim(
                "vitals.right",
                hb_right + 4,
                right_top,
                right_x1 - (hb_right + 4),
                right_bottom - right_top,
            );
        }

        // XP bar + level: drawn in every game mode that has XP, above
        // the hotbar reservation.
        let xp_frac = unit_frac(v.xp_progress);
        let show_xp = v.xp_level > 0 || xp_frac > 0.0;
        if show_xp {
            let bar_y = hotbar_top - 5;
            let bar_x = cx - XP_BAR_W / 2;
            self.progress(bar_x, bar_y, XP_BAR_W, 3, xp_frac, palette::XP);
            let mut x0 = bar_x;
            let mut x1 = bar_x + XP_BAR_W;
            let mut y0 = bar_y;
            let mut y1 = bar_y + 3;
            if v.xp_level > 0 {
                let level = v.xp_level.to_string();
                let tw = crate::draw::text_width(&level, 1) as i32;
                let tx = cx - tw / 2;
                let ty = bar_y - 9;
                self.text(tx, ty, 1, palette::XP, &level);
                x0 = x0.min(tx);
                x1 = x1.max(tx + tw);
                y0 = y0.min(ty);
                y1 = y1.max(ty + 8);
            }
            self.claim("vitals.xp", x0, y0, x1 - x0, y1 - y0);
        }
    }
}

// ---------------------------------------------------------------------------
// Widget: title / subtitle / actionbar
// ---------------------------------------------------------------------------

impl Ctx<'_> {
    /// Title + subtitle block: vertically centered around `h/3`, moved
    /// below any claim it would intersect (e.g. a tall tab list).
    fn title_block(&mut self, overlay: &TitleOverlay) {
        let title = overlay.title.as_ref().filter(|t| t.is_visible());
        let subtitle = overlay.subtitle.as_ref().filter(|t| t.is_visible());
        if title.is_none() && subtitle.is_none() {
            return;
        }
        let title_h = if title.is_some() { 16 } else { 0 };
        let gap = if title.is_some() && subtitle.is_some() { 4 } else { 0 };
        let sub_h = if subtitle.is_some() { 8 } else { 0 };
        let block_h = title_h + gap + sub_h;
        // Width in *pixels*: title is scale-2 (16 px cells), subtitle
        // scale-1 — clip each to its own cell budget first.
        let title_cells = ((self.w - 2 * EDGE) / 16).max(0) as usize;
        let sub_cells = ((self.w - 2 * EDGE) / 8).max(0) as usize;
        let block_w = title
            .map(|t| crate::draw::text_cells(&clip_cells(&t.text, title_cells)) * 16)
            .unwrap_or(0)
            .max(
                subtitle
                    .map(|t| crate::draw::text_cells(&clip_cells(&t.text, sub_cells)) * 8)
                    .unwrap_or(0),
            ) as i32;
        let cx = self.w / 2;
        let center_y = self.h / 3;
        let x0 = (cx - block_w / 2).max(0);
        let x1 = (cx + block_w / 2).min(self.w);
        let Some(top) = self.fit_vertical(center_y, block_h, x0, x1, EDGE, self.h - EDGE) else {
            return;
        };
        let mut y = top;
        if let Some(t) = title {
            let alpha = (t.alpha() * 255.0) as u8;
            self.ctext(cx, y, 2, palette::TEXT.with_alpha(alpha), &clip_cells(&t.text, title_cells));
            y += title_h + gap;
        }
        if let Some(t) = subtitle {
            let alpha = (t.alpha() * 255.0) as u8;
            self.ctext(cx, y, 1, palette::TEXT.with_alpha(alpha), &clip_cells(&t.text, sub_cells));
        }
        // +1 covers the drop shadow's right/bottom pixel.
        self.claim("title", x0, top, block_w + 1, block_h + 1);
    }

    /// Actionbar: one centered line in the band above the vitals. When
    /// `options.background_for_chat_only` is `false`, paints a translucent
    /// text backdrop scaled by `text_background_opacity`.
    fn actionbar_with_options(
        &mut self,
        actionbar: Option<&TimedText>,
        options: Option<&crate::vanilla_options::VanillaOptions>,
    ) {
        let Some(t) = actionbar.filter(|t| t.is_visible()) else {
            return;
        };
        let cells = ((self.w - 2 * EDGE) / 8).max(0) as usize;
        let text = clip_cells(&t.text, cells);
        if text.is_empty() {
            return;
        }
        let alpha = (t.alpha() * 255.0) as u8;
        let tw = crate::draw::text_width(&text, 1) as i32;
        let cx = self.w / 2;
        let y = self.h - ACTIONBAR_LIFT;
        let x = (cx - tw / 2).clamp(EDGE, (self.w - EDGE - tw).max(EDGE));
        if let Some(opts) = options {
            let bg_alpha = crate::sign_and_chat::non_chat_background_alpha(opts);
            if bg_alpha > 0.0 {
                let a = (bg_alpha * t.alpha() * 255.0).round().clamp(0.0, 255.0) as u8;
                if a > 0 {
                    self.fill(x - 2, y - 1, tw + 5, ROW_H, ROW_BACK.with_alpha(a));
                }
            }
        }
        self.shadow(x, y, 1, palette::TEXT.with_alpha(alpha), &text);
        // +1 covers the drop shadow's right/bottom pixel.
        self.claim("actionbar", x, y, tw + 1, 9);
    }
}

// ---------------------------------------------------------------------------
// Widget: tab player list
// ---------------------------------------------------------------------------

/// Vanilla 5-bar latency indicator (same thresholds as `layout.rs`).
fn ping_bars(ctx: &mut Ctx<'_>, x: i32, y: i32, ping_ms: u16) {
    let lit = match ping_ms {
        0..=60 => 5,
        61..=120 => 4,
        121..=160 => 3,
        161..=300 => 2,
        _ => 1,
    };
    for i in 0..5i32 {
        let bh = 2 + i;
        let color = if i < lit {
            palette::ACCENT
        } else {
            palette::TEXT_DARK
        };
        ctx.fill(x + i * 5, y + 8 - bh, 3, bh, color);
    }
}

impl Ctx<'_> {
    fn tab_list(&mut self, list: &TabPlayerList) {
        if !list.visible {
            return;
        }
        let entries: Vec<&TabPlayerEntry> = list
            .entries
            .iter()
            .filter(|e| e.listed)
            .take(MAX_TAB_ENTRIES)
            .collect();
        if entries.is_empty() {
            return;
        }
        let n = entries.len();
        let mut cols = n.div_ceil(TAB_ROWS_PER_COLUMN).clamp(1, MAX_TAB_COLUMNS);
        let mut rows = n.div_ceil(cols).min(TAB_ROWS_PER_COLUMN);
        let tab_top = self
            .claim_bottom("bossbars")
            .map(|b| b + 4)
            .unwrap_or(EDGE);
        // Width budget: the free horizontal span across the tallest
        // possible grid band, minus breathing room.
        let band_bot = (tab_top + TAB_ROWS_PER_COLUMN as i32 * ROW_H + 4).min(self.h);
        let (sx0, sx1) = self.free_span(tab_top, band_bot);
        let span_w = sx1 - sx0;
        if span_w < 48 {
            return;
        }
        // Widest sanitized name (in cells) per column under a
        // `rows`-tall column-major assignment over the first `limit`
        // entries (entries past `limit` are not displayed).
        let name_cells_for = |cols: usize, rows: usize, limit: usize| -> i32 {
            let mut widest = 0i32;
            for c in 0..cols {
                let mut m = 0i32;
                for (i, e) in entries.iter().enumerate().take(limit) {
                    if i / rows == c {
                        let cells = crate::draw::text_cells(&clip_cells(&e.name, MAX_LABEL_CELLS)) as i32;
                        m = m.max(cells);
                    }
                }
                widest = widest.max(m);
            }
            widest
        };
        let span_budget = span_w - 4;
        let mut name_cells = name_cells_for(cols, rows, n);
        // Shrink columns until the grid fits the free span.
        loop {
            let allowed = ((span_budget / cols as i32 - TAB_COL_EXTRA) / 8).max(1);
            name_cells = name_cells.min(allowed);
            let total_w = (name_cells * 8 + TAB_COL_EXTRA) * cols as i32;
            if total_w <= span_budget || cols <= 1 {
                break;
            }
            cols -= 1;
            rows = n.div_ceil(cols).min(TAB_ROWS_PER_COLUMN);
            name_cells = name_cells_for(cols, rows, n);
        }
        let mut col_w = name_cells * 8 + TAB_COL_EXTRA;
        let mut total_w = col_w * cols as i32;
        if total_w > span_budget {
            return;
        }
        // Rows also yield to claims below (chat input, popup, …): cap the
        // shown count so the grid's bottom stays above them.
        let tab_x = (self.w / 2 - total_w / 2).clamp(sx0 + 2, (sx1 - 2 - total_w).max(sx0 + 2));
        let mut bottom_limit = self.h - EDGE;
        for (_, r) in &self.claims {
            if r.bottom() > tab_top && r.x < tab_x + total_w && r.right() > tab_x {
                bottom_limit = bottom_limit.min(r.y - 3);
            }
        }
        let max_rows = ((bottom_limit - tab_top) / ROW_H).max(0) as usize;
        let shown = n.min(cols * rows).min(cols * max_rows);
        if shown == 0 {
            return;
        }
        rows = shown.div_ceil(cols);
        // Recompute the name budget for the final row count and shown
        // entries, then re-fit the width inside the span.
        name_cells = name_cells_for(cols, rows, shown);
        let allowed = ((span_budget / cols as i32 - TAB_COL_EXTRA) / 8).max(1);
        name_cells = name_cells.min(allowed);
        col_w = name_cells * 8 + TAB_COL_EXTRA;
        total_w = col_w * cols as i32;
        if total_w > span_budget {
            return;
        }
        let tab_x = (self.w / 2 - total_w / 2).clamp(sx0 + 2, (sx1 - 2 - total_w).max(sx0 + 2));
        let grid_h = rows as i32 * ROW_H;
        for (i, entry) in entries.iter().enumerate().take(shown) {
            let c = i / rows;
            let r = i % rows;
            let x = tab_x + c as i32 * col_w;
            let y = tab_top + r as i32 * ROW_H;
            let name = clip_cells(&entry.name, name_cells as usize);
            self.shadow(x + 2, y + 1, 1, palette::TEXT, &name);
            ping_bars(self, x + col_w - 25, y + 1, entry.ping_ms);
        }
        self.claim("tab_list", tab_x, tab_top, total_w, grid_h);
    }
}

// ---------------------------------------------------------------------------
// Widget: scoreboard sidebar (right-center)
// ---------------------------------------------------------------------------

impl Ctx<'_> {
    fn scoreboard(&mut self, sb: &ScoreboardSidebar) {
        let has_title = sb
            .title
            .as_ref()
            .is_some_and(|t| !clip_cells(t, MAX_LABEL_CELLS).is_empty());
        let mut rows: Vec<&ScoreboardEntry> = sb.entries.iter().collect();
        rows.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.label.cmp(&b.label)));
        rows.truncate(MAX_SCOREBOARD_ROWS);
        if !has_title && rows.is_empty() {
            return;
        }
        let label_cells = rows
            .iter()
            .map(|e| crate::draw::text_cells(&clip_cells(&e.label, MAX_LABEL_CELLS)) as i32)
            .max()
            .unwrap_or(0);
        let score_cells = rows
            .iter()
            .map(|e| crate::draw::text_cells(&e.score.to_string()) as i32)
            .max()
            .unwrap_or(0);
        // Measured in the same unit as `label_cells`: a cell, not a character.
        // `chars().count()` charged a full-width title one cell per glyph while
        // the clip budget charges two, so a Japanese objective name sized the
        // panel 8 px per glyph and then had its own clip budget spend 16 px per
        // glyph — the title lost half its characters inside a panel it could
        // have filled.
        let title_cells = if has_title {
            crate::draw::text_cells(&clip_cells(sb.title.as_deref().unwrap_or(""), MAX_LABEL_CELLS))
                as i32
        } else {
            0
        };
        // Row needs label + gap + right-aligned score; title needs its
        // own width. Take the max, then cap to the viewport.
        let content_cells = (label_cells + score_cells + 2).max(title_cells);
        let width = (content_cells * 8 + 8).min(self.w - 2 * EDGE);
        if width < 24 {
            return;
        }
        let x = self.w - EDGE - width;
        let max_rows = rows.len();
        for shown in (0..=max_rows).rev() {
            if shown == 0 && !has_title {
                break;
            }
            let title_h = if has_title { ROW_H } else { 0 };
            let height = 4 + title_h + shown as i32 * ROW_H + 2;
            let Some(top) =
                self.fit_vertical(self.h / 2, height, x, self.w - EDGE, EDGE, self.h - EDGE)
            else {
                continue;
            };
            self.fill(x, top, width, height, palette::TOOLTIP_BG);
            self.border(x, top, width, height, palette::PANEL_BORDER, 1);
            let mut y = top + 2;
            if has_title {
                let title = clip_cells(
                    sb.title.as_deref().unwrap_or(""),
                    ((width - 8) / 8).max(1) as usize,
                );
                self.emit(x + 4, y, 1, palette::TEXT, &title);
                y += ROW_H;
            }
            for entry in rows.iter().take(shown) {
                let label_cap = (((width - 8) / 8) - score_cells - 1).max(1) as usize;
                let label = clip_cells(&entry.label, label_cap);
                self.emit(x + 4, y, 1, palette::TEXT, &label);
                let score = entry.score.to_string();
                let sw = crate::draw::text_width(&score, 1) as i32;
                self.emit(x + width - 4 - sw, y, 1, palette::TEXT_DIM, &score);
                y += ROW_H;
            }
            self.claim("scoreboard", x, top, width, height);
            return;
        }
    }
}

// ---------------------------------------------------------------------------
// Widget: chat input, completion popup, scrollback
// ---------------------------------------------------------------------------

impl Ctx<'_> {
    /// Chat input box + completion popup. Returns the y the scrollback
    /// stack should hang from (`None` when nothing chat-related drew).
    fn chat_chrome_with_options(
        &mut self,
        chat: &ChatInputOverlay,
        options: Option<&crate::vanilla_options::VanillaOptions>,
    ) -> Option<i32> {
        let mut anchor = None;
        if chat.open {
            let hb_left = self.w / 2 - HOTBAR_W / 2;
            let box_w = CHAT_INPUT_W_MAX
                .min(hb_left - EDGE - 4)
                .min(self.w - 2 * EDGE);
            if box_w >= 40 {
                let box_x = EDGE;
                let box_y = self.h - ACTIONBAR_LIFT - 2 - CHAT_INPUT_H;
                let box_h = CHAT_INPUT_H;
                self.fill(box_x, box_y, box_w, box_h, palette::TOOLTIP_BG);
                self.border(box_x, box_y, box_w, box_h, palette::PANEL_BORDER, 1);
                // The caret is a *pen* position, so the visible window and its
                // offset come from the measured advance
                // ([`crate::layout::chat_input_window`]) — never a
                // `cursor * 8` cell guess, which stalled the caret in the
                // middle of Japanese text and left the tail of a long line
                // unscrolled and permanently invisible. The prefix is
                // flattened and cell-clipped *without* an ellipsis so the
                // caret offset still indexes it.
                let mut flat = String::with_capacity(chat.text.len());
                flat.extend(chat.text.chars().map(|c| if c.is_control() { ' ' } else { c }));
                let flat = first_chars(&flat, MAX_CHAT_INPUT_CELLS);
                let avail_px = (box_w - 6).max(0) as usize;
                let (visible, caret_px) =
                    crate::layout::chat_input_window(flat, chat.cursor(), avail_px);
                self.emit(box_x + 3, box_y + 1, 1, palette::TEXT, &visible);
                // Caret: 1-px bar at the caret's pen, clamped inside.
                let caret_x = (box_x + 3 + caret_px).min(box_x + box_w - 2);
                self.fill(caret_x, box_y + 2, 1, 6, palette::TEXT);
                self.claim("chat.input", box_x, box_y, box_w, box_h);
                anchor = Some(box_y - 2);
            }
            // Completion popup directly above the input box (or above
            // the actionbar band when the box itself did not fit).
            // Passive `/...` auto-suggestions are gated by
            // `options.auto_suggest_commands`; explicit Tab selection still shows.
            let allow_popup = options.is_none_or(|opts| {
                opts.auto_suggest_commands || !chat.text.starts_with('/')
            });
            if allow_popup && !chat.completions.is_empty() {
                let bottom = anchor.unwrap_or(self.h - ACTIONBAR_LIFT - 2);
                // Popup height is rows*ROW_H + 2, so the row budget must
                // leave room for the 2-px chrome inside the viewport.
                let avail_rows = ((bottom - EDGE - 2) / ROW_H).max(0) as usize;
                let rows = chat
                    .completions
                    .len()
                    .min(MAX_CHAT_COMPLETION_ROWS)
                    .min(avail_rows);
                if rows > 0 {
                    let selected = chat.selected_completion();
                    let mut widest = 0i32;
                    for cand in chat.completions.iter().take(rows) {
                        widest =
                            widest.max(crate::draw::text_cells(&clip_cells(cand, MAX_LABEL_CELLS)) as i32);
                    }
                    let pop_w = (widest * 8 + 8).min(self.w - 2 * EDGE);
                    // Drop rows until the popup clears every earlier
                    // claim (debug columns, vitals on tiny screens).
                    let mut rows = rows;
                    loop {
                        let h = rows as i32 * ROW_H + 2;
                        let t = bottom - h;
                        let r = UiRect::new(EDGE, t, pop_w as u32, h as u32);
                        if rows == 0 || !self.blocked(r) {
                            break;
                        }
                        rows -= 1;
                    }
                    if rows > 0 {
                        let pop_h = rows as i32 * ROW_H + 2;
                        let top = bottom - pop_h;
                        self.fill(EDGE, top, pop_w, pop_h, palette::TOOLTIP_BG);
                        self.border(EDGE, top, pop_w, pop_h, palette::PANEL_BORDER, 1);
                        for (i, cand) in chat.completions.iter().take(rows).enumerate() {
                            let y = top + 1 + i as i32 * ROW_H;
                            if Some(i) == selected {
                                self.fill(
                                    EDGE + 1,
                                    y,
                                    pop_w - 2,
                                    ROW_H - 1,
                                    palette::BUTTON_HOVER,
                                );
                            }
                            let label =
                                clip_cells(cand, ((pop_w - 8) / 8).max(1) as usize);
                            self.emit(EDGE + 4, y + 1, 1, palette::TEXT, &label);
                        }
                        self.claim("chat.completion", EDGE, top, pop_w, pop_h);
                        anchor = Some(top - 2);
                    }
                }
            }
        }
        anchor
    }

    /// Scrollback lines stacked upward from `anchor` (the popup top, or
    /// the input top when no popup drew), each width-capped around
    /// earlier claims and shaped by `VanillaOptions` when supplied.
    fn chat_scrollback_with_options(
        &mut self,
        chat: &ChatInputOverlay,
        anchor: Option<i32>,
        options: Option<&crate::vanilla_options::VanillaOptions>,
    ) {
        if chat.scrollback.is_empty() {
            return;
        }
        let resolved = options.map(|opts| {
            crate::sign_and_chat::ChatRenderOptions::from_vanilla(opts, ROW_H, self.w - EDGE - 6)
        });
        if resolved.is_some_and(|r| r.is_hidden()) {
            return;
        }
        let max_lines = resolved
            .map(|r| r.max_visible_lines(chat.open))
            .unwrap_or(MAX_CHAT_SCROLLBACK_LINES);
        if max_lines == 0 {
            return;
        }
        let row_step = resolved.map(|r| r.line_step_px).unwrap_or(ROW_H).max(1);
        let width_cap = resolved
            .map(|r| r.width_px)
            .unwrap_or(self.w - EDGE - 6);
        let text_color = resolved
            .map(|r| r.text_color(palette::TEXT))
            .unwrap_or(palette::TEXT);
        let bg_color = resolved
            .map(|r| r.background_color(ROW_BACK))
            .unwrap_or(ROW_BACK);

        let bottom = anchor.unwrap_or(self.h - ACTIONBAR_LIFT - 14);
        let released = resolved
            .map(|r| {
                r.released_entries(
                    chat.display_tick,
                    &chat.scrollback_ticks,
                    chat.scrollback.len(),
                )
            })
            .unwrap_or(chat.scrollback.len())
            .min(chat.scrollback.len());
        let mut drawn = 0i32;
        for line in chat.scrollback[..released].iter().rev() {
            if drawn as usize >= max_lines {
                break;
            }
            if resolved.is_some_and(|r| !r.allows_line_with_hidden(line, &chat.hidden_senders)) {
                continue;
            }
            let y = bottom - row_step * (drawn + 1);
            if y < EDGE {
                break;
            }
            let label = clip_cells(line, MAX_LABEL_CELLS);
            if label.is_empty() {
                continue;
            }
            // Width available before the nearest claim in this row's
            // band (backdrop spans y-1..y+row_step); claims covering the left
            // edge force a skip.
            let mut allowed = (self.w - EDGE - 6).min(width_cap);
            let mut blocked = false;
            for (_, r) in &self.claims {
                if r.y < y + row_step
                    && r.bottom() > y - 1
                    && r.x < EDGE + allowed
                    && r.right() > EDGE
                {
                    if r.x <= EDGE + 2 {
                        blocked = true;
                        break;
                    }
                    allowed = allowed.min(r.x - EDGE - 4);
                }
            }
            if blocked || allowed < 8 {
                continue;
            }
            let cells = ((allowed - 6) / 8).max(0) as usize;
            let text = first_chars(&label, cells);
            if text.is_empty() {
                continue;
            }
            let tw = crate::draw::text_width(text, 1) as i32;
            if bg_color.a > 0 {
                self.fill(EDGE - 2, y - 1, tw + 6, row_step, bg_color);
            }
            self.emit(EDGE, y, 1, text_color, text);
            self.claim("chat.line", EDGE - 2, y - 1, tw + 6, row_step);
            drawn += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The default debug header is the vanilla one: the parenthesised slot in
    /// `DebugScreenOverlay` belongs to the game version type, so an unbranded
    /// client must not print `(Megu)` there.
    #[test]
    fn default_debug_header_is_unbranded() {
        assert_eq!(version_line("1.21.1", false), "Minecraft 1.21.1");
        let overlay = F3DebugOverlay {
            client_version: Some("1.21.1".into()),
            ..Default::default()
        };
        let left = debug_left_lines(&overlay);
        // The production line follows the same opt-in switch, so compare
        // against it rather than assuming the ambient environment.
        assert_eq!(
            left.first(),
            Some(&version_line("1.21.1", custom_branding_enabled()))
        );
        assert!(
            left[0].ends_with('1'),
            "unbranded header keeps the version tail: {}",
            left[0]
        );
    }

    /// `MEGU_CUSTOM_BRANDING=1` is what fills the edition slot with Megu, and
    /// the version string stays cell-clipped either way.
    #[test]
    fn branded_debug_header_names_megu_in_the_edition_slot() {
        assert_eq!(version_line("1.21.1", true), "Minecraft 1.21.1 (Megu)");
        let long = version_line(&"9".repeat(40), true);
        assert!(long.starts_with("Minecraft 9999"));
        assert!(long.ends_with(" (Megu)"), "{long}");
        // `Minecraft ` (10 cells) + a 16-cell clipped version + ` (Megu)`.
        assert!(crate::draw::text_cells(&long) <= 10 + 16 + 7);
    }

    /// Vanilla `DebugScreenOverlay` (1.21.1, `fiu`): every non-empty line is
    /// backed by `0x90505050` at `(x - 1, y - 1, width + 2, 9)` and painted in
    /// `0xE0E0E0` through `drawString(..., false)` — the plate first, then
    /// unshadowed text.
    #[test]
    fn f3_lines_paint_the_vanilla_plate_before_unshadowed_text() {
        let snapshot = HudSnapshot {
            debug: F3DebugOverlay {
                enabled: true,
                client_version: Some("1.21.1".into()),
                fps: Some(144.0),
                position: Some([-36.277, 75.027_84, -12.345]),
                display: Some((1280, 720)),
                backend: Some("vulkan".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut out = UiDrawList::new();
        HudWidgetsRenderer::with_gui_scale(1).render(&snapshot, 854, 480, &mut out);
        let mut plates = 0usize;
        for (index, command) in out.commands.iter().enumerate() {
            let crate::draw::UiCommand::FillRect { rect, color } = command else {
                continue;
            };
            if *color != DEBUG_BACK {
                continue;
            }
            plates += 1;
            let Some(crate::draw::UiCommand::Text {
                x,
                y,
                color,
                text,
                shadow,
                ..
            }) = out.commands.get(index + 1)
            else {
                panic!("the plate at {rect:?} is not followed by its line");
            };
            assert_eq!(*color, DEBUG_TEXT, "F3 text is Vanilla 0xE0E0E0");
            assert!(!*shadow, "Vanilla draws F3 text without a drop shadow");
            assert_eq!(rect.x, *x - 1, "the plate starts one px left of the glyphs");
            assert_eq!(rect.y, *y - 1, "the plate starts one px above the glyphs");
            assert_eq!(rect.h, DEBUG_ROW_H as u32, "the plate is one line pitch");
            assert_eq!(
                rect.w as i32,
                crate::draw::text_width(text, 1) as i32 + 2,
                "the plate is the line's measured width plus two px"
            );
        }
        let drawn = out
            .commands
            .iter()
            .filter(|command| matches!(command, crate::draw::UiCommand::Text { .. }))
            .count();
        assert!(plates > 1, "no F3 plates in the frame");
        assert_eq!(plates, drawn, "every F3 line carries exactly one plate");
        // Left lines start on Vanilla's `x = 2`, the header among them.
        assert!(out.commands.iter().any(|command| matches!(
            command,
            crate::draw::UiCommand::Text { x, text, .. }
                if *x == DEBUG_EDGE && text.starts_with("Minecraft ")
        )));
    }

    /// Vanilla right-aligns each right-column line on its own width
    /// (`x = guiWidth - 2 - lineWidth`): the plates share a right edge, not a
    /// left one.
    #[test]
    fn f3_right_column_right_aligns_each_line_to_the_vanilla_edge() {
        let snapshot = HudSnapshot {
            debug: F3DebugOverlay {
                enabled: true,
                display: Some((1280, 720)),
                backend: Some("vulkan".into()),
                gpu: Some("AMD Radeon RX 7800 XT".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut out = UiDrawList::new();
        HudWidgetsRenderer::with_gui_scale(1).render(&snapshot, 854, 480, &mut out);
        let mut starts: Vec<i32> = Vec::new();
        for command in &out.commands {
            let crate::draw::UiCommand::Text { x, text, .. } = command else {
                continue;
            };
            if !(text.starts_with("GPU:") || text.starts_with("Display:")) {
                continue;
            }
            assert_eq!(
                *x + crate::draw::text_width(text, 1) as i32,
                854 - DEBUG_EDGE,
                "each right line ends on guiWidth - 2: {text}"
            );
            starts.push(*x);
        }
        assert_eq!(starts.len(), 2, "both right-column lines render");
        assert_ne!(starts[0], starts[1], "the right plates form a ragged left edge");
    }

    /// The overlay budgets lines in measured pixels, not in 8 px cells: an
    /// over-long line is cut at a glyph boundary with no `...` ellipsis, and
    /// the two columns still never touch.
    #[test]
    fn f3_lines_clip_by_pixel_width_without_an_ellipsis() {
        // The dispatcher stats ride the C line verbatim, so this is the one
        // input that reaches the overlay without an upstream cell clip.
        let stats = format!("pC: {}", "0".repeat(80));
        let snapshot = HudSnapshot {
            debug: F3DebugOverlay {
                enabled: true,
                client_version: Some("1.21.1".into()),
                visible_sections: Some(40),
                total_sections: Some(50),
                section_smart_cull: Some(true),
                section_dispatch_stats: Some(stats.clone()),
                render_distance: Some(12),
                gpu: Some("AMD Radeon RX 7800 XT".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut out = UiDrawList::new();
        let report = HudWidgetsRenderer::with_gui_scale(1).render(&snapshot, 320, 240, &mut out);
        assert!(
            report.is_disjoint(),
            "the F3 columns overlap: {:?}",
            report.overlaps()
        );
        let full_c_line = "C: 40/50 (s)D: 12, ".len() + stats.len();
        let mut clipped = false;
        for command in &out.commands {
            let crate::draw::UiCommand::Text { text, .. } = command else {
                continue;
            };
            assert!(
                !text.contains("..."),
                "F3 clipping must not fabricate an ellipsis: {text}"
            );
            if text.starts_with("C:") {
                assert!(
                    text.len() < full_c_line,
                    "a 100-character C line fit a 320 px viewport: {text}"
                );
                clipped = true;
            }
        }
        assert!(clipped, "no C line rendered");
    }

    /// Every `1 x height` text fill in `list` (the chat caret is the only one
    /// the widget pack emits at `height = 6`).
    fn caret_rect(list: &UiDrawList) -> Option<UiRect> {
        list.commands.iter().find_map(|command| match command {
            crate::draw::UiCommand::FillRect { rect, .. } if rect.w == 1 && rect.h == 6 => {
                Some(*rect)
            }
            _ => None,
        })
    }

    /// The chat input's own text run — emitted at `box_x + 3` (`EDGE + 3`) and
    /// scale 1, the only text the empty default snapshot produces.
    fn painted_chat_input(list: &UiDrawList) -> Option<String> {
        list.commands.iter().find_map(|command| match command {
            crate::draw::UiCommand::Text { x, text, .. } if *x == 4 + 3 => Some(text.clone()),
            _ => None,
        })
    }

    /// The caret sits on the *pen*. A `cursor * 8` cell guess put it eight
    /// pixels past every half-width start, so Japanese input found the caret
    /// two thirds of the way into the glyph it had already passed.
    #[test]
    fn chat_input_caret_tracks_the_measured_pen() {
        let snapshot = HudSnapshot {
            chat: ChatInputOverlay {
                open: true,
                text: "あ".into(),
                cursor: 1,
                ..ChatInputOverlay::default()
            },
            ..HudSnapshot::default()
        };
        let mut out = UiDrawList::new();
        HudWidgetsRenderer::new().render(&snapshot, 320, 240, &mut out);
        let caret = caret_rect(&out).expect("open chat must paint a caret");
        // Box at x = EDGE = 4, text inset 3, plus the glyph's 12 px advance.
        assert_eq!(
            caret.x,
            4 + 3 + crate::draw::glyph_advance('あ') as i32,
            "caret must advance by the full-width pen, not an 8 px cell"
        );
    }

    /// A draft wider than the box scrolls around the caret instead of showing
    /// a prefix with the caret pinned to the right border: the tail the player
    /// just typed must stay visible.
    #[test]
    fn chat_input_scrolls_to_keep_the_caret_tail_visible() {
        let draft = "あいうえおかきくけこさしすせそたちつてと";
        let snapshot = HudSnapshot {
            chat: ChatInputOverlay {
                open: true,
                text: draft.into(),
                cursor: draft.chars().count(),
                ..ChatInputOverlay::default()
            },
            ..HudSnapshot::default()
        };
        let mut out = UiDrawList::new();
        HudWidgetsRenderer::new().render(&snapshot, 320, 240, &mut out);
        let painted = painted_chat_input(&out).expect("chat input text");
        assert!(
            painted.ends_with('と'),
            "the caret tail must stay visible: {painted:?}"
        );
        assert!(
            !painted.starts_with('あ'),
            "an over-wide draft must scroll, not just clip: {painted:?}"
        );
        let caret = caret_rect(&out).expect("caret");
        // The box is `4..65`, so the caret never leaves it.
        assert!(
            caret.x >= 4 && caret.x <= 63,
            "caret escaped the input box: {caret:?}"
        );
    }

    /// The scoreboard sizes itself from its own measured content. A
    /// `chars().count()` title width charged one cell per full-width glyph
    /// while the clip budget charged two, so a Japanese objective name lost
    /// half its characters inside a panel it could have filled.
    #[test]
    fn scoreboard_title_is_sized_for_full_width_glyphs() {
        let title = "討伐スコアボード";
        let snapshot = HudSnapshot {
            scoreboard: ScoreboardSidebar {
                title: Some(title.into()),
                entries: Vec::new(),
            },
            ..HudSnapshot::default()
        };
        let mut out = UiDrawList::new();
        HudWidgetsRenderer::new().render(&snapshot, 320, 240, &mut out);
        let painted = out
            .commands
            .iter()
            .find_map(|command| match command {
                crate::draw::UiCommand::Text { text, .. } if text.starts_with('討') => {
                    Some(text.clone())
                }
                _ => None,
            })
            .expect("scoreboard title");
        assert_eq!(painted, title, "full-width title must not lose characters");
    }
}

#[cfg(test)]
mod hotbar_attack_indicator_tests {
    use super::*;

    #[test]
    fn hotbar_gauge_matches_the_vanilla_item_hotbar_geometry() {
        // `Gui.renderItemHotbar`, 854×480 logical px, right hand:
        //   i = 480 - 20 = 460, j = 427 + 91 + 6 = 524.
        let gauge = hotbar_attack_indicator(854, 480, 0.5, true).expect("gauge");
        assert_eq!(gauge.background.x, 524);
        assert_eq!(gauge.background.y, 460);
        assert_eq!(gauge.background.w, 18);
        assert_eq!(gauge.background.h, 18);
        // k = (int)(0.5 * 19) = 9 rows, bottom-anchored.
        assert_eq!(gauge.progress_crop, (9, 9));
        assert_eq!(gauge.progress.x, 524);
        assert_eq!(gauge.progress.y, 460 + 9);
        assert_eq!(gauge.progress.h, 9);

        // Left-handed play mirrors the plate to the hotbar's other side:
        //   j = 427 - 91 - 22 = 314.
        let left = hotbar_attack_indicator(854, 480, 0.5, false).expect("gauge");
        assert_eq!(left.background.x, 314);
    }

    #[test]
    fn hotbar_gauge_is_absent_at_full_strength_and_on_hostile_input() {
        // `getAttackStrengthScale() < 1.0` is the vanilla gate.
        assert!(hotbar_attack_indicator(854, 480, 1.0, true).is_none());
        assert!(hotbar_attack_indicator(854, 480, 1.5, true).is_none());
        assert!(hotbar_attack_indicator(854, 480, f32::NAN, true).is_none());
        assert!(hotbar_attack_indicator(854, 480, 0.0, true).is_some());
    }

    #[test]
    fn hotbar_gauge_stays_inside_tiny_viewports() {
        for (w, h) in [(320, 240), (80, 60), (17, 11)] {
            if let Some(gauge) = hotbar_attack_indicator(w, h, 0.5, true) {
                assert_eq!(gauge.background.h, 18);
                assert!(gauge.progress.y >= gauge.background.y);
                assert!(gauge.progress.bottom() <= gauge.background.bottom());
            }
        }
    }

    #[test]
    fn attack_indicator_option_routes_off_crosshair_and_hotbar() {
        let renderer = HudWidgetsRenderer::with_gui_scale(1);
        let aux = HudAuxiliaryState {
            attack_cooldown: 0.5,
            ..Default::default()
        };

        // OFF: nothing drawn or claimed.
        let mut opts = crate::vanilla_options::VanillaOptions {
            attack_indicator: crate::vanilla_options::ATTACK_INDICATOR_OFF,
            ..Default::default()
        };
        let mut list = UiDrawList::new();
        let rep = renderer.render_auxiliary_with_options(&aux, &opts, 854, 480, &mut list);
        assert!(rep.is_empty());
        assert!(list.commands.is_empty());

        // CROSSHAIR: compact 18x3 bar centered under crosshair.
        opts.attack_indicator = crate::vanilla_options::ATTACK_INDICATOR_CROSSHAIR;
        let mut list = UiDrawList::new();
        let rep = renderer.render_auxiliary_with_options(&aux, &opts, 854, 480, &mut list);
        assert_eq!(rep.regions.len(), 1);
        assert_eq!(rep.regions[0].name, "attack_cooldown");
        assert_eq!(rep.regions[0].rect.w, 18);
        assert_eq!(rep.regions[0].rect.h, 3);
        assert_eq!(rep.regions[0].rect.y, 480 / 2 + 14);

        // HOTBAR (right-handed vs left-handed): 18x18 gauge beside hotbar.
        opts.attack_indicator = crate::vanilla_options::ATTACK_INDICATOR_HOTBAR;
        opts.main_hand_right = true;
        let mut list = UiDrawList::new();
        let rep_r = renderer.render_auxiliary_with_options(&aux, &opts, 854, 480, &mut list);
        assert_eq!(rep_r.regions.len(), 1);
        assert_eq!(rep_r.regions[0].rect.x, 854 / 2 + 91 + 6);
        assert_eq!(rep_r.regions[0].rect.h, 18);

        opts.main_hand_right = false;
        let mut list = UiDrawList::new();
        let rep_l = renderer.render_auxiliary_with_options(&aux, &opts, 854, 480, &mut list);
        assert_eq!(rep_l.regions.len(), 1);
        assert_eq!(rep_l.regions[0].rect.x, 854 / 2 - 91 - 22);
    }

    #[test]
    fn chat_options_drive_scrollback_visibility_width_and_opacity() {
        let renderer = HudWidgetsRenderer::with_gui_scale(1);
        let mut snap = HudSnapshot::default();
        snap.chat.scrollback = vec![
            "<Steve> hello world from a very long player chat line".into(),
            "Server saved the world".into(),
        ];

        // Hidden suppresses every chat.line region.
        let mut opts = crate::vanilla_options::VanillaOptions {
            chat_visibility: crate::vanilla_options::CHAT_VISIBILITY_HIDDEN,
            ..Default::default()
        };
        let mut list = UiDrawList::new();
        let rep = renderer.render_with_options(&snap, &opts, 854, 480, &mut list);
        assert!(rep.regions.iter().all(|r| r.name != "chat.line"));

        // Commands/SystemOnly keeps system line and drops `<Steve>` player line.
        opts.chat_visibility = crate::vanilla_options::CHAT_VISIBILITY_COMMANDS;
        let mut list = UiDrawList::new();
        let rep = renderer.render_with_options(&snap, &opts, 854, 480, &mut list);
        let chat_lines: Vec<_> = rep.regions.iter().filter(|r| r.name == "chat.line").collect();
        assert_eq!(chat_lines.len(), 1);

        // Narrow chat_width caps emitted line width.
        opts.chat_visibility = crate::vanilla_options::CHAT_VISIBILITY_SHOWN;
        opts.chat_width = 0.0; // 40 px
        let mut list = UiDrawList::new();
        let rep_narrow = renderer.render_with_options(&snap, &opts, 854, 480, &mut list);
        let max_w = rep_narrow
            .regions
            .iter()
            .filter(|r| r.name == "chat.line")
            .map(|r| r.rect.w)
            .max()
            .unwrap_or(0);
        assert!(max_w <= 46, "narrow chat_width must bound row width: {max_w}");
    }

    #[test]
    fn autosave_indicator_and_screen_effect_scale_respect_options() {
        let renderer = HudWidgetsRenderer::with_gui_scale(1);
        // Autosave indicator renders only when saving && show_autosave_indicator.
        let mut opts = crate::vanilla_options::VanillaOptions {
            show_autosave_indicator: true,
            ..Default::default()
        };
        let mut list = UiDrawList::new();
        let rep = renderer.render_autosave_indicator(true, &opts, 854, 480, &mut list);
        assert_eq!(rep.regions.len(), 1);
        assert_eq!(rep.regions[0].name, "autosave_indicator");

        opts.show_autosave_indicator = false;
        let mut list = UiDrawList::new();
        let rep_off = renderer.render_autosave_indicator(true, &opts, 854, 480, &mut list);
        assert!(rep_off.is_empty());

        // screen_effect_scale scales and clamps overlay intensity.
        opts.screen_effect_scale = 0.5;
        assert!((scaled_screen_effect_intensity(0.8, &opts) - 0.4).abs() < 1e-5);
        opts.screen_effect_scale = 0.0;
        assert_eq!(scaled_screen_effect_intensity(0.8, &opts), 0.0);
        assert_eq!(scaled_screen_effect_intensity(f32::NAN, &opts), 0.0);

        // auto_suggest_commands gates passive `/...` completion popup.
        let mut snap = HudSnapshot::default();
        snap.chat.open = true;
        snap.chat.text = "/give".into();
        snap.chat.completions = vec!["/give".into()];
        opts.auto_suggest_commands = false;
        let mut list = UiDrawList::new();
        let rep_no_sug = renderer.render_with_options(&snap, &opts, 854, 480, &mut list);
        assert!(rep_no_sug.regions.iter().all(|r| r.name != "chat.completion"));
        opts.auto_suggest_commands = true;
        let mut list = UiDrawList::new();
        let rep_sug = renderer.render_with_options(&snap, &opts, 854, 480, &mut list);
        assert!(rep_sug.regions.iter().any(|r| r.name == "chat.completion"));
    }

    // -----------------------------------------------------------------
    // Chat component spans
    // -----------------------------------------------------------------

    /// `Screen.handleComponentClicked` hands a server-supplied string to the
    /// OS browser, so only a plain http(s) URL may pass: every other scheme and
    /// every character an OS command line would re-interpret is rejected.
    #[test]
    fn chat_open_url_rejects_every_scheme_but_plain_http_and_https() {
        assert!(chat_open_url_allowed("https://example.com/rules"));
        assert!(chat_open_url_allowed("http://example.com:8080/a?b=c#d"));

        for rejected in [
            "",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,<script>",
            "ftp://example.com/x",
            "https://",
            "https:///path",
            "https://:8080/",
            "https://user@example.com/",
            "https://example.com/a b",
            "https://example.com/a\nb",
            "https://example.com/$(id)",
            "https://example.com/`id`",
            "HTTPS://EXAMPLE.COM/",
            " https://example.com/",
        ] {
            assert!(
                !chat_open_url_allowed(rejected),
                "{rejected:?} must not reach the OS URL handler"
            );
        }
    }

    #[test]
    fn chat_hover_tooltip_names_the_item_entity_or_text() {
        assert_eq!(
            chat_hover_tooltip_lines(&ChatHoverEvent::ShowText(vec![
                "first".into(),
                "second".into()
            ])),
            ["first", "second"],
        );
        assert_eq!(
            chat_hover_tooltip_lines(&ChatHoverEvent::ShowItem {
                id: "minecraft:diamond".into(),
                count: 1,
            }),
            ["minecraft:diamond"],
        );
        assert_eq!(
            chat_hover_tooltip_lines(&ChatHoverEvent::ShowItem {
                id: "minecraft:diamond".into(),
                count: 3,
            }),
            ["minecraft:diamond", "x3"],
        );
        assert_eq!(
            chat_hover_tooltip_lines(&ChatHoverEvent::ShowEntity {
                name: "Piggy".into(),
                entity_type: "minecraft:pig".into(),
                uuid: Some("a1b2c3d4-0000-0000-0000-00000000abcd".into()),
            }),
            [
                "Piggy",
                "minecraft:pig",
                "a1b2c3d4-0000-0000-0000-00000000abcd"
            ],
        );
        // Control characters never reach a tooltip row.
        assert_eq!(
            chat_hover_tooltip_lines(&ChatHoverEvent::ShowText(vec!["a\nb".into()])),
            ["a b"],
        );
        // The row count is bounded.
        let many = vec!["x".to_string(); MAX_CHAT_TOOLTIP_LINES + 5];
        assert_eq!(
            chat_hover_tooltip_lines(&ChatHoverEvent::ShowText(many)).len(),
            MAX_CHAT_TOOLTIP_LINES
        );
    }

    #[test]
    fn chat_span_offset_hit_test_follows_the_painted_advance() {
        let mut line = ChatLine::default();
        line.push(ChatSpan {
            bold: true,
            ..ChatSpan::plain("Gold")
        });
        line.push(ChatSpan::plain(" 12"));
        assert_eq!(line.text(), "Gold 12");

        // Pen advance follows Vanilla's proportional glyph width (`draw::text_width`).
        let gold_w = crate::draw::text_width("Gold", 1) as i32;
        assert!(gold_w > 0);
        assert_eq!(line.span_at_offset(0), Some(0));
        assert_eq!(line.span_at_offset(gold_w - 1), Some(0));
        assert_eq!(line.span_at_offset(gold_w), Some(1));
        // A click past the last glyph stays on the last run.
        assert_eq!(line.span_at_offset(4_096), Some(1));
        assert_eq!(ChatLine::default().span_at_offset(0), None);

        // Identical neighbouring runs merge instead of growing the line.
        let mut merged = ChatLine::default();
        merged.push(ChatSpan::plain("a"));
        merged.push(ChatSpan::plain("b"));
        assert_eq!(merged.spans.len(), 1);
        assert_eq!(merged.text(), "ab");
    }

    #[test]
    fn chat_tooltip_box_grows_with_the_widest_row() {
        let (narrow_w, narrow_h) = chat_tooltip_size(&["ab".to_string()]);
        let (wide_w, wide_h) = chat_tooltip_size(&["abcdefgh".to_string()]);
        assert!(wide_w > narrow_w);
        assert_eq!(narrow_h, wide_h);
        // Two rows are one row pitch taller.
        let (_, two_h) = chat_tooltip_size(&["ab".to_string(), "cd".to_string()]);
        assert_eq!(two_h, narrow_h + ROW_H);
    }

    // -----------------------------------------------------------------
    // Tab list geometry
    // -----------------------------------------------------------------

    /// Vanilla `PlayerTabOverlay` reserves 8 px of face plus a 1 px gap before
    /// the name, on every row.
    #[test]
    fn tab_head_slot_is_eight_pixels_then_a_one_pixel_gap() {
        assert_eq!(TAB_HEAD_SIZE, 8);
        assert_eq!(TAB_HEAD_GAP, 1);
        assert_eq!(TAB_HEAD_COLUMN, 9);
        assert_eq!(tab_head_rect(10, 20), (10, 21, 8, 8));
        assert_eq!(
            tab_head_rect(10, 20).0 + TAB_HEAD_COLUMN,
            19,
            "the name starts 9 px right of the row origin",
        );
        assert_eq!(tab_face_sprite_key("Steve"), "player_face/Steve");
        assert_eq!(tab_hat_sprite_key("Steve"), "player_hat/Steve");
    }

    /// Vanilla `Lists.partition(players, min(size, 20))`: a roster of 21 already
    /// wraps into a second column of twenty-row bands.
    #[test]
    fn tab_grid_wraps_after_twenty_rows_per_column() {
        assert_eq!((tab_rows_per_column(0), tab_column_count(0)), (1, 0));
        assert_eq!((tab_rows_per_column(1), tab_column_count(1)), (1, 1));
        assert_eq!((tab_rows_per_column(20), tab_column_count(20)), (20, 1));
        assert_eq!((tab_rows_per_column(21), tab_column_count(21)), (20, 2));
        assert_eq!((tab_rows_per_column(40), tab_column_count(40)), (20, 2));
        assert_eq!((tab_rows_per_column(41), tab_column_count(41)), (20, 3));
        assert_eq!((tab_rows_per_column(80), tab_column_count(80)), (20, 4));
        assert_eq!(MAX_ROWS_PER_COLUMN, TAB_ROWS_PER_COLUMN);
    }
}
