// SPDX-License-Identifier: LGPL-3.0-or-later
//! Portable safe 4-lane density evaluators (`run4_portable`, `run4y_portable`,
//! `trilinear_x4_portable`) and lock-free per-chunk aquifer uniformity cache helpers.
//! Zero `unsafe`; preserves exact scalar IEEE-754 op order (no FMA) so Core 2 Duo /
//! pre-AVX2 x86_64 and ARM64 share one grid corner lookup and auto-vectorize to SSE2/NEON.

use super::*;
use std::sync::atomic::Ordering;

pub(super) fn df4_force_portable() -> bool {
    matches!(env_str!("MEGU_DF4").as_deref(), Some("portable"))
}

#[inline]
pub(super) fn pack_aq_uniform(u: AqSecUniform) -> u64 {
    match u {
        AqSecUniform::Unknown => 0,
        AqSecUniform::Mixed => 1u64 << 56,
        AqSecUniform::MixedMaxY(y) => (2u64 << 56) | (y as u32 as u64),
        AqSecUniform::Uniform((y, kind)) => {
            (3u64 << 56) | ((kind as u64) << 32) | (y as u32 as u64)
        }
    }
}

#[inline]
pub(super) fn unpack_aq_uniform(raw: u64) -> AqSecUniform {
    match raw >> 56 {
        0 => AqSecUniform::Unknown,
        2 => AqSecUniform::MixedMaxY(raw as u32 as i32),
        3 => AqSecUniform::Uniform((raw as u32 as i32, ((raw >> 32) & 0xFF) as u8)),
        _ => AqSecUniform::Mixed,
    }
}

impl Gen {
    /// Cached per-chunk lookup for both halves of section `(cx, sy, cz)`.
    /// Shared across `fill_water_heights`, `build_surface_mats`, and `base_section_rows_arc`.
    #[inline]
    pub(super) fn aq_section_uniform_halves_cached(
        &mut self,
        cc: &ChunkCols,
        cx: i32,
        sy: i32,
        cz: i32,
    ) -> [AqSecUniform; 2] {
        let rel = sy - self.min_y;
        if rel >= 0 && (rel & 15) == 0 {
            let si = (rel >> 4) as usize;
            let hi0 = si << 1;
            if hi0 + 1 < cc.mats.aq_uniform.len() {
                let r0 = cc.mats.aq_uniform[hi0].load(Ordering::Relaxed);
                let r1 = cc.mats.aq_uniform[hi0 + 1].load(Ordering::Relaxed);
                if r0 != 0 && r1 != 0 {
                    return [unpack_aq_uniform(r0), unpack_aq_uniform(r1)];
                }
                let res = self.aq_section_uniform_halves(cx, sy, cz);
                cc.mats.aq_uniform[hi0].store(pack_aq_uniform(res[0]), Ordering::Relaxed);
                cc.mats.aq_uniform[hi0 + 1].store(pack_aq_uniform(res[1]), Ordering::Relaxed);
                return res;
            }
        }
        self.aq_section_uniform_halves(cx, sy, cz)
    }

    #[inline]
    pub(super) fn aq_section_uniform_half_cached(
        &mut self,
        cc: &ChunkCols,
        cx: i32,
        sec_y: i32,
        cz: i32,
        half: usize,
    ) -> AqSecUniform {
        let rel = sec_y - self.min_y;
        if rel >= 0 && (rel & 15) == 0 {
            let si = (rel >> 4) as usize;
            let hi = (si << 1) | (half & 1);
            if hi < cc.mats.aq_uniform.len() {
                let raw = cc.mats.aq_uniform[hi].load(Ordering::Relaxed);
                if raw != 0 {
                    return unpack_aq_uniform(raw);
                }
                let res = self.aq_section_uniform_halves(cx, sec_y, cz);
                let hi0 = si << 1;
                cc.mats.aq_uniform[hi0].store(pack_aq_uniform(res[0]), Ordering::Relaxed);
                cc.mats.aq_uniform[hi0 + 1].store(pack_aq_uniform(res[1]), Ordering::Relaxed);
                return res[half & 1];
            }
        }
        self.aq_section_uniform_halves(cx, sec_y, cz)[half & 1]
    }

    /// Lock-free uniform-half-section fast path for `WorldCarver.carveBlock`:
    /// returns `Some(0)` when the 8-block half-section containing `(x, y, z)` is
    /// guaranteed air (`y >= -53`, inside `(cx, cz)`), allowing the carver to
    /// skip `aq_state_fast` and defer `aq_sched` lazily. When `y >= -52` and the
    /// half-section is uniform water/lava, returns `Some(state)` while setting
    /// `self.aq_sched = self.aq_near2_diff_le44(x, y, z)` with zero barrier/level
    /// evaluation. Returns `None` when the full `carve_state_fast` must run.
    #[inline]
    pub fn carve_state_try_uniform(
        &mut self,
        cc: &ChunkCols,
        cx: i32,
        cz: i32,
        x: i32,
        y: i32,
        z: i32,
    ) -> Option<u32> {
        let water_st = self.aq.as_ref()?.water;
        if y < -53 || y < self.min_y || (x >> 4) != cx || (z >> 4) != cz {
            return None;
        }
        let sec_y = y & !15;
        if sec_y + 15 >= self.min_y + self.height {
            return None;
        }
        let half = ((y & 15) >> 3) as usize;
        match self.aq_section_uniform_half_cached(cc, cx, sec_y, cz, half) {
            AqSecUniform::Uniform((lvl_y, lvl_kind)) => {
                let blk = Gen::lvl_block(lvl_y, lvl_kind, y);
                if blk == 0 {
                    Some(0)
                } else if y >= -52 {
                    self.aq_sched = self.aq_near2_diff_le44(x, y, z);
                    Some(if blk == 1 { water_st } else { self.lava_st })
                } else {
                    None
                }
            }
            AqSecUniform::MixedMaxY(max_lvl_y) if y >= max_lvl_y.saturating_add(5) => Some(0),
            _ => None,
        }
    }

    /// Replay a deferred uniform-air `aq_state_fast` solely to materialize the
    /// exact `self.aq_sched` flag when a subsequent fluid write observes it.
    #[inline]
    pub fn flush_carve_aq_sched(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        aq_trace: bool,
        m3_read: bool,
    ) {
        let _ = self.aq_state_fast(x, y, z, 0.0, aq_trace, m3_read);
    }
}

/// Safe portable 4-lane trilinear interpolation sharing one 8-corner fetch across `x..x+4`.
#[inline]
pub(super) fn trilinear_x4_portable(
    cells: &[f64],
    columns: &ChunkCols,
    x: i32,
    y: i32,
    z: i32,
) -> Option<[f64; DF4]> {
    let (ny, min_y) = (columns.ny, columns.min_y);
    let (cell_w, cell_h) = (columns.cell_w, columns.cell_h);
    let lx0 = x & 15;
    if cell_w < DF4 as i32 || 16 % cell_w != 0 || lx0 % cell_w + DF4 as i32 > cell_w {
        return None;
    }
    let (nx, xi, zi, fz, fx) = if cell_w == 4 {
        let lz = (z & 15) as usize;
        (
            5usize,
            (lx0 >> 2) as usize,
            lz >> 2,
            (lz & 3) as f64 * 0.25,
            [0.0, 0.25, 0.5, 0.75],
        )
    } else if cell_w == 8 {
        let lz = (z & 15) as usize;
        let base = (lx0 & 7) as f64 * 0.125;
        (
            3usize,
            (lx0 >> 3) as usize,
            lz >> 3,
            (lz & 7) as f64 * 0.125,
            [base, base + 0.125, base + 0.25, base + 0.375],
        )
    } else {
        let nx = (16 / cell_w + 1) as usize;
        let width = f64::from(cell_w);
        let lx = lx0 as f64;
        let lz = (z & 15) as f64;
        let xi = (lx / width).floor().min((nx - 2) as f64) as usize;
        let zi = (lz / width).floor().min((nx - 2) as f64) as usize;
        let fx = std::array::from_fn(|k| (lx0 + k as i32) as f64 / width - xi as f64);
        (nx, xi, zi, lz / width - zi as f64, fx)
    };
    let (yi, fy) = if cell_h == 8 && y >= min_y {
        let ly = (y - min_y) as usize;
        let yi = (ly >> 3).min(ny - 2);
        (yi, (ly - (yi << 3)) as f64 * 0.125)
    } else if cell_h == 4 && y >= min_y {
        let ly = (y - min_y) as usize;
        let yi = (ly >> 2).min(ny - 2);
        (yi, (ly - (yi << 2)) as f64 * 0.25)
    } else {
        let height = f64::from(cell_h);
        let ly = (y - min_y) as f64;
        let yi = (ly / height).floor().min((ny - 2) as f64) as usize;
        (yi, ly / height - yi as f64)
    };
    let b00 = (zi * nx + xi) * ny + yi;
    let b10 = (zi * nx + xi + 1) * ny + yi;
    let b01 = ((zi + 1) * nx + xi) * ny + yi;
    let b11 = ((zi + 1) * nx + xi + 1) * ny + yi;
    let c000 = cells[b00];
    let c010 = cells[b00 + 1];
    let c100 = cells[b10];
    let c110 = cells[b10 + 1];
    let c001 = cells[b01];
    let c011 = cells[b01 + 1];
    let c101 = cells[b11];
    let c111 = cells[b11 + 1];
    let d0 = c100 - c000;
    let d1 = c110 - c010;
    let d2 = c101 - c001;
    let d3 = c111 - c011;
    let mut out = [0.0f64; DF4];
    for k in 0..DF4 {
        let a = fx[k];
        let l0 = c000 + a * d0;
        let l1 = c010 + a * d1;
        let l2 = c001 + a * d2;
        let l3 = c011 + a * d3;
        let m0 = l0 + fy * (l1 - l0);
        let m1 = l2 + fy * (l3 - l2);
        out[k] = m0 + fz * (m1 - m0);
    }
    Some(out)
}

#[inline(always)]
fn eval_pure_slice_4(
    ops: &[Op],
    st: &mut [[f64; DF4]; DF4_SLOTS],
    locals: &[[f64; DF4]; DF_LOCAL_SLOTS],
    yv: [f64; DF4],
    mut psp: usize,
) -> [f64; DF4] {
    for &pop in ops {
        match pop {
            Op::Push(v) => {
                st[psp] = [v; DF4];
                psp += 1;
            }
            Op::Add => {
                let b = st[psp - 1];
                let a = st[psp - 2];
                psp -= 1;
                st[psp - 1] = std::array::from_fn(|k| a[k] + b[k]);
            }
            Op::Sub => {
                let b = st[psp - 1];
                let a = st[psp - 2];
                psp -= 1;
                st[psp - 1] = std::array::from_fn(|k| a[k] - b[k]);
            }
            Op::Mul => {
                let b = st[psp - 1];
                let a = st[psp - 2];
                psp -= 1;
                st[psp - 1] = std::array::from_fn(|k| a[k] * b[k]);
            }
            Op::Div => {
                let b = st[psp - 1];
                let a = st[psp - 2];
                psp -= 1;
                st[psp - 1] = std::array::from_fn(|k| a[k] / b[k]);
            }
            Op::Min => {
                let b = st[psp - 1];
                let a = st[psp - 2];
                psp -= 1;
                st[psp - 1] = std::array::from_fn(|k| df_min(a[k], b[k]));
            }
            Op::Max => {
                let b = st[psp - 1];
                let a = st[psp - 2];
                psp -= 1;
                st[psp - 1] = std::array::from_fn(|k| df_max(a[k], b[k]));
            }
            Op::Neg => {
                let a = st[psp - 1];
                st[psp - 1] = std::array::from_fn(|k| -a[k]);
            }
            Op::Abs => {
                let a = st[psp - 1];
                st[psp - 1] = std::array::from_fn(|k| a[k].abs());
            }
            Op::Sq => {
                let a = st[psp - 1];
                st[psp - 1] = std::array::from_fn(|k| a[k] * a[k]);
            }
            Op::Cube => {
                let a = st[psp - 1];
                st[psp - 1] = std::array::from_fn(|k| a[k] * a[k] * a[k]);
            }
            Op::HNeg => {
                let a = st[psp - 1];
                st[psp - 1] = std::array::from_fn(|k| if a[k] > 0.0 { a[k] } else { a[k] * 0.5 });
            }
            Op::QNeg => {
                let a = st[psp - 1];
                st[psp - 1] = std::array::from_fn(|k| if a[k] > 0.0 { a[k] } else { a[k] * 0.25 });
            }
            Op::Squeeze => {
                let a = st[psp - 1];
                st[psp - 1] = std::array::from_fn(|k| {
                    let v = a[k].clamp(-1.0, 1.0);
                    v * 0.5 - v * v * v / 24.0
                });
            }
            Op::Clamp { lo, hi } => {
                let a = st[psp - 1];
                st[psp - 1] = std::array::from_fn(|k| a[k].clamp(lo, hi));
            }
            Op::Lerp => {
                let s = st[psp - 1];
                let f = st[psp - 2];
                let a = st[psp - 3];
                psp -= 2;
                st[psp - 1] = std::array::from_fn(|k| f[k] + a[k] * (s[k] - f[k]));
            }
            Op::AddC(c) => {
                let a = st[psp - 1];
                st[psp - 1] = std::array::from_fn(|k| a[k] + c);
            }
            Op::MulC(c) => {
                let a = st[psp - 1];
                st[psp - 1] = std::array::from_fn(|k| a[k] * c);
            }
            Op::MinC(c) => {
                let a = st[psp - 1];
                st[psp - 1] = std::array::from_fn(|k| df_min(a[k], c));
            }
            Op::MaxC(c) => {
                let a = st[psp - 1];
                st[psp - 1] = std::array::from_fn(|k| df_max(a[k], c));
            }
            Op::Grad { fc, fv, tc, tv } => {
                let denom = tc - fc;
                let span = tv - fv;
                st[psp] = std::array::from_fn(|k| fv + ((yv[k] - fc) / denom).clamp(0.0, 1.0) * span);
                psp += 1;
            }
            Op::LoadLocal(slot) => {
                st[psp] = locals[slot as usize];
                psp += 1;
            }
            Op::Drop => psp -= 1,
            _ => {}
        }
    }
    st[psp - 1]
}

#[expect(clippy::too_many_arguments)]
fn finish4_portable_from(
    prog: &DfProg,
    g: &Gen,
    cc: Option<&ChunkCols>,
    x: i32,
    y: i32,
    z: i32,
    st: &[[f64; DF4]; DF4_SLOTS],
    locals: &[[f64; DF4]; DF_LOCAL_SLOTS],
    sp: usize,
    taken: [bool; DF4],
    fall_pc: usize,
    taken_pc: usize,
) -> [f64; DF4] {
    let mut out = [0.0f64; DF4];
    let mut sst = [0.0f64; DF4_SLOTS];
    let mut slocals = [0.0f64; DF_LOCAL_SLOTS];
    for k in 0..DF4 {
        for s in 0..sp {
            sst[s] = st[s][k];
        }
        for l in 0..DF_LOCAL_SLOTS {
            slocals[l] = locals[l][k];
        }
        let start_pc = if taken[k] { taken_pc } else { fall_pc };
        out[k] = df_run_from(
            &prog.ops,
            g,
            cc,
            x + k as i32,
            y,
            z,
            &mut sst[..prog.slots],
            &mut [],
            None,
            &mut slocals,
            sp,
            start_pc,
        );
    }
    out
}

/// Safe portable 4-lane `DfProg` evaluator over consecutive columns `x..x+4`.
pub(super) fn run4_portable(
    prog: &DfProg,
    g: &Gen,
    cc: Option<&ChunkCols>,
    x: i32,
    y: i32,
    z: i32,
) -> Option<[f64; DF4]> {
    let mut st = [[0.0f64; DF4]; DF4_SLOTS];
    let mut locals = [[0.0f64; DF4]; DF_LOCAL_SLOTS];
    let lane_x = [x as f64, (x + 1) as f64, (x + 2) as f64, (x + 3) as f64];
    let yv = [y as f64; DF4];
    let mut sp = 0usize;
    let mut pc = 0usize;
    loop {
        match prog.ops[pc] {
            Op::Push(v) => {
                st[sp] = [v; DF4];
                sp += 1;
                pc += 1;
            }
            Op::Add => {
                let (a, b) = (st[sp - 2], st[sp - 1]);
                sp -= 1;
                st[sp - 1] = std::array::from_fn(|k| a[k] + b[k]);
                pc += 1;
            }
            Op::Sub => {
                let (a, b) = (st[sp - 2], st[sp - 1]);
                sp -= 1;
                st[sp - 1] = std::array::from_fn(|k| a[k] - b[k]);
                pc += 1;
            }
            Op::Mul => {
                let (a, b) = (st[sp - 2], st[sp - 1]);
                sp -= 1;
                st[sp - 1] = std::array::from_fn(|k| a[k] * b[k]);
                pc += 1;
            }
            Op::Div => {
                let (a, b) = (st[sp - 2], st[sp - 1]);
                sp -= 1;
                st[sp - 1] = std::array::from_fn(|k| a[k] / b[k]);
                pc += 1;
            }
            Op::Min => {
                let (a, b) = (st[sp - 2], st[sp - 1]);
                sp -= 1;
                st[sp - 1] = std::array::from_fn(|k| df_min(a[k], b[k]));
                pc += 1;
            }
            Op::Max => {
                let (a, b) = (st[sp - 2], st[sp - 1]);
                sp -= 1;
                st[sp - 1] = std::array::from_fn(|k| df_max(a[k], b[k]));
                pc += 1;
            }
            Op::Neg => {
                let a = st[sp - 1];
                st[sp - 1] = std::array::from_fn(|k| -a[k]);
                pc += 1;
            }
            Op::Abs => {
                let a = st[sp - 1];
                st[sp - 1] = std::array::from_fn(|k| a[k].abs());
                pc += 1;
            }
            Op::Sq => {
                let a = st[sp - 1];
                st[sp - 1] = std::array::from_fn(|k| a[k] * a[k]);
                pc += 1;
            }
            Op::Cube => {
                let a = st[sp - 1];
                st[sp - 1] = std::array::from_fn(|k| a[k] * a[k] * a[k]);
                pc += 1;
            }
            Op::HNeg => {
                let a = st[sp - 1];
                st[sp - 1] = std::array::from_fn(|k| if a[k] > 0.0 { a[k] } else { a[k] * 0.5 });
                pc += 1;
            }
            Op::QNeg => {
                let a = st[sp - 1];
                st[sp - 1] = std::array::from_fn(|k| if a[k] > 0.0 { a[k] } else { a[k] * 0.25 });
                pc += 1;
            }
            Op::Squeeze => {
                let a = st[sp - 1];
                st[sp - 1] = std::array::from_fn(|k| {
                    let v = a[k].clamp(-1.0, 1.0);
                    v * 0.5 - v * v * v / 24.0
                });
                pc += 1;
            }
            Op::Clamp { lo, hi } => {
                let a = st[sp - 1];
                st[sp - 1] = std::array::from_fn(|k| a[k].clamp(lo, hi));
                pc += 1;
            }
            Op::Lerp => {
                let (a, f, s) = (st[sp - 3], st[sp - 2], st[sp - 1]);
                sp -= 2;
                st[sp - 1] = std::array::from_fn(|k| f[k] + a[k] * (s[k] - f[k]));
                pc += 1;
            }
            Op::AddC(c) => {
                let a = st[sp - 1];
                st[sp - 1] = std::array::from_fn(|k| a[k] + c);
                pc += 1;
            }
            Op::MulC(c) => {
                let a = st[sp - 1];
                st[sp - 1] = std::array::from_fn(|k| a[k] * c);
                pc += 1;
            }
            Op::MinC(c) => {
                let a = st[sp - 1];
                st[sp - 1] = std::array::from_fn(|k| df_min(a[k], c));
                pc += 1;
            }
            Op::MaxC(c) => {
                let a = st[sp - 1];
                st[sp - 1] = std::array::from_fn(|k| df_max(a[k], c));
                pc += 1;
            }
            Op::Grad { fc, fv, tc, tv } => {
                let t = ((y as f64) - fc) / (tc - fc);
                let v = fv + t.clamp(0.0, 1.0) * (tv - fv);
                st[sp] = [v; DF4];
                sp += 1;
                pc += 1;
            }
            Op::Noise { ni, xzs, ys } => {
                let (xs, ysv, zs) = (st[sp - 3], st[sp - 2], st[sp - 1]);
                sp -= 2;
                let nx = std::array::from_fn(|k| lane_x[k] * xzs + xs[k]);
                let ny = std::array::from_fn(|k| y as f64 * ys + ysv[k]);
                let nz = std::array::from_fn(|k| z as f64 * xzs + zs[k]);
                st[sp - 1] = g.noises[ni as usize].get_4(nx, ny, nz);
                pc += 1;
            }
            Op::ShiftA(ni) => {
                let nx = std::array::from_fn(|k| lane_x[k] * 0.25);
                let r = g.noises[ni as usize].get_4(nx, [0.0; DF4], [z as f64 * 0.25; DF4]);
                st[sp] = r.map(|v| v * 4.0);
                sp += 1;
                pc += 1;
            }
            Op::ShiftB(ni) => {
                let ny = std::array::from_fn(|k| lane_x[k] * 0.25);
                let r = g.noises[ni as usize].get_4([z as f64 * 0.25; DF4], ny, [0.0; DF4]);
                st[sp] = r.map(|v| v * 4.0);
                sp += 1;
                pc += 1;
            }
            Op::Weird { ni, mapper } => {
                let rin = st[sp - 1];
                let rarity: [f64; DF4] = std::array::from_fn(|k| mapper.rarity(rin[k]));
                let nx = std::array::from_fn(|k| lane_x[k] / rarity[k]);
                let ny = std::array::from_fn(|k| y as f64 / rarity[k]);
                let nz = std::array::from_fn(|k| z as f64 / rarity[k]);
                let nv = g.noises[ni as usize].get_4(nx, ny, nz);
                st[sp - 1] = std::array::from_fn(|k| rarity[k] * nv[k].abs());
                pc += 1;
            }
            Op::Beardifier => {
                let beard = cc
                    .filter(|c| !c.beard_disjoint_y(y, y))
                    .and_then(|c| c.beard.as_deref())
                    .filter(|b| !b.is_empty());
                st[sp] = match beard {
                    None => [0.0; DF4],
                    Some(b) => std::array::from_fn(|k| compute_beardifier_planned(b, x + k as i32, y, z)),
                };
                sp += 1;
                pc += 1;
            }
            Op::Interp { slot, join } => {
                let cells = cc
                    .and_then(|c| c.grids.get(slot as usize))
                    .and_then(|g| g.as_deref());
                match (cells, cc) {
                    (Some(cells), Some(columns)) => {
                        st[sp] = trilinear_x4_portable(cells, columns, x, y, z).unwrap_or_else(|| {
                            std::array::from_fn(|k| trilinear(cells, columns, x + k as i32, y, z))
                        });
                        sp += 1;
                        pc = join as usize;
                    }
                    _ => pc += 1,
                }
            }
            Op::Call(id) => {
                st[sp] = std::array::from_fn(|k| {
                    let mut memo = HashMap::default();
                    g.eval_c(id as usize, x + k as i32, y, z, &mut memo, cc)
                });
                sp += 1;
                pc += 1;
            }
            Op::Blended(id) => {
                st[sp] = match &g.dfs[id as usize] {
                    DF::Blended(noise) => std::array::from_fn(|k| noise.get(x + k as i32, y, z)),
                    _ => std::array::from_fn(|k| {
                        let mut memo = HashMap::default();
                        g.eval_c(id as usize, x + k as i32, y, z, &mut memo, cc)
                    }),
                };
                sp += 1;
                pc += 1;
            }
            Op::StoreLocal(slot) => {
                locals[slot as usize] = st[sp - 1];
                pc += 1;
            }
            Op::LoadLocal(slot) => {
                st[sp] = locals[slot as usize];
                sp += 1;
                pc += 1;
            }
            Op::BranchOut { mi, ma, target } => {
                let v = st[sp - 1];
                let in_r = std::array::from_fn(|k| v[k] >= mi && v[k] < ma);
                sp -= 1;
                if in_r == [true; DF4] {
                    pc += 1;
                } else if in_r == [false; DF4] {
                    pc = target as usize;
                } else if let Some(join) = df_pure_diamond_join(&prog.ops, pc, target as usize, sp, 0) {
                    let rf = eval_pure_slice_4(&prog.ops[pc + 1..target as usize - 1], &mut st, &locals, yv, sp);
                    let rt = eval_pure_slice_4(&prog.ops[target as usize..join], &mut st, &locals, yv, sp);
                    st[sp] = std::array::from_fn(|k| if in_r[k] { rf[k] } else { rt[k] });
                    sp += 1;
                    pc = join;
                } else {
                    let taken = in_r.map(|b| !b);
                    return Some(finish4_portable_from(
                        prog, g, cc, x, y, z, &st, &locals, sp, taken, pc + 1, target as usize,
                    ));
                }
            }
            Op::BranchLt { t, target } => {
                let v = st[sp - 1];
                let lt = std::array::from_fn(|k| v[k] < t);
                sp -= 1;
                if lt == [true; DF4] {
                    pc = target as usize;
                } else if lt == [false; DF4] {
                    pc += 1;
                } else if let Some(join) = df_pure_diamond_join(&prog.ops, pc, target as usize, sp, 0) {
                    let rf = eval_pure_slice_4(&prog.ops[pc + 1..target as usize - 1], &mut st, &locals, yv, sp);
                    let rt = eval_pure_slice_4(&prog.ops[target as usize..join], &mut st, &locals, yv, sp);
                    st[sp] = std::array::from_fn(|k| if lt[k] { rt[k] } else { rf[k] });
                    sp += 1;
                    pc = join;
                } else {
                    return Some(finish4_portable_from(
                        prog, g, cc, x, y, z, &st, &locals, sp, lt, pc + 1, target as usize,
                    ));
                }
            }
            Op::BranchZero { target } => {
                let v = st[sp - 1];
                let eq = std::array::from_fn(|k| v[k] == 0.0);
                if eq == [true; DF4] {
                    pc = target as usize;
                } else if eq == [false; DF4] {
                    pc += 1;
                } else if let Some(join) = df_pure_diamond_join(&prog.ops, pc, target as usize, sp - 1, 1) {
                    let rf = eval_pure_slice_4(&prog.ops[pc + 1..target as usize - 1], &mut st, &locals, yv, sp);
                    st[sp - 1] = v;
                    let rt = eval_pure_slice_4(&prog.ops[target as usize..join], &mut st, &locals, yv, sp);
                    st[sp - 1] = std::array::from_fn(|k| if eq[k] { rt[k] } else { rf[k] });
                    pc = join;
                } else {
                    return Some(finish4_portable_from(
                        prog, g, cc, x, y, z, &st, &locals, sp, eq, pc + 1, target as usize,
                    ));
                }
            }
            Op::Jump(target) => pc = target as usize,
            Op::Drop => {
                sp -= 1;
                pc += 1;
            }
            Op::Push2(_) | Op::Store2(_) | Op::Done => return None,
            Op::Halt => return Some(st[0]),
        }
    }
}

/// Safe portable 4-lane column tail evaluator over `y0 + k * ystep`.
#[expect(clippy::too_many_arguments)]
pub(super) fn run4y_portable(
    ops: &[Op],
    v2: &[f64],
    g: &Gen,
    cc: Option<&ChunkCols>,
    x: i32,
    y0: i32,
    ystep: i32,
    z: i32,
) -> Option<[f64; DF4]> {
    let mut st = [[0.0f64; DF4]; DF4_SLOTS];
    let mut locals = [[0.0f64; DF4]; DF_LOCAL_SLOTS];
    let lane_y: [f64; DF4] = std::array::from_fn(|k| (y0 + (k as i32) * ystep) as f64);
    let xf = x as f64;
    let zf = z as f64;
    let mut sp = 0usize;
    let mut pc = 0usize;
    loop {
        match ops[pc] {
            Op::Push(v) => {
                st[sp] = [v; DF4];
                sp += 1;
                pc += 1;
            }
            Op::Push2(k) => {
                st[sp] = [v2[k as usize]; DF4];
                sp += 1;
                pc += 1;
            }
            Op::Add => {
                let (a, b) = (st[sp - 2], st[sp - 1]);
                sp -= 1;
                st[sp - 1] = std::array::from_fn(|k| a[k] + b[k]);
                pc += 1;
            }
            Op::Sub => {
                let (a, b) = (st[sp - 2], st[sp - 1]);
                sp -= 1;
                st[sp - 1] = std::array::from_fn(|k| a[k] - b[k]);
                pc += 1;
            }
            Op::Mul => {
                let (a, b) = (st[sp - 2], st[sp - 1]);
                sp -= 1;
                st[sp - 1] = std::array::from_fn(|k| a[k] * b[k]);
                pc += 1;
            }
            Op::Div => {
                let (a, b) = (st[sp - 2], st[sp - 1]);
                sp -= 1;
                st[sp - 1] = std::array::from_fn(|k| a[k] / b[k]);
                pc += 1;
            }
            Op::Min => {
                let (a, b) = (st[sp - 2], st[sp - 1]);
                sp -= 1;
                st[sp - 1] = std::array::from_fn(|k| df_min(a[k], b[k]));
                pc += 1;
            }
            Op::Max => {
                let (a, b) = (st[sp - 2], st[sp - 1]);
                sp -= 1;
                st[sp - 1] = std::array::from_fn(|k| df_max(a[k], b[k]));
                pc += 1;
            }
            Op::Neg => {
                let a = st[sp - 1];
                st[sp - 1] = std::array::from_fn(|k| -a[k]);
                pc += 1;
            }
            Op::Abs => {
                let a = st[sp - 1];
                st[sp - 1] = std::array::from_fn(|k| a[k].abs());
                pc += 1;
            }
            Op::Sq => {
                let a = st[sp - 1];
                st[sp - 1] = std::array::from_fn(|k| a[k] * a[k]);
                pc += 1;
            }
            Op::Cube => {
                let a = st[sp - 1];
                st[sp - 1] = std::array::from_fn(|k| a[k] * a[k] * a[k]);
                pc += 1;
            }
            Op::HNeg => {
                let a = st[sp - 1];
                st[sp - 1] = std::array::from_fn(|k| if a[k] > 0.0 { a[k] } else { a[k] * 0.5 });
                pc += 1;
            }
            Op::QNeg => {
                let a = st[sp - 1];
                st[sp - 1] = std::array::from_fn(|k| if a[k] > 0.0 { a[k] } else { a[k] * 0.25 });
                pc += 1;
            }
            Op::Squeeze => {
                let a = st[sp - 1];
                st[sp - 1] = std::array::from_fn(|k| {
                    let v = a[k].clamp(-1.0, 1.0);
                    v * 0.5 - v * v * v / 24.0
                });
                pc += 1;
            }
            Op::Clamp { lo, hi } => {
                let a = st[sp - 1];
                st[sp - 1] = std::array::from_fn(|k| a[k].clamp(lo, hi));
                pc += 1;
            }
            Op::Lerp => {
                let (a, f, s) = (st[sp - 3], st[sp - 2], st[sp - 1]);
                sp -= 2;
                st[sp - 1] = std::array::from_fn(|k| f[k] + a[k] * (s[k] - f[k]));
                pc += 1;
            }
            Op::AddC(c) => {
                let a = st[sp - 1];
                st[sp - 1] = std::array::from_fn(|k| a[k] + c);
                pc += 1;
            }
            Op::MulC(c) => {
                let a = st[sp - 1];
                st[sp - 1] = std::array::from_fn(|k| a[k] * c);
                pc += 1;
            }
            Op::MinC(c) => {
                let a = st[sp - 1];
                st[sp - 1] = std::array::from_fn(|k| df_min(a[k], c));
                pc += 1;
            }
            Op::MaxC(c) => {
                let a = st[sp - 1];
                st[sp - 1] = std::array::from_fn(|k| df_max(a[k], c));
                pc += 1;
            }
            Op::Grad { fc, fv, tc, tv } => {
                let denom = tc - fc;
                let span = tv - fv;
                st[sp] = std::array::from_fn(|k| {
                    fv + ((lane_y[k] - fc) / denom).clamp(0.0, 1.0) * span
                });
                sp += 1;
                pc += 1;
            }
            Op::Noise { ni, xzs, ys } => {
                let (xs, ysv, zs) = (st[sp - 3], st[sp - 2], st[sp - 1]);
                sp -= 2;
                let nx = std::array::from_fn(|k| xf * xzs + xs[k]);
                let ny = std::array::from_fn(|k| lane_y[k] * ys + ysv[k]);
                let nz = std::array::from_fn(|k| zf * xzs + zs[k]);
                st[sp - 1] = g.noises[ni as usize].get_4(nx, ny, nz);
                pc += 1;
            }
            Op::ShiftA(ni) => {
                let v = g.noises[ni as usize].get(xf * 0.25, 0.0, zf * 0.25) * 4.0;
                st[sp] = [v; DF4];
                sp += 1;
                pc += 1;
            }
            Op::ShiftB(ni) => {
                let v = g.noises[ni as usize].get(zf * 0.25, xf * 0.25, 0.0) * 4.0;
                st[sp] = [v; DF4];
                sp += 1;
                pc += 1;
            }
            Op::Weird { ni, mapper } => {
                let rin = st[sp - 1];
                let rarity: [f64; DF4] = std::array::from_fn(|k| mapper.rarity(rin[k]));
                let nx = std::array::from_fn(|k| xf / rarity[k]);
                let ny = std::array::from_fn(|k| lane_y[k] / rarity[k]);
                let nz = std::array::from_fn(|k| zf / rarity[k]);
                let nv = g.noises[ni as usize].get_4(nx, ny, nz);
                st[sp - 1] = std::array::from_fn(|k| rarity[k] * nv[k].abs());
                pc += 1;
            }
            Op::Beardifier => {
                let y_end = y0 + (DF4 as i32 - 1) * ystep;
                let (y_lo, y_hi) = (y0.min(y_end), y0.max(y_end));
                let beard = cc
                    .filter(|c| !c.beard_disjoint_y(y_lo, y_hi))
                    .and_then(|c| c.beard.as_deref())
                    .filter(|b| !b.is_empty());
                st[sp] = match beard {
                    None => [0.0; DF4],
                    Some(b) => std::array::from_fn(|k| {
                        compute_beardifier_planned(b, x, y0 + (k as i32) * ystep, z)
                    }),
                };
                sp += 1;
                pc += 1;
            }
            Op::Interp { slot, join } => {
                let cells = cc
                    .and_then(|c| c.grids.get(slot as usize))
                    .and_then(|g| g.as_deref());
                match (cells, cc) {
                    (Some(cells), Some(columns)) => {
                        st[sp] = std::array::from_fn(|k| {
                            trilinear(cells, columns, x, y0 + (k as i32) * ystep, z)
                        });
                        sp += 1;
                        pc = join as usize;
                    }
                    _ => pc += 1,
                }
            }
            Op::Call(id) => {
                st[sp] = std::array::from_fn(|k| {
                    let mut memo = HashMap::default();
                    g.eval_c(id as usize, x, y0 + (k as i32) * ystep, z, &mut memo, cc)
                });
                sp += 1;
                pc += 1;
            }
            Op::Blended(id) => {
                st[sp] = match &g.dfs[id as usize] {
                    DF::Blended(noise) => {
                        std::array::from_fn(|k| noise.get(x, y0 + (k as i32) * ystep, z))
                    }
                    _ => std::array::from_fn(|k| {
                        let mut memo = HashMap::default();
                        g.eval_c(id as usize, x, y0 + (k as i32) * ystep, z, &mut memo, cc)
                    }),
                };
                sp += 1;
                pc += 1;
            }
            Op::StoreLocal(slot) => {
                locals[slot as usize] = st[sp - 1];
                pc += 1;
            }
            Op::LoadLocal(slot) => {
                st[sp] = locals[slot as usize];
                sp += 1;
                pc += 1;
            }
            Op::BranchOut { mi, ma, target } => {
                let v = st[sp - 1];
                let in_r = std::array::from_fn(|k| v[k] >= mi && v[k] < ma);
                sp -= 1;
                if in_r == [true; DF4] {
                    pc += 1;
                } else if in_r == [false; DF4] {
                    pc = target as usize;
                } else {
                    return None;
                }
            }
            Op::BranchLt { t, target } => {
                let v = st[sp - 1];
                let lt = std::array::from_fn(|k| v[k] < t);
                sp -= 1;
                if lt == [true; DF4] {
                    pc = target as usize;
                } else if lt == [false; DF4] {
                    pc += 1;
                } else {
                    return None;
                }
            }
            Op::BranchZero { target } => {
                let v = st[sp - 1];
                let eq = std::array::from_fn(|k| v[k] == 0.0);
                if eq == [true; DF4] {
                    pc = target as usize;
                } else if eq == [false; DF4] {
                    pc += 1;
                } else {
                    return None;
                }
            }
            Op::Jump(target) => pc = target as usize,
            Op::Drop => {
                sp -= 1;
                pc += 1;
            }
            Op::Store2(_) | Op::Done => return None,
            Op::Halt => return Some(st[0]),
        }
    }
}

#[cfg(test)]
mod df_portable_tests {
    use super::*;

    #[test]
    fn aq_uniform_pack_round_trips_all_variants() {
        let cases = [
            AqSecUniform::Unknown,
            AqSecUniform::Mixed,
            AqSecUniform::MixedMaxY(-64),
            AqSecUniform::MixedMaxY(319),
            AqSecUniform::Uniform((63, 1)),
            AqSecUniform::Uniform((-54, 2)),
            AqSecUniform::Uniform((-120, 0)),
        ];
        for c in cases {
            assert_eq!(unpack_aq_uniform(pack_aq_uniform(c)), c);
        }
    }

    #[test]
    fn trilinear_x4_portable_matches_scalar_bit_for_bit() {
        let ny = 49usize;
        let cells: Box<[f64]> = (0..5 * 5 * ny)
            .map(|i| ((i as f64) * 0.37).sin() * 2.5 - 0.125)
            .collect();
        let cc = ChunkCols {
            grids: Vec::new(),
            surf: [0; 256],
            ny,
            cell_w: 4,
            cell_h: 8,
            min_y: -64,
            mats: SurfMatsCell::new(0, 0),
            wtop: [0; 256],
            beard: None,
            beard_y_bounds: (i32::MAX, i32::MIN),
            carve_sched: None,
        };
        for z in [0, 1, 3, 7, 15] {
            for y in [-64, -61, 0, 63, 319] {
                for x in [0, 4, 8, 12] {
                    let v = trilinear_x4_portable(&cells, &cc, x, y, z).unwrap();
                    for (k, &val) in v.iter().enumerate() {
                        assert_eq!(
                            val.to_bits(),
                            trilinear(&cells, &cc, x + k as i32, y, z).to_bits()
                        );
                    }
                }
            }
        }
    }
}
