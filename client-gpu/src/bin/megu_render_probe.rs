// SPDX-License-Identifier: LGPL-3.0-or-later
#![forbid(unsafe_code)]

//! Native production 3D Render & 2D Texture/Model Differential Probe (`megu_render_probe`).
//!
//! Exercises Megu's REAL production asset loaders, blockstate model baker,
//! section mesher, visibility graph culler, lighting engine, and 16x16 lightmap
//! against the pinned Vanilla 1.21.1 client JAR and writes a canonical JSON
//! report consumed by `tools/render_parity/runner.py`.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::Path;

use megu_client::lod::{LodConfig, LodManager, LodTier};
use megu_client::world::{block_state_base_name, BlockTable};
use megu_client_mesh::generated_gpu_schema::{
    GpuSectionResidencyRecord, Quad8bGpuLight, Quad8bGpuLightFields,
};
use megu_client_gpu::lightmap::{lightmap_rgba, LightTextureParams};
use megu_client_gpu::vanilla_assets_bridge::load_runtime_assets;
use megu_client_gpu::vanilla_gui_sprites::{load_gui_stack, ALL_GUI_SPRITES};
use megu_client_gpu::vanilla_jar::resolve_vanilla_atlas_from_paths;
use megu_client_gpu::vanilla_world_assets::VanillaColormap;
use megu_client_mesh::{
    mesh_section, Block, BlockShape, Direction, FaceVisibility, GraphCuller, Light, Sample,
    Section, SectionCoord, SectionGraph, ALL_FACES, CUTOUT, FACE_CELLS, OPAQUE, SECTION_CELLS,
    THROUGH_ALL, TRANSLUCENT, WATERLOGGED,
};
use megu_kernel::{LightEdit, LightEngine, LightFact, LightKind};

fn j_esc(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn check_entry(
    out: &mut String,
    first: &mut bool,
    id: &str,
    ok: bool,
    failure_cat: &str,
    expected: &str,
    actual: &str,
    detail: &str,
) {
    if !*first {
        out.push(',');
    }
    *first = false;
    out.push_str("{\"id\":");
    j_esc(id, out);
    out.push_str(&format!(",\"ok\":{ok},\"failure_category\":"));
    j_esc(failure_cat, out);
    out.push_str(",\"expected\":");
    j_esc(expected, out);
    out.push_str(",\"actual\":");
    j_esc(actual, out);
    out.push_str(",\"detail\":");
    j_esc(detail, out);
    out.push('}');
}

fn has_east_face_at(quads: &[megu_client_mesh::Quad], x: u8, y: u8, z: u8) -> bool {
    let target_x = f32::from(x) + 1.0;
    let cy = f32::from(y) + 0.5;
    let cz = f32::from(z) + 0.5;
    quads.iter().any(|q| {
        if q.direction != Direction::East {
            return false;
        }
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        let mut min_z = f32::INFINITY;
        let mut max_z = f32::NEG_INFINITY;
        let mut on_plane = true;
        for p in &q.positions {
            if (p[0] - target_x).abs() > 0.05 {
                on_plane = false;
            }
            min_y = min_y.min(p[1]);
            max_y = max_y.max(p[1]);
            min_z = min_z.min(p[2]);
            max_z = max_z.max(p[2]);
        }
        on_plane && cy >= min_y && cy <= max_y && cz >= min_z && cz <= max_z
    })
}

fn find_btable_block(block_table: &BlockTable, exact_or_prefix: &str) -> Option<Block> {
    for sid in 0..block_table.state_count() as u32 {
        if let Some(sname) = block_table.state_name(sid) {
            if sname == exact_or_prefix || sname.starts_with(exact_or_prefix) {
                return Some(block_table.mesh_block(sid));
            }
        }
    }
    None
}

fn run_culling_3d_probes(block_table: &BlockTable, out: &mut String) {
    out.push('[');
    let mut first = true;
    let lit = Light::new(0, 15);
    let stone = Block::opaque_cube(1);
    let glass = Block {
        state_id: 2,
        flags: CUTOUT,
        occlusion: 0,
        ..Block::AIR
    };
    let water = Block {
        state_id: 3,
        flags: TRANSLUCENT,
        occlusion: 0,
        fluid_kind: 1,
        fluid_level: 0,
        ..Block::AIR
    };
    let slab = Block {
        state_id: 4,
        flags: OPAQUE,
        occlusion: Direction::Down.bit(),
        ..Block::AIR
    }
    .with_shape(BlockShape::SlabBottom);
    let stair = Block {
        state_id: 5,
        flags: OPAQUE,
        occlusion: Direction::Down.bit(),
        ..Block::AIR
    }
    .with_shape(BlockShape::Stair);
    let fence = Block {
        state_id: 6,
        flags: OPAQUE,
        occlusion: 0,
        ..Block::AIR
    }
    .with_shape(BlockShape::FencePost);
    let leaves = Block {
        state_id: 7,
        flags: CUTOUT,
        occlusion: 0,
        ..Block::AIR
    };
    let door = Block {
        state_id: 8,
        flags: CUTOUT,
        occlusion: 0,
        ..Block::AIR
    }
    .with_shape(BlockShape::DoorPanel);
    let thin = Block {
        state_id: 9,
        flags: OPAQUE,
        occlusion: 0,
        ..Block::AIR
    }
    .with_shape(BlockShape::ThinLayer);

    // 1. Adjacency face-culling matrix (stone at (8,8,8) vs neighbor at (9,8,8))
    let adj_cases: [(&str, Block, bool); 9] = [
        ("stone_vs_air_keeps_face", Block::AIR, true),
        ("stone_vs_opaque_culls_face", stone, false),
        ("stone_vs_glass_keeps_face", glass, true),
        ("stone_vs_water_keeps_face", water, true),
        ("stone_vs_slab_keeps_face", slab, true),
        ("stone_vs_stair_keeps_face", stair, true),
        ("stone_vs_fence_keeps_face", fence, true),
        ("stone_vs_leaves_keeps_face", leaves, true),
        ("stone_vs_door_keeps_face", door, true),
    ];
    for (name, neighbor, expect_face) in adj_cases {
        let mut sec = Section::filled(Block::AIR, lit);
        sec.set(8, 8, 8, stone, lit);
        sec.set(9, 8, 8, neighbor, lit);
        let quads = mesh_section(&sec.view());
        let got = has_east_face_at(&quads, 8, 8, 8);
        check_entry(
            out,
            &mut first,
            name,
            got == expect_face,
            "black_hole_face_cull",
            if expect_face { "face_present" } else { "face_culled" },
            if got { "face_present" } else { "face_culled" },
            &format!("Stone +X face against {name}: expected={expect_face}, got={got}"),
        );
    }

    // 2. Chunk/section boundary seam culling (stone at x=15, neighbor border at x=0)
    for (name, neighbor, expect_face) in [
        ("seam_border_air_keeps_face", Block::AIR, true),
        ("seam_border_opaque_culls_face", stone, false),
        ("seam_border_glass_keeps_face", glass, true),
    ] {
        let mut sec = Section::filled(Block::AIR, lit);
        sec.set(15, 8, 8, stone, lit);
        let mut border = [Sample::new(Block::AIR, lit); FACE_CELLS];
        border[Direction::East.border_index([15, 8, 8])] = Sample::new(neighbor, lit);
        let mut view = sec.view();
        view.borders[Direction::East as usize] = Some(&border);
        let quads = mesh_section(&view);
        let got = has_east_face_at(&quads, 15, 8, 8);
        check_entry(
            out,
            &mut first,
            name,
            got == expect_face,
            "black_hole_chunk_seam",
            if expect_face { "face_present" } else { "face_culled" },
            if got { "face_present" } else { "face_culled" },
            &format!("Section boundary x=15 +X face ({name}): expected={expect_face}, got={got}"),
        );
    }

    // 3. FaceVisibility wall-with-window checks (solid stone plane at x=8 with 1 window block)
    let vis_cases: [(&str, Block, bool); 7] = [
        ("vis_solid_wall_seals", stone, false),
        ("vis_air_window_open", Block::AIR, true),
        ("vis_glass_window_open", glass, true),
        ("vis_water_window_open", water, true),
        ("vis_slab_window_open", slab, true),
        ("vis_stair_window_open", stair, true),
        ("vis_thin_window_open", thin, true),
    ];
    for (name, window_blk, expect_open) in vis_cases {
        let mut blocks = [Block::AIR; SECTION_CELLS];
        for y in 0..16 {
            for z in 0..16 {
                blocks[(y << 8) | (z << 4) | 8] = stone;
            }
        }
        blocks[(8 << 8) | (8 << 4) | 8] = window_blk;
        let vis = FaceVisibility::compute(&blocks);
        let open = vis.is_connected(Direction::West, Direction::East);
        check_entry(
            out,
            &mut first,
            name,
            open == expect_open,
            "black_hole_vis_occlusion",
            if expect_open { "west_to_east_open" } else { "west_to_east_sealed" },
            if open { "west_to_east_open" } else { "west_to_east_sealed" },
            &format!("FaceVisibility wall-with-window ({name}): expected_open={expect_open}, got={open}"),
        );
    }

    // 4. Multi-section L-shaped cave tunnel in GraphCuller::search (no false occlusion)
    let planes = [[0.0f32, 0.0, 0.0, 1.0]; 6]; // All-passing frustum
    let start = SectionCoord(0, 0, 0);
    let mut graphs: BTreeMap<SectionCoord, SectionGraph> = BTreeMap::new();
    let tunnel = [
        SectionCoord(0, 0, 0),
        SectionCoord(1, 0, 0),
        SectionCoord(1, 0, 1),
        SectionCoord(1, 1, 1),
    ];
    for &c in &tunnel {
        graphs.insert(c, SectionGraph { through: THROUGH_ALL, renderable: true });
    }
    let res = GraphCuller::new(start, &planes).search(graphs);
    let vis_set: BTreeSet<SectionCoord> = res.visible.into_iter().collect();
    let all_found = tunnel.iter().all(|c| vis_set.contains(c));
    check_entry(
        out,
        &mut first,
        "graph_culler_l_cave_reachable",
        all_found,
        "black_hole_vis_occlusion",
        "4_cave_sections_visible",
        &format!("{}_sections_visible", vis_set.len()),
        &format!("L-shaped cave sections visible: found={}/4", vis_set.len()),
    );

    // 5. Real production BlockTable -> mesh_section black-hole regression matrix
    let real_stone = find_btable_block(block_table, "minecraft:stone").unwrap_or(stone);
    let real_cases: [(&str, &str, bool); 9] = [
        ("prod_stone_vs_mangrove_roots_keeps_face", "minecraft:mangrove_roots[", true),
        ("prod_stone_vs_barrier_keeps_face", "minecraft:barrier[", true),
        ("prod_stone_vs_shulker_box_keeps_face", "minecraft:shulker_box[", true),
        ("prod_stone_vs_glass_keeps_face", "minecraft:glass", true),
        ("prod_stone_vs_oak_leaves_keeps_face", "minecraft:oak_leaves[", true),
        ("prod_stone_vs_oak_slab_bottom_keeps_face", "minecraft:oak_slab[type=bottom,", true),
        ("prod_stone_vs_oak_slab_double_culls_face", "minecraft:oak_slab[type=double,", false),
        ("prod_stone_vs_melon_culls_face", "minecraft:melon", false),
        ("prod_stone_vs_pumpkin_culls_face", "minecraft:pumpkin", false),
    ];
    for (name, state_pat, expect_face) in real_cases {
        let Some(neighbor) = find_btable_block(block_table, state_pat) else {
            check_entry(
                out,
                &mut first,
                name,
                false,
                "black_hole_face_cull",
                "state_found",
                "missing",
                &format!("Production BlockTable missing state matching {state_pat}"),
            );
            continue;
        };
        let mut sec = Section::filled(Block::AIR, lit);
        sec.set(8, 8, 8, real_stone, lit);
        sec.set(9, 8, 8, neighbor, lit);
        let quads = mesh_section(&sec.view());
        let got = has_east_face_at(&quads, 8, 8, 8);
        check_entry(
            out,
            &mut first,
            name,
            got == expect_face,
            "black_hole_face_cull",
            if expect_face { "face_present" } else { "face_culled" },
            if got { "face_present" } else { "face_culled" },
            &format!("Production BlockTable stone +X vs {state_pat}: expected={expect_face}, got={got}"),
        );
    }

    // 6. Full/LoD boundary seam & black-hole prevention + single-source GPU residency schema
    let mut lod = LodManager::new(LodConfig {
        full_detail_radius: 4,
        fine_lod_radius: 12,
        coarse_lod_radius: 24,
        ..LodConfig::default()
    });
    let mut solid_sec = Section::filled(Block::AIR, lit);
    solid_sec.set(8, 8, 8, real_stone, lit);
    let view = solid_sec.view();
    let _ = lod.insert_column(1, 0, &[view]);
    let _ = lod.insert_column(2, 0, &[view]);
    let _ = lod.insert_column(6, 0, &[view]);
    let loaded_full: std::collections::HashSet<(i32, i32)> = [(1, 0)].into_iter().collect();
    let active = lod.active_lod_columns((0, 0), &loaded_full);
    let has_loaded_dup = active.iter().any(|c| (c.cx, c.cz) == (1, 0));
    let has_unloaded_fill = active.iter().any(|c| (c.cx, c.cz) == (2, 0) && c.tier == LodTier::Fine);
    let has_horizon = active.iter().any(|c| (c.cx, c.cz) == (6, 0) && c.tier == LodTier::Fine);
    check_entry(
        out,
        &mut first,
        "lod_full_detail_strictly_excluded",
        !has_loaded_dup,
        "lod_z_fighting",
        "excluded",
        if has_loaded_dup { "duplicate_drawn" } else { "excluded" },
        "Full-detail resident column (1,0) must never emit duplicate LOD geometry",
    );
    check_entry(
        out,
        &mut first,
        "lod_unloaded_in_radius_no_black_hole",
        has_unloaded_fill && has_horizon,
        "black_hole_chunk_seam",
        "fine_lod_covered",
        if has_unloaded_fill && has_horizon { "fine_lod_covered" } else { "black_hole" },
        "Unmeshed column (2,0) inside full radius and horizon column (6,0) must stay LOD-covered",
    );
    let q_in = Quad8bGpuLightFields {
        x: 15,
        y: 14,
        z: 13,
        w_m1: 7,
        h_m1: 3,
        ao4: 0xA5,
        uv_rot: 2,
        flip_u: 1,
        aux: 0,
        material_id: 546,
        tint_idx: 12,
        block_light: 14,
        sky_light: 15,
    };
    let q_out = Quad8bGpuLight::try_pack(q_in).map(Quad8bGpuLight::unpack);
    let res = GpuSectionResidencyRecord {
        origin_x: 16,
        origin_y: 64,
        origin_z: -32,
        resident_mask: 0x0001_0001,
        quad_offset: 0,
        quad_count: 128,
        vis_and_lod: 0,
        light_vol_offset: u32::MAX,
    };
    let schema_ok = std::mem::size_of::<Quad8bGpuLight>() == 8
        && std::mem::size_of::<GpuSectionResidencyRecord>() == 32
        && q_out == Some(q_in)
        && (res.resident_mask & 1) == 1;
    check_entry(
        out,
        &mut first,
        "gpu_schema_quad8b_and_residency_parity",
        schema_ok,
        "gpu_schema_drift",
        "8B_quad_32B_residency_ok",
        if schema_ok { "8B_quad_32B_residency_ok" } else { "drift" },
        "Generated Quad8bGpuLight (8B) and GpuSectionResidencyRecord (32B) bit-exact round-trip",
    );
    out.push(']');
}

fn read_nibble(sec: &[u8], x: usize, y: usize, z: usize) -> u8 {
    let idx = (y << 8) | (z << 4) | x;
    let byte = sec[idx >> 1];
    if idx & 1 == 0 { byte & 0x0f } else { (byte >> 4) & 0x0f }
}

fn run_lighting_3d_probes(out: &mut String) {
    out.push('[');
    let mut first = true;
    let min_y = -64i32;
    let height = 384u32;
    let air = LightFact { opacity: 0, emission: 0, occlusion: [0; 6] };
    let solid = LightFact { opacity: 15, emission: 0, occlusion: [0x0f; 6] };
    let torch = LightFact { opacity: 0, emission: 14, occlusion: [0; 6] };
    let leaf = LightFact { opacity: 1, emission: 0, occlusion: [0; 6] };

    let mut eng = LightEngine::new(min_y, height, true).expect("light engine");
    let cells_per_chunk = eng.cells_per_chunk();
    let mut c0 = vec![air; cells_per_chunk];
    let mut c1 = vec![air; cells_per_chunk];
    // Solid floor at y = 63 (local_y = 63 - (-64) = 127)
    let floor_ly = (63 - min_y) as usize;
    for z in 0..16 {
        for x in 0..16 {
            let idx = (floor_ly << 8) | (z << 4) | x;
            c0[idx] = solid;
            c1[idx] = solid;
        }
    }
    eng.load_chunk(0, 0, &c0).expect("chunk 0,0");
    eng.load_chunk(1, 0, &c1).expect("chunk 1,0");

    // Section index in LightEngine: index 0 is 1 section below min_y (-80..-65),
    // so y=64..79 is section index = (64 - (-64))/16 + 1 = 8 + 1 = 9.
    let sec_idx_64 = ((64 - min_y) / 16 + 1) as usize;
    let sky_sec = eng.section(0, 0, LightKind::Sky, sec_idx_64).expect("sky sec");
    let sky_surface = read_nibble(&sky_sec, 8, 0, 8);
    check_entry(
        out,
        &mut first,
        "sky_light_reaches_surface_15",
        sky_surface == 15,
        "light_blackout",
        "15",
        &sky_surface.to_string(),
        &format!("Open sky light at (8,64,8) = {sky_surface}"),
    );

    // Torch at chunk seam (x=15, y=64, z=8) must bleed into neighbor chunk (1,0) at (0,64,8)=13, (1,64,8)=12
    let _ = eng.apply_edits(&[LightEdit { x: 15, y: 64, z: 8, fact: torch }]);
    let blk_c1 = eng.section(1, 0, LightKind::Block, sec_idx_64).expect("blk c1");
    let seam_0 = read_nibble(&blk_c1, 0, 0, 8);
    let seam_1 = read_nibble(&blk_c1, 1, 0, 8);
    check_entry(
        out,
        &mut first,
        "torch_crosses_chunk_seam",
        seam_0 == 13 && seam_1 == 12,
        "light_blackout",
        "13,12",
        &format!("{seam_0},{seam_1}"),
        &format!("Torch at x=15 -> neighbor x=0:{seam_0}, x=1:{seam_1}"),
    );

    // Leaf canopy (opacity=1) at y=66 must reduce sky light by 1 (15 -> 14), NOT pitch black (0)
    let _ = eng.apply_edits(&[LightEdit { x: 4, y: 66, z: 4, fact: leaf }]);
    let sky_after_leaf = eng.section(0, 0, LightKind::Sky, sec_idx_64).expect("sky leaf");
    let under_leaf = read_nibble(&sky_after_leaf, 4, 1, 4); // y=65 directly below leaf at y=66
    check_entry(
        out,
        &mut first,
        "leaf_attenuates_by_1_not_black",
        under_leaf == 14,
        "light_blackout",
        "14",
        &under_leaf.to_string(),
        &format!("Sky light directly under single leaf block = {under_leaf}"),
    );

    // Lightmap 16x16 sanity: monotonic, dark floor > 0, full bright near 255
    let params = LightTextureParams::default();
    let dark = lightmap_rgba(&params, 0, 0);
    let sky15 = lightmap_rgba(&params, 0, 15);
    let blk15 = lightmap_rgba(&params, 15, 0);
    let lm_ok = dark[0] > 0 && sky15[0] > dark[0] && blk15[0] > dark[0] && sky15[3] == 255;
    check_entry(
        out,
        &mut first,
        "lightmap_16x16_non_blackout_monotonic",
        lm_ok,
        "light_blackout",
        "dark>0 && sky15>dark && blk15>dark",
        &format!("dark={dark:?} sky15={sky15:?} blk15={blk15:?}"),
        "16x16 LightTexture monotonicity and non-zero darkness floor",
    );
    out.push(']');
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 5 {
        eprintln!("usage: megu_render_probe <jar_path> <assets_dir> <states_tsv> <out_json>");
        std::process::exit(2);
    }
    let jar_path = Path::new(&args[1]);
    let assets_dir = Path::new(&args[2]);
    let states_tsv = Path::new(&args[3]);
    let out_json = Path::new(&args[4]);

    // Install repo-local assets/vanilla_graphics_facts_1211.json first so OnceLock
    // does not pick up a stale ~/.minecraft/assets copy during load_runtime_assets.
    let block_table =
        BlockTable::load_for_game_dir(Path::new("."), Some(Path::new("assets/blocks_1211.json")));
    let (blocks_decoded, _report) = resolve_vanilla_atlas_from_paths("blocks", Some(jar_path), &[]);
    let runtime = load_runtime_assets(Some(jar_path), Some(assets_dir), Some("17"), &[], "en_us");
    let gui_stack = load_gui_stack(Some(jar_path), &[]);

    let atlas_keys: BTreeSet<String> = blocks_decoded
        .keys()
        .flat_map(|k| {
            let bare = k.strip_prefix("minecraft:").unwrap_or(k.as_str()).to_string();
            [k.clone(), bare]
        })
        .collect();

    let mut out = String::with_capacity(512 * 1024);
    out.push_str("{\"schema\":\"megu-render-probe/1\",\"blocks_atlas\":{");
    for (i, (k, tex)) in blocks_decoded.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let bare = k.strip_prefix("minecraft:").unwrap_or(k.as_str());
        j_esc(bare, &mut out);
        out.push_str(&format!(":{{\"w\":{},\"h\":{}}}", tex.0, tex.1));
    }
    out.push_str("},\"runtime_assets\":{\"entity_procedural_paths\":[");
    for (i, p) in runtime.entity_atlas.procedural_paths().iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        j_esc(p, &mut out);
    }
    out.push_str("],\"particle_procedural_paths\":[");
    for (i, p) in runtime.particle_atlas.procedural_paths().iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        j_esc(p, &mut out);
    }
    out.push_str(&format!(
        "],\"gui_sprites_procedural\":{},\"atlas_extras_fallback_count\":{},\"atlas_extras_jar_count\":{},\"gui_panorama\":{},\"loaded_blockstates\":{},\"loaded_models\":{}}},\"gui_nine_slices\":{{",
        runtime.gui_sprites_procedural,
        runtime.atlas_extras.fallback_count(),
        runtime.atlas_extras.from_jar_count(),
        runtime.gui_panorama,
        runtime.block_models.loaded_blockstates(),
        runtime.block_models.loaded_models(),
    ));
    let mut ns_first = true;
    for &sid in &ALL_GUI_SPRITES {
        if let Some(b) = gui_stack.nine_slice_border(sid) {
            if let Some(rest) = sid
                .jar_entry()
                .strip_prefix("assets/minecraft/textures/gui/sprites/")
                .and_then(|s| s.strip_suffix(".png"))
            {
                if !ns_first {
                    out.push(',');
                }
                ns_first = false;
                j_esc(rest, &mut out);
                out.push_str(&format!(
                    ":{{\"left\":{},\"top\":{},\"right\":{},\"bottom\":{}}}",
                    b.left, b.top, b.right, b.bottom
                ));
            }
        }
    }
    out.push_str("},\"blockstate_models\":{");
    let tsv = fs::read_to_string(states_tsv).expect("read states tsv");
    let mut bm_first = true;
    for line in tsv.lines() {
        let Some((_bname, state_str)) = line.split_once('\t') else {
            continue;
        };
        if !bm_first {
            out.push(',');
        }
        bm_first = false;
        let quads = runtime
            .block_models
            .bake_state_quads_at(state_str, [0, 64, 0])
            .unwrap_or_default();
        let mut bad_uv = 0usize;
        let mut bad_normal = 0usize;
        let mut missing_tex: BTreeSet<String> = BTreeSet::new();
        for q in &quads {
            let uv_ok = q.uv.iter().all(|p| {
                p[0].is_finite()
                    && p[1].is_finite()
                    && p[0] >= -0.01
                    && p[0] <= 16.01
                    && p[1] >= -0.01
                    && p[1] <= 16.01
            });
            if !uv_ok {
                bad_uv += 1;
            }
            let nlen2 = q.normal[0] * q.normal[0] + q.normal[1] * q.normal[1] + q.normal[2] * q.normal[2];
            if !nlen2.is_finite() || nlen2 < 0.25 {
                bad_normal += 1;
            }
            let t = q.texture.strip_prefix("minecraft:").unwrap_or(&q.texture);
            if !t.is_empty() && !atlas_keys.contains(t) {
                missing_tex.insert(t.to_owned());
            }
        }
        j_esc(state_str, &mut out);
        out.push_str(&format!(
            ":{{\"quad_count\":{},\"bad_uv_quads\":{},\"bad_normal_quads\":{},\"missing_textures\":[",
            quads.len(),
            bad_uv,
            bad_normal
        ));
        for (mi, mt) in missing_tex.iter().enumerate() {
            if mi > 0 {
                out.push(',');
            }
            j_esc(mt, &mut out);
        }
        out.push_str("]}");
    }

    // Production BlockTable audit across ALL ~26,684 Vanilla 1.21.1 block states
    out.push_str("},\"block_table\":{");
    #[derive(Default)]
    struct BtAgg {
        any_opaque: bool,
        any_opaque_full: bool,
        any_full_occlusion: bool,
        default_opaque_full: bool,
        default_full_occlusion: bool,
        seen: bool,
        wl_missing: usize,
    }
    let mut agg: BTreeMap<String, BtAgg> = BTreeMap::new();
    for sid in 0..block_table.state_count() as u32 {
        let Some(sname) = block_table.state_name(sid) else {
            continue;
        };
        let base = block_state_base_name(sname);
        let short = base.strip_prefix("minecraft:").unwrap_or(base).to_owned();
        let blk = block_table.mesh_block(sid);
        let is_opaque = blk.flags & OPAQUE != 0;
        let is_full_occ = (blk.occlusion & ALL_FACES) == ALL_FACES;
        let is_opaque_full = is_opaque && is_full_occ;
        let entry = agg.entry(short).or_default();
        if !entry.seen {
            entry.seen = true;
            entry.default_opaque_full = is_opaque_full;
            entry.default_full_occlusion = is_full_occ;
        }
        entry.any_opaque |= is_opaque;
        entry.any_opaque_full |= is_opaque_full;
        entry.any_full_occlusion |= is_full_occ;
        if sname.contains("waterlogged=true") && (blk.flags & WATERLOGGED) == 0 {
            entry.wl_missing += 1;
        }
    }
    for (bi, (bname, a)) in agg.iter().enumerate() {
        if bi > 0 {
            out.push(',');
        }
        j_esc(bname, &mut out);
        out.push_str(&format!(
            ":{{\"any_opaque\":{},\"any_opaque_full\":{},\"any_full_occlusion\":{},\"default_opaque_full\":{},\"default_full_occlusion\":{},\"waterlogged_missing_fluid\":{}}}",
            a.any_opaque, a.any_opaque_full, a.any_full_occlusion, a.default_opaque_full, a.default_full_occlusion, a.wl_missing
        ));
    }

    // 2D Colormap & BER entity texture checks
    out.push_str("},\"asset_checks\":[");
    let mut ac_first = true;
    let grass_cm = runtime.world_assets.colormap(VanillaColormap::Grass);
    let foliage_cm = runtime.world_assets.colormap(VanillaColormap::Foliage);
    let plains_rgb = runtime.world_assets.sample_biome_tint(0.8, 0.4);
    check_entry(
        &mut out,
        &mut ac_first,
        "colormaps_256x256_and_plains_tint",
        grass_cm.width == 256 && grass_cm.height == 256 && foliage_cm.width == 256 && foliage_cm.height == 256 && plains_rgb[1] > plains_rgb[0],
        "texture_dim_mismatch",
        "256x256 & green>red",
        &format!("grass={}x{} foliage={}x{} plains={plains_rgb:?}", grass_cm.width, grass_cm.height, foliage_cm.width, foliage_cm.height),
        "Vanilla grass/foliage 256x256 colormaps and Plains biome tint",
    );
    let ber_names = [
        "chest", "ender_chest", "bell", "conduit", "enchanting_table", "shulker", "bed", "sign", "banner",
    ];
    let missing_bers: Vec<&str> = ber_names
        .iter()
        .copied()
        .filter(|n| runtime.entity_atlas.ber_uv(n).is_none())
        .collect();
    check_entry(
        &mut out,
        &mut ac_first,
        "ber_entity_textures_in_atlas",
        missing_bers.is_empty(),
        "texture_missing",
        "0_missing_bers",
        &format!("{missing_bers:?}"),
        "Vanilla BlockEntityRenderer textures resolved in VanillaEntityTextureAtlas",
    );
    out.push_str("],\"culling_3d\":");
    run_culling_3d_probes(&block_table, &mut out);
    out.push_str(",\"lighting_3d\":");
    run_lighting_3d_probes(&mut out);
    out.push('}');

    if let Some(parent) = out_json.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(out_json, out).expect("write probe json");
}
