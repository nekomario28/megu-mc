// SPDX-License-Identifier: LGPL-3.0-or-later
//! Client-side flow control for `megu:lod_v1` `REQ1` horizon requests.
//!
//! Server drops are silent, so a request that never gets a `LOD1` answer has
//! to expire and be retried. Outgoing requests are paced by a token bucket
//! aligned with the server's shared budget, which keeps high-FPS rendering
//! from flooding the server's worldgen scans.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use megu_proto::lod_v1::{
    LOD_V1_MAX_RANGE_CHUNKS, LOD_V1_REQ_BURST, LOD_V1_REQ_PER_SEC,
};

/// Maximum Chebyshev radius the client may send `REQ1` for, clamped to the
/// server's accepted range so no request is wasted on an out-of-range column.
pub(super) fn max_req_radius(coarse_lod_radius: i32, effective_full_r: i32) -> i32 {
    coarse_lod_radius
        .min(effective_full_r + 24)
        .min(LOD_V1_MAX_RANGE_CHUNKS)
}

/// How long an unanswered `REQ1` waits before the column may be asked again.
pub(super) const LOD_REQ_RETRY_TTL: Duration = Duration::from_millis(2500);

/// Give up after this many unanswered attempts, then cool down before a fresh
/// cycle so a persistently unserved column cannot burn pacer tokens forever.
pub(super) const LOD_REQ_MAX_ATTEMPTS: u8 = 3;

/// Cadence for pruning entries whose column arrived or left the horizon.
const LOD_REQ_SWEEP_INTERVAL: Duration = Duration::from_millis(500);

/// Client burst is half the server's so a whole client burst arriving in one
/// instant on the wire still fits inside the server bucket.
const CLIENT_BURST: u32 = LOD_V1_REQ_BURST / 2;
const CLIENT_PER_SEC: u32 = LOD_V1_REQ_PER_SEC;

#[derive(Clone, Copy, Debug)]
struct PendingRequest {
    sent_at: Instant,
    attempts: u8,
}

/// Pending `REQ1` column timestamps plus the outgoing token bucket.
pub(super) struct LodRequestTracker {
    pending: HashMap<(i32, i32), PendingRequest>,
    tokens: u32,
    last: Instant,
    last_sweep: Instant,
}

impl LodRequestTracker {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            pending: HashMap::new(),
            tokens: CLIENT_BURST,
            last: now,
            last_sweep: now,
        }
    }

    pub(super) fn clear(&mut self, now: Instant) {
        self.pending.clear();
        self.tokens = CLIENT_BURST;
        self.last = now;
        self.last_sweep = now;
    }

    /// Number of columns awaiting a `LOD1` answer (HUD and perf telemetry).
    pub(super) fn len(&self) -> usize {
        self.pending.len()
    }

    /// Refill the pacer, reporting whether a `REQ1` may be sent now without
    /// spending a token. Lets the horizon scan stop early when paced out.
    pub(super) fn has_token(&mut self, now: Instant) -> bool {
        self.refill(now);
        self.tokens > 0
    }

    /// Spend one pacer token and mark `coord` as requested, unless it is
    /// within the retry TTL or has exhausted its attempt cap.
    pub(super) fn try_send(&mut self, coord: (i32, i32), now: Instant) -> bool {
        if let Some(pending) = self.pending.get_mut(&coord) {
            let age = now.saturating_duration_since(pending.sent_at);
            if pending.attempts >= LOD_REQ_MAX_ATTEMPTS {
                // Cool down before allowing a fresh retry cycle.
                if age < LOD_REQ_RETRY_TTL * 2 {
                    return false;
                }
                self.pending.remove(&coord);
            } else if age < LOD_REQ_RETRY_TTL {
                return false;
            }
        }
        if !self.has_token(now) {
            return false;
        }
        self.tokens -= 1;
        match self.pending.get_mut(&coord) {
            Some(pending) => {
                pending.sent_at = now;
                pending.attempts += 1;
            }
            None => {
                self.pending.insert(
                    coord,
                    PendingRequest {
                        sent_at: now,
                        attempts: 1,
                    },
                );
            }
        }
        true
    }

    /// Drop entries whose `LOD1` frame arrived or that moved outside the
    /// active request horizon (camera travelled away). Throttled so a steady
    /// frame does not rescan the whole map.
    pub(super) fn sweep(
        &mut self,
        now: Instant,
        cam: (i32, i32),
        max_r: i32,
        received: impl Fn((i32, i32)) -> bool,
    ) {
        if now.saturating_duration_since(self.last_sweep) < LOD_REQ_SWEEP_INTERVAL {
            return;
        }
        self.last_sweep = now;
        self.pending.retain(|&coord, _| {
            !received(coord) && chebyshev_chunk(coord, cam) <= i64::from(max_r)
        });
    }

    fn refill(&mut self, now: Instant) {
        let elapsed_ms = now.saturating_duration_since(self.last).as_millis() as u64;
        let gain = elapsed_ms * u64::from(CLIENT_PER_SEC) / 1000;
        if gain > 0 {
            self.tokens = (self.tokens + gain as u32).min(CLIENT_BURST);
            // Advance only by whole granted tokens, matching the server
            // bucket, so sub-token remainders keep accruing.
            self.last += Duration::from_millis(gain * 1000 / u64::from(CLIENT_PER_SEC));
        }
    }
}

fn chebyshev_chunk(coord: (i32, i32), anchor: (i32, i32)) -> i64 {
    (i64::from(coord.0) - i64::from(anchor.0))
        .abs()
        .max((i64::from(coord.1) - i64::from(anchor.1)).abs())
}
