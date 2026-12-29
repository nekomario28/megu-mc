// SPDX-License-Identifier: LGPL-3.0-or-later
//! Entity staging tests: rigs, BER, particles, flames, skins and lighting.

use super::*;

#[test]
pub(in crate::window) fn entity_staging_adapter_reads_live_world_light() {
    let live = LiveSession::offline_with_null_audio();
    assert_eq!(sample_live_entity_light(&live, 0.25, 64.0, -0.25), (0, 15));
}

/// A held map projects into one first-person surface without any renderer.
#[test]
pub(in crate::window) fn a_held_map_projects_a_first_person_surface() {
    let mut ui = UiState::new();
    let pixels: Arc<[[u8; 4]]> = Arc::from(vec![[0u8; 4]; 128 * 128]);
    ui.hud.held_map = Some(Arc::new(megu_ui::state::HudMap {
        id: 0,
        scale: 1,
        locked: true,
        pixels,
        icons: Vec::new(),
    }));
    let (_event_tx, incoming) = mpsc::sync_channel(8);
    let (outgoing, _command_rx) = mpsc::sync_channel(8);
    let live = LiveSession::with_channels(incoming, outgoing);
    let mut cache = LiveEntityRenderCache::default();
    let viewmodel = FirstPersonViewmodel::default();

    let staged = live_map_stages(
        &ui,
        Some(&live),
        &mut cache,
        &viewmodel,
        [0.0, 0.0, 0.0],
    );
    assert_eq!(staged.len(), 1, "one held map, one staged surface");
    assert_eq!(staged[0].kind, LiveMapSurfaceKind::FirstPerson);
    assert!(staged[0].viewmodel_space, "the held map rides the hand pass");
    assert!(
        !staged[0].pose_ops.is_empty(),
        "the pose chain is what places the surface in the hand"
    );
    assert!(Arc::ptr_eq(&staged[0].map, ui.hud.held_map.as_ref().unwrap()));

    // No held map: the same frame stages nothing rather than an empty
    // surface the renderer would have to filter.
    ui.hud.held_map = None;
    let staged = live_map_stages(&ui, Some(&live), &mut cache, &viewmodel, [0.0, 0.0, 0.0]);
    assert!(staged.is_empty());
}

/// `ExperienceOrbRenderer` billboards one quad: the camera basis is
/// transported in the pose *and* folded into the mesh fingerprint, so a
/// cached orb turns with the camera instead of freezing at spawn facing.
#[test]
pub(in crate::window) fn orb_rig_billboards_to_the_camera_and_rebuilds_when_it_turns() {
    let mut live = LiveSession::offline_with_null_audio();
    window_test_add_entity(
        &mut live,
        90,
        i32::from(EXPERIENCE_ORB_ENTITY_TYPE_ID),
        [0.0, 64.0, 0.0],
    );
    let spec = *live.entity_rig(90).expect("the orb owns a rig");
    assert_eq!(spec.entity_type_id, EXPERIENCE_ORB_ENTITY_TYPE_ID);
    let tracked = live.world.entities.get(&90);
    let mut cache = LiveEntityRenderCache::default();
    let mut refs = Vec::new();
    let front = test_camera_basis();
    stage_live_entity(
        &live,
        &mut cache,
        &mut refs,
        None,
        None,
        90,
        spec,
        [0.0, 64.0, 0.0],
        tracked,
        front,
        0.05,
    );
    let key_front = cache.entity_meshes[&90].key;
    let quad_front = cache.entity_meshes[&90].mesh.quads[0].positions;

    // The same camera reuses the cached mesh.
    stage_live_entity(
        &live,
        &mut cache,
        &mut refs,
        None,
        None,
        90,
        spec,
        [0.0, 64.0, 0.0],
        tracked,
        front,
        0.05,
    );
    assert_eq!(
        cache.entity_meshes[&90].key, key_front,
        "an unchanged camera must not rebuild the orb"
    );

    // A quarter turn of the camera changes the fingerprint and the quad.
    let side = [[0.0, 0.0, -1.0], [0.0, 1.0, 0.0]];
    stage_live_entity(
        &live,
        &mut cache,
        &mut refs,
        None,
        None,
        90,
        spec,
        [0.0, 64.0, 0.0],
        tracked,
        side,
        0.05,
    );
    assert_ne!(cache.entity_meshes[&90].key, key_front);
    let quad_side = cache.entity_meshes[&90].mesh.quads[0].positions;
    assert_ne!(
        quad_front, quad_side,
        "the billboard quad must follow the camera basis"
    );
}

#[test]
pub(in crate::window) fn entity_interpolation_smooths_pose_locomotion_and_hurt_flash() {
    let mut live = LiveSession::offline_with_null_audio();
    window_test_add_entity(&mut live, 90, 124, [0.0, 64.0, 0.0]);
    let mut cache = LiveEntityRenderCache::default();
    {
        let tracked = live.world.entities.get_mut(&90).unwrap();
        tracked.yaw_deg = 350.0;
        tracked.head_yaw_deg = 350.0;
        tracked.pitch_deg = 10.0;
    }
    // One server refresh interval (50 ms) reproduces the legacy
    // constant-0.5 blend exactly, so the assertions still pin the curve.
    let dt = 0.05;
    let first = interpolate_entity(
        &mut cache,
        90,
        [0.0, 64.0, 0.0],
        live.world.entities.get(&90),
        dt,
    );
    assert_eq!(first.body_yaw, 350.0);

    {
        let tracked = live.world.entities.get_mut(&90).unwrap();
        tracked.yaw_deg = 10.0;
        tracked.head_yaw_deg = 10.0;
        tracked.pitch_deg = 20.0;
        tracked.hurt_ticks = 10;
        tracked.vel = [0.25, 0.0, 0.0];
    }
    let next = interpolate_entity(
        &mut cache,
        90,
        [2.0, 64.0, 0.0],
        live.world.entities.get(&90),
        dt,
    );
    // `exp_decay_exact` reproduces the legacy half-blend; the frame delta
    // arrives as f32, so the curve lands within a few ulps of 0.5.
    assert!((next.position[0] - 1.0).abs() < 1.0e-6);
    assert!(next.body_yaw.abs() < 1.0e-4);
    assert!(next.head_yaw.abs() < 1.0e-4);
    assert!((next.pitch - 15.0).abs() < 1.0e-5);
    assert!((next.hurt_ticks - 5.0).abs() < 1.0e-5);
    // `limb_swing` stays unbounded (Vanilla `WalkAnimationState.position`);
    // wrapping at `TAU` before `0.6662` multiplication caused a 120.5° leg snap.
    assert!((next.limb_swing - 8.0).abs() < 1.0e-5);
    assert!((next.limb_swing_amount - 0.5).abs() < 1.0e-5);
    // Vanilla `getOverlayCoords` is the constant red `OverlayTexture` row
    // for the whole `hurtTime > 0` window — no 10-tick ramp — so every
    // positive sample resolves the same overlay and only the release
    // returns to `NO_OVERLAY`.
    let hurt = live_entity_overlay(next.hurt_ticks, ENTITY_WHITE_OVERLAY_NONE);
    assert_eq!(
        hurt,
        entity_overlay(10, ENTITY_WHITE_OVERLAY_NONE),
        "the interpolated sample resolves the same sheet texel as a fresh hit"
    );
    assert_eq!(live_entity_overlay(10.0, 0.0), hurt);
    assert_eq!(live_entity_overlay(0.6, 0.0), hurt);
    assert_eq!(live_entity_overlay(0.0, 0.0), OVERLAY_NO_OVERLAY);
    assert_eq!(live_entity_overlay(0.4, 0.0), OVERLAY_NO_OVERLAY);
    assert_eq!(overlay_hurt_red(), hurt);
}

/// Vanilla multiplies an undyed entity's texture by white: the
/// `rendertype_entity_solid` vertex colour is `[1, 1, 1]` and the only
/// colour multiplies are the dyeable-layer `setColor` values carried by
/// `EntityVisualLayers::base_tint`. This is the regression guard for the
/// retired golden-ratio palette that tinted every rig by type id.
#[test]
pub(in crate::window) fn live_entity_base_tint_is_neutral_white() {
    let mut live = LiveSession::offline_with_null_audio();
    // A plain zombie (type id 124) is neither dyed nor hurt.
    window_test_add_entity(&mut live, 60, 124, [0.0, 64.0, 0.0]);
    let tracked = live.world.entities.get(&60);
    let overlay = live_entity_overlay(
        tracked.map_or(0.0, |entity| f32::from(entity.hurt_ticks)),
        ENTITY_WHITE_OVERLAY_NONE,
    );
    assert_eq!(overlay, OVERLAY_NO_OVERLAY);
    assert_eq!(overlay_tint_projection(overlay), [1.0, 1.0, 1.0]);
    assert_eq!(
        NEUTRAL_ENTITY_TINT,
        overlay_tint_projection(OVERLAY_NO_OVERLAY)
    );
    // Negative control: the retired palette walked the golden ratio over
    // the type id at s=0.5/v=0.85, which is never white. The zombie's own
    // type id (124) is in the set, so restoring the hue walk on the
    // default path makes this control compare equal and fail.
    for entity_type_id in [0, 42, 110, 124] {
        let hue = (f64::from(entity_type_id) * 0.618_033_988_749_895).fract() as f32;
        let invented = hsv_to_rgb_f32(hue, 0.5, 0.85);
        assert_ne!(invented, NEUTRAL_ENTITY_TINT);
        assert_ne!(
            overlay_tint_projection(overlay),
            invented,
            "entity type {entity_type_id} must not carry the golden-ratio hue"
        );
    }
}

/// Task-1 regression: a hurt entity stages the vanilla `OverlayTexture`
/// hurt texel `(1.0, 0.0, 0.0, 0.698)` (`0xB20000FF`), and the base albedo
/// is *not* rewritten to a red multiply — the `entity_translucent` shell
/// vertex carries the sheet colour in its overlay attribute while its
/// vertex colour stays the entity's white `ColorModulator`. An unhurt
/// entity keeps `NO_OVERLAY`, the `mix` identity.
#[test]
pub(in crate::window) fn hurt_entity_stages_the_vanilla_overlay_not_a_red_albedo() {
    let mut live = LiveSession::offline_with_null_audio();
    // `minecraft:slime` (type id 93) — the live rig that emits
    // `SlimeOuterLayer` quads.
    window_test_add_entity(&mut live, 70, 93, [0.0, 64.0, 0.0]);
    {
        let tracked = live.world.entities.get_mut(&70).expect("slime tracked");
        tracked.hurt_ticks = 10;
    }
    let spec = *live.entity_rig(70).expect("slime rig");
    assert!(spec.translucent_shell, "the slime owns the gel layer");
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
    let (_, origin, tint, light, overlay) = *refs.first().expect("the slime stages");
    // The sheet's red hurt row: `[1.0, 0.0, 0.0, 178/255]`, not the retired
    // `[1.0, 0.45, 0.45]` albedo multiply.
    assert_eq!([overlay[0], overlay[1], overlay[2]], [1.0, 0.0, 0.0]);
    assert!(
        (overlay[3] - 178.0 / 255.0).abs() < 1.0e-6,
        "alpha is the sheet's 0xB2 byte: {}",
        overlay[3]
    );
    assert_eq!(overlay, overlay_hurt_red());
    // The opaque lane's tint is the overlay *projection*, never a
    // hand-written red: unhurt would be exactly white.
    assert_eq!(tint, overlay_tint_projection(overlay));
    assert_eq!(overlay_tint_projection(OVERLAY_NO_OVERLAY), [1.0; 3]);

    // Production shell staging: every `entity_translucent` vertex of the
    // hurt slime carries the same overlay and keeps white in `color`.
    let shell_quads = cache
        .entity_meshes
        .get(&70)
        .expect("slime rig cached")
        .translucent_shell
        .quads
        .len();
    assert!(shell_quads > 0, "the gel layer has quads");
    cache.translucent_shell_refs = vec![(
        70,
        origin,
        NEUTRAL_ENTITY_TINT,
        pack_vanilla_particle_light(light.0, light.1),
        [0.0, 0.0, 1.0, 1.0],
        overlay,
    )];
    let mut lit = EntityFxLitGeometry::default();
    stage_cached_translucent_shells(&cache, &mut lit);
    assert_eq!(lit.quad_counts(), (0, shell_quads));
    assert!(
        lit.translucent_vertices
            .iter()
            .all(|vertex| vertex.overlay == overlay),
        "every shell vertex carries the vanilla overlay texel"
    );
    assert!(
        lit.translucent_vertices
            .iter()
            .all(|vertex| vertex.color == [1.0, 1.0, 1.0, 1.0]),
        "the hurt feedback must not ride the base albedo"
    );

    // Unhurt control: the same staging path stamps `NO_OVERLAY`, so the
    // shader's `mix` is the identity and the gel renders unchanged.
    cache.translucent_shell_refs[0].5 = OVERLAY_NO_OVERLAY;
    let mut plain = EntityFxLitGeometry::default();
    stage_cached_translucent_shells(&cache, &mut plain);
    assert_eq!(plain.quad_counts(), (0, shell_quads));
    assert!(
        plain
            .translucent_vertices
            .iter()
            .all(|vertex| vertex.overlay == OVERLAY_NO_OVERLAY)
    );
}

/// The metadata-id -> variant-name tables now come from `mob_variants`
/// in `assets/vanilla_world_facts_1211.json` (the extractor's
/// registration-order tables); these pins keep a reorder from silently
/// swapping textures. Out-of-range ids must resolve to `None` so the
/// entity keeps its default sheet.
#[test]
#[cfg(megu_vanilla_data)]
pub(in crate::window) fn mob_variant_names_follow_the_pinned_jar_orders() {
    let facts = world_facts_test();
    assert_eq!(facts.mob_variant_name("wolf", 0), Some("pale"));
    assert_eq!(facts.mob_variant_name("wolf", 8), Some("striped"));
    assert_eq!(facts.mob_variant_name("wolf", 9), None);
    assert_eq!(facts.mob_variant_name("cat", 0), Some("tabby"));
    assert_eq!(facts.mob_variant_name("cat", 10), Some("all_black"));
    assert_eq!(facts.mob_variant_name("cat", 11), None);
    assert_eq!(facts.mob_variant_name("frog", 2), Some("cold"));
    assert_eq!(facts.mob_variant_name("fox", 1), Some("snow"));
    assert_eq!(facts.mob_variant_name("axolotl", 4), Some("blue"));
    assert_eq!(facts.mob_variant_name("parrot", 0), Some("red_blue"));
    assert_eq!(facts.mob_variant_name("boat", 8), Some("bamboo"));
    assert_eq!(facts.mob_variant_name("horse", 0), Some("white"));
    assert_eq!(facts.mob_variant_name("horse", 6), Some("dark_brown"));
    assert_eq!(facts.mob_variant_name("horse", 7), None);
    assert_eq!(facts.mob_variant_name("rabbit", 5), Some("salt"));
    // `cfy$g.EVIL` sits outside the `0..=6` ordinal run at `bipush 99`.
    assert_eq!(facts.mob_variant_name("rabbit", 99), Some("evil"));
    assert_eq!(facts.mob_variant_name("rabbit", 6), None);
    assert_eq!(facts.mob_variant_name("cow", 0), None);

    // The production seam resolves through the same artifact: the
    // process-wide install above is what `vanilla_mob_variant_name`
    // reads, and `chest_boat` shares the boat table.
    assert_eq!(vanilla_mob_variant_name("wolf", 0), Some("pale"));
    assert_eq!(vanilla_mob_variant_name("chest_boat", 0), Some("oak"));
    assert_eq!(vanilla_mob_variant_name("rabbit", 99), Some("evil"));

    // `chm` marking id 0 is `NONE` (no overlay sheet); ids 1..=4 name
    // the four marking sheets. Markings have no world-facts coverage
    // yet, so the ordinal list stays.
    assert_eq!(vanilla_horse_marking_name(0), None);
    assert_eq!(vanilla_horse_marking_name(1), Some("white"));
    assert_eq!(vanilla_horse_marking_name(4), Some("blackdots"));
    assert_eq!(vanilla_horse_marking_name(5), None);

    assert_eq!(
        horse_armor_material("minecraft:diamond_horse_armor"),
        Some("diamond")
    );
    assert_eq!(
        horse_armor_material("minecraft:iron_horse_armor"),
        Some("iron")
    );
    assert_eq!(horse_armor_material("minecraft:diamond_chestplate"), None);
}

/// `entity_default_textures` and `entity_shadow_radii` are loaded from the
/// same artifact. The reader must distinguish a fixed sheet from the
/// ordered candidates of a stateful renderer (`arrow`) and from a purely
/// state-driven one (`player`), downgrade the `rabbit` row its
/// `mob_variants` contradicts, and carry the constructor-chain shadow
/// radius (`giant` = `0.5F * 6.0F`).
#[test]
#[cfg(megu_vanilla_data)]
pub(in crate::window) fn entity_texture_and_shadow_facts_come_from_the_artifact() {
    use crate::world_facts::EntityDefaultTexture;
    let facts = world_facts_test();
    assert!(facts.has_entity_facts());
    assert_eq!(
        facts.entity_default_texture("minecraft:allay"),
        Some(EntityDefaultTexture::Constant("entity/allay/allay"))
    );
    assert_eq!(
        facts.entity_default_texture("armor_stand"),
        Some(EntityDefaultTexture::Constant("entity/armorstand/wood"))
    );
    assert_eq!(
        facts.entity_default_texture("player"),
        Some(EntityDefaultTexture::StateDriven)
    );
    let Some(EntityDefaultTexture::Candidates(arrow)) = facts.entity_default_texture("arrow")
    else {
        panic!("arrow keeps its ordered getTextureLocation candidates");
    };
    assert_eq!(
        arrow.iter().map(String::as_str).collect::<Vec<_>>(),
        [
            "entity/projectiles/tipped_arrow",
            "entity/projectiles/arrow"
        ]
    );
    // `RabbitRenderer` branches on `Rabbit.Variant.EVIL`, and
    // `mob_variants.rabbit` carries the seven variants, so the extractor's
    // single inline `entity/rabbit/toast` sheet is not a default.
    assert_eq!(
        facts.entity_default_texture("rabbit"),
        Some(EntityDefaultTexture::StateDriven)
    );

    assert_eq!(facts.entity_shadow_radius("zombie"), Some(0.5));
    assert_eq!(facts.entity_shadow_radius("boat"), Some(0.8));
    assert_eq!(facts.entity_shadow_radius("giant"), Some(3.0));
    assert_eq!(facts.entity_shadow_radius("armor_stand"), Some(0.0));
    assert_eq!(facts.entity_shadow_radius("minecraft:allay"), Some(0.4));
    assert_eq!(facts.entity_shadow_radius("minecraft:not_an_entity"), None);
    assert_eq!(facts.entity_shadow_opacity("item"), Some(0.75));
    assert_eq!(facts.entity_shadow_opacity("experience_orb"), Some(0.75));
    assert_eq!(facts.entity_shadow_opacity("zombie"), Some(1.0));
    assert_eq!(facts.entity_shadow_opacity("minecraft:not_an_entity"), None);
}

/// `slim_arms` follows the same UUID parity `resolve_player`/
/// `default_skin_for_uuid` reads: two player entities whose UUIDs hash
/// to different arm widths must stage different `slim_arms` values.
#[test]
pub(in crate::window) fn rig_pose_slim_arms_follows_player_uuid_parity() {
    let mut live = LiveSession::offline_with_null_audio();
    let slim_uuid = [0u8; 16];
    let wide_uuid = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 9];
    assert!(default_skin_for_uuid(slim_uuid).1, "hash 0 is slim");
    assert!(!default_skin_for_uuid(wide_uuid).1, "hash 9 is wide");
    let (slim_eid, wide_eid) = (41, 42);
    window_test_add_entity(&mut live, slim_eid, 128, [0.0, 64.0, 0.0]);
    window_test_add_entity(&mut live, wide_eid, 128, [8.0, 64.0, 0.0]);
    live.world.entities.get_mut(&slim_eid).unwrap().uuid = slim_uuid;
    live.world.entities.get_mut(&wide_eid).unwrap().uuid = wide_uuid;
    let slim_tracked = live.world.entities.get(&slim_eid);
    let wide_tracked = live.world.entities.get(&wide_eid);
    assert!(
        entity_rig_pose(&live, slim_eid, slim_tracked)
            .base
            .slim_arms
    );
    assert!(
        !entity_rig_pose(&live, wide_eid, wide_tracked)
            .base
            .slim_arms
    );
}

#[test]
pub(in crate::window) fn rig_pose_slim_arms_prefers_resolved_skin_over_uuid_parity() {
    let mut live = LiveSession::offline_with_null_audio();
    let slim_uuid = [0u8; 16];
    let wide_uuid = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 9];
    assert!(default_skin_for_uuid(slim_uuid).1, "hash 0 defaults slim");
    assert!(!default_skin_for_uuid(wide_uuid).1, "hash 9 defaults wide");

    let (slim_eid, wide_eid) = (41, 42);
    window_test_add_entity(&mut live, slim_eid, 128, [0.0, 64.0, 0.0]);
    window_test_add_entity(&mut live, wide_eid, 128, [8.0, 64.0, 0.0]);
    live.world.entities.get_mut(&slim_eid).unwrap().uuid = slim_uuid;
    live.world.entities.get_mut(&wide_eid).unwrap().uuid = wide_uuid;

    let tmp = std::env::temp_dir().join(format!(
        "megu-slim-override-test-{}",
        std::process::id()
    ));
    let mut skins = crate::player_skins::PlayerSkinCache::new(&tmp);
    skins.insert_for_test(crate::player_skins::ResolvedPlayerSkin {
        uuid: slim_uuid,
        skin_rgba: vec![255; 64 * 64 * 4],
        width: 64,
        height: 64,
        slim: false,
        cape_rgba: None,
        source: crate::player_skins::SkinSource::DiskCache,
    });
    skins.insert_for_test(crate::player_skins::ResolvedPlayerSkin {
        uuid: wide_uuid,
        skin_rgba: vec![255; 64 * 64 * 4],
        width: 64,
        height: 64,
        slim: true,
        cape_rgba: None,
        source: crate::player_skins::SkinSource::DiskCache,
    });

    let slim_tracked = live.world.entities.get(&slim_eid);
    let wide_tracked = live.world.entities.get(&wide_eid);
    assert!(
        !entity_rig_pose_with_skins(&live, slim_eid, slim_tracked, Some(&skins))
            .base
            .slim_arms,
        "wide resolved skin must override slim UUID parity"
    );
    assert!(
        entity_rig_pose_with_skins(&live, wide_eid, wide_tracked, Some(&skins))
            .base
            .slim_arms,
        "slim resolved skin must override wide UUID parity"
    );
    assert!(!resolve_player_slim_arms(slim_uuid, Some(&skins)));
    assert!(resolve_player_slim_arms(wide_uuid, Some(&skins)));
    let _ = std::fs::remove_dir_all(&tmp);
}

/// `PlayerModel.createMesh` (`fwp` 268-380) builds the six
/// second-layer boxes for every player unconditionally —
/// `PlayerRenderer.setModelProperties` (`gpo` 79-100) hides each one
/// per `PlayerModelPart` — so the staged pose must carry
/// `enable_skin_3d_layers` for player rigs (remote rows resolve
/// through `entity_rigs`; the local mirror is a player by
/// construction). Non-player rigs keep it off: their inflated shell
/// is the stylized overlay, not a vanilla layer.
#[test]
pub(in crate::window) fn rig_pose_enables_skin_3d_layers_for_players_only() {
    let mut live = LiveSession::offline_with_null_audio();
    window_test_add_entity(&mut live, 41, 128, [0.0, 64.0, 0.0]);
    window_test_add_entity(&mut live, 42, 114, [8.0, 64.0, 0.0]); // zombie
    let player_tracked = live.world.entities.get(&41);
    let mob_tracked = live.world.entities.get(&42);
    assert!(
        entity_rig_pose(&live, 41, player_tracked)
            .base
            .enable_skin_3d_layers,
        "remote player rigs emit the PlayerModel second layer"
    );
    assert!(
        !entity_rig_pose(&live, 42, mob_tracked)
            .base
            .enable_skin_3d_layers,
        "non-player rigs keep the stylized overlay gated off"
    );
    // The local mirror has no `entity_rigs` row — the session's
    // player id is the `is_player` owner there.
    live.world.local_player_entity_id = Some(43);
    assert!(
        entity_rig_pose(&live, 43, None).base.enable_skin_3d_layers,
        "the local player mirror emits the PlayerModel second layer"
    );
    live.world.local_player_entity_id = None;
    assert!(
        !entity_rig_pose(&live, 43, None).base.enable_skin_3d_layers,
        "an untracked non-local id stays off"
    );
}

#[test]
pub(in crate::window) fn play_world_launch_failure_surfaces_visible_status() {
    let mut app = GpuApp::new(GpuCliConfig {
        server_bin: Some(std::path::PathBuf::from("/nonexistent/megu-integrated")),
        ..GpuCliConfig::default()
    });
    app.dispatch_ui_action(&UiAction::PlayWorld {
        name: "New World".to_string(),
        seed: Some(7),
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.pending_singleplayer_launch.is_some()
        && std::time::Instant::now() < deadline
    {
        app.poll_pending_singleplayer_launch();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(
        app.pending_singleplayer_launch.is_none(),
        "background singleplayer launch did not settle within 5s"
    );
    // The failure is visible on Title/Singleplayer screens, not just
    // the HUD chat line those screens never draw (BUG-SP2).
    let status = app.ui.title_status.as_deref().unwrap_or_default();
    assert!(
        status.contains("Singleplayer") && status.contains("New World"),
        "title_status did not capture the failure: {status:?}"
    );
    assert!(app
        .status_messages()
        .iter()
        .any(|m| m.contains("Singleplayer")));
}

#[test]
pub(in crate::window) fn host_ram_pressure_trims_on_low_available_and_ignores_missing_data() {
    let snap = |total: Option<u64>, avail: Option<u64>, rss: Option<u64>| HostMetricsSnapshot {
        mem_total_mib: total,
        mem_available_mib: avail,
        process_rss_mib: rss,
        ..HostMetricsSnapshot::default()
    };
    // No memory data at all -> the guard idles (fail-safe).
    assert_eq!(
        host_ram_pressure(&HostMetricsSnapshot::default(), 0, 8192),
        HostRamPressure::Clear
    );
    // Comfortable headroom on an 8 GiB host -> Clear.
    assert_eq!(
        host_ram_pressure(&snap(Some(8192), Some(6000), Some(1500)), 0, 8192),
        HostRamPressure::Clear
    );
    // Available under the 10% reserve (800 MiB) -> Trim.
    assert_eq!(
        host_ram_pressure(&snap(Some(8192), Some(700), Some(1500)), 0, 8192),
        HostRamPressure::Trim
    );
    // Under half the reserve (or the 256 MiB floor) -> Emergency,
    // even with a huge user cap — the cap never disables the guard.
    assert_eq!(
        host_ram_pressure(&snap(Some(8192), Some(300), Some(1500)), u32::MAX, 8192),
        HostRamPressure::Emergency
    );
    assert_eq!(
        host_ram_pressure(&snap(Some(8192), Some(200), Some(1500)), 0, 8192),
        HostRamPressure::Emergency
    );
    // Auto budget = total/4 clamped [1 GiB, 8 GiB]: RSS over it -> Trim.
    assert_eq!(
        host_ram_pressure(&snap(Some(8192), Some(6000), Some(3000)), 0, 8192),
        HostRamPressure::Trim
    );
    // A user cap above the Auto share trims sooner; below it, later.
    assert_eq!(
        host_ram_pressure(&snap(Some(8192), Some(6000), Some(2500)), 2048, 8192),
        HostRamPressure::Trim
    );
    assert_eq!(
        host_ram_pressure(&snap(Some(8192), Some(6000), Some(2500)), 4096, 8192),
        HostRamPressure::Clear
    );
    // Missing total falls back to the UI-detected host total.
    assert_eq!(
        host_ram_pressure(&snap(None, Some(6000), Some(9000)), 0, 8192),
        HostRamPressure::Trim
    );
}

#[test]
pub(in crate::window) fn host_ram_pressure_trims_on_rss_when_available_is_unknown() {
    let snap = |total: Option<u64>, avail: Option<u64>, rss: Option<u64>| HostMetricsSnapshot {
        mem_total_mib: total,
        mem_available_mib: avail,
        process_rss_mib: rss,
        ..HostMetricsSnapshot::default()
    };
    // Auto budget for a 4 GiB host is total/4 = 1024 MiB, so 2048 is over.
    assert_eq!(
        host_ram_pressure(&snap(Some(4096), None, Some(2048)), 0, 8192),
        HostRamPressure::Trim
    );
    // The same RSS under an explicit 4096 MiB cap -> Clear.
    assert_eq!(
        host_ram_pressure(&snap(Some(4096), None, Some(2048)), 4096, 8192),
        HostRamPressure::Clear
    );
    // Exactly at budget is not over it.
    assert_eq!(
        host_ram_pressure(&snap(Some(4096), None, Some(1024)), 0, 8192),
        HostRamPressure::Clear
    );
    // No RSS reading either -> nothing to judge -> Clear, never Emergency.
    assert_eq!(
        host_ram_pressure(&snap(Some(4096), None, None), 0, 8192),
        HostRamPressure::Clear
    );
}

/// C5: wire-id fallback maps the 1.21.1
/// `BuiltInRegistries.BLOCK_ENTITY_TYPE` ids for the renderable
/// families and rejects the rest (spawner=9 has no BER mesh).
#[test]
pub(in crate::window) fn block_entity_wire_ids_map_to_ber_families() {
    let be = |kind: i32| TrackedBlockEntity {
        kind,
        nbt_bytes: Vec::new(),
    };
    assert_eq!(
        classify_tracked_block_entity(&be(1)),
        Some(VanillaBerExtendedKind::Chest)
    );
    assert_eq!(
        classify_tracked_block_entity(&be(7)),
        Some(VanillaBerExtendedKind::Sign)
    );
    assert_eq!(
        classify_tracked_block_entity(&be(14)),
        Some(VanillaBerExtendedKind::Beacon)
    );
    assert_eq!(
        classify_tracked_block_entity(&be(32)),
        Some(VanillaBerExtendedKind::Campfire)
    );
    assert_eq!(
        classify_tracked_block_entity(&be(40)),
        Some(VanillaBerExtendedKind::DecoratedPot)
    );
    assert_eq!(
        classify_tracked_block_entity(&be(24)),
        Some(VanillaBerExtendedKind::Bed)
    );
    assert_eq!(classify_tracked_block_entity(&be(9)), None);
    assert_eq!(classify_tracked_block_entity(&be(0)), None);
}

/// R-2: every family the audit found dropped — conduit, piston head,
/// moving piston, end portal, end gateway — must classify from its NBT
/// `id` exactly as Vanilla's `BlockEntityRenderers` registration does, and
/// each classified kind must own a non-empty production template mesh.
#[test]
pub(in crate::window) fn dropped_ber_families_classify_and_build_production_meshes() {
    let be_from_id = |id: &str| TrackedBlockEntity {
        kind: 0,
        // Anonymous NBT compound: `0x0a` root, one string entry named
        // `id`, End terminator — the shape chunk payloads carry.
        nbt_bytes: {
            let mut out = vec![0x0a, 0x08, 0x00, 0x02, b'i', b'd'];
            out.extend_from_slice(&(id.len() as u16).to_be_bytes());
            out.extend_from_slice(id.as_bytes());
            out.push(0x00);
            out
        },
    };
    let cases = [
        ("minecraft:conduit", VanillaBerExtendedKind::Conduit),
        (
            "minecraft:piston_head",
            VanillaBerExtendedKind::MovingPiston,
        ),
        (
            "minecraft:moving_piston",
            VanillaBerExtendedKind::MovingPiston,
        ),
        ("minecraft:piston", VanillaBerExtendedKind::MovingPiston),
        ("minecraft:end_portal", VanillaBerExtendedKind::EndPortal),
        ("minecraft:end_gateway", VanillaBerExtendedKind::EndGateway),
    ];
    for (id, expected) in cases {
        let tracked = be_from_id(id);
        assert_eq!(
            classify_tracked_block_entity(&tracked),
            Some(expected),
            "classification of {id}"
        );
        let state = default_extended_ber_state(expected);
        assert_eq!(state.kind(), expected, "default state for {id}");
        assert!(
            !build_extended_ber_mesh(expected, state).quads.is_empty(),
            "template mesh for {id}"
        );
    }
}

/// The block-entity snapshot lane upgrades the sign/beacon/campfire/bed/
/// banner/lectern arms with the block-state facts the visual enum never
/// carried.
#[test]
pub(in crate::window) fn animated_ber_state_consumes_visual_snapshots() {
    use megu_client::world::{BlockEntityVisualSnapshot as S, BlockEntityVisualState as V};
    let identity = &mut |_: [i32; 3], target: f32| target;
    let sign_snapshot = S::Sign {
        front_lines: ["hi".to_owned(), String::new(), String::new(), String::new()],
        back_lines: [String::new(), String::new(), String::new(), String::new()],
        front_glowing: true,
        back_glowing: false,
        front_color: "white".to_owned(),
        back_color: "black".to_owned(),
        facing_or_rotation: 4,
        wall: true,
    };
    let inputs = BerVisualInputs {
        snapshot: Some(&sign_snapshot),
        beacon_yaw_rad: 0.0,
        sign_hanging: false,
    };
    let visual = V::Sign {
        front_lines: ["hi".to_owned(), String::new(), String::new(), String::new()],
        back_lines: [String::new(), String::new(), String::new(), String::new()],
        front_glowing: true,
        back_glowing: false,
    };
    let state = animated_ber_state(visual, [0; 3], 0.0, &inputs, identity)
        .expect("sign snapshot state");
    assert!(matches!(
        state,
        VanillaBerExtendedState::SignText {
            wall: true,
            glowing: true,
            front_lines: 1,
            back_lines: 0,
            ..
        }
    ));

    let lectern_snapshot = S::Lectern {
        has_book: true,
        facing: 2,
    };
    let lectern_inputs = BerVisualInputs {
        snapshot: Some(&lectern_snapshot),
        beacon_yaw_rad: 0.0,
        sign_hanging: false,
    };
    assert!(matches!(
        animated_ber_state(V::Generic, [0; 3], 0.0, &lectern_inputs, identity),
        Some(VanillaBerExtendedState::Lectern {
            has_book: true,
            facing: VanillaBerFacing::North,
        })
    ));

    let beacon_snapshot = S::Beacon {
        levels: 4,
        beam_sections: vec![(16, [1.0, 0.0, 0.0]), (8, [0.0, 0.0, 1.0])],
    };
    let beacon_inputs = BerVisualInputs {
        snapshot: Some(&beacon_snapshot),
        beacon_yaw_rad: 0.5,
        sign_hanging: false,
    };
    let state = animated_ber_state(
        V::Beacon {
            level: 4,
            primary_effect: 0,
            secondary_effect: 0,
        },
        [0; 3],
        0.0,
        &beacon_inputs,
        identity,
    )
    .expect("beacon snapshot state");
    assert!(matches!(
        state,
        VanillaBerExtendedState::BeaconSections { count: 2, beam_yaw, .. }
            if (beam_yaw - 0.5).abs() < f32::EPSILON
    ));
}

/// C5: the pose fingerprint changes on real pose deltas but ignores
/// sub-quantization jitter, so rig meshes are not rebuilt per frame.
#[test]
pub(in crate::window) fn entity_pose_key_detects_only_real_pose_changes() {
    let spec = megu_client_mesh::entity_rig::classify_entity_rig(114) // zombie
        .expect("zombie rig spec");
    let base = EntityPose::default();
    let key = entity_pose_key(spec, &base, None);
    let jitter = EntityPose {
        head_yaw_deg: 0.005, // < 1/64 quantization step
        ..EntityPose::default()
    };
    assert_eq!(entity_pose_key(spec, &jitter, None), key);
    let turned = EntityPose {
        head_yaw_deg: 45.0,
        ..EntityPose::default()
    };
    assert_ne!(entity_pose_key(spec, &turned, None), key);
    let sneaking = EntityPose {
        sneaking: true,
        ..EntityPose::default()
    };
    assert_ne!(entity_pose_key(spec, &sneaking, None), key);
}

/// Fox mouth slot: the held main-hand item id joins the mesh cache
/// key and paints the mouth prism, so pick-up/drop rebuilds the mesh
/// immediately instead of waiting on a pose delta.
#[test]
pub(in crate::window) fn fox_mouth_item_cache_key_and_mesh_follow_mainhand_item() {
    let (_tx, incoming) = std::sync::mpsc::sync_channel(8);
    let (outgoing, _rx) = std::sync::mpsc::sync_channel(8);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.apply_event(megu_client::protocol::ClientPlayEvent::Play(
        megu_client::protocol::PlayEvent::AddEntity {
            eid: 9,
            uuid: [1; 16],
            entity_type: i32::from(FOX_ENTITY_TYPE_ID),
            x: 1.0,
            y: 64.0,
            z: 2.0,
            pitch: 0.0,
            yaw: 0.0,
            head_yaw: 0.0,
            data: 0,
            vx: 0.0,
            vy: 0.0,
            vz: 0.0,
        },
    ))
    .unwrap();
    let spec = *live.entity_rig(9).expect("fox rig");
    let pose = EntityPose::default();

    // Bare-handed fox: no mouth item, base fingerprint and mesh.
    assert_eq!(live.entity_mainhand_item_id(9), None);
    let bare_key = entity_pose_key(spec, &pose, None);
    let bare = build_entity_rig_mesh_with_mouth_item(spec, pose, None);

    live.apply_event(megu_client::protocol::ClientPlayEvent::Play(
        megu_client::protocol::PlayEvent::SetEquipment {
            eid: 9,
            entries: vec![megu_client::protocol::EquipmentEntry {
                slot: 0,
                item_wire: vec![1, 5, 0, 0],
            }],
        },
    ))
    .unwrap();
    assert_eq!(live.entity_mainhand_item_id(9), Some(5));
    let held_key = entity_pose_key(spec, &pose, Some(5));
    assert_ne!(
        held_key, bare_key,
        "held item id must invalidate the mesh cache"
    );
    let mouth_item_rgb = |item_id: i32| -> [u8; 3] {
        let hue = (f64::from(item_id as u32) * 0.618_033_988_749_895).fract() as f32;
        hsv_to_rgb_f32(hue, 0.85, 0.95).map(|c| (c * 255.0).round() as u8)
    };
    let held = build_entity_rig_mesh_with_mouth_item(spec, pose, Some(mouth_item_rgb(5)));
    assert_eq!(
        held.quads.len(),
        bare.quads.len() + 6,
        "mouth prism adds six quads"
    );

    // Distinct items re-key and re-tint; drops return to the bare key.
    assert_ne!(entity_pose_key(spec, &pose, Some(7)), held_key);
    assert_eq!(entity_pose_key(spec, &pose, None), bare_key);
    assert_eq!(mouth_item_rgb(5), mouth_item_rgb(5));
    assert_ne!(mouth_item_rgb(5), mouth_item_rgb(7));
}

#[test]
pub(in crate::window) fn spectator_camera_follows_tracked_eye_without_changing_local_camera() {
    use megu_client::protocol::{ClientPlayEvent, DimensionMeta, PlayEvent};
    let mut app = GpuApp::new(GpuCliConfig::default());
    let (_tx, incoming) = std::sync::mpsc::sync_channel(8);
    let (outgoing, _rx) = std::sync::mpsc::sync_channel(8);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.apply_event(ClientPlayEvent::Play(PlayEvent::JoinGame {
        entity_id: 1,
        dimension: DimensionMeta::default(),
        hardcore: false,
        game_mode: 0,
    }))
    .unwrap();
    window_test_add_entity(&mut live, 2, 23, [1.0, 64.0, 3.0]); // creeper
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetCamera { eid: 2 }))
        .unwrap();
    app.attach_live(live);
    let local = app.camera.position;
    app.update_spectator_view(0.016);
    let first = app.session_view_camera();
    assert_eq!(first.position, [1.0, 64.0 + 1.445, 3.0]);
    assert_eq!(app.camera.position, local);
    app.live
        .as_mut()
        .unwrap()
        .apply_event(ClientPlayEvent::Play(PlayEvent::MoveEntityPosRot {
            eid: 2,
            dx: 1.0,
            dy: 0.0,
            dz: 0.0,
            yaw: 90.0,
            pitch: 30.0,
            on_ground: true,
        }))
        .unwrap();
    app.update_spectator_view(0.035);
    let second = app.session_view_camera();
    assert!((1.4..1.6).contains(&second.position[0]));
    assert!((224.0..226.0).contains(&second.yaw_deg));
    assert!((-16.0..-14.0).contains(&second.pitch_deg));
    app.live
        .as_mut()
        .unwrap()
        .apply_event(ClientPlayEvent::Play(PlayEvent::SetCamera { eid: 1 }))
        .unwrap();
    app.update_spectator_view(0.016);
    assert_eq!(app.session_view_camera().position, local);
    assert!(app.live.as_ref().unwrap().world.camera_entity_id.is_none());
}

/// The hosted-server env pair stays canonical: `true` -> `"1"`,
/// `false` -> `"0"` (`ops_bool_str` accepts the wider alphabet, but
/// the spawn contract pins the short form).
#[test]
pub(in crate::window) fn directional_shadow_gameplay_maps_to_env_flag() {
    assert_eq!(directional_shadow_light_env_value(true), "1");
    assert_eq!(directional_shadow_light_env_value(false), "0");
}

/// `ArmorTrim.STREAM_CODEC`'s payload is two `Holder`s plus
/// `show_in_tooltip`, and `HumanoidArmorLayer.renderTrim` runs exactly when
/// the component is present. The seam therefore decodes the presence *and*
/// the two registry ids the trim sprites resolve through.
#[test]
pub(in crate::window) fn armor_trim_component_decodes_its_two_registry_holders() {
    use megu_client::protocol::ItemComponentPatch;

    let stack = |added: Vec<ItemComponentPatch>, removed: Vec<i32>| ItemStackComponents {
        count: 1,
        item_id: 1,
        added,
        removed,
    };
    let patch = |data: Vec<u8>| {
        vec![ItemComponentPatch {
            // `minecraft:trim` in the verified 1.21.1 component table.
            type_id: 35,
            data,
        }]
    };

    // `VarInt id + 1` per `RegistryFriendlyByteBuf.writeId`: material 0 is
    // `1`, pattern 2 is `3`.
    assert_eq!(
        armor_trim_for(&stack(patch(vec![1, 3, 1]), Vec::new())),
        Some(ArmorTrim {
            material: 0,
            pattern: 2
        })
    );
    // The trailing `show_in_tooltip` byte is not part of the trim fact.
    assert_eq!(
        armor_trim_for(&stack(patch(vec![4, 2, 0]), Vec::new())),
        Some(ArmorTrim {
            material: 3,
            pattern: 1
        })
    );
    // No component, a prototype-level removal, or an inline definition
    // (holder `0`, whose `Component` description has no walker here) all
    // answer `None`: the piece keeps its armor and stages no trim.
    assert_eq!(armor_trim_for(&stack(Vec::new(), Vec::new())), None);
    assert_eq!(armor_trim_for(&stack(Vec::new(), vec![35])), None);
    assert_eq!(armor_trim_for(&stack(patch(vec![1, 3]), vec![35])), None);
    assert_eq!(
        armor_trim_for(&stack(patch(vec![0, 3, 1]), Vec::new())),
        None
    );
    assert_eq!(armor_trim_for(&stack(patch(vec![1]), Vec::new())), None);
    assert_eq!(armor_trim_for(&stack(patch(Vec::new()), Vec::new())), None);
}

/// Red-on-old guard for the staging wiring: `stage_live_entity` must
/// materialize the worn trim sprites and split the renderTrim shells out of
/// the cached body. A GPU-less environment cannot run the seam itself, so
/// the call sites are pinned in source.
#[test]
pub(in crate::window) fn the_staging_seam_materializes_and_strips_armor_trim_shells() {
    let source = include_str!("../staging/entity.rs");
    // The renderTrim shells must leave the base rig the entity row draws.
    let stage = source
        .find("fn stage_live_entity(")
        .expect("the live entity staging entry point must exist");
    let tail = &source[stage..];
    let stage_end = tail
        .find("fn stage_cached_translucent_shells(")
        .expect("the staging function end must be locatable");
    assert!(
        tail[..stage_end].contains("without_armor_trim_shells("),
        "the renderTrim shells must leave the base rig"
    );

    // And the worn sprites must be staged once per refresh, flushed once,
    // and uploaded before anything resolves against the new placements.
    let batch = source
        .find("fn stage_refresh_armor_trims(")
        .expect("the refresh-level trim staging pass must exist");
    let tail = &source[batch..];
    let batch_end = tail
        .find("fn stage_additive_overlays<")
        .expect("the staging pass end must be locatable");
    let body = &tail[..batch_end];
    assert!(
        body.contains(".stage_worn_armor_trims("),
        "the refresh's worn trim set must be staged in one pass"
    );
    assert!(
        body.contains(".flush_armor_trims()"),
        "the staged sprites must be packed once, not once per sprite"
    );
    let production = include_str!("../frame.rs");
    assert!(
        production.contains("stage_refresh_armor_trims("),
        "the refresh must run the trim pass before it resolves anything"
    );
    assert!(
        production.contains("upload_entity_texture_atlas(appearance.atlas())"),
        "the re-packed atlas must be uploaded before its UVs are used"
    );
}

/// Vanilla `Entity.isCurrentlyGlowing()` now has a live producer: the staged
/// glowing set drives `GpuRenderer::set_glowing_entity_count`, and the
/// projected rig silhouette is the chain's mask. Before this wiring both
/// setters existed with zero callers, so a glowing entity never produced an
/// outline at all.
#[test]
pub(in crate::window) fn glowing_entity_stages_outline_triangles_for_the_outline_chain() {
    use megu_proto::entity_metadata::flags as proto_flags;

    let mut live = LiveSession::offline_with_null_audio();
    window_test_add_entity(&mut live, 40, 124, [0.0, 64.0, -5.0]);
    window_test_add_entity(&mut live, 41, 124, [1.0, 64.0, -5.0]);
    let staged = std::collections::HashSet::from([40, 41]);
    let mut cache = LiveEntityRenderCache::default();

    // Stock metadata: neither entity is glowing, so the chain stays idle.
    let mut glowing = live
        .glowing_entity_ids_into(staged.iter().copied(), &mut cache.glowing_entity_ids);
    assert_eq!(glowing, 0);
    assert!(cache.glowing_entity_ids.is_empty());

    // `Entity.setGlowingTag(true)` sets index-0 bit `0x40`.
    live.entity_metadata.insert(
        40,
        crate::live_session::LiveEntityMeta {
            flags: Some(proto_flags::SHARED_GLOWING),
            ..crate::live_session::LiveEntityMeta::default()
        },
    );
    glowing =
        live.glowing_entity_ids_into(staged.iter().copied(), &mut cache.glowing_entity_ids);
    assert_eq!(glowing, 1);
    assert_eq!(cache.glowing_entity_ids, vec![40]);

    // The silhouette comes from the staged rig, offset by the entity's
    // interpolated origin and projected through the frame's matrix.
    cache.entity_meshes.insert(
        40,
        CachedEntityMesh {
            key: 0,
            mesh: megu_client_mesh::vanilla_plus_3d::extrude_alpha_mask_16x16(&[255; 256], 0.5),
            armor_shells: crate::entity_overlay_pass::EntityArmorShells::default(),
            translucent_shell: ExtrudedMesh::new(),
            extra_overlays: Vec::new(),
        },
    );
    cache.entity_interpolation.insert(
        40,
        EntityInterpolation {
            position: [0.0, 64.0, -5.0],
            ..EntityInterpolation::default()
        },
    );
    let camera = Camera {
        position: [0.0, 64.0, 0.0],
        yaw_deg: 0.0,
        pitch_deg: 0.0,
        ..Camera::default()
    }
    .with_vanilla_clip_planes();
    let matrix = camera.view_projection(1.0);
    let mut triangles: Vec<EntityOutlineTriangle> = Vec::new();
    let outlined = glowing_outline_triangles(&live, &cache, &matrix, [64, 64], &mut triangles);
    assert_eq!(outlined, 1);
    assert!(!triangles.is_empty(), "no silhouette triangle was produced");
    // `Entity.getTeamColor()` answers white for a teamless glower.
    assert!(triangles.iter().all(|tri| tri.rgb == [255, 255, 255]));
    // A projected silhouette must stay inside a plausible pixel range.
    assert!(triangles.iter().all(|tri| {
        tri.screen
            .iter()
            .all(|point| point[0].is_finite() && point[1].is_finite())
    }));

    // The glowing set is the *staged* set: an entity the render gate
    // dropped can never arm the chain.
    let mut only_visible = live.glowing_entity_ids_into(
        std::iter::empty(),
        &mut cache.glowing_entity_ids,
    );
    assert_eq!(only_visible, 0);
    only_visible = live.glowing_entity_ids_into(
        std::iter::once(41),
        &mut cache.glowing_entity_ids,
    );
    assert_eq!(only_visible, 0);
}

/// The stained-glass colour-transmission pass is a Megu invention, so the
/// vanilla default publishes an empty caster list; when it is opted into the
/// caster list really comes from the loaded chunk scene.
#[test]
pub(in crate::window) fn stained_glass_casters_follow_the_enhanced_shadow_gate() {
    assert!(!stained_glass_transmission_enabled(
        VisualStylePreset::Vanilla,
        BuiltinShadowQuality::Natural
    ));
    assert!(!stained_glass_transmission_enabled(
        VisualStylePreset::MeguNatural,
        BuiltinShadowQuality::Off
    ));
    assert!(stained_glass_transmission_enabled(
        VisualStylePreset::MeguNatural,
        BuiltinShadowQuality::Natural
    ));

    let mut live = LiveSession::offline_with_null_audio();
    // Stained-glass ids above the vanilla table are the mod-owned band,
    // which is where a test-installed state can live.
    const GLASS_STATE: u32 = 27_000;
    assert_eq!(
        live.world.install_dynamic_mod_registry_states(&[(
            GLASS_STATE,
            "minecraft:red_stained_glass".to_string(),
            0,
        )]),
        1,
        "the test state must install"
    );
    window_test_seed_column_state(&mut live, 7, GLASS_STATE);

    let mut casters = Vec::new();
    live.stained_glass_casters_into(&mut casters, MAX_STAINED_CASTER_VERTICES);
    assert!(!casters.is_empty(), "no stained-glass caster was collected");
    assert!(casters.len() <= MAX_STAINED_CASTER_VERTICES);
    assert_eq!(casters.len() % 6, 0, "each face is two triangles");
    let red = u32::from(megu_core::dye_and_items::DyeColor::Red.id());
    assert!(casters.iter().all(|caster| caster.color_idx == red));

    // A scene with no stained glass collects nothing.
    let plain = LiveSession::offline_with_null_audio();
    let mut empty = Vec::new();
    plain.stained_glass_casters_into(&mut empty, MAX_STAINED_CASTER_VERTICES);
    assert!(empty.is_empty());
}

/// The `Megu Natural` visual style owns live contact-shadow staging, and
/// it is independent of the vanilla `Entity Shadows` toggle: with the
/// stock `VisualStyleSettings` (no configuration) the staged list stays
/// empty even though `video.entity_shadows` is on, and grounded mobs emit
/// converted quads only under the invented style.
#[test]
pub(in crate::window) fn contact_shadow_staging_needs_the_opt_in_not_entity_shadows() {
    let mut live = LiveSession::offline_with_null_audio();
    live.vanilla_plus_cfg.nature.enabled = true;
    super::window_test_seed_floor_column(&mut live);
    // Zombie (type 124, biped) grounded on the floor; the item drop
    // (type 58) never grounds a shadow.
    window_test_add_entity(&mut live, 30, 124, [0.0, 64.0, 0.0]);
    window_test_add_entity(&mut live, 31, 58, [2.0, 64.0, 0.0]);

    let mut staged = Vec::new();
    let nothing_staged = std::collections::HashSet::new();
    let grounded = std::collections::HashSet::from([30]);
    // Stock settings: vanilla style preset, vanilla `Entity Shadows` on.
    let stock = VisualStyleSettings::default();
    assert_eq!(stock.preset, VisualStylePreset::Vanilla);
    assert!(
        UiSettings::default().video.entity_shadows,
        "the vanilla Entity Shadows toggle is on by default"
    );
    stage_contact_shadow_quads(&live, &stock, &grounded, &mut staged);
    assert!(
        staged.is_empty(),
        "no configuration must stage zero invented shadow quads"
    );
    // Only the mob whose rig this refresh actually staged may ground a
    // shadow: an entity the render gate dropped (empty staged set)
    // grounds nothing even under the Megu style.
    let opted_in = VisualStyleSettings {
        preset: VisualStylePreset::MeguNatural,
        ..VisualStyleSettings::default()
    };
    stage_contact_shadow_quads(&live, &opted_in, &nothing_staged, &mut staged);
    assert!(
        staged.is_empty(),
        "an entity the render gate culled must not ground a shadow"
    );
    stage_contact_shadow_quads(&live, &opted_in, &grounded, &mut staged);
    assert_eq!(staged.len(), 1, "only the grounded mob shadows");
    let (mesh, tint) = &staged[0];
    assert_eq!(mesh.quads.len(), 1);
    assert!(mesh.quads[0].positions.iter().all(|p| p[1] == 64.015));
    // Grounded alpha 0.30 folded over near-black rgb lands the tint
    // just under white — the lit pipeline's alpha-less fade.
    for channel in tint {
        assert!(
            (*channel - 0.7).abs() < 1e-3,
            "grounded shadow tint must darken ~30%: {tint:?}"
        );
    }
    // Toggling off mid-flight clears the staged list next refresh.
    stage_contact_shadow_quads(&live, &stock, &grounded, &mut staged);
    assert!(staged.is_empty());
}

/// ENTP-4 / ENTP-5 through the real staging path: the `animate` packet's
/// countdown has to reach `EntityPose.swing_progress` as Vanilla's
/// `getAttackAnim`, and a `set_passengers` record has to reach
/// `EntityPose.riding`. Before this slice neither input existed, so the
/// biped rig had no attack animation at all and never folded its legs for
/// a mount.
#[test]
pub(in crate::window) fn staged_swing_and_riding_reach_the_biped_pose() {
    use megu_client::protocol::{ClientPlayEvent, PlayEvent};
    let mut live = LiveSession::offline_with_null_audio();
    window_test_add_entity(&mut live, 80, 114, [0.0, 64.0, 0.0]); // zombie
    live.apply_event(ClientPlayEvent::Play(PlayEvent::Animate {
        eid: 80,
        animation: 0,
    }))
    .unwrap();
    let swing = |live: &LiveSession| {
        let tracked = live.world.entities.get(&80);
        entity_rig_pose(live, 80, tracked).base.swing_progress
    };
    // The packet just arrived: `swingTime` is still 0.
    assert_eq!(swing(&live), 0.0);
    assert_eq!(
        live.world.entity_animation_ticks.get(&80),
        Some(&megu_client::world::ARM_SWING_TICKS),
        "the packet arms one full swing"
    );
    // Three ticks in, `attackAnim = swingTime / 6 = 0.5`.
    live.world.entity_animation_ticks.insert(80, 3);
    assert!((swing(&live) - 0.5).abs() < 1e-6);
    // A critical hit shares the countdown slot but is not a swing.
    live.world.entities.get_mut(&80).unwrap().last_animation = Some(4);
    assert_eq!(swing(&live), 0.0);
    live.world.entities.get_mut(&80).unwrap().last_animation = Some(0);
    // The off hand's swing (3) animates the same way.
    live.world.entities.get_mut(&80).unwrap().last_animation = Some(3);
    assert!((swing(&live) - 0.5).abs() < 1e-6);
    live.world.entity_animation_ticks.remove(&80);
    assert_eq!(swing(&live), 0.0, "the countdown emptying ends the swing");

    // Riding is `Entity.isPassenger()`, which the server owns through
    // `set_passengers`.
    let riding = |live: &LiveSession| {
        let tracked = live.world.entities.get(&80);
        entity_rig_pose(live, 80, tracked).base.riding
    };
    assert!(!riding(&live));
    live.world.passengers.insert(81, vec![80]);
    assert!(riding(&live), "a listed rider must fold into the seat pose");
    live.world.passengers.clear();
    assert!(!riding(&live));
}

/// Modded or out-of-range entity-type ids never render invisible:
/// `add_entity` left them unrigged, so the fallback iterator pairs
/// them with a visible `GenericProxy` spec.
#[test]
pub(in crate::window) fn unrigged_entities_resolve_generic_proxy_fallback() {
    use megu_client_mesh::entity_rig::EntityRigArchetype;
    let mut live = LiveSession::offline_with_null_audio();
    // Past the u16 vanilla table — `add_entity` tracks it but never
    // classifies a rig.
    window_test_add_entity(&mut live, 50, 70_000, [3.0, 64.0, 5.0]);
    assert!(live.entity_rig(50).is_none());
    // u16-range but unmapped — same hole through the second gate.
    window_test_add_entity(&mut live, 51, 9_999, [1.0, 64.0, 1.0]);
    assert!(live.entity_rig(51).is_none());
    // A classified zombie must NOT appear in the fallback set.
    window_test_add_entity(&mut live, 52, 124, [0.0, 64.0, 0.0]);

    let fallbacks: std::collections::BTreeMap<i32, EntityRigSpec> =
        unrigged_entity_fallbacks(&live)
            .map(|(eid, spec, _, _)| (eid, spec))
            .collect();
    assert_eq!(fallbacks.len(), 2, "rigged zombie must be excluded");
    for eid in [50, 51] {
        assert_eq!(
            fallbacks[&eid].archetype,
            EntityRigArchetype::GenericProxy,
            "unrigged entity {eid} must get the visible proxy"
        );
    }
    // Staging one end-to-end lands it in the draw refs and the mesh
    // cache — the never-invisible contract, not just a spec.
    let mut cache = LiveEntityRenderCache::default();
    let mut refs = Vec::new();
    for (eid, spec, pos, tracked) in unrigged_entity_fallbacks(&live) {
        stage_live_entity(
            &live,
            &mut cache,
            &mut refs,
            None,
            None,
            eid,
            spec,
            pos,
            Some(tracked),
            test_camera_basis(),
            0.05,
        );
    }
    assert_eq!(refs.len(), 2);
    assert!(cache.entity_meshes.contains_key(&50));
    assert!(cache.entity_meshes.contains_key(&51));
}

/// `LivingEntity.itemInHand`/`offhandItem` resolve from the decoded
/// `set_equipment` stacks — the `equipment_slots` seen-mask only gains
/// bits, so a cleared hand must read empty while the stale bit stays
/// set. Reading the mask kept a phantom held item after unequip.
#[test]
pub(in crate::window) fn rig_pose_hand_items_come_from_equipment_stacks_not_the_seen_mask() {
    use megu_client::protocol::{
        encode_item_stack_components, ClientPlayEvent, ItemStackComponents, PlayEvent,
    };
    let mut live = LiveSession::offline_with_null_audio();
    window_test_add_entity(&mut live, 62, 124, [0.0, 64.0, 0.0]);
    let stack = |name: &str| ItemStackComponents {
        count: 1,
        item_id: megu_proto::table::ProtocolTable::v767_builtin()
            .registry_id("minecraft:item", name)
            .unwrap() as i32,
        added: Vec::new(),
        removed: Vec::new(),
    };
    let equip = |live: &mut LiveSession, slot: u8, stack: &ItemStackComponents| {
        live.apply_event(ClientPlayEvent::Play(PlayEvent::SetEquipment {
            eid: 62,
            entries: vec![megu_client::protocol::EquipmentEntry {
                slot,
                item_wire: encode_item_stack_components(stack).unwrap(),
            }],
        }))
        .unwrap();
    };
    equip(
        &mut live,
        EQUIPMENT_SLOT_MAIN_HAND,
        &stack("minecraft:iron_sword"),
    );
    let pose = entity_rig_pose(&live, 62, live.world.entities.get(&62));
    assert!(
        pose.main_hand_item,
        "main-hand stack must pose the held item"
    );
    assert!(!pose.offhand_item);

    equip(
        &mut live,
        EQUIPMENT_SLOT_MAIN_HAND,
        &ItemStackComponents {
            count: 0,
            item_id: 0,
            added: Vec::new(),
            removed: Vec::new(),
        },
    );
    let tracked = live.world.entities.get(&62);
    assert_ne!(
        tracked.unwrap().equipment_slots & 1,
        0,
        "the seen-mask keeps the bit — the defect shape this guards"
    );
    let pose = entity_rig_pose(&live, 62, tracked);
    assert!(
        !pose.main_hand_item,
        "a cleared stack must not leave a phantom held item"
    );
}

/// The configuration-phase `minecraft:entity_type` registry names
/// out-of-table ids: an unrigged entity whose registry entry matches a
/// `MODDED_FAMILIES` token resolves that archetype — never
/// `modded:unresolved` — while a truly novel name keeps the visible
/// `GenericProxy` under its real name.
#[test]
pub(in crate::window) fn unrigged_entities_resolve_named_modded_archetypes() {
    use megu_client::world::install_entity_type_registry_names;
    use megu_client_mesh::entity_rig::EntityRigArchetype;
    // The fixture mirrors the builtin table for every classifiable id so
    // a concurrent reader sees identical answers; only ids past 129
    // carry modded names, which no other test's entity_type reaches.
    let mut names: Vec<String> = (0..=129u16)
        .map(|id| {
            megu_client_mesh::entity_rig::classify_entity_rig(id)
                .unwrap()
                .name
                .to_owned()
        })
        .collect();
    names.push("mymod:stone_drake".to_owned()); // 130 → Avian ("drake")
    names.push("othermod:garden_golem".to_owned()); // 131 → Biped ("golem")
    names.push("xen:gribble".to_owned()); // 132 → GenericProxy, real name
    install_entity_type_registry_names(names);
    let mut live = LiveSession::offline_with_null_audio();
    window_test_add_entity(&mut live, 80, 130, [0.0, 64.0, 0.0]);
    window_test_add_entity(&mut live, 81, 131, [2.0, 64.0, 0.0]);
    window_test_add_entity(&mut live, 82, 132, [4.0, 64.0, 0.0]);
    window_test_add_entity(&mut live, 83, 9_999, [6.0, 64.0, 0.0]);

    let specs: std::collections::BTreeMap<i32, EntityRigSpec> =
        unrigged_entity_fallbacks(&live)
            .map(|(eid, spec, _, _)| (eid, spec))
            .collect();
    install_entity_type_registry_names(Vec::new());
    assert_eq!(specs.len(), 4);
    assert_eq!(specs[&80].archetype, EntityRigArchetype::Avian);
    assert_eq!(specs[&80].name, "mymod:stone_drake");
    assert_eq!(specs[&81].archetype, EntityRigArchetype::Biped);
    assert_eq!(specs[&82].archetype, EntityRigArchetype::GenericProxy);
    assert_eq!(specs[&82].name, "xen:gribble", "the real name survives");
    assert_eq!(
        specs[&83].name, "modded:unresolved",
        "an id with no registry name keeps the unresolved proxy"
    );
}

/// Right-click resolution: `startUseItem`'s `[MAIN_HAND, OFF_HAND]`
/// fallback picks the off hand when only it carries a stack, and every
/// server-bound interaction — target, held-item use, and the arm swing —
/// carries that same hand.
#[test]
pub(in crate::window) fn right_click_carries_the_resolved_offhand_through_every_packet() {
    use crate::live_session::WorkerCommand;
    use megu_client::protocol::{ClientPlayEvent, DimensionMeta, PlayEvent};

    let (_tx, incoming) = std::sync::mpsc::sync_channel(8);
    let (outgoing, rx) = std::sync::mpsc::sync_channel(16);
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
    // Empty main hand, shield in the off hand.
    live.hud.hotbar = std::array::from_fn(|_| None);
    live.hud.offhand = Some("minecraft:shield".to_owned());
    assert_eq!(live.use_hand(), LiveSession::OFF_HAND);
    assert!(!live.hands_empty());
    super::window_test_seed_floor_column(&mut live);
    live.world.apply_block_update([0, 65, 3], 5).unwrap();

    let mut app = GpuApp::new(GpuCliConfig::default());
    app.attach_live(live);
    app.ui.navigate(Screen::InGameHud);

    // Block right-click: `use_item_on` and the swing both ride the off
    // hand, and the block branch swings exactly once.
    app.world_mouse_input(ElementState::Pressed, MouseButton::Right);
    let mut commands = Vec::new();
    while let Ok(command) = rx.try_recv() {
        commands.push(command);
    }
    assert!(
        commands
            .iter()
            .any(|command| matches!(command, WorkerCommand::UseItemOn { hand: 1, .. })),
        "block right-click must carry the off hand"
    );
    assert!(
        commands
            .iter()
            .any(|command| matches!(command, WorkerCommand::Swing { hand: 1 })),
        "block use must swing the acting hand"
    );
    assert_eq!(
        commands
            .iter()
            .filter(|command| matches!(command, WorkerCommand::Swing { .. }))
            .count(),
        1,
        "the swing must not be duplicated"
    );

    // Entity right-click: `interact_at` + `interact` + the swing all
    // carry the same off hand.
    app.live
        .as_mut()
        .unwrap()
        .world
        .apply_block_update([0, 65, 3], 0)
        .unwrap();
    window_test_add_entity(app.live.as_mut().unwrap(), 42, 124, [0.0, 64.0, 2.5]);
    app.world_mouse_input(ElementState::Pressed, MouseButton::Right);
    let mut commands = Vec::new();
    while let Ok(command) = rx.try_recv() {
        commands.push(command);
    }
    assert!(
        commands.iter().any(|command| matches!(
            command,
            WorkerCommand::Interact {
                target: 42,
                hand: 1,
                ..
            }
        )),
        "entity right-click must carry the off hand"
    );
    assert!(
        commands
            .iter()
            .any(|command| matches!(command, WorkerCommand::Swing { hand: 1 })),
        "the swing must match the acting hand"
    );
    assert!(
        !commands
            .iter()
            .any(|command| matches!(command, WorkerCommand::Swing { hand: 0 })),
        "the empty main hand must not swing"
    );
}

/// One `RenderFramePose` drives the camera, the crosshair pick, and the
/// mining target: a changed pose eye height changes what is picked.
#[test]
pub(in crate::window) fn render_frame_pose_drives_camera_and_crosshair_pick() {
    use megu_client::protocol::{ClientPlayEvent, PlayEvent, TeleportSync};

    let mut live = LiveSession::offline_with_null_audio();
    super::window_test_seed_floor_column(&mut live);
    live.world.apply_block_update([0, 65, 3], 5).unwrap();
    live.pose = Some(PlayerPose {
        feet: [0.5, 64.0, 0.5],
        yaw: 0.0,
        pitch: 0.0,
    });
    // Standing eye height sees the stone ahead.
    assert!(matches!(
        live.crosshair_pick(),
        Some(CrosshairPick::Block(hit)) if hit.block_pos == [0, 65, 3]
    ));
    // An installed frame pose owns the eye origin: raised above the
    // block's top face, the same look no longer hits it.
    let raised = RenderFramePose::new([0.5, 64.0, 0.5], 2.5, 0.0, 0.0);
    live.set_render_pose(raised);
    assert!(live.crosshair_pick().is_none());
    assert_eq!(live.render_frame_pose(), Some(raised));
    assert_eq!(raised.eye, [0.5, 66.5, 0.5]);
    assert!((raised.look[2] - 1.0).abs() < f64::EPSILON);

    // The window installs the physics pose as the frame pose and copies
    // exactly its eye origin into the render camera.
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.attach_live(LiveSession::offline_with_null_audio());
    let mut live = app.live.take().unwrap();
    live.status = SessionStatus::Playing;
    live.apply_event(ClientPlayEvent::Play(PlayEvent::Teleport(TeleportSync {
        x: 0.5,
        y: 64.0,
        z: 0.5,
        yaw: 0.0,
        pitch: 0.0,
        flags: 0,
        teleport_id: 1,
    })))
    .unwrap();
    app.attach_live(live);
    app.advance_frame_movement(0.05, false);
    let pose = app
        .live
        .as_ref()
        .and_then(LiveSession::render_frame_pose)
        .expect("frame pose installed");
    let expected: [f32; 3] = pose.eye.map(|axis| axis as f32);
    assert_eq!(app.camera.position, expected);
    assert_eq!(pose.yaw, app.camera.yaw_deg - 180.0);
}

/// Remote-entity smoothing is dt-independent: two half steps land on the
/// same pose as one full step through `exp_decay_exact`.
#[test]
pub(in crate::window) fn entity_smoothing_is_dt_independent() {
    let mut live = LiveSession::offline_with_null_audio();
    window_test_add_entity(&mut live, 91, 124, [0.0, 64.0, 0.0]);
    let mut one_step = LiveEntityRenderCache::default();
    let mut two_steps = LiveEntityRenderCache::default();

    let first = interpolate_entity(
        &mut one_step,
        91,
        [0.0, 64.0, 0.0],
        live.world.entities.get(&91),
        0.05,
    );
    assert_eq!(first.position, [0.0, 64.0, 0.0]);
    interpolate_entity(
        &mut two_steps,
        91,
        [0.0, 64.0, 0.0],
        live.world.entities.get(&91),
        0.05,
    );

    let full = interpolate_entity(
        &mut one_step,
        91,
        [4.0, 64.0, 0.0],
        live.world.entities.get(&91),
        0.05,
    );
    let half = interpolate_entity(
        &mut two_steps,
        91,
        [4.0, 64.0, 0.0],
        live.world.entities.get(&91),
        0.025,
    );
    let second_half = interpolate_entity(
        &mut two_steps,
        91,
        [4.0, 64.0, 0.0],
        live.world.entities.get(&91),
        0.025,
    );
    assert!((half.position[0] - full.position[0]).abs() > 0.1);
    assert!(
        (second_half.position[0] - full.position[0]).abs() < 1.0e-9,
        "{} vs {}",
        second_half.position[0],
        full.position[0]
    );
}

#[test]
pub(in crate::window) fn arm_skin_fingerprint_is_content_sensitive() {
    let mut a = vec![0u8; 64 * 64 * 4];
    let mut b = a.clone();
    assert_eq!(arm_skin_fingerprint(&a), arm_skin_fingerprint(&b));
    b[128] ^= 0xFF;
    assert_ne!(arm_skin_fingerprint(&a), arm_skin_fingerprint(&b));
    a.resize(65 * 64 * 4, 0);
    assert_ne!(arm_skin_fingerprint(&a), arm_skin_fingerprint(&b));
}

/// `hurt_animation` for the local player reaches the render camera: the
/// session forwards the attack yaw and its 10-tick phase, the window
/// derives the `bobHurt` tilt, and the tilt clears when the animation
/// runs out.
#[test]
pub(in crate::window) fn hurt_animation_forwards_a_bob_hurt_tilt_into_the_view_camera() {
    use megu_client::protocol::{ClientPlayEvent, DimensionMeta, PlayEvent};

    let mut live = LiveSession::offline_with_null_audio();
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
    live.apply_event(ClientPlayEvent::Play(PlayEvent::HurtAnimation {
        eid: 11,
        yaw: 0.0,
    }))
    .unwrap();
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.attach_live(live);
    app.ui.navigate(Screen::InGameHud);
    // `sin(f⁴π)` is zero at the instant of the hit, so the tilt has to
    // rise over the first ticks rather than snap on.
    for _ in 0..3 {
        app.live.as_mut().unwrap().tick_gameplay_frame(0.05);
    }
    app.advance_camera_effects(0.0, false);
    assert!(
        app.hurt_tilt.roll_rad < -0.05,
        "hurt tilt must rise after the hit: {}",
        app.hurt_tilt.roll_rad
    );
    assert!(
        app.hurt_tilt.roll_rad > (-HURT_TILT_PEAK_DEG).to_radians(),
        "hurt tilt must stay under the vanilla 14° peak"
    );
    assert!(app.session_view_camera().roll_rad < 0.0);
    // The 10-tick animation expires and the camera returns to level.
    for _ in 0..12 {
        app.live.as_mut().unwrap().tick_gameplay_frame(0.05);
    }
    app.advance_camera_effects(0.0, false);
    assert_eq!(app.hurt_tilt, HurtTilt::default());
    assert_eq!(app.session_view_camera().roll_rad, 0.0);
    assert!(app.live.as_ref().unwrap().local_hurt_animation().is_none());
}

/// Vanilla `Minecraft.rightClickDelay = 4`: the press edge fires
/// `startUseItem` on tick 0 and the held repeat fires again on tick 4.
#[test]
pub(in crate::window) fn right_click_delay_fires_on_ticks_zero_and_four() {
    let mut delay = RightClickDelay::default();
    delay.on_start_use();
    assert_eq!(delay.remaining_ticks, RIGHT_CLICK_DELAY_TICKS);
    let mut fired = Vec::new();
    for tick in 1..=8u32 {
        if delay.tick() {
            fired.push(tick);
            delay.on_start_use();
        }
    }
    assert_eq!(fired, vec![4, 8], "4-tick held-use cadence: {fired:?}");
    delay.on_release();
    assert_eq!(delay, RightClickDelay::default());
}

/// Holding right-click keeps placing: the frame clock folds into 20 Hz
/// ticks and `startUseItem` re-runs on tick 4, not before.
#[test]
pub(in crate::window) fn holding_right_click_repeats_the_block_use_every_four_ticks() {
    use crate::live_session::WorkerCommand;
    use megu_client::protocol::{ClientPlayEvent, DimensionMeta, PlayEvent};

    let (_tx, incoming) = std::sync::mpsc::sync_channel(8);
    let (outgoing, rx) = std::sync::mpsc::sync_channel(64);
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
    live.hud.hotbar = std::array::from_fn(|_| None);
    live.hud.hotbar[0] = Some("minecraft:stone".to_owned());
    live.hud.selected_slot = 0;
    super::window_test_seed_floor_column(&mut live);
    live.world.apply_block_update([0, 65, 3], 5).unwrap();

    let mut app = GpuApp::new(GpuCliConfig::default());
    app.attach_live(live);
    app.ui.navigate(Screen::InGameHud);

    let drain_block_uses = |rx: &std::sync::mpsc::Receiver<WorkerCommand>| {
        let mut count = 0;
        while let Ok(command) = rx.try_recv() {
            if matches!(command, WorkerCommand::UseItemOn { .. }) {
                count += 1;
            }
        }
        count
    };

    app.world_mouse_input(ElementState::Pressed, MouseButton::Right);
    assert_eq!(
        drain_block_uses(&rx),
        1,
        "the press edge must place immediately"
    );
    app.right_mouse_held = true;
    for _ in 0..3 {
        app.tick_live_interactions(GAME_TICK_SECS, false);
    }
    assert_eq!(
        drain_block_uses(&rx),
        0,
        "rightClickDelay must not fire before tick 4"
    );
    app.tick_live_interactions(GAME_TICK_SECS, false);
    assert_eq!(
        drain_block_uses(&rx),
        1,
        "the held repeat must re-run startUseItem on tick 4"
    );
    // Releasing disarms the gate: no further repeats without a press.
    app.right_mouse_held = false;
    for _ in 0..8 {
        app.tick_live_interactions(GAME_TICK_SECS, false);
    }
    assert_eq!(drain_block_uses(&rx), 0, "released use must stop repeating");
}

/// `SingleQuadParticle` reads `getU0..getV1` from the sprite it picked at
/// spawn; the session staging path must match that, not the whole-atlas
/// basis the procedural `push_*` helpers use.
#[test]
pub(in crate::window) fn live_packet_particles_stage_with_their_sprite_uv_rect() {
    let (_, atlas) = crate::vanilla_jar::load_visual_atlases_from_paths(None, &[]);
    let dust = VanillaParticleKind::Dust.protocol_id();
    let mut world = VanillaParticleWorld::new();
    assert!(world.spawn_protocol(
        dust,
        [1.5, 64.0, -2.5],
        [0.0; 3],
        0x1234,
        VanillaParticlePayload::Dust {
            rgb: [0.2, 0.8, 0.4],
            scale: 1.0,
        },
    ));

    let mut scratch: Vec<VanillaParticleQuad> = Vec::new();
    stage_vanilla_particle_billboards(
        Some(&atlas),
        &world,
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        0,
        &mut scratch,
    );
    assert_eq!(scratch.len(), 1);
    let [u0, v0, u1, v1] = atlas.particle_uv(u16::from(dust), 0.0, 0).unwrap();
    assert_eq!(
        scratch[0].uv,
        [[u0, v1], [u1, v1], [u1, v0], [u0, v0]],
        "the staged quad must carry the dust sprite rect"
    );
    assert_ne!(
        scratch[0].uv,
        [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]],
        "the whole particle atlas is not one sprite"
    );
    assert_eq!(scratch[0].kind, VanillaParticleKind::Dust);
}

/// `move_vehicle` carries an absolute world pose, so the same keys have to
/// translate into the same world axes as the walking step, at every yaw.
/// `MoveInput` strafe is right-positive and vanilla's input vector is
/// left-positive: this seam is where the two meet, and the shipped bug had
/// them crossed here.
#[test]
pub(in crate::window) fn mount_steering_agrees_with_the_walking_axes_on_the_yaw_grid() {
    for yaw in yaw_grid() {
        // The expected basis is the pose's own look vector, so this test
        // cannot agree with a hand-written rotation that has drifted from
        // the one the walking step uses.
        let look = RenderFramePose::look_vector(yaw, 0.0);
        let look = [look[0], look[2]];
        let right = [-look[1], look[0]];
        for (forward, strafe) in KEY_COMBOS {
            let expected = [
                f64::from(forward) * look[0] + f64::from(strafe) * right[0],
                f64::from(forward) * look[1] + f64::from(strafe) * right[1],
            ];
            let length = expected[0].hypot(expected[1]);
            let expected = [expected[0] / length, expected[1] / length];
            let steered = mount_move_delta(
                MoveInput {
                    forward,
                    strafe,
                    ..MoveInput::default()
                },
                yaw,
                1.0,
            );
            let length = steered[0].hypot(steered[2]);
            let measured = [steered[0] / length, steered[2] / length];
            assert!(
                (measured[0] - expected[0]).abs() < 0.01
                    && (measured[1] - expected[1]).abs() < 0.01,
                "yaw {yaw}, keys forward={forward} strafe={strafe}: the mount \
                 must steer {expected:?} on the vanilla basis, steered {measured:?}"
            );
        }
    }
    // The rotation normalizes the diagonal instead of scaling it by sqrt(2).
    let diagonal = mount_move_delta(
        MoveInput {
            forward: 1.0,
            strafe: 1.0,
            ..MoveInput::default()
        },
        33.7,
        2.0,
    );
    assert!(
        (diagonal[0].hypot(diagonal[2]) - 2.0).abs() < 1e-6,
        "a diagonal must keep the mount speed, got {diagonal:?}"
    );
}

/// A burning mob the render gate kept gets `renderFlame`'s sheet stack, and
/// the same mob with the on-fire bit clear gets nothing — the whole
/// behaviour this pass adds.
#[test]
pub(in crate::window) fn burning_entities_stage_vanilla_flame_sheets() {
    let (live, pos) = burning_session(71, Some(0x01));
    let spec = *live.entity_rig(71).expect("zombie rig");
    let eye = [pos[0], pos[1] + 1.62, pos[2]];
    let mut meshes = Vec::new();
    live_entity_flame_meshes(&live, cells(), billboard(), eye, &[], false, &mut meshes);
    assert_eq!(meshes.len(), 1, "one burning entity, one flame stack");
    assert!(live_has_burning_entities(&live, eye, &[], false));
    let expected = entity_flame_quads(
        spec.width,
        spec.height,
        [0.0, 64.0, 0.0],
        billboard(),
        cells(),
    );
    assert_eq!(meshes[0].quads.len(), expected.quads.len());
    assert!(
        meshes[0].quads.len() >= 5,
        "a 1.95-tall mob stacks several sheets, got {}",
        meshes[0].quads.len()
    );

    let (clean, _) = burning_session(71, Some(0x00));
    live_entity_flame_meshes(&clean, cells(), billboard(), eye, &[], false, &mut meshes);
    assert!(meshes.is_empty(), "a mob that is not on fire has no flames");

    let (unseen, _) = burning_session(71, None);
    live_entity_flame_meshes(&unseen, cells(), billboard(), eye, &[], false, &mut meshes);
    assert!(meshes.is_empty(), "no flags byte means no on-fire bit");
}

/// First person: the local player's own rig is not drawn, so its flames must
/// not be either.
#[test]
pub(in crate::window) fn the_camera_entity_stages_no_flames() {
    let (mut live, pos) = burning_session(72, Some(0x01));
    let eye = [pos[0], pos[1] + 1.62, pos[2]];
    live.world.camera_entity_id = Some(72);
    let mut meshes = Vec::new();
    live_entity_flame_meshes(&live, cells(), billboard(), eye, &[], false, &mut meshes);
    assert!(meshes.is_empty());
    assert!(!live_has_burning_entities(&live, eye, &[], false));
}

/// The sheets face the camera, so the staged geometry tracks the frame's
/// basis instead of a cached world axis.
#[test]
pub(in crate::window) fn flame_sheets_follow_the_frame_camera() {
    let (live, pos) = burning_session(73, Some(0x01));
    let eye = [pos[0], pos[1] + 1.62, pos[2]];
    let mut meshes = Vec::new();
    live_entity_flame_meshes(&live, cells(), billboard(), eye, &[], false, &mut meshes);
    let facing_z = meshes[0].quads[0].positions;
    // Yaw 90 degrees: `Camera` puts right on +Z and forward on -X.
    let turned = FlameBillboard {
        right: [0.0, 0.0, 1.0],
        up: [0.0, 1.0, 0.0],
        forward: [-1.0, 0.0, 0.0],
    };
    live_entity_flame_meshes(&live, cells(), turned, eye, &[], false, &mut meshes);
    let facing_x = meshes[0].quads[0].positions;
    assert_ne!(facing_z, facing_x, "the sheet must re-bake with the camera");
    let span = |p: [[f32; 3]; 4], axis: usize| (p[1][axis] - p[0][axis]).abs();
    assert!(span(facing_z, 0) > 0.1, "flat view spans camera right");
    assert!(
        span(facing_x, 2) > 0.1,
        "turned view spans camera right (Z)"
    );
}

/// `ItemFrameRenderer`'s parent transform: the spawn packet's
/// `Direction.get3DDataValue` (`ji.d()`, declaration order
/// down/up/north/south/west/east) places the `0.46875` hanging offset,
/// and `XP(xRot)`/`YP(180 - yRot)` orient the frame-local ops.
#[test]
pub(in crate::window) fn item_frame_direction_and_parent_anchor_match_vanilla() {
    assert_eq!(item_frame_direction_normal(0), Some([0.0, -1.0, 0.0]));
    assert_eq!(item_frame_direction_normal(1), Some([0.0, 1.0, 0.0]));
    assert_eq!(item_frame_direction_normal(2), Some([0.0, 0.0, -1.0]));
    assert_eq!(item_frame_direction_normal(3), Some([0.0, 0.0, 1.0]));
    assert_eq!(item_frame_direction_normal(4), Some([-1.0, 0.0, 0.0]));
    assert_eq!(item_frame_direction_normal(5), Some([1.0, 0.0, 0.0]));
    assert_eq!(item_frame_direction_normal(6), None);
    assert_eq!(item_frame_direction_normal(-1), None);

    // South wall (data 3 → `+Z` normal): `glg.a`'s negated
    // `getRenderOffset` (`-dir.xz*0.3`, `+0.25`) composed with
    // `T(dir*0.46875)` nets `+Z*0.16875` and `+0.25` on y, so the anchor
    // is `[10, 64.25, 20.16875]` — not the bare `0.46875` step.
    let anchor = item_frame_anchor([0.0, 0.0, 1.0], [10.0, 64.0, 20.0]);
    assert!((anchor[0] - 10.0).abs() < 1e-6);
    assert!((anchor[1] - 64.25).abs() < 1e-6);
    assert!((anchor[2] - 20.16875).abs() < 1e-6);

    // `YP(180°)` flips local X/Z, so a frame-local `+X` point lands at
    // world `-X` of the anchor.
    let mut chain = HandTransformChain::new();
    chain.push(HandTransformOp::Translate(anchor));
    chain.push(HandTransformOp::RotateX(0.0));
    chain.push(HandTransformOp::RotateY(std::f32::consts::PI));
    let transform = chain.compose();
    let point = transform.transform_point([1.0, 0.0, 0.0]);
    assert!((point[0] - 9.0).abs() < 1e-5);
    assert!((point[1] - 64.25).abs() < 1e-5);
    assert!((point[2] - 20.16875).abs() < 1e-5);
}

#[test]
pub(in crate::window) fn entity_distance_scaling_shrinks_and_extends_render_gate() {
    // Player-sized entity (0.6 x 1.8) has AABB mean size = 1.0 -> base limit 64.0 blocks.
    let eye = [0.0, 64.0, 0.0];
    let planes: [[f32; 4]; 0] = [];
    let at_40 = [40.0, 64.0, 0.0];
    let at_100 = [100.0, 64.0, 0.0];

    // At 0.5x (limit 32 blocks): 40 blocks is culled.
    assert!(!entity_passes_scaled_render_gate(
        eye, at_40, 0.6, 1.8, &planes, 0.5
    ));
    // At 1.0x (limit 64 blocks): 40 passes, 100 is culled.
    assert!(entity_passes_scaled_render_gate(
        eye, at_40, 0.6, 1.8, &planes, 1.0
    ));
    assert!(!entity_passes_scaled_render_gate(
        eye, at_100, 0.6, 1.8, &planes, 1.0
    ));
    // At 2.0x (limit 128 blocks): 100 passes.
    assert!(entity_passes_scaled_render_gate(
        eye, at_100, 0.6, 1.8, &planes, 2.0
    ));
}

/// The world renderer's face layout: an 8x8 head front face and its 8x8 hat
/// overlay, copied out of the 64x64 sheet.
#[test]
pub(in crate::window) fn skin_face_and_hat_layers_are_copied_from_the_head() {
    let skin = face_pack_skin();
    let face = skin_layer_rgba(&skin, 64, 64, SKIN_FACE_ORIGIN).expect("face layer");
    let hat = skin_layer_rgba(&skin, 64, 64, SKIN_HAT_ORIGIN).expect("hat layer");
    assert_eq!(face.len(), 8 * 8 * 4);
    assert_eq!(face[..4], [255, 0, 0, 255]);
    assert_eq!(hat[..4], [0, 0, 255, 255]);
    // A sheet that is not a usable skin yields nothing rather than garbage.
    assert!(skin_layer_rgba(&skin, 32, 32, SKIN_FACE_ORIGIN).is_none());
    assert!(skin_layer_rgba(&skin[..16], 64, 64, SKIN_FACE_ORIGIN).is_none());
}

/// Packing grows the atlas downwards: every existing placement keeps its
/// pixel rectangle, and each player gets `player_face/` + `player_hat/`
/// bindings over its own tile.
#[test]
pub(in crate::window) fn packing_player_faces_keeps_existing_sprites_in_place() {
    let base = face_pack_base();
    let face = skin_layer_rgba(&face_pack_skin(), 64, 64, SKIN_FACE_ORIGIN).unwrap();
    let hat = skin_layer_rgba(&face_pack_skin(), 64, 64, SKIN_HAT_ORIGIN).unwrap();
    let grown = pack_player_faces(
        &base,
        &[("Steve".to_string(), face.clone(), hat.clone())],
    )
    .expect("faces pack into the atlas");

    assert_eq!(grown.width, base.width);
    assert_eq!(grown.height, base.height + TAB_FACE_PX);
    assert_eq!(
        grown.rgba.len(),
        (grown.width * grown.height * 4) as usize
    );

    // The existing named sprite still covers the same eight rows.
    let existing = grown
        .named_entries
        .iter()
        .find(|(name, _)| name == "widget/button")
        .map(|(_, entry)| *entry)
        .expect("named sprite survives the repack");
    let pixel_rect = |entry: &crate::vanilla_gui_sprites::SpriteAtlasEntry| {
        (
            (entry.uv_min[0] * grown.width as f32).round() as u32,
            (entry.uv_min[1] * grown.height as f32).round() as u32,
            (entry.uv_max[1] * grown.height as f32).round() as u32,
        )
    };
    assert_eq!(pixel_rect(&existing), (0, 0, 8));
    let typed = grown
        .entry(crate::vanilla_gui_sprites::VanillaGuiSpriteId::Button)
        .map(pixel_rect)
        .expect("typed sprite survives the repack");
    assert_eq!(typed, (0, 0, 8));

    // The packed tiles land in the new strip and keep the skin's colours.
    let face_entry = grown
        .named_entries
        .iter()
        .find(|(name, _)| name == &megu_ui::hud_widgets::tab_face_sprite_key("Steve"))
        .map(|(_, entry)| *entry)
        .expect("face binding");
    let hat_entry = grown
        .named_entries
        .iter()
        .find(|(name, _)| name == &megu_ui::hud_widgets::tab_hat_sprite_key("Steve"))
        .map(|(_, entry)| *entry)
        .expect("hat binding");
    assert_eq!((face_entry.width, face_entry.height), (8, 8));
    let tile_px = |entry: &crate::vanilla_gui_sprites::SpriteAtlasEntry| {
        (
            (entry.uv_min[0] * grown.width as f32).round() as u32,
            (entry.uv_min[1] * grown.height as f32).round() as u32,
        )
    };
    let (fx, fy) = tile_px(&face_entry);
    let (hx, hy) = tile_px(&hat_entry);
    assert_eq!(fy, base.height, "faces live in the appended strip");
    assert_eq!(hy, base.height, "the hat shares the face's rows");
    assert_eq!(hx, fx + TAB_FACE_PX, "hat sits beside its face");
    let texel = |x: u32, y: u32| {
        let offset = ((y * grown.width + x) * 4) as usize;
        grown.rgba[offset..offset + 4].to_vec()
    };
    assert_eq!(texel(fx, fy), vec![255, 0, 0, 255], "face texel");
    assert_eq!(texel(hx, hy), vec![0, 0, 255, 255], "hat texel");
    // The base image is not disturbed.
    assert_eq!(texel(0, 0), vec![0, 0, 0, 255]);

    // Nothing to pack, or an unusable sheet: keep the caller's atlas.
    assert!(pack_player_faces(&base, &[]).is_none());
    assert!(pack_player_faces(&base, &[("X".to_string(), vec![0; 4], vec![0; 4])]).is_none());
}

#[test]
pub(in crate::window) fn megu_natural_shadow_tier_distinguishes_balanced_high_and_ultra() {
    let bal = megu_natural_shadow_quality(VideoPreset::Balanced, 12, true);
    let high = megu_natural_shadow_quality(VideoPreset::High, 16, true);
    let ultra = megu_natural_shadow_quality(VideoPreset::Ultra, 24, true);
    let off = megu_natural_shadow_quality(VideoPreset::Ultra, 24, false);
    assert_eq!(bal, BuiltinShadowQuality::Natural);
    assert_eq!(high, BuiltinShadowQuality::Medium);
    assert_eq!(ultra, BuiltinShadowQuality::High);
    assert_eq!(off, BuiltinShadowQuality::Off);
}
