// SPDX-License-Identifier: LGPL-3.0-or-later
//! The pure redstone world adapter: `RedstoneBlockWorld`, per-dimension ticks
//! and the `RedstoneWorld`/`RedstoneUpdates` implementation.

use std::collections::{BTreeMap, BTreeSet, BTreeSet as RsBTreeSet, VecDeque};

#[cfg(all(test, megu_vanilla_data))]
use crate::analog::rs_neighbor_signal;
use crate::analog::{
    rs_comparator_signal, rs_push_block_of, rs_push_block_of_state, rs_tripwire_line,
    rs_tripwire_result, rs_wire_inputs, RsAnalogSource, RsMovingPiston, RsMovingPistonBe,
    RsPistonPlan, RsPistonRetract, RsPushBlock, RsTripwireCell, RsTripwireResult,
    RsTripwireWireResult,
};
use crate::block_registry::{block_behaviour_facts, BReg, Support};
use crate::engine::{
    rs_notify_block_update, rs_run_tick, rs_settle_wires, rs_update_device, RedstoneUpdates,
    RsTickPriority, RsTorchHistory,
};
#[cfg(all(test, megu_vanilla_data))]
use crate::types::RedStoneWireBlock;
use crate::types::{ComparatorBlock, RedstoneWorld, RsBlock, RsDir, RsPos, RsSculkVibration};
use crate::world_model::{
    moving_piston_landing, moving_piston_state, piston_base_state, piston_head_state,
    rs_block_from_state, rs_tripwire_cell_from_state, state_from_rs_block,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RsWorldTick {
    pub pos:  RsPos,
    pub block_id:  u32,
    pub delay:  u64,
    pub priority:  RsTickPriority,
}

/// A world view that can name the dimension it samples. `RedstoneBlockWorld`
/// implementors outside this file (the live dimensions) implement it
/// separately so mid-flight piston marks and build-height bounds key per
/// dimension; dimension-agnostic views keep the `None` default.
pub trait RsWorldDim {
    fn dim_id(&self) -> Option<crate::worldgen::DimId> {
        None
    }
}
/// A single dimension's block and block-entity storage, notification queue and
/// block tick scheduler. Callers drain queued notifications outside the write.
pub trait RedstoneBlockWorld: RsWorldDim {
    fn state_at(&self, pos: RsPos) -> u32;
    fn is_redstone_conductor(&self, pos: RsPos) -> bool;
    fn comparator_output(&self, pos: RsPos) -> u8;
    fn analog_signal(&self, pos: RsPos) -> Option<u8>;

    /// Return the analog signal of exactly one item frame facing this direction.
    fn item_frame_signal(&self, _pos: RsPos, _facing: RsDir) -> Option<u8> {
        None
    }

    /// Whether a jukebox at `pos` is currently playing a song (`JukeboxBlockEntity.isPlaying`).
    /// `None` falls back to the block state's `has_record` property.
    fn jukebox_is_playing(&self, _pos: RsPos) -> Option<bool> {
        None
    }

    /// Current viewer-driven redstone power (`min(viewer_count, 15)`) of a
    /// `minecraft:trapped_chest` at `pos` (`TrappedChestBlock.getSignal`).
    fn trapped_chest_power(&self, _pos: RsPos) -> u8 {
        0
    }

    /// `(sky_light, day_time, raining, thundering)` observed above a daylight
    /// detector, or `None` when the host cannot sample the sky; `None` keeps the
    /// stored `power` property authoritative.
    fn daylight_env(&self, _pos: RsPos) -> Option<(u8, i64, bool, bool)> {
        None
    }

    /// Whether an entity bounding box intersects the tripwire cell at `pos`.
    fn entity_intersects(&self, _pos: RsPos) -> bool {
        false
    }

    /// The vibration a sculk sensor at `pos` would hear, or `None`.
    fn sculk_vibration(&self, _pos: RsPos) -> Option<RsSculkVibration> {
        None
    }

    /// Apply the block state and any new comparator output before queuing notifications.
    /// An unchanged state and output can still request a comparator output notification.
    fn apply_redstone_change(&mut self, pos: RsPos, state: u32, comparator_output: Option<u8>);
    /// Deduplicate pending ticks by position and raw block id. Use the world
    /// scheduler's ordering and remove the request from pending before dispatch.
    fn schedule_redstone_tick(&mut self, tick: RsWorldTick);
    fn dispense_redstone(&mut self, pos: RsPos);

    /// Queue the `Level.playSound` event a `DoorBlock`/`TrapDoorBlock`/
    /// `FenceGateBlock` open/close flip emits, to be broadcast once the
    /// pass's staged writes commit. `name` is the bare sound-event id the
    /// behaviour facts carry for the block.
    fn queue_world_sound(&mut self, _pos: RsPos, _name: &str) {}

    /// `NoteBlock.playNote` at `pos`: the block event, the
    /// `above is air || custom_head` gate and the instrument sound, fired
    /// after the pass commits.
    fn play_note_block(&mut self, _pos: RsPos) {}

    /// `TntBlock` primed at `pos` — the cell is already staged to air; the
    /// host spawns the entity and plays `entity.tnt.primed`.
    fn ignite_tnt_cell(&mut self, _pos: RsPos) {}

    /// A `moving_piston` block entity still in flight at `pos`, read by
    /// `rs_piston_retraction_event` for the one-tick-pulse drop rule. `now`
    /// is the game tick the caller evaluates at.
    fn moving_piston_at(&self, _pos: RsPos, _now: u64) -> Option<RsMovingPiston> {
        None
    }

    /// `Level.setBlockEntity(newMovingBlockEntity(...))`: store the
    /// `PistonMovingBlockEntity` record the moving cell's world state points
    /// at — `moved_state`, `direction`, `extending`, `source` and the
    /// 0.0-progress clock the engine's retraction rule reads.
    fn mark_moving_piston(&mut self, _pos: RsPos, _be: RsMovingPistonBe) {}

    /// Remove and return the flight entity — `PistonBaseBlock.triggerEvent`'s
    /// `finalTick` inputs. The landing write is the caller's.
    fn take_moving_piston(&mut self, _pos: RsPos) -> Option<RsMovingPistonBe> {
        None
    }

    /// `moveBlocks`' `PushReaction.DESTROY` arm: `dropResources` plus the
    /// break effect the client plays (the `!FIRE` gate on
    /// `addDestroyBlockEffect` lives in the host). Registry worlds that keep
    /// no item pipeline record it for tests; the default drops it.
    fn piston_destroy(&mut self, _pos: RsPos, _state: u32) {}

    /// `Level.blockEvent`: the `ClientboundBlockEventPacket` a consumed
    /// piston event puts on the wire (`action` 0/1/2, `param` the facing's
    /// 3D data value). Registry-less hosts record or drop it.
    fn piston_event(&mut self, _pos: RsPos, _action: u8, _param: u8) {}

    /// `ServerLevel.isHandlingTick` for `checkIfExtend`'s sticky-drop
    /// decision: a live pass on the tick thread answers true. Worlds that
    /// cannot tell keep the `false` default.
    fn piston_handling_tick(&self) -> bool {
        false
    }

    /// `Level.setBlock` with vanilla's piston-flight write flags split from
    /// the neighbor/client cascade: `neighbors` runs the
    /// `neighborChanged`/mechanics fan-out, `clients` queues the block
    /// update. `moveBlocks` writes flight cells with flags 68/20 (neither),
    /// `toDestroy`/source clears with 18/82 (clients only) and the base's
    /// EXTENDED flip with 67 (both) — hosts with a single write path may
    /// ignore the split.
    fn apply_redstone_flight_change(
        &mut self,
        pos: RsPos,
        state: u32,
        comparator_output: Option<u8>,
        neighbors: bool,
        clients: bool,
    ) {
        let _ = (neighbors, clients);
        self.apply_redstone_change(pos, state, comparator_output);
    }

    /// `PistonBaseBlock.triggerEvent`'s `level.playSound`: extend plays
    /// `block.piston.extend`, retract `block.piston.contract`, at the base
    /// position to nearby clients.
    fn piston_sound(&mut self, _pos: RsPos, _extending: bool) {}
}


pub struct RedstoneWorldAdapter<'a, W> {
    pub reg:  &'a BReg,
    pub world:  &'a mut W,
    pub torches:  &'a mut BTreeMap<RsPos, RsTorchHistory>,
    pub build_height:  (i32, i32),
    /// Pistons whose block event failed to move cells during this adapter's
    /// pass — vanilla consumes a `PistonBaseBlock` event once per
    /// `neighborChanged` wave, so the mark lives exactly as long as the
    /// adapter (one update wave) does.
    pub consumed_piston_events:  BTreeSet<RsPos>,
}

pub fn redstone_build_height_from_dimension(dim: crate::worldgen::DimId) -> (i32, i32) {
    let min_y = dim.min_y();
    (min_y, min_y + dim.height())
}

impl<'a, W: RedstoneBlockWorld> RedstoneWorldAdapter<'a, W> {
    pub fn new(
        reg: &'a BReg,
        world: &'a mut W,
        torches: &'a mut BTreeMap<RsPos, RsTorchHistory>,
    ) -> Self {
        // Vanilla `Level.getMinBuildHeight`/`getMaxBuildHeight` are per
        // dimension; views that cannot name theirs keep the Overworld span.
        let build_height = world
            .dim_id()
            .map_or((-64, 320), redstone_build_height_from_dimension);
        Self::new_with_build_height(build_height, reg, world, torches)
    }

    pub fn new_with_build_height(
        build_height: (i32, i32),
        reg: &'a BReg,
        world: &'a mut W,
        torches: &'a mut BTreeMap<RsPos, RsTorchHistory>,
    ) -> Self {
        Self {
            reg,
            world,
            torches,
            build_height,
            consumed_piston_events: BTreeSet::new(),
        }
    }

    // Follow the connected dust network in either direction, including elevation
    // steps. A bounded seed neighborhood catches inputs through powered conductors.
    pub fn wire_network(&self, seeds: &RsBTreeSet<RsPos>) -> RsBTreeSet<RsPos> {
        let mut network = RsBTreeSet::new();
        let mut queue = VecDeque::new();
        for &pos in seeds {
            if matches!(self.redstone_block(pos), RsBlock::Wire(_)) {
                network.insert(pos);
                queue.push_back(pos);
            }
        }
        while let Some(pos) = queue.pop_front() {
            let inputs: RsBTreeSet<_> = rs_wire_inputs(self, pos).collect();
            for dir in RsDir::HORIZONTAL {
                let side = pos.relative(dir);
                for dy in -1..=1 {
                    let neighbor = RsPos(side.0, side.1 + dy, side.2);
                    if !matches!(self.redstone_block(neighbor), RsBlock::Wire(_))
                        || network.contains(&neighbor)
                    {
                        continue;
                    }
                    if inputs.contains(&neighbor)
                        || rs_wire_inputs(self, neighbor).any(|input| input == pos)
                    {
                        network.insert(neighbor);
                        queue.push_back(neighbor);
                    }
                }
            }
        }
        network
    }

    /// Settle dust touched by the changed positions before evaluating nearby devices.
    /// The host supplies the new origin states and owns the queued notifications and ticks.
    pub fn propagate(&mut self, origins: &[RsPos]) {
        let mut inspect = RsBTreeSet::new();
        rs_extend_neighborhood(&mut inspect, origins.iter().copied());
        let network = self.wire_network(&inspect);
        rs_settle_wires(self, network.iter().copied());
        rs_extend_neighborhood(&mut inspect, network);
        for pos in inspect {
            let block = self.redstone_block(pos);
            rs_update_device(self, pos, block);
        }
    }

    /// Refresh dust geometry when its surroundings change.
    pub fn refresh_wire_shape(&mut self, pos: RsPos) {
        if let RsBlock::Wire(wire) = self.redstone_block(pos) {
            let updated = wire.with_connections(self, pos);
            if updated != wire {
                self.set_component(pos, RsBlock::Wire(updated));
            }
        }
    }

    /// Block-state analog families the host's `analog_signal` hook does not
    /// own: cake, composter, cauldrons, end portal frames, respawn anchors,
    /// beehives and the copper-bulb oxidation variants — every one overrides
    /// `hasAnalogOutputSignal` in 1.21.1, so an empty source still reports
    /// `Some`, which correctly suppresses the through-conductor read.
    /// `hasAnalogOutputSignal` block-entity families with no live record read
    /// 0, exactly like vanilla's failed `instanceof` guard. Detector rails,
    /// sculk sensors and candle cakes also carry analog output but need data
    /// this view cannot see; they keep the `None` fallthrough.
    pub fn registry_analog_signal(&self, pos: RsPos) -> Option<u8> {
        let state = self.world.state_at(pos);
        let name = self.reg.name_of(state);
        let path = name.rsplit_once(':').map_or(name, |(_, path)| path);
        let level = |key: &str| -> Option<u8> { self.reg.get_prop(state, key)?.parse().ok() };
        let truthy = |key: &str| self.reg.get_prop(state, key).as_deref() == Some("true");
        let source = match path {
            "cake" => RsAnalogSource::Cake { bites: level("bites")? },
            "composter" => RsAnalogSource::Composter {
                level: level("level")?,
            },
            "water_cauldron" | "powder_snow_cauldron" => RsAnalogSource::LayeredCauldron {
                level: level("level")?,
            },
            "lava_cauldron" => RsAnalogSource::LavaCauldron,
            "end_portal_frame" => RsAnalogSource::EndPortalFrame { eye: truthy("eye") },
            "respawn_anchor" => RsAnalogSource::RespawnAnchor {
                charges: level("charges")?,
            },
            "beehive" | "bee_nest" => RsAnalogSource::Beehive {
                honey_level: level("honey_level")?,
            },
            _ if path.ends_with("copper_bulb") => RsAnalogSource::CopperBulb {
                lit: truthy("lit"),
            },
            // Block-entity families with no live record read their vanilla
            // empty-source value: no book, no disc, no last slot, an empty
            // container. `crafter` and `brewing_stand` have no block-state
            // model here at all, so they keep the constant-0 answer (0 filled
            // and 0 disabled crafter slots, 0 bottles). This list is the one
            // hand-maintained shape left in the analog path: 1.21.1 answers
            // `hasAnalogOutputSignal` per block class and the extracted facts
            // carry no such column yet, so a `hasAnalogOutputSignal` predicate
            // in `tools/block_behaviour_facts.py` is the missing extractor that
            // would replace it (recorded as debt, not parity).
            "lectern" => RsAnalogSource::Lectern {
                has_book: false,
                page: 0,
                page_count: 0,
            },
            "jukebox" => RsAnalogSource::Jukebox { song_output: None },
            "chiseled_bookshelf" => RsAnalogSource::ChiseledBookshelf { last_slot: None },
            "decorated_pot" => RsAnalogSource::DecoratedPot {
                count: 0,
                max_stack: 1,
            },
            "command_block" | "chain_command_block" | "repeating_command_block" => {
                RsAnalogSource::CommandBlock { success_count: 0 }
            }
            "detector_rail" => RsAnalogSource::DetectorRail { cart_signal: 0 },
            "sculk_sensor" | "calibrated_sculk_sensor" => RsAnalogSource::SculkSensor {
                frequency: if self.reg.get_prop(state, "sculk_sensor_phase").as_deref()
                    == Some("active")
                {
                    level("power").unwrap_or(0)
                } else {
                    0
                },
            },
            "crafter" => RsAnalogSource::Crafter { signal: 0 },
            "brewing_stand" => RsAnalogSource::Container {
                slots: Vec::new(),
                num_slots: 5,
            },
            // Every remaining `Container` block entity: the slot count is
            // `Container.getContainerSize()` from
            // `assets/block_behaviour_facts_1211.json`, and an empty container
            // reads 0 through `Container.getRedstoneSignalFromContainer`. The
            // contents themselves live in the block-entity store, which the
            // host's `analog_signal` hook reads before this fallback runs; no
            // fabricated slot count stands in for a size the fact already
            // carries. The families above are matched first because they keep
            // per-family state (`last_slot`, `song_output`, `success_count`) a
            // container fill cannot see.
            _ => {
                let slots = block_behaviour_facts()
                    .and_then(|facts| facts.block(path))
                    .filter(|fact| fact.container_slots > 0)?
                    .container_slots;
                RsAnalogSource::Container {
                    slots: Vec::new(),
                    num_slots: usize::from(slots),
                }
            }
        };
        Some(rs_comparator_signal(&source))
    }

    /// Evaluate the receiver of a neighbor notification.
    #[cfg(all(test, megu_vanilla_data))]
    pub fn neighbor_changed(&mut self, pos: RsPos) {
        let block = self.redstone_block(pos);
        if let RsBlock::Wire(wire) = block {
            let direct = rs_neighbor_signal(self, pos, false);
            let power = if direct == 15 {
                direct
            } else {
                let wire_input = rs_wire_inputs(self, pos)
                    .filter_map(|input| match self.redstone_block(input) {
                        RsBlock::Wire(wire) => Some(wire.power),
                        _ => None,
                    })
                    .max()
                    .unwrap_or(0);
                direct.max(wire_input.saturating_sub(1))
            };
            if power != wire.power {
                self.set_component(pos, RsBlock::Wire(RedStoneWireBlock { power, ..wire }));
            }
        } else {
            rs_update_device(self, pos, block);
        }
    }

    pub fn run_scheduled_tick(&mut self, pos: RsPos, block_id: u32, now: u64) {
        if self
            .reg
            .block_id_of(self.world.state_at(pos))
            .map(|id| id as u32)
            == Some(block_id)
        {
            rs_run_tick(self, pos, now);
        }
    }
}

impl<W: RedstoneBlockWorld> RedstoneWorld for RedstoneWorldAdapter<'_, W> {
    fn build_height(&self) -> (i32, i32) {
        self.build_height
    }

    fn redstone_block(&self, pos: RsPos) -> RsBlock {
        match rs_block_from_state(self.reg, self.world.state_at(pos)) {
            RsBlock::Comparator(comparator) => RsBlock::Comparator(ComparatorBlock {
                output: self.world.comparator_output(pos),
                ..comparator
            }),
            RsBlock::Jukebox { playing } => RsBlock::Jukebox {
                playing: self.world.jukebox_is_playing(pos).unwrap_or(playing),
            },
            RsBlock::TrappedChest { .. } => RsBlock::TrappedChest {
                power: self.world.trapped_chest_power(pos).min(15),
            },
            block => block,
        }
    }

    fn is_redstone_conductor(&self, pos: RsPos) -> bool {
        self.world.is_redstone_conductor(pos)
    }

    fn is_face_sturdy(&self, pos: RsPos, face: RsDir) -> bool {
        self.reg
            .is_face_sturdy(self.world.state_at(pos), face as u8, Support::Full)
    }

    fn allows_wire_step_up(&self, pos: RsPos) -> bool {
        self.supports_wire_on_top(pos)
            || self
                .reg
                .in_tag(self.world.state_at(pos), "minecraft:trapdoors")
    }

    fn container_analog_signal(&self, pos: RsPos) -> Option<u8> {
        self.world
            .analog_signal(pos)
            .or_else(|| self.registry_analog_signal(pos))
    }

    fn item_frame_signal(&self, pos: RsPos, facing: RsDir) -> Option<u8> {
        self.world.item_frame_signal(pos, facing)
    }

    fn daylight_env(&self, pos: RsPos) -> Option<(u8, i64, bool, bool)> {
        self.world.daylight_env(pos)
    }

    fn tripwire_line(&self, pos: RsPos, facing: RsDir) -> Option<RsTripwireResult> {
        // Vanilla `TripWireHookBlock.calculateState`: the near hook must be
        // mounted on a sturdy wall, and the far hook only needs to face back
        // toward this hook and be mounted on its own sturdy wall (it does not
        // need `attached=true` beforehand).
        if !self.is_face_sturdy(pos.relative(facing.opposite()), facing) {
            return Some(rs_tripwire_result(false, false, Vec::new()));
        }
        let mut cells = Vec::new();
        let mut cursor = pos;
        for _ in 0..41 {
            cursor = cursor.relative(facing);
            let mut cell = rs_tripwire_cell_from_state(self.reg, self.world.state_at(cursor))?;
            match &mut cell {
                RsTripwireCell::Wire {
                    entity_intersects, ..
                } => {
                    *entity_intersects = self.world.entity_intersects(cursor);
                }
                RsTripwireCell::Hook {
                    facing: hook_facing,
                    attached,
                } => {
                    *attached = self
                        .is_face_sturdy(cursor.relative(hook_facing.opposite()), *hook_facing);
                }
                RsTripwireCell::Other => {}
            }
            let end = !matches!(cell, RsTripwireCell::Wire { .. });
            cells.push(cell);
            if end {
                break;
            }
        }
        Some(rs_tripwire_line(facing, &cells))
    }

    fn sculk_vibration(&self, pos: RsPos) -> Option<RsSculkVibration> {
        self.world.sculk_vibration(pos)
    }

    /// `PistonBaseBlock.isPushable` over real registry states: modeled blocks
    /// keep their `RsBlock` answer, everything else classifies by its 1.21.1
    /// name, destroy speed and `EntityBlock` flag — the data that makes
    /// ordinary blocks (stone, dirt, planks, wool) pushable and chests,
    /// obsidian and command blocks immovable.
    fn piston_push_block(&self, pos: RsPos) -> RsPushBlock {
        match self.redstone_block(pos) {
            RsBlock::RegistryState(state) => rs_push_block_of_state(self.reg, state),
            block => rs_push_block_of(block),
        }
    }

    fn moving_piston_at(&self, pos: RsPos, now: u64) -> Option<RsMovingPiston> {
        self.world.moving_piston_at(pos, now)
    }

    fn piston_handling_tick(&self) -> bool {
        self.world.piston_handling_tick()
    }
}

impl<W: RedstoneBlockWorld> RedstoneWorldAdapter<'_, W> {
    /// `moveBlocks`' per-cell loop: `toDestroy` cells drop through
    /// `piston_destroy` then go air; `toMove` cells (reversed so a line
    /// cannot clobber itself) leave `moving_piston` + a
    /// `PistonMovingBlockEntity` carrying their pre-move state at the
    /// destination; sources that are not another cell's destination go air.
    /// Every write keeps vanilla's `Level.setBlock` flags: flight cells 68
    /// (neither neighbors nor clients), `toDestroy`/source clears 18/82
    /// (clients only) — the drain turns them into quiet writes.
    pub fn apply_move_cells(
        &mut self,
        facing: RsDir,
        extending: bool,
        plan: &RsPistonPlan,
        moving: Option<u32>,
        now: u64,
    ) {
        let air = state_from_rs_block(self.reg, &RsBlock::Air)
            .unwrap_or_else(|| self.reg.state_of("minecraft:air", None));
        let push_dir = if extending { facing } else { facing.opposite() };
        for &cell in plan.to_destroy.iter().rev() {
            let state = self.world.state_at(cell);
            self.world.piston_destroy(cell, state);
            // flag 18 = KNOWN_SHAPE|CLIENTS.
            self.world
                .apply_redstone_flight_change(cell, air, None, false, true);
        }
        for &cell in plan.to_move.iter().rev() {
            let state = self.world.state_at(cell);
            let dst = cell.relative(push_dir);
            if let Some(mv) = moving {
                // flag 68 = MOVE_BY_PISTON|INVISIBLE.
                self.world
                    .apply_redstone_flight_change(dst, mv, None, false, false);
                self.world.mark_moving_piston(
                    dst,
                    RsMovingPistonBe {
                        moved_state: state,
                        direction: facing,
                        extending,
                        source: false,
                        progress: 0.0,
                        progress_o: 0.0,
                        last_ticked: now,
                    },
                );
            }
        }
        // `Level.setBlock(src, air, 82)` for sources that are not also a
        // destination — a source is covered exactly when `cell - push_dir`
        // is itself being pushed.
        for &cell in &plan.to_move {
            if !plan.to_move.iter().any(|&src| src.relative(push_dir) == cell) {
                // flag 82 = MOVE_BY_PISTON|KNOWN_SHAPE|CLIENTS.
                self.world
                    .apply_redstone_flight_change(cell, air, None, false, true);
            }
        }
    }
}


impl<W: RedstoneBlockWorld> RedstoneUpdates for RedstoneWorldAdapter<'_, W> {
    fn set_component(&mut self, pos: RsPos, block: RsBlock) {
        let state = self.world.state_at(pos);
        let updated = state_from_rs_block(self.reg, &block)
            .expect("redstone update must encode valid registry properties");
        assert_eq!(self.reg.block_id_of(state), self.reg.block_id_of(updated));
        let output = match block {
            RsBlock::Comparator(comparator)
                if comparator.output != self.world.comparator_output(pos) =>
            {
                Some(comparator.output)
            }
            _ => None,
        };
        if updated != state || matches!(block, RsBlock::Comparator(_)) {
            self.world.apply_redstone_change(pos, updated, output);
        }
        if updated != state {
            rs_notify_block_update(self, pos);
        }
    }

    fn schedule(&mut self, pos: RsPos, delay: u64, priority: RsTickPriority) {
        if let Some(block_id) = self.reg.block_id_of(self.world.state_at(pos)) {
            self.world.schedule_redstone_tick(RsWorldTick {
                pos,
                block_id: block_id as u32,
                delay,
                priority,
            });
        }
    }

    fn torch_histories(&mut self) -> &mut BTreeMap<RsPos, RsTorchHistory> {
        self.torches
    }

    fn dispense(&mut self, pos: RsPos) {
        self.world.dispense_redstone(pos);
    }

    fn update_tripwire_cell(&mut self, pos: RsPos, wire: RsTripwireWireResult) {
        let state = self.world.state_at(pos);
        if self.reg.name_of(state) != "minecraft:tripwire" {
            return;
        }
        let updated = self.reg.with_prop(
            self.reg
                .with_prop(state, "attached", &wire.attached.to_string()),
            "powered",
            &wire.powered.to_string(),
        );
        if updated != state {
            self.world.apply_redstone_change(pos, updated, None);
        }
    }

    fn piston_event_consumed(&self, pos: RsPos) -> bool {
        self.consumed_piston_events.contains(&pos)
    }

    fn consume_piston_event(&mut self, pos: RsPos) {
        self.consumed_piston_events.insert(pos);
    }

    /// `Level.playSound` for the powerable families: the event name comes
    /// from the behaviour facts' `openSound`/`closeSound` columns (the jar's
    /// `BlockSetType`/`WoodType` accessors), never a name-shaped table.
    fn powerable_sound(&mut self, pos: RsPos, opened: bool) {
        let state = self.world.state_at(pos);
        let name = self.reg.name_of(state);
        let path = name.rsplit_once(':').map_or(name, |(_, path)| path);
        let Some(event) = block_behaviour_facts()
            .and_then(|facts| facts.block(path))
            .and_then(|fact| {
                if opened {
                    fact.open_sound
                } else {
                    fact.close_sound
                }
            })
        else {
            return;
        };
        self.world.queue_world_sound(pos, event);
    }

    /// `NoteBlock.playNote` — the host owns the block event, the gate and
    /// the sound broadcast.
    fn play_note_block(&mut self, pos: RsPos) {
        self.world.play_note_block(pos);
    }

    /// `BellBlock.attemptToRing` — emits `Level.blockEvent(pos, bell, 1, facing)`
    /// through the host's block-event queue and plays `block.bell.use`.
    fn ring_bell(&mut self, pos: RsPos, facing: RsDir) {
        self.world.piston_event(pos, 1, facing as u8);
        self.world.queue_world_sound(pos, "block.bell.use");
    }

    /// `TntBlock.neighborChanged`: `explode` then `removeBlock` — the air
    /// write stages like every other component write and the entity spawn
    /// is queued for the host's post-commit drain.
    fn ignite_tnt(&mut self, pos: RsPos) {
        if !matches!(self.redstone_block(pos), RsBlock::Tnt { .. }) {
            return;
        }
        let air = state_from_rs_block(self.reg, &RsBlock::Air)
            .unwrap_or_else(|| self.reg.state_of("minecraft:air", None));
        self.world.apply_redstone_change(pos, air, None);
        self.world.ignite_tnt_cell(pos);
    }


    /// `PistonBaseBlock.triggerEvent` + `moveBlocks` over real registry
    /// states: pushed cells and the head become `moving_piston` block states
    /// carrying `PistonMovingBlockEntity` records (`RsMovingPistonBe`), the
    /// base itself turns into `moving_piston` on retraction, and the block
    /// event goes on the wire. `finalTick` landings run while the cell still
    /// reads `moving_piston`, like vanilla's explicit calls.
    ///
    /// `TYPE` on `moving_piston` states: pushed cells always carry `normal`
    /// (`MovingPistonBlock`'s default property — `moveBlocks` never sets it);
    /// only the head entity and the retraction's base entity carry the
    /// piston's own type.
    fn apply_piston_plan(
        &mut self,
        pos: RsPos,
        facing: RsDir,
        extending: bool,
        plan: &RsPistonPlan,
        retract: RsPistonRetract,
        drop_pulled: bool,
        now: u64,
    ) -> bool {
        let air = state_from_rs_block(self.reg, &RsBlock::Air)
            .unwrap_or_else(|| self.reg.state_of("minecraft:air", None));
        let head = pos.relative(facing);
        let sticky = matches!(
            self.redstone_block(pos),
            RsBlock::Piston { sticky: true, .. }
        );
        let moving_pushed = moving_piston_state(self.reg, facing, false);
        let moving_head = moving_piston_state(self.reg, facing, sticky);
        if extending {
            // `moveBlocks(true)`: destroy/moved cells first, then the head's
            // source entity carrying the `piston_head` state, then
            // `triggerEvent`'s flag-67 `extended=true` write on the base.
            self.apply_move_cells(facing, true, plan, moving_pushed, now);
            if let (Some(mv), Some(head_state)) =
                (moving_head, piston_head_state(self.reg, facing, sticky))
            {
                // flag 68 for the head's flight cell too.
                self.world
                    .apply_redstone_flight_change(head, mv, None, false, false);
                self.world.mark_moving_piston(
                    head,
                    RsMovingPistonBe {
                        moved_state: head_state,
                        direction: facing,
                        extending: true,
                        source: true,
                        progress: 0.0,
                        progress_o: 0.0,
                        last_ticked: now,
                    },
                );
            }
            if let Some(base) = piston_base_state(self.reg, sticky, facing, true) {
                // flag 67 = MOVE_BY_PISTON|CLIENTS|NEIGHBORS — the full write.
                self.world.apply_redstone_change(pos, base, None);
            }
            self.world.piston_sound(pos, true);
            self.world.piston_event(pos, 0, facing as u8);
        } else {
            // `triggerEvent` retract order: `finalTick` a `moving_piston`
            // entity already at the head cell (a mid-flight extension lands
            // instantly — `dsy.k()`), then the base swaps to `moving_piston`
            // carrying the retracted default state. `finalTick` only writes
            // while the cell still reads `moving_piston`.
            let head_is_flight =
                self.reg.name_of(self.world.state_at(head)) == "minecraft:moving_piston";
            if let Some(be) = self.world.take_moving_piston(head) {
                if head_is_flight {
                    let landed = if be.source {
                        air
                    } else {
                        moving_piston_landing(self.reg, &be)
                    };
                    self.world.apply_redstone_change(head, landed, None);
                }
            }
            if let (Some(mv), Some(base)) =
                (moving_head, piston_base_state(self.reg, sticky, facing, false))
            {
                // flag 20 suppresses the automatic cascade, but vanilla then
                // calls `Level.blockUpdated(pos, MOVING_PISTON)` explicitly —
                // neighbors DO re-evaluate while clients get no block update
                // (their own `triggerEvent` predicts the flight).
                self.world
                    .apply_redstone_flight_change(pos, mv, None, true, false);
                self.world.mark_moving_piston(
                    pos,
                    RsMovingPistonBe {
                        moved_state: base,
                        direction: facing,
                        extending: false,
                        source: true,
                        progress: 0.0,
                        progress_o: 0.0,
                        last_ticked: now,
                    },
                );
            }
            let event = if drop_pulled { 2 } else { 1 };
            // The sticky arm's two-out check runs for every sticky
            // retraction before the pull gate: a qualifying extending
            // `moving_piston` entity `finalTick`s in place (`pulledBack`)
            // and skips `moveBlocks`/`removeBlock` entirely.
            let mut pulled_back = false;
            if sticky {
                let two_out = pos.steps(facing, 2);
                let qualifies = self
                    .reg
                    .name_of(self.world.state_at(two_out))
                    == "minecraft:moving_piston"
                    && self
                        .world
                        .moving_piston_at(two_out, now)
                        .is_some_and(|m| m.direction == facing && m.extending);
                if qualifies {
                    if let Some(be) = self.world.take_moving_piston(two_out) {
                        let landed = if be.source {
                            air
                        } else {
                            moving_piston_landing(self.reg, &be)
                        };
                        self.world.apply_redstone_change(two_out, landed, None);
                        pulled_back = true;
                    }
                }
            }
            if !pulled_back {
                match retract {
                    RsPistonRetract::Pull => {
                        // `moveBlocks(false)` prelude: a `piston_head` still
                        // at the head cell goes first (flag 20).
                        if self.reg.name_of(self.world.state_at(head))
                            == "minecraft:piston_head"
                        {
                            self.world
                                .apply_redstone_flight_change(head, air, None, false, false);
                        }
                        self.apply_move_cells(facing, false, plan, moving_pushed, now);
                    }
                    RsPistonRetract::RemoveHead => {
                        // `removeBlock(head, false)` — the full-notify air
                        // write; covers non-sticky bases, the sticky gate
                        // failing and the action-2 drop alike.
                        self.world.apply_redstone_change(head, air, None);
                    }
                    // `moveBlocks(false)`'s prelude still vacated a stale
                    // `piston_head` at the head cell (flag 20) before the
                    // failed resolve; the plan cells stay untouched.
                    RsPistonRetract::Ignored => {
                        if self.reg.name_of(self.world.state_at(head))
                            == "minecraft:piston_head"
                        {
                            self.world
                                .apply_redstone_flight_change(head, air, None, false, false);
                        }
                    }
                }
            }
            self.world.piston_sound(pos, false);
            self.world.piston_event(pos, event, facing as u8);
        }
        true
    }
}
pub fn rs_extend_neighborhood(
    positions: &mut RsBTreeSet<RsPos>,
    origins: impl IntoIterator<Item = RsPos>,
) {
    for RsPos(x, y, z) in origins {
        for dx in -2..=2 {
            for dy in -2..=2 {
                for dz in -2..=2 {
                    positions.insert(RsPos(x + dx, y + dy, z + dz));
                }
            }
        }
    }
}
