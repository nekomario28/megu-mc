// SPDX-License-Identifier: LGPL-3.0-or-later
//! Lifecycle and frame tests: launch, sessions, claims, portals and frame pacing.

use super::*;

/// A renderer notice reaches the status channel, and the drain is safe with
/// no window at all.
///
/// The drain-once half of the contract lives on the renderer
/// (`GpuRenderer::take_notice`, pinned by renderer.rs's
/// `take_notice_drains_exactly_once`); this is the window's publication end.
#[test]
pub(in crate::window) fn renderer_notices_reach_the_status_channel() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    // `GpuApp::new` publishes its own startup notice when the host assets
    // are absent (a clean-room checkout has no `1.21.1.jar`), so the seam
    // is tested from a cleared banner rather than from the boot value: the
    // drain-once wire below is what this test owns.
    app.ui.title_status = None;
    // No active window: nothing to drain, and no panic.
    app.surface_renderer_notice();
    assert!(app.ui.title_status.is_none());

    // The published line is exactly the notice the renderer recorded, so a
    // fallback reason (HDR chain, outline chain, menu blur) is legible.
    app.status_line("HDR post chain failed: no float target");
    assert_eq!(
        app.ui.title_status.as_deref(),
        Some("HDR post chain failed: no float target")
    );
    assert!(
        app.debug_messages
            .iter()
            .any(|line| line == "HDR post chain failed: no float target"),
        "the notice also joins the debug scrollback"
    );
}

/// The wire mapping a flipped toggle produces: one `/megu` command per moved
/// lane, in a fixed order, and none at all for an unchanged pair.
#[test]
pub(in crate::window) fn a_flipped_toggle_maps_to_its_operator_command() {
    assert!(
        gameplay_toggle_commands((false, false), (false, false)).is_empty(),
        "an unchanged pair forwards nothing"
    );
    assert_eq!(
        gameplay_toggle_commands((false, false), (true, false)),
        vec!["/megu shadowlight on"]
    );
    assert_eq!(
        gameplay_toggle_commands((true, true), (false, false)),
        vec!["/megu shadowlight off", "/megu lazycatchup off"],
    );
    assert_eq!(
        gameplay_toggle_commands((true, false), (true, true)),
        vec!["/megu lazycatchup on"],
        "only the lane that moved is forwarded"
    );
}

// -- non-blocking singleplayer launch ----------------------------------

/// The launch stage is polled once per transition and a terminal payload is
/// handed out exactly once, so `poll_pending_singleplayer_launch` can never
/// attach the same server guard twice or lose a failure.
#[test]
pub(in crate::window) fn singleplayer_launch_stage_reports_each_transition_once() {
    let stage = Arc::new(Mutex::new(SingleplayerLaunchProgress::<u32>::Launching(
        "starting the integrated server".to_owned(),
    )));
    let mut pending =
        PendingSingleplayerLaunch::new("New World".to_owned(), Arc::clone(&stage));
    assert_eq!(pending.world, "New World");
    match pending.poll() {
        LaunchStep::Working(Some(line)) => assert_eq!(line, "starting the integrated server"),
        _ => panic!("the first poll reports the current step"),
    }
    assert!(
        matches!(pending.poll(), LaunchStep::Working(None)),
        "an unchanged step must not rewrite the status line every turn"
    );

    *stage.lock().unwrap_or_else(|err| err.into_inner()) =
        SingleplayerLaunchProgress::Ready(Box::new(7u32));
    match pending.poll() {
        LaunchStep::Ready(server) => assert_eq!(*server, 7),
        _ => panic!("a finished worker reports Ready"),
    }
    assert!(
        matches!(pending.poll(), LaunchStep::Working(None)),
        "a taken server guard is never handed out twice"
    );

    *stage.lock().unwrap_or_else(|err| err.into_inner()) =
        SingleplayerLaunchProgress::Failed("cannot find the megu server binary".to_owned());
    match pending.poll() {
        LaunchStep::Failed(reason) => assert!(reason.contains("megu server binary")),
        _ => panic!("a failed worker reports its reason"),
    }
    assert!(matches!(pending.poll(), LaunchStep::Working(None)));
}

/// A worker that panics mid-publish poisons the stage mutex; the poll must
/// still read the published failure instead of aborting the world launch.
#[test]
pub(in crate::window) fn a_poisoned_launch_stage_still_reports_its_failure() {
    let stage = Arc::new(Mutex::new(SingleplayerLaunchProgress::<u32>::Launching(
        "spawning".to_owned(),
    )));
    let poison = Arc::clone(&stage);
    let _ = std::thread::spawn(move || {
        let _guard = poison.lock().unwrap_or_else(|err| err.into_inner());
        panic!("poison the launch stage");
    })
    .join();
    *stage.lock().unwrap_or_else(|err| err.into_inner()) =
        SingleplayerLaunchProgress::Failed("megu exited during startup".to_owned());
    let mut pending = PendingSingleplayerLaunch::new("New World".to_owned(), stage);
    match pending.poll() {
        LaunchStep::Failed(reason) => assert!(reason.contains("megu exited during startup")),
        _ => panic!("a poisoned stage must still report Failed"),
    }
}

/// Clicking Play twice must not spawn a second `megu` child against the same
/// world save: the second click is absorbed while a launch is in flight.
#[test]
pub(in crate::window) fn a_second_play_click_never_starts_a_second_launch() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    let stage = Arc::new(Mutex::new(SingleplayerLaunchProgress::Launching(
        "starting the integrated server".to_owned(),
    )));
    app.pending_singleplayer_launch = Some(PendingSingleplayerLaunch::new(
        "New World".to_owned(),
        Arc::clone(&stage),
    ));
    assert_eq!(
        app.start_singleplayer_world("New World", Some(1), None),
        Ok(())
    );
    assert_eq!(
        app.pending_singleplayer_launch
            .as_ref()
            .map(|pending| pending.world.as_str()),
        Some("New World")
    );
    let untouched = {
        let guard = stage.lock().unwrap_or_else(|err| err.into_inner());
        matches!(&*guard, SingleplayerLaunchProgress::Launching(text)
            if text.as_str() == "starting the integrated server")
    };
    assert!(untouched, "the in-flight worker is left alone");
}

/// An invalid world name fails closed on the UI thread, before any launch
/// worker (and therefore any `megu` child) exists.
#[test]
pub(in crate::window) fn an_invalid_world_name_fails_before_a_launch_worker_starts() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    let error = app
        .start_singleplayer_world("../escape", None, None)
        .expect_err("path traversal is not a world name");
    assert!(error.contains("invalid"), "{error}");
    assert!(app.pending_singleplayer_launch.is_none());
    assert!(app.singleplayer_server.is_none());
}

/// The `blocks_1211.json` worker was spawned and never polled, so both its
/// success and its failure vanished. The poll must record exactly one of
/// them, and a failure must reach the status line the player reads.
#[test]
pub(in crate::window) fn a_failed_blocks_bootstrap_is_reported_not_swallowed() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    let dir = std::env::temp_dir().join(format!(
        "megu-window-blocks-bootstrap-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let Some(handle) = crate::vanilla_bootstrap::spawn_server_blocks_bootstrap(&dir) else {
        panic!("the blocks bootstrap worker must start");
    };
    app.server_blocks_bootstrap = Some(handle);
    for _ in 0..2_000 {
        let terminal = app
            .server_blocks_bootstrap
            .as_ref()
            .is_some_and(|handle| handle.progress().is_terminal());
        if terminal {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    app.poll_server_blocks_bootstrap();
    assert!(app.server_blocks_bootstrap.is_none());
    match (
        app.bootstrapped_blocks_json.as_ref(),
        app.server_blocks_error.as_deref(),
    ) {
        (Some(path), None) => assert!(path.ends_with("blocks_1211.json")),
        (None, Some(reason)) => {
            assert!(
                app.ui.title_status.as_deref().is_some_and(|line| {
                    line.starts_with("Block metadata download")
                }),
                "{:?}",
                app.ui.title_status
            );
            assert!(reason.contains("auto-fetch is disabled"), "{reason}");
        }
        other => panic!("exactly one outcome must be recorded: {other:?}"),
    }
    std::fs::remove_dir_all(dir).ok();
}

/// The three mod-overlapping built-ins yield to whichever installed mod
/// already provides them. The decision comes from the Mod Manager's
/// curated catalog classifier — the same one the Mods screen renders —
/// never from a list kept beside the renderer.
#[test]
pub(in crate::window) fn builtin_qol_helpers_yield_to_the_installed_mod() {
    use megu_ui::mod_manager::ModManagerEntry;

    fn arm(app: &mut GpuApp) {
        if let Some(screen) = app.container_screen.as_mut() {
            screen.set_slot(9, UiItemStack::new(9, 5));
            screen.hovered_slot = Some(9);
        }
    }
    fn looking_at_hud_active(app: &GpuApp) -> bool {
        app.ui.settings.builtin_looking_at_hud_active(
            app.ui
                .mod_manager
                .defers_to_mod(BuiltinQolFeature::LookingAtHud),
        )
    }

    let mut app = GpuApp::new(GpuCliConfig::default());
    app.attach_live(LiveSession::offline_with_null_audio());
    app.container_screen = Some(ContainerScreenState::new(
        &PLAYER_INVENTORY_SCHEMA,
        0,
        0,
        "Inventory".to_owned(),
    ));
    // Opted in: every built-in wants to run.
    app.ui.settings.qol_inventory_sort = true;
    app.ui.settings.inventory_drag_controls = true;
    app.ui.settings.qol_looking_at_hud = true;
    let settings = app.ui.settings.clone();
    app.apply_settings(&settings);

    assert!(
        app.inventory_sort.enabled,
        "opted in with no mod installed: the built-in sorts"
    );
    arm(&mut app);
    assert!(
        app.container_scroll_tweak(1),
        "opted in with no mod installed: the built-in moves the hovered stack"
    );
    assert!(
        looking_at_hud_active(&app),
        "opted in with no mod installed: the built-in HUD runs"
    );

    let baseline = app.ui.mod_manager.entries.len();
    for (mod_id, name) in [
        ("inventoryprofilesnext", "Inventory Profiles Next"),
        ("mousetweaks", "Mouse Tweaks"),
        ("jade", "Jade"),
    ] {
        app.ui
            .mod_manager
            .entries
            .push(ModManagerEntry::new(mod_id, name, "1.21.1"));
    }
    app.apply_settings(&settings);

    assert!(
        !app.inventory_sort.enabled,
        "Inventory Profiles Next owns sorting"
    );
    arm(&mut app);
    assert!(
        !app.container_scroll_tweak(1),
        "Mouse Tweaks owns the wheel transfer"
    );
    assert!(
        !looking_at_hud_active(&app),
        "Jade owns the looking-at HUD"
    );

    // The player's own opt-ins are untouched, so removing the mods
    // restores every built-in instead of resetting the settings.
    assert!(app.ui.settings.qol_inventory_sort);
    assert!(app.ui.settings.inventory_drag_controls);
    assert!(app.ui.settings.qol_looking_at_hud);
    app.ui.mod_manager.entries.truncate(baseline);
    app.apply_settings(&settings);
    assert!(app.inventory_sort.enabled);
    arm(&mut app);
    assert!(app.container_scroll_tweak(1));
    assert!(looking_at_hud_active(&app));
}

/// `BoundInputs::resolve` honours the declared conflict context: a
/// GUI-context action does not answer in the in-game domain, while the
/// window's merged interactive resolution (both domains) includes it.
#[test]
pub(in crate::window) fn declared_context_gates_resolution_and_the_interactive_view_merges_both() {
    let settings = ClientSettings::default();
    assert!(
        BoundInputs::resolve(&settings, "KeyR", KeyContext::InGame).is_empty(),
        "`key.sort_inventory` is a GUI-context mapping"
    );
    assert!(BoundInputs::resolve(&settings, "KeyR", KeyContext::Gui)
        .has(VanillaAction::SortInventory));
    assert!(
        BoundInputs::resolve_interactive(&settings, "KeyR").has(VanillaAction::SortInventory),
        "the window routes world and screen input through one resolution"
    );
    // A universal-context mapping answers in both domains.
    assert!(BoundInputs::resolve(&settings, "F11", KeyContext::InGame)
        .has(VanillaAction::Fullscreen));
    assert!(
        BoundInputs::resolve(&settings, "F11", KeyContext::Gui).has(VanillaAction::Fullscreen)
    );
}

#[test]
pub(in crate::window) fn mod_overlay_reuses_commands_until_layout_or_batch_changes() {
    use megu_ui::gui_bridge::GuiBridgeDrawOp;

    let mut app = GpuApp::new(GpuCliConfig::default());
    app.set_gui_bridge_batch(GuiBridgeBatch::new(vec![
        GuiBridgeDrawOp::PushScissor {
            x: 20,
            y: 20,
            w: 120,
            h: 120,
        },
        GuiBridgeDrawOp::FillRect {
            x: 0,
            y: 0,
            w: 256,
            h: 256,
            rgba: [255; 4],
        },
        GuiBridgeDrawOp::PopScissor,
    ]));

    assert!(app.refresh_mod_overlay([160, 160], 1));
    assert_eq!(
        app.ui_modoverlay_list.command_clip(0),
        Some(UiRect::new(20, 20, 120, 120))
    );
    assert!(!app.refresh_mod_overlay([160, 160], 1));

    assert!(app.refresh_mod_overlay([100, 160], 1));
    assert_eq!(
        app.ui_modoverlay_list.command_clip(0),
        Some(UiRect::new(20, 20, 80, 120))
    );
    assert!(app.refresh_mod_overlay([100, 160], 2));
    assert!(!app.refresh_mod_overlay([100, 160], 2));

    app.set_gui_bridge_batch(GuiBridgeBatch::default());
    app.refresh_mod_overlay([100, 160], 2);
    assert!(app.ui_modoverlay_list.commands.is_empty());
}

#[test]
pub(in crate::window) fn list_saved_worlds_lists_only_directories_sorted() {
    let dir = std::env::temp_dir().join(format!("megu-gpu-saves-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let saves = dir.join("saves");
    std::fs::create_dir_all(saves.join("Beta World")).unwrap();
    std::fs::create_dir_all(saves.join("alpha world")).unwrap();
    std::fs::write(saves.join("options.txt"), b"not a world").unwrap();

    assert_eq!(
        list_saved_worlds(Some(&dir)),
        vec!["Beta World".to_string(), "alpha world".to_string()]
    );
    let _ = std::fs::remove_dir_all(&dir);

    // A missing saves/ dir yields an empty list, never a panic.
    assert!(list_saved_worlds(Some(&dir)).is_empty());
}

/// Pause-menu `Save and Quit to Title` must drop the live session the
/// same way — the leak this fixes let the socket survive to Title.
#[test]
pub(in crate::window) fn pause_save_quit_leaves_world() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    let mut live = LiveSession::offline_with_null_audio();
    live.status = SessionStatus::Playing;
    app.attach_live(live);
    app.ui.navigate(Screen::Pause);

    app.ui.render(1280, 720);
    let region = app
        .ui
        .hit_regions
        .iter()
        .find(|r| r.id == megu_ui::state::WidgetId::PauseSaveQuit)
        .copied()
        .expect("save & quit region");
    let actions = app.ui.handle_input(UiInputEvent::Click {
        x: region.rect.x + 2,
        y: region.rect.y + 2,
    });
    assert_eq!(actions, vec![UiAction::LeaveWorld]);
    for action in &actions {
        app.dispatch_ui_action(action);
    }
    assert!(app.live.is_none(), "Save & Quit must drop the session");
    assert_eq!(app.ui.screen, Screen::Title);
}

/// `Gui.renderItemHotbar` docks the offhand frame on the offhand arm's side
/// (`getMainArm().getOpposite()`) and insets its item by 3 px on the left
/// sprite and 10 px on the mirrored right sprite.
#[test]
pub(in crate::window) fn offhand_decorations_follow_main_hand_side() {
    use megu_ui::draw::UiCommand;
    use megu_ui::layout::{logical_rect_to_physical, HotbarLayout};
    let stack = LiveHotbarOverlayMeta {
        count: 4,
        damage: None,
        max_damage: None,
    };
    let scale = 2u32;
    let s = scale as i32;
    let layout = HotbarLayout::new((1440 + s - 1) / s, (720 + s - 1) / s);
    // `client-ui`'s `offhand_item_rect` is the single owner of the side,
    // the per-side inset and the `h - 19` item row; the decoration must
    // land exactly there for both hands.
    let cases = [true, false]
        .map(|main_hand_right| (main_hand_right, layout.offhand_item_rect(main_hand_right)));
    for (main_hand_right, logical_item) in cases {
        let item = logical_rect_to_physical(logical_item, s);
        assert_eq!(
            logical_item.y,
            layout.item_rect(0).y,
            "both offhand branches draw on the shared item row"
        );
        let frame = if main_hand_right {
            layout.offhand_rect()
        } else {
            layout.offhand_rect_right()
        };
        assert_eq!(
            logical_item.x,
            frame.x
                + if main_hand_right {
                    megu_ui::vanilla_metrics::HOTBAR_ITEM_INSET
                } else {
                    HotbarLayout::OFFHAND_ITEM_INSET_RIGHT
                },
            "the item cell is inset by the sprite's own border column"
        );
        let mut list = UiDrawList::new();
        apply_live_hotbar_metadata(
            1440,
            720,
            scale,
            &[None; 9],
            Some(&stack),
            0,
            main_hand_right,
            &mut list,
        );
        let width = text_width("4", scale) as i32;
        assert!(
            list.commands.iter().any(|command| matches!(command,
                UiCommand::Text { x, y, text, .. }
                if text == "4" && *x == item.x + 17 * s - width && *y == item.y + 9 * s
            )),
            "main_hand_right={main_hand_right} must decorate {item:?}"
        );
    }
    assert_ne!(layout.offhand_rect().x, layout.offhand_rect_right().x);
}

/// C3: attaching a session replays the pre-connect debug log into
/// `live.hud` exactly once — the HUD mirror then owns the lines.
#[test]
pub(in crate::window) fn attach_live_replays_debug_log_once() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.dispatch_input(WindowInputEvent::DebugChord(
        DebugChordAction::ChatFeedback("pre-connect".to_owned()),
    ));
    app.attach_live(LiveSession::offline_with_null_audio());
    let live = app.live.as_ref().unwrap();
    assert_eq!(
        live.hud
            .chat_lines
            .iter()
            .filter(|l| l.as_str() == "pre-connect")
            .count(),
        1
    );
    assert!(app.live_strategy_pending());
}

/// 6-DOF subworld helm: an SW6D pose flagged player-aboard binds the
/// session, player input drives change-only SHLM frames, and losing
/// the binding emits one zeroed release.
#[test]
pub(in crate::window) fn subworld_helm_dispatch_binds_drives_and_releases() {
    use crate::live_session::WorkerCommand;
    let (_incoming_tx, incoming) = std::sync::mpsc::sync_channel(8);
    let (outgoing, outgoing_rx) = std::sync::mpsc::sync_channel(8);
    let mut live = LiveSession::with_channels(incoming, outgoing);

    let sw6d = |id: u64, flags: u8| {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"SW6D");
        bytes.push(1);
        bytes.extend_from_slice(&1u16.to_be_bytes());
        bytes.extend_from_slice(&id.to_be_bytes());
        for value in [4.0f64, 5.0, 6.0] {
            bytes.extend_from_slice(&value.to_be_bytes());
        }
        for value in [0.0f32, 0.0, 0.0, 1.0] {
            bytes.extend_from_slice(&value.to_be_bytes());
        }
        for _ in 0..6 {
            bytes.extend_from_slice(&0.0f32.to_be_bytes());
        }
        bytes.push(flags);
        bytes
    };
    let sync_event = |payload: Vec<u8>| {
        megu_client::protocol::ClientPlayEvent::CustomChannel(
            megu_client::protocol::ClientCustomChannelEvent::Unknown {
                channel: crate::subworld_sync::SUBWORLD_SYNC_CHANNEL.to_owned(),
                payload,
            },
        )
    };
    let recv_helm = |rx: &std::sync::mpsc::Receiver<WorkerCommand>| match rx.try_recv() {
        Ok(WorkerCommand::SendCustomPayload { channel, payload }) => {
            assert_eq!(channel, crate::subworld_sync::SUBWORLD_HELM_CHANNEL);
            crate::subworld_sync::decode_helm_cmd(&payload).expect("SHLM v1 decode")
        }
        _ => panic!("expected a helm SendCustomPayload"),
    };

    // Unbound input dispatches nothing.
    let mut last = None;
    let input = MoveInput {
        forward: 1.0,
        ..MoveInput::default()
    };
    let unbound = live
        .player_subworld()
        .map(|id| subworld_helm_cmd(id, input, false));
    dispatch_subworld_helm(&live, unbound, &mut last);
    assert!(outgoing_rx.try_recv().is_err());

    // A flagged SW6D pose binds the player and lands in the render bank.
    live.apply_event(sync_event(sw6d(77, 0x01))).unwrap();
    assert_eq!(live.player_subworld(), Some(77));
    assert_eq!(
        live.subworlds.get(77).unwrap().transform.position,
        [4.0, 5.0, 6.0]
    );

    // First bound frame sends SHLM; identical repeats are suppressed.
    let cmd = subworld_helm_cmd(77, input, false);
    assert_eq!(cmd.throttle, 1.0);
    dispatch_subworld_helm(&live, Some(cmd), &mut last);
    assert_eq!(recv_helm(&outgoing_rx), cmd);
    dispatch_subworld_helm(&live, Some(cmd), &mut last);
    assert!(
        outgoing_rx.try_recv().is_err(),
        "unchanged helm frame must not resend"
    );

    // A released stick sends one zeroed frame; staying released sends none.
    let released = subworld_helm_cmd(77, MoveInput::default(), false);
    dispatch_subworld_helm(&live, Some(released), &mut last);
    assert_eq!(recv_helm(&outgoing_rx), released);
    dispatch_subworld_helm(&live, Some(released), &mut last);
    assert!(outgoing_rx.try_recv().is_err());

    // Dropping the binding after an active command releases controls once.
    dispatch_subworld_helm(&live, Some(cmd), &mut last);
    assert_eq!(recv_helm(&outgoing_rx), cmd);
    live.apply_event(sync_event(sw6d(77, 0))).unwrap();
    assert_eq!(live.player_subworld(), None);
    dispatch_subworld_helm(&live, None, &mut last);
    let release = recv_helm(&outgoing_rx);
    assert_eq!(release.subworld_id, 77);
    assert!(!subworld_helm_cmd_active(&release));
    dispatch_subworld_helm(&live, None, &mut last);
    assert!(outgoing_rx.try_recv().is_err(), "release is sent once");
}

#[test]
pub(in crate::window) fn session_processing_failure_opens_crash_recovery_and_returns_to_title() {
    use crate::live_session::WorkerMessage;
    use megu_client::protocol::{ClientPlayEvent, PlayEvent};
    let mut app = GpuApp::new(GpuCliConfig::default());
    let (tx, incoming) = std::sync::mpsc::sync_channel(8);
    let (outgoing, _rx) = std::sync::mpsc::sync_channel(8);
    app.attach_live(LiveSession::with_channels(incoming, outgoing));
    app.ui.screen = Screen::InGameHud;
    app.paused = true;
    tx.send(WorkerMessage::Play(ClientPlayEvent::Play(
        PlayEvent::MapItemData {
            map_id: 1,
            scale: 0,
            locked: false,
            icons: None,
            columns: 2,
            rows: 1,
            x: 127,
            y: 0,
            colors: vec![0; 2],
        },
    )))
    .unwrap();
    app.poll_live_in_background();
    assert_eq!(app.ui.screen, Screen::CrashRecovery);
    assert!(app.ui.crash_preview().contains("map patch outside"));
    assert!(app.live.is_none());
    assert!(!app.paused);
    app.clipboard = SystemClipboard::in_memory();
    let mut click = |id| {
        app.ui.render(850, 480);
        let rect = app.ui.hit_regions.iter().find(|r| r.id == id).unwrap().rect;
        for action in app.ui.handle_input(UiInputEvent::Click {
            x: rect.x + 2,
            y: rect.y + 2,
        }) {
            app.dispatch_ui_action(&action);
        }
    };
    click(megu_ui::state::WidgetId::CrashCopyReport);
    click(megu_ui::state::WidgetId::CrashReturnTitle);
    assert!(app
        .clipboard
        .get_text()
        .unwrap()
        .contains("map patch outside"));
    assert_eq!(app.ui.screen, Screen::Title);
}

/// `CopyText` writes through the clipboard backend — the dispatch
/// lands the text in the store and reports which one (the in-app
/// buffer here, pinned so the test is deterministic everywhere).
#[test]
pub(in crate::window) fn copy_text_reports_on_status_line() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.clipboard = SystemClipboard::in_memory();
    app.dispatch_ui_action(&UiAction::CopyText("megu-id:ABCDEF".into()));
    assert_eq!(app.clipboard.get_text().as_deref(), Some("megu-id:ABCDEF"));
    assert!(app
        .ui
        .title_status
        .as_deref()
        .is_some_and(|s| s.starts_with("Copied")));
}

/// `DroppedFile` records the payload and surfaces a non-fatal
/// localized status notice carrying the universal classifier's
/// verdict — a nonexistent path is rejected, nothing executes.
#[test]
pub(in crate::window) fn dropped_file_is_recorded_and_announced() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    assert!(app.last_dropped_file.is_none());

    let path = std::path::Path::new("/tmp/worlds/cool-pack.zip");
    app.record_dropped_file(path);
    assert_eq!(app.last_dropped_file.as_deref(), Some(path));
    assert!(app
        .status_messages()
        .iter()
        .any(|m| m.contains("cool-pack.zip") && m.contains("rejected")));

    // A second drop replaces the staged payload.
    let other = std::path::Path::new("/tmp/shader");
    app.record_dropped_file(other);
    assert_eq!(app.last_dropped_file.as_deref(), Some(other));
}

/// Test-local `add_entity` wire path — mirrors the live_session
/// fixture so entity/BER staging tests exercise the real session
/// tracker instead of poking private maps.
/// TR-7: `push_equipment_overlays` only ever ran from a test fixture
/// because the appearance query shipped `EntityEquipmentSlots::default()`.
/// The four vanilla armor slots now reach the query as decoded facts.
#[test]
pub(in crate::window) fn the_appearance_query_carries_decoded_equipment() {
    use megu_client::protocol::{
        encode_item_stack_components, ClientPlayEvent, ItemComponentPatch, ItemStackComponents,
        PlayEvent,
    };
    let mut live = LiveSession::offline_with_null_audio();
    // A zombie wearing a dyed, glinting diamond chestplate and plain boots.
    window_test_add_entity(&mut live, 60, 124, [0.0, 64.0, 0.0]);
    let spec = *live.entity_rig(60).unwrap();
    // The appearance key the cache holds while nothing is equipped.
    let bare_key =
        entity_appearance_cache_key(&live, 60, spec, live.world.entities.get(&60), 0);
    let item = |name: &str| {
        megu_proto::table::ProtocolTable::v767_builtin()
            .registry_id("minecraft:item", name)
            .unwrap() as i32
    };
    let chestplate = ItemStackComponents {
        count: 1,
        item_id: item("minecraft:diamond_chestplate"),
        added: vec![
            ItemComponentPatch {
                type_id: 18, // minecraft:enchantment_glint_override
                data: vec![1],
            },
            ItemComponentPatch {
                type_id: 24, // minecraft:dyed_color: rgb + show_in_tooltip
                data: vec![0x00, 0x40, 0x80, 0xc0, 0x01],
            },
        ],
        removed: Vec::new(),
    };
    let boots = ItemStackComponents {
        count: 1,
        item_id: item("minecraft:iron_boots"),
        added: Vec::new(),
        removed: Vec::new(),
    };
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetEquipment {
        eid: 60,
        entries: vec![
            megu_client::protocol::EquipmentEntry {
                slot: 4,
                item_wire: encode_item_stack_components(&chestplate).unwrap(),
            },
            megu_client::protocol::EquipmentEntry {
                slot: 2,
                item_wire: encode_item_stack_components(&boots).unwrap(),
            },
        ],
    }))
    .unwrap();

    let spec = *live.entity_rig(60).unwrap();
    let dressed = entity_appearance_cache_key(&live, 60, spec, live.world.entities.get(&60), 0);
    assert_ne!(
        dressed, bare_key,
        "arriving equipment re-resolves the frame instead of keeping the bare stack"
    );
    let tracked = live.world.entities.get(&60);
    let query = entity_appearance_query(&live, 60, spec, tracked, None);
    let chest = query.equipment.chest.expect("chestplate reaches the query");
    assert_eq!(chest.item_name, "minecraft:diamond_chestplate");
    assert!(chest.glint, "the glint override travels as a fact");
    let tint = chest.tint.expect("the dye component travels as a fact");
    assert!((tint[0] - 64.0 / 255.0).abs() < 1e-6);
    assert!((tint[1] - 128.0 / 255.0).abs() < 1e-6);
    let feet = query
        .equipment
        .feet
        .as_ref()
        .expect("boots reach the query");
    assert_eq!(feet.item_name, "minecraft:iron_boots");
    assert!(!feet.glint);
    assert!(query.equipment.head.is_none());
    assert!(query.equipment.legs.is_none());
}

/// The additive lane's staging seam: a foiled, armored rig reaches
/// `armorEntityGlint` as one shell draw, a bare mob stages nothing, and an
/// emissive `EyesLayer` fact lands on the emissive lane instead of the lit
/// stream.
///
/// The facts themselves arrive from the appearance atlas (see
/// `entity_appearance_tests`); this pins that the staging seam consumes
/// them — and, red-on-old, that an emissive layer is no longer pushed into
/// the lit entity mesh list where it was light-mapped and alpha-blended.
#[test]
pub(in crate::window) fn staged_additive_overlays_follow_the_appearance_facts() {
    use crate::entity_appearance::{EntityOverlayLayer, EntityVisualLayers};
    use crate::entity_overlay_pass::EntityOverlayLane;

    let zombie = classify_entity_rig_or_fallback(124, None);
    let spider = classify_entity_rig_or_fallback(98, None);
    let armor_uv = [0.10, 0.10, 0.20, 0.20];
    let eyes_uv = [0.60, 0.60, 0.70, 0.70];

    let stage = |spec: EntityRigSpec, layers: &EntityVisualLayers, glint_enabled: bool| {
        let pose = EntityRigPose {
            armor_visible: crate::entity_overlay_pass::lit_overlays(layers).any(|layer| {
                matches!(
                    layer.kind,
                    EntityOverlayKind::ArmorLayer1 | EntityOverlayKind::ArmorLayer2
                )
            }),
            ..EntityRigPose::default()
        };
        let mut mesh = build_entity_rig_mesh_with_pose(spec, pose);
        mesh.affine(entity_rig_orientation(0.0), [0.0; 3], [0.0; 3]);
        let armor_shells = if pose.armor_visible {
            crate::entity_overlay_pass::EntityArmorShells::from_rig(&mesh)
        } else {
            crate::entity_overlay_pass::EntityArmorShells::default()
        };
        let rig_quads = mesh.quads.len();
        let cached = CachedEntityMesh {
            key: 0,
            mesh,
            armor_shells,
            translucent_shell: ExtrudedMesh::new(),
            extra_overlays: Vec::new(),
        };
        let mut out = Vec::new();
        stage_additive_overlays(
            layers,
            &cached,
            [0.0, 64.0, 0.0],
            glint_enabled,
            0.25,
            &mut out,
        );
        // Snapshot the staged set: the overlays borrow `cached`, which this
        // closure owns, so only their data may escape.
        let staged: Vec<StagedOverlayFacts> = out
            .iter()
            .map(|overlay| StagedOverlayFacts {
                lane: overlay.lane,
                uv: overlay.uv,
                tint: overlay.tint,
                quads: overlay.mesh.quads.len(),
                origin: overlay.origin,
            })
            .collect();
        (staged, rig_quads)
    };

    // A foiled chestplate: the armor layer rides the lit stream and the
    // foil asks for one glint draw over the shells.
    let foiled = EntityVisualLayers {
        base_uv: Some([0.0, 0.0, 0.5, 0.5]),
        base_tint: None,
        overlays: vec![EntityOverlayLayer {
            uv: armor_uv,
            tint: [0.25, 0.5, 0.75],
            emissive: false,
            inflated: 0.018,
            kind: EntityOverlayKind::ArmorLayer1,
        }],
        slim_arms: false,
        armor_glint: true,
    };
    let (staged, rig_quads) = stage(zombie, &foiled, true);
    let glint: Vec<&StagedOverlayFacts> = staged
        .iter()
        .filter(|overlay| overlay.lane == EntityOverlayLane::ArmorGlint)
        .collect();
    assert_eq!(glint.len(), 1, "one entity, one armor-glint draw");
    assert_eq!(glint[0].uv, None, "the glint sheet is bound standalone");
    assert_eq!(
        glint[0].tint, [1.0; 3],
        "the glint stage never reads a tint"
    );
    assert_eq!(glint[0].origin, [0.0, 64.0, 0.0]);
    assert!(glint[0].quads > 0);
    assert!(
        rig_quads > glint[0].quads,
        "the glint paints the armor shells, not the mob's skin"
    );
    assert_eq!(
        crate::entity_overlay_pass::lit_overlays(&foiled).count(),
        1,
        "the armor layer itself stays on the lit stream"
    );

    // The same facts with the glint opt-out stage no foil draw.
    let (disabled, _) = stage(zombie, &foiled, false);
    assert!(
        disabled
            .iter()
            .all(|overlay| overlay.lane != EntityOverlayLane::ArmorGlint),
        "the enchantment_glint opt-out removes the foil draw"
    );

    // An armored but unfoiled piece asks for no glint at all.
    let unfoiled = EntityVisualLayers {
        armor_glint: false,
        ..foiled.clone()
    };
    let (plain, _) = stage(zombie, &unfoiled, true);
    assert!(
        plain
            .iter()
            .all(|overlay| overlay.lane != EntityOverlayLane::ArmorGlint),
        "no foil, no glint"
    );

    // A bare mob stages nothing: no facts, no overlay geometry.
    let bare = EntityVisualLayers {
        armor_glint: false,
        ..EntityVisualLayers::default()
    };
    let (nothing, _) = stage(zombie, &bare, true);
    assert!(nothing.is_empty(), "an unarmored entity paints no overlay");

    // Spider eyes: one emissive draw carrying the layer's own atlas window
    // and tint, and nothing on the lit stream.
    let eyes = EntityVisualLayers {
        base_uv: Some([0.0, 0.0, 0.5, 0.5]),
        base_tint: None,
        overlays: vec![EntityOverlayLayer {
            uv: eyes_uv,
            tint: [1.0, 1.0, 1.0],
            emissive: true,
            inflated: 0.0,
            kind: EntityOverlayKind::EmissiveEyes,
        }],
        slim_arms: false,
        armor_glint: false,
    };
    let (staged_eyes, _) = stage(spider, &eyes, true);
    let emissive: Vec<&StagedOverlayFacts> = staged_eyes
        .iter()
        .filter(|overlay| overlay.lane == EntityOverlayLane::Emissive)
        .collect();
    assert_eq!(emissive.len(), 1, "one eyes layer, one additive draw");
    assert_eq!(emissive[0].uv, Some(eyes_uv));
    assert_eq!(emissive[0].tint, [1.0; 3]);
    assert_eq!(
        crate::entity_overlay_pass::lit_overlays(&eyes).count(),
        0,
        "the eye layer must not also ride the lit stream"
    );
}

/// `gny`/`gog` (`CreeperPowerLayer`/`EnergySwirlLayer`): a powered
/// creeper's charge layer must stage onto the `energy_swirl` lane —
/// additive `ONE, ONE`, the `0xFF808080` tint and the armor sheet's
/// atlas window — never the lit stream or the eyes lane, and the
/// `TextureMat` scroll rides both UV axes at the per-entity age the
/// caller computed.
#[test]
pub(in crate::window) fn charged_creeper_stages_the_energy_swirl_lane() {
    use crate::entity_appearance::{EntityOverlayKind, EntityOverlayLayer, EntityVisualLayers};
    use crate::entity_overlay_pass::EntityOverlayLane;

    let creeper = classify_entity_rig_or_fallback(23, None);
    let armor_uv = [0.30, 0.30, 0.50, 0.50];
    let layers = EntityVisualLayers {
        base_uv: Some([0.0, 0.0, 0.5, 0.5]),
        base_tint: None,
        overlays: vec![EntityOverlayLayer {
            uv: armor_uv,
            tint: [128.0 / 255.0; 3],
            emissive: false,
            inflated: 0.0,
            kind: EntityOverlayKind::CreeperCharge,
        }],
        slim_arms: false,
        armor_glint: false,
    };
    let pose = EntityRigPose::default();
    let mesh = build_entity_rig_mesh_with_pose(creeper, pose);
    let cached = CachedEntityMesh {
        key: 0,
        mesh,
        armor_shells: crate::entity_overlay_pass::EntityArmorShells::default(),
        translucent_shell: ExtrudedMesh::new(),
        extra_overlays: Vec::new(),
    };
    let mut out = Vec::new();
    stage_additive_overlays(&layers, &cached, [0.0, 64.0, 0.0], true, 0.37, &mut out);

    let swirl: Vec<&crate::entity_overlay_pass::EntityAdditiveOverlay<'_>> = out
        .iter()
        .filter(|overlay| overlay.lane == EntityOverlayLane::EnergySwirl)
        .collect();
    assert_eq!(swirl.len(), 1, "one charged creeper, one swirl draw");
    assert_eq!(swirl[0].uv, Some(armor_uv), "the armor sheet window");
    assert_eq!(
        swirl[0].tint,
        [128.0 / 255.0; 3],
        "gog's -8355712 = 0xFF808080 charge tint"
    );
    assert_eq!(
        swirl[0].scroll,
        [0.37, 0.37],
        "u = v = (age * 0.01) % 1 on both axes"
    );
    assert!(
        out.iter()
            .all(|overlay| overlay.lane != EntityOverlayLane::Emissive),
        "the charge layer is not an eyes-layer draw"
    );
    assert_eq!(
        crate::entity_overlay_pass::lit_overlays(&layers).count(),
        0,
        "the charge layer must not also ride the lit stream"
    );
}

/// The two deferred beam render types' production staging path: an end
/// crystal's beam (`entity_smooth_cutout`, `gke.a`) and an attacking
/// guardian's beam (`entity_cutout_no_cull`, `gkx.a` — gated on the
/// index-17 attack-target metadata) must land on the lit fx lane with
/// the vanilla atlas windows, never the particle billboard fallback.
#[test]
#[cfg(megu_vanilla_data)]
pub(in crate::window) fn beams_stage_onto_the_lit_fx_lane_with_vanilla_textures() {
    use megu_client::protocol::{ClientPlayEvent, PlayEvent};

    let base = crate::vanilla_jar::load_vanilla_entity_atlas_from_jar_bytes(&[], &[]);
    let atlas = RuntimeEntityAppearanceAtlas::new_with_atlas_extras(
        &base,
        &crate::vanilla_official_extras::VanillaOfficialExtras::default(),
        None,
    );
    let crystal_uv = atlas
        .texture_uv("end_crystal/end_crystal_beam.png")
        .expect("the entity catalog must carry end_crystal_beam.png");
    let guardian_uv = atlas
        .texture_uv("guardian_beam.png")
        .expect("the entity catalog must carry guardian_beam.png");
    assert_ne!(crystal_uv, guardian_uv, "distinct beam sheets");

    let mut live = LiveSession::offline_with_null_audio();
    window_test_seed_floor_column(&mut live);
    window_test_add_entity(&mut live, 60, 30, [0.5, 66.0, 0.5]); // end crystal
    window_test_add_entity(&mut live, 61, 50, [3.5, 66.0, 0.5]); // guardian
    window_test_add_entity(&mut live, 62, 1, [5.5, 66.0, 0.5]); // attack target
                                                                // `cjz` `DATA_ID_ATTACK_TARGET`: metadata index 17, VarInt serializer
                                                                // (kind 1), plain protocol varint — eid 62 encodes as one byte.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetEntityData {
        eid: 61,
        raw_entries: vec![17, 1, 62, 0xFF],
    }))
    .unwrap();
    assert_eq!(
        live.entity_guardian_attack_state(61),
        Some((0, 62)),
        "index-17 VarInt decodes into the guardian attack state"
    );

    let mut particles = Vec::new();
    let mut lightning = Vec::new();
    let mut lit = crate::entity_fx_pass::EntityFxLitGeometry::default();
    stage_live_entity_aux_quads(
        &live,
        [0.5, 70.0, 12.5],
        &[],
        0.5,
        &mut particles,
        &mut lightning,
        &mut lit,
        Some(&atlas),
        false,
    );

    let (cutout, translucent) = lit.quad_counts();
    assert!(cutout > 0, "both beams must stage lit cutout quads");
    assert_eq!(translucent, 0);
    assert!(
        particles.is_empty(),
        "a resolved atlas window must never fall back to billboards"
    );
    assert!(lightning.is_empty(), "no lightning entity staged");
    // The crystal beam's quads stage first (eid order): every staged UV
    // must sit inside one of the two vanilla beam windows.
    for vertex in &lit.cutout_vertices {
        let [u, v] = vertex.uv;
        let in_window = |w: [f32; 4]| u >= w[0] && u <= w[2] && v >= w[1] && v <= w[3];
        assert!(
            in_window(crystal_uv) || in_window(guardian_uv),
            "beam UV {u},{v} escaped both atlas windows"
        );
    }
}

/// D-1/D-20 through the production staging seam: with the stock
/// `VisualStyleSettings` the item-icon atlas keeps exactly the jar
/// item-model pixels and the hand surface gets those same pixels; the
/// isometric rewrite is reachable only through the explicit
/// `3D Blocks & Skins` opt-in, and even then the hands keep the jar
/// sprite.
#[test]
pub(in crate::window) fn stock_item_icons_and_hands_keep_the_jar_item_model_pixels() {
    fn cell(color: [u8; 4]) -> Vec<u8> {
        vec![color; 16 * 16].concat()
    }
    let bark = [0x60u8, 0x40, 0x20, 255];
    let rings = [0xE0u8, 0xC8, 0x80, 255];
    let mut builder = megu_ui::draw::ItemIconAtlasBuilder::new();
    builder.add("minecraft:oak_log", 16, 16, &cell(bark));
    builder.add("minecraft:oak_log_top", 16, 16, &cell(rings));
    let mut atlas = builder.finish();
    let vanilla = atlas.rgba.clone();

    // The resident model stack, exactly the jar's `cube_column` chain.
    let mut stack = megu_client_mesh::model_baker::ResourcePackModelStack::new();
    let mut models = std::collections::BTreeMap::new();
    for (id, json) in [
        (
            "block/oak_log",
            r#"{"parent":"block/cube_column","textures":{"end":"block/oak_log_top","side":"block/oak_log"}}"#,
        ),
        (
            "block/cube_column",
            r##"{"textures":{"end":"#end","side":"#side"}}"##,
        ),
        ("item/oak_log", r#"{"parent":"block/oak_log"}"#),
    ] {
        models.insert(
            id.to_owned(),
            megu_client_mesh::model_baker::RawModelJson::parse(json)
                .expect("model json parses"),
        );
    }
    stack.push_pack(models);

    // Stock settings: no configuration at all.
    let stock =
        stage_item_icon_atlas_pixels(&mut atlas, Some(&stack), &VisualStyleSettings::default());
    assert_eq!(stock.replaced, 0, "no opt-in means no icon rewrite");
    assert_eq!(atlas.rgba, vanilla, "the stock atlas must stay untouched");
    assert_eq!(
        stock.hand_rgba, vanilla,
        "the hand surface is the jar item sprite"
    );

    // Opted in: icons are rebuilt from the jar model faces, hands are not.
    let opted_in = VisualStyleSettings {
        blocks_and_skins_3d: true,
        ..VisualStyleSettings::default()
    };
    let upgraded = stage_item_icon_atlas_pixels(&mut atlas, Some(&stack), &opted_in);
    assert!(upgraded.replaced > 0, "the opt-in rebuilds the log icon");
    assert_ne!(atlas.rgba, vanilla, "the icon cell was repainted");
    assert_eq!(
        upgraded.hand_rgba, vanilla,
        "the first-person hand must never inherit the icon rewrite"
    );
}

/// ENTP-1 through the real staging path: the fox is the rig with an
/// authored `-Z` front (muzzle at `-w*0.60`), so `180 - bodyYaw` must put
/// that muzzle's corners on `+Z` (south) at yaw 0 and on `-Z` (north) at
/// yaw 180. A plain `R_y(yaw)` — the composition this replaced — inverts
/// both, and every authored rig box keeps its outward winding because the
/// orientation stays a proper rotation.
///
/// The head yaw is body-relative (`head - body`), so the body yaw is
/// written to both fields: that keeps the muzzle the mesh's `-Z` extreme
/// instead of swinging it sideways.
#[test]
pub(in crate::window) fn staged_fox_orientation_follows_vanilla_setup_rotations() {
    for yaw_deg in [0.0_f32, 90.0, 180.0, 270.0] {
        let mut live = LiveSession::offline_with_null_audio();
        window_test_add_entity(&mut live, 61, 42, [0.0, 64.0, 0.0]);
        if yaw_deg != 0.0 {
            let entity = live.world.entities.get_mut(&61).unwrap();
            entity.yaw_deg = yaw_deg;
            entity.head_yaw_deg = yaw_deg;
        }
        let spec = *live.entity_rig(61).unwrap();
        let tracked = live.world.entities.get(&61);
        // The staged mesh is built from this exact rig, so its rig-space
        // muzzle corners are the marker the rotation has to move.
        let pose = entity_rig_pose(&live, 61, tracked);
        let rig = megu_client_mesh::vanilla_model_part::build_vanilla_entity_layer(
            spec, "main", pose,
        )
        .unwrap_or_else(|| build_entity_rig_mesh_with_pose(spec, pose));
        let min_z = rig
            .quads
            .iter()
            .flat_map(|quad| quad.positions)
            .map(|p| p[2])
            .fold(f32::INFINITY, f32::min);
        // The muzzle's front face is four distinct corners; each corner is
        // instanced once per adjoining face, so dedupe first.
        let mut muzzle: Vec<[f32; 3]> = Vec::new();
        for corner in rig
            .quads
            .iter()
            .flat_map(|quad| quad.positions)
            .filter(|p| (p[2] - min_z).abs() < 1e-5)
        {
            if !muzzle
                .iter()
                .any(|seen| (0..3).all(|axis| (seen[axis] - corner[axis]).abs() < 1e-5))
            {
                muzzle.push(corner);
            }
        }
        assert_eq!(muzzle.len(), 4, "front face corners: {muzzle:?}");
        assert!(min_z < 0.0, "the authored fox front must be -Z");

        let mut cache = LiveEntityRenderCache::default();
        let mut refs = Vec::new();
        stage_live_entity(
            &live,
            &mut cache,
            &mut refs,
            None,
            None,
            61,
            spec,
            [0.0, 64.0, 0.0],
            tracked,
            test_camera_basis(),
            0.05,
        );
        let staged = &cache.entity_meshes[&61].mesh;
        let orientation = entity_rig_orientation(yaw_deg);
        let transform = |p: [f32; 3]| -> [f32; 3] {
            [
                orientation[0][0] * p[0] + orientation[0][2] * p[2],
                p[1],
                orientation[2][0] * p[0] + orientation[2][2] * p[2],
            ]
        };
        let mut muzzle_x = 0.0_f32;
        let mut muzzle_z = 0.0_f32;
        for corner in &muzzle {
            let expected = transform(*corner);
            assert!(
                staged
                    .quads
                    .iter()
                    .flat_map(|quad| quad.positions)
                    .any(|p| (0..3).all(|axis| (p[axis] - expected[axis]).abs() < 1e-4)),
                "yaw {yaw_deg}: muzzle corner {corner:?} must land at {expected:?}"
            );
            muzzle_x += expected[0] / 4.0;
            muzzle_z += expected[2] / 4.0;
        }
        // Vanilla facing: a `-Z`-front rig lands on `(-sin yaw, 0, cos yaw)`,
        // so the muzzle (at rig `z = min_z`) lands on
        // `(min_z*sin yaw, ·, -min_z*cos yaw)`.
        let (sin, cos) = yaw_deg.to_radians().sin_cos();
        assert!(
            (muzzle_x - min_z * sin).abs() < 1e-4,
            "yaw {yaw_deg}: muzzle x {muzzle_x} != {}",
            min_z * sin
        );
        assert!(
            (muzzle_z - min_z * -cos).abs() < 1e-4,
            "yaw {yaw_deg}: muzzle z {muzzle_z} != {}",
            min_z * -cos
        );
    }
}

/// ITEM-1 through the real staging path: a 64-count drop draws Vanilla's
/// five `renderMultipleFromCount` layers, spread `0.09375` apart along Z and
/// centred on the entity origin, while a single item draws one.
#[test]
pub(in crate::window) fn staged_dropped_stack_spreads_into_vanilla_layer_count() {
    use megu_client::protocol::{write_varint, ClientPlayEvent, PlayEvent};
    let item_id = megu_proto::table::ProtocolTable::v767_builtin()
        .registry_id("minecraft:item", "minecraft:stone")
        .unwrap() as i32;
    let stage = |count: i32| -> Vec<LiveEntityRef> {
        let mut live = LiveSession::offline_with_null_audio();
        window_test_add_entity(&mut live, 70, 58, [0.0, 64.0, 0.0]);
        let mut meta = vec![8u8, 7];
        meta.extend_from_slice(&{
            let mut wire = Vec::new();
            write_varint(&mut wire, count);
            write_varint(&mut wire, item_id);
            write_varint(&mut wire, 0); // added components
            write_varint(&mut wire, 0); // removed components
            wire
        });
        meta.push(0xFF);
        live.apply_event(ClientPlayEvent::Play(PlayEvent::SetEntityData {
            eid: 70,
            raw_entries: meta,
        }))
        .unwrap();
        let spec = *live.entity_rig(70).unwrap();
        let tracked = live.world.entities.get(&70);
        let mut cache = LiveEntityRenderCache::default();
        let mut refs = Vec::new();
        stage_live_entity(
            &live,
            &mut cache,
            &mut refs,
            None,
            None,
            70,
            spec,
            [0.0, 64.0, 0.0],
            tracked,
            test_camera_basis(),
            0.05,
        );
        refs
    };

    let single = stage(1);
    assert_eq!(single.len(), 1);
    assert_eq!(single[0].1[0], 0.0, "one layer takes no X jitter");
    assert_eq!(single[0].1[2], 0.0, "one layer sits on the origin in Z");

    let stack = stage(64);
    assert_eq!(stack.len(), 5, "a 64-count drop draws five models");
    let mut z: Vec<f32> = stack.iter().map(|(_, origin, ..)| origin[2]).collect();
    z.sort_by(|a, b| a.partial_cmp(b).unwrap());
    for window in z.windows(2) {
        assert!(
            (window[1] - window[0] - 0.09375).abs() < 1e-5,
            "layer pitch must be 0.09375, saw {:?}",
            window
        );
    }
    assert!(z.iter().sum::<f32>().abs() < 1e-5, "spread must be centred");
    // Every layer sits one bob plus one `0.25 * ground.scale` above the
    // feet; the ±0.075 jitter widens the band around `0.1 + 0.125`.
    for (_, origin, ..) in &stack {
        let lift = origin[1] - 64.0;
        assert!(
            (0.05..=0.4).contains(&lift),
            "layer lift {lift} outside the vanilla bob + ground band"
        );
    }
    // The whole stack shares one entity id and one packed light — the
    // ENTL-1 single-sample contract, in an unlit offline world (sky 15).
    assert!(stack
        .iter()
        .all(|(eid, _, _, light, overlay)| *eid == 70
            && *light == (0, 15)
            && *overlay == OVERLAY_NO_OVERLAY));
}

/// Vanilla `Mth.wrapDegrees` on the head-vs-body delta: a body yaw that
/// crosses the 0/360 seam is a 20° head turn, not a 340° one, so the mesh
/// stops snapping a full turn when a mob spins past north.
#[test]
pub(in crate::window) fn staged_head_yaw_delta_wraps_degrees() {
    let mut live = LiveSession::offline_with_null_audio();
    window_test_add_entity(&mut live, 82, 114, [0.0, 64.0, 0.0]);
    for (head, body, expected) in [
        (10.0_f32, 350.0_f32, 20.0_f32),
        (350.0, 10.0, -20.0),
        (90.0, 0.0, 90.0),
        (190.0, 10.0, -180.0),
    ] {
        let entity = live.world.entities.get_mut(&82).unwrap();
        entity.head_yaw_deg = head;
        entity.yaw_deg = body;
        let pose = live_entity_pose(&live, 82, live.world.entities.get(&82));
        assert!(
            (pose.head_yaw_deg - expected).abs() < 1e-4,
            "head {head} body {body}: {} != {expected}",
            pose.head_yaw_deg
        );
    }
}

/// Vanilla registers `NoopRenderer` for `marker`, `interaction` and
/// `area_effect_cloud` — the artifact's `entity_default_textures` rows
/// carry that class per id, and `stage_live_entity` must stage nothing
/// for them: no rig mesh, no staged draw ref, no shadow/outline id.
/// Every other vanilla id still stages.
#[test]
#[cfg(megu_vanilla_data)]
pub(in crate::window) fn noop_renderer_entities_stage_nothing() {
    let _facts = world_facts_test();
    let mut noop = Vec::new();
    for id in 0..=129u16 {
        let spec = megu_client_mesh::entity_rig::classify_entity_rig(id).unwrap();
        if vanilla_entity_is_noop_rendered(spec.name) {
            noop.push(spec.name);
        }
    }
    assert_eq!(
        noop,
        vec![
            "minecraft:area_effect_cloud",
            "minecraft:interaction",
            "minecraft:marker"
        ],
        "the artifact's NoopRenderer set is the pinned 1.21.1 triple"
    );

    let mut live = LiveSession::offline_with_null_audio();
    window_test_add_entity(&mut live, 70, 68, [0.0, 64.0, 0.0]);
    let spec = *live.entity_rig(70).unwrap();
    let mut cache = LiveEntityRenderCache::default();
    let mut refs = Vec::new();
    stage_live_entity(
        &live,
        &mut cache,
        &mut refs,
        None,
        None,
        70,
        spec,
        [0.0, 64.0, 0.0],
        live.world.entities.get(&70),
        test_camera_basis(),
        0.05,
    );
    assert!(refs.is_empty(), "NoopRenderer must stage no draw refs");
    assert!(!cache.entity_meshes.contains_key(&70));
    assert!(cache.noop_renderer_reported.contains("minecraft:marker"));

    window_test_add_entity(&mut live, 71, 124, [2.0, 64.0, 0.0]);
    let spec = *live.entity_rig(71).unwrap();
    stage_live_entity(
        &live,
        &mut cache,
        &mut refs,
        None,
        None,
        71,
        spec,
        [2.0, 64.0, 0.0],
        live.world.entities.get(&71),
        test_camera_basis(),
        0.05,
    );
    assert_eq!(refs.len(), 1, "the zombie beside it still stages its rig");
}

#[test]
pub(in crate::window) fn vanilla_crosshair_target_has_no_look_at_card() {
    let mut ui = UiState::default();
    ui.screen = Screen::InGameHud;
    let mut live = LiveSession::offline_with_null_audio();
    live.looking_at_block = Some(([0, 0, 0], "minecraft:stone".to_owned()));

    GpuApp::sync_looking_at_hud(&mut ui, &live);
    assert!(!ui.hud.looking_at.is_visible());
}

#[test]
pub(in crate::window) fn offhand_viewmodel_animates_only_for_the_off_hand() {
    let swung = offhand_first_person_viewmodel(
        &main_vm(),
        Some("minecraft:shield".to_owned()),
        LiveSession::OFF_HAND,
        LiveSession::OFF_HAND,
    );
    assert_eq!(swung.swing_progress, 0.4);
    assert_eq!(swung.use_ticks, 10.0);
    assert_eq!(swung.use_duration_ticks, 32.0);
    assert_eq!(swung.using_kind, FirstPersonUseKind::Eat);
    assert!(!swung.is_block, "shield is a flat held item");

    // A main-hand swing/use masks the offhand back to rest while the
    // main snapshot keeps its own animation.
    let masked = {
        let mut vm = main_vm();
        if LiveSession::MAIN_HAND == LiveSession::OFF_HAND {
            vm.swing_progress = 0.0;
        }
        vm
    };
    assert_eq!(masked.swing_progress, 0.4);
}

#[test]
pub(in crate::window) fn offhand_viewmodel_empty_hand_still_tracks_visibility() {
    let vm = offhand_first_person_viewmodel(
        &main_vm(),
        None,
        LiveSession::MAIN_HAND,
        LiveSession::MAIN_HAND,
    );
    assert!(vm.visible, "visibility mirrors the first-person gate");
    assert!(vm.held_item_name.is_none());
    assert!(!vm.is_block);
}

/// `RegisterGate`/`PortalChunkSlice`/`RemoveGate` drive the bounded
/// view: gates cap at [`MAX_PORTAL_WORLD_GATES`] with oldest-first
/// eviction, chunk slices cap at [`MAX_GATE_PORTAL_CHUNKS`] per gate
/// with FIFO eviction, and unknown gates or wrong-dimension slices
/// are dropped.
#[test]
pub(in crate::window) fn portal_world_view_gate_and_chunk_lifecycle_is_bounded() {
    let mut view = PortalWorldView::new();
    assert!(view.is_empty());

    for id in 0..9 {
        view.register_gate(portal_gate(
            id,
            "minecraft:overworld",
            "minecraft:the_nether",
        ));
    }
    assert_eq!(view.len(), MAX_PORTAL_WORLD_GATES);
    // Gate 0 was evicted by the ninth registration; survivors keep
    // registration order.
    assert!(!view.contains_gate(0));
    assert!(view.contains_gate(1));
    assert!(view.contains_gate(8));
    let ids: Vec<u64> = view.specs().map(|spec| spec.gate_id).collect();
    assert_eq!(ids, (1..=8).collect::<Vec<_>>());

    view.insert_chunk_slice(8, "minecraft:the_nether", 0, 0, PortalChunkPayload::empty());
    assert_eq!(view.chunk_count(8), 1);
    // A slice naming another dimension, or an unknown gate, drops.
    view.insert_chunk_slice(8, "minecraft:overworld", 1, 0, PortalChunkPayload::empty());
    view.insert_chunk_slice(
        99,
        "minecraft:the_nether",
        0,
        0,
        PortalChunkPayload::empty(),
    );
    assert_eq!(view.chunk_count(8), 1);
    for i in 1..=30 {
        view.insert_chunk_slice(8, "minecraft:the_nether", i, 0, PortalChunkPayload::empty());
    }
    assert_eq!(view.chunk_count(8), MAX_GATE_PORTAL_CHUNKS);

    // Re-sending a live slice replaces in place without growing the
    // cache; removing a gate drops its whole cache and reports
    // unknown ids honestly.
    view.insert_chunk_slice(
        8,
        "minecraft:the_nether",
        30,
        0,
        PortalChunkPayload::new(vec![7]).unwrap(),
    );
    assert_eq!(view.chunk_count(8), MAX_GATE_PORTAL_CHUNKS);
    assert!(view.remove_gate(8));
    assert_eq!(view.chunk_count(8), 0);
    assert!(!view.remove_gate(8));
}

/// Built-in module #6 gate: while `seamless_portals` is off the client
/// stages **no** portal pass configs (the renderer is handed `&[]`) and
/// absorbs no `MSP1` frames, so vanilla 1.21.1's own portal transition
/// is untouched; turning the module on yields one config per gate
/// sourced in the live dimension.
#[test]
pub(in crate::window) fn seamless_portals_off_stages_no_portal_passes() {
    let camera = Camera {
        position: [0.0, 64.0, 10.0],
        yaw_deg: 0.0,
        pitch_deg: 0.0,
        ..Camera::default()
    };
    let aspect = 16.0 / 9.0;
    let register = megu_proto::seamless_portal::encode_seamless_portal_packet(
        &SeamlessPortalPacket::RegisterGate(portal_gate(
            11,
            "minecraft:overworld",
            "minecraft:the_nether",
        )),
    );

    let mut app = GpuApp::new(GpuCliConfig::default());
    assert!(
        !app.ui.settings.qol.seamless_portals,
        "the shipped default is pure vanilla"
    );
    // Off: the channel is handed back as an unknown family and nothing
    // is registered, so no pass can ever be staged.
    assert!(!app.apply_seamless_portal_channel(SEAMLESS_PORTAL_CHANNEL, &register));
    assert!(app.portal_world.is_empty());
    assert!(seamless_portal_pass_configs(
        &app.ui.settings,
        &app.portal_world,
        "minecraft:overworld",
        &camera,
        aspect,
        &|_| None,
    )
    .is_empty());
    assert!(!app.seamless_loading_suppressed());

    // On: the same frame yields exactly one pass for the live dimension.
    app.ui.settings.qol.seamless_portals = true;
    assert!(app.apply_seamless_portal_channel(SEAMLESS_PORTAL_CHANNEL, &register));
    assert!(app.portal_world.contains_gate(11));
    let configs = seamless_portal_pass_configs(
        &app.ui.settings,
        &app.portal_world,
        "minecraft:overworld",
        &camera,
        aspect,
        &|_| None,
    );
    assert_eq!(configs.len(), 1, "one staged pass for the overworld gate");
    assert_eq!(configs[0].gate_id, 11);
    // A gate sourced in another dimension is never staged.
    assert!(seamless_portal_pass_configs(
        &app.ui.settings,
        &app.portal_world,
        "minecraft:the_nether",
        &camera,
        aspect,
        &|_| None,
    )
    .is_empty());

    // …and switching the module off again drops every pass on the next
    // frame while the registered gate itself survives for return trips.
    app.ui.settings.qol.seamless_portals = false;
    assert!(seamless_portal_pass_configs(
        &app.ui.settings,
        &app.portal_world,
        "minecraft:overworld",
        &camera,
        aspect,
        &|_| None,
    )
    .is_empty());
    assert!(app.portal_world.contains_gate(11));
}

/// The MSP1 channel arms feed the registry end-to-end: encoded
/// `RegisterGate`/`PortalChunkSlice`/`RemoveGate` packets round-trip
/// into `portal_world` exactly like a live session's frames.
#[test]
pub(in crate::window) fn seamless_portal_channel_packets_drive_portal_world() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    // `seamless_portals` is opt-in; arm the module this test exercises.
    app.ui.settings.qol.seamless_portals = true;
    let spec = portal_gate(7, "minecraft:overworld", "minecraft:the_end");
    let register = megu_proto::seamless_portal::encode_seamless_portal_packet(
        &SeamlessPortalPacket::RegisterGate(spec),
    );
    assert!(app.apply_seamless_portal_channel(SEAMLESS_PORTAL_CHANNEL, &register));
    assert!(app.portal_world.contains_gate(7));

    let slice = megu_proto::seamless_portal::encode_seamless_portal_packet(
        &SeamlessPortalPacket::PortalChunkSlice {
            gate_id: 7,
            dim_id: "minecraft:the_end".to_string(),
            cx: 1,
            cz: -2,
            chunk_payload: PortalChunkPayload::empty(),
        },
    );
    assert!(app.apply_seamless_portal_channel(SEAMLESS_PORTAL_CHANNEL, &slice));
    assert_eq!(app.portal_world.chunk_count(7), 1);

    let remove = megu_proto::seamless_portal::encode_seamless_portal_packet(
        &SeamlessPortalPacket::RemoveGate { gate_id: 7 },
    );
    assert!(app.apply_seamless_portal_channel(SEAMLESS_PORTAL_CHANNEL, &remove));
    assert!(!app.portal_world.contains_gate(7));
    // A foreign channel name never reaches the dispatcher.
    assert!(!app.apply_seamless_portal_channel("other:channel", &register));
}

/// Opted in, one frame bills the whole portal-in-portal chain: the
/// planner's deepest-first plan is staged parent-first, so the depth-1
/// view exists before the view nested inside it names it, and the two
/// destination cameras really differ (the nested one is built from its
/// parent's own camera, not from the frame camera).
#[test]
pub(in crate::window) fn seamless_portal_recursion_stages_parent_first_with_valid_indices() {
    let camera = Camera {
        position: [0.0, 64.0, 10.0],
        yaw_deg: 0.0,
        pitch_deg: 0.0,
        ..Camera::default()
    };
    let aspect = 16.0 / 9.0;
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.ui.settings.qol.seamless_portals = true;

    // Overworld → nether gate dead ahead, then a nether → End gate seen
    // *through* it: the second only exists from the first's destination
    // camera, so it can only be staged as a nested level. That camera
    // stands behind the destination rectangle looking back through it
    // (`portal_virtual_camera` mirrors the depth axis), which is why the
    // inner gate faces `-Z` a few blocks ahead of it.
    let mut outer = portal_gate(31, "minecraft:overworld", "minecraft:the_nether");
    outer.max_recursion = 2;
    let mut inner = portal_gate(32, "minecraft:the_nether", "minecraft:the_end");
    inner.source_center = [0.0, 64.0, 4.0];
    inner.source_normal = [0.0, 0.0, -1.0];
    inner.max_recursion = 2;
    app.portal_world.register_gate(outer);
    app.portal_world.register_gate(inner);

    let configs = seamless_portal_pass_configs(
        &app.ui.settings,
        &app.portal_world,
        "minecraft:overworld",
        &camera,
        aspect,
        &|_| None,
    );
    assert_eq!(configs.len(), 2, "one view per planned portal level");
    // Parent first: the plan is deepest-first, the staging set is not.
    assert_eq!(configs[0].gate_id, 31);
    assert_eq!(configs[0].depth, 0, "seen straight from the frame camera");
    assert!(configs[0].recursion_depth > 0);
    assert_eq!(configs[1].gate_id, 32);
    assert_eq!(configs[1].depth, 1, "seen through the staged depth-0 view");
    assert_eq!(
        configs[1].parent_index, 0,
        "the nested view must name the parent it composites into"
    );
    assert_ne!(
        configs[1].view_proj, configs[0].view_proj,
        "the nested camera is built from its parent's destination camera"
    );
    assert!(configs[1].recursion_depth > 0);

    // A camera that sees nothing through the gates stages nothing at all,
    // even with both registered and the module on.
    let turned = Camera {
        yaw_deg: 180.0,
        ..camera
    };
    assert!(seamless_portal_pass_configs(
        &app.ui.settings,
        &app.portal_world,
        "minecraft:overworld",
        &turned,
        aspect,
        &|_| None,
    )
    .is_empty());
}

/// Crossing an overworld→nether gate resolves continuously through
/// `cross_portal_step`, keeps the gate registered for the return
/// trip, and ignores segments that never reach the plane or the
/// wrong source dimension.
#[test]
pub(in crate::window) fn portal_world_view_overworld_gate_crossing_stays_two_way() {
    let mut view = PortalWorldView::new();
    view.register_gate(portal_gate(
        3,
        "minecraft:overworld",
        "minecraft:the_nether",
    ));
    let crossing = view
        .detect_crossing("minecraft:overworld", [0.0, 64.0, 0.6], [0.0, 64.0, -0.4])
        .expect("segment crosses the gate plane inside the rectangle");
    assert_eq!(crossing.gate_id, 3);
    assert_eq!(crossing.target_dim, "minecraft:the_nether");
    assert!(!crossing.one_way);
    assert!(crossing.position.iter().all(|v| v.is_finite()));
    assert!(view.contains_gate(3), "two-way gates survive the crossing");
    assert_eq!(view.last_crossing().map(|c| c.gate_id), Some(3));

    // Both endpoints on the approach side: no crossing.
    assert!(view
        .detect_crossing("minecraft:overworld", [0.0, 64.0, 0.6], [0.0, 64.0, 0.4])
        .is_none());
    // The gate's source dimension is overworld — the_end sees nothing.
    assert!(view
        .detect_crossing("minecraft:the_end", [0.0, 64.0, 0.6], [0.0, 64.0, -0.4])
        .is_none());
}

/// The End one-way contract: crossing an overworld→`the_end` gate
/// lands on the canonical obsidian platform `(100.5, 49.0, 0.5)`,
/// removes the gate immediately, and leaves zero reciprocal return
/// gate — the next segment can only fire a different gate.
#[test]
pub(in crate::window) fn portal_world_view_end_gate_crossing_is_one_way() {
    let mut spec = portal_gate(9, "minecraft:overworld", "minecraft:the_end");
    assert!(is_end_one_way_gate(&spec));
    spec.half_width = 2.0;
    spec.half_height = 2.0;
    let mut view = PortalWorldView::new();
    view.register_gate(spec);
    view.register_gate(portal_gate(
        10,
        "minecraft:overworld",
        "minecraft:the_nether",
    ));

    let crossing = view
        .detect_crossing("minecraft:overworld", [0.0, 64.0, 0.6], [0.0, 64.0, -0.4])
        .expect("end gate crossing");
    assert_eq!(crossing.gate_id, 9);
    assert!(crossing.one_way);
    assert_eq!(crossing.position, END_PORTAL_PLATFORM_LANDING);
    assert_eq!(crossing.position, [100.5, 49.0, 0.5]);
    assert_eq!(crossing.target_dim, "minecraft:the_end");
    // Immediate removal — the registry no longer holds the gate and
    // no return gate was ever registered.
    assert!(!view.contains_gate(9));
    assert_eq!(view.len(), 1);
    assert!(view.contains_gate(10));

    // Re-walking the same segment cannot re-fire gate 9; only the
    // still-registered nether gate (same plane) can answer.
    let again = view
        .detect_crossing("minecraft:overworld", [0.0, 64.0, 0.6], [0.0, 64.0, -0.4])
        .expect("nether gate still answers");
    assert_eq!(again.gate_id, 10);
    assert!(!again.one_way);
}

/// `is_end_one_way_gate` keys on `target_dim` alone: an End→overworld
/// return gate (were one ever registered) and ordinary dimension
/// pairs are two-way.
#[test]
pub(in crate::window) fn portal_world_view_one_way_predicate_is_target_dim_only() {
    assert!(is_end_one_way_gate(&portal_gate(
        1,
        "minecraft:overworld",
        "minecraft:the_end"
    )));
    assert!(!is_end_one_way_gate(&portal_gate(
        2,
        "minecraft:the_end",
        "minecraft:overworld"
    )));
    assert!(!is_end_one_way_gate(&portal_gate(
        3,
        "minecraft:overworld",
        "minecraft:the_nether"
    )));
}

/// The `banner` arm no longer swallows `patterns` in a `..`: every layer it
/// cannot draw is counted, so the gap is observable (and closeable) rather
/// than silent. The mesh side lives in `client-port/src/ber_instancing.rs`,
/// which the extended Banner state has to grow a layer field for.
#[test]
pub(in crate::window) fn banner_pattern_layers_are_counted_not_silently_dropped() {
    use megu_client::world::{BlockEntityVisualSnapshot as S, BlockEntityVisualState as V};

    let snapshot = S::Banner {
        rotation: 3,
        wall: false,
        patterns: vec![
            ("minecraft:stripe_bottom".to_owned(), 2),
            ("minecraft:cross".to_owned(), 5),
        ],
    };
    let inputs = BerVisualInputs {
        snapshot: Some(&snapshot),
        beacon_yaw_rad: 0.0,
        sign_hanging: false,
    };
    let identity = &mut |_: [i32; 3], target: f32| target;

    let before = banner_pattern_layers_unrendered();
    let state = animated_ber_state(
        V::Banner {
            base_color: 4,
            pattern_count: 2,
        },
        [0, 64, 0],
        0.0,
        &inputs,
        identity,
    );
    match state {
        Some(VanillaBerExtendedState::BannerPatterns {
            wall: false,
            patterns,
            ..
        }) => {
            assert_eq!(
                patterns.layers().len(),
                2,
                "both pattern layers must reach BannerPatterns BER state"
            );
        }
        other => panic!("expected BannerPatterns with 2 layers, got {other:?}"),
    }
    assert_eq!(
        banner_pattern_layers_unrendered() - before,
        0,
        "patterned banners must no longer drop pattern layers"
    );

    // A plain banner adds nothing.
    let plain = S::Banner {
        rotation: 0,
        wall: true,
        patterns: Vec::new(),
    };
    let plain_inputs = BerVisualInputs {
        snapshot: Some(&plain),
        beacon_yaw_rad: 0.0,
        sign_hanging: false,
    };
    let before_plain = banner_pattern_layers_unrendered();
    let _ = animated_ber_state(
        V::Banner {
            base_color: 0,
            pattern_count: 0,
        },
        [0, 64, 0],
        0.0,
        &plain_inputs,
        identity,
    );
    assert_eq!(banner_pattern_layers_unrendered() - before_plain, 0);
}

/// A minimized Windows window reports `0x0`; the extent must still be
/// recorded, because `render_viewport` reads it to skip the zero-sized
/// swapchain. Keeping the last non-zero size (the old early return) left
/// the present gate blind and the frame acquired a `0x0` surface.
#[test]
pub(in crate::window) fn zero_extent_resize_is_recorded_but_never_configured() {
    let mut size = PhysicalSize::new(1280, 720);
    assert!(!record_window_extent(&mut size, PhysicalSize::new(0, 0)));
    assert_eq!((size.width, size.height), (0, 0));
    assert!(!extent_is_presentable(size));

    // A single collapsed axis is just as unconfigurable.
    assert!(!record_window_extent(&mut size, PhysicalSize::new(1280, 0)));
    assert_eq!((size.width, size.height), (1280, 0));

    // Restoring the window records and configures the real extent.
    assert!(record_window_extent(
        &mut size,
        PhysicalSize::new(1920, 1080)
    ));
    assert_eq!((size.width, size.height), (1920, 1080));
    assert!(extent_is_presentable(size));
}

/// `F3 + T` is vanilla `reloadResourcePacks`: a pack that ships its own
/// `font/ascii.png` or `font/default.json` must re-bake the glyph atlas on
/// the keybind. Both load latches are what gate the probe, so they must be
/// cleared even when no renderer is live (the probe then defers itself).
#[test]
pub(in crate::window) fn resource_reload_clears_the_font_latches_so_the_pack_rebakes() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.vanilla_ascii_loaded = true;
    app.vanilla_unifont_loaded = true;
    app.reload_vanilla_font_pack();
    assert!(!app.vanilla_ascii_loaded);
    assert!(!app.vanilla_unifont_loaded);
}

/// The catalog is the jar-derived tab split, and every row carries the wire
/// item registry's id — the artifact itself has no id column.
#[test]
pub(in crate::window) fn catalog_comes_from_the_artifact_with_registry_ids() {
    let blocks = registry("minecraft:block");
    let items = registry("minecraft:item");
    assert!(items.len() > 1000, "the item registry is the id source");
    let assets = std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../assets"));
    let artifact = assets.join("vanilla_world_facts_1211.json");
    let dirs = vec![assets];
    let catalog = creative_catalog(&dirs, &blocks, &items);
    // Whichever split produced the rows, the ids come from the wire item
    // registry (the artifact has no id column) and eight rows have no item
    // counterpart at all.
    let resolved = catalog.items().filter(|item| item.item_id > 0).count();
    assert!(
        resolved + 8 >= catalog.len(),
        "{} of {} rows resolved an id",
        resolved,
        catalog.len()
    );
    if !artifact.is_file() {
        // `assets/vanilla_world_facts_1211.json` is a local generator
        // output, so a clean-room checkout takes the documented fallback:
        // one structurally classified row per item registry entry, minus
        // `minecraft:air`, which no tab lists.
        eprintln!(
            "skipped artifact-split pins: {} is a local generator output \
             (run tools/vanilla_world_facts.py --write)",
            artifact.display()
        );
        assert_eq!(
            catalog.len(),
            items.len() - 1,
            "the registry fallback classifies every item but air"
        );
        let apple = catalog
            .items()
            .find(|item| item.name == "minecraft:apple")
            .expect("apple is a catalog row");
        assert_eq!(apple.item_id, creative_item_id("minecraft:apple"));
        assert_eq!(
            catalog.tab_of("minecraft:apple"),
            Some(CreativeTab::FoodDrinks)
        );
        return;
    }
    // The 1.21.1 section lists 1505 rows across 14 registrations; the
    // registry classifier alone produces a different (per-item) split.
    assert!(catalog.len() > 1400, "{} rows", catalog.len());
    // An apple is `Food & Drinks` in the jar's split, with the registry id.
    let apple = catalog
        .tab_items(CreativeTab::FoodDrinks)
        .find(|item| item.name == "minecraft:apple")
        .expect("apple is a food tab row");
    assert_eq!(apple.item_id, creative_item_id("minecraft:apple"));
}

/// The destroy well's shift-click clears every mirrored player slot, and a
/// drop outside the panel is `slot = -1`.
#[test]
pub(in crate::window) fn clear_all_and_drop_emit_the_vanilla_packet_shapes() {
    let (mut app, rx) = creative_app();
    app.dispatch_creative_mouse_actions(vec![CreativeMouseAction::ClearAllInventory]);
    let mut cleared = Vec::new();
    while let Ok(command) = rx.try_recv() {
        match command {
            crate::live_session::WorkerCommand::CreativeModeSlot {
                slot,
                item_id,
                count,
            } => {
                assert_eq!((item_id, count), (0, 0), "cleared slots send no stack");
                cleared.push(slot);
            }
            _ => panic!("unexpected worker command while clearing creative inventory"),
        }
    }
    let expected: Vec<i16> = (CREATIVE_FIRST_SLOT..=CREATIVE_LAST_SLOT).collect();
    assert_eq!(cleared, expected);

    app.dispatch_creative_mouse_actions(vec![CreativeMouseAction::DropCarried {
        stack: Some(CreativeItem {
            item_id: creative_item_id("minecraft:stone"),
            name: "minecraft:stone".into(),
            count: 64,
        }),
    }]);
    assert!(matches!(
        rx.try_recv(),
        Ok(crate::live_session::WorkerCommand::CreativeModeSlot {
            slot: -1,
            count: 64,
            ..
        })
    ));
}

/// `LoomMenu.slotsChanged` only lights the pattern grid while both the
/// banner and the dye are placed, so the client list has to clear instead of
/// keeping the shapes it offered a moment ago.
#[test]
pub(in crate::window) fn loom_patterns_clear_when_the_banner_or_dye_is_missing() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    let schema = menu_schema(18).expect("loom menu schema");
    let mut screen = ContainerScreenState::new(schema, 2, 1, "Loom".to_owned());
    screen.set_loom_patterns(vec!["minecraft:creeper".to_owned()]);
    screen.set_slot(0, UiItemStack::new(workstation_item_id("minecraft:white_banner"), 1));
    app.container_screen = Some(screen);
    app.workstation_selector_signature = None;
    app.sync_workstation_selector_lists();
    assert!(
        app.container_screen
            .as_ref()
            .expect("loom stays open")
            .loom_patterns
            .is_empty(),
        "a banner with no dye offers no pattern"
    );

    // A banner and a dye with no pattern item offer `no_item_required`,
    // which is the catalog's own answer for this host.
    if let Some(screen) = app.container_screen.as_mut() {
        screen.set_slot(1, UiItemStack::new(workstation_item_id("minecraft:white_dye"), 1));
    }
    app.sync_workstation_selector_lists();
    let catalog = crate::live_session::banner_pattern_catalog(&app.session_paths);
    let offered = &app
        .container_screen
        .as_ref()
        .expect("loom stays open")
        .loom_patterns;
    if catalog.is_loaded() {
        assert_eq!(
            *offered,
            catalog.expanded_members("no_item_required"),
            "the loom offers the tag's members in tag-file order"
        );
    } else {
        assert!(offered.is_empty(), "no data path, nothing invented");
    }
}

#[test]
pub(in crate::window) fn claims_mirror_applies_s2c_batches_and_metadata_into_claims_ui() {
    use megu_proto::claims_wire::{
        ClaimsS2cMessage, ClaimsUiMetadata, ClaimsWireBatch, ClaimsWireCell, ClaimsWireEntry,
        WireCostPreview, WireOwnerKind, WireRosterEntry, CLAIM_PERM_BUILD,
        CLAIM_PERM_CONTAINERS,
    };
    let mut mirror = ClaimsMirrorState::default();
    let batch = ClaimsWireBatch::new(
        0,
        1,
        "minecraft:overworld",
        vec![
            ClaimsWireEntry {
                cx: 2,
                cz: -3,
                state: Some(ClaimsWireCell {
                    owner_kind: WireOwnerKind::Player,
                    owner_id: "uuid-self".to_owned(),
                    sub_claim: "main".to_owned(),
                    forceloaded: true,
                    color_rgb: 0x3E9E4A,
                }),
            },
            ClaimsWireEntry {
                cx: 3,
                cz: -3,
                state: Some(ClaimsWireCell {
                    owner_kind: WireOwnerKind::Server,
                    owner_id: String::new(),
                    sub_claim: "main".to_owned(),
                    forceloaded: false,
                    color_rgb: 0x9460C8,
                }),
            },
        ],
    );
    assert!(mirror.apply(&ClaimsS2cMessage::ChunkBatch(batch), "uuid-self"));
    let mut meta = ClaimsUiMetadata::new(
        "minecraft:overworld",
        1,
        64,
        1,
        WireCostPreview::Points(100),
    );
    meta.roster.push(WireRosterEntry {
        uuid: "uuid-friend".to_owned(),
        name: "Bob".to_owned(),
        online: true,
        perm_bits: CLAIM_PERM_BUILD | CLAIM_PERM_CONTAINERS,
    });
    assert!(mirror.apply(&ClaimsS2cMessage::UiMetadata(meta), "uuid-self"));

    let mut ui = ClaimsUiState::new();
    mirror.apply_to(&mut ui);
    assert_eq!(ui.dimension, "minecraft:overworld");
    assert_eq!(ui.claims_used, 1);
    assert_eq!(ui.claims_max, 64);
    assert_eq!(ui.state_at(2, -3), ChunkClaimState::OwnedBySelf);
    assert_eq!(ui.state_at(3, -3), ChunkClaimState::SpawnProtected);
    assert_eq!(ui.known_players.len(), 1);
    assert!(ui.known_players[0].permissions.build);
    assert!(ui.known_players[0].permissions.containers);
    assert!(!ui.known_players[0].permissions.explosions);
}

#[test]
pub(in crate::window) fn claims_ui_action_maps_every_variant_to_wire_c2s_action() {
    assert_eq!(
        claims_ui_action_to_wire(&ClaimsUiAction::ClaimChunk { cx: 4, cz: -5 }),
        Some(ClaimsClientAction::ClaimChunk { cx: 4, cz: -5 })
    );
    assert_eq!(
        claims_ui_action_to_wire(&ClaimsUiAction::UnclaimChunk { cx: 4, cz: -5 }),
        Some(ClaimsClientAction::UnclaimChunk { cx: 4, cz: -5 })
    );
    assert_eq!(
        claims_ui_action_to_wire(&ClaimsUiAction::SetPlayerPermission {
            player_uuid: "uuid-bob".to_owned(),
            permission: megu_ui::claims_ui::ClaimPermission::Redstone,
            allowed: true,
        }),
        Some(ClaimsClientAction::SetPlayerPermission {
            player_uuid: "uuid-bob".to_owned(),
            permission_index: 3,
            allowed: true,
        })
    );
    assert_eq!(
        claims_ui_action_to_wire(&ClaimsUiAction::RevokePlayer {
            player_uuid: "uuid-bob".to_owned(),
        }),
        Some(ClaimsClientAction::RevokePlayer {
            player_uuid: "uuid-bob".to_owned(),
        })
    );
    assert_eq!(claims_ui_action_to_wire(&ClaimsUiAction::Close), None);
}
