// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla 1.21.1 hotbar, vitals-row and heart-grid geometry.

use crate::state::HudState;
use crate::draw::UiRect;
use crate::vanilla_metrics as vm;

pub(crate) const HUD_HOTBAR_MIN_WIDTH: u32 = HotbarLayout::TOTAL_WIDTH as u32;

/// Distance from the viewport bottom to the actionbar line's top edge.
/// Vanilla `Gui.renderOverlayMessage` computes `screenHeight - 68`.
pub(crate) const ACTIONBAR_Y_FROM_BOTTOM: i32 = 68;

/// Exact logical-pixel geometry of the Vanilla 1.21.1 HUD hotbar.
///
/// Every rectangle is derived from [`crate::vanilla_metrics`], so the
/// painter, the hit/occupancy mirror and the textured sprite blit cannot
/// disagree: the strip is `182×22` at `(w/2 - 91, h - 22)`, its nine
/// selectable cells advance on a 20-pixel pitch, each cell carries a
/// `16×16` item icon inset by 3, the moving highlight is a `24×23` frame
/// overhanging its cell by one pixel, and the offhand frame is `29×24` at
/// `(w/2 - 120, h - 23)`.
///
/// Convert with [`logical_rect_to_physical`] only at the output boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HotbarLayout {
    pub(crate) w: i32,
    pub(crate) h: i32,
}

impl HotbarLayout {
    /// Hotbar cell pitch in logical pixels.
    pub const SLOT_PITCH: i32 = vm::HOTBAR_SLOT_PITCH;
    /// Number of selectable hotbar cells.
    pub const SLOT_COUNT: usize = vm::HOTBAR_SLOT_COUNT;
    /// Width of the nine-slot hotbar strip.
    pub const HOTBAR_WIDTH: i32 = vm::HOTBAR_WIDTH;
    /// Height of the nine-slot hotbar strip.
    pub const HOTBAR_HEIGHT: i32 = vm::HOTBAR_HEIGHT;
    /// Width of the complete offhand + hotbar reservation.
    pub const TOTAL_WIDTH: i32 = vm::HOTBAR_BLOCK_WIDTH;
    /// Logical px reserved along the bottom edge for the hotbar row;
    /// vitals, mount bars and chat chrome all stack above it.
    pub const RESERVE: i32 = vm::HOTBAR_RESERVE;

    /// Anchor the hotbar block in a logical-pixel viewport.
    pub const fn new(logical_width: i32, logical_height: i32) -> Self {
        Self {
            w: logical_width,
            h: logical_height,
        }
    }

    /// Left x of hotbar slot zero (`w/2 - 91`), in logical pixels.
    pub const fn x0(self) -> i32 {
        vm::hotbar_x(self.w)
    }

    /// Top y of every hotbar cell (`h - 22`), in logical pixels.
    pub const fn y0(self) -> i32 {
        vm::hotbar_y(self.h)
    }

    /// Rectangle of the textured nine-slot hotbar strip, in logical pixels.
    pub const fn panel_rect(self) -> UiRect {
        UiRect::new(
            self.x0(),
            self.y0(),
            Self::HOTBAR_WIDTH as u32,
            Self::HOTBAR_HEIGHT as u32,
        )
    }

    /// Rectangle of the offhand frame (`29×24`) on the default left side.
    pub const fn offhand_rect(self) -> UiRect {
        Self::offhand_frame(vm::offhand_left_x(self.w), self.h)
    }

    /// Mirror of [`offhand_rect`](Self::offhand_rect) for a left-handed
    /// player: vanilla docks the frame on the hotbar's right edge.
    pub const fn offhand_rect_right(self) -> UiRect {
        Self::offhand_frame(vm::offhand_right_x(self.w), self.h)
    }

    /// Inset of the `16×16` offhand item cell inside the *mirrored* right-hand
    /// frame.
    ///
    /// Vanilla `Gui.renderItemHotbar` (`fhy.m` 280–355) draws the offhand item
    /// at `guiWidth/2 - 91 - 26` on the left frame (3 px in, the same
    /// [`vm::HOTBAR_ITEM_INSET`] the hotbar cells use) and at
    /// `guiWidth/2 + 91 + 10` on the mirrored frame, whose border column moves
    /// to the frame's left edge — hence the two different insets.
    pub const OFFHAND_ITEM_INSET_RIGHT: i32 = 10;

    /// Rectangle of the `16×16` offhand item cell for the player's hand.
    ///
    /// `main_hand_right` is `Options.mainHand == RIGHT`; the offhand docks on
    /// the opposite side (`humanoidarm = getMainArm().getOpposite()`), and both
    /// branches share the hotbar's `h - 19` item row.
    pub const fn offhand_item_rect(self, main_hand_right: bool) -> UiRect {
        let (frame, inset) = if main_hand_right {
            (self.offhand_rect(), vm::HOTBAR_ITEM_INSET)
        } else {
            (self.offhand_rect_right(), Self::OFFHAND_ITEM_INSET_RIGHT)
        };
        UiRect::new(
            frame.x + inset,
            vm::hotbar_item_y(self.h),
            vm::HOTBAR_ITEM_SIZE as u32,
            vm::HOTBAR_ITEM_SIZE as u32,
        )
    }

    pub(crate) const fn offhand_frame(x: i32, h: i32) -> UiRect {
        UiRect::new(
            x,
            vm::offhand_y(h),
            vm::OFFHAND_W as u32,
            vm::OFFHAND_H as u32,
        )
    }

    /// Rectangle of hotbar slot `index` (`20×20`), in logical pixels.
    pub const fn slot_rect(self, index: usize) -> UiRect {
        UiRect::new(
            vm::hotbar_slot_x(self.w, index),
            self.y0(),
            Self::SLOT_PITCH as u32,
            Self::SLOT_PITCH as u32,
        )
    }

    /// Rectangle of the `16×16` item icon inside hotbar slot `index`.
    pub const fn item_rect(self, index: usize) -> UiRect {
        UiRect::new(
            vm::hotbar_item_x(self.w, index),
            vm::hotbar_item_y(self.h),
            vm::HOTBAR_ITEM_SIZE as u32,
            vm::HOTBAR_ITEM_SIZE as u32,
        )
    }

    /// Rectangle of the moving selection highlight over slot `index`
    /// (`24×23`, one pixel of overhang on every bordered side).
    pub const fn selection_rect(self, index: usize) -> UiRect {
        UiRect::new(
            vm::hotbar_select_x(self.w, index),
            vm::hotbar_select_y(self.h),
            vm::HOTBAR_SELECT_W as u32,
            vm::HOTBAR_SELECT_H as u32,
        )
    }

    /// Complete reserved block: the offhand frame plus the hotbar strip.
    ///
    /// The vanilla offhand frame is 24 px tall starting at `h - 23`, so its
    /// bottom row falls outside the viewport and the shipped sprite blit is
    /// clipped there; the reservation reports the visible height so overlay
    /// placement never claims a rectangle no draw command can reach.
    pub const fn occupied_rect(self) -> UiRect {
        self.occupied_rect_for(true)
    }

    /// Complete reserved block for the player's main-hand side.
    ///
    /// The painter docks the offhand frame opposite the main hand, so the
    /// occupancy mirror must start at that side too; a left-handed reservation
    /// that stayed on the left would lift chat/subtitles above empty pixels
    /// while the painted frame sat on the right.
    pub const fn occupied_rect_for(self, main_hand_right: bool) -> UiRect {
        let x = if main_hand_right {
            vm::offhand_left_x(self.w)
        } else {
            // Same 211 px block, measured from the hotbar's left edge so it
            // reaches the mirrored offhand's right edge.
            vm::hotbar_x(self.w)
        };
        let y = vm::offhand_y(self.h);
        // `Ord::clamp`/`min`/`max` are not const, so clamp by hand.
        let room = self.h - y;
        let visible = if room >= vm::OFFHAND_H {
            vm::OFFHAND_H
        } else if room < 0 {
            0
        } else {
            room
        };
        UiRect::new(x, y, Self::TOTAL_WIDTH as u32, visible as u32)
    }
}

/// Horizontal anchoring for one row of vital icons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VitalRowAlign {
    /// Icons advance rightwards from `x`.
    Left,
    /// Icons advance leftwards from the exclusive right edge `x`.
    Right,
}

/// Logical-pixel geometry for one vanilla vital-icon row.
///
/// Vanilla sprites are 9×9 pixels on an 8-pixel pitch, so adjacent
/// transparent edges overlap by one pixel. The procedural fallback occupies
/// the inner 8×8 cell. Right-aligned rows keep the historical anchor
/// `right - 8 - index * 8` exactly; changing that anchor would shift the
/// hunger, mount-health, and air rows by a pixel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VitalRow {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) align: VitalRowAlign,
}

impl VitalRow {
    /// Distance between adjacent icon cell origins.
    pub const ICON_PITCH: i32 = 8;
    /// Procedural/occupancy cell edge.
    pub const CELL_SIZE: i32 = 8;
    /// Textured sprite edge (sprites intentionally overlap by one pixel).
    pub const SPRITE_SIZE: i32 = 9;
    /// Maximum vanilla icons in one row.
    pub const MAX_ICONS: i32 = 10;
    /// Width reserved for a full row in collision calculations.
    pub const OCCUPIED_WIDTH: i32 = Self::ICON_PITCH * Self::MAX_ICONS;

    /// Left-anchored row starting at `(x, y)`.
    pub const fn left(x: i32, y: i32) -> Self {
        Self {
            x,
            y,
            align: VitalRowAlign::Left,
        }
    }

    /// Right-anchored row whose exclusive right edge is `right`.
    pub const fn right(right: i32, y: i32) -> Self {
        Self {
            x: right,
            y,
            align: VitalRowAlign::Right,
        }
    }

    /// Top y shared by every icon in this row.
    pub const fn y(self) -> i32 {
        self.y
    }

    /// Left x of icon `index` using the row's 8-pixel pitch.
    pub const fn icon_x(self, index: usize) -> i32 {
        let i = index as i32;
        match self.align {
            VitalRowAlign::Left => self.x + i * Self::ICON_PITCH,
            VitalRowAlign::Right => self.x - Self::SPRITE_SIZE - i * Self::ICON_PITCH,
        }
    }

    /// Logical sprite rectangle for icon `index` (9×9).
    pub const fn sprite_rect(self, index: usize) -> UiRect {
        UiRect::new(
            self.icon_x(index),
            self.y,
            Self::SPRITE_SIZE as u32,
            Self::SPRITE_SIZE as u32,
        )
    }

    /// Logical procedural-cell rectangle for icon `index` (8×8).
    pub const fn cell_rect(self, index: usize) -> UiRect {
        UiRect::new(
            self.icon_x(index),
            self.y,
            Self::CELL_SIZE as u32,
            Self::CELL_SIZE as u32,
        )
    }

    /// Whether this row is right-aligned.
    pub const fn is_right_aligned(self) -> bool {
        matches!(self.align, VitalRowAlign::Right)
    }
}

pub(crate) fn normalized_max_health(max_health: f32) -> f32 {
    if max_health.is_finite() && max_health > 0.0 {
        max_health
    } else {
        20.0
    }
}

/// The half-heart slots vanilla's health column paints: `p` max-health
/// hearts, then `q` absorption hearts continuing the same row.
///
/// `Gui.renderPlayerHealth` derives its row count from `p + q`, not from the
/// maximum health alone, and its row step from that count. Absorption
/// overflow therefore really does add a row — and the armor and air rows are
/// derived from it, so they move up with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HeartGrid {
    /// `p = ceil(maxHealth / 2)`.
    pub(crate) max_slots: i32,
    /// `q = ceil(absorption / 2)`.
    pub(crate) absorption_slots: i32,
}

impl HeartGrid {
    pub(crate) fn new(max_health: f32, absorption: f32) -> Self {
        let absorption = if absorption.is_finite() {
            absorption.max(0.0)
        } else {
            0.0
        };
        Self {
            max_slots: ((normalized_max_health(max_health) / 2.0).ceil() as i32).max(1),
            absorption_slots: (absorption / 2.0).ceil() as i32,
        }
    }

    /// `p + q`, the total half-heart slots the column owns.
    pub(crate) fn total_slots(self) -> i32 {
        self.max_slots + self.absorption_slots
    }

    /// `ceil((p + q) / 10)`, always at least one row.
    pub(crate) fn rows(self) -> i32 {
        let row_width = VitalRow::MAX_ICONS;
        ((self.total_slots() + row_width - 1) / row_width).max(1)
    }

    /// Slots row `row` paints: a full ten-wide row except for a partial last.
    pub(crate) fn slots_in_row(self, row: i32) -> i32 {
        (self.total_slots() - row * VitalRow::MAX_ICONS).clamp(0, VitalRow::MAX_ICONS)
    }
}

/// Shared vital-row layout derived once from the HUD state and viewport.
///
/// Both the painter and the occupied-rectangle mirror consume this geometry;
/// the painter uses the individual rows while the collision model uses the
/// conservative full-width column spans and top edges.
#[derive(Clone, Copy, Debug)]
pub(crate) struct HudVitalsGeometry {
    pub(crate) left_x: i32,
    pub(crate) right_x: i32,
    pub(crate) base_y: i32,
    pub(crate) upper_y: i32,
    pub(crate) hearts: HeartGrid,
    pub(crate) mount_rows: i32,
    pub(crate) has_air: bool,
    /// Vanilla omits the armor row entirely at `armorValue <= 0`.
    pub(crate) has_armor: bool,
}

impl HudVitalsGeometry {
    /// Vertical distance between stacked rows of the same icon family.
    pub(crate) const ROW_STEP: i32 = 10;

    /// Anchor the vitals on the vanilla rows: hearts and food share
    /// `y = h - 39`, armor and air sit one row above the last heart row,
    /// hearts start at `x = w/2 - 91` and food ends at `x = w/2 + 91`. Extra
    /// health, absorption, mount and air rows stack upward from those
    /// anchors.
    pub(crate) fn new(hud: &HudState, w: i32, h: i32) -> Self {
        let hearts = HeartGrid::new(hud.max_health, hud.absorption);
        let mount_rows = hud
            .mount_health
            .map(|(_, max)| ((max.max(1.0) / 20.0).ceil() as i32).clamp(1, 3))
            .unwrap_or(0);
        Self {
            left_x: vm::vitals_left_x(w),
            right_x: vm::vitals_right_x(w),
            base_y: vm::vitals_bottom_row_y(h),
            // Vanilla derives the armor row from the heart rows instead of
            // pinning it, so every extra heart row pushes it one step up
            // rather than painting over it.
            upper_y: vm::vitals_upper_row_y(h) - (hearts.rows() - 1) * Self::ROW_STEP,
            hearts,
            mount_rows,
            has_air: hud.air < 300,
            has_armor: hud.armor > 0,
        }
    }

    pub(crate) fn health_row(self, row: i32) -> VitalRow {
        VitalRow::left(self.left_x, self.base_y - row * Self::ROW_STEP)
    }

    /// The armor row, or `None` when vanilla's `Gui.renderArmor`'s
    /// `armorValue <= 0` early return applies.
    pub(crate) fn armor_row(self) -> Option<VitalRow> {
        self.has_armor
            .then(|| VitalRow::left(self.left_x, self.upper_y))
    }

    pub(crate) fn hunger_row(self) -> VitalRow {
        VitalRow::right(self.right_x, self.base_y)
    }

    pub(crate) fn mount_row(self, row: i32) -> VitalRow {
        VitalRow::right(self.right_x, self.upper_y - row * Self::ROW_STEP)
    }

    pub(crate) fn air_row(self) -> Option<VitalRow> {
        self.has_air.then(|| {
            VitalRow::right(
                self.right_x,
                self.upper_y - self.mount_rows * Self::ROW_STEP,
            )
        })
    }

    pub(crate) fn column_ranges(self) -> (std::ops::Range<i32>, std::ops::Range<i32>) {
        (
            self.left_x..(self.left_x + VitalRow::OCCUPIED_WIDTH),
            (self.right_x - VitalRow::OCCUPIED_WIDTH)..self.right_x,
        )
    }

    pub(crate) fn left_top(self) -> i32 {
        // Absorption lives inside the heart rows, so the armour row (when it
        // exists at all) is the top of the left column's heart/armour block.
        let hearts_top = self.base_y - (self.hearts.rows() - 1).max(0) * Self::ROW_STEP;
        self.armor_row()
            .map_or(hearts_top, |armor| armor.y().min(hearts_top))
    }

    pub(crate) fn right_top(self) -> i32 {
        let mut top = self
            .base_y
            .min(self.base_y - (self.mount_rows - 1).max(0) * Self::ROW_STEP);
        if let Some(air) = self.air_row() {
            top = top.min(air.y());
        }
        top
    }

    pub(crate) fn bottom(self) -> i32 {
        self.base_y.max(self.upper_y) + VitalRow::CELL_SIZE
    }
}
