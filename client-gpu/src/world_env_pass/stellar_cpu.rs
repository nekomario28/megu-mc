// SPDX-License-Identifier: LGPL-3.0-or-later
use super::{cross3, finite_or_zero, normalize_or, StellarSkyFrame, StellarSkyProfile};

pub(super) fn stellar_lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}
pub(super) fn stellar_smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
pub(super) fn stellar_dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub(super) fn stellar_fract(x: f32) -> f32 {
    x - x.floor()
}
pub(super) fn stellar_hash13(p: [f32; 3]) -> f32 {
    let mut q = [
        stellar_fract(p[0] * 0.1031),
        stellar_fract(p[1] * 0.1031),
        stellar_fract(p[2] * 0.1031),
    ];
    let d = q[0] * (q[1] + 33.33) + q[1] * (q[2] + 33.33) + q[2] * (q[0] + 33.33);
    q = [
        stellar_fract(q[0] + d),
        stellar_fract(q[1] + d),
        stellar_fract(q[2] + d),
    ];
    stellar_fract((q[0] + q[1]) * q[2])
}
pub(super) fn stellar_hash12(p: [f32; 2]) -> f32 {
    let mut q = [stellar_fract(p[0] * 0.1031), stellar_fract(p[1] * 0.1031)];
    let d = q[0] * (q[1] + 33.33) + q[1] * (q[0] + 33.33);
    q = [stellar_fract(q[0] + d), stellar_fract(q[1] + d)];
    stellar_fract(q[0] * q[1])
}
pub(super) fn stellar_vnoise2(p: [f32; 2]) -> f32 {
    let i = [p[0].floor(), p[1].floor()];
    let f = [stellar_fract(p[0]), stellar_fract(p[1])];
    let u = [f[0] * f[0] * (3.0 - 2.0 * f[0]), f[1] * f[1] * (3.0 - 2.0 * f[1])];
    let a = stellar_hash12(i);
    let b = stellar_hash12([i[0] + 1.0, i[1]]);
    let c = stellar_hash12([i[0], i[1] + 1.0]);
    let d = stellar_hash12([i[0] + 1.0, i[1] + 1.0]);
    stellar_lerp(stellar_lerp(a, b, u[0]), stellar_lerp(c, d, u[0]), u[1])
}
pub(super) fn stellar_fbm2(p: [f32; 2]) -> f32 {
    let mut sum = 0.0;
    let mut amp = 0.5;
    let mut q = p;
    for _ in 0..3 {
        sum += amp * stellar_vnoise2(q);
        q = [q[0] * 2.03 + 17.3, q[1] * 2.03 + 9.1];
        amp *= 0.5;
    }
    sum
}
/// Blackbody temperature (`1000..=40000` K clamped) to linear-ish RGB via
/// the Planckian-locus approximation — the CPU twin of the WGSL
/// `star_blackbody_rgb`: O/B blue-white, A white, F/G golden, K/M orange-red.
pub fn star_blackbody_rgb(temp_k: f32) -> [f32; 3] {
    let t = if temp_k.is_finite() {
        temp_k.clamp(1000.0, 40000.0) / 100.0
    } else {
        65.0
    };
    let (r, g, b) = if t <= 66.0 {
        let g = (99.470_8 * t.ln() - 161.119_57).clamp(0.0, 255.0);
        let b = if t > 19.0 {
            (138.517_73 * (t - 10.0).ln() - 305.044_8).clamp(0.0, 255.0)
        } else {
            0.0
        };
        (255.0, g, b)
    } else {
        let r = (329.698_73 * (t - 60.0).powf(-0.133_204_76)).clamp(0.0, 255.0);
        let g = (288.122_16 * (t - 60.0).powf(-0.075_514_846)).clamp(0.0, 255.0);
        (r, g, 255.0)
    };
    [r / 255.0, g / 255.0, b / 255.0]
}
/// Exposure gain shared by the shader and this mirror: `2^-ev` clamped to
/// `0.02..=50`. Dark adaptation (`ev < 0`) amplifies faint emitters; a
/// bright-torch exposure (`ev > +2`) crushes them below the visibility knee.
pub fn stellar_exposure_gain(exposure_ev: f32) -> f32 {
    let ev = finite_or_zero(exposure_ev).clamp(-8.0, 8.0);
    (2.0f32).powf(-ev).clamp(0.02, 50.0)
}
pub(super) fn stellar_star_field(dir: [f32; 3], density: f32, gain: f32, time: f32) -> [f32; 3] {
    const FREQS: [f32; 3] = [26.0, 48.0, 84.0];
    const GAINS: [f32; 3] = [1.0, 0.45, 0.22];
    let mut acc = [0.0; 3];
    for i in 0..3 {
        let freq = FREQS[i];
        let cell = [
            (dir[0] * freq).floor(),
            (dir[1] * freq).floor(),
            (dir[2] * freq).floor(),
        ];
        let h1 = stellar_hash13([cell[0] + 17.0, cell[1] + 31.0, cell[2] + 7.0]);
        let h2 = stellar_hash13([cell[0] + 71.0, cell[1] + 13.0, cell[2] + 43.0]);
        let h3 = stellar_hash13([cell[0] + 5.0, cell[1] + 59.0, cell[2] + 23.0]);
        let jitter = [h1 - 0.5, h2 - 0.5, h3 - 0.5];
        let star_dir = normalize_or(
            [
                (cell[0] + 0.5 + jitter[0] * 0.85) / freq,
                (cell[1] + 0.5 + jitter[1] * 0.85) / freq,
                (cell[2] + 0.5 + jitter[2] * 0.85) / freq,
            ],
            dir,
        );
        let sep = 1.0 - stellar_dot(dir, star_dir);
        let radius = 0.06 / (freq * freq);
        let core = 1.0 - stellar_smoothstep(0.0, radius, sep);
        if core > 0.001 {
            let mag = stellar_lerp(-0.6, 6.8, h3.powf(1.7));
            let mut flux = 2.0f32.powf(1.4 - mag) * GAINS[i];
            flux *= density * stellar_lerp(0.3, 1.0, h2);
            let boosted = flux * gain;
            let visible = boosted * stellar_smoothstep(0.012, 0.09, boosted);
            let temp = 2300.0 + 39000.0 * h1.powf(2.2);
            let twinkle = 0.72 + 0.28 * (time * (1.5 + 4.0 * h2) + h3 * 40.0).sin();
            let rgb = star_blackbody_rgb(temp);
            let k = visible * core * core * twinkle;
            for c in 0..3 {
                acc[c] += rgb[c] * k;
            }
        }
    }
    acc
}
pub(super) fn stellar_milky_way(dir: [f32; 3], intensity: f32, time: f32, tint: [f32; 3]) -> [f32; 3] {
    let normal = normalize_or([0.35, 0.80, 0.49], [0.0, 1.0, 0.0]);
    let lat = stellar_dot(dir, normal);
    let band = (-lat * lat / 0.10).exp();
    // In-plane basis for the dust coordinates.
    let up_ref = if normal[1].abs() > 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let axis = normalize_or(cross3(normal, up_ref), [1.0, 0.0, 0.0]);
    let binormal = cross3(normal, axis);
    let uv = [
        stellar_dot(dir, axis) * 6.0,
        stellar_dot(dir, binormal) * 6.0,
    ];
    let glow_noise = stellar_fbm2([uv[0] + time * 0.004, uv[1]]);
    let dust = stellar_fbm2([uv[0] * 1.7 + 4.2, uv[1] * 1.7 + 9.7]);
    let lane = stellar_smoothstep(0.45, 0.75, dust) * band;
    let glow = band * (0.35 + 0.65 * glow_noise);
    let core = (-lat * lat / 0.015).exp();
    let edge = [0.45, 0.55, 0.95];
    let core_col = [1.0, 0.80, 0.58];
    let mut col = [0.0; 3];
    for c in 0..3 {
        col[c] = stellar_lerp(edge[c], core_col[c], 0.3 + 0.7 * core) * tint[c];
    }
    let k = glow * intensity * (1.0 - lane * 0.85);
    [col[0] * k, col[1] * k, col[2] * k]
}
pub(super) fn stellar_aurora(dir: [f32; 3], strength: f32, time: f32) -> [f32; 3] {
    if dir[1] < 0.02 || strength <= 0.0 {
        return [0.0; 3];
    }
    let az = dir[2].atan2(dir[0]);
    let wave = (az * 3.0 + time * 0.22).sin() * 0.5 + (az * 7.0 - time * 0.13).sin() * 0.3;
    let curtain = stellar_smoothstep(0.10, 0.42, dir[1] + wave * 0.18)
        * stellar_smoothstep(0.98, 0.55, dir[1]);
    let rays = 0.55 + 0.45 * (az * 24.0 + time * 0.9 + dir[1] * 9.0).sin();
    let t = stellar_smoothstep(0.35, 0.9, dir[1]);
    let green = [0.10, 1.0, 0.42];
    let violet = [0.55, 0.25, 1.0];
    let k = curtain * rays * strength;
    [
        stellar_lerp(green[0], violet[0], t) * k,
        stellar_lerp(green[1], violet[1], t) * k,
        stellar_lerp(green[2], violet[2], t) * k,
    ]
}
pub(super) fn stellar_meteor(dir: [f32; 3], rate: f32, time: f32) -> f32 {
    if rate <= 0.001 {
        return 0.0;
    }
    let period = 24.0 / rate.max(0.05);
    let bucket = (time / period).floor();
    let h = stellar_hash13([bucket, 11.3, 5.7]);
    if h > rate * 0.06 {
        return 0.0;
    }
    let phase = stellar_fract(time / period);
    let life = 0.7;
    if phase > life {
        return 0.0;
    }
    let az = h * std::f32::consts::TAU;
    let el = 0.35 + 0.5 * stellar_fract(h * 7.31);
    let ev_dir = normalize_or(
        [(az.cos() * el.cos()), el.sin(), (az.sin() * el.cos())],
        [0.0, 1.0, 0.0],
    );
    let up_ref = if ev_dir[1].abs() > 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let streak_tangent = normalize_or(cross3(ev_dir, up_ref), [1.0, 0.0, 0.0]);
    let streak_normal = cross3(ev_dir, streak_tangent);
    let tangent = [
        dir[0] - ev_dir[0] * stellar_dot(dir, ev_dir),
        dir[1] - ev_dir[1] * stellar_dot(dir, ev_dir),
        dir[2] - ev_dir[2] * stellar_dot(dir, ev_dir),
    ];
    let tl = (stellar_dot(tangent, tangent)).sqrt();
    if tl < 1.0e-4 {
        return 0.0;
    }
    let tnorm = [tangent[0] / tl, tangent[1] / tl, tangent[2] / tl];
    let x = stellar_dot(tnorm, streak_tangent);
    let y = stellar_dot(tnorm, streak_normal);
    let head = stellar_lerp(0.9, -0.9, phase / life);
    let dx = x - head;
    ((-dx * dx / 0.012).exp() * (-y * y / 0.0007).exp() * (1.0 - phase / life)) * 2.4
}
pub(super) fn stellar_sun_corona(dir: [f32; 3], sun_dir: [f32; 3], strength: f32, dayness: f32) -> [f32; 3] {
    let mu = stellar_dot(dir, sun_dir).clamp(0.0, 1.0);
    let glow = mu.powf(350.0) * 2.4 + mu.powf(24.0) * 0.30;
    let k = glow * strength * dayness;
    [k, k * 0.85, k * 0.60]
}
pub(super) fn stellar_moon_earthshine(
    dir: [f32; 3],
    moon_dir: [f32; 3],
    strength: f32,
    night: f32,
) -> [f32; 3] {
    let mu = stellar_dot(dir, moon_dir).clamp(0.0, 1.0);
    let glow = mu.powf(500.0) * 1.4 + mu.powf(30.0) * 0.12;
    let k = strength * night;
    [
        (0.75 * glow + 0.05 * (0.6 + 0.4 * mu)) * k,
        (0.82 * glow + 0.08 * (0.6 + 0.4 * mu)) * k,
        (1.00 * glow + 0.16 * (0.6 + 0.4 * mu)) * k,
    ]
}
/// CPU mirror of [`STELLAR_SKY_WGSL`]'s `fs_main`: evaluates the procedural
/// night-sky radiance for a unit `view_dir`. Returns linear-ish HDR RGB;
/// disabled profiles, full day and full overcast all return exact black.
pub fn evaluate_stellar_sky(
    profile: &StellarSkyProfile,
    frame: &StellarSkyFrame,
    view_dir: [f32; 3],
) -> [f32; 3] {
    let p = profile.sanitized();
    let f = frame.sanitized();
    let dir = normalize_or(view_dir, [0.0, 0.0, -1.0]);
    if !p.enabled {
        return [0.0; 3];
    }
    let darkness = f.night_factor * (1.0 - f.cloud_occlusion);
    let gain = stellar_exposure_gain(p.exposure_ev);
    let time = f.time_sec;
    let mut rgb = [0.0; 3];
    let stars = stellar_star_field(dir, p.star_density, gain, time);
    let mw = stellar_milky_way(dir, p.milky_way_intensity, time, p.nebula_tint_rgb);
    let aurora = stellar_aurora(
        dir,
        p.aurora_strength * f.cold_biome,
        time,
    );
    let meteor = stellar_meteor(dir, p.meteor_rate, time);
    for c in 0..3 {
        rgb[c] += (stars[c] + mw[c] * gain + aurora[c] * gain * 1.2)
            * darkness
            + [0.75, 0.85, 1.0][c] * meteor * gain * darkness * 2.0;
    }
    let sun_day = stellar_smoothstep(-0.05, 0.15, f.sun_elevation);
    let corona = stellar_sun_corona(dir, f.sun_dir, p.solar_corona_strength, sun_day);
    let earthshine = stellar_moon_earthshine(
        dir,
        f.moon_dir,
        p.moon_earthshine_strength,
        f.night_factor,
    );
    for c in 0..3 {
        rgb[c] += corona[c] * (1.0 - f.cloud_occlusion * 0.6)
            + earthshine[c] * (1.0 - f.cloud_occlusion * 0.5);
    }
    rgb
}
