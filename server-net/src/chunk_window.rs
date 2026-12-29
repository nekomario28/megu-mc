// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla 1.21.1 `ChunkTrackingView.Positioned` rounded-square chunk tracking
//! window and coordinate helpers shared by connection pacing and play protocol.

use std::collections::HashSet;

#[inline]
pub fn spatial_chunk_coord(v: f64) -> i32 {
    (v.floor() as i32) >> 4
}

/// The number of chunks the current view window can hold: the exact count of
/// the vanilla rounded-square tracking region (d=2 -> 45, not 25).
pub fn window_batch(view: i32) -> usize {
    ChunkWindow::at(0.0, 0.0, view)
        .unsent(&HashSet::new())
        .count()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChunkWindow {
    pub center: (i32, i32),
    pub radius: i32,
}

impl ChunkWindow {
    pub fn at(x: f64, z: f64, radius: i32) -> Self {
        Self {
            center: (spatial_chunk_coord(x), spatial_chunk_coord(z)),
            radius,
        }
    }

    pub fn contains(self, (x, z): (i32, i32)) -> bool {
        // A radius-zero window is the centre chunk and its 3x3 ring: the shape a
        // caller asks for when only the spawn column and its neighbours matter.
        // The login burst asks for `LOGIN_BURST_RADIUS` instead, and
        // negotiated player views are clamped to at least two.
        if self.radius == 0 {
            return (i64::from(x) - i64::from(self.center.0)).abs() <= 1
                && (i64::from(z) - i64::from(self.center.1)).abs() <= 1;
        }
        // Vanilla 1.21.1 `ChunkTrackingView.Positioned`: the tracked region
        // is a rounded square, not a Chebyshev square — for view distance d
        // the bounding box is (2d+3)^2 with the four far corners cut, so
        // d=2 tracks 45 chunks (rows 5,7,7,7,7,7,5), not 25.
        let dx = (i64::from(x) - i64::from(self.center.0))
            .abs()
            .saturating_sub(1)
            .max(0);
        let dz = (i64::from(z) - i64::from(self.center.1))
            .abs()
            .saturating_sub(1)
            .max(0);
        let lo = dx.min(dz);
        let hi = dx.max(dz).saturating_sub(1).max(0);
        lo * lo + hi * hi < i64::from(self.radius) * i64::from(self.radius)
    }

    pub fn leaving(self, _previous: Option<Self>, sent: &HashSet<(i32, i32)>) -> Vec<(i32, i32)> {
        sent.iter()
            .copied()
            .filter(|&c| !self.contains(c))
            .collect()
    }

    pub fn unsent(self, sent: &HashSet<(i32, i32)>) -> impl Iterator<Item = (i32, i32)> + '_ {
        let (cx, cz) = self.center;
        // Vanilla bounding box extends one chunk past the nominal radius.
        let r = self.radius + 1;
        (cx.saturating_sub(r)..=cx.saturating_add(r))
            .flat_map(move |x| (cz.saturating_sub(r)..=cz.saturating_add(r)).map(move |z| (x, z)))
            .filter(move |c| self.contains(*c) && !sent.contains(c))
    }
}

/// Explicit bound for a connection's `sent` chunk set: the bounding box of
/// one full window at `radius` (the delivery scan extends one chunk past the
/// nominal radius, so the side is `2*radius + 3`).
pub fn sent_chunks_bound(radius: i32) -> usize {
    let side = (2 * radius.max(0) + 3) as usize;
    side * side
}
