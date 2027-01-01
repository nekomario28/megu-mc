// SPDX-License-Identifier: LGPL-3.0-or-later

//! Precomputed per-column `Beardifier` lookup table (rigids + junctions).
//!
//! `Beardifier::compute` is queried 3–4× per block across heightmap, surface
//! material scan, section fill, and carvers. Iterating each rigid/junction
//! over only its clamped horizontal chunk footprint and tightening the exact
//! spherical support for `Bury`/`Encapsulate` precomputes each active column's
//! exact `f64` sum in vanilla's rigid-then-junction summation order, turning
//! `compute_beardifier_planned` into an O(1) table load with bit-exact
//! IEEE-754 parity and zero runtime `sqrt`/kernel/junction loops.

use super::{
    BeardAdjustment, BeardChunkData, Beardifier, beard_burying_value,
    beard_contribution_with_kernel, beard_kernel, compute_beardifier, rigid_y_bounds,
};

/// Maximum per-column Y span cached in the flat value slab. Real Minecraft
/// structures sit well inside world height (384); synthetic tests with huge
/// spans fall back cleanly to `compute_beardifier`.
const MAX_COL_SPAN: i64 = 512;

/// The column-independent half of one rigid's evaluation.
#[derive(Clone, Copy)]
struct BeardRigidAux {
    adjustment: BeardAdjustment,
    ground: i32,
    min_x: i32,
    max_x: i32,
    min_y: i32,
    max_y: i32,
    min_z: i32,
    max_z: i32,
    y_lo: i32,
    y_hi: i32,
    lx0: usize,
    lx1: usize,
    lz0: usize,
    lz1: usize,
}

/// `Beardifier.compute` precomputed per chunk column for both rigids and
/// junctions, preserving exact vanilla IEEE-754 addition order.
pub struct BeardPlan {
    origin_x: i32,
    origin_z: i32,
    /// Chunk-wide inclusive Y bounds of all rigids + junctions; outside this
    /// band the beardifier contribution is identically `+0.0`.
    y_lo: i32,
    y_hi: i32,
    /// Per-column `(col_y_lo, col_y_hi, offset)` indexed by `(z & 15) * 16 + (x & 15)`.
    /// Empty columns have `col_y_lo = i32::MAX, col_y_hi = i32::MIN`.
    /// Overflow columns (`span > MAX_COL_SPAN`) have `offset = u32::MAX`.
    col_meta: [(i32, i32, u32); 256],
    /// Contiguous flat slab of exact `f64` beardifier densities.
    vals: Box<[f64]>,
}

impl BeardPlan {
    pub(super) fn build(data: &BeardChunkData, cx: i32, cz: i32) -> Self {
        let origin_x = cx * 16;
        let origin_z = cz * 16;
        let (y_lo, y_hi) = data.y_bounds();
        let mut col_meta = [(i32::MAX, i32::MIN, 0u32); 256];
        if data.is_empty() || y_lo > y_hi {
            return Self {
                origin_x,
                origin_z,
                y_lo,
                y_hi,
                col_meta,
                vals: Box::new([]),
            };
        }

        // Filter rigids to those whose horizontal support intersects this chunk
        // and clamp their `[lx0..=lx1] × [lz0..=lz1]` footprint.
        let mut rigids: Vec<BeardRigidAux> = Vec::with_capacity(data.rigids.len());
        for r in &data.rigids {
            let reach = match r.adjustment {
                BeardAdjustment::None => continue,
                BeardAdjustment::Bury => 5,
                BeardAdjustment::BeardThin
                | BeardAdjustment::BeardBox
                | BeardAdjustment::Encapsulate => 11,
            };
            let Some((ry_lo, ry_hi)) = rigid_y_bounds(r) else {
                continue;
            };
            if ry_lo > ry_hi {
                continue;
            }
            let x0 = (r.min[0] - reach).max(origin_x);
            let x1 = (r.max[0] + reach).min(origin_x + 15);
            let z0 = (r.min[2] - reach).max(origin_z);
            let z1 = (r.max[2] + reach).min(origin_z + 15);
            if x0 > x1 || z0 > z1 {
                continue;
            }
            rigids.push(BeardRigidAux {
                adjustment: r.adjustment,
                ground: r.min[1] + r.ground_level_delta,
                min_x: r.min[0],
                max_x: r.max[0],
                min_y: r.min[1],
                max_y: r.max[1],
                min_z: r.min[2],
                max_z: r.max[2],
                y_lo: ry_lo,
                y_hi: ry_hi,
                lx0: (x0 - origin_x) as usize,
                lx1: (x1 - origin_x) as usize,
                lz0: (z0 - origin_z) as usize,
                lz1: (z1 - origin_z) as usize,
            });
        }

        // Filter junctions to those whose `q, s ∈ [-12, 11]` footprint intersects this chunk.
        let mut junctions: Vec<(i32, i32, i32, usize, usize, usize, usize)> =
            Vec::with_capacity(data.junctions.len());
        for j in &data.junctions {
            let x0 = (j.source_x - 12).max(origin_x);
            let x1 = (j.source_x + 11).min(origin_x + 15);
            let z0 = (j.source_z - 12).max(origin_z);
            let z1 = (j.source_z + 11).min(origin_z + 15);
            if x0 > x1 || z0 > z1 {
                continue;
            }
            junctions.push((
                j.source_x,
                j.source_ground_y,
                j.source_z,
                (x0 - origin_x) as usize,
                (x1 - origin_x) as usize,
                (z0 - origin_z) as usize,
                (z1 - origin_z) as usize,
            ));
        }

        if rigids.is_empty() && junctions.is_empty() {
            return Self {
                origin_x,
                origin_z,
                y_lo: i32::MAX,
                y_hi: i32::MIN,
                col_meta,
                vals: Box::new([]),
            };
        }

        // Pass 1: compute tight per-column `[col_y_lo, col_y_hi]` over only touched columns.
        for a in &rigids {
            for lz in a.lz0..=a.lz1 {
                let z = origin_z + lz as i32;
                let dz = (a.min_z - z).max(z - a.max_z).max(0);
                let row = lz * 16;
                for lx in a.lx0..=a.lx1 {
                    let x = origin_x + lx as i32;
                    let dx = (a.min_x - x).max(x - a.max_x).max(0);
                    let (lo, hi) = match a.adjustment {
                        BeardAdjustment::Bury => {
                            let d2 = dx * dx + dz * dz;
                            if d2 >= 36 {
                                continue;
                            }
                            let max_dy = ((144 - 4 * d2 - 1) as f64).sqrt().floor() as i32;
                            ((a.ground - max_dy).max(a.y_lo), (a.ground + max_dy).min(a.y_hi))
                        }
                        BeardAdjustment::Encapsulate => {
                            let d2 = dx * dx + dz * dz;
                            if d2 >= 144 {
                                continue;
                            }
                            let max_b = ((144 - d2 - 1) as f64).sqrt().floor() as i32;
                            ((a.min_y - max_b).max(a.y_lo), (a.max_y + max_b).min(a.y_hi))
                        }
                        BeardAdjustment::BeardThin | BeardAdjustment::BeardBox => (a.y_lo, a.y_hi),
                        BeardAdjustment::None => continue,
                    };
                    if lo <= hi {
                        let m = &mut col_meta[row + lx];
                        m.0 = m.0.min(lo);
                        m.1 = m.1.max(hi);
                    }
                }
            }
        }
        for &(_, jy, _, lx0, lx1, lz0, lz1) in &junctions {
            let jlo = jy - 12;
            let jhi = jy + 11;
            for lz in lz0..=lz1 {
                let row = lz * 16;
                for lx in lx0..=lx1 {
                    let m = &mut col_meta[row + lx];
                    m.0 = m.0.min(jlo);
                    m.1 = m.1.max(jhi);
                }
            }
        }

        // Assign contiguous offsets once for all non-empty columns.
        let mut total_len = 0usize;
        for m in &mut col_meta {
            if m.0 > m.1 {
                continue;
            }
            let span = i64::from(m.1) - i64::from(m.0);
            if span > MAX_COL_SPAN {
                m.2 = u32::MAX;
                continue;
            }
            let Ok(off) = u32::try_from(total_len) else {
                m.2 = u32::MAX;
                continue;
            };
            m.2 = off;
            total_len += (span + 1) as usize;
        }

        let mut vals = vec![0.0f64; total_len].into_boxed_slice();
        let kernel_table = beard_kernel();

        // Pass 2: accumulate rigids in ascending `data.rigids` order, then junctions in
        // ascending `data.junctions` order so every `vals[off + (y - clo)]` sees the
        // exact same IEEE-754 summation sequence as `compute_beardifier`.
        for a in &rigids {
            match a.adjustment {
                BeardAdjustment::None => {}
                BeardAdjustment::Bury => {
                    for lz in a.lz0..=a.lz1 {
                        let z = origin_z + lz as i32;
                        let dz = (a.min_z - z).max(z - a.max_z).max(0);
                        let fdz = f64::from(dz);
                        let dz2 = dz * dz;
                        let row = lz * 16;
                        for lx in a.lx0..=a.lx1 {
                            let (clo, _, off) = col_meta[row + lx];
                            if off == u32::MAX || clo == i32::MAX {
                                continue;
                            }
                            let x = origin_x + lx as i32;
                            let dx = (a.min_x - x).max(x - a.max_x).max(0);
                            let d2 = dx * dx + dz2;
                            if d2 >= 36 {
                                continue;
                            }
                            let max_dy = ((144 - 4 * d2 - 1) as f64).sqrt().floor() as i32;
                            let lo = (a.ground - max_dy).max(a.y_lo);
                            let hi = (a.ground + max_dy).min(a.y_hi);
                            let fdx = f64::from(dx);
                            let base = off as usize;
                            for y in lo..=hi {
                                let dy = y - a.ground;
                                vals[base + (y - clo) as usize] +=
                                    beard_burying_value(fdx, f64::from(dy) / 2.0, fdz);
                            }
                        }
                    }
                }
                BeardAdjustment::BeardThin => {
                    for lz in a.lz0..=a.lz1 {
                        let z = origin_z + lz as i32;
                        let dz = (a.min_z - z).max(z - a.max_z).max(0);
                        let row = lz * 16;
                        for lx in a.lx0..=a.lx1 {
                            let (clo, _, off) = col_meta[row + lx];
                            if off == u32::MAX || clo == i32::MAX {
                                continue;
                            }
                            let x = origin_x + lx as i32;
                            let dx = (a.min_x - x).max(x - a.max_x).max(0);
                            let base = off as usize;
                            for y in a.y_lo..=a.y_hi {
                                let dy = y - a.ground;
                                vals[base + (y - clo) as usize] +=
                                    beard_contribution_with_kernel(kernel_table, dx, dy, dz, dy)
                                        * 0.8;
                            }
                        }
                    }
                }
                BeardAdjustment::BeardBox => {
                    for lz in a.lz0..=a.lz1 {
                        let z = origin_z + lz as i32;
                        let dz = (a.min_z - z).max(z - a.max_z).max(0);
                        let row = lz * 16;
                        for lx in a.lx0..=a.lx1 {
                            let (clo, _, off) = col_meta[row + lx];
                            if off == u32::MAX || clo == i32::MAX {
                                continue;
                            }
                            let x = origin_x + lx as i32;
                            let dx = (a.min_x - x).max(x - a.max_x).max(0);
                            let base = off as usize;
                            for y in a.y_lo..=a.y_hi {
                                let dy = y - a.ground;
                                let boxed = (a.ground - y).max(y - a.max_y).max(0);
                                vals[base + (y - clo) as usize] +=
                                    beard_contribution_with_kernel(kernel_table, dx, boxed, dz, dy)
                                        * 0.8;
                            }
                        }
                    }
                }
                BeardAdjustment::Encapsulate => {
                    for lz in a.lz0..=a.lz1 {
                        let z = origin_z + lz as i32;
                        let dz = (a.min_z - z).max(z - a.max_z).max(0);
                        let hdz = f64::from(dz) / 2.0;
                        let dz2 = dz * dz;
                        let row = lz * 16;
                        for lx in a.lx0..=a.lx1 {
                            let (clo, _, off) = col_meta[row + lx];
                            if off == u32::MAX || clo == i32::MAX {
                                continue;
                            }
                            let x = origin_x + lx as i32;
                            let dx = (a.min_x - x).max(x - a.max_x).max(0);
                            let d2 = dx * dx + dz2;
                            if d2 >= 144 {
                                continue;
                            }
                            let max_b = ((144 - d2 - 1) as f64).sqrt().floor() as i32;
                            let lo = (a.min_y - max_b).max(a.y_lo);
                            let hi = (a.max_y + max_b).min(a.y_hi);
                            let hdx = f64::from(dx) / 2.0;
                            let base = off as usize;
                            for y in lo..=hi {
                                let boxed = (a.min_y - y).max(y - a.max_y).max(0);
                                vals[base + (y - clo) as usize] +=
                                    beard_burying_value(hdx, f64::from(boxed) / 2.0, hdz) * 0.8;
                            }
                        }
                    }
                }
            }
        }

        for &(jx, jy, jz, lx0, lx1, lz0, lz1) in &junctions {
            let jlo = jy - 12;
            let jhi = jy + 11;
            for lz in lz0..=lz1 {
                let s = (origin_z + lz as i32) - jz;
                let row = lz * 16;
                for lx in lx0..=lx1 {
                    let (clo, _, off) = col_meta[row + lx];
                    if off == u32::MAX || clo == i32::MAX {
                        continue;
                    }
                    let q = (origin_x + lx as i32) - jx;
                    let base = off as usize;
                    for y in jlo..=jhi {
                        let r = y - jy;
                        vals[base + (y - clo) as usize] +=
                            beard_contribution_with_kernel(kernel_table, q, r, s, r) * 0.4;
                    }
                }
            }
        }

        Self {
            origin_x,
            origin_z,
            y_lo,
            y_hi,
            col_meta,
            vals,
        }
    }
}

/// [`compute_beardifier`] through the chunk's precomputed [`BeardPlan`]: O(1)
/// table load, bit-for-bit identical to `compute_beardifier`.
#[inline]
pub fn compute_beardifier_planned(beard: &Beardifier, x: i32, y: i32, z: i32) -> f64 {
    let plan = &beard.plan;
    if y < plan.y_lo || y > plan.y_hi {
        return 0.0;
    }
    let lx = x.wrapping_sub(plan.origin_x);
    let lz = z.wrapping_sub(plan.origin_z);
    if (lx as u32) >= 16 || (lz as u32) >= 16 {
        return compute_beardifier(&beard.data, x, y, z);
    }
    let (clo, chi, off) = plan.col_meta[(lz * 16 + lx) as usize];
    if y < clo || y > chi {
        return 0.0;
    }
    if off == u32::MAX {
        return compute_beardifier(&beard.data, x, y, z);
    }
    plan.vals[off as usize + (y - clo) as usize]
}
