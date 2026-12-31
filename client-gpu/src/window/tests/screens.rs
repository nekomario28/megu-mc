// SPDX-License-Identifier: LGPL-3.0-or-later
//! Screen tests: container slots, creative catalogue, paper doll, recipe browser and menus.

use super::*;

use crate::window::screens::ActiveGameplayScreen;

/// `key.inventory` opens *and* closes the inventory on whichever key holds
/// the action — `E` is just its default.
#[test]
pub(in crate::window) fn rebinding_inventory_moves_open_and_close_to_the_new_key() {
    use megu_client::settings::UNBOUND_INPUT;
    let mut settings = ClientSettings::default();
    // `Tab` is `key.playerList` by default; a player moving the inventory
    // onto it must free it (the Controls screen reports the conflict).
    settings.set_action_binding(VanillaAction::PlayerList, UNBOUND_INPUT);
    settings.set_action_binding(VanillaAction::Inventory, "KeyTab");
    let on_tab = BoundInputs::resolve_interactive(&settings, "KeyTab");
    let on_e = BoundInputs::resolve_interactive(&settings, "KeyE");
    assert!(on_tab.has(VanillaAction::Inventory));
    assert!(on_e.is_empty(), "`E` no longer opens the inventory");

    let mut router = WindowInputRouter::default();
    let route = |router: &mut WindowInputRouter, code: KeyCode, bound: &BoundInputs| {
        router.route_bound_inputs(
            Some(code),
            bound,
            ElementState::Pressed,
            false,
            None,
            None,
            false,
        )
    };
    assert_eq!(
        route(&mut router, KeyCode::Tab, &on_tab),
        vec![WindowInputEvent::OpenInventory]
    );
    assert!(route(&mut router, KeyCode::KeyE, &on_e).is_empty());

    // The surface itself toggles on the event, whatever device sent it.
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.persisted_settings = settings;
    app.live = None;
    app.apply_window_input(WindowInputEvent::OpenInventory);
    assert!(app.own_inventory_open);
    app.apply_window_input(WindowInputEvent::OpenInventory);
    assert!(!app.own_inventory_open);
}

/// `key.sort_inventory` is the player's slot, not a hard-coded `R`.
#[test]
pub(in crate::window) fn rebinding_sort_inventory_moves_the_sort_off_its_default_key() {
    let mut settings = ClientSettings::default();
    settings.set_action_binding(VanillaAction::SortInventory, "KeyK");
    settings.set_action_binding(VanillaAction::Drop, "KeyR");

    let mut app = surface_app(settings);
    app.inventory_sort.enabled = true;
    let title = "Inventory".to_owned();
    app.container_screen = Some(ContainerScreenState::new(
        &PLAYER_INVENTORY_SCHEMA,
        0,
        0,
        title,
    ));

    press_surface(&mut app, "KeyK");
    assert_eq!(
        app.inventory_sort.sort_count, 1,
        "the rebound `key.sort_inventory` sorts the open container"
    );

    press_surface(&mut app, "KeyR");
    assert_eq!(
        app.inventory_sort.sort_count, 1,
        "`R` is `key.drop` here, so it must not sort"
    );
}

/// The Tier-2 mod GUI lane is opt-in by nature: while no mod publishes a
/// `megu:gui_v1` batch the mod-overlay layer stays empty, and one batch
/// published by a mod reaches the HUD pass through
/// [`GpuApp::set_gui_bridge_batch`].
#[test]
pub(in crate::window) fn tier2_mod_gui_batch_reaches_the_mod_overlay_only_when_a_mod_publishes_one() {
    use megu_ui::gui_bridge::{encode_batch, GuiBridgeBatch, GuiBridgeDrawOp};

    let mut app = GpuApp::new(GpuCliConfig::default());
    app.attach_live(LiveSession::offline_with_null_audio());
    // Vanilla: no batch, so the lowering hook is never consulted.
    app.sync_gui_bridge_batch();
    app.refresh_mod_overlay([160, 160], 1);
    assert!(app.ui_modoverlay_list.commands.is_empty());

    let batch = GuiBridgeBatch::new(vec![GuiBridgeDrawOp::FillRect {
        x: 0,
        y: 0,
        w: 160,
        h: 160,
        rgba: [255; 4],
    }]);
    let payload = encode_batch(&batch).expect("a well-formed batch encodes");
    app.live
        .as_mut()
        .expect("live session")
        .ingest_custom_channel_payload_for_test(
            crate::live_session::GUI_BRIDGE_CHANNEL,
            &payload,
        );
    app.sync_gui_bridge_batch();
    app.refresh_mod_overlay([160, 160], 1);
    assert!(
        !app.ui_modoverlay_list.commands.is_empty(),
        "the published batch must reach the mod-overlay layer"
    );

    // Leaving the world drops the batch with the session that produced it.
    app.leave_world_for_title();
    app.refresh_mod_overlay([160, 160], 1);
    assert!(app.ui_modoverlay_list.commands.is_empty());
}

/// The opt-in Shulker/Bundle peek reads the container contents the stack
/// carries; an empty stack or a stack with no `minecraft:container`
/// component yields no rows, so a vanilla tooltip is never padded.
#[test]
pub(in crate::window) fn shulker_peek_rows_come_from_the_carried_container_component() {
    use megu_proto::item_components::VerifiedComponent;

    let bread = protocol_767_table()
        .registry_id("minecraft:item", "minecraft:bread")
        .expect("pinned item registry");
    let apple = protocol_767_table()
        .registry_id("minecraft:item", "minecraft:apple")
        .expect("pinned item registry");

    // No container component: nothing to peek.
    let plain = ItemStackComponents {
        count: 1,
        item_id: i32::try_from(bread).expect("id fits"),
        added: Vec::new(),
        removed: Vec::new(),
    };
    assert!(shulker_peek_lines(Some(&plain), None, megu_ui::state::UiLang::En).is_empty());
    assert!(shulker_peek_lines(None, None, megu_ui::state::UiLang::En).is_empty());

    let raw = VerifiedComponent::Container(vec![
        megu_proto::ItemStack {
            count: 5,
            item_id: bread,
            added: Vec::new(),
            removed: Vec::new(),
        },
        megu_proto::ItemStack {
            count: 2,
            item_id: apple,
            added: Vec::new(),
            removed: Vec::new(),
        },
    ])
    .to_raw()
    .expect("the container component encodes canonically");
    let carried = ItemStackComponents {
        count: 1,
        item_id: i32::try_from(bread).expect("id fits"),
        added: vec![megu_client::protocol::ItemComponentPatch {
            type_id: i32::try_from(raw.type_id).expect("component id fits"),
            data: raw.data,
        }],
        removed: Vec::new(),
    };
    let rows = shulker_peek_lines(Some(&carried), None, megu_ui::state::UiLang::En);
    assert_eq!(rows.len(), 2);
    assert!(rows[0].ends_with("x5"), "rows carry the stack counts: {rows:?}");
}

/// `key.sort_inventory` is an opt-in feature: while
/// `builtin_inventory_sort` is off the press is a silent no-op — no local
/// mutation and no status line — even in multiplayer with a container
/// open, where the enabled path explains that the server owns the
/// inventory.
#[test]
pub(in crate::window) fn sort_inventory_is_silent_noop_when_disabled_even_in_live_multiplayer() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.attach_live(LiveSession::offline_with_null_audio());
    app.container_screen = Some(ContainerScreenState::new(
        &PLAYER_INVENTORY_SCHEMA,
        0,
        0,
        "Inventory".to_owned(),
    ));
    if let Some(screen) = app.container_screen.as_mut() {
        screen.set_slot(9, UiItemStack::new(9, 5));
        screen.set_slot(10, UiItemStack::new(3, 64));
        screen.hovered_slot = Some(9);
    }

    // The shipped default, straight through the boot path
    // `ClientSettings -> UiSettings -> apply_settings`.
    let default_client = ClientSettings::default();
    assert!(!default_client.builtin_inventory_sort);
    let mut mirrored = UiSettings::default();
    apply_client_settings_to_ui(&default_client, &mut mirrored);
    app.ui.settings = mirrored.clone();
    app.apply_settings(&mirrored);
    assert!(
        !app.inventory_sort.enabled,
        "the default configuration must not sort"
    );

    app.ui.title_status = None;
    let logged = app.debug_messages.len();
    app.dispatch_input(WindowInputEvent::SortInventory);
    assert_eq!(
        app.inventory_sort.sort_count, 0,
        "a disabled sort must not mutate the open container"
    );
    assert!(
        app.ui.title_status.is_none(),
        "a disabled sort must stay silent, got {:?}",
        app.ui.title_status
    );
    assert_eq!(
        app.debug_messages.len(),
        logged,
        "a disabled sort must not log a status line"
    );

    // Opting in restores both halves: the live server-authoritative
    // message with the container open...
    let opted_in = ClientSettings {
        builtin_inventory_sort: true,
        ..ClientSettings::default()
    };
    let mut mirrored = UiSettings::default();
    apply_client_settings_to_ui(&opted_in, &mut mirrored);
    app.ui.settings = mirrored.clone();
    app.apply_settings(&mirrored);
    assert!(app.inventory_sort.enabled, "the opt-in arms the sort key");

    app.ui.title_status = None;
    app.dispatch_input(WindowInputEvent::SortInventory);
    assert_eq!(
        app.inventory_sort.sort_count, 0,
        "a live server inventory stays authoritative"
    );
    assert!(
        app.ui
            .title_status
            .as_deref()
            .is_some_and(|line| line.contains("server inventory is authoritative")),
        "the opted-in live path explains why it refused, got {:?}",
        app.ui.title_status
    );

    // ...and local sorting once no session owns the inventory.
    app.live = None;
    app.ui.title_status = None;
    app.dispatch_input(WindowInputEvent::SortInventory);
    assert_eq!(
        app.inventory_sort.sort_count, 1,
        "the opt-in still sorts a local container"
    );
}

/// The window's typed `[keys]` read is the same mapping
/// [`ClientSettings::action_binding`] owns: every action older than the
/// generic model resolves to its own slot, and every newer action stays on
/// `extra_keybinds`.
#[test]
pub(in crate::window) fn every_legacy_keys_slot_agrees_with_the_model() {
    let settings = ClientSettings::default();
    let legacy = VanillaAction::all()
        .filter(|action| action.legacy_field().is_some())
        .count();
    assert_eq!(legacy, 17, "the `[keys]` struct owns seventeen slots");
    for action in VanillaAction::all() {
        match configured_key(&settings, action) {
            Some(binding) => assert_eq!(
                binding,
                settings.action_binding(action).as_str(),
                "{} must read its own `[keys]` slot",
                action.id()
            ),
            None => assert!(
                action.legacy_field().is_none(),
                "{} owns a `[keys]` slot the window cannot read",
                action.id()
            ),
        }
    }
}

/// Helmet-only equipment must stage `ARMOR_SLOT_HEAD` alone — a lone
/// helmet cannot paint phantom boots or chestplate shells — and a
/// chest-slot elytra must raise `elytra_equipped` for
/// `ElytraLayer.render`'s gate.
#[test]
pub(in crate::window) fn rig_pose_carries_exact_armor_slots_and_elytra() {
    use megu_client::protocol::{
        encode_item_stack_components, ClientPlayEvent, ItemComponentPatch, ItemStackComponents,
        PlayEvent,
    };
    let mut live = LiveSession::offline_with_null_audio();
    window_test_add_entity(&mut live, 61, 128, [0.0, 64.0, 0.0]);
    let item = |name: &str| {
        megu_proto::table::ProtocolTable::v767_builtin()
            .registry_id("minecraft:item", name)
            .unwrap() as i32
    };
    let stack = |item_name: &str| ItemStackComponents {
        count: 1,
        item_id: item(item_name),
        added: vec![ItemComponentPatch {
            type_id: 18,
            data: vec![1],
        }],
        removed: Vec::new(),
    };
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetEquipment {
        eid: 61,
        entries: vec![megu_client::protocol::EquipmentEntry {
            slot: EQUIPMENT_SLOT_HEAD,
            item_wire: encode_item_stack_components(&stack("minecraft:iron_helmet")).unwrap(),
        }],
    }))
    .unwrap();
    let tracked = live.world.entities.get(&61);
    let pose = entity_rig_pose(&live, 61, tracked);
    assert_eq!(
        pose.armor_slots,
        megu_client_mesh::entity_rig::ARMOR_SLOT_HEAD
    );
    assert!(!pose.elytra_equipped);

    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetEquipment {
        eid: 61,
        entries: vec![megu_client::protocol::EquipmentEntry {
            slot: EQUIPMENT_SLOT_CHEST,
            item_wire: encode_item_stack_components(&stack("minecraft:elytra")).unwrap(),
        }],
    }))
    .unwrap();
    let tracked = live.world.entities.get(&61);
    let pose = entity_rig_pose(&live, 61, tracked);
    // The elytra equips the chest slot but is not a wearable armor
    // piece, so the armor mask stays head-only while `elytra_equipped`
    // opens `ElytraLayer.render`.
    assert_eq!(
        pose.armor_slots,
        megu_client_mesh::entity_rig::ARMOR_SLOT_HEAD
    );
    assert!(pose.elytra_equipped, "chest-slot elytra opens ElytraLayer");
}

#[test]
pub(in crate::window) fn megu_default_links_wire_into_gpu_app_via_about_screen() {
    // `UiState::default()` stays empty so `client-ui` default-URL tests stay intact.
    let bare = UiState::default();
    assert!(bare.website_url.is_empty());
    assert!(bare.support_url.is_empty());
    assert!(bare.contribute_url.is_empty());
    assert!(bare.report_url.is_empty());

    let mut app = GpuApp::new(GpuCliConfig::default());
    assert_eq!(app.ui.website_url, "https://megu.megumin.tech/");
    assert_eq!(app.ui.support_url, "https://megu.megumin.tech/#support");
    assert_eq!(
        app.ui.contribute_url,
        "https://github.com/nekomario28/megu-mc"
    );
    assert_eq!(app.ui.report_url, "https://megu.megumin.tech/#report");
    assert_eq!(app.ui.screen, Screen::Title);
    // Vanilla-faithful QoL defaults keep the support-link row off.
    assert!(!app.ui.settings.qol.show_support_links);

    // Vanilla-faithful title: no link row ever reaches Title, with the
    // support-links toggle on or off — every link lives on About Megu.
    for support in [true, false] {
        app.ui.settings.qol.show_support_links = support;
        let _ = app.ui.render(1280, 720);
        for id in [
            megu_ui::state::WidgetId::WebsiteLink,
            megu_ui::state::WidgetId::SupportLink,
            megu_ui::state::WidgetId::ContributeLink,
            megu_ui::state::WidgetId::ReportLink,
        ] {
            assert!(
                !app.ui.hit_regions.iter().any(|h| h.id == id),
                "{id:?} must never render on Title (show_support_links={support})"
            );
        }
    }

    // The `?` chip navigates to About Megu where all 4 links open Megu URLs.
    let _ = app.ui.render(1280, 720);
    let about = app
        .ui
        .hit_regions
        .iter()
        .find(|h| h.id == megu_ui::state::WidgetId::TitleAbout)
        .cloned()
        .expect("expected TitleAbout chip on Title");
    let acts = app.ui.handle_input(megu_ui::state::UiInputEvent::Click {
        x: about.rect.x + 2,
        y: about.rect.y + 2,
    });
    assert_eq!(
        acts,
        vec![UiAction::OpenScreen(megu_ui::state::Screen::AboutMegu)]
    );
    assert_eq!(app.ui.screen, megu_ui::state::Screen::AboutMegu);

    let _ = app.ui.render(1280, 720);
    for (id, expected) in [
        (
            megu_ui::state::WidgetId::WebsiteLink,
            "https://megu.megumin.tech/",
        ),
        (
            megu_ui::state::WidgetId::SupportLink,
            "https://megu.megumin.tech/#support",
        ),
        (
            megu_ui::state::WidgetId::ContributeLink,
            "https://github.com/nekomario28/megu-mc",
        ),
        (
            megu_ui::state::WidgetId::ReportLink,
            "https://megu.megumin.tech/#report",
        ),
    ] {
        let hit = app
            .ui
            .hit_regions
            .iter()
            .find(|h| h.id == id)
            .cloned()
            .expect("expected link hit region on About Megu");
        let acts = app.ui.handle_input(megu_ui::state::UiInputEvent::Click {
            x: hit.rect.x + 2,
            y: hit.rect.y + 2,
        });
        assert_eq!(acts, vec![UiAction::OpenUrl(expected.to_owned())]);
    }
}

#[test]
pub(in crate::window) fn singleplayer_screen_populates_worlds_from_game_dir() {
    let dir = std::env::temp_dir().join(format!("megu-gpu-sp-worlds-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("saves").join("Test World")).unwrap();

    let mut app = GpuApp::new(GpuCliConfig {
        game_dir: Some(dir.clone()),
        ..GpuCliConfig::default()
    });
    assert_eq!(app.ui.singleplayer.worlds, vec!["Test World".to_string()]);

    app.dispatch_ui_action(&UiAction::OpenScreen(Screen::Singleplayer));
    assert_eq!(app.ui.screen, Screen::Singleplayer);
    assert_eq!(app.ui.singleplayer.worlds, vec!["Test World".to_string()]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `Title Screen` on the death leaf drops the live session — the
/// `LeaveWorld` action's whole job.
#[test]
pub(in crate::window) fn death_screen_title_button_leaves_world() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    let mut live = LiveSession::offline_with_null_audio();
    live.status = SessionStatus::Playing;
    app.attach_live(live);
    app.ui
        .show_death(megu_ui::death_screen::DeathScreenState::default());

    // The real click path: the widget emits `LeaveWorld` while the
    // state machine navigates to Title; dispatch drops the session.
    app.ui.render(1280, 720);
    let region = app
        .ui
        .hit_regions
        .iter()
        .find(|r| r.id == megu_ui::state::WidgetId::DeathTitleScreen)
        .copied()
        .expect("title button region");
    let actions = app.ui.handle_input(UiInputEvent::Click {
        x: region.rect.x + 2,
        y: region.rect.y + 2,
    });
    assert_eq!(actions, vec![UiAction::LeaveWorld]);
    for action in &actions {
        app.dispatch_ui_action(action);
    }
    assert!(app.live.is_none(), "LeaveWorld must drop the session");
    assert_eq!(app.ui.screen, Screen::Title);
}

/// End-to-end recipe-book wiring: the clientbound `recipe` state, the loaded
/// recipe data and the player-inventory mirror meet on the open container
/// screen as one book snapshot, the ghost recipe reaches that same screen,
/// and the open book docks its panel against the shifted container panel.
#[test]
pub(in crate::window) fn recipe_book_snapshot_wires_wire_state_and_recipe_data_onto_the_screen() {
    use megu_client::protocol::{
        ClientPlayEvent, PlayEvent, WireRecipeBookSettings, WireRecipeBookUpdate,
    };
    use megu_ui::recipe_browser::{ItemStack, RecipeIngredient};

    let mut app = GpuApp::new(GpuCliConfig::default());
    let (_tx, incoming) = std::sync::mpsc::sync_channel(8);
    let (outgoing, _rx) = std::sync::mpsc::sync_channel(8);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.status = SessionStatus::Playing;

    // One loaded crafting recipe, one unlocked id, one ingredient on hand.
    let mut recipe = Recipe::new("megu:test_planks", RecipeCategory::CraftingShaped);
    recipe
        .inputs
        .push(RecipeIngredient::item("megu:test_log", 1));
    recipe.outputs.push(ItemStack {
        item: "megu:test_planks".to_owned(),
        count: 4,
    });
    recipe.grid = Some(vec![
        Some(0),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
    ]);
    app.ui.recipe_browser.index.recipes.push(recipe);
    app.ui
        .recipe_browser
        .index
        .items
        .push(ItemEntry::new("megu:test_planks", "Test Planks"));
    app.ui
        .recipe_browser
        .inventory
        .insert("megu:test_log".to_owned(), 2);

    let mut settings = Vec::new();
    for book in 0..4 {
        settings.push(WireRecipeBookSettings {
            open: book == 0,
            filtering: false,
        });
    }
    live.apply_event(ClientPlayEvent::Play(PlayEvent::RecipeBookUpdate(Box::new(
        WireRecipeBookUpdate {
            state: 0,
            settings,
            recipes: vec!["megu:test_planks".to_owned()],
            highlights: vec!["megu:test_planks".to_owned()],
        },
    ))))
    .expect("recipe update");
    app.attach_live(live);
    app.ui.screen = Screen::InGameHud;
    app.live
        .as_mut()
        .unwrap()
        .apply_event(ClientPlayEvent::Play(PlayEvent::OpenScreen {
            window_id: 2,
            menu_type: 12,
            title_nbt: Vec::new(),
        }))
        .unwrap();
    app.sync_container_screen();
    app.sync_recipe_book_screen();

    let screen = app.container_screen.as_ref().expect("crafting screen");
    let book = screen.recipe_book().expect("book synced from the wire");
    assert_eq!(book.kind, RecipeBookKind::Crafting);
    assert!(book.open, "the wire settings open the crafting book");
    assert_eq!(
        book.entries.len(),
        1,
        "the unlocked id resolves to the one loaded recipe"
    );
    assert_eq!(book.entries[0].id, "megu:test_planks");
    assert_eq!(book.entries[0].output, "megu:test_planks");
    assert_eq!(book.entries[0].output_count, 4);
    assert!(book.entries[0].craftable, "the inventory holds the log");
    assert!(book.highlighted.contains("megu:test_planks"));

    app.live
        .as_mut()
        .unwrap()
        .apply_event(ClientPlayEvent::Play(PlayEvent::PlaceGhostRecipe {
            window_id: 2,
            recipe: "megu:test_planks".to_owned(),
        }))
        .unwrap();
    app.sync_recipe_book_screen();
    let screen = app.container_screen.as_ref().expect("crafting screen");
    assert_eq!(screen.ghost_recipe.as_deref(), Some("megu:test_planks"));
    assert_eq!(
        screen.ghost_recipe_cells().get(&1).map(String::as_str),
        Some("megu:test_log"),
        "the ghost ingredient lands in the first grid cell"
    );

    // An open book shifts the container panel right and docks flush left.
    let panel = screen.panel_rect(640.0, 360.0);
    let book_panel = screen
        .recipe_book_panel_rect(640.0, 360.0)
        .expect("open book");
    assert_eq!(book_panel.x + book_panel.w as i32 + 1, panel.x);
    assert_eq!(book_panel.y, panel.y);

    // Closing the window drops the ghost and the screen.
    app.live
        .as_mut()
        .unwrap()
        .apply_event(ClientPlayEvent::Play(PlayEvent::ContainerClose {
            window_id: 2,
        }))
        .unwrap();
    app.sync_container_screen();
    assert!(app.container_screen.is_none());
    assert_eq!(app.live.as_ref().unwrap().ghost_recipe, None);
}

/// `container_set_data` properties recorded on `live.open_screen`
/// reach the rendered `ContainerScreenState.properties` every frame —
/// they carry no `state_id`, so the mirror must not wait for a bump.
#[test]
pub(in crate::window) fn sync_container_screen_mirrors_live_properties() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    let (_tx, incoming) = std::sync::mpsc::sync_channel(8);
    let (outgoing, _rx) = std::sync::mpsc::sync_channel(8);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.status = SessionStatus::Playing;
    app.attach_live(live);
    app.ui.screen = Screen::InGameHud;

    // Furnace (menu 14) opens, then container_set_data lands without
    // a state_id bump.
    use megu_client::protocol::{ClientPlayEvent, PlayEvent};
    app.live
        .as_mut()
        .unwrap()
        .apply_event(ClientPlayEvent::Play(PlayEvent::OpenScreen {
            window_id: 1,
            menu_type: 14,
            title_nbt: megu_proto::item_components::plain_text_component("Server Furnace")
                .expect("plain text component"),
        }))
        .unwrap();
    app.sync_container_screen();
    assert!(app.container_screen.is_some());
    assert_eq!(
        app.container_screen.as_ref().unwrap().title,
        "Server Furnace"
    );
    assert!(app.container_screen.as_ref().unwrap().properties.is_empty());

    app.live
        .as_mut()
        .unwrap()
        .apply_event(ClientPlayEvent::Play(PlayEvent::ContainerSetData {
            window_id: 1,
            property: 2, // furnace cook progress
            value: 42,
        }))
        .unwrap();
    app.sync_container_screen();
    assert_eq!(app.container_screen.as_ref().unwrap().property(2), 42);
}

/// Opening `Screen::Friends` mints `megu-identity.key` +
/// `megu-friends.toml` under `<gameDir>` and mirrors them into
/// `ui.friends` — the row set is exactly what the store holds.
#[test]
pub(in crate::window) fn friends_screen_loads_identity_and_store_into_ui() {
    let dir =
        std::env::temp_dir().join(format!("megu-gpu-friends-load-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut app = GpuApp::new(GpuCliConfig {
        game_dir: Some(dir.clone()),
        ..GpuCliConfig::default()
    });
    // A plain boot does not mint identity files (screen entry owns that).
    assert!(!dir.join("megu-identity.key").exists());

    app.dispatch_ui_action(&UiAction::OpenScreen(Screen::Friends));
    assert_eq!(app.ui.screen, Screen::Friends);
    assert!(dir.join("megu-identity.key").exists());
    assert!(app.ui.friends.my_friend_id.starts_with("megu-id:"));
    // The persisted identity and the displayed id agree.
    let store = FriendsStore::load(&dir).unwrap();
    let identity = load_or_create_identity(&dir).unwrap();
    assert_eq!(
        app.ui.friends.my_friend_id,
        FriendsStore::my_friend_id(&identity)
    );
    assert!(store.friends.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// `HumanoidArmorLayer` (`gol`) re-renders its **own** slot-filtered model
/// per worn piece: `getArmorModel(HEAD|CHEST|FEET)` is the layer-1 outer
/// model and `getArmorModel(LEGS)` the layer-2 leggings model, and the
/// sheet a piece paints follows that same split. So a lit `ArmorLayer1` row
/// may only ever cover the head/chest/feet shells and an `ArmorLayer2` row
/// only the leggings shells.
///
/// Red-on-old: both rows used the whole rig, so one armor sheet painted the
/// player's skin, every unworn slot and the other layer's parts.
#[test]
pub(in crate::window) fn lit_armor_overlays_paint_only_their_own_slot_shells() {
    use crate::entity_appearance::{EntityOverlayKind, EntityVisualLayers};
    use megu_client_mesh::entity_rig::{
        ARMOR_SLOT_ALL, ARMOR_SLOT_CHEST, ARMOR_SLOT_FEET, ARMOR_SLOT_HEAD, ARMOR_SLOT_LEGS,
    };

    let player = classify_entity_rig_or_fallback(128, None);
    assert!(
        player.is_player,
        "the player rig is the humanoid owner here"
    );

    /// An armor-layer fact shaped the way the appearance atlas emits one.
    fn armor_overlay(
        kind: crate::entity_appearance::EntityOverlayKind,
    ) -> crate::entity_appearance::EntityOverlayLayer {
        crate::entity_appearance::EntityOverlayLayer {
            uv: [0.10, 0.10, 0.20, 0.20],
            tint: [1.0; 3],
            emissive: false,
            inflated: 0.018,
            kind,
        }
    }

    /// One staged overlay row's facts: quad count, the armor slot masks it
    /// covers, and which mesh `lit_overlay_mesh` chose.
    type StagedRowFact = (usize, Vec<u8>, &'static str);
    /// `stage_armor_rows`'s result: rig quads, one fact per staged row, and
    /// the `[worn, outer, leggings]` shell quads.
    type StagedArmorRows = (usize, Vec<StagedRowFact>, [usize; 3]);

    /// Stage one player rig wearing `armor_slots` with `layers` resolved,
    /// through the production seam: the model row plus one row per lit
    /// overlay, each carrying `lit_overlay_mesh`'s choice. Only data escapes
    /// — the rows themselves borrow the cached mesh.
    fn stage_armor_rows(
        player: EntityRigSpec,
        armor_slots: u8,
        layers: &crate::entity_appearance::EntityVisualLayers,
    ) -> StagedArmorRows {
        let mesh = build_entity_rig_mesh_with_pose(
            player,
            EntityRigPose {
                armor_visible: true,
                armor_slots,
                ..EntityRigPose::default()
            },
        );
        let rig_quads = mesh.quads.len();
        let armor_shells = crate::entity_overlay_pass::EntityArmorShells::from_rig(&mesh);
        let shells = [
            armor_shells.worn.quads.len(),
            armor_shells.outer.quads.len(),
            armor_shells.leggings.quads.len(),
        ];
        let cached = CachedEntityMesh {
            key: 0,
            mesh,
            armor_shells,
            translucent_shell: ExtrudedMesh::new(),
            extra_overlays: Vec::new(),
        };
        let fact = |mesh: &ExtrudedMesh| {
            let which = if std::ptr::eq(mesh, &cached.mesh) {
                "rig"
            } else if std::ptr::eq(mesh, &cached.armor_shells.outer) {
                "outer"
            } else if std::ptr::eq(mesh, &cached.armor_shells.leggings) {
                "leggings"
            } else {
                "worn"
            };
            (
                mesh.quads.len(),
                mesh.quads
                    .iter()
                    .filter_map(|quad| {
                        megu_client_mesh::entity_rig::armor_shell_slot(quad.tint_index)
                    })
                    .collect::<Vec<u8>>(),
                which,
            )
        };
        // The production shape: the model row, then one row per lit overlay.
        let mut staged = vec![fact(&cached.mesh)];
        for overlay in crate::entity_overlay_pass::lit_overlays(layers) {
            staged.push(fact(lit_overlay_mesh(&cached, overlay)));
        }
        (rig_quads, staged, shells)
    }

    // A player wearing only a helmet: the layer-1 sheet paints the head
    // shell and nothing else.
    let helmet = EntityVisualLayers {
        overlays: vec![armor_overlay(EntityOverlayKind::ArmorLayer1)],
        ..EntityVisualLayers::default()
    };
    let (_, rows, shells) = stage_armor_rows(player, ARMOR_SLOT_HEAD, &helmet);
    assert_eq!(rows.len(), 2, "one rig row, one lit armor row");
    assert_eq!(rows[0].2, "rig", "the model itself keeps the whole rig");
    assert_eq!(
        rows[1].2, "outer",
        "a layer-1 sheet paints the layer-1 model, never the whole rig"
    );
    assert!(
        rows[1].0 > 0 && rows[1].0 < rows[0].0,
        "the armor row is a strict subset of the player rig ({} of {})",
        rows[1].0,
        rows[0].0
    );
    assert!(
        rows[1].1.iter().all(|slot| *slot == ARMOR_SLOT_HEAD),
        "a helmet-only wearer's layer-1 row covers the head shell only, got {:?}",
        rows[1].1
    );
    assert_eq!(
        shells[2], 0,
        "no leggings, so no layer-2 shell geometry exists to smear"
    );

    // A player wearing only leggings: the layer-2 sheet paints the leg
    // shells and nothing else.
    let leggings = EntityVisualLayers {
        overlays: vec![armor_overlay(EntityOverlayKind::ArmorLayer2)],
        ..EntityVisualLayers::default()
    };
    let (_, rows, shells) = stage_armor_rows(player, ARMOR_SLOT_LEGS, &leggings);
    assert_eq!(rows[1].2, "leggings");
    assert!(rows[1].0 > 0 && rows[1].0 < rows[0].0);
    assert!(
        rows[1].1.iter().all(|slot| *slot == ARMOR_SLOT_LEGS),
        "a leggings-only wearer's layer-2 row covers the leg shells only, got {:?}",
        rows[1].1
    );
    assert_eq!(shells[1], 0, "no layer-1 shell without head/chest/feet");

    // The whole kit: one row per sheet, each on its own model, and the
    // glint's worn-shell selection stays the union of the two.
    let kit = EntityVisualLayers {
        overlays: vec![
            armor_overlay(EntityOverlayKind::ArmorLayer1),
            armor_overlay(EntityOverlayKind::ArmorLayer2),
        ],
        armor_glint: true,
        ..EntityVisualLayers::default()
    };
    let (_, rows, shells) = stage_armor_rows(player, ARMOR_SLOT_ALL, &kit);
    assert_eq!(rows.len(), 3, "the rig plus one row per armor sheet");
    assert_eq!(rows[1].2, "outer");
    assert_eq!(rows[2].2, "leggings");
    for slot in [ARMOR_SLOT_HEAD, ARMOR_SLOT_CHEST, ARMOR_SLOT_FEET] {
        assert!(
            rows[1].1.contains(&slot),
            "the layer-1 row covers the {slot} shell, got {:?}",
            rows[1].1
        );
    }
    assert!(
        rows[1]
            .1
            .iter()
            .all(|slot| [ARMOR_SLOT_HEAD, ARMOR_SLOT_CHEST, ARMOR_SLOT_FEET].contains(slot)),
        "the layer-1 row never picks up leggings geometry, got {:?}",
        rows[1].1
    );
    assert!(rows[2].1.iter().all(|slot| *slot == ARMOR_SLOT_LEGS));
    assert_eq!(
        shells[0],
        shells[1] + shells[2],
        "the glint's worn selection is exactly the two sheets' shells"
    );

    // A whole-model layer (sheep wool, collars, villager sheets, the cape)
    // still re-renders the rig — the armor split must not touch it.
    let wool = EntityVisualLayers {
        overlays: vec![armor_overlay(EntityOverlayKind::SheepWool)],
        ..EntityVisualLayers::default()
    };
    let (rig_quads, rows, shells) = stage_armor_rows(player, ARMOR_SLOT_ALL, &wool);
    assert!(shells[0] > 0, "the rig does carry worn shells here");
    assert_eq!(rows[1].2, "rig", "a whole-model layer keeps the rig");
    assert_eq!(rows[1].0, rig_quads);
}

/// `HumanoidArmorLayer.renderTrim` paints one slot model per trimmed piece,
/// and its shells stand proud of the armor plate — so they must reach the
/// **lit trim rows** on their own slot's model and never the base entity
/// row, which binds the wearer's skin.
///
/// Red-on-old: the base row drew the whole rig, trim shells included, so a
/// trimmed wearer showed a skin-coloured shell in front of the armor.
#[test]
pub(in crate::window) fn a_trimmed_rig_paints_its_trim_shells_on_the_per_slot_lit_rows() {
    use crate::entity_appearance::{EntityOverlayKind, EntityOverlayLayer, EntityVisualLayers};
    use megu_client_mesh::entity_rig::{armor_trim_slot, ARMOR_SLOT_HEAD, ARMOR_SLOT_LEGS};

    let player = classify_entity_rig_or_fallback(128, None);
    assert!(
        player.is_player,
        "the player rig is the humanoid owner here"
    );
    let mesh = build_entity_rig_mesh_with_pose(
        player,
        EntityRigPose {
            armor_visible: true,
            armor_slots: ARMOR_SLOT_HEAD | ARMOR_SLOT_LEGS,
            armor_trim_slots: ARMOR_SLOT_HEAD | ARMOR_SLOT_LEGS,
            ..EntityRigPose::default()
        },
    );
    let armor_shells = crate::entity_overlay_pass::EntityArmorShells::from_rig(&mesh);
    let body = crate::entity_overlay_pass::without_armor_trim_shells(mesh);
    let cached = CachedEntityMesh {
        key: 0,
        mesh: body,
        armor_shells,
        translucent_shell: ExtrudedMesh::new(),
        extra_overlays: Vec::new(),
    };

    // The base row the entity stream draws carries no trim shell.
    assert!(
        !cached.mesh.quads.is_empty(),
        "the body still carries the humanoid model"
    );
    assert!(
        cached
            .mesh
            .quads
            .iter()
            .all(|quad| armor_trim_slot(quad.tint_index).is_none()),
        "the wearer's skin must never paint a renderTrim shell"
    );

    let trim_layer = |kind| EntityOverlayLayer {
        uv: [0.4, 0.4, 0.6, 0.6],
        tint: [1.0; 3],
        emissive: false,
        inflated: 0.0,
        kind,
    };
    let layers = EntityVisualLayers {
        overlays: vec![
            trim_layer(EntityOverlayKind::ArmorTrimHead),
            trim_layer(EntityOverlayKind::ArmorTrimLegs),
        ],
        ..EntityVisualLayers::default()
    };
    let rows: Vec<&ExtrudedMesh> = crate::entity_overlay_pass::lit_overlays(&layers)
        .map(|overlay| lit_overlay_mesh(&cached, overlay))
        .collect();
    assert_eq!(rows.len(), 2, "one lit row per trimmed piece");
    assert!(
        std::ptr::eq(rows[0], &cached.armor_shells.trim[0]),
        "the helmet trim paints the head shells"
    );
    assert!(
        std::ptr::eq(rows[1], &cached.armor_shells.trim[2]),
        "the leggings trim paints the layer-2 leg shells"
    );
    for (row, slot) in [(rows[0], ARMOR_SLOT_HEAD), (rows[1], ARMOR_SLOT_LEGS)] {
        assert!(!row.quads.is_empty(), "{slot} trim geometry");
        assert!(
            row.quads
                .iter()
                .all(|quad| armor_trim_slot(quad.tint_index) == Some(slot)),
            "{slot} trim row carries only its own slot's quads"
        );
    }
    // No chest trim was worn, so no chest shells exist to smear one onto.
    assert!(cached.armor_shells.trim[1].quads.is_empty());
    assert!(cached.armor_shells.trim[3].quads.is_empty());
}

/// Container clicks forward the authoritative component patch instead of
/// an empty added/removed pair, so enchantments and durability survive.
#[test]
pub(in crate::window) fn container_clicks_preserve_authoritative_components() {
    use megu_client::protocol::decode_item_stack_components;

    let mut live = LiveSession::offline_with_null_audio();
    live.player_inventory.insert(
        36,
        ItemStackComponents {
            count: 4,
            item_id: 840,
            added: vec![megu_client::protocol::ItemComponentPatch {
                // `max_damage` (type 2) as a protocol varint.
                type_id: 2,
                data: vec![0x99, 0x0c],
            }],
            removed: vec![12],
        },
    );

    let wire = GpuApp::encode_clicked_stack(&live, 0, 36, 840, 3);
    let (decoded, consumed) = decode_item_stack_components(&wire).expect("decodable slot");
    assert_eq!(consumed, wire.len());
    assert_eq!(decoded.item_id, 840);
    assert_eq!(decoded.count, 3, "the UI's predicted count wins");
    assert_eq!(decoded.added.len(), 1, "component patches are preserved");
    assert_eq!(decoded.added[0].type_id, 2);
    assert_eq!(decoded.removed, vec![12]);

    // Unknown slot / mismatched item fall back to the bare stack.
    let plain = GpuApp::encode_clicked_stack(&live, 0, 37, 1, 5);
    assert_eq!(plain, encode_slot_stack(1, 5));
    assert_eq!(
        GpuApp::encode_clicked_stack(&live, 0, 36, 1, 0),
        encode_slot_stack(0, 0)
    );
}

#[test]
pub(in crate::window) fn builtin_title_text_filter_strips_wordmark_and_edition() {
    let text_cmd = |scale: u32, text: &str| UiCommand::Text {
        x: 0,
        y: 0,
        scale,
        color: UiColor::rgb(255, 255, 255),
        text: text.to_owned(),
        shadow: true,
    };
    for scale in 1..=4 {
        assert!(is_builtin_title_text(&text_cmd(3 * scale, "MINECRAFT")));
        for label in [
            "MINECRAFT",
            "MEGU EDITION",
            "clean-room native client",
            "クリーンルーム ネイティブクライアント",
        ] {
            assert!(is_builtin_title_text(&text_cmd(scale, label)));
        }
        assert!(!is_builtin_title_text(&text_cmd(scale, "Options...")));
    }
}

#[test]
pub(in crate::window) fn offhand_viewmodel_substitutes_slot45_item_and_block_class() {
    let vm = offhand_first_person_viewmodel(
        &main_vm(),
        Some("minecraft:torch".to_owned()),
        LiveSession::MAIN_HAND,
        LiveSession::MAIN_HAND,
    );
    assert!(vm.visible);
    assert_eq!(vm.held_item_name.as_deref(), Some("minecraft:torch"));
    assert!(vm.is_block, "torch is a blocky held item");
    assert_eq!(vm.swing_progress, 0.0, "main-hand swing stays home");
    assert_eq!(vm.use_ticks, 0.0);
    assert_eq!(vm.use_duration_ticks, 0.0);
    assert_eq!(vm.using_kind, FirstPersonUseKind::None);
    // Shared timing/bob/equip fields carry over from the main snapshot.
    assert_eq!(vm.walk_bob_x, 0.1);
    assert_eq!(vm.walk_bob_y, -0.05);
    assert_eq!(vm.equip_progress, 0.75);
}

#[test]
pub(in crate::window) fn all_25_vanilla_menus_resolve_directly_via_menu_schema() {
    for menu_id in 0..=24u32 {
        let schema = menu_schema(menu_id);
        assert!(schema.is_some(), "vanilla menu_id {menu_id} must resolve via menu_schema");
        if let Some(s) = schema {
            assert_eq!(s.menu_id, menu_id);
        }
    }
    assert!(menu_schema(99).is_none());
    assert!(menu_schema_or_generic(99, Some(27)).is_some());
}

/// A shift-click on a catalog cell moves a whole stack into the player's own
/// inventory, and the window turns that into one `0x32` packet.
#[test]
pub(in crate::window) fn catalog_shift_click_emits_a_creative_slot_packet() {
    let (mut app, rx) = creative_app();
    let mut state = app.creative_inventory.take().expect("screen open");
    state.set_viewport(640, 360);
    let rect = state
        .catalog_slot_rect(0, 640, 360)
        .expect("first catalog cell is on the page");
    let actions = state.handle_mouse_click(
        (rect.x + 8, rect.y + 8),
        CreativeMouseButton::Left,
        true,
        false,
    );
    assert_eq!(actions.len(), 1, "{actions:?}");
    let (slot, placed) = match &actions[0] {
        CreativeMouseAction::SetSlot { slot, item } => (
            *slot,
            item.clone().expect("the placed stack is not empty"),
        ),
        other => panic!("a shift-click places a stack: {other:?}"),
    };
    assert!((5..=45).contains(&slot));
    app.creative_inventory = Some(state);
    app.dispatch_creative_mouse_actions(actions);
    match rx.try_recv() {
        Ok(crate::live_session::WorkerCommand::CreativeModeSlot {
            slot: sent,
            item_id,
            count,
        }) => {
            assert_eq!(sent, slot);
            assert_eq!(item_id, placed.item_id);
            assert_eq!(count, placed.count);
        }
        _ => panic!("expected a creative slot packet"),
    }
}

/// `Close` takes the screen down through the one path that re-grabs the
/// pointer, and an already-closed screen is a no-op.
#[test]
pub(in crate::window) fn close_action_closes_the_screen_once() {
    let (mut app, _rx) = creative_app();
    app.dispatch_creative_mouse_actions(vec![CreativeMouseAction::Close]);
    assert!(app.creative_inventory.is_none());
    assert!(!app.close_creative_inventory());
}

/// The survival tab's paper-doll seam publishes the well the model paints and
/// the cursor-tracked angles it must be drawn with; a content tab has none.
#[test]
pub(in crate::window) fn paper_doll_seam_follows_the_survival_tab() {
    let (mut app, _rx) = creative_app();
    let mut state = app.creative_inventory.take().expect("screen open");
    state.set_viewport(640, 360);
    state.set_cursor(Some((320, 180)));
    state.select_tab(CreativeTab::SurvivalInventory);
    let expected_rect = state.player_preview_rect(640, 360);
    state.select_tab(CreativeTab::BuildingBlocks);
    app.creative_inventory = Some(state);
    assert_eq!(app.creative_paper_doll(), None, "no well on a content tab");

    let mut state = app.creative_inventory.take().expect("screen open");
    state.select_tab(CreativeTab::SurvivalInventory);
    app.creative_inventory = Some(state);
    let (rect, view) = app.creative_paper_doll().expect("survival tab has a well");
    assert_eq!(rect, expected_rect);
    assert_eq!(view, app.creative_inventory.as_ref().unwrap().paper_doll_view());
}

/// The unified seam answers for the survival inventory (`menu_id == 0`)
/// *and* the creative survival tab, and for nothing else: a chest is a
/// container screen without a preview, and no screen at all is the HUD.
#[test]
pub(in crate::window) fn active_paper_doll_covers_both_inventory_screens_only() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    let space = GuiSpace::from_physical(1280.0, 720.0, 2).expect("GUI space");
    assert_eq!(
        app.active_inventory_paper_doll(space),
        None,
        "the HUD carries no preview well"
    );

    app.container_screen = Some(ContainerScreenState::new(
        &PLAYER_INVENTORY_SCHEMA,
        0,
        0,
        "Crafting".to_owned(),
    ));
    let (rect, view) = app
        .active_inventory_paper_doll(space)
        .expect("the E-key inventory has a preview well");
    let screen = app.container_screen.as_ref().expect("screen open");
    assert_eq!(
        rect,
        screen
            .inventory_paper_doll_rect_device(space)
            .expect("inventory well exists")
    );
    assert_eq!(
        view,
        screen
            .inventory_paper_doll_view(space.logical_w(), space.logical_h())
            .expect("inventory view exists")
    );

    app.container_screen = Some(ContainerScreenState::new(
        menu_schema(2).expect("generic_9x3 is menu id 2"),
        0,
        0,
        "Chest".to_owned(),
    ));
    assert_eq!(
        app.active_inventory_paper_doll(space),
        None,
        "a chest has no player preview"
    );

    let (mut app, _rx) = creative_app();
    let mut state = app.creative_inventory.take().expect("screen open");
    state.set_viewport(640, 360);
    state.set_cursor(Some((320, 180)));
    state.select_tab(CreativeTab::BuildingBlocks);
    app.creative_inventory = Some(state);
    assert_eq!(
        app.active_inventory_paper_doll(space),
        None,
        "a creative content tab has no preview"
    );

    let mut state = app.creative_inventory.take().expect("screen open");
    state.select_tab(CreativeTab::SurvivalInventory);
    let expected = state.player_preview_rect(640, 360);
    app.creative_inventory = Some(state);
    let (rect, view) = app
        .active_inventory_paper_doll(space)
        .expect("the creative survival tab has a preview well");
    let device = space.to_device_rect(expected);
    assert_eq!(
        rect,
        [
            device.x as f32,
            device.y as f32,
            device.w as f32,
            device.h as f32,
        ]
    );
    assert_eq!(view, app.creative_inventory.as_ref().unwrap().paper_doll_view());
}

/// Whatever the window size, the published well never produces an
/// out-of-bounds or zero-sized viewport/scissor once clamped.
#[test]
pub(in crate::window) fn the_published_paper_doll_viewport_stays_inside_the_surface() {
    use crate::renderer::clamp_paper_doll_viewport;
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.container_screen = Some(ContainerScreenState::new(
        &PLAYER_INVENTORY_SCHEMA,
        0,
        0,
        "Crafting".to_owned(),
    ));
    for (w, h, scale) in [(320u32, 240u32, 1u32), (320, 240, 3), (17, 13, 4), (1, 1, 1)] {
        let Some(space) = GuiSpace::from_physical(w as f32, h as f32, scale) else {
            continue;
        };
        let Some((rect, _)) = app.active_inventory_paper_doll(space) else {
            continue;
        };
        if let Some([x, y, cw, ch]) = clamp_paper_doll_viewport(rect, (w, h)) {
            assert!(cw > 0 && ch > 0, "{w}×{h} scale {scale}: {cw}×{ch}");
            assert!(
                x + cw <= w && y + ch <= h,
                "{w}×{h} scale {scale}: ({x}, {y}, {cw}, {ch}) escaped"
            );
        }
    }
}

/// The doll builder produces the player's rig inside the well and turns it
/// with the cursor: `renderEntityInInventoryFollowsMouse`'s body/head/pitch
/// offsets must move real vertices, and the clip matrix must keep the whole
/// rig inside NDC.
#[test]
pub(in crate::window) fn the_paper_doll_builds_the_player_rig_and_turns_with_the_cursor() {
    use crate::mat4_mul_vec4;
    let spec = megu_client_mesh::entity_rig::classify_entity_rig(PLAYER_ENTITY_TYPE_ID)
        .expect("the player rig is classified");
    let layers = EntityVisualLayers {
        base_uv: Some([0.0, 0.0, 0.5, 0.5]),
        ..EntityVisualLayers::default()
    };
    let rect = [100.0, 40.0, 49.0, 70.0];
    let idle = PlayerPaperDollView::from_rect_and_pointer(rect, None);
    let mut draw = InventoryPaperDollDraw::default();
    assert!(build_inventory_paper_doll_draw(
        rect,
        idle,
        spec,
        EntityRigPose::from(EntityPose::default()),
        &layers,
        &mut draw,
    ));
    assert!(!draw.vertices.is_empty(), "the rig emits geometry");
    assert_eq!(draw.indices.len() % 6, 0);
    assert_eq!(draw.viewport_px, rect);
    for vertex in &draw.vertices {
        assert!(vertex.position.iter().all(|value| value.is_finite()));
        assert!(
            vertex
                .uv
                .iter()
                .all(|value| value.is_finite() && (0.0..=1.0).contains(value)),
            "uv {:?} left its sheet window",
            vertex.uv
        );
        assert!(vertex.tint.iter().all(|value| value.is_finite()));
        let clip = mat4_mul_vec4(
            &draw.view_proj,
            [
                vertex.position[0],
                vertex.position[1],
                vertex.position[2],
                1.0,
            ],
        );
        let ndc = [clip[0] / clip[3], clip[1] / clip[3], clip[2] / clip[3]];
        assert!(
            ndc[0].abs() <= 1.0 && ndc[1].abs() <= 1.0 && (0.0..=1.0).contains(&ndc[2]),
            "vertex {:?} left NDC at {:?}",
            vertex.position,
            ndc
        );
    }

    // Cursor right of the well centre: `look_x` rises, so the body yaw and
    // the head yaw both move and every triangle follows.
    let cursor = Some((rect[0] + rect[2] + 120.0, rect[1] + rect[3] * 0.5));
    let turned = PlayerPaperDollView::from_rect_and_pointer(rect, cursor);
    assert!(
        turned.body_yaw_deg.abs() > 1.0 && turned.head_yaw_deg.abs() > 1.0,
        "a cursor offset produces yaw: {turned:?}"
    );
    let mut turned_draw = InventoryPaperDollDraw::default();
    assert!(build_inventory_paper_doll_draw(
        rect,
        turned,
        spec,
        EntityRigPose::from(EntityPose::default()),
        &layers,
        &mut turned_draw,
    ));
    assert!(
        draw.vertices
            .iter()
            .zip(&turned_draw.vertices)
            .any(|(idle, turned)| idle.position != turned.position),
        "the cursor must rotate the rig"
    );

    // Same body, different head yaw: only the head group moves, so the
    // relative `yRot - yBodyRot` term has to reach the rig.
    let mut look = idle;
    look.head_yaw_deg = 45.0;
    look.body_yaw_deg = 0.0;
    let mut head_draw = InventoryPaperDollDraw::default();
    assert!(build_inventory_paper_doll_draw(
        rect,
        look,
        spec,
        EntityRigPose::from(EntityPose::default()),
        &layers,
        &mut head_draw,
    ));
    assert!(
        draw.vertices
            .iter()
            .zip(&head_draw.vertices)
            .any(|(idle, head)| idle.position != head.position),
        "the head yaw must rotate the head"
    );
}

/// Every frame republishes the viewport, pointer, permission and inventory
/// the panel paints from — the screen never re-derives its own.
#[test]
pub(in crate::window) fn frame_sync_publishes_viewport_pointer_permission_and_slots() {        let (mut app, _rx) = creative_app();
    let space = GuiSpace::from_physical(1280.0, 720.0, 2).expect("GUI space");
    app.mouse_pos = (640, 360);
    if let Some(live) = app.live.as_mut() {
        live.permission_level = 2;
        live.player_inventory.insert(
            40,
            ItemStackComponents {
                count: 3,
                item_id: creative_item_id("minecraft:stone"),
                added: Vec::new(),
                removed: Vec::new(),
            },
        );
    }
    app.ui.settings.vanilla.operator_items_tab = true;
    app.sync_creative_screen(space);
    let state = app.creative_inventory.as_ref().expect("screen open");
    assert_eq!(state.viewport(), (640, 360));
    assert_eq!(state.cursor, Some((320, 180)));
    assert!(state.operator_access, "op level 2 + the options toggle");
    let hotbar = state.player_slot(40).expect("slot 40 mirrors the hotbar");
    assert_eq!(hotbar.count, 3);
    assert_eq!(hotbar.name, "minecraft:stone");

    // The permission and the option are both required.
    app.ui.settings.vanilla.operator_items_tab = false;
    app.sync_creative_screen(space);
    assert!(!app.creative_inventory.as_ref().unwrap().operator_access);
    app.ui.settings.vanilla.operator_items_tab = true;
    if let Some(live) = app.live.as_mut() {
        live.permission_level = 1;
    }
    app.sync_creative_screen(space);
    assert!(!app.creative_inventory.as_ref().unwrap().operator_access);
}

/// `StonecutterMenu.setupRecipeList` reaches the open stonecutter: the input
/// slot's item selects the matching recipes in the server's order, and an
/// emptied input slot clears them (a dead grid renders zero entries and
/// sends an index the server cannot resolve).
#[test]
pub(in crate::window) fn stonecutter_input_slot_populates_the_menu_in_server_order() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.ui.recipe_browser.index = stone_recipes();
    let schema = menu_schema(24).expect("stonecutter menu schema");
    let mut screen = ContainerScreenState::new(schema, 1, 1, "Stonecutter".to_owned());
    screen.set_slot(0, UiItemStack::new(workstation_item_id("minecraft:stone"), 1));
    app.container_screen = Some(screen);
    app.workstation_selector_signature = None;
    app.sync_workstation_selector_lists();

    let screen = app.container_screen.as_ref().expect("stonecutter stays open");
    assert_eq!(
        screen.stonecutter_recipes,
        vec![
            "minecraft:stone_brick_slab".to_owned(),
            "minecraft:stone_brick_stairs".to_owned(),
            "minecraft:stone_brick_wall".to_owned(),
            "minecraft:stone_bricks".to_owned(),
            "minecraft:stone_slab".to_owned(),
            "minecraft:stone_stairs".to_owned(),
        ],
        "button index n must address the server's n-th recipe"
    );

    // Emptying the input slot clears the list.
    if let Some(screen) = app.container_screen.as_mut() {
        screen.set_slot(0, UiItemStack::empty());
    }
    app.sync_workstation_selector_lists();
    assert!(app
        .container_screen
        .as_ref()
        .expect("stonecutter stays open")
        .stonecutter_recipes
        .is_empty());
}

// -----------------------------------------------------------------
// Wave 3B Pillar 1: one active gameplay screen
// -----------------------------------------------------------------

/// Vanilla `Minecraft.pauseGame` opens the pause menu only while
/// `this.screen == null`, and an open gameplay screen *is* that screen: focus
/// loss while the survival inventory is up must leave it alone instead of
/// stacking a pause menu behind it.
///
/// The headless fixture has no integrated server, so the singleplayer gate
/// suppresses the pause as well; what this pins is the invariant — focus loss
/// never reaches the pause transition, never touches `ui.screen`/`paused`/the
/// nav stack, and never steals ownership from the open container.
#[test]
pub(in crate::window) fn pause_for_lost_focus_does_not_stack_pause_behind_open_inventory() {
    let mut app = surface_app(ClientSettings::default());
    app.attach_live(LiveSession::offline_with_null_audio());
    app.ui.navigate(Screen::InGameHud);
    let nav_depth = app.ui.nav_stack.len();
    app.apply_window_input(WindowInputEvent::OpenInventory);
    assert!(app.own_inventory_open, "the survival inventory is up");
    assert_eq!(
        app.active_gameplay_screen(),
        ActiveGameplayScreen::Container
    );

    app.pause_for_lost_focus();

    assert_eq!(app.ui.screen, Screen::InGameHud, "no pause screen opened");
    assert!(!app.paused, "focus loss must not pause behind a modal");
    assert_eq!(
        app.ui.nav_stack.len(),
        nav_depth,
        "no pause screen was pushed onto the back stack"
    );
    assert!(app.own_inventory_open, "the inventory keeps the frame");
    assert_eq!(
        app.active_gameplay_screen(),
        ActiveGameplayScreen::Container
    );
}

/// `key.inventory` toggles its own surface: `E` opens the survival inventory
/// and the next `E` closes it, leaving exactly one screen — the HUD — active.
#[test]
pub(in crate::window) fn e_key_closes_open_survival_inventory() {
    let mut app = surface_app(ClientSettings::default());
    app.attach_live(LiveSession::offline_with_null_audio());
    app.ui.navigate(Screen::InGameHud);
    assert_eq!(app.active_gameplay_screen(), ActiveGameplayScreen::Hud);

    // The bound `key.inventory` input, the same `OpenInventory` event both
    // devices emit — `E` is just its default key.
    press_surface(&mut app, "KeyE");
    assert!(app.own_inventory_open, "`E` opened the survival inventory");
    assert_eq!(
        app.active_gameplay_screen(),
        ActiveGameplayScreen::Container
    );

    press_surface(&mut app, "KeyE");
    assert!(!app.own_inventory_open, "the second `E` closed it");
    assert!(app.container_screen.is_none());
    assert_eq!(app.active_gameplay_screen(), ActiveGameplayScreen::Hud);
}

/// Every path into a menu screen goes through
/// [`GpuApp::transition_to_ui_screen`], which retires each gameplay modal
/// first: a container, the creative catalog and the book editor opened
/// *together* — the exact "two screens at once" shape — collapse to the one
/// screen the transition names.
#[test]
pub(in crate::window) fn transition_to_ui_screen_clears_all_competing_modals() {
    for target in [Screen::Pause, Screen::Advancements, Screen::Statistics] {
        // The creative catalog opens through its production seam, so the
        // fixture carries a creative-mode session like the real one.
        let (mut app, _rx) = creative_app();
        app.ui.navigate(Screen::InGameHud);
        app.container_screen = Some(ContainerScreenState::new(
            &PLAYER_INVENTORY_SCHEMA,
            0,
            0,
            "Crafting".to_owned(),
        ));
        app.own_inventory_open = true;
        app.open_book_editor(0, vec!["page one".to_owned()]);
        assert!(app.container_screen.is_some());
        assert!(app.creative_inventory.is_some());
        assert!(app.book_editor.is_some());
        assert_eq!(
            app.active_gameplay_screen(),
            ActiveGameplayScreen::BookEditor,
            "the topmost overlay owns the frame before the transition"
        );

        app.transition_to_ui_screen(target);

        assert!(
            app.container_screen.is_none(),
            "container closed for {target:?}"
        );
        assert!(!app.own_inventory_open, "window 0 released for {target:?}");
        assert!(!app.container_suspended_for_recipe);
        assert!(
            app.creative_inventory.is_none(),
            "creative closed for {target:?}"
        );
        assert!(
            app.book_editor.is_none(),
            "book editor closed for {target:?}"
        );
        assert!(app.credits_screen.is_none());
        assert!(!app.shader_options_open);
        assert_eq!(app.advancements_open(), target == Screen::Advancements);
        assert_eq!(app.ui.screen, target);
        assert_eq!(
            app.active_gameplay_screen(),
            ActiveGameplayScreen::UiScreen(target),
            "exactly one screen stays active for {target:?}"
        );
    }
}

#[test]
fn f3_gamemode_switcher_and_debug_charts_render_in_live_build_screen_ui() {
    let (mut app, _rx) = creative_app();
    app.ui.screen = Screen::InGameHud;
    app.ui.hud.hud_hidden = false;

    assert!(app.build_screen_ui([1280, 720], None));
    let baseline_cmds = app.ui_draw_list.commands.len();

    // F3+F4 opens GameModeSwitcherScreen live through `vanilla_screens::gameplay`
    app.input_router.debug_chords.gamemode_switcher = Some(DebugGameMode::Creative);
    assert!(app.build_screen_ui([1280, 720], None));
    let gms_cmds = app.ui_draw_list.commands.len();
    assert!(gms_cmds > baseline_cmds, "F3+F4 GameModeSwitcher must emit draw commands");

    // F3+2 + F3+3 render Fps/Tps/Ping/Bandwidth charts live through `vanilla_components::debug_charts`
    app.input_router.debug_chords.gamemode_switcher = None;
    app.input_router.debug_chords.fps_tps_chart = true;
    app.input_router.debug_chords.net_chart = true;
    assert!(app.build_screen_ui([1280, 720], None));
    assert!(
        app.ui_draw_list.commands.len() > baseline_cmds + 40,
        "F3+2/F3+3 telemetry charts must emit backdrop + sample bars"
    );
}
