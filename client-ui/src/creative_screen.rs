// SPDX-License-Identifier: LGPL-3.0-or-later
//! Standalone creative inventory model and deterministic renderer.
//!
//! The screen's tab contents come from a [`CreativeCatalog`], which is
//! classified from the registry a host loaded (`set_creative_registry_catalog`)
//! or read from a generated artifact's `creative_tabs` section — the module
//! carries no copy of the vanilla registry. Host-supplied inventory stacks may
//! still be layered in through [`CreativeInventoryState::set_items`] for legacy
//! embedders, and [`CreativeCatalog::builtin`] keeps a default state browsable
//! with no synchronized inventory contents. All visible geometry is exposed
//! through shared rectangle accessors so rendering and hit-testing can never
//! drift.
//!
//! Three seams mirror `CreativeModeInventoryScreen` (`fpi`):
//!
//! * **Chrome** — [`CreativeTab::ALL`] is the thirteen-tab strip
//!   `fpi.renderBg` walks (`CreativeModeTabs.tabs()` minus the never-painted
//!   hotbar registration), each on its vanilla row/column, with the tab's icon
//!   item and the panel title where vanilla draws them.
//! * **Contents** — content tabs paint the `9 × 5` catalog page from
//!   [`CreativeCatalog`]; the survival tab paints `fpi.selectTab`'s player-menu
//!   layout (armour `5..=8`, offhand `45`, main `9..=35`, hotbar `36..=44`, the
//!   player preview well and the destroy well) from
//!   [`CreativeInventoryState::slots`].
//! * **Pointer** — [`CreativeInventoryState::handle_mouse_click`] /
//!   [`handle_mouse_drag`](CreativeInventoryState::handle_mouse_drag) /
//!   [`handle_mouse_release`](CreativeInventoryState::handle_mouse_release)
//!   implement vanilla's click model (pick up, place, merge, swap, split,
//!   `ClickType.CLONE`, `QUICK_MOVE`, quick-craft, scrollbar drag, drop outside
//!   the panel) and report it as [`CreativeMouseAction`], one variant per
//!   `ServerboundSetCreativeModeSlotPacket` (`0x32`) shape a host must emit.
//!   The older [`CreativeInventoryState::click`] keeps the pre-Wave-1 adapter
//!   contract and projects the same outcomes onto [`CreativeInventoryAction`].

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, OnceLock, RwLock};

use megu_core::json::{parse_json_with_limits, JsonLimits, JsonValue};

use crate::container_screen::{render_item_decorations, GuiSpace, ItemDecorations};
use crate::draw::{palette, text_width, GuiSpriteAtlas, UiColor, UiDrawList, UiRect};
use crate::vanilla_metrics as vm;
use crate::vanilla_widgets::default_tooltip_origin;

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
const SEARCH_X: i32 = vm::CREATIVE_SEARCH_X;
const SEARCH_Y: i32 = vm::CREATIVE_SEARCH_Y;
const SEARCH_W: i32 = vm::CREATIVE_SEARCH_W;
const SEARCH_H: i32 = vm::CREATIVE_SEARCH_H;
const SEARCH_TEXT_INSET_X: i32 = 4;
const SEARCH_TEXT_INSET_Y: i32 = 1;
/// Vanilla `fpi` tab sprite edge (`M`/`N`) and column pitch (`27`, so adjacent
/// 26 px tabs keep a 1 px seam).
const TAB_W: i32 = vm::CREATIVE_TAB_W;
const TAB_H: i32 = vm::CREATIVE_TAB_H;
/// `fpi.<clinit>` builds seven-entry tab-sprite arrays; `Mth.clamp(column, 0, 6)`
/// selects the entry.
const TAB_COLUMNS: usize = vm::CREATIVE_TAB_COLUMNS;
/// Vanilla `fpi.a(fhz, cta)` draws the top strip `28` px above the panel and the
/// bottom strip `imageHeight - 4` px below its bottom edge. Both sprites are 32
/// tall, so every tab overlaps its panel edge by exactly 4 px — the overlap the
/// selected tab is painted last to cover.
const TAB_TOP_DRAW_Y: i32 = vm::CREATIVE_TAB_TOP_DRAW_Y;
const TAB_BOTTOM_DRAW_Y: i32 = vm::CREATIVE_TAB_BOTTOM_DRAW_Y;
/// Vanilla `fpi.c(cta)` row origin, which `fpi.a(cta, double, double)` measures
/// the `21×27` click box from (offset by 3).
const TAB_TOP_ROW_Y: i32 = vm::CREATIVE_TAB_TOP_ROW_Y;
const TAB_HIT_INSET: i32 = vm::CREATIVE_TAB_HIT_INSET;
const TAB_HIT_W: i32 = vm::CREATIVE_TAB_HIT_W;
const TAB_HIT_H: i32 = vm::CREATIVE_TAB_HIT_H;
/// Destroy-item well, right of the hotbar row (`173..191` inside 195).
const TRASH_X: i32 = vm::CREATIVE_DESTROY_SLOT_X;
const TRASH_Y: i32 = vm::CREATIVE_DESTROY_SLOT_Y;
/// Vanilla `fpi.renderBg` scroller column `leftPos + 175`, `topPos + 18`, over a
/// `112` px track with the `12×15` scroller sprite (`fpi` `O`/`P`).
const SCROLL_X: i32 = vm::CREATIVE_SCROLL_X;
const SCROLL_Y: i32 = vm::CREATIVE_SCROLL_Y;
const SCROLL_TRACK_H: i32 = vm::CREATIVE_SCROLL_TRACK_H;
const SCROLL_TRACK_W: i32 = vm::CREATIVE_SCROLL_TRACK_W;
const SCROLL_W: i32 = vm::CREATIVE_SCROLL_THUMB_W;
const SCROLL_H: i32 = vm::CREATIVE_SCROLL_THUMB_H;
/// Vanilla `fpi$b.m()`: the page scrolls once the selected tab holds more than
/// the `9 × 5` visible slots.
const SCROLL_PAGE: usize = GRID_VISIBLE;
/// Player-menu slots the survival tab mirrors (`InventoryMenu` `0..=45`).
const PLAYER_SLOTS: usize = vm::CREATIVE_PLAYER_SLOTS;
/// Edge of the `16×16` item icon inside an `18×18` creative slot.
const ICON_PX: u32 = 16;
/// `fpi.init`'s search placeholder, `Component.translatable("itemGroup.search")`.
const SEARCH_HINT_KEY: &str = vm::CREATIVE_SEARCH_HINT_KEY;
/// The jar's `en_us.json` spelling of [`SEARCH_HINT_KEY`], used when the host
/// installed no translations.
const SEARCH_HINT_FALLBACK: &str = "Search Items";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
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
    SpawnEggs,
    OperatorUtilities,
    Search,
    SurvivalInventory,
}

impl CreativeTab {
    /// Every tab Vanilla 1.21.1's `CreativeModeInventoryScreen` paints, in the
    /// order this painter walks them.
    ///
    /// `CreativeModeTabs` registers fourteen tabs; `minecraft:hotbar` is the
    /// one the screen never draws (it is the internal tab the HUD hotbar row is
    /// built from — `fpi.selectTab` only seeds its item list, and its
    /// `DisplayItemsGenerator` is empty), so the visible strip is these
    /// thirteen. The `creative_tabs` artifact still lists all fourteen; the
    /// `tab_layout_matches_the_vanilla_facts` test checks every tab here
    /// against it and pins the exclusion count.
    pub const ALL: [Self; 13] = [
        Self::BuildingBlocks,
        Self::ColoredBlocks,
        Self::NaturalBlocks,
        Self::FunctionalBlocks,
        Self::Redstone,
        Self::ToolsUtilities,
        Self::Combat,
        Self::FoodDrinks,
        Self::Ingredients,
        Self::SpawnEggs,
        Self::OperatorUtilities,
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
            Self::SpawnEggs => "Spawn Eggs",
            Self::OperatorUtilities => "Operator Utilities",
            Self::Search => "Search",
            Self::SurvivalInventory => "Survival Inventory",
        }
    }

    /// The `en_us` translation key of the tab's title — `cta.<clinit>`'s
    /// `Component.translatable("itemGroup.…")` for each registration.
    pub const fn title_key(self) -> &'static str {
        match self {
            Self::BuildingBlocks => "itemGroup.buildingBlocks",
            Self::ColoredBlocks => "itemGroup.coloredBlocks",
            Self::NaturalBlocks => "itemGroup.natural",
            Self::FunctionalBlocks => "itemGroup.functional",
            Self::Redstone => "itemGroup.redstone",
            Self::ToolsUtilities => "itemGroup.tools",
            Self::Combat => "itemGroup.combat",
            Self::FoodDrinks => "itemGroup.foodAndDrink",
            Self::Ingredients => "itemGroup.ingredients",
            Self::SpawnEggs => "itemGroup.spawnEggs",
            Self::OperatorUtilities => "itemGroup.op",
            Self::Search => "itemGroup.search",
            Self::SurvivalInventory => "itemGroup.inventory",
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
            Self::SpawnEggs => "spawn_eggs",
            Self::OperatorUtilities => "operator_utilities",
            Self::Search => "search",
            Self::SurvivalInventory => "survival_inventory",
        }
    }

    /// The tab a snake-case key, a `minecraft:…` id or its label names, so a
    /// `creative_tabs` artifact can spell tabs any of those ways.
    pub fn from_key(key: &str) -> Option<Self> {
        let mut canonical = String::with_capacity(key.len());
        for part in registry_path(key)
            .to_lowercase()
            .split(|ch: char| !ch.is_ascii_alphanumeric())
            .filter(|part| !part.is_empty())
        {
            if !canonical.is_empty() {
                canonical.push('_');
            }
            canonical.push_str(part);
        }
        Self::ALL.into_iter().find(|tab| {
            tab.key() == canonical
                || tab.label() == key
                || registry_path(tab.vanilla_id()) == canonical
        })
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
            Self::SpawnEggs => "E",
            Self::OperatorUtilities => "O",
            Self::Search => "?",
            Self::SurvivalInventory => "S",
        }
    }

    /// The tab sprite's icon item (`cta.<clinit>`'s `.icon(() -> …)` supplier).
    ///
    /// Vanilla owner: `CreativeModeTabs`'s builder chains, which
    /// `assets/vanilla_world_facts_1211.json` records per tab as `icon`. Megu
    /// owner: this table for the standalone catalog, overridden by
    /// [`CreativeCatalog::icon_of`] as soon as the artifact is loaded, and
    /// pinned to the artifact by the
    /// `tab_icons_match_the_vanilla_facts` test.
    pub const fn icon(self) -> &'static str {
        match self {
            Self::BuildingBlocks => "minecraft:bricks",
            Self::ColoredBlocks => "minecraft:cyan_wool",
            Self::NaturalBlocks => "minecraft:grass_block",
            Self::FunctionalBlocks => "minecraft:oak_sign",
            Self::Redstone => "minecraft:redstone",
            Self::ToolsUtilities => "minecraft:diamond_pickaxe",
            Self::Combat => "minecraft:netherite_sword",
            Self::FoodDrinks => "minecraft:golden_apple",
            Self::Ingredients => "minecraft:iron_ingot",
            Self::SpawnEggs => "minecraft:pig_spawn_egg",
            Self::OperatorUtilities => "minecraft:command_block",
            Self::Search => "minecraft:compass",
            Self::SurvivalInventory => "minecraft:chest",
        }
    }

    /// `true` when vanilla draws the panel title at `(8, 6)`
    /// (`cta.showTitle`, cleared by `.hideTitle()` on the search and inventory
    /// tabs, whose panels are their own chrome).
    pub const fn shows_title(self) -> bool {
        !matches!(self, Self::Search | Self::SurvivalInventory)
    }

    /// The tab's displayed title: the installed translation of
    /// [`title_key`](Self::title_key), else the English [`label`](Self::label)
    /// the jar's `en_us.json` spells.
    pub fn title(self) -> String {
        creative_translation(self.title_key()).unwrap_or_else(|| self.label().to_owned())
    }

    /// Vanilla 1.21.1 placement of this tab.
    ///
    /// Vanilla owner: `CreativeModeInventoryScreen` (`fpi`) for the `26×32`
    /// sprites, the `27` px pitch and the two strip offsets, plus
    /// `CreativeModeTabs` (`ctb`) for each tab's row/column, right-alignment and
    /// panel texture. Megu owner: this table.
    ///
    /// Each row carries the vanilla tab id it mirrors, so
    /// `assets/vanilla_world_facts_1211.json` `creative_tabs.tabs[]` checks
    /// `row`, `column`, `icon`, `aligned_right`, and `background_texture` in
    /// `tab_layout_matches_the_vanilla_facts` whenever either side drifts.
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
            Self::SpawnEggs => TabLayout::bottom("minecraft:spawn_eggs", 4),
            Self::OperatorUtilities => TabLayout::bottom_right("minecraft:op_blocks", 5),
            Self::Search => TabLayout::search(),
            Self::SurvivalInventory => TabLayout::inventory(),
        }
    }

    /// Vanilla `fpi.b(cta)`: panel-local x of the `26` px tab sprite. A tab the
    /// builder marked `alignedRight` is mirrored off the panel's right edge, so
    /// the strip's last column ends flush with the panel.
    pub const fn tab_x(self) -> i32 {
        let layout = self.layout();
        vm::creative_tab_x(layout.column, layout.aligned_right)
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
        let index = layout.column.min(TAB_COLUMNS - 1) + 1;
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

    /// A `.alignedRight()` bottom tab (`cta.<clinit>`'s operator chain), so
    /// its column is mirrored off the panel instead of taken at pitch.
    const fn bottom_right(fact_id: &'static str, column: usize) -> Self {
        Self {
            fact_id,
            row: CreativeTabRow::Bottom,
            column,
            aligned_right: true,
            panel: CreativePanelTexture::Items,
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

// ---------------------------------------------------------------------------
// Localised labels
// ---------------------------------------------------------------------------

/// Process-wide translation table installed by the embedding client.
///
/// Vanilla resolves item names, tab titles and the search placeholder through
/// the loaded language file (`en_us.json` and its siblings). This crate stays
/// zero-dependency and carries no copy of that jar data, so the host installs
/// the rows it loaded and every label below reads them — the same seam
/// [`set_creative_catalog`] uses for the registry.
static INSTALLED_TRANSLATIONS: RwLock<Option<Arc<BTreeMap<String, String>>>> = RwLock::new(None);

/// Install the language rows the host loaded, keyed by their vanilla
/// translation key (`minecraft:oak_planks` for item names — the same
/// `getDescriptionId` spelling the jar's `en_us.json` uses — and
/// `itemGroup.…` for the tab titles).
pub fn set_creative_translations(rows: impl IntoIterator<Item = (String, String)>) {
    let table: BTreeMap<String, String> = rows.into_iter().collect();
    if let Ok(mut slot) = INSTALLED_TRANSLATIONS.write() {
        *slot = Some(Arc::new(table));
    }
}

/// Drop the installed language rows, so labels fall back to the item id.
pub fn clear_creative_translations() {
    if let Ok(mut slot) = INSTALLED_TRANSLATIONS.write() {
        *slot = None;
    }
}

/// The installed translation of `key`, when the host supplied one.
pub fn creative_translation(key: &str) -> Option<String> {
    let slot = INSTALLED_TRANSLATIONS.read().ok()?;
    let table = slot.as_ref()?;
    table.get(key).cloned()
}

/// `key`'s installed translation, else its `minecraft:`-stripped path rendered
/// as words (`oak_planks` → `Oak Planks`) — the readable stand-in vanilla never
/// needs because its language file always resolves.
pub fn creative_label(key: &str) -> String {
    if let Some(text) = creative_translation(key) {
        return text;
    }
    humanize_id(key)
}

/// The label a tooltip and the search field show for one stack: the jar's
/// localized name when installed, else the humanized item id.
pub fn creative_item_label(item: &CreativeItem) -> String {
    creative_label(&item.name)
}

/// `oak_planks` → `Oak Planks`, `acacia_door` → `Acacia Door`. Purely
/// mechanical: vanilla never reaches it once a language file is loaded.
fn humanize_id(key: &str) -> String {
    let path = registry_path(key);
    let mut label = String::with_capacity(path.len());
    for word in path.split('_').filter(|word| !word.is_empty()) {
        if !label.is_empty() {
            label.push(' ');
        }
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            label.extend(first.to_uppercase());
            label.extend(chars);
        }
    }
    if label.is_empty() {
        key.to_string()
    } else {
        label
    }
}

/// Vanilla's three pointer buttons (`GuiEventListener.mouseClicked`'s
/// `button` argument).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreativeMouseButton {
    Left = 0,
    Right = 1,
    Middle = 2,
}

/// What the host must send after one creative pointer event.
///
/// Vanilla owner: `ItemPickerMenu`/`CreativeModeInventoryScreen.slotClicked`
/// plus `ServerboundSetCreativeModeSlotPacket` (`0x32`), whose `slot` is a
/// player-menu index, `-1` for "drop the carried stack into the world". Megu
/// owner: this enum — one variant per packet shape the host has to emit, so
/// the model never guesses at the wire.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CreativeMouseAction {
    /// `SetCreativeModeSlot { slot, item }` for a player-menu slot `5..=45`;
    /// `item: None` clears it.
    SetSlot { slot: i16, item: Option<CreativeItem> },
    /// `SetCreativeModeSlot { slot: -1, item }` — vanilla
    /// `handleCreativeModeItemDrop`, which spawns the stack in the world.
    DropCarried { stack: Option<CreativeItem> },
    /// Vanilla's shift-click on the destroy well: every player-menu slot the
    /// survival tab mirrors (`5..=45`) is cleared, hotbar and armour included.
    ClearAllInventory,
    /// The selected tab changed; the host may refresh cached catalog rows.
    SelectTab { tab: CreativeTab },
    /// The search field took focus; typed characters now edit the query.
    FocusSearch,
    /// The catalog scrolled to first visible row `row`.
    Scroll { row: usize },
    /// The screen closed (the carried stack was already dropped or discarded).
    Close,
}

/// What the pointer is over, for hover chrome and tooltips.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CreativeHover {
    /// A tab frame, selected or not.
    Tab(CreativeTab),
    /// A catalog cell: the item it shows and the stack a pick-up hands over.
    Catalog { index: usize, item: CreativeItem },
    /// A player-menu slot (`5..=45`) in the local mirror.
    PlayerSlot { slot: i16, item: Option<CreativeItem> },
    /// The destroy-item well.
    DestroyItem,
    /// The search field.
    SearchBox,
    /// The scrollbar track or thumb.
    Scroller,
}

/// The destroy well's hover text.
///
/// Vanilla's destroy slot carries no stack and therefore no tooltip, and the
/// jar has no `itemGroup` key for it (`en_us.json` names only the ten tab
/// titles), so this is the one label here that is Megu's own rather than jar
/// data: the well has to explain itself once the panel PNG is the only affordance.
const DESTROY_ITEM_TOOLTIP: &str = "Destroy Item";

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

/// Hotbar array index of a player-menu slot, or `None` for the other slots.
fn hotbar_index(slot: i16) -> Option<usize> {
    let local = slot - vm::CREATIVE_HOTBAR_SLOT_FIRST;
    usize::try_from(local)
        .ok()
        .filter(|index| *index < vm::CREATIVE_HOTBAR_SLOTS)
}

/// A drag in flight over the survival tab's player slots
/// (`AbstractContainerScreen.mouseDragged` → `ClickType.QUICK_CRAFT`).
#[derive(Clone, Debug, PartialEq, Eq)]
struct CreativeDrag {
    /// The button that started the drag (`0` distributes evenly, `1` one each).
    button: CreativeMouseButton,
    /// Slots the pointer has already crossed, in visit order.
    visited: Vec<i16>,
    /// `true` when the press carried a stack and placement waits for the
    /// release (so a drag can quick-craft instead); `false` when the press
    /// picked a stack up.
    deferred_place: bool,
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
    /// Live mirror of the player menu's slots `0..=45` — the survival tab's
    /// armour (`5..=8`), main inventory (`9..=35`), hotbar (`36..=44`) and
    /// offhand (`45`). Slots `0..=4` are the crafting grid vanilla parks
    /// off-panel, so the mirror never renders them.
    pub slots: [Option<CreativeItem>; PLAYER_SLOTS],
    /// Vanilla `CreativeModeInventoryScreen.displayOperatorCreativeTab`:
    /// `player.canUseGameMasterBlocks() && options.operatorItemsTab()`. The
    /// operator tab is only in the strip while this holds.
    pub operator_access: bool,
    /// Vanilla `Options.advancedItemTooltips` — appends the registry id to the
    /// hover tooltip.
    pub advanced_tooltips: bool,
    /// The pointer, in GUI units, when it is over the screen.
    pub cursor: Option<(i32, i32)>,
    /// Vanilla `fpi.U`: the scrollbar fraction the thumb and page both follow.
    scroll_fraction: f32,
    /// Whether a press on the scrollbar track is still dragging it
    /// (`fpi.V`, `isScrolling`).
    scroll_dragging: bool,
    /// The player-slot drag in flight, if any.
    drag: Option<CreativeDrag>,
    /// Logical viewport the pointer coordinates are measured against. The
    /// pointer API has no viewport argument, so the host publishes it once per
    /// frame with [`set_viewport`](Self::set_viewport).
    viewport: (u32, u32),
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
            slots: std::array::from_fn(|_| None),
            operator_access: false,
            advanced_tooltips: false,
            cursor: None,
            scroll_fraction: 0.0,
            scroll_dragging: false,
            drag: None,
            viewport: (0, 0),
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
            // Vanilla's search tab matches the localized name the player reads,
            // so the query has to reach the same string the tooltip shows.
            .filter(move |item| q.is_empty() || item.name.to_lowercase().contains(&q)
                || creative_item_label(item).to_lowercase().contains(&q))
    }

    /// Number of rows needed by the current filtered catalog.
    pub fn filtered_row_count(&self) -> usize {
        self.filtered_items().count().div_ceil(GRID_COLS)
    }

    // -- visibility, viewport and pointer ------------------------------------

    /// Publish the logical viewport the pointer coordinates are measured in.
    ///
    /// [`handle_mouse_click`](Self::handle_mouse_click) takes GUI-unit pointer
    /// coordinates, so the host hands the panel's coordinate owner over once
    /// per frame (it already holds that value: `GuiSpace::logical_size`).
    pub fn set_viewport(&mut self, viewport_w: u32, viewport_h: u32) {
        self.viewport = (viewport_w, viewport_h);
    }

    /// The viewport published by [`set_viewport`](Self::set_viewport).
    pub fn viewport(&self) -> (u32, u32) {
        self.viewport
    }

    /// Record the pointer for hover chrome and for the carried stack's icon.
    pub fn set_cursor(&mut self, cursor: Option<(i32, i32)>) {
        self.cursor = cursor;
    }

    /// Vanilla `CreativeModeInventoryScreen.displayOperatorCreativeTab`.
    pub fn set_operator_access(&mut self, access: bool) {
        self.operator_access = access;
        if !access && self.tab == CreativeTab::OperatorUtilities {
            // Vanilla rebuilds the tab strip and reselects the default tab.
            self.select_tab(CreativeTab::BuildingBlocks);
        }
    }

    /// Whether this tab is in the strip at all — every tab except the
    /// operator one, which vanilla only shows to a game-master with
    /// `options.operatorItemsTab()` on.
    pub const fn tab_visible(&self, tab: CreativeTab) -> bool {
        match tab {
            CreativeTab::OperatorUtilities => self.operator_access,
            _ => true,
        }
    }

    /// The tabs the strip paints, in `CreativeTab::ALL` order.
    pub fn visible_tabs(&self) -> impl Iterator<Item = CreativeTab> + '_ {
        CreativeTab::ALL
            .into_iter()
            .filter(move |tab| self.tab_visible(*tab))
    }

    // -- player-menu slot mirror ---------------------------------------------

    /// Replace the mirror with the slots the host synchronized.
    ///
    /// Rows outside `5..=45` are ignored: vanilla's picker menu never renders
    /// the five crafting slots, so carrying them would only invite a packet
    /// against a slot the server does not have.
    pub fn sync_player_inventory(
        &mut self,
        slots: impl IntoIterator<Item = (i16, Option<CreativeItem>)>,
    ) {
        for (slot, item) in slots {
            self.set_player_slot(slot, item);
        }
    }

    /// Mirror one player-menu slot, or ignore an id the survival tab cannot
    /// show. The nine hotbar rows are also the content tabs' hotbar display, so
    /// the two views of the player's hotbar cannot disagree.
    pub fn set_player_slot(&mut self, slot: i16, item: Option<CreativeItem>) {
        let Ok(index) = usize::try_from(slot) else {
            return;
        };
        if let Some(cell) = self.slots.get_mut(index) {
            *cell = item.clone();
        }
        if let Some(local) = hotbar_index(slot) {
            self.hotbar[local] = item;
        }
    }

    /// The mirrored contents of one player-menu slot.
    ///
    /// The nine hotbar rows are the one array both tab kinds paint — the
    /// content tabs' hotbar strip and the survival tab's rows `36..=44` are the
    /// same nine player slots — so `hotbar` is the single authority for them and
    /// [`set_player_slot`](Self::set_player_slot) keeps the mirror in step.
    pub fn player_slot(&self, slot: i16) -> Option<&CreativeItem> {
        if let Some(local) = hotbar_index(slot) {
            return self.hotbar.get(local).and_then(Option::as_ref);
        }
        usize::try_from(slot)
            .ok()
            .and_then(|index| self.slots.get(index))
            .and_then(Option::as_ref)
    }

    /// Vanilla `fpi.selectTab`'s rectangle for one player-menu slot, in GUI
    /// units. `None` for the crafting slots vanilla parks off-panel.
    pub fn player_slot_rect(&self, slot: i16, viewport_w: u32, viewport_h: u32) -> Option<UiRect> {
        let (x, y) = vm::creative_player_slot_origin(slot)?;
        let panel = self.panel_rect(viewport_w, viewport_h);
        Some(UiRect::new(
            panel.x + x,
            panel.y + y,
            SLOT as u32,
            SLOT as u32,
        ))
    }

    /// The player-menu slot under a GUI-unit point of the survival tab.
    pub fn player_slot_at(&self, x: i32, y: i32, viewport_w: u32, viewport_h: u32) -> Option<i16> {
        (vm::CREATIVE_ARMOR_SLOT_FIRST..=vm::CREATIVE_OFFHAND_SLOT)
            .find(|slot| {
                self.player_slot_rect(*slot, viewport_w, viewport_h)
                    .is_some_and(|rect| rect.contains(x, y))
            })
    }

    /// Vanilla `fpi.renderBg`'s player preview well on the survival tab:
    /// `leftPos + 73 .. leftPos + 105`, `topPos + 6 .. topPos + 49`.
    pub fn player_preview_rect(&self, viewport_w: u32, viewport_h: u32) -> UiRect {
        let panel = self.panel_rect(viewport_w, viewport_h);
        UiRect::new(
            panel.x + vm::CREATIVE_PREVIEW_X,
            panel.y + vm::CREATIVE_PREVIEW_Y,
            vm::CREATIVE_PREVIEW_W as u32,
            vm::CREATIVE_PREVIEW_H as u32,
        )
    }

    /// Cursor-tracked paper-doll angles for the preview well — the same
    /// `InventoryScreen.renderEntityInInventoryFollowsMouse` mapping
    /// [`crate::container_screen::PlayerPaperDollView`] carries, so the 3D
    /// model the host renders turns with the pointer here too.
    pub fn paper_doll_view(&self) -> crate::container_screen::PlayerPaperDollView {
        let (w, h) = self.viewport;
        let rect = self.player_preview_rect(w, h);
        let cursor = self.cursor.map(|(x, y)| (x as f32, y as f32));
        crate::container_screen::PlayerPaperDollView::from_rect_and_pointer(
            [
                rect.x as f32,
                rect.y as f32,
                rect.w as f32,
                rect.h as f32,
            ],
            cursor,
        )
    }

    // -- scrollbar -----------------------------------------------------------

    /// `fpi.b(double, double)`'s drag target: `(leftPos + 175, topPos + 18)`,
    /// `14 × 112` — wider than the `12×15` thumb so the groove is grabbable.
    pub fn scroll_track_rect(&self, viewport_w: u32, viewport_h: u32) -> Option<UiRect> {
        if !self.tab.has_scroll_bar() {
            return None;
        }
        let panel = self.panel_rect(viewport_w, viewport_h);
        Some(UiRect::new(
            panel.x + SCROLL_X,
            panel.y + SCROLL_Y,
            SCROLL_TRACK_W as u32,
            SCROLL_TRACK_H as u32,
        ))
    }

    /// The `12×15` thumb at the offset `fpi.renderBg` computes.
    pub fn scroll_thumb_rect(&self, viewport_w: u32, viewport_h: u32) -> Option<UiRect> {
        self.scroll_track_rect(viewport_w, viewport_h)?;
        let panel = self.panel_rect(viewport_w, viewport_h);
        Some(UiRect::new(
            panel.x + SCROLL_X,
            panel.y + SCROLL_Y + vm::creative_scroll_offset(self.scroll_fraction),
            SCROLL_W as u32,
            SCROLL_H as u32,
        ))
    }

    /// Vanilla `fpi.U`, the scrollbar fraction the thumb rides.
    pub fn scroll_fraction(&self) -> f32 {
        self.scroll_fraction
    }

    /// Set the scroll fraction and snap the visible row onto it
    /// (`fpi$b.a(float)` → `Mth.floor(fraction * rows + 0.5)`).
    pub fn set_scroll_fraction(&mut self, fraction: f32) {
        let fraction = if fraction.is_finite() {
            fraction.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.scroll_fraction = fraction;
        self.scroll = self.row_for_fraction(fraction);
    }

    /// `fpi$b.l()`: the last first-visible row (`ceil(slots / 9) - 5`).
    pub fn max_scroll_row(&self) -> usize {
        self.filtered_row_count().saturating_sub(GRID_ROWS)
    }

    /// `fpi$b.a(float)`: the first-visible row a fraction selects.
    pub fn row_for_fraction(&self, fraction: f32) -> usize {
        let rows = self.max_scroll_row() as f32;
        let row = (fraction.clamp(0.0, 1.0) * rows + 0.5) as usize;
        row.min(self.max_scroll_row())
    }

    /// The fraction that puts first-visible row `row` under the thumb.
    pub fn fraction_for_row(&self, row: usize) -> f32 {
        let max_row = self.max_scroll_row();
        if max_row == 0 {
            return 0.0;
        }
        (row.min(max_row) as f32) / max_row as f32
    }

    pub fn set_search(&mut self, text: impl Into<String>) {
        self.search = text.into();
        self.scroll = 0;
        self.scroll_fraction = 0.0;
    }

    pub fn type_search_char(&mut self, ch: char) {
        if ch.is_control() {
            return;
        }
        self.search_focused = true;
        self.search.push(ch);
        self.scroll = 0;
        self.scroll_fraction = 0.0;
    }

    pub fn search_backspace(&mut self) {
        self.search.pop();
        self.scroll = 0;
        self.scroll_fraction = 0.0;
    }

    /// Scroll by whole catalog rows, clamped to the valid row window. The
    /// scrollbar fraction follows, so the thumb never lags the page.
    pub fn scroll_by(&mut self, rows: i32) {
        let max_row = self.max_scroll_row();
        self.scroll = (self.scroll as i64 + i64::from(rows)).clamp(0, max_row as i64) as usize;
        self.scroll_fraction = self.fraction_for_row(self.scroll);
    }

    /// Vanilla mouse-wheel scrolling: `fpi$b.a(float, double)` moves the
    /// fraction by `direction / maxRow`, then snaps the page onto it.
    pub fn scroll_wheel(&mut self, direction: f64) {
        let rows = self.max_scroll_row();
        if rows == 0 || !direction.is_finite() {
            return;
        }
        self.set_scroll_fraction(self.scroll_fraction - (direction / rows as f64) as f32);
    }

    /// Vanilla `fpi.a(cta)`: select a tab, clear the page and re-arm search
    /// typing — the search tab is the only one whose text field stays editable.
    pub fn select_tab(&mut self, tab: CreativeTab) {
        self.tab = tab;
        self.scroll = 0;
        self.scroll_fraction = 0.0;
        self.scroll_dragging = false;
        self.drag = None;
        self.search_focused = tab == CreativeTab::Search;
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
    /// unlike the pre-fix layout, the two hit regions cannot overlap. On the
    /// survival tab this is vanilla's `new Slot(container, 0, 173, 112)`; on a
    /// content tab it is the same well, which vanilla's picker menu only
    /// carries on the inventory tab — Megu keeps the gesture available on every
    /// tab so the carried stack always has a discard target.
    pub fn trash_slot_rect(&self, viewport_w: u32, viewport_h: u32) -> UiRect {
        let panel = self.panel_rect(viewport_w, viewport_h);
        UiRect::new(
            panel.x + TRASH_X,
            panel.y + TRASH_Y,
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
    ///
    /// The survival tab reports its mirrored player slots instead of the
    /// catalog grid, because that is what the tab paints; the hotbar row is the
    /// same nine slots there, so it keeps reporting `Hotbar` on content tabs
    /// only.
    pub fn hit_test(&self, x: i32, y: i32, viewport_w: u32, viewport_h: u32) -> Option<CreativeClick> {
        for tab in self.visible_tabs() {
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
        if self.tab == CreativeTab::SurvivalInventory {
            if let Some(slot) = self.player_slot_at(x, y, viewport_w, viewport_h) {
                return Some(CreativeClick::PlayerSlot(slot));
            }
        } else {
            for i in 0..GRID_VISIBLE {
                if self.catalog_slot_rect(i, viewport_w, viewport_h).is_some_and(|r| r.contains(x, y)) {
                    return Some(CreativeClick::Item(i));
                }
            }
        }
        if self.trash_slot_rect(viewport_w, viewport_h).contains(x, y) {
            return Some(CreativeClick::Trash);
        }
        if self.tab != CreativeTab::SurvivalInventory {
            for slot in 0..vm::CREATIVE_HOTBAR_SLOTS {
                if self
                    .hotbar_slot_rect(slot as u8, viewport_w, viewport_h)
                    .is_some_and(|r| r.contains(x, y))
                {
                    return Some(CreativeClick::Hotbar(slot as u8));
                }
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
                self.select_tab(tab);
                None
            }
            CreativeClick::SearchBox => {
                self.search_focused = true;
                None
            }
            // Legacy bridge for the survival tab: the rich model decides, and
            // its `SetSlot` outcome is projected onto the `0x32` action the
            // current host adapter already dispatches.
            CreativeClick::PlayerSlot(slot) => {
                let actions: Vec<CreativeMouseAction> = if self.carried.is_some() {
                    self.place_carried(slot, CreativeMouseButton::Left)
                        .into_iter()
                        .collect()
                } else {
                    self.pick_carried(slot, CreativeMouseButton::Left)
                        .into_iter()
                        .collect()
                };
                actions.into_iter().find_map(legacy_creative_action)
            }
            _ => None,
        }
    }

    // -- vanilla pointer model -----------------------------------------------

    /// The largest stack the creative inventory hands out for `item` — the
    /// count a pick-up carries and the target vanilla's `ClickType.CLONE`
    /// copies (`getItem().copyWithCount(getMaxStackSize())`).
    pub fn max_stack_size(&self, item: &CreativeItem) -> i32 {
        creative_count(&item.name).max(item.count).max(1)
    }

    /// The tab whose `26×32` sprite covers a GUI-unit point. Vanilla asks the
    /// strip before anything else (`fpi.mouseClicked`), because the top row
    /// hangs above the panel and would otherwise be unreachable.
    pub fn tab_at(&self, x: i32, y: i32, viewport_w: u32, viewport_h: u32) -> Option<CreativeTab> {
        self.visible_tabs().find(|tab| {
            self.tab_hit_rect(*tab, viewport_w, viewport_h)
                .is_some_and(|rect| rect.contains(x, y))
        })
    }

    /// What a GUI-unit point is over, in the order vanilla's own hit tests run:
    /// tab strip, search field, scroller, then the menu.
    pub fn hover_at(
        &self,
        x: i32,
        y: i32,
        viewport_w: u32,
        viewport_h: u32,
    ) -> Option<CreativeHover> {
        if let Some(tab) = self.tab_at(x, y, viewport_w, viewport_h) {
            return Some(CreativeHover::Tab(tab));
        }
        if self.search_box_rect(viewport_w, viewport_h).contains(x, y) {
            return Some(CreativeHover::SearchBox);
        }
        if self.trash_slot_rect(viewport_w, viewport_h).contains(x, y) {
            return Some(CreativeHover::DestroyItem);
        }
        if self
            .scroll_track_rect(viewport_w, viewport_h)
            .is_some_and(|rect| rect.contains(x, y))
        {
            return Some(CreativeHover::Scroller);
        }
        if self.tab == CreativeTab::SurvivalInventory {
            if let Some(slot) = self.player_slot_at(x, y, viewport_w, viewport_h) {
                return Some(CreativeHover::PlayerSlot {
                    slot,
                    item: self.player_slot(slot).cloned(),
                });
            }
        } else {
            for index in 0..GRID_VISIBLE {
                let Some(rect) = self.catalog_slot_rect(index, viewport_w, viewport_h) else {
                    continue;
                };
                if !rect.contains(x, y) {
                    continue;
                }
                let absolute = self.scroll * GRID_COLS + index;
                let item = self.filtered_items().nth(absolute).cloned();
                return item.map(|item| CreativeHover::Catalog { index, item });
            }
            // The content tabs' hotbar strip is player-menu slots `36..=44`
            // (`fpi$b.<init>` adds them at `(9 + i * 18, 112)`); only the
            // legacy `CreativeClick` spells those rows `Hotbar(i)`.
            for local in 0..vm::CREATIVE_HOTBAR_SLOTS {
                let Some(rect) = self.hotbar_slot_rect(local as u8, viewport_w, viewport_h) else {
                    continue;
                };
                if !rect.contains(x, y) {
                    continue;
                }
                let slot = vm::CREATIVE_HOTBAR_SLOT_FIRST + local as i16;
                return Some(CreativeHover::PlayerSlot {
                    slot,
                    item: self.player_slot(slot).cloned(),
                });
            }
        }
        None
    }

    /// [`hover_at`](Self::hover_at) against the viewport published with
    /// [`set_viewport`](Self::set_viewport).
    pub fn hover(&self, pos: (i32, i32)) -> Option<CreativeHover> {
        let (w, h) = self.viewport;
        if w == 0 || h == 0 {
            return None;
        }
        self.hover_at(pos.0, pos.1, w, h)
    }

    /// Vanilla `fpl.mouseClicked`: the tab strip first, then the search field,
    /// then the scroller, then the menu — `fpi.mouseClicked` returns before
    /// `super.mouseClicked` for each of those, so a tab press never also
    /// reaches the slot under it.
    ///
    /// `ctrl` is vanilla's `hasControlDown()`. Wave 1 gives it the Pick Block
    /// meaning the host needs: a middle-click with `ctrl` puts the cloned stack
    /// straight into the hotbar instead of onto the cursor.
    ///
    /// `pos` is in GUI units, so the host publishes the logical viewport with
    /// [`set_viewport`](Self::set_viewport) once per frame; without one the
    /// method has no coordinate space to hit-test against and returns nothing.
    pub fn handle_mouse_click(
        &mut self,
        pos: (i32, i32),
        button: CreativeMouseButton,
        shift: bool,
        ctrl: bool,
    ) -> Vec<CreativeMouseAction> {
        self.cursor = Some(pos);
        let (w, h) = self.viewport;
        if w == 0 || h == 0 {
            return Vec::new();
        }
        let (x, y) = pos;
        if let Some(tab) = self.tab_at(x, y, w, h) {
            self.select_tab(tab);
            return vec![CreativeMouseAction::SelectTab { tab }];
        }
        if self.search_box_rect(w, h).contains(x, y) {
            self.search_focused = true;
            return vec![CreativeMouseAction::FocusSearch];
        }
        if self.scroll_track_rect(w, h).is_some_and(|rect| rect.contains(x, y)) {
            self.scroll_dragging = true;
            let panel = self.panel_rect(w, h);
            self.set_scroll_fraction(vm::creative_scroll_fraction(y, panel.y));
            return vec![CreativeMouseAction::Scroll { row: self.scroll }];
        }
        let panel = self.panel_rect(w, h);
        if panel.contains(x, y) && x >= panel.right() - 12 && y <= panel.y + 20 {
            return vec![CreativeMouseAction::Close];
        }
        match self.hover_at(x, y, w, h) {
            Some(CreativeHover::Tab(tab)) => {
                self.select_tab(tab);
                vec![CreativeMouseAction::SelectTab { tab }]
            }
            Some(CreativeHover::SearchBox) => {
                self.search_focused = true;
                vec![CreativeMouseAction::FocusSearch]
            }
            Some(CreativeHover::Scroller) => {
                self.scroll_dragging = true;
                self.set_scroll_fraction(vm::creative_scroll_fraction(y, panel.y));
                vec![CreativeMouseAction::Scroll { row: self.scroll }]
            }
            Some(CreativeHover::Catalog { item, .. }) => {
                self.click_catalog(&item, button, shift, ctrl)
            }
            Some(CreativeHover::PlayerSlot { slot, item }) => {
                self.click_player_slot(slot, item, button, shift)
            }
            Some(CreativeHover::DestroyItem) => self.click_destroy_item(shift),
            // `fpi.slotClicked`'s `isOutsidePanel` branch:
            // `handleCreativeModeItemDrop` spawns the carried stack in the
            // world. A press inside the panel that hits no slot is not a drop —
            // vanilla only drops once the pointer has left the panel.
            None => {
                if panel.contains(x, y) {
                    return Vec::new();
                }
                let stack = self.carried.take();
                stack
                    .map(|stack| vec![CreativeMouseAction::DropCarried { stack: Some(stack) }])
                    .unwrap_or_default()
            }
        }
    }

    /// Vanilla `fpl.mouseDragged`: the scroller follows the pointer while its
    /// press is held, and a press on a player slot quick-crafts across every
    /// slot the pointer crosses.
    pub fn handle_mouse_drag(
        &mut self,
        pos: (i32, i32),
        button: CreativeMouseButton,
    ) -> Vec<CreativeMouseAction> {
        self.cursor = Some(pos);
        let (w, h) = self.viewport;
        if w == 0 || h == 0 {
            return Vec::new();
        }
        if self.scroll_dragging {
            let panel = self.panel_rect(w, h);
            self.set_scroll_fraction(vm::creative_scroll_fraction(pos.1, panel.y));
            return vec![CreativeMouseAction::Scroll { row: self.scroll }];
        }
        let Some(dragging) = self.drag.as_ref().map(|drag| drag.button) else {
            return Vec::new();
        };
        if dragging != button || self.tab != CreativeTab::SurvivalInventory {
            return Vec::new();
        }
        let Some(slot) = self.player_slot_at(pos.0, pos.1, w, h) else {
            return Vec::new();
        };
        let known = self
            .drag
            .as_ref()
            .is_some_and(|drag| drag.visited.contains(&slot));
        if known {
            return Vec::new();
        }
        if let Some(drag) = self.drag.as_mut() {
            drag.visited.push(slot);
        }
        Vec::new()
    }

    /// Vanilla `fpl.mouseReleased`: stop dragging the scroller, then commit a
    /// quick-craft — `getQuickCraftPlaceCount` hands every crossed slot
    /// `carried.count / slots.size()` on a left drag and exactly one item on a
    /// right drag, and the carried stack is emptied afterwards.
    pub fn handle_mouse_release(
        &mut self,
        pos: (i32, i32),
        button: CreativeMouseButton,
    ) -> Vec<CreativeMouseAction> {
        self.scroll_dragging = false;
        let Some(drag) = self.drag.take() else {
            return Vec::new();
        };
        if drag.button != button {
            return Vec::new();
        }
        if drag.visited.len() > 1 {
            return self.distribute_drag(&drag);
        }
        let Some(slot) = drag.visited.first().copied() else {
            return Vec::new();
        };
        self.cursor = Some(pos);
        if drag.deferred_place {
            return self.place_carried(slot, button).into_iter().collect();
        }
        // The press already picked the stack up; a release on the same slot has
        // nothing left to do.
        Vec::new()
    }

    /// Pick one catalog stack up onto the cursor.
    fn click_catalog(
        &mut self,
        item: &CreativeItem,
        button: CreativeMouseButton,
        shift: bool,
        ctrl: bool,
    ) -> Vec<CreativeMouseAction> {
        let max = self.max_stack_size(item);
        // Shift-click (and ctrl+middle, the Wave 1 Pick Block gesture) moves a
        // whole stack into the player's own inventory instead of the cursor.
        if shift || (ctrl && button == CreativeMouseButton::Middle) {
            let Some(slot) = self.first_empty_player_slot() else {
                return Vec::new();
            };
            let placed = CreativeItem {
                item_id: item.item_id,
                name: item.name.clone(),
                count: max,
            };
            self.set_player_slot(slot, Some(placed.clone()));
            return vec![CreativeMouseAction::SetSlot {
                slot,
                item: Some(placed),
            }];
        }
        let count = match button {
            CreativeMouseButton::Left | CreativeMouseButton::Middle => max,
            CreativeMouseButton::Right => 1,
        };
        let carried = CreativeItem {
            item_id: item.item_id,
            name: item.name.clone(),
            count,
        };
        self.carried = Some(carried);
        Vec::new()
    }

    /// One press on a mirrored player slot.
    fn click_player_slot(
        &mut self,
        slot: i16,
        item: Option<CreativeItem>,
        button: CreativeMouseButton,
        shift: bool,
    ) -> Vec<CreativeMouseAction> {
        if shift {
            return self.quick_move(slot).into_iter().collect();
        }
        // Vanilla `ClickType.CLONE`: the cursor receives a full stack of what
        // is hovered, whichever side of the menu it sits on.
        if button == CreativeMouseButton::Middle {
            if let Some(item) = item {
                let count = self.max_stack_size(&item);
                self.carried = Some(CreativeItem { count, ..item });
            }
            return Vec::new();
        }
        if self.carried.is_some() {
            // A press with a carried stack defers placement to the release, so
            // dragging across slots can quick-craft instead.
            self.drag = Some(CreativeDrag {
                button,
                visited: vec![slot],
                deferred_place: true,
            });
            return Vec::new();
        }
        self.drag = Some(CreativeDrag {
            button,
            visited: vec![slot],
            deferred_place: false,
        });
        self.pick_carried(slot, button).into_iter().collect()
    }

    /// The destroy well: a plain click discards the carried stack, and
    /// vanilla's `ItemPickerMenu.quickMoveStack` empties the well itself on a
    /// shift-click — the Wave 1 meaning of that gesture on this well is the
    /// whole player inventory.
    fn click_destroy_item(&mut self, shift: bool) -> Vec<CreativeMouseAction> {
        if shift {
            for slot in vm::CREATIVE_ARMOR_SLOT_FIRST..=vm::CREATIVE_OFFHAND_SLOT {
                self.set_player_slot(slot, None);
            }
            return vec![CreativeMouseAction::ClearAllInventory];
        }
        let had_stack = self.carried.take().is_some();
        if had_stack {
            return vec![CreativeMouseAction::SetSlot { slot: -1, item: None }];
        }
        Vec::new()
    }

    /// The first empty slot the creative inventory may fill: the hotbar first,
    /// then the main inventory — the order `quickMoveStack` walks.
    fn first_empty_player_slot(&self) -> Option<i16> {
        (vm::CREATIVE_HOTBAR_SLOT_FIRST..=vm::CREATIVE_HOTBAR_SLOT_LAST)
            .chain(vm::CREATIVE_MAIN_SLOT_FIRST..=vm::CREATIVE_MAIN_SLOT_LAST)
            .find(|slot| self.player_slot(*slot).is_none())
    }

    /// `pick up` from a player slot: the whole stack on a left click, half of
    /// it (rounded up, like `AbstractContainerMenu.doClick`) on a right click.
    fn pick_carried(
        &mut self,
        slot: i16,
        button: CreativeMouseButton,
    ) -> Option<CreativeMouseAction> {
        let item = self.player_slot(slot).cloned()?;
        let taken = match button {
            CreativeMouseButton::Right => (item.count.saturating_add(1)) / 2,
            _ => item.count,
        }
        .clamp(1, item.count.max(1));
        let left = item.count - taken;
        self.carried = Some(CreativeItem { count: taken, ..item.clone() });
        let remaining = (left > 0).then_some(CreativeItem {
            count: left,
            ..item
        });
        self.set_player_slot(slot, remaining.clone());
        Some(CreativeMouseAction::SetSlot {
            slot,
            item: remaining,
        })
    }

    /// Place, merge or swap the carried stack into `slot`.
    fn place_carried(
        &mut self,
        slot: i16,
        button: CreativeMouseButton,
    ) -> Option<CreativeMouseAction> {
        let carried = self.carried.clone()?;
        let max = self.max_stack_size(&carried);
        let wanted = match button {
            CreativeMouseButton::Right => 1,
            _ => carried.count,
        };
        let existing = self.player_slot(slot).cloned();
        match existing {
            None => {
                let placed = CreativeItem {
                    count: wanted.min(carried.count).max(1),
                    ..carried.clone()
                };
                let left = carried.count - placed.count;
                self.carried = (left > 0).then_some(CreativeItem {
                    count: left,
                    ..carried
                });
                self.set_player_slot(slot, Some(placed.clone()));
                Some(CreativeMouseAction::SetSlot {
                    slot,
                    item: Some(placed),
                })
            }
            Some(existing) if existing.name == carried.name => {
                let room = (max - existing.count).max(0);
                if room <= 0 {
                    return None;
                }
                let moved = wanted.min(room).min(carried.count);
                let merged = CreativeItem {
                    count: existing.count + moved,
                    ..existing
                };
                let left = carried.count - moved;
                self.carried = (left > 0).then_some(CreativeItem {
                    count: left,
                    ..carried
                });
                self.set_player_slot(slot, Some(merged.clone()));
                Some(CreativeMouseAction::SetSlot {
                    slot,
                    item: Some(merged),
                })
            }
            // A different item swaps: the slot's stack goes back onto the cursor.
            Some(existing) => {
                self.carried = Some(existing);
                self.set_player_slot(slot, Some(carried.clone()));
                Some(CreativeMouseAction::SetSlot {
                    slot,
                    item: Some(carried),
                })
            }
        }
    }

    /// `quickMoveStack` between the hotbar and the main inventory.
    fn quick_move(&mut self, slot: i16) -> Option<CreativeMouseAction> {
        let item = self.player_slot(slot).cloned()?;
        let target = if (vm::CREATIVE_HOTBAR_SLOT_FIRST..=vm::CREATIVE_HOTBAR_SLOT_LAST)
            .contains(&slot)
        {
            (vm::CREATIVE_MAIN_SLOT_FIRST..=vm::CREATIVE_MAIN_SLOT_LAST)
                .find(|candidate| self.player_slot(*candidate).is_none())?
        } else if (vm::CREATIVE_MAIN_SLOT_FIRST..=vm::CREATIVE_MAIN_SLOT_LAST).contains(&slot) {
            (vm::CREATIVE_HOTBAR_SLOT_FIRST..=vm::CREATIVE_HOTBAR_SLOT_LAST)
                .find(|candidate| self.player_slot(*candidate).is_none())?
        } else {
            return None;
        };
        self.set_player_slot(slot, None);
        self.set_player_slot(target, Some(item.clone()));
        Some(CreativeMouseAction::SetSlot {
            slot: target,
            item: Some(item),
        })
    }

    /// `getQuickCraftPlaceCount`: `carried.count / visited` per slot on a left
    /// drag, one item per slot on a right drag, the whole stack on a middle
    /// drag — each slot capped by its own room for the item.
    fn distribute_drag(&mut self, drag: &CreativeDrag) -> Vec<CreativeMouseAction> {
        let Some(carried) = self.carried.clone() else {
            return Vec::new();
        };
        let visited = drag.visited.len() as i32;
        if visited == 0 {
            return Vec::new();
        }
        let max = self.max_stack_size(&carried);
        let per = match drag.button {
            CreativeMouseButton::Left => carried.count / visited,
            CreativeMouseButton::Right => 1,
            CreativeMouseButton::Middle => carried.count,
        }
        .max(1);
        let mut remaining = carried.count;
        let mut actions = Vec::with_capacity(drag.visited.len());
        for slot in &drag.visited {
            if remaining <= 0 {
                break;
            }
            let existing = self.player_slot(*slot).cloned();
            let (base, room) = match &existing {
                None => (0, max),
                Some(stack) if stack.name == carried.name => (stack.count, (max - stack.count).max(0)),
                Some(_) => continue,
            };
            let moved = per.min(room).min(remaining);
            if moved <= 0 {
                continue;
            }
            let placed = CreativeItem {
                count: base + moved,
                ..carried.clone()
            };
            self.set_player_slot(*slot, Some(placed.clone()));
            remaining -= moved;
            actions.push(CreativeMouseAction::SetSlot {
                slot: *slot,
                item: Some(placed),
            });
        }
        // A quick-craft that could not place anything leaves the cursor alone
        // rather than destroying the stack it was carrying.
        if actions.is_empty() {
            return actions;
        }
        self.carried = None;
        actions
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
        for tab in self.visible_tabs() {
            if tab != self.tab {
                self.draw_tab(tab, w, h, atlas, out);
            }
        }

        let textured_panel = self.draw_panel(panel, atlas, out);
        self.draw_title(panel, out);
        self.draw_search_field(panel, textured_panel, out);
        self.draw_scroller(panel, atlas, out);
        self.draw_tab(self.tab, w, h, atlas, out);

        if self.tab == CreativeTab::SurvivalInventory {
            self.draw_survival_inventory(w, h, textured_panel, out);
        } else {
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
            for slot in 0..vm::CREATIVE_HOTBAR_SLOTS {
                let Some(rect) = self.hotbar_slot_rect(slot as u8, w, h) else {
                    continue;
                };
                self.draw_slot(
                    rect,
                    !textured_panel,
                    self.hotbar[slot].as_ref(),
                    out,
                );
            }
        }

        self.draw_destroy_item(w, h, textured_panel, out);
        self.draw_carried(w, h, out);
        self.draw_tooltip(w, h, out);
    }

    /// Vanilla `fpi.b(fhz, int, int)`: the tab's title at `(8, 6)` in
    /// `0x404040`, drawn for every tab whose `showTitle` is still set — the
    /// search and inventory panels carry their own chrome instead.
    fn draw_title(&self, panel: UiRect, out: &mut UiDrawList) {
        if !self.tab.shows_title() {
            return;
        }
        let (r, g, b) = vm::CREATIVE_TITLE_RGB;
        out.text_str(
            panel.x + vm::CREATIVE_TITLE_X,
            panel.y + vm::CREATIVE_TITLE_Y,
            1,
            UiColor::rgb(r, g, b),
            &self.tab.title(),
        );
    }

    /// Vanilla's destroy-item well: the survival panel paints the well and the
    /// red X itself, so only the vector fallback has to draw them.
    fn draw_destroy_item(&self, w: u32, h: u32, textured_panel: bool, out: &mut UiDrawList) {
        let trash = self.trash_slot_rect(w, h);
        if !textured_panel {
            out.fill_rect(trash, palette::DANGER);
            out.border_rect(trash, palette::PANEL_BORDER, 1);
            out.text(trash.x + 5, trash.y + 5, 1, palette::TEXT, "X");
            return;
        }
        // The content panels have no destroy well, so the surfaced gesture
        // keeps a visible target instead of an invisible hit region.
        if self.tab != CreativeTab::SurvivalInventory {
            out.text(trash.x + 5, trash.y + 5, 1, palette::TEXT, "X");
        }
    }

    /// The carried stack rides the pointer (`Gui.renderSlot`'s cursor stack),
    /// falling back to the panel's bottom-right corner when the host never
    /// published a pointer.
    fn draw_carried(&self, w: u32, h: u32, out: &mut UiDrawList) {
        let Some(item) = &self.carried else {
            return;
        };
        let panel = self.panel_rect(w, h);
        let origin = self
            .cursor
            .map(|(x, y)| (x - SLOT / 2, y - SLOT / 2))
            .unwrap_or((panel.right() - 24, panel.bottom() - 24));
        let rect = UiRect::new(origin.0, origin.1, SLOT as u32, SLOT as u32);
        out.border_rect(rect, palette::BUTTON_BORDER_HOVER, 1);
        self.draw_slot(rect, false, Some(item), out);
    }

    /// The survival tab: vanilla `fpi.selectTab`'s player-menu layout
    /// (`tab_inventory.png`) — the armour 2×2, the offhand, the player preview,
    /// 27 main slots, 9 hotbar slots and the destroy well.
    fn draw_survival_inventory(&self, w: u32, h: u32, textured_panel: bool, out: &mut UiDrawList) {
        // `fpi.renderBg` blits the preview well's black backing into
        // `(73, 6)..(105, 49)`; `tab_inventory.png` already carries it.
        if !textured_panel {
            out.fill_rect(self.player_preview_rect(w, h), UiColor::rgb(0, 0, 0));
        }
        for slot in vm::CREATIVE_ARMOR_SLOT_FIRST..=vm::CREATIVE_OFFHAND_SLOT {
            let Some(rect) = self.player_slot_rect(slot, w, h) else {
                continue;
            };
            self.draw_slot(rect, !textured_panel, self.player_slot(slot), out);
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

    /// One `26×32` tab frame plus the tab's icon item, which vanilla draws at
    /// `(x + 5, y + 8 + (top ? 1 : -1))` before the frame's own decor.
    ///
    /// The jar sprite already carries the vanilla tab shape, so the textured
    /// path draws no invented chip; the icon is jar data either way
    /// ([`CreativeTab::icon`] / [`CreativeCatalog::icon_of`]).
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
        let textured = atlas
            .and_then(|atlas| atlas.named_sprite(&tab.sprite_key(selected)))
            .map(|uv| out.texture_uv(rect, uv))
            .is_some();
        if !textured {
            out.fill_rect(
                rect,
                if selected {
                    palette::ACCENT
                } else {
                    palette::BUTTON
                },
            );
            out.border_rect(rect, palette::PANEL_BORDER, 1);
        }
        let icon_y = rect.y
            + if tab.row() == CreativeTabRow::Top {
                vm::CREATIVE_TAB_ICON_INSET_Y_TOP
            } else {
                vm::CREATIVE_TAB_ICON_INSET_Y_BOTTOM
            };
        out.item_icon_str(
            UiRect::new(
                rect.x + vm::CREATIVE_TAB_ICON_INSET_X,
                icon_y,
                ICON_PX,
                ICON_PX,
            ),
            self.catalog.icon_of(tab),
        );
        if !textured {
            // The monogram only survives where the sprite is missing, and it
            // sits below the icon so the two never overlap.
            let (monogram_x, monogram_y) = (rect.x + 4, rect.y + TAB_H - 12);
            out.text(monogram_x, monogram_y, 1, palette::TEXT, tab.monogram());
        }
    }

    /// Vanilla `fpi.init`'s search `EditBox` at `(82, 6)`.
    ///
    /// The placeholder is `Component.translatable("itemGroup.search")` (the
    /// jar's `en_us.json` spells it "Search Items") and vanilla draws it on
    /// every tab while the query is empty, so both the textured and the vector
    /// path paint the same hint — the atlas only decides whether the field's
    /// frame comes from the panel PNG or from this painter.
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
        }
        if query.is_empty() {
            let hint = creative_translation(SEARCH_HINT_KEY)
                .unwrap_or_else(|| SEARCH_HINT_FALLBACK.to_owned());
            out.text_str(
                field.x + SEARCH_TEXT_INSET_X,
                field.y + SEARCH_TEXT_INSET_Y,
                1,
                palette::TEXT_DIM,
                &hint,
            );
            return;
        }
        out.text(
            field.x + SEARCH_TEXT_INSET_X,
            field.y + SEARCH_TEXT_INSET_Y,
            1,
            palette::TEXT,
            query,
        );
    }

    /// Vanilla `fpi.renderBg` scroller: a `12×15` thumb inside the `112` px
    /// track at `(175, 18)` that travels `track - 17` px over the scroll
    /// fraction and swaps to `scroller_disabled` while the selected tab fits one
    /// page.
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
        let offset = vm::creative_scroll_offset(self.scroll_fraction);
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
    ///
    /// A catalog item's `name` is its canonical `minecraft:<id>`, which is what
    /// [`UiDrawList::item_icon_str`] resolves against the host's item icon
    /// atlas — so the grid paints real 2D/3D item icons rather than a letter.
    /// The letter survives only for a legacy external list that carried a bare
    /// label instead of a registry id.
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
        let icon = UiRect::new(rect.x + 1, rect.y + 1, ICON_PX, ICON_PX);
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

    /// The vanilla `Tooltip` for whatever the pointer is over: the localized
    /// name of a stack (plus its registry id while `advancedItemTooltips` is
    /// on), a tab's title, the search field's purpose, or the destroy well.
    ///
    /// Vanilla's own item tooltip is `ItemStack.getTooltipLines` — name first,
    /// then the id line when `Options.advancedItemTooltips` — and
    /// [`crate::container_screen`] renders the same two rows, so this painter
    /// matches that style: a `PANEL`/`PANEL_BORDER` frame with 10 px rows.
    fn draw_tooltip(&self, w: u32, h: u32, out: &mut UiDrawList) {
        let Some((x, y)) = self.cursor else {
            return;
        };
        let Some(hover) = self.hover_at(x, y, w, h) else {
            return;
        };
        let lines = self.tooltip_lines(&hover);
        if lines.is_empty() {
            return;
        }
        let width = lines
            .iter()
            .map(|line| text_width(line, 1))
            .max()
            .unwrap_or(0) as i32
            + 6;
        let height = lines.len() as i32 * 10 + 4;
        let (origin_x, origin_y) = default_tooltip_origin(
            w as i32,
            h as i32,
            x,
            y,
            width.max(1),
            height.max(1),
        );
        let rect = UiRect::new(origin_x, origin_y, width.max(1) as u32, height.max(1) as u32);
        out.fill_rect(rect, palette::PANEL);
        out.border_rect(rect, palette::PANEL_BORDER, 1);
        let mut row_y = rect.y + 3;
        for line in lines {
            if row_y + 8 > rect.bottom() - 2 {
                break;
            }
            out.text_shadowed_str(rect.x + 3, row_y, 1, palette::TEXT, &line);
            row_y += 10;
        }
    }

    /// The tooltip rows for one hover target, name first.
    fn tooltip_lines(&self, hover: &CreativeHover) -> Vec<String> {
        match hover {
            CreativeHover::Tab(tab) => vec![tab.title()],
            CreativeHover::Catalog { item, .. } | CreativeHover::PlayerSlot { item: Some(item), .. } => {
                self.item_tooltip(item)
            }
            CreativeHover::PlayerSlot { item: None, .. } => Vec::new(),
            CreativeHover::DestroyItem => vec![DESTROY_ITEM_TOOLTIP.to_owned()],
            CreativeHover::SearchBox => {
                vec![creative_translation(SEARCH_HINT_KEY)
                    .unwrap_or_else(|| SEARCH_HINT_FALLBACK.to_owned())]
            }
            CreativeHover::Scroller => Vec::new(),
        }
    }

    /// `ItemStack.getTooltipLines`: the localized name, then the registry id
    /// while `advancedItemTooltips` is on.
    fn item_tooltip(&self, item: &CreativeItem) -> Vec<String> {
        let mut lines = vec![creative_item_label(item)];
        if self.advanced_tooltips && item.name.contains(':') {
            lines.push(item.name.clone());
        }
        lines
    }

    /// Sprite keys [`Self::render_with_atlas`] samples for this state, in paint
    /// order (panel, scroller, then every visible tab frame).
    pub fn creative_sprite_keys(&self) -> Vec<String> {
        let visible: Vec<CreativeTab> = self.visible_tabs().collect();
        let mut keys = Vec::with_capacity(visible.len() + 2);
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
        for tab in visible {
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
    /// A mirrored player-menu slot on the survival tab (`5..=45`).
    PlayerSlot(i16),
}

/// Project one [`CreativeMouseAction`] onto the legacy
/// [`CreativeInventoryAction`] the current host adapter dispatches.
///
/// The legacy enum only models the three packet shapes the pre-Wave-1 host
/// understood (`SetCreativeSlot`, `ClearSlot`, `Close`); the richer actions
/// (`ClearAllInventory`, `SelectTab`, `FocusSearch`, `Scroll`) have no legacy
/// spelling and are read from [`CreativeMouseAction`] directly by the host that
/// wires them in Wave 1.
fn legacy_creative_action(action: CreativeMouseAction) -> Option<CreativeInventoryAction> {
    match action {
        CreativeMouseAction::SetSlot { slot, item } => Some(match item {
            Some(item) => CreativeInventoryAction::SetCreativeSlot {
                slot,
                item_id: item.item_id,
                count: item.count,
            },
            None => CreativeInventoryAction::ClearSlot { slot },
        }),
        CreativeMouseAction::DropCarried { stack } => Some(match stack {
            Some(item) => CreativeInventoryAction::SetCreativeSlot {
                slot: -1,
                item_id: item.item_id,
                count: item.count,
            },
            None => CreativeInventoryAction::ClearSlot { slot: -1 },
        }),
        CreativeMouseAction::Close => Some(CreativeInventoryAction::Close),
        CreativeMouseAction::ClearAllInventory
        | CreativeMouseAction::SelectTab { .. }
        | CreativeMouseAction::FocusSearch
        | CreativeMouseAction::Scroll { .. } => None,
    }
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
/// belongs to, plus the icon each tab draws.
///
/// Vanilla's own tab split is jar data, and `tools/vanilla_world_facts.py`
/// extracts it (`creative_tabs.tabs[]`: the tab id, its ordered item ids and its
/// icon), so a catalog comes from one of two data paths:
///
/// * [`CreativeCatalog::from_json`] reads that authoritative section, and
///   [`CreativeCatalog::from_assets_dir`] discovers it on disk.
/// * [`CreativeCatalog::from_registries`] classifies the names a host loaded,
///   structurally: block items by their block shape, plain items by their use
///   family. This is the fallback for a host whose jar exposed registries but
///   not the artifact.
///
/// [`CreativeCatalog::builtin`] is the standalone fallback — the minimum the UI
/// contract pins — never a hand-written copy of the registry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CreativeCatalog {
    entries: Vec<CatalogEntry>,
    /// `creative_tabs.tabs[].icon` — the item each tab draws on its frame.
    tab_icons: BTreeMap<CreativeTab, String>,
}

impl CreativeCatalog {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            tab_icons: BTreeMap::new(),
        }
    }

    fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: Vec::with_capacity(capacity),
            tab_icons: BTreeMap::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Record the icon item a tab draws, overriding [`CreativeTab::icon`] —
    /// the seam `creative_tabs.tabs[].icon` comes through.
    pub fn set_tab_icon(&mut self, tab: CreativeTab, icon: impl Into<String>) {
        self.tab_icons.insert(tab, icon.into());
    }

    /// The icon item id a tab draws: the artifact's `icon` when the catalog
    /// carries one, else the standalone [`CreativeTab::icon`] fallback.
    pub fn icon_of(&self, tab: CreativeTab) -> &str {
        self.tab_icons
            .get(&tab)
            .map(String::as_str)
            .unwrap_or_else(|| tab.icon())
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
    /// Three spellings are understood, because the extractor grew them in that
    /// order:
    ///
    /// * `{"creative_tabs": {"building_blocks": [{"name": …, "id": 36}]}}` — an
    ///   object keyed by tab.
    /// * `{"creative_tabs": [{"tab": "food_drinks", "name": …}]}` — a flat list.
    /// * `{"creative_tabs": {"count": 14, "tabs": [{"id": "minecraft:…",
    ///   "items": ["minecraft:oak_log", …], "icon": "minecraft:bricks"}]}}` —
    ///   the shape `tools/vanilla_world_facts.py` writes today, which is the
    ///   authoritative tab split *and* the per-tab icon.
    ///
    /// `None` when the artifact has no such section, so an extractor that does
    /// not split tabs yet reads as "no data" rather than as an empty catalog.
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
                    // The facts section wraps the rows in `tabs`, next to a
                    // `count`; anything else is the tab-keyed object.
                    if tab_key.as_str() == CREATIVE_TABS_ROWS {
                        let JsonValue::Array(rows) = rows else {
                            continue;
                        };
                        for row in rows {
                            catalog.push_fact_row(row);
                        }
                        continue;
                    }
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

    /// One `creative_tabs.tabs[]` row: the tab's id, its ordered item ids and
    /// the icon it draws.
    ///
    /// The facts carry no numeric item ids (the item registry is the wire
    /// table, which this crate cannot link), so every row lands with id `0`;
    /// a host that resolved the registry remaps them through
    /// [`CreativeCatalog::set_item_id`].
    fn push_fact_row(&mut self, row: &JsonValue) {
        let Some(tab) = json_entry_tab_id(row) else {
            return;
        };
        if let Some(icon) = row.get_str("icon") {
            self.set_tab_icon(tab, icon);
        }
        let Some(JsonValue::Array(items)) = row.get("items") else {
            return;
        };
        for item in items {
            let Some(name) = item.as_str() else {
                continue;
            };
            self.push(tab, name, 0, creative_count(name));
        }
    }

    /// Give one catalog row the registry id the host resolved for its name.
    pub fn set_item_id(&mut self, name: &str, item_id: i32) {
        for entry in &mut self.entries {
            if entry.item.name == name {
                entry.item.item_id = item_id;
            }
        }
    }

    /// The first of the generated vanilla artifacts in `dir` that carries a
    /// `creative_tabs` section, classified into a catalog.
    ///
    /// `assets/vanilla_world_facts_1211.json` carries the authoritative split
    /// (fourteen registrations, 1505 ordered rows, one icon per tab), so this
    /// resolves the real catalog with no classification guesswork. A checkout
    /// without the artifact returns `None` and callers fall back to
    /// [`CreativeCatalog::from_registries`].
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
/// The row list inside [`CREATIVE_TABS_SECTION`] on the artifact
/// `tools/vanilla_world_facts.py` writes (`{"count": 14, "tabs": […]}`).
const CREATIVE_TABS_ROWS: &str = "tabs";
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
        // Spawn eggs are the one family no other rule can reach — the vanilla
        // tab even carries the two spawner blocks — so it is asked first, and
        // its own `_spawn_egg` suffix keeps the rule from stealing anything
        // else. The operator families come last among the special cases so the
        // `light`/`structure`/`command` words cannot shadow a coloured block or
        // a redstone component (`light_blue_wool`, `daylight_detector`).
        if words_match(&tokens, SPAWN_EGG_WORDS) || path.ends_with(SPAWN_EGG_SUFFIX) {
            return Some(Self::SpawnEggs);
        }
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
            if words_match(&tokens, OPERATOR_WORDS) || path == "light" {
                return Some(Self::OperatorUtilities);
            }
            return Some(Self::BuildingBlocks);
        }
        if words_match(&tokens, OPERATOR_WORDS) {
            return Some(Self::OperatorUtilities);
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
/// The spawner blocks `ctb` seeds the spawn-egg tab with before the eggs.
const SPAWN_EGG_WORDS: &str = "spawner";
/// The suffix every spawn egg carries (`minecraft:pig_spawn_egg`).
const SPAWN_EGG_SUFFIX: &str = "_spawn_egg";
/// The game-master blocks and items (`ctb`'s `opBlocksTab`).
const OPERATOR_WORDS: &str = "command jigsaw structure barrier debug knowledge";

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

/// The tab one `creative_tabs.tabs[]` fact row belongs to: its `id`
/// (`minecraft:building_blocks`), with `constant` as the second spelling.
fn json_entry_tab_id(value: &JsonValue) -> Option<CreativeTab> {
    for key in ["id", "tab", "tab_key"] {
        if let Some(text) = value.get_str(key) {
            if let Some(tab) = CreativeTab::from_key(text) {
                return Some(tab);
            }
        }
    }
    None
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
        assert_eq!(CreativeTab::ALL.len(), 13);
        assert_eq!(CreativeTab::BuildingBlocks.label(), "Building Blocks");
        assert_eq!(CreativeTab::ToolsUtilities.label(), "Tools & Utilities");
        assert_eq!(CreativeTab::FoodDrinks.label(), "Food & Drinks");
        assert_eq!(CreativeTab::Redstone.label(), "Redstone Blocks");
        assert_eq!(CreativeTab::SpawnEggs.label(), "Spawn Eggs");
        assert_eq!(CreativeTab::OperatorUtilities.label(), "Operator Utilities");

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
        // The operator tab is the one frame vanilla only paints for a game
        // master, so the strip is complete only with the permission on.
        state.set_operator_access(true);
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
        let mut state = CreativeInventoryState::default();
        state.set_operator_access(true);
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
    /// drifted row/column/icon fails here instead of on screen.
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
        // `CreativeModeTabs` registers fourteen tabs and the strip paints the
        // thirteen `CreativeModeTab.shouldDisplay` keeps — the hotbar tab is the
        // one the screen never draws.
        assert_eq!(tabs.len(), CreativeTab::ALL.len() + 1);
        let mut seen = BTreeSet::new();
        for tab in CreativeTab::ALL {
            let layout = tab.layout();
            assert!(
                layout.column < TAB_COLUMNS,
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
            // The icon, right-alignment, and panel texture match `ctb.<clinit>`.
            assert_eq!(fact.get_str("icon"), Some(tab.icon()), "{vanilla_id}");
            assert_eq!(fact.get_bool("aligned_right", false), layout.aligned_right, "{vanilla_id}");
            let expected_bg = match layout.panel {
                CreativePanelTexture::Items => "items",
                CreativePanelTexture::ItemSearch => "item_search",
                CreativePanelTexture::Inventory => "inventory",
            };
            assert_eq!(fact.get_str("background_texture"), Some(expected_bg), "{vanilla_id}");
        }
        let unmodelled: Vec<&str> = tabs
            .iter()
            .filter_map(|fact| fact.get_str("id"))
            .filter(|id| !seen.contains(id))
            .collect();
        assert_eq!(
            unmodelled,
            vec!["minecraft:hotbar"],
            "only the hotbar registration is outside the visible strip"
        );
        // Every paintable tab is reachable by the spellings the artifact and the
        // host use: the `minecraft:…` id, the snake-case key and the label.
        for tab in CreativeTab::ALL {
            assert_eq!(CreativeTab::from_key(tab.vanilla_id()), Some(tab));
            assert_eq!(CreativeTab::from_key(tab.key()), Some(tab));
            assert_eq!(CreativeTab::from_key(tab.label()), Some(tab));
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

    // -- Wave 1: the thirteen-tab strip --------------------------------------

    /// The strip is Vanilla 1.21.1's: thirteen `CreativeModeTab`s on two
    /// rows, with the search, operator and inventory columns right-aligned.
    #[test]
    fn all_thirteen_vanilla_tabs_are_on_the_strip() {
        use CreativeTab::*;
        assert_eq!(
            CreativeTab::ALL,
            [
                BuildingBlocks,
                ColoredBlocks,
                NaturalBlocks,
                FunctionalBlocks,
                Redstone,
                ToolsUtilities,
                Combat,
                FoodDrinks,
                Ingredients,
                SpawnEggs,
                OperatorUtilities,
                Search,
                SurvivalInventory,
            ]
        );
        // Top row: columns 0..4 hang from the top strip.
        for (column, tab) in [BuildingBlocks, ColoredBlocks, NaturalBlocks, FunctionalBlocks, Redstone]
            .into_iter()
            .enumerate()
        {
            assert_eq!(tab.row(), CreativeTabRow::Top, "{tab:?}");
            assert_eq!(tab.tab_x(), (column as i32) * vm::CREATIVE_TAB_PITCH, "{tab:?}");
            assert_eq!(tab.sprite_key(false), format!(
                "{}top_unselected_{}",
                creative_sprite_ids::TAB_PREFIX,
                column + 1
            ));
        }
        // Bottom row: five left-aligned columns, then the right-aligned
        // operator and inventory columns.
        for (column, tab) in [ToolsUtilities, Combat, FoodDrinks, Ingredients, SpawnEggs]
            .into_iter()
            .enumerate()
        {
            assert_eq!(tab.row(), CreativeTabRow::Bottom, "{tab:?}");
            assert_eq!(tab.tab_x(), (column as i32) * vm::CREATIVE_TAB_PITCH, "{tab:?}");
        }
        assert_eq!(SpawnEggs.layout().column, 4);
        assert_eq!(SpawnEggs.icon(), "minecraft:pig_spawn_egg");
        assert_eq!(OperatorUtilities.layout().column, 5);
        assert_eq!(OperatorUtilities.layout().row, CreativeTabRow::Bottom);
        assert_eq!(OperatorUtilities.tab_x(), 142);
        assert_eq!(OperatorUtilities.icon(), "minecraft:command_block");
        assert_eq!(Search.tab_x(), 169);
        assert_eq!(Search.row(), CreativeTabRow::Top);
        assert_eq!(SurvivalInventory.tab_x(), 169);
        // The bottoms never leave the panel, and the search strip never collides
        // with the fifth left-aligned column.
        for tab in CreativeTab::ALL {
            assert!(tab.tab_x() + TAB_W <= vm::CREATIVE_IMAGE_W, "{tab:?}");
            assert!(tab.tab_x() >= 0, "{tab:?}");
        }
        // Titles and translation keys are distinct per tab, and the two panels
        // that carry their own chrome show no title.
        let keys: BTreeSet<&str> = CreativeTab::ALL.into_iter().map(CreativeTab::title_key).collect();
        assert_eq!(keys.len(), CreativeTab::ALL.len());
        assert!(!Search.shows_title());
        assert!(!SurvivalInventory.shows_title());
        for tab in CreativeTab::ALL {
            if tab != Search && tab != SurvivalInventory {
                assert!(tab.shows_title(), "{tab:?}");
            }
        }
        // Only the survival tab loses its scrollbar (`noScrollBar()`).
        assert!(!SurvivalInventory.has_scroll_bar());
        assert!(CreativeTab::ALL
            .into_iter()
            .filter(|tab| *tab != SurvivalInventory)
            .all(CreativeTab::has_scroll_bar));
    }

    /// The operator tab is vanilla's permission-gated one: it joins the strip
    /// only for a game master with `options.operatorItemsTab()` on, and it is
    /// also the tab a demotion reselects away from.
    #[test]
    fn operator_tab_is_visible_only_with_game_master_permission() {
        let mut state = CreativeInventoryState::default();
        state.set_viewport(640, 360);
        assert!(!state.tab_visible(CreativeTab::OperatorUtilities));
        assert_eq!(state.visible_tabs().count(), CreativeTab::ALL.len() - 1);
        // The hidden tab keeps its geometry but has no hit box at all.
        let op_hit = state
            .tab_hit_rect(CreativeTab::OperatorUtilities, 640, 360)
            .expect("op hit rect");
        assert_eq!(state.tab_at(op_hit.x + 2, op_hit.y + 2, 640, 360), None);
        assert!(state
            .handle_mouse_click(
                (op_hit.x + 2, op_hit.y + 2),
                CreativeMouseButton::Left,
                false,
                false
            )
            .is_empty());
        assert_eq!(state.tab, CreativeTab::BuildingBlocks);

        state.set_operator_access(true);
        assert!(state.tab_visible(CreativeTab::OperatorUtilities));
        assert_eq!(state.visible_tabs().count(), CreativeTab::ALL.len());
        assert_eq!(
            state.tab_at(op_hit.x + 2, op_hit.y + 2, 640, 360),
            Some(CreativeTab::OperatorUtilities)
        );
        assert_eq!(
            state.handle_mouse_click(
                (op_hit.x + 2, op_hit.y + 2),
                CreativeMouseButton::Left,
                false,
                false
            ),
            vec![CreativeMouseAction::SelectTab {
                tab: CreativeTab::OperatorUtilities
            }]
        );
        assert_eq!(state.tab, CreativeTab::OperatorUtilities);

        // Losing the permission reselects the default tab, exactly like
        // `fpi.init`'s `selectTab(CreativeModeTabs.getDefaultTab())`.
        state.set_operator_access(false);
        assert_eq!(state.tab, CreativeTab::BuildingBlocks);
        // With the permission on, the strip asks the atlas for the frame too.
        state.set_operator_access(true);
        assert!(state
            .creative_sprite_keys()
            .contains(&CreativeTab::OperatorUtilities.sprite_key(false)));
    }

    /// The two new tabs are reachable from a loaded registry even when no
    /// `creative_tabs` artifact is present, and neither steals an item from the
    /// tab vanilla puts it in.
    #[test]
    fn spawn_eggs_and_operator_utilities_classify_from_loaded_names() {
        let blocks = [
            entry("minecraft:spawner", 100),
            entry("minecraft:trial_spawner", 101),
            entry("minecraft:command_block", 102),
            entry("minecraft:chain_command_block", 103),
            entry("minecraft:jigsaw", 104),
            entry("minecraft:structure_void", 105),
            entry("minecraft:barrier", 106),
            entry("minecraft:light", 107),
            entry("minecraft:light_blue_wool", 108),
            entry("minecraft:daylight_detector", 109),
            entry("minecraft:oak_planks", 110),
            entry("minecraft:chest", 111),
        ];
        let items = [
            entry("minecraft:spawner", 100),
            entry("minecraft:trial_spawner", 101),
            entry("minecraft:command_block", 102),
            entry("minecraft:chain_command_block", 103),
            entry("minecraft:jigsaw", 104),
            entry("minecraft:structure_void", 105),
            entry("minecraft:barrier", 106),
            entry("minecraft:light", 107),
            entry("minecraft:light_blue_wool", 108),
            entry("minecraft:daylight_detector", 109),
            entry("minecraft:oak_planks", 110),
            entry("minecraft:chest", 111),
            entry("minecraft:pig_spawn_egg", 200),
            entry("minecraft:allay_spawn_egg", 201),
            entry("minecraft:debug_stick", 202),
            entry("minecraft:knowledge_book", 203),
            entry("minecraft:diamond_sword", 204),
        ];
        let catalog = CreativeCatalog::from_registries(&blocks, &items);
        for (name, expected) in [
            ("minecraft:spawner", CreativeTab::SpawnEggs),
            ("minecraft:trial_spawner", CreativeTab::SpawnEggs),
            ("minecraft:pig_spawn_egg", CreativeTab::SpawnEggs),
            ("minecraft:allay_spawn_egg", CreativeTab::SpawnEggs),
            ("minecraft:command_block", CreativeTab::OperatorUtilities),
            ("minecraft:chain_command_block", CreativeTab::OperatorUtilities),
            ("minecraft:jigsaw", CreativeTab::OperatorUtilities),
            ("minecraft:structure_void", CreativeTab::OperatorUtilities),
            ("minecraft:barrier", CreativeTab::OperatorUtilities),
            ("minecraft:light", CreativeTab::OperatorUtilities),
            ("minecraft:debug_stick", CreativeTab::OperatorUtilities),
            ("minecraft:knowledge_book", CreativeTab::OperatorUtilities),
        ] {
            assert_eq!(catalog.tab_of(name), Some(expected), "{name}");
        }
        // The `light` and `structure` words belong to those two tabs only: a
        // dyed block and a redstone component keep the tabs vanilla gives them.
        assert_eq!(
            catalog.tab_of("minecraft:light_blue_wool"),
            Some(CreativeTab::ColoredBlocks)
        );
        assert_eq!(
            catalog.tab_of("minecraft:daylight_detector"),
            Some(CreativeTab::Redstone)
        );
        assert_eq!(
            catalog.tab_of("minecraft:oak_planks"),
            Some(CreativeTab::BuildingBlocks)
        );
        assert_eq!(
            catalog.tab_of("minecraft:diamond_sword"),
            Some(CreativeTab::Combat)
        );
        // A spawn egg is a full stack, and the egg itself is the item id the
        // wire carries.
        let egg = catalog
            .tab_items(CreativeTab::SpawnEggs)
            .find(|item| item.name == "minecraft:pig_spawn_egg")
            .expect("spawn egg in the tab");
        assert_eq!(egg.item_id, 200);
        assert_eq!(egg.count, 64);
    }

    /// The artifact's `tabs[]` shape drives the whole catalog, icons included.
    #[test]
    fn creative_tabs_fact_rows_drive_the_catalog_and_its_icons() {
        let json = r#"{"creative_tabs": {"count": 2, "tabs": [
            {"id": "minecraft:spawn_eggs", "icon": "minecraft:pig_spawn_egg",
             "items": ["minecraft:spawner", "minecraft:pig_spawn_egg"]},
            {"id": "minecraft:op_blocks", "icon": "minecraft:command_block",
             "items": ["minecraft:command_block"]}
        ]}}"#;
        let mut catalog = CreativeCatalog::from_json(json).expect("tabs rows");
        assert_eq!(catalog.len(), 3);
        assert_eq!(
            catalog.tab_of("minecraft:pig_spawn_egg"),
            Some(CreativeTab::SpawnEggs)
        );
        assert_eq!(
            catalog.tab_of("minecraft:command_block"),
            Some(CreativeTab::OperatorUtilities)
        );
        assert_eq!(catalog.icon_of(CreativeTab::SpawnEggs), "minecraft:pig_spawn_egg");
        assert_eq!(
            catalog.icon_of(CreativeTab::OperatorUtilities),
            "minecraft:command_block"
        );
        // A tab the artifact does not name keeps the standalone icon.
        assert_eq!(catalog.icon_of(CreativeTab::Combat), CreativeTab::Combat.icon());

        // The facts carry names, not wire ids; a host that resolved the item
        // registry fills them in.
        assert!(catalog.items().all(|item| item.item_id == 0));
        catalog.set_item_id("minecraft:command_block", 102);
        assert_eq!(
            catalog
                .tab_items(CreativeTab::OperatorUtilities)
                .next()
                .map(|item| item.item_id),
            Some(102)
        );
        // The grid cell a catalog item paints carries a real `minecraft:` id, so
        // `item_icon_str` resolves the jar icon instead of a letter.
        let mut state = state_with(catalog);
        state.select_tab(CreativeTab::SpawnEggs);
        let item = state.filtered_items().next().expect("spawn egg row").clone();
        assert!(item.name.starts_with("minecraft:"));
        let mut list = UiDrawList::new();
        state.render_with_atlas(640, 360, None, &mut list);
        assert!(
            list.commands
                .iter()
                .any(|command| matches!(command, UiCommand::ItemIcon { item_id, .. }
                    if item_id.starts_with("minecraft:"))),
            "the catalog grid must ask for a real item icon"
        );
    }

    // -- Wave 1: rendering --------------------------------------------------

    fn render_texts(state: &CreativeInventoryState) -> Vec<String> {
        let mut list = UiDrawList::new();
        state.render_with_atlas(640, 360, None, &mut list);
        list.commands
            .iter()
            .filter_map(|command| match command {
                UiCommand::Text { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    fn render_texts_at(state: &CreativeInventoryState, atlas: &GuiSpriteAtlas) -> Vec<String> {
        let mut list = UiDrawList::new();
        list.commands.clear();
        state.render_with_atlas(640, 360, Some(atlas), &mut list);
        list.commands
            .iter()
            .filter_map(|command| match command {
                UiCommand::Text { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    fn catalog_state() -> CreativeInventoryState {
        let mut catalog = CreativeCatalog::new();
        catalog.push(CreativeTab::BuildingBlocks, "minecraft:oak_planks", 36, 64);
        catalog.push(CreativeTab::BuildingBlocks, "minecraft:stone", 1, 64);
        let mut state = state_with(catalog);
        state.set_viewport(640, 360);
        state
    }

    /// The search field paints vanilla's `itemGroup.search` placeholder on both
    /// the textured and the vector path, and the tab title sits at `(8, 6)`
    /// for every tab that shows one.
    #[test]
    fn search_hint_and_tab_title_render_on_both_paths() {
        let mut state = catalog_state();
        clear_creative_translations();
        for texts in [
            render_texts(&state),
            render_texts_at(&state, &GuiSpriteAtlas::default()),
        ] {
            assert!(
                texts.iter().any(|text| text == SEARCH_HINT_FALLBACK),
                "the empty search field shows its placeholder: {texts:?}"
            );
            assert!(
                texts.iter().any(|text| text == "Building Blocks"),
                "the content tab shows its title: {texts:?}"
            );
        }

        // A language install renames both labels through the same table.
        set_creative_translations([
            ("itemGroup.search".to_string(), "アイテム検索".to_string()),
            (
                "itemGroup.buildingBlocks".to_string(),
                "建築ブロック".to_string(),
            ),
            ("minecraft:stone".to_string(), "丸石".to_string()),
        ]);
        let texts = render_texts(&state);
        assert!(texts.iter().any(|text| text == "アイテム検索"));
        assert!(texts.iter().any(|text| text == "建築ブロック"));
        assert_eq!(
            creative_item_label(&CreativeItem {
                item_id: 1,
                name: "minecraft:stone".into(),
                count: 64,
            }),
            "丸石"
        );
        // The localized name is what the search query matches, too.
        state.set_search("丸石");
        assert_eq!(state.filtered_items().count(), 1);
        state.set_search("");
        clear_creative_translations();
        assert_eq!(
            creative_label("minecraft:oak_planks"),
            "Oak Planks",
            "without a language file the id still reads as words"
        );
        assert_eq!(creative_label("Survival Inventory"), "Survival Inventory");
    }

    /// The carried stack follows the pointer instead of sitting in the panel
    /// corner, and its icon is the real item id.
    #[test]
    fn carried_stack_paints_at_the_pointer() {
        let mut state = catalog_state();
        state.carried = Some(CreativeItem {
            item_id: 36,
            name: "minecraft:oak_planks".into(),
            count: 64,
        });
        state.set_cursor(Some((320, 200)));
        let mut list = UiDrawList::new();
        state.render_with_atlas(640, 360, None, &mut list);
        let icons: Vec<UiRect> = list
            .commands
            .iter()
            .filter_map(|command| match command {
                UiCommand::ItemIcon { rect, .. } => Some(*rect),
                _ => None,
            })
            .collect();
        assert!(
            icons.iter().any(|rect| rect.x == 320 - SLOT / 2 + 1
                && rect.y == 200 - SLOT / 2 + 1
                && rect.w == ICON_PX),
            "the carried icon rides the pointer: {icons:?}"
        );

        // Without a published pointer it stays inside the panel.
        state.set_cursor(None);
        let mut list = UiDrawList::new();
        state.render_with_atlas(640, 360, None, &mut list);
        let panel = state.panel_rect(640, 360);
        assert!(list.commands.iter().any(|command| matches!(
            command,
            UiCommand::ItemIcon { rect, .. }
                if rect.x >= panel.x && rect.right() <= panel.right()
        )));
    }

    /// Hover tooltips: the localized name, the registry id under advanced
    /// tooltips, the tab title, the destroy well and the search field.
    #[test]
    fn hover_tooltips_name_items_tabs_and_the_destroy_well() {
        let mut state = catalog_state();
        let slot = state.catalog_slot_rect(0, 640, 360).expect("grid slot 0");
        state.set_cursor(Some((slot.x + 4, slot.y + 4)));
        assert_eq!(
            state.hover((slot.x + 4, slot.y + 4)),
            Some(CreativeHover::Catalog {
                index: 0,
                item: CreativeItem {
                    item_id: 36,
                    name: "minecraft:oak_planks".into(),
                    count: 64,
                },
            })
        );
        // The name row is the localized (here humanized) name; the registry id
        // row only appears with `advancedItemTooltips`.
        let texts = render_texts(&state);
        assert!(texts.iter().any(|text| text == "Oak Planks"), "{texts:?}");
        assert!(
            !texts.iter().any(|text| text == "minecraft:oak_planks"),
            "the id line is off while advancedItemTooltips is off: {texts:?}"
        );

        state.advanced_tooltips = true;
        let texts = render_texts(&state);
        assert!(
            texts.iter().any(|text| text == "minecraft:oak_planks"),
            "{texts:?}"
        );

        // The destroy well and the tab strip explain themselves too.
        let trash = state.trash_slot_rect(640, 360);
        state.set_cursor(Some((trash.x + 4, trash.y + 4)));
        assert_eq!(
            state.hover((trash.x + 4, trash.y + 4)),
            Some(CreativeHover::DestroyItem)
        );
        assert!(render_texts(&state)
            .iter()
            .any(|text| text == DESTROY_ITEM_TOOLTIP));

        let tab = state
            .tab_hit_rect(CreativeTab::Combat, 640, 360)
            .expect("combat tab");
        state.set_cursor(Some((tab.x + 4, tab.y + 4)));
        assert_eq!(
            state.hover((tab.x + 4, tab.y + 4)),
            Some(CreativeHover::Tab(CreativeTab::Combat))
        );
        assert!(render_texts(&state).iter().any(|text| text == "Combat"));

        let search = state.search_box_rect(640, 360);
        state.set_cursor(Some((search.x + 4, search.y + 4)));
        assert_eq!(
            state.hover((search.x + 4, search.y + 4)),
            Some(CreativeHover::SearchBox)
        );
        // An uncovered square of the panel is over nothing.
        let panel = state.panel_rect(640, 360);
        state.set_cursor(Some((panel.x + 2, panel.y + 60)));
        assert_eq!(state.hover((panel.x + 2, panel.y + 60)), None);
    }

    // -- Wave 1: pointer model ----------------------------------------------

    fn survival_state() -> CreativeInventoryState {
        let mut state = catalog_state();
        state.select_tab(CreativeTab::SurvivalInventory);
        state
    }

    fn slot_center(state: &CreativeInventoryState, slot: i16) -> (i32, i32) {
        let rect = state
            .player_slot_rect(slot, 640, 360)
            .expect("survival slot rect");
        (rect.x + 4, rect.y + 4)
    }

    /// A full press/release pair: vanilla's plain click, whose press either
    /// picks a stack up or defers the placement to the release.
    fn click(
        state: &mut CreativeInventoryState,
        pos: (i32, i32),
        button: CreativeMouseButton,
    ) -> Vec<CreativeMouseAction> {
        let mut actions = state.handle_mouse_click(pos, button, false, false);
        actions.extend(state.handle_mouse_release(pos, button));
        actions
    }

    /// Left click picks a whole stack out of the catalog and drops it into a
    /// player slot; the release commits the deferred placement.
    #[test]
    fn left_click_moves_a_whole_catalog_stack_into_a_player_slot() {
        // Pick from the catalog through the pointer model on a content tab.
        let mut content = catalog_state();
        let cell = content.catalog_slot_rect(0, 640, 360).expect("grid slot");
        assert!(click(&mut content, (cell.x + 4, cell.y + 4), CreativeMouseButton::Left).is_empty());
        assert_eq!(
            content.carried.as_ref().map(|item| item.count),
            Some(64),
            "a left click carries the full stack"
        );

        // Placing it in a hotbar slot lands on player-menu slot 36.
        content.select_tab(CreativeTab::SurvivalInventory);
        let target = content.player_slot_rect(36, 640, 360).expect("hotbar slot 36");
        let pos = (target.x + 4, target.y + 4);
        let actions = click(&mut content, pos, CreativeMouseButton::Left);
        assert_eq!(
            actions,
            vec![CreativeMouseAction::SetSlot {
                slot: 36,
                item: Some(CreativeItem {
                    item_id: 36,
                    name: "minecraft:oak_planks".into(),
                    count: 64,
                }),
            }]
        );
        assert!(content.carried.is_none(), "the stack left the cursor");
        assert_eq!(content.player_slot(36).map(|item| item.count), Some(64));
        // The content-tab hotbar mirror agrees with the survival mirror.
        assert_eq!(content.hotbar[0].as_ref().map(|item| item.count), Some(64));
    }

    /// Right click picks one item up and places one item down; middle click
    /// clones a whole stack of whatever is hovered.
    #[test]
    fn right_click_splits_and_middle_click_clones() {
        let mut content = catalog_state();
        let cell = content.catalog_slot_rect(1, 640, 360).expect("grid slot 1");
        let _ = click(&mut content, (cell.x + 4, cell.y + 4), CreativeMouseButton::Right);
        assert_eq!(content.carried.as_ref().map(|item| item.count), Some(1));

        content.select_tab(CreativeTab::SurvivalInventory);
        let pos = slot_center(&content, 40);
        let actions = click(&mut content, pos, CreativeMouseButton::Right);
        assert_eq!(
            actions,
            vec![CreativeMouseAction::SetSlot {
                slot: 40,
                item: Some(CreativeItem {
                    item_id: 1,
                    name: "minecraft:stone".into(),
                    count: 1,
                }),
            }]
        );
        assert!(content.carried.is_none(), "the single item was consumed");

        // Right-clicking a full slot picks up half of it, rounded up.
        content.set_player_slot(
            41,
            Some(CreativeItem {
                item_id: 1,
                name: "minecraft:stone".into(),
                count: 5,
            }),
        );
        let pos = slot_center(&content, 41);
        let actions = click(&mut content, pos, CreativeMouseButton::Right);
        assert_eq!(
            actions,
            vec![CreativeMouseAction::SetSlot {
                slot: 41,
                item: Some(CreativeItem {
                    item_id: 1,
                    name: "minecraft:stone".into(),
                    count: 2,
                }),
            }]
        );
        assert_eq!(content.carried.as_ref().map(|item| item.count), Some(3));

        // Middle click clones a whole stack onto the cursor.
        content.carried = None;
        let pos = slot_center(&content, 41);
        let actions = click(&mut content, pos, CreativeMouseButton::Middle);
        assert!(actions.is_empty(), "CLONE sends no packet");
        assert_eq!(content.carried.as_ref().map(|item| item.count), Some(64));
        assert_eq!(
            content.player_slot(41).map(|item| item.count),
            Some(2),
            "the cloned slot keeps its own stack"
        );
    }

    /// Shift-click puts a full stack into the hotbar, quick-moves between the
    /// hotbar and the main inventory, and clears the whole inventory from the
    /// destroy well.
    #[test]
    fn shift_click_fills_moves_and_clears() {
        let mut content = catalog_state();
        let cell = content.catalog_slot_rect(0, 640, 360).expect("grid slot 0");
        let actions = content.handle_mouse_click(
            (cell.x + 4, cell.y + 4),
            CreativeMouseButton::Left,
            true,
            false,
        );
        assert_eq!(
            actions,
            vec![CreativeMouseAction::SetSlot {
                slot: 36,
                item: Some(CreativeItem {
                    item_id: 36,
                    name: "minecraft:oak_planks".into(),
                    count: 64,
                }),
            }]
        );
        assert!(content.carried.is_none(), "a shift-click never loads the cursor");

        content.select_tab(CreativeTab::SurvivalInventory);
        // Quick-move from the hotbar to the main inventory.
        let pos = slot_center(&content, 36);
        let actions = content.handle_mouse_click(pos, CreativeMouseButton::Left, true, false);
        assert_eq!(
            actions,
            vec![CreativeMouseAction::SetSlot {
                slot: 9,
                item: Some(CreativeItem {
                    item_id: 36,
                    name: "minecraft:oak_planks".into(),
                    count: 64,
                }),
            }]
        );
        assert!(content.player_slot(36).is_none());
        assert_eq!(content.player_slot(9).map(|item| item.count), Some(64));
        // Quick-move it back.
        let pos = slot_center(&content, 9);
        let actions = content.handle_mouse_click(pos, CreativeMouseButton::Left, true, false);
        assert_eq!(
            actions,
            vec![CreativeMouseAction::SetSlot {
                slot: 36,
                item: Some(CreativeItem {
                    item_id: 36,
                    name: "minecraft:oak_planks".into(),
                    count: 64,
                }),
            }]
        );

        // Shift-clicking the destroy well wipes every mirrored slot.
        content.set_player_slot(
            5,
            Some(CreativeItem {
                item_id: 1,
                name: "minecraft:stone".into(),
                count: 1,
            }),
        );
        content.set_player_slot(
            45,
            Some(CreativeItem {
                item_id: 1,
                name: "minecraft:stone".into(),
                count: 1,
            }),
        );
        let trash = content.trash_slot_rect(640, 360);
        let actions = content.handle_mouse_click(
            (trash.x + 4, trash.y + 4),
            CreativeMouseButton::Left,
            true,
            false,
        );
        assert_eq!(actions, vec![CreativeMouseAction::ClearAllInventory]);
        for slot in vm::CREATIVE_ARMOR_SLOT_FIRST..=vm::CREATIVE_OFFHAND_SLOT {
            assert!(content.player_slot(slot).is_none(), "slot {slot} survived");
        }
        assert!(content.hotbar.iter().all(Option::is_none));
    }

    /// A plain click on the destroy well discards the carried stack, and a
    /// click outside the panel drops it into the world.
    #[test]
    fn destroy_well_and_outside_clicks_dispose_of_the_carried_stack() {
        let mut state = survival_state();
        state.carried = Some(CreativeItem {
            item_id: 36,
            name: "minecraft:oak_planks".into(),
            count: 64,
        });
        let trash = state.trash_slot_rect(640, 360);
        let actions = state.handle_mouse_click(
            (trash.x + 4, trash.y + 4),
            CreativeMouseButton::Left,
            false,
            false,
        );
        assert_eq!(
            actions,
            vec![CreativeMouseAction::SetSlot { slot: -1, item: None }]
        );
        assert!(state.carried.is_none());

        // Outside the panel: vanilla `handleCreativeModeItemDrop`.
        state.carried = Some(CreativeItem {
            item_id: 36,
            name: "minecraft:oak_planks".into(),
            count: 64,
        });
        let actions = state.handle_mouse_click((2, 2), CreativeMouseButton::Left, false, false);
        assert_eq!(
            actions,
            vec![CreativeMouseAction::DropCarried {
                stack: Some(CreativeItem {
                    item_id: 36,
                    name: "minecraft:oak_planks".into(),
                    count: 64,
                }),
            }]
        );
        assert!(state.carried.is_none());
        // Nothing carried and nothing hovered: no packet at all.
        assert!(state
            .handle_mouse_click((2, 2), CreativeMouseButton::Left, false, false)
            .is_empty());
    }

    /// Dragging across slots quick-crafts: the left button splits the stack
    /// evenly, the right button drops one item per slot.
    #[test]
    fn drag_distributes_evenly_and_one_per_slot() {
        let mut state = survival_state();
        let start = slot_center(&state, 36);
        state.handle_mouse_click(start, CreativeMouseButton::Left, false, false);
        state.carried = Some(CreativeItem {
            item_id: 36,
            name: "minecraft:oak_planks".into(),
            count: 64,
        });
        for slot in [36, 37, 38] {
            let pos = slot_center(&state, slot);
            state.handle_mouse_drag(pos, CreativeMouseButton::Left);
        }
        let actions = state.handle_mouse_release(slot_center(&state, 38), CreativeMouseButton::Left);
        assert_eq!(actions.len(), 3, "{actions:?}");
        for (index, action) in actions.iter().enumerate() {
            let CreativeMouseAction::SetSlot { slot, item } = action else {
                panic!("quick-craft sends slots: {action:?}");
            };
            assert_eq!(*slot, 36 + index as i16);
            assert_eq!(item.as_ref().map(|item| item.count), Some(21));
        }
        // `64 / 3 = 21` per slot leaves the carried stack empty, like vanilla.
        assert!(state.carried.is_none());

        // A right drag puts exactly one item in each crossed slot.
        let mut state = survival_state();
        state.carried = Some(CreativeItem {
            item_id: 36,
            name: "minecraft:oak_planks".into(),
            count: 64,
        });
        let start = slot_center(&state, 9);
        state.handle_mouse_click(start, CreativeMouseButton::Right, false, false);
        for slot in [9, 10] {
            let pos = slot_center(&state, slot);
            state.handle_mouse_drag(pos, CreativeMouseButton::Right);
        }
        let actions =
            state.handle_mouse_release(slot_center(&state, 10), CreativeMouseButton::Right);
        assert_eq!(
            actions
                .iter()
                .filter_map(|action| match action {
                    CreativeMouseAction::SetSlot { item, .. } => item.as_ref().map(|item| item.count),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            vec![1, 1]
        );
    }

    /// Dragging the scrollbar moves the visible row through vanilla's
    /// `fpi.mouseDragged` fraction, and the wheel scrolls the same fraction.
    #[test]
    fn scrollbar_drag_and_wheel_move_the_visible_row() {
        let mut catalog = CreativeCatalog::new();
        for index in 0..100 {
            catalog.push(
                CreativeTab::BuildingBlocks,
                format!("minecraft:block_{index}"),
                index,
                64,
            );
        }
        let mut state = state_with(catalog);
        state.set_viewport(640, 360);
        // 100 rows / 9 columns = 12 rows, 5 visible → 7 scrollable rows.
        assert_eq!(state.max_scroll_row(), 7);
        let track = state.scroll_track_rect(640, 360).expect("scrollbar");
        assert_eq!((track.w, track.h), (SCROLL_TRACK_W as u32, SCROLL_TRACK_H as u32));

        let grip = (track.x + 2, track.y + SCROLL_TRACK_H / 2);
        let actions = state.handle_mouse_click(grip, CreativeMouseButton::Left, false, false);
        assert!(
            matches!(actions.as_slice(), [CreativeMouseAction::Scroll { row: 4 }]),
            "{actions:?}"
        );
        assert_eq!(state.scroll, 4);
        // Dragging to the bottom of the track pins the last row.
        state.handle_mouse_drag((track.x + 2, track.y + SCROLL_TRACK_H), CreativeMouseButton::Left);
        assert_eq!(state.scroll, state.max_scroll_row());
        assert_eq!(state.scroll_fraction(), 1.0);
        state.handle_mouse_release((track.x + 2, track.y + SCROLL_TRACK_H), CreativeMouseButton::Left);
        // Once released, a drag no longer scrolls.
        let row = state.scroll;
        state.handle_mouse_drag((track.x + 2, track.y), CreativeMouseButton::Left);
        assert_eq!(state.scroll, row);

        // The wheel steps the same fraction `fpi$b.a(float, double)` does.
        state.scroll_by(-1);
        let before = state.scroll;
        state.scroll_wheel(-1.0);
        assert!(state.scroll >= before);
        assert!(state.fraction_for_row(state.scroll) <= 1.0);
        // A tab that fits one page has no scrollbar at all.
        let mut short = catalog_state();
        assert!(short.scroll_track_rect(640, 360).is_some());
        short.select_tab(CreativeTab::SurvivalInventory);
        assert!(short.scroll_track_rect(640, 360).is_none());
    }

    // -- Wave 1: the survival inventory tab ---------------------------------

    /// The survival tab is vanilla's `fpi.selectTab` layout, and every mirrored
    /// slot round-trips through `SetSlot` for the `0x32` packet.
    #[test]
    fn survival_tab_mirrors_the_player_menu_slot_layout() {
        let mut state = survival_state();
        // Armour 5..=8 is a 2×2 block, the offhand sits left of the preview.
        for (slot, expected) in [
            (5, (54, 6)),
            (6, (54, 33)),
            (7, (108, 6)),
            (8, (108, 33)),
            (45, (35, 20)),
        ] {
            let panel = state.panel_rect(640, 360);
            let rect = state.player_slot_rect(slot, 640, 360).expect("slot rect");
            assert_eq!((rect.x - panel.x, rect.y - panel.y), expected, "slot {slot}");
            assert_eq!((rect.w, rect.h), (SLOT as u32, SLOT as u32));
        }
        // 27 main slots in three rows, 9 hotbar slots on row 112.
        let panel = state.panel_rect(640, 360);
        for row in 0..vm::CREATIVE_INVENTORY_ROWS {
            for column in 0..GRID_COLS {
                let slot = 9 + (row * GRID_COLS + column) as i16;
                let rect = state.player_slot_rect(slot, 640, 360).expect("main slot");
                assert_eq!(
                    (rect.x - panel.x, rect.y - panel.y),
                    (9 + column as i32 * SLOT, 54 + row as i32 * SLOT),
                    "slot {slot}"
                );
            }
        }
        for column in 0..vm::CREATIVE_HOTBAR_SLOTS {
            let slot = 36 + column as i16;
            let rect = state.player_slot_rect(slot, 640, 360).expect("hotbar slot");
            assert_eq!((rect.x - panel.x, rect.y - panel.y), (9 + column as i32 * SLOT, 112));
            // The hotbar row is the same nine rectangles the content tabs draw.
            let content = state.hotbar_slot_rect(column as u8, 640, 360).expect("content hotbar");
            assert_eq!(rect, content);
        }
        // The five crafting slots are off-panel, exactly as vanilla parks them.
        for slot in 0..vm::CREATIVE_ARMOR_SLOT_FIRST {
            assert!(state.player_slot_rect(slot, 640, 360).is_none());
        }
        // The preview well is the black box `renderEntityInInventoryFollowsMouse`
        // renders into, and it never overlaps a slot.
        let preview = state.player_preview_rect(640, 360);
        assert_eq!(
            (
                preview.x - panel.x,
                preview.y - panel.y,
                preview.w,
                preview.h
            ),
            (73, 6, 32, 43)
        );
        for slot in vm::CREATIVE_ARMOR_SLOT_FIRST..=vm::CREATIVE_OFFHAND_SLOT {
            let rect = state.player_slot_rect(slot, 640, 360).expect("slot");
            assert!(
                !rect.intersects(preview),
                "slot {slot} at {rect:?} overlaps the preview well"
            );
        }

        // Hit testing reports the mirrored slots, not the catalog grid.
        let pos = slot_center(&state, 5);
        assert_eq!(state.hit_test(pos.0, pos.1, 640, 360), Some(CreativeClick::PlayerSlot(5)));
        let pos = slot_center(&state, 45);
        assert_eq!(state.hit_test(pos.0, pos.1, 640, 360), Some(CreativeClick::PlayerSlot(45)));
        // A grid cell of the content tabs is not a hit box here.
        let cell = state.catalog_slot_rect(0, 640, 360).expect("grid slot 0");
        assert_eq!(state.hit_test(cell.x + 4, cell.y + 4, 640, 360), None);

        // `sync_player_inventory` mirrors what the host synchronized, and each
        // mirrored slot carries its own id through the legacy bridge.
        state.sync_player_inventory([
            (
                5,
                Some(CreativeItem {
                    item_id: 100,
                    name: "minecraft:diamond_helmet".into(),
                    count: 1,
                }),
            ),
            (
                36,
                Some(CreativeItem {
                    item_id: 36,
                    name: "minecraft:oak_planks".into(),
                    count: 64,
                }),
            ),
            (45, None),
            // Out of range ids are ignored rather than corrupting the mirror.
            (99, Some(CreativeItem { item_id: 9, name: "minecraft:dirt".into(), count: 1 })),
        ]);
        assert_eq!(state.player_slot(5).map(|item| item.item_id), Some(100));
        assert_eq!(state.hotbar[0].as_ref().map(|item| item.item_id), Some(36));
        assert_eq!(state.player_slot(0), None);

        // Picking the helmet up through the legacy click path tells the host to
        // clear slot 5 — the `SetCreativeModeSlot 0x32` shape.
        let actions = state.click(CreativeClick::PlayerSlot(5));
        assert_eq!(actions, Some(CreativeInventoryAction::ClearSlot { slot: 5 }));
        assert_eq!(state.carried.as_ref().map(|item| item.item_id), Some(100));
        assert!(state.player_slot(5).is_none());
        // Placing it back sends the stack for that slot.
        let actions = state.click(CreativeClick::PlayerSlot(6));
        assert_eq!(
            actions,
            Some(CreativeInventoryAction::SetCreativeSlot {
                slot: 6,
                item_id: 100,
                count: 1,
            })
        );
        assert_eq!(state.player_slot(6).map(|item| item.item_id), Some(100));
        assert!(state.carried.is_none());
    }

    /// The survival tab paints the mirrored stacks and its own panel, and it
    /// paints no catalog grid.
    #[test]
    fn survival_tab_renders_the_mirror_and_its_own_panel() {
        let mut state = survival_state();
        state.set_player_slot(
            5,
            Some(CreativeItem {
                item_id: 100,
                name: "minecraft:diamond_helmet".into(),
                count: 1,
            }),
        );
        assert_eq!(
            state.tab.panel_sprite_key(),
            creative_sprite_ids::PANEL_INVENTORY
        );
        let mut list = UiDrawList::new();
        state.render_with_atlas(640, 360, None, &mut list);
        let icons: Vec<String> = list
            .commands
            .iter()
            .filter_map(|command| match command {
                UiCommand::ItemIcon { item_id, .. } => Some(item_id.clone()),
                _ => None,
            })
            .collect();
        assert!(
            icons.iter().any(|id| id == "minecraft:diamond_helmet"),
            "the armour slot paints its item: {icons:?}"
        );
        // The catalog grid is not part of this tab: its first cell carries no
        // well and no icon.
        let slot = state.catalog_slot_rect(0, 640, 360).expect("grid slot 0");
        assert!(!list.commands.iter().any(|command| matches!(
            command,
            UiCommand::FillRect { rect, .. } if *rect == slot
        )));
        // The preview well is painted (vector path) without a sprite atlas.
        assert!(list.commands.iter().any(|command| matches!(
            command,
            UiCommand::FillRect { rect, .. }
                if *rect == state.player_preview_rect(640, 360)
        )));
        // The paper doll angles follow the pointer, like `InventoryScreen`.
        // The well's centre for a 640×360 viewport is `(311, 139.5)`, so a
        // pointer at the origin sits to its left and above it.
        state.set_cursor(Some((0, 0)));
        let view = state.paper_doll_view();
        let preview = state.player_preview_rect(640, 360);
        assert_eq!(
            view.rect,
            [
                preview.x as f32,
                preview.y as f32,
                preview.w as f32,
                preview.h as f32
            ]
        );
        assert!(
            view.head_yaw_deg > 0.0,
            "a pointer left of the well turns the head"
        );
        // `renderEntityInInventoryFollowsMouse` negates the pitch, so a pointer
        // above the well's centre looks up.
        assert!(view.head_pitch_deg < 0.0);
        assert!(view.body_yaw_deg > 0.0);
        // A pointer to the right of and below the well mirrors both angles.
        state.set_cursor(Some((640, 360)));
        let view = state.paper_doll_view();
        assert!(view.head_yaw_deg < 0.0);
        assert!(view.head_pitch_deg > 0.0);
    }
}
