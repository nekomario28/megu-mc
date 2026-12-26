// SPDX-License-Identifier: LGPL-3.0-or-later

#[cfg(megu_vanilla_data)]
struct MemoryWorld<'a> {
    reg: &'a BReg,
    states: BTreeMap<RsPos, u32>,
    comparator_outputs: BTreeMap<RsPos, u8>,
    analog: BTreeMap<RsPos, u8>,
    item_frames: BTreeMap<RsPos, (RsDir, u8)>,
    daylight: BTreeMap<RsPos, (u8, i64, bool, bool)>,
    entities: Vec<RsContactEntity>,
    vibrations: BTreeMap<RsPos, RsSculkVibration>,
    dispensed: Vec<RsPos>,
    updates: VecDeque<RsPos>,
    pending: Vec<(u64, RsWorldTick)>,
    moving_pistons: BTreeMap<RsPos, RsMovingPistonBe>,
    /// `playSound` events the powerable families queued — `(pos, name)`.
    sounds: Vec<(RsPos, String)>,
    /// Cells a `TntBlock` signal primed this world.
    tnt: Vec<RsPos>,
    /// `playNote` rising-edge events.
    note_blocks: Vec<RsPos>,
    /// `(pos, pre-push state)` of every `PushReaction.DESTROY` cell the
    /// adapter ran through `piston_destroy` — the live host turns the
    /// same hook into `dropResources` + the 2001 break effect.
    piston_destroyed: Vec<(RsPos, u32)>,
    /// `(pos, action, param)` of every `blockEvent` the host would have
    /// broadcast — pins that production reaches the 0x08 wire path.
    piston_events: Vec<(RsPos, u8, u8)>,
    now: u64,
}

#[cfg(megu_vanilla_data)]
impl<'a> MemoryWorld<'a> {
    fn new(reg: &'a BReg) -> Self {
        Self {
            reg,
            states: BTreeMap::new(),
            comparator_outputs: BTreeMap::new(),
            analog: BTreeMap::new(),
            item_frames: BTreeMap::new(),
            daylight: BTreeMap::new(),
            entities: Vec::new(),
            vibrations: BTreeMap::new(),
            dispensed: Vec::new(),
            updates: VecDeque::new(),
            pending: Vec::new(),
            moving_pistons: BTreeMap::new(),
            sounds: Vec::new(),
            tnt: Vec::new(),
            note_blocks: Vec::new(),
            piston_destroyed: Vec::new(),
            piston_events: Vec::new(),
            now: 0,
        }
    }

    fn drain_updates(&mut self, torches: &mut BTreeMap<RsPos, RsTorchHistory>) {
        while let Some(pos) = self.updates.pop_front() {
            RedstoneWorldAdapter::new(self.reg, self, torches).neighbor_changed(pos);
        }
    }

    /// `PistonMovingBlockEntity.tick`: `progress += 0.5` per game tick;
    /// once it reaches 1.0 the entity writes
    /// `updateFromNeighbourShapes(movedState)` at its cell and is removed.
    fn tick_moving_pistons(&mut self) {
        let now = self.now;
        let mut landed = Vec::new();
        self.moving_pistons.retain(|pos, be| {
            if be.last_ticked < now {
                let before = be.progress;
                let elapsed = now - be.last_ticked;
                be.progress = (be.progress + 0.5 * elapsed as f32).min(1.0);
                be.progress_o = (before + 0.5 * (elapsed - 1) as f32).min(1.0);
                be.last_ticked = now;
            }
            // `dsy.tick` lands when `progressO` — the progress held at the
            // start of this tick — is already 1.0, so a cell created at t
            // lands at t + 3, not t + 2. Checking after the catch-up keeps
            // a compressed `advance` honest: an entity whose landing tick
            // fell inside the elapsed window lands now, not one call late.
            if be.progress_o >= 1.0 {
                landed.push((*pos, *be));
                return false;
            }
            true
        });
        for (pos, be) in landed {
            if self.reg.name_of(self.state_at(pos)) != "minecraft:moving_piston" {
                continue;
            }
            let landed_state = moving_piston_landing(self.reg, &be);
            self.apply_redstone_change(pos, landed_state, None);
        }
    }

    fn advance(&mut self, to: u64, torches: &mut BTreeMap<RsPos, RsTorchHistory>) {
        assert!(to >= self.now);
        while let Some((index, &(due, tick))) = self
            .pending
            .iter()
            .enumerate()
            .filter(|&(_, &(due, _))| due <= to)
            .min_by_key(|&(index, &(due, tick))| (due, tick.priority, index))
        {
            self.pending.remove(index);
            self.now = due;
            RedstoneWorldAdapter::new(self.reg, self, torches).run_scheduled_tick(
                tick.pos,
                tick.block_id,
                due,
            );
            self.drain_updates(torches);
            self.tick_moving_pistons();
        }
        self.now = to;
        self.tick_moving_pistons();
    }
}

#[cfg(megu_vanilla_data)]
impl RedstoneBlockWorld for MemoryWorld<'_> {
    fn state_at(&self, pos: RsPos) -> u32 {
        self.states
            .get(&pos)
            .copied()
            .unwrap_or_else(|| self.reg.state_of("air", None))
    }

    fn is_redstone_conductor(&self, pos: RsPos) -> bool {
        self.reg.is_redstone_conductor(self.state_at(pos))
    }

    fn comparator_output(&self, pos: RsPos) -> u8 {
        self.comparator_outputs.get(&pos).copied().unwrap_or(0)
    }

    fn analog_signal(&self, pos: RsPos) -> Option<u8> {
        self.analog.get(&pos).copied()
    }

    fn item_frame_signal(&self, pos: RsPos, facing: RsDir) -> Option<u8> {
        let &(direction, signal) = self.item_frames.get(&pos)?;
        (direction == facing).then_some(signal)
    }

    fn daylight_env(&self, pos: RsPos) -> Option<(u8, i64, bool, bool)> {
        self.daylight.get(&pos).copied()
    }

    fn entity_intersects(&self, pos: RsPos) -> bool {
        let cell = RsAabb {
            min: [f64::from(pos.0), f64::from(pos.1), f64::from(pos.2)],
            max: [
                f64::from(pos.0) + 1.0,
                f64::from(pos.1) + 1.0,
                f64::from(pos.2) + 1.0,
            ],
        };
        rs_tripwire_entity_intersects(cell, &self.entities)
    }

    fn sculk_vibration(&self, pos: RsPos) -> Option<RsSculkVibration> {
        self.vibrations.get(&pos).cloned()
    }

    fn apply_redstone_change(&mut self, pos: RsPos, state: u32, comparator_output: Option<u8>) {
        self.states.insert(pos, state);
        if let Some(output) = comparator_output {
            self.comparator_outputs.insert(pos, output);
        }
        self.updates.extend(RsDir::ALL.map(|dir| pos.relative(dir)));
    }

    fn schedule_redstone_tick(&mut self, tick: RsWorldTick) {
        if !self
            .pending
            .iter()
            .any(|&(_, queued)| (queued.pos, queued.block_id) == (tick.pos, tick.block_id))
        {
            self.pending.push((self.now + tick.delay, tick));
        }
    }

    fn dispense_redstone(&mut self, pos: RsPos) {
        self.dispensed.push(pos);
    }

    fn queue_world_sound(&mut self, pos: RsPos, name: &str) {
        self.sounds.push((pos, name.to_string()));
    }

    fn play_note_block(&mut self, pos: RsPos) {
        self.note_blocks.push(pos);
    }

    fn ignite_tnt_cell(&mut self, pos: RsPos) {
        self.tnt.push(pos);
    }

    fn moving_piston_at(&self, pos: RsPos, now: u64) -> Option<RsMovingPiston> {
        // Lazy `PistonMovingBlockEntity.tick` catch-up: `&self` cannot
        // persist the advance, so recompute from the stored marker each
        // read — idempotent because the stored values never move. The
        // projection reports `progressO` (`getProgress(0)`), the value
        // `progress` held one game tick ago.
        let be = *self.moving_pistons.get(&pos)?;
        let mut progress_o = be.progress_o;
        let mut last_ticked = be.last_ticked;
        if last_ticked < now {
            let elapsed = now - last_ticked;
            progress_o = (be.progress + 0.5 * (elapsed - 1) as f32).min(1.0);
            last_ticked = now;
        }
        // `dsy` is gone once `progressO` reaches 1.0 — it lands on that
        // tick — so a matured record projects as absent even before
        // `tick_moving_pistons` physically removes it.
        if progress_o >= 1.0 {
            return None;
        }
        Some(RsMovingPiston {
            progress: progress_o,
            last_ticked,
            direction: be.direction,
            extending: be.extending,
        })
    }

    fn mark_moving_piston(&mut self, pos: RsPos, be: RsMovingPistonBe) {
        self.moving_pistons
            .retain(|_, m| be.last_ticked.saturating_sub(m.last_ticked) < 4);
        self.moving_pistons.insert(pos, be);
    }

    fn take_moving_piston(&mut self, pos: RsPos) -> Option<RsMovingPistonBe> {
        self.moving_pistons.remove(&pos)
    }

    fn piston_destroy(&mut self, pos: RsPos, state: u32) {
        self.piston_destroyed.push((pos, state));
    }

    fn piston_event(&mut self, pos: RsPos, action: u8, param: u8) {
        self.piston_events.push((pos, action, param));
    }
}

#[cfg(megu_vanilla_data)]
impl RsWorldDim for MemoryWorld<'_> {}

#[test]
#[cfg(megu_vanilla_data)]
fn lever_wire_repeater_lamp_writes_vanilla_ids_at_the_due_ticks() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    let mut world = MemoryWorld::new(reg);
    let mut torches = BTreeMap::new();
    let [lever, wire, repeater, lamp] = [0, 1, 2, 3].map(|x| RsPos(x, 0, 0));
    let lever_id =
        |powered| registered(reg, "lever", &[("face", "floor"), ("powered", powered)]);
    let wire_id = |power| {
        registered(
            reg,
            "redstone_wire",
            &[
                ("east", "side"),
                ("west", "side"),
                ("north", "none"),
                ("south", "none"),
                ("power", power),
            ],
        )
    };
    let repeater_id = |powered| {
        registered(
            reg,
            "repeater",
            &[
                ("facing", "west"),
                ("delay", "3"),
                ("locked", "false"),
                ("powered", powered),
            ],
        )
    };
    let lamp_id = |lit| registered(reg, "redstone_lamp", &[("lit", lit)]);
    for (pos, initial) in [
        (lever, lever_id("false")),
        (wire, registered(reg, "redstone_wire", &[])),
        (repeater, repeater_id("false")),
        (lamp, lamp_id("false")),
    ] {
        world.states.insert(pos, initial);
        world
            .states
            .insert(pos.relative(RsDir::Down), registered(reg, "stone", &[]));
    }
    RedstoneWorldAdapter::new(reg, &mut world, &mut torches).refresh_wire_shape(wire);
    world.drain_updates(&mut torches);
    assert_eq!(world.state_at(wire), wire_id("0"));
    assert!(world.pending.is_empty());

    world.apply_redstone_change(lever, lever_id("true"), None);
    world.drain_updates(&mut torches);
    assert_eq!(world.state_at(lever), lever_id("true"));
    assert_eq!(world.state_at(wire), wire_id("15"));
    let repeat = RsWorldTick {
        pos: repeater,
        block_id: reg.block_id_of(repeater_id("false")).unwrap() as u32,
        delay: 6,
        priority: RsTickPriority::High,
    };
    assert_eq!(world.pending, [(6, repeat)]);
    world.advance(5, &mut torches);
    assert_eq!(world.state_at(repeater), repeater_id("false"));
    assert_eq!(world.state_at(lamp), lamp_id("false"));
    world.advance(6, &mut torches);
    assert_eq!(world.state_at(repeater), repeater_id("true"));
    assert_eq!(world.state_at(lamp), lamp_id("true"));
    assert!(world.pending.is_empty());

    world.apply_redstone_change(lever, lever_id("false"), None);
    world.drain_updates(&mut torches);
    assert_eq!(world.state_at(wire), wire_id("0"));
    assert_eq!(
        world.pending,
        [(
            12,
            RsWorldTick {
                priority: RsTickPriority::VeryHigh,
                ..repeat
            }
        )]
    );
    world.advance(12, &mut torches);
    assert_eq!(world.state_at(repeater), repeater_id("false"));
    assert_eq!(
        world.pending,
        [(
            16,
            RsWorldTick {
                pos: lamp,
                block_id: reg.block_id_of(lamp_id("true")).unwrap() as u32,
                delay: 4,
                priority: RsTickPriority::Normal,
            }
        )]
    );
    world.advance(15, &mut torches);
    assert_eq!(world.state_at(lamp), lamp_id("true"));
    world.advance(16, &mut torches);
    assert_eq!(world.state_at(lamp), lamp_id("false"));
    assert!(world.pending.is_empty());
}

/// Production-path wiring for the powerable families: a lever powers the
/// conductor it mounts on, the conductor's weak emission reaches the door,
/// and the engine walks both halves to real `iron_door` state ids with the
/// BlockSetType sound from the extracted facts table.
#[test]
#[cfg(megu_vanilla_data)]
fn iron_door_opens_on_conductor_weak_power_with_facts_driven_sound() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    let mut world = MemoryWorld::new(reg);
    let mut torches = BTreeMap::new();
    let lower = RsPos(4, 0, 0);
    let upper = RsPos(4, 1, 0);
    let conductor = RsPos(4, 0, -1);
    let lever = RsPos(4, 1, -1);
    let door_id = |half, open, powered| {
        registered(
            reg,
            "iron_door",
            &[
                ("facing", "north"),
                ("half", half),
                ("hinge", "left"),
                ("open", open),
                ("powered", powered),
            ],
        )
    };
    world.states.insert(lower, door_id("lower", "false", "false"));
    world.states.insert(upper, door_id("upper", "false", "false"));
    world.states.insert(conductor, registered(reg, "stone", &[]));
    let lever_on = registered(reg, "lever", &[("face", "floor"), ("powered", "true")]);
    world.states.insert(lever, lever_on);

    // The lever appearing is the block change; draining the queued
    // neighbour updates is the live `live_block_changed` path.
    world.apply_redstone_change(lever, lever_on, None);
    world.drain_updates(&mut torches);
    assert_eq!(world.state_at(lower), door_id("lower", "true", "true"));
    assert_eq!(world.state_at(upper), door_id("upper", "true", "true"));

    if crate::block_behaviour_facts_test_ready() {
        // Syncing the paired half in `rs_update_device` mirrors `DoorBlock.updateShape`,
        // so the door emits a single open sound per flip instead of one per half.
        assert_eq!(
            world.sounds,
            [(upper, "block.iron_door.open".to_string())]
        );
    }

    let lever_off = registered(reg, "lever", &[("face", "floor"), ("powered", "false")]);
    world.apply_redstone_change(lever, lever_off, None);
    world.drain_updates(&mut torches);
    assert_eq!(world.state_at(lower), door_id("lower", "false", "false"));
    assert_eq!(world.state_at(upper), door_id("upper", "false", "false"));
}

/// `TntBlock.neighborChanged` through the real state ids: a powered lever
/// next to `tnt` primes the entity queue and leaves the cell as air.
#[test]
#[cfg(megu_vanilla_data)]
fn tnt_primes_from_adjacent_power_and_leaves_air() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    let mut world = MemoryWorld::new(reg);
    let mut torches = BTreeMap::new();
    let tnt = RsPos(0, 0, 0);
    let lever = RsPos(0, 0, -1);
    world.states.insert(tnt, registered(reg, "tnt", &[]));
    let lever_on = registered(reg, "lever", &[("face", "wall"), ("powered", "true"), ("facing", "north")]);
    world.states.insert(lever, lever_on);
    world.apply_redstone_change(lever, lever_on, None);
    world.drain_updates(&mut torches);
    assert_eq!(world.tnt, [tnt]);
    assert!(reg.is_air(world.state_at(tnt)));
}

/// `NoteBlock.neighborChanged` on real state ids: the rising edge writes
/// `powered=true` and queues exactly one play event.
#[test]
#[cfg(megu_vanilla_data)]
fn note_block_latches_powered_and_queues_one_play_per_edge() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    let mut world = MemoryWorld::new(reg);
    let mut torches = BTreeMap::new();
    let note = RsPos(0, 0, 0);
    let lever = RsPos(0, 0, -1);
    let note_id = |powered| {
        registered(
            reg,
            "note_block",
            &[("instrument", "harp"), ("note", "5"), ("powered", powered)],
        )
    };
    world.states.insert(note, note_id("false"));
    let lever_on = registered(reg, "lever", &[("face", "wall"), ("powered", "true"), ("facing", "north")]);
    let lever_off = registered(reg, "lever", &[("face", "wall"), ("powered", "false"), ("facing", "north")]);

    world.states.insert(lever, lever_on);
    world.apply_redstone_change(lever, lever_on, None);
    world.drain_updates(&mut torches);
    assert_eq!(world.state_at(note), note_id("true"));
    assert_eq!(world.note_blocks, [note]);

    world.apply_redstone_change(lever, lever_off, None);
    world.drain_updates(&mut torches);
    assert_eq!(world.state_at(note), note_id("false"));
    assert_eq!(world.note_blocks.len(), 1, "no replay on the falling edge");
}

/// `BellBlock.neighborChanged`: `POWERED` is the rising-edge latch — the
/// bell rings once on rising edge with its facing direction and clears
/// `POWERED` silently on the falling edge.
#[test]
fn bell_rings_only_on_rising_edge() {
    let _guard = crate::world_guard();

    let mut grid = RedstoneSimGrid::default();
    let bell = RsPos(0, 0, 0);
    let source = RsPos(-1, 0, 0);
    let bell_block = |powered| RsBlock::Bell {
        attachment: RsBellAttachment::Floor,
        facing: RsDir::North,
        powered,
    };
    grid.set_block(bell, bell_block(false));
    grid.set_block(source, RsBlock::RedstoneBlock);
    assert_eq!(grid.redstone_block(bell), bell_block(true));
    assert_eq!(grid.take_bell_rings(), [(bell, RsDir::North)]);

    // A held signal must not re-ring the bell.
    grid.set_block(RsPos(9, 0, 9), RsBlock::Solid);
    assert!(grid.take_bell_rings().is_empty());

    // Falling edge clears `powered` without ringing.
    grid.set_block(source, RsBlock::Air);
    assert_eq!(grid.redstone_block(bell), bell_block(false));
    assert!(grid.take_bell_rings().is_empty());

    // Next rising edge rings again.
    grid.set_block(source, RsBlock::RedstoneBlock);
    assert_eq!(grid.redstone_block(bell), bell_block(true));
    assert_eq!(grid.take_bell_rings(), [(bell, RsDir::North)]);
}

/// `BellBlock.neighborChanged` on real registry states: placing an adjacent
/// `redstone_block` flips `powered=true`, emits `S2C_BLOCK_EVENT` action=1
/// with `facing.get3DDataValue()`, and queues `block.bell.use`.
#[test]
#[cfg(megu_vanilla_data)]
fn bell_latches_powered_and_emits_ring_event_on_real_states() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    let mut world = MemoryWorld::new(reg);
    let mut torches = BTreeMap::new();
    let bell = RsPos(5, 0, 7);
    let source = RsPos(4, 0, 7);
    let bell_id = |powered| {
        registered(
            reg,
            "bell",
            &[
                ("attachment", "floor"),
                ("facing", "north"),
                ("powered", powered),
            ],
        )
    };
    let redstone_block = registered(reg, "redstone_block", &[]);
    let air = registered(reg, "air", &[]);

    world.states.insert(bell, bell_id("false"));
    world.apply_redstone_change(source, redstone_block, None);
    world.drain_updates(&mut torches);
    assert_eq!(world.state_at(bell), bell_id("true"));
    assert_eq!(world.piston_events, [(bell, 1, RsDir::North as u8)]);
    assert_eq!(world.sounds, [(bell, "block.bell.use".to_string())]);

    world.apply_redstone_change(source, air, None);
    world.drain_updates(&mut torches);
    assert_eq!(world.state_at(bell), bell_id("false"));
    assert_eq!(
        world.piston_events.len(),
        1,
        "falling edge must not re-ring the bell"
    );
}

/// `PoweredRailBlock.updateState` on real registry states: a `redstone_block`
/// beneath a `powered_rail` lights it and propagates along up to 8 collinear
/// powered rails, stopping at distance 9 and never crossing into activator
/// rails or perpendicular rails.
#[test]
#[cfg(megu_vanilla_data)]
fn powered_rail_lights_from_redstone_block_below_and_chains_up_to_eight() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    let mut world = MemoryWorld::new(reg);
    let mut torches = BTreeMap::new();
    let rail_state = |name, shape, powered| {
        registered(
            reg,
            name,
            &[
                ("shape", shape),
                ("powered", powered),
                ("waterlogged", "false"),
            ],
        )
    };
    let redstone_block = registered(reg, "redstone_block", &[]);
    let air = registered(reg, "air", &[]);

    // Place 10 collinear east-west powered rails at x=0..=9, plus an
    // activator rail at x=-1 to verify type isolation.
    for x in 0..=9 {
        world.states.insert(
            RsPos(x, 1, 0),
            rail_state("powered_rail", "east_west", "false"),
        );
    }
    world.states.insert(
        RsPos(-1, 1, 0),
        rail_state("activator_rail", "east_west", "false"),
    );

    // Place a redstone_block directly beneath x=0.
    world.apply_redstone_change(RsPos(0, 0, 0), redstone_block, None);
    world.drain_updates(&mut torches);

    for x in 0..=8 {
        assert_eq!(
            world.state_at(RsPos(x, 1, 0)),
            rail_state("powered_rail", "east_west", "true"),
            "powered_rail at x={x} must be lit"
        );
    }
    assert_eq!(
        world.state_at(RsPos(9, 1, 0)),
        rail_state("powered_rail", "east_west", "false"),
        "powered_rail beyond distance 8 must remain unpowered"
    );
    assert_eq!(
        world.state_at(RsPos(-1, 1, 0)),
        rail_state("activator_rail", "east_west", "false"),
        "powered_rail signal must not cross into activator_rail"
    );

    // Removing the redstone_block unpowers the entire chain.
    world.apply_redstone_change(RsPos(0, 0, 0), air, None);
    world.drain_updates(&mut torches);
    for x in 0..=8 {
        assert_eq!(
            world.state_at(RsPos(x, 1, 0)),
            rail_state("powered_rail", "east_west", "false"),
            "powered_rail at x={x} must turn off when source is removed"
        );
    }
}

/// A vanilla wooden trapdoor takes its `BlockSetType` sound names from
/// the extracted facts rather than a hand table.
#[test]
#[cfg(megu_vanilla_data)]
fn oak_trapdoor_flips_with_the_facts_driven_sound() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    let mut world = MemoryWorld::new(reg);
    let mut torches = BTreeMap::new();
    let trapdoor = RsPos(0, 0, 0);
    let lever = RsPos(0, 0, -1);
    let trapdoor_id = |open, powered| {
        registered(
            reg,
            "oak_trapdoor",
            &[
                ("facing", "north"),
                ("half", "bottom"),
                ("open", open),
                ("powered", powered),
                ("waterlogged", "false"),
            ],
        )
    };
    world.states.insert(trapdoor, trapdoor_id("false", "false"));
    let lever_on = registered(reg, "lever", &[("face", "wall"), ("powered", "true"), ("facing", "north")]);
    world.states.insert(lever, lever_on);
    world.apply_redstone_change(lever, lever_on, None);
    world.drain_updates(&mut torches);
    assert_eq!(world.state_at(trapdoor), trapdoor_id("true", "true"));
    if crate::block_behaviour_facts_test_ready() {
        assert_eq!(
            world.sounds,
            [(trapdoor, "block.wooden_trapdoor.open".to_string())]
        );
    }
}

/// Vertical carried power through a solid block below `lower` (or above
/// `upper`) places the far half 3 cells from the source — outside
/// `rs_extend_neighborhood`'s ±2 scan. Mirroring `OPEN`/`POWERED` onto the
/// paired half keeps both wooden and iron doors synchronized on rising and
/// falling edges with a single facts-driven sound per flip.
#[test]
#[cfg(megu_vanilla_data)]
fn doors_sync_both_halves_on_vertical_carried_power_through_solid_block() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    let stone = registered(reg, "stone", &[]);
    let air = registered(reg, "air", &[]);
    let door_id = |name, half, open, powered| {
        registered(
            reg,
            name,
            &[
                ("facing", "north"),
                ("half", half),
                ("hinge", "left"),
                ("open", open),
                ("powered", powered),
            ],
        )
    };

    // Wooden door powered from below: redstone_torch (y-2) -> stone (y-1)
    // -> oak_door lower (y) & upper (y+1, dy = +3 from torch).
    let mut world = MemoryWorld::new(reg);
    let mut torches = BTreeMap::new();
    let torch_pos = RsPos(0, -2, 0);
    let floor_block = RsPos(0, -1, 0);
    let lower = RsPos(0, 0, 0);
    let upper = RsPos(0, 1, 0);
    world.states.insert(floor_block, stone);
    world
        .states
        .insert(lower, door_id("oak_door", "lower", "false", "false"));
    world
        .states
        .insert(upper, door_id("oak_door", "upper", "false", "false"));
    world.states.insert(
        torch_pos,
        registered(reg, "redstone_torch", &[("lit", "true")]),
    );
    RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[torch_pos]);
    assert_eq!(
        world.state_at(lower),
        door_id("oak_door", "lower", "true", "true")
    );
    assert_eq!(
        world.state_at(upper),
        door_id("oak_door", "upper", "true", "true"),
        "upper half at dy=+3 must sync with lower half"
    );
    if crate::block_behaviour_facts_test_ready() {
        assert_eq!(
            world.sounds,
            [(lower, "block.wooden_door.open".to_string())]
        );
    }

    world.sounds.clear();
    world.states.insert(torch_pos, air);
    RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[torch_pos]);
    assert_eq!(
        world.state_at(lower),
        door_id("oak_door", "lower", "false", "false")
    );
    assert_eq!(
        world.state_at(upper),
        door_id("oak_door", "upper", "false", "false")
    );
    if crate::block_behaviour_facts_test_ready() {
        assert_eq!(
            world.sounds,
            [(lower, "block.wooden_door.close".to_string())]
        );
    }

    // Iron door powered from above: floor lever (y+3) -> stone (y+2)
    // -> iron_door upper (y+1) & lower (y, dy = -3 from lever).
    let mut world = MemoryWorld::new(reg);
    let mut torches = BTreeMap::new();
    let lever_pos = RsPos(4, 3, 0);
    let ceiling_block = RsPos(4, 2, 0);
    let upper = RsPos(4, 1, 0);
    let lower = RsPos(4, 0, 0);
    world.states.insert(ceiling_block, stone);
    world
        .states
        .insert(lower, door_id("iron_door", "lower", "false", "false"));
    world
        .states
        .insert(upper, door_id("iron_door", "upper", "false", "false"));
    world.states.insert(
        lever_pos,
        registered(
            reg,
            "lever",
            &[("face", "floor"), ("facing", "north"), ("powered", "true")],
        ),
    );
    RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[lever_pos]);
    assert_eq!(
        world.state_at(upper),
        door_id("iron_door", "upper", "true", "true")
    );
    assert_eq!(
        world.state_at(lower),
        door_id("iron_door", "lower", "true", "true"),
        "lower half at dy=-3 must sync with upper half"
    );
    if crate::block_behaviour_facts_test_ready() {
        assert_eq!(
            world.sounds,
            [(upper, "block.iron_door.open".to_string())]
        );
    }

    world.sounds.clear();
    world.states.insert(
        lever_pos,
        registered(
            reg,
            "lever",
            &[("face", "floor"), ("facing", "north"), ("powered", "false")],
        ),
    );
    RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[lever_pos]);
    assert_eq!(
        world.state_at(upper),
        door_id("iron_door", "upper", "false", "false")
    );
    assert_eq!(
        world.state_at(lower),
        door_id("iron_door", "lower", "false", "false")
    );
    if crate::block_behaviour_facts_test_ready() {
        assert_eq!(
            world.sounds,
            [(upper, "block.iron_door.close".to_string())]
        );
    }
}

/// Registry-backed trapdoors (wood + iron) and fence gates open and close
/// on strong power carried through a solid stone conductor via
/// `RedstoneWorldAdapter::propagate`, ignore weak-only power behind stone,
/// and emit their facts-driven sounds.
#[test]
#[cfg(megu_vanilla_data)]
fn trapdoors_and_fence_gate_carried_power_through_solid_block() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    let stone = registered(reg, "stone", &[]);
    let trapdoor_id = |name, open, powered| {
        registered(
            reg,
            name,
            &[
                ("facing", "north"),
                ("half", "bottom"),
                ("open", open),
                ("powered", powered),
                ("waterlogged", "false"),
            ],
        )
    };
    let gate_id = |open, powered| {
        registered(
            reg,
            "oak_fence_gate",
            &[
                ("facing", "north"),
                ("in_wall", "false"),
                ("open", open),
                ("powered", powered),
            ],
        )
    };

    let mut world = MemoryWorld::new(reg);
    let mut torches = BTreeMap::new();
    let source = RsPos(-1, 0, 0);
    let conductor = RsPos(0, 0, 0);
    let iron_trapdoor = RsPos(1, 0, 0);
    let oak_trapdoor = RsPos(0, 0, 1);
    let fence_gate = RsPos(0, 1, 0);

    world.states.insert(conductor, stone);
    world.states.insert(
        iron_trapdoor,
        trapdoor_id("iron_trapdoor", "false", "false"),
    );
    world
        .states
        .insert(oak_trapdoor, trapdoor_id("oak_trapdoor", "false", "false"));
    world.states.insert(fence_gate, gate_id("false", "false"));

    // A redstone block emits only weak power, so it does not carry through stone.
    world
        .states
        .insert(source, registered(reg, "redstone_block", &[]));
    RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[source]);
    assert_eq!(
        world.state_at(iron_trapdoor),
        trapdoor_id("iron_trapdoor", "false", "false")
    );
    assert_eq!(
        world.state_at(oak_trapdoor),
        trapdoor_id("oak_trapdoor", "false", "false")
    );
    assert_eq!(world.state_at(fence_gate), gate_id("false", "false"));
    assert!(world.sounds.is_empty());

    // A wall lever mounted on the west face of `conductor` (facing west)
    // strongly powers `conductor`, opening all three on its far faces.
    let lever_on = registered(
        reg,
        "lever",
        &[("face", "wall"), ("facing", "west"), ("powered", "true")],
    );
    world.states.insert(source, lever_on);
    RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[source]);
    assert_eq!(
        world.state_at(iron_trapdoor),
        trapdoor_id("iron_trapdoor", "true", "true")
    );
    assert_eq!(
        world.state_at(oak_trapdoor),
        trapdoor_id("oak_trapdoor", "true", "true")
    );
    assert_eq!(world.state_at(fence_gate), gate_id("true", "true"));
    if crate::block_behaviour_facts_test_ready() {
        let mut sounds = std::mem::take(&mut world.sounds);
        sounds.sort();
        assert_eq!(
            sounds,
            [
                (oak_trapdoor, "block.wooden_trapdoor.open".to_string()),
                (fence_gate, "block.fence_gate.open".to_string()),
                (iron_trapdoor, "block.iron_trapdoor.open".to_string()),
            ]
        );
    }

    // Turning the lever off closes all three through the same conductor.
    world.sounds.clear();
    let lever_off = registered(
        reg,
        "lever",
        &[("face", "wall"), ("facing", "west"), ("powered", "false")],
    );
    world.states.insert(source, lever_off);
    RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[source]);
    assert_eq!(
        world.state_at(iron_trapdoor),
        trapdoor_id("iron_trapdoor", "false", "false")
    );
    assert_eq!(
        world.state_at(oak_trapdoor),
        trapdoor_id("oak_trapdoor", "false", "false")
    );
    assert_eq!(world.state_at(fence_gate), gate_id("false", "false"));
    if crate::block_behaviour_facts_test_ready() {
        let mut sounds = std::mem::take(&mut world.sounds);
        sounds.sort();
        assert_eq!(
            sounds,
            [
                (oak_trapdoor, "block.wooden_trapdoor.close".to_string()),
                (fence_gate, "block.fence_gate.close".to_string()),
                (iron_trapdoor, "block.iron_trapdoor.close".to_string()),
            ]
        );
    }
}

#[test]
#[cfg(megu_vanilla_data)]
fn comparator_reads_and_updates_the_block_entity_independently_of_powered() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    let pos = RsPos(0, 0, 0);
    let rear = pos.relative(RsDir::West);
    let front = pos.relative(RsDir::East);
    let on = registered(
        reg,
        "comparator",
        &[("facing", "west"), ("powered", "true")],
    );
    let off = registered(
        reg,
        "comparator",
        &[("facing", "west"), ("powered", "false")],
    );
    let mut world = MemoryWorld::new(reg);
    let mut torches = BTreeMap::new();
    world.states.insert(pos, off);
    world
        .states
        .insert(front, registered(reg, "redstone_lamp", &[]));
    world.comparator_outputs.insert(pos, 7);
    world.analog.insert(rear, 7);
    {
        let mut adapter = RedstoneWorldAdapter::new(reg, &mut world, &mut torches);
        assert_eq!(adapter.redstone_block(pos).weak_signal(RsDir::East), 0);
        adapter.neighbor_changed(pos);
    }
    assert_eq!(world.pending.len(), 1);
    assert_eq!(world.pending[0].0, 2);
    world.advance(2, &mut torches);
    assert_eq!(world.state_at(pos), on);
    assert_eq!(world.comparator_output(pos), 7);
    assert_eq!(
        world.state_at(front),
        registered(reg, "redstone_lamp", &[("lit", "true")])
    );

    world.analog.insert(rear, 11);
    RedstoneWorldAdapter::new(reg, &mut world, &mut torches).neighbor_changed(pos);
    world.advance(4, &mut torches);
    assert_eq!(world.state_at(pos), on);
    assert_eq!(world.comparator_output(pos), 11);
}

#[test]
#[cfg(megu_vanilla_data)]
fn stepped_dust_reads_wire_power_and_uses_the_full_attachment_face() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    let wire = RsPos(0, 0, 0);
    let step = wire.relative(RsDir::East);
    let mut world = MemoryWorld::new(reg);
    let mut torches = BTreeMap::new();
    world
        .states
        .insert(wire, registered(reg, "redstone_wire", &[]));
    world.states.insert(step, registered(reg, "stone", &[]));
    world.states.insert(
        step.above(),
        registered(reg, "redstone_wire", &[("power", "12")]),
    );
    let expected = |east, power| {
        registered(
            reg,
            "redstone_wire",
            &[
                ("east", east),
                ("west", "side"),
                ("north", "none"),
                ("south", "none"),
                ("power", power),
            ],
        )
    };
    {
        let mut adapter = RedstoneWorldAdapter::new(reg, &mut world, &mut torches);
        adapter.refresh_wire_shape(wire);
        adapter.neighbor_changed(wire);
    }
    assert_eq!(world.state_at(wire), expected("up", "11"));

    world.states.insert(
        step,
        registered(
            reg,
            "oak_trapdoor",
            &[("half", "bottom"), ("open", "false")],
        ),
    );
    {
        let mut adapter = RedstoneWorldAdapter::new(reg, &mut world, &mut torches);
        adapter.refresh_wire_shape(wire);
        adapter.neighbor_changed(wire);
    }
    assert_eq!(world.state_at(wire), expected("side", "0"));
}

#[test]
#[cfg(megu_vanilla_data)]
fn powered_dust_emits_using_live_geometry_before_its_stored_shape_is_refreshed() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    let mut world = MemoryWorld::new(reg);
    let mut torches = BTreeMap::new();
    let dust = registered(
        reg,
        "redstone_wire",
        &[
            ("power", "11"),
            ("north", "side"),
            ("south", "side"),
            ("west", "side"),
            ("east", "side"),
        ],
    );
    let side = ORIGIN.relative(RsDir::North);
    world.states.extend([
        (ORIGIN, dust),
        (side, registered(reg, "stone", &[])),
        (
            ORIGIN.relative(RsDir::East),
            registered(reg, "redstone_wire", &[]),
        ),
    ]);
    let adapter = RedstoneWorldAdapter::new(reg, &mut world, &mut torches);
    assert_eq!(rs_signal_from(&adapter, ORIGIN, RsDir::East, true), 11);
    assert_eq!(rs_signal_from(&adapter, ORIGIN, RsDir::North, true), 0);
    assert_eq!(rs_signal_from(&adapter, side, RsDir::North, true), 0);
    assert_eq!(adapter.world.state_at(ORIGIN), dust);
}

#[test]
#[cfg(megu_vanilla_data)]
fn mounted_controls_observers_and_targets_emit_in_the_vanilla_directions() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    for name in ["lever", "polished_blackstone_button"] {
        for (face, attachment) in [
            ("floor", RsDir::Down),
            ("ceiling", RsDir::Up),
            ("wall", RsDir::West),
        ] {
            let id = registered(
                reg,
                name,
                &[("face", face), ("facing", "east"), ("powered", "true")],
            );
            let block = rs_block_from_state(reg, id);
            for dir in RsDir::ALL {
                assert_eq!(block.weak_signal(dir), 15, "{name} {face} {dir:?}");
                assert_eq!(
                    block.direct_signal(dir),
                    if dir == attachment { 15 } else { 0 },
                    "{name} {face} {dir:?}"
                );
            }
        }
    }

    let observer = registered(reg, "observer", &[("facing", "east"), ("powered", "true")]);
    let target = registered(reg, "target", &[("power", "9")]);
    for dir in RsDir::ALL {
        let observer = rs_block_from_state(reg, observer);
        let expected = if dir == RsDir::West { 15 } else { 0 };
        assert_eq!(observer.weak_signal(dir), expected);
        assert_eq!(observer.direct_signal(dir), expected);
        let target = rs_block_from_state(reg, target);
        assert_eq!(target.weak_signal(dir), 9);
        assert_eq!(target.direct_signal(dir), 0);
    }

    let mut world = MemoryWorld::new(reg);
    let mut torches = BTreeMap::new();
    let wire = RsPos(0, 0, 0);
    world.states.insert(wire.relative(RsDir::East), observer);
    world.states.insert(wire.relative(RsDir::West), observer);
    let adapter = RedstoneWorldAdapter::new(reg, &mut world, &mut torches);
    assert_eq!(
        rs_wire_connection(&adapter, wire, RsDir::East),
        RsWireConnection::Side
    );
    // An east-facing observer emits only from its west back face; its east
    // sensor face (touching `wire` from `wire.relative(West)`) does not connect.
    assert_eq!(
        rs_wire_connection(&adapter, wire, RsDir::West),
        RsWireConnection::None
    );
}

#[test]
#[cfg(megu_vanilla_data)]
fn a_pending_tick_does_not_run_on_a_replacement_block() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    let pos = RsPos(0, 0, 0);
    let lamp_off = registered(reg, "redstone_lamp", &[("lit", "false")]);
    let lamp_on = registered(reg, "redstone_lamp", &[("lit", "true")]);
    let torch_off = registered(reg, "redstone_torch", &[("lit", "false")]);
    let mut world = MemoryWorld::new(reg);
    let mut torches = BTreeMap::new();
    world.states.insert(pos, lamp_on);
    RedstoneWorldAdapter::new(reg, &mut world, &mut torches).neighbor_changed(pos);
    assert_eq!(world.pending.len(), 1);
    assert_eq!(
        world.pending[0].1.block_id,
        reg.block_id_of(lamp_off).unwrap() as u32
    );
    world.states.insert(pos, torch_off);
    world.advance(4, &mut torches);
    assert_eq!(world.state_at(pos), torch_off);
}
#[test]
#[cfg(megu_vanilla_data)]
fn registry_batch_settles_dust_and_delivers_queued_ticks_after_power_falls() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    let mut world = MemoryWorld::new(reg);
    let mut torches = BTreeMap::new();
    let wire = registered(reg, "redstone_wire", &[]);
    let dispenser = RsPos(12, 0, 0);
    let initial_dispenser = registered(
        reg,
        "dispenser",
        &[("facing", "south"), ("triggered", "false")],
    );
    world.states.insert(dispenser, initial_dispenser);
    world.states.extend((1..12).map(|x| (RsPos(x, 0, 0), wire)));
    let target = registered(reg, "target", &[("power", "15")]);
    world.states.insert(ORIGIN, target);
    RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[ORIGIN]);
    assert_eq!(
        reg.get_prop(world.state_at(RsPos(11, 0, 0)), "power")
            .as_deref(),
        Some("5")
    );
    assert_eq!(
        world.state_at(dispenser),
        reg.with_prop(initial_dispenser, "triggered", "true")
    );

    world.advance(1, &mut torches);
    world.states.remove(&ORIGIN);
    RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[ORIGIN]);
    for x in 1..12 {
        assert_eq!(
            reg.get_prop(world.state_at(RsPos(x, 0, 0)), "power")
                .as_deref(),
            Some("0")
        );
    }
    assert_eq!(world.state_at(dispenser), initial_dispenser);
    world.advance(3, &mut torches);
    assert!(world.dispensed.is_empty());
    world.advance(4, &mut torches);
    assert_eq!(world.dispensed, [dispenser]);
    assert!(world.pending.is_empty());
}

#[test]
#[cfg(megu_vanilla_data)]
fn comparator_uses_the_stronger_analog_source_behind_a_conductor() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    let mut world = MemoryWorld::new(reg);
    let mut torches = BTreeMap::new();
    let rear = ORIGIN.relative(RsDir::West);
    let behind = rear.relative(RsDir::West);
    let comparator = registered(reg, "comparator", &[("facing", "west")]);
    world.states.insert(ORIGIN, comparator);
    world.states.insert(rear, registered(reg, "stone", &[]));
    world.analog.insert(behind, 3);
    world.item_frames.insert(behind, (RsDir::West, 7));
    RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[behind]);
    world.advance(2, &mut torches);
    assert_eq!(world.comparator_output(ORIGIN), 7);

    world.item_frames.insert(behind, (RsDir::East, 7));
    RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[behind]);
    world.advance(4, &mut torches);
    assert_eq!(world.comparator_output(ORIGIN), 3);
}

#[test]
#[cfg(megu_vanilla_data)]
fn comparator_reads_block_state_analog_families() {
    // `registry_analog_signal`: block-state analog outputs the host's
    // `analog_signal` hook does not own — cake, composter, cauldrons, end
    // portal frames, respawn anchors, beehives, copper bulbs — all read
    // straight from the 1.21.1 block-state properties.
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    for (name, props, expected) in [
        ("cake", &[("bites", "0")][..], 14u8),
        ("cake", &[("bites", "6")][..], 2),
        ("composter", &[("level", "5")][..], 5),
        ("water_cauldron", &[("level", "2")][..], 2),
        ("powder_snow_cauldron", &[("level", "3")][..], 3),
        ("lava_cauldron", &[][..], 3),
        ("end_portal_frame", &[("eye", "true")][..], 15),
        ("end_portal_frame", &[("eye", "false")][..], 0),
        ("respawn_anchor", &[("charges", "2")][..], 7),
        ("beehive", &[("honey_level", "4")][..], 4),
        ("bee_nest", &[("honey_level", "5")][..], 5),
        ("copper_bulb", &[("lit", "true"), ("powered", "false")][..], 15),
        ("copper_bulb", &[("lit", "false"), ("powered", "true")][..], 0),
        (
            "oxidized_copper_bulb",
            &[("lit", "true"), ("powered", "false")][..],
            15,
        ),
    ] {
        let mut world = MemoryWorld::new(reg);
        let mut torches = BTreeMap::new();
        let comparator = RsPos(2, 0, 0);
        let source = RsPos(1, 0, 0);
        world.states.insert(
            comparator,
            registered(reg, "comparator", &[("facing", "west")]),
        );
        world.states
            .insert(source, registered(reg, name, props));
        RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[source]);
        world.advance(2, &mut torches);
        assert_eq!(
            world.comparator_output(comparator),
            expected,
            "{name} {props:?}"
        );
    }
}

#[test]
#[cfg(megu_vanilla_data)]
fn comparator_reads_block_state_analog_through_solid() {
    // The through-conductor path: comparator -> stone -> cake. Vanilla
    // reads the analog source two cells behind when the middle cell is a
    // redstone conductor with no analog output of its own.
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    let mut world = MemoryWorld::new(reg);
    let mut torches = BTreeMap::new();
    let comparator = RsPos(3, 0, 0);
    let stone = RsPos(2, 0, 0);
    let cake = RsPos(1, 0, 0);
    world.states.insert(
        comparator,
        registered(reg, "comparator", &[("facing", "west")]),
    );
    world.states.insert(stone, registered(reg, "stone", &[]));
    world.states
        .insert(cake, registered(reg, "cake", &[("bites", "0")]));
    RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[cake]);
    world.advance(2, &mut torches);
    assert_eq!(world.comparator_output(comparator), 14);
}

#[test]
fn daylight_detector_matches_vanilla_update_signal_strength() {
    // `getBrightness(SKY)` at an open-sky cell is 15 whatever the time;
    // `getSkyDarken()` and the sun term come from the world clock, and rain
    // and thunder enter through `getSkyDarken` only. Values below follow
    // `DaylightDetectorBlock.updateSignalStrength (DaylightDetectorBlock.java:65-83)`
    // applied to `DimensionType.timeOfDay` and `Level.updateSkyBrightness`.
    let clear = |day| rs_daylight_detector_signal(15, day, false, false, false);
    assert_eq!(clear(6_000), 15, "noon: sky 15 - darken 0");
    // Sunrise (0) and sunset (12000): sun_angle eased toward 2*PI / 0 gives
    // cos ~ 0.4686 -> round(15 * cos) == 7.
    assert_eq!(clear(0), 7, "sunrise: sun angle scales full sky light to 7");
    assert_eq!(clear(12_000), 7, "sunset: symmetric with sunrise");
    // Dusk (13000): sky 15 - darken 6 = 9, scaled by cos(eased sun_angle) -> 2.
    assert_eq!(clear(13_000), 2);
    // Midnight (18000): sky 15 - darken 11 = 4, cos(1.2 * PI) < 0 -> clamped to 0.
    assert_eq!(clear(18_000), 0);
    // The clock wraps: 24000 is 0, both are pre-dawn.
    assert_eq!(clear(24_000), clear(0));
    assert_eq!(clear(30_000), clear(6_000), "24000 tick wrap");
    // Inverted skips the sun term entirely: `15 - (brightness - darken)`.
    assert_eq!(rs_daylight_detector_signal(15, 6_000, false, false, true), 0);
    assert_eq!(
        rs_daylight_detector_signal(15, 18_000, false, false, true),
        11
    );
    // Weather dims through `getSkyDarken`, so a storm can never out-read
    // clear skies at the same time of day.
    let rain = rs_daylight_detector_signal(15, 6_000, true, false, false);
    let storm = rs_daylight_detector_signal(15, 6_000, true, true, false);
    assert_eq!(rain, 12);
    assert_eq!(storm, 10);
    assert!(storm < rain && rain < clear(6_000));
    // A roofed detector reads its own sky light and nothing else.
    assert_eq!(rs_daylight_detector_signal(0, 6_000, false, false, false), 0);
    assert_eq!(rs_daylight_detector_signal(7, 6_000, false, false, false), 7);
    // A roofed *inverted* detector saturates: `15 - (0 - 11)` clamps to 15.
    assert_eq!(
        rs_daylight_detector_signal(0, 18_000, false, false, true),
        15
    );
}

/// `BasePressurePlateBlock.getSignal/getDirectSignal`,
/// `DetectorRailBlock.getSignal/getDirectSignal` and
/// `LightningRodBlock.getSignal/getDirectSignal` at the `RsBlock` level: the
/// weak value is direction-independent, the strong value only exists on the
/// one face vanilla names.
#[test]
fn canonical_signal_sources_emit_weak_and_strong_signals_like_vanilla() {
    for power in [0u8, 7, 15] {
        let plate = RsBlock::PressurePlate { power };
        assert!(plate.is_signal_source(), "plate {power} is a signal source");
        for dir in RsDir::ALL {
            assert_eq!(plate.weak_signal(dir), power, "plate {power} weak {dir:?}");
            // `getDirectSignal` answers only for `Direction.UP`, i.e. the
            // cell *below* the plate is strongly powered.
            let strong = if dir == RsDir::Down { power } else { 0 };
            assert_eq!(plate.direct_signal(dir), strong, "plate {power} {dir:?}");
        }
    }

    for powered in [false, true] {
        let rail = RsBlock::DetectorRail { powered };
        let expected = if powered { 15 } else { 0 };
        assert!(rail.is_signal_source());
        for dir in RsDir::ALL {
            assert_eq!(rail.weak_signal(dir), expected, "rail {dir:?}");
            let strong = if powered && dir == RsDir::Down {
                15
            } else {
                0
            };
            assert_eq!(rail.direct_signal(dir), strong, "rail strong {dir:?}");
        }
    }

    for facing in RsDir::ALL {
        let rod = RsBlock::LightningRod {
            powered: true,
            facing,
            waterlogged: false,
        };
        assert!(rod.is_signal_source());
        for dir in RsDir::ALL {
            assert_eq!(rod.weak_signal(dir), 15, "rod weak {dir:?}");
            // `getDirectSignal` names the rod's own `FACING` side: the
            // block it is attached to.
            let strong = if dir == facing.opposite() { 15 } else { 0 };
            assert_eq!(rod.direct_signal(dir), strong, "rod {facing:?} {dir:?}");
        }
        assert_eq!(
            RsBlock::LightningRod {
                powered: false,
                facing,
                waterlogged: false,
            }
            .weak_signal(RsDir::Up),
            0
        );
    }
}

/// `RedStoneWireBlock.shouldConnectTo`'s two overloads: the direction-less
/// probe accepts dust only, the directional one also accepts every
/// `isSignalSource()` block.
#[test]
fn wire_connection_predicate_matches_both_should_connect_to_overloads() {
    let plate = RsBlock::PressurePlate { power: 15 };
    assert!(rs_should_connect_to(wire(), Some(RsDir::East)));
    assert!(rs_should_connect_to(wire(), None));
    assert!(rs_should_connect_to(plate, Some(RsDir::East)));
    assert!(rs_should_connect_to(
        RsBlock::LightningRod {
            powered: false,
            facing: RsDir::Up,
            waterlogged: false,
        },
        Some(RsDir::Down)
    ));
    assert!(rs_should_connect_to(
        RsBlock::DetectorRail { powered: false },
        Some(RsDir::West)
    ));
    // No direction means dust only: an unpowered source never connects
    // through the step-up/step-down probes.
    assert!(!rs_should_connect_to(plate, None));
    assert!(!rs_should_connect_to(
        RsBlock::Solid,
        Some(RsDir::North)
    ));
    // Repeaters connect along their axis, observers only on their sensing
    // face.
    let repeater = repeater(RsDir::East, 1);
    assert!(rs_should_connect_to(repeater, Some(RsDir::East)));
    assert!(rs_should_connect_to(repeater, Some(RsDir::West)));
    assert!(!rs_should_connect_to(repeater, Some(RsDir::North)));
    assert!(!rs_should_connect_to(repeater, None));
    let observer = RsBlock::Observer {
        facing: RsDir::North,
        powered: false,
    };
    assert!(rs_should_connect_to(observer, Some(RsDir::North)));
    assert!(!rs_should_connect_to(observer, Some(RsDir::South)));
    assert!(!rs_should_connect_to(observer, None));
}

/// End-to-end: a pressed plate reaches dust, a repeater, a lamp, and locks a
/// hopper through the block its strong signal powers. Before the plate had
/// an `RsBlock` arm every one of these read 0.
#[test]
fn pressed_plate_powers_dust_repeater_lamp_and_locks_a_hopper() {
    let _guard = crate::world_guard();

    let mut grid = RedstoneSimGrid::default();
    let plate = RsPos(0, 1, 0);
    let dust_pos = RsPos(1, 1, 0);
    let repeater_pos = RsPos(2, 1, 0);
    let lamp = RsPos(3, 1, 0);
    // Support row, plus a hopper one cell under the plate's support: the
    // plate strongly powers the stone below it, and that conductor emits an
    // effective signal to the hopper.
    for x in 0..=3 {
        grid.set_block(RsPos(x, 0, 0), RsBlock::Solid);
    }
    let hopper = RsPos(0, -1, 0);
    grid.set_block(
        hopper,
        RsBlock::Hopper {
            enabled: true,
            facing: RsDir::Down,
        },
    );
    grid.set_block(dust_pos, wire());
    grid.set_block(lamp, RsBlock::Lamp { lit: false });
    grid.set_block(repeater_pos, repeater(RsDir::East, 1));
    // Released first: every receiver stays inert.
    grid.set_block(plate, RsBlock::PressurePlate { power: 0 });
    grid.advance(3);
    assert_eq!(dust(&grid, dust_pos).power, 0);
    assert_eq!(grid.redstone_block(lamp), RsBlock::Lamp { lit: false });
    assert!(!repeater_state(&grid, repeater_pos).0);
    assert!(matches!(
        grid.redstone_block(hopper),
        RsBlock::Hopper { enabled: true, .. }
    ));

    // Press: 15 weak in every direction is what dust and the hopper see;
    // the strong value lights the conductor the hopper reads through.
    grid.set_block(plate, RsBlock::PressurePlate { power: 15 });
    grid.advance(3);
    assert_eq!(dust(&grid, dust_pos).power, 15);
    assert_eq!(grid.redstone_block(lamp), RsBlock::Lamp { lit: true });
    assert!(repeater_state(&grid, repeater_pos).0);
    assert!(
        matches!(
            grid.redstone_block(hopper),
            RsBlock::Hopper { enabled: false, .. }
        ),
        "the plate's strong signal locks the hopper under its support"
    );
}

/// End-to-end: a weighted plate's analog `POWER` is the weak signal, and the
/// strong half is still Down-only.
#[test]
fn weighted_plate_power_seven_drives_dust_to_seven() {
    let _guard = crate::world_guard();

    let mut grid = RedstoneSimGrid::default();
    let plate = RsPos(0, 1, 0);
    let dust_pos = RsPos(1, 1, 0);
    for x in 0..=1 {
        grid.set_block(RsPos(x, 0, 0), RsBlock::Solid);
    }
    grid.set_block(dust_pos, wire());
    grid.set_block(plate, RsBlock::PressurePlate { power: 7 });
    assert_eq!(dust(&grid, dust_pos).power, 7);
}

/// End-to-end: a powered detector rail powers adjacent dust and strongly
/// powers the block it sits on.
#[test]
fn powered_detector_rail_powers_dust_and_strongly_powers_its_support() {
    let _guard = crate::world_guard();

    let mut grid = RedstoneSimGrid::default();
    let rail = RsPos(0, 1, 0);
    let dust_pos = RsPos(1, 1, 0);
    for x in 0..=1 {
        grid.set_block(RsPos(x, 0, 0), RsBlock::Solid);
    }
    let hopper = RsPos(0, -1, 0);
    grid.set_block(
        hopper,
        RsBlock::Hopper {
            enabled: true,
            facing: RsDir::Down,
        },
    );
    grid.set_block(dust_pos, wire());
    grid.set_block(rail, RsBlock::DetectorRail { powered: false });
    assert_eq!(dust(&grid, dust_pos).power, 0);
    assert!(matches!(
        grid.redstone_block(hopper),
        RsBlock::Hopper { enabled: true, .. }
    ));

    grid.set_block(rail, RsBlock::DetectorRail { powered: true });
    assert_eq!(dust(&grid, dust_pos).power, 15);
    assert!(matches!(
        grid.redstone_block(hopper),
        RsBlock::Hopper { enabled: false, .. }
    ));
}

/// End-to-end: a struck lightning rod powers adjacent dust and strongly
/// powers the block on its `FACING` side (`facing.opposite()`).
#[test]
fn powered_lightning_rod_powers_dust_and_the_block_it_is_attached_to() {
    let _guard = crate::world_guard();

    let mut grid = RedstoneSimGrid::default();
    // A rod standing on the floor has `FACING = up`, so it is attached to
    // the cell below it.
    let rod = RsPos(0, 1, 0);
    let dust_pos = RsPos(1, 1, 0);
    let lamp = RsPos(0, 2, 0);
    for x in 0..=1 {
        grid.set_block(RsPos(x, 0, 0), RsBlock::Solid);
    }
    let hopper = RsPos(0, -1, 0);
    grid.set_block(
        hopper,
        RsBlock::Hopper {
            enabled: true,
            facing: RsDir::Down,
        },
    );
    grid.set_block(dust_pos, wire());
    grid.set_block(lamp, RsBlock::Lamp { lit: false });
    grid.set_block(
        rod,
        RsBlock::LightningRod {
            powered: false,
            facing: RsDir::Up,
            waterlogged: false,
        },
    );
    assert_eq!(dust(&grid, dust_pos).power, 0);

    grid.set_block(
        rod,
        RsBlock::LightningRod {
            powered: true,
            facing: RsDir::Up,
            waterlogged: false,
        },
    );
    assert_eq!(dust(&grid, dust_pos).power, 15);
    assert_eq!(grid.redstone_block(lamp), RsBlock::Lamp { lit: true });
    assert!(
        matches!(
            grid.redstone_block(hopper),
            RsBlock::Hopper { enabled: false, .. }
        ),
        "the rod's strong signal powers the block it is attached to"
    );
}

/// P1-4: `VibrationSystem.getRedstoneStrengthForDistance`'s `max(1, ...)`
/// and the block-owned active/cooldown phase lengths.
#[test]
fn sculk_strength_edge_and_phase_lengths_follow_the_block_classes() {
    assert_eq!(rs_sculk_redstone_strength(0.0, 8), 15);
    assert_eq!(rs_sculk_redstone_strength(4.0, 8), 8);
    assert_eq!(rs_sculk_redstone_strength(7.9, 8), 1);
    // The range boundary used to read 0 and leave the sensor inactive.
    assert_eq!(rs_sculk_redstone_strength(8.0, 8), 1);
    assert_eq!(rs_sculk_redstone_strength(16.0, 16), 1);
    assert_eq!(rs_sculk_redstone_strength(8.0, 16), 8);
    assert_eq!(rs_sculk_redstone_strength(0.0, 0), 0);

    let evaluate = |calibrated: bool, elapsed: u8| {
        let vibration = RsSculkVibration::from_physical_source("step", 4.0, false);
        rs_sculk_sensor_evaluate(&vibration, 8, None, calibrated, Some(elapsed)).phase
    };
    // `SculkSensorBlock.getActiveTicks` = 30, `Calibrated...` = 10, and both
    // use `COOLDOWN_TICKS` = 10.
    assert_eq!(rs_sculk_active_ticks(false), 30);
    assert_eq!(rs_sculk_active_ticks(true), 10);
    for (calibrated, active) in [(false, 30u8), (true, 10u8)] {
        assert_eq!(evaluate(calibrated, active - 1), RsSculkPhase::Active);
        assert_eq!(evaluate(calibrated, active), RsSculkPhase::Cooldown);
        assert_eq!(evaluate(calibrated, active + 9), RsSculkPhase::Cooldown);
        assert_eq!(evaluate(calibrated, active + 10), RsSculkPhase::Inactive);
    }
}

/// The boundary vibration must still *activate* the sensor: the power the
/// phase gate sees is 1, not 0.
#[cfg(megu_vanilla_data)]
#[test]
fn a_boundary_vibration_still_activates_a_sculk_sensor() {
    let _guard = crate::world_guard();

    let mut grid = RedstoneSimGrid::default();
    let sensor = ORIGIN;
    grid.vibrations.insert(
        sensor,
        RsSculkVibration::from_physical_source("step", 8.0, false),
    );
    grid.set_block(
        sensor,
        RsBlock::SculkSensor {
            calibrated: false,
            facing: RsDir::North,
            phase: RsSculkPhase::Inactive,
            power: 0,
            waterlogged: false,
        },
    );
    let RsBlock::SculkSensor { phase, power, .. } = grid.redstone_block(sensor) else {
        panic!("no sensor at {sensor:?}");
    };
    assert_eq!(phase, RsSculkPhase::Active);
    assert_eq!(power, 1);
}

/// P1-11: `Entity.noPhysics` keeps a spectator out of every block-contact
/// input. `TripWireBlock` powers from `Block.entityInside` and `SculkSensor`
/// from `ServerLevel.gameEvent`, and `Entity.move` reaches neither for a
/// no-physics entity — so a spectator standing in a wire cell or walking on
/// a sensor must leave both unpressed. Pre-fix the entity rows carried only
/// an AABB (indistinguishable from a player's) and the sculk evaluator had
/// no emitter flag.
#[cfg(megu_vanilla_data)]
#[test]
fn a_spectator_emitter_presses_neither_a_tripwire_nor_a_sculk_sensor() {
    use RsTripwireCell::{Hook, Wire};

    // ---- tripwire line ----
    let wire_cell = RsAabb {
        min: [0.0, 0.0, 0.0],
        max: [1.0, 0.125, 1.0],
    };
    let body = RsAabb {
        min: [0.25, 0.0, 0.25],
        max: [0.75, 1.8, 0.75],
    };
    let line = |entity_intersects: bool| {
        rs_tripwire_line(
            RsDir::East,
            &[
                Wire {
                    powered: false,
                    disarmed: false,
                    entity_intersects,
                },
                Hook {
                    facing: RsDir::West,
                    attached: true,
                },
            ],
        )
    };
    let pressed_by = |entity: RsContactEntity| {
        line(rs_tripwire_entity_intersects(wire_cell, &[entity])).powered
    };
    assert!(
        pressed_by(RsContactEntity::physical(body)),
        "a mob or non-spectator player in the cell presses the wire"
    );
    assert!(
        !pressed_by(RsContactEntity::spectator(body)),
        "a spectator in the cell must leave the wire unpressed"
    );

    // ---- sculk sensor ----
    let step = |no_physics: bool| {
        let vibration = RsSculkVibration {
            event: "step".into(),
            distance: 1.0,
            wool_occluded: false,
            emitter_no_physics: no_physics,
        };
        rs_sculk_sensor_evaluate(&vibration, 8, None, false, Some(0))
    };
    let physical = step(false);
    assert_eq!(physical.phase, RsSculkPhase::Active);
    assert_eq!(physical.power, 14);
    let spectator = step(true);
    assert_eq!(
        spectator.phase,
        RsSculkPhase::Inactive,
        "a no-physics emitter submits no game event"
    );
    assert_eq!(spectator.power, 0);
}

/// The host-side vibration row carries the emitter's physics verdict all the
/// way into the sensor's power, so a spectator's step cannot power dust.
#[cfg(megu_vanilla_data)]
#[test]
fn a_spectator_vibration_never_reaches_a_sculk_sensor() {
    crate::test_support::require_vanilla_data();
    let reg = crate::block_registry::breg().unwrap();
    let mut world = MemoryWorld::new(reg);
    let prop = |world: &MemoryWorld, pos: RsPos, key: &str| {
        reg.get_prop(world.state_at(pos), key)
    };
    let sensor = RsPos(30, 0, 0);
    let dust = RsPos(30, 0, 1);
    world.states.insert(sensor, registered(reg, "sculk_sensor", &[]));
    world
        .states
        .insert(dust, registered(reg, "redstone_wire", &[("power", "0")]));
    let mut torches = BTreeMap::new();
    world.vibrations.insert(
        sensor,
        RsSculkVibration {
            event: "step".into(),
            distance: 1.0,
            wool_occluded: false,
            emitter_no_physics: true,
        },
    );
    RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[sensor]);
    assert_eq!(
        prop(&world, sensor, "sculk_sensor_phase").as_deref(),
        Some("inactive")
    );
    assert_eq!(prop(&world, sensor, "power").as_deref(), Some("0"));
    world.drain_updates(&mut torches);
    assert_eq!(prop(&world, dust, "power").as_deref(), Some("0"));

    // The same vibration from a physical emitter does power it, so the test
    // is about the flag and not about a sensor that cannot work at all.
    world.vibrations.insert(
        sensor,
        RsSculkVibration::from_physical_source("step", 1.0, false),
    );
    RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[sensor]);
    assert_eq!(
        prop(&world, sensor, "sculk_sensor_phase").as_deref(),
        Some("active")
    );
}

#[test]
fn tripwire_requires_opposed_attached_hooks_and_respects_shears() {
    use RsTripwireCell::{Hook, Other, Wire};
    let clear_wire = Wire {
        powered: false,
        disarmed: false,
        entity_intersects: false,
    };
    let connected = rs_tripwire_line(
        RsDir::East,
        &[
            clear_wire,
            Hook {
                facing: RsDir::West,
                attached: true,
            },
        ],
    );
    assert_eq!(
        connected,
        RsTripwireResult {
            attached: true,
            powered: false,
            wire_count: 1,
            wires: vec![RsTripwireWireResult {
                attached: true,
                powered: false
            }],
        }
    );

    let intersecting_wire = Wire {
        powered: false,
        disarmed: false,
        entity_intersects: true,
    };
    let triggered = rs_tripwire_line(
        RsDir::East,
        &[
            intersecting_wire,
            Hook {
                facing: RsDir::West,
                attached: true,
            },
        ],
    );
    assert!(triggered.attached && triggered.powered);
    assert_eq!(
        triggered.wires,
        [RsTripwireWireResult {
            attached: true,
            powered: true
        }]
    );
    let disarmed = rs_tripwire_line(
        RsDir::East,
        &[
            Wire {
                powered: false,
                disarmed: true,
                entity_intersects: true,
            },
            Hook {
                facing: RsDir::West,
                attached: true,
            },
        ],
    );
    assert!(disarmed.attached && !disarmed.powered);
    let wire_box = RsAabb {
        min: [0.1, 0.1, 0.1],
        max: [0.9, 0.2, 0.9],
    };
    let inside = RsAabb {
        min: [0.5, 0.15, 0.5],
        max: [1.5, 1.5, 1.5],
    };
    assert!(rs_tripwire_entity_intersects(
        wire_box,
        &[RsContactEntity::physical(inside)]
    ));
    // The same box carrying `Entity.noPhysics` is a spectator: vanilla never
    // runs their `Block.entityInside`, so the wire stays unpressed.
    assert!(!rs_tripwire_entity_intersects(
        wire_box,
        &[RsContactEntity::spectator(inside)]
    ));
    assert!(!rs_tripwire_entity_intersects(
        wire_box,
        &[RsContactEntity::physical(RsAabb {
            min: [1.0, 0.0, 0.0],
            max: [2.0, 1.0, 1.0],
        })]
    ));
    for cells in [
        vec![
            Wire {
                powered: false,
                disarmed: false,
                entity_intersects: true,
            },
            Hook {
                facing: RsDir::East,
                attached: true,
            },
        ],
        vec![
            Wire {
                powered: false,
                disarmed: false,
                entity_intersects: false,
            },
            Hook {
                facing: RsDir::West,
                attached: false,
            },
        ],
        vec![
            Wire {
                powered: false,
                disarmed: false,
                entity_intersects: false,
            },
            Other,
            Hook {
                facing: RsDir::West,
                attached: true,
            },
        ],
    ] {
        assert!(!rs_tripwire_line(RsDir::East, &cells).attached);
        assert!(!rs_tripwire_line(RsDir::East, &cells).powered);
    }
    let forty = vec![
        Wire {
            powered: false,
            disarmed: false,
            entity_intersects: false,
        };
        40
    ]
    .into_iter()
    .chain([Hook {
        facing: RsDir::West,
        attached: true,
    }])
    .collect::<Vec<_>>();
    assert!(rs_tripwire_line(RsDir::East, &forty).attached);
    let forty_one = vec![
        Wire {
            powered: false,
            disarmed: false,
            entity_intersects: false,
        };
        41
    ]
    .into_iter()
    .chain([Hook {
        facing: RsDir::West,
        attached: true,
    }])
    .collect::<Vec<_>>();
    assert!(!rs_tripwire_line(RsDir::East, &forty_one).attached);
}

#[test]
fn sculk_sensor_frequency_attenuation_occlusion_and_phases() {
    // `assets/sound_facts_1211.json` `game_event_frequencies` — the
    // extracted `VIBRATION_FREQUENCY_FOR_EVENT` map. Skip rather than
    // fail when the pinned artifact is not reachable from this test's
    // working directory (headless/CI checkouts without `assets/`).
    if crate::game_event_vibration_frequency("step") != Some(1) {
        eprintln!(
            "sculk_sensor_frequency: sound_facts_1211.json not loaded; \
             skipping artifact-pinned frequency assertions"
        );
        return;
    }
    let frequencies = [
        ("step", 1),
        ("swim", 1),
        ("flap", 1),
        ("hit_ground", 2),
        ("projectile_land", 2),
        ("splash", 2),
        ("instrument_play", 3),
        ("item_interact_finish", 3),
        ("projectile_shoot", 3),
        ("elytra_glide", 4),
        ("entity_action", 4),
        ("unequip", 4),
        ("entity_dismount", 5),
        ("equip", 5),
        ("entity_interact", 6),
        ("entity_mount", 6),
        ("shear", 6),
        ("entity_damage", 7),
        ("eat", 8),
        ("drink", 8),
        ("block_close", 9),
        ("block_deactivate", 9),
        ("block_detach", 9),
        ("container_close", 9),
        ("block_activate", 10),
        ("block_attach", 10),
        ("block_open", 10),
        ("container_open", 10),
        ("note_block_play", 10),
        ("prime_fuse", 10),
        ("block_change", 11),
        ("block_destroy", 12),
        ("fluid_pickup", 12),
        ("fluid_place", 13),
        ("block_place", 13),
        ("entity_place", 14),
        ("lightning_strike", 14),
        ("teleport", 14),
        ("entity_die", 15),
        ("explode", 15),
    ];
    for (event, expected) in frequencies {
        assert_eq!(rs_sculk_frequency(event), Some(expected), "{event}");
    }
    for i in 1..=15u8 {
        assert_eq!(
            rs_sculk_frequency(&format!("resonate_{i}")),
            Some(i),
            "resonate_{i}"
        );
    }
    // Events vanilla's map does not carry vibrate at the default 0 —
    // `item_interact_start`, `dispense_fail`, `entity_roar` and
    // `entity_shake` were hand-table inventions; `unknown_event` covers
    // the miss path. Namespaced names resolve through the same key
    // normalization the registry uses.
    for event in [
        "item_interact_start",
        "dispense_fail",
        "entity_roar",
        "entity_shake",
        "unknown_event",
    ] {
        assert_eq!(rs_sculk_frequency(event), None, "{event}");
    }
    assert_eq!(rs_sculk_frequency("minecraft:step"), Some(1));

    let sensor = |distance, occluded, filter, calibrated, elapsed| {
        let vibration = RsSculkVibration::from_physical_source("step", distance, occluded);
        rs_sculk_sensor_evaluate(&vibration, 8, filter, calibrated, elapsed)
    };
    assert_eq!(sensor(0.0, false, None, false, Some(0)).power, 15);
    assert_eq!(sensor(4.0, false, None, false, Some(0)).power, 8);
    // `getRedstoneStrengthForDistance`'s `max(1, ...)`: an in-range
    // vibration at the range boundary reads 1, never 0.
    assert_eq!(sensor(8.0, false, None, false, Some(0)).power, 1);
    assert_eq!(sensor(2.0, true, None, false, Some(0)).power, 0);
    assert_eq!(sensor(2.0, false, Some(2), true, Some(0)).power, 0);
    assert_eq!(sensor(2.0, false, Some(1), true, Some(0)).power, 12);
    // Unpowered (`None` / `Some(0)`) calibrated sensor accepts all frequencies.
    assert_eq!(sensor(2.0, false, None, true, Some(0)).power, 12);
    assert_eq!(sensor(2.0, false, Some(0), true, Some(0)).power, 12);
    assert_eq!(
        sensor(2.0, false, None, false, Some(29)).phase,
        RsSculkPhase::Active
    );
    assert_eq!(
        sensor(2.0, false, None, false, Some(30)).phase,
        RsSculkPhase::Cooldown
    );
    assert_eq!(
        sensor(2.0, false, None, false, Some(39)).phase,
        RsSculkPhase::Cooldown
    );
    assert_eq!(
        sensor(2.0, false, None, false, Some(40)).phase,
        RsSculkPhase::Inactive
    );
    assert_eq!(
        sensor(2.0, false, None, true, Some(9)).phase,
        RsSculkPhase::Active
    );
    assert_eq!(
        sensor(2.0, false, None, true, Some(10)).phase,
        RsSculkPhase::Cooldown
    );
    assert_eq!(
        sensor(2.0, false, None, true, Some(20)).phase,
        RsSculkPhase::Inactive
    );
}

#[test]
#[cfg(megu_vanilla_data)]
fn redstone_world_decodes_sensor_state_properties() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    let daylight = registered(reg, "daylight_detector", &[("inverted", "true")]);
    assert_eq!(
        rs_daylight_detector_state(reg, daylight),
        Some(RsDaylightDetectorState { inverted: true })
    );
    let wire = registered(
        reg,
        "tripwire",
        &[
            ("attached", "true"),
            ("disarmed", "true"),
            ("powered", "false"),
        ],
    );
    assert_eq!(
        rs_tripwire_cell_from_state(reg, wire),
        Some(RsTripwireCell::Wire {
            powered: false,
            disarmed: true,
            entity_intersects: false,
        })
    );
    let hook = registered(
        reg,
        "tripwire_hook",
        &[
            ("attached", "true"),
            ("facing", "east"),
            ("powered", "true"),
        ],
    );
    assert_eq!(
        rs_tripwire_cell_from_state(reg, hook),
        Some(RsTripwireCell::Hook {
            facing: RsDir::East,
            attached: true
        })
    );
    assert_eq!(
        rs_tripwire_hook_state(reg, hook),
        Some(RsTripwireHookState {
            facing: RsDir::East,
            attached: true,
            powered: true
        })
    );
    let sensor = registered(
        reg,
        "sculk_sensor",
        &[("power", "0"), ("sculk_sensor_phase", "inactive")],
    );
    assert_eq!(
        rs_sculk_sensor_state(reg, sensor),
        Some(RsSculkSensorState {
            calibrated: false,
            phase: RsSculkPhase::Inactive,
            power: 0
        })
    );
    let calibrated = registered(
        reg,
        "calibrated_sculk_sensor",
        &[("power", "12"), ("sculk_sensor_phase", "active")],
    );
    assert_eq!(
        rs_sculk_sensor_state(reg, calibrated),
        Some(RsSculkSensorState {
            calibrated: true,
            phase: RsSculkPhase::Active,
            power: 12
        })
    );
}

#[test]
#[cfg(megu_vanilla_data)]
fn redstone_sensors_daylight_tripwire_sculk_live_wire() {
    let _guard = crate::world_guard();
    let reg = breg().unwrap();
    let mut torches = BTreeMap::new();
    let prop = |world: &MemoryWorld, pos: RsPos, key: &str| {
        reg.get_prop(world.state_at(pos), key)
    };

    // --- Daylight detector: stored power is authoritative until the world
    // reports the environment, then the evaluator owns it. Normal mode
    // emits in daylight; inverted mode emits at night.
    let mut world = MemoryWorld::new(reg);
    let detector = RsPos(0, 0, 0);
    let dust = RsPos(0, 0, 1);
    world.states.insert(
        detector,
        registered(reg, "daylight_detector", &[("power", "0")]),
    );
    world
        .states
        .insert(dust, registered(reg, "redstone_wire", &[("power", "0")]));
    RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[detector]);
    world.drain_updates(&mut torches);
    assert_eq!(prop(&world, dust, "power").as_deref(), Some("0"));

    world.daylight.insert(detector, (15, 6_000, false, false));
    RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[detector]);
    assert_eq!(prop(&world, detector, "power").as_deref(), Some("15"));
    world.drain_updates(&mut torches);
    assert_eq!(prop(&world, dust, "power").as_deref(), Some("15"));

    // Inverted: dark at noon, lit at midnight (11 = 15 - max(0, 15 - 11)).
    world.apply_redstone_change(
        detector,
        registered(
            reg,
            "daylight_detector",
            &[("inverted", "true"), ("power", "0")],
        ),
        None,
    );
    RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[detector]);
    world.drain_updates(&mut torches);
    assert_eq!(prop(&world, detector, "power").as_deref(), Some("0"));
    assert_eq!(prop(&world, dust, "power").as_deref(), Some("0"));
    world.daylight.insert(detector, (15, 18_000, false, false));
    RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[detector]);
    assert_eq!(prop(&world, detector, "power").as_deref(), Some("11"));
    world.drain_updates(&mut torches);
    assert_eq!(prop(&world, dust, "power").as_deref(), Some("11"));

    // --- Tripwire hook: entity on the line powers the hook, the wire cells
    // and the dust beside the hook; clearing the entity shuts it off.
    let mut world = MemoryWorld::new(reg);
    let hook = RsPos(10, 0, 0);
    let cell = RsPos(11, 0, 0);
    let far_hook = RsPos(12, 0, 0);
    let dust = RsPos(10, 0, 1);
    world.states.extend([
        (
            RsPos(9, 0, 0),
            registered(reg, "stone", &[]),
        ),
        (
            hook,
            registered(
                reg,
                "tripwire_hook",
                &[("attached", "false"), ("facing", "east")],
            ),
        ),
        (cell, registered(reg, "tripwire", &[("disarmed", "false")])),
        (
            far_hook,
            registered(
                reg,
                "tripwire_hook",
                &[("attached", "true"), ("facing", "west")],
            ),
        ),
        (
            RsPos(13, 0, 0),
            registered(reg, "stone", &[]),
        ),
        (dust, registered(reg, "redstone_wire", &[("power", "0")])),
    ]);
    RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[hook]);
    world.drain_updates(&mut torches);
    assert_eq!(prop(&world, hook, "powered").as_deref(), Some("false"));
    assert_eq!(prop(&world, dust, "power").as_deref(), Some("0"));

    world.entities.push(RsContactEntity::physical(RsAabb {
        min: [11.25, 0.0, 0.25],
        max: [11.75, 1.0, 0.75],
    }));
    RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[hook]);
    assert_eq!(prop(&world, hook, "attached").as_deref(), Some("true"));
    assert_eq!(prop(&world, hook, "powered").as_deref(), Some("true"));
    assert_eq!(prop(&world, cell, "attached").as_deref(), Some("true"));
    assert_eq!(prop(&world, cell, "powered").as_deref(), Some("true"));
    world.drain_updates(&mut torches);
    assert_eq!(prop(&world, dust, "power").as_deref(), Some("15"));

    world.entities.clear();
    RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[hook]);
    world.drain_updates(&mut torches);
    assert_eq!(prop(&world, hook, "powered").as_deref(), Some("false"));
    assert_eq!(prop(&world, dust, "power").as_deref(), Some("0"));

    // --- Sculk sensor: a block_place vibration powers the dust for the
    // vanilla 30-tick pulse, then cools down and re-arms.
    let mut world = MemoryWorld::new(reg);
    let sensor = RsPos(20, 0, 0);
    let dust = RsPos(20, 0, 1);
    world.states.insert(sensor, registered(reg, "sculk_sensor", &[]));
    world
        .states
        .insert(dust, registered(reg, "redstone_wire", &[("power", "0")]));
    world.vibrations.insert(
        sensor,
        RsSculkVibration {
            event: "block_place".into(),
            distance: 2.0,
            wool_occluded: false,
            emitter_no_physics: false,
        },
    );
    RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[sensor]);
    assert_eq!(
        prop(&world, sensor, "sculk_sensor_phase").as_deref(),
        Some("active")
    );
    assert_eq!(prop(&world, sensor, "power").as_deref(), Some("12"));
    world.drain_updates(&mut torches);
    assert_eq!(prop(&world, dust, "power").as_deref(), Some("12"));

    world.advance(30, &mut torches);
    assert_eq!(
        prop(&world, sensor, "sculk_sensor_phase").as_deref(),
        Some("cooldown")
    );
    world.drain_updates(&mut torches);
    assert_eq!(prop(&world, dust, "power").as_deref(), Some("0"));
    world.advance(40, &mut torches);
    assert_eq!(
        prop(&world, sensor, "sculk_sensor_phase").as_deref(),
        Some("inactive")
    );

    // --- Calibrated sensor: 10-tick pulse, frequency filter on the amethyst
    // back face (`facing.opposite()` = South), which also emits 0 output,
    // while the front (`North`) and sides (`East`/`West`) emit power.
    let mut world = MemoryWorld::new(reg);
    let sensor = RsPos(30, 0, 0);
    let back_input = sensor.relative(RsDir::South); // facing.opposite() = amethyst input
    let front_out = sensor.relative(RsDir::North); // facing side emits output
    let loud = sensor.relative(RsDir::East);
    world.states.extend([
        (
            sensor,
            registered(
                reg,
                "calibrated_sculk_sensor",
                &[("facing", "north"), ("power", "0")],
            ),
        ),
        (
            back_input,
            registered(
                reg,
                "lever",
                &[("face", "floor"), ("powered", "true")],
            ),
        ),
        (
            front_out,
            registered(reg, "redstone_wire", &[("power", "0")]),
        ),
        (
            loud,
            registered(reg, "redstone_wire", &[("power", "0")]),
        ),
    ]);
    world.vibrations.insert(
        sensor,
        RsSculkVibration {
            event: "explode".into(), // frequency 15 = filter input
            distance: 2.0,
            wool_occluded: false,
            emitter_no_physics: false,
        },
    );
    RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[sensor]);
    assert_eq!(
        prop(&world, sensor, "sculk_sensor_phase").as_deref(),
        Some("active")
    );
    assert_eq!(prop(&world, sensor, "power").as_deref(), Some("14"));
    world.drain_updates(&mut torches);
    assert_eq!(prop(&world, loud, "power").as_deref(), Some("14"));
    assert_eq!(prop(&world, front_out, "power").as_deref(), Some("14"));
    // Output toward the amethyst back face (`facing.opposite()`) is always 0.
    let active_sensor = RsBlock::SculkSensor {
        calibrated: true,
        facing: RsDir::North,
        phase: RsSculkPhase::Active,
        power: 14,
        waterlogged: false,
    };
    assert_eq!(active_sensor.weak_signal(RsDir::South), 0);
    assert_eq!(active_sensor.weak_signal(RsDir::North), 14);

    // A filtered-out frequency never activates the sensor.
    world.vibrations.insert(
        sensor,
        RsSculkVibration {
            event: "lightning_strike".into(), // frequency 14 != filter 15
            distance: 1.0,
            wool_occluded: false,
            emitter_no_physics: false,
        },
    );
    world.advance(20, &mut torches);
    assert_eq!(
        prop(&world, sensor, "sculk_sensor_phase").as_deref(),
        Some("inactive")
    );
    world.vibrations.remove(&sensor);
    RedstoneWorldAdapter::new(reg, &mut world, &mut torches).propagate(&[sensor]);
    world.drain_updates(&mut torches);
    assert_eq!(
        prop(&world, sensor, "sculk_sensor_phase").as_deref(),
        Some("inactive")
    );
    assert_eq!(prop(&world, loud, "power").as_deref(), Some("0"));
}
