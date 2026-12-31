// SPDX-License-Identifier: LGPL-3.0-or-later
//! The pure redstone simulation engine: update/notification traits, device
//! updates and scheduled ticks.

#[cfg(test)]
use std::cmp::Reverse;
use std::collections::{BTreeMap, VecDeque};
#[cfg(test)]
use std::collections::{BTreeSet, BinaryHeap};

#[cfg(test)]
use crate::analog::{RsAnalogSource, RsMovingPiston, RsMovingPistonBe, RsTripwireResult};
use crate::analog::{
    rs_daylight_detector_signal, rs_diode_rear_input, rs_neighbor_signal, rs_piston_apply,
    rs_sculk_sensor_evaluate, rs_signal_from, rs_wire_inputs, RsPistonPlan, RsPistonRetract,
    RsSculkPhase, RsTripwireWireResult,
};
#[cfg(test)]
use crate::types::RsSculkVibration;
use crate::types::{
    ComparatorBlock, RedstoneWorld, RepeaterBlock, RsBlock, RsComparatorMode, RsDir, RsDoorHalf,
    RsPos, RsRailShape, RS_NEIGHBOR_UPDATE_ORDER,
};

// ---------- Vanilla 1.21.1 observer (dlj) ----------

/// `ObserverBlock`: the 2-game-tick delay between scheduling and each state
/// flip, which is also the whole powered pulse width.
pub const RS_OBSERVER_PULSE_TICKS: u64 = 2;

/// Vanilla `ObserverBlock.updateShape`: a change at the observed face
/// schedules the next tick, but only while unpowered — a lit observer ignores
/// further updates until its pulse ends.
pub fn rs_observer_neighbor_update(world: &mut impl RedstoneUpdates, pos: RsPos, changed: RsPos) {
    let RsBlock::Observer { facing, powered } = world.redstone_block(pos) else {
        return;
    };
    if !powered && pos.relative(facing) == changed {
        world.schedule(pos, RS_OBSERVER_PULSE_TICKS, RsTickPriority::Normal);
    }
}

/// Vanilla's `updateShape` fan-out from the *changed* cell: only the observer
/// whose facing points at `changed` may fire, which is exactly what
/// `rs_observer_neighbor_update` checks per candidate position. Hosts call
/// this wherever a block is replaced; the sim's own writers call it too, so
/// observer pulses ride the same entry path as every other notification.
pub fn rs_notify_block_update(world: &mut impl RedstoneUpdates, changed: RsPos) {
    for dir in RS_NEIGHBOR_UPDATE_ORDER {
        rs_observer_neighbor_update(world, changed.relative(dir), changed);
    }
}

/// Vanilla `PistonBaseBlock.getNeighborSignal` (`dsv.a(ddm, jd, ji)` in the
/// 1.21.1 server jar, sha1 a8ae1f986e20cc91442b6b2b64d62bcd065618d7 — not the
/// sha1 this file's header pins) polls three cell sets and stops at the first
/// hit:
///
/// 1. the piston's six neighbours except the cell it faces;
/// 2. the piston's own cell, read toward DOWN;
/// 3. the five neighbours of the phantom cell above the piston — that cell is
///    skipped in its own scan, so a source two cells up still reaches the
///    piston while the piston cell is left to pass 2.
///
/// Each read is `SignalGetter.hasSignal` = `getSignal(...) > 0`, and
/// `getSignal` is the cell's own weak signal plus, when the cell conducts, the
/// strongest `getDirectSignal` of its six neighbours: [`rs_signal_from`] with
/// dust switched on. Vanilla passes the direction pointing from the receiver to
/// the polled cell, which is the opposite of this file's `toward`.
///
/// Pass 2 cannot fire: it reads the piston's own block state, vanilla registers
/// `piston`/`sticky_piston` with `isRedstoneConductor = never`
/// (`crate::block_registry::BReg::is_redstone_conductor`, pinned across all
/// 26,684 states of the jar), and `PistonBaseBlock` overrides neither
/// `getSignal` nor `getDirectSignal`. The registration is load-bearing rather
/// than incidental — a conducting piston would make pass 2 relay every
/// neighbour of the piston and so undo the facing exclusion from pass 1. The
/// pass stays because parity is with the bytecode, not with the behaviour
/// reachable today.
pub fn is_piston_powered(world: &impl RedstoneWorld, pos: RsPos, facing: RsDir) -> bool {
    if RsDir::ALL.into_iter().any(|dir| {
        dir != facing && rs_signal_from(world, pos.relative(dir), dir.opposite(), true) != 0
    }) {
        return true;
    }
    if rs_signal_from(world, pos, RsDir::Up, true) != 0 {
        return true;
    }
    RsDir::ALL.into_iter().any(|dir| {
        dir != RsDir::Down
            && rs_signal_from(world, pos.above().relative(dir), dir.opposite(), true) != 0
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(i8)]
pub enum RsTickPriority {
    ExtremelyHigh = -3,
    VeryHigh = -2,
    High = -1,
    Normal = 0,
}

#[derive(Default)]
pub struct RsTorchHistory {
    pub shutoffs: VecDeque<u64>,
}

impl RsTorchHistory {
    pub const DELAY: u64 = 2;
    pub const BURNOUT_WINDOW: u64 = 60;
    pub const BURNOUT_THRESHOLD: usize = 8;
    pub const COOLDOWN: u64 = 160;

    pub fn record_shutoff(&mut self, now: u64) -> bool {
        // Mojang's toggle log records lit-to-unlit updates, including the 60 GT boundary.
        while self
            .shutoffs
            .front()
            .is_some_and(|&tick| now - tick > Self::BURNOUT_WINDOW)
        {
            self.shutoffs.pop_front();
        }
        self.shutoffs.push_back(now);
        self.shutoffs.len() >= Self::BURNOUT_THRESHOLD
    }

    pub fn is_burned_out(&self, now: u64) -> bool {
        self.shutoffs
            .iter()
            .rev()
            .nth(Self::BURNOUT_THRESHOLD - 1)
            .is_some_and(|&tick| now - tick <= Self::BURNOUT_WINDOW)
    }
}

pub trait RedstoneUpdates: RedstoneWorld {
    fn set_component(&mut self, pos: RsPos, block: RsBlock);
    fn schedule(&mut self, pos: RsPos, delay: u64, priority: RsTickPriority);
    fn torch_histories(&mut self) -> &mut BTreeMap<RsPos, RsTorchHistory>;
    fn dispense(&mut self, pos: RsPos);
    /// Write a tripwire cell's `attached`/`powered` properties. Hosts that let
    /// the entity tick own those flags keep the default no-op.
    fn update_tripwire_cell(&mut self, _pos: RsPos, _wire: RsTripwireWireResult) {}
    /// Move the cells `rs_piston_resolve` decided on: `to_destroy` cells break,
    /// `to_move` cells shift one step in the push direction as real
    /// `moving_piston` flight entities, and the piston head cell transitions.
    /// `retract` is the sticky arm's outcome — `Pull` moves `plan`'s cells,
    /// `RemoveHead` runs vanilla `removeBlock(head)`, `Ignored` keeps the
    /// plan untouched but still clears the prelude head. `drop_pulled` is
    /// the one-tick-pulse case where the pushed block stays where it landed
    /// (block-event action 2 on the wire). `now` is the game tick the move
    /// applies at — hosts stamp `moving_piston` flight markers with it.
    /// Hosts that cannot rewrite blocks report `false`, which keeps the
    /// piston's `extended` flag off — a move must never half-apply.
    #[allow(clippy::too_many_arguments)]
    fn apply_piston_plan(
        &mut self,
        _pos: RsPos,
        _facing: RsDir,
        _extending: bool,
        _plan: &RsPistonPlan,
        _retract: RsPistonRetract,
        _drop_pulled: bool,
        _now: u64,
    ) -> bool {
        false
    }

    /// Vanilla `blockEvent` fires once per `neighborChanged` pass: a piston
    /// event whose resolve could not move is consumed and only re-arms on the
    /// next update, never in a tight same-tick loop. Hosts that simulate the
    /// device event queue track the consumed positions for the current tick.
    fn piston_event_consumed(&self, _pos: RsPos) -> bool {
        false
    }

    /// Record that `pos`'s piston event ran and failed to apply; suppresses
    /// re-scheduling until the host's next update pass clears the mark.
    fn consume_piston_event(&mut self, _pos: RsPos) {}

    /// `DoorBlock`/`TrapDoorBlock`/`FenceGateBlock.neighborChanged` emit
    /// `Level.playSound` (and the `block_open`/`block_close` game event)
    /// exactly when `OPEN` flips; `opened` is the new flag. Hosts without a
    /// sound surface keep the no-op.
    fn powerable_sound(&mut self, _pos: RsPos, _opened: bool) {}

    /// `NoteBlock.neighborChanged`'s rising edge fires `playNote` — the host
    /// owns the block event, the `above is air || custom_head` gate and the
    /// instrument sound.
    fn play_note_block(&mut self, _pos: RsPos) {}

    /// `BellBlock.neighborChanged`'s rising edge calls `attemptToRing`: emits
    /// `Level.blockEvent(pos, block, 1, facing.get3DDataValue())` and plays
    /// `block.bell.use`.
    fn ring_bell(&mut self, _pos: RsPos, _facing: RsDir) {}

    /// `TntBlock.neighborChanged`: a signal at the cell removes the block
    /// and primes the entity (`TntBlock.explode` + `removeBlock`). The host
    /// owns the cell clear and the spawn; hosts that cannot spawn keep the
    /// no-op.
    fn ignite_tnt(&mut self, _pos: RsPos) {}

    /// `Level.updateNeighbourForOutputSignal`: an analog-output source at `pos`
    /// changed (container contents, cauldron fill, copper bulb toggle, ...).
    /// Vanilla wakes the comparator on each horizontal neighbor, and — when
    /// that neighbor is a solid redstone conductor — the comparator two cells
    /// out, which is how comparators read analog signals through a block.
    /// Only comparators are notified; the scheduled tick re-evaluates drift.
    fn update_neighbour_for_output_signal(&mut self, pos: RsPos)
    where
        Self: Sized,
    {
        for dir in RsDir::HORIZONTAL {
            let neighbor = pos.relative(dir);
            let block = self.redstone_block(neighbor);
            if matches!(block, RsBlock::Comparator(_)) {
                rs_update_device(self, neighbor, block);
            } else if self.is_redstone_conductor(neighbor) {
                let behind = neighbor.relative(dir);
                let block = self.redstone_block(behind);
                if matches!(block, RsBlock::Comparator(_)) {
                    rs_update_device(self, behind, block);
                }
            }
        }
    }
}

#[cfg(test)]
pub type RsScheduledTick = Reverse<(u64, RsTickPriority, u64, RsPos)>;

/// `RedstoneLampBlock.neighborChanged` — a lamp stays lit this long after its
/// power cut before `tick` reads `powered` again.
pub const RS_LAMP_OFF_TICKS: u64 = 4;
/// `DispenserBlock.neighborChanged` / `DropperBlock.neighborChanged`.
pub const RS_DISPENSER_TICKS: u64 = 4;
/// `SculkSensorBlockEntity` — the cooldown phase length and the active phase
/// lengths (`calibrated` variants listen half as long).
pub const RS_SCULK_COOLDOWN_TICKS: u64 = 10;
pub const RS_SCULK_ACTIVE_TICKS: u64 = 30;
pub const RS_SCULK_CALIBRATED_ACTIVE_TICKS: u64 = 10;
/// `PistonBaseBlock.checkIfExtend` — the block event resolves inside the same
/// neighbor update, so the engine queues a same-tick piston tick.
pub const RS_PISTON_EVENT_TICKS: u64 = 0;

#[cfg(test)]
#[derive(Default)]
pub struct RedstoneSimGrid {
    pub blocks: BTreeMap<RsPos, RsBlock>,
    // Dust cells currently stored; `settle` skips the wire relaxation pass
    // in O(1) when this is zero.
    pub wire_count: usize,
    pub now: u64,
    pub next_sequence: u64,
    pub ticks: BinaryHeap<RsScheduledTick>,
    pub pending: BTreeMap<RsPos, u64>,
    pub torches: BTreeMap<RsPos, RsTorchHistory>,
    pub dispense_events: Vec<RsPos>,
    /// Pistons whose `triggerEvent` resolve failed in the current game tick —
    /// the vanilla "event consumed" rule that stops a powered-but-stuck
    /// piston from re-arming (and re-failing) inside the same tick.
    pub consumed_piston_events: BTreeSet<RsPos>,
    // Host-surface state the live world serves through `RedstoneBlockWorld`:
    // the sim exposes the same hooks so the canonical engine can exercise the
    // analog, sensor, tripwire and piston paths end to end.
    pub analog_sources: BTreeMap<RsPos, RsAnalogSource>,
    pub daylight_envs: BTreeMap<RsPos, (u8, i64, bool, bool)>,
    pub tripwire_lines: BTreeMap<RsPos, RsTripwireResult>,
    pub tripwire_cells: BTreeMap<RsPos, RsTripwireWireResult>,
    pub vibrations: BTreeMap<RsPos, RsSculkVibration>,
    pub moving_pistons: BTreeMap<RsPos, RsMovingPistonBe>,
    /// The `playSound` effects the powerable families emitted — `(pos, opened)`.
    pub powerable_sounds: Vec<(RsPos, bool)>,
    /// `playNote` rising-edge events.
    pub note_block_events: Vec<RsPos>,
    /// `BellBlock.attemptToRing` rising-edge events — `(pos, facing)`.
    pub bell_rings: Vec<(RsPos, RsDir)>,
    /// Cells a `TntBlock` signal primed.
    pub ignited_tnt: Vec<RsPos>,
}

/// The world/update traits the redstone fixtures drive the engine through.
/// Production reaches a real world host instead, so these impls are test-only.
#[cfg(test)]
#[allow(clippy::items_after_test_module)]
mod redstone_sim_test_support {
    use super::*;

    impl RedstoneWorld for RedstoneSimGrid {
        fn redstone_block(&self, pos: RsPos) -> RsBlock {
            self.blocks.get(&pos).copied().unwrap_or_default()
        }

        fn is_redstone_conductor(&self, pos: RsPos) -> bool {
            matches!(
                self.redstone_block(pos),
                RsBlock::Solid | RsBlock::Lamp { .. } | RsBlock::Dispenser { .. } | RsBlock::Dropper { .. }
            )
        }

        fn is_face_sturdy(&self, pos: RsPos, _face: RsDir) -> bool {
            self.is_redstone_conductor(pos)
                || matches!(self.redstone_block(pos), RsBlock::Glass | RsBlock::RedstoneBlock)
        }

        fn analog_source(&self, pos: RsPos) -> Option<RsAnalogSource> {
            self.analog_sources.get(&pos).cloned()
        }

        fn moving_piston_at(&self, pos: RsPos, _now: u64) -> Option<RsMovingPiston> {
            self.moving_pistons.get(&pos).map(|be| be.projection())
        }

        fn daylight_env(&self, pos: RsPos) -> Option<(u8, i64, bool, bool)> {
            self.daylight_envs.get(&pos).copied()
        }

        fn tripwire_line(&self, pos: RsPos, _facing: RsDir) -> Option<RsTripwireResult> {
            self.tripwire_lines.get(&pos).cloned()
        }

        fn sculk_vibration(&self, pos: RsPos) -> Option<RsSculkVibration> {
            self.vibrations.get(&pos).cloned()
        }
    }

    impl RedstoneSimGrid {
        /// The single writer for `blocks`: air removes the cell, anything else
        /// stores it, and `wire_count` tracks dust for the settle fast path.
        fn write_block(&mut self, pos: RsPos, block: RsBlock) {
            let was_wire = matches!(self.blocks.get(&pos), Some(RsBlock::Wire(_)));
            let is_wire = matches!(block, RsBlock::Wire(_));
            if block == RsBlock::Air {
                self.blocks.remove(&pos);
            } else {
                self.blocks.insert(pos, block);
            }
            self.wire_count = self.wire_count + usize::from(is_wire) - usize::from(was_wire);
        }

        pub fn set_block(&mut self, pos: RsPos, block: RsBlock) {
            // A new placement is a fresh `neighborChanged` pass: consumed piston
            // events re-arm, exactly like vanilla re-checking `checkIfExtend`.
            self.consumed_piston_events.clear();
            if std::mem::discriminant(&self.redstone_block(pos)) != std::mem::discriminant(&block) {
                self.pending.remove(&pos);
                self.torches.remove(&pos);
            }
            self.write_block(pos, block);
            rs_notify_block_update(self, pos);
            self.settle();
        }

        pub fn advance(&mut self, ticks: u64) {
            let target = self.now + ticks;
            while let Some(&Reverse((due, _, sequence, pos))) = self.ticks.peek() {
                if due > target {
                    break;
                }
                self.ticks.pop();
                if self.pending.get(&pos) != Some(&sequence) {
                    continue;
                }
                self.pending.remove(&pos);
                if due > self.now {
                    self.consumed_piston_events.clear();
                }
                self.now = due;
                self.tick_moving_pistons();
                rs_run_tick(self, pos, due);
                self.settle();
            }
            if target > self.now {
                self.consumed_piston_events.clear();
            }
            self.now = target;
            self.tick_moving_pistons();
        }

        /// `PistonMovingBlockEntity.tick`: `progress += 0.5` per game tick and the
        /// moved block lands as a real block at 1.0 — keeping `last_ticked`,
        /// `progress` and `progressO` honest for the sticky retraction drop
        /// check (`getProgress(0)` reads `progressO`).
        fn tick_moving_pistons(&mut self) {
            let now = self.now;
            self.moving_pistons.retain(|_, be| {
                if be.last_ticked < now {
                    let elapsed = now - be.last_ticked;
                    let before = be.progress;
                    be.progress = (be.progress + 0.5 * elapsed as f32).min(1.0);
                    if elapsed > 0 {
                        be.progress_o =
                            (before + 0.5 * (elapsed - 1) as f32).min(1.0);
                    }
                    be.last_ticked = now;
                }
                // `dsy.tick` lands on `progressO >= 1.0` — the tick AFTER
                // `progress` saturates, matching `advance_moving_pistons`.
                be.progress_o < 1.0
            });
        }

        pub fn take_dispense_events(&mut self) -> Vec<RsPos> {
            std::mem::take(&mut self.dispense_events)
        }

        pub fn take_powerable_sounds(&mut self) -> Vec<(RsPos, bool)> {
            std::mem::take(&mut self.powerable_sounds)
        }

        pub fn take_note_block_events(&mut self) -> Vec<RsPos> {
            std::mem::take(&mut self.note_block_events)
        }

        pub fn take_bell_rings(&mut self) -> Vec<(RsPos, RsDir)> {
            std::mem::take(&mut self.bell_rings)
        }

        pub fn take_ignited_tnt(&mut self) -> Vec<RsPos> {
            std::mem::take(&mut self.ignited_tnt)
        }

        fn settle(&mut self) {
            let positions: Vec<_> = self.blocks.keys().copied().collect();
            // With no dust stored the relaxation pass cannot change anything.
            if self.wire_count > 0 {
                rs_settle_wires(self, positions.iter().copied());
            }
            for pos in positions {
                let block = self.redstone_block(pos);
                rs_update_device(self, pos, block);
            }
        }
    }

    impl RedstoneUpdates for RedstoneSimGrid {
        fn set_component(&mut self, pos: RsPos, block: RsBlock) {
            self.write_block(pos, block);
            // An engine write is a block update too: observers facing the cell
            // pulse even when the change came from another device's tick.
            rs_notify_block_update(self, pos);
        }

        fn schedule(&mut self, pos: RsPos, delay: u64, priority: RsTickPriority) {
            if let std::collections::btree_map::Entry::Vacant(entry) = self.pending.entry(pos) {
                let sequence = self.next_sequence;
                self.next_sequence += 1;
                entry.insert(sequence);
                self.ticks
                    .push(Reverse((self.now + delay, priority, sequence, pos)));
            }
        }

        fn torch_histories(&mut self) -> &mut BTreeMap<RsPos, RsTorchHistory> {
            &mut self.torches
        }

        fn dispense(&mut self, pos: RsPos) {
            self.dispense_events.push(pos);
        }

        fn update_tripwire_cell(&mut self, pos: RsPos, wire: RsTripwireWireResult) {
            self.tripwire_cells.insert(pos, wire);
        }

        fn piston_event_consumed(&self, pos: RsPos) -> bool {
            self.consumed_piston_events.contains(&pos)
        }

        fn consume_piston_event(&mut self, pos: RsPos) {
            self.consumed_piston_events.insert(pos);
        }

        fn powerable_sound(&mut self, pos: RsPos, opened: bool) {
            self.powerable_sounds.push((pos, opened));
        }

        fn play_note_block(&mut self, pos: RsPos) {
            self.note_block_events.push(pos);
        }

        fn ring_bell(&mut self, pos: RsPos, facing: RsDir) {
            self.bell_rings.push((pos, facing));
        }

        fn ignite_tnt(&mut self, pos: RsPos) {
            self.write_block(pos, RsBlock::Air);
            rs_notify_block_update(self, pos);
            self.ignited_tnt.push(pos);
        }

        #[allow(clippy::too_many_arguments)]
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
            let push_dir = if extending { facing } else { facing.opposite() };
            let pull = extending || retract == RsPistonRetract::Pull;
            // Read the pre-move world before clearing the head cell (when
            // extending, `pos.relative(facing)` holds the first pushed block).
            let moved: Vec<(RsPos, RsBlock)> = if retract != RsPistonRetract::Ignored && pull {
                plan.to_move
                    .iter()
                    .map(|&cell| (cell.steps(push_dir, 1), self.redstone_block(cell)))
                    .collect()
            } else {
                Vec::new()
            };
            // The head cell always vacates (`moveBlocks(false)` prelude),
            // even on a failed resolve; to_destroy/to_move stay plan-owned.
            self.write_block(pos.relative(facing), RsBlock::Air);
            if retract != RsPistonRetract::Ignored {
                for &cell in &plan.to_destroy {
                    self.write_block(cell, RsBlock::Air);
                }
                if pull {
                    for &cell in &plan.to_move {
                        self.write_block(cell, RsBlock::Air);
                    }
                    for (dst, block) in moved {
                        self.write_block(dst, block);
                        // Vanilla moves every pushed cell as a `moving_piston`
                        // block entity: `progress`/`progressO` 0.0 and
                        // `last_ticked` now — the exact state the sticky-drop
                        // check reads on a same-tick or next-tick retraction.
                        self.moving_pistons.insert(
                            dst,
                            RsMovingPistonBe {
                                moved_state: 0,
                                direction: facing,
                                extending,
                                source: false,
                                progress: 0.0,
                                progress_o: 0.0,
                                last_ticked: now,
                            },
                        );
                    }
                } else if drop_pulled
                    && matches!(
                        self.redstone_block(pos),
                        RsBlock::Piston { sticky: true, .. }
                    )
                {
                    // Event 2's sticky arm `finalTick`s the two-out flight
                    // entity in place (`triggerEvent`): the pushed block
                    // stays where it landed. `plan` is empty on this arm —
                    // `moveBlocks(false)` never ran — so the marker to consume
                    // is the cell `checkIfExtend` read, not a plan member.
                    // Deeper flight entities keep flying and land normally;
                    // a non-sticky base never enters this arm, so its pushed
                    // cells land on schedule like vanilla.
                    self.moving_pistons.remove(&pos.steps(facing, 2));
                }
            }
            // The base flips EXTENDED inside the apply (vanilla writes it
            // from `triggerEvent` after `moveBlocks`), so `rs_run_piston_tick`'s
            // post-apply read stays a no-op on every host — including the
            // `Ignored` arm, whose failed `moveBlocks` still lets the base
            // contract.
            if let RsBlock::Piston { sticky, .. } = self.redstone_block(pos) {
                self.write_block(
                    pos,
                    RsBlock::Piston {
                        sticky,
                        facing,
                        extended: extending,
                    },
                );
            }
            true
        }
    }
}

// Seed with non-wire power only. Relaxing from zero clears disconnected cycles
// and computes the final power before writing any wire to the host.
pub fn rs_settle_wires(world: &mut impl RedstoneUpdates, positions: impl IntoIterator<Item = RsPos>) {
    let mut wires = BTreeMap::new();
    let mut downstream: BTreeMap<RsPos, Vec<RsPos>> = BTreeMap::new();
    let mut queue = VecDeque::new();
    for pos in positions {
        let RsBlock::Wire(wire) = world.redstone_block(pos) else {
            continue;
        };
        let mut updated = wire.with_connections(world, pos);
        updated.power = rs_neighbor_signal(world, pos, false);
        if updated.power > 1 {
            queue.push_back(pos);
        }
        wires.insert(pos, (wire, updated));
        for input in rs_wire_inputs(world, pos) {
            if matches!(world.redstone_block(input), RsBlock::Wire(_)) {
                downstream.entry(input).or_default().push(pos);
            }
        }
    }

    while let Some(pos) = queue.pop_front() {
        let power = wires[&pos].1.power.saturating_sub(1);
        if let Some(receivers) = downstream.get(&pos) {
            for &receiver in receivers {
                let (_, wire) = wires.get_mut(&receiver).expect("wire receiver was indexed");
                if power > wire.power {
                    wire.power = power;
                    if power > 1 {
                        queue.push_back(receiver);
                    }
                }
            }
        }
    }

    for (pos, (wire, updated)) in wires {
        if updated != wire {
            world.set_component(pos, RsBlock::Wire(updated));
        }
    }
}

pub fn rs_diode_in_front(world: &impl RedstoneWorld, pos: RsPos, facing: RsDir) -> bool {
    world
        .redstone_block(pos.relative(facing))
        .diode_facing()
        .is_some_and(|other| other != facing.opposite())
}

/// The attachment-face power read shared by torch updates and torch ticks.
pub fn rs_torch_input_powered(world: &impl RedstoneWorld, pos: RsPos, attachment: RsDir) -> bool {
    rs_signal_from(world, pos.relative(attachment), attachment.opposite(), true) != 0
}

/// The single `SculkSensor` block-state constructor for every phase write.
pub fn rs_sculk_block(
    calibrated: bool,
    facing: RsDir,
    phase: RsSculkPhase,
    power: u8,
    waterlogged: bool,
) -> RsBlock {
    RsBlock::SculkSensor {
        calibrated,
        facing,
        phase,
        power,
        waterlogged,
    }
}

/// Vibration power for an inactive sensor; `Some` always wakes it active.
pub fn rs_sculk_incoming_power(
    world: &impl RedstoneWorld,
    pos: RsPos,
    calibrated: bool,
    facing: RsDir,
) -> Option<u8> {
    let vibration = world.sculk_vibration(pos)?;
    let range = if calibrated { 16 } else { 8 };
    // `CalibratedSculkSensorBlockEntity$VibrationUser.getBackSignal` (`dqm$a.a`):
    // reads `level.getSignal(pos.relative(facing.getOpposite()), facing.getOpposite())`
    // on the amethyst back face — the same face `CalibratedSculkSensorBlock.getSignal`
    // (`dgl.a`) mutes on output.
    let filter = calibrated
        .then(|| {
            let back = pos.relative(facing.opposite());
            let input = rs_signal_from(world, back, facing, true)
                .max(match world.redstone_block(back) {
                    RsBlock::Wire(wire) => wire.power,
                    _ => 0,
                });
            (input > 0).then_some(input)
        })
        .flatten();
    let evaluation = rs_sculk_sensor_evaluate(&vibration, range, filter, calibrated, Some(0));
    (evaluation.power > 0).then_some(evaluation.power)
}

/// `RepeaterBlock.neighborChanged`: lock + rear-input edge scheduling.
pub fn rs_update_repeater(
    world: &mut impl RedstoneUpdates,
    pos: RsPos,
    mut repeater: RepeaterBlock,
) -> RsBlock {
    repeater.locked = repeater.is_locked(world, pos);
    let powered = rs_diode_rear_input(world, pos, repeater.facing) != 0;
    if !repeater.locked && repeater.powered != powered {
        let priority = if rs_diode_in_front(world, pos, repeater.facing) {
            RsTickPriority::ExtremelyHigh
        } else if repeater.powered {
            RsTickPriority::VeryHigh
        } else {
            RsTickPriority::High
        };
        world.schedule(pos, repeater.delay_ticks(), priority);
    }
    RsBlock::Repeater(repeater)
}

/// `ComparatorBlock.neighborChanged`: reschedule on (output, powered) drift.
pub fn rs_update_comparator(world: &mut impl RedstoneUpdates, pos: RsPos, block: RsBlock) -> RsBlock {
    let RsBlock::Comparator(comparator) = block else {
        return block;
    };
    if (comparator.output, comparator.powered) != comparator.evaluate(world, pos) {
        let priority = if rs_diode_in_front(world, pos, comparator.facing) {
            RsTickPriority::High
        } else {
            RsTickPriority::Normal
        };
        world.schedule(pos, ComparatorBlock::DELAY_TICKS, priority);
    }
    block
}

/// `RedstoneLampBlock.neighborChanged`: instant on, 4-tick delayed off.
pub fn rs_update_lamp(world: &mut impl RedstoneUpdates, pos: RsPos, lit: bool) -> RsBlock {
    let powered = rs_neighbor_signal(world, pos, true) != 0;
    if lit && !powered {
        world.schedule(pos, RS_LAMP_OFF_TICKS, RsTickPriority::Normal);
    }
    RsBlock::Lamp { lit: lit || powered }
}

/// Dispenser/dropper `neighborChanged`: rising-edge tick + `triggered` mirror.
pub fn rs_update_dispenser(world: &mut impl RedstoneUpdates, pos: RsPos, block: RsBlock) -> RsBlock {
    let triggered = matches!(
        block,
        RsBlock::Dispenser { triggered: true, .. } | RsBlock::Dropper { triggered: true, .. }
    );
    let powered = rs_neighbor_signal(world, pos, true) != 0
        || rs_neighbor_signal(world, pos.above(), true) != 0;
    if !triggered && powered {
        world.schedule(pos, RS_DISPENSER_TICKS, RsTickPriority::Normal);
    }
    block.with_triggered(powered)
}

/// Piston `neighborChanged`: queue the block event unless this tick already
/// consumed a failed one (vanilla's once-per-neighborChanged blockEvent).
pub fn rs_update_piston(world: &mut impl RedstoneUpdates, pos: RsPos, block: RsBlock) -> RsBlock {
    let RsBlock::Piston { facing, extended, .. } = block else {
        return block;
    };
    if is_piston_powered(world, pos, facing) != extended && !world.piston_event_consumed(pos) {
        world.schedule(pos, RS_PISTON_EVENT_TICKS, RsTickPriority::Normal);
    }
    block
}

/// Dispatch one neighbor-change evaluation to its device-family helper.
pub fn rs_update_device(world: &mut impl RedstoneUpdates, pos: RsPos, block: RsBlock) {
    if let Some((attachment, lit)) = block.torch_attachment() {
        if rs_torch_input_powered(world, pos, attachment) == lit {
            world.schedule(pos, RsTorchHistory::DELAY, RsTickPriority::Normal);
        }
        return;
    }

    let updated = match block {
        RsBlock::Repeater(repeater) => rs_update_repeater(world, pos, repeater),
        RsBlock::Comparator(..) => rs_update_comparator(world, pos, block),
        RsBlock::Lamp { lit } => rs_update_lamp(world, pos, lit),
        RsBlock::Hopper { facing, .. } => RsBlock::Hopper {
            enabled: rs_neighbor_signal(world, pos, true) == 0,
            facing,
        },
        RsBlock::Dispenser { .. } | RsBlock::Dropper { .. } => rs_update_dispenser(world, pos, block),
        RsBlock::DaylightDetector { inverted, .. } => rs_daylight_eval(world, pos, inverted, block),
        RsBlock::TripwireHook { .. } => rs_tripwire_hook_update(world, pos, block),
        RsBlock::SculkSensor {
            calibrated,
            facing,
            phase: RsSculkPhase::Inactive,
            waterlogged,
            ..
        } => match rs_sculk_incoming_power(world, pos, calibrated, facing) {
            Some(power) => {
                world.schedule(
                    pos,
                    [RS_SCULK_ACTIVE_TICKS, RS_SCULK_CALIBRATED_ACTIVE_TICKS]
                        [usize::from(calibrated)],
                    RsTickPriority::Normal,
                );
                rs_sculk_block(calibrated, facing, RsSculkPhase::Active, power, waterlogged)
            }
            None => block,
        },
        RsBlock::Piston { .. } => rs_update_piston(world, pos, block),
        // `DoorBlock.neighborChanged` + `DoorBlock.updateShape`: the flag is
        // `hasNeighborSignal` at the own cell OR at the paired half — power
        // wired to either half opens the whole door. `POWERED` is the latch;
        // `OPEN` follows it, the flip plays the door's open/close sound once,
        // and the paired half mirrors `OPEN`/`POWERED` immediately so vertical
        // carried power (where the far half sits 3 cells from the source,
        // outside `rs_extend_neighborhood`'s ±2 scan) never splits the door.
        RsBlock::Door {
            block_id,
            facing,
            half,
            hinge,
            open,
            powered,
        } => {
            let other = match half {
                RsDoorHalf::Lower => pos.above(),
                RsDoorHalf::Upper => pos.relative(RsDir::Down),
            };
            let flag = rs_neighbor_signal(world, pos, true) != 0
                || rs_neighbor_signal(world, other, true) != 0;
            if flag == powered {
                block
            } else {
                if open != flag {
                    world.powerable_sound(pos, flag);
                }
                if let RsBlock::Door {
                    block_id: other_id,
                    facing: other_facing,
                    half: other_half,
                    hinge: other_hinge,
                    open: other_open,
                    powered: other_powered,
                } = world.redstone_block(other)
                {
                    if other_id == block_id
                        && other_half != half
                        && (other_open != flag || other_powered != flag)
                    {
                        world.set_component(
                            other,
                            RsBlock::Door {
                                block_id: other_id,
                                facing: other_facing,
                                half: other_half,
                                hinge: other_hinge,
                                open: flag,
                                powered: flag,
                            },
                        );
                    }
                }
                RsBlock::Door {
                    block_id,
                    facing,
                    half,
                    hinge,
                    open: flag,
                    powered: flag,
                }
            }
        }
        // `TrapDoorBlock.neighborChanged`: the same `POWERED`/`OPEN` latch
        // shape on a single cell.
        RsBlock::TrapDoor {
            block_id,
            facing,
            half,
            open,
            powered,
            waterlogged,
        } => {
            let flag = rs_neighbor_signal(world, pos, true) != 0;
            if flag == powered {
                block
            } else {
                if open != flag {
                    world.powerable_sound(pos, flag);
                }
                RsBlock::TrapDoor {
                    block_id,
                    facing,
                    half,
                    open: flag,
                    powered: flag,
                    waterlogged,
                }
            }
        }
        // `FenceGateBlock.neighborChanged`: `POWERED` and `OPEN` are written
        // together under the powered latch.
        RsBlock::FenceGate {
            block_id,
            facing,
            in_wall,
            open,
            powered,
        } => {
            let flag = rs_neighbor_signal(world, pos, true) != 0;
            if flag == powered {
                block
            } else {
                if open != flag {
                    world.powerable_sound(pos, flag);
                }
                RsBlock::FenceGate {
                    block_id,
                    facing,
                    in_wall,
                    open: flag,
                    powered: flag,
                }
            }
        }
        // `NoteBlock.neighborChanged`: `POWERED` is the rising-edge latch;
        // the rising edge fires `playNote` — the host resolves the gate and
        // the sound.
        RsBlock::NoteBlock {
            instrument,
            note,
            powered,
        } => {
            let flag = rs_neighbor_signal(world, pos, true) != 0;
            if flag == powered {
                block
            } else {
                if flag {
                    world.play_note_block(pos);
                }
                RsBlock::NoteBlock {
                    instrument,
                    note,
                    powered: flag,
                }
            }
        }
        // `TntBlock.neighborChanged`: a signal at the cell primes the entity
        // and removes the block; the clear and the spawn are host effects.
        // TNT carries no `powered` property — no latch.
        RsBlock::Tnt { .. } => {
            if rs_neighbor_signal(world, pos, true) != 0 {
                world.ignite_tnt(pos);
            }
            block
        }
        // `BellBlock.neighborChanged`: `POWERED` is the rising-edge latch;
        // the rising edge rings the bell in its facing direction.
        RsBlock::Bell {
            attachment,
            facing,
            powered,
        } => {
            let flag = rs_neighbor_signal(world, pos, true) != 0;
            if flag == powered {
                block
            } else {
                if flag {
                    world.ring_bell(pos, facing);
                }
                RsBlock::Bell {
                    attachment,
                    facing,
                    powered: flag,
                }
            }
        }
        // `PoweredRailBlock.updateState`: powered by direct neighbor signal or
        // up-to-8-block propagation along same-type collinear rails.
        RsBlock::PoweredRail {
            activator,
            shape,
            powered,
            waterlogged,
        } => {
            let next_powered = rs_neighbor_signal(world, pos, true) != 0
                || rs_find_powered_rail_signal(world, pos, activator, shape, true, 0)
                || rs_find_powered_rail_signal(world, pos, activator, shape, false, 0);
            if next_powered == powered {
                block
            } else {
                RsBlock::PoweredRail {
                    activator,
                    shape,
                    powered: next_powered,
                    waterlogged,
                }
            }
        }
        _ => block,
    };
    if updated != block {
        world.set_component(pos, updated);
    }
}

/// `PoweredRailBlock.findPoweredRailSignal`: walks up to 8 collinear rails of
/// the same block (`powered_rail` vs `activator_rail`), following flat and
/// ascending transitions, to see whether an already-powered rail in the line
/// is backed by a direct redstone signal.
pub fn rs_find_powered_rail_signal(
    world: &impl RedstoneWorld,
    pos: RsPos,
    activator: bool,
    shape: RsRailShape,
    search_forward: bool,
    recursion_count: u8,
) -> bool {
    if recursion_count >= 8 {
        return false;
    }
    let RsPos(mut x, mut y, mut z) = pos;
    let mut check_below = true;
    let axis_shape = match shape {
        RsRailShape::NorthSouth => {
            if search_forward {
                z += 1;
            } else {
                z -= 1;
            }
            RsRailShape::NorthSouth
        }
        RsRailShape::EastWest => {
            if search_forward {
                x -= 1;
            } else {
                x += 1;
            }
            RsRailShape::EastWest
        }
        RsRailShape::AscendingEast => {
            if search_forward {
                x -= 1;
            } else {
                x += 1;
                y += 1;
                check_below = false;
            }
            RsRailShape::EastWest
        }
        RsRailShape::AscendingWest => {
            if search_forward {
                x -= 1;
                y += 1;
                check_below = false;
            } else {
                x += 1;
            }
            RsRailShape::EastWest
        }
        RsRailShape::AscendingNorth => {
            if search_forward {
                z += 1;
            } else {
                z -= 1;
                y += 1;
                check_below = false;
            }
            RsRailShape::NorthSouth
        }
        RsRailShape::AscendingSouth => {
            if search_forward {
                z += 1;
                y += 1;
                check_below = false;
            } else {
                z -= 1;
            }
            RsRailShape::NorthSouth
        }
    };
    if rs_is_same_rail_with_power(
        world,
        RsPos(x, y, z),
        activator,
        search_forward,
        recursion_count,
        axis_shape,
    ) {
        return true;
    }
    check_below
        && rs_is_same_rail_with_power(
            world,
            RsPos(x, y - 1, z),
            activator,
            search_forward,
            recursion_count,
            axis_shape,
        )
}

/// `PoweredRailBlock.isSameRailWithPower`: verifies same rail type, compatible
/// axis, and `POWERED == true`, then either confirms a direct signal at `pos`
/// or recurses one step further along the track.
pub fn rs_is_same_rail_with_power(
    world: &impl RedstoneWorld,
    pos: RsPos,
    activator: bool,
    search_forward: bool,
    recursion_count: u8,
    axis_shape: RsRailShape,
) -> bool {
    let RsBlock::PoweredRail {
        activator: next_activator,
        shape: next_shape,
        powered: next_powered,
        ..
    } = world.redstone_block(pos)
    else {
        return false;
    };
    if next_activator != activator {
        return false;
    }
    if axis_shape == RsRailShape::EastWest
        && matches!(
            next_shape,
            RsRailShape::NorthSouth | RsRailShape::AscendingNorth | RsRailShape::AscendingSouth
        )
    {
        return false;
    }
    if axis_shape == RsRailShape::NorthSouth
        && matches!(
            next_shape,
            RsRailShape::EastWest | RsRailShape::AscendingEast | RsRailShape::AscendingWest
        )
    {
        return false;
    }
    if next_powered {
        rs_neighbor_signal(world, pos, true) != 0
            || rs_find_powered_rail_signal(
                world,
                pos,
                next_activator,
                next_shape,
                search_forward,
                recursion_count + 1,
            )
    } else {
        false
    }
}

/// Re-read the environment for a daylight detector and reschedule the next
/// refresh; `None` env keeps the stored `power` like a vanilla unloaded beam.
pub fn rs_daylight_eval(
    world: &mut impl RedstoneUpdates,
    pos: RsPos,
    inverted: bool,
    block: RsBlock,
) -> RsBlock {
    let Some((sky_light, day_time, raining, thundering)) = world.daylight_env(pos) else {
        return block;
    };
    world.schedule(pos, 1, RsTickPriority::Normal);
    RsBlock::DaylightDetector {
        inverted,
        power: rs_daylight_detector_signal(sky_light, day_time, raining, thundering, inverted),
    }
}

/// Rescan the line the hook faces, pushing `attached`/`powered` back into the
/// wire cells before reporting the hook's own flags.
pub fn rs_tripwire_hook_update(world: &mut impl RedstoneUpdates, pos: RsPos, block: RsBlock) -> RsBlock {
    let RsBlock::TripwireHook { facing, .. } = block else {
        return block;
    };
    let Some(result) = world.tripwire_line(pos, facing) else {
        return block;
    };
    let mut cell_pos = pos;
    for wire in &result.wires {
        cell_pos = cell_pos.relative(facing);
        world.update_tripwire_cell(cell_pos, *wire);
    }
    RsBlock::TripwireHook {
        facing,
        attached: result.attached,
        powered: result.powered,
    }
}

/// Torch tick: shutoff recording/burnout, relight when unpowered.
pub fn rs_run_torch_tick(
    world: &mut impl RedstoneUpdates,
    pos: RsPos,
    block: RsBlock,
    attachment: RsDir,
    lit: bool,
    now: u64,
) {
    let powered = rs_torch_input_powered(world, pos, attachment);
    if lit && powered {
        if world
            .torch_histories()
            .entry(pos)
            .or_default()
            .record_shutoff(now)
        {
            world.schedule(pos, RsTorchHistory::COOLDOWN, RsTickPriority::Normal);
        }
        world.set_component(pos, block.with_torch_lit(false));
    } else if !lit
        && !powered
        && !world
            .torch_histories()
            .get(&pos)
            .is_some_and(|history| history.is_burned_out(now))
    {
        world.set_component(pos, block.with_torch_lit(true));
    }
}

/// `RepeaterBlock.tick`: resolve the queued edge against the rear input.
pub fn rs_run_repeater_tick(
    world: &mut impl RedstoneUpdates,
    pos: RsPos,
    mut repeater: RepeaterBlock,
) -> RsBlock {
    let input = rs_diode_rear_input(world, pos, repeater.facing) != 0;
    if !repeater.powered && !input {
        // A queued rising edge still turns on after the input falls.
        world.schedule(pos, repeater.delay_ticks(), RsTickPriority::VeryHigh);
    }
    repeater.powered = !repeater.powered || input;
    RsBlock::Repeater(repeater)
}

/// `ComparatorBlock.tick`: refresh output; subtract writes POWERED only on change.
pub fn rs_run_comparator_tick(world: &mut impl RedstoneUpdates, pos: RsPos, block: RsBlock) -> RsBlock {
    let RsBlock::Comparator(mut comparator) = block else {
        return block;
    };
    let (output, powered) = comparator.evaluate(world, pos);
    if output != comparator.output || comparator.mode == RsComparatorMode::Compare {
        comparator.powered = powered;
        comparator.output = output;
        world.set_component(pos, RsBlock::Comparator(comparator));
    }
    block
}

/// `PistonBaseBlock.triggerEvent`: resolve + apply; failed moves consume
/// the event so `rs_update_device` cannot re-arm it this tick.
pub fn rs_run_piston_tick(world: &mut impl RedstoneUpdates, pos: RsPos, now: u64, block: RsBlock) -> RsBlock {
    let RsBlock::Piston {
        facing,
        sticky,
        extended,
    } = block
    else {
        return block;
    };
    if is_piston_powered(world, pos, facing) == extended {
        return block;
    }
    if rs_piston_apply(world, pos, sticky, facing, !extended, now) {
        // `apply_piston_plan` owns the cell's state now: an extension writes
        // `extended=true` itself (vanilla's flag-67 base write) and a
        // retraction swaps the base for `moving_piston` carrying the
        // retracted default — the post-apply read is the honest answer and
        // `set_component` sees the cell already matches.
        world.redstone_block(pos)
    } else {
        world.consume_piston_event(pos);
        block
    }
}

/// Dispatch one scheduled tick to its device-family helper.
pub fn rs_run_tick(world: &mut impl RedstoneUpdates, pos: RsPos, now: u64) {
    let block = world.redstone_block(pos);
    if let Some((attachment, lit)) = block.torch_attachment() {
        rs_run_torch_tick(world, pos, block, attachment, lit, now);
        return;
    }

    if matches!(block, RsBlock::DaylightDetector { .. } | RsBlock::TripwireHook { .. }) {
        // These sensors poll their environment; the scheduled tick is just the
        // next refresh of the same neighbor-change evaluation.
        rs_update_device(world, pos, block);
        return;
    }

    let updated = match block {
        RsBlock::Repeater(repeater) if !repeater.is_locked(world, pos) => {
            rs_run_repeater_tick(world, pos, repeater)
        }
        RsBlock::Comparator(..) => rs_run_comparator_tick(world, pos, block),
        RsBlock::Lamp { lit: true } if rs_neighbor_signal(world, pos, true) == 0 => {
            RsBlock::Lamp { lit: false }
        }
        RsBlock::SculkSensor {
            calibrated,
            facing,
            phase,
            waterlogged,
            ..
        } if phase != RsSculkPhase::Inactive => {
            if phase == RsSculkPhase::Active {
                world.schedule(pos, RS_SCULK_COOLDOWN_TICKS, RsTickPriority::Normal);
            }
            let next = if phase == RsSculkPhase::Active {
                RsSculkPhase::Cooldown
            } else {
                RsSculkPhase::Inactive
            };
            rs_sculk_block(calibrated, facing, next, 0, waterlogged)
        }
        RsBlock::Dispenser { .. } | RsBlock::Dropper { .. } => {
            world.dispense(pos);
            block
        }
        // Vanilla `TargetBlock.tick`: the pulse scheduled at hit time clears
        // the stored power — `rs_target_projectile_hit` wrote both.
        RsBlock::Target { .. } => RsBlock::Target { power: 0 },
        RsBlock::Piston { .. } => rs_run_piston_tick(world, pos, now, block),
        // Vanilla ObserverBlock.tick: a powered observer turns off; an
        // unpowered one turns on and schedules the off-edge 2 ticks out, so
        // each observed change produces a 2-game-tick high pulse.
        RsBlock::Observer { facing, powered } => RsBlock::Observer { facing, powered: !powered },
        _ => block,
    };
    if updated != block {
        world.set_component(pos, updated);
        // Vanilla `ObserverBlock.tick` first writes POWERED=true, which
        // notifies observers watching this block, then schedules its own
        // powered-off tick. Preserve that subTickOrder when both are due at
        // the same game tick.
        if matches!(block, RsBlock::Observer { powered: false, .. }) {
            world.schedule(pos, RS_OBSERVER_PULSE_TICKS, RsTickPriority::Normal);
        }
    }
}
