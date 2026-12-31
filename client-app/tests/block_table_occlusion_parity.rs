// SPDX-License-Identifier: LGPL-3.0-or-later
//! Regression tests for Vanilla 1.21.1 `BlockTable` occlusion parity.
//!
//! Ensures full-cube `.noOcclusion()` blocks (`light_block < 15`, e.g.
//! `mangrove_roots`, `barrier`, `shulker_box`) are never classified as
//! `OPAQUE` or given `ALL_FACES` occlusion (which culls neighbor faces into
//! 3D black holes), and that solid full cubes (`melon`, `pumpkin`, double
//! slabs) keep `OPAQUE | ALL_FACES`.

use std::path::Path;

use megu_client::world::BlockTable;
use megu_client_mesh::{ALL_FACES, CUTOUT, OPAQUE};

#[test]
fn non_occluding_full_cube_with_light_block_lt_15_never_occludes_neighbors() {
    // State 0: solid full cube with light_block=15 -> OPAQUE | ALL_FACES.
    // State 1: full cube with light_block=1 (Vanilla `.noOcclusion()` like
    // mangrove_roots / barrier / shulker_box) -> CUTOUT, occlusion=0.
    // State 2: partial block (DOWN face only) with light_block=0 -> CUTOUT, occlusion=DOWN.
    let raw = br#"{
        "blocks": [
            ["minecraft:test_opaque", 0, 1],
            ["minecraft:test_no_occlude_full", 1, 1],
            ["minecraft:test_bottom_slab", 2, 1]
        ],
        "flags": [8, 8, 8],
        "full_sides": [63, 63, 1],
        "light_block": [15, 1, 0],
        "shapes": [
            {"min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 1.0]},
            {"min": [0.0, 0.0, 0.0], "max": [1.0, 0.5, 1.0]}
        ],
        "collision_shapes": [[0], [0], [1]]
    }"#;
    let table = BlockTable::from_json_bytes(raw).expect("synthetic block states parse");

    let opaque = table.mesh_block(0);
    assert_ne!(opaque.flags & OPAQUE, 0, "solid light_block=15 must be OPAQUE");
    assert_eq!(opaque.occlusion & ALL_FACES, ALL_FACES);

    let no_occ = table.mesh_block(1);
    assert_eq!(
        no_occ.flags & OPAQUE,
        0,
        "full-cube light_block<15 must not be OPAQUE"
    );
    assert_ne!(no_occ.flags & CUTOUT, 0);
    assert_eq!(
        no_occ.occlusion & ALL_FACES,
        0,
        "full-cube light_block<15 must not carry ALL_FACES occlusion (3D black hole)"
    );

    let slab = table.mesh_block(2);
    assert_eq!(slab.flags & OPAQUE, 0);
    assert_eq!(slab.occlusion & ALL_FACES, 1, "bottom slab keeps DOWN face occlusion");
}

#[test]
fn vanilla_1211_block_table_prevents_black_hole_occlusion() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root");
    let states_path = repo_root.join("assets/block_states_1211.json");
    let blocks_path = repo_root.join("assets/blocks_1211.json");
    if !states_path.is_file() || !blocks_path.is_file() {
        return;
    }

    let table = BlockTable::load_for_game_dir(repo_root, Some(&blocks_path));
    let find = |pat: &str| {
        (0..table.state_count() as u32)
            .find(|&sid| {
                table
                    .state_name(sid)
                    .is_some_and(|n| n == pat || n.starts_with(pat))
            })
            .map(|sid| table.mesh_block(sid))
            .unwrap_or_else(|| panic!("missing state matching {pat}"))
    };

    for pat in [
        "minecraft:mangrove_roots[",
        "minecraft:barrier[",
        "minecraft:shulker_box[",
        "minecraft:white_shulker_box[",
    ] {
        let b = find(pat);
        assert_eq!(b.flags & OPAQUE, 0, "{pat} must not be OPAQUE");
        assert_eq!(
            b.occlusion & ALL_FACES,
            0,
            "{pat} must have 0 face occlusion to prevent 3D black holes"
        );
    }

    for pat in [
        "minecraft:stone",
        "minecraft:melon",
        "minecraft:pumpkin",
        "minecraft:oak_slab[type=double,",
    ] {
        let b = find(pat);
        assert_ne!(b.flags & OPAQUE, 0, "{pat} must be OPAQUE");
        assert_eq!(
            b.occlusion & ALL_FACES,
            ALL_FACES,
            "{pat} must occlude all 6 faces"
        );
    }

    for pat in ["minecraft:melon_stem[", "minecraft:pumpkin_stem["] {
        let b = find(pat);
        assert_eq!(b.flags & OPAQUE, 0, "{pat} must not be OPAQUE");
        assert_eq!(b.occlusion & ALL_FACES, 0, "{pat} must not occlude faces");
    }
}
