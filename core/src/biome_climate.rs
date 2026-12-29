// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla 1.21.1 `Biome.getHeightAdjustedTemperature` & `TemperatureModifier.FROZEN`.
//!
//! Shared single source of truth for both `megu-worldgen` (ice/snow placement,
//! frozen-ocean iceberg melting) and `megu-client-gpu` (per-column rain vs snow
//! precipitation), ported directly from `net.minecraft.world.level.biome.Biome`
//! (`TEMPERATURE_NOISE` seed `1234`, `FROZEN_TEMPERATURE_NOISE` seed `3456`,
//! `BIOME_INFO_NOISE` seed `2345`).

use std::sync::OnceLock;

use crate::random::LegacyRandom;

const GRAD: [[f64; 3]; 12] = [
    [1.0, 1.0, 0.0],
    [-1.0, 1.0, 0.0],
    [1.0, -1.0, 0.0],
    [-1.0, -1.0, 0.0],
    [1.0, 0.0, 1.0],
    [-1.0, 0.0, 1.0],
    [1.0, 0.0, -1.0],
    [-1.0, 0.0, -1.0],
    [0.0, 1.0, 1.0],
    [0.0, -1.0, 1.0],
    [0.0, 1.0, -1.0],
    [0.0, -1.0, -1.0],
];

/// `Biome.coldEnoughToSnow`: `getTemperature(pos) < 0.15f`.
pub const COLD_ENOUGH_TO_SNOW_THRESHOLD: f32 = 0.15;

#[derive(Clone)]
struct Simplex2d {
    p: [u8; 256],
}

impl Simplex2d {
    fn new_legacy(rng: &mut LegacyRandom) -> (Self, f64, f64, f64) {
        let xo = rng.next_double() * 256.0;
        let yo = rng.next_double() * 256.0;
        let zo = rng.next_double() * 256.0;
        let mut p = [0u8; 256];
        for (i, slot) in p.iter_mut().enumerate() {
            *slot = i as u8;
        }
        for i in 0..256usize {
            let off = rng.next_int_bounded((256 - i) as i32) as usize;
            p.swap(i, off + i);
        }
        (Self { p }, xo, yo, zo)
    }

    #[inline]
    fn map(&self, x: i32) -> i32 {
        self.p[(x & 0xFF) as usize] as i32
    }

    #[inline]
    fn grad2(t: usize, x: f64, y: f64) -> f64 {
        let d = 0.5 - x * x - y * y;
        if d < 0.0 {
            return 0.0;
        }
        let g = &GRAD[t % 12];
        let dd = d * d;
        dd * dd * (g[0] * x + g[1] * y)
    }

    fn sample2(&self, x: f64, y: f64) -> f64 {
        const SK: f64 = 0.5 * (1.732_050_807_568_877_2 - 1.0);
        const US: f64 = (3.0 - 1.732_050_807_568_877_2) / 6.0;
        let d = (x + y) * SK;
        let i = (x + d).floor() as i32;
        let j = (y + d).floor() as i32;
        let e = i.wrapping_add(j) as f64 * US;
        let h = x - (i as f64 - e);
        let k = y - (j as f64 - e);
        let (l, m) = if h > k { (1i32, 0i32) } else { (0i32, 1i32) };
        let n = h - l as f64 + US;
        let o = k - m as f64 + US;
        let p = 2.0 * US + (h - 1.0);
        let q = 2.0 * US + (k - 1.0);
        let r = i & 0xFF;
        let s = j & 0xFF;
        let t = self.map(r.wrapping_add(self.map(s)));
        let u = self.map(r.wrapping_add(l).wrapping_add(self.map(s.wrapping_add(m))));
        let v = self.map(r.wrapping_add(1).wrapping_add(self.map(s.wrapping_add(1))));
        70.0 * (Self::grad2(t as usize, h, k)
            + Self::grad2(u as usize, n, o)
            + Self::grad2(v as usize, p, q))
    }
}

struct OctaveSimplex2d {
    layers: Vec<Option<Simplex2d>>,
    highest_octave: i32,
}

impl OctaveSimplex2d {
    /// Mirrors `PerlinSimplexNoise(WorldgenRandom(LegacyRandomSource(seed)), octaves)`
    /// for non-positive octave sets (`[0]` and `[-2, -1, 0]`).
    fn new_non_positive(seed: u64, octaves: &[i32]) -> Self {
        let mut oc: Vec<i32> = octaves.to_vec();
        oc.sort_unstable();
        oc.dedup();
        let (Some(&first), Some(&last)) = (oc.first(), oc.last()) else {
            return Self {
                layers: Vec::new(),
                highest_octave: 0,
            };
        };
        let mut rng = LegacyRandom::new(seed);
        let j = last;
        let k = (-first).wrapping_add(j).wrapping_add(1);
        let mut layers: Vec<Option<Simplex2d>> = vec![None; k.max(0) as usize];
        let (s0, _, _, _) = Simplex2d::new_legacy(&mut rng);
        if j >= 0 && (j as usize) < layers.len() && oc.contains(&0) {
            layers[j as usize] = Some(s0);
        }
        for m in (j + 1)..k {
            let oi = j - m;
            if m >= 0 && oc.contains(&oi) {
                let (s, _, _, _) = Simplex2d::new_legacy(&mut rng);
                layers[m as usize] = Some(s);
            } else {
                for _ in 0..262 {
                    let _ = rng.next(32);
                }
            }
        }
        Self {
            layers,
            highest_octave: j,
        }
    }

    fn sample(&self, x: f64, y: f64) -> f64 {
        let mut d = 0.0;
        let mut e = 2.0f64.powi(self.highest_octave);
        let mut f = 1.0 / (2.0f64.powi(self.layers.len() as i32) - 1.0);
        for layer in &self.layers {
            if let Some(s) = layer {
                d += s.sample2(x * e, y * e) * f;
            }
            e /= 2.0;
            f *= 2.0;
        }
        d
    }
}

struct ClimateNoises {
    height: OctaveSimplex2d,
    frozen: OctaveSimplex2d,
    info: OctaveSimplex2d,
}

fn climate_noises() -> &'static ClimateNoises {
    static NOISES: OnceLock<ClimateNoises> = OnceLock::new();
    NOISES.get_or_init(|| ClimateNoises {
        height: OctaveSimplex2d::new_non_positive(1234, &[0]),
        frozen: OctaveSimplex2d::new_non_positive(3456, &[-2, -1, 0]),
        info: OctaveSimplex2d::new_non_positive(2345, &[0]),
    })
}

/// Vanilla `Biome.getHeightAdjustedTemperature(BlockPos)` (`Biome.java:99-106`,
/// `TemperatureModifier.FROZEN` `Biome.java:328-341`).
pub fn biome_temperature_at(
    base_temperature: f32,
    frozen_modifier: bool,
    x: i32,
    y: i32,
    z: i32,
) -> f32 {
    let mut base = base_temperature;
    if frozen_modifier || y > 80 {
        let noises = climate_noises();
        let (dx, dz) = (x as f64, z as f64);
        if frozen_modifier
            && noises.frozen.sample(dx * 0.05, dz * 0.05) * 7.0
                + noises.info.sample(dx * 0.2, dz * 0.2)
                < 0.3
            && noises.info.sample(dx * 0.09, dz * 0.09) < 0.8
        {
            base = 0.2;
        }
        if y > 80 {
            let variation = (noises
                .height
                .sample((x as f32 / 8.0) as f64, (z as f32 / 8.0) as f64)
                * 8.0) as f32;
            base -= (variation + y as f32 - 80.0) * 0.05 / 40.0;
        }
    }
    base
}

/// Vanilla `Biome.coldEnoughToSnow(BlockPos)`: `getHeightAdjustedTemperature(pos) < 0.15f`.
pub fn cold_enough_to_snow(
    base_temperature: f32,
    frozen_modifier: bool,
    x: i32,
    y: i32,
    z: i32,
) -> bool {
    let warm = biome_temperature_at(base_temperature, frozen_modifier, x, y, z)
        >= COLD_ENOUGH_TO_SNOW_THRESHOLD;
    !warm
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windswept_hills_rains_low_and_snows_high() {
        // `windswept_hills`: base_temperature = 0.2, modifier = none.
        assert!(!cold_enough_to_snow(0.2, false, 0, 64, 0));
        assert!(cold_enough_to_snow(0.2, false, 0, 140, 0));
    }

    #[test]
    fn frozen_modifier_creates_both_warm_and_cold_patches() {
        // `frozen_ocean`: base_temperature = 0.0, modifier = frozen.
        let mut saw_warm = false;
        let mut saw_cold = false;
        for z in (-256..=256).step_by(8) {
            for x in (-256..=256).step_by(8) {
                let t = biome_temperature_at(0.0, true, x, 64, z);
                if (t - 0.2).abs() < 1e-6 {
                    saw_warm = true;
                } else if t.abs() < 1e-6 {
                    saw_cold = true;
                }
            }
        }
        assert!(saw_warm && saw_cold, "frozen modifier must produce both 0.2 warm and 0.0 cold patches");
    }
}
