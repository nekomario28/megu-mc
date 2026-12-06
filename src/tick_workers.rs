//! Bounded off-tick compute for `game_tick`'s read-only stage work.
//!
//! One scheduler primitive serves every stage: a pure `Fn(&I) -> Result<R, ()>`
//! compute runs on a small resident pool while the tick thread is still
//! upstream, and the ordered commit on the tick thread consumes a value only
//! while the inputs it recorded are still true — otherwise it recomputes
//! exactly what the serial code computed, at the same point in the tick. Every
//! mutation, broadcast, and RNG draw stays on the tick thread.
//!
//! Stages:
//!
//! * [`TickStage::MobProbe`] (`mob_plans`) — `commit_live_mob_dimension`'s
//!   read-only per-mob probes: feet/above block states, water and lava
//!   classification, the drowning "eye submerged" scan, the suffocating-cell
//!   scan, sky visibility for sun burning, the block under a sheep, the pet
//!   teleport candidate search, and the nearest/attackable/stare/look player
//!   targeting scan (including the enderman's raycast).
//! * [`TickStage::MobFireSnapshot`] (`mob_field_snapshot_batch`) —
//!   `mob_fire_and_persistence_tick`'s per-mob field copy.
//!
//! A probe plan is only applied while it is still true: the mob must not have
//! moved since the probe position was captured, the recorded world epoch
//! (`CHUNK_VERSION_SEQ`) and generation seq must still match so no `set_block`
//! landed mid-batch, the recorded spectator flags and enderman stare inputs
//! (live player pose + helmet slot) must still match, and the recorded provoked
//! flag must match the live `hurt_at` value. Anything stale falls back to the
//! identical inline computation — observable behavior is bit-identical to
//! serial.
//!
//! Safety rules mirror `stream_gen.rs`:
//!
//! * Fixed worker count (default `max(1, threads-2)` clamped to `1..=4`,
//!   `MEGU_TICK_WORKERS` to override), one bounded job list per batch — never an
//!   unbounded queue: at most one job per input, submitted in
//!   [`STAGE_BATCH_SIZE`]-sized ranges that land under one results lock.
//! * Every worker job runs under `catch_unwind`; a panic or a pool failure
//!   resolves that slot to `Failed`, and the tick thread recomputes the same
//!   values inline exactly where the serial code computed them.
//! * Kill switch `MEGU_TICK_PARALLEL=0` (checked once at startup, or forced per
//!   test) makes every batch resolve as "no plan", so the tick executes the
//!   untouched serial expressions inline.
//!
//! Aggregate counters: `TICKPAR_REQUESTED` jobs enqueued, `TICKPAR_COMPUTED`
//! plans a worker finished (the "off-tick compute ran" proof), `TICKPAR_FRESH`
//! plans the commit consumed, `TICKPAR_STALE` plans discarded for changed
//! inputs, `TICKPAR_FAILED` pool/panic/timeout losses. [`stage_report`] returns
//! the same numbers per stage for the tick profiler, and
//! `MEGU_TICKPAR_PROF=1` prints a summary line every 64 resolved batches.

use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicI64, AtomicI8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::block_registry::{breg, BReg};
use crate::worldgen::DimId;
use crate::{
    block_at_cached_dim, block_at_dim, drowned_should_hide_in_water, enderman_stared_at,
    entity_distance_sq, entity_spec_by_id, height_at_dim, item_in_tag, item_to_name,
    live_mob_block_hit, live_mob_states, mob_drowning_submerged_dim, mob_in_lava_dim,
    mob_in_water_dim, mob_passable, pet_follow_teleport_step, spider_is_hostile,
    AiEntityPerception, Client, EntityMobCategory, LiveMobPlayer, Mob, MobBehaviorState,
    PiglinBehavior, CHUNK_VERSION_SEQ,
};

// ---------------------------------------------------------------------------
// Counters / env knobs
// ---------------------------------------------------------------------------

/// Jobs handed to the worker pool.
pub(crate) static TICKPAR_REQUESTED: AtomicU64 = AtomicU64::new(0);
/// Plans a worker actually finished computing (off-tick compute proof).
pub(crate) static TICKPAR_COMPUTED: AtomicU64 = AtomicU64::new(0);
/// Plans the commit consumed (position + world epoch + live inputs still true).
pub(crate) static TICKPAR_FRESH: AtomicU64 = AtomicU64::new(0);
/// Plans discarded because a recorded input changed before the mob was reached.
pub(crate) static TICKPAR_STALE: AtomicU64 = AtomicU64::new(0);
/// Jobs lost to panic, pool failure, or a commit-side wait timeout.
pub(crate) static TICKPAR_FAILED: AtomicU64 = AtomicU64::new(0);

static PROF_COUNT: AtomicU64 = AtomicU64::new(0);

fn env_flag(name: &str, default: bool) -> bool {
    match std::env::var(name).as_deref() {
        Ok("1") | Ok("true") | Ok("TRUE") => true,
        Ok("0") | Ok("false") | Ok("FALSE") => false,
        Ok(_) => default,
        Err(_) => default,
    }
}

fn parallel_env_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| env_flag("MEGU_TICK_PARALLEL", true))
}

/// -1 = env decides, 0 = force serial, 1 = force parallel (test hook).
static PARALLEL_OVERRIDE: AtomicI8 = AtomicI8::new(-1);

fn parallel_enabled() -> bool {
    match PARALLEL_OVERRIDE.load(Ordering::Relaxed) {
        0 => false,
        1 => true,
        _ => parallel_env_enabled(),
    }
}

#[cfg(test)]
pub(crate) fn set_parallel_override(v: Option<bool>) {
    PARALLEL_OVERRIDE.store(v.map(i8::from).unwrap_or(-1), Ordering::Relaxed);
}

/// Stage jobs one worker task computes and commits as a single batch. A range
/// worker still computes each job independently — identical inputs, identical
/// output — but lands up to this many results under one `results` lock and one
/// condvar wake instead of one task/lock/notify per job.
const STAGE_BATCH_SIZE: usize = 32;

/// -1 = `STAGE_BATCH_SIZE`, otherwise the fixed range size (test hook).
static STAGE_BATCH_OVERRIDE: AtomicI64 = AtomicI64::new(-1);

fn stage_batch_size() -> usize {
    match STAGE_BATCH_OVERRIDE.load(Ordering::Relaxed) {
        n if n > 0 => n as usize,
        _ => STAGE_BATCH_SIZE,
    }
}

#[cfg(all(test, megu_vanilla_data))]
fn set_stage_batch_override(v: Option<usize>) {
    STAGE_BATCH_OVERRIDE.store(v.map(|n| n as i64).unwrap_or(-1), Ordering::Relaxed);
}

fn prof_enabled() -> bool {
    static PROF: OnceLock<bool> = OnceLock::new();
    *PROF.get_or_init(|| env_flag("MEGU_TICKPAR_PROF", false))
}

fn prof_note() {
    if !prof_enabled() {
        return;
    }
    if !PROF_COUNT
        .fetch_add(1, Ordering::Relaxed)
        .is_multiple_of(64)
    {
        return;
    }
    eprintln!(
        "TICKPAR requested={} computed={} fresh={} stale={} failed={}",
        TICKPAR_REQUESTED.load(Ordering::Relaxed),
        TICKPAR_COMPUTED.load(Ordering::Relaxed),
        TICKPAR_FRESH.load(Ordering::Relaxed),
        TICKPAR_STALE.load(Ordering::Relaxed),
        TICKPAR_FAILED.load(Ordering::Relaxed),
    );
}

// ---------------------------------------------------------------------------
// Per-stage metrics
// ---------------------------------------------------------------------------

/// One stage's counter row. Every batch a stage dispatches adds to it, so a
/// profile reader can tell which stage asked for the work, which part of it a
/// worker finished, and how much the commit could trust (`fresh`) versus
/// recompute inline (`stale`, `failed`).
struct StageMetrics {
    requested: AtomicU64,
    computed: AtomicU64,
    fresh: AtomicU64,
    stale: AtomicU64,
    failed: AtomicU64,
    elapsed_ns: AtomicU64,
}

impl StageMetrics {
    const fn new() -> Self {
        Self {
            requested: AtomicU64::new(0),
            computed: AtomicU64::new(0),
            fresh: AtomicU64::new(0),
            stale: AtomicU64::new(0),
            failed: AtomicU64::new(0),
            elapsed_ns: AtomicU64::new(0),
        }
    }
}

/// A `game_tick` stage that hands its read-only half to the worker pool. A new
/// stage costs one variant, one entry in [`TickStage::ALL`], and one batch in
/// the stage's owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TickStage {
    /// `commit_live_mob_dimension`'s per-mob block/fluid/targeting probes.
    MobProbe,
    /// `mob_fire_and_persistence_tick`'s per-mob field snapshot.
    MobFireSnapshot,
}

static MOB_PROBE_METRICS: StageMetrics = StageMetrics::new();
static MOB_FIRE_METRICS: StageMetrics = StageMetrics::new();

impl TickStage {
    const ALL: [TickStage; 2] = [TickStage::MobProbe, TickStage::MobFireSnapshot];

    pub(crate) fn name(self) -> &'static str {
        match self {
            TickStage::MobProbe => "mob_probe",
            TickStage::MobFireSnapshot => "mob_fire_snapshot",
        }
    }

    fn metrics(self) -> &'static StageMetrics {
        match self {
            TickStage::MobProbe => &MOB_PROBE_METRICS,
            TickStage::MobFireSnapshot => &MOB_FIRE_METRICS,
        }
    }

    fn note_requested(self, n: u64) {
        self.metrics().requested.fetch_add(n, Ordering::Relaxed);
        TICKPAR_REQUESTED.fetch_add(n, Ordering::Relaxed);
    }

    fn note_computed(self) {
        self.metrics().computed.fetch_add(1, Ordering::Relaxed);
        TICKPAR_COMPUTED.fetch_add(1, Ordering::Relaxed);
    }

    fn note_fresh(self, n: u64) {
        self.metrics().fresh.fetch_add(n, Ordering::Relaxed);
        TICKPAR_FRESH.fetch_add(n, Ordering::Relaxed);
    }

    fn note_stale(self, n: u64) {
        self.metrics().stale.fetch_add(n, Ordering::Relaxed);
        TICKPAR_STALE.fetch_add(n, Ordering::Relaxed);
    }

    fn note_failed(self, n: u64) {
        self.metrics().failed.fetch_add(n, Ordering::Relaxed);
        TICKPAR_FAILED.fetch_add(n, Ordering::Relaxed);
    }

    fn note_elapsed(self, elapsed: Duration) {
        let ns = elapsed.as_nanos().min(u128::from(u64::MAX)) as u64;
        self.metrics().elapsed_ns.fetch_add(ns, Ordering::Relaxed);
    }

    fn snapshot(self) -> StageSnapshot {
        let metrics = self.metrics();
        StageSnapshot {
            stage: self,
            requested: metrics.requested.load(Ordering::Relaxed),
            computed: metrics.computed.load(Ordering::Relaxed),
            fresh: metrics.fresh.load(Ordering::Relaxed),
            stale: metrics.stale.load(Ordering::Relaxed),
            failed: metrics.failed.load(Ordering::Relaxed),
            elapsed_ns: metrics.elapsed_ns.load(Ordering::Relaxed),
        }
    }
}

/// One stage's counters as the tick profiler reads them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StageSnapshot {
    pub stage: TickStage,
    pub requested: u64,
    pub computed: u64,
    pub fresh: u64,
    pub stale: u64,
    pub failed: u64,
    pub elapsed_ns: u64,
}

/// Every stage's counters, in dispatch order.
pub(crate) fn stage_report() -> Vec<StageSnapshot> {
    TickStage::ALL
        .iter()
        .copied()
        .map(TickStage::snapshot)
        .collect()
}

/// Print one row per stage. Shares `MEGU_TICKPAR_PROF=1` with the aggregate
/// line `prof_note` writes every 64 batches.
pub(crate) fn report_stages() {
    if !prof_enabled() {
        return;
    }
    for row in stage_report() {
        let elapsed_ms = row.elapsed_ns as f64 / 1_000_000.0;
        eprintln!(
            "TICKPAR stage={} requested={} computed={} fresh={} stale={} failed={} elapsed_ms={:.3}",
            row.stage.name(),
            row.requested,
            row.computed,
            row.fresh,
            row.stale,
            row.failed,
            elapsed_ms,
        );
    }
}

// ---------------------------------------------------------------------------
// Snapshot types
// ---------------------------------------------------------------------------

/// A `LiveMobPlayer` made `Send` for workers: the snapshotted scalar fields plus
/// the client handle for the few live reads the targeting rules make
/// (`is_spectator`, the enderman's live stare pose/helmet). Every live read a
/// worker performs is recorded in the plan and re-verified on the tick thread
/// before the plan is consumed.
pub(crate) struct TargetPlayer {
    pub eid: i32,
    pub pos: (f64, f64, f64),
    pub dim: DimId,
    pub held_item: Option<u32>,
    pub attackable: bool,
    pub client: Arc<Client>,
}

impl TargetPlayer {
    /// `LiveMobPlayer::perceive`, field for field.
    fn perceive(&self) -> AiEntityPerception {
        let mut p = AiEntityPerception::new(self.eid, self.pos);
        p.held_item = self.held_item;
        p
    }
}

/// One live read the enderman-stare scan performed on a player: the live
/// position/look/on-ground tuple, and the helmet name iff the scan reached the
/// helmet check (i.e. the player passed the snapshot filters and distance gate).
#[derive(Debug, PartialEq)]
struct StareRead {
    player: usize,
    pos5: (f64, f64, f64, f32, f32, bool),
    helmet: Option<String>,
}

/// The pure read-only probe bundle for one mob at one position. `probe_pos` is
/// the position every read was made at; a post-travel field (`submerged`,
/// `cell_solid`) is only reused when the mob's current position still equals it.
#[derive(Clone, Copy)]
pub(crate) struct MobEnv {
    pub probe_pos: (f64, f64, f64),
    /// `block_at_cached_dim(dim, bx, by, bz)` — feet block state.
    pub feet_state: u32,
    pub in_water: bool,
    pub in_lava: bool,
    /// `mob_drowning_submerged_dim(dim, etype, x, y, z)` at `probe_pos`.
    pub submerged: bool,
    /// `mob_cell_solid(x, y+1, z)` on `dim`'s block view.
    pub cell_solid: bool,
    /// `height_at_dim(dim, bx, bz)`.
    pub sky_height: i32,
    /// `block_at_cached_dim(dim, bx, by+2, bz)`.
    pub sky_air2: u32,
    /// `block_at_dim(dim, bx, by-1, bz)` for the sheep graze check.
    pub below_block: u32,
}

impl MobEnv {
    /// The worker computed this at `probe_pos`; if the mob's position changed
    /// (travel) the caller must recompute inline at the live position. Every
    /// use is also gated on `fresh` (`MobPlanSet::epoch_fresh` at that point):
    /// a `set_block` landing between dispatch and this use changes the live
    /// answer, so the stale probe must not stand in for it.
    pub(crate) fn submerged_or(
        &self,
        fresh: bool,
        pos: (f64, f64, f64),
        compute: impl FnOnce() -> bool,
    ) -> bool {
        if fresh && self.probe_pos == pos {
            self.submerged
        } else {
            compute()
        }
    }

    pub(crate) fn cell_solid_or(
        &self,
        fresh: bool,
        pos: (f64, f64, f64),
        compute: impl FnOnce() -> bool,
    ) -> bool {
        if fresh && self.probe_pos == pos {
            self.cell_solid
        } else {
            compute()
        }
    }

    /// `by + 1 >= height_at_dim(dim, bx, bz) && block_at_cached_dim(dim, bx,
    /// by + 2, bz) == 0`, probed or recomputed — same epoch rule as
    /// `submerged_or`.
    pub(crate) fn sky_visible_or(&self, fresh: bool, by: i32, compute: impl FnOnce() -> bool) -> bool {
        if fresh {
            by + 1 >= self.sky_height && self.sky_air2 == 0
        } else {
            compute()
        }
    }

    /// `height_at_dim(dim, bx, bz)` for the rain check — same epoch rule.
    pub(crate) fn sky_height_or(&self, fresh: bool, compute: impl FnOnce() -> i32) -> i32 {
        if fresh {
            self.sky_height
        } else {
            compute()
        }
    }

    /// `block_at_dim(dim, bx, by - 1, bz)` for the sheep graze check — same
    /// epoch rule.
    pub(crate) fn below_or(&self, fresh: bool, compute: impl FnOnce() -> u32) -> u32 {
        if fresh {
            self.below_block
        } else {
            compute()
        }
    }

}

/// Pet-teleport plan for etype 15|122. `state` is the recorded
/// `(owner, sitting)` pair read from `live_mob_states`; the plan is only reused
/// when the tick-thread re-read of that state still equals it. `teleport` is
/// `pet_follow_teleport_step`'s answer for the recorded inputs.
#[derive(Clone, Copy)]
pub(crate) struct PetPlan {
    pub state: Option<(Option<[u8; 16]>, bool)>,
    pub teleport: Option<(f64, f64, f64)>,
}

/// Player targeting outcome for one mob. Indices refer to the shared
/// `players` snapshot (same order as the tick's `LiveMobPlayer` slice), so the
/// commit phase resolves them back to `&LiveMobPlayer` without copying.
pub(crate) struct MobTargeting {
    /// Position the scan ran at — must equal the mob's post-travel position.
    pub pos: (f64, f64, f64),
    /// `hurt_at.elapsed() < 10s` as the worker saw it; re-verified live.
    pub provoked: bool,
    pub nearest: Option<usize>,
    pub target: Option<usize>,
    pub perception: Option<AiEntityPerception>,
    pub look: Option<usize>,
    /// `(players index, is_spectator)` for every live spectator read, in order.
    spectators: Vec<(usize, bool)>,
    /// Every live read the enderman stare scan performed, in order.
    stare: Vec<StareRead>,
    /// `(players index, wearing_gold_armor)` for every live piglin armor read.
    gold_armor: Vec<(usize, bool)>,
}

/// Vanilla 1.21.1 `PiglinAi.isWearingGold`: true when any equipped armor slot
/// (`5..=8`) holds an item in the data-driven `#minecraft:piglin_loved` item
/// tag (falling back to `PiglinBehavior::hostile_to` when datapack tags are
/// not mounted).
fn player_wearing_gold_armor(client: &Client) -> bool {
    let inv = client.inv.lock().unwrap_or_else(|e| e.into_inner());
    let mut names: Vec<&str> = Vec::with_capacity(4);
    for slot in 5i16..=8 {
        let Some(stack) = inv.get(&slot) else {
            continue;
        };
        if stack.1 == 0 {
            continue;
        }
        if item_in_tag(stack.0, "piglin_loved") {
            return true;
        }
        if let Some(name) = item_to_name(stack.0) {
            names.push(name);
        }
    }
    !names.is_empty() && !PiglinBehavior::default().hostile_to(client.eid, &names)
}

impl MobTargeting {
    /// Re-check every live input the plan recorded. Snapshot-derived fields
    /// (dim, attackable, held item, the snapshot `pos`/`hurt_at`) are fixed for
    /// the tick and need no re-check; the world-block inputs are covered by the
    /// batch epoch check.
    fn inputs_live(&self, players: &[TargetPlayer]) -> bool {
        for &(i, recorded) in &self.spectators {
            if players[i].client.is_spectator() != recorded {
                return false;
            }
        }
        for &(i, recorded) in &self.gold_armor {
            if player_wearing_gold_armor(&players[i].client) != recorded {
                return false;
            }
        }
        for r in &self.stare {
            let client = &players[r.player].client;
            let live5 = *client.pos.lock().unwrap_or_else(|e| e.into_inner());
            if live5 != r.pos5 {
                return false;
            }
            if let Some(recorded_head) = &r.helmet {
                let live_head = client
                    .inv
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&5)
                    .and_then(|stack| item_to_name(stack.0).map(str::to_owned))
                    .unwrap_or_default();
                if &live_head != recorded_head {
                    return false;
                }
            }
        }
        true
    }
}

/// Everything a worker computed for one mob. Consumed field-by-field; the
/// commit only trusts it while `pos` still equals the mob's position and the
/// batch epoch is fresh.
pub(crate) struct MobPlan {
    pub pos: (f64, f64, f64),
    pub env: MobEnv,
    pub pet: Option<PetPlan>,
    pub targeting: Option<MobTargeting>,
}

// ---------------------------------------------------------------------------
// Pure probes (shared by worker and inline fallback — one definition, so the
// serial semantics stay verbatim in exactly one place)
// ---------------------------------------------------------------------------

/// The env probe block serial `commit_live_mob_dimension` ran inline. Reads are
/// the same expressions, same order, same early-outs — every one of them
/// through `dim`'s own reader, so a Nether or End mob probes its own blocks
/// instead of the Overworld blocks at the same coordinates.
///
/// `_reg` is the seam's registry hand-off from the caller: every read below is
/// either a dimension-keyed block view or a `reg`-free predicate, so the probe
/// needs no registry of its own — but the parameter stays because the caller
/// and the inline fallback share this signature.
pub(crate) fn env_probe(dim: DimId, _reg: &BReg, etype: i64, pos: (f64, f64, f64)) -> MobEnv {
    let [bx, by, bz] = [
        pos.0.floor() as i32,
        pos.1.floor() as i32,
        pos.2.floor() as i32,
    ];
    let feet_state = block_at_cached_dim(dim, bx, by, bz);
    // `Entity.getOnPos`'s cell above the feet: `Mob.checkInsideBlocks` asks
    // whether it suffocates while the non-Overworld branch asks whether it
    // blocks motion, so both consumers read this one cell.
    let above_state = block_at_cached_dim(dim, bx, by + 1, bz);
    MobEnv {
        probe_pos: pos,
        feet_state,
        in_water: mob_in_water_dim(dim, etype, pos.0, pos.1, pos.2),
        in_lava: mob_in_lava_dim(dim, etype, pos.0, pos.1, pos.2),
        submerged: mob_drowning_submerged_dim(dim, etype, pos.0, pos.1, pos.2),
        // `mob_cell_solid(pos.0, pos.1 + 1.0, pos.2)` is
        // `!mob_passable(block_at_cached(that cell))`; the same cell, the same
        // predicate, read on `dim`'s block view.
        cell_solid: !mob_passable(above_state),
        sky_height: height_at_dim(dim, bx, bz),
        sky_air2: block_at_cached_dim(dim, bx, by + 2, bz),
        below_block: block_at_dim(dim, bx, by - 1, bz),
    }
}

/// Inline fallback when no valid plan exists — identical to what the worker
/// computed.
pub(crate) fn env_or(
    plan: Option<&MobPlan>,
    dim: DimId,
    reg: &BReg,
    etype: i64,
    pos: (f64, f64, f64),
) -> MobEnv {
    match plan {
        Some(p) => p.env,
        None => env_probe(dim, reg, etype, pos),
    }
}

/// Pet-teleport probe: reads `live_mob_states` and (when tamed) the owner
/// position from the shared player snapshot, then runs the pure step search.
fn pet_probe(
    dim: DimId,
    reg: &BReg,
    eid: i32,
    pos: (f64, f64, f64),
    players: &[TargetPlayer],
) -> PetPlan {
    let state = live_mob_states()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&eid)
        .and_then(|state| match &state.behavior {
            Some(MobBehaviorState::Cat(pet) | MobBehaviorState::Wolf(pet)) => {
                Some((pet.owner, pet.sitting))
            }
            _ => None,
        });
    let teleport = if let Some((Some(owner), sitting)) = state {
        players
            .iter()
            .find(|p| p.dim == dim && p.client.uuid == owner)
            .and_then(|p| {
                pet_follow_teleport_step(dim, p.pos, pos, sitting, |d, x, y, z| {
                    reg.blocks_motion(block_at_cached_dim(d, x, y, z))
                })
            })
    } else {
        None
    };
    PetPlan { state, teleport }
}

/// The whole player-targeting block, verbatim from the serial loop but writing
/// indices instead of `&LiveMobPlayer`, plus recording every live client read
/// so the commit can prove the inputs are unchanged before reusing it.
#[allow(clippy::too_many_arguments)]
fn compute_targeting(
    etype: i64,
    eye_height: f32,
    position: (f64, f64, f64),
    cell: (i32, i32, i32),
    players: &[TargetPlayer],
    dim: DimId,
    reg: &BReg,
    day: bool,
    hostile: bool,
    provoked: bool,
    in_water: bool,
    sky_height: i32,
) -> MobTargeting {
    let pos = [position.0, position.1, position.2];
    let (_bx, by, _bz) = cell;
    let distance = |p: &TargetPlayer| entity_distance_sq(position, p.pos);
    let mut spectators: Vec<(usize, bool)> = Vec::new();
    let nearest = players
        .iter()
        .enumerate()
        .filter(|(i, p)| {
            if p.dim != dim {
                return false;
            }
            let s = p.client.is_spectator();
            spectators.push((*i, s));
            !s
        })
        .min_by(|(_, a), (_, b)| distance(a).total_cmp(&distance(b)))
        .map(|(i, _)| i);
    let target = players
        .iter()
        .enumerate()
        .filter(|(_, p)| {
            p.dim == dim && p.attackable && hostile && distance(p) <= 64.0f64.powi(2)
        })
        .min_by(|(_, a), (_, b)| distance(a).total_cmp(&distance(b)))
        .map(|(i, _)| i);
    let spec = entity_spec_by_id(etype);
    let target = if spec.is_some_and(|s| s.category == EntityMobCategory::Monster) {
        target
    } else {
        None
    };
    let mut stare = Vec::new();
    let mut gold_armor = Vec::new();
    let target = if provoked {
        target
    } else {
        match spec.map(|s| s.name) {
            Some("minecraft:spider")
                if !spider_is_hostile(
                    day,
                    if day && by + 1 >= sky_height { 15 } else { 0 },
                    false,
                ) =>
            {
                None
            }
            Some("minecraft:drowned") if drowned_should_hide_in_water(day, in_water) => None,
            Some("minecraft:zombified_piglin") => None,
            Some("minecraft:piglin") => players
                .iter()
                .enumerate()
                .filter(|(i, p)| {
                    if !(p.dim == dim
                        && p.attackable
                        && hostile
                        && distance(p) <= 64.0f64.powi(2))
                    {
                        return false;
                    }
                    let wearing_gold = player_wearing_gold_armor(&p.client);
                    gold_armor.push((*i, wearing_gold));
                    !wearing_gold
                })
                .min_by(|(_, a), (_, b)| distance(a).total_cmp(&distance(b)))
                .map(|(i, _)| i),
            Some("minecraft:enderman") => {
                let enderman_eye = [pos[0], pos[1] + f64::from(eye_height), pos[2]];
                let mut stared = false;
                for (i, p) in players.iter().enumerate() {
                    if p.dim != dim || !p.attackable {
                        continue;
                    }
                    let pos5 = *p.client.pos.lock().unwrap_or_else(|e| e.into_inner());
                    let (px, py, pz, pyaw, ppitch, ..) = pos5;
                    if entity_distance_sq(position, (px, py, pz)) > 64.0f64.powi(2) {
                        stare.push(StareRead {
                            player: i,
                            pos5,
                            helmet: None,
                        });
                        continue;
                    }
                    let yaw = f64::from(pyaw).to_radians();
                    let pitch = f64::from(ppitch).to_radians();
                    let player_eye = [px, py + 1.62, pz];
                    let player_look = [
                        -yaw.sin() * pitch.cos(),
                        -pitch.sin(),
                        yaw.cos() * pitch.cos(),
                    ];
                    let head = p
                        .client
                        .inv
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&5)
                        .and_then(|stack| item_to_name(stack.0).map(str::to_owned))
                        .unwrap_or_default();
                    let block_hit = live_mob_block_hit(dim, reg, player_eye, enderman_eye);
                    stared = enderman_stared_at(
                        player_eye,
                        player_look,
                        enderman_eye,
                        &head,
                        block_hit.is_none(),
                    );
                    stare.push(StareRead {
                        player: i,
                        pos5,
                        helmet: Some(head),
                    });
                    if stared {
                        break;
                    }
                }
                if stared {
                    target
                } else {
                    None
                }
            }
            _ => target,
        }
    };
    let perception = target.map(|t| {
        let mut p = players[t].perceive();
        p.line_of_sight = live_mob_block_hit(
            dim,
            reg,
            [pos[0], pos[1] + f64::from(eye_height), pos[2]],
            [p.position.0, p.position.1 + 1.62, p.position.2],
        )
        .is_none();
        p
    });
    let tempting = match etype {
        19 => Some(853),
        22 | 87 => Some(854),
        77 => Some(1097),
        _ => None,
    };
    let look = tempting
        .and_then(|item| {
            players
                .iter()
                .enumerate()
                .filter(|(i, p)| {
                    if !(p.dim == dim && p.held_item == Some(item)) {
                        return false;
                    }
                    let s = p.client.is_spectator();
                    spectators.push((*i, s));
                    !s && distance(p) < 100.0
                })
                .min_by(|(_, a), (_, b)| distance(a).total_cmp(&distance(b)))
                .map(|(i, _)| i)
        })
        .or(nearest);
    MobTargeting {
        pos: position,
        provoked,
        nearest,
        target,
        perception,
        look,
        spectators,
        stare,
        gold_armor,
    }
}

// ---------------------------------------------------------------------------
// Stage scheduler: pure compute on the pool, ordered commit on the tick thread
// ---------------------------------------------------------------------------

/// One resolved slot: the computed value, or the failure marker a panicking or
/// lost job leaves so the commit falls back inline instead of parking on a slot
/// nothing will ever fill.
enum StageSlot<R> {
    Done(Box<R>),
    Failed,
}

/// The pure compute one stage hands the pool: one input, one value, or `Err`
/// for "this slot has no value" (the same fallback a panic takes).
type StageCompute<I, R> = Arc<dyn Fn(&I) -> Result<R, ()> + Send + Sync>;

/// State one dispatched batch shares with its workers. `inputs[i]` is `None`
/// for a job gated out before dispatch: the commit resolves such a slot as an
/// ordinary inline fallback, without counting a failure.
struct StageShared<I, R> {
    inputs: Vec<Option<I>>,
    results: Mutex<Vec<Option<StageSlot<R>>>>,
    done_cv: Condvar,
    compute: StageCompute<I, R>,
    stage: TickStage,
}

impl<I, R> StageShared<I, R>
where
    I: Send + Sync + 'static,
    R: Send + 'static,
{
    /// Compute every pending job in `start..end`, then land the whole range
    /// under one `results` lock and one condvar wake. Jobs run in index order
    /// with the inputs the dispatch recorded, so each value is the one the
    /// serial code computes — only the granularity of the synchronization
    /// changed.
    fn resolve_range(&self, start: usize, end: usize) {
        let mut resolved: Vec<(usize, StageSlot<R>)> = Vec::with_capacity(end - start);
        for idx in start..end {
            let Some(input) = self.inputs[idx].as_ref() else {
                continue;
            };
            let slot = match catch_unwind(AssertUnwindSafe(|| (self.compute)(input))) {
                Ok(Ok(value)) => {
                    self.stage.note_computed();
                    StageSlot::Done(Box::new(value))
                }
                Ok(Err(())) | Err(_) => StageSlot::Failed,
            };
            resolved.push((idx, slot));
        }
        if resolved.is_empty() {
            return;
        }
        {
            let mut results = self.results.lock().unwrap_or_else(|e| e.into_inner());
            for (idx, slot) in resolved {
                results[idx] = Some(slot);
            }
        }
        self.done_cv.notify_all();
    }

    /// Fail every still-pending slot in `start..end`. Reached when a range body
    /// unwinds outside a single job (a poisoned results lock, say): the commit
    /// must never park on a slot no worker will fill. The loss is counted when
    /// the commit resolves the slot, like every other lost job.
    fn fail_range(&self, start: usize, end: usize) {
        let mut failed = false;
        {
            let mut results = self.results.lock().unwrap_or_else(|e| e.into_inner());
            for idx in start..end {
                if self.inputs[idx].is_some() && results[idx].is_none() {
                    results[idx] = Some(StageSlot::Failed);
                    failed = true;
                }
            }
        }
        if failed {
            self.done_cv.notify_all();
        }
    }
}

/// A dispatched stage batch — the ordered commit handle. Resolving slot `i`
/// waits for that job; the caller then decides whether the value still
/// describes the world it is about to mutate
/// ([`TickStageBatch::accept`]).
pub(crate) struct TickStageBatch<I, R> {
    shared: Option<Arc<StageShared<I, R>>>,
    stage: TickStage,
    len: usize,
    epoch: Option<u64>,
    gen_seq: u64,
    started: Instant,
    stalled: bool,
}

impl<I, R> TickStageBatch<I, R>
where
    I: Send + Sync + 'static,
    R: Send + 'static,
{
    /// A batch that dispatched nothing. `validate_epoch` still records the
    /// world epoch, so a serial batch reports the same freshness verdict the
    /// dispatched one would have.
    fn empty(stage: TickStage, len: usize, validate_epoch: bool) -> Self {
        Self {
            shared: None,
            stage,
            len,
            epoch: validate_epoch.then(|| CHUNK_VERSION_SEQ.load(Ordering::Relaxed)),
            gen_seq: if validate_epoch {
                crate::current_gen_seq()
            } else {
                0
            },
            started: Instant::now(),
            stalled: false,
        }
    }

    /// `true` while no block write and no generation reset has landed since the
    /// batch was dispatched — the batch's world reads still describe the world
    /// the serial code would see. A stage that reads no world state
    /// (`validate_epoch == false`) is always fresh, and every value it resolves
    /// counts as consumed.
    pub(crate) fn epoch_fresh(&self) -> bool {
        match self.epoch {
            Some(epoch) => {
                CHUNK_VERSION_SEQ.load(Ordering::Relaxed) == epoch
                    && crate::current_gen_seq() == self.gen_seq
            }
            None => true,
        }
    }

    /// Slot `i`'s value, waiting for its worker if needed. `None` when the slot
    /// was gated out before dispatch, the job failed, or the batch stalled.
    pub(crate) fn resolve(&mut self, i: usize) -> Option<R> {
        if self.stalled {
            return None;
        }
        let shared = self.shared.as_ref()?;
        if i >= self.len || i >= shared.inputs.len() || shared.inputs[i].is_none() {
            return None;
        }
        let mut results = shared.results.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(slot) = results[i].take() {
                return match slot {
                    StageSlot::Done(value) => {
                        // A stage with no epoch gate has nothing left to
                        // re-check: resolving slot `i` *is* consuming it, so it
                        // is counted `fresh` here instead of via `accept`.
                        if self.epoch.is_none() {
                            self.stage.note_fresh(1);
                        }
                        Some(*value)
                    }
                    StageSlot::Failed => {
                        self.stage.note_failed(1);
                        None
                    }
                };
            }
            let (guard, timeout) = shared
                .done_cv
                .wait_timeout(results, Duration::from_millis(250))
                .unwrap_or_else(|e| e.into_inner());
            results = guard;
            if timeout.timed_out() {
                // A lost worker must never hang the tick: give up on the whole
                // batch — later slots resolve instantly as inline fallbacks.
                self.stalled = true;
                self.stage.note_failed(1);
                return None;
            }
        }
    }

    /// Book-keeping for the commit's own freshness decision: `ok` counts as a
    /// consumed (`fresh`) value, `!ok` as a discarded (`stale`) one.
    pub(crate) fn accept(&self, ok: bool) -> bool {
        if ok {
            self.stage.note_fresh(1);
        } else {
            self.stage.note_stale(1);
        }
        ok
    }

    /// Count `n` values the commit rejected for an input that changed after
    /// dispatch, without going through [`TickStageBatch::accept`].
    pub(crate) fn reject(&self, n: u64) {
        self.stage.note_stale(n);
    }
}

impl<I, R> Drop for TickStageBatch<I, R> {
    fn drop(&mut self) {
        self.stage.note_elapsed(self.started.elapsed());
        prof_note();
    }
}

/// Dispatch `inputs` to the resident pool and return the ordered commit handle.
///
/// `compute` must be a pure function of one input. The commit re-checks the
/// inputs it recorded before consuming a value, so a worker that read a world
/// the tick thread has since changed only costs an inline recomputation. `Err`
/// means "this slot has no value" — the same fallback a panic takes.
pub(crate) fn run_parallel_stage_batch<I, R>(
    stage: TickStage,
    inputs: Vec<Option<I>>,
    validate_epoch: bool,
    compute: impl Fn(&I) -> Result<R, ()> + Send + Sync + 'static,
) -> TickStageBatch<I, R>
where
    I: Send + Sync + 'static,
    R: Send + 'static,
{
    let len = inputs.len();
    let mut batch = TickStageBatch::empty(stage, len, validate_epoch);
    if len == 0 || !parallel_enabled() {
        return batch;
    }
    let pool = pool();
    if !pool.ensure_spawned() {
        stage.note_failed(1);
        return batch;
    }
    let shared = Arc::new(StageShared {
        inputs,
        results: Mutex::new((0..len).map(|_| None).collect()),
        done_cv: Condvar::new(),
        compute: Arc::new(compute),
        stage,
    });
    // Chunk the inputs into fixed-size ranges: each pool task computes a
    // contiguous slice and commits it under one lock + one wake, so 500 jobs
    // cost ~16 tasks and ~16 synchronizations instead of 1,500 of each. Slots
    // stay indexed by input position, so resolution order — and therefore every
    // observable output — is unchanged.
    let size = stage_batch_size();
    let mut requested = 0u64;
    let mut start = 0usize;
    while start < len {
        let end = (start + size).min(len);
        let pending = shared.inputs[start..end]
            .iter()
            .filter(|job| job.is_some())
            .count();
        if pending > 0 {
            requested += pending as u64;
            let range = Arc::clone(&shared);
            let job = Work::Stage(Box::new(move || {
                if catch_unwind(AssertUnwindSafe(|| range.resolve_range(start, end))).is_err() {
                    range.fail_range(start, end);
                }
            }));
            if !pool.submit(job) {
                // The pool is stopping: drop this batch and let the stage run
                // the untouched serial expressions inline — the same fallback a
                // failed spawn takes, instead of parking the tick on slots no
                // worker will ever drain. Ranges already accepted still
                // compute; their values are simply never consumed.
                stage.note_failed(requested);
                return batch;
            }
        }
        start = end;
    }
    stage.note_requested(requested);
    batch.shared = Some(shared);
    batch
}

enum Work {
    /// One bounded range of a dispatched stage batch: compute every pending
    /// input in the range and land it under one results lock.
    Stage(Box<dyn FnOnce() + Send + 'static>),
    /// Bare job used by the pool's own tests (panic survival, job accounting).
    #[cfg(test)]
    Test(Box<dyn FnOnce() + Send>),
}

/// Queue plus stop flag, both under one mutex.
///
/// `stopped` deliberately lives *inside* the condvar-guarded state rather than
/// in a sibling `AtomicBool`: `shutdown` sets it while holding this lock and
/// every worker re-checks it under the same lock after waking, so there is no
/// window in which a worker has decided to park and the owner has already
/// stopped. Either the worker acquires the lock first and observes `stopped`,
/// or `shutdown` acquires it first and the worker's park happens before the
/// `notify_all`, which then cannot be lost.
struct PoolState {
    pending: VecDeque<Work>,
    stopped: bool,
}

/// Everything a tick worker shares with the pool owner. Workers hold an
/// `Arc<Self>`, never an `Arc<Pool>`: a pool whose owner is dropped must still
/// be able to stop and join its workers, which is impossible if the workers'
/// own handles are what keeps the owner alive.
struct PoolShared {
    state: Mutex<PoolState>,
    work_cv: Condvar,
    /// Workers currently inside [`PoolShared::worker_loop`], incremented on
    /// entry and decremented when the loop returns (panic included). It is the
    /// exit proof a `Drop`-join completed: `JoinHandle::join` returning while
    /// this is non-zero would mean the loop never observed `stopped`.
    live: AtomicUsize,
}

/// Keeps [`PoolShared::live`] exact on every exit path, including a panic that
/// unwinds out of a job arm.
struct LiveGuard<'a>(&'a AtomicUsize);

impl Drop for LiveGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

struct Pool {
    shared: Arc<PoolShared>,
    spawned: OnceLock<bool>,
    workers: usize,
    handles: Mutex<Vec<std::thread::JoinHandle<()>>>,
}

fn worker_count() -> usize {
    static COUNT: OnceLock<usize> = OnceLock::new();
    *COUNT.get_or_init(|| {
        std::env::var("MEGU_TICK_WORKERS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or_else(|| {
                std::thread::available_parallelism()
                    .map(|n| n.get().saturating_sub(2))
                    .unwrap_or(1)
                    .clamp(1, 4)
            })
            .clamp(1, 16)
    })
}

/// The process-lifetime pool. A `OnceLock` static has no teardown hook, so
/// `POOL` is resident for the whole run by design: the pool exists to avoid a
/// per-burst `clone`/`join` of its worker set, keeps no lock while idle, and
/// the OS reclaims the parked threads at process exit. That is a deliberate
/// lifetime choice, not a missing shutdown path — [`Pool`] itself now owns the
/// stop flag, the handles and the `Drop` join, and a locally constructed pool
/// (tests, or any future sub-burst owner) goes away cleanly.
fn pool() -> &'static Pool {
    static POOL: OnceLock<Pool> = OnceLock::new();
    POOL.get_or_init(|| Pool::new(worker_count()))
}

impl Pool {
    fn new(workers: usize) -> Self {
        Pool {
            shared: Arc::new(PoolShared {
                state: Mutex::new(PoolState {
                    pending: VecDeque::new(),
                    stopped: false,
                }),
                work_cv: Condvar::new(),
                live: AtomicUsize::new(0),
            }),
            spawned: OnceLock::new(),
            workers: workers.max(1),
            handles: Mutex::new(Vec::new()),
        }
    }

    /// Start every worker once. `false` when a spawn failed: the caller then
    /// takes its inline path instead of parking on a batch no worker drains.
    fn ensure_spawned(&self) -> bool {
        *self.spawned.get_or_init(|| {
            let mut handles = self.handles.lock().unwrap_or_else(|e| e.into_inner());
            let mut ok = true;
            for i in 0..self.workers {
                let shared = Arc::clone(&self.shared);
                match std::thread::Builder::new()
                    .name(format!("tickpar-{i}"))
                    .spawn(move || shared.worker_loop())
                {
                    Ok(h) => handles.push(h),
                    Err(_) => {
                        ok = false;
                        break;
                    }
                }
            }
            ok
        })
    }

    /// Enqueue one job. `false` once the pool is stopping: a batch submitted
    /// into a dead pool would never be drained, so the caller must fall back
    /// to the serial path rather than park on it.
    fn submit(&self, w: Work) -> bool {
        {
            let mut state = self.lock();
            if state.stopped {
                return false;
            }
            state.pending.push_back(w);
        }
        self.shared.work_cv.notify_one();
        true
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, PoolState> {
        self.shared.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Set the stop flag, wake every worker and join them.
    ///
    /// Running jobs finish first — a range worker already committed to a
    /// `start..end` still lands its results, exactly as `shutdown` in
    /// `async_chunk_delivery` lets in-flight builds publish. Queued jobs are
    /// dropped, which the [`Pool::submit`] refusal above makes unreachable
    /// for a live batch: whichever side of the flag a submit lands on, the
    /// owner either got its job accepted or kept the serial path.
    ///
    /// Ownership contract: the pool's owner is the only caller, and it does not
    /// run `shutdown` concurrently with `submit` (a `Drop` implies it has
    /// exclusive access). The stop/notify pair itself is fully synchronized —
    /// only the `handles` drain assumes single-owner discipline.
    fn shutdown(&self) {
        {
            let mut state = self.lock();
            state.stopped = true;
            state.pending.clear();
        }
        self.shared.work_cv.notify_all();
        let me = std::thread::current().id();
        let mut skipped_self = false;
        let mut handles = self.handles.lock().unwrap_or_else(|e| e.into_inner());
        for h in handles.drain(..) {
            // A job that drops the last owner runs inside its own worker: it
            // cannot join itself, and by the time this returns that loop has
            // already observed `stopped`.
            if h.thread().id() == me {
                skipped_self = true;
                continue;
            }
            let _ = h.join();
        }
        debug_assert!(
            skipped_self || self.shared.live.load(Ordering::Relaxed) == 0,
            "a worker outlived its join: the stop flag or notify_all did not reach it"
        );
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl PoolShared {
    fn worker_loop(self: &Arc<Self>) {
        // Keep the thread-local tick-stage guard active for the worker's entire
        // lifetime so `worldgen::on_tick_thread()` is always true on tick workers
        // and probes never trigger synchronous worldgen.
        let _tick_guard = crate::worldgen::enter_tick_stage();
        self.live.fetch_add(1, Ordering::Relaxed);
        let _live = LiveGuard(&self.live);
        loop {
            let work = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if let Some(w) = state.pending.pop_front() {
                        break w;
                    }
                    // Checked under the same lock `shutdown` sets it under:
                    // no missed wakeup is possible, and the notify that
                    // follows the store reaches this park.
                    if state.stopped {
                        return;
                    }
                    state = self.work_cv.wait(state).unwrap_or_else(|e| e.into_inner());
                }
            };
            match work {
                // A stage range guards itself: `resolve_range` catches per job,
                // and an unwind outside one job still fails every pending slot
                // in the range so the tick falls back inline instead of
                // stalling on the condvar timeout.
                Work::Stage(job) => {
                    let _ = catch_unwind(AssertUnwindSafe(job));
                }
                #[cfg(test)]
                Work::Test(job) => {
                    let _ = catch_unwind(AssertUnwindSafe(job));
                }
            }
        }
    }
}

/// One mob's probe inputs, snapshotted on the tick thread when the batch is
/// dispatched: the mob handle, the position every read is made at, the live
/// `hurt_at` instant the provoked flag is derived from, and the spec's eye
/// height.
struct MobJobInput {
    mob: Arc<Mob>,
    pos: (f64, f64, f64),
    hurt_at: Instant,
    eye_height: f32,
}

/// `true` for the entity types that carry a tameable pet behavior — the
/// registry decides which those are (`MobBehaviorState::for_etype` builds the
/// cat and wolf states from the same table the live mob gets), so the probe
/// never names an entity id. A parrot carries a pet state but no follow
/// teleport (`pet_probe` matches cat and wolf only).
fn has_pet_follow_state(etype: i64) -> bool {
    matches!(
        MobBehaviorState::for_etype(etype),
        Some(MobBehaviorState::Cat(_) | MobBehaviorState::Wolf(_))
    )
}

/// One mob's probe bundle. Shared by the pool's compute closure and (through
/// [`env_or`] and [`MobPlanSet::targeting`]) by the inline fallback, so the
/// off-tick and serial paths run the same expressions.
///
/// `breg()` cannot be missing mid-tick — `mob_tick` returns before it starts
/// without a registry — so a `None` here is a pool-side loss: `Err(())` leaves
/// the slot without a plan, and the commit recomputes inline.
fn probe_mob(
    job: &MobJobInput,
    players: &[TargetPlayer],
    dim: DimId,
    day: bool,
    hostile: bool,
) -> Result<MobPlan, ()> {
    let reg = breg().ok_or(())?;
    let env = env_probe(dim, reg, job.mob.etype, job.pos);
    let pet = has_pet_follow_state(job.mob.etype)
        .then(|| pet_probe(dim, reg, job.mob.eid, job.pos, players));
    let provoked = job.hurt_at.elapsed() < Duration::from_secs(10);
    let targeting = compute_targeting(
        job.mob.etype,
        job.eye_height,
        job.pos,
        (
            job.pos.0.floor() as i32,
            job.pos.1.floor() as i32,
            job.pos.2.floor() as i32,
        ),
        players,
        dim,
        reg,
        day,
        hostile,
        provoked,
        env.in_water,
        env.sky_height,
    );
    Ok(MobPlan {
        pos: job.pos,
        env,
        pet,
        targeting: Some(targeting),
    })
}

/// One dimension's dispatched probe batch. `take_valid` resolves slot `i`
/// (waiting on the worker if needed) and returns the plan only while it still
/// describes the mob and the world the commit is about to act on.
pub(crate) struct MobPlanSet {
    batch: TickStageBatch<MobJobInput, MobPlan>,
    players: Arc<Vec<TargetPlayer>>,
}

impl MobPlanSet {
    /// `true` while no block write or generation reset has landed since the
    /// batch was dispatched — the plans' world reads are still the world the
    /// serial code would have seen.
    pub(crate) fn epoch_fresh(&self) -> bool {
        self.batch.epoch_fresh()
    }

    /// Slot `i`'s plan, iff a worker produced one and it was captured at this
    /// exact mob position with a still-fresh epoch.
    pub(crate) fn take_valid(&mut self, i: usize, pos: (f64, f64, f64)) -> Option<MobPlan> {
        let plan = self.resolve(i)?;
        let fresh = plan.pos == pos && self.batch.epoch_fresh();
        self.batch.accept(fresh).then_some(plan)
    }

    /// Slot `i`'s plan, waiting on its worker if needed. `None` when the plan
    /// was gated out, lost to a panic or timeout, or the batch stalled.
    fn resolve(&mut self, i: usize) -> Option<MobPlan> {
        self.batch.resolve(i)
    }

    /// The targeting plan for this mob iff every recorded input (position,
    /// provoked flag, spectator flags, stare pose/helmets) and the world epoch
    /// still match — else recomputes inline, exactly as serial did.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn targeting(
        &self,
        plan: Option<MobTargeting>,
        provoked: bool,
        position: (f64, f64, f64),
        cell: (i32, i32, i32),
        env: &MobEnv,
        etype: i64,
        eye_height: f32,
        dim: DimId,
        reg: &BReg,
        day: bool,
        hostile: bool,
    ) -> MobTargeting {
        if let Some(t) = plan {
            if t.pos == position
                && t.provoked == provoked
                && self.epoch_fresh()
                && t.inputs_live(&self.players)
            {
                return t;
            }
            self.batch.reject(1);
        }
        compute_targeting(
            etype,
            eye_height,
            position,
            cell,
            &self.players,
            dim,
            reg,
            day,
            hostile,
            provoked,
            env.in_water,
            env.sky_height,
        )
    }
}

/// Entry point for `prepare_live_mob_dimension`: snapshot the planning inputs and
/// hand the pure probes to the pool. Every mutation still happens on the tick
/// thread; this only prepares answers.
#[derive(Clone, Copy)]
pub(crate) struct MobPlanOptions {
    pub day: bool,
    pub hostile: bool,
    pub activation: i32,
}

pub(crate) fn mob_plans(
    dim: DimId,
    mobs_snap: &[Arc<Mob>],
    players: &[LiveMobPlayer<'_>],
    dead: &[bool],
    hot: &[bool],
    options: MobPlanOptions,
) -> MobPlanSet {
    let players: Arc<Vec<TargetPlayer>> = Arc::new(
        players
            .iter()
            .map(|p| TargetPlayer {
                eid: p.client.eid,
                pos: p.pos,
                dim: p.dim,
                held_item: p.held_item,
                attackable: p.attackable,
                client: p.client.clone(),
            })
            .collect(),
    );
    // Job selection mirrors the loop's own early-out gates (dead, cold, dead-
    // soon, spec-less, out of activation range) so workers don't spend time on
    // plans the loop can never consume.
    let activation_full = options.activation >= crate::LoadBudget::FULL.entity_activation_range;
    let activation_sq = (options.activation as f64).powi(2);
    let mut inputs: Vec<Option<MobJobInput>> = Vec::with_capacity(mobs_snap.len());
    for (i, m) in mobs_snap.iter().enumerate() {
        let mut job = None;
        if !dead[i] && hot[i] && *m.hp.lock().unwrap_or_else(|e| e.into_inner()) > 0.0 {
            let pos_guard = m.pos.lock().unwrap_or_else(|e| e.into_inner());
            let pos = (pos_guard.0, pos_guard.1, pos_guard.2);
            let cell = [
                pos.0.floor() as i32,
                pos.1.floor() as i32,
                pos.2.floor() as i32,
            ];
            let activation_ok = activation_full
                || players
                    .iter()
                    .any(|p| p.dim == dim && entity_distance_sq(pos, p.pos) <= activation_sq);
            if let (true, Some(spec)) = (activation_ok, entity_spec_by_id(m.etype)) {
                if spec.max_health > 0.0 && cell[1] >= -64 && cell[1] <= 320 {
                    job = Some(MobJobInput {
                        mob: m.clone(),
                        pos,
                        hurt_at: *m.hurt_at.lock().unwrap_or_else(|e| e.into_inner()),
                        eye_height: spec.eye_height,
                    });
                }
            }
        }
        inputs.push(job);
    }
    let probe_players = Arc::clone(&players);
    let (day, hostile) = (options.day, options.hostile);
    let batch = run_parallel_stage_batch(
        TickStage::MobProbe,
        inputs,
        true,
        move |job: &MobJobInput| probe_mob(job, &probe_players, dim, day, hostile),
    );
    MobPlanSet { batch, players }
}

// ---------------------------------------------------------------------------
// `MobFireSnapshot`: per-mob field copy for the persistence stage
// ---------------------------------------------------------------------------

/// Every mutable field of a live [`Mob`], each read under its own lock. The
/// serial `mob_fire_and_persistence_tick` copied exactly these into the
/// throwaway `Mob` the persistence step mutates; that copy is the stage's
/// read-only half, so it runs on the pool and the ordered commit rebuilds the
/// same `Vec<Mob>` it always did.
#[derive(Debug, PartialEq)]
pub(crate) struct MobFields {
    pub pos: (f64, f64, f64, f32, f32),
    pub hp: f32,
    pub last_hit: Instant,
    pub hurt_at: Instant,
    pub last_hurt_tick: Option<u64>,
    pub fuse: i32,
    pub fire_ticks: i32,
    pub love: i32,
    pub air: i32,
    pub vel: [f64; 3],
}

/// One mob's fields. The pool's compute closure and the commit's inline
/// fallback both call this, so the two paths cannot drift apart.
pub(crate) fn mob_fields(mob: &Mob) -> MobFields {
    MobFields {
        pos: *mob.pos.lock().unwrap_or_else(|e| e.into_inner()),
        hp: *mob.hp.lock().unwrap_or_else(|e| e.into_inner()),
        last_hit: *mob.last_hit.lock().unwrap_or_else(|e| e.into_inner()),
        hurt_at: *mob.hurt_at.lock().unwrap_or_else(|e| e.into_inner()),
        last_hurt_tick: *mob.last_hurt_tick.lock().unwrap_or_else(|e| e.into_inner()),
        fuse: *mob.fuse.lock().unwrap_or_else(|e| e.into_inner()),
        fire_ticks: *mob.fire_ticks.lock().unwrap_or_else(|e| e.into_inner()),
        love: *mob.love.lock().unwrap_or_else(|e| e.into_inner()),
        air: *mob.air.lock().unwrap_or_else(|e| e.into_inner()),
        vel: *mob.vel.lock().unwrap_or_else(|e| e.into_inner()),
    }
}

/// Dispatch one batch of per-mob field snapshots. The stage reads no world
/// state — a mob's fields are its own and the tick thread is the only writer —
/// so no epoch validation is needed.
pub(crate) fn mob_field_snapshot_batch(mobs: &[Arc<Mob>]) -> TickStageBatch<Arc<Mob>, MobFields> {
    let inputs: Vec<Option<Arc<Mob>>> = mobs.iter().cloned().map(Some).collect();
    run_parallel_stage_batch(
        TickStage::MobFireSnapshot,
        inputs,
        false,
        |mob: &Arc<Mob>| Ok(mob_fields(mob)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn stub_env() -> MobEnv {
        MobEnv {
            probe_pos: (1.5, 65.0, 1.5),
            feet_state: 0,
            in_water: false,
            in_lava: false,
            submerged: true,
            cell_solid: true,
            sky_height: 64,
            sky_air2: 0,
            below_block: 0,
        }
    }

    fn stub_plan(pos: (f64, f64, f64)) -> MobPlan {
        MobPlan {
            pos,
            env: stub_env(),
            pet: None,
            targeting: None,
        }
    }

    /// A mob a plan can be prepared for. Zombie: a spec'd hostile with no pet,
    /// tempting, or spider branch, so every plan field is a pure function of
    /// the shared inputs.
    fn stub_mob(dim: DimId, eid: i32, x: f64) -> Arc<Mob> {
        Arc::new(Mob {
            dim,
            eid,
            uuid: [eid as u8; 16],
            etype: 124,
            pos: Mutex::new((x, 65.0, x, 0.0, 0.0)),
            hp: Mutex::new(20.0),
            last_hit: Mutex::new(Instant::now() - Duration::from_secs(60)),
            hurt_at: Mutex::new(Instant::now() - Duration::from_secs(60)),
            last_hurt_tick: Mutex::new(None),
            vel: Mutex::new([0.0; 3]),
            fuse: Mutex::new(0),
            fire_ticks: Mutex::new(0),
            love: Mutex::new(0),
            air: Mutex::new(300),
        })
    }

    fn stub_job(eid: i32, x: f64) -> MobJobInput {
        MobJobInput {
            mob: stub_mob(DimId::Overworld, eid, x),
            pos: (x, 65.0, x),
            hurt_at: Instant::now() - Duration::from_secs(60),
            eye_height: 1.62,
        }
    }

    /// A plan set whose slots the caller fills by hand. The batch is dispatched
    /// (not empty), so `resolve`/`take_valid` see exactly the slot contents the
    /// test installs — including a slot that never resolves.
    fn make_set(
        inputs: Vec<Option<MobJobInput>>,
        results: Vec<Option<StageSlot<MobPlan>>>,
    ) -> (Arc<StageShared<MobJobInput, MobPlan>>, MobPlanSet) {
        let players = Arc::new(Vec::new());
        let len = inputs.len();
        let epoch = CHUNK_VERSION_SEQ.load(Ordering::Relaxed);
        let shared = Arc::new(StageShared {
            inputs,
            results: Mutex::new(results),
            done_cv: Condvar::new(),
            compute: Arc::new(|_job: &MobJobInput| Err(())),
            stage: TickStage::MobProbe,
        });
        let batch = TickStageBatch {
            shared: Some(Arc::clone(&shared)),
            stage: TickStage::MobProbe,
            len,
            epoch: Some(epoch),
            gen_seq: crate::current_gen_seq(),
            started: Instant::now(),
            stalled: false,
        };
        (shared, MobPlanSet { batch, players })
    }

    #[test]
    fn env_probe_reuses_only_at_probe_pos_and_fresh_epoch() {
        let env = stub_env();
        let pos = env.probe_pos;
        assert!(env.submerged_or(true, pos, || panic!("must reuse")));
        assert!(env.cell_solid_or(true, pos, || panic!("must reuse")));
        // A moved mob (travel) must recompute inline, not trust the probe.
        let other = (pos.0 + 0.5, pos.1, pos.2);
        assert!(!env.submerged_or(true, other, || false));
        assert!(!env.cell_solid_or(true, other, || false));
        // A stale epoch must recompute too — the probed value no longer
        // describes the block a live read would see.
        assert!(!env.submerged_or(false, pos, || false));
        assert!(!env.cell_solid_or(false, pos, || false));
        let mut recomputed = false;
        let _ = env.submerged_or(false, pos, || {
            recomputed = true;
            false
        });
        assert!(recomputed);
        assert!(env.sky_visible_or(true, 63, || panic!("must reuse")));
        // Stale epoch: the probed `true` must not stand in — compute decides.
        assert!(!env.sky_visible_or(false, 63, || false));
    }

    #[test]
    fn results_resolve_in_slot_order_regardless_of_fill_order() {
        let pos_a = (1.0, 65.0, 1.0);
        let pos_b = (2.0, 65.0, 2.0);
        let pos_c = (3.0, 65.0, 3.0);
        let (batch, mut set) = make_set(
            vec![
                Some(stub_job(1, 1.0)),
                Some(stub_job(2, 2.0)),
                Some(stub_job(3, 3.0)),
            ],
            vec![None, None, None],
        );
        // A writer fills the slots out of order, like racing workers would;
        // `resolve` still returns each slot in order once filled. (Going
        // through `resolve`, not `take_valid`: the epoch gate is covered by
        // its own tests and a concurrent test's world writes must not make
        // this ordering property flaky.)
        let writer = batch.clone();
        std::thread::spawn(move || {
            for (idx, pos) in [(2usize, pos_c), (0, pos_a), (1, pos_b)] {
                std::thread::sleep(Duration::from_millis(10));
                writer.results.lock().unwrap_or_else(|e| e.into_inner())[idx] =
                    Some(StageSlot::Done(Box::new(stub_plan(pos))));
                writer.done_cv.notify_all();
            }
        });
        assert_eq!(set.resolve(0).map(|p| p.pos), Some(pos_a));
        assert_eq!(set.resolve(1).map(|p| p.pos), Some(pos_b));
        assert_eq!(set.resolve(2).map(|p| p.pos), Some(pos_c));
    }

    #[test]
    fn err_slot_falls_back_and_counts_failure() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let before = TICKPAR_FAILED.load(Ordering::Relaxed);
        let (_batch, mut set) =
            make_set(vec![Some(stub_job(1, 1.0))], vec![Some(StageSlot::Failed)]);
        assert!(set.take_valid(0, (0.0, 0.0, 0.0)).is_none());
        assert_eq!(TICKPAR_FAILED.load(Ordering::Relaxed), before + 1);
    }

    #[test]
    fn skipped_slot_falls_back_without_counting_failure() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let before = TICKPAR_FAILED.load(Ordering::Relaxed);
        // A job gated out before dispatch has no slot to fill: the commit
        // resolves it as an ordinary inline fallback without a failure count.
        let (_batch, mut set) = make_set(vec![None], vec![None]);
        assert!(set.take_valid(0, (0.0, 0.0, 0.0)).is_none());
        assert_eq!(TICKPAR_FAILED.load(Ordering::Relaxed), before);
    }

    #[test]
    fn moved_mob_stales_the_plan() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let before = TICKPAR_STALE.load(Ordering::Relaxed);
        let plan_pos = (1.0, 65.0, 1.0);
        let (_batch, mut set) = make_set(
            vec![Some(stub_job(1, plan_pos.0))],
            vec![Some(StageSlot::Done(Box::new(stub_plan(plan_pos))))],
        );
        // The mob moved between dispatch and commit (pet teleport, knockback):
        // the plan no longer describes it and must not be consumed.
        assert!(set.take_valid(0, (9.0, 65.0, 9.0)).is_none());
        assert_eq!(TICKPAR_STALE.load(Ordering::Relaxed), before + 1);
    }

    #[test]
    fn block_write_stales_every_plan_in_the_batch() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let plan_pos = (1.0, 65.0, 1.0);
        let (_batch, mut set) = make_set(
            vec![Some(stub_job(1, plan_pos.0))],
            vec![Some(StageSlot::Done(Box::new(stub_plan(plan_pos))))],
        );
        let stale_before = TICKPAR_STALE.load(Ordering::Relaxed);
        // A `set_block` (or generation write) after dispatch bumps the epoch;
        // the plan's world reads no longer describe the world serial would see.
        // Simulated by rewinding the batch's recorded epoch — touching the
        // real global would race other tests' in-flight batches.
        set.batch.epoch = Some(CHUNK_VERSION_SEQ.load(Ordering::Relaxed).wrapping_sub(1));
        assert!(set.take_valid(0, plan_pos).is_none());
        assert_eq!(TICKPAR_STALE.load(Ordering::Relaxed), stale_before + 1);
    }

    #[test]
    fn lost_slot_stalls_the_batch_not_the_tick() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // A slot that never resolves must not hang the commit: after the
        // timeout the whole batch is marked dead and later slots resolve
        // instantly as fallbacks.
        let (_batch, mut set) = make_set(
            vec![Some(stub_job(1, 1.0)), Some(stub_job(2, 2.0))],
            vec![None, None],
        );
        let started = Instant::now();
        assert!(set.take_valid(0, (0.0, 0.0, 0.0)).is_none());
        assert!(started.elapsed() >= Duration::from_millis(200));
        assert!(set.batch.stalled);
        let again = Instant::now();
        assert!(set.take_valid(1, (0.0, 0.0, 0.0)).is_none());
        assert!(again.elapsed() < Duration::from_millis(50));
    }

    #[test]
    fn serial_mode_resolves_nothing() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut set = MobPlanSet {
            batch: TickStageBatch::empty(TickStage::MobProbe, 4, true),
            players: Arc::new(Vec::new()),
        };
        for i in 0..4 {
            assert!(set.take_valid(i, (0.0, 0.0, 0.0)).is_none());
        }
    }

    #[test]
    fn worker_survives_a_panicking_job() {
        assert!(pool().ensure_spawned());
        let ran = Arc::new(AtomicUsize::new(0));
        for _ in 0..4 {
            assert!(pool().submit(Work::Test(Box::new(|| panic!("boom")))));
        }
        for _ in 0..4 {
            let ran = ran.clone();
            assert!(pool().submit(Work::Test(Box::new(move || {
                ran.fetch_add(1, Ordering::Relaxed);
            }))));
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while ran.load(Ordering::Relaxed) < 4 {
            assert!(Instant::now() < deadline, "workers did not survive panic");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn every_submitted_job_runs_exactly_once() {
        assert!(pool().ensure_spawned());
        let ran = Arc::new(AtomicUsize::new(0));
        for _ in 0..32 {
            let ran = ran.clone();
            assert!(pool().submit(Work::Test(Box::new(move || {
                ran.fetch_add(1, Ordering::Relaxed);
            }))));
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while ran.load(Ordering::Relaxed) < 32 {
            assert!(Instant::now() < deadline, "jobs lost or duplicated");
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(ran.load(Ordering::Relaxed), 32);
    }

    #[test]
    fn dropping_a_local_pool_stops_and_joins_every_worker() {
        // A local pool owns its threads: the drop below must park them out of
        // `worker_loop` and join them, which the global pool never has to do.
        let pool = Pool::new(2);
        let shared = Arc::clone(&pool.shared);
        assert!(pool.ensure_spawned());
        let ran = Arc::new(AtomicUsize::new(0));
        for _ in 0..8 {
            let ran = Arc::clone(&ran);
            assert!(pool.submit(Work::Test(Box::new(move || {
                ran.fetch_add(1, Ordering::Relaxed);
            }))));
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while ran.load(Ordering::Relaxed) < 8 {
            assert!(Instant::now() < deadline, "the local pool ran no job");
            std::thread::sleep(Duration::from_millis(5));
        }
        // Both workers are spawned and idle — i.e. parked in `work_cv.wait`,
        // the state a `stopped`-without-notify would strand forever.
        let deadline = Instant::now() + Duration::from_secs(10);
        while shared.live.load(Ordering::Relaxed) < 2 {
            assert!(Instant::now() < deadline, "both workers must be live");
            std::thread::sleep(Duration::from_millis(5));
        }
        pool.shutdown();
        assert_eq!(
            shared.live.load(Ordering::Relaxed),
            0,
            "every worker must leave worker_loop before shutdown returns"
        );
        assert!(
            !pool.submit(Work::Test(Box::new(|| {}))),
            "a stopped pool refuses work instead of accepting a batch no one drains"
        );
        // The `Drop` join is idempotent with the explicit shutdown above.
        drop(pool);
    }

    #[test]
    fn shutdown_wakes_parked_workers_off_the_tick_thread() {
        let pool = Pool::new(2);
        let shared = Arc::clone(&pool.shared);
        assert!(pool.ensure_spawned());
        let deadline = Instant::now() + Duration::from_secs(10);
        while shared.live.load(Ordering::Relaxed) < 2 {
            assert!(Instant::now() < deadline, "both workers must be live");
            std::thread::sleep(Duration::from_millis(5));
        }
        // The only reason `shutdown` can return is that both parked workers
        // observed `stopped` and exited: the flag is set under the queue lock
        // and the following `notify_all` cannot be lost. A lost wakeup parks
        // this join forever, so bound it and fail instead of hanging the suite.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            s.spawn(|| {
                pool.shutdown();
                let _ = tx.send(());
            });
            rx.recv_timeout(Duration::from_secs(10))
                .expect("shutdown must wake parked workers and join them");
        });
        assert_eq!(shared.live.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn kill_switch_makes_every_slot_inline() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        set_parallel_override(Some(false));
        let mobs: Vec<Arc<Mob>> = Vec::new();
        let players: Vec<LiveMobPlayer<'_>> = Vec::new();
        let mut set = mob_plans(
            DimId::Overworld,
            &mobs,
            &players,
            &[],
            &[],
            MobPlanOptions {
                day: true,
                hostile: true,
                activation: 32,
            },
        );
        assert!(set.batch.shared.is_none());
        assert!(set.take_valid(0, (0.0, 0.0, 0.0)).is_none());
        set_parallel_override(None);
    }

    #[cfg(megu_vanilla_data)]
    fn perception_eq(a: &AiEntityPerception, b: &AiEntityPerception) -> bool {
        a.entity_id == b.entity_id
            && a.position == b.position
            && a.width == b.width
            && a.line_of_sight == b.line_of_sight
            && a.held_item == b.held_item
            && a.in_love == b.in_love
            && a.compatible == b.compatible
    }

    #[cfg(megu_vanilla_data)]
    fn targeting_eq(a: &MobTargeting, b: &MobTargeting) -> bool {
        a.pos == b.pos
            && a.provoked == b.provoked
            && a.nearest == b.nearest
            && a.target == b.target
            && a.look == b.look
            && a.spectators == b.spectators
            && a.stare == b.stare
            && match (&a.perception, &b.perception) {
                (Some(x), Some(y)) => perception_eq(x, y),
                (None, None) => true,
                _ => false,
            }
    }

    #[cfg(megu_vanilla_data)]
    fn plans_equal(a: &MobPlan, b: &MobPlan) -> bool {
        a.pos == b.pos
            && a.env.probe_pos == b.env.probe_pos
            && a.env.feet_state == b.env.feet_state
            && a.env.in_water == b.env.in_water
            && a.env.in_lava == b.env.in_lava
            && a.env.submerged == b.env.submerged
            && a.env.cell_solid == b.env.cell_solid
            && a.env.sky_height == b.env.sky_height
            && a.env.sky_air2 == b.env.sky_air2
            && a.env.below_block == b.env.below_block
            && match (&a.pet, &b.pet) {
                (Some(x), Some(y)) => {
                    x.state == y.state && x.teleport == y.teleport
                }
                (None, None) => true,
                _ => false,
            }
            && match (&a.targeting, &b.targeting) {
                (Some(x), Some(y)) => targeting_eq(x, y),
                (None, None) => true,
                _ => false,
            }
    }

    /// Chunked range dispatch must produce bit-identical plans to the old
    /// one-task-per-mob dispatch: same mobs, same gates, every chunk boundary
    /// (1, 31, 32, 33) and a 200-mob run.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn batched_ranges_preserve_bit_identical_plans() {
        crate::test_support::require_vanilla_data();
        // The world read by `env_probe` must not move mid-comparison; the
        // guard also serializes against the serial/parallel fixture's
        // `set_parallel_override` window in tick_tests.
        let _guard = crate::world_guard();
        set_parallel_override(Some(true));
        let run = |n: usize, batch: Option<usize>| -> Vec<Option<MobPlan>> {
            set_stage_batch_override(batch);
            let mobs: Vec<Arc<Mob>> = (0..n)
                .map(|i| stub_mob(DimId::Overworld, 10_000 + i as i32, i as f64 * 0.5))
                .collect();
            let dead = vec![false; n];
            let hot = vec![true; n];
            let mut set = mob_plans(
                DimId::Overworld,
                &mobs,
                &[],
                &dead,
                &hot,
                MobPlanOptions {
                    day: true,
                    hostile: true,
                    activation: i32::MAX,
                },
            );
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                out.push(set.resolve(i));
            }
            out
        };
        // A serial-mode interloper (another test's override) resolves every
        // slot to None; retry until the pool actually produced plans.
        let attempt = |n: usize, batch: Option<usize>| -> Vec<Option<MobPlan>> {
            for _ in 0..8 {
                let out = run(n, batch);
                if out.iter().all(Option::is_some) {
                    return out;
                }
            }
            panic!("worker pool produced no plans for {n} mobs");
        };
        for n in [1usize, 31, 32, 33, 200] {
            let reference = attempt(n, Some(1));
            for batch in [Some(31), Some(32), Some(33), None] {
                let got = attempt(n, batch);
                for (i, (want, have)) in reference.iter().zip(got.iter()).enumerate() {
                    let (Some(want), Some(have)) = (want, have) else {
                        panic!("mob {i} of {n} (batch {batch:?}) lost its plan");
                    };
                    assert!(
                        plans_equal(want, have),
                        "mob {i} of {n} (batch {batch:?}) plan diverged"
                    );
                }
            }
        }
        set_stage_batch_override(None);
        set_parallel_override(None);
    }

    #[test]
    fn targeting_inputs_live_replays_recorded_reads() {
        let (client, _peer) = crate::effect_tests::client_pair();
        let client = Arc::new(client);
        let players = vec![TargetPlayer {
            eid: client.eid,
            pos: (0.0, 65.0, 0.0),
            dim: DimId::Overworld,
            held_item: None,
            attackable: true,
            client: client.clone(),
        }];
        let mut t = MobTargeting {
            pos: (1.0, 65.0, 1.0),
            provoked: false,
            nearest: None,
            target: None,
            perception: None,
            look: None,
            spectators: vec![(0, client.is_spectator())],
            stare: vec![StareRead {
                player: 0,
                pos5: *client.pos.lock().unwrap_or_else(|e| e.into_inner()),
                helmet: None,
            }],
            gold_armor: Vec::new(),
        };
        assert!(t.inputs_live(&players));
        // A spectator-flag flip invalidates the recorded reads.
        *client.gm.lock().unwrap_or_else(|e| e.into_inner()) = 3;
        assert!(!t.inputs_live(&players));
        *client.gm.lock().unwrap_or_else(|e| e.into_inner()) = 0;
        assert!(t.inputs_live(&players));
        // A moved player (stare pose read) invalidates too.
        let mut pos = *client.pos.lock().unwrap_or_else(|e| e.into_inner());
        pos.0 += 8.0;
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) = pos;
        assert!(!t.inputs_live(&players));
        pos.0 -= 8.0;
        *client.pos.lock().unwrap_or_else(|e| e.into_inner()) = pos;
        assert!(t.inputs_live(&players));
        // A helmet-slot change invalidates only when it was recorded.
        t.stare[0].helmet = Some(String::new());
        assert!(t.inputs_live(&players));
        client
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(5, (crate::name_to_item("minecraft:carved_pumpkin").unwrap(), 1, Vec::new()));
        assert!(!t.inputs_live(&players));
    }

    /// The scheduler primitive is stage-agnostic: a stage with no world reads
    /// and no epoch gate still lands every value in input order, dispatching
    /// each input exactly once.
    #[test]
    fn stage_batch_is_reusable_and_commits_in_input_order() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let inputs: Vec<Option<u32>> = (0..64u32).map(Some).collect();
        let expected: Vec<u32> = (0..64u32).map(|i| i * 3).collect();
        let mut dispatched = 0u64;
        for _ in 0..8 {
            set_parallel_override(Some(true));
            let before = TICKPAR_REQUESTED.load(Ordering::Relaxed);
            let mut batch = run_parallel_stage_batch(
                TickStage::MobFireSnapshot,
                inputs.clone(),
                false,
                |i: &u32| Ok(i * 3),
            );
            let mut committed = Vec::with_capacity(inputs.len());
            for i in 0..inputs.len() {
                committed.push(batch.resolve(i).unwrap_or(i as u32 * 3));
            }
            dispatched = TICKPAR_REQUESTED.load(Ordering::Relaxed) - before;
            assert_eq!(committed, expected, "the commit changed the values");
            assert!(!batch.stalled, "the pool stalled on a live batch");
            if dispatched == inputs.len() as u64 {
                break;
            }
        }
        set_parallel_override(None);
        assert_eq!(
            dispatched,
            inputs.len() as u64,
            "the pool never accepted one job per input"
        );
    }

    /// A stage whose compute reads the world hands nothing to a commit whose
    /// world epoch moved: the value is discarded and the owner recomputes
    /// inline.
    #[test]
    fn stale_epoch_rejects_every_computed_value() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        set_parallel_override(Some(true));
        let inputs: Vec<Option<u32>> = (0..8u32).map(Some).collect();
        let mut batch =
            run_parallel_stage_batch(TickStage::MobProbe, inputs, true, |i: &u32| Ok(*i));
        assert!(batch.epoch_fresh(), "a just-dispatched batch must be fresh");
        // A `set_block` landing between dispatch and commit is simulated by
        // rewinding the recorded epoch: touching the real global would race
        // other tests' in-flight batches.
        batch.epoch = Some(CHUNK_VERSION_SEQ.load(Ordering::Relaxed).wrapping_sub(1));
        assert!(!batch.epoch_fresh());
        let stale_before = TICKPAR_STALE.load(Ordering::Relaxed);
        for i in 0..8usize {
            // The value the worker produced is still there — the commit is the
            // side that must refuse it.
            assert_eq!(batch.resolve(i).unwrap_or(i as u32), i as u32);
            assert!(
                !batch.accept(batch.epoch_fresh()),
                "a stale value was accepted"
            );
        }
        assert_eq!(
            TICKPAR_STALE.load(Ordering::Relaxed) - stale_before,
            8,
            "every rejected value must be counted as stale"
        );
        set_parallel_override(None);
    }

    /// A panicking job costs exactly its own slot: the commit falls back inline
    /// for it, the failure is counted, and the pool stays healthy for the next
    /// batch.
    #[test]
    fn panicking_job_fails_only_its_slot_and_pool_stays_healthy() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut saw_failure = false;
        for _ in 0..8 {
            set_parallel_override(Some(true));
            let failed_before = TICKPAR_FAILED.load(Ordering::Relaxed);
            let inputs: Vec<Option<u32>> = (0..12u32).map(Some).collect();
            let mut batch =
                run_parallel_stage_batch(TickStage::MobFireSnapshot, inputs, false, |i: &u32| {
                    assert_ne!(*i, 3, "job 3 explodes");
                    Ok(*i)
                });
            let mut committed = Vec::new();
            for i in 0..12usize {
                committed.push(batch.resolve(i).unwrap_or(i as u32));
            }
            assert_eq!(
                committed,
                (0..12u32).collect::<Vec<_>>(),
                "the panicking slot must fall back inline, not corrupt the batch"
            );
            if TICKPAR_FAILED.load(Ordering::Relaxed) > failed_before {
                saw_failure = true;
                break;
            }
        }
        assert!(saw_failure, "the panicking job never reached the pool");
        let mut healthy = false;
        for _ in 0..8 {
            let computed_before = TICKPAR_COMPUTED.load(Ordering::Relaxed);
            let mut batch = run_parallel_stage_batch(
                TickStage::MobFireSnapshot,
                vec![Some(7u32)],
                false,
                |i: &u32| Ok(i + 1),
            );
            if batch.resolve(0) == Some(8)
                && TICKPAR_COMPUTED.load(Ordering::Relaxed) > computed_before
            {
                healthy = true;
                break;
            }
        }
        set_parallel_override(None);
        assert!(
            healthy,
            "the pool must keep computing after a panicking job"
        );
    }

    /// The persistence stage's snapshot must be the same values, in the same
    /// order, as the serial per-mob field copy it replaced.
    #[test]
    fn mob_field_snapshots_match_the_inline_copy() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mobs: Vec<Arc<Mob>> = (0..40)
            .map(|i| stub_mob(DimId::Overworld, 1_000 + i, i as f64 * 0.25))
            .collect();
        let mut off_tick = false;
        for _ in 0..8 {
            set_parallel_override(Some(true));
            let before = TICKPAR_COMPUTED.load(Ordering::Relaxed);
            let mut batch = mob_field_snapshot_batch(&mobs);
            for (i, mob) in mobs.iter().enumerate() {
                let fields = batch.resolve(i).unwrap_or_else(|| mob_fields(mob));
                assert_eq!(
                    fields,
                    mob_fields(mob),
                    "mob {i} snapshot diverged from the inline copy"
                );
            }
            if TICKPAR_COMPUTED.load(Ordering::Relaxed) > before {
                off_tick = true;
                break;
            }
        }
        set_parallel_override(None);
        assert!(off_tick, "the snapshot stage never ran on the pool");
    }

    /// Every active dimension's probe batch is dispatched before any of them
    /// commits — the shape `mob_tick` runs so all dimensions compute
    /// concurrently — and each commit then lands plans bit-identical to the
    /// inline probe for the same gate set, in registered dimension order.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn multi_dimension_probe_batches_commit_in_dimension_order() {
        crate::test_support::require_vanilla_data();
        // The world read by `env_probe` must not move mid-comparison; the guard
        // also serializes against the serial/parallel fixture's override window.
        let _guard = crate::world_guard();

        let dims = [DimId::Overworld, DimId::Nether, DimId::End];
        let mobs: Vec<Arc<Mob>> = (0..24usize)
            .map(|i| stub_mob(dims[i % dims.len()], 20_000 + i as i32, i as f64 * 1.5))
            .collect();
        let per_dim: Vec<Vec<Arc<Mob>>> = dims
            .iter()
            .map(|dim| mobs.iter().filter(|mob| mob.dim == *dim).cloned().collect())
            .collect();
        let dead: Vec<Vec<bool>> = per_dim.iter().map(|m| vec![false; m.len()]).collect();
        let hot: Vec<Vec<bool>> = per_dim.iter().map(|m| vec![true; m.len()]).collect();
        // What each commit must land: the inline probe over the same gates.
        let expected: Vec<Vec<MobPlan>> = dims
            .iter()
            .enumerate()
            .map(|(k, dim)| {
                per_dim[k]
                    .iter()
                    .map(|mob| {
                        let job = plan_job(mob).expect("a spec'd mob always yields a job");
                        probe_mob(&job, &[], *dim, true, true)
                            .expect("the inline probe cannot fail")
                    })
                    .collect()
            })
            .collect();

        let mut proven = false;
        for _ in 0..8 {
            set_parallel_override(Some(true));
            // Phase 1: dispatch every dimension.
            let mut sets: Vec<MobPlanSet> = dims
                .iter()
                .enumerate()
                .map(|(k, dim)| {
                    mob_plans(
                        *dim,
                        &per_dim[k],
                        &[],
                        &dead[k],
                        &hot[k],
                        MobPlanOptions {
                            day: true,
                            hostile: true,
                            activation: i32::MAX,
                        },
                    )
                })
                .collect();
            // Phase 2: commit in `DimId::all_registered()` order.
            let mut committed: Vec<Vec<Option<MobPlan>>> = Vec::with_capacity(dims.len());
            for (k, mobs_k) in per_dim.iter().enumerate() {
                let mut row = Vec::with_capacity(mobs_k.len());
                for (i, mob) in mobs_k.iter().enumerate() {
                    let (x, y, z, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
                    row.push(sets[k].take_valid(i, (x, y, z)));
                }
                committed.push(row);
            }
            if committed.iter().flatten().any(Option::is_none) {
                // A concurrent serial-mode window; the pool produced nothing.
                continue;
            }
            for (k, row) in committed.iter().enumerate() {
                for (i, plan) in row.iter().enumerate() {
                    let plan = plan.as_ref().expect("checked above");
                    assert!(
                        plans_equal(plan, &expected[k][i]),
                        "dimension {} mob {i} diverged from the inline probe",
                        dims[k].index()
                    );
                }
            }
            proven = true;
            break;
        }
        set_parallel_override(None);
        assert!(
            proven,
            "the pool never produced plans for every dimension's batch"
        );
    }

    #[cfg(megu_vanilla_data)]
    fn plan_job(mob: &Arc<Mob>) -> Option<MobJobInput> {
        let spec = entity_spec_by_id(mob.etype)?;
        let (x, y, z, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
        Some(MobJobInput {
            mob: mob.clone(),
            pos: (x, y, z),
            hurt_at: *mob.hurt_at.lock().unwrap_or_else(|e| e.into_inner()),
            eye_height: spec.eye_height,
        })
    }

    // -----------------------------------------------------------------------
    // `env_probe` is dimension-complete: every read below describes the
    // dimension the probe was asked about. Each fixture seeds ONE coordinate in
    // all three dimensions with different blocks, so an answer that came from
    // the Overworld reader instead of the probed dimension's reporter cannot
    // agree with the assertions.
    // -----------------------------------------------------------------------

    /// One seeded overlay cell, restored on drop. `set_block_dim` would also
    /// book light edits, band patches and scheduled fluid/leaf ticks — side
    /// effects a read-only probe fixture would have to unpick — and the block
    /// views `env_probe` reads consult the overlay first, so writing it is
    /// enough to pin the answer.
    #[cfg(megu_vanilla_data)]
    struct SeededCell {
        dim: DimId,
        x: i32,
        y: i32,
        z: i32,
        saved: Option<u32>,
    }

    #[cfg(megu_vanilla_data)]
    impl SeededCell {
        fn set(dim: DimId, x: i32, y: i32, z: i32, st: u32) -> Self {
            let key = (dim, x >> 4, z >> 4);
            let mut w = crate::world().write(&key);
            let saved = w
                .entry(key)
                .or_default()
                .insert(crate::local_idx(x, y, z), st);
            Self {
                dim,
                x,
                y,
                z,
                saved,
            }
        }
    }

    #[cfg(megu_vanilla_data)]
    impl Drop for SeededCell {
        fn drop(&mut self) {
            let key = (self.dim, self.x >> 4, self.z >> 4);
            let idx = crate::local_idx(self.x, self.y, self.z);
            let mut w = crate::world().write(&key);
            let cell = w.entry(key).or_default();
            match self.saved {
                Some(prev) => {
                    cell.insert(idx, prev);
                }
                None => {
                    cell.remove(&idx);
                }
            }
        }
    }

    /// The one cell every fixture writes: feet at `(5, 60, 5)`, head at
    /// `(5, 61, 5)`.
    #[cfg(megu_vanilla_data)]
    const SEED_CELL: (i32, i32, i32) = (5, 60, 5);

    /// A zombie's probe position — 0.6 x 1.95 with a 1.74 eye height, so its
    /// body spans the feet column `60..=61` and its eye sits inside `(5,61,5)`.
    #[cfg(megu_vanilla_data)]
    const PROBE_POS: (f64, f64, f64) = (5.5, 60.0, 5.5);

    /// Seed `[Overworld, Nether, End]`'s feet and head cells at
    /// [`SEED_CELL`] with the states given, in one call so no fixture can
    /// seed one dimension and probe another.
    #[cfg(megu_vanilla_data)]
    fn seed_three_dims(feet: [u32; 3], above: [u32; 3]) -> Vec<SeededCell> {
        let dims = [DimId::Overworld, DimId::Nether, DimId::End];
        let (x, y, z) = SEED_CELL;
        let mut cells = Vec::with_capacity(2 * dims.len());
        for (k, dim) in dims.into_iter().enumerate() {
            cells.push(SeededCell::set(dim, x, y, z, feet[k]));
            cells.push(SeededCell::set(dim, x, y + 1, z, above[k]));
        }
        cells
    }

    #[cfg(megu_vanilla_data)]
    fn probe_dim(dim: DimId, etype: i64) -> MobEnv {
        let reg = breg().expect("the block registry loads with vanilla data");
        env_probe(dim, reg, etype, PROBE_POS)
    }

    /// Nether lava is the Nether's: the Nether probe reads the Nether cell, so
    /// the Overworld water at the very same coordinates neither wets the mob
    /// nor hides the lava it is standing in.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn env_probe_reads_nether_lava_not_overworld_water() {
        crate::test_support::require_vanilla_data();
        let _guard = crate::world_guard();
        let water = crate::name_to_state("water").expect("water");
        let lava = crate::name_to_state("lava").expect("lava");
        let air = crate::name_to_state("air").unwrap_or(0);
        let _seeded = seed_three_dims([water, lava, air], [water, lava, air]);
        let etype = crate::name_to_etype("minecraft:zombie").expect("zombie");

        let nether = probe_dim(DimId::Nether, etype);
        assert_eq!(
            nether.feet_state, lava,
            "the Nether probe must read the Nether feet cell"
        );
        assert!(
            nether.in_lava,
            "a Nether mob standing in Nether lava is in lava"
        );
        assert!(!nether.in_water, "Nether lava is not Nether water");
        assert!(
            !nether.submerged,
            "a lava cell does not submerge the eye in water"
        );
        assert!(!nether.cell_solid, "lava does not suffocate");

        let overworld = probe_dim(DimId::Overworld, etype);
        assert_eq!(
            overworld.feet_state, water,
            "the Overworld probe must read the Overworld feet cell"
        );
        assert!(
            overworld.in_water,
            "the Overworld mob at that cell is in water"
        );
        assert!(!overworld.in_lava, "Overworld water is not lava");
        assert!(
            overworld.submerged,
            "the eye sits inside the water cell above the feet"
        );

        let end = probe_dim(DimId::End, etype);
        assert_eq!(
            end.feet_state, air,
            "the End probe must read the End feet cell"
        );
        assert!(
            !end.in_water && !end.in_lava,
            "the End cell at these coordinates is dry"
        );
    }

    /// Water is detected in the dimension that holds it. The Overworld cell is
    /// air, so an `env_probe` that fell back to the Overworld readers would
    /// report Nether and End water as dry.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn env_probe_reads_nether_and_end_water_from_their_own_cells() {
        crate::test_support::require_vanilla_data();
        let _guard = crate::world_guard();
        let air = crate::name_to_state("air").unwrap_or(0);
        let water = crate::name_to_state("water").expect("water");
        let _seeded = seed_three_dims([air, water, water], [air, water, water]);
        let etype = crate::name_to_etype("minecraft:zombie").expect("zombie");

        for dim in [DimId::Nether, DimId::End] {
            let env = probe_dim(dim, etype);
            assert_eq!(
                env.feet_state, water,
                "{dim:?}: the probe must read its own water cell"
            );
            assert!(env.in_water, "{dim:?}: the mob is standing in water");
            assert!(!env.in_lava, "{dim:?}: water is not lava");
            assert!(
                env.submerged,
                "{dim:?}: the eye sits inside the water cell above the feet"
            );
            assert!(!env.cell_solid, "{dim:?}: water does not suffocate");
        }

        let overworld = probe_dim(DimId::Overworld, etype);
        assert_eq!(overworld.feet_state, air, "the Overworld cell is air");
        assert!(
            !overworld.in_water && !overworld.in_lava && !overworld.submerged,
            "Nether and End water must not wet the Overworld mob at that cell"
        );
    }

    /// The suffocating head cell is the probed dimension's: the End holds stone
    /// above the feet while the same coordinates are air in the Overworld and
    /// lava in the Nether, and only the End probe reports the cell solid.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn env_probe_reads_the_end_suffocating_cell_not_the_overworld_one() {
        crate::test_support::require_vanilla_data();
        let _guard = crate::world_guard();
        let air = crate::name_to_state("air").unwrap_or(0);
        let lava = crate::name_to_state("lava").expect("lava");
        let stone = crate::name_to_state("stone").expect("stone");
        // Overworld: solid feet, air head. Nether: lava. End: air feet, stone head.
        let _seeded = seed_three_dims([stone, lava, air], [air, lava, stone]);
        let etype = crate::name_to_etype("minecraft:zombie").expect("zombie");

        let end = probe_dim(DimId::End, etype);
        assert!(
            end.cell_solid,
            "a solid End head cell suffocates a mob standing in the End"
        );
        assert_eq!(end.feet_state, air, "the End feet cell is the End's air");

        let overworld = probe_dim(DimId::Overworld, etype);
        assert!(!overworld.cell_solid, "an air head cell does not suffocate");
        assert_eq!(
            overworld.feet_state, stone,
            "the Overworld feet cell is solid"
        );

        let nether = probe_dim(DimId::Nether, etype);
        assert!(!nether.cell_solid, "lava does not suffocate");
        assert!(nether.in_lava, "the Nether mob is standing in lava");
    }
}
