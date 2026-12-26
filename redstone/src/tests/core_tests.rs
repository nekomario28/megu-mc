// SPDX-License-Identifier: LGPL-3.0-or-later

const ORIGIN: RsPos = RsPos(0, 0, 0);

#[test]
fn direction_table_pins_offsets_opposites_rotations_and_axes() {
    let expected = [
        (RsDir::Down, (0, -1, 0), RsDir::Down, RsDir::Down, RsAxis::Y),
        (RsDir::Up, (0, 1, 0), RsDir::Up, RsDir::Up, RsAxis::Y),
        (RsDir::North, (0, 0, -1), RsDir::East, RsDir::West, RsAxis::Z),
        (RsDir::South, (0, 0, 1), RsDir::West, RsDir::East, RsAxis::Z),
        (RsDir::West, (-1, 0, 0), RsDir::North, RsDir::South, RsAxis::X),
        (RsDir::East, (1, 0, 0), RsDir::South, RsDir::North, RsAxis::X),
    ];
    assert_eq!(RsDir::ALL.len(), expected.len());
    for (dir, offset, clockwise, counterclockwise, axis) in expected {
        assert_eq!(dir.offset(), offset, "{dir:?} offset");
        assert_eq!(dir.opposite().opposite(), dir, "{dir:?} opposite closure");
        assert_eq!(dir.right(), clockwise, "{dir:?} clockwise");
        assert_eq!(
            dir.left(),
            counterclockwise,
            "{dir:?} counterclockwise"
        );
        assert_eq!(dir.axis(), axis, "{dir:?} axis");
        let mut cw = dir;
        let mut ccw = dir;
        for _ in 0..4 {
            cw = cw.right();
            ccw = ccw.left();
        }
        assert_eq!(cw, dir, "{dir:?} 4x clockwise closure");
        assert_eq!(ccw, dir, "{dir:?} 4x counterclockwise closure");
    }
}

#[cfg(megu_vanilla_data)]
fn registered(reg: &BReg, name: &str, properties: &[(&str, &str)]) -> u32 {
    let properties = properties
        .iter()
        .map(|&(key, value)| (key.into(), value.into()))
        .collect::<Vec<_>>();
    reg.checked_state(name, &properties)
        .unwrap_or_else(|| panic!("missing 1.21.1 state {name} {properties:?}"))
}

#[test]
#[cfg(megu_vanilla_data)]
fn registry_codec_round_trips_every_supported_1211_state() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    let asset =
        std::fs::read(megu_worldgen::block_registry::VersionAssetPaths::resolve().block_states)
            .unwrap();
    let states = jparse(&asset).unwrap();
    let mut count = 0;
    for entry in states.get("blocks").unwrap().as_arr().unwrap() {
        let row = entry.as_arr().unwrap();
        let name = row[0].str();
        let name = name.strip_prefix("minecraft:").unwrap_or(name);
        let start = row[1].num() as u32;
        let len = row[2].num() as u32;
        let modeled = matches!(
            name,
            "air"
                | "redstone_wire"
                | "repeater"
                | "comparator"
                | "redstone_torch"
                | "redstone_wall_torch"
                | "lever"
                | "observer"
                | "target"
                | "redstone_block"
                | "redstone_lamp"
                | "hopper"
                | "piston"
                | "sticky_piston"
                | "dispenser"
                | "dropper"
                | "daylight_detector"
                | "tripwire_hook"
                | "sculk_sensor"
                | "calibrated_sculk_sensor"
                | "lightning_rod"
                | "tnt"
                | "note_block"
                | "jukebox"
                | "trapped_chest"
                | "bell"
                | "powered_rail"
                | "activator_rail"
        ) || name == "detector_rail"
            || reg.in_tag(start, "minecraft:buttons")
            || reg.in_tag(start, "minecraft:pressure_plates")
            || reg.in_tag(start, "minecraft:doors")
            || reg.in_tag(start, "minecraft:trapdoors")
            || reg.in_tag(start, "minecraft:fence_gates");
        // Signal-source views whose material (plates), `SHAPE` (rails), or
        // block-entity/chest state (jukebox, trapped_chest) is not part of
        // the modelled signal: `rs_block_from_state` answers them,
        // `state_from_rs_block` refuses to guess the missing property, and
        // the host writes their state directly.
        let read_only = reg.in_tag(start, "minecraft:pressure_plates")
            || matches!(name, "detector_rail" | "jukebox" | "trapped_chest");
        if name == "redstone_wire" {
            assert_eq!(len, 16 * 3u32.pow(4), "wire power and connection states");
        }
        for state in start..start + len {
            let block = rs_block_from_state(reg, state);
            assert_eq!(
                !matches!(block, RsBlock::RegistryState(_)),
                modeled,
                "{name} state {state}"
            );
            assert_eq!(
                state_from_rs_block(reg, &block),
                if read_only { None } else { Some(state) },
                "{name} state {state}"
            );
            count += 1;
        }
    }
    assert_eq!(count, reg.state_count());
    let invalid = rs_block_from_state(reg, u32::MAX);
    assert_eq!(invalid, RsBlock::RegistryState(u32::MAX));
    assert_eq!(state_from_rs_block(reg, &invalid), None);
    assert_eq!(
        state_from_rs_block(
            reg,
            &RsBlock::Wire(RedStoneWireBlock {
                power: 16,
                ..RedStoneWireBlock::default()
            })
        ),
        None
    );
}

/// P0-1/P0-2/P0-3: the three canonical sources are decoded from registry
/// *properties* (`powered` / `power` / `facing`), never from a numeric
/// state id, and the lightning rod re-encodes because its state is exactly
/// those two properties.
#[test]
#[cfg(megu_vanilla_data)]
fn registry_decodes_plates_rails_and_rods_from_their_properties() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();

    // Wooden/stone plates store `POWERED`; `getSignalForState` maps it to 15.
    for name in [
        "stone_pressure_plate",
        "oak_pressure_plate",
        "mangrove_pressure_plate",
        "polished_blackstone_pressure_plate",
    ] {
        assert_eq!(
            rs_block_from_state(reg, registered(reg, name, &[("powered", "false")])),
            RsBlock::PressurePlate { power: 0 },
            "{name}"
        );
        assert_eq!(
            rs_block_from_state(reg, registered(reg, name, &[("powered", "true")])),
            RsBlock::PressurePlate { power: 15 },
            "{name}"
        );
    }
    // The weighted plates store the analog `POWER` directly.
    for name in [
        "heavy_weighted_pressure_plate",
        "light_weighted_pressure_plate",
    ] {
        for power in [0u8, 7, 15] {
            let value = power.to_string();
            assert_eq!(
                rs_block_from_state(reg, registered(reg, name, &[("power", value.as_str())])),
                RsBlock::PressurePlate { power },
                "{name} {power}"
            );
        }
    }

    for powered in ["false", "true"] {
        assert_eq!(
            rs_block_from_state(reg, registered(reg, "detector_rail", &[("powered", powered)])),
            RsBlock::DetectorRail {
                powered: powered == "true"
            }
        );
    }

    for facing in ["up", "down", "north", "east"] {
        let state = registered(
            reg,
            "lightning_rod",
            &[("facing", facing), ("powered", "true")],
        );
        let block = rs_block_from_state(reg, state);
        assert_eq!(
            block,
            RsBlock::LightningRod {
                powered: true,
                facing: RsDir::from_property(facing).unwrap(),
                waterlogged: false,
            }
        );
        assert_eq!(state_from_rs_block(reg, &block), Some(state), "{facing}");
    }

    // The same view of an unpowered rod reads 0 while still answering the
    // wire-shape predicate.
    let idle = rs_block_from_state(
        reg,
        registered(reg, "lightning_rod", &[("facing", "up"), ("powered", "false")]),
    );
    assert_eq!(idle.weak_signal(RsDir::East), 0);
    assert_eq!(idle.direct_signal(RsDir::Down), 0);
    assert!(rs_should_connect_to(idle, Some(RsDir::East)));
}

#[test]
#[cfg(megu_vanilla_data)]
fn registry_conductor_and_support_use_native_state_flags() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    let mut world = MemoryWorld::new(reg);
    let mut torches = BTreeMap::new();
    world.states.extend([
        (RsPos(0, 0, 0), registered(reg, "stone", &[])),
        (RsPos(1, 0, 0), registered(reg, "glass", &[])),
        (
            RsPos(3, 0, 0),
            registered(reg, "oak_slab", &[("type", "bottom")]),
        ),
    ]);
    let adapter = RedstoneWorldAdapter::new(reg, &mut world, &mut torches);
    assert!(adapter.is_redstone_conductor(ORIGIN));
    for x in 1..=3 {
        assert!(!adapter.is_redstone_conductor(RsPos(x, 0, 0)), "x={x}");
    }
    assert!(adapter.is_face_sturdy(ORIGIN, RsDir::Up));
    assert!(adapter.is_face_sturdy(RsPos(1, 0, 0), RsDir::Up));
    assert!(!adapter.is_face_sturdy(RsPos(2, 0, 0), RsDir::Up));
}

#[test]
#[cfg(megu_vanilla_data)]
fn registry_states_drive_torch_wire_repeater_lamp_circuit() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    let mut world = MemoryWorld::new(reg);
    let mut torches = BTreeMap::new();
    let [torch, wire, repeater, lamp] = [0, 1, 2, 3].map(|x| RsPos(x, 1, 0));
    let stone = registered(reg, "stone", &[]);
    world.states.extend([
        (ORIGIN, stone),
        (RsPos(1, 0, 0), stone),
        (RsPos(2, 0, 0), stone),
        (torch, registered(reg, "redstone_torch", &[("lit", "true")])),
        (wire, registered(reg, "redstone_wire", &[("power", "0")])),
        (
            repeater,
            registered(
                reg,
                "repeater",
                &[("facing", "west"), ("delay", "1"), ("powered", "false")],
            ),
        ),
        (lamp, registered(reg, "redstone_lamp", &[("lit", "false")])),
    ]);
    let prop = |world: &MemoryWorld, pos, key| reg.get_prop(world.state_at(pos), key);

    RedstoneWorldAdapter::new(reg, &mut world, &mut torches)
        .propagate(&[torch, wire, repeater, lamp]);
    assert_eq!(prop(&world, wire, "power").as_deref(), Some("15"));
    assert_eq!(prop(&world, repeater, "powered").as_deref(), Some("false"));
    assert!(world
        .pending
        .iter()
        .any(|&(due, tick)| due == 2 && tick.pos == repeater));

    world.advance(2, &mut torches);
    assert_eq!(prop(&world, repeater, "powered").as_deref(), Some("true"));
    assert_eq!(prop(&world, lamp, "lit").as_deref(), Some("true"));

    world.advance(3, &mut torches);
    let source = RsPos(-1, 0, 0);
    world.states.insert(
        source,
        registered(
            reg,
            "lever",
            &[("face", "wall"), ("facing", "west"), ("powered", "true")],
        ),
    );
    RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[source]);
    assert!(world
        .pending
        .iter()
        .any(|&(due, tick)| due == 5 && tick.pos == torch));
    world.advance(5, &mut torches);
    assert_eq!(prop(&world, torch, "lit").as_deref(), Some("false"));
    assert_eq!(prop(&world, wire, "power").as_deref(), Some("0"));
    world.advance(7, &mut torches);
    assert_eq!(prop(&world, repeater, "powered").as_deref(), Some("false"));
    assert_eq!(prop(&world, lamp, "lit").as_deref(), Some("true"));
    world.advance(11, &mut torches);
    assert_eq!(prop(&world, lamp, "lit").as_deref(), Some("false"));
}

fn wire() -> RsBlock {
    RsBlock::Wire(RedStoneWireBlock::default())
}

fn dust(grid: &RedstoneSimGrid, pos: RsPos) -> RedStoneWireBlock {
    let RsBlock::Wire(wire) = grid.redstone_block(pos) else {
        panic!("no wire at {pos:?}");
    };
    wire
}

fn repeater(facing: RsDir, delay: u8) -> RsBlock {
    RsBlock::Repeater(RepeaterBlock {
        facing,
        delay,
        powered: false,
        locked: false,
    })
}

fn repeater_state(grid: &RedstoneSimGrid, pos: RsPos) -> (bool, bool) {
    let RsBlock::Repeater(repeater) = grid.redstone_block(pos) else {
        panic!("no repeater at {pos:?}");
    };
    (repeater.powered, repeater.locked)
}

fn comparator(facing: RsDir, mode: RsComparatorMode, output: u8) -> RsBlock {
    RsBlock::Comparator(ComparatorBlock {
        facing,
        mode,
        powered: output > 0,
        output,
    })
}

#[test]
fn wire_decays_to_zero_and_clears_after_source_removal() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    let mut grid = RedstoneSimGrid::default();
    for x in (1..=16).rev() {
        grid.set_block(RsPos(x, 0, 0), wire());
    }

    grid.set_block(ORIGIN, RsBlock::RedstoneBlock);
    let levels: Vec<_> = (1..=16)
        .map(|x| dust(&grid, RsPos(x, 0, 0)).power)
        .collect();
    assert_eq!(levels, (0..=15).rev().collect::<Vec<_>>());

    let first_wire = grid.redstone_block(RsPos(1, 0, 0));
    assert_eq!(first_wire.weak_signal(RsDir::Down), 15);
    assert_eq!(first_wire.weak_signal(RsDir::Up), 0);
    assert_eq!(first_wire.weak_signal(RsDir::East), 15);
    assert_eq!(first_wire.weak_signal(RsDir::North), 0);

    grid.set_block(ORIGIN, RsBlock::Air);
    for x in 1..=16 {
        assert_eq!(dust(&grid, RsPos(x, 0, 0)).power, 0, "wire {x}");
    }
}

#[test]
fn strong_power_crosses_one_conductor_but_weak_power_does_not() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    let mut grid = RedstoneSimGrid::default();
    let source = RsPos(-1, 0, 0);
    let output = RsPos(1, 0, 0);
    grid.set_block(ORIGIN, RsBlock::Solid);
    grid.set_block(output, wire());
    grid.set_block(
        source,
        RsBlock::Source {
            weak: 15,
            strong: 0,
        },
    );
    assert_eq!(dust(&grid, output).power, 0);
    assert_eq!(rs_signal_from(&grid, ORIGIN, RsDir::East, true), 0);

    grid.set_block(source, RsBlock::RedstoneBlock);
    assert_eq!(dust(&grid, output).power, 0);

    grid.set_block(
        source,
        RsBlock::Source {
            weak: 15,
            strong: 11,
        },
    );
    assert_eq!(dust(&grid, output).power, 11);
    assert_eq!(rs_signal_from(&grid, ORIGIN, RsDir::East, true), 11);
    assert_eq!(grid.redstone_block(ORIGIN).direct_signal(RsDir::East), 0);

    let further = RsPos(0, 0, 1);
    grid.set_block(further, RsBlock::Solid);
    assert_eq!(rs_signal_from(&grid, further, RsDir::South, true), 0);

    grid.set_block(ORIGIN, RsBlock::Glass);
    assert_eq!(dust(&grid, output).power, 0);
}

#[test]
fn dust_can_power_a_consumer_through_a_solid_block_without_feeding_dust() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    let mut grid = RedstoneSimGrid::default();
    let input = RsPos(-1, 0, 0);
    let output = RsPos(1, 0, 0);
    let lamp = RsPos(0, 0, 1);
    grid.set_block(ORIGIN, RsBlock::Solid);
    grid.set_block(input, wire());
    grid.set_block(output, wire());
    grid.set_block(lamp, RsBlock::Lamp { lit: false });
    grid.set_block(RsPos(-2, 0, 0), RsBlock::RedstoneBlock);

    assert_eq!(grid.redstone_block(lamp), RsBlock::Lamp { lit: true });
    assert_eq!(dust(&grid, input).power, 15);
    assert_eq!(dust(&grid, output).power, 0);
}

#[test]
fn wire_steps_both_ways_and_the_lower_cover_controls_the_connection() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    let mut grid = RedstoneSimGrid::default();
    let upper_support = RsPos(1, 0, 0);
    let upper = upper_support.above();
    let low_source = RsPos(-1, 0, 0);
    let high_source = RsPos(2, 1, 0);
    let east = RsDir::East.horizontal_index().unwrap();
    let west = RsDir::West.horizontal_index().unwrap();

    grid.set_block(ORIGIN, wire());
    grid.set_block(upper_support, RsBlock::Solid);
    grid.set_block(upper, wire());
    grid.set_block(low_source, RsBlock::RedstoneBlock);
    assert_eq!(dust(&grid, ORIGIN).connections[east], RsWireConnection::Up);
    assert_eq!(dust(&grid, upper).connections[west], RsWireConnection::Side);
    assert_eq!(dust(&grid, upper).power, 14);

    grid.set_block(ORIGIN.above(), RsBlock::Solid);
    assert_eq!(dust(&grid, upper).power, 0);
    grid.set_block(ORIGIN.above(), RsBlock::Glass);
    assert_eq!(dust(&grid, upper).power, 14);

    grid.set_block(low_source, RsBlock::Air);
    grid.set_block(high_source, RsBlock::RedstoneBlock);
    assert_eq!(dust(&grid, ORIGIN).power, 14);
    grid.set_block(ORIGIN.above(), RsBlock::Solid);
    assert_eq!(dust(&grid, ORIGIN).power, 0);

    // A glass stair supports the top dust but only the upper wire reads across it.
    grid.set_block(ORIGIN.above(), RsBlock::Glass);
    grid.set_block(upper_support, RsBlock::Glass);
    assert_eq!(dust(&grid, ORIGIN).power, 0);
    grid.set_block(high_source, RsBlock::Air);
    grid.set_block(low_source, RsBlock::RedstoneBlock);
    assert_eq!(dust(&grid, upper).power, 14);
}

#[test]
fn floor_and_wall_torches_invert_the_attachment_after_two_ticks() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    let mut grid = RedstoneSimGrid::default();
    let floor = ORIGIN.above();
    let wall = ORIGIN.relative(RsDir::East);
    let input = ORIGIN.relative(RsDir::West);
    grid.set_block(ORIGIN, RsBlock::Solid);
    grid.set_block(floor, RsBlock::Torch(RedstoneTorchBlock { lit: true }));
    grid.set_block(
        wall,
        RsBlock::WallTorch(RedstoneWallTorchBlock {
            facing: RsDir::East,
            lit: true,
        }),
    );
    assert_eq!(grid.redstone_block(floor).weak_signal(RsDir::Down), 0);
    assert_eq!(grid.redstone_block(floor).direct_signal(RsDir::Up), 15);
    assert_eq!(grid.redstone_block(wall).weak_signal(RsDir::West), 0);
    assert_eq!(grid.redstone_block(wall).weak_signal(RsDir::East), 15);
    assert_eq!(grid.redstone_block(wall).direct_signal(RsDir::East), 0);

    grid.set_block(
        input,
        RsBlock::Source {
            weak: 15,
            strong: 15,
        },
    );
    for (ticks, expected) in [(1, 15), (1, 0)] {
        grid.advance(ticks);
        assert_eq!(
            grid.redstone_block(floor).weak_signal(RsDir::East),
            expected
        );
        assert_eq!(grid.redstone_block(wall).weak_signal(RsDir::East), expected);
    }
    grid.set_block(input, RsBlock::Air);
    for (ticks, expected) in [(1, 0), (1, 15)] {
        grid.advance(ticks);
        assert_eq!(
            grid.redstone_block(floor).weak_signal(RsDir::East),
            expected
        );
        assert_eq!(grid.redstone_block(wall).weak_signal(RsDir::East), expected);
    }
}

#[test]
fn torch_wire_oscillator_burns_out_on_the_eighth_shutoff() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    let mut grid = RedstoneSimGrid::default();
    let torch = ORIGIN.above();
    let circuit = [
        RsPos(1, 1, 0),
        RsPos(2, 0, 0),
        RsPos(2, 0, 1),
        RsPos(2, 0, 2),
        RsPos(1, 0, 2),
        RsPos(0, 0, 2),
        RsPos(0, 0, 1),
    ];
    grid.set_block(ORIGIN, RsBlock::Solid);
    for pos in circuit {
        grid.set_block(pos.relative(RsDir::Down), RsBlock::Solid);
        grid.set_block(pos, wire());
    }
    grid.set_block(torch, RsBlock::Torch(RedstoneTorchBlock { lit: true }));

    for shutoff in 1..=8 {
        assert_eq!(
            grid.redstone_block(torch),
            RsBlock::Torch(RedstoneTorchBlock { lit: true })
        );
        grid.advance(2);
        assert_eq!(
            grid.redstone_block(torch),
            RsBlock::Torch(RedstoneTorchBlock { lit: false }),
            "shutoff {shutoff}"
        );
        if shutoff < 8 {
            grid.advance(2);
        }
    }
    grid.advance(159);
    assert_eq!(
        grid.redstone_block(torch),
        RsBlock::Torch(RedstoneTorchBlock { lit: false })
    );
    grid.advance(1);
    assert_eq!(
        grid.redstone_block(torch),
        RsBlock::Torch(RedstoneTorchBlock { lit: true })
    );
}

#[test]
fn torch_burnout_window_includes_tick_sixty_and_expires_afterward() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    let torch = ORIGIN.above();
    let input = ORIGIN.relative(RsDir::West);
    let on = RsBlock::Source {
        weak: 15,
        strong: 15,
    };
    for (last_interval, relights) in [(12, false), (13, true)] {
        let mut grid = RedstoneSimGrid::default();
        grid.set_block(ORIGIN, RsBlock::Solid);
        grid.set_block(torch, RsBlock::Torch(RedstoneTorchBlock { lit: true }));
        grid.set_block(input, on);
        grid.advance(2);

        for interval in [8, 8, 8, 8, 8, 8, last_interval] {
            grid.set_block(input, RsBlock::Air);
            grid.advance(interval - 2);
            assert_eq!(
                grid.redstone_block(torch),
                RsBlock::Torch(RedstoneTorchBlock { lit: true })
            );
            grid.set_block(input, on);
            grid.advance(2);
        }

        grid.set_block(input, RsBlock::Air);
        grid.advance(2);
        assert_eq!(
            grid.redstone_block(torch),
            RsBlock::Torch(RedstoneTorchBlock { lit: relights })
        );
    }
}

#[test]
fn repeater_delay_and_pulse_extension_cover_all_settings() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    let rear = ORIGIN.relative(RsDir::West);
    let front = ORIGIN.relative(RsDir::East);
    let wire_after_front = front.relative(RsDir::East);
    for (delay, ticks) in [(1, 2), (2, 4), (3, 6), (4, 8)] {
        let mut grid = RedstoneSimGrid::default();
        grid.set_block(ORIGIN, repeater(RsDir::East, delay));
        grid.set_block(front, RsBlock::Solid);
        grid.set_block(wire_after_front, wire());
        grid.set_block(rear, RsBlock::RedstoneBlock);
        grid.advance(1);
        grid.set_block(rear, RsBlock::Air);
        grid.advance(ticks - 2);
        assert_eq!(
            repeater_state(&grid, ORIGIN),
            (false, false),
            "delay {delay}"
        );
        grid.advance(1);
        assert_eq!(
            repeater_state(&grid, ORIGIN),
            (true, false),
            "delay {delay}"
        );
        assert_eq!(grid.redstone_block(ORIGIN).direct_signal(RsDir::West), 0);
        assert_eq!(dust(&grid, wire_after_front).power, 15);

        grid.advance(ticks - 1);
        assert_eq!(
            repeater_state(&grid, ORIGIN),
            (true, false),
            "delay {delay}"
        );
        grid.advance(1);
        assert_eq!(
            repeater_state(&grid, ORIGIN),
            (false, false),
            "delay {delay}"
        );
        assert_eq!(dust(&grid, wire_after_front).power, 0);
    }
}

#[test]
fn perpendicular_diodes_lock_the_repeater_in_either_state() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    let mut grid = RedstoneSimGrid::default();
    let data = ORIGIN.relative(RsDir::West);
    let lock = ORIGIN.relative(RsDir::North);
    let clock = lock.relative(RsDir::North);

    grid.set_block(ORIGIN, repeater(RsDir::East, 1));
    grid.set_block(lock, RsBlock::RedstoneBlock);
    assert_eq!(repeater_state(&grid, ORIGIN), (false, false));

    grid.set_block(lock, repeater(RsDir::South, 1));
    grid.set_block(clock, RsBlock::RedstoneBlock);
    grid.advance(2);
    assert_eq!(repeater_state(&grid, ORIGIN), (false, true));
    grid.set_block(data, RsBlock::RedstoneBlock);
    grid.advance(4);
    assert_eq!(repeater_state(&grid, ORIGIN), (false, true));

    grid.set_block(clock, RsBlock::Air);
    grid.advance(2);
    assert_eq!(repeater_state(&grid, ORIGIN), (false, false));
    grid.advance(2);
    assert_eq!(repeater_state(&grid, ORIGIN), (true, false));

    let south = ORIGIN.relative(RsDir::South);
    let west_of_south = south.relative(RsDir::West);
    grid.set_block(west_of_south, RsBlock::RedstoneBlock);
    grid.set_block(south, comparator(RsDir::East, RsComparatorMode::Compare, 0));
    grid.advance(2);
    assert_eq!(repeater_state(&grid, ORIGIN), (true, false));

    grid.set_block(west_of_south, RsBlock::Air);
    grid.set_block(south.relative(RsDir::South), RsBlock::Container(3));
    grid.set_block(
        south,
        comparator(RsDir::North, RsComparatorMode::Compare, 0),
    );
    grid.advance(2);
    assert_eq!(repeater_state(&grid, ORIGIN), (true, true));
    grid.set_block(data, RsBlock::Air);
    grid.advance(4);
    assert_eq!(repeater_state(&grid, ORIGIN), (true, true));
    grid.set_block(south, RsBlock::Air);
    grid.advance(2);
    assert_eq!(repeater_state(&grid, ORIGIN), (false, false));
}

#[test]
fn side_lock_wins_over_a_rising_edge_due_on_the_same_tick() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    let mut grid = RedstoneSimGrid::default();
    let data = ORIGIN.relative(RsDir::West);
    let lock = ORIGIN.relative(RsDir::North);
    let clock = lock.relative(RsDir::North);
    grid.set_block(ORIGIN, repeater(RsDir::East, 1));
    grid.set_block(lock, repeater(RsDir::South, 1));
    grid.set_block(
        data,
        RsBlock::Source {
            weak: 0,
            strong: 15,
        },
    );
    grid.set_block(clock, RsBlock::RedstoneBlock);

    grid.advance(2);
    assert_eq!(repeater_state(&grid, ORIGIN), (false, true));
    grid.set_block(clock, RsBlock::Air);
    grid.advance(2);
    assert_eq!(repeater_state(&grid, ORIGIN), (false, false));
    grid.advance(2);
    assert_eq!(repeater_state(&grid, ORIGIN), (true, false));
}

#[test]
fn comparator_modes_read_wire_sides_and_container_rear_through_one_solid() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    let mut grid = RedstoneSimGrid::default();
    let rear = ORIGIN.relative(RsDir::West);
    let side = ORIGIN.relative(RsDir::North);
    grid.set_block(
        ORIGIN,
        comparator(RsDir::East, RsComparatorMode::Compare, 0),
    );
    grid.set_block(rear, RsBlock::Solid);
    let container = container_analog_output_signal(&[(37, 64); 27], 27);
    grid.set_block(rear.relative(RsDir::West), RsBlock::Container(container));
    grid.set_block(side, wire());
    grid.set_block(
        side.relative(RsDir::North),
        RsBlock::Source { weak: 6, strong: 0 },
    );

    grid.advance(1);
    assert_eq!(grid.redstone_block(ORIGIN).direct_signal(RsDir::East), 0);
    grid.advance(1);
    assert_eq!(grid.redstone_block(ORIGIN).direct_signal(RsDir::East), 9);
    assert_eq!(grid.redstone_block(ORIGIN).direct_signal(RsDir::West), 0);

    grid.set_block(
        ORIGIN,
        comparator(RsDir::East, RsComparatorMode::Subtract, 9),
    );
    grid.advance(2);
    assert_eq!(grid.redstone_block(ORIGIN).direct_signal(RsDir::East), 3);

    grid.set_block(rear, RsBlock::Glass);
    grid.advance(2);
    assert_eq!(grid.redstone_block(ORIGIN).direct_signal(RsDir::East), 0);

    grid.set_block(rear, RsBlock::Solid);
    grid.set_block(
        rear.relative(RsDir::Down),
        RsBlock::Source {
            weak: 12,
            strong: 12,
        },
    );
    grid.advance(2);
    assert_eq!(grid.redstone_block(ORIGIN).direct_signal(RsDir::East), 3);

    grid.set_block(
        rear.relative(RsDir::Down),
        RsBlock::Source {
            weak: 15,
            strong: 15,
        },
    );
    grid.advance(2);
    assert_eq!(grid.redstone_block(ORIGIN).direct_signal(RsDir::East), 9);

    grid.set_block(rear, RsBlock::Container(6));
    grid.set_block(
        ORIGIN,
        comparator(RsDir::East, RsComparatorMode::Compare, 6),
    );
    grid.advance(2);
    assert_eq!(grid.redstone_block(ORIGIN).direct_signal(RsDir::East), 6);
    grid.set_block(
        ORIGIN,
        comparator(RsDir::East, RsComparatorMode::Subtract, 6),
    );
    grid.advance(2);
    assert_eq!(grid.redstone_block(ORIGIN).direct_signal(RsDir::East), 0);

    grid.set_block(
        ORIGIN,
        comparator(RsDir::East, RsComparatorMode::Compare, 0),
    );
    grid.set_block(side, RsBlock::RedstoneBlock);
    grid.advance(2);
    assert_eq!(grid.redstone_block(ORIGIN).direct_signal(RsDir::East), 0);
}

#[test]
fn container_signal_uses_normalized_slot_fill() {
    assert_eq!(container_analog_output_signal(&[], 0), 0);
    assert_eq!(container_analog_output_signal(&[(0, 64); 27], 27), 0);
    assert_eq!(container_analog_output_signal(&[(1, 64)], 27), 1);
    assert_eq!(container_analog_output_signal(&[(64, 64)], 27), 1);
    assert_eq!(container_analog_output_signal(&[(32, 64); 27], 27), 8);
    assert_eq!(container_analog_output_signal(&[(64, 64); 27], 27), 15);
    assert_eq!(
        container_analog_output_signal(&[(32, 64), (8, 16), (0, 1)], 3),
        5
    );
}

#[test]
fn piston_quasi_connectivity_and_lamp_off_delay() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    let mut grid = RedstoneSimGrid::default();
    let front = ORIGIN.relative(RsDir::East);
    grid.set_block(front, RsBlock::RedstoneBlock);
    assert!(!is_piston_powered(&grid, ORIGIN, RsDir::East));
    grid.set_block(front, RsBlock::Air);
    let qc = ORIGIN.above().relative(RsDir::West);
    grid.set_block(qc, RsBlock::RedstoneBlock);
    assert_eq!(rs_neighbor_signal(&grid, ORIGIN, true), 0);
    assert!(is_piston_powered(&grid, ORIGIN, RsDir::East));

    // The quasi-connectivity pass reads exactly the five neighbours of the
    // phantom cell above the piston. The phantom cell itself is skipped, so
    // it only counts when the piston reads it as an ordinary neighbour.
    let phantom = ORIGIN.above();
    for cell in [
        phantom.relative(RsDir::North),
        phantom.relative(RsDir::South),
        phantom.relative(RsDir::East),
        phantom.relative(RsDir::West),
        phantom.above(),
    ] {
        grid.set_block(cell, RsBlock::RedstoneBlock);
        assert!(is_piston_powered(&grid, ORIGIN, RsDir::East), "{cell:?}");
        grid.set_block(cell, RsBlock::Air);
    }
    grid.set_block(phantom, RsBlock::RedstoneBlock);
    assert!(is_piston_powered(&grid, ORIGIN, RsDir::East));
    assert!(!is_piston_powered(&grid, ORIGIN, RsDir::Up));
    grid.set_block(phantom, RsBlock::Air);

    // Pass 2 reads the piston's own cell. A piston never conducts, so that
    // read stays 0 and the facing exclusion from pass 1 survives: a
    // conducting piston cell would relay the source in the facing cell.
    grid.set_block(
        ORIGIN,
        RsBlock::Piston {
            sticky: false,
            facing: RsDir::East,
            extended: false,
        },
    );
    grid.set_block(front, RsBlock::RedstoneBlock);
    assert_eq!(rs_signal_from(&grid, ORIGIN, RsDir::Up, true), 0);
    assert!(!is_piston_powered(&grid, ORIGIN, RsDir::East));
    grid.set_block(front, RsBlock::Air);
    grid.set_block(ORIGIN, RsBlock::Air);

    grid.set_block(ORIGIN, RsBlock::Lamp { lit: false });
    assert_eq!(grid.redstone_block(ORIGIN), RsBlock::Lamp { lit: false });
    let side = ORIGIN.relative(RsDir::West);
    grid.set_block(side, RsBlock::RedstoneBlock);
    assert_eq!(grid.redstone_block(ORIGIN), RsBlock::Lamp { lit: true });
    grid.set_block(side, RsBlock::Air);
    grid.advance(3);
    assert_eq!(grid.redstone_block(ORIGIN), RsBlock::Lamp { lit: true });
    grid.advance(1);
    assert_eq!(grid.redstone_block(ORIGIN), RsBlock::Lamp { lit: false });

    grid.set_block(side, RsBlock::RedstoneBlock);
    grid.set_block(side, RsBlock::Air);
    grid.advance(3);
    grid.set_block(side, RsBlock::RedstoneBlock);
    grid.advance(1);
    assert_eq!(grid.redstone_block(ORIGIN), RsBlock::Lamp { lit: true });
}

/// `DoorBlock.neighborChanged`: `POWERED` is the latch — the flag the
/// engine reads is `hasNeighborSignal` at either half. Weak power carried
/// through a conductor opens the door even though nothing touches it
/// directly, and both halves flip from the one signal.
#[test]
fn door_both_halves_open_on_weak_conductor_power_and_close_on_fall() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    let mut grid = RedstoneSimGrid::default();
    let lower = RsPos(4, 0, 0);
    let upper = RsPos(4, 1, 0);
    let conductor = RsPos(4, 0, -1);
    let source = RsPos(4, 0, -2);
    let door = |half, open, powered| RsBlock::Door {
        block_id: 0,
        facing: RsDir::North,
        half,
        hinge: RsDoorHinge::Left,
        open,
        powered,
    };
    grid.set_block(lower, door(RsDoorHalf::Lower, false, false));
    grid.set_block(upper, door(RsDoorHalf::Upper, false, false));
    grid.set_block(conductor, RsBlock::Solid);
    assert_eq!(grid.redstone_block(lower), door(RsDoorHalf::Lower, false, false));

    grid.set_block(
        source,
        RsBlock::Source {
            weak: 0,
            strong: 15,
        },
    );
    assert_eq!(grid.redstone_block(lower), door(RsDoorHalf::Lower, true, true));
    assert_eq!(grid.redstone_block(upper), door(RsDoorHalf::Upper, true, true));
    // Syncing the paired half in `rs_update_device` mirrors `DoorBlock.updateShape`,
    // so the door emits a single open sound per flip instead of one per half.
    assert_eq!(grid.take_powerable_sounds(), [(lower, true)]);

    // A second settle with the signal held replays no sound and rewrites
    // no state — `POWERED` is the latch, not the open flag.
    grid.set_block(RsPos(9, 0, 9), RsBlock::Solid);
    assert!(grid.take_powerable_sounds().is_empty());
    assert_eq!(grid.redstone_block(lower), door(RsDoorHalf::Lower, true, true));

    grid.set_block(source, RsBlock::Air);
    assert_eq!(grid.redstone_block(lower), door(RsDoorHalf::Lower, false, false));
    assert_eq!(grid.redstone_block(upper), door(RsDoorHalf::Upper, false, false));
    assert_eq!(grid.take_powerable_sounds(), [(lower, false)]);
}

/// Power applied only next to the UPPER half still opens the whole door —
/// vanilla reads the signal at both half positions.
#[test]
fn door_reads_signal_at_the_paired_half() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    let mut grid = RedstoneSimGrid::default();
    let lower = RsPos(4, 0, 0);
    let upper = RsPos(4, 1, 0);
    let door = |half, open, powered| RsBlock::Door {
        block_id: 0,
        facing: RsDir::East,
        half,
        hinge: RsDoorHinge::Right,
        open,
        powered,
    };
    grid.set_block(lower, door(RsDoorHalf::Lower, false, false));
    grid.set_block(upper, door(RsDoorHalf::Upper, false, false));
    grid.set_block(
        upper.relative(RsDir::North),
        RsBlock::Source {
            weak: 15,
            strong: 0,
        },
    );
    assert_eq!(grid.redstone_block(lower), door(RsDoorHalf::Lower, true, true));
    assert_eq!(grid.redstone_block(upper), door(RsDoorHalf::Upper, true, true));
}

/// `TrapDoorBlock`/`FenceGateBlock.neighborChanged`: the same latch shape
/// on one cell — `POWERED` and `OPEN` track the neighbor signal.
#[test]
fn trapdoor_and_fence_gate_follow_the_powered_latch() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    let mut grid = RedstoneSimGrid::default();
    let trapdoor = RsPos(0, 0, 0);
    let gate = RsPos(2, 0, 0);
    let source = RsPos(0, 0, 1);
    let trapdoor_block = |open, powered| RsBlock::TrapDoor {
        block_id: 0,
        facing: RsDir::North,
        half: RsTrapdoorHalf::Bottom,
        open,
        powered,
        waterlogged: false,
    };
    let gate_block = |open, powered| RsBlock::FenceGate {
        block_id: 0,
        facing: RsDir::South,
        in_wall: false,
        open,
        powered,
    };
    grid.set_block(trapdoor, trapdoor_block(false, false));
    grid.set_block(gate, gate_block(false, false));
    grid.set_block(
        source,
        RsBlock::Source {
            weak: 15,
            strong: 0,
        },
    );
    assert_eq!(grid.redstone_block(trapdoor), trapdoor_block(true, true));
    assert_eq!(
        grid.take_powerable_sounds(),
        [(trapdoor, true)],
        "the gate is not adjacent to the source"
    );
    assert_eq!(grid.redstone_block(gate), gate_block(false, false));

    grid.set_block(source, RsBlock::Air);
    grid.set_block(
        gate.relative(RsDir::Up),
        RsBlock::Source {
            weak: 15,
            strong: 0,
        },
    );
    assert_eq!(grid.redstone_block(trapdoor), trapdoor_block(false, false));
    assert_eq!(grid.redstone_block(gate), gate_block(true, true));
    let mut sounds = grid.take_powerable_sounds();
    sounds.sort();
    assert_eq!(sounds, [(trapdoor, false), (gate, true)]);
}

/// Strong power carried through a solid conductor opens both a trapdoor
/// and a fence gate on the far side, while weak-only power stops at the
/// conductor (vanilla `SignalGetter.hasNeighborSignal`).
#[test]
fn trapdoor_and_fence_gate_respond_to_carried_conductor_power() {
    let _guard = crate::world_guard();

    let mut grid = RedstoneSimGrid::default();
    let source = RsPos(0, 0, 0);
    let conductor = RsPos(1, 0, 0);
    let trapdoor = RsPos(2, 0, 0);
    let gate = RsPos(1, 1, 0);
    let trapdoor_block = |open, powered| RsBlock::TrapDoor {
        block_id: 0,
        facing: RsDir::North,
        half: RsTrapdoorHalf::Bottom,
        open,
        powered,
        waterlogged: false,
    };
    let gate_block = |open, powered| RsBlock::FenceGate {
        block_id: 0,
        facing: RsDir::South,
        in_wall: false,
        open,
        powered,
    };
    grid.set_block(conductor, RsBlock::Solid);
    grid.set_block(trapdoor, trapdoor_block(false, false));
    grid.set_block(gate, gate_block(false, false));

    // Weak-only power cannot carry through a solid conductor.
    grid.set_block(
        source,
        RsBlock::Source {
            weak: 15,
            strong: 0,
        },
    );
    assert_eq!(grid.redstone_block(trapdoor), trapdoor_block(false, false));
    assert_eq!(grid.redstone_block(gate), gate_block(false, false));
    assert!(grid.take_powerable_sounds().is_empty());

    // Strong power turns the solid block into a weak source for both.
    grid.set_block(
        source,
        RsBlock::Source {
            weak: 0,
            strong: 15,
        },
    );
    assert_eq!(grid.redstone_block(trapdoor), trapdoor_block(true, true));
    assert_eq!(grid.redstone_block(gate), gate_block(true, true));
    let mut sounds = grid.take_powerable_sounds();
    sounds.sort();
    assert_eq!(sounds, [(gate, true), (trapdoor, true)]);

    // Removing the strong source closes both halves of the circuit.
    grid.set_block(source, RsBlock::Air);
    assert_eq!(grid.redstone_block(trapdoor), trapdoor_block(false, false));
    assert_eq!(grid.redstone_block(gate), gate_block(false, false));
    let mut sounds = grid.take_powerable_sounds();
    sounds.sort();
    assert_eq!(sounds, [(gate, false), (trapdoor, false)]);
}

/// `NoteBlock.neighborChanged`: `POWERED` is the rising-edge latch — the
/// host's `playNote` fires once per edge, not per evaluation.
#[test]
fn note_block_fires_play_only_on_the_rising_edge() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    let mut grid = RedstoneSimGrid::default();
    let note = RsPos(0, 0, 0);
    let source = RsPos(0, 0, 1);
    let note_block = |powered| RsBlock::NoteBlock {
        instrument: NoteBlockInstrument::Harp,
        note: 5,
        powered,
    };
    grid.set_block(note, note_block(false));
    grid.set_block(
        source,
        RsBlock::Source {
            weak: 15,
            strong: 0,
        },
    );
    assert_eq!(grid.redstone_block(note), note_block(true));
    assert_eq!(grid.take_note_block_events(), [note]);

    // A held signal produces no further events, however often the cell is
    // re-evaluated.
    grid.set_block(RsPos(9, 0, 9), RsBlock::Solid);
    assert!(grid.take_note_block_events().is_empty());

    grid.set_block(source, RsBlock::Air);
    assert_eq!(grid.redstone_block(note), note_block(false));
    assert!(grid.take_note_block_events().is_empty());
    grid.set_block(
        source,
        RsBlock::Source {
            weak: 15,
            strong: 0,
        },
    );
    assert_eq!(grid.take_note_block_events(), [note]);
}

/// `TntBlock.neighborChanged`: a signal at the cell primes the entity and
/// removes the block — carried (weak) power counts the same as a direct
/// adjacent source, in the same pass.
#[test]
fn tnt_primes_on_carried_power_and_clears_its_cell() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    let mut grid = RedstoneSimGrid::default();
    let tnt = RsPos(0, 0, 0);
    let wire = RsPos(0, 0, -1);
    let source = RsPos(0, 0, -2);
    grid.set_block(
        tnt,
        RsBlock::Tnt { unstable: false },
    );
    grid.set_block(
        wire,
        RsBlock::Wire(RedStoneWireBlock {
            power: 0,
            connections: [
                RsWireConnection::None,
                RsWireConnection::None,
                RsWireConnection::Side,
                RsWireConnection::Side,
            ],
        }),
    );
    assert_eq!(grid.take_ignited_tnt(), []);
    grid.set_block(
        source,
        RsBlock::Source {
            weak: 15,
            strong: 0,
        },
    );
    assert_eq!(grid.take_ignited_tnt(), [tnt]);
    assert_eq!(grid.redstone_block(tnt), RsBlock::Air);
}

#[test]
fn hopper_inverts_neighbor_power_and_dispensers_trigger_on_edges() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    let mut grid = RedstoneSimGrid::default();
    let hopper = RsPos(0, 0, 1);
    let dropper = RsPos(2, 0, 0);
    let qc = RsPos(1, 1, 0);
    let hopper_input = RsPos(0, 0, 2);
    grid.set_block(
        ORIGIN,
        RsBlock::Dispenser {
            triggered: false,
            facing: RsDir::North,
        },
    );
    grid.set_block(
        dropper,
        RsBlock::Dropper {
            triggered: false,
            facing: RsDir::North,
        },
    );
    grid.set_block(
        hopper,
        RsBlock::Hopper {
            enabled: true,
            facing: RsDir::Down,
        },
    );
    grid.set_block(qc, RsBlock::RedstoneBlock);
    grid.set_block(hopper_input, RsBlock::RedstoneBlock);
    assert_eq!(
        grid.redstone_block(ORIGIN),
        RsBlock::Dispenser {
            triggered: true,
            facing: RsDir::North
        }
    );
    assert_eq!(
        grid.redstone_block(dropper),
        RsBlock::Dropper {
            triggered: true,
            facing: RsDir::North
        }
    );
    assert_eq!(
        grid.redstone_block(hopper),
        RsBlock::Hopper {
            enabled: false,
            facing: RsDir::Down
        }
    );
    grid.advance(3);
    assert!(grid.take_dispense_events().is_empty());
    grid.advance(1);
    assert_eq!(grid.take_dispense_events(), [ORIGIN, dropper]);
    grid.advance(10);
    assert!(grid.take_dispense_events().is_empty());

    grid.set_block(qc, RsBlock::Air);
    grid.set_block(hopper_input, RsBlock::Air);
    assert_eq!(
        grid.redstone_block(hopper),
        RsBlock::Hopper {
            enabled: true,
            facing: RsDir::Down
        }
    );
    assert_eq!(
        grid.redstone_block(ORIGIN),
        RsBlock::Dispenser {
            triggered: false,
            facing: RsDir::North
        }
    );
    grid.set_block(qc, RsBlock::RedstoneBlock);
    grid.set_block(qc, RsBlock::Air);
    grid.advance(4);
    assert_eq!(grid.take_dispense_events(), [ORIGIN, dropper]);
}

#[test]
fn scheduled_ticks_order_by_due_tick_priority_and_sequence() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    let mut grid = RedstoneSimGrid::default();
    let later = RsPos(0, 0, 0);
    let second = RsPos(1, 0, 0);
    let first = RsPos(2, 0, 0);
    let third = RsPos(3, 0, 0);
    let removed = RsPos(4, 0, 0);
    for pos in [later, second, first, third, removed] {
        grid.set_block(
            pos,
            RsBlock::Dispenser {
                triggered: false,
                facing: RsDir::North,
            },
        );
    }
    grid.schedule(later, 3, RsTickPriority::ExtremelyHigh);
    grid.schedule(second, 2, RsTickPriority::Normal);
    grid.schedule(removed, 1, RsTickPriority::Normal);
    grid.schedule(first, 2, RsTickPriority::High);
    grid.schedule(third, 2, RsTickPriority::Normal);
    grid.set_block(removed, RsBlock::Air);
    grid.set_block(
        removed,
        RsBlock::Dispenser {
            triggered: false,
            facing: RsDir::North,
        },
    );
    grid.advance(3);
    assert_eq!(grid.take_dispense_events(), [first, second, third, later]);
}
