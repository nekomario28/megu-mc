// SPDX-License-Identifier: LGPL-3.0-or-later
//! HUD occupancy reservations plus the heart/air/ping icon row painters.

use crate::state::UiState;
use crate::draw::{UiColor, UiRect, hud_sprite_ids, palette as pal, text_width};
use crate::hud_sprite_catalog::{
    HeartAnimation, HeartFamily, HeartJitter, HeartRow, HUD_AIR_BURSTING, REGENERATION_BOUNCE_PX,
    heart_row_for, regeneration_bounces, vehicle_heart_row,
};
use crate::vanilla_metrics as vm;
use crate::vanilla_widgets::{item_cooldown_curtain, ITEM_COOLDOWN_TINT};
use super::*;

/// Every rectangle the in-game HUD occupies, in *physical* pixels, for
/// overlays that composite after [`layout_screen`]. Mirrors the `hud()`
/// collision model exactly — same scale, same constants, same clip math —
/// so a later overlay can prove zero overlap against bossbars,
/// chat, the hotbar stack, and the rest. The Compact Debug HUD box is deliberately
/// absent: it is itself managed against the legacy subtitle stack and
/// anchors to corners the spatial panel only reaches on degenerate
/// layouts.
pub(crate) fn hud_occupied_rects(state: &UiState, width: u32, height: u32) -> Vec<UiRect> {
    let mut rects = Vec::new();
    hud_occupied_rects_into(state, width, height, &mut rects);
    rects
}

/// Fill a reusable buffer with the physical HUD occupancy rectangles.
pub fn hud_occupied_rects_into(state: &UiState, width: u32, height: u32, rects: &mut Vec<UiRect>) {
    rects.clear();
    let hud = &state.hud;
    let s = layout_scale(state, width, height);
    if s <= 0 {
        return;
    }
    let w = (width.min(i32::MAX as u32) as i32 + s - 1) / s;
    let h = (height.min(i32::MAX as u32) as i32 + s - 1) / s;
    if w <= 0 || h <= 0 {
        return;
    }
    let cx = w / 2;

    // Hotbar block (offhand + 9 slots), vitals columns, XP — the same
    // creative/spectator gates `hud()` applies to the draw.
    let show_vitals = hud.game_mode != 1 && hud.game_mode != 3;
    let show_hotbar = hud.game_mode != 3;
    let hotbar_layout = HotbarLayout::new(w, h);
    // Every lower-screen row (actionbar, subtitles, conflict switcher,
    // chat, badge) resolves through the painter's own geometry pass.
    let stack = HudStackGeom::new(state, w, h, hotbar_layout, show_vitals, "scrolled");

    // Logical-px accumulator; converted to physical at the end.
    {
        let mut add = |x: i32, y: i32, rw: i32, rh: i32| {
            if rw > 0 && rh > 0 {
                rects.push(UiRect::new(x, y, rw as u32, rh as u32));
            }
        };

        let hotbar_block = stack.hotbar_block;
        if show_hotbar {
            add(
                hotbar_block.x,
                hotbar_block.y,
                hotbar_block.w as i32,
                hotbar_block.h as i32,
            );
        }
        if show_vitals {
            // Experience bar (182×5 at `h - 29`) and the level number in
            // the empty centre of the hearts/hunger band.
            add(
                vm::xp_bar_x(w),
                vm::xp_bar_y(h),
                vm::XP_BAR_WIDTH,
                vm::XP_BAR_HEIGHT,
            );
            if hud.xp_level > 0 {
                add(
                    cx - 24,
                    h - vm::XP_LEVEL_Y_OFFSET,
                    48,
                    vm::FONT_LINE_HEIGHT as i32,
                );
            }
            add(
                stack.vl.start,
                stack.vtop_l,
                VitalRow::OCCUPIED_WIDTH,
                stack.vitals_bottom - stack.vtop_l,
            );
            add(
                stack.vr.start,
                stack.vtop_r,
                VitalRow::OCCUPIED_WIDTH,
                stack.vitals_bottom - stack.vtop_r,
            );
        }

        if let Some(r) = stack.abar_rect {
            add(r.x, r.y, r.w as i32, r.h as i32);
        }
        for (_, y, left) in &stack.subtitle_rows {
            add(*left, *y, w - 4 - left, 10);
        }
        if let Some((_, r)) = &stack.conflict {
            add(r.x, r.y, r.w as i32, r.h as i32);
        }
        for row in &stack.chat_rows {
            add(2, row.y - 1, row.width + 6, stack.chat_pitch);
        }
        // Scroll-lock badge in the freed bottom slot (`hud()` mirror).
        if let Some((_, y, bw)) = &stack.chat_badge {
            add(2, y - 1, bw + 2, 10);
        }

        // Bossbar stack (name label above each `182×5` bar row).
        let limit = h / 3;
        for (i, (name, _)) in hud.bossbars.iter().enumerate() {
            let y = vm::boss_bar_y(i);
            if y >= limit {
                break;
            }
            let bw = vm::BOSS_BAR_WIDTH.min((w - 8).max(8));
            let clipped = hud_str(name, ((w - 8) / 8).max(0) as usize);
            let nw = text_width(&clipped, 1) as i32;
            let row_w = bw.max(nw);
            add(
                cx - row_w / 2,
                (y - 9).max(0),
                row_w,
                vm::BOSS_BAR_HEIGHT + 9,
            );
        }

        // Player-list overlay panel and held map.
        if hud.show_player_list {
            let geo = player_list_geometry(hud, w, h, hud_bossbar_bottom(hud, h));
            add(geo.panel_x, geo.panel_y, geo.panel_w, geo.panel_h);
        }
        if let Some(rect) = held_map_rect(state, w, h) {
            add(
                rect.x - 2,
                rect.y - 11,
                rect.w as i32 + 4,
                rect.h as i32 + 13,
            );
        }
    }

    for rect in rects.iter_mut() {
        *rect = logical_rect_to_physical(*rect, s);
    }
}

/// Paint one hotbar cell: the procedural slot fill/border when the host
/// has not bound the vanilla frame sprite, the `24×23` moving selection
/// frame when this cell is the selected one, and the 16×16 `ItemIcon`
/// (which renders the JAR item sprite when an `ItemIconAtlas` is bound, or
/// its deterministic swatch+monogram fallback otherwise).
///
/// `item_origin` is the cell's 16×16 item cell — `HotbarLayout::item_rect` for
/// a hotbar slot, `HotbarLayout::offhand_item_rect` for the offhand frame.
pub(crate) fn slot_cell(
    ctx: &mut Ctx,
    frame: UiRect,
    item_origin: UiRect,
    item: Option<&String>,
    selection: Option<UiRect>,
    frame_skinned: bool,
) {
    let (x, y, w, h) = (frame.x, frame.y, frame.w as i32, frame.h as i32);
    if !frame_skinned {
        ctx.fill(x, y, w, h, pal::SLOT);
        ctx.border(
            x,
            y,
            w,
            h,
            if selection.is_some() {
                pal::BUTTON_BORDER_HOVER
            } else {
                pal::PANEL_BORDER
            },
        );
    } else if let Some(sel) = selection {
        if !ctx.hud_sprite(
            hud_sprite_ids::HOTBAR_SELECTION,
            sel.x,
            sel.y,
            sel.w as i32,
            sel.h as i32,
        ) {
            ctx.border(x, y, w, h, pal::BUTTON_BORDER_HOVER);
        }
    }
    if let Some(name) = item {
        if let Some(r) = ctx.vis(item_origin) {
            ctx.list.item_icon_str(ctx.phys(r), name);
        }
    }
}

/// Vanilla item-cooldown curtain over a hotbar icon.
///
/// `x`/`y` is the 16×16 item box, the same box the container painter wipes
/// through [`item_cooldown_curtain`]: one geometry owner, so the hotbar and
/// the inventory cannot sweep in opposite directions (this one used to cover
/// the *top* `frac`, the inverse of vanilla's bottom-anchored curtain, with
/// an invented leading edge).
pub(crate) fn slot_cooldown_wipe(ctx: &mut Ctx, x: i32, y: i32, frac: f32) {
    let Some(curtain) = item_cooldown_curtain(lr(x, y, 16, 16), frac) else {
        return;
    };
    ctx.fill(
        curtain.x,
        curtain.y,
        curtain.w as i32,
        curtain.h as i32,
        ITEM_COOLDOWN_TINT,
    );
}

/// Vanilla air bubbles: `ceil((air - 2) * 10 / max)` full `hud/air` sprites
/// followed by `ceil(air * 10 / max) - filled` `hud/air_bursting` sprites,
/// right-aligned with no container row (`Gui.renderPlayerHealth`'s air arm).
/// Returns `false` when the host atlas has no bubble sprite so the caller can
/// keep its procedural fallback.
pub(crate) fn air_bubble_sprites(ctx: &mut Ctx, row: VitalRow, air: u16) -> bool {
    // `Player.getMaxAirSupply()`: the vanilla base air attribute is 300. The
    // HUD snapshot carries the current supply but not the cap, so the ratio
    // divides by the vanilla base value instead of re-bucketing by 30.
    const VANILLA_MAX_AIR: i32 = 300;
    let Some(atlas) = ctx.gui_atlas else {
        return false;
    };
    if !atlas.has_named_sprite(hud_sprite_ids::AIR) {
        return false;
    }
    let max_air = f64::from(VANILLA_MAX_AIR);
    let air = f64::from(i32::from(air).clamp(0, VANILLA_MAX_AIR));
    // `Mth.ceil` of the supply ratio, not a fixed 30-unit bucket: at 280/300
    // the player still has ten full bubbles, and only the last partial one
    // bursts.
    let filled = ((air - 2.0) * 10.0 / max_air).ceil().max(0.0) as i32;
    let total = (air * 10.0 / max_air).ceil().max(0.0) as i32;
    let bursting = (total - filled).max(0);
    let has_bursting = atlas.has_named_sprite(HUD_AIR_BURSTING);
    for i in 0..(filled + bursting).min(VitalRow::MAX_ICONS) {
        let key = if i < filled || !has_bursting {
            hud_sprite_ids::AIR
        } else {
            HUD_AIR_BURSTING
        };
        let rect = row.sprite_rect(i as usize);
        ctx.hud_sprite(key, rect.x, rect.y, rect.w as i32, rect.h as i32);
    }
    true
}

/// Sprite-backed icon row with the procedural swatch row as fallback.
/// Vanilla HUD icons are 9×9 on an 8 px pitch, so neighboring transparent
/// edges overlap exactly like the original renderer.
#[allow(clippy::too_many_arguments)]
pub(crate) fn sprite_icon_row(
    ctx: &mut Ctx,
    row: VitalRow,
    value: f32,
    max: f32,
    color: UiColor,
    empty: &str,
    full: &str,
    half: &str,
) -> bool {
    let available = ctx.gui_atlas.is_some_and(|atlas| {
        atlas.has_named_sprite(empty)
            && atlas.has_named_sprite(full)
            && atlas.has_named_sprite(half)
    });
    if !available {
        procedural_icon_row(ctx, row, value, max, color);
        return false;
    }
    let icons = ((max / 2.0).ceil() as i32).clamp(0, VitalRow::MAX_ICONS);
    for i in 0..icons {
        let rect = row.sprite_rect(i as usize);
        let units = (value - i as f32 * 2.0).clamp(0.0, 2.0);
        ctx.hud_sprite(empty, rect.x, rect.y, rect.w as i32, rect.h as i32);
        if units >= 2.0 {
            ctx.hud_sprite(full, rect.x, rect.y, rect.w as i32, rect.h as i32);
        } else if units >= 1.0 {
            ctx.hud_sprite(half, rect.x, rect.y, rect.w as i32, rect.h as i32);
        }
    }
    true
}

/// Sprite and animation state shared by every heart in one row.
#[derive(Clone, Copy, Debug)]
pub(crate) struct HeartPaint {
    /// Fill family of the health band.
    pub(crate) family: HeartFamily,
    /// Fill family the absorption band continues the row with.
    pub(crate) absorption: HeartFamily,
    /// Vanilla's orthogonal hardcore flag.
    pub(crate) hardcore: bool,
    /// Mount rows use the vehicle trio, which never blinks and is never
    /// tinted by the world mode.
    pub(crate) vehicle: bool,
    pub(crate) animation: HeartAnimation,
    pub(crate) color: UiColor,
}

impl HeartPaint {
    /// Sprite trio for `family` on this row.
    pub(crate) fn row(self, family: HeartFamily, blinking: bool) -> HeartRow {
        if self.vehicle {
            vehicle_heart_row()
        } else {
            heart_row_for(family, self.hardcore, blinking)
        }
    }
}

/// One row of the vanilla half-heart grid.
///
/// Vanilla iterates *slots*, not rows: slot `s` carries the health fill for
/// `s < p` and the absorption fill for `s >= p`, at the same `(x, y)` over the
/// same container, so absorption simply continues the health row and wraps
/// onto the next one. `health_slots` is the row-relative slot where that
/// hand-over happens and is deliberately allowed to go negative: once the
/// health band has run out it names how far past the boundary the row starts,
/// which is the offset the absorption band needs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct HeartRowSlice {
    /// Slots painted in this row — one container each.
    pub(crate) slots: i32,
    /// Row-relative slot index of the first absorption heart.
    pub(crate) health_slots: i32,
    /// Health half-hearts still in play, counted from this row's slot 0.
    pub(crate) health: f32,
    /// Absorption half-hearts, indexed from the *global* slot `p`.
    pub(crate) absorption: f32,
}

impl HeartRowSlice {
    /// Whether any slot of this row carries an absorption fill.
    pub(crate) fn has_absorption(self) -> bool {
        self.slots > self.health_slots.max(0)
    }
}

/// One heart row: the Vanilla container under every heart plus the fill
/// sprite for the slot's family, with the regeneration bounce and the
/// low-health jitter applied per icon.
///
/// `absorption` is the family that continues the row past the max-health
/// slots (the health family itself when the row carries no absorption band).
///
/// The `_blinking` twins are only used when the host atlas binds all three of
/// them; an atlas that ships just the resting set keeps drawing resting
/// hearts instead of half a flicker. With no heart sprites at all the row
/// falls back to [`procedural_icon_cells`], whose vector cells carry no bounce.
pub(crate) fn heart_icon_row(
    ctx: &mut Ctx,
    row: VitalRow,
    slice: HeartRowSlice,
    paint: HeartPaint,
    jitter: &mut HeartJitter,
) {
    let absorption = if slice.has_absorption() {
        paint.absorption
    } else {
        // A row with no absorption band reuses the health family, so the
        // host atlas only has to bind the sprites this row actually draws.
        paint.family
    };
    let Some((sprites, absorption_sprites)) = heart_row_sprites(ctx, paint, absorption) else {
        let health_slots = slice.health_slots.clamp(0, slice.slots);
        procedural_icon_cells(ctx, row, 0, health_slots, slice.health, paint.color);
        if slice.slots > health_slots {
            procedural_icon_cells(
                ctx,
                row,
                health_slots,
                slice.slots - health_slots,
                slice.absorption,
                pal::ABSORPTION,
            );
        }
        return;
    };
    for i in 0..slice.slots {
        let (units, fill) = if i < slice.health_slots {
            ((slice.health - i as f32 * 2.0).clamp(0.0, 2.0), sprites)
        } else {
            let band = (i - slice.health_slots) as f32 * 2.0;
            (
                (slice.absorption - band).clamp(0.0, 2.0),
                absorption_sprites,
            )
        };
        let fill = if units >= 2.0 {
            Some(fill.full)
        } else if units >= 1.0 {
            Some(fill.half)
        } else {
            None
        };
        let bounce = if paint
            .animation
            .sweep
            .is_some_and(|sweep| regeneration_bounces(sweep, i, slice.slots))
        {
            -REGENERATION_BOUNCE_PX
        } else {
            0
        };
        let (x, y) = (
            row.icon_x(i as usize),
            row.y() + bounce + jitter.next_offset(),
        );
        let size = VitalRow::SPRITE_SIZE;
        ctx.hud_sprite(sprites.container.as_str(), x, y, size, size);
        if let Some(fill) = fill {
            ctx.hud_sprite(fill.as_str(), x, y, size, size);
        }
    }
}

/// Resolve both fill families for this frame, folding in the damage blink.
///
/// The `_blinking` twins are used only when the host atlas binds the whole
/// blinking row; otherwise the resting row is drawn instead of half a
/// flicker. `None` means the atlas cannot bind the family at all and the
/// caller paints the procedural cells.
pub(crate) fn heart_row_sprites(
    ctx: &Ctx,
    paint: HeartPaint,
    absorption: HeartFamily,
) -> Option<(HeartRow, HeartRow)> {
    let atlas = ctx.gui_atlas?;
    let blinking = paint.animation.blinking;
    let resolve = |family: HeartFamily| {
        let lit = paint.row(family, blinking);
        if lit.present(|key| atlas.has_named_sprite(key)) {
            return Some(lit);
        }
        // No twins in this atlas: fall back to the resting set rather than
        // emitting half a flicker.
        let resting = paint.row(family, false);
        resting
            .present(|key| atlas.has_named_sprite(key))
            .then_some(resting)
    };
    Some((resolve(paint.family)?, resolve(absorption)?))
}

/// Procedural row of 8 px vital cells (half-unit granularity like vanilla
/// hearts): `value`/`max` in half units. This is the single fallback shared
/// by health, armor, absorption, hunger, mount health, and air.
pub(crate) fn procedural_icon_row(ctx: &mut Ctx, row: VitalRow, value: f32, max: f32, color: UiColor) {
    let icons = ((max / 2.0).ceil() as i32).clamp(0, VitalRow::MAX_ICONS);
    procedural_icon_cells(ctx, row, 0, icons, value, color);
}

/// [`procedural_icon_row`] restricted to `count` cells starting at slot
/// `start`, so one row can carry the health swatch up to `start` and the
/// absorption swatch after it.
pub(crate) fn procedural_icon_cells(
    ctx: &mut Ctx,
    row: VitalRow,
    start: i32,
    count: i32,
    value: f32,
    color: UiColor,
) {
    for i in 0..count {
        let cell = row.cell_rect((start + i) as usize);
        ctx.fill(
            cell.x,
            cell.y,
            cell.w as i32,
            cell.h as i32,
            UiColor::rgb(26, 26, 30),
        );
        let units = (value - i as f32 * 2.0).clamp(0.0, 2.0) / 2.0;
        if units > 0.0 {
            let fill_w = (VitalRow::CELL_SIZE as f32 * units) as i32;
            let fill_x = if row.is_right_aligned() {
                cell.x + VitalRow::CELL_SIZE - fill_w
            } else {
                cell.x
            };
            ctx.fill(fill_x, cell.y, fill_w, VitalRow::CELL_SIZE, color);
        }
    }
}

pub(crate) fn ping_bars(ctx: &mut Ctx, x: i32, y: i32, ping_ms: u16) {
    let lit = match ping_ms {
        0..=60 => 5,
        61..=120 => 4,
        161..=300 => 2,
        121..=160 => 3,
        _ => 1,
    };
    for i in 0..5i32 {
        let h = 2 + i;
        let color = if i < lit { pal::ACCENT } else { pal::TEXT_DARK };
        ctx.fill(x + i * 5, y + 8 - h, 3, h, color);
    }
}
