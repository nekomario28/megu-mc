// SPDX-License-Identifier: LGPL-3.0-or-later
// Thin root host shim for the extracted pure `megu-redstone` crate: the live
// process-global moving-piston records and the live output-signal wake-up.

use crate::block_registry::{BReg, Support};
use std::cmp::Reverse;
use std::collections::{BTreeSet as RsBTreeSet, VecDeque};

pub(crate) use megu_redstone::*;

/// The live dimension views name their dimension so piston flight markers and
/// build-height bounds stay per-dimension.
impl RsWorldDim for LiveRedstoneWorld<'_> {
    fn dim_id(&self) -> Option<crate::worldgen::DimId> {
        Some(self.dim)
    }
}

/// Per-position `moving_piston` block-entity records for worlds that keep no
/// block-entity store of their own (the live dimensions). Vanilla hangs
/// these on the `moving_piston` block entity for the two game ticks a pushed
/// cell is in flight; the table expires entries lazily on read and eagerly
/// on mark, and the live tick lands the finished ones through
/// [`take_landed_moving_pistons`].
///
/// Keyed by `(dimension, position)`: same-coordinate pistons in the
/// Overworld and the Nether must never share a record. Views that cannot
/// name their dimension share the `None` bucket — the pre-dimension
/// behaviour.
#[derive(Default)]
pub(crate) struct LivePistonMarks {
    moving: BTreeMap<(Option<crate::worldgen::DimId>, RsPos), RsMovingPistonBe>,
}

fn live_piston_marks() -> &'static Mutex<LivePistonMarks> {
    static MARKS: OnceLock<Mutex<LivePistonMarks>> = OnceLock::new();
    MARKS.get_or_init(|| Mutex::new(LivePistonMarks::default()))
}

impl LivePistonMarks {
    /// `PistonMovingBlockEntity.tick` catch-up: `progress += 0.5` per elapsed
    /// game tick; the entity is gone once progress reaches 1.0. `now` is the
    /// host's server-tick index — each server tick advances game time by
    /// `GAME_TICKS_PER_TICK` game ticks.
    fn moving_at(
        &mut self,
        dim: Option<crate::worldgen::DimId>,
        pos: RsPos,
        now: u64,
    ) -> Option<RsMovingPiston> {
        let key = (dim, pos);
        let be = self.moving.get_mut(&key)?;
        if be.last_ticked < now {
            let elapsed_gt = (now - be.last_ticked) * u64::from(GAME_TICKS_PER_TICK);
            let before = be.progress;
            be.progress = (be.progress + 0.5 * elapsed_gt as f32).min(1.0);
            if elapsed_gt > 0 {
                // `dsy.c = dsy.b` runs before each tick's `+= 0.5`, so after
                // `elapsed` game ticks `progressO` is the value `progress`
                // held `elapsed - 1` increments ago.
                be.progress_o = (before + 0.5 * (elapsed_gt - 1) as f32).min(1.0);
            }
            be.last_ticked = now;
        }
        // The record stays until `advance_moving_pistons` lands it — a
        // matured-but-unticked entity still exists for `checkIfExtend`'s
        // retraction choice, exactly like vanilla's not-yet-ticked BE.
        Some(be.projection())
    }

    fn mark(&mut self, dim: Option<crate::worldgen::DimId>, pos: RsPos, be: RsMovingPistonBe) {
        // Stale-record sweep: a flight lasts ~3 game ticks, so anything stamped
        // more than ~4 game ticks (in the host's server ticks) before this mark
        // is a leak, not a flight.
        let stale_window = (4 / u64::from(GAME_TICKS_PER_TICK)).max(1);
        self.moving
            .retain(|_, m| be.last_ticked.saturating_sub(m.last_ticked) < stale_window);
        self.moving.insert((dim, pos), be);
    }

    fn take(&mut self, dim: Option<crate::worldgen::DimId>, pos: RsPos) -> Option<RsMovingPistonBe> {
        self.moving.remove(&(dim, pos))
    }

    /// Whether a `moving_piston` block entity record exists at `pos` —
    /// `MovingPistonBlock.useWithoutItem`'s `getBlockEntity(pos) == null`
    /// check: only a cell whose entity is gone is removed on click.
    fn present(&self, dim: Option<crate::worldgen::DimId>, pos: RsPos) -> bool {
        self.moving.contains_key(&(dim, pos))
    }

    /// Forget any record at `pos` without landing it — `MovingPistonBlock`'s
    /// block-entity dies with a genuine block-identity replacement.
    fn clear(&mut self, dim: Option<crate::worldgen::DimId>, pos: RsPos) {
        self.moving.remove(&(dim, pos));
    }
}

/// `moving_piston` forget on block-identity replacement: vanilla's entity is
/// bound to the cell's block, so a non-piston write simply drops the record
/// (`finalTick` landing runs only through `PistonBaseBlock`'s explicit
/// calls, which take the record themselves).
pub(crate) fn clear_moving_piston_be(dim: crate::worldgen::DimId, pos: RsPos) {
    live_piston_marks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear(Some(dim), pos);
}

/// `level.getBlockEntity(pos) != null` for a `moving_piston` cell —
/// `MovingPistonBlock.useWithoutItem` removes the cell only when its
/// `PistonMovingBlockEntity` is already gone.
pub(crate) fn moving_piston_be_present(
    dim: crate::worldgen::DimId,
    pos: RsPos,
) -> bool {
    live_piston_marks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .present(Some(dim), pos)
}

/// One `PistonMovingBlockEntity.tick` pass over the live records:
/// `landed` entries finished (`progress` was already 1.0 at tick start —
/// `dsy` checks `progressO` before adding this tick's 0.5, so a cell
/// created at t lands at t + 3) and `flying` entries are still mid-flight
/// with the progress delta this pass applied, for `moveCollidedEntities`.
pub(crate) struct MovingPistonSweep {
    pub(crate) landed: Vec<(crate::worldgen::DimId, RsPos, RsMovingPistonBe)>,
    pub(crate) flying: Vec<(crate::worldgen::DimId, RsPos, RsMovingPistonBe, f32)>,
}

/// `PistonMovingBlockEntity.tick`'s per-game-tick advance for every live
/// record: `progress += 0.5` per elapsed game tick (`now` is the host's
/// server-tick index, `GAME_TICKS_PER_TICK` game ticks each). Finished
/// records are removed and returned for the host to land —
/// `updateFromNeighbourShapes(movedState)` at the cell (the `isSourcePiston
/// -> AIR` branch is `dsy.k()`/finalTick-only: the tick path always lands
/// the moved state).
pub(crate) fn advance_moving_pistons(now: u64) -> MovingPistonSweep {
    let mut sweep = MovingPistonSweep {
        landed: Vec::new(),
        flying: Vec::new(),
    };
    live_piston_marks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .moving
        .retain(|(dim, pos), be| {
            if be.progress >= 1.0 {
                if let Some(dim) = dim {
                    sweep.landed.push((*dim, *pos, *be));
                }
                return false;
            }
            let mut delta = 0.0f32;
            if be.last_ticked < now {
                let before = be.progress;
                let elapsed_gt = (now - be.last_ticked) * u64::from(GAME_TICKS_PER_TICK);
                be.progress = (be.progress + 0.5 * elapsed_gt as f32).min(1.0);
                if elapsed_gt > 0 {
                    // Same `progressO = progress`-before-increment rule as
                    // `moving_at`: after `elapsed` game ticks it holds the
                    // value `progress` had `elapsed - 1` increments ago.
                    be.progress_o = (before + 0.5 * (elapsed_gt - 1) as f32).min(1.0);
                }
                be.last_ticked = now;
                delta = be.progress - before;
            }
            if let Some(dim) = dim {
                sweep.flying.push((*dim, *pos, *be, delta));
            }
            true
        });
    sweep
}

/// `Level.updateNeighbourForOutputSignal(BlockPos, Block)` for live
/// dimensions: an analog-output block entity changed without a block-state
/// write (container contents, lectern page, jukebox disc, crafter slot
/// toggle, copper-bulb-style state flips handled elsewhere), so no redstone
/// pass was queued. Vanilla calls this from `BlockEntity.setChanged` and
/// from `Level.setBlock` whenever the touched state `hasAnalogOutputSignal`;
/// the engine half wakes comparators on the four horizontal neighbors —
/// and one conductor deeper — while the scheduled comparator tick does the
/// rest of the neighbor update two game ticks later.
///
/// Consumed by container and block-entity mutation sites so adjacent
/// comparators (and comparators reading through a solid conductor) wake up.
pub(crate) fn update_neighbour_for_output_signal(dim: crate::worldgen::DimId, pos: (i32, i32, i32)) {
    let Some(reg) = breg() else { return };
    let origin = RsPos(pos.0, pos.1, pos.2);
    let (writes, dispensers, sounds, tnt, note_blocks) = {
        let mut dimensions = live_redstone().lock().unwrap_or_else(|e| e.into_inner());
        let state = dimensions.entry(dim).or_default();
        let mut torches = std::mem::take(&mut state.torches);
        let now = TICK_IDX.load(Ordering::Relaxed);
        let mut world = LiveRedstoneWorld {
            dim,
            reg,
            state,
            now,
            reads: Default::default(),
            writes: Default::default(),
            dispensers: Vec::new(),
            sounds: Vec::new(),
            tnt: Vec::new(),
            note_blocks: Vec::new(),
            piston_drops: Vec::new(),
            piston_events: Vec::new(),
            piston_bes: Vec::new(),
            flight_writes: Default::default(),
            piston_sounds: Vec::new(),
        };
        {
            let mut adapter = RedstoneWorldAdapter::new(reg, &mut world, &mut torches);
            adapter.update_neighbour_for_output_signal(origin);
        }
        world.state.torches = torches;
        (
            world.writes,
            world.dispensers,
            world.sounds,
            world.tnt,
            world.note_blocks,
        )
    };
    commit_redstone_writes(dim, writes, &BTreeMap::new());
    commit_live_redstone_effects(dim, dispensers, sounds, tnt, note_blocks);
}


fn redstone_component(reg: &BReg, state: u32) -> bool {
    block_behaviour_facts().is_some_and(|facts| facts.is_redstone_component(reg.name_of(state)))
}

fn nearby_redstone(reg: &BReg, dim: DimId, RsPos(x, y, z): RsPos) -> bool {
    // Live devices are usually in the edit overlay; check that small
    // neighborhood first and fall back to `block_at_dim` when the overlay
    // chunk is missing (e.g., worldgen-placed temple/city/chamber redstone).
    for dx in -2..=2 {
        for dz in -2..=2 {
            let (nx, nz) = (x + dx, z + dz);
            let key = (dim, nx >> 4, nz >> 4);
            let overlay_hit = {
                let edits = world().read(&key);
                edits.get(&key).map(|chunk| {
                    (-2..=2).any(|dy| {
                        chunk
                            .get(&local_idx(nx, y + dy, nz))
                            .is_some_and(|&state| redstone_component(reg, state))
                    })
                })
            };
            match overlay_hit {
                Some(true) => return true,
                Some(false) => {}
                None => {
                    if (-2..=2).any(|dy| redstone_component(reg, block_at_dim(dim, nx, y + dy, nz)))
                    {
                        return true;
                    }
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod redstone_host_tests {
    use super::*;

#[test]
fn live_piston_marks_isolate_same_position_across_dimensions() {
    use crate::worldgen::DimId;
    let pos = RsPos(4, 64, -2);
    let (overworld, nether) = (Some(DimId::Overworld), Some(DimId::Nether));
    let be = |now| RsMovingPistonBe {
        moved_state: 0,
        direction: RsDir::East,
        extending: true,
        source: false,
        progress: 0.0,
        progress_o: 0.0,
        last_ticked: now,
    };
    let mut marks = LivePistonMarks::default();
    marks.mark(overworld, pos, be(10));
    // The Nether view at the same coordinates sees no in-flight marker.
    assert!(marks.moving_at(nether, pos, 10).is_none());
    assert!(marks.moving_at(overworld, pos, 10).is_some());
    // Marking the Nether independently does not disturb the Overworld one.
    marks.mark(nether, pos, be(10));
    marks.clear(overworld, pos);
    assert!(marks.moving_at(nether, pos, 10).is_some());
    assert!(marks.moving_at(overworld, pos, 10).is_none());
    // Dimension-agnostic views share the `None` bucket.
    marks.mark(None, pos, be(10));
    assert!(marks.moving_at(None, pos, 10).is_some());
    assert!(marks.moving_at(overworld, pos, 10).is_none());
}
}
