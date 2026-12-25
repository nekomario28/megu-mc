// SPDX-License-Identifier: LGPL-3.0-or-later
//! `live_session::cloud_deck_tests` regression suite.

#![allow(unused_imports)]

use super::super::*;
use super::*;

use super::*;

fn hybrid_session() -> LiveSession {
    let mut live = LiveSession::offline_with_null_audio();
    live.vanilla_plus_cfg.nature.enabled = true;
    live.vanilla_plus_cfg.nature.layered_voxel_clouds = true;
    live.cloud_deck_mode = CloudDeckMode::Hybrid;
    live.world.time_of_day = 6000;
    for step in 0..32 {
        live.pose = Some(PlayerPose {
            feet: [0.0, 80.0, step as f64 * 96.0],
            yaw: 0.0,
            pitch: 0.0,
        });
        live.refresh_voxel_clouds();
        if live.subworlds.get(CLOUD_SUBWORLD_ID).is_some() {
            break;
        }
    }
    live
}

#[test]
fn hybrid_cloud_decks_parallax_and_gentle_bob_reuse_mesh() {
    let mut live = hybrid_session();
    for &id in &CLOUD_DECK_IDS {
        assert!(
            live.subworlds.get(id).is_some(),
            "hybrid mode must keep deck {id:#x} resident"
        );
    }
    // Deck alphas follow the cumulus > alto > cirrus contract.
    let alphas: Vec<f32> = CLOUD_DECK_IDS
        .iter()
        .map(|&id| live.subworlds.get(id).unwrap().alpha)
        .collect();
    assert!(
        alphas[0] > alphas[1] && alphas[1] > alphas[2],
        "deck opacities must descend cumulus>alto>cirrus: {alphas:?}"
    );
    assert!(
        (alphas[0] - 0.82).abs() < 1e-6
            && (alphas[1] - 0.58).abs() < 1e-6
            && (alphas[2] - 0.35).abs() < 1e-6,
        "deck opacities must be 0.82/0.58/0.35: {alphas:?}"
    );
    // Hybrid geometry carries MAT_FLAG_CLOUD on every vertex.
    assert!(
        live.subworlds
            .get(CLOUD_SUBWORLD_ID)
            .unwrap()
            .vertices
            .iter()
            .all(|v| v.material_flags() == MAT_FLAG_CLOUD),
        "hybrid cloud vertices must tag MAT_FLAG_CLOUD"
    );

    // Parallax + bob: five sub-cell ticks must be transform-only
    // hits (no geometry rebuild) with distinct per-deck X slides and
    // bounded vertical motion.
    let base_reuses = live.cloud_mesh_reuses;
    let mut x_slides: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    let mut y_lifts: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for _ in 0..5 {
        live.world.time_of_day += 1;
        live.refresh_voxel_clouds();
        for (deck, &id) in CLOUD_DECK_IDS.iter().enumerate() {
            let t = live.subworlds.get(id).unwrap().transform.position;
            x_slides[deck].push(t[0]);
            y_lifts[deck].push(t[1]);
        }
    }
    assert!(
        live.cloud_mesh_reuses >= base_reuses + 12,
        "in-cell parallax must reuse cached meshes: {}",
        live.cloud_mesh_reuses
    );
    // Distinct wind multipliers give distinct cumulative X slides.
    for (a, b) in [(0usize, 1usize), (1, 2), (0, 2)] {
        let delta: f32 = x_slides[a]
            .iter()
            .zip(&x_slides[b])
            .map(|(x, y)| (x - y).abs())
            .sum();
        assert!(
            delta > 1e-5,
            "decks {a} and {b} must parallax differently: {:?} vs {:?}",
            x_slides[a],
            x_slides[b]
        );
    }
    // The gentle bob stays bounded inside each deck's amplitude band
    // and never becomes dizzying (smooth small oscillation).
    for (deck, spec) in (0..3).map(cloud_deck_spec).enumerate() {
        for &y in &y_lifts[deck] {
            let bob = (y - spec.y_offset).abs();
            assert!(
                bob <= spec.bob_amplitude + 1e-5,
                "deck {deck} bob {bob} exceeded amplitude {}",
                spec.bob_amplitude
            );
        }
    }
    // Decks sit at distinct heights: 0, +14, +26 bands do not overlap.
    assert!(y_lifts[0].iter().all(|&y| y.abs() <= 0.5));
    assert!(y_lifts[1].iter().all(|&y| (13.0..=15.0).contains(&y)));
    assert!(y_lifts[2].iter().all(|&y| (25.0..=27.0).contains(&y)));
}

#[test]
fn cloud_subworlds_clean_up_on_disable_or_dimension_swap() {
    let mut live = hybrid_session();
    assert!(CLOUD_DECK_IDS
        .iter()
        .all(|&id| live.subworlds.get(id).is_some()));

    // Clouds: Off removes all three decks at once.
    live.cloud_deck_mode = CloudDeckMode::Off;
    live.refresh_voxel_clouds();
    assert!(
        CLOUD_DECK_IDS
            .iter()
            .all(|&id| live.subworlds.get(id).is_none()),
        "Off must remove every cloud deck"
    );

    // Vanilla mode keeps only the classic cumulus deck.
    live.cloud_deck_mode = CloudDeckMode::Vanilla;
    live.refresh_voxel_clouds();
    assert!(live.subworlds.get(CLOUD_SUBWORLD_ID).is_some());
    assert!(live.subworlds.get(CLOUD_SUBWORLD_ID_ALTO).is_none());
    assert!(live.subworlds.get(CLOUD_SUBWORLD_ID_CIRRUS).is_none());
    assert!(
        live.subworlds
            .get(CLOUD_SUBWORLD_ID)
            .unwrap()
            .vertices
            .iter()
            .all(|v| v.material_flags() == 0),
        "vanilla clouds must not tag MAT_FLAG_CLOUD"
    );

    // Back to hybrid, then a skylight-less dimension (Nether/End)
    // drops all three decks on the next refresh.
    live.cloud_deck_mode = CloudDeckMode::Hybrid;
    live.refresh_voxel_clouds();
    assert!(live.subworlds.get(CLOUD_SUBWORLD_ID_CIRRUS).is_some());
    live.world.dimension.has_skylight = false;
    live.refresh_voxel_clouds();
    assert!(
        CLOUD_DECK_IDS
            .iter()
            .all(|&id| live.subworlds.get(id).is_none()),
        "a skylight-less dimension must remove every cloud deck"
    );
}
