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

use crate::container_screen::{render_item_decorations, GuiSpace, ItemDecorations};
use crate::draw::{palette, GuiSpriteAtlas, UiColor, UiDrawList, UiRect};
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
/// Vanilla `fpi.init`'s search `EditBox`: `80×9` at `(82, 6)`, whose text is
/// drawn `4` px inside and vertically centred.
const SEARCH_X: i32 = 82;
const SEARCH_Y: i32 = 6;
const SEARCH_W: i32 = 80;
const SEARCH_H: i32 = 9;
const SEARCH_TEXT_INSET_X: i32 = 4;
const SEARCH_TEXT_INSET_Y: i32 = 1;
/// Vanilla `fpi` tab sprite edge (`M`/`N`) and column pitch (`27`, so adjacent
/// 26 px tabs keep a 1 px seam).
const TAB_W: i32 = 26;
const TAB_H: i32 = 32;
const TAB_PITCH: i32 = 27;
/// `fpi.<clinit>` builds seven-entry tab-sprite arrays; `Mth.clamp(column, 0, 6)`
/// selects the entry.
const TAB_COLUMNS: i32 = 7;
/// Vanilla `fpi.a(fhz, cta)` draws the top strip `28` px above the panel and the
/// bottom strip `imageHeight - 4` px below its bottom edge. Both sprites are 32
/// tall, so every tab overlaps its panel edge by exactly 4 px — the overlap the
/// selected tab is painted last to cover.
const TAB_TOP_DRAW_Y: i32 = -28;
const TAB_BOTTOM_DRAW_Y: i32 = vm::CREATIVE_IMAGE_H - 4;
/// Vanilla `fpi.c(cta)` row origin, which `fpi.a(cta, double, double)` measures
/// the `21×27` click box from (offset by 3).
const TAB_TOP_ROW_Y: i32 = -TAB_H;
const TAB_HIT_INSET: i32 = 3;
const TAB_HIT_W: i32 = 21;
const TAB_HIT_H: i32 = 27;
/// Destroy-item well, right of the hotbar row (`173..191` inside 195).
const TRASH_X: i32 = 173;
/// Vanilla `fpi.renderBg` scroller column `leftPos + 175`, `topPos + 18`, over a
/// `112` px track with the `12×15` scroller sprite (`fpi` `O`/`P`).
const SCROLL_X: i32 = 175;
const SCROLL_Y: i32 = 18;
const SCROLL_TRACK_H: i32 = 112;
const SCROLL_W: i32 = 12;
const SCROLL_H: i32 = 15;
/// Bytecode `(yEnd - y - 17) * scrollFraction`: the thumb travels `track - 17`
/// px, leaving a 2 px tail under the 15 px sprite.
const SCROLL_TRAVEL: i32 = SCROLL_TRACK_H - 17;
/// Vanilla `fpi$b.m()`: the page scrolls once the selected tab holds more than
/// the `9 × 5` visible slots.
const SCROLL_PAGE: usize = GRID_VISIBLE;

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

    /// Vector-tab monogram. Fallback chrome only: the jar tab sprite carries the
    /// real frame, so the textured path never draws a letter.
    const fn monogram(self) -> &'static str {
        match self {
            Self::BuildingBlocks => "B",
            Self::ColoredBlocks => "C",
            Self::NaturalBlocks => "N",
            Self::FunctionalBlocks => "F",
            Self::Redstone => "R",
            Self::ToolsUtilities => "T",
            Self::Combat => "X",
            Self::FoodDrinks => "D",
            Self::Ingredients => "I",
            Self::Search => "?",
            Self::SurvivalInventory => "S",
        }
    }

    /// Vanilla 1.21.1 placement of this tab.
    ///
    /// Vanilla owner: `CreativeModeInventoryScreen` (`fpi`) for the `26×32`
    /// sprites, the `27` px pitch and the two strip offsets, plus
    /// `CreativeModeTabs` (`ctb`) for each tab's row/column, right-alignment and
    /// panel texture. Megu owner: this table.
    ///
    /// Each row carries the vanilla tab id it mirrors, so
    /// `assets/vanilla_world_facts_1211.json` `creative_tabs.tabs[]` can be
    /// checked against it — the `tab_layout_matches_the_vanilla_facts` test
    /// fails when either side drifts.
    ///
    /// Debt: that artifact emits `row`/`column` only. `aligned_right` and the
    /// panel texture are read from `ctb.<clinit>`'s builder chains
    /// (`.alignedRight()` on hotbar/search/op_blocks/inventory,
    /// `.backgroundTexture(tab_item_search | tab_inventory)`), so they cannot
    /// be artifact-checked yet; extending
    /// `tools/vanilla_world_facts.py::creative_tabs` to emit them would let this
    /// table disappear.
    const fn layout(self) -> TabLayout {
        match self {
            Self::BuildingBlocks => TabLayout::top("minecraft:building_blocks", 0),
            Self::ColoredBlocks => TabLayout::top("minecraft:colored_blocks", 1),
            Self::NaturalBlocks => TabLayout::top("minecraft:natural_blocks", 2),
            Self::FunctionalBlocks => TabLayout::top("minecraft:functional_blocks", 3),
            Self::Redstone => TabLayout::top("minecraft:redstone_blocks", 4),
            Self::ToolsUtilities => TabLayout::bottom("minecraft:tools_and_utilities", 0),
            Self::Combat => TabLayout::bottom("minecraft:combat", 1),
            Self::FoodDrinks => TabLayout::bottom("minecraft:food_and_drinks", 2),
            Self::Ingredients => TabLayout::bottom("minecraft:ingredients", 3),
            Self::Search => TabLayout::search(),
            Self::SurvivalInventory => TabLayout::inventory(),
        }
    }

    /// Vanilla `fpi.b(cta)`: panel-local x of the `26` px tab sprite. A tab the
    /// builder marked `alignedRight` is mirrored off the panel's right edge, so
    /// the strip's last column ends flush with the panel.
    pub const fn tab_x(self) -> i32 {
        let layout = self.layout();
        if layout.aligned_right {
            vm::CREATIVE_IMAGE_W - TAB_PITCH * (TAB_COLUMNS - layout.column as i32) + 1
        } else {
            TAB_PITCH * layout.column as i32
        }
    }

    /// The jar sprite id of this tab's `26×32` frame — the key `client-gpu`
    /// binds from the extracted `textures/gui/sprites/` tree.
    ///
    /// `fpi.<clinit>` registers four seven-entry arrays
    /// (`tab_{top,bottom}_{selected,unselected}_1..7`) and indexes them with
    /// `Mth.clamp(column, 0, 6)`, so the id is the row, the state and the
    /// one-based column.
    pub fn sprite_key(self, selected: bool) -> String {
        let layout = self.layout();
        let state = if selected { "selected" } else { "unselected" };
        let index = layout.column.min(TAB_COLUMNS as usize - 1) + 1;
        format!(
            "{}{}_{state}_{index}",
            creative_sprite_ids::TAB_PREFIX,
            layout.row.key_segment()
        )
    }

    /// The panel PNG this tab blits — vanilla
    /// `CreativeModeTab.getBackgroundTexture()`.
    pub const fn panel_sprite_key(self) -> &'static str {
        self.layout().panel.sprite_key()
    }

    /// `true` when vanilla gives this tab a scrollbar (`cta.e()`, cleared by
    /// `CreativeModeTab.Builder.noScrollBar()` — only the survival tab).
    pub const fn has_scroll_bar(self) -> bool {
        self.layout().scroll_bar
    }

    /// The vanilla `CreativeModeTabs` id this tab mirrors — the key its
    /// extracted `creative_tabs` facts are filed under.
    pub const fn vanilla_id(self) -> &'static str {
        self.layout().fact_id
    }

    /// Which strip this tab hangs from — vanilla `cta.g()`
    /// (`CreativeModeTab.getRow`).
    pub const fn row(self) -> CreativeTabRow {
        self.layout().row
    }
}

/// Vanilla creative-inventory sprite ids.
///
/// Each key is the sprite id `GuiGraphics.blitSprite` takes — its path under
/// `textures/gui/sprites/` without the `.png` suffix — which is also the atlas
/// key `client-gpu`'s `install_logical_gui_sprite_bindings` publishes. The
/// sprite set is jar data (`fpi.<clinit>` and the jar's own `gui/sprites`
/// atlas source), not an invention here.
pub mod creative_sprite_ids {
    /// `container/creative_inventory/scroller` — the `12×15` thumb while the
    /// selected tab holds more than one page.
    pub const SCROLLER: &str = "container/creative_inventory/scroller";
    /// `container/creative_inventory/scroller_disabled` — the same thumb when
    /// the selected tab fits one page.
    pub const SCROLLER_DISABLED: &str = "container/creative_inventory/scroller_disabled";

    /// `textures/gui/container/creative_inventory/tab_items.png` — the panel
    /// every content tab blits (`cta.<clinit>`'s default background).
    pub const PANEL_ITEMS: &str = "container/creative_inventory/tab_items";
    /// The search tab's panel (`ctb.<clinit>`
    /// `backgroundTexture(tab_item_search)`).
    pub const PANEL_ITEM_SEARCH: &str = "container/creative_inventory/tab_item_search";
    /// The survival tab's panel (`ctb.<clinit>`
    /// `backgroundTexture(tab_inventory)`).
    pub const PANEL_INVENTORY: &str = "container/creative_inventory/tab_inventory";

    /// Common prefix of a tab's `26×32` frame sprite; the full id adds the row,
    /// the selected/unselected state and the one-based column.
    pub const TAB_PREFIX: &str = "container/creative_inventory/tab_";
}

/// Vanilla `CreativeModeTab.Row` (`cta$f`): the two tab strips.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreativeTabRow {
    Top,
    Bottom,
}

impl CreativeTabRow {
    /// Sprite-id segment (`tab_top_…` / `tab_bottom_…`).
    const fn key_segment(self) -> &'static str {
        match self {
            Self::Top => "top",
            Self::Bottom => "bottom",
        }
    }

    /// Panel-local y of the drawn `26×32` sprite (`fpi.a(fhz, cta)`).
    pub const fn draw_y(self) -> i32 {
        match self {
            Self::Top => TAB_TOP_DRAW_Y,
            Self::Bottom => TAB_BOTTOM_DRAW_Y,
        }
    }

    /// Panel-local y of the row origin (`fpi.c(cta)`) the click box is measured
    /// from.
    pub const fn row_y(self) -> i32 {
        match self {
            Self::Top => TAB_TOP_ROW_Y,
            Self::Bottom => vm::CREATIVE_IMAGE_H,
        }
    }
}

/// The panel PNG a tab blits (vanilla
/// `CreativeModeTab.getBackgroundTexture`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CreativePanelTexture {
    Items,
    ItemSearch,
    Inventory,
}

impl CreativePanelTexture {
    const fn sprite_key(self) -> &'static str {
        match self {
            Self::Items => creative_sprite_ids::PANEL_ITEMS,
            Self::ItemSearch => creative_sprite_ids::PANEL_ITEM_SEARCH,
            Self::Inventory => creative_sprite_ids::PANEL_INVENTORY,
        }
    }
}

/// One tab's Vanilla 1.21.1 placement (`CreativeModeTabs` + `fpi`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TabLayout {
    /// The vanilla `CreativeModeTabs` id whose `row`/`column` this row mirrors,
    /// so the extracted facts can be checked against it.
    fact_id: &'static str,
    row: CreativeTabRow,
    column: usize,
    aligned_right: bool,
    panel: CreativePanelTexture,
    scroll_bar: bool,
}

impl TabLayout {
    const fn top(fact_id: &'static str, column: usize) -> Self {
        Self {
            fact_id,
            row: CreativeTabRow::Top,
            column,
            aligned_right: false,
            panel: CreativePanelTexture::Items,
            scroll_bar: true,
        }
    }

    const fn bottom(fact_id: &'static str, column: usize) -> Self {
        Self {
            fact_id,
            row: CreativeTabRow::Bottom,
            column,
            aligned_right: false,
            panel: CreativePanelTexture::Items,
            scroll_bar: true,
        }
    }

    /// Top row, last column, right-aligned, `tab_item_search.png`.
    const fn search() -> Self {
        Self {
            fact_id: "minecraft:search",
            row: CreativeTabRow::Top,
            column: 6,
            aligned_right: true,
            panel: CreativePanelTexture::ItemSearch,
            scroll_bar: true,
        }
    }

    /// Bottom row, last column, right-aligned, `tab_inventory.png`, and the one
    /// tab vanilla gives no scrollbar.
    const fn inventory() -> Self {
        Self {
            fact_id: "minecraft:inventory",
            row: CreativeTabRow::Bottom,
            column: 6,
            aligned_right: true,
            panel: CreativePanelTexture::Inventory,
            scroll_bar: false,
        }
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

    /// Drawn rectangle of one tab's `26×32` sprite at its vanilla row and
    /// column (`fpi.a(fhz, cta)`): the top strip hangs 28 px above the panel,
    /// the bottom strip 4 px below its bottom edge.
    pub fn tab_rect(&self, tab: CreativeTab, viewport_w: u32, viewport_h: u32) -> Option<UiRect> {
        let panel = self.panel_rect(viewport_w, viewport_h);
        Some(UiRect::new(
            panel.x + tab.tab_x(),
            (panel.y + tab.row().draw_y()).max(0),
            TAB_W as u32,
            TAB_H as u32,
        ))
    }

    /// Vanilla `fpi.a(cta, double, double)` click box: `(tabX + 3, rowY + 3,
    /// 21, 27)`, measured from the tab's own row origin — so a top tab's box
    /// sits entirely above the panel while its sprite overlaps it by 4 px.
    pub fn tab_hit_rect(
        &self,
        tab: CreativeTab,
        viewport_w: u32,
        viewport_h: u32,
    ) -> Option<UiRect> {
        let panel = self.panel_rect(viewport_w, viewport_h);
        Some(UiRect::new(
            panel.x + tab.tab_x() + TAB_HIT_INSET,
            panel.y + tab.row().row_y() + TAB_HIT_INSET,
            TAB_HIT_W as u32,
            TAB_HIT_H as u32,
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

    /// Vanilla `fpi.init`'s search `EditBox` rectangle (`80×9` at `(82, 6)`).
    pub fn search_box_rect(&self, viewport_w: u32, viewport_h: u32) -> UiRect {
        let panel = self.panel_rect(viewport_w, viewport_h);
        UiRect::new(
            panel.x + SEARCH_X,
            panel.y + SEARCH_Y,
            SEARCH_W as u32,
            SEARCH_H as u32,
        )
    }

    /// Hit-test through exactly the same rectangle accessors used for drawing.
    pub fn hit_test(&self, x: i32, y: i32, viewport_w: u32, viewport_h: u32) -> Option<CreativeClick> {
        for tab in CreativeTab::ALL {
            if self
                .tab_hit_rect(tab, viewport_w, viewport_h)
                .is_some_and(|r| r.contains(x, y))
            {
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

    /// Paint the screen in GUI units with vector chrome — the host-without-jar
    /// path. Vanilla owner: `CreativeModeInventoryScreen.renderBg`
    /// (`fpi.a(fhz, float, int, int)`), whose sprites [`Self::render_with_atlas`]
    /// samples when the packed GUI atlas carries them.
    pub fn render(&self, w: u32, h: u32, out: &mut UiDrawList) {
        self.render_with_atlas(w, h, None, out);
    }

    /// [`Self::render`] with the host's packed vanilla GUI atlas.
    ///
    /// Every rectangle is authored in the same GUI units as `fpi`'s
    /// `leftPos`/`topPos` layout and every sprite is a jar resource id
    /// `client-gpu` binds from the extracted `textures/gui/` tree, so the
    /// vanilla screen assembles itself from data instead of re-inventing its
    /// chrome. A key the atlas does not carry keeps a vector fallback and is
    /// reported by [`Self::unresolved_creative_sprites`] rather than silently
    /// swapped.
    pub fn render_with_atlas(
        &self,
        w: u32,
        h: u32,
        atlas: Option<&GuiSpriteAtlas>,
        out: &mut UiDrawList,
    ) {
        let panel = self.panel_rect(w, h);
        out.fill_rect(UiRect::new(0, 0, w, h), UiColor::rgba(0, 0, 0, 120));

        // `fpi.renderBg` paints every *unselected* tab first, then the panel,
        // then the selected tab — so the selected tab's 4 px panel overlap
        // covers the panel instead of being covered by it.
        for tab in CreativeTab::ALL {
            if tab != self.tab {
                self.draw_tab(tab, w, h, atlas, out);
            }
        }

        let textured_panel = self.draw_panel(panel, atlas, out);
        self.draw_search_field(panel, textured_panel, out);
        self.draw_scroller(panel, atlas, out);
        self.draw_tab(self.tab, w, h, atlas, out);

        let items: Vec<_> = self
            .filtered_items()
            .skip(self.scroll * GRID_COLS)
            .take(GRID_VISIBLE)
            .collect();
        for (i, item) in items.iter().enumerate() {
            let Some(rect) = self.catalog_slot_rect(i, w, h) else {
                continue;
            };
            self.draw_slot(rect, !textured_panel, Some(item), out);
        }

        for slot in 0..=8u8 {
            let Some(rect) = self.hotbar_slot_rect(slot, w, h) else {
                continue;
            };
            self.draw_slot(rect, !textured_panel, self.hotbar[slot as usize].as_ref(), out);
        }

        // The destroy well is a real slot in vanilla's menu (`173, 112`) whose
        // frame the panel PNG already paints; the glyph stays because this
        // painter carries no hover state to gate vanilla's hover-only icon on.
        let trash = self.trash_slot_rect(w, h);
        if !textured_panel {
            out.fill_rect(trash, palette::DANGER);
            out.border_rect(trash, palette::PANEL_BORDER, 1);
        }
        out.text(trash.x + 5, trash.y + 5, 1, palette::TEXT, "X");

        if let Some(item) = &self.carried {
            let rect = UiRect::new(panel.right() - 24, panel.bottom() - 24, 18, 18);
            out.border_rect(rect, palette::BUTTON_BORDER_HOVER, 1);
            self.draw_slot(rect, false, Some(item), out);
        }
    }

    /// Vanilla `fpi.renderBg`: `blit(tab.getBackgroundTexture(), leftPos,
    /// topPos, 0, 0, 195, 136)` — the panel crop of a 256×256 sheet that already
    /// carries the slot wells, the hotbar row and the scroll groove.
    ///
    /// Returns `true` when the jar panel painted, i.e. when the slots must not
    /// paint their own vector well.
    fn draw_panel(
        &self,
        panel: UiRect,
        atlas: Option<&GuiSpriteAtlas>,
        out: &mut UiDrawList,
    ) -> bool {
        if let Some(uv) = atlas.and_then(|atlas| atlas.named_sprite(self.tab.panel_sprite_key())) {
            out.texture_uv(
                panel,
                uv.subrect(0, 0, CREATIVE_PANEL_W as u32, CREATIVE_PANEL_H as u32),
            );
            return true;
        }
        out.fill_rect(panel, palette::PANEL);
        out.border_rect(panel, palette::PANEL_BORDER, 1);
        false
    }

    /// One `26×32` tab frame. The jar sprite already carries the vanilla tab
    /// shape, so the textured path draws no invented chip or monogram.
    fn draw_tab(
        &self,
        tab: CreativeTab,
        w: u32,
        h: u32,
        atlas: Option<&GuiSpriteAtlas>,
        out: &mut UiDrawList,
    ) {
        let Some(rect) = self.tab_rect(tab, w, h) else {
            return;
        };
        let selected = tab == self.tab;
        if let Some(uv) = atlas.and_then(|atlas| atlas.named_sprite(&tab.sprite_key(selected))) {
            out.texture_uv(rect, uv);
            return;
        }
        out.fill_rect(
            rect,
            if selected {
                palette::ACCENT
            } else {
                palette::BUTTON
            },
        );
        out.border_rect(rect, palette::PANEL_BORDER, 1);
        out.text(rect.x + 4, rect.y + 4, 1, palette::TEXT, tab.monogram());
    }

    /// Vanilla `fpi.init`'s search `EditBox` at `(82, 6)`: with `tab_item_search`
    /// packed, the field frame is part of the panel PNG, so only the query text
    /// is painted; without it the field keeps a vector frame and its placeholder.
    fn draw_search_field(&self, panel: UiRect, textured_panel: bool, out: &mut UiDrawList) {
        let field = UiRect::new(
            panel.x + SEARCH_X,
            panel.y + SEARCH_Y,
            SEARCH_W as u32,
            SEARCH_H as u32,
        );
        let mut query = self.search.clone();
        if self.search_focused {
            query.push('_');
        }
        if !textured_panel {
            out.fill_rect(
                field,
                if self.search_focused {
                    palette::SLOT
                } else {
                    palette::BUTTON_DISABLED
                },
            );
            out.border_rect(
                field,
                if self.search_focused {
                    palette::ACCENT
                } else {
                    palette::PANEL_BORDER
                },
                1,
            );
            if query.is_empty() {
                query.push_str("Search");
            }
        }
        if !query.is_empty() {
            out.text(
                field.x + SEARCH_TEXT_INSET_X,
                field.y + SEARCH_TEXT_INSET_Y,
                1,
                palette::TEXT,
                query,
            );
        }
    }

    /// Vanilla `fpi.renderBg` scroller: a `12×15` thumb inside the `112` px
    /// track at `(175, 18)` that travels `track - 17` px and swaps to
    /// `scroller_disabled` while the selected tab fits one page.
    fn draw_scroller(&self, panel: UiRect, atlas: Option<&GuiSpriteAtlas>, out: &mut UiDrawList) {
        if !self.tab.has_scroll_bar() {
            return;
        }
        let rows = self.filtered_row_count();
        let key = if rows > SCROLL_PAGE {
            creative_sprite_ids::SCROLLER
        } else {
            creative_sprite_ids::SCROLLER_DISABLED
        };
        let track_y = panel.y + SCROLL_Y;
        let max_row = rows.saturating_sub(GRID_ROWS).max(1);
        let offset = (self.scroll.min(max_row) * SCROLL_TRAVEL as usize / max_row) as i32;
        if let Some(uv) = atlas.and_then(|atlas| atlas.named_sprite(key)) {
            out.texture_uv(
                UiRect::new(
                    panel.x + SCROLL_X,
                    track_y + offset,
                    SCROLL_W as u32,
                    SCROLL_H as u32,
                ),
                uv,
            );
            return;
        }
        // Vector fallback: the pre-atlas 2 px groove and 12×15 thumb.
        out.fill_rect(
            UiRect::new(
                panel.x + SCROLL_X + 5,
                track_y,
                2,
                SCROLL_TRACK_H as u32,
            ),
            palette::BUTTON_DISABLED,
        );
        out.fill_rect(
            UiRect::new(
                panel.x + SCROLL_X,
                track_y + offset,
                SCROLL_W as u32,
                SCROLL_H as u32,
            ),
            palette::BUTTON,
        );
    }

    /// One slot: the panel PNG blits the well, so only the item icon and
    /// `GuiGraphics.renderItemDecorations` are painted on the textured path;
    /// the vector fallback keeps a filled well and border.
    fn draw_slot(
        &self,
        rect: UiRect,
        vector_well: bool,
        item: Option<&CreativeItem>,
        out: &mut UiDrawList,
    ) {
        if vector_well {
            out.fill_rect(rect, palette::SLOT);
            out.border_rect(rect, palette::PANEL_BORDER, 1);
        }
        let Some(item) = item else {
            return;
        };
        let icon = UiRect::new(rect.x + 1, rect.y + 1, 16, 16);
        if item.name.contains(':') {
            out.item_icon_str(icon, &item.name);
        } else {
            out.text(
                rect.x + 4,
                rect.y + 5,
                1,
                palette::TEXT,
                item.name.chars().next().unwrap_or('?').to_string(),
            );
        }
        // `render` authors GUI units, so one draw-list unit is one GUI pixel.
        render_item_decorations(
            out,
            icon,
            1,
            &ItemDecorations {
                count: item.count.clamp(0, i32::from(u8::MAX)) as u8,
                ..ItemDecorations::default()
            },
        );
    }

    /// Sprite keys [`Self::render_with_atlas`] samples for this state, in paint
    /// order (panel, scroller, then every tab frame).
    pub fn creative_sprite_keys(&self) -> Vec<String> {
        let mut keys = Vec::with_capacity(CreativeTab::ALL.len() + 2);
        keys.push(self.tab.panel_sprite_key().to_owned());
        if self.tab.has_scroll_bar() {
            keys.push(
                if self.filtered_row_count() > SCROLL_PAGE {
                    creative_sprite_ids::SCROLLER
                } else {
                    creative_sprite_ids::SCROLLER_DISABLED
                }
                .to_owned(),
            );
        }
        for tab in CreativeTab::ALL {
            keys.push(tab.sprite_key(tab == self.tab));
        }
        keys
    }

    /// The keys from [`Self::creative_sprite_keys`] the atlas does not carry —
    /// the observability hook for a host whose jar is missing part of the GUI
    /// tree, so the vector fallback is never silent.
    pub fn unresolved_creative_sprites(&self, atlas: &GuiSpriteAtlas) -> Vec<String> {
        self.creative_sprite_keys()
            .into_iter()
            .filter(|key| !atlas.has_named_sprite(key))
            .collect()
    }

    /// [`Self::render`] projected to device pixels through the coordinate
    /// owner. `w`/`h` are GUI units — the framebuffer never reaches this
    /// painter.
    pub fn render_device(&self, space: GuiSpace, out: &mut UiDrawList) {
        self.render_device_with_atlas(space, None, out);
    }

    /// [`Self::render_device`] with the host's packed vanilla GUI atlas — the
    /// device-pixel entry point a host that loaded jar assets calls.
    pub fn render_device_with_atlas(
        &self,
        space: GuiSpace,
        atlas: Option<&GuiSpriteAtlas>,
        out: &mut UiDrawList,
    ) {
        let mut gui = UiDrawList::new();
        let (w, h) = space.logical_size();
        self.render_with_atlas(w, h, atlas, &mut gui);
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
/// The generated artifact [`CreativeCatalog::from_assets_dir`] probes for
/// [`CREATIVE_TABS_SECTION`].
///
/// `tools/vanilla_world_facts.py` owns the section and emits it into that one
/// artifact; the graphics and block-state artifacts carry no tab split, so they
/// are not probed. This crate sits below `client-app` and stays zero-dependency,
/// so it cannot route the read through `megu_client::visual_facts` — an
/// embedding host that holds that loader passes its catalog in through
/// [`set_creative_catalog`] instead.
const CREATIVE_TABS_ARTIFACTS: &[&str] = &["vanilla_world_facts_1211.json"];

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
    use crate::draw::{GuiSpriteUv, UiCommand};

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

    // -- Vanilla jar sprites -------------------------------------------------

    /// One distinct atlas placement per key, so a rendered quad's UVs name the
    /// key the painter sampled.
    fn sprite_fixture(index: usize, width: u32, height: u32) -> GuiSpriteUv {
        let slot = index as f32 / 64.0;
        GuiSpriteUv {
            uv_min: [slot, 0.0],
            uv_max: [slot + 1.0 / 64.0, 1.0],
            width,
            height,
            nine_slice_border: [0; 4],
        }
    }

    /// `true` for the three legacy `blit` panel sheets, which are 256×256 in
    /// the jar while every tab frame and the scroller is its own small sprite.
    fn is_panel_key(key: &str) -> bool {
        [
            creative_sprite_ids::PANEL_ITEMS,
            creative_sprite_ids::PANEL_ITEM_SEARCH,
            creative_sprite_ids::PANEL_INVENTORY,
        ]
        .contains(&key)
    }

    fn atlas_bound_to(keys: &[String]) -> (GuiSpriteAtlas, Vec<(String, GuiSpriteUv)>) {
        let mut atlas = GuiSpriteAtlas::default();
        let mut bound = Vec::with_capacity(keys.len());
        for (index, key) in keys.iter().enumerate() {
            let (w, h) = if is_panel_key(key) { (256, 256) } else { (26, 32) };
            let uv = sprite_fixture(index, w, h);
            atlas.insert_named_sprite(key.clone(), uv);
            bound.push((key.clone(), uv));
        }
        (atlas, bound)
    }

    /// Every textured quad the painter emitted, with its decoded atlas UVs.
    fn textured_quads(list: &UiDrawList) -> Vec<(UiRect, [f32; 4])> {
        list.commands
            .iter()
            .filter_map(|command| match command {
                UiCommand::ItemIcon { rect, item_id } => {
                    let encoded = item_id.strip_prefix("@gui_uv:")?;
                    let fields: Vec<f32> = encoded
                        .split(':')
                        .map(|field| {
                            u32::from_str_radix(field, 16)
                                .ok()
                                .map(f32::from_bits)
                        })
                        .collect::<Option<Vec<f32>>>()?;
                    (fields.len() == 4).then(|| (*rect, [fields[0], fields[1], fields[2], fields[3]]))
                }
                _ => None,
            })
            .collect()
    }

    fn uv_pair(uv: GuiSpriteUv) -> [f32; 4] {
        [uv.uv_min[0], uv.uv_min[1], uv.uv_max[0], uv.uv_max[1]]
    }

    /// The jar-backed path: the creative screen samples the real vanilla
    /// `container/creative_inventory/*` ids, which is what makes it the
    /// vanilla screen instead of vector chrome.
    #[test]
    fn jar_creative_sprites_paint_textured_quads_for_the_vanilla_keys() {
        let mut state = CreativeInventoryState::default();
        let _ = state.click(CreativeClick::Tab(CreativeTab::Search));
        let keys = state.creative_sprite_keys();
        let (atlas, bound) = atlas_bound_to(&keys);
        let lookup = |key: &str| {
            bound
                .iter()
                .find(|(bound_key, _)| bound_key == key)
                .map(|(_, uv)| *uv)
                .unwrap_or_else(|| panic!("key {key} was not bound"))
        };

        let mut list = UiDrawList::new();
        state.render_with_atlas(640, 360, Some(&atlas), &mut list);
        let quads = textured_quads(&list);
        assert!(
            !quads.is_empty(),
            "a bound creative atlas must paint textured quads"
        );

        // Panel: the search tab blits `tab_item_search.png` and vanilla copies
        // only its `(0, 0, 195, 136)` corner out of the 256×256 sheet.
        assert_eq!(
            state.tab.panel_sprite_key(),
            creative_sprite_ids::PANEL_ITEM_SEARCH
        );
        let panel = state.panel_rect(640, 360);
        let panel_uv = quads
            .iter()
            .find(|(rect, _)| *rect == panel)
            .map(|(_, uv)| *uv)
            .expect("panel quad at the vanilla 195×136 rect");
        assert_eq!(
            panel_uv,
            uv_pair(lookup(state.tab.panel_sprite_key()).subrect(0, 0, 195, 136))
        );

        // Tabs: every frame is at its vanilla row/column, and the selected tab
        // samples the `_selected_` variant of its own row.
        for tab in CreativeTab::ALL {
            let rect = state.tab_rect(tab, 640, 360).expect("tab rect");
            let uv = quads
                .iter()
                .find(|(candidate, _)| *candidate == rect)
                .map(|(_, uv)| *uv)
                .unwrap_or_else(|| panic!("no textured tab quad for {tab:?}"));
            assert_eq!(uv, uv_pair(lookup(&tab.sprite_key(tab == state.tab))));
        }

        // Scroller: disabled while the search page fits, at `(175, 18)`.
        let scroller = quads
            .iter()
            .find(|(rect, _)| rect.x == panel.x + SCROLL_X && rect.y == panel.y + SCROLL_Y)
            .map(|(rect, uv)| (*rect, *uv))
            .expect("scroller quad");
        assert_eq!(
            (scroller.0.w, scroller.0.h),
            (SCROLL_W as u32, SCROLL_H as u32)
        );
        assert_eq!(
            scroller.1,
            uv_pair(lookup(creative_sprite_ids::SCROLLER_DISABLED))
        );
    }

    /// The atlas-less path stays legible and says what is missing, so the
    /// fallback can never be mistaken for the vanilla screen.
    #[test]
    fn missing_jar_creative_sprites_fall_back_to_vector_chrome_observably() {
        let state = CreativeInventoryState::default();
        let slot = state.catalog_slot_rect(0, 640, 360).expect("slot 0");

        let mut list = UiDrawList::new();
        state.render_with_atlas(640, 360, None, &mut list);
        assert!(
            textured_quads(&list).is_empty(),
            "no atlas means no sprite quads"
        );
        assert!(
            list.commands
                .iter()
                .any(|command| matches!(command, UiCommand::FillRect { rect, .. } if *rect == slot)),
            "the slot well is painted as vector chrome"
        );

        let empty = GuiSpriteAtlas::default();
        let unresolved = state.unresolved_creative_sprites(&empty);
        assert!(unresolved.contains(&creative_sprite_ids::PANEL_ITEMS.to_owned()));
        assert!(unresolved.contains(&creative_sprite_ids::SCROLLER_DISABLED.to_owned()));
        for tab in CreativeTab::ALL {
            assert!(unresolved.contains(&tab.sprite_key(tab == state.tab)));
        }

        // A complete atlas resolves everything the painter asks for.
        let keys = state.creative_sprite_keys();
        let (atlas, _) = atlas_bound_to(&keys);
        assert!(state.unresolved_creative_sprites(&atlas).is_empty());
    }

    /// The tab table above is checked against the extractor's own facts, so a
    /// drifted row/column fails here instead of on screen.
    #[test]
    fn tab_layout_matches_the_vanilla_facts() {
        let Some(facts) = load_asset_json("vanilla_world_facts_1211.json") else {
            return;
        };
        let tabs = facts
            .get("creative_tabs")
            .and_then(|section| section.get("tabs"))
            .and_then(JsonValue::as_array)
            .expect("creative_tabs.tabs");
        let mut seen = BTreeSet::new();
        for tab in CreativeTab::ALL {
            let layout = tab.layout();
            assert!(
                layout.column < TAB_COLUMNS as usize,
                "{:?} column {} is outside the 7-entry sprite arrays",
                layout,
                layout.column
            );
            let vanilla_id = tab.vanilla_id();
            assert!(seen.insert(vanilla_id), "duplicate {vanilla_id}");
            let fact = tabs
                .iter()
                .find(|fact| fact.get_str("id") == Some(vanilla_id))
                .unwrap_or_else(|| panic!("{vanilla_id} is not a vanilla tab"));
            let row = match layout.row {
                CreativeTabRow::Top => "TOP",
                CreativeTabRow::Bottom => "BOTTOM",
            };
            assert_eq!(fact.get_str("row"), Some(row), "{vanilla_id}");
            assert_eq!(
                fact.get_i64("column", -1),
                layout.column as i64,
                "{vanilla_id}"
            );
        }
    }

    /// Every sprite the painter asks for is a `gui/sprites` id the jar's own
    /// atlas source carries.
    #[test]
    fn creative_sprite_keys_are_the_ones_the_jar_gui_atlas_carries() {
        let Some(facts) = load_asset_json("vanilla_graphics_facts_1211.json") else {
            return;
        };
        let sprites: BTreeSet<&str> = facts
            .get("atlas_sources")
            .and_then(|sources| sources.get("gui"))
            .and_then(|gui| gui.get("sources"))
            .and_then(JsonValue::as_array)
            .expect("atlas_sources.gui.sources")
            .iter()
            .flat_map(|source| {
                source
                    .get("sprites")
                    .and_then(JsonValue::as_array)
                    .unwrap_or_default()
                    .iter()
                    .filter_map(JsonValue::as_str)
                    .collect::<Vec<&str>>()
            })
            .collect();
        assert!(!sprites.is_empty(), "the gui atlas source lists sprites");
        for tab in CreativeTab::ALL {
            for selected in [false, true] {
                let key = tab.sprite_key(selected);
                assert!(sprites.contains(key.as_str()), "{key} is not in the jar");
            }
        }
        for key in [
            creative_sprite_ids::SCROLLER,
            creative_sprite_ids::SCROLLER_DISABLED,
        ] {
            assert!(sprites.contains(key), "{key} is not in the jar");
        }
        // The panels are legacy `blit` sheets, not `blitSprite` ids.
        for key in [
            creative_sprite_ids::PANEL_ITEMS,
            creative_sprite_ids::PANEL_ITEM_SEARCH,
            creative_sprite_ids::PANEL_INVENTORY,
        ] {
            assert!(!sprites.contains(key), "{key} is a texture, not a sprite");
        }
    }

    /// One generated `assets/*_1211*` fact file, or `None` on an export that
    /// does not carry the ignored extractor output (a skip, never a silent
    /// pass: any other read error still panics).
    fn load_asset_json(name: &str) -> Option<JsonValue> {
        let path = format!("{}/../assets/{name}", env!("CARGO_MANIFEST_DIR"));
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("assets/{name} absent (strict-public export); skipped");
                return None;
            }
            Err(error) => panic!("cannot read {path}: {error}"),
        };
        Some(parse_json_with_limits(&text, JsonLimits::default(), false).expect("valid assets json"))
    }
}
