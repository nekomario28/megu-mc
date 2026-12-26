// SPDX-License-Identifier: LGPL-3.0-or-later
//! Settings transport tests: option persistence, resource packs, presets and HUD/debug toggles.

use super::*;

/// Lane LT-PURE-VANILLA-QOL-DEFAULTS: the persisted `ClientSettings`
/// defaults and the settings-page `UiSettings` defaults are the same
/// values, entry for entry. The host mirrors one onto the other
/// (`apply_client_settings_to_ui` / `ui_to_client_settings`), and any
/// drift silently resurrects a non-vanilla default — exactly the old
/// `shulker_tooltip_peek` contradiction.
#[test]
pub(in crate::window) fn client_settings_and_ui_settings_defaults_agree_on_every_qol_toggle() {
    let client = ClientSettings::default();
    let mut mirrored = UiSettings::default();
    apply_client_settings_to_ui(&client, &mut mirrored);
    let page = UiSettings::default();

    // Every QoL / enhanced-visual toggle, as `(name, client, ui)`.
    let toggles = [
        (
            "builtin_looking_at_hud",
            client.builtin_looking_at_hud,
            page.qol_looking_at_hud,
        ),
        (
            "inventory_drag_controls",
            client.inventory_drag_controls,
            page.inventory_drag_controls,
        ),
        (
            "builtin_inventory_sort",
            client.builtin_inventory_sort,
            page.qol_inventory_sort,
        ),
        (
            "zsh_command_bar",
            client.zsh_command_bar,
            page.zsh_command_bar,
        ),
        (
            "shaders_enabled",
            client.shaders_enabled,
            page.shader_quick.shaders_enabled,
        ),
        ("dynamic_lights", client.dynamic_lights, page.video.dynamic_lights),
        (
            "comfort_exposure",
            client.comfort_exposure,
            page.video.comfort_exposure,
        ),
        (
            "enchantment_glint",
            client.enchantment_glint,
            page.video.enchantment_glint,
        ),
        (
            "indirect_light_bounce",
            client.indirect_light_bounce,
            page.video.indirect_light_bounce,
        ),
        (
            "directional_shadow_gameplay",
            client.directional_shadow_gameplay,
            page.video.directional_shadow_gameplay,
        ),
        (
            "lazy_catchup_gameplay",
            client.lazy_catchup_gameplay,
            page.video.lazy_catchup_gameplay,
        ),
        (
            "lazy_cave_meshing",
            client.lazy_cave_meshing,
            page.video.lazy_cave_meshing,
        ),
        (
            "compact_debug_hud_enabled",
            client.compact_debug_hud_enabled,
            page.qol.compact_debug_hud.enabled,
        ),
        (
            "prevent_tool_break",
            client.qol.prevent_tool_break,
            page.qol.prevent_tool_break,
        ),
        (
            "retain_chat_on_reconnect",
            client.qol.retain_chat_on_reconnect,
            page.qol.retain_chat_on_reconnect,
        ),
        (
            "recipe_overlay_enabled",
            client.seamless_qol.recipe_overlay_enabled,
            page.qol.recipe_overlay_enabled,
        ),
        (
            "seamless_portals",
            client.seamless_qol.seamless_portals,
            page.qol.seamless_portals,
        ),
        (
            "auto_reconnect",
            client.seamless_qol.auto_reconnect,
            page.qol.auto_reconnect,
        ),
        (
            "auto_replenish",
            client.seamless_qol.auto_replenish,
            page.qol.auto_replenish,
        ),
        (
            "quick_stack_nearby",
            client.seamless_qol.quick_stack_nearby,
            page.qol.quick_stack_nearby,
        ),
        (
            "food_saturation_preview",
            client.seamless_qol.food_saturation_preview,
            page.qol.food_saturation_preview,
        ),
        (
            "shulker_tooltip_peek",
            client.seamless_qol.shulker_tooltip_peek,
            page.qol.shulker_tooltip_peek,
        ),
        (
            "chat_scroll_lock",
            client.seamless_qol.chat_scroll_lock,
            page.qol.chat_scroll_lock,
        ),
        (
            "toast_notifications",
            client.seamless_qol.toast_notifications,
            page.qol.toast_notifications,
        ),
        (
            "directional_audio",
            client.directional_audio,
            page.audio.directional_audio,
        ),
        ("fullscreen", client.fullscreen, page.fullscreen),
        ("mouse_invert_y", client.mouse_invert_y, page.mouse_invert_y),
        ("smooth_lighting", client.smooth_lighting, page.video.smooth_lighting),
        ("entity_shadows", client.entity_shadows, page.video.entity_shadows),
        ("vsync", client.vsync, page.video.vsync),
    ];
    for (name, from_client, on_page) in toggles {
        assert_eq!(
            from_client, on_page,
            "`{name}`: ClientSettings::default() and UiSettings::default() disagree"
        );
    }

    // Integer/threshold toggles carry the same pair of defaults.
    assert_eq!(client.qol.tool_warn_percent, page.qol.tool_warn_percent);
    assert_eq!(client.qol.chat_history_lines, page.qol.chat_history_lines);
    assert_eq!(client.qol.max_concurrent_same_sound, page.audio.max_concurrent_same_sound);
    assert_eq!(
        (client.qol.max_volume_cap * 100.0).round() as u8,
        page.audio.max_volume_cap
    );
    assert_eq!(
        (client.qol.zoom_divisor * 10.0).round() as u16,
        page.zoom_divisor_tenths
    );
    assert_eq!(client.max_fps.unwrap_or(0), page.video.fps_cap);
    assert_eq!(u16::from(client.fov), page.fov_deg);
    assert_eq!(client.mouse_sensitivity_pct, page.mouse_sensitivity_pct);
    assert_eq!(client.view_distance, page.video.view_distance);
    assert_eq!(client.background_fps_limit, page.video.background_fps);

    // The whole mirrored struct is identical to a fresh page state, so a
    // brand-new field cannot silently disagree either.
    assert_eq!(
        mirrored, page,
        "apply_client_settings_to_ui(ClientSettings::default()) must reproduce UiSettings::default()"
    );
}

// -- external shaderpack verdict + renderer notice channel --------------

/// A pack the device refused must not claim the frame.
///
/// The settings path used to publish `external_shader_pack_name` from the
/// *requested* path before the load ran, so a pack that fell back still
/// reported "External Shader Active" and stood the opt-in built-in stellar
/// night sky / hybrid cubic clouds down — the player lost both producers and
/// got the built-in terrain pipeline anyway. The verdict now owns the name.
#[test]
pub(in crate::window) fn a_failed_shaderpack_keeps_the_builtin_producers_armed() {
    let mut visual = VisualStyleSettings {
        stellar_night_sky: true,
        hybrid_cubic_clouds: true,
        ..VisualStyleSettings::default()
    };
    let mut active_pack_name = String::new();
    let notice = GpuApp::publish_external_shader_pack(
        &mut visual,
        &mut active_pack_name,
        Some("/packs/bsl.zip"),
        Some(&ShaderpackAttempt::Fallback {
            notice: "shaderpack \"bsl\" has no gbuffers graphics pass".to_owned(),
        }),
        "",
    );

    assert_eq!(
        notice.as_deref(),
        Some("shaderpack \"bsl\" has no gbuffers graphics pass"),
        "the fallback reason must reach the status line"
    );
    assert!(visual.external_shader_pack_name.is_none());
    assert!(active_pack_name.is_empty());
    assert!(!visual.builtin_shaders_yielded());
    // Exactly the arguments `apply_settings` hands the two producers: the
    // player's toggles survive because no pack claimed the frame.
    assert!(visual.stellar_night_sky && !visual.builtin_shaders_yielded());
    assert!(visual.hybrid_cubic_clouds && !visual.builtin_shaders_yielded());

    // A pack the device accepted is the only thing that claims the frame,
    // and then both built-in producers do stand down.
    let notice = GpuApp::publish_external_shader_pack(
        &mut visual,
        &mut active_pack_name,
        Some("/packs/bsl.zip"),
        Some(&ShaderpackAttempt::Active {
            terrain_pass: "gbuffers_terrain".to_owned(),
            modules_compiled: 3,
        }),
        "",
    );
    assert!(notice.is_none());
    assert_eq!(visual.external_shader_pack_name.as_deref(), Some("bsl.zip"));
    assert_eq!(active_pack_name, "bsl.zip");
    assert!(visual.builtin_shaders_yielded());
    assert!(!(visual.stellar_night_sky && !visual.builtin_shaders_yielded()));

    // An unchanged selection republishes the standing verdict rather than
    // re-deriving a name from the path — that is what keeps a failed pack's
    // "no pack" decision stable across unrelated settings changes.
    let mut failed = VisualStyleSettings::default();
    let mut failed_name = String::new();
    assert!(
        GpuApp::publish_external_shader_pack(
            &mut failed,
            &mut failed_name,
            Some("/packs/bsl.zip"),
            None,
            "",
        )
        .is_none()
    );
    assert!(failed.external_shader_pack_name.is_none());
    assert!(!failed.builtin_shaders_yielded());
}

/// The apply path must offer the pack *before* publishing its identity, and
/// the pre-load assignment must be gone.
///
/// A GPU-less environment cannot build the renderer this seam needs, so the
/// order is pinned in production source: `load_shaderpack` (or the toggle-off)
/// has to come before `publish_external_shader_pack`, and nothing may assign
/// `external_shader_pack_name` from the requested path any more.
#[test]
pub(in crate::window) fn the_shaderpack_identity_is_published_from_the_device_verdict() {
    let production = include_str!("../settings.rs");
    assert!(
        !production.contains("external_pack_name"),
        "the requested pack name must never be derived before the load verdict"
    );
    let apply = production
        .find("pub fn apply_settings(&mut self, settings: &UiSettings)")
        .expect("apply_settings must be locatable");
    let body = &production[apply..];
    let body_end = body
        .find("fn cursor_grab_order")
        .expect("the apply_settings tail must be locatable");
    let body = &body[..body_end];
    let load = body
        .find("load_shaderpack(")
        .expect("apply_settings must offer the pack to the device");
    let publish = body
        .find("publish_external_shader_pack(")
        .expect("apply_settings must publish the verdict");
    assert!(
        load < publish,
        "the load verdict has to exist before the identity is published"
    );
    assert!(
        body.contains("settings.visual.stellar_night_sky && !builtin_shaders_yielded"),
        "the built-in night sky must read the post-verdict gate"
    );
    assert!(
        body.contains("settings.visual.hybrid_cubic_clouds && !builtin_shaders_yielded"),
        "the hybrid cubic clouds must read the post-verdict gate"
    );
}

// -- memoized status-effect rows ---------------------------------------

/// The HUD effect rows are reformatted only when something the painted text
/// depends on moves.
#[test]
pub(in crate::window) fn hud_effect_rows_memoize_until_the_effect_or_locale_moves() {
    use megu_client::protocol::{ClientPlayEvent, DimensionMeta, PlayEvent};

    let mut live = LiveSession::offline_with_null_audio();
    live.status = SessionStatus::Playing;
    live.apply_event(ClientPlayEvent::Play(PlayEvent::JoinGame {
        entity_id: 7,
        dimension: DimensionMeta::default(),
        hardcore: false,
        game_mode: 0,
    }))
    .expect("join game");
    live.apply_event(ClientPlayEvent::Play(PlayEvent::UpdateMobEffect {
        eid: 7,
        effect_id: 2,
        amplifier: 1,
        duration: 220,
        flags: 0x07,
    }))
    .expect("effect add");

    let mut ui = UiState::new();
    let mut cache = HudEffectsCache::default();
    GpuApp::sync_live_hud_effects(&mut ui, &mut cache, &live, None, false);
    assert_eq!(ui.hud.status_effects.len(), 1);
    assert_eq!(ui.hud.active_effects.len(), 1);
    // The id -> name column is the pinned graphics-facts artifact
    // (`assets/vanilla_graphics_facts_1211.json`). A clean-room checkout
    // has only the gitignored local generator output missing, so every id
    // resolves to the documented "unknown" fallback there; the name is
    // therefore pinned when the artifact loaded and the memoization
    // contract below holds in both environments.
    match visual_facts::active().and_then(|facts| facts.effect_name(2)) {
        Some(name) => {
            assert_eq!(name, "haste", "effect id 2 is `MobEffects.HASTE`");
            assert_eq!(ui.hud.status_effects[0].name, name);
        }
        None => {
            eprintln!(
                "skipped effect-name pin: assets/vanilla_graphics_facts_1211.json is a \
                 local generator output (run tools/vanilla_graphics_facts.py --write)"
            );
            assert_eq!(ui.hud.status_effects[0].name, "unknown");
        }
    }
    assert!(
        !ui.hud.status_effects[0].display_name.is_empty(),
        "the row carries a resolved display name"
    );

    // Poison the published rows: an unchanged frame must not re-format
    // them, so the marker has to survive.
    ui.hud.status_effects[0].display_name = "poisoned marker".to_owned();
    GpuApp::sync_live_hud_effects(&mut ui, &mut cache, &live, None, false);
    assert_eq!(
        ui.hud.status_effects[0].display_name, "poisoned marker",
        "an unchanged effect table must not rebuild the rows"
    );

    // A documentedly different amplifier is a rebuild.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::UpdateMobEffect {
        eid: 7,
        effect_id: 2,
        amplifier: 2,
        duration: 220,
        flags: 0x07,
    }))
    .expect("effect amplify");
    GpuApp::sync_live_hud_effects(&mut ui, &mut cache, &live, None, false);
    assert_eq!(ui.hud.status_effects[0].amplifier, 2);
    assert_ne!(
        ui.hud.status_effects[0].display_name, "poisoned marker",
        "an amplifier change must rebuild the localized name"
    );

    // A locale change rebuilds even though the effect table is identical.
    ui.hud.status_effects[0].display_name = "poisoned marker".to_owned();
    let previous_locale = ui.settings.locale;
    ui.settings.locale = if previous_locale == megu_core::i18n::BuiltinLocale::EnUs {
        megu_core::i18n::BuiltinLocale::JaJp
    } else {
        megu_core::i18n::BuiltinLocale::EnUs
    };
    GpuApp::sync_live_hud_effects(&mut ui, &mut cache, &live, None, false);
    assert_ne!(
        ui.hud.status_effects[0].display_name, "poisoned marker",
        "a locale change must rebuild the rows"
    );

    // `hud_replaced` means another owner copied its own rows over these, so
    // the projection has to run even with an unchanged key.
    ui.hud.status_effects[0].display_name = "poisoned marker".to_owned();
    GpuApp::sync_live_hud_effects(&mut ui, &mut cache, &live, None, true);
    assert_ne!(
        ui.hud.status_effects[0].display_name, "poisoned marker",
        "a replaced HudState must be rebuilt from the snapshot"
    );

    // Wither drives the heart style from the effect *ids*, so it repaints
    // the hearts whether or not any row is reformatted.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::UpdateMobEffect {
        eid: 7,
        effect_id: 20,
        amplifier: 0,
        duration: 40,
        flags: 0x07,
    }))
    .expect("wither");
    let before = ui.hud.status_effects.clone();
    GpuApp::sync_live_hud_effects(&mut ui, &mut cache, &live, None, false);
    assert_eq!(
        ui.hud.heart_style,
        megu_ui::state::HeartStyle::Withered,
        "wither repaints the hearts"
    );
    assert_ne!(before, ui.hud.status_effects);
}

/// `extra_keybinds` — every non-legacy vanilla action and every mod
/// `KeyMapping` — round-trips between the persisted model and the UI
/// mirror, and the mod binding dispatches on its own key.
#[test]
pub(in crate::window) fn extra_keybinds_round_trip_between_client_and_ui_settings() {
    let mut client = ClientSettings::default();
    client.set_action_binding(VanillaAction::Attack, "Mouse4");
    client.set_mod_binding("key.zzzmod.toggle_jetpack", "KeyG");

    let mut ui = UiSettings::default();
    apply_client_settings_to_ui(&client, &mut ui);
    assert_eq!(
        ui.extra_keybinds.get("key.attack").map(String::as_str),
        Some("Mouse4")
    );
    assert_eq!(
        ui.extra_keybinds
            .get("key.zzzmod.toggle_jetpack")
            .map(String::as_str),
        Some("KeyG")
    );

    let back = ui_to_client_settings(&ui, &ClientSettings::default());
    assert_eq!(back.action_binding(VanillaAction::Attack), "Mouse4");
    assert_eq!(
        back.extra_binding("key.zzzmod.toggle_jetpack"),
        Some("KeyG")
    );
    let on_g = BoundInputs::resolve_interactive(&back, "KeyG");
    assert_eq!(
        on_g.mod_actions().collect::<Vec<_>>(),
        vec![("key.zzzmod.toggle_jetpack", "zzzmod")]
    );
    // The legacy seventeen keep their own `[keys]` slot — one owner each.
    assert!(!back.extra_keybinds.contains_key("key.forward"));
}

#[test]
pub(in crate::window) fn first_run_options_txt_import_seeds_the_live_settings_model() {
    let dir =
        std::env::temp_dir().join(format!("megu-gpu-options-import-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create game dir");
    std::fs::write(
        dir.join("options.txt"),
        "renderDistance:8\nfov:0.75\nenableVsync:false\nao:0\ninvertYMouse:true\ngamma:0.5\nguiScale:2\nfullscreen:true\n",
    )
    .expect("write vanilla options");
    let app = GpuApp::new(GpuCliConfig {
        game_dir: Some(dir.clone()),
        offline_demo: true,
        ..GpuCliConfig::default()
    });
    assert_eq!(app.persisted_settings.view_distance, 8);
    assert_eq!(app.ui.settings.fov_deg, 90);
    assert!(!app.ui.settings.video.vsync);
    assert!(!app.ui.settings.video.smooth_lighting);
    assert!(app.ui.settings.mouse_invert_y);
    assert_eq!(app.ui.settings.gamma_pct, 150);
    assert_eq!(app.ui.settings.gui_scale, 2);
    assert!(app.ui.settings.fullscreen);
    assert!(!dir.join(megu_client::settings::SETTINGS_FILE_NAME).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// C5: quads pushed for live particles are axis-consistent
/// parallelograms — the shape `pack_particle_billboard` requires for
/// the instanced path — and degenerate input is skipped.
#[test]
pub(in crate::window) fn particle_quad_push_builds_valid_parallelograms() {
    let mut quads = Vec::new();
    let right = [1.0, 0.0, 0.0];
    let up = [0.0, 1.0, 0.0];
    push_billboard(&mut quads, [1.0, 2.0, 3.0], right, up, 0.5, [1.0; 4]);
    push_flat_ring(&mut quads, [0.0, 0.0, 0.0], 0.25, [0.5, 0.5, 0.5, 1.0]);
    assert_eq!(quads.len(), 2);
    let quad = &quads[0];
    let u = [
        quad.positions[1][0] - quad.positions[0][0],
        quad.positions[1][1] - quad.positions[0][1],
        quad.positions[1][2] - quad.positions[0][2],
    ];
    let v = [
        quad.positions[3][0] - quad.positions[0][0],
        quad.positions[3][1] - quad.positions[0][1],
        quad.positions[3][2] - quad.positions[0][2],
    ];
    for axis in 0..3 {
        let expected = quad.positions[0][axis] + u[axis] + v[axis];
        assert!(
            (quad.positions[2][axis] - expected).abs() < 1e-5,
            "corner 2 must close the parallelogram on axis {axis}"
        );
    }
    // Degenerate/NaN input is dropped, not staged.
    push_billboard(&mut quads, [f32::NAN; 3], right, up, 0.5, [1.0; 4]);
    push_billboard(&mut quads, [0.0; 3], right, up, 0.0, [1.0; 4]);
    assert_eq!(quads.len(), 2);
}

/// Multiplayer screen `<->` `ServerListStore` roundtrip through the
/// same `dispatch_ui_action` path the click handlers use: opening
/// the screen loads `<gameDir>/megu_servers.toml`, `SaveServer`
/// persists through the store, `DeleteServer` removes it.
#[test]
pub(in crate::window) fn multiplayer_screen_loads_and_persists_server_list() {
    let dir =
        std::env::temp_dir().join(format!("megu-gpu-servers-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut app = GpuApp::new(GpuCliConfig {
        game_dir: Some(dir.clone()),
        ..GpuCliConfig::default()
    });

    // Opening Multiplayer loads the (empty) store.
    app.dispatch_ui_action(&UiAction::OpenScreen(Screen::Multiplayer));
    assert_eq!(app.ui.screen, Screen::Multiplayer);
    assert!(app.ui.multiplayer.servers.is_empty());

    // Save persists through the store and refreshes the visible rows.
    app.dispatch_ui_action(&UiAction::SaveServer {
        name: "Hub".to_string(),
        address: "hub.example.org".to_string(),
        port: 25566,
    });
    assert_eq!(app.ui.multiplayer.servers.len(), 1);
    assert_eq!(app.ui.multiplayer.servers[0].name, "Hub");
    assert_eq!(app.ui.multiplayer.servers[0].port, 25566);
    assert!(dir.join("megu_servers.toml").exists());

    // A fresh load sees the same entry (on-disk roundtrip).
    let store = ServerListStore::load(&dir).unwrap();
    assert_eq!(store.entries().len(), 1);
    assert_eq!(store.entries()[0].address, "hub.example.org");

    // Delete removes the row and the persisted entry.
    app.ui.multiplayer.selected = Some(0);
    app.dispatch_ui_action(&UiAction::DeleteServer { index: 0 });
    assert!(app.ui.multiplayer.servers.is_empty());
    let store = ServerListStore::load(&dir).unwrap();
    assert!(store.entries().is_empty());

    // Store-level rejection (port 0 can't arrive from the UI, but a
    // bad index surfaces on the status banner, never silently).
    app.dispatch_ui_action(&UiAction::DeleteServer { index: 9 });
    assert!(app.ui.multiplayer.status.is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

/// `AddFriend`/`RemoveFriend` through `dispatch_ui_action` persist to
/// `megu-friends.toml`, mirror the rows, and surface store rejections
/// (bad checksum, self-key, duplicate) on `add_error` — never silent.
#[test]
pub(in crate::window) fn friends_add_remove_persist_through_dispatch() {
    let dir =
        std::env::temp_dir().join(format!("megu-gpu-friends-edit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut app = GpuApp::new(GpuCliConfig {
        game_dir: Some(dir.clone()),
        ..GpuCliConfig::default()
    });
    app.dispatch_ui_action(&UiAction::OpenScreen(Screen::Friends));

    // Rejections land inline: garbage id, then the player's own key.
    app.dispatch_ui_action(&UiAction::AddFriend {
        name: "Bad".into(),
        friend_id: "megu-id:NOTAREALID".into(),
    });
    assert!(app.ui.friends.add_error.is_some());
    let own = app.ui.friends.my_friend_id.clone();
    app.dispatch_ui_action(&UiAction::AddFriend {
        name: "Self".into(),
        friend_id: own,
    });
    assert!(app.ui.friends.add_error.is_some());
    assert!(app.ui.friends.friends.is_empty());

    // A valid `megu-id:` adds + persists + clears the input fields.
    let friend_id = Frl3Identity::from_secret([9u8; 32]).friend_id();
    app.ui.friends.add_name_text = "Pal".into();
    app.ui.friends.add_id_text = friend_id.clone();
    app.dispatch_ui_action(&UiAction::AddFriend {
        name: "Pal".into(),
        friend_id: friend_id.clone(),
    });
    assert!(app.ui.friends.add_error.is_none());
    assert_eq!(app.ui.friends.friends.len(), 1);
    assert_eq!(app.ui.friends.friends[0].friend_id, friend_id);
    assert!(app.ui.friends.add_name_text.is_empty());
    assert!(app.ui.friends.add_id_text.is_empty());
    let store = FriendsStore::load(&dir).unwrap();
    assert_eq!(store.friends.len(), 1);
    assert_eq!(store.friends[0].name, "Pal");

    // Duplicates are rejected too.
    app.dispatch_ui_action(&UiAction::AddFriend {
        name: "Pal2".into(),
        friend_id: friend_id.clone(),
    });
    assert!(app.ui.friends.add_error.is_some());

    // Remove persists and drops the row.
    app.dispatch_ui_action(&UiAction::RemoveFriend {
        friend_id: friend_id.clone(),
    });
    assert!(app.ui.friends.friends.is_empty());
    let store = FriendsStore::load(&dir).unwrap();
    assert!(store.friends.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Share-mode cycling + the relay field persist to
/// `megu-friends.toml`; a non-`Off` mode without a hosted world is
/// armed (not silently dropped) and `Off` stops a live share.
#[test]
pub(in crate::window) fn friends_share_mode_and_relay_persist_to_toml() {
    let dir =
        std::env::temp_dir().join(format!("megu-gpu-friends-mode-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut app = GpuApp::new(GpuCliConfig {
        game_dir: Some(dir.clone()),
        ..GpuCliConfig::default()
    });
    app.dispatch_ui_action(&UiAction::OpenScreen(Screen::Friends));

    app.dispatch_ui_action(&UiAction::SetFriendShareMode(UiShareMode::SelectedFriends));
    let store = FriendsStore::load(&dir).unwrap();
    assert_eq!(store.share_mode, StoreShareMode::SelectedFriends);
    // No hosted world → armed, not a bogus "live" claim.
    assert!(!app.ui.friends.sharing_active);
    assert!(app.friend_share.is_none());
    assert!(app
        .ui
        .friends
        .status
        .as_deref()
        .is_some_and(|s| s.contains("armed")));

    app.dispatch_ui_action(&UiAction::SaveRelayAddr {
        addr: "relay.example.org:7777".into(),
    });
    let store = FriendsStore::load(&dir).unwrap();
    assert_eq!(store.relay_addr.as_deref(), Some("relay.example.org:7777"));
    // The saved relay is the join/share fallback once persisted.
    assert_eq!(app.friend_relay_addr().unwrap(), "relay.example.org:7777");
    // An explicit `--relay` still wins over the saved one.
    let mut app2 = GpuApp::new(GpuCliConfig {
        game_dir: Some(dir.clone()),
        relay: Some("cli-relay:1".into()),
        ..GpuCliConfig::default()
    });
    app2.dispatch_ui_action(&UiAction::OpenScreen(Screen::Friends));
    assert_eq!(app2.friend_relay_addr().unwrap(), "cli-relay:1");

    // Back to Off — persisted.
    app.dispatch_ui_action(&UiAction::SetFriendShareMode(UiShareMode::Off));
    let store = FriendsStore::load(&dir).unwrap();
    assert_eq!(store.share_mode, StoreShareMode::Off);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 6-digit SAS verification persists confirmed codes to `megu-friends.toml`,
/// rejects mismatches without persisting, and fails closed on bad formats.
#[test]
pub(in crate::window) fn friends_sas_verification_persists_match_and_rejects_mismatch_or_bad_format() {
    let dir =
        std::env::temp_dir().join(format!("megu-gpu-friends-sas-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut app = GpuApp::new(GpuCliConfig {
        game_dir: Some(dir.clone()),
        ..GpuCliConfig::default()
    });
    app.dispatch_ui_action(&UiAction::OpenScreen(Screen::Friends));
    let host = Frl3Identity::from_secret([0x41; 32]);
    app.dispatch_ui_action(&UiAction::AddFriend {
        name: "Host".into(),
        friend_id: host.friend_id(),
    });

    // No active session SAS yet -> Err.
    assert!(app.verify_friend_sas(&host.friend_id(), "042198").is_err());

    app.friend_join_sas = Some((host.friend_id(), 42_198));
    // Bad format -> Err.
    assert!(app.verify_friend_sas(&host.friend_id(), "42198").is_err());
    // Mismatch -> Ok(false), not persisted.
    assert!(!app.verify_friend_sas(&host.friend_id(), "042199").unwrap());
    assert_eq!(FriendsStore::load(&dir).unwrap().friends[0].verified_sas, None);

    // Exact 6-digit match -> Ok(true), persisted and reflected in UI.
    assert!(app.verify_friend_sas(&host.friend_id(), "042198").unwrap());
    assert_eq!(
        FriendsStore::load(&dir).unwrap().friends[0].verified_sas,
        Some(42_198)
    );
    assert_eq!(app.ui.friends.friends[0].sas_code, Some(42_198));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Scrollable menu screens consume wheel input through `UiState::scroll_menu`;
/// the host sign-flips winit's positive scroll-up delta and keeps gameplay
/// screens on the hotbar/container paths.
#[test]
pub(in crate::window) fn menu_wheel_forwarding_scrolls_settings_create_world_and_friends() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    let _ = app.ui.render(320, 100);
    let wheel_down = winit::event::MouseScrollDelta::LineDelta(0.0, -1.0);
    let wheel_up = winit::event::MouseScrollDelta::LineDelta(0.0, 1.0);

    app.ui
        .navigate(Screen::Settings(megu_ui::state::SettingsTab::Controls));
    app.ui.settings_layout = megu_ui::state::SettingsLayoutMode::MeguTabbed;
    assert!(app.scroll_menu_from_wheel(wheel_down));
    assert!(app.ui.menu_scroll.settings_controls > 0);
    let scrolled = app.ui.menu_scroll.settings_controls;
    assert!(app.scroll_menu_from_wheel(wheel_up));
    assert!(app.ui.menu_scroll.settings_controls < scrolled);

    app.ui.navigate(Screen::CreateWorld);
    assert!(app.scroll_menu_from_wheel(wheel_down));
    assert!(app.ui.menu_scroll.singleplayer_create > 0);

    app.ui.navigate(Screen::Friends);
    assert!(
        app.scroll_menu_from_wheel(winit::event::MouseScrollDelta::PixelDelta(
            PhysicalPosition::new(0.0, -18.0)
        ))
    );
    assert!(app.ui.menu_scroll.friends > 0);

    app.ui.navigate(Screen::InGameHud);
    let before = app.ui.menu_scroll.friends;
    assert!(!app.scroll_menu_from_wheel(wheel_down));
    assert_eq!(app.ui.menu_scroll.friends, before);
}

/// REALISM-DYNAMIC-LIGHTS-LIVE: the quality ladder drives the
/// layered voxel-cloud stratum count through `apply_settings` —
/// `Balanced` keeps 2 layers, `High`/`Ultra` and the cinematic
/// `MeguNatural` preset earn 3, `Fast` trims to 1.
#[test]
pub(in crate::window) fn apply_settings_scales_voxel_cloud_layers_with_the_quality_ladder() {
    fn layers(video: VideoPreset, visual: VisualStylePreset) -> u8 {
        let mut app = GpuApp::new(GpuCliConfig::default());
        let (_tx, incoming) = std::sync::mpsc::sync_channel(8);
        let (outgoing, _rx) = std::sync::mpsc::sync_channel(8);
        app.attach_live(LiveSession::with_channels(incoming, outgoing));
        let mut settings = UiSettings::default();
        settings.video.preset = video;
        settings.visual.preset = visual;
        app.apply_settings(&settings);
        app.live
            .as_ref()
            .unwrap()
            .vanilla_plus_cfg
            .nature
            .cloud_layers
    }

    assert_eq!(layers(VideoPreset::Fast, VisualStylePreset::Vanilla), 1);
    assert_eq!(layers(VideoPreset::Balanced, VisualStylePreset::Vanilla), 2);
    assert_eq!(layers(VideoPreset::High, VisualStylePreset::Vanilla), 3);
    assert_eq!(layers(VideoPreset::Ultra, VisualStylePreset::Vanilla), 3);
    // Cinematic visual preset wins the third stratum even on the
    // balanced video preset.
    assert_eq!(
        layers(VideoPreset::Balanced, VisualStylePreset::MeguNatural),
        3
    );
}

/// `blocks_and_skins_3d` is an explicit opt-in, so no video or visual
/// preset may switch the procedural 3D block lane on: vanilla flowers and
/// crops draw from the official baked block models, and the procedural
/// meshes only replace them when the user asks for them.
/// `user_render_scale` is the user's requested scale (the governor restores
/// it after throttling), so a preset change must record it even before a
/// renderer exists — the frame governor restores it after activation.
#[test]
pub(in crate::window) fn apply_settings_updates_user_render_scale_before_renderer_activation() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    assert!(app.active.is_none(), "test fixture must be pre-renderer");
    assert_eq!(app.user_render_scale, RenderScalePreset::Native100);

    let mut settings = UiSettings::default();
    settings.video.preset = VideoPreset::Fast;
    app.apply_settings(&settings);
    assert_eq!(app.user_render_scale, RenderScalePreset::Performance67);

    settings.video.preset = VideoPreset::High;
    app.apply_settings(&settings);
    assert_eq!(app.user_render_scale, RenderScalePreset::Native100);

    settings.video.preset = VideoPreset::Fast;
    app.apply_settings(&settings);
    assert_eq!(app.user_render_scale, RenderScalePreset::Performance67);
}

#[test]
pub(in crate::window) fn apply_settings_keeps_the_procedural_three_d_block_lane_opt_in() {
    fn three_d(settings: &UiSettings) -> bool {
        let mut app = GpuApp::new(GpuCliConfig::default());
        let (_tx, incoming) = std::sync::mpsc::sync_channel(8);
        let (outgoing, _rx) = std::sync::mpsc::sync_channel(8);
        app.attach_live(LiveSession::with_channels(incoming, outgoing));
        app.apply_settings(settings);
        app.live
            .as_ref()
            .expect("live session attached")
            .vanilla_plus_cfg
            .three_d
            .enabled
    }

    for video in VideoPreset::ALL {
        for visual in VisualStylePreset::ALL {
            let mut settings = UiSettings::default();
            settings.video.preset = video;
            settings.visual.preset = visual;
            assert!(
                !three_d(&settings),
                "{video:?}/{visual:?} must leave the 3D block lane off"
            );
        }
    }

    let mut opt_in = UiSettings::default();
    opt_in.visual.blocks_and_skins_3d = true;
    assert!(
        three_d(&opt_in),
        "the explicit user opt-in still reaches the live session"
    );
}

/// CLIENT-GPU-SETTINGS-GLINT-RELOAD-WIRE: the five lighting/gameplay
/// switches ride `ClientSettings` -> `UiSettings` on load and
/// `UiSettings` -> `ClientSettings` on apply/save, so a TOML value
/// reaches the Video page and a page toggle persists.
#[test]
pub(in crate::window) fn lighting_gameplay_settings_sync_bidirectionally() {
    let client = ClientSettings {
        comfort_exposure: false,
        dynamic_lights: false,
        enchantment_glint: false,
        indirect_light_bounce: false,
        directional_shadow_gameplay: true,
        lazy_catchup_gameplay: true,
        lazy_cave_meshing: true,
        ..ClientSettings::default()
    };

    let mut ui = UiSettings::default();
    apply_client_settings_to_ui(&client, &mut ui);
    assert!(!ui.video.comfort_exposure);
    assert!(!ui.video.dynamic_lights);
    assert!(!ui.video.enchantment_glint);
    assert!(!ui.video.indirect_light_bounce);
    assert!(ui.video.directional_shadow_gameplay);
    assert!(ui.video.lazy_catchup_gameplay);
    assert!(ui.video.lazy_cave_meshing);

    ui.video.comfort_exposure = true;
    ui.video.dynamic_lights = true;
    ui.video.enchantment_glint = true;
    ui.video.indirect_light_bounce = true;
    ui.video.directional_shadow_gameplay = false;
    ui.video.lazy_catchup_gameplay = false;
    ui.video.lazy_cave_meshing = false;
    let out = ui_to_client_settings(&ui, &client);
    assert!(out.comfort_exposure);
    assert!(out.dynamic_lights);
    assert!(out.enchantment_glint);
    assert!(out.indirect_light_bounce);
    assert!(!out.directional_shadow_gameplay);
    assert!(!out.lazy_catchup_gameplay);
    assert!(!out.lazy_cave_meshing);
    // File-only fields ride `base` untouched through the overlay.
    assert_eq!(out.shader_pack, client.shader_pack);
    assert_eq!(out.report_endpoint, client.report_endpoint);
}

/// Vanilla's `EntityRenderDispatcher.renderShadow` (`gkh`) stages on the
/// stock `Vanilla` preset whenever the Video `Entity Shadows` toggle is
/// on — the exact inverse ownership of the Megu contact shadows — and
/// stays empty for culled entities and under `MeguNatural`.
#[test]
#[cfg(megu_vanilla_data)]
pub(in crate::window) fn vanilla_entity_shadows_stage_in_the_vanilla_preset() {
    let mut live = LiveSession::offline_with_null_audio();
    super::window_test_seed_floor_column(&mut live);
    // The shadow scan's light gate (`getMaxLocalRawBrightness > 3`)
    // needs a lit floor: block light 15 in the floor section.
    {
        let col = live.world.columns.get_mut(&(0, 0)).unwrap();
        col.sections[7].block_light = megu_client_mesh::CompactLight::Uniform(15);
    }
    // Zombie (type 124, `shadowRadius` 0.5) on the floor.
    window_test_add_entity(&mut live, 30, 124, [0.5, 64.0, 0.5]);
    let staged = std::collections::HashSet::from([30]);
    let eye = [0.5, 65.0, 8.5];
    let stock = VisualStyleSettings::default();
    assert_eq!(stock.preset, VisualStylePreset::Vanilla);
    let mut out = Vec::new();

    // Toggle off -> nothing, even in the Vanilla preset.
    stage_vanilla_entity_shadow_quads(&live, &stock, false, &staged, eye, &mut out);
    assert!(out.is_empty(), "entity_shadows off must stage nothing");
    // Toggle on + Vanilla preset -> the block-scan quads.
    stage_vanilla_entity_shadow_quads(&live, &stock, true, &staged, eye, &mut out);
    assert!(!out.is_empty(), "Vanilla preset + toggle must shadow");
    assert!(out
        .iter()
        .all(|(mesh, tint)| { mesh.quads.len() == 1 && tint == &[1.0; 3] }));
    // `MeguNatural` keeps its invented contact shadows instead — the
    // vanilla scan must not double-darken the style's own answer.
    let megu = VisualStyleSettings {
        preset: VisualStylePreset::MeguNatural,
        ..VisualStyleSettings::default()
    };
    stage_vanilla_entity_shadow_quads(&live, &megu, true, &staged, eye, &mut out);
    assert!(out.is_empty(), "MeguNatural owns its own shadow shape");
    // A culled entity (empty staged set) leaves no shadow behind.
    stage_vanilla_entity_shadow_quads(
        &live,
        &stock,
        true,
        &std::collections::HashSet::new(),
        eye,
        &mut out,
    );
    assert!(out.is_empty(), "render-gate culled entities cast nothing");
}

/// Vanilla default must stay the authentic single-deck cubic cloud;
/// only Megu Natural + Fancy opts into the hybrid parallax decks.
#[test]
pub(in crate::window) fn cloud_deck_mode_maps_preset_and_cloud_mode() {
    // Vanilla preset (the default): every cloud mode stays vanilla.
    for clouds in [CloudMode::Fast, CloudMode::Fancy] {
        assert_eq!(
            cloud_deck_mode(VisualStylePreset::Vanilla, clouds),
            CloudDeckMode::Vanilla,
            "Vanilla preset + {clouds:?} must keep the single cubic deck"
        );
    }
    assert_eq!(
        cloud_deck_mode(VisualStylePreset::Vanilla, CloudMode::Off),
        CloudDeckMode::Off
    );
    // Megu Natural style: Fancy unlocks the hybrid decks, Fast
    // stays one lightweight greedy deck, Off stays empty.
    {
        let preset = VisualStylePreset::MeguNatural;
        assert_eq!(
            cloud_deck_mode(preset, CloudMode::Fancy),
            CloudDeckMode::Hybrid,
            "{preset:?} + Fancy must enable the hybrid decks"
        );
        assert_eq!(
            cloud_deck_mode(preset, CloudMode::Fast),
            CloudDeckMode::Vanilla,
            "{preset:?} + Fast must stay a single greedy deck"
        );
        assert_eq!(cloud_deck_mode(preset, CloudMode::Off), CloudDeckMode::Off);
    }
}

/// Every `avq` bus plus vanilla's `directionalAudio` toggle survives both
/// directions of the settings mirror. Before this lane the six new fields
/// were UI-only: `megu-client.toml` never received them and a restart reset
/// them to defaults.
#[test]
pub(in crate::window) fn applies_and_persists_all_ten_sound_buses_and_directional_audio() {
    let src = ClientSettings {
        volume_master: 11,
        volume_music: 22,
        volume_record: 33,
        volume_weather: 44,
        volume_blocks: 55,
        volume_hostile: 66,
        volume_friendly: 77,
        volume_players: 88,
        volume_ambient: 99,
        volume_voice: 100,
        directional_audio: true,
        ..ClientSettings::default()
    };

    let mut ui = UiSettings::default();
    apply_client_settings_to_ui(&src, &mut ui);
    assert_eq!(ui.audio.master, 11);
    assert_eq!(ui.audio.music, 22);
    assert_eq!(ui.audio.record, 33);
    assert_eq!(ui.audio.weather, 44);
    assert_eq!(ui.audio.blocks, 55);
    assert_eq!(ui.audio.hostile, 66);
    assert_eq!(ui.audio.friendly, 77);
    assert_eq!(ui.audio.players, 88);
    assert_eq!(ui.audio.ambient, 99);
    assert_eq!(ui.audio.voice, 100);
    assert!(ui.audio.directional_audio);

    // Reverse direction, with the base deliberately different so a missing
    // assignment shows up as the stale value instead of a coincidence.
    let base = ClientSettings {
        volume_record: 1,
        volume_weather: 2,
        volume_players: 3,
        volume_ambient: 4,
        volume_voice: 5,
        directional_audio: false,
        ..ClientSettings::default()
    };
    let out = ui_to_client_settings(&ui, &base);
    assert_eq!(out.volume_master, 11);
    assert_eq!(out.volume_music, 22);
    assert_eq!(out.volume_record, 33);
    assert_eq!(out.volume_weather, 44);
    assert_eq!(out.volume_blocks, 55);
    assert_eq!(out.volume_hostile, 66);
    assert_eq!(out.volume_friendly, 77);
    assert_eq!(out.volume_players, 88);
    assert_eq!(out.volume_ambient, 99);
    assert_eq!(out.volume_voice, 100);
    assert!(out.directional_audio);

    // Round trip: mirroring the persisted file back into the UI reproduces
    // the same ten buses, so `SettingsChanged` cannot oscillate.
    let mut round_tripped = UiSettings::default();
    apply_client_settings_to_ui(&out, &mut round_tripped);
    assert_eq!(round_tripped.audio.master, ui.audio.master);
    assert_eq!(round_tripped.audio.record, ui.audio.record);
    assert_eq!(round_tripped.audio.weather, ui.audio.weather);
    assert_eq!(round_tripped.audio.players, ui.audio.players);
    assert_eq!(round_tripped.audio.ambient, ui.audio.ambient);
    assert_eq!(round_tripped.audio.voice, ui.audio.voice);
    assert_eq!(
        round_tripped.audio.directional_audio,
        ui.audio.directional_audio
    );
}

/// The four proximity-voice fields survive both directions of the settings
/// mirror, so the Audio page's `Proximity Voice` / `Voice Mode` /
/// `Microphone` / whisper rows and the `KEYBIND_VOICE_MUTE` toggle reach
/// `megu-client.toml` instead of resetting to defaults on restart.
#[test]
pub(in crate::window) fn applies_and_persists_the_proximity_voice_settings() {
    let src = ClientSettings {
        proximity_voice_enabled: true,
        voice_push_to_talk: false,
        voice_mic_muted: true,
        voice_whisper: true,
        ..ClientSettings::default()
    };
    let mut ui = UiSettings::default();
    apply_client_settings_to_ui(&src, &mut ui);
    assert!(ui.audio.proximity_voice_enabled);
    assert!(!ui.audio.voice_push_to_talk);
    assert!(ui.audio.voice_mic_muted);
    assert!(ui.audio.voice_whisper);

    // Reverse direction against a base that disagrees on every field, so a
    // missing assignment shows up as the stale value.
    let base = ClientSettings {
        proximity_voice_enabled: false,
        voice_push_to_talk: true,
        voice_mic_muted: false,
        voice_whisper: false,
        ..ClientSettings::default()
    };
    let out = ui_to_client_settings(&ui, &base);
    assert!(out.proximity_voice_enabled);
    assert!(!out.voice_push_to_talk);
    assert!(out.voice_mic_muted);
    assert!(out.voice_whisper);

    // The shipped defaults agree in both models — off, push-to-talk,
    // unmuted, normal speech — so an untouched client is pure vanilla on
    // the voice path and `SettingsChanged` cannot oscillate.
    let shipped = ui_to_client_settings(&UiSettings::default(), &ClientSettings::default());
    assert!(!shipped.proximity_voice_enabled);
    assert!(shipped.voice_push_to_talk);
    assert!(!shipped.voice_mic_muted);
    assert!(!shipped.voice_whisper);
}

#[test]
pub(in crate::window) fn apply_settings_syncs_clouds_mode_from_video_settings() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.ui.settings.video.clouds = megu_ui::state::CloudSetting::Off;
    let s = app.ui.settings.clone();
    app.apply_settings(&s);
    assert_eq!(app.render_config.clouds, megu_client::settings::CloudMode::Off);

    app.ui.settings.video.clouds = megu_ui::state::CloudSetting::Fast;
    let s = app.ui.settings.clone();
    app.apply_settings(&s);
    assert_eq!(app.render_config.clouds, megu_client::settings::CloudMode::Fast);

    app.ui.settings.video.clouds = megu_ui::state::CloudSetting::Fancy;
    let s = app.ui.settings.clone();
    app.apply_settings(&s);
    assert_eq!(app.render_config.clouds, megu_client::settings::CloudMode::Fancy);
}
