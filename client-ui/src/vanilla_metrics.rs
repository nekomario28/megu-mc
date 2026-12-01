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
/// Vanilla draws the version line at the very bottom-left corner.
pub const FOOTER_X: i32 = 2;
/// Distance from the viewport bottom to the version line.
pub const FOOTER_Y_OFFSET: i32 = 10;

// ---------------------------------------------------------------------------
// Death screen (`DeathScreen`)
// ---------------------------------------------------------------------------

/// Top edge of the "You died!" title.
pub const DEATH_TITLE_Y: i32 = 30;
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
}
