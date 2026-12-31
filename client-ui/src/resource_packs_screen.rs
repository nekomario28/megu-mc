// SPDX-License-Identifier: LGPL-3.0-or-later
#![deny(unsafe_code)]
//! Vanilla 1.21.1 `PackSelectionScreen` — the dedicated Resource Packs
//! manager (available ⇄ selected pack lists).
//!
//! **Vanilla owner:** `net.minecraft.client.gui.screens.packs.PackSelectionScreen`
//! (two `TransferableSelectionList`s plus the `Open Pack Folder` / `Done`
//! footer row), `PackSelectionModel` (the two lists and the transfer rules)
//! and `Pack`/`PackCompatibility` for the per-row facts.
//!
//! **Megu owner:** this module — the two lists, the transfer/priority rules,
//! the deterministic geometry and the hit-testing. [`crate::state::UiState`]
//! owns the navigation entry (`Screen::ResourcePacks`) and the
//! [`crate::state::UiAction`]s the embedding host performs; the host owns the
//! authoritative pack stack (`resourcePacks` in `options.txt`) and the
//! `pack.mcmeta`/`pack.png` reads that fill [`ResourcePackEntry`].
//!
//! The screen resolves its **own** GUI scale from the framebuffer, exactly like
//! the Vanilla screen does before it builds its lists, then lays out in logical
//! GUI pixels and emits physical-pixel draw commands and hit regions. That is
//! the contract [`crate::mod_manager`] and [`crate::recipe_browser`] already
//! honour, so the frame builder embeds this screen with one dispatch call.
//!
//! Two host-supplied facts drive the chrome, and both are optional so a
//! clean-room host still paints: the GUI sprite atlas (real `pack.png` icons,
//! `misc/unknown_pack`, and the `INWORLD_*` backdrop family) and
//! [`ResourcePacksState::in_world`] (`Minecraft.level != null`, which switches
//! `renderMenuBackground` for `renderTransparentBackground`'s scrim).
//!
//! Pure `std` + [`crate::draw`]: no I/O, no GPU resources, no external crates.

use std::cmp::Ordering;

use megu_core::ui_contract::compute_gui_scale;

use crate::draw::{glyph_advance, palette, text_width, UiColor, UiDrawList, UiRect};
use crate::state::{tr, UiInputEvent, UiKey, UiLang};

// ---------------------------------------------------------------------------
// Vanilla constants
// ---------------------------------------------------------------------------

/// `pack.mcmeta` resource format vanilla 1.21.1 reads and writes.
///
/// Read from the canonical version registry instead of repeated here, so the
/// `Incompatible` badge can never drift away from the client's target version.
pub const VANILLA_RESOURCE_PACK_FORMAT: u32 = megu_core::version::TargetVersion::V1_21_1
    .resource_pack_format()
    .0;

/// `TransferableSelectionList` row height (`AbstractSelectionList` item
/// height): a 32×32 pack icon box plus its title and wrapped description.
const ROW_HEIGHT: f32 = 36.0;
/// `PackSelectionScreen.init` column width — both lists are 200 logical px.
const COLUMN_WIDTH: f32 = 200.0;
/// Gap between the two 200px columns: vanilla centres them at `w/2 - 215`
/// and `w/2 + 15`, i.e. 15px either side of the centre line.
const COLUMN_GAP: f32 = 30.0;
/// `PackSelectionScreen.init` list top — below the 33px header band that
/// carries the title and the drag-and-drop hint.
const LIST_TOP: f32 = 33.0;
/// The 33px footer band under the lists: `[Open Pack Folder][Done]` sits in
/// it, so `list_bottom == height - 33`.
const LIST_BOTTOM_GAP: f32 = 33.0;
/// `AbstractSelectionList` list-title strip at the top of each column.
const COLUMN_HEADER_HEIGHT: f32 = 13.0;
/// Vanilla `header_separator` / `footer_separator` rule height.
const SEPARATOR_HEIGHT: f32 = 2.0;
/// The 32×32 pack icon box the screen draws `pack.png` into.
const ICON_BOX: f32 = 32.0;
/// `AbstractSelectionList` entry text metrics: the title starts past the
/// 32px icon (`34`), the description lines begin under it (`+12`) and step
/// by `10`.
const TITLE_DX: f32 = 34.0;
const TITLE_DY: f32 = 1.0;
const DESCRIPTION_DY: f32 = 12.0;
const DESCRIPTION_PITCH: f32 = 10.0;
/// Description lines under a row title (vanilla wraps to two).
const DESCRIPTION_LINES: usize = 2;
/// The narrowest column the screen still lays out; a narrower viewport
/// paints nothing rather than squeezing the two lists into each other.
const MIN_COLUMN_WIDTH: f32 = 40.0;
/// Footer button metrics: `Button` 150×20, 8px apart, at `height - 27`
/// (centred, i.e. `w/2 - 154` and `w/2 + 4`).
const FOOTER_BUTTON_W: f32 = 150.0;
const FOOTER_BUTTON_H: f32 = 20.0;
const FOOTER_GAP: f32 = 8.0;
const FOOTER_BOTTOM_GAP: f32 = 27.0;
/// Width of the hover-arrow gutter at a row's right edge.
const ARROW_BOX: f32 = 12.0;

/// `AbstractSelectionList`'s `menu_list_background` behind each column
/// list, `rgba(0, 0, 0, 112)`.
const LIST_BACKDROP: UiColor = UiColor::rgba(0, 0, 0, 112);
/// `PackSelectionScreen` prints pack descriptions and the `pack.dropInfo`
/// header subtitle in `0xA0A0A0` with drop shadow so text stays legible over
/// blurred daytime skies.
const DESCRIPTION_TEXT: UiColor = UiColor::rgb(160, 160, 160);

// ---------------------------------------------------------------------------
// Vanilla sprite ids
// ---------------------------------------------------------------------------

/// `PackSelectionScreen`'s placeholder icon for a pack with no `pack.png`
/// (`GuiGraphics.blit` of `textures/misc/unknown_pack.png`). The same id is the
/// key the host binds that texture under.
pub const UNKNOWN_PACK_SPRITE_KEY: &str = "misc/unknown_pack";
/// `AbstractSelectionList.INWORLD_MENU_LIST_BACKGROUND` — the list backdrop
/// drawn instead of `menu_list_background` while a world is loaded.
pub const INWORLD_MENU_LIST_BACKGROUND_SPRITE: &str = "inworld_menu_list_background";
/// `Screen.INWORLD_HEADER_SEPARATOR` — the in-world list header rule.
pub const INWORLD_HEADER_SEPARATOR_SPRITE: &str = "inworld_header_separator";
/// `Screen.INWORLD_FOOTER_SEPARATOR` — the in-world list footer rule.
pub const INWORLD_FOOTER_SEPARATOR_SPRITE: &str = "inworld_footer_separator";

/// `Screen.renderTransparentBackground`'s two-stop scrim
/// (`fillGradient(0, 0, w, h, 0xC0101010, 0xD0101010)`): `#101010` from
/// `0xC0` alpha at the top to `0xD0` at the bottom, so menu text stays legible
/// over a bright daytime sky.
const INWORLD_SCRIM_TOP: (u8, u8, u8, u8) = (16, 16, 16, 0xC0);
const INWORLD_SCRIM_BOTTOM: (u8, u8, u8, u8) = (16, 16, 16, 0xD0);

// ---------------------------------------------------------------------------
// Pack rows
// ---------------------------------------------------------------------------

/// One pack row: the facts `PackSelectionScreen` prints for a `Pack`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourcePackEntry {
    /// Pack id the host persists into `options.txt`'s `resourcePacks` list — a
    /// pack-directory entry (`"file/<name>.zip"`, `"file/<name>"`) or
    /// `"vanilla"` for the built-in pack.
    pub id: String,
    /// `Pack.getTitle()` (`pack.mcmeta` `pack.description`, or the file name).
    pub title: String,
    /// `Pack.getDescription()` — the dimmer second line.
    pub description: String,
    /// `pack.mcmeta` `pack.pack_format`; `None` for a pack whose metadata the
    /// host's loader could not read (a legacy pack, or a plain directory).
    pub pack_format: Option<u32>,
    /// `Pack.getCompatibility() == PackCompatibility.COMPATIBLE`.
    pub compatible: bool,
    /// `Pack.isRequired()` — the built-in vanilla pack: it can never leave the
    /// selected list.
    pub required: bool,
    /// `Pack.isFixedPosition()` — pinned row: no transfer arrows and no
    /// priority reorder.
    pub fixed_position: bool,
    /// GUI sprite atlas key of this pack's own `pack.png`, when the host packed
    /// one (`pack_icon/<pack id>`). `None` keeps vanilla's
    /// [`UNKNOWN_PACK_SPRITE_KEY`] placeholder.
    pub icon_sprite_key: Option<String>,
    /// Decoded `pack.png` pixels the host's disk scan recovered, as
    /// `(width, height, RGBA8)`. The host consumes these when it packs
    /// [`Self::icon_sprite_key`]; the screen itself only samples the atlas.
    pub icon_image: Option<(u32, u32, Vec<u8>)>,
}

impl ResourcePackEntry {
    /// A plain optional pack: movable, deselectable, and compatible until the
    /// host's pack reader says otherwise.
    pub fn new(id: &str, title: &str, description: &str) -> Self {
        Self {
            id: id.to_owned(),
            title: title.to_owned(),
            description: description.to_owned(),
            pack_format: None,
            compatible: true,
            required: false,
            fixed_position: false,
            icon_sprite_key: None,
            icon_image: None,
        }
    }

    /// The built-in vanilla pack: required, pinned, and exactly the 1.21.1
    /// resource format (`PackSelectionScreen` always starts with it selected).
    pub fn vanilla_builtin() -> Self {
        Self {
            id: "vanilla".to_owned(),
            title: "Default".to_owned(),
            description: "The default look and feel of Minecraft".to_owned(),
            pack_format: Some(VANILLA_RESOURCE_PACK_FORMAT),
            compatible: true,
            required: true,
            fixed_position: true,
            icon_sprite_key: None,
            icon_image: None,
        }
    }

    /// `true` when the host's pack reader and the declared format both accept
    /// this pack for 1.21.1.
    pub fn is_compatible(&self) -> bool {
        self.compatible
            && self
                .pack_format
                .is_some_and(|format| format == VANILLA_RESOURCE_PACK_FORMAT)
    }

    /// The `Incompatible` row badge: vanilla prints it in red for a pack whose
    /// declared format is not this version's, or that the loader marked
    /// incompatible.
    pub fn needs_compatibility_badge(&self) -> bool {
        !self.compatible
            || self
                .pack_format
                .is_some_and(|format| format != VANILLA_RESOURCE_PACK_FORMAT)
    }

    /// Whether the row shows transfer/priority arrows at all
    /// (`!Pack.isFixedPosition()`).
    pub fn is_transferable(&self) -> bool {
        !self.fixed_position
    }
}

/// `Available`-list order: title, then id — deterministic, so a pack's row
/// never moves between frames for no reason.
fn pack_order(a: &ResourcePackEntry, b: &ResourcePackEntry) -> Ordering {
    a.title
        .to_lowercase()
        .cmp(&b.title.to_lowercase())
        .then_with(|| a.id.cmp(&b.id))
}

// ---------------------------------------------------------------------------
// Hits and actions
// ---------------------------------------------------------------------------

/// Every interactive element of the screen. Indices address
/// [`ResourcePacksState::available`] / [`ResourcePacksState::selected`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackHit {
    /// An `Available` row — the `→` transfer affordance on hover; clicking the
    /// row selects the pack.
    Available(usize),
    /// A `Selected` row body (hover paints its `↑`/`↓`/`←` arrows).
    Selected(usize),
    /// `←` on a `Selected` row: unselect (refused for a `required` pack).
    Unselect(usize),
    /// `↑` on a `Selected` row: raise the pack's priority.
    MoveUp(usize),
    /// `↓` on a `Selected` row: lower the pack's priority.
    MoveDown(usize),
    /// Footer `Open Pack Folder`.
    OpenFolder,
    /// Footer `Done`.
    Done,
}

impl PackHit {
    /// The row this hit belongs to (`(is_available_list, index)`), so hovering
    /// a child arrow still highlights its row.
    pub const fn row(self) -> Option<(bool, usize)> {
        match self {
            Self::Available(index) => Some((true, index)),
            Self::Selected(index)
            | Self::Unselect(index)
            | Self::MoveUp(index)
            | Self::MoveDown(index) => Some((false, index)),
            Self::OpenFolder | Self::Done => None,
        }
    }
}

/// One hit region of the screen, in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResourcePackHitRegion {
    pub rect: UiRect,
    pub hit: PackHit,
}

/// What the host must do after a click on this screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResourcePacksAction {
    /// `Done`: apply this ordered pack list (highest priority first) and close.
    ApplyAndClose(Vec<String>),
    /// `Open Pack Folder`: open `<gameDir>/resourcepacks` in the OS file
    /// manager.
    OpenPackFolder,
    /// `Escape`/back: close without touching the host's pack selection.
    CloseNoChange,
}

/// Which list a row belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ListRow {
    available: bool,
    index: usize,
}

// ---------------------------------------------------------------------------
// Screen state
// ---------------------------------------------------------------------------

/// The two `PackSelectionScreen` lists plus their scroll/hover state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ResourcePacksState {
    /// Unselected packs (the left list), sorted by title then id.
    pub available: Vec<ResourcePackEntry>,
    /// Selected packs, highest priority first (the right list).
    pub selected: Vec<ResourcePackEntry>,
    /// First visible row of the available list (row units).
    pub scroll_available: i32,
    /// First visible row of the selected list (row units).
    pub scroll_selected: i32,
    /// What the pointer is over this frame.
    pub hovered: Option<PackHit>,
    /// `true` once the player changed the selection since the host last
    /// applied/persisted it.
    pub dirty: bool,
    /// The host's `guiScale` option (`0` = auto), so this screen resolves the
    /// same GUI scale as the rest of the frame.
    pub ui_scale: u8,
    /// `Minecraft.level != null`: the screen opened over a live world, so
    /// vanilla paints `renderTransparentBackground`'s scrim plus the
    /// `INWORLD_*` list chrome instead of the title screen's menu backdrop.
    pub in_world: bool,
    /// Last pointer position the host reported, in **physical** pixels. Row and
    /// button highlights are derived from this at render time, so a reopened
    /// screen can never keep a latched `Done` highlight from the previous frame
    /// the pointer was over it.
    pub pointer: Option<(f32, f32)>,
}

impl ResourcePacksState {
    /// Build both lists from the host's pack discovery. `available` is sorted
    /// deterministically the way the Vanilla left list reads.
    pub fn new(mut available: Vec<ResourcePackEntry>, selected: Vec<ResourcePackEntry>) -> Self {
        available.sort_by(pack_order);
        Self {
            available,
            selected,
            scroll_available: 0,
            scroll_selected: 0,
            hovered: None,
            dirty: false,
            ui_scale: 0,
            in_world: false,
            pointer: None,
        }
    }

    /// Set the `Minecraft.level != null` backdrop family this screen paints.
    pub fn set_in_world(&mut self, in_world: bool) {
        self.in_world = in_world;
    }

    /// The hit under the live pointer, resolved against the current frame
    /// instead of a latched [`Self::hovered`].
    ///
    /// A host that feeds [`Self::hover_at`] every frame always wins: a reopened
    /// screen can then never keep the hover skin the pointer left behind. With
    /// no pointer reported at all (a keyboard/gamepad-driven selection, or a
    /// clean-room host), the recorded [`Self::hovered`] is what the input path
    /// last set, so it is used unchanged.
    fn hit_at_pointer(&self, width: f32, height: f32) -> Option<PackHit> {
        match self.pointer {
            Some((x, y)) => self.hit_test(x, y, width, height),
            None => self.hovered,
        }
    }

    /// Ordered ids of the selected list (highest priority first) — exactly the
    /// `resourcePacks` stack the host writes to `options.txt`.
    pub fn selected_ids(&self) -> Vec<String> {
        self.selected.iter().map(|pack| pack.id.clone()).collect()
    }

    /// Mark the selection as applied/persisted.
    pub fn mark_clean(&mut self) {
        self.dirty = false;
    }

    /// Move the pack `id` from the available list to the top of the selected
    /// list. A fixed-position pack stays where it is (vanilla draws no transfer
    /// arrow for one), and the moved pack lands below the pinned prefix so a
    /// fixed row never shifts.
    pub fn select_pack(&mut self, id: &str) -> bool {
        let Some(index) = self.available.iter().position(|pack| pack.id == id) else {
            return false;
        };
        if !self.available[index].is_transferable() {
            return false;
        }
        let pack = self.available.remove(index);
        let insert_at = self
            .selected
            .iter()
            .position(|pinned| !pinned.fixed_position)
            .unwrap_or(self.selected.len());
        self.selected.insert(insert_at, pack);
        self.after_change();
        true
    }

    /// Move the pack `id` from the selected list back to the available list.
    /// A `required` pack (the built-in vanilla pack) can never be unselected.
    pub fn unselect_pack(&mut self, id: &str) -> bool {
        let Some(index) = self.selected.iter().position(|pack| pack.id == id) else {
            return false;
        };
        if !self.selected[index].is_transferable() || self.selected[index].required {
            return false;
        }
        let pack = self.selected.remove(index);
        self.available.push(pack);
        self.available.sort_by(pack_order);
        self.after_change();
        true
    }

    /// Raise the pack's priority (swap with the row above). Refused for a
    /// fixed-position pack and for a pack sitting directly under a pinned row,
    /// so the pinned prefix never moves.
    pub fn move_up(&mut self, id: &str) -> bool {
        let Some(index) = self.selected.iter().position(|pack| pack.id == id) else {
            return false;
        };
        if !self.selected[index].is_transferable() || index == 0 {
            return false;
        }
        if self.selected[index - 1].fixed_position {
            return false;
        }
        self.selected.swap(index, index - 1);
        self.after_change();
        true
    }

    /// Lower the pack's priority (swap with the row below). Symmetric with
    /// [`Self::move_up`].
    pub fn move_down(&mut self, id: &str) -> bool {
        let Some(index) = self.selected.iter().position(|pack| pack.id == id) else {
            return false;
        };
        if !self.selected[index].is_transferable() || index + 1 >= self.selected.len() {
            return false;
        }
        if self.selected[index + 1].fixed_position {
            return false;
        }
        self.selected.swap(index, index + 1);
        self.after_change();
        true
    }

    /// Scroll the list under the pointer by `delta` rows.
    pub fn scroll(&mut self, delta: i32) {
        if delta == 0 {
            return;
        }
        match self.hovered.and_then(PackHit::row) {
            Some((true, _)) => self.scroll_available = (self.scroll_available + delta).max(0),
            Some((false, _)) => self.scroll_selected = (self.scroll_selected + delta).max(0),
            None => {}
        }
    }

    /// The GUI scale this screen resolves for a `width`×`height` framebuffer
    /// (vanilla `Minecraft.getWindow().getGuiScale()` semantics, honouring the
    /// host's `guiScale` option).
    pub fn effective_scale(&self, width: f32, height: f32) -> u32 {
        let w = width.max(1.0).min(u32::MAX as f32).round() as u32;
        let h = height.max(1.0).min(u32::MAX as f32).round() as u32;
        compute_gui_scale(w, h, u32::from(self.ui_scale))
    }

    fn frame(&self, width: f32, height: f32) -> PackFrame {
        PackFrame::new(self.effective_scale(width, height), width, height)
    }

    /// First visible row index of each list for `frame`.
    fn scrolls(&self, frame: PackFrame) -> (usize, usize) {
        let rows = frame.rows();
        (
            clamp_scroll(self.scroll_available, self.available.len(), rows),
            clamp_scroll(self.scroll_selected, self.selected.len(), rows),
        )
    }

    /// Every hit region of the screen, back to front: row bodies first, then
    /// the arrow gutters (which win a click over their row body), then the
    /// footer buttons.
    pub fn hit_regions(&self, width: f32, height: f32) -> Vec<ResourcePackHitRegion> {
        let frame = self.frame(width, height);
        if !frame.paints() {
            return Vec::new();
        }
        let (scroll_available, scroll_selected) = self.scrolls(frame);
        let mut regions = Vec::new();
        for (page, index) in page_rows(scroll_available, self.available.len(), frame.rows()) {
            regions.push(ResourcePackHitRegion {
                rect: frame.row_rect(frame.left_x(), page),
                hit: PackHit::Available(index),
            });
        }
        for (page, index) in page_rows(scroll_selected, self.selected.len(), frame.rows()) {
            let rect = frame.row_rect(frame.right_x(), page);
            regions.push(ResourcePackHitRegion {
                rect,
                hit: PackHit::Selected(index),
            });
            if self.selected[index].is_transferable() {
                let (up, down, left) = frame.selected_arrows(rect);
                regions.push(ResourcePackHitRegion {
                    rect: up,
                    hit: PackHit::MoveUp(index),
                });
                regions.push(ResourcePackHitRegion {
                    rect: down,
                    hit: PackHit::MoveDown(index),
                });
                regions.push(ResourcePackHitRegion {
                    rect: left,
                    hit: PackHit::Unselect(index),
                });
            }
        }
        let (open_folder, done) = frame.footer();
        regions.push(ResourcePackHitRegion {
            rect: open_folder,
            hit: PackHit::OpenFolder,
        });
        regions.push(ResourcePackHitRegion {
            rect: done,
            hit: PackHit::Done,
        });
        regions
    }

    /// Update [`Self::hovered`] for a pointer position in **physical** pixels.
    pub fn hover_at(&mut self, x: f32, y: f32, width: f32, height: f32) {
        self.pointer = Some((x, y));
        self.hovered = self.hit_test(x, y, width, height);
    }

    fn hit_test(&self, x: f32, y: f32, width: f32, height: f32) -> Option<PackHit> {
        let px = x.round().min(i32::MAX as f32).max(i32::MIN as f32) as i32;
        let py = y.round().min(i32::MAX as f32).max(i32::MIN as f32) as i32;
        self.hit_regions(width, height)
            .iter()
            .rev()
            .find(|region| region.rect.contains(px, py))
            .map(|region| region.hit)
    }

    /// Perform the action under a click at **physical** pixel `(x, y)`.
    ///
    /// List transfers and priority moves mutate this state directly (they are
    /// screen-local, exactly like vanilla's `PackSelectionModel`); only the
    /// three host-visible outcomes come back as a [`ResourcePacksAction`].
    pub fn click_at(
        &mut self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    ) -> Option<ResourcePacksAction> {
        let hit = self.hit_test(x, y, width, height);
        self.pointer = Some((x, y));
        self.hovered = hit;
        match hit {
            Some(hit) => self.apply_hit(hit),
            None => None,
        }
    }

    /// Apply one hit — the pointer path through [`Self::click_at`] and the
    /// keyboard/gamepad path through the focused
    /// [`crate::state::WidgetId::ResourcePack`] region share it.
    pub fn apply_hit(&mut self, hit: PackHit) -> Option<ResourcePacksAction> {
        match hit {
            PackHit::OpenFolder => Some(ResourcePacksAction::OpenPackFolder),
            PackHit::Done => Some(ResourcePacksAction::ApplyAndClose(self.selected_ids())),
            PackHit::Available(index) => {
                if let Some(id) = self.available.get(index).map(|pack| pack.id.clone()) {
                    self.select_pack(&id);
                }
                None
            }
            // A `Selected` row body only holds the hover that reveals its
            // arrows; the arrows themselves are separate hits.
            PackHit::Selected(_) => None,
            PackHit::Unselect(index) => {
                if let Some(id) = self.selected.get(index).map(|pack| pack.id.clone()) {
                    self.unselect_pack(&id);
                }
                None
            }
            PackHit::MoveUp(index) => {
                if let Some(id) = self.selected.get(index).map(|pack| pack.id.clone()) {
                    self.move_up(&id);
                }
                None
            }
            PackHit::MoveDown(index) => {
                if let Some(id) = self.selected.get(index).map(|pack| pack.id.clone()) {
                    self.move_down(&id);
                }
                None
            }
        }
    }

    /// Device-agnostic input, mirroring [`crate::mod_manager`]'s and
    /// [`crate::recipe_browser`]'s screen contract.
    pub fn handle_input(
        &mut self,
        ev: UiInputEvent,
        width: u32,
        height: u32,
    ) -> Vec<ResourcePacksAction> {
        let (w, h) = (width as f32, height as f32);
        match ev {
            UiInputEvent::MouseMove { x, y } => {
                self.hover_at(x as f32, y as f32, w, h);
                Vec::new()
            }
            UiInputEvent::Click { x, y } => self
                .click_at(x as f32, y as f32, w, h)
                .map(|action| vec![action])
                .unwrap_or_default(),
            UiInputEvent::KeyPressed(UiKey::Escape) => vec![ResourcePacksAction::CloseNoChange],
            // The host forwards the wheel as `Up`/`Down` to embedded screens;
            // the list under the pointer scrolls one row per step.
            UiInputEvent::KeyPressed(UiKey::Up) => {
                self.scroll(-1);
                Vec::new()
            }
            UiInputEvent::KeyPressed(UiKey::Down) => {
                self.scroll(1);
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn after_change(&mut self) {
        self.dirty = true;
        self.hovered = None;
        // Keep the stored offsets inside the lists; the frame-time clamp in
        // [`Self::scrolls`] then bounds them by the visible row count.
        self.scroll_available = self
            .scroll_available
            .clamp(0, self.available.len().min(i32::MAX as usize) as i32);
        self.scroll_selected = self
            .scroll_selected
            .clamp(0, self.selected.len().min(i32::MAX as usize) as i32);
    }

    /// Paint the screen into `out`; `width`/`height` are **physical** pixels.
    pub fn render(&self, width: f32, height: f32, lang: UiLang, out: &mut UiDrawList) {
        self.render_with_atlas(width, height, lang, None, out);
    }

    /// Paint the screen into `out`, using Vanilla 1.21.1 GUI sprites from
    /// `atlas` when packed and falling back cleanly to exact vector tokens.
    pub fn render_with_atlas(
        &self,
        width: f32,
        height: f32,
        lang: UiLang,
        atlas: Option<&crate::draw::GuiSpriteAtlas>,
        out: &mut UiDrawList,
    ) {
        let frame = self.frame(width, height);
        if !frame.paints() {
            return;
        }
        // Every highlight is re-derived from the live pointer here rather than
        // read from the latched `hovered` field: a screen reopened with the
        // pointer parked over `Done` otherwise keeps the white hover skin until
        // the mouse moves again.
        let hovered = self.hit_at_pointer(width, height);
        // `Screen.renderBackground`: over a live world vanilla paints the
        // `renderTransparentBackground` scrim and the `INWORLD_*` list chrome;
        // on the title screen it tiles `menu_background`.
        if self.in_world {
            fill_vertical_gradient(out, frame.whole(), INWORLD_SCRIM_TOP, INWORLD_SCRIM_BOTTOM);
        } else {
            // `renderMenuBackground`: the tiled `menu_background` scrim, never
            // the opaque stone panel the older layout painted here.
            let bg = megu_core::ui_contract::SpriteId::MenuBackground;
            if atlas.is_some_and(|a| a.has(bg)) {
                out.sprite_scaled(frame.whole(), bg, frame.scale);
            } else {
                out.fill_gradient(
                    frame.whole(),
                    UiColor::rgba(16, 16, 16, 192),
                    UiColor::rgba(16, 16, 16, 208),
                );
            }
        }
        self.paint_header(frame, lang, out);
        let (scroll_available, scroll_selected) = self.scrolls(frame);
        self.paint_column(frame, lang, atlas, out, true, scroll_available, hovered);
        self.paint_column(frame, lang, atlas, out, false, scroll_selected, hovered);
        self.paint_footer(frame, lang, atlas, out, hovered);
    }

    fn paint_header(&self, frame: PackFrame, lang: UiLang, out: &mut UiDrawList) {
        let title = tr(lang, "Select Resource Packs", "リソースパックの選択");
        // Vanilla centres the title at scale 1 with a drop shadow.
        out.text_shadowed(
            frame.centered_x(title, frame.scale),
            frame.px(8.0),
            frame.scale,
            palette::TEXT,
            title,
        );
        let hint = tr(
            lang,
            "Drag and drop files into this window to add packs",
            "パックを追加するにはファイルをここにドラッグ＆ドロップ",
        );
        // `pack.dropInfo` stays inside the header band: clipped to the frame
        // width, centred, one line above the list separators.
        let hint = clip_to_width(hint, frame.px(frame.w - 8.0).max(0) as u32, frame.scale);
        out.text_shadowed(
            frame.centered_x(&hint, frame.scale),
            frame.px(20.0),
            frame.scale,
            DESCRIPTION_TEXT,
            hint,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_column(
        &self,
        frame: PackFrame,
        lang: UiLang,
        atlas: Option<&crate::draw::GuiSpriteAtlas>,
        out: &mut UiDrawList,
        available: bool,
        scroll: usize,
        hovered: Option<PackHit>,
    ) {
        let column_x = if available {
            frame.left_x()
        } else {
            frame.right_x()
        };
        // `menu_list_background` behind the entries, framed by the 2px
        // header rule above the list and the footer rule at its bottom. Over a
        // live world the `INWORLD_*` selection replaces the title-screen one.
        let list_bg = megu_core::ui_contract::SpriteId::MenuListBackground;
        let inworld_bg = atlas
            .filter(|_| self.in_world)
            .and_then(|a| a.named_sprite(INWORLD_MENU_LIST_BACKGROUND_SPRITE));
        if let Some(uv) = inworld_bg {
            out.texture_uv(frame.column_rect(column_x), uv);
        } else if atlas.is_some_and(|a| a.has(list_bg)) {
            out.sprite_scaled(frame.column_rect(column_x), list_bg, frame.scale);
        } else {
            out.fill_rect(frame.column_rect(column_x), LIST_BACKDROP);
        }
        let hdr_sep = megu_core::ui_contract::SpriteId::HeaderSeparator;
        let inworld_hdr = atlas
            .filter(|_| self.in_world)
            .and_then(|a| a.named_sprite(INWORLD_HEADER_SEPARATOR_SPRITE));
        if let Some(uv) = inworld_hdr {
            out.texture_uv(frame.header_separator(column_x), uv);
        } else if atlas.is_some_and(|a| a.has(hdr_sep)) {
            out.sprite_scaled(frame.header_separator(column_x), hdr_sep, frame.scale);
        } else {
            out.fill_rect(frame.header_separator(column_x), palette::SEPARATOR);
        }
        let ftr_sep = megu_core::ui_contract::SpriteId::FooterSeparator;
        let inworld_ftr = atlas
            .filter(|_| self.in_world)
            .and_then(|a| a.named_sprite(INWORLD_FOOTER_SEPARATOR_SPRITE));
        if let Some(uv) = inworld_ftr {
            out.texture_uv(frame.footer_separator(column_x), uv);
        } else if atlas.is_some_and(|a| a.has(ftr_sep)) {
            out.sprite_scaled(frame.footer_separator(column_x), ftr_sep, frame.scale);
        } else {
            out.fill_rect(frame.footer_separator(column_x), palette::SEPARATOR);
        }
        let title = if available {
            tr(lang, "Available", "利用可能")
        } else {
            tr(lang, "Selected", "選択中")
        };
        let title = clip_to_width(
            title,
            frame.px(frame.col_width()).max(0) as u32,
            frame.scale,
        );
        let title_w = text_width(&title, frame.scale);
        out.text_shadowed(
            frame.px(column_x) + (frame.px(frame.col_width()) - title_w as i32) / 2,
            frame.px(frame.list_top() + 2.0),
            frame.scale,
            palette::TEXT,
            title,
        );
        let packs = if available {
            &self.available
        } else {
            &self.selected
        };
        if packs.is_empty() {
            let empty = if available {
                tr(lang, "No packs found", "パックが見つかりません")
            } else {
                tr(lang, "No packs selected", "選択されたパックはありません")
            };
            out.text(
                frame.px(column_x) + frame.px(4.0),
                frame.px(frame.list_top() + COLUMN_HEADER_HEIGHT + 4.0),
                frame.scale,
                DESCRIPTION_TEXT,
                empty,
            );
            return;
        }
        let badge = tr(lang, "Incompatible", "互換性なし");
        for (page, index) in page_rows(scroll, packs.len(), frame.rows()) {
            self.paint_row(
                frame,
                out,
                atlas,
                frame.row_rect(column_x, page),
                &packs[index],
                badge,
                ListRow { available, index },
                hovered,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_row(
        &self,
        frame: PackFrame,
        out: &mut UiDrawList,
        atlas: Option<&crate::draw::GuiSpriteAtlas>,
        row: UiRect,
        pack: &ResourcePackEntry,
        badge: &str,
        list_row: ListRow,
        hovered: Option<PackHit>,
    ) {
        let hovered = hovered.and_then(PackHit::row) == Some((list_row.available, list_row.index));
        if hovered {
            // A translucent wash over the list backdrop, never an opaque row.
            out.fill_rect(row, palette::SLOT_HOVER);
        }
        let icon = UiRect::new(
            row.x,
            row.y,
            frame.px(ICON_BOX).max(1) as u32,
            frame.px(ICON_BOX).max(1) as u32,
        );
        // `TransferableSelectionList` paints the pack's own `pack.png`; the
        // placeholder is vanilla's `misc/unknown_pack`, never a blank cell.
        let icon_uv = pack
            .icon_sprite_key
            .as_deref()
            .and_then(|key| atlas.and_then(|atlas| atlas.named_sprite(key)))
            .or_else(|| atlas.and_then(|atlas| atlas.named_sprite(UNKNOWN_PACK_SPRITE_KEY)));
        match icon_uv {
            Some(uv) => out.texture_uv(icon, uv),
            // No atlas at all (clean-room host): the recessed slot frame is
            // the vector stand-in for the icon cell.
            None => {
                out.fill_rect(icon, palette::PANEL);
                out.border_rect(icon, palette::SLOT_INNER_DARK, frame.scale);
            }
        }
        let text_x = row.x + frame.px(TITLE_DX);
        let text_w = (row.right() - frame.px(ARROW_BOX) - text_x).max(frame.px(8.0)) as u32;
        out.text_shadowed(
            text_x,
            row.y + frame.px(TITLE_DY),
            frame.scale,
            palette::TEXT,
            clip_to_width(&pack.title, text_w, frame.scale),
        );
        if pack.needs_compatibility_badge() {
            // Vanilla appends the warning as one more line under the
            // description, so the description keeps one line and the badge
            // takes the second.
            let lines = wrap_lines(&pack.description, text_w, frame.scale, 1);
            let next_line = lines.len();
            for (line, text) in lines.into_iter().enumerate() {
                out.text_shadowed(
                    text_x,
                    row.y + frame.px(DESCRIPTION_DY + DESCRIPTION_PITCH * line as f32),
                    frame.scale,
                    DESCRIPTION_TEXT,
                    text,
                );
            }
            out.text_shadowed(
                text_x,
                row.y + frame.px(DESCRIPTION_DY + DESCRIPTION_PITCH * next_line as f32),
                frame.scale,
                palette::DANGER,
                badge,
            );
        } else {
            for (line, text) in
                wrap_lines(&pack.description, text_w, frame.scale, DESCRIPTION_LINES)
                    .into_iter()
                    .enumerate()
            {
                out.text_shadowed(
                    text_x,
                    row.y + frame.px(DESCRIPTION_DY + DESCRIPTION_PITCH * line as f32),
                    frame.scale,
                    DESCRIPTION_TEXT,
                    text,
                );
            }
        }
        if !hovered || !pack.is_transferable() {
            return;
        }
        if list_row.available {
            let (arrow, box_rect) = frame.available_arrow(row);
            let (x, y) = frame.centered_glyph(box_rect, arrow);
            out.text(x, y, frame.scale, palette::TEXT_FOCUSED, arrow);
        } else {
            let (up, down, left) = frame.selected_arrows(row);
            for (box_rect, arrow) in [(up, "^"), (down, "v"), (left, "<")] {
                let (x, y) = frame.centered_glyph(box_rect, arrow);
                out.text(x, y, frame.scale, palette::TEXT_FOCUSED, arrow);
            }
        }
    }

    fn paint_footer(
        &self,
        frame: PackFrame,
        lang: UiLang,
        atlas: Option<&crate::draw::GuiSpriteAtlas>,
        out: &mut UiDrawList,
        hovered: Option<PackHit>,
    ) {
        let (open_folder, done) = frame.footer();
        let buttons = [
            (
                open_folder,
                PackHit::OpenFolder,
                tr(lang, "Open Pack Folder", "パックフォルダーを開く"),
            ),
            (done, PackHit::Done, tr(lang, "Done", "完了")),
        ];
        for (rect, hit, label) in buttons {
            let hovered = hovered == Some(hit);
            let sprite = if hovered {
                megu_core::ui_contract::SpriteId::ButtonHighlighted
            } else {
                megu_core::ui_contract::SpriteId::Button
            };
            if atlas.is_some_and(|a| a.has(sprite)) {
                out.sprite_scaled(rect, sprite, frame.scale);
            } else {
                out.fill_rect(
                    rect,
                    if hovered {
                        palette::BUTTON_HOVER
                    } else {
                        palette::BUTTON
                    },
                );
                out.border_rect(rect, palette::BUTTON_BORDER, frame.scale);
            }
            let label = clip_to_width(
                label,
                rect.w.saturating_sub(frame.px(4.0).max(0) as u32),
                frame.scale,
            );
            let label_w = text_width(&label, frame.scale);
            let line_h = 8 * frame.scale;
            out.text_shadowed(
                rect.x + (rect.w.saturating_sub(label_w) / 2) as i32,
                rect.y + (rect.h.saturating_sub(line_h) / 2) as i32,
                frame.scale,
                palette::TEXT,
                label,
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Geometry
// ---------------------------------------------------------------------------

/// One resolved frame: the GUI scale the screen picked plus the logical
/// dimensions it lays out in.
#[derive(Clone, Copy, Debug)]
struct PackFrame {
    scale: u32,
    /// Logical (GUI) width/height.
    w: f32,
    h: f32,
}

impl PackFrame {
    fn new(scale: u32, width: f32, height: f32) -> Self {
        let scale = scale.max(1);
        Self {
            scale,
            w: (width.max(1.0) / scale as f32).max(1.0),
            h: (height.max(1.0) / scale as f32).max(1.0),
        }
    }

    /// `false` when the framebuffer cannot hold the header band, one row per
    /// column and the footer band: the screen then paints nothing instead of
    /// squeezing the two lists into overlap.
    fn paints(&self) -> bool {
        self.col_width() >= MIN_COLUMN_WIDTH
            && self.h >= LIST_TOP + COLUMN_HEADER_HEIGHT + ROW_HEIGHT + LIST_BOTTOM_GAP
    }

    /// A logical coordinate converted to physical pixels.
    fn px(&self, logical: f32) -> i32 {
        (logical * self.scale as f32).round() as i32
    }

    fn whole(&self) -> UiRect {
        UiRect::new(
            0,
            0,
            self.px(self.w).max(1) as u32,
            self.px(self.h).max(1) as u32,
        )
    }

    /// Vanilla column width: 200 logical px, narrowed only when the viewport
    /// is too narrow to hold two of them plus their gutter.
    fn col_width(&self) -> f32 {
        COLUMN_WIDTH.min(((self.w - COLUMN_GAP) / 2.0).max(0.0))
    }

    /// Left column origin — `w/2 - 215` on a wide viewport, i.e. the centred
    /// pair of 200px columns with a 30px gutter between them.
    fn left_x(&self) -> f32 {
        (self.w - 2.0 * self.col_width() - COLUMN_GAP) / 2.0
    }

    /// Right column origin — `w/2 + 15` on a wide viewport.
    fn right_x(&self) -> f32 {
        self.left_x() + self.col_width() + COLUMN_GAP
    }

    fn list_top(&self) -> f32 {
        LIST_TOP
    }

    fn list_bottom(&self) -> f32 {
        (self.h - LIST_BOTTOM_GAP).max(self.list_top() + COLUMN_HEADER_HEIGHT + ROW_HEIGHT)
    }

    /// Rows one column holds below its 13px title strip.
    fn rows(&self) -> usize {
        (((self.list_bottom() - self.list_top() - COLUMN_HEADER_HEIGHT) / ROW_HEIGHT)
            .floor()
            .max(1.0)) as usize
    }

    /// Device-px x that centres `text` at `scale` across the frame width.
    fn centered_x(&self, text: &str, scale: u32) -> i32 {
        let width = text_width(text, scale) as f32 / scale as f32;
        self.px((self.w - width) / 2.0)
    }

    /// The whole list band of one column, title strip included: the
    /// `menu_list_background` extent.
    fn column_rect(&self, column_x: f32) -> UiRect {
        let top = self.list_top();
        let height = (self.list_bottom() - top).max(ROW_HEIGHT);
        UiRect::new(
            self.px(column_x),
            self.px(top),
            self.px(self.col_width()).max(1) as u32,
            self.px(height).max(1) as u32,
        )
    }

    /// `header_separator`: the 2px rule directly above the list.
    fn header_separator(&self, column_x: f32) -> UiRect {
        UiRect::new(
            self.px(column_x),
            self.px(self.list_top() - SEPARATOR_HEIGHT),
            self.px(self.col_width()).max(1) as u32,
            self.px(SEPARATOR_HEIGHT).max(1) as u32,
        )
    }

    /// `footer_separator`: the 2px rule at the list bottom.
    fn footer_separator(&self, column_x: f32) -> UiRect {
        UiRect::new(
            self.px(column_x),
            self.px(self.list_bottom()),
            self.px(self.col_width()).max(1) as u32,
            self.px(SEPARATOR_HEIGHT).max(1) as u32,
        )
    }

    fn row_rect(&self, column_x: f32, page: usize) -> UiRect {
        let y = self.list_top() + COLUMN_HEADER_HEIGHT + ROW_HEIGHT * page as f32;
        UiRect::new(
            self.px(column_x),
            self.px(y),
            self.px(self.col_width()).max(1) as u32,
            self.px(ROW_HEIGHT).max(1) as u32,
        )
    }

    /// The `→` affordance of an available row: a gutter at the row's right
    /// edge.
    fn available_arrow(&self, row: UiRect) -> (&'static str, UiRect) {
        let box_w = self.px(ARROW_BOX).max(1) as u32;
        (
            ">",
            UiRect::new((row.right() - box_w as i32).max(row.x), row.y, box_w, row.h),
        )
    }

    /// Top-left corner that centres one glyph run inside `box_rect`.
    fn centered_glyph(&self, box_rect: UiRect, glyph: &str) -> (i32, i32) {
        let width = text_width(glyph, self.scale);
        (
            box_rect.x + (box_rect.w.saturating_sub(width) / 2) as i32,
            box_rect.y + (box_rect.h.saturating_sub(8 * self.scale) / 2) as i32,
        )
    }

    /// The `↑`/`↓`/`←` affordances of a selected row, stacked at the row's
    /// right edge.
    fn selected_arrows(&self, row: UiRect) -> (UiRect, UiRect, UiRect) {
        let box_w = self.px(ARROW_BOX).max(1) as u32;
        let box_h = self.px(ARROW_BOX).max(1) as u32;
        let x = (row.right() - box_w as i32).max(row.x);
        // Three boxes plus three equal gaps fill the row height exactly: on a
        // row too short for the boxes they stack flush instead of overflowing
        // onto the next row.
        let slack = row.h.saturating_sub(box_h.saturating_mul(3)) as i32;
        let gap = (slack / 4).max(0);
        let step = box_h as i32 + gap;
        (
            UiRect::new(x, row.y + gap, box_w, box_h),
            UiRect::new(x, row.y + gap + step, box_w, box_h),
            UiRect::new(x, row.y + gap + 2 * step, box_w, box_h),
        )
    }

    /// `[Open Pack Folder 150][Done 150]`, 8px apart, centred at
    /// `height - 27` inside the 33px footer band.
    fn footer(&self) -> (UiRect, UiRect) {
        let button_w = FOOTER_BUTTON_W
            .min(((self.w - FOOTER_GAP) / 2.0).max(1.0))
            .max(1.0);
        let total = 2.0 * button_w + FOOTER_GAP;
        let x0 = ((self.w - total) / 2.0).max(0.0);
        let y = (self.h - FOOTER_BOTTOM_GAP).max(self.list_bottom());
        let button = |offset: f32| {
            UiRect::new(
                self.px(x0 + offset),
                self.px(y),
                self.px(button_w).max(1) as u32,
                self.px(FOOTER_BUTTON_H).max(1) as u32,
            )
        };
        (button(0.0), button(button_w + FOOTER_GAP))
    }
}

/// Visible `(page_row, list_index)` pairs for one list.
fn page_rows(scroll: usize, len: usize, rows: usize) -> impl Iterator<Item = (usize, usize)> {
    (0..rows)
        .map(move |page| (page, scroll + page))
        .filter(move |(_, index)| *index < len)
}

fn clamp_scroll(scroll: i32, len: usize, rows: usize) -> usize {
    let max = len.saturating_sub(rows);
    (scroll.max(0) as usize).min(max)
}

// ---------------------------------------------------------------------------
// Gradient fills
// ---------------------------------------------------------------------------

/// Linear interpolate one 8-bit channel, rounded.
fn lerp_channel(top: u8, bottom: u8, t: f32) -> u8 {
    let value = f32::from(top) + (f32::from(bottom) - f32::from(top)) * t.clamp(0.0, 1.0);
    value.round().clamp(0.0, 255.0) as u8
}

/// `fillGradient(rect, top, bottom)` as exact 8-bit bands.
///
/// Vanilla's `Screen.renderTransparentBackground` is one
/// `fillGradient(0, 0, width, height, 0xC0101010, 0xD0101010)` quad that the GPU
/// interpolates per fragment, and `UiCommand` has no gradient fill. The same
/// ramp is emitted as `|a₁ - a₀| + 1` bands instead — the finest split an 8-bit
/// alpha ramp can express, so no band sits more than half a colour step away
/// from the interpolated quad and the boundaries are invisible. Bands tile
/// `rect` exactly; a rect shorter than the band count collapses to the solid
/// top colour plus the clamped last band.
fn fill_vertical_gradient(
    out: &mut UiDrawList,
    rect: UiRect,
    top: (u8, u8, u8, u8),
    bottom: (u8, u8, u8, u8),
) {
    if rect.h == 0 || rect.w == 0 {
        return;
    }
    let steps = u32::from(top.3.abs_diff(bottom.3)) + 1;
    let bottom_edge = rect.bottom();
    for index in 0..steps {
        let y = if index == 0 {
            rect.y
        } else {
            (rect.y + (index * rect.h / steps) as i32).min(bottom_edge)
        };
        let next = if index + 1 == steps {
            bottom_edge
        } else {
            (rect.y + ((index + 1) * rect.h / steps) as i32).min(bottom_edge)
        };
        let height = next - y;
        if height <= 0 {
            continue;
        }
        // Sample at the band's midpoint, so the first and last bands round to
        // exactly `top` and `bottom` and every band is within half a level of
        // the interpolated quad it replaces.
        let t = (y - rect.y) as f32 / rect.h as f32 + height as f32 * 0.5 / rect.h as f32;
        out.fill_rect(
            UiRect::new(rect.x, y, rect.w, height as u32),
            UiColor::rgba(
                lerp_channel(top.0, bottom.0, t),
                lerp_channel(top.1, bottom.1, t),
                lerp_channel(top.2, bottom.2, t),
                lerp_channel(top.3, bottom.3, t),
            ),
        );
    }
}

// ---------------------------------------------------------------------------
// Text helpers
// ---------------------------------------------------------------------------

/// Clip `text` to `max_width` device pixels, ending in an ASCII ellipsis (the
/// built-in bitmap font carries no `…` glyph).
fn clip_to_width(text: &str, max_width: u32, scale: u32) -> String {
    if text_width(text, scale) <= max_width {
        return text.to_owned();
    }
    let ellipsis = "...";
    let ellipsis_w = text_width(ellipsis, scale);
    if ellipsis_w >= max_width {
        return String::new();
    }
    let mut out = String::new();
    let mut width = 0u32;
    let mut styled = false;
    for ch in text.chars() {
        if styled {
            out.push(ch);
            styled = false;
            continue;
        }
        if ch == '§' {
            out.push(ch);
            styled = true;
            continue;
        }
        let advance = glyph_advance(ch) * scale;
        if width + advance + ellipsis_w > max_width {
            break;
        }
        out.push(ch);
        width += advance;
    }
    out.push_str(ellipsis);
    out
}

/// Greedy word wrap into at most `max_lines` lines, each clipped to
/// `max_width`. A single unspaced run (a CJK description, or one very long
/// word) is clipped rather than split mid-glyph.
fn wrap_lines(text: &str, max_width: u32, scale: u32, max_lines: usize) -> Vec<String> {
    if max_lines == 0 {
        return Vec::new();
    }
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let candidate = if current.is_empty() {
            word.to_owned()
        } else {
            let mut joined = current.clone();
            joined.push(' ');
            joined.push_str(word);
            joined
        };
        if current.is_empty() || text_width(&candidate, scale) <= max_width {
            current = candidate;
        } else {
            lines.push(std::mem::take(&mut current));
            current = word.to_owned();
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines.truncate(max_lines);
    lines
        .iter()
        .map(|line| clip_to_width(line, max_width, scale))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draw::UiCommand;

    fn state() -> ResourcePacksState {
        let available = vec![
            ResourcePackEntry {
                pack_format: Some(VANILLA_RESOURCE_PACK_FORMAT),
                ..ResourcePackEntry::new("file/beta.zip", "Beta", "Older textures")
            },
            ResourcePackEntry {
                pack_format: Some(VANILLA_RESOURCE_PACK_FORMAT),
                ..ResourcePackEntry::new("file/alpha.zip", "Alpha", "Bright cartoon look")
            },
            ResourcePackEntry {
                pack_format: Some(VANILLA_RESOURCE_PACK_FORMAT),
                ..ResourcePackEntry::new("file/gamma.zip", "Gamma", "A third pack")
            },
        ];
        ResourcePacksState::new(available, vec![ResourcePackEntry::vanilla_builtin()])
    }

    #[test]
    fn selected_starts_with_the_required_vanilla_pack() {
        let state = state();
        assert_eq!(state.selected_ids(), vec!["vanilla".to_owned()]);
        assert!(state.selected[0].required);
        assert!(state.selected[0].fixed_position);
        assert!(!state.dirty);
    }

    #[test]
    fn new_sorts_the_available_list_by_title() {
        let state = state();
        let ids: Vec<&str> = state
            .available
            .iter()
            .map(|pack| pack.id.as_str())
            .collect();
        assert_eq!(
            ids,
            vec!["file/alpha.zip", "file/beta.zip", "file/gamma.zip"]
        );
    }

    #[test]
    fn select_moves_a_pack_below_the_pinned_prefix() {
        let mut state = state();
        assert!(state.select_pack("file/beta.zip"));
        assert!(state.dirty);
        // The required, fixed-position vanilla row stays first.
        assert_eq!(
            state.selected_ids(),
            vec!["vanilla".to_owned(), "file/beta.zip".to_owned()]
        );
        assert!(!state
            .available
            .iter()
            .any(|pack| pack.id == "file/beta.zip"));
    }

    #[test]
    fn select_is_refused_for_a_fixed_position_pack() {
        let mut state = state();
        state.available.push(ResourcePackEntry {
            fixed_position: true,
            ..ResourcePackEntry::new("file/pinned.zip", "Pinned", "stays put")
        });
        assert!(!state.select_pack("file/pinned.zip"));
        assert!(!state.dirty);
        assert!(state
            .available
            .iter()
            .any(|pack| pack.id == "file/pinned.zip"));
    }

    #[test]
    fn select_is_refused_for_an_unknown_id() {
        let mut state = state();
        assert!(!state.select_pack("file/missing.zip"));
        assert!(!state.dirty);
    }

    #[test]
    fn unselect_is_refused_for_the_required_vanilla_pack() {
        let mut state = state();
        assert!(!state.unselect_pack("vanilla"));
        assert!(!state.dirty);
        assert_eq!(state.selected_ids(), vec!["vanilla".to_owned()]);
    }

    #[test]
    fn unselect_returns_a_pack_to_the_sorted_available_list() {
        let mut state = state();
        state.select_pack("file/beta.zip");
        assert!(state.unselect_pack("file/beta.zip"));
        assert_eq!(state.selected_ids(), vec!["vanilla".to_owned()]);
        let ids: Vec<&str> = state
            .available
            .iter()
            .map(|pack| pack.id.as_str())
            .collect();
        assert_eq!(
            ids,
            vec!["file/alpha.zip", "file/beta.zip", "file/gamma.zip"]
        );
    }

    #[test]
    fn priority_reorder_swaps_selected_rows() {
        let mut state = state();
        state.select_pack("file/alpha.zip");
        state.select_pack("file/beta.zip");
        // The newest selection sits on top, under the pinned vanilla row.
        assert_eq!(
            state.selected_ids(),
            vec![
                "vanilla".to_owned(),
                "file/beta.zip".to_owned(),
                "file/alpha.zip".to_owned()
            ]
        );
        assert!(state.move_down("file/beta.zip"));
        assert_eq!(
            state.selected_ids(),
            vec![
                "vanilla".to_owned(),
                "file/alpha.zip".to_owned(),
                "file/beta.zip".to_owned()
            ]
        );
        assert!(state.move_up("file/beta.zip"));
        assert_eq!(state.selected_ids()[1], "file/beta.zip");
    }

    #[test]
    fn priority_reorder_never_crosses_the_pinned_prefix() {
        let mut state = state();
        state.select_pack("file/alpha.zip");
        // The vanilla row is fixed-position: nothing may take its slot.
        assert!(!state.move_up("file/alpha.zip"));
        assert_eq!(state.selected_ids()[0], "vanilla");
        assert!(!state.move_up("vanilla"));
        assert!(!state.move_down("vanilla"));
        // The last row cannot move down.
        assert!(!state.move_down("file/alpha.zip"));
    }

    #[test]
    fn compatibility_badge_follows_the_1211_resource_format() {
        assert_eq!(VANILLA_RESOURCE_PACK_FORMAT, 34);
        assert_eq!(
            VANILLA_RESOURCE_PACK_FORMAT,
            megu_core::version::TargetVersion::V1_21_1
                .resource_pack_format()
                .0
        );
        let current = ResourcePackEntry {
            pack_format: Some(VANILLA_RESOURCE_PACK_FORMAT),
            ..ResourcePackEntry::new("file/current.zip", "Current", "")
        };
        assert!(!current.needs_compatibility_badge());
        let outdated = ResourcePackEntry {
            pack_format: Some(VANILLA_RESOURCE_PACK_FORMAT - 1),
            ..ResourcePackEntry::new("file/old.zip", "Old", "")
        };
        assert!(outdated.needs_compatibility_badge());
        let host_marked = ResourcePackEntry {
            compatible: false,
            ..ResourcePackEntry::new("file/broken.zip", "Broken", "")
        };
        assert!(host_marked.needs_compatibility_badge());
        let unknown_format = ResourcePackEntry::new("file/plain.zip", "Plain", "");
        assert!(!unknown_format.needs_compatibility_badge());
    }

    #[test]
    fn two_column_geometry_is_disjoint_and_inside_the_frame() {
        for (width, height) in [(854.0, 480.0), (1280.0, 720.0), (3840.0, 2160.0)] {
            let mut state = state();
            state.select_pack("file/alpha.zip");
            let frame = state.frame(width, height);
            let left = frame.column_rect(frame.left_x());
            let right = frame.column_rect(frame.right_x());
            assert!(
                left.right() <= right.x,
                "columns overlap at {width}x{height}: {left:?} {right:?}"
            );
            let (open_folder, done) = frame.footer();
            assert!(open_folder.right() <= done.x, "{open_folder:?} {done:?}");
            assert!(left.bottom() <= open_folder.y, "{left:?} {open_folder:?}");
            assert!(right.bottom() <= open_folder.y, "{right:?} {open_folder:?}");
            assert!(done.right() <= frame.px(frame.w), "{done:?}");
            // Row bodies never overlap each other, and each row's arrow gutter
            // stays inside its own row.
            let regions = state.hit_regions(width, height);
            let bodies: Vec<ResourcePackHitRegion> = regions
                .iter()
                .copied()
                .filter(|region| matches!(region.hit, PackHit::Available(_) | PackHit::Selected(_)))
                .collect();
            assert_eq!(
                bodies.len(),
                state.available.len() + state.selected.len(),
                "one body hit per visible row"
            );
            for (index, a) in bodies.iter().enumerate() {
                for b in bodies.iter().skip(index + 1) {
                    let overlap_x = a.rect.x.max(b.rect.x) < a.rect.right().min(b.rect.right());
                    let overlap_y = a.rect.y.max(b.rect.y) < a.rect.bottom().min(b.rect.bottom());
                    assert!(
                        !(overlap_x && overlap_y),
                        "overlapping row bodies {:?} and {:?} at {width}x{height}",
                        a.hit,
                        b.hit
                    );
                }
            }
            for region in &regions {
                if region.hit.row().is_none() {
                    assert!(
                        region.rect.y >= left.bottom(),
                        "footer button above the lists: {region:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn hit_testing_transfers_between_the_two_columns() {
        let mut state = state();
        let (width, height) = (854.0, 480.0);
        let frame = state.frame(width, height);
        let available_row = frame.row_rect(frame.left_x(), 0);
        assert_eq!(
            state.hit_test(
                (available_row.x + 4) as f32,
                (available_row.y + 4) as f32,
                width,
                height
            ),
            Some(PackHit::Available(0))
        );
        // The `→` gutter belongs to the same row body.
        assert_eq!(
            state.hit_test(
                (available_row.right() - 2) as f32,
                (available_row.y + 4) as f32,
                width,
                height
            ),
            Some(PackHit::Available(0))
        );
        assert!(state
            .click_at(
                (available_row.x + 4) as f32,
                (available_row.y + 4) as f32,
                width,
                height
            )
            .is_none());
        assert_eq!(
            state.selected_ids(),
            vec!["vanilla".to_owned(), "file/alpha.zip".to_owned()]
        );
        // The `←` gutter of the selected row unselects it again.
        let selected_row = frame.row_rect(frame.right_x(), 1);
        let (_, _, left) = frame.selected_arrows(selected_row);
        assert_eq!(
            state.hit_test((left.x + 2) as f32, (left.y + 1) as f32, width, height),
            Some(PackHit::Unselect(1))
        );
        assert!(state
            .click_at((left.x + 2) as f32, (left.y + 1) as f32, width, height)
            .is_none());
        assert_eq!(state.selected_ids(), vec!["vanilla".to_owned()]);
    }

    #[test]
    fn the_required_row_shows_no_arrows() {
        let mut state = state();
        let (width, height) = (854.0, 480.0);
        let frame = state.frame(width, height);
        let row = frame.row_rect(frame.right_x(), 0);
        state.hovered = Some(PackHit::Selected(0));
        for y in [row.y + 2, row.y + row.h as i32 / 2, row.bottom() - 2] {
            assert_eq!(
                state.hit_test((row.right() - 2) as f32, y as f32, width, height),
                Some(PackHit::Selected(0))
            );
        }
    }

    #[test]
    fn footer_buttons_report_host_actions() {
        let mut state = state();
        let (width, height) = (854.0, 480.0);
        let (open_folder, done) = state.frame(width, height).footer();
        assert_eq!(
            state.click_at(
                (open_folder.x + 3) as f32,
                (open_folder.y + 3) as f32,
                width,
                height
            ),
            Some(ResourcePacksAction::OpenPackFolder)
        );
        state.select_pack("file/gamma.zip");
        assert_eq!(
            state.click_at((done.x + 3) as f32, (done.y + 3) as f32, width, height),
            Some(ResourcePacksAction::ApplyAndClose(vec![
                "vanilla".to_owned(),
                "file/gamma.zip".to_owned()
            ]))
        );
    }

    #[test]
    fn escape_closes_without_changing_the_selection() {
        let mut state = state();
        state.select_pack("file/alpha.zip");
        assert_eq!(
            state.handle_input(UiInputEvent::KeyPressed(UiKey::Escape), 854, 480),
            vec![ResourcePacksAction::CloseNoChange]
        );
        assert_eq!(
            state.selected_ids(),
            vec!["vanilla".to_owned(), "file/alpha.zip".to_owned()]
        );
    }

    #[test]
    fn hover_tracks_the_pointer_and_drives_the_arrows() {
        let mut state = state();
        let (width, height) = (854.0, 480.0);
        let frame = state.frame(width, height);
        let row = frame.row_rect(frame.left_x(), 1);
        state.handle_input(
            UiInputEvent::MouseMove {
                x: row.x + 2,
                y: row.y + 2,
            },
            854,
            480,
        );
        assert_eq!(state.hovered, Some(PackHit::Available(1)));
        assert_eq!(state.hovered.and_then(PackHit::row), Some((true, 1)));
        state.handle_input(UiInputEvent::MouseMove { x: -10, y: -10 }, 854, 480);
        assert_eq!(state.hovered, None);
    }

    #[test]
    fn the_wheel_keys_scroll_the_hovered_list() {
        let mut state = state();
        for index in 0..40 {
            state.available.push(ResourcePackEntry::new(
                &format!("file/pack{index}.zip"),
                &format!("Pack {index:02}"),
                "",
            ));
        }
        let (width, height) = (854.0, 480.0);
        let frame = state.frame(width, height);
        let row = frame.row_rect(frame.left_x(), 0);
        state.hover_at((row.x + 2) as f32, (row.y + 2) as f32, width, height);
        assert!(state
            .handle_input(UiInputEvent::KeyPressed(UiKey::Down), 854, 480)
            .is_empty());
        assert_eq!(state.scroll_available, 1);
        state.handle_input(UiInputEvent::KeyPressed(UiKey::Up), 854, 480);
        assert_eq!(state.scroll_available, 0);
        // With nothing hovered the wheel is inert instead of guessing a list.
        state.handle_input(UiInputEvent::MouseMove { x: -10, y: -10 }, 854, 480);
        state.handle_input(UiInputEvent::KeyPressed(UiKey::Down), 854, 480);
        assert_eq!(state.scroll_available, 0);
    }

    #[test]
    fn scroll_clamps_to_the_list_under_the_pointer() {
        let mut state = state();
        for index in 0..40 {
            state.available.push(ResourcePackEntry::new(
                &format!("file/pack{index}.zip"),
                &format!("Pack {index:02}"),
                "",
            ));
        }
        let (width, height) = (854.0, 480.0);
        let start = state.frame(width, height);
        let row = start.row_rect(start.left_x(), 0);
        state.hover_at((row.x + 2) as f32, (row.y + 2) as f32, width, height);
        state.scroll(3);
        assert_eq!(state.scroll_available, 3);
        state.scroll(-10);
        assert_eq!(state.scroll_available, 0);
        assert_eq!(state.scroll_selected, 0);
        // A change re-clamps the stored offset into the list, and the frame
        // clamp keeps the page inside the visible rows.
        state.scroll_available = 1_000;
        state.select_pack("file/alpha.zip");
        assert!(state.scroll_available <= state.available.len() as i32);
        let frame = state.frame(width, height);
        let (scroll, _) = state.scrolls(frame);
        assert!(scroll + frame.rows() <= state.available.len().max(frame.rows()));
    }

    #[test]
    fn render_emits_the_vanilla_chrome_for_both_languages() {
        let mut state = state();
        state.select_pack("file/alpha.zip");
        state.hovered = Some(PackHit::Available(0));
        let mut english = UiDrawList::new();
        state.render(854.0, 480.0, UiLang::En, &mut english);
        assert!(english.len() > 10, "draw list too short: {}", english.len());
        let mut japanese = UiDrawList::new();
        state.render(854.0, 480.0, UiLang::Ja, &mut japanese);
        // The bilingual labels differ, so the Japanese pass cannot be a copy of
        // the English one.
        assert_ne!(
            format!("{:?}", english.commands),
            format!("{:?}", japanese.commands)
        );
    }

    #[test]
    fn render_draws_the_compatibility_badge_for_an_outdated_pack() {
        let state = ResourcePacksState {
            available: vec![ResourcePackEntry {
                pack_format: Some(VANILLA_RESOURCE_PACK_FORMAT - 1),
                ..ResourcePackEntry::new("file/old.zip", "Old", "")
            }],
            ..Default::default()
        };
        let mut list = UiDrawList::new();
        state.render(854.0, 480.0, UiLang::En, &mut list);
        let commands = format!("{:?}", list.commands);
        assert!(commands.contains("Incompatible"), "{commands}");
        let mut ja = UiDrawList::new();
        state.render(854.0, 480.0, UiLang::Ja, &mut ja);
        assert!(format!("{:?}", ja.commands).contains("互換性なし"));
    }

    #[test]
    fn a_tiny_framebuffer_paints_nothing_instead_of_overlapping_rows() {
        let state = state();
        let mut list = UiDrawList::new();
        state.render(40.0, 40.0, UiLang::En, &mut list);
        assert!(list.is_empty());
        assert!(state.hit_regions(40.0, 40.0).is_empty());
    }

    #[test]
    fn geometry_matches_the_vanilla_pack_selection_screen() {
        // 1920×1080 resolves GUI scale 4 → a 480×270 viewport, wide enough
        // for the native 200px columns.
        let (width, height) = (1920.0, 1080.0);
        let state = state();
        let frame = state.frame(width, height);
        assert_eq!(frame.scale, 4);
        assert_eq!(frame.col_width(), COLUMN_WIDTH);
        assert_eq!(frame.left_x(), frame.w / 2.0 - 215.0);
        assert_eq!(frame.right_x(), frame.w / 2.0 + 15.0);
        assert_eq!(frame.list_top(), 33.0);
        assert_eq!(frame.list_bottom(), frame.h - 33.0);
        // The 13px title strip sits inside the list, above the first row.
        assert_eq!(
            frame.row_rect(frame.left_x(), 0).y,
            frame.px(LIST_TOP + COLUMN_HEADER_HEIGHT)
        );
        // Footer: `[Open Pack Folder 150][Done 150]`, 8px apart, at
        // `height - 27` and centred on the screen.
        let (open_folder, done) = frame.footer();
        assert_eq!(open_folder.x, frame.px(frame.w / 2.0 - 154.0));
        assert_eq!(open_folder.y, frame.px(frame.h - 27.0));
        assert_eq!(open_folder.w, frame.px(FOOTER_BUTTON_W) as u32);
        assert_eq!(open_folder.h, frame.px(FOOTER_BUTTON_H) as u32);
        assert_eq!(done.x - open_folder.right(), frame.px(FOOTER_GAP));
        assert_eq!(done.w, open_folder.w);
        // The rules land exactly on the list edges.
        let header = frame.header_separator(frame.left_x());
        assert_eq!(header.bottom(), frame.px(frame.list_top()));
        assert_eq!(header.h, frame.px(SEPARATOR_HEIGHT) as u32);
        let footer_rule = frame.footer_separator(frame.left_x());
        assert_eq!(footer_rule.y, frame.px(frame.list_bottom()));
        assert_eq!(footer_rule.h, frame.px(SEPARATOR_HEIGHT) as u32);
    }

    #[test]
    fn narrow_viewports_shrink_the_columns_instead_of_overlapping_them() {
        for (width, height) in [(854.0, 480.0), (320.0, 240.0), (2560.0, 1080.0)] {
            let state = state();
            let frame = state.frame(width, height);
            let left = frame.column_rect(frame.left_x());
            let right = frame.column_rect(frame.right_x());
            assert!(
                frame.col_width() <= COLUMN_WIDTH,
                "{width}x{height}: {}",
                frame.col_width()
            );
            assert!(left.x >= 0, "{width}x{height}: {left:?}");
            assert!(left.right() <= right.x, "{width}x{height}");
            assert!(
                right.right() <= frame.px(frame.w),
                "{width}x{height}: {right:?}"
            );
        }
    }

    #[test]
    fn the_backdrop_is_the_vanilla_translucent_menu_scrim() {
        let (width, height) = (1920.0, 1080.0);
        let state = state();
        let frame = state.frame(width, height);
        let mut list = UiDrawList::new();
        state.render(width, height, UiLang::En, &mut list);
        // `renderMenuBackground`'s 25% black scrim across the whole screen —
        // never the opaque stone fill the older layout painted.
        assert_eq!(
            list.commands.first(),
            Some(&UiCommand::FillGradient {
                rect: frame.whole(),
                top: UiColor::rgba(16, 16, 16, 192),
                bottom: UiColor::rgba(16, 16, 16, 208),
                layer: crate::draw::UiRenderLayer::Gui,
            })
        );
        let scrims: Vec<&UiCommand> = list
            .commands
            .iter()
            .filter(|c| matches!(c, UiCommand::FillRect { color, .. } if *color == LIST_BACKDROP))
            .collect();
        assert_eq!(scrims.len(), 2, "one menu_list_background per column");
        for column_x in [frame.left_x(), frame.right_x()] {
            let band = frame.column_rect(column_x);
            assert!(
                scrims
                    .iter()
                    .any(|c| matches!(c, UiCommand::FillRect { rect, .. } if *rect == band)),
                "missing list backdrop for column {column_x}: {band:?}"
            );
        }
    }

    #[test]
    fn the_header_is_a_scale_one_title_over_the_drop_hint() {
        let (width, height) = (1920.0, 1080.0);
        let state = state();
        let frame = state.frame(width, height);
        let texts = |lang: UiLang| {
            let mut list = UiDrawList::new();
            state.render(width, height, lang, &mut list);
            list.commands
                .into_iter()
                .filter_map(|command| match command {
                    UiCommand::Text {
                        x,
                        y,
                        scale,
                        color,
                        text,
                        shadow,
                    } => Some((x, y, scale, color, text, shadow)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let english = texts(UiLang::En);
        let title = english
            .iter()
            .find(|(_, _, _, _, text, _)| text == "Select Resource Packs")
            .expect("title");
        assert_eq!(title.2, frame.scale, "vanilla draws the title at scale 1");
        assert_eq!(title.1, frame.px(8.0));
        assert!(title.5, "vanilla draws the title with a drop shadow");
        assert_eq!(title.3, palette::TEXT);
        assert_eq!(
            title.0,
            frame.centered_x("Select Resource Packs", frame.scale)
        );
        let hint = english
            .iter()
            .find(|(_, _, _, _, text, _)| {
                text == "Drag and drop files into this window to add packs"
            })
            .expect("drop hint");
        assert_eq!(hint.2, frame.scale);
        assert_eq!(hint.3, DESCRIPTION_TEXT);
        assert!(
            hint.1 >= frame.px(8.0) && hint.1 + frame.px(8.0) < frame.px(LIST_TOP),
            "hint outside the header band: {}",
            hint.1
        );
        // Column titles are centred in their 13px strips.
        for (label, column_x) in [("Available", frame.left_x()), ("Selected", frame.right_x())] {
            let entry = english
                .iter()
                .find(|(_, _, _, _, text, _)| text == label)
                .unwrap_or_else(|| panic!("column title {label}"));
            assert_eq!(entry.1, frame.px(LIST_TOP + 2.0));
            let expected = frame.px(column_x)
                + (frame.px(frame.col_width()) - text_width(label, frame.scale) as i32) / 2;
            assert_eq!(entry.0, expected, "{label}");
        }
        let japanese = texts(UiLang::Ja);
        assert!(japanese
            .iter()
            .any(|(_, _, _, _, text, _)| text == "リソースパックの選択"));
        assert!(japanese
            .iter()
            .any(|(_, _, _, _, text, _)| text == "利用可能"));
        assert!(japanese
            .iter()
            .any(|(_, _, _, _, text, _)| text == "選択中"));
    }

    #[test]
    fn rows_match_the_vanilla_entry_metrics() {
        let (width, height) = (1920.0, 1080.0);
        let mut state = state();
        let frame = state.frame(width, height);
        let row = frame.row_rect(frame.left_x(), 0);
        let mut list = UiDrawList::new();
        state.render(width, height, UiLang::En, &mut list);
        // 32×32 icon cell flush with the row origin, no inset.
        let icon = UiRect::new(
            row.x,
            row.y,
            frame.px(ICON_BOX) as u32,
            frame.px(ICON_BOX) as u32,
        );
        assert!(
            list.commands
                .iter()
                .any(|c| matches!(c, UiCommand::FillRect { rect, .. } if *rect == icon)),
            "no icon cell at {icon:?}"
        );
        // Title one logical px down, past the icon; description `#808080`
        // two lines below it at the 10px pitch.
        assert!(list.commands.iter().any(|c| matches!(
            c,
            UiCommand::Text { x, y, scale, color, text, .. }
                if *x == row.x + frame.px(TITLE_DX)
                    && *y == row.y + frame.px(TITLE_DY)
                    && *scale == frame.scale
                    && *color == palette::TEXT
                    && text == "Alpha"
        )));
        assert!(list.commands.iter().any(|c| matches!(
            c,
            UiCommand::Text { y, color, text, .. }
                if *y == row.y + frame.px(DESCRIPTION_DY)
                    && *color == DESCRIPTION_TEXT
                    && text == "Bright cartoon look"
        )));
        // A hovered row is a translucent wash, never an opaque slot.
        state.hovered = Some(PackHit::Available(0));
        let mut hovered = UiDrawList::new();
        state.render(width, height, UiLang::En, &mut hovered);
        assert!(hovered.commands.iter().any(|c| matches!(
            c,
            UiCommand::FillRect { rect, color }
                if *rect == row && *color == palette::SLOT_HOVER
        )));
        let opaque_rows: Vec<&UiCommand> = hovered
            .commands
            .iter()
            .filter(|c| {
                matches!(c, UiCommand::FillRect { rect, color } if *rect == row && *color != palette::SLOT_HOVER)
            })
            .collect();
        assert!(opaque_rows.is_empty(), "opaque row fill: {opaque_rows:?}");
    }

    #[test]
    fn clipping_and_wrapping_respect_the_row_width() {
        let wide = "a".repeat(200);
        let clipped = clip_to_width(&wide, 60, 1);
        assert!(clipped.ends_with("..."));
        assert!(text_width(&clipped, 1) <= 60);
        let lines = wrap_lines("one two three four five six seven eight", 40, 1, 2);
        assert_eq!(lines.len(), 2);
        assert!(lines.iter().all(|line| text_width(line, 1) <= 40));
        assert!(wrap_lines("", 40, 1, 2).is_empty());
    }

    /// A packed atlas with one named binding per `key`, all distinct so a wrong
    /// lookup samples the wrong UV rectangle instead of passing silently.
    fn named_atlas(keys: &[&str]) -> crate::draw::GuiSpriteAtlas {
        let mut atlas =
            crate::draw::GuiSpriteAtlas::from_packed(16, 16, vec![0; 16 * 16 * 4], Vec::new());
        for (index, key) in keys.iter().enumerate() {
            let top = (index % 16) as f32 / 16.0;
            atlas.insert_named_sprite(
                *key,
                crate::draw::GuiSpriteEntry {
                    uv_min: [0.0, top],
                    uv_max: [0.5, top + 0.0625],
                    width: 16,
                    height: 16,
                    nine_slice_border: [0; 4],
                },
            );
        }
        atlas
    }

    /// The packed `@gui_uv` command a named sprite paints as.
    fn uv_rects(list: &UiDrawList) -> Vec<(UiRect, String)> {
        list.commands
            .iter()
            .filter_map(|command| match command {
                UiCommand::ItemIcon { rect, item_id } if item_id.starts_with("@gui_uv:") => {
                    Some((*rect, item_id.clone()))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_in_world_backdrop_is_the_transparent_gradient_scrim() {
        let (width, height) = (1920.0, 1080.0);
        let mut state = state();
        state.set_in_world(true);
        let frame = state.frame(width, height);
        let atlas = named_atlas(&[
            INWORLD_MENU_LIST_BACKGROUND_SPRITE,
            INWORLD_HEADER_SEPARATOR_SPRITE,
            INWORLD_FOOTER_SEPARATOR_SPRITE,
        ]);
        let mut list = UiDrawList::new();
        state.render_with_atlas(width, height, UiLang::En, Some(&atlas), &mut list);
        // `renderMenuBackground` never runs in world: no title-screen sprite.
        assert!(
            !list.commands.iter().any(|command| matches!(
                command,
                UiCommand::Sprite { sprite, .. }
                    if *sprite == megu_core::ui_contract::SpriteId::MenuBackground
            )),
            "the title-screen menu backdrop must not paint in world"
        );
        // `renderTransparentBackground` scrim: `#101010`, alpha 0xC0 → 0xD0,
        // tiling the whole frame with no gap and no overlap.
        let bands: Vec<(UiRect, UiColor)> = list
            .commands
            .iter()
            .filter_map(|command| match command {
                UiCommand::FillRect { rect, color }
                    if color.r == 16 && color.g == 16 && color.b == 16 =>
                {
                    Some((*rect, *color))
                }
                _ => None,
            })
            .collect();
        assert!(bands.len() >= 2, "one band per alpha step: {:?}", bands);
        let mut y = frame.whole().y;
        for (rect, _) in &bands {
            assert_eq!(rect.y, y, "bands must tile the frame");
            y = rect.bottom();
        }
        assert_eq!(y, frame.whole().bottom());
        assert!(
            bands.iter().all(|(rect, _)| rect.w == frame.whole().w),
            "the scrim spans the full width"
        );
        assert_eq!(bands.first().expect("first band").1.a, INWORLD_SCRIM_TOP.3);
        assert_eq!(bands.last().expect("last band").1.a, INWORLD_SCRIM_BOTTOM.3);
        // The two list columns and their rules use the in-world sprites.
        let painted = uv_rects(&list);
        for column_x in [frame.left_x(), frame.right_x()] {
            for expected in [
                frame.column_rect(column_x),
                frame.header_separator(column_x),
                frame.footer_separator(column_x),
            ] {
                assert!(
                    painted.iter().any(|(rect, _)| *rect == expected),
                    "missing in-world chrome at {expected:?}"
                );
            }
        }
    }

    #[test]
    fn the_title_screen_backdrop_stays_the_menu_family() {
        let (width, height) = (1920.0, 1080.0);
        let state = state();
        let frame = state.frame(width, height);
        let atlas = named_atlas(&[
            INWORLD_MENU_LIST_BACKGROUND_SPRITE,
            INWORLD_HEADER_SEPARATOR_SPRITE,
            INWORLD_FOOTER_SEPARATOR_SPRITE,
        ]);
        let mut list = UiDrawList::new();
        state.render_with_atlas(width, height, UiLang::En, Some(&atlas), &mut list);
        assert_eq!(
            list.commands.first(),
            Some(&UiCommand::FillGradient {
                rect: frame.whole(),
                top: UiColor::rgba(16, 16, 16, 192),
                bottom: UiColor::rgba(16, 16, 16, 208),
                layer: crate::draw::UiRenderLayer::Gui,
            }),
            "the title screen keeps Vanilla renderTransparentBackground gradient scrim"
        );
        assert!(
            uv_rects(&list).is_empty(),
            "no in-world sprite may paint on the title screen"
        );
    }

    #[test]
    fn pack_icons_paint_the_unknown_pack_placeholder_instead_of_a_blank_cell() {
        let (width, height) = (1920.0, 1080.0);
        let mut state = state();
        // "Alpha" carries its own packed icon; the other two wrap the slot.
        state.available[0].icon_sprite_key = Some("pack_icon/file/alpha.zip".to_owned());
        let atlas = named_atlas(&["pack_icon/file/alpha.zip", UNKNOWN_PACK_SPRITE_KEY]);
        let frame = state.frame(width, height);
        let mut list = UiDrawList::new();
        state.render_with_atlas(width, height, UiLang::En, Some(&atlas), &mut list);
        let icons: Vec<UiRect> = uv_rects(&list).into_iter().map(|(rect, _)| rect).collect();
        let icon_cell = |page: usize| {
            let row = frame.row_rect(frame.left_x(), page);
            UiRect::new(
                row.x,
                row.y,
                frame.px(ICON_BOX).max(1) as u32,
                frame.px(ICON_BOX).max(1) as u32,
            )
        };
        for page in 0..state.available.len() {
            let cell = icon_cell(page);
            assert!(
                icons.contains(&cell),
                "row {page} must paint a real atlas icon at {cell:?}"
            );
            assert!(
                !list.commands.iter().any(|command| matches!(
                    command,
                    UiCommand::FillRect { rect, color } if *rect == cell && *color == palette::PANEL
                )),
                "row {page} must not fall back to the blank grey cell"
            );
        }
    }

    /// `Done` follows the live pointer: a screen reopened with the pointer
    /// elsewhere must not keep the latched hover skin.
    #[test]
    fn footer_highlight_follows_the_pointer_not_a_latched_hover() {
        let (width, height) = (1920.0, 1080.0);
        let mut state = state();
        let (open_folder, done) = state.frame(width, height).footer();
        // The stale latch the bug report describes: `hovered == Done` while the
        // pointer is nowhere near it.
        state.hovered = Some(PackHit::Done);
        state.pointer = Some((2.0, 2.0));
        let mut list = UiDrawList::new();
        state.render(width, height, UiLang::En, &mut list);
        let button_color = |rect: UiRect, list: &UiDrawList| {
            list.commands.iter().find_map(|command| match command {
                UiCommand::FillRect {
                    rect: painted,
                    color,
                } if *painted == rect => Some(*color),
                _ => None,
            })
        };
        assert_eq!(button_color(done, &list), Some(palette::BUTTON));
        assert_eq!(button_color(open_folder, &list), Some(palette::BUTTON));

        // With the pointer over `Done` it highlights, and only it.
        state.hover_at((done.x + 3) as f32, (done.y + 3) as f32, width, height);
        let mut hovered = UiDrawList::new();
        state.render(width, height, UiLang::En, &mut hovered);
        assert_eq!(button_color(done, &hovered), Some(palette::BUTTON_HOVER));
        assert_eq!(button_color(open_folder, &hovered), Some(palette::BUTTON));
    }
}
