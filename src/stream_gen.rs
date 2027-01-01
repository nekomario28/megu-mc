//! Bounded asynchronous generation for streamed chunks.
//!
//! Why this exists: the delivery loop (`stream_chunks`) ran each chunk's full
//! generation — base terrain, the populate pass, the per-section fill — on the
//! connection thread under the shared generator lock, and any tick-side read of
//! a not-yet-generated chunk populated its demand box *on the tick*. Joins
//! measured ~6 TPS with a single tick at ~1.9 s. Vanilla splits the same work:
//! `fillFromNoise` on a background executor, FEATURES serial on the task's
//! thread. This queue mirrors that split and keeps the server's invariants:
//!
//! - **Near-first prioritized commits.** A request gets a ticket with a
//!   squared-distance priority key; workers pop the nearest pending chunk first
//!   and re-requesting a live key with a closer priority promotes it. Workers
//!   run the pure half (columns + base section rows, a function of immutable
//!   `GenData` and seed) off-lock; the single committer thread runs the
//!   generator-lock half — install, `ensure_populated`, section arrays — in
//!   `(priority, sequence)` order, committing ready near chunks without waiting
//!   behind an unprepared far one, and in small batches so ticks never stall on
//!   a long generator-lock hold. All commits stay serialized on one thread and
//!   order deterministically.
//! - **Dedup under racing requests.** Tickets are keyed by `(dim, cx, cz)`:
//!   overlapping view windows (two players, a window move) share the ticket, so
//!   a chunk is generated once no matter who asked.
//! - **Bounded.** The ticket map is capped; requests beyond the cap are declined
//!   and the caller runs the original inline path, so a flood degrades to the
//!   old behaviour instead of growing memory.
//! - **Failure-safe.** A prepare or commit that fails (or panics — generation
//!   threads run under `catch_unwind` like the scoped prefetch workers) resolves
//!   its ticket as failed; the waiter then generates inline, the same path it
//!   always had.
//! - **Published results.** The committer publishes each packed section and its
//!   surface-band rows, the same stores the send loop fills today — so the
//!   encode's `take_published`, the sky-floor scan's `cell_source`, and
//!   `block_at_cached`/`stored_state` readers answer without the generator lock.

use megu_core::MutexExt;
use crate::world_overlay::DimChunkKey;
use crate::worldgen::{self, DimId, Gen, PrefetchedTerrain};
use megu_core::coords::CoordMap;
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

/// Production-path chunk profiling (`MEGU_STREAM_PROFILE=1`).
///
/// The `wgdump` harness runs `prefetch -> populate -> take -> materialize` per group on
/// the calling thread, so it carries barriers production does not have. Production runs
/// the pure half on workers and then `install -> ensure_populated -> take` on the single
/// committer thread. Measuring the harness and optimising for it steers work at the wrong
/// target, so the committer reports its own split here.
static SP_ON: OnceLock<bool> = OnceLock::new();
/// nanos for `install_prefetched`, `ensure_populated`, `take_columns_sections_batch`.
static SP_NS: [AtomicU64; 3] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];
static SP_CHUNKS: AtomicU64 = AtomicU64::new(0);
static SP_BATCHES: AtomicU64 = AtomicU64::new(0);

fn sp_on() -> bool {
    *SP_ON.get_or_init(|| std::env::var_os("MEGU_STREAM_PROFILE").is_some())
}

fn sp_add(phase: usize, ns: u128) {
    if sp_on() {
        SP_NS[phase].fetch_add(ns as u64, Ordering::Relaxed);
    }
}

/// Report the committer split as chunks accumulate. No-op unless `MEGU_STREAM_PROFILE=1`.
/// Every batch up to 64 chunks (so a short join still yields numbers), then every 64.
fn sp_report(chunks: usize) {
    if !sp_on() {
        return;
    }
    let total = SP_CHUNKS.fetch_add(chunks as u64, Ordering::Relaxed) + chunks as u64;
    let batches = SP_BATCHES.fetch_add(1, Ordering::Relaxed) + 1;
    if total > 64 && total % 64 != 0 {
        return;
    }
    let ms = |i: usize| SP_NS[i].load(Ordering::Relaxed) as f64 / 1e6;
    let sum = ms(0) + ms(1) + ms(2);
    eprintln!(
        "[stream-prof] chunks={total} batches={batches} committer={sum:.1}ms \
         install={:.1} populate={:.1} take={:.1} | {:.3}ms/chunk {:.0}chk/s",
        ms(0),
        ms(1),
        ms(2),
        sum / total as f64,
        total as f64 * 1e3 / sum.max(1e-9),
    );
}

/// A chunk column in a dimension: the ticket key.
pub(crate) type GenKey = DimChunkKey;

/// What one queued request becomes on the generating side. `prepare` runs on a
/// worker and must not hold the generator lock; `commit` runs on the committer
/// in deterministic `(priority, sequence)` order and is the only stage that
/// may touch the shared generator.
trait StreamJob: Send + Sync + 'static {
    type Prepared: Send + 'static;
    fn prepare(&self, key: GenKey) -> Result<Self::Prepared, ()>;
    /// Run the ordered half. `Resolve(ok)` lets the committer settle the
    /// ticket itself; `Deferred` hands settlement to work the job queued
    /// elsewhere (it was given the `Ticket` to resolve when that work lands).
    fn commit(&self, key: GenKey, prepared: Self::Prepared, ticket: Ticket) -> CommitDisposition;

    /// Run a contiguous batch of same-dimension, same-generation commits.
    /// Default delegates to `commit` in order; `WorldGenJob` overrides this to
    /// install all prefetched chunks and run `ensure_populated_batch` so the
    /// parallel pre-carve and dependency-DAG feature waves fire across cores.
    fn commit_batch(
        &self,
        items: Vec<(GenKey, Self::Prepared, Ticket)>,
    ) -> Vec<(Ticket, CommitDisposition)> {
        items
            .into_iter()
            .map(|(key, prepared, ticket)| {
                let disp = self.commit(key, prepared, ticket.clone());
                (ticket, disp)
            })
            .collect()
    }
}

/// How a commit leaves its ticket.
enum CommitDisposition {
    /// The committer writes the outcome and wakes waiters.
    Resolve(bool),
    /// The job parked the ticket on asynchronous work it owns; the committer
    /// just drops its reference and the job resolves the ticket itself.
    Deferred,
}

struct TicketInner {
    seq: u64,
    generation: u64,
    key: GenKey,
    /// Lower is nearer: squared chunk distance to the requesting player.
    priority: AtomicU64,
    outcome: Mutex<Option<bool>>,
    ready: Condvar,
    waiters: AtomicUsize,
}

impl TicketInner {
    fn resolve(&self, ok: bool) {
        *self.outcome.lock_unpoison() = Some(ok);
        self.ready.notify_all();
    }
}

/// One streamed chunk's generation, shared by every requester that asked for
/// the same `(dim, cx, cz)` before it finished.
pub(crate) struct Ticket(Arc<TicketInner>);

impl Ticket {
    fn from_inner(inner: Arc<TicketInner>) -> Self {
        inner.waiters.fetch_add(1, Ordering::Relaxed);
        Ticket(inner)
    }

    /// Write the outcome and wake every waiter. The committer calls this for
    /// commits that settle in-line; a job that deferred its commit calls it
    /// from whatever worker finishes the deferred half.
    fn resolve(&self, ok: bool) {
        self.0.resolve(ok);
    }

    /// Block until the queued generation resolves. `true` when the committer
    /// generated it; `false` on any failure — the caller then runs the same
    /// inline path it would have without a ticket.
    pub(crate) fn wait(&self) -> bool {
        let mut outcome = self.0.outcome.lock_unpoison();
        loop {
            if let Some(ok) = *outcome {
                return ok;
            }
            outcome = self.0.ready.wait(outcome).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// One bounded slice of [`Ticket::wait`]: `Some(ok)` once the ticket
    /// resolves, `None` when `dur` elapsed with it still pending. The
    /// connection thread uses this to re-check its socket between slices — a
    /// peer that closed mid-batch must not stay parked behind a slow
    /// generation lane (vanilla `channelInactive` removes the session
    /// immediately).
    pub(crate) fn wait_timeout(&self, dur: std::time::Duration) -> Option<bool> {
        let mut outcome = self.0.outcome.lock_unpoison();
        loop {
            if let Some(ok) = *outcome {
                return Some(ok);
            }
            let (guard, timeout) = self
                .0
                .ready
                .wait_timeout(outcome, dur)
                .unwrap_or_else(|e| e.into_inner());
            outcome = guard;
            if timeout.timed_out() {
                return None;
            }
        }
    }

    /// The resolved outcome without blocking.
    pub(crate) fn peek(&self) -> Option<bool> {
        *self.0.outcome.lock_unpoison()
    }
}

impl Clone for Ticket {
    fn clone(&self) -> Self {
        Ticket::from_inner(self.0.clone())
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        self.0.waiters.fetch_sub(1, Ordering::Release);
    }
}

/// Live queue state, all under one mutex. The two condvars split the waiters:
/// workers sleep on `work_cv` for `pending`, the committer sleeps on
/// `commit_cv` for the nearest ready entry of `prepared`.
struct QueueState<P> {
    /// Ticket per `(dim, cx, cz)`, keyed through [`CoordMap`]: the request path
    /// probes this table once per streamed chunk under the queue lock, so the
    /// coordinate keys hash with the zero-seed rotate-multiply mixer instead of
    /// SipHash — and the same key hashes the same on every run and every
    /// replica, keeping commit tie-breaking deterministic across replicas.
    tickets: CoordMap<GenKey, Arc<TicketInner>>,
    /// Insertion order for eviction of *resolved* tickets under cap pressure;
    /// unresolved tickets are never evicted (their waiters must not hang).
    ticket_order: VecDeque<(u64, GenKey)>,
    /// Pending work keyed by `(priority, seq)`: workers always pop the nearest
    /// chunk first, and a closer re-request moves a live ticket's key.
    pending: BTreeMap<(u64, u64), Arc<TicketInner>>,
    /// Ready prepared results keyed by sequence; the committer selects the
    /// nearest `(priority, seq)` entry without blocking behind earlier seqs.
    prepared: BTreeMap<u64, (Arc<TicketInner>, Result<P, ()>)>,
    next_seq: u64,
    /// `current_gen_seq()` at request time: a worldgen re-init makes every
    /// outstanding ticket stale — prepared results built from the old generator
    /// snapshot must never land in the new one.
    generation: u64,
    /// Set by [`Queue::shutdown`] while holding this mutex — the same lock both
    /// stage loops park on. Keeping the flag here instead of in a sibling
    /// `AtomicBool` removes the class entirely: a loop checks `stopped` under
    /// the lock before parking and re-checks it after waking, so either it sees
    /// the stop or its park happens-before the `notify_all` that follows the
    /// store. There is no window in which a wakeup can be lost.
    stopped: bool,
}

impl<P> QueueState<P> {
    fn clear(&mut self, generation: u64) {
        // Resolve every outstanding ticket as failed *before* dropping it: a
        // waiter parked on a ticket the reset erased would otherwise hang
        // forever — the failed outcome is what makes it take the inline path.
        for t in self.tickets.values() {
            *t.outcome.lock_unpoison() = Some(false);
            t.ready.notify_all();
        }
        for (_, (t, _)) in std::mem::take(&mut self.prepared) {
            t.resolve(false);
        }
        self.tickets.clear();
        self.ticket_order.clear();
        self.pending.clear();
        self.generation = generation;
        // `next_seq` stays monotone across the reset so newer work wins ties
        // against stale tickets that might still be draining.
    }
}

/// Everything a lane shares with the queue owner. Lanes hold an `Arc<Self>`,
/// never an `Arc<Queue>`: a queue whose owner is dropped must still be able to
/// stop and join its own lanes, which is impossible when the lanes' handles are
/// what keeps the owner alive.
struct QueueShared<J: StreamJob> {
    job: J,
    inner: Mutex<QueueState<J::Prepared>>,
    work_cv: Condvar,
    commit_cv: Condvar,
    /// Lanes currently inside their loop, incremented on entry and decremented
    /// when the loop returns (panic included). It is the exit proof a
    /// `Drop`-join completed: joining a loop that never observed `stopped`
    /// would park forever, and one that exited early would show up here.
    live: AtomicUsize,
}

/// Keeps a lane's `live` count exact on every exit path, including a panic
/// unwinding out of a job hook.
struct LiveGuard<'a>(&'a AtomicUsize);

impl Drop for LiveGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// The bounded queue itself. Construct once globally; tests build their own
/// with a stub job so the mechanics are checked without a real generator.
struct Queue<J: StreamJob> {
    shared: Arc<QueueShared<J>>,
    spawned: OnceLock<bool>,
    workers: usize,
    cap: usize,
    handles: Mutex<Vec<std::thread::JoinHandle<()>>>,
}

impl<J: StreamJob> Queue<J> {
    fn new(job: J, workers: usize, cap: usize) -> Self {
        Queue {
            shared: Arc::new(QueueShared {
                job,
                inner: Mutex::new(QueueState {
                    tickets: CoordMap::default(),
                    ticket_order: VecDeque::new(),
                    pending: BTreeMap::new(),
                    prepared: BTreeMap::new(),
                    next_seq: 0,
                    generation: 0,
                    stopped: false,
                }),
                work_cv: Condvar::new(),
                commit_cv: Condvar::new(),
                live: AtomicUsize::new(0),
            }),
            spawned: OnceLock::new(),
            workers,
            cap,
            handles: Mutex::new(Vec::new()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, QueueState<J::Prepared>> {
        self.shared.inner.lock_unpoison()
    }

    /// Enqueue `(dim, cx, cz)` for generation, or return the live ticket a
    /// racing requester already holds. `None` when the queue is full of
    /// unresolved work — the caller falls back to generating inline.
    fn request_priority(&self, key: GenKey, generation: u64, priority: u64) -> Option<Ticket> {
        // Spawn before enqueuing: a lane that could not start would strand every
        // parked waiter, so a spawn failure declines the request instead.
        if !self.ensure_spawned() {
            return None;
        }
        let mut st = self.lock();
        if st.stopped {
            // A stopping queue can never resolve a new ticket, so decline and
            // let the caller generate inline.
            return None;
        }
        if st.generation != generation {
            st.clear(generation);
        }
        if let Some(t) = st.tickets.get(&key).cloned() {
            if priority < t.priority.load(Ordering::Acquire) {
                let old = t.priority.swap(priority, Ordering::AcqRel);
                if st.pending.remove(&(old, t.seq)).is_some() {
                    st.pending.insert((priority, t.seq), t.clone());
                }
            }
            return Some(Ticket::from_inner(t));
        }
        if st.tickets.len() >= self.cap {
            // Resolved tickets are dead weight a re-request would regenerate
            // anyway (the worker's `ensure_populated` is a no-op on `pop_done`),
            // so cap pressure evicts them oldest-first. Unresolved tickets stay
            // in `ticket_order`: evicting one would strand a parked waiter.
            let mut kept = VecDeque::with_capacity(st.ticket_order.len());
            while let Some((seq, k)) = st.ticket_order.pop_front() {
                let resolved = st
                    .tickets
                    .get(&k)
                    .filter(|t| t.seq == seq)
                    .is_some_and(|t| {
                        t.outcome
                            .lock_unpoison()
                            .is_some()
                    });
                if resolved && st.tickets.len() >= self.cap {
                    st.tickets.remove(&k);
                } else {
                    kept.push_back((seq, k));
                }
            }
            st.ticket_order = kept;
            if st.tickets.len() >= self.cap {
                STREAMGEN_FULL.fetch_add(1, Ordering::Relaxed);
                return None;
            }
        }
        let seq = st.next_seq;
        st.next_seq += 1;
        let inner = Arc::new(TicketInner {
            seq,
            generation,
            key,
            priority: AtomicU64::new(priority),
            outcome: Mutex::new(None),
            ready: Condvar::new(),
            waiters: AtomicUsize::new(1),
        });
        st.tickets.insert(key, inner.clone());
        st.ticket_order.push_back((seq, key));
        st.pending.insert((priority, seq), inner.clone());
        drop(st);
        self.shared.work_cv.notify_one();
        STREAMGEN_REQUESTED.fetch_add(1, Ordering::Relaxed);
        Some(Ticket(inner))
    }

    /// Start the lanes once. Returns whether the committer is running: without
    /// it no ticket can ever resolve, so a refusal declines the request rather
    /// than parking the caller forever.
    fn ensure_spawned(&self) -> bool {
        *self.spawned.get_or_init(|| {
            let mut handles = self.handles.lock_unpoison();
            let mut ok = true;
            for i in 0..self.workers {
                let shared = Arc::clone(&self.shared);
                match std::thread::Builder::new()
                    .name(format!("streamgen-w{i}"))
                    .spawn(move || shared.worker_loop())
                {
                    Ok(h) => handles.push(h),
                    Err(_) => {
                        ok = false;
                        break;
                    }
                }
            }
            if ok {
                let shared = Arc::clone(&self.shared);
                match std::thread::Builder::new()
                    .name("streamgen-commit".to_string())
                    .spawn(move || shared.commit_loop())
                {
                    Ok(h) => handles.push(h),
                    Err(_) => ok = false,
                }
            }
            ok
        })
    }

    /// Stop both lanes and join them: a locally owned queue (tests, or any
    /// future per-owner queue) must not leave threads parked on its condvars,
    /// and the global queue's process lifetime is then an explicit choice
    /// rather than a missing path.
    ///
    /// Contract, in order: every ticket still `pending` is resolved failed (its
    /// waiter takes the inline path instead of parking on work no lane will
    /// claim); the stop flag is set under the lock both lanes park on and both
    /// condvars are broadcast, so a parked lane cannot miss it; the lanes are
    /// joined (an in-flight `prepare`/`commit` finishes first); and only then
    /// is anything they left in `prepared` resolved failed too — nothing can
    /// insert after the join, so that drain is complete rather than racy. The
    /// ordered lane is *abandoned*, not drained: a shutdown must not start new
    /// commits, whose only reason to run in order is the determinism contract
    /// of a live tick.
    ///
    /// Ownership contract: the queue's owner is the only caller, and it does not
    /// run `shutdown` concurrently with `request` (a `Drop` implies exclusive
    /// access). The stop/notify pair is fully synchronized regardless; only the
    /// `handles` drain assumes single-owner discipline.
    fn shutdown(&self) {
        {
            let mut st = self.lock();
            st.stopped = true;
            for (_, t) in std::mem::take(&mut st.pending) {
                t.resolve(false);
            }
        }
        self.shared.work_cv.notify_all();
        self.shared.commit_cv.notify_all();
        self.join_lanes();
        let mut st = self.lock();
        for (_, (ticket, _)) in std::mem::take(&mut st.prepared) {
            *ticket.outcome.lock_unpoison() = Some(false);
            ticket.ready.notify_all();
        }
    }

    fn join_lanes(&self) {
        let me = std::thread::current().id();
        let mut skipped_self = false;
        let mut handles = self.handles.lock_unpoison();
        for h in handles.drain(..) {
            // A job that drops the last owner runs inside a lane: it cannot
            // join itself, and that lane has already observed `stopped`.
            if h.thread().id() == me {
                skipped_self = true;
                continue;
            }
            let _ = h.join();
        }
        debug_assert!(
            skipped_self || self.shared.live.load(Ordering::Relaxed) == 0,
            "a lane outlived its join: the stop flag or notify_all did not reach it"
        );
    }
}

#[cfg(test)]
mod stream_gen_test_support {
    use super::*;

    impl<J: StreamJob> Queue<J> {
        /// The queue's shared half, for tests that assert the lanes really exited.
        pub(super) fn shared_handle(&self) -> Arc<QueueShared<J>> {
            Arc::clone(&self.shared)
        }
    }

    impl SectionPool {
        /// The pool's shared half, for tests that assert the workers really exited.
        pub(super) fn shared_handle(&self) -> Arc<SectionShared> {
            Arc::clone(&self.shared)
        }

        pub(super) fn submit(&self, dim: DimId, cx: i32, cz: i32, ticket: Ticket) -> bool {
            self.submit_with_sections(dim, cx, cz, ticket, None)
        }
    }
}

impl<J: StreamJob> Drop for Queue<J> {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl<J: StreamJob> QueueShared<J> {
    fn lock(&self) -> std::sync::MutexGuard<'_, QueueState<J::Prepared>> {
        self.inner.lock_unpoison()
    }

    /// Worker loop: claim the next pending ticket, build its pure half, hand it
    /// to the committer. Workers never touch the generator lock — `prepare` is
    /// scratch-generator work, which is also why the panic guard leaves nothing
    /// shared half-written (mirrors `prefetch_terrain`'s contract).
    fn worker_loop(self: &Arc<Self>) {
        // Same attribution the scoped prefetch workers get: off-owner terrain
        // work is billed to the worker bucket, not the owner's.
        let _m3w = worldgen::M3WorkerScope::enter();
        self.live.fetch_add(1, Ordering::Relaxed);
        let _live = LiveGuard(&self.live);
        loop {
            let ticket = {
                let mut st = self.lock();
                loop {
                    if let Some((_, t)) = st.pending.pop_first() {
                        // Every requester dropped its ticket (e.g. a fast-flying
                        // player already left this column's window). Skip
                        // `prepare`; remove from `st.tickets` while holding `st`
                        // so a racing requester cannot attach to it.
                        if t.waiters.load(Ordering::Acquire) == 0 {
                            if st.tickets.get(&t.key).is_some_and(|e| e.seq == t.seq) {
                                st.tickets.remove(&t.key);
                            }
                            t.resolve(false);
                            STREAMGEN_CANCELLED.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                        break t;
                    }
                    // Checked under the lock `shutdown` sets it under, and
                    // re-checked by every wakeup: no missed wakeup exists.
                    if st.stopped {
                        return;
                    }
                    st = self.work_cv.wait(st).unwrap_or_else(|e| e.into_inner());
                }
            };
            // `m3_flush` rides inside the guard too: the committer waits for
            // *this* seq below, so anything that can panic between the pop and
            // the `prepared` insert must degrade to a failed result rather than
            // a lost sequence number.
            let prepared = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let r = self.job.prepare(ticket.key);
                worldgen::m3_flush();
                r
            }));
            let prepared = prepared.unwrap_or(Err(()));
            {
                let mut st = self.lock();
                st.prepared.insert(ticket.seq, (ticket, prepared));
            }
            self.commit_cv.notify_one();
        }
    }

    /// Committer loop: the only thread that runs `commit`, always picking the
    /// nearest ready ticket by `(priority, seq)` so an unprepared far chunk
    /// never head-of-line-blocks a ready near one. Each batch is deliberately
    /// small (three chunks) so the global generator lock is released between
    /// acquisitions instead of stalling ticks for tens of milliseconds. Failed
    /// or stale tickets resolve false so waiters fall back instead of hanging.
    fn commit_loop(self: &Arc<Self>) {
        const COMMIT_BATCH_MAX: usize = 3;
        self.live.fetch_add(1, Ordering::Relaxed);
        let _live = LiveGuard(&self.live);
        loop {
            let (first_ticket, first_prepared, extras) = {
                let mut st = self.lock();
                loop {
                    if st.stopped {
                        return;
                    }
                    let Some(best_seq) = st
                        .prepared
                        .iter()
                        .min_by_key(|(seq, (t, _))| {
                            (t.priority.load(Ordering::Acquire), **seq)
                        })
                        .map(|(seq, _)| *seq)
                    else {
                        st = self.commit_cv.wait(st).unwrap_or_else(|e| e.into_inner());
                        continue;
                    };
                    let Some((ticket, prepared)) = st.prepared.remove(&best_seq) else {
                        continue;
                    };
                    if ticket.waiters.load(Ordering::Acquire) == 0 {
                        if st.tickets.get(&ticket.key).is_some_and(|e| e.seq == ticket.seq) {
                            st.tickets.remove(&ticket.key);
                        }
                        ticket.resolve(false);
                        STREAMGEN_CANCELLED.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    let current = st.generation;
                    if ticket.generation != current {
                        ticket.resolve(false);
                        STREAMGEN_FAILED.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    let Ok(p) = prepared else {
                        ticket.resolve(false);
                        STREAMGEN_FAILED.fetch_add(1, Ordering::Relaxed);
                        continue;
                    };
                    let dim = ticket.key.0;
                    let mut candidates: Vec<(u64, u64)> = st
                        .prepared
                        .iter()
                        .filter_map(|(&seq, (t, res))| {
                            (res.is_ok()
                                && t.key.0 == dim
                                && t.generation == current
                                && t.waiters.load(Ordering::Acquire) > 0)
                                .then_some((t.priority.load(Ordering::Acquire), seq))
                        })
                        .collect();
                    candidates.sort_unstable();
                    let mut extras = Vec::new();
                    for (_, seq) in candidates
                        .into_iter()
                        .take(COMMIT_BATCH_MAX.saturating_sub(1))
                    {
                        if let Some(entry) = st.prepared.remove(&seq) {
                            extras.push(entry);
                        }
                    }
                    break (ticket, p, extras);
                }
            };
            if extras.is_empty() {
                let ticket = first_ticket;
                let disposition = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    self.job.commit(
                        ticket.key,
                        first_prepared,
                        Ticket::from_inner(ticket.clone()),
                    )
                }))
                .unwrap_or(CommitDisposition::Resolve(false));
                if let CommitDisposition::Resolve(ok) = disposition {
                    ticket.resolve(ok);
                    if ok {
                        STREAMGEN_COMMITTED.fetch_add(1, Ordering::Relaxed);
                        prof_note();
                    } else {
                        STREAMGEN_FAILED.fetch_add(1, Ordering::Relaxed);
                    }
                }
            } else {
                let batch_len = 1 + extras.len();
                let mut tickets_fallback = Vec::with_capacity(batch_len);
                let mut items = Vec::with_capacity(batch_len);
                tickets_fallback.push(first_ticket.clone());
                items.push((
                    first_ticket.key,
                    first_prepared,
                    Ticket::from_inner(first_ticket),
                ));
                for (t, p) in extras {
                    tickets_fallback.push(t.clone());
                    if let Ok(p) = p {
                        items.push((t.key, p, Ticket::from_inner(t)));
                    }
                }
                let outcomes = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    self.job.commit_batch(items)
                }));
                match outcomes {
                    Ok(results) => {
                        for (ticket, disposition) in results {
                            if let CommitDisposition::Resolve(ok) = disposition {
                                ticket.resolve(ok);
                                if ok {
                                    STREAMGEN_COMMITTED.fetch_add(1, Ordering::Relaxed);
                                    prof_note();
                                } else {
                                    STREAMGEN_FAILED.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                        }
                    }
                    Err(_) => {
                        for ticket in tickets_fallback {
                            ticket.resolve(false);
                            STREAMGEN_FAILED.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            }
            // Let tick/connection threads waiting on the generator lock run
            // before this committer claims the next small batch.
            std::thread::yield_now();
        }
    }
}

// ---------- the worldgen job ----------

/// The streamed-chunk job: terrain on the worker, ordered populate + section
/// publication on the committer.
struct WorldGenJob;

type PreparedChunk = Option<PrefetchedTerrain>;

impl StreamJob for WorldGenJob {
    type Prepared = PreparedChunk;

    /// The pure half, identical inputs to `prefetch_terrain_group_dim`'s worker
    /// arm but for one chunk and without a nested `bg_scope!` fanout: the queue
    /// itself is the parallelism, so each prepare is a single scratch generator.
    fn prepare(&self, key: GenKey) -> Result<PreparedChunk, ()> {
        if crate::shutdown_requested() {
            return Err(());
        }
        let (dim, cx, cz) = key;
        let generation = crate::current_gen_seq();
        let (lo, hi) = (dim.min_y(), dim.min_y() + dim.height() - 16);
        // Reuse one scratch `Gen` per worker thread per `(dim, generation)` so
        // structure starts, beardifier chunks, and column/biome memos stay warm
        // across consecutive chunks instead of rebuilding from scratch every chunk.
        thread_local! {
            static WORKER_SCRATCH: std::cell::RefCell<Option<(DimId, u64, Gen)>> =
                const { std::cell::RefCell::new(None) };
        }
        WORKER_SCRATCH.with(|cell| {
            let mut slot = cell.borrow_mut();
            let needs_init = !matches!(slot.as_ref(), Some((d, g_seq, _)) if *d == dim && *g_seq == generation);
            if needs_init {
                let data = worldgen::data_snapshot_dim(dim).ok_or(())?;
                let mut g = Gen::fresh_scratch(data);
                if let Some(resolver) = worldgen::global_beard_resolver() {
                    g.set_beard_resolver(resolver);
                }
                *slot = Some((dim, generation, g));
            }
            let (_, _, g) = slot.as_mut().ok_or(())?;
            let cols = g.cols(cx, cz);
            Ok(g
                .build_terrain_rows(cx, cz, lo, hi, cols)
                .map(|(cols, rows)| PrefetchedTerrain {
                    key: (cx, cz),
                    cols,
                    rows,
                }))
        })
    }

    /// The lock half, split at the point where order stops mattering.
    ///
    /// **Ordered (this thread, `(priority, sequence)` order):** install the
    /// worker's rows and columns, then `ensure_populated` — the FEATURES pass.
    /// `pop_done`, `feat_c`, `shape_marks`, staged payloads and generated ticks
    /// append serially here, nearest chunks first; a chunk's feature result
    /// depends on which neighbours were decorated first, so this half must
    /// never run concurrently.
    ///
    /// **Unordered (section workers):** once the chunk's own populate pass
    /// returned it is promoted — later FEATURES writes into it are refused —
    /// so its section rows are a settled function of the generator. Building,
    /// packing and publishing them touches per-chunk stores only and can run
    /// on any worker in any order; the ticket resolves when they land, which
    /// keeps the "published before the frame build asks" guarantee the
    /// synchronous commit gave.
    fn commit(&self, key: GenKey, prepared: PreparedChunk, ticket: Ticket) -> CommitDisposition {
        if crate::shutdown_requested() {
            return CommitDisposition::Resolve(false);
        }
        let (dim, cx, cz) = key;
        let min_y = dim.min_y();
        let top = min_y + dim.height();
        let sections = worldgen::with_gen_dim(dim, |g| {
            if let Some(chunk) = prepared {
                g.install_prefetched(vec![Some(chunk)]);
            }
            g.ensure_populated_batch(&[(cx, cz)], crate::feature::populate, worldgen::PopulateMode::Parallel);
            let rows = g.terrain_column_sections_at(cx, cz, min_y, top, crate::feature::populate);
            let (cols, feature_heights) = g.snapshot_chunk_height_meta(cx, cz);
            worldgen::ColumnSectionBatch::ready(rows, cols, feature_heights)
        });
        if section_pool().submit_with_sections(dim, cx, cz, ticket, sections) {
            CommitDisposition::Deferred
        } else {
            // No section lane (spawn failure or a full queue): settle failed
            // so the waiter takes the inline path, which publishes the same
            // sections itself.
            CommitDisposition::Resolve(false)
        }
    }

    fn commit_batch(
        &self,
        items: Vec<(GenKey, PreparedChunk, Ticket)>,
    ) -> Vec<(Ticket, CommitDisposition)> {
        if crate::shutdown_requested() {
            return items
                .into_iter()
                .map(|(_, _, ticket)| (ticket, CommitDisposition::Resolve(false)))
                .collect();
        }
        let Some(&((dim, _, _), _, _)) = items.first() else {
            return Vec::new();
        };
        let min_y = dim.min_y();
        let top = min_y + dim.height();
        let mut prefetched: Vec<Option<PrefetchedTerrain>> = Vec::with_capacity(items.len());
        let mut coords: Vec<(i32, i32)> = Vec::with_capacity(items.len());
        let mut tickets: Vec<(i32, i32, Ticket)> = Vec::with_capacity(items.len());
        for ((_, cx, cz), prepared, ticket) in items {
            prefetched.push(prepared);
            coords.push((cx, cz));
            tickets.push((cx, cz, ticket));
        }
        let batch_sections = worldgen::with_gen_dim(dim, |g| {
            let t0 = std::time::Instant::now();
            g.install_prefetched(prefetched);
            let t1 = std::time::Instant::now();
            g.ensure_populated_batch(&coords, crate::feature::populate, worldgen::PopulateMode::Parallel);
            let t2 = std::time::Instant::now();
            let taken = g.take_columns_sections_batch(&coords, min_y, top, crate::feature::populate);
            let t3 = std::time::Instant::now();
            sp_add(0, t1.duration_since(t0).as_nanos());
            sp_add(1, t2.duration_since(t1).as_nanos());
            sp_add(2, t3.duration_since(t2).as_nanos());
            sp_report(coords.len());
            taken
        });
        let pool = section_pool();
        let mut sections_iter = batch_sections.into_iter().flatten();
        tickets
            .into_iter()
            .map(|(cx, cz, ticket)| {
                let t_ret = ticket.clone();
                let sections = sections_iter.next();
                if pool.submit_with_sections(dim, cx, cz, ticket, sections) {
                    (t_ret, CommitDisposition::Deferred)
                } else {
                    (t_ret, CommitDisposition::Resolve(false))
                }
            })
            .collect()
    }
}

// ---------- the section pool ----------
//
// Vanilla runs a chunk's post-FEATURES work (heightmaps, light, the proto ->
// full transition and the packet build) on the Worker-Main pool, not on the
// one thread that ran its FEATURES pass. The ordered committer above is the
// FEATURES half; this pool is the rest: `terrain_section_dim` per section
// (each call its own short generator-lock acquisition, exactly like the send
// loop's), `pack_section`, the surface-band rows and `publish_section` — all
// per-`(dim, cx, cz, sy)` stores, so completion order cannot change content.

/// One committed chunk's section publication, settled by the worker that
/// finishes it.
struct SectionTask {
    dim: DimId,
    cx: i32,
    cz: i32,
    ticket: Ticket,
    sections: Option<worldgen::ColumnSectionBatch>,
}

struct SectionState {
    queue: VecDeque<SectionTask>,
    /// Queued plus in-flight: the bound `submit` checks, so a stalled pool
    /// declines rather than growing without limit.
    outstanding: usize,
    /// Set by [`SectionPool::shutdown`] while holding this mutex — the same
    /// lock the workers park on, so the stop can never be missed.
    stopped: bool,
}

/// One committed chunk's post-FEATURES half, as a plain function pointer so the
/// pool owns no job knowledge: production passes [`run_section_task`], a test
/// passes a stub, and the shutdown/join mechanics are the same code either way.
type SectionRun = fn(DimId, i32, i32) -> bool;

/// Everything a `streamgen-sect*` worker shares with the pool owner. Workers
/// hold an `Arc<Self>`, never an `Arc<SectionPool>`, so dropping the owner can
/// still stop and join them.
struct SectionShared {
    inner: Mutex<SectionState>,
    cv: Condvar,
    run: SectionRun,
    /// Workers currently inside the loop — the exit proof a `Drop`-join is
    /// complete.
    live: AtomicUsize,
}

/// The section lane: a small FIFO of committed chunks drained by worker
/// threads. Same shape and bounds discipline as the generation queue — the
/// ticket map above already caps how many commits can be outstanding, so the
/// queue itself only needs the same cap for the declined-spawn case.
struct SectionPool {
    shared: Arc<SectionShared>,
    spawned: OnceLock<bool>,
    workers: usize,
    cap: usize,
    handles: Mutex<Vec<std::thread::JoinHandle<()>>>,
}

/// The process-lifetime section lane. A `OnceLock` static has no teardown hook,
/// so it stays resident for the whole run by design (idle threads, no lock
/// held); [`SectionPool`] itself owns the stop flag and the `Drop` join, so a
/// locally constructed pool goes away cleanly.
fn section_pool() -> &'static SectionPool {
    static POOL: OnceLock<SectionPool> = OnceLock::new();
    POOL.get_or_init(|| {
        // Section packing + emitter collection is ~1-2ms/chunk vs ~150ms for
        // terrain noise; capping section workers avoids oversubscribing cores
        // alongside `streamgen-w*` and `chunk-delivery-w*`.
        let workers = (stream_gen_jobs() / 2).clamp(1, 6);
        SectionPool::new(workers, STREAM_GEN_CAP, run_section_task)
    })
}

impl SectionPool {
    fn new(workers: usize, cap: usize, run: SectionRun) -> Self {
        SectionPool {
            shared: Arc::new(SectionShared {
                inner: Mutex::new(SectionState {
                    queue: VecDeque::new(),
                    outstanding: 0,
                    stopped: false,
                }),
                cv: Condvar::new(),
                run,
                live: AtomicUsize::new(0),
            }),
            spawned: OnceLock::new(),
            workers,
            cap,
            handles: Mutex::new(Vec::new()),
        }
    }

    /// Park `(dim, cx, cz)`'s section publication for the workers. `false`
    /// when the lanes could not start, the queue is at its bound, or the pool is
    /// stopping — the caller then resolves its ticket failed and the waiter
    /// builds inline.
    fn submit_with_sections(
        &self,
        dim: DimId,
        cx: i32,
        cz: i32,
        ticket: Ticket,
        sections: Option<worldgen::ColumnSectionBatch>,
    ) -> bool {
        if !self.ensure_spawned() {
            return false;
        }
        {
            let mut st = self.shared.inner.lock_unpoison();
            if st.stopped || st.outstanding >= self.cap {
                return false;
            }
            st.outstanding += 1;
            st.queue.push_back(SectionTask {
                dim,
                cx,
                cz,
                ticket,
                sections,
            });
        }
        self.shared.cv.notify_one();
        true
    }

    fn ensure_spawned(&self) -> bool {
        *self.spawned.get_or_init(|| {
            let mut handles = self.handles.lock_unpoison();
            let mut ok = true;
            for i in 0..self.workers {
                let shared = Arc::clone(&self.shared);
                match std::thread::Builder::new()
                    .name(format!("streamgen-sect{i}"))
                    .spawn(move || section_worker_loop(shared))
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

    /// Stop the lane and join it. Queued tasks are resolved failed (their
    /// waiter rebuilds inline); a task already running finishes and settles its
    /// own ticket, exactly as an in-flight prepare does on the queue above.
    fn shutdown(&self) {
        {
            let mut st = self.shared.inner.lock_unpoison();
            st.stopped = true;
            for task in std::mem::take(&mut st.queue) {
                st.outstanding = st.outstanding.saturating_sub(1);
                task.ticket.resolve(false);
            }
        }
        self.shared.cv.notify_all();
        let me = std::thread::current().id();
        let mut skipped_self = false;
        let mut handles = self.handles.lock_unpoison();
        for h in handles.drain(..) {
            if h.thread().id() == me {
                skipped_self = true;
                continue;
            }
            let _ = h.join();
        }
        debug_assert!(
            skipped_self || self.shared.live.load(Ordering::Relaxed) == 0,
            "a section worker outlived its join: the stop flag or notify_all did not reach it"
        );
    }
}

impl Drop for SectionPool {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// The production body of one section-lane task: publish the chunk's sections,
/// then run its first-visit creature herd. Each half keeps its own panic guard;
/// the pool's outer guard only covers its own bookkeeping.
fn run_section_task(dim: DimId, cx: i32, cz: i32) -> bool {
    let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        publish_chunk_sections(dim, cx, cz)
    }))
    .unwrap_or(false);
    // `NoiseBasedChunkGenerator.spawnOriginalMobs`: the first-visit creature
    // herd is part of generation, so it runs here on the section worker — off
    // the tick thread, whose `block_at` reads used to generate whole chunks
    // synchronously. A panic in the pass must not fail the chunk's ticket: the
    // sections are already published.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::chunkgen_spawn_committed(dim, cx, cz);
    }));
    ok
}

fn run_section_task_preloaded(
    dim: DimId,
    cx: i32,
    cz: i32,
    sections: worldgen::ColumnSectionBatch,
) -> bool {
    let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let (rows_list, cols, feature_heights) = sections.into_parts();
        let bounds = cols
            .as_deref()
            .map(|c| crate::band_range_from_cols(dim, c))
            .or_else(|| crate::band_range(dim, cx, cz));
        let mut emitters = Vec::new();
        for (sy, rows) in rows_list {
            let sec = crate::pack_section(&rows);
            crate::collect_section_emitters(cx, sy, cz, &sec, &mut emitters);
            crate::install_band_rows_with_bounds(dim, cx, cz, sy, &sec, bounds);
            crate::publish_section(dim, cx, cz, sy, std::sync::Arc::new(sec));
        }
        crate::publish_chunk_emitters(dim, cx, cz, emitters, cols, feature_heights);
    }))
    .is_ok();
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::chunkgen_spawn_committed(dim, cx, cz);
    }));
    ok
}

/// Worker loop for the section lane: build, pack and publish every section of
/// the chunk, then settle its ticket. A panic anywhere in the pass resolves the
/// ticket failed — the waiter regenerates inline, the same fallback a failed
/// prepare takes.
fn section_worker_loop(shared: Arc<SectionShared>) {
    let _m3w = worldgen::M3WorkerScope::enter();
    shared.live.fetch_add(1, Ordering::Relaxed);
    let _live = LiveGuard(&shared.live);
    loop {
        let task = {
            let mut st = shared.inner.lock_unpoison();
            loop {
                if let Some(t) = st.queue.pop_front() {
                    break t;
                }
                // Checked under the lock `shutdown` sets it under: a parked
                // worker cannot miss the stop.
                if st.stopped {
                    return;
                }
                st = shared.cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        };
        let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match task.sections {
            Some(sections) => run_section_task_preloaded(task.dim, task.cx, task.cz, sections),
            None => (shared.run)(task.dim, task.cx, task.cz),
        }))
        .unwrap_or(false);
        {
            let mut st = shared.inner.lock_unpoison();
            st.outstanding = st.outstanding.saturating_sub(1);
        }
        if ok {
            STREAMGEN_COMMITTED.fetch_add(1, Ordering::Relaxed);
            prof_note();
        } else {
            STREAMGEN_FAILED.fetch_add(1, Ordering::Relaxed);
        }
        task.ticket.resolve(ok);
    }
}

/// Batch-fetch an entire chunk column under a single generator-lock acquisition
/// via `terrain_column_sections_dim` (borrowing cached `terr_c` `Arc`s directly
/// when no feature overrides touch a section), then pack, install band rows,
/// and publish each section outside the lock — band first because it borrows
/// the packed section.
fn publish_chunk_sections(dim: DimId, cx: i32, cz: i32) -> bool {
    let min_y = dim.min_y();
    let top = min_y + dim.height();
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Some(batch) = worldgen::terrain_column_batch_dim(
            dim,
            cx,
            cz,
            min_y,
            top,
            crate::feature::populate,
        ) {
            let (sections, cols, feature_heights) = batch.into_parts();
            let bounds = cols
                .as_deref()
                .map(|c| crate::band_range_from_cols(dim, c))
                .or_else(|| crate::band_range(dim, cx, cz));
            let mut emitters = Vec::new();
            for (sy, rows) in sections {
                let sec = crate::pack_section(&rows);
                crate::collect_section_emitters(cx, sy, cz, &sec, &mut emitters);
                crate::install_band_rows_with_bounds(dim, cx, cz, sy, &sec, bounds);
                crate::publish_section(dim, cx, cz, sy, std::sync::Arc::new(sec));
            }
            crate::publish_chunk_emitters(dim, cx, cz, emitters, cols, feature_heights);
        }
    }));
    r.is_ok()
}

// ---------- the global queue + counters ----------

/// Outstanding-ticket cap. A window's `next_batch` is ack-paced well below
/// this; the cap exists for pathological request floods, where declining is
/// safer than queuing unbounded `PrefetchedTerrain` (~0.4 MiB per chunk).
const STREAM_GEN_CAP: usize = 2048;

fn stream_gen_jobs() -> usize {
    if let Some(v) = std::env::var("MEGU_STREAM_GEN_JOBS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
    {
        return v.max(1);
    }
    // The committer serialises the lock half, so the pool only feeds it and the
    // useful range stays small: `worldgen::worker_budget` is the one owner of the
    // cores-minus-reserve rule (two cores reserved for the tick loop and delivery),
    // capped at 14 here.
    worldgen::worker_budget(14, 2).max(1)
}

fn stream_gen_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("MEGU_STREAM_GEN")
            .map(|v| v != "0")
            .unwrap_or(true)
    })
}

fn queue() -> &'static Arc<Queue<WorldGenJob>> {
    static Q: OnceLock<Arc<Queue<WorldGenJob>>> = OnceLock::new();
    Q.get_or_init(|| Arc::new(Queue::new(WorldGenJob, stream_gen_jobs(), STREAM_GEN_CAP)))
}

/// Ask the pool to generate `(dim, cx, cz)` ahead of the send loop,
/// prioritized by squared chunk distance from `center` so the nearest missing
/// terrain is prepared and committed before stale far chunks left over from a
/// window move. `None` — worldgen off, the queue switched off
/// (`MEGU_STREAM_GEN=0`), or the ticket map at its bound — means "generate
/// inline exactly as before".
pub(crate) fn request_near(dim: DimId, cx: i32, cz: i32, center: (i32, i32)) -> Option<Ticket> {
    let dx = i128::from(cx) - i128::from(center.0);
    let dz = i128::from(cz) - i128::from(center.1);
    let priority = u64::try_from(dx * dx + dz * dz).unwrap_or(u64::MAX);
    request_prioritized(dim, cx, cz, priority)
}

fn request_prioritized(dim: DimId, cx: i32, cz: i32, priority: u64) -> Option<Ticket> {
    if !worldgen::enabled() || !stream_gen_enabled() {
        return None;
    }
    queue().request_priority((dim, cx, cz), crate::current_gen_seq(), priority)
}

/// Tickets the pool accepted.
pub(crate) static STREAMGEN_REQUESTED: AtomicU64 = AtomicU64::new(0);
/// Ordered commits a worker completed on behalf of a streamed chunk — the
/// generation that used to run inline on the connection thread.
pub(crate) static STREAMGEN_COMMITTED: AtomicU64 = AtomicU64::new(0);
/// Tickets resolved as failed (panic or stale generation); each one made its
/// waiter take the inline path.
pub(crate) static STREAMGEN_FAILED: AtomicU64 = AtomicU64::new(0);
/// Requests declined because the ticket map was full of unresolved work.
pub(crate) static STREAMGEN_FULL: AtomicU64 = AtomicU64::new(0);
/// Queued chunks skipped before prepare or commit because every requester dropped its ticket.
pub(crate) static STREAMGEN_CANCELLED: AtomicU64 = AtomicU64::new(0);
/// Chunks a `populate` pass decorated *on the tick thread* — the stall this
/// queue exists to remove. Owned by `worldgen` so the module graph stays acyclic.
pub(crate) use crate::worldgen::TICK_GENERATED_CHUNKS;

/// The profiling line, under `MEGU_STREAMGEN_PROF=1`, throttled to one per 64
/// commits so a join burst logs its own drain rate.
pub(crate) fn prof_note() {
    static ON: OnceLock<bool> = OnceLock::new();
    let on = *ON.get_or_init(|| std::env::var_os("MEGU_STREAMGEN_PROF").is_some());
    if !on {
        return;
    }
    let committed = STREAMGEN_COMMITTED.load(Ordering::Relaxed);
    if committed.is_multiple_of(64) {
        eprintln!(
            "[streamgen] requested={} committed={} failed={} full={} cancelled={} tick_generated={}",
            STREAMGEN_REQUESTED.load(Ordering::Relaxed),
            committed,
            STREAMGEN_FAILED.load(Ordering::Relaxed),
            STREAMGEN_FULL.load(Ordering::Relaxed),
            STREAMGEN_CANCELLED.load(Ordering::Relaxed),
            TICK_GENERATED_CHUNKS.load(Ordering::Relaxed),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    impl<J: StreamJob> Queue<J> {
        fn request(&self, key: GenKey, generation: u64) -> Option<Ticket> {
            self.request_priority(key, generation, 0)
        }
    }

    /// A job that records which thread ran which stage and in which order, so
    /// the queue's guarantees are checked without a real generator.
    struct TestJob {
        prepared_on: Mutex<Vec<(GenKey, std::thread::ThreadId)>>,
        committed: Mutex<Vec<(GenKey, std::thread::ThreadId)>>,
        fail_prepare: HashSet<GenKey>,
        gate: Option<Arc<(Mutex<bool>, Condvar)>>,
        #[allow(clippy::type_complexity)]
        prepare_gate: Option<(GenKey, Arc<(Mutex<bool>, Condvar)>)>,
        #[allow(clippy::type_complexity)]
        commit_gate: Option<(GenKey, Arc<(Mutex<bool>, Condvar)>)>,
    }

    impl TestJob {
        fn new() -> Self {
            TestJob {
                prepared_on: Mutex::new(Vec::new()),
                committed: Mutex::new(Vec::new()),
                fail_prepare: HashSet::new(),
                gate: None,
                prepare_gate: None,
                commit_gate: None,
            }
        }
        fn committed_order(&self) -> Vec<GenKey> {
            self.committed
                .lock_unpoison()
                .iter()
                .map(|(k, _)| *k)
                .collect()
        }
    }

    impl StreamJob for TestJob {
        type Prepared = GenKey;
        fn prepare(&self, key: GenKey) -> Result<GenKey, ()> {
            if let Some(gate) = &self.gate {
                let mut open = gate.0.lock_unpoison();
                while !*open {
                    open = gate.1.wait(open).unwrap_or_else(|e| e.into_inner());
                }
            }
            if let Some((gate_key, gate)) = &self.prepare_gate {
                if *gate_key == key {
                    let mut open = gate.0.lock_unpoison();
                    while !*open {
                        open = gate.1.wait(open).unwrap_or_else(|e| e.into_inner());
                    }
                }
            }
            self.prepared_on
                .lock_unpoison()
                .push((key, std::thread::current().id()));
            if self.fail_prepare.contains(&key) {
                return Err(());
            }
            Ok(key)
        }
        fn commit(&self, key: GenKey, _prepared: GenKey, _ticket: Ticket) -> CommitDisposition {
            self.committed
                .lock_unpoison()
                .push((key, std::thread::current().id()));
            if let Some((gate_key, gate)) = &self.commit_gate {
                if *gate_key == key {
                    let mut open = gate.0.lock_unpoison();
                    while !*open {
                        open = gate.1.wait(open).unwrap_or_else(|e| e.into_inner());
                    }
                }
            }
            CommitDisposition::Resolve(true)
        }
    }

    fn key(n: i32) -> GenKey {
        (DimId::Overworld, n, 0)
    }

    #[test]
    fn commits_run_off_the_requester_in_request_order() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let job = TestJob::new();
        let q = Arc::new(Queue::new(job, 2, 64));
        let caller = std::thread::current().id();
        let mut tickets = Vec::new();
        for n in 0..8 {
            tickets.push(q.request(key(n), 1).expect("request within cap"));
        }
        for t in &tickets {
            assert!(t.wait());
        }
        assert_eq!(
            q.shared.job.committed_order(),
            (0..8).map(key).collect::<Vec<_>>(),
            "equal priorities keep sequence order even when prepares race"
        );
        let job = &q.shared.job;
        let committed = job.committed.lock_unpoison();
        for (_, tid) in committed.iter() {
            assert_ne!(*tid, caller, "commits must run on the committer thread");
        }
        drop(committed);
        let prepared_on = job.prepared_on.lock_unpoison();
        for (_, tid) in prepared_on.iter() {
            assert_ne!(*tid, caller, "prepares must run on worker threads");
        }
    }

    #[test]
    fn worker_pops_nearest_pending_ticket_before_older_far_ticket() {
        let _guard = crate::world_guard();
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let mut job = TestJob::new();
        job.gate = Some(gate.clone());
        let q = Arc::new(Queue::new(job, 1, 64));
        let blocker = q.request(key(0), 1).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !q.shared.lock().pending.is_empty() {
            assert!(std::time::Instant::now() < deadline, "worker claims blocker");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let far = q.request_priority(key(10), 1, 1_000).unwrap();
        let near = q.request_priority(key(1), 1, 1).unwrap();
        *gate.0.lock_unpoison() = true;
        gate.1.notify_all();
        assert!(blocker.wait());
        assert!(near.wait());
        assert!(far.wait());
        let prepared = q
            .shared
            .job
            .prepared_on
            .lock_unpoison()
            .iter()
            .map(|(k, _)| *k)
            .collect::<Vec<_>>();
        assert_eq!(
            prepared,
            vec![key(0), key(1), key(10)],
            "pending pop must take the nearest ticket over an older far one"
        );
    }

    #[test]
    fn ready_near_ticket_commits_while_earlier_far_prepare_is_stalled() {
        let _guard = crate::world_guard();
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let mut job = TestJob::new();
        job.prepare_gate = Some((key(10), gate.clone()));
        let q = Arc::new(Queue::new(job, 2, 64));
        let far = q.request_priority(key(10), 1, 0).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !q.shared.lock().pending.is_empty() {
            assert!(std::time::Instant::now() < deadline, "worker claims far ticket");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let near = q.request_priority(key(1), 1, 100).unwrap();
        assert_eq!(
            near.wait_timeout(std::time::Duration::from_secs(5)),
            Some(true),
            "a ready near ticket must not wait behind an unprepared far sequence"
        );
        assert_eq!(far.peek(), None, "the stalled far prepare is still unresolved");
        *gate.0.lock_unpoison() = true;
        gate.1.notify_all();
        assert!(far.wait());
        assert_eq!(
            q.shared.job.committed_order(),
            vec![key(1), key(10)],
            "near committed before the stalled far ticket"
        );
    }

    #[test]
    fn near_priority_overtakes_far_and_re_request_promotes() {
        let _guard = crate::world_guard();
        let commit_gate = Arc::new((Mutex::new(false), Condvar::new()));
        let mut job = TestJob::new();
        let blocker_key = key(0);
        job.commit_gate = Some((blocker_key, commit_gate.clone()));
        let q = Arc::new(Queue::new(job, 2, 64));
        let blocker = q.request(blocker_key, 1).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !q.shared.job.committed_order().contains(&blocker_key) {
            assert!(std::time::Instant::now() < deadline, "committer enters blocker");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let far = q.request_priority(key(10), 1, 100).unwrap();
        let mid = q.request_priority(key(2), 1, 50).unwrap();
        let promoted = q.request_priority(key(1), 1, 200).unwrap();
        while q.shared.lock().prepared.len() < 3 {
            assert!(std::time::Instant::now() < deadline, "three tickets prepared");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let promoted_again = q.request_priority(key(1), 1, 1).unwrap();
        *commit_gate.0.lock_unpoison() = true;
        commit_gate.1.notify_all();
        assert!(blocker.wait());
        assert!(far.wait());
        assert!(mid.wait());
        assert!(promoted.wait());
        assert!(promoted_again.wait());
        assert_eq!(
            q.shared.job.committed_order(),
            vec![blocker_key, key(1), key(2), key(10)],
            "committer picks nearest ready ticket and a closer re-request promotes it"
        );
    }

    #[test]
    fn racing_requests_generate_each_chunk_once() {
        let job = TestJob::new();
        let q = Arc::new(Queue::new(job, 2, 64));
        let mut threads = Vec::new();
        for _ in 0..4 {
            let q = Arc::clone(&q);
            threads.push(std::thread::spawn(move || {
                for n in 0..16 {
                    if let Some(t) = q.request(key(n), 1) {
                        assert!(t.wait());
                    }
                }
            }));
        }
        for t in threads {
            t.join().unwrap();
        }
        let committed = q.shared.job.committed_order();
        let mut sorted = committed.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(committed.len(), sorted.len(), "each key generated exactly once");
        assert_eq!(sorted.len(), 16);
    }

    #[test]
    fn failed_prepare_resolves_ticket_so_waiter_falls_back() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let mut job = TestJob::new();
        job.fail_prepare.insert(key(2));
        let q = Arc::new(Queue::new(job, 1, 64));
        let a = q.request(key(1), 1).unwrap();
        let b = q.request(key(2), 1).unwrap();
        let c = q.request(key(3), 1).unwrap();
        assert!(a.wait());
        assert!(!b.wait(), "a failed prepare must resolve the ticket false");
        assert!(c.wait(), "a failed seq must not block later commits");
        assert_eq!(b.peek(), Some(false));
    }

    #[test]
    fn unresolved_cap_declines_new_requests() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let mut job = TestJob::new();
        job.gate = Some(gate.clone());
        let q = Arc::new(Queue::new(job, 1, 2));
        let a = q.request(key(1), 1).unwrap();
        let b = q.request(key(2), 1).unwrap();
        // The worker is parked inside the gated prepare, so nothing resolves:
        // the third request must be declined, not queued past the bound.
        assert!(q.request(key(3), 1).is_none());
        *gate.0.lock_unpoison() = true;
        gate.1.notify_all();
        assert!(a.wait());
        assert!(b.wait());
    }

    #[test]
    fn wait_timeout_reports_pending_then_resolution() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // The connection thread slices ticket waits so it can re-probe its
        // socket: a parked prepare must surface as `None` (still pending),
        // then resolve `Some` once the gate opens — never an unbounded park.
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let mut job = TestJob::new();
        job.gate = Some(gate.clone());
        let q = Arc::new(Queue::new(job, 1, 64));
        let t = q.request(key(1), 1).unwrap();
        assert_eq!(
            t.wait_timeout(std::time::Duration::from_millis(20)),
            None,
            "a gated prepare must report pending, not block"
        );
        *gate.0.lock_unpoison() = true;
        gate.1.notify_all();
        assert_eq!(
            t.wait_timeout(std::time::Duration::from_secs(5)),
            Some(true)
        );
    }

    #[test]
    fn generation_reset_requeues_stale_keys() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let job = TestJob::new();
        let q = Arc::new(Queue::new(job, 1, 64));
        assert!(q.request(key(1), 1).unwrap().wait());
        // A worldgen re-init drops every ticket; asking again under the new
        // generation must produce a fresh ticket that resolves on its own.
        let t2 = q.request(key(1), 2).unwrap();
        assert!(t2.wait());
        assert_eq!(q.shared.job.committed_order().len(), 2);
    }

    #[test]
    fn eight_clients_progress_past_the_initial_window_without_batch_starvation() {
        const CLIENTS: usize = 8;
        const CHUNKS_PER_CLIENT: usize = 45;
        const LOOKAHEAD: usize = 4;

        let q = Arc::new(Queue::new(TestJob::new(), 4, 512));
        let start = Arc::new(std::sync::Barrier::new(CLIENTS));
        let mut clients = Vec::new();
        for client in 0..CLIENTS {
            let q = Arc::clone(&q);
            let start = Arc::clone(&start);
            clients.push(std::thread::spawn(move || {
                let mut completed = 0;
                start.wait();
                while completed < CHUNKS_PER_CLIENT {
                    let end = (completed + LOOKAHEAD).min(CHUNKS_PER_CLIENT);
                    let tickets: Vec<_> = (completed..end)
                        .map(|index| {
                            let x = (client * 100 + index) as i32;
                            q.request((DimId::Overworld, x, 0), 1)
                                .expect("test queue has capacity")
                        })
                        .collect();
                    for ticket in tickets {
                        assert!(ticket.wait());
                    }
                    completed = end;
                }
                completed
            }));
        }
        for client in clients {
            assert_eq!(client.join().expect("client thread completes"), CHUNKS_PER_CLIENT);
        }
        let committed = q.shared.job.committed_order();
        for client in 0..CLIENTS {
            for index in 0..CHUNKS_PER_CLIENT {
                assert!(committed.contains(&key((client * 100 + index) as i32)));
            }
        }
    }

    /// Stub section body: counts the pass for [`section_pool_drop_joins_idle_workers`].
    static STUB_SECTION_RUNS: AtomicUsize = AtomicUsize::new(0);

    fn stub_section_run(_dim: DimId, _cx: i32, _cz: i32) -> bool {
        STUB_SECTION_RUNS.fetch_add(1, Ordering::Relaxed);
        true
    }

    fn ticket_for(key: GenKey) -> Ticket {
        Ticket(Arc::new(TicketInner {
            seq: 0,
            generation: 0,
            key,
            priority: AtomicU64::new(0),
            outcome: Mutex::new(None),
            ready: Condvar::new(),
            waiters: AtomicUsize::new(1),
        }))
    }

    #[test]
    fn dropping_the_queue_stops_and_joins_every_lane() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let q = Queue::new(TestJob::new(), 2, 64);
        let shared = q.shared_handle();
        // One job through the lane proves every lane started; right after it
        // all of them are parked on their condvars — the state a stop that
        // forgot to notify would strand forever.
        assert!(q.request(key(1), 1).expect("request within cap").wait());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while shared.live.load(Ordering::Relaxed) < 3 {
            assert!(
                std::time::Instant::now() < deadline,
                "two workers and the committer must all be live"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        q.shutdown();
        assert_eq!(
            shared.live.load(Ordering::Relaxed),
            0,
            "every lane must leave its loop before shutdown returns"
        );
        assert!(
            q.request(key(2), 1).is_none(),
            "a stopped queue must decline so the caller generates inline"
        );
        // The `Drop` join is idempotent with the explicit shutdown above.
        drop(q);
    }

    #[test]
    fn shutdown_joins_an_in_flight_prepare_and_resolves_its_waiter() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let mut job = TestJob::new();
        job.gate = Some(gate.clone());
        let q = Queue::new(job, 1, 64);
        let shared = q.shared_handle();
        let ticket = q.request(key(1), 1).expect("request within cap");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        // The ticket leaving `pending` proves the single worker claimed it and
        // is now parked inside the gated `prepare`, so the shutdown below
        // provably races an in-flight stage rather than an idle lane.
        while !shared.lock().pending.is_empty() {
            assert!(
                std::time::Instant::now() < deadline,
                "the worker must claim the queued ticket"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            s.spawn(move || {
                // Stop + join: blocks until the in-flight prepare returns.
                drop(q);
                let _ = tx.send(());
            });
            // Parked inside `prepare`: the join above cannot finish until this
            // opens the gate. The prepared result then lands in `prepared` with
            // the committer already gone, so `shutdown`'s post-join drain is
            // the only thing that can settle the ticket.
            std::thread::sleep(std::time::Duration::from_millis(20));
            *gate.0.lock_unpoison() = true;
            gate.1.notify_all();
            rx.recv_timeout(std::time::Duration::from_secs(10))
                .expect("drop must join the in-flight worker");
        });
        assert_eq!(
            ticket.peek(),
            Some(false),
            "a prepared ticket the abandoned ordered lane never consumed must \
             resolve failed, not hang its waiter"
        );
        assert_eq!(shared.live.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn section_pool_drop_joins_idle_workers() {
        let before = STUB_SECTION_RUNS.load(Ordering::Relaxed);
        let pool = SectionPool::new(2, 8, stub_section_run);
        let shared = pool.shared_handle();
        for cx in 0..4 {
            let t = ticket_for((DimId::Overworld, cx, 0));
            assert!(pool.submit(DimId::Overworld, cx, 0, t.clone()));
            assert_eq!(
                t.wait_timeout(std::time::Duration::from_secs(5)),
                Some(true),
                "the section lane must run a submitted chunk"
            );
        }
        assert_eq!(STUB_SECTION_RUNS.load(Ordering::Relaxed) - before, 4);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while shared.live.load(Ordering::Relaxed) < 2 {
            assert!(
                std::time::Instant::now() < deadline,
                "both section workers must be live"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        pool.shutdown();
        assert_eq!(
            shared.live.load(Ordering::Relaxed),
            0,
            "every section worker must leave its loop before shutdown returns"
        );
        assert!(
            !pool.submit(DimId::Overworld, 9, 9, ticket_for((DimId::Overworld, 9, 9))),
            "a stopped section pool must decline so the waiter builds inline"
        );
        drop(pool);
    }

    /// Gate for [`section_pool_shutdown_resolves_queued_work`]'s blocking run:
    /// `true` while the single worker is parked inside the pass.
    static SECTION_GATE: Mutex<bool> = Mutex::new(false);
    static SECTION_GATE_CV: Condvar = Condvar::new();
    static SECTION_IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

    fn gated_section_run(_dim: DimId, _cx: i32, _cz: i32) -> bool {
        SECTION_IN_FLIGHT.fetch_add(1, Ordering::Relaxed);
        let mut open = SECTION_GATE.lock_unpoison();
        while !*open {
            open = SECTION_GATE_CV
                .wait(open)
                .unwrap_or_else(|e| e.into_inner());
        }
        true
    }

    #[test]
    fn section_pool_shutdown_resolves_queued_work() {
        // One worker, two chunks: the first parks inside the pass, the second is
        // still queued when shutdown drains the FIFO, so it must resolve failed
        // instead of stranding its waiter — while the in-flight chunk finishes
        // and still settles its own ticket.
        *SECTION_GATE.lock_unpoison() = false;
        SECTION_IN_FLIGHT.store(0, Ordering::Relaxed);
        let pool = SectionPool::new(1, 8, gated_section_run);
        let shared = pool.shared_handle();
        let running = ticket_for((DimId::Overworld, 0, 0));
        let queued = ticket_for((DimId::Overworld, 1, 0));
        assert!(pool.submit(DimId::Overworld, 0, 0, running.clone()));
        assert!(pool.submit(DimId::Overworld, 1, 0, queued.clone()));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while SECTION_IN_FLIGHT.load(Ordering::Relaxed) == 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "the first chunk must reach the pass"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            s.spawn(move || {
                drop(pool);
                let _ = tx.send(());
            });
            std::thread::sleep(std::time::Duration::from_millis(20));
            *SECTION_GATE.lock_unpoison() = true;
            SECTION_GATE_CV.notify_all();
            rx.recv_timeout(std::time::Duration::from_secs(10))
                .expect("drop must join the parked section worker");
        });
        assert_eq!(
            running.peek(),
            Some(true),
            "an in-flight chunk finishes its pass and settles its own ticket"
        );
        assert_eq!(
            queued.peek(),
            Some(false),
            "queued work drains as failed so its waiter rebuilds inline"
        );
        assert_eq!(shared.live.load(Ordering::Relaxed), 0);
    }
}
