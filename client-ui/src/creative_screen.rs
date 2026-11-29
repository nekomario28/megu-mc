// SPDX-License-Identifier: LGPL-3.0-or-later
//! Standalone creative inventory model and deterministic renderer.
//!
//! The screen's tab contents come from a [`CreativeCatalog`], which is
//! classified from the registry a host loaded (`set_creative_registry_catalog`)
//! or from a generated artifact's `creative_tabs` section — the module carries no
//! copy of the vanilla registry. Host-supplied inventory stacks may still be
//! layered in through [`CreativeInventoryState::set_items`] for legacy embedders,
//! and [`CreativeCatalog::builtin`] keeps a default state browsable with no
//! synchronized inventory contents. All visible geometry is exposed through
//! shared rectangle accessors so rendering and hit-testing can never drift.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, OnceLock, RwLock};

use megu_core::json::{parse_json_with_limits, JsonLimits, JsonValue};

use crate::container_screen::GuiSpace;
use crate::draw::{palette, text_width, UiColor, UiDrawList, UiRect};
use crate::vanilla_metrics as vm;

/// Vanilla creative panel width (`195`).
pub const CREATIVE_PANEL_W: i32 = vm::CREATIVE_IMAGE_W;
/// Vanilla creative panel height (`136`).
pub const CREATIVE_PANEL_H: i32 = vm::CREATIVE_IMAGE_H;
const SLOT: i32 = vm::CREATIVE_SLOT;
const GRID_COLS: usize = vm::CREATIVE_GRID_COLS;
const GRID_ROWS: usize = vm::CREATIVE_GRID_ROWS;
const GRID_VISIBLE: usize = GRID_COLS * GRID_ROWS;
const GRID_X: i32 = vm::CREATIVE_GRID_X;
const GRID_Y: i32 = vm::CREATIVE_GRID_Y;
const HOTBAR_X: i32 = vm::CREATIVE_HOTBAR_X;
const HOTBAR_Y: i32 = vm::CREATIVE_HOTBAR_Y;
/// The search field lives in the panel's free top strip, directly above
/// the item grid.
const SEARCH_Y: i32 = 2;
const SEARCH_W: i32 = 152;
const SEARCH_H: i32 = 14;
/// Tab chips hang above the panel exactly like vanilla's tab strip.
const TAB_ROW_Y: i32 = -20;
const TAB_W: i32 = 16;
const TAB_H: i32 = 15;
/// Destroy-item well, right of the hotbar row (`173..191` inside 195).
const TRASH_X: i32 = 173;
/// Scroll track between the grid and the panel's right edge.
const SCROLL_X: i32 = 174;
const SCROLL_W: i32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreativeTab {
    BuildingBlocks,
    ColoredBlocks,
    NaturalBlocks,
    FunctionalBlocks,
    Redstone,
    ToolsUtilities,
    Combat,
    FoodDrinks,
    Ingredients,
    Search,
    SurvivalInventory,
}

impl CreativeTab {
    pub const ALL: [Self; 11] = [
        Self::BuildingBlocks,
        Self::ColoredBlocks,
        Self::NaturalBlocks,
        Self::FunctionalBlocks,
        Self::Redstone,
        Self::ToolsUtilities,
        Self::Combat,
        Self::FoodDrinks,
        Self::Ingredients,
        Self::Search,
        Self::SurvivalInventory,
    ];
    pub const fn label(self) -> &'static str {
        match self {
            Self::BuildingBlocks => "Building Blocks",
            Self::ColoredBlocks => "Colored Blocks",
            Self::NaturalBlocks => "Natural Blocks",
            Self::FunctionalBlocks => "Functional Blocks",
            Self::Redstone => "Redstone Blocks",
            Self::ToolsUtilities => "Tools & Utilities",
            Self::Combat => "Combat",
            Self::FoodDrinks => "Food & Drinks",
            Self::Ingredients => "Ingredients",
            Self::Search => "Search",
            Self::SurvivalInventory => "Survival Inventory",
        }
    }

    /// Snake-case key of the tab, the spelling a generated artifact uses.
    pub const fn key(self) -> &'static str {
        match self {
            Self::BuildingBlocks => "building_blocks",
            Self::ColoredBlocks => "colored_blocks",
            Self::NaturalBlocks => "natural_blocks",
            Self::FunctionalBlocks => "functional_blocks",
            Self::Redstone => "redstone_blocks",
            Self::ToolsUtilities => "tools_utilities",
            Self::Combat => "combat",
            Self::FoodDrinks => "food_drinks",
            Self::Ingredients => "ingredients",
            Self::Search => "search",
            Self::SurvivalInventory => "survival_inventory",
        }
    }

    /// The tab a snake-case key or its label names, so a `creative_tabs`
    /// artifact can spell tabs either way.
    pub fn from_key(key: &str) -> Option<Self> {
        let mut canonical = String::with_capacity(key.len());
        for part in key
            .to_lowercase()
            .split(|ch: char| !ch.is_ascii_alphanumeric())
            .filter(|part| !part.is_empty())
        {
            if !canonical.is_empty() {
                canonical.push('_');
            }
            canonical.push_str(part);
        }
        Self::ALL
            .into_iter()
            .find(|tab| tab.key() == canonical || tab.label() == key)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreativeItem {
    pub item_id: i32,
    pub name: String,
    pub count: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CreativeInventoryAction {
    SetCreativeSlot { slot: i16, item_id: i32, count: i32 },
    ClearSlot { slot: i16 },
    Close,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CatalogEntry {
    tab: CreativeTab,
    item: CreativeItem,
}

#[derive(Clone, Debug)]
pub struct CreativeInventoryState {
    pub tab: CreativeTab,
    /// Host-supplied legacy/inventory entries. Calling [`set_items`] makes
    /// this list replace the tab catalog for compatibility with the original
    /// host adapter; the default state uses [`creative_catalog`].
    pub items: Vec<CreativeItem>,
    pub search: String,
    /// First catalog row currently visible.
    pub scroll: usize,
    pub hotbar: [Option<CreativeItem>; 9],
    /// Unlimited creative stack currently carried by the pointer.
    pub carried: Option<CreativeItem>,
    /// Whether typed characters edit the live search query.
    pub search_focused: bool,
    catalog: Arc<CreativeCatalog>,
    external_catalog: bool,
}

impl Default for CreativeInventoryState {
    fn default() -> Self {
        Self {
            tab: CreativeTab::BuildingBlocks,
            items: Vec::new(),
            search: String::new(),
            scroll: 0,
            hotbar: Default::default(),
            carried: None,
            search_focused: false,
            catalog: creative_catalog(),
            external_catalog: false,
        }
    }
}

impl CreativeInventoryState {
    /// Replace the catalog with host-supplied stacks (the original adapter
    /// contract). New hosts can ignore this method entirely: [`Default`] already
    /// carries a browsable catalog.
    pub fn set_items(&mut self, items: Vec<CreativeItem>) {
        self.items = items;
        self.external_catalog = true;
        self.scroll = 0;
    }

    /// Restore the built-in catalog after a host-supplied list was installed.
    pub fn use_builtin_catalog(&mut self) {
        self.external_catalog = false;
        self.items.clear();
        self.scroll = 0;
    }

    /// The catalog this state browses.
    pub fn catalog(&self) -> &CreativeCatalog {
        &self.catalog
    }

    /// Browse a specific catalog instead of the installed one — the seam a host
    /// uses when it already holds the classified catalog.
    pub fn set_catalog(&mut self, catalog: CreativeCatalog) {
        self.catalog = Arc::new(catalog);
        self.external_catalog = false;
        self.scroll = 0;
    }

    pub fn filtered_items(&self) -> impl Iterator<Item = &CreativeItem> {
        let q = self.search.to_lowercase();
        let tab = self.tab;
        let external = self.external_catalog;
        let dedupe_search = !external && tab == CreativeTab::Search;
        let mut seen_search_items = BTreeSet::new();
        let builtin = self
            .catalog
            .entries
            .iter()
            .filter(move |entry| {
                !external && tab != CreativeTab::SurvivalInventory
                    && (tab == CreativeTab::Search || entry.tab == tab)
            })
            // Items such as ender pearls legitimately appear in multiple
            // Vanilla tabs; Search is a union view and must not duplicate them.
            .filter(move |entry| !dedupe_search || seen_search_items.insert(entry.item.name.as_str()))
            .map(|entry| &entry.item);
        let custom = self
            .items
            .iter()
            .filter(move |_| external || tab == CreativeTab::SurvivalInventory);
        builtin
            .chain(custom)
            .filter(move |item| q.is_empty() || item.name.to_lowercase().contains(&q))
    }

    /// Number of rows needed by the current filtered catalog.
    pub fn filtered_row_count(&self) -> usize {
        self.filtered_items().count().div_ceil(GRID_COLS)
    }

    pub fn set_search(&mut self, text: impl Into<String>) {
        self.search = text.into();
        self.scroll = 0;
    }

    pub fn type_search_char(&mut self, ch: char) {
        if ch.is_control() {
            return;
        }
        self.search_focused = true;
        self.search.push(ch);
        self.scroll = 0;
    }

    pub fn search_backspace(&mut self) {
        self.search.pop();
        self.scroll = 0;
    }

    /// Scroll by whole catalog rows, clamped to the valid row window.
    pub fn scroll_by(&mut self, rows: i32) {
        let max_row = self.filtered_row_count().saturating_sub(GRID_ROWS);
        self.scroll = (self.scroll as i64 + i64::from(rows)).clamp(0, max_row as i64) as usize;
    }

    /// Centered panel rectangle for a viewport.
    pub fn panel_rect(&self, viewport_w: u32, viewport_h: u32) -> UiRect {
        UiRect::new(
            (viewport_w as i32 - CREATIVE_PANEL_W) / 2,
            (viewport_h as i32 - CREATIVE_PANEL_H) / 2,
            CREATIVE_PANEL_W as u32,
            CREATIVE_PANEL_H as u32,
        )
    }

    pub fn tab_rect(&self, tab: CreativeTab, viewport_w: u32, viewport_h: u32) -> Option<UiRect> {
        let index = CreativeTab::ALL.iter().position(|t| *t == tab)?;
        let panel = self.panel_rect(viewport_w, viewport_h);
        Some(UiRect::new(
            panel.x + 4 + index as i32 * 17,
            (panel.y + TAB_ROW_Y).max(0),
            TAB_W as u32,
            TAB_H as u32,
        ))
    }

    /// Rectangle of one visible catalog grid cell (`0..44`). These are the
    /// same rectangles emitted by [`render`](Self::render) and consumed by
    /// [`hit_test`](Self::hit_test).
    pub fn catalog_slot_rect(&self, index: usize, viewport_w: u32, viewport_h: u32) -> Option<UiRect> {
        if index >= GRID_VISIBLE {
            return None;
        }
        let panel = self.panel_rect(viewport_w, viewport_h);
        Some(UiRect::new(
            panel.x + GRID_X + (index % GRID_COLS) as i32 * SLOT,
            panel.y + GRID_Y + (index / GRID_COLS) as i32 * SLOT,
            SLOT as u32,
            SLOT as u32,
        ))
    }

    /// Rectangle of hotbar slot `0..=8` (player-menu slots `36..=44`).
    pub fn hotbar_slot_rect(&self, slot: u8, viewport_w: u32, viewport_h: u32) -> Option<UiRect> {
        if slot > 8 {
            return None;
        }
        let panel = self.panel_rect(viewport_w, viewport_h);
        Some(UiRect::new(
            panel.x + HOTBAR_X + i32::from(slot) * SLOT,
            panel.y + HOTBAR_Y,
            SLOT as u32,
            SLOT as u32,
        ))
    }

    /// Trash rectangle. It is deliberately to the right of hotbar slot 8:
    /// unlike the pre-fix layout, the two hit regions cannot overlap.
    pub fn trash_slot_rect(&self, viewport_w: u32, viewport_h: u32) -> UiRect {
        let panel = self.panel_rect(viewport_w, viewport_h);
        UiRect::new(
            panel.x + TRASH_X,
            panel.y + HOTBAR_Y,
            SLOT as u32,
            SLOT as u32,
        )
    }

    pub fn search_box_rect(&self, viewport_w: u32, viewport_h: u32) -> UiRect {
        let panel = self.panel_rect(viewport_w, viewport_h);
        UiRect::new(
            panel.x + GRID_X,
            panel.y + SEARCH_Y,
            SEARCH_W as u32,
            SEARCH_H as u32,
        )
    }

    /// Hit-test through exactly the same rectangle accessors used for drawing.
    pub fn hit_test(&self, x: i32, y: i32, viewport_w: u32, viewport_h: u32) -> Option<CreativeClick> {
        for tab in CreativeTab::ALL {
            if self.tab_rect(tab, viewport_w, viewport_h).is_some_and(|r| r.contains(x, y)) {
                return Some(CreativeClick::Tab(tab));
            }
        }
        if self.search_box_rect(viewport_w, viewport_h).contains(x, y) {
            return Some(CreativeClick::SearchBox);
        }
        for i in 0..GRID_VISIBLE {
            if self.catalog_slot_rect(i, viewport_w, viewport_h).is_some_and(|r| r.contains(x, y)) {
                return Some(CreativeClick::Item(i));
            }
        }
        if self.trash_slot_rect(viewport_w, viewport_h).contains(x, y) {
            return Some(CreativeClick::Trash);
        }
        for slot in 0..=8u8 {
            if self.hotbar_slot_rect(slot, viewport_w, viewport_h).is_some_and(|r| r.contains(x, y)) {
                return Some(CreativeClick::Hotbar(slot));
            }
        }
        let panel = self.panel_rect(viewport_w, viewport_h);
        if panel.contains(x, y) && x >= panel.right() - 12 && y <= panel.y + 20 {
            return Some(CreativeClick::Close);
        }
        None
    }

    /// Click a visible item (0-based visible grid index), hotbar slot,
    /// trash, search box, or close control.
    pub fn click(&mut self, target: CreativeClick) -> Option<CreativeInventoryAction> {
        match target {
            CreativeClick::Item(i) => {
                let absolute = self.scroll * GRID_COLS + i;
                let item = self.filtered_items().nth(absolute)?.clone();
                self.carried = Some(item.clone());
                // Legacy externally supplied item lists historically emitted
                // the carried-stack packet immediately. Keep that adapter
                // behavior while the built-in catalog correctly performs a
                // local pick first and assigns a real hotbar slot on the
                // following click.
                self.external_catalog.then_some(CreativeInventoryAction::SetCreativeSlot {
                    slot: -1,
                    item_id: item.item_id,
                    count: item.count,
                })
            }
            CreativeClick::Hotbar(i) if i < 9 => {
                let slot = 36 + i as i16;
                if let Some(item) = self.carried.take() {
                    let count = item.count.max(1);
                    self.hotbar[i as usize] = Some(CreativeItem {
                        item_id: item.item_id,
                        name: item.name,
                        count,
                    });
                    return Some(CreativeInventoryAction::SetCreativeSlot {
                        slot,
                        item_id: item.item_id,
                        count,
                    });
                }
                match self.hotbar[i as usize].as_ref() {
                    Some(item) => Some(CreativeInventoryAction::SetCreativeSlot {
                        slot,
                        item_id: item.item_id,
                        count: item.count,
                    }),
                    None => Some(CreativeInventoryAction::ClearSlot { slot }),
                }
            }
            CreativeClick::Trash => {
                self.carried = None;
                Some(CreativeInventoryAction::ClearSlot { slot: -1 })
            }
            CreativeClick::Close => Some(CreativeInventoryAction::Close),
            CreativeClick::Tab(tab) => {
                self.tab = tab;
                self.scroll = 0;
                self.search_focused = tab == CreativeTab::Search;
                None
            }
            CreativeClick::SearchBox => {
                self.search_focused = true;
                None
            }
            _ => None,
        }
    }

    pub fn render(&self, w: u32, h: u32, out: &mut UiDrawList) {
        let panel = self.panel_rect(w, h);
        out.fill_rect(UiRect::new(0, 0, w, h), UiColor::rgba(0, 0, 0, 120));
        out.fill_rect(panel, palette::PANEL);
        out.border_rect(panel, palette::PANEL_BORDER, 1);

        for tab in CreativeTab::ALL {
            let Some(r) = self.tab_rect(tab, w, h) else { continue };
            let active = tab == self.tab;
            out.fill_rect(r, if active { palette::ACCENT } else { palette::BUTTON });
            out.border_rect(r, palette::PANEL_BORDER, 1);
            let short = match tab {
                CreativeTab::BuildingBlocks => "B",
                CreativeTab::ColoredBlocks => "C",
                CreativeTab::NaturalBlocks => "N",
                CreativeTab::FunctionalBlocks => "F",
                CreativeTab::Redstone => "R",
                CreativeTab::ToolsUtilities => "T",
                CreativeTab::Combat => "X",
                CreativeTab::FoodDrinks => "D",
                CreativeTab::Ingredients => "I",
                CreativeTab::Search => "?",
                CreativeTab::SurvivalInventory => "S",
            };
            out.text(r.x + 4, r.y + 4, 1, palette::TEXT, short);
        }

        let items: Vec<_> = self
            .filtered_items()
            .skip(self.scroll * GRID_COLS)
            .take(GRID_VISIBLE)
            .collect();
        for (i, item) in items.iter().enumerate() {
            let Some(r) = self.catalog_slot_rect(i, w, h) else { continue };
            out.fill_rect(r, palette::SLOT);
            out.border_rect(r, palette::PANEL_BORDER, 1);
            if item.name.contains(':') {
                out.item_icon_str(UiRect::new(r.x + 1, r.y + 1, 16, 16), &item.name);
            } else {
                out.text(
                    r.x + 4,
                    r.y + 5,
                    1,
                    palette::TEXT,
                    item.name.chars().next().unwrap_or('?').to_string(),
                );
            }
            if item.count > 1 {
                let count = item.count.to_string();
                out.text(
                    r.right() - 2 - text_width(&count, 1) as i32,
                    r.bottom() - 9,
                    1,
                    palette::TEXT,
                    count,
                );
            }
        }

        for slot in 0..=8u8 {
            let Some(r) = self.hotbar_slot_rect(slot, w, h) else { continue };
            out.fill_rect(r, palette::SLOT);
            out.border_rect(r, palette::PANEL_BORDER, 1);
            if let Some(item) = &self.hotbar[slot as usize] {
                if item.name.contains(':') {
                    out.item_icon_str(UiRect::new(r.x + 1, r.y + 1, 16, 16), &item.name);
                } else {
                    out.text(r.x + 4, r.y + 5, 1, palette::TEXT, item.name.chars().next().unwrap_or('?').to_string());
                }
            }
        }
        let trash = self.trash_slot_rect(w, h);
        out.fill_rect(trash, palette::DANGER);
        out.border_rect(trash, palette::PANEL_BORDER, 1);
        out.text(trash.x + 5, trash.y + 5, 1, palette::TEXT, "X");

        let search = self.search_box_rect(w, h);
        out.fill_rect(search, if self.search_focused { palette::SLOT } else { palette::BUTTON_DISABLED });
        out.border_rect(search, if self.search_focused { palette::ACCENT } else { palette::PANEL_BORDER }, 1);
        let mut query = self.search.clone();
        if self.search_focused {
            query.push('_');
        }
        if query.is_empty() {
            query.push_str("Search");
        }
        out.text(search.x + 4, search.y + 3, 1, palette::TEXT, query);

        let track_h = GRID_ROWS as i32 * SLOT;
        let track = UiRect::new(
            panel.x + SCROLL_X,
            panel.y + GRID_Y,
            SCROLL_W as u32,
            track_h as u32,
        );
        out.fill_rect(track, palette::BUTTON_DISABLED);
        let max_row = self.filtered_row_count().saturating_sub(GRID_ROWS).max(1);
        let span = (track_h - 14).max(1) as usize;
        let thumb_y = panel.y + GRID_Y + (self.scroll * span / max_row) as i32;
        out.fill_rect(
            UiRect::new(panel.x + SCROLL_X, thumb_y, SCROLL_W as u32, 14),
            palette::BUTTON,
        );

        if let Some(item) = &self.carried {
            let r = UiRect::new(panel.right() - 24, panel.bottom() - 24, 18, 18);
            out.border_rect(r, palette::BUTTON_BORDER_HOVER, 1);
            out.item_icon_str(UiRect::new(r.x + 1, r.y + 1, 16, 16), &item.name);
        }
    }

    /// [`Self::render`] projected to device pixels through the coordinate
    /// owner. `w`/`h` are GUI units — the framebuffer never reaches this
    /// painter.
    pub fn render_device(&self, space: GuiSpace, out: &mut UiDrawList) {
        let mut gui = UiDrawList::new();
        let (w, h) = space.logical_size();
        self.render(w, h, &mut gui);
        space.project(gui, out);
    }

    /// [`Self::hit_test`] with the physical pointer, so the tab/slot a click
    /// lands on is the rectangle the same painter drew.
    pub fn hit_test_device(
        &self,
        space: GuiSpace,
        x: i32,
        y: i32,
    ) -> Option<CreativeClick> {
        let (lx, ly) = space.to_logical_point(x, y);
        let (w, h) = space.logical_size();
        self.hit_test(lx, ly, w, h)
    }

    /// The centered panel in device pixels, for hosts that dock chrome beside
    /// it without re-deriving the centering.
    pub fn panel_rect_device(&self, space: GuiSpace) -> UiRect {
        let (w, h) = space.logical_size();
        space.to_device_rect(self.panel_rect(w, h))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreativeClick {
    Item(usize),
    Hotbar(u8),
    Trash,
    Close,
    Tab(CreativeTab),
    SearchBox,
}

/// One row of a loaded registry: the canonical `namespace:path` name and the
/// numeric id that name holds in that registry.
///
/// The creative catalog never carries its own copy of the vanilla registry. A
/// host fills these rows from the protocol table it loaded (Protocol 767
/// `minecraft:block` and `minecraft:item`) or from the registries the server
/// synchronized on login, then hands them over through
/// [`set_creative_registry_catalog`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegistryEntry {
    pub name: String,
    pub id: i32,
}

impl RegistryEntry {
    pub fn new(name: impl Into<String>, id: i32) -> Self {
        Self {
            name: name.into(),
            id,
        }
    }
}

/// The creative inventory's contents: one entry per item, tagged with the tab it
/// belongs to.
///
/// Vanilla's own tab split is jar data and this tree has no extractor for it
/// yet, so a catalog always comes from one of two data paths:
///
/// * [`CreativeCatalog::from_json`] reads an authoritative `creative_tabs`
///   section when a generated artifact carries one, and
///   [`CreativeCatalog::from_assets_dir`] discovers it on disk.
/// * [`CreativeCatalog::from_registries`] classifies the names a host loaded,
///   structurally: block items by their block shape, plain items by their use
///   family.
///
/// [`CreativeCatalog::builtin`] is the standalone fallback — the minimum the UI
/// contract pins — never a hand-written copy of the registry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CreativeCatalog {
    entries: Vec<CatalogEntry>,
}

impl CreativeCatalog {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: Vec::with_capacity(capacity),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Append one item to `tab`. The id and count are the caller's facts.
    pub fn push(&mut self, tab: CreativeTab, name: impl Into<String>, item_id: i32, count: i32) {
        self.entries.push(CatalogEntry {
            tab,
            item: CreativeItem {
                item_id,
                name: name.into(),
                count,
            },
        });
    }

    /// Every catalog item, in catalog order.
    pub fn items(&self) -> impl Iterator<Item = &CreativeItem> + '_ {
        self.entries.iter().map(|entry| &entry.item)
    }

    /// The items assigned to one tab, in catalog order.
    pub fn tab_items(&self, tab: CreativeTab) -> impl Iterator<Item = &CreativeItem> + '_ {
        self.entries
            .iter()
            .filter(move |entry| entry.tab == tab)
            .map(|entry| &entry.item)
    }

    /// The tab one item landed in, when the catalog carries it.
    pub fn tab_of(&self, name: &str) -> Option<CreativeTab> {
        self.entries
            .iter()
            .find(|entry| entry.item.name == name)
            .map(|entry| entry.tab)
    }

    /// Classify a loaded registry snapshot into the vanilla tabs.
    ///
    /// `items` are the creative rows: the item registry carries the wire ids a
    /// creative slot packet needs, and `blocks` only decides which of those rows
    /// are block items. With no item registry the block registry is projected
    /// instead, which is browse-only — a block id is not an item id.
    pub fn from_registries(blocks: &[RegistryEntry], items: &[RegistryEntry]) -> Self {
        let block_paths: BTreeSet<&str> = blocks
            .iter()
            .map(|entry| registry_path(&entry.name))
            .collect();
        let source: Vec<(&str, i32, bool)> = if items.is_empty() {
            blocks
                .iter()
                .map(|entry| (entry.name.as_str(), entry.id, true))
                .collect()
        } else {
            items
                .iter()
                .map(|entry| {
                    (
                        entry.name.as_str(),
                        entry.id,
                        block_paths.contains(registry_path(&entry.name)),
                    )
                })
                .collect()
        };
        let classifier = TabClassifier::from_names(
            blocks
                .iter()
                .chain(items.iter())
                .map(|entry| registry_path(&entry.name)),
        );
        let mut catalog = Self::with_capacity(source.len());
        for (name, item_id, is_block) in source {
            let Some(tab) = CreativeTab::classify(&classifier, registry_path(name), is_block) else {
                continue;
            };
            catalog.push(tab, name.to_string(), item_id, creative_count(name));
        }
        catalog
    }

    /// Read a generated artifact and pick up its `creative_tabs` section.
    ///
    /// The section is either an object keyed by tab (`{"building_blocks":
    /// [{"name": "minecraft:oak_planks", "id": 36}]}`) or a flat array whose rows
    /// carry a `tab` field. `None` when the artifact has no such section, so an
    /// extractor that does not split tabs yet reads as "no data" rather than as
    /// an empty catalog.
    pub fn from_json(json: &str) -> Option<Self> {
        let value = parse_json_with_limits(json, JsonLimits::default(), false).ok()?;
        Self::from_json_value(&value)
    }

    fn from_json_value(value: &JsonValue) -> Option<Self> {
        let JsonValue::Object(members) = value else {
            return None;
        };
        let section = members
            .iter()
            .find(|(key, _)| key.as_str() == CREATIVE_TABS_SECTION)
            .map(|(_, value)| value)?;
        let mut catalog = Self::new();
        match section {
            JsonValue::Object(tabs) => {
                for (tab_key, rows) in tabs {
                    let Some(tab) = CreativeTab::from_key(tab_key) else {
                        continue;
                    };
                    let JsonValue::Array(rows) = rows else {
                        continue;
                    };
                    for row in rows {
                        let Some((name, item_id, count)) = json_entry(row) else {
                            continue;
                        };
                        let count = count.unwrap_or_else(|| creative_count(&name));
                        catalog.push(tab, name, item_id, count);
                    }
                }
            }
            JsonValue::Array(rows) => {
                for row in rows {
                    let Some((name, item_id, count)) = json_entry(row) else {
                        continue;
                    };
                    let Some(tab) = json_entry_tab(row) else {
                        continue;
                    };
                    let count = count.unwrap_or_else(|| creative_count(&name));
                    catalog.push(tab, name, item_id, count);
                }
            }
            _ => return None,
        }
        (!catalog.is_empty()).then_some(catalog)
    }

    /// The first of the generated vanilla artifacts in `dir` that carries a
    /// `creative_tabs` section, classified into a catalog.
    ///
    /// The artifact that ships today has no such section — the tab split is not
    /// extracted yet — so this returns `None` and callers fall back to
    /// [`CreativeCatalog::from_registries`] with the registries they already
    /// loaded.
    pub fn from_assets_dir(dir: impl AsRef<Path>) -> Option<Self> {
        let dir = dir.as_ref();
        for artifact in CREATIVE_TABS_ARTIFACTS {
            let Ok(text) = std::fs::read_to_string(dir.join(*artifact)) else {
                continue;
            };
            if let Some(catalog) = Self::from_json(&text) {
                return Some(catalog);
            }
        }
        None
    }

    /// The standalone catalog: the minimum entries the UI contract pins, each
    /// classified by the same structural rules a loaded registry goes through.
    ///
    /// This is a fallback, not a registry copy. The numeric item ids cannot be
    /// derived from any artifact in this tree — the item registry only exists as
    /// the wire table (`megu-proto`'s Protocol 767 names), which this
    /// zero-dependency crate cannot link — so a standalone state carries the few
    /// ids its tests pin and every embedded client replaces them through
    /// [`set_creative_registry_catalog`].
    pub fn builtin() -> Self {
        let classifier = TabClassifier::from_names(BUILTIN_SEED.iter().map(|(name, ..)| *name));
        let mut catalog = Self::with_capacity(BUILTIN_SEED.len());
        for (name, item_id, is_block) in BUILTIN_SEED {
            let Some(tab) = CreativeTab::classify(&classifier, registry_path(name), *is_block) else {
                continue;
            };
            catalog.push(tab, *name, *item_id, creative_count(name));
        }
        catalog
    }
}

/// Process-wide catalog installed by the embedding client.
static INSTALLED_CATALOG: RwLock<Option<Arc<CreativeCatalog>>> = RwLock::new(None);
/// Standalone fallback, built once on first use.
static BUILTIN_CATALOG: OnceLock<Arc<CreativeCatalog>> = OnceLock::new();

/// Install the catalog every later [`CreativeInventoryState::default`] starts
/// from; the embedding client calls this once its item registry is loaded.
pub fn set_creative_catalog(catalog: CreativeCatalog) {
    if let Ok(mut slot) = INSTALLED_CATALOG.write() {
        *slot = Some(Arc::new(catalog));
    }
}

/// Install a catalog classified from the loaded block and item registries.
pub fn set_creative_registry_catalog(blocks: &[RegistryEntry], items: &[RegistryEntry]) {
    set_creative_catalog(CreativeCatalog::from_registries(blocks, items));
}

/// Drop the installed catalog, so new states fall back to the standalone one.
pub fn clear_creative_catalog() {
    if let Ok(mut slot) = INSTALLED_CATALOG.write() {
        *slot = None;
    }
}

/// The catalog new creative states start from: the installed one when a host
/// supplied registries, else the standalone fallback.
pub fn creative_catalog() -> Arc<CreativeCatalog> {
    if let Ok(slot) = INSTALLED_CATALOG.read() {
        if let Some(catalog) = slot.as_ref() {
            return Arc::clone(catalog);
        }
    }
    Arc::clone(BUILTIN_CATALOG.get_or_init(|| Arc::new(CreativeCatalog::builtin())))
}

/// The artifact section that carries vanilla's own tab split.
const CREATIVE_TABS_SECTION: &str = "creative_tabs";
/// Generated artifacts that may carry [`CREATIVE_TABS_SECTION`].
const CREATIVE_TABS_ARTIFACTS: &[&str] = &[
    "vanilla_world_facts_1211.json",
    "vanilla_graphics_facts_1211.json",
    "blocks_1211.json",
];

/// Standalone fallback entries: `(name, item id, is_block)`. See
/// [`CreativeCatalog::builtin`] for why the ids are pinned here and nowhere else.
const BUILTIN_SEED: &[(&str, i32, bool)] = &[
    ("minecraft:stone", 1, true),
    ("minecraft:cooked_beef", 989, false),
    ("minecraft:ender_pearl", 993, false),
    ("minecraft:ender_eye", 1006, false),
];

/// How many of a stack the creative inventory hands out.
fn creative_count(name: &str) -> i32 {
    let singular = [
        "sword",
        "pickaxe",
        "axe",
        "shovel",
        "hoe",
        "helmet",
        "chestplate",
        "leggings",
        "boots",
        "trident",
        "bow",
        "crossbow",
        "shield",
        "fishing_rod",
        "flint_and_steel",
        "shears",
        "elytra",
        "saddle",
        "mace",
        "brush",
        "potion",
        "bucket",
        "boat",
        "minecart",
    ];
    if singular
        .iter()
        .any(|needle| name.ends_with(needle) || name.contains(&format!("_{needle}")))
    {
        1
    } else {
        64
    }
}

/// The `path` half of a `namespace:path` registry name.
fn registry_path(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name).trim()
}

/// Dye words read from the loaded `*_wool` family, which every coloured block
/// name starts with (`light_blue_concrete`, `red_terracotta`, ...).
struct TabClassifier {
    dyes: BTreeSet<String>,
}

impl TabClassifier {
    fn from_names<'a>(names: impl IntoIterator<Item = &'a str>) -> Self {
        let mut dyes = BTreeSet::new();
        for name in names {
            if let Some(dye) = registry_path(name).strip_suffix("_wool") {
                if !dye.is_empty() {
                    dyes.insert(dye.to_string());
                }
            }
        }
        Self { dyes }
    }

    /// Whether `path` is one dye's block in a coloured family.
    fn is_colored(&self, path: &str) -> bool {
        ends_with_family(path, COLORED_FAMILIES)
            && self.dyes.iter().any(|dye| {
                path.len() > dye.len()
                    && path.starts_with(dye.as_str())
                    && path.as_bytes()[dye.len()] == b'_'
            })
    }
}

impl CreativeTab {
    /// Structural classification of one loaded registry name.
    ///
    /// Vanilla's tab split is jar data; until its extractor exists this is the
    /// rule that turns loaded names into tabs, and it reads only the name's own
    /// shape: coloured block families, then redstone/natural/functional block
    /// vocabulary, then combat/tool/food item families, everything else
    /// building blocks or ingredients.
    fn classify(classifier: &TabClassifier, path: &str, is_block: bool) -> Option<Self> {
        if path.is_empty() || path == "air" || path.ends_with("_air") {
            return None;
        }
        let tokens: Vec<&str> = path.split('_').collect();
        if is_block {
            if classifier.is_colored(path) {
                return Some(Self::ColoredBlocks);
            }
            if words_match(&tokens, REDSTONE_WORDS) {
                return Some(Self::Redstone);
            }
            if words_match(&tokens, NATURAL_WORDS) {
                return Some(Self::NaturalBlocks);
            }
            if words_match(&tokens, FUNCTIONAL_WORDS) {
                return Some(Self::FunctionalBlocks);
            }
            return Some(Self::BuildingBlocks);
        }
        if words_match(&tokens, COMBAT_WORDS) {
            return Some(Self::Combat);
        }
        if words_match(&tokens, TOOL_WORDS) {
            return Some(Self::ToolsUtilities);
        }
        if words_match(&tokens, FOOD_WORDS) {
            return Some(Self::FoodDrinks);
        }
        Some(Self::Ingredients)
    }
}

/// Whether any `_`-separated token of the name is one of `words`.
fn words_match(tokens: &[&str], words: &str) -> bool {
    words.split(' ').any(|word| tokens.contains(&word))
}

/// Whether `path` ends with one `_`-prefixed phrase from `families`.
fn ends_with_family(path: &str, families: &str) -> bool {
    families.split(' ').any(|family| {
        path.len() > family.len()
            && path.ends_with(family)
            && path.as_bytes()[path.len() - family.len() - 1] == b'_'
    })
}

// One space-separated vocabulary string per rule keeps each family a single
// literal instead of a table of registry names: these are name *fragments* the
// classifier looks for, not ids.

/// Coloured block families, prefixed by a dye word.
const COLORED_FAMILIES: &str = "wool concrete concrete_powder terracotta glazed_terracotta \
                                stained_glass stained_glass_pane carpet bed banner shulker_box \
                                candle";
/// Redstone components.
const REDSTONE_WORDS: &str = "redstone rail piston observer hopper dispenser dropper lever \
                              repeater comparator crafter button plate wire torch tripwire \
                              target daylight";
/// Naturally generated blocks.
const NATURAL_WORDS: &str = "ore leaves log wood sapling propagule grass dirt sand gravel clay \
                             mud snow ice basalt blackstone deepslate tuff calcite amethyst \
                             coral sponge vine mushroom fungus nylium soul soil magma obsidian \
                             dripstone rooted azalea moss glow mycelium podzol";
/// Blocks a player interacts with or stores things in.
const FUNCTIONAL_WORDS: &str = "chest barrel furnace smoker anvil grindstone loom smithing \
                                stonecutter cartography fletching table cauldron beacon conduit \
                                lectern composter sign door trapdoor gate lantern campfire \
                                bookshelf shelf brewing stand enchant jar spawner skull head";
/// Weapons and armour.
const COMBAT_WORDS: &str = "sword helmet chestplate leggings boots bow arrow crossbow shield \
                            trident mace";
/// Held tools and travel items.
const TOOL_WORDS: &str = "pickaxe axe shovel hoe shears bucket rod flint compass clock map \
                          spyglass lead saddle elytra minecart boat";
/// Food and drink.
const FOOD_WORDS: &str = "apple bread cookie cake pie stew soup beef porkchop mutton chicken \
                          rabbit cod salmon carrot potato beetroot melon berries kelp honey \
                          potion milk";

/// One `creative_tabs` row: `(name, item id, explicit count)`.
fn json_entry(value: &JsonValue) -> Option<(String, i32, Option<i32>)> {
    match value {
        JsonValue::String(name) => Some((name.clone(), 0, None)),
        JsonValue::Object(fields) => {
            let mut name: Option<&str> = None;
            let mut item_id = 0;
            let mut count = None;
            for (key, value) in fields {
                match (key.as_str(), value) {
                    ("name" | "item", JsonValue::String(text)) => name = Some(text.as_str()),
                    ("id" | "item_id", JsonValue::Number(number)) => item_id = *number as i32,
                    ("count", JsonValue::Number(number)) => count = Some(*number as i32),
                    _ => {}
                }
            }
            Some((name?.to_string(), item_id, count))
        }
        _ => None,
    }
}

/// The tab of one flat `creative_tabs` row.
fn json_entry_tab(value: &JsonValue) -> Option<CreativeTab> {
    let JsonValue::Object(fields) = value else {
        return None;
    };
    fields.iter().find_map(|(key, value)| match (key.as_str(), value) {
        ("tab" | "tab_key", JsonValue::String(text)) => CreativeTab::from_key(text),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, id: i32) -> RegistryEntry {
        RegistryEntry::new(name, id)
    }

    fn state_with(catalog: CreativeCatalog) -> CreativeInventoryState {
        let mut state = CreativeInventoryState::default();
        state.set_catalog(catalog);
        state
    }

    #[test]
    fn standalone_catalog_keeps_the_vanilla_tab_names_and_seed_items() {
        let mut state = state_with(CreativeCatalog::builtin());
        assert_eq!(CreativeTab::ALL.len(), 11);
        assert_eq!(CreativeTab::BuildingBlocks.label(), "Building Blocks");
        assert_eq!(CreativeTab::ToolsUtilities.label(), "Tools & Utilities");
        assert_eq!(CreativeTab::FoodDrinks.label(), "Food & Drinks");
        assert_eq!(CreativeTab::Redstone.label(), "Redstone Blocks");

        // Building Blocks is populated without any host sync, and the first
        // slot carries the real protocol id and a full stack.
        assert_eq!(state.tab, CreativeTab::BuildingBlocks);
        let building: Vec<_> = state.filtered_items().cloned().collect();
        assert_eq!(building.len(), 1);
        assert_eq!(building[0].name, "minecraft:stone");
        assert_eq!(building[0].item_id, 1);
        assert_eq!(building[0].count, 64);

        // Search is the union of every tab, with real ids.
        let _ = state.click(CreativeClick::Tab(CreativeTab::Search));
        state.set_search("ender_eye");
        let matches: Vec<_> = state.filtered_items().cloned().collect();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].name, "minecraft:ender_eye");
        assert_eq!(matches[0].item_id, 1006);
        state.set_search("cooked_beef");
        assert_eq!(
            state.filtered_items().next().map(|item| item.item_id),
            Some(989)
        );
    }

    #[test]
    fn loaded_registries_classify_into_structural_tabs() {
        let blocks = [
            entry("minecraft:red_wool", 100),
            entry("minecraft:light_blue_wool", 101),
            entry("minecraft:light_blue_concrete", 102),
            entry("minecraft:oak_planks", 103),
            entry("minecraft:iron_ore", 104),
            entry("minecraft:chest", 105),
            entry("minecraft:redstone_wire", 106),
            entry("minecraft:red_nether_bricks", 107),
            entry("minecraft:water", 108),
        ];
        let items = [
            entry("minecraft:red_wool", 100),
            entry("minecraft:light_blue_concrete", 102),
            entry("minecraft:oak_planks", 103),
            entry("minecraft:iron_ore", 104),
            entry("minecraft:chest", 105),
            entry("minecraft:redstone_wire", 106),
            entry("minecraft:red_nether_bricks", 107),
            entry("minecraft:diamond_sword", 110),
            entry("minecraft:diamond_pickaxe", 111),
            entry("minecraft:cooked_beef", 112),
            entry("minecraft:stick", 113),
        ];
        let catalog = CreativeCatalog::from_registries(&blocks, &items);

        assert_eq!(
            catalog.tab_of("minecraft:red_wool"),
            Some(CreativeTab::ColoredBlocks)
        );
        assert_eq!(
            catalog.tab_of("minecraft:light_blue_concrete"),
            Some(CreativeTab::ColoredBlocks)
        );
        assert_eq!(
            catalog.tab_of("minecraft:oak_planks"),
            Some(CreativeTab::BuildingBlocks)
        );
        assert_eq!(
            catalog.tab_of("minecraft:red_nether_bricks"),
            Some(CreativeTab::BuildingBlocks),
            "a dye-prefixed name outside the coloured families stays a building block"
        );
        assert_eq!(
            catalog.tab_of("minecraft:iron_ore"),
            Some(CreativeTab::NaturalBlocks)
        );
        assert_eq!(
            catalog.tab_of("minecraft:chest"),
            Some(CreativeTab::FunctionalBlocks)
        );
        assert_eq!(
            catalog.tab_of("minecraft:redstone_wire"),
            Some(CreativeTab::Redstone)
        );
        assert_eq!(
            catalog.tab_of("minecraft:diamond_sword"),
            Some(CreativeTab::Combat)
        );
        assert_eq!(
            catalog.tab_of("minecraft:diamond_pickaxe"),
            Some(CreativeTab::ToolsUtilities)
        );
        assert_eq!(
            catalog.tab_of("minecraft:cooked_beef"),
            Some(CreativeTab::FoodDrinks)
        );
        assert_eq!(
            catalog.tab_of("minecraft:stick"),
            Some(CreativeTab::Ingredients)
        );
        // The item registry decides membership: a block with no item form is
        // never offered by the creative inventory.
        assert_eq!(catalog.tab_of("minecraft:water"), None);
        assert_eq!(catalog.len(), items.len());
    }

    #[test]
    fn creative_tabs_asset_section_drives_the_catalog() {
        let json = r#"{"creative_tabs": {"building_blocks": [{"name": "minecraft:oak_planks", "id": 36}], "tools_utilities": [{"name": "minecraft:diamond_pickaxe", "id": 832, "count": 1}]}}"#;
        let catalog = CreativeCatalog::from_json(json).expect("creative_tabs section");
        assert_eq!(catalog.len(), 2);
        assert_eq!(
            catalog.tab_of("minecraft:oak_planks"),
            Some(CreativeTab::BuildingBlocks)
        );
        assert_eq!(
            catalog.tab_of("minecraft:diamond_pickaxe"),
            Some(CreativeTab::ToolsUtilities)
        );
        assert_eq!(
            catalog.tab_items(CreativeTab::ToolsUtilities)
                .next()
                .map(|item| (item.item_id, item.count)),
            Some((832, 1))
        );

        // A flat row list works too, and an artifact without the section is "no
        // data" rather than an empty catalog.
        let flat = r#"{"creative_tabs": [{"tab": "food_drinks", "name": "minecraft:cooked_beef", "id": 989}]}"#;
        assert_eq!(
            CreativeCatalog::from_json(flat).and_then(|c| c.tab_of("minecraft:cooked_beef")),
            Some(CreativeTab::FoodDrinks)
        );
        assert!(CreativeCatalog::from_json(r#"{"biome_visuals": {"count": 1}}"#).is_none());
        assert!(CreativeCatalog::from_json("not json").is_none());
    }

    #[test]
    fn installed_catalog_is_the_default_for_new_states() {
        let blocks = [entry("minecraft:oak_planks", 36)];
        set_creative_registry_catalog(&blocks, &blocks);
        let state = CreativeInventoryState::default();
        assert!(state
            .catalog()
            .items()
            .any(|item| item.name == "minecraft:oak_planks" && item.item_id == 36));
        clear_creative_catalog();
        assert!(creative_catalog()
            .items()
            .any(|item| item.name == "minecraft:stone"));
    }

    #[test]
    fn search_deduplicates_items_that_sit_in_several_tabs() {
        let mut catalog = CreativeCatalog::new();
        catalog.push(CreativeTab::Ingredients, "minecraft:ender_pearl", 993, 16);
        catalog.push(CreativeTab::Combat, "minecraft:ender_pearl", 993, 16);
        let mut state = state_with(catalog);
        let _ = state.click(CreativeClick::Tab(CreativeTab::Search));
        state.set_search("ender_pearl");
        assert_eq!(state.filtered_items().count(), 1);
    }
}
