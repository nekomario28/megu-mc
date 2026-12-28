use super::*;
use crate::generation_math::{sha256, Xor};
use crate::nbt::{NbtString, Tag};
use crate::structure_transform::{Mirror, Rotation};
use std::collections::BTreeMap;
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|v| format!("{v:02x}")).collect()
}
#[test]
fn fossil_template_admission_rejects_unhandled_data() {
    let reg = crate::block_registry::breg().unwrap();
    let bone = reg.state_of("minecraft:bone_block", None);
    for kind in 0..4 {
        let mut template = Template {
            size: (1, 1, 1),
            palettes: vec![vec![BlockInfo {
                pos: (0, 0, 0),
                state: bone,
                nbt: None,
            }]],
            entities: vec![],
        };
        let mut processors = Vec::new();
        match kind {
            0=>template.palettes[0][0].nbt=Some(Tag::Compound(BTreeMap::new())),
            1=>template.entities.push(EntityInfo {pos:[0.0;3],block_pos:(0,0,0),nbt:Tag::Compound(BTreeMap::new())}),
            2=>template.palettes[0][0].state=reg.state_of("minecraft:torch",None),
            _=>processors=Processor::list(&crate::json::jparse(br#"{"processors":[{"processor_type":"minecraft:rule","rules":[{"input_predicate":{"predicate_type":"minecraft:always_true"},"location_predicate":{"predicate_type":"minecraft:always_true"},"output_state":{"Name":"minecraft:torch"}}]}]}"#).unwrap(),reg).unwrap(),
        }
        assert!(
            template.validate_solid_placement(&processors, reg).is_err(),
            "unhandled template input {kind} passed fossil admission"
        );
    }
}

/// The native fixture is the expectation. The same two-cell template (a chest with
/// explicit contents and a stone block) placed at 10,80,10 with no rotation and with
/// 90 degrees must write the same cells, the same rotated state and the same staged
/// contents as the captured native rows. Reading the fixture instead of restating it
/// is the point: drift fails against what the game actually did.
#[test]
fn template_container_items_match_native_placement() {
    // Touches process-global generator/registry state; serialized on the world guard.
    let _guard = crate::world_guard();
    let reg = crate::block_registry::breg().unwrap();
    let chest = reg.state_of("minecraft:chest", None);
    let stone = reg.state_of("minecraft:stone", None);
    let mut items = std::collections::BTreeMap::new();
    items.insert(
        NbtString::text("Items"),
        Tag::List(
            10,
            vec![
                container_entry(0, "minecraft:redstone", 3),
                container_entry(2, "minecraft:diamond", 1),
            ],
        ),
    );
    let template = Template {
        // Same two cells as the fixture rows compared below: the items chest at the
        // template origin and the stone block at (1,0,1).
        size: (2, 1, 2),
        palettes: vec![vec![
            BlockInfo { pos: (0, 0, 0), state: chest, nbt: Some(Tag::Compound(items)) },
            BlockInfo { pos: (1, 0, 1), state: stone, nbt: None },
        ]],
        entities: Vec::new(),
    };
    assert!(template.validate_placement().is_ok());

    for (case, rotation) in [
        ("none", crate::structure_transform::Rotation::None),
        ("clockwise_90", crate::structure_transform::Rotation::Clockwise90),
    ] {
        let rows: Vec<Vec<String>> = include_str!("../tests/data/template_init_1211.tsv")
            .lines()
            .map(|line| line.split('\t').map(str::to_owned).collect())
            .filter(|f: &Vec<String>| f[0] == case)
            // This template is the items chest and the stone block. The fixture's other
            // rows are the loot-table chest (refused) and the sign (not staged yet).
            .filter(|f: &Vec<String>| f[4] == "absent" || f[5] != "-")
            .collect();
        let cells: Vec<(i32, i32, i32)> = rows.iter().map(|f| parse_cell(&f[2])).collect();
        let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).unwrap();
        let mut ctx = crate::generation_context::FC::new(&mut g);
        ctx.test_no_terrain = true;
        let air = reg.state_of("minecraft:air", None);
        // The bounded edge pass reads the six neighbours of every written cell, and
        // a scripted world panics rather than inventing terrain for an unprovided one.
        for cell in &cells {
            ctx.test_base_cell(*cell, air);
            for (dx, dy, dz) in [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)] {
                ctx.test_base_cell((cell.0 + dx, cell.1 + dy, cell.2 + dz), air);
            }
        }
        let mut rng = crate::generation_math::Xor::seed_worldgen(7);
        let placement = Placement {
            origin: (10, 80, 10),
            pivot: (0, 0, 0),
            mirror: crate::structure_transform::Mirror::None,
            rotation,
        };
        let clip = [0, 0, 0, 31, 255, 31];
        assert!(template
            .place_blocks(&mut ctx, &mut rng, placement, &[], clip)
            .is_ok());

        for field in &rows {
            let cell = parse_cell(&field[2]);
            let placed = ctx.get(cell.0, cell.1, cell.2);
            // A state with no properties is written without brackets.
            let (name, props) = match field[3].split_once('[') {
                Some((name, props)) => (name, props.trim_end_matches(']')),
                None => (field[3].as_str(), ""),
            };
            assert_eq!(reg.name_of(placed), name, "{case} {} state", field[2]);
            for property in props.split(',').filter(|p| !p.is_empty()) {
                let (key, value) = property.split_once('=').unwrap();
                assert_eq!(
                    reg.get_prop(placed, key).as_deref(),
                    Some(value),
                    "{case} {} property {key}",
                    field[2]
                );
            }
            let staged: Vec<_> = ctx
                .payloads
                .iter()
                .filter(|(p, _)| *p == cell)
                .filter_map(|(_, v)| match v {
                    crate::generation_payload::GenerationPayload::Container { slots, .. } => {
                        Some(slots.clone())
                    }
                    _ => None,
                })
                .next()
                .unwrap_or_default();
            assert_eq!(
                staged,
                parse_native_contents(&field[5]),
                "{case} {} contents",
                field[2]
            );
        }
        assert_eq!(ctx.payloads.len(), 1, "{case}: one NBT cell stages contents");
    }
}

/// The handoff the fixture cannot show: staged contents must reach the one live
/// container store, and survive a save/reload, or a placed chest is right in the
/// generation layer and empty in game.
#[test]
fn staged_container_contents_reach_the_store_and_survive_a_save() {
    if crate::test_support::isolated_world_test() {
        return;
    }
let _guard = crate::world_guard();

    let reg = crate::block_registry::breg().unwrap();
    let chest = reg.state_of("minecraft:chest", None);
    let mut items = std::collections::BTreeMap::new();
    items.insert(
        NbtString::text("Items"),
        Tag::List(10, vec![container_entry(0, "minecraft:redstone", 3)]),
    );
    let template = Template {
        size: (1, 1, 1),
        palettes: vec![vec![BlockInfo { pos: (0, 0, 0), state: chest, nbt: Some(Tag::Compound(items)) }]],
        entities: Vec::new(),
    };
    let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).unwrap();
    {
        let mut ctx = crate::generation_context::FC::new(&mut g);
        ctx.test_no_terrain = true;
        let cell = (2, 70, 2);
        ctx.test_base_cell(cell, reg.state_of("minecraft:air", None));
        for (dx, dy, dz) in [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)] {
            ctx.test_base_cell((cell.0 + dx, cell.1 + dy, cell.2 + dz), reg.state_of("minecraft:air", None));
        }
        let mut rng = crate::generation_math::Xor::seed_worldgen(3);
        let placement = Placement {
            origin: cell,
            pivot: (0, 0, 0),
            mirror: crate::structure_transform::Mirror::None,
            rotation: crate::structure_transform::Rotation::None,
        };
        assert!(template
            .place_blocks(&mut ctx, &mut rng, placement, &[], [0, 0, 0, 31, 255, 31])
            .is_ok());
        assert_eq!(ctx.payloads.len(), 1, "placement stages the contents");
        let mut staged = std::mem::take(&mut ctx.payloads);
        g.stage_payloads((0, 0), &mut staged);
    }
    let staged = g.take_staged_payloads();
    assert_eq!(staged.len(), 1, "the generator holds the staged contents once");
    assert!(g.take_staged_payloads().is_empty(), "taking them twice yields nothing");
    crate::materialize_generation_payloads(staged);
    let redstone = megu_proto::item_id_by_name("minecraft:redstone").map(i64::from).unwrap();
    assert_eq!(
        crate::unified_block_entities().lock().unwrap_or_else(|e| e.into_inner()).container_items(crate::ow_block((2, 70, 2))).cloned(),
        Some([(0i16, (redstone, 3u8, Vec::new()))].into_iter().collect()),
        "the live store holds what the template staged"
    );
    // Save and reload: the contents must come back, not just the block.
    let dir = std::env::temp_dir().join(format!(
        "megu-structure-template-anvil-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    crate::save_world_in(&dir).unwrap();
    crate::unified_block_entities().lock().unwrap_or_else(|e| e.into_inner()).clear();
    crate::load_world_in(&dir).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        crate::unified_block_entities().lock().unwrap_or_else(|e| e.into_inner()).container_items(crate::ow_block((2, 70, 2))).cloned(),
        Some([(0i16, (redstone, 3u8, Vec::new()))].into_iter().collect()),
        "a saved container comes back with its contents"
    );
    crate::unified_block_entities().lock().unwrap_or_else(|e| e.into_inner()).remove(crate::ow_block((2, 70, 2)));
}

/// The window a player opens reads the same store the handoff writes, so the packet
/// carries what the template staged. This is the claim "packet NBT" made concrete for
/// a container; if a later change copies the contents somewhere else, this fails.
#[test]
fn a_placed_chest_shows_its_staged_contents_in_the_open_window() {
    use crate::effect_tests::client_pair;
    let reg = crate::block_registry::breg().unwrap();
    let redstone = megu_proto::item_id_by_name("minecraft:redstone").map(i64::from).unwrap();
    let pos = crate::ContainerKey::ow((2, 70, 2));
    crate::unified_block_entities()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert_container_items(
            crate::ow_block((2, 70, 2)),
            [(0i16, (redstone, 3u8, Vec::new()))].into_iter().collect(),
        );
    let (client, mut receiver) = client_pair();
    let inv = client.inv.lock().unwrap_or_else(|e| e.into_inner()).clone();
    crate::open_chest_window(
        &mut client.sock.lock().unwrap_or_else(|e| e.into_inner()),
        pos,
        None,
        &inv,
        "Chest",
        1,
    );
    // 0x33 opens the window, 0x13 carries the slots.
    let (id, _) = crate::read_packet(&mut receiver, std::time::Instant::now() + std::time::Duration::from_secs(2))
        .expect("the open-window packet");
    assert_eq!(id, 0x33, "an open-window packet precedes the items");
    let (id, payload) = crate::read_packet(&mut receiver, std::time::Instant::now() + std::time::Duration::from_secs(2))
        .expect("the window-items packet");
    assert_eq!(id, 0x13, "window items come after the screen");
    let mut at = 0usize;
    let mut varint = || {
        let mut value = 0u32;
        let mut shift = 0;
        loop {
            let byte = payload[at];
            at += 1;
            value |= ((byte & 0x7f) as u32) << shift;
            if byte & 0x80 == 0 {
                return value;
            }
            shift += 7;
        }
    };
    assert_eq!(varint(), 1, "window id");
    let _state = varint();
    assert_eq!(varint(), 27 + 36, "chest slots plus the player inventory");
    assert_eq!(varint(), 3, "slot 0 holds the staged count");
    assert_eq!(varint(), redstone as u32, "slot 0 holds the staged item");
    assert_eq!(varint(), 0, "the staged stack carries no components");

    // The same window over an empty store: the packet follows the store, not a copy.
    crate::unified_block_entities()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove_container_items(crate::ow_block((2, 70, 2)));
    crate::open_chest_window(
        &mut client.sock.lock().unwrap_or_else(|e| e.into_inner()),
        pos,
        None,
        &inv,
        "Chest",
        1,
    );
    let _ = crate::read_packet(&mut receiver, std::time::Instant::now() + std::time::Duration::from_secs(2));
    let (id, payload) = crate::read_packet(&mut receiver, std::time::Instant::now() + std::time::Duration::from_secs(2))
        .expect("the second window-items packet");
    assert_eq!(id, 0x13);
    let mut at = 0usize;
    let mut varint = || {
        let mut value = 0u32;
        let mut shift = 0;
        loop {
            let byte = payload[at];
            at += 1;
            value |= ((byte & 0x7f) as u32) << shift;
            if byte & 0x80 == 0 {
                return value;
            }
            shift += 7;
        }
    };
    let _ = varint();
    let _ = varint();
    assert_eq!(varint(), 27 + 36);
    assert_eq!(
        varint(),
        0,
        "an empty store must show an empty slot, so the window is not a stale copy"
    );
    let _ = reg;
}

/// The fixture's sign row, end to end: the template's `front_text` decodes to four
/// lines, placement stages them, and the handoff writes them into the sign store so
/// the chunk packet carries the text.
#[test]
fn template_sign_text_matches_native_and_reaches_the_sign_store() {
    // The run writes the process-global `signs()` store.
    let _guard = crate::test_support::global_world_test_guard();
    use crate::generation_payload::GenerationPayload;
    let reg = crate::block_registry::breg().unwrap();
    let sign_state = reg.state_of("minecraft:oak_sign", None);
    let stone = reg.state_of("minecraft:stone", None);
    // The native fixture's raw form for the first line, so this test starts from the
    // captured shape rather than from what the port happens to emit.
    let rows: Vec<Vec<String>> = include_str!("../tests/data/template_init_1211.tsv")
        .lines()
        .map(|l| l.split('\t').map(str::to_owned).collect())
        .filter(|f: &Vec<String>| f[0] == "none" && f[6] != "-")
        .collect();
    assert_eq!(rows.len(), 1, "the fixture carries exactly one sign row");
    let native_text = rows[0][6].clone();
    let first_message = native_text.split('|').next().unwrap().to_string();
    let mut front = std::collections::BTreeMap::new();
    front.insert(
        NbtString::text("messages"),
        Tag::List(
            8,
            vec![
                Tag::String(NbtString::text(&first_message)),
                Tag::String(NbtString::text("\"\"")),
                Tag::String(NbtString::text("\"\"")),
                Tag::String(NbtString::text("\"\"")),
            ],
        ),
    );
    let mut tag = std::collections::BTreeMap::new();
    tag.insert(
        NbtString::text("front_text"),
        Tag::Compound(front),
    );
    let template = Template {
        size: (2, 2, 2),
        palettes: vec![vec![
            BlockInfo { pos: (1, 0, 1), state: stone, nbt: None },
            BlockInfo { pos: (1, 1, 1), state: sign_state, nbt: Some(Tag::Compound(tag)) },
        ]],
        entities: Vec::new(),
    };
    assert!(template.validate_placement().is_ok());

    let cell = parse_cell(&rows[0][2]);
    let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).unwrap();
    {
        let mut ctx = crate::generation_context::FC::new(&mut g);
        ctx.test_no_terrain = true;
        let air = reg.state_of("minecraft:air", None);
        for base in [cell, (cell.0, cell.1 - 1, cell.2)] {
            ctx.test_base_cell(base, air);
            for (dx, dy, dz) in
                [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)]
            {
                ctx.test_base_cell((base.0 + dx, base.1 + dy, base.2 + dz), air);
            }
        }
        let mut rng = crate::generation_math::Xor::seed_worldgen(11);
        let placement = Placement {
            origin: (10, 80, 10),
            pivot: (0, 0, 0),
            mirror: crate::structure_transform::Mirror::None,
            rotation: crate::structure_transform::Rotation::None,
        };
        assert!(template
            .place_blocks(&mut ctx, &mut rng, placement, &[], [0, 0, 0, 31, 255, 31])
            .is_ok());
        let staged = ctx
            .payloads
            .iter()
            .find(|(p, _)| *p == cell)
            .map(|(_, v)| v.clone())
            .expect("the sign cell stages a payload");
        assert_eq!(
            staged,
            GenerationPayload::Sign(["Hi".into(), String::new(), String::new(), String::new()]),
            "the template's front_text decodes to four lines"
        );
        assert_eq!(
            reg.name_of(ctx.get(cell.0, cell.1, cell.2)),
            "minecraft:oak_sign"
        );
        let mut staged_all = std::mem::take(&mut ctx.payloads);
        g.stage_payloads((0, 0), &mut staged_all);
    }
    crate::materialize_generation_payloads(g.take_staged_payloads());
    assert_eq!(
        crate::unified_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .sign((crate::worldgen::DimId::Overworld, cell.0, cell.1, cell.2))
            .map(|s| s.front_lines.clone()),
        Some(["Hi".to_string(), String::new(), String::new(), String::new()]),
        "the sign store holds the front lines the template carried"
    );
    crate::unified_block_entities()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove_sign((crate::worldgen::DimId::Overworld, cell.0, cell.1, cell.2));
}

/// A furnace's `Items` belong in `furnaces()`, not `chests()`: the furnace window reads
/// that store, so a misplaced staging would look like an empty furnace forever.
#[test]
fn template_furnace_contents_reach_the_furnace_store() {
    // Touches process-global generator/registry state; serialized on the world guard.
    let _guard = crate::world_guard();
    use crate::generation_payload::{ContainerKind, GenerationPayload};
    let reg = crate::block_registry::breg().unwrap();
    let furnace = reg.state_of("minecraft:furnace", None);
    let mut items = std::collections::BTreeMap::new();
    items.insert(
        NbtString::text("Items"),
        Tag::List(
            10,
            vec![
                container_entry(0, "minecraft:iron_ore", 2),
                container_entry(1, "minecraft:coal", 5),
            ],
        ),
    );
    let template = Template {
        size: (1, 1, 1),
        palettes: vec![vec![BlockInfo {
            pos: (0, 0, 0),
            state: furnace,
            nbt: Some(Tag::Compound(items)),
        }]],
        entities: Vec::new(),
    };
    assert!(template.validate_placement().is_ok());
    let cell = (3, 71, 3);
    let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).unwrap();
    {
        let mut ctx = crate::generation_context::FC::new(&mut g);
        ctx.test_no_terrain = true;
        let air = reg.state_of("minecraft:air", None);
        ctx.test_base_cell(cell, air);
        for (dx, dy, dz) in [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)] {
            ctx.test_base_cell((cell.0 + dx, cell.1 + dy, cell.2 + dz), air);
        }
        let mut rng = crate::generation_math::Xor::seed_worldgen(13);
        let placement = Placement {
            origin: cell,
            pivot: (0, 0, 0),
            mirror: crate::structure_transform::Mirror::None,
            rotation: crate::structure_transform::Rotation::None,
        };
        assert!(template
            .place_blocks(&mut ctx, &mut rng, placement, &[], [0, 0, 0, 31, 255, 31])
            .is_ok());
        assert_eq!(
            ctx.payloads.first().map(|(_, v)| v.clone()),
            Some(GenerationPayload::Container {
                kind: ContainerKind::Furnace,
                slots: vec![
                    (0, megu_proto::item_id_by_name("minecraft:iron_ore").map(i64::from).unwrap(), 2),
                    (1, megu_proto::item_id_by_name("minecraft:coal").map(i64::from).unwrap(), 5),
                ],
                record: None,
            }),
            "a furnace is staged with the furnace kind"
        );
        let mut staged = std::mem::take(&mut ctx.payloads);
        g.stage_payloads((0, 0), &mut staged);
    }
    crate::materialize_generation_payloads(g.take_staged_payloads());
    let ore = megu_proto::item_id_by_name("minecraft:iron_ore").map(i64::from).unwrap();
    let coal = megu_proto::item_id_by_name("minecraft:coal").map(i64::from).unwrap();
    {
        let store = crate::unified_block_entities().lock().unwrap_or_else(|e| e.into_inner());
        let f = store.furnace(crate::ow_block(cell)).expect("the unified store holds the placed furnace");
        assert_eq!(f.input, (ore, 2, Vec::new()), "slot 0 is the input");
        assert_eq!(f.fuel, (coal, 5, Vec::new()), "slot 1 is the fuel");
        assert_eq!(f.output, (0, 0, Vec::new()), "slot 2 is empty");
        assert!(f.dirty, "a placed furnace needs a resync");
    }
    assert!(
        crate::unified_block_entities().lock().unwrap_or_else(|e| e.into_inner()).container_items(crate::ow_block(cell)).is_none(),
        "a furnace must not be staged as a container"
    );
    crate::unified_block_entities().lock().unwrap_or_else(|e| e.into_inner()).remove_furnace(crate::ow_block(cell));
}

/// A container the port has no store for is refused rather than staged where nothing
/// would read it.
///
/// An ender chest is the case: its contents belong to the per-player store that
/// `ender_key` derives from a UUID, not to the block position, so a template that carried
/// `Items` for one cannot be honoured by writing the position-keyed store.
#[test]
fn unsupported_container_states_are_refused() {
    let reg = crate::block_registry::breg().unwrap();
    let ender_chest = reg.state_of("minecraft:ender_chest", None);
    let mut items = std::collections::BTreeMap::new();
    items.insert(
        NbtString::text("Items"),
        Tag::List(10, vec![container_entry(0, "minecraft:arrow", 1)]),
    );
    assert_eq!(
        Template::staged_payload(&Tag::Compound(items), ender_chest, reg),
        Err("template container NBT on a block with no supported store")
    );
}

/// The states the pinned corpus actually carries contents for are admitted with the size
/// of their own menu, so the loot roll and the stored slots are bounded by the block.
#[test]
fn container_states_are_admitted_with_their_own_size() {
    use crate::generation_payload::{ContainerKind, GenerationPayload};
    let reg = crate::block_registry::breg().unwrap();
    let mut items = std::collections::BTreeMap::new();
    items.insert(
        NbtString::text("Items"),
        Tag::List(10, vec![container_entry(0, "minecraft:arrow", 1)]),
    );
    let arrow = megu_proto::item_id_by_name("minecraft:arrow").map(i64::from).unwrap();
    for (name, expected) in [
        ("minecraft:chest", ContainerKind::Chest),
        ("minecraft:barrel", ContainerKind::Chest),
        ("minecraft:shulker_box", ContainerKind::Chest),
        ("minecraft:orange_shulker_box", ContainerKind::Chest),
        ("minecraft:furnace", ContainerKind::Furnace),
        ("minecraft:blast_furnace", ContainerKind::Furnace),
        ("minecraft:smoker", ContainerKind::Furnace),
        ("minecraft:dispenser", ContainerKind::BlockContainer(9)),
        ("minecraft:dropper", ContainerKind::BlockContainer(9)),
        ("minecraft:crafter", ContainerKind::BlockContainer(9)),
        ("minecraft:hopper", ContainerKind::BlockContainer(5)),
        ("minecraft:decorated_pot", ContainerKind::BlockContainer(1)),
    ] {
        assert_eq!(
            Template::staged_payload(
                &Tag::Compound(items.clone()),
                reg.state_of(name, None),
                reg
            ),
            Ok(GenerationPayload::Container {
                kind: expected,
                slots: vec![(0, arrow, 1)],
                record: None,
            }),
            "{name} carries contents this port has a store for"
        );
    }
}

/// A sign tag with a shape the port cannot represent is refused, not blanked.
#[test]
fn unsupported_sign_components_are_refused() {
    let reg = crate::block_registry::breg().unwrap();
    let sign_state = reg.state_of("minecraft:oak_sign", None);
    let mut front = std::collections::BTreeMap::new();
    front.insert(
        NbtString::text("messages"),
        Tag::List(1, vec![Tag::Byte(1), Tag::Byte(1), Tag::Byte(1), Tag::Byte(1)]),
    );
    let mut tag = std::collections::BTreeMap::new();
    tag.insert(NbtString::text("front_text"), Tag::Compound(front));
    assert_eq!(
        Template::staged_payload(&Tag::Compound(tag), sign_state, reg),
        Err("a sign message must be a string component")
    );
}

/// The sign NBT the port emits must be the shape the game writes: `messages`
/// are JSON string components and `filtered_messages` is *absent* — the codec
/// field is optional and the game only emits it for chat-filtered lines. The
/// contract is the live-1.21.1 differential oracle (`be_after_edit`), which
/// shows the key omitted for an unfiltered sign.
#[test]
fn sign_side_nbt_matches_the_shape_the_game_writes() {
    let lines = [
        "Hi".to_string(),
        String::new(),
        String::new(),
        String::new(),
    ];
    let mut out = Vec::new();
    crate::sign_side_nbt_meta(&mut out, "front_text", &lines, "black", false);
    // `sign_side_nbt_meta` writes a named compound, so read it as one.
    let (name, tag) = crate::nbt::read_named(&out).expect("sign side parses");
    assert_eq!(name.to_utf8().unwrap(), "front_text");
    assert_eq!(tag.get("color").cloned(), Some(crate::nbt::Tag::String(crate::nbt::NbtString::text("black"))));
    assert_eq!(tag.get("has_glowing_text").cloned(), Some(crate::nbt::Tag::Byte(0)));
    let messages = match tag.get("messages") {
        Some(crate::nbt::Tag::List(kind, items)) => {
            assert_eq!(*kind, 8, "messages are a string list");
            items.clone()
        }
        other => panic!("messages must be a string list, got {other:?}"),
    };
    assert_eq!(messages.len(), 4);
    assert_eq!(
        messages[0],
        crate::nbt::Tag::String(crate::nbt::NbtString::text("\"Hi\"")),
        "a literal is a JSON string component, not a text object"
    );
    assert!(
        tag.get("filtered_messages").is_none(),
        "filtered_messages is omitted unless lines were chat-filtered"
    );
}

/// The fossil contract must not move: a chest is still refused there, even though the
/// shared placement owner now handles one for other callers.
#[test]
fn the_fossil_contract_still_refuses_a_container() {
    let reg = crate::block_registry::breg().unwrap();
    let mut items = std::collections::BTreeMap::new();
    items.insert(NbtString::text("Items"), Tag::List(10, vec![container_entry(0, "minecraft:redstone", 3)]));
    let mut plain = std::collections::BTreeMap::new();
    plain.insert(
        NbtString::text("LootTable"),
        Tag::String(NbtString::text("minecraft:chests/simple_dungeon")),
    );
    let chest = reg.state_of("minecraft:chest", None);
    let with_items = Template {
        size: (1, 1, 1),
        palettes: vec![vec![BlockInfo { pos: (0, 0, 0), state: chest, nbt: Some(Tag::Compound(items)) }]],
        entities: Vec::new(),
    };
    assert_eq!(
        with_items.validate_placement(),
        Ok(()),
        "the general contract admits container contents"
    );
    assert_eq!(
        with_items.validate_solid_placement(&[], reg),
        Err("solid template placement requires full cubes without entities or NBT"),
        "the fossil contract still refuses a container"
    );
    let with_loot = Template {
        size: (1, 1, 1),
        palettes: vec![vec![BlockInfo { pos: (0, 0, 0), state: chest, nbt: Some(Tag::Compound(plain)) }]],
        entities: Vec::new(),
    };
    assert_eq!(
        with_loot.validate_placement(),
        Ok(()),
        "the general contract admits LootTable containers"
    );
    assert_eq!(
        with_loot.validate_solid_placement(&[], reg),
        Err("solid template placement requires full cubes without entities or NBT"),
        "the fossil contract still refuses a LootTable container"
    );
    let mut unknown = std::collections::BTreeMap::new();
    unknown.insert(NbtString::text("Items"), Tag::List(10, Vec::new()));
    unknown.insert(NbtString::text("UnknownField"), Tag::Int(1));
    let with_unknown = Template {
        size: (1, 1, 1),
        palettes: vec![vec![BlockInfo { pos: (0, 0, 0), state: chest, nbt: Some(Tag::Compound(unknown)) }]],
        entities: Vec::new(),
    };
    assert_eq!(
        with_unknown.validate_placement(),
        Err("unsupported template block NBT: only container Items are handled"),
        "unexpected container NBT keys are still refused"
    );
}

fn container_entry(slot: i8, id: &str, count: i32) -> Tag {
    let mut entry = std::collections::BTreeMap::new();
    entry.insert(NbtString::text("Slot"), Tag::Byte(slot));
    entry.insert(NbtString::text("id"), Tag::String(NbtString::text(id)));
    entry.insert(NbtString::text("count"), Tag::Int(count));
    Tag::Compound(entry)
}

fn parse_cell(text: &str) -> (i32, i32, i32) {
    let mut it = text.split(',');
    (
        it.next().unwrap().parse().unwrap(),
        it.next().unwrap().parse().unwrap(),
        it.next().unwrap().parse().unwrap(),
    )
}

/// `0=3 minecraft:redstone;2=1 minecraft:diamond` -> [(0, redstone, 3), (2, diamond, 1)]
fn parse_native_contents(text: &str) -> Vec<(i16, i64, u8)> {
    if text == "-" {
        return Vec::new();
    }
    text.split(';')
        .map(|entry| {
            let (slot, stack) = entry.split_once('=').unwrap();
            let (count, id) = stack.split_once(' ').unwrap();
            (
                slot.parse().unwrap(),
                megu_proto::item_id_by_name(id).map(i64::from).unwrap(),
                count.parse().unwrap(),
            )
        })
        .collect()
}

#[test]
fn fence_full_cube_edge_changes_only_the_facing_connection() {
    let reg = crate::block_registry::breg().unwrap();
    let bone = reg.state_of("minecraft:bone_block", None);
    let fence = reg.state_of("minecraft:oak_fence", None);
    assert_eq!(reg.is_template_solid(bone), Some(true));
    for (direction, property) in [
        (2, "north"),
        (3, "south"),
        (4, "west"),
        (5, "east"),
    ] {
        let updated = reg
            .fence_after_full_neighbor(fence, bone, direction)
            .expect("full bone-block face must connect an oak fence");
        assert_eq!(reg.get_prop(updated, property).as_deref(), Some("true"));
        for other in ["north", "south", "west", "east"] {
            if other != property {
                assert_eq!(
                    reg.get_prop(updated, other),
                    reg.get_prop(fence, other),
                    "neighbor update changed the wrong fence side"
                );
            }
        }
        assert!(
            reg.fence_after_full_neighbor(updated, bone, direction).is_none(),
            "already-connected fence must not be written again"
        );
    }
    assert!(reg.fence_after_full_neighbor(fence, bone, 0).is_none());
    assert!(reg.fence_after_full_neighbor(fence, bone, 1).is_none());
    assert!(reg.fence_after_full_neighbor(fence, reg.state_of("minecraft:air", None), 4).is_none());
    assert!(reg.fence_after_full_neighbor(bone, bone, 4).is_none());
}

#[test]
fn solid_template_edges_update_fences_and_reserve_native_leaf_ticks() {
    // Touches process-global generator/registry state; serialized on the world guard.
    let _guard = crate::world_guard();
    use crate::generation_context::FC;
    use crate::generation_math::Xor;
    use crate::structure_transform::{Mirror, Rotation};
    let reg = crate::block_registry::breg().unwrap();
    let bone = reg.state_of("minecraft:bone_block", None);
    let fence = reg.state_of("minecraft:oak_fence", None);
    let leaves = reg.with_prop(
        reg.state_of("minecraft:oak_leaves", None),
        "distance",
        "7",
    );
    let air = reg.state_of("minecraft:air", None);
    let center = (8, 72, 8);
    let east = (9, 72, 8);
    let north = (8, 72, 7);
    let template = Template {
        size: (1, 1, 1),
        palettes: vec![vec![BlockInfo {
            pos: (0, 0, 0),
            state: bone,
            nbt: None,
        }]],
        entities: Vec::new(),
    };
    assert!(template.validate_solid_placement(&[], reg).is_ok());
    let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).unwrap();
    let mut ctx = FC::new(&mut g);
    ctx.test_no_terrain = true;
    ctx.test_writes = Some(Vec::new());
    for (pos, state) in [
        (center, air),
        ((7, 72, 8), air),
        (east, fence),
        (north, leaves),
        ((8, 72, 9), air),
        ((8, 71, 8), air),
        ((8, 73, 8), air),
    ] {
        ctx.test_base_cell(pos, state);
    }
    let mut rng = Xor::seed_worldgen(91);
    assert!(
        template
            .place_solid_blocks(
                &mut ctx,
                &mut rng,
                Placement {
                    origin: center,
                    pivot: (0, 0, 0),
                    mirror: Mirror::None,
                    rotation: Rotation::None,
                },
                &[],
                [8, 72, 8, 8, 72, 8],
            )
            .unwrap()
    );
    assert_eq!(ctx.get(center.0, center.1, center.2), bone);
    let updated_fence = ctx.get(east.0, east.1, east.2);
    assert_eq!(reg.get_prop(updated_fence, "west").as_deref(), Some("true"));
    assert_eq!(
        ctx.g.generated_leaf_ticks(),
        vec![(north, reg.state_of("minecraft:oak_leaves", None))],
        "template finalization must use tree's native tick owner"
    );
    assert!(ctx.g.generated_fluid_ticks().is_empty());
    let writes = ctx.test_writes.as_ref().unwrap();
    assert_eq!(writes.len(), 2);
    assert_eq!(writes[0], (center, bone));
    assert_eq!(writes[1], (east, updated_fence));
}

#[test]
fn pane_wall_and_waterlogged_connections_preserve_unrelated_properties() {
    // Touches process-global generator/registry state; serialized on the world guard.
    let _guard = crate::world_guard();
    use crate::generation_context::FC;
    use crate::generation_math::Xor;
    use crate::structure_transform::{Mirror, Rotation};
    let reg = crate::block_registry::breg().unwrap();
    let bone = reg.state_of("minecraft:bone_block", None);
    let air = reg.state_of("minecraft:air", None);
    let pane = reg.state_of("minecraft:glass_pane", None);
    let bars = reg.with_prop(reg.state_of("minecraft:iron_bars", None), "waterlogged", "true");
    let wall = reg.state_of("minecraft:cobblestone_wall", None);
    let stair = reg.state_of("minecraft:oak_stairs", None);
    let p = (8, 72, 8);
    let north = (8, 72, 7);
    let south = (8, 72, 9);
    let west = (7, 72, 8);
    let east = (9, 72, 8);
    let template = Template {
        size: (1, 1, 1),
        palettes: vec![vec![BlockInfo { pos: (0, 0, 0), state: bone, nbt: None }]],
        entities: Vec::new(),
    };
    let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).unwrap();
    let mut ctx = FC::new(&mut g);
    ctx.test_no_terrain = true;
    ctx.test_writes = Some(Vec::new());
    for (at, st) in [
        (p, air), (north, wall), (south, stair), (west, bars),
        (east, pane), ((8, 71, 8), air), ((8, 73, 8), air),
        ((8, 73, 7), air), ((8, 72, 10), air),
    ] {
        ctx.test_base_cell(at, st);
    }
    let mut rng = Xor::seed_worldgen(0);
    assert!(template.place_solid_blocks(
        &mut ctx,
        &mut rng,
        Placement {
            origin: p, pivot: (0, 0, 0),
            mirror: Mirror::None, rotation: Rotation::None,
        },
        &[], [8, 72, 8, 8, 72, 8],
    ).unwrap());
    assert_eq!(reg.get_prop(ctx.get(north.0, north.1, north.2), "south").as_deref(), Some("low"));
    assert_eq!(reg.get_prop(ctx.get(north.0, north.1, north.2), "up").as_deref(), Some("true"));
    assert_eq!(reg.get_prop(ctx.get(east.0, east.1, east.2), "west").as_deref(), Some("true"));
    assert_eq!(reg.get_prop(ctx.get(west.0, west.1, west.2), "east").as_deref(), Some("true"));
    assert_eq!(
        reg.get_prop(ctx.get(west.0, west.1, west.2), "waterlogged").as_deref(),
        Some("true"),
        "shape updates must not lose the waterlogged state"
    );
    assert_eq!(ctx.get(south.0, south.1, south.2), stair,
        "an ordinary cube cannot change the corner of a straight stair");
    let writes = ctx.test_writes.as_ref().unwrap();
    assert_eq!(writes.first(), Some(&(p, bone)));
    assert_eq!(writes.len(), 4, "only the center and three connectors change");
    // The existing fluid engine cannot execute waterlogged block-state
    // water. Do not enqueue a phantom ordinary water block tick here.
    assert_eq!(
        ctx.g.generated_fluid_ticks(),
        vec![(west, 0)],
        "waterlogged bars reserve native water source via the proto queue"
    );
}

#[test]
fn template_air_and_water_edges_detach_connectors_and_break_fragile_supports() {
    // Touches process-global generator/registry state; serialized on the world guard.
    let _guard = crate::world_guard();
    use crate::generation_context::FC;
    use crate::generation_math::Xor;
    use crate::structure_transform::{Mirror, Rotation};

    let reg = crate::block_registry::breg().unwrap();
    let air = reg.state_of("minecraft:air", None);
    let water = reg.state_of("minecraft:water", None);
    let bone = reg.state_of("minecraft:bone_block", None);
    let center = (8, 72, 8);
    let north = (8, 72, 7);
    let south = (8, 72, 9);
    let east = (9, 72, 8);
    let west = (7, 72, 8);
    let above = (8, 73, 8);
    let below = (8, 71, 8);

    let wall = reg.with_prop(
        reg.state_of("minecraft:cobblestone_wall", None), "south", "low",
    );
    let fence = reg.with_prop(reg.state_of("minecraft:oak_fence", None), "north", "true");
    let bars = reg.with_prop(
        reg.with_prop(reg.state_of("minecraft:iron_bars", None), "west", "true"),
        "waterlogged", "true",
    );
    let pane = reg.with_prop(reg.state_of("minecraft:glass_pane", None), "east", "true");
    let torch = reg.state_of("minecraft:torch", None);
    let lantern = reg.with_prop(
        reg.state_of("minecraft:lantern", None), "hanging", "true",
    );

    for replacement in [air, water] {
        let template = Template {
            size: (1, 1, 1),
            palettes: vec![vec![BlockInfo {
                pos: (0, 0, 0), state: replacement, nbt: None,
            }]],
            entities: Vec::new(),
        };
        let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).unwrap();
        let mut ctx = FC::new(&mut g);
        ctx.test_no_terrain = true;
        ctx.test_default_air = true;
        ctx.test_writes = Some(Vec::new());
        for (pos, state) in [
            (center, bone), (north, wall), (south, fence),
            (east, bars), (west, pane), (above, torch), (below, lantern),
        ] {
            ctx.test_base_cell(pos, state);
        }
        let mut rng = Xor::seed_worldgen(7);
        assert!(template.place_blocks(
            &mut ctx, &mut rng,
            Placement {
                origin: center, pivot: (0, 0, 0),
                mirror: Mirror::None, rotation: Rotation::None,
            },
            &[], [8, 72, 8, 8, 72, 8],
        ).unwrap());

        assert_eq!(ctx.get(center.0, center.1, center.2), replacement);
        assert_eq!(reg.get_prop(ctx.get(north.0, north.1, north.2), "south").as_deref(), Some("none"));
        assert_eq!(reg.get_prop(ctx.get(south.0, south.1, south.2), "north").as_deref(), Some("false"));
        assert_eq!(reg.get_prop(ctx.get(east.0, east.1, east.2), "west").as_deref(), Some("false"));
        assert_eq!(reg.get_prop(ctx.get(east.0, east.1, east.2), "waterlogged").as_deref(), Some("true"));
        assert_eq!(reg.get_prop(ctx.get(west.0, west.1, west.2), "east").as_deref(), Some("false"));
        assert_eq!(ctx.get(above.0, above.1, above.2), air);
        assert_eq!(ctx.get(below.0, below.1, below.2), air);
        assert_eq!(ctx.test_writes.as_ref().unwrap().len(), 7,
            "one template write and exactly six neighboring shape updates");

        let fluid_ticks = ctx.g.generated_fluid_ticks();
        assert!(fluid_ticks.contains(&(east, 0)),
            "the surviving waterlogged bars reserve native proto source water");
        assert_eq!(fluid_ticks.contains(&(center, 0)), replacement == water,
            "only an actual liquid center reserves its own generated fluid tick");
    }
}

#[test]
fn template_slab_edges_follow_native_center_support_and_connection_faces() {
    // Touches process-global generator/registry state; serialized on the world guard.
    let _guard = crate::world_guard();
    use crate::generation_context::FC;
    use crate::generation_math::Xor;
    use crate::structure_transform::{Mirror, Rotation};

    let reg = crate::block_registry::breg().unwrap();
    let air = reg.state_of("minecraft:air", None);
    let bone = reg.state_of("minecraft:bone_block", None);
    let center = (8, 72, 8);
    let north = (8, 72, 7);
    let south = (8, 72, 9);
    let east = (9, 72, 8);
    let west = (7, 72, 8);
    let above = (8, 73, 8);
    let below = (8, 71, 8);
    let wall = reg.with_prop(
        reg.state_of("minecraft:cobblestone_wall", None), "south", "low",
    );
    let fence = reg.with_prop(reg.state_of("minecraft:oak_fence", None), "north", "true");
    let bars = reg.with_prop(
        reg.with_prop(reg.state_of("minecraft:iron_bars", None), "west", "true"),
        "waterlogged", "true",
    );
    let pane = reg.with_prop(reg.state_of("minecraft:glass_pane", None), "east", "true");
    let torch = reg.state_of("minecraft:torch", None);
    let lantern = reg.with_prop(
        reg.state_of("minecraft:lantern", None), "hanging", "true",
    );

    for (slab_type, torch_survives, lantern_survives) in [
        ("bottom", false, true),
        ("top", true, false),
        ("double", true, true),
    ] {
        let slab = reg.with_prop(reg.state_of("minecraft:oak_slab", None), "type", slab_type);
        let template = Template {
            size: (1, 1, 1),
            palettes: vec![vec![BlockInfo {
                pos: (0, 0, 0), state: slab, nbt: None,
            }]],
            entities: Vec::new(),
        };
        let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).unwrap();
        let mut ctx = FC::new(&mut g);
        ctx.test_no_terrain = true;
        ctx.test_default_air = true;
        ctx.test_writes = Some(Vec::new());
        for (pos, state) in [
            (center, bone), (north, wall), (south, fence),
            (east, bars), (west, pane), (above, torch), (below, lantern),
        ] {
            ctx.test_base_cell(pos, state);
        }
        let mut rng = Xor::seed_worldgen(7);
        assert!(template.place_blocks(
            &mut ctx, &mut rng,
            Placement {
                origin: center, pivot: (0, 0, 0),
                mirror: Mirror::None, rotation: Rotation::None,
            },
            &[], [8, 72, 8, 8, 72, 8],
        ).unwrap());

        assert_eq!(ctx.get(center.0, center.1, center.2), slab);
        let connected = slab_type == "double";
        assert_eq!(reg.get_prop(ctx.get(north.0, north.1, north.2), "south").as_deref(),
            Some(if connected { "low" } else { "none" }), "{slab_type}");
        assert_eq!(reg.get_prop(ctx.get(south.0, south.1, south.2), "north").as_deref(),
            Some(if connected { "true" } else { "false" }), "{slab_type}");
        assert_eq!(reg.get_prop(ctx.get(east.0, east.1, east.2), "west").as_deref(),
            Some(if connected { "true" } else { "false" }), "{slab_type}");
        assert_eq!(reg.get_prop(ctx.get(east.0, east.1, east.2), "waterlogged").as_deref(),
            Some("true"), "{slab_type}");
        assert_eq!(reg.get_prop(ctx.get(west.0, west.1, west.2), "east").as_deref(),
            Some(if connected { "true" } else { "false" }), "{slab_type}");
        assert_eq!(ctx.get(above.0, above.1, above.2),
            if torch_survives { torch } else { air }, "{slab_type}");
        assert_eq!(ctx.get(below.0, below.1, below.2),
            if lantern_survives { lantern } else { air }, "{slab_type}");
        assert_eq!(ctx.test_writes.as_ref().unwrap().len(),
            if connected { 1 } else { 6 }, "{slab_type}");
        assert_eq!(ctx.g.generated_fluid_ticks(), vec![(east, 0)], "{slab_type}");
    }
}

#[test]
fn template_double_slab_connects_disconnected_neighbors() {
    // Touches process-global generator/registry state; serialized on the world guard.
    let _guard = crate::world_guard();
    use crate::generation_context::FC;
    use crate::generation_math::Xor;
    use crate::structure_transform::{Mirror, Rotation};

    let reg = crate::block_registry::breg().unwrap();
    let slab = reg.with_prop(reg.state_of("minecraft:oak_slab", None), "type", "double");
    let template = Template {
        size: (1, 1, 1),
        palettes: vec![vec![BlockInfo {
            pos: (0, 0, 0), state: slab, nbt: None,
        }]],
        entities: Vec::new(),
    };
    let center = (8, 72, 8);
    let north = (8, 72, 7);
    let south = (8, 72, 9);
    let east = (9, 72, 8);
    let west = (7, 72, 8);
    let wall = reg.with_prop(
        reg.state_of("minecraft:cobblestone_wall", None), "north", "low",
    );
    let fence = reg.state_of("minecraft:oak_fence", None);
    let bars = reg.with_prop(reg.state_of("minecraft:iron_bars", None),
        "waterlogged", "true");
    let pane = reg.state_of("minecraft:glass_pane", None);
    let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).unwrap();
    let mut ctx = FC::new(&mut g);
    ctx.test_no_terrain = true;
    ctx.test_default_air = true;
    ctx.test_writes = Some(Vec::new());
    for (pos, state) in [
        (center, reg.state_of("minecraft:bone_block", None)),
        (north, wall), (south, fence), (east, bars), (west, pane),
    ] {
        ctx.test_base_cell(pos, state);
    }
    let mut rng = Xor::seed_worldgen(7);
    assert!(template.place_blocks(
        &mut ctx, &mut rng,
        Placement {
            origin: center, pivot: (0, 0, 0),
            mirror: Mirror::None, rotation: Rotation::None,
        },
        &[], [8, 72, 8, 8, 72, 8],
    ).unwrap());

    let wall_after = ctx.get(north.0, north.1, north.2);
    assert_eq!(reg.get_prop(wall_after, "south").as_deref(), Some("low"));
    assert_eq!(reg.get_prop(wall_after, "up").as_deref(), Some("false"));
    assert_eq!(reg.get_prop(ctx.get(south.0, south.1, south.2), "north").as_deref(), Some("true"));
    assert_eq!(reg.get_prop(ctx.get(east.0, east.1, east.2), "west").as_deref(), Some("true"));
    assert_eq!(reg.get_prop(ctx.get(east.0, east.1, east.2), "waterlogged").as_deref(), Some("true"));
    assert_eq!(reg.get_prop(ctx.get(west.0, west.1, west.2), "east").as_deref(), Some("true"));
    assert_eq!(ctx.test_writes.as_ref().unwrap().len(), 5);
    assert_eq!(ctx.g.generated_fluid_ticks(), vec![(east, 0)]);
}

#[test]
fn stairs_recompute_outer_inner_and_preserve_waterlogged_on_neighbor_changes() {
    use std::collections::HashMap;
    let reg = crate::block_registry::breg().unwrap();
    let stair = reg.with_prop(
        reg.state_of("minecraft:oak_stairs", None), "waterlogged", "true",
    );
    let west_stair = reg.with_prop(stair, "facing", "west");
    let top_stair = reg.with_prop(west_stair, "half", "top");
    let p = (0, 70, 0);
    let air = reg.state_of("minecraft:air", None);
    let eval = |neighbors: HashMap<(i32, i32, i32), u32>| {
        reg.stair_after_neighbors(stair, p, |q| neighbors.get(&q).copied().unwrap_or(air))
    };
    let outer = eval(HashMap::from([((0, 70, -1), west_stair)]))
        .expect("front turn");
    assert_eq!(reg.get_prop(outer, "shape").as_deref(), Some("outer_left"));
    assert_eq!(reg.get_prop(outer, "waterlogged").as_deref(), Some("true"));
    let inner = eval(HashMap::from([((0, 70, 1), west_stair)]))
        .expect("rear turn");
    assert_eq!(reg.get_prop(inner, "shape").as_deref(), Some("inner_left"));
    assert!(eval(HashMap::from([((0, 70, -1), top_stair)])).is_none(),
        "different stair halves do not make a corner");
    assert!(eval(HashMap::from([
        ((0, 70, -1), west_stair), ((1, 70, 0), stair),
    ])).is_none(), "aligned flank blocks the outer corner");
    assert!(eval(HashMap::new()).is_none(), "already-straight state is stable");
}

#[test]
fn every_pinned_template_matches_native_typed_nbt_and_loaded_order() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let reg = crate::block_registry::breg().unwrap();
    let rows: Vec<&str> = include_str!("../tests/data/structure_templates_1211.tsv")
        .lines()
        .collect();
    assert_eq!(rows.len(), 1180);
    let workers = std::thread::available_parallelism()
        .map(|n| n.get().clamp(1, 8))
        .unwrap_or(1);
    let next = AtomicUsize::new(0);
    let count = std::thread::scope(|s| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                s.spawn(|| {
                    let mut count = 0usize;
                    loop {
                        let idx = next.fetch_add(1, Ordering::Relaxed);
                        let Some(row) = rows.get(idx) else {
                            break;
                        };
                        let f: Vec<_> = row.split('\t').collect();
                        assert_eq!(f.len(), 5);
                        let path =
                            std::path::Path::new("datapacks/vanilla/data/minecraft/structure")
                                .join(f[0]);
                        let bytes = std::fs::read(&path).unwrap();
                        let (name, root) =
                            crate::nbt::read_gzip(&bytes, 16 * 1024 * 1024).unwrap();
                        let canonical = crate::nbt::write_named(&name, &root).unwrap();
                        assert_eq!(hex(&sha256(&canonical)), f[1], "native typed NBT: {}", f[0]);
                        let template =
                            Template::load(&root, reg).unwrap_or_else(|e| panic!("{}: {e}", f[0]));
                        assert_eq!(
                            template.palettes.len(),
                            f[2].parse::<usize>().unwrap(),
                            "{}",
                            f[0]
                        );
                        assert_eq!(
                            template.entities.len(),
                            f[3].parse::<usize>().unwrap(),
                            "{}",
                            f[0]
                        );
                        assert_eq!(
                            hex(&sha256(&template.block_layout(reg).unwrap())),
                            f[4],
                            "native template load: {}",
                            f[0]
                        );
                        count += 1;
                    }
                    count
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).sum::<usize>()
    });
    assert_eq!(count, 1180);
}

#[test]
fn processor_stage_matches_native_cells_and_rng() {
    use crate::generation_math::{hash_block_pos, Lcg, Xor};
    use crate::json::{jparse, J};
    use crate::structure_transform::{Mirror, Rotation};
    let reg = crate::block_registry::breg().unwrap();
    let cases = jparse(include_bytes!(
        "../tests/data/template_processor_cases_1211.json"
    ))
    .unwrap();
    let cases = cases.as_arr().unwrap();
    let expected: Vec<_> = include_str!("../tests/data/template_processors_1211.tsv")
        .lines()
        .collect();
    assert_eq!(cases.len(), expected.len());
    assert_eq!(cases.len(), 270);
    let pos = |j: &J| {
        let a = j.as_arr().unwrap();
        (a[0].num() as i32, a[1].num() as i32, a[2].num() as i32)
    };
    for (case, row) in cases.iter().zip(expected) {
        let f: Vec<_> = row.split('\t').collect();
        let id = case.get("id").unwrap().str();
        assert_eq!(f[0], id);
        let empty_blocks = J::Arr(Vec::new());
        let blocks = case
            .get("blocks")
            .unwrap_or(&empty_blocks)
            .as_arr()
            .unwrap()
            .iter()
            .map(|b| BlockInfo {
                pos: pos(b.get("pos").unwrap()),
                state: state_from_json(b.get("state").unwrap(), reg).unwrap(),
                nbt: b.get("marker").map(|m| {
                    Tag::Compound(BTreeMap::from([(
                        NbtString::text("marker"),
                        Tag::Int(m.num() as i32),
                    )]))
                }),
            })
            .collect();
        let mut template = if let Some(path) = case.get("template") {
            let data = std::fs::read(path.str()).unwrap();
            let (_, root) = crate::nbt::read_gzip(&data, 16 * 1024 * 1024).unwrap();
            Template::load(&root, reg).unwrap()
        } else {
            Template {
                size: (8, 8, 8),
                palettes: vec![blocks],
                entities: Vec::new(),
            }
        };
        let original = template.block_layout(reg).unwrap();
        let processors = Processor::list(case, reg).unwrap();
        let world: Vec<_> = case
            .get("world")
            .unwrap()
            .as_arr()
            .unwrap()
            .iter()
            .map(|s| state_from_json(s, reg).unwrap())
            .collect();
        let mut rng = Xor::seed_worldgen(case.get("seed").unwrap().num() as i64 as u64);
        let mode = case.get("random").unwrap().str();
        let mut shared_draws = 0;
        let mut reads = 0;
        let processed = template
            .process_blocks(
                0,
                Placement {
                    origin: pos(case.get("origin").unwrap()),
                    pivot: pos(case.get("pivot").unwrap()),
                    mirror: Mirror::from_index(case.get("mirror").unwrap().num() as u8)
                        .unwrap(),
                    rotation: Rotation::from_index(case.get("rotation").unwrap().num() as u8)
                        .unwrap(),
                },
                &processors,
                reg,
                |p| {
                    reads += 1;
                    let key =
                        p.0.wrapping_mul(31)
                            .wrapping_add(p.1.wrapping_mul(7))
                            .wrapping_add(p.2.wrapping_mul(13));
                    world[key.rem_euclid(world.len() as i32) as usize]
                },
                |p| {
                    if mode == "positional" {
                        Lcg::new(hash_block_pos(p.0, p.1, p.2) as u64).next_f32()
                    } else {
                        shared_draws += 1;
                        if mode == "zero" {
                            0.0
                        } else {
                            rng.next_f32()
                        }
                    }
                },
            )
            .unwrap();
        assert_eq!(
            template.block_layout(reg).unwrap(),
            original,
            "source mutated: {id}"
        );
        assert_eq!(
            processed.len(),
            f[1].parse::<usize>().unwrap(),
            "count: {id}"
        );
        template.palettes = vec![processed];
        assert_eq!(
            hex(&sha256(&template.block_layout(reg).unwrap())),
            f[2],
            "full typed cells: {id}"
        );
        assert_eq!(
            rng.next_bound(1000003),
            f[3].parse::<i32>().unwrap(),
            "following RNG: {id}"
        );
        assert_eq!(
            shared_draws,
            f[4].parse::<usize>().unwrap(),
            "shared float calls: {id}"
        );
        assert_eq!(reads, f[5].parse::<usize>().unwrap(), "world reads: {id}");
    }
}

#[test]
fn processor_lists_reject_unsupported_required_children() {
    use crate::json::jparse;
    let reg = crate::block_registry::breg().unwrap();
    let reject = |body: &str| {
        let json = format!("{{\"processors\":[{body}]}}");
        assert!(
            Processor::list(&jparse(json.as_bytes()).unwrap(), reg).is_err(),
            "accepted {body}"
        );
    };
    for bad in [
        r#"{"processor_type":"minecraft:unknown_processor"}"#,
        r#"{"processor_type":"minecraft:gravity","heightmap":"BOGUS"}"#,
        r#"{"processor_type":"minecraft:capped","delegate":{"processor_type":"minecraft:blackstone_replace"},"limit":0}"#,
        r#"{"processor_type":"minecraft:protected_blocks","value":"bedrock"}"#,
        r##"{"processor_type":"minecraft:protected_blocks","value":"#BadTag"}"##,
        r#"{"processor_type":"minecraft:block_rot","integrity":-0.0}"#,
        r#"{"processor_type":"minecraft:block_rot","integrity":-1e-60}"#,
        r#"{"processor_type":"minecraft:block_rot","integrity":1.1}"#,
        r#"{"processor_type":"minecraft:block_rot","integrity":0.1,"rottable_blocks":["no_such_block"]}"#,
        r#"{"processor_type":"minecraft:rule","rules":[{}]}"#,
    ] {
        reject(bad);
    }
    // A supported sibling does not make a required unsupported child optional.
    reject(
        r#"{"processor_type":"minecraft:block_rot","integrity":1},{"processor_type":"minecraft:unknown_processor"}"#,
    );
    for extra in [
        r#""position_predicate":{"predicate_type":"minecraft:unknown_pos"},"#,
        r#""block_entity_modifier":{"type":"minecraft:unknown_modifier"},"#,
    ] {
        reject(&format!(
            r#"{{"processor_type":"minecraft:rule","rules":[{{{extra}"input_predicate":{{"predicate_type":"minecraft:always_true"}},"location_predicate":{{"predicate_type":"minecraft:always_true"}},"output_state":{{"Name":"minecraft:stone"}}}}]}}"#
        ));
    }
}

#[test]
fn all_vanilla_processor_lists_parse_cleanly() {
    let reg = crate::block_registry::breg().unwrap();
    let dir = std::path::Path::new("datapacks/vanilla/data/minecraft/worldgen/processor_list");
    let mut count = 0usize;
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let bytes = std::fs::read(&path).unwrap();
        let json = crate::json::jparse(&bytes).unwrap_or_else(|| panic!("parse {}", path.display()));
        Processor::list(&json, reg)
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        count += 1;
    }
    assert_eq!(count, 40, "all 40 vanilla processor lists must parse");
}

#[test]
fn gravity_processor_shifts_y_by_heightmap_offset_and_original_y() {
    use crate::block_registry::HeightmapKind;
    use crate::structure_transform::{Mirror, Rotation};
    let reg = crate::block_registry::breg().unwrap();
    let stone = reg.state_of("minecraft:stone", None);
    let air = reg.state_of("minecraft:air", None);
    let template = Template {
        size: (2, 4, 2),
        palettes: vec![vec![
            BlockInfo { pos: (0, 0, 0), state: stone, nbt: None },
            BlockInfo { pos: (1, 3, 0), state: stone, nbt: None },
        ]],
        entities: Vec::new(),
    };
    let proc_json = crate::json::jparse(
        br#"{"processor_type":"minecraft:gravity","heightmap":"OCEAN_FLOOR_WG","offset":-2}"#,
    )
    .unwrap();
    let processor = Processor::from_json(&proc_json, reg).unwrap();
    let processed = template
        .process_blocks_with_context(
            0,
            Placement {
                origin: (10, 50, 20),
                pivot: (0, 0, 0),
                mirror: Mirror::None,
                rotation: Rotation::None,
            },
            &[processor],
            reg,
            |_| air,
            |_| 0.0,
            |kind, x, z| {
                assert_eq!(kind, HeightmapKind::OceanFloorWg);
                if (x, z) == (10, 20) {
                    64
                } else {
                    70
                }
            },
            0,
        )
        .unwrap();
    assert_eq!(processed[0].pos, (10, (64 - 2), 20));
    assert_eq!(processed[1].pos, (11, 70 - 2 + 3, 20));
}

#[test]
fn blackstone_replace_processor_preserves_facing_half_type_and_drops_unrelated_props() {
    use crate::structure_transform::{Mirror, Rotation};
    let reg = crate::block_registry::breg().unwrap();
    let cobble = reg.state_of("minecraft:cobblestone", None);
    let slab = reg.with_prop(
        reg.with_prop(reg.state_of("minecraft:stone_brick_slab", None), "type", "top"),
        "waterlogged",
        "true",
    );
    let stairs = reg.with_prop(
        reg.with_prop(
            reg.with_prop(
                reg.with_prop(reg.state_of("minecraft:stone_brick_stairs", None), "facing", "east"),
                "half",
                "top",
            ),
            "shape",
            "inner_left",
        ),
        "waterlogged",
        "true",
    );
    let bars = reg.state_of("minecraft:iron_bars", None);
    let gold = reg.state_of("minecraft:gold_block", None);
    let template = Template {
        size: (5, 1, 1),
        palettes: vec![vec![
            BlockInfo { pos: (0, 0, 0), state: cobble, nbt: None },
            BlockInfo { pos: (1, 0, 0), state: slab, nbt: None },
            BlockInfo { pos: (2, 0, 0), state: stairs, nbt: None },
            BlockInfo { pos: (3, 0, 0), state: bars, nbt: None },
            BlockInfo { pos: (4, 0, 0), state: gold, nbt: None },
        ]],
        entities: Vec::new(),
    };
    let proc_json =
        crate::json::jparse(br#"{"processor_type":"minecraft:blackstone_replace"}"#).unwrap();
    let processor = Processor::from_json(&proc_json, reg).unwrap();
    let processed = template
        .process_blocks(
            0,
            Placement {
                origin: (0, 64, 0),
                pivot: (0, 0, 0),
                mirror: Mirror::None,
                rotation: Rotation::None,
            },
            &[processor],
            reg,
            |_| reg.state_of("minecraft:air", None),
            |_| 0.0,
        )
        .unwrap();
    assert_eq!(reg.name_of(processed[0].state), "minecraft:blackstone");
    assert_eq!(
        reg.name_of(processed[1].state),
        "minecraft:polished_blackstone_brick_slab"
    );
    assert_eq!(reg.get_prop(processed[1].state, "type").as_deref(), Some("top"));
    assert_eq!(
        reg.get_prop(processed[1].state, "waterlogged").as_deref(),
        Some("false"),
        "BlackstoneReplace starts from defaultBlockState and only copies facing/half/type"
    );
    assert_eq!(
        reg.name_of(processed[2].state),
        "minecraft:polished_blackstone_brick_stairs"
    );
    assert_eq!(reg.get_prop(processed[2].state, "facing").as_deref(), Some("east"));
    assert_eq!(reg.get_prop(processed[2].state, "half").as_deref(), Some("top"));
    assert_eq!(reg.get_prop(processed[2].state, "shape").as_deref(), Some("straight"));
    assert_eq!(reg.name_of(processed[3].state), "minecraft:chain");
    assert_eq!(reg.name_of(processed[4].state), "minecraft:gold_block");
}

#[test]
fn lava_submerged_block_processor_replaces_non_full_blocks_in_lava() {
    use crate::structure_transform::{Mirror, Rotation};
    let reg = crate::block_registry::breg().unwrap();
    let slab = reg.state_of("minecraft:stone_slab", None);
    let stone = reg.state_of("minecraft:stone", None);
    let lava = reg.state_of("minecraft:lava", None);
    let air = reg.state_of("minecraft:air", None);
    let template = Template {
        size: (3, 1, 1),
        palettes: vec![vec![
            BlockInfo { pos: (0, 0, 0), state: slab, nbt: None },
            BlockInfo { pos: (1, 0, 0), state: stone, nbt: None },
            BlockInfo { pos: (2, 0, 0), state: slab, nbt: None },
        ]],
        entities: Vec::new(),
    };
    let proc_json =
        crate::json::jparse(br#"{"processor_type":"minecraft:lava_submerged_block"}"#).unwrap();
    let processor = Processor::from_json(&proc_json, reg).unwrap();
    let processed = template
        .process_blocks(
            0,
            Placement {
                origin: (0, 30, 0),
                pivot: (0, 0, 0),
                mirror: Mirror::None,
                rotation: Rotation::None,
            },
            &[processor],
            reg,
            |p| if p.0 < 2 { lava } else { air },
            |_| 0.0,
        )
        .unwrap();
    assert_eq!(reg.name_of(processed[0].state), "minecraft:lava");
    assert_eq!(reg.name_of(processed[1].state), "minecraft:stone");
    assert_eq!(reg.name_of(processed[2].state), "minecraft:stone_slab");
}

#[test]
fn capped_processor_uses_world_seed_positional_rng_and_shuffled_limit() {
    use crate::generation_math::{hash_block_pos, Lcg};
    use crate::structure_transform::{Mirror, Rotation};
    let reg = crate::block_registry::breg().unwrap();
    let gravel = reg.state_of("minecraft:gravel", None);
    let stone = reg.state_of("minecraft:stone", None);
    let air = reg.state_of("minecraft:air", None);
    let blocks = (0..16)
        .map(|i| BlockInfo {
            pos: (i, 0, 0),
            state: if i % 2 == 0 { gravel } else { stone },
            nbt: None,
        })
        .collect();
    let template = Template {
        size: (16, 1, 1),
        palettes: vec![blocks],
        entities: Vec::new(),
    };
    let proc_json = crate::json::jparse(
        br#"{
            "processor_type":"minecraft:capped",
            "limit":2,
            "delegate":{
                "processor_type":"minecraft:rule",
                "rules":[{
                    "input_predicate":{"predicate_type":"minecraft:block_match","block":"minecraft:gravel"},
                    "location_predicate":{"predicate_type":"minecraft:always_true"},
                    "output_state":{"Name":"minecraft:suspicious_gravel","Properties":{"dusted":"0"}},
                    "block_entity_modifier":{"type":"minecraft:append_loot","loot_table":"minecraft:archaeology/trail_ruins_common"}
                }]
            }
        }"#,
    )
    .unwrap();
    let processor = Processor::from_json(&proc_json, reg).unwrap();
    let origin = (100, 60, -40);
    let world_seed = 0x1234_5678_9abc_def0u64;
    let processed = template
        .process_blocks_with_context(
            0,
            Placement {
                origin,
                pivot: (0, 0, 0),
                mirror: Mirror::None,
                rotation: Rotation::None,
            },
            &[processor],
            reg,
            |_| air,
            |_| 0.0,
            |_, _, _| 0,
            world_seed,
        )
        .unwrap();
    // Verify exact native index shuffle and cap=2 replacement count.
    let factory_seed = Lcg::new(world_seed).next_i64();
    let mut rng = Lcg::new((hash_block_pos(origin.0, origin.1, origin.2) ^ factory_seed) as u64);
    let mut expected_indices: Vec<usize> = (0..16).collect();
    for i in (2..=16).rev() {
        let j = rng.next_bound(i as i32) as usize;
        expected_indices.swap(i - 1, j);
    }
    let chosen: Vec<usize> = expected_indices
        .into_iter()
        .filter(|&idx| idx % 2 == 0)
        .take(2)
        .collect();
    for (idx, block) in processed.iter().enumerate() {
        if chosen.contains(&idx) {
            assert_eq!(reg.name_of(block.state), "minecraft:suspicious_gravel");
            let nbt = block.nbt.as_ref().expect("append_loot attaches NBT");
            assert_eq!(
                nbt.get("LootTable").and_then(Tag::string).map(|s| s.to_utf8().unwrap()),
                Some("minecraft:archaeology/trail_ruins_common".to_owned())
            );
            assert!(matches!(nbt.get("LootTableSeed"), Some(Tag::Long(_))));
        } else if idx % 2 == 0 {
            assert_eq!(reg.name_of(block.state), "minecraft:gravel");
            assert!(block.nbt.is_none());
        } else {
            assert_eq!(reg.name_of(block.state), "minecraft:stone");
        }
    }
}

#[test]
fn rule_processor_supports_tag_blockstate_random_axis_pos_and_rottable_tag() {
    use crate::structure_transform::{Mirror, Rotation};
    let reg = crate::block_registry::breg().unwrap();
    let slab_bottom = reg.state_of("minecraft:stone_brick_slab", None);
    let slab_top = reg.with_prop(slab_bottom, "type", "top");
    let air = reg.state_of("minecraft:air", None);
    let template = Template {
        size: (1, 3, 1),
        palettes: vec![vec![
            BlockInfo { pos: (0, 0, 0), state: slab_bottom, nbt: None },
            BlockInfo { pos: (0, 1, 0), state: slab_top, nbt: None },
            BlockInfo { pos: (0, 2, 0), state: reg.state_of("minecraft:deepslate", None), nbt: None },
        ]],
        entities: Vec::new(),
    };
    let list_json = crate::json::jparse(
        br##"{
            "processors":[
                {
                    "processor_type":"minecraft:block_rot",
                    "integrity":0.0,
                    "rottable_blocks":"#minecraft:ancient_city_replaceable"
                },
                {
                    "processor_type":"minecraft:rule",
                    "rules":[
                        {
                            "input_predicate":{
                                "predicate_type":"minecraft:blockstate_match",
                                "block_state":{"Name":"minecraft:stone_brick_slab","Properties":{"type":"top","waterlogged":"false"}}
                            },
                            "location_predicate":{"predicate_type":"minecraft:always_true"},
                            "position_predicate":{
                                "predicate_type":"minecraft:axis_aligned_linear_pos",
                                "axis":"y",
                                "min_dist":0,
                                "max_dist":10,
                                "min_chance":1.0,
                                "max_chance":1.0
                            },
                            "output_state":{"Name":"minecraft:mossy_stone_brick_slab","Properties":{"type":"top","waterlogged":"false"}}
                        },
                        {
                            "input_predicate":{"predicate_type":"minecraft:tag_match","tag":"minecraft:slabs"},
                            "location_predicate":{"predicate_type":"minecraft:always_true"},
                            "output_state":{"Name":"minecraft:cobblestone_slab","Properties":{"type":"bottom","waterlogged":"false"}}
                        }
                    ]
                }
            ]
        }"##,
    )
    .unwrap();
    let processors = Processor::list(&list_json, reg).unwrap();
    let processed = template
        .process_blocks(
            0,
            Placement {
                origin: (0, 64, 0),
                pivot: (0, 0, 0),
                mirror: Mirror::None,
                rotation: Rotation::None,
            },
            &processors,
            reg,
            |_| air,
            |_| 0.5,
        )
        .unwrap();
    // deepslate is in #minecraft:ancient_city_replaceable and dropped at integrity=0.0, draw=0.5.
    assert_eq!(processed.len(), 2);
    assert_eq!(reg.name_of(processed[0].state), "minecraft:cobblestone_slab");
    assert_eq!(reg.name_of(processed[1].state), "minecraft:mossy_stone_brick_slab");
}


include!("structure_template_world_tests_2.rs");
