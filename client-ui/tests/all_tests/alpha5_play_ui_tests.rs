use megu_client_ui::container_screen::{
    menu_schema, ContainerScreenState, ContainerSlotHotkey, UiItemStack,
};
use megu_client_ui::creative_screen::{
    CreativeClick, CreativeInventoryAction, CreativeInventoryState, CreativeItem, CreativeTab,
};
use megu_client_ui::draw::{UiDrawList, VanillaContainerTextureId};
use megu_client_ui::gameplay_screens::{
    BedSleepOverlay, BookEditorClick, BookEditorState, EndCreditsState,
};
use megu_client_ui::state::{HudScreenOverlay, LiveStatusEffect, UiState};

#[test]
fn container_skins_cover_registry_menus_and_inventory() {
    // The atlas binds one jar texture per menu; menu 17 is deliberately absent
    // because `LecternScreen` is a `BookViewScreen` and paints the `book.png`
    // page frame instead of a container panel.
    let path = |menu_id: u32| VanillaContainerTextureId::for_menu_id(menu_id).map(|id| id.path());
    assert_eq!(path(0), Some("container/generic_54.png"));
    assert_eq!(path(5), Some("container/generic_54.png"));
    assert_eq!(path(14), Some("container/furnace.png"));
    assert_eq!(path(17), None);
    assert_eq!(path(u32::MAX), Some("container/inventory.png"));
    assert_eq!(path(99), None);
}

#[test]
fn container_hotkeys_and_shift_click_emit_protocol_modes() {
    let mut c = ContainerScreenState::new(menu_schema(14).unwrap(), 2, 3, "Furnace");
    c.set_slot(0, UiItemStack::new(1, 4));
    c.hover(Some(0));
    assert_eq!(c.click_with_shift(0, 0, true).unwrap().mode, 1);
    assert_eq!(
        c.handle_slot_hotkey(ContainerSlotHotkey::HotbarSwap(8))
            .unwrap()
            .mode,
        2
    );
    assert_eq!(
        c.handle_slot_hotkey(ContainerSlotHotkey::OffhandSwap)
            .unwrap()
            .button,
        40
    );
    c.set_slot(0, UiItemStack::new(1, 4));
    assert_eq!(
        c.handle_slot_hotkey(ContainerSlotHotkey::DropStack)
            .unwrap()
            .button,
        1
    );
}

#[test]
fn creative_inventory_search_tabs_actions_and_render() {
    let mut c = CreativeInventoryState::default();
    c.set_items(vec![
        CreativeItem {
            item_id: 1,
            name: "stone".into(),
            count: 64,
        },
        CreativeItem {
            item_id: 2,
            name: "dirt".into(),
            count: 64,
        },
    ]);
    c.set_search("sto");
    assert_eq!(c.filtered_items().count(), 1);
    assert_eq!(
        c.click(CreativeClick::Item(0)),
        Some(CreativeInventoryAction::SetCreativeSlot {
            slot: -1,
            item_id: 1,
            count: 64
        })
    );
    c.click(CreativeClick::Tab(CreativeTab::Search));
    let mut out = UiDrawList::new();
    c.render(640, 360, &mut out);
    assert!(!out.commands.is_empty());
}

#[test]
fn gameplay_editors_and_hud_fields_are_operable() {
    let mut book = BookEditorState::new(4);
    book.type_char('A');
    book.click(BookEditorClick::Next);
    book.type_char('B');
    assert_eq!(book.pages, vec!["A", "B"]);
    book.click(BookEditorClick::SignAndClose);
    book.type_char('T');
    assert!(
        matches!(book.submit_title(), megu_client_ui::gameplay_screens::BookEditorAction::Save { title: Some(t), .. } if t=="T")
    );
    let mut credits = EndCreditsState::default();
    credits.load_text("one", "two");
    credits.tick(1.0, true);
    assert!(credits.scroll > 0.0);
    let overlay = BedSleepOverlay { visible: true };
    // Vanilla `InBedChatScreen.init:25`: Leave Bed button at `(w/2 - 100, h - 40, 200, 20)`.
    assert!(overlay.click(320, 330, 640, 360));
    let mut ui = UiState::default();
    ui.hud.status_effects.push(LiveStatusEffect {
        effect_id: 1,
        name: "Speed".into(),
        display_name: "Speed".into(),
        ambient: false,
        amplifier: 0,
        duration_ticks: 100,
        beneficial: true,
    });
    ui.hud.screen_overlay = HudScreenOverlay {
        hurt_alpha: 0.5,
        ..Default::default()
    };
    ui.set_translations([("menu.singleplayer".to_string(), "Solo".to_string())].into());
    assert_eq!(ui.translate("menu.singleplayer", "Singleplayer"), "Solo");
}
