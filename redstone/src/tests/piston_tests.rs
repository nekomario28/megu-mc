// SPDX-License-Identifier: LGPL-3.0-or-later

#[test]
fn piston_registry_name_classification_matches_vanilla_1211() {
    // P0-1: `PistonBaseBlock.isPushable` over registry names — the jar's
    // `PushReaction`, `hasBlockEntity`, `destroySpeed == -1` and the
    // slime/honey glue, exactly as 1.21.1 assigns them. The reaction column is
    // `assets/block_behaviour_facts_1211.json`'s, so the test reads the production
    // data path instead of a table beside it.
    if !crate::block_behaviour_facts_test_ready() {
        return;
    }
    let pushable = |name: &str| {
        rs_piston_is_pushable(&rs_push_block_of_name(name, false, 1.5, false), true, true)
    };
    for name in [
        "stone",
        "dirt",
        "oak_planks",
        "white_wool",
        "sand",
        "gravel",
        "glass",
        "ice",
        "oak_log",
        "stone_bricks",
        "terracotta",
        "netherrack",
        "redstone_block",
        "oak_leaves",
        "snow_block",
        "slime_block",
        "honey_block",
        // Buttons are `PushReaction.DESTROY` in the jar — `Blocks`' shared button
        // factory (`dga.a(dtr)`) sets `.a(epj.b)` — so they resolve only while the
        // forward walk allows destruction, which this call allows.
        "stone_button",
        "oak_button",
    ] {
        assert!(pushable(name), "{name} must be pushable");
    }
    // `PushReaction.BLOCK` and explicit immovable blocks stop the line even
    // at positive hardness; `destroySpeed == -1` blocks (`bedrock`,
    // `end_portal_frame`, etc.) stop the line via `hardness < 0.0`.
    for name in [
        "obsidian",
        "crying_obsidian",
        "respawn_anchor",
        "reinforced_deepslate",
        "anvil",
        "chipped_anvil",
        "damaged_anvil",
        "grindstone",
        "lodestone",
        "piston_head",
        "moving_piston",
        "end_gateway",
        "end_portal",
        "nether_portal",
        "barrier",
        "command_block",
        "chain_command_block",
        "repeating_command_block",
        "structure_block",
        "jigsaw",
    ] {
        assert!(!pushable(name), "{name} must be immovable");
    }
    for name in ["bedrock", "end_portal_frame"] {
        assert!(
            !rs_piston_is_pushable(&rs_push_block_of_name(name, false, -1.0, false), true, true),
            "{name} (destroySpeed == -1) must be immovable",
        );
    }
    // `hasBlockEntity` blocks never move even with `PushReaction.NORMAL`.
    for name in [
        "chest",
        "trapped_chest",
        "ender_chest",
        "barrel",
        "furnace",
        "blast_furnace",
        "smoker",
        "hopper",
        "dispenser",
        "dropper",
        "brewing_stand",
        "jukebox",
        "lectern",
        "beehive",
        "bee_nest",
        "chiseled_bookshelf",
        "crafter",
        "enchanting_table",
        "beacon",
        "spawner",
        "trial_spawner",
        "vault",
        "campfire",
        "soul_campfire",
        "sculk_sensor",
        "calibrated_sculk_sensor",
        "daylight_detector",
        "oak_sign",
        "red_banner",
    ] {
        assert!(!pushable(name), "{name} must be immovable (block entity)");
    }
    // `PushReaction.DESTROY` cells break instead of moving: they resolve
    // only while the forward walk allows destruction.
    for name in [
        "torch",
        "lever",
        "oak_door",
        "redstone_torch",
        "redstone_wire",
        "repeater",
        "comparator",
        "oak_pressure_plate",
        "tripwire_hook",
        "snow",
        "water",
        "lava",
        "cobweb",
        "oak_sapling",
        "wheat",
        "decorated_pot",
        "red_bed",
        "red_shulker_box",
        "bell",
        "lantern",
    ] {
        let block = rs_push_block_of_name(name, false, 0.5, false);
        assert_eq!(block.reaction, RsPushReaction::Destroy, "{name}");
        assert!(rs_piston_is_pushable(&block, true, true), "{name} breaks");
        assert!(!rs_piston_is_pushable(&block, false, true), "{name} held");
    }
    // The reaction column is the jar's, not a list beside it: a block the retired
    // tables forgot still answers DESTROY (leaves come from `dga.a(dnm)`, potted
    // plants from `dga.a(dfy)`), and the piston bodies the table omitted because
    // `isPushable` short-circuits them still report the `BLOCK` vanilla assigns.
    for name in ["acacia_leaves", "birch_leaves", "flower_pot", "potted_poppy",
                 "white_bed", "white_candle", "red_shulker_box"] {
        let block = rs_push_block_of_name(name, false, 0.5, false);
        assert_eq!(block.reaction, RsPushReaction::Destroy, "{name}");
    }
    for name in ["piston", "sticky_piston"] {
        assert_eq!(
            rs_push_block_of_name(name, false, 1.5, false).reaction,
            RsPushReaction::Block,
            "{name} is `PushReaction.BLOCK` in the jar; `isPushable` checks the                  piston-body `is()` pair before the reaction switch"
        );
    }
    // The sixteen glazed terracottas only move along their facing axis.
    let glazed = rs_push_block_of_name("red_glazed_terracotta", false, 1.4, false);
    assert_eq!(glazed.reaction, RsPushReaction::PushOnly);
    assert!(rs_piston_is_pushable(&glazed, false, true));
    assert!(!rs_piston_is_pushable(&glazed, false, false));
    // Slime/honey glue families.
    assert_eq!(
        rs_push_block_of_name("slime_block", false, 0.0, false).sticky,
        RsSticky::Slime
    );
    assert_eq!(
        rs_push_block_of_name("honey_block", false, 0.0, false).sticky,
        RsSticky::Honey
    );
    assert_eq!(
        rs_push_block_of_name("stone", false, 1.5, false).sticky,
        RsSticky::None
    );
    // Piston bodies: retracted bases push, extended ones never move.
    let extended = rs_push_block_of_name("piston", false, 1.5, true);
    assert!(extended.piston_base && extended.extended);
    assert!(!rs_piston_is_pushable(&extended, true, true));
    let retracted = rs_push_block_of_name("sticky_piston", false, 1.5, false);
    assert!(retracted.piston_base && !retracted.extended);
    assert!(rs_piston_is_pushable(&retracted, true, true));
    // `destroySpeed == -1` is unbreakable regardless of name tables.
    let bedrock = rs_push_block_of_name("bedrock", false, -1.0, false);
    assert!(bedrock.unbreakable);
    assert!(!rs_piston_is_pushable(&bedrock, true, true));
}

/// `PistonBaseBlock.isPushable`'s `state.hasBlockEntity()` reads the same
/// pinned `BlockEntityType.validBlocks`/`EntityBlock` facts the chunk
/// packet emits — a state-level check so `moving_piston` (in `validBlocks`
/// but never an `EntityBlock`) does not leak the name-level answer.
#[test]
#[cfg(megu_vanilla_data)]
fn block_entity_flag_agrees_with_pinned_facts_per_state() {
    if !crate::block_registry::block_facts_test_support::block_entity_facts_test_ready() {
        return;
    }
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    let facts = crate::block_registry::block_entity_facts()
        .expect("block_entity_facts pack file");
    for name in [
        "chest",
        "trapped_chest",
        "ender_chest",
        "furnace",
        "blast_furnace",
        "smoker",
        "barrel",
        "hopper",
        "dispenser",
        "dropper",
        "brewing_stand",
        "enchanting_table",
        "beacon",
        "jukebox",
        "lectern",
        "bell",
        "campfire",
        "soul_campfire",
        "beehive",
        "bee_nest",
        "sculk_sensor",
        "calibrated_sculk_sensor",
        "sculk_catalyst",
        "sculk_shrieker",
        "decorated_pot",
        "chiseled_bookshelf",
        "crafter",
        "trial_spawner",
        "vault",
        "conduit",
        "red_bed",
        "red_shulker_box",
        "oak_sign",
        "oak_wall_sign",
        "oak_hanging_sign",
        "suspicious_sand",
        "suspicious_gravel",
    ] {
        let state = registered(reg, name, &[]);
        let block = rs_push_block_of_state(reg, state);
        assert!(
            block.block_entity,
            "{name}: pinned facts say this state has a block entity"
        );
        assert!(
            facts.state_entry(state).is_some(),
            "{name}: facts table must carry the same state"
        );
    }
    // `PushReaction.NORMAL` + `hasBlockEntity` is immovable; `DESTROY`
    // cells (bell, decorated_pot, ...) break instead, so only the normal
    // containers/signs/beds pin the unpushable outcome here.
    for name in [
        "chest",
        "furnace",
        "barrel",
        "hopper",
        "enchanting_table",
        "beacon",
        "jukebox",
        "lectern",
        "beehive",
        "sculk_sensor",
        "oak_sign",
        "chiseled_bookshelf",
        "crafter",
    ] {
        let state = registered(reg, name, &[]);
        let block = rs_push_block_of_state(reg, state);
        assert!(block.block_entity, "{name}");
        assert_eq!(
            block.reaction,
            RsPushReaction::Normal,
            "{name}: expected NORMAL push reaction"
        );
        assert!(!rs_piston_is_pushable(&block, true, true), "{name}");
    }
    for name in ["stone", "dirt", "oak_planks", "air", "moving_piston"] {
        let state = registered(reg, name, &[]);
        let block = rs_push_block_of_state(reg, state);
        assert!(
            !block.block_entity,
            "{name}: pinned facts say this state has no block entity"
        );
        assert!(
            facts.state_entry(state).is_none(),
            "{name}: facts table must agree"
        );
    }
}

#[test]
#[cfg(megu_vanilla_data)]
fn memory_piston_pushes_registry_blocks_and_stops_at_immovables() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    for (name, extends) in [
        ("stone", true),
        ("dirt", true),
        ("oak_planks", true),
        ("white_wool", true),
        ("sand", true),
        ("glass", true),
        ("obsidian", false),
        ("bedrock", false),
        ("chest", false),
        ("furnace", false),
        ("anvil", false),
    ] {
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        let piston = RsPos(0, 0, 0);
        let head = piston.relative(RsDir::East);
        let dst = head.relative(RsDir::East);
        let power = piston.relative(RsDir::South);
        let piston_off = registered(
            reg,
            "piston",
            &[("facing", "east"), ("extended", "false")],
        );
        let piston_on = registered(
            reg,
            "piston",
            &[("facing", "east"), ("extended", "true")],
        );
        let head_state = registered(
            reg,
            "piston_head",
            &[("facing", "east"), ("short", "false"), ("type", "normal")],
        );
        let moving_state =
            moving_piston_state(reg, RsDir::East, false).expect("moving_piston state");
        let payload = registered(reg, name, &[]);
        let air = registered(reg, "air", &[]);
        world.states.insert(piston, piston_off);
        world.states.insert(head, payload);
        world.apply_redstone_change(power, registered(reg, "redstone_block", &[]), None);
        world.drain_updates(&mut torches);
        world.advance(1, &mut torches);
        if extends {
            assert_eq!(
                world.state_at(piston),
                piston_on,
                "{name}: piston must extend"
            );
            // Vanilla `moveBlocks` writes `moving_piston` + a
            // `PistonMovingBlockEntity` at every pushed cell and the head
            // — the states land two game ticks later when the entity's
            // progress reaches 1.0.
            assert_eq!(
                world.state_at(head),
                moving_state,
                "{name}: head cell must hold moving_piston mid-flight"
            );
            assert_eq!(
                world.state_at(dst),
                moving_state,
                "{name}: destination must hold moving_piston mid-flight"
            );
            let head_be = world.moving_pistons.get(&head).copied().unwrap_or_else(|| {
                panic!("{name}: head cell must carry the source block entity")
            });
            assert!(head_be.source && head_be.extending);
            assert_eq!(head_be.moved_state, head_state);
            let dst_be = world
                .moving_pistons
                .get(&dst)
                .copied()
                .unwrap_or_else(|| panic!("{name}: moved cell must carry a block entity"));
            assert!(!dst_be.source && dst_be.extending);
            assert_eq!(dst_be.moved_state, payload);
            assert_eq!(
                world.piston_events.as_slice(),
                &[(piston, 0, RsDir::East as u8)],
                "{name}: the consumed block event must reach the wire hook"
            );
            // `dsy` lands a cell created at t when the tick sees
            // progress already at 1.0 — three ticks after creation.
            world.advance(4, &mut torches);
            assert_eq!(
                world.state_at(head),
                head_state,
                "{name}: head lands as piston_head"
            );
            assert_eq!(
                world.state_at(dst),
                payload,
                "{name}: payload lands one cell over"
            );
            assert!(
                world.moving_pistons.is_empty(),
                "{name}: flight entities are consumed on landing"
            );
            // Non-sticky retraction leaves the block where it landed:
            // the base turns into `moving_piston` for the flight and
            // the head cell is destroyed without drops.
            world.apply_redstone_change(power, air, None);
            world.drain_updates(&mut torches);
            world.advance(5, &mut torches);
            assert_eq!(
                world.state_at(piston),
                moving_state,
                "{name}: retracting base is a moving_piston in flight"
            );
            assert_eq!(world.state_at(head), air, "{name}: head cell clears");
            assert_eq!(world.state_at(dst), payload, "{name}: block stays");
            assert_eq!(
                world.piston_events.last(),
                Some(&(piston, 1, RsDir::East as u8)),
                "{name}: retraction fires block event 1"
            );
            world.advance(8, &mut torches);
            assert_eq!(
                world.state_at(piston),
                piston_off,
                "{name}: the base's entity lands the retracted base"
            );
        } else {
            assert_eq!(
                world.state_at(piston),
                piston_off,
                "{name}: piston must stay retracted"
            );
            assert_eq!(world.state_at(head), payload, "{name}: payload stays");
            assert_eq!(world.state_at(dst), air, "{name}: nothing may move");
        }
    }
}

#[test]
#[cfg(megu_vanilla_data)]
fn memory_piston_respects_the_twelve_block_push_cap() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    for count in [12_i32, 13] {
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        let piston = RsPos(0, 0, 0);
        let power = piston.relative(RsDir::South);
        let stone = registered(reg, "stone", &[]);
        world.states.insert(
            piston,
            registered(
                reg,
                "piston",
                &[("facing", "east"), ("extended", "false")],
            ),
        );
        for x in 1..=count {
            world.states.insert(RsPos(x, 0, 0), stone);
        }
        world.apply_redstone_change(power, registered(reg, "redstone_block", &[]), None);
        world.drain_updates(&mut torches);
        world.advance(1, &mut torches);
        let extended = reg
            .get_prop(world.state_at(piston), "extended")
            .as_deref()
            == Some("true");
        assert_eq!(extended, count == 12, "{count} blocks: vanilla cap is 12");
        if count == 12 {
            // The twelve pushed cells are `moving_piston` flights until
            // their entities land — cell 13 only reads `stone` after.
            world.advance(4, &mut torches);
            assert_eq!(world.state_at(RsPos(13, 0, 0)), stone);
        } else {
            assert_eq!(world.state_at(RsPos(1, 0, 0)), stone);
            assert_eq!(world.state_at(RsPos(13, 0, 0)), stone);
        }
    }
}

#[test]
#[cfg(megu_vanilla_data)]
fn memory_sticky_piston_pulls_back_and_slime_ignores_honey() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    // Sticky pull: power, let the flight finish (`dsy` lands on the third
    // tick after creation), unpower — the pushed stone comes back onto
    // the head cell.
    let mut world = MemoryWorld::new(reg);
    let mut torches = BTreeMap::new();
    let piston = RsPos(0, 0, 0);
    let head = piston.relative(RsDir::East);
    let dst = head.relative(RsDir::East);
    let power = piston.relative(RsDir::South);
    let stone = registered(reg, "stone", &[]);
    let air = registered(reg, "air", &[]);
    world.states.insert(
        piston,
        registered(
            reg,
            "sticky_piston",
            &[("facing", "east"), ("extended", "false")],
        ),
    );
    world.states.insert(head, stone);
    world.apply_redstone_change(power, registered(reg, "redstone_block", &[]), None);
    world.drain_updates(&mut torches);
    world.advance(3, &mut torches);
    assert_eq!(world.state_at(dst), stone, "push must land the stone");
    world.apply_redstone_change(power, air, None);
    world.drain_updates(&mut torches);
    world.advance(6, &mut torches);
    assert_eq!(world.state_at(head), stone, "sticky piston must pull back");
    assert_eq!(world.state_at(dst), air);

    // Slime does not stick to honey: a honey block beside the moving
    // slime stays put while the slime itself travels.
    let mut world = MemoryWorld::new(reg);
    let mut torches = BTreeMap::new();
    let piston = RsPos(0, 0, 0);
    let head = piston.relative(RsDir::East);
    let dst = head.relative(RsDir::East);
    let beside_dst = dst.relative(RsDir::North);
    let power = piston.relative(RsDir::South);
    let slime = registered(reg, "slime_block", &[]);
    let honey = registered(reg, "honey_block", &[]);
    world.states.insert(
        piston,
        registered(
            reg,
            "sticky_piston",
            &[("facing", "east"), ("extended", "false")],
        ),
    );
    world.states.insert(head, slime);
    world.states.insert(beside_dst, honey);
    world.apply_redstone_change(power, registered(reg, "redstone_block", &[]), None);
    world.drain_updates(&mut torches);
    world.advance(3, &mut torches);
    assert_eq!(world.state_at(dst), slime, "slime must move");
    assert_eq!(
        world.state_at(beside_dst),
        honey,
        "slime must not drag honey"
    );
}

#[test]
#[cfg(megu_vanilla_data)]
fn memory_piston_power_ignores_facing_cell_and_reads_quasi_connectivity() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    // A power source directly in front of the piston does not power it —
    // vanilla excludes the facing cell from `getNeighborSignal`.
    let mut world = MemoryWorld::new(reg);
    let mut torches = BTreeMap::new();
    let piston = RsPos(0, 0, 0);
    let head = piston.relative(RsDir::East);
    world.states.insert(
        piston,
        registered(
            reg,
            "piston",
            &[("facing", "east"), ("extended", "false")],
        ),
    );
    world.apply_redstone_change(head, registered(reg, "redstone_block", &[]), None);
    world.drain_updates(&mut torches);
    world.advance(1, &mut torches);
    assert_eq!(
        reg.get_prop(world.state_at(piston), "extended").as_deref(),
        Some("false"),
        "power from the facing cell must not extend the piston"
    );

    // Quasi-connectivity: a source diagonally above (`piston.above().west`)
    // powers the piston via QC without touching it directly; like vanilla
    // BUD pistons, it extends once a neighbor update reaches the piston.
    let mut world = MemoryWorld::new(reg);
    let mut torches = BTreeMap::new();
    let piston = RsPos(0, 0, 0);
    let head = piston.relative(RsDir::East);
    let qc = piston.above().relative(RsDir::West);
    world.states.insert(
        piston,
        registered(
            reg,
            "piston",
            &[("facing", "east"), ("extended", "false")],
        ),
    );
    world.states.insert(head, registered(reg, "stone", &[]));
    world.apply_redstone_change(qc, registered(reg, "redstone_block", &[]), None);
    world.drain_updates(&mut torches);
    // Deliver a non-powering block update adjacent to the piston so it
    // polls `is_piston_powered` and picks up the quasi-connected signal.
    world.apply_redstone_change(
        piston.relative(RsDir::South),
        registered(reg, "stone", &[]),
        None,
    );
    world.drain_updates(&mut torches);
    world.advance(1, &mut torches);
    assert_eq!(
        reg.get_prop(world.state_at(piston), "extended").as_deref(),
        Some("true"),
        "quasi-connected power must extend the piston"
    );
    // The pushed stone is a `moving_piston` flight until its entity
    // lands on the third tick after creation.
    world.advance(4, &mut torches);
    assert_eq!(world.state_at(head.relative(RsDir::East)), registered(reg, "stone", &[]));

    // The same pass reads the phantom cell's UP neighbour, two cells above
    // the piston: vanilla walks `pos.above().relative(dir)` for every
    // direction except DOWN.
    let mut world = MemoryWorld::new(reg);
    let mut torches = BTreeMap::new();
    let piston = RsPos(0, 0, 0);
    let head = piston.relative(RsDir::East);
    let two_above = piston.above().above();
    world.states.insert(
        piston,
        registered(reg, "piston", &[("facing", "east"), ("extended", "false")]),
    );
    world.states.insert(head, registered(reg, "stone", &[]));
    world.apply_redstone_change(two_above, registered(reg, "redstone_block", &[]), None);
    world.drain_updates(&mut torches);
    world.apply_redstone_change(
        piston.relative(RsDir::South),
        registered(reg, "stone", &[]),
        None,
    );
    world.drain_updates(&mut torches);
    world.advance(1, &mut torches);
    assert_eq!(
        reg.get_prop(world.state_at(piston), "extended").as_deref(),
        Some("true"),
        "a source two cells above must reach the piston through quasi-connectivity"
    );
}

#[test]
#[cfg(megu_vanilla_data)]
fn memory_sticky_piston_one_tick_pulse_drops_the_block() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    let mut world = MemoryWorld::new(reg);
    let mut torches = BTreeMap::new();
    let piston = RsPos(0, 0, 0);
    let head = piston.relative(RsDir::East);
    let dst = head.relative(RsDir::East);
    let power = piston.relative(RsDir::South);
    let stone = registered(reg, "stone", &[]);
    let air = registered(reg, "air", &[]);
    world.states.insert(
        piston,
        registered(
            reg,
            "sticky_piston",
            &[("facing", "east"), ("extended", "false")],
        ),
    );
    world.states.insert(head, stone);
    // Pushed cells get `moving_piston` with `FACING` only (`TYPE` stays
    // `normal`); the head cell and the retracting base carry the sticky
    // type — `moveBlocks`/`triggerEvent` set `TYPE` from the piston only
    // on those two writes.
    let pushed_state =
        moving_piston_state(reg, RsDir::East, false).expect("moving_piston state");
    let moving_state =
        moving_piston_state(reg, RsDir::East, true).expect("moving_piston state");
    world.apply_redstone_change(power, registered(reg, "redstone_block", &[]), None);
    world.drain_updates(&mut torches);
    world.advance(1, &mut torches);
    assert_eq!(
        world.state_at(dst),
        pushed_state,
        "extension leaves moving_piston + entity at the destination"
    );
    // Unpower one game tick into the flight: the moving_piston entity is
    // still fresh, so the retraction drops the block instead of pulling.
    world.apply_redstone_change(power, air, None);
    world.drain_updates(&mut torches);
    world.advance(2, &mut torches);
    assert_eq!(
        world.state_at(piston),
        moving_state,
        "the retracting base is itself a moving_piston for two ticks"
    );
    assert_eq!(
        world.state_at(dst),
        stone,
        "a 1-tick pulse lands the pushed block at its destination"
    );
    assert_eq!(world.state_at(head), air);
    assert_eq!(
        world.piston_events.last(),
        Some(&(piston, 2, RsDir::East as u8)),
        "a mid-flight retraction fires block event 2"
    );
    // The base's own flight entity lands the retracted base three ticks
    // on (`dsy` finalizes when progress is already >= 1.0 at tick start).
    world.advance(5, &mut torches);
    assert_eq!(
        reg.get_prop(world.state_at(piston), "extended").as_deref(),
        Some("false"),
        "the base block entity lands the retracted base"
    );
    assert!(world.moving_pistons.is_empty(), "landing consumes the entity");
}

#[test]
#[cfg(megu_vanilla_data)]
fn memory_sticky_piston_pull_writes_moving_piston_flight() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    let mut world = MemoryWorld::new(reg);
    let mut torches = BTreeMap::new();
    let piston = RsPos(0, 0, 0);
    let head = piston.relative(RsDir::East);
    let dst = head.relative(RsDir::East);
    let power = piston.relative(RsDir::South);
    let stone = registered(reg, "stone", &[]);
    let head_state = registered(
        reg,
        "piston_head",
        &[("facing", "east"), ("short", "false"), ("type", "sticky")],
    );
    // `moveBlocks` writes pushed cells' `moving_piston` with `FACING`
    // only — `TYPE` stays `normal` even for a sticky piston (only the
    // head cell and the retracting base carry the sticky type).
    let moving_state =
        moving_piston_state(reg, RsDir::East, false).expect("moving_piston state");
    world.states.insert(
        piston,
        registered(
            reg,
            "sticky_piston",
            &[("facing", "east"), ("extended", "false")],
        ),
    );
    world.states.insert(head, stone);
    world.apply_redstone_change(power, registered(reg, "redstone_block", &[]), None);
    world.drain_updates(&mut torches);
    world.advance(1, &mut torches);
    // Let the extension land fully: dst is stone, head is the head block
    // (`dsy` lands a cell three ticks after its entity was created).
    world.advance(4, &mut torches);
    assert_eq!(world.state_at(dst), stone);
    assert_eq!(world.state_at(head), head_state);
    // A full-length pull: moveBlocks(false) puts `moving_piston` + a
    // non-source entity carrying the stone at the head cell.
    world.apply_redstone_change(power, registered(reg, "air", &[]), None);
    world.drain_updates(&mut torches);
    world.advance(5, &mut torches);
    assert_eq!(world.state_at(head), moving_state);
    let be = world
        .moving_pistons
        .get(&head)
        .copied()
        .expect("the pulled block flies as a moving_piston entity");
    assert!(!be.extending && !be.source);
    assert_eq!(be.moved_state, stone);
    let base_be = world
        .moving_pistons
        .get(&piston)
        .copied()
        .expect("the retracting base flies as a source entity");
    assert!(!base_be.extending && base_be.source);
    assert_eq!(world.state_at(dst), registered(reg, "air", &[]));
    // Created at t=5, the pull lands at t=8 (`dsy` lands on the tick
    // after progress reaches 1.0).
    world.advance(8, &mut torches);
    assert_eq!(world.state_at(head), stone, "the pull lands at the head cell");
    assert_eq!(
        reg.get_prop(world.state_at(piston), "extended").as_deref(),
        Some("false"),
        "the base's own entity lands the retracted base"
    );
    assert!(world.moving_pistons.is_empty());
}

#[test]
#[cfg(megu_vanilla_data)]
fn memory_piston_destroy_cells_route_through_drop_hook() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    let mut world = MemoryWorld::new(reg);
    let mut torches = BTreeMap::new();
    let piston = RsPos(0, 0, 0);
    let torch = piston.relative(RsDir::East);
    let power = piston.relative(RsDir::South);
    world.states.insert(
        piston,
        registered(reg, "piston", &[("facing", "east"), ("extended", "false")]),
    );
    // A wall torch has no floor support past a push: PushReaction DESTROY.
    let torch_state =
        registered(reg, "redstone_wall_torch", &[("facing", "east"), ("lit", "true")]);
    world.states.insert(torch, torch_state);
    world.apply_redstone_change(power, registered(reg, "redstone_block", &[]), None);
    world.drain_updates(&mut torches);
    world.advance(1, &mut torches);
    // `moveBlocks` clears the DESTROY cell then writes the head flight
    // over it unconditionally — the cell reads `moving_piston`, not air,
    // until the head entity lands as `piston_head`.
    assert_eq!(
        world.state_at(torch),
        moving_piston_state(reg, RsDir::East, false).expect("moving_piston state"),
        "the head flight entity occupies the destroyed cell"
    );
    assert_eq!(
        world.piston_destroyed.as_slice(),
        &[(torch, torch_state)],
        "the DESTROY arm must surface the destroyed state to the drop pipeline"
    );
    world.advance(4, &mut torches);
    assert_eq!(
        world.state_at(torch),
        registered(
            reg,
            "piston_head",
            &[("facing", "east"), ("short", "false"), ("type", "normal")]
        ),
        "the head entity lands as piston_head"
    );
}
