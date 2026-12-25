// SPDX-License-Identifier: LGPL-3.0-or-later
//! `live_session` hub regression tests.

#![allow(unused_imports)]

use super::super::*;
use super::*;

/// The live entity record keeps a decoded `add_experience_orb` count for
/// `window.rs`'s rig pose, and drops it when the entity is removed so a
/// reused id cannot inherit a stale frame.
#[test]
fn experience_orb_values_are_stored_and_pruned() {
    let mut live = live_flat_session();
    assert_eq!(live.experience_orb_value(7), None);
    live.set_experience_orb_value(7, 5);
    assert_eq!(live.experience_orb_value(7), Some(5));
    // Out-of-ladder values are rejected, not clamped into a frame.
    live.set_experience_orb_value(7, -1);
    live.set_experience_orb_value(7, i32::MAX);
    live.set_experience_orb_value(-3, 5);
    assert_eq!(live.experience_orb_value(7), Some(5));
    assert_eq!(live.experience_orb_value(-3), None);
    live.remove_entity_position(7);
    assert_eq!(live.experience_orb_value(7), None);
}

/// `SpawnerRenderer.renderEntityInSpawner`, pinned against `ghp`'s
/// bytecode: the fitted scale, the interpolated spin, and the two
/// translations that put the miniature over the cage floor.
#[test]
fn spawner_miniature_matches_render_entity_in_spawner() {
    assert_eq!(VANILLA_SPAWNER_MINIATURE_SCALE, 0.53125);
    assert_eq!(VANILLA_SPAWNER_MINIATURE_ANCHOR, [0.5, 0.0, 0.5]);
    assert_eq!(VANILLA_SPAWNER_MINIATURE_LIFT, 0.4);
    assert_eq!(VANILLA_SPAWNER_MINIATURE_DROP, -0.2);
    assert_eq!(VANILLA_SPAWNER_MINIATURE_TILT_DEG, -30.0);
    // A model inside one block keeps the base scale...
    assert_eq!(vanilla_spawner_miniature_scale(0.6, 0.6), 0.53125);
    assert_eq!(vanilla_spawner_miniature_scale(0.9, 1.0), 0.53125);
    // ...and a taller one divides by its larger dimension.
    let tall = vanilla_spawner_miniature_scale(0.6, 2.0);
    assert!((tall - 0.53125 / 2.0).abs() < 1e-6, "{tall}");
    assert_eq!(vanilla_spawner_miniature_scale(f32::NAN, 0.5), 0.53125);
    // `Mth.lerp(partial, spinO, spin) * 10`.
    assert_eq!(vanilla_spawner_spin_degrees(10.0, 0.0, 0.5), 50.0);
    assert_eq!(vanilla_spawner_spin_degrees(10.0, 0.0, 0.0), 0.0);
    assert_eq!(vanilla_spawner_spin_degrees(10.0, 0.0, 1.0), 100.0);
    assert_eq!(vanilla_spawner_spin_degrees(f64::NAN, 4.0, 1.0), 40.0);
}

/// The flower/plant family's live lane, proven end to end against the real
/// client JAR: the session's own local-first scan finds it, the layer
/// loader reads its blockstates/models, catalog admission keeps every one
/// of them, and each family member bakes through its official model. Fails
/// when any link silently drops a plant into the legacy `cross_plant_quads`
/// fallback, a full cube or a procedural mesh.
#[test]
fn live_jar_catalog_resolves_the_vanilla_cross_family() {
    let Some(jar) = probe_vanilla_jar() else {
        eprintln!("no vanilla client JAR on this machine; skipping");
        return;
    };
    let (layer, _report) =
        crate::vanilla_jar::vanilla_jar_texture_layer(&jar).expect("vanilla JAR assets");
    assert!(
        layer.blockstates.len() > 1000 && layer.models.len() > 3000,
        "the layer loader must carry the whole vanilla blockstate/model tree: {}/{}",
        layer.blockstates.len(),
        layer.models.len()
    );
    let catalog = block_model_catalog_from_layers(std::slice::from_ref(&layer));
    assert_eq!(
        catalog.loaded_blockstates(),
        layer.blockstates.len(),
        "every vanilla blockstate is admitted"
    );
    assert_eq!(
        catalog.loaded_models(),
        layer.models.len(),
        "every vanilla model is admitted"
    );

    // `cross` ships dandelion/poppy untinted while `tinted_cross` ships
    // short_grass/fern with `tintindex: 0`. Both place two thin planes at
    // 0.8..15.2 that the 45° rescale turns into 0.05/0.95 diagonals.
    for (flower, tintindex) in [
        ("dandelion", -1),
        ("poppy", -1),
        ("short_grass", 0),
        ("fern", 0),
    ] {
        let state = format!("minecraft:{flower}");
        let quads = catalog
            .bake_state_quads_at(&state, [0, 0, 0])
            .unwrap_or_else(|| panic!("{state} must bake through its official cross model"));
        assert_eq!(
            quads.len(),
            4,
            "{state} is two cross planes with both sides authored"
        );
        let texture = format!("minecraft:block/{flower}");
        assert!(
            quads.iter().all(|quad| &*quad.texture == texture.as_str()),
            "{state} must resolve its own sprite"
        );
        assert!(
            quads.iter().all(|quad| quad.tintindex == tintindex),
            "{state} must keep its model tint index {tintindex}"
        );
        assert!(
            quads.iter().all(|quad| !quad.shade),
            "{state} cross planes are authored unshaded"
        );
        for position in quads.iter().flat_map(|quad| &quad.positions) {
            assert!(
                position[1] == 0.0 || position[1] == 1.0,
                "{state} cross planes span the full cell height: {position:?}"
            );
            for axis in [0, 2] {
                let inset = position[axis].fract();
                assert!(
                    (inset - 0.05).abs() < 0.001 || (inset - 0.95).abs() < 0.001,
                    "{state} cross corner must sit on the 0.8..15.2 inset, got {position:?}"
                );
            }
        }
    }

    // `crop.json`: four unrotated planes at 4/16 and 12/16 spanning
    // -1..15, eight authored sides, no `tintindex` — vanilla tints crops
    // through `BlockColors`, not through the model.
    let wheat = catalog
        .bake_state_quads_at("minecraft:wheat[age=0]", [0, 0, 0])
        .expect("wheat[age=0] bakes through block/crop");
    assert_eq!(
        wheat.len(),
        8,
        "crop.json authors four planes, two sides each"
    );
    assert!(
        wheat
            .iter()
            .all(|quad| &*quad.texture == "minecraft:block/wheat_stage0"),
        "wheat resolves its own stage sprite"
    );
    assert!(
        wheat.iter().all(|quad| !quad.shade && quad.tintindex == -1),
        "crop.json is unshaded and carries no tint index"
    );
    for position in wheat.iter().flat_map(|quad| &quad.positions) {
        let plane = [position[0].fract(), position[2].fract()];
        assert!(
            plane
                .iter()
                .any(|value| (value - 0.25).abs() < 0.001 || (value - 0.75).abs() < 0.001),
            "crop planes stand at 4/16 and 12/16: {position:?}"
        );
        assert!(
            (-0.0626..=0.9376).contains(&position[1]),
            "crop faces span vanilla's -1..15 model units: {position:?}"
        );
    }

    // `flowerbed`: the petals carry no tint index while the stem is tint
    // index 1, so a flowerbed must reach the renderer carrying both.
    let petals = catalog
        .bake_state_quads_at(
            "minecraft:pink_petals[facing=north,flower_amount=4]",
            [0, 0, 0],
        )
        .expect("pink_petals bakes through the flowerbed models");
    assert!(
            petals
                .iter()
                .any(|quad| &*quad.texture == "minecraft:block/pink_petals_stem"
                    && quad.tintindex == 1),
            "the flowerbed stem keeps tint index 1"
        );
    assert!(
        petals
            .iter()
            .any(|quad| &*quad.texture == "minecraft:block/pink_petals" && quad.tintindex == -1),
        "the petals stay untinted"
    );
}

/// Vanilla `LiquidBlockRenderer.setupSprites`: the *still* sprite covers
/// the up and down quads and the *flow* sprite every side. Real fluid
/// block models carry only a `particle` texture, so the generic model path
/// resolved all six faces to `*_still` and nothing ever sampled
/// `water_flow`/`lava_flow`.
#[test]
fn fluid_states_resolve_still_up_and_flow_sides() {
    let all_present = |_: &str| true;
    for (fluid, still, flow) in [
        ("water", "block/water_still", "block/water_flow"),
        ("lava", "block/lava_still", "block/lava_flow"),
    ] {
        let faces = fluid_face_sprites("minecraft", fluid, &all_present)
            .unwrap_or_else(|| panic!("{fluid} must resolve fluid sprites"));
        assert_eq!(
            faces,
            [
                Some(still.to_string()),
                Some(still.to_string()),
                Some(flow.to_string()),
                Some(flow.to_string()),
                Some(flow.to_string()),
                Some(flow.to_string()),
            ],
            "{fluid} face sprites"
        );
    }
    // A modded fluid and a modded namespace keep the blockstate path.
    assert!(fluid_face_sprites("minecraft", "chocolate", &all_present).is_none());
    assert!(fluid_face_sprites("create", "water", &all_present).is_none());
    // A pack without the flow sprite falls back instead of dropping faces.
    assert!(fluid_face_sprites("minecraft", "water", &|name| name.ends_with("still")).is_none());
}

/// `set_health` carries the hidden saturation; the session transports it
/// verbatim for the opt-in preview instead of re-deriving it from hunger.
#[test]
fn set_health_transports_the_hidden_saturation_food_scale() {
    let (mut live, _tx) = session();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetHealth {
        health: 20.0,
        food: 17,
        saturation: 4.5,
    }))
    .unwrap();
    assert_eq!(live.hud.hunger, 17);
    assert!((live.food_saturation - 4.5).abs() < 1e-6);
    // A non-finite value would poison the preview arithmetic.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetHealth {
        health: 20.0,
        food: 17,
        saturation: f32::NAN,
    }))
    .unwrap();
    assert_eq!(live.food_saturation, 0.0);
}

/// Opt-in auto-replenish: inert while the toggle is off (vanilla), and a
/// hotbar swap plan naming the carried stack once the player opts in.
#[test]
fn auto_replenish_plans_only_while_opted_in() {
    let (mut live, _tx) = session();
    let bread = item_id("minecraft:bread");
    live.player_inventory.insert(
        12,
        ItemStackComponents {
            count: 6,
            item_id: bread,
            added: Vec::new(),
            removed: Vec::new(),
        },
    );
    live.hud.selected_slot = 3;

    // Vanilla (`false`): no plan, no click.
    assert!(live
        .plan_auto_replenish(false, Some("minecraft:bread"))
        .is_none());
    // Opted in with nothing depleted: still no plan.
    assert!(live.plan_auto_replenish(true, None).is_none());
    // Opted in with a depleted stack: the inventory slot + hotbar index.
    assert_eq!(
        live.plan_auto_replenish(true, Some("minecraft:bread")),
        Some((12, 3))
    );
    // A different item is never substituted.
    assert!(live
        .plan_auto_replenish(true, Some("minecraft:apple"))
        .is_none());
}

/// Opt-in Quick Stack: inert while the toggle is off, and it only names
/// the player slots whose item the open container already holds.
#[test]
fn quick_stack_plans_only_the_stacks_the_container_already_holds() {
    let (mut live, _tx) = session();
    let bread = item_id("minecraft:bread");
    let apple = item_id("minecraft:apple");
    let entry = |item_id: i32, count: u8| ItemStackComponents {
        count: i32::from(count),
        item_id,
        added: Vec::new(),
        removed: Vec::new(),
    };
    // Main-inventory slot 12 holds bread, slot 30 holds apples; the hotbar
    // row (36..=44) is never deposited, so its bread stack stays held.
    live.player_inventory.insert(12, entry(bread, 5));
    live.player_inventory.insert(30, entry(apple, 3));
    live.player_inventory.insert(36, entry(bread, 4));
    live.open_screen = Some(LiveOpenScreen {
        window_id: 1,
        menu_type: 0,
        content_slot_count: Some(27),
        title_nbt: Vec::new(),
        title_text: None,
        state_id: 1,
        slots: std::collections::BTreeMap::from([(0, entry(bread, 1))]),
        carried: None,
        properties: std::collections::BTreeMap::new(),
    });

    // Vanilla (`false`): nothing is planned, nothing is deposited.
    assert!(live.plan_quick_stack(false).is_empty());
    // Opted in: only the main-inventory bread stack matches the container.
    assert_eq!(live.plan_quick_stack(true), vec![12]);
    // No container open: nothing to deposit into.
    live.open_screen = None;
    assert!(live.plan_quick_stack(true).is_empty());
}

#[test]
fn w15_surface_kind_classifies_by_block_name_without_numeric_ids() {
    assert_eq!(surface_kind_by_name("minecraft:ice"), SurfaceKind::Ice);
    assert_eq!(
        surface_kind_by_name("minecraft:packed_ice"),
        SurfaceKind::PackedIce
    );
    assert_eq!(
        surface_kind_by_name("minecraft:blue_ice"),
        SurfaceKind::BlueIce
    );
    assert_eq!(
        surface_kind_by_name("minecraft:slime_block"),
        SurfaceKind::Slime
    );
    assert_eq!(
        surface_kind_by_name("minecraft:honey_block"),
        SurfaceKind::Honey
    );
    assert_eq!(
        surface_kind_by_name("minecraft:soul_sand"),
        SurfaceKind::SoulSand
    );
    assert_eq!(
        surface_kind_by_name("minecraft:cobweb"),
        SurfaceKind::Cobweb
    );
    assert_eq!(
        surface_kind_by_name("minecraft:powder_snow"),
        SurfaceKind::PowderSnow
    );
    assert_eq!(
        surface_kind_by_name("minecraft:ladder"),
        SurfaceKind::Ladder
    );
    assert_eq!(
        surface_kind_by_name("minecraft:scaffolding"),
        SurfaceKind::Scaffolding
    );
    assert_eq!(
        surface_kind_by_name("minecraft:weeping_vines"),
        SurfaceKind::Vine
    );
    assert_eq!(
        surface_kind_by_name("create:brass_ladder"),
        SurfaceKind::Ladder
    );
    assert_eq!(surface_kind_by_name("minecraft:stone"), SurfaceKind::Normal);
}

/// OVL-5 regression: the vignette channel is a `Gui.vignetteBrightness`
/// follower and nothing else, so a lightning `game_event` — vanilla's
/// `ClientLevel` sky flash, which *brightens* the sky — can never raise
/// it. Before the fix the writer was
/// `vignette_alpha.max(thunder_flash)`, which latched the first flash into
/// a permanent dark vignette.
#[test]
fn thunder_flash_never_raises_the_darkening_vignette() {
    let mut live = LiveSession::offline_with_null_audio();
    // No pose: the light sample falls back to an open-sky reading, so the
    // only writer that could move the vignette is the flash itself. 600
    // ticks (30 s) is far past the 0.01/tick convergence.
    for _ in 0..600 {
        live.tick_gameplay_frame(0.05);
    }
    let settled = live.hud.screen_overlay.vignette_alpha;
    assert!(
        (0.0..=1.0).contains(&settled) && settled > 0.0,
        "the vignette must follow the sampled sky: {settled}"
    );

    live.apply_game_event(8, 1.0);
    assert!(live.thunder_flash() > 0.99, "the flash event must latch");
    // The follower is still asymptotically closing on its light-driven
    // target when the flash lands, so the tolerance covers that residual
    // and nothing else: a latched flash would sit near `1.0`.
    for _ in 0..200 {
        live.tick_gameplay_frame(0.05);
        let now = live.hud.screen_overlay.vignette_alpha;
        assert!(
            now <= settled + 5e-3,
            "a flash must never raise the vignette ({settled} -> {now})"
        );
    }
    // The flash decays away and the vignette returns to the light-driven
    // value instead of latching at the flash strength.
    assert_eq!(live.thunder_flash(), 0.0);
    assert!((live.hud.screen_overlay.vignette_alpha - settled).abs() < 5e-3);
}

/// W18: the consumption pose is the stack's own `minecraft:food` component
/// (protocol-767 id 20), read off the decoded patch — no item name and no
/// vanilla food list. This is what answers for a modded consumable and for
/// `/give minecraft:stick[minecraft:food={…}]`, and the removed list is the
/// veto that takes the pose away again.
#[test]
fn w18_use_kind_reads_the_food_component_off_the_held_stack() {
    use megu_client::protocol::{decode_item_stack_components, encode_item_stack_components};
    // A wire-faithful `FoodProperties`: nutrition, saturation,
    // `can_always_eat`, `seconds_to_eat`, the optional `using_converts_to`
    // stack and the effect list.
    let mut food = vec![4];
    food.extend_from_slice(&1.2f32.to_be_bytes());
    food.push(1);
    food.extend_from_slice(&1.6f32.to_be_bytes());
    food.push(0);
    food.push(0);
    assert!(
        matches!(
            megu_proto::codec::decode_component(megu_proto::component_ids::FOOD, &food)
                .expect("the payload above is a FoodProperties"),
            megu_proto::item_components::VerifiedComponent::Food(_)
        ),
        "the fixture payload must be component 20's real shape"
    );

    // The component survives the slot codec verbatim, so presence is
    // readable from the decoded stack rather than from the raw blob.
    let stack = ItemStackComponents {
        count: 1,
        item_id: megu_proto::item_id_by_name("minecraft:stick")
            .expect("the pinned item table knows stick") as i32,
        added: vec![megu_client::protocol::ItemComponentPatch {
            type_id: COMP_FOOD,
            data: food.clone(),
        }],
        removed: Vec::new(),
    };
    let wire = encode_item_stack_components(&stack).expect("a food stack encodes");
    let (decoded, _) = decode_item_stack_components(&wire).expect("and decodes back");
    assert_eq!(decoded.added.len(), 1);
    assert_eq!(decoded.added[0].type_id, COMP_FOOD);
    assert_eq!(
        decoded.added[0].data, food,
        "the payload is retained verbatim"
    );
    assert_eq!(item_stack_food_component(&decoded), Some(true));

    let mut live = LiveSession::offline_with_null_audio();
    // A modded consumable: the artifact has no row for this name.
    live.hud.hotbar[0] = Some("testmod:trail_mix".to_owned());
    live.player_inventory.insert(36, decoded.clone());
    assert!(live.item_use_facts().is_none(), "no artifact is attached");
    live.begin_item_use(LiveSession::MAIN_HAND, false);
    assert_eq!(
        live.first_person_viewmodel(true, (0.0, 0.0)).using_kind,
        FirstPersonUseKind::Eat
    );
    live.release_item_use();

    // The hand-to-slot mapping is the window layout's: offhand is 45.
    live.player_inventory.insert(45, decoded.clone());
    live.begin_item_use(LiveSession::OFF_HAND, false);
    assert_eq!(
        live.first_person_viewmodel(true, (0.0, 0.0)).using_kind,
        FirstPersonUseKind::Eat
    );
    live.release_item_use();

    // `removed` vetoes the prototype, so the same stack is not edible.
    let mut stripped = decoded;
    stripped.added.clear();
    stripped.removed = vec![COMP_FOOD];
    assert_eq!(item_stack_food_component(&stripped), Some(false));
    live.player_inventory.insert(36, stripped);
    live.begin_item_use(LiveSession::MAIN_HAND, false);
    assert_eq!(
        live.first_person_viewmodel(true, (0.0, 0.0)).using_kind,
        FirstPersonUseKind::None
    );
    live.release_item_use();
}

/// OVL-3: the pumpkin blur has a production writer again — the synced
/// helmet slot — and the vanilla camera gate turns it into alpha.
#[test]
fn pumpkin_blur_follows_the_helmet_slot_and_the_camera_gate() {
    let mut live = LiveSession::offline_with_null_audio();
    live.tick_gameplay_frame(0.05);
    assert!(!live.hud.screen_overlay.pumpkin_blur);
    assert_eq!(live.gameplay_screen_overlay(true, false).pumpkin_alpha, 0.0);
    // Container slot 5 is the helmet. `item_name_for_id` maps the item
    // registry, so plant a carved pumpkin by name.
    let carved = (0..=u32::from(u16::MAX))
        .find(|id| crate::recipe_ingest::item_name_for_id(*id) == "minecraft:carved_pumpkin")
        .expect("the item registry must know carved_pumpkin");
    live.player_inventory.insert(
        5,
        ItemStackComponents {
            count: 1,
            item_id: carved as i32,
            added: Vec::new(),
            removed: Vec::new(),
        },
    );
    live.tick_gameplay_frame(0.05);
    assert!(live.hud.screen_overlay.pumpkin_blur);
    assert_eq!(live.gameplay_screen_overlay(true, false).pumpkin_alpha, 1.0);
    // Third person and the spyglass scope both suppress the blur.
    assert_eq!(
        live.gameplay_screen_overlay(false, false).pumpkin_alpha,
        0.0
    );
    assert_eq!(live.gameplay_screen_overlay(true, true).pumpkin_alpha, 0.0);
}

#[test]
fn packed_block_sprites_follow_model_directions_and_state_rotation() {
    use megu_client_mesh::model_baker::RawModelJson;

    let grass = RawModelJson::parse(r##"{
            "textures":{"particle":"dirt","top":"grass_block_top","bottom":"dirt","side":"grass_block_side"},
            "elements":[{"from":[0,0,0],"to":[16,16,16],"faces":{
              "down":{"texture":"#bottom","cullface":"down"},
              "up":{"texture":"#top","cullface":"up","tintindex":0},
              "north":{"texture":"#side","cullface":"north"},
              "south":{"texture":"#side","cullface":"south"},
              "west":{"texture":"#side","cullface":"west"},
              "east":{"texture":"#side","cullface":"east"}
            }}]
        }"##).unwrap();
    let log = RawModelJson::parse(
        r##"{
            "textures":{"end":"log_top","side":"log"},
            "elements":[{"from":[0,0,0],"to":[16,16,16],"faces":{
              "down":{"texture":"#end","cullface":"down"},
              "up":{"texture":"#end","cullface":"up"},
              "north":{"texture":"#side","cullface":"north"},
              "south":{"texture":"#side","cullface":"south"},
              "west":{"texture":"#side","cullface":"west"},
              "east":{"texture":"#side","cullface":"east"}
            }}]
        }"##,
    )
    .unwrap();
    let meta = CompiledAssetMeta {
            blockstates: BTreeMap::from([
                ("minecraft:grass_block".into(), BlockStateDef::parse(
                    r#"{"variants":{"snowy=false":{"model":"block/grass"}}}"#,
                ).unwrap()),
                ("minecraft:oak_log".into(), BlockStateDef::parse(
                    r#"{"variants":{"axis=x":{"model":"block/log","x":90,"y":90},"axis=y":{"model":"block/log"},"axis=z":{"model":"block/log","x":90}}}"#,
                ).unwrap()),
            ]),
            model_stack: ResourcePackModelStack::new().with_pack(BTreeMap::from([
                ("block/grass".into(), grass),
                ("block/log".into(), log),
            ])),
            ..CompiledAssetMeta::default()
        };
    let sprites = |name| block_face_sprites(&meta, name, |_| true).unwrap();
    let grass = sprites("minecraft:grass_block[snowy=false]");
    assert_eq!(
        grass.each_ref().map(Option::as_deref),
        [
            Some("dirt"),
            Some("grass_block_top"),
            Some("grass_block_side"),
            Some("grass_block_side"),
            Some("grass_block_side"),
            Some("grass_block_side"),
        ]
    );
    for (state, ends) in [
        ("minecraft:oak_log", [Direction::Down, Direction::Up]),
        (
            "minecraft:oak_log[axis=x]",
            [Direction::West, Direction::East],
        ),
        (
            "minecraft:oak_log[axis=z]",
            [Direction::North, Direction::South],
        ),
    ] {
        let faces = sprites(state);
        for direction in Direction::ALL {
            assert_eq!(
                faces[direction as usize].as_deref(),
                Some(if ends.contains(&direction) {
                    "log_top"
                } else {
                    "log"
                }),
            );
        }
    }
}

#[test]
fn initializes_host_strategy_and_live_resources() {
    let (live, _) = session();
    assert!(live.hw_caps.logical_cores >= 1);
    assert_eq!(
        live.compute_strategy,
        select_compute_strategy(&live.hw_caps)
    );
    assert_eq!(live.paged_sections.stats().logical_sections, 0);
    assert_eq!(live.prefetcher.pending_count(), 0);
    assert_eq!(live.frame_timings.frame_count(), 0);
    assert_eq!(live.subworlds.len(), 0);
}

#[test]
fn configured_chat_history_limit_evicts_oldest_lines() {
    let (mut live, _) = session();
    live.chat_history_limit = 2;
    live.push_chat_line("one".to_owned());
    live.push_chat_line("two".to_owned());
    live.push_chat_line("three".to_owned());
    assert_eq!(live.hud.chat_lines, ["two", "three"]);
    assert_eq!(live.chat_log_keys.len(), live.hud.chat_lines.len());

    live.set_chat_history_limit(1);
    assert_eq!(live.chat_history_limit, 100, "configured minimum is 100");
    assert_eq!(live.chat_log_keys.len(), live.hud.chat_lines.len());

    let (mut live, _) = session();
    live.chat_history_limit = 150;
    for index in 0..125 {
        live.push_chat_line(index.to_string());
    }
    live.set_chat_history_limit(100);
    assert_eq!(live.hud.chat_lines.len(), 100);
    assert_eq!(live.hud.chat_lines.first().map(String::as_str), Some("25"));
}

#[test]
fn state_and_relative_teleport() {
    let (_tx, incoming) = mpsc::sync_channel(1);
    let (outgoing, _rx) = mpsc::sync_channel(1);
    let mut session = LiveSession::with_channels(incoming, outgoing);
    assert_eq!(session.status, SessionStatus::Connecting);
    session.status = SessionStatus::Playing;
    let teleport = TeleportSync {
        x: 2.0,
        y: 3.0,
        z: 4.0,
        yaw: 15.0,
        pitch: -5.0,
        flags: 0x1f,
        teleport_id: 7,
    };
    let base = PlayerPose {
        feet: [4.0, 5.0, 6.0],
        yaw: 90.0,
        pitch: 10.0,
    };
    let pose = PlayerPose::from_teleport(&teleport, Some(base));
    assert_eq!(pose.feet, [6.0, 8.0, 10.0]);
    assert_eq!((pose.yaw, pose.pitch), (105.0, 5.0));
    session.pose = Some(base);
    session
        .apply_event(ClientPlayEvent::Play(PlayEvent::Teleport(teleport)))
        .unwrap();
    assert_eq!(session.camera_sync, Some(pose));
}

#[test]
fn kinetic_templates_are_family_and_axis_specific() {
    let (shaft_vertices, shaft_indices) =
        kinetic_template(KineticMeshFamily::Shaft, KineticAxis::Y);
    // 4×16×4 axle: one box, a full-block tall rod ¼-block wide.
    assert_eq!(shaft_vertices.len(), 24);
    assert_eq!(shaft_indices.len(), 36);
    let (min, max) = template_bounds(&shaft_vertices);
    assert!((max[1] - min[1] - 1.0).abs() < 1e-6);
    assert!((max[0] - min[0] - 0.25).abs() < 1e-6);
    assert!((max[2] - min[2] - 0.25).abs() < 1e-6);

    // The same shaft reoriented onto X keeps its long extent along X.
    let (shaft_x, _) = kinetic_template(KineticMeshFamily::Shaft, KineticAxis::X);
    let (min, max) = template_bounds(&shaft_x);
    assert!((max[0] - min[0] - 1.0).abs() < 1e-6);
    assert!((max[1] - min[1] - 0.25).abs() < 1e-6);

    // Cogwheel: axle + 8 rim segments + 8 teeth + 4 spokes.
    let (cog_vertices, _) = kinetic_template(KineticMeshFamily::Cogwheel, KineticAxis::Y);
    assert_eq!(cog_vertices.len(), (1 + 8 + 8 + 4) * 24);
    // Large cogwheel spins a wider ring: 12 rim + 12 tooth + 4 spoke.
    let (large_vertices, _) = kinetic_template(KineticMeshFamily::LargeCogwheel, KineticAxis::Y);
    assert_eq!(large_vertices.len(), (1 + 12 + 12 + 4) * 24);
    let (_, cog_max) = template_bounds(&cog_vertices);
    let (_, large_max) = template_bounds(&large_vertices);
    assert!(large_max[0] > cog_max[0]);

    // Water wheels: axle + hub + 8 paddles; the large reaches wider.
    let (wheel_vertices, _) = kinetic_template(KineticMeshFamily::WaterWheel, KineticAxis::Z);
    assert_eq!(wheel_vertices.len(), (1 + 1 + 8) * 24);
    let (_, wheel_max) = template_bounds(&wheel_vertices);
    // Z orientation: the axle runs along Z while the paddles radiate
    // across the wheel's XY plane (reach ~7.5px ≈ 0.47 blocks).
    assert!(wheel_max[0] > 0.4 && wheel_max[1] > 0.4);
    let (big_wheel, _) = kinetic_template(KineticMeshFamily::LargeWaterWheel, KineticAxis::Z);
    let (_, big_max) = template_bounds(&big_wheel);
    assert!(big_max[0] > wheel_max[0]);

    // Press: axle + piston shaft + head plate; the plate sits at the
    // block's bottom face and the family maps cleanly by name.
    let (press, _) = kinetic_template(KineticMeshFamily::MechanicalPress, KineticAxis::Y);
    assert_eq!(press.len(), 3 * 24);
    let (press_min, _) = template_bounds(&press);
    assert!((press_min[1] + 0.5).abs() < 1e-6);
    assert_eq!(
        KineticMeshFamily::from_block_name("create:large_cogwheel[axis=x]"),
        KineticMeshFamily::LargeCogwheel
    );
    assert_eq!(
        KineticMeshFamily::from_block_name("create:basin"),
        KineticMeshFamily::GenericRotor
    );
    // Unknown addon parts get the clean shaft+hub rotor: 3 boxes,
    // pivot-centered so the part spins instead of orbiting a corner.
    let (rotor, _) = kinetic_template(KineticMeshFamily::GenericRotor, KineticAxis::Y);
    assert_eq!(rotor.len(), 3 * 24);
    let (rotor_min, rotor_max) = template_bounds(&rotor);
    for axis in 0..3 {
        assert!(rotor_min[axis] < 0.0 && rotor_max[axis] > 0.0);
    }
}

#[test]
fn mod_menu_open_channel_queues_the_dmo1_frame_for_the_window() {
    let (mut live, _tx) = session();
    // The typed arm must win over the generic mod-channel inbox, or the
    // window would never see the runtime menu descriptor.
    live.ingest_custom_channel_payload_for_test(
        megu_ui::gui_bridge::DYNAMIC_MENU_OPEN_CHANNEL,
        b"DMO1\x01\x00\x07",
    );
    assert_eq!(live.custom_payload_inbox.queued_len(), 0);
    assert_eq!(
        live.drain_mod_menu_frames(),
        vec![b"DMO1\x01\x00\x07".to_vec()]
    );
    assert!(live.drain_mod_menu_frames().is_empty());
    assert_eq!(live.mod_menu_frames_dropped, 0);
}

#[test]
fn dynamic_blocks_drive_family_templates_and_goggles_names() {
    let (mut live, _tx) = session();
    load_mrs1_fixture(&mut live);
    // Dynamic mod block states: water wheel on X, shaft on Y.
    for (pos, state_id) in [
        ([7, 64, 3], MRS1_WATER_WHEEL_STATE_ID),
        ([8, 64, 3], MRS1_SHAFT_STATE_ID),
    ] {
        live.apply_event(ClientPlayEvent::Play(PlayEvent::BlockUpdate {
            pos,
            state_id,
        }))
        .unwrap();
    }
    let mut payload = vec![2];
    for (x, rpm) in [(7, 32.0_f32), (8, 16.0)] {
        for value in [0_i32, x, 64, 3] {
            payload.extend_from_slice(&value.to_be_bytes());
        }
        for value in [rpm, 100.0, 20.0] {
            payload.extend_from_slice(&value.to_be_bytes());
        }
        payload.push(0);
    }
    live.apply_event(framed(CHANNEL_CREATE_KINETIC_SYNC, &payload))
        .unwrap();

    // The block name picks the family and the MRS1 `axis` property
    // the template orientation: water wheel on X is kind 3*4+0=12,
    // shaft on Y is kind 0*4+1=1.
    let kinds: BTreeMap<u32, usize> = live
        .subworlds
        .batches()
        .map(|batch| (batch.mesh_kind, batch.template_vertices.len()))
        .collect();
    assert_eq!(kinds.get(&12), Some(&240));
    assert_eq!(kinds.get(&1), Some(&24));
    let mut specs: Vec<_> = live.kinetic_parts.values().collect();
    specs.sort_by_key(|spec| spec.mesh_kind);
    assert_eq!(specs[0].axis, [0.0, 1.0, 0.0]);
    assert_eq!(specs[0].position, [8.5, 64.5, 3.5]);
    assert_eq!(specs[1].axis, [1.0, 0.0, 0.0]);
    assert_eq!(specs[1].position, [7.5, 64.5, 3.5]);

    // Goggles resolve the real mod block name off the dynamic id.
    let telemetry = live.block_inspector_telemetry_at((7, 64, 3)).unwrap();
    assert_eq!(telemetry.block_id, "create:water_wheel");
    assert_eq!(telemetry.rpm, 32.0);

    // No block-model catalog is attached here, which is exactly the
    // fallback case: the procedural family templates are drawn, the parts
    // are counted as fallbacks, and the block names that took them are
    // observable instead of silent.
    assert_eq!(live.kinetic_template_source_counts(), (0, 2));
    let fallback_names: Vec<&str> = live.kinetic_fallback_block_names().collect();
    assert_eq!(fallback_names, vec!["create:shaft", "create:water_wheel"]);
}

/// Regression for the hardcoded family table: an animated/rotating block
/// entity draws the **block's own** JAR-baked block model for **any**
/// modded namespace, and only falls back to the procedural
/// `kinetic_template` geometry when that model is absent.
#[test]
fn kinetic_parts_render_the_jar_block_model_for_an_arbitrary_modded_block() {
    let (mut live, _tx) = session();
    let (catalog, sprites) = rotary_kiln_catalog();
    live.attach_block_model_catalog(catalog, sprites);
    let rows = [(MRS1_WATER_WHEEL_STATE_ID, "zzzmod:rotary_kiln", "z")];
    load_mrs1_fixture_rows(&mut live, &rows);
    live.apply_event(ClientPlayEvent::Play(PlayEvent::BlockUpdate {
        pos: [7, 64, 3],
        state_id: MRS1_WATER_WHEEL_STATE_ID,
    }))
    .unwrap();
    let mut payload = vec![1];
    for value in [0_i32, 7, 64, 3] {
        payload.extend_from_slice(&value.to_be_bytes());
    }
    for value in [32.0_f32, 100.0, 20.0] {
        payload.extend_from_slice(&value.to_be_bytes());
    }
    payload.push(0);
    live.apply_event(framed(CHANNEL_CREATE_KINETIC_SYNC, &payload))
        .unwrap();

    // The part owns the JAR template, so nothing took the fallback.
    assert_eq!(live.kinetic_template_source_counts(), (1, 0));
    assert!(live.kinetic_fallback_block_names().next().is_none());
    let spec = live
        .kinetic_parts
        .values()
        .next()
        .expect("one part")
        .clone();
    assert!(
        spec.mesh_kind >= KINETIC_FIRST_JAR_MESH_KIND,
        "a JAR-baked template never shares the procedural family range: {}",
        spec.mesh_kind
    );
    assert_eq!(spec.axis, [0.0, 0.0, 1.0], "the MRS1 axis drives X/Y/Z");
    let batch = live
        .subworlds
        .batches()
        .find(|batch| batch.mesh_kind == spec.mesh_kind)
        .expect("the JAR template batch is resident");
    // Six faces of one element — and definitely not the procedural shaft's
    // single 4×16×4 box nor the generic rotor's three boxes.
    assert_eq!(batch.template_vertices.len(), 6 * 4);
    assert_eq!(batch.template_indices.len(), 6 * 6);
    let (min, max) = template_bounds(&batch.template_vertices);
    // `from:[4,0,4] to:[12,4,12]` in blocks, pivot-shifted by the block
    // centre: x/z ±0.25, y −0.5..−0.25.
    for axis in [0, 2] {
        assert!((min[axis] + 0.25).abs() < 1e-6, "{min:?}");
        assert!((max[axis] - 0.25).abs() < 1e-6, "{max:?}");
    }
    assert!((min[1] + 0.5).abs() < 1e-6, "{min:?}");
    assert!((max[1] + 0.25).abs() < 1e-6, "{max:?}");
    // Textured through the packed atlas index the template was baked with.
    assert!(
        batch
            .template_vertices
            .iter()
            .all(|vertex| vertex.atlas_index == 3),
        "every quad binds the model's own sprite rect"
    );
    assert!(
        batch.template_vertices.iter().all(|vertex| {
            (0.0..=1.0).contains(&vertex.uv[0]) && (0.0..=1.0).contains(&vertex.uv[1])
        }),
        "UVs are normalised into the sprite window"
    );

    // The live RPM rotates that geometry: one second at 32 rpm about Z is
    // `32 · TAU/60` radians, applied by the instance record.
    live.sync_kinetic_live_parts(1.0);
    let batch = live
        .subworlds
        .batches()
        .find(|batch| batch.mesh_kind == spec.mesh_kind)
        .expect("the JAR template batch is resident");
    let record = *batch.instances.first().expect("one instance");
    let expected = 32.0 * std::f32::consts::TAU / 60.0;
    let angle_delta = ((record.rot_uv_frame[2] - expected + std::f32::consts::PI)
        .rem_euclid(std::f32::consts::TAU)
        - std::f32::consts::PI)
        .abs();
    assert!(
        angle_delta < 1e-4,
        "rot about Z: {:?} vs {expected}",
        record.rot_uv_frame
    );
}

#[test]
fn framed_magic_vfx_anim_motion_reach_live_hosts() {
    let (mut live, _tx) = session();
    let mut magic = b"MAG1".to_vec();
    magic.extend_from_slice(&7.5f32.to_le_bytes());
    magic.extend_from_slice(&20f32.to_le_bytes());
    magic.push(1); // cast time
    wire_string(&mut magic, "spell:flame");
    varint(&mut magic, 100);
    varint(&mut magic, 25);
    varint(&mut magic, 1); // cooldowns
    wire_string(&mut magic, "spell:flame");
    varint(&mut magic, 40);
    varint(&mut magic, 0); // statuses
    live.apply_event(framed(CHANNEL_MAGIC_V1, &magic)).unwrap();
    assert_eq!((live.magic.mana, live.magic.max_mana), (7.5, 20.0));
    assert_eq!(live.magic.active_cast.as_ref().unwrap().progress, 0.25);
    assert_eq!(live.magic.cooldowns[0].remaining_ticks, 40);
    assert!(!live.magic.is_empty());

    let vfx = Vfx1Packet {
        commands: vec![VfxCommand::SpawnLight {
            id: 42,
            light: DynamicColoredLight {
                pos: [3.0, 4.0, 5.0],
                rgb: [1.0, 0.5, 0.25],
                radius: 6.0,
                intensity: 2.0,
                ttl_ticks: 20,
                priority: 2,
            },
        }],
    }
    .encode()
    .unwrap();
    live.apply_event(framed(CHANNEL_VFX_V1, &vfx)).unwrap();
    assert_eq!(live.vfx_admitted, 1);
    assert_eq!(live.vfx.frame_output([0.0, 0.0, 1.0]).lights.len(), 1);

    const GEOMETRY: &str = r#"{"format_version":"1.12.0","minecraft:geometry":[{"description":{"identifier":"geometry.test"},"bones":[{"name":"root","pivot":[0,0,0]}]}]}"#;
    const ANIMATIONS: &str = r#"{"format_version":"1.8.0","animations":{"animation.test.move":{"loop":true,"animation_length":1.0,"bones":{"root":{"position":{"0.0":[0,0,0],"1.0":[2,0,0]}}}}}}"#;
    live.world
        .animations
        .register_model_json("test", GEOMETRY, ANIMATIONS)
        .unwrap();
    live.world.animations.bind_entity(77, "test").unwrap();
    let before = live.world.evaluate_entity_pose(77).unwrap().unwrap();
    let trigger = encode_animation_trigger(AnimationTrigger {
        entity_id: 77,
        layer: 0,
        clip_id: live
            .world
            .animations
            .clip_id("test", "animation.test.move")
            .unwrap(),
        speed: 1.0,
        fade_ticks: 0,
        loop_mode: LoopMode::Loop,
        restart: true,
    })
    .unwrap();
    live.apply_event(framed(CHANNEL_ANIM_V1, &trigger)).unwrap();
    assert_eq!(live.animation_packets, 1);
    assert_eq!(live.animation_rejected, 0);
    live.world.advance_animations(0.5).unwrap();
    assert_ne!(
        live.world.evaluate_entity_pose(77).unwrap().unwrap(),
        before
    );

    let mut motion = b"MOT1".to_vec();
    motion.extend_from_slice(&77u64.to_be_bytes());
    motion.extend_from_slice(&123u32.to_be_bytes());
    motion.extend_from_slice(&2u16.to_be_bytes());
    motion.push(0); // main hand
    motion.extend_from_slice(&1.0f32.to_be_bytes());
    motion.extend_from_slice(&5u32.to_be_bytes());
    motion.push(2); // active hit window
    live.apply_event(framed(CHANNEL_MOTION_V1, &motion))
        .unwrap();
    assert_eq!(live.motion_packets, 1);
    assert_eq!(
        live.motion.unwrap().phase,
        DecodedMotionPhase::ActiveHitWindow
    );
}

/// A `use_item_on`/`player_action` the worker queue refuses never
/// reaches the server, so it must not occupy an ack slot — otherwise a
/// later `block_changed_ack` re-dirties blocks the client never sent.
#[test]
fn refused_interaction_is_not_tracked_for_ack() {
    let (_tx, incoming) = mpsc::sync_channel(8);
    let (outgoing, _rx) = mpsc::sync_channel(0);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    live.status = SessionStatus::Playing;

    live.use_item_on(
        LiveSession::MAIN_HAND,
        [10, 64, -3],
        3,
        [0.5, 0.0, 0.5],
        false,
    );
    live.dig_start([10, 64, -3], 1);
    assert!(
        live.pending_interaction_seqs.is_empty(),
        "unsent interactions earn no block_changed_ack tracking"
    );
}

/// `LivingEntity.swing` (`a(bqq,boolean)`): a mid-swing click before
/// `swingTime` reaches half the duration is ignored — vanilla keeps
/// the in-flight clock rather than restarting the pose.
#[test]
fn arm_swing_retrigger_waits_for_half_duration() {
    let (mut live, _tx) = session();
    live.trigger_arm_swing_for(LiveSession::MAIN_HAND);
    live.tick_gameplay_frame(0.05); // swingTime 0
    live.tick_gameplay_frame(0.05); // swingTime 1
    live.trigger_arm_swing_for(LiveSession::MAIN_HAND);
    assert!(live.swinging);
    assert_eq!(live.swing_time, 1, "mid-swing click must not restart");
    live.tick_gameplay_frame(0.05); // swingTime 2
    live.tick_gameplay_frame(0.05); // swingTime 3 = duration / 2
    live.trigger_arm_swing_for(LiveSession::MAIN_HAND);
    assert_eq!(live.swing_time, -1, "past midpoint the click restarts");
    assert!(live.swinging);
}

#[test]
#[cfg(megu_vanilla_data)]
fn cem_models_bind_entities_by_pack_stem() {
    let (mut live, _tx) = session();
    live.world
        .animations
        .register_jem_model(
            "zombie",
            r#"{"models":[{"part":"body","translate":[0,-12,0],
                   "submodels":[{"id":"head","translate":[0,-6,0]}]}]}"#,
        )
        .unwrap();
    live.world
        .animations
        .register_jpm_model("skeleton", r#"{"id":"body","translate":[0,-12,0]}"#)
        .unwrap();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::AddEntity {
        eid: 9,
        uuid: [1; 16],
        entity_type: 124, // minecraft:zombie
        x: 1.0,
        y: 64.0,
        z: 2.0,
        pitch: 0.0,
        yaw: 0.0,
        head_yaw: 0.0,
        data: 0,
        vx: 0.0,
        vy: 0.0,
        vz: 0.0,
    }))
    .unwrap();
    // Bound through `bind_entity` — the pose evaluates over the JEM rig.
    let pose = live.world.animations.evaluate_entity_pose(9).unwrap();
    assert_eq!(pose.unwrap().len(), 2);
    // Entity type 91 (skeleton) matches the JPM stem registration.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::AddEntity {
        eid: 10,
        uuid: [2; 16],
        entity_type: 91,
        x: 0.0,
        y: 64.0,
        z: 0.0,
        pitch: 0.0,
        yaw: 0.0,
        head_yaw: 0.0,
        data: 0,
        vx: 0.0,
        vy: 0.0,
        vz: 0.0,
    }))
    .unwrap();
    assert!(live
        .world
        .animations
        .evaluate_entity_pose(10)
        .unwrap()
        .is_some());
    // An entity with no registered CEM model stays unbound.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::AddEntity {
        eid: 11,
        uuid: [3; 16],
        entity_type: 1,
        x: 0.0,
        y: 64.0,
        z: 0.0,
        pitch: 0.0,
        yaw: 0.0,
        head_yaw: 0.0,
        data: 0,
        vx: 0.0,
        vy: 0.0,
        vz: 0.0,
    }))
    .unwrap();
    assert!(live
        .world
        .animations
        .evaluate_entity_pose(11)
        .unwrap()
        .is_none());
}

#[test]
fn jar_version_ids_never_crosses_versions_on_explicit_26_3() {
    let paths = |vid: Option<&str>| SessionPaths {
        version_id: vid.map(str::to_owned),
        ..SessionPaths::default()
    };
    assert_eq!(jar_version_ids(&paths(None)), vec!["1.21.1"]);
    assert_eq!(
        jar_version_ids(&paths(Some("megu-1.21.1"))),
        vec!["megu-1.21.1", "1.21.1"]
    );
    assert_eq!(jar_version_ids(&paths(Some("26.3"))), vec!["26.3"]);
    assert_eq!(
        jar_version_ids(&paths(Some("megu-26.3"))),
        vec!["megu-26.3", "26.3"]
    );
}

#[test]
fn container_set_data_reaches_open_window_and_session_map() {
    let (mut live, _tx, _rx) = session_with_commands();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::OpenScreen {
        window_id: 3,
        menu_type: 14, // minecraft:furnace
        title_nbt: Vec::new(),
    }))
    .unwrap();
    for (property, value) in [(0, 40), (1, 80), (2, 5), (3, 200)] {
        live.apply_event(ClientPlayEvent::Play(PlayEvent::ContainerSetData {
            window_id: 3,
            property,
            value,
        }))
        .unwrap();
    }
    let screen = live.open_screen.as_ref().expect("furnace open");
    assert_eq!(screen.properties.get(&0), Some(&40));
    assert_eq!(screen.properties.get(&1), Some(&80));
    assert_eq!(screen.properties.get(&2), Some(&5));
    assert_eq!(screen.properties.get(&3), Some(&200));
    // The session map mirrors the same pairs keyed by window id so a
    // screen opening after the updates still shows them.
    assert_eq!(live.container_properties.get(&(3, 2)), Some(&5));
}

#[test]
fn container_set_data_before_open_survives_late_open() {
    let (mut live, _tx, _rx) = session_with_commands();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::ContainerSetData {
        window_id: 4,
        property: 0,
        value: 300,
    }))
    .unwrap();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::OpenScreen {
        window_id: 4,
        menu_type: 17, // minecraft:brewing_stand
        title_nbt: Vec::new(),
    }))
    .unwrap();
    assert_eq!(
        live.open_screen.as_ref().unwrap().properties.get(&0),
        Some(&300)
    );
}

#[test]
fn resource_pack_push_tracks_uuid_and_answers_accepted_loaded() {
    let (mut live, _tx, rx) = session_with_commands();
    let uuid = [7u8; 16];
    live.apply_event(ClientPlayEvent::Play(PlayEvent::ResourcePackPush {
        uuid,
        url: "https://packs.example.org/p.zip".to_string(),
        hash: "abcd".to_string(),
        forced: true,
        prompt_nbt: None,
    }))
    .unwrap();
    assert_eq!(live.server_resource_packs.back(), Some(&uuid));
    let first = rx.try_recv().expect("ACCEPTED response");
    let second = rx.try_recv().expect("SUCCESSFULLY_LOADED response");
    match first {
        WorkerCommand::ResourcePackResponse { uuid: u, status } => {
            assert_eq!(u, uuid);
            assert_eq!(status, megu_client::protocol::RESOURCE_PACK_ACCEPTED);
        }
        _ => panic!("expected ResourcePackResponse"),
    }
    match second {
        WorkerCommand::ResourcePackResponse { uuid: u, status } => {
            assert_eq!(u, uuid);
            assert_eq!(
                status,
                megu_client::protocol::RESOURCE_PACK_SUCCESSFULLY_LOADED
            );
        }
        _ => panic!("expected ResourcePackResponse"),
    }
}

#[test]
fn resource_pack_pop_discards_targeted_and_all() {
    let (mut live, _tx, rx) = session_with_commands();
    let (a, b) = ([1u8; 16], [2u8; 16]);
    for uuid in [a, b] {
        live.apply_event(ClientPlayEvent::Play(PlayEvent::ResourcePackPush {
            uuid,
            url: String::new(),
            hash: String::new(),
            forced: false,
            prompt_nbt: None,
        }))
        .unwrap();
    }
    while rx.try_recv().is_ok() {}

    // Targeted pop: only `a` leaves, one DISCARDED echo.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::ResourcePackPop {
        uuid: Some(a),
    }))
    .unwrap();
    assert_eq!(live.server_resource_packs.len(), 1);
    match rx.try_recv() {
        Ok(WorkerCommand::ResourcePackResponse { uuid, status }) => {
            assert_eq!(uuid, a);
            assert_eq!(status, megu_client::protocol::RESOURCE_PACK_DISCARDED);
        }
        _ => panic!("expected DISCARDED echo"),
    }

    // UUID-less pop clears everything and echoes per pack.
    live.apply_event(ClientPlayEvent::Play(PlayEvent::ResourcePackPop {
        uuid: None,
    }))
    .unwrap();
    assert!(live.server_resource_packs.is_empty());
    match rx.try_recv() {
        Ok(WorkerCommand::ResourcePackResponse { uuid, status }) => {
            assert_eq!(uuid, b);
            assert_eq!(status, megu_client::protocol::RESOURCE_PACK_DISCARDED);
        }
        _ => panic!("expected DISCARDED echo"),
    }
}

#[test]
fn executed_kernel_mode_drives_rebuild_budget_profile() {
    let (mut live, _tx) = session();
    live.executed_kernel_mode = ComputeKernelMode::LutBatch;
    let batched = live.mesh_rebuild_budget();
    live.executed_kernel_mode = ComputeKernelMode::RecomputeSwar;
    let streaming = live.mesh_rebuild_budget();
    assert!(batched >= 1 && streaming >= 1);
    assert!(
        streaming < batched,
        "RecomputeSwar = low-latency slice: {streaming} < {batched}"
    );
}

/// A non-positive work sample (first frame, or a headless caller that
/// only knows the period) must not feed the adaptive controllers — a
/// 0 ms "frame" would poison the P² quantiles low and read as
/// unbounded headroom.
#[test]
fn nonpositive_frame_work_skips_budget_feeds() {
    let (mut live, _tx) = session();
    let mut ui = UiState::new();
    for _ in 0..8 {
        live.record_frame_and_refresh_compact_debug_hud(1.0 / 60.0, 0.0, &mut ui);
    }
    assert!(
        live.p95_frame_ms().is_none(),
        "zero work samples must not bootstrap the P² estimate"
    );
    assert_eq!(live.autotuner_samples(), 0);
    assert_eq!(live.ducb_samples(), 0);
    assert_eq!(live.frame_budget_scale(), 1.0);
    assert_eq!(
        live.frame_timings.frame_count(),
        8,
        "HUD ring still records"
    );
}

#[test]
fn live_contraption_transform_interpolates_and_teleport_snaps() {
    let (mut live, _tx) = session();
    live.upsert_live_contraption_subworld(42, SubWorldTransform::IDENTITY, Vec::new(), Vec::new());
    let mut target = SubWorldTransform::IDENTITY;
    target.position = [2.0, 0.0, 0.0];
    assert!(live.set_live_contraption_transform(42, target));
    let mid = live
        .live_contraption_interpolated_transform(42, 0.5)
        .unwrap();
    assert_eq!(mid.position, [1.0, 0.0, 0.0]);

    target.position = [40.0, 0.0, 0.0];
    assert!(live.set_live_contraption_transform(42, target));
    let snapped = live
        .live_contraption_interpolated_transform(42, 0.0)
        .unwrap();
    assert_eq!(
        snapped.position,
        [40.0, 0.0, 0.0],
        "large corrections snap both endpoints instead of smearing"
    );
}

#[test]
fn live_ticks_feed_mspt_and_tps_telemetry() {
    let (mut live, _tx) = session();
    assert_eq!(live.frame_timings.tick_count(), 0);

    live.last_vfx_tick = Instant::now() - Duration::from_millis(150);
    live.poll([8.0, 20.0, 24.0], &[]);
    assert!(
        live.frame_timings.tick_count() > 0,
        "poll must push one tick sample per elapsed 50 ms step"
    );
    assert!(
        live.frame_timings.mspt_avg() > 0.0,
        "recorded tick durations must average above zero"
    );
    assert!(
        live.frame_timings.tps_avg() > 0.0,
        "a live mspt gives a positive TPS estimate"
    );

    // The samples must flow into the Compact Debug HUD copy path as well.
    let mut ui = megu_ui::state::UiState::new();
    ui.settings.qol.compact_debug_hud.enabled = true;
    live.record_frame_and_refresh_compact_debug_hud(1.0 / 60.0, 1.0 / 60.0, &mut ui);
    assert!(
        ui.hud.compact_debug_hud_data.mspt.is_some() && ui.hud.compact_debug_hud_data.tps.is_some(),
        "live tick samples must reach Compact Debug HUD mspt/tps"
    );
}

/// `explode`: knockback lands on the local player's velocity, every
/// destruction record marks its section dirty through the same path
/// `block_update` uses, the world counts the removals, and the packet's
/// large emitter particle spawns at the blast centre. Vanilla applies no
/// camera kick, so the landing-dip channel stays untouched.
#[test]
fn explosion_knockback_dirty_marks_removals_without_a_camera_kick() {
    let (mut live, _tx) = session();
    let camera_before = live.latest_camera_micro_offset();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::Explosion {
        x: 8.4,
        y: 65.2,
        z: -3.9,
        power: 4.0,
        records: vec![[0, 0, 0], [1, 2, 0], [-1, 0, 3]],
        knockback: [0.5, 1.0, -0.25],
        block_interaction: 1,
        small_particle_id: 22,
        large_particle_id: 21,
        sound_name: Some("minecraft:entity.generic.explode".to_string()),
        sound_id: None,
    }))
    .unwrap();
    assert_eq!(live.physics_state.vel, [0.5, 1.0, -0.25]);
    assert!(live.terrain_dirty);
    assert!(!live.dirty_terrain_coords.is_empty());
    assert_eq!(
        live.tactile_landing_impulse, 0.0,
        "vanilla has no explosion camera effect"
    );
    assert_eq!(live.latest_camera_micro_offset(), camera_before);
    assert_eq!(live.world.block_updates, 3);
    assert_eq!(live.vanilla_particles.len(), 1);
    let particle = live.vanilla_particles.particles().front().unwrap();
    assert_eq!(particle.kind, VanillaParticleKind::ExplosionEmitter);
    assert_eq!(particle.pos, [8.4, 65.2, -3.9]);
    assert_eq!(particle.vel, [1.0, 0.0, 0.0]);
}

/// `PrimedTnt.tick()` runs on the client and calls
/// `level.addParticle(ParticleTypes.SMOKE, x, y + 0.5, z, 0.0, 0.0, 0.0)`
/// once per tick while the fuse it just decremented stays positive. The
/// session's 20 Hz sim tick owns the spawn, so the smoke has to reach the
/// live particle store the renderer draws from — one `Smoke` per tick,
/// zero velocity, half a block above the entity origin.
#[test]
fn primed_tnt_client_tick_spawns_one_zero_velocity_smoke_per_tick() {
    let (mut live, _tx) = session();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::AddEntity {
        eid: 7,
        uuid: [3u8; 16],
        entity_type: 106,
        x: 4.0,
        y: 70.0,
        z: -2.0,
        pitch: 0.0,
        yaw: 0.0,
        head_yaw: 0.0,
        data: 0,
        vx: 0.0,
        vy: 0.0,
        vz: 0.0,
    }))
    .unwrap();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::SetEntityData {
        eid: 7,
        // index 8 / serializer 1 (`VarInt`) / fuse 80, index 9 /
        // serializer 14 (`BlockState`) / 3853, then the 0xFF terminator.
        raw_entries: vec![8, 1, 80, 9, 14, 0x8d, 0x1e, 0xff],
    }))
    .unwrap();
    // The rig reads the fuse the tick decrements.
    assert_eq!(
        live.world
            .entity_visual_state(7)
            .and_then(|visual| visual.tnt_fuse),
        Some(80)
    );

    for _ in 0..20 {
        live.emit_primed_tnt_fuse_smoke();
    }
    assert_eq!(live.vanilla_particles.len(), 20);
    for particle in live.vanilla_particles.particles() {
        assert_eq!(particle.kind, VanillaParticleKind::Smoke);
        assert_eq!(
            particle.pos,
            [4.0, 70.5, -2.0],
            "vanilla spawns the fuse smoke at y + 0.5"
        );
        assert_eq!(
            particle.vel, [0.0; 3],
            "the fuse smoke carries exactly zero velocity"
        );
    }
    assert_eq!(
        live.world
            .entity_visual_state(7)
            .and_then(|visual| visual.tnt_fuse),
        Some(60),
        "twenty client ticks burn twenty fuse ticks"
    );

    // The fuse burns down through 59 more smoking ticks (60 -> 1); the tick
    // that lands on zero is silent, and nothing smokes afterwards.
    for _ in 0..60 {
        live.emit_primed_tnt_fuse_smoke();
    }
    assert_eq!(
        live.world
            .entity_visual_state(7)
            .and_then(|visual| visual.tnt_fuse),
        Some(0)
    );
    let spent = live.vanilla_particles.len();
    assert_eq!(spent, 20 + 59);
    live.emit_primed_tnt_fuse_smoke();
    assert_eq!(
        live.vanilla_particles.len(),
        spent,
        "a spent fuse never smokes again"
    );
}

#[test]
fn open_sign_editor_sets_pending_for_window() {
    let (mut live, _tx) = session();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::OpenSignEditor {
        pos: [10, 64, -20],
        front_side: true,
    }))
    .unwrap();
    assert_eq!(live.take_pending_sign_editor(), Some(((10, 64, -20), true)));
    assert_eq!(live.take_pending_sign_editor(), None);
}

#[test]
fn open_sign_editor_back_side_pending() {
    let (mut live, _tx) = session();
    live.apply_event(ClientPlayEvent::Play(PlayEvent::OpenSignEditor {
        pos: [-3, 70, 42],
        front_side: false,
    }))
    .unwrap();
    assert_eq!(live.take_pending_sign_editor(), Some(((-3, 70, 42), false)));
}

#[test]
fn send_update_sign_queues_worker_command() {
    let (live, _tx, rx) = session_with_commands();
    let lines: [String; 4] = [
        "Hello".to_owned(),
        "看板".to_owned(),
        String::new(),
        "four".to_owned(),
    ];
    assert!(live.send_update_sign((10, 64, -20), true, lines.clone()));
    match rx.try_recv() {
        Ok(WorkerCommand::UpdateSign {
            pos,
            is_front,
            lines: got,
        }) => {
            assert_eq!(pos, (10, 64, -20));
            assert!(is_front);
            assert_eq!(got, lines);
        }
        _ => panic!("expected UpdateSign command"),
    }
}

#[test]
fn entity_contact_shadow_quads_ground_mobs_at_their_feet() {
    let (mut live, _tx) = session();
    live.vanilla_plus_cfg.nature.enabled = true;
    let state_count = live.world.state_count;
    super::seed_air_column(&mut live, state_count);
    // Solid floor: fill the whole section under y=64 with an opaque
    // builtin state so the collision probe reports a top of 64.0.
    {
        use megu_client::world::StoredSection;
        let floor: StoredSection = StoredSection {
            palette: megu_kernel::PalettedSection::new_single_bounded(5, state_count).unwrap(),
            block_light: megu_client_mesh::CompactLight::Uniform(0),
            sky_light: megu_client_mesh::CompactLight::Uniform(0),
            biomes: [0; 64],
            has_non_air: true,
        };
        let col = live.world.columns.get_mut(&(0, 0)).unwrap();
        // y in [48, 63] -> section index 7 for min_y = -64.
        col.sections[7] = floor;
    }

    // Zombie (type 124, biped) stands on the floor.
    add_entity(&mut live, 30, 124, [0.0, 64.0, 0.0]);
    // Item drop (type 58) never gets a contact shadow.
    add_entity(&mut live, 31, 58, [2.0, 64.0, 0.0]);

    let quads = live.entity_contact_shadow_quads();
    assert_eq!(quads.len(), 1, "only the mob grounds: {quads:?}");
    let quad = quads[0];
    assert_eq!(quad.entity_id, 30);
    assert_eq!(quad.normal, [0.0, 1.0, 0.0]);
    assert!(
        quad.positions.iter().all(|p| p[1] == 64.015),
        "shadow plane must float 0.015 above the floor: {:?}",
        quad.positions
    );
    // Width follows `rig.width * 0.85` (zombie: 0.6 -> 0.51 span).
    let span = quad.positions[1][0] - quad.positions[0][0];
    assert!(
        (span - 0.51).abs() < 1e-4,
        "shadow span must track rig width: {span}"
    );
    assert_eq!(quad.height_above_floor, 0.0);
    assert!(
        (quad.rgba[3] - 0.30).abs() < 1e-4,
        "grounded alpha must be full: {:?}",
        quad.rgba
    );

    // Hopping fades the shadow; airborne > 2.5 drops it entirely.
    live.set_entity_position(30, [0.0, 65.0, 0.0]);
    let quads = live.entity_contact_shadow_quads();
    assert_eq!(quads.len(), 1);
    assert!(
        (quads[0].rgba[3] - 0.18).abs() < 1e-3,
        "1-block hop must fade the shadow: {:?}",
        quads[0].rgba
    );
    live.set_entity_position(30, [0.0, 67.0, 0.0]);
    assert!(live.entity_contact_shadow_quads().is_empty());
}

/// `EntityRenderDispatcher.renderShadow` (`gkh`) end to end: a zombie
/// (type 124, `shadowRadius` 0.5) standing on a lit full-cube floor emits
/// one top-face quad per accepted scan cell, gated to the staged set and
/// the 16-block distance fade — the Vanilla preset's stock shadow.
#[test]
#[cfg(megu_vanilla_data)]
fn entity_shadow_quads_walk_the_vanilla_block_scan() {
    let (mut live, _tx) = session();
    let state_count = live.world.state_count;
    super::seed_air_column(&mut live, state_count);
    // The shadow gate needs `isFullCube` (unit collision box) *and*
    // `getMaxLocalRawBrightness > 3`: pick a real full-cube state out of
    // the loaded table rather than pinning an id, and drive the floor
    // section's block light to 15 so the light gate passes at night too.
    let mut scratch = Vec::new();
    let floor_state = (1..state_count as u32)
        .find(|&state| live.entity_shadow_cell_is_full_cube(state, 0, 63, 0, &mut scratch))
        .expect("the builtin block table has a full-cube state");
    {
        use megu_client::world::StoredSection;
        let floor = StoredSection {
            palette: megu_kernel::PalettedSection::new_single_bounded(floor_state, state_count)
                .unwrap(),
            block_light: megu_client_mesh::CompactLight::Uniform(15),
            sky_light: megu_client_mesh::CompactLight::Uniform(0),
            biomes: [0; 64],
            has_non_air: true,
        };
        let col = live.world.columns.get_mut(&(0, 0)).unwrap();
        // y in [48, 63] -> section index 7 for min_y = -64.
        col.sections[7] = floor;
    }

    // Zombie (type 124) stands on the floor; camera 8 blocks south.
    add_entity(&mut live, 30, 124, [0.5, 64.0, 0.5]);
    let staged = std::collections::HashSet::from([30]);
    let eye = [0.5, 65.0, 8.5];

    let quads = live.entity_shadow_quads(eye, &staged);
    assert!(!quads.is_empty(), "lit floor under a mob must shadow");
    assert!(quads.iter().all(|quad| quad.entity_id == 30));
    assert!(
        quads.iter().all(|quad| quad.quad.normal == [0.0, 1.0, 0.0]),
        "shadow quads are up-facing top faces: {quads:?}"
    );
    // Quads sit on cell top faces lifted by the 1/64 view-offset stand-in.
    for quad in &quads {
        let y = quad.quad.positions[0][1];
        assert!(
            (y - 63.015_625).abs() < 1e-4 || (y - 64.015_625).abs() < 1e-4,
            "quad must ride a floor-cell top face + lift: {y}"
        );
        // Darkness rides the packed-RGB tint lane.
        let packed = quad.quad.tint_index as u32;
        assert_eq!(packed & 0x0100_0000, 0x0100_0000);
        assert_eq!(packed & (1 << 30), 1 << 30);
    }
    // The centre cell `[0, 1] × [0, 1]` under the entity carries subdivided
    // disc shadow quads; a radius-0.5 kernel never reaches the `(2,*,*)` column.
    assert!(quads.iter().any(|quad| {
        quad.quad
            .positions
            .iter()
            .all(|p| (0.0..=1.0).contains(&p[0]) && (0.0..=1.0).contains(&p[2]))
    }));
    assert!(quads
        .iter()
        .all(|quad| { quad.quad.positions.iter().all(|p| p[0] < 2.0 && p[2] < 2.0) }));

    // Render-gate drop: an unstaged entity leaves no shadow behind.
    assert!(live
        .entity_shadow_quads(eye, &std::collections::HashSet::new())
        .is_empty());
    // Distance fade: past `1 - dist²/256 <= 0` (16 blocks) nothing draws.
    live.set_entity_position(30, [0.5, 64.0, 40.5]);
    assert!(live.entity_shadow_quads(eye, &staged).is_empty());
}

/// Blindness rides its own lane: remaining ticks (or `u32::MAX` for the
/// infinite sentinel), independent of the darkness blend.
#[test]
fn fog_mob_effect_state_reports_both_lanes() {
    let (mut live, _tx) = session();
    let player = 7;
    live.player_entity_id = Some(player);
    let effects = live.mob_effects.entry(player).or_default();
    effects.insert(
        BLINDNESS_EFFECT_ID,
        LiveMobEffect {
            amplifier: 0,
            duration: -1,
            flags: 0,
            blend_factor: 1.0,
            blend_factor_previous: 1.0,
        },
    );
    effects.insert(
        DARKNESS_EFFECT_ID,
        LiveMobEffect {
            amplifier: 0,
            duration: 100,
            flags: 0,
            blend_factor: 0.25,
            blend_factor_previous: 0.5,
        },
    );
    let (blindness, darkness, blend) = live.fog_mob_effect_state();
    assert_eq!(blindness, Some(u32::MAX), "infinite sentinel -> u32::MAX");
    assert_eq!(darkness, Some(100));
    // status_effect_accumulator starts at 0 -> partialTick 0 -> previous.
    assert_eq!(blend, 0.5);
    // Mid-tick the lerp moves toward the current factor.
    live.status_effect_accumulator = 0.025;
    let (_, _, blend) = live.fog_mob_effect_state();
    assert!(
        (blend - 0.375).abs() < 1e-6,
        "partialTick 0.5 lerp: {blend}"
    );
}

#[test]
fn the_foil_predicate_follows_the_bytecode() {
    let enchanted = {
        let mut stack = stack(item_id("minecraft:diamond_sword"));
        stack.added.push(megu_client::protocol::ItemComponentPatch {
            type_id: 9, // minecraft:enchantments
            data: vec![1, 0x1d, 0x05, 0x00],
        });
        stack
    };
    let plain = stack(item_id("minecraft:diamond_sword"));
    assert!(item_stack_has_foil(&enchanted));
    assert!(!item_stack_has_foil(&plain));

    // `minecraft:enchantment_glint_override` (18) wins over any
    // enchantment component in both directions.
    let mut suppressed = enchanted.clone();
    suppressed
        .added
        .push(megu_client::protocol::ItemComponentPatch {
            type_id: 18,
            data: vec![0],
        });
    assert!(!item_stack_has_foil(&suppressed));
    let mut forced = plain.clone();
    forced
        .added
        .push(megu_client::protocol::ItemComponentPatch {
            type_id: 18,
            data: vec![1],
        });
    assert!(item_stack_has_foil(&forced));
    // An explicitly removed override falls back to the enchantments.
    let mut removed = enchanted.clone();
    removed.removed.push(18);
    assert!(item_stack_has_foil(&removed));

    // `minecraft:stored_enchantments` (23) is the enchanted book's
    // prototype-override proxy, never a glint for a plain stack.
    let mut book = stack(item_id("minecraft:enchanted_book"));
    book.added.push(megu_client::protocol::ItemComponentPatch {
        type_id: 23,
        data: vec![1, 0x1d, 0x05, 0x00],
    });
    assert!(item_stack_has_foil(&book));
    let mut blank_book = stack(item_id("minecraft:enchanted_book"));
    blank_book
        .added
        .push(megu_client::protocol::ItemComponentPatch {
            type_id: 23,
            data: vec![0],
        });
    assert!(
        !item_stack_has_foil(&blank_book),
        "an empty stored_enchantments list grants no glint"
    );
}

#[test]
fn dyed_tint_reads_the_component_and_fails_closed() {
    let mut stack = stack(item_id("minecraft:leather_chestplate"));
    assert_eq!(item_stack_dyed_tint(&stack), None);
    stack.added.push(megu_client::protocol::ItemComponentPatch {
        type_id: 24, // minecraft:dyed_color: rgb + show_in_tooltip
        data: vec![0x00, 0x40, 0x80, 0xc0, 0x01],
    });
    let tint = item_stack_dyed_tint(&stack).unwrap();
    assert!((tint[0] - 64.0 / 255.0).abs() < 1e-6);
    assert!((tint[1] - 128.0 / 255.0).abs() < 1e-6);
    assert!((tint[2] - 192.0 / 255.0).abs() < 1e-6);
    // A truncated payload is not a dye colour.
    stack.added.last_mut().unwrap().data.truncate(3);
    assert_eq!(item_stack_dyed_tint(&stack), None);
}

#[test]
fn equipment_stacks_reach_the_appearance_seam() {
    let (mut live, _tx) = session();
    // A helmet and an enchanted chestplate in the vanilla armor slots.
    for (slot, components) in [
        (5u8, vec![]),
        (
            4u8,
            vec![megu_client::protocol::ItemComponentPatch {
                type_id: 9,
                data: vec![1, 0x1d, 0x05, 0x00],
            }],
        ),
    ] {
        let item = if slot == 5 {
            item_id("minecraft:diamond_helmet")
        } else {
            item_id("minecraft:diamond_chestplate")
        };
        let mut wire = Vec::new();
        write_varint(&mut wire, 1);
        write_varint(&mut wire, item);
        write_varint(&mut wire, components.len() as i32);
        write_varint(&mut wire, 0);
        for patch in &components {
            write_varint(&mut wire, patch.type_id);
            wire.extend_from_slice(&patch.data);
        }
        live.apply_event(ClientPlayEvent::Play(PlayEvent::SetEquipment {
            eid: 9,
            entries: vec![megu_client::protocol::EquipmentEntry {
                slot,
                item_wire: wire,
            }],
        }))
        .unwrap();
    }
    let chest = live.entity_equipment_stack(9, 4).unwrap();
    assert_eq!(chest.item_id, item_id("minecraft:diamond_chestplate"));
    assert!(item_stack_has_foil(chest));
    assert!(live.entity_equipment_stack(9, 5).is_some());
    assert!(live.entity_equipment_stack(9, 2).is_none());
}

#[test]
fn voxel_clouds_follow_the_atmosphere_gate() {
    let (mut live, _tx) = session();
    live.vanilla_plus_cfg.nature.enabled = true;
    live.refresh_voxel_clouds();
    assert!(
        live.subworlds.get(CLOUD_SUBWORLD_ID).is_some(),
        "overworld default must emit a layered cloud sheet"
    );

    // Nether/End semantics: no skylight -> no cloud sheet.
    live.world.dimension.has_skylight = false;
    live.refresh_voxel_clouds();
    assert!(
        live.subworlds.get(CLOUD_SUBWORLD_ID).is_none(),
        "skylight-less dimension must drop the cloud sheet"
    );

    // Back to the overworld: clouds return ...
    live.world.dimension.has_skylight = true;
    live.refresh_voxel_clouds();
    assert!(live.subworlds.get(CLOUD_SUBWORLD_ID).is_some());

    // ... then the vacuum-orbit blend (zero atmosphere density)
    // removes them again.
    live.atmosphere_blender
        .set_target(AtmosphereParams::vacuum_orbit());
    live.atmosphere_blender.snap_to_target();
    live.refresh_voxel_clouds();
    assert!(
        live.subworlds.get(CLOUD_SUBWORLD_ID).is_none(),
        "vacuum atmosphere must suppress voxel clouds"
    );
}

/// Every session→worker push goes through `send_cmd`, so a dead worker is
/// visible in `outgoing_cmd_drops` instead of the input vanishing.
#[test]
fn outgoing_cmd_drops_counts_a_dead_worker() {
    let (_incoming_tx, incoming) = mpsc::channel();
    let (outgoing, outgoing_rx) = mpsc::sync_channel(1);
    drop(outgoing_rx);
    let mut live = LiveSession::with_channels(incoming, outgoing);
    assert_eq!(live.outgoing_cmd_drops(), 0);
    live.swing(0);
    assert_eq!(
        live.outgoing_cmd_drops(),
        1,
        "a command the dead worker never received must be counted"
    );
}
