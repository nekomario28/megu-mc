// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla `EffectRenderingInventoryScreen` — the active-effect column the
//! window-0 inventory paints beside its panel.
//!
//! The vanilla 1.21.1 bytecode (`fpl`, `EffectRenderingInventoryScreen`) is the
//! contract:
//!
//! * `render` runs `super.render(...)` and then `renderEffects`, docking the
//!   column at `leftPos + imageWidth + 2`; while `width - effectX < 32` it
//!   returns immediately (there is **no** left-side fallback in 1.21.1).
//! * `wide = width - effectX >= 120`; `renderBackgrounds` blits one
//!   `container/inventory/effect_background_large` (120×32) per instance, or
//!   the 32×32 `container/inventory/effect_background_small`.
//! * `renderIcons` blits the 18×18 `mob_effect/*` icon at `(+6, +7)` of a wide
//!   plate and `(+7, +7)` of a narrow one.
//! * `renderLabels` (wide only) draws `getEffectName` at `(+28, +6)` in
//!   `16777215` and `MobEffectUtil.formatDuration` at `(+28, +16)` in
//!   `8355711`.
//! * The row step is 33 px, or `132 / (count - 1)` above five instances, and
//!   the instances come from `Ordering.natural().sortedCopy`.
//!
//! These tests render the real `PLAYER_INVENTORY_SCHEMA` — the same value the
//! window hands `ContainerScreenState` for the `E`-key screen — through the
//! production `render_with_atlas` path.

use megu_client_gpu::window::PLAYER_INVENTORY_SCHEMA;
use megu_ui::container_screen::{ContainerScreenState, MenuScreenKind};
use megu_ui::draw::{
    gui_sprite_ids, palette, GuiSpriteAtlas, GuiSpriteEntry, UiColor, UiCommand, UiDrawList, UiRect,
};
use megu_ui::state::LiveStatusEffect;

const VIEW: (u32, u32) = (854, 480);
/// Distinct, non-default `u_min` per synthetic atlas entry so a decoded quad
/// identifies exactly one logical sprite.
const PLATE_WIDE: usize = 0;
const PLATE_SMALL: usize = 1;
const ICON: usize = 2;

fn entry(index: usize) -> GuiSpriteEntry {
    let u = 0.25 * (index as f32 + 1.0);
    GuiSpriteEntry {
        uv_min: [u, 0.125],
        uv_max: [u + 0.125, 0.25],
        width: 120,
        height: 32,
        nine_slice_border: [0; 4],
    }
}

fn uv_of(index: usize) -> [f32; 2] {
    entry(index).uv_min
}

fn atlas() -> GuiSpriteAtlas {
    let mut atlas = GuiSpriteAtlas::default();
    atlas.insert_named_sprite(gui_sprite_ids::EFFECT_BACKGROUND_LARGE, entry(PLATE_WIDE));
    atlas.insert_named_sprite(gui_sprite_ids::EFFECT_BACKGROUND_SMALL, entry(PLATE_SMALL));
    atlas.insert_named_sprite("mob_effect/speed", entry(ICON));
    atlas
}

fn screen(effects: &[LiveStatusEffect], tick_rate: f32) -> ContainerScreenState {
    let mut screen = ContainerScreenState::new(&PLAYER_INVENTORY_SCHEMA, 0, 0, "Crafting");
    screen.set_active_effects(effects, tick_rate);
    screen
}

fn effect(display: &str, duration_ticks: u32) -> LiveStatusEffect {
    LiveStatusEffect {
        effect_id: 1,
        name: "speed".to_owned(),
        display_name: display.to_owned(),
        amplifier: 0,
        duration_ticks,
        ambient: false,
        beneficial: true,
    }
}

fn render(screen: &ContainerScreenState, atlas: &GuiSpriteAtlas, view: (u32, u32)) -> UiDrawList {
    let mut list = UiDrawList::new();
    screen.render_with_atlas(view.0 as f32, view.1 as f32, None, atlas, &mut list);
    list
}

/// Every `@gui_uv` quad — destination rect plus the UV that identifies the
/// logical sprite the painter asked for.
fn quads(list: &UiDrawList) -> Vec<(UiRect, [f32; 2])> {
    list.commands
        .iter()
        .filter_map(|command| match command {
            UiCommand::ItemIcon { rect, item_id } => {
                let mut parts = item_id.strip_prefix("@gui_uv:")?.split(':');
                let mut next = || {
                    u32::from_str_radix(parts.next()?, 16)
                        .ok()
                        .map(f32::from_bits)
                };
                Some((*rect, [next()?, next()?]))
            }
            _ => None,
        })
        .collect()
}

fn plates(list: &UiDrawList) -> Vec<UiRect> {
    let wide = uv_of(PLATE_WIDE);
    let small = uv_of(PLATE_SMALL);
    quads(list)
        .into_iter()
        .filter(|(_, uv)| *uv == wide || *uv == small)
        .map(|(rect, _)| rect)
        .collect()
}

fn icons(list: &UiDrawList) -> Vec<UiRect> {
    let icon = uv_of(ICON);
    quads(list)
        .into_iter()
        .filter(|(_, uv)| *uv == icon)
        .map(|(rect, _)| rect)
        .collect()
}

/// `(x, y, text, color)` in paint order.
fn texts(list: &UiDrawList) -> Vec<(i32, i32, String, UiColor)> {
    list.commands
        .iter()
        .filter_map(|command| match command {
            UiCommand::Text {
                x, y, color, text, ..
            } => Some((*x, *y, text.clone(), *color)),
            _ => None,
        })
        .collect()
}

fn panel(screen: &ContainerScreenState, view: (u32, u32)) -> UiRect {
    screen.layout(view.0 as f32, view.1 as f32).panel
}

#[test]
fn the_inventory_screen_is_the_effect_rendering_class() {
    assert_eq!(PLAYER_INVENTORY_SCHEMA.screen, MenuScreenKind::Inventory);
    assert_eq!(PLAYER_INVENTORY_SCHEMA.panel_w, 176.0);
    assert_eq!(PLAYER_INVENTORY_SCHEMA.panel_h, 166.0);
}

#[test]
fn wide_strip_paints_a_120x32_plate_one_icon_and_two_text_rows() {
    let screen = screen(&[effect("Speed", 200)], 20.0);
    let list = render(&screen, &atlas(), VIEW);
    let frame = panel(&screen, VIEW);
    let x = frame.right() + 2;

    assert_eq!(plates(&list), vec![UiRect::new(x, frame.y, 120, 32)]);
    assert_eq!(icons(&list), vec![UiRect::new(x + 6, frame.y + 7, 18, 18)]);

    let rows = texts(&list);
    let name = rows
        .iter()
        .find(|(_, _, text, _)| text == "Speed")
        .unwrap_or_else(|| panic!("missing effect name row: {rows:?}"));
    assert_eq!((name.0, name.1), (x + 28, frame.y + 6));
    assert_eq!(name.3, palette::EFFECT_LABEL_NAME);
    let duration = rows
        .iter()
        .find(|(_, _, text, _)| text == "00:10")
        .unwrap_or_else(|| panic!("missing duration row: {rows:?}"));
    assert_eq!((duration.0, duration.1), (x + 28, frame.y + 16));
    assert_eq!(duration.3, palette::EFFECT_LABEL_DURATION);
}

#[test]
fn zero_effects_paint_no_column() {
    let screen = screen(&[], 20.0);
    let list = render(&screen, &atlas(), VIEW);
    assert!(plates(&list).is_empty(), "{:?}", quads(&list));
    assert!(icons(&list).is_empty(), "{:?}", quads(&list));
}

#[test]
fn narrow_strip_uses_the_32x32_plate_icon_at_7_and_no_labels() {
    // 300 px viewport: the centred 176-wide panel leaves a 60 px strip — wide
    // needs 120, so the small plate is used and `renderLabels` is skipped.
    let view = (300, 480);
    let screen = screen(&[effect("Speed", 200)], 20.0);
    let list = render(&screen, &atlas(), view);
    let frame = panel(&screen, view);
    let x = frame.right() + 2;

    assert_eq!(plates(&list), vec![UiRect::new(x, frame.y, 32, 32)]);
    assert_eq!(icons(&list), vec![UiRect::new(x + 7, frame.y + 7, 18, 18)]);
    assert!(
        texts(&list).iter().all(|(_, _, text, _)| text != "Speed"),
        "the narrow layout draws no labels"
    );
}

#[test]
fn strip_narrower_than_32_px_paints_nothing() {
    // `renderEffects` returns while `width - effectX < 32`; 1.21.1 has no
    // left-dock fallback, so a crowded viewport simply loses the column.
    let view = (200, 480);
    let screen = screen(&[effect("Speed", 200)], 20.0);
    let list = render(&screen, &atlas(), view);
    let frame = panel(&screen, view);
    assert!(
        view.0 as i32 - (frame.right() + 2) < 32,
        "fixture must leave a strip below the minimum"
    );
    assert!(plates(&list).is_empty(), "{:?}", quads(&list));
    assert!(texts(&list).iter().all(|(_, _, text, _)| text != "Speed"));
}

#[test]
fn more_than_five_instances_compress_the_row_pitch() {
    let effects: Vec<LiveStatusEffect> = (0..6)
        .map(|i| effect(&format!("Effect {i}"), 200 + i * 20))
        .collect();
    let screen = screen(&effects, 20.0);
    let list = render(&screen, &atlas(), VIEW);
    let frame = panel(&screen, VIEW);
    let steps: Vec<i32> = plates(&list).iter().map(|rect| rect.y - frame.y).collect();
    // `132 / (6 - 1)`.
    assert_eq!(steps, vec![0, 26, 52, 78, 104, 130]);
}

#[test]
fn instances_sort_by_remaining_duration_like_vanilla() {
    let effects = [
        effect("Long", 400),
        effect("Short", 100),
        effect("Infinite", u32::MAX),
        effect("Medium", 200),
    ];
    let list = render(&screen(&effects, 20.0), &atlas(), VIEW);
    let order: Vec<String> = texts(&list)
        .into_iter()
        .map(|(_, _, text, _)| text)
        .filter(|text| ["Short", "Medium", "Long", "Infinite"].contains(&text.as_str()))
        .collect();
    assert_eq!(order, vec!["Short", "Medium", "Long", "Infinite"]);
}

#[test]
fn duration_rows_follow_the_world_tick_rate() {
    let effects = [effect("Speed", 200)];
    let has =
        |list: &UiDrawList, want: &str| texts(list).iter().any(|(_, _, text, _)| text == want);
    assert!(
        has(&render(&screen(&effects, 20.0), &atlas(), VIEW), "00:10"),
        "200 ticks at 20 tps"
    );
    assert!(
        has(&render(&screen(&effects, 10.0), &atlas(), VIEW), "00:20"),
        "200 ticks at 10 tps"
    );
}

#[test]
fn infinite_duration_uses_the_vanilla_sentinel_text() {
    let list = render(&screen(&[effect("Speed", u32::MAX)], 20.0), &atlas(), VIEW);
    let rows = texts(&list);
    assert!(rows.iter().any(|(_, _, text, _)| text == "∞"), "{rows:?}");
}

#[test]
fn an_unpacked_atlas_falls_back_to_swatch_and_frame_chrome() {
    // No jar sprites bound: the row must stay legible rather than vanish.
    let list = render(
        &screen(&[effect("Speed", 200)], 20.0),
        &GuiSpriteAtlas::default(),
        VIEW,
    );
    let rects: Vec<UiRect> = list
        .commands
        .iter()
        .filter_map(|command| match command {
            UiCommand::FillRect { rect, color } if *color == palette::EFFECT_BENEFICIAL => {
                Some(*rect)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        rects.len(),
        1,
        "18×18 beneficial swatch stands in for the icon"
    );
    assert_eq!(rects[0].w, 18);
    assert_eq!(rects[0].h, 18);
}
