// SPDX-License-Identifier: LGPL-3.0-or-later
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
        // The ghost overlay is the translucent red wash over that slot's 16×16 interior.
        let ghost_slot = screen
            .slot_rect(1, panel)
            .expect("the first grid cell has a slot");
        let ghost_inner = UiRect::new(ghost_slot.x, ghost_slot.y, 16, 16);
        assert!(
            out.commands.iter().any(|command| matches!(
                command,
                UiCommand::FillRect { rect, color }
                    if *rect == ghost_inner && color.a < 255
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
