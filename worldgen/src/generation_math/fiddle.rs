// SPDX-License-Identifier: LGPL-3.0-or-later

//! Bit-exact `BiomeManager.getBiome` quart-zoom jitter helpers with 4x4x4 cell caching.

use super::{fiddle_raw, mth_hash};

/// Per-corner `[d, e, f]` jitter offsets for `BiomeManager.getBiome` (`fiddled_distance`).
/// Constant across all 64 blocks sharing `(zoom, bx, by, bz)`.
#[inline]
pub fn fiddled_offsets(zoom: i64, bx: i32, by: i32, bz: i32) -> [f64; 3] {
    let mut s = zoom;
    for v in [bx, by, bz, bx, by, bz] {
        s = mth_hash(s, v as i64);
    }
    let d = fiddle_raw(s);
    s = mth_hash(s, zoom);
    let e = fiddle_raw(s);
    s = mth_hash(s, zoom);
    let f = fiddle_raw(s);
    [d, e, f]
}

pub fn fiddled_distance(
    zoom: i64,
    bx: i32,
    by: i32,
    bz: i32,
    fx: f64,
    fy: f64,
    fz: f64,
) -> f64 {
    let [d, e, f] = fiddled_offsets(zoom, bx, by, bz);
    let sq = |v: f64| v * v;
    sq(fz + f) + sq(fy + e) + sq(fx + d)
}

/// Direct `BiomeManager.getBiome` quart selector (zero thread-local / memcpy overhead).
#[inline]
pub fn fiddled_biome_quart_fast(zoom: i64, x: i32, y: i32, z: i32) -> (i32, i32, i32) {
    let (x, y, z) = (x - 2, y - 2, z - 2);
    let (bx, by, bz) = (x >> 2, y >> 2, z >> 2);
    let (fx, fy, fz) = (
        (x & 3) as f64 / 4.0,
        (y & 3) as f64 / 4.0,
        (z & 3) as f64 / 4.0,
    );
    let mut best = (0usize, f64::INFINITY);
    for i in 0..8usize {
        let (px, py, pz) = ((i & 4) == 0, (i & 2) == 0, (i & 1) == 0);
        let (qx, qy, qz) = (
            if px { bx } else { bx + 1 },
            if py { by } else { by + 1 },
            if pz { bz } else { bz + 1 },
        );
        let (ox, oy, oz) = (
            if px { fx } else { fx - 1.0 },
            if py { fy } else { fy - 1.0 },
            if pz { fz } else { fz - 1.0 },
        );
        let d = fiddled_distance(zoom, qx, qy, qz, ox, oy, oz);
        if d < best.1 {
            best = (i, d);
        }
    }
    let i = best.0;
    let (px, py, pz) = ((i & 4) == 0, (i & 2) == 0, (i & 1) == 0);
    (
        bx + i32::from(!px),
        by + i32::from(!py),
        bz + i32::from(!pz),
    )
}
