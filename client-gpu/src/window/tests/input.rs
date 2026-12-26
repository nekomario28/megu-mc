// SPDX-License-Identifier: LGPL-3.0-or-later
//! Input and movement tests: rebinding, mouse/scroll routing, camera/FOV and world interaction.

use super::*;

/// The ghost-key regression.
///
/// `remap_bound_key` used to end in `.unwrap_or(code)`, so a player who
/// moved `key.forward` from `W` to `I` still walked forward on `W`, and an
/// action bound to `Not Bound` still fired on its old default key. Dispatch
/// now resolves the physical input against the binding model, which answers
/// *nothing* for a rebound-away key.
#[test]
pub(in crate::window) fn rebinding_forward_leaves_no_ghost_key_behind() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.persisted_settings = ClientSettings::default();
    app.persisted_settings
        .set_action_binding(VanillaAction::Forward, "KeyI");
    let on_i = BoundInputs::resolve_interactive(&app.persisted_settings, "KeyI");
    let on_w = BoundInputs::resolve_interactive(&app.persisted_settings, "KeyW");
    assert!(on_i.has(VanillaAction::Forward));
    assert!(!on_w.has(VanillaAction::Forward));
    assert!(
        on_w.is_empty(),
        "`W` drives nothing once `key.forward` moved to `I`"
    );

    app.apply_bound_gameplay("KeyI", &on_i, true);
    assert!(app.keys.forward, "the new binding still walks forward");
    // The dead key cannot press *or* release the movement axis.
    app.apply_bound_gameplay("KeyW", &on_w, false);
    assert!(app.keys.forward, "the ghost key must not release forward");
    app.apply_bound_gameplay("KeyW", &on_w, true);
    assert!(app.keys.forward, "the ghost key must not press forward");
    app.apply_bound_gameplay("KeyI", &on_i, false);
    assert!(!app.keys.forward);
}

/// `Unbound` is a real binding (`Not Bound` in the Controls list): it fires
/// nowhere, and its old default key stops answering.
#[test]
pub(in crate::window) fn unbound_action_fires_on_no_key_at_all() {
    use megu_client::settings::UNBOUND_INPUT;
    let mut ui = UiState::new();
    assert!(ui.unbind_key("key.jump"));
    let unbound = ui_to_client_settings(&ui.settings, &ClientSettings::default());
    assert_eq!(
        unbound.action_binding(VanillaAction::Jump),
        UNBOUND_INPUT,
        "unbinding writes the model, not just the row"
    );
    let on_space = BoundInputs::resolve_interactive(&unbound, "Space");
    assert!(!on_space.has(VanillaAction::Jump));
    assert!(on_space.is_empty());

    let mut app = GpuApp::new(GpuCliConfig::default());
    app.persisted_settings = unbound;
    app.apply_bound_gameplay("Space", &on_space, true);
    assert!(!app.keys.up, "the old jump key must be dead");
}

/// `key.command` is the player's slot, not a hard-coded `/`, and it is the
/// only one of the two chat surfaces that prefills the slash.
#[test]
pub(in crate::window) fn rebinding_command_moves_the_slash_prefill_off_its_default_key() {
    let mut settings = ClientSettings::default();
    settings.set_action_binding(VanillaAction::Command, "KeyH");
    settings.set_action_binding(VanillaAction::Zoom, "Slash");

    let mut app = surface_app(settings);
    press_surface(&mut app, "KeyH");
    assert_eq!(
        app.chat_bar.as_ref().map(|bar| bar.text()),
        Some("/"),
        "the rebound `key.command` pre-fills the command prefix"
    );

    app.chat_bar = None;
    press_surface(&mut app, "Slash");
    assert!(app.chat_bar.is_none(), "`/` is no longer `key.command`");
}

/// `key.togglePerspective` is the player's slot, not a hard-coded `F5`.
#[test]
pub(in crate::window) fn rebinding_camera_toggle_moves_the_perspective_cycle_off_f5() {
    let mut settings = ClientSettings::default();
    settings.set_action_binding(VanillaAction::CameraToggle, "KeyJ");
    settings.set_action_binding(VanillaAction::Advancements, "F5");

    let mut app = surface_app(settings);
    assert_eq!(app.camera_controller.mode(), CameraMode::FirstPerson);
    press_surface(&mut app, "KeyJ");
    assert_eq!(
        app.camera_controller.mode(),
        CameraMode::ThirdPersonBack,
        "the rebound `key.togglePerspective` cycles the camera"
    );

    press_surface(&mut app, "F5");
    assert_eq!(
        app.camera_controller.mode(),
        CameraMode::ThirdPersonBack,
        "`F5` no longer cycles the camera"
    );
}

/// The held map is staged from the scene-frame path, not from a settings
/// apply.
///
/// `GpuRenderer::take_map_stages` drains the staged batches every time the
/// world pass and the viewmodel pass record, so a map staged only by
/// `apply_settings` survived exactly one frame after a settings change and
/// then vanished. The projection is pure, so it is also pinned
/// behaviourally below.
#[test]
pub(in crate::window) fn the_scene_frame_stages_the_held_map() {
    let frame_src = include_str!("../frame.rs");
    let scene = frame_src
        .find("fn stage_live_scene_assets(")
        .expect("the scene-frame staging entry point must exist");
    let tail = &frame_src[scene..];
    assert!(
        tail.contains("stage_live_held_map("),
        "the scene frame must re-stage the live maps every time it renders"
    );
    let settings_src = include_str!("../settings.rs");
    let apply = settings_src
        .find("pub fn apply_settings(&mut self, settings: &UiSettings)")
        .expect("apply_settings must be locatable");
    let apply_tail = &settings_src[apply..];
    let apply_end = apply_tail
        .find("fn cursor_grab_order")
        .expect("the apply_settings tail must be locatable");
    assert!(
        !apply_tail[..apply_end].contains("stage_live_held_map("),
        "a settings apply must not be the only thing that stages a held map"
    );
}

/// Mouse buttons name an `InputBinding` exactly like keys do, so
/// rebinding `key.attack` to `Mouse4` moves the attack and a mouse button
/// bound to `key.drop` drops.
#[test]
pub(in crate::window) fn mouse_buttons_resolve_through_the_canonical_input_binding() {
    use megu_client::settings::InputBinding;
    assert_eq!(InputBinding::parse("Mouse4").as_str(), "Mouse4");
    assert_eq!(
        InputBinding::parse("key.mouse.4").as_str(),
        "Mouse4",
        "the vanilla `options.txt` spelling normalizes to the same binding"
    );
    assert_eq!(mouse_button_input_name(MouseButton::Back), "Mouse4");
    assert_eq!(mouse_button_input_name(MouseButton::Forward), "Mouse5");

    let mut settings = ClientSettings::default();
    settings.set_action_binding(VanillaAction::Attack, "Mouse4");
    settings.set_action_binding(VanillaAction::Drop, "Mouse5");
    let on_back =
        BoundInputs::resolve_interactive(&settings, mouse_button_input_name(MouseButton::Back));
    assert!(on_back.has(VanillaAction::Attack));
    assert!(!on_back.has(VanillaAction::UseItem));
    let on_left =
        BoundInputs::resolve_interactive(&settings, mouse_button_input_name(MouseButton::Left));
    assert!(
        on_left.is_empty(),
        "the left button attacks nothing once `key.attack` moved"
    );

    let on_forward = BoundInputs::resolve_interactive(
        &settings,
        mouse_button_input_name(MouseButton::Forward),
    );
    let mut router = WindowInputRouter::default();
    assert_eq!(
        router.route_bound_event(&on_forward, ElementState::Pressed, false),
        vec![WindowInputEvent::DropItem {
            entire_stack: false
        }]
    );
    assert_eq!(
        router.route_bound_event(&on_forward, ElementState::Pressed, true),
        vec![WindowInputEvent::DropItem { entire_stack: true }],
        "Control is a modifier, never the sprint binding"
    );
    assert_eq!(
        router.route_bound_event(&on_forward, ElementState::Released, false),
        Vec::new(),
        "a released button drops nothing"
    );
}

/// A rebind must not leave a physically-held key latched.
///
/// Once `key.forward` moves off `W`, a `W` release resolves to nothing, so
/// `keys.forward` would stay set forever. `SettingsChanged` compares the
/// model's own canonical binding rendering and drops the held input — this
/// pins both halves: the fingerprint moves, and the clear really clears.
#[test]
pub(in crate::window) fn a_rebind_changes_the_binding_fingerprint_and_releases_held_input() {
    let base = ClientSettings::default();
    let mut moved = base.clone();
    moved.set_action_binding(VanillaAction::Forward, "KeyI");
    assert_ne!(
        base.options_txt_key_binds(),
        moved.options_txt_key_binds(),
        "the detector must see the rebind"
    );

    let mut app = GpuApp::new(GpuCliConfig::default());
    app.persisted_settings = moved;
    app.keys.forward = true;
    app.keys.sprint = true;
    app.keys.down = true;
    app.clear_gameplay_controls();
    assert!(!app.keys.forward);
    assert!(!app.keys.sprint);
    assert!(!app.keys.down);
}

/// A registered mod `KeyMapping` shows up as a row *and* fires on its
/// declared default, because the default joins the binding model.
#[test]
pub(in crate::window) fn registered_mod_keybinds_appear_and_dispatch_on_their_default() {
    use megu_ui::qol_helpers::{KeybindContext, ModKeybindDescriptor};
    let descriptors = vec![ModKeybindDescriptor {
        mod_id: "zzzmod".to_owned(),
        translation_key: "key.zzzmod.toggle_jetpack".to_owned(),
        category_key: "key.categories.zzzmod".to_owned(),
        default_key: "KeyG".to_owned(),
        context: KeybindContext::InGame,
    }];
    let mut ui = UiState::new();
    register_mod_keybind_defaults(&mut ui.settings, &descriptors);
    ui.register_mod_keybinds(&descriptors);
    ui.sync_keybind_rows();
    assert!(ui
        .keybind_row_order()
        .iter()
        .any(|id| id == "key.zzzmod.toggle_jetpack"));

    let bound = ui_to_client_settings(&ui.settings, &ClientSettings::default());
    assert_eq!(
        bound.extra_binding("key.zzzmod.toggle_jetpack"),
        Some("KeyG")
    );
    let on_g = BoundInputs::resolve_interactive(&bound, "KeyG");
    assert_eq!(
        on_g.mod_actions().collect::<Vec<_>>(),
        vec![("key.zzzmod.toggle_jetpack", "zzzmod")]
    );
    // A mod `KeyMapping` has no vanilla action behind it.
    assert!(!on_g.has(VanillaAction::Forward));
}

#[test]
pub(in crate::window) fn held_tool_components_drive_warning_and_final_use_guard() {
    let (_tx, incoming) = std::sync::mpsc::sync_channel(1);
    let (outgoing, _rx) = std::sync::mpsc::sync_channel(1);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.player_inventory.insert(
        36,
        megu_client::protocol::ItemStackComponents {
            count: 1,
            item_id: 1,
            added: vec![
                megu_client::protocol::ItemComponentPatch {
                    type_id: 2,
                    data: vec![10],
                },
                megu_client::protocol::ItemComponentPatch {
                    type_id: 3,
                    data: vec![9],
                },
            ],
            removed: Vec::new(),
        },
    );
    let (damage, max_damage) =
        held_tool_durability(&live, LiveSession::MAIN_HAND).expect("durability components");
    assert_eq!(
        check_tool_durability_warning(damage, max_damage, 10, false),
        ToolDurability::LowWarning { remaining: 1 }
    );
    assert_eq!(
        check_tool_durability_warning(damage, max_damage, 10, true),
        ToolDurability::BlockLastUse
    );
}

/// Grabbed in-game clicks dispatch the vanilla crosshair order:
/// entity-nearer-than-block -> `interact` attack/`interact_at`, then
/// `swing`; air right-click falls back to `use_item`.
#[test]
pub(in crate::window) fn grabbed_world_clicks_dispatch_attack_and_interact() {
    use crate::live_session::WorkerCommand;
    use megu_client::protocol::{ClientPlayEvent, DimensionMeta, PlayEvent};

    let (tx, incoming) = std::sync::mpsc::sync_channel(8);
    let (outgoing, rx) = std::sync::mpsc::sync_channel(16);
    let _ = tx;
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.status = SessionStatus::Playing;
    live.apply_event(ClientPlayEvent::Play(PlayEvent::JoinGame {
        entity_id: 11,
        dimension: DimensionMeta::default(),
        hardcore: false,
        game_mode: 0,
    }))
    .unwrap();
    live.pose = Some(PlayerPose {
        feet: [0.0, 64.0, 0.0],
        yaw: 0.0,
        pitch: 0.0,
    });
    live.apply_event(ClientPlayEvent::Play(PlayEvent::AddEntity {
        eid: 42,
        uuid: [3; 16],
        entity_type: 124,
        x: 0.0,
        y: 64.0,
        z: 3.0,
        pitch: 0.0,
        yaw: 0.0,
        head_yaw: 0.0,
        data: 0,
        vx: 0.0,
        vy: 0.0,
        vz: 0.0,
    }))
    .unwrap();
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.attach_live(live);
    app.ui.navigate(Screen::InGameHud);

    // Left click on the entity ahead: attack + swing.
    app.world_mouse_input(ElementState::Pressed, MouseButton::Left);
    // Right click on it: interact_at (hit position) + swing.
    app.world_mouse_input(ElementState::Pressed, MouseButton::Right);

    let mut commands = Vec::new();
    while let Ok(cmd) = rx.try_recv() {
        commands.push(cmd);
    }
    assert!(
        commands.iter().any(|c| matches!(
            c,
            WorkerCommand::Interact {
                target: 42,
                action: 1,
                ..
            }
        )),
        "left click on an entity must enqueue attack"
    );
    assert!(commands.iter().any(|c| matches!(
        c,
        WorkerCommand::Interact {
            target: 42,
            action: 2,
            at: Some(_),
            ..
        }
    )));
    assert_eq!(
        commands
            .iter()
            .filter(|c| matches!(c, WorkerCommand::Swing { hand: 0 }))
            .count(),
        2,
        "each click pairs with a main-hand swing"
    );

    // Off-entity right click on air falls back to `use_item`.
    app.live
        .as_mut()
        .unwrap()
        .apply_event(ClientPlayEvent::Play(PlayEvent::RemoveEntities {
            eids: vec![42],
        }))
        .unwrap();
    app.world_mouse_input(ElementState::Pressed, MouseButton::Right);
    let mut commands = Vec::new();
    while let Ok(cmd) = rx.try_recv() {
        commands.push(cmd);
    }
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, WorkerCommand::UseItem { .. })),
        "air right-click must enqueue use_item"
    );

    // Dead players send nothing.
    app.live
        .as_mut()
        .unwrap()
        .apply_event(ClientPlayEvent::Play(PlayEvent::SetHealth {
            health: 0.0,
            food: 20,
            saturation: 5.0,
        }))
        .unwrap();
    app.world_mouse_input(ElementState::Pressed, MouseButton::Right);
    assert!(
        rx.try_recv().is_err(),
        "dead player input must not reach the wire"
    );
}

#[test]
pub(in crate::window) fn gui_physical_input_survives_gameplay_control_clearing() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.update_gui_key(KeyCode::ShiftLeft, ElementState::Pressed);
    app.update_gui_key(KeyCode::ShiftRight, ElementState::Pressed);
    app.update_gui_key(KeyCode::ControlLeft, ElementState::Pressed);
    app.gui_left_held = true;
    app.gui_right_held = true;
    app.clear_gameplay_controls();
    assert_ne!(app.gui_modifiers & 3, 0);
    assert_ne!(app.gui_modifiers & 12, 0);
    assert!(app.gui_left_held && app.gui_right_held);
    app.update_gui_key(KeyCode::ShiftLeft, ElementState::Released);
    assert_ne!(app.gui_modifiers & 3, 0);
    app.update_gui_key(KeyCode::ShiftRight, ElementState::Released);
    assert_eq!(app.gui_modifiers & 3, 0);
}

#[test]
pub(in crate::window) fn modal_does_not_feed_camera_height_into_physics() {
    use megu_client::protocol::{ClientPlayEvent, PlayEvent, TeleportSync};
    let mut live = LiveSession::offline_with_null_audio();
    live.status = SessionStatus::Playing;
    live.apply_event(ClientPlayEvent::Play(PlayEvent::Teleport(TeleportSync {
        x: 0.0,
        y: 64.0,
        z: 0.0,
        yaw: 0.0,
        pitch: 0.0,
        flags: 0,
        teleport_id: 1,
    })))
    .unwrap();
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.attach_live(live);
    app.camera.position = [0.0, 65.27, 0.0];
    app.advance_frame_movement(0.01, true);
    let feet = app.live.as_ref().unwrap().pose.unwrap().feet;
    assert!(
        (feet[1] - 64.0).abs() < 0.01,
        "modal changed simulation feet: {feet:?}"
    );
}

/// The grab policy is seeded from live compositor detection and the
/// focus/pointer transitions gate re-arming exactly like the
/// `Focused`/`CursorEntered` event arms do.
#[test]
pub(in crate::window) fn tiling_grab_policy_tracks_focus_and_pointer_for_rearm() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    assert_eq!(
        app.tiling_grab_policy.compositor(),
        crate::linux_desktop::detect_compositor_from_env()
    );
    assert!(!app.tiling_grab_policy.should_grab());

    // Pointer entry while focused arms the request; focus loss
    // releases it; focus gain re-arms only while the pointer is
    // still inside, and pointer exit releases again.
    app.tiling_grab_policy.pointer_entered();
    assert!(app.tiling_grab_policy.request_grab());
    app.tiling_grab_policy.focus_lost();
    assert!(!app.tiling_grab_policy.request_grab());
    app.tiling_grab_policy.focus_gained();
    assert!(app.tiling_grab_policy.request_grab());
    app.tiling_grab_policy.pointer_left();
    assert!(!app.tiling_grab_policy.request_grab());
}

/// Vanilla `LevelRenderer.renderLevel`'s entity loop (`gex.a`) plus the
/// `LocalPlayer` visibility rule (`ffy.g`/`ffy.i`): the camera-attached
/// entity is skipped while the camera is not detached — a sleeping
/// `LivingEntity` excepted — and the local player draws only while the
/// camera stays attached to it: third person yes, first person no,
/// spectate never.
#[test]
pub(in crate::window) fn local_player_camera_gate_follows_vanilla_detach_rules() {
    use megu_client::protocol::{ClientPlayEvent, DimensionMeta, PlayEvent};
    let mut live = LiveSession::offline_with_null_audio();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::JoinGame {
        entity_id: 7,
        dimension: DimensionMeta::default(),
        hardcore: false,
        game_mode: 0,
    }))
    .unwrap();
    live.pose = Some(PlayerPose {
        feet: [0.5, 64.0, 0.5],
        yaw: 0.0,
        pitch: 0.0,
    });
    live.tick_gameplay_frame(0.05);
    assert!(
        live.entity_render_entries().any(|(eid, ..)| eid == 7),
        "the local player must reach the render entries"
    );

    // First person: the camera sits inside the local player — `gex.a`
    // skips the attached entity, so no self model.
    assert!(!entity_passes_camera_gate(&live, 7, false));
    // Third person (`Camera.isDetached`): the model draws.
    assert!(entity_passes_camera_gate(&live, 7, true));

    // Spectating another entity: `Camera.getEntity` names it, so the
    // local player stays hidden even detached, and the spectated entity
    // itself hides in first person unless it sleeps.
    live.world.camera_entity_id = Some(9);
    assert!(!entity_passes_camera_gate(&live, 7, true));
    assert!(!entity_passes_camera_gate(&live, 7, false));
    assert!(!entity_passes_camera_gate(&live, 9, false));
    assert!(entity_passes_camera_gate(&live, 9, true));
    live.world.camera_entity_id = None;

    // Sleeping is the one attached-entity exception `gex.a` keeps.
    live.set_sleeping(true);
    assert!(entity_passes_camera_gate(&live, 7, false));
    live.set_sleeping(false);
    assert!(!entity_passes_camera_gate(&live, 7, false));
}

/// Phase-1 seamless transfer: the MSP1 channel decoder feeds the
/// transition state machine — a commit starts the eased crossfade and
/// suppresses the blocking loading screen only when its committed
/// dimension matches the live session's.
#[test]
pub(in crate::window) fn seamless_portal_channel_drives_crossfade_and_suppression() {
    use megu_proto::seamless_portal::{
        encode_seamless_portal_packet, PortalPrefetchHint, SeamlessDimCommit,
    };
    let mut app = GpuApp::new(GpuCliConfig::default());
    // The module ships off (pure vanilla), so this test opts in — the
    // gate itself is pinned by
    // `seamless_portals_off_stages_no_portal_passes`.
    app.ui.settings.qol.seamless_portals = true;
    app.attach_live(LiveSession::offline_with_null_audio());
    assert_eq!(
        app.live.as_ref().unwrap().world.dimension.name,
        "minecraft:overworld"
    );

    // Wrong channel and undecodable payloads are handed back.
    assert!(!app.apply_seamless_portal_channel("megu:other", &[]));
    assert!(!app.apply_seamless_portal_channel(SEAMLESS_PORTAL_CHANNEL, b"garbage"));
    assert!(!app.seamless_loading_suppressed());

    let hint = SeamlessPortalPacket::PrefetchHint(PortalPrefetchHint {
        transfer_id: 7,
        target_dim_id: "minecraft:the_nether".into(),
        target_center_chunk: [0, 0],
        prefetch_radius: 1,
        portal_pos: [0.0, 64.0, 0.0],
        target_spawn: [0.0, 64.0, 0.0],
        target_yaw: 0.0,
        target_pitch: 0.0,
        target_sky_rgb: [0.2, 0.05, 0.05],
        target_fog_rgb: [0.3, 0.08, 0.08],
    });
    assert!(app.apply_seamless_portal_channel(
        SEAMLESS_PORTAL_CHANNEL,
        &encode_seamless_portal_packet(&hint),
    ));
    // A committed transfer starts the crossfade and suppresses the
    // loading screen for the live dimension when ids line up.
    let commit = SeamlessPortalPacket::CommitTransfer(SeamlessDimCommit {
        transfer_id: 7,
        target_dim_id: "minecraft:overworld".into(),
        landing_pos: [0.0, 64.0, 0.0],
        landing_vel: [0.0; 3],
        landing_yaw: 0.0,
        landing_pitch: 0.0,
        crossfade_ms: 280,
        keep_momentum: true,
    });
    assert!(app.apply_seamless_portal_channel(
        SEAMLESS_PORTAL_CHANNEL,
        &encode_seamless_portal_packet(&commit),
    ));
    assert!(
        app.seamless_loading_suppressed(),
        "committed dimension matching the live session must suppress loading"
    );
    assert!(app.seamless_portal.blended_sky_and_fog().is_some());

    // The eased crossfade finishes on monotonic advance; suppression
    // stays latched to the committed dimension.
    app.seamless_portal.advance_ms(10_000.0);
    assert!(app.seamless_portal.blended_sky_and_fog().is_none());
    assert!(app.seamless_loading_suppressed());

    // A commit for a different dimension stops suppressing the live
    // session's loading screen.
    let other = SeamlessPortalPacket::CommitTransfer(SeamlessDimCommit {
        target_dim_id: "minecraft:the_nether".into(),
        ..SeamlessDimCommit {
            transfer_id: 8,
            target_dim_id: String::new(),
            landing_pos: [0.0; 3],
            landing_vel: [0.0; 3],
            landing_yaw: 0.0,
            landing_pitch: 0.0,
            crossfade_ms: 0,
            keep_momentum: false,
        }
    });
    assert!(app.apply_seamless_portal_channel(
        SEAMLESS_PORTAL_CHANNEL,
        &encode_seamless_portal_packet(&other),
    ));
    assert!(
        !app.seamless_loading_suppressed(),
        "a dimension id that is not the live session's must not suppress"
    );
}

/// `F3 + P` only pauses a singleplayer session that lost focus; a server
/// session keeps running and an already-paused game is untouched.
#[test]
pub(in crate::window) fn lost_focus_pause_respects_singleplayer_and_toggle() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.attach_live(LiveSession::offline_with_null_audio());
    app.ui.navigate(Screen::InGameHud);
    assert!(app.input_router.debug_chords.pause_on_lost_focus);
    app.pause_for_lost_focus();
    assert!(!app.paused, "multiplayer focus loss must not pause");
    assert_eq!(app.ui.screen, Screen::InGameHud);

    app.input_router.debug_chords.pause_on_lost_focus = false;
    app.pause_for_lost_focus();
    assert!(!app.paused, "F3+P off must never pause on focus loss");
}

#[test]
pub(in crate::window) fn held_item_block_classification_matches_session_list() {
    for name in [
        "minecraft:torch",
        "minecraft:oak_planks",
        "minecraft:diamond",
    ] {
        assert!(viewmodel_held_is_block(name), "{name} should be a block");
    }
    for name in [
        "minecraft:diamond_sword",
        "minecraft:shield",
        "minecraft:bow",
        "minecraft:potion",
        "minecraft:bread",
    ] {
        assert!(!viewmodel_held_is_block(name), "{name} should be flat");
    }
}

/// Vanilla `Camera.getMaxZoom(4.0)`: the third-person camera stops just
/// before the wall face instead of phasing through it, and the
/// `thirdPersonReverse` mirror pulls along the flipped axis rather than
/// negating the distance.
#[test]
pub(in crate::window) fn third_person_camera_clips_before_a_wall_at_two_and_a_half_blocks() {
    let eye = [0.5, 65.62, 0.5];
    let back = [0.0, 0.0, 1.0];
    assert_eq!(
        camera_max_zoom(eye, back, THIRD_PERSON_DISTANCE, |_| false),
        THIRD_PERSON_DISTANCE,
        "open air keeps the full 4-block pull-back"
    );
    // Solid voxels from z = 3 upward: the closest face sits 2.5 blocks
    // behind the eye centre, and the `+0.1` corner probe reaches it first.
    let wall = |cell: [i32; 3]| cell[2] >= 3;
    let clipped = camera_max_zoom(eye, back, THIRD_PERSON_DISTANCE, wall);
    assert!(clipped < 2.5, "sweep must stop before the wall: {clipped}");
    assert!(
        (clipped - 2.4).abs() < 1e-4,
        "corner ray must stop at the wall face: {clipped}"
    );
    // A block behind the sweep must never shorten it.
    assert_eq!(
        camera_max_zoom(eye, back, THIRD_PERSON_DISTANCE, |cell| cell[2] < 0),
        THIRD_PERSON_DISTANCE
    );
    // Degenerate input stays bounded rather than producing NaN.
    assert_eq!(camera_max_zoom(eye, [0.0; 3], 4.0, |_| false), 4.0);
    assert_eq!(camera_max_zoom(eye, back, f32::NAN, |_| false), 0.0);
    assert_eq!(camera_max_zoom([f32::NAN; 3], back, 4.0, |_| false), 0.0);

    let mut controller = CameraController::default();
    let player = Camera {
        position: eye,
        yaw_deg: 0.0,
        pitch_deg: 0.0,
        ..Camera::default()
    };
    // A wall on both sides of the eye so the mirrored front view clips
    // against its own face.
    let walls = |cell: [i32; 3]| cell[2].abs() >= 3;
    assert_eq!(controller.cycle_mode(), CameraMode::ThirdPersonBack);
    assert!(
        (controller.view_camera(&player).position[2] - 4.5).abs() < 1e-4,
        "the world-free view camera keeps the vanilla 4-block offset"
    );
    let clipped_back = controller.clip_view_camera(&player, walls);
    assert!((clipped_back.position[2] - 2.9).abs() < 1e-4);
    // Mirror first, then pull back: the front view lands 2.4 blocks in
    // front of the eye on the same axis, without a negated distance.
    assert_eq!(controller.cycle_mode(), CameraMode::ThirdPersonFront);
    let clipped_front = controller.clip_view_camera(&player, walls);
    assert!((clipped_front.position[2] + 1.9).abs() < 1e-4);
    assert!((clipped_front.pitch_deg + player.pitch_deg).abs() < f32::EPSILON);
}

/// Vanilla `AbstractClientPlayer.getFieldOfViewModifier` rows, in order:
/// normal, sprint (the speed attribute's `+0.3` modifier), speed/slowness,
/// bow draw, scoped spyglass, then the `fovEffectScale` lerp — plus the
/// two `GameRenderer.getFov` terms the modifier does not carry (water/lava
/// and the death zoom) and the per-tick smoothing.
#[test]
pub(in crate::window) fn fov_pipeline_matches_the_vanilla_rows() {
    let rows = [
        ("normal", FovModifierInputs::default(), 1.0f32),
        (
            "sprint",
            FovModifierInputs {
                sprinting: true,
                ..FovModifierInputs::default()
            },
            1.15,
        ),
        (
            "speed",
            FovModifierInputs {
                movement_speed_ratio: 1.2,
                ..FovModifierInputs::default()
            },
            1.1,
        ),
        (
            "slowness",
            FovModifierInputs {
                movement_speed_ratio: 0.85,
                ..FovModifierInputs::default()
            },
            0.925,
        ),
        (
            "bow",
            FovModifierInputs {
                bow_drawn: true,
                bow_draw_ticks: BOW_FOV_DRAW_TICKS,
                ..FovModifierInputs::default()
            },
            0.85,
        ),
        (
            "spyglass",
            FovModifierInputs {
                spyglass_scoped: true,
                flying: true,
                movement_speed_ratio: 1.3,
                sprinting: true,
                bow_drawn: true,
                bow_draw_ticks: BOW_FOV_DRAW_TICKS,
                ..FovModifierInputs::default()
            },
            SPYGLASS_FOV_MODIFIER,
        ),
    ];
    for (row, inputs, expected) in rows {
        let modifier = compute_vanilla_fov_modifier(&inputs);
        assert!(
            (modifier - expected).abs() < 1e-6,
            "{row} row: {modifier} != {expected}"
        );
    }

    // Flying multiplies on top of the speed row (`*1.1`).
    let flying = compute_vanilla_fov_modifier(&FovModifierInputs {
        flying: true,
        ..FovModifierInputs::default()
    });
    assert!((flying - FLYING_FOV_BOOST).abs() < 1e-6);

    // Half-drawn bow sits between the full draw and no draw.
    let half_draw = compute_vanilla_fov_modifier(&FovModifierInputs {
        bow_drawn: true,
        bow_draw_ticks: BOW_FOV_DRAW_TICKS * 0.5,
        ..FovModifierInputs::default()
    });
    assert!(half_draw > 0.85 && half_draw < 1.0);

    // `fovEffectScale` lerps the whole modifier toward 1.0.
    let pinned = compute_vanilla_fov_modifier(&FovModifierInputs {
        movement_speed_ratio: 1.3,
        fov_effect_scale: 0.0,
        ..FovModifierInputs::default()
    });
    assert!((pinned - 1.0).abs() < 1e-6);
    let half_scale = compute_vanilla_fov_modifier(&FovModifierInputs {
        movement_speed_ratio: 1.3,
        fov_effect_scale: 0.5,
        ..FovModifierInputs::default()
    });
    assert!((half_scale - 1.075).abs() < 1e-6);

    // Degenerate numeric inputs stay finite and neutral when no valid
    // gameplay modifier is active. A valid sprint still applies to the
    // neutralized base; the bad attribute row is not a license to drop it.
    let nan = compute_vanilla_fov_modifier(&FovModifierInputs {
        movement_speed_ratio: f32::NAN,
        fov_effect_scale: f32::NAN,
        ..FovModifierInputs::default()
    });
    assert!((nan - 1.0).abs() < 1e-6, "degenerate row: {nan}");
    let sprint_nan_base = compute_vanilla_fov_modifier(&FovModifierInputs {
        movement_speed_ratio: f32::NAN,
        sprinting: true,
        ..FovModifierInputs::default()
    });
    assert!((sprint_nan_base - 1.15).abs() < 1e-6);

    // Water and lava share `GameRenderer.getFov`'s `6/7` pull-in, folded
    // through `fovEffectScale`.
    assert!((vanilla_fluid_fov_modifier(false, 1.0) - 1.0).abs() < 1e-6);
    assert!((vanilla_fluid_fov_modifier(true, 1.0) - WATER_FOV_MODIFIER).abs() < 1e-6);
    assert!((vanilla_fluid_fov_modifier(true, 0.0) - 1.0).abs() < 1e-6);

    // The row fires for `FogType.WATER` and `FogType.LAVA` only; a
    // powder-snow camera fogs without touching the FOV, and a dry camera
    // (or no session) leaves the setting alone.
    assert!(fov_row_submerged(CameraFluid::Water));
    assert!(fov_row_submerged(CameraFluid::Lava));
    assert!(!fov_row_submerged(CameraFluid::PowderSnow));
    assert!(!fov_row_submerged(CameraFluid::None));

    // Death zoom divides by `(1 - 500/(ticks + 500)) * 2 + 1`, i.e. `14/13`
    // at the 20-tick cap.
    assert_eq!(vanilla_death_fov_divisor(0.0), 1.0);
    assert!((vanilla_death_fov_divisor(DEATH_FOV_MAX_TICKS) - 14.0 / 13.0).abs() < 1e-6);

    // `GameRenderer.tick` moves the modifier half-way each tick and
    // `getFov` lerps the last two ticks across the partial tick.
    let mut controller = CameraController::new(70.0, 1.0, 4.0);
    assert_eq!(controller.effective_fov_deg(), 70.0);
    controller.set_fov_environment(FovModifierInputs {
        flying: true,
        ..FovModifierInputs::default()
    });
    for _ in 0..40 {
        controller.tick(GAME_TICK_SECS * 0.5, false);
    }
    assert!((controller.effective_fov_deg() - 77.0).abs() < 1e-3);
    controller.set_fov_environment(FovModifierInputs {
        spyglass_scoped: true,
        ..FovModifierInputs::default()
    });
    for _ in 0..40 {
        controller.tick(GAME_TICK_SECS * 0.5, false);
    }
    assert!(
        (controller.effective_fov_deg() - 7.0).abs() < 1e-3,
        "the scoped spyglass must reach vanilla's 0.1x, not a 10 degree floor"
    );

    let mut drowned = CameraController::new(70.0, 1.0, 4.0);
    drowned.set_fov_environment(FovModifierInputs {
        submerged: true,
        ..FovModifierInputs::default()
    });
    assert!((drowned.effective_fov_deg() - 60.0).abs() < 1e-3);

    let mut dying = CameraController::new(70.0, 1.0, 4.0);
    dying.set_fov_environment(FovModifierInputs {
        death_ticks: DEATH_FOV_MAX_TICKS,
        ..FovModifierInputs::default()
    });
    assert!((dying.effective_fov_deg() - 65.0).abs() < 1e-3);
}

/// Vanilla mouse look: `Options.sensitivity` (`0.5` is the `100 %` the
/// options screen prints) runs through `MouseHandler`'s cube and
/// `Entity.turn`'s `0.15F` per-pixel factor, with the pitch pinned to
/// `±90°`.
#[test]
pub(in crate::window) fn mouse_look_uses_the_vanilla_cubic_curve_and_pitch_limit() {
    assert!((vanilla_mouse_deg_per_px(0.0) - 0.0096).abs() < 1e-7);
    assert!((vanilla_mouse_deg_per_px(0.5) - 0.15).abs() < 1e-7);
    assert!((vanilla_mouse_deg_per_px(1.0) - 0.6144).abs() < 1e-6);
    // Only the `0.0..=1.0` slider domain is meaningful.
    assert_eq!(vanilla_mouse_deg_per_px(2.0), vanilla_mouse_deg_per_px(1.0));

    // `UiSettings::mouse_sensitivity_f32()` feeds the controller, so
    // `100 %` (= `1.0`) is the vanilla option `0.5`.
    let controller = CameraController::new(70.0, 1.0, 4.0);
    assert!((controller.mouse_option() - 0.5).abs() < 1e-6);
    assert!((controller.mouse_deg_per_px() - 0.15).abs() < 1e-6);

    let mut camera = Camera::default();
    let yaw = camera.yaw_deg;
    controller.apply_mouse_look(&mut camera, 10.0, 0.0);
    assert!((camera.yaw_deg - (yaw + 1.5).rem_euclid(360.0)).abs() < 1e-4);
    let pitch = camera.pitch_deg;
    controller.apply_mouse_look(&mut camera, 0.0, 10.0);
    assert!((camera.pitch_deg - (pitch - 1.5)).abs() < 1e-4);
    // Vanilla `Entity.turn` clamps the pitch to `±90`, inclusive.
    controller.apply_mouse_look(&mut camera, 0.0, 10_000.0);
    assert_eq!(camera.pitch_deg, -90.0);
    controller.apply_mouse_look(&mut camera, 0.0, -20_000.0);
    assert_eq!(camera.pitch_deg, 90.0);
    // The view basis stays orthonormal at the pole.
    let up = camera.up_vector();
    assert!((up[0] * up[0] + up[1] * up[1] + up[2] * up[2] - 1.0).abs() < 1e-5);
    assert!(camera.forward_vector()[1] > 0.999);
}

/// Vanilla `GameRenderer.bobHurt`: `sin(f⁴ · π) · 14°` rises out of the
/// hit, peaks shortly after, and decays back to zero; a side hit tips the
/// pitch instead of rolling the view.
#[test]
pub(in crate::window) fn bob_hurt_tilt_peaks_and_decays_cleanly() {
    // Zero at the instant of the hit (`f = 1`) and once it ends.
    assert!(compute_hurt_tilt(1.0, 0.0, 0.0, 1.0).roll_rad.abs() < 1e-4);
    assert_eq!(compute_hurt_tilt(0.0, 0.0, 0.0, 1.0), HurtTilt::default());
    let peak_progress = 0.5f32.powf(0.25);
    let peak = compute_hurt_tilt(peak_progress, 0.0, 0.0, 1.0);
    assert!(
        (peak.roll_rad - (-HURT_TILT_PEAK_DEG).to_radians()).abs() < 1e-3,
        "peak roll: {}",
        peak.roll_rad
    );
    assert!(peak.pitch_deg.abs() < 1e-3);
    let rising = compute_hurt_tilt(0.95, 0.0, 0.0, 1.0).roll_rad;
    let falling = compute_hurt_tilt(0.6, 0.0, 0.0, 1.0).roll_rad;
    assert!(peak.roll_rad < rising && rising < 0.0);
    assert!(peak.roll_rad < falling && falling < 0.0);
    // Attack from the side: the tilt becomes a pitch bend, not a roll.
    let side = compute_hurt_tilt(peak_progress, 90.0, 0.0, 1.0);
    assert!(side.roll_rad.abs() < 1e-3, "side roll: {}", side.roll_rad);
    assert!((side.pitch_deg - HURT_TILT_PEAK_DEG).abs() < 1e-3);
    // `damageTiltStrength` scales linearly and 0 disables the effect.
    let half = compute_hurt_tilt(peak_progress, 0.0, 0.0, 0.5);
    assert!((half.roll_rad - peak.roll_rad * 0.5).abs() < 1e-4);
    assert_eq!(
        compute_hurt_tilt(peak_progress, 0.0, 0.0, 0.0),
        HurtTilt::default()
    );
    // Degenerate inputs never reach the camera.
    assert_eq!(
        compute_hurt_tilt(f32::NAN, 0.0, 0.0, 1.0),
        HurtTilt::default()
    );
    assert_eq!(compute_hurt_tilt(-1.0, 0.0, 0.0, 1.0), HurtTilt::default());
    assert_eq!(
        compute_hurt_tilt(peak_progress, 0.0, f32::INFINITY, 1.0),
        HurtTilt::default()
    );
}

#[test]
pub(in crate::window) fn movement_keys_steer_the_vanilla_world_axes() {
    // The whole window seam end to end: the real key set through
    // `advance_frame_movement`, the camera's `yaw + 180` conversion, the
    // physics step and the rendered pose. Vanilla yaw 0 looks at +Z and its
    // right-hand side is -X, so `D` must strafe -X there; the non-cardinal
    // yaws catch a rotation that only agrees on the axes.
    for yaw in [0.0f32, 33.7, 123.4, 216.3] {
        let look = RenderFramePose::look_vector(yaw, 0.0);
        let look = [look[0], look[2]];
        let right = [-look[1], look[0]];
        for (label, keys, expected) in [
            (
                "W walks the look axis",
                Keys {
                    forward: true,
                    ..Keys::default()
                },
                look,
            ),
            (
                "S walks against the look axis",
                Keys {
                    back: true,
                    ..Keys::default()
                },
                [-look[0], -look[1]],
            ),
            (
                "D strafes to the camera right",
                Keys {
                    right: true,
                    ..Keys::default()
                },
                right,
            ),
            (
                "A strafes to the camera left",
                Keys {
                    left: true,
                    ..Keys::default()
                },
                [-right[0], -right[1]],
            ),
        ] {
            let moved = held_key_displacement(yaw, keys, 20);
            let length = moved[0].hypot(moved[1]);
            let direction = [moved[0] / length, moved[1] / length];
            assert!(
                (direction[0] - expected[0]).abs() < 0.01
                    && (direction[1] - expected[1]).abs() < 0.01,
                "yaw {yaw}: {label} expects {expected:?}, moved {direction:?}"
            );
        }
    }
}

/// `Options.toggleCrouch` / `toggleSprint`: a press flips the latch, the
/// release is ignored, and the next press flips it back. Hold mode tracks
/// the key directly so the pre-existing behaviour is untouched.
#[test]
pub(in crate::window) fn toggle_crouch_and_toggle_sprint_latch_on_press() {
    // Toggle mode: the press latches the action on...
    let on = latched_key_state(false, true, true);
    assert!(on, "press must latch the action on");
    // ...the release that follows it changes nothing...
    assert!(latched_key_state(on, false, true));
    // ...and the next press flips it back off, then on again.
    let off = latched_key_state(on, true, true);
    assert!(!off);
    assert!(latched_key_state(off, true, true));
    assert!(!latched_key_state(off, false, true));

    // Hold mode: the latch is the key state, so the old behaviour is
    // byte-for-byte what it was.
    assert!(latched_key_state(false, true, false));
    assert!(!latched_key_state(true, false, false));
    assert!(!latched_key_state(false, false, false));
    assert!(latched_key_state(true, true, false));
}

/// All four editing chords share one gate, so no surface can accept one and
/// drop another (`Ctrl+A`/`X` used to be chat-bar only).
#[test]
pub(in crate::window) fn every_editing_chord_shares_one_gate() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.modifiers = ModifiersState::CONTROL;
    app.ui.screen = Screen::InGameHud;
    for code in [KeyCode::KeyA, KeyCode::KeyC, KeyCode::KeyX, KeyCode::KeyV] {
        assert!(
            !app.clipboard_chord(code, ElementState::Pressed),
            "no text surface in raw gameplay"
        );
    }
    app.chat_bar = Some(ZshCommandBar::new());
    for code in [KeyCode::KeyA, KeyCode::KeyC, KeyCode::KeyX, KeyCode::KeyV] {
        assert!(app.clipboard_chord(code, ElementState::Pressed));
    }
    // A bound gameplay key that is not a chord still passes through.
    assert!(!app.clipboard_chord(KeyCode::KeyW, ElementState::Pressed));
    // Release events never count.
    assert!(!app.clipboard_chord(KeyCode::KeyC, ElementState::Released));
}

#[test]
pub(in crate::window) fn resolve_scroll_steps_honors_sensitivity_discrete_and_reversal() {
    let mut accum = 0.0f32;
    // Fractional trackpad delta accumulates until reaching 1 step.
    assert_eq!(resolve_scroll_steps(&mut accum, 0.4, 1.0, false), 0);
    assert_eq!(resolve_scroll_steps(&mut accum, 0.4, 1.0, false), 0);
    assert_eq!(resolve_scroll_steps(&mut accum, 0.4, 1.0, false), 1);

    // Direction reversal clears stale remainder.
    assert_eq!(resolve_scroll_steps(&mut accum, -0.6, 1.0, false), 0);
    assert_eq!(resolve_scroll_steps(&mut accum, -0.6, 1.0, false), -1);

    // Sensitivity scales step magnitude; non-finite falls back to 1.0.
    accum = 0.0;
    assert_eq!(resolve_scroll_steps(&mut accum, 1.0, 3.0, false), 3);
    assert_eq!(resolve_scroll_steps(&mut accum, 1.0, f64::NAN, false), 1);

    // Discrete mode snaps any fractional delta to ±1 before sensitivity.
    accum = 0.0;
    assert_eq!(resolve_scroll_steps(&mut accum, 0.15, 1.0, true), 1);
    assert_eq!(resolve_scroll_steps(&mut accum, -0.05, 2.0, true), -2);
    assert_eq!(resolve_scroll_steps(&mut accum, f64::NAN, 1.0, true), 0);
}

/// Winit's `PixelDelta` is physical; the wheel steps and the menu scroll
/// slots are logical/GUI, so the delta is normalized on both paths.
#[test]
pub(in crate::window) fn hidpi_scroll_deltas_are_normalized_into_logical_units() {
    // One wheel line's worth of physical pixels.
    assert!((scroll_pixels_to_lines(40.0, 1.0) - 1.0).abs() < 1e-9);
    // The same gesture at 200 % display scaling is still one line…
    assert!((scroll_pixels_to_lines(80.0, 2.0) - 1.0).abs() < 1e-9);
    // …and a non-finite scale factor falls back to 100 %.
    assert!((scroll_pixels_to_lines(40.0, f64::NAN) - 1.0).abs() < 1e-9);

    // Menu scroll slots live in GUI units: 80 physical px at scale 4 is
    // 20 GUI px (it used to be 80, four rows instead of one).
    assert!((scroll_pixels_to_gui(80.0, 4) - 20.0).abs() < 1e-6);
    assert!((scroll_pixels_to_gui(80.0, 0) - 80.0).abs() < 1e-6);
    assert_eq!(scroll_pixels_to_gui(f64::NAN, 2), 0.0);
}

#[test]
pub(in crate::window) fn mouse_wheel_hotbar_scroll_cycles_all_nine_slots_and_spectator_speed() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.live = Some(crate::live_session::LiveSession::offline_with_null_audio());

    // Repeated wheel-down steps must cycle 0 -> 1 -> 2 -> ... -> 8 -> 0 through
    // the single live authority, with the UI HUD copy kept in sync.
    for expected in [1usize, 2, 3, 4, 5, 6, 7, 8, 0] {
        app.scroll_hotbar(-1);
        assert_eq!(app.selected_hotbar_slot(), expected);
        assert_eq!(app.ui.hud.selected_slot, expected);
        assert_eq!(app.live.as_ref().unwrap().hud.selected_slot, expected);
    }
    // Wheel-up wraps backwards 0 -> 8 -> 7.
    app.scroll_hotbar(1);
    assert_eq!(app.selected_hotbar_slot(), 8);
    app.scroll_hotbar(1);
    assert_eq!(app.selected_hotbar_slot(), 7);

    // Spectator wheel adjusts flying speed (`±0.005`, clamped `0.0..=0.2`) and
    // leaves the hotbar slot untouched.
    let live = app.live.as_mut().unwrap();
    live.game_mode = crate::live_session::GAME_MODE_SPECTATOR;
    live.player_abilities.flying_speed = 0.05;
    app.scroll_hotbar(2);
    assert_eq!(app.selected_hotbar_slot(), 7);
    assert!((app.live.as_ref().unwrap().player_abilities.flying_speed - 0.06).abs() < 1e-6);
}

#[test]
pub(in crate::window) fn offhand_swing_and_use_never_override_the_mining_main_hand() {
    let mut live = LiveSession::offline_with_null_audio();
    live.swing(LiveSession::OFF_HAND);
    assert_eq!(live.local_swing_hand(), LiveSession::OFF_HAND);
    live.begin_item_use(LiveSession::OFF_HAND, false);
    assert_eq!(
        live.active_item_use_hand(),
        Some(LiveSession::OFF_HAND),
        "the active use records the acting hand inside the session"
    );

    // Mining swings the main hand; no stale window field may keep attributing
    // the shared animation clock to the offhand.
    live.swing(LiveSession::MAIN_HAND);
    assert_eq!(live.local_swing_hand(), LiveSession::MAIN_HAND);

    live.release_item_use();
    assert_eq!(live.active_item_use_hand(), None);
}

#[test]
pub(in crate::window) fn mouse_buttons_and_wire_stacks_map_one_to_one() {
    assert_eq!(
        creative_mouse_button(MouseButton::Left),
        Some(CreativeMouseButton::Left)
    );
    assert_eq!(
        creative_mouse_button(MouseButton::Middle),
        Some(CreativeMouseButton::Middle)
    );
    assert_eq!(creative_mouse_button(MouseButton::Back), None);
    assert_eq!(creative_wire_stack(None), (0, 0));
    assert_eq!(
        creative_wire_stack(Some(&CreativeItem {
            item_id: 7,
            name: "minecraft:stone".into(),
            count: 64,
        })),
        (7, 64)
    );
}

/// The loom grid is four columns wide with four visible rows, so the last
/// scroll row is `len.div_ceil(4) - 4`. The retired hand-written clamp
/// paged by three columns and let a 100-pattern loom scroll to row 30 —
/// past entry 100, i.e. a blank grid with live buttons.
#[test]
pub(in crate::window) fn loom_wheel_scroll_cannot_blank_a_four_column_grid() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    let schema = menu_schema(18).expect("loom menu schema");
    let mut screen = ContainerScreenState::new(schema, 2, 1, "Loom".to_owned());
    screen.set_loom_patterns((0..100).map(|index| format!("minecraft:p{index}")).collect());
    app.container_screen = Some(screen);

    // 100 entries = 25 rows; 4 visible → the last row is 21 (entries 84..=99).
    for _ in 0..64 {
        assert!(app.scroll_container_selector(-1), "the loom consumes the notch");
    }
    let row = app
        .container_screen
        .as_ref()
        .expect("loom stays open")
        .loom_scroll_row;
    assert_eq!(row, 100usize.div_ceil(4) - 4);
    assert!(
        row * 4 < 100,
        "row {row} starts at entry {} and would paint an empty grid",
        row * 4
    );

    // One page of entries never scrolls at all.
    if let Some(screen) = app.container_screen.as_mut() {
        screen.set_loom_patterns((0..10).map(|index| format!("minecraft:p{index}")).collect());
    }
    for _ in 0..8 {
        app.scroll_container_selector(-1);
    }
    assert_eq!(
        app.container_screen
            .as_ref()
            .expect("loom stays open")
            .loom_scroll_row,
        0
    );

    // The stonecutter grid has the same four columns with three visible
    // rows, and clamps on the same `div_ceil(4)` window.
    let schema = menu_schema(24).expect("stonecutter menu schema");
    let mut screen = ContainerScreenState::new(schema, 3, 1, "Stonecutter".to_owned());
    screen.set_stonecutter_recipes(
        (0..100)
            .map(|index| format!("minecraft:r{index}"))
            .collect(),
    );
    app.container_screen = Some(screen);
    for _ in 0..64 {
        app.scroll_container_selector(-1);
    }
    let row = app
        .container_screen
        .as_ref()
        .expect("stonecutter stays open")
        .stonecutter_scroll_row;
    assert_eq!(row, 100usize.div_ceil(4) - 3);
    assert!(row * 4 < 100);
}

/// `GameRenderer.bobView` reaches the render camera only while vanilla
/// `Options.bobView` is on: walking displaces and rolls the derived camera,
/// and turning the option off restores the un-bobbed pose exactly.
#[test]
pub(in crate::window) fn view_bobbing_reaches_the_render_camera_only_while_enabled() {
    use megu_client::protocol::{ClientPlayEvent, DimensionMeta, PlayEvent};

    let mut app = GpuApp::new(GpuCliConfig::default());
    let (_tx, incoming) = std::sync::mpsc::sync_channel(8);
    let (outgoing, _rx) = std::sync::mpsc::sync_channel(8);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.apply_event(ClientPlayEvent::Play(PlayEvent::JoinGame {
        entity_id: 11,
        dimension: DimensionMeta::default(),
        hardcore: false,
        game_mode: 0,
    }))
    .unwrap();
    live.status = SessionStatus::Playing;
    live.pose = Some(PlayerPose {
        feet: [0.5, 64.0, 0.5],
        yaw: 180.0,
        pitch: 0.0,
    });
    // Real solid floor chunk at y=48..64 so `step_local_player_physics`
    // walks on ground (Vanilla `Player.tick` gates `strideDistance` on
    // `onGround`).
    super::window_test_seed_floor_column(&mut live);
    // Five real 20 Hz ticks of a player strafing on the stone floor at yaw
    // 180: tick 0 settles `on_ground`, then ticks 1..5 advance both
    // `Entity.walkDist` and `strideDistance`, which `bobView` reads.
    for _ in 0..5 {
        live.step_local_player_physics(0.05, 0.0, 1.0, false, false, false, 180.0, 0.0)
            .expect("a playing session steps physics and walks");
    }
    app.attach_live(live);
    app.ui.navigate(Screen::InGameHud);

    app.ui.settings.vanilla.view_bobbing = false;
    let level = app.session_view_camera();
    app.ui.settings.vanilla.view_bobbing = true;
    let bob = app.view_bob_offsets();
    let bobbed = app.session_view_camera();

    assert!(
        level.roll_rad.abs() < f32::EPSILON,
        "the un-bobbed camera keeps the raw, un-rolled pose"
    );
    assert!(
        (bobbed.roll_rad - level.roll_rad).abs() > 1.0e-4,
        "bobView rolls the camera: {} vs {}",
        bobbed.roll_rad,
        level.roll_rad
    );
    // `GameRenderer.bobView` transforms the MODEL-VIEW matrix, so applying
    // it to `Camera` (the inverse) must negate roll and pitch.
    assert!(
        ((bobbed.roll_rad - level.roll_rad) + bob.roll_deg.to_radians()).abs() < 1.0e-5,
        "camera roll must negate model-view bobView roll"
    );
    assert!(
        ((bobbed.pitch_deg - level.pitch_deg) + bob.pitch_deg).abs() < 1.0e-4,
        "camera pitch must negate model-view bobView pitch"
    );
    assert!(
        (bobbed.pitch_deg - level.pitch_deg).abs() > 1.0e-4,
        "bobView pitches the camera: {} vs {}",
        bobbed.pitch_deg,
        level.pitch_deg
    );
    let moved = (0..3)
        .map(|axis| (bobbed.position[axis] - level.position[axis]).abs())
        .fold(0.0_f32, f32::max);
    assert!(
        moved > 1.0e-4,
        "bobView translates the camera in view space: {moved}"
    );
    // Off again: the pose is the plain eye position + look, unchanged.
    app.ui.settings.vanilla.view_bobbing = false;
    let again = app.session_view_camera();
    assert!((again.roll_rad - level.roll_rad).abs() < 1.0e-6);
    assert!((again.pitch_deg - level.pitch_deg).abs() < 1.0e-6);
    assert_eq!(again.position, level.position);
}
