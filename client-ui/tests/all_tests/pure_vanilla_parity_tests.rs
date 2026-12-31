// SPDX-License-Identifier: LGPL-3.0-or-later
//! Golden tests for the pure-vanilla UI parity pass: one canonical GUI
//! scale formula, the Create-World "Allow Commands" toggle's per-mode
//! vanilla defaults, container click parity (Shift+RMB quick-move and
//! double-click gather precedence), and the `gui_bridge` input helpers.

use megu_client_ui::container_screen::{menu_schema, ContainerScreenState, UiItemStack};
use megu_client_ui::gui_bridge::{GuiBridgeScreenEvent, GuiBridgeSlotAction};
use megu_client_ui::state::{
    HudNametag, LiveStatusEffect, Screen, SingleplayerGameMode, UiAction, UiInputEvent, UiState,
    VisualStylePreset, WidgetId,
};
use megu_core::ui_contract::compute_gui_scale;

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

fn state(menu_id: u32) -> ContainerScreenState {
    ContainerScreenState::new(menu_schema(menu_id).unwrap(), 1, 0, "test menu")
}

fn stack(item_id: u32, count: u8) -> UiItemStack {
    UiItemStack::new(item_id, count).with_name(format!("Item {item_id}"))
}

#[test]
fn gui_scale_uses_the_one_canonical_formula() {
    let mut ui = UiState::new();
    for &(w, h) in &[
        (640u32, 360u32),
        (854, 480),
        (1280, 720),
        (1920, 1080),
        (3840, 2160),
    ] {
        ui.render(w, h);
        assert_eq!(ui.effective_scale(h), compute_gui_scale(w, h, 0), "{w}x{h}");
    }
    // Canonical spot checks: vanilla resolves scale 3 at 720p and 1 at
    // 640x360 — the old height/270 formula answered 2 at 720p.
    ui.render(1280, 720);
    assert_eq!(ui.effective_scale(720), 3);
    ui.render(640, 360);
    assert_eq!(ui.effective_scale(360), 1);
    // A fixed request still yields to the canonical 320x240 minimum.
    ui.ui_scale = 4;
    ui.render(640, 360);
    assert_eq!(ui.effective_scale(360), compute_gui_scale(640, 360, 4));
    ui.ui_scale = 0;
}

#[test]
fn create_world_allow_commands_follows_vanilla_mode_defaults() {
    let mut ui = UiState::new();
    let (w, h) = (1280u32, 720u32);
    // Pin the scale the full create form fits without scrolling.
    ui.ui_scale = 2;
    ui.navigate(Screen::CreateWorld);

    // Survival default: cheats OFF.
    assert_eq!(ui.singleplayer.game_mode, SingleplayerGameMode::Survival);
    assert!(!ui.singleplayer.allow_commands);
    assert!(!ui.create_world_payload().allow_commands);

    // Cycle Survival -> Creative: the toggle re-syncs to the mode's
    // vanilla default (ON).
    click(&mut ui, WidgetId::SingleplayerGameMode, w, h);
    assert_eq!(ui.singleplayer.game_mode, SingleplayerGameMode::Creative);
    assert!(ui.singleplayer.allow_commands);
    assert!(ui.create_world_payload().allow_commands);

    // Cycle Creative -> Hardcore: locked OFF, and the layout withholds
    // the toggle's hit region entirely.
    click(&mut ui, WidgetId::SingleplayerGameMode, w, h);
    assert_eq!(ui.singleplayer.game_mode, SingleplayerGameMode::Hardcore);
    assert!(!ui.singleplayer.allow_commands);
    assert!(!ui.create_world_payload().allow_commands);
    ui.render(w, h);
    assert!(
        !ui.hit_regions
            .iter()
            .any(|r| r.id == WidgetId::SingleplayerAllowCommands),
        "Hardcore must not expose an Allow Commands hit region"
    );

    // Back on Survival the user can opt in; the explicit toggle marks
    // `allow_commands_overridden` so later mode cycling never re-syncs.
    click(&mut ui, WidgetId::SingleplayerGameMode, w, h);
    assert_eq!(ui.singleplayer.game_mode, SingleplayerGameMode::Survival);
    click(&mut ui, WidgetId::SingleplayerAllowCommands, w, h);
    assert!(ui.singleplayer.allow_commands);
    assert!(ui.singleplayer.allow_commands_overridden);
    assert!(ui.create_world_payload().allow_commands);

    // Creative -> Hardcore -> Survival -> Creative leaves the user's
    // choice alone: Hardcore still forces it off, but returning to
    // Creative keeps the overridden value instead of restoring ON.
    click(&mut ui, WidgetId::SingleplayerGameMode, w, h);
    assert!(ui.singleplayer.allow_commands);
    click(&mut ui, WidgetId::SingleplayerGameMode, w, h);
    assert_eq!(ui.singleplayer.game_mode, SingleplayerGameMode::Hardcore);
    assert!(!ui.singleplayer.allow_commands);
    click(&mut ui, WidgetId::SingleplayerGameMode, w, h);
    assert_eq!(ui.singleplayer.game_mode, SingleplayerGameMode::Survival);
    assert!(!ui.singleplayer.allow_commands);
    click(&mut ui, WidgetId::SingleplayerGameMode, w, h);
    assert_eq!(ui.singleplayer.game_mode, SingleplayerGameMode::Creative);
    assert!(
        !ui.singleplayer.allow_commands,
        "an overridden Allow Commands must not re-sync to Creative's ON"
    );
    assert!(!ui.create_world_payload().allow_commands);
}

#[test]
fn shift_right_click_quick_moves_like_vanilla() {
    let mut screen = state(0);
    screen.set_slot(0, stack(3, 10));
    let before = screen.total_count();
    // Vanilla maps BOTH Shift+LMB and Shift+RMB to mode 1 (QUICK_MOVE);
    // the button id is still reported for the wire payload.
    let action = screen
        .click_with_shift(0, 1, true)
        .expect("shift+right-click quick move");
    assert_eq!(action.mode, 1);
    assert_eq!(action.button, 1);
    assert!(screen.slot(0).unwrap().is_empty());
    assert_eq!(screen.slot(9).unwrap().count, 10);
    assert_eq!(before, screen.total_count());
}

#[test]
fn second_left_click_gathers_matching_stacks_to_cursor() {
    let mut screen = state(0);
    let held = stack(3, 60)
        .with_lore(["shared lore"])
        .with_enchantment("unbreaking", 3);
    screen.set_cursor(Some(held.clone()));
    screen.set_slot(0, held.clone());
    screen.set_slot(1, stack(3, 5).with_lore(["other lore"]).with_enchantment("unbreaking", 3));
    screen.set_slot(2, stack(7, 12));

    // First press merges four items into the full slot; the second —
    // inside vanilla's 300 ms window on the same slot+button — must
    // resolve to PICKUP_ALL (mode 6), not the nonempty-cursor drag arm.
    let first = screen.click_mode(0, 0, 0).expect("first click");
    assert_eq!(first.mode, 0);
    let gathered = screen.click_mode(0, 0, 0).expect("double-click gather");
    assert_eq!(gathered.mode, 6);

    let cursor = screen.cursor.as_ref().expect("cursor still holds items");
    assert_eq!(cursor.count, 64);
    // Component-bearing metadata survives the predicted moves verbatim.
    assert_eq!(cursor.display_name, "Item 3");
    assert_eq!(cursor.lore, vec!["shared lore".to_string()]);
    assert_eq!(cursor.enchantments.len(), 1);
    assert_eq!(screen.slot(0).unwrap().count, 56);
    assert_eq!(screen.slot(0).unwrap().display_name, "Item 3");
    // Non-matching stacks are never touched.
    assert_eq!(screen.slot(1).unwrap().count, 5);
    assert_eq!(screen.slot(2).unwrap().item_id, 7);
}

#[test]
fn gui_bridge_screen_event_helpers_build_vanilla_events() {
    assert_eq!(
        GuiBridgeScreenEvent::left_click(10, 20),
        GuiBridgeScreenEvent::MouseClick {
            x: 10,
            y: 20,
            button: 0
        }
    );
    assert_eq!(
        GuiBridgeScreenEvent::right_click(10, 20),
        GuiBridgeScreenEvent::MouseClick {
            x: 10,
            y: 20,
            button: 1
        }
    );
    assert_eq!(
        GuiBridgeScreenEvent::mouse_scroll(10, 20, -3),
        GuiBridgeScreenEvent::MouseScroll {
            x: 10,
            y: 20,
            delta: -3
        }
    );
    assert_eq!(
        GuiBridgeScreenEvent::key(65),
        GuiBridgeScreenEvent::KeyPress {
            key: 65,
            shift: false,
            ctrl: false,
            alt: false
        }
    );
    assert_eq!(
        GuiBridgeScreenEvent::left_click(7, 9).position(),
        Some((7, 9))
    );
    assert_eq!(GuiBridgeScreenEvent::key(65).position(), None);
}

#[test]
fn gui_bridge_slot_action_helpers_resolve_vanilla_wire_pairs() {
    // Shift held over either mouse button quick-moves; released it is a
    // plain pickup/place with the real button.
    assert_eq!(
        GuiBridgeSlotAction::from_slot_click(5, 0, false),
        GuiBridgeSlotAction::ClickSlot {
            slot: 5,
            button: 0
        }
    );
    assert_eq!(
        GuiBridgeSlotAction::from_slot_click(5, 1, false),
        GuiBridgeSlotAction::ClickSlot {
            slot: 5,
            button: 1
        }
    );
    for button in [0u8, 1, 2] {
        assert_eq!(
            GuiBridgeSlotAction::from_slot_click(5, button, true),
            GuiBridgeSlotAction::QuickMove { slot: 5 },
            "shift + button {button} must quick-move"
        );
    }
    assert_eq!(GuiBridgeSlotAction::left_click(9).click_wire(), (0, 0));
    assert_eq!(GuiBridgeSlotAction::right_click(9).click_wire(), (1, 0));
    assert_eq!(
        GuiBridgeSlotAction::QuickMove { slot: 9 }.click_wire(),
        (0, 1)
    );
    assert_eq!(
        GuiBridgeSlotAction::SwapHotbar {
            slot: 9,
            hotbar: 4
        }
        .click_wire(),
        (4, 2)
    );
    assert_eq!(GuiBridgeSlotAction::right_click(9).slot(), 9);
    assert_eq!(GuiBridgeSlotAction::QuickMove { slot: 9 }.slot(), 9);
}

// ---------------------------------------------------------------------------
// Wave 6B: golden Vanilla 1.21.1 geometry (JAR-PARITY-14)
// ---------------------------------------------------------------------------
//
// Every number below is asserted against
// [`megu_client_ui::vanilla_metrics`], the single geometry authority the
// HUD, menu and screen builders share. A regression in any of them means
// a screen drifted away from the shipped 1.21.1 layout.

use megu_client_ui::creative_screen::CreativeInventoryState;
use megu_client_ui::death_screen::{
    DeathEnableDelay, DeathScreenState, DEATH_ENABLE_DELAY_TICKS,
};
use megu_client_ui::draw::{
    GuiSpriteAtlas, GuiSpriteEntry, UiColor, UiCommand, UiDrawList, UiRect, palette, text_height,
};
use megu_client_ui::vanilla_metrics as vm;

/// The vanilla default ship size at GUI scale 1: 640×360 logical pixels.
const LW: u32 = 640;
const LH: u32 = 360;

fn hud_state() -> UiState {
    let mut ui = UiState::new();
    ui.ui_scale = 1;
    ui.screen = Screen::InGameHud;
    ui.hud.health = 20.0;
    ui.hud.max_health = 20.0;
    ui.hud.hunger = 20;
    ui.hud.air = 120;
    ui.hud.absorption = 0.0;
    ui
}

fn fills_of(list: &UiDrawList, w: u32, h: u32) -> Vec<UiRect> {
    list.commands
        .iter()
        .filter_map(|cmd| match cmd {
            UiCommand::FillRect { rect, .. } if rect.w == w && rect.h == h => Some(*rect),
            _ => None,
        })
        .collect()
}

/// Fill and progress-bar rectangles of one size — the procedural bars use
/// `ProgressBar` while the flat sprites/backings use `FillRect`.
fn bars_of(list: &UiDrawList, w: u32, h: u32) -> Vec<UiRect> {
    list.commands
        .iter()
        .filter_map(|cmd| match cmd {
            UiCommand::FillRect { rect, .. } | UiCommand::ProgressBar { rect, .. }
                if rect.w == w && rect.h == h =>
            {
                Some(*rect)
            }
            _ => None,
        })
        .collect()
}

fn texts_at(list: &UiDrawList, y: i32) -> Vec<(String, i32, UiColor, u32)> {
    list.commands
        .iter()
        .filter_map(|cmd| match cmd {
            UiCommand::Text {
                x,
                y: ty,
                scale,
                color,
                text,
                ..
            } if *ty == y => Some((text.clone(), *x, *color, *scale)),
            _ => None,
        })
        .collect()
}

#[test]
fn vanilla_metrics_pin_the_1211_constants() {
    assert_eq!(vm::HOTBAR_WIDTH, 182);
    assert_eq!(vm::HOTBAR_HEIGHT, 22);
    assert_eq!(vm::HOTBAR_SLOT_PITCH, 20);
    assert_eq!(vm::HOTBAR_Y_OFFSET, 22);
    assert_eq!(vm::HOTBAR_SELECT_W, 24);
    assert_eq!(vm::HOTBAR_SELECT_H, 23);
    assert_eq!(vm::OFFHAND_W, 29);
    assert_eq!(vm::OFFHAND_H, 24);
    assert_eq!(vm::VITALS_HALF_SPAN, 91);
    assert_eq!(vm::VITALS_BOTTOM_ROW_Y_OFFSET, 39);
    assert_eq!(vm::VITALS_UPPER_ROW_Y_OFFSET, 49);
    assert_eq!(vm::XP_BAR_WIDTH, 182);
    assert_eq!(vm::XP_BAR_HEIGHT, 5);
    assert_eq!(vm::XP_BAR_Y_OFFSET, 29);
    assert_eq!(vm::BOSS_BAR_WIDTH, 182);
    assert_eq!(vm::BOSS_BAR_HEIGHT, 5);
    assert_eq!(vm::BOSS_BAR_START_Y, 12);
    assert_eq!(vm::BOSS_BAR_PITCH, 19);
    assert_eq!(vm::TITLE_ROW_STEP, 24);
    assert_eq!(vm::BUTTON_H, 20);
    assert_eq!(vm::PAUSE_ALIGN_Y, 0.25);
    assert_eq!(vm::PAUSE_TITLE_Y, 40);
    assert_eq!(vm::PAUSE_GRID_PADDING_TOP, 50);
    assert_eq!(vm::DEATH_TITLE_Y, 60);
    assert_eq!(vm::DEATH_CAUSE_Y, 85);
    assert_eq!(vm::DEATH_SCORE_Y, 100);
    assert_eq!(vm::DEATH_BTN_W, 200);
    assert_eq!(vm::CREATIVE_IMAGE_W, 195);
    assert_eq!(vm::CREATIVE_IMAGE_H, 136);
    assert_eq!(vm::CREATIVE_GRID_X, 9);
    assert_eq!(vm::CREATIVE_GRID_Y, 18);
    assert_eq!(vm::CREATIVE_HOTBAR_X, 9);
    assert_eq!(vm::CREATIVE_HOTBAR_Y, 112);
    assert_eq!(vm::FONT_LINE_HEIGHT, 9);
    assert_eq!(DEATH_ENABLE_DELAY_TICKS, 20);
    // `h / 4 + 48` / `h / 4 + 72` / `h / 4 + 96`.
    assert_eq!(vm::title_top(LH as i32), 138);
    assert_eq!(vm::death_btn1_y(LH as i32), 162);
    assert_eq!(vm::death_btn2_y(LH as i32), 186);
}

#[test]
fn hud_hotbar_is_182_by_22_at_the_vanilla_pitch() {
    let mut ui = hud_state();
    for (i, slot) in ui.hud.hotbar.iter_mut().enumerate() {
        *slot = Some(format!("S{i}"));
    }
    ui.hud.offhand = Some("Shield".into());
    let list = ui.render(LW, LH);

    // Nine 20×20 cells on the `h - 22` row, starting at `w/2 - 91`.
    let mut cells: Vec<i32> = fills_of(&list, 20, 20)
        .into_iter()
        .filter(|r| r.y == 338)
        .map(|r| r.x)
        .collect();
    cells.sort_unstable();
    assert_eq!(cells.len(), 9, "expected nine vanilla hotbar cells");
    assert_eq!(cells[0], 229, "strip must start at w/2 - 91");
    for pair in cells.windows(2) {
        assert_eq!(pair[1] - pair[0], 20, "vanilla 20px cell pitch");
    }
    // Nine 20px cells span 180 of the 182px strip, which therefore ends
    // exactly at `w/2 + 91`.
    assert_eq!(cells[8] + 20, 409);
    assert_eq!(229 + vm::HOTBAR_WIDTH, 411);

    // Offhand frame: 29 wide, flush with the strip, on the `h - 23` row.
    let offhand = fills_of(&list, 29, 23);
    assert_eq!(
        offhand,
        vec![UiRect::new(200, 337, 29, 23)],
        "offhand frame must sit at w/2 - 120 with its clipped 23px height"
    );
    assert_eq!(vm::offhand_left_x(LW as i32), 200);

    // The selection highlight is the 24×23 frame one pixel of overhang
    // around its cell; the procedural path marks the selected cell border.
    assert_eq!(vm::hotbar_select_x(LW as i32, 0), 228);
    assert_eq!(vm::hotbar_select_y(LH as i32), 337);
    assert_eq!((vm::HOTBAR_SELECT_W, vm::HOTBAR_SELECT_H), (24, 23));
}

#[test]
fn hud_vitals_straddle_the_vanilla_half_span() {
    let mut ui = hud_state();
    // Armor 20 is what makes the armor row exist at all: vanilla's
    // `Gui.renderArmor` returns immediately at `armorValue <= 0`.
    ui.hud.armor = 20;
    let list = ui.render(LW, LH);

    // Hearts on the `h - 39` row, left-anchored at `w/2 - 91`.
    let hearts = fills_of(&list, 8, 8);
    assert!(
        hearts.contains(&UiRect::new(229, 321, 8, 8)),
        "first heart cell must be at (w/2 - 91, h - 39): {hearts:?}"
    );
    // Hunger on the same row, 9×9 sprite right-anchored at `w/2 + 91` (`FillRect` 8×8 ends at `w/2 + 90`).
    assert!(
        hearts
            .iter()
            .any(|r| r.y == 321 && r.x + r.w as i32 == 410),
        "hunger must end at w/2 + 90 (9x9 sprite at w/2 + 91): {hearts:?}"
    );
    // Armor and air share the row one line above.
    assert!(
        hearts.iter().any(|r| r.y == 311 && r.x == 229),
        "armor must be at (w/2 - 91, h - 49): {hearts:?}"
    );
    assert!(
        hearts
            .iter()
            .any(|r| r.y == 311 && r.x + r.w as i32 == 410),
        "air must end at w/2 + 90 (9x9 sprite at w/2 + 91) on the h - 49 row: {hearts:?}"
    );
}

#[test]
fn zero_armor_draws_no_armor_row_and_reserves_no_band() {
    // Vanilla `Gui.renderArmor`: `int i = player.getArmorValue();` then
    // `if (i <= 0) return;` — the ten empty plates do not exist, so neither
    // the painter nor the occupancy mirror may keep the row.
    let mut ui = hud_state();
    ui.hud.armor = 0;
    // Hide the air row too, so the whole `h - 49` band must stay empty.
    ui.hud.air = 300;
    let list = ui.render(LW, LH);
    let upper = fills_of(&list, 8, 8)
        .into_iter()
        .filter(|r| r.y == 311)
        .collect::<Vec<_>>();
    assert!(
        upper.is_empty(),
        "zero armor must not paint the empty plate row: {upper:?}"
    );

    let mut rects = Vec::new();
    megu_client_ui::layout::hud_occupied_rects_into(&ui, LW, LH, &mut rects);
    let left_column = 229;
    assert!(
        rects
            .iter()
            .filter(|r| r.x == left_column)
            .all(|r| r.y >= 321),
        "the left vitals column must not reserve the armor band: {rects:?}"
    );

    // With armor the row comes back, one line above the hearts.
    let mut armored = hud_state();
    armored.hud.armor = 20;
    armored.hud.air = 300;
    let list = armored.render(LW, LH);
    assert!(
        fills_of(&list, 8, 8)
            .iter()
            .any(|r| r.y == 311 && r.x == left_column),
        "armor 20 must paint the armor row at (w/2 - 91, h - 49)"
    );
}

#[test]
fn hud_pass_paints_the_182_by_5_xp_bar_and_green_level() {
    let mut ui = hud_state();
    ui.hud.xp_progress = 0.5;
    ui.hud.xp_level = 42;
    let list = ui.render(LW, LH);

    // Bar frame: 182×5 at (w/2 - 91, h - 29).
    assert!(
        fills_of(&list, 182, 5)
            .iter()
            .any(|r| *r == UiRect::new(229, 331, 182, 5)),
        "experience bar frame missing at (w/2 - 91, h - 29)"
    );
    // Fill crops against the 183-pixel source span: 0.5 * 183 = 91.
    let fill = fills_of(&list, 91, 5);
    assert_eq!(
        fill,
        vec![UiRect::new(229, 331, 91, 5)],
        "XP fill must be (progress * 183) px inside the 182 px frame"
    );
    assert_eq!(vm::xp_bar_fill(0.5), 91);
    // Vanilla `Gui.renderExperienceLevel`: `y = h - 31 - 4`, i.e. four pixels
    // below the hearts row, and the green number is the fifth of five flat
    // passes (four `0xFF000000` outline passes at `(x±1, y)` / `(x, y±1)`).
    let level_y = LH as i32 - 35;
    assert_eq!(level_y, 325);
    let green = UiColor::rgb(0x80, 0xff, 0x20);
    let level = texts_at(&list, level_y);
    let number = level
        .iter()
        .find(|(text, _, color, _)| text == "42" && *color == green)
        .unwrap_or_else(|| panic!("green level text missing at h - 35: {level:?}"));
    assert_eq!(number.2, green, "the level number is the green pass");
    assert_eq!(number.1 + text_width_px("42", number.3) / 2, 320);
    let level_x = number.1;
    let outline: Vec<(i32, i32, UiColor, bool)> = list
        .commands
        .iter()
        .filter_map(|cmd| match cmd {
            UiCommand::Text {
                x,
                y,
                color,
                text,
                shadow,
                ..
            } if text == "42" => Some((*x, *y, *color, *shadow)),
            _ => None,
        })
        .collect();
    assert_eq!(
        outline.len(),
        5,
        "four outline passes plus the number: {outline:?}"
    );
    let black = UiColor::rgb(0, 0, 0);
    for offset in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        let at = (level_x + offset.0, level_y + offset.1, black, false);
        assert!(
            outline.contains(&at),
            "missing vanilla outline pass {at:?}: {outline:?}"
        );
    }
    assert!(
        outline.iter().all(|(_, _, _, shadow)| !shadow),
        "the level number never uses the font drop shadow: {outline:?}"
    );
    // Nothing may remain on the hearts row (the old `h - 39` pin).
    assert!(
        !texts_at(&list, 321).iter().any(|(text, ..)| text == "42"),
        "the level number must not sit on the hearts row"
    );

    // Creative and spectator carry no experience: the bar and its level
    // number disappear entirely.
    for mode in [1, 3] {
        let mut gated = hud_state();
        gated.hud.game_mode = mode;
        gated.hud.xp_progress = 0.5;
        gated.hud.xp_level = 42;
        let gated_list = gated.render(LW, LH);
        assert!(
            !fills_of(&gated_list, 182, 5)
                .iter()
                .any(|r| r.y == 331),
            "game mode {mode} must not draw the experience bar"
        );
        assert!(
            texts_at(&gated_list, 321).is_empty(),
            "game mode {mode} must not draw the experience level"
        );
    }
}

fn text_width_px(text: &str, scale: u32) -> i32 {
    megu_client_ui::draw::text_width(text, scale) as i32
}

#[test]
fn hud_bossbars_start_at_12_on_a_19px_pitch_without_a_cap() {
    let mut ui = hud_state();
    ui.hud.bossbars = (0..5)
        .map(|i| (format!("Boss {i}"), 0.5))
        .collect();
    let list = ui.render(LW, LH);

    let bars = bars_of(&list, 182, 5);
    for index in 0..5 {
        let y = 12 + index * 19;
        assert!(
            bars.iter().any(|r| r.y == y && r.x == 229),
            "bossbar {index} must be 182×5 at (w/2 - 91, {y}): {bars:?}"
        );
    }
    // Five bars all fit above `h / 3 = 120`, so the old three-bar cap is
    // gone; a bar whose top edge reaches the cutoff is dropped instead.
    assert_eq!(vm::visible_boss_bars(5, LH as i32), 5);
    assert_eq!(vm::boss_bar_y(4), 88);
    assert_eq!(vm::visible_boss_bars(9, LH as i32), 6);
    assert_eq!(vm::boss_bar_y(6), 126);
}

#[test]
fn title_column_is_anchored_at_h_quarter_plus_48() {
    let mut ui = UiState::new();
    ui.ui_scale = 1;
    ui.screen = Screen::Title;
    let list = ui.render(LW, LH);

    let singleplayer = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::TitleSingleplayer)
        .expect("title button")
        .rect;
    assert_eq!(singleplayer, UiRect::new(220, 138, 200, 20));
    // The version footer hugs the bottom-left corner in white.
    let footer = list
        .commands
        .iter()
        .find_map(|cmd| match cmd {
            UiCommand::Text { x, y, color, text, .. } if text == "Megu 1.21.1" => {
                Some((*x, *y, *color))
            }
            _ => None,
        })
        .expect("version footer");
    assert_eq!(footer, (2, 350, palette::TEXT));
}

#[test]
fn pause_grid_uses_the_vanilla_quarter_vertical_alignment() {
    let mut ui = UiState::new();
    ui.ui_scale = 1;
    ui.screen = Screen::Pause;
    let list = ui.render(LW, LH);

    // Vanilla `PauseScreen` (`fny`) places the shadowed white `"Game Menu"`
    // title at y = 40 and gives row 0 `paddingTop(50)` over the 4 contiguous
    // rows (buttons_h = 4*20 + 3*4 = 92, total = 50 + 92 = 142):
    // floor((360 - 142) * 0.25) = 54, so row 0 lands at 54 + 50 = 104.
    assert!(
        texts_at(&list, 40)
            .iter()
            .any(|(text, ..)| text == "Game Menu"),
        "pause screen missing Vanilla Game Menu title at y=40"
    );
    let back = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::PauseBackToGame)
        .expect("pause back")
        .rect;
    // Vanilla 1.21.1 `PauseScreen` 5-row GridLayout at LH=360:
    // total = 50 + (5*20 + 4*4) = 166; y0 = floor((360 - 166) * 0.25) = 48; first_btn_y = 98.
    assert_eq!(back.y, 98);
    assert_eq!(back, UiRect::new(218, 98, 204, 20));
    let options = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::PauseSettings)
        .expect("pause options")
        .rect;
    assert_eq!(options.y, 98 + 3 * 24);
    let quit = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::PauseSaveQuit)
        .expect("pause quit")
        .rect;
    assert_eq!(quit.y, 98 + 4 * 24, "Vanilla 5-row PauseScreen bottom row");
}

#[test]
fn death_screen_matches_the_vanilla_rows_and_locks_for_20_ticks() {
    let mut ui = UiState::new();
    ui.ui_scale = 1;
    ui.navigate(Screen::InGameHud);
    ui.show_death(DeathScreenState {
        cause_message: Some("Tester was slain by Creeper".into()),
        score: 340,
        hardcore: false,
        respawn_cooldown_ticks: 0,
    });
    let list = ui.render(LW, LH);

    // Title at y = 60 (`pose.scale(2)` × 30, 2× white), cause at 85, score at 100.
    let title = texts_at(&list, 60);
    let title = title
        .iter()
        .find(|(text, ..)| text == "You died!")
        .unwrap_or_else(|| panic!("death title missing: {title:?}"));
    assert_eq!(title.2, palette::TEXT);
    assert_eq!(title.3, 2);
    assert!(texts_at(&list, 85)
        .iter()
        .any(|(text, ..)| text == "Tester was slain by Creeper"));
    assert!(texts_at(&list, 100)
        .iter()
        .any(|(text, ..)| text == "Score: 340"));

    // Anti-misclick lock: no respawn button until 20 ticks have passed,
    // while the Title Screen escape is always live.
    assert!(!ui.death_buttons_enabled());
    assert!(
        !ui.hit_regions.iter().any(|r| r.id == WidgetId::DeathRespawn),
        "respawn must stay locked for the first 20 ticks"
    );
    let title_screen = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::DeathTitleScreen)
        .expect("title screen button")
        .rect;
    assert_eq!(title_screen, UiRect::new(220, 186, 200, 20));

    for _ in 0..DEATH_ENABLE_DELAY_TICKS {
        ui.tick_death();
    }
    ui.render(LW, LH);
    let respawn = ui
        .hit_regions
        .iter()
        .find(|r| r.id == WidgetId::DeathRespawn)
        .expect("respawn button after the delay")
        .rect;
    assert_eq!(respawn, UiRect::new(220, 162, 200, 20));

    // The delay is a local countdown in ticks, independent of the
    // server-provided respawn cooldown.
    let mut delay = DeathEnableDelay::new();
    assert_eq!(delay.remaining(), 20);
    delay.tick();
    assert_eq!(delay.remaining(), 19);
    assert_eq!(delay.ticks(), 1);
    assert!(!delay.enabled());
}

#[test]
fn death_screen_hardcore_offers_spectate_world_in_the_primary_slot() {
    let mut ui = UiState::new();
    ui.ui_scale = 1;
    ui.show_death(DeathScreenState {
        hardcore: true,
        ..DeathScreenState::default()
    });
    let list = ui.render(LW, LH);
    assert!(
        list.commands.iter().any(|cmd| matches!(
            cmd,
            UiCommand::Text { text, y, .. } if text == "Spectate World" && *y == 162 + 6
        )),
        "hardcore primary button must read Spectate World"
    );
    assert!(
        texts_at(&list, 60)
            .iter()
            .any(|(text, ..)| text == "Game over!"),
        "hardcore title must be Game over!"
    );
    // No spectate implementation exists, so the slot stays disabled and
    // registers no hit region.
    assert!(
        !ui.hit_regions
            .iter()
            .any(|r| r.id == WidgetId::DeathRespawn),
        "a disabled Spectate World slot must not be clickable"
    );
    for _ in 0..DEATH_ENABLE_DELAY_TICKS {
        ui.tick_death();
    }
    ui.render(LW, LH);
    assert!(
        !ui.hit_regions
            .iter()
            .any(|r| r.id == WidgetId::DeathRespawn),
        "hardcore never offers a respawn"
    );
}

#[test]
fn creative_panel_is_195_by_136_with_the_vanilla_grid_and_hotbar() {
    let creative = CreativeInventoryState::default();
    let panel = creative.panel_rect(LW, LH);
    assert_eq!(panel, UiRect::new(222, 112, 195, 136));
    // Item grid at (9, 18), 18 px cells.
    assert_eq!(
        creative.catalog_slot_rect(0, LW, LH),
        Some(UiRect::new(231, 130, 18, 18))
    );
    assert_eq!(
        creative.catalog_slot_rect(44, LW, LH),
        Some(UiRect::new(375, 202, 18, 18))
    );
    // Player hotbar row at (9, 112).
    assert_eq!(
        creative.hotbar_slot_rect(0, LW, LH),
        Some(UiRect::new(231, 224, 18, 18))
    );
    assert_eq!(
        creative.hotbar_slot_rect(8, LW, LH),
        Some(UiRect::new(375, 224, 18, 18))
    );
    // The destroy well sits right of the hotbar row, inside the panel.
    let trash = creative.trash_slot_rect(LW, LH);
    assert_eq!(trash, UiRect::new(395, 224, 18, 18));
    assert!(!trash.intersects(UiRect::new(375, 224, 18, 18)));
    assert!(trash.right() <= panel.right());
    // Top strip overlaps 4 px into the panel (`panel.y - 28`), bottom hangs below (`panel.y + 132`).
    for tab in megu_client_ui::creative_screen::CreativeTab::ALL {
        let drawn = creative.tab_rect(tab, LW, LH).expect("tab rect");
        let hit = creative.tab_hit_rect(tab, LW, LH).expect("tab hit rect");
        assert_eq!((drawn.w, drawn.h), (26, 32), "vanilla tab sprites are 26×32");
        assert_eq!((hit.w, hit.h), (21, 27), "vanilla tab click box");
        if tab.row() == megu_client_ui::creative_screen::CreativeTabRow::Top {
            assert_eq!(drawn.y, panel.y - 28, "top strip hangs above the panel");
            assert!(hit.y + hit.h as i32 <= panel.y, "top-tab clicks stay above the panel");
        } else {
            assert_eq!(drawn.y, panel.y + 136 - 4, "bottom strip hangs on the lower edge");
        }
    }
    let search = creative.search_box_rect(LW, LH);
    assert!(search.y >= panel.y && search.bottom() <= panel.y + 18);
    assert!(search.x >= panel.x && search.right() <= panel.right());
}

#[test]
fn font_line_advance_is_nine_pixels_for_stacked_lines() {
    // Vanilla `Font.lineHeight` is 9 px: every line — including the first —
    // advances a full line height, so an n-line block measures 9n, not
    // 8 + 9(n-1). The 8 px figure is the glyph ink height, not the advance.
    assert_eq!(text_height("A", 1), 9, "single line is one line tall");
    assert_eq!(text_height("A\nB", 1), 2 * 9);
    assert_eq!(text_height("A\nB\nC", 1), 3 * 9);
    assert_eq!(text_height("A\nB", 2), 2 * 9 * 2);
    assert_eq!(text_height("", 1), 9);
}

// ---------------------------------------------------------------------------
// GUI-TXT-1: vanilla's font drop shadow
// ---------------------------------------------------------------------------
//
// `Font.drawInternal` renders the whole string twice when `dropShadow`:
// once through the shadow pose (`x + off, y + off`) and then the glyphs, and
// `StringRenderOutput` scales the shadow pass by `dimFactor = 0.25`. The
// dimming truncates each channel (`(rgb & 0xFC) >> 2`), so `#FFFFFF` lands on
// `#3F3F3F`. Both facts are pinned here against the tessellated quads, which
// is the last pure-`std` point before the GPU.

/// Top-left position and colour of every quad in `mesh`, in emission order.
fn quads_of(mesh: &megu_client_ui::draw::UiMesh) -> Vec<([f32; 2], [f32; 4])> {
    assert_eq!(mesh.vertices.len() % 4, 0, "quads are four vertices each");
    mesh.vertices
        .chunks(4)
        .map(|quad| (quad[0].position, quad[0].color))
        .collect()
}

#[test]
fn text_shadow_is_a_quarter_bright_second_pass_at_plus_one() {
    let mut list = UiDrawList::new();
    list.text_shadowed(4, 6, 1, UiColor::rgb(0xff, 0xff, 0xff), "A");
    let mesh = megu_client_ui::draw::tessellate_draw_list(64, 32, &list);
    let quads = quads_of(&mesh);
    assert_eq!(quads.len(), 2, "one shadow quad and one glyph quad");
    // The shadow pass comes first so the glyphs paint over it.
    assert_eq!(quads[0].0, [5.0, 7.0], "shadow sits at +1,+1");
    assert_eq!(
        quads[0].1,
        UiColor::rgb(0x3f, 0x3f, 0x3f).as_f32(),
        "#FFFFFF dims to #3F3F3F, not a rounded 25 %"
    );
    assert_eq!(quads[1].0, [4.0, 6.0], "the glyph stays on the pen");
    assert_eq!(quads[1].1, UiColor::rgb(0xff, 0xff, 0xff).as_f32());
    // Same atlas tile: the shadow is the same glyph, only dimmed.
    assert_eq!(mesh.vertices[0].uv, mesh.vertices[4].uv);
}

#[test]
fn text_shadow_offset_scales_with_the_glyph_cell() {
    // Vanilla applies the +1 inside the font's pose, so a 2× scaled run
    // shadows 2 px away in the same way a 1× run shadows 1 px.
    let mut list = UiDrawList::new();
    list.text_shadowed(0, 0, 2, UiColor::rgb(0xff, 0xff, 0xff), "A");
    let quads = quads_of(&megu_client_ui::draw::tessellate_draw_list(64, 32, &list));
    assert_eq!(quads[0].0, [2.0, 2.0]);
    assert_eq!(quads[1].0, [0.0, 0.0]);
}

#[test]
fn text_without_shadow_stays_a_single_pass() {
    let mut list = UiDrawList::new();
    list.text(4, 6, 1, UiColor::rgb(0xff, 0xff, 0xff), "A");
    let mesh = megu_client_ui::draw::tessellate_draw_list(64, 32, &list);
    assert_eq!(quads_of(&mesh).len(), 1);
}

#[test]
fn software_rasterizer_paints_the_shadow_under_the_glyphs() {
    // The rasterizer is `client-app`'s fallback path, so it has to dim the
    // same way the tessellator does rather than painting flat text.
    let mut flat = UiDrawList::new();
    flat.text(8, 8, 1, UiColor::rgb(0xff, 0xff, 0xff), "H");
    let mut shadowed = UiDrawList::new();
    shadowed.text_shadowed(8, 8, 1, UiColor::rgb(0xff, 0xff, 0xff), "H");
    let (w, h) = (64u32, 32u32);
    let flat_px = megu_client_ui::draw::rasterize_draw_list(w, h, &flat);
    let shadow_px = megu_client_ui::draw::rasterize_draw_list(w, h, &shadowed);

    let dim = [0x3f, 0x3f, 0x3f, 0xff];
    let mut dimmed = 0usize;
    for y in 0..h as usize {
        for x in 0..w as usize {
            let i = (y * w as usize + x) * 4;
            if shadow_px[i..i + 4] != dim {
                continue;
            }
            dimmed += 1;
            // Every shadow texel sits one pixel right and down of ink.
            let src = ((y - 1) * w as usize + (x - 1)) * 4;
            assert!(
                flat_px[src + 3] > 0,
                "dim texel at ({x},{y}) has no glyph ink at +1,+1"
            );
        }
    }
    assert!(dimmed > 0, "the shadow pass never reached the framebuffer");
}

#[test]
fn hud_and_button_labels_carry_the_vanilla_shadow() {
    // End-to-end wiring: vanilla's `drawString` defaults to `shadow = true`,
    // so a title masthead and a button caption are shadowed text commands.
    let mut ui = UiState::new();
    ui.ui_scale = 1;
    ui.screen = Screen::Title;
    let list = ui.render(LW, LH);
    for label in ["MINECRAFT", "Singleplayer"] {
        let shadow = list
            .commands
            .iter()
            .find_map(|cmd| match cmd {
                UiCommand::Text { text, shadow, .. } if text == label => Some(*shadow),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no text command for {label:?}"));
        assert!(shadow, "{label:?} is flat; vanilla draws it shadowed");
    }
}

#[test]
fn xp_level_keeps_its_own_outline_rather_than_the_font_shadow() {
    // GUI-XP-1: vanilla paints the level number with `shadow = false` and a
    // four-way opaque outline at `h - 35`, so the HUD funnel must stay out of
    // its way.
    let mut ui = hud_state();
    ui.hud.xp_level = 7;
    let list = ui.render(LW, LH);
    let levels: Vec<bool> = list
        .commands
        .iter()
        .filter_map(|cmd| match cmd {
            UiCommand::Text { text, shadow, .. } if text == "7" => Some(*shadow),
            _ => None,
        })
        .collect();
    assert_eq!(levels.len(), 5, "four outline passes plus the green number");
    assert!(levels.iter().all(|shadow| !shadow));
}

// ---------------------------------------------------------------------------
// Vanilla 1.21.1 HUD sprite identity (UI-B)
// ---------------------------------------------------------------------------
//
// The procedural fallback cannot tell `hud/heart/poisoned_hardcore_full` from
// `hud/heart/hardcore_full`, so these regressions install a fake GUI atlas
// whose UV payload encodes the key's index and decode it back off the emitted
// quad. Every expectation below is read from `fhy`'s bytecode (see the lane
// report for the `javap` offsets).

/// Atlas with `keys` bound in order; `uv_min[0]` carries the index so the
/// emitted quad identifies exactly which key the painter asked for.
fn atlas_with(keys: &[&str], width: u32, height: u32) -> GuiSpriteAtlas {
    let mut atlas = GuiSpriteAtlas::default();
    for (index, key) in keys.iter().enumerate() {
        let u = index as f32;
        atlas.insert_named_sprite(
            *key,
            GuiSpriteEntry {
                uv_min: [u, 0.0],
                uv_max: [u + 0.5, 1.0],
                width,
                height,
                nine_slice_border: [0, 0, 0, 0],
            },
        );
    }
    atlas
}

fn render_with_atlas(ui: &mut UiState, atlas: &GuiSpriteAtlas, w: u32, h: u32) -> UiDrawList {
    let mut list = UiDrawList::new();
    ui.render_into_with_gui_atlas(w, h, &mut list, Some(atlas));
    list
}

/// `(key, rect)` for every GUI-atlas quad the layout emitted, in draw order.
fn sprite_quads(list: &UiDrawList, keys: &[&'static str]) -> Vec<(&'static str, UiRect)> {
    list.commands
        .iter()
        .filter_map(|cmd| match cmd {
            UiCommand::ItemIcon { rect, item_id } => {
                let rest = item_id.strip_prefix("@gui_uv:")?;
                let first = rest.split(':').next()?;
                let index = f32::from_bits(u32::from_str_radix(first, 16).ok()?) as usize;
                keys.get(index).map(|key| (*key, *rect))
            }
            _ => None,
        })
        .collect()
}

fn count_key(quads: &[(&'static str, UiRect)], key: &str) -> usize {
    quads.iter().filter(|(k, _)| *k == key).count()
}

fn status_effect(name: &str) -> LiveStatusEffect {
    LiveStatusEffect {
        effect_id: 0,
        name: name.to_string(),
        display_name: name.to_owned(),
        ambient: false,
        amplifier: 0,
        duration_ticks: 400,
        beneficial: false,
    }
}

#[test]
fn poisoned_hardcore_resolves_the_poisoned_hardcore_sprites() {
    // Vanilla `Gui$HeartType`: hardcore is a draw-time boolean combined with
    // the damage family, so a poisoned hardcore player sees
    // `hud/heart/poisoned_hardcore_full` over `hud/heart/container_hardcore`.
    let keys: Vec<&'static str> = megu_client_ui::hud_sprite_catalog::HEART_SPRITE_KEYS.to_vec();
    let atlas = atlas_with(&keys, 9, 9);
    let mut ui = hud_state();
    ui.hud.hardcore = true;
    ui.hud.status_effects.push(status_effect("Poison"));
    let list = render_with_atlas(&mut ui, &atlas, LW, LH);
    let quads = sprite_quads(&list, &keys);

    assert_eq!(count_key(&quads, "hud/heart/poisoned_hardcore_full"), 10);
    assert_eq!(count_key(&quads, "hud/heart/container_hardcore"), 10);
    assert_eq!(
        count_key(&quads, "hud/heart/hardcore_full"),
        0,
        "hardcore must not mask the poison family"
    );
    assert_eq!(count_key(&quads, "hud/heart/poisoned_full"), 0);
    assert_eq!(count_key(&quads, "hud/heart/container"), 0);

    // Without hardcore the same effect keeps the plain container.
    let mut ui = hud_state();
    ui.hud.status_effects.push(status_effect("Poison"));
    let list = render_with_atlas(&mut ui, &atlas, LW, LH);
    let quads = sprite_quads(&list, &keys);
    assert_eq!(count_key(&quads, "hud/heart/poisoned_full"), 10);
    assert_eq!(count_key(&quads, "hud/heart/container"), 10);
}

#[test]
fn air_bubbles_follow_the_vanilla_supply_ratio() {
    // `Gui.renderPlayerHealth` fills `ceil((air - 2) * 10 / max)` bubbles and
    // bursts `ceil(air * 10 / max) - filled` — not fixed 30-unit buckets.
    const KEYS: &[&str] = &["hud/air", "hud/air_bursting"];
    let atlas = atlas_with(KEYS, 9, 9);

    // 280/300: ceil(2780/300) = 10 full and ceil(2800/300) = 10 total.
    let mut ui = hud_state();
    ui.hud.air = 280;
    let list = render_with_atlas(&mut ui, &atlas, LW, LH);
    let quads = sprite_quads(&list, KEYS);
    assert_eq!(
        quads.len(),
        10,
        "a 30-unit bucket would spend the tenth bubble here: {quads:?}"
    );
    assert_eq!(count_key(&quads, "hud/air"), 10);
    assert_eq!(count_key(&quads, "hud/air_bursting"), 0);

    // 272/300: ceil(2700/300) = 9 full, ceil(2720/300) = 10 total.
    let mut ui = hud_state();
    ui.hud.air = 272;
    let list = render_with_atlas(&mut ui, &atlas, LW, LH);
    let quads = sprite_quads(&list, KEYS);
    assert_eq!(count_key(&quads, "hud/air"), 9);
    assert_eq!(count_key(&quads, "hud/air_bursting"), 1);
    // The bubbles stay on one right-anchored row at an 8 px pitch.
    let mut xs: Vec<i32> = quads.iter().map(|(_, rect)| rect.x).collect();
    xs.sort_unstable();
    for pair in xs.windows(2) {
        assert_eq!(pair[1] - pair[0], 8, "vanilla 8 px bubble pitch");
    }

    // A full supply hides the row entirely.
    let mut ui = hud_state();
    ui.hud.air = 300;
    let list = render_with_atlas(&mut ui, &atlas, LW, LH);
    assert!(sprite_quads(&list, KEYS).is_empty());
}

#[test]
fn hunger_effect_swaps_the_food_trio() {
    // `Gui.renderFood` picks `hud/food_{empty,half,full}_hunger` while
    // `player.hasEffect(MobEffects.HUNGER)`.
    const KEYS: &[&str] = &[
        "hud/food_empty",
        "hud/food_full",
        "hud/food_half",
        "hud/food_empty_hunger",
        "hud/food_full_hunger",
        "hud/food_half_hunger",
    ];
    let atlas = atlas_with(KEYS, 9, 9);

    let mut ui = hud_state();
    ui.hud.hunger = 7;
    let list = render_with_atlas(&mut ui, &atlas, LW, LH);
    let plain = sprite_quads(&list, KEYS);
    assert_eq!(count_key(&plain, "hud/food_full"), 3);
    assert_eq!(count_key(&plain, "hud/food_half"), 1);
    assert_eq!(count_key(&plain, "hud/food_empty"), 10);

    let mut ui = hud_state();
    ui.hud.hunger = 7;
    ui.hud.status_effects.push(status_effect("Hunger"));
    let list = render_with_atlas(&mut ui, &atlas, LW, LH);
    let hunger = sprite_quads(&list, KEYS);
    assert_eq!(count_key(&hunger, "hud/food_full_hunger"), 3);
    assert_eq!(count_key(&hunger, "hud/food_half_hunger"), 1);
    assert_eq!(
        count_key(&hunger, "hud/food_empty_hunger"),
        10,
        "the hunger trio replaces all ten slots"
    );
    assert_eq!(
        count_key(&hunger, "hud/food_empty"),
        0,
        "no plain food sprite may leak into the hunger row"
    );
}

#[test]
fn crosshair_attack_indicator_uses_the_vanilla_plate_and_crop() {
    // `Gui.renderCrosshair`: 16×4 background at `(w/2 - 8, h/2 - 7 + 16)` with
    // the progress sprite cropped to `(int)(strength * 17)` px. The old
    // invented 90×4 bordered bar is gone.
    const KEYS: &[&str] = &[
        "hud/crosshair",
        "hud/crosshair_attack_indicator_background",
        "hud/crosshair_attack_indicator_progress",
    ];
    let atlas = atlas_with(KEYS, 16, 4);
    let mut ui = hud_state();
    ui.hud.attack_cooldown = 0.5;
    let list = render_with_atlas(&mut ui, &atlas, LW, LH);
    let quads = sprite_quads(&list, KEYS);

    let x = LW as i32 / 2 - 8;
    let y = LH as i32 / 2 - 7 + 16;
    assert!(
        quads.contains(&(
            "hud/crosshair_attack_indicator_background",
            UiRect::new(x, y, 16, 4)
        )),
        "vanilla 16×4 indicator plate missing: {quads:?}"
    );
    assert!(
        quads.contains(&(
            "hud/crosshair_attack_indicator_progress",
            UiRect::new(x, y, 8, 4)
        )),
        "progress must be cropped to (int)(0.5 * 17) = 8 px: {quads:?}"
    );
    assert!(
        quads.contains(&(
            "hud/crosshair",
            UiRect::new((LW as i32 - 15) / 2, (LH as i32 - 15) / 2, 15, 15)
        )),
        "the 15×15 crosshair sprite missing: {quads:?}"
    );

    // A full attack draws no indicator at all.
    let mut ui = hud_state();
    ui.hud.attack_cooldown = 1.0;
    let list = render_with_atlas(&mut ui, &atlas, LW, LH);
    let quads = sprite_quads(&list, KEYS);
    assert_eq!(quads.len(), 1, "only the crosshair stays: {quads:?}");
}

#[test]
fn vanilla_preset_keeps_invented_hud_readouts_off() {
    let mut ui = hud_state();
    ui.hud.selected_slot = 0;
    ui.hud.hotbar[0] = Some("Compass".into());
    ui.hud.spawn_compass_bearing_deg = Some(123.0);
    ui.hud.entity_nametags.push(HudNametag {
        anchor: [0.5, 0.4],
        text: "Zombie".into(),
        color: None,
    });
    assert!(
        ui.settings.visual.preset == VisualStylePreset::Vanilla,
        "the default visual preset is Vanilla"
    );
    let list = ui.render(LW, LH);
    let texts: Vec<&str> = list
        .commands
        .iter()
        .filter_map(|cmd| match cmd {
            UiCommand::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        !texts.iter().any(|text| text.starts_with("Spawn ")),
        "the compass bearing readout is not vanilla HUD chrome: {texts:?}"
    );
    assert!(
        !texts.iter().any(|text| text.contains("Zombie")),
        "the projected 2D nametag overlay is not vanilla HUD chrome: {texts:?}"
    );

    // The same snapshot with an opted-in preset draws both, which proves the
    // preset gate — not missing data — suppressed them.
    ui.settings.visual.preset = VisualStylePreset::MeguNatural;
    let list = ui.render(LW, LH);
    let texts: Vec<&str> = list
        .commands
        .iter()
        .filter_map(|cmd| match cmd {
            UiCommand::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        texts.iter().any(|text| text.starts_with("Spawn ")),
        "opted-in preset keeps the compass readout: {texts:?}"
    );
    assert!(
        texts.iter().any(|text| text.contains("Zombie")),
        "opted-in preset keeps the 2D nametags: {texts:?}"
    );
}

#[test]
fn actionbar_sits_at_the_vanilla_h_68() {
    // `Gui.renderOverlayMessage`: `int k = this.screenHeight - 68;`.
    let mut ui = hud_state();
    ui.hud.actionbar = "Saved".into();
    let list = ui.render(LW, LH);
    let y = LH as i32 - 68;
    assert!(
        texts_at(&list, y).iter().any(|(text, ..)| text == "Saved"),
        "actionbar must sit at h - 68: {:?}",
        texts_at(&list, y)
    );
    assert!(
        !texts_at(&list, LH as i32 - 66)
            .iter()
            .any(|(text, ..)| text == "Saved"),
        "the old h - 66 slot must stay empty"
    );
}

#[test]
fn narrow_vanilla_metrics_never_push_builtin_glyphs_into_next_char() {
    use megu_client_ui::draw::{
        clear_text_metrics, install_text_metrics, rasterize_draw_list, TextMetrics, UiColor,
        UiDrawList,
    };
    // Mojang `ascii.png` puts `'i'` and `'.'` at col 0 with advance 2, while
    // built-in `FONT_8X8` puts them at col 2. Painting `"i."` under Vanilla
    // metrics without an external sheet must keep `'i'` inside x=0..2 and `'.'`
    // inside x=2..4 instead of shifting both +2 px onto the following glyph.
    install_text_metrics(TextMetrics::vanilla().with_advance('i', 2).with_advance('.', 2));
    let mut list = UiDrawList::new();
    list.text(0, 0, 1, UiColor::rgb(255, 255, 255), "i.");
    let rgba = rasterize_draw_list(8, 8, &list);
    clear_text_metrics();

    let col_lit = |x: usize| (0..8usize).any(|y| rgba[(y * 8 + x) * 4 + 3] > 0);
    assert!(col_lit(0), "'i' must ink inside its own 0..2 advance box");
    assert!(col_lit(2), "'.' must ink inside its own 2..4 advance box");
    assert!(!col_lit(4), "neither narrow glyph may overflow into x >= 4");
}
