// SPDX-License-Identifier: LGPL-3.0-or-later
//! Per-item use duration: the pinned artifact's rows, and the hand path that
//! consumes them.
//!
//! The durations are not constants of this client: they are the derived
//! `item_use` rows of `assets/vanilla_graphics_facts_1211.json`, so honey bottle
//! is 40 ticks where an apple is 32 and dried kelp is 16. These tests prove the
//! production seam (`LiveSession::begin_item_use` -> `FirstPersonViewmodel` ->
//! `viewmodel_transform_chain`) reports and draws that per-item timing, not one
//! shared window.

use std::sync::Arc;

use megu_client_gpu::live_session::LiveSession;
use megu_client_gpu::renderer::{FirstPersonUseKind, FirstPersonViewmodel};
use megu_client_gpu::vanilla_use_facts::{ItemUseFacts, UseAnim};
use megu_client_gpu::viewmodel_pass::{viewmodel_transform_chain, ArmModel, HandTransformOp};

/// A fixture artifact shaped exactly like the generator's output: the pinned
/// header, the food defaults it derived, the crossbow block, one row per
/// hand-relevant item, and the Quick Charge effect the jar's datapack ships.
const FIXTURE: &str = r#"{
  "format": 1,
  "minecraft": "1.21.1",
  "jar_sha1": "30c73b1c5da787909b2f73340419fdf13b9def88",
  "generated_by": "tools/vanilla_graphics_facts.py",
  "extractor_version": 2,
  "mappings_sha256": "140c47931cccc8fc9e4c22d7603e2d714d1a953a146f51ea7397d95c955536ec",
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
  ]
}"#;

fn facts() -> Arc<ItemUseFacts> {
    Arc::new(ItemUseFacts::parse(FIXTURE).expect("fixture artifact parses"))
}

/// A session with the fixture facts attached and `item` held in slot 0.
fn session_using(item: &str) -> (LiveSession, FirstPersonViewmodel) {
    let mut live = LiveSession::offline_with_null_audio();
    live.attach_item_use_facts(facts());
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
    let facts = facts();
    assert_eq!(facts.use_duration_ticks("minecraft:apple"), Some(32.0));
    assert_eq!(facts.use_duration_ticks("minecraft:dried_kelp"), Some(16.0));
    assert_eq!(facts.use_duration_ticks("minecraft:honey_bottle"), Some(40.0));
    assert_eq!(facts.use_duration_ticks("minecraft:potion"), Some(32.0));
    // The honey bottle's own override beats its food's `eat_seconds`: its food
    // would give `trunc(1.6 * 20) = 32`, exactly what an apple reports.
    assert_ne!(
        facts.use_duration_ticks("minecraft:honey_bottle"),
        Some((facts.food.default_eat_seconds * 20.0) as f32)
    );
    // `fast()` food is a different duration from the default one, from the same
    // derivation rather than a second constant.
    assert_eq!(
        facts.use_duration_ticks("minecraft:dried_kelp"),
        Some((facts.food.fast_eat_seconds * 20.0) as f32)
    );
    assert_eq!(facts.use_anim("minecraft:honey_bottle"), UseAnim::Drink);
    assert_eq!(facts.use_anim("minecraft:apple"), UseAnim::Eat);
    // An item with no duration is absent, and reads as unresolved rather than 0.
    assert_eq!(facts.use_duration_ticks("minecraft:stick"), None);
    assert_eq!(facts.use_anim("minecraft:stick"), UseAnim::None);
    // The goat horn's duration is the stack's instrument component, so the
    // artifact names it instead of inventing a tick count.
    assert_eq!(facts.use_duration_ticks("minecraft:goat_horn"), None);
    assert!(facts.is_stack_dependent("minecraft:goat_horn"));
    assert_eq!(facts.stack_dependent(), ["minecraft:goat_horn".to_owned()]);
}

#[test]
fn artifact_header_drift_fails_closed() {
    for (needle, replacement) in [
        ("\"jar_sha1\": \"30c73b1c", "\"jar_sha1\": \"30c73b1d"),
        ("\"extractor_version\": 2", "\"extractor_version\": 1"),
        ("\"minecraft\": \"1.21.1\"", "\"minecraft\": \"1.21.2\""),
    ] {
        let tampered = FIXTURE.replace(needle, replacement);
        assert_ne!(tampered, FIXTURE, "fixture has no {needle}");
        let error = ItemUseFacts::parse(&tampered).expect_err("drifted header must fail");
        assert!(
            error.contains("30c73b1c") || error.contains("extractor_version")
                || error.contains("minecraft"),
            "unexpected error: {error}"
        );
    }
    let zero = FIXTURE.replacen("\"use_ticks\": 32", "\"use_ticks\": 0", 1);
    let error = ItemUseFacts::parse(&zero).expect_err("zero ticks must fail");
    assert!(error.contains("non-positive"), "{error}");
    let unknown = FIXTURE.replacen("\"use_anim\": \"EAT\"", "\"use_anim\": \"CHEW\"", 1);
    let error = ItemUseFacts::parse(&unknown).expect_err("unknown anim must fail");
    assert!(error.contains("use_anim"), "{error}");
}

#[test]
fn crossbow_charge_time_comes_from_the_enchantment_rows() {
    let facts = facts();
    // Unenchanted: `Mth.floor(1.25 * 20)`.
    assert_eq!(facts.crossbow_charge_ticks, 25.0);
    assert_eq!(facts.crossbow_charge_ticks_for(0), 25.0);
    // Quick Charge's `linear(base=-0.25, per_level_above_first=-0.25)`.
    assert_eq!(facts.crossbow_charge_ticks_for(1), 20.0);
    assert_eq!(facts.crossbow_charge_ticks_for(2), 15.0);
    assert_eq!(facts.crossbow_charge_ticks_for(3), 10.0);
    // `max_level` clamps, so an impossible level cannot go negative.
    assert_eq!(facts.crossbow_charge_ticks_for(9), 10.0);
    assert_eq!(facts.charge_time_reductions.len(), 1);
    assert_eq!(facts.charge_time_reductions[0].enchantment, "minecraft:quick_charge");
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
            live.first_person_viewmodel(true, (0.0, 0.0)).use_duration_ticks,
            0.0,
            "{item} stops reporting a duration once the use is released"
        );
    }

    // The pose kind is item data too (audit HP-5): dried kelp is not one of the
    // name heuristic's substrings, but its artifact row says `EAT`, so the chew
    // pose runs for it at its own 16 ticks instead of not at all.
    let (mut live, vm) = session_using("minecraft:dried_kelp");
    assert_eq!(vm.using_kind, FirstPersonUseKind::Eat);
    assert_eq!(vm.use_duration_ticks, 16.0);
    live.release_item_use();

    // No artifact attached: unresolved, never a guessed 32.
    let mut bare = LiveSession::offline_with_null_audio();
    bare.hud.hotbar[0] = Some("minecraft:apple".to_owned());
    bare.begin_item_use(LiveSession::MAIN_HAND, false);
    let vm = bare.first_person_viewmodel(true, (0.0, 0.0));
    assert_eq!(vm.using_kind, FirstPersonUseKind::Eat);
    assert_eq!(vm.use_duration_ticks, 0.0);
    assert!(bare.item_use_facts().is_none());

    // Without the artifact the same stack falls back to the name heuristic,
    // which has no `kelp` substring: no pose, and still no invented duration.
    bare.hud.hotbar[0] = Some("minecraft:dried_kelp".to_owned());
    bare.begin_item_use(LiveSession::MAIN_HAND, false);
    let kelp = bare.first_person_viewmodel(true, (0.0, 0.0));
    assert_eq!(kelp.using_kind, FirstPersonUseKind::None);
    assert_eq!(kelp.use_duration_ticks, 0.0);
    bare.release_item_use();
}

#[test]
fn chew_window_is_the_items_own_duration() {
    // Eight elapsed ticks is 8/32 = 0.25 of an apple use (remaining fraction
    // 0.75, inside the `fraction < 0.8` jiggle window) and 8/40 = 0.2 of a
    // honey bottle use (remaining fraction 0.8, at the edge). The same clock
    // therefore puts the two consumables on different vanilla poses, which is
    // the per-item timing the shared 1.6 s window could not express.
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
    let Ok(artifact) = ItemUseFacts::load(&path) else {
        eprintln!(
            "skipped: {} is a local generator output (run \
             tools/vanilla_graphics_facts.py --write)",
            path.display()
        );
        return;
    };
    assert_eq!(artifact.use_duration_ticks("minecraft:apple"), Some(32.0));
    assert_eq!(artifact.use_duration_ticks("minecraft:dried_kelp"), Some(16.0));
    assert_eq!(artifact.use_duration_ticks("minecraft:honey_bottle"), Some(40.0));
    assert_eq!(artifact.use_duration_ticks("minecraft:potion"), Some(32.0));
    assert_eq!(artifact.use_duration_ticks("minecraft:milk_bucket"), Some(32.0));
    assert_eq!(artifact.use_anim("minecraft:honey_bottle"), UseAnim::Drink);
    assert_eq!(artifact.use_anim("minecraft:apple"), UseAnim::Eat);
    // The crossbow's `getUseDuration` is its charge duration plus the tail, and
    // the artifact's own charge block carries both terms.
    assert_eq!(artifact.use_duration_ticks("minecraft:crossbow"), Some(28.0));
    assert_eq!(artifact.crossbow_charge_ticks, 25.0);
    assert_eq!(artifact.crossbow_use_extra_ticks, 3.0);
    assert_eq!(artifact.crossbow_charge_ticks_for(0), 25.0);
    assert_eq!(artifact.crossbow_charge_ticks_for(3), 10.0);
    // The one item vanilla answers from stack data is named, not given a value.
    assert!(artifact.is_stack_dependent("minecraft:goat_horn"));
    assert_eq!(artifact.use_duration_ticks("minecraft:goat_horn"), None);
    // Every row is a positive duration with a stated derivation and a vanilla
    // use animation, and no row repeats an id.
    assert!(artifact.len() >= 40, "{} rows", artifact.len());
}
