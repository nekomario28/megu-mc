// SPDX-License-Identifier: LGPL-3.0-or-later
//! The Multiplayer server-select/direct-connect screen and the
//! Disconnected kick-reason screen: Title `Multiplayer` opens the
//! browser, a highlighted row or the `DirectJoinServerScreen` field joins,
//! Join/Add/Edit/Delete/Refresh emit the matching `UiAction`s for the
//! host's `ServerListStore`, and a dropped session lands on
//! `Screen::Disconnected` with the verbatim reason plus a title path.

use megu_client_ui::draw::UiCommand;
use megu_client_ui::state::{
    parse_server_address, DisconnectedScreenState, LanWorldEntry, MultiplayerServerEntry,
    MultiplayerSubView, Screen, UiAction, UiInputEvent, UiKey, UiState, WidgetId,
};

/// Render then click the center of `id`'s hit region.
fn click(ui: &mut UiState, id: WidgetId, w: u32, h: u32) -> Vec<UiAction> {
    ui.render(w, h);
    let r = ui
        .hit_regions
        .iter()
        .find(|r| r.id == id)
        .unwrap_or_else(|| panic!("no hit region for {id:?} on {:?}", ui.screen))
        .rect;
    ui.handle_input(UiInputEvent::Click {
        x: r.x + r.w as i32 / 2,
        y: r.y + r.h as i32 / 2,
    })
}

fn type_str(ui: &mut UiState, s: &str) {
    for c in s.chars() {
        ui.handle_input(UiInputEvent::CharTyped(c));
    }
}

fn server(name: &str, address: &str, port: u16) -> MultiplayerServerEntry {
    MultiplayerServerEntry {
        name: name.to_string(),
        address: address.to_string(),
        port,
    }
}

#[test]
fn parse_server_address_accepts_all_forms() {
    assert_eq!(
        parse_server_address("localhost"),
        Some(("localhost".to_string(), 25565))
    );
    assert_eq!(
        parse_server_address("play.example.org:25566"),
        Some(("play.example.org".to_string(), 25566))
    );
    assert_eq!(
        parse_server_address("  mc.net  "),
        Some(("mc.net".to_string(), 25565))
    );
    assert_eq!(
        parse_server_address("[::1]"),
        Some(("::1".to_string(), 25565))
    );
    assert_eq!(
        parse_server_address("[2001:db8::1]:25570"),
        Some(("2001:db8::1".to_string(), 25570))
    );
    // Unbracketed multi-colon text reads as a bare IPv6 literal.
    assert_eq!(
        parse_server_address("fe80::1"),
        Some(("fe80::1".to_string(), 25565))
    );
}

#[test]
fn parse_server_address_rejects_bad_input() {
    assert_eq!(parse_server_address(""), None);
    assert_eq!(parse_server_address("   "), None);
    assert_eq!(parse_server_address(":25565"), None);
    assert_eq!(parse_server_address("host:0"), None);
    assert_eq!(parse_server_address("host:abc"), None);
    assert_eq!(parse_server_address("host:"), None);
    assert_eq!(parse_server_address("[]:25565"), None);
    assert_eq!(parse_server_address("[::1]x"), None);
    assert_eq!(parse_server_address("[::1]:99999"), None);
    assert_eq!(parse_server_address("[unclosed"), None);
}

#[test]
fn title_multiplayer_opens_server_browser() {
    let mut ui = UiState::new();
    let acts = click(&mut ui, WidgetId::TitleMultiplayer, 1280, 720);
    assert_eq!(ui.screen, Screen::Multiplayer);
    assert_eq!(acts, vec![UiAction::OpenScreen(Screen::Multiplayer)]);
}

#[test]
fn selected_row_join_emits_join_server() {
    let mut ui = UiState::new();
    // Pin the pre-vanilla auto scale: at 720p the canonical formula
    // gives 3 and the second server row moves behind the pager.
    ui.ui_scale = 2;
    ui.multiplayer.servers = vec![
        server("Alpha", "alpha.example.org", 25565),
        server("Beta", "10.0.0.2", 30000),
    ];
    ui.navigate(Screen::Multiplayer);

    assert_eq!(
        click(&mut ui, WidgetId::MultiplayerServer(1), 1280, 720),
        Vec::<UiAction>::new()
    );
    assert_eq!(ui.multiplayer.selected, Some(1));
    assert_eq!(
        click(&mut ui, WidgetId::MultiplayerJoin, 1280, 720),
        vec![UiAction::JoinServer {
            address: "10.0.0.2".to_string(),
            port: 30000
        }]
    );
}

#[test]
fn direct_connect_joins_the_typed_address() {
    let mut ui = UiState::new();
    ui.multiplayer.servers = vec![server("Saved", "saved.example.org", 25565)];
    ui.navigate(Screen::Multiplayer);
    click(&mut ui, WidgetId::MultiplayerServer(0), 1280, 720);
    // `selectServer.direct` opens `DirectJoinServerScreen`; that screen's own
    // field is the address its Join button uses.
    click(&mut ui, WidgetId::MultiplayerDirectConnect, 1280, 720);
    assert_eq!(ui.multiplayer.sub_view, MultiplayerSubView::DirectConnect);
    click(&mut ui, WidgetId::MultiplayerAddressField, 1280, 720);
    type_str(&mut ui, "direct.example.org:25570");

    assert_eq!(
        click(&mut ui, WidgetId::MultiplayerDirectJoin, 1280, 720),
        vec![UiAction::JoinServer {
            address: "direct.example.org".to_string(),
            port: 25570
        }]
    );
    assert_eq!(ui.multiplayer.status, None);
    assert_eq!(ui.multiplayer.sub_view, MultiplayerSubView::List);
}

#[test]
fn join_without_target_shows_status() {
    let mut ui = UiState::new();
    ui.navigate(Screen::Multiplayer);
    assert_eq!(
        click(&mut ui, WidgetId::MultiplayerJoin, 1280, 720),
        Vec::<UiAction>::new()
    );
    assert!(ui.multiplayer.status.is_some());
}

#[test]
fn invalid_typed_address_shows_status_and_no_action() {
    let mut ui = UiState::new();
    ui.navigate(Screen::Multiplayer);
    click(&mut ui, WidgetId::MultiplayerDirectConnect, 1280, 720);
    click(&mut ui, WidgetId::MultiplayerAddressField, 1280, 720);
    type_str(&mut ui, "host:0");

    assert_eq!(
        click(&mut ui, WidgetId::MultiplayerDirectJoin, 1280, 720),
        Vec::<UiAction>::new()
    );
    assert!(ui.multiplayer.status.is_some());

    // Cancelling discards the typed host with the screen, like vanilla's own
    // `EditBox`, so no stale address can outlive it.
    click(&mut ui, WidgetId::MultiplayerDirectCancel, 1280, 720);
    assert_eq!(ui.multiplayer.sub_view, MultiplayerSubView::List);
    assert!(ui.multiplayer.address_text.is_empty());
}

#[test]
fn add_server_form_emits_save_server() {
    let mut ui = UiState::new();
    ui.navigate(Screen::Multiplayer);
    // `selectServer.add` opens `AddServerScreen`, not an inline address row.
    assert_eq!(
        click(&mut ui, WidgetId::MultiplayerAdd, 1280, 720),
        Vec::<UiAction>::new()
    );
    assert_eq!(ui.multiplayer.sub_view, MultiplayerSubView::AddServer);
    click(&mut ui, WidgetId::MultiplayerEditNameField, 1280, 720);
    type_str(&mut ui, "Megu SMP");
    click(&mut ui, WidgetId::MultiplayerEditAddressField, 1280, 720);
    type_str(&mut ui, "new.example.org:25570");

    assert_eq!(
        click(&mut ui, WidgetId::MultiplayerEditSave, 1280, 720),
        vec![UiAction::SaveServer {
            name: "Megu SMP".to_string(),
            address: "new.example.org".to_string(),
            port: 25570
        }]
    );
    assert_eq!(ui.multiplayer.sub_view, MultiplayerSubView::List);
}

#[test]
fn add_server_keeps_the_address_as_the_default_name() {
    let mut ui = UiState::new();
    ui.navigate(Screen::Multiplayer);
    click(&mut ui, WidgetId::MultiplayerAdd, 1280, 720);
    click(&mut ui, WidgetId::MultiplayerEditAddressField, 1280, 720);
    type_str(&mut ui, "new.example.org");

    // A blank name falls back to the address, so the row always says what it
    // connects to.
    assert_eq!(
        click(&mut ui, WidgetId::MultiplayerEditSave, 1280, 720),
        vec![UiAction::SaveServer {
            name: "new.example.org".to_string(),
            address: "new.example.org".to_string(),
            port: 25565
        }]
    );
}

#[test]
fn multiplayer_header_friends_chip_opens_the_friends_screen() {
    let mut ui = UiState::new();
    ui.navigate(Screen::Multiplayer);
    assert_eq!(
        click(&mut ui, WidgetId::MultiplayerManageFriends, 1280, 720),
        vec![UiAction::OpenScreen(Screen::Friends)]
    );
    assert_eq!(ui.screen, Screen::Friends);
}

#[test]
fn refresh_re_runs_the_host_scan_without_pushing_the_screen() {
    let mut ui = UiState::new();
    ui.navigate(Screen::Multiplayer);
    let stack = ui.nav_stack.clone();
    assert_eq!(
        click(&mut ui, WidgetId::MultiplayerRefresh, 1280, 720),
        vec![UiAction::OpenScreen(Screen::Multiplayer)]
    );
    assert_eq!(ui.screen, Screen::Multiplayer);
    assert_eq!(ui.nav_stack, stack, "refresh must not push the screen again");
}

#[test]
fn friends_and_lan_worlds_list_under_a_muted_vanilla_sub_header() {
    let mut ui = UiState::new();
    ui.multiplayer.lan_worlds = vec![LanWorldEntry {
        name: "LAN World".to_string(),
        address: "192.168.1.5".to_string(),
        port: 25565,
        motd: "A Minecraft Server".to_string(),
    }];
    ui.navigate(Screen::Multiplayer);
    let list = ui.render(1280, 720);
    let mut texts = Vec::new();
    for cmd in &list.commands {
        if let UiCommand::Text { text, .. } = cmd {
            texts.push(text.clone());
        }
    }
    assert!(texts.iter().any(|t| t.contains("Friends / LAN Worlds")));
    assert!(texts.iter().any(|t| t.contains("LAN World")));
    assert!(texts.iter().any(|t| t.contains("192.168.1.5:25565")));
    assert!(texts.iter().any(|t| t.contains("A Minecraft Server")));

    // One click on the row joins its endpoint.
    assert_eq!(
        click(&mut ui, WidgetId::MultiplayerLanWorld(0), 1280, 720),
        vec![UiAction::JoinServer {
            address: "192.168.1.5".to_string(),
            port: 25565
        }]
    );
}

#[test]
fn delete_requires_selection_then_emits_index() {
    let mut ui = UiState::new();
    ui.multiplayer.servers = vec![server("Only", "only.example.org", 25565)];
    ui.navigate(Screen::Multiplayer);

    // No selection: nothing emitted, status explains why.
    assert_eq!(
        click(&mut ui, WidgetId::MultiplayerDelete, 1280, 720),
        Vec::<UiAction>::new()
    );
    assert!(ui.multiplayer.status.is_some());

    click(&mut ui, WidgetId::MultiplayerServer(0), 1280, 720);
    // Delete opens the Vanilla confirmation modal first, then confirms.
    assert_eq!(
        click(&mut ui, WidgetId::MultiplayerDelete, 1280, 720),
        Vec::<UiAction>::new()
    );
    assert_eq!(
        click(&mut ui, WidgetId::MultiplayerDeleteConfirm, 1280, 720),
        vec![UiAction::DeleteServer { index: 0 }]
    );
}

#[test]
fn multiplayer_back_emits_back() {
    let mut ui = UiState::new();
    ui.navigate(Screen::Multiplayer);
    assert_eq!(
        click(&mut ui, WidgetId::MultiplayerBack, 1280, 720),
        vec![UiAction::Back]
    );
    assert_eq!(ui.screen, Screen::Title);
}

#[test]
fn multiplayer_screen_renders_rows_and_controls() {
    let mut ui = UiState::new();
    ui.multiplayer.servers = vec![server("Shown", "shown.example.org", 25565)];
    ui.navigate(Screen::Multiplayer);
    let list = ui.render(1280, 720);
    for id in [
        WidgetId::MultiplayerServer(0),
        WidgetId::MultiplayerJoin,
        WidgetId::MultiplayerDirectConnect,
        WidgetId::MultiplayerAdd,
        WidgetId::MultiplayerEdit,
        WidgetId::MultiplayerDelete,
        WidgetId::MultiplayerRefresh,
        WidgetId::MultiplayerManageFriends,
        WidgetId::MultiplayerBack,
    ] {
        assert!(
            ui.hit_regions.iter().any(|r| r.id == id),
            "missing hit region for {id:?}"
        );
    }
    // The inline `host:port` box moved to `DirectJoinServerScreen`; the list
    // itself keeps vanilla's two-row footer only.
    assert!(
        !ui.hit_regions
            .iter()
            .any(|r| r.id == WidgetId::MultiplayerAddressField),
        "the list must not carry the direct-connect field"
    );
    // The row label renders its name + endpoint into the draw list.
    let mut texts = Vec::new();
    for cmd in &list.commands {
        if let UiCommand::Text { text, .. } = cmd {
            texts.push(text.clone());
        }
    }
    assert!(texts.iter().any(|t| t.contains("Shown")));
    assert!(texts.iter().any(|t| t.contains("shown.example.org:25565")));
    assert!(texts.iter().any(|t| t.contains("Play Multiplayer")));
}

#[test]
fn disconnected_screen_shows_reason_and_back_returns_to_title() {
    let mut ui = UiState::new();
    ui.screen = Screen::InGameHud;
    ui.show_disconnected(DisconnectedScreenState {
        title: "Disconnected".to_string(),
        reason: "Kicked by an operator.".to_string(),
    });
    assert_eq!(ui.screen, Screen::Disconnected);
    assert_eq!(ui.disconnected.reason, "Kicked by an operator.");

    let list = ui.render(1280, 720);
    let mut texts = Vec::new();
    for cmd in &list.commands {
        if let UiCommand::Text { text, .. } = cmd {
            texts.push(text.clone());
        }
    }
    assert!(texts.iter().any(|t| t.contains("Kicked by an operator.")));

    assert_eq!(
        click(&mut ui, WidgetId::DisconnectedBack, 1280, 720),
        vec![UiAction::OpenScreen(Screen::Title)]
    );
    assert_eq!(ui.screen, Screen::Title);
}

#[test]
fn disconnected_escape_returns_to_title() {
    let mut ui = UiState::new();
    ui.show_disconnected(DisconnectedScreenState {
        title: "Disconnected".to_string(),
        reason: "Timed out".to_string(),
    });
    // The nav stack is dropped on disconnect, so Escape lands on Title.
    ui.handle_input(UiInputEvent::KeyPressed(UiKey::Escape));
    assert_eq!(ui.screen, Screen::Title);
}
