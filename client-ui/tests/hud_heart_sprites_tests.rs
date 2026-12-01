// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla 1.21.1 heart-sprite parity through the real HUD render path:
//! family selection (normal / poison / wither / frozen / absorbing /
//! hardcore / mount), the damage blink twins, the regeneration bounce, and
//! the low-health jitter.
//!
//! Every sprite key the HUD can bind is installed in a fake atlas with a
//! unique UV payload, so the emitted `@gui_uv` quad identifies exactly which
//! Vanilla key the painter asked for.

use megu_client_ui::draw::{GuiSpriteAtlas, GuiSpriteEntry, UiCommand, UiDrawList, UiRect};
use megu_client_ui::hud_sprite_catalog::{
    HeartContainer, HeartFill, HeartJitter, heart_row,
};
use megu_client_ui::state::{HeartStyle, LiveStatusEffect, Screen, UiState};

const VIEW: (u32, u32) = (1280, 720);

/// Every heart key the catalog can emit, in binding order; the position in
/// this list is the index the fake UV payload carries.
const HEART_KEYS: &[&str] = &megu_client_ui::hud_sprite_catalog::HEART_SPRITE_KEYS;

fn entry(index: usize) -> GuiSpriteEntry {
    let u = index as f32;
    GuiSpriteEntry {
        uv_min: [u, 0.0],
        uv_max: [u + 0.5, 1.0],
        width: 9,
        height: 9,
        nine_slice_border: [0, 0, 0, 0],
    }
}

/// Atlas with the heart family installed; `twins = false` drops every
/// `_blinking` key so the resting-set fallback is exercised.
fn heart_atlas(twins: bool) -> GuiSpriteAtlas {
    let mut atlas = GuiSpriteAtlas::default();
    for (index, key) in HEART_KEYS.iter().enumerate() {
        if !twins && key.ends_with("_blinking") {
            continue;
        }
        atlas.insert_named_sprite(*key, entry(index));
    }
    atlas
}

fn hud_ui() -> UiState {
    let mut ui = UiState::new();
    ui.screen = Screen::InGameHud;
    ui
}

fn effect(name: &str, duration_ticks: u32) -> LiveStatusEffect {
    LiveStatusEffect {
        effect_id: 0,
        name: name.to_string(),
        display_name: name.to_owned(),
        ambient: false,
        amplifier: 0,
        duration_ticks,
        beneficial: true,
    }
}

/// `(key, rect)` for every heart sprite the HUD emitted, in draw order.
fn heart_quads(list: &UiDrawList) -> Vec<(&'static str, UiRect)> {
    list.commands
        .iter()
        .filter_map(|cmd| match cmd {
            UiCommand::ItemIcon { rect, item_id } => {
                let index = decode_index(item_id)?;
                HEART_KEYS.get(index).map(|key| (*key, *rect))
            }
            _ => None,
        })
        .collect()
}

fn decode_index(item_id: &str) -> Option<usize> {
    let rest = item_id.strip_prefix("@gui_uv:")?;
    let mut fields = rest.split(':');
    let u_min = u32::from_str_radix(fields.next()?, 16).ok()?;
    let index = f32::from_bits(u_min) as usize;
    // The fake entries encode the index in `uv_min[0]`; reject anything the
    // HUD bound from a different atlas (the hotbar, XP bar, ...).
    (index < HEART_KEYS.len()).then_some(index)
}

fn render(ui: &mut UiState, atlas: &GuiSpriteAtlas) -> UiDrawList {
    let mut list = UiDrawList::new();
    ui.render_into_with_gui_atlas(VIEW.0, VIEW.1, &mut list, Some(atlas));
    list
}

fn count(quads: &[(&'static str, UiRect)], key: &str) -> usize {
    quads.iter().filter(|(k, _)| *k == key).count()
}

/// Physical pixels per logical pixel, read off the 9 px heart sprite.
fn hud_scale(quads: &[(&'static str, UiRect)]) -> i32 {
    let (_, rect) = quads.first().expect("no heart sprites were emitted");
    (rect.h as i32) / 9
}

#[test]
fn plain_hearts_draw_the_container_and_full_fill() {
    let atlas = heart_atlas(true);
    let mut ui = hud_ui();
    let quads = heart_quads(&render(&mut ui, &atlas));

    // Health 20 = ten full hearts, each a container plus a fill quad.
    assert_eq!(count(&quads, "hud/heart/container"), 10);
    assert_eq!(count(&quads, "hud/heart/full"), 10);
    assert_eq!(quads.len(), 20, "{quads:?}");
}

#[test]
fn half_hearts_use_the_half_fill() {
    let atlas = heart_atlas(true);
    let mut ui = hud_ui();
    ui.hud.health = 3.0;
    let quads = heart_quads(&render(&mut ui, &atlas));

    assert_eq!(count(&quads, "hud/heart/full"), 1);
    assert_eq!(count(&quads, "hud/heart/half"), 1);
    // Anything past the filled hearts only keeps its container.
    assert_eq!(count(&quads, "hud/heart/container"), 10);
}

#[test]
fn hardcore_swaps_both_the_container_and_the_fill() {
    let atlas = heart_atlas(true);
    let mut ui = hud_ui();
    ui.hud.hardcore = true;
    ui.hud.health = 7.0;
    let quads = heart_quads(&render(&mut ui, &atlas));

    assert_eq!(count(&quads, "hud/heart/container_hardcore"), 10);
    assert_eq!(count(&quads, "hud/heart/hardcore_full"), 3);
    assert_eq!(count(&quads, "hud/heart/hardcore_half"), 1);
    // No plain container or plain fill may leak into a hardcore row.
    assert_eq!(count(&quads, "hud/heart/container"), 0);
    assert_eq!(count(&quads, "hud/heart/full"), 0);
    assert_eq!(count(&quads, "hud/heart/half"), 0);
}

#[test]
fn poison_wither_and_frozen_swap_only_the_fill() {
    for (effect_name, fill) in [
        ("Poison", "hud/heart/poisoned_full"),
        ("Wither", "hud/heart/withered_full"),
    ] {
        let atlas = heart_atlas(true);
        let mut ui = hud_ui();
        ui.hud.status_effects.push(effect(effect_name, 400));
        let quads = heart_quads(&render(&mut ui, &atlas));

        assert_eq!(count(&quads, fill), 10, "{effect_name} fill");
        assert_eq!(
            count(&quads, "hud/heart/container"),
            10,
            "{effect_name} keeps the plain container"
        );
        assert_eq!(count(&quads, "hud/heart/full"), 0, "{effect_name} leak");
    }

    // `Gui$HeartType.a(cmx)` gates the frozen family on
    // `player.isFullyFrozen()`, not the partial frost overlay.
    let atlas = heart_atlas(true);
    let mut ui = hud_ui();
    ui.hud.screen_overlay.freezing_alpha = 0.5;
    let quads = heart_quads(&render(&mut ui, &atlas));
    assert_eq!(count(&quads, "hud/heart/frozen_full"), 0);
    assert_eq!(count(&quads, "hud/heart/full"), 10);
    assert_eq!(count(&quads, "hud/heart/container"), 10);

    let mut ui = hud_ui();
    ui.hud.fully_frozen = true;
    let quads = heart_quads(&render(&mut ui, &atlas));
    assert_eq!(count(&quads, "hud/heart/frozen_full"), 10);
    assert_eq!(count(&quads, "hud/heart/container"), 10);
}

#[test]
fn hardcore_keeps_the_damage_family() {
    // Vanilla `Gui$HeartType.a(boolean hardcore, boolean half, boolean
    // blinking)` overlays the hardcore flag onto whichever family
    // `Gui$HeartType.a(cmx)` picked, so a poisoned hardcore player draws
    // `poisoned_hardcore_full` — never plain `hardcore_full` (that would drop
    // the poison tint) and never `poisoned_full` (that would drop the
    // hardcore container).
    let atlas = heart_atlas(true);
    let mut ui = hud_ui();
    ui.hud.hardcore = true;
    ui.hud.status_effects.push(effect("Poison", 400));
    let quads = heart_quads(&render(&mut ui, &atlas));

    assert_eq!(count(&quads, "hud/heart/poisoned_hardcore_full"), 10);
    assert_eq!(count(&quads, "hud/heart/container_hardcore"), 10);
    assert_eq!(count(&quads, "hud/heart/hardcore_full"), 0);
    assert_eq!(count(&quads, "hud/heart/poisoned_full"), 0);
    assert_eq!(count(&quads, "hud/heart/full"), 0);
}

#[test]
fn absorption_draws_absorbing_fills_and_the_hardcore_container() {
    let atlas = heart_atlas(true);
    // A full bar plus two absorption hearts needs `ceil((20 + 4) / 2 / 10)`
    // = two rows, so the absorption pair wraps onto the second row and only
    // those twelve slots get a container.
    let mut ui = hud_ui();
    ui.hud.absorption = 4.0;
    let quads = heart_quads(&render(&mut ui, &atlas));
    assert_eq!(count(&quads, "hud/heart/absorbing_full"), 2);
    assert_eq!(count(&quads, "hud/heart/full"), 10);
    assert_eq!(count(&quads, "hud/heart/container"), 12);

    let mut ui = hud_ui();
    ui.hud.absorption = 4.0;
    ui.hud.hardcore = true;
    let quads = heart_quads(&render(&mut ui, &atlas));
    // The hardcore flag composes onto the absorption family too, so the
    // golden band uses the archive's `absorbing_hardcore_*` twins over the
    // dark container instead of keeping the plain `absorbing_full` fill.
    assert_eq!(count(&quads, "hud/heart/absorbing_hardcore_full"), 2);
    assert_eq!(count(&quads, "hud/heart/hardcore_full"), 10);
    assert_eq!(count(&quads, "hud/heart/absorbing_full"), 0);
    assert_eq!(count(&quads, "hud/heart/container_hardcore"), 12);
    assert_eq!(count(&quads, "hud/heart/container"), 0);
}

/// Rect for every emitted heart sprite, in draw order, at the logical
/// GUI-scale-1 coordinates the layout authored.
fn logical_quads(list: &UiDrawList) -> Vec<(&'static str, (i32, i32))> {
    let quads = heart_quads(list);
    let scale = hud_scale(&quads);
    quads
        .iter()
        .map(|(key, rect)| (*key, (rect.x / scale, rect.y / scale)))
        .collect()
}

/// Left x of the hearts column in logical pixels — the leading container of
/// a full bar sits on it.
fn hearts_left_x(logical: &[(&'static str, (i32, i32))]) -> i32 {
    assert_eq!(logical[0].0, "hud/heart/container", "leading quad");
    logical[0].1 .0
}

#[test]
fn absorption_continues_the_health_row_at_the_max_health_slots() {
    let atlas = heart_atlas(true);
    let mut ui = hud_ui();
    // The audit's oracle: ten max health (p = 5) plus eight absorption
    // (q = 4) puts four absorption hearts at slots 5-8 of row 0.
    ui.hud.max_health = 10.0;
    ui.hud.health = 10.0;
    ui.hud.absorption = 8.0;
    let list = render(&mut ui, &atlas);
    let quads = heart_quads(&list);
    let logical = logical_quads(&list);

    assert_eq!(count(&quads, "hud/heart/container"), 9);
    assert_eq!(count(&quads, "hud/heart/full"), 5);
    assert_eq!(count(&quads, "hud/heart/absorbing_full"), 4);

    // Both families share the row: the health band owns slots 0-4, the
    // absorption band continues at 5-8, never on a row of its own.
    let resting = logical[0].1 .1;
    assert_eq!(logical[0].1 .0, hearts_left_x(&logical));
    for slot in 0..5 {
        let at = (
            "hud/heart/full",
            (hearts_left_x(&logical) + slot * 8, resting),
        );
        assert!(logical.contains(&at), "health slot {slot}: {logical:?}");
    }
    for slot in 5..9 {
        let at = (
            "hud/heart/absorbing_full",
            (hearts_left_x(&logical) + slot * 8, resting),
        );
        assert!(logical.contains(&at), "absorption slot {slot}: {logical:?}");
    }
    assert!(
        logical.iter().all(|(_, (_, y))| *y == resting),
        "one row only"
    );
}

#[test]
fn absorption_overflow_wraps_and_pushes_the_armor_row() {
    let atlas = heart_atlas(true);
    let mut ui = hud_ui();
    // Twelve slots over a ten-slot row: the two absorption hearts wrap.
    ui.hud.absorption = 4.0;
    let list = render(&mut ui, &atlas);
    let quads = logical_quads(&list);
    let resting = quads[0].1 .1;

    let wrapped: Vec<(i32, i32)> = quads
        .iter()
        .filter(|(key, (_, y))| *key == "hud/heart/absorbing_full" && *y != resting)
        .map(|(_, pos)| *pos)
        .collect();
    assert_eq!(
        wrapped,
        vec![
            (hearts_left_x(&quads), resting - 10),
            (hearts_left_x(&quads) + 8, resting - 10)
        ],
        "{quads:?}"
    );

    // Vanilla derives the armor row from the heart rows, so two heart rows
    // put it one full row above the second instead of painting over it.
    assert_eq!(armor_row_y(4.0), resting - 20, "armor row must clear row 1");
    // ... and with a single heart row it stays on the vanilla `h-49`.
    assert_eq!(armor_row_y(0.0), resting - 10);
}

/// Logical y of the armor row with `absorption` hearts in play, probed
/// through an atlas that binds only the armor sprites so nothing else can
/// satisfy the lookup.
fn armor_row_y(absorption: f32) -> i32 {
    const ARMOR_KEYS: &[&str] = &["hud/armor_empty", "hud/armor_full", "hud/armor_half"];
    let mut atlas = GuiSpriteAtlas::default();
    for (index, key) in ARMOR_KEYS.iter().enumerate() {
        atlas.insert_named_sprite(*key, entry(index));
    }
    let mut ui = hud_ui();
    ui.hud.armor = 1;
    ui.hud.absorption = absorption;
    let list = render(&mut ui, &atlas);
    let rect = list
        .commands
        .iter()
        .find_map(|cmd| match cmd {
            UiCommand::ItemIcon { rect, item_id } if item_id.starts_with("@gui_uv:") => Some(*rect),
            _ => None,
        })
        .expect("no armor quad");
    rect.y / (rect.h as i32 / 9)
}

#[test]
fn wither_swaps_the_absorption_fill_to_the_withered_family() {
    let atlas = heart_atlas(true);
    let mut ui = hud_ui();
    ui.hud.max_health = 10.0;
    ui.hud.health = 10.0;
    ui.hud.absorption = 4.0;
    ui.hud.status_effects.push(effect("Wither", 200));
    let quads = heart_quads(&render(&mut ui, &atlas));

    // Vanilla's absorption layer is `heartType == WITHERED ? WITHERED :
    // ABSORBING`, so a withering player's absorption hearts darken with the
    // rest of the row instead of staying gold.
    assert_eq!(count(&quads, "hud/heart/withered_full"), 7);
    assert_eq!(count(&quads, "hud/heart/absorbing_full"), 0);

    // Hardcore is orthogonal to the family: the container darkens and both
    // bands draw the withered family's hardcore twins. Vanilla's absorption
    // layer is `heartType == WITHERED ? WITHERED : ABSORBING` applied *after*
    // the family pick, so hardcore does not mask the wither family.
    let mut ui = hud_ui();
    ui.hud.max_health = 10.0;
    ui.hud.health = 10.0;
    ui.hud.absorption = 4.0;
    ui.hud.status_effects.push(effect("Wither", 200));
    ui.hud.hardcore = true;
    let quads = heart_quads(&render(&mut ui, &atlas));
    assert_eq!(count(&quads, "hud/heart/container_hardcore"), 7);
    // Five health hearts plus the two absorption hearts continue the row in
    // the withered family's hardcore fill.
    assert_eq!(count(&quads, "hud/heart/withered_hardcore_full"), 7);
    assert_eq!(count(&quads, "hud/heart/hardcore_full"), 0);
    assert_eq!(count(&quads, "hud/heart/withered_full"), 0);
    assert_eq!(count(&quads, "hud/heart/absorbing_full"), 0);
    assert_eq!(count(&quads, "hud/heart/absorbing_hardcore_full"), 0);
}

#[test]
fn absorption_half_hearts_use_the_half_fill() {
    let atlas = heart_atlas(true);
    let mut ui = hud_ui();
    ui.hud.max_health = 10.0;
    ui.hud.health = 10.0;
    ui.hud.absorption = 3.0;
    let quads = heart_quads(&render(&mut ui, &atlas));

    // Three absorption points are one full heart plus one half heart.
    assert_eq!(count(&quads, "hud/heart/absorbing_full"), 1);
    assert_eq!(count(&quads, "hud/heart/absorbing_half"), 1);
    assert_eq!(count(&quads, "hud/heart/full"), 5);
    assert_eq!(count(&quads, "hud/heart/container"), 7);
}

#[test]
fn mount_health_uses_the_vehicle_sprites() {
    let atlas = heart_atlas(true);
    let mut ui = hud_ui();
    ui.hud.mount_health = Some((14.0, 20.0));
    let quads = heart_quads(&render(&mut ui, &atlas));

    assert_eq!(count(&quads, "hud/heart/vehicle_container"), 10);
    assert_eq!(count(&quads, "hud/heart/vehicle_full"), 7);
}

#[test]
fn damage_flash_lights_the_blinking_twins_then_relaxes() {
    let atlas = heart_atlas(true);

    // Alpha 0.5 = ten of the twenty blink ticks: (10 / 3) is odd, so the
    // blinking twins are lit for both the container and the fill.
    let mut ui = hud_ui();
    ui.hud.screen_overlay.hurt_alpha = 0.5;
    let quads = heart_quads(&render(&mut ui, &atlas));
    assert_eq!(count(&quads, "hud/heart/container_blinking"), 10);
    assert_eq!(count(&quads, "hud/heart/full_blinking"), 10);
    assert_eq!(count(&quads, "hud/heart/container"), 0);
    assert_eq!(count(&quads, "hud/heart/full"), 0);

    // A full flash reads as twenty ticks: (20 / 3) is even, so the resting
    // sprites come back.
    let mut ui = hud_ui();
    ui.hud.screen_overlay.hurt_alpha = 1.0;
    let quads = heart_quads(&render(&mut ui, &atlas));
    assert_eq!(count(&quads, "hud/heart/container"), 10);
    assert_eq!(count(&quads, "hud/heart/full"), 10);
    assert_eq!(count(&quads, "hud/heart/full_blinking"), 0);
}

#[test]
fn blinking_falls_back_to_the_resting_set_without_twins() {
    let atlas = heart_atlas(false);
    let mut ui = hud_ui();
    ui.hud.screen_overlay.hurt_alpha = 0.5;
    let quads = heart_quads(&render(&mut ui, &atlas));

    assert_eq!(count(&quads, "hud/heart/container"), 10);
    assert_eq!(count(&quads, "hud/heart/full"), 10);
    assert_eq!(quads.len(), 20, "half a flicker must not be drawn");
}

#[test]
fn regeneration_wave_lifts_exactly_one_heart() {
    let atlas = heart_atlas(true);
    let mut ui = hud_ui();
    // 6 % (20 + 5) = 6, and 6 / 2 = heart index 3 — the fourth heart.
    ui.hud.status_effects.push(effect("Regeneration", 6));
    let quads = heart_quads(&render(&mut ui, &atlas));
    let scale = hud_scale(&quads);

    let containers: Vec<UiRect> = quads
        .iter()
        .filter(|(key, _)| *key == "hud/heart/container")
        .map(|(_, rect)| *rect)
        .collect();
    assert_eq!(containers.len(), 10);
    let resting_y = containers[0].y;
    let lifted: Vec<usize> = containers
        .iter()
        .enumerate()
        .filter(|(_, rect)| rect.y == resting_y - scale)
        .map(|(index, _)| index)
        .collect();
    assert_eq!(lifted, vec![3], "one-pixel bounce on heart 3");

    // The fill bounces with its container.
    let fills: Vec<UiRect> = quads
        .iter()
        .filter(|(key, _)| *key == "hud/heart/full")
        .map(|(_, rect)| *rect)
        .collect();
    assert_eq!(fills.len(), 10);
    assert_eq!(fills[3].y, resting_y - scale, "lifted fill");
    assert_eq!(fills[0].y, resting_y, "resting fill");
}

#[test]
fn regeneration_wave_wraps_with_the_effect_countdown() {
    let atlas = heart_atlas(true);
    let mut ui = hud_ui();
    ui.hud.status_effects.push(effect("Regeneration", 25 + 2));
    let quads = heart_quads(&render(&mut ui, &atlas));
    let scale = hud_scale(&quads);
    let containers: Vec<UiRect> = quads
        .iter()
        .filter(|(key, _)| *key == "hud/heart/container")
        .map(|(_, rect)| *rect)
        .collect();
    let resting_y = containers[0].y;
    let lifted: Vec<usize> = containers
        .iter()
        .enumerate()
        .filter(|(_, rect)| rect.y == resting_y - scale)
        .map(|(index, _)| index)
        .collect();
    assert_eq!(lifted, vec![1], "27 % 25 = 2, i.e. heart index 1");
}

#[test]
fn low_health_jitter_is_vanilla_seeded_and_stable() {
    let atlas = heart_atlas(true);
    let scale = hud_scale(&heart_quads(&render(&mut hud_ui(), &atlas)));

    // Two hearts at four hit points: the vanilla tick-0 stream is [1, 1],
    // so both hearts sit one pixel low.
    let mut ui = hud_ui();
    ui.hud.health = 4.0;
    let quads = heart_quads(&render(&mut ui, &atlas));
    let containers: Vec<UiRect> = quads
        .iter()
        .filter(|(key, _)| *key == "hud/heart/container")
        .map(|(_, rect)| *rect)
        .collect();
    let resting_y = hud_resting_y(&atlas);
    assert_eq!(containers.len(), 10);
    for (index, expected) in [(0usize, 1), (1, 1)] {
        let mut jitter = HeartJitter::new(0, 4.0);
        let offsets: Vec<i32> = (0..=index).map(|_| jitter.next_offset()).collect();
        assert_eq!(offsets[index], expected, "vanilla tick-0 stream");
        assert_eq!(
            containers[index].y,
            resting_y + expected * scale,
            "heart {index} offset"
        );
    }
    // Hearts past the player's health still jitter, exactly like vanilla:
    // the RNG walks the whole row.
    let mut jitter = HeartJitter::new(0, 4.0);
    for (index, rect) in containers.iter().enumerate() {
        let offset = jitter.next_offset();
        assert_eq!(rect.y, resting_y + offset * scale, "heart {index}");
    }

    // Deterministic: the same snapshot renders the same pixels.
    let again = heart_quads(&render(&mut ui, &atlas));
    assert_eq!(quads, again);

    // Above four hit points nothing moves.
    let mut ui = hud_ui();
    ui.hud.health = 5.0;
    let quads = heart_quads(&render(&mut ui, &atlas));
    assert!(quads.iter().all(|(_, rect)| rect.y == resting_y));
}

/// Resting (un-jittered) top of the health row, read from a full bar where
/// the low-health gate is off.
fn hud_resting_y(atlas: &GuiSpriteAtlas) -> i32 {
    let mut ui = hud_ui();
    ui.hud.health = 20.0;
    let quads = heart_quads(&render(&mut ui, atlas));
    quads
        .iter()
        .find(|(key, _)| *key == "hud/heart/container")
        .map(|(_, rect)| rect.y)
        .expect("no container quad")
}

#[test]
fn catalog_rows_match_the_keys_the_painter_binds() {
    let atlas = heart_atlas(true);
    for (container, fill) in [
        (HeartContainer::Normal, HeartFill::Normal),
        (HeartContainer::Hardcore, HeartFill::Hardcore),
        (HeartContainer::Normal, HeartFill::Absorbing),
        (HeartContainer::Vehicle, HeartFill::Vehicle),
    ] {
        for blinking in [false, true] {
            let row = heart_row(container, fill, blinking);
            assert!(
                row.present(|key| atlas.has_named_sprite(key)),
                "catalog row {row:?} is not bindable from the fake atlas"
            );
        }
    }

    // The HUD never invents a heart key outside the Vanilla texture set.
    let mut ui = hud_ui();
    ui.hud.hardcore = true;
    ui.hud.absorption = 6.0;
    ui.hud.health = 9.0;
    ui.hud.screen_overlay.hurt_alpha = 0.5;
    ui.hud.status_effects.push(effect("Wither", 200));
    for (key, _) in heart_quads(&render(&mut ui, &atlas)) {
        assert!(HEART_KEYS.contains(&key), "unknown heart key {key}");
    }
}

#[test]
fn explicit_heart_style_is_honoured() {
    let atlas = heart_atlas(true);
    let mut ui = hud_ui();
    ui.hud.heart_style = HeartStyle::Frozen;
    let quads = heart_quads(&render(&mut ui, &atlas));
    assert_eq!(count(&quads, "hud/heart/frozen_full"), 10);
}
