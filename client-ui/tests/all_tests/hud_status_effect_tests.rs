// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla 1.21.1 status-effect HUD (`Gui.renderEffects`) through the real
//! HUD render path: two 24×24 plate columns anchored at the top-right, an
//! 18×18 `mob_effect/*` icon three pixels into its plate, instances in
//! descending registry-id order, and the last-ten-seconds alpha pulse on the
//! icon alone.
//!
//! `renderEffects` contains nothing but `blitSprite` calls — the `name MM:SS`
//! readout belongs to the inventory effect panel — so the painter must emit
//! sprite commands and *zero* text. Every sprite key is installed in a fake
//! atlas with a unique UV payload, so an emitted `@gui_uv` quad identifies
//! exactly which key the painter asked for.

use megu_client_ui::draw::hud_sprite_ids;
use megu_client_ui::draw::{GuiSpriteAtlas, GuiSpriteEntry, UiCommand, UiDrawList, UiRect};
use megu_client_ui::state::{LiveStatusEffect, Screen, UiState};

const VIEW: (u32, u32) = (1280, 720);

/// Every sprite key the effect HUD can bind; the position in this list is the
/// index the fake UV payload carries.
const EFFECT_KEYS: &[&str] = &[
    hud_sprite_ids::EFFECT_BACKGROUND,
    "mob_effect/speed",
    "mob_effect/strength",
    "mob_effect/slowness",
    "mob_effect/poison",
];

fn entry(index: usize) -> GuiSpriteEntry {
    let u = index as f32;
    GuiSpriteEntry {
        uv_min: [u, 0.0],
        uv_max: [u + 0.5, 1.0],
        width: 24,
        height: 24,
        nine_slice_border: [0, 0, 0, 0],
    }
}

fn effect_atlas() -> GuiSpriteAtlas {
    let mut atlas = GuiSpriteAtlas::default();
    for (index, key) in EFFECT_KEYS.iter().enumerate() {
        atlas.insert_named_sprite(*key, entry(index));
    }
    atlas
}

fn hud_ui() -> UiState {
    let mut ui = UiState::new();
    ui.screen = Screen::InGameHud;
    ui
}

fn effect(effect_id: i32, name: &str, beneficial: bool, duration_ticks: u32) -> LiveStatusEffect {
    LiveStatusEffect {
        effect_id,
        name: name.to_string(),
        display_name: name.to_owned(),
        ambient: false,
        amplifier: 0,
        duration_ticks,
        beneficial,
    }
}

fn render(ui: &mut UiState, atlas: Option<&GuiSpriteAtlas>) -> UiDrawList {
    let mut list = UiDrawList::new();
    ui.render_into_with_gui_atlas(VIEW.0, VIEW.1, &mut list, atlas);
    list
}

/// One effect-HUD sprite quad: which logical key it bound, where it landed,
/// and the colour multiplier the encoding carried (if any).
#[derive(Clone, Copy, Debug)]
struct EffectQuad {
    key: &'static str,
    rect: UiRect,
    tint: Option<[u8; 4]>,
}

/// Every effect-HUD quad in draw order, at logical GUI-scale-1 coordinates.
fn effect_quads(list: &UiDrawList) -> Vec<EffectQuad> {
    let mut out = Vec::new();
    for cmd in &list.commands {
        let UiCommand::ItemIcon { rect, item_id } = cmd else {
            continue;
        };
        let Some(rest) = item_id.strip_prefix("@gui_uv:") else {
            continue;
        };
        let fields: Vec<&str> = rest.split(':').collect();
        let Some(index) = fields
            .first()
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())
            .map(|bits| f32::from_bits(bits) as usize)
        else {
            continue;
        };
        let Some(key) = EFFECT_KEYS.get(index).copied() else {
            // Not an effect sprite: some other HUD element bound a sprite
            // with a different index.
            continue;
        };
        out.push(EffectQuad {
            key,
            rect: *rect,
            tint: fields.get(4).and_then(|hex| decode_tint(hex)),
        });
    }
    out
}

fn decode_tint(hex: &str) -> Option<[u8; 4]> {
    if hex.len() != 8 {
        return None;
    }
    let rgba = u32::from_str_radix(hex, 16).ok()?.to_be_bytes();
    Some(rgba)
}

/// Physical px per logical px, read off the 24 px plate.
fn hud_scale(quads: &[EffectQuad]) -> i32 {
    let plate = quads
        .iter()
        .find(|quad| quad.key == hud_sprite_ids::EFFECT_BACKGROUND)
        .expect("no effect plate was emitted");
    (plate.rect.w as i32) / 24
}

/// Logical viewport width the HUD laid out against — vanilla rounds the
/// logical viewport up (`ceil(w / scale)`).
fn logical_width(scale: i32) -> i32 {
    (VIEW.0 as i32 + scale - 1) / scale
}

fn logical(rect: UiRect, scale: i32) -> (i32, i32) {
    (rect.x / scale, rect.y / scale)
}

fn at<'a>(
    quads: &'a [EffectQuad],
    key: &str,
    slot: (i32, i32),
    scale: i32,
) -> Option<&'a EffectQuad> {
    quads
        .iter()
        .find(|quad| quad.key == key && logical(quad.rect, scale) == slot)
}

/// Two beneficial and two harmful instances, pushed in host order and one
/// thousand ticks from fading.
fn four_effects(ui: &mut UiState) {
    ui.hud.status_effects.push(effect(1, "speed", true, 1000));
    ui.hud.status_effects.push(effect(4, "poison", false, 1000));
    ui.hud
        .status_effects
        .push(effect(2, "slowness", false, 1000));
    ui.hud
        .status_effects
        .push(effect(5, "strength", true, 1000));
}

#[test]
fn two_columns_of_plates_anchor_at_the_top_right() {
    let atlas = effect_atlas();
    let mut ui = hud_ui();
    four_effects(&mut ui);
    let quads = effect_quads(&render(&mut ui, Some(&atlas)));
    let scale = hud_scale(&quads);
    let w = logical_width(scale);

    // The audit's oracle: two beneficial and two harmful instances occupy
    // (w-25,1) (w-50,1) (w-25,27) (w-50,27).
    let plate = hud_sprite_ids::EFFECT_BACKGROUND;
    assert_eq!(quads.len(), 8, "{quads:?}");
    for slot in [(w - 25, 1), (w - 50, 1), (w - 25, 27), (w - 50, 27)] {
        assert!(
            at(&quads, plate, slot, scale).is_some(),
            "plate at {slot:?} {quads:?}"
        );
    }

    // Plates are drawn before any icon, exactly like vanilla's
    // `Runnable` queue: the first four quads are the four plates.
    assert!(quads[..4].iter().all(|quad| quad.key == plate));
}

#[test]
fn icons_sit_three_pixels_into_their_eighteen_pixel_plate() {
    let atlas = effect_atlas();
    let mut ui = hud_ui();
    four_effects(&mut ui);
    let quads = effect_quads(&render(&mut ui, Some(&atlas)));
    let scale = hud_scale(&quads);
    let w = logical_width(scale);

    assert_eq!(quads[0].rect.w, 24 * scale as u32, "plate is 24x24");
    assert_eq!(quads[0].rect.h, 24 * scale as u32, "plate is 24x24");
    for icon in &quads[4..] {
        assert_eq!(icon.rect.w, 18 * scale as u32, "icon is 18x18");
        assert_eq!(icon.rect.h, 18 * scale as u32, "icon is 18x18");
    }

    // Descending registry id: strength (5) then speed (1) in the beneficial
    // row, poison (4) then slowness (2) in the harmful row.
    for (key, plate_slot) in [
        ("mob_effect/strength", (w - 25, 1)),
        ("mob_effect/speed", (w - 50, 1)),
        ("mob_effect/poison", (w - 25, 27)),
        ("mob_effect/slowness", (w - 50, 27)),
    ] {
        let slot = (plate_slot.0 + 3, plate_slot.1 + 3);
        assert!(at(&quads, key, slot, scale).is_some(), "{key} at {slot:?}");
    }
}

#[test]
fn effects_sort_descending_by_registry_id() {
    let atlas = effect_atlas();
    // Host order deliberately low-to-high so a painter that keeps it would
    // put speed at `w - 25`.
    let mut ui = hud_ui();
    ui.hud.status_effects.push(effect(1, "speed", true, 1000));
    ui.hud
        .status_effects
        .push(effect(2, "slowness", true, 1000));
    ui.hud
        .status_effects
        .push(effect(5, "strength", true, 1000));
    let quads = effect_quads(&render(&mut ui, Some(&atlas)));
    let scale = hud_scale(&quads);
    let w = logical_width(scale);

    let first = quads[3..]
        .iter()
        .find(|quad| logical(quad.rect, scale) == (w - 22, 4))
        .expect("no icon in the rightmost plate");
    assert_eq!(first.key, "mob_effect/strength", "{quads:?}");
}

#[test]
fn effect_hud_emits_no_text_at_all() {
    let atlas = effect_atlas();
    let mut plain = hud_ui();
    let without = render(&mut plain, Some(&atlas));

    let mut ui = hud_ui();
    four_effects(&mut ui);
    let with = render(&mut ui, Some(&atlas));

    // Two sprite commands per instance, nothing else: no name, no level, no
    // `MM:SS` label.
    assert_eq!(
        with.commands.len() - without.commands.len(),
        8,
        "2 plates + 2 icons per effect and nothing more"
    );
    let effect_sprites = effect_quads(&with).len();
    assert_eq!(effect_sprites, 8, "every added command is an effect sprite");
    for cmd in &with.commands {
        if let UiCommand::Text { text, .. } = cmd {
            let lowered = text.to_ascii_lowercase();
            for needle in ["speed", "strength", "slowness", "poison", "**:**"] {
                assert!(!lowered.contains(needle), "effect text leaked: {text}");
            }
        }
    }
}

#[test]
fn the_last_ten_seconds_pulse_the_icon_alpha_only() {
    let atlas = effect_atlas();

    // 200 ticks or more left: fully opaque, and the quad keeps the compact
    // four-field encoding.
    let mut ui = hud_ui();
    ui.hud.status_effects.push(effect(1, "speed", true, 200));
    ui.hud
        .status_effects
        .push(effect(2, "slowness", true, u32::MAX));
    let quads = effect_quads(&render(&mut ui, Some(&atlas)));
    assert!(quads.iter().all(|quad| quad.tint.is_none()), "{quads:?}");

    // Inside the window the icon carries `(1, 1, 1, alpha)`; the plate never
    // does.
    let mut ui = hud_ui();
    ui.hud.status_effects.push(effect(1, "speed", true, 199));
    let quads = effect_quads(&render(&mut ui, Some(&atlas)));
    let plate = quads
        .iter()
        .find(|quad| quad.key == hud_sprite_ids::EFFECT_BACKGROUND)
        .expect("no plate");
    assert!(plate.tint.is_none(), "the plate is never tinted");
    let icon = quads
        .iter()
        .find(|quad| quad.key == "mob_effect/speed")
        .expect("no icon");
    let tint = icon.tint.expect("a fading icon must carry a tint");
    assert_eq!(&tint[..3], &[255, 255, 255], "white multiplier");
    assert!(
        (1..255).contains(&tint[3]),
        "alpha {} must fade, not vanish",
        tint[3]
    );

    // The pulse actually moves between ticks.
    let alphas: Vec<u8> = (190..200)
        .map(|remaining| {
            let mut ui = hud_ui();
            ui.hud
                .status_effects
                .push(effect(1, "speed", true, remaining));
            let quads = effect_quads(&render(&mut ui, Some(&atlas)));
            quads
                .iter()
                .find(|quad| quad.key == "mob_effect/speed")
                .and_then(|quad| quad.tint)
                .map(|tint| tint[3])
                .expect("fading icon")
        })
        .collect();
    assert!(
        alphas.windows(2).any(|pair| pair[0] != pair[1]),
        "alpha must oscillate: {alphas:?}"
    );
}

#[test]
fn an_unbound_atlas_falls_back_to_the_procedural_plate() {
    let mut ui = hud_ui();
    ui.hud.status_effects.push(effect(1, "speed", true, 1000));
    let list = render(&mut ui, None);

    // No sprite keys exist, so the painter must still produce the plate and
    // the icon swatch instead of an invisible hole.
    assert!(
        !list.commands.iter().any(|cmd| matches!(
            cmd,
            UiCommand::ItemIcon { item_id, .. } if item_id.starts_with("@gui_uv:")
        )),
        "no GUI sprite can be bound without an atlas"
    );
    let fills = list
        .commands
        .iter()
        .filter(|cmd| matches!(cmd, UiCommand::FillRect { .. }))
        .count();
    // Three plate rings plus the 18x18 icon swatch (the digit is text).
    assert!(
        fills >= 4,
        "expected the procedural plate, got {fills} fills"
    );
}

#[test]
fn harmful_effects_never_join_the_beneficial_row() {
    let atlas = effect_atlas();
    let mut ui = hud_ui();
    ui.hud.status_effects.push(effect(4, "poison", false, 1000));
    ui.hud.status_effects.push(effect(1, "speed", true, 1000));
    let quads = effect_quads(&render(&mut ui, Some(&atlas)));
    let scale = hud_scale(&quads);
    let w = logical_width(scale);

    assert!(at(&quads, "mob_effect/speed", (w - 25 + 3, 1 + 3), scale).is_some());
    assert!(at(&quads, "mob_effect/poison", (w - 25 + 3, 27 + 3), scale).is_some());
}
