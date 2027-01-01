// SPDX-License-Identifier: LGPL-3.0-or-later
//! Portable safe 4-lane Perlin / Normal noise batch evaluators and vertical-column
//! (`x_same && z_same`) fast paths. Zero `unsafe`; preserves exact IEEE-754 scalar
//! op order (no FMA) so LLVM auto-vectorizes to SSE2 on Core 2 Duo / pre-AVX2 x86_64
//! and NEON on ARM64 with bit-for-bit vanilla parity.

use super::{fast_floor_i32, smooth, wrap, Normal, Perlin, INPUT_FACTOR};

#[inline(always)]
fn smooth4(t: [f64; 4]) -> [f64; 4] {
    std::array::from_fn(|k| {
        let v = t[k];
        let v2 = v * v;
        let v3 = v2 * v;
        v3 * (v * (v * 6.0 - 15.0) + 10.0)
    })
}

#[inline(always)]
#[expect(clippy::too_many_arguments)]
fn lerp3_4(
    a: [f64; 4],
    b: [f64; 4],
    c: [f64; 4],
    v0: [f64; 4],
    v1: [f64; 4],
    v2: [f64; 4],
    v3: [f64; 4],
    v4: [f64; 4],
    v5: [f64; 4],
    v6: [f64; 4],
    v7: [f64; 4],
) -> [f64; 4] {
    let mut out = [0.0f64; 4];
    for k in 0..4 {
        let l0 = v0[k] + a[k] * (v1[k] - v0[k]);
        let l1 = v2[k] + a[k] * (v3[k] - v2[k]);
        let l2 = v4[k] + a[k] * (v5[k] - v4[k]);
        let l3 = v6[k] + a[k] * (v7[k] - v6[k]);
        let m0 = l0 + b[k] * (l1 - l0);
        let m1 = l2 + b[k] * (l3 - l2);
        out[k] = m0 + c[k] * (m1 - m0);
    }
    out
}

pub(super) fn perlin_force_portable() -> bool {
    matches!(
        crate::trace_env::env_str!("MEGU_DF4").as_deref(),
        Some("portable")
    )
}

impl Perlin {
    /// Safe 4-lane portable equivalent of [`Perlin::get_4_avx2`]: hoists constant axes
    /// (`x_same`, `y_same`, `z_same`) and runs 4-lane `smooth` + `lerp3` in exact scalar
    /// IEEE-754 order so LLVM emits 2x SSE2 / NEON vector ops on non-AVX2 CPUs.
    pub(super) fn get_4_portable(&self, x: [f64; 4], y: [f64; 4], z: [f64; 4]) -> [f64; 4] {
        let x_same = x[0].to_bits() == x[1].to_bits()
            && x[0].to_bits() == x[2].to_bits()
            && x[0].to_bits() == x[3].to_bits();
        let y_same = y[0].to_bits() == y[1].to_bits()
            && y[0].to_bits() == y[2].to_bits()
            && y[0].to_bits() == y[3].to_bits();
        let z_same = z[0].to_bits() == z[1].to_bits()
            && z[0].to_bits() == z[2].to_bits()
            && z[0].to_bits() == z[3].to_bits();
        if x_same && z_same && !y_same {
            return self.get_ycol_4_portable(x[0], y, z[0]);
        }
        let mut ix = [0i32; 4];
        let mut iy = [0i32; 4];
        let mut iz = [0i32; 4];
        let mut rx = [0.0f64; 4];
        let mut ry = [0.0f64; 4];
        let mut rz = [0.0f64; 4];
        if x_same {
            let wx = wrap(x[0]) + self.xo;
            let fx = fast_floor_i32(wx);
            ix = [fx; 4];
            rx = [wx - fx as f64; 4];
        } else {
            for k in 0..4 {
                let wx = wrap(x[k]) + self.xo;
                ix[k] = fast_floor_i32(wx);
                rx[k] = wx - ix[k] as f64;
            }
        }
        if y_same {
            let wy = wrap(y[0]) + self.yo;
            let fy = fast_floor_i32(wy);
            iy = [fy; 4];
            ry = [wy - fy as f64; 4];
        } else {
            for k in 0..4 {
                let wy = wrap(y[k]) + self.yo;
                iy[k] = fast_floor_i32(wy);
                ry[k] = wy - iy[k] as f64;
            }
        }
        if z_same {
            let wz = wrap(z[0]) + self.zo;
            let fz = fast_floor_i32(wz);
            iz = [fz; 4];
            rz = [wz - fz as f64; 4];
        } else {
            for k in 0..4 {
                let wz = wrap(z[k]) + self.zo;
                iz[k] = fast_floor_i32(wz);
                rz[k] = wz - iz[k] as f64;
            }
        }
        let mut d0 = [0.0f64; 4];
        let mut d1 = [0.0f64; 4];
        let mut d2 = [0.0f64; 4];
        let mut d3 = [0.0f64; 4];
        let mut d4 = [0.0f64; 4];
        let mut d5 = [0.0f64; 4];
        let mut d6 = [0.0f64; 4];
        let mut d7 = [0.0f64; 4];
        if x_same && z_same {
            let x0 = self.perm(ix[0]);
            let x1 = self.perm(ix[0] + 1);
            let pz = iz[0];
            let dx = rx[0];
            let dx1 = dx - 1.0;
            let dz = rz[0];
            let dz1 = dz - 1.0;
            for k in 0..4 {
                let py = iy[k];
                let dy = ry[k];
                let dy1 = dy - 1.0;
                let xy00 = self.perm(x0 + py);
                let xy01 = self.perm(x0 + py + 1);
                let xy10 = self.perm(x1 + py);
                let xy11 = self.perm(x1 + py + 1);
                d0[k] = Self::grad_dot(self.perm(xy00 + pz), dx, dy, dz);
                d1[k] = Self::grad_dot(self.perm(xy10 + pz), dx1, dy, dz);
                d2[k] = Self::grad_dot(self.perm(xy01 + pz), dx, dy1, dz);
                d3[k] = Self::grad_dot(self.perm(xy11 + pz), dx1, dy1, dz);
                d4[k] = Self::grad_dot(self.perm(xy00 + pz + 1), dx, dy, dz1);
                d5[k] = Self::grad_dot(self.perm(xy10 + pz + 1), dx1, dy, dz1);
                d6[k] = Self::grad_dot(self.perm(xy01 + pz + 1), dx, dy1, dz1);
                d7[k] = Self::grad_dot(self.perm(xy11 + pz + 1), dx1, dy1, dz1);
            }
        } else if y_same && z_same && ix[0] == ix[1] && ix[0] == ix[2] && ix[0] == ix[3] {
            // Horizontal X-row (`run4_portable`) inside one Perlin cell: hoist all
            // 14 permutation lookups + `(dy, dy1, dz, dz1)` once across all 4 lanes.
            let (px, py, pz) = (ix[0], iy[0], iz[0]);
            let (dy, dz) = (ry[0], rz[0]);
            let (dy1, dz1) = (dy - 1.0, dz - 1.0);
            let x0 = self.perm(px);
            let x1 = self.perm(px + 1);
            let xy00 = self.perm(x0 + py);
            let xy01 = self.perm(x0 + py + 1);
            let xy10 = self.perm(x1 + py);
            let xy11 = self.perm(x1 + py + 1);
            let p0 = self.perm(xy00 + pz);
            let p1 = self.perm(xy10 + pz);
            let p2 = self.perm(xy01 + pz);
            let p3 = self.perm(xy11 + pz);
            let p4 = self.perm(xy00 + pz + 1);
            let p5 = self.perm(xy10 + pz + 1);
            let p6 = self.perm(xy01 + pz + 1);
            let p7 = self.perm(xy11 + pz + 1);
            for k in 0..4 {
                let dx = rx[k];
                let dx1 = dx - 1.0;
                d0[k] = Self::grad_dot(p0, dx, dy, dz);
                d1[k] = Self::grad_dot(p1, dx1, dy, dz);
                d2[k] = Self::grad_dot(p2, dx, dy1, dz);
                d3[k] = Self::grad_dot(p3, dx1, dy1, dz);
                d4[k] = Self::grad_dot(p4, dx, dy, dz1);
                d5[k] = Self::grad_dot(p5, dx1, dy, dz1);
                d6[k] = Self::grad_dot(p6, dx, dy1, dz1);
                d7[k] = Self::grad_dot(p7, dx1, dy1, dz1);
            }
        } else {
            for k in 0..4 {
                let (px, py, pz) = (ix[k], iy[k], iz[k]);
                let (dx, dy, dz) = (rx[k], ry[k], rz[k]);
                let x0 = self.perm(px);
                let x1 = self.perm(px + 1);
                let xy00 = self.perm(x0 + py);
                let xy01 = self.perm(x0 + py + 1);
                let xy10 = self.perm(x1 + py);
                let xy11 = self.perm(x1 + py + 1);
                d0[k] = Self::grad_dot(self.perm(xy00 + pz), dx, dy, dz);
                d1[k] = Self::grad_dot(self.perm(xy10 + pz), dx - 1.0, dy, dz);
                d2[k] = Self::grad_dot(self.perm(xy01 + pz), dx, dy - 1.0, dz);
                d3[k] = Self::grad_dot(self.perm(xy11 + pz), dx - 1.0, dy - 1.0, dz);
                d4[k] = Self::grad_dot(self.perm(xy00 + pz + 1), dx, dy, dz - 1.0);
                d5[k] = Self::grad_dot(self.perm(xy10 + pz + 1), dx - 1.0, dy, dz - 1.0);
                d6[k] = Self::grad_dot(self.perm(xy01 + pz + 1), dx, dy - 1.0, dz - 1.0);
                d7[k] = Self::grad_dot(self.perm(xy11 + pz + 1), dx - 1.0, dy - 1.0, dz - 1.0);
            }
        }
        let a = if x_same {
            [smooth(rx[0]); 4]
        } else {
            smooth4(rx)
        };
        let b = if y_same {
            [smooth(ry[0]); 4]
        } else {
            smooth4(ry)
        };
        let c = if z_same {
            [smooth(rz[0]); 4]
        } else {
            smooth4(rz)
        };
        lerp3_4(a, b, c, d0, d1, d2, d3, d4, d5, d6, d7)
    }

    /// Vertical-column fast path (fixed `x`, `z`; four `y` samples): skips all
    /// axis-equality checks and hoists `x`/`z` wrap, floor, perm, and smooth once.
    #[inline]
    pub(super) fn get_ycol_4_portable(&self, x: f64, y: [f64; 4], z: f64) -> [f64; 4] {
        let wx = wrap(x) + self.xo;
        let fx = fast_floor_i32(wx);
        let dx = wx - fx as f64;
        let dx1 = dx - 1.0;
        let wz = wrap(z) + self.zo;
        let fz = fast_floor_i32(wz);
        let dz = wz - fz as f64;
        let dz1 = dz - 1.0;
        let x0 = self.perm(fx);
        let x1 = self.perm(fx + 1);
        let a = [smooth(dx); 4];
        let c = [smooth(dz); 4];
        let mut ry = [0.0f64; 4];
        let mut d0 = [0.0f64; 4];
        let mut d1 = [0.0f64; 4];
        let mut d2 = [0.0f64; 4];
        let mut d3 = [0.0f64; 4];
        let mut d4 = [0.0f64; 4];
        let mut d5 = [0.0f64; 4];
        let mut d6 = [0.0f64; 4];
        let mut d7 = [0.0f64; 4];
        for k in 0..4 {
            let wy = wrap(y[k]) + self.yo;
            let py = fast_floor_i32(wy);
            let dy = wy - py as f64;
            let dy1 = dy - 1.0;
            ry[k] = dy;
            let xy00 = self.perm(x0 + py);
            let xy01 = self.perm(x0 + py + 1);
            let xy10 = self.perm(x1 + py);
            let xy11 = self.perm(x1 + py + 1);
            d0[k] = Self::grad_dot(self.perm(xy00 + fz), dx, dy, dz);
            d1[k] = Self::grad_dot(self.perm(xy10 + fz), dx1, dy, dz);
            d2[k] = Self::grad_dot(self.perm(xy01 + fz), dx, dy1, dz);
            d3[k] = Self::grad_dot(self.perm(xy11 + fz), dx1, dy1, dz);
            d4[k] = Self::grad_dot(self.perm(xy00 + fz + 1), dx, dy, dz1);
            d5[k] = Self::grad_dot(self.perm(xy10 + fz + 1), dx1, dy, dz1);
            d6[k] = Self::grad_dot(self.perm(xy01 + fz + 1), dx, dy1, dz1);
            d7[k] = Self::grad_dot(self.perm(xy11 + fz + 1), dx1, dy1, dz1);
        }
        let b = smooth4(ry);
        lerp3_4(a, b, c, d0, d1, d2, d3, d4, d5, d6, d7)
    }
}

impl Normal {
    /// Four-lane vertical-column (`x` and `z` shared across lanes) uncached evaluator.
    /// Hoists `x * o.f` and `z * o.f` to one scalar multiply per octave instead of four.
    pub fn eval_x4_ycol_uncached(&self, x: f64, y: [f64; 4], z: f64) -> [f64; 4] {
        match &self.native {
            Some(native) => {
                let mut first = [0.0f64; 4];
                for (o, weight) in self.layers[..native.split]
                    .iter()
                    .zip(&native.octave_weights)
                {
                    let nx = [x * o.f; 4];
                    let ny = std::array::from_fn(|k| y[k] * o.f);
                    let nz = [z * o.f; 4];
                    let nv = o.n.get_4(nx, ny, nz);
                    for k in 0..4 {
                        first[k] += o.a * nv[k] * weight;
                    }
                }
                let ix = x * INPUT_FACTOR;
                let iy: [f64; 4] = std::array::from_fn(|k| y[k] * INPUT_FACTOR);
                let iz = z * INPUT_FACTOR;
                let mut second = [0.0f64; 4];
                for (o, weight) in self.layers[native.split..]
                    .iter()
                    .zip(&native.octave_weights)
                {
                    let nx = [ix * o.f; 4];
                    let ny = std::array::from_fn(|k| iy[k] * o.f);
                    let nz = [iz * o.f; 4];
                    let nv = o.n.get_4(nx, ny, nz);
                    for k in 0..4 {
                        second[k] += o.a * nv[k] * weight;
                    }
                }
                std::array::from_fn(|k| (first[k] + second[k]) * native.value_factor)
            }
            None => {
                let mut v = [0.0f64; 4];
                for o in &self.layers {
                    let nx = [x * o.f; 4];
                    let ny = std::array::from_fn(|k| y[k] * o.f);
                    let nz = [z * o.f; 4];
                    let nv = o.n.get_4(nx, ny, nz);
                    for k in 0..4 {
                        v[k] += o.a * nv[k];
                    }
                }
                v
            }
        }
    }

    /// Eight-lane vertical-column (`x` and `z` shared across lanes) uncached evaluator.
    /// Hoists `x * o.f` and `z * o.f` to one scalar multiply per octave instead of eight.
    pub fn eval_x8_ycol_uncached(&self, x: f64, y: [f64; 8], z: f64) -> [f64; 8] {
        match &self.native {
            Some(native) => {
                let mut first = [0.0f64; 8];
                for (o, weight) in self.layers[..native.split]
                    .iter()
                    .zip(&native.octave_weights)
                {
                    let nx = [x * o.f; 8];
                    let ny = std::array::from_fn(|k| y[k] * o.f);
                    let nz = [z * o.f; 8];
                    let nv = o.n.get_8(nx, ny, nz);
                    for k in 0..8 {
                        first[k] += o.a * nv[k] * weight;
                    }
                }
                let ix = x * INPUT_FACTOR;
                let iy: [f64; 8] = std::array::from_fn(|k| y[k] * INPUT_FACTOR);
                let iz = z * INPUT_FACTOR;
                let mut second = [0.0f64; 8];
                for (o, weight) in self.layers[native.split..]
                    .iter()
                    .zip(&native.octave_weights)
                {
                    let nx = [ix * o.f; 8];
                    let ny = std::array::from_fn(|k| iy[k] * o.f);
                    let nz = [iz * o.f; 8];
                    let nv = o.n.get_8(nx, ny, nz);
                    for k in 0..8 {
                        second[k] += o.a * nv[k] * weight;
                    }
                }
                std::array::from_fn(|k| (first[k] + second[k]) * native.value_factor)
            }
            None => {
                let mut v = [0.0f64; 8];
                for o in &self.layers {
                    let nx = [x * o.f; 8];
                    let ny = std::array::from_fn(|k| y[k] * o.f);
                    let nz = [z * o.f; 8];
                    let nv = o.n.get_8(nx, ny, nz);
                    for k in 0..8 {
                        v[k] += o.a * nv[k];
                    }
                }
                v
            }
        }
    }
}

#[cfg(test)]
mod perlin_batch_tests {
    use super::super::{Perlin, Xor};

    #[test]
    fn get_4_portable_matches_scalar_bit_for_bit() {
        let mut rng = Xor::seed(4242);
        let p = Perlin::new(&mut rng);
        // Vertical column (x_same && z_same)
        let ys = [-64.0 * 0.25, -56.0 * 0.25, -48.0 * 0.25, -40.0 * 0.25];
        let v = p.get_4_portable([12.5; 4], ys, [-31.75; 4]);
        for k in 0..4 {
            assert_eq!(v[k].to_bits(), p.get(12.5, ys[k], -31.75).to_bits());
        }
        // Arbitrary distinct coords
        let xs = [-17.25, 0.0, 13.125, 1024.5];
        let zs = [3.5, -9.25, 0.0, 77.75];
        let v2 = p.get_4_portable(xs, ys, zs);
        for k in 0..4 {
            assert_eq!(v2[k].to_bits(), p.get(xs[k], ys[k], zs[k]).to_bits());
        }
    }

    #[test]
    fn eval_ycol_matches_general_bit_for_bit() {
        let n = super::super::normal_new_l(9999, -7, &[1.0, 1.0, 0.0, 1.0, 2.0]);
        let y8 = [-64.0, -56.0, -48.0, -40.0, -32.0, -24.0, -16.0, -8.0];
        let a = n.eval_x8_ycol_uncached(13.25, y8, -29.5);
        let b = n.eval_x8_uncached([13.25; 8], y8, [-29.5; 8]);
        for k in 0..8 {
            assert_eq!(a[k].to_bits(), b[k].to_bits());
        }
        let y4 = [-64.0, -56.0, -48.0, -40.0];
        let c = n.eval_x4_ycol_uncached(13.25, y4, -29.5);
        let d = n.eval_x4_uncached([13.25; 4], y4, [-29.5; 4]);
        for k in 0..4 {
            assert_eq!(c[k].to_bits(), d[k].to_bits());
        }
    }
}
