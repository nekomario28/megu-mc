// SPDX-License-Identifier: LGPL-3.0-or-later
//! HUD geometry, hotbar/vitals, chat and toast regressions.

use crate::state::{
    ChatTrustBadge, HudState, LiveStatusEffect, MinimapMode, Screen, SettingsLayoutMode,
    SettingsTab, UiLang, UiState, VisualStylePreset, WidgetId, tr,
};
use crate::draw::{
    GuiSpriteAtlas, UiColor, UiDrawList, UiRect, hud_sprite_ids, palette as pal, text_width,
    UiCommand,
};
use crate::hud_sprite_catalog::HeartFamily;
use crate::hud_widgets::{ChatLine, TAB_HEAD_COLUMN};
use crate::vanilla_metrics as vm;
use crate::vanilla_widgets::ITEM_COOLDOWN_TINT;
use crate::qol_helpers::{KeyBindings, KeybindEntry, ToastKind};
use super::*;
use crate::layout::hud_overlays::{hud_effect_active, hud_heart_family};

#[test]
fn tab_header_and_footer_bracket_team_colored_rows() {
    let mut ui = hotbar_geometry_state(1);
    ui.hud.show_player_list = true;
    ui.hud.tab_header = "Lobby\nWelcome".into();
    ui.hud.tab_footer = "Server 1".into();
    ui.hud.players = vec![("[Red] Alex".into(), 40)];
    ui.hud.player_colors = vec![Some([255, 85, 85])];
    let rendered = ui.render(800, 480);
    let text_row = |expected: &str| {
        rendered
            .commands
            .iter()
            .find_map(|command| match command {
                UiCommand::Text { text, y, color, .. } if text == expected => {
                    Some((*y, *color))
                }
                _ => None,
            })
            .unwrap()
    };
    let (member_y, tint) = text_row("[Red] Alex");
    assert!(text_row("Lobby").0 < text_row("Welcome").0);
    assert!(text_row("Welcome").0 < member_y && member_y < text_row("Server 1").0);
    assert_eq!(tint, UiColor::rgb(255, 85, 85));
    ui.hud.show_player_list = false;
    assert!(!ui.render(800, 480).commands.iter().any(
        |c| matches!(c, UiCommand::Text { text, .. } if text == "Lobby" || text == "Server 1")
    ));
}

#[test]
fn held_map_has_a_bounded_viewport_and_respects_hud_visibility() {
    let mut ui = hotbar_geometry_state(1);
    ui.settings.visual.preset = crate::state::VisualStylePreset::MeguNatural;
    ui.hud.held_map = Some(std::sync::Arc::new(crate::state::HudMap {
        id: 3,
        scale: 2,
        locked: true,
        pixels: vec![[0; 4]; 128 * 128].into(),
        icons: Vec::new(),
    }));
    let rect = held_map_viewport(&ui, 800, 480).unwrap();
    assert_eq!((rect.w, rect.h), (128, 128));
    assert!(rect.x > 400 && rect.y > 0 && rect.bottom() < 480);
    let list = ui.render(800, 480);
    assert!(
        list.commands
        .iter()
            .any(|c| matches!(c, UiCommand::Text { text, .. } if text == "Locked map"))
    );
    ui.hud.show_player_list = true;
    assert!(held_map_viewport(&ui, 800, 480).is_none());
    ui.hud.show_player_list = false;
    ui.hud.hud_hidden = true;
    assert!(held_map_viewport(&ui, 800, 480).is_none());
}

#[test]
fn held_map_minimap_is_gated_behind_visual_opt_in() {
    let mut ui = hotbar_geometry_state(1);
    ui.hud.held_map = Some(std::sync::Arc::new(crate::state::HudMap {
        id: 3,
        scale: 2,
        locked: false,
        pixels: vec![[0; 4]; 128 * 128].into(),
        icons: Vec::new(),
    }));
    // Vanilla preset: the non-vanilla corner minimap never draws,
    // even with a held map and unrestricted fair-play maps.
    assert_eq!(ui.settings.visual.preset, VisualStylePreset::Vanilla);
    assert!(held_map_viewport(&ui, 800, 480).is_none());
    // Opting into the non-vanilla visual style enables the QoL map.
    ui.settings.visual.preset = VisualStylePreset::MeguNatural;
    assert!(held_map_viewport(&ui, 800, 480).is_some());
    // The fair-play minimap switch can still disable it entirely.
    ui.settings.fair_play.minimap_mode = MinimapMode::Disabled;
    assert!(held_map_viewport(&ui, 800, 480).is_none());
    ui.settings.fair_play.minimap_mode = MinimapMode::Unrestricted;
    assert!(held_map_viewport(&ui, 800, 480).is_some());
}

#[test]
fn cartography_preview_matches_vanilla_branch_geometry() {
    use CartographyDraw as D;
    let data = |locked: bool, scale: i32| Some(CartographyMapData { locked, scale });
    // Empty slot, no map data: the default `map` frame draws but
    // `renderMapAt` no-ops, so no map blit is emitted.
    let p = cartography_table_preview(0, 0, CartographySlot1::Empty, None);
    assert_eq!(
        p.draws,
        vec![D::Sprite {
            sprite: CARTOGRAPHY_SPRITE_MAP,
            x: 67,
            y: 13,
            w: 66,
            h: 66,
            z_bias: 0.0
        }]
    );
    assert!(p.error_badge.is_none());
    // Paper zoom-out (`scaled_map`), absolute coords honour left/top.
    let p = cartography_table_preview(10, 20, CartographySlot1::Paper, data(false, 1));
    assert_eq!(
        p.draws,
        vec![
            D::Sprite {
                sprite: CARTOGRAPHY_SPRITE_SCALED_MAP,
                x: 77,
                y: 33,
                w: 66,
                h: 66,
                z_bias: 0.0
            },
            D::Map {
                x: 95,
                y: 51,
                scale: 0.226,
                z_bias: 0.0
            }
        ]
    );
    // Clone: `duplicated_map` frame + map at 0.34, then the second
    // frame at (67,29) + map under `translate(0,0,1)`.
    let p = cartography_table_preview(0, 0, CartographySlot1::FilledMap, data(false, 0));
    assert_eq!(
        p.draws,
        vec![
            D::Sprite {
                sprite: CARTOGRAPHY_SPRITE_DUPLICATED_MAP,
                x: 83,
                y: 13,
                w: 50,
                h: 66,
                z_bias: 0.0
            },
            D::Map {
                x: 86,
                y: 16,
                scale: 0.34,
                z_bias: 0.0
            },
            D::Sprite {
                sprite: CARTOGRAPHY_SPRITE_DUPLICATED_MAP,
                x: 67,
                y: 29,
                w: 50,
                h: 66,
                z_bias: 1.0
            },
            D::Map {
                x: 70,
                y: 32,
                scale: 0.34,
                z_bias: 1.0
            }
        ]
    );
    // Glass pane: `map` frame + `locked` overlay; the error flag does
    // not suppress this branch.
    let p = cartography_table_preview(0, 0, CartographySlot1::GlassPane, data(true, 0));
    assert_eq!(p.draws.len(), 3);
    assert_eq!(p.error_badge, Some(lr(35, 31, 28, 21)));
    match p.draws[1] {
        D::Map { scale, z_bias, .. } => {
            assert_eq!(scale, 0.45);
            assert_eq!(z_bias, 0.0);
        }
        other => panic!("expected map blit, got {other:?}"),
    }
    assert_eq!(
        p.draws[2],
        D::Sprite {
            sprite: CARTOGRAPHY_SPRITE_LOCKED,
            x: 118,
            y: 60,
            w: 10,
            h: 14,
            z_bias: 1.0
        }
    );
    // Locked map + paper: error badge and the paper branch is
    // suppressed, so the default `map` frame shows instead.
    let p = cartography_table_preview(0, 0, CartographySlot1::Paper, data(true, 1));
    assert_eq!(p.error_badge, Some(lr(35, 31, 28, 21)));
    assert_eq!(p.draws.len(), 2);
    assert!(matches!(
        p.draws[0],
        D::Sprite {
            sprite: CARTOGRAPHY_SPRITE_MAP,
            ..
        }
    ));
    match p.draws[1] {
        D::Map { scale, .. } => assert_eq!(scale, 0.45),
        other => panic!("expected map blit, got {other:?}"),
    }
    // Paper at scale >= 4 errors even unlocked.
    let p = cartography_table_preview(0, 0, CartographySlot1::Paper, data(false, 4));
    assert_eq!(p.error_badge, Some(lr(35, 31, 28, 21)));
    assert!(matches!(
        p.draws[0],
        D::Sprite {
            sprite: CARTOGRAPHY_SPRITE_MAP,
            ..
        }
    ));
}

/// The World tab's generator/toggle labels must be readable in both UI
/// languages and stay bounded from 640×360 to 1920×1080 — the range the
/// window can actually report.
#[test]
fn singleplayer_world_tab_labels_fit_every_viewport() {
    for (w, h, scale) in [(640, 360, 1), (1280, 720, 2), (1920, 1080, 3)] {
        for lang in [UiLang::En, UiLang::Ja] {
            let mut ui = UiState::default();
            ui.ui_scale = scale;
            ui.screen = Screen::CreateWorld;
            ui.settings.locale = match lang {
                UiLang::Ja => megu_core::i18n::BuiltinLocale::JaJp,
                UiLang::En => megu_core::i18n::BuiltinLocale::EnUs,
            };
            let (draw, regions) = layout_screen(&ui, w, h);
            let labels: Vec<&str> = draw
                .commands
                .iter()
                .filter_map(|c| match c {
                    UiCommand::Text { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            for (id, en, ja) in [
                (
                    WidgetId::SingleplayerWorldType,
                    "World Type",
                    "ワールドタイプ",
                ),
                (
                    WidgetId::SingleplayerGenerateStructures,
                    "Generate Structures",
                    "構造物を生成",
                ),
                (WidgetId::SingleplayerBonusChest, "Bonus Chest", "ボーナスチェスト"),
                (
                    WidgetId::SingleplayerAllowCommands,
                    "Allow Commands",
                    "コマンドを許可",
                ),
            ] {
                let region = regions
                    .iter()
                    .find(|r| r.id == id)
                    .unwrap_or_else(|| panic!("missing {id:?} at {w}x{h} {lang:?}"));
                assert!(
                    region.rect.x >= 0
                        && region.rect.y >= 0
                        && region.rect.x + region.rect.w as i32 <= w as i32
                        && region.rect.y + region.rect.h as i32 <= h as i32,
                    "{id:?} escapes {w}x{h}: {:?}",
                    region.rect
                );
                let needle = tr(lang, en, ja);
                assert!(
                    labels.iter().any(|t| t.contains(needle)),
                    "{needle} missing from {lang:?} labels at {w}x{h}"
                );
            }
        }
    }
}

#[test]
fn hotbar_layout_matches_the_vanilla_1211_rects() {
    // 640×360 logical: hotbar strip at (229, 338), offhand at (200, 337).
    let layout = HotbarLayout::new(640, 360);
    assert_eq!(layout.panel_rect(), UiRect::new(229, 338, 182, 22));
    assert_eq!(layout.offhand_rect(), UiRect::new(200, 337, 29, 24));
    assert_eq!(layout.offhand_rect_right(), UiRect::new(411, 337, 29, 24));
    // The 24 px offhand frame's last row is clipped by the viewport.
    assert_eq!(layout.occupied_rect(), UiRect::new(200, 337, 211, 23));
    // Item icons are the 16×16 cells inset by three pixels.
    assert_eq!(layout.item_rect(0), UiRect::new(232, 341, 16, 16));
    assert_eq!(layout.item_rect(8), UiRect::new(392, 341, 16, 16));
    // Selection sprite overhangs its 20×20 cell by one pixel.
    assert_eq!(layout.selection_rect(0), UiRect::new(228, 337, 24, 23));
    assert_eq!(layout.selection_rect(8), UiRect::new(388, 337, 24, 23));
    for index in 0..HotbarLayout::SLOT_COUNT {
        assert_eq!(
            layout.slot_rect(index),
            UiRect::new(
                layout.x0() + HotbarLayout::SLOT_PITCH * index as i32,
                layout.y0(),
                20,
                20,
            )
        );
        // The item icon sits inside its own cell.
        let cell = layout.slot_rect(index);
        let item = layout.item_rect(index);
        assert!(item.x >= cell.x && item.right() <= cell.right());
        assert!(item.y >= cell.y && item.bottom() <= cell.bottom());
    }
    assert_eq!(HotbarLayout::TOTAL_WIDTH, 211);
    assert_eq!(HotbarLayout::RESERVE, 22);
}

#[test]
fn offhand_chrome_and_decorations_follow_the_main_hand_side() {
    // `Gui.renderItemHotbar` (`fhy.m` 16–23, 280–355): the offhand frame
    // docks opposite the main hand, and the mirrored right sprite's border
    // column moves the 16×16 item cell from a 3 px to a 10 px inset.
    let (width, height) = (800u32, 600u32);
    for main_hand_right in [true, false] {
        let mut state = hotbar_geometry_state(2);
        state.settings.vanilla.main_hand_right = main_hand_right;
        state
            .hud
            .item_cooldowns
            .insert("Shield".to_string(), 0.5);
        let scale = layout_scale(&state, width, height);
        let logical_w = (width as i32 + scale - 1) / scale;
        let logical_h = (height as i32 + scale - 1) / scale;
        let layout = HotbarLayout::new(logical_w, logical_h);
        // The vanilla offhand frame is 24 px tall from `h - 23`; its last
        // row is clipped by the viewport exactly like the shipped sprite
        // blit, so the expected fill is clipped too.
        let clip = |rect: UiRect| {
            UiRect::new(
                rect.x,
                rect.y,
                (rect.right().min(logical_w) - rect.x).max(0) as u32,
                (rect.bottom().min(logical_h) - rect.y).max(0) as u32,
            )
        };
        let frame = if main_hand_right {
            layout.offhand_rect()
        } else {
            layout.offhand_rect_right()
        };
        let item = layout.offhand_item_rect(main_hand_right);
        // Both branches share the hotbar's `h - 19` item row; only the
        // inset differs.
        assert_eq!(item.y, layout.item_rect(0).y);
        assert_eq!(
            item.x,
            frame.x
                + if main_hand_right {
                    vm::HOTBAR_ITEM_INSET
                } else {
                    HotbarLayout::OFFHAND_ITEM_INSET_RIGHT
                }
        );

        let (draw, _) = layout_screen(&state, width, height);
        // No atlas bound, so the frame is the procedural `pal::SLOT` cell.
        let slot = logical_rect_to_physical(clip(frame), scale);
        assert!(
            draw.commands.iter().any(|cmd| matches!(
                cmd,
                UiCommand::FillRect { rect, color } if *rect == slot && *color == pal::SLOT
            )),
            "main_hand_right={main_hand_right}: no offhand frame at {slot:?}"
        );
        let other = if main_hand_right {
            layout.offhand_rect_right()
        } else {
            layout.offhand_rect()
        };
        let other = logical_rect_to_physical(clip(other), scale);
        assert!(
            !draw.commands.iter().any(|cmd| matches!(
                cmd,
                UiCommand::FillRect { rect, color } if *rect == other && *color == pal::SLOT
            )),
            "main_hand_right={main_hand_right}: frame also painted at {other:?}"
        );
        // The offhand ItemIcon sits on the 16×16 icon column, not the frame.
        let icon_rect = logical_rect_to_physical(item, scale);
        assert!(
            draw.commands.iter().any(|cmd| matches!(
                cmd,
                UiCommand::ItemIcon { rect, item_id }
                    if *rect == icon_rect && item_id.as_str() == "Shield"
            )),
            "main_hand_right={main_hand_right}: offhand ItemIcon off the item column"
        );
        // The cooldown wipe covers the item cell's bottom half (at `h - 19`),
        // not the frame's own top edge one pixel higher.
        let curtain = logical_rect_to_physical(UiRect::new(item.x, item.y + 8, 16, 8), scale);
        assert!(
            draw.commands.iter().any(|cmd| matches!(
                cmd,
                UiCommand::FillRect { rect, color }
                    if *rect == curtain && *color == ITEM_COOLDOWN_TINT
            )),
            "main_hand_right={main_hand_right}: cooldown wipe off the item cell"
        );
        // The occupancy mirror follows the painted side.
        let occupied = hud_occupied_rects(&state, width, height);
        assert!(
            occupied.contains(&logical_rect_to_physical(
                layout.occupied_rect_for(main_hand_right),
                scale
            )),
            "main_hand_right={main_hand_right}: reservation on the wrong side: {occupied:?}"
        );
    }
}

#[test]
fn heart_family_matches_effect_ids_and_full_frost_only() {
    fn effect(name: &str, display_name: &str) -> LiveStatusEffect {
        LiveStatusEffect {
            effect_id: 0,
            name: name.to_string(),
            display_name: display_name.to_string(),
            amplifier: 0,
            duration_ticks: 400,
            ambient: false,
            beneficial: false,
        }
    }
    let mut hud = HudState::default();
    assert_eq!(hud_heart_family(&hud), HeartFamily::Normal);

    // Namespaced registry id, then the bare path older snapshots carry.
    hud.status_effects = vec![effect("minecraft:poison", "Poison II")];
    assert_eq!(hud_heart_family(&hud), HeartFamily::Poisoned);
    hud.status_effects = vec![effect("poison", "Something Else")];
    assert_eq!(hud_heart_family(&hud), HeartFamily::Poisoned);
    // Vanilla tests the id: a different effect whose English name merely
    // contains "poison" must not tint the hearts.
    hud.status_effects = vec![effect("mycustompoison", "Poison")];
    assert_eq!(hud_heart_family(&hud), HeartFamily::Normal);
    // Wither wins over poison (`Gui$HeartType.a(cmx)` order).
    hud.status_effects = vec![
        effect("minecraft:wither", "Wither"),
        effect("poison", "Poison"),
    ];
    assert_eq!(hud_heart_family(&hud), HeartFamily::Withered);
    // Display-name fallback exists only for the legacy no-id shape.
    hud.status_effects = vec![effect("", "Poison")];
    assert_eq!(hud_heart_family(&hud), HeartFamily::Poisoned);
    // `Gui.renderFood`'s hunger sprite swap reads the same id path.
    hud.status_effects = vec![effect("minecraft:hunger", "Hunger")];
    assert!(hud_effect_active(&hud, "hunger"));
    assert!(!hud_effect_active(&hud, "poison"));

    // Frozen hearts need `isFullyFrozen()`, not the first frost pixel.
    hud.status_effects.clear();
    hud.screen_overlay.freezing_alpha = 0.5;
    assert_eq!(hud_heart_family(&hud), HeartFamily::Normal);
    hud.screen_overlay.freezing_alpha = 1.0;
    assert_eq!(hud_heart_family(&hud), HeartFamily::Frozen);
    hud.screen_overlay.freezing_alpha = 0.0;
    hud.fully_frozen = true;
    assert_eq!(hud_heart_family(&hud), HeartFamily::Frozen);
}

#[test]
fn vital_row_preserves_vanilla_pitch_and_right_anchor() {
    let left = VitalRow::left(40, 90);
    assert_eq!(left.cell_rect(0), UiRect::new(40, 90, 8, 8));
    assert_eq!(left.cell_rect(9), UiRect::new(112, 90, 8, 8));
    assert_eq!(left.sprite_rect(1), UiRect::new(48, 90, 9, 9));

    let right = VitalRow::right(160, 90);
    assert_eq!(right.cell_rect(0), UiRect::new(151, 90, 8, 8));
    assert_eq!(right.cell_rect(9), UiRect::new(79, 90, 8, 8));
    assert_eq!(right.sprite_rect(1), UiRect::new(143, 90, 9, 9));
}

#[test]
fn hotbar_layout_matches_hud_slots_and_occupied_rect_at_all_scales() {
    for (width, height) in [(1024u32, 768u32), (800, 600)] {
        for requested_scale in 1..=4u8 {
            let state = hotbar_geometry_state(requested_scale);
            let scale = layout_scale(&state, width, height);
            // Vanilla logical viewport rounds up (ceil(w/s)).
            let logical_w = (width as i32 + scale - 1) / scale;
            let logical_h = (height as i32 + scale - 1) / scale;
            let layout = HotbarLayout::new(logical_w, logical_h);

            let (draw, _) = layout_screen(&state, width, height);
            let mut slot_rects: Vec<UiRect> = draw
                .commands
                .iter()
                .filter_map(|cmd| match cmd {
                    UiCommand::FillRect { rect, color } if *color == pal::SLOT => Some(*rect),
                    _ => None,
                })
                .collect();
            slot_rects.sort_by_key(|rect| (rect.x, rect.y));
            // The vanilla offhand frame is 24 px tall from `h - 23`, so
            // its last row is clipped by the viewport exactly like the
            // shipped sprite blit; mirror that clip here.
            let clip = |rect: UiRect| UiRect::new(
                rect.x,
                rect.y,
                (rect.right().min(logical_w) - rect.x).max(0) as u32,
                (rect.bottom().min(logical_h) - rect.y).max(0) as u32,
            );
            let expected_slots: Vec<UiRect> = std::iter::once(layout.offhand_rect())
                .chain((0..HotbarLayout::SLOT_COUNT).map(|i| layout.slot_rect(i)))
                .map(|rect| logical_rect_to_physical(clip(rect), scale))
                .collect();
            assert_eq!(
                slot_rects, expected_slots,
                "hotbar slots diverged at {width}x{height}, requested scale {requested_scale}, effective scale {scale}",
            );

            let occupied = hud_occupied_rects(&state, width, height);
            let expected_block = logical_rect_to_physical(layout.occupied_rect(), scale);
            assert!(
                occupied.contains(&expected_block),
                "occupied reservation missing {expected_block:?} at {width}x{height}, requested scale {requested_scale}, effective scale {scale}: {occupied:?}",
            );
        }
    }
}

#[test]
fn hotbar_layout_panel_rect_matches_textured_hud_blit() {
    let (width, height) = (800u32, 600u32);
    let state = hotbar_geometry_state(4);
    let scale = layout_scale(&state, width, height);
    let logical = HotbarLayout::new(
        (width as i32 + scale - 1) / scale,
        (height as i32 + scale - 1) / scale,
    );
    let expected = logical_rect_to_physical(logical.panel_rect(), scale);

    let mut atlas = GuiSpriteAtlas::from_packed(1, 1, vec![0, 0, 0, 255], Vec::new());
    atlas.insert_named_sprite(
        hud_sprite_ids::HOTBAR,
        crate::draw::GuiSpriteEntry {
            uv_min: [0.0, 0.0],
            uv_max: [1.0, 1.0],
            width: HotbarLayout::HOTBAR_WIDTH as u32,
            height: HotbarLayout::HOTBAR_HEIGHT as u32,
            nine_slice_border: [0, 0, 0, 0],
        },
    );
    let mut draw = UiDrawList::new();
    let mut regions = Vec::new();
    layout_screen_into_with_gui_atlas(
        &state,
        width,
        height,
        &mut draw,
        &mut regions,
        Some(&atlas),
    );
    let matches = draw
        .commands
        .iter()
        .filter(|cmd| {
            matches!(
                cmd,
                UiCommand::ItemIcon { rect, item_id }
                    if *rect == expected && item_id.starts_with("@gui_uv:")
            )
        })
        .count();
    assert_eq!(
        matches, 1,
        "textured hotbar panel rect mismatch: {expected:?}"
    );
}

#[test]
fn toast_stack_hidden_when_off_or_empty() {
    let mut state = UiState::default();
    let mut out = UiDrawList::new();
    assert!(!layout_toast_stack(&state, 1280, 720, &mut out));
    assert!(out.commands.is_empty());

    // Toasts are opt-in, so the test arms the feature it exercises.
    state.settings.qol.toast_notifications = true;
    state.push_toast(ToastKind::Info, "hi", "");
    state.settings.qol.toast_notifications = false;
    assert!(!layout_toast_stack(&state, 1280, 720, &mut out));
    assert!(out.commands.is_empty());
}

#[test]
fn toast_stack_draws_top_right_on_menu() {
    let mut state = UiState::default();
    state.settings.qol.toast_notifications = true;
    state.push_toast(ToastKind::Success, "Connected", "lobby.example.com");
    // Age the toast past the fade-in so its alpha is 1.
    state.toasts.tick(500);
    let mut out = UiDrawList::new();
    assert!(layout_toast_stack(&state, 1280, 720, &mut out));
    assert!(!out.commands.is_empty());
    // Every emitted rect stays inside the physical viewport and in
    // the right half (right-anchored stack).
    for cmd in &out.commands {
        if let Some(r) = rect_of(cmd) {
            assert!(r.x >= 1280 / 2, "toast leaked left: {r:?}");
            assert!(r.right() <= 1280, "toast overflow: {r:?}");
            assert!(r.bottom() <= 720, "toast overflow: {r:?}");
        }
    }
}

#[test]
fn magic_status_does_not_reserve_vanilla_toast_space() {
    let mut state = UiState::default();
    state.screen = Screen::InGameHud;
    // Toasts are opt-in, so the test arms the feature it exercises.
    state.settings.qol.toast_notifications = true;
    state.push_toast(ToastKind::Info, "tip", "");
    state.toasts.tick(500);
    let mut baseline = UiDrawList::new();
    assert!(layout_toast_stack(&state, 1280, 720, &mut baseline));

    state
        .hud
        .magic
        .custom_statuses
        .push(crate::magic_hud::StatusBadgeState {
            label: "Ward".to_owned(),
            remaining_ticks: 100,
            ..Default::default()
        });
    let mut out = UiDrawList::new();
    assert!(layout_toast_stack(&state, 1280, 720, &mut out));
    assert_eq!(out, baseline);
}

#[test]
fn qol_tab_exposes_new_toggle_hit_regions() {
    let mut ui = UiState::default();
    ui.navigate(Screen::Settings(SettingsTab::Qol));
    // QoL is a Megu page: it renders on the tabbed extras screen.
    ui.settings_layout = SettingsLayoutMode::MeguTabbed;
    let (_draw, regions) = layout_screen(&ui, 1280, 720);
    for id in [
        WidgetId::QolAutoReconnect,
        WidgetId::QolChatScrollLock,
        WidgetId::QolToasts,
    ] {
        assert!(
            regions.iter().any(|r| r.id == id),
            "missing hit region for {id:?}"
        );
    }
    // The mod-overlapping helpers stay out of Settings entirely —
    // the community mods in Mods > Recommended do them better.
    for id in [
        WidgetId::QolAutoReplenish,
        WidgetId::QolQuickStack,
        WidgetId::QolFoodPreview,
        WidgetId::QolShulkerPeek,
    ] {
        assert!(
            !regions.iter().any(|r| r.id == id),
            "mod-overlapping toggle {id:?} still rendered"
        );
    }
}

#[test]
fn qol_tab_footer_points_at_mods_recommended() {
    let mut ui = UiState::default();
    // Pin the scale the full QoL column was designed for; at auto
    // scale 1280x720 resolves to 3 and the footer scrolls off.
    ui.ui_scale = 2;
    ui.navigate(Screen::Settings(SettingsTab::Qol));
    // QoL is a Megu page: it renders on the tabbed extras screen.
    ui.settings_layout = SettingsLayoutMode::MeguTabbed;
    let (draw, _regions) = layout_screen(&ui, 1280, 720);
    let texts: Vec<&str> = draw
        .commands
        .iter()
        .filter_map(|c| match c {
            UiCommand::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        texts.iter().any(|t| t.contains("Mods > Recommended")),
        "missing Mods > Recommended footer hint in {texts:?}"
    );
    ui.settings.language = crate::state::LanguageSetting::Japanese;
    let (draw, _regions) = layout_screen(&ui, 1280, 720);
    let texts: Vec<&str> = draw
        .commands
        .iter()
        .filter_map(|c| match c {
            UiCommand::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let hint = "追加のHUDやインベントリModは Mods > Recommended へ";
    assert!(
        texts.iter().any(|t| t.contains(hint)),
        "missing JA footer hint in {texts:?}"
    );
    for c in hint.chars() {
        assert!(crate::draw::glyph_is_covered(c), "uncovered glyph {c:?}");
    }
}

#[test]
fn qol_tab_shows_recipe_overlay_not_keybind_preview() {
    // Regression: the obsolete Controls/keybind preview painted over
    // the QoL footer. Keybinds live on the dedicated Controls tab
    // now — QoL must render the Recipe Overlay toggle instead.
    let mut ui = UiState::default();
    ui.keybinds = KeyBindings {
        entries: vec![
            KeybindEntry::new("Jump", "Space", false),
            KeybindEntry::new("Boost", "Space", false),
        ],
    };
    ui.navigate(Screen::Settings(SettingsTab::Qol));
    // QoL is a Megu page: it renders on the tabbed extras screen.
    ui.settings_layout = SettingsLayoutMode::MeguTabbed;
    for (w, h) in [(1280u32, 720u32), (640u32, 360u32)] {
        // Pin the pre-vanilla auto scale (h/270): the QoL column
        // scrolls under the canonical formula at these sizes.
        ui.ui_scale = ((h / 270).clamp(1, 4)) as u8;
        let (draw, regions) = layout_screen(&ui, w, h);
        assert!(
            regions.iter().any(|r| r.id == WidgetId::QolRecipeOverlay),
            "Recipe Overlay toggle missing at {w}x{h}"
        );
        let texts: Vec<&str> = draw
            .commands
            .iter()
            .filter_map(|c| match c {
                UiCommand::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        for needle in ["[!]", "conflict", "重複", "Forward:", "前進:"] {
            assert!(
                !texts.iter().any(|t| t.contains(needle)),
                "obsolete keybind preview text {needle:?} still rendered \
                 on QoL at {w}x{h}: {texts:?}"
            );
        }
    }
}

#[test]
fn hud_scroll_lock_shows_unread_badge() {
    let mut state = UiState::default();
    state.settings.qol.chat_scroll_lock = true;
    state.screen = Screen::InGameHud;
    for i in 0..12 {
        state.hud.chat_lines.push(format!("line{i}"));
    }
    state.chat_scroll.scroll_by(4);
    for _ in 0..3 {
        state.chat_scroll.on_new_message();
    }
    let (draw, _) = layout_screen(&state, 1280, 720);
    assert!(draw.commands.iter().any(|c| matches!(
        c,
        UiCommand::Text { text, color, .. }
            if text.contains("+") && *color == pal::WARNING
    )));
}

// -------------------------------------------------------------------
// Player-facing guards: settings tab ownership, anti-dev-jargon copy,
// Japanese completeness, and zero-tofu glyph coverage. These pin the
// regressions where video controls leaked onto the Controls tab,
// English labels fell through in Japanese, and internal jargon shipped.
// -------------------------------------------------------------------

/// Every vanilla 1.21.1 sub-screen is a clean two-column page: a title
/// header, the vanilla rows, no tab strip and no Megu-only rows.
#[test]
fn vanilla_sub_screens_drop_the_tab_strip_and_megu_rows() {
    for lang in [UiLang::En, UiLang::Ja] {
        for (w, h) in [(800u32, 480u32), (1280u32, 720u32)] {
            for (tab, megu_only) in [
                (SettingsTab::Video, WidgetId::VideoFpsField),
                (SettingsTab::Audio, WidgetId::AudioSpatial3d),
                (SettingsTab::Controls, WidgetId::SettingsUndo),
                (SettingsTab::Language, WidgetId::LanguageChoice),
            ] {
                let mut ui = menu_state(lang, Screen::Settings(tab));
                ui.settings_layout = SettingsLayoutMode::VanillaSubScreen;
                let tag = format!("{lang:?} {w}x{h} {tab:?}");
                let (_, regions) = layout_screen(&ui, w, h);
                assert!(
                    regions.iter().any(|r| r.id == WidgetId::SettingsDone),
                    "{tag}: missing footer Done"
                );
                assert!(
                    !regions.iter().any(|r| matches!(
                        r.id,
                        WidgetId::TabVideo
                            | WidgetId::TabAudio
                            | WidgetId::TabShaders
                            | WidgetId::TabQol
                            | WidgetId::TabFairPlay
                            | WidgetId::TabLanguage
                            | WidgetId::TabControls
                    )),
                    "{tag}: tab strip leaked into a vanilla sub-screen"
                );
                assert!(
                    !regions.iter().any(|r| r.id == megu_only),
                    "{tag}: Megu-only {megu_only:?} cluttered the sub-screen"
                );
                for r in &regions {
                    assert!(
                        r.rect.x >= 0
                            && r.rect.y >= 0
                            && r.rect.right() <= w as i32
                            && r.rect.bottom() <= h as i32,
                        "{tag}: region outside the viewport: {r:?}"
                    );
                }
            }
        }
    }
}

/// `ChatSession::suggestion_rows()` drives the vanilla
/// `SuggestionsList` popup: a dark translucent row stack above the
/// input bar with the Tab-selected entry highlighted yellow.
#[test]
fn chat_session_suggestions_popup_renders_selected_row() {
    let mut ui = UiState::new();
    ui.navigate(Screen::InGameHud);
    ui.hud.chat_input.open = true;
    ui.hud.chat_input.text = "/gam".to_string();
    let extras = vec!["/gamma".to_string(), "/gamemode".to_string()];
    ui.chat_session.set_text("/gam".to_string());
    ui.chat_session.refresh_suggestions(&[], &extras);
    // Common prefix equals the token, so Tab cycles to the first
    // candidate and marks it selected.
    ui.chat_session.tab(true, &[], &extras);
    let (start, end) = ui.chat_session.suggestion_rows();
    assert!(end > start, "expected visible suggestion rows");
    assert!(ui.chat_session.selected_suggestion().is_some());
    let (draw, _) = layout_screen(&ui, 800, 480);
    let texts: Vec<&str> = draw
        .commands
        .iter()
        .filter_map(|c| match c {
            UiCommand::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        texts.iter().any(|t| t.contains("/gamma")),
        "suggestion popup missing /gamma in {texts:?}"
    );
    // The selected row's yellow highlight is the popup's signature
    // fill — the legacy grey selection tint must not appear.
    let yellow = UiColor::rgba(255, 255, 85, 48);
    assert!(
        draw.commands.iter().any(|c| matches!(
            c,
            UiCommand::FillRect { color, .. } if *color == yellow
        )),
        "selected suggestion row is not highlighted"
    );
    // No session candidates -> the legacy completions path stays
    // available for hosts that still feed `hud.chat_input`.
    let mut bare = UiState::new();
    bare.navigate(Screen::InGameHud);
    bare.hud.chat_input.open = true;
    bare.hud.chat_input.text = "/x".to_string();
    bare.hud.chat_input.completions = vec!["/xyz".to_string()];
    let (draw2, _) = layout_screen(&bare, 800, 480);
    assert!(draw2.commands.iter().any(|c| matches!(
        c,
        UiCommand::Text { text, .. } if text.contains("/xyz")
    )));
}

/// Trust badges ride `HudStackGeom::chat_rows` only while the
/// `ChatSession` log mirrors `hud.chat_lines`; a mismatched mirror
/// must not paint wrong badges.
#[test]
fn chat_trust_badge_bars_track_the_session_log() {
    let mut ui = UiState::new();
    ui.navigate(Screen::InGameHud);
    ui.hud.chat_lines = vec!["<Steve> hi".to_string(), "raw line".to_string()];
    ui.chat_session
        .push_chat_line("<Steve> hi", ChatTrustBadge::Secure);
    ui.chat_session
        .push_chat_line("raw line", ChatTrustBadge::NotSecure);
    // 640x360 pins GUI scale 1 so the 2px badge bars land on the same
    // physical pixels the matcher checks (`rect.x == 2`, `w == 2`).
    let (draw, _) = layout_screen(&ui, 640, 360);
    // Secure -> accent bar, NotSecure -> dim bar: two distinct 2px
    // fills at the chat stack's left edge.
    let bar_colors: Vec<UiColor> = draw
        .commands
        .iter()
        .filter_map(|c| match c {
            UiCommand::FillRect { rect, color, .. }
                if rect.w == 2 && rect.x == 2 =>
            {
                Some(*color)
            }
            _ => None,
        })
        .collect();
    assert!(
        bar_colors.contains(&pal::ACCENT) && bar_colors.contains(&pal::TEXT_DIM),
        "trust badge bars missing: {bar_colors:?}"
    );
    // Misaligned mirror: a chat_lines entry with no session entry
    // drops every badge rather than guessing.
    ui.hud.chat_lines.push("extra".to_string());
    let (draw2, _) = layout_screen(&ui, 640, 360);
    assert!(!draw2.commands.iter().any(|c| matches!(
        c,
        UiCommand::FillRect { rect, color, .. }
            if rect.w == 2 && rect.x == 2 && *color == pal::ACCENT
    )));
}

/// `write_hud_str`'s budget is a **cell** budget: every caller derives it
/// from a pixel width as `px / 8`, and a full-width glyph spends two
/// cells. Counting characters instead handed CJK lines twice the budget
/// they were allotted, so the clipped text could paint wider than the
/// panel it was sized for.
#[test]
fn hud_cell_budget_counts_full_width_glyphs_as_two_cells() {
    let mut out = String::new();
    // 8 cells = four ideographs, i.e. 48 px of pen inside the 64 px the
    // caller reserved.
    write_hud_str("あいうえおかきくけこ", 8, &mut out);
    assert_eq!(out, "あいうえ");
    assert!(
        text_width(&out, 1) <= 8 * 8,
        "full-width pen {} overruns the 8-cell budget",
        text_width(&out, 1)
    );
    // Half-width text is one cell per character, unchanged.
    write_hud_str("abcdefghij", 4, &mut out);
    assert_eq!(out, "abcd");
    // A full-width glyph that only half-fits is dropped whole.
    write_hud_str("abあ", 3, &mut out);
    assert_eq!(out, "ab");
    // Control characters flatten to a space instead of wrapping the HUD.
    write_hud_str("a\nb", 3, &mut out);
    assert_eq!(out, "a b");
}

/// Vanilla `PlayerTabOverlay`: every row is an 8x8 face, a 1 px gap, then
/// the display name — the name starts nine pixels right of the face.
#[test]
fn tab_list_paints_eight_pixel_heads_before_each_name() {
    let mut ui = UiState::new();
    ui.navigate(Screen::InGameHud);
    ui.hud.show_player_list = true;
    ui.hud.players = vec![("Steve".to_string(), 40)];
    ui.hud.player_colors = vec![Some([255, 85, 85])];
    // 640x360 pins GUI scale 1 so logical and physical pixels coincide.
    let (draw, _) = layout_screen(&ui, 640, 360);
    let (head, (name_x, name_y)) = tab_head_and_name(&draw, "Steve");
    assert_eq!((head.w, head.h), (8u32, 8u32), "the face is eight pixels square");
    assert_eq!(name_x, head.x + TAB_HEAD_COLUMN, "name follows the gap");
    assert_eq!(
        name_y + 1,
        head.y,
        "the face sits one pixel below the name's glyph top",
    );
    // Team colour still reaches the name.
    assert!(draw.commands.iter().any(|cmd| matches!(
        cmd,
        UiCommand::Text { text, color, .. } if text == "Steve" && *color == UiColor::rgb(255, 85, 85)
    )));
}

/// Vanilla fills each column to `MAX_ROWS_PER_COLUMN` (20) and lets the
/// last column run short, so the 21st player starts the second column.
#[test]
fn tab_list_wraps_its_second_column_after_twenty_rows() {
    let mut ui = UiState::new();
    ui.navigate(Screen::InGameHud);
    ui.hud.show_player_list = true;
    ui.hud.players = (0..25).map(|i| (format!("P{i:02}"), 20u16)).collect();
    let (draw, _) = layout_screen(&ui, 640, 360);
    let (head0, (x0, y0)) = tab_head_and_name(&draw, "P00");
    let (head19, (x19, y19)) = tab_head_and_name(&draw, "P19");
    let (head20, (x20, y20)) = tab_head_and_name(&draw, "P20");
    assert_eq!(x0, x19, "the first twenty players share one column");
    assert!(x20 > x19, "the 21st player starts the second column");
    assert_eq!(y20, y0, "the second column starts on the first row");
    assert_eq!(
        y19 - y0,
        19 * TAB_LINE_H,
        "twenty rows at the tab row pitch",
    );
    assert_eq!(head0.x, head20.x - (x20 - x0), "heads follow their names");
    assert_eq!(head19.x, x19 - TAB_HEAD_COLUMN);
    assert_eq!(head20.x, x20 - TAB_HEAD_COLUMN);

    // Latency icons stay inside their own column: no bar reaches the next
    // column's head.
    let bars: Vec<UiRect> = draw
        .commands
        .iter()
        .filter_map(|cmd| match cmd {
            UiCommand::FillRect { rect, .. } if rect.w == 3 => Some(*rect),
            _ => None,
        })
        .collect();
    assert!(!bars.is_empty(), "latency bars missing");
    for bar in &bars {
        assert!(
            bar.x >= head0.x,
            "latency bar {} starts left of its column",
            bar.x
        );
        if bar.x < head20.x {
            assert!(
                bar.right() <= head20.x,
                "latency bar {} spills into the second column",
                bar.x
            );
        }
    }
}

// -------------------------------------------------------------------
// Chat component spans: hit testing, styles, hover tooltip
// -------------------------------------------------------------------

/// Vanilla `Screen.handleComponentClicked`: the run under the pointer
/// resolves to the painted line and span, and the row background right of
/// the text resolves nothing.
#[test]
fn chat_span_hit_test_resolves_the_painted_run() {
    let mut ui = UiState::new();
    ui.navigate(Screen::InGameHud);
    ui.hud.chat_input.open = true;
    ui.hud.chat_lines = vec!["Join now".to_string()];
    let mut line = ChatLine::default();
    line.push(crate::hud_widgets::ChatSpan::plain("Join "));
    line.push(crate::hud_widgets::ChatSpan {
        click: Some(crate::hud_widgets::ChatClickEvent::RunCommand("/spawn".into())),
        ..crate::hud_widgets::ChatSpan::plain("now")
    });
    ui.hud.chat_input.screen_lines = vec![line];

    let (w, h) = (640, 360);
    let stack = crate::layout::hud_core::HudStackGeom::new(
        &ui,
        w,
        h,
        HotbarLayout::new(w, h),
        true,
        "",
    );
    let y = stack.chat_rows[0].y;
    assert!(y + stack.chat_pitch <= stack.vtop_l, "chat row must sit above the vitals band");
    assert_eq!(
        chat_span_at(&ui, w, h, CHAT_TEXT_X, y),
        Some(ChatSpanHit {
            line_index: 0,
            span_index: 0
        }),
    );
    let join_w = text_width("Join ", 1) as i32;
    assert_eq!(
        chat_span_at(&ui, w, h, CHAT_TEXT_X + join_w, y),
        Some(ChatSpanHit {
            line_index: 0,
            span_index: 1
        }),
        "pen crosses into span 1 after the proportional advance of \"Join \"",
    );
    // Right of the painted text and left of the inset: nothing to click.
    assert_eq!(chat_span_at(&ui, w, h, CHAT_TEXT_X + 400, y), None);
    assert_eq!(chat_span_at(&ui, w, h, 1, y), None);
    // Closed chat screen: the scrollback is not interactive.
    ui.hud.chat_input.open = false;
    assert_eq!(chat_span_at(&ui, w, h, CHAT_TEXT_X, y), None);
    // A styled log that fell out of step with `chat_lines` styles nothing,
    // so it is not clickable either.
    ui.hud.chat_input.open = true;
    ui.hud.chat_lines.push("extra".to_string());
    assert_eq!(chat_span_at(&ui, w, h, CHAT_TEXT_X, y), None);
}

/// The chat painter prints each run in its own style, draws the underline,
/// and paints the vanilla tooltip plate for a hovered run.
#[test]
fn chat_spans_paint_their_style_and_hover_tooltip() {
    let mut ui = UiState::new();
    ui.navigate(Screen::InGameHud);
    ui.hud.chat_input.open = true;
    ui.hud.chat_lines = vec!["Red".to_string()];
    let mut line = ChatLine::default();
    line.push(crate::hud_widgets::ChatSpan {
        color: Some([255, 85, 85]),
        underlined: true,
        hover: Some(crate::hud_widgets::ChatHoverEvent::ShowItem {
            id: "minecraft:diamond".into(),
            count: 2,
        }),
        ..crate::hud_widgets::ChatSpan::plain("Red")
    });
    ui.hud.chat_input.screen_lines = vec![line];

    let (w, h) = (640, 360);
    let stack = crate::layout::hud_core::HudStackGeom::new(
        &ui,
        w,
        h,
        HotbarLayout::new(w, h),
        true,
        "",
    );
    let row_y = stack.chat_rows[0].y;
    ui.hud.chat_input.pointer = Some([CHAT_TEXT_X + 2, row_y]);
    let (draw, _) = layout_screen(&ui, w as u32, h as u32);

    assert!(
        draw.commands.iter().any(|cmd| matches!(
            cmd,
            UiCommand::Text { text, color, .. }
                if text == "Red" && *color == UiColor::rgb(255, 85, 85)
        )),
        "the span's own colour must reach the painter",
    );
    let red_w = text_width("Red", 1);
    assert!(
        draw.commands.iter().any(|cmd| matches!(
            cmd,
            UiCommand::FillRect { rect, .. }
                if rect.x == CHAT_TEXT_X && rect.y == row_y + 8 && rect.w == red_w && rect.h == 1u32
        )),
        "the underlined decoration paints an underline of the run width ({red_w})",
    );

    // Tooltip plate: dark plate, vanilla purple border, both rows.
    let (tw, th) = crate::hud_widgets::chat_tooltip_size(&[
        "minecraft:diamond".to_string(),
        "x2".to_string(),
    ]);
    let (tw, th) = (tw as u32, th as u32);
    assert!(
        draw.commands.iter().any(|cmd| matches!(
            cmd,
            UiCommand::FillRect { rect, color }
                if rect.w == tw && rect.h == th && *color == pal::TOOLTIP_BG
        )),
        "hover tooltip plate missing",
    );
    assert!(
        draw.commands.iter().any(|cmd| matches!(
            cmd,
            UiCommand::BorderRect { rect, color, .. }
                if rect.w == tw && *color == UiColor::rgb(80, 0, 255)
        )),
        "hover tooltip border missing",
    );
    for needle in ["minecraft:diamond", "x2"] {
        assert!(
            draw.commands.iter().any(|cmd| matches!(
                cmd,
                UiCommand::Text { text, .. } if text == needle
            )),
            "tooltip row {needle:?} missing",
        );
    }

    // Pointer off the run: no tooltip at all.
    ui.hud.chat_input.pointer = Some([w - 4, row_y]);
    let (draw, _) = layout_screen(&ui, w as u32, h as u32);
    assert!(!draw.commands.iter().any(|cmd| matches!(
        cmd,
        UiCommand::FillRect { rect, color } if rect.w == tw && *color == pal::TOOLTIP_BG
    )));
}
