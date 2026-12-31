// SPDX-License-Identifier: LGPL-3.0-or-later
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
        // Vanilla `AbstractContainerScreen.renderSlot:219`: two collected slots of 8 ->
        // 16×16 translucent white fill (0x80FFFFFF) under the preview stack + shadowed white count 4.
        let ghost_fills = draw
            .commands
            .iter()
            .filter(|cmd| {
                matches!(cmd, UiCommand::FillRect { rect, color }
                    if rect.w == 16 && rect.h == 16 && *color == UiColor::rgba(255, 255, 255, 128))
            })
            .count();
        assert_eq!(ghost_fills, 2, "each collected slot gets 16x16 0x80FFFFFF drag fill");
        let preview_counts = draw
            .commands
            .iter()
            .filter(|cmd| {
                matches!(cmd, UiCommand::Text { color, text, shadow: true, .. }
                    if *color == palette::TEXT && text == "4")
            })
            .count();
        assert_eq!(preview_counts, 2, "each collected slot previews shadowed white count 4");
    }

    #[test]
    fn slot_highlight_is_vanilla_gui_overlay_fill_over_item_and_18x18_hitbox() {
        let mut screen = test_state(0);
        screen.set_slot(0, items(1, 16).with_namespaced_id("minecraft:stone"));
        let panel = screen.panel_rect(800.0, 600.0);
        let hit = screen.slot_hit_rect(0, panel).expect("slot 0 hit rect");
        let slot = screen.slot_rect(0, panel).expect("slot 0 rect");
        assert_eq!(hit, UiRect::new(slot.x - 1, slot.y - 1, 18, 18));
        assert_eq!(screen.slot_at(slot.x - 1, slot.y + 8, 800.0, 600.0), Some(0));
        assert_eq!(screen.slot_at(slot.x + 16, slot.y + 8, 800.0, 600.0), Some(0));
        assert_ne!(screen.slot_at(slot.x + 17, slot.y + 8, 800.0, 600.0), Some(0));
        screen.hovered_slot = Some(0);
        let mut draw = crate::draw::UiDrawList::new();
        screen.render(800.0, 600.0, &mut draw);
        let item_pos = draw
            .commands
            .iter()
            .position(|c| matches!(c, UiCommand::ItemIcon { .. }))
            .expect("item drawn");
        let hi_pos = draw
            .commands
            .iter()
            .position(|c| {
                matches!(c, UiCommand::FillGradient { rect, top, bottom, layer }
                    if *rect == UiRect::new(slot.x, slot.y, 16, 16)
                        && *top == UiColor::rgba(255, 255, 255, 128)
                        && *bottom == UiColor::rgba(255, 255, 255, 128)
                        && *layer == UiRenderLayer::GuiOverlay)
            })
            .expect("Vanilla 0x80FFFFFF GuiOverlay 16x16 fill highlight drawn");
        assert!(hi_pos > item_pos, "slot highlight must paint OVER the item stack");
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
