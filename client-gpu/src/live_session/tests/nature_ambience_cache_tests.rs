// SPDX-License-Identifier: LGPL-3.0-or-later
//! `live_session::nature_ambience_cache_tests` regression suite.

#![allow(unused_imports)]

use super::super::*;
use super::*;

use super::*;

#[test]
fn nature_site_cache_hits_without_dense_reads_and_invalidates_on_edit_or_move() {
    let mut live = LiveSession::offline_with_null_audio();
    live.step_nature_ambience(0.05);
    let (_, misses, reads) = live.nature_ambience_scan_stats();
    assert_eq!(misses, 1);
    live.step_nature_ambience(0.05);
    let (hits, _, reads_after_hit) = live.nature_ambience_scan_stats();
    assert_eq!(hits, 1);
    assert_eq!(
        reads_after_hit, reads,
        "cache hit must not read block states"
    );

    live.world.block_updates = live.world.block_updates.wrapping_add(1);
    live.step_nature_ambience(0.05);
    assert_eq!(
        live.nature_ambience_scan_stats().1,
        2,
        "block edit epoch must invalidate"
    );

    live.nature_env.origin[0] += 1.0;
    live.step_nature_ambience(0.05);
    assert_eq!(
        live.nature_ambience_scan_stats().1,
        3,
        "moving to another center block must invalidate"
    );
}

#[test]
fn uniform_air_and_stone_sections_skip_dense_site_scans() {
    let mut live = LiveSession::offline_with_null_audio();
    let min_sy = live.world.dimension.min_section_y();
    let count = live.world.dimension.section_count();
    for cz in [-1, 0] {
        for cx in [-1, 0] {
            let sections = (0..count)
                .map(|index| {
                    let state = if index.is_multiple_of(2) { 0 } else { 1 };
                    megu_client::world::StoredSection {
                        palette: megu_kernel::PalettedSection::new_single_bounded(
                            state,
                            live.world.state_count,
                        )
                        .unwrap(),
                        block_light: megu_client_mesh::CompactLight::Uniform(0),
                        sky_light: megu_client_mesh::CompactLight::Uniform(0),
                        biomes: [0; 64],
                        has_non_air: state != 0,
                    }
                })
                .collect();
            live.world.columns.insert(
                (cx, cz),
                megu_client::world::ChunkColumn { cx, cz, sections },
            );
        }
    }
    assert_eq!(min_sy, -4);
    live.step_nature_ambience(0.05);
    assert_eq!(live.nature_ambience_scan_stats().2, 0);
}
