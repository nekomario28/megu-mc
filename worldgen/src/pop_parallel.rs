// pop_parallel.rs — the populate wave pool: its job and message types, the box scheduler that
// keeps two live jobs' read/write windows apart, and the chunk-promotion job.
//
// A chunk's promotion boundary (`ChunkMap`'s load path then `LevelChunk.postProcessGeneration`,
// see `promotion_light`) used to run inside the owner's commit, which made it the wave's serial
// tail: measured 261.8 ms of `pop_parallel`'s 342.3 ms of wall time ran on one thread while the
// pool's other workers went idle. The owner now only *selects* the promoted chunks — the 3x3
// `promotion_window_ready` scan, `ensure_terrain_marks_for_chunk` and `take_shape_marks`, all
// O(metadata) — and hands the pass, together with the chunk's cell flush, to a pool job.
//
// The scheduler is what makes that safe. Every job declares the chunk box it may read or write
// (a placement: its 3x3 placement window; a promotion: its own 3x3 plus the 3x3 of each chunk it
// promotes, because `postProcessGeneration` samples the light of that ring and ticks its fluids
// one block further). A job is handed to the pool only when its box meets no live job's box, so
// a promotion's `feat_c` / `feat_hm` / sky-light / emitter reads can never race a concurrent
// flush or placement. Under `spacing = 4` (colored waves) a promotion box (radius 2) and a
// placement box (radius 1) never meet, so nothing waits; under the default `spacing = 3` a rare
// distance-3 pair parks in `deferred` and goes out the moment the conflicting job reports back.
// A deferred job therefore always dispatches eventually — a live job always terminates, and
// promotion jobs are offered ahead of new placements.

use crate::block_registry::breg;
use crate::generation_context::{FlatChunkWriteMap, FC};
use crate::worldgen::{
    pop_view_shard, CoordMap, Gen, MarkSrc, PopFlushChunk, PopReadView, POP_WRITE_RADIUS,
};
use std::collections::BinaryHeap;

/// One job's chunk box `[x0, x1, z0, z1]`, inclusive, in chunks.
pub(crate) type ChunkBox = [i32; 4];

/// The chunk box a placement job reads and writes: its 3x3 placement window
/// (`POP_WRITE_RADIUS` on each side).
pub(crate) fn place_bbox(c: (i32, i32)) -> ChunkBox {
    [
        c.0 - POP_WRITE_RADIUS,
        c.0 + POP_WRITE_RADIUS,
        c.1 - POP_WRITE_RADIUS,
        c.1 + POP_WRITE_RADIUS,
    ]
}

/// Whether two chunk boxes share a chunk.
pub(crate) fn boxes_meet(a: ChunkBox, b: ChunkBox) -> bool {
    a[0] <= b[1] && b[0] <= a[1] && a[2] <= b[3] && b[2] <= a[3]
}

// ---------------------------------------------------------------- the wave's shared maps
//
// `sky_light_sources` and `feat_emitters` live in the view for the duration of a wave: the
// promotion pass writes the `ChunkSkyLightSources` snapshots it materializes into it, the flush
// invalidates them again, and the light flood reads the emitter index from it. Both are moved in
// by `Gen::pop_read_view` and back out by `Gen::restore_from_pop_read_view`, so nothing is cloned
// and the owner ends the wave with exactly the state its own map would have.

impl PopReadView {
    /// `Gen::has_sky_light_sources` on the wave's shared map.
    #[inline]
    pub(crate) fn has_sky_light_sources(&self, cx: i32, cz: i32) -> bool {
        self.sky_light_sources[pop_view_shard(cx, cz)]
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&(cx, cz))
    }

    /// `Gen::sky_light_source` on the wave's shared map.
    #[inline]
    pub(crate) fn sky_light_source(&self, x: i32, z: i32) -> Option<i32> {
        let (cx, cz) = (x >> 4, z >> 4);
        let map = self.sky_light_sources[pop_view_shard(cx, cz)]
            .read()
            .unwrap_or_else(|e| e.into_inner());
        let sources = map.get(&(cx, cz))?;
        Some(i32::from(sources[((z & 15) as usize) * 16 + (x & 15) as usize]))
    }

    /// `Gen::store_sky_light_sources` on the wave's shared map.
    pub(crate) fn store_sky_light_sources(&self, cx: i32, cz: i32, sources: Box<[i16; 256]>) {
        if let Ok(mut map) = self.sky_light_sources[pop_view_shard(cx, cz)].write() {
            map.insert((cx, cz), std::sync::Arc::from(sources));
        }
    }

    pub(crate) fn remove_sky_light_sources(&self, key: (i32, i32)) {
        if let Ok(mut map) = self.sky_light_sources[pop_view_shard(key.0, key.1)].write() {
            map.remove(&key);
        }
    }

    /// The shard guard holding `(cx, cz)`'s emitter keys, so the light flood reads them under
    /// one lock instead of copying the index per query.
    #[inline]
    pub(crate) fn feat_emitters_read(
        &self,
        cx: i32,
        cz: i32,
    ) -> std::sync::RwLockReadGuard<'_, CoordMap<(i32, i32), Vec<u32>>> {
        self.feat_emitters[pop_view_shard(cx, cz)]
            .read()
            .unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn merge_feat_emitters(&self, key: (i32, i32), keys: &[u32]) {
        if keys.is_empty() {
            return;
        }
        if let Ok(mut map) = self.feat_emitters[pop_view_shard(key.0, key.1)].write() {
            let vec = map.entry(key).or_default();
            for &k in keys {
                if !vec.contains(&k) {
                    vec.push(k);
                }
            }
        }
    }
}

/// Land a promotion job's feature-height maxima: the view first (a later job reads the bound
/// the pass wrote, which is what the owner's own heightmap answered before the pass moved off
/// its thread), then the owner's map, which `restore_from_pop_read_view` overwrites for the
/// chunks the view carries — the same split the in-line pass left behind.
pub(crate) fn merge_promo_feat_hm(
    g: &mut Gen,
    view: &PopReadView,
    entries: CoordMap<(i32, i32), Box<[i32; 512]>>,
) {
    for (ck, src) in entries {
        view.merge_feat_hm_chunk(ck, src.clone());
        let dst = g
            .feat_hm
            .entry(ck)
            .or_insert_with(|| Box::new([i32::MIN; 512]));
        for (d, s) in dst.iter_mut().zip(src.iter()) {
            *d = (*d).max(*s);
        }
    }
}

/// The flush's owner-side bookkeeping for the two maps the wave moved into the view: a flush
/// into an unpromoted chunk invalidates its `ChunkSkyLightSources` (`ProtoChunk.setBlockState`
/// does not update them, so the next promotion re-materializes them), and the chunk's emitters
/// join the light flood's candidate index.
pub(crate) fn apply_flush_state(view: &PopReadView, g: &Gen, chunks: &[PopFlushChunk]) {
    for chunk in chunks {
        if !g.chunk_promoted(chunk.key.0, chunk.key.1) {
            view.remove_sky_light_sources(chunk.key);
        }
        view.merge_feat_emitters(chunk.key, &chunk.emitters);
    }
}

// ---------------------------------------------------------------- jobs
//
// One unit of work for a wave worker. A placement's `prio` is the chunk's remaining dependency
// depth, so the heap always takes the pass gating the most work.

pub(crate) enum PoolJob {
    /// A chunk's feature placement on a scratch generator.
    Place { prio: usize, index: usize },
    /// A committed chunk's promotion boundary and cell flush. Both halves read the chunk's
    /// whole write window, so they travel together and declare one box.
    PromoteAndFlush(Box<PromoTask>),
}

impl PoolJob {
    /// The heap key: max `prio`, then the caller's order. A promotion always outranks a
    /// placement: every dependent of its chunk waits on its flush, and its box is the wide one.
    fn key(&self) -> (usize, u8, std::cmp::Reverse<usize>) {
        match self {
            PoolJob::Place { prio, index } => (*prio, 0, std::cmp::Reverse(*index)),
            PoolJob::PromoteAndFlush(task) => (usize::MAX, 1, std::cmp::Reverse(task.index)),
        }
    }

    pub(crate) fn index(&self) -> usize {
        match self {
            PoolJob::Place { index, .. } => *index,
            PoolJob::PromoteAndFlush(task) => task.index,
        }
    }

    /// The chunk box this job may read or write.
    pub(crate) fn bbox(&self, pending: &[(i32, i32)]) -> ChunkBox {
        match self {
            PoolJob::Place { index, .. } => place_bbox(pending[*index]),
            PoolJob::PromoteAndFlush(task) => task.bbox,
        }
    }
}

impl PartialEq for PoolJob {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl Eq for PoolJob {}

impl PartialOrd for PoolJob {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PoolJob {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.key().cmp(&other.key())
    }
}

/// One chunk-promotion job: the owner's selection plus the write map it promotes into.
pub(crate) struct PromoTask {
    pub(crate) index: usize,
    /// The chunk whose placement produced `wr`; its ticks ride that chunk's batch.
    pub(crate) chunk: (i32, i32),
    /// The box this job reads and writes: `3x3(chunk)` plus `3x3(c)` for every promotion item.
    pub(crate) bbox: ChunkBox,
    pub(crate) items: Vec<PromoItem>,
    /// The chunk boxes the owner has already promoted, so the pass' `chunk_promoted` questions
    /// answer from the owner's own table instead of its (empty) scratch generator.
    pub(crate) promoted: Vec<(i32, i32)>,
    pub(crate) wr: FlatChunkWriteMap,
}

/// What a promotion job reports back: the flush's chunk report, the ticks and payloads the pass
/// staged (they belong to the chunk's batch, after its placement ticks), and the feature-height
/// maxima the pass' writes imply.
pub(crate) struct PromoOutcome {
    pub(crate) index: usize,
    pub(crate) chunks: Vec<PopFlushChunk>,
    pub(crate) leaves: Vec<crate::worldgen::GeneratedTick>,
    pub(crate) fluids: Vec<crate::worldgen::GeneratedTick>,
    pub(crate) payloads: Vec<((i32, i32, i32), crate::generation_payload::GenerationPayload)>,
    pub(crate) feat_hm: CoordMap<(i32, i32), Box<[i32; 512]>>,
}

impl PromoOutcome {
    /// The report of a job whose worker unwound: the owner still has to release the chunk.
    pub(crate) fn cancelled(index: usize) -> Self {
        Self {
            index,
            chunks: Vec::new(),
            leaves: Vec::new(),
            fluids: Vec::new(),
            payloads: Vec::new(),
            feat_hm: CoordMap::default(),
        }
    }
}

/// What a wave worker reports back to the owner.
pub(crate) enum PoolMsg {
    /// A placement job's result (`None` when the worker unwound).
    Placed(usize, Option<Box<crate::feature::PopulateWorkerResult>>),
    /// A promotion + flush job's result.
    Flushed(Box<PromoOutcome>),
}

impl PoolMsg {
    pub(crate) fn index(&self) -> usize {
        match self {
            PoolMsg::Placed(i, _) => *i,
            PoolMsg::Flushed(out) => out.index,
        }
    }
}

// ---------------------------------------------------------------- the box gate

/// The dispatch gate: which job boxes are live, and which jobs had to wait for one.
///
/// The invariant it enforces is the one the commits themselves rely on — a promotion's reads of
/// `feat_c`, `feat_hm`, the sky-light snapshot and the emitter index are unlocked per cell, so
/// nothing another job writes may land in its box while it runs. Keeping the boxes disjoint is
/// what lets those reads skip per-cell locking entirely.
#[derive(Default)]
pub(crate) struct PopBoxes {
    active: Vec<(usize, ChunkBox)>,
    deferred: Vec<PoolJob>,
}

impl PopBoxes {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    #[inline]
    fn fits(&self, bbox: ChunkBox) -> bool {
        !self.active.iter().any(|&(_, b)| boxes_meet(bbox, b))
    }

    /// Hand `job` to `out` when its box is clear, or park it until the job in the way reports.
    pub(crate) fn offer(&mut self, job: PoolJob, pending: &[(i32, i32)], out: &mut Vec<PoolJob>) {
        let bbox = job.bbox(pending);
        if self.fits(bbox) {
            self.active.push((job.index(), bbox));
            out.push(job);
        } else {
            self.deferred.push(job);
        }
    }

    /// A job reported back: its box is free, so re-offer everything that was waiting on it.
    pub(crate) fn release(&mut self, index: usize) {
        if let Some(pos) = self.active.iter().position(|&(i, _)| i == index) {
            self.active.swap_remove(pos);
        }
    }

    pub(crate) fn has_deferred(&self) -> bool {
        !self.deferred.is_empty()
    }

    /// Dispatch every parked job whose box has cleared, promotions first (their flushes gate
    /// the rest of the wave) and placements after. Repeats until a pass frees nothing, so a
    /// chain of jobs that unblock each other goes out together instead of one per wake-up.
    pub(crate) fn promote_ready(&mut self, pending: &[(i32, i32)], out: &mut Vec<PoolJob>) {
        loop {
            let mut progressed = false;
            for class in [1u8, 0] {
                let mut i = 0;
                while i < self.deferred.len() {
                    let is_promo = !matches!(self.deferred[i], PoolJob::Place { .. });
                    let bbox = self.deferred[i].bbox(pending);
                    if is_promo == (class == 1) && self.fits(bbox) {
                        let job = self.deferred.remove(i);
                        self.active.push((job.index(), bbox));
                        out.push(job);
                        progressed = true;
                    } else {
                        i += 1;
                    }
                }
            }
            if !progressed || self.deferred.is_empty() {
                return;
            }
        }
    }
}

// ---------------------------------------------------------------- the promotion boundary

/// One promoted chunk's queued marks, in section order then mark order.
pub(crate) struct PromoItem {
    pub(crate) c: (i32, i32),
    pub(crate) marks: Vec<(i32, i32, i32)>,
}

/// The owner half of one commit's promotion boundary: the chunks whose 3x3 has reached `FULL`,
/// their marks (consumed here, so the pass reads them from the job), the box the job will touch
/// and the promoted chunks of that box.
pub(crate) struct PromotionPlan {
    pub(crate) items: Vec<PromoItem>,
    pub(crate) promoted: Vec<(i32, i32)>,
    pub(crate) bbox: ChunkBox,
}

/// Select the chunks one commit promotes, exactly where the serial arm ran them: after the
/// chunk's own writes are filed and its status is `FULL`, over the 3x3 `ChunkMap` asks for.
///
/// The pass itself is not here any more — it runs on the pool (`run_promo_job`) — so this is
/// pointer bookkeeping only: the FULL test, the mark bucket hand-off, and the box the job holds.
pub(crate) fn plan_promotions(g: &mut Gen, (sx, sz): (i32, i32)) -> PromotionPlan {
    let mut items: Vec<PromoItem> = Vec::new();
    let mut bbox = place_bbox((sx, sz));
    for dx in -1..=1 {
        for dz in -1..=1 {
            let (cx, cz) = (sx + dx, sz + dz);
            if !g.promotion_region_contains(cx, cz) {
                continue;
            }
            if !g.promotion_window_ready(cx, cz) {
                continue;
            }
            // Promotion is a chunk-status transition even when this chunk carries no
            // post-processing marks. Record it independently of feature completion so a later
            // FEATURES pass cannot write through vanilla's imposter proto chunk, and run
            // `LevelChunk.postProcessGeneration` (`dvi.H`) at most once per chunk.
            if !g.mark_chunk_promoted(cx, cz) {
                continue;
            }
            // In vanilla 1.21.1 (`ChunkPyramid.GENERATION_PYRAMID`, `dvy.a`), `NOISE` and
            // `SURFACE` always precede `FULL` (`dvi.H`). Non-prefetched callers (e.g.
            // `--export-anvil-window`, `ensure_populated`) reach promotion before lazy section
            // reads run `base_section_rows`, so ensure this chunk's terrain-stage fluid marks
            // are filed before consuming its mark bucket.
            g.ensure_terrain_marks_for_chunk(cx, cz);
            let mut marks = g.take_shape_marks(cx, cz);
            if marks.is_empty() {
                continue;
            }
            // `MARK_TRACE=<cx>,<cz>|all`: the pass' input, one line per marked cell with the
            // writer that filed it. The window files 106 marks in the reference, and the
            // breakdown by source is what says whether a missing mark is a missing *site* or a
            // cell the site is not reached for.
            if crate::trace_env::env_str!("MARK_TRACE")
                .is_some_and(|want| want == "all" || want == format!("{cx},{cz}"))
            {
                eprintln!("MARKPASS {cx} {cz} marks={}", marks.len());
                for &(x, y, z) in &marks {
                    eprintln!(
                        "MARK {x} {y} {z} chunk={cx},{cz} src={}",
                        g.mark_source_of(x, y, z)
                    );
                }
            }
            // `ProtoChunk.markPosForPostprocessing` buckets by section and native walks the
            // buckets in ascending order; `sort_by_key` is stable, so a bucket keeps mark order.
            let min_y = g.min_y;
            marks.sort_by_key(|&(_, y, _)| (y - min_y) >> 4);
            bbox = [
                bbox[0].min(cx - 1),
                bbox[1].max(cx + 1),
                bbox[2].min(cz - 1),
                bbox[3].max(cz + 1),
            ];
            items.push(PromoItem { c: (cx, cz), marks });
        }
    }
    let mut promoted: Vec<(i32, i32)> = Vec::new();
    if !items.is_empty() {
        for cx in bbox[0]..=bbox[1] {
            for cz in bbox[2]..=bbox[3] {
                if g.chunk_promoted(cx, cz) {
                    promoted.push((cx, cz));
                }
            }
        }
    }
    PromotionPlan {
        items,
        promoted,
        bbox,
    }
}

/// Run one promotion job on a pool worker: the same boundary the serial arm runs, against the
/// shared view instead of the owner's generator, then the chunk's cell flush.
pub(crate) fn run_promo_job(
    scratch: &mut Gen,
    view: &PopReadView,
    task: PromoTask,
    flush: (i32, i32, i32),
) -> PromoOutcome {
    let PromoTask {
        index,
        chunk,
        items,
        promoted,
        wr,
        ..
    } = task;
    // The pass writes into a `LevelChunk`, not a `WorldGenRegion`: no write window, no marks.
    scratch.pop_active = None;
    // The pass' ticks belong to this chunk's batch, and a restored source must not enqueue them
    // twice — the flag the owner used to set before its in-line pass.
    scratch.suppress_generated_ticks = view.restores_ticks_for(chunk);
    let mut ctx = FC::new_commit(scratch, view, wr, Vec::new(), Vec::new(), Vec::new(), Vec::new());
    ctx.set_commit_promoted(&promoted);
    let mut mark_states: Vec<u32> = Vec::new();
    if let Some(reg) = breg() {
        for item in items {
            ctx.set_pref_anchor(item.c.0, item.c.1);
            // The chunk is FULL here, i.e. `INITIALIZE_LIGHT`/`LIGHT` have run in vanilla:
            // sample the light the shape rules read before the pass rewrites anything.
            ctx.begin_promotion_pass(item.c.0, item.c.1, &item.marks, &mut mark_states);
            crate::structure_template::postprocess_shape_marks_with_states(
                &mut ctx,
                reg,
                &item.marks,
                &mark_states,
            );
            // The consumed bucket goes back to the pool so the next chunk that files marks
            // reuses the allocation.
            ctx.g.recycle_mark_bucket(item.marks);
        }
    }
    ctx.end_promotion_pass();
    let (leaves, fluids) = ctx.g.take_generated_ticks();
    let payloads = std::mem::take(&mut ctx.payloads);
    let feat_hm = ctx.g.feat_hm_for_worker();
    let mut wr = std::mem::take(&mut ctx.wr);
    ctx.g.suppress_generated_ticks = false;
    let chunks = view.feat_write_flat_map_owned(&mut wr, flush.0, flush.1, flush.2);
    drop(wr);
    PromoOutcome {
        index,
        chunks,
        leaves,
        fluids,
        payloads,
        feat_hm,
    }
}

/// The serial arm's promotion boundary, and the fallback for a single-worker wave: the same
/// selection as a job, run in-line on the caller's generator.
pub(crate) fn promote_full_chunks(ctx: &mut FC<'_>, sx: i32, sz: i32) {
    let mut mark_states = Vec::new();
    promote_full_chunks_with_buf(ctx, sx, sz, &mut mark_states);
}

pub(crate) fn promote_full_chunks_with_buf(
    ctx: &mut FC<'_>,
    sx: i32,
    sz: i32,
    mark_states: &mut Vec<u32>,
) {
    let trace_marks = crate::trace_env::env_str!("MARK_TRACE").is_some();
    for (x, y, z) in std::mem::take(&mut ctx.shape_marks) {
        if trace_marks {
            ctx.g.note_mark_source(x, y, z, MarkSrc::Write);
        }
        ctx.g.store_shape_mark(x, y, z);
    }
    ctx.g.pop_active = None;
    let plan = plan_promotions(&mut *ctx.g, (sx, sz));
    let Some(reg) = breg() else { return };
    for item in plan.items {
        ctx.set_pref_anchor(item.c.0, item.c.1);
        ctx.begin_promotion_pass(item.c.0, item.c.1, &item.marks, mark_states);
        crate::structure_template::postprocess_shape_marks_with_states(
            ctx,
            reg,
            &item.marks,
            mark_states.as_slice(),
        );
        ctx.g.recycle_mark_bucket(item.marks);
    }
    ctx.end_promotion_pass();
}

// ---------------------------------------------------------------- the pool

/// The pool's job heap plus the count of workers parked on the queue's condvar.
///
/// The parked count is what turns a wake-up into a work item. A worker increments it under
/// the queue mutex immediately before `Condvar::wait` (which releases the same mutex
/// atomically), so the owner can read an exact number of sleepers and wake exactly that many
/// — one notification per queued job, not one broadcast per job that wakes the whole pool to
/// find one item. A worker that is not parked never needs waking: it re-locks the queue at
/// the top of its loop after finishing a job, so anything left in the heap is picked up there.
pub(crate) struct PopQueueState {
    pub(crate) heap: BinaryHeap<PoolJob>,
    pub(crate) parked: usize,
    pub(crate) closed: bool,
}

pub(crate) type PopQueue = std::sync::Mutex<PopQueueState>;
pub(crate) type PopQueueCv = std::sync::Condvar;

/// Hand the owner's newly runnable chunks and just-committed promotion jobs to the pool, and
/// release everything the box gate was holding back.
pub(crate) fn dispatch_jobs(
    queue: &PopQueue,
    queue_cv: &PopQueueCv,
    ready: &mut Vec<usize>,
    jobs: &mut Vec<PoolJob>,
    boxes: &mut PopBoxes,
    pending: &[(i32, i32)],
    tail_depth: &[usize],
) {
    if ready.is_empty() && jobs.is_empty() && !boxes.has_deferred() {
        return;
    }
    let mut out: Vec<PoolJob> = Vec::new();
    // Promotions first: their flushes are what release the rest of the wave, so a placement
    // that would meet a promotion's box waits in `deferred` instead of taking it.
    for job in jobs.drain(..) {
        boxes.offer(job, pending, &mut out);
    }
    for i in ready.drain(..) {
        boxes.offer(
            PoolJob::Place {
                prio: tail_depth[i],
                index: i,
            },
            pending,
            &mut out,
        );
    }
    boxes.promote_ready(pending, &mut out);
    if out.is_empty() {
        return;
    }
    let wake = {
        let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
        let pushed = out.len();
        for job in out.drain(..) {
            q.heap.push(job);
        }
        pushed.min(q.parked)
    };
    // Notified after the lock is released, so a woken worker never immediately contends with
    // the owner for the mutex it just held. Extra jobs beyond the parked count stay in the
    // heap for the next worker to finish its current job.
    for _ in 0..wake {
        queue_cv.notify_one();
    }
}

/// Release a fully committed and flushed chunk's dependents.
pub(crate) fn release_dependents(
    ci: usize,
    dependents: &[Vec<usize>],
    dep_left: &mut [usize],
    ready: &mut Vec<usize>,
) {
    for &d in &dependents[ci] {
        dep_left[d] -= 1;
        if dep_left[d] == 0 {
            ready.push(d);
        }
    }
}
