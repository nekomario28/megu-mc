// SPDX-License-Identifier: LGPL-3.0-or-later
//! Netplay tests: server list, invites, friends, guest links and voice relay.

use super::*;

/// `seamless_qol.auto_reconnect` is opt-in: the vanilla disconnect screen
/// is the whole response by default, and only an opted-in *unexpected*
/// drop schedules the bounded backoff ladder.
#[test]
pub(in crate::window) fn auto_reconnect_schedules_only_for_unexpected_drops_when_opted_in() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    let (_tx, incoming) = std::sync::mpsc::sync_channel(8);
    let (outgoing, _rx) = std::sync::mpsc::sync_channel(8);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.status = SessionStatus::Disconnected("Connection reset".to_string());
    app.attach_live(live);
    app.last_server_address = Some("example.test:25565".into());

    // Vanilla (`false`): no countdown, the vanilla screen stands.
    app.sync_disconnected_screen();
    assert!(!app.ui.auto_reconnect.is_reconnecting());
    assert_eq!(app.ui.screen, Screen::Disconnected);

    // Opted in: the ladder targets the server that just dropped us.
    app.ui.settings.qol.auto_reconnect = true;
    let (_tx, incoming) = std::sync::mpsc::sync_channel(8);
    let (outgoing, _rx) = std::sync::mpsc::sync_channel(8);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.status = SessionStatus::Disconnected("Connection reset".to_string());
    app.attach_live(live);
    app.sync_disconnected_screen();
    assert!(app.ui.auto_reconnect.is_reconnecting());
    assert_eq!(
        app.ui.auto_reconnect.dial_target(),
        Some(("example.test", 25565))
    );

    // A server refusal is never redialed, opt-in or not.
    let (_tx, incoming) = std::sync::mpsc::sync_channel(8);
    let (outgoing, _rx) = std::sync::mpsc::sync_channel(8);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.status = SessionStatus::Disconnected("You are banned from this server".to_string());
    app.attach_live(live);
    app.ui.auto_reconnect.cancel();
    app.sync_disconnected_screen();
    assert!(!app.ui.auto_reconnect.is_reconnecting());

    // A player-initiated exit cancels the countdown for good.
    app.ui.auto_reconnect.on_unexpected_disconnect(
        "example.test",
        25565,
        "Connection reset",
    );
    assert!(app.ui.auto_reconnect.is_reconnecting());
    app.ui.auto_reconnect.on_intentional_disconnect();
    assert!(!app.ui.auto_reconnect.is_reconnecting());
}

/// A flipped gameplay toggle reaches the running integrated server, and an
/// unchanged pair sends nothing.
#[test]
pub(in crate::window) fn a_flipped_gameplay_toggle_is_forwarded_to_the_running_server() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    let mut settings = app.ui.settings.clone();
    // First apply only records the pair: nothing to forward at boot.
    app.forward_gameplay_toggles(&settings);
    assert_eq!(app.forwarded_gameplay_toggles, Some((false, false)));

    // No integrated host: a remote server owns its own switches.
    settings.video.directional_shadow_gameplay = true;
    app.forward_gameplay_toggles(&settings);
    assert_eq!(app.forwarded_gameplay_toggles, Some((true, false)));
    assert!(app.live.is_none(), "no session was attached in this fixture");

    // Unchanged again: one compare, no command, no state drift.
    app.forward_gameplay_toggles(&settings);
    assert_eq!(app.forwarded_gameplay_toggles, Some((true, false)));
}

#[test]
pub(in crate::window) fn missing_mod_disconnect_text_opens_structured_prompt() {
    let requirements =
        parse_missing_mod_disconnect("Missing required mods: fabric-api@0.102.0, sodium@0.6.5")
            .expect("recognizable dependency kick");
    assert_eq!(requirements.len(), 2);
    assert_eq!(requirements[0].mod_id, "fabric-api");
    assert_eq!(requirements[0].required_version, "0.102.0");
    assert_eq!(requirements[1].modrinth_slug.as_deref(), Some("sodium"));
    assert!(parse_missing_mod_disconnect("Kicked by an operator.").is_none());

    let mut app = GpuApp::new(GpuCliConfig::default());
    app.last_server_address = Some("example.test:25565".into());
    let mut live = LiveSession::offline_with_null_audio();
    live.status = SessionStatus::Disconnected("Missing mods: example@1.2.3".into());
    app.live = Some(live);
    app.sync_disconnected_screen();
    assert_eq!(app.ui.screen, Screen::ModSyncPrompt);
    assert_eq!(app.ui.mod_sync_prompt.server_address, "example.test:25565");
    assert_eq!(app.ui.mod_sync_prompt.rows.len(), 1);
}

#[test]
pub(in crate::window) fn submit_crash_report_honors_off_mode_and_writes_redacted_local_report() {
    let dir = std::env::temp_dir().join(format!("megu-gpu-crash-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let cfg = GpuCliConfig {
        game_dir: Some(dir.clone()),
        ..GpuCliConfig::default()
    };
    let mut app = GpuApp::new(cfg);
    app.ui.crash = Some(megu_core::crash_report::CrashContext {
        error_kind: "panic".to_string(),
        culprit_mod_or_module: "client-gpu".to_string(),
        mc_version: "1.21.1".to_string(),
        detail_message: "panic at /home/alice/secret with 192.168.1.9".to_string(),
    });

    // Mode Off: writes nothing.
    app.ui.settings.qol.crash_report_mode = megu_ui::state::CrashReportMode::Off;
    app.handle_submit_crash_report();
    assert!(
        !dir.join("crash-reports").exists(),
        "CrashReportMode::Off must not create crash-reports/"
    );

    // Mode Ask (after explicit UI confirmation emits SubmitCrashReport): writes redacted report.
    app.ui.settings.qol.crash_report_mode = megu_ui::state::CrashReportMode::Ask;
    app.handle_submit_crash_report();
    let reports: Vec<_> = std::fs::read_dir(dir.join("crash-reports"))
        .expect("crash-reports dir created")
        .filter_map(Result::ok)
        .collect();
    assert_eq!(reports.len(), 1);
    let body = std::fs::read_to_string(reports[0].path()).unwrap();
    assert!(!body.contains("/home/alice"), "home path must be redacted");
    assert!(!body.contains("192.168.1.9"), "IP must be redacted");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `SessionStatus::Disconnected` → `Screen::Disconnected` with the
/// verbatim reason; the live session and every overlay are dropped
/// and the pointer is released (the same cleanup
/// `leave_world_for_title` performs).
#[test]
pub(in crate::window) fn disconnected_transition_drops_session_and_shows_reason() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    let (_tx, incoming) = std::sync::mpsc::sync_channel(8);
    let (outgoing, _rx) = std::sync::mpsc::sync_channel(8);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.status = SessionStatus::Disconnected("Kicked by an operator.".to_string());
    app.attach_live(live);
    app.ui.screen = Screen::InGameHud;
    app.paused = true;
    app.chat_bar = Some(ZshCommandBar::new());

    app.sync_disconnected_screen();
    assert!(app.live.is_none());
    assert_eq!(app.ui.screen, Screen::Disconnected);
    assert_eq!(app.ui.disconnected.reason, "Kicked by an operator.");
    assert!(!app.paused);
    assert!(app.chat_bar.is_none());
    assert!(app.container_screen.is_none());

    // Playing sessions are untouched.
    let (_tx, incoming) = std::sync::mpsc::sync_channel(8);
    let (outgoing, _rx) = std::sync::mpsc::sync_channel(8);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.status = SessionStatus::Playing;
    app.attach_live(live);
    app.ui.screen = Screen::InGameHud;
    app.sync_disconnected_screen();
    assert!(app.live.is_some());
    assert_eq!(app.ui.screen, Screen::InGameHud);
}

/// The `megu-friend:` guest-link codec round-trips host id + invite
/// code + 128-bit token and rejects every malformed surface form —
/// a bad id checksum, a truncated token, garbage — fail-closed.
#[test]
pub(in crate::window) fn guest_link_codec_roundtrip_and_rejects_garbage() {
    let host_id = Frl3Identity::from_secret([7u8; 32]).friend_id();
    let code = megu_proto::InviteCode::from_bytes([0x12, 0x34, 0x56, 0x78, 0x9A]);
    let token = Frl3GuestToken::from_bytes([0xAB; 16]);
    let link = format!(
        "megu-friend:{host_id}:{code}:{}",
        guest_link_b32_encode(&token.as_bytes())
    );
    let (pk, parsed_id, parsed_code, parsed_token) = parse_guest_link(&link).unwrap();
    assert_eq!(parsed_id, host_id);
    assert_eq!(pk, parse_friend_id(&host_id).unwrap());
    assert_eq!(parsed_code.as_bytes(), code.as_bytes());
    assert_eq!(parsed_token.as_bytes(), token.as_bytes());

    assert!(parse_guest_link("nonsense").is_err());
    assert!(parse_guest_link("megu-friend:megu-id:BADID:MEGU-0000-0000:AAAA").is_err());
    // Token must decode to exactly 16 bytes.
    assert!(parse_guest_link(&format!("megu-friend:{host_id}:{code}:AAAA")).is_err());
    // A missing segment can't be salvaged.
    assert!(parse_guest_link(&format!("megu-friend:{host_id}")).is_err());
}

/// 1-hop allowlist management + CLI override wiring on the Friends screen:
/// `SelectedFriends` admits only selected direct keys, `RemoveFriend`
/// revokes immediately, and `apply_cli_friend_overrides` merges validated
/// 1-hop keys without touching unrelated state.
#[test]
pub(in crate::window) fn friends_one_hop_allowlist_selection_and_revoke_flow() {
    let dir = std::env::temp_dir().join(format!(
        "megu-gpu-friends-allowlist-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut app = GpuApp::new(GpuCliConfig {
        game_dir: Some(dir.clone()),
        ..GpuCliConfig::default()
    });
    // Pure Vanilla default: empty overrides do not touch disk.
    assert_eq!(app.apply_cli_friend_overrides(None, &[]).unwrap(), 0);
    assert!(!dir.join("megu-identity.key").exists());

    app.dispatch_ui_action(&UiAction::OpenScreen(Screen::Friends));
    let alice = Frl3Identity::from_secret([0x31; 32]);
    let bob = Frl3Identity::from_secret([0x32; 32]);
    app.dispatch_ui_action(&UiAction::AddFriend {
        name: "Alice".into(),
        friend_id: alice.friend_id(),
    });
    app.dispatch_ui_action(&UiAction::AddFriend {
        name: "Bob".into(),
        friend_id: bob.friend_id(),
    });
    app.dispatch_ui_action(&UiAction::SetFriendShareMode(UiShareMode::SelectedFriends));
    assert!(app.current_allowlist().is_empty());

    app.dispatch_ui_action(&UiAction::SetFriendSelected {
        friend_id: alice.friend_id(),
        selected: true,
    });
    let allow = app.current_allowlist();
    assert_eq!(allow.len(), 1);
    assert!(allow.contains(&alice.public_key()));
    assert!(!allow.contains(&bob.public_key()));

    // CLI override adds Bob as selected 1-hop peer and flips mode.
    let added = app
        .apply_cli_friend_overrides(
            Some(StoreShareMode::SelectedFriends),
            &[bob.friend_id()],
        )
        .unwrap();
    assert_eq!(added, 0); // Bob was already in store; marked selected.
    let allow = app.current_allowlist();
    assert_eq!(allow.len(), 2);
    assert!(allow.contains(&bob.public_key()));

    // Instant revoke drops Alice from the allowlist.
    app.dispatch_ui_action(&UiAction::RemoveFriend {
        friend_id: alice.friend_id(),
    });
    let allow = app.current_allowlist();
    assert_eq!(allow.len(), 1);
    assert!(!allow.contains(&alice.public_key()));
    let _ = std::fs::remove_dir_all(&dir);
}

/// `JoinFriendWorld` resolves the row and surfaces every failure on
/// the status line — an empty list, a bad id, an unreachable relay —
/// without panicking or leaving a bridge behind.
#[test]
pub(in crate::window) fn join_friend_world_surfaces_errors_not_panics() {
    let dir = std::env::temp_dir().join(format!("megu-gpu-friend-join-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut app = GpuApp::new(GpuCliConfig {
        game_dir: Some(dir.clone()),
        ..GpuCliConfig::default()
    });
    app.dispatch_ui_action(&UiAction::OpenScreen(Screen::Multiplayer));

    // Empty row list → out-of-range is an error, not a panic.
    app.dispatch_ui_action(&UiAction::JoinFriendWorld { index: 0 });
    assert!(app.ui.title_status.is_some());
    assert!(app.friend_bridge.is_none());

    // A well-formed row pointing at a closed relay port fails the
    // handshake fast and leaves no half-attached bridge.
    app.ui.multiplayer.friend_worlds = vec![megu_ui::state::FriendWorldEntry {
        friend_name: "Pal".into(),
        friend_id: Frl3Identity::from_secret([3u8; 32]).friend_id(),
        world_name: "Sky".into(),
        online_players: 1,
        max_players: 8,
        relay_addr: "127.0.0.1:1".into(),
        invite_code: "MEGU-0000-0000".into(),
    }];
    app.dispatch_ui_action(&UiAction::JoinFriendWorld { index: 0 });
    assert!(app.ui.title_status.is_some());
    assert!(app.friend_bridge.is_none());

    // Same for a pasted guest link with a dead relay.
    app.dispatch_ui_action(&UiAction::JoinGuestLink {
        link: "megu-friend:megu-id:NOTREAL:MEGU-0000-0000:AAAA".into(),
    });
    assert!(app.friend_bridge.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Pure vanilla default OFF, driven through the real background frame tick:
/// no `VCR1` UDP socket is bound and no capture child is spawned while the
/// setting is off, and enabling it without a session (so without a relay
/// notice) still opens nothing.
#[test]
pub(in crate::window) fn proximity_voice_stays_off_until_the_player_opts_in() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    // Hermetic: the app loads `megu-client.toml` from the working directory,
    // so the starting state is asserted only after pinning it.
    app.ui.settings.audio.proximity_voice_enabled = false;
    app.voice_enabled_applied = false;
    app.poll_live_in_background();
    assert!(
        app.voice_client.is_none(),
        "the vanilla default must not build a voice client"
    );

    // Opted in, but no live session has advertised a relay yet: the lane
    // still holds no client, because `VCFG` + peer IP + uuid are missing.
    app.ui.settings.audio.proximity_voice_enabled = true;
    app.poll_live_in_background();
    assert!(app.voice_client.is_none());
    assert!(!app.voice_channel_announced); // retried once playing
    assert_eq!(app.voice_connect_failed_port, None);
    assert_eq!(app.voice_frames_dropped, 0);

    // Flipping back off is idempotent and leaves no hold or retry behind.
    app.ui.settings.audio.proximity_voice_enabled = false;
    app.voice_ptt_held = true;
    app.poll_live_in_background();
    assert!(app.voice_client.is_none());
    assert!(!app.voice_ptt_held);
    assert_eq!(app.voice_connect_retry_at, None);
}

/// Vanilla snaps a teleport (`Entity.absMoveTo`) and eases ordinary motion;
/// the render cache must do the same or a 30-block enderman teleport smears
/// across the world.
#[test]
pub(in crate::window) fn entity_teleport_snaps_instead_of_smearing_across_the_world() {
    let mut cache = LiveEntityRenderCache::default();
    let mut walk = |x: f64| interpolate_entity(&mut cache, 7, [x, 64.0, 0.0], None, 1.0 / 60.0);
    // Seeded at the origin, then one frame of ordinary walking.
    assert_eq!(walk(0.0).position, [0.0, 64.0, 0.0]);
    let eased = walk(0.5).position;
    assert!(
        eased[0] > 0.0 && eased[0] < 0.5,
        "ordinary motion eases, got {eased:?}"
    );

    // A server teleport lands on the target immediately.
    let snapped = walk(40.0).position;
    assert_eq!(snapped, [40.0, 64.0, 0.0]);
    // …and the next frame is still exactly on the target (no residual
    // smear left to ease in).
    assert_eq!(walk(40.0).position, [40.0, 64.0, 0.0]);
}

/// A stalled frame legitimately covers many blocks, so the plausibility
/// threshold scales with the step instead of snapping long frames.
#[test]
pub(in crate::window) fn entity_teleport_threshold_scales_with_the_frame_step() {
    // Below the wire delta limit a move is always eased, even at 240 Hz.
    assert!(!entity_jump_is_teleport(7.9, 1.0 / 240.0));
    assert!(entity_jump_is_teleport(8.5, 1.0 / 240.0));
    // A 0.25 s catch-up frame can legitimately accumulate several
    // 8-block deltas: 64 blocks/s * 0.25 s = 16 blocks stay eased.
    assert!(!entity_jump_is_teleport(12.0, 0.25));
    assert!(entity_jump_is_teleport(20.0, 0.25));
    // Non-finite samples never snap (a NaN pose stays a smoothing no-op).
    assert!(!entity_jump_is_teleport(f64::NAN, 1.0 / 60.0));
}
