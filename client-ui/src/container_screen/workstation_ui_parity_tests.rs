// SPDX-License-Identifier: LGPL-3.0-or-later
use super::tests::{fill_rects, items, painted_texts, test_state, text_commands};
use super::*;

// -----------------------------------------------------------------------
// `AnvilScreen` / `EnchantmentScreen` / `BeaconScreen`
// -----------------------------------------------------------------------

/// An atlas carrying only named `container/*` widget sprites — the shape
/// `client-gpu` packs for `sprites/container/…`.
fn named_widget_atlas(keys: &[&str]) -> GuiSpriteAtlas {
    let mut atlas = GuiSpriteAtlas::from_packed_with_container_panels(
        1,
        1,
        vec![0, 0, 0, 255],
        Vec::new(),
        Vec::new(),
    );
    for key in keys {
        atlas.insert_named_sprite(
            *key,
            GuiSpriteUv {
                uv_min: [0.0, 0.0],
                uv_max: [1.0, 1.0],
                width: 108,
                height: 19,
                nine_slice_border: [0; 4],
            },
        );
    }
    atlas
}

/// Destinations of the `@gui_uv:` sprite commands — i.e. jar artwork.
fn sprite_rects(list: &UiDrawList) -> Vec<UiRect> {
    list.commands
        .iter()
        .filter_map(|command| match command {
            UiCommand::ItemIcon { rect, item_id } if item_id.starts_with("@gui_uv:") => {
                Some(*rect)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn anvil_rename_field_is_the_vanilla_edit_box_inside_the_sprite() {
    let mut screen = test_state(8);
    let panel = screen.panel_rect(854.0, 480.0);
    let field = screen.rename_input_rect(854.0, 480.0).expect("anvil field");
    // `new EditBox(font, i + 62, j + 24, 103, 12, …)`.
    assert_eq!(field, UiRect::new(panel.x + 62, panel.y + 24, 103, 12));
    // Inside the `container/anvil/text_field` sprite
    // (`blitSprite(TEXT_FIELD_SPRITE, i + 59, j + 20, 110, 16)`).
    let sprite = content_rect(panel, 59, 20, 110, 16);
    assert!(field.x >= sprite.x && field.y >= sprite.y);
    assert!(field.right() <= sprite.right());
    assert_eq!(field.bottom(), sprite.bottom());
    // The retired `(29, 27, 96, 12)` sat on the panel's hammer artwork and
    // reached into the input wells; the vanilla box clears every slot.
    for def in screen.schema().container_slots {
        let well = content_rect(panel, def.x, def.y, SLOT_SIZE, SLOT_SIZE);
        assert!(
            !field.intersects(well),
            "the rename field overlaps slot {}",
            def.index
        );
    }
    // It is the click target: inside focuses, outside drops focus.
    assert_eq!(
        screen.click_at(field.x + 1, field.y + 1, 854.0, 480.0),
        None
    );
    assert!(screen.rename_focused);
    assert_eq!(
        screen.click_at(panel.x + 6, panel.y + 150, 854.0, 480.0),
        None
    );
    assert!(!screen.rename_focused);
}

#[test]
fn anvil_rename_field_paints_the_jar_text_field_sprite() {
    let mut screen = test_state(8);
    let panel = screen.panel_rect(854.0, 480.0);
    let sprite = content_rect(panel, 59, 20, 110, 16);
    // Slot 0 empty → `text_field_disabled`.
    let disabled_only = named_widget_atlas(&["container/anvil/text_field_disabled"]);
    let mut list = UiDrawList::new();
    screen.render_with_atlas(854.0, 480.0, None, &disabled_only, &mut list);
    assert!(sprite_rects(&list).contains(&sprite));
    assert!(
        !fill_rects(&list)
            .iter()
            .any(|(rect, color)| *rect == sprite && *color == palette::TOOLTIP_BG),
        "the vector box must yield to the jar sprite"
    );

    // Slot 0 filled → `text_field`; an atlas that only carries the disabled
    // sprite falls back to the vector box rather than reusing it.
    screen.set_slot(0, items(1, 1));
    let mut filled = UiDrawList::new();
    screen.render_with_atlas(854.0, 480.0, None, &disabled_only, &mut filled);
    assert!(!sprite_rects(&filled).contains(&sprite));
    assert!(fill_rects(&filled)
        .iter()
        .any(|(rect, color)| *rect == sprite && *color == palette::TOOLTIP_BG));

    let both = named_widget_atlas(&[
        "container/anvil/text_field",
        "container/anvil/text_field_disabled",
    ]);
    let mut filled = UiDrawList::new();
    screen.render_with_atlas(854.0, 480.0, None, &both, &mut filled);
    assert!(sprite_rects(&filled).contains(&sprite));
}

#[test]
fn anvil_repair_cost_is_right_aligned_and_colour_coded() {
    let mut screen = test_state(8);
    let panel = screen.panel_rect(854.0, 480.0);
    let panel_w = panel.w as i32;
    let lang = screen.ui_language;
    let label = |cost: i16| format!("{}: {cost}", tr(lang, "Repair Cost", "修理コスト"));

    // A payable repair: right-aligned at `imageWidth - 8 - width`, `y = 69`,
    // in `#80FF20` over its own translucent box.
    screen.set_property(0, 7);
    let mut list = UiDrawList::new();
    screen.render(854.0, 480.0, &mut list);
    let text = label(7);
    let text_w = text_width(&text, 1) as i32;
    let (x, y) = (panel.x + panel_w - 8 - text_w, panel.y + 69);
    assert!(
        text_commands(&list)
            .iter()
            .any(|(tx, ty, _, color, painted, _)| *painted == text
                && *color == ANVIL_COST_AFFORDABLE
                && (*tx, *ty) == (x, y)),
        "the repair cost is not right-aligned at {x},{y} in #80FF20"
    );
    let backing = UiRect::new(
        x - vm::ANVIL_COST_BOX_PAD,
        y - vm::ANVIL_COST_BOX_PAD,
        (text_w + 2 * vm::ANVIL_COST_BOX_PAD) as u32,
        vm::FONT_LINE_HEIGHT + 2 * vm::ANVIL_COST_BOX_PAD as u32,
    );
    assert!(
        fill_rects(&list)
            .iter()
            .any(|(rect, color)| *rect == backing && *color == ANVIL_COST_BACKING),
        "the cost label has no #4F000000 backing box"
    );

    // A cost the player cannot pay keeps the label and turns it red.
    screen.set_player_experience_level(Some(3));
    let mut broke = UiDrawList::new();
    screen.render(854.0, 480.0, &mut broke);
    assert!(text_commands(&broke)
        .iter()
        .any(|(_, _, _, color, painted, _)| *painted == text
            && *color == ANVIL_COST_TOO_EXPENSIVE));

    // `cost >= 40` outside creative is "Too Expensive!".
    screen.set_property(0, 40);
    let mut refused = UiDrawList::new();
    screen.render(854.0, 480.0, &mut refused);
    let too = tr(screen.ui_language, "Too Expensive!", "高すぎます！");
    assert!(text_commands(&refused)
        .iter()
        .any(|(_, _, _, color, painted, _)| painted.as_str() == too
            && *color == ANVIL_COST_TOO_EXPENSIVE));

    // Creative never refuses: the same cost prints as a payable repair.
    screen.set_infinite_materials(true);
    let mut creative = UiDrawList::new();
    screen.render(854.0, 480.0, &mut creative);
    let paid = label(40);
    assert!(text_commands(&creative)
        .iter()
        .any(
            |(_, _, _, color, painted, _)| *painted == paid && *color == ANVIL_COST_AFFORDABLE
        ));

    // A free repair (`cost <= 0`) draws no footer at all.
    screen.set_property(0, 0);
    let mut free = UiDrawList::new();
    screen.render(854.0, 480.0, &mut free);
    assert!(!text_commands(&free)
        .iter()
        .any(|(_, ty, _, _, painted, _)| {
            *ty == panel.y + vm::ANVIL_COST_LABEL_Y && painted.contains("Repair Cost")
        }));
}

#[test]
fn enchanting_offer_rows_are_the_vanilla_grid_and_hit_test() {
    let mut screen = test_state(13);
    for row in 0..vm::ENCHANT_OFFER_ROWS as i16 {
        screen.set_property(row, (row + 1) * 3);
    }
    let panel = screen.panel_rect(1280.0, 720.0);
    let layout = screen.layout(1280.0, 720.0);
    for row in 0..vm::ENCHANT_OFFER_ROWS {
        let (x, y) = vm::enchant_offer_origin(row);
        let rect = UiRect::new(
            panel.x + x,
            panel.y + y,
            vm::ENCHANT_OFFER_W as u32,
            vm::ENCHANT_OFFER_H as u32,
        );
        let button = layout
            .buttons
            .iter()
            .find(|button| button.id == row as i32)
            .unwrap_or_else(|| panic!("offer row {row} missing from the layout"));
        assert_eq!(button.rect, rect, "offer row {row} left the vanilla grid");
        // The layout and the painter read one geometry.
        assert_eq!(
            screen.click_at(rect.x + 1, rect.y + 1, 1280.0, 720.0),
            Some(WorkstationAction::ClickButton(row as i32))
        );
    }
    // The three rows tile the column without overlapping each other.
    for row in 1..vm::ENCHANT_OFFER_ROWS {
        assert_eq!(
            vm::enchant_offer_origin(row).1,
            vm::enchant_offer_origin(row - 1).1 + vm::ENCHANT_OFFER_PITCH
        );
    }
}

#[test]
fn enchanting_offer_rows_paint_sprites_badges_and_level_requirements() {
    let mut screen = test_state(13);
    for row in 0..vm::ENCHANT_OFFER_ROWS as i16 {
        screen.set_property(row, (row + 1) * 4);
    }
    let panel = screen.panel_rect(1280.0, 720.0);
    let atlas = named_widget_atlas(&[
        "container/enchanting_table/enchantment_slot",
        "container/enchanting_table/enchantment_slot_disabled",
    ]);
    let mut list = UiDrawList::new();
    screen.render_with_atlas(1280.0, 720.0, None, &atlas, &mut list);
    let painted = text_commands(&list);
    for row in 0..vm::ENCHANT_OFFER_ROWS {
        let (ox, oy) = vm::enchant_offer_origin(row);
        let rect = UiRect::new(
            panel.x + ox,
            panel.y + oy,
            vm::ENCHANT_OFFER_W as u32,
            vm::ENCHANT_OFFER_H as u32,
        );
        assert!(
            sprite_rects(&list).contains(&rect),
            "offer row {row} has no jar row sprite"
        );
        // The level badge sits on the sprite's orb cell.
        let badge = (row + 1).to_string();
        assert!(
            painted
                .iter()
                .any(|(tx, ty, _, color, text, _)| *text == badge
                    && *color == ENCHANT_BADGE_INK
                    && (*tx, *ty)
                        == (
                            rect.x + vm::ENCHANT_BADGE_INSET.0,
                            rect.y + vm::ENCHANT_BADGE_INSET.1
                        )),
            "offer row {row} paints no #685E4A level badge"
        );
        // The requirement is right-aligned inside the row, `+10` down.
        let cost = screen.property(row as i16).to_string();
        let cost_w = text_width(&cost, 1) as i32;
        assert!(
            painted
                .iter()
                .any(|(tx, ty, _, color, text, _)| *text == cost
                    && *color == ENCHANT_COST_ENABLED
                    && (*tx, *ty) == (panel.x + vm::enchant_cost_x(row, cost_w), rect.y + 10)),
            "offer row {row} paints no right-aligned #80FF20 requirement"
        );
    }
}

#[test]
fn enchanting_rows_paint_free_and_unaffordable_states_vanilla_way() {
    let mut screen = test_state(13);
    // Row 0 free, row 1 affordable, row 2 beyond the player's level.
    screen.set_property(0, 0);
    screen.set_property(1, 3);
    screen.set_property(2, 30);
    screen.set_player_experience_level(Some(5));
    // The same synchronized clue on all three rows.
    for row in 0..vm::ENCHANT_OFFER_ROWS as i16 {
        screen.set_property(4 + row, 9);
        screen.set_property(7 + row, 3);
    }
    let panel = screen.panel_rect(1280.0, 720.0);
    let mut list = UiDrawList::new();
    screen.render(1280.0, 720.0, &mut list);
    let painted = text_commands(&list);
    let row_y = |row: usize| panel.y + vm::enchant_offer_origin(row).1;

    // Row 0: `if (r <= 0) continue;` — no requirement and no badge.
    assert!(
        !painted.iter().any(|(_, ty, _, _, text, _)| {
            *ty == row_y(0) + vm::ENCHANT_COST_Y_INSET && text.as_str() == "0"
        }),
        "a free row must not print a requirement"
    );
    // Row 1 is affordable: `#80FF20`.
    assert!(painted.iter().any(|(_, ty, _, color, text, _)| {
        *ty == row_y(1) + vm::ENCHANT_COST_Y_INSET
            && text.as_str() == "3"
            && *color == ENCHANT_COST_ENABLED
    }));
    // Row 2 needs 30 levels and the player has 5: `#407F10`.
    assert!(painted.iter().any(|(_, ty, _, color, text, _)| {
        *ty == row_y(2) + vm::ENCHANT_COST_Y_INSET
            && text.as_str() == "30"
            && *color == ENCHANT_COST_DISABLED
    }));
    // `EnchantmentNames.getRandomName` gates on what the player can pay:
    // the affordable row resolves its clue, the unaffordable one stays a
    // riddle even though the server synced the same clue.
    let (lx, ly) = vm::ENCHANT_LABEL_INSET;
    let label_at = |row: usize| {
        painted
            .iter()
            .find(|(tx, ty, _, _, _, _)| {
                (*tx, *ty)
                    == (
                        panel.x + vm::enchant_offer_origin(row).0 + lx,
                        panel.y + vm::enchant_offer_origin(row).1 + ly,
                    )
            })
            .map(|(_, _, _, _, text, _)| text.clone())
            .unwrap_or_default()
    };
    assert!(
        label_at(1).starts_with("Feather Falling"),
        "the affordable row must resolve its clue, got {:?}",
        label_at(1)
    );
    assert!(
        !label_at(2).starts_with("Feather Falling"),
        "the unaffordable row must keep its riddle, got {:?}",
        label_at(2)
    );
}

#[test]
fn enchanting_riddles_are_distinct_seeded_and_stable() {
    let mut screen = test_state(13);
    for row in 0..vm::ENCHANT_OFFER_ROWS as i16 {
        screen.set_property(row, (row + 1) * 4);
        // `-1` is `EnchantmentMenu`'s "no clue": the row keeps vanilla's
        // riddle instead of a resolved name.
        screen.set_property(4 + row, -1);
        screen.set_property(7 + row, -1);
    }
    let panel = screen.panel_rect(1280.0, 720.0);
    let inscription = |list: &UiDrawList| -> Vec<String> {
        let painted = text_commands(list);
        (0..vm::ENCHANT_OFFER_ROWS)
            .map(|row| {
                let (ox, oy) = vm::enchant_offer_origin(row);
                painted
                    .iter()
                    .find(|(tx, ty, _, _, _, _)| {
                        (*tx, *ty)
                            == (
                                panel.x + ox + vm::ENCHANT_LABEL_INSET.0,
                                panel.y + oy + vm::ENCHANT_LABEL_INSET.1,
                            )
                    })
                    .map(|(_, _, _, _, text, _)| text.clone())
                    .unwrap_or_default()
            })
            .collect()
    };
    let mut list = UiDrawList::new();
    screen.render(1280.0, 720.0, &mut list);
    let first = inscription(&list);
    assert!(first.iter().all(|text| !text.is_empty()));
    // Seed-driven: no two rows share an inscription, and none of them is
    // the retired static placeholder trio.
    let unique: BTreeSet<&String> = first.iter().collect();
    assert_eq!(unique.len(), first.len(), "rows repeat one inscription");
    for text in &first {
        assert!(
            !["ᚠᚢᚦ", "ᚷᚺᚾ", "ᛁᛃᛇ"].contains(&text.as_str()),
            "the static placeholder riddle survived"
        );
        assert!(
            text.chars()
                .all(|c| c == ' ' || ENCHANT_RIDDLE_GLYPHS.contains(&c)),
            "{text} is not a galactic-alphabet line"
        );
    }
    // Deterministic: the same synced state paints the same lines.
    let mut second = UiDrawList::new();
    screen.render(1280.0, 720.0, &mut second);
    assert_eq!(inscription(&second), first);
    // Re-rolling the offers re-rolls the riddles.
    for row in 0..vm::ENCHANT_OFFER_ROWS as i16 {
        screen.set_property(row, (row + 1) * 7);
    }
    let mut rerolled = UiDrawList::new();
    screen.render(1280.0, 720.0, &mut rerolled);
    assert_ne!(inscription(&rerolled), first);
}

#[test]
fn beacon_cells_are_the_vanilla_tier_grid() {
    let panel = UiRect::new(0, 0, 230, 219);
    let mut seen = BTreeSet::new();
    for cell in &BEACON_CELLS {
        let (x, y) = cell.origin();
        let rect = UiRect::new(
            panel.x + x,
            panel.y + y,
            vm::BEACON_CELL_W as u32,
            vm::BEACON_CELL_H as u32,
        );
        assert!(
            seen.insert((x, y)),
            "{:?} duplicates a cell origin",
            cell.power
        );
        assert!(rect.right() <= panel.right() && rect.bottom() <= panel.bottom());
        // Geometry is the shared grid, not a per-row literal.
        assert_eq!(
            cell.origin(),
            vm::beacon_cell_origin(cell.tier, cell.column)
        );
        // Pyramid tier 1..=4 and column 0..=1.
        assert!((1..=4).contains(&cell.tier));
        assert!((0..=1).contains(&cell.column));
        // Layout ids keep the historical `100 +` wire-id scheme.
        assert_eq!(
            cell.layout_id(),
            cell.power.map_or(100, |power| 101 + power.wire_id())
        );
    }
    // Every power appears exactly once and the mirror cell closes the grid.
    let powers: BTreeSet<i32> = BEACON_CELLS
        .iter()
        .filter_map(|cell| cell.power.map(BeaconPower::wire_id))
        .collect();
    assert_eq!(powers.len(), BeaconPower::ALL.len());
    assert!(BEACON_CELLS.iter().any(|cell| cell.power.is_none()));
}

#[test]
fn beacon_cells_write_the_canonical_effect_slots() {
    let mut screen = test_state(9);
    let panel = screen.panel_rect(854.0, 480.0);
    screen.set_property(0, 0);
    // Nothing is offered below the pyramid tier the cell needs.
    for cell in &BEACON_CELLS {
        let (x, y) = cell.origin();
        assert_eq!(
            screen.click_at(panel.x + x + 2, panel.y + y + 2, 854.0, 480.0),
            None
        );
    }
    assert_eq!(screen.beacon_primary, None);
    assert_eq!(screen.beacon_secondary, None);

    // At level 4 every cell resolves to its own protocol slot.
    screen.set_property(0, 4);
    for cell in &BEACON_CELLS {
        let (x, y) = cell.origin();
        assert_eq!(
            screen.click_at(panel.x + x + 2, panel.y + y + 2, 854.0, 480.0),
            None
        );
        match cell.power {
            Some(power) if !cell.secondary => assert_eq!(
                screen.beacon_primary,
                Some(power.wire_id()),
                "{:?} must write the primary slot",
                power
            ),
            Some(power) => assert_eq!(
                screen.beacon_secondary,
                Some(power.wire_id()),
                "{:?} must write the secondary slot",
                power
            ),
            None => assert_eq!(
                screen.beacon_secondary, screen.beacon_primary,
                "the mirror cell copies the chosen primary effect"
            ),
        }
    }

    // Confirm emits exactly the synced pair.
    screen.set_slot(
        0,
        UiItemStack::new(1, 1).with_namespaced_id("minecraft:iron_ingot"),
    );
    let (cx, cy, _, _) = vm::BEACON_CONFIRM_CELL;
    assert_eq!(
        screen.click_at(panel.x + cx + 1, panel.y + cy + 1, 854.0, 480.0),
        Some(WorkstationAction::SetBeacon {
            primary: screen.beacon_primary,
            secondary: screen.beacon_secondary,
        })
    );
}

#[test]
fn beacon_buttons_use_the_jar_sprites_when_the_atlas_carries_them() {
    let mut screen = test_state(9);
    screen.set_property(0, 1);
    let panel = screen.panel_rect(854.0, 480.0);
    // Only the disabled face is packed: enabled cells must fall back, the
    // gated ones must take the sprite.
    let atlas = named_widget_atlas(&["container/beacon/button_disabled"]);
    let mut list = UiDrawList::new();
    screen.render_with_atlas(854.0, 480.0, None, &atlas, &mut list);
    let sprites = sprite_rects(&list);
    for cell in &BEACON_CELLS {
        let (x, y) = cell.origin();
        let rect = UiRect::new(
            panel.x + x,
            panel.y + y,
            vm::BEACON_CELL_W as u32,
            vm::BEACON_CELL_H as u32,
        );
        assert_eq!(
            sprites.contains(&rect),
            cell.tier > 1,
            "{:?} painted the wrong face at pyramid level 1",
            cell.power
        );
    }
    // The footer keeps its vector face until the jar carries ✓/✗.
    let (cx, cy, cw, ch) = vm::BEACON_CANCEL_CELL;
    let cancel = UiRect::new(panel.x + cx, panel.y + cy, cw as u32, ch as u32);
    assert!(!sprites.contains(&cancel));
    assert!(painted_texts(&list)
        .iter()
        .any(|(text, _)| *text == tr(screen.ui_language, "X", "×")));
}

#[test]
fn beacon_power_ids_match_the_potion_facts_registry() {
    // `assets/potion_facts_1211.json` is the pinned extraction of the
    // `minecraft:mob_effect` registry; the picker's slots must be its rows.
    let path = format!(
        "{}/../assets/potion_facts_1211.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let Ok(text) = std::fs::read_to_string(&path) else {
        eprintln!("assets/potion_facts_1211.json absent (strict-public export); skipped");
        return;
    };
    let facts = megu_core::json::parse_json(&text).expect("potion facts json");
    let rows = facts
        .get("mob_effects")
        .and_then(|effects| effects.as_array())
        .expect("potion facts mob_effects");
    for power in BeaconPower::ALL {
        let row = rows
            .iter()
            .find(|row| row.get_str("id") == Some(power.vanilla_id()))
            .unwrap_or_else(|| panic!("{} is not in the registry", power.vanilla_id()));
        assert_eq!(
            row.get_i64("registry_id", -1),
            i64::from(power.wire_id()),
            "{} drifted off its protocol slot",
            power.vanilla_id()
        );
    }
}
