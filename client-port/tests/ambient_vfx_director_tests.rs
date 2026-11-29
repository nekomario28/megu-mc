// SPDX-License-Identifier: LGPL-3.0-or-later

//! Behaviour-pinning tests for the data-driven Ambient VFX Director:
//! texture-sampled falling leaves, sunbeam motes, waterfall mist, cave
//! drips, valley mist, the near-camera/crosshair visibility guard and the
//! season signal — plus the tactile water/leaf-litter polish gates.

use megu_client_mesh::tactile_effects::{
    TactileEffectsConfig, TactileEffectsSim, TactileParticleKind, TactilePreset,
};
use megu_client_mesh::vanilla_plus_nature::*;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn signal_at(phase: f32) -> AmbientSeasonSignal {
    AmbientSeasonSignal {
        season_phase: phase,
        temp_offset: 0.0,
        foliage_tint_mul: [1.0; 3],
        precip_override: None,
    }
}

fn natural_director() -> AmbientVfxDirector {
    AmbientVfxDirector::new(AmbientVfxPreset::Natural, VfxBudgetTier::Balanced)
}

fn leaf_site() -> LeafCanopySite {
    LeafCanopySite {
        pos: [10.5, 80.0, -20.5],
        texture_rgb: [0.30, 0.52, 0.20],
        foliage_tint_rgb: [1.0, 1.0, 1.0],
        ground_y: 64.0,
        below_is_air: true,
    }
}

fn mote_cell() -> SunbeamCell {
    SunbeamCell {
        pos: [4.5, 90.0, 7.5],
        sky_light: 14,
        adjacent_min_sky_light: 4,
        is_day: true,
    }
}

fn impact() -> WaterfallImpact {
    WaterfallImpact {
        pos: [1.5, 63.0, 2.5],
        falling_water_above: true,
        solid_or_water_below: true,
    }
}

fn drip_site() -> CaveDripSite {
    CaveDripSite {
        pos: [-8.5, 40.0, 3.5],
        ceiling_solid: true,
        drop_blocks: 6.0,
    }
}

fn valley_site() -> ValleyMistSite {
    ValleyMistSite {
        pos: [30.5, 61.0, -12.5],
        below_local_max: 9.0,
        sky_light: 15,
    }
}

fn count_kind(director: &AmbientVfxDirector, pred: impl Fn(&AmbientParticleKind) -> bool) -> usize {
    director
        .particles()
        .iter()
        .filter(|p| pred(&p.kind))
        .count()
}

// ---------------------------------------------------------------------------
// (a) Off preset = vanilla = zero particles everywhere
// ---------------------------------------------------------------------------

#[test]
fn ambient_vfx_off_preset_emits_zero_particles_everywhere() {
    let mut director = AmbientVfxDirector::default();
    assert_eq!(director.preset(), AmbientVfxPreset::Off);
    let signal = signal_at(0.625); // autumn — the busiest season
    for tick in 0..240u64 {
        assert_eq!(director.emit_falling_leaf(&leaf_site(), &signal, WeatherKind::Clear, tick), 0);
        assert_eq!(director.emit_sunbeam_mote(&mote_cell(), &signal, tick), 0);
        assert_eq!(director.emit_waterfall_mist(&impact(), tick), 0);
        assert_eq!(director.emit_cave_drip(&drip_site(), tick), 0);
        assert_eq!(director.emit_valley_mist(&valley_site(), &signal, tick), 0);
        director.tick(0.05);
    }
    // Even a winter signal (snow motes) and a camera install spawn nothing.
    director.set_season_signal(signal_at(0.9));
    director.set_camera([0.0, 70.0, 0.0], [0.0, 0.0, 1.0]);
    for _ in 0..60 {
        director.tick(0.05);
    }
    assert_eq!(director.len(), 0, "Off preset must hold literally zero particles");
    // Every category cap under Off is zero.
    for cat in [
        AmbientVfxCategory::FallingLeaf,
        AmbientVfxCategory::SunbeamMote,
        AmbientVfxCategory::WaterfallMist,
        AmbientVfxCategory::CaveDrip,
        AmbientVfxCategory::ValleyMist,
        AmbientVfxCategory::SnowMote,
    ] {
        assert_eq!(AmbientVfxPreset::Off.category_cap(cat), 0);
    }
}

#[test]
fn ambient_vfx_set_preset_off_clears_live_particles() {
    let mut director = natural_director();
    let signal = signal_at(0.625);
    let mut spawned = 0usize;
    for tick in 0..120u64 {
        spawned += director.emit_waterfall_mist(&impact(), tick);
        spawned += director.emit_valley_mist(&valley_site(), &signal, tick);
    }
    assert!(spawned > 0, "test setup must actually spawn particles");
    director.set_preset(AmbientVfxPreset::Off);
    assert_eq!(director.len(), 0);
    assert!(director.is_empty());
}

// ---------------------------------------------------------------------------
// (b) Near-camera + crosshair fade to zero — never obstruct gameplay
// ---------------------------------------------------------------------------

#[test]
fn near_camera_crosshair_alpha_fades_to_zero_near_and_centered() {
    let cam = [0.0, 64.0, 0.0];
    let fwd = [0.0, 0.0, 1.0]; // looking down +Z

    // Dead ahead inside the crosshair cone and within 5 blocks: alpha 0.
    let centered = near_camera_crosshair_alpha([0.0, 64.0, 3.0], cam, fwd, 0.9);
    assert_eq!(centered, 0.0, "crosshair-centre particle must be invisible");

    // Inside the inner near band even off-axis: alpha 0.
    let close = near_camera_crosshair_alpha([0.2, 64.0, 0.3], cam, fwd, 0.9);
    assert_eq!(close, 0.0, "particle inside the inner fade band must be invisible");

    // Same off-axis particle beyond the near band keeps (nearly) full alpha:
    // it is beside the view axis, outside the narrow cone.
    let beside = near_camera_crosshair_alpha([3.0, 64.0, 8.0], cam, fwd, 0.9);
    assert!(beside > 0.8, "off-axis distant particle should stay visible, got {beside}");

    // Behind the camera the crosshair cone does not apply.
    let behind = near_camera_crosshair_alpha([0.0, 64.0, -4.0], cam, fwd, 0.9);
    assert!(behind > 0.8, "particle behind the camera is not on the crosshair");

    // Inside the crosshair cone but off dead-centre: a smooth partial fade.
    // cos(angle) ≈ 0.98 sits between CROSSHAIR_CONE_COS (0.96) and full fade.
    let mid = near_camera_crosshair_alpha([0.6, 64.0, 3.0], cam, fwd, 0.9);
    assert!(
        mid > 0.1 && mid < 0.7,
        "cone-edge particle should be partially faded, got {mid}"
    );

    // Far outside both zones: full base alpha.
    let far = near_camera_crosshair_alpha([12.0, 70.0, 40.0], cam, fwd, 0.9);
    assert!((far - 0.9).abs() < 1e-6, "far particle should keep base alpha, got {far}");

    // Degenerate inputs fail closed.
    assert_eq!(
        near_camera_crosshair_alpha([f32::NAN, 0.0, 0.0], cam, fwd, 0.9),
        0.0
    );
    assert_eq!(near_camera_crosshair_alpha([0.0, 64.0, 40.0], cam, [0.0, 0.0, 0.0], 0.9), 0.9);
    // base_alpha is clamped and honoured as an upper bound.
    assert_eq!(near_camera_crosshair_alpha([0.0, 64.0, 40.0], cam, fwd, 1.7), 1.0);
    assert_eq!(near_camera_crosshair_alpha([0.0, 64.0, 40.0], cam, fwd, -0.5), 0.0);
}

#[test]
fn ambient_visibility_policy_gates_by_preset() {
    let off = AmbientVisibilityPolicy::default();
    assert_eq!(off.preset, AmbientVfxPreset::Off);
    assert!(!off.is_active());
    assert_eq!(
        off.apply([0.0, 64.0, 40.0], [0.0, 64.0, 0.0], [0.0, 0.0, 1.0], 0.9),
        0.0,
        "Off policy must zero every particle alpha"
    );

    let on = AmbientVisibilityPolicy::new(AmbientVfxPreset::Natural);
    assert!(on.is_active());
    let a = on.apply([0.0, 64.0, 40.0], [0.0, 64.0, 0.0], [0.0, 0.0, 1.0], 0.9);
    assert!((a - 0.9).abs() < 1e-6);
}

#[test]
fn director_alpha_of_applies_camera_guard() {
    let mut director = natural_director();
    // Spawn a waterfall mist (deterministic over enough ticks).
    let mut spawned = false;
    for tick in 0..200u64 {
        if director.emit_waterfall_mist(&impact(), tick) > 0 {
            spawned = true;
            break;
        }
    }
    assert!(spawned, "mist should spawn within 200 ticks");
    // Age it one step so the mist alpha pulse is non-zero and the authored
    // alpha is meaningfully non-zero.
    director.tick(0.05);
    let p = director.particles()[0];

    // No camera: authored alpha only (mist_alpha pulses, bounded).
    let no_cam = director.alpha_of(&p);
    assert!(no_cam >= 0.0 && no_cam <= 1.0);

    // Camera right on the particle looking away: near fade → 0.
    director.set_camera(p.pos, [0.0, 0.0, 1.0]);
    let alpha = director.alpha_of(&p);
    assert_eq!(alpha, 0.0, "particle at the camera must fade to 0");

    // Move the camera far away and aim off-axis: the guard releases and the
    // particle's authored alpha comes through the life envelope.
    let away = [p.pos[0] + 3.0, p.pos[1], p.pos[2] + 60.0];
    director.set_camera(away, [0.0, 0.0, 1.0]);
    let alpha_far = director.alpha_of(&p);
    let t = (p.age_sec / p.ttl_sec).clamp(0.0, 1.0);
    let envelope = {
        let ss = |e0: f32, e1: f32, x: f32| {
            let u = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
            u * u * (3.0 - 2.0 * u)
        };
        ss(0.0, 0.12, t) * (1.0 - ss(0.72, 1.0, t))
    };
    let expected = match p.kind {
        AmbientParticleKind::WaterfallMist { mist_alpha } => mist_alpha,
        _ => p.base_alpha * envelope,
    };
    assert!(
        (alpha_far - expected).abs() < 1e-4,
        "far off-axis alpha {alpha_far} should equal authored {expected}"
    );
}

// ---------------------------------------------------------------------------
// (c) Falling-leaf colour derives from texture RGB × season tint — no tables
// ---------------------------------------------------------------------------

#[test]
fn falling_leaf_color_derives_from_texture_rgb_times_season_tint() {
    let summer = signal_at(0.375);
    let neutral_tint = [1.0, 1.0, 1.0];

    // An arbitrary "modded" lavender texture keeps its hue: blue > red.
    let lavender = sample_leaf_color([0.55, 0.30, 0.85], neutral_tint, &summer);
    assert!(lavender[2] > lavender[0], "lavender texture must stay violet, got {lavender:?}");
    assert!(lavender[2] > lavender[1]);

    // A blossom-pink texture stays pink: red dominant, never forced green.
    let blossom = sample_leaf_color([0.90, 0.55, 0.70], neutral_tint, &summer);
    assert!(blossom[0] > blossom[1] && blossom[0] > blossom[2]);

    // Biome/season tint multiplies through: a red foliage tint reddens.
    let tinted = sample_leaf_color([0.5, 0.5, 0.5], [1.4, 0.6, 0.6], &summer);
    assert!(tinted[0] > tinted[1] && tinted[0] > tinted[2]);
    // Season foliage multiplier applies too.
    let mut mul_signal = summer;
    mul_signal.foliage_tint_mul = [0.5, 1.0, 1.0];
    let muled = sample_leaf_color([0.6, 0.6, 0.6], neutral_tint, &mul_signal);
    assert!(muled[0] < muled[1] && muled[0] < muled[2]);

    // Different textures produce different colours — proof the colour is
    // data-driven, not a fixed palette.
    let a = sample_leaf_color([0.2, 0.6, 0.2], neutral_tint, &summer);
    let b = sample_leaf_color([0.8, 0.3, 0.3], neutral_tint, &summer);
    assert_ne!(a, b);

    // Autumn shifts the sampled colour warm (red up relative to blue)
    // without replacing the texture hue.
    let autumn = signal_at(0.625);
    let tex = [0.45, 0.55, 0.25];
    let summer_rgb = sample_leaf_color(tex, neutral_tint, &summer);
    let autumn_rgb = sample_leaf_color(tex, neutral_tint, &autumn);
    assert!(
        autumn_rgb[0] - autumn_rgb[2] > summer_rgb[0] - summer_rgb[2],
        "autumn must warm the sampled leaf: summer {summer_rgb:?} autumn {autumn_rgb:?}"
    );

    // Bounded: every channel stays in 0..=1 even for hot inputs.
    let hot = sample_leaf_color([2.0, -1.0, f32::NAN], [3.0, 3.0, 3.0], &autumn);
    for c in hot {
        assert!(c.is_finite() && (0.0..=1.0).contains(&c), "unbounded colour {hot:?}");
    }
}

#[test]
fn emitted_leaf_particle_uses_sampled_texture_color() {
    let mut director = natural_director();
    let signal = signal_at(0.375);
    let mut site = leaf_site();
    site.texture_rgb = [0.55, 0.30, 0.85]; // lavender modded canopy
    site.foliage_tint_rgb = [1.0, 1.0, 1.0];
    let mut spawned = false;
    for tick in 0..300u64 {
        if director.emit_falling_leaf(&site, &signal, WeatherKind::Clear, tick) > 0 {
            spawned = true;
            break;
        }
    }
    assert!(spawned, "a leaf should spawn within 200 ticks");
    let leaf = director
        .particles()
        .iter()
        .find_map(|p| match p.kind {
            AmbientParticleKind::FallingLeaf { rgb, .. } => Some(rgb),
            _ => None,
        })
        .expect("a FallingLeaf particle");
    // With per-particle jitter (0.90..=1.10x) the violet ordering survives.
    assert!(leaf[2] > leaf[0], "emitted leaf must keep the texture hue, got {leaf:?}");
    assert!(leaf.iter().all(|c| c.is_finite() && *c <= 1.0));
}

// ---------------------------------------------------------------------------
// (d) Sunbeam motes only at sunlit-adjacent-to-shade openings
// ---------------------------------------------------------------------------

#[test]
fn sunbeam_motes_spawn_only_at_sunlit_openings() {
    let mut director = natural_director();
    let signal = signal_at(0.375);

    // Positive control: a genuine opening spawns motes.
    let mut spawned = 0usize;
    for tick in 0..200u64 {
        spawned += director.emit_sunbeam_mote(&mote_cell(), &signal, tick);
    }
    assert!(spawned > 0, "skylight opening should spawn motes");
    assert!(count_kind(&director, |k| matches!(k, AmbientParticleKind::SunbeamMote { .. })) > 0);

    // Sealed dark cave: low sky light everywhere → never.
    let mut dark = natural_director();
    let sealed = SunbeamCell {
        sky_light: 4,
        adjacent_min_sky_light: 4,
        ..mote_cell()
    };
    for tick in 0..120u64 {
        assert_eq!(dark.emit_sunbeam_mote(&sealed, &signal, tick), 0);
    }
    assert!(dark.is_empty());

    // Open sky: bright cell but no shaded neighbour → never.
    let mut open = natural_director();
    let sky = SunbeamCell {
        sky_light: 15,
        adjacent_min_sky_light: 15,
        ..mote_cell()
    };
    for tick in 0..120u64 {
        assert_eq!(open.emit_sunbeam_mote(&sky, &signal, tick), 0);
    }
    assert!(open.is_empty());

    // Night: never, even at a perfect opening.
    let mut night = natural_director();
    let night_cell = SunbeamCell { is_day: false, ..mote_cell() };
    for tick in 0..120u64 {
        assert_eq!(night.emit_sunbeam_mote(&night_cell, &signal, tick), 0);
    }
    assert!(night.is_empty());

    // Borderline: adjacent shade of exactly 6 still counts as an opening.
    let mut edge = natural_director();
    let edge_cell = SunbeamCell {
        adjacent_min_sky_light: SUNBEAM_MAX_ADJACENT_SKY_LIGHT,
        ..mote_cell()
    };
    let mut edge_spawned = 0usize;
    for tick in 0..300u64 {
        edge_spawned += edge.emit_sunbeam_mote(&edge_cell, &signal, tick);
    }
    assert!(edge_spawned > 0, "adjacent_min == 6 is still an opening");
}

// ---------------------------------------------------------------------------
// (e) Waterfall mist only at vertical water impact cells
// ---------------------------------------------------------------------------

#[test]
fn waterfall_mist_spawns_only_at_vertical_water_impacts() {
    let mut director = natural_director();

    // Positive control.
    let mut spawned = 0usize;
    for tick in 0..200u64 {
        spawned += director.emit_waterfall_mist(&impact(), tick);
    }
    assert!(spawned > 0, "real waterfall impact should spawn mist");
    assert!(count_kind(&director, |k| matches!(k, AmbientParticleKind::WaterfallMist { .. })) > 0);

    // Falling water but open air below (no floor/water) → nothing.
    let mut cliff = natural_director();
    let no_floor = WaterfallImpact {
        solid_or_water_below: false,
        ..impact()
    };
    for tick in 0..120u64 {
        assert_eq!(cliff.emit_waterfall_mist(&no_floor, tick), 0);
    }
    assert!(cliff.is_empty());

    // Floor below but no falling water above (e.g. a pool edge) → nothing.
    let mut pool = natural_director();
    let no_fall = WaterfallImpact {
        falling_water_above: false,
        ..impact()
    };
    for tick in 0..120u64 {
        assert_eq!(pool.emit_waterfall_mist(&no_fall, tick), 0);
    }
    assert!(pool.is_empty());
}

// ---------------------------------------------------------------------------
// Cave drips & valley mist gates
// ---------------------------------------------------------------------------

#[test]
fn cave_drips_require_solid_ceiling_and_real_drop() {
    let mut director = natural_director();
    let mut spawned = 0usize;
    for tick in 0..200u64 {
        spawned += director.emit_cave_drip(&drip_site(), tick);
    }
    assert!(spawned > 0);
    assert!(count_kind(&director, |k| matches!(k, AmbientParticleKind::CaveDrip { .. })) > 0);

    let mut open = natural_director();
    for tick in 0..120u64 {
        assert_eq!(
            open.emit_cave_drip(
                &CaveDripSite { ceiling_solid: false, ..drip_site() },
                tick
            ),
            0
        );
        assert_eq!(
            open.emit_cave_drip(
                &CaveDripSite { drop_blocks: 1.5, ..drip_site() },
                tick
            ),
            0
        );
    }
    assert!(open.is_empty());
}

#[test]
fn valley_mist_requires_local_relief_and_sky_light() {
    let mut director = natural_director();
    let signal = signal_at(0.85); // winter — mist-prone
    let mut spawned = 0usize;
    for tick in 0..400u64 {
        spawned += director.emit_valley_mist(&valley_site(), &signal, tick);
    }
    assert!(spawned > 0);
    assert!(count_kind(&director, |k| matches!(k, AmbientParticleKind::ValleyMist { .. })) > 0);

    let mut flat = natural_director();
    let signal = signal_at(0.375);
    for tick in 0..160u64 {
        assert_eq!(
            flat.emit_valley_mist(
                &ValleyMistSite { below_local_max: 1.0, ..valley_site() },
                &signal,
                tick
            ),
            0
        );
        assert_eq!(
            flat.emit_valley_mist(
                &ValleyMistSite { sky_light: 5, ..valley_site() },
                &signal,
                tick
            ),
            0
        );
    }
    assert!(flat.is_empty());
}

// ---------------------------------------------------------------------------
// (f) Autumn increases leaf fall rate vs Summer
// ---------------------------------------------------------------------------

#[test]
fn autumn_increases_leaf_fall_rate_over_summer() {
    let summer = signal_at(0.375);
    let autumn = signal_at(0.625);

    // Direct probability pin: autumn cadence clearly beats summer, both
    // staying in the subtle per-tick band.
    let p_summer = leaf_fall_probability(&summer, WeatherKind::Clear);
    let p_autumn = leaf_fall_probability(&autumn, WeatherKind::Clear);
    assert!(p_autumn > p_summer, "autumn {p_autumn} must beat summer {p_summer}");
    assert!(p_autumn > 0.07 && p_autumn < 0.3, "autumn rate out of band: {p_autumn}");
    assert!(p_summer > 0.01 && p_summer < 0.12, "summer rate out of band: {p_summer}");

    // Integration pin: same cell, same tick range, count real spawns.
    let site = leaf_site();
    let mut summer_dir = natural_director();
    let mut autumn_dir = natural_director();
    let mut summer_count = 0usize;
    let mut autumn_count = 0usize;
    for tick in 0..400u64 {
        summer_count += summer_dir.emit_falling_leaf(&site, &summer, WeatherKind::Clear, tick);
        autumn_count += autumn_dir.emit_falling_leaf(&site, &autumn, WeatherKind::Clear, tick);
        summer_dir.tick(0.05);
        autumn_dir.tick(0.05);
    }
    assert!(autumn_count > summer_count,
        "autumn spawns {autumn_count} must exceed summer {summer_count}");
    assert!(summer_count > 0, "summer should still shed some leaves");
}

#[test]
fn leaf_emit_respects_below_is_air_and_off_preset() {
    let mut director = natural_director();
    let signal = signal_at(0.625);
    let solid = LeafCanopySite { below_is_air: false, ..leaf_site() };
    for tick in 0..120u64 {
        assert_eq!(director.emit_falling_leaf(&solid, &signal, WeatherKind::Clear, tick), 0);
    }
    assert!(director.is_empty(), "leaves never spawn inside solid terrain");
}

// ---------------------------------------------------------------------------
// Caps, season signal mapping, winter snow, and tick integration
// ---------------------------------------------------------------------------

#[test]
fn director_enforces_per_category_and_global_caps() {
    let mut director = AmbientVfxDirector::new(AmbientVfxPreset::Cinematic, VfxBudgetTier::LowSpec);
    let signal = signal_at(0.625);
    // Hammer every emitter far past any cap.
    for tick in 0..400u64 {
        for _ in 0..4 {
            director.emit_waterfall_mist(&impact(), tick);
            director.emit_valley_mist(&valley_site(), &signal, tick);
            director.emit_cave_drip(&drip_site(), tick);
        }
        director.emit_sunbeam_mote(&mote_cell(), &signal, tick);
        director.emit_falling_leaf(&leaf_site(), &signal, WeatherKind::Clear, tick);
        director.tick(0.05);
    }
    assert!(director.len() <= VfxBudgetTier::LowSpec.max_particles());
    for cat in [
        AmbientVfxCategory::FallingLeaf,
        AmbientVfxCategory::SunbeamMote,
        AmbientVfxCategory::WaterfallMist,
        AmbientVfxCategory::CaveDrip,
        AmbientVfxCategory::ValleyMist,
        AmbientVfxCategory::SnowMote,
    ] {
        assert!(
            director.category_count(cat) <= AmbientVfxPreset::Cinematic.category_cap(cat),
            "{cat:?} exceeded its hard cap"
        );
    }
}

#[test]
fn season_signal_maps_phase_to_season_and_modulates() {
    assert_eq!(signal_at(0.1).season_kind(), ActiveSeasonKind::Spring);
    assert_eq!(signal_at(0.4).season_kind(), ActiveSeasonKind::Summer);
    assert_eq!(signal_at(0.6).season_kind(), ActiveSeasonKind::Autumn);
    assert_eq!(signal_at(0.9).season_kind(), ActiveSeasonKind::Winter);

    // Winter snow, summer none.
    assert!(signal_at(0.9).snow_amount() > 0.5);
    assert_eq!(signal_at(0.4).snow_amount(), 0.0);
    // Cold snap forces snow regardless of phase.
    let mut snap = signal_at(0.4);
    snap.temp_offset = -6.0;
    assert!(snap.snow_amount() > 0.0);
    // Spring boosts dust motes over winter.
    assert!(signal_at(0.1).dust_mote_scale() > signal_at(0.9).dust_mote_scale());
    // Precipitation override wins.
    let mut rainy = signal_at(0.4);
    rainy.precip_override = Some(WeatherKind::Rain);
    assert_eq!(rainy.effective_weather(WeatherKind::Clear), WeatherKind::Rain);
    // Sanitization clamps hostile input.
    let mut bad = signal_at(0.5);
    bad.season_phase = f32::NAN;
    bad.foliage_tint_mul = [f32::INFINITY, -3.0, 1.0];
    let clean = bad.sanitized();
    assert!(clean.season_phase.is_finite());
    assert!((0.0..=2.0).contains(&clean.foliage_tint_mul[0]));
    assert_eq!(clean.foliage_tint_mul[1], 0.0);
}

#[test]
fn winter_tick_drifts_snow_motes_around_anchor() {
    let mut director = natural_director();
    director.set_anchor([0.0, 70.0, 0.0]);
    director.set_season_signal(signal_at(0.9)); // winter
    for _ in 0..240 {
        director.tick(0.05);
    }
    assert!(
        count_kind(&director, |k| matches!(k, AmbientParticleKind::SnowMote { .. })) > 0,
        "winter should drift snow motes"
    );

    // Summer: no snow motes ever.
    let mut summer = natural_director();
    summer.set_anchor([0.0, 70.0, 0.0]);
    summer.set_season_signal(signal_at(0.4));
    for _ in 0..240 {
        summer.tick(0.05);
    }
    assert_eq!(count_kind(&summer, |k| matches!(k, AmbientParticleKind::SnowMote { .. })), 0);
}

#[test]
fn falling_leaf_settles_on_ground_and_expires() {
    let mut director = natural_director();
    let signal = signal_at(0.625);
    let site = LeafCanopySite { pos: [0.5, 70.0, 0.5], ground_y: 64.0, ..leaf_site() };
    for tick in 0..200u64 {
        director.emit_falling_leaf(&site, &signal, WeatherKind::Clear, tick);
    }
    assert!(!director.is_empty());
    // Run the sim long enough for leaves to land and expire.
    for _ in 0..400 {
        director.tick(0.05);
    }
    for p in director.particles() {
        if let AmbientParticleKind::FallingLeaf { ground_y, .. } = p.kind {
            assert!(p.pos[1] >= ground_y - 1e-4, "leaf fell through the ground");
        }
    }
    // Bounded: the list can never exceed the tier cap.
    assert!(director.len() <= VfxBudgetTier::Balanced.max_particles());
}

// ---------------------------------------------------------------------------
// Tactile polish: water wading cue & leaf-litter rustle (off in Off preset)
// ---------------------------------------------------------------------------

#[test]
fn tactile_water_and_leaf_polish_off_in_vanilla_preset() {
    // Default config: TactilePreset::Off — the vanilla look.
    let mut sim = TactileEffectsSim::default();
    assert_eq!(sim.config().preset, TactilePreset::Off);
    assert_eq!(sim.emit_wading_water_cue([0.0, 64.0, 0.0], 4.0, 0.5, 10), 0);
    assert_eq!(sim.emit_wading_water_cue([0.0, 64.0, 0.0], 4.0, 2.0, 10), 0);
    assert_eq!(sim.emit_leaf_litter_rustle([0.0, 64.0, 0.0], [0.4, 0.6, 0.2], 1.0, 10), 0);
    assert!(sim.is_empty());

    // Opted-in preset: both emit, and stay bounded by the hardware cap.
    let mut fancy = TactileEffectsSim::new(
        TactileEffectsConfig {
            preset: TactilePreset::Fancy,
            ..TactileEffectsConfig::default()
        },
        megu_client_mesh::vfx_engine::VfxHardwareTier::Balanced,
    );
    let wade = fancy.emit_wading_water_cue([0.0, 64.0, 0.0], 5.0, 0.5, 10);
    assert!(wade > 0, "wading cue should splash");
    assert!(fancy
        .particles()
        .iter()
        .any(|p| matches!(p.kind, TactileParticleKind::SplashDroplet)));
    assert!(fancy
        .particles()
        .iter()
        .any(|p| matches!(p.kind, TactileParticleKind::WaterRippleRing { .. })));

    // Deep water delegates to the full entry splash.
    let deep = fancy.emit_wading_water_cue([5.0, 64.0, 0.0], 6.0, 2.0, 11);
    assert!(deep > 0);

    let rustle = fancy.emit_leaf_litter_rustle([1.0, 64.0, 1.0], [0.55, 0.30, 0.85], 1.0, 12);
    assert!(rustle > 0, "leaf litter should rustle");
    assert!(fancy
        .particles()
        .iter()
        .any(|p| matches!(p.kind, TactileParticleKind::FootstepPuff)));
    assert!(fancy.len() <= fancy.particle_cap());

    // Intensity zero and invalid positions emit nothing even when active.
    assert_eq!(fancy.emit_leaf_litter_rustle([1.0, 64.0, 1.0], [0.5; 3], 0.0, 13), 0);
    assert_eq!(fancy.emit_wading_water_cue([f32::NAN, 0.0, 0.0], 4.0, 0.5, 13), 0);
}

#[test]
fn tactile_water_cue_respects_subsystem_toggle() {
    let mut sim = TactileEffectsSim::new(
        TactileEffectsConfig {
            preset: TactilePreset::Subtle,
            water_and_lava_reactions: false,
            ..TactileEffectsConfig::default()
        },
        megu_client_mesh::vfx_engine::VfxHardwareTier::Balanced,
    );
    assert_eq!(sim.emit_wading_water_cue([0.0, 64.0, 0.0], 4.0, 0.5, 10), 0);

    let mut sim2 = TactileEffectsSim::new(
        TactileEffectsConfig {
            preset: TactilePreset::Subtle,
            tree_shake_and_footsteps: false,
            ..TactileEffectsConfig::default()
        },
        megu_client_mesh::vfx_engine::VfxHardwareTier::Balanced,
    );
    assert_eq!(sim2.emit_leaf_litter_rustle([0.0, 64.0, 0.0], [0.4, 0.5, 0.2], 1.0, 10), 0);
}
