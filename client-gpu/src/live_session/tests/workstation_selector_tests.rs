// SPDX-License-Identifier: LGPL-3.0-or-later
//! `live_session::workstation_selector_tests` regression suite.

#![allow(unused_imports)]

use super::super::*;
use super::*;

use super::*;

fn stone_index() -> RecipeIndex {
    let mut index = RecipeIndex::new();
    for (id, body) in [
        (
            "minecraft:stone_brick_slab_from_stone_stonecutting",
            r#"{"type":"minecraft:stonecutting","ingredient":{"item":"minecraft:stone"},"result":{"count":2,"id":"minecraft:stone_brick_slab"}}"#,
        ),
        (
            "minecraft:stone_brick_stairs_from_stone_stonecutting",
            r#"{"type":"minecraft:stonecutting","ingredient":{"item":"minecraft:stone"},"result":{"count":1,"id":"minecraft:stone_brick_stairs"}}"#,
        ),
        (
            "minecraft:stone_brick_walls_from_stone_stonecutting",
            r#"{"type":"minecraft:stonecutting","ingredient":{"item":"minecraft:stone"},"result":{"count":1,"id":"minecraft:stone_brick_wall"}}"#,
        ),
        (
            "minecraft:stone_bricks_from_stone_stonecutting",
            r#"{"type":"minecraft:stonecutting","ingredient":{"item":"minecraft:stone"},"result":{"count":1,"id":"minecraft:stone_bricks"}}"#,
        ),
        (
            "minecraft:stone_slab_from_stone_stonecutting",
            r#"{"type":"minecraft:stonecutting","ingredient":{"item":"minecraft:stone"},"result":{"count":2,"id":"minecraft:stone_slab"}}"#,
        ),
        (
            "minecraft:stone_stairs_from_stone_stonecutting",
            r#"{"type":"minecraft:stonecutting","ingredient":{"item":"minecraft:stone"},"result":{"count":1,"id":"minecraft:stone_stairs"}}"#,
        ),
        (
            "minecraft:smooth_stone_from_smelting_stone",
            r#"{"type":"minecraft:smelting","ingredient":{"item":"minecraft:stone"},"result":{"id":"minecraft:smooth_stone"},"experience":0.1,"cookingtime":200}"#,
        ),
    ] {
        index
            .load_recipe_json(id, body)
            .unwrap_or_else(|| panic!("{id} loads"));
    }
    index
}

#[test]
fn stonecutter_results_follow_the_vanilla_recipe_manager_order() {
    let index = stone_index();
    assert_eq!(
        stonecutter_menu_recipes(&index, "minecraft:stone"),
        vec![
            "minecraft:stone_brick_slab".to_owned(),
            "minecraft:stone_brick_stairs".to_owned(),
            "minecraft:stone_brick_wall".to_owned(),
            "minecraft:stone_bricks".to_owned(),
            "minecraft:stone_slab".to_owned(),
            "minecraft:stone_stairs".to_owned(),
        ],
        "block description ids sort `stone_brick_*` before `stone_bricks`, and the \
             smelting recipe never appears"
    );
}

#[test]
fn stonecutter_results_clear_without_a_matching_input() {
    let index = stone_index();
    assert!(stonecutter_menu_recipes(&index, "").is_empty());
    assert!(stonecutter_menu_recipes(&index, "minecraft:dirt").is_empty());
}

#[test]
fn stonecutter_results_dedup_the_same_result_and_count() {
    let mut index = stone_index();
    index
            .load_recipe_json(
                "minecraft:stone_stairs_from_stone_stonecutting_duplicate",
                r#"{"type":"minecraft:stonecutting","ingredient":{"item":"minecraft:stone"},"result":{"count":1,"id":"minecraft:stone_stairs"}}"#,
            )
            .expect("duplicate loads");
    let recipes = stonecutter_menu_recipes(&index, "minecraft:stone");
    assert_eq!(
        recipes
            .iter()
            .filter(|name| *name == "minecraft:stone_stairs")
            .count(),
        1
    );
}

fn catalog(tags: &[(&str, &[&str])]) -> BannerPatternCatalog {
    BannerPatternCatalog {
        tags: tags
            .iter()
            .map(|(tag, members)| {
                (
                    (*tag).to_owned(),
                    members.iter().map(|name| (*name).to_owned()).collect(),
                )
            })
            .collect(),
        source: Some(PathBuf::from("test:1.21.1.jar")),
    }
}

#[test]
fn loom_patterns_follow_the_tag_document_order() {
    let catalog = catalog(&[
        ("no_item_required", &["minecraft:base", "minecraft:bricks"]),
        (
            "pattern_item/creeper",
            &["minecraft:creeper", "minecraft:skull"],
        ),
        ("pattern_item/flower", &["minecraft:flower"]),
    ]);
    assert_eq!(
        loom_selectable_patterns(&catalog, Some("minecraft:creeper_banner_pattern")),
        vec!["minecraft:creeper".to_owned(), "minecraft:skull".to_owned()]
    );
    assert_eq!(
        loom_selectable_patterns(&catalog, Some("minecraft:flower_banner_pattern")),
        vec!["minecraft:flower".to_owned()]
    );
    // An empty pattern slot offers `#minecraft:no_item_required`.
    assert_eq!(
        loom_selectable_patterns(&catalog, None),
        vec!["minecraft:base".to_owned(), "minecraft:bricks".to_owned()]
    );
    assert_eq!(
        loom_selectable_patterns(&catalog, Some("")),
        loom_selectable_patterns(&catalog, None)
    );
    // Only a `*_banner_pattern` item addresses a tag: paper resolves to
    // none, which is vanilla's `getTag(...).orElse(List.of())`.
    assert!(loom_selectable_patterns(&catalog, Some("minecraft:paper")).is_empty());
    // A pattern item whose tag the loaded packs do not define offers none.
    assert!(loom_selectable_patterns(&catalog, Some("minecraft:globe_banner_pattern")).is_empty());
}

#[test]
fn banner_pattern_tag_documents_keep_member_order() {
    assert_eq!(
        banner_pattern_tag_members(
            r#"{"values":["minecraft:creeper",{"id":"minecraft:skull","required":false},"flow"]}"#
        )
        .expect("tag document parses"),
        vec![
            "minecraft:creeper".to_owned(),
            "minecraft:skull".to_owned(),
            "minecraft:flow".to_owned(),
        ]
    );
    assert!(banner_pattern_tag_members("{}").is_none());
    assert!(banner_pattern_tag_members("not json").is_none());

    let catalog = catalog(&[
        ("pattern_item/flowers", &["#minecraft:pattern_item/kinds"]),
        (
            "pattern_item/kinds",
            &["minecraft:flower", "minecraft:cycle_a"],
        ),
        ("pattern_item/cycle_a", &["#minecraft:pattern_item/flowers"]),
    ]);
    assert_eq!(
        catalog.expanded_members("pattern_item/flowers"),
        vec![
            "minecraft:flower".to_owned(),
            "minecraft:cycle_a".to_owned()
        ],
        "a nested tag expands in place and a cycle terminates"
    );
    assert!(catalog.is_loaded());
    assert_eq!(catalog.source(), Some(Path::new("test:1.21.1.jar")));
    assert!(!BannerPatternCatalog::default().is_loaded());
    assert!(BannerPatternCatalog::default()
        .expanded_members("no_item_required")
        .is_empty());
}

#[test]
fn banner_pattern_loader_reports_missing_and_malformed_entries() {
    use crate::live_session::data::banner::{
        load_banner_pattern_catalog_with_warning, parse_banner_pattern_entries,
    };
    let (empty, warn) = load_banner_pattern_catalog_with_warning(None);
    assert!(!empty.is_loaded());
    assert!(warn.is_some());

    let missing_jar = Path::new("/nonexistent/megu-missing-1.21.1.jar");
    let (missing, warn) = load_banner_pattern_catalog_with_warning(Some(missing_jar));
    assert!(!missing.is_loaded());
    assert!(warn.is_some());

    let entries = vec![
        crate::vanilla_jar::JarEntry {
            name: "data/minecraft/tags/banner_pattern/no_item_required.json".to_owned(),
            bytes: br#"{"values":["minecraft:base"]}"#.to_vec(),
        },
        crate::vanilla_jar::JarEntry {
            name: "data/minecraft/tags/banner_pattern/bad_json.json".to_owned(),
            bytes: b"{not valid".to_vec(),
        },
        crate::vanilla_jar::JarEntry {
            name: "data/minecraft/tags/banner_pattern/bad_utf8.json".to_owned(),
            bytes: vec![0xff, 0xfe],
        },
    ];
    let (parsed, bad) = parse_banner_pattern_entries(Path::new("test:1.21.1.jar"), &entries);
    assert_eq!(
        parsed.expanded_members("no_item_required"),
        vec!["minecraft:base".to_owned()]
    );
    assert_eq!(
        bad,
        vec![
            "bad_json (invalid JSON)".to_owned(),
            "bad_utf8 (non-UTF-8)".to_owned()
        ]
    );
}

#[test]
fn bob_view_offsets_match_the_vanilla_bob_view_formula() {
    /// Field-wise comparison, so the assertion is about the formula and not
    /// about float bit equality.
    fn assert_offsets(left: ViewBobOffsets, right: ViewBobOffsets) {
        assert!(
            (left.sway_x - right.sway_x).abs() < 1.0e-6,
            "{left:?} vs {right:?}"
        );
        assert!(
            (left.bounce_y - right.bounce_y).abs() < 1.0e-6,
            "{left:?} vs {right:?}"
        );
        assert!(
            (left.roll_deg - right.roll_deg).abs() < 1.0e-6,
            "{left:?} vs {right:?}"
        );
        assert!(
            (left.pitch_deg - right.pitch_deg).abs() < 1.0e-6,
            "{left:?} vs {right:?}"
        );
    }

    assert!(bob_view_offsets(0.0, 0.0).is_rest());
    // Vanilla clamps the stride amplitude to `0.1`: a faster stride than
    // the cap produces the identical offsets.
    assert_offsets(bob_view_offsets(0.25, 4.0), bob_view_offsets(0.25, 0.1));
    assert!(
        bob_view_offsets(0.25, -1.0).is_rest(),
        "a negative stride is no bob"
    );
    // A quarter block walked is half a stride: every axis is at its
    // extremum, and `|cos|` makes the bounce negative.
    let offsets = bob_view_offsets(0.25, 0.1);
    let phase = -0.25 * std::f32::consts::PI;
    assert!((offsets.sway_x - phase.sin() * 0.1 * 0.5).abs() < 1.0e-6);
    assert!((offsets.bounce_y + (phase.cos() * 0.1).abs()).abs() < 1.0e-6);
    assert!((offsets.roll_deg - phase.sin() * 0.1 * 3.0).abs() < 1.0e-6);
    assert!((offsets.pitch_deg - (phase - 0.2).cos().abs() * 0.1 * 5.0).abs() < 1.0e-6);
    assert!(offsets.sway_x < 0.0 && offsets.roll_deg < 0.0);
    assert!(offsets.bounce_y < 0.0 && offsets.pitch_deg > 0.0);
    // Garbage never reaches the pose stack.
    assert!(bob_view_offsets(f32::NAN, f32::NAN).is_rest());
    assert!(bob_view_offsets(1.0, f32::INFINITY).is_rest());
}

#[test]
fn walk_bob_facts_advance_and_reset_with_the_physics_ticks() {
    let mut live = LiveSession::offline_with_null_audio();
    assert!(live.view_bob().camera.is_rest());
    // `LivingEntity.aiStep` only chases the walk speed while the player
    // stands on ground: a walking tick, not a falling one.
    live.physics_state.on_ground = true;
    live.advance_walk_bob_facts(0.2);
    // `Entity.walkDist += 0.6 · distance`; `strideDistance` chases the
    // `min(0.1, distance)` cap at 0.4 per tick.
    assert!((live.walk_distance - 0.12).abs() < 1.0e-6);
    assert!((live.stride_distance - 0.04).abs() < 1.0e-6);
    // The render frame reads the interpolated pair, so a tick boundary has
    // to reach `prev_*` before the next frame can see it.
    live.snapshot_physics_pose();
    let bob = live.view_bob();
    assert!(!bob.camera.is_rest(), "a walking player bobs the camera");
    assert!(bob.camera.roll_deg.abs() > 1.0e-3);
    live.reset_physics_interpolation();
    assert!(live.view_bob().camera.is_rest());
    assert_eq!(live.walk_distance, 0.0);
    assert_eq!(live.stride_distance, 0.0);
    // A non-finite delta never poisons the pose.
    live.advance_walk_bob_facts(f32::NAN);
    assert_eq!(live.walk_distance, 0.0);
}
