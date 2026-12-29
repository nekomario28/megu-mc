// SPDX-License-Identifier: LGPL-3.0-or-later
//! Declarative Vanilla container/menu screen engine for protocol 767.
//!
//! One [`MenuScreenSchema`] table covers every `minecraft:menu` registry id
//! (`0..=24`) and one [`ContainerScreenState`] implements the deterministic
//! click-window model used by the Vanilla client. Rendering is a pure
//! [`UiDrawList`] producer: centered panel, slots, items, progress bars,
//! cursor, buttons, and a cursor-anchored tooltip positioned by Vanilla's
//! `DefaultTooltipPositioner`.
//!
//! [`MenuScreenKind`] carries the screen *class* each menu opens as: the
//! lectern's `BookViewScreen` ([`crate::book_view`]) replaces the panel
//! painter entirely, and the window-0 inventory also paints
//! `EffectRenderingInventoryScreen`'s effect column.

use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::time::{Duration, Instant};

use crate::book_view::{BookView, BookViewPaint};
use crate::conflict_widget::ConflictWidget;
use crate::draw::{
    gui_sprite_ids, palette, text_width, GuiSpriteAtlas, GuiSpriteUv, UiColor, UiCommand,
    UiDrawList, UiRect,
};
use crate::state::{tr, LiveStatusEffect, UiLang};
use crate::vanilla_metrics as vm;
use crate::vanilla_widgets::{
    default_tooltip_origin, draw_vanilla_arrow, format_tick_duration, tooltip_row_budget,
    wrap_text_px, ITEM_COOLDOWN_TINT,
};

pub const VANILLA_MENU_COUNT: usize = 25;
pub const SLOT_SIZE: i32 = 18;
/// Vanilla `InventoryScreen.renderBg` entity preview viewport in panel-local
/// GUI pixels: `(x0=26, y0=8)` to `(x1=75, y1=78)` → `49 × 70`.
pub const INVENTORY_PAPER_DOLL_X: i32 = 26;
pub const INVENTORY_PAPER_DOLL_Y: i32 = 8;
pub const INVENTORY_PAPER_DOLL_W: i32 = 49;
pub const INVENTORY_PAPER_DOLL_H: i32 = 70;
/// `AbstractContainerScreen.titleLabelX` — where `renderLabels` puts the menu
/// title, in panel-local GUI pixels.
pub const VANILLA_TITLE_X: i32 = 8;
/// `InventoryScreen.<init>` overrides `titleLabelX` to `97`; `titleLabelY`
/// stays `VANILLA_TITLE_Y` and `renderLabels` draws this title alone.
pub const INVENTORY_TITLE_X: i32 = 97;
/// `AbstractContainerScreen.titleLabelY` (`topPos + 6`).
pub const VANILLA_TITLE_Y: i32 = 6;
/// `AbstractContainerScreen.inventoryLabelY` is `imageHeight - 94`, so the
/// `container.inventory` caption keeps that distance from the panel's bottom
/// edge on every panel height (furnace 72, hopper 39, beacon 125).
pub const VANILLA_INVENTORY_LABEL_INSET: i32 = 94;
/// `InventoryMenu`'s empty armour-well silhouettes in `SLOT_IDS` order (`HEAD`,
/// `CHEST`, `LEGS`, `FEET`) — the `Slot.getNoItemIcon()` keys
/// `AbstractContainerScreen.renderSlot` blits as 16×16. No extractor emits a
/// per-slot `no_item_icon` fact yet, so the keys are pinned here in the enum's
/// own order and picked through the slot's transported [`SlotKind`].
const EMPTY_ARMOR_SLOT_ICONS: [&str; 4] = [
    "item/empty_armor_slot_helmet",
    "item/empty_armor_slot_chestplate",
    "item/empty_armor_slot_leggings",
    "item/empty_armor_slot_boots",
];
/// `InventoryMenu.EMPTY_ARMOR_SLOT_SHIELD` — the offhand well's silhouette.
const EMPTY_OFFHAND_SLOT_ICON: &str = "item/empty_armor_slot_shield";
const EMPTY_SLOT_INDEX: i16 = -999;
const PLAYER_INVENTORY_COLS: i16 = 9;

/// Vanilla `CreativeModeInventoryScreen.hasPermissions` +
/// `Options.operatorItemsTab()`: the Operator Utilities creative tab is shown
/// only when the player has operator permissions AND enabled the option.
pub fn operator_items_tab_visible(
    is_op: bool,
    opts: &crate::vanilla_options::VanillaOptions,
) -> bool {
    is_op && opts.operator_items_tab
}

/// Cursor-tracked orientation and viewport rect for the vanilla
/// `InventoryScreen` 3D player paper-doll preview (`26..75, 8..78`).
///
/// Angles follow `InventoryScreen.renderEntityInInventoryFollowsMouse`:
/// `look_x = atan((center_x - mouse_x) / 40.0)`,
/// `look_y = atan((center_y - mouse_y) / 40.0)`,
/// yielding smooth bounded yaw/pitch offsets relative to facing the camera.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayerPaperDollView {
    /// Scaled viewport `[x, y, w, h]` of the black preview well.
    pub rect: [f32; 4],
    /// Cursor-tracked head yaw offset in degrees (`look_x * 40`, clamped `±65°`).
    pub head_yaw_deg: f32,
    /// Cursor-tracked head pitch in degrees (`-look_y * 20`, clamped `±35°`).
    pub head_pitch_deg: f32,
    /// Cursor-tracked torso/body yaw offset in degrees (`look_x * 20`, clamped `±35°`).
    pub body_yaw_deg: f32,
}

impl PlayerPaperDollView {
    /// Compute vanilla cursor-tracking angles for `rect = [x, y, w, h]` and an
    /// optional cursor position `(mx, my)` in the same coordinate space.
    pub fn from_rect_and_pointer(rect: [f32; 4], pointer: Option<(f32, f32)>) -> Self {
        let center_x = rect[0] + rect[2] * 0.5;
        let center_y = rect[1] + rect[3] * 0.5;
        let (look_x, look_y) = match pointer {
            Some((mx, my)) if mx.is_finite() && my.is_finite() => (
                ((center_x - mx) / 40.0).atan(),
                ((center_y - my) / 40.0).atan(),
            ),
            _ => (0.0, 0.0),
        };
        Self {
            rect,
            head_yaw_deg: (look_x * 40.0).clamp(-65.0, 65.0),
            head_pitch_deg: (-look_y * 20.0).clamp(-35.0, 35.0),
            body_yaw_deg: (look_x * 20.0).clamp(-35.0, 35.0),
        }
    }
}
const PLAYER_INVENTORY_ROWS: i16 = 3;
const PLAYER_INVENTORY_SIZE: i16 = PLAYER_INVENTORY_COLS * PLAYER_INVENTORY_ROWS;
const PLAYER_HOTBAR_GAP: i32 = 4;
const PLAYER_HOTBAR_OFFSET: i32 = PLAYER_INVENTORY_ROWS as i32 * SLOT_SIZE + PLAYER_HOTBAR_GAP;

/// The container screen's single GUI-coordinate owner.
///
/// Vanilla `fot` (`AbstractContainerScreen`) never paints in framebuffer
/// pixels: `aT_()` centers the panel inside the *gui-scaled* viewport
/// (`leftPos = (guiScaledWidth - imageWidth) / 2`) and every rectangle then
/// rides the `guiScale` projection. Megu's UI pipeline is device-pixel —
/// [`UiRect`] tessellates 1:1 (`tessellate_draw_list_full_into` ignores its
/// viewport arguments) — so exactly one seam converts, and this type is it:
/// the painter asks for [`Self::logical_w`]/[`Self::logical_h`] and maps its
/// list back with [`Self::to_device_rect`], the pointer comes in through
/// [`Self::to_logical_point`], so the panel a player sees and the slot a click
/// lands on cannot drift apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuiSpace {
    logical_w: i32,
    logical_h: i32,
    physical_w: i32,
    physical_h: i32,
    scale: i32,
}

impl GuiSpace {
    /// Physical framebuffer plus vanilla's integer GUI scale
    /// (`Window.calculateScale` / [`megu_core::ui_contract::compute_gui_scale`]).
    ///
    /// `None` for a degenerate viewport — the same guard the painter already
    /// applies, so an uninitialized window never invents a coordinate space.
    pub fn from_physical(physical_w: f32, physical_h: f32, gui_scale: u32) -> Option<Self> {
        if !physical_w.is_finite()
            || !physical_h.is_finite()
            || physical_w <= 0.0
            || physical_h <= 0.0
        {
            return None;
        }
        let scale = (gui_scale as i32).max(1);
        let physical_w = physical_w as i32;
        let physical_h = physical_h as i32;
        // Vanilla: `guiScaledWidth = ceil(width / guiScale)`.
        let logical_w = (physical_w + scale - 1).div_euclid(scale);
        let logical_h = (physical_h + scale - 1).div_euclid(scale);
        Some(Self {
            logical_w: logical_w.max(1),
            logical_h: logical_h.max(1),
            physical_w,
            physical_h,
            scale,
        })
    }

    /// GUI-unit viewport width (`fot.m`), the space the panel centers inside.
    pub const fn logical_w(self) -> f32 {
        self.logical_w as f32
    }

    /// GUI-unit viewport height (`fot.n`).
    pub const fn logical_h(self) -> f32 {
        self.logical_h as f32
    }

    /// GUI-unit viewport as the integer `w`/`h` pair the standalone overlays
    /// (bed-sleep, book, credits) author against.
    pub const fn logical_size(self) -> (u32, u32) {
        (self.logical_w as u32, self.logical_h as u32)
    }

    /// Physical pointer position → GUI-unit point (`fot` mouse coordinates).
    pub const fn to_logical_point(self, x: i32, y: i32) -> (i32, i32) {
        (x.div_euclid(self.scale), y.div_euclid(self.scale))
    }

    /// GUI-unit rectangle → device pixels for the device-pixel pipeline.
    ///
    /// The right/bottom edges are clipped at the framebuffer exactly as the
    /// GPU viewport would clip them: `guiScaledWidth` rounds *up*, so the GUI
    /// grid can be a pixel wider than the framebuffer at non-multiple sizes.
    /// `x`/`y` are left alone (vanilla lets `leftPos` go negative and clips the
    /// blit) — this is not the retired viewport *clamp*.
    pub fn to_device_rect(self, rect: UiRect) -> UiRect {
        let s = self.scale;
        let x = rect.x.saturating_mul(s);
        let y = rect.y.saturating_mul(s);
        let right = x.saturating_add(rect.w.saturating_mul(s as u32) as i32);
        let bottom = y.saturating_add(rect.h.saturating_mul(s as u32) as i32);
        UiRect::new(
            x,
            y,
            right.min(self.physical_w).saturating_sub(x).max(0) as u32,
            bottom.min(self.physical_h).saturating_sub(y).max(0) as u32,
        )
    }

    /// One GUI-unit command → its device-pixel equivalent.
    ///
    /// Text keeps its glyph grid: vanilla's projection scales the whole GUI, so
    /// a GUI-unit glyph becomes `scale` physical pixels wide, not a re-laid-out
    /// string. A sprite carries its 9-slice scale the same way, so a corner
    /// that was `n` GUI pixels wide here paints `n * scale` device pixels.
    fn to_device_command(self, command: UiCommand) -> UiCommand {
        match command {
            UiCommand::FillRect { rect, color } => UiCommand::FillRect {
                rect: self.to_device_rect(rect),
                color,
            },
            UiCommand::BorderRect {
                rect,
                color,
                thickness,
            } => UiCommand::BorderRect {
                rect: self.to_device_rect(rect),
                color,
                thickness: thickness.saturating_mul(self.scale as u32),
            },
            UiCommand::ProgressBar {
                rect,
                fraction,
                fill,
                back,
                border,
            } => UiCommand::ProgressBar {
                rect: self.to_device_rect(rect),
                fraction,
                fill,
                back,
                border,
            },
            UiCommand::ItemIcon { rect, item_id } => UiCommand::ItemIcon {
                rect: self.to_device_rect(rect),
                item_id,
            },
            UiCommand::Sprite {
                rect,
                sprite,
                scale,
            } => UiCommand::Sprite {
                rect: self.to_device_rect(rect),
                sprite,
                scale: scale.saturating_mul(self.scale.max(1) as u32),
            },
            UiCommand::Text {
                x,
                y,
                scale,
                color,
                text,
                shadow,
            } => UiCommand::Text {
                x: x.saturating_mul(self.scale),
                y: y.saturating_mul(self.scale),
                scale: scale.saturating_mul(self.scale as u32),
                color,
                text,
                shadow,
            },
        }
    }

    /// Append a finished GUI-unit list to `out` in device pixels — the single
    /// place a screen that authored in `fot` units becomes physical commands.
    ///
    /// Every overlay that owns a screen (`ContainerScreenState`, the creative
    /// inventory, the book editor, bed-sleep, credits) hands its GUI-unit list
    /// here, so the projection they paint through is the same one the pointer
    /// is mapped in by. Scissor clips recorded in GUI units ride along.
    pub fn project(self, gui: UiDrawList, out: &mut UiDrawList) {
        // Unclipped frames are the steady state: only pay for the scissor
        // sidecar when the GUI-unit list actually recorded one.
        let clips = (!gui.command_clips().is_empty()).then(|| {
            (0..gui.commands.len())
                .map(|index| gui.command_clip(index).map(|clip| self.to_device_rect(clip)))
                .collect::<Vec<_>>()
        });
        let mut clipped = false;
        for (index, command) in gui.commands.into_iter().enumerate() {
            if let Some(clips) = &clips {
                out.set_clip(clips[index]);
                clipped = true;
            }
            out.push(self.to_device_command(command));
        }
        if clipped {
            out.set_clip(None);
        }
    }
}

/// Row-major slot-grid geometry in unscaled GUI pixels.
///
/// Every cell uses the vanilla 18 px pitch: index `row * cols + col` lands
/// at `(x0 + 18 * col, y0 + 18 * row)`. Container schemas, player-inventory
/// slots, hit testing, and rendering all derive from this one formula.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotGridGeometry {
    pub x0: i32,
    pub y0: i32,
    pub cols: usize,
}

impl SlotGridGeometry {
    pub const fn new(x0: i32, y0: i32, cols: usize) -> Self {
        Self { x0, y0, cols }
    }

    /// GUI-space origin of the cell at `(col, row)`.
    pub const fn cell_origin(self, col: usize, row: usize) -> (i32, i32) {
        (
            self.x0 + col as i32 * SLOT_SIZE,
            self.y0 + row as i32 * SLOT_SIZE,
        )
    }

    /// GUI-space origin of row-major slot `index`.
    pub const fn slot_origin(self, index: usize) -> (i32, i32) {
        let cols = if self.cols == 0 { 1 } else { self.cols };
        self.cell_origin(index % cols, index / cols)
    }

    /// GUI-space rectangle of row-major slot `index`.
    pub const fn slot_rect(self, index: usize) -> UiRect {
        let (x, y) = self.slot_origin(index);
        UiRect::new(x, y, SLOT_SIZE as u32, SLOT_SIZE as u32)
    }
}

/// One textured chest blit: destination rectangle plus source crop in
/// pixels of the original (possibly high-DPI) `generic_54` sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChestSkinBlit {
    pub dest: UiRect,
    pub source_x: u32,
    pub source_y: u32,
    pub source_w: u32,
    pub source_h: u32,
}

/// Exact vanilla 1.21.1 `generic_54.png` chest-skin crop geometry.
///
/// The sheet is 176×222 logical px. A chest with `rows` container rows uses
/// the top crop `17 + rows * 18`, then the shared 96 px player-inventory
/// footer beginning at source y=126. Integral high-DPI sheets scale only the
/// source crop coordinates; destination GUI geometry remains logical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChestSkinGeometry {
    rows: u32,
    source_scale: u32,
}

impl ChestSkinGeometry {
    pub const SHEET_WIDTH: u32 = 176;
    pub const SHEET_HEIGHT: u32 = 222;
    pub const TOP_BASE_HEIGHT: u32 = 17;
    pub const ROW_HEIGHT: u32 = SLOT_SIZE as u32;
    pub const FOOTER_SOURCE_Y: u32 = 126;
    pub const FOOTER_HEIGHT: u32 = 96;
    pub const PANEL_BASE_HEIGHT: u32 = 114;
    pub const INVENTORY_ORIGIN_BASE_Y: u32 = 31;

    pub const fn new(rows: u32, source_scale: u32) -> Self {
        Self { rows, source_scale }
    }

    /// Validate a sheet and construct geometry for `rows` (`1..=6`). The
    /// scale must be integral and identical in both dimensions, matching the
    /// packed vanilla high-DPI texture contract.
    pub const fn from_sheet(rows: u32, sheet_width: u32, sheet_height: u32) -> Option<Self> {
        let source_scale = Self::source_scale_for_sheet(sheet_width, sheet_height);
        if rows >= 1 && rows <= 6 && source_scale > 0 {
            Some(Self::new(rows, source_scale))
        } else {
            None
        }
    }

    /// Integral scale of a `generic_54` sheet, or zero when the dimensions
    /// are not the vanilla aspect ratio at an exact integer multiple.
    pub const fn source_scale_for_sheet(sheet_width: u32, sheet_height: u32) -> u32 {
        if sheet_width >= Self::SHEET_WIDTH
            && sheet_height >= Self::SHEET_HEIGHT
            && sheet_width.is_multiple_of(Self::SHEET_WIDTH)
            && sheet_height.is_multiple_of(Self::SHEET_HEIGHT)
            && sheet_width / Self::SHEET_WIDTH == sheet_height / Self::SHEET_HEIGHT
        {
            sheet_width / Self::SHEET_WIDTH
        } else {
            0
        }
    }

    /// Chest schema panel height in GUI px (`114 + rows * 18`).
    pub const fn panel_height(rows: u32) -> u32 {
        Self::PANEL_BASE_HEIGHT + rows * Self::ROW_HEIGHT
    }

    /// Player-inventory origin Y in a chest schema (`31 + rows * 18`).
    pub const fn inventory_origin_y(rows: u32) -> i16 {
        (Self::INVENTORY_ORIGIN_BASE_Y + rows * Self::ROW_HEIGHT) as i16
    }

    /// Logical-pixel height of the chest-top crop (`17 + rows * 18`).
    pub const fn top_height(self) -> u32 {
        Self::TOP_BASE_HEIGHT + self.rows * Self::ROW_HEIGHT
    }

    /// Logical-pixel height of the shared player-inventory footer crop.
    pub const fn footer_height(self) -> u32 {
        Self::FOOTER_HEIGHT
    }

    /// The exact two destination rectangles and scaled source crops.
    pub const fn blits(self, panel: UiRect) -> [ChestSkinBlit; 2] {
        let top_h = self.top_height();
        let source_w = Self::SHEET_WIDTH * self.source_scale;
        [
            ChestSkinBlit {
                dest: UiRect::new(panel.x, panel.y, panel.w, top_h),
                source_x: 0,
                source_y: 0,
                source_w,
                source_h: top_h * self.source_scale,
            },
            ChestSkinBlit {
                dest: UiRect::new(
                    panel.x,
                    panel.y + top_h as i32,
                    panel.w,
                    Self::FOOTER_HEIGHT,
                ),
                source_x: 0,
                source_y: Self::FOOTER_SOURCE_Y * self.source_scale,
                source_w,
                source_h: Self::FOOTER_HEIGHT * self.source_scale,
            },
        ]
    }
}

/// Keyboard shortcuts supported by vanilla container slots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerSlotHotkey {
    HotbarSwap(u8),
    OffhandSwap,
    DropOne,
    DropStack,
    DoubleClickGather,
}

/// Semantic role of a container slot. `Output`/`Locked` slots reject
/// placement but can still be taken when the cursor is empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotKind {
    Normal,
    Input,
    Fuel,
    Output,
    Armor,
    Offhand,
    Locked,
}

/// One protocol slot's menu index and GUI-space origin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SlotDef {
    pub index: i16,
    pub x: i32,
    pub y: i32,
    pub kind: SlotKind,
}

impl SlotDef {
    pub const fn new(index: i16, x: i32, y: i32, kind: SlotKind) -> Self {
        Self { index, x, y, kind }
    }

    const EMPTY: Self = Self::new(0, 0, 0, SlotKind::Normal);
}

/// A clickable menu button (fixed or dynamic recipe/pattern list).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MenuButtonDef {
    pub id: i32,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub label: &'static str,
    /// `true` for scrollable recipe/pattern selectors whose valid ids are
    /// supplied at runtime (`>= 0`).
    pub dynamic: bool,
}

impl MenuButtonDef {
    pub const fn new(id: i32, x: i32, y: i32, w: i32, h: i32, label: &'static str) -> Self {
        Self {
            id,
            x,
            y,
            w,
            h,
            label,
            dynamic: false,
        }
    }

    pub const fn dynamic(x: i32, y: i32, w: i32, h: i32, label: &'static str) -> Self {
        Self {
            id: -1,
            x,
            y,
            w,
            h,
            label,
            dynamic: true,
        }
    }
}

/// Progress indicator bound to a container property id.
///
/// The six vanilla kinds are the `AbstractContainerMenu` `DataSlot` shapes
/// the jar's own screens read. `Energy` and `Fluid` are the two runtime
/// shapes a modded machine reports through the same mechanism (a stored
/// amount plus a synchronized capacity), so a mod's `MenuType` does not
/// need a Rust enum arm per mod.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PropertyBarKind {
    Flame,
    Arrow,
    Bubbles,
    Fuel,
    Levels,
    Costs,
    /// Stored energy / capacity, two `DataSlot`s.
    Energy,
    /// Stored fluid (mB) / tank capacity, two `DataSlot`s.
    Fluid,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PropertyBarDef {
    pub property: i16,
    pub secondary_property: i16,
    pub kind: PropertyBarKind,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub label: &'static str,
}

/// Which vanilla screen class a menu opens as (`MenuScreens.SCREENS`).
///
/// Vanilla resolves the class from the menu type, and the class — not the
/// menu — decides what gets painted: `LecternScreen` is a `BookViewScreen`,
/// and `InventoryScreen` is the one container screen that also paints
/// `EffectRenderingInventoryScreen`'s effect column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuScreenKind {
    /// `AbstractContainerScreen` subclass: panel, slots, title.
    Container,
    /// `BookViewScreen` reached through `LecternScreen` (menu 17): the
    /// 192×192 page frame, page turns and no container chrome at all.
    BookView,
    /// `InventoryScreen` — [`Self::Container`] plus the active-effect column.
    Inventory,
}

/// Declarative layout/behavior for one `minecraft:menu` registry id.
#[derive(Clone, Copy, Debug)]
pub struct MenuScreenSchema {
    pub menu_id: u32,
    pub name: &'static str,
    /// Vanilla screen class this menu opens as.
    pub screen: MenuScreenKind,
    pub panel_w: f32,
    pub panel_h: f32,
    pub container_slots: &'static [SlotDef],
    pub has_player_inventory: bool,
    /// First menu slot index occupied by the standard 27+9 player inventory.
    pub inventory_start: i16,
    /// Total menu slot count (including non-contiguous result slots).
    pub slot_count: i16,
    /// Player-inventory origin in GUI space (`-1` when absent).
    pub inventory_origin_x: i16,
    pub inventory_origin_y: i16,
    pub buttons: &'static [MenuButtonDef],
    pub property_bars: &'static [PropertyBarDef],
    /// `RecipeBookType` this screen's book toggle operates — `Some` for the
    /// vanilla screens that own a `RecipeBookComponent` (`InventoryScreen`,
    /// `CraftingScreen`, `AbstractFurnaceScreen`), `None` for every other
    /// menu class.
    pub recipe_book: Option<RecipeBookKind>,
}

const fn grid<const N: usize, const COLS: usize>(x0: i32, y0: i32) -> [SlotDef; N] {
    let geometry = SlotGridGeometry::new(x0, y0, COLS);
    let mut out = [SlotDef::EMPTY; N];
    let mut i = 0usize;
    while i < N {
        let (x, y) = geometry.slot_origin(i);
        out[i] = SlotDef::new(i as i16, x, y, SlotKind::Normal);
        i += 1;
    }
    out
}

const fn slots<const N: usize>(defs: [SlotDef; N]) -> [SlotDef; N] {
    defs
}

static GENERIC_9X1_SLOTS: [SlotDef; 9] = grid::<9, 9>(8, 18);
static GENERIC_9X2_SLOTS: [SlotDef; 18] = grid::<18, 9>(8, 18);
static GENERIC_9X3_SLOTS: [SlotDef; 27] = grid::<27, 9>(8, 18);
static GENERIC_9X4_SLOTS: [SlotDef; 36] = grid::<36, 9>(8, 18);
static GENERIC_9X5_SLOTS: [SlotDef; 45] = grid::<45, 9>(8, 18);
static GENERIC_9X6_SLOTS: [SlotDef; 54] = grid::<54, 9>(8, 18);
static GENERIC_3X3_SLOTS: [SlotDef; 9] = grid::<9, 3>(62, 17);
const CRAFTER_GRID: [SlotDef; 9] = grid::<9, 3>(26, 17);

const fn crafter_slots() -> [SlotDef; 10] {
    let mut out = [SlotDef::EMPTY; 10];
    let mut i = 0usize;
    while i < 9 {
        out[i] = CRAFTER_GRID[i];
        i += 1;
    }
    out[9] = SlotDef::new(45, 134, 35, SlotKind::Output);
    out
}

static CRAFTER_SLOTS: [SlotDef; 10] = crafter_slots();
static ANVIL_SLOTS: [SlotDef; 3] = slots([
    SlotDef::new(0, 27, 47, SlotKind::Input),
    SlotDef::new(1, 76, 47, SlotKind::Input),
    SlotDef::new(2, 134, 47, SlotKind::Output),
]);
static BEACON_SLOTS: [SlotDef; 1] = slots([SlotDef::new(0, 136, 110, SlotKind::Input)]);
static FURNACE_SLOTS: [SlotDef; 3] = slots([
    SlotDef::new(0, 56, 17, SlotKind::Input),
    SlotDef::new(1, 56, 53, SlotKind::Fuel),
    SlotDef::new(2, 116, 35, SlotKind::Output),
]);
static BREWING_SLOTS: [SlotDef; 5] = slots([
    SlotDef::new(0, 56, 51, SlotKind::Input),
    SlotDef::new(1, 79, 58, SlotKind::Input),
    SlotDef::new(2, 102, 51, SlotKind::Input),
    SlotDef::new(3, 79, 17, SlotKind::Input),
    SlotDef::new(4, 17, 17, SlotKind::Fuel),
]);
static CRAFTING_SLOTS: [SlotDef; 10] = slots([
    SlotDef::new(0, 124, 35, SlotKind::Output),
    SlotDef::new(1, 30, 17, SlotKind::Input),
    SlotDef::new(2, 48, 17, SlotKind::Input),
    SlotDef::new(3, 66, 17, SlotKind::Input),
    SlotDef::new(4, 30, 35, SlotKind::Input),
    SlotDef::new(5, 48, 35, SlotKind::Input),
    SlotDef::new(6, 66, 35, SlotKind::Input),
    SlotDef::new(7, 30, 53, SlotKind::Input),
    SlotDef::new(8, 48, 53, SlotKind::Input),
    SlotDef::new(9, 66, 53, SlotKind::Input),
]);
static ENCHANT_SLOTS: [SlotDef; 2] = slots([
    SlotDef::new(0, 15, 47, SlotKind::Input),
    SlotDef::new(1, 35, 47, SlotKind::Input),
]);
static GRINDSTONE_SLOTS: [SlotDef; 3] = slots([
    SlotDef::new(0, 49, 19, SlotKind::Input),
    SlotDef::new(1, 49, 40, SlotKind::Input),
    SlotDef::new(2, 129, 34, SlotKind::Output),
]);
static HOPPER_SLOTS: [SlotDef; 5] = slots([
    SlotDef::new(0, 44, 20, SlotKind::Normal),
    SlotDef::new(1, 62, 20, SlotKind::Normal),
    SlotDef::new(2, 80, 20, SlotKind::Normal),
    SlotDef::new(3, 98, 20, SlotKind::Normal),
    SlotDef::new(4, 116, 20, SlotKind::Normal),
]);
static LOOM_SLOTS: [SlotDef; 4] = slots([
    SlotDef::new(0, 13, 26, SlotKind::Input),
    SlotDef::new(1, 33, 26, SlotKind::Input),
    SlotDef::new(2, 23, 45, SlotKind::Input),
    SlotDef::new(3, 143, 57, SlotKind::Output),
]);
static MERCHANT_SLOTS: [SlotDef; 3] = slots([
    SlotDef::new(0, 136, 37, SlotKind::Input),
    SlotDef::new(1, 162, 37, SlotKind::Input),
    SlotDef::new(2, 220, 37, SlotKind::Output),
]);
static SHULKER_SLOTS: [SlotDef; 27] = grid::<27, 9>(8, 18);
static SMITHING_SLOTS: [SlotDef; 4] = slots([
    SlotDef::new(0, 8, 48, SlotKind::Input),
    SlotDef::new(1, 26, 48, SlotKind::Input),
    SlotDef::new(2, 44, 48, SlotKind::Input),
    SlotDef::new(3, 98, 48, SlotKind::Output),
]);
static STONECUTTER_SLOTS: [SlotDef; 2] = slots([
    SlotDef::new(0, 20, 33, SlotKind::Input),
    SlotDef::new(1, 143, 33, SlotKind::Output),
]);
static CARTOGRAPHY_SLOTS: [SlotDef; 3] = slots([
    SlotDef::new(0, 15, 15, SlotKind::Input),
    SlotDef::new(1, 15, 52, SlotKind::Input),
    SlotDef::new(2, 145, 39, SlotKind::Output),
]);

/// The six powers `BeaconBlockEntity.BEACON_EFFECTS` stacks over a pyramid's
/// four tiers — the effects `BeaconScreen` lets the player pick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BeaconPower {
    Speed,
    Haste,
    Resistance,
    JumpBoost,
    Strength,
    Regeneration,
}

impl BeaconPower {
    /// Every power, in `BEACON_EFFECTS` tier order.
    pub const ALL: [Self; 6] = [
        Self::Speed,
        Self::Haste,
        Self::Resistance,
        Self::JumpBoost,
        Self::Strength,
        Self::Regeneration,
    ];

    /// Canonical Vanilla effect id, i.e. the `Holder<MobEffect>` these powers
    /// are named by in the registry and in `BeaconBlockEntity`'s saved data.
    pub const fn vanilla_id(self) -> &'static str {
        match self {
            Self::Speed => "minecraft:speed",
            Self::Haste => "minecraft:haste",
            Self::Resistance => "minecraft:resistance",
            Self::JumpBoost => "minecraft:jump_boost",
            Self::Strength => "minecraft:strength",
            Self::Regeneration => "minecraft:regeneration",
        }
    }

    /// The protocol-767 `minecraft:mob_effect` registry slot the packet
    /// carries: `ServerboundSetBeaconPacket` writes
    /// `BuiltInRegistries.MOB_EFFECT.getId(effect)` for both slots.
    ///
    /// `assets/potion_facts_1211.json` is the pinned extraction of that
    /// registry; `beacon_power_ids_match_the_potion_facts_registry` keeps
    /// these slots and the artifact in step, so a shifted registry fails the
    /// test instead of silently selecting the wrong potion effect.
    pub const fn wire_id(self) -> i32 {
        match self {
            Self::Speed => 0,
            Self::Haste => 2,
            Self::Resistance => 10,
            Self::JumpBoost => 7,
            Self::Strength => 4,
            Self::Regeneration => 9,
        }
    }
}

/// One cell of `BeaconScreen`'s tier-gated power grid.
///
/// Geometry is derived from [`ContainerScreenState`]'s shared grid
/// ([`vm::beacon_cell_origin`]) rather than repeated per row, and the effect
/// is a [`BeaconPower`] rather than a bare protocol id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BeaconCell {
    /// The power this cell selects, or `None` for the level-4 secondary
    /// mirror cell, which copies the chosen primary effect.
    pub power: Option<BeaconPower>,
    /// Pyramid level `BeaconBlockEntity.updateBase` must reach (`levels >=
    /// tier`) before the cell is offered.
    pub tier: i16,
    /// Grid column: `0` = primary (left), `1` = secondary (right).
    pub column: i16,
    /// `true` when the cell writes `BeaconMenu`'s secondary effect slot
    /// instead of the primary one — regeneration and the level-4 mirror.
    pub secondary: bool,
    /// English/Japanese cell label.
    pub label: (&'static str, &'static str),
}

impl BeaconCell {
    const fn power(
        power: BeaconPower,
        tier: i16,
        column: i16,
        secondary: bool,
        en: &'static str,
        ja: &'static str,
    ) -> Self {
        Self {
            power: Some(power),
            tier,
            column,
            secondary,
            label: (en, ja),
        }
    }

    /// The level-4 cell that mirrors the chosen primary effect into the
    /// secondary slot.
    const MIRROR: Self = Self {
        power: None,
        tier: 4,
        column: 1,
        secondary: true,
        label: ("Secondary", "第2効果"),
    };

    /// Panel-local origin of the cell's `vm::BEACON_CELL_W ×
    /// vm::BEACON_CELL_H` face.
    pub const fn origin(self) -> (i32, i32) {
        vm::beacon_cell_origin(self.tier, self.column)
    }

    /// Layout id this cell carries in [`ContainerLayout::buttons`]: the
    /// historical `100 +` wire id, kept stable for the host's hit swallow.
    pub const fn layout_id(self) -> i32 {
        match self.power {
            Some(power) => 101 + power.wire_id(),
            None => 100,
        }
    }
}

/// `BeaconScreen`'s picker: the four `BEACON_EFFECTS` tiers down the primary
/// column, their second alternatives down the secondary column, and the
/// level-4 mirror cell below the regeneration row.
const BEACON_CELLS: [BeaconCell; 7] = [
    BeaconCell::power(BeaconPower::Speed, 1, 0, false, "Speed", "移動速度"),
    BeaconCell::power(BeaconPower::Haste, 1, 1, false, "Haste", "採掘速度"),
    BeaconCell::power(BeaconPower::Resistance, 2, 0, false, "Resist", "耐性"),
    BeaconCell::power(BeaconPower::JumpBoost, 2, 1, false, "Jump", "跳躍"),
    BeaconCell::power(BeaconPower::Strength, 3, 0, false, "Strength", "攻撃力"),
    BeaconCell::power(BeaconPower::Regeneration, 4, 0, true, "Regen", "再生"),
    BeaconCell::MIRROR,
];

const NO_BUTTONS: &[MenuButtonDef] = &[];
const NO_BARS: &[PropertyBarDef] = &[];

// ---------------------------------------------------------------------------
// Runtime (modded) menu schemas
// ---------------------------------------------------------------------------

/// Sentinel `MenuScreenSchema::menu_id` of the static shell a
/// [`DynamicMenuSchema`] screen borrows.
///
/// Vanilla branches match on registry ids `0..=24` and on the mount sentinels
/// `1000..=1005`, so a value outside both spaces keeps every
/// workstation-specific path (recipe grids, beacon picker, rename field,
/// chest skin crop) off a modded menu without a second predicate table.
pub const MODDED_MENU_ID: u32 = u32::MAX;

/// One `DataSlot`-bound bar on a runtime menu schema.
///
/// `property` is the menu's `DataSlot` index in `addDataSlot` order and
/// `max_property` the index of the synchronized maximum (process total, tank
/// capacity); a kind whose maximum is its own constant (`Bubbles`, `Fuel`,
/// `Levels`, `Costs`) ignores it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DynamicBarDef {
    pub property: i16,
    pub max_property: i16,
    pub kind: PropertyBarKind,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl DynamicBarDef {
    pub const fn new(
        property: i16,
        max_property: i16,
        kind: PropertyBarKind,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    ) -> Self {
        Self {
            property,
            max_property,
            kind,
            x,
            y,
            w,
            h,
        }
    }

    /// Static-schema projection: the shared bar painter and
    /// [`ContainerScreenState::bar_fraction`] read [`PropertyBarDef`] rows for
    /// vanilla and dynamic menus alike, so one owner renders both.
    pub const fn as_property_bar(self) -> PropertyBarDef {
        PropertyBarDef {
            property: self.property,
            secondary_property: self.max_property,
            kind: self.kind,
            x: self.x,
            y: self.y,
            w: self.w,
            h: self.h,
            label: "",
        }
    }
}

/// Why a runtime menu schema cannot be laid out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DynamicMenuSchemaError {
    /// The menu type is not a `namespace:path` `ResourceLocation`.
    InvalidMenuId(String),
    /// Slot indices must be the dense `0..len` order the menu adds them in;
    /// [`ContainerScreenState`] indexes its stack vector by that position.
    NonDenseSlotIndex { position: usize, index: i16 },
    /// Panel dimensions must be finite and positive GUI units.
    InvalidPanelSize,
}

impl std::fmt::Display for DynamicMenuSchemaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidMenuId(id) => write!(f, "`{id}` is not a namespace:path resource location"),
            Self::NonDenseSlotIndex { position, index } => {
                write!(f, "slot at position {position} carries index {index}")
            }
            Self::InvalidPanelSize => write!(f, "panel size must be finite and positive"),
        }
    }
}

impl std::error::Error for DynamicMenuSchemaError {}

/// `true` for the vanilla `ResourceLocation` grammar
/// (`[a-z0-9_.-]+:[a-z0-9_./-]+`), the only id shape a `MenuType` key can take.
fn is_resource_location(id: &str) -> bool {
    let Some((namespace, path)) = id.split_once(':') else {
        return false;
    };
    if namespace.is_empty() || path.is_empty() || path.contains(':') {
        return false;
    }
    let valid = |text: &str, extra: &[char]| {
        text.chars().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || extra.contains(&c)
        })
    };
    valid(namespace, &['_', '-', '.']) && valid(path, &['_', '-', '.', '/'])
}

/// Owned, runtime-constructed layout for a modded `MenuType`.
///
/// Vanilla menus are `&'static` rows in [`ALL_VANILLA_MENUS`] because their
/// registry ids are fixed by protocol 767. A mod's menu type only exists once
/// its JAR registered it at runtime, so its geometry is owned data; field
/// meanings match [`MenuScreenSchema`] one-for-one and the same painter, hit
/// tests, `DataSlot` bars and slot-action gate drive both. Build the screen
/// with [`ContainerScreenState::from_dynamic_schema`].
#[derive(Clone, Debug, PartialEq)]
pub struct DynamicMenuSchema {
    /// `ResourceLocation` of the mod `MenuType` that opened this screen.
    pub menu_id: String,
    /// Panel size in GUI units (`AbstractContainerScreen.imageWidth/Height`).
    pub panel_w: f32,
    pub panel_h: f32,
    /// Menu slots in `AbstractContainerMenu.addSlot` order.
    pub slots: Vec<SlotDef>,
    pub has_player_inventory: bool,
    pub inventory_start: i16,
    pub inventory_origin_x: i16,
    pub inventory_origin_y: i16,
    /// `DataSlot`-bound progress/fluid/energy bars.
    pub bars: Vec<DynamicBarDef>,
    /// Atlas key of the mod's own panel background
    /// (`assets/<namespace>/textures/gui/<path>.png`), when it ships one.
    pub texture: Option<String>,
}

impl DynamicMenuSchema {
    pub fn new(menu_id: impl Into<String>, panel_w: f32, panel_h: f32) -> Self {
        Self {
            menu_id: menu_id.into(),
            panel_w,
            panel_h,
            slots: Vec::new(),
            has_player_inventory: false,
            inventory_start: -1,
            inventory_origin_x: -1,
            inventory_origin_y: -1,
            bars: Vec::new(),
            texture: None,
        }
    }

    pub fn with_slot(mut self, index: i16, x: i32, y: i32, kind: SlotKind) -> Self {
        self.slots.push(SlotDef::new(index, x, y, kind));
        self
    }

    pub fn with_bar(mut self, bar: DynamicBarDef) -> Self {
        self.bars.push(bar);
        self
    }

    /// Standard 27+9 player inventory appended after the menu's own slots.
    pub fn with_player_inventory(mut self, start: i16, origin_x: i16, origin_y: i16) -> Self {
        self.has_player_inventory = true;
        self.inventory_start = start;
        self.inventory_origin_x = origin_x;
        self.inventory_origin_y = origin_y;
        self
    }

    pub fn with_texture(mut self, key: impl Into<String>) -> Self {
        self.texture = Some(key.into());
        self
    }

    /// Total menu slot count (`max(slot.index) + 1`).
    pub fn slot_count(&self) -> i16 {
        self.slots
            .iter()
            .map(|slot| slot.index)
            .max()
            .map_or(0, |max| max.saturating_add(1))
    }

    /// Fail-closed structural check: a valid `MenuType` id, a positive panel,
    /// and dense slot indices so the stack vector and the slot table agree.
    pub fn validate(&self) -> Result<(), DynamicMenuSchemaError> {
        if !is_resource_location(&self.menu_id) {
            return Err(DynamicMenuSchemaError::InvalidMenuId(self.menu_id.clone()));
        }
        if !(self.panel_w.is_finite() && self.panel_h.is_finite())
            || self.panel_w <= 0.0
            || self.panel_h <= 0.0
        {
            return Err(DynamicMenuSchemaError::InvalidPanelSize);
        }
        for (position, slot) in self.slots.iter().enumerate() {
            if slot.index != position as i16 {
                return Err(DynamicMenuSchemaError::NonDenseSlotIndex {
                    position,
                    index: slot.index,
                });
            }
        }
        Ok(())
    }
}

/// Static shell behind every [`DynamicMenuSchema`] screen.
///
/// [`ContainerScreenState::schema`] keeps its `&'static MenuScreenSchema`
/// return type so every existing vanilla caller (and `client-gpu`'s pointer
/// identity check) compiles unchanged; a modded screen reads its geometry and
/// bar table from the owned schema through the `ContainerScreenState`
/// accessors, and this shell supplies only the sentinel id plus the
/// "not a vanilla workstation" defaults.
static DYNAMIC_MENU_SHELL: MenuScreenSchema = MenuScreenSchema {
    menu_id: MODDED_MENU_ID,
    name: "modded:menu",
    screen: MenuScreenKind::Container,
    panel_w: 176.0,
    panel_h: 166.0,
    container_slots: &[],
    has_player_inventory: false,
    inventory_start: -1,
    slot_count: 0,
    inventory_origin_x: -1,
    inventory_origin_y: -1,
    buttons: NO_BUTTONS,
    property_bars: NO_BARS,
    recipe_book: None,
};
/// `EnchantmentScreen`'s three offer rows, at the
/// [`vm::enchant_offer_origin`] geometry the row painter and the hit test both
/// read. Ids are the offer index, i.e. the `EnchantmentMenu` button id
/// `clickMenuButton` receives.
const ENCHANT_BUTTONS: &[MenuButtonDef] = &[
    MenuButtonDef::new(
        0,
        vm::ENCHANT_OFFER_X,
        vm::ENCHANT_OFFER_Y,
        vm::ENCHANT_OFFER_W,
        vm::ENCHANT_OFFER_H,
        "1",
    ),
    MenuButtonDef::new(
        1,
        vm::ENCHANT_OFFER_X,
        vm::ENCHANT_OFFER_Y + vm::ENCHANT_OFFER_PITCH,
        vm::ENCHANT_OFFER_W,
        vm::ENCHANT_OFFER_H,
        "2",
    ),
    MenuButtonDef::new(
        2,
        vm::ENCHANT_OFFER_X,
        vm::ENCHANT_OFFER_Y + 2 * vm::ENCHANT_OFFER_PITCH,
        vm::ENCHANT_OFFER_W,
        vm::ENCHANT_OFFER_H,
        "3",
    ),
];
/// The lectern's two `PageButton`s, at the in-frame offsets `BookViewScreen`
/// gives them. Ids are `LecternMenu`'s `pageBack` = 1 / `pageForward` = 2.
const LECTERN_BUTTONS: &[MenuButtonDef] = &[
    MenuButtonDef::new(
        crate::book_view::BOOK_BUTTON_PAGE_BACK,
        vm::PAGE_BACKWARD_X,
        vm::PAGE_BUTTON_Y,
        vm::PAGE_BUTTON.0,
        vm::PAGE_BUTTON.1,
        "<",
    ),
    MenuButtonDef::new(
        crate::book_view::BOOK_BUTTON_PAGE_FORWARD,
        vm::PAGE_FORWARD_X,
        vm::PAGE_BUTTON_Y,
        vm::PAGE_BUTTON.0,
        vm::PAGE_BUTTON.1,
        ">",
    ),
];
const LOOM_BUTTONS: &[MenuButtonDef] = &[];
const STONECUTTER_BUTTONS: &[MenuButtonDef] = &[];
const CRAFTER_BUTTONS: &[MenuButtonDef] = &[];
/// `AbstractFurnaceScreen.renderBg` blit boxes: the lit flame
/// `blit(x+56, y+36+(14-k), 176, 12-k, 14, k+1)` and the cook arrow
/// `blit(x+79, y+34, 176, 14, l+1, 16)`.
const FURNACE_BARS: &[PropertyBarDef] = &[
    PropertyBarDef {
        property: 0,
        secondary_property: 1,
        kind: PropertyBarKind::Flame,
        x: 56,
        y: 36,
        w: 14,
        h: 14,
        label: "flame",
    },
    PropertyBarDef {
        property: 2,
        secondary_property: 3,
        kind: PropertyBarKind::Arrow,
        x: 79,
        y: 34,
        w: 24,
        h: 16,
        label: "cook",
    },
];
/// `BrewingStandScreen.renderBg` blit boxes: the bubble column
/// `blit(x+97, y+16, 176, 0, 9, p)` with `p = 28 * (1 - ticks/400)`, and the
/// fuel gauge `blit(x+60, y+44, 176, 29, n, 4)` with
/// `n = clamp((18 * fuel + 19) / 20, 0, 18)`.
const BREWING_BARS: &[PropertyBarDef] = &[
    PropertyBarDef {
        property: 0,
        secondary_property: 0,
        kind: PropertyBarKind::Bubbles,
        x: 97,
        y: 16,
        w: 9,
        h: 28,
        label: "brew",
    },
    PropertyBarDef {
        property: 1,
        secondary_property: 0,
        kind: PropertyBarKind::Fuel,
        x: 60,
        y: 44,
        w: 18,
        h: 4,
        label: "fuel",
    },
];
const fn chest_schema(
    menu_id: u32,
    name: &'static str,
    rows: usize,
    slots: &'static [SlotDef],
) -> MenuScreenSchema {
    let container = rows * 9;
    MenuScreenSchema {
        menu_id,
        name,
        screen: MenuScreenKind::Container,
        panel_w: ChestSkinGeometry::SHEET_WIDTH as f32,
        panel_h: ChestSkinGeometry::panel_height(rows as u32) as f32,
        container_slots: slots,
        has_player_inventory: true,
        inventory_start: container as i16,
        slot_count: (container + 36) as i16,
        inventory_origin_x: 8,
        inventory_origin_y: ChestSkinGeometry::inventory_origin_y(rows as u32),
        buttons: NO_BUTTONS,
        property_bars: NO_BARS,
        recipe_book: None,
    }
}

const fn standard_schema(
    menu_id: u32,
    name: &'static str,
    panel_w: f32,
    panel_h: f32,
    slots: &'static [SlotDef],
    inventory_start: i16,
    slot_count: i16,
) -> MenuScreenSchema {
    MenuScreenSchema {
        menu_id,
        name,
        screen: MenuScreenKind::Container,
        panel_w,
        panel_h,
        container_slots: slots,
        has_player_inventory: inventory_start >= 0,
        inventory_start,
        slot_count,
        inventory_origin_x: 8,
        inventory_origin_y: 84,
        buttons: NO_BUTTONS,
        property_bars: NO_BARS,
        recipe_book: None,
    }
}

/// All Protocol 767 `minecraft:menu` schemas in registry order (`0..=24`).
pub static ALL_VANILLA_MENUS: [MenuScreenSchema; VANILLA_MENU_COUNT] = [
    chest_schema(0, "minecraft:generic_9x1", 1, &GENERIC_9X1_SLOTS),
    chest_schema(1, "minecraft:generic_9x2", 2, &GENERIC_9X2_SLOTS),
    chest_schema(2, "minecraft:generic_9x3", 3, &GENERIC_9X3_SLOTS),
    chest_schema(3, "minecraft:generic_9x4", 4, &GENERIC_9X4_SLOTS),
    chest_schema(4, "minecraft:generic_9x5", 5, &GENERIC_9X5_SLOTS),
    chest_schema(5, "minecraft:generic_9x6", 6, &GENERIC_9X6_SLOTS),
    standard_schema(
        6,
        "minecraft:generic_3x3",
        176.0,
        166.0,
        &GENERIC_3X3_SLOTS,
        9,
        45,
    ),
    {
        let mut s = standard_schema(
            7,
            "minecraft:crafter_3x3",
            176.0,
            166.0,
            &CRAFTER_SLOTS,
            9,
            46,
        );
        s.buttons = CRAFTER_BUTTONS;
        s
    },
    standard_schema(8, "minecraft:anvil", 176.0, 166.0, &ANVIL_SLOTS, 3, 39),
    {
        // `BeaconScreen` has no `clickMenuButton` vocabulary at all: its
        // confirm control sends `ServerboundSetBeaconPacket`
        // (`WorkstationAction::SetBeacon`), and `BeaconMenu` overrides no
        // `clickMenuButton`, so a `0x0d` button only ever reaches a server
        // that rejects it. The picker footer owns the button's face.
        let mut s = standard_schema(9, "minecraft:beacon", 230.0, 219.0, &BEACON_SLOTS, 1, 37);
        s.inventory_origin_x = 36;
        s.inventory_origin_y = 137;
        s
    },
    {
        let mut s = standard_schema(
            10,
            "minecraft:blast_furnace",
            176.0,
            166.0,
            &FURNACE_SLOTS,
            3,
            39,
        );
        s.property_bars = FURNACE_BARS;
        s.recipe_book = Some(RecipeBookKind::BlastFurnace);
        s
    },
    {
        let mut s = standard_schema(
            11,
            "minecraft:brewing_stand",
            176.0,
            166.0,
            &BREWING_SLOTS,
            5,
            41,
        );
        s.property_bars = BREWING_BARS;
        s
    },
    {
        let mut s = standard_schema(
            12,
            "minecraft:crafting",
            176.0,
            166.0,
            &CRAFTING_SLOTS,
            10,
            46,
        );
        s.recipe_book = Some(RecipeBookKind::Crafting);
        s
    },
    {
        let mut s = standard_schema(
            13,
            "minecraft:enchantment",
            176.0,
            166.0,
            &ENCHANT_SLOTS,
            2,
            38,
        );
        s.buttons = ENCHANT_BUTTONS;
        s.property_bars = NO_BARS;
        s
    },
    {
        let mut s = standard_schema(14, "minecraft:furnace", 176.0, 166.0, &FURNACE_SLOTS, 3, 39);
        s.property_bars = FURNACE_BARS;
        s.recipe_book = Some(RecipeBookKind::Furnace);
        s
    },
    standard_schema(
        15,
        "minecraft:grindstone",
        176.0,
        166.0,
        &GRINDSTONE_SLOTS,
        3,
        39,
    ),
    {
        let mut s = standard_schema(16, "minecraft:hopper", 176.0, 133.0, &HOPPER_SLOTS, 5, 41);
        s.inventory_origin_y = 51;
        s
    },
    {
        // `LecternScreen` is a `BookViewScreen`, not a container screen: the
        // 192×192 page frame is the whole panel, the menu's single book slot
        // is sync-only and never painted, and the jar has no
        // `container/lectern.png` to blit.
        let mut s = standard_schema(17, "minecraft:lectern", 192.0, 192.0, &[], -1, 1);
        s.screen = MenuScreenKind::BookView;
        s.inventory_origin_x = -1;
        s.inventory_origin_y = -1;
        s.buttons = LECTERN_BUTTONS;
        s
    },
    {
        let mut s = standard_schema(18, "minecraft:loom", 176.0, 166.0, &LOOM_SLOTS, 4, 40);
        s.buttons = LOOM_BUTTONS;
        s
    },
    {
        let mut s = standard_schema(
            19,
            "minecraft:merchant",
            276.0,
            166.0,
            &MERCHANT_SLOTS,
            3,
            39,
        );
        s.inventory_origin_x = 108;
        s
    },
    standard_schema(
        20,
        "minecraft:shulker_box",
        176.0,
        166.0,
        &SHULKER_SLOTS,
        27,
        63,
    ),
    standard_schema(
        21,
        "minecraft:smithing",
        176.0,
        166.0,
        &SMITHING_SLOTS,
        4,
        40,
    ),
    {
        let mut s = standard_schema(22, "minecraft:smoker", 176.0, 166.0, &FURNACE_SLOTS, 3, 39);
        s.property_bars = FURNACE_BARS;
        s.recipe_book = Some(RecipeBookKind::Smoker);
        s
    },
    standard_schema(
        23,
        "minecraft:cartography_table",
        176.0,
        166.0,
        &CARTOGRAPHY_SLOTS,
        3,
        39,
    ),
    {
        let mut s = standard_schema(
            24,
            "minecraft:stonecutter",
            176.0,
            166.0,
            &STONECUTTER_SLOTS,
            2,
            38,
        );
        s.buttons = STONECUTTER_BUTTONS;
        s
    },
];

/// Look up a schema by `minecraft:menu` registry id (`0..=24`) or by the
/// mount sentinel ids [`MOUNT_MENU_ID_BASE`]..=[`MOUNT_MENU_ID_MAX`].
pub fn menu_schema(menu_id: u32) -> Option<&'static MenuScreenSchema> {
    ALL_VANILLA_MENUS
        .get(menu_id as usize)
        .filter(|s| s.menu_id == menu_id)
        .or_else(|| mount_schema(menu_id))
}

/// Player-inventory slots a container menu conventionally appends after its
/// own slots (`container_set_content` counts both halves).
const PLAYER_INVENTORY_SLOT_RESERVE: i32 = 36;

/// Resolve a server `menu_type` to a schema, falling back to the closest
/// Vanilla `generic_9xN` grid for a modded/unknown id instead of dropping the
/// screen.
///
/// A menu id outside the built-in table (a modded server's `minecraft:menu`
/// registry entry, or a newer pack) has no declarative schema here, so the
/// closest generic container geometry is used: `content_slot_count` (the
/// server's `container_set_content` slot array size) sizes the grid, keeping
/// its conventional 27+9 player-inventory tail. Before content arrives — or
/// when only a container half is sent — the middle `generic_9x3` case keeps a
/// usable panel on screen. Returns `None` only for a negative (invalid) id.
pub fn menu_schema_or_generic(
    menu_id: i32,
    content_slot_count: Option<i32>,
) -> Option<&'static MenuScreenSchema> {
    let id = u32::try_from(menu_id).ok()?;
    if let Some(schema) = menu_schema(id) {
        return Some(schema);
    }
    let container = match content_slot_count {
        Some(count) if count > PLAYER_INVENTORY_SLOT_RESERVE => {
            count.saturating_sub(PLAYER_INVENTORY_SLOT_RESERVE)
        }
        Some(count) => count.max(1),
        None => 27,
    };
    let rows = (usize::try_from(container).ok()?.saturating_add(8) / 9).clamp(1, 6);
    // Ids `0..=5` are `minecraft:generic_9x1`..=`generic_9x6`.
    menu_schema((rows - 1) as u32)
}

/// Sentinel `menu_id` space for mount (horse/donkey/mule/llama) inventory
/// screens. `HorseScreenOpen` carries no `minecraft:menu` registry id, so
/// [`ContainerKind::Horse`] maps its wire `slot_count` onto
/// `1000 + chest_columns` (`1000..=1005`); [`menu_schema`] resolves them
/// like any other container schema.
pub const MOUNT_MENU_ID_BASE: u32 = 1000;
/// Highest mount sentinel id — `MOUNT_MENU_ID_BASE + 5` chest columns.
pub const MOUNT_MENU_ID_MAX: u32 = MOUNT_MENU_ID_BASE + 5;

/// The screen kind a live container window opens as. `Horse` is the
/// mount-inventory counterpart of vanilla's `HorseInventoryMenu` — a
/// `HorseScreenOpen` packet, not a `minecraft:menu` registry id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerKind {
    /// Horse / donkey / mule / llama / trader-llama inventory. `slot_count`
    /// is the wire container size: `2` for a pack animal, `2 + 3 * columns`
    /// for chested mounts (`columns` `1..=5` — donkey/mule chest is `5`,
    /// llama chest follows its strength attribute `1..=5`).
    Horse { slot_count: u8, entity_id: i32 },
}

impl ContainerKind {
    /// Build the mount kind for a `HorseScreenOpen` payload. `slot_count`
    /// is clamped into the vanilla envelope (`2..=17`) so a malformed count
    /// still opens the nearest vanilla geometry instead of dropping the
    /// screen.
    pub fn horse(slot_count: i32, entity_id: i32) -> Self {
        Self::Horse {
            slot_count: slot_count.clamp(2, 17) as u8,
            entity_id,
        }
    }

    /// Sentinel `menu_id` this kind resolves through [`menu_schema`].
    pub fn menu_id(self) -> u32 {
        match self {
            Self::Horse { slot_count, .. } => {
                MOUNT_MENU_ID_BASE + horse_chest_columns(slot_count) as u32
            }
        }
    }

    /// The static schema behind [`Self::menu_id`].
    pub fn schema(self) -> Option<&'static MenuScreenSchema> {
        mount_schema(self.menu_id())
    }
}

/// Chest column count for a mount `slot_count` (`2` → `0`, `17` → `5`).
fn horse_chest_columns(slot_count: u8) -> usize {
    (usize::from(slot_count).saturating_sub(2) / 3).min(5)
}

/// Vanilla 1.21.1 `HorseInventoryMenu` slot geometry on the 176×166 panel:
/// slot 0 saddle at (8,18), slot 1 body armor / llama carpet at (8,36),
/// then a `columns`×3 chest grid at x `80 + col*18`, y `18 + row*18`,
/// followed by the standard 27+9 player inventory at (8,84)/(8,142).
/// `N` is the mount-only slot count (`2 + 3 * columns`, `2..=17`).
const fn horse_slot_table<const N: usize>() -> [SlotDef; N] {
    let columns = (N - 2) / 3;
    let mut out = [SlotDef::EMPTY; N];
    out[0] = SlotDef::new(0, 8, 18, SlotKind::Normal);
    out[1] = SlotDef::new(1, 8, 36, SlotKind::Armor);
    let mut i = 0usize;
    while columns > 0 && i + 2 < N {
        let row = i / columns;
        let col = i % columns;
        out[2 + i] = SlotDef::new(
            (2 + i) as i16,
            80 + col as i32 * SLOT_SIZE,
            18 + row as i32 * SLOT_SIZE,
            SlotKind::Normal,
        );
        i += 1;
    }
    out
}

static HORSE_SLOTS_PLAIN: [SlotDef; 2] = horse_slot_table::<2>();
static HORSE_SLOTS_CHEST_1: [SlotDef; 5] = horse_slot_table::<5>();
static HORSE_SLOTS_CHEST_2: [SlotDef; 8] = horse_slot_table::<8>();
static HORSE_SLOTS_CHEST_3: [SlotDef; 11] = horse_slot_table::<11>();
static HORSE_SLOTS_CHEST_4: [SlotDef; 14] = horse_slot_table::<14>();
static HORSE_SLOTS_CHEST_5: [SlotDef; 17] = horse_slot_table::<17>();

const fn horse_schema(menu_id: u32, container_slots: &'static [SlotDef]) -> MenuScreenSchema {
    let container = container_slots.len() as i16;
    MenuScreenSchema {
        menu_id,
        name: "Horse",
        screen: MenuScreenKind::Container,
        panel_w: 176.0,
        panel_h: 166.0,
        container_slots,
        has_player_inventory: true,
        inventory_start: container,
        slot_count: container + 36,
        inventory_origin_x: 8,
        inventory_origin_y: 84,
        buttons: NO_BUTTONS,
        property_bars: NO_BARS,
        recipe_book: None,
    }
}

/// Mount schemas in chest-column order (`0` plain horse … `5` donkey/mule
/// or strength-5 llama). Index `columns` pairs with menu id
/// `MOUNT_MENU_ID_BASE + columns`.
static MOUNT_HORSE_SCHEMAS: [MenuScreenSchema; 6] = [
    horse_schema(MOUNT_MENU_ID_BASE, &HORSE_SLOTS_PLAIN),
    horse_schema(MOUNT_MENU_ID_BASE + 1, &HORSE_SLOTS_CHEST_1),
    horse_schema(MOUNT_MENU_ID_BASE + 2, &HORSE_SLOTS_CHEST_2),
    horse_schema(MOUNT_MENU_ID_BASE + 3, &HORSE_SLOTS_CHEST_3),
    horse_schema(MOUNT_MENU_ID_BASE + 4, &HORSE_SLOTS_CHEST_4),
    horse_schema(MOUNT_MENU_ID_BASE + 5, &HORSE_SLOTS_CHEST_5),
];

/// Look up a mount schema by sentinel `menu_id`
/// (`MOUNT_MENU_ID_BASE`..=[`MOUNT_MENU_ID_MAX`]).
pub fn mount_schema(menu_id: u32) -> Option<&'static MenuScreenSchema> {
    let columns = menu_id.checked_sub(MOUNT_MENU_ID_BASE)? as usize;
    MOUNT_HORSE_SCHEMAS
        .get(columns)
        .filter(|schema| schema.menu_id == menu_id)
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct UiEnchantment {
    pub name: String,
    pub level: i32,
}

/// UI-facing item stack. `count == 0` is the empty stack.
#[derive(Clone, Debug, PartialEq)]
pub struct UiItemStack {
    pub item_id: u32,
    pub count: u8,
    /// Namespaced item id (`minecraft:stone`) when the host resolved the
    /// numeric `item_id` — feeds real `ItemIcon` textures; empty keeps
    /// the hashed swatch fallback.
    pub namespaced_id: String,
    pub max_stack: u8,
    /// Remaining durability; `-1` means not damageable. Vanilla's damage
    /// counter is the complement — see [`Self::damage_value`].
    pub durability: i32,
    /// `ItemStack.getMaxDamage()`; `0` disables the durability bar.
    pub max_durability: i32,
    pub display_name: String,
    pub lore: Vec<String>,
    pub enchantments: Vec<UiEnchantment>,
    pub rarity_color: UiColor,
}

impl Default for UiItemStack {
    fn default() -> Self {
        Self::empty()
    }
}

impl UiItemStack {
    pub fn new(item_id: u32, count: u8) -> Self {
        Self {
            item_id,
            count,
            namespaced_id: String::new(),
            max_stack: 64,
            durability: -1,
            max_durability: 0,
            display_name: format!("item #{item_id}"),
            lore: Vec::new(),
            enchantments: Vec::new(),
            rarity_color: palette::TEXT,
        }
    }

    pub fn empty() -> Self {
        Self {
            item_id: 0,
            count: 0,
            ..Self::new(0, 0)
        }
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0 || self.item_id == 0
    }

    /// Attach the namespaced item id (icon texture lookup key).
    pub fn with_namespaced_id(mut self, id: impl Into<String>) -> Self {
        self.namespaced_id = id.into();
        self
    }

    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.display_name = name.into();
        self
    }

    pub fn with_max_stack(mut self, max_stack: u8) -> Self {
        self.max_stack = max_stack.max(1);
        self
    }

    pub fn with_durability(mut self, durability: i32, max_durability: i32) -> Self {
        self.durability = durability;
        self.max_durability = max_durability.max(0);
        self
    }

    /// `ItemStack.getDamageValue()` (`cuq.n`).
    ///
    /// The record stores the *remaining* durability (see
    /// [`Self::durability`]), so Vanilla's damage counter — the only input
    /// `Item.isBarVisible`/`getBarWidth`/`getBarColor` take — is the
    /// complement, clamped into `0..=max` exactly like the bytecode's
    /// `Mth.clamp(storedDamage, 0, getMaxDamage())`.
    pub fn damage_value(&self) -> i32 {
        if self.max_durability <= 0 {
            return 0;
        }
        (self.max_durability - self.durability).clamp(0, self.max_durability)
    }

    pub fn with_lore(mut self, lore: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.lore = lore.into_iter().map(Into::into).collect();
        self
    }

    pub fn with_enchantment(mut self, name: impl Into<String>, level: i32) -> Self {
        self.enchantments.push(UiEnchantment {
            name: name.into(),
            level,
        });
        self
    }

    pub fn with_rarity(mut self, color: UiColor) -> Self {
        self.rarity_color = color;
        self
    }

    fn same_stackable(&self, other: &Self) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && self.item_id == other.item_id
            && self.max_stack == other.max_stack
            && self.durability == other.durability
            && self.max_durability == other.max_durability
            && self.display_name == other.display_name
            && self.lore == other.lore
            && self.enchantments == other.enchantments
            && self.rarity_color == other.rarity_color
    }
}

/// Drag-distribute state for click mode `5` (QUICK_CRAFT).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DragState {
    /// Distribution kind: `0` = even split (left drag), `1` = one item per
    /// slot (right drag), `2` = creative clone (middle drag). Maps to the
    /// protocol button groups `0/1/2`, `4/5/6`, `8/9/10`.
    pub button: u8,
    /// Unique admittable slots collected so far, in hover order.
    pub slots: Vec<i16>,
    /// Slot under the pointer when the drag began (`-999` = outside).
    pub press_slot: i16,
    /// Mouse button that began the drag (`0` left, `1` right, `2` middle).
    pub press_button: i8,
}

/// One changed slot inside a [`ClickWindowAction`].
#[derive(Clone, Debug, PartialEq)]
pub struct SlotStackChange {
    pub slot: i16,
    pub stack: UiItemStack,
}

/// Exact serverbound `container_click` payload model (`0x0e`).
#[derive(Clone, Debug, PartialEq)]
pub struct ClickWindowAction {
    pub window_id: u8,
    pub state_id: i32,
    pub slot: i16,
    pub button: i8,
    pub mode: u8,
    pub changed_slots: Vec<SlotStackChange>,
    pub carried_item: Option<UiItemStack>,
}

/// Exact serverbound `container_button_click` payload model (`0x0d`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContainerButtonClick {
    pub window_id: u8,
    pub button_id: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiSlotRect {
    pub index: i16,
    pub rect: UiRect,
    pub kind: SlotKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiButtonRect {
    pub id: i32,
    pub rect: UiRect,
    pub label: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiBarRect {
    pub property: i16,
    pub kind: PropertyBarKind,
    pub rect: UiRect,
    pub fraction: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContainerLayout {
    pub panel: UiRect,
    pub slots: Vec<UiSlotRect>,
    pub buttons: Vec<UiButtonRect>,
    pub bars: Vec<UiBarRect>,
    pub tooltip: Option<UiRect>,
}

// ---------------------------------------------------------------------------
// Vanilla recipe book (`RecipeBookComponent`)
// ---------------------------------------------------------------------------

/// Vanilla `RecipeBookType` (`crj`) — the book a container screen's toggle
/// button operates, in the enum's wire order. `RecipeBookSettings.read` walks
/// the four books in exactly this order, and `recipe_book_change_settings`
/// carries the ordinal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RecipeBookKind {
    Crafting,
    Furnace,
    BlastFurnace,
    Smoker,
}

impl RecipeBookKind {
    /// Every book, in `RecipeBookType` wire order.
    pub const ALL: [Self; 4] = [
        Self::Crafting,
        Self::Furnace,
        Self::BlastFurnace,
        Self::Smoker,
    ];

    /// The `RecipeBookType` ordinal `recipe_book_change_settings` writes.
    pub fn wire_id(self) -> i32 {
        match self {
            Self::Crafting => 0,
            Self::Furnace => 1,
            Self::BlastFurnace => 2,
            Self::Smoker => 3,
        }
    }

    /// Book for a wire ordinal; `None` outside the four vanilla books.
    pub fn from_wire_id(id: i32) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.wire_id() == id)
    }

    /// `AbstractRecipeBookMenu.getGridWidth()`/`getGridHeight()` as the book
    /// reads it: `CraftingMenu` is 3×3, `InventoryMenu` 2×2, and every
    /// `AbstractFurnaceMenu` has the single input cell the ghost recipe fills.
    pub fn grid_dims(self, screen: MenuScreenKind) -> (usize, usize) {
        match self {
            Self::Crafting if screen == MenuScreenKind::Inventory => (2, 2),
            Self::Crafting => (3, 3),
            Self::Furnace | Self::BlastFurnace | Self::Smoker => (1, 1),
        }
    }

    /// Panel-local origin of the vanilla `RecipeBookButton` in this book's
    /// container texture: `InventoryScreen` places it at `(104, 61)`,
    /// `CraftingScreen` at `(5, 35)` and the three furnace screens at
    /// `(20, 35)`.
    pub fn button_offset(self, screen: MenuScreenKind) -> (i32, i32) {
        match self {
            Self::Crafting if screen == MenuScreenKind::Inventory => (104, 61),
            Self::Crafting => (5, 35),
            Self::Furnace | Self::BlastFurnace | Self::Smoker => (20, 35),
        }
    }
}

/// `RecipeBookComponent.IMAGE_WIDTH` — the book panel's own 147-px texture.
pub const RECIPE_BOOK_PANEL_W: i32 = 147;
/// `RecipeBookComponent.IMAGE_HEIGHT` — the book panel's 166-px texture.
pub const RECIPE_BOOK_PANEL_H: i32 = 166;
/// `RecipeBookComponent.updateScreenPosition`: an open book moves the
/// container panel right by this many GUI pixels so the pair stays together.
pub const RECIPE_BOOK_PANEL_SHIFT: i32 = 77;
/// The one-pixel seam `updateScreenPosition` leaves between the book and the
/// container panel.
pub const RECIPE_BOOK_PANEL_GAP: i32 = 1;
/// `RecipeBookButton` (the book toggle) is 20×18 in the container texture.
pub const RECIPE_BOOK_BUTTON_W: i32 = 20;
/// See [`RECIPE_BOOK_BUTTON_W`].
pub const RECIPE_BOOK_BUTTON_H: i32 = 18;
/// `RecipeBookComponent` grid: 4 columns × 5 rows of 25×25 `RecipeButton`
/// cells, i.e. 20 recipes a page.
pub const RECIPE_BOOK_COLS: usize = 4;
/// See [`RECIPE_BOOK_COLS`].
pub const RECIPE_BOOK_ROWS: usize = 5;
/// One `RecipeButton` cell edge in GUI pixels.
pub const RECIPE_BOOK_CELL: i32 = 25;
/// Recipes shown on one book page (`RECIPE_BOOK_COLS * RECIPE_BOOK_ROWS`).
pub const RECIPE_BOOK_PAGE_LEN: usize = RECIPE_BOOK_COLS * RECIPE_BOOK_ROWS;
/// Id of the unconditional first tab every book carries.
pub const RECIPE_BOOK_ALL_TAB: &str = "all";

/// Layout ids of the book widgets in [`ContainerLayout::buttons`], kept out of
/// the menu's `clickMenuButton` id space (which starts at `0`).
pub const BOOK_BUTTON_ID_TOGGLE: i32 = -100;
/// See [`BOOK_BUTTON_ID_TOGGLE`].
pub const BOOK_BUTTON_ID_SEARCH: i32 = -101;
/// See [`BOOK_BUTTON_ID_TOGGLE`].
pub const BOOK_BUTTON_ID_FILTER: i32 = -102;
/// See [`BOOK_BUTTON_ID_TOGGLE`].
pub const BOOK_BUTTON_ID_PAGE_BACK: i32 = -103;
/// See [`BOOK_BUTTON_ID_TOGGLE`].
pub const BOOK_BUTTON_ID_PAGE_FORWARD: i32 = -104;
/// First category tab id; `+ index`.
pub const BOOK_BUTTON_ID_TAB_BASE: i32 = -200;
/// First recipe cell id; `+ index` on the current page.
pub const BOOK_BUTTON_ID_CELL_BASE: i32 = -300;

/// `true` for the recipe book's layout-only widget ids: they exist so a click
/// over the book never falls through to a slot, but the book painter owns their
/// faces — the generic menu-button pass must not draw them.
pub fn is_recipe_book_widget(id: i32) -> bool {
    id <= BOOK_BUTTON_ID_TOGGLE
}

/// Book-panel-local widget geometry.
///
/// The panel *origin* is Vanilla's (`RecipeBookComponent` panel, shifted per
/// `updateScreenPosition`); the widget offsets inside it are this module's fixed
/// layout of the Vanilla widget set — tabs down the left edge, search field plus
/// craftable filter across the top right, the 4×5 recipe grid in the middle and
/// the two page buttons on the bottom row. They are layout geometry only: no
/// recipe, category or item membership lives here.
mod book_layout {
    /// `RecipeBookComponent.updateTabs`: the tab column sits 30 px left of the
    /// book panel, first row 3 px below its top, every tab a 35×27
    /// `RecipeBookTabButton` on a 27-px pitch, the selected one 2 px further left.
    pub const TAB_X: i32 = -30;
    pub const TAB_X_SELECTED: i32 = -32;
    pub const TAB_Y0: i32 = 3;
    pub const TAB_W: i32 = 35;
    pub const TAB_H: i32 = 27;
    pub const TAB_STEP: i32 = 27;
    /// Search field, right of the tab column.
    pub const SEARCH_X: i32 = 24;
    pub const SEARCH_Y: i32 = 6;
    pub const SEARCH_W: i32 = 74;
    pub const SEARCH_H: i32 = 14;
    /// Craftable-only toggle, right of the search field.
    pub const FILTER_X: i32 = 101;
    pub const FILTER_Y: i32 = 5;
    pub const FILTER_W: i32 = 34;
    pub const FILTER_H: i32 = 16;
    /// Recipe grid origin, right of the tab column.
    pub const GRID_X: i32 = 24;
    pub const GRID_Y: i32 = 28;
    /// Page buttons on the bottom row.
    pub const PAGE_Y: i32 = 153;
    pub const PAGE_W: i32 = 23;
    pub const PAGE_H: i32 = 13;
    pub const PAGE_BACK_X: i32 = 34;
    pub const PAGE_FORWARD_X: i32 = 90;
}

/// One recipe-book category tab. The first tab of every book is
/// [`RECIPE_BOOK_ALL_TAB`]; the rest are whatever categories the recipe data
/// declares, so a datapack/mod category joins the row without a table here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecipeBookTab {
    /// Stable category id (`"all"` for the unconditional first tab).
    pub id: String,
    /// Display label — already localized by the host (or the category id
    /// humanized when no translation exists).
    pub label: String,
}

impl RecipeBookTab {
    /// The unconditional `All` tab every book starts with.
    pub fn all(lang: UiLang) -> Self {
        Self {
            id: RECIPE_BOOK_ALL_TAB.to_owned(),
            label: tr(lang, "All", "すべて").to_owned(),
        }
    }
}

/// One unlocked recipe, flattened for the book: its output icon/name, the
/// category tab it belongs to, whether the inventory can craft it right now,
/// and the ingredient grid the ghost overlay paints.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecipeBookEntry {
    /// Recipe identifier (`recipe_book_seen_recipe` / `place_recipe` payload).
    pub id: String,
    /// Output item id — the icon the cell draws.
    pub output: String,
    /// Localized output name for the cell tooltip.
    pub output_name: String,
    /// Output count, so a 2+-output recipe draws the vanilla "craftable
    /// multiples" cell.
    pub output_count: u32,
    /// Category id, `RECIPE_BOOK_ALL_TAB` for "no category data".
    pub tab: String,
    /// `RecipeBook.isCraftable(recipe)` — whether the player's inventory
    /// supplies every ingredient, as the craftable-only filter reads it.
    pub craftable: bool,
    /// Ingredient grid, row-major at the book's
    /// [`RecipeBookKind::grid_dims`]; `None` cells are empty.
    pub grid: Vec<Option<String>>,
}

impl RecipeBookEntry {
    /// Ingredient occupying `(row, col)` of `cols`-wide grid, if any.
    pub fn cell(&self, col: usize, row: usize, cols: usize) -> Option<&str> {
        self.grid
            .get(row * cols + col)
            .and_then(|cell| cell.as_deref())
    }
}

/// Live `RecipeBookComponent` state: the open/filter flags the wire owns, the
/// tabs the recipe data declares, and the current tab/search/page selection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecipeBookUiState {
    /// Which `RecipeBookType` this screen's button operates.
    pub kind: RecipeBookKind,
    /// `RecipeBookSettings.isGuiOpen` for this book.
    pub open: bool,
    /// `RecipeBookSettings.isFilteringCraftable` for this book.
    pub filtering_craftable: bool,
    /// Tabs in display order; `[0]` is always the `All` tab.
    pub tabs: Vec<RecipeBookTab>,
    /// Selected tab index, clamped into `tabs`.
    pub selected_tab: usize,
    /// Zero-based page within the filtered entry list.
    pub page: usize,
    /// Search text (matches the output name or the recipe/item id).
    pub search: String,
    /// The search field owns typing.
    pub search_focused: bool,
    /// Every unlocked recipe the host could resolve.
    pub entries: Vec<RecipeBookEntry>,
    /// `RecipeBook.highlight` — the ids that still draw the "new" badge.
    pub highlighted: BTreeSet<String>,
}

impl RecipeBookUiState {
    /// A book with only the `All` tab; `entries` arrive with the wire's
    /// unlocked set and the recipe data.
    pub fn new(kind: RecipeBookKind, lang: UiLang) -> Self {
        Self {
            kind,
            open: false,
            filtering_craftable: false,
            tabs: vec![RecipeBookTab::all(lang)],
            selected_tab: 0,
            page: 0,
            search: String::new(),
            search_focused: false,
            entries: Vec::new(),
            highlighted: BTreeSet::new(),
        }
    }

    /// Id of the selected tab.
    pub fn selected_tab_id(&self) -> &str {
        self.tabs
            .get(self.selected_tab)
            .map(|tab| tab.id.as_str())
            .unwrap_or(RECIPE_BOOK_ALL_TAB)
    }

    fn matches_search(&self, entry: &RecipeBookEntry) -> bool {
        let needle = self.search.trim();
        if needle.is_empty() {
            return true;
        }
        let needle = needle.to_lowercase();
        entry.output_name.to_lowercase().contains(&needle)
            || entry.output.to_lowercase().contains(&needle)
            || entry.id.to_lowercase().contains(&needle)
    }

    /// Entries visible under the selected tab, the craftable-only filter and
    /// the search text, in the host's (deterministic) order.
    pub fn visible(&self) -> Vec<&RecipeBookEntry> {
        let tab = self.selected_tab_id();
        let all = tab == RECIPE_BOOK_ALL_TAB;
        self.entries
            .iter()
            .filter(|entry| all || entry.tab == tab)
            .filter(|entry| !self.filtering_craftable || entry.craftable)
            .filter(|entry| self.matches_search(entry))
            .collect()
    }

    /// Pages the current filter/search produces (at least 1, so an empty book
    /// still shows `1/1`).
    pub fn page_count(&self) -> usize {
        self.visible().len().div_ceil(RECIPE_BOOK_PAGE_LEN).max(1)
    }

    /// Last valid page index for the current filter.
    pub fn last_page(&self) -> usize {
        self.page_count() - 1
    }

    /// Clamp `page` into `0..page_count()`; returns the page now shown.
    pub fn clamp_page(&mut self) -> usize {
        self.page = self.page.min(self.last_page());
        self.page
    }

    /// The recipes on the page currently shown.
    pub fn page_entries(&self) -> Vec<&RecipeBookEntry> {
        let visible = self.visible();
        let start = (self.page.min(self.last_page())) * RECIPE_BOOK_PAGE_LEN;
        visible
            .into_iter()
            .skip(start)
            .take(RECIPE_BOOK_PAGE_LEN)
            .collect()
    }

    /// Select `index`, resetting to the first page (a tab switch or a filter
    /// change never leaves the page stranded past the new last page).
    pub fn select_tab(&mut self, index: usize) {
        if index < self.tabs.len() {
            self.selected_tab = index;
            self.page = 0;
        }
    }

    /// Replace the search text and re-clamp the page.
    pub fn set_search(&mut self, text: impl Into<String>) {
        self.search = text.into();
        self.page = 0;
    }

    /// Append one character to the search text (bounded to the field width).
    pub fn push_search_char(&mut self, ch: char) {
        if self.search.chars().count() >= 32 {
            return;
        }
        self.search.push(ch);
        self.page = 0;
    }

    /// Drop the last search character.
    pub fn pop_search_char(&mut self) {
        self.search.pop();
        self.page = 0;
    }

    /// Toggle the craftable-only filter, clamped to the first page.
    pub fn toggle_filter(&mut self) {
        self.filtering_craftable = !self.filtering_craftable;
        self.page = 0;
    }

    /// Step the page by `delta`, clamped.
    pub fn step_page(&mut self, delta: i32) {
        let last = self.last_page() as i32;
        self.page = (self.page as i32 + delta).clamp(0, last) as usize;
    }
}

/// Typed interaction emitted by workstation-specific controls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkstationAction {
    RenameItem(String),
    SetBeacon {
        primary: Option<i32>,
        secondary: Option<i32>,
    },
    SelectTrade(i32),
    ClickButton(i32),
    /// The book toggle or the craftable-only button changed the book's
    /// open/filter state — `recipe_book_change_settings`.
    RecipeBookSettings {
        book_type: i32,
        open: bool,
        filtering: bool,
    },
    /// A highlighted recipe was opened, so its "new" badge is spent —
    /// `recipe_book_seen_recipe`.
    SeenRecipe(String),
    /// A recipe cell was activated — `place_recipe` for `window_id`
    /// (`make_all` is the shift-click fill-all flag).
    PlaceRecipe {
        window_id: u8,
        recipe: String,
        make_all: bool,
    },
    ToggleCrafterSlot {
        slot: i32,
        disabled: bool,
    },
}

/// One visible merchant trade row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MerchantOfferView {
    pub input1: String,
    pub input2: Option<String>,
    pub output: String,
    pub original_cost: u32,
    pub effective_cost: u32,
    pub uses: u32,
    pub max_uses: u32,
    pub out_of_stock: bool,
}

/// Deterministic container screen state and click controller.
#[derive(Clone, Debug)]
pub struct ContainerScreenState {
    schema: &'static MenuScreenSchema,
    /// Owned runtime schema for a modded `MenuType`; `None` for a vanilla
    /// registry row. When present it is the authority for the panel size, the
    /// slot table and the `DataSlot` bar table, while `schema` keeps its
    /// `&'static` identity for the vanilla-only branches.
    dynamic: Option<DynamicMenuSchema>,
    pub window_id: u8,
    pub state_id: i32,
    pub title: String,
    pub slots: Vec<UiItemStack>,
    pub cursor: Option<UiItemStack>,
    pub properties: BTreeMap<i16, i16>,
    pub drag_mode: Option<DragState>,
    pub hovered_slot: Option<usize>,
    /// GUI-unit pointer (`fot` mouse coordinates) the host last observed —
    /// the anchor `DefaultTooltipPositioner` positions against. `None` until
    /// the host reports one, in which case no tooltip is claimed.
    pub pointer: Option<(i32, i32)>,
    /// Remaining item-cooldown share per namespaced registry id — the same
    /// authoritative map the HUD hotbar wipes from (`hud.item_cooldowns`).
    pub item_cooldowns: BTreeMap<String, f32>,
    /// Polymorph-style crafting-conflict switcher. The host refills it
    /// with [`ConflictWidget::set_candidates`] whenever the station's
    /// inputs change; with fewer than two candidates it draws and
    /// accepts nothing, so a conflict-free screen is pixel-identical.
    pub conflict: ConflictWidget,
    pub rename_text: String,
    pub rename_focused: bool,
    pub beacon_primary: Option<i32>,
    pub beacon_secondary: Option<i32>,
    pub merchant_offers: Vec<MerchantOfferView>,
    pub merchant_scroll_offset: usize,
    pub selected_trade_index: Option<usize>,
    pub selected_enchant_tier: Option<usize>,
    pub loom_patterns: Vec<String>,
    pub loom_scroll_row: usize,
    pub selected_loom_pattern: Option<usize>,
    pub stonecutter_recipes: Vec<String>,
    pub stonecutter_scroll_row: usize,
    pub selected_stonecutter_recipe: Option<usize>,
    /// Player XP level used for enchanting affordability. `None` means the
    /// host has not synchronized it yet; explicit values are enforced.
    pub player_experience_level: Option<i32>,
    /// Language used by workstation-local prompt strings.
    pub ui_language: UiLang,
    /// The lectern's `BookViewScreen.BookAccess` — empty unless a readable
    /// book sits in the synced slot. Menu 17 only.
    pub book: BookView,
    /// `Player.getActiveEffects()` rows the inventory screen's effect column
    /// stacks beside the panel (`EffectRenderingInventoryScreen`). Empty on
    /// every other screen.
    pub active_effects: Vec<LiveStatusEffect>,
    /// World tick rate the effect column's duration rows divide by
    /// (`TickRateManager.tickrate()`, protocol default `20.0`).
    pub effect_tick_rate: f32,
    /// Active server-issued ghost recipe identifier from `place_ghost_recipe`
    /// for this container window, cleared when the container closes or a new
    /// window opens.
    pub ghost_recipe: Option<String>,
    /// The live `RecipeBookComponent` state the host syncs from the session's
    /// wire-owned book (`None` for a screen with no book).
    recipe_book: Option<RecipeBookUiState>,
    /// Extra actions one press produced (a highlighted recipe emits
    /// `SeenRecipe` *and* `PlaceRecipe`); drained by the host.
    pending_actions: Vec<WorkstationAction>,
    /// `(timestamp, slot, button)` of the previous real-slot press —
    /// vanilla's `lastClickTime/Slot/Button` tracking that resolves a
    /// second press within 300 ms into a double-click.
    last_slot_click: Option<(Instant, i16, i8)>,
    /// `Player.hasInfiniteMaterials()` — `true` only in creative.
    ///
    /// `doClick`'s `CLONE` arm and `isValidQuickcraftType(2)` both gate on it
    /// (`cpu.java` CLONE guard / `AbstractContainerMenu.isValidQuickcraftType`),
    /// so no clone click and no clone quick-craft is emitted until the host
    /// reports the session's game mode through
    /// [`Self::set_infinite_materials`]. A survival middle press is the
    /// pick-block path, which never touches the container.
    pub has_infinite_materials: bool,
    lapis_slot_synced: bool,
    beacon_payment_slot_synced: bool,
    beacon_close_requested: bool,
}

impl ContainerScreenState {
    pub fn new(
        schema: &'static MenuScreenSchema,
        window_id: u8,
        state_id: i32,
        title: impl Into<String>,
    ) -> Self {
        Self {
            schema,
            dynamic: None,
            window_id,
            state_id,
            title: title.into(),
            slots: vec![UiItemStack::empty(); schema.slot_count.max(0) as usize],
            cursor: None,
            properties: BTreeMap::new(),
            drag_mode: None,
            hovered_slot: None,
            pointer: None,
            item_cooldowns: BTreeMap::new(),
            conflict: ConflictWidget::new(),
            rename_text: String::new(),
            rename_focused: false,
            beacon_primary: None,
            beacon_secondary: None,
            merchant_offers: Vec::new(),
            merchant_scroll_offset: 0,
            selected_trade_index: None,
            selected_enchant_tier: None,
            // `LoomMenu.getSelectablePatterns` is the server's tag-filtered
            // list for the banner in slot 0 — empty until the host syncs it,
            // exactly as the vanilla menu is until a banner is present.
            loom_patterns: Vec::new(),
            loom_scroll_row: 0,
            selected_loom_pattern: None,
            stonecutter_recipes: Vec::new(),
            stonecutter_scroll_row: 0,
            selected_stonecutter_recipe: None,
            player_experience_level: None,
            ui_language: UiLang::En,
            book: BookView::new(),
            active_effects: Vec::new(),
            effect_tick_rate: 20.0,
            ghost_recipe: None,
            recipe_book: None,
            pending_actions: Vec::new(),
            last_slot_click: None,
            has_infinite_materials: false,
            lapis_slot_synced: false,
            beacon_payment_slot_synced: false,
            beacon_close_requested: false,
        }
    }

    pub fn schema(&self) -> &'static MenuScreenSchema {
        self.schema
    }

    /// Report `Player.hasInfiniteMaterials()` (creative game mode) for the
    /// session that owns this screen. The host re-syncs it whenever the game
    /// mode changes; `false` is the survival default.
    pub fn set_infinite_materials(&mut self, infinite: bool) {
        self.has_infinite_materials = infinite;
    }

    /// `RecipeBookType` this screen's book toggle operates (`Some` only for the
    /// vanilla screens that own a `RecipeBookComponent`).
    pub fn recipe_book_kind(&self) -> Option<RecipeBookKind> {
        match &self.dynamic {
            Some(_) => None,
            None => self.schema.recipe_book,
        }
    }

    /// `true` while the book panel is open — the flag that shifts the
    /// container panel and paints the book.
    pub fn recipe_book_open(&self) -> bool {
        self.recipe_book.as_ref().is_some_and(|book| book.open)
    }

    /// The live book state, once the host synced one.
    pub fn recipe_book(&self) -> Option<&RecipeBookUiState> {
        self.recipe_book.as_ref()
    }

    /// [`Self::recipe_book`] for the click/toggle paths.
    pub fn recipe_book_mut(&mut self) -> Option<&mut RecipeBookUiState> {
        self.recipe_book.as_mut()
    }

    /// `true` while the book's search field owns typing.
    pub fn recipe_book_search_focused(&self) -> bool {
        self.recipe_book
            .as_ref()
            .is_some_and(|book| book.search_focused)
    }

    /// Replace the host-synced book snapshot (open/filter flags, tabs,
    /// unlocked entries, highlights).
    ///
    /// Tab, page, search text and focus are *this* screen's selection state, so
    /// they survive a re-sync of the same book; the page is re-clamped against
    /// the new entry list so a shrunken unlocked set never strands it.
    pub fn set_recipe_book(&mut self, mut snapshot: RecipeBookUiState) {
        if let Some(existing) = self.recipe_book.as_ref().filter(|b| b.kind == snapshot.kind) {
            snapshot.selected_tab = existing.selected_tab.min(snapshot.tabs.len().saturating_sub(1));
            snapshot.page = existing.page;
            snapshot.search.clone_from(&existing.search);
            snapshot.search_focused = existing.search_focused;
        }
        snapshot.clamp_page();
        self.recipe_book = Some(snapshot);
    }

    /// Queue actions a single click produces beyond its primary one — the
    /// `SeenRecipe` + `PlaceRecipe` pair a highlighted recipe emits.
    fn push_pending_action(&mut self, action: WorkstationAction) {
        if self.pending_actions.len() < 8 {
            self.pending_actions.push(action);
        }
    }

    /// Drain the actions queued by the last click, oldest first.
    pub fn take_pending_actions(&mut self) -> Vec<WorkstationAction> {
        std::mem::take(&mut self.pending_actions)
    }

    /// Panel-local rect of the vanilla book toggle (`RecipeBookButton` is
    /// 20×18 at the screen class's own offset), in GUI units.
    pub fn recipe_book_button_rect(&self, viewport_w: f32, viewport_h: f32) -> Option<UiRect> {
        let kind = self.recipe_book_kind()?;
        let panel = self.panel_rect(viewport_w, viewport_h);
        let (x, y) = kind.button_offset(self.screen_kind());
        Some(content_rect(
            panel,
            x,
            y,
            RECIPE_BOOK_BUTTON_W,
            RECIPE_BOOK_BUTTON_H,
        ))
    }

    /// Rect of the open book panel: 147×166, docked one pixel left of the
    /// container panel (`panel.x - 147 - 1`). `None` while the book is closed
    /// or this screen has no book.
    pub fn recipe_book_panel_rect(&self, viewport_w: f32, viewport_h: f32) -> Option<UiRect> {
        self.recipe_book_kind()?;
        if !self.recipe_book_open() {
            return None;
        }
        let panel = self.panel_rect(viewport_w, viewport_h);
        let x = (panel.x - RECIPE_BOOK_PANEL_W - RECIPE_BOOK_PANEL_GAP).max(0);
        Some(UiRect::new(
            x,
            panel.y,
            RECIPE_BOOK_PANEL_W as u32,
            RECIPE_BOOK_PANEL_H as u32,
        ))
    }

    /// `(first input slot, columns, rows)` of this screen's recipe-book grid —
    /// the cells the ghost overlay fills and the cells `place_recipe` targets.
    pub fn recipe_book_grid(&self) -> Option<(i16, usize, usize)> {
        let kind = self.recipe_book_kind()?;
        let (cols, rows) = kind.grid_dims(self.screen_kind());
        let first = if cols == 1 && rows == 1 { 0 } else { 1 };
        Some((first, cols, rows))
    }

    /// Recipe ids with their target slot for the active ghost recipe, clipped
    /// to this screen's grid. Empty when no ghost recipe applies.
    pub fn ghost_recipe_cells(&self) -> BTreeMap<i16, String> {
        let mut cells = BTreeMap::new();
        let Some(ghost) = self.ghost_recipe.as_deref() else {
            return cells;
        };
        let Some(book) = &self.recipe_book else {
            return cells;
        };
        let Some((first, cols, rows)) = self.recipe_book_grid() else {
            return cells;
        };
        let Some(entry) = book.entries.iter().find(|entry| entry.id == ghost) else {
            return cells;
        };
        for row in 0..rows {
            for col in 0..cols {
                if let Some(item) = entry.cell(col, row, cols) {
                    cells.insert(first + (row * cols + col) as i16, item.to_owned());
                }
            }
        }
        cells
    }

    fn recipe_book_tab_rect(&self, book: UiRect, index: usize) -> UiRect {
        // `RecipeBookTabButton` paints the selected tab 2 px further left.
        let selected = self
            .recipe_book
            .as_ref()
            .is_some_and(|state| state.selected_tab == index);
        let x = if selected {
            book_layout::TAB_X_SELECTED
        } else {
            book_layout::TAB_X
        };
        content_rect(
            book,
            x,
            book_layout::TAB_Y0 + index as i32 * book_layout::TAB_STEP,
            book_layout::TAB_W,
            book_layout::TAB_H,
        )
    }

    fn recipe_book_search_rect(&self, book: UiRect) -> UiRect {
        content_rect(
            book,
            book_layout::SEARCH_X,
            book_layout::SEARCH_Y,
            book_layout::SEARCH_W,
            book_layout::SEARCH_H,
        )
    }

    fn recipe_book_filter_rect(&self, book: UiRect) -> UiRect {
        content_rect(
            book,
            book_layout::FILTER_X,
            book_layout::FILTER_Y,
            book_layout::FILTER_W,
            book_layout::FILTER_H,
        )
    }

    /// Cell rect of the `index`-th recipe on the current page.
    fn recipe_book_cell_rect(&self, book: UiRect, index: usize) -> UiRect {
        let col = (index % RECIPE_BOOK_COLS) as i32;
        let row = (index / RECIPE_BOOK_COLS) as i32;
        content_rect(
            book,
            book_layout::GRID_X + col * RECIPE_BOOK_CELL,
            book_layout::GRID_Y + row * RECIPE_BOOK_CELL,
            RECIPE_BOOK_CELL,
            RECIPE_BOOK_CELL,
        )
    }

    fn recipe_book_page_rect(&self, book: UiRect, forward: bool) -> UiRect {
        content_rect(
            book,
            if forward {
                book_layout::PAGE_FORWARD_X
            } else {
                book_layout::PAGE_BACK_X
            },
            book_layout::PAGE_Y,
            book_layout::PAGE_W,
            book_layout::PAGE_H,
        )
    }

    /// The book's widgets as layout buttons so a widget click is never routed
    /// to a slot underneath (the same contract `dynamic_buttons` keeps).
    fn recipe_book_buttons(&self, viewport_w: f32, viewport_h: f32) -> Vec<UiButtonRect> {
        let mut buttons = Vec::new();
        if let Some(rect) = self.recipe_book_button_rect(viewport_w, viewport_h) {
            buttons.push(UiButtonRect {
                id: BOOK_BUTTON_ID_TOGGLE,
                rect,
                label: "recipe-book",
            });
        }
        let (Some(panel), Some(book)) = (
            self.recipe_book_panel_rect(viewport_w, viewport_h),
            self.recipe_book.as_ref(),
        ) else {
            return buttons;
        };
        buttons.push(UiButtonRect {
            id: BOOK_BUTTON_ID_SEARCH,
            rect: self.recipe_book_search_rect(panel),
            label: "search",
        });
        buttons.push(UiButtonRect {
            id: BOOK_BUTTON_ID_FILTER,
            rect: self.recipe_book_filter_rect(panel),
            label: "craftable",
        });
        for index in 0..book.tabs.len() {
            buttons.push(UiButtonRect {
                id: BOOK_BUTTON_ID_TAB_BASE + index as i32,
                rect: self.recipe_book_tab_rect(panel, index),
                label: "tab",
            });
        }
        for index in 0..book.page_entries().len() {
            buttons.push(UiButtonRect {
                id: BOOK_BUTTON_ID_CELL_BASE + index as i32,
                rect: self.recipe_book_cell_rect(panel, index),
                label: "recipe",
            });
        }
        if book.page_count() > 1 {
            for (forward, id) in [
                (false, BOOK_BUTTON_ID_PAGE_BACK),
                (true, BOOK_BUTTON_ID_PAGE_FORWARD),
            ] {
                buttons.push(UiButtonRect {
                    id,
                    rect: self.recipe_book_page_rect(panel, forward),
                    label: "page",
                });
            }
        }
        buttons
    }

    /// Route one pointer press over the book. `None` means "no packet": tab,
    /// page and search-focus changes are screen-local, and the caller's
    /// `station_control_hit` guard already swallows them.
    fn click_recipe_book(
        &mut self,
        x: i32,
        y: i32,
        viewport_w: f32,
        viewport_h: f32,
        button: i8,
        shift: bool,
    ) -> Option<WorkstationAction> {
        let kind = self.recipe_book_kind()?;
        if button != 0 && button != 1 {
            return None;
        }
        if self
            .recipe_book_button_rect(viewport_w, viewport_h)
            .is_some_and(|rect| rect.contains(x, y))
        {
            if self.recipe_book.is_none() {
                // Before the first host sync the book is vanilla's own default
                // (closed, unfiltered); the packet this click sends carries the
                // new flags either way.
                self.recipe_book = Some(RecipeBookUiState::new(kind, self.ui_language));
            }
            let book = self.recipe_book.as_mut()?;
            book.open = !book.open;
            let (open, filtering) = (book.open, book.filtering_craftable);
            return Some(WorkstationAction::RecipeBookSettings {
                book_type: kind.wire_id(),
                open,
                filtering,
            });
        }
        let panel = self.recipe_book_panel_rect(viewport_w, viewport_h)?;
        // Every hit test resolves through `&self` rect helpers first, so the
        // mutable borrow of the book below is the only one live.
        let search = self.recipe_book_search_rect(panel);
        let filter = self.recipe_book_filter_rect(panel);
        let tab_hit = {
            let tabs = self.recipe_book.as_ref()?.tabs.len();
            (0..tabs).find(|index| self.recipe_book_tab_rect(panel, *index).contains(x, y))
        };
        // The tab column is docked *left* of the panel, so it hits the book too.
        if tab_hit.is_none() && !panel.contains(x, y) {
            return None;
        }
        let page_hit = {
            if self.recipe_book.as_ref()?.page_count() > 1 {
                [false, true]
                    .into_iter()
                    .find(|forward| self.recipe_book_page_rect(panel, *forward).contains(x, y))
            } else {
                None
            }
        };
        let cell_hit = {
            let cells = self.recipe_book.as_ref()?.page_entries().len();
            (0..cells).find(|index| self.recipe_book_cell_rect(panel, *index).contains(x, y))
        };
        let cell_entry = cell_hit.and_then(|index| {
            self.recipe_book
                .as_ref()?
                .page_entries()
                .get(index)
                .map(|entry| (*entry).clone())
        });
        let book = self.recipe_book.as_mut()?;
        if search.contains(x, y) {
            book.search_focused = true;
            return None;
        }
        book.search_focused = false;
        if filter.contains(x, y) {
            book.toggle_filter();
            return Some(WorkstationAction::RecipeBookSettings {
                book_type: kind.wire_id(),
                open: book.open,
                filtering: book.filtering_craftable,
            });
        }
        if let Some(index) = tab_hit {
            book.select_tab(index);
            return None;
        }
        if let Some(forward) = page_hit {
            book.step_page(if forward { 1 } else { -1 });
            return None;
        }
        let entry = cell_entry?;
        // `RecipeBookComponent.clicked` marks the recipe seen before it asks the
        // server to place it: two serverbound packets per click on a "new"
        // recipe.
        let seen = book.highlighted.remove(&entry.id);
        if seen {
            self.push_pending_action(WorkstationAction::SeenRecipe(entry.id.clone()));
        }
        Some(WorkstationAction::PlaceRecipe {
            window_id: self.window_id,
            recipe: entry.id,
            make_all: shift,
        })
    }

    /// The recipe cell under the GUI-unit point `(x, y)` — the cell the
    /// `RecipeBookComponent` tooltip describes.
    pub fn recipe_book_entry_at(
        &self,
        x: i32,
        y: i32,
        viewport_w: f32,
        viewport_h: f32,
    ) -> Option<&RecipeBookEntry> {
        let book_panel = self.recipe_book_panel_rect(viewport_w, viewport_h)?;
        if !book_panel.contains(x, y) {
            return None;
        }
        let book = self.recipe_book.as_ref()?;
        let page = book.page_entries();
        let index = (0..page.len()).find(|index| {
            self.recipe_book_cell_rect(book_panel, *index).contains(x, y)
        })?;
        page.get(index).copied()
    }

    /// [`Self::recipe_book_entry_at`] at the screen's synced pointer.
    pub fn recipe_book_entry_at_pointer(
        &self,
        viewport_w: f32,
        viewport_h: f32,
    ) -> Option<&RecipeBookEntry> {
        let (x, y) = self.pointer?;
        self.recipe_book_entry_at(x, y, viewport_w, viewport_h)
    }

    /// Open a runtime (modded) menu from its owned schema.
    ///
    /// `window_id` is the `ClientboundOpenScreenPacket` container id; the wire
    /// decoder rejects an out-of-range id before this point, so the clamp only
    /// covers direct callers that hand over a raw `i32`.
    pub fn from_dynamic_schema(schema: DynamicMenuSchema, window_id: i32, title: &str) -> Self {
        let mut state = Self::new(
            &DYNAMIC_MENU_SHELL,
            window_id.clamp(0, i32::from(u8::MAX)) as u8,
            0,
            title,
        );
        state.slots = vec![UiItemStack::empty(); schema.slot_count().max(0) as usize];
        state.dynamic = Some(schema);
        state
    }

    /// The owned runtime schema this screen was opened from — `None` for a
    /// vanilla registry row.
    pub fn dynamic_schema(&self) -> Option<&DynamicMenuSchema> {
        self.dynamic.as_ref()
    }

    /// `ResourceLocation` of the mod `MenuType` behind this screen.
    pub fn menu_resource_id(&self) -> Option<&str> {
        self.dynamic.as_ref().map(|dynamic| dynamic.menu_id.as_str())
    }

    /// `true` when an arriving window open targets this screen and the
    /// already-open schema is the same vanilla registry row. A modded screen
    /// is identified by its `MenuType` id instead ([`Self::matches_dynamic_open`]),
    /// never by the shared static shell pointer.
    pub fn matches_open(&self, schema: &'static MenuScreenSchema, window_id: u8) -> bool {
        self.window_id == window_id && self.dynamic.is_none() && std::ptr::eq(self.schema, schema)
    }

    /// `true` when an arriving `DynamicMenuOpen` for `menu_id` targets this
    /// screen, so the host keeps the live mirror instead of rebuilding it.
    pub fn matches_dynamic_open(&self, menu_id: &str, window_id: u8) -> bool {
        self.window_id == window_id
            && self
                .dynamic
                .as_ref()
                .is_some_and(|dynamic| dynamic.menu_id == menu_id)
    }

    /// Screen class this menu opens as. A runtime menu is always an
    /// `AbstractContainerScreen` subclass: `BookView`/`Inventory` are vanilla
    /// screen classes no `MenuType` registration can select.
    fn screen_kind(&self) -> MenuScreenKind {
        match self.dynamic {
            Some(_) => MenuScreenKind::Container,
            None => self.schema.screen,
        }
    }

    fn panel_size(&self) -> (f32, f32) {
        match &self.dynamic {
            Some(dynamic) => (dynamic.panel_w, dynamic.panel_h),
            None => (self.schema.panel_w, self.schema.panel_h),
        }
    }

    fn has_player_inventory(&self) -> bool {
        match &self.dynamic {
            Some(dynamic) => dynamic.has_player_inventory,
            None => self.schema.has_player_inventory,
        }
    }

    fn inventory_start(&self) -> i16 {
        match &self.dynamic {
            Some(dynamic) => dynamic.inventory_start,
            None => self.schema.inventory_start,
        }
    }

    fn inventory_origin(&self) -> (i16, i16) {
        match &self.dynamic {
            Some(dynamic) => (dynamic.inventory_origin_x, dynamic.inventory_origin_y),
            None => (self.schema.inventory_origin_x, self.schema.inventory_origin_y),
        }
    }

    /// The menu slot table — the vanilla row's static table or the runtime
    /// schema's owned one.
    fn slot_defs(&self) -> &[SlotDef] {
        match &self.dynamic {
            Some(dynamic) => &dynamic.slots,
            None => self.schema.container_slots,
        }
    }

    /// The `DataSlot` bar table projected into the shared painter's row type.
    fn bar_defs(&self) -> Cow<'_, [PropertyBarDef]> {
        match &self.dynamic {
            Some(dynamic) => Cow::Owned(
                dynamic
                    .bars
                    .iter()
                    .map(|bar| bar.as_property_bar())
                    .collect(),
            ),
            None => Cow::Borrowed(self.schema.property_bars),
        }
    }

    /// Menu buttons. Runtime menus carry no `MenuButtonDef` table yet (their
    /// `Button` widgets arrive as bridge draw ops); vanilla rows keep theirs.
    fn button_defs(&self) -> &'static [MenuButtonDef] {
        match self.dynamic {
            Some(_) => NO_BUTTONS,
            None => self.schema.buttons,
        }
    }

    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    pub fn slot(&self, index: usize) -> Option<&UiItemStack> {
        self.slots.get(index)
    }

    pub fn set_slot(&mut self, index: usize, stack: UiItemStack) {
        if self.schema.menu_id == 13 && index == 1 {
            self.lapis_slot_synced = true;
        }
        if self.schema.menu_id == 9 && index == 0 {
            self.beacon_payment_slot_synced = true;
        }
        if let Some(slot) = self.slots.get_mut(index) {
            *slot = stack;
        }
    }

    pub fn set_cursor(&mut self, cursor: Option<UiItemStack>) {
        self.cursor = cursor.filter(|s| !s.is_empty());
    }

    pub fn set_property(&mut self, property: i16, value: i16) {
        self.properties.insert(property, value);
        if self.schema.menu_id == 9 {
            // Beacon menu properties mirror the synchronized active effects:
            // property 1 is primary and property 2 secondary; negative values
            // mean no selection. Keeping the local selection initialized from
            // them prevents an already-active beacon from appearing blank.
            if property == 1 {
                self.beacon_primary = (value >= 0).then_some(i32::from(value));
            } else if property == 2 {
                self.beacon_secondary = (value >= 0).then_some(i32::from(value));
            }
        }
    }

    pub fn set_ui_language(&mut self, lang: UiLang) {
        self.ui_language = lang;
    }

    /// Install the lectern's decoded book pages (`WrittenBookContent` /
    /// `WritableBookContent`, in page order). `LecternMenu`'s page property
    /// then selects the visible one through [`Self::book_page`].
    pub fn set_book_pages(&mut self, pages: Vec<String>) {
        self.book.set_pages(pages);
    }

    /// The visible page: `LecternMenu.DATA_PAGE` clamped by
    /// `BookViewScreen.setPage`.
    pub fn book_page(&self) -> usize {
        self.book
            .page(self.property(crate::book_view::BOOK_PAGE_PROPERTY) as i32)
    }

    /// Replace the `getActiveEffects()` rows the inventory effect column
    /// paints — every active instance, not the `shouldShowIcon`-filtered HUD
    /// rows — together with the world tick rate their `MM:SS` rows divide by
    /// (`tickRateManager().tickrate()`).
    pub fn set_active_effects(&mut self, effects: &[LiveStatusEffect], tick_rate: f32) {
        self.active_effects.clear();
        self.active_effects.extend_from_slice(effects);
        self.effect_tick_rate = tick_rate;
    }

    pub fn set_player_experience_level(&mut self, level: Option<i32>) {
        self.player_experience_level = level.map(|level| level.max(0));
    }

    pub fn property(&self, property: i16) -> i16 {
        self.properties.get(&property).copied().unwrap_or(0)
    }

    pub fn is_crafter_slot_disabled(&self, slot: usize) -> bool {
        self.schema.menu_id == 7 && slot < 9 && self.property(slot as i16) != 0
    }

    pub fn toggle_crafter_slot(&mut self, slot: usize) -> Option<WorkstationAction> {
        if self.schema.menu_id != 7
            || slot >= 9
            || self.cursor.as_ref().is_some_and(|stack| !stack.is_empty())
            || !self.slots.get(slot)?.is_empty()
        {
            return None;
        }
        let disabled = !self.is_crafter_slot_disabled(slot);
        self.set_property(slot as i16, i16::from(disabled));
        Some(WorkstationAction::ToggleCrafterSlot {
            slot: slot as i32,
            disabled,
        })
    }

    /// Clamp a paged selector's scroll row after a `rows` wheel delta.
    ///
    /// The grid's own geometry owns both numbers: it pages `cols` entries per
    /// row and shows `rows` rows, so the last reachable row is
    /// `len.div_ceil(cols) - rows` — the same window
    /// [`RecipeGrid::buttons`] and [`RecipeGrid::index_at`] address.
    fn scroll_paged_row(grid: RecipeGrid, row: usize, rows: i32, len: usize) -> usize {
        let max_row = len.div_ceil(grid.cols).saturating_sub(grid.rows);
        (row as i64 + i64::from(rows)).clamp(0, max_row as i64) as usize
    }

    /// Keep a selection only while it still addresses an entry.
    fn clamped_selection(selected: Option<usize>, len: usize) -> Option<usize> {
        selected.filter(|&index| index < len)
    }

    pub fn set_loom_patterns(&mut self, patterns: Vec<String>) {
        if self.schema.menu_id != 18 {
            return;
        }
        self.loom_patterns = patterns;
        let len = self.loom_patterns.len();
        self.loom_scroll_row = Self::scroll_paged_row(RecipeGrid::LOOM, self.loom_scroll_row, 0, len);
        self.selected_loom_pattern = Self::clamped_selection(self.selected_loom_pattern, len);
    }

    pub fn scroll_loom(&mut self, rows: i32) {
        if self.schema.menu_id != 18 {
            return;
        }
        let len = self.loom_patterns.len();
        self.loom_scroll_row = Self::scroll_paged_row(RecipeGrid::LOOM, self.loom_scroll_row, rows, len);
    }

    /// Wheel-scroll the loom pattern grid by whole rows, clamped to the
    /// valid row window. Positive deltas move downward (mouse-wheel down).
    pub fn scroll_loom_grid(&mut self, delta: i32) {
        self.scroll_loom(delta);
    }

    pub fn set_stonecutter_recipes(&mut self, recipes: Vec<String>) {
        if self.schema.menu_id != 24 {
            return;
        }
        self.stonecutter_recipes = recipes;
        let len = self.stonecutter_recipes.len();
        self.stonecutter_scroll_row =
            Self::scroll_paged_row(RecipeGrid::STONECUTTER, self.stonecutter_scroll_row, 0, len);
        self.selected_stonecutter_recipe =
            Self::clamped_selection(self.selected_stonecutter_recipe, len);
    }

    pub fn scroll_stonecutter(&mut self, rows: i32) {
        if self.schema.menu_id != 24 {
            return;
        }
        let len = self.stonecutter_recipes.len();
        self.stonecutter_scroll_row =
            Self::scroll_paged_row(RecipeGrid::STONECUTTER, self.stonecutter_scroll_row, rows, len);
    }

    /// Wheel-scroll the stonecutter recipe grid by whole rows, clamped to
    /// the valid row window.
    pub fn scroll_stonecutter_grid(&mut self, delta: i32) {
        self.scroll_stonecutter(delta);
    }

    pub fn hover(&mut self, slot: Option<usize>) {
        self.hovered_slot = slot.filter(|&s| s < self.slots.len());
    }

    /// Record the GUI-unit pointer the host painted this frame from. The
    /// tooltip position is a function of it and nothing else, so a host that
    /// maps the pointer with [`GuiSpace::to_logical_point`] and calls this
    /// cannot disagree with the hover test that consumed the same point.
    pub fn set_pointer(&mut self, x: i32, y: i32) {
        self.pointer = Some((x, y));
    }

    /// Adopt the item-cooldown fractions the HUD hotbar wipes from. Same
    /// source, same keys, so both painters wipe identically.
    pub fn set_item_cooldowns(&mut self, cooldowns: &BTreeMap<String, f32>) {
        if self.item_cooldowns != *cooldowns {
            self.item_cooldowns.clone_from(cooldowns);
        }
    }

    pub fn set_rename_text(&mut self, text: impl Into<String>) -> Option<WorkstationAction> {
        if self.schema.menu_id != 8 {
            return None;
        }
        self.rename_text = text.into();
        Some(WorkstationAction::RenameItem(self.rename_text.clone()))
    }

    pub fn handle_rename_char(&mut self, ch: char) -> Option<WorkstationAction> {
        if self.schema.menu_id != 8 || !self.rename_focused || ch.is_control() {
            return None;
        }
        self.rename_text.push(ch);
        Some(WorkstationAction::RenameItem(self.rename_text.clone()))
    }

    pub fn handle_rename_backspace(&mut self) -> Option<WorkstationAction> {
        if self.schema.menu_id != 8 || !self.rename_focused {
            return None;
        }
        self.rename_text.pop();
        Some(WorkstationAction::RenameItem(self.rename_text.clone()))
    }

    /// `AnvilScreen.subInit`'s `EditBox` in GUI space — the anvil rename
    /// field's click and text origin.
    ///
    /// Vanilla gives the box `setBordered(false)` and blits the frame
    /// separately, so the widget rect is [`vm::ANVIL_TEXT_FIELD_EDIT`]
    /// (`i + 62, j + 24, 103, 12`) while the sprite it sits in is
    /// [`vm::ANVIL_TEXT_FIELD_SPRITE`] (`i + 59, j + 20, 110, 16`).
    pub fn rename_input_rect(&self, viewport_w: f32, viewport_h: f32) -> Option<UiRect> {
        (self.schema.menu_id == 8).then(|| {
            let p = self.panel_rect(viewport_w, viewport_h);
            let (x, y, w, h) = vm::ANVIL_TEXT_FIELD_EDIT;
            UiRect::new(p.x + x, p.y + y, w as u32, h as u32)
        })
    }

    pub fn set_merchant_offers(&mut self, offers: Vec<MerchantOfferView>) {
        self.merchant_offers = offers;
        self.merchant_scroll_offset = self
            .merchant_scroll_offset
            .min(self.merchant_offers.len().saturating_sub(7));
        self.selected_trade_index = Self::clamped_selection(self.selected_trade_index, self.merchant_offers.len());
    }

    pub fn select_merchant_trade(&mut self, index: usize) -> Option<WorkstationAction> {
        if self.schema.menu_id != 19 || index >= self.merchant_offers.len() {
            return None;
        }
        self.selected_trade_index = Some(index);
        Some(WorkstationAction::SelectTrade(index as i32))
    }

    pub fn scroll_merchant(&mut self, rows: i32) {
        if self.schema.menu_id != 19 {
            return;
        }
        let max_offset = self.merchant_offers.len().saturating_sub(7);
        self.merchant_scroll_offset = (self.merchant_scroll_offset as i64 + i64::from(rows))
            .clamp(0, max_offset as i64) as usize;
    }

    fn lapis_count(&self) -> u8 {
        self.slots
            .get(1)
            .filter(|stack| {
                !stack.is_empty()
                    && (stack.namespaced_id == "minecraft:lapis_lazuli" || stack.item_id == 807)
            })
            .map(|stack| stack.count)
            .unwrap_or(0)
    }

    /// One shared enchanting-row affordability predicate used by both draw
    /// and click input: a positive cost, enough lapis for the row, and (when
    /// synchronized) enough player XP levels. A completely unsynchronized
    /// legacy state does not treat missing data as proof of zero lapis/XP;
    /// explicitly synchronized empty slots and levels are enforced strictly.
    pub fn enchanting_row_enabled(&self, row: usize) -> bool {
        if self.schema.menu_id != 13 || row >= 3 {
            return false;
        }
        let cost = i32::from(self.property(row as i16));
        if cost <= 0 {
            return false;
        }
        let lapis_ok = !self.lapis_slot_synced || self.lapis_count() as usize > row;
        let xp_ok = self
            .player_experience_level
            .is_none_or(|level| level >= cost);
        lapis_ok && xp_ok
    }

    /// `true` when the beacon payment slot carries a Vanilla payment item
    /// (iron/gold ingot, emerald, diamond, or netherite ingot).
    pub fn beacon_payment_valid(&self) -> bool {
        self.slots.first().is_some_and(|stack| {
            !stack.is_empty()
                && (matches!(
                    stack.namespaced_id.as_str(),
                    "minecraft:iron_ingot"
                        | "minecraft:gold_ingot"
                        | "minecraft:emerald"
                        | "minecraft:diamond"
                        | "minecraft:netherite_ingot"
                ) || matches!(stack.item_id, 805 | 806 | 811 | 815 | 816))
        })
    }

    /// Beacon confirm is enabled only with both a valid payment item and a
    /// selected primary effect.
    pub fn beacon_confirm_enabled(&self) -> bool {
        // Legacy tests/hosts constructed beacon screens before payment-slot
        // synchronization existed. Do not mistake that absent state for an
        // explicitly synchronized empty slot; once `set_slot(0, ...)` has
        // arrived (even with an empty stack), payment validity is strict.
        let payment_ok = self.beacon_payment_valid() || !self.beacon_payment_slot_synced;
        self.schema.menu_id == 9 && payment_ok && self.beacon_primary.is_some()
    }

    /// Whether Cancel asked the host to close this screen. `click_at` also
    /// returns the backward-compatible `ClickButton(-9)` sentinel because
    /// adding a new enum variant would break existing exhaustive hosts.
    pub fn take_beacon_close_request(&mut self) -> bool {
        std::mem::take(&mut self.beacon_close_requested)
    }

    /// Route a workstation click in the GUI-unit space produced by [`Self::layout`].
    pub fn click_at(
        &mut self,
        x: i32,
        y: i32,
        viewport_w: f32,
        viewport_h: f32,
    ) -> Option<WorkstationAction> {
        self.click_at_with_button(x, y, viewport_w, viewport_h, 0)
    }

    /// [`Self::click_at_with_button`] with the modifier state the recipe-book
    /// `place_recipe` request needs: `shift` is vanilla's shift-click
    /// "fill every craftable slot" flag (`make_all`).
    pub fn click_at_with_button_mods(
        &mut self,
        x: i32,
        y: i32,
        viewport_w: f32,
        viewport_h: f32,
        button: i8,
        shift: bool,
    ) -> Option<WorkstationAction> {
        if let Some(action) = self.click_recipe_book(x, y, viewport_w, viewport_h, button, shift) {
            return Some(action);
        }
        self.click_menu_at(x, y, viewport_w, viewport_h, button)
    }

    /// Button-aware workstation click routing. `button == 0` is left click;
    /// crafter slot toggles are valid for that button only.
    ///
    /// Every station branch works in the panel-local GUI space of
    /// [`Self::panel_rect`], the same space its chrome and [`Self::layout`]
    /// rects use. `x`/`y` are GUI-unit coordinates (device pixels go through
    /// [`Self::click_at_device`]).
    pub fn click_at_with_button(
        &mut self,
        x: i32,
        y: i32,
        viewport_w: f32,
        viewport_h: f32,
        button: i8,
    ) -> Option<WorkstationAction> {
        self.click_at_with_button_mods(x, y, viewport_w, viewport_h, button, false)
    }

    /// The menu's own station controls, after the recipe book has had the
    /// click.
    fn click_menu_at(
        &mut self,
        x: i32,
        y: i32,
        viewport_w: f32,
        viewport_h: f32,
        button: i8,
    ) -> Option<WorkstationAction> {
        if self.schema.menu_id == 8 {
            let r = self.rename_input_rect(viewport_w, viewport_h)?;
            if r.contains(x, y) {
                self.rename_focused = true;
                return None;
            }
            self.rename_focused = false;
        }
        let panel = self.panel_rect(viewport_w, viewport_h);
        let (lx, ly) = (x - panel.x, y - panel.y);
        match self.schema.menu_id {
            7 => self.click_crafter_grid(lx, ly, button),
            9 => self.click_beacon_picker(lx, ly),
            13 | 17 => self.click_schema_button(x, y, viewport_w, viewport_h),
            18 => self.click_recipe_grid(
                RecipeGrid::LOOM,
                self.loom_scroll_row,
                self.loom_patterns.len(),
                lx,
                ly,
            ),
            19 => self.click_merchant_side(lx, ly),
            24 => self.click_recipe_grid(
                RecipeGrid::STONECUTTER,
                self.stonecutter_scroll_row,
                self.stonecutter_recipes.len(),
                lx,
                ly,
            ),
            _ => None,
        }
    }

    /// Crafter 3×3 slot toggle: empty slots only, and only for a plain left
    /// click with nothing on the cursor.
    fn click_crafter_grid(
        &mut self,
        lx: i32,
        ly: i32,
        button: i8,
    ) -> Option<WorkstationAction> {
        if button != 0 || !self.cursor.as_ref().is_none_or(UiItemStack::is_empty) {
            return None;
        }
        let (slot, _) = CRAFTER_GRID.iter().enumerate().find(|(slot, def)| {
            local_rect(def.x, def.y, SLOT_SIZE, SLOT_SIZE).contains(lx, ly)
                && self.slots.get(*slot).is_some_and(UiItemStack::is_empty)
        })?;
        self.toggle_crafter_slot(slot)
    }

    /// Beacon picker: tier-gated effect choice, then confirm/cancel.
    fn click_beacon_picker(&mut self, lx: i32, ly: i32) -> Option<WorkstationAction> {
        let level = self.property(0).clamp(0, 4);
        for cell in &BEACON_CELLS {
            let (x, y) = cell.origin();
            if level < cell.tier
                || !local_rect(x, y, vm::BEACON_CELL_W, vm::BEACON_CELL_H).contains(lx, ly)
            {
                continue;
            }
            self.select_beacon_cell(*cell);
            return None;
        }
        let (x, y, w, h) = vm::BEACON_CONFIRM_CELL;
        if local_rect(x, y, w, h).contains(lx, ly) {
            return self
                .beacon_confirm_enabled()
                .then_some(WorkstationAction::SetBeacon {
                    primary: self.beacon_primary,
                    secondary: self.beacon_secondary,
                });
        }
        let (x, y, w, h) = vm::BEACON_CANCEL_CELL;
        if local_rect(x, y, w, h).contains(lx, ly) {
            self.beacon_close_requested = true;
            return Some(WorkstationAction::ClickButton(-9));
        }
        None
    }

    /// Write one picker cell into `BeaconMenu`'s synced effect slots.
    fn select_beacon_cell(&mut self, cell: BeaconCell) {
        match cell.power {
            Some(power) if !cell.secondary => self.beacon_primary = Some(power.wire_id()),
            Some(power) => self.beacon_secondary = Some(power.wire_id()),
            None => self.beacon_secondary = self.beacon_primary,
        }
    }

    /// Villager trade sidebar: pick the row under the pointer.
    fn click_merchant_side(&mut self, lx: i32, ly: i32) -> Option<WorkstationAction> {
        if !(8..104).contains(&lx) || !(18..130).contains(&ly) {
            return None;
        }
        let row = ((ly - 18) / 16) as usize;
        self.select_merchant_trade(self.merchant_scroll_offset + row)
    }

    /// Select a paged recipe/pattern entry under the pointer.
    fn click_recipe_grid(
        &mut self,
        grid: RecipeGrid,
        scroll_row: usize,
        len: usize,
        lx: i32,
        ly: i32,
    ) -> Option<WorkstationAction> {
        let index = grid.index_at(lx, ly, scroll_row, len)?;
        if self.schema.menu_id == 18 {
            self.selected_loom_pattern = Some(index);
        } else {
            self.selected_stonecutter_recipe = Some(index);
        }
        Some(WorkstationAction::ClickButton(index as i32))
    }

    /// Schema button hit test: enchantment tiers stay gated by affordability,
    /// lectern page/button ids are unconditional.
    fn click_schema_button(
        &mut self,
        x: i32,
        y: i32,
        viewport_w: f32,
        viewport_h: f32,
    ) -> Option<WorkstationAction> {
        let layout = self.layout(viewport_w, viewport_h);
        let id = layout
            .buttons
            .iter()
            .find(|button| button.rect.contains(x, y))?
            .id;
        if self.schema.menu_id != 13 {
            return Some(WorkstationAction::ClickButton(id));
        }
        let tier = id as usize;
        if !self.enchanting_row_enabled(tier) {
            return None;
        }
        self.selected_enchant_tier = Some(tier);
        Some(WorkstationAction::ClickButton(id))
    }

    pub fn is_player_slot(&self, index: i16) -> bool {
        self.has_player_inventory()
            && index >= self.inventory_start()
            && index < self.inventory_start() + 36
    }

    pub fn slot_kind(&self, index: i16) -> Option<SlotKind> {
        if !(0..self.slots.len() as i16).contains(&index) {
            return None;
        }
        if self.is_player_slot(index) {
            return Some(SlotKind::Normal);
        }
        self.slot_defs()
            .iter()
            .find(|s| s.index == index)
            .map(|s| s.kind)
    }

    pub fn slot_def(&self, index: i16) -> Option<&SlotDef> {
        self.slot_defs().iter().find(|s| s.index == index)
    }

    fn accepts_placement(&self, index: i16, item: &UiItemStack) -> bool {
        if item.is_empty() {
            return true;
        }
        !matches!(
            self.slot_kind(index),
            Some(SlotKind::Output) | Some(SlotKind::Locked) | None
        )
    }

    fn can_take(&self, index: i16) -> bool {
        !matches!(self.slot_kind(index), Some(SlotKind::Locked) | None)
    }

    pub fn total_count(&self) -> u64 {
        self.slots.iter().map(|s| u64::from(s.count)).sum::<u64>()
            + self.cursor.as_ref().map_or(0, |s| u64::from(s.count))
    }

    /// Panel rectangle in GUI units, centered in a GUI-unit viewport.
    ///
    /// `fot.aT_`: `leftPos = (guiScaledWidth - imageWidth) / 2` with integer
    /// division, so an odd remainder truncates exactly as vanilla does; the
    /// viewport clamp is the small-window guard `SCR-CONT-EMPTY-1`.
    ///
    /// A `BookViewScreen` never centers vertically: `BookViewScreen.render`
    /// blits its page frame at `y = 2` whatever the viewport height, so the
    /// rect this returns for menu 17 is `((width - 192) / 2, 2, 192, 192)`.
    pub fn panel_rect(&self, viewport_w: f32, viewport_h: f32) -> UiRect {
        let w = self.panel_size().0.max(1.0);
        let h = self.panel_size().1.max(1.0);
        let vw = if viewport_w.is_finite() {
            viewport_w.max(1.0)
        } else {
            1.0
        };
        let vh = if viewport_h.is_finite() {
            viewport_h.max(1.0)
        } else {
            1.0
        };
        let pw = w.min(vw);
        let ph = h.min(vh);
        let y = if self.screen_kind() == MenuScreenKind::BookView {
            vm::BOOK_PAGE_Y
        } else {
            (vh as i32 - ph as i32) / 2
        };
        let centered = (vw as i32 - pw as i32) / 2;
        // `RecipeBookComponent.updateScreenPosition`: an open book moves the
        // container panel right by `RECIPE_BOOK_PANEL_SHIFT`, so the pair stays
        // centered as one unit. The shift is clamped between "the book panel
        // still fits at its left" and "the container panel still fits in the
        // viewport", which is why the two panels stay adjacent (never
        // overlapping) for every viewport at least as wide as
        // `RECIPE_BOOK_PANEL_W + RECIPE_BOOK_PANEL_GAP + pw`.
        let x = if self.recipe_book_open() {
            let book_w = RECIPE_BOOK_PANEL_W + RECIPE_BOOK_PANEL_GAP;
            let room = (vw as i32 - pw as i32).max(0);
            let x_min = book_w.min(room);
            let x_max = room.max(x_min);
            (centered + RECIPE_BOOK_PANEL_SHIFT).clamp(x_min, x_max)
        } else {
            centered
        };
        UiRect::new(x, y, pw as u32, ph as u32)
    }

    /// GUI-unit origin of `index` inside the panel, straight from the jar table
    /// (`Slot.x/y`) or the shared player-inventory grid, plus its kind.
    pub fn slot_origin(&self, index: i16) -> Option<(i32, i32, SlotKind)> {
        if let Some(def) = self.slot_def(index) {
            return Some((def.x, def.y, def.kind));
        }
        if !self.is_player_slot(index) {
            return None;
        }
        let inv = index - self.inventory_start();
        let col = inv.rem_euclid(PLAYER_INVENTORY_COLS);
        let (row, hotbar_offset) = if inv < PLAYER_INVENTORY_SIZE {
            (inv / PLAYER_INVENTORY_COLS, 0)
        } else {
            (0, PLAYER_HOTBAR_OFFSET)
        };
        let grid = SlotGridGeometry::new(
            i32::from(self.inventory_origin().0),
            i32::from(self.inventory_origin().1),
            PLAYER_INVENTORY_COLS as usize,
        );
        let (x, y) = grid.cell_origin(col as usize, row as usize);
        Some((x, y + hotbar_offset, SlotKind::Normal))
    }

    pub fn slot_rect(&self, index: i16, panel: UiRect) -> Option<UiRect> {
        let (x, y, _) = self.slot_origin(index)?;
        Some(UiRect::new(
            panel.x + x,
            panel.y + y,
            SLOT_SIZE as u32,
            SLOT_SIZE as u32,
        ))
    }

    /// Physical-pixel rect of the first `Output` slot — the anchor the
    /// Polymorph conflict strip docks beside. `None` for menus without
    /// an output slot (chest, hopper, inventory).
    pub fn output_slot_rect(&self, viewport_w: f32, viewport_h: f32) -> Option<UiRect> {
        let panel = self.panel_rect(viewport_w, viewport_h);
        let layout = self.layout(viewport_w, viewport_h);
        let index = layout
            .slots
            .iter()
            .find(|s| s.kind == SlotKind::Output)?
            .index;
        self.slot_rect(index, panel)
    }

    /// Panel, slots, buttons, bars and tooltip in GUI units — the only space
    /// the pointer can be trusted in (see [`GuiSpace`]).
    pub fn layout(&self, viewport_w: f32, viewport_h: f32) -> ContainerLayout {
        let panel = self.panel_rect(viewport_w, viewport_h);
        let slots: Vec<UiSlotRect> = (0..self.slots.len() as i16)
            .filter_map(|index| {
                self.slot_rect(index, panel).map(|rect| UiSlotRect {
                    index,
                    rect,
                    kind: self.slot_kind(index).unwrap_or(SlotKind::Normal),
                })
            })
            .collect();
        let mut buttons: Vec<UiButtonRect> = self
            .button_defs()
            .iter()
            .map(|b| UiButtonRect {
                id: b.id,
                rect: content_rect(panel, b.x, b.y, b.w, b.h),
                label: b.label,
            })
            .collect();
        buttons.extend(self.dynamic_buttons(panel, viewport_w, viewport_h));
        buttons.extend(self.recipe_book_buttons(viewport_w, viewport_h));
        let bars: Vec<UiBarRect> = self
            .bar_defs()
            .iter()
            .map(|b| UiBarRect {
                property: b.property,
                kind: b.kind,
                rect: content_rect(panel, b.x, b.y, b.w, b.h),
                fraction: self.bar_fraction(b),
            })
            .collect();
        let tooltip = self.tooltip_rect(viewport_w, viewport_h);
        ContainerLayout {
            panel,
            slots,
            buttons,
            bars,
            tooltip,
        }
    }

    /// Buttons derived from runtime state: recipe/pattern grids, the rename
    /// field, the beacon effect picker and villager trade rows.
    fn dynamic_buttons(
        &self,
        panel: UiRect,
        viewport_w: f32,
        viewport_h: f32,
    ) -> Vec<UiButtonRect> {
        match self.schema.menu_id {
            8 => self
                .rename_input_rect(viewport_w, viewport_h)
                .map(|rect| UiButtonRect {
                    id: -8,
                    rect,
                    label: "rename",
                })
                .into_iter()
                .collect(),
            9 => {
                // Every cell's id is derived from its power's protocol slot
                // (`100 +` the historical 1-based wire id).
                let mut buttons: Vec<UiButtonRect> = BEACON_CELLS
                    .iter()
                    .map(|cell| {
                        let (x, y) = cell.origin();
                        UiButtonRect {
                            id: cell.layout_id(),
                            rect: content_rect(panel, x, y, vm::BEACON_CELL_W, vm::BEACON_CELL_H),
                            label: cell.label.0,
                        }
                    })
                    .collect();
                let (x, y, w, h) = vm::BEACON_CANCEL_CELL;
                buttons.push(UiButtonRect {
                    id: -9,
                    rect: content_rect(panel, x, y, w, h),
                    label: "Cancel",
                });
                buttons
            }
            18 => RecipeGrid::LOOM.buttons(
                panel,
                self.loom_scroll_row,
                self.loom_patterns.len(),
            ),
            19 => (0..self.merchant_offers.len().min(7))
                .map(|row| UiButtonRect {
                    id: 1000 + row as i32,
                    rect: content_rect(panel, 8, 18 + row as i32 * 16, 96, 16),
                    label: "trade",
                })
                .collect(),
            24 => RecipeGrid::STONECUTTER.buttons(
                panel,
                self.stonecutter_scroll_row,
                self.stonecutter_recipes.len(),
            ),
            _ => Vec::new(),
        }
    }

    /// Slot index under a GUI-unit point — the one hit test every pointer path
    /// uses (hover highlight, drag collection and click routing).
    pub fn slot_at(&self, x: i32, y: i32, viewport_w: f32, viewport_h: f32) -> Option<i16> {
        let panel = self.panel_rect(viewport_w, viewport_h);
        (0..self.slots.len() as i16)
            .find(|index| self.slot_rect(*index, panel).is_some_and(|r| r.contains(x, y)))
    }

    /// Device-pixel pointer → the slot under it, through [`GuiSpace`].
    pub fn slot_at_device(&self, space: GuiSpace, x: i32, y: i32) -> Option<i16> {
        let (lx, ly) = space.to_logical_point(x, y);
        self.slot_at(lx, ly, space.logical_w(), space.logical_h())
    }

    /// Device-pixel click, mapped into GUI units by the coordinate owner.
    pub fn click_at_device(
        &mut self,
        space: GuiSpace,
        x: i32,
        y: i32,
        button: i8,
    ) -> Option<WorkstationAction> {
        self.click_at_device_mods(space, x, y, button, false)
    }

    /// [`Self::click_at_device`] with the shift state the recipe book's
    /// `make_all` flag carries.
    pub fn click_at_device_mods(
        &mut self,
        space: GuiSpace,
        x: i32,
        y: i32,
        button: i8,
        shift: bool,
    ) -> Option<WorkstationAction> {
        let (lx, ly) = space.to_logical_point(x, y);
        self.click_at_with_button_mods(lx, ly, space.logical_w(), space.logical_h(), button, shift)
    }

    /// Panel rectangle in device pixels — the docking anchor host overlays
    /// need, derived from the same GUI-unit panel the painter draws.
    pub fn panel_rect_device(&self, space: GuiSpace) -> UiRect {
        space.to_device_rect(self.panel_rect(space.logical_w(), space.logical_h()))
    }

    /// Scaled GUI-space viewport `[x, y, w, h]` of the vanilla
    /// `InventoryScreen` black player preview well (`26..75, 8..78`).
    /// Returns `None` for every non-inventory container screen.
    pub fn inventory_paper_doll_rect(&self, viewport_w: f32, viewport_h: f32) -> Option<[f32; 4]> {
        if self.screen_kind() != MenuScreenKind::Inventory {
            return None;
        }
        let panel = self.panel_rect(viewport_w, viewport_h);
        let r = content_rect(
            panel,
            INVENTORY_PAPER_DOLL_X,
            INVENTORY_PAPER_DOLL_Y,
            INVENTORY_PAPER_DOLL_W,
            INVENTORY_PAPER_DOLL_H,
        );
        Some([r.x as f32, r.y as f32, r.w as f32, r.h as f32])
    }

    /// Physical-pixel viewport `[x, y, w, h]` of the `InventoryScreen` player
    /// preview well for GPU 3D rig rendering (`client-gpu`).
    pub fn inventory_paper_doll_rect_device(&self, space: GuiSpace) -> Option<[f32; 4]> {
        if self.screen_kind() != MenuScreenKind::Inventory {
            return None;
        }
        let panel = self.panel_rect(space.logical_w(), space.logical_h());
        let r = space.to_device_rect(content_rect(
            panel,
            INVENTORY_PAPER_DOLL_X,
            INVENTORY_PAPER_DOLL_Y,
            INVENTORY_PAPER_DOLL_W,
            INVENTORY_PAPER_DOLL_H,
        ));
        Some([r.x as f32, r.y as f32, r.w as f32, r.h as f32])
    }

    /// Cursor-tracked [`PlayerPaperDollView`] for the open `InventoryScreen`.
    /// Returns `None` when any non-inventory container screen is open.
    pub fn inventory_paper_doll_view(
        &self,
        viewport_w: f32,
        viewport_h: f32,
    ) -> Option<PlayerPaperDollView> {
        let rect = self.inventory_paper_doll_rect(viewport_w, viewport_h)?;
        let ptr = self.pointer.map(|(x, y)| (x as f32, y as f32));
        Some(PlayerPaperDollView::from_rect_and_pointer(rect, ptr))
    }

    /// `true` when this screen is in creative mode (`has_infinite_materials`)
    /// and the Operator Utilities tab should be shown (`is_op &&
    /// opts.operator_items_tab`).
    pub fn shows_operator_items_tab(
        &self,
        is_op: bool,
        opts: &crate::vanilla_options::VanillaOptions,
    ) -> bool {
        self.has_infinite_materials && operator_items_tab_visible(is_op, opts)
    }

    /// 7-bit `PlayerModelPart` layer visibility mask for the inventory paper
    /// doll, derived from
    /// [`crate::vanilla_options::VanillaOptions::model_parts`].
    pub fn paper_doll_skin_parts_mask(opts: &crate::vanilla_options::VanillaOptions) -> u8 {
        let mut mask = 0u8;
        for (i, enabled) in opts.model_parts.iter().enumerate() {
            if *enabled {
                mask |= 1u8 << i;
            }
        }
        mask
    }

    /// Fill ratio (`0.0..=1.0`) of one runtime [`DynamicBarDef`], read from
    /// this screen's `DataSlot` map by the same reader the painter uses — the
    /// single `DataSlot → fill` mapping for vanilla and modded bars alike.
    pub fn dynamic_bar_fraction(&self, bar: &DynamicBarDef) -> f32 {
        self.bar_fraction(&bar.as_property_bar())
    }

    fn bar_fraction(&self, bar: &PropertyBarDef) -> f32 {
        let p = |id: i16| f32::from(self.property(id));
        let frac = match bar.kind {
            PropertyBarKind::Flame => p(bar.property) / p(bar.secondary_property).max(200.0),
            PropertyBarKind::Arrow => p(bar.property) / p(bar.secondary_property).max(1.0),
            // `BrewingStandMenu.getBrewingTicks()` counts the 400 ticks *down*;
            // the column fills as the brew completes.
            PropertyBarKind::Bubbles => 1.0 - p(bar.property) / 400.0,
            // `BrewingStandMenu.getFuel()`, the 0..=20 blaze-powder charge.
            PropertyBarKind::Fuel => p(bar.property) / 20.0,
            PropertyBarKind::Levels => p(bar.property) / 4.0,
            PropertyBarKind::Costs => p(bar.property) / 30.0,
            // Stored / capacity, the two `DataSlot`s a modded machine syncs.
            // A machine that has not synchronized a capacity yet reads as
            // empty, never as a full gauge.
            PropertyBarKind::Energy | PropertyBarKind::Fluid => {
                let capacity = p(bar.secondary_property);
                if capacity <= 0.0 {
                    0.0
                } else {
                    p(bar.property) / capacity
                }
            }
        };
        frac.clamp(0.0, 1.0)
    }

    fn tooltip_item(&self) -> Option<UiItemStack> {
        if let Some(index) = self.hovered_slot {
            if let Some(stack) = self.slots.get(index) {
                if !stack.is_empty() {
                    return Some(stack.clone());
                }
            }
        }
        self.cursor.clone().filter(|s| !s.is_empty())
    }

    fn tooltip_lines(&self, item: &UiItemStack) -> Vec<(String, UiColor)> {
        let mut lines = vec![(item.display_name.clone(), item.rarity_color)];
        for ench in &item.enchantments {
            lines.push((format!("{} {}", ench.name, ench.level), palette::TEXT_DIM));
        }
        if let Some((hunger, saturation)) =
            crate::qol_helpers::food_preview_stats_with_component(&item.namespaced_id, None)
        {
            lines.push((
                format!("+{hunger} Hunger  +{saturation:.1} Saturation"),
                palette::TEXT_DIM,
            ));
        }
        for lore in &item.lore {
            lines.push((lore.clone(), palette::TEXT_DIM));
        }
        lines
    }

    fn tooltip_wrap_width(viewport_w: f32) -> usize {
        (viewport_w.max(1.0) as i32 - 8).clamp(1, 220) as usize
    }

    fn tooltip_row_limit(viewport_h: f32) -> usize {
        tooltip_row_budget((viewport_h.max(1.0) as u32).saturating_sub(6), 0, 10)
    }

    /// Pixel-width-wrapped, row-budgeted tooltip lines. Wrapping is based on
    /// glyph advance (`text_width` semantics), so CJK lore neither overruns
    /// horizontally nor gets sliced at a UTF-8 byte boundary.
    fn tooltip_display_lines(
        &self,
        item: &UiItemStack,
        viewport_w: f32,
        viewport_h: f32,
    ) -> Vec<(String, UiColor)> {
        let width = Self::tooltip_wrap_width(viewport_w);
        let rows = Self::tooltip_row_limit(viewport_h);
        let mut out = Vec::new();
        for (text, color) in self.tooltip_lines(item) {
            for wrapped in wrap_text_px(&text, width.saturating_sub(8)) {
                if out.len() >= rows {
                    return out;
                }
                out.push((wrapped, color));
            }
        }
        out
    }

    fn tooltip_size(&self, item: &UiItemStack, viewport_w: f32, viewport_h: f32) -> (i32, i32) {
        let lines = self.tooltip_display_lines(item, viewport_w, viewport_h);
        let mut w = 0i32;
        for (text, _) in &lines {
            w = w.max(text_width(text, 1) as i32);
        }
        let h = lines.len() as i32 * 10 + 6;
        (w + 8, h.max(10))
    }

    /// Tooltip rectangle at the pointer, positioned by vanilla
    /// [`default_tooltip_origin`] in GUI units.
    ///
    /// The anchor is the cursor, not the hovered slot: `GuiGraphics`
    /// `renderTooltip` passes the frame's `mouseX`/`mouseY` straight into the
    /// static positioner, which offsets by `+12/-12` and only corrects the
    /// right and bottom edges.
    pub fn tooltip_rect(&self, viewport_w: f32, viewport_h: f32) -> Option<UiRect> {
        let item = self.tooltip_item()?;
        let (mx, my) = self.pointer?;
        let (vw, vh) = viewport_px(viewport_w, viewport_h)?;
        let (tw, th) = self.tooltip_size(&item, viewport_w, viewport_h);
        let (x, y) = default_tooltip_origin(vw, vh, mx, my, tw, th);
        Some(UiRect::new(
            x,
            y,
            tw.max(0) as u32,
            th.max(0) as u32,
        ))
    }

    /// Render into GUI units (`fot.m`/`fot.n`) — the space the panel layout is
    /// authored in. Hosts that own a framebuffer go through [`Self::render_device`]
    /// and [`GuiSpace`]: handing framebuffer pixels here is exactly the
    /// quarter-size-panel bug this module now prevents at the type level.
    pub fn render(&self, viewport_w: f32, viewport_h: f32, out: &mut UiDrawList) {
        self.render_panel(viewport_w, viewport_h, None, None, out);
    }

    /// [`Self::render`] with the authentic Vanilla panel texture when the
    /// supplied atlas contains one for this menu. Missing entries preserve
    /// vector UI. Same GUI-unit contract as [`Self::render`].
    ///
    /// A runtime ([`DynamicMenuSchema`]) screen names its own background
    /// through [`DynamicMenuSchema::texture`]; the `minecraft:menu` id atlas
    /// cannot address it. A modded texture the atlas does not carry is
    /// reported by [`Self::unresolved_panel_texture`] rather than swallowed.
    pub fn render_with_atlas(
        &self,
        viewport_w: f32,
        viewport_h: f32,
        menu_id_override: Option<u32>,
        atlas: &GuiSpriteAtlas,
        out: &mut UiDrawList,
    ) {
        let uv = match &self.dynamic {
            Some(dynamic) => dynamic
                .texture
                .as_deref()
                .and_then(|key| atlas.named_sprite(key)),
            None => atlas.container_panel_sprite(menu_id_override.unwrap_or(self.schema.menu_id)),
        };
        self.render_panel(viewport_w, viewport_h, uv, Some(atlas), out);
    }

    /// The mod background key this screen declares but the atlas does not
    /// carry — the host's observability hook for a texture that failed to
    /// load, instead of a silent vector-chrome substitution.
    pub fn unresolved_panel_texture<'a>(&'a self, atlas: &GuiSpriteAtlas) -> Option<&'a str> {
        let key = self.dynamic.as_ref()?.texture.as_deref()?;
        (!atlas.has_named_sprite(key)).then_some(key)
    }

    /// Render one physical frame at the vanilla GUI grid.
    ///
    /// The container screen's only device-pixel entry point. The panel is
    /// authored in GUI units exactly as `fot` authors it and every emitted
    /// command is then scaled by the frame's integer GUI scale, so a
    /// `guiScale = 4` panel covers the same *logical* area as a `guiScale = 1`
    /// one instead of a quarter of it.
    pub fn render_device(
        &self,
        space: GuiSpace,
        menu_id_override: Option<u32>,
        atlas: &GuiSpriteAtlas,
        out: &mut UiDrawList,
    ) {
        let mut gui = UiDrawList::new();
        self.render_with_atlas(
            space.logical_w(),
            space.logical_h(),
            menu_id_override,
            atlas,
            &mut gui,
        );
        space.project(gui, out);
    }

    fn render_panel(
        &self,
        viewport_w: f32,
        viewport_h: f32,
        panel_uv: Option<GuiSpriteUv>,
        atlas: Option<&GuiSpriteAtlas>,
        out: &mut UiDrawList,
    ) {
        let Some((vw, vh)) = viewport_px(viewport_w, viewport_h) else {
            return;
        };
        let panel = self.panel_rect(viewport_w, viewport_h);
        // `LecternScreen` is a `BookViewScreen`: the page frame replaces the
        // panel skin, slots, title, bars and tooltip entirely.
        if self.screen_kind() == MenuScreenKind::BookView {
            self.book.render(
                BookViewPaint {
                    frame: panel,
                    viewport: (vw, vh),
                    page: self.book_page(),
                    pointer: self.pointer,
                    lang: self.ui_language,
                    atlas,
                },
                out,
            );
            return;
        }
        // `true` while the jar panel sprite paints: every vector overlay yields
        // to the artwork the texture already carries (slot wells, the station
        // arrow/flame/pipes outlines and Vanilla's baked lettering), and only
        // data-bearing overlays and Vanilla's own pixel fills are emitted on top.
        let skinned = panel_uv.is_some();
        self.draw_panel_backdrop(panel, panel_uv, vw, vh, out);
        // `RecipeBookComponent` renders after the container background and before
        // the slot contents of the same frame.
        self.draw_recipe_book(viewport_w, viewport_h, atlas, out);
        if viewport_w < self.panel_size().0 || viewport_h < self.panel_size().1 {
            return;
        }
        let layout = self.layout(viewport_w, viewport_h);
        self.draw_slots(&layout, panel_uv, atlas, out);
        self.draw_property_bars(&layout, skinned, out);
        self.draw_menu_buttons(&layout, out);
        self.draw_station_chrome(panel, skinned, atlas, out);
        self.draw_workstation_controls(panel, skinned, atlas, out);
        // `EffectRenderingInventoryScreen.render` runs after the container
        // screen has painted, so the column lands on top of the panel's right
        // edge — and only on the inventory, the one Megu screen with that
        // class.
        if self.screen_kind() == MenuScreenKind::Inventory {
            self.draw_inventory_paper_doll(panel, skinned, out);
            self.draw_effect_column(panel, vw, atlas, out);
        }
        // Polymorph strip beside the station's output slot — only while two
        // or more recipes conflict; a quiet grid emits nothing.
        if self.conflict.is_active() {
            if let Some(anchor) = self.output_slot_rect(viewport_w, viewport_h) {
                self.conflict.render(anchor, 1, vw as u32, vh as u32, out);
            }
        }
        self.draw_cursor(vw, vh, out);
        if let Some(rect) = layout.tooltip {
            self.draw_tooltip(rect, viewport_w, viewport_h, out);
        }
        self.draw_recipe_book_tooltip(viewport_w, viewport_h, out);
    }

    /// Vector paper-doll fallback for the vanilla `InventoryScreen` black
    /// preview well (`26..75, 8..78`).
    ///
    /// Vanilla draws no flat portrait: `InventoryScreen.renderBg` renders the
    /// live entity model through `renderEntityInInventoryFollowsMouse`, which
    /// the host repeats inside [`Self::inventory_paper_doll_rect_device`], so
    /// the skinned path paints nothing at all and this mannequin is strictly
    /// the no-skin fallback that keeps the standalone 2D UI legible.
    fn draw_inventory_paper_doll(&self, panel: UiRect, skinned: bool, out: &mut UiDrawList) {
        if skinned {
            return;
        }
        let well = content_rect(
            panel,
            INVENTORY_PAPER_DOLL_X,
            INVENTORY_PAPER_DOLL_Y,
            INVENTORY_PAPER_DOLL_W,
            INVENTORY_PAPER_DOLL_H,
        );
        let rect_f = [well.x as f32, well.y as f32, well.w as f32, well.h as f32];
        let ptr = self.pointer.map(|(x, y)| (x as f32, y as f32));
        let view = PlayerPaperDollView::from_rect_and_pointer(rect_f, ptr);

        // Vanilla preview well backdrop.
        out.fill_rect(well, UiColor::rgb(0, 0, 0));

        let cx = well.x + (well.w as i32) / 2;
        let head_dx = (-view.head_yaw_deg / 30.0).round() as i32;
        let head_dy = (view.head_pitch_deg / 20.0).round() as i32;
        let body_dx = (-view.body_yaw_deg / 35.0).round() as i32;

        let armor_tint = |slot_idx: usize, fallback: UiColor| -> UiColor {
            match self.slot(slot_idx).filter(|s| s.count > 0) {
                Some(stack) => {
                    let id = stack.namespaced_id.as_str();
                    if id.contains("netherite") {
                        UiColor::rgb(68, 61, 66)
                    } else if id.contains("diamond") {
                        UiColor::rgb(74, 219, 206)
                    } else if id.contains("golden") {
                        UiColor::rgb(245, 208, 66)
                    } else if id.contains("iron") || id.contains("chainmail") {
                        UiColor::rgb(206, 206, 206)
                    } else if id.contains("leather") {
                        UiColor::rgb(138, 86, 52)
                    } else {
                        UiColor::rgb(176, 184, 196)
                    }
                }
                None => fallback,
            }
        };

        let skin = UiColor::rgb(214, 165, 130);
        let hair = UiColor::rgb(68, 46, 30);
        let shirt = armor_tint(6, UiColor::rgb(0, 168, 168));
        let pants = armor_tint(7, UiColor::rgb(52, 62, 138));
        let boots = armor_tint(8, UiColor::rgb(92, 92, 92));

        // Head (14×14) centered near top of well, shifted slightly by gaze.
        let hx = cx - 7 + head_dx;
        let hy = well.y + 8 + head_dy;
        out.fill_rect(UiRect::new(hx, hy, 14, 14), skin);
        out.fill_rect(UiRect::new(hx, hy, 14, 4), hair);
        // Eyes tracking cursor offset.
        let eye_x = hx + 2 + head_dx.clamp(-1, 1);
        let eye_y = hy + 7 + head_dy.clamp(-1, 1);
        out.fill_rect(UiRect::new(eye_x, eye_y, 3, 2), UiColor::rgb(255, 255, 255));
        out.fill_rect(UiRect::new(eye_x + 7, eye_y, 3, 2), UiColor::rgb(255, 255, 255));
        out.fill_rect(UiRect::new(eye_x + 1, eye_y, 2, 2), UiColor::rgb(65, 58, 128));
        out.fill_rect(UiRect::new(eye_x + 7, eye_y, 2, 2), UiColor::rgb(65, 58, 128));
        // Helmet cap when slot 5 is equipped.
        if self.slot(5).is_some_and(|s| s.count > 0) {
            let helm = armor_tint(5, UiColor::rgb(190, 198, 206));
            out.fill_rect(UiRect::new(hx - 1, hy - 1, 16, 5), helm);
        }

        // Torso (14×20) and arms (5×20 each).
        let bx = cx - 7 + body_dx;
        let by = well.y + 23;
        out.fill_rect(UiRect::new(bx, by, 14, 20), shirt);
        out.fill_rect(UiRect::new(bx - 5, by, 5, 16), shirt);
        out.fill_rect(UiRect::new(bx - 5, by + 16, 5, 4), skin);
        out.fill_rect(UiRect::new(bx + 14, by, 5, 16), shirt);
        out.fill_rect(UiRect::new(bx + 14, by + 16, 5, 4), skin);

        // Legs (6×18 each) + boots (6×5).
        let ly = by + 20;
        out.fill_rect(UiRect::new(bx, ly, 6, 15), pants);
        out.fill_rect(UiRect::new(bx + 8, ly, 6, 15), pants);
        out.fill_rect(UiRect::new(bx, ly + 15, 6, 5), boots);
        out.fill_rect(UiRect::new(bx + 8, ly + 15, 6, 5), boots);
    }

    /// Viewport wash, panel skin and clipped title bar.
    ///
    /// Vanilla's chests are not the six-row texture scaled vertically: menu
    /// ids 0..=5 encode rows 1..=6, and [`ChestSkinGeometry`] owns the exact
    /// 176×222 sheet validation, top crop, and shared footer crop (including
    /// integral high-DPI source scaling).
    fn draw_panel_backdrop(
        &self,
        panel: UiRect,
        panel_uv: Option<GuiSpriteUv>,
        vw: i32,
        vh: i32,
        out: &mut UiDrawList,
    ) {
        let background = UiRect::new(0, 0, vw as u32, vh as u32);
        out.fill_rect(background, palette::BACKGROUND_BOTTOM);
        let chest = panel_uv.filter(|_| self.schema.menu_id <= 5).and_then(|uv| {
            ChestSkinGeometry::from_sheet(self.schema.menu_id + 1, uv.width, uv.height)
        });
        match (panel_uv, chest) {
            (Some(uv), Some(skin)) => {
                for blit in skin.blits(panel) {
                    let (x, y) = (blit.source_x, blit.source_y);
                    let (w, h) = (blit.source_w, blit.source_h);
                    out.texture_uv(blit.dest, uv.subrect(x, y, w, h));
                }
            }
            (Some(uv), None) => out.texture_uv(panel, uv),
            (None, _) => draw_frame(out, panel, palette::PANEL, palette::PANEL_BORDER),
        }
        if panel.w >= 20 && panel.h >= 12 {
            let clipped = clip_text(&self.title, (panel.w as i32 - 12).max(0));
            // `renderLabels` puts the title at `(titleLabelX, titleLabelY)`.
            let inventory_screen = self.screen_kind() == MenuScreenKind::Inventory;
            let title_x = [VANILLA_TITLE_X, INVENTORY_TITLE_X][usize::from(inventory_screen)];
            out.text(
                panel.x + title_x,
                panel.y + VANILLA_TITLE_Y,
                1,
                palette::TEXT_DARK,
                clipped,
            );
            // …and `container.inventory` at `inventoryLabelY = imageHeight - 94`,
            // but never on `InventoryScreen`, whose `renderLabels` draws the
            // crafting title alone.
            let label_y = panel.h as i32 - VANILLA_INVENTORY_LABEL_INSET;
            let labelled = !inventory_screen && self.schema.has_player_inventory;
            if labelled && label_y > VANILLA_TITLE_Y + 10 {
                out.text(
                    panel.x + VANILLA_TITLE_X,
                    panel.y + label_y,
                    1,
                    palette::TEXT_DARK,
                    tr(self.ui_language, "Inventory", "インベントリ"),
                );
            }
        }
    }

    /// One well per menu slot: well face, hover frame, then its contents.
    fn draw_slots(
        &self,
        layout: &ContainerLayout,
        panel_uv: Option<GuiSpriteUv>,
        atlas: Option<&GuiSpriteAtlas>,
        out: &mut UiDrawList,
    ) {
        let ghost_cells = self.ghost_recipe_cells();
        for slot in &layout.slots {
            let item = self.slots.get(slot.index as usize).cloned();
            let hovered = self.hovered_slot == Some(slot.index as usize);
            // The authentic texture carries Vanilla's slot artwork already;
            // opaque procedural wells are strictly the no-skin fallback.
            if panel_uv.is_none() {
                out.fill_rect(slot.rect, palette::SLOT);
            }
            if panel_uv.is_none() || hovered {
                let (border, thickness) = if hovered {
                    (palette::BUTTON_BORDER_HOVER, 2)
                } else {
                    (palette::PANEL_BORDER, 1)
                };
                out.border_rect(slot.rect, border, thickness);
            }
            match item {
                Some(item) if !item.is_empty() => self.draw_stack(slot.rect, &item, out),
                // An empty slot carries Vanilla's own `getNoItemIcon` silhouette
                // when the menu has one, and never an invented demo stack.
                _ => self.draw_empty_slot(slot, atlas, out),
            }
            self.draw_drag_ghost(slot, out);
            if let Some(ingredient) = ghost_cells.get(&slot.index) {
                draw_recipe_ghost_ingredient(out, slot.rect, ingredient);
            }
        }
    }

    /// Live QUICK_CRAFT ghost: every collected drag slot previews the total
    /// vanilla would deposit there — `getQuickCraftPlaceCount` (even split,
    /// one-per-slot, or full clone) plus the stack already present, capped
    /// at `min(carried max, slot max)`. The vanilla translucent item ghost
    /// has no alpha-capable primitive here, so an accent frame plus the
    /// predicted count carries the preview.
    fn draw_drag_ghost(&self, slot: &UiSlotRect, out: &mut UiDrawList) {
        let Some(drag) = self.drag_mode.as_ref() else {
            return;
        };
        if !drag.slots.contains(&slot.index) {
            return;
        }
        let Some(carried) = self.cursor.as_ref().filter(|s| !s.is_empty()) else {
            return;
        };
        let total = drag.slots.len().max(1) as u32;
        let place = match drag.button {
            0 => u32::from(carried.count) / total,
            1 => 1,
            _ => u32::from(carried.max_stack),
        };
        let existing = self.slots.get(slot.index as usize);
        let carry = existing.map_or(0, |s| u32::from(s.count));
        let max = existing.map_or_else(
            || u32::from(carried.max_stack),
            |s| u32::from(s.max_stack).min(u32::from(carried.max_stack)),
        );
        let ghost = (place + carry).min(max);
        if ghost == 0 {
            return;
        }
        let inner = UiRect::new(
            slot.rect.x + 1,
            slot.rect.y + 1,
            slot.rect.w.saturating_sub(2),
            slot.rect.h.saturating_sub(2),
        );
        out.border_rect(inner, palette::ACCENT, 1);
        if ghost >= 2 {
            let label = ghost.to_string();
            let x = slot.rect.right() - 2 - text_width(&label, 1) as i32;
            out.text(x, slot.rect.bottom() - 9, 1, palette::ACCENT, label);
        }
    }

    /// An empty slot's own marks: Vanilla's `getNoItemIcon` silhouette on the
    /// `InventoryMenu` armour/offhand wells, then `CrafterScreen`'s disabled
    /// cross, which no panel texture carries.
    ///
    /// Only [`MenuScreenKind::Inventory`] carries silhouettes — they belong to
    /// `InventoryMenu`'s own slot instances, and the armour piece is the slot's
    /// position in the schema's `SLOT_IDS`-ordered armour column, never a
    /// hardcoded menu index. `renderSlot` blits the sprite at the slot origin as
    /// 16×16; no vector stand-in exists, so a missing one leaves the well bare.
    fn draw_empty_slot(
        &self,
        slot: &UiSlotRect,
        atlas: Option<&GuiSpriteAtlas>,
        out: &mut UiDrawList,
    ) {
        if self.screen_kind() == MenuScreenKind::Inventory {
            let icon = match slot.kind {
                SlotKind::Offhand => Some(EMPTY_OFFHAND_SLOT_ICON),
                SlotKind::Armor => self
                    .schema
                    .container_slots
                    .iter()
                    .filter(|def| def.kind == SlotKind::Armor)
                    .position(|def| def.index == slot.index)
                    .and_then(|ordinal| EMPTY_ARMOR_SLOT_ICONS.get(ordinal))
                    .copied(),
                _ => None,
            };
            if let Some(key) = icon {
                draw_named_sprite(out, atlas, key, UiRect::new(slot.rect.x, slot.rect.y, 16, 16));
            }
        }
        let disabled = self.schema.menu_id == 7 && self.is_crafter_slot_disabled(slot.index as usize);
        if !disabled {
            return;
        }
        let (x, y) = (slot.rect.x, slot.rect.y);
        out.fill_rect(UiRect::new(x + 3, y + 8, 12, 2), palette::DANGER);
        out.fill_rect(UiRect::new(x + 8, y + 3, 2, 12), palette::DANGER);
        out.border_rect(UiRect::new(x + 4, y + 4, 10, 10), palette::DANGER, 1);
    }

    /// One [`PropertyBarKind`] bar.
    ///
    /// Over a loaded jar panel the vanilla stations paint nothing but the
    /// *fill*: `AbstractFurnaceScreen.renderBg` blits the lit-flame sprite into
    /// `(56, 36, 14, k+1)` and the cook arrow into `(79, 34, l+1, 16)`, and
    /// `BrewingStandScreen.renderBg` blits the bubble column into
    /// `(97, 16, 9, p)` and the fuel bar into `(60, 44, n, 4)`. A bordered
    /// `ProgressBar` would paint over the panel's outline, so the skinned path
    /// emits the fill span alone; the background and border stay the no-skin
    /// fallback and the only path for modded gauges.
    fn draw_property_bars(&self, layout: &ContainerLayout, skinned: bool, out: &mut UiDrawList) {
        for bar in &layout.bars {
            if skinned {
                if let Some((axis, color)) = vanilla_bar_fill(bar.kind) {
                    if let Some(span) = bar_fill_span(bar.rect, axis, bar.fraction) {
                        out.fill_rect(span, color);
                    }
                    continue;
                }
            }
            let (fill, empty) = bar_palette(bar.kind);
            out.progress_bar(bar.rect, bar.fraction, fill, empty, palette::PANEL_BORDER);
        }
    }

    /// Icon plus the shared [`render_item_decorations`] pass (count, durability
    /// bar, cooldown curtain) of one slot stack.
    ///
    /// `fot.a(fhz, cuq, int x, int y, ..)` hands the *slot origin* straight to
    /// `renderItem` (its 18×18 well art is baked at `(x-1, y-1)` into the
    /// container texture), and `AbstractContainerScreen.renderSlot`
    /// (`fot.a(fhz, crq)`, 461–473) feeds that same origin to
    /// `GuiGraphics.renderItemDecorations`, so no offset is re-derived here.
    fn draw_stack(&self, rect: UiRect, item: &UiItemStack, out: &mut UiDrawList) {
        let icon = UiRect::new(rect.x, rect.y, 16, 16);
        if item.namespaced_id.is_empty() {
            out.fill_rect(UiRect::new(rect.x + 3, rect.y + 3, 12, 12), palette::ACCENT);
        } else {
            out.item_icon_str(icon, &item.namespaced_id);
        }
        let decorations = ItemDecorations::of_stack(item)
            .with_cooldown(self.item_cooldowns.get(&item.namespaced_id).copied());
        render_item_decorations(out, icon, 1, &decorations);
    }

    /// Menu buttons: enchant tiers, loom/stonecutter entry cards, plain labels.
    fn draw_menu_buttons(&self, layout: &ContainerLayout, out: &mut UiDrawList) {
        for button in &layout.buttons {
            if is_recipe_book_widget(button.id) {
                continue;
            }
            match self.schema.menu_id {
                // `EnchantmentScreen`'s offers are the three row sprites
                // [`Self::draw_enchant_chrome`] paints at
                // `vm::enchant_offer_origin`; there is no separate button face
                // and no roman numeral over them.
                13 => {}
                18 | 24 => self.draw_recipe_button(button, out),
                _ => {
                    draw_frame(out, button.rect, palette::BUTTON, palette::BUTTON_BORDER);
                    out.text(button.rect.x + 3, button.rect.y + 2, 1, palette::TEXT, button.label);
                }
            }
        }
    }

    fn draw_recipe_button(&self, button: &UiButtonRect, out: &mut UiDrawList) {
        let index = button.id as usize;
        let loom = self.schema.menu_id == 18;
        let selected = if loom {
            self.selected_loom_pattern == Some(index)
        } else {
            self.selected_stonecutter_recipe == Some(index)
        };
        let face = if selected { palette::SLOT_HOVER } else { palette::BUTTON };
        draw_button(out, button.rect, face, selected);
        if !loom {
            if let Some(recipe) = self.stonecutter_recipes.get(index) {
                let icon = UiRect::new(button.rect.x + 1, button.rect.y + 1, 14, 14);
                out.item_icon_str(icon, recipe);
            }
            return;
        }
        let pattern = self.loom_patterns.get(index).map(String::as_str).unwrap_or("");
        let (x, y) = (button.rect.x + 4, button.rect.y + 3);
        out.text(x, y, 1, palette::TEXT_DARK, pattern_mark(pattern));
    }

    /// Carried stack in the bottom-right screen corner.
    fn draw_cursor(&self, vw: i32, vh: i32, out: &mut UiDrawList) {
        let Some(cursor) = self.cursor.clone().filter(|s| !s.is_empty()) else {
            return;
        };
        let rect = UiRect::new(vw - 24, vh - 24, 20, 20);
        draw_frame(out, rect, palette::SLOT, palette::BUTTON_BORDER_HOVER);
        let icon = UiRect::new(rect.x + 2, rect.y + 2, 16, 16);
        if cursor.namespaced_id.is_empty() {
            out.fill_rect(UiRect::new(rect.x + 3, rect.y + 3, 14, 14), palette::ACCENT);
        } else {
            out.item_icon_str(icon, &cursor.namespaced_id);
        }
        // `renderFloatingItem` (`fot.a` private overload, 27–65) decorates the
        // carried stack with the same `renderItemDecorations` call.
        let decorations = ItemDecorations::of_stack(&cursor)
            .with_cooldown(self.item_cooldowns.get(&cursor.namespaced_id).copied());
        render_item_decorations(out, icon, 1, &decorations);
    }

    /// Paint the vanilla recipe book: the 20×18 toggle on the container panel
    /// and, while open, the 147×166 book panel docked one pixel left of it.
    ///
    /// The widgets come from the `gui/sprites/recipe_book/*` sprites when the
    /// host atlas carries them; the vector fallback below is the observable
    /// degraded path, never the normal one for a loaded vanilla asset set.
    fn draw_recipe_book(
        &self,
        viewport_w: f32,
        viewport_h: f32,
        atlas: Option<&GuiSpriteAtlas>,
        out: &mut UiDrawList,
    ) {
        if self.recipe_book_kind().is_none() {
            return;
        }
        // The toggle is part of the container chrome: it is drawn for every
        // book-capable screen, open or not, with or without a synced snapshot
        // (the layout advertises it either way).
        let open = self.recipe_book_open();
        if let Some(rect) = self.recipe_book_button_rect(viewport_w, viewport_h) {
            let key = if open {
                "recipe_book/button_highlighted"
            } else {
                "recipe_book/button"
            };
            if !draw_named_sprite(out, atlas, key, rect) {
                let face = if open {
                    palette::SLOT_HOVER
                } else {
                    palette::ACCENT
                };
                draw_frame(out, rect, face, palette::PANEL_BORDER);
            }
        }
        let Some(book) = self.recipe_book.as_ref() else {
            return;
        };
        let Some(panel) = self.recipe_book_panel_rect(viewport_w, viewport_h) else {
            return;
        };
        // `RECIPE_BOOK_LOCATION` cropped to its 147×166 panel, never the sheet.
        if !draw_named_sprite(out, atlas, "recipe_book/panel", panel) {
            draw_frame(out, panel, palette::PANEL, palette::PANEL_BORDER);
        }
        let lang = self.ui_language;
        // Category tabs down the left edge; tab 0 is the book's `All`.
        for (index, tab) in book.tabs.iter().enumerate() {
            let rect = self.recipe_book_tab_rect(panel, index);
            let selected = index == book.selected_tab;
            let key = if selected { "recipe_book/tab_selected" } else { "recipe_book/tab" };
            let skinned_tab = draw_named_sprite(out, atlas, key, rect);
            if !skinned_tab {
                let face = if selected { palette::SLOT_HOVER } else { palette::BUTTON };
                draw_button(out, rect, face, selected);
            }
            // Data-driven representative icon from this tab's unlocked recipes.
            let icon = book
                .entries
                .iter()
                .find(|e| (index == 0 || e.tab == tab.id) && !e.output.is_empty());
            if let Some(entry) = icon {
                let icon_x = rect.x + if selected { 9 } else { 8 };
                let icon_y = rect.y + (rect.h as i32 - 16) / 2;
                out.item_icon_str(UiRect::new(icon_x, icon_y, 16, 16), &entry.output);
            } else if !skinned_tab {
                let label = clip_text(&tab.label, rect.w as i32 - 4);
                out.text(rect.x + 2, rect.y + 8, 1, palette::TEXT_DARK, label);
            }
        }
        // Search field and the craftable-only toggle.
        let search = self.recipe_book_search_rect(panel);
        draw_frame(
            out,
            search,
            palette::SLOT,
            if book.search_focused {
                palette::BUTTON_BORDER_HOVER
            } else {
                palette::PANEL_BORDER
            },
        );
        let empty = book.search.is_empty();
        let text = if empty {
            tr(lang, "Search", "検索").to_owned()
        } else {
            book.search.clone()
        };
        out.text(
            search.x + 2,
            search.y + 3,
            1,
            if empty {
                palette::TEXT_DIM
            } else {
                palette::TEXT
            },
            clip_text(&text, search.w as i32 - 4),
        );
        let filter = self.recipe_book_filter_rect(panel);
        let key = if book.filtering_craftable {
            "recipe_book/filter_enabled"
        } else {
            "recipe_book/filter_disabled"
        };
        if !draw_named_sprite(out, atlas, key, filter) {
            draw_button(out, filter, button_face(true), book.filtering_craftable);
            out.text_str(
                filter.x + 3,
                filter.y + 5,
                1,
                palette::TEXT_DARK,
                tr(lang, "Craft", "可"),
            );
        }
        // 4×5 page of unlocked recipes.
        let page = book.page_entries();
        for (index, entry) in page.iter().enumerate() {
            let rect = self.recipe_book_cell_rect(panel, index);
            let key = match (entry.craftable, entry.output_count > 1) {
                (true, false) => "recipe_book/slot_craftable",
                (true, true) => "recipe_book/slot_many_craftable",
                (false, true) => "recipe_book/slot_many_uncraftable",
                (false, false) => "recipe_book/slot_uncraftable",
            };
            if !draw_named_sprite(out, atlas, key, rect) {
                draw_frame(out, rect, palette::SLOT, palette::PANEL_BORDER);
            }
            if !entry.output.is_empty() {
                out.item_icon_str(UiRect::new(rect.x + 4, rect.y + 4, 16, 16), &entry.output);
            }
            if book.highlighted.contains(&entry.id) {
                // `RecipeButton`'s newly unlocked marker: subtle warm rim
                // without stamping text over the recipe's item sprite.
                out.border_rect(rect, UiColor::rgba(255, 224, 102, 220), 1);
            }
        }
        if page.is_empty() {
            out.text(
                panel.x + book_layout::GRID_X + 2,
                panel.y + book_layout::GRID_Y + 30,
                1,
                palette::TEXT_DIM,
                tr(lang, "No recipes", "レシピなし"),
            );
        }
        if book.page_count() > 1 {
            for (forward, key) in [
                (false, "recipe_book/page_backward"),
                (true, "recipe_book/page_forward"),
            ] {
                let rect = self.recipe_book_page_rect(panel, forward);
                if !draw_named_sprite(out, atlas, key, rect) {
                    draw_button(out, rect, palette::BUTTON, false);
                    out.text_str(
                        rect.x + 3,
                        rect.y + 3,
                        1,
                        palette::TEXT,
                        if forward { ">" } else { "<" },
                    );
                }
            }
        }
        let counter = format!(
            "{}/{}",
            book.page.min(book.last_page()) + 1,
            book.page_count()
        );
        let grid_w = RECIPE_BOOK_COLS as i32 * RECIPE_BOOK_CELL;
        let x = panel.x + book_layout::GRID_X + grid_w / 2 - text_width(&counter, 1) as i32 / 2;
        out.text_str(
            x,
            panel.y + book_layout::PAGE_Y + 3,
            1,
            palette::TEXT_DARK,
            &counter,
        );
    }

    /// `RecipeBookComponent`'s recipe tooltip: the output name plus whether the
    /// inventory can craft it right now.
    fn draw_recipe_book_tooltip(
        &self,
        viewport_w: f32,
        viewport_h: f32,
        out: &mut UiDrawList,
    ) {
        let (Some(entry), Some((mx, my))) = (
            self.recipe_book_entry_at_pointer(viewport_w, viewport_h),
            self.pointer,
        ) else {
            return;
        };
        let Some((vw, vh)) = viewport_px(viewport_w, viewport_h) else {
            return;
        };
        let status = if entry.craftable {
            tr(self.ui_language, "Craftable", "作成可能")
        } else {
            tr(self.ui_language, "Not craftable", "材料不足")
        };
        let lines = [entry.output_name.as_str(), status];
        let w = lines
            .iter()
            .map(|line| text_width(line, 1) as i32)
            .max()
            .unwrap_or(0)
            + 8;
        let h = lines.len() as i32 * 10 + 4;
        let (x, y) = default_tooltip_origin(vw, vh, mx, my, w, h);
        let rect = UiRect::new(x, y, w.max(1) as u32, h.max(1) as u32);
        draw_frame(out, rect, palette::TOOLTIP_BG, palette::PANEL_BORDER);
        for (index, line) in lines.iter().enumerate() {
            out.text_str(rect.x + 4, rect.y + 2 + index as i32 * 10, 1, palette::TEXT, line);
        }
    }

    fn draw_tooltip(&self, rect: UiRect, viewport_w: f32, viewport_h: f32, out: &mut UiDrawList) {
        let Some(item) = self.tooltip_item() else {
            return;
        };
        draw_frame(out, rect, palette::PANEL, palette::PANEL_BORDER);
        let mut y = rect.y + 3;
        for (text, color) in self.tooltip_display_lines(&item, viewport_w, viewport_h) {
            if y + 8 > rect.bottom() - 2 {
                break;
            }
            let clipped = clip_text(&text, (rect.w as i32 - 6).max(1));
            out.text_shadowed(rect.x + 3, y, 1, color, clipped);
            y += 10;
        }
    }
}

/// `MobEffectInstance.compareTo` — the ordering
/// `EffectRenderingInventoryScreen` stacks its plates in.
///
/// Two long-lived instances (both above
/// [`vm::EFFECT_LONG_DURATION_TICKS`], or both infinite) compare by
/// infiniteness and then by colour; everything else compares infiniteness,
/// ambience and remaining duration first. The colour tie-break
/// (`MobEffect.getColor()`) is not part of the UI row, so the effect registry
/// id stands in for it — the same key the HUD's `Ordering.natural().reverse()`
/// port already uses.
fn compare_effect_instances(a: &LiveStatusEffect, b: &LiveStatusEffect) -> std::cmp::Ordering {
    let (a_infinite, b_infinite) = (
        a.duration_ticks == u32::MAX,
        b.duration_ticks == u32::MAX,
    );
    let both_long = (a.duration_ticks > vm::EFFECT_LONG_DURATION_TICKS
        && b.duration_ticks > vm::EFFECT_LONG_DURATION_TICKS)
        || (a_infinite && b_infinite);
    if both_long {
        return a_infinite
            .cmp(&b_infinite)
            .then_with(|| a.effect_id.cmp(&b.effect_id));
    }
    a_infinite
        .cmp(&b_infinite)
        .then_with(|| a.ambient.cmp(&b.ambient))
        .then_with(|| a.duration_ticks.cmp(&b.duration_ticks))
        .then_with(|| a.effect_id.cmp(&b.effect_id))
}

/// Physical viewport in whole pixels, or `None` when it is degenerate.
fn viewport_px(w: f32, h: f32) -> Option<(i32, i32)> {
    (w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0).then_some((w as i32, h as i32))
}

/// Content-box-local rectangle (no panel origin).
fn local_rect(x: i32, y: i32, w: i32, h: i32) -> UiRect {
    UiRect::new(x, y, w as u32, h as u32)
}

/// GUI-space rectangle at the menu's absolute `(x, y)`.
///
/// Vanilla's slot/button tables are already panel-local `fot` coordinates
/// (`ChestMenu` emits `new Slot(container, i, 8 + col * 18, 18 + row * 18)`),
/// so this is a pure translation by `panel` — adding a content inset here was
/// what pushed every item icon six pixels off its well.
fn content_rect(panel: UiRect, x: i32, y: i32, w: i32, h: i32) -> UiRect {
    let local = local_rect(x, y, w, h);
    UiRect::new(panel.x + local.x, panel.y + local.y, local.w, local.h)
}

/// Blit one named GUI sprite (`widget/*`, `container/*`) when the host atlas
/// carries it; `false` means the caller must paint its vector fallback.
///
/// Every packed widget resolves through this one lookup, so a book page
/// button, an anvil text field and a beacon button cannot disagree about what
/// "the atlas carries it" means.
fn draw_named_sprite(
    out: &mut UiDrawList,
    atlas: Option<&GuiSpriteAtlas>,
    key: &str,
    rect: UiRect,
) -> bool {
    let Some(uv) = atlas.and_then(|atlas| atlas.named_sprite(key)) else {
        return false;
    };
    out.texture_uv(rect, uv);
    true
}

/// `RecipeBookComponent.renderGhostRecipe`'s ghost ingredient: the recipe's item
/// icon in the target input cell under Vanilla's translucent red wash, so a
/// preview is never mistaken for a real stack.
fn draw_recipe_ghost_ingredient(out: &mut UiDrawList, rect: UiRect, item: &str) {
    out.item_icon_str(UiRect::new(rect.x, rect.y, 16, 16), item);
    out.fill_rect(rect, palette::DANGER.with_alpha(0x30));
    out.border_rect(rect, palette::DANGER.with_alpha(0xc0), 1);
}

/// Filled rectangle with a 1-px outline — every menu control, well and card.
fn draw_frame(out: &mut UiDrawList, rect: UiRect, fill: UiColor, border: UiColor) {
    out.fill_rect(rect, fill);
    out.border_rect(rect, border, 1);
}

/// Button face plus its selection ring (2-px highlight when selected).
/// Fill/empty colors for one `DataSlot` bar.
///
/// The vanilla kinds keep the accent pair they already paint, so no vanilla
/// pixel changes; the two runtime kinds carry their own tint so a modded
/// machine's energy and fluid gauges stay tellable apart on the same panel.
fn bar_palette(kind: PropertyBarKind) -> (UiColor, UiColor) {
    let empty = palette::BUTTON_DISABLED;
    match kind {
        PropertyBarKind::Energy => (palette::WARNING, empty),
        PropertyBarKind::Fluid => (palette::AIR, empty),
        _ => (palette::ACCENT, empty),
    }
}

/// Direction one vanilla millisecond/duration bar fills in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BarFillAxis {
    /// Left to right: the furnace cook arrow (`(79, 34, l+1, 16)`) and the
    /// brewing fuel gauge (`(60, 44, n, 4)`).
    Rightward,
    /// Bottom to top: the furnace lit flame, `blit(x+56, y+36+(14-k), …)`.
    Upward,
    /// Top to bottom: the brewing bubble column, `blit(x+97, y+16, 9, p)`.
    Downward,
}

/// Fill colour and growth direction of the bar kinds vanilla paints as a
/// partial sprite blit. `None` for gauges vanilla has no pixel fill for
/// (modded energy/fluid, the enchant cost readouts).
fn vanilla_bar_fill(kind: PropertyBarKind) -> Option<(BarFillAxis, UiColor)> {
    match kind {
        // The lit flame and the cook arrow both fill with the sprite's opaque
        // white; `palette::TEXT` is that same `#FFFFFF`.
        PropertyBarKind::Flame => Some((BarFillAxis::Upward, palette::TEXT)),
        PropertyBarKind::Arrow => Some((BarFillAxis::Rightward, palette::TEXT)),
        // The bubble column's water fill and the fuel gauge's flame fill reuse
        // the vanilla air and hunger tokens rather than new literals.
        PropertyBarKind::Bubbles => Some((BarFillAxis::Downward, palette::AIR)),
        PropertyBarKind::Fuel => Some((BarFillAxis::Rightward, palette::HUNGER)),
        _ => None,
    }
}

/// Fraction of `rect` the vanilla fill covers, in the bar's own growth
/// direction. `None` while the fraction covers no whole pixel.
fn bar_fill_span(rect: UiRect, axis: BarFillAxis, fraction: f32) -> Option<UiRect> {
    let fraction = fraction.clamp(0.0, 1.0);
    match axis {
        BarFillAxis::Rightward => {
            let w = (rect.w as f32 * fraction).round() as u32;
            (w > 0).then(|| UiRect::new(rect.x, rect.y, w.min(rect.w), rect.h))
        }
        BarFillAxis::Upward => {
            let h = (rect.h as f32 * fraction).round() as u32;
            (h > 0).then(|| {
                let h = h.min(rect.h);
                UiRect::new(rect.x, rect.bottom() - h as i32, rect.w, h)
            })
        }
        BarFillAxis::Downward => {
            let h = (rect.h as f32 * fraction).round() as u32;
            (h > 0).then(|| UiRect::new(rect.x, rect.y, rect.w, h.min(rect.h)))
        }
    }
}

fn draw_button(out: &mut UiDrawList, rect: UiRect, face: UiColor, selected: bool) {
    out.fill_rect(rect, face);
    let (border, thickness) = if selected {
        (palette::BUTTON_BORDER_HOVER, 2)
    } else {
        (palette::BUTTON_BORDER, 1)
    };
    out.border_rect(rect, border, thickness);
}

/// Enabled/gated button face; `gated` keeps the vanilla disabled grey.
fn button_face(enabled: bool) -> UiColor {
    if enabled { palette::BUTTON } else { palette::BUTTON_DISABLED }
}

// ---------------------------------------------------------------------------
// `AnvilScreen`'s repair-cost footer colours
// ---------------------------------------------------------------------------

/// `AnvilScreen.renderLabels`' payable repair cost, `8453920` (`0x80FF20`).
pub const ANVIL_COST_AFFORDABLE: UiColor = UiColor::rgb(0x80, 0xff, 0x20);

/// `AnvilScreen.renderLabels`' refused repair cost, `16736352` (`0xFF6060`) —
/// the colour of both "Too Expensive!" and a cost the player cannot pay.
pub const ANVIL_COST_TOO_EXPENSIVE: UiColor = UiColor::rgb(0xff, 0x60, 0x60);

/// The cost label's backing box, `1325400064` (`0x4F000000`): 31 % black, so
/// the label stays readable over the anvil panel and the item art behind it.
pub const ANVIL_COST_BACKING: UiColor = UiColor::rgba(0, 0, 0, 0x4f);

/// `EnchantmentScreen`'s level-requirement colour while the row is offered,
/// `0x80FF20` — the same green `AnvilScreen` prints an affordable cost in.
pub const ENCHANT_COST_ENABLED: UiColor = ANVIL_COST_AFFORDABLE;

/// `EnchantmentScreen`'s level-requirement colour for a row the player cannot
/// afford, `0x407F10`.
pub const ENCHANT_COST_DISABLED: UiColor = UiColor::rgb(0x40, 0x7f, 0x10);

/// `EnchantmentScreen`'s offer-number ink, `6839882` (`0x685E4A`).
pub const ENCHANT_BADGE_INK: UiColor = UiColor::rgb(0x68, 0x5e, 0x4a);

// ---------------------------------------------------------------------------
// `GuiGraphics.renderItemDecorations` — the one item-decoration painter
// ---------------------------------------------------------------------------

/// `GuiGraphics.renderItemDecorations` durability background: the bytecode
/// fills the 13×2 backing with `-16777216` (`0xFF000000`, opaque black).
pub const ITEM_DURABILITY_BAR_BACKGROUND: UiColor = UiColor::rgb(0, 0, 0);

/// One stack's [`render_item_decorations`] inputs.
///
/// Mirrors the `ItemStack` queries `GuiGraphics.renderItemDecorations`
/// (`fhz.a(fhx, cuq, int, int, String)`, bytecode 0–279) makes — `getCount`
/// (`cuq.H`), the `getCount() == 1` suppression, `isBarVisible` (`cuq.m`) via
/// `getDamageValue`/`getMaxDamage` (`cuq.n`/`cuq.o`) — plus the cooldown
/// fraction its caller resolves from `ItemCooldowns`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ItemDecorations<'a> {
    /// `ItemStack.getCount()` (`cuq.H`).
    pub count: u8,
    /// `drawString` override. Vanilla passes one only for the QUICK_CRAFT
    /// "exceeds max" marker (`fot.a(fhz, crq)`, 244–261), and a `Some` forces
    /// the label even at count 1 (bytecode 15–28).
    pub label: Option<&'a str>,
    /// `ItemStack.getDamageValue()` (`cuq.n`); damage, not remaining
    /// durability. See [`UiItemStack::damage_value`].
    pub damage: i32,
    /// `ItemStack.getMaxDamage()` (`cuq.o`); `0` = not damageable.
    pub max_damage: i32,
    /// `ItemCooldowns.getCooldownPercent` of the stack's item — `1.0` right
    /// after a use, `0.0` (or `None`) once it is ready again.
    pub cooldown: Option<f32>,
}

impl<'a> ItemDecorations<'a> {
    /// Decorations of a container-slot record.
    pub fn of_stack(stack: &UiItemStack) -> Self {
        Self {
            count: stack.count,
            label: None,
            damage: stack.damage_value(),
            max_damage: stack.max_durability,
            cooldown: None,
        }
    }

    /// Attach the live cooldown fraction of the stack's item.
    pub fn with_cooldown(mut self, fraction: Option<f32>) -> Self {
        self.cooldown = fraction;
        self
    }
}

/// `Item.isBarVisible` (`cul.d(cuq)` → `cuq.m()`): damageable **and** damaged.
///
/// `cuq.m()` is `isDamageableItem() && getDamageValue() > 0`, and
/// `getDamageValue()` is itself clamped into `0..=max`, so the clamp lives
/// here for callers that pass a raw counter.
pub fn vanilla_bar_visible(damage: i32, max_damage: i32) -> bool {
    max_damage > 0 && damage.clamp(0, max_damage) > 0
}

/// `Item.getBarWidth` (`cul.e(cuq)`, bytecode 0–28).
///
/// `Mth.clamp(Math.round(13.0f - (float)damage * 13.0f / (float)maxDamage),
/// 0, 13)` — `Math.round(float)` is `floor(x + 0.5f)`, *not* Rust's
/// half-away-from-zero `f32::round`; the two disagree on the `-0.5` step a
/// counter beyond `maxDamage` produces.
pub fn vanilla_durability_bar_width(damage: i32, max_damage: i32) -> u32 {
    debug_assert!(max_damage > 0, "callers gate the bar on a positive max");
    if max_damage <= 0 {
        return 0;
    }
    let damage = damage.clamp(0, max_damage);
    let raw = 13.0 - damage as f32 * 13.0 / max_damage as f32;
    (raw + 0.5).floor().clamp(0.0, 13.0) as u32
}

/// `Item.getBarColor` (`cul.f(cuq)`, bytecode 0–31).
///
/// `Mth.hsvToRgb(max(0.0f, (maxDamage - damage) / maxDamage) / 3.0f, 1.0f,
/// 1.0f)`: a six-sector HSV sweep from green at full through yellow at half
/// to red at empty — not a linear red/green channel ramp. The returned colour
/// is opaque because `renderItemDecorations` ORs `0xFF000000` into it (163).
pub fn vanilla_durability_bar_color(damage: i32, max_damage: i32) -> UiColor {
    debug_assert!(max_damage > 0, "callers gate the bar on a positive max");
    if max_damage <= 0 {
        return ITEM_DURABILITY_BAR_BACKGROUND;
    }
    let damage = damage.clamp(0, max_damage);
    let remaining = ((max_damage - damage) as f32 / max_damage as f32).max(0.0);
    let (r, g, b) = mth_hsv_to_rgb(remaining / 3.0, 1.0, 1.0);
    UiColor::rgb(r, g, b)
}

/// `Mth.hsvToRgb(float, float, float, int)` (`ayo.a(FFFI)`, bytecode 0–235) as
/// reached through `Mth.hsvToRgb(h, s, v)` = `hsvToRgb(h, s, v, 0)`
/// (`ayo.h(FFF)`, 0–7).
fn mth_hsv_to_rgb(hue: f32, saturation: f32, value: f32) -> (u8, u8, u8) {
    // Java truncates `(int)(hue * 6.0f)`, tableswitches on that `% 6`, and
    // subtracts the *modded* sector back out for the fractional offset
    // (bytecode 5–9 and 16–20). It throws for anything outside `0..=5`, but
    // `getBarColor` clamps `remaining` at `max(0.0f, …)` first, so only
    // sectors `0..=2` are reachable; `rem_euclid` keeps the port total.
    let scaled = hue * 6.0;
    let sector = (scaled as i32).rem_euclid(6);
    let f = scaled - sector as f32;
    let low = value * (1.0 - saturation);
    let falling = value * (1.0 - f * saturation);
    let rising = value * (1.0 - (1.0 - f) * saturation);
    let (r, g, b) = match sector {
        0 => (value, rising, low),
        1 => (falling, value, low),
        2 => (low, value, rising),
        3 => (low, falling, value),
        4 => (rising, low, value),
        _ => (value, low, falling),
    };
    // `Mth.clamp((int)(channel * 255.0f), 0, 255)` — truncation, not rounding.
    let channel = |v: f32| (v.clamp(0.0, 1.0) * 255.0) as u8;
    (channel(r), channel(g), channel(b))
}

/// Vanilla item-cooldown curtain over a `16 × gui_px` icon.
///
/// `renderItemDecorations` 171–272 computes `Mth.floor(16.0f * (1.0f - f))`
/// from the icon top and `Mth.ceil(16.0f * f)` as its height, then fills
/// `[x, top, x + 16, top + height]` with `2147483647` (`0x7FFFFFFF`).
///
/// [`crate::vanilla_widgets::item_cooldown_curtain`] is the older,
/// unscaled/truncating copy of this geometry; this function is the one the
/// decoration painter uses so containers, the carried stack and any future
/// hotbar consumer share bytecode-exact offsets.
pub fn vanilla_item_cooldown_curtain(icon: UiRect, gui_px: u32, fraction: f32) -> Option<UiRect> {
    if !fraction.is_finite() || fraction <= 0.0 {
        return None;
    }
    let px = gui_px.max(1);
    let span = 16.0 * px as f32;
    let top = icon.y + (span * (1.0 - fraction.min(1.0))).floor() as i32;
    let bottom = top + (span * fraction.min(1.0)).ceil() as i32;
    (bottom > top).then(|| UiRect::new(icon.x, top, 16 * px, (bottom - top) as u32))
}

/// Vanilla `GuiGraphics.renderItemDecorations`
/// (`fhz.a(fhx, cuq, int, int, String)`, bytecode 0–279) — the single painter
/// behind every slot, carried and hotbar stack.
///
/// `icon` is the 16×16 `renderItem` origin (`Slot.x`/`Slot.y`,
/// `HotbarLayout`'s icon rect) — never a slot well or a hotbar cell. `gui_px`
/// is how many draw-list units one GUI pixel spans: `1` for
/// [`ContainerScreenState`], whose rects are logical until
/// [`GuiSpace::to_device_rect`], and the GUI scale for a caller already in
/// device pixels. Paint order is the bytecode's own: count (59–90), durability
/// bar (91–168), cooldown curtain (171–272).
pub fn render_item_decorations(
    out: &mut UiDrawList,
    icon: UiRect,
    gui_px: u32,
    decorations: &ItemDecorations<'_>,
) {
    let px = gui_px.max(1);
    let unit = px as i32;
    // 15–28: `if (stack.getCount() == 1 && label == null) return;`
    if decorations.count != 1 || decorations.label.is_some() {
        // 59–90: `drawString(font, label, x + 19 - 2 - font.width(label),
        // y + 6 + 3, 0xFFFFFF, shadow = true)`.
        //
        // `count` is a `u8`, so its decimal form is three ASCII bytes at most
        // and never needs an owned `String`: the digit buffer is stack-local
        // and `text_shadowed_str` copies into the draw list's string pool.
        // A container renders every slot each frame, so the per-slot
        // `to_string()`/`to_owned()` pair used to be two heap allocations per
        // occupied slot per frame.
        let mut digits = [0u8; 3];
        let mut start = digits.len();
        let mut rest = decorations.count;
        loop {
            start -= 1;
            digits[start] = b'0' + rest % 10;
            rest /= 10;
            if rest == 0 {
                break;
            }
        }
        let counted = std::str::from_utf8(&digits[start..]).unwrap_or("");
        let label = decorations.label.unwrap_or(counted);
        let width = text_width(label, px) as i32;
        out.text_shadowed_str(
            icon.x + 17 * unit - width,
            icon.y + 9 * unit,
            px,
            palette::TEXT,
            label,
        );
    }
    // 91–121: `if (stack.isBarVisible())`.
    if vanilla_bar_visible(decorations.damage, decorations.max_damage) {
        let width = vanilla_durability_bar_width(decorations.damage, decorations.max_damage);
        let (x, y) = (icon.x + 2 * unit, icon.y + 13 * unit);
        // 122–144: the 13×2 `0xFF000000` backing.
        out.fill_rect(
            UiRect::new(x, y, 13 * px, 2 * px),
            ITEM_DURABILITY_BAR_BACKGROUND,
        );
        // 145–168: `barWidth × 1` of `Item.getBarColor | 0xFF000000`. A zero
        // width spans no pixels in `fill`, so it emits no command.
        if width > 0 {
            out.fill_rect(
                UiRect::new(x, y, width * px, px),
                vanilla_durability_bar_color(decorations.damage, decorations.max_damage),
            );
        }
    }
    // 171–272: the cooldown curtain, tinted `0x7FFFFFFF`.
    if let Some(curtain) = decorations
        .cooldown
        .and_then(|fraction| vanilla_item_cooldown_curtain(icon, px, fraction))
    {
        out.fill_rect(curtain, ITEM_COOLDOWN_TINT);
    }
}

/// Single-glyph mark of a namespaced pattern id (`minecraft:base` -> `B`).
fn pattern_mark(pattern: &str) -> String {
    pattern
        .rsplit(':')
        .next()
        .and_then(|path| path.chars().next())
        .unwrap_or('?')
        .to_ascii_uppercase()
        .to_string()
}

/// Vanilla arrow at content-box `(x, y, w, h)`.
fn draw_station_arrow(out: &mut UiDrawList, panel: UiRect, r: (i32, i32, i32, i32), filled: bool) {
    draw_vanilla_arrow(out, content_rect(panel, r.0, r.1, r.2, r.3), filled);
}

/// Content-box station caption, localized through [`tr`].
fn draw_station_caption(
    out: &mut UiDrawList,
    panel: UiRect,
    (x, y): (i32, i32),
    lang: UiLang,
    color: UiColor,
    en: &'static str,
    ja: &'static str,
) {
    let (px, py) = (panel.x + x, panel.y + y);
    out.text_str(px, py, 1, color, tr(lang, en, ja));
}

/// Paged recipe/pattern selector grid: `cols × rows` cells at a fixed pitch,
/// addressed row-major from `scroll_row * cols` so scrolling moves whole rows.
#[derive(Clone, Copy)]
struct RecipeGrid {
    x: i32,
    y: i32,
    cell_w: i32,
    cell_h: i32,
    cols: usize,
    rows: usize,
    label: &'static str,
}

impl RecipeGrid {
    const LOOM: Self = Self { x: 60, y: 13, cell_w: 14, cell_h: 14, cols: 4, rows: 4, label: "pattern" };
    const STONECUTTER: Self =
        Self { x: 52, y: 14, cell_w: 16, cell_h: 18, cols: 4, rows: 3, label: "recipe" };

    /// Content-box rect of the cell at `(col, row)`.
    fn cell_rect(self, panel: UiRect, col: usize, row: usize) -> UiRect {
        let (x, y) = (self.x + col as i32 * self.cell_w, self.y + row as i32 * self.cell_h);
        content_rect(panel, x, y, self.cell_w, self.cell_h)
    }

    /// Entry index of the cell under a content-box point, when in range.
    fn index_at(self, lx: i32, ly: i32, scroll_row: usize, len: usize) -> Option<usize> {
        let (w, h) = (self.cell_w * self.cols as i32, self.cell_h * self.rows as i32);
        if !(self.x..self.x + w).contains(&lx) || !(self.y..self.y + h).contains(&ly) {
            return None;
        }
        let (col, row) = ((lx - self.x) / self.cell_w, (ly - self.y) / self.cell_h);
        let index = scroll_row * self.cols + (row * self.cols as i32 + col) as usize;
        (index < len).then_some(index)
    }

    /// Button rects for every visible, in-range entry.
    fn buttons(self, panel: UiRect, scroll_row: usize, len: usize) -> Vec<UiButtonRect> {
        let mut buttons = Vec::new();
        for row in 0..self.rows {
            for col in 0..self.cols {
                let index = scroll_row * self.cols + row * self.cols + col;
                if index < len {
                    let rect = self.cell_rect(panel, col, row);
                    buttons.push(UiButtonRect { id: index as i32, rect, label: self.label });
                }
            }
        }
        buttons
    }

    /// Scrollbar thumb beside the grid: dormant while one page covers `len`,
    /// then advanced `travel` px per scrolled row.
    fn draw_scroll_thumb(
        self,
        out: &mut UiDrawList,
        panel: UiRect,
        scroll_row: usize,
        len: usize,
        (x, y, travel): (i32, i32, i32),
    ) {
        if len <= self.cols * self.rows {
            return;
        }
        let max_row = len.div_ceil(self.cols).saturating_sub(self.rows);
        let thumb_y = y + (scroll_row * travel as usize / max_row.max(1)) as i32;
        out.fill_rect(content_rect(panel, x, thumb_y, 1, 12), palette::ACCENT);
    }
}


impl ContainerScreenState {
    /// Menu-specific interactive controls (rename field, beacon picker,
    /// villager trade list) drawn above the static station chrome.
    fn draw_workstation_controls(
        &self,
        panel: UiRect,
        skinned: bool,
        atlas: Option<&GuiSpriteAtlas>,
        out: &mut UiDrawList,
    ) {
        match self.schema.menu_id {
            // The rename field carries the player's own text and the beacon
            // picker its own button faces; both are real widgets, not texture
            // stand-ins, so they paint over the panel too.
            8 => self.draw_rename_field(panel, atlas, out),
            9 => self.draw_beacon_picker(panel, atlas, out),
            19 => self.draw_merchant_offers(panel, skinned, out),
            _ => {}
        }
    }

    /// `AnvilScreen`'s rename field and its repair-cost footer.
    ///
    /// `renderBg` blits `container/anvil/text_field` — `text_field_disabled`
    /// while slot 0 is empty — at [`vm::ANVIL_TEXT_FIELD_SPRITE`], and the
    /// `EditBox` inside it paints its value at its own origin because vanilla
    /// clears the box's border. Both halves come from `vanilla_metrics`, so
    /// the hit test and the art cannot drift apart.
    fn draw_rename_field(
        &self,
        panel: UiRect,
        atlas: Option<&GuiSpriteAtlas>,
        out: &mut UiDrawList,
    ) {
        let (sx, sy, sw, sh) = vm::ANVIL_TEXT_FIELD_SPRITE;
        let sprite = content_rect(panel, sx, sy, sw, sh);
        let slot_filled = self.slots.first().is_some_and(|stack| !stack.is_empty());
        let key = if slot_filled {
            "container/anvil/text_field"
        } else {
            "container/anvil/text_field_disabled"
        };
        if !draw_named_sprite(out, atlas, key, sprite) {
            // No jar sprite: keep the field legible with the vector box.
            let border = if self.rename_focused {
                palette::TEXT_FOCUSED
            } else {
                palette::TEXT_DIM
            };
            draw_frame(out, sprite, palette::TOOLTIP_BG, border);
        }
        let (ex, ey, ew, _) = vm::ANVIL_TEXT_FIELD_EDIT;
        let field = content_rect(panel, ex, ey, ew, 9);
        let mut text = clip_text(&self.rename_text, ew.saturating_sub(4));
        if self.rename_focused && text_width(&text, 1) + 4 <= ew as u32 {
            text.push('|');
        }
        out.text(field.x, field.y, 1, palette::TEXT, text);
        self.draw_repair_cost(panel, out);
    }

    /// `AnvilScreen.renderLabels`' repair-cost footer: right-aligned at
    /// `imageWidth - 8 - width`, `y = 69`, over a `#4F000000` backing box, in
    /// `#80FF20` while the player can pay and `#FF6060` when the anvil refuses.
    fn draw_repair_cost(&self, panel: UiRect, out: &mut UiDrawList) {
        let cost = self.property(0);
        if cost <= 0 {
            // `if (k > 0)` — a free repair draws no label at all.
            return;
        }
        let too_expensive = cost >= 40 && !self.has_infinite_materials;
        let affordable = self.has_infinite_materials
            || self
                .player_experience_level
                .is_none_or(|lvl| lvl >= i32::from(cost));
        let (label, color) = if too_expensive {
            (
                tr(self.ui_language, "Too Expensive!", "高すぎます！").to_owned(),
                ANVIL_COST_TOO_EXPENSIVE,
            )
        } else {
            (
                format!(
                    "{}: {cost}",
                    tr(self.ui_language, "Repair Cost", "修理コスト")
                ),
                if affordable {
                    ANVIL_COST_AFFORDABLE
                } else {
                    ANVIL_COST_TOO_EXPENSIVE
                },
            )
        };
        let panel_w = panel.w as i32;
        let text = clip_text(&label, panel_w - vm::ANVIL_COST_LABEL_RIGHT_INSET - 4);
        let text_w = text_width(&text, 1) as i32;
        let (bx, by, bw, bh) = vm::anvil_cost_box(panel_w, text_w);
        out.fill_rect(content_rect(panel, bx, by, bw, bh), ANVIL_COST_BACKING);
        out.text(
            panel.x + vm::anvil_cost_label_x(panel_w, text_w),
            panel.y + vm::ANVIL_COST_LABEL_Y,
            1,
            color,
            text,
        );
    }

    /// Whether a beacon picker cell is the current synced choice.
    fn beacon_control_selected(&self, cell: BeaconCell) -> bool {
        match cell.power {
            Some(power) if !cell.secondary => self.beacon_primary == Some(power.wire_id()),
            Some(power) => self.beacon_secondary == Some(power.wire_id()),
            // The mirror cell is "selected" once the secondary slot is set.
            None => self.beacon_secondary.is_some(),
        }
    }

    /// The atlas key of one power cell's `container/beacon/button*` sprite.
    ///
    /// `BeaconScreen.updateButtons` swaps three sprites per cell: the disabled
    /// face below the cell's pyramid tier, the highlighted face under the
    /// pointer, and the selected face once the cell holds the synced effect.
    fn beacon_cell_sprite_key(enabled: bool, hovered: bool, selected: bool) -> &'static str {
        if !enabled {
            "container/beacon/button_disabled"
        } else if selected {
            "container/beacon/button_selected"
        } else if hovered {
            "container/beacon/button_highlighted"
        } else {
            "container/beacon/button"
        }
    }

    /// Tier-gated beacon effect picker plus confirm/cancel footer (`BeaconScreen.renderWidget`).
    fn draw_beacon_picker(
        &self,
        panel: UiRect,
        atlas: Option<&GuiSpriteAtlas>,
        out: &mut UiDrawList,
    ) {
        let lang = self.ui_language;
        let level = self.property(0).clamp(0, 4);
        let primary_power = self
            .beacon_primary
            .and_then(|id| BeaconPower::ALL.into_iter().find(|p| p.wire_id() == id));
        for cell in &BEACON_CELLS {
            let enabled = level >= cell.tier;
            let (x, y) = cell.origin();
            let rect = content_rect(panel, x, y, vm::BEACON_CELL_W, vm::BEACON_CELL_H);
            let selected = self.beacon_control_selected(*cell);
            let hovered = enabled && self.pointer.is_some_and(|(px, py)| rect.contains(px, py));
            let key = Self::beacon_cell_sprite_key(enabled, hovered, selected);
            if !draw_named_sprite(out, atlas, key, rect) {
                draw_button(out, rect, button_face(enabled), selected);
            }
            let icon_rect = UiRect::new(
                rect.x + vm::BEACON_ICON_INSET,
                rect.y + vm::BEACON_ICON_INSET,
                vm::BEACON_ICON_SIZE as u32,
                vm::BEACON_ICON_SIZE as u32,
            );
            let icon_power = cell.power.or(primary_power).unwrap_or(BeaconPower::Speed);
            let effect_slug = icon_power.vanilla_id().trim_start_matches("minecraft:");
            let icon_key = format!("mob_effect/{effect_slug}");
            if !draw_named_sprite(out, atlas, &icon_key, icon_rect) {
                let color = if enabled {
                    palette::TEXT_DARK
                } else {
                    palette::BUTTON_DISABLED_TEXT
                };
                let short = tr(lang, cell.label.0, cell.label.1);
                out.text(rect.x + 2, rect.y + 7, 1, color, clip_text(short, 18));
            }
        }
        let confirm = self.beacon_confirm_enabled();
        let footer = [
            (vm::BEACON_CONFIRM_CELL, "container/beacon/confirm", "OK", "決", palette::ACCENT, confirm),
            (vm::BEACON_CANCEL_CELL, "container/beacon/cancel", "X", "×", palette::DANGER, true),
        ];
        for ((x, y, w, h), icon_key, en, ja, color, enabled) in footer {
            let rect = content_rect(panel, x, y, w, h);
            let hovered = enabled && self.pointer.is_some_and(|(px, py)| rect.contains(px, py));
            let bg_key = Self::beacon_cell_sprite_key(enabled, hovered, false);
            if !draw_named_sprite(out, atlas, bg_key, rect) {
                draw_button(out, rect, button_face(enabled), false);
            }
            let icon_rect = UiRect::new(
                rect.x + vm::BEACON_ICON_INSET,
                rect.y + vm::BEACON_ICON_INSET,
                vm::BEACON_ICON_SIZE as u32,
                vm::BEACON_ICON_SIZE as u32,
            );
            if !draw_named_sprite(out, atlas, icon_key, icon_rect) {
                let fg = if enabled { color } else { palette::BUTTON_DISABLED_TEXT };
                out.text(rect.x + 4, rect.y + 7, 1, fg, tr(lang, en, ja));
            }
        }
    }

    /// `EffectRenderingInventoryScreen.render`: the active-effect column docked
    /// at `leftPos + imageWidth + 2`.
    ///
    /// Vanilla paints one plate per instance — the 120×32
    /// `container/inventory/effect_background_large` while the strip is at
    /// least 120 px wide, the 32×32 `…_small` from 32 px — then the 18×18
    /// `mob_effect/*` icon at `(+6, +7)` of a wide plate and `(+7, +7)` of a
    /// narrow one, and in the wide layout only the `getEffectName` /
    /// `formatDuration` text pair at `+28` and `+6` / `+16`. Fewer than 32 px
    /// of strip paint nothing: 1.21.1 has no left-dock fallback.
    fn draw_effect_column(
        &self,
        panel: UiRect,
        viewport_w: i32,
        atlas: Option<&GuiSpriteAtlas>,
        out: &mut UiDrawList,
    ) {
        if self.active_effects.is_empty() {
            return;
        }
        // `Ordering.natural().sortedCopy(player.getActiveEffects())`.
        let mut ordered: Vec<&LiveStatusEffect> = self.active_effects.iter().collect();
        ordered.sort_by(|a, b| compare_effect_instances(a, b));
        let x = panel.right() + vm::EFFECT_COLUMN_GAP;
        let strip = viewport_w - x;
        if strip < vm::EFFECT_COLUMN_MIN_WIDTH {
            return;
        }
        let wide = strip >= vm::EFFECT_COLUMN_WIDE_MIN_WIDTH;
        let (plate_w, plate_h) = if wide {
            vm::EFFECT_PLATE_WIDE
        } else {
            vm::EFFECT_PLATE_SMALL
        };
        let plate_key = if wide {
            gui_sprite_ids::EFFECT_BACKGROUND_LARGE
        } else {
            gui_sprite_ids::EFFECT_BACKGROUND_SMALL
        };
        let icon_x = if wide {
            vm::EFFECT_ICON_WIDE_INSET_X
        } else {
            vm::EFFECT_ICON_SMALL_INSET_X
        };
        let step = vm::effect_row_step(ordered.len());
        let mut y = panel.y;
        for effect in &ordered {
            let plate = UiRect::new(x, y, plate_w as u32, plate_h as u32);
            match atlas.and_then(|atlas| atlas.named_sprite(plate_key)) {
                Some(sprite) => out.texture_uv(plate, sprite),
                // Without the jar plate the row would be invisible chrome; a
                // plain frame keeps the icon and the text legible.
                None => {
                    out.fill_rect(plate, palette::PANEL);
                    out.border_rect(plate, palette::PANEL_BORDER, 1);
                }
            }
            let icon = UiRect::new(
                x + icon_x,
                y + vm::EFFECT_ICON_INSET_Y,
                vm::EFFECT_ICON as u32,
                vm::EFFECT_ICON as u32,
            );
            let key = effect.icon_sprite_key();
            match atlas.and_then(|atlas| atlas.named_sprite(&key)) {
                Some(sprite) => out.texture_uv(icon, sprite),
                // Unbound icon: the beneficial/harmful swatch, the same
                // fallback the HUD plate uses, so the row never shows a hole.
                None => {
                    let swatch = if effect.beneficial {
                        palette::EFFECT_BENEFICIAL
                    } else {
                        palette::EFFECT_HARMFUL
                    };
                    out.fill_rect(icon, swatch);
                }
            }
            if wide {
                out.text(
                    x + vm::EFFECT_LABEL_X,
                    y + vm::EFFECT_LABEL_NAME_Y,
                    1,
                    palette::EFFECT_LABEL_NAME,
                    effect.display_name.clone(),
                );
                out.text(
                    x + vm::EFFECT_LABEL_X,
                    y + vm::EFFECT_LABEL_DURATION_Y,
                    1,
                    palette::EFFECT_LABEL_DURATION,
                    format_tick_duration(effect.duration_ticks, self.effect_tick_rate),
                );
            }
            y += step;
        }
    }

    /// Scrolled villager trade rows, their level chip and XP progress bar.
    ///
    /// The trade stacks, their costs and `MerchantScreen`'s `Level n` line are
    /// data no texture carries. The row frames, the `→` glyph and the
    /// out-of-stock `X` are the no-skin fallback's stand-ins for
    /// `container/villager`'s offer wells and the red cross its
    /// `TradeOfferButton` blits, so the skinned path drops them.
    fn draw_merchant_offers(&self, panel: UiRect, skinned: bool, out: &mut UiDrawList) {
        let (px, py) = (panel.x, panel.y);
        let first = self.merchant_scroll_offset.min(self.merchant_offers.len());
        for row in 0..7 {
            let index = first + row;
            let Some(offer) = self.merchant_offers.get(index) else {
                continue;
            };
            let rect = content_rect(panel, 8, 18 + row as i32 * 16, 96, 16);
            let selected = self.selected_trade_index == Some(index);
            if selected {
                out.fill_rect(rect, palette::SLOT_HOVER);
            }
            if !skinned {
                let border = if selected { palette::BUTTON_BORDER_HOVER } else { palette::SEPARATOR };
                out.border_rect(rect, border, 1);
            }
            let (x, y) = (rect.x, rect.y);
            out.item_icon_str(UiRect::new(x + 2, y + 2, 11, 11), &offer.input1);
            if let Some(input2) = &offer.input2 {
                out.item_icon_str(UiRect::new(x + 17, y + 2, 11, 11), input2);
            }
            if !skinned {
                out.text_str(x + 30, y + 3, 1, palette::TEXT_DARK, "→");
            }
            out.item_icon_str(UiRect::new(x + 41, y + 2, 11, 11), &offer.output);
            // A discounted trade shows `original>effective` with the old price
            // struck through.
            let discounted = offer.effective_cost < offer.original_cost;
            let cost = if discounted {
                format!("{}>{}", offer.original_cost, offer.effective_cost)
            } else {
                offer.effective_cost.to_string()
            };
            let color = if discounted { palette::ACCENT } else { palette::TEXT_DARK };
            out.text(x + 55, y + 8, 1, color, clip_text(&cost, 40));
            if discounted {
                let line_w = text_width(&offer.original_cost.to_string(), 1).min(20);
                out.fill_rect(UiRect::new(x + 55, y + 11, line_w, 1), palette::DANGER);
            }
            if offer.out_of_stock && !skinned {
                out.text_str(rect.right() - 8, y + 3, 1, palette::DANGER, "X");
            }
        }
        out.text(px + 108, py + 14, 1, palette::TEXT_DARK, format!("Level {}", self.property(1).clamp(1, 5)));
        let bar = content_rect(panel, 108, 26, 96, 5);
        let frac = f32::from(self.property(2)).clamp(0.0, 1.0);
        out.progress_bar(bar, frac, palette::XP, palette::BUTTON_DISABLED, palette::PANEL_BORDER);
    }

    /// Static station artwork: arrows, captions, dividers and station cards.
    /// Every offset is content-box local.
    fn draw_station_chrome(
        &self,
        panel: UiRect,
        skinned: bool,
        atlas: Option<&GuiSpriteAtlas>,
        out: &mut UiDrawList,
    ) {
        // Every jar station texture already carries the vector this block used
        // to redraw — `container/furnace`'s flame and arrow outlines,
        // `container/brewing_stand`'s pipes, `container/loom`'s "Pattern"
        // lettering, `container/hopper` and `container/shulker_box`'s frames —
        // so the arrows, dividers and captions below are strictly the no-skin
        // fallback. Over a loaded panel they only obscured that artwork.
        if !skinned {
            self.draw_vector_station_chrome(panel, out);
        }
        // The data-bearing overlays survive the panel: the enchant clue rows,
        // the loom banner preview, the smithing result and the two recipe
        // scroll thumbs carry values no texture can.
        match self.schema.menu_id {
            13 => self.draw_enchant_chrome(panel, skinned, atlas, out),
            18 => self.draw_loom_chrome(panel, skinned, out),
            21 => self.draw_smithing_chrome(panel, skinned, out),
            24 => self.draw_stonecutter_chrome(panel, skinned, out),
            _ => {}
        }
    }

    /// Invented station chrome for the no-skin fallback: dividers, arrows and
    /// English/Japanese captions over the vector panel.
    fn draw_vector_station_chrome(&self, panel: UiRect, out: &mut UiDrawList) {
        let lang = self.ui_language;
        let (px, py) = (panel.x, panel.y);
        match self.schema.menu_id {
            0..=5 => {
                let divider_y = py + 29 + (self.schema.menu_id + 1) as i32 * SLOT_SIZE;
                let width = panel.w.saturating_sub(16);
                out.fill_rect(UiRect::new(px + 4, divider_y, width, 1), palette::SEPARATOR);
            }
            6 => {
                draw_station_arrow(out, panel, (94, 26, 22, 18), true);
                draw_station_caption(out, panel, (92, 46), lang, palette::TEXT_DIM, "DISPENSER", "発射装置");
            }
            7 => self.draw_crafter_chrome(panel, out),
            8 => draw_station_arrow(out, panel, (104, 43, 20, 18), true),
            9 => draw_station_caption(out, panel, (58, 103), lang, palette::TEXT_DIM, "Payment", "支払い"),
            10 | 14 | 22 => {
                draw_station_arrow(out, panel, (80, 33, 20, 18), true);
                draw_station_caption(out, panel, (77, 55), lang, palette::TEXT_DIM, "COOK", "調理");
            }
            11 => {
                draw_station_caption(out, panel, (34, 73), lang, palette::TEXT_DIM, "BREW", "醸造");
                draw_station_arrow(out, panel, (77, 34, 16, 14), true);
            }
            12 => {
                draw_station_arrow(out, panel, (91, 26, 22, 18), true);
                draw_station_caption(out, panel, (91, 46), lang, palette::TEXT_DIM, "CRAFT", "作成");
            }
            15 => draw_station_arrow(out, panel, (77, 26, 34, 24), false),
            16 => draw_station_caption(out, panel, (8, 5), lang, palette::TEXT_DARK, "HOPPER", "ホッパー"),
            19 => draw_station_caption(out, panel, (108, 4), lang, palette::TEXT_DARK, "Villager Trades", "村人取引"),
            20 => draw_station_caption(out, panel, (100, 5), lang, palette::TEXT_DARK, "SHULKER BOX", "シュルカー"),
            23 => {
                draw_station_caption(out, panel, (93, 20), lang, palette::TEXT_DARK, "MAP PREVIEW", "地図");
                out.border_rect(content_rect(panel, 92, 34, 50, 38), palette::PANEL_BORDER, 1);
                out.text_str(px + 104, py + 48, 1, palette::ACCENT, tr(lang, "MAP", "地図"));
            }
            _ => {}
        }
    }

    /// Crafter trigger arrow, its state frame and the TRIGGERED/IDLE caption.
    fn draw_crafter_chrome(&self, panel: UiRect, out: &mut UiDrawList) {
        let (px, py) = (panel.x, panel.y);
        let lang = self.ui_language;
        let triggered = self.property(9) != 0;
        out.text_str(px + 8, py + 5, 1, palette::TEXT_DARK, tr(lang, "CRAFTER", "クラフター"));
        let arrow = content_rect(panel, 104, 31, 20, 18);
        draw_vanilla_arrow(out, arrow, triggered);
        if triggered {
            out.border_rect(arrow, palette::BUTTON_BORDER_HOVER, 1);
        }
        let (color, label) = if triggered {
            (palette::ACCENT, tr(lang, "TRIGGERED", "起動"))
        } else {
            (palette::TEXT_DIM, tr(lang, "IDLE", "待機"))
        };
        out.text_str(px + 108, py + 50, 1, color, label);
    }

    /// Enchantment table: the three offer rows `EnchantmentScreen.renderBg`
    /// draws at `(60, 14 + 19 * i, 108, 19)`, plus (no-skin fallback only) the
    /// book-slot card and the "Enchantments" caption.
    ///
    /// Each row is one `container/enchanting_table/enchantment_slot` sprite —
    /// `_highlighted` under the pointer, `_disabled` while the row is not on
    /// offer — which already carries vanilla's numbered orb and the frame the
    /// row's riddle, level badge and right-aligned requirement sit in. Over a
    /// loaded panel the sprite *is* the row, so the vector face and its roman
    /// numerals are fallback chrome only.
    fn draw_enchant_chrome(
        &self,
        panel: UiRect,
        skinned: bool,
        atlas: Option<&GuiSpriteAtlas>,
        out: &mut UiDrawList,
    ) {
        let (px, py) = (panel.x, panel.y);
        let lang = self.ui_language;
        if !skinned {
            out.text_str(px + 66, py + 4, 1, palette::TEXT_DARK, tr(lang, "Enchantments", "エンチャント"));
            draw_frame(out, content_rect(panel, 17, 20, 22, 18), palette::BUTTON, palette::PANEL_BORDER);
            out.text_str(px + 22, py + 25, 1, palette::WARNING, tr(lang, "BOOK", "本"));
        }
        for row in 0..vm::ENCHANT_OFFER_ROWS {
            self.draw_enchant_offer_row(panel, row, atlas, out);
        }
    }

    /// One `EnchantmentScreen` offer row: sprite face, level badge, riddle or
    /// resolved enchantment, and the right-aligned level requirement.
    fn draw_enchant_offer_row(
        &self,
        panel: UiRect,
        row: usize,
        atlas: Option<&GuiSpriteAtlas>,
        out: &mut UiDrawList,
    ) {
        let (ox, oy) = vm::enchant_offer_origin(row);
        let rect = content_rect(panel, ox, oy, vm::ENCHANT_OFFER_W, vm::ENCHANT_OFFER_H);
        let cost = self.property(row as i16);
        let enabled = self.enchanting_row_enabled(row);
        let hovered = enabled && self.pointer.is_some_and(|(x, y)| rect.contains(x, y));
        let key = if !enabled {
            "container/enchanting_table/enchantment_slot_disabled"
        } else if hovered {
            "container/enchanting_table/enchantment_slot_highlighted"
        } else {
            "container/enchanting_table/enchantment_slot"
        };
        let (bx, by) = vm::ENCHANT_BADGE_INSET;
        let skinned = draw_named_sprite(out, atlas, key, rect);
        if !skinned {
            draw_button(
                out,
                rect,
                button_face(enabled),
                self.selected_enchant_tier == Some(row),
            );
            out.fill_rect(UiRect::new(rect.x + bx, rect.y + by, 8, 9), palette::ACCENT);
        }
        if cost <= 0 {
            // `if (r <= 0) continue;` — an empty row keeps its frame only.
            return;
        }
        out.text(
            rect.x + bx,
            rect.y + by,
            1,
            if skinned {
                ENCHANT_BADGE_INK
            } else {
                palette::TEXT_DARK
            },
            (row + 1).to_string(),
        );
        let (lx, ly) = vm::ENCHANT_LABEL_INSET;
        // `drawString(font, name, n + 20, o + 5, color)` clips nothing: a long
        // translated name reaches the requirement, exactly like vanilla.
        out.text(
            rect.x + lx,
            rect.y + ly,
            1,
            if enabled {
                palette::TEXT
            } else {
                palette::BUTTON_DISABLED_TEXT
            },
            self.enchant_offer_label(row),
        );
        let cost_text = cost.to_string();
        let cost_w = text_width(&cost_text, 1) as i32;
        out.text(
            panel.x + vm::enchant_cost_x(row, cost_w),
            rect.y + vm::ENCHANT_COST_Y_INSET,
            1,
            if enabled {
                ENCHANT_COST_ENABLED
            } else {
                ENCHANT_COST_DISABLED
            },
            cost_text,
        );
    }

    /// `EnchantmentScreen.renderBg`'s clue line for one offer.
    ///
    /// The resolved enchantment name prints while the row is affordable and its
    /// clue is synchronized; otherwise the row keeps vanilla's galactic-
    /// alphabet riddle, which is what `EnchantmentNames.getRandomName` supplies
    /// for a row the player cannot read yet.
    fn enchant_offer_label(&self, row: usize) -> String {
        let clue = self.property((4 + row) as i16);
        let level = self.property((7 + row) as i16);
        if self.enchanting_row_enabled(row) && clue >= 0 {
            let resolved = enchantment_clue_label(clue, level);
            if self.lapis_slot_synced || self.player_experience_level.is_some() {
                return resolved;
            }
            // Legacy unsynchronized states used to expose the raw clue pair.
            // Keep it as a diagnostic suffix until lapis/XP synchronization
            // arrives; synchronized rows show the name alone.
            return format!("{resolved} {clue} {level}");
        }
        enchant_riddle(row, self.property(row as i16), clue, level)
    }

    /// Loom: the pattern grid's scroll thumb and the banner preview icon, plus
    /// (no-skin fallback only) the "Pattern" caption, the grid frame, the card
    /// frame and the pattern lettering.
    ///
    /// `container/loom` bakes "Pattern" / "Pattern Selection" and the preview
    /// frame into the texture, so only the thumb and the carried banner remain.
    fn draw_loom_chrome(&self, panel: UiRect, skinned: bool, out: &mut UiDrawList) {
        let (px, py) = (panel.x, panel.y);
        let lang = self.ui_language;
        if !skinned {
            out.text_str(px + 60, py + 2, 1, palette::TEXT_DARK, tr(lang, "Pattern", "模様"));
            out.border_rect(content_rect(panel, 119, 13, 3, 56), palette::PANEL_BORDER, 1);
        }
        let patterns = self.loom_patterns.len();
        let grid = RecipeGrid::LOOM;
        grid.draw_scroll_thumb(out, panel, self.loom_scroll_row, patterns, (120, 14, 40));
        let card = content_rect(panel, 137, 4, 20, 40);
        if !skinned {
            draw_frame(out, card, palette::PANEL, palette::PANEL_BORDER);
        }
        let banner = self
            .slots
            .first()
            .filter(|s| !s.is_empty() && !s.namespaced_id.is_empty())
            .map(|s| s.namespaced_id.as_str())
            .unwrap_or("minecraft:white_banner");
        out.item_icon_str(UiRect::new(card.x + 2, card.y + 3, 16, 20), banner);
        if skinned {
            return;
        }
        let Some(index) = self.selected_loom_pattern else {
            return;
        };
        let pattern = self.loom_patterns.get(index).map(String::as_str).unwrap_or("");
        out.fill_rect(UiRect::new(card.x + 8, card.y + 9, 5, 7), palette::ACCENT);
        out.text(card.x + 8, card.y + 8, 1, palette::TEXT_DARK, pattern_mark(pattern));
        out.text(card.x + 2, card.y + 27, 1, palette::ACCENT, clip_text(pattern, 16));
    }

    /// Smithing template/base/addition strip and the result frame — the no-skin
    /// fallback only.
    ///
    /// `container/smithing` already carries the three input wells, the arrow
    /// and the result well, and the real stacks are painted by the slots
    /// themselves, so a skinned panel draws no preview card and no red cross
    /// the texture does not have.
    fn draw_smithing_chrome(&self, panel: UiRect, skinned: bool, out: &mut UiDrawList) {
        if skinned {
            return;
        }
        let (px, py) = (panel.x, panel.y);
        let lang = self.ui_language;
        let caption = tr(lang, "TEMPLATE  BASE  ADDITION", "型 基材 追加");
        out.text(px + 8, py + 30, 1, palette::TEXT_DIM, clip_text(caption, (panel.w as i32 - 20).max(1)));
        draw_station_arrow(out, panel, (61, 41, 21, 18), true);
        let frame = content_rect(panel, 118, 10, 44, 62);
        draw_frame(out, frame, palette::SLOT, palette::PANEL_BORDER);
        let base = self.slots.get(1).filter(|s| !s.is_empty());
        if let Some(item) = base {
            if !item.namespaced_id.is_empty() {
                let icon = UiRect::new(frame.x + 12, frame.y + 12, 18, 18);
                out.item_icon_str(icon, &item.namespaced_id);
            }
            if let Some(material) = self.slots.get(2).filter(|s| !s.is_empty()) {
                if !material.namespaced_id.is_empty() {
                    let icon = UiRect::new(frame.x + 12, frame.y + 36, 18, 18);
                    out.item_icon_str(icon, &material.namespaced_id);
                }
                let accent = UiRect::new(frame.x + 8, frame.bottom() - 5, 28, 2);
                out.fill_rect(accent, palette::ACCENT);
            }
        }
        let pending = self.slots.first().is_some_and(|s| !s.is_empty())
            || self.slots.get(1).is_some_and(|s| !s.is_empty());
        if pending && self.slots.get(3).is_some_and(UiItemStack::is_empty) {
            out.text_str(px + 68, py + 45, 2, palette::DANGER, "X");
        }
    }

    /// Stonecutting recipe scroll thumb, plus (no-skin fallback only) the grid
    /// frame and the "Stonecutting" caption. `container/stonecutter` carries
    /// both the grid frame and the lettering.
    fn draw_stonecutter_chrome(&self, panel: UiRect, skinned: bool, out: &mut UiDrawList) {
        let (px, py) = (panel.x, panel.y);
        let lang = self.ui_language;
        if !skinned {
            out.text_str(px + 52, py + 2, 1, palette::TEXT_DARK, tr(lang, "Stonecutting", "石切り"));
            out.border_rect(content_rect(panel, 118, 14, 3, 54), palette::PANEL_BORDER, 1);
        }
        let recipes = self.stonecutter_recipes.len();
        let grid = RecipeGrid::STONECUTTER;
        grid.draw_scroll_thumb(out, panel, self.stonecutter_scroll_row, recipes, (119, 15, 38));
    }
}

/// The nine glyphs this client font carries from `EnchantmentNames`' galactic
/// alphabet.
///
/// Vanilla renders a riddle through the jar's `enchantment` font, which maps
/// ordinary letters onto `standard_galactic_alphabet` glyphs; that glyph map is
/// not part of the client's bitmap font, so the riddle is spelled in these
/// runes instead. Promoting it needs a `vanilla_graphics_facts` section for the
/// SGA glyph table — tracked as debt, not as parity.
const ENCHANT_RIDDLE_GLYPHS: [char; 9] = ['ᚠ', 'ᚢ', 'ᚦ', 'ᚷ', 'ᚺ', 'ᚾ', 'ᛁ', 'ᛃ', 'ᛇ'];

/// `EnchantmentNames.getRandomName`'s stand-in for one unreadable offer.
///
/// Vanilla seeds the scrambler from the player's enchantment seed and draws one
/// to three words inside the row's `86` px text budget. The client has no
/// synced seed slot, so the row's own `DataSlot` triple — cost, clue and clue
/// level — drives the same scramble: deterministic for every frame of one menu
/// state, and re-rolled exactly when the server re-rolls the offers.
fn enchant_riddle(row: usize, cost: i16, clue: i16, level: i16) -> String {
    // Glyphs plus spaces a riddle may spend, so the line stays inside the
    // offer row's text area instead of running under the level requirement.
    const RIDDLE_BUDGET: usize = 12;
    let mut state = 0x9e37_79b9u32
        ^ (row as u32).wrapping_mul(0x85eb_ca6b)
        ^ (cost as u32).wrapping_mul(0xc2b2_ae35)
        ^ (clue as u32).wrapping_mul(0x27d4_eb2f)
        ^ (level as u32).wrapping_mul(0x1656_67b1);
    let words = 1 + enchant_riddle_step(&mut state, 3);
    let mut out = String::new();
    for word in 0..words {
        if word > 0 {
            if out.chars().count() + 2 > RIDDLE_BUDGET {
                break;
            }
            out.push(' ');
        }
        let len = 2 + enchant_riddle_step(&mut state, 3);
        for _ in 0..len {
            if out.chars().count() >= RIDDLE_BUDGET {
                break;
            }
            let index = enchant_riddle_step(&mut state, ENCHANT_RIDDLE_GLYPHS.len());
            out.push(ENCHANT_RIDDLE_GLYPHS[index]);
        }
    }
    if out.trim_end().is_empty() {
        out.push(ENCHANT_RIDDLE_GLYPHS[0]);
    }
    out.trim_end().to_owned()
}

/// One step of the riddle's 32-bit LCG, reduced into `0..bound`.
fn enchant_riddle_step(state: &mut u32, bound: usize) -> usize {
    *state = (*state).wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    ((*state >> 16) as usize) % bound.max(1)
}

fn enchantment_clue_label(clue: i16, level: i16) -> String {
    let base = enchantment_clue_name(clue)
        .split(':')
        .next_back()
        .unwrap_or("unknown")
        .split('_')
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    format!("{base} {}", roman_numeral(level.max(1)))
}

/// Protocol-767 `minecraft:enchantment` registry order used by synced clues.
const ENCHANTMENT_CLUES: [&str; 42] = [
    "minecraft:aqua_affinity",
    "minecraft:bane_of_arthropods",
    "minecraft:binding_curse",
    "minecraft:blast_protection",
    "minecraft:breach",
    "minecraft:channeling",
    "minecraft:density",
    "minecraft:depth_strider",
    "minecraft:efficiency",
    "minecraft:feather_falling",
    "minecraft:fire_aspect",
    "minecraft:fire_protection",
    "minecraft:flame",
    "minecraft:fortune",
    "minecraft:frost_walker",
    "minecraft:impaling",
    "minecraft:infinity",
    "minecraft:knockback",
    "minecraft:looting",
    "minecraft:loyalty",
    "minecraft:luck_of_the_sea",
    "minecraft:lure",
    "minecraft:mending",
    "minecraft:multishot",
    "minecraft:piercing",
    "minecraft:power",
    "minecraft:projectile_protection",
    "minecraft:protection",
    "minecraft:punch",
    "minecraft:quick_charge",
    "minecraft:respiration",
    "minecraft:riptide",
    "minecraft:sharpness",
    "minecraft:silk_touch",
    "minecraft:smite",
    "minecraft:soul_speed",
    "minecraft:sweeping_edge",
    "minecraft:swift_sneak",
    "minecraft:thorns",
    "minecraft:unbreaking",
    "minecraft:vanishing_curse",
    "minecraft:wind_burst",
];

/// Resolve a synced enchantment clue id; unknown ids keep the sentinel name.
fn enchantment_clue_name(clue: i16) -> &'static str {
    usize::try_from(clue)
        .ok()
        .and_then(|index| ENCHANTMENT_CLUES.get(index))
        .copied()
        .unwrap_or("minecraft:unknown")
}

/// Uppercase Roman numerals for levels `1..=10`; other levels stay decimal.
const ROMAN_NUMERALS: [&str; 10] = ["I", "II", "III", "IV", "V", "VI", "VII", "VIII", "IX", "X"];

fn roman_numeral(level: i16) -> String {
    usize::try_from(level)
        .ok()
        .and_then(|index| index.checked_sub(1))
        .and_then(|index| ROMAN_NUMERALS.get(index))
        .map_or_else(|| level.to_string(), |numeral| (*numeral).to_owned())
}

fn clip_text(text: &str, max_width: i32) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        let mut candidate = out.clone();
        candidate.push(ch);
        if text_width(&candidate, 1) as i32 > max_width && !out.is_empty() {
            break;
        }
        out = candidate;
    }
    out
}

impl ContainerScreenState {
    fn finish_action(
        &self,
        slot: i16,
        button: i8,
        mode: u8,
        changed: &BTreeSet<i16>,
    ) -> ClickWindowAction {
        ClickWindowAction {
            window_id: self.window_id,
            state_id: self.state_id,
            slot,
            button,
            mode,
            changed_slots: changed
                .iter()
                .filter_map(|&s| {
                    usize::try_from(s)
                        .ok()
                        .and_then(|i| self.slots.get(i))
                        .map(|stack| SlotStackChange {
                            slot: s,
                            stack: stack.clone(),
                        })
                })
                .collect(),
            carried_item: self.cursor.clone().filter(|s| !s.is_empty()),
        }
    }

    /// Replace the cursor stack, dropping it once its count reaches zero.
    fn set_carried(&mut self, stack: UiItemStack) {
        self.cursor = (stack.count > 0).then_some(stack);
    }

    /// Replace `slot`'s stack with `stack` at `count`, emptying it at zero.
    fn set_counted_slot(&mut self, slot: usize, mut stack: UiItemStack, count: u8) {
        stack.count = count;
        self.slots[slot] = if count == 0 { UiItemStack::empty() } else { stack };
    }

    /// Mode-0 click: pickup/place, merge, swap, or release outside the panel.
    /// Each arm mutates the slot/cursor and records the slot in `changed`; a
    /// single trailing [`Self::finish_action`] reports the result.
    fn normal_click(&mut self, slot_index: i16, button: i8) -> Option<ClickWindowAction> {
        let mut changed = BTreeSet::new();
        // `doClick`'s `PICKUP`/`QUICK_MOVE` arm only accepts buttons 0 and 1;
        // a middle button is `CLONE`, which has its own click type
        // ([`Self::clone_click`]) and never mutates a slot through here.
        if button > 1 {
            return None;
        }
        if slot_index == EMPTY_SLOT_INDEX {
            return self.release_cursor(button, &changed);
        }
        let index = usize::try_from(slot_index).ok()?;
        if index >= self.slots.len() || !self.can_take(slot_index) {
            return None;
        }
        let slot_stack = self.slots[index].clone();
        let cursor = self.cursor.clone().filter(|s| !s.is_empty());
        match (slot_stack.is_empty(), cursor) {
            (true, None) => {}
            (true, Some(carried)) => {
                self.place_into_empty(slot_index, index, carried, button, &mut changed)
            }
            (false, None) => {
                self.take_from_slot(slot_index, index, slot_stack, button, &mut changed)
            }
            (false, Some(carried)) => {
                self.click_occupied(slot_index, index, slot_stack, carried, button, &mut changed)
            }
        }
        Some(self.finish_action(slot_index, button, 0, &changed))
    }

    /// Drop (`button == 0`) or decrement (`button == 1`) the carried stack when
    /// the click lands outside any slot; other buttons are not pickup clicks.
    fn release_cursor(
        &mut self,
        button: i8,
        changed: &BTreeSet<i16>,
    ) -> Option<ClickWindowAction> {
        let Some(mut carried) = self.cursor.clone() else {
            return Some(self.finish_action(EMPTY_SLOT_INDEX, button, 0, changed));
        };
        match button {
            0 => self.cursor = None,
            1 => {
                carried.count = carried.count.saturating_sub(1);
                self.set_carried(carried);
            }
            _ => return None,
        }
        Some(self.finish_action(EMPTY_SLOT_INDEX, button, 0, changed))
    }

    /// Place the carried stack into an empty slot (right click places one).
    fn place_into_empty(
        &mut self,
        slot_index: i16,
        index: usize,
        mut carried: UiItemStack,
        button: i8,
        changed: &mut BTreeSet<i16>,
    ) {
        if !self.accepts_placement(slot_index, &carried) {
            return;
        }
        let wanted = if button == 1 { 1u32 } else { u32::from(carried.count) };
        let place = wanted.min(u32::from(carried.max_stack)) as u8;
        let mut placed = carried.clone();
        placed.count = place;
        carried.count -= place;
        self.slots[index] = placed;
        self.set_carried(carried);
        changed.insert(slot_index);
    }

    /// Pick the slot's stack up whole (left) or split it in half (right).
    fn take_from_slot(
        &mut self,
        slot_index: i16,
        index: usize,
        slot_stack: UiItemStack,
        button: i8,
        changed: &mut BTreeSet<i16>,
    ) {
        let take = if button == 1 {
            slot_stack.count.div_ceil(2)
        } else {
            slot_stack.count
        };
        let mut taken = slot_stack.clone();
        taken.count = take;
        let left = slot_stack.count.saturating_sub(take);
        self.set_counted_slot(index, slot_stack, left);
        self.cursor = Some(taken);
        changed.insert(slot_index);
    }

    /// Cursor over an occupied slot: output pickup, stack merge, or swap.
    fn click_occupied(
        &mut self,
        slot_index: i16,
        index: usize,
        slot_stack: UiItemStack,
        mut carried: UiItemStack,
        button: i8,
        changed: &mut BTreeSet<i16>,
    ) {
        if !self.accepts_placement(slot_index, &carried) {
            // Output slot with a matching cursor: Vanilla takes the output
            // into the cursor when the merged count still fits.
            let fits = u32::from(carried.count) + u32::from(slot_stack.count)
                <= u32::from(carried.max_stack);
            if matches!(self.slot_kind(slot_index), Some(SlotKind::Output))
                && slot_stack.same_stackable(&carried)
                && fits
            {
                carried.count += slot_stack.count;
                self.slots[index] = UiItemStack::empty();
                self.cursor = Some(carried);
                changed.insert(slot_index);
            }
            return;
        }
        if !slot_stack.same_stackable(&carried) {
            let old_slot = self.slots[index].clone();
            self.slots[index] = carried;
            self.cursor = Some(old_slot);
            changed.insert(slot_index);
            return;
        }
        let wanted = if button == 1 { 1 } else { u32::from(carried.count) };
        let amount = self.add_to_slot(index, &carried, wanted);
        if amount == 0 {
            return;
        }
        carried.count -= amount as u8;
        self.set_carried(carried);
        changed.insert(slot_index);
    }

    /// Add up to `amount` of `stack` to `slot`, merging into a compatible
    /// stack or filling the empty slot. Returns how many items were placed.
    fn add_to_slot(&mut self, slot: usize, stack: &UiItemStack, amount: u32) -> u32 {
        let current = &self.slots[slot];
        if !current.is_empty() && !current.same_stackable(stack) {
            return 0;
        }
        // An empty slot takes the source's own stack limit; a merge fills the
        // compatible stack's remaining room.
        let room = if current.is_empty() {
            u32::from(stack.max_stack)
        } else {
            u32::from(current.max_stack).saturating_sub(u32::from(current.count))
        };
        let amount = amount.min(room);
        if amount == 0 {
            return 0;
        }
        if current.is_empty() {
            let mut placed = stack.clone();
            placed.count = amount as u8;
            self.slots[slot] = placed;
        } else {
            self.slots[slot].count += amount as u8;
        }
        amount
    }

    fn transfer_range(&mut self, source: i16, targets: &[i16]) -> Option<BTreeSet<i16>> {
        let src = usize::try_from(source).ok()?;
        let mut stack = self.slots.get(src)?.clone();
        if stack.is_empty() {
            return None;
        }
        let mut changed = BTreeSet::new();
        // Pass 1 (Vanilla order): merge into existing compatible partial stacks first.
        for &target in targets {
            if stack.is_empty() {
                break;
            }
            let t = usize::try_from(target).ok()?;
            if t >= self.slots.len() || !self.accepts_placement(target, &stack) {
                continue;
            }
            if self.slots[t].is_empty() || !self.slots[t].same_stackable(&stack) {
                continue;
            }
            let placed = self.add_to_slot(t, &stack, u32::from(stack.count)) as u8;
            if placed > 0 {
                stack.count -= placed;
                changed.insert(target);
            }
        }
        // Pass 2: fill empty slots with whatever remains.
        for &target in targets {
            if stack.is_empty() {
                break;
            }
            let t = usize::try_from(target).ok()?;
            if t >= self.slots.len() || !self.accepts_placement(target, &stack) {
                continue;
            }
            if self.slots[t].is_empty() {
                let placed = self.add_to_slot(t, &stack, u32::from(stack.count)) as u8;
                stack.count -= placed;
                changed.insert(target);
            }
        }
        let remaining = stack.count;
        self.set_counted_slot(src, stack, remaining);
        changed.insert(source);
        Some(changed)
    }

    fn quick_move(&mut self, slot_index: i16, button: i8) -> Option<ClickWindowAction> {
        if slot_index < 0 || usize::try_from(slot_index).ok()? >= self.slots.len() {
            return None;
        }
        let kind = self.slot_kind(slot_index)?;
        let targets: Vec<i16> = if self.is_player_slot(slot_index) {
            if self.screen_kind() == MenuScreenKind::Inventory {
                // Vanilla `InventoryMenu.quickMoveStack`: Shift-clicking main
                // inventory (9..36) moves to hotbar (36..45) and vice versa,
                // never dumping items into the 2x2 crafting grid.
                let inv_start = self.inventory_start();
                let hotbar_start = inv_start + 27;
                if slot_index < hotbar_start {
                    (hotbar_start..inv_start + 36).collect()
                } else {
                    (inv_start..hotbar_start).collect()
                }
            } else {
                (0..self.slots.len() as i16)
                    .filter(|&i| {
                        !self.is_player_slot(i)
                            && !matches!(
                                self.slot_kind(i),
                                Some(SlotKind::Output) | Some(SlotKind::Locked) | None
                            )
                    })
                    .collect()
            }
        } else {
            if !self.has_player_inventory() || matches!(kind, SlotKind::Locked) {
                return None;
            }
            (self.inventory_start()..self.inventory_start() + 36).collect()
        };
        if targets.is_empty() {
            return None;
        }
        let changed = self.transfer_range(slot_index, &targets)?;
        Some(self.finish_action(slot_index, button, 1, &changed))
    }

    /// Swap two slots when each side accepts what the other holds. Emits no
    /// action; callers report the touched slots themselves.
    fn swap_slots(&mut self, a: usize, b: usize) -> bool {
        let (a_index, b_index) = (a as i16, b as i16);
        let (a_stack, b_stack) = (self.slots[a].clone(), self.slots[b].clone());
        let fits = (a_stack.is_empty() || self.accepts_placement(b_index, &a_stack))
            && (b_stack.is_empty() || self.accepts_placement(a_index, &b_stack));
        if fits {
            self.slots[a] = b_stack;
            self.slots[b] = a_stack;
        }
        fits
    }

    fn hotbar_swap(&mut self, slot_index: i16, hotbar_index: i8) -> Option<ClickWindowAction> {
        let index = usize::try_from(slot_index).ok()?;
        if index >= self.slots.len() || slot_index == EMPTY_SLOT_INDEX {
            return None;
        }
        if hotbar_index == 40 {
            let mut changed = BTreeSet::new();
            // Window-0 player inventory carries the offhand at slot 45; predict its swap locally.
            let offhand = self.slots.len() == 46
                && self.slot_kind(45) == Some(SlotKind::Offhand)
                && index != 45;
            if offhand && self.swap_slots(index, 45) {
                changed.insert(slot_index);
                changed.insert(45);
            }
            return Some(self.finish_action(slot_index, hotbar_index, 2, &changed));
        }
        if !(0..=8).contains(&hotbar_index) || !self.has_player_inventory() {
            return None;
        }
        let hotbar_slot = self.inventory_start() + 27 + i16::from(hotbar_index);
        let hotbar = usize::try_from(hotbar_slot).ok()?;
        if hotbar >= self.slots.len() || hotbar == index {
            return None;
        }
        if !self.swap_slots(index, hotbar) {
            return None;
        }
        let mut changed = BTreeSet::new();
        changed.insert(slot_index);
        changed.insert(hotbar_slot);
        Some(self.finish_action(slot_index, hotbar_index, 2, &changed))
    }

    fn drop_items(&mut self, slot_index: i16, button: i8) -> Option<ClickWindowAction> {
        if self.cursor.is_some() || slot_index < 0 {
            return None;
        }
        let index = usize::try_from(slot_index).ok()?;
        if index >= self.slots.len() || !self.can_take(slot_index) {
            return None;
        }
        let stack = self.slots[index].clone();
        if stack.is_empty() {
            return Some(self.finish_action(slot_index, button, 4, &BTreeSet::new()));
        }
        let amount = if button == 1 { stack.count } else { 1 };
        let left = stack.count.saturating_sub(amount);
        self.set_counted_slot(index, stack, left);
        let mut changed = BTreeSet::new();
        changed.insert(slot_index);
        Some(self.finish_action(slot_index, button, 4, &changed))
    }

    /// Whether `slot_index` can receive `carried` in a drag distribution:
    /// in range, placement-accepting (never `Output`/`Locked`), and either
    /// empty or holding a fully stack-compatible stack — the local mirror
    /// of vanilla `canItemQuickReplace` + `mayPlace` + `canDragTo`.
    fn drag_can_admit(&self, slot_index: i16, carried: &UiItemStack) -> bool {
        let Ok(index) = usize::try_from(slot_index) else {
            return false;
        };
        let Some(existing) = self.slots.get(index) else {
            return false;
        };
        self.accepts_placement(slot_index, carried)
            && (existing.is_empty() || existing.same_stackable(carried))
    }

    /// Map a mouse button to its QUICK_CRAFT distribution kind:
    /// `0` even split, `1` one-per-slot, `2` creative clone.
    fn drag_kind(button: i8) -> Option<u8> {
        match button {
            0 => Some(0),
            1 => Some(1),
            2 => Some(2),
            _ => None,
        }
    }

    /// Protocol-767 mode-5 button for `(kind, stage)`: kinds map to the
    /// `0/4/8` bases and stages to `start`/`add_slot`/`end` offsets.
    const fn drag_wire_button(kind: u8, stage: u8) -> i8 {
        (kind as i8) * 4 + stage as i8
    }

    /// Record one real-slot press and report whether it completes a
    /// vanilla double-click (same slot, button `0`, within 300 ms of the
    /// previous press). Every `slotClicked` equivalent routes through
    /// this so the tracking window matches vanilla's
    /// `lastClickSlot/Time/Button` bookkeeping.
    fn note_press_is_double(&mut self, slot_index: i16, button: i8) -> bool {
        let now = Instant::now();
        let double = button == 0
            && matches!(self.last_slot_click,
                Some((at, slot, btn))
                    if slot == slot_index
                        && btn == 0
                        && now.duration_since(at) <= Duration::from_millis(300));
        self.last_slot_click = Some((now, slot_index, button));
        double
    }

    /// Vanilla `AbstractContainerMenu.doClick` (`ClickType.PICKUP_ALL`)
    /// precondition: the cursor carries a non-full stack and the clicked slot
    /// is either empty (the normal case right after click 1 picked up the
    /// stack), an output slot, or holds a stackable match.
    fn double_click_can_gather(&self, slot_index: i16) -> bool {
        let Some(carried) = self
            .cursor
            .as_ref()
            .filter(|s| !s.is_empty() && s.count < s.max_stack)
        else {
            return false;
        };
        let Ok(index) = usize::try_from(slot_index) else {
            return false;
        };
        if matches!(self.slot_kind(slot_index), Some(SlotKind::Locked) | None) {
            return false;
        }
        self.slots.get(index).is_some_and(|stack| {
            stack.is_empty()
                || matches!(self.slot_kind(slot_index), Some(SlotKind::Output))
                || (stack.same_stackable(carried) && self.can_take(slot_index))
        })
    }

    /// Mode-5 gesture entry point shared by [`Self::drag_start`],
    /// [`Self::drag_over`] and [`Self::click_mode`]. With no active drag it
    /// arms the gesture and emits the START packet; with one it collects
    /// `slot_index` and emits its ADD_SLOT packet. `-999` ends the drag.
    fn drag_click(&mut self, slot_index: i16, button: i8) -> Option<ClickWindowAction> {
        self.drag_click_inner(slot_index, button, false)
    }

    /// [`Self::drag_click`] with `press_noted = true` when the caller
    /// already ran the press through [`Self::note_press_is_double`]
    /// (the [`Self::click_mode`] mode-5 path).
    fn drag_click_inner(
        &mut self,
        slot_index: i16,
        button: i8,
        press_noted: bool,
    ) -> Option<ClickWindowAction> {
        let kind = Self::drag_kind(button)?;
        // `isValidQuickcraftType(2, player)` = `hasInfiniteMaterials()`: in
        // survival the middle button is the pick-block key, so neither a
        // quick-craft start nor a clone distribution exists.
        if kind == 2 && !self.has_infinite_materials {
            return None;
        }
        // Hosts that route a nonempty-cursor press here (instead of
        // `click_mode`) can still land inside the 300 ms double-click
        // window; vanilla resolves that to `PICKUP_ALL` *before* the
        // click-type dispatch, so the second press gathers instead of
        // being swallowed by the drag arm.
        let double = !press_noted
            && slot_index != EMPTY_SLOT_INDEX
            && self.note_press_is_double(slot_index, button);
        if self.drag_mode.is_none() {
            // Vanilla only quick-crafts while the cursor carries items.
            self.cursor.as_ref().filter(|s| !s.is_empty())?;
            if double && self.double_click_can_gather(slot_index) {
                return self.collect_to_cursor(slot_index, button);
            }
            self.drag_mode = Some(DragState {
                button: kind,
                slots: Vec::new(),
                press_slot: slot_index,
                press_button: button,
            });
            return Some(self.finish_action(
                EMPTY_SLOT_INDEX,
                Self::drag_wire_button(kind, 0),
                5,
                &BTreeSet::new(),
            ));
        }
        if slot_index == EMPTY_SLOT_INDEX {
            return self.drag_end();
        }
        let index = usize::try_from(slot_index).ok()?;
        if index >= self.slots.len() {
            return None;
        }
        let carried = self.cursor.clone().filter(|s| !s.is_empty())?;
        let drag_kind = self.drag_mode.as_ref()?.button;
        if !self.drag_can_admit(slot_index, &carried) {
            return None;
        }
        let drag = self.drag_mode.as_mut()?;
        if drag.slots.contains(&slot_index) {
            return None;
        }
        // Vanilla stops collecting once every carried item has a slot;
        // the creative clone drag is exempt from the cap.
        let cap = if drag_kind == 2 {
            usize::MAX
        } else {
            usize::from(carried.count)
        };
        if drag.slots.len() >= cap {
            return None;
        }
        drag.slots.push(slot_index);
        Some(self.finish_action(
            slot_index,
            Self::drag_wire_button(drag_kind, 1),
            5,
            &BTreeSet::new(),
        ))
    }

    /// Begin a protocol-mode-5 distribution gesture. Button `0` evenly
    /// splits the carried stack, `1` places one item per slot, `2` clones
    /// the carried stack into every collected slot (creative).
    pub fn drag_start(&mut self, slot: i16, button: i8) -> Option<ClickWindowAction> {
        if self.drag_mode.is_some() {
            return None;
        }
        self.drag_click(slot, button)
    }

    /// Add a slot to an active drag distribution.
    pub fn drag_over(&mut self, slot: i16, button: i8) -> Option<ClickWindowAction> {
        self.drag_mode.as_ref()?;
        self.drag_click(slot, button)
    }

    /// Finish a drag. Fewer than two collected slots falls back to the vanilla
    /// normal click (pickup with the drag kind as click type); two or more
    /// distribute `floor(carried / slots)` (kind 0), `1` (kind 1) or
    /// `getMaxStackSize()` (kind 2) into each collected slot, leaving the
    /// indivisible remainder on the cursor. A one-slot clone drag is vanilla's
    /// no-op: `cpu.java`'s END branch re-runs `doClick(slot, quickcraftType,
    /// PICKUP)` and the `PICKUP` arm rejects button 2, so nothing is placed.
    pub fn drag_end(&mut self) -> Option<ClickWindowAction> {
        let drag = self.drag_mode.take()?;
        match drag.slots.len() {
            0 => return self.normal_click(drag.press_slot, drag.press_button),
            1 => {
                let slot = drag.slots[0];
                let button = match drag.button {
                    0 => 0,
                    1 => 1,
                    _ => 2,
                };
                if button == 2 {
                    // Vanilla still emits the END header. Its END branch
                    // re-dispatches `doClick(slot, quickcraftType, PICKUP)`,
                    // and the `PICKUP` arm rejects button 2, so the drag
                    // places nothing while the quick-craft state closes.
                    return Some(self.finish_action(
                        EMPTY_SLOT_INDEX,
                        Self::drag_wire_button(2, 2),
                        5,
                        &BTreeSet::new(),
                    ));
                }
                return self.normal_click(slot, button);
            }
            _ => {}
        }
        let carried = self.cursor.clone().filter(|s| !s.is_empty())?;
        let slot_total = drag.slots.len() as u32;
        // Vanilla `getQuickCraftPlaceCount`: uniform per-slot amount computed
        // from the original carried count, before any slot is touched.
        let place = match drag.button {
            0 => u32::from(carried.count) / slot_total,
            1 => 1,
            _ => u32::from(carried.max_stack),
        };
        let mut remaining = u32::from(carried.count);
        let mut changed = BTreeSet::new();
        for &slot_index in &drag.slots {
            let Ok(index) = usize::try_from(slot_index) else {
                continue;
            };
            if index >= self.slots.len() || !self.drag_can_admit(slot_index, &carried) {
                continue;
            }
            let existing = &self.slots[index];
            let carry = u32::from(existing.count);
            // Vanilla caps at min(source max, slot max); an empty slot
            // takes the carried stack's own limit.
            let slot_max = if existing.is_empty() {
                u32::from(carried.max_stack)
            } else {
                u32::from(existing.max_stack)
            };
            let room = slot_max.min(u32::from(carried.max_stack)).saturating_sub(carry);
            let added = place.min(room);
            if added == 0 {
                continue;
            }
            let placed = self.add_to_slot(index, &carried, added);
            if placed == 0 {
                continue;
            }
            remaining = remaining.saturating_sub(placed);
            changed.insert(slot_index);
        }
        // `cpu.java`'s END branch spends the carried count on every collected
        // slot (`carriedCount -= m - k`) and then stores the copy with that
        // remainder back on the cursor, for *all* three quick-craft types.
        // The clone type therefore spends `getMaxStackSize()` per slot, which
        // empties the cursor, and the saturating subtraction keeps a
        // multi-slot clone drag from wrapping a `u8`.
        if let Some(mut cursor) = self.cursor.clone() {
            cursor.count = remaining.min(u32::from(cursor.count)) as u8;
            self.set_carried(cursor);
        }
        Some(self.finish_action(
            EMPTY_SLOT_INDEX,
            Self::drag_wire_button(drag.button, 2),
            5,
            &changed,
        ))
    }

    fn collect_to_cursor(&mut self, slot_index: i16, button: i8) -> Option<ClickWindowAction> {
        if slot_index < 0
            || usize::try_from(slot_index).ok()? >= self.slots.len()
            || matches!(self.slot_kind(slot_index), Some(SlotKind::Locked) | None)
        {
            return None;
        }
        let mut cursor = self.cursor.clone().filter(|s| !s.is_empty())?;
        let mut changed = BTreeSet::new();
        // Vanilla `AbstractContainerMenu.doClick` (`ClickType.PICKUP_ALL`):
        // pass 0 consolidates partial stacks (`count < max_stack`) first so full
        // stacks stay intact until needed; pass 1 taps full stacks. Button 0
        // sweeps forward and button 1 sweeps in reverse.
        for pass in 0..2 {
            let indices: Vec<i16> = (0..self.slots.len() as i16).collect();
            let iter: Box<dyn Iterator<Item = i16>> = if button == 0 {
                Box::new(indices.into_iter())
            } else {
                Box::new(indices.into_iter().rev())
            };
            for index in iter {
                if u32::from(cursor.count) >= u32::from(cursor.max_stack) {
                    break;
                }
                if matches!(
                    self.slot_kind(index),
                    Some(SlotKind::Output) | Some(SlotKind::Locked)
                ) {
                    continue;
                }
                let slot = usize::try_from(index).ok()?;
                let stack = self.slots[slot].clone();
                if stack.is_empty() || !stack.same_stackable(&cursor) {
                    continue;
                }
                if pass == 0 && stack.count >= stack.max_stack {
                    continue;
                }
                let amount = u32::from(stack.count)
                    .min(u32::from(cursor.max_stack) - u32::from(cursor.count));
                if amount == 0 {
                    continue;
                }
                // The slot keeps whatever the cursor could not absorb.
                let left = stack.count - amount as u8;
                cursor.count += amount as u8;
                self.set_counted_slot(slot, stack, left);
                changed.insert(index);
            }
        }
        if changed.is_empty() {
            return Some(self.finish_action(slot_index, button, 6, &changed));
        }
        self.cursor = Some(cursor);
        Some(self.finish_action(slot_index, button, 6, &changed))
    }

    /// Dispatch a click-window interaction. `mode` follows the protocol:
    /// `0` pickup/place, `1` quick-move, `2` hotbar swap, `3` clone,
    /// `4` drop, `5` drag, `6` collect-to-cursor.
    ///
    /// Vanilla resolves the 300 ms double-click into `PICKUP_ALL`
    /// *before* the click-type dispatch, so a second left press on the
    /// same slot with a nonempty cursor gathers here instead of running
    /// the pickup/merge arm — even when a host routed the press at the
    /// nonempty-cursor drag path.
    pub fn click_mode(&mut self, slot: i16, button: i8, mode: u8) -> Option<ClickWindowAction> {
        let double = slot != EMPTY_SLOT_INDEX && self.note_press_is_double(slot, button);
        if mode == 0 && double && self.double_click_can_gather(slot) {
            return self.collect_to_cursor(slot, button);
        }
        match mode {
            // `AbstractContainerScreen.mouseClicked`: the pick-item key on a
            // middle button resolves to `ClickType.CLONE` *before* the
            // pickup/drag dispatch, and never reaches the `PICKUP` arm
            // (`fot.java:303` emits `cqe.d`; the `PICKUP` arm only accepts
            // buttons 0 and 1).
            0 if button == 2 => self.clone_click(slot),
            0 => self.normal_click(slot, button),
            1 => self.quick_move(slot, button),
            2 => self.hotbar_swap(slot, button),
            3 => self.clone_click(slot),
            4 => self.drop_items(slot, button),
            5 => self.drag_click_inner(slot, button, true),
            6 => self.collect_to_cursor(slot, button),
            _ => None,
        }
    }

    /// `doClick`'s `CLONE` arm — `cpu.java` CLONE guard,
    /// `player.hasInfiniteMaterials() && getCarried().isEmpty() && slot >= 0`
    /// with a non-empty clicked slot, then
    /// `setCarried(slot.getItem().copyWithCount(getMaxStackSize()))`.
    ///
    /// The slot is never touched, and every other combination is the vanilla
    /// no-op, so nothing is emitted (a rejected click must not desync the
    /// container): survival, a carried stack, an empty slot, an out-of-range
    /// index or the outside slot `-999` all produce `None`.
    fn clone_click(&mut self, slot_index: i16) -> Option<ClickWindowAction> {
        if !self.has_infinite_materials || self.cursor.as_ref().is_some_and(|s| !s.is_empty()) {
            return None;
        }
        let index = usize::try_from(slot_index).ok()?;
        let slot_stack = self.slots.get(index)?.clone();
        if slot_stack.is_empty() {
            return None;
        }
        let mut cloned = slot_stack;
        // `ItemStack.getMaxStackSize()`, not the slot's current count.
        cloned.count = cloned.max_stack.max(1);
        self.cursor = Some(cloned);
        Some(self.finish_action(slot_index, 2, 3, &BTreeSet::new()))
    }

    /// Left (`button = 0`) or right (`button = 1`) click, mode `0`.
    pub fn click(&mut self, slot: i16, button: i8) -> Option<ClickWindowAction> {
        self.click_mode(slot, button, 0)
    }

    /// Click a slot, converting Shift+click to the vanilla quick-move mode.
    pub fn click_with_shift(
        &mut self,
        slot: i16,
        button: i8,
        shift_held: bool,
    ) -> Option<ClickWindowAction> {
        self.click_mode(slot, button, if shift_held { 1 } else { 0 })
    }

    /// Apply a vanilla inventory keyboard shortcut to the currently
    /// hovered slot. Hotbar index `0..=8` maps directly to protocol button.
    pub fn handle_slot_hotkey(
        &mut self,
        key: ContainerSlotHotkey,
    ) -> Option<ClickWindowAction> {
        let slot = i16::try_from(self.hovered_slot?).ok()?;
        match key {
            ContainerSlotHotkey::HotbarSwap(index) if index <= 8 => {
                self.click_mode(slot, i8::try_from(index).ok()?, 2)
            }
            ContainerSlotHotkey::HotbarSwap(_) => None,
            ContainerSlotHotkey::OffhandSwap => self.click_mode(slot, 40, 2),
            ContainerSlotHotkey::DropOne => self.click_mode(slot, 0, 4),
            ContainerSlotHotkey::DropStack => self.click_mode(slot, 1, 4),
            ContainerSlotHotkey::DoubleClickGather => self.click_mode(slot, 0, 6),
        }
    }

    /// Deterministic `container_button_click` (`0x0d`) emission.
    ///
    /// The vocabulary is the per-menu one vanilla implements in
    /// `AbstractContainerMenu.clickMenuButton` overrides (default `false`):
    /// `CrafterMenu` slot toggles (0), `LoomMenu`/`StonecutterMenu` entry
    /// indexes, `LecternMenu`'s page/back/forward/take and `EnchantmentMenu`'s
    /// three tiers. `BeaconMenu` overrides none of them — `BeaconScreen`'s
    /// confirm sends `ServerboundSetBeaconPacket` — so a beacon window has no
    /// valid button id at all and every `0x0d` for it is refused here instead
    /// of being sent to a server that drops it.
    pub fn button_click(&mut self, button_id: i32) -> Option<ContainerButtonClick> {
        let valid = self.button_defs().iter().any(|b| {
            if b.dynamic {
                button_id >= 0
            } else {
                b.id == button_id
            }
        }) || match self.schema.menu_id {
            7 => button_id == 0,
            18 | 24 => button_id >= 0,
            17 => button_id == 1 || button_id == 2 || button_id == 3 || button_id >= 100,
            13 => (0..=2).contains(&button_id),
            _ => false,
        };
        valid.then_some(ContainerButtonClick {
            window_id: self.window_id,
            button_id,
        })
    }
}

/// QoL inventory-sort state (Inventory-Sort / inventory drag controls semantics).
///
/// Tracks the sort-key toggle/hover state and performs deterministic
/// vanilla-mod-style sorting over a [`ContainerScreenState`]: partial
/// stacks that are fully stack-compatible are merged up to `max_stack`,
/// then stacks are ordered by count descending with `item_id` ascending
/// as the tie-break and empty slots sink to the end of the range.
#[derive(Clone, Debug, Default)]
pub struct InventorySortState {
    /// Whether the sort keybinding is armed. `false` until a consumer turns
    /// it on from its opt-in setting, so a client that never ran its
    /// settings pass still sorts nothing — vanilla 1.21.1 has no sort key.
    pub enabled: bool,
    /// Slot the pointer currently hovers, used for region picking.
    pub hovered_slot: Option<usize>,
    /// Monotonic tick of the most recent completed sort (`None` = never).
    pub last_sort_tick: Option<u64>,
    /// Number of completed sort operations.
    pub sort_count: u64,
    /// Slot range touched by the most recent sort.
    pub last_sorted_range: Option<Range<usize>>,
    /// `true` while a sort operation is executing. Consumers driving an
    /// animated sort may hold it via [`Self::begin_sort`]/[`Self::end_sort`].
    pub sort_in_progress: bool,
    tick: u64,
}

/// Deterministic ordering key for non-empty stacks: count descending,
/// then `item_id` ascending, then every stackable-relevant field so the
/// result never depends on input order.
type StackSortKey = (
    Reverse<u16>,
    u32,
    String,
    i32,
    i32,
    Vec<String>,
    Vec<UiEnchantment>,
    (u8, u8, u8, u8),
);

fn stack_sort_key(stack: &UiItemStack) -> StackSortKey {
    let color = stack.rarity_color;
    (
        Reverse(u16::from(stack.count)),
        stack.item_id,
        stack.display_name.clone(),
        stack.durability,
        stack.max_durability,
        stack.lore.clone(),
        stack.enchantments.clone(),
        (color.r, color.g, color.b, color.a),
    )
}

impl InventorySortState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Mark the start of a consumer-driven (e.g. animated) sort.
    pub fn begin_sort(&mut self) {
        self.sort_in_progress = true;
    }

    /// Mark the end of a consumer-driven sort.
    pub fn end_sort(&mut self) {
        self.sort_in_progress = false;
    }

    /// Contiguous sortable region containing `index`.
    ///
    /// Player-inventory slots map to the 36-slot player region
    /// (`inventory_start..inventory_start + 36`). Every other slot maps to
    /// the container region: the span covering all non-player slots whose
    /// [`SlotKind`] accepts placement (i.e. not `Output`/`Locked`), so
    /// result slots are never swept into a sort.
    /// Player-inventory slot span, clipped to the screen's slot count and
    /// empty for schemas without one.
    fn player_range(screen: &ContainerScreenState) -> Range<usize> {
        let start = screen.inventory_start().max(0) as usize;
        if screen.has_player_inventory() {
            start..(start + 36).min(screen.slot_count())
        } else {
            start..start
        }
    }

    pub fn slot_range_for(&self, screen: &ContainerScreenState, index: usize) -> Range<usize> {
        let player = Self::player_range(screen);
        if player.contains(&index) {
            player
        } else {
            self.container_range(screen)
        }
    }

    /// The sortable container region (non-player, placement-accepting
    /// slots) as one contiguous span, or `0..0` when none exists.
    pub fn container_range(&self, screen: &ContainerScreenState) -> Range<usize> {
        let len = screen.slot_count();
        let player = Self::player_range(screen);
        let mut lo = len;
        let mut hi = 0usize;
        for i in 0..len {
            if player.contains(&i) {
                continue;
            }
            match screen.slot_kind(i as i16) {
                Some(SlotKind::Output) | Some(SlotKind::Locked) | None => continue,
                _ => {}
            }
            lo = lo.min(i);
            hi = i + 1;
        }
        if lo < hi { lo..hi } else { 0..0 }
    }

    /// Region sorted when no slot is hovered: the player inventory when
    /// the schema provides one, otherwise the container region.
    pub fn default_sort_range(&self, screen: &ContainerScreenState) -> Range<usize> {
        if screen.has_player_inventory() {
            Self::player_range(screen)
        } else {
            self.container_range(screen)
        }
    }

    /// Deterministic vanilla-mod-style sort over `range`.
    ///
    /// (a) Stacks inside `range` that are fully stack-compatible
    /// ([`UiItemStack::same_stackable`]: same `item_id`, `max_stack`,
    /// durability, display name, lore, enchantments and rarity) are merged
    /// up to `max_stack`; fully consumed sources become
    /// [`UiItemStack::empty`]. (b) The resulting stacks are ordered by
    /// count descending, `item_id` ascending as tie-break, then every
    /// remaining stackable-relevant field; empties sink to the end of the
    /// range. Only slots inside `range` are modified.
    pub fn sort_container_range(
        &mut self,
        screen: &mut ContainerScreenState,
        range: Range<usize>,
    ) {
        let start = range.start.min(screen.slot_count());
        let end = range.end.min(screen.slot_count());
        if start >= end {
            return;
        }
        self.sort_in_progress = true;
        self.tick += 1;
        self.last_sort_tick = Some(self.tick);
        self.sort_count += 1;
        self.last_sorted_range = Some(start..end);

        let mut merged: Vec<UiItemStack> = Vec::with_capacity(end - start);
        for slot in screen.slots.iter().take(end).skip(start) {
            let mut stack = slot.clone();
            if stack.is_empty() {
                continue;
            }
            let mut fully_placed = false;
            for target in merged.iter_mut() {
                if !target.same_stackable(&stack) {
                    continue;
                }
                let capacity = u32::from(target.max_stack)
                    .saturating_sub(u32::from(target.count));
                if capacity == 0 {
                    continue;
                }
                let amount = u32::from(stack.count).min(capacity) as u8;
                target.count += amount;
                stack.count -= amount;
                if stack.count == 0 {
                    fully_placed = true;
                    break;
                }
            }
            if !fully_placed && stack.count != 0 {
                merged.push(stack);
            }
        }
        let mut non_empty: Vec<UiItemStack> = merged
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect();
        non_empty.sort_by_cached_key(stack_sort_key);

        for (offset, index) in (start..end).enumerate() {
            screen.slots[index] = non_empty.get(offset).cloned().unwrap_or_else(UiItemStack::empty);
        }
        self.sort_in_progress = false;
    }

    /// Sort-key press (vanilla mods bind `R` or middle-click).
    ///
    /// Sorts the region containing `hovered_slot`: the player-inventory
    /// region for player slots, the container region for container slots,
    /// and the player region (or container region when the schema has no
    /// player inventory) when nothing is hovered. No-op while `enabled`
    /// is `false`.
    pub fn toggle_sort_key(
        &mut self,
        hovered_slot: Option<usize>,
        screen: &mut ContainerScreenState,
    ) {
        self.hovered_slot = hovered_slot.filter(|&s| s < screen.slot_count());
        if !self.enabled {
            return;
        }
        let range = match self.hovered_slot {
            Some(index) => self.slot_range_for(screen, index),
            None => self.default_sort_range(screen),
        };
        self.sort_container_range(screen, range);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `E`-key inventory schema the inventory render tests open.
    static INV_SCHEMA: MenuScreenSchema = MenuScreenSchema {
        menu_id: 255,
        name: "minecraft:inventory",
        screen: MenuScreenKind::Inventory,
        panel_w: 176.0,
        panel_h: 166.0,
        container_slots: &[],
        has_player_inventory: true,
        inventory_start: 9,
        slot_count: 46,
        inventory_origin_x: 8,
        inventory_origin_y: 84,
        buttons: &[],
        property_bars: &[],
        recipe_book: Some(RecipeBookKind::Crafting),
    };

    #[test]
    fn slot_grid_geometry_uses_vanilla_row_major_pitch() {
        let grid = SlotGridGeometry::new(8, 18, 9);
        assert_eq!(grid.slot_origin(0), (8, 18));
        assert_eq!(grid.slot_origin(8), (8 + 8 * SLOT_SIZE, 18));
        assert_eq!(grid.slot_origin(9), (8, 18 + SLOT_SIZE));
        assert_eq!(
            grid.slot_rect(10),
            UiRect::new(
                8 + SLOT_SIZE,
                18 + SLOT_SIZE,
                SLOT_SIZE as u32,
                SLOT_SIZE as u32,
            )
        );
    }

    #[test]
    fn player_inventory_slots_share_slot_grid_geometry() {
        let screen = ContainerScreenState::new(menu_schema(2).unwrap(), 1, 0, "Chest");
        assert_eq!(
            screen.slot_origin(27),
            Some((8, 85, SlotKind::Normal)),
            "first player-inventory row slot",
        );
        assert_eq!(
            screen.slot_origin(53),
            Some((8 + 8 * SLOT_SIZE, 85 + 2 * SLOT_SIZE, SlotKind::Normal)),
            "last slot of the third inventory row",
        );
        assert_eq!(
            screen.slot_origin(54),
            Some((8, 85 + PLAYER_HOTBAR_OFFSET, SlotKind::Normal)),
            "first hotbar slot keeps the vanilla four-pixel gap",
        );
        assert_eq!(
            screen.slot_origin(62),
            Some((
                8 + 8 * SLOT_SIZE,
                85 + PLAYER_HOTBAR_OFFSET,
                SlotKind::Normal
            )),
            "last hotbar slot",
        );
    }

    #[test]
    fn chest_skin_geometry_computes_exact_two_blit_crops() {
        let skin = ChestSkinGeometry::from_sheet(3, 352, 444).expect("integral 2x sheet");
        assert_eq!(skin.top_height(), 17 + 3 * SLOT_SIZE as u32);
        assert_eq!(skin.footer_height(), 96);

        let panel = UiRect::new(10, 20, 176, 168);
        let [top, footer] = skin.blits(panel);
        assert_eq!(top.dest, UiRect::new(10, 20, 176, 71));
        assert_eq!(
            (top.source_x, top.source_y, top.source_w, top.source_h),
            (0, 0, 352, 142)
        );
        assert_eq!(footer.dest, UiRect::new(10, 91, 176, 96));
        assert_eq!(
            (
                footer.source_x,
                footer.source_y,
                footer.source_w,
                footer.source_h
            ),
            (0, 252, 352, 192),
        );

        assert!(ChestSkinGeometry::from_sheet(3, 180, 222).is_none());
        assert!(ChestSkinGeometry::from_sheet(3, 352, 222).is_none());
    }

    #[test]
    fn chest_schema_uses_shared_chest_geometry() {
        let schema = menu_schema(2).expect("generic 9x3 schema");
        assert_eq!(schema.panel_w, ChestSkinGeometry::SHEET_WIDTH as f32);
        assert_eq!(schema.panel_h, 168.0);
        assert_eq!(schema.inventory_origin_y, 85);
    }

    #[test]
    fn modded_menu_id_opens_a_generic_fallback_screen() {
        // `menu_type` 42 is a modded registry id outside Vanilla's `0..=24`:
        // it must resolve to a usable generic container, not `None`.
        let schema = menu_schema_or_generic(42, None).expect("custom menu fallback");
        assert_eq!(schema.menu_id, 2, "middle generic_9x3 until content arrives");
        let screen = ContainerScreenState::new(schema, 7, 0, "Crate");
        assert_eq!(screen.slot_count(), 63);
        assert!(screen.schema().buttons.is_empty());
        assert!(screen.slot_origin(62).is_some(), "last hotbar slot renderable");

        // The server's `container_set_content` count sizes the fallback grid,
        // keeping the conventional 27+9 player-inventory tail.
        assert_eq!(menu_schema_or_generic(42, Some(63)).unwrap().menu_id, 2);
        assert_eq!(menu_schema_or_generic(9001, Some(90)).unwrap().menu_id, 5);
        // Container-only payloads (≤36 slots) use their own half directly.
        assert_eq!(menu_schema_or_generic(42, Some(9)).unwrap().menu_id, 0);

        // Vanilla and mount sentinel ids never take the fallback path.
        assert_eq!(menu_schema_or_generic(8, Some(63)).unwrap().menu_id, 8);
        assert_eq!(menu_schema_or_generic(1002, None).unwrap().menu_id, 1002);
        assert!(menu_schema_or_generic(-1, None).is_none());
    }

    pub(super) fn test_state(menu_id: u32) -> ContainerScreenState {
        ContainerScreenState::new(menu_schema(menu_id).unwrap(), 1, 0, "test")
    }

    pub(super) fn items(item_id: u32, count: u8) -> UiItemStack {
        UiItemStack::new(item_id, count).with_name(format!("item {item_id}"))
    }

    #[test]
    fn left_drag_emits_start_add_end_and_splits_evenly() {
        let mut screen = test_state(0);
        screen.set_cursor(Some(items(6, 9)));
        let start = screen.drag_start(-999, 0).expect("start");
        assert_eq!((start.slot, start.button, start.mode), (-999, 0, 5));
        let add_a = screen.drag_over(20, 0).expect("add a");
        assert_eq!((add_a.slot, add_a.button, add_a.mode), (20, 1, 5));
        let add_b = screen.drag_over(21, 0).expect("add b");
        assert_eq!((add_b.slot, add_b.button, add_b.mode), (21, 1, 5));
        // Re-hovering a collected slot must not emit a duplicate ADD_SLOT.
        assert!(screen.drag_over(20, 0).is_none());
        let end = screen.drag_end().expect("end");
        assert_eq!((end.slot, end.button, end.mode), (-999, 2, 5));
        // floor(9 / 2) = 4 per slot; the indivisible remainder stays.
        assert_eq!(screen.slot(20).unwrap().count, 4);
        assert_eq!(screen.slot(21).unwrap().count, 4);
        assert_eq!(screen.cursor.as_ref().unwrap().count, 1);
    }

    #[test]
    fn right_drag_places_one_item_per_slot() {
        let mut screen = test_state(0);
        screen.set_cursor(Some(items(7, 5)));
        let start = screen.drag_start(10, 1).expect("start");
        assert_eq!((start.slot, start.button), (-999, 4));
        // The press slot is collected once the pointer is observed over it.
        let add = screen.drag_over(10, 1).expect("add press slot");
        assert_eq!((add.slot, add.button), (10, 5));
        screen.drag_over(11, 1).expect("add second");
        screen.drag_over(12, 1).expect("add third");
        let end = screen.drag_end().expect("end");
        assert_eq!((end.slot, end.button), (-999, 6));
        assert_eq!(screen.slot(10).unwrap().count, 1);
        assert_eq!(screen.slot(11).unwrap().count, 1);
        assert_eq!(screen.slot(12).unwrap().count, 1);
        assert_eq!(screen.cursor.as_ref().unwrap().count, 2);
    }

    #[test]
    fn middle_drag_clones_full_stack_and_spends_the_carried_copy() {
        let mut screen = test_state(0);
        screen.set_infinite_materials(true);
        screen.set_cursor(Some(items(8, 3)));
        let start = screen.drag_start(-999, 2).expect("start");
        assert_eq!((start.slot, start.button), (-999, 8));
        screen.drag_over(20, 2).expect("add a");
        screen.drag_over(21, 2).expect("add b");
        let add = screen.drag_over(22, 2).expect("add c");
        assert_eq!(add.button, 9);
        let end = screen.drag_end().expect("end");
        assert_eq!(end.button, 10);
        for slot in [20, 21, 22] {
            assert_eq!(screen.slot(slot).unwrap().count, 64);
            assert_eq!(screen.slot(slot).unwrap().item_id, 8);
        }
        // The END branch charges `getMaxStackSize()` per painted slot against
        // the carried count (`cpu.java`), so a clone drag empties the cursor
        // instead of leaving the source stack behind.
        assert!(screen.cursor.is_none(), "the carried copy was spent");
    }

    #[test]
    fn single_slot_drag_falls_back_to_normal_click() {
        let mut screen = test_state(0);
        screen.set_cursor(Some(items(9, 6)));
        screen.drag_start(20, 0).expect("start");
        screen.drag_over(20, 0).expect("collect press slot");
        let end = screen.drag_end().expect("single-slot end");
        // Vanilla converts a one-slot quick-craft into a normal pickup.
        assert_eq!(end.mode, 0);
        assert_eq!(end.slot, 20);
        assert!(screen.cursor.is_none());
        assert_eq!(screen.slot(20).unwrap().count, 6);
    }

    #[test]
    fn drag_without_collected_slots_falls_back_to_click_outside() {
        let mut screen = test_state(0);
        screen.set_cursor(Some(items(10, 4)));
        screen.drag_start(-999, 0).expect("start outside");
        // Release without ever hovering an admittable slot: normal click at
        // the press point (-999) drops the carried stack like vanilla.
        let end = screen.drag_end().expect("fallback");
        assert_eq!(end.mode, 0);
        assert_eq!(end.slot, -999);
        assert!(screen.cursor.is_none());
    }

    #[test]
    fn drag_never_targets_output_or_incompatible_slots() {
        let mut screen = test_state(14); // furnace: 0 input, 1 fuel, 2 output
        screen.set_slot(0, items(11, 2));
        screen.set_cursor(Some(items(12, 8)));
        screen.drag_start(-999, 0).expect("start");
        // Output slot rejects placement; a different item also rejects.
        assert!(screen.drag_over(2, 0).is_none());
        assert!(screen.drag_over(0, 0).is_none());
        screen.drag_over(1, 0).expect("fuel slot admits");
        let end = screen.drag_end().expect("end");
        assert_eq!(end.mode, 0, "one collected slot falls back to pickup");
        assert_eq!(end.slot, 1);
        assert!(screen.slot(2).unwrap().is_empty());
        assert_eq!(screen.slot(0).unwrap().item_id, 11);
    }

    #[test]
    fn drag_requires_carried_items() {
        let mut screen = test_state(0);
        assert!(screen.drag_start(20, 0).is_none());
        assert!(screen.drag_start(-999, 0).is_none());
        assert!(screen.drag_end().is_none());
    }

    #[test]
    fn drag_ghost_preview_marks_collected_slots() {
        let mut screen = test_state(0);
        screen.set_cursor(Some(items(13, 8)));
        screen.drag_start(-999, 0).expect("start");
        screen.drag_over(20, 0).expect("add");
        screen.drag_over(21, 0).expect("add");
        let mut draw = crate::draw::UiDrawList::new();
        screen.render(800.0, 600.0, &mut draw);
        // Two collected slots of 8 -> ghost count 4 painted in accent.
        let accent_counts = draw
            .commands
            .iter()
            .filter(|cmd| {
                matches!(cmd, UiCommand::Text { color, text, .. }
                    if *color == palette::ACCENT && text == "4")
            })
            .count();
        assert_eq!(accent_counts, 2, "each collected slot previews count 4");
    }

    #[test]
    fn double_click_gathers_matching_stacks_to_cursor() {
        let mut screen = test_state(0);
        screen.set_cursor(Some(items(14, 2)));
        screen.set_slot(10, items(14, 30));
        screen.set_slot(20, items(14, 20));
        screen.set_slot(30, items(15, 64));
        let action = screen.click_mode(30, 0, 6).expect("collect");
        assert_eq!(action.mode, 6);
        assert_eq!(screen.cursor.as_ref().unwrap().count, 52);
        assert!(screen.slot(10).unwrap().is_empty());
        assert!(screen.slot(20).unwrap().is_empty());
        assert_eq!(screen.slot(30).unwrap().count, 64);
    }

    #[test]
    fn double_click_skips_output_slots() {
        let mut screen = test_state(14);
        screen.set_slot(2, items(16, 1)); // furnace output
        screen.set_slot(3, items(16, 5)); // player inventory
        screen.set_cursor(Some(items(16, 1)));
        screen.click_mode(3, 0, 6).expect("collect");
        assert_eq!(screen.cursor.as_ref().unwrap().count, 6);
        assert_eq!(screen.slot(2).unwrap().count, 1, "output untouched");
        assert!(screen.slot(3).unwrap().is_empty());
    }

    #[test]
    fn shift_click_hotbar_offhand_and_drop_shortcuts() {
        let mut screen = test_state(0);
        screen.set_slot(0, items(17, 10)); // container slot
        let quick = screen.click_with_shift(0, 0, true).expect("shift click");
        assert_eq!(quick.mode, 1);
        assert!(screen.slot(0).unwrap().is_empty());
        assert_eq!(screen.slot(9).unwrap().count, 10);

        screen.set_cursor(None);
        let swap = screen.click_mode(9, 3, 2).expect("hotbar swap");
        assert_eq!(swap.mode, 2);
        assert_eq!(swap.button, 3);
        assert!(screen.slot(9).unwrap().is_empty());
        let hotbar = (9 + 27 + 3) as i16;
        assert_eq!(screen.slot(hotbar as usize).unwrap().item_id, 17);
        assert_eq!(screen.slot(hotbar as usize).unwrap().count, 10);

        let drop_one = screen.click_mode(hotbar, 0, 4).expect("drop one");
        assert_eq!(drop_one.mode, 4);
        assert_eq!(screen.slot(hotbar as usize).unwrap().count, 9);
        let drop_all = screen.click_mode(hotbar, 1, 4).expect("drop stack");
        assert_eq!(drop_all.button, 1);
        assert!(screen.slot(hotbar as usize).unwrap().is_empty());
    }

    #[test]
    fn anvil_rename_accepts_letter_e_without_closing() {
        let mut screen = test_state(8);
        screen.rename_focused = true;
        // Typing 'e'/'E' in the rename field produces rename actions; the
        // screen state offers no close path, so the anvil stays open.
        let lower = screen.handle_rename_char('e').expect("rename 'e'");
        assert_eq!(lower, WorkstationAction::RenameItem("e".to_string()));
        let upper = screen.handle_rename_char('E').expect("rename 'E'");
        assert_eq!(upper, WorkstationAction::RenameItem("eE".to_string()));
        assert!(screen.rename_focused);
        assert_eq!(screen.rename_text, "eE");
        // Unfocused screens ignore rename input entirely.
        screen.rename_focused = false;
        assert!(screen.handle_rename_char('e').is_none());
    }

    #[test]
    fn creative_clone_pickup_copies_slot_without_removing() {
        let mut screen = test_state(0);
        screen.set_infinite_materials(true);
        screen.set_slot(10, items(18, 12));
        let action = screen.click(10, 2).expect("middle click clone");
        // `doClick`'s CLONE arm is protocol mode 3 with button 2, not a
        // PICKUP (mode 0) the server would merge or swap.
        assert_eq!(action.mode, 3);
        assert_eq!(action.button, 2);
        assert_eq!(action.slot, 10);
        assert!(action.changed_slots.is_empty(), "the slot is never touched");
        let carried = screen.cursor.as_ref().expect("cloned cursor stack");
        assert_eq!(carried.item_id, 18);
        // `copyWithCount(getMaxStackSize())`, not the slot's own count.
        assert_eq!(carried.count, 64);
        assert_eq!(action.carried_item.as_ref().map(|s| s.count), Some(64));
        assert_eq!(screen.slot(10).unwrap().count, 12, "slot unchanged");
    }

    #[test]
    fn survival_middle_click_never_clones() {
        let mut screen = test_state(0);
        // `hasInfiniteMaterials()` is false for the survival default: the
        // middle press is the pick-block key and never reaches the container.
        assert!(!screen.has_infinite_materials);
        screen.set_slot(10, items(18, 12));
        assert!(screen.click(10, 2).is_none(), "no CLONE packet in survival");
        assert!(screen.cursor.is_none(), "nothing may appear on the cursor");
        assert_eq!(screen.slot(10).unwrap().count, 12);
        // The same slot through the explicit mode-3 entry is refused too.
        assert!(screen.click_mode(10, 2, 3).is_none());
        assert!(screen.cursor.is_none());
    }

    #[test]
    fn creative_middle_drag_emits_the_clone_quick_craft_triple() {
        let mut screen = test_state(0);
        screen.set_infinite_materials(true);
        // The clone drag starts from a carried stack: `fot` only arms
        // `isQuickCrafting` while `menu.getCarried()` is non-empty.
        screen.set_cursor(Some(items(18, 64)));
        let start = screen.drag_start(-999, 2).expect("clone drag start");
        assert_eq!((start.slot, start.button, start.mode), (-999, 8, 5));
        let add_a = screen.drag_over(20, 2).expect("clone drag add a");
        assert_eq!((add_a.slot, add_a.button, add_a.mode), (20, 9, 5));
        let add_b = screen.drag_over(21, 2).expect("clone drag add b");
        assert_eq!((add_b.slot, add_b.button), (21, 9));
        // `(type == 2 || carried.count > slots)` lets a clone drag collect
        // more slots than the carried count.
        assert!(screen.drag_over(22, 2).is_some());
        let end = screen.drag_end().expect("clone drag end");
        assert_eq!((end.slot, end.button, end.mode), (-999, 10, 5));
        // `getQuickCraftPlaceCount` case 2 = `carried.getMaxStackSize()`.
        for slot in [20usize, 21, 22] {
            assert_eq!(screen.slot(slot).unwrap().count, 64, "slot {slot}");
        }
        // The END branch spends the carried count per slot, so the cursor is
        // emptied rather than left holding the clone source.
        assert!(screen.cursor.is_none(), "clone drag consumed the carried stack");
    }

    #[test]
    fn survival_middle_drag_is_not_a_quick_craft() {
        let mut screen = test_state(0);
        screen.set_cursor(Some(items(18, 64)));
        assert!(
            screen.drag_start(-999, 2).is_none(),
            "isValidQuickcraftType(2) requires hasInfiniteMaterials()"
        );
        assert!(screen.drag_mode.is_none());
        // A single collected slot is vanilla's no-op END: with fewer than two
        // slots vanilla re-runs `doClick(slot, 2, PICKUP)`, which rejects
        // button 2, so nothing is placed anywhere.
        screen.set_infinite_materials(true);
        screen.drag_start(-999, 2).expect("start");
        screen.drag_over(20, 2).expect("one slot");
        let end = screen.drag_end().expect("end packet still emitted");
        assert_eq!(end.button, 10);
        assert!(screen.slot(20).unwrap().is_empty(), "single-slot clone places nothing");
    }

    #[test]
    fn beacon_has_no_click_menu_button_vocabulary() {
        // `BeaconMenu` overrides no `clickMenuButton`; the screen's confirm
        // goes through `ServerboundSetBeaconPacket`.
        let mut beacon = test_state(9);
        assert!(beacon.schema().buttons.is_empty());
        assert!(
            beacon.button_click(0).is_none(),
            "button 0 is `ServerboundSetBeaconPacket`, never `0x0d`"
        );
        // The crafter's slot-toggle vocabulary is unaffected.
        let mut crafter = test_state(7);
        assert!(crafter.button_click(0).is_some());
        assert!(crafter.button_click(1).is_none());
    }

    // -----------------------------------------------------------------------
    // `GuiGraphics.renderItemDecorations`
    // -----------------------------------------------------------------------

    pub(super) type TextCommand = (i32, i32, u32, UiColor, String, bool);

    pub(super) fn text_commands(list: &UiDrawList) -> Vec<TextCommand> {
        list.commands
            .iter()
            .filter_map(|command| match command {
                UiCommand::Text {
                    x,
                    y,
                    scale,
                    color,
                    text,
                    shadow,
                } => Some((*x, *y, *scale, *color, text.clone(), *shadow)),
                _ => None,
            })
            .collect()
    }

    pub(super) fn fill_rects(list: &UiDrawList) -> Vec<(UiRect, UiColor)> {
        list.commands
            .iter()
            .filter_map(|command| match command {
                UiCommand::FillRect { rect, color } => Some((*rect, *color)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn item_count_lands_at_the_vanilla_origin_with_the_drop_shadow() {
        // `renderItemDecorations` 59–90: `drawString(font, count,
        // x + 19 - 2 - font.width(count), y + 6 + 3, 0xFFFFFF, true)`.
        let icon = UiRect::new(10, 20, 16, 16);
        let mut list = UiDrawList::new();
        render_item_decorations(
            &mut list,
            icon,
            1,
            &ItemDecorations {
                count: 64,
                ..ItemDecorations::default()
            },
        );
        let text = text_commands(&list);
        assert_eq!(text.len(), 1, "one count label: {text:?}");
        let (x, y, scale, color, label, shadow) = text[0].clone();
        let width = text_width("64", 1) as i32;
        assert_eq!((x, y), (icon.x + 17 - width, icon.y + 9), "count origin");
        assert!(shadow, "vanilla passes shadow = true (iconst_1 at 86)");
        assert_eq!(color, palette::TEXT, "0xFFFFFF label colour");
        assert_eq!(scale, 1);
        assert_eq!(label, "64");
        // A pristine single item draws nothing at all (15–28), while the
        // QUICK_CRAFT override label forces the row back at count 1.
        let mut single = UiDrawList::new();
        render_item_decorations(
            &mut single,
            icon,
            1,
            &ItemDecorations {
                count: 1,
                ..ItemDecorations::default()
            },
        );
        assert!(single.is_empty(), "count 1 with no override is silent");
        let mut overridden = UiDrawList::new();
        render_item_decorations(
            &mut overridden,
            icon,
            1,
            &ItemDecorations {
                count: 1,
                label: Some("64"),
                ..ItemDecorations::default()
            },
        );
        assert_eq!(text_commands(&overridden), text_commands(&list));
    }

    #[test]
    fn durability_bar_is_a_13x2_backing_plus_a_one_pixel_hsv_fill() {
        // 91–168: black `13 × 2` at `(x + 2, y + 13)`, then `barWidth × 1` of
        // `getBarColor | 0xFF000000` from the same origin — no border, no
        // 16 × 3 progress bar.
        let icon = UiRect::new(10, 20, 16, 16);
        let mut list = UiDrawList::new();
        render_item_decorations(
            &mut list,
            icon,
            1,
            &ItemDecorations {
                count: 1,
                damage: 50,
                max_damage: 100,
                ..ItemDecorations::default()
            },
        );
        let rects = fill_rects(&list);
        assert_eq!(rects.len(), 2, "backing + fill only: {rects:?}");
        assert_eq!(
            rects[0],
            (
                UiRect::new(icon.x + 2, icon.y + 13, 13, 2),
                ITEM_DURABILITY_BAR_BACKGROUND
            ),
            "13×2 opaque-black backing at (+2, +13)"
        );
        assert_eq!(
            rects[1],
            (
                // `round(13 - 50·13/100)` = 7 whole pixels, one tall.
                UiRect::new(icon.x + 2, icon.y + 13, 7, 1),
                UiColor::rgb(255, 255, 0)
            ),
            "barWidth×1 HSV fill at (+2, +13)"
        );
        assert!(
            !list
                .commands
                .iter()
                .any(|command| matches!(command, UiCommand::ProgressBar { .. })),
            "the bordered progress-bar idiom is not vanilla here"
        );
    }

    #[test]
    fn durability_bar_follows_is_bar_visible_not_just_max_durability() {
        let icon = UiRect::new(0, 0, 16, 16);
        let bar = |damage: i32, max_damage: i32| {
            let mut list = UiDrawList::new();
            render_item_decorations(
                &mut list,
                icon,
                1,
                &ItemDecorations {
                    count: 1,
                    damage,
                    max_damage,
                    ..ItemDecorations::default()
                },
            );
            fill_rects(&list)
        };
        // `isBarVisible` = damageable && damaged: a pristine item shows nothing.
        assert!(bar(0, 100).is_empty(), "undamaged stacks carry no bar");
        assert!(bar(0, 0).is_empty(), "not damageable, no bar");
        assert!(bar(5, 0).is_empty(), "not damageable, no bar");
        assert_eq!(bar(1, 100).len(), 2);
        // A bar at zero remaining keeps its black backing only.
        assert_eq!(
            bar(100, 100),
            vec![(UiRect::new(2, 13, 13, 2), ITEM_DURABILITY_BAR_BACKGROUND)]
        );
    }

    #[test]
    fn durability_bar_width_matches_item_get_bar_width() {
        // `cul.e(cuq)`: `clamp(round(13 - damage·13/max), 0, 13)`.
        assert_eq!(vanilla_durability_bar_width(0, 1561), 13);
        assert_eq!(vanilla_durability_bar_width(300, 1561), 11);
        assert_eq!(vanilla_durability_bar_width(780, 1561), 7);
        assert_eq!(vanilla_durability_bar_width(1560, 1561), 0);
        assert_eq!(vanilla_durability_bar_width(1561, 1561), 0);
        // `Mth.clamp` bounds both ends, so an out-of-range counter cannot
        // widen the bar past 13 or go negative.
        assert_eq!(vanilla_durability_bar_width(9999, 1561), 0);
        assert_eq!(vanilla_durability_bar_width(-5, 1561), 13);
        assert_eq!(vanilla_durability_bar_width(50, 100), 7);
        assert!(vanilla_bar_visible(50, 100));
        assert!(!vanilla_bar_visible(0, 100));
        assert!(!vanilla_bar_visible(50, 0));
    }

    #[test]
    fn durability_bar_color_sweeps_hsv_not_a_linear_channel_ramp() {
        // `cul.f(cuq)`: `Mth.hsvToRgb(max(0, (max − damage)/max)/3, 1, 1)`.
        // Green at full → yellow at half → red at empty, truncated per
        // channel (`Mth.clamp((int)(c · 255), 0, 255)`).
        assert_eq!(vanilla_durability_bar_color(0, 4), UiColor::rgb(0, 255, 0));
        // A linear `(remaining·255, …)` red/green ramp would answer
        // `(64, 191, 0)` here; the HSV sector answers `(127, 255, 0)`.
        assert_eq!(
            vanilla_durability_bar_color(1, 4),
            UiColor::rgb(127, 255, 0)
        );
        assert_eq!(
            vanilla_durability_bar_color(2, 4),
            UiColor::rgb(255, 255, 0)
        );
        assert_eq!(
            vanilla_durability_bar_color(3, 4),
            UiColor::rgb(255, 127, 0)
        );
        assert_eq!(vanilla_durability_bar_color(4, 4), UiColor::rgb(255, 0, 0));
        // Near-broken: hue 1/39, sector 0, `f = 6/39 = 0.1538`.4 → 39 of green.
        assert_eq!(
            vanilla_durability_bar_color(12, 13),
            UiColor::rgb(255, 39, 0)
        );
        assert_ne!(
            vanilla_durability_bar_color(1, 4),
            UiColor::rgb(191, 127, 0),
            "not the old linear ramp"
        );
    }

    #[test]
    fn painter_order_is_count_then_bar_then_cooldown_curtain() {
        let icon = UiRect::new(4, 6, 16, 16);
        let mut list = UiDrawList::new();
        render_item_decorations(
            &mut list,
            icon,
            1,
            &ItemDecorations {
                count: 3,
                damage: 5,
                max_damage: 10,
                cooldown: Some(0.5),
                ..ItemDecorations::default()
            },
        );
        let count = list
            .commands
            .iter()
            .position(|command| matches!(command, UiCommand::Text { .. }))
            .expect("count label");
        let bar = list
            .commands
            .iter()
            .position(|command| matches!(command, UiCommand::FillRect { rect, .. } if rect.h == 2))
            .expect("durability backing");
        let curtain = list
            .commands
            .iter()
            .position(|command| {
                matches!(command, UiCommand::FillRect { color, .. } if *color == ITEM_COOLDOWN_TINT)
            })
            .expect("cooldown curtain");
        assert!(
            count < bar && bar < curtain,
            "bytecode order 59–90, 91–168, 171–272: {count} {bar} {curtain}"
        );
        // The curtain covers the lower half, so it hides the bar it is drawn
        // over — the opposite of the pre-fix "bar on top of the wipe".
        let curtain_rect = list
            .commands
            .iter()
            .find_map(|command| match command {
                UiCommand::FillRect { rect, color } if *color == ITEM_COOLDOWN_TINT => Some(*rect),
                _ => None,
            })
            .expect("curtain rect");
        assert_eq!(curtain_rect, UiRect::new(icon.x, icon.y + 8, 16, 8));
    }

    #[test]
    fn cooldown_curtain_uses_mth_floor_and_ceil() {
        let icon = UiRect::new(100, 50, 16, 16);
        assert_eq!(
            vanilla_item_cooldown_curtain(icon, 1, 1.0),
            Some(UiRect::new(100, 50, 16, 16))
        );
        assert_eq!(
            vanilla_item_cooldown_curtain(icon, 1, 0.5),
            Some(UiRect::new(100, 58, 16, 8))
        );
        // `Mth.ceil(16 · 0.05)` = 1 pixel, where a truncating port answers 0
        // and drops the curtain entirely.
        assert_eq!(
            vanilla_item_cooldown_curtain(icon, 1, 0.05),
            Some(UiRect::new(100, 65, 16, 1))
        );
        // `Mth.ceil(16 · 0.3)` = 5, not 4.
        assert_eq!(
            vanilla_item_cooldown_curtain(icon, 1, 0.3),
            Some(UiRect::new(100, 61, 16, 5))
        );
        assert_eq!(vanilla_item_cooldown_curtain(icon, 1, 0.0), None);
        assert_eq!(vanilla_item_cooldown_curtain(icon, 1, -1.0), None);
        assert_eq!(vanilla_item_cooldown_curtain(icon, 1, f32::NAN), None);
    }

    #[test]
    fn damage_value_is_the_complement_of_the_stored_remaining_durability() {
        assert_eq!(UiItemStack::new(1, 1).damage_value(), 0);
        assert_eq!(
            UiItemStack::new(1, 1)
                .with_durability(300, 1561)
                .damage_value(),
            1261
        );
        assert_eq!(
            UiItemStack::new(1, 1)
                .with_durability(0, 100)
                .damage_value(),
            100
        );
        // Clamped into `0..=max` like `cuq.n()`.
        assert_eq!(
            UiItemStack::new(1, 1)
                .with_durability(500, 100)
                .damage_value(),
            0
        );
        assert_eq!(
            UiItemStack::new(1, 1)
                .with_durability(-40, 100)
                .damage_value(),
            100
        );
    }

    #[test]
    fn container_slots_paint_through_the_shared_decoration_painter() {
        // Production path: `render` → `draw_slots` → `draw_stack` →
        // `render_item_decorations`, relative to the slot's item origin.
        let mut screen = test_state(2);
        screen.set_slot(
            0,
            items(1, 5)
                .with_namespaced_id("minecraft:diamond_pickaxe")
                .with_durability(50, 100),
        );
        screen.set_item_cooldowns(&BTreeMap::from([(
            "minecraft:diamond_pickaxe".to_owned(),
            0.5f32,
        )]));
        let mut list = UiDrawList::new();
        screen.render(320.0, 240.0, &mut list);
        let panel = screen.panel_rect(320.0, 240.0);
        let slot = screen.slot_rect(0, panel).expect("slot 0");
        let count = text_commands(&list)
            .into_iter()
            .find(|(_, _, _, _, label, _)| label.as_str() == "5")
            .expect("stack count");
        assert_eq!(
            (count.0, count.1),
            (slot.x + 17 - text_width("5", 1) as i32, slot.y + 9),
            "count origin"
        );
        assert!(count.5, "count label is shadowed");
        let rects = fill_rects(&list);
        assert!(
            rects.contains(&(
                UiRect::new(slot.x + 2, slot.y + 13, 13, 2),
                ITEM_DURABILITY_BAR_BACKGROUND
            )),
            "13×2 backing at the slot-relative (+2, +13): {rects:?}"
        );
        assert!(
            rects.contains(&(
                UiRect::new(slot.x + 2, slot.y + 13, 7, 1),
                UiColor::rgb(255, 255, 0)
            )),
            "7×1 HSV fill over the backing"
        );
        assert!(rects.contains(&(UiRect::new(slot.x, slot.y + 8, 16, 8), ITEM_COOLDOWN_TINT)));
        assert!(!list.commands.iter().any(
            |command| matches!(command, UiCommand::ProgressBar { rect, .. } if rect.w == 16 && rect.h == 3)
        ));
    }

    #[test]
    fn carried_stack_paints_through_the_shared_decoration_painter() {
        let mut screen = test_state(0);
        screen.set_cursor(Some(items(1, 12).with_durability(99, 100)));
        let mut list = UiDrawList::new();
        screen.render(320.0, 240.0, &mut list);
        let icon = UiRect::new(320 - 24 + 2, 240 - 24 + 2, 16, 16);
        let count = text_commands(&list)
            .into_iter()
            .find(|(_, _, _, _, label, _)| label.as_str() == "12")
            .expect("carried stack count");
        assert_eq!(
            (count.0, count.1),
            (icon.x + 17 - text_width("12", 1) as i32, icon.y + 9)
        );
        assert!(count.5, "carried count is shadowed too");
        let rects = fill_rects(&list);
        assert!(rects.contains(&(
            UiRect::new(icon.x + 2, icon.y + 13, 13, 2),
            ITEM_DURABILITY_BAR_BACKGROUND
        )));
        assert!(
            rects.contains(&(
                UiRect::new(icon.x + 2, icon.y + 13, 13, 1),
                // One point of 100 used: the full 13-pixel fill, one
                // 255-scale step off pure green (`f = 0.98` in sector 1).
                UiColor::rgb(5, 255, 0)
            )),
            "13×1 near-full fill: {rects:?}"
        );
    }

    // -- Runtime (modded) `MenuType` screens --------------------------------

    /// A runtime menu exactly as a mod registers it: `"any_mod:crusher_menu"`
    /// with four `addSlot` registrations, a progress bar and an energy bar,
    /// each bound to its own `DataSlot` pair, plus the mod's own background
    /// texture key.
    fn crusher_menu() -> DynamicMenuSchema {
        DynamicMenuSchema::new("any_mod:crusher_menu", 176.0, 166.0)
            .with_slot(0, 44, 17, SlotKind::Input)
            .with_slot(1, 44, 53, SlotKind::Fuel)
            .with_slot(2, 116, 35, SlotKind::Output)
            .with_slot(3, 80, 35, SlotKind::Normal)
            .with_bar(DynamicBarDef::new(
                0,
                1,
                PropertyBarKind::Arrow,
                76,
                35,
                24,
                17,
            ))
            .with_bar(DynamicBarDef::new(
                2,
                3,
                PropertyBarKind::Energy,
                8,
                60,
                24,
                12,
            ))
            .with_texture("any_mod/gui/crusher")
    }

    #[test]
    fn dynamic_menu_schema_owns_the_layout_of_an_unknown_menu_type() {
        let mut screen = ContainerScreenState::from_dynamic_schema(crusher_menu(), 5, "Crusher");
        assert_eq!(screen.menu_resource_id(), Some("any_mod:crusher_menu"));
        assert_eq!(screen.window_id, 5);
        assert_eq!(screen.slot_count(), 4);
        // The owned schema — never the shared vanilla shell — owns geometry.
        assert_eq!(screen.panel_size(), (176.0, 166.0));
        assert_eq!(screen.dynamic_schema().map(|s| s.slots.len()), Some(4));
        let panel = screen.panel_rect(320.0, 240.0);
        assert_eq!((panel.w, panel.h), (176, 166));
        assert_eq!(screen.slot_origin(0), Some((44, 17, SlotKind::Input)));
        assert_eq!(screen.slot_origin(2), Some((116, 35, SlotKind::Output)));
        // The vanilla `minecraft:menu` id branches must all stay off.
        assert!(!screen.is_player_slot(3));
        assert!(screen.slot_kind(0).is_some());
        let layout = screen.layout(320.0, 240.0);
        assert_eq!(layout.slots.len(), 4);
        assert_eq!(layout.bars.len(), 2);
        assert!(layout.buttons.is_empty(), "no vanilla station buttons");

        // Bar fill ratios are the `DataSlot` values, not a constant table.
        screen.set_property(0, 120);
        screen.set_property(1, 200);
        screen.set_property(2, 4_000);
        screen.set_property(3, 16_000);
        let layout = screen.layout(320.0, 240.0);
        assert!((layout.bars[0].fraction - 0.6).abs() < 1e-6);
        assert!((layout.bars[1].fraction - 0.25).abs() < 1e-6);
        assert_eq!(
            screen.dynamic_bar_fraction(&crusher_menu().bars[1]),
            0.25,
            "the public DataSlot→fill mapping agrees with the painter"
        );
    }

    #[test]
    fn dynamic_menu_renders_slots_and_bars_through_the_shared_container_painter() {
        let mut screen = ContainerScreenState::from_dynamic_schema(crusher_menu(), 5, "Crusher");
        screen.set_property(0, 100);
        screen.set_property(1, 200);
        screen.set_property(2, 2_000);
        screen.set_property(3, 4_000);
        screen.set_slot(2, items(1, 3).with_durability(50, 100));
        let mut list = UiDrawList::new();
        screen.render(320.0, 240.0, &mut list);
        let panel = screen.panel_rect(320.0, 240.0);
        let output = screen.slot_rect(2, panel).expect("slot 2");
        // `render_item_decorations` still owns the stack chrome.
        assert!(fill_rects(&list).contains(&(
            UiRect::new(output.x + 2, output.y + 13, 13, 2),
            ITEM_DURABILITY_BAR_BACKGROUND
        )));
        let bars: Vec<(UiRect, f32)> = list
            .commands
            .iter()
            .filter_map(|command| match command {
                UiCommand::ProgressBar {
                    rect, fraction, ..
                } => Some((*rect, *fraction)),
                _ => None,
            })
            .collect();
        assert_eq!(bars.len(), 2);
        assert_eq!(
            bars[0].0,
            UiRect::new(panel.x + 76, panel.y + 35, 24, 17),
            "progress bar at the menu's own (x, y, w, h)"
        );
        assert!((bars[0].1 - 0.5).abs() < 1e-6);
        assert_eq!(bars[1].0, UiRect::new(panel.x + 8, panel.y + 60, 24, 12));
        // The energy bar is tinted apart from the vanilla accent pair, so a
        // modded machine's two gauges stay tellable apart on one panel.
        let fills: Vec<UiColor> = list
            .commands
            .iter()
            .filter_map(|command| match command {
                UiCommand::ProgressBar { fill, .. } => Some(*fill),
                _ => None,
            })
            .collect();
        assert_eq!(fills, vec![palette::ACCENT, palette::WARNING]);
    }

    #[test]
    fn dynamic_menu_updates_bars_from_data_slot_values() {
        let mut screen = ContainerScreenState::from_dynamic_schema(crusher_menu(), 5, "Crusher");
        assert_eq!(screen.dynamic_bar_fraction(&crusher_menu().bars[0]), 0.0);
        screen.set_property(0, 30);
        screen.set_property(1, 40);
        assert!((screen.dynamic_bar_fraction(&crusher_menu().bars[0]) - 0.75).abs() < 1e-6);
        screen.set_property(1, 0);
        // A zero capacity never divides: the vanilla `Arrow` bar falls back to
        // 1 so it saturates instead of dividing by zero.
        assert_eq!(screen.dynamic_bar_fraction(&crusher_menu().bars[0]), 1.0);
        // The runtime kinds read an unsynchronized capacity as empty, so a
        // machine that has not reported one never looks full.
        let energy = crusher_menu().bars[1];
        screen.set_property(2, 4_000);
        screen.set_property(3, 0);
        assert_eq!(screen.dynamic_bar_fraction(&energy), 0.0);
        screen.set_property(3, 8_000);
        assert!((screen.dynamic_bar_fraction(&energy) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn dynamic_menu_slot_click_round_trips_through_the_click_window_model() {
        let mut screen = ContainerScreenState::from_dynamic_schema(crusher_menu(), 5, "Crusher");
        screen.set_slot(2, items(7, 4));
        let panel = screen.panel_rect(320.0, 240.0);
        let output = screen.slot_rect(2, panel).expect("slot 2");
        let slot = screen
            .slot_at(output.x + 8, output.y + 8, 320.0, 240.0)
            .expect("hit test resolves the runtime slot");
        assert_eq!(i32::from(slot), 2);
        let action = screen.click_mode(slot, 0, 0).expect("pickup click");
        assert_eq!((action.window_id, action.slot, action.button, action.mode), (5, 2, 0, 0));
        assert_eq!(screen.cursor.as_ref().map(|stack| stack.count), Some(4));
        assert!(screen.slot(2).expect("slot 2").is_empty());
        // `Output` refuses placement, exactly as the vanilla schema would:
        // the click is routed but touches nothing.
        screen.set_cursor(Some(items(9, 2)));
        let refused = screen.click_mode(2, 0, 0).expect("click is still routed");
        assert!(refused.changed_slots.is_empty());
        assert!(screen.slot(2).expect("slot 2").is_empty());
        assert_eq!(screen.cursor.as_ref().map(|stack| stack.count), Some(2));
    }

    /// A vanilla container panel entry, 176×166 at the atlas origin — the
    /// shape `client-gpu` packs for a cropped `container/*.png`.
    pub(super) fn vanilla_panel_atlas(menu_id: u32) -> GuiSpriteAtlas {
        GuiSpriteAtlas::from_packed_with_container_panels(
            1,
            1,
            vec![0, 0, 0, 255],
            Vec::new(),
            vec![(
                menu_id,
                GuiSpriteUv {
                    uv_min: [0.0, 0.0],
                    uv_max: [1.0, 1.0],
                    width: 176,
                    height: 166,
                    nine_slice_border: [0; 4],
                },
            )],
        )
    }

    pub(super) fn painted_texts(list: &UiDrawList) -> Vec<(&str, UiColor)> {
        list.commands
            .iter()
            .filter_map(|command| match command {
                UiCommand::Text { text, color, .. } => Some((text.as_str(), *color)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn empty_workstation_slots_paint_no_demo_items() {
        // Vanilla renders no placeholder stack in an empty workstation slot:
        // only the well artwork, and an `InventoryMenu` well additionally
        // carries `getNoItemIcon`'s silhouette.
        for menu_id in [8u32, 9, 10, 11, 12, 13, 14, 21, 22, 24] {
            let screen = ContainerScreenState::new(menu_schema(menu_id).unwrap(), 1, 0, "Station");
            let mut list = UiDrawList::new();
            screen.render(800.0, 600.0, &mut list);
            let icons: Vec<&str> = list
                .commands
                .iter()
                .filter_map(|command| match command {
                    UiCommand::ItemIcon { item_id, .. } => Some(item_id.as_str()),
                    _ => None,
                })
                .collect();
            assert!(
                icons.is_empty(),
                "menu {menu_id} painted demo items into empty slots: {icons:?}"
            );
        }
    }

    #[test]
    fn skinned_panel_drops_the_invented_station_chrome() {
        let mut screen = ContainerScreenState::new(menu_schema(14).unwrap(), 1, 0, "Furnace");
        screen.set_property(0, 100);
        screen.set_property(1, 200);
        screen.set_property(2, 12);
        screen.set_property(3, 24);
        let atlas = vanilla_panel_atlas(14);
        let mut list = UiDrawList::new();
        screen.render_with_atlas(800.0, 600.0, None, &atlas, &mut list);

        let texts = painted_texts(&list);
        for banned in ["COOK", "CRAFT", "BREW", "Payment", "HOPPER", "SHULKER BOX"] {
            assert!(
                !texts.iter().any(|(text, _)| *text == banned),
                "the skinned panel still prints the invented {banned:?} caption"
            );
        }
        // Vanilla's own labels survive, in `0x404040` at `(8, 6)`.
        assert!(texts.iter().any(|(text, color)| *text == "Furnace"
            && *color == palette::TEXT_DARK));
        assert!(texts.iter().any(|(text, color)| *text == "Inventory"
            && *color == palette::TEXT_DARK));

        // Vanilla paints the flame fill upward and the cook arrow rightward;
        // a bordered `ProgressBar` would cover the panel's own outline.
        assert!(
            !list
                .commands
                .iter()
                .any(|command| matches!(command, UiCommand::ProgressBar { .. })),
            "the skinned furnace paints no invented progress bar"
        );
        let panel = screen.panel_rect(800.0, 600.0);
        let flame = UiRect::new(panel.x + 56, panel.y + 36 + 7, 14, 7);
        assert!(
            list.commands.iter().any(|command| matches!(
                command,
                UiCommand::FillRect { rect, .. } if *rect == flame
            )),
            "the lit flame fills the vanilla blit box from its bottom edge: {:?}",
            flame
        );
        let arrow = UiRect::new(panel.x + 79, panel.y + 34, 12, 16);
        assert!(
            list.commands.iter().any(|command| matches!(
                command,
                UiCommand::FillRect { rect, .. } if *rect == arrow
            )),
            "the cook arrow fills rightward inside the vanilla blit box"
        );
    }

    #[test]
    fn unsynced_loom_has_no_patterns_and_scrolls_by_grid_geometry() {
        let mut loom = ContainerScreenState::new(menu_schema(18).unwrap(), 1, 0, "Loom");
        assert!(
            loom.loom_patterns.is_empty(),
            "LoomMenu.getSelectablePatterns is the server's tag-filtered list"
        );
        loom.scroll_loom(3);
        assert_eq!(loom.loom_scroll_row, 0, "an empty list has no scroll window");

        // `RecipeGrid::LOOM`: 4 columns, 4 visible rows.
        loom.set_loom_patterns((0..30).map(|i| format!("minecraft:pattern_{i}")).collect());
        loom.scroll_loom_grid(999);
        assert_eq!(loom.loom_scroll_row, 30usize.div_ceil(4) - 4);
        loom.scroll_loom_grid(-999);
        assert_eq!(loom.loom_scroll_row, 0);

        // `RecipeGrid::STONECUTTER`: 4 columns, 3 visible rows.
        let mut stonecutter =
            ContainerScreenState::new(menu_schema(24).unwrap(), 1, 0, "Stonecutter");
        stonecutter.set_stonecutter_recipes((0..20).map(|i| format!("minecraft:r{i}")).collect());
        stonecutter.scroll_stonecutter_grid(999);
        assert_eq!(stonecutter.stonecutter_scroll_row, 20usize.div_ceil(4) - 3);
        stonecutter.scroll_stonecutter_grid(-999);
        assert_eq!(stonecutter.stonecutter_scroll_row, 0);
    }

    #[test]
    fn skinned_inventory_leaves_the_preview_well_to_the_panel_and_the_3d_rig() {
        let screen = ContainerScreenState::new(&INV_SCHEMA, 0, 0, "Inventory");
        let panel = screen.panel_rect(320.0, 240.0);
        let well = content_rect(
            panel,
            INVENTORY_PAPER_DOLL_X,
            INVENTORY_PAPER_DOLL_Y,
            INVENTORY_PAPER_DOLL_W,
            INVENTORY_PAPER_DOLL_H,
        );
        let paints_well = |list: &UiDrawList| {
            list.commands
                .iter()
                .any(|command| matches!(command, UiCommand::FillRect { rect, .. } if *rect == well))
        };

        // Skinned: the jar panel carries the black well and the host's 3D rig
        // paints the model into `inventory_paper_doll_rect_device`, so Megu
        // emits no flat mannequin.
        let mut skinned = UiDrawList::new();
        screen.render_with_atlas(320.0, 240.0, None, &vanilla_panel_atlas(255), &mut skinned);
        assert!(!paints_well(&skinned), "the panel already blits the well");

        // `InventoryScreen.renderLabels`: the crafting title at `titleLabelX = 97`
        // is the only label — no `container.inventory` caption under it.
        let labels = text_commands(&skinned);
        assert_eq!(labels.len(), 1, "the crafting title is the only label");
        assert_eq!(labels[0].0, panel.x + INVENTORY_TITLE_X);

        // No atlas: the vector fallback keeps the well and a legible portrait.
        let mut fallback = UiDrawList::new();
        screen.render(320.0, 240.0, &mut fallback);
        assert!(paints_well(&fallback), "the no-skin fallback keeps the well");
        // The portrait's head block, centred on the well with no pointer to
        // turn it: `cx - 7` with `cx = well.x + well.w / 2`.
        let head = UiRect::new(well.x + (well.w as i32) / 2 - 7, well.y + 8, 14, 14);
        assert!(
            fallback.commands.iter().any(|command| matches!(
                command,
                UiCommand::FillRect { rect, .. } if *rect == head
            )),
            "the no-skin fallback draws the 2D paper doll inside the well: {head:?}"
        );
    }

    #[test]
    fn dynamic_menu_background_is_the_menu_own_texture_key() {
        let screen = ContainerScreenState::from_dynamic_schema(crusher_menu(), 5, "Crusher");
        let mut atlas = GuiSpriteAtlas::default();
        // A key the pack did not ship is reported, never silently swapped.
        assert_eq!(
            screen.unresolved_panel_texture(&atlas),
            Some("any_mod/gui/crusher")
        );
        atlas.insert_named_sprite(
            "any_mod/gui/crusher",
            GuiSpriteUv {
                uv_min: [0.0, 0.0],
                uv_max: [1.0, 1.0],
                width: 176,
                height: 166,
                nine_slice_border: [0; 4],
            },
        );
        assert_eq!(screen.unresolved_panel_texture(&atlas), None);
        let mut list = UiDrawList::new();
        screen.render_with_atlas(320.0, 240.0, None, &atlas, &mut list);
        assert!(
            list.commands.iter().any(|command| matches!(
                command,
                UiCommand::ItemIcon { item_id, .. } if item_id.starts_with("@gui_uv:")
            )),
            "the mod's background key is packed as a GUI UV quad"
        );
    }

    #[test]
    fn dynamic_menu_schema_validation_is_fail_closed() {
        assert!(crusher_menu().validate().is_ok());
        assert_eq!(
            DynamicMenuSchema::new("no-namespace", 176.0, 166.0).validate(),
            Err(DynamicMenuSchemaError::InvalidMenuId(
                "no-namespace".to_owned()
            ))
        );
        assert_eq!(
            DynamicMenuSchema::new("any_mod:x", 0.0, 166.0).validate(),
            Err(DynamicMenuSchemaError::InvalidPanelSize)
        );
        assert_eq!(
            DynamicMenuSchema::new("any_mod:x", 176.0, 166.0)
                .with_slot(1, 8, 8, SlotKind::Normal)
                .validate(),
            Err(DynamicMenuSchemaError::NonDenseSlotIndex {
                position: 0,
                index: 1
            })
        );
        // The vanilla tables and the runtime path stay distinguishable.
        assert!(menu_schema(MODDED_MENU_ID).is_none());
        let screen = ContainerScreenState::from_dynamic_schema(crusher_menu(), 5, "Crusher");
        let vanilla = menu_schema(2).unwrap();
        assert!(screen.matches_dynamic_open("any_mod:crusher_menu", 5));
        assert!(!screen.matches_dynamic_open("any_mod:other", 5));
        assert!(!screen.matches_open(vanilla, 5));
        assert!(ContainerScreenState::new(vanilla, 5, 0, "Chest").matches_open(vanilla, 5));
    }

    #[test]
    fn inventory_paper_doll_rect_only_present_on_inventory_screen() {
        let inv = ContainerScreenState::new(&INV_SCHEMA, 0, 0, "Inventory");
        let panel = inv.panel_rect(320.0, 240.0);
        let rect = inv
            .inventory_paper_doll_rect(320.0, 240.0)
            .expect("inventory screen must expose paper-doll rect");
        assert_eq!(rect[0], (panel.x + INVENTORY_PAPER_DOLL_X) as f32);
        assert_eq!(rect[1], (panel.y + INVENTORY_PAPER_DOLL_Y) as f32);
        assert_eq!(rect[2], INVENTORY_PAPER_DOLL_W as f32);
        assert_eq!(rect[3], INVENTORY_PAPER_DOLL_H as f32);
        assert!(rect[0] >= panel.x as f32 && rect[0] + rect[2] <= (panel.x + panel.w as i32) as f32);
        assert!(rect[1] >= panel.y as f32 && rect[1] + rect[3] <= (panel.y + panel.h as i32) as f32);

        // Chest and Furnace must return None.
        let chest = ContainerScreenState::new(menu_schema(2).unwrap(), 1, 0, "Chest");
        assert_eq!(chest.inventory_paper_doll_rect(320.0, 240.0), None);
        assert_eq!(chest.inventory_paper_doll_view(320.0, 240.0), None);
        let furnace = ContainerScreenState::new(menu_schema(14).unwrap(), 2, 0, "Furnace");
        assert_eq!(furnace.inventory_paper_doll_rect(320.0, 240.0), None);
    }

    #[test]
    fn paper_doll_cursor_tracking_is_smooth_and_bounded() {
        let rect = [100.0, 40.0, 49.0, 70.0];
        let cx = rect[0] + rect[2] * 0.5;
        let cy = rect[1] + rect[3] * 0.5;

        // Centered or absent cursor faces straight forward.
        let idle = PlayerPaperDollView::from_rect_and_pointer(rect, None);
        assert_eq!((idle.head_yaw_deg, idle.head_pitch_deg, idle.body_yaw_deg), (0.0, 0.0, 0.0));
        let centered = PlayerPaperDollView::from_rect_and_pointer(rect, Some((cx, cy)));
        assert!(centered.head_yaw_deg.abs() < 1e-4);
        assert!(centered.head_pitch_deg.abs() < 1e-4);

        // Cursor to the right / below center turns smoothly and stays symmetric.
        let right_down = PlayerPaperDollView::from_rect_and_pointer(rect, Some((cx + 40.0, cy + 40.0)));
        assert!(right_down.head_yaw_deg < -25.0 && right_down.head_yaw_deg > -35.0);
        assert!(right_down.body_yaw_deg < -12.0 && right_down.body_yaw_deg > -18.0);
        assert!(right_down.head_pitch_deg > 12.0 && right_down.head_pitch_deg < 18.0);

        // Extreme far-offscreen cursor stays finite and clamped within vanilla bounds.
        let extreme = PlayerPaperDollView::from_rect_and_pointer(rect, Some((1.0e9, -1.0e9)));
        assert!(extreme.head_yaw_deg.is_finite() && extreme.head_yaw_deg.abs() <= 65.0);
        assert!(extreme.body_yaw_deg.is_finite() && extreme.body_yaw_deg.abs() <= 35.0);
        assert!(extreme.head_pitch_deg.is_finite() && extreme.head_pitch_deg.abs() <= 35.0);
        let nan = PlayerPaperDollView::from_rect_and_pointer(rect, Some((f32::NAN, f32::INFINITY)));
        assert_eq!((nan.head_yaw_deg, nan.head_pitch_deg, nan.body_yaw_deg), (0.0, 0.0, 0.0));
    }

    #[test]
    fn operator_items_tab_requires_op_creative_and_option() {
        let mut opts = crate::vanilla_options::VanillaOptions::default();
        assert!(!opts.operator_items_tab);
        assert!(!operator_items_tab_visible(true, &opts));
        opts.operator_items_tab = true;
        assert!(!operator_items_tab_visible(false, &opts));
        assert!(operator_items_tab_visible(true, &opts));

        let mut screen = ContainerScreenState::new(menu_schema(2).unwrap(), 1, 0, "Chest");
        assert!(!screen.shows_operator_items_tab(true, &opts));
        screen.set_infinite_materials(true);
        assert!(screen.shows_operator_items_tab(true, &opts));
        assert!(!screen.shows_operator_items_tab(false, &opts));
    }

    #[test]
    fn left_double_click_on_slot_gathers_partial_stacks_before_full_stacks() {
        let mut screen = test_state(0);
        // Slot 0 holds a full stack, slot 10 holds 10, slot 20 holds 20.
        screen.set_slot(0, items(14, 64));
        screen.set_slot(10, items(14, 10));
        screen.set_slot(20, items(14, 20));
        // Click 1 picks up slot 10 onto the cursor, emptying slot 10.
        let first = screen.click(10, 0).expect("first click pickup");
        assert_eq!(first.mode, 0);
        assert!(screen.slot(10).unwrap().is_empty());
        assert_eq!(screen.cursor.as_ref().unwrap().count, 10);
        // Click 2 on the now-empty slot 10 within 300ms triggers PICKUP_ALL:
        // pass 0 drains partial slot 20 (+20 -> 30) before pass 1 taps full
        // slot 0 (+34 -> 64, leaving 30 in slot 0).
        let second = screen.click(10, 0).expect("second click gather");
        assert_eq!(second.mode, 6);
        assert_eq!(screen.cursor.as_ref().unwrap().count, 64);
        assert!(
            screen.slot(20).unwrap().is_empty(),
            "partial stack must be drained before breaking full stacks"
        );
        assert_eq!(screen.slot(0).unwrap().count, 30);
    }

    #[test]
    fn player_inventory_shift_click_swaps_main_and_hotbar_not_crafting_grid() {
        static INV_SLOTS: &[SlotDef] = &[
            SlotDef::new(0, 154, 28, SlotKind::Output),
            SlotDef::new(1, 98, 18, SlotKind::Input),
            SlotDef::new(2, 116, 18, SlotKind::Input),
            SlotDef::new(3, 98, 36, SlotKind::Input),
            SlotDef::new(4, 116, 36, SlotKind::Input),
        ];
        static INV_SCHEMA: MenuScreenSchema = MenuScreenSchema {
            menu_id: 255,
            name: "minecraft:inventory",
            screen: MenuScreenKind::Inventory,
            panel_w: 176.0,
            panel_h: 166.0,
            container_slots: INV_SLOTS,
            has_player_inventory: true,
            inventory_start: 9,
            slot_count: 46,
            inventory_origin_x: 8,
            inventory_origin_y: 84,
            buttons: &[],
            property_bars: &[],
            recipe_book: None,
        };
        let mut inv = ContainerScreenState::new(&INV_SCHEMA, 0, 0, "Inventory");
        inv.set_slot(9, items(21, 16)); // main inventory
        let to_hotbar = inv.click_with_shift(9, 0, true).expect("main -> hotbar");
        assert_eq!(to_hotbar.mode, 1);
        assert!(inv.slot(9).unwrap().is_empty());
        assert_eq!(inv.slot(36).unwrap().count, 16);
        assert!(
            (1..=4).all(|s| inv.slot(s).unwrap().is_empty()),
            "2x2 crafting grid must stay empty"
        );

        let back_to_main = inv.click_with_shift(36, 0, true).expect("hotbar -> main");
        assert_eq!(back_to_main.mode, 1);
        assert!(inv.slot(36).unwrap().is_empty());
        assert_eq!(inv.slot(9).unwrap().count, 16);
        assert!((1..=4).all(|s| inv.slot(s).unwrap().is_empty()));
    }
}

#[cfg(test)]
mod recipe_book_tests {
    use super::*;

    fn inventory_screen() -> ContainerScreenState {
        static INV: MenuScreenSchema = MenuScreenSchema {
            menu_id: u32::MAX,
            name: "minecraft:inventory",
            screen: MenuScreenKind::Inventory,
            panel_w: 176.0,
            panel_h: 166.0,
            container_slots: &[],
            has_player_inventory: true,
            inventory_start: 9,
            slot_count: 46,
            inventory_origin_x: 8,
            inventory_origin_y: 84,
            buttons: &[],
            property_bars: &[],
            recipe_book: Some(RecipeBookKind::Crafting),
        };
        ContainerScreenState::new(&INV, 0, 0, "Inventory")
    }

    fn entry(id: &str, tab: &str, craftable: bool, grid: &[&str]) -> RecipeBookEntry {
        RecipeBookEntry {
            id: format!("minecraft:{id}"),
            output: format!("minecraft:{id}"),
            output_name: id.to_owned(),
            output_count: 1,
            tab: tab.to_owned(),
            craftable,
            grid: grid
                .iter()
                .map(|cell| (!cell.is_empty()).then(|| format!("minecraft:{cell}")))
                .collect(),
        }
    }

    fn book_with(kind: RecipeBookKind, entries: Vec<RecipeBookEntry>, tabs: &[&str]) -> RecipeBookUiState {
        let mut book = RecipeBookUiState::new(kind, UiLang::En);
        let mut all = vec![RecipeBookTab::all(UiLang::En)];
        for tab in tabs {
            all.push(RecipeBookTab {
                id: (*tab).to_owned(),
                label: (*tab).to_owned(),
            });
        }
        book.tabs = all;
        book.entries = entries;
        book
    }

    fn open_book(screen: &mut ContainerScreenState) {
        if screen.recipe_book().is_none() {
            let kind = screen.recipe_book_kind().expect("book-capable screen");
            screen.set_recipe_book(RecipeBookUiState::new(kind, UiLang::En));
        }
        let (vw, vh) = (640.0, 360.0);
        let rect = screen.recipe_book_button_rect(vw, vh).expect("book button");
        let action = screen.click_at_with_button(
            rect.x + 1,
            rect.y + 1,
            vw,
            vh,
            0,
        );
        assert_eq!(
            action,
            Some(WorkstationAction::RecipeBookSettings {
                book_type: screen.recipe_book_kind().unwrap().wire_id(),
                open: true,
                filtering: false,
            })
        );
    }

    /// The toggle sits where the vanilla screen class puts it, and the click
    /// emits `recipe_book_change_settings` for that book.
    #[test]
    fn book_button_uses_vanilla_offsets_and_toggles_the_book() {
        let mut inventory = inventory_screen();
        let panel = inventory.panel_rect(640.0, 360.0);
        let rect = inventory.recipe_book_button_rect(640.0, 360.0).unwrap();
        assert_eq!(rect.x, panel.x + 104);
        assert_eq!(rect.y, panel.y + 61);
        assert_eq!((rect.w, rect.h), (20, 18));
        open_book(&mut inventory);
        assert!(inventory.recipe_book_open());

        let crafting = ContainerScreenState::new(menu_schema(12).unwrap(), 3, 0, "Craft");
        let panel = crafting.panel_rect(640.0, 360.0);
        let rect = crafting.recipe_book_button_rect(640.0, 360.0).unwrap();
        assert_eq!((rect.x - panel.x, rect.y - panel.y), (5, 35));

        for menu_id in [10u32, 14, 22] {
            let furnace = ContainerScreenState::new(menu_schema(menu_id).unwrap(), 4, 0, "Furnace");
            let panel = furnace.panel_rect(640.0, 360.0);
            let rect = furnace.recipe_book_button_rect(640.0, 360.0).unwrap();
            assert_eq!((rect.x - panel.x, rect.y - panel.y), (20, 35));
        }
        // A menu without a `RecipeBookComponent` has no button at all.
        let chest = ContainerScreenState::new(menu_schema(2).unwrap(), 1, 0, "Chest");
        assert!(chest.recipe_book_button_rect(640.0, 360.0).is_none());
    }

    /// Opening the book shifts the container panel and docks the 147×166 book
    /// panel flush against it — never overlapping, never off-viewport.
    #[test]
    fn open_book_panel_is_adjacent_at_every_viewport() {
        for (vw, vh) in [
            (640.0, 360.0),
            (854.0, 480.0),
            (1280.0, 720.0),
            (1920.0, 1080.0),
            (324.0, 240.0),
        ] {
            let mut screen = inventory_screen();
            screen.set_recipe_book(book_with(RecipeBookKind::Crafting, Vec::new(), &[]));
            open_book(&mut screen);
            let panel = screen.panel_rect(vw, vh);
            let book = screen.recipe_book_panel_rect(vw, vh).expect("open book");
            assert_eq!((book.w, book.h), (147, 166), "{vw}x{vh}");
            assert_eq!(book.y, panel.y, "the pair shares one baseline");
            assert!(book.x >= 0, "{vw}x{vh}: book stays on screen");
            assert!(
                book.x + book.w as i32 <= panel.x,
                "{vw}x{vh}: book {}..{} overlaps panel {}",
                book.x,
                book.x + book.w as i32,
                panel.x
            );
            assert!(panel.x + panel.w as i32 <= vw as i32, "{vw}x{vh}: panel on screen");
            // Closed, the book panel is absent and the panel is centred again.
            let mut closed = inventory_screen();
            closed.set_recipe_book(book_with(RecipeBookKind::Crafting, Vec::new(), &[]));
            assert!(closed.recipe_book_panel_rect(vw, vh).is_none());
            assert_eq!(
                closed.panel_rect(vw, vh).x,
                (vw as i32 - 176) / 2,
                "{vw}x{vh}: a closed book leaves vanilla centring intact"
            );
        }
    }

    /// Tab, craftable-only and search filters compose, and the page count
    /// follows the filtered list.
    #[test]
    fn tab_craftable_and_search_filters_compose() {
        let mut book = book_with(
            RecipeBookKind::Crafting,
            vec![
                entry("oak_planks", "building", true, &[]),
                entry("stick", "misc", true, &[]),
                entry("iron_pickaxe", "equipment", false, &[]),
                entry("redstone_torch", "redstone", false, &[]),
            ],
            &["equipment", "building", "misc", "redstone"],
        );
        assert_eq!(book.tabs.len(), 5, "All + the four data categories");
        assert_eq!(book.visible().len(), 4);

        book.select_tab(2);
        assert_eq!(book.selected_tab_id(), "building");
        assert_eq!(book.visible().len(), 1);
        assert_eq!(book.visible()[0].id, "minecraft:oak_planks");

        book.select_tab(0);
        book.toggle_filter();
        assert!(book.filtering_craftable);
        assert_eq!(book.visible().len(), 2, "only the craftable pair");
        assert!(book.visible().iter().all(|entry| entry.craftable));

        book.set_search("pick");
        assert_eq!(book.visible().len(), 0, "craftable + search compose");
        book.toggle_filter();
        assert_eq!(book.visible().len(), 1, "search alone finds the pickaxe");
        assert_eq!(book.visible()[0].id, "minecraft:iron_pickaxe");
        book.set_search("");
        assert_eq!(book.visible().len(), 4);
    }

    /// 20 recipes fill one page; the page buttons step and clamp.
    #[test]
    fn pagination_shows_twenty_entries_per_page() {
        let entries: Vec<RecipeBookEntry> = (0..45)
            .map(|index| entry(&format!("item{index}"), RECIPE_BOOK_ALL_TAB, true, &[]))
            .collect();
        let mut book = book_with(RecipeBookKind::Crafting, entries, &[]);
        assert_eq!(RECIPE_BOOK_PAGE_LEN, 20);
        assert_eq!(book.page_count(), 3);
        assert_eq!(book.page_entries().len(), 20);
        book.step_page(1);
        assert_eq!(book.page, 1);
        assert_eq!(book.page_entries()[0].id, "minecraft:item20");
        book.step_page(1);
        assert_eq!(book.page, 2);
        assert_eq!(book.page_entries().len(), 5, "last page holds the remainder");
        book.step_page(1);
        assert_eq!(book.page, 2, "stepping past the end clamps");
        // A filter that shrinks the list re-clamps the page.
        book.set_search("item1");
        assert_eq!(book.page, 0);
        assert_eq!(book.page_count(), 1);
    }

    /// Clicking a recipe cell asks the server to place it, and Shift becomes
    /// vanilla's fill-every-slot `make_all` flag.
    #[test]
    fn recipe_click_places_with_shift_make_all() {
        let mut screen = ContainerScreenState::new(menu_schema(12).unwrap(), 5, 0, "Craft");
        screen.set_recipe_book(book_with(
            RecipeBookKind::Crafting,
            vec![entry("oak_planks", RECIPE_BOOK_ALL_TAB, true, &["", "oak_log", ""])],
            &[],
        ));
        open_book(&mut screen);
        let panel = screen.recipe_book_panel_rect(640.0, 360.0).unwrap();
        let cell = screen.recipe_book_cell_rect(panel, 0);
        let action = screen.click_at_with_button_mods(cell.x + 2, cell.y + 2, 640.0, 360.0, 0, true);
        assert_eq!(
            action,
            Some(WorkstationAction::PlaceRecipe {
                window_id: 5,
                recipe: "minecraft:oak_planks".to_owned(),
                make_all: true,
            })
        );
        // The plain click sends the same recipe with `make_all = false`.
        let action = screen.click_at_with_button(cell.x + 2, cell.y + 2, 640.0, 360.0, 0);
        assert_eq!(
            action,
            Some(WorkstationAction::PlaceRecipe {
                window_id: 5,
                recipe: "minecraft:oak_planks".to_owned(),
                make_all: false,
            })
        );
    }

    /// A highlighted recipe spends its "new" badge on the click that opens it,
    /// which is the `recipe_book_seen_recipe` half of the same press.
    #[test]
    fn highlighted_recipe_click_queues_seen_recipe() {
        let mut screen = ContainerScreenState::new(menu_schema(12).unwrap(), 5, 0, "Craft");
        let mut book = book_with(
            RecipeBookKind::Crafting,
            vec![entry("oak_planks", RECIPE_BOOK_ALL_TAB, true, &[])],
            &[],
        );
        book.highlighted.insert("minecraft:oak_planks".to_owned());
        screen.set_recipe_book(book);
        open_book(&mut screen);
        let panel = screen.recipe_book_panel_rect(640.0, 360.0).unwrap();
        let cell = screen.recipe_book_cell_rect(panel, 0);
        let action = screen.click_at(cell.x + 2, cell.y + 2, 640.0, 360.0);
        assert!(matches!(action, Some(WorkstationAction::PlaceRecipe { .. })));
        assert_eq!(
            screen.take_pending_actions(),
            vec![WorkstationAction::SeenRecipe(
                "minecraft:oak_planks".to_owned()
            )]
        );
        assert!(
            !screen
                .recipe_book()
                .unwrap()
                .highlighted
                .contains("minecraft:oak_planks"),
            "the badge is spent"
        );
        // A non-highlighted recipe queues nothing.
        screen.click_at(cell.x + 2, cell.y + 2, 640.0, 360.0);
        assert!(screen.take_pending_actions().is_empty());
    }

    /// The attached ghost recipe maps its ingredients onto the grid slots of
    /// every book-capable menu: 3×3 crafting, 2×2 inventory, 1-cell furnace.
    #[test]
    fn ghost_recipe_cells_map_to_input_slots() {
        let mut crafting = ContainerScreenState::new(menu_schema(12).unwrap(), 5, 0, "Craft");
        let mut book = book_with(
            RecipeBookKind::Crafting,
            vec![entry("oak_planks", RECIPE_BOOK_ALL_TAB, true, &["oak_log"; 9])],
            &[],
        );
        book.open = true;
        crafting.set_recipe_book(book);
        crafting.ghost_recipe = Some("minecraft:oak_planks".to_owned());
        let cells = crafting.ghost_recipe_cells();
        assert_eq!(cells.len(), 9);
        assert_eq!(cells.get(&1).map(String::as_str), Some("minecraft:oak_log"));
        assert_eq!(cells.get(&9).map(String::as_str), Some("minecraft:oak_log"));

        // The inventory's own 2×2 grid crops the same recipe to slots 1..=4.
        let mut inventory = inventory_screen();
        let mut book = book_with(
            RecipeBookKind::Crafting,
            vec![entry("oak_planks", RECIPE_BOOK_ALL_TAB, true, &["oak_log", "oak_log", "oak_log", "oak_log", "oak_log", "oak_log", "oak_log", "oak_log", "oak_log"])],
            &[],
        );
        book.open = true;
        inventory.set_recipe_book(book);
        inventory.ghost_recipe = Some("minecraft:oak_planks".to_owned());
        let cells = inventory.ghost_recipe_cells();
        assert_eq!(cells.keys().copied().collect::<Vec<_>>(), vec![1, 2, 3, 4]);

        // A smoker's single input is slot 0.
        let mut smoker = ContainerScreenState::new(menu_schema(22).unwrap(), 7, 0, "Smoker");
        smoker.set_recipe_book(book_with(
            RecipeBookKind::Smoker,
            vec![entry("cooked_beef", RECIPE_BOOK_ALL_TAB, true, &["beef"])],
            &[],
        ));
        smoker.ghost_recipe = Some("minecraft:cooked_beef".to_owned());
        let cells = smoker.ghost_recipe_cells();
        assert_eq!(cells.get(&0).map(String::as_str), Some("minecraft:beef"));
        assert_eq!(cells.len(), 1);
    }

    /// The painter emits the book panel, the widget chrome, the item icons and
    /// the ghost overlay — the production render path, not a helper.
    #[test]
    fn render_paints_book_panel_icons_and_ghost_overlay() {
        let mut screen = ContainerScreenState::new(menu_schema(12).unwrap(), 5, 0, "Craft");
        let mut book = book_with(
            RecipeBookKind::Crafting,
            vec![
                entry("oak_planks", RECIPE_BOOK_ALL_TAB, true, &["oak_log", "", ""]),
                entry("stick", RECIPE_BOOK_ALL_TAB, false, &[]),
            ],
            &[],
        );
        book.open = true;
        book.highlighted.insert("minecraft:oak_planks".to_owned());
        screen.set_recipe_book(book);
        screen.ghost_recipe = Some("minecraft:oak_planks".to_owned());
        let panel = screen.panel_rect(640.0, 360.0);
        let book_panel = screen.recipe_book_panel_rect(640.0, 360.0).unwrap();
        let mut out = UiDrawList::new();
        screen.render(640.0, 360.0, &mut out);

        assert!(
            out.commands.iter().any(|command| matches!(
                command,
                UiCommand::FillRect { rect, .. }
                    if *rect == book_panel
            )),
            "the 147×166 book panel is painted"
        );
        let icons: Vec<&str> = out
            .commands
            .iter()
            .filter_map(|command| match command {
                UiCommand::ItemIcon { item_id, .. } => Some(item_id.as_str()),
                _ => None,
            })
            .collect();
        assert!(icons.contains(&"minecraft:oak_planks"), "cell icon: {icons:?}");
        assert!(
            icons.iter().filter(|id| **id == "minecraft:oak_log").count() == 1,
            "the ghost ingredient is painted into its input slot: {icons:?}"
        );
        // The ghost overlay is the translucent red wash over that slot.
        let ghost_slot = screen
            .slot_rect(1, panel)
            .expect("the first grid cell has a slot");
        assert!(
            out.commands.iter().any(|command| matches!(
                command,
                UiCommand::FillRect { rect, color }
                    if *rect == ghost_slot && color.a < 255
            )),
            "a tinted ghost wash covers the input slot"
        );
        // The page counter is painted as text.
        assert!(out.commands.iter().any(|command| matches!(
            command,
            UiCommand::Text { text, .. } if text.as_str() == "1/1"
        )));
    }

    /// The toggle and the filter are the only book widgets that talk to the
    /// server; tabs, pages and the search field stay screen-local.
    #[test]
    fn only_toggle_and_filter_emit_settings_packets() {
        let mut screen = inventory_screen();
        let mut book = book_with(
            RecipeBookKind::Crafting,
            vec![
                entry("oak_planks", "building", true, &[]),
                entry("stick", "misc", true, &[]),
            ],
            &["building", "misc"],
        );
        book.open = true;
        screen.set_recipe_book(book);
        let panel = screen.recipe_book_panel_rect(640.0, 360.0).unwrap();

        // Category tab: local selection, no packet.
        let tab = screen.recipe_book_tab_rect(panel, 1);
        assert_eq!(
            screen.click_at(tab.x + 2, tab.y + 2, 640.0, 360.0),
            None
        );
        assert_eq!(screen.recipe_book().unwrap().selected_tab_id(), "building");

        // Search field: focus only.
        let search = screen.recipe_book_search_rect(panel);
        assert_eq!(screen.click_at(search.x + 2, search.y + 2, 640.0, 360.0), None);
        assert!(screen.recipe_book_search_focused());
        if let Some(book) = screen.recipe_book_mut() {
            book.push_search_char('s');
        }
        assert_eq!(screen.recipe_book().unwrap().search, "s");
        assert_eq!(screen.recipe_book().unwrap().visible().len(), 1);

        // Craftable-only toggle: `recipe_book_change_settings` with the new flag.
        let filter = screen.recipe_book_filter_rect(panel);
        assert_eq!(
            screen.click_at(filter.x + 2, filter.y + 2, 640.0, 360.0),
            Some(WorkstationAction::RecipeBookSettings {
                book_type: 0,
                open: true,
                filtering: true,
            })
        );
        assert!(screen.recipe_book().unwrap().filtering_craftable);
        assert!(!screen.recipe_book_search_focused(), "the click leaves the field");
    }
}

#[cfg(test)]
mod workstation_ui_parity_tests {
    use super::tests::{fill_rects, items, painted_texts, test_state, text_commands};
    use super::*;

    // -----------------------------------------------------------------------
    // `AnvilScreen` / `EnchantmentScreen` / `BeaconScreen`
    // -----------------------------------------------------------------------

    /// An atlas carrying only named `container/*` widget sprites — the shape
    /// `client-gpu` packs for `sprites/container/…`.
    fn named_widget_atlas(keys: &[&str]) -> GuiSpriteAtlas {
        let mut atlas = GuiSpriteAtlas::from_packed_with_container_panels(
            1,
            1,
            vec![0, 0, 0, 255],
            Vec::new(),
            Vec::new(),
        );
        for key in keys {
            atlas.insert_named_sprite(
                *key,
                GuiSpriteUv {
                    uv_min: [0.0, 0.0],
                    uv_max: [1.0, 1.0],
                    width: 108,
                    height: 19,
                    nine_slice_border: [0; 4],
                },
            );
        }
        atlas
    }

    /// Destinations of the `@gui_uv:` sprite commands — i.e. jar artwork.
    fn sprite_rects(list: &UiDrawList) -> Vec<UiRect> {
        list.commands
            .iter()
            .filter_map(|command| match command {
                UiCommand::ItemIcon { rect, item_id } if item_id.starts_with("@gui_uv:") => {
                    Some(*rect)
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn anvil_rename_field_is_the_vanilla_edit_box_inside_the_sprite() {
        let mut screen = test_state(8);
        let panel = screen.panel_rect(854.0, 480.0);
        let field = screen.rename_input_rect(854.0, 480.0).expect("anvil field");
        // `new EditBox(font, i + 62, j + 24, 103, 12, …)`.
        assert_eq!(field, UiRect::new(panel.x + 62, panel.y + 24, 103, 12));
        // Inside the `container/anvil/text_field` sprite
        // (`blitSprite(TEXT_FIELD_SPRITE, i + 59, j + 20, 110, 16)`).
        let sprite = content_rect(panel, 59, 20, 110, 16);
        assert!(field.x >= sprite.x && field.y >= sprite.y);
        assert!(field.right() <= sprite.right());
        assert_eq!(field.bottom(), sprite.bottom());
        // The retired `(29, 27, 96, 12)` sat on the panel's hammer artwork and
        // reached into the input wells; the vanilla box clears every slot.
        for def in screen.schema().container_slots {
            let well = content_rect(panel, def.x, def.y, SLOT_SIZE, SLOT_SIZE);
            assert!(
                !field.intersects(well),
                "the rename field overlaps slot {}",
                def.index
            );
        }
        // It is the click target: inside focuses, outside drops focus.
        assert_eq!(
            screen.click_at(field.x + 1, field.y + 1, 854.0, 480.0),
            None
        );
        assert!(screen.rename_focused);
        assert_eq!(
            screen.click_at(panel.x + 6, panel.y + 150, 854.0, 480.0),
            None
        );
        assert!(!screen.rename_focused);
    }

    #[test]
    fn anvil_rename_field_paints_the_jar_text_field_sprite() {
        let mut screen = test_state(8);
        let panel = screen.panel_rect(854.0, 480.0);
        let sprite = content_rect(panel, 59, 20, 110, 16);
        // Slot 0 empty → `text_field_disabled`.
        let disabled_only = named_widget_atlas(&["container/anvil/text_field_disabled"]);
        let mut list = UiDrawList::new();
        screen.render_with_atlas(854.0, 480.0, None, &disabled_only, &mut list);
        assert!(sprite_rects(&list).contains(&sprite));
        assert!(
            !fill_rects(&list)
                .iter()
                .any(|(rect, color)| *rect == sprite && *color == palette::TOOLTIP_BG),
            "the vector box must yield to the jar sprite"
        );

        // Slot 0 filled → `text_field`; an atlas that only carries the disabled
        // sprite falls back to the vector box rather than reusing it.
        screen.set_slot(0, items(1, 1));
        let mut filled = UiDrawList::new();
        screen.render_with_atlas(854.0, 480.0, None, &disabled_only, &mut filled);
        assert!(!sprite_rects(&filled).contains(&sprite));
        assert!(fill_rects(&filled)
            .iter()
            .any(|(rect, color)| *rect == sprite && *color == palette::TOOLTIP_BG));

        let both = named_widget_atlas(&[
            "container/anvil/text_field",
            "container/anvil/text_field_disabled",
        ]);
        let mut filled = UiDrawList::new();
        screen.render_with_atlas(854.0, 480.0, None, &both, &mut filled);
        assert!(sprite_rects(&filled).contains(&sprite));
    }

    #[test]
    fn anvil_repair_cost_is_right_aligned_and_colour_coded() {
        let mut screen = test_state(8);
        let panel = screen.panel_rect(854.0, 480.0);
        let panel_w = panel.w as i32;
        let lang = screen.ui_language;
        let label = |cost: i16| format!("{}: {cost}", tr(lang, "Repair Cost", "修理コスト"));

        // A payable repair: right-aligned at `imageWidth - 8 - width`, `y = 69`,
        // in `#80FF20` over its own translucent box.
        screen.set_property(0, 7);
        let mut list = UiDrawList::new();
        screen.render(854.0, 480.0, &mut list);
        let text = label(7);
        let text_w = text_width(&text, 1) as i32;
        let (x, y) = (panel.x + panel_w - 8 - text_w, panel.y + 69);
        assert!(
            text_commands(&list)
                .iter()
                .any(|(tx, ty, _, color, painted, _)| *painted == text
                    && *color == ANVIL_COST_AFFORDABLE
                    && (*tx, *ty) == (x, y)),
            "the repair cost is not right-aligned at {x},{y} in #80FF20"
        );
        let backing = UiRect::new(
            x - vm::ANVIL_COST_BOX_PAD,
            y - vm::ANVIL_COST_BOX_PAD,
            (text_w + 2 * vm::ANVIL_COST_BOX_PAD) as u32,
            vm::FONT_LINE_HEIGHT + 2 * vm::ANVIL_COST_BOX_PAD as u32,
        );
        assert!(
            fill_rects(&list)
                .iter()
                .any(|(rect, color)| *rect == backing && *color == ANVIL_COST_BACKING),
            "the cost label has no #4F000000 backing box"
        );

        // A cost the player cannot pay keeps the label and turns it red.
        screen.set_player_experience_level(Some(3));
        let mut broke = UiDrawList::new();
        screen.render(854.0, 480.0, &mut broke);
        assert!(text_commands(&broke)
            .iter()
            .any(|(_, _, _, color, painted, _)| *painted == text
                && *color == ANVIL_COST_TOO_EXPENSIVE));

        // `cost >= 40` outside creative is "Too Expensive!".
        screen.set_property(0, 40);
        let mut refused = UiDrawList::new();
        screen.render(854.0, 480.0, &mut refused);
        let too = tr(screen.ui_language, "Too Expensive!", "高すぎます！");
        assert!(text_commands(&refused)
            .iter()
            .any(|(_, _, _, color, painted, _)| painted.as_str() == too
                && *color == ANVIL_COST_TOO_EXPENSIVE));

        // Creative never refuses: the same cost prints as a payable repair.
        screen.set_infinite_materials(true);
        let mut creative = UiDrawList::new();
        screen.render(854.0, 480.0, &mut creative);
        let paid = label(40);
        assert!(text_commands(&creative)
            .iter()
            .any(
                |(_, _, _, color, painted, _)| *painted == paid && *color == ANVIL_COST_AFFORDABLE
            ));

        // A free repair (`cost <= 0`) draws no footer at all.
        screen.set_property(0, 0);
        let mut free = UiDrawList::new();
        screen.render(854.0, 480.0, &mut free);
        assert!(!text_commands(&free)
            .iter()
            .any(|(_, ty, _, _, painted, _)| {
                *ty == panel.y + vm::ANVIL_COST_LABEL_Y && painted.contains("Repair Cost")
            }));
    }

    #[test]
    fn enchanting_offer_rows_are_the_vanilla_grid_and_hit_test() {
        let mut screen = test_state(13);
        for row in 0..vm::ENCHANT_OFFER_ROWS as i16 {
            screen.set_property(row, (row + 1) * 3);
        }
        let panel = screen.panel_rect(1280.0, 720.0);
        let layout = screen.layout(1280.0, 720.0);
        for row in 0..vm::ENCHANT_OFFER_ROWS {
            let (x, y) = vm::enchant_offer_origin(row);
            let rect = UiRect::new(
                panel.x + x,
                panel.y + y,
                vm::ENCHANT_OFFER_W as u32,
                vm::ENCHANT_OFFER_H as u32,
            );
            let button = layout
                .buttons
                .iter()
                .find(|button| button.id == row as i32)
                .unwrap_or_else(|| panic!("offer row {row} missing from the layout"));
            assert_eq!(button.rect, rect, "offer row {row} left the vanilla grid");
            // The layout and the painter read one geometry.
            assert_eq!(
                screen.click_at(rect.x + 1, rect.y + 1, 1280.0, 720.0),
                Some(WorkstationAction::ClickButton(row as i32))
            );
        }
        // The three rows tile the column without overlapping each other.
        for row in 1..vm::ENCHANT_OFFER_ROWS {
            assert_eq!(
                vm::enchant_offer_origin(row).1,
                vm::enchant_offer_origin(row - 1).1 + vm::ENCHANT_OFFER_PITCH
            );
        }
    }

    #[test]
    fn enchanting_offer_rows_paint_sprites_badges_and_level_requirements() {
        let mut screen = test_state(13);
        for row in 0..vm::ENCHANT_OFFER_ROWS as i16 {
            screen.set_property(row, (row + 1) * 4);
        }
        let panel = screen.panel_rect(1280.0, 720.0);
        let atlas = named_widget_atlas(&[
            "container/enchanting_table/enchantment_slot",
            "container/enchanting_table/enchantment_slot_disabled",
        ]);
        let mut list = UiDrawList::new();
        screen.render_with_atlas(1280.0, 720.0, None, &atlas, &mut list);
        let painted = text_commands(&list);
        for row in 0..vm::ENCHANT_OFFER_ROWS {
            let (ox, oy) = vm::enchant_offer_origin(row);
            let rect = UiRect::new(
                panel.x + ox,
                panel.y + oy,
                vm::ENCHANT_OFFER_W as u32,
                vm::ENCHANT_OFFER_H as u32,
            );
            assert!(
                sprite_rects(&list).contains(&rect),
                "offer row {row} has no jar row sprite"
            );
            // The level badge sits on the sprite's orb cell.
            let badge = (row + 1).to_string();
            assert!(
                painted
                    .iter()
                    .any(|(tx, ty, _, color, text, _)| *text == badge
                        && *color == ENCHANT_BADGE_INK
                        && (*tx, *ty)
                            == (
                                rect.x + vm::ENCHANT_BADGE_INSET.0,
                                rect.y + vm::ENCHANT_BADGE_INSET.1
                            )),
                "offer row {row} paints no #685E4A level badge"
            );
            // The requirement is right-aligned inside the row, `+10` down.
            let cost = screen.property(row as i16).to_string();
            let cost_w = text_width(&cost, 1) as i32;
            assert!(
                painted
                    .iter()
                    .any(|(tx, ty, _, color, text, _)| *text == cost
                        && *color == ENCHANT_COST_ENABLED
                        && (*tx, *ty) == (panel.x + vm::enchant_cost_x(row, cost_w), rect.y + 10)),
                "offer row {row} paints no right-aligned #80FF20 requirement"
            );
        }
    }

    #[test]
    fn enchanting_rows_paint_free_and_unaffordable_states_vanilla_way() {
        let mut screen = test_state(13);
        // Row 0 free, row 1 affordable, row 2 beyond the player's level.
        screen.set_property(0, 0);
        screen.set_property(1, 3);
        screen.set_property(2, 30);
        screen.set_player_experience_level(Some(5));
        // The same synchronized clue on all three rows.
        for row in 0..vm::ENCHANT_OFFER_ROWS as i16 {
            screen.set_property(4 + row, 9);
            screen.set_property(7 + row, 3);
        }
        let panel = screen.panel_rect(1280.0, 720.0);
        let mut list = UiDrawList::new();
        screen.render(1280.0, 720.0, &mut list);
        let painted = text_commands(&list);
        let row_y = |row: usize| panel.y + vm::enchant_offer_origin(row).1;

        // Row 0: `if (r <= 0) continue;` — no requirement and no badge.
        assert!(
            !painted.iter().any(|(_, ty, _, _, text, _)| {
                *ty == row_y(0) + vm::ENCHANT_COST_Y_INSET && text.as_str() == "0"
            }),
            "a free row must not print a requirement"
        );
        // Row 1 is affordable: `#80FF20`.
        assert!(painted.iter().any(|(_, ty, _, color, text, _)| {
            *ty == row_y(1) + vm::ENCHANT_COST_Y_INSET
                && text.as_str() == "3"
                && *color == ENCHANT_COST_ENABLED
        }));
        // Row 2 needs 30 levels and the player has 5: `#407F10`.
        assert!(painted.iter().any(|(_, ty, _, color, text, _)| {
            *ty == row_y(2) + vm::ENCHANT_COST_Y_INSET
                && text.as_str() == "30"
                && *color == ENCHANT_COST_DISABLED
        }));
        // `EnchantmentNames.getRandomName` gates on what the player can pay:
        // the affordable row resolves its clue, the unaffordable one stays a
        // riddle even though the server synced the same clue.
        let (lx, ly) = vm::ENCHANT_LABEL_INSET;
        let label_at = |row: usize| {
            painted
                .iter()
                .find(|(tx, ty, _, _, _, _)| {
                    (*tx, *ty)
                        == (
                            panel.x + vm::enchant_offer_origin(row).0 + lx,
                            panel.y + vm::enchant_offer_origin(row).1 + ly,
                        )
                })
                .map(|(_, _, _, _, text, _)| text.clone())
                .unwrap_or_default()
        };
        assert!(
            label_at(1).starts_with("Feather Falling"),
            "the affordable row must resolve its clue, got {:?}",
            label_at(1)
        );
        assert!(
            !label_at(2).starts_with("Feather Falling"),
            "the unaffordable row must keep its riddle, got {:?}",
            label_at(2)
        );
    }

    #[test]
    fn enchanting_riddles_are_distinct_seeded_and_stable() {
        let mut screen = test_state(13);
        for row in 0..vm::ENCHANT_OFFER_ROWS as i16 {
            screen.set_property(row, (row + 1) * 4);
            // `-1` is `EnchantmentMenu`'s "no clue": the row keeps vanilla's
            // riddle instead of a resolved name.
            screen.set_property(4 + row, -1);
            screen.set_property(7 + row, -1);
        }
        let panel = screen.panel_rect(1280.0, 720.0);
        let inscription = |list: &UiDrawList| -> Vec<String> {
            let painted = text_commands(list);
            (0..vm::ENCHANT_OFFER_ROWS)
                .map(|row| {
                    let (ox, oy) = vm::enchant_offer_origin(row);
                    painted
                        .iter()
                        .find(|(tx, ty, _, _, _, _)| {
                            (*tx, *ty)
                                == (
                                    panel.x + ox + vm::ENCHANT_LABEL_INSET.0,
                                    panel.y + oy + vm::ENCHANT_LABEL_INSET.1,
                                )
                        })
                        .map(|(_, _, _, _, text, _)| text.clone())
                        .unwrap_or_default()
                })
                .collect()
        };
        let mut list = UiDrawList::new();
        screen.render(1280.0, 720.0, &mut list);
        let first = inscription(&list);
        assert!(first.iter().all(|text| !text.is_empty()));
        // Seed-driven: no two rows share an inscription, and none of them is
        // the retired static placeholder trio.
        let unique: BTreeSet<&String> = first.iter().collect();
        assert_eq!(unique.len(), first.len(), "rows repeat one inscription");
        for text in &first {
            assert!(
                !["ᚠᚢᚦ", "ᚷᚺᚾ", "ᛁᛃᛇ"].contains(&text.as_str()),
                "the static placeholder riddle survived"
            );
            assert!(
                text.chars()
                    .all(|c| c == ' ' || ENCHANT_RIDDLE_GLYPHS.contains(&c)),
                "{text} is not a galactic-alphabet line"
            );
        }
        // Deterministic: the same synced state paints the same lines.
        let mut second = UiDrawList::new();
        screen.render(1280.0, 720.0, &mut second);
        assert_eq!(inscription(&second), first);
        // Re-rolling the offers re-rolls the riddles.
        for row in 0..vm::ENCHANT_OFFER_ROWS as i16 {
            screen.set_property(row, (row + 1) * 7);
        }
        let mut rerolled = UiDrawList::new();
        screen.render(1280.0, 720.0, &mut rerolled);
        assert_ne!(inscription(&rerolled), first);
    }

    #[test]
    fn beacon_cells_are_the_vanilla_tier_grid() {
        let panel = UiRect::new(0, 0, 230, 219);
        let mut seen = BTreeSet::new();
        for cell in &BEACON_CELLS {
            let (x, y) = cell.origin();
            let rect = UiRect::new(
                panel.x + x,
                panel.y + y,
                vm::BEACON_CELL_W as u32,
                vm::BEACON_CELL_H as u32,
            );
            assert!(
                seen.insert((x, y)),
                "{:?} duplicates a cell origin",
                cell.power
            );
            assert!(rect.right() <= panel.right() && rect.bottom() <= panel.bottom());
            // Geometry is the shared grid, not a per-row literal.
            assert_eq!(
                cell.origin(),
                vm::beacon_cell_origin(cell.tier, cell.column)
            );
            // Pyramid tier 1..=4 and column 0..=1.
            assert!((1..=4).contains(&cell.tier));
            assert!((0..=1).contains(&cell.column));
            // Layout ids keep the historical `100 +` wire-id scheme.
            assert_eq!(
                cell.layout_id(),
                cell.power.map_or(100, |power| 101 + power.wire_id())
            );
        }
        // Every power appears exactly once and the mirror cell closes the grid.
        let powers: BTreeSet<i32> = BEACON_CELLS
            .iter()
            .filter_map(|cell| cell.power.map(BeaconPower::wire_id))
            .collect();
        assert_eq!(powers.len(), BeaconPower::ALL.len());
        assert!(BEACON_CELLS.iter().any(|cell| cell.power.is_none()));
    }

    #[test]
    fn beacon_cells_write_the_canonical_effect_slots() {
        let mut screen = test_state(9);
        let panel = screen.panel_rect(854.0, 480.0);
        screen.set_property(0, 0);
        // Nothing is offered below the pyramid tier the cell needs.
        for cell in &BEACON_CELLS {
            let (x, y) = cell.origin();
            assert_eq!(
                screen.click_at(panel.x + x + 2, panel.y + y + 2, 854.0, 480.0),
                None
            );
        }
        assert_eq!(screen.beacon_primary, None);
        assert_eq!(screen.beacon_secondary, None);

        // At level 4 every cell resolves to its own protocol slot.
        screen.set_property(0, 4);
        for cell in &BEACON_CELLS {
            let (x, y) = cell.origin();
            assert_eq!(
                screen.click_at(panel.x + x + 2, panel.y + y + 2, 854.0, 480.0),
                None
            );
            match cell.power {
                Some(power) if !cell.secondary => assert_eq!(
                    screen.beacon_primary,
                    Some(power.wire_id()),
                    "{:?} must write the primary slot",
                    power
                ),
                Some(power) => assert_eq!(
                    screen.beacon_secondary,
                    Some(power.wire_id()),
                    "{:?} must write the secondary slot",
                    power
                ),
                None => assert_eq!(
                    screen.beacon_secondary, screen.beacon_primary,
                    "the mirror cell copies the chosen primary effect"
                ),
            }
        }

        // Confirm emits exactly the synced pair.
        screen.set_slot(
            0,
            UiItemStack::new(1, 1).with_namespaced_id("minecraft:iron_ingot"),
        );
        let (cx, cy, _, _) = vm::BEACON_CONFIRM_CELL;
        assert_eq!(
            screen.click_at(panel.x + cx + 1, panel.y + cy + 1, 854.0, 480.0),
            Some(WorkstationAction::SetBeacon {
                primary: screen.beacon_primary,
                secondary: screen.beacon_secondary,
            })
        );
    }

    #[test]
    fn beacon_buttons_use_the_jar_sprites_when_the_atlas_carries_them() {
        let mut screen = test_state(9);
        screen.set_property(0, 1);
        let panel = screen.panel_rect(854.0, 480.0);
        // Only the disabled face is packed: enabled cells must fall back, the
        // gated ones must take the sprite.
        let atlas = named_widget_atlas(&["container/beacon/button_disabled"]);
        let mut list = UiDrawList::new();
        screen.render_with_atlas(854.0, 480.0, None, &atlas, &mut list);
        let sprites = sprite_rects(&list);
        for cell in &BEACON_CELLS {
            let (x, y) = cell.origin();
            let rect = UiRect::new(
                panel.x + x,
                panel.y + y,
                vm::BEACON_CELL_W as u32,
                vm::BEACON_CELL_H as u32,
            );
            assert_eq!(
                sprites.contains(&rect),
                cell.tier > 1,
                "{:?} painted the wrong face at pyramid level 1",
                cell.power
            );
        }
        // The footer keeps its vector face until the jar carries ✓/✗.
        let (cx, cy, cw, ch) = vm::BEACON_CANCEL_CELL;
        let cancel = UiRect::new(panel.x + cx, panel.y + cy, cw as u32, ch as u32);
        assert!(!sprites.contains(&cancel));
        assert!(painted_texts(&list)
            .iter()
            .any(|(text, _)| *text == tr(screen.ui_language, "X", "×")));
    }

    #[test]
    fn beacon_power_ids_match_the_potion_facts_registry() {
        // `assets/potion_facts_1211.json` is the pinned extraction of the
        // `minecraft:mob_effect` registry; the picker's slots must be its rows.
        let path = format!(
            "{}/../assets/potion_facts_1211.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let Ok(text) = std::fs::read_to_string(&path) else {
            eprintln!("assets/potion_facts_1211.json absent (strict-public export); skipped");
            return;
        };
        let facts = megu_core::json::parse_json(&text).expect("potion facts json");
        let rows = facts
            .get("mob_effects")
            .and_then(|effects| effects.as_array())
            .expect("potion facts mob_effects");
        for power in BeaconPower::ALL {
            let row = rows
                .iter()
                .find(|row| row.get_str("id") == Some(power.vanilla_id()))
                .unwrap_or_else(|| panic!("{} is not in the registry", power.vanilla_id()));
            assert_eq!(
                row.get_i64("registry_id", -1),
                i64::from(power.wire_id()),
                "{} drifted off its protocol slot",
                power.vanilla_id()
            );
        }
    }
}
