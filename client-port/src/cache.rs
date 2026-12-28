// SPDX-License-Identifier: LGPL-3.0-or-later

use std::collections::{BTreeSet, VecDeque};
use std::ops::Range;
use std::sync::Arc;

use megu_core::bloom::VoxelBitset4096; use megu_core::coords::{CoordMap, CoordSet};
use megu_core::diff_engine::SubtileDiffMask;
use megu_core::mesh_elision::{
    compute_section_fingerprint, BlockRenderTraits, ContentHashMeshCache, RemeshDecision,
    SectionContentFingerprint, SectionOcclusionMask,
};
use megu_core::render_cs::{
    compute_section_visibility, DrawBucket, GreedyQuad, SectionRenderMetadata, SectionVisBits,
    SixAxisBuckets, SortOutcome, TranslucentQuadKey, TranslucentSortCache,
};

use crate::cull::box_in_frustum;
use crate::packed::{is_translucent, pack_quad, PackedVertex};
use crate::upload_budget::ChunkUploadBudget;
use crate::vanilla_block_models::BakedBlockStateCache;
use crate::visibility::{blocks_sight, direction_face_dir};
use crate::{
    edge_corner_index, mesh_section, mesh_section_with_baked_models, BakedTerrainFace, Block,
    BlockShape, CompressedSection, Direction, DirectionBuckets, Light, MissingNeighbor, Quad,
    Sample, Section, SectionBlocks, SectionView, ALL_FACES, CUTOUT, DIRECTION_BUCKETS,
    DIRECTION_BUCKET_UNASSIGNED, EDGE, EDGE_CORNER_CELLS, FACE_CELLS, NO_FLUID, OPAQUE,
    SECTION_CELLS, TINTED, TRANSLUCENT,
};

/// Signed section coordinates in one world/dimension, measured in 16-block units.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SectionCoord(pub i32, pub i32, pub i32);

impl SectionCoord {
    fn offset(self, [dx, dy, dz]: [i32; 3]) -> Option<Self> {
        Some(Self(
            self.0.checked_add(dx)?,
            self.1.checked_add(dy)?,
            self.2.checked_add(dz)?,
        ))
    }

    fn neighbors(self) -> impl Iterator<Item = (Self, [i32; 3])> {
        (-1..=1).flat_map(move |y| {
            (-1..=1).flat_map(move |z| {
                (-1..=1).filter_map(move |x| {
                    let offset = [x, y, z];
                    if offset == [0; 3] {
                        return None;
                    }
                    Some((self.offset(offset)?, offset))
                })
            })
        })
    }
}

fn boundary_range(side: i32) -> Range<usize> {
    match side {
        -1 => 0..1,
        1 => 15..16,
        _ => 0..16,
    }
}

fn boundary(offset: [i32; 3]) -> impl Iterator<Item = [usize; 3]> {
    boundary_range(offset[1]).flat_map(move |y| {
        boundary_range(offset[2])
            .flat_map(move |z| boundary_range(offset[0]).map(move |x| [x, y, z]))
    })
}

/// Canonical 3x3x3 neighborhood order for [`SectionMeshInput`]: slot 0 is the
/// center `[0, 0, 0]`, slots 1..=26 enumerate the 26 neighbor offsets in
/// y/z/x ascending order — the same set [`SectionCoord::neighbors`] yields.
const fn neighbor_offsets() -> [[i32; 3]; 27] {
    let mut offsets = [[0i32; 3]; 27];
    let mut slot = 1usize;
    let mut y = -1i32;
    while y <= 1 {
        let mut z = -1i32;
        while z <= 1 {
            let mut x = -1i32;
            while x <= 1 {
                if x != 0 || y != 0 || z != 0 {
                    offsets[slot] = [x, y, z];
                    slot += 1;
                }
                x += 1;
            }
            z += 1;
        }
        y += 1;
    }
    offsets
}

const NEIGHBOR_OFFSETS: [[i32; 3]; 27] = neighbor_offsets();

/// Inverse of [`NEIGHBOR_OFFSETS`]: `NEIGHBOR_SLOTS[dx + 1][dy + 1][dz + 1]`
/// is the cell slot holding the neighbor at offset `[dx, dy, dz]`.
const fn neighbor_slots() -> [[[usize; 3]; 3]; 3] {
    let mut slots = [[[0usize; 3]; 3]; 3];
    let mut slot = 0usize;
    while slot < NEIGHBOR_OFFSETS.len() {
        let offset = NEIGHBOR_OFFSETS[slot];
        slots[(offset[0] + 1) as usize][(offset[1] + 1) as usize][(offset[2] + 1) as usize] = slot;
        slot += 1;
    }
    slots
}

const NEIGHBOR_SLOTS: [[[usize; 3]; 3]; 3] = neighbor_slots();

/// Return payload of
/// [`MeshCache::rebuild_dirty_ordered_with_baked_models`]: the sections that
/// were rebuilt this frame, paired with the baked-model face sidecar each one
/// carries beside its shared [`MeshPayload`].
pub type BakedRebuildBatch = (
    Vec<SectionCoord>,
    Vec<(SectionCoord, Arc<Vec<BakedTerrainFace>>)>,
);

/// Lock-free mesh-job input: an immutable snapshot of one section plus its 26
/// neighbors, captured as `Arc` clones only — no voxel data is copied. Safe to
/// send to any worker thread (`Send + Sync`) and to keep building from after
/// the [`MeshCache`] mutates: in-flight [`CompressedSection`] snapshots stay
/// alive through the `Arc`s and [`MeshCache::set_cell`] copy-on-writes.
///
/// Obtain one via [`MeshCache::snapshot_section_input`]; the private fields
/// keep the center/neighbor slot invariant intact.
pub struct SectionMeshInput {
    /// Section coordinate being meshed.
    pub coord: SectionCoord,
    /// Generation counter supplied by the caller; compare against the world's
    /// current revision on result receipt and discard stale meshes in O(1).
    pub revision: u64,
    missing: MissingNeighbor,
    /// `cells[0]` is the center section; `cells[i]` for `i >= 1` is the
    /// neighbor at [`NEIGHBOR_OFFSETS`][i], `None` when not loaded.
    cells: [Option<Arc<CompressedSection>>; 27],
}

impl SectionMeshInput {
    /// The neighbor snapshot at a `-1..=1` offset from [`Self::coord`], or the
    /// center itself for `[0, 0, 0]`.
    fn cell_at_offset(&self, offset: [i32; 3]) -> Option<&CompressedSection> {
        let slot = NEIGHBOR_SLOTS[(offset[0] + 1) as usize][(offset[1] + 1) as usize]
            [(offset[2] + 1) as usize];
        self.cells[slot].as_deref()
    }
}

/// Certified render traits of one block for
/// [`megu_core::mesh_elision::SectionOcclusionMask`]. Fail-closed: only a
/// plain full-occlusion non-fluid opaque cube earns
/// [`BlockRenderTraits::FULL_OPAQUE_CUBE`] (with `SAME_STATE_CULL` adding
/// [`BlockRenderTraits::NEIGHBOR_DEPENDENT_VISUAL`]); air certifies
/// [`BlockRenderTraits::EMPTY`]; everything else — cutout, translucent,
/// waterlogged, partial-occlusion or fluid cells — is
/// `UNKNOWN_CONSERVATIVE | NEIGHBOR_DEPENDENT_VISUAL | PROTRUDING_BOUNDS` so
/// no uncertified block can ever be elided and every mutation next to one
/// keeps the expanded conservative border radius.
fn block_render_traits(block: Block) -> BlockRenderTraits {
    if blocks_sight(block) && block.fluid() == NO_FLUID {
        let mut traits = BlockRenderTraits::FULL_OPAQUE_CUBE;
        if block.flags & crate::SAME_STATE_CULL != 0 {
            traits = traits.union(BlockRenderTraits::NEIGHBOR_DEPENDENT_VISUAL);
        }
        traits
    } else if !block.renderable() && !blocks_sight(block) {
        BlockRenderTraits::EMPTY
    } else {
        BlockRenderTraits::UNKNOWN_CONSERVATIVE
            .union(BlockRenderTraits::NEIGHBOR_DEPENDENT_VISUAL)
            .union(BlockRenderTraits::PROTRUDING_BOUNDS)
    }
}

/// Encoded trait flags for fast bulk occlusion-mask construction.
#[inline]
fn block_render_trait_flags(block: Block) -> u8 {
    let traits = block_render_traits(block);
    (u8::from(traits.is_strict_occluder()))
        | (u8::from(traits.contains(BlockRenderTraits::NEIGHBOR_DEPENDENT_VISUAL)) << 1)
        | (u8::from(traits.is_protruding_or_dynamic()) << 2)
}

/// Bulk-build a [`SectionOcclusionMask`] directly from [`SectionBlocks`]
/// without sampling light arrays or repeating per-voxel bounds checks.
fn build_occlusion_mask(blocks: &SectionBlocks) -> SectionOcclusionMask {
    match blocks {
        SectionBlocks::Uniform(block) => SectionOcclusionMask::filled(block_render_traits(*block)),
        SectionBlocks::Dense(dense) => {
            let mut strict = [0u64; 64];
            let mut neighbor = [0u64; 64];
            let mut protruding = [0u64; 64];
            for word in 0..64 {
                let base = word * 64;
                let mut s = 0u64;
                let mut n = 0u64;
                let mut p = 0u64;
                for bit in 0..64 {
                    let f = block_render_trait_flags(dense[base + bit]);
                    let m = 1u64 << bit;
                    if f & 1 != 0 {
                        s |= m;
                    }
                    if f & 2 != 0 {
                        n |= m;
                    }
                    if f & 4 != 0 {
                        p |= m;
                    }
                }
                strict[word] = s;
                neighbor[word] = n;
                protruding[word] = p;
            }
            SectionOcclusionMask::from_trait_words(strict, neighbor, protruding)
        }
        SectionBlocks::Palette { palette, indices } => {
            if palette.is_empty() {
                return SectionOcclusionMask::new();
            }
            let first = block_render_trait_flags(palette[0]);
            let mut flags_buf = [0u8; 256];
            let mut flags_vec: Vec<u8> = Vec::new();
            let flags: &[u8] = if palette.len() <= flags_buf.len() {
                let mut all_same = true;
                for (i, &block) in palette.iter().enumerate() {
                    let f = block_render_trait_flags(block);
                    flags_buf[i] = f;
                    if f != first {
                        all_same = false;
                    }
                }
                if all_same {
                    return SectionOcclusionMask::filled(block_render_traits(palette[0]));
                }
                &flags_buf[..palette.len()]
            } else {
                flags_vec.reserve(palette.len());
                let mut all_same = true;
                for &block in palette.iter() {
                    let f = block_render_trait_flags(block);
                    flags_vec.push(f);
                    if f != first {
                        all_same = false;
                    }
                }
                if all_same {
                    return SectionOcclusionMask::filled(block_render_traits(palette[0]));
                }
                &flags_vec
            };
            let mut strict = [0u64; 64];
            let mut neighbor = [0u64; 64];
            let mut protruding = [0u64; 64];
            match indices {
                crate::section::PaletteIndices::U4(bytes) => {
                    for word in 0..64 {
                        let byte_base = word * 32;
                        let mut s = 0u64;
                        let mut n = 0u64;
                        let mut p = 0u64;
                        for b in 0..32 {
                            let packed = bytes[byte_base + b];
                            let bit_lo = b * 2;
                            let f0 = flags[(packed & 0x0f) as usize];
                            if f0 != 0 {
                                let m = 1u64 << bit_lo;
                                if f0 & 1 != 0 {
                                    s |= m;
                                }
                                if f0 & 2 != 0 {
                                    n |= m;
                                }
                                if f0 & 4 != 0 {
                                    p |= m;
                                }
                            }
                            let f1 = flags[(packed >> 4) as usize];
                            if f1 != 0 {
                                let m = 1u64 << (bit_lo + 1);
                                if f1 & 1 != 0 {
                                    s |= m;
                                }
                                if f1 & 2 != 0 {
                                    n |= m;
                                }
                                if f1 & 4 != 0 {
                                    p |= m;
                                }
                            }
                        }
                        strict[word] = s;
                        neighbor[word] = n;
                        protruding[word] = p;
                    }
                }
                crate::section::PaletteIndices::U8(bytes) => {
                    for word in 0..64 {
                        let base = word * 64;
                        let mut s = 0u64;
                        let mut n = 0u64;
                        let mut p = 0u64;
                        for bit in 0..64 {
                            let f = flags[bytes[base + bit] as usize];
                            if f != 0 {
                                let m = 1u64 << bit;
                                if f & 1 != 0 {
                                    s |= m;
                                }
                                if f & 2 != 0 {
                                    n |= m;
                                }
                                if f & 4 != 0 {
                                    p |= m;
                                }
                            }
                        }
                        strict[word] = s;
                        neighbor[word] = n;
                        protruding[word] = p;
                    }
                }
                crate::section::PaletteIndices::U16(words) => {
                    for word in 0..64 {
                        let base = word * 64;
                        let mut s = 0u64;
                        let mut n = 0u64;
                        let mut p = 0u64;
                        for bit in 0..64 {
                            let f = flags[words[base + bit] as usize];
                            if f != 0 {
                                let m = 1u64 << bit;
                                if f & 1 != 0 {
                                    s |= m;
                                }
                                if f & 2 != 0 {
                                    n |= m;
                                }
                                if f & 4 != 0 {
                                    p |= m;
                                }
                            }
                        }
                        strict[word] = s;
                        neighbor[word] = n;
                        protruding[word] = p;
                    }
                }
            }
            SectionOcclusionMask::from_trait_words(strict, neighbor, protruding)
        }
    }
}

/// Result of [`build_and_pack_section_mesh`]: the fully packed, upload-ready
/// mesh for one [`SectionMeshInput`]. `Send` so workers can hand it back
/// through a channel. `Clone` backs the worker lane's content-hash dedupe:
/// a fingerprint hit clones the cached payload instead of re-meshing.
#[derive(Clone, Debug, PartialEq)]
pub struct BuiltSectionMesh {
    /// Section coordinate the mesh was built for.
    pub coord: SectionCoord,
    /// Copied from [`SectionMeshInput::revision`].
    pub revision: u64,
    /// 16-byte packed vertices of every non-translucent quad (opaque,
    /// cutout, non-water fluid), grouped into the seven direction buckets and
    /// packed four vertices per quad in bucket order. Quads whose greedy-mesh
    /// diagonal flag was set are stored rotated one slot
    /// (`[v0, v1, v2, v3] -> [v1, v2, v3, v0]`, bit 17 cleared) so consumers
    /// can always index with the canonical static `[0, 1, 2, 0, 2, 3]`
    /// pattern.
    pub opaque_packed: Vec<PackedVertex>,
    /// `(first_vertex, vertex_count)` span of each direction bucket inside
    /// [`Self::opaque_packed`], scaled by four vertices per quad — the
    /// packed-vertex analogue of [`DirectionBuckets::vertex_ranges`].
    pub opaque_bucket_ranges: [(u32, u32); DIRECTION_BUCKETS],
    /// Translucent and water quads in original mesh order, kept as [`Quad`]s
    /// so the camera-driven back-to-front re-sort still applies.
    pub translucent_quads: Vec<Quad>,
    /// `Direction::bit` mask of every face direction present in the meshed
    /// section (opaque and translucent), for whole-section culling.
    pub visibility_mask: u8,
    /// Core render descriptors of the built section: `vis_bits` is the
    /// portal connectivity [`megu_core::render_cs::bfs_visible_sections`]
    /// consumes, `has_protruding_bounds`/`max_protrusion_blocks` come from
    /// the actual quad extents, and `has_non_axis_geometry` reports geometry
    /// a directional culler must keep conservative.
    pub render_meta: SectionRenderMetadata,
    /// Greedily merged strict-occluder surface — the quads
    /// [`megu_core::render_cs::BinaryGreedyMesher`] emits for the same
    /// full-opaque non-protruding cube subset `render_meta.vis_bits` was
    /// computed from, ready for the depth-splat or shadow-caster paths.
    pub occluder_quads: Vec<GreedyQuad>,
}

/// Appends `quad`'s four packed vertices, normalizing the diagonal flip:
/// `diagonal != 0` quads rotate `[v0, v1, v2, v3] -> [v1, v2, v3, v0]` and
/// clear attribute bit 17, preserving the exact triangulation under the
/// canonical `[0, 1, 2, 0, 2, 3]` index pattern.
fn push_normalized_packed_quad(quad: &Quad, out: &mut Vec<PackedVertex>) {
    let mut verts = pack_quad(quad);
    if quad.diagonal != 0 {
        verts.rotate_left(1);
        for vertex in &mut verts {
            vertex.attributes &= !(1 << 17);
        }
    }
    out.extend_from_slice(&verts);
}

/// Pure, stateless section mesher: builds the same [`Quad`] stream as
/// [`MeshCache::build`], then performs the direction-bucket grouping, 16-byte
/// packing (with diagonal-flip normalization) and translucent split in one
/// pass. Holds no shared mutable state, so N workers can call it concurrently
/// on independent [`SectionMeshInput`] snapshots.
pub fn build_and_pack_section_mesh(input: &SectionMeshInput) -> BuiltSectionMesh {
    build_section_mesh(input, None, None)
}

/// Build the packed terrain streams and a separate stream of original quads
/// whose geometry cannot be represented by the packed format.
///
/// The second stream preserves input order, layers, lighting and triangle
/// diagonals. Consumers draw its opaque/cutout quads with depth writes and
/// sort its translucent quads together with their packed translucent stream.
pub fn build_section_mesh_with_unpacked(input: &SectionMeshInput) -> (BuiltSectionMesh, Vec<Quad>) {
    let mut unpacked = Vec::new();
    let packed = build_section_mesh(input, Some(&mut unpacked), None);
    (packed, unpacked)
}

/// Build one section through the official baked block-model cache. The packed
/// result contains the same greedy-certified cubes, fallback geometry and
/// fluids as [`mesh_section_with_baked_models`]' first stream; the returned
/// baked sidecar preserves every baked model face with its original
/// floating-point positions, UVs, texture id, tint index and
/// ambient-occlusion flag, and the legacy sidecar preserves every fallback
/// quad the packed integer-grid format cannot represent (the crossing
/// diagonal planes of plants above all) so no caller flattens it into a
/// cardinal plane.
pub fn build_and_pack_section_mesh_with_baked_models(
    input: &SectionMeshInput,
    cache: &mut BakedBlockStateCache,
) -> (BuiltSectionMesh, Vec<BakedTerrainFace>, Vec<Quad>) {
    let mut baked = Vec::new();
    let mut unpacked = Vec::new();
    let packed = build_section_mesh(input, Some(&mut unpacked), Some((cache, &mut baked)));
    (packed, baked, unpacked)
}

/// Runs `f` on one stored section's flat block array and, when the section kept
/// its compact storage, on the [`SectionBlocks`] form it was expanded from so a
/// caller can classify per palette entry instead of per cell.
///
/// [`SectionBlocks::Dense`] borrows its array in place; `Uniform` and `Palette`
/// expand into a reusable thread-local 64 KiB buffer, so meshing a compact
/// section allocates no block storage at all.
fn with_section_blocks<R>(
    stored: &CompressedSection,
    f: impl FnOnce(&[Block; SECTION_CELLS], Option<&SectionBlocks>) -> R,
) -> R {
    let compact = &stored.blocks;
    if let Some(dense) = compact.as_dense() {
        return f(dense, None);
    }
    thread_local! {
        static EXPAND_SCRATCH: std::cell::RefCell<Box<[Block; SECTION_CELLS]>> =
            std::cell::RefCell::new(Box::new([Block::AIR; SECTION_CELLS]));
    }
    EXPAND_SCRATCH.with(|cell| {
        let mut scratch = cell.borrow_mut();
        compact.expand_into(&mut scratch);
        f(&scratch, Some(compact))
    })
}

fn build_section_mesh(
    input: &SectionMeshInput,
    unpacked: Option<&mut Vec<Quad>>,
    baked_cache: Option<(&mut BakedBlockStateCache, &mut Vec<BakedTerrainFace>)>,
) -> BuiltSectionMesh {
    let coord = input.coord;
    let mut out = BuiltSectionMesh {
        coord,
        revision: input.revision,
        opaque_packed: Vec::new(),
        opaque_bucket_ranges: [(0, 0); DIRECTION_BUCKETS],
        translucent_quads: Vec::new(),
        visibility_mask: 0,
        render_meta: SectionRenderMetadata::new(SectionVisBits::EMPTY),
        occluder_quads: Vec::new(),
    };
    let Some(center) = input.cells[0].as_deref() else {
        return out;
    };
    // Fast O(1) / O(palette_len) paths for Uniform and Palette sections:
    // 1. All non-renderable (air / cave_air / void_air): zero 64 KB expansion,
    //    zero halo reads, zero meshing, and zero 4096-cell BFS.
    // 2. All plain-opaque full cubes (e.g., underground stone/deepslate/ores/granite
    //    whose 6 cardinal neighbors all occlude the facing boundary): emits 0 quads
    //    and SectionVisBits::EMPTY without expanding, sampling halo, or meshing.
    let mut baked_cache = baked_cache;
    if center.blocks.all_blocks_cheap(|b| !b.renderable()) {
        if let Some((_, baked_out)) = baked_cache {
            baked_out.clear();
        }
        out.render_meta = SectionRenderMetadata::new(SectionVisBits::ALL);
        return out;
    }
    let is_plain_sealed_cube = |block: Block| {
        blocks_sight(block)
            && block.flags & (OPAQUE | CUTOUT | TRANSLUCENT | TINTED) == OPAQUE
            && block.occlusion & ALL_FACES == ALL_FACES
            && block.shape() == BlockShape::Cube
            && block.fluid() == NO_FLUID
    };
    if center.blocks.all_blocks_cheap(is_plain_sealed_cube) {
        let all_six_sealed = Direction::ALL.into_iter().all(|dir| {
            let opp = dir.opposite();
            match input.cell_at_offset(dir.offset([0; 3])) {
                Some(neighbor) => neighbor.face_occludes(opp),
                None => input.missing.sample().block.occludes(opp),
            }
        });
        if all_six_sealed {
            let uses_baked = if let Some((cache, _)) = baked_cache.as_mut() {
                let world_origin = [
                    coord.0.saturating_mul(EDGE as i32),
                    coord.1.saturating_mul(EDGE as i32),
                    coord.2.saturating_mul(EDGE as i32),
                ];
                !center
                    .blocks
                    .all_blocks_cheap(|b| cache.baked_faces_for_terrain(b, world_origin).is_none())
            } else {
                false
            };
            if !uses_baked {
                if let Some((_, baked_out)) = baked_cache {
                    baked_out.clear();
                }
                return out;
            }
        }
    }
    // Compact and uniform centers expand into a reusable thread-local 64 KB
    // buffer so `SectionView` keeps its flat-block layout with zero per-section
    // heap allocation, bit-identical to `build`. The same section storage rides
    // along to the mesher, whose pad interior then classifies once per palette
    // entry (O(1) for a uniform section) instead of once per cell.
    with_section_blocks(center, |blocks, compact| {
        build_section_mesh_with_blocks(
            input,
            center,
            blocks,
            compact,
            unpacked,
            baked_cache,
            out,
        )
    })
}

fn build_section_mesh_with_blocks(
    input: &SectionMeshInput,
    center: &CompressedSection,
    blocks: &[Block; SECTION_CELLS],
    compact: Option<&SectionBlocks>,
    mut unpacked: Option<&mut Vec<Quad>>,
    baked_cache: Option<(&mut BakedBlockStateCache, &mut Vec<BakedTerrainFace>)>,
    mut out: BuiltSectionMesh,
) -> BuiltSectionMesh {
    let all_opaque_sight = center.blocks.all_blocks_cheap(blocks_sight);
    let coord = input.coord;
    let (borders, edges) = sample_neighbor_halo(coord, input.missing, |_, offset| {
        input.cell_at_offset(offset)
    });
    let view = SectionView {
        blocks,
        block_light: center.block_light.as_array(),
        sky_light: center.sky_light.as_array(),
        borders: borders.each_ref().map(Some),
        edges_and_corners: Some(&edges),
        missing: input.missing,
    };
    let mut baked_geometry = None;
    thread_local! {
        static QUAD_SCRATCH: std::cell::RefCell<Vec<Quad>> = const { std::cell::RefCell::new(Vec::new()) };
        static BUCKET_SCRATCH: std::cell::RefCell<SixAxisBuckets<Quad>> =
            std::cell::RefCell::new(SixAxisBuckets::new());
    }
    QUAD_SCRATCH.with(|qcell| {
        let mut quads = qcell.borrow_mut();
        if let Some((cache, baked_out)) = baked_cache {
            let world_origin = [
                coord.0.saturating_mul(EDGE as i32),
                coord.1.saturating_mul(EDGE as i32),
                coord.2.saturating_mul(EDGE as i32),
            ];
            crate::mesh::mesh_section_with_baked_models_into(
                &view,
                world_origin,
                cache,
                &mut quads,
                baked_out,
                compact,
            );
            baked_geometry = Some(scan_baked_render_geometry(baked_out));
        } else {
            match compact {
                Some(storage) => {
                    crate::mesh::mesh_section_compact_into(&view, storage, &mut quads)
                }
                None => crate::mesh::mesh_section_into(&view, &mut quads),
            }
        }

        // Strict-occluder occupancy feeds the portal connectivity the render_cs
        // BFS consumes. `out.occluder_quads` stays empty on the hot meshing path
        // because no production render pass consumes CPU `GreedyQuad` occluders.
        let vis_bits = if all_opaque_sight {
            SectionVisBits::EMPTY
        } else if center.blocks.all_blocks_cheap(|b| !blocks_sight(b)) {
            SectionVisBits::ALL
        } else {
            let mut opaque = VoxelBitset4096::new();
            let mut any_open = false;
            let mut any_closed = false;
            for (w, chunk) in blocks.as_chunks::<64>().0.iter().enumerate() {
                let mut m = 0u64;
                for (i, &block) in chunk.iter().enumerate() {
                    m |= u64::from(blocks_sight(block)) << i;
                }
                any_closed |= m != 0;
                any_open |= m != u64::MAX;
                opaque.set_word(w, m);
            }
            if !any_open {
                SectionVisBits::EMPTY
            } else if !any_closed {
                SectionVisBits::ALL
            } else {
                compute_section_visibility(&opaque)
            }
        };

        BUCKET_SCRATCH.with(|cell| {
            let mut buckets = cell.borrow_mut();
            buckets.clear();
            for quad in &*quads {
                out.visibility_mask |= quad.direction.bit();
                if let Some(out) = unpacked.as_deref_mut() {
                    if quad.needs_unpacked_terrain() {
                        out.push(*quad);
                        continue;
                    }
                }
                if is_translucent(quad) {
                    out.translucent_quads.push(*quad);
                } else {
                    let bucket =
                        if DirectionBuckets::index_of(quad.direction) == DIRECTION_BUCKET_UNASSIGNED
                        {
                            DrawBucket::UnculledCustom
                        } else {
                            DrawBucket::Face(direction_face_dir(quad.direction))
                        };
                    buckets.push(bucket, *quad);
                }
            }
            buckets.bake();
            out.opaque_packed = Vec::with_capacity(buckets.len() * 4);
            // The packed stream keeps `DirectionBuckets::group`'s Direction
            // order bit-for-bit — `SixAxisBuckets` supplies the ranges, the
            // `FaceDir`→`Direction` permutation orders the emission.
            let items = buckets.items();
            let mut next = 0u32;
            for direction in Direction::ALL {
                let range = buckets.range(direction_face_dir(direction));
                for quad in &items[range.offset as usize..(range.offset + range.count) as usize] {
                    push_normalized_packed_quad(quad, &mut out.opaque_packed);
                }
                out.opaque_bucket_ranges[direction as usize] = (next, range.count * 4);
                next += range.count * 4;
            }
            let custom = buckets.custom_range();
            for quad in &items[custom.offset as usize..(custom.offset + custom.count) as usize] {
                push_normalized_packed_quad(quad, &mut out.opaque_packed);
            }
            out.opaque_bucket_ranges[DIRECTION_BUCKET_UNASSIGNED] = (next, custom.count * 4);
        });
        out.render_meta = render_meta_for_geometry(&quads, baked_geometry);
        out.render_meta.vis_bits = vis_bits;
    });
    out
}

/// The geometric half of [`SectionRenderMetadata`] measured on built
/// quads: `max_protrusion_blocks` from vertex positions escaping the
/// `16³` cell (sub-millimeter float noise rounded away) and
/// `has_non_axis_geometry` when a quad deviates from its cardinal face
/// plane. `vis_bits` stays EMPTY; the caller owns connectivity.
fn scan_baked_render_geometry(faces: &[BakedTerrainFace]) -> (f32, bool) {
    let mut max_protrusion = 0f32;
    let mut non_axis = false;
    for face in faces {
        for point in &face.quad.positions {
            for &value in point {
                max_protrusion = max_protrusion.max(-value).max(value - EDGE as f32);
            }
        }
        let dominant = face
            .quad
            .normal
            .iter()
            .any(|component| component.abs() > 0.9999);
        let orthogonal = face
            .quad
            .normal
            .iter()
            .filter(|component| component.abs() > 0.0001)
            .count()
            == 1;
        non_axis |= !(dominant && orthogonal);
    }
    (max_protrusion, non_axis)
}

fn render_meta_for_geometry(
    quads: &[Quad],
    baked_geometry: Option<(f32, bool)>,
) -> SectionRenderMetadata {
    let mut max_protrusion = 0f32;
    let mut non_axis = false;
    for quad in quads {
        for point in &quad.positions {
            for &value in point {
                max_protrusion = max_protrusion.max(-value).max(value - EDGE as f32);
            }
        }
        non_axis |= !quad.lies_in_face_plane();
    }
    if let Some((baked_protrusion, baked_non_axis)) = baked_geometry {
        max_protrusion = max_protrusion.max(baked_protrusion);
        non_axis |= baked_non_axis;
    }
    let protrusion_blocks = (max_protrusion - 0.0001)
        .max(0.0)
        .ceil()
        .min(f32::from(u8::MAX)) as u8;
    let mut meta =
        SectionRenderMetadata::new(SectionVisBits::EMPTY).with_protrusion(protrusion_blocks);
    if non_axis {
        meta = meta.with_non_axis_geometry();
    }
    meta
}

fn quads_render_meta(quads: &[Quad]) -> SectionRenderMetadata {
    render_meta_for_geometry(quads, None)
}

/// Samples the 6 face borders and 12 edge + 8 corner halo cells around `coord`
/// from whichever neighbors `section_at` resolves, filling every unresolved
/// cell with the `missing` policy sample — the exact halo [`MeshCache::build`]
/// and [`build_and_pack_section_mesh`] share so both produce identical quads.
fn sample_neighbor_halo<'a>(
    coord: SectionCoord,
    missing: MissingNeighbor,
    mut section_at: impl FnMut(SectionCoord, [i32; 3]) -> Option<&'a CompressedSection>,
) -> ([[Sample; FACE_CELLS]; 6], [Sample; EDGE_CORNER_CELLS]) {
    let mut borders = [[missing.sample(); FACE_CELLS]; 6];
    let mut edges = [missing.sample(); EDGE_CORNER_CELLS];
    for (neighbor, offset) in coord.neighbors() {
        let Some(section) = section_at(neighbor, offset) else {
            continue;
        };
        let direction = Direction::ALL
            .into_iter()
            .find(|&d| d.offset([0; 3]) == offset);
        if let Some(direction) = direction {
            section.copy_face_samples(direction.opposite(), &mut borders[direction as usize]);
            continue;
        }
        if let Some(sample) = section.uniform_sample() {
            for p in boundary(offset.map(|n| -n)) {
                let halo_pos =
                    std::array::from_fn(|axis| p[axis] as i32 + offset[axis] * 16);
                if let Some(idx) = edge_corner_index(halo_pos) {
                    edges[idx] = sample;
                }
            }
            continue;
        }
        for p @ [x, y, z] in boundary(offset.map(|n| -n)) {
            let sample = section.get(x, y, z);
            let halo_pos = std::array::from_fn(|axis| p[axis] as i32 + offset[axis] * 16);
            edges[edge_corner_index(halo_pos).expect("edge or corner")] = sample;
        }
    }
    (borders, edges)
}

/// Serializes one block into the fingerprint word stream as
/// `(state_id, tint, fluid_tint, packed flags)` — every field the mesher
/// can branch on, including the block-entity/fluid flag bits.
#[inline(always)]
fn fingerprint_block_words(block: Block) -> [u32; 4] {
    [
        block.state_id,
        block.tint,
        block.fluid_tint,
        u32::from(block.flags)
            | u32::from(block.occlusion) << 8
            | u32::from(block.fluid_kind) << 16
            | u32::from(block.fluid_level) << 24,
    ]
}

#[inline(always)]
fn fingerprint_push_block(words: &mut Vec<u32>, block: Block) {
    words.extend_from_slice(&fingerprint_block_words(block));
}

/// Fills `words`/`bytes` with the exact mesher preimage for `coord`: the
/// center section's blocks, both light arrays, and every halo sample's
/// block and light resolved through `section_at` (unresolved neighbors
/// take the `missing` policy, exactly like the mesher's `SectionView`).
/// `center == None` yields the empty-section stream. Shared by
/// [`MeshCache::mesh_fingerprint`], its baked variant, and the
/// [`SectionMeshInput`] fingerprint so every lane keys on identical bytes.
fn fill_fingerprint_streams<'a>(
    coord: SectionCoord,
    missing: MissingNeighbor,
    center: Option<&'a CompressedSection>,
    section_at: impl FnMut(SectionCoord, [i32; 3]) -> Option<&'a CompressedSection>,
    words: &mut Vec<u32>,
    bytes: &mut Vec<u8>,
    entry_words: &mut Vec<[u32; 4]>,
) {
    words.clear();
    bytes.clear();
    let Some(stored) = center else {
        return;
    };
    const TOTAL_BLOCKS: usize = SECTION_CELLS + 6 * FACE_CELLS + EDGE_CORNER_CELLS;
    const TOTAL_BYTES: usize = SECTION_CELLS * 2 + 6 * FACE_CELLS + EDGE_CORNER_CELLS;
    words.reserve(TOTAL_BLOCKS * 4 + 8);
    bytes.reserve(TOTAL_BYTES);
    match &stored.blocks {
        SectionBlocks::Uniform(block) => {
            let packed = fingerprint_block_words(*block);
            for _ in 0..SECTION_CELLS {
                words.extend_from_slice(&packed);
            }
        }
        SectionBlocks::Dense(dense) => {
            for &block in dense.iter() {
                fingerprint_push_block(words, block);
            }
        }
        SectionBlocks::Palette { palette, indices } => {
            // One word quadruple per palette entry, then a lookup per cell: the
            // stream is the same bytes the dense loop pushes, without expanding
            // the section into a 64 KiB array first. `entry_words` is retained
            // by the caller, so a compact section — the shape every synced
            // chunk arrives in — adds no allocation per fingerprint.
            entry_words.clear();
            entry_words.extend(palette.iter().map(|&block| fingerprint_block_words(block)));
            for row in 0..FACE_CELLS {
                for &index in indices.row(row).iter() {
                    words.extend_from_slice(&entry_words[index as usize]);
                }
            }
        }
    }
    bytes.extend_from_slice(stored.block_light.as_array());
    bytes.extend_from_slice(stored.sky_light.as_array());
    let (borders, edges) = sample_neighbor_halo(coord, missing, section_at);
    for border in &borders {
        for sample in border {
            fingerprint_push_block(words, sample.block);
            bytes.push(sample.light.0);
        }
    }
    for sample in &edges {
        fingerprint_push_block(words, sample.block);
        bytes.push(sample.light.0);
    }
}

/// The three streams [`fill_fingerprint_streams`] fills — packed block words,
/// packed light bytes, and the palette-entry word quadruples a compact section
/// reuses per cell — kept together so a thread can recycle all three between
/// fingerprints.
type FingerprintStreams = (Vec<u32>, Vec<u8>, Vec<[u32; 4]>);

thread_local! {
    static INPUT_FP_SCRATCH: std::cell::RefCell<FingerprintStreams> =
        const { std::cell::RefCell::new((Vec::new(), Vec::new(), Vec::new())) };
}

/// Fingerprint of a [`SectionMeshInput`]'s mesher inputs — the identical
/// stream [`MeshCache::mesh_fingerprint`] serializes, computed over the
/// lock-free snapshot so off-thread lanes can key their own content-hash
/// dedupe without a [`MeshCache`].
pub fn section_mesh_input_fingerprint(input: &SectionMeshInput) -> SectionContentFingerprint {
    INPUT_FP_SCRATCH.with(|cell| {
        let (words, bytes, entry_words) = &mut *cell.borrow_mut();
        fill_fingerprint_streams(
            input.coord,
            input.missing,
            input.cells[0].as_deref(),
            |_, offset| input.cell_at_offset(offset),
            words,
            bytes,
            entry_words,
        );
        compute_section_fingerprint(words, bytes)
    })
}

/// [`section_mesh_input_fingerprint`] with `key` appended to the word
/// stream. Baked worker lanes pass their catalog epoch, world origin and
/// domain tag here so a baked build never aliases the plain fingerprint of
/// the same section inputs.
pub fn section_mesh_input_fingerprint_with_key(
    input: &SectionMeshInput,
    key: &[u32],
) -> SectionContentFingerprint {
    INPUT_FP_SCRATCH.with(|cell| {
        let (words, bytes, entry_words) = &mut *cell.borrow_mut();
        fill_fingerprint_streams(
            input.coord,
            input.missing,
            input.cells[0].as_deref(),
            |_, offset| input.cell_at_offset(offset),
            words,
            bytes,
            entry_words,
        );
        words.extend_from_slice(key);
        compute_section_fingerprint(words, bytes)
    })
}

/// Suffix words for the worker lane's baked fingerprint: the same
/// `(tag, epoch, origin)` layout [`MeshCache::baked_mesh_fingerprint`]
/// appends, tagged for the off-thread lane's own cache.
pub fn baked_mesh_fingerprint_key(epoch: u64, coord: SectionCoord) -> [u32; 6] {
    [
        BAKED_FINGERPRINT_TAG,
        epoch as u32,
        (epoch >> 32) as u32,
        coord.0 as u32,
        coord.1 as u32,
        coord.2 as u32,
    ]
}

/// Default camera displacement, in blocks, that re-triggers a translucent
/// sort. Below it the previous back-to-front order is kept.
pub const DEFAULT_RESORT_THRESHOLD: f32 = 1.0;

/// Player radius, in world blocks, that qualifies a dirty section for the
/// Priority-0 immediate rebuild lane
/// ([`MeshCache::rebuild_dirty_priority_zero`]). Edits this close to the
/// camera must land in the same frame so mining never shows an X-ray flicker.
pub const PRIORITY_ZERO_NEAR_RADIUS_BLOCKS: f32 = 16.0;

/// Section metadata kept on the CPU after
/// [`MeshCache::release_uploaded_opaque_cpu_mesh`] drops the opaque quad
/// payload. Enough for frustum/occlusion bookkeeping and debug HUDs while the
/// VRAM copy stays authoritative.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReleasedMeshMeta {
    /// Total quads the uploaded mesh had before the opaque payload dropped.
    pub quad_count: usize,
    /// Total uploaded vertex count (`quad_count * 4`).
    pub vertex_count: usize,
    /// Total uploaded index count (`quad_count * 6`).
    pub index_count: usize,
    /// `Direction::bit` mask of face directions present in the mesh.
    pub direction_mask: u8,
    /// Minimum corner of the mesh's local AABB.
    pub aabb_min: [f32; 3],
    /// Maximum corner of the mesh's local AABB.
    pub aabb_max: [f32; 3],
    /// Translucent/water quads still held for camera-driven re-sorts.
    pub kept_translucent_quads: usize,
}

/// Domain-separation word prefixed to the baked-path fingerprint suffix so
/// a baked key can never alias the plain content fingerprint of the same
/// section inputs.
const BAKED_FINGERPRINT_TAG: u32 = 0xB4ED_0001;

/// Mesh payload shared through [`MeshCache::content_meshes`]: the quad
/// stream every consumer reads plus the baked-model sidecar the
/// official-catalog build emits. Non-baked builds leave `baked_faces`
/// empty; identical fingerprints share one `Arc` so dedupe hits never
/// deep-copy geometry. `Clone` backs `Arc::make_mut` copy-on-write in the
/// translucent re-sort and CPU-mesh release paths.
#[derive(Clone)]
struct MeshPayload {
    quads: Vec<Quad>,
    baked_faces: Arc<Vec<BakedTerrainFace>>,
}

/// Retention bound for [`MeshCache::content_meshes`]: keeps small/uniform
/// section payloads deduplicated without pinning large uploaded opaque
/// meshes in CPU RAM.
const CONTENT_MESH_CAPACITY: usize = 256;

/// Maximum total quads + baked faces eligible for [`MeshCache::content_meshes`]
/// retention. Larger meshes are left uncached (`Arc::strong_count == 1`) so
/// [`MeshCache::release_uploaded_opaque_cpu_mesh`] frees their opaque
/// `Vec<Quad>` in place instead of cloning through `Arc::make_mut`.
const CONTENT_MESH_MAX_QUADS: usize = 64;

/// Owns section snapshots and meshes. Repeated changes are coalesced until
/// rebuilding. Use one cache per world or dimension.
///
/// Sections are stored as [`CompressedSection`]: fully uniform sections cost
/// zero block-array heap bytes. [`take_dirty_mesh_coords`](Self::take_dirty_mesh_coords)
/// reports exactly the sections rebuilt (or re-sorted) since the last call,
/// so consumers never scan the whole world to find GPU work.
pub struct MeshCache {
    /// `Arc` storage lets [`snapshot_section_input`](Self::snapshot_section_input)
    /// hand out lock-free [`SectionMeshInput`] jobs with zero voxel copies;
    /// [`set_cell`](Self::set_cell) copy-on-writes through `Arc::make_mut`.
    sections: CoordMap<SectionCoord, Arc<CompressedSection>>,
    /// Shared mesh payloads: identical section content across the world
    /// reuses one `Arc<MeshPayload>` via `content_meshes`.
    meshes: CoordMap<SectionCoord, Arc<MeshPayload>>,
    /// Bounded LRU content-hash cache keyed on
    /// [`compute_section_fingerprint`] of the exact mesher preimage
    /// (blocks + light + neighbor halo, plus catalog epoch/origin/tag on
    /// the baked path). Stores small payloads as `Arc<MeshPayload>` so hits
    /// share the exact same allocation while large sections keep
    /// `Arc::strong_count == 1` and free in place after GPU upload.
    content_meshes: ContentHashMeshCache<Arc<MeshPayload>>,
    /// Per-section render-trait occupancy feeding
    /// [`SectionOcclusionMask::classify_section_mutation`]: kept in sync
    /// with `sections` on every write path so buried strict-occluder
    /// swaps can be elided in O(1).
    occlusion: CoordMap<SectionCoord, SectionOcclusionMask>,
    /// Per-section lazy radix sorter for translucent re-sorts, keyed on
    /// `mesh_revisions` so rebuilt geometry always re-sorts once.
    sort_caches: CoordMap<SectionCoord, TranslucentSortCache>,
    /// Render descriptors measured from the built quads
    /// ([`quads_render_meta`]) on every `meshes` write: protrusion span and
    /// non-axis-geometry flag for the renderer's portal-BFS and draw-bucket
    /// planners. `vis_bits` stays EMPTY — portal connectivity is the
    /// world's `SectionVisibility` graph's job.
    render_metas: CoordMap<SectionCoord, SectionRenderMetadata>,
    /// Monotonic mesh-content revision per section; bumped on every
    /// `meshes` write so a [`TranslucentSortCache`] proves its cached
    /// order still describes the stored quads.
    mesh_revisions: CoordMap<SectionCoord, u64>,
    next_mesh_revision: u64,
    dirty: BTreeSet<SectionCoord>,
    /// Lazy-cave-meshing admission set (Megu Settings → Video → Lazy Cave
    /// Meshing): when `Some`, the ordered rebuild drains skip dirty
    /// coords outside the set *without* dequeuing them — the section
    /// stays dirty and rebuilds the poll it becomes wanted again. `None`
    /// is the always-mesh-everything default.
    wanted: Option<BTreeSet<SectionCoord>>,
    /// Exact `4³`-sub-tile dirty locality for each coordinate in `dirty`:
    /// single-block edits keep their 1–8 sub-tile footprint instead of
    /// degrading to a whole-section remesh. Invariant: an entry exists for
    /// every coordinate in `dirty`; [`SubtileDiffMask::ALL`] marks paths
    /// whose dirty extent is the whole section.
    subtile_masks: CoordMap<SectionCoord, SubtileDiffMask>,
    /// FIFO queue of coordinates whose mesh was rebuilt or re-sorted and not
    /// yet collected through `take_dirty_mesh_coords`. `rebuilt_pending`
    /// deduplicates so each coordinate appears at most once.
    rebuilt: VecDeque<SectionCoord>,
    rebuilt_pending: CoordSet<SectionCoord>,
    /// Metadata of sections whose opaque CPU quads were released after
    /// upload; cleared when the section is rebuilt, replaced or removed.
    released_meta: CoordMap<SectionCoord, ReleasedMeshMeta>,
    missing: MissingNeighbor,
    /// Camera position of the last committed translucent sort.
    sort_origin: Option<[f32; 3]>,
    /// Camera displacement in blocks that forces the next sort.
    resort_threshold: f32,
    /// Admission allowance for sections passed to the render upload path.
    upload_budget: ChunkUploadBudget,
    /// Reused word stream for [`MeshCache::mesh_fingerprint`]'s block
    /// serialization (state_id/tint/fluid_tint + packed flags).
    fp_words: Vec<u32>,
    /// Reused byte stream for [`MeshCache::mesh_fingerprint`]'s light and
    /// halo sample serialization.
    fp_bytes: Vec<u8>,
    /// Reused one-word-quadruple-per-palette-entry table
    /// [`fill_fingerprint_streams`] builds before its per-cell `Palette`
    /// lookup, so a compact section fingerprints without a fresh `Vec`.
    fp_entry_words: Vec<[u32; 4]>,
}

impl Default for MeshCache {
    fn default() -> Self {
        Self {
            sections: CoordMap::default(),
            meshes: CoordMap::default(),
            content_meshes: ContentHashMeshCache::new(CONTENT_MESH_CAPACITY),
            occlusion: CoordMap::default(),
            sort_caches: CoordMap::default(),
            render_metas: CoordMap::default(),
            mesh_revisions: CoordMap::default(),
            next_mesh_revision: 0,
            dirty: BTreeSet::new(),
            wanted: None,
            subtile_masks: CoordMap::default(),
            rebuilt: VecDeque::new(),
            rebuilt_pending: CoordSet::default(),
            released_meta: CoordMap::default(),
            missing: MissingNeighbor::default(),
            sort_origin: None,
            resort_threshold: DEFAULT_RESORT_THRESHOLD,
            upload_budget: ChunkUploadBudget::default(),
            fp_words: Vec::new(),
            fp_bytes: Vec::new(),
            fp_entry_words: Vec::new(),
        }
    }
}

impl MeshCache {
    pub fn new(missing: MissingNeighbor) -> Self {
        Self {
            missing,
            ..Self::default()
        }
    }

    /// Inserts or replaces a section, invalidating neighbors whose sampled
    /// borders changed. Returns whether the section snapshot changed.
    ///
    /// The snapshot is stored as a [`CompressedSection`]: a fully uniform
    /// section collapses to zero heap block storage.
    pub fn insert(&mut self, coord: SectionCoord, section: Section) -> bool {
        self.insert_compressed(coord, CompressedSection::from(section))
    }

    /// [`insert`](Self::insert) for an already-compressed snapshot, skipping
    /// the dense-to-uniform collapse scan when `section` is
    /// [`SectionBlocks::Uniform`].
    pub fn insert_compressed(&mut self, coord: SectionCoord, section: CompressedSection) -> bool {
        let old = self.sections.get(&coord);
        if old.is_some_and(|old| **old == section) {
            return false;
        }
        // Inlined `mark_dirty_full`: `old` keeps `self.sections` borrowed
        // for the boundary compare below, so the whole-self helper cannot
        // run until it is dropped — field writes stay disjoint.
        self.dirty.insert(coord);
        self.subtile_masks.insert(coord, SubtileDiffMask::ALL);
        let old_uniform = old.map_or_else(|| Some(self.missing.sample()), |s| s.uniform_sample());
        let new_uniform = section.uniform_sample();
        for (neighbor, offset) in coord.neighbors() {
            if self.sections.contains_key(&neighbor) {
                let changed = match (old_uniform, new_uniform) {
                    (Some(before), Some(after)) => before != after,
                    (Some(before), None) => boundary(offset)
                        .any(|[x, y, z]| before != section.get(x, y, z)),
                    (None, Some(after)) => {
                        let Some(old_sec) = old else {
                            continue;
                        };
                        boundary(offset).any(|[x, y, z]| old_sec.get(x, y, z) != after)
                    }
                    (None, None) => boundary(offset).any(|[x, y, z]| {
                        let before = old.map_or_else(|| self.missing.sample(), |s| s.get(x, y, z));
                        before != section.get(x, y, z)
                    }),
                };
                if changed {
                    self.dirty.insert(neighbor);
                    self.subtile_masks.insert(neighbor, SubtileDiffMask::ALL);
                }
            }
        }
        // Invalidate any stale occlusion mask; `set_cell` builds it lazily
        // from the pre-mutation section only when a block-only edit arrives.
        self.occlusion.remove(&coord);
        self.sections.insert(coord, Arc::new(section));
        true
    }

    pub fn remove(&mut self, coord: SectionCoord) -> bool {
        let Some(old) = self.sections.remove(&coord) else {
            return false;
        };
        self.meshes.remove(&coord);
        self.occlusion.remove(&coord);
        self.sort_caches.remove(&coord);
        self.render_metas.remove(&coord);
        self.mesh_revisions.remove(&coord);
        self.dirty.remove(&coord);
        self.subtile_masks.remove(&coord);
        self.released_meta.remove(&coord);
        if self.rebuilt_pending.remove(&coord) {
            self.rebuilt.retain(|&queued| queued != coord);
        }
        let missing = self.missing.sample();
        let old_uniform = old.uniform_sample();
        for (neighbor, offset) in coord.neighbors() {
            if self.sections.contains_key(&neighbor) {
                let changed = match old_uniform {
                    Some(before) => before != missing,
                    None => boundary(offset).any(|[x, y, z]| old.get(x, y, z) != missing),
                };
                if changed {
                    self.mark_dirty_full(neighbor);
                }
            }
        }
        true
    }

    /// Updates block metadata and both light nibbles. Missing sections, invalid
    /// local coordinates and repeated values leave the queue alone.
    pub fn set_cell(
        &mut self,
        coord: SectionCoord,
        [x, y, z]: [usize; 3],
        block: Block,
        light: Light,
    ) -> bool {
        if x >= EDGE || y >= EDGE || z >= EDGE {
            return false;
        }
        let Some(section) = self.sections.get_mut(&coord) else {
            return false;
        };
        let old_sample = section.get(x, y, z);
        if old_sample.block == block && old_sample.light == light {
            return false;
        }
        let new_traits = block_render_traits(block);
        // Classify against the pre-mutation mask (built lazily from the
        // pre-mutation section blocks on first block-only edit), then record
        // the new traits. A light change is never elidable: the classifier
        // only models block geometry. `Elide` means the emitted mesh is
        // bit-identical, so no dirty marking is needed at all; every other
        // decision falls through to the ordinary boundary-exact marking below,
        // a superset of the classifier's face mask.
        let decision = if old_sample.light == light {
            let mask = self
                .occlusion
                .entry(coord)
                .or_insert_with(|| build_occlusion_mask(&section.blocks));
            let decision = SectionOcclusionMask::classify_section_mutation(
                mask, x as u8, y as u8, z as u8, new_traits,
            );
            mask.set_render_traits(x as u8, y as u8, z as u8, new_traits);
            decision
        } else {
            if let Some(mask) = self.occlusion.get_mut(&coord) {
                mask.set_render_traits(x as u8, y as u8, z as u8, new_traits);
            }
            RemeshDecision::LocalSectionOnly
        };
        Arc::make_mut(section).set(x, y, z, block, light);
        if decision == RemeshDecision::Elide {
            return true;
        }
        self.dirty.insert(coord);
        self.subtile_masks
            .entry(coord)
            .or_insert(SubtileDiffMask::EMPTY)
            .mark_block_with_neighbors(x as u8, y as u8, z as u8);
        for (neighbor, offset) in coord.neighbors() {
            if self.sections.contains_key(&neighbor)
                && offset
                    .into_iter()
                    .zip([x, y, z])
                    .all(|(side, i)| boundary_range(side).contains(&i))
            {
                self.dirty.insert(neighbor);
                // The cell of `neighbor` face-adjacent to the edited cell:
                // `local - 15 * offset` lands on the neighbor's boundary.
                // Only its own sub-tile can change culling.
                let nlocal = [
                    (x as i32 - 15 * offset[0]) as u8,
                    (y as i32 - 15 * offset[1]) as u8,
                    (z as i32 - 15 * offset[2]) as u8,
                ];
                self.subtile_masks
                    .entry(neighbor)
                    .or_insert(SubtileDiffMask::EMPTY)
                    .mark_block(nlocal[0], nlocal[1], nlocal[2]);
            }
        }
        true
    }

    /// Marks `coord` dirty with the whole-section extent
    /// ([`SubtileDiffMask::ALL`]) — the conservative form every bulk path
    /// uses. Returns `false` when the section is not loaded.
    pub fn mark_dirty(&mut self, coord: SectionCoord) -> bool {
        if !self.sections.contains_key(&coord) {
            return false;
        }
        self.mark_dirty_full(coord);
        true
    }

    /// Marks `coord` dirty with the exact sub-tile footprint of the block
    /// edit at local voxel `(lx, ly, lz)`: the sub-tile containing the
    /// block plus, for each axis where the block sits on a sub-tile
    /// boundary, the face-adjacent sub-tile (`1–8` of 64 instead of all
    /// 64). ORs into any mask already recorded for the section, so a
    /// coordinate already fully dirty stays fully dirty. Returns `false`
    /// when the section is not loaded or a coordinate is outside `0..16`.
    pub fn mark_block_dirty(&mut self, coord: SectionCoord, lx: u8, ly: u8, lz: u8) -> bool {
        if lx >= EDGE as u8 || ly >= EDGE as u8 || lz >= EDGE as u8 {
            return false;
        }
        if !self.sections.contains_key(&coord) {
            return false;
        }
        self.dirty.insert(coord);
        self.subtile_masks
            .entry(coord)
            .or_insert(SubtileDiffMask::EMPTY)
            .mark_block_with_neighbors(lx, ly, lz);
        true
    }

    /// Drains the recorded [`SubtileDiffMask`] for `coord`: the exact
    /// `4³`-sub-tile dirty footprint accumulated since the section was
    /// last clean, or [`SubtileDiffMask::ALL`] when the section is dirty
    /// with no finer locality on record. Returns
    /// [`SubtileDiffMask::EMPTY`] for clean/unknown coordinates. The
    /// coordinate stays in the dirty set — the rebuild paths own its
    /// removal — so a mask consumed early is not re-accumulated unless a
    /// new edit arrives before the rebuild runs.
    pub fn take_section_subtile_mask(&mut self, coord: SectionCoord) -> SubtileDiffMask {
        self.subtile_masks.remove(&coord).unwrap_or_else(|| {
            if self.dirty.contains(&coord) {
                SubtileDiffMask::ALL
            } else {
                SubtileDiffMask::EMPTY
            }
        })
    }

    /// Shared whole-section dirty mark: inserts `coord` into `dirty` and
    /// records [`SubtileDiffMask::ALL`] so `take_section_subtile_mask`
    /// never reports stale partial locality after a bulk change.
    fn mark_dirty_full(&mut self, coord: SectionCoord) {
        self.dirty.insert(coord);
        self.subtile_masks.insert(coord, SubtileDiffMask::ALL);
    }

    /// A clean mesh, including an empty slice for a clean empty section.
    ///
    /// After [`release_uploaded_opaque_cpu_mesh`](Self::release_uploaded_opaque_cpu_mesh)
    /// the slice holds only the translucent quads kept for re-sorting; the
    /// uploaded opaque geometry is authoritative in VRAM and
    /// [`released_mesh_meta`](Self::released_mesh_meta) keeps its counts.
    pub fn mesh(&self, coord: SectionCoord) -> Option<&[Quad]> {
        if self.dirty.contains(&coord) {
            return None;
        }
        self.meshes
            .get(&coord)
            .map(|payload| payload.quads.as_slice())
    }

    /// The render descriptor the last mesh build measured for `coord`
    /// (protrusion span + non-axis-geometry flag). Dirty sections keep
    /// their previous descriptor — it still describes the GPU-resident
    /// geometry until the rebuild lands.
    pub fn render_meta(&self, coord: SectionCoord) -> Option<SectionRenderMetadata> {
        self.render_metas.get(&coord).copied()
    }

    /// The stored section snapshot, in [`CompressedSection`] form.
    pub fn section(&self, coord: SectionCoord) -> Option<&CompressedSection> {
        self.sections.get(&coord).map(|arc| &**arc)
    }

    /// Whether the section's block storage is the zero-heap uniform form.
    pub fn is_uniform_section(&self, coord: SectionCoord) -> Option<bool> {
        self.sections.get(&coord).map(|arc| arc.is_uniform())
    }

    /// Heap bytes held by the section's block storage (`0` when uniform).
    pub fn blocks_heap_bytes(&self, coord: SectionCoord) -> Option<usize> {
        self.sections.get(&coord).map(|arc| arc.heap_bytes())
    }

    /// Total block-storage heap bytes held by section snapshots.
    pub fn mesh_cache_blocks_heap_bytes(&self) -> usize {
        self.sections
            .values()
            .map(|section| section.heap_bytes())
            .sum()
    }

    /// Total bytes held by dense section arrays still retained in this cache.
    pub fn mesh_cache_dense_bytes(&self) -> usize {
        self.sections
            .values()
            .map(|section| section.blocks.dense_bytes())
            .sum()
    }

    /// Compacts any retained dense snapshots without changing voxel content.
    /// Existing asynchronous inputs keep their own immutable `Arc` snapshots;
    /// the cache points at compact replacements for all future jobs.
    pub fn compact_dense_snapshots(&mut self) -> usize {
        let coords: Vec<_> = self.sections.keys().copied().collect();
        coords
            .into_iter()
            .map(|coord| self.compact_dense_snapshot(coord))
            .sum()
    }

    fn compact_dense_snapshot(&mut self, coord: SectionCoord) -> usize {
        let Some(section) = self.sections.get_mut(&coord) else {
            return 0;
        };
        if let Some(section) = Arc::get_mut(section) {
            return section.compact_dense_blocks();
        }
        let mut compact = (**section).clone();
        let released = compact.compact_dense_blocks();
        if released != 0 {
            *section = Arc::new(compact);
        }
        released
    }

    pub fn pending(&self) -> usize {
        self.dirty.len()
    }

    /// Install or clear the lazy-meshing wanted set consulted by the
    /// ordered drains. `Some(set)` defers every dirty coord outside `set`;
    /// `None` restores the mesh-everything default. Deferred coords are
    /// never dequeued, so promotion on becoming wanted needs no re-dirty.
    pub fn set_wanted_sections(&mut self, wanted: Option<BTreeSet<SectionCoord>>) {
        self.wanted = wanted;
    }

    /// Whether `coord` is currently admitted to the ordered drains.
    pub fn wanted_admits(&self, coord: SectionCoord) -> bool {
        self.wanted
            .as_ref()
            .is_none_or(|wanted| wanted.contains(&coord))
    }

    /// Dirty sections the wanted filter currently admits — the effective
    /// pending count while lazy meshing holds unreachable sections back,
    /// so `terrain_dirty` does not stay latched on deferred work.
    pub fn pending_admitted(&self) -> usize {
        self.dirty
            .iter()
            .filter(|&&coord| self.wanted_admits(coord))
            .count()
    }

    /// Iterate the coords currently queued for rebuild. The lazy-meshing
    /// deferral gauge and tests read this; the drains own removal.
    pub fn dirty_coords(&self) -> impl Iterator<Item = SectionCoord> + '_ {
        self.dirty.iter().copied()
    }

    /// Lift `coord` out of the inline rebuild queue without meshing it:
    /// the off-thread `SectionMesh` lane owns the content epoch once its
    /// snapshot is submitted, and leaving the flag set let the budgeted
    /// inline drain re-mesh the same content first — every worker result
    /// then lost to the "already published" guard, so the off-thread lane
    /// could never complete anything. A later block edit simply re-marks
    /// the coord dirty through the ordinary paths. Returns `true` when
    /// the coord was queued.
    pub fn unmark_dirty(&mut self, coord: SectionCoord) -> bool {
        self.subtile_masks.remove(&coord);
        self.dirty.remove(&coord)
    }

    /// Mark every loaded section dirty without discarding its current mesh.
    /// Catalog or mesher-configuration changes use this compatibility-invalidation
    /// form; ordinary block edits keep using the narrow dirty paths above.
    pub fn mark_all_sections_dirty(&mut self) {
        for &coord in self.sections.keys() {
            self.dirty.insert(coord);
            self.subtile_masks.insert(coord, SubtileDiffMask::ALL);
        }
    }

    /// Number of sections currently tracked (voxels held).
    pub fn sections_loaded(&self) -> usize {
        self.sections.len()
    }

    /// Enqueues a rebuilt/re-sorted coordinate for the next
    /// [`take_dirty_mesh_coords`](Self::take_dirty_mesh_coords), deduplicated.
    fn note_rebuilt(&mut self, coord: SectionCoord) {
        if self.rebuilt_pending.insert(coord) {
            self.rebuilt.push_back(coord);
        }
    }

    /// Drains the queue of coordinates whose mesh changed since the last
    /// call — every section `rebuild_dirty`, `rebuild_dirty_ordered`,
    /// `rebuild_dirty_priority_zero` or `resort_translucent` produced new GPU
    /// geometry for. Each coordinate is reported at most once no matter how
    /// often it was rebuilt, so this is O(rebuilt) instead of the
    /// O(all loaded sections) scan and vertex-slice compare it replaces.
    pub fn take_dirty_mesh_coords(&mut self) -> Vec<SectionCoord> {
        self.rebuilt_pending.clear();
        self.rebuilt.drain(..).collect()
    }

    /// Feed the windowed frame-time P95 measured by the render loop. This
    /// changes the upload count admitted on subsequent ordered rebuilds.
    pub fn report_frame_time_p95_us(&mut self, p95_us: f64) {
        self.upload_budget.adapt(p95_us);
    }

    /// Current adaptive chunk-mesh upload allowance.
    pub fn upload_budget(&self) -> &ChunkUploadBudget {
        &self.upload_budget
    }

    /// Rebuilds at most `limit` loaded sections in coordinate order and
    /// returns the rebuilt coordinates.
    pub fn rebuild_dirty(&mut self, limit: usize) -> Vec<SectionCoord> {
        let mut rebuilt = Vec::new();
        for _ in 0..limit {
            let Some(coord) = self.dirty.pop_first() else {
                break;
            };
            self.subtile_masks.remove(&coord);
            let mesh = self.build_shared(coord);
            self.compact_dense_snapshot(coord);
            self.meshes.insert(coord, mesh);
            self.bump_mesh_revision(coord);
            self.released_meta.remove(&coord);
            self.note_rebuilt(coord);
            rebuilt.push(coord);
        }
        rebuilt
    }

    /// Rebuilds at most `limit` dirty sections, in-frustum and near-camera
    /// first, subject to the per-call mesh upload budget. Each invocation
    /// opens a new frame's upload allowance. Rejected sections remain dirty
    /// for the next invocation and retain their priority.
    /// `camera` is a world block position and `planes` the frustum planes
    /// in `box_in_frustum` form. Sections outside the frustum still rebuild,
    /// but only after every closer in-frustum section.
    pub fn rebuild_dirty_ordered(
        &mut self,
        limit: usize,
        camera: [f32; 3],
        planes: &[[f32; 4]],
    ) -> Vec<SectionCoord> {
        self.upload_budget.begin_frame();
        let normal_byte_cap = self.upload_budget.max_upload_bytes_per_frame;
        let normal_work_cap = self.upload_budget.max_upload_work_us_per_frame;
        let mut order: Vec<((bool, u64), SectionCoord)> = self
            .dirty
            .iter()
            .copied()
            .filter(|&coord| self.wanted_admits(coord))
            .map(|coord| (Self::queue_key(coord, camera, planes), coord))
            .collect();
        order.sort_unstable();
        let mut rebuilt = Vec::new();
        for (_, coord) in order {
            if rebuilt.len() >= limit || self.upload_budget.remaining_uploads() == 0 {
                break;
            }
            let mesh = self.build_shared(coord);
            self.compact_dense_snapshot(coord);
            // RenderRegion uploads four packed vertices and six u32 indices
            // for each quad. Budget the actual payload rather than the in-RAM
            // size of a Quad, with a conservative CPU transfer estimate.
            let bytes_per_quad = 4 * std::mem::size_of::<crate::packed::PackedVertex>()
                + 6 * std::mem::size_of::<u32>();
            let bytes = mesh.quads.len().saturating_mul(bytes_per_quad);
            let cost_us = u64::try_from(bytes.div_ceil(2_048)).unwrap_or(u64::MAX);
            // A single oversized section must still make forward progress.
            // Admit it as the sole upload when its payload exceeds the usual
            // cap, charging the full payload to this frame.
            if self.upload_budget.used_uploads() == 0 {
                self.upload_budget.max_upload_bytes_per_frame =
                    self.upload_budget.max_upload_bytes_per_frame.max(bytes);
                self.upload_budget.max_upload_work_us_per_frame =
                    self.upload_budget.max_upload_work_us_per_frame.max(cost_us);
            }
            if !self.upload_budget.try_schedule(bytes, cost_us) {
                continue;
            }
            self.dirty.remove(&coord);
            self.subtile_masks.remove(&coord);
            self.meshes.insert(coord, mesh);
            self.bump_mesh_revision(coord);
            self.released_meta.remove(&coord);
            self.note_rebuilt(coord);
            rebuilt.push(coord);
        }
        self.upload_budget.max_upload_bytes_per_frame = normal_byte_cap;
        self.upload_budget.max_upload_work_us_per_frame = normal_work_cap;
        rebuilt
    }

    /// Baked-model counterpart of [`rebuild_dirty_ordered`](Self::rebuild_dirty_ordered).
    /// Dirty ordering, upload budgeting, revision bumps and dirty-queue bookkeeping
    /// are identical; only mesh construction switches to the official baked
    /// model cache. The content-hash cache keys on the section fingerprint
    /// plus `catalog_epoch` (bumped by the owner whenever the baked catalog,
    /// state names or sprite lookup change) and the section's world origin —
    /// baked multipart selectors hash world position — so the baked output
    /// stays a pure function of its inputs. The baked sidecar rides inside
    /// the shared [`MeshPayload`] and is returned beside the rebuilt coords.
    pub fn rebuild_dirty_ordered_with_baked_models(
        &mut self,
        limit: usize,
        camera: [f32; 3],
        planes: &[[f32; 4]],
        cache: &mut BakedBlockStateCache,
        catalog_epoch: u64,
    ) -> BakedRebuildBatch {
        self.upload_budget.begin_frame();
        let normal_byte_cap = self.upload_budget.max_upload_bytes_per_frame;
        let normal_work_cap = self.upload_budget.max_upload_work_us_per_frame;
        let mut order: Vec<((bool, u64), SectionCoord)> = self
            .dirty
            .iter()
            .copied()
            .filter(|&coord| self.wanted_admits(coord))
            .map(|coord| (Self::queue_key(coord, camera, planes), coord))
            .collect();
        order.sort_unstable();
        let mut rebuilt = Vec::new();
        let mut baked: Vec<(SectionCoord, Arc<Vec<BakedTerrainFace>>)> = Vec::new();
        for (_, coord) in order {
            if rebuilt.len() >= limit || self.upload_budget.remaining_uploads() == 0 {
                break;
            }
            let fp = self.baked_mesh_fingerprint(coord, catalog_epoch);
            let payload = if let Some(cached) = self.content_meshes.get(fp) {
                Arc::clone(cached.as_ref())
            } else {
                let (quads, faces) =
                    Self::build_sections_with_baked_models(&self.sections, self.missing, coord, cache);
                let total_faces = quads.len().saturating_add(faces.len());
                let built = Arc::new(MeshPayload {
                    quads,
                    baked_faces: Arc::new(faces),
                });
                if total_faces <= CONTENT_MESH_MAX_QUADS {
                    self.content_meshes.insert(fp, Arc::clone(&built));
                }
                built
            };
            self.compact_dense_snapshot(coord);
            let bytes_per_quad = 4 * std::mem::size_of::<crate::packed::PackedVertex>()
                + 6 * std::mem::size_of::<u32>();
            let bytes = payload
                .quads
                .len()
                .saturating_add(payload.baked_faces.len())
                .saturating_mul(bytes_per_quad);
            let cost_us = u64::try_from(bytes.div_ceil(2_048)).unwrap_or(u64::MAX);
            if self.upload_budget.used_uploads() == 0 {
                self.upload_budget.max_upload_bytes_per_frame =
                    self.upload_budget.max_upload_bytes_per_frame.max(bytes);
                self.upload_budget.max_upload_work_us_per_frame =
                    self.upload_budget.max_upload_work_us_per_frame.max(cost_us);
            }
            if !self.upload_budget.try_schedule(bytes, cost_us) {
                continue;
            }
            self.dirty.remove(&coord);
            self.subtile_masks.remove(&coord);
            self.render_metas.insert(
                coord,
                render_meta_for_geometry(
                    &payload.quads,
                    Some(scan_baked_render_geometry(payload.baked_faces.as_slice())),
                ),
            );
            let faces = Arc::clone(&payload.baked_faces);
            self.meshes.insert(coord, payload);
            self.bump_mesh_revision(coord);
            self.released_meta.remove(&coord);
            self.note_rebuilt(coord);
            if !faces.is_empty() {
                baked.push((coord, faces));
            }
            rebuilt.push(coord);
        }
        self.upload_budget.max_upload_bytes_per_frame = normal_byte_cap;
        self.upload_budget.max_upload_work_us_per_frame = normal_work_cap;
        (rebuilt, baked)
    }

    /// Priority-0 rebuild lane: rebuilds up to `max_near` dirty sections
    /// whose boxes come within `near_radius_blocks` of `camera` (the player's
    /// block position), nearest first, and leaves every farther section dirty
    /// for the normal budgeted path. Call it before any distant chunk work
    /// each frame — a single near-section mesh is `~150 µs`, so blocks the
    /// player just broke or placed update in the same frame with no X-ray
    /// flicker. [`PRIORITY_ZERO_NEAR_RADIUS_BLOCKS`] is the recommended
    /// radius. Returns the rebuilt coordinates.
    pub fn rebuild_dirty_priority_zero(
        &mut self,
        camera: [f32; 3],
        near_radius_blocks: f32,
        max_near: usize,
    ) -> Vec<SectionCoord> {
        let radius2 = near_radius_blocks * near_radius_blocks;
        let mut near: Vec<(u64, SectionCoord)> = self
            .dirty
            .iter()
            .map(|&coord| (Self::camera_distance2(coord, camera), coord))
            .filter(|&(dist2, _)| dist2 <= radius2.max(0.0).to_bits() as u64)
            .filter(|&(_, coord)| self.wanted_admits(coord))
            .collect();
        near.sort_unstable_by_key(|&(dist2, coord)| (dist2, coord));
        let mut rebuilt = Vec::new();
        for (_, coord) in near.into_iter().take(max_near) {
            self.dirty.remove(&coord);
            self.subtile_masks.remove(&coord);
            let mesh = self.build_shared(coord);
            self.compact_dense_snapshot(coord);
            self.meshes.insert(coord, mesh);
            self.bump_mesh_revision(coord);
            self.released_meta.remove(&coord);
            self.note_rebuilt(coord);
            rebuilt.push(coord);
        }
        rebuilt
    }

    /// Squared distance from `camera` to the nearest point of `coord`'s
    /// section box, as `f32` bits so it can order a sort.
    fn camera_distance2(coord: SectionCoord, camera: [f32; 3]) -> u64 {
        let origin = [coord.0, coord.1, coord.2];
        let mut dist2 = 0.0f32;
        for (axis, &p) in camera.iter().enumerate() {
            let lo = origin[axis] as f32 * EDGE as f32;
            let hi = lo + EDGE as f32;
            let gap = if p < lo {
                lo - p
            } else if p > hi {
                p - hi
            } else {
                0.0
            };
            dist2 += gap * gap;
        }
        dist2.max(0.0).to_bits() as u64
    }

    /// Drops every chunk column outside Chebyshev distance `radius_chunks`
    /// (typically `view_distance + 2`) of (`center_cx`, `center_cz`), removing
    /// both the voxels and the cached mesh via [`remove`](Self::remove) and
    /// marking the surviving boundary neighbors dirty exactly like an unload.
    /// Returns the number of evicted chunk columns.
    pub fn evict_chunks_outside_radius(
        &mut self,
        center_cx: i32,
        center_cz: i32,
        radius_chunks: i32,
    ) -> usize {
        let mut columns = BTreeSet::new();
        let radius = i64::from(radius_chunks);
        let evicted: Vec<SectionCoord> = self
            .sections
            .keys()
            .filter(|coord| {
                (i64::from(coord.0) - i64::from(center_cx)).abs() > radius
                    || (i64::from(coord.2) - i64::from(center_cz)).abs() > radius
            })
            .copied()
            .collect();
        for coord in evicted {
            columns.insert((coord.0, coord.2));
            self.remove(coord);
        }
        columns.len()
    }

    /// Drops the CPU copy of a section's opaque geometry after it has been
    /// uploaded to VRAM (plan §3.1 + §4 guard ②). The `Vec<Quad>` keeps only
    /// translucent/water quads — everything `is_translucent` re-sorts needs —
    /// while quad/vertex/index counts, the local AABB and the face-direction
    /// mask move into [`released_mesh_meta`](Self::released_mesh_meta). A no-op
    /// returning `0` for missing, dirty or already-released sections.
    /// Returns the freed CPU bytes.
    pub fn release_uploaded_opaque_cpu_mesh(&mut self, coord: SectionCoord) -> usize {
        if self.dirty.contains(&coord) {
            return 0;
        }
        let Some(mesh) = self.meshes.get_mut(&coord) else {
            return 0;
        };
        // A shared content-hash payload must not mutate in place:
        // `Arc::make_mut` clones only when another section aliases it.
        // Large meshes are not retained in `content_meshes`, so their
        // `Arc::strong_count` is 1 and `make_mut` mutates and frees in place.
        let payload = Arc::make_mut(mesh);
        if !payload.baked_faces.is_empty() {
            payload.baked_faces = Arc::new(Vec::new());
        }
        let mesh = &mut payload.quads;
        let mut meta = ReleasedMeshMeta {
            quad_count: mesh.len(),
            vertex_count: mesh.len() * 4,
            index_count: mesh.len() * 6,
            direction_mask: 0,
            aabb_min: [f32::INFINITY; 3],
            aabb_max: [f32::NEG_INFINITY; 3],
            kept_translucent_quads: 0,
        };
        for quad in mesh.iter() {
            meta.direction_mask |= quad.direction.bit();
            for corner in quad.positions {
                for (axis, &value) in corner.iter().enumerate() {
                    meta.aabb_min[axis] = meta.aabb_min[axis].min(value);
                    meta.aabb_max[axis] = meta.aabb_max[axis].max(value);
                }
            }
        }
        if mesh.is_empty() {
            meta.aabb_min = [0.0; 3];
            meta.aabb_max = [0.0; 3];
        }
        let before = mesh.len();
        mesh.retain(is_translucent);
        meta.kept_translucent_quads = mesh.len();
        let dropped = before - mesh.len();
        if dropped == 0 && self.released_meta.contains_key(&coord) {
            return 0;
        }
        mesh.shrink_to_fit();
        self.released_meta.insert(coord, meta);
        self.bump_mesh_revision(coord);
        dropped * std::mem::size_of::<Quad>()
    }

    /// Metadata preserved by
    /// [`release_uploaded_opaque_cpu_mesh`](Self::release_uploaded_opaque_cpu_mesh),
    /// `None` while the full CPU mesh is still held.
    pub fn released_mesh_meta(&self, coord: SectionCoord) -> Option<&ReleasedMeshMeta> {
        self.released_meta.get(&coord)
    }

    /// Dirty-queue ordering key: in-frustum first, then ascending squared
    /// camera distance to the nearest point of the section box. Coordinates
    /// keep their `BTreeSet` order as the final tie-break.
    fn queue_key(coord: SectionCoord, camera: [f32; 3], planes: &[[f32; 4]]) -> (bool, u64) {
        let min = [
            coord.0 as f32 * EDGE as f32,
            coord.1 as f32 * EDGE as f32,
            coord.2 as f32 * EDGE as f32,
        ];
        let mut dist2 = 0.0f32;
        for (axis, &p) in camera.iter().enumerate() {
            let lo = min[axis];
            let hi = lo + EDGE as f32;
            let gap = if p < lo {
                lo - p
            } else if p > hi {
                p - hi
            } else {
                0.0
            };
            dist2 += gap * gap;
        }
        // Quantize the distance so the key is `Ord`; ties fall back to the
        // set's coordinate order.
        (
            !box_in_frustum(min, planes),
            dist2.max(0.0).to_bits() as u64,
        )
    }

    /// Camera displacement in blocks that forces a translucent re-sort.
    pub fn resort_threshold(&self) -> f32 {
        self.resort_threshold
    }

    /// Sets the re-sort threshold; negative values clamp to zero.
    pub fn set_resort_threshold(&mut self, blocks: f32) {
        self.resort_threshold = blocks.max(0.0);
    }

    /// Whether [`resort_translucent`](Self::resort_translucent) would run:
    /// true until the first committed sort and whenever `camera` moved at
    /// least `resort_threshold` blocks since the last one.
    pub fn translucent_resort_due(&self, camera: [f32; 3]) -> bool {
        let Some(origin) = self.sort_origin else {
            return true;
        };
        let dist2: f64 = camera
            .iter()
            .zip(origin)
            .map(|(&c, o)| f64::from(c - o) * f64::from(c - o))
            .sum();
        dist2 >= f64::from(self.resort_threshold) * f64::from(self.resort_threshold)
    }

    /// Incremental translucent re-sort. While the camera stays inside
    /// `resort_threshold` of the last sort this is a no-op and returns an
    /// empty list. Once the camera crosses it, every clean mesh's
    /// translucent quads (the `is_translucent` set: translucent blocks and
    /// water) are reordered back-to-front by its per-section
    /// [`TranslucentSortCache`]: a stable two-pass radix sort over
    /// 1/256-block-quantized distance keys that additionally short-circuits
    /// to [`SortOutcome::Cached`] while the half-block camera cell and the
    /// mesh revision both hold. `camera` is recorded as the new sort
    /// origin. Dirty sections are skipped: their rebuild replaces the
    /// order anyway. Returns the coordinates whose translucent quad order
    /// actually changed.
    pub fn resort_translucent(&mut self, camera: [f32; 3]) -> Vec<SectionCoord> {
        if !self.translucent_resort_due(camera) {
            return Vec::new();
        }
        self.sort_origin = Some(camera);
        let mut changed = Vec::new();
        let mut keys = Vec::new();
        let mut slots = Vec::new();
        let mut quads = Vec::new();
        for (&coord, mesh) in self.meshes.iter_mut() {
            if self.dirty.contains(&coord) {
                continue;
            }
            let local = [
                camera[0] - coord.0 as f32 * EDGE as f32,
                camera[1] - coord.1 as f32 * EDGE as f32,
                camera[2] - coord.2 as f32 * EDGE as f32,
            ];
            // Translucent quads in mesh order: `slots` are their positions
            // inside `mesh`, `keys`/`quads` the sorter's input records.
            keys.clear();
            slots.clear();
            quads.clear();
            for (slot, quad) in mesh.quads.iter().enumerate() {
                if !is_translucent(quad) {
                    continue;
                }
                let mut center = [0f32; 3];
                for point in &quad.positions {
                    for (axis, &value) in point.iter().enumerate() {
                        center[axis] += value;
                    }
                }
                for value in &mut center {
                    *value *= 0.25;
                }
                keys.push(TranslucentQuadKey {
                    quad_idx: keys.len() as u32,
                    center,
                });
                slots.push(slot);
                quads.push(*quad);
            }
            if keys.len() < 2 {
                continue;
            }
            let revision = self.mesh_revisions.get(&coord).copied().unwrap_or(0);
            let cache = self.sort_caches.entry(coord).or_default();
            if cache.sort(local, revision, &keys) != SortOutcome::Resorted {
                continue;
            }
            let order = cache.order();
            if order.iter().is_sorted() {
                continue;
            }
            let payload = Arc::make_mut(mesh);
            for (slot, &source) in slots.iter().zip(order.iter()) {
                payload.quads[*slot] = quads[source as usize];
            }
            changed.push(coord);
        }
        changed.sort_unstable();
        for &coord in &changed {
            self.note_rebuilt(coord);
        }
        changed
    }

    /// Captures a lock-free mesh-job snapshot for `coord`: the center section
    /// plus its 26 neighbors as `Arc` clones (about 27 reference counts, zero
    /// voxel copies). Returns `None` when the center section is not loaded.
    /// Pair with [`build_and_pack_section_mesh`] on a worker thread; tag the
    /// result with `revision` and discard it if the world's revision moved on.
    pub fn snapshot_section_input(
        &self,
        coord: SectionCoord,
        revision: u64,
    ) -> Option<SectionMeshInput> {
        let center = self.sections.get(&coord)?;
        let mut cells = std::array::from_fn(|_| None);
        cells[0] = Some(Arc::clone(center));
        for (slot, offset) in NEIGHBOR_OFFSETS.iter().enumerate().skip(1) {
            if let Some(neighbor) = coord
                .offset(*offset)
                .and_then(|neighbor| self.sections.get(&neighbor))
            {
                cells[slot] = Some(Arc::clone(neighbor));
            }
        }
        Some(SectionMeshInput {
            coord,
            revision,
            missing: self.missing,
            cells,
        })
    }

    /// Bump `coord`'s mesh revision so its [`TranslucentSortCache`] can
    /// never serve an order computed for a different mesh payload.
    fn bump_mesh_revision(&mut self, coord: SectionCoord) {
        self.next_mesh_revision = self.next_mesh_revision.wrapping_add(1);
        self.mesh_revisions.insert(coord, self.next_mesh_revision);
    }

    /// Fingerprint of every byte the mesher reads for `coord`: the section
    /// blocks serialized as `(state_id, tint, fluid_tint, packed flags)`
    /// words into `fp_words`, both light arrays plus every halo sample's
    /// block and light into `fp_bytes`. The result keys
    /// [`ContentHashMeshCache`]: identical content — wherever it lives —
    /// yields the same mesh and shares one `Arc`.
    fn mesh_fingerprint(&mut self, coord: SectionCoord) -> SectionContentFingerprint {
        let sections = &self.sections;
        fill_fingerprint_streams(
            coord,
            self.missing,
            sections.get(&coord).map(|arc| &**arc),
            |neighbor, _| sections.get(&neighbor).map(|arc| &**arc),
            &mut self.fp_words,
            &mut self.fp_bytes,
            &mut self.fp_entry_words,
        );
        compute_section_fingerprint(&self.fp_words, &self.fp_bytes)
    }

    /// Baked-path fingerprint: the same content stream plus a suffix naming
    /// the catalog epoch, the section's world origin — baked multipart
    /// selectors hash world position, so the origin is a mesher input — and
    /// a domain tag, so a baked build can never alias a non-baked or
    /// differently-cataloged entry in `content_meshes`.
    fn baked_mesh_fingerprint(
        &mut self,
        coord: SectionCoord,
        catalog_epoch: u64,
    ) -> SectionContentFingerprint {
        let sections = &self.sections;
        fill_fingerprint_streams(
            coord,
            self.missing,
            sections.get(&coord).map(|arc| &**arc),
            |neighbor, _| sections.get(&neighbor).map(|arc| &**arc),
            &mut self.fp_words,
            &mut self.fp_bytes,
            &mut self.fp_entry_words,
        );
        self.fp_words.push(BAKED_FINGERPRINT_TAG);
        self.fp_words.push(catalog_epoch as u32);
        self.fp_words.push((catalog_epoch >> 32) as u32);
        self.fp_words.push(coord.0 as u32);
        self.fp_words.push(coord.1 as u32);
        self.fp_words.push(coord.2 as u32);
        compute_section_fingerprint(&self.fp_words, &self.fp_bytes)
    }

    /// Rebuild `coord`'s mesh through the content-hash cache: the
    /// fingerprint lookup returns the shared `Arc` on a hit and only the
    /// miss path runs the mesher. Reused `fp_words`/`fp_bytes` keep the
    /// fingerprint allocation-free past warm-up.
    fn build_shared(&mut self, coord: SectionCoord) -> Arc<MeshPayload> {
        let fp = self.mesh_fingerprint(coord);
        let payload = if let Some(cached) = self.content_meshes.get(fp) {
            Arc::clone(cached.as_ref())
        } else {
            let quads = Self::build_sections(&self.sections, self.missing, coord);
            let quad_count = quads.len();
            let built = Arc::new(MeshPayload {
                quads,
                baked_faces: Arc::new(Vec::new()),
            });
            if quad_count <= CONTENT_MESH_MAX_QUADS {
                self.content_meshes.insert(fp, Arc::clone(&built));
            }
            built
        };
        // Identical content fingerprints produce identical quads, so the
        // dedup-hit path still derives the same descriptor.
        self.render_metas
            .insert(coord, quads_render_meta(&payload.quads));
        payload
    }

    #[cfg(test)]
    fn build(&self, coord: SectionCoord) -> Vec<Quad> {
        Self::build_sections(&self.sections, self.missing, coord)
    }

    fn build_sections_with_baked_models(
        sections: &CoordMap<SectionCoord, Arc<CompressedSection>>,
        missing: MissingNeighbor,
        coord: SectionCoord,
        cache: &mut BakedBlockStateCache,
    ) -> (Vec<Quad>, Vec<BakedTerrainFace>) {
        let stored = &sections[&coord];
        with_section_blocks(stored, |blocks, compact| {
            let (borders, edges) = sample_neighbor_halo(coord, missing, |neighbor, _| {
                sections.get(&neighbor).map(|arc| &**arc)
            });
            let view = SectionView {
                blocks,
                block_light: stored.block_light.as_array(),
                sky_light: stored.sky_light.as_array(),
                borders: borders.each_ref().map(Some),
                edges_and_corners: Some(&edges),
                missing,
            };
            let world_origin = [
                coord.0.saturating_mul(EDGE as i32),
                coord.1.saturating_mul(EDGE as i32),
                coord.2.saturating_mul(EDGE as i32),
            ];
            match compact {
                Some(compact) => {
                    let mut legacy = Vec::new();
                    let mut baked = Vec::new();
                    crate::mesh::mesh_section_with_baked_models_into(
                        &view,
                        world_origin,
                        cache,
                        &mut legacy,
                        &mut baked,
                        Some(compact),
                    );
                    (legacy, baked)
                }
                None => mesh_section_with_baked_models(&view, world_origin, cache),
            }
        })
    }

    fn build_sections(
        sections: &CoordMap<SectionCoord, Arc<CompressedSection>>,
        missing: MissingNeighbor,
        coord: SectionCoord,
    ) -> Vec<Quad> {
        let stored = &sections[&coord];
        // Compact and uniform sections hold no dense array; expand into the
        // reusable thread-local buffer so `SectionView` keeps its flat-block
        // layout, the mesher output stays bit-identical to a dense snapshot,
        // and no per-section 64 KiB allocation happens.
        with_section_blocks(stored, |blocks, compact| {
            let (borders, edges) = sample_neighbor_halo(coord, missing, |neighbor, _| {
                sections.get(&neighbor).map(|arc| &**arc)
            });
            let view = SectionView {
                blocks,
                block_light: stored.block_light.as_array(),
                sky_light: stored.sky_light.as_array(),
                borders: borders.each_ref().map(Some),
                edges_and_corners: Some(&edges),
                missing,
            };
            match compact {
                Some(compact) => {
                    let mut quads = Vec::new();
                    crate::mesh::mesh_section_compact_into(&view, compact, &mut quads);
                    quads
                }
                None => mesh_section(&view),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{section_index, Layer, NO_FLUID};

    /// Axis-aligned box frustum: inside `min ..= max` in world blocks.
    fn box_planes(min: [f32; 3], max: [f32; 3]) -> [[f32; 4]; 6] {
        [
            [1.0, 0.0, 0.0, -min[0]],
            [-1.0, 0.0, 0.0, max[0]],
            [0.0, 1.0, 0.0, -min[1]],
            [0.0, -1.0, 0.0, max[1]],
            [0.0, 0.0, 1.0, -min[2]],
            [0.0, 0.0, -1.0, max[2]],
        ]
    }

    fn quad_at(x: f32, layer: Layer) -> Quad {
        Quad {
            positions: [
                [x, 1.0, 1.0],
                [x + 1.0, 1.0, 1.0],
                [x + 1.0, 1.0, 2.0],
                [x, 1.0, 2.0],
            ],
            state_id: 1,
            tint: 0,
            flow: [0.0; 2],
            ao: [3; 4],
            block_light: [0; 4],
            sky_light: [15; 4],
            face_light: Light::new(0, 15),
            direction: Direction::Up,
            layer,
            diagonal: 0,
            fluid_kind: NO_FLUID,
            flags: 0,
            reserved: 0,
        }
    }

    fn dense_two_block_section() -> Section {
        let mut blocks = Box::new([Block::AIR; SECTION_CELLS]);
        blocks[section_index(15, 8, 8)] = Block::opaque_cube(1);
        Section {
            blocks,
            block_light: [0; crate::LIGHT_BYTES],
            sky_light: [0xff; crate::LIGHT_BYTES],
        }
    }

    #[test]
    fn meshing_compacts_dense_snapshot_without_changing_quads() {
        let coord = SectionCoord(0, 0, 0);
        let mut cache = MeshCache::default();
        cache.insert(coord, dense_two_block_section());
        let original = cache.build(coord);
        let original_input = cache.snapshot_section_input(coord, 1).unwrap();
        let original_built = build_and_pack_section_mesh(&original_input);
        assert_eq!(cache.mesh_cache_dense_bytes(), 65_536);

        cache.rebuild_dirty(usize::MAX);
        assert_eq!(cache.mesh_cache_dense_bytes(), 0);
        assert!(cache.mesh_cache_blocks_heap_bytes() < 65_536);
        assert_eq!(cache.build(coord), original);
        let compact_input = cache.snapshot_section_input(coord, 1).unwrap();
        assert_eq!(build_and_pack_section_mesh(&compact_input), original_built);
        assert_eq!(cache.mesh(coord), Some(original.as_slice()));
        assert_eq!(cache.mesh_cache_dense_bytes(), 0);
    }

    #[test]
    fn compact_snapshots_preserve_neighbor_arrival_and_boundary_edit_remeshes() {
        let center = SectionCoord(0, 0, 0);
        let east = SectionCoord(1, 0, 0);
        let mut cache = MeshCache::default();
        cache.insert(center, dense_two_block_section());
        cache.rebuild_dirty(usize::MAX);
        let east_faces_without_neighbor = cache
            .mesh(center)
            .unwrap()
            .iter()
            .filter(|quad| quad.direction == Direction::East)
            .count();
        assert_eq!(east_faces_without_neighbor, 1);
        assert_eq!(cache.mesh_cache_dense_bytes(), 0);

        let mut neighbor = Box::new([Block::AIR; SECTION_CELLS]);
        neighbor[section_index(0, 8, 8)] = Block::opaque_cube(2);
        cache.insert(
            east,
            Section {
                blocks: neighbor,
                block_light: [0; crate::LIGHT_BYTES],
                sky_light: [0xff; crate::LIGHT_BYTES],
            },
        );
        assert_eq!(cache.pending(), 2);
        cache.rebuild_dirty(usize::MAX);
        let east_faces_with_neighbor = cache
            .mesh(center)
            .unwrap()
            .iter()
            .filter(|quad| quad.direction == Direction::East)
            .count();
        assert_eq!(east_faces_with_neighbor, 0);
        assert_eq!(cache.mesh_cache_dense_bytes(), 0);

        assert!(cache.set_cell(east, [0, 8, 8], Block::AIR, Light::new(0, 15)));
        assert!(cache.pending() >= 2);
        cache.rebuild_dirty(usize::MAX);
        let east_faces_after_edit = cache
            .mesh(center)
            .unwrap()
            .iter()
            .filter(|quad| quad.direction == Direction::East)
            .count();
        assert_eq!(east_faces_after_edit, 1);
        assert_eq!(cache.mesh_cache_dense_bytes(), 0);
    }

    #[test]
    fn ordered_rebuild_runs_in_frustum_near_camera_first() {
        let mut cache = MeshCache::default();
        let near = SectionCoord(0, 0, 0);
        let mid = SectionCoord(1, 0, 0);
        let far = SectionCoord(5, 0, 0);
        let behind = SectionCoord(-2, 0, 0);
        for coord in [far, behind, mid, near] {
            cache.insert(coord, Section::filled(Block::AIR, Light::new(0, 15)));
        }
        // Inside x >= 0; camera at block (8, 8, 8).
        let planes = box_planes([0.0, -1024.0, -1024.0], [1024.0; 3]);
        let out = cache.rebuild_dirty_ordered(usize::MAX, [8.0, 8.0, 8.0], &planes);
        assert_eq!(out, [near, mid, far, behind]);

        for coord in [far, behind, mid, near] {
            cache.dirty.insert(coord);
        }
        let out = cache.rebuild_dirty_ordered(2, [8.0, 8.0, 8.0], &planes);
        assert_eq!(out, [near, mid]);
        assert_eq!(cache.pending(), 2);
    }

    #[test]
    fn ordered_rebuild_retries_deferred_uploads_and_adapts_to_frame_p95() {
        let mut cache = MeshCache::default();
        for x in 0..17 {
            cache.insert(
                SectionCoord(x * 2, 0, 0),
                Section::filled(Block::AIR, Light::new(0, 15)),
            );
        }

        let rebuilt = cache.rebuild_dirty_ordered(17, [0.0; 3], &[]);
        assert_eq!(rebuilt.len(), 8);
        assert_eq!(cache.upload_budget().used_uploads(), 8);
        assert_eq!(cache.pending(), 9);
        assert!(rebuilt.iter().all(|&coord| cache.mesh(coord).is_some()));

        cache.report_frame_time_p95_us(30_000.0);
        assert_eq!(cache.upload_budget().uploads_per_frame(), 4);
        let rebuilt = cache.rebuild_dirty_ordered(17, [0.0; 3], &[]);
        assert_eq!(rebuilt.len(), 4);
        assert_eq!(cache.pending(), 5);

        cache.report_frame_time_p95_us(5_000.0);
        assert_eq!(cache.upload_budget().uploads_per_frame(), 5);
        let rebuilt = cache.rebuild_dirty_ordered(17, [0.0; 3], &[]);
        assert_eq!(rebuilt.len(), 5);
        assert_eq!(cache.pending(), 0);
    }

    #[test]
    fn translucent_resort_is_gated_on_camera_threshold() {
        let mut cache = MeshCache::default();
        let coord = SectionCoord(0, 0, 0);
        let stale = SectionCoord(0, 0, 1);
        let near_quad = quad_at(2.0, Layer::Translucent);
        let far_quad = quad_at(6.0, Layer::Translucent);
        let opaque_quad = quad_at(9.0, Layer::Opaque);
        cache.meshes.insert(
            coord,
            Arc::new(MeshPayload {
                quads: vec![near_quad, far_quad, opaque_quad],
                baked_faces: Arc::new(Vec::new()),
            }),
        );
        cache.meshes.insert(
            stale,
            Arc::new(MeshPayload {
                quads: vec![near_quad, far_quad],
                baked_faces: Arc::new(Vec::new()),
            }),
        );
        cache.dirty.insert(stale);

        // First sort always runs; camera at x=4 makes x=6.5 the far quad.
        assert!(cache.translucent_resort_due([4.0, 8.0, 8.0]));
        assert_eq!(cache.resort_translucent([4.0, 8.0, 8.0]), [coord]);
        assert_eq!(cache.meshes[&coord].quads[0], far_quad);
        assert_eq!(cache.meshes[&coord].quads[1], near_quad);
        // The opaque quad and the dirty section are untouched.
        assert_eq!(cache.meshes[&coord].quads[2], opaque_quad);
        assert_eq!(cache.meshes[&stale].quads[0], near_quad);

        // Small movement stays under the threshold: no work, origin kept.
        assert!(!cache.translucent_resort_due([4.5, 8.0, 8.0]));
        assert!(cache.resort_translucent([4.5, 8.0, 8.0]).is_empty());
        assert_eq!(cache.meshes[&coord].quads[0], far_quad);

        // Crossing the threshold re-sorts; x=5 flips which quad is farther.
        assert!(cache.translucent_resort_due([5.0, 8.0, 8.0]));
        assert_eq!(cache.resort_translucent([5.0, 8.0, 8.0]), [coord]);
        assert_eq!(cache.meshes[&coord].quads[0], near_quad);
        assert_eq!(cache.meshes[&coord].quads[1], far_quad);

        // A threshold of zero makes every movement a re-sort trigger, but an
        // unchanged order still reports nothing.
        cache.set_resort_threshold(0.0);
        assert!(cache.translucent_resort_due([5.0, 8.0, 8.0]));
        assert!(cache.resort_translucent([5.0, 8.0, 8.0]).is_empty());
        assert_eq!(cache.meshes[&coord].quads[0], near_quad);
    }

    /// Lazy cave meshing: a wanted set defers dirty coords out of every
    /// rebuild lane without dequeuing them; widening the set meshes them
    /// with no re-dirty, and `None` restores the mesh-everything default.
    #[test]
    fn wanted_sections_defer_and_promote_dirty_coords() {
        let mut cache = MeshCache::default();
        let wanted = SectionCoord(0, 0, 0);
        let deferred = SectionCoord(4, 0, 0);
        for coord in [wanted, deferred] {
            cache.insert(coord, Section::filled(Block::AIR, Light::new(0, 15)));
        }
        cache.set_wanted_sections(Some(BTreeSet::from([wanted])));

        // The ordered drain skips the deferred coord entirely: it stays
        // dirty, unmeshed, and does not consume the rebuild budget.
        let rebuilt = cache.rebuild_dirty_ordered(usize::MAX, [8.0; 3], &[]);
        assert_eq!(rebuilt, [wanted]);
        assert!(cache.mesh(wanted).is_some());
        assert!(cache.mesh(deferred).is_none());
        assert!(cache.dirty.contains(&deferred));
        assert_eq!(cache.pending(), 1);
        assert_eq!(cache.pending_admitted(), 0);

        // The priority-zero lane honours the same gate.
        let p0 = cache.rebuild_dirty_priority_zero([8.0; 3], 1024.0, usize::MAX);
        assert!(p0.is_empty());
        assert!(cache.mesh(deferred).is_none());

        // Promotion needs no re-dirty: widening the wanted set meshes the
        // deferred section on the next drain.
        cache.set_wanted_sections(Some(BTreeSet::from([wanted, deferred])));
        let rebuilt = cache.rebuild_dirty_ordered(usize::MAX, [8.0; 3], &[]);
        assert_eq!(rebuilt, [deferred]);
        assert!(cache.mesh(deferred).is_some());
        assert_eq!(cache.pending(), 0);

        // `None` restores the mesh-everything default — toggle-off parity.
        let late = SectionCoord(8, 0, 0);
        cache.insert(late, Section::filled(Block::AIR, Light::new(0, 15)));
        cache.set_wanted_sections(Some(BTreeSet::new()));
        assert!(
            cache
                .rebuild_dirty_ordered(usize::MAX, [8.0; 3], &[])
                .is_empty(),
            "an empty wanted set defers everything"
        );
        cache.set_wanted_sections(None);
        let rebuilt = cache.rebuild_dirty_ordered(usize::MAX, [8.0; 3], &[]);
        assert_eq!(rebuilt, [late]);
    }

    #[test]
    fn subtile_mask_keeps_exact_block_edit_locality_and_full_marks_all() {
        let mut cache = MeshCache::default();
        let coord = SectionCoord(0, 0, 0);
        cache.insert(coord, Section::filled(Block::AIR, Light::new(0, 15)));
        cache.rebuild_dirty(usize::MAX);
        assert_eq!(
            cache.take_section_subtile_mask(coord),
            SubtileDiffMask::EMPTY
        );

        // Interior voxel (5, 5, 5) -> exactly 1 sub-tile, not all 64.
        assert!(cache.mark_block_dirty(coord, 5, 5, 5));
        let mask = cache.take_section_subtile_mask(coord);
        assert_eq!(mask.dirty_count(), 1);
        assert_eq!(mask.dirty_bounds(), Some(([4, 4, 4], [7, 7, 7])));

        // Sub-tile boundary voxel (3, 5, 5) -> its own sub-tile plus the
        // face-adjacent one across x: exactly 2.
        assert!(cache.mark_block_dirty(coord, 3, 5, 5));
        let mask = cache.take_section_subtile_mask(coord);
        assert_eq!(mask.dirty_count(), 2);
        assert_eq!(mask.dirty_bounds(), Some(([0, 4, 4], [7, 7, 7])));

        // A corner voxel on all three sub-tile boundaries marks 8.
        assert!(cache.mark_block_dirty(coord, 3, 3, 3));
        assert_eq!(cache.take_section_subtile_mask(coord).dirty_count(), 8);

        // Rejected calls dirty nothing; `coord` stays pending from the
        // earlier marks until a rebuild clears it.
        assert!(!cache.mark_block_dirty(coord, 16, 0, 0));
        assert!(!cache.mark_block_dirty(SectionCoord(9, 9, 9), 0, 0, 0));
        assert!(cache.dirty.contains(&coord));
        cache.rebuild_dirty(usize::MAX);
        assert_eq!(
            cache.take_section_subtile_mask(coord),
            SubtileDiffMask::EMPTY
        );

        // set_cell wires the same precise tracking: an interior edit plus
        // a section-boundary edit accumulate exact sub-tiles, and the
        // neighbor section only marks the one facing the edited cell.
        let neighbor = SectionCoord(-1, 0, 0);
        cache.insert(neighbor, Section::filled(Block::AIR, Light::new(0, 15)));
        cache.rebuild_dirty(usize::MAX);
        let stone = Block::opaque_cube(7);
        assert!(cache.set_cell(coord, [5, 5, 5], stone, Light::new(0, 15)));
        assert!(cache.set_cell(coord, [0, 9, 9], stone, Light::new(0, 15)));
        let mask = cache.take_section_subtile_mask(coord);
        assert_eq!(mask.dirty_count(), 2);
        let nmask = cache.take_section_subtile_mask(neighbor);
        assert_eq!(nmask.dirty_count(), 1);
        assert_eq!(nmask.dirty_bounds(), Some(([12, 8, 8], [15, 11, 11])));

        // Whole-section invalidation reports all 64 sub-tiles.
        assert!(cache.mark_dirty(coord));
        assert_eq!(cache.take_section_subtile_mask(coord), SubtileDiffMask::ALL);
        assert!(!cache.mark_dirty(SectionCoord(9, 9, 9)));

        // Rebuilding drains both the dirty set and the recorded masks.
        cache.mark_block_dirty(coord, 1, 1, 1);
        cache.rebuild_dirty(usize::MAX);
        assert_eq!(
            cache.take_section_subtile_mask(coord),
            SubtileDiffMask::EMPTY
        );
    }

    /// Identical content at two coordinates shares one non-baked mesh, and
    /// the baked path keys on fingerprint + catalog epoch + world origin:
    /// re-dirtying unchanged inputs hits, while a neighbor edge-cell edit
    /// or an epoch bump misses.
    #[test]
    fn content_hash_dedupe_covers_baked_and_plain_paths() {
        use crate::vanilla_block_models::VanillaBlockModelCatalog;

        let mut cache = MeshCache::default();
        let a = SectionCoord(0, 0, 0);
        let b = SectionCoord(3, 0, 0);
        for coord in [a, b] {
            cache.insert(coord, dense_two_block_section());
        }

        // Plain path: identical content at different coords shares the
        // payload `Arc`.
        cache.rebuild_dirty(usize::MAX);
        assert!(Arc::ptr_eq(&cache.meshes[&a], &cache.meshes[&b]));

        // Baked path: an empty catalog still exercises the epoch/origin
        // key — every state misses the baker, which is fine, the dedupe
        // counters are what this test pins.
        let mut baked = BakedBlockStateCache::new(
            VanillaBlockModelCatalog::new(Vec::new()),
            vec!["minecraft:air".into(), "minecraft:stone".into()],
        );
        let hits_before = cache.content_meshes.hits();
        let misses_before = cache.content_meshes.misses();
        for coord in [a, b] {
            cache.dirty.insert(coord);
        }
        let (rebuilt, _) =
            cache.rebuild_dirty_ordered_with_baked_models(usize::MAX, [0.0; 3], &[], &mut baked, 1);
        assert_eq!(rebuilt.len(), 2);
        // Baked keys carry the world origin, so distinct coords never
        // alias: two misses, zero hits.
        assert_eq!(cache.content_meshes.misses(), misses_before + 2);
        assert_eq!(cache.content_meshes.hits(), hits_before);

        // Unchanged inputs + same epoch: re-dirty and rebuild hits the
        // content cache for both sections.
        for coord in [a, b] {
            cache.dirty.insert(coord);
        }
        let (rebuilt, _) =
            cache.rebuild_dirty_ordered_with_baked_models(usize::MAX, [0.0; 3], &[], &mut baked, 1);
        assert_eq!(rebuilt.len(), 2);
        assert_eq!(cache.content_meshes.hits(), hits_before + 2);
        assert_eq!(cache.content_meshes.misses(), misses_before + 2);

        // Catalog epoch bump invalidates every baked entry.
        for coord in [a, b] {
            cache.dirty.insert(coord);
        }
        let (rebuilt, _) =
            cache.rebuild_dirty_ordered_with_baked_models(usize::MAX, [0.0; 3], &[], &mut baked, 2);
        assert_eq!(rebuilt.len(), 2);
        assert_eq!(cache.content_meshes.misses(), misses_before + 4);

        // A neighbor edge-cell edit changes the halo stream: the section
        // whose fingerprint covers that cell misses even at the same epoch.
        // `b` sits at x=3; its west halo samples section x=2 — insert an
        // opaque block on `b`'s own west boundary? No: the halo is sampled
        // from NEIGHBORS, so edit the neighbor at SectionCoord(2,0,0)'s
        // east face which `b` samples... `b`'s west neighbor is x=2. Place
        // the neighbor and give it a boundary block `b`'s mesher reads.
        let west = SectionCoord(2, 0, 0);
        let mut neighbor_blocks = Box::new([Block::AIR; SECTION_CELLS]);
        neighbor_blocks[section_index(15, 8, 8)] = Block::opaque_cube(9);
        cache.insert(
            west,
            Section {
                blocks: neighbor_blocks,
                block_light: [0; crate::LIGHT_BYTES],
                sky_light: [0xff; crate::LIGHT_BYTES],
            },
        );
        cache.rebuild_dirty(usize::MAX);
        // `b`'s fingerprint now differs (new halo sample) -> miss.
        cache.dirty.insert(b);
        let misses_now = cache.content_meshes.misses();
        let (rebuilt, _) =
            cache.rebuild_dirty_ordered_with_baked_models(usize::MAX, [0.0; 3], &[], &mut baked, 2);
        assert!(rebuilt.contains(&b));
        assert!(cache.content_meshes.misses() > misses_now);
    }
}
