//! Chunk batch acknowledgement and send pacing (Java protocol 767).
//!
//! Vanilla `net.minecraft.server.network.PlayerChunkSender` (obf `arq`) owns
//! two things this port previously split across `ChunkFeedback` and
//! `ChunkDelivery`: the set of chunks waiting to be sent (`pendingChunks`,
//! fed when a chunk reaches FULL) and the send quota state machine. This file
//! ports that state machine exactly:
//!
//! - `desiredChunksPerTick` starts at 9.0; `batchQuota` starts at 0;
//!   `maxUnacknowledgedBatches` starts at 1.
//! - `onChunkBatchReceivedByClient(rate)`: `unacknowledgedBatches--`,
//!   `desired = NaN ? 0.01 : clamp(rate, 0.01, 64)`, `batchQuota = 1.0` when the
//!   count reaches zero, and `maxUnacknowledgedBatches = 10`.
//! - Per `sendNextChunks` tick, while `unacknowledgedBatches <
//!   maxUnacknowledgedBatches`: `batchQuota = min(batchQuota + desired,
//!   max(1, desired))`; when `batchQuota >= 1` the nearest `floor(batchQuota)`
//!   pending chunks by squared chunk distance go out (every pending chunk,
//!   distance-sorted, when fewer remain), `unacknowledgedBatches++`,
//!   `batchQuota -= sent`.
//!
//! Vanilla resolves each pending entry to a `LevelChunk` and silently skips
//! the ones that are not there yet; they stay pending. Here `resolve` plays
//! that role: a `None` result keeps the chunk queued for a later tick.
//!
//! One deliberate port-side addition: `ACK_TIMEOUT`. Vanilla relies on the
//! keep-alive for dead peers; this server also disconnects a client whose
//! acknowledged batches stop making progress for `ACK_TIMEOUT`, so a stalled
//! loader cannot hold a slot forever.

use std::collections::HashSet;
use std::time::{Duration, Instant};

/// How long chunk delivery may make no progress while batches are
/// unacknowledged before the client is treated as gone.
pub(crate) const ACK_TIMEOUT: Duration = Duration::from_secs(15);

/// Vanilla `PlayerChunkSender.START_CHUNKS_PER_TICK`.
pub(crate) const START_CHUNKS_PER_TICK: f32 = 9.0;

/// Vanilla `PlayerChunkSender.MIN_CHUNKS_PER_TICK` / `MAX_CHUNKS_PER_TICK`.
const MIN_CHUNKS_PER_TICK: f32 = 0.01;
const MAX_CHUNKS_PER_TICK: f32 = 64.0;

/// Vanilla `PlayerChunkSender.MAX_UNACKNOWLEDGED_BATCHES` — armed by the
/// first Chunk Batch Received.
const MAX_UNACKNOWLEDGED_BATCHES: i32 = 10;

#[derive(Debug)]
pub(crate) struct ChunkFeedback {
    /// `desiredChunksPerTick` (`h`): the client's requested pace, seeded at 9.
    desired: f32,
    /// `batchQuota` (`i`): fractional chunks banked toward the next batch.
    batch_quota: f32,
    /// `unacknowledgedBatches` (`j`): batches sent whose Finished the client
    /// has not answered yet. Clamped at zero on unsolicited acknowledgements
    /// so `0x08` spam cannot drive it negative or defeat `max_unacked` and
    /// `ACK_TIMEOUT`.
    unacked: i32,
    /// `maxUnacknowledgedBatches` (`k`): 1 until the first ack arms 10.
    max_unacked: i32,
    /// `pendingChunks` (`f`): chunk columns the sender may pick from. Fed by
    /// the delivery pass for chunks whose light is final; drained by
    /// `select_batch` for the ones that actually resolve.
    pending: HashSet<(i32, i32)>,
    /// Chunks delivered under the light-settled gate. Their neighbours already
    /// had this chunk's emitters recorded when they went out, so the dirty-
    /// light resend skips them; chunks delivered by ungated paths (the
    /// pre-play initial stream, lane resends) still get relit.
    gated_sent: HashSet<(i32, i32)>,
    /// Last send or acknowledgement activity, for `ACK_TIMEOUT`.
    last_progress: Instant,
    /// One batch per server tick: vanilla calls `sendNextChunks` once per
    /// tick per player, and this port has several pump call sites that can
    /// land inside the same tick.
    last_batch_tick: Option<u64>,
}

impl ChunkFeedback {
    /// `window_batch` is accepted for call-site compatibility; vanilla seeds
    /// `desiredChunksPerTick` at 9.0 regardless of the view window — the
    /// client's first Chunk Batch Received sets the real pace.
    pub(crate) fn new(_window_batch: usize) -> Self {
        Self {
            desired: START_CHUNKS_PER_TICK,
            batch_quota: 0.0,
            unacked: 0,
            max_unacked: 1,
            pending: HashSet::new(),
            gated_sent: HashSet::new(),
            last_progress: Instant::now(),
            last_batch_tick: None,
        }
    }

    /// Vanilla `PlayerChunkSender` takes no view-size input: `pendingChunks`
    /// is bounded by the tracked set itself, so a window change only needs
    /// the pending reconcile the delivery pass already performs.
    pub(crate) fn set_window(&mut self, _window_batch: usize) {}

    pub(crate) fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(crate) fn pending_contains(&self, chunk: (i32, i32)) -> bool {
        self.pending.contains(&chunk)
    }

    /// `markChunkPendingToSend`: the chunk's data is final, queue it.
    pub(crate) fn mark_pending(&mut self, chunk: (i32, i32)) {
        self.pending.insert(chunk);
    }

    /// Drop pending entries that left the window or were delivered outside
    /// the sender (dimension switches, forced resends).
    pub(crate) fn retain_pending(&mut self, keep: impl Fn((i32, i32)) -> bool) {
        self.pending.retain(|&c| keep(c));
    }

    /// A chunk went out under the settled-light gate.
    pub(crate) fn mark_gated_sent(&mut self, chunk: (i32, i32)) {
        self.gated_sent.insert(chunk);
    }

    pub(crate) fn gated_sent_contains(&self, chunk: (i32, i32)) -> bool {
        self.gated_sent.contains(&chunk)
    }

    /// Keep the gated-sent set inside the live window alongside `sent`.
    pub(crate) fn retain_gated_sent(&mut self, keep: impl Fn((i32, i32)) -> bool) {
        self.gated_sent.retain(|&c| keep(c));
    }

    /// `sendNextChunks`' selection half (`collectChunksToSend`): bank the
    /// per-tick quota, pick the nearest `floor(quota)` pending chunks — or
    /// every pending chunk, distance-sorted, when fewer remain — resolve each
    /// through `resolve` (vanilla's `ChunkMap.getChunk`, `None` = not ready,
    /// stays pending), and commit the batch counters for the resolved set.
    ///
    /// Returns the resolved `(chunk, payload)` pairs in send order. An empty
    /// result means no batch went out this tick: either the unacknowledged
    /// cap is reached, the quota has not reached one whole chunk, or nothing
    /// pending resolved.
    pub(crate) fn select_batch<T>(
        &mut self,
        center: (i32, i32),
        tick: u64,
        mut resolve: impl FnMut((i32, i32)) -> Option<T>,
    ) -> Vec<((i32, i32), T)> {
        if self.last_batch_tick == Some(tick) || self.unacked >= self.max_unacked {
            return Vec::new();
        }
        // `i = min(i + h, max(1, h))` — the bank grows by the desired rate but
        // never past one tick's worth, so a stalled client cannot hoard quota.
        let cap = self.desired.max(1.0);
        self.batch_quota = (self.batch_quota + self.desired).min(cap);
        if self.batch_quota < 1.0 || self.pending.is_empty() {
            return Vec::new();
        }
        let n = self.batch_quota.floor() as usize;
        // `!memoryConnection && pending.size() > n` picks the n nearest;
        // dedicated-server connections always take that arm (`memoryConnection`
        // is the integrated-server flag). Both arms order by squared chunk
        // distance; the port sorts deterministically where vanilla's
        // `LongOpenHashSet` iteration order is unspecified.
        let mut by_dist: Vec<(i32, i32)> = self.pending.iter().copied().collect();
        by_dist.sort_by_key(|&c| {
            let dx = i64::from(c.0) - i64::from(center.0);
            let dz = i64::from(c.1) - i64::from(center.1);
            (dx * dx + dz * dz, c.0, c.1)
        });
        let picks: &[(i32, i32)] = if by_dist.len() > n {
            &by_dist[..n]
        } else {
            &by_dist[..]
        };
        let mut out = Vec::with_capacity(picks.len());
        for &c in picks {
            if let Some(payload) = resolve(c) {
                self.pending.remove(&c);
                out.push((c, payload));
            }
        }
        if out.is_empty() {
            return out;
        }
        self.unacked += 1;
        self.batch_quota -= out.len() as f32;
        self.last_batch_tick = Some(tick);
        self.last_progress = Instant::now();
        out
    }

    /// `onChunkBatchReceivedByClient`: Chunk Batch Received carries the
    /// client's desired chunks-per-tick as a big-endian f32. NaN maps to the
    /// minimum and everything else clamps into `[0.01, 64]`. Returns
    /// `Ok(true)` when an outstanding batch was acknowledged and `Ok(false)`
    /// when `unacked` was already `<= 0` (clamping `unacked` at `0` so
    /// unsolicited `0x08` spam cannot build negative credit, arm `max_unacked`
    /// early, or defeat `ACK_TIMEOUT`).
    pub(crate) fn acknowledge(&mut self, body: &[u8]) -> Result<bool, &'static str> {
        if body.len() != 4 {
            return Err("invalid chunk batch acknowledgement size");
        }
        let rate = f32::from_be_bytes(body.try_into().unwrap());
        self.desired = if rate.is_nan() {
            MIN_CHUNKS_PER_TICK
        } else {
            rate.clamp(MIN_CHUNKS_PER_TICK, MAX_CHUNKS_PER_TICK)
        };
        if self.unacked <= 0 {
            self.unacked = 0;
            return Ok(false);
        }
        self.unacked -= 1;
        if self.unacked == 0 {
            self.batch_quota = 1.0;
        }
        self.max_unacked = MAX_UNACKNOWLEDGED_BATCHES;
        self.last_progress = Instant::now();
        Ok(true)
    }

    /// The batch's Chunk Batch Finished went out; the send-side counters were
    /// already committed in `select_batch`, this only refreshes the
    /// progress clock the timeout watches.
    pub(crate) fn sent_batch(&mut self, now: Instant, _chunks: usize) {
        self.last_progress = now;
    }

    /// The pre-play initial chunk batch went out outside `select_batch`:
    /// count it as in-flight so the client's first `0x08` Chunk Batch
    /// Received acknowledges it and raises `max_unacked` to 10, matching
    /// Vanilla `PlayerChunkSender.sendNextChunks`.
    pub(crate) fn sent_initial_batch(&mut self, now: Instant) {
        self.unacked += 1;
        self.last_progress = now;
    }

    /// No send or acknowledgement progress for `ACK_TIMEOUT` while batches
    /// are outstanding.
    pub(crate) fn timed_out(&self, now: Instant) -> bool {
        self.unacked > 0 && now.saturating_duration_since(self.last_progress) > ACK_TIMEOUT
    }
}

/// The gate and in-flight readings the fixtures assert on. Both restate state
/// `select_batch` already decides, so they only exist for a test build.
#[cfg(test)]
mod chunk_feedback_test_support {
    use super::*;

    impl ChunkFeedback {
        /// Whether the sender is currently gated: every allowed unacknowledged
        /// batch slot is in flight. Vanilla's `unacknowledgedBatches <
        /// maxUnacknowledgedBatches` check; `select_batch` takes that decision
        /// itself, so this spelling exists for the fixtures that assert the gate.
        pub(crate) fn awaiting(&self) -> bool {
            self.unacked >= self.max_unacked
        }

        /// Batches sent whose Finished the client has not answered.
        pub(crate) fn in_flight(&self) -> bool {
            self.unacked > 0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ack(rate: f32) -> Vec<u8> {
        rate.to_be_bytes().to_vec()
    }

    fn feed(f: &mut ChunkFeedback, chunks: &[(i32, i32)]) {
        for &c in chunks {
            f.mark_pending(c);
        }
    }

    /// Resolve every pick as ready; the payload is the chunk itself.
    fn all_ready(c: (i32, i32)) -> Option<(i32, i32)> {
        Some(c)
    }

    #[test]
    fn vanilla_arithmetic_vectors() {
        let mut f = ChunkFeedback::new(9);
        // desired=9, quota=0, unacked=0, max_unacked=1.
        feed(
            &mut f,
            &[
                (-1, -1),
                (0, -1),
                (1, -1),
                (-1, 0),
                (0, 0),
                (1, 0),
                (-1, 1),
                (0, 1),
                (1, 1),
            ],
        );
        // Tick 0: quota = min(0+9, 9) = 9 -> floor 9, pending 9 <= 9 -> all.
        let b0 = f.select_batch((0, 0), 0, all_ready);
        assert_eq!(b0.len(), 9);
        assert!(f.in_flight());
        assert!(f.awaiting(), "one unacked batch fills the initial cap of 1");
        // Same tick: no second batch (one sendNextChunks per tick).
        assert!(f.select_batch((0, 0), 0, all_ready).is_empty());
        // Tick 1: still capped at 1 unacked.
        feed(&mut f, &[(-1, -1)]);
        assert!(f.select_batch((0, 0), 1, all_ready).is_empty());
        // First ack at rate 30: unacked 1->0, desired=30, quota=1.0, cap=10.
        f.acknowledge(&ack(30.0)).unwrap();
        assert!(!f.awaiting());
        // Tick 2: quota = min(1+30,30)=30 -> floor 30, pending 5 <= 30 -> all.
        feed(&mut f, &[(2, 0), (0, 2), (-2, 0), (0, -2)]);
        let b2 = f.select_batch((0, 0), 2, all_ready);
        assert_eq!(b2.len(), 5, "all pending go when pending <= quota");
        assert!(f.in_flight());
        // Ten outstanding batches after the first ack: quota 30/tick banks
        // faster than 10 unacked slots fill.
        let mut sent = 0usize;
        for tick in 3..20 {
            // refill pending each tick; ack nothing
            let chunks: Vec<(i32, i32)> =
                (0..40).map(|i| (i - 20, tick as i32 - 10)).collect();
            feed(&mut f, &chunks);
            let b = f.select_batch((0, 0), tick, all_ready);
            sent += b.len();
            if f.awaiting() {
                break;
            }
        }
        assert!(f.awaiting(), "unacked reaches max_unacked=10 and gates");
        let _ = sent;
    }

    #[test]
    fn quota_cap_and_reset_vectors() {
        let mut f = ChunkFeedback::new(9);
        feed(&mut f, &[(0, 0)]);
        let b = f.select_batch((0, 0), 0, all_ready);
        assert_eq!(b.len(), 1);
        // desired 9, one chunk sent: quota was 9, minus 1 -> 8 banked.
        f.acknowledge(&ack(64.0)).unwrap();
        // desired clamps to 64; unacked hit 0 -> quota reset to 1.0 first,
        // then this tick banks min(1+64, 64) = 64 -> floor 64.
        let row0: Vec<(i32, i32)> = (1..70).map(|x| (x, 0)).collect();
        feed(&mut f, &row0);
        let b = f.select_batch((0, 0), 1, all_ready);
        assert_eq!(b.len(), 64, "quota caps at max(1, desired)=64");
        // 64 sent, quota 64-64=0; next tick banks min(0+64,64)=64 again but
        // unacked=1 < 10 so it sends while slots remain.
        let row1: Vec<(i32, i32)> = (0..80).map(|x| (x, 1)).collect();
        feed(&mut f, &row1);
        let b = f.select_batch((0, 0), 2, all_ready);
        assert_eq!(b.len(), 64);
        assert_eq!(f.unacked, 2);
    }

    #[test]
    fn nearest_n_selection_and_unresolved_stay_pending() {
        let mut f = ChunkFeedback::new(9);
        // 20 pending around origin; desired 9 -> n=9 nearest.
        let chunks: Vec<(i32, i32)> = (0..20)
            .map(|i| (i % 5 - 2, i / 5 - 2))
            .collect();
        feed(&mut f, &chunks);
        // Resolve only chunks with x >= 0; the rest stay pending.
        let b = f.select_batch((0, 0), 0, |c| (c.0 >= 0).then_some(c));
        assert!(b.iter().all(|(c, _)| c.0 >= 0));
        assert!(b.len() <= 9);
        for (c, _) in &b {
            assert!(!f.pending_contains(*c));
        }
        // Unresolved picks remain pending for the next tick.
        assert!(f.has_pending());
    }

    #[test]
    fn acknowledgement_is_literal_vanilla_math() {
        let mut f = ChunkFeedback::new(9);
        assert!(f.acknowledge(&[]).is_err());
        assert!(f.acknowledge(&[0, 0, 0]).is_err());
        assert!(f.acknowledge(&[0, 0, 0, 0, 0]).is_err());
        // NaN -> 0.01, infinities and negatives clamp like Mth.clamp.
        f.acknowledge(&f32::NAN.to_be_bytes()).unwrap();
        assert_eq!(f.desired, 0.01);
        f.acknowledge(&f32::INFINITY.to_be_bytes()).unwrap();
        assert_eq!(f.desired, 64.0);
        f.acknowledge(&(-1.0f32).to_be_bytes()).unwrap();
        assert_eq!(f.desired, 0.01);
        f.acknowledge(&0.0f32.to_be_bytes()).unwrap();
        assert_eq!(f.desired, 0.01);
    }

    #[test]
    fn timeout_tracks_outstanding_batches() {
        let now = Instant::now();
        let mut f = ChunkFeedback::new(9);
        assert!(!f.timed_out(now + ACK_TIMEOUT * 2));
        feed(&mut f, &[(0, 0)]);
        f.select_batch((0, 0), 0, all_ready);
        assert!(!f.timed_out(now + Duration::from_secs(14)));
        assert!(f.timed_out(now + ACK_TIMEOUT + Duration::from_millis(1)));
        f.acknowledge(&ack(9.0)).unwrap();
        assert!(!f.timed_out(now + ACK_TIMEOUT * 2));
    }

    #[test]
    fn unsolicited_acknowledgements_cannot_underflow_unacked_or_bypass_backpressure() {
        let mut f = ChunkFeedback::new(9);
        // Spamming ChunkBatchReceived before any batch is sent must never
        // drive `unacked` negative or arm `max_unacked` early.
        for _ in 0..32 {
            assert_eq!(f.acknowledge(&ack(64.0)), Ok(false));
            assert_eq!(f.unacked, 0);
            assert_eq!(f.max_unacked, 1);
            assert!(!f.in_flight());
        }
        // Sending one batch still hits the initial cap of 1 and arms timeout.
        feed(&mut f, &[(0, 0), (1, 0)]);
        let b0 = f.select_batch((0, 0), 0, all_ready);
        let after_send = Instant::now();
        assert_eq!(b0.len(), 2);
        assert_eq!(f.unacked, 1);
        assert!(f.awaiting());
        assert!(f.timed_out(after_send + ACK_TIMEOUT + Duration::from_millis(1)));
        // One legitimate ack clears the outstanding batch; extra unsolicited
        // acks afterwards clamp at 0 and return Ok(false).
        assert_eq!(f.acknowledge(&ack(30.0)), Ok(true));
        assert_eq!(f.unacked, 0);
        for _ in 0..16 {
            assert_eq!(f.acknowledge(&ack(30.0)), Ok(false));
            assert_eq!(f.unacked, 0);
        }
    }
}
