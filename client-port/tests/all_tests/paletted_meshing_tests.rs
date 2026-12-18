// SPDX-License-Identifier: LGPL-3.0-or-later
//! Lane M52-B: zero-copy paletted meshing parity.
//!
//! A section's wire palette holds a handful of distinct `Block` values for its
//! 4,096 cells. Keeping that compact storage all the way to the mesher (instead
//! of expanding it into a 64 KiB `[Block; SECTION_CELLS]` and re-deriving every
//! per-cell predicate 4,096 times) is only allowed to change what it costs, not
//! what it produces. Every check below therefore builds the *same* 4,096 cells
//! twice — dense, and as the `SectionBlocks::Palette`/`Uniform` form — and
//! compares the whole packed mesh, the visibility graph and the cheap
//! classification answers byte for byte.
//!
//! Palette widths are covered on both sides of every representation threshold
//! (`<= 16` → `U4`, `<= 256` → `U8`, otherwise `U16`), with opaque, same-state
//! cull, slab, cross-plant, cutout, translucent and water cells plus non-uniform
//! light so greedy merging, AO and the fluid path all run.

use megu_client_mesh::{
    build_and_pack_section_mesh, Block, BlockShape, CompressedSection, FaceVisibility, Light,
    MeshCache, MissingNeighbor, Section, SectionBlocks, SectionCoord, ALL_FACES, CUTOUT,
    LIGHT_BYTES, OPAQUE, SAME_STATE_CULL, SECTION_CELLS, TRANSLUCENT, WATER,
};

const SKY: Light = Light::new(0, 15);

/// Deterministic xorshift64* PRNG — no external crates.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn stone(id: u32) -> Block {
    Block::opaque_cube(id)
}

/// An opaque full cube that also carries `SAME_STATE_CULL`, so the greedy pass
/// takes its cull-by-state branch.
fn culled_cube(id: u32) -> Block {
    Block {
        state_id: id,
        flags: OPAQUE | SAME_STATE_CULL,
        occlusion: ALL_FACES,
        ..Block::AIR
    }
}

fn glass(id: u32) -> Block {
    Block {
        state_id: id,
        flags: TRANSLUCENT,
        ..Block::AIR
    }
}

fn cutout(id: u32) -> Block {
    Block {
        state_id: id,
        flags: CUTOUT,
        ..Block::AIR
    }
}

fn water(id: u32, level: u8) -> Block {
    Block {
        state_id: id,
        fluid_kind: WATER,
        fluid_level: level & 0x0f,
        ..Block::AIR
    }
}

fn slab(id: u32) -> Block {
    Block::opaque_cube(id).with_shape(BlockShape::SlabBottom)
}

fn cross(id: u32) -> Block {
    Block {
        state_id: id,
        flags: CUTOUT,
        ..Block::AIR
    }
    .with_shape(BlockShape::CrossPlant)
}

/// `distinct` block values spanning every mesher branch.
fn universe(distinct: usize) -> Vec<Block> {
    let mut blocks = Vec::with_capacity(distinct);
    for i in 0..distinct {
        blocks.push(match i % 7 {
            0 => stone(1 + i as u32),
            1 => culled_cube(1_000 + i as u32),
            2 => slab(2_000 + i as u32),
            3 => cross(3_000 + i as u32),
            4 => cutout(4_000 + i as u32),
            5 => glass(5_000 + i as u32),
            _ => water(9_000 + i as u32, (i % 8) as u8),
        });
    }
    blocks
}

/// A mixed 16³ section drawn from `universe`, with every face of the section
/// left partly open so all six direction buckets and the halo readers run.
fn dense_cells(universe: &[Block], seed: u64) -> Box<[Block; SECTION_CELLS]> {
    let mut rng = Rng(seed | 1);
    let mut blocks = Box::new([Block::AIR; SECTION_CELLS]);
    for y in 0..16usize {
        for z in 0..16usize {
            for x in 0..16usize {
                let on_face = x == 0 || y == 0 || z == 0 || x == 15 || y == 15 || z == 15;
                if on_face && rng.below(3) == 0 {
                    continue;
                }
                let pick = rng.below(universe.len() as u64) as usize;
                blocks[y * 256 + z * 16 + x] = universe[pick];
            }
        }
    }
    blocks
}

/// Non-uniform block and sky light, so no light row takes the all-dark skip.
fn light_arrays(seed: u64) -> ([u8; LIGHT_BYTES], [u8; LIGHT_BYTES]) {
    let mut rng = Rng(seed.wrapping_mul(31) | 1);
    let mut block_light = [0u8; LIGHT_BYTES];
    let mut sky_light = [0u8; LIGHT_BYTES];
    for byte in 0..LIGHT_BYTES {
        block_light[byte] = rng.next() as u8;
        sky_light[byte] = (rng.next() as u8 & 0xf0) | 0x0f;
    }
    (block_light, sky_light)
}

/// The compact storage a producer holding a palette would keep: first-seen
/// palette order plus the per-cell indices into it.
fn palette_form(blocks: &[Block; SECTION_CELLS]) -> SectionBlocks {
    let mut palette: Vec<Block> = Vec::with_capacity(16);
    let mut indices = [0u16; SECTION_CELLS];
    for (cell, &block) in blocks.iter().enumerate() {
        let index = match palette.iter().position(|&known| known == block) {
            Some(index) => index,
            None => {
                palette.push(block);
                palette.len() - 1
            }
        };
        indices[cell] = index as u16;
    }
    SectionBlocks::from_palette_indices(palette.into_boxed_slice(), &indices)
}

/// A 3×3×3 neighborhood where every section is either the dense array or its
/// palette form, with the same cells in both caches.
fn neighborhood(compact: bool, missing: MissingNeighbor, universe_size: usize) -> MeshCache {
    let mut cache = MeshCache::new(missing);
    for y in -1..=1i32 {
        for z in -1..=1i32 {
            for x in -1..=1i32 {
                let coord = SectionCoord(x, y, z);
                let seed = (((x + 4) as u64) << 40) | (((y + 4) as u64) << 20) | ((z + 4) as u64);
                let universe = universe(universe_size);
                let cells = dense_cells(&universe, seed);
                let (block_light, sky_light) = light_arrays(seed);
                let dense = CompressedSection::from(Section {
                    blocks: cells.clone(),
                    block_light,
                    sky_light,
                });
                let stored = if compact {
                    CompressedSection {
                        blocks: palette_form(&cells),
                        ..dense
                    }
                } else {
                    dense
                };
                cache.insert_compressed(coord, stored);
            }
        }
    }
    cache
}

/// Narrowest-index-width class of one compact section, as the byte count the
/// index array allocates.
fn expected_heap_bytes(palette_len: usize) -> usize {
    let index_bytes = if palette_len <= 16 {
        SECTION_CELLS / 2
    } else if palette_len <= 256 {
        SECTION_CELLS
    } else {
        SECTION_CELLS * std::mem::size_of::<u16>()
    };
    index_bytes + palette_len * std::mem::size_of::<Block>()
}

/// Differential parity for one palette width and one missing-neighbor policy:
/// the packed mesh, the visibility graph and the occlusion-relevant storage all
/// match the dense section holding the same cells.
fn assert_parity(label: &str, universe_size: usize, missing: MissingNeighbor) {
    let coord = SectionCoord(0, 0, 0);
    let dense_cache = neighborhood(false, missing, universe_size);
    let compact_cache = neighborhood(true, missing, universe_size);

    let dense_snapshot = dense_cache
        .snapshot_section_input(coord, 11)
        .expect("dense snapshot");
    let compact_snapshot = compact_cache
        .snapshot_section_input(coord, 11)
        .expect("palette snapshot");

    // The compact cache really holds compact storage, and meshing it does not
    // promote it to a dense array.
    let compact_center = compact_cache.section(coord).expect("compact center");
    assert!(
        compact_center.blocks.is_compact(),
        "{label}: center must stay compact"
    );
    assert_eq!(
        compact_center.blocks.dense_bytes(),
        0,
        "{label}: no dense array may be materialized"
    );
    let palette_len = compact_center
        .blocks
        .palette()
        .map_or(1, <[Block]>::len);
    assert_eq!(
        compact_center.blocks.heap_bytes(),
        expected_heap_bytes(palette_len),
        "{label}: compact storage must use the narrowest index width"
    );
    assert!(
        compact_center.blocks.heap_bytes() < SECTION_CELLS * std::mem::size_of::<Block>(),
        "{label}: compact storage must be smaller than the dense array"
    );

    assert_eq!(
        build_and_pack_section_mesh(&dense_snapshot),
        build_and_pack_section_mesh(&compact_snapshot),
        "{label}: packed mesh differs between Palette and Dense"
    );

    // Same cells, different storage: content equality is representation
    // independent, and the visibility graph must be too.
    let dense_center = dense_cache.section(coord).expect("dense center");
    assert_eq!(
        compact_center.blocks, dense_center.blocks,
        "{label}: cell content differs"
    );
    let dense_array = dense_center
        .blocks
        .as_dense()
        .expect("dense center must hold the array");
    assert_eq!(
        FaceVisibility::compute(dense_array),
        FaceVisibility::compute_blocks(&compact_center.blocks),
        "{label}: visibility graph differs"
    );

    // Every neighbor is compact too, so the halo readers went through
    // `SectionBlocks::cell`/`copy_face_samples` rather than an expansion.
    for y in -1..=1i32 {
        for z in -1..=1i32 {
            for x in -1..=1i32 {
                if [x, y, z] == [0, 0, 0] {
                    continue;
                }
                let neighbor = SectionCoord(x, y, z);
                let section = compact_cache.section(neighbor).expect("neighbor");
                assert!(
                    section.blocks.is_compact(),
                    "{label}: neighbor {neighbor:?} must stay compact"
                );
            }
        }
    }
}

#[test]
fn small_palette_sections_mesh_identically_to_dense() {
    // 6 distinct blocks: `U4` indices, the shape of nearly every terrain
    // section vanilla serves.
    for missing in [MissingNeighbor::Air, MissingNeighbor::Opaque] {
        assert_parity("small palette", 6, missing);
    }
}

#[test]
fn sixteen_entry_palette_sections_mesh_identically_to_dense() {
    // Exactly at the `U4` upper bound.
    assert_parity("u4 bound", 16, MissingNeighbor::Air);
}

#[test]
fn wide_palette_sections_mesh_identically_to_dense() {
    // 40 entries -> `U8`, and 300 entries -> `U16`.
    assert_parity("u8 palette", 40, MissingNeighbor::Air);
    assert_parity("u16 palette", 300, MissingNeighbor::Opaque);
}

#[test]
fn uniform_sections_resolve_in_constant_time_and_match_dense() {
    let coord = SectionCoord(0, 0, 0);
    for block in [stone(7), water(9_000, 0), glass(9), Block::AIR] {
        let mut dense_cache = MeshCache::new(MissingNeighbor::Air);
        let mut compact_cache = MeshCache::new(MissingNeighbor::Air);
        dense_cache.insert(coord, Section::filled(block, SKY));
        compact_cache.insert_compressed(coord, CompressedSection::uniform(block, SKY));
        let dense_snapshot = dense_cache
            .snapshot_section_input(coord, 3)
            .expect("dense snapshot");
        let compact_snapshot = compact_cache
            .snapshot_section_input(coord, 3)
            .expect("compact snapshot");
        assert_eq!(
            build_and_pack_section_mesh(&dense_snapshot),
            build_and_pack_section_mesh(&compact_snapshot),
            "uniform {block:?}: packed mesh differs"
        );
        let compact_center = compact_cache.section(coord).expect("center");
        assert_eq!(compact_center.blocks.heap_bytes(), 0);
        assert_eq!(
            FaceVisibility::compute_blocks(&compact_center.blocks),
            FaceVisibility::compute(&dense_cache.section(coord).expect("dense").expand().blocks),
            "uniform {block:?}: visibility graph differs"
        );
    }
}

#[test]
fn visibility_graph_matches_dense_across_storage_forms() {
    let mut rng = Rng(0xfeed_face_u64);
    let universe = universe(12);
    for seed in 0..8u64 {
        let mut blocks = Box::new([Block::AIR; SECTION_CELLS]);
        for y in 0..16usize {
            for z in 0..16usize {
                for x in 0..16usize {
                    let roll = rng.below(10);
                    if roll == 0 {
                        continue;
                    }
                    let pick = ((x * 7 + y * 3 + z * 5 + roll as usize) % universe.len()) as usize;
                    blocks[y * 256 + z * 16 + x] = universe[pick];
                }
            }
        }
        let compact = palette_form(&blocks);
        assert_eq!(
            FaceVisibility::compute(&blocks),
            FaceVisibility::compute_blocks(&compact),
            "seed {seed}: visibility graph differs"
        );
        // The uniform form of every cell in the section agrees with the dense
        // array holding exactly that cell.
        for block in [stone(3), water(9_000, 1), cutout(4), Block::AIR] {
            let uniform = SectionBlocks::Uniform(block);
            let dense = Box::new([block; SECTION_CELLS]);
            assert_eq!(
                FaceVisibility::compute(&dense),
                FaceVisibility::compute_blocks(&uniform),
                "uniform {block:?}: visibility graph differs"
            );
        }
    }
}

#[test]
fn all_blocks_cheap_answers_uniform_palette_and_dense() {
    let seals_sight = |block: Block| {
        block.flags & OPAQUE != 0 && block.occlusion & ALL_FACES == ALL_FACES
    };
    let renders = |block: Block| block.flags & (OPAQUE | CUTOUT | TRANSLUCENT) != 0;

    // Uniform answers from its single block, for any predicate.
    let air = SectionBlocks::Uniform(Block::AIR);
    let solid = SectionBlocks::Uniform(stone(5));
    assert!(air.all_blocks_cheap(|block| !renders(block)));
    assert!(!solid.all_blocks_cheap(|block| !renders(block)));
    assert!(solid.all_blocks_cheap(seals_sight));
    assert!(!air.all_blocks_cheap(seals_sight));

    // Palette answers over its entries, which is the same answer over the
    // cells because every cell is one of those entries.
    let mut mixed = Box::new([Block::AIR; SECTION_CELLS]);
    for (cell, block) in mixed.iter_mut().enumerate() {
        *block = if cell % 2 == 0 { stone(1) } else { glass(2) };
    }
    let palette = palette_form(&mixed);
    assert!(matches!(palette, SectionBlocks::Palette { .. }));
    assert!(palette.all_blocks_cheap(|block| block.flags & OPAQUE != 0 || block.flags & TRANSLUCENT != 0));
    assert!(!palette.all_blocks_cheap(seals_sight));

    // A dense array carries no cheap proof, so the answer is `false` for every
    // predicate — callers keep their conservative branch.
    let dense = SectionBlocks::Dense(mixed);
    assert!(!dense.all_blocks_cheap(|_| true));
    assert!(!dense.all_blocks_cheap(seals_sight));
}

#[test]
fn palette_blocks_round_trip_and_stay_compact() {
    let universe = universe(24);
    let cells = dense_cells(&universe, 0x1234_5678);
    let compact = palette_form(&cells);
    assert!(compact.is_compact());
    assert_eq!(
        &*compact.expand(),
        &*cells,
        "expanding the compact form must reproduce every cell"
    );
    for (cell, &block) in cells.iter().enumerate() {
        assert_eq!(compact.cell(cell), block, "cell {cell}");
    }

    // `palette_row`/`palette_index` agree with `cell` for every position.
    let palette = compact.palette().expect("palette entries");
    let mut indices = [0xffffu16; SECTION_CELLS];
    assert!(compact.unpack_palette_indices_into(&mut indices));
    for row in 0..SECTION_CELLS / 16 {
        let row_indices = compact.palette_row(row).expect("palette row");
        for (x, &index) in row_indices.iter().enumerate() {
            let cell = row * 16 + x;
            assert_eq!(compact.palette_index(cell), Some(index as usize));
            assert_eq!(indices[cell], index);
            assert_eq!(palette[index as usize], compact.cell(cell));
        }
    }

    // Dense and uniform storage answer `None`/`false` rather than lying.
    let dense = SectionBlocks::Dense(cells.clone());
    assert!(dense.palette().is_none());
    assert!(dense.palette_row(0).is_none());
    assert_eq!(dense.palette_index(0), None);
    let mut dense_indices = [0u16; SECTION_CELLS];
    assert!(!dense.unpack_palette_indices_into(&mut dense_indices));
    let uniform = SectionBlocks::Uniform(stone(1));
    assert!(uniform.palette().is_none());
    let mut uniform_indices = [0u16; SECTION_CELLS];
    assert!(uniform.unpack_palette_indices_into(&mut uniform_indices));
    assert!(uniform_indices.iter().all(|&index| index == 0));
}
