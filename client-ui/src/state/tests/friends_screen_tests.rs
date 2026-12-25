// SPDX-License-Identifier: LGPL-3.0-or-later
//! Friends screen navigation, sharing, and invites.

use super::*;

const ZERO: UiRect = UiRect::new(0, 0, 0, 0);

fn demo_friends() -> UiState {
    let mut ui = UiState {
        screen: Screen::Friends,
        ..UiState::default()
    };
    ui.friends.my_friend_id = "megu-id:TESTHOST".into();
    ui.friends.friends = vec![
        FriendListEntry {
            name: "Alice".into(),
            friend_id: "megu-id:ALICE".into(),
            selected_for_share: false,
            connected: true,
            sas_code: Some(123456),
        },
        FriendListEntry {
            name: "Bob".into(),
            friend_id: "megu-id:BOB".into(),
            selected_for_share: true,
            connected: false,
            sas_code: None,
        },
    ];
    ui
}

#[test]
fn friends_identity_add_and_remove_actions() {
    let mut ui = demo_friends();

    // [Copy ID] emits the full megu-id, never the truncated display.
    assert_eq!(
        ui.activate(WidgetId::FriendsCopyId, 0, 0, ZERO),
        vec![UiAction::CopyText("megu-id:TESTHOST".into())]
    );
    ui.friends.my_friend_id.clear();
    assert!(ui.activate(WidgetId::FriendsCopyId, 0, 0, ZERO).is_empty());

    // [Add] fails closed on an empty id field.
    assert!(ui.activate(WidgetId::FriendsAdd, 0, 0, ZERO).is_empty());
    assert!(ui.friends.add_error.is_some());
    ui.friends.add_name_text = "Carol".into();
    ui.friends.add_id_text = "megu-id:CAROL".into();
    ui.friends.add_error = None;
    assert_eq!(
        ui.activate(WidgetId::FriendsAdd, 0, 0, ZERO),
        vec![UiAction::AddFriend {
            name: "Carol".into(),
            friend_id: "megu-id:CAROL".into(),
        }]
    );

    // Row [Remove] emits the instant-revoke action keyed by megu-id.
    ui.friends.selected = Some(0);
    assert_eq!(
        ui.activate(WidgetId::FriendRemove(0), 0, 0, ZERO),
        vec![UiAction::RemoveFriend {
            friend_id: "megu-id:ALICE".into(),
        }]
    );
    assert_eq!(ui.friends.selected, None);
    // Out-of-range rows never emit.
    assert!(ui
        .activate(WidgetId::FriendRemove(9), 0, 0, ZERO)
        .is_empty());
}

#[test]
fn friends_share_mode_cycles_and_checkbox_persists() {
    let mut ui = demo_friends();
    assert_eq!(ui.friends.share_mode, FriendShareMode::Off);
    assert_eq!(
        ui.activate(WidgetId::FriendsShareMode, 0, 0, ZERO),
        vec![UiAction::SetFriendShareMode(FriendShareMode::FriendsOnly)]
    );
    assert_eq!(
        ui.activate(WidgetId::FriendsShareMode, 0, 0, ZERO),
        vec![UiAction::SetFriendShareMode(
            FriendShareMode::SelectedFriends
        )]
    );
    assert_eq!(
        ui.activate(WidgetId::FriendsShareMode, 0, 0, ZERO),
        vec![UiAction::SetFriendShareMode(FriendShareMode::Off)]
    );

    // Selected-Friends checkbox toggles the row mirror and reports.
    assert_eq!(
        ui.activate(WidgetId::FriendSelected(0), 0, 0, ZERO),
        vec![UiAction::SetFriendSelected {
            friend_id: "megu-id:ALICE".into(),
            selected: true,
        }]
    );
    assert!(ui.friends.friends[0].selected_for_share);
    assert!(ui
        .activate(WidgetId::FriendSelected(9), 0, 0, ZERO)
        .is_empty());
}

#[test]
fn friends_guest_link_needs_a_selected_row() {
    let mut ui = demo_friends();

    // No row selected: fail-closed status, no action.
    assert!(ui
        .activate(WidgetId::FriendsGenerateGuestLink, 0, 0, ZERO)
        .is_empty());
    assert!(ui.friends.status.is_some());

    ui.friends.status = None;
    ui.activate(WidgetId::FriendRow(1), 0, 0, ZERO);
    assert_eq!(ui.friends.selected, Some(1));
    assert_eq!(
        ui.activate(WidgetId::FriendsGenerateGuestLink, 0, 0, ZERO),
        vec![UiAction::GenerateGuestLink {
            friend_id: "megu-id:BOB".into(),
        }]
    );

    // Copy only fires once a link exists.
    assert!(ui
        .activate(WidgetId::FriendsCopyGuestLink, 0, 0, ZERO)
        .is_empty());
    ui.friends.guest_link = Some("megu-friend:x:y:z".into());
    assert_eq!(
        ui.activate(WidgetId::FriendsCopyGuestLink, 0, 0, ZERO),
        vec![UiAction::CopyText("megu-friend:x:y:z".into())]
    );
}

#[test]
fn friends_relay_field_commits_saved_address() {
    let mut ui = demo_friends();
    ui.activate(WidgetId::FriendsRelayField, 0, 0, ZERO);
    for c in "relay.example.net:25575".chars() {
        ui.handle_input(UiInputEvent::CharTyped(c));
    }
    let acts = ui.handle_input(UiInputEvent::KeyPressed(UiKey::Enter));
    assert_eq!(
        acts,
        vec![UiAction::SaveRelayAddr {
            addr: "relay.example.net:25575".into(),
        }]
    );
}

#[test]
fn friends_join_field_routes_guest_links_to_token_join() {
    let mut ui = demo_friends();
    ui.activate(WidgetId::FriendsJoinField, 0, 0, ZERO);
    ui.join_code_text = "megu-friend:megu-id:HOSTKEY58:ABCDEFGH:TOKEN26CHARS".into();
    assert_eq!(
        ui.activate(WidgetId::FriendsJoin, 0, 0, ZERO),
        vec![UiAction::JoinGuestLink {
            link: "megu-friend:megu-id:HOSTKEY58:ABCDEFGH:TOKEN26CHARS".into(),
        }]
    );
}

#[test]
fn multiplayer_friends_lan_rows_emit_join_actions() {
    let mut ui = UiState {
        screen: Screen::Multiplayer,
        ..UiState::default()
    };
    ui.multiplayer.friend_worlds = vec![FriendWorldEntry {
        friend_name: "Alice".into(),
        friend_id: "megu-id:ALICE".into(),
        world_name: "Skyblock".into(),
        online_players: 2,
        max_players: 8,
        relay_addr: "relay.example.net:25575".into(),
        invite_code: "MEGU-AAAA-BBBB".into(),
    }];
    ui.multiplayer.lan_worlds = vec![LanWorldEntry {
        name: "Kitchen LAN".into(),
        address: "192.168.1.20".into(),
        port: 25565,
        motd: "hi".into(),
    }];

    assert_eq!(
        ui.activate(WidgetId::MultiplayerFriendWorld(0), 0, 0, ZERO),
        vec![UiAction::JoinFriendWorld { index: 0 }]
    );
    assert_eq!(
        ui.activate(WidgetId::MultiplayerLanWorld(0), 0, 0, ZERO),
        vec![UiAction::JoinServer {
            address: "192.168.1.20".into(),
            port: 25565,
        }]
    );
    assert_eq!(
        ui.activate(WidgetId::MultiplayerManageFriends, 0, 0, ZERO),
        vec![UiAction::OpenScreen(Screen::Friends)]
    );
    assert_eq!(ui.screen, Screen::Friends);
}

#[test]
fn friends_and_multiplayer_have_full_controls_at_ship_sizes() {
    let mut ui = demo_friends();
    ui.multiplayer.friend_worlds = vec![FriendWorldEntry {
        friend_name: "Alice".into(),
        friend_id: "megu-id:ALICE".into(),
        world_name: "Skyblock".into(),
        online_players: 1,
        max_players: 8,
        relay_addr: "r".into(),
        invite_code: "MEGU-AAAA-BBBB".into(),
    }];
    ui.multiplayer.lan_worlds = vec![LanWorldEntry {
        name: "L".into(),
        address: "10.0.0.1".into(),
        port: 25565,
        motd: String::new(),
    }];
    ui.multiplayer.servers = vec![MultiplayerServerEntry {
        name: "Hub".into(),
        address: "hub.example.net".into(),
        port: 25565,
    }];

    for &(w, h) in &[(854u32, 480u32), (1280, 720)] {
        // Pin scale 1: under the canonical vanilla formula 854x480
        // resolves to 2, halving logical space so the optional
        // share block sheds — the full-controls contract lives at
        // scale 1.
        ui.ui_scale = 1;
        ui.screen = Screen::Friends;
        ui.render(w, h);
        for id in [
            WidgetId::FriendsCopyId,
            WidgetId::FriendsAddNameField,
            WidgetId::FriendsAddIdField,
            WidgetId::FriendsAdd,
            WidgetId::FriendRow(0),
            WidgetId::FriendRemove(0),
            WidgetId::FriendsShareMode,
            WidgetId::FriendsRelayField,
            WidgetId::FriendsGenerateGuestLink,
            WidgetId::FriendsCopyGuestLink,
            WidgetId::FriendsGenerate,
            WidgetId::FriendsCopy,
            WidgetId::FriendsRevoke,
            WidgetId::FriendsJoinField,
            WidgetId::FriendsJoin,
            WidgetId::FriendsBack,
        ] {
            assert!(
                ui.hit_regions.iter().any(|r| r.id == id),
                "{id:?} missing on Friends @{w}x{h}"
            );
        }
        assert_no_overlap(&ui.hit_regions, w, h);

        ui.screen = Screen::Multiplayer;
        ui.render(w, h);
        for id in [
            WidgetId::MultiplayerFriendWorld(0),
            WidgetId::MultiplayerLanWorld(0),
            WidgetId::MultiplayerManageFriends,
            WidgetId::MultiplayerServer(0),
            WidgetId::MultiplayerDirectConnect,
            WidgetId::MultiplayerJoin,
            WidgetId::MultiplayerAdd,
            WidgetId::MultiplayerDelete,
            WidgetId::MultiplayerBack,
        ] {
            assert!(
                ui.hit_regions.iter().any(|r| r.id == id),
                "{id:?} missing on Multiplayer @{w}x{h}"
            );
        }
        assert_no_overlap(&ui.hit_regions, w, h);
    }
}

fn assert_no_overlap(regions: &[HitRegion], w: u32, h: u32) {
    for (i, a) in regions.iter().enumerate() {
        assert!(
            a.rect.x >= 0
                && a.rect.y >= 0
                && a.rect.right() <= w as i32
                && a.rect.bottom() <= h as i32,
            "region outside {w}x{h}: {a:?}"
        );
        for b in &regions[i + 1..] {
            assert!(
                !a.rect.intersects(b.rect),
                "regions overlap: {a:?} vs {b:?}"
            );
        }
    }
}
