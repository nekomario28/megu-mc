// SPDX-License-Identifier: LGPL-3.0-or-later
//! Single geometry authority for the Vanilla 1.21.1 pixel constants.
//!
//! Every screen builder that has to match the shipped game's layout —
//! the in-game HUD ([`crate::layout`]), the death and creative screens
//! ([`crate::death_screen`], [`crate::creative_screen`]) and the shared
//! font metrics in [`crate::draw`] — reads its numbers from here instead
//! of open-coding them. That is the whole point of the module: two
//! consumers that used to disagree about the hotbar width (198 vs 182)
//! can no longer drift, because there is exactly one `HOTBAR_WIDTH`.
//!
//! All values are **logical** pixels measured at GUI scale 1, in the
//! coordinate system vanilla's `GuiGraphics` uses: the origin is the
//! top-left of the scaled GUI viewport, `x` grows right, `y` grows down,
//! and the hotbar/vitals block is horizontally centred on `w / 2` while
//! being pinned to the viewport's bottom edge.
//!
//! Clean-room note: these are the layout numbers the shipped 1.21.1
//! client is documented to use (its own GUI sprites are `182×22` and its
//! death screen offsets are `h / 4 + 72` / `h / 4 + 96`); no Mojang
//! source or asset is copied, and every derived rectangle below is
//! re-expressed as a named constant or a `const fn`.

// ---------------------------------------------------------------------------
// Hotbar (`HotbarRenderer`)
// ---------------------------------------------------------------------------

/// Width of the nine-slot hotbar strip sprite.
pub const HOTBAR_WIDTH: i32 = 182;
/// Height of the hotbar strip sprite.
pub const HOTBAR_HEIGHT: i32 = 22;
/// Selectable hotbar cells.
pub const HOTBAR_SLOT_COUNT: usize = 9;
/// Distance between adjacent hotbar cell origins.
pub const HOTBAR_SLOT_PITCH: i32 = 20;
/// Distance from the viewport bottom to the hotbar's top edge.
pub const HOTBAR_Y_OFFSET: i32 = 22;
/// Width of the moving selection sprite.
pub const HOTBAR_SELECT_W: i32 = 24;
/// Height of the moving selection sprite.
pub const HOTBAR_SELECT_H: i32 = 23;
/// Edge of the 16×16 item icon inside a cell.
pub const HOTBAR_ITEM_SIZE: i32 = 16;
/// Inset of the item icon from its cell origin.
pub const HOTBAR_ITEM_INSET: i32 = 3;
/// Width of the offhand slot sprite.
pub const OFFHAND_W: i32 = 29;
/// Height of the offhand slot sprite.
pub const OFFHAND_H: i32 = 24;
/// Distance from the viewport bottom to the offhand slot's top edge.
pub const OFFHAND_Y_OFFSET: i32 = 23;

/// Left edge of the hotbar strip: `w / 2 - 91`.
pub const fn hotbar_x(w: i32) -> i32 {
    w / 2 - HOTBAR_WIDTH / 2
}

/// Top edge of the hotbar strip: `h - 22`.
pub const fn hotbar_y(h: i32) -> i32 {
    h - HOTBAR_Y_OFFSET
}

/// Left edge of hotbar cell `index` (`w / 2 - 91 + i * 20`).
pub const fn hotbar_slot_x(w: i32, index: usize) -> i32 {
    hotbar_x(w) + HOTBAR_SLOT_PITCH * index as i32
}

/// Left edge of the 16×16 item icon in hotbar cell `index`
/// (`w / 2 - 90 + i * 20 + 2`).
pub const fn hotbar_item_x(w: i32, index: usize) -> i32 {
    hotbar_slot_x(w, index) + HOTBAR_ITEM_INSET
}

/// Top edge of every hotbar item icon: `h - 19`.
pub const fn hotbar_item_y(h: i32) -> i32 {
    h - HOTBAR_Y_OFFSET + HOTBAR_ITEM_INSET
}

/// Left edge of the selection sprite over hotbar cell `index`
/// (`w / 2 - 92 + i * 20`): the 24×23 frame overhangs its 20×20 cell by
/// one pixel on every side that has a border pixel.
pub const fn hotbar_select_x(w: i32, index: usize) -> i32 {
    hotbar_slot_x(w, index) - 1
}

/// Top edge of the selection sprite: `h - 23`.
pub const fn hotbar_select_y(h: i32) -> i32 {
    hotbar_y(h) - 1
}

/// Left edge of the offhand slot on the main-hand-agnostic default side:
/// `w / 2 - 120`, i.e. one full slot left of the hotbar strip.
pub const fn offhand_left_x(w: i32) -> i32 {
    hotbar_x(w) - OFFHAND_W
}

/// Left edge of the offhand slot when the player's main hand is the
/// left hand and vanilla mirrors it to `w / 2 + 91`.
pub const fn offhand_right_x(w: i32) -> i32 {
    hotbar_x(w) + HOTBAR_WIDTH
}

/// Top edge of the offhand slot: `h - 23`.
pub const fn offhand_y(h: i32) -> i32 {
    h - OFFHAND_Y_OFFSET
}

/// Width of the whole bottom block the HUD reserves: the offhand slot
/// plus the hotbar strip (`211`), measured from the offhand's left edge
/// to the hotbar's right edge.
pub const HOTBAR_BLOCK_WIDTH: i32 = OFFHAND_W + HOTBAR_WIDTH;

/// Logical px reserved along the bottom edge for the hotbar row.
pub const HOTBAR_RESERVE: i32 = HOTBAR_HEIGHT;

// ---------------------------------------------------------------------------
// Vitals (`Gui.renderPlayerHealth`, `Gui.renderArmor`, `Gui.renderFood`,
// `Gui.renderAir`)
// ---------------------------------------------------------------------------

/// Half the horizontal span between the left and right vitals columns:
/// hearts start at `w / 2 - 91`, food ends at `w / 2 + 91`.
pub const VITALS_HALF_SPAN: i32 = 91;
/// Distance from the viewport bottom to the hearts/food row:
/// `y = h - 39`.
pub const VITALS_BOTTOM_ROW_Y_OFFSET: i32 = 39;
/// Distance from the viewport bottom to the armor/air row:
/// `y = h - 49`.
pub const VITALS_UPPER_ROW_Y_OFFSET: i32 = 49;

/// Left edge of the hearts column: `w / 2 - 91`.
pub const fn vitals_left_x(w: i32) -> i32 {
    w / 2 - VITALS_HALF_SPAN
}

/// Exclusive right edge of the food column: `w / 2 + 91`.
pub const fn vitals_right_x(w: i32) -> i32 {
    w / 2 + VITALS_HALF_SPAN
}

/// Top edge of the hearts and food row: `h - 39`.
pub const fn vitals_bottom_row_y(h: i32) -> i32 {
    h - VITALS_BOTTOM_ROW_Y_OFFSET
}

/// Top edge of the armor and air row: `h - 49`.
pub const fn vitals_upper_row_y(h: i32) -> i32 {
    h - VITALS_UPPER_ROW_Y_OFFSET
}

// ---------------------------------------------------------------------------
// Experience bar (`Gui.renderExperienceBar`)
// ---------------------------------------------------------------------------

/// Width of the experience bar sprite.
pub const XP_BAR_WIDTH: i32 = 182;
/// Height of the experience bar sprite.
pub const XP_BAR_HEIGHT: i32 = 5;
/// Distance from the viewport bottom to the experience bar's top edge
/// (`h - 32 + 3`).
pub const XP_BAR_Y_OFFSET: i32 = 29;
/// The progress sprite is cropped against a 183 px source span, so a full
/// bar is `(progress * 183.0)` pixels wide inside the 182 px frame.
pub const XP_BAR_FILL_SPAN: f32 = 183.0;
/// Distance from the viewport bottom to the top edge of the experience
/// level number.
///
/// Vanilla `Gui.renderExperienceLevel` computes `y = h - 31 - 4`, i.e. `h - 35`:
/// four pixels *below* the hearts/food row, not on it. Keeping this as its own
/// constant (rather than aliasing [`VITALS_BOTTOM_ROW_Y_OFFSET`]) is what makes
/// the level number clear the 9 px vitals band instead of overlapping it.
pub const XP_LEVEL_Y_OFFSET: i32 = 35;

/// Left edge of the experience bar: `w / 2 - 91`.
pub const fn xp_bar_x(w: i32) -> i32 {
    w / 2 - XP_BAR_WIDTH / 2
}

/// Top edge of the experience bar: `h - 29`.
pub const fn xp_bar_y(h: i32) -> i32 {
    h - XP_BAR_Y_OFFSET
}

/// Cropped progress width in pixels for `progress` in `0.0..=1.0`.
pub fn xp_bar_fill(progress: f32) -> i32 {
    let progress = if progress.is_finite() {
        progress.clamp(0.0, 1.0)
    } else {
        0.0
    };
    ((progress * XP_BAR_FILL_SPAN) as i32).min(XP_BAR_WIDTH)
}

// ---------------------------------------------------------------------------
// Bossbars (`BossHealthOverlay`)
// ---------------------------------------------------------------------------

/// Width of a boss bar sprite.
pub const BOSS_BAR_WIDTH: i32 = 182;
/// Height of a boss bar sprite.
pub const BOSS_BAR_HEIGHT: i32 = 5;
/// Top edge of the first (topmost) boss bar.
pub const BOSS_BAR_START_Y: i32 = 12;
/// Vertical distance between adjacent boss bars.
pub const BOSS_BAR_PITCH: i32 = 19;

/// Top edge of boss bar `index`.
pub const fn boss_bar_y(index: usize) -> i32 {
    BOSS_BAR_START_Y + index as i32 * BOSS_BAR_PITCH
}

/// How many boss bars fit above the upper-third cutoff. Vanilla keeps
/// stacking until the next bar's top edge would reach `h / 3`; there is
/// no fixed bar-count cap.
pub fn visible_boss_bars(count: usize, h: i32) -> usize {
    let limit = h / 3;
    let mut visible = 0usize;
    while visible < count && boss_bar_y(visible) < limit {
        visible += 1;
    }
    visible
}

/// Bottom edge of the painted boss bar stack: the top margin while no bar
/// is visible, otherwise the last visible bar's bottom plus its gap.
pub fn boss_bar_stack_bottom(count: usize, h: i32) -> i32 {
    match visible_boss_bars(count, h) {
        0 => 4,
        visible => boss_bar_y(visible - 1) + BOSS_BAR_HEIGHT + 2,
    }
}

// ---------------------------------------------------------------------------
// Status-effect HUD (`Gui.renderEffects`)
// ---------------------------------------------------------------------------

/// Edge of one `hud/effect_background` plate.
pub const EFFECT_CELL: i32 = 24;
/// Horizontal distance between two plates of the same column: the 24 px
/// plate plus a one-pixel gap.
pub const EFFECT_PITCH: i32 = 25;
/// Edge of the `mob_effect/*` icon drawn inside a plate.
pub const EFFECT_ICON: i32 = 18;
/// Icon inset from the plate's top-left corner, i.e. the `3, 3` the
/// surrounding 24 px plate leaves free.
pub const EFFECT_ICON_INSET: i32 = 3;
/// Top edge of the beneficial column (the first plate of the pair).
pub const EFFECT_BENEFICIAL_Y: i32 = 1;
/// Top edge of the harmful column: one plate plus its gap below the
/// beneficial row, i.e. `EFFECT_BENEFICIAL_Y + 26`.
pub const EFFECT_HARMFUL_Y: i32 = 27;
/// Remaining ticks below which vanilla starts fading the icon out; at or
/// above it the icon is fully opaque.
pub const EFFECT_FADE_TICKS: u32 = 200;
/// `MobEffectInstance.compareTo`'s long-duration threshold: two instances
/// above it sort by colour instead of by remaining time.
pub const EFFECT_LONG_DURATION_TICKS: u32 = 32147;

// ---------------------------------------------------------------------------
// Inventory effect column (`EffectRenderingInventoryScreen`)
// ---------------------------------------------------------------------------

/// Gap between the container panel's right edge and the column's left edge:
/// `EffectRenderingInventoryScreen` docks at `leftPos + imageWidth + 2`.
pub const EFFECT_COLUMN_GAP: i32 = 2;
/// Narrowest strip that hosts the column at all: `renderEffects` returns
/// early while `width - effectX < 32`.
pub const EFFECT_COLUMN_MIN_WIDTH: i32 = 32;
/// Strip width at which the wide `…/effect_background_large` plate replaces
/// the 32×32 `…/effect_background_small` one.
pub const EFFECT_COLUMN_WIDE_MIN_WIDTH: i32 = 120;
/// `container/inventory/effect_background_large` destination size.
pub const EFFECT_PLATE_WIDE: (i32, i32) = (120, 32);
/// `container/inventory/effect_background_small` destination size.
pub const EFFECT_PLATE_SMALL: (i32, i32) = (32, 32);
/// Vertical step between two plates for five or fewer effects.
pub const EFFECT_ROW_STEP: i32 = 33;
/// Vertical budget the step divides once more than
/// [`EFFECT_ROW_COMPRESS_ABOVE`] instances stack up.
pub const EFFECT_ROW_BUDGET: i32 = 132;
/// Instance count above which the row pitch compresses.
pub const EFFECT_ROW_COMPRESS_ABOVE: usize = 5;
/// Icon inset of a wide plate — `blit(x + 6, y + 7, 18, 18)`.
pub const EFFECT_ICON_WIDE_INSET_X: i32 = 6;
/// Icon inset of a narrow plate — `blit(x + 7, y + 7, 18, 18)`.
pub const EFFECT_ICON_SMALL_INSET_X: i32 = 7;
/// Icon inset from the plate's top edge in both layouts.
pub const EFFECT_ICON_INSET_Y: i32 = 7;
/// Label column inset from the plate's left edge (`10 + 18`).
pub const EFFECT_LABEL_X: i32 = 28;
/// Name row inset from the plate's top edge.
pub const EFFECT_LABEL_NAME_Y: i32 = 6;
/// Duration row inset from the plate's top edge (`name + 10`).
pub const EFFECT_LABEL_DURATION_Y: i32 = 16;

/// Vertical step between the plates of `count` stacked instances: 33 px
/// while at most [`EFFECT_ROW_COMPRESS_ABOVE`] effects are active, then
/// `132 / (count - 1)` so the whole column stays inside the panel's height.
pub fn effect_row_step(count: usize) -> i32 {
    if count > EFFECT_ROW_COMPRESS_ABOVE {
        EFFECT_ROW_BUDGET / (count as i32 - 1)
    } else {
        EFFECT_ROW_STEP
    }
}

/// Left edge of plate `index` within one column. Both columns are
/// right-anchored and grow leftwards from the viewport's right edge.
pub const fn effect_column_x(w: i32, index: i32) -> i32 {
    w - EFFECT_PITCH * (index + 1)
}

/// `Gui.renderEffects`' icon alpha.
///
/// Vanilla leaves the icon fully opaque while an effect has
/// [`EFFECT_FADE_TICKS`] or more left and then composites it with
/// `clamp(d / 50, 0, 0.5) + cos(d * PI / 5) * clamp((10 - d / 20) / 10 * 0.25,
/// 0, 0.25)` once the effect is running out, so the plate keeps flickering
/// over a dissolving icon for the final ten seconds. The result is clamped
/// into `0.0..=1.0` because the pulse's cosine lobe can dip below zero at
/// single-digit durations, where the vanilla colour write is caught by the
/// renderer's own alpha clamp.
pub fn effect_icon_alpha(duration_ticks: u32) -> f32 {
    if duration_ticks >= EFFECT_FADE_TICKS {
        return 1.0;
    }
    let remaining = duration_ticks as f32;
    let fade = ((10.0 - remaining / 20.0) / 10.0 * 0.25).clamp(0.0, 0.25);
    let base = (remaining / 10.0 / 5.0 * 0.5).clamp(0.0, 0.5);
    let pulse = (remaining * std::f32::consts::PI / 5.0).cos();
    (base + pulse * fade).clamp(0.0, 1.0)
}

// ---------------------------------------------------------------------------
// Title screen (`TitleScreen.init`)
// ---------------------------------------------------------------------------

/// Vanilla anchors the title button column below the wordmark at
/// `h / 4 + 48`.
pub const fn title_top(h: i32) -> i32 {
    h / 4 + 48
}

/// Vertical distance between adjacent title/pause button rows.
pub const TITLE_ROW_STEP: i32 = 24;
/// Height of a standard vanilla button.
pub const BUTTON_H: i32 = 20;
/// Width of a standard vanilla button.
pub const BUTTON_W: i32 = 200;
/// Vertical anchor vanilla gives the pause-menu button grid, expressed as
/// the fraction of the leftover space above the grid (`0.25`).
pub const PAUSE_ALIGN_Y: f32 = 0.25;
/// Vanilla `PauseScreen.init` (`fny`): title `StringWidget(0, 40, width, 9)`.
pub const PAUSE_TITLE_Y: i32 = 40;
/// Vanilla `PauseScreen.init` (`fny`): `paddingTop(50)` on row 0 of the
/// pause grid so the grid clears the `y = 40` `"Game Menu"` title.
pub const PAUSE_GRID_PADDING_TOP: i32 = 50;
/// Vanilla draws the version line at the very bottom-left corner.
pub const FOOTER_X: i32 = 2;
/// Distance from the viewport bottom to the version line.
pub const FOOTER_Y_OFFSET: i32 = 10;

// ---------------------------------------------------------------------------
// Death screen (`DeathScreen`)
// ---------------------------------------------------------------------------

/// Top edge of the "You died!" title in logical pixels (`DeathScreen.render`:
/// `pose.scale(2.0f, 2.0f, 2.0f)` followed by `drawCenteredString(..., 30)`
/// paints at screen `y = 60`).
pub const DEATH_TITLE_Y: i32 = 60;
/// Top edge of the cause-of-death line.
pub const DEATH_CAUSE_Y: i32 = 85;
/// Top edge of the score line.
pub const DEATH_SCORE_Y: i32 = 100;
/// Width of both stacked death buttons.
pub const DEATH_BTN_W: i32 = 200;
/// Top edge of the primary (Respawn / Spectate World) button.
pub const fn death_btn1_y(h: i32) -> i32 {
    h / 4 + 72
}
/// Top edge of the secondary (Title Screen) button.
pub const fn death_btn2_y(h: i32) -> i32 {
    h / 4 + 96
}
/// Client ticks both death buttons stay inert after the screen appears,
/// so a click already in flight when the player died cannot respawn them.
pub const DEATH_ENABLE_DELAY_TICKS: u32 = 20;

// ---------------------------------------------------------------------------
// Creative inventory (`CreativeModeInventoryScreen`)
// ---------------------------------------------------------------------------

/// Background width of the creative panel.
pub const CREATIVE_IMAGE_W: i32 = 195;
/// Background height of the creative panel.
pub const CREATIVE_IMAGE_H: i32 = 136;
/// Left inset of the 9×5 item grid inside the panel.
pub const CREATIVE_GRID_X: i32 = 9;
/// Top inset of the 9×5 item grid inside the panel.
pub const CREATIVE_GRID_Y: i32 = 18;
/// Left inset of the player hotbar row inside the panel.
pub const CREATIVE_HOTBAR_X: i32 = 9;
/// Top inset of the player hotbar row inside the panel.
pub const CREATIVE_HOTBAR_Y: i32 = 112;
/// Edge of one creative inventory slot.
pub const CREATIVE_SLOT: i32 = 18;
/// Columns of the creative item grid.
pub const CREATIVE_GRID_COLS: usize = 9;
/// Visible rows of the creative item grid.
pub const CREATIVE_GRID_ROWS: usize = 5;

// --- tab strip (`fpi.b(cta)` / `fpi.a(fhz, cta)`) --------------------------

/// `fpi.a(fhz, cta)`'s `blit(x, y, 26, 32)` tab-sprite size.
pub const CREATIVE_TAB_W: i32 = 26;
/// Height of the `26×32` tab sprite.
pub const CREATIVE_TAB_H: i32 = 32;
/// `fpi.b(cta)`'s column pitch: `27 * column`.
pub const CREATIVE_TAB_PITCH: i32 = 27;
/// Entries in `fpi.<clinit>`'s four tab-sprite arrays; vanilla clamps the
/// column into `0..7` before indexing them.
pub const CREATIVE_TAB_COLUMNS: usize = 7;
/// Panel-local y of a top-strip tab sprite: `topPos - 28`.
pub const CREATIVE_TAB_TOP_DRAW_Y: i32 = -28;
/// Panel-local y of a bottom-strip tab sprite: `topPos + imageHeight - 4`.
pub const CREATIVE_TAB_BOTTOM_DRAW_Y: i32 = CREATIVE_IMAGE_H - 4;
/// Panel-local y of a top-strip tab's row origin (`fpi.c(cta)` returns `-32`).
pub const CREATIVE_TAB_TOP_ROW_Y: i32 = -CREATIVE_TAB_H;
/// Inset of the `21×27` click box inside the `26×32` sprite
/// (`fpi.a(fhz, cta, int, int)`).
pub const CREATIVE_TAB_HIT_INSET: i32 = 3;
/// Width of that click box (`fpi.a(fhz, cta, int, int)`).
pub const CREATIVE_TAB_HIT_W: i32 = 21;
/// Height of that click box.
pub const CREATIVE_TAB_HIT_H: i32 = 27;
/// `fpi.a(fhz, cta)` draws each tab's icon this far inside the sprite.
pub const CREATIVE_TAB_ICON_INSET_X: i32 = 5;
/// `fpi.a(fhz, cta)` icon inset from the top of an unselected-row sprite
/// (`y + 8 + (top ? 1 : -1)`), i.e. the top strip's `y + 9`.
pub const CREATIVE_TAB_ICON_INSET_Y_TOP: i32 = 9;
/// The same inset on the bottom strip: `y + 8 - 1`.
pub const CREATIVE_TAB_ICON_INSET_Y_BOTTOM: i32 = 7;

/// Vanilla `fpi.b(cta)`: panel-local x of one tab's `26×32` sprite.
///
/// A left-aligned tab sits at its column's `27` px pitch; the builder's
/// `.alignedRight()` tabs (`hotbar`, `search`, `op_blocks`, `inventory`) are
/// mirrored off the panel's right edge instead, so the strip's last column
/// ends flush with the panel.
pub const fn creative_tab_x(column: usize, aligned_right: bool) -> i32 {
    if aligned_right {
        CREATIVE_IMAGE_W - CREATIVE_TAB_PITCH * CREATIVE_TAB_COLUMNS.saturating_sub(column) as i32 + 1
    } else {
        CREATIVE_TAB_PITCH * column as i32
    }
}

// --- scroller (`fpi.renderBg`) ---------------------------------------------

/// `fpi.renderBg` scroller column origin, `leftPos + 175`.
pub const CREATIVE_SCROLL_X: i32 = 175;
/// `fpi.renderBg` scroller row origin, `topPos + 18`.
pub const CREATIVE_SCROLL_Y: i32 = 18;
/// Track height in `fpi.renderBg` (`yEnd = y + 112`) and in
/// `fpi.b(double, double)`, the 14 px wide drag target.
pub const CREATIVE_SCROLL_TRACK_H: i32 = 112;
/// Width of `fpi.b(double, double)`'s drag target (`x + 14`).
pub const CREATIVE_SCROLL_TRACK_W: i32 = 14;
/// `container/creative_inventory/scroller` destination size.
pub const CREATIVE_SCROLL_THUMB_W: i32 = 12;
/// `container/creative_inventory/scroller` destination height (`blit 12, 15`).
pub const CREATIVE_SCROLL_THUMB_H: i32 = 15;
/// Bytecode `(yEnd - y - 17) * scrollFraction`: the thumb travels
/// `track - 17` px, leaving a 2 px tail under the 15 px sprite.
pub const CREATIVE_SCROLL_TRAVEL: i32 = CREATIVE_SCROLL_TRACK_H - 17;
/// `fpi.mouseDragged`'s `mouseY - y - 7.5f` half-thumb offset.
pub const CREATIVE_SCROLL_THUMB_CENTER: f32 = 7.5;
/// `fpi.mouseDragged`'s divisor, `(yEnd - y) - 15`.
pub const CREATIVE_SCROLL_DRAG_SPAN: f32 = CREATIVE_SCROLL_TRACK_H as f32 - 15.0;

/// `fpi.renderBg`'s thumbnail offset for `fraction` in `0.0..=1.0`.
pub fn creative_scroll_offset(fraction: f32) -> i32 {
    let fraction = if fraction.is_finite() {
        fraction.clamp(0.0, 1.0)
    } else {
        0.0
    };
    (CREATIVE_SCROLL_TRAVEL as f32 * fraction) as i32
}

/// `fpi.mouseDragged`'s scroll fraction for a pointer row: the thumb travels
/// `track - 15` px below its half-height anchor, clamped into `0.0..=1.0`.
pub fn creative_scroll_fraction(pointer_y: i32, panel_y: i32) -> f32 {
    let offset = (pointer_y - (panel_y + CREATIVE_SCROLL_Y)) as f32;
    ((offset - CREATIVE_SCROLL_THUMB_CENTER) / CREATIVE_SCROLL_DRAG_SPAN).clamp(0.0, 1.0)
}

// --- search field and title (`fpi.init`, `fpi.b(fhz, int, int)`) -----------

/// `fpi.init`'s search `EditBox` origin, `leftPos + 82`.
pub const CREATIVE_SEARCH_X: i32 = 82;
/// `fpi.init`'s search `EditBox` row, `topPos + 6`.
pub const CREATIVE_SEARCH_Y: i32 = 6;
/// `fpi.init`'s search `EditBox` width.
pub const CREATIVE_SEARCH_W: i32 = 80;
/// `fpi.init`'s search `EditBox` height.
pub const CREATIVE_SEARCH_H: i32 = 9;
/// `fpi.init`'s placeholder translation key, `Component.translatable(
/// "itemGroup.search")`. The jar's `en_us.json` spells it "Search Items".
pub const CREATIVE_SEARCH_HINT_KEY: &str = "itemGroup.search";
/// `fpi.b(fhz, int, int)` draws the tab title at `leftPos + 8`.
pub const CREATIVE_TITLE_X: i32 = 8;
/// `fpi.b(fhz, int, int)` draws the tab title at `topPos + 6`.
pub const CREATIVE_TITLE_Y: i32 = 6;
/// `fpi.b(fhz, int, int)`'s title colour `4210752` = `0x404040`.
pub const CREATIVE_TITLE_RGB: (u8, u8, u8) = (0x40, 0x40, 0x40);

// --- survival-inventory tab (`fpi.selectTab`) ------------------------------
//
// Bytecode `fpi.selectTab` walks `player.inventoryMenu.slots` and lays the
// forty-six player-menu slots out on `tab_inventory.png`, whose slot wells sit
// exactly where this block says: helmet `(54,6)`, chestplate `(54,33)`,
// leggings `(108,6)`, boots `(108,33)`, offhand `(35,20)`, main inventory at
// `(9,54)..(153,90)` and the hotbar on `(9,112)..(153,112)`.

/// Player-menu slots the survival tab mirrors: `0..=45` of `InventoryMenu`.
pub const CREATIVE_PLAYER_SLOTS: usize = 46;
/// First armour slot (`InventoryMenu` slot 5, the helmet).
pub const CREATIVE_ARMOR_SLOT_FIRST: i16 = 5;
/// Last armour slot (the boots).
pub const CREATIVE_ARMOR_SLOT_LAST: i16 = 8;
/// First main-inventory slot.
pub const CREATIVE_MAIN_SLOT_FIRST: i16 = 9;
/// Last main-inventory slot.
pub const CREATIVE_MAIN_SLOT_LAST: i16 = 35;
/// First hotbar slot.
pub const CREATIVE_HOTBAR_SLOT_FIRST: i16 = 36;
/// Last hotbar slot.
pub const CREATIVE_HOTBAR_SLOT_LAST: i16 = 44;
/// Hotbar cells the creative screen mirrors.
pub const CREATIVE_HOTBAR_SLOTS: usize = 9;
/// The offhand slot.
pub const CREATIVE_OFFHAND_SLOT: i16 = 45;
/// Armour column origin (`54 + (armour index / 2) * 54`).
pub const CREATIVE_ARMOR_X: i32 = 54;
/// Armour row origin (`6 + (armour index % 2) * 27`).
pub const CREATIVE_ARMOR_Y: i32 = 6;
/// Horizontal distance between the two armour columns.
pub const CREATIVE_ARMOR_COLUMN_PITCH: i32 = 54;
/// Vertical distance between the two armour rows.
pub const CREATIVE_ARMOR_ROW_PITCH: i32 = 27;
/// Offhand slot origin.
pub const CREATIVE_OFFHAND_X: i32 = 35;
/// Offhand slot row.
pub const CREATIVE_OFFHAND_Y: i32 = 20;
/// Rows of the survival tab's main inventory.
pub const CREATIVE_INVENTORY_ROWS: usize = 3;
/// Top inset of the survival tab's main inventory (`54 + row * 18`).
pub const CREATIVE_INVENTORY_Y: i32 = 54;
/// The destroy-item well's origin on `tab_inventory.png`
/// (`new Slot(container, 0, 173, 112)`).
pub const CREATIVE_DESTROY_SLOT_X: i32 = 173;
/// The destroy-item well's row.
pub const CREATIVE_DESTROY_SLOT_Y: i32 = 112;
/// Black preview well the survival tab renders the player into:
/// `fpi.renderBg` calls `InventoryScreen.renderEntityInInventoryFollowsMouse`
/// with `leftPos + 73 .. leftPos + 105` and `topPos + 6 .. topPos + 49`.
pub const CREATIVE_PREVIEW_X: i32 = 73;
/// Preview well row.
pub const CREATIVE_PREVIEW_Y: i32 = 6;
/// Preview well width (`105 - 73`).
pub const CREATIVE_PREVIEW_W: i32 = 32;
/// Preview well height (`49 - 6`).
pub const CREATIVE_PREVIEW_H: i32 = 43;
/// `renderEntityInInventoryFollowsMouse`'s `scale` argument (`20`).
pub const CREATIVE_PREVIEW_SCALE: i32 = 20;

/// Vanilla `fpi.selectTab`'s origin for one player-menu slot on the survival
/// tab, or `None` for the five crafting slots vanilla parks at `-2000` (the
/// picker menu never renders them).
pub const fn creative_player_slot_origin(slot: i16) -> Option<(i32, i32)> {
    match slot {
        CREATIVE_ARMOR_SLOT_FIRST..=CREATIVE_ARMOR_SLOT_LAST => {
            let index = (slot - CREATIVE_ARMOR_SLOT_FIRST) as i32;
            Some((
                CREATIVE_ARMOR_X + (index / 2) * CREATIVE_ARMOR_COLUMN_PITCH,
                CREATIVE_ARMOR_Y + (index % 2) * CREATIVE_ARMOR_ROW_PITCH,
            ))
        }
        CREATIVE_OFFHAND_SLOT => Some((CREATIVE_OFFHAND_X, CREATIVE_OFFHAND_Y)),
        CREATIVE_MAIN_SLOT_FIRST..=CREATIVE_HOTBAR_SLOT_LAST => {
            let index = (slot - CREATIVE_MAIN_SLOT_FIRST) as i32;
            let x = CREATIVE_HOTBAR_X + (index % CREATIVE_GRID_COLS as i32) * CREATIVE_SLOT;
            let y = if slot >= CREATIVE_HOTBAR_SLOT_FIRST {
                CREATIVE_HOTBAR_Y
            } else {
                CREATIVE_INVENTORY_Y + (index / CREATIVE_GRID_COLS as i32) * CREATIVE_SLOT
            };
            Some((x, y))
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Book view (`BookViewScreen`, the lectern's screen)
// ---------------------------------------------------------------------------

/// Edge of the `textures/gui/book.png` page frame the screen blits
/// (`BookViewScreen.WIDTH`/`HEIGHT` = 192).
pub const BOOK_PAGE: i32 = 192;
/// `bookY` — the page frame's top edge, two pixels below the viewport top.
pub const BOOK_PAGE_Y: i32 = 2;
/// `font.split(page, 114)` — the page's text wrap width.
pub const BOOK_TEXT_WIDTH: i32 = 114;
/// `BookViewScreen.TEXT_HEIGHT` — the page's vertical text budget, which
/// holds `128 / lineHeight` lines.
pub const BOOK_TEXT_HEIGHT: i32 = 128;
/// First page line's x offset inside the frame (`bookX + 36`).
pub const BOOK_TEXT_X: i32 = 36;
/// First page line's y offset inside the frame.
///
/// Vanilla draws the line at the absolute `32`, and the frame starts at
/// [`BOOK_PAGE_Y`] = 2, so the in-frame offset is `32 - 2`.
pub const BOOK_TEXT_Y: i32 = 30;
/// Page indicator's y offset inside the frame: vanilla's absolute `18`
/// minus [`BOOK_PAGE_Y`].
pub const BOOK_INDICATOR_Y: i32 = 16;
/// Page indicator's right inset: `bookX - width + 192 - 44`.
pub const BOOK_INDICATOR_RIGHT_INSET: i32 = 44;
/// `PageButton` size — the `widget/page_{forward,backward}` sprite.
pub const PAGE_BUTTON: (i32, i32) = (23, 13);
/// Page-button y offset inside the frame: vanilla's absolute `159` minus
/// [`BOOK_PAGE_Y`].
pub const PAGE_BUTTON_Y: i32 = 157;
/// Backward arrow's x offset inside the frame (`i + 43`).
pub const PAGE_BACKWARD_X: i32 = 43;
/// Forward arrow's x offset inside the frame (`i + 116`).
pub const PAGE_FORWARD_X: i32 = 116;

// ---------------------------------------------------------------------------
// Font (`Font`)
// ---------------------------------------------------------------------------

/// Advance between consecutive text lines. Vanilla's font is 9 px tall per
/// line, so stacked labels never touch; single-line heights keep using
/// [`crate::draw::GLYPH_SIZE`] because this renderer's glyphs are 8 px.
pub const FONT_LINE_HEIGHT: u32 = 9;

// ---------------------------------------------------------------------------
// Chat window (`ChatComponent`)
// ---------------------------------------------------------------------------

/// `Options.chatWidth`'s shipped default. Vanilla measures the chat window in
/// this 0..1 setting, not in screen pixels.
pub const CHAT_WIDTH_SETTING_DEFAULT: f32 = 1.0;
/// `Options.chatHeight`'s shipped default.
pub const CHAT_HEIGHT_SETTING_DEFAULT: f32 = 1.0;
/// `Options.chatLineSpacing`'s shipped default.
pub const CHAT_LINE_SPACING_DEFAULT: f32 = 0.0;

/// Chat window width in logical px — Vanilla `ChatComponent.getWidth(double)`,
/// `Mth.floor(d * 280 + 40)` (`fin.a(D)I`). At the default setting this is the
/// `320` px `StringSplitter` budget `addMessage`/`wrapComponents` wrap against.
pub fn chat_window_width(chat_width: f32) -> i32 {
    (f64::from(chat_width) * 280.0 + 40.0).floor() as i32
}

/// Chat window height in logical px — `ChatComponent.getHeight(double)`,
/// `Mth.floor(d * 160 + 20)` (`fin.b(D)I`). At the default setting this is
/// `180` px, i.e. twenty of the [`chat_line_height`] rows.
pub fn chat_window_height(chat_height: f32) -> i32 {
    (f64::from(chat_height) * 160.0 + 20.0).floor() as i32
}

/// One chat row's pitch — `ChatComponent.getLineHeight()`,
/// `(int) (9 * (chatLineSpacing + 1))` (`fin.o()I`). Rows step by this, not by
/// the 8-px glyph cell.
pub fn chat_line_height(chat_line_spacing: f32) -> i32 {
    (9.0 * (f64::from(chat_line_spacing) + 1.0)) as i32
}

/// Visible chat rows — `ChatComponent.j()`, `getHeight() / getLineHeight()`
/// (`fin.j()I`), the `render` loop's row bound. Twenty rows at the shipped
/// defaults; a message that wraps past it loses its oldest rows, exactly like
/// Vanilla's scrollback window.
pub fn chat_visible_rows(window_height: i32, line_height: i32) -> usize {
    let line_height = line_height.max(1);
    (window_height.max(0) / line_height) as usize
}

// ---------------------------------------------------------------------------
// Anvil (`AnvilScreen`)
// ---------------------------------------------------------------------------

/// `AnvilScreen`'s rename text-field sprite box:
/// `AnvilScreen.renderBg` blits `container/anvil/text_field` — or
/// `text_field_disabled` while slot 0 is empty — at `i + 59, j + 20` with the
/// sprite's own `110 × 16` footprint.
pub const ANVIL_TEXT_FIELD_SPRITE: (i32, i32, i32, i32) = (59, 20, 110, 16);

/// `AnvilScreen.subInit`'s `EditBox`: `new EditBox(font, i + 62, j + 24, 103,
/// 12, …)`.
///
/// This is the editable box *inside* [`ANVIL_TEXT_FIELD_SPRITE`], and it is
/// the only rectangle that takes clicks: vanilla gives the widget
/// `setBordered(false)`, so the sprite draws the frame and the box itself
/// paints just its text at its own origin. The old `(29, 27, 96, 12)`
/// rectangle sat on the panel's hammer artwork and over the input well.
pub const ANVIL_TEXT_FIELD_EDIT: (i32, i32, i32, i32) = (62, 24, 103, 12);

/// `AnvilScreen.renderLabels`' repair-cost baseline (`int n = 69`).
pub const ANVIL_COST_LABEL_Y: i32 = 69;

/// `AnvilScreen.renderLabels`' right inset: the label is drawn right-aligned
/// at `imageWidth - 8 - font.width(label)`.
pub const ANVIL_COST_LABEL_RIGHT_INSET: i32 = 8;

/// Padding of the translucent backing box around the repair-cost label:
/// vanilla fills `(x - 2, y - 2) … (imageWidth - 8 + 2, y + 9 + 2)`.
pub const ANVIL_COST_BOX_PAD: i32 = 2;

/// `AnvilScreen.renderLabels`' backing box for `text_w` px of cost text, in
/// panel-local GUI px: `fill(x - 2, 67, imageWidth - 6, 80)` where
/// `x = imageWidth - 8 - text_w`.
pub const fn anvil_cost_box(panel_w: i32, text_w: i32) -> (i32, i32, i32, i32) {
    let pad = ANVIL_COST_BOX_PAD;
    let x = anvil_cost_label_x(panel_w, text_w) - pad;
    let y = ANVIL_COST_LABEL_Y - pad;
    let right = panel_w - ANVIL_COST_LABEL_RIGHT_INSET + pad;
    let bottom = ANVIL_COST_LABEL_Y + FONT_LINE_HEIGHT as i32 + pad;
    (x, y, right - x, bottom - y)
}

/// Right-aligned origin of the repair-cost label inside a `panel_w` panel.
pub const fn anvil_cost_label_x(panel_w: i32, text_w: i32) -> i32 {
    panel_w - ANVIL_COST_LABEL_RIGHT_INSET - text_w
}

// ---------------------------------------------------------------------------
// Enchanting table (`EnchantmentScreen`)
// ---------------------------------------------------------------------------

/// `EnchantmentScreen.renderBg`'s offer-row origin (`int n = k + 60`,
/// `int o = l + 14 + 19 * m`).
pub const ENCHANT_OFFER_X: i32 = 60;
/// First offer row's top edge (`l + 14`).
pub const ENCHANT_OFFER_Y: i32 = 14;
/// Vertical pitch between offer rows (`19 * m`).
pub const ENCHANT_OFFER_PITCH: i32 = 19;
/// Offer-row sprite width — the `108 × 19`
/// `container/enchanting_table/enchantment_slot` footprint.
pub const ENCHANT_OFFER_W: i32 = 108;
/// Offer-row sprite height.
pub const ENCHANT_OFFER_H: i32 = 19;
/// Offer rows `EnchantmentMenu` exposes.
pub const ENCHANT_OFFER_ROWS: usize = 3;

/// Panel-local origin of offer row `row` (`0..3`).
pub const fn enchant_offer_origin(row: usize) -> (i32, i32) {
    (
        ENCHANT_OFFER_X,
        ENCHANT_OFFER_Y + ENCHANT_OFFER_PITCH * row as i32,
    )
}

/// Level-badge inset inside the row sprite: vanilla draws `"" + (m + 1)` at
/// `(n + 1, o + 1)` so the digit lands on the sprite's orb cell.
pub const ENCHANT_BADGE_INSET: (i32, i32) = (1, 1);

/// Riddle/name text inset inside the row, right of the orb cell.
pub const ENCHANT_LABEL_INSET: (i32, i32) = (20, 5);

/// Right inset of the level requirement (`n + 108 - 2 - font.width(cost)`).
pub const ENCHANT_COST_RIGHT_INSET: i32 = 2;
/// Baseline offset of the level requirement inside the row (`o + 10`).
pub const ENCHANT_COST_Y_INSET: i32 = 10;

/// Right-aligned origin of offer row `row`'s level requirement.
pub const fn enchant_cost_x(row: usize, text_w: i32) -> i32 {
    let (x, _) = enchant_offer_origin(row);
    x + ENCHANT_OFFER_W - ENCHANT_COST_RIGHT_INSET - text_w
}

// ---------------------------------------------------------------------------
// Beacon (`BeaconScreen`)
// ---------------------------------------------------------------------------

/// `BeaconScreen.BeaconScreenButton` edge (`22 × 22`) — every power button as
/// well as Confirm and Cancel shares this square sprite frame.
pub const BEACON_CELL_W: i32 = 22;
/// Height of one `BeaconScreenButton`.
pub const BEACON_CELL_H: i32 = 22;
/// Inset of the 18×18 `mob_effect/*` / `confirm` / `cancel` icon inside the
/// 22×22 button frame (`BeaconScreen.renderIcon`: `x + 2, y + 2, 18, 18`).
pub const BEACON_ICON_INSET: i32 = 2;
/// Edge of the icon drawn inside every beacon button.
pub const BEACON_ICON_SIZE: i32 = 18;
/// Leftmost primary button x (for compatibility with row callers).
pub const BEACON_CELL_X: i32 = 53;
/// First primary tier's y (`BeaconScreen.init`: `topPos + 22`).
pub const BEACON_CELL_Y: i32 = 22;
/// Horizontal pitch between two 22 px beacon buttons (`22 + 2`).
pub const BEACON_CELL_COL_PITCH: i32 = 24;
/// Vertical pitch between primary pyramid tiers (`BeaconScreen.init`: `25`).
pub const BEACON_CELL_ROW_PITCH: i32 = 25;

/// Panel-local origin of one `BeaconScreen.init` power button (`22 × 22`) for
/// pyramid `tier` (`1..=4`) and `column` (`0..=1`), aligned pixel-for-pixel
/// with `textures/gui/container/beacon.png`:
/// - Primary tiers 1–2 (2 buttons, centered at `x = 76`): `(53, 22)`, `(77, 22)`,
///   `(53, 47)`, `(77, 47)`.
/// - Primary tier 3 (1 button, centered at `x = 76`): `(65, 72)`.
/// - Secondary tier 4 (2 buttons, centered at `x = 167`): `(144, 47)`, `(168, 47)`.
pub const fn beacon_cell_origin(tier: i16, column: i16) -> (i32, i32) {
    match (tier, column) {
        (1, 0) => (53, 22),
        (1, 1) => (77, 22),
        (2, 0) => (53, 47),
        (2, 1) => (77, 47),
        (3, 0) => (65, 72),
        (4, 0) => (144, 47),
        (4, 1) => (168, 47),
        _ => (
            BEACON_CELL_X + BEACON_CELL_COL_PITCH * column as i32,
            BEACON_CELL_Y + BEACON_CELL_ROW_PITCH * (tier as i32 - 1),
        ),
    }
}

/// `BeaconScreen.init`: `BeaconConfirmButton(leftPos + 164, topPos + 107)`, 22×22.
pub const BEACON_CONFIRM_CELL: (i32, i32, i32, i32) = (164, 107, 22, 22);
/// `BeaconScreen.init`: `BeaconCancelButton(leftPos + 190, topPos + 107)`, 22×22.
pub const BEACON_CANCEL_CELL: (i32, i32, i32, i32) = (190, 107, 22, 22);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotbar_centres_and_anchors_at_the_vanilla_offsets() {
        for w in [320, 640, 854, 1280, 1920] {
            let x = hotbar_x(w);
            assert_eq!(x, w / 2 - 91);
            // The strip is horizontally centred to within the odd-width
            // half pixel vanilla itself ignores.
            assert!((x + HOTBAR_WIDTH / 2 - w / 2).abs() <= 1);
            assert_eq!(hotbar_slot_x(w, 0), x);
            assert_eq!(hotbar_slot_x(w, 8), x + 160);
            assert_eq!(hotbar_item_x(w, 0), w / 2 - 90 + 2);
            assert_eq!(hotbar_item_x(w, 8), w / 2 - 90 + 8 * 20 + 2);
            assert_eq!(hotbar_select_x(w, 0), w / 2 - 92);
            assert_eq!(offhand_left_x(w), w / 2 - 120);
            assert_eq!(offhand_right_x(w), w / 2 + 91);
            assert_eq!(vitals_left_x(w), w / 2 - 91);
            assert_eq!(vitals_right_x(w), w / 2 + 91);
            assert_eq!(xp_bar_x(w), w / 2 - 91);
        }
        assert_eq!(hotbar_y(360), 338);
        assert_eq!(hotbar_select_y(360), 337);
        assert_eq!(hotbar_item_y(360), 341);
        assert_eq!(offhand_y(360), 337);
        assert_eq!(vitals_bottom_row_y(360), 321);
        assert_eq!(vitals_upper_row_y(360), 311);
        assert_eq!(xp_bar_y(360), 331);
        // The reserved bottom block is offhand + slot pitch + hotbar.
        assert_eq!(HOTBAR_BLOCK_WIDTH, 211);
        assert_eq!(HOTBAR_RESERVE, 22);
    }

    #[test]
    fn vitals_rows_sit_above_the_hotbar_and_below_the_xp_bar() {
        let h = 720;
        // hearts/food (9 px tall) bottom out one pixel above the XP bar.
        assert!(vitals_bottom_row_y(h) + 9 < xp_bar_y(h));
        // The XP bar clears the hotbar strip.
        assert!(xp_bar_y(h) + XP_BAR_HEIGHT <= hotbar_y(h));
        assert_eq!(vitals_bottom_row_y(h), hotbar_y(h) - 17);
    }

    #[test]
    fn xp_level_sits_four_pixels_below_the_vitals_row() {
        // `Gui.renderExperienceLevel`: `y = h - 31 - 4 = h - 35`.
        assert_eq!(XP_LEVEL_Y_OFFSET, 31 + 4);
        assert_eq!(XP_LEVEL_Y_OFFSET, 35);
        // It is its own anchor: four pixels below the hearts/food row, so the
        // number starts where the 9 px vitals band ends instead of over it.
        assert_eq!(XP_LEVEL_Y_OFFSET + 4, VITALS_BOTTOM_ROW_Y_OFFSET);
        // At 360 logical px that is y = 325 (the pre-fix `h - 39` put it on
        // the hearts row at 321).
        assert_eq!(360 - XP_LEVEL_Y_OFFSET, 325);
        assert_eq!(vitals_bottom_row_y(360), 321);
        for h in [360, 720, 1080] {
            assert_eq!(h - XP_LEVEL_Y_OFFSET, h - 35);
            assert!(h - XP_LEVEL_Y_OFFSET > h - VITALS_BOTTOM_ROW_Y_OFFSET);
        }
    }

    #[test]
    fn xp_fill_crops_against_the_183px_source_span() {
        assert_eq!(xp_bar_fill(0.0), 0);
        assert_eq!(xp_bar_fill(1.0), XP_BAR_WIDTH);
        assert_eq!(xp_bar_fill(0.5), 91);
        assert_eq!(xp_bar_fill(f32::NAN), 0);
        assert_eq!(xp_bar_fill(-1.0), 0);
        assert_eq!(xp_bar_fill(4.0), XP_BAR_WIDTH);
    }

    #[test]
    fn bossbars_stack_until_the_upper_third_without_a_bar_cap() {
        assert_eq!(boss_bar_y(0), 12);
        assert_eq!(boss_bar_y(1), 31);
        assert_eq!(boss_bar_y(2), 50);
        // 720 / 3 = 240 -> bars at 12, 31, ... up to 221 all fit.
        assert_eq!(visible_boss_bars(20, 720), 12);
        assert_eq!(visible_boss_bars(3, 720), 3);
        // A 60-logical-px viewport only has room above y = 20.
        assert_eq!(visible_boss_bars(5, 60), 1);
        assert_eq!(boss_bar_stack_bottom(0, 720), 4);
        assert_eq!(boss_bar_stack_bottom(1, 720), 19);
        assert_eq!(boss_bar_stack_bottom(3, 720), 57);
    }

    #[test]
    fn effect_columns_pack_leftwards_from_the_right_edge_in_two_rows() {
        let w = 320;
        // Two beneficial and two harmful effects occupy the audit's oracle
        // slots: (w-25,1) (w-50,1) (w-25,27) (w-50,27).
        assert_eq!(effect_column_x(w, 0), w - 25);
        assert_eq!(effect_column_x(w, 1), w - 50);
        assert_eq!(EFFECT_BENEFICIAL_Y, 1);
        assert_eq!(EFFECT_HARMFUL_Y, 27);
        // The columns never overlap: the second row starts one plate plus
        // its one-pixel gap below the first.
        assert_eq!(EFFECT_HARMFUL_Y - EFFECT_BENEFICIAL_Y, EFFECT_PITCH + 1);
        // The plate leaves exactly the icon inset free on every side.
        assert_eq!(EFFECT_CELL - EFFECT_ICON, EFFECT_ICON_INSET * 2);
    }

    #[test]
    fn effect_icon_alpha_is_opaque_until_the_fade_window() {
        // More than ten seconds left (and the infinite sentinel) never fade.
        assert_eq!(effect_icon_alpha(200), 1.0);
        assert_eq!(effect_icon_alpha(1200), 1.0);
        assert_eq!(effect_icon_alpha(u32::MAX), 1.0);
        // Inside the window the pulse is bounded and actually modulates.
        for remaining in 0..EFFECT_FADE_TICKS {
            let alpha = effect_icon_alpha(remaining);
            assert!(
                (0.0..=1.0).contains(&alpha),
                "alpha {alpha} out of range at {remaining} ticks"
            );
        }
        assert!(effect_icon_alpha(199) < 1.0);
        assert!(
            (0..10).any(|offset| {
                (effect_icon_alpha(150 + offset) - effect_icon_alpha(151 + offset)).abs()
                    > f32::EPSILON
            }),
            "the cosine lobe must move the alpha between ticks"
        );
    }

    #[test]
    fn chat_window_is_the_vanilla_component_geometry() {
        // `ChatComponent.getWidth`: floor(1.0 * 280 + 40) = 320 px of
        // `StringSplitter` budget at the shipped setting.
        assert_eq!(chat_window_width(CHAT_WIDTH_SETTING_DEFAULT), 320);
        // `getHeight`: floor(1.0 * 160 + 20) = 180 px.
        assert_eq!(chat_window_height(CHAT_HEIGHT_SETTING_DEFAULT), 180);
        // `getLineHeight`: 9 * (spacing + 1).
        assert_eq!(chat_line_height(CHAT_LINE_SPACING_DEFAULT), 9);
        assert_eq!(chat_line_height(0.5), 13);
        // `j()`: getHeight() / getLineHeight() = the render loop's row bound.
        assert_eq!(
            chat_visible_rows(
                chat_window_height(CHAT_HEIGHT_SETTING_DEFAULT),
                chat_line_height(CHAT_LINE_SPACING_DEFAULT)
            ),
            20
        );
        // The setting is a fraction of the window, not the screen: a half
        // window is 180 x 100 px, i.e. 11 rows of the same pitch.
        assert_eq!(chat_window_width(0.5), 180);
        assert_eq!(chat_window_height(0.5), 100);
        assert_eq!(chat_visible_rows(100, 9), 11);
        assert_eq!(chat_visible_rows(0, 9), 0);
    }

    #[test]
    fn creative_tab_strip_is_the_vanilla_pitch_and_right_alignment() {
        // Left-aligned columns sit on the 27 px pitch `fpi.b(cta)` computes.
        assert_eq!(creative_tab_x(0, false), 0);
        assert_eq!(creative_tab_x(1, false), 27);
        assert_eq!(creative_tab_x(4, false), 108);
        // `.alignedRight()` mirrors off the panel: `195 - 27 * (7 - column) + 1`.
        assert_eq!(creative_tab_x(5, true), 142);
        assert_eq!(creative_tab_x(6, true), 169);
        // The last column ends flush with the panel's right edge.
        assert_eq!(creative_tab_x(6, true) + CREATIVE_TAB_W, CREATIVE_IMAGE_W);
        // Adjacent columns leave exactly the 1 px seam the sprites draw,
        // within each alignment run.
        assert_eq!(
            creative_tab_x(3, false) + CREATIVE_TAB_W + 1,
            creative_tab_x(4, false)
        );
        assert_eq!(
            creative_tab_x(5, true) + CREATIVE_TAB_W + 1,
            creative_tab_x(6, true)
        );
        // Sprite and row origins: the top strip hangs 28 px above the panel and
        // its click box is measured from the `-32` row origin.
        assert_eq!(CREATIVE_TAB_TOP_DRAW_Y, -28);
        assert_eq!(CREATIVE_TAB_BOTTOM_DRAW_Y, 132);
        assert_eq!(CREATIVE_TAB_TOP_ROW_Y, -32);
        assert_eq!(CREATIVE_TAB_TOP_DRAW_Y - 4, CREATIVE_TAB_TOP_ROW_Y);
        // The two strips overlap their panel edge by exactly 4 px.
        assert_eq!(CREATIVE_TAB_TOP_DRAW_Y + CREATIVE_TAB_H, 4);
        assert_eq!(CREATIVE_IMAGE_H - CREATIVE_TAB_BOTTOM_DRAW_Y, 4);
    }

    #[test]
    fn creative_scroller_travels_the_vanilla_track() {
        assert_eq!(CREATIVE_SCROLL_TRAVEL, 95);
        assert_eq!(creative_scroll_offset(0.0), 0);
        assert_eq!(creative_scroll_offset(1.0), CREATIVE_SCROLL_TRAVEL);
        assert_eq!(creative_scroll_offset(0.5), 47);
        assert_eq!(creative_scroll_offset(f32::NAN), 0);
        // The thumb never leaves the 112 px groove.
        assert!(creative_scroll_offset(1.0) + CREATIVE_SCROLL_THUMB_H <= CREATIVE_SCROLL_TRACK_H);
        // `fpi.mouseDragged`: `(mouseY - y - 7.5) / (112 - 15)`, clamped.
        assert_eq!(creative_scroll_fraction(18, 0), 0.0);
        assert_eq!(creative_scroll_fraction(0, 0), 0.0);
        assert!((creative_scroll_fraction(18 + 56, 0) - 0.5).abs() < 1.0e-6);
        assert_eq!(creative_scroll_fraction(400, 0), 1.0);
        // A panel that is not at the origin still resolves the same rows.
        assert_eq!(creative_scroll_fraction(40, 22), 0.0);
    }

    #[test]
    fn creative_survival_slots_are_the_select_tab_origins() {
        // Armour is a 2x2 block right of the preview well: `54 + i / 2 * 54`,
        // `6 + i % 2 * 27`.
        assert_eq!(creative_player_slot_origin(5), Some((54, 6)));
        assert_eq!(creative_player_slot_origin(6), Some((54, 33)));
        assert_eq!(creative_player_slot_origin(7), Some((108, 6)));
        assert_eq!(creative_player_slot_origin(8), Some((108, 33)));
        // Offhand sits left of the well, the destroy slot on the hotbar row.
        assert_eq!(creative_player_slot_origin(45), Some((35, 20)));
        assert_eq!(
            (CREATIVE_DESTROY_SLOT_X, CREATIVE_DESTROY_SLOT_Y),
            (173, 112)
        );
        assert_eq!(
            creative_player_slot_origin(9),
            Some((CREATIVE_GRID_X, CREATIVE_INVENTORY_Y))
        );
        assert_eq!(creative_player_slot_origin(35), Some((153, 90)));
        assert_eq!(creative_player_slot_origin(36), Some((9, CREATIVE_HOTBAR_Y)));
        assert_eq!(
            creative_player_slot_origin(44),
            Some((153, CREATIVE_HOTBAR_Y))
        );
        // The five crafting slots are the ones vanilla parks off-panel.
        for slot in 0..CREATIVE_ARMOR_SLOT_FIRST {
            assert_eq!(creative_player_slot_origin(slot), None);
        }
        // Every mirrored slot is a distinct on-panel well, and none of them
        // collides with the preview well or leaves the 195x136 panel.
        let mut seen = std::collections::BTreeSet::new();
        for slot in CREATIVE_ARMOR_SLOT_FIRST..=CREATIVE_OFFHAND_SLOT {
            let (x, y) = creative_player_slot_origin(slot).expect("survival slot");
            assert!(seen.insert((x, y)), "slot {slot} duplicates an origin");
            assert!(x >= 0 && y >= 0);
            assert!(x + CREATIVE_SLOT <= CREATIVE_IMAGE_W);
            assert!(y + CREATIVE_SLOT <= CREATIVE_IMAGE_H);
            let preview = (CREATIVE_PREVIEW_X, CREATIVE_PREVIEW_Y);
            assert!(
                x + CREATIVE_SLOT <= preview.0
                    || x >= preview.0 + CREATIVE_PREVIEW_W
                    || y + CREATIVE_SLOT <= preview.1
                    || y >= preview.1 + CREATIVE_PREVIEW_H,
                "slot {slot} at ({x}, {y}) overlaps the preview well"
            );
        }
    }

    #[test]
    fn screen_anchors_are_the_vanilla_offsets() {
        assert_eq!(title_top(720), 228);
        assert_eq!(title_top(360), 138);
        assert_eq!(death_btn1_y(720), 252);
        assert_eq!(death_btn2_y(720), 276);
        assert_eq!(DEATH_BTN_W, 200);
        assert_eq!(DEATH_ENABLE_DELAY_TICKS, 20);
        assert_eq!(title_top(720) - 48, 720 / 4);
        assert_eq!(death_btn1_y(720) - 72, 720 / 4);
        assert_eq!(FONT_LINE_HEIGHT, 9);
    }

    #[test]
    fn anvil_text_field_is_the_vanilla_edit_box_inside_the_sprite() {
        // `blitSprite(TEXT_FIELD_SPRITE, i + 59, j + 20, 110, 16)`.
        assert_eq!(ANVIL_TEXT_FIELD_SPRITE, (59, 20, 110, 16));
        // `new EditBox(font, i + 62, j + 24, 103, 12, …)` — the bordered=false
        // box sits 3 px right and 4 px below the sprite's origin, and leaves
        // a 4 px right margin inside the 110 px sprite (`3 + 103 + 4 = 110`).
        assert_eq!(ANVIL_TEXT_FIELD_EDIT, (62, 24, 103, 12));
        let (sx, sy, sw, sh) = ANVIL_TEXT_FIELD_SPRITE;
        let (ex, ey, ew, eh) = ANVIL_TEXT_FIELD_EDIT;
        assert!(ex > sx && ey > sy);
        assert_eq!(ex - sx, 3);
        assert_eq!(ey - sy, 4);
        assert_eq!(sx + sw - (ex + ew), 4);
        assert_eq!(sy + sh - (ey + eh), 0);
        // The old invented rectangle started at `(29, 27)`, overlapping the
        // hammer artwork on the left; vanilla's sprite starts at `59` (edit
        // box at `62`), clear of the hammer.
        assert!(sx > 29 && ex > 59, "the field starts right of the hammer");
    }

    #[test]
    fn anvil_repair_cost_is_right_aligned_with_a_padded_box() {
        // `AnvilScreen.renderLabels`: x = imageWidth - 8 - font.width(label).
        assert_eq!(anvil_cost_label_x(176, 0), 168);
        assert_eq!(anvil_cost_label_x(176, 40), 128);
        assert_eq!(ANVIL_COST_LABEL_Y, 69);
        // `fill(x - 2, 67, imageWidth - 6, 80)`.
        let (x, y, w, h) = anvil_cost_box(176, 40);
        assert_eq!((x, y), (128 - 2, 69 - 2));
        assert_eq!(x + w, 176 - 8 + 2);
        assert_eq!(y + h, 69 + FONT_LINE_HEIGHT as i32 + 2);
        assert_eq!(w, 40 + 2 * ANVIL_COST_BOX_PAD);
    }

    #[test]
    fn enchant_offer_rows_are_the_vanilla_60_14_108_19_grid() {
        assert_eq!(enchant_offer_origin(0), (60, 14));
        assert_eq!(enchant_offer_origin(1), (60, 33));
        assert_eq!(enchant_offer_origin(2), (60, 52));
        for row in 0..ENCHANT_OFFER_ROWS {
            let (x, y) = enchant_offer_origin(row);
            assert_eq!(x, ENCHANT_OFFER_X);
            assert_eq!(y, ENCHANT_OFFER_Y + ENCHANT_OFFER_PITCH * row as i32);
            // The three 19 px rows tile the table's left column without gaps.
            assert_eq!(
                enchant_offer_origin(row).1 + ENCHANT_OFFER_H,
                enchant_offer_origin(row + 1).1
            );
        }
        // Requirement right-aligned two pixels inside the 108 px row.
        assert_eq!(enchant_cost_x(1, 0), 60 + 108 - 2);
        assert_eq!(enchant_cost_x(1, 9), 60 + 108 - 2 - 9);
        assert_eq!(ENCHANT_COST_Y_INSET, 10);
        assert_eq!(ENCHANT_BADGE_INSET, (1, 1));
    }

    #[test]
    fn beacon_cells_are_the_two_column_tier_grid() {
        // `BeaconScreen.init` exact 22×22 coordinates aligned to `beacon.png`.
        assert_eq!(BEACON_CELL_W, 22);
        assert_eq!(BEACON_CELL_H, 22);
        assert_eq!(beacon_cell_origin(1, 0), (53, 22));
        assert_eq!(beacon_cell_origin(1, 1), (77, 22));
        assert_eq!(beacon_cell_origin(2, 0), (53, 47));
        assert_eq!(beacon_cell_origin(2, 1), (77, 47));
        assert_eq!(beacon_cell_origin(3, 0), (65, 72));
        assert_eq!(beacon_cell_origin(4, 0), (144, 47));
        assert_eq!(beacon_cell_origin(4, 1), (168, 47));
        assert_eq!(BEACON_CONFIRM_CELL, (164, 107, 22, 22));
        assert_eq!(BEACON_CANCEL_CELL, (190, 107, 22, 22));
        const { assert!(BEACON_CELL_W <= BEACON_CELL_COL_PITCH) };
        const { assert!(BEACON_CELL_H <= BEACON_CELL_ROW_PITCH) };
        for id in crate::container_screen::MOUNT_MENU_ID_BASE..=crate::container_screen::MOUNT_MENU_ID_MAX {
            assert_eq!(
                crate::draw::VanillaContainerTextureId::for_menu_id(id),
                Some(crate::draw::VanillaContainerTextureId::Horse)
            );
        }
    }
}
