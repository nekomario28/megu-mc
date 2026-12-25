// SPDX-License-Identifier: LGPL-3.0-or-later
//! HUD tests: F3 rows, boss bars, hotbar metadata, nametags and tooltips.

use super::*;

/// Status toasts are a non-vanilla surface: the top-right stack only
/// receives the status line while `seamless_qol.toast_notifications` is on.
#[test]
pub(in crate::window) fn status_line_mirrors_the_opt_in_toast_stack() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.status_line("shader options saved");
    assert!(app.ui.toasts.is_empty(), "vanilla paints no toast stack");
    assert_eq!(app.ui.title_status.as_deref(), Some("shader options saved"));

    app.ui.settings.qol.toast_notifications = true;
    app.status_line("connected");
    assert_eq!(app.ui.toasts.len(), 1);
    assert_eq!(app.ui.toasts.visible()[0].body, "connected");

    // Ticking the TTL across frames expires the toast instead of pinning
    // it forever (`tick_toasts` clamps a single frame to 1 s so a hitch
    // cannot swallow a fresh toast).
    for _ in 0..5 {
        app.tick_toasts(1.0);
    }
    assert!(app.ui.toasts.is_empty());
}

/// Opt-in auto-replenish: no click leaves the client while the gate is
/// off (vanilla), and the hotbar swap reaches the worker once armed.
#[test]
pub(in crate::window) fn auto_replenish_sends_no_click_in_vanilla_and_a_hotbar_swap_when_armed() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    let (_tx, incoming) = std::sync::mpsc::sync_channel(8);
    let (outgoing, out_rx) = std::sync::mpsc::sync_channel(8);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    let bread = protocol_767_table()
        .registry_id("minecraft:item", "minecraft:bread")
        .expect("pinned item registry");
    live.player_inventory.insert(
        12,
        ItemStackComponents {
            count: 6,
            item_id: i32::try_from(bread).expect("id fits"),
            added: Vec::new(),
            removed: Vec::new(),
        },
    );
    app.attach_live(live);
    if let Some(live) = app.live.as_mut() {
        live.hud.selected_slot = 3;
    }
    app.container_screen = Some(ContainerScreenState::new(
        &PLAYER_INVENTORY_SCHEMA,
        0,
        0,
        "Inventory".to_owned(),
    ));
    if let Some(screen) = app.container_screen.as_mut() {
        screen.set_slot(12, UiItemStack::new(bread, 6));
        screen.set_slot(39, UiItemStack::empty());
    }
    app.depleted_hotbar_item = Some("minecraft:bread".to_owned());
    // Attaching a session may already queue setup commands; only the
    // helper's own click matters below.
    while out_rx.try_recv().is_ok() {}

    // Vanilla: the plan never runs, so no click is queued.
    app.run_inventory_helpers();
    assert!(out_rx.try_recv().is_err(), "no click in vanilla");
    assert_eq!(app.depleted_hotbar_item.as_deref(), Some("minecraft:bread"));

    // Armed: the refill rides the vanilla hotbar-swap click.
    app.inventory_helpers.auto_replenish = true;
    app.run_inventory_helpers();
    assert!(out_rx.try_recv().is_ok(), "the armed helper sends its click");
    assert!(app.depleted_hotbar_item.is_none());
}

/// The window half of the death loop, driven through the same
/// `sync_death_screen`/`dispatch_ui_action` path `render_frame` and
/// the event handlers use: kill packet -> `Screen::Death` -> Respawn
/// click -> `client_command(0)` queued -> server recovery -> HUD.
#[test]
pub(in crate::window) fn death_to_respawn_drives_screen_death_then_hud() {
    use megu_client::protocol::{ClientPlayEvent, DimensionMeta, PlayEvent};

    let mut app = GpuApp::new(GpuCliConfig::default());
    // A real outgoing channel pair: the receiver end must stay alive
    // or `request_respawn`'s `try_send` fails as disconnected.
    let (_tx, incoming) = std::sync::mpsc::sync_channel(8);
    let (outgoing, _rx) = std::sync::mpsc::sync_channel(8);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.status = SessionStatus::Playing;
    live.pose = Some(PlayerPose {
        feet: [0.0; 3],
        yaw: 0.0,
        pitch: 0.0,
    });
    app.attach_live(live);
    app.ui.screen = Screen::InGameHud;

    // Anonymous-NBT `{"text":"..."}` — the kill packet's message.
    let mut kill_nbt = vec![10u8, 8];
    kill_nbt.extend_from_slice(&4u16.to_be_bytes());
    kill_nbt.extend_from_slice(b"text");
    let msg = "Tester was slain by Creeper";
    kill_nbt.extend_from_slice(&(msg.len() as u16).to_be_bytes());
    kill_nbt.extend_from_slice(msg.as_bytes());
    kill_nbt.push(0);
    app.live
        .as_mut()
        .unwrap()
        .apply_event(ClientPlayEvent::Play(PlayEvent::PlayerCombatKill {
            player_id: 11,
            message_nbt: kill_nbt,
        }))
        .unwrap();

    // The per-frame sync turns death into Screen::Death with the
    // decoded cause; the cursor policy un-grabs (not InGameHud).
    app.sync_death_screen();
    assert_eq!(app.ui.screen, Screen::Death);
    assert_eq!(app.ui.death.cause_message.as_deref(), Some(msg));
    assert!(!app.wants_cursor_grab());
    assert!(app.ui_wants_input());

    // Respawn click -> UiAction::PerformRespawn -> the host queues
    // `client_command(0)` (`respawn_pending` proves dispatch; the
    // WorkerCommand variant itself is covered in live_session tests).
    // Vanilla 1.21.1 locks the primary death button for the first 20 ticks
    // to prevent accidental clicks on death.
    for _ in 0..megu_ui::vanilla_metrics::DEATH_ENABLE_DELAY_TICKS {
        app.ui.tick_death();
    }
    app.ui.render(1280, 720);
    let region = app
        .ui
        .hit_regions
        .iter()
        .find(|r| r.id == megu_ui::state::WidgetId::DeathRespawn)
        .copied()
        .expect("respawn button region");
    let actions = app.ui.handle_input(UiInputEvent::Click {
        x: region.rect.x + 2,
        y: region.rect.y + 2,
    });
    assert_eq!(actions, vec![UiAction::PerformRespawn]);
    for action in &actions {
        app.dispatch_ui_action(action);
    }
    assert!(
        app.live.as_ref().unwrap().death.respawn_pending(),
        "PerformRespawn dispatch must queue the packet"
    );
    // Still dead — nothing marked the player alive yet.
    app.sync_death_screen();
    assert_eq!(app.ui.screen, Screen::Death);

    // Server recovery clears death; the next sync returns to the HUD.
    app.live
        .as_mut()
        .unwrap()
        .apply_event(ClientPlayEvent::Play(PlayEvent::Respawn {
            dimension: DimensionMeta::default(),
            game_mode: 0,
        }))
        .unwrap();
    app.live
        .as_mut()
        .unwrap()
        .apply_event(ClientPlayEvent::Play(PlayEvent::SetHealth {
            health: 20.0,
            food: 20,
            saturation: 5.0,
        }))
        .unwrap();
    app.sync_death_screen();
    assert_eq!(app.ui.screen, Screen::InGameHud);
    assert!(app.ui.death.cause_message.is_none());
}

/// Hotbar slot keys (and the scroll handler that reuses the same
/// event) echo the held slot to the server.
#[test]
pub(in crate::window) fn hotbar_selection_sends_set_carried_item() {
    use crate::live_session::WorkerCommand;

    let (tx, incoming) = std::sync::mpsc::sync_channel(8);
    let (outgoing, rx) = std::sync::mpsc::sync_channel(8);
    let _ = tx;
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.status = SessionStatus::Playing;
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.attach_live(live);
    // Attaching seeds the changed `client_information` tuple, which
    // flushes one legitimate announce command — drain it so the
    // assertions below observe only the action under test.
    while rx.try_recv().is_ok() {}

    app.dispatch_input(WindowInputEvent::SelectHotbar(5));
    assert_eq!(app.ui.hud.selected_slot, 5);
    assert!(
        matches!(rx.try_recv(), Ok(WorkerCommand::SetCarriedItem { slot: 5 })),
        "slot change must echo set_carried_item to the server"
    );
}

/// Every hotbar decoration lands on [`megu_ui::layout::HotbarLayout`]'s item
/// rect — vanilla's `w/2 - 88 + i*20`, `h - 19` icon origin — and the count
/// is `GuiGraphics.renderItemDecorations`'s shadowed white
/// `(x + 17 - width, y + 9)` string.
#[test]
pub(in crate::window) fn hotbar_decorations_use_hotbar_layout_item_rects() {
    use megu_ui::draw::UiCommand;
    use megu_ui::layout::{logical_rect_to_physical, HotbarLayout};
    let stack = LiveHotbarOverlayMeta {
        count: 12,
        damage: Some(3),
        max_damage: Some(10),
    };
    for (width, height) in [(1440u32, 720u32), (1365, 767)] {
        for scale in 1..=4u32 {
            let s = scale as i32;
            // `client-ui`'s `build_ctx` rounds the logical viewport UP.
            let logical_w = (width.min(i32::MAX as u32) as i32 + s - 1) / s;
            let logical_h = (height.min(i32::MAX as u32) as i32 + s - 1) / s;
            let layout = HotbarLayout::new(logical_w, logical_h);
            for index in 0..HotbarLayout::SLOT_COUNT {
                let item = logical_rect_to_physical(layout.item_rect(index), s);
                // Vanilla `Gui.renderItemHotbar` item origin.
                assert_eq!(item.x, (logical_w / 2 - 88 + 20 * index as i32) * s);
                assert_eq!(item.y, (logical_h - 19) * s);
                let mut list = UiDrawList::new();
                let mut hotbar = [None; 9];
                hotbar[index] = Some(stack);
                apply_live_hotbar_metadata(
                    width, height, scale, &hotbar, None, 0, true, &mut list,
                );
                let width_px = text_width("12", scale) as i32;
                assert!(
                    list.commands.iter().any(|command| matches!(command,
                        UiCommand::Text { x, y, scale: text_scale, color, text, shadow: true }
                        if *text_scale == scale
                            && text == "12"
                            && *color == UiColor::rgb(255, 255, 255)
                            && *x == item.x + 17 * s - width_px
                            && *y == item.y + 9 * s
                    )),
                    "slot {index} at {width}x{height} scale {scale} must decorate {item:?}"
                );
            }
        }
    }
}

/// The durability bar is vanilla's 13×2 opaque-black background at
/// `(+2, +13)` under a `getBarWidth`-wide, one-pixel-tall `getBarColor`
/// fill — not the retired 13×1 linear red/green ramp.
#[test]
pub(in crate::window) fn hotbar_durability_bar_matches_vanilla_geometry_and_hsv_ramp() {
    use megu_ui::draw::UiCommand;
    use megu_ui::layout::{logical_rect_to_physical, HotbarLayout};
    let stack = LiveHotbarOverlayMeta {
        count: 1,
        damage: Some(3),
        max_damage: Some(10),
    };
    let scale = 2u32;
    let s = scale as i32;
    let layout = HotbarLayout::new((1440 + s - 1) / s, (720 + s - 1) / s);
    let item = logical_rect_to_physical(layout.item_rect(0), s);
    let mut list = UiDrawList::new();
    let mut hotbar = [None; 9];
    hotbar[0] = Some(stack);
    apply_live_hotbar_metadata(1440, 720, scale, &hotbar, None, 0, true, &mut list);
    // `Item.getBarWidth` (`cul.e`): round(13 - 3·13/10) = 9.
    let bar_width = 9;
    let bg = UiRect::new(item.x + 2 * s, item.y + 13 * s, 13 * scale, 2 * scale);
    let fill = UiRect::new(item.x + 2 * s, item.y + 13 * s, bar_width * scale, scale);
    assert!(list.commands.iter().any(|command| matches!(command,
        UiCommand::FillRect { rect, color } if *rect == bg && *color == UiColor::rgb(0, 0, 0)
    )));
    assert!(list.commands.iter().any(|command| matches!(command,
        UiCommand::FillRect { rect, color } if *rect == fill && *color == UiColor::rgb(153, 255, 0)
    )));
    // `count == 1` draws no count string.
    assert!(!list
        .commands
        .iter()
        .any(|command| matches!(command, UiCommand::Text { .. })));
    // `Mth.hsvToRgb(max(0, (max − damage)/max) / 3, 1, 1)` oracle rows:
    // full remaining = green, half = yellow, none = red, 90 % = 51/255 red.
    assert_eq!(durability_bar_color(0, 10), UiColor::rgb(0, 255, 0));
    assert_eq!(durability_bar_color(5, 10), UiColor::rgb(255, 255, 0));
    assert_eq!(durability_bar_color(10, 10), UiColor::rgb(255, 0, 0));
    assert_eq!(durability_bar_color(1, 10), UiColor::rgb(51, 255, 0));
}

/// The 2D slot lane carries no glint of its own — vanilla composites the
/// foil over the item geometry — so the only predicate left is the shared
/// foil check every other lane reads.
#[test]
pub(in crate::window) fn the_2d_slot_lane_no_longer_invents_a_glint_colour() {
    fn stack(patch: Option<(i32, Vec<u8>)>) -> ItemStackComponents {
        ItemStackComponents {
            count: 1,
            item_id: 5,
            added: patch
                .map(
                    |(type_id, data)| megu_client::protocol::ItemComponentPatch {
                        type_id,
                        data,
                    },
                )
                .into_iter()
                .collect(),
            removed: Vec::new(),
        }
    }

    assert!(crate::live_session::item_stack_has_foil(&stack(Some((
        9,
        vec![1, 1, 1]
    )))));
    assert!(crate::live_session::item_stack_has_foil(&stack(Some((
        23,
        vec![1, 1, 1]
    )))));
    assert!(crate::live_session::item_stack_has_foil(&stack(Some((
        18,
        vec![1]
    )))));
    assert!(!crate::live_session::item_stack_has_foil(&stack(Some((
        9,
        vec![0, 1]
    )))));
    assert!(!crate::live_session::item_stack_has_foil(&stack(None)));
    assert!(!crate::live_session::item_stack_has_foil(&stack(Some((
        18,
        vec![0]
    )))));
}

/// The glint is **not** an albedo rewrite.
///
/// Vanilla draws the foil over the item quads or the armor mesh, so a
/// staged entity keeps its deterministic per-entity tint whatever its
/// hands or drops carry; the drop is still staged exactly once per count
/// layer.
#[test]
pub(in crate::window) fn staged_entity_tint_does_not_carry_the_glint() {
    use megu_client::protocol::{write_varint, ClientPlayEvent, PlayEvent};
    let mut live = LiveSession::offline_with_null_audio();
    window_test_add_entity(&mut live, 40, 58, [0.0, 64.0, 0.0]);
    let item_id = megu_proto::table::ProtocolTable::v767_builtin()
        .registry_id("minecraft:item", "minecraft:diamond_sword")
        .unwrap() as i32;
    let mut item_meta = vec![8u8, 7];
    item_meta.extend_from_slice(&{
        let mut wire = Vec::new();
        write_varint(&mut wire, 1);
        write_varint(&mut wire, item_id);
        write_varint(&mut wire, 1);
        write_varint(&mut wire, 0);
        write_varint(&mut wire, 9); // minecraft:enchantments
        wire.extend_from_slice(&[1, 0x1d, 0x05, 0x00]);
        wire
    });
    item_meta.push(0xFF);
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetEntityData {
        eid: 40,
        raw_entries: item_meta,
    }))
    .unwrap();
    let spec = *live.entity_rig(40).unwrap();
    let tracked = live.world.entities.get(&40);
    let mut cache = LiveEntityRenderCache::default();
    let mut refs = Vec::new();
    stage_live_entity(
        &live,
        &mut cache,
        &mut refs,
        None,
        None,
        40,
        spec,
        [0.0, 64.0, 0.0],
        tracked,
        test_camera_basis(),
        0.05,
    );
    assert!(!refs.is_empty(), "the drop must still stage");
    let base = live_entity_overlay(0.0, ENTITY_WHITE_OVERLAY_NONE);
    assert!(
        refs.iter()
            .all(|(_, _, tint, _, overlay)| *tint == NEUTRAL_ENTITY_TINT && *overlay == base),
        "an enchanted drop must not recolour the entity mesh"
    );
    // The foil fact is forwarded instead: the additive staging pass draws
    // the same item mesh again through `RenderType.entityGlint`.
    assert!(
        cache.foil_entity_ids.contains(&40),
        "a foiled drop must be staged on the entity-glint lane"
    );
    // A plain drop is not: the lane never invents a glint for an
    // unenchanted stack.
    window_test_add_entity(&mut live, 41, 58, [1.0, 64.0, 0.0]);
    let plain_spec = *live.entity_rig(41).unwrap();
    let plain_tracked = live.world.entities.get(&41);
    let mut plain_refs = Vec::new();
    stage_live_entity(
        &live,
        &mut cache,
        &mut plain_refs,
        None,
        None,
        41,
        plain_spec,
        [1.0, 64.0, 0.0],
        plain_tracked,
        test_camera_basis(),
        0.05,
    );
    assert!(!plain_refs.is_empty(), "the plain drop stages too");
    assert!(!cache.foil_entity_ids.contains(&41));
}

/// `F3 + B` / `F3 + G` build the vanilla world-space segment set, and
/// `F3 + I` names the entity it copies.
#[test]
#[cfg(megu_vanilla_data)]
pub(in crate::window) fn f3_hitboxes_borders_and_entity_copy_are_wired() {
    let mut live = LiveSession::offline_with_null_audio();
    live.pose = Some(PlayerPose {
        feet: [1.5, 64.0, 1.5],
        yaw: 0.0,
        pitch: 0.0,
    });
    window_test_add_entity(&mut live, 90, 124, [1.5, 64.0, 4.5]);
    let camera = Camera {
        position: [1.5, 65.62, 1.5],
        ..Camera::default()
    };

    let mut lines = Vec::new();
    build_debug_world_lines(Some(&live), None, &camera, None, false, false, &mut lines);
    assert!(lines.is_empty(), "both overlays off must emit nothing");

    build_debug_world_lines(Some(&live), None, &camera, None, true, false, &mut lines);
    // Living biped: 12 white box edges + 4 red eye-height edges + blue ray.
    assert_eq!(lines.len(), 17, "one zombie hitbox: {lines:?}");
    assert!(lines.iter().any(|line| line.rgba == [255, 0, 0, 255]));
    assert!(lines.iter().any(|line| line.rgba == [0, 0, 255, 255]));
    assert!(lines.iter().any(|line| line.rgba == [255, 255, 255, 255]));

    build_debug_world_lines(Some(&live), None, &camera, None, false, true, &mut lines);
    assert!(!lines.is_empty(), "F3+G must emit chunk borders");
    assert!(lines.iter().any(|line| line.rgba == [255, 0, 0, 128]));
    // Borders are clamped to the dimension's Y span.
    assert!(lines.iter().all(|line| {
        [line.start[1], line.end[1]].iter().all(|y| {
            (live.world.dimension.min_y as f32) <= *y
                && *y <= (live.world.dimension.min_y + live.world.dimension.height) as f32
        })
    }));

    assert_eq!(
        debug_entity_target_name(&live, 90),
        "minecraft:zombie",
        "F3+I copies the rig registry name"
    );
    assert_eq!(
        debug_entity_target_name(&live, 31_337),
        "unknown:entity_31337"
    );
    assert!(entity_hitbox_is_living(EntityRigArchetype::Biped));
    assert!(!entity_hitbox_is_living(
        EntityRigArchetype::ProjectileOrItem
    ));
}

/// `F3 + H` appends the vanilla metadata suffix: durability, the
/// namespaced id, and the component count.
#[test]
pub(in crate::window) fn advanced_tooltips_append_durability_id_and_component_count() {
    use megu_ui::container_screen::UiItemStack;

    let components = ItemStackComponents {
        count: 1,
        item_id: 840,
        added: vec![
            megu_client::protocol::ItemComponentPatch {
                // 1561 as a protocol varint: 0x99 (0x19 | continue), 0x0c.
                type_id: 2,
                data: vec![0x99, 0x0c],
            },
            megu_client::protocol::ItemComponentPatch {
                type_id: 3,
                data: vec![10],
            },
        ],
        removed: Vec::new(),
    };
    let stack = UiItemStack::new(840, 1)
        .with_namespaced_id("minecraft:diamond_pickaxe")
        .with_name("Diamond Pickaxe");
    let decorated = apply_advanced_tooltips(stack, Some(&components));
    assert_eq!(
        decorated.lore,
        [
            "Durability: 1551 / 1561".to_owned(),
            "minecraft:diamond_pickaxe".to_owned(),
            "2 component(s)".to_owned(),
        ],
        "advanced tooltip lines must match the kernel formatter text"
    );

    let plain = UiItemStack::new(1, 1).with_namespaced_id("minecraft:stone");
    assert_eq!(
        apply_advanced_tooltips(plain, None).lore,
        ["minecraft:stone".to_owned()]
    );
}

/// `F3 + T` reports the deterministic value of a headless asset reload
/// instead of claiming success when no client JAR exists.
#[test]
pub(in crate::window) fn f3_t_reload_reports_a_deterministic_outcome() {
    let mut app = GpuApp::new(GpuCliConfig::default());
    app.dispatch_input(WindowInputEvent::DebugChord(
        DebugChordAction::ReloadResourcePacks,
    ));
    let reload_lines: Vec<&str> = app
        .debug_messages
        .iter()
        .map(String::as_str)
        .filter(|line| line.starts_with("Resource reload"))
        .collect();
    assert_eq!(
        reload_lines.len(),
        1,
        "F3+T must report exactly one reload line: {:?}",
        app.debug_messages
    );
    // A headless app never loaded assets, so the chord reports the
    // deterministic unavailable outcome instead of claiming a rescan.
    assert_eq!(reload_lines[0], "Resource reload unavailable");
    assert!(!app.reload_debug_assets());
    assert!(app.vanilla_runtime_assets.is_none());
}

#[test]
pub(in crate::window) fn logical_hud_bindings_include_typed_named_and_effect_sprites() {
    let mut textures = VanillaGuiTextureAtlas::default();
    textures
        .entries
        .push((VanillaGuiSpriteId::Hotbar, placement(182, 22)));
    textures
        .named_entries
        .push(("sprites/hud/food_half.png".to_string(), placement(9, 9)));
    textures.named_entries.push((
        "sprites/hud/heart/poisoned_full.png".to_string(),
        placement(9, 9),
    ));
    textures
        .named_entries
        .push(("mob_effect/speed".to_string(), placement(18, 18)));
    textures.named_entries.push((
        "sprites/container/furnace/burn_progress.png".to_string(),
        placement(16, 16),
    ));
    textures.named_entries.push((
        "sprites/container/inventory/effect_background_large.png".to_string(),
        placement(120, 32),
    ));
    textures.named_entries.push((
        "sprites/widget/page_forward_highlighted.png".to_string(),
        placement(23, 13),
    ));
    textures
        .named_entries
        .push(("book.png".to_string(), placement(192, 192)));

    let mut atlas = megu_ui::draw::GuiSpriteAtlas::default();
    install_logical_gui_sprite_bindings(&mut atlas, &textures);

    for key in [
        hud_sprite_ids::HOTBAR,
        hud_sprite_ids::FOOD_HALF,
        "hud/heart/poisoned_full",
        "mob_effect/speed",
        megu_ui::draw::gui_sprite_ids::EFFECT_BACKGROUND_LARGE,
        megu_ui::draw::gui_sprite_ids::PAGE_FORWARD_HIGHLIGHTED,
        megu_ui::draw::gui_texture_ids::BOOK,
    ] {
        let bound = atlas
            .named_sprite(key)
            .unwrap_or_else(|| panic!("missing logical GUI binding {key}"));
        assert_eq!(bound.uv_min, [0.25, 0.5], "{key}");
        assert_eq!(bound.uv_max, [0.75, 1.0], "{key}");
    }
    assert!(
        atlas
            .named_sprite("hud/container/furnace/burn_progress")
            .is_none(),
        "a container sprite keeps its vanilla id, not a `hud/` rewrite"
    );
    assert!(
        atlas
            .named_sprite("container/furnace/burn_progress")
            .is_some(),
        "GUI sprite ids are the path under textures/gui/sprites/"
    );
}

/// Built-in module #6, recursive half: with `seamless_portals` off the
/// client stages `&[]` — no recursive view, no comfort settle, no closing
/// rift — even when a one-way End gate is registered and a one-way commit
/// arrives. Opting in is what turns each of them on.
#[test]
pub(in crate::window) fn seamless_one_way_portal_effects_stay_inert_while_module_is_off() {
    use megu_proto::seamless_portal::{encode_seamless_portal_packet, SeamlessDimCommit};
    let camera = Camera {
        position: [0.0, 64.0, 10.0],
        yaw_deg: 0.0,
        pitch_deg: 0.0,
        ..Camera::default()
    };
    let aspect = 16.0 / 9.0;
    let mut app = GpuApp::new(GpuCliConfig::default());
    assert!(
        !app.ui.settings.qol.seamless_portals,
        "the shipped default is pure vanilla"
    );
    app.portal_world
        .register_gate(portal_gate(21, "minecraft:overworld", "minecraft:the_end"));

    // No recursive view: the frame camera is handed an empty stack.
    assert!(seamless_portal_pass_configs(
        &app.ui.settings,
        &app.portal_world,
        "minecraft:overworld",
        &camera,
        aspect,
        &|_| None,
    )
    .is_empty());

    // No arrival comfort and no closing rift, whichever path arms them:
    // the direct one-way arm, and the one-way `CommitTransfer` the server
    // sends once the player lands on the platform.
    app.arm_seamless_one_way_arrival(Some(portal_gate(
        21,
        "minecraft:overworld",
        "minecraft:the_end",
    )));
    assert!(app.end_arrival_comfort.is_none());
    assert!(app.closing_rift.is_none());
    assert!(app.seamless_one_way_gate.is_none());

    let commit = SeamlessPortalPacket::CommitTransfer(SeamlessDimCommit {
        transfer_id: 4,
        target_dim_id: END_DIM_ID.to_string(),
        landing_pos: END_PORTAL_PLATFORM_LANDING,
        landing_vel: [0.0; 3],
        landing_yaw: 90.0,
        landing_pitch: 0.0,
        crossfade_ms: 0,
        keep_momentum: false,
    });
    assert!(!app.apply_seamless_portal_channel(
        SEAMLESS_PORTAL_CHANNEL,
        &encode_seamless_portal_packet(&commit),
    ));

    // Advancing never resurrects either effect, and the frame camera keeps
    // no stance override at all — vanilla's instant teleport exactly.
    app.advance_seamless_one_way_effects(0.25);
    assert!(app.end_arrival_comfort.is_none());
    assert!(app.closing_rift.is_none());
    assert!(app.end_arrival_camera_stance().is_none());
}

/// `F1` hides the HUD *and* the first-person hand: vanilla's hand gate is
/// `!options.hideGui` on top of the first-person/not-sleeping/not-spectator
/// terms, so the two surfaces share one flag.
#[test]
pub(in crate::window) fn hud_hidden_suppresses_the_first_person_hand() {
    // The plain first-person case draws the hand.
    assert!(first_person_hand_visible(true, false, 0, false));
    assert!(first_person_hand_visible(true, false, 1, false));
    // F1 hides the HUD, and therefore the hand.
    assert!(!first_person_hand_visible(true, false, 0, true));
    // The pre-existing terms are unchanged.
    assert!(!first_person_hand_visible(false, false, 0, false));
    assert!(!first_person_hand_visible(true, true, 0, false));
    assert!(!first_person_hand_visible(true, false, 3, false));
    // F1 in spectator stays hidden for both reasons.
    assert!(!first_person_hand_visible(true, false, 3, true));
}

/// The four `options.txt` accessibility sliders reach their live consumers
/// instead of the pinned constants.
#[test]
pub(in crate::window) fn vanilla_sliders_flow_into_fov_tilt_and_glint() {
    let mut app = GpuApp::new(GpuCliConfig::default());

    // `fovEffectScale` rides `FovModifierInputs`, which the frame path
    // installs on the camera controller.
    app.ui.settings.vanilla.fov_effect_scale = 0.0;
    assert_eq!(app.fov_modifier_inputs().fov_effect_scale, 0.0);
    app.ui.settings.vanilla.fov_effect_scale = 0.35;
    assert!((app.fov_modifier_inputs().fov_effect_scale - 0.35).abs() < 1e-6);

    // `glintSpeed` / `glintStrength` ride `set_glint_options`.
    app.ui.settings.vanilla.glint_speed = 0.25;
    app.ui.settings.vanilla.glint_strength = 0.5;
    assert_eq!(app.glint_uniforms(), (0.25, 0.5));
    // The shipped defaults still reproduce the pinned constants.
    app.ui.settings.vanilla.glint_speed = 0.5;
    app.ui.settings.vanilla.glint_strength = 0.75;
    assert_eq!(
        app.glint_uniforms(),
        (
            megu_client_mesh::glint::DEFAULT_GLINT_SPEED,
            megu_client_mesh::glint::DEFAULT_GLINT_STRENGTH
        )
    );

    // `damageTiltStrength` scales `bobHurt`; `0.0` is vanilla's
    // "no screen tilt", which the default strength is not.
    let tilted = compute_hurt_tilt(
        0.5,
        90.0,
        90.0,
        vanilla_unit_option(
            app.ui.settings.vanilla.damage_tilt_strength,
            DEFAULT_DAMAGE_TILT_STRENGTH,
        ),
    );
    assert!(tilted.roll_rad.abs() > 1e-4, "default tilt strength tilts");
    app.ui.settings.vanilla.damage_tilt_strength = 0.0;
    let flat = compute_hurt_tilt(
        0.5,
        90.0,
        90.0,
        vanilla_unit_option(
            app.ui.settings.vanilla.damage_tilt_strength,
            DEFAULT_DAMAGE_TILT_STRENGTH,
        ),
    );
    assert_eq!(flat, HurtTilt::default());

    // `particles` feeds the windowed render config through the same
    // ordinal decode the Video screen persists.
    app.ui.settings.vanilla.particles = 2;
    let settings = app.ui.settings.clone();
    app.apply_settings(&settings);
    assert_eq!(app.render_config().particles, ParticleLevel::Minimal);
    app.ui.settings.vanilla.particles = 0;
    let settings = app.ui.settings.clone();
    app.apply_settings(&settings);
    assert_eq!(app.render_config().particles, ParticleLevel::All);
}
