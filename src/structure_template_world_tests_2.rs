#[test]
fn loot_table_chest_and_decorative_block_entities_place_and_materialize() {
    // Touches process-global generator/registry state; serialized on the world guard.
    let _guard = crate::world_guard();
    use crate::generation_context::FC;
    use crate::generation_math::Xor;
    use crate::generation_payload::{ContainerKind, GenerationPayload};
    use crate::structure_transform::{Mirror, Rotation};
    let reg = crate::block_registry::breg().unwrap();
    let chest = reg.state_of("minecraft:chest", None);
    let furnace = reg.state_of("minecraft:furnace", None);
    let jigsaw = reg.state_of("minecraft:jigsaw", None);
    let pot = reg.state_of("minecraft:decorated_pot", None);
    let spawner = reg.state_of("minecraft:spawner", None);
    let air = reg.state_of("minecraft:air", None);

    let mut loot_nbt = BTreeMap::new();
    loot_nbt.insert(
        NbtString::text("LootTable"),
        Tag::String(NbtString::text("minecraft:chests/abandoned_mineshaft")),
    );
    loot_nbt.insert(NbtString::text("LootTableSeed"), Tag::Long(424242));
    loot_nbt.insert(NbtString::text("id"), Tag::String(NbtString::text("minecraft:chest")));

    let mut furnace_nbt = BTreeMap::new();
    furnace_nbt.insert(NbtString::text("id"), Tag::String(NbtString::text("minecraft:furnace")));
    furnace_nbt.insert(NbtString::text("BurnTime"), Tag::Short(0));
    furnace_nbt.insert(NbtString::text("CookTime"), Tag::Short(0));
    furnace_nbt.insert(NbtString::text("CookTimeTotal"), Tag::Short(200));
    furnace_nbt.insert(NbtString::text("RecipesUsed"), Tag::Compound(BTreeMap::new()));
    furnace_nbt.insert(
        NbtString::text("Items"),
        Tag::List(10, vec![container_entry(0, "minecraft:iron_ore", 1)]),
    );

    let mut jigsaw_nbt = BTreeMap::new();
    jigsaw_nbt.insert(NbtString::text("id"), Tag::String(NbtString::text("minecraft:jigsaw")));
    jigsaw_nbt.insert(NbtString::text("pool"), Tag::String(NbtString::text("minecraft:empty")));

    let mut pot_nbt = BTreeMap::new();
    pot_nbt.insert(NbtString::text("id"), Tag::String(NbtString::text("minecraft:decorated_pot")));
    pot_nbt.insert(NbtString::text("LootTable"), Tag::String(NbtString::text("minecraft:pots/trial_chambers/corridor")));

    let mut spawner_nbt = BTreeMap::new();
    spawner_nbt.insert(NbtString::text("id"), Tag::String(NbtString::text("minecraft:spawner")));

    let template = Template {
        size: (5, 1, 1),
        palettes: vec![vec![
            BlockInfo { pos: (0, 0, 0), state: chest, nbt: Some(Tag::Compound(loot_nbt)) },
            BlockInfo { pos: (1, 0, 0), state: furnace, nbt: Some(Tag::Compound(furnace_nbt)) },
            BlockInfo { pos: (2, 0, 0), state: jigsaw, nbt: Some(Tag::Compound(jigsaw_nbt)) },
            BlockInfo { pos: (3, 0, 0), state: pot, nbt: Some(Tag::Compound(pot_nbt)) },
            BlockInfo { pos: (4, 0, 0), state: spawner, nbt: Some(Tag::Compound(spawner_nbt)) },
        ]],
        entities: Vec::new(),
    };
    assert!(template.validate_placement().is_ok());

    let origin = (4, 70, 4);
    let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).unwrap();
    {
        let mut ctx = FC::new(&mut g);
        ctx.test_no_terrain = true;
        ctx.test_default_air = true;
        let mut rng = Xor::seed_worldgen(9);
        assert!(template
            .place_blocks(
                &mut ctx,
                &mut rng,
                Placement {
                    origin,
                    pivot: (0, 0, 0),
                    mirror: Mirror::None,
                    rotation: Rotation::None,
                },
                &[],
                [0, 0, 0, 31, 255, 31],
            )
            .is_ok());
        assert_eq!(ctx.payloads.len(), 3, "chest loot + furnace + pot loot stage payloads; the jigsaw marker and the bare spawner stage none");
        assert_eq!(
            ctx.payloads[0],
            (
                (4, 70, 4),
                GenerationPayload::LootContainer {
                    kind: ContainerKind::Chest,
                    loot_table: "minecraft:chests/abandoned_mineshaft".to_owned(),
                    loot_seed: Some(424242),
                    record: None,
                }
            )
        );
        assert!(matches!(
            &ctx.payloads[1],
            ((5, 70, 4), GenerationPayload::Container {
                kind: ContainerKind::Furnace,
                slots,
                ..
            }) if slots.len() == 1
        ));
        assert_eq!(
            ctx.payloads[2],
            (
                (7, 70, 4),
                GenerationPayload::LootContainer {
                    kind: ContainerKind::BlockContainer(1),
                    loot_table: "minecraft:pots/trial_chambers/corridor".to_owned(),
                    loot_seed: None,
                    record: None,
                }
            ),
            "a decorated pot's LootTable stages as a loot container"
        );
        let _ = air;
        let mut staged = std::mem::take(&mut ctx.payloads);
        g.stage_payloads((0, 0), &mut staged);
    }
    crate::materialize_generation_payloads(g.take_staged_payloads());
    assert!(
        !crate::chests().lock().unwrap_or_else(|e| e.into_inner()).contains_key(&crate::ContainerKey::ow((4, 70, 4))),
        "placed loot chest remains unexpanded until first open/unpack"
    );
    assert!(crate::unpack_block_loot_if_needed(crate::ow_block((4, 70, 4))));
    let expected_loot = crate::roll_cart_loot(424242);
    assert_eq!(
        crate::chests().lock().unwrap_or_else(|e| e.into_inner()).get(&crate::ContainerKey::ow((4, 70, 4))).cloned(),
        Some(expected_loot)
    );
    assert!(crate::unified_block_entities().lock().unwrap_or_else(|e| e.into_inner()).furnace(crate::ow_block((5, 70, 4))).is_some());
    crate::chests().lock().unwrap_or_else(|e| e.into_inner()).remove(&crate::ContainerKey::ow((4, 70, 4)));
    crate::pending_block_loot().lock().unwrap_or_else(|e| e.into_inner()).remove(&crate::ow_block((4, 70, 4)));
    crate::pending_block_loot().lock().unwrap_or_else(|e| e.into_inner()).remove(&crate::ow_block((7, 70, 4)));
    crate::unified_block_entities().lock().unwrap_or_else(|e| e.into_inner()).remove_furnace(crate::ow_block((5, 70, 4)));
}

#[test]
fn place_blocks_updates_inside_boundary_shapes_and_schedules_inside_fluids() {
    // Touches process-global generator/registry state; serialized on the world guard.
    let _guard = crate::world_guard();
    use crate::generation_context::FC;
    use crate::generation_math::Xor;
    use crate::structure_transform::{Mirror, Rotation};
    let reg = crate::block_registry::breg().unwrap();
    let fence = reg.state_of("minecraft:oak_fence", None);
    let stone = reg.state_of("minecraft:stone", None);
    let water_stair = reg.with_prop(
        reg.state_of("minecraft:oak_stairs", None),
        "waterlogged",
        "true",
    );
    let air = reg.state_of("minecraft:air", None);
    let p_fence = (8, 72, 8);
    let p_stair = (9, 72, 8);
    let template = Template {
        size: (2, 1, 1),
        palettes: vec![vec![
            BlockInfo { pos: (0, 0, 0), state: fence, nbt: None },
            BlockInfo { pos: (1, 0, 0), state: water_stair, nbt: None },
        ]],
        entities: Vec::new(),
    };
    let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).unwrap();
    let mut ctx = FC::new(&mut g);
    ctx.test_no_terrain = true;
    ctx.test_default_air = true;
    ctx.test_base_cell((7, 72, 8), stone);
    ctx.test_base_cell((8, 72, 8), air);
    ctx.test_base_cell((9, 72, 8), air);
    let mut rng = Xor::seed_worldgen(1);
    assert!(template
        .place_blocks(
            &mut ctx,
            &mut rng,
            Placement {
                origin: p_fence,
                pivot: (0, 0, 0),
                mirror: Mirror::None,
                rotation: Rotation::None,
            },
            &[],
            [0, 0, 0, 31, 255, 31],
        )
        .unwrap());
    assert_eq!(
        reg.get_prop(ctx.get(p_fence.0, p_fence.1, p_fence.2), "west").as_deref(),
        Some("true"),
        "placed inside fence must connect to adjacent world full cube"
    );
    assert_eq!(
        ctx.g.generated_fluid_ticks(),
        vec![(p_stair, 0)],
        "placed inside waterlogged stair must reserve fluid tick"
    );
}

/// `updateFromNeighbourShapes`: a written cell whose neighbors are all written
/// too has no exposed face, so only the per-cell pass can connect it.
#[test]
fn neighbour_shapes_pass_connects_a_fully_surrounded_written_fence() {
    // Touches process-global generator/registry state; serialized on the world guard.
    let _guard = crate::world_guard();
    use crate::generation_context::FC;
    use crate::generation_math::Xor;
    use crate::structure_transform::{Mirror, Rotation};
    let reg = crate::block_registry::breg().unwrap();
    let bone = reg.state_of("minecraft:bone_block", None);
    let fence = reg.state_of("minecraft:oak_fence", None);
    let mut blocks = vec![BlockInfo { pos: (0, 0, 0), state: fence, nbt: None }];
    for pos in [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)] {
        blocks.push(BlockInfo { pos, state: bone, nbt: None });
    }
    let template = Template {
        size: (3, 3, 3),
        palettes: vec![blocks],
        entities: Vec::new(),
    };
    let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).unwrap();
    let mut ctx = FC::new(&mut g);
    ctx.test_no_terrain = true;
    ctx.test_default_air = true;
    ctx.test_writes = Some(Vec::new());
    let mut rng = Xor::seed_worldgen(3);
    assert!(template
        .place_blocks(
            &mut ctx,
            &mut rng,
            Placement {
                origin: (8, 72, 8), pivot: (0, 0, 0),
                mirror: Mirror::None, rotation: Rotation::None,
            },
            &[], [0, 0, 0, 31, 255, 31],
        )
        .unwrap());
    let placed = ctx.get(8, 72, 8);
    for side in ["north", "south", "west", "east"] {
        assert_eq!(
            reg.get_prop(placed, side).as_deref(),
            Some("true"),
            "a written fence inside written cubes connects on {side}"
        );
    }
    assert_eq!(
        ctx.test_writes.as_ref().unwrap().len(),
        8,
        "seven template writes plus the one neighbor-shape fix"
    );
}

/// `updateFromNeighbourShapes` applies the fragile-support check to a written
/// cell, not only to world cells at the template edge: a torch the template
/// puts on a single slab must break the way `canSupportCenter` breaks it.
#[test]
fn neighbour_shapes_pass_breaks_fragile_block_on_written_partial_support() {
    // Touches process-global generator/registry state; serialized on the world guard.
    let _guard = crate::world_guard();
    use crate::generation_context::FC;
    use crate::generation_math::Xor;
    use crate::structure_transform::{Mirror, Rotation};
    let reg = crate::block_registry::breg().unwrap();
    let air = reg.state_of("minecraft:air", None);
    let slab = reg.with_prop(reg.state_of("minecraft:oak_slab", None), "type", "bottom");
    let torch = reg.state_of("minecraft:torch", None);
    let template = Template {
        size: (1, 2, 1),
        palettes: vec![vec![
            BlockInfo { pos: (0, 0, 0), state: slab, nbt: None },
            BlockInfo { pos: (0, 1, 0), state: torch, nbt: None },
        ]],
        entities: Vec::new(),
    };
    let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).unwrap();
    let mut ctx = FC::new(&mut g);
    ctx.test_no_terrain = true;
    ctx.test_default_air = true;
    ctx.test_writes = Some(Vec::new());
    let mut rng = Xor::seed_worldgen(5);
    assert!(template
        .place_blocks(
            &mut ctx,
            &mut rng,
            Placement {
                origin: (8, 72, 8), pivot: (0, 0, 0),
                mirror: Mirror::None, rotation: Rotation::None,
            },
            &[], [0, 0, 0, 31, 255, 31],
        )
        .unwrap());
    assert_eq!(ctx.get(8, 72, 8), slab);
    assert_eq!(
        ctx.get(8, 73, 8),
        air,
        "a single slab's top face is not center-sturdy, so the torch breaks"
    );
    assert_eq!(ctx.test_writes.as_ref().unwrap().len(), 3);
}

/// The shared `update_shape` families the bounded edge rule does not name
/// still finalize at template edges: `SnowyDirtBlock.updateShape` marks a
/// written grass block under snow, and `WallBannerBlock.updateShape` drops
/// a banner whose written support leaves (the end city's tower edge case).
#[test]
fn shared_update_families_finalize_at_template_edges() {
    // Touches process-global generator/registry state; serialized on the world guard.
    let _guard = crate::world_guard();
    use crate::generation_context::FC;
    use crate::generation_math::Xor;
    use crate::structure_transform::{Mirror, Rotation};
    let reg = crate::block_registry::breg().unwrap();
    let air = reg.state_of("minecraft:air", None);
    let bone = reg.state_of("minecraft:bone_block", None);
    let grass = reg.state_of("minecraft:grass_block", None);
    let snow = reg.state_of("minecraft:snow_block", None);
    let banner = reg.with_prop(
        reg.state_of("minecraft:magenta_wall_banner", None),
        "facing",
        "south",
    );
    let placement = |origin| Placement {
        origin,
        pivot: (0, 0, 0),
        mirror: Mirror::None,
        rotation: Rotation::None,
    };

    // A written grass block with a snow block above its edge: the inside
    // side of the exposed face gets `snowy=true`.
    let grassy = Template {
        size: (1, 1, 1),
        palettes: vec![vec![BlockInfo { pos: (0, 0, 0), state: grass, nbt: None }]],
        entities: Vec::new(),
    };
    let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).unwrap();
    let mut ctx = FC::new(&mut g);
    ctx.test_no_terrain = true;
    ctx.test_default_air = true;
    ctx.test_base_cell((8, 73, 8), snow);
    let mut rng = Xor::seed_worldgen(11);
    assert!(grassy
        .place_blocks(&mut ctx, &mut rng, placement((8, 72, 8)), &[], [0, 0, 0, 31, 255, 31])
        .unwrap());
    assert_eq!(
        reg.get_prop(ctx.get(8, 72, 8), "snowy").as_deref(),
        Some("true"),
        "grass under an outside snow block must turn snowy"
    );

    // A banner whose support the template erases: facing "south" means the
    // support is the cell north of the banner; writing air there drops it.
    let erase = Template {
        size: (1, 1, 1),
        palettes: vec![vec![BlockInfo { pos: (0, 0, 0), state: air, nbt: None }]],
        entities: Vec::new(),
    };
    let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).unwrap();
    let mut ctx = FC::new(&mut g);
    ctx.test_no_terrain = true;
    ctx.test_default_air = true;
    ctx.test_base_cell((8, 72, 7), bone);
    ctx.test_base_cell((8, 72, 8), banner);
    let mut rng = Xor::seed_worldgen(11);
    assert!(erase
        .place_blocks(&mut ctx, &mut rng, placement((8, 72, 7)), &[], [0, 0, 0, 31, 255, 31])
        .unwrap());
    assert_eq!(ctx.get(8, 72, 7), air, "the template erased the support cell");
    assert_eq!(
        ctx.get(8, 72, 8),
        air,
        "the wall banner loses its written support and drops"
    );
}

/// Extended container staging: dispenser/hopper/shulker-box `Items` and a
/// dispenser `LootTable` are staged instead of silently dropped, while
/// unknown fields still fail closed.
#[test]
fn extended_containers_stage_and_unknown_fields_fail_closed() {
    use crate::generation_payload::{ContainerKind, GenerationPayload};
    let reg = crate::block_registry::breg().unwrap();
    let tag = |entries: Vec<(&str, Tag)>| {
        Tag::Compound(
            entries
                .into_iter()
                .map(|(k, v)| (NbtString::text(k), v))
                .collect(),
        )
    };
    let id = |name: &str| ("id", Tag::String(NbtString::text(name)));
    let items = |slot: i8, item: &str, count: i32| {
        ("Items", Tag::List(10, vec![container_entry(slot, item, count)]))
    };

    for (block, kind) in [
        ("minecraft:dispenser", ContainerKind::BlockContainer(9)),
        ("minecraft:dropper", ContainerKind::BlockContainer(9)),
        ("minecraft:crafter", ContainerKind::BlockContainer(9)),
        ("minecraft:hopper", ContainerKind::BlockContainer(5)),
        ("minecraft:white_shulker_box", ContainerKind::Chest),
    ] {
        let state = reg.state_of(block, None);
        let nbt = tag(vec![id(block), items(0, "minecraft:iron_ore", 3)]);
        assert!(
            !Template::is_passthrough_block_entity(state, &nbt, reg),
            "{block} must route through the payload seam, not passthrough"
        );
        assert_eq!(
            Template::staged_payload(&nbt, state, reg),
            Ok(GenerationPayload::Container {
                kind,
                slots: vec![(0, megu_proto::item_id_by_name("minecraft:iron_ore").map(i64::from).unwrap(), 3)],
                record: None,
            }),
            "{block} Items stage into the owning store"
        );
    }

    let dispenser = reg.state_of("minecraft:dispenser", None);
    let loot = tag(vec![
        id("minecraft:dispenser"),
        ("LootTable", Tag::String(NbtString::text("minecraft:chests/simple_dungeon"))),
        ("LootTableSeed", Tag::Long(7)),
    ]);
    assert_eq!(
        Template::staged_payload(&loot, dispenser, reg),
        Ok(GenerationPayload::LootContainer {
            kind: ContainerKind::BlockContainer(9),
            loot_table: "minecraft:chests/simple_dungeon".to_owned(),
            loot_seed: Some(7),
            record: None,
        }),
        "a dispenser LootTable now stages instead of being dropped"
    );

    let bad = tag(vec![
        id("minecraft:dispenser"),
        items(0, "minecraft:iron_ore", 1),
        ("Failure", Tag::Int(1)),
    ]);
    assert!(Template::staged_payload(&bad, dispenser, reg).is_err(),
        "an unhandled field on a storable container is refused");

    // Content keys a live store reads but the seam cannot carry yet are
    // refused rather than silently dropped.
    let lectern = reg.state_of("minecraft:lectern", None);
    assert!(Template::is_passthrough_block_entity(
        lectern,
        &tag(vec![id("minecraft:lectern")]),
        reg
    ));
    assert!(!Template::is_passthrough_block_entity(
        lectern,
        &tag(vec![id("minecraft:lectern"), ("Book", Tag::Compound(BTreeMap::new()))]),
        reg
    ));
    assert!(Template::staged_payload(
        &tag(vec![id("minecraft:lectern"), ("Book", Tag::Compound(BTreeMap::new()))]),
        lectern,
        reg
    )
    .is_err());
    let bookshelf = reg.state_of("minecraft:chiseled_bookshelf", None);
    assert!(!Template::is_passthrough_block_entity(
        bookshelf,
        &tag(vec![id("minecraft:chiseled_bookshelf"), items(0, "minecraft:book", 1)]),
        reg
    ));

    // A brewing stand now has a payload route: `dqk.b` writes `BrewTime`, `Items`
    // and `Fuel`, so its record is carried whole instead of passing through. A
    // campfire still has none — its `CookingTimes`/`CookingTotalTimes` write is not
    // modelled — so it stays passthrough and saves as its own default.
    let brewing = reg.state_of("minecraft:brewing_stand", None);
    assert!(!Template::is_passthrough_block_entity(
        brewing,
        &tag(vec![id("minecraft:brewing_stand"), items(0, "minecraft:iron_ore", 1)]),
        reg
    ));
    let campfire = reg.state_of("minecraft:campfire", None);
    assert!(Template::is_passthrough_block_entity(
        campfire,
        &tag(vec![id("minecraft:campfire"), items(0, "minecraft:iron_ore", 1)]),
        reg
    ));
}

/// A decorated pot stages on both shapes: its `LootTable` as the container's table
/// with the sherd list riding in the payload's residual record, and its `sherds`/
/// `item` alone as the pot's own compound. It used to be classed as passthrough, so
/// the sherd pattern list never left the template and every trial-chamber pot saved
/// with bare `{id, x, y, z}` (or a table and no sherds).
#[test]
fn decorated_pot_sherds_ride_with_its_loot_record() {
    use crate::generation_payload::{ContainerKind, GenerationPayload};
    let reg = crate::block_registry::breg().unwrap();
    let pot = reg.state_of("minecraft:decorated_pot", None);
    let tag = |entries: Vec<(&str, Tag)>| {
        Tag::Compound(
            entries
                .into_iter()
                .map(|(k, v)| (NbtString::text(k), v))
                .collect(),
        )
    };
    let sherd_pot = tag(vec![
        ("id", Tag::String(NbtString::text("minecraft:decorated_pot"))),
        ("LootTable", Tag::String(NbtString::text("minecraft:pots/trial_chambers/corridor"))),
        ("sherds", Tag::List(8, vec![])),
    ]);
    assert!(
        !Template::is_passthrough_block_entity(pot, &sherd_pot, reg),
        "a pot carrying sherds stages its record, sherds included"
    );
    assert_eq!(
        Template::staged_payload(&sherd_pot, pot, reg),
        Ok(GenerationPayload::LootContainer {
            kind: ContainerKind::BlockContainer(1),
            loot_table: "minecraft:pots/trial_chambers/corridor".to_owned(),
            loot_seed: None,
            record: Some(
                crate::nbt::write_named(
                    &NbtString::text(""),
                    &tag(vec![("sherds", Tag::List(8, vec![]))])
                )
                .expect("the residual encodes")
            ),
        }),
        "the table stages with the pot's sherds in the residual"
    );
    let loot_pot = tag(vec![
        ("id", Tag::String(NbtString::text("minecraft:decorated_pot"))),
        ("LootTable", Tag::String(NbtString::text("minecraft:pots/trial_chambers/corridor"))),
    ]);
    assert!(!Template::is_passthrough_block_entity(pot, &loot_pot, reg));
    assert_eq!(
        Template::staged_payload(&loot_pot, pot, reg),
        Ok(GenerationPayload::LootContainer {
            kind: ContainerKind::BlockContainer(1),
            loot_table: "minecraft:pots/trial_chambers/corridor".to_owned(),
            loot_seed: None,
            record: None,
        })
    );
}

#[test]
fn suspicious_template_blocks_stage_brushable_archaeology() {
    use crate::generation_payload::GenerationPayload;
    let reg = crate::block_registry::breg().unwrap();
    for (name, table) in [
        ("minecraft:suspicious_gravel", "minecraft:archaeology/ocean_ruin_cold"),
        ("minecraft:suspicious_sand", "minecraft:archaeology/ocean_ruin_warm"),
    ] {
        let state = reg.state_of(name, None);
        let tag = Tag::Compound(BTreeMap::from([
            (NbtString::text("id"), Tag::String(NbtString::text("minecraft:brushable_block"))),
            (NbtString::text("LootTable"), Tag::String(NbtString::text(table))),
            (NbtString::text("LootTableSeed"), Tag::Long(91)),
        ]));
        assert!(!Template::is_passthrough_block_entity(state, &tag, reg));
        assert_eq!(
            Template::staged_payload(&tag, state, reg),
            Ok(GenerationPayload::Brushable {
                loot_table: table.to_owned(),
                loot_seed: Some(91),
            })
        );
    }
}

/// A suspicious block with no `LootTable` keeps its buried `item`, which no payload
/// field models, so its whole compound stays template-record passthrough
/// (`BrushableBlockEntity.saveAdditional` writes `item` exactly on the blocks that
/// carry no table). Staging it as a brushable would write the block-entity type and
/// its position and drop the item.
#[test]
fn a_buried_item_without_a_table_stays_a_template_record() {
    let reg = crate::block_registry::breg().unwrap();
    let state = reg.state_of("minecraft:suspicious_sand", None);
    let tag = Tag::Compound(BTreeMap::from([
        (NbtString::text("id"), Tag::String(NbtString::text("minecraft:brushable_block"))),
        (
            NbtString::text("item"),
            Tag::Compound(BTreeMap::from([
                (NbtString::text("id"), Tag::String(NbtString::text("minecraft:emerald"))),
                (NbtString::text("count"), Tag::Int(2)),
            ])),
        ),
    ]));
    assert!(Template::is_passthrough_block_entity(state, &tag, reg));
}

/// A trial spawner's and a vault's block-entity NBT is the *input* to the two
/// block entities' `loadAdditional`, not their saved form, so the payload is the
/// codec canonical form. Dropping the configs is what made generated trial chambers
/// inert; carrying the template's bytes through instead loses the rest of what the
/// pinned server saves, which is what this pins:
///
/// * a trial spawner's `ominous_config` is decoded over a base of its own
///   `normal_config` (`TrialSpawnerBlockEntity.loadAdditional`, `dsc.a`, merges the
///   normal compound into the ominous one), so a trial-chamber spawner that ships only
///   `{loot_tables_to_eject, simultaneous_mobs, total_mobs}` as its ominous override
///   inherits the normal config's `spawn_potentials`, `ticks_between_spawn` and
///   per-player additions, exactly as the pinned 1.21.1 server saved it;
/// * every `TrialSpawnerConfig` field is `lenientOptionalFieldOf(name, DEFAULT.field)`
///   (`dsg.a`, `dsg.a` is `(4, 6.0f, 2.0f, 2.0f, 1.0f, 40, empty, ...)`), and the encode
///   omits a scalar equal to its default — the merged `simultaneous_mobs: 2.0` is gone;
/// * a vault writes `shared_data` and `server_data` even when nothing set them
///   (`VaultBlockEntity.saveAdditional`, `dsk.b`, `dso.b`/`dsn.b` encode the defaults to
///   two empty compounds).
#[test]
fn trial_spawner_and_vault_nbt_stage_the_codec_canonical_form() {
    use crate::generation_payload::GenerationPayload;
    let reg = crate::block_registry::breg().unwrap();
    let tag = |entries: Vec<(&str, Tag)>| {
        Tag::Compound(
            entries
                .into_iter()
                .map(|(k, v)| (NbtString::text(k), v))
                .collect(),
        )
    };
    let spawn_potential = |id: &str| {
        Tag::List(
            10,
            vec![tag(vec![
                ("weight", Tag::Int(1)),
                (
                    "data",
                    tag(vec![(
                        "entity",
                        tag(vec![("id", Tag::String(NbtString::text(id)))]),
                    )]),
                ),
            ])],
        )
    };
    let ejectables = || {
        Tag::List(
            10,
            vec![
                tag(vec![
                    (
                        "data",
                        Tag::String(NbtString::text(
                            "minecraft:spawners/ominous/trial_chamber/key",
                        )),
                    ),
                    ("weight", Tag::Int(3)),
                ]),
                tag(vec![
                    (
                        "data",
                        Tag::String(NbtString::text(
                            "minecraft:spawners/ominous/trial_chamber/consumables",
                        )),
                    ),
                    ("weight", Tag::Int(7)),
                ]),
            ],
        )
    };
    // `data/minecraft/structure/trial_chambers/spawner/breeze/breeze.nbt`'s own two
    // configs: the normal one full, the ominous one a three-field override.
    let normal_in = tag(vec![
        ("simultaneous_mobs", float_tag(1.0)),
        ("simultaneous_mobs_added_per_player", float_tag(0.5)),
        ("spawn_potentials", spawn_potential("minecraft:breeze")),
        ("ticks_between_spawn", Tag::Int(20)),
        ("total_mobs", float_tag(2.0)),
        ("total_mobs_added_per_player", float_tag(1.0)),
    ]);
    let ominous_in = tag(vec![
        ("loot_tables_to_eject", ejectables()),
        ("simultaneous_mobs", float_tag(2.0)),
        ("total_mobs", float_tag(4.0)),
    ]);
    let trial = reg.state_of("minecraft:trial_spawner", None);
    let trial_tag = tag(vec![
        ("normal_config", normal_in.clone()),
        ("ominous_config", ominous_in.clone()),
    ]);
    assert!(
        !Template::is_passthrough_block_entity(trial, &trial_tag, reg),
        "a configured trial spawner must not pass through"
    );
    let vault = reg.state_of("minecraft:vault", None);
    let vault_config = tag(vec![
        (
            "loot_table",
            Tag::String(NbtString::text(
                "minecraft:chests/trial_chambers/reward_ominous",
            )),
        ),
        (
            "key_item",
            tag(vec![
                ("id", Tag::String(NbtString::text("minecraft:ominous_trial_key"))),
                ("count", Tag::Int(1)),
            ]),
        ),
    ]);
    let vault_tag = tag(vec![("config", vault_config.clone())]);
    assert!(
        !Template::is_passthrough_block_entity(vault, &vault_tag, reg),
        "a configured vault must not pass through"
    );

    let staged = |block_tag: &Tag, state: u32| {
        let payload = Template::staged_payload(block_tag, state, reg)
            .expect("trial spawner/vault NBT stages");
        let GenerationPayload::BlockEntityNbt(bytes) = payload else {
            panic!("trial spawner/vault stage an NBT payload");
        };
        let (name, restored) = crate::nbt::read_named(&bytes).expect("staged NBT parses back");
        assert!(name.0.is_empty());
        restored
    };

    // The merged ominous config: the normal config's fields, then the override.
    let want_ominous = tag(vec![
        ("loot_tables_to_eject", ejectables()),
        ("simultaneous_mobs_added_per_player", float_tag(0.5)),
        ("spawn_potentials", spawn_potential("minecraft:breeze")),
        ("ticks_between_spawn", Tag::Int(20)),
        ("total_mobs", float_tag(4.0)),
        ("total_mobs_added_per_player", float_tag(1.0)),
    ]);
    assert_eq!(
        staged(&trial_tag, trial),
        tag(vec![
            ("normal_config", normal_in.clone()),
            ("ominous_config", want_ominous),
        ]),
        "the normal config is the ominous config's base, and no default-valued field survives"
    );
    assert_eq!(
        staged(&vault_tag, vault),
        tag(vec![
            ("config", vault_config),
            ("shared_data", empty_compound()),
            ("server_data", empty_compound()),
        ]),
        "a vault always saves both data compounds, empty when nothing set them"
    );
    // `TrialSpawner.getOminousConfigForSerialization` (`dsf.n`) answers
    // `TrialSpawnerConfig.DEFAULT` when the ominous config equals the normal one.
    let equal_tag = tag(vec![
        ("normal_config", normal_in.clone()),
        ("ominous_config", normal_in.clone()),
    ]);
    let restored = staged(&equal_tag, trial);
    assert_eq!(
        restored.get("ominous_config"),
        Some(&empty_compound()),
        "an ominous config equal to the normal one serializes as the default record"
    );
    // A template that ships neither config still stages both, as the default record.
    let bare = staged(&tag(vec![]), trial);
    assert_eq!(bare.get("normal_config"), Some(&empty_compound()));
    assert_eq!(bare.get("ominous_config"), Some(&empty_compound()));
}

/// `SpawnData.entity.id` is the one spawner field the runtime model keeps;
/// the rest of the vanilla `BaseSpawner` layout is accepted by name, and
/// anything outside it — or a malformed `SpawnData` — fails closed.
#[test]
fn spawner_spawn_data_stages_entity_and_fails_closed() {
    use crate::generation_payload::GenerationPayload;
    let reg = crate::block_registry::breg().unwrap();
    let spawner = reg.state_of("minecraft:spawner", None);
    let tag = |entries: Vec<(&str, Tag)>| {
        Tag::Compound(
            entries
                .into_iter()
                .map(|(k, v)| (NbtString::text(k), v))
                .collect(),
        )
    };
    let spawn_data = tag(vec![(
        "entity",
        tag(vec![("id", Tag::String(NbtString::text("minecraft:cave_spider")))]),
    )]);
    let full = tag(vec![
        ("id", Tag::String(NbtString::text("minecraft:spawner"))),
        ("Delay", Tag::Short(0)),
        ("MinSpawnDelay", Tag::Short(200)),
        ("MaxSpawnDelay", Tag::Short(800)),
        ("SpawnCount", Tag::Short(4)),
        ("MaxNearbyEntities", Tag::Short(6)),
        ("RequiredPlayerRange", Tag::Short(16)),
        ("SpawnRange", Tag::Short(4)),
        ("SpawnData", spawn_data.clone()),
        (
            "SpawnPotentials",
            Tag::List(10, vec![tag(vec![
                ("weight", Tag::Int(1)),
                ("data", tag(vec![(
                    "entity",
                    tag(vec![("id", Tag::String(NbtString::text("minecraft:cave_spider")))]),
                )])),
            ])]),
        ),
    ]);
    assert!(!Template::is_passthrough_block_entity(spawner, &full, reg),
        "a configured spawner must not pass through");
    assert_eq!(
        Template::staged_payload(&full, spawner, reg),
        Ok(GenerationPayload::SpawnerEntity(
            "minecraft:cave_spider".to_owned()
        )),
        "the serving entity id survives staging"
    );

    let id_only = tag(vec![("id", Tag::String(NbtString::text("minecraft:spawner")))]);
    assert!(
        Template::is_passthrough_block_entity(spawner, &id_only, reg),
        "a bare spawner marker stays structural"
    );

    for (case, nbt) in [
        ("unknown field", tag(vec![
            ("id", Tag::String(NbtString::text("minecraft:spawner"))),
            ("SpawnData", spawn_data.clone()),
            ("PlayerRange", Tag::Short(4)),
        ])),
        ("SpawnData is not a compound", tag(vec![
            ("SpawnData", Tag::Int(3)),
        ])),
        ("SpawnPotentials not a list", tag(vec![
            ("SpawnData", spawn_data.clone()),
            ("SpawnPotentials", Tag::Compound(BTreeMap::new())),
        ])),
        ("entity id missing", tag(vec![(
            "SpawnData",
            tag(vec![("entity", tag(vec![]))]),
        )])),
    ] {
        assert!(
            Template::staged_payload(&nbt, spawner, reg).is_err(),
            "malformed spawner NBT must fail closed: {case}"
        );
    }
}

/// `SpawnData` on a placed spawner block reaches the payload seam end to end.
#[test]
fn place_blocks_stages_the_spawner_entity() {
    // Touches process-global generator/registry state; serialized on the world guard.
    let _guard = crate::world_guard();
    use crate::generation_context::FC;
    use crate::generation_math::Xor;
    use crate::generation_payload::GenerationPayload;
    use crate::structure_transform::{Mirror, Rotation};
    let reg = crate::block_registry::breg().unwrap();
    let spawner = reg.state_of("minecraft:spawner", None);
    let mut inner = BTreeMap::new();
    inner.insert(NbtString::text("id"), Tag::String(NbtString::text("minecraft:cave_spider")));
    let mut spawn_data = BTreeMap::new();
    spawn_data.insert(NbtString::text("entity"), Tag::Compound(inner));
    let mut nbt = BTreeMap::new();
    nbt.insert(NbtString::text("id"), Tag::String(NbtString::text("minecraft:spawner")));
    nbt.insert(NbtString::text("SpawnData"), Tag::Compound(spawn_data));
    let template = Template {
        size: (1, 1, 1),
        palettes: vec![vec![BlockInfo {
            pos: (0, 0, 0),
            state: spawner,
            nbt: Some(Tag::Compound(nbt)),
        }]],
        entities: Vec::new(),
    };
    assert!(template.validate_placement().is_ok());
    let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).unwrap();
    let mut ctx = FC::new(&mut g);
    ctx.test_no_terrain = true;
    ctx.test_default_air = true;
    let mut rng = Xor::seed_worldgen(13);
    assert!(template
        .place_blocks(
            &mut ctx,
            &mut rng,
            Placement {
                origin: (8, 72, 8), pivot: (0, 0, 0),
                mirror: Mirror::None, rotation: Rotation::None,
            },
            &[], [0, 0, 0, 31, 255, 31],
        )
        .unwrap());
    assert_eq!(
        ctx.payloads,
        vec![(
            (8, 72, 8),
            GenerationPayload::SpawnerEntity("minecraft:cave_spider".to_owned())
        )]
    );
}

/// A sign's `back_text` is decoded with the same rules as the front: a
/// malformed back side fails closed even though the payload only carries
/// the front's four lines today.
#[test]
fn sign_back_text_is_validated_and_front_text_stages() {
    use crate::generation_payload::GenerationPayload;
    let reg = crate::block_registry::breg().unwrap();
    let sign = reg.state_of("minecraft:oak_sign", None);
    let side = |lines: [&str; 4]| {
        Tag::Compound(BTreeMap::from([
            (
                NbtString::text("messages"),
                Tag::List(
                    8,
                    lines
                        .iter()
                        .map(|l| {
                            Tag::String(NbtString::text(format!("\"{l}\"").as_str()))
                        })
                        .collect(),
                ),
            ),
            (NbtString::text("color"), Tag::String(NbtString::text("white"))),
            (NbtString::text("has_glowing_text"), Tag::Byte(0)),
        ]))
    };
    let mut nbt = BTreeMap::new();
    nbt.insert(NbtString::text("front_text"), side(["Front", "", "", ""]));
    nbt.insert(NbtString::text("back_text"), side(["Back", "", "", ""]));
    assert_eq!(
        Template::staged_payload(&Tag::Compound(nbt), sign, reg),
        Ok(GenerationPayload::Sign([
            "Front".to_owned(),
            String::new(),
            String::new(),
            String::new()
        ])),
        "a valid back_text validates and the front still stages"
    );
    let mut nbt = BTreeMap::new();
    nbt.insert(NbtString::text("front_text"), side(["Front", "", "", ""]));
    nbt.insert(
        NbtString::text("back_text"),
        Tag::Compound(BTreeMap::from([(
            NbtString::text("messages"),
            Tag::List(8, vec![Tag::String(NbtString::text("\"x\""))]),
        )])),
    );
    assert_eq!(
        Template::staged_payload(&Tag::Compound(nbt), sign, reg),
        Err("a sign side has exactly four messages"),
        "a malformed back_text is refused, not silently dropped"
    );
}

/// This entry point carries the shared entity seam, so a template whose `entities`
/// list is populated places — it is not refused.
///
/// Vanilla runs `StructureTemplate.placeEntities` for every caller of
/// `placeInWorld`, so "this template carries an entity" was never a reason to fail;
/// refusing made this the third owner with its own entity behaviour. The template
/// below pins the two facts a fabricated block-centre anchor would get wrong: the
/// stored doubles (`[0.5, 0.0, 0.25]`, not the block centre) and the `Rotation` yaw.
/// This fails against the old code: the call answered
/// `Err("template placement does not handle template entities")` and staged nothing.
#[test]
fn place_blocks_stages_a_template_carrying_entities() {
    // Touches process-global generator/registry state; serialized on the world guard.
    let _guard = crate::world_guard();
    use crate::generation_payload::GenerationPayload;
    let reg = crate::block_registry::breg().unwrap();
    let template = Template {
        size: (1, 1, 1),
        palettes: vec![vec![BlockInfo {
            pos: (0, 0, 0),
            state: reg.state_of("minecraft:bone_block", None),
            nbt: None,
        }]],
        entities: vec![EntityInfo {
            pos: [0.5, 0.0, 0.25],
            block_pos: (0, 0, 0),
            nbt: Tag::Compound(BTreeMap::from([
                (
                    NbtString::text("id"),
                    Tag::String(NbtString::text("minecraft:pig")),
                ),
                (
                    NbtString::text("Rotation"),
                    Tag::List(
                        5,
                        vec![Tag::Float(90.0f32.to_bits()), Tag::Float(0.0f32.to_bits())],
                    ),
                ),
                (
                    NbtString::text("PersistenceRequired"),
                    Tag::Byte(1),
                ),
            ])),
        }],
    };
    let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).unwrap();
    let mut ctx = crate::generation_context::FC::new(&mut g);
    ctx.test_no_terrain = true;
    ctx.test_default_air = true;
    let mut rng = Xor::seed_worldgen(5);
    assert_eq!(
        template.place_blocks(
            &mut ctx,
            &mut rng,
            Placement {
                origin: (8, 72, 8), pivot: (0, 0, 0),
                mirror: Mirror::None, rotation: Rotation::None,
            },
            &[],
            [0, 0, 0, 31, 255, 31],
        ),
        Ok(true),
        "a template carrying entities places instead of being refused",
    );
    assert_eq!(
        ctx.get(8, 72, 8),
        reg.state_of("minecraft:bone_block", None),
        "the placement wrote its blocks"
    );
    assert_eq!(
        ctx.payloads.len(),
        1,
        "the entity reaches the payload seam"
    );
    let (payload_pos, payload) = &ctx.payloads[0];
    assert_eq!(*payload_pos, (8, 72, 8), "the payload key is the placed block");
    let GenerationPayload::Entity {
        id,
        pos,
        yaw,
        nbt,
    } = payload
    else {
        panic!("a template entity stages the living-entity payload");
    };
    assert_eq!(id, "minecraft:pig");
    assert_eq!(
        *pos,
        [8.5, 72.0, 8.25],
        "the stored doubles transformed by the origin, not a block centre"
    );
    assert_eq!(*yaw, 90.0, "the `Rotation` yaw");
    let (_, staged) = crate::nbt::read_named(
        nbt.as_deref()
            .expect("the template's compound travels with the spawn"),
    )
    .expect("the staged compound decodes");
    assert_eq!(
        staged.get("PersistenceRequired"),
        Some(&Tag::Byte(1)),
        "the template's own fields survive the wire"
    );
}

/// `CarpetBlock.updateShape` checks `!level.isEmptyBlock(below)` on every
/// direction: a written cell that empties the floor drops the carpet, and a
/// liquid floor keeps it (the floor is not air even though it is fluid).
/// `RedStoneWireBlock.updateShape` carries its survival check only on DOWN:
/// a written neighbour that leaves the below cell non-`isFaceSturdy(UP, FULL)`
/// drops the wire, while a hopper or a sturdy top keeps it, and a horizontal
/// touch leaves the wire's side graph to the placed state.
#[test]
fn place_blocks_breaks_carpets_and_redstone_wire_on_lost_support() {
    // Touches process-global generator/registry state; serialized on the world guard.
    let _guard = crate::world_guard();
    use crate::generation_context::FC;
    use crate::generation_math::Xor;
    use crate::structure_transform::{Mirror, Rotation};
    let reg = crate::block_registry::breg().unwrap();
    let air = reg.state_of("minecraft:air", None);
    let stone = reg.state_of("minecraft:stone", None);
    let carpet = reg.state_of("minecraft:white_carpet", None);
    let wire = reg.state_of("minecraft:redstone_wire", None);
    let hopper = reg.state_of("minecraft:hopper", None);
    let bottom_slab = reg.with_prop(reg.state_of("minecraft:oak_slab", None), "type", "bottom");
    let run = |world: &[((i32, i32, i32), u32)],
               writes: &[((i32, i32, i32), u32)],
               read: (i32, i32, i32)| {
        let template = Template {
            size: (1, 1, 1),
            palettes: vec![writes
                .iter()
                .map(|&(_, state)| BlockInfo { pos: (0, 0, 0), state, nbt: None })
                .collect()],
            entities: Vec::new(),
        };
        let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).unwrap();
        let mut ctx = FC::new(&mut g);
        ctx.test_no_terrain = true;
        ctx.test_default_air = true;
        for &(p, st) in world {
            ctx.test_base_cell(p, st);
        }
        let mut rng = Xor::seed_worldgen(7);
        template
            .place_blocks(
                &mut ctx,
                &mut rng,
                Placement {
                    origin: writes[0].0,
                    pivot: (0, 0, 0),
                    mirror: Mirror::None,
                    rotation: Rotation::None,
                },
                &[],
                [0, 0, 0, 31, 255, 31],
            )
            .unwrap();
        ctx.get(read.0, read.1, read.2)
    };
    // Carpet over a floor the template erases: DOWN-touch -> air.
    assert_eq!(
        run(
            &[((8, 72, 8), stone), ((8, 73, 8), carpet)],
            &[((8, 72, 8), air)],
            (8, 73, 8)
        ),
        air,
        "a carpet whose floor becomes empty drops, on any direction"
    );
    // Carpet over water: `isEmptyBlock` is the air predicate, not a dry one.
    assert_eq!(
        run(
            &[((8, 72, 8), reg.state_of("minecraft:water", None)), ((8, 73, 8), carpet), ((9, 73, 8), air)],
            &[((9, 73, 8), stone)],
            (8, 73, 8)
        ),
        carpet,
        "a carpet over water stays: water is not an empty block"
    );
    // Wire above a written half slab: bottom slab's UP face is not FULL.
    assert_eq!(
        run(
            &[((8, 73, 8), wire)],
            &[((8, 72, 8), bottom_slab)],
            (8, 73, 8)
        ),
        air,
        "wire above a bottom slab loses isFaceSturdy(_, UP, FULL) and drops"
    );
    // Wire above a written hopper: `canSurviveOn` accepts hoppers.
    assert_eq!(
        run(
            &[((8, 73, 8), wire)],
            &[((8, 72, 8), hopper)],
            (8, 73, 8)
        ),
        wire,
        "wire above a hopper stays"
    );
    // Wire above a written full cube stays too.
    assert_eq!(
        run(
            &[((8, 73, 8), wire)],
            &[((8, 72, 8), stone)],
            (8, 73, 8)
        ),
        wire,
        "wire above a full cube stays"
    );
    // A horizontal touch does not rewrite the wire: the horizontal arms
    // recompute the wire graph, which this path does not own.
    assert_eq!(
        run(
            &[((8, 73, 8), wire), ((9, 73, 8), air)],
            &[((9, 73, 8), stone)],
            (8, 73, 8)
        ),
        wire,
        "a horizontal edge leaves the wire's placed side properties alone"
    );
}

/// `BaseRailBlock.updateShape` (`dfn.a`) only schedules the waterlogged
/// fluid tick — it never rewrites the rail — and `FallingBlock.updateShape`
/// (`diu.a`) only reserves a block tick. Both keep their state at a template
/// edge; the waterlogged rail's fluid reservation still files.
#[test]
fn place_blocks_keeps_rails_and_falling_blocks_but_reserves_rail_water_tick() {
    // Touches process-global generator/registry state; serialized on the world guard.
    let _guard = crate::world_guard();
    use crate::generation_context::FC;
    use crate::generation_math::Xor;
    use crate::structure_transform::{Mirror, Rotation};
    let reg = crate::block_registry::breg().unwrap();
    let stone = reg.state_of("minecraft:stone", None);
    let rail = reg.state_of("minecraft:rail", None);
    let sand = reg.state_of("minecraft:sand", None);
    let water_rail = reg.with_prop(rail, "waterlogged", "true");
    let template = Template {
        size: (1, 1, 1),
        palettes: vec![vec![BlockInfo { pos: (0, 0, 0), state: stone, nbt: None }]],
        entities: Vec::new(),
    };
    let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).unwrap();
    let mut ctx = FC::new(&mut g);
    ctx.test_no_terrain = true;
    ctx.test_default_air = true;
    ctx.test_base_cell((8, 73, 8), rail);
    ctx.test_base_cell((9, 72, 8), water_rail);
    ctx.test_base_cell((8, 71, 8), sand);
    let mut rng = Xor::seed_worldgen(9);
    template
        .place_blocks(
            &mut ctx,
            &mut rng,
            Placement {
                origin: (8, 72, 8), pivot: (0, 0, 0),
                mirror: Mirror::None, rotation: Rotation::None,
            },
            &[],
            [0, 0, 0, 31, 255, 31],
        )
        .unwrap();
    assert_eq!(ctx.get(8, 73, 8), rail, "rails ignore updateShape writes");
    assert_eq!(
        ctx.get(9, 72, 8),
        water_rail,
        "a waterlogged rail keeps its state too"
    );
    assert_eq!(
        ctx.get(8, 71, 8),
        sand,
        "falling blocks only reserve a tick; there is no shape write"
    );
    assert_eq!(
        ctx.g.generated_fluid_ticks(),
        vec![((9, 72, 8), 0)],
        "the waterlogged rail's fluid tick reservation still files"
    );
}

/// `StructurePiece.placeBlock` files `SHAPE_CHECK_BLOCKS` writes for
/// `postProcessGeneration`; the bounded template path files the same mark
/// for its writes, and only for them.
#[test]
fn place_blocks_files_shape_check_marks_only_for_marked_states() {
    // Touches process-global generator/registry state; serialized on the world guard.
    let _guard = crate::world_guard();
    use crate::generation_context::FC;
    use crate::generation_math::Xor;
    use crate::structure_transform::{Mirror, Rotation};
    let reg = crate::block_registry::breg().unwrap();
    let template = Template {
        size: (2, 1, 1),
        palettes: vec![vec![
            BlockInfo {
                pos: (0, 0, 0),
                state: reg.state_of("minecraft:oak_fence", None),
                nbt: None,
            },
            BlockInfo {
                pos: (1, 0, 0),
                state: reg.state_of("minecraft:stone", None),
                nbt: None,
            },
        ]],
        entities: Vec::new(),
    };
    let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).unwrap();
    let mut ctx = FC::new(&mut g);
    ctx.test_no_terrain = true;
    ctx.test_default_air = true;
    let mut rng = Xor::seed_worldgen(11);
    template
        .place_blocks(
            &mut ctx,
            &mut rng,
            Placement {
                origin: (8, 72, 8), pivot: (0, 0, 0),
                mirror: Mirror::None, rotation: Rotation::None,
            },
            &[],
            [0, 0, 0, 31, 255, 31],
        )
        .unwrap();
    assert_eq!(
        ctx.shape_marks,
        vec![(8, 72, 8)],
        "the fence write files its SHAPE_CHECK mark; the full cube does not"
    );
}

/// `Entity.mirror`/`Entity.rotate` exactly as `placeEntities` composes them:
/// `f = mirror(m)(w) + rotate(r)(w) - raw` with `w = wrapDegrees(raw)`, so
/// the stored yaw is wrapped twice — once inside each call — and an
/// out-of-range stored yaw keeps its residue. `pitch` passes through.
#[test]
fn transformed_entities_applies_native_yaw_mirror_and_rotation() {
    use crate::structure_transform::{Mirror, Rotation};
    let entity = |yaw: f32, pitch: f32| EntityInfo {
        pos: [0.25, 0.5, 0.75],
        block_pos: (0, 0, 0),
        nbt: Tag::Compound(BTreeMap::from([
            (
                NbtString::text("id"),
                Tag::String(NbtString::text("minecraft:pig")),
            ),
            (
                NbtString::text("Rotation"),
                Tag::List(
                    5,
                    vec![Tag::Float(yaw.to_bits()), Tag::Float(pitch.to_bits())],
                ),
            ),
        ])),
    };
    let place = |mirror, rotation| Placement {
        origin: (0, 0, 0),
        pivot: (0, 0, 0),
        mirror,
        rotation,
    };
    // (yaw, mirror, rotation) -> f. Values are the literal native formula,
    // not a wrapped yaw: e.g. north (180) mirrored left_right yields 0.
    for (yaw, mirror, rotation, want) in [
        (0.0f32, Mirror::None, Rotation::None, 0.0f32),
        (0.0, Mirror::None, Rotation::Clockwise90, 90.0),
        (0.0, Mirror::None, Rotation::Clockwise180, 180.0),
        (0.0, Mirror::None, Rotation::Counterclockwise90, 270.0),
        (90.0, Mirror::LeftRight, Rotation::None, 90.0),
        (90.0, Mirror::FrontBack, Rotation::None, -90.0),
        (180.0, Mirror::LeftRight, Rotation::None, 0.0),
        (45.0, Mirror::LeftRight, Rotation::Clockwise90, 225.0),
        (370.0, Mirror::None, Rotation::None, -350.0),
    ] {
        let template = Template {
            size: (1, 1, 1),
            palettes: vec![Vec::new()],
            entities: vec![entity(yaw, 30.0)],
        };
        let got = template.transformed_entities(place(mirror, rotation)).unwrap();
        assert_eq!(
            got[0].yaw, want,
            "yaw {yaw} under {mirror:?}/{rotation:?}"
        );
        assert_eq!(got[0].pitch, 30.0, "pitch is never transformed");
    }
}

/// `placeEntities` transforms the stored doubles AND the `blockPos` anchor:
/// `pos` adds the origin after the mirror/rotation, `block_pos` goes through
/// the integer `transform` and then adds the origin.
#[test]
fn transformed_entities_transforms_pos_and_block_pos() {
    use crate::structure_transform::{Mirror, Rotation};
    let template = Template {
        size: (4, 1, 4),
        palettes: vec![Vec::new()],
        entities: vec![EntityInfo {
            pos: [0.25, 0.5, 0.75],
            block_pos: (3, 0, 1),
            nbt: Tag::Compound(BTreeMap::from([(
                NbtString::text("id"),
                Tag::String(NbtString::text("minecraft:cat")),
            )])),
        }],
    };
    let placement = Placement {
        origin: (64, 80, -32),
        pivot: (0, 0, 0),
        mirror: Mirror::FrontBack,
        rotation: Rotation::Clockwise90,
    };
    let got = template.transformed_entities(placement).unwrap();
    assert_eq!(got.len(), 1);
    let e = &got[0];
    // FrontBack flips x (1-x for the doubles, -x for the block anchor),
    // then CW90 maps (x,y,z) -> (-z, y, x) around the zero pivot.
    assert_eq!(e.pos, [0.25 + 64.0, 0.5 + 80.0, 0.75 - 32.0]);
    assert_eq!(e.block_pos, (63, 80, -35));
    assert_eq!(e.id, "minecraft:cat");
    assert_eq!(
        e.yaw, 90.0,
        "a missing Rotation list defaults the stored yaw to 0; CW90 still adds +90"
    );
}

/// Malformed entity records fail closed instead of reaching the spawn path:
/// a missing or non-string `id`, a non-list/non-float `Rotation`, a
/// non-finite `Rotation`, or a non-finite `pos` all refuse.
#[test]
fn transformed_entities_rejects_malformed_records() {
    use crate::structure_transform::{Mirror, Rotation};
    let placement = Placement {
        origin: (0, 0, 0),
        pivot: (0, 0, 0),
        mirror: Mirror::None,
        rotation: Rotation::None,
    };
    let good_nbt = || {
        Tag::Compound(BTreeMap::from([(
            NbtString::text("id"),
            Tag::String(NbtString::text("minecraft:pig")),
        )]))
    };
    let template_with = |info: EntityInfo| Template {
        size: (1, 1, 1),
        palettes: vec![Vec::new()],
        entities: vec![info],
    };
    let base = || EntityInfo {
        pos: [0.5, 0.0, 0.5],
        block_pos: (0, 0, 0),
        nbt: good_nbt(),
    };
    // Missing id.
    let mut e = base();
    e.nbt = Tag::Compound(BTreeMap::new());
    assert!(template_with(e).transformed_entities(placement).is_err());
    // Non-string id.
    let mut e = base();
    e.nbt = Tag::Compound(BTreeMap::from([(
        NbtString::text("id"),
        Tag::Int(7),
    )]));
    assert!(template_with(e).transformed_entities(placement).is_err());
    // Rotation that is not a list.
    let mut e = base();
    let Tag::Compound(ref mut values) = e.nbt else { unreachable!() };
    values.insert(NbtString::text("Rotation"), Tag::Int(0));
    assert!(template_with(e).transformed_entities(placement).is_err());
    // Rotation with non-float elements.
    let mut e = base();
    let Tag::Compound(ref mut values) = e.nbt else { unreachable!() };
    values.insert(
        NbtString::text("Rotation"),
        Tag::List(6, vec![Tag::Double(0u64)]),
    );
    assert!(template_with(e).transformed_entities(placement).is_err());
    // One float is legal (native defaults the missing pitch to 0).
    let mut e = base();
    let Tag::Compound(ref mut values) = e.nbt else { unreachable!() };
    values.insert(
        NbtString::text("Rotation"),
        Tag::List(5, vec![Tag::Float(45f32.to_bits())]),
    );
    let got = template_with(e).transformed_entities(placement).unwrap();
    assert_eq!(got[0].yaw, 45.0);
    assert_eq!(got[0].pitch, 0.0);
    // Non-finite stored pos.
    let mut e = base();
    e.pos = [f64::NAN, 0.0, 0.0];
    assert!(template_with(e).transformed_entities(placement).is_err());
}

/// Directional block-entity states transform with the same table the rest
/// of the template uses — a rotated chest/barrel and a rotated/mirrored
/// standing sign land with facing/rotation already rewritten — and their
/// NBT still stages. `loot` keeps `LootTableSeed`; a block entity the store
/// cannot carry (a jukebox record) still fails closed.
#[test]
fn place_blocks_transforms_directional_block_entities_and_stages_them() {
    // Touches process-global generator/registry state; serialized on the world guard.
    let _guard = crate::world_guard();
    use crate::generation_context::FC;
    use crate::generation_math::Xor;
    use crate::generation_payload::GenerationPayload;
    use crate::structure_transform::{Mirror, Rotation};
    let reg = crate::block_registry::breg().unwrap();
    let chest = reg.with_prop(
        reg.state_of("minecraft:chest", None),
        "facing",
        "north",
    );
    let sign = reg.with_prop(reg.state_of("minecraft:oak_sign", None), "rotation", "4");
    let mut nbt = BTreeMap::new();
    nbt.insert(
        NbtString::text("id"),
        Tag::String(NbtString::text("minecraft:chest")),
    );
    nbt.insert(
        NbtString::text("LootTable"),
        Tag::String(NbtString::text("minecraft:chests/simple_dungeon")),
    );
    nbt.insert(NbtString::text("LootTableSeed"), Tag::Long(99));
    let front = Tag::Compound(BTreeMap::from([
        (
            NbtString::text("messages"),
            Tag::List(8, (0..4).map(|_| Tag::String(NbtString::text("\"\""))).collect()),
        ),
    ]));
    let mut sign_nbt = BTreeMap::new();
    sign_nbt.insert(NbtString::text("front_text"), front);
    let template = Template {
        size: (2, 1, 1),
        palettes: vec![vec![
            BlockInfo { pos: (0, 0, 0), state: chest, nbt: Some(Tag::Compound(nbt)) },
            BlockInfo { pos: (1, 0, 0), state: sign, nbt: Some(Tag::Compound(sign_nbt)) },
        ]],
        entities: Vec::new(),
    };
    let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).unwrap();
    let mut ctx = FC::new(&mut g);
    ctx.test_no_terrain = true;
    ctx.test_default_air = true;
    ctx.test_base_cell((8, 71, 9), reg.state_of("minecraft:stone", None));
    let mut rng = Xor::seed_worldgen(17);
    template
        .place_blocks(
            &mut ctx,
            &mut rng,
            Placement {
                origin: (8, 72, 8), pivot: (0, 0, 0),
                mirror: Mirror::LeftRight, rotation: Rotation::Clockwise90,
            },
            &[],
            [0, 0, 0, 31, 255, 31],
        )
        .unwrap();
    // Mirror LeftRight first flips z: pos (1,0,0) stays, then CW90 maps
    // (x,y,z) -> (pivot.x + pivot.z - z, y, pivot.z - pivot.x + x); with
    // pivot (0,0,0): (x,y,z) -> (-z, y, x).
    assert_eq!(
        reg.get_prop(ctx.get(8, 72, 8), "facing").as_deref(),
        Some("west"),
        "chest[facing=north]: mirror flips north->south, CW90 turns it to west"
    );
    assert_eq!(
        reg.get_prop(ctx.get(8, 72, 9), "rotation").as_deref(),
        Some("8"),
        "the pinned state-transform table maps sign rotation 4 under LEFT_RIGHT+CW90 to 8"
    );
    assert_eq!(
        ctx.payloads[0].0,
        (8, 72, 8),
        "the chest payload is staged at the transformed position"
    );
    assert_eq!(
        ctx.payloads[0].1,
        GenerationPayload::LootContainer {
            kind: crate::generation_payload::ContainerKind::Chest,
            loot_table: "minecraft:chests/simple_dungeon".to_owned(),
            loot_seed: Some(99),
            record: None,
        },
        "LootTable + LootTableSeed survive the transform"
    );
    assert!(
        matches!(ctx.payloads[1].1, GenerationPayload::Sign(_)),
        "the sign's front_text stages under the transformed state"
    );

    // The jukebox is directional-free but its NBT has no store: fail closed.
    let jukebox = Template {
        size: (1, 1, 1),
        palettes: vec![vec![BlockInfo {
            pos: (0, 0, 0),
            state: reg.state_of("minecraft:jukebox", None),
            nbt: Some(Tag::Compound(BTreeMap::from([(
                NbtString::text("RecordItem"),
                Tag::Compound(BTreeMap::new()),
            )]))),
        }]],
        entities: Vec::new(),
    };
    let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).unwrap();
    let mut ctx = FC::new(&mut g);
    ctx.test_no_terrain = true;
    ctx.test_default_air = true;
    ctx.test_base_cell((8, 71, 9), reg.state_of("minecraft:stone", None));
    let mut rng = Xor::seed_worldgen(17);
    assert!(
        jukebox
            .place_blocks(
                &mut ctx,
                &mut rng,
                Placement {
                    origin: (8, 72, 8), pivot: (0, 0, 0),
                    mirror: Mirror::None, rotation: Rotation::None,
                },
                &[],
                [0, 0, 0, 31, 255, 31],
            )
            .is_err(),
        "a jukebox record has no store and must refuse, not drop"
    );
}

/// `fluid_name` distinguishes source and flowing states: a written source
/// water cell reserves `(pos, 0)` and a written source lava cell `(pos, 2)`,
/// while an outside flowing-water neighbour reserves nothing.
#[test]
fn place_blocks_reserves_source_fluids_and_ignores_flowing_neighbours() {
    // Touches process-global generator/registry state; serialized on the world guard.
    let _guard = crate::world_guard();
    use crate::generation_context::FC;
    use crate::generation_math::Xor;
    use crate::structure_transform::{Mirror, Rotation};
    let reg = crate::block_registry::breg().unwrap();
    let water = reg.state_of("minecraft:water", None);
    let lava = reg.state_of("minecraft:lava", None);
    let flowing = reg.with_prop(water, "level", "5");
    let template = Template {
        size: (2, 1, 1),
        palettes: vec![vec![
            BlockInfo { pos: (0, 0, 0), state: water, nbt: None },
            BlockInfo { pos: (1, 0, 0), state: lava, nbt: None },
        ]],
        entities: Vec::new(),
    };
    let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).unwrap();
    let mut ctx = FC::new(&mut g);
    ctx.test_no_terrain = true;
    ctx.test_default_air = true;
    ctx.test_base_cell((8, 73, 8), flowing);
    let mut rng = Xor::seed_worldgen(19);
    template
        .place_blocks(
            &mut ctx,
            &mut rng,
            Placement {
                origin: (8, 72, 8), pivot: (0, 0, 0),
                mirror: Mirror::None, rotation: Rotation::None,
            },
            &[],
            [0, 0, 0, 31, 255, 31],
        )
        .unwrap();
    let ticks = ctx.g.generated_fluid_ticks();
    assert!(
        ticks.contains(&((8, 72, 8), 0)) && ticks.contains(&((9, 72, 8), 2)),
        "source water and source lava reserve their own ticks: {ticks:?}"
    );
    assert!(
        !ticks.iter().any(|&(p, _)| p == (8, 73, 8)),
        "an outside flowing-water neighbour reserves nothing"
    );
}

// ---------- the template block entities whose record no payload field models ----------

fn tag_of(entries: Vec<(&str, Tag)>) -> Tag {
    Tag::Compound(
        entries
            .into_iter()
            .map(|(key, value)| (NbtString::text(key), value))
            .collect(),
    )
}

fn text_tag(value: &str) -> Tag {
    Tag::String(NbtString::text(value))
}

fn decode(bytes: &[u8]) -> Tag {
    crate::nbt::read_named(bytes)
        .expect("the staged record is a nameless compound")
        .1
}

/// A pillager outpost's ominous banner saves `patterns` and `components` — the exact
/// two keys its template stores (`pillager_outpost/watchtower.nbt`), because
/// `BannerBlockEntity.saveAdditional` (`dpw.b`) writes `patterns` back and the
/// `components` half round-trips through `BlockEntity`'s own component codec
/// (`dqh.d`). The pinnned 646-chunk M2 comparison had all 8 outpost banners save as
/// bare `{id, x, y, z}` because the family was classed as passthrough, so its tag
/// never left the template.
#[test]
fn an_outpost_banner_stages_its_patterns_and_components() {
    use crate::generation_payload::GenerationPayload;
    let reg = crate::block_registry::breg().unwrap();
    let state = reg.state_of("minecraft:black_wall_banner", None);
    let tag = tag_of(vec![
        ("id", text_tag("minecraft:banner")),
        (
            "patterns",
            Tag::List(
                10,
                vec![
                    tag_of(vec![
                        ("pattern", text_tag("minecraft:rhombus")),
                        ("color", text_tag("cyan")),
                    ]),
                    tag_of(vec![
                        ("pattern", text_tag("minecraft:border")),
                        ("color", text_tag("black")),
                    ]),
                ],
            ),
        ),
        (
            "components",
            tag_of(vec![
                ("minecraft:hide_additional_tooltip", tag_of(Vec::new())),
                (
                    "minecraft:item_name",
                    text_tag("{\"color\":\"gold\",\"translate\":\"block.minecraft.ominous_banner\"}"),
                ),
            ]),
        ),
    ]);
    assert!(
        !Template::is_passthrough_block_entity(state, &tag, reg),
        "a banner's patterns have a payload route, so placement must stage them"
    );
    assert_eq!(
        Template::staged_payload(&tag, state, reg),
        Ok(GenerationPayload::BlockEntityNbt(
            crate::nbt::write_named(&NbtString::text(""), &tag).unwrap()
        )),
        "the banner record is the template's compound, verbatim"
    );
}

/// A woodland mansion banner's template ships `{patterns: [], id}` (`1x2_a1`/`1x2_d3`),
/// and `BannerBlockEntity.saveAdditional` (`dpw.b`) skips the key while the layer list
/// equals `BannerPatternLayers.EMPTY`, so the staged record is `{id}` alone. The pinned
/// 646-chunk M2 comparison had that empty list saved at all 24 mansion
/// `brown_wall_banner`s while native wrote only `id`. A layered banner — `1x2_d1`'s
/// `white`/`flower`, the outpost's ominous banner — still rides through verbatim.
#[test]
fn a_patternless_banner_stages_only_its_id() {
    use crate::generation_payload::GenerationPayload;
    let reg = crate::block_registry::breg().unwrap();
    let state = reg.state_of("minecraft:brown_wall_banner", None);
    let patternless = tag_of(vec![
        ("id", text_tag("minecraft:banner")),
        // The mansion's pinned bytes: a `TAG_List` of `TAG_End`, length 0
        // (`09 00 00 00 00 00 00 00`).
        ("patterns", Tag::List(0, Vec::new())),
    ]);
    let Ok(GenerationPayload::BlockEntityNbt(bytes)) =
        Template::staged_payload(&patternless, state, reg)
    else {
        panic!("a banner's record is its block-entity NBT");
    };
    assert_eq!(
        decode(&bytes),
        tag_of(vec![("id", text_tag("minecraft:banner"))]),
        "an empty pattern list is not part of the record vanilla saves"
    );
    let layered = tag_of(vec![
        ("id", text_tag("minecraft:banner")),
        (
            "patterns",
            Tag::List(
                10,
                vec![tag_of(vec![
                    ("pattern", text_tag("minecraft:rhombus")),
                    ("color", text_tag("cyan")),
                ])],
            ),
        ),
    ]);
    let Ok(GenerationPayload::BlockEntityNbt(bytes)) =
        Template::staged_payload(&layered, state, reg)
    else {
        panic!("a banner's record is its block-entity NBT");
    };
    assert_eq!(
        decode(&bytes),
        layered,
        "a non-empty pattern list rides through verbatim"
    );
}

/// `BrewingStandBlockEntity.saveAdditional` (`dqk.b`) writes `BrewTime` (`short`),
/// `Items` and `Fuel` (`byte`), which is exactly the igloo basement's
/// `{BrewTime: 0, Fuel: 0, Items: [splash_potion of weakness]}`. The potion's
/// `components` survive because the record is carried whole, and the M2 comparison
/// had this brewing stand save with an empty `Items` list.
#[test]
fn a_brewing_stand_stages_its_whole_record() {
    use crate::generation_payload::GenerationPayload;
    let reg = crate::block_registry::breg().unwrap();
    let state = reg.state_of("minecraft:brewing_stand", None);
    let potion = tag_of(vec![
        ("Slot", Tag::Byte(1)),
        ("id", text_tag("minecraft:splash_potion")),
        ("count", Tag::Int(1)),
        (
            "components",
            tag_of(vec![(
                "minecraft:potion_contents",
                tag_of(vec![("potion", text_tag("minecraft:weakness"))]),
            )]),
        ),
    ]);
    let tag = tag_of(vec![
        ("id", text_tag("minecraft:brewing_stand")),
        ("BrewTime", Tag::Short(0)),
        ("Fuel", Tag::Byte(0)),
        ("Items", Tag::List(10, vec![potion.clone()])),
    ]);
    assert!(!Template::is_passthrough_block_entity(state, &tag, reg));
    let payload = Template::staged_payload(&tag, state, reg).expect("a brewing stand stages");
    let GenerationPayload::BlockEntityNbt(bytes) = payload else {
        panic!("a brewing stand's record is its own compound");
    };
    let decoded = decode(&bytes);
    assert_eq!(
        decoded.get("Items").and_then(Tag::list),
        Some([potion].as_slice()),
        "the splash potion survives with its potion_contents component"
    );
    assert_eq!(decoded.get("BrewTime"), Some(&Tag::Short(0)));
    assert_eq!(decoded.get("Fuel"), Some(&Tag::Byte(0)));
}

/// `ComparatorBlockEntity.saveAdditional` (`dqs.b`) writes `OutputSignal`; the ancient
/// city's `city_center_2` ships it as `7` and the M2 comparison had it save as `0`.
#[test]
fn a_comparator_stages_its_output_signal() {
    use crate::generation_payload::GenerationPayload;
    let reg = crate::block_registry::breg().unwrap();
    let state = reg.state_of("minecraft:comparator", None);
    let tag = tag_of(vec![
        ("id", text_tag("minecraft:comparator")),
        ("OutputSignal", Tag::Int(7)),
    ]);
    assert!(!Template::is_passthrough_block_entity(state, &tag, reg));
    let payload = Template::staged_payload(&tag, state, reg).expect("a comparator stages");
    let GenerationPayload::BlockEntityNbt(bytes) = payload else {
        panic!("a comparator's record is its own compound");
    };
    assert_eq!(decode(&bytes).get("OutputSignal"), Some(&Tag::Int(7)));
}

/// `AbstractFurnaceBlockEntity.saveAdditional` (`dpv.b`) writes `BurnTime`,
/// `CookTime` and `CookTimeTotal` as `short`s before `Items` and `RecipesUsed`, so a
/// template furnace's clock is part of its saved record even though the payload only
/// decodes slots for the furnace store. The ancient city's `city_center_2` furnace
/// saves `CookTimeTotal: 200` and `RecipesUsed: {minecraft:deepslate: 24}`.
#[test]
fn a_furnace_payload_carries_its_cook_clock() {
    use crate::generation_payload::{ContainerKind, GenerationPayload};
    let reg = crate::block_registry::breg().unwrap();
    let state = reg.state_of("minecraft:furnace", None);
    let tag = tag_of(vec![
        ("id", text_tag("minecraft:furnace")),
        ("BurnTime", Tag::Short(0)),
        ("CookTime", Tag::Short(0)),
        ("CookTimeTotal", Tag::Short(200)),
        (
            "RecipesUsed",
            tag_of(vec![("minecraft:deepslate", Tag::Int(24))]),
        ),
        (
            "Items",
            Tag::List(
                10,
                vec![container_entry(2, "minecraft:deepslate", 24)],
            ),
        ),
    ]);
    let payload = Template::staged_payload(&tag, state, reg).expect("a furnace stages");
    let GenerationPayload::Container { kind, slots, record } = payload else {
        panic!("a furnace is a container payload");
    };
    assert_eq!(kind, ContainerKind::Furnace);
    assert_eq!(
        slots,
        vec![(2, megu_proto::item_id_by_name("minecraft:deepslate").map(i64::from).unwrap(), 24)],
        "the furnace store still reads its slots"
    );
    let residual = decode(&record.expect("the furnace's clock is the residual"));
    assert_eq!(
        residual,
        tag_of(vec![
            ("BurnTime", Tag::Short(0)),
            ("CookTime", Tag::Short(0)),
            ("CookTimeTotal", Tag::Short(200)),
            (
                "RecipesUsed",
                tag_of(vec![("minecraft:deepslate", Tag::Int(24))]),
            ),
        ]),
        "the saved record's non-item keys, in the tag types vanilla writes"
    );
}

/// A decorated pot's `sherds` are not a container slot: `dqx.b` writes
/// `Sherds.save` (`drm.a`) and then the loot table, and only writes `item` when it
/// holds no table. The trial chamber pots that carry a table (2 in the comparison)
/// lost their sherd list to the container payload; the one that carries `item` plus
/// sherds and no table lost both.
#[test]
fn a_decorated_pot_keeps_its_sherds_and_its_item() {
    use crate::generation_payload::{ContainerKind, GenerationPayload};
    let reg = crate::block_registry::breg().unwrap();
    let state = reg.state_of("minecraft:decorated_pot", None);
    let sherds = Tag::List(
        8,
        ["minecraft:brick", "minecraft:brick", "minecraft:brick", "minecraft:flow_pottery_sherd"]
            .into_iter()
            .map(text_tag)
            .collect(),
    );
    let table_pot = tag_of(vec![
        ("id", text_tag("minecraft:decorated_pot")),
        (
            "LootTable",
            text_tag("minecraft:pots/trial_chambers/corridor"),
        ),
        ("sherds", sherds.clone()),
    ]);
    let GenerationPayload::LootContainer {
        kind,
        loot_table,
        loot_seed,
        record,
    } = Template::staged_payload(&table_pot, state, reg).expect("a pot stages")
    else {
        panic!("a loot pot is a loot container");
    };
    assert_eq!(kind, ContainerKind::BlockContainer(1));
    assert_eq!(loot_table, "minecraft:pots/trial_chambers/corridor");
    assert_eq!(loot_seed, None, "the template ships no seed; the piece draws one");
    assert_eq!(
        decode(&record.expect("the pot's sherds are the residual")),
        tag_of(vec![("sherds", sherds.clone())]),
        "the sherd pattern list rides with the table"
    );

    // No table: the pot's single `item` and its sherds are the whole record, and the
    // `Items`-shaped container payload has no field for either.
    let item_pot = tag_of(vec![
        ("id", text_tag("minecraft:decorated_pot")),
        ("sherds", sherds),
        (
            "item",
            tag_of(vec![
                ("id", text_tag("minecraft:string")),
                ("count", Tag::Int(3)),
            ]),
        ),
    ]);
    assert_eq!(
        Template::staged_payload(&item_pot, state, reg),
        Ok(GenerationPayload::BlockEntityNbt(
            crate::nbt::write_named(&NbtString::text(""), &item_pot).unwrap()
        )),
        "a pot with no table saves its own compound"
    );
}

/// `VaultConfig.CODEC` (`dsm.a`) encodes `loot_table`, `activation_range` and
/// `deactivation_range` with `lenientOptionalFieldOf(name, DEFAULT.field)`, and DFU's
/// `Codec.optionalFieldOf` maps a value equal to that default through
/// `lambda$optionalFieldOf$12` to `Optional.empty()`, which the record builder
/// absorbs: the key is omitted. `key_item` is a plain `fieldOf` and is always
/// written. The comparison caught this port writing the default
/// `minecraft:chests/trial_chambers/reward` table on a shipwreck vault that native
/// saves as `config: {key_item: …}` only.
#[test]
fn a_vault_config_omits_the_codec_default_fields() {
    use crate::generation_payload::GenerationPayload;
    /// `VaultConfig.DEFAULT`'s key stack: `ItemStack.OPTIONAL_CODEC` writes
    /// `count` and `id`, and `fieldOf` always writes it.
    fn key_item(key: &str) -> Tag {
        tag_of(vec![("count", Tag::Int(1)), ("id", text_tag(key))])
    }
    fn config_of(key: &str, table: Option<&str>, range: Option<f64>) -> Tag {
        let mut entries = vec![("key_item", key_item(key))];
        if let Some(table) = table {
            entries.push(("loot_table", text_tag(table)));
        }
        if let Some(range) = range {
            entries.push(("activation_range", Tag::Double(range.to_bits())));
        }
        tag_of(entries)
    }
    fn authored(config: Tag) -> Tag {
        tag_of(vec![
            ("id", text_tag("minecraft:vault")),
            ("config", config),
        ])
    }
    let reg = crate::block_registry::breg().unwrap();
    let state = reg.state_of("minecraft:vault", None);
    let stored_config = |tag: &Tag| {
        let payload = Template::staged_payload(tag, state, reg).expect("a vault stages");
        let GenerationPayload::BlockEntityNbt(bytes) = payload else {
            panic!("a vault's record is its own compound");
        };
        let decoded = decode(&bytes);
        assert!(
            decoded.get("shared_data").is_some(),
            "shared_data is always written"
        );
        assert!(
            decoded.get("server_data").is_some(),
            "server_data is always written"
        );
        decoded.get("config").cloned().expect("config is always written")
    };

    let default = stored_config(&authored(config_of(
        "minecraft:trial_key",
        Some("minecraft:chests/trial_chambers/reward"),
        Some(4.0),
    )));
    assert_eq!(
        default.get("loot_table"),
        None,
        "the default table is omitted, so a trial_key vault saves as the pinned server does"
    );
    assert_eq!(
        default.get("activation_range"),
        None,
        "the default activation range is omitted"
    );
    assert!(
        default.get("key_item").is_some(),
        "key_item is a plain field and is always written"
    );

    let ominous = stored_config(&authored(config_of(
        "minecraft:ominous_trial_key",
        Some("minecraft:chests/trial_chambers/reward_ominous"),
        Some(5.5),
    )));
    assert_eq!(
        ominous.get("loot_table"),
        Some(&text_tag("minecraft:chests/trial_chambers/reward_ominous")),
        "a non-default table is written"
    );
    assert_eq!(
        ominous.get("activation_range"),
        Some(&Tag::Double(5.5f64.to_bits())),
        "a non-default range is written"
    );
}
