// SPDX-License-Identifier: LGPL-3.0-or-later
//! Core screen state, settings session, and navigation.

use super::*;

/// `CreateWorldScreen`'s World tab: the three controls must reach
/// `CreateWorldPayload` and survive the trip to `WorldLaunchOptions`, the
/// only structure `UiAction::PlayWorld` crosses the crate boundary in.
#[test]
fn create_world_world_tab_controls_reach_the_launch_payload() {
    let mut ui = UiState::new();
    ui.screen = Screen::Singleplayer;
    let defaults = ui.create_world_payload();
    assert_eq!(defaults.world_type, SingleplayerWorldType::Default);
    assert!(defaults.generate_structures, "vanilla default is on");
    assert!(!defaults.bonus_chest, "vanilla default is off");

    let _ = ui.activate(
        WidgetId::SingleplayerWorldType,
        0,
        0,
        UiRect::new(0, 0, 10, 10),
    );
    let _ = ui.activate(
        WidgetId::SingleplayerGenerateStructures,
        0,
        0,
        UiRect::new(0, 0, 10, 10),
    );
    let _ = ui.activate(
        WidgetId::SingleplayerBonusChest,
        0,
        0,
        UiRect::new(0, 0, 10, 10),
    );
    let payload = ui.create_world_payload();
    assert_eq!(payload.world_type, SingleplayerWorldType::Superflat);
    assert!(!payload.generate_structures);
    assert!(payload.bonus_chest);
    assert_eq!(payload.launch_options(), ui.singleplayer.launch_options());
    assert_eq!(payload.launch_options().world_type.level_type(), "flat");

    // The cycle order and the forwarded spellings are the wire contract.
    assert_eq!(
        SingleplayerWorldType::ALL.map(SingleplayerWorldType::level_type),
        [
            "default",
            "flat",
            "large_biomes",
            "amplified",
            "single_biome"
        ]
    );
    let mut walk = SingleplayerWorldType::Default;
    for expected in SingleplayerWorldType::ALL.into_iter().skip(1) {
        walk = walk.next();
        assert_eq!(walk, expected);
    }
    assert_eq!(walk.next(), SingleplayerWorldType::Default);
}

/// The wheel clamp and the painted create block read one height: a
/// viewport tall enough for the form scrolls nothing, a short one scrolls
/// exactly the overflow.
#[test]
fn create_world_scroll_limit_matches_the_painted_block() {
    let mut ui = UiState::new();
    ui.screen = Screen::Singleplayer;
    // 360 logical px: anchor = max(360 - 44 - 4 - 120, 36) = 192, so the
    // form's bottom row at 192 + 120 = 312 sits 4 px above the band.
    assert_eq!(ui.active_menu_scroll_limit(640, 360), 0);
    // Unclamped, the anchor is `band_top - 4 - block`, so the form always
    // fits when `h >= 44 + 4 + 168 + 36 = 252`; below that it hits the 36
    // px floor and scrolls exactly the overflow.
    assert_eq!(ui.active_menu_scroll_limit(640, 256), 0);
    let short = ui.active_menu_scroll_limit(640, 180);
    let band_top = 180 - 44;
    let anchor = (band_top - CREATE_FOOTER_GAP - CREATE_BLOCK_H).max(CREATE_TOP_MIN);
    assert_eq!(short as i32, (anchor + CREATE_BLOCK_H - band_top).max(0));
    assert!(short > 0, "a 180-px viewport must scroll the create form");
}

#[test]
fn recipe_browser_locale_mirrors_the_selected_locale_on_every_frame() {
    let mut ui = UiState::new();
    ui.set_locale(BuiltinLocale::EnUs);
    ui.open_recipe_browser();
    assert_eq!(ui.recipe_browser.active_locale, "en_us");
    // The render-path mirror picks a locale change up without reopening.
    ui.set_locale(BuiltinLocale::ZhTw);
    ui.render(800, 480);
    assert_eq!(ui.recipe_browser.active_locale, "zh_tw");
    // …and steady frames keep it.
    ui.render(800, 480);
    assert_eq!(ui.recipe_browser.active_locale, "zh_tw");
}

#[test]
fn qol_settings_seamless_defaults() {
    let q = QolSettings::default();
    // Every seamless helper is a strict opt-in: vanilla 1.21.1 has no
    // scroll-locked chat, no toast surface, no shulker tooltip preview
    // and no smooth zoom.
    assert!(!q.auto_reconnect);
    assert!(!q.auto_replenish);
    assert!(!q.quick_stack_nearby);
    assert!(!q.food_saturation_preview);
    assert!(!q.shulker_tooltip_peek);
    assert!(!q.chat_scroll_lock);
    assert!(!q.toast_notifications);
    assert!(!q.recipe_overlay_enabled);
    assert!(!q.seamless_portals);
    assert!(!q.smooth_zoom);
    assert_eq!(q.tool_warn_percent, 0);
}

/// Built-in module #6 (`Seamless Portals`) is the sixth row of the
/// Mods screen; its ON/OFF button is the single `qol.seamless_portals`
/// flag, and the row's live mirror follows that flag through
/// `sync_builtin_modules`' sixth argument.
#[test]
fn builtin_module_six_toggles_seamless_portals() {
    use crate::mod_manager::{
        ModManagerWidgetId, BUILTIN_MODULE_COUNT, BUILTIN_MODULE_DESCRIPTIONS_EN,
        BUILTIN_MODULE_NAMES_EN,
    };

    let mut ui = UiState::new();
    assert_eq!(BUILTIN_MODULE_COUNT, 6);
    assert_eq!(BUILTIN_MODULE_NAMES_EN[5], "Seamless Portals");
    assert!(!BUILTIN_MODULE_DESCRIPTIONS_EN[5].is_empty());
    assert!(!ui.settings.qol.seamless_portals, "pure vanilla default");

    let zero = UiRect::new(0, 0, 0, 0);
    let toggle = WidgetId::ModManager(ModManagerWidgetId::BuiltinToggle(5));
    assert_eq!(
        ui.activate(toggle, 0, 0, zero),
        vec![UiAction::SettingsChanged],
        "the sixth row's ON/OFF button writes the settings flag"
    );
    assert!(ui.settings.qol.seamless_portals);
    assert_eq!(
        ui.activate(toggle, 0, 0, zero),
        vec![UiAction::SettingsChanged]
    );
    assert!(!ui.settings.qol.seamless_portals, "OFF returns to vanilla");

    // The Mods screen paints the row and mirrors the live flag
    // through the sixth `sync_builtin_modules` argument. The module
    // list scrolls, so walk it to the last page first.
    ui.settings.qol.seamless_portals = true;
    ui.open_mod_manager();
    ui.mod_manager
        .activate(ModManagerWidgetId::FilterBuiltinModules);
    for _ in 0..BUILTIN_MODULE_COUNT {
        ui.mod_manager.activate(ModManagerWidgetId::ListScrollDown);
    }
    let draw = ui.render(1280, 720);
    assert!(
        ui.mod_manager.builtin_module_enabled(5),
        "the render-path mirror must reflect qol.seamless_portals"
    );
    assert!(ui.hit_regions.iter().any(|region| region.id == toggle));
    assert!(draw.commands.iter().any(|cmd| matches!(
        cmd,
        crate::draw::UiCommand::Text { text, .. } if text == "Seamless Portals"
    )));

    // The row's Configure shortcut lands on the QoL tab, where every
    // other seamless opt-in lives.
    let open = WidgetId::ModManager(ModManagerWidgetId::BuiltinOpenSettings(5));
    assert_eq!(
        ui.activate(open, 0, 0, zero),
        vec![UiAction::OpenScreen(Screen::Settings(SettingsTab::Qol))]
    );
    assert_eq!(ui.screen, Screen::Settings(SettingsTab::Qol));
}

/// `AGENTS.md`: the default path is vanilla, with every invented helper
/// behind an explicit opt-in. `ClientSettings::default()` and this
/// page state must agree entry for entry — the host mirrors one onto
/// the other, so any drift silently resurrects a non-vanilla default.
#[test]
fn default_ui_settings_are_pure_vanilla_opt_in() {
    let s = UiSettings::default();

    assert!(!s.qol_looking_at_hud, "the Jade-style HUD is opt-in");
    assert!(!s.inventory_drag_controls, "drag controls are opt-in");
    assert!(!s.qol_inventory_sort, "built-in sorting is opt-in");
    assert!(!s.zsh_command_bar, "the zsh command bar is opt-in");
    assert!(!s.video.dynamic_lights, "colored dynamic lights are opt-in");
    assert!(!s.video.comfort_exposure);
    assert!(!s.video.indirect_light_bounce);
    assert!(!s.video.directional_shadow_gameplay);
    assert!(!s.video.lazy_catchup_gameplay);
    assert!(!s.video.lazy_cave_meshing);
    assert!(!s.qol.compact_debug_hud.enabled);
    assert!(!s.shader_quick.shaders_enabled);
    assert!(!s.qol.smooth_zoom, "vanilla 1.21.1 has no zoom key");
    assert_eq!(s.qol.tool_warn_percent, 0);
    assert!(!s.qol.prevent_tool_break);
    assert!(!s.qol.retain_chat_on_reconnect);
    assert!(!s.qol.auto_reconnect);
    assert!(!s.qol.auto_replenish);
    assert!(!s.qol.quick_stack_nearby);
    assert!(!s.qol.food_saturation_preview);
    assert!(!s.qol.shulker_tooltip_peek);
    assert!(!s.qol.chat_scroll_lock);
    assert!(!s.qol.toast_notifications);
    assert!(!s.qol.recipe_overlay_enabled);
    assert!(
        !s.qol.seamless_portals,
        "see-through dimension gates are opt-in; vanilla hard-cuts"
    );
    assert!(!s.qol.show_subtitles);
    assert!(!s.qol.show_support_links);
    assert!(!s.plamo_auto_translation_pack);
    assert!(!s.visual.blocks_and_skins_3d);
    assert!(!s.visual.world_effects);
    assert!(s.visual.external_shader_pack_name.is_none());

    // Genuine vanilla 1.21.1 options keep their vanilla values.
    assert_eq!(s.fov_deg, 70);
    assert_eq!(s.mouse_sensitivity_pct, 100);
    assert_eq!(s.gamma_pct, 100);
    assert_eq!(s.gui_scale, 0);
    assert!(!s.fullscreen);
    assert!(!s.mouse_invert_y);
    assert_eq!(s.video.view_distance, 12);
    assert!(s.video.smooth_lighting);
    assert!(s.video.entity_shadows);
    assert!(s.video.enchantment_glint);
    assert!(s.video.vsync);
    assert_eq!(s.video.fps_cap, 0);
    assert_eq!(s.audio.master, 100);
    assert_eq!(s.audio.music, 100);
    assert_eq!(
        s.audio.max_volume_cap, 100,
        "the Megu limiter must ship off so vanilla gain is untouched"
    );
    assert!(!s.audio.directional_audio);

    // …and the three mod-overlapping built-ins stay inert while off.
    assert!(!s.builtin_looking_at_hud_active(false));
    assert!(!s.builtin_inventory_drag_controls_active(false));
    assert!(!s.builtin_inventory_sort_active(false));
}

#[test]
fn seamless_toggles_round_trip_through_adjust_and_undo() {
    let mut ui = UiState::new();
    ui.navigate(Screen::Settings(SettingsTab::Qol));
    let cases = [
        (WidgetId::QolAutoReconnect, SettingKey::QolAutoReconnect),
        (WidgetId::QolAutoReplenish, SettingKey::QolAutoReplenish),
        (WidgetId::QolQuickStack, SettingKey::QolQuickStack),
        (WidgetId::QolFoodPreview, SettingKey::QolFoodPreview),
        (WidgetId::QolShulkerPeek, SettingKey::QolShulkerPeek),
        (WidgetId::QolChatScrollLock, SettingKey::QolChatScrollLock),
        (WidgetId::QolToasts, SettingKey::QolToastNotifications),
    ];
    for (widget, key) in cases {
        let acts = ui.adjust(widget, 1);
        assert_eq!(acts, vec![UiAction::SettingsChanged], "{widget:?}");
        assert!(ui.is_setting_dirty(key), "{key:?} should be dirty");
        assert_eq!(
            ui.revert_single_setting(key),
            vec![UiAction::SettingsChanged]
        );
        assert!(!ui.is_setting_dirty(key), "{key:?} revert restores");
    }
    assert_eq!(ui.settings.qol, QolSettings::default());
}

#[test]
fn auto_reconnect_toggle_syncs_controller_gate() {
    let mut ui = UiState::new();
    ui.navigate(Screen::Settings(SettingsTab::Qol));
    ui.adjust(WidgetId::QolAutoReconnect, 1);
    assert!(ui.settings.qol.auto_reconnect);
    assert!(ui.auto_reconnect.enabled);
    ui.auto_reconnect
        .on_unexpected_disconnect("example.org", 25565, "timed out");
    assert!(ui.auto_reconnect.is_reconnecting());
    ui.adjust(WidgetId::QolAutoReconnect, -1);
    assert!(!ui.auto_reconnect.enabled);
    assert!(!ui.auto_reconnect.tick(60_000));
}

#[test]
fn inventory_helpers_yield_to_mods_and_strict_fair_play() {
    let mut s = UiSettings::default();
    s.qol.auto_replenish = true;
    s.qol.quick_stack_nearby = true;
    s.qol.food_saturation_preview = true;
    // Opted-in, no mod, permissive server -> built-ins run.
    assert!(s.builtin_auto_replenish_active(false, false));
    assert!(s.builtin_quick_stack_active(false, false));
    assert!(s.builtin_food_preview_active(false));
    // A dedicated mod installed -> built-ins yield (zero conflicts).
    assert!(!s.builtin_auto_replenish_active(true, false));
    assert!(!s.builtin_quick_stack_active(true, false));
    assert!(!s.builtin_food_preview_active(true));
    // Strict fair-play server -> inventory automation yields.
    assert!(!s.builtin_auto_replenish_active(false, true));
    assert!(!s.builtin_quick_stack_active(false, true));
    // Food preview is display-only — safe even on strict servers.
    assert!(s.builtin_food_preview_active(false));
    // Default settings: nothing runs even on permissive servers.
    let d = UiSettings::default();
    assert!(!d.builtin_auto_replenish_active(false, false));
    assert!(!d.builtin_quick_stack_active(false, false));
    assert!(!d.builtin_food_preview_active(false));
}

#[test]
fn push_toast_respects_the_toggle() {
    let mut ui = UiState::new();
    // Toasts are opt-in, so the test arms the feature it exercises.
    ui.settings.qol.toast_notifications = true;
    ui.push_toast(crate::qol_helpers::ToastKind::Info, "hi", "");
    assert_eq!(ui.toasts.len(), 1);
    ui.settings.qol.toast_notifications = false;
    ui.push_toast(crate::qol_helpers::ToastKind::Info, "nope", "");
    assert_eq!(ui.toasts.len(), 1);
}

#[test]
fn chat_scroll_lock_toggle_resets_stale_offset() {
    let mut ui = UiState::new();
    ui.navigate(Screen::Settings(SettingsTab::Qol));
    // The lock is opt-in, so the test arms the feature it exercises.
    ui.settings.qol.chat_scroll_lock = true;
    ui.chat_scroll.scroll_by(4);
    ui.on_chat_message(1);
    assert_eq!(ui.chat_scroll.unread_while_scrolled, 1);
    ui.adjust(WidgetId::QolChatScrollLock, 1);
    assert!(!ui.settings.qol.chat_scroll_lock);
    assert!(!ui.chat_scroll.scrolled_up);
    assert_eq!(ui.chat_scroll.scroll_offset, 0);
    // With the lock off, new messages no longer count unread.
    ui.on_chat_message(1);
    assert_eq!(ui.chat_scroll.unread_while_scrolled, 0);
}

/// The live host hands the scroll lock the number of lines that arrived
/// this frame: vanilla (lock off) moves nothing, opted in it anchors the
/// view and counts every line.
#[test]
fn chat_scroll_lock_anchors_every_arriving_line_only_when_opted_in() {
    let mut ui = UiState::new();
    ui.chat_scroll.scroll_by(3);
    // Vanilla: the newest line always wins, so arrivals move nothing.
    ui.on_chat_message(4);
    assert_eq!(ui.chat_scroll.scroll_offset, 3);
    assert_eq!(ui.chat_scroll.unread_while_scrolled, 0);
    // Opted in: the reader keeps their place and the badge counts up.
    ui.settings.qol.chat_scroll_lock = true;
    ui.on_chat_message(4);
    assert_eq!(ui.chat_scroll.scroll_offset, 7);
    assert_eq!(ui.chat_scroll.unread_while_scrolled, 4);
}

/// The hunger/saturation preview is opt-in data: the untouched HUD carries
/// none, so a vanilla hunger bar has nothing to draw over it.
#[test]
fn hud_food_saturation_preview_is_opt_in_only() {
    assert!(HudState::default().food_saturation_preview.is_none());
    assert!(HudState::demo().food_saturation_preview.is_none());
    let hud = HudState {
        food_saturation_preview: Some(FoodSaturationPreview {
            food_level: 17,
            saturation: 4.5,
        }),
        ..HudState::default()
    };
    let preview = hud.food_saturation_preview.expect("opted-in preview data");
    assert_eq!(preview.food_level, 17);
    assert!((preview.saturation - 4.5).abs() < 1e-6);
}

#[test]
fn toast_toggle_off_clears_queue() {
    let mut ui = UiState::new();
    ui.navigate(Screen::Settings(SettingsTab::Qol));
    // Toasts are opt-in, so the test arms the feature it exercises.
    ui.settings.qol.toast_notifications = true;
    ui.push_toast(crate::qol_helpers::ToastKind::Info, "a", "");
    assert_eq!(ui.toasts.len(), 1);
    ui.adjust(WidgetId::QolToasts, 1);
    assert!(ui.toasts.is_empty());
}

#[test]
fn ui_state_defaults_carry_seamless_qol() {
    let ui = UiState::new();
    assert!(ui.toasts.is_empty());
    assert!(!ui.keybinds.entries.is_empty());
    assert!(crate::qol_helpers::detect_keybind_conflicts(&ui.keybinds).is_empty());
    assert_eq!(
        ui.chat_scroll,
        crate::qol_helpers::ChatScrollLockState::default()
    );
    assert!(!ui.auto_reconnect.is_reconnecting());
}

/// Each named preset writes its own concrete bundle: the label and the
/// sliders underneath can no longer disagree, and `High`/`Ultra` are
/// no longer the same settings under two names.
#[test]
fn video_preset_apply_distinguishes_fast_balanced_high_and_ultra() {
    let mut v = VideoSettings::default();
    assert_eq!(v.preset, VideoPreset::Balanced);
    // A vanilla-fresh default is entirely vanilla-safe: every invented
    // effect is off even though the preset is `Balanced`.
    assert!(!v.comfort_exposure);
    assert!(!v.dynamic_lights);
    assert!(!v.indirect_light_bounce);
    assert!(v.matches_preset(VideoPreset::Balanced));

    v.apply_preset(VideoPreset::Fast);
    assert_eq!(v.preset, VideoPreset::Fast);
    assert_eq!(v.view_distance, 8);
    assert!(!v.smooth_lighting);
    assert_eq!(v.clouds, CloudSetting::Fast);
    assert!(!v.entity_shadows);
    assert_eq!(v.lod, LodMode::Off);
    assert!(v.matches_preset(VideoPreset::Fast));

    v.apply_preset(VideoPreset::Balanced);
    assert_eq!(v.view_distance, 12);
    assert!(v.smooth_lighting);
    assert_eq!(v.clouds, CloudSetting::Fancy);
    assert!(v.entity_shadows);
    assert_eq!(v.lod, LodMode::Off);

    v.apply_preset(VideoPreset::High);
    assert_eq!(v.preset, VideoPreset::High);
    assert_eq!(v.view_distance, 16);
    assert!(v.smooth_lighting);
    assert_eq!(v.clouds, CloudSetting::Fancy);
    assert!(v.entity_shadows);
    assert_eq!(v.lod, LodMode::Medium);

    v.apply_preset(VideoPreset::Ultra);
    assert_eq!(v.preset, VideoPreset::Ultra);
    assert_eq!(v.view_distance, 24);
    assert_eq!(v.lod, LodMode::Far);
    assert!(v.matches_preset(VideoPreset::Ultra));

    // The four bundles are pairwise distinct — applying one is always
    // visible, which is exactly what the old label-only cycle was not.
    let bundles = [
        VideoPreset::Fast,
        VideoPreset::Balanced,
        VideoPreset::High,
        VideoPreset::Ultra,
    ]
    .map(|p| p.bundle().expect("named presets own a bundle"));
    for i in 0..bundles.len() {
        for j in i + 1..bundles.len() {
            assert_ne!(bundles[i], bundles[j], "bundles {i}/{j} are identical");
        }
    }
    assert_eq!(VideoPreset::Custom.bundle(), None);

    // Opt-in extras survive a preset change: a bundle never quietly
    // turns an invented effect on.
    v.dynamic_lights = true;
    v.apply_preset(VideoPreset::Fast);
    assert!(
        v.dynamic_lights,
        "the bundle does not own the opt-in extras"
    );
    assert!(!v.comfort_exposure && !v.indirect_light_bounce);

    // `Custom` only records that the player tuned something by hand.
    let before = v.clone();
    v.apply_preset(VideoPreset::Custom);
    assert_eq!(v.preset, VideoPreset::Custom);
    assert_eq!(v.view_distance, before.view_distance);
    assert_eq!(v.clouds, before.clouds);
    assert_eq!(v.lod, before.lod);
    assert!(!v.matches_preset(VideoPreset::High));

    // The `Preset` row cycles the four real bundles and applies each
    // one; it never selects `Custom`, which applies nothing.
    let mut ui = UiState::new();
    ui.settings_layout = SettingsLayoutMode::MeguTabbed;
    ui.screen = Screen::Settings(SettingsTab::Video);
    let mut cycled = Vec::new();
    for _ in 0..4 {
        let actions = ui.adjust(WidgetId::VideoPreset, 1);
        assert_eq!(actions, vec![UiAction::SettingsChanged]);
        let preset = ui.settings.video.preset;
        assert_ne!(preset, VideoPreset::Custom, "the row never selects Custom");
        assert!(
            ui.settings.video.matches_preset(preset),
            "{preset:?} must apply its own bundle"
        );
        cycled.push(preset);
    }
    assert_eq!(
        cycled,
        vec![
            VideoPreset::High,
            VideoPreset::Ultra,
            VideoPreset::Fast,
            VideoPreset::Balanced,
        ]
    );

    // The reverse direction walks the same ring, and `Custom` re-enters
    // it rather than becoming a dead stop.
    assert_eq!(VideoPreset::Fast.cycle_bundle(-1), VideoPreset::Ultra);
    assert_eq!(VideoPreset::Ultra.cycle_bundle(-1), VideoPreset::High);
    assert_eq!(VideoPreset::Custom.cycle_bundle(1), VideoPreset::Fast);
    assert_eq!(VideoPreset::Custom.cycle_bundle(-1), VideoPreset::Ultra);
    for preset in [
        VideoPreset::Fast,
        VideoPreset::Balanced,
        VideoPreset::High,
        VideoPreset::Ultra,
    ] {
        assert_eq!(
            preset.cycle_bundle(-1).cycle_bundle(1),
            preset,
            "{preset:?} ring is not closed"
        );
    }
}

/// The claim map's entrance: the host's keybind path opens it with the
/// local language/scale and the player's chunk, and re-opening keeps
/// the synced cells instead of resetting them.
#[test]
fn open_and_toggle_claims_ui_syncs_lang_scale_and_center() {
    let mut ui = UiState::new();
    // The binding ships live, so `KeyM` reaches the host's dispatch
    // without any first-run setup.
    assert_eq!(ui.keybind_binding(KEYBIND_MEGU_CLAIMS), "KeyM");
    assert_eq!(
        ui.settings.extra_keybinds.get(KEYBIND_MEGU_CLAIMS),
        Some(&KEYBIND_MEGU_CLAIMS_DEFAULT.to_owned())
    );

    ui.settings.language = LanguageSetting::Japanese;
    ui.settings.gui_scale = 2;
    // `true` = "opened": the host releases the mouse grab and requests
    // a `ClaimsWorld` sync on that edge.
    assert!(ui.toggle_claims_ui("minecraft:overworld", (12, -7)));
    let claims = ui.claims_ui.as_ref().expect("overlay opened");
    assert_eq!(claims.lang, UiLang::Ja);
    assert_eq!(claims.ui_scale, 2);
    assert_eq!(claims.dimension, "minecraft:overworld");
    assert_eq!(claims.center, (12, -7));
    assert_eq!(claims.cursor, (12, -7));

    // Sync one cell while the overlay is up — what the host does with a
    // `claims_sync` batch.
    ui.claims_ui
        .as_mut()
        .expect("overlay open")
        .apply_chunk_update(
            12,
            -7,
            Some(crate::claims_ui::ClaimChunkCell {
                state: crate::claims_ui::ChunkClaimState::OwnedBySelf,
                forceloaded: false,
                sub_claim: None,
            }),
        );
    assert!(!ui.toggle_claims_ui("minecraft:overworld", (12, -7)));
    assert!(ui.claims_ui.is_none(), "the second toggle closes it");

    // Closing drops the overlay state: the next open is a fresh surface
    // the host re-syncs, never a stale snapshot.
    assert!(ui.toggle_claims_ui("minecraft:overworld", (13, -7)));
    let claims = ui.claims_ui.as_ref().expect("overlay reopened");
    assert_eq!(claims.center, (13, -7));
    assert_eq!(
        claims.state_at(12, -7),
        crate::claims_ui::ChunkClaimState::Unclaimed,
        "a closed overlay keeps no claim data"
    );

    // Re-syncing the *open* overlay (`open_claims_ui` is also the
    // Refresh seam) keeps its cells and only recenters.
    ui.claims_ui
        .as_mut()
        .expect("overlay open")
        .apply_chunk_update(
            12,
            -7,
            Some(crate::claims_ui::ClaimChunkCell {
                state: crate::claims_ui::ChunkClaimState::OwnedBySelf,
                forceloaded: false,
                sub_claim: None,
            }),
        );
    ui.open_claims_ui("minecraft:overworld", (14, -7));
    let claims = ui.claims_ui.as_ref().expect("overlay open");
    assert_eq!(claims.center, (14, -7));
    assert_eq!(
        claims.state_at(12, -7),
        crate::claims_ui::ChunkClaimState::OwnedBySelf
    );
    assert_eq!(claims.claims_used, 1, "re-syncing is not a snapshot reset");

    // A dimension change drops the previous dimension's cells.
    ui.open_claims_ui("minecraft:the_nether", (14, -7));
    let claims = ui.claims_ui.as_ref().expect("overlay open");
    assert_eq!(claims.dimension, "minecraft:the_nether");
    assert_eq!(
        claims.state_at(12, -7),
        crate::claims_ui::ChunkClaimState::Unclaimed
    );

    // `Reset All` restores the shipped default rather than unbinding it.
    assert!(ui.rebind_key(KEYBIND_MEGU_CLAIMS, "KeyN"));
    assert_eq!(ui.keybind_binding(KEYBIND_MEGU_CLAIMS), "KeyN");
    ui.reset_all_keybinds();
    assert_eq!(ui.keybind_binding(KEYBIND_MEGU_CLAIMS), "KeyM");
}
