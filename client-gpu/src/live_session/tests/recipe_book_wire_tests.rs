// SPDX-License-Identifier: LGPL-3.0-or-later
//! `live_session::recipe_book_wire_tests` regression suite.

#![allow(unused_imports)]

use super::super::*;
use super::*;

use super::*;

use megu_client::protocol::WireRecipeBookSettings;

use megu_ui::container_screen::WorkstationAction;

fn session_with_commands() -> (
    LiveSession,
    SyncSender<WorkerMessage>,
    Receiver<WorkerCommand>,
) {
    let (tx, incoming) = mpsc::sync_channel(8);
    let (outgoing, rx) = mpsc::sync_channel(8);
    (LiveSession::with_channels(incoming, outgoing), tx, rx)
}

fn settings(open: [bool; 4], filtering: [bool; 4]) -> Vec<WireRecipeBookSettings> {
    (0..4)
        .map(|index| WireRecipeBookSettings {
            open: open[index],
            filtering: filtering[index],
        })
        .collect()
}

#[test]
fn init_add_and_remove_apply_the_vanilla_state_machine() {
    let mut book = RecipeBookClientState::default();
    assert_eq!(book.books().len(), 4);

    book.apply(&WireRecipeBookUpdate {
        state: 0,
        settings: settings([true, false, false, true], [false, true, false, false]),
        recipes: vec!["minecraft:torch".into(), "minecraft:stick".into()],
        highlights: vec!["minecraft:torch".into()],
    });
    assert!(book.book(0).unwrap().gui_open);
    assert!(book.book(1).unwrap().filtering_craftable);
    assert!(book.book(3).unwrap().gui_open);
    assert_eq!(book.unlocked.len(), 2);
    assert!(book.highlighted.contains("minecraft:torch"));

    book.apply(&WireRecipeBookUpdate {
        state: 1,
        settings: settings([false, false, false, false], [false, false, true, false]),
        recipes: vec!["minecraft:chest".into()],
        highlights: Vec::new(),
    });
    assert_eq!(book.unlocked.len(), 3);
    assert!(!book.highlighted.is_empty(), "ADD never touches highlights");
    assert!(book.book(2).unwrap().filtering_craftable);

    book.apply(&WireRecipeBookUpdate {
        state: 2,
        settings: settings([false; 4], [false; 4]),
        recipes: vec!["minecraft:torch".into()],
        highlights: Vec::new(),
    });
    assert_eq!(book.unlocked.len(), 2);
    assert!(!book.unlocked.contains("minecraft:torch"));
    assert!(book.highlighted.contains("minecraft:torch"));
}

#[test]
fn recipe_book_update_lands_on_the_session() {
    let mut live = LiveSession::offline_with_null_audio();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::RecipeBookUpdate(
        Box::new(WireRecipeBookUpdate {
            state: 0,
            settings: settings([true, false, false, false], [false; 4]),
            recipes: vec!["minecraft:crafting_table".into()],
            highlights: vec!["minecraft:crafting_table".into()],
        }),
    )))
    .expect("recipe update");
    assert!(live.recipe_book.book(0).unwrap().gui_open);
    assert!(live
        .recipe_book
        .unlocked
        .contains("minecraft:crafting_table"));
    assert!(live
        .recipe_book
        .highlighted
        .contains("minecraft:crafting_table"));
}

#[test]
fn settings_and_seen_recipe_mirror_locally_and_queue_packets() {
    let (mut live, _tx, rx) = session_with_commands();
    live.status = SessionStatus::Playing;

    assert!(live.send_recipe_book_change_settings(2, true, true));
    assert_eq!(
        live.recipe_book_settings_requests,
        vec![(2, true, true)],
        "the accepted request is observable"
    );
    let book = live.recipe_book.book(2).copied().expect("smoker book");
    assert!(book.gui_open && book.filtering_craftable);
    assert!(matches!(
        rx.try_recv(),
        Ok(WorkerCommand::RecipeBookChangeSettings {
            book_type: 2,
            open: true,
            filtering: true,
        })
    ));

    // Out-of-range book ordinals never reach the wire.
    assert!(!live.send_recipe_book_change_settings(9, true, false));
    assert!(rx.try_recv().is_err());

    live.recipe_book
        .highlighted
        .insert("minecraft:torch".to_owned());
    assert!(live.send_recipe_book_seen_recipe("minecraft:torch"));
    assert_eq!(
        live.recipe_book_seen_requests,
        vec!["minecraft:torch".to_owned()]
    );
    assert!(!live.recipe_book.highlighted.contains("minecraft:torch"));
    assert!(matches!(
        rx.try_recv(),
        Ok(WorkerCommand::RecipeBookSeenRecipe { recipe })
            if recipe == "minecraft:torch"
    ));

    // Offline, nothing is queued and nothing is logged.
    live.status = SessionStatus::Disconnected("offline".to_owned());
    assert!(!live.send_recipe_book_change_settings(0, true, false));
    assert!(!live.send_recipe_book_seen_recipe("minecraft:stick"));
    assert_eq!(live.recipe_book_settings_requests.len(), 1);
    assert_eq!(live.recipe_book_seen_requests.len(), 1);
}

#[test]
fn workstation_book_actions_dispatch_to_the_worker() {
    let (mut live, _tx, rx) = session_with_commands();
    live.status = SessionStatus::Playing;
    live.recipe_book
        .highlighted
        .insert("minecraft:torch".to_owned());

    assert!(
        live.dispatch_workstation_action(&WorkstationAction::RecipeBookSettings {
            book_type: 1,
            open: true,
            filtering: false,
        })
    );
    assert!(matches!(
        rx.try_recv(),
        Ok(WorkerCommand::RecipeBookChangeSettings { book_type: 1, .. })
    ));

    assert!(live
        .dispatch_workstation_action(&WorkstationAction::SeenRecipe("minecraft:torch".to_owned())));
    assert!(matches!(
        rx.try_recv(),
        Ok(WorkerCommand::RecipeBookSeenRecipe { .. })
    ));

    assert!(
        live.dispatch_workstation_action(&WorkstationAction::PlaceRecipe {
            window_id: 4,
            recipe: "minecraft:torch".to_owned(),
            make_all: true,
        })
    );
    assert!(matches!(
        rx.try_recv(),
        Ok(WorkerCommand::PlaceRecipe {
            window_id: 4,
            make_all: true,
            ..
        })
    ));
    assert_eq!(
        live.place_recipe_requests,
        vec![(4, "minecraft:torch".to_owned(), true)]
    );
}

#[test]
fn ghost_recipe_clears_on_click_and_on_close() {
    let (mut live, _tx, _rx) = session_with_commands();
    live.status = SessionStatus::Playing;
    live.apply_event(ClientPlayEvent::Play(PlayEvent::OpenScreen {
        window_id: 6,
        menu_type: 12,
        title_nbt: Vec::new(),
    }))
    .unwrap();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::PlaceGhostRecipe {
        window_id: 6,
        recipe: "minecraft:crafting_table".to_owned(),
    }))
    .unwrap();
    assert_eq!(
        live.ghost_recipe,
        Some((6, "minecraft:crafting_table".to_owned()))
    );

    // The click that consumes the ghost ends it.
    assert!(live.container_click(6, 0, 1, 0, 0, Vec::new(), vec![1, 0]));
    assert_eq!(live.ghost_recipe, None);

    // A fresh ghost is cleared by the window closing.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::PlaceGhostRecipe {
        window_id: 6,
        recipe: "minecraft:chest".to_owned(),
    }))
    .unwrap();
    assert!(live.ghost_recipe.is_some());
    live.apply_event(ClientPlayEvent::Play(PlayEvent::ContainerClose {
        window_id: 6,
    }))
    .unwrap();
    assert_eq!(live.ghost_recipe, None);
}
