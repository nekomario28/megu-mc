// SPDX-License-Identifier: LGPL-3.0-or-later
//! Per-item use duration: the pinned artifact's rows, and the hand path that
//! consumes them.
//!
//! The durations are not constants of this client: they are the derived
//! `item_use` rows of the pinned graphics-facts artifact, so honey bottle is 40
//! ticks where an apple is 32 and dried kelp is 16. `megu_client::visual_facts`
//! is that artifact's only reader, and these tests go through it — the fixture
//! below is a whole document because the reader validates the file as one, not
//! because the hand needs the other sections.
//!
//! The production seam is `LiveSession::adopt_installed_item_use_facts` ->
//! `FirstPersonViewmodel` -> `viewmodel_transform_chain`; the session-level
//! tests pin that path with the fixture attached, and prove it reports and draws
//! per-item timing rather than one shared window.

use megu_client::visual_facts::{UseAnim, VisualFacts};
use megu_client_gpu::live_session::LiveSession;
use megu_client_gpu::renderer::{FirstPersonUseKind, FirstPersonViewmodel};
use megu_client_gpu::viewmodel_pass::{viewmodel_transform_chain, ArmModel, HandTransformOp};

/// The two sections this test is about, shaped exactly like the generator's
/// output: the food defaults it derived, the crossbow block, one row per
/// hand-relevant item, and the Quick Charge effect the jar's datapack ships.
/// `apple`/`dried_kelp` are the two food defaults with the artifact's own
/// `trunc(eat_seconds * 20)` rule applied; `crossbow` is its charge duration
/// plus the tail.
const ITEM_USE: &str = r#"
  "item_use": {
    "food": {"default_eat_seconds": 1.6, "fast_eat_seconds": 0.8,
             "ticks": "trunc(eat_seconds * 20)"},
    "crossbow": {"charge_seconds": 1.25, "charge_ticks": 25,
                 "use_duration_extra_ticks": 3},
    "entries": [
      {"id": "minecraft:apple", "use_ticks": 32, "use_anim": "EAT",
       "source": "Item.getUseDuration: minecraft:food eat_seconds=1.6 -> (int) (1.6 * 20)"},
      {"id": "minecraft:bread", "use_ticks": 32, "use_anim": "EAT",
       "source": "Item.getUseDuration: minecraft:food eat_seconds=1.6 -> (int) (1.6 * 20)"},
      {"id": "minecraft:crossbow", "use_ticks": 28, "use_anim": "CROSSBOW",
       "source": "CrossbowItem.getUseDuration -> getChargeDuration + 3; floor(1.25 * 20.0) = 25"},
      {"id": "minecraft:dried_kelp", "use_ticks": 16, "use_anim": "EAT",
       "source": "Item.getUseDuration: minecraft:food eat_seconds=0.8 -> (int) (0.8 * 20)"},
      {"id": "minecraft:honey_bottle", "use_ticks": 40, "use_anim": "DRINK",
       "source": "HoneyBottleItem.getUseDuration -> 40"},
      {"id": "minecraft:potion", "use_ticks": 32, "use_anim": "DRINK",
       "source": "PotionItem.getUseDuration -> 32"}
    ],
    "stack_dependent": [
      {"id": "minecraft:goat_horn", "use_anim": "TOOT_HORN",
       "source": "InstrumentItem.getUseDuration reads the stack's component data and defaults to 0 when it is absent"}
    ]
  },
  "crossbow_charge_enchantments": [
    {"enchantment": "minecraft:quick_charge",
     "effect": "minecraft:crossbow_charge_time",
     "operation": "minecraft:add",
     "value_type": "minecraft:linear",
     "base": -0.25,
     "per_level_above_first": -0.25,
     "max_level": 3}
  ]"#;

/// The sections this file does not assert, present because the reader requires
/// the whole document: 16 dyes in declaration order, one effect, one dyed bed
/// and shulker sheet, the 16 wire colours `RedStoneWireBlock.getColorForPower`
/// produces (self-checked on load), and one `BlockColors` registration.
const REMAINING_SECTIONS: &str = r##",
  "dyes": {"order": [], "entries": [
    {"id":0,"name":"sentry0","sRGB":"#000000"},
    {"id":1,"name":"sentry1","sRGB":"#000000"},
    {"id":2,"name":"sentry2","sRGB":"#000000"},
    {"id":3,"name":"sentry3","sRGB":"#000000"},
    {"id":4,"name":"sentry4","sRGB":"#000000"},
    {"id":5,"name":"sentry5","sRGB":"#000000"},
    {"id":6,"name":"sentry6","sRGB":"#000000"},
    {"id":7,"name":"sentry7","sRGB":"#000000"},
    {"id":8,"name":"sentry8","sRGB":"#000000"},
    {"id":9,"name":"sentry9","sRGB":"#000000"},
    {"id":10,"name":"sentry10","sRGB":"#000000"},
    {"id":11,"name":"sentry11","sRGB":"#000000"},
    {"id":12,"name":"sentry12","sRGB":"#000000"},
    {"id":13,"name":"sentry13","sRGB":"#000000"},
    {"id":14,"name":"sentry14","sRGB":"#000000"},
    {"id":15,"name":"sentry15","sRGB":"#000000"}
  ]},
  "mob_effects": {"entries": [
    {"id": "speed", "sprite": "sentry_sprite", "category": "BENEFICIAL", "rgb": "#000000"}
  ]},
  "dyed_entity_textures": {
    "bed": {"pattern": "entity/bed/{dye}", "by_dye": {"sentry0": "entity/bed/sentry0"}},
    "shulker": {"pattern": "entity/shulker/shulker_{dye}",
                "by_dye": {"sentry0": "entity/shulker/shulker_sentry0"}}
  },
  "redstone_wire_tint": {"rgb": [
    "#4C0000", "#700000", "#7A0000", "#840000", "#8E0000", "#990000", "#A30000",
    "#AD0000", "#B70000", "#C10000", "#CC0000", "#D60000", "#E00000", "#EA0600",
    "#F41B00", "#FF3200"
  ]},
  "block_tint_providers": [
    {"blocks": ["sentry_grass"], "kinds": ["grass"], "constants": [],
     "tint_index_gate": false, "returns_missing": false}
  ],
  "model_materials": {"sentry_fire_0": {"atlas": "sentry:atlas", "sprite": "sentry/fire_0"}},
  "firework": {"shapes": [
    {"id": 0, "name": "small_ball", "spawn": "ball", "radius": 0.25, "steps": 2}
  ]},"##;

/// A whole artifact document with the two sections above, and the pinned header
/// the reader demands.
fn artifact() -> String {
    format!(
        r#"{{"format":{format},"minecraft":"{minecraft}","jar_sha1":"{jar_sha1}",
  "generated_by":"{generator}","extractor_version":{extractor_version},
  "derivation":{{"dyes":"bytecode","mob_effects":"bytecode",
  "dyed_entity_textures":"resource","redstone_wire_tint":"bytecode",
  "block_tint_providers":"bytecode","item_use":"bytecode",
  "crossbow_charge_enchantments":"resource",
  "model_materials":"bytecode","firework":"bytecode"}}{remaining}{item_use}}}"#,
        format = megu_client::visual_facts::SUPPORTED_FORMAT,
        minecraft = megu_client::visual_facts::MINECRAFT,
        jar_sha1 = megu_client::visual_facts::CLIENT_JAR_SHA1,
        generator = megu_client::visual_facts::GENERATOR,
        extractor_version = megu_client::visual_facts::SUPPORTED_EXTRACTOR_VERSION,
        remaining = REMAINING_SECTIONS,
        item_use = ITEM_USE
    )
}

/// The fixture's facts, at the `'static` lifetime the session seam takes.
///
/// Leaking is the test's own business: production reads the process-wide value,
/// which [`VisualFacts`] already leaks once per process.
fn facts() -> &'static VisualFacts {
    Box::leak(Box::new(
        VisualFacts::parse(&artifact(), std::path::Path::new("fixture.json"))
            .expect("fixture artifact parses"),
    ))
}

/// A session with the fixture facts attached and `item` held in slot 0.
fn session_using(item: &str) -> (LiveSession, FirstPersonViewmodel) {
    let mut live = LiveSession::offline_with_null_audio();
    live.attach_item_use_facts(facts().item_use());
    live.hud.hotbar[0] = Some(item.to_owned());
    live.begin_item_use(LiveSession::MAIN_HAND, false);
    let vm = live.first_person_viewmodel(true, (0.0, 0.0));
    (live, vm)
}

fn chain(vm: &FirstPersonViewmodel) -> Vec<HandTransformOp> {
    viewmodel_transform_chain(vm, ArmModel::Wide).ops().to_vec()
}

#[test]
fn artifact_rows_are_per_item_facts() {
    let item_use = facts().item_use();
    assert_eq!(item_use.use_duration_ticks("minecraft:apple"), Some(32.0));
    assert_eq!(
        item_use.use_duration_ticks("minecraft:dried_kelp"),
        Some(16.0)
    );
    assert_eq!(
        item_use.use_duration_ticks("minecraft:honey_bottle"),
        Some(40.0)
    );
    assert_eq!(item_use.use_duration_ticks("minecraft:potion"), Some(32.0));
    // The honey bottle's own override beats its food's `eat_seconds`: its food
    // would give `trunc(1.6 * 20) = 32`, exactly what an apple reports.
    assert_ne!(
        item_use.use_duration_ticks("minecraft:honey_bottle"),
        Some(item_use.food().ticks(false) as f32)
    );
    // `fast()` food is a different duration from the default one, from the same
    // rule rather than a second constant.
    assert_eq!(
        item_use.use_duration_ticks("minecraft:dried_kelp"),
        Some(item_use.food().ticks(true) as f32)
    );
    assert_eq!(item_use.food().ticks(false), 32);
    assert_eq!(item_use.food().ticks(true), 16);
    assert_eq!(item_use.use_anim("minecraft:honey_bottle"), UseAnim::Drink);
    assert_eq!(item_use.use_anim("minecraft:apple"), UseAnim::Eat);
    // An item with no duration is absent, and reads as unresolved rather than 0.
    assert_eq!(item_use.use_duration_ticks("minecraft:stick"), None);
    assert_eq!(item_use.use_anim("minecraft:stick"), UseAnim::None);
    // The goat horn's duration is the stack's instrument component, so the
    // artifact names it instead of inventing a tick count.
    assert_eq!(item_use.use_duration_ticks("minecraft:goat_horn"), None);
    assert!(item_use.is_stack_dependent("minecraft:goat_horn"));
    assert_eq!(
        item_use.stack_dependent(),
        ["minecraft:goat_horn".to_owned()]
    );
    // Every row keeps the derivation that produced its tick count.
    for id in [
        "minecraft:apple",
        "minecraft:honey_bottle",
        "minecraft:crossbow",
    ] {
        assert!(
            !item_use.get(id).expect(id).source.is_empty(),
            "{id} must carry its source"
        );
    }
}

#[test]
fn artifact_header_drift_fails_closed() {
    for (needle, replacement) in [
        (
            "30c73b1c5da787909b2f73340419fdf13b9def88",
            "30c73b1c5da787909b2f73340419fdf13b9def89",
        ),
        ("\"extractor_version\":4", "\"extractor_version\":1"),
        ("\"minecraft\":\"1.21.1\"", "\"minecraft\":\"1.21.2\""),
    ] {
        let tampered = artifact().replace(needle, replacement);
        assert_ne!(tampered, artifact(), "fixture has no {needle}");
        let error = VisualFacts::parse(&tampered, std::path::Path::new("x"))
            .expect_err("drifted header must fail");
        let message = error.to_string();
        assert!(
            message.contains("30c73b1c")
                || message.contains("extractor_version")
                || message.contains("minecraft"),
            "unexpected error: {message}"
        );
    }
    for (needle, replacement, expected) in [
        // Vanilla's default is 0, so a row is a positive duration or no row.
        ("\"use_ticks\": 32", "\"use_ticks\": 0", "non-positive"),
        (
            "\"use_anim\": \"EAT\"",
            "\"use_anim\": \"CHEW\"",
            "use_anim",
        ),
    ] {
        let tampered = artifact().replace(needle, replacement);
        assert_ne!(tampered, artifact(), "fixture has no {needle}");
        let error = VisualFacts::parse(&tampered, std::path::Path::new("x"))
            .expect_err("a hand-edited row must fail");
        assert!(
            error.to_string().contains(expected),
            "unexpected error: {error}"
        );
    }
}

#[test]
fn crossbow_charge_time_comes_from_the_enchantment_rows() {
    let item_use = facts().item_use();
    // Unenchanted: `Mth.floor(1.25 * 20)`.
    assert_eq!(item_use.crossbow_charge_ticks(), 25.0);
    assert_eq!(item_use.crossbow_charge_ticks_for(0), 25.0);
    // Quick Charge's `linear(base=-0.25, per_level_above_first=-0.25)`.
    assert_eq!(item_use.crossbow_charge_ticks_for(1), 20.0);
    assert_eq!(item_use.crossbow_charge_ticks_for(2), 15.0);
    assert_eq!(item_use.crossbow_charge_ticks_for(3), 10.0);
    // `max_level` clamps, so an impossible level cannot go negative.
    assert_eq!(item_use.crossbow_charge_ticks_for(9), 10.0);
    assert_eq!(item_use.charge_time_reductions().len(), 1);
    assert_eq!(
        item_use.charge_time_reductions()[0].enchantment,
        "minecraft:quick_charge"
    );
}

#[test]
fn session_reports_the_used_stacks_own_duration() {
    // A food and a drink: the two branches that divide by this value.
    for (item, kind, ticks) in [
        ("minecraft:apple", FirstPersonUseKind::Eat, 32.0),
        ("minecraft:honey_bottle", FirstPersonUseKind::Drink, 40.0),
    ] {
        let (mut live, vm) = session_using(item);
        assert_eq!(vm.held_item_name.as_deref(), Some(item));
        assert_eq!(vm.using_kind, kind, "{item}");
        assert_eq!(vm.use_duration_ticks, ticks, "{item}");
        assert_eq!(vm.use_ticks, 0.0, "{item} has not consumed anything yet");
        live.release_item_use();
        assert_eq!(
            live.first_person_viewmodel(true, (0.0, 0.0))
                .use_duration_ticks,
            0.0,
            "{item} stops reporting a duration once the use is released"
        );
    }

    // The pose kind is item data too (audit HP-5): dried kelp is not a food any
    // name list could have guessed from, but its artifact row says `EAT`, so the
    // chew pose runs for it at its own 16 ticks instead of not at all.
    let (mut live, vm) = session_using("minecraft:dried_kelp");
    assert_eq!(vm.using_kind, FirstPersonUseKind::Eat);
    assert_eq!(vm.use_duration_ticks, 16.0);
    live.release_item_use();

    // No facts attached and no component on the stack: nothing on either owner
    // says the item is edible, so there is no pose and the duration stays
    // unresolved rather than a guessed 32. The food component is what answers
    // instead, in `food_component_and_artifact_split_the_use_pose`.
    let mut bare = LiveSession::offline_with_null_audio();
    bare.hud.hotbar[0] = Some("minecraft:apple".to_owned());
    bare.begin_item_use(LiveSession::MAIN_HAND, false);
    let vm = bare.first_person_viewmodel(true, (0.0, 0.0));
    assert_eq!(vm.using_kind, FirstPersonUseKind::None);
    assert_eq!(
        vm.use_duration_ticks, 0.0,
        "no artifact means no invented duration"
    );
    assert!(bare.item_use_facts().is_none());

    bare.hud.hotbar[0] = Some("minecraft:dried_kelp".to_owned());
    bare.begin_item_use(LiveSession::MAIN_HAND, false);
    let kelp = bare.first_person_viewmodel(true, (0.0, 0.0));
    assert_eq!(kelp.using_kind, FirstPersonUseKind::None);
    assert_eq!(kelp.use_duration_ticks, 0.0);
    bare.release_item_use();
}

/// `Item.getUseAnimation`'s two layers, each on its own owner: the artifact
/// names the item class and its prototype's `minecraft:food` presence, and the
/// stack's protocol-767 patch overrides the prototype. No branch reads an item
/// name, so a modded consumable classifies by the component it ships.
#[test]
fn food_component_and_artifact_split_the_use_pose() {
    use megu_client::protocol::{ItemComponentPatch, ItemStackComponents};
    use megu_proto::item_components::{Food, VerifiedComponent};

    // The component's own encoded payload, from the verified 767 shape.
    let food = || {
        VerifiedComponent::Food(Food {
            nutrition: 4,
            saturation: 1.2,
            can_always_eat: false,
            seconds_to_eat: 1.6,
            converts_to: None,
            effects: Vec::new(),
        })
        .to_raw()
        .expect("a FoodProperties payload encodes")
    };
    let stack = |removed: bool| {
        let mut components = ItemStackComponents {
            count: 1,
            item_id: megu_proto::item_id_by_name("minecraft:stick")
                .expect("the pinned item table knows stick") as i32,
            added: Vec::new(),
            removed: Vec::new(),
        };
        if removed {
            components.removed = vec![megu_proto::component_ids::FOOD as i32];
        } else {
            let raw = food();
            components.added = vec![ItemComponentPatch {
                type_id: raw.type_id as i32,
                data: raw.data,
            }];
        }
        components
    };

    // The artifact alone: `apple` and `dried_kelp` are edible because their rows
    // say `EAT`, with no component anywhere on the stack.
    for item in ["minecraft:apple", "minecraft:dried_kelp"] {
        let (mut live, vm) = session_using(item);
        assert_eq!(vm.using_kind, FirstPersonUseKind::Eat, "{item}");
        live.release_item_use();
    }

    // A modded consumable with no artifact row: the component is the only fact
    // in the session, and it is enough.
    let mut live = LiveSession::offline_with_null_audio();
    assert!(live.item_use_facts().is_none());
    live.hud.hotbar[0] = Some("testmod:trail_mix".to_owned());
    live.player_inventory.insert(36, stack(false));
    live.begin_item_use(LiveSession::MAIN_HAND, false);
    assert_eq!(
        live.first_person_viewmodel(true, (0.0, 0.0)).using_kind,
        FirstPersonUseKind::Eat,
        "the stack's own food component is the modded item's fact"
    );
    live.release_item_use();

    // The same name with the artifact attached but no component is not edible:
    // no row describes it and its prototype carries no food.
    live.attach_item_use_facts(facts().item_use());
    live.player_inventory.remove(&36);
    live.begin_item_use(LiveSession::MAIN_HAND, false);
    assert_eq!(
        live.first_person_viewmodel(true, (0.0, 0.0)).using_kind,
        FirstPersonUseKind::None
    );
    live.release_item_use();

    // The patch's `removed` list vetoes the prototype the `EAT` row describes,
    // so an apple that had its food component stripped is not edible.
    live.hud.hotbar[0] = Some("minecraft:apple".to_owned());
    live.player_inventory.insert(36, stack(true));
    live.begin_item_use(LiveSession::MAIN_HAND, false);
    assert_eq!(
        live.first_person_viewmodel(true, (0.0, 0.0)).using_kind,
        FirstPersonUseKind::None,
        "a removed food component vetoes the artifact's prototype row"
    );
    live.release_item_use();

    // The same stack with the component back is edible again: the veto and the
    // permission both come from the patch, never from the item name.
    live.player_inventory.insert(36, stack(false));
    live.begin_item_use(LiveSession::MAIN_HAND, false);
    assert_eq!(
        live.first_person_viewmodel(true, (0.0, 0.0)).using_kind,
        FirstPersonUseKind::Eat
    );
    live.release_item_use();
}

#[test]
fn chew_window_is_the_items_own_duration() {
    // Eight elapsed ticks is 8/32 = 0.25 of an apple use (remaining fraction
    // 0.75, inside the `fraction < 0.8` jiggle window) and 8/40 = 0.2 of a
    // honey bottle use (remaining fraction 0.8, at the edge). The same clock
    // therefore puts the two consumables on different vanilla poses, which
    // the per-item timing is what the old shared 1.6 s window could not express.
    let (mut apple, mut apple_vm) = session_using("minecraft:apple");
    apple.tick_item_use(0.4);
    apple_vm.use_ticks = apple.first_person_viewmodel(true, (0.0, 0.0)).use_ticks;
    apple_vm.use_duration_ticks = 32.0;
    let apple_ops = chain(&apple_vm);
    apple.release_item_use();

    let (mut honey, mut honey_vm) = session_using("minecraft:honey_bottle");
    honey.tick_item_use(0.4);
    honey_vm.use_ticks = honey.first_person_viewmodel(true, (0.0, 0.0)).use_ticks;
    honey_vm.use_duration_ticks = 40.0;
    let honey_ops = chain(&honey_vm);
    honey.release_item_use();

    assert_eq!(apple_vm.use_ticks, 8.0);
    assert_eq!(honey_vm.use_ticks, 8.0);
    // `applyEatOrDrinkTransform`'s `|cos(remaining / 4 * PI)| * 0.1` jiggle is
    // the crossing term: it is pushed for the apple and not for the honey.
    let jiggle = HandTransformOp::Translate([0.0, 0.1, 0.0]);
    assert!(
        apple_ops.contains(&jiggle),
        "apple at 0.75 remaining is inside the jiggle window: {apple_ops:?}"
    );
    assert!(
        !honey_ops.contains(&jiggle),
        "honey bottle at 0.8 remaining is outside it: {honey_ops:?}"
    );
    assert_eq!(apple_ops.len(), honey_ops.len() + 1);

    // At the same clock the two arms are also rotated by different amounts,
    // because the jiggle exponent is driven by each item's own fraction.
    let rotated = |ops: &[HandTransformOp]| -> Vec<HandTransformOp> {
        ops.iter()
            .filter(|op| {
                matches!(
                    op,
                    HandTransformOp::RotateY(_)
                        | HandTransformOp::RotateX(_)
                        | HandTransformOp::RotateZ(_)
                )
            })
            .copied()
            .collect()
    };
    assert_ne!(rotated(&apple_ops), rotated(&honey_ops));

    // The pass reads the duration, not a constant: the same snapshot with the
    // duration removed draws the arm at rest.
    let mut unresolved = apple_vm.clone();
    unresolved.use_duration_ticks = 0.0;
    assert!(
        chain(&unresolved).len() < apple_ops.len(),
        "an unresolved duration must not draw a chew pose"
    );
}

/// The generator's real output, when this checkout has run it, must agree with
/// the rows above. A checkout without the local artifact prints why and moves
/// on: the tracked half of the contract is the pin, which
/// `tests/vanilla_graphics_facts_test.py` verifies against the pinned jar.
#[test]
fn generated_artifact_matches_the_pinned_rows() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../assets/vanilla_graphics_facts_1211.json");
    let Ok(facts) = VisualFacts::load(&path) else {
        eprintln!(
            "skipped: {} is a local generator output (run \
             tools/vanilla_graphics_facts.py --write)",
            path.display()
        );
        return;
    };
    let item_use = facts.item_use();
    assert_eq!(item_use.use_duration_ticks("minecraft:apple"), Some(32.0));
    assert_eq!(
        item_use.use_duration_ticks("minecraft:dried_kelp"),
        Some(16.0)
    );
    assert_eq!(
        item_use.use_duration_ticks("minecraft:honey_bottle"),
        Some(40.0)
    );
    assert_eq!(item_use.use_duration_ticks("minecraft:potion"), Some(32.0));
    assert_eq!(
        item_use.use_duration_ticks("minecraft:milk_bucket"),
        Some(32.0)
    );
    assert_eq!(item_use.use_anim("minecraft:honey_bottle"), UseAnim::Drink);
    assert_eq!(item_use.use_anim("minecraft:apple"), UseAnim::Eat);
    // The crossbow's `getUseDuration` is its charge duration plus the tail, and
    // the artifact's own charge block carries both terms.
    assert_eq!(
        item_use.use_duration_ticks("minecraft:crossbow"),
        Some(28.0)
    );
    assert_eq!(item_use.crossbow_charge_ticks(), 25.0);
    assert_eq!(item_use.crossbow_use_extra_ticks(), 3.0);
    assert_eq!(item_use.crossbow_charge_ticks_for(0), 25.0);
    assert_eq!(item_use.crossbow_charge_ticks_for(3), 10.0);
    // The one item vanilla answers from stack data is named, not given a value.
    assert!(item_use.is_stack_dependent("minecraft:goat_horn"));
    assert_eq!(item_use.use_duration_ticks("minecraft:goat_horn"), None);
    // Every row is a positive duration with a stated derivation and a vanilla
    // use animation.
    assert!(item_use.len() >= 40, "{} rows", item_use.len());
    assert!(!item_use.is_empty());
}
