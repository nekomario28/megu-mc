// SPDX-License-Identifier: LGPL-3.0-or-later

use megu_client_ui::container_screen::{
    menu_schema, ContainerScreenState, GuiSpace, MenuScreenKind, MerchantOfferView,
    WorkstationAction, ALL_VANILLA_MENUS,
};
use megu_client_ui::draw::{GuiSpriteAtlas, UiCommand, UiDrawList, UiRect, text_height, text_width};
use megu_client_ui::hud_widgets::{HudAuxiliaryState, HudSnapshot, HudWidgetsRenderer};
use megu_core::ui_contract::compute_gui_scale;

const RESOLUTIONS: [(u32, u32); 5] = [
    (854, 480),
    (1280, 720),
    (1920, 1080),
    (2560, 1440),
    (3840, 2160),
];

fn overlaps(a: UiRect, b: UiRect) -> bool {
    a.intersects(b)
}

fn command_rect(command: &UiCommand) -> Option<UiRect> {
    match command {
        UiCommand::FillRect { rect, .. }
        | UiCommand::FillGradient { rect, .. }
        | UiCommand::BorderRect { rect, .. }
        | UiCommand::ProgressBar { rect, .. }
        | UiCommand::ItemIcon { rect, .. }
        | UiCommand::Sprite { rect, .. } => Some(*rect),
        UiCommand::Text {
            x, y, scale, text, ..
        } => Some(UiRect::new(
            *x,
            *y,
            text_width(text, *scale),
            text_height(text, *scale),
        )),
    }
}

#[test]
fn all_vanilla_workstation_menus_layout_and_click_deterministically() {
    assert_eq!(ALL_VANILLA_MENUS.len(), 25);
    for (menu_id, schema) in ALL_VANILLA_MENUS.iter().enumerate() {
        assert_eq!(
            menu_schema(menu_id as u32).map(|s| s.name),
            Some(schema.name)
        );
        let mut baseline_action = None;
        let mut baseline_button = None;
        for (width, height) in RESOLUTIONS {
            let viewport_w = width;
            let viewport_h = height;
            let mut state = ContainerScreenState::new(schema, 7, 19, schema.name);
            let layout = state.layout(viewport_w as f32, viewport_h as f32);
            for slot in &layout.slots {
                assert!(
                    slot.rect.x >= 0 && slot.rect.y >= 0,
                    "{} slot {} starts outside viewport",
                    schema.name,
                    slot.index
                );
                assert!(
                    slot.rect.right() <= viewport_w as i32
                        && slot.rect.bottom() <= viewport_h as i32,
                    "{} slot {} exceeds viewport",
                    schema.name,
                    slot.index
                );
            }
            for (index, a) in layout.slots.iter().enumerate() {
                for b in layout.slots.iter().skip(index + 1) {
                    assert!(
                        !overlaps(a.rect, b.rect),
                        "{} slots {} and {} overlap",
                        schema.name,
                        a.index,
                        b.index
                    );
                }
            }
            for button in &layout.buttons {
                assert!(
                    button.rect.x >= 0 && button.rect.y >= 0,
                    "{} button {} starts outside viewport",
                    schema.name,
                    button.id
                );
                assert!(
                    button.rect.right() <= viewport_w as i32
                        && button.rect.bottom() <= viewport_h as i32,
                    "{} button {} exceeds viewport",
                    schema.name,
                    button.id
                );
                assert!(
                    !layout
                        .slots
                        .iter()
                        .any(|slot| overlaps(slot.rect, button.rect)),
                    "{} button {} overlaps a slot",
                    schema.name,
                    button.id
                );
            }
            for (index, a) in layout.buttons.iter().enumerate() {
                for b in layout.buttons.iter().skip(index + 1) {
                    assert!(
                        !overlaps(a.rect, b.rect),
                        "{} buttons {} and {} overlap",
                        schema.name,
                        a.id,
                        b.id
                    );
                }
            }

            let mut draw = UiDrawList::new();
            state.render(viewport_w as f32, viewport_h as f32, &mut draw);
            assert!(
                !draw.is_empty(),
                "{} emitted no visual primitives",
                schema.name
            );
            if schema.screen == MenuScreenKind::BookView {
                // `LecternScreen` is a `BookViewScreen`: the 192×192 page
                // frame replaces the panel skin, the slots and the title, so
                // the container-chrome count below does not apply.
                assert_eq!(
                    (layout.panel.w, layout.panel.h),
                    (192, 192),
                    "{} is not the vanilla book page frame",
                    schema.name
                );
                assert!(
                    layout.slots.is_empty(),
                    "{} painted container slots over a book view",
                    schema.name
                );
                let painted = |rect: UiRect| {
                    draw.commands
                        .iter()
                        .any(|command| command_rect(command) == Some(rect))
                };
                assert!(
                    painted(layout.panel),
                    "{} emitted no page frame",
                    schema.name
                );
                for button in &layout.buttons {
                    assert!(
                        painted(button.rect),
                        "{} emitted no page button {}",
                        schema.name,
                        button.id
                    );
                }
            } else {
                let generic_commands =
                    4 + layout.slots.len() * 2 + layout.bars.len() + layout.buttons.len() * 3;
                assert!(
                    draw.len() > generic_commands,
                    "{} emitted no workstation-specific visual primitive",
                    schema.name
                );
            }
            for command in &draw.commands {
                if let Some(rect) = command_rect(command) {
                    assert!(
                        rect.x >= 0
                            && rect.y >= 0
                            && rect.right() <= viewport_w as i32
                            && rect.bottom() <= viewport_h as i32,
                        "{} emitted an out-of-bounds draw command: {command:?}",
                        schema.name
                    );
                }
            }

            // `BookViewScreen` paints no container slot — menu 17's only slot
            // is the sync-only book slot — so the client dispatches nothing.
            if schema.screen == MenuScreenKind::BookView {
                assert!(
                    state.click(0, 0).is_none(),
                    "{} dispatched a click for a book slot",
                    schema.name
                );
            } else {
                let action = state
                    .click(0, 0)
                    .expect("slot-zero click should be deterministic");
                if let Some(expected) = &baseline_action {
                    assert_eq!(
                        &action, expected,
                        "{} click changed by resolution",
                        schema.name
                    );
                } else {
                    baseline_action = Some(action);
                }
            }

            let button_id = schema
                .buttons
                .first()
                .map(|button| if button.dynamic { 0 } else { button.id });
            let button = button_id.and_then(|id| state.button_click(id));
            if button_id.is_some() {
                assert!(
                    button.is_some(),
                    "{} button click was rejected",
                    schema.name
                );
            }
            if let Some(expected) = baseline_button {
                assert_eq!(
                    button, expected,
                    "{} button click changed by resolution",
                    schema.name
                );
            } else {
                baseline_button = Some(button);
            }
        }
    }
}

#[test]
fn hud_widgets_fit_every_resolution_and_gui_scale() {
    let snapshot = HudSnapshot::demo();
    for (width, height) in RESOLUTIONS {
        for scale in 1..=4 {
            let renderer = HudWidgetsRenderer::with_gui_scale(scale);
            let mut draw = UiDrawList::new();
            let report = renderer.render(&snapshot, width, height, &mut draw);
            assert!(!draw.is_empty(), "HUD emitted no commands at scale {scale}");
            for region in report.regions() {
                assert!(
                    region.rect.x >= 0 && region.rect.y >= 0,
                    "{} starts outside viewport",
                    region.name
                );
                assert!(
                    region.rect.right() <= width as i32 && region.rect.bottom() <= height as i32,
                    "{} exceeds viewport at scale {scale}",
                    region.name
                );
            }
            for (index, a) in report.regions().iter().enumerate() {
                for b in report.regions().iter().skip(index + 1) {
                    assert!(
                        !overlaps(a.rect, b.rect),
                        "HUD regions {} and {} overlap at scale {scale}",
                        a.name,
                        b.name
                    );
                }
            }
        }
    }
}

#[test]
fn mount_jump_and_attack_indicators_fit_every_gui_scale() {
    let state = HudAuxiliaryState {
        mount_health: 13.0,
        mount_max_health: 20.0,
        jump_charge: 0.75,
        attack_cooldown: 0.6,
        damage_flash: true,
    };
    for (width, height) in RESOLUTIONS {
        for scale in 1..=4 {
            let renderer = HudWidgetsRenderer::with_gui_scale(scale);
            let mut draw = UiDrawList::new();
            let report = renderer.render_auxiliary(&state, width, height, &mut draw);
            assert_eq!(report.regions().len(), 3);
            for region in report.regions() {
                assert!(
                    region.rect.x >= 0
                        && region.rect.y >= 0
                        && region.rect.right() <= width as i32
                        && region.rect.bottom() <= height as i32,
                    "{} exceeds viewport at scale {scale}",
                    region.name
                );
            }
            for (index, a) in report.regions().iter().enumerate() {
                for b in report.regions().iter().skip(index + 1) {
                    assert!(
                        !overlaps(a.rect, b.rect),
                        "{} and {} overlap at scale {scale}",
                        a.name,
                        b.name
                    );
                }
            }
        }
    }
}

#[test]
fn anvil_rename_focus_typing_and_backspace_emit_typed_actions() {
    let schema = menu_schema(8).unwrap();
    let mut state = ContainerScreenState::new(schema, 2, 3, "Anvil");
    let field = state.rename_input_rect(854.0, 480.0).unwrap();
    assert_eq!(state.click_at(field.x + 2, field.y + 2, 854.0, 480.0), None);
    assert!(state.rename_focused);
    assert_eq!(
        state.handle_rename_char('S'),
        Some(WorkstationAction::RenameItem("S".into()))
    );
    assert_eq!(
        state.handle_rename_char('w'),
        Some(WorkstationAction::RenameItem("Sw".into()))
    );
    assert_eq!(
        state.handle_rename_backspace(),
        Some(WorkstationAction::RenameItem("S".into()))
    );
    assert_eq!(
        state.set_rename_text("Sword"),
        Some(WorkstationAction::RenameItem("Sword".into()))
    );
    let mut draw = UiDrawList::new();
    state.render(854.0, 480.0, &mut draw);
    assert!(draw
        .commands
        .iter()
        .any(|c| matches!(c, UiCommand::Text { text, .. } if text.starts_with("Sword"))));
}

#[test]
fn beacon_selection_is_tier_gated_and_confirm_emits_selection() {
    let schema = menu_schema(9).unwrap();
    let mut state = ContainerScreenState::new(schema, 2, 3, "Beacon");
    let p = state.panel_rect(854.0, 480.0);
    let point = |x: i32, y: i32| (p.x + 4 + x + 2, p.y + 4 + y + 2);
    // Vanilla BeaconScreen.init 22x22 button origins: tier 1 (53, 22), tier 4 (144, 47), confirm (164, 107).
    let (x, y) = point(53, 22);
    state.click_at(x, y, 854.0, 480.0);
    assert_eq!(
        state.beacon_primary, None,
        "tier 1 must remain locked at pyramid level 0"
    );
    state.set_property(0, 3);
    state.click_at(x, y, 854.0, 480.0);
    assert_eq!(state.beacon_primary, Some(0));
    let (x, y) = point(144, 47);
    state.click_at(x, y, 854.0, 480.0);
    assert_eq!(
        state.beacon_secondary, None,
        "tier 4 regeneration must remain locked at level 3"
    );
    state.set_property(0, 4);
    state.click_at(x, y, 854.0, 480.0);
    assert_eq!(state.beacon_secondary, Some(9));
    let (x, y) = point(164, 107);
    assert_eq!(
        state.click_at(x, y, 854.0, 480.0),
        Some(WorkstationAction::SetBeacon {
            primary: Some(0),
            secondary: Some(9)
        })
    );
}

#[test]
fn merchant_sidebar_scrolls_selects_and_renders_discount_and_stock_state() {
    let schema = menu_schema(19).unwrap();
    let mut state = ContainerScreenState::new(schema, 2, 3, "Merchant");
    let offers: Vec<_> = (0..10)
        .map(|i| MerchantOfferView {
            input1: "minecraft:emerald".into(),
            input2: Some("minecraft:book".into()),
            output: "minecraft:enchanted_book".into(),
            original_cost: 20,
            effective_cost: if i == 3 { 12 } else { 20 },
            uses: 0,
            max_uses: 12,
            out_of_stock: i == 3,
        })
        .collect();
    state.set_merchant_offers(offers);
    state.scroll_merchant(3);
    assert_eq!(state.merchant_scroll_offset, 3);
    let p = state.panel_rect(854.0, 480.0);
    assert_eq!(
        state.click_at(p.x + 4 + 10, p.y + 4 + 20, 854.0, 480.0),
        Some(WorkstationAction::SelectTrade(3))
    );
    assert_eq!(state.selected_trade_index, Some(3));
    let mut draw = UiDrawList::new();
    state.render(854.0, 480.0, &mut draw);
    assert!(draw.commands.iter().any(|c| matches!(c, UiCommand::Text { text, color, .. } if text == "20>12" && *color == megu_client_ui::draw::palette::ACCENT)));
    assert!(draw.commands.iter().any(|c| matches!(c, UiCommand::Text { text, color, .. } if text == "X" && *color == megu_client_ui::draw::palette::DANGER)));
}

fn click_button(
    state: &mut ContainerScreenState,
    id: i32,
    width: f32,
    height: f32,
) -> Option<WorkstationAction> {
    let rect = state
        .layout(width, height)
        .buttons
        .into_iter()
        .find(|b| b.id == id)?
        .rect;
    state.click_at(
        rect.x + rect.w as i32 / 2,
        rect.y + rect.h as i32 / 2,
        width,
        height,
    )
}

#[test]
fn enchanting_rows_are_tier_gated_and_render_clues() {
    let mut state = ContainerScreenState::new(menu_schema(13).unwrap(), 1, 1, "Enchanting");
    for tier in 0..3 {
        state.set_property(tier, (tier + 1) * 3);
    }
    state.set_property(4, 7);
    state.set_property(7, 2);
    let layout = state.layout(1280.0, 720.0);
    assert_eq!(layout.buttons.len(), 3);
    assert_eq!(layout.buttons[0].rect.w, 108);
    for tier in 0..3 {
        assert_eq!(
            click_button(&mut state, tier, 1280.0, 720.0),
            Some(WorkstationAction::ClickButton(tier))
        );
    }
    state.set_property(1, 0);
    assert_eq!(click_button(&mut state, 1, 1280.0, 720.0), None);
    let mut draw = UiDrawList::new();
    state.render(1280.0, 720.0, &mut draw);
    assert!(draw
        .commands
        .iter()
        .any(|c| matches!(c, UiCommand::Text { text, .. } if text.contains("7 2"))));
}

#[test]
fn crafter_empty_slots_toggle_and_nonempty_slots_reject() {
    let mut state = ContainerScreenState::new(menu_schema(7).unwrap(), 1, 1, "Crafter");
    let panel = state.panel_rect(1280.0, 720.0);
    let click_slot = |state: &mut ContainerScreenState, slot: usize| {
        let def = state
            .schema()
            .container_slots
            .iter()
            .find(|s| s.index == slot as i16)
            .unwrap();
        state.click_at(
            panel.x + def.x + 8,
            panel.y + def.y + 8,
            1280.0,
            720.0,
        )
    };
    assert_eq!(
        click_slot(&mut state, 4),
        Some(WorkstationAction::ToggleCrafterSlot {
            slot: 4,
            disabled: true
        })
    );
    assert!(state.is_crafter_slot_disabled(4));
    let mut draw = UiDrawList::new();
    state.render(1280.0, 720.0, &mut draw);
    assert!(draw.commands.iter().any(|c| matches!(c, UiCommand::FillRect { color, .. } if *color == megu_client_ui::draw::palette::DANGER)));
    state.set_slot(5, megu_client_ui::container_screen::UiItemStack::new(1, 1));
    assert_eq!(click_slot(&mut state, 5), None);
    state.set_property(9, 1);
    let mut triggered = UiDrawList::new();
    state.render(1280.0, 720.0, &mut triggered);
    assert!(triggered
        .commands
        .iter()
        .any(|c| matches!(c, UiCommand::Text { text, .. } if text == "TRIGGERED")));
}

#[test]
fn loom_grid_scrolls_selects_and_previews_banner() {
    let mut state = ContainerScreenState::new(menu_schema(18).unwrap(), 1, 1, "Loom");
    state.set_loom_patterns((0..25).map(|i| format!("minecraft:pattern_{i}")).collect());
    assert_eq!(
        click_button(&mut state, 0, 1280.0, 720.0),
        Some(WorkstationAction::ClickButton(0))
    );
    state.scroll_loom(1);
    assert_eq!(state.loom_scroll_row, 1);
    assert_eq!(
        click_button(&mut state, 4, 1280.0, 720.0),
        Some(WorkstationAction::ClickButton(4))
    );
    let mut draw = UiDrawList::new();
    state.render(1280.0, 720.0, &mut draw);
    assert!(draw.commands.iter().any(
        |c| matches!(c, UiCommand::ItemIcon { item_id, .. } if item_id == "minecraft:white_banner")
    ));
}

#[test]
fn stonecutter_grid_scrolls_selects_and_draws_recipe_icons() {
    let mut state = ContainerScreenState::new(menu_schema(24).unwrap(), 1, 1, "Stonecutter");
    state.set_stonecutter_recipes(
        (0..21)
            .map(|i| format!("minecraft:stone_variant_{i}"))
            .collect(),
    );
    assert_eq!(
        click_button(&mut state, 0, 1280.0, 720.0),
        Some(WorkstationAction::ClickButton(0))
    );
    state.scroll_stonecutter(1);
    assert_eq!(state.stonecutter_scroll_row, 1);
    assert_eq!(
        click_button(&mut state, 4, 1280.0, 720.0),
        Some(WorkstationAction::ClickButton(4))
    );
    let mut draw = UiDrawList::new();
    state.render(1280.0, 720.0, &mut draw);
    assert!(draw.commands.iter().any(|c| matches!(c, UiCommand::ItemIcon { item_id, .. } if item_id == "minecraft:stone_variant_4")));
}

#[test]
fn smithing_preview_and_invalid_arrow_are_visible() {
    let mut state = ContainerScreenState::new(menu_schema(21).unwrap(), 1, 1, "Smithing");
    state.set_slot(
        1,
        megu_client_ui::container_screen::UiItemStack::new(1, 1)
            .with_namespaced_id("minecraft:diamond_chestplate"),
    );
    state.set_slot(
        2,
        megu_client_ui::container_screen::UiItemStack::new(2, 1)
            .with_namespaced_id("minecraft:netherite_ingot"),
    );
    let mut draw = UiDrawList::new();
    state.render(1280.0, 720.0, &mut draw);
    assert!(draw.commands.iter().any(|c| matches!(c, UiCommand::ItemIcon { item_id, .. } if item_id == "minecraft:diamond_chestplate")));
    assert!(draw.commands.iter().any(|c| matches!(c, UiCommand::Text { text, color, .. } if text == "X" && *color == megu_client_ui::draw::palette::DANGER)));
}

#[test]
fn lectern_page_turns_emit_lectern_menu_clicks() {
    // `LecternScreen` is a `BookViewScreen`; its only controls are the two
    // `PageButton`s, whose ids are `LecternMenu`'s pageBack = 1 and
    // pageForward = 2. There is no container panel and no "Page N" caption.
    let mut state = ContainerScreenState::new(menu_schema(17).unwrap(), 1, 1, "Lectern");
    state.set_book_pages(vec!["one".to_owned(), "two".to_owned(), "three".to_owned()]);
    state.set_property(0, 1);
    for id in [1, 2] {
        assert_eq!(
            click_button(&mut state, id, 1280.0, 720.0),
            Some(WorkstationAction::ClickButton(id))
        );
    }
    assert_eq!(click_button(&mut state, 3, 1280.0, 720.0), None);
    let mut draw = UiDrawList::new();
    state.render(1280.0, 720.0, &mut draw);
    assert!(draw
        .commands
        .iter()
        .any(|c| matches!(c, UiCommand::Text { text, .. } if text == "Page 2 of 3")));
}

#[test]
fn scaled_workstation_clicks_use_gui_unit_layout() {
    for scale in 1..=4u32 {
        let mut state = ContainerScreenState::new(menu_schema(13).unwrap(), 1, 1, "Enchanting");
        state.set_property(2, 5);
        let space = GuiSpace::from_physical(1920.0, 1080.0, scale).unwrap();
        let layout = state.layout(space.logical_w(), space.logical_h());
        let rect = layout.buttons.iter().find(|b| b.id == 2).unwrap().rect;
        // The button is authored in GUI units; the pointer arrives in device
        // pixels, so the click goes through the one owner in both directions.
        let painted = space.to_device_rect(rect);
        assert_eq!(
            state.click_at_device(
                space,
                painted.x + painted.w as i32 / 2,
                painted.y + painted.h as i32 / 2,
                0
            ),
            Some(WorkstationAction::ClickButton(2))
        );
    }
}

#[test]
fn all_menus_fit_and_keep_hitboxes_disjoint_at_all_requested_scales() {
    for schema in &ALL_VANILLA_MENUS {
        for (width, height) in RESOLUTIONS {
            // Only scales vanilla would actually select for this framebuffer:
            // `calculateScale` never lands on a scale whose GUI units fall
            // below 320x240, so a container panel always fits the GUI grid.
            for requested in 0..=4 {
                let scale = compute_gui_scale(width, height, requested);
                let mut state = ContainerScreenState::new(schema, 7, 19, schema.name);
                if schema.menu_id == 19 {
                    state.set_merchant_offers(
                        (0..9)
                            .map(|_| MerchantOfferView {
                                input1: "minecraft:emerald".into(),
                                input2: None,
                                output: "minecraft:bread".into(),
                                original_cost: 1,
                                effective_cost: 1,
                                uses: 0,
                                max_uses: 12,
                                out_of_stock: false,
                            })
                            .collect(),
                    );
                } else if schema.menu_id == 24 {
                    state.set_stonecutter_recipes(
                        (0..29).map(|i| format!("minecraft:cut_{i}")).collect(),
                    );
                }
                let space = GuiSpace::from_physical(width as f32, height as f32, scale).unwrap();
                let logical_w = space.logical_w() as i32;
                let logical_h = space.logical_h() as i32;
                let layout = state.layout(space.logical_w(), space.logical_h());
                assert!(
                    layout.panel.x >= 0
                        && layout.panel.y >= 0
                        && layout.panel.right() <= logical_w
                        && layout.panel.bottom() <= logical_h,
                    "{} panel at {}x{} scale {}",
                    schema.name,
                    width,
                    height,
                    scale
                );
                for slot in &layout.slots {
                    assert!(
                        slot.rect.x >= 0
                            && slot.rect.y >= 0
                            && slot.rect.right() <= logical_w
                            && slot.rect.bottom() <= logical_h,
                        "{} slot at scale {}",
                        schema.name,
                        scale
                    );
                }
                for button in &layout.buttons {
                    assert!(
                        button.rect.x >= 0
                            && button.rect.y >= 0
                            && button.rect.right() <= logical_w
                            && button.rect.bottom() <= logical_h,
                        "{} button at scale {}",
                        schema.name,
                        scale
                    );
                    assert!(
                        !layout.slots.iter().any(|s| overlaps(s.rect, button.rect)),
                        "{} button {} overlaps slot at scale {}",
                        schema.name,
                        button.id,
                        scale
                    );
                    assert!(
                        button.rect.x >= layout.panel.x
                            && button.rect.y >= layout.panel.y
                            && button.rect.right() <= layout.panel.right()
                            && button.rect.bottom() <= layout.panel.bottom(),
                        "{} button {} escapes panel at scale {}",
                        schema.name,
                        button.id,
                        scale
                    );
                }
                for (i, a) in layout.slots.iter().enumerate() {
                    for b in layout.slots.iter().skip(i + 1) {
                        assert!(
                            !overlaps(a.rect, b.rect),
                            "{} slots overlap at scale {}",
                            schema.name,
                            scale
                        );
                    }
                }
                for (i, a) in layout.buttons.iter().enumerate() {
                    for b in layout.buttons.iter().skip(i + 1) {
                        assert!(
                            !overlaps(a.rect, b.rect),
                            "{} buttons overlap at scale {}",
                            schema.name,
                            scale
                        );
                    }
                }
                let mut draw = UiDrawList::new();
                state.render_device(space, None, &GuiSpriteAtlas::default(), &mut draw);
                for command in &draw.commands {
                    if let Some(rect) = command_rect(command) {
                        assert!(
                            rect.x >= 0
                                && rect.y >= 0
                                && rect.right() <= width as i32
                                && rect.bottom() <= height as i32,
                            "{} draw command outside the framebuffer at scale {}: {command:?}",
                            schema.name,
                            scale
                        );
                    }
                }
            }
        }
    }
}
