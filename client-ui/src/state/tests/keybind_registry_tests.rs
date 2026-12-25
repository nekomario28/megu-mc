// SPDX-License-Identifier: LGPL-3.0-or-later
//! Key bind capture, reset, and descriptor registry.

use super::*;

fn jetpack() -> crate::qol_helpers::ModKeybindDescriptor {
    crate::qol_helpers::ModKeybindDescriptor {
        mod_id: "zzzmod".to_string(),
        translation_key: "key.zzzmod.toggle_jetpack".to_string(),
        category_key: "key.categories.zzzmod".to_string(),
        default_key: "KeyG".to_string(),
        context: crate::qol_helpers::KeybindContext::InGame,
    }
}

#[test]
fn registering_mod_keybinds_makes_them_visible_rebindable_and_resettable() {
    let mut ui = UiState::new();
    assert_eq!(ui.keybind_binding("key.forward"), "KeyW");
    ui.register_mod_keybinds(&[jetpack()]);

    // The row is listed under the mod's own category, exactly once.
    let categories = ui.keybind_categories();
    let group = categories
        .iter()
        .find(|category| category.category == "key.categories.zzzmod")
        .expect("mod category listed");
    assert_eq!(group.rows.len(), 1);
    assert_eq!(group.rows[0].id, "key.zzzmod.toggle_jetpack");
    assert_eq!(group.rows[0].key, "KeyG");
    assert_eq!(group.rows[0].default_key, "KeyG");
    assert!(!group.rows[0].conflicted);

    // Rebinding writes the extra map and the row together.
    assert!(ui.rebind_key("key.zzzmod.toggle_jetpack", "KeyJ"));
    assert_eq!(
        ui.settings
            .extra_keybinds
            .get("key.zzzmod.toggle_jetpack")
            .map(String::as_str),
        Some("KeyJ")
    );
    assert_eq!(ui.keybind_binding("key.zzzmod.toggle_jetpack"), "KeyJ");

    // Escape-on-capture unbinds rather than restoring.
    assert!(ui.unbind_key("key.zzzmod.toggle_jetpack"));
    assert_eq!(
        ui.keybind_binding("key.zzzmod.toggle_jetpack"),
        crate::qol_helpers::UNBOUND_BINDING
    );

    // Reset restores the mod default; Reset All restores everything.
    assert!(ui.reset_keybind("key.zzzmod.toggle_jetpack"));
    assert_eq!(ui.keybind_binding("key.zzzmod.toggle_jetpack"), "KeyG");
    assert!(ui.rebind_key("key.zzzmod.toggle_jetpack", "KeyJ"));
    ui.reset_all_keybinds();
    assert_eq!(ui.keybind_binding("key.zzzmod.toggle_jetpack"), "KeyG");
    // The mod row leaves the extra map; Megu's own default stays.
    assert!(!ui
        .settings
        .extra_keybinds
        .contains_key("key.zzzmod.toggle_jetpack"));
    assert_eq!(ui.keybind_binding(KEYBIND_MEGU_CLAIMS), "KeyM");
    // Unknown ids are rejected instead of inventing a row.
    assert!(!ui.rebind_key("key.nobody.nothing", "KeyP"));
}

#[test]
fn legacy_binds_mirror_into_the_settings_slot() {
    let mut ui = UiState::new();
    assert!(ui.rebind_key("key.forward", "KeyI"));
    assert_eq!(ui.settings.keys.forward, "KeyI");
    assert_eq!(ui.keybind_binding("key.forward"), "KeyI");
    // A later host sync keeps the row and the settings slot in step.
    ui.sync_keybind_rows();
    let index = ui.keybinds.index_of_id("key.forward").expect("forward row");
    assert_eq!(ui.keybinds.entries[index].key, "KeyI");
    assert!(ui.reset_keybind("key.forward"));
    assert_eq!(ui.settings.keys.forward, "KeyW");
}

#[test]
fn escape_while_capturing_unbinds_then_closes_the_list() {
    let mut ui = UiState::new();
    ui.screen = Screen::Settings(SettingsTab::Controls);
    ui.keybinds_view = KeyBindsView::Binds;
    ui.capturing_keybind_id = Some("key.jump".to_string());
    let actions = ui.handle_input(UiInputEvent::KeyPressed(UiKey::Escape));
    assert!(
        matches!(actions.as_slice(), [UiAction::SettingsChanged]),
        "{actions:?}"
    );
    assert_eq!(ui.capturing_keybind_id, None);
    assert_eq!(ui.settings.keys.jump, "Unbound");
    assert_eq!(ui.keybind_binding("key.jump"), "Unbound");

    // The next Escape closes the list back to the Controls overview.
    let actions = ui.handle_input(UiInputEvent::KeyPressed(UiKey::Escape));
    assert!(actions.is_empty(), "{actions:?}");
    assert_eq!(ui.keybinds_view, KeyBindsView::Overview);
    assert_eq!(ui.screen, Screen::Settings(SettingsTab::Controls));
}

#[test]
fn key_bind_rows_share_one_index_space_with_the_painter() {
    let mut ui = UiState::new();
    ui.register_mod_keybinds(&[jetpack()]);
    let order = ui.keybind_row_order();
    assert_eq!(
        order.last().map(String::as_str),
        Some("key.zzzmod.toggle_jetpack")
    );
    for (index, id) in order.iter().enumerate() {
        assert_eq!(ui.keybind_id_at(index).as_deref(), Some(id.as_str()));
    }
    // One line per category header plus one per row.
    let lines = ui.keybind_list_lines();
    let rows = order.len() as i32;
    let categories = ui.keybind_categories().len() as i32;
    assert_eq!(lines, rows + categories);
}
