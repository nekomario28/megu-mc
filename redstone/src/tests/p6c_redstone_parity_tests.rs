// SPDX-License-Identifier: LGPL-3.0-or-later

#[test]
fn p6c_parity_comparator_reads_analog_source_through_canonical_engine() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    // A host-provided analog source flows through
    // `container_analog_signal` -> `rs_comparator_signal` -> `evaluate`,
    // so a jukebox-like read lands on the canonical comparator tick.
    let mut grid = RedstoneSimGrid::default();
    let comp = RsPos(0, 0, 0);
    let rear = comp.relative(RsDir::West);
    grid.analog_sources.insert(
        rear,
        RsAnalogSource::Jukebox {
            song_output: Some(rs_jukebox_song_output("music_disc_11").unwrap()),
        },
    );
    grid.set_block(
        comp,
        RsBlock::Comparator(ComparatorBlock {
            facing: RsDir::East,
            mode: RsComparatorMode::Compare,
            powered: false,
            output: 0,
        }),
    );
    grid.advance(3);
    let RsBlock::Comparator(c) = grid.redstone_block(comp) else {
        panic!("comparator gone");
    };
    assert_eq!(c.output, 11);
    assert!(c.powered);
}

#[test]
fn p6c_parity_update_neighbour_for_output_signal_wakes_comparators() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    // `Level.updateNeighbourForOutputSignal`: a comparator beside the
    // changed cell and one hidden behind a solid conductor both get their
    // tick scheduled; a comparator beyond the conductor's reach is never
    // notified, so its own drift tick only lands two ticks later — past
    // the `advance(2)` window — and it still reads 0 here. The analog
    // cell only flips *after* placement so the settle passes leave every
    // comparator at output 0.
    let mut grid = RedstoneSimGrid::default();
    let source = RsPos(0, 0, 0);
    let adjacent = RsPos(0, 0, 1);
    let solid = RsPos(1, 0, 0);
    let through_solid = RsPos(2, 0, 0);
    let deep_solid = RsPos(3, 0, 0);
    let far = RsPos(4, 0, 0);
    // `adjacent` faces south so its rear input is `source`; the x-axis
    // comparators face east, reading west into the solid/deep cells.
    for (pos, facing) in [
        (adjacent, RsDir::South),
        (through_solid, RsDir::East),
        (far, RsDir::East),
    ] {
        grid.set_block(
            pos,
            RsBlock::Comparator(ComparatorBlock {
                facing,
                mode: RsComparatorMode::Compare,
                powered: false,
                output: 0,
            }),
        );
    }
    grid.set_block(solid, RsBlock::Solid);
    grid.set_block(deep_solid, RsBlock::Solid);
    grid.analog_sources.insert(
        source,
        RsAnalogSource::CopperBulb { lit: true },
    );
    let comparator_at = |grid: &RedstoneSimGrid, pos: RsPos| match grid.redstone_block(pos) {
        RsBlock::Comparator(c) => c.output,
        other => panic!("expected comparator at {pos:?}, got {other:?}"),
    };
    assert_eq!(comparator_at(&grid, adjacent), 0);
    assert_eq!(comparator_at(&grid, through_solid), 0);
    grid.update_neighbour_for_output_signal(source);
    grid.advance(2);
    assert_eq!(comparator_at(&grid, adjacent), 15);
    assert_eq!(comparator_at(&grid, through_solid), 15);
    assert_eq!(
        comparator_at(&grid, far),
        0,
        "a comparator three cells out is beyond the conductor reach"
    );
}

#[test]
fn p6c_parity_observer_pulses_when_sim_block_changes() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    // `set_block` -> `rs_notify_block_update` ->
    // `rs_observer_neighbor_update` -> `rs_run_tick`: the observer rides
    // the normal entry path instead of a direct helper call.
    let mut grid = RedstoneSimGrid::default();
    let obs = RsPos(0, 0, 0);
    grid.set_block(
        obs,
        RsBlock::Observer {
            facing: RsDir::East,
            powered: false,
        },
    );
    grid.set_block(RsPos(1, 0, 0), RsBlock::RedstoneBlock);
    grid.advance(1);
    assert_eq!(
        grid.redstone_block(obs),
        RsBlock::Observer {
            facing: RsDir::East,
            powered: false
        },
        "the pulse arrives two game ticks after the change"
    );
    grid.advance(1);
    assert_eq!(
        grid.redstone_block(obs),
        RsBlock::Observer {
            facing: RsDir::East,
            powered: true
        }
    );
    grid.advance(2);
    assert_eq!(
        grid.redstone_block(obs),
        RsBlock::Observer {
            facing: RsDir::East,
            powered: false
        },
        "two-game-tick pulse, like vanilla"
    );
}

#[test]
fn observer_neighbor_notifications_follow_vanilla_update_order() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    let mut grid = RedstoneSimGrid::default();
    let changed = RsPos(0, 0, 0);
    for dir in RS_NEIGHBOR_UPDATE_ORDER {
        grid.set_block(
            changed.relative(dir),
            RsBlock::Observer {
                facing: dir.opposite(),
                powered: false,
            },
        );
    }

    // Discard notifications caused while setting up the six observers.
    grid.ticks.clear();
    grid.pending.clear();
    grid.next_sequence = 0;
    rs_notify_block_update(&mut grid, changed);

    let mut scheduled: Vec<_> = grid
        .ticks
        .clone()
        .into_sorted_vec()
        .into_iter()
        .map(|Reverse((_, _, sequence, pos))| (sequence, pos))
        .collect();
    scheduled.sort_by_key(|(sequence, _)| *sequence);
    assert_eq!(
        scheduled
            .into_iter()
            .map(|(_, pos)| pos)
            .collect::<Vec<_>>(),
        RS_NEIGHBOR_UPDATE_ORDER.map(|dir| changed.relative(dir))
    );
}

#[test]
fn observer_notifies_downstream_before_scheduling_its_off_tick() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    let mut grid = RedstoneSimGrid::default();
    let source = RsPos(0, 0, 0);
    let downstream = RsPos(1, 0, 0);
    grid.set_block(
        source,
        RsBlock::Observer {
            facing: RsDir::East,
            powered: false,
        },
    );
    grid.set_block(
        downstream,
        RsBlock::Observer {
            facing: RsDir::West,
            powered: false,
        },
    );

    grid.ticks.clear();
    grid.pending.clear();
    grid.next_sequence = 0;
    grid.schedule(source, 1, RsTickPriority::Normal);
    grid.advance(1);

    assert_eq!(
        grid.redstone_block(source),
        RsBlock::Observer {
            facing: RsDir::East,
            powered: true,
        }
    );
    assert_eq!(grid.pending.get(&downstream), Some(&1));
    assert_eq!(grid.pending.get(&source), Some(&2));
    let mut same_tick_order: Vec<_> = grid
        .ticks
        .clone()
        .into_sorted_vec()
        .into_iter()
        .filter(|Reverse((due, _, _, _))| *due == 3)
        .map(|Reverse((_, _, sequence, pos))| (sequence, pos))
        .collect();
    same_tick_order.sort_by_key(|(sequence, _)| *sequence);
    assert_eq!(same_tick_order, [(1, downstream), (2, source)]);
}

#[test]
fn p6c_parity_target_hit_stores_power_and_ticks_off() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    // `rs_target_projectile_hit` writes the radial signal and queues the
    // off tick; `rs_run_tick` clears it — 8 ticks non-arrow, 20 for arrows.
    let mut grid = RedstoneSimGrid::default();
    let target = RsPos(0, 0, 0);
    grid.set_block(target, RsBlock::Target { power: 0 });
    rs_target_projectile_hit(&mut grid, target, [0.5, 0.0, 0.5], RsAxis::Y, false);
    assert_eq!(grid.redstone_block(target), RsBlock::Target { power: 15 });
    grid.advance(8);
    assert_eq!(grid.redstone_block(target), RsBlock::Target { power: 0 });

    rs_target_projectile_hit(&mut grid, target, [0.5, 0.5, 0.0], RsAxis::Z, true);
    assert_eq!(grid.redstone_block(target), RsBlock::Target { power: 15 });
    grid.advance(8);
    assert_eq!(
        grid.redstone_block(target),
        RsBlock::Target { power: 15 },
        "arrows hold the 20-game-tick pulse"
    );
    grid.advance(12);
    assert_eq!(grid.redstone_block(target), RsBlock::Target { power: 0 });
}

#[test]
fn p6c_parity_piston_extends_pushes_and_retracts_through_engine() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    // `set_block` powers the piston -> `rs_update_device` queues the
    // block event -> `rs_run_tick` -> `rs_piston_apply` ->
    // `rs_piston_resolve` -> `apply_piston_plan`. The piston flag only
    // flips when the cells actually moved.
    let mut grid = RedstoneSimGrid::default();
    let piston = RsPos(0, 0, 0);
    grid.set_block(
        piston,
        RsBlock::Piston {
            sticky: false,
            facing: RsDir::East,
            extended: false,
        },
    );
    grid.set_block(RsPos(1, 0, 0), RsBlock::Solid);
    grid.set_block(RsPos(0, 0, 1), RsBlock::RedstoneBlock);
    grid.advance(0);
    assert_eq!(
        grid.redstone_block(piston),
        RsBlock::Piston {
            sticky: false,
            facing: RsDir::East,
            extended: true
        }
    );
    assert_eq!(grid.redstone_block(RsPos(1, 0, 0)), RsBlock::Air);
    assert_eq!(grid.redstone_block(RsPos(2, 0, 0)), RsBlock::Solid);

    // Unpower: a non-sticky piston retracts the head but leaves the
    // pushed block where it landed.
    grid.set_block(RsPos(0, 0, 1), RsBlock::Air);
    grid.advance(0);
    assert_eq!(
        grid.redstone_block(piston),
        RsBlock::Piston {
            sticky: false,
            facing: RsDir::East,
            extended: false
        }
    );
    assert_eq!(grid.redstone_block(RsPos(2, 0, 0)), RsBlock::Solid);
}

#[test]
fn p6c_parity_sticky_piston_pulls_pushed_block_back() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    let mut grid = RedstoneSimGrid::default();
    let piston = RsPos(0, 0, 0);
    grid.set_block(
        piston,
        RsBlock::Piston {
            sticky: true,
            facing: RsDir::East,
            extended: false,
        },
    );
    grid.set_block(RsPos(1, 0, 0), RsBlock::Solid);
    grid.set_block(RsPos(0, 0, 1), RsBlock::RedstoneBlock);
    grid.advance(0);
    assert_eq!(grid.redstone_block(RsPos(2, 0, 0)), RsBlock::Solid);
    // The pushed block is a `moving_piston` flight until `dsy` lands it
    // on the third tick after creation — a retraction while it is still
    // in flight would fire event 2 (drop) instead of pulling, so the
    // pull path needs the extension to fully land first.
    grid.advance(3);
    grid.set_block(RsPos(0, 0, 1), RsBlock::Air);
    grid.advance(0);
    // The retract resolver pulls the block from face+2 back onto the head
    // cell — the engine's `to_move` plan, applied by the sim hook.
    assert_eq!(grid.redstone_block(RsPos(1, 0, 0)), RsBlock::Solid);
    assert_eq!(grid.redstone_block(RsPos(2, 0, 0)), RsBlock::Air);
}

#[cfg(megu_vanilla_data)]
#[test]
fn p6c_parity_sensors_route_through_canonical_engine() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    // Daylight detector: `rs_update_device` -> `rs_daylight_eval` ->
    // `rs_daylight_detector_signal`, rescheduling its own 1-tick refresh.
    let mut grid = RedstoneSimGrid::default();
    let day = RsPos(0, 0, 0);
    grid.daylight_envs.insert(day, (15, 6_000, false, false));
    grid.set_block(
        day,
        RsBlock::DaylightDetector {
            inverted: false,
            power: 0,
        },
    );
    grid.advance(1);
    let RsBlock::DaylightDetector { power, .. } = grid.redstone_block(day) else {
        panic!("daylight detector gone");
    };
    assert_eq!(power, 15, "noon with full sky reads 15 through the engine");

    // Sculk sensor: `sculk_vibration` -> `rs_sculk_sensor_evaluate` ->
    // phase Active, then `rs_run_tick` walks Active -> Cooldown ->
    // Inactive on the canonical delays.
    let sculk = RsPos(4, 0, 0);
    grid.vibrations.insert(
        sculk,
        RsSculkVibration {
            event: "block_place".into(),
            distance: 2.0,
            wool_occluded: false,
            emitter_no_physics: false,
        },
    );
    grid.set_block(
        sculk,
        RsBlock::SculkSensor {
            calibrated: false,
            facing: RsDir::North,
            phase: RsSculkPhase::Inactive,
            power: 0,
            waterlogged: false,
        },
    );
    grid.advance(0);
    match grid.redstone_block(sculk) {
        RsBlock::SculkSensor {
            phase: RsSculkPhase::Active,
            power,
            ..
        } => assert!(power > 0),
        other => panic!("sculk sensor should activate, got {other:?}"),
    }
    grid.vibrations.remove(&sculk);
    grid.advance(30);
    match grid.redstone_block(sculk) {
        RsBlock::SculkSensor {
            phase: RsSculkPhase::Cooldown,
            ..
        } => {}
        other => panic!("sculk sensor should cool down, got {other:?}"),
    }
    grid.advance(10);
    match grid.redstone_block(sculk) {
        RsBlock::SculkSensor {
            phase: RsSculkPhase::Inactive,
            ..
        } => {}
        other => panic!("sculk sensor should settle inactive, got {other:?}"),
    }

    // Tripwire hook: `tripwire_line` -> `rs_tripwire_hook_update` writes
    // the cells and the hook flags.
    let hook = RsPos(8, 0, 0);
    grid.tripwire_lines.insert(
        hook,
        RsTripwireResult {
            attached: true,
            powered: true,
            wire_count: 2,
            wires: vec![
                RsTripwireWireResult {
                    attached: true,
                    powered: true,
                },
                RsTripwireWireResult {
                    attached: true,
                    powered: true,
                },
            ],
        },
    );
    grid.set_block(
        hook,
        RsBlock::TripwireHook {
            facing: RsDir::East,
            attached: false,
            powered: false,
        },
    );
    grid.advance(0);
    assert_eq!(
        grid.redstone_block(hook),
        RsBlock::TripwireHook {
            facing: RsDir::East,
            attached: true,
            powered: true
        }
    );
    assert_eq!(
        grid.tripwire_cells.get(&RsPos(9, 0, 0)),
        Some(&RsTripwireWireResult {
            attached: true,
            powered: true
        })
    );
    assert_eq!(
        grid.tripwire_cells.get(&RsPos(10, 0, 0)),
        Some(&RsTripwireWireResult {
            attached: true,
            powered: true
        })
    );
}

#[test]
fn bedrock_dust_connects_to_observer_on_every_side() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    // Vanilla Java 1.21.1 `RedStoneWireBlock.shouldConnectTo`: an observer
    // connects dust only when `dir == observer.facing` (dust behind the
    // observer's output face), never on its watched front or side faces.
    let mut grid = RedstoneSimGrid::default();
    grid.set_block(
        RsPos(0, 0, 0),
        RsBlock::Observer {
            facing: RsDir::East,
            powered: false,
        },
    );
    for (pos, dir, expected) in [
        (RsPos(1, 0, 0), RsDir::West, RsWireConnection::None),
        (RsPos(-1, 0, 0), RsDir::East, RsWireConnection::Side),
        (RsPos(0, 0, 1), RsDir::North, RsWireConnection::None),
        (RsPos(0, 0, -1), RsDir::South, RsWireConnection::None),
    ] {
        assert_eq!(
            rs_wire_connection(&grid, pos, dir),
            expected,
            "dust at {pos:?} observer connection mismatch"
        );
    }
    // The observer still emits only out its back (opposite `facing`).
    assert_eq!(
        RsBlock::Observer {
            facing: RsDir::East,
            powered: true
        }
        .weak_signal(RsDir::West),
        15
    );
    assert_eq!(
        RsBlock::Observer {
            facing: RsDir::East,
            powered: true
        }
        .weak_signal(RsDir::East),
        0
    );
}

#[test]
fn bedrock_sticky_piston_one_tick_pulse_drops_block() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    // The classic sticky-piston pulse: power for a single game tick and
    // the pushed block is left at its destination — the mid-flight
    // `moving_piston` check fires event 2 (drop), not a pull.
    let mut grid = RedstoneSimGrid::default();
    let piston = RsPos(0, 0, 0);
    grid.set_block(
        piston,
        RsBlock::Piston {
            sticky: true,
            facing: RsDir::East,
            extended: false,
        },
    );
    grid.set_block(RsPos(1, 0, 0), RsBlock::Solid);
    grid.set_block(RsPos(0, 0, 1), RsBlock::RedstoneBlock);
    grid.advance(0);
    assert_eq!(
        grid.redstone_block(piston),
        RsBlock::Piston {
            sticky: true,
            facing: RsDir::East,
            extended: true
        }
    );
    assert_eq!(grid.redstone_block(RsPos(2, 0, 0)), RsBlock::Solid);

    // One game tick later the extension is still in flight (progress
    // 0.5 / ticked this tick): unpowering now must drop, not pull.
    grid.advance(1);
    grid.set_block(RsPos(0, 0, 1), RsBlock::Air);
    grid.advance(0);
    assert_eq!(
        grid.redstone_block(piston),
        RsBlock::Piston {
            sticky: true,
            facing: RsDir::East,
            extended: false
        }
    );
    assert_eq!(
        grid.redstone_block(RsPos(2, 0, 0)),
        RsBlock::Solid,
        "the 1-tick pulse leaves the pushed block at its destination"
    );
    assert_eq!(grid.redstone_block(RsPos(1, 0, 0)), RsBlock::Air);
    // And the drop consumed the mid-flight marker: nothing lingers.
    assert!(grid.moving_pistons.is_empty());
}

#[test]
fn bedrock_sticky_piston_zero_tick_pulse_also_drops() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    // Powered and unpowered within the same game tick — the strongest
    // form of the same bedrock rule (progress < 0.5).
    let mut grid = RedstoneSimGrid::default();
    let piston = RsPos(0, 0, 0);
    grid.set_block(
        piston,
        RsBlock::Piston {
            sticky: true,
            facing: RsDir::East,
            extended: false,
        },
    );
    grid.set_block(RsPos(1, 0, 0), RsBlock::Solid);
    grid.set_block(RsPos(0, 0, 1), RsBlock::RedstoneBlock);
    grid.advance(0);
    grid.set_block(RsPos(0, 0, 1), RsBlock::Air);
    grid.advance(0);
    assert_eq!(grid.redstone_block(RsPos(2, 0, 0)), RsBlock::Solid);
    assert_eq!(grid.redstone_block(RsPos(1, 0, 0)), RsBlock::Air);
    assert!(grid.moving_pistons.is_empty());
}

#[test]
fn bedrock_piston_thirteen_block_line_refuses_to_extend() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    // `PistonBaseBlock#MAX_PUSH` end-to-end: a powered piston facing a
    // 13-block line stays retracted — the resolver fails and `extended`
    // never flips. At exactly 12 it extends and moves the whole line.
    let mut grid = RedstoneSimGrid::default();
    let piston = RsPos(0, 0, 0);
    grid.set_block(
        piston,
        RsBlock::Piston {
            sticky: false,
            facing: RsDir::East,
            extended: false,
        },
    );
    for x in 1..=13 {
        grid.set_block(RsPos(x, 0, 0), RsBlock::Solid);
    }
    grid.set_block(RsPos(0, 0, 1), RsBlock::RedstoneBlock);
    grid.advance(0);
    assert_eq!(
        grid.redstone_block(piston),
        RsBlock::Piston {
            sticky: false,
            facing: RsDir::East,
            extended: false
        },
        "13 blocks must refuse the block event"
    );
    // Nothing moved either.
    for x in 1..=13 {
        assert_eq!(grid.redstone_block(RsPos(x, 0, 0)), RsBlock::Solid);
    }

    grid.set_block(RsPos(13, 0, 0), RsBlock::Air);
    grid.advance(0);
    assert_eq!(
        grid.redstone_block(piston),
        RsBlock::Piston {
            sticky: false,
            facing: RsDir::East,
            extended: true
        },
        "12 blocks is exactly the vanilla push cap"
    );
    assert_eq!(grid.redstone_block(RsPos(13, 0, 0)), RsBlock::Solid);
}

#[test]
fn trapped_chest_emits_weak_all_sides_and_strong_below_signal() {
    let closed = RsBlock::TrappedChest { power: 0 };
    assert!(closed.is_signal_source());
    for dir in RsDir::ALL {
        assert_eq!(closed.weak_signal(dir), 0);
        assert_eq!(closed.direct_signal(dir), 0);
    }

    let open_one = RsBlock::TrappedChest { power: 1 };
    for dir in RsDir::ALL {
        assert_eq!(open_one.weak_signal(dir), 1);
        assert_eq!(
            open_one.direct_signal(dir),
            if dir == RsDir::Down { 1 } else { 0 }
        );
    }

    let clamped = RsBlock::TrappedChest { power: 22 };
    assert_eq!(clamped.weak_signal(RsDir::East), 15);
    assert_eq!(clamped.direct_signal(RsDir::Down), 15);
    assert_eq!(clamped.direct_signal(RsDir::East), 0);
}
