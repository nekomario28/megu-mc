// SPDX-License-Identifier: LGPL-3.0-or-later
//! Recipe browser screen: book pages, craftability matching and side-state sync.

use super::*;
use megu_ui::recipe_browser::BookCategory;

/// Which `RecipeBookComponent` a recipe's serializer family feeds —
/// `Recipe.getRecipeBookCategory()`'s owning book.
///
/// This is the registry split (`crafting_shaped`/`crafting_shapeless` →
/// crafting, `smelting` → furnace, `blasting` → blast furnace, `smoking` →
/// smoker), not content membership: no recipe id, item id, tab label or category
/// list is named here.
pub(in crate::window) fn recipe_book_of_category(category: &RecipeCategory) -> Option<RecipeBookKind> {
    match category {
        RecipeCategory::CraftingShaped | RecipeCategory::CraftingShapeless => {
            Some(RecipeBookKind::Crafting)
        }
        RecipeCategory::Smelting => Some(RecipeBookKind::Furnace),
        RecipeCategory::Blasting => Some(RecipeBookKind::BlastFurnace),
        RecipeCategory::Smoking => Some(RecipeBookKind::Smoker),
        _ => None,
    }
}

/// One unlocked recipe projected onto the book's cell/tooltip/ghost fields.
pub(in crate::window) fn recipe_book_entry(
    index: &RecipeIndex,
    counts: &BTreeMap<String, u64>,
    recipe: &Recipe,
) -> RecipeBookEntry {
    use megu_ui::recipe_browser::RecipeIngredient;
    let output = recipe
        .outputs
        .first()
        .map(|stack| stack.item.clone())
        .or_else(|| recipe.chanced_outputs.first().map(|(item, _, _)| item.clone()))
        .unwrap_or_default();
    let output_count = recipe.outputs.first().map_or(1, |stack| stack.count.max(1));
    let ingredient_id = |ingredient: &RecipeIngredient| -> Option<String> {
        match ingredient {
            RecipeIngredient::Item { id, .. } => Some(id.clone()),
            RecipeIngredient::Tag { tag, .. } => index.first_in_tag(tag),
        }
    };
    // Shaped recipes keep their authored grid; shapeless ones are laid into the
    // cells in ingredient order, which is where the ghost overlay previews them.
    let mut grid: Vec<Option<String>> = recipe
        .grid
        .as_ref()
        .map(|cells| {
            cells
                .iter()
                .map(|cell| {
                    cell.and_then(|slot| recipe.inputs.get(slot))
                        .and_then(&ingredient_id)
                })
                .collect()
        })
        .unwrap_or_default();
    if grid.is_empty() {
        grid = recipe
            .inputs
            .iter()
            .map(ingredient_id)
            .collect();
    }
    RecipeBookEntry {
        id: recipe.id.clone(),
        output_name: index.display_name(&output),
        output,
        output_count,
        tab: recipe
            .book_tab_id()
            .map(str::to_owned)
            .unwrap_or_else(|| RECIPE_BOOK_ALL_TAB.to_owned()),
        craftable: recipe_book_craftable(index, counts, recipe),
        grid,
    }
}

/// Vanilla `RecipeBook.isCraftable(recipe, 1)` — the `RecipeMatcher` multiset
/// match over the player's inventory, not a per-ingredient first-fit.
pub(in crate::window) fn recipe_book_craftable(
    index: &RecipeIndex,
    counts: &BTreeMap<String, u64>,
    recipe: &Recipe,
) -> bool {
    if recipe.inputs.is_empty() || recipe.inputs.len() > 64 {
        return false;
    }
    let mut left: Vec<(String, u64)> = counts
        .iter()
        .filter(|(_, count)| **count > 0)
        .map(|(id, count)| (id.clone(), *count))
        .collect();
    let mut budget = RECIPE_MATCH_BUDGET;
    craftable_match(index, &recipe.inputs, &mut left, 0, &mut budget)
}

/// Search-node budget for one recipe's craftability match. Vanilla's
/// `RecipeMatcher` recursion is unbounded because its ingredient sets are small;
/// a hostile datapack can hand a 9-slot tag recipe hundreds of candidate stacks,
/// so the search stops here and reports "not craftable" instead of stalling the
/// frame. Real vanilla recipe sets stay far below this bound.
pub(in crate::window) const RECIPE_MATCH_BUDGET: usize = 65_536;

/// Depth-first ingredient→stack assignment with quantities, bounded by the
/// ingredient list and `budget`, exactly the search `StackedContents.canCraft`
/// runs.
pub(in crate::window) fn craftable_match(
    index: &RecipeIndex,
    inputs: &[megu_ui::recipe_browser::RecipeIngredient],
    left: &mut [(String, u64)],
    slot: usize,
    budget: &mut usize,
) -> bool {
    use megu_ui::recipe_browser::RecipeIngredient;
    let Some(ingredient) = inputs.get(slot) else {
        return true;
    };
    if *budget == 0 {
        return false;
    }
    *budget -= 1;
    let required = match ingredient {
        RecipeIngredient::Item { count, .. } | RecipeIngredient::Tag { count, .. } => {
            u64::from((*count).max(1))
        }
    };
    for position in 0..left.len() {
        if left[position].1 < required {
            continue;
        }
        if !index.ingredient_accepts(ingredient, &left[position].0) {
            continue;
        }
        left[position].1 -= required;
        if craftable_match(index, inputs, left, slot + 1, budget) {
            return true;
        }
        left[position].1 += required;
    }
    false
}

/// Which recipe-browser-style focus the R/U/W hotkeys request on the hovered stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecipeFocus {
    /// `R` — "recipes producing this item" detail view.
    Recipes,
    /// `U` — "uses consuming this item" detail view.
    Uses,
    /// `W` — Create-MachineTutorial-style 3D scene for the item.
    MachineTutorial,
}

impl GpuApp {
    /// The recipe/resource browser state (recipe overlay/world-drops data/MachineTutorial index, tabs,
    /// focused detail) — read-only view for host code and tests.
    pub fn recipe_browser(&self) -> &RecipeBrowserState {
        &self.ui.recipe_browser
    }

    /// The QoL `recipe_overlay_enabled` flag — `Ctrl+O` and
    /// Settings→QoL both write this single source of truth.
    pub fn recipe_overlay_enabled(&self) -> bool {
        self.ui.settings.qol.recipe_overlay_enabled
    }

    /// Boot-time mod/vanilla/datapack ingest report (see
    /// [`crate::recipe_ingest`]); `None` counters when no `--gameDir`.
    pub fn recipe_ingest_report(&self) -> &crate::recipe_ingest::IngestReport {
        &self.recipe_ingest
    }

    /// Sync the open container screen's `RecipeBookComponent` from the two
    /// authorities that own it: the session's wire book (`recipe` packet state)
    /// and the loaded recipe data.
    ///
    /// Rebuilt only when the window, the book, the reported id sets or the
    /// player inventory change — the entry scan walks the whole recipe index.
    pub(in crate::window) fn sync_recipe_book_screen(&mut self) {
        let Some((kind, window_id, lang)) = self.container_screen.as_ref().and_then(|screen| {
            screen
                .recipe_book_kind()
                .map(|kind| (kind, screen.window_id, screen.ui_language))
        }) else {
            self.recipe_book_signature = None;
            return;
        };
        let Some(live) = self.live.as_ref() else {
            return;
        };
        if !matches!(live.status, SessionStatus::Playing) {
            return;
        }
        // `place_ghost_recipe` belongs to the window it named and is independent
        // of the settings/entry snapshot, so it syncs before the cache gate.
        let ghost = live
            .ghost_recipe
            .as_ref()
            .filter(|(ghost_window, _)| *ghost_window == window_id)
            .map(|(_, recipe)| recipe.clone());
        if let Some(screen) = self.container_screen.as_mut() {
            if screen.ghost_recipe != ghost {
                screen.ghost_recipe = ghost;
            }
        }
        let wire = &live.recipe_book;
        let Some(settings) = wire.book(kind.wire_id()).copied() else {
            return;
        };
        let signature = (
            window_id,
            kind.wire_id(),
            wire.unlocked.len(),
            wire.highlighted.len(),
            live.player_inventory_state_id.max(0) as usize,
            u8::from(settings.gui_open) | (u8::from(settings.filtering_craftable) << 1),
        );
        if self.recipe_book_signature == Some(signature) {
            return;
        }
        let counts = &self.ui.recipe_browser.inventory;
        let index = &self.ui.recipe_browser.index;
        let mut book = RecipeBookUiState::new(kind, lang);
        book.open = settings.gui_open;
        book.filtering_craftable = settings.filtering_craftable;
        book.highlighted = wire.highlighted.clone();
        for recipe in &index.recipes {
            if !wire.unlocked.contains(&recipe.id) {
                continue;
            }
            if recipe_book_of_category(&recipe.category) != Some(kind) {
                continue;
            }
            book.entries.push(recipe_book_entry(index, counts, recipe));
        }
        // Tabs: vanilla curates the row, so the ids come from the book's own
        // `RecipeBookCategories.getCategories(type)` list rather than from
        // whatever category names the loaded recipes carry — a cooking category
        // (`food`, `blocks`) or a modded one never joins a crafting book, and no
        // row grows past the five vanilla entries.
        //
        // `CRAFTING_CATEGORIES` is `SEARCH` plus the four `CraftingBookCategory`
        // constants in declaration order, which `BookCategory`
        // `::from_crafting_ordinal` already encodes. `SEARCH` is the
        // unconditionally visible `All` tab; every other tab is visible only
        // while it holds a recipe, exactly `RecipeBookTabButton.updateVisibility`.
        let ids: Vec<String> = match kind {
            RecipeBookKind::Crafting => (0..=3u32)
                .filter_map(BookCategory::from_crafting_ordinal)
                .map(|category| category.as_name().to_owned())
                .collect(),
            _ => book
                .entries
                .iter()
                .map(|entry| entry.tab.as_str())
                .filter(|tab| *tab != RECIPE_BOOK_ALL_TAB)
                .fold(Vec::new(), |mut ids: Vec<String>, tab| {
                    if !ids.iter().any(|id| id == tab) {
                        ids.push(tab.to_owned());
                    }
                    ids
                }),
        };
        let mut tabs = vec![RecipeBookTab::all(lang)];
        for id in ids {
            if book.entries.iter().any(|entry| entry.tab == id) {
                let label = match (lang, id.as_str()) {
                    (megu_ui::state::UiLang::Ja, "equipment") => "装備".to_owned(),
                    (megu_ui::state::UiLang::Ja, "building") => "建築".to_owned(),
                    (megu_ui::state::UiLang::Ja, "misc") => "その他".to_owned(),
                    (megu_ui::state::UiLang::Ja, "redstone") => "レッドストーン".to_owned(),
                    (megu_ui::state::UiLang::Ja, "food") => "食料".to_owned(),
                    (megu_ui::state::UiLang::Ja, "blocks") => "ブロック".to_owned(),
                    _ => crate::recipe_ingest::humanize_id(&id),
                };
                tabs.push(RecipeBookTab { id, label });
            }
        }
        book.tabs = tabs;
        self.recipe_book_signature = Some(signature);
        if let Some(screen) = self.container_screen.as_mut() {
            screen.set_recipe_book(book);
        }
    }

    /// Recipe-browser `R`/`U`/`W` open: navigate to the recipe browser focused
    /// on `item` (recipes/uses detail, or a machine-tutorial scene on the Machine
    /// Tutorials tab). A hovered stack is ground truth, so the id lands in the
    /// catalog even when no JAR declared it.
    pub(in crate::window) fn open_recipe_browser_focused(&mut self, item: &str, focus: RecipeFocus) {
        if self.ui.recipe_browser.index.item(item).is_none() {
            let name = crate::recipe_ingest::humanize_id(item);
            self.ui
                .recipe_browser
                .index
                .add_item(ItemEntry::new(item, &name));
        }
        match focus {
            RecipeFocus::Recipes => self
                .ui
                .recipe_browser
                .open_detail(item, DetailMode::Recipes),
            RecipeFocus::Uses => self.ui.recipe_browser.open_detail(item, DetailMode::Uses),
            RecipeFocus::MachineTutorial => {
                let scene = crate::recipe_ingest::machine_tutorial_scene_for(
                    &self.ui.recipe_browser.index,
                    item,
                );
                self.ui.recipe_browser.machine_tutorial = Some(scene);
                self.ui.recipe_browser.tab = BrowserTab::MachineTutorials;
            }
        }
        self.container_suspended_for_recipe = self.container_screen.is_some();
        self.clear_gameplay_controls();
        for action in self.ui.open_recipe_browser() {
            self.dispatch_ui_action(&action);
        }
        self.maybe_regrab();
    }

    /// Per-frame feed for the recipe browser's live inputs: the 20 Hz
    /// clock driving tag-slot cycling, the player-inventory mirror the
    /// craftable-only filter + autofill coloring read (rebuilt only when
    /// `player_inventory_state_id` moves), and a one-shot lang re-ingest
    /// when the display locale changed.
    pub(in crate::window) fn sync_recipe_browser_side_state(&mut self) {
        let browser = &mut self.ui.recipe_browser;
        browser.clock_ticks = self
            .frame_start
            .saturating_duration_since(self.ui_anim_epoch)
            .as_millis() as u64
            / 50;
        if let Some(live) = &self.live {
            if live.player_inventory_state_id != self.recipe_inventory_state {
                self.recipe_inventory_state = live.player_inventory_state_id;
                browser.inventory.clear();
                for stack in live.player_inventory.values() {
                    if stack.item_id != 0 && stack.count > 0 {
                        let id =
                            crate::recipe_ingest::item_name_for_id(stack.item_id.max(0) as u32);
                        *browser.inventory.entry(id).or_insert(0) += stack.count as u64;
                    }
                }
            }
        } else if self.recipe_inventory_state != 0 {
            self.recipe_inventory_state = 0;
            browser.inventory.clear();
        }
        if browser.active_locale != self.lang_ingested_locale {
            let _ = crate::recipe_ingest::ingest_lang_into_ui(&self.session_paths, browser);
            self.lang_ingested_locale = browser.active_locale.clone();
        }
    }
}
