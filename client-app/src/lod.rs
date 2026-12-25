// SPDX-License-Identifier: LGPL-3.0-or-later
//! Distance-tiered far-terrain LOD column store: summarized `LodCell` grids
//! keyed by chunk column, drawing that never overlaps full-detail meshes,
//! LRU/farthest-first eviction under a strict byte budget, and the opt-in
//! `megu:lod_v1` wire codec.

use std::collections::HashSet;

use megu_client_mesh::{
    downsample_rich_coarse, summarize_column, summarize_column_rich, LodCell, LodNeighborHeights,
    LodRichCell, SectionView, LOD_COARSE, LOD_FINE,
};
use megu_core::coords::CoordMap;
use megu_core::lz4::{compress_block, decompress_block};

/// Distance tier for one chunk column, measured in Chebyshev chunk units
/// from the camera column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LodTier {
    /// Inside `full_detail_radius`: rendered by the regular section meshes.
    FullDetail,
    /// Inside `fine_lod_radius`: drawn from the 16x16 per-block summary.
    Fine,
    /// Inside `coarse_lod_radius`: drawn from the 4x4 footprint summary.
    Coarse,
    /// Beyond `coarse_lod_radius`: not drawn at all.
    Culled,
}

/// One column selected for LOD drawing by [`LodManager::active_lod_columns`].
/// `tier` is always `LodTier::Fine` or `LodTier::Coarse`; columns inside the
/// full-detail radius that are not yet meshed are promoted to `Fine` so no
/// hole appears while their meshes stream in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LodDrawColumn {
    pub cx: i32,
    pub cz: i32,
    pub tier: LodTier,
}

/// Radii are Chebyshev distances in chunk columns and must satisfy
/// `full_detail_radius <= fine_lod_radius <= coarse_lod_radius`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LodConfig {
    /// Columns at or inside this distance render full-detail meshes only.
    pub full_detail_radius: i32,
    /// Columns beyond full detail up to this distance draw fine LOD cells.
    pub fine_lod_radius: i32,
    /// Columns beyond fine up to this distance draw coarse LOD cells.
    pub coarse_lod_radius: i32,
    /// Strict cap on stored summary bytes; inserts evict farthest-then-oldest
    /// columns until the total fits. A single column larger than the cap is
    /// not stored at all.
    pub max_memory_bytes: usize,
    /// Deadband, in chunk columns, applied around tier transitions. The last
    /// rendered tier is retained while the camera oscillates inside this
    /// margin so boundary crossings do not flicker between full detail,
    /// fine LOD and coarse LOD.
    pub transition_hysteresis_chunks: i32,
}

impl Default for LodConfig {
    fn default() -> Self {
        Self {
            full_detail_radius: 8,
            fine_lod_radius: 32,
            coarse_lod_radius: 128,
            max_memory_bytes: 64 * 1024 * 1024,
            transition_hysteresis_chunks: 1,
        }
    }
}

/// Snapshot of [`LodManager`] state. `fine_drawn`, `coarse_drawn` and
/// `skipped_full_detail` describe the most recent
/// [`LodManager::active_lod_columns`] call; the rest are cumulative/current.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LodStats {
    pub stored_columns: usize,
    /// Resident entry metadata plus compressed payload capacity.
    pub memory_bytes: usize,
    pub uncompressed_bytes: usize,
    pub compressed_bytes: usize,
    /// Compression ratio scaled by 1000 (`2500` means 2.5x).
    pub compression_ratio_milli: usize,
    pub evictions: u64,
    pub fine_drawn: usize,
    pub coarse_drawn: usize,
    pub skipped_full_detail: usize,
}

/// A decoded `megu:lod_v1` frame: one column summary at `resolution`
/// (`LOD_COARSE` or `LOD_FINE`) with `resolution * resolution` cells in
/// x-fastest, z-major order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LodFrame {
    pub cx: i32,
    pub cz: i32,
    pub resolution: usize,
    pub cells: Vec<LodCell>,
}

/// Why a `lod_v1` frame failed to decode or encode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LodError {
    BadResolution,
    BadCellCount,
    Truncated,
    BadMagic,
    BadVersion,
    TrailingBytes,
}

const LOD_V1_MAGIC: &[u8; 4] = b"LOD1";
const LOD_V1_VERSION: u8 = 1;
const LOD_V1_HEADER: usize = 16;
const LOD_V1_CELL_BYTES: usize = 11;
const LOD_RICH_CELL_BYTES: usize = 33;

/// Cached neighbor border surface height strips for O(1) cross-chunk LOD
/// stitching without decompressing adjacent columns.
#[derive(Clone, Copy, Debug)]
pub struct LodBorderStrips {
    neg_x: Option<[i16; LOD_FINE]>,
    pos_x: Option<[i16; LOD_FINE]>,
    neg_z: Option<[i16; LOD_FINE]>,
    pos_z: Option<[i16; LOD_FINE]>,
    len: usize,
}

impl LodBorderStrips {
    pub fn as_neighbor_heights(&self) -> LodNeighborHeights<'_> {
        let len = self.len;
        LodNeighborHeights {
            neg_x: self.neg_x.as_ref().map(|a| &a[..len]),
            pos_x: self.pos_x.as_ref().map(|a| &a[..len]),
            neg_z: self.neg_z.as_ref().map(|a| &a[..len]),
            pos_z: self.pos_z.as_ref().map(|a| &a[..len]),
        }
    }
}

struct LodEntry {
    /// LZ4 block containing the fine-resolution cells in the stable 11-byte
    /// wire representation. Decoded cells are materialized only on demand.
    compressed_cells: Vec<u8>,
    uncompressed_bytes: usize,
    /// Optional LZ4 block containing the 33-byte multi-layer [`LodRichCell`]
    /// summary (ground + subsurface cliff + water depth + overhead canopy).
    compressed_rich: Option<Vec<u8>>,
    uncompressed_rich_bytes: usize,
    /// Surface height border strips in `[x=0, x=15, z=0, z=15]` order so
    /// neighboring chunks stitch seamlessly without decompressing this entry.
    border_heights: [[i16; LOD_FINE]; 4],
    last_tick: u64,
    /// Tier this column was last drawn at, or `None` before its first
    /// [`LodManager::active_lod_columns`] call. Kept with the entry so the tier
    /// pass walks one map instead of probing a second one per column.
    last_tier: Option<LodTier>,
}

fn entry_bytes(entry: &LodEntry) -> usize {
    std::mem::size_of::<LodEntry>()
        + entry.compressed_cells.capacity()
        + entry
            .compressed_rich
            .as_ref()
            .map_or(0, |buf| buf.capacity())
}

fn border_heights_from_basic(cells: &[LodCell; LOD_FINE * LOD_FINE]) -> [[i16; LOD_FINE]; 4] {
    let mut b = [[-1i16; LOD_FINE]; 4];
    for i in 0..LOD_FINE {
        b[0][i] = cells[i * LOD_FINE].top_y; // x = 0
        b[1][i] = cells[i * LOD_FINE + (LOD_FINE - 1)].top_y; // x = 15
        b[2][i] = cells[i].top_y; // z = 0
        b[3][i] = cells[(LOD_FINE - 1) * LOD_FINE + i].top_y; // z = 15
    }
    b
}

fn border_heights_from_rich(cells: &[LodRichCell; LOD_FINE * LOD_FINE]) -> [[i16; LOD_FINE]; 4] {
    let mut b = [[-1i16; LOD_FINE]; 4];
    for i in 0..LOD_FINE {
        b[0][i] = cells[i * LOD_FINE].surface.top_y;
        b[1][i] = cells[i * LOD_FINE + (LOD_FINE - 1)].surface.top_y;
        b[2][i] = cells[i].surface.top_y;
        b[3][i] = cells[(LOD_FINE - 1) * LOD_FINE + i].surface.top_y;
    }
    b
}

fn encode_rich_cells_into(cells: &[LodRichCell], out: &mut [u8]) {
    debug_assert_eq!(out.len(), cells.len() * LOD_RICH_CELL_BYTES);
    for (c, dst) in cells
        .iter()
        .zip(out.as_chunks_mut::<LOD_RICH_CELL_BYTES>().0)
    {
        dst[0..4].copy_from_slice(&c.surface.state_id.to_le_bytes());
        dst[4..8].copy_from_slice(&c.surface.tint.to_le_bytes());
        dst[8..10].copy_from_slice(&c.surface.top_y.to_le_bytes());
        dst[10] = c.surface.light;
        dst[11..15].copy_from_slice(&c.sub_state_id.to_le_bytes());
        dst[15..19].copy_from_slice(&c.sub_tint.to_le_bytes());
        dst[19] = c.water_depth;
        dst[20..24].copy_from_slice(&c.canopy_state_id.to_le_bytes());
        dst[24..28].copy_from_slice(&c.canopy_tint.to_le_bytes());
        dst[28..30].copy_from_slice(&c.canopy_top_y.to_le_bytes());
        dst[30..32].copy_from_slice(&c.canopy_bottom_y.to_le_bytes());
        dst[32] = c.canopy_light;
    }
}

fn decode_rich_cells(bytes: &[u8]) -> Vec<LodRichCell> {
    bytes
        .as_chunks::<LOD_RICH_CELL_BYTES>()
        .0
        .iter()
        .map(|d| {
            let mut surface = LodCell::EMPTY;
            surface.state_id = u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
            surface.tint = u32::from_le_bytes([d[4], d[5], d[6], d[7]]);
            surface.top_y = i16::from_le_bytes([d[8], d[9]]);
            surface.light = d[10];
            LodRichCell {
                surface,
                sub_state_id: u32::from_le_bytes([d[11], d[12], d[13], d[14]]),
                sub_tint: u32::from_le_bytes([d[15], d[16], d[17], d[18]]),
                water_depth: d[19],
                canopy_state_id: u32::from_le_bytes([d[20], d[21], d[22], d[23]]),
                canopy_tint: u32::from_le_bytes([d[24], d[25], d[26], d[27]]),
                canopy_top_y: i16::from_le_bytes([d[28], d[29]]),
                canopy_bottom_y: i16::from_le_bytes([d[30], d[31]]),
                canopy_light: d[32],
            }
        })
        .collect()
}

fn downsample_edge_strip(strip: &[i16; LOD_FINE]) -> [i16; LOD_FINE] {
    let mut out = [-1i16; LOD_FINE];
    let foot = LOD_FINE / LOD_COARSE;
    for i in 0..LOD_COARSE {
        let mut vals = [0i16; 4];
        let mut n = 0usize;
        for b in 0..foot {
            let h = strip[i * foot + b];
            if h >= 0 {
                vals[n] = h;
                n += 1;
            }
        }
        if n > 0 {
            vals[..n].sort_unstable();
            out[i] = vals[n / 2];
        }
    }
    out
}

fn encode_cells_into(cells: &[LodCell], out: &mut [u8]) {
    debug_assert_eq!(out.len(), cells.len() * LOD_V1_CELL_BYTES);
    for (cell, dst) in cells.iter().zip(out.as_chunks_mut::<LOD_V1_CELL_BYTES>().0) {
        dst[0..4].copy_from_slice(&cell.state_id.to_le_bytes());
        dst[4..8].copy_from_slice(&cell.tint.to_le_bytes());
        dst[8..10].copy_from_slice(&cell.top_y.to_le_bytes());
        dst[10] = cell.light;
    }
}

fn decode_cells(bytes: &[u8]) -> Vec<LodCell> {
    bytes
        .as_chunks::<11>()
        .0
        .iter()
        .map(|chunk| {
            let mut cell = LodCell::EMPTY;
            cell.state_id = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
            cell.tint = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
            cell.top_y = i16::from_le_bytes([chunk[8], chunk[9]]);
            cell.light = chunk[10];
            cell
        })
        .collect()
}

fn chebyshev(camera: (i32, i32), cx: i32, cz: i32) -> i64 {
    (i64::from(cx) - i64::from(camera.0))
        .abs()
        .max((i64::from(cz) - i64::from(camera.1)).abs())
}

/// Reduce a fine (16x16) summary to the coarse (4x4) footprint summary,
/// keeping the highest `top_y` cell per footprint — identical to running
/// `summarize_column` at `LOD_COARSE` because fine cells already hold the
/// per-block-column tops.
pub fn coarse_cells(fine: &[LodCell]) -> [LodCell; LOD_COARSE * LOD_COARSE] {
    debug_assert_eq!(fine.len(), LOD_FINE * LOD_FINE);
    let foot = LOD_FINE / LOD_COARSE;
    let mut out = [LodCell::EMPTY; LOD_COARSE * LOD_COARSE];
    for cz in 0..LOD_COARSE {
        for cx in 0..LOD_COARSE {
            let mut best = LodCell::EMPTY;
            for bz in 0..foot {
                for bx in 0..foot {
                    let cell = fine[(cz * foot + bz) * LOD_FINE + cx * foot + bx];
                    if cell.top_y > best.top_y {
                        best = cell;
                    }
                }
            }
            out[cz * LOD_COARSE + cx] = best;
        }
    }
    out
}

/// How a fine 16x16 summary is reduced to a coarse 4x4 footprint summary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LodDownsampleMode {
    /// Historical maximum-height reduction. This exactly matches
    /// `summarize_column(..., LOD_COARSE, ...)` and remains the wire/default
    /// compatibility mode.
    #[default]
    Legacy,
    /// Prominence-aware reduction used by the seamless renderer: narrow,
    /// low-prominence spikes do not smear across a whole 4x4 footprint,
    /// while broad roofs, tall landmarks, water surfaces and bright
    /// emissive blocks remain visible at distance.
    Faithful,
}

fn emissive_lod_cell(cell: LodCell) -> bool {
    cell.light & 0x0f >= 12
}

/// Prominence-aware coarse reduction. A spike is suppressed only when it is
/// narrow (fewer than three mutually supporting fine cells), moderately
/// taller than the neighborhood median (three to nine blocks), and not a
/// bright emissive block. Taller spikes remain as landmarks, broad roofs
/// remain through their support count, and contiguous water/terrain surfaces
/// remain through the median-high contour.
pub fn coarse_cells_faithful(fine: &[LodCell]) -> [LodCell; LOD_COARSE * LOD_COARSE] {
    debug_assert_eq!(fine.len(), LOD_FINE * LOD_FINE);
    let foot = LOD_FINE / LOD_COARSE;
    let mut out = [LodCell::EMPTY; LOD_COARSE * LOD_COARSE];
    for cz in 0..LOD_COARSE {
        for cx in 0..LOD_COARSE {
            let mut cells = [LodCell::EMPTY; 16];
            for bz in 0..foot {
                for bx in 0..foot {
                    cells[bz * foot + bx] = fine[(cz * foot + bz) * LOD_FINE + cx * foot + bx];
                }
            }
            let mut heights = [0i16; 16];
            let mut height_len = 0usize;
            for &cell in &cells {
                if !cell.is_empty() {
                    heights[height_len] = cell.top_y;
                    height_len += 1;
                }
            }
            if height_len == 0 {
                out[cz * LOD_COARSE + cx] = LodCell::EMPTY;
                continue;
            }
            heights[..height_len].sort_unstable();
            let median = heights[height_len / 2];
            let best = cells
                .iter()
                .copied()
                .filter(|cell| !cell.is_empty())
                .max_by_key(|cell| (cell.top_y, cell.state_id))
                .unwrap_or(LodCell::EMPTY);
            let support = cells
                .iter()
                .copied()
                .filter(|cell| !cell.is_empty() && cell.top_y >= best.top_y.saturating_sub(2))
                .count();
            let prominence = i32::from(best.top_y) - i32::from(median);
            let isolated_small_spike =
                (3..10).contains(&prominence) && support < 3 && !emissive_lod_cell(best);
            let selected = if isolated_small_spike {
                let spike_floor = best.top_y.saturating_sub(1);
                cells
                    .iter()
                    .copied()
                    .filter(|cell| {
                        !cell.is_empty() && (cell.top_y < spike_floor || emissive_lod_cell(*cell))
                    })
                    .max_by_key(|cell| (cell.top_y, cell.state_id))
                    .unwrap_or(best)
            } else {
                best
            };
            out[cz * LOD_COARSE + cx] = selected;
        }
    }
    out
}

/// Reduce `fine` with the selected mode.
pub fn coarse_cells_with_mode(
    fine: &[LodCell],
    mode: LodDownsampleMode,
) -> [LodCell; LOD_COARSE * LOD_COARSE] {
    match mode {
        LodDownsampleMode::Legacy => coarse_cells(fine),
        LodDownsampleMode::Faithful => coarse_cells_faithful(fine),
    }
}

/// Drop-skirt depth in blocks for the four horizontal sides of one LOD cell.
/// Depths are conservative, saturated at 32 blocks, and boundary sides carry
/// at least a one-block skirt so the transition into full-detail terrain has
/// no sky crack while the neighboring mesh streams in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LodSkirtDepth {
    pub neg_x: u8,
    pub pos_x: u8,
    pub neg_z: u8,
    pub pos_z: u8,
}

impl LodSkirtDepth {
    pub const NONE: Self = Self {
        neg_x: 0,
        pos_x: 0,
        neg_z: 0,
        pos_z: 0,
    };
    pub const MAX_DEPTH: u8 = 32;

    pub fn max_depth(self) -> u8 {
        self.neg_x.max(self.pos_x).max(self.neg_z).max(self.pos_z)
    }
}

/// Compute per-cell drop skirts for an `edge * edge` x-fastest, z-major LOD
/// grid. A high cell skirts toward lower or empty neighbors; edge cells use
/// the nearest interior column as the continuation estimate and always keep
/// a one-block seam-overlap skirt.
pub fn compute_cell_skirts(cells: &[LodCell], edge: usize) -> Vec<LodSkirtDepth> {
    assert!(edge > 0 && cells.len() == edge * edge);
    let at = |x: isize, z: isize| -> Option<LodCell> {
        if x >= 0 && z >= 0 && (x as usize) < edge && (z as usize) < edge {
            Some(cells[z as usize * edge + x as usize])
        } else {
            None
        }
    };
    let mut out = vec![LodSkirtDepth::NONE; cells.len()];
    for z in 0..edge {
        for x in 0..edge {
            let cell = cells[z * edge + x];
            if cell.is_empty() {
                continue;
            }
            let mut depths = [0u8; 4];
            for (side, (dx, dz)) in [(-1isize, 0isize), (1, 0), (0, -1), (0, 1)]
                .iter()
                .enumerate()
            {
                let xi = x as isize;
                let zi = z as isize;
                let neighbor = at(xi + dx, zi + dz);
                let boundary = neighbor.is_none();
                let estimate = neighbor.or_else(|| at(xi - dx, zi - dz)).unwrap_or(cell);
                let depth = if estimate.is_empty() {
                    LodSkirtDepth::MAX_DEPTH
                } else {
                    (i32::from(cell.top_y) - i32::from(estimate.top_y))
                        .clamp(0, i32::from(LodSkirtDepth::MAX_DEPTH)) as u8
                };
                depths[side] = if boundary { depth.max(1) } else { depth };
            }
            out[z * edge + x] = LodSkirtDepth {
                neg_x: depths[0],
                pos_x: depths[1],
                neg_z: depths[2],
                pos_z: depths[3],
            };
        }
    }
    out
}

/// Store of summarized LOD columns with distance-tiered drawing and a strict
/// memory budget. Single-threaded; no interior locking.
pub struct LodManager {
    config: LodConfig,
    entries: CoordMap<(i32, i32), LodEntry>,
    memory_bytes: usize,
    evictions: u64,
    tick: u64,
    camera: (i32, i32),
    fine_drawn: usize,
    coarse_drawn: usize,
    skipped_full_detail: usize,
}

impl LodManager {
    pub fn new(config: LodConfig) -> Self {
        assert!(
            0 <= config.full_detail_radius
                && config.full_detail_radius <= config.fine_lod_radius
                && config.fine_lod_radius <= config.coarse_lod_radius,
            "LOD radii must be non-negative and ordered full <= fine <= coarse"
        );
        Self {
            config,
            entries: CoordMap::default(),
            memory_bytes: 0,
            evictions: 0,
            tick: 0,
            camera: (0, 0),
            fine_drawn: 0,
            coarse_drawn: 0,
            skipped_full_detail: 0,
        }
    }

    pub fn config(&self) -> LodConfig {
        self.config
    }

    pub fn stats(&self) -> LodStats {
        let uncompressed_bytes = self
            .entries
            .values()
            .map(|entry| entry.uncompressed_bytes)
            .sum();
        let compressed_bytes = self
            .entries
            .values()
            .map(|entry| entry.compressed_cells.len())
            .sum();
        LodStats {
            stored_columns: self.entries.len(),
            memory_bytes: self.memory_bytes,
            uncompressed_bytes,
            compressed_bytes,
            compression_ratio_milli: uncompressed_bytes
                .saturating_mul(1000)
                .checked_div(compressed_bytes)
                .unwrap_or(0),
            evictions: self.evictions,
            fine_drawn: self.fine_drawn,
            coarse_drawn: self.coarse_drawn,
            skipped_full_detail: self.skipped_full_detail,
        }
    }

    /// Distance tier for a column, measured from the last camera position
    /// passed to [`LodManager::active_lod_columns`] (or (0, 0) before then).
    pub fn tier_for(&self, cx: i32, cz: i32) -> LodTier {
        self.tier_at(self.camera, cx, cz)
    }

    /// Far-horizon ring a column beyond `coarse_lod_radius` falls into,
    /// measured from the last camera position. The summarized-column
    /// store stops at the coarse radius; every `LodTier::Culled` column
    /// past it is drawn by the direct-sampled [`crate::far_direct_lod`]
    /// rings, classified by the same Chebyshev chunk distance. Columns
    /// still inside the summarized radii return `None`.
    pub fn far_ring_for(
        &self,
        cx: i32,
        cz: i32,
    ) -> Option<crate::far_direct_lod::LodRingLevel> {
        let distance = chebyshev(self.camera, cx, cz);
        if distance <= i64::from(self.config.coarse_lod_radius) {
            return None;
        }
        crate::far_direct_lod::LodRingLevel::for_distance(distance as u32)
    }

    fn tier_at(&self, camera: (i32, i32), cx: i32, cz: i32) -> LodTier {
        Self::tier_for_distance(&self.config, chebyshev(camera, cx, cz))
    }

    /// Summarize `views` (bottom to top `SectionView`s of one chunk column)
    /// and store the result at fine resolution, reusing the entry's buffer
    /// when the column is already present. Returns whether the column is
    /// stored afterwards; a column that alone exceeds `max_memory_bytes` is
    /// evicted again by the budget pass and reports `false`.
    pub fn insert_column(&mut self, cx: i32, cz: i32, views: &[SectionView<'_>]) -> bool {
        let mut cells = [LodCell::EMPTY; LOD_FINE * LOD_FINE];
        summarize_column(views, LOD_FINE, &mut cells);
        self.insert_fine_cells(cx, cz, &cells, None)
    }

    /// Summarize `views` into a multi-layer [`LodRichCell`] grid (ground +
    /// subsurface cliff + water depth + separated tree canopy) alongside the
    /// compatible wire summary, storing both LZ4-compressed under the strict
    /// memory budget.
    pub fn insert_rich_column(&mut self, cx: i32, cz: i32, views: &[SectionView<'_>]) -> bool {
        let mut rich = [LodRichCell::EMPTY; LOD_FINE * LOD_FINE];
        summarize_column_rich(views, LOD_FINE, &mut rich);
        let mut basic = [LodCell::EMPTY; LOD_FINE * LOD_FINE];
        for (dst, src) in basic.iter_mut().zip(rich.iter()) {
            *dst = if src.has_canopy() {
                LodCell::new(
                    src.canopy_state_id,
                    src.canopy_tint,
                    src.canopy_top_y,
                    src.canopy_light,
                )
            } else {
                src.surface
            };
        }
        self.insert_fine_cells(cx, cz, &basic, Some(&rich))
    }

    /// Store one pre-summarized `megu:lod_v1` wire [`LodFrame`] (either
    /// `LOD_FINE` 16x16 or `LOD_COARSE` 4x4) in the column store under the
    /// same LZ4 budget and hysteresis state as [`Self::insert_column`].
    /// Coarse frames expand each 4x4 cell across its 4x4 fine footprint so
    /// subsequent coarse reduction roundtrips identically.
    pub fn insert_frame(&mut self, frame: &LodFrame) -> bool {
        if frame.resolution == LOD_FINE && frame.cells.len() == LOD_FINE * LOD_FINE {
            let mut cells = [LodCell::EMPTY; LOD_FINE * LOD_FINE];
            cells.copy_from_slice(&frame.cells);
            return self.insert_fine_cells(frame.cx, frame.cz, &cells, None);
        }
        if frame.resolution == LOD_COARSE && frame.cells.len() == LOD_COARSE * LOD_COARSE {
            let mut cells = [LodCell::EMPTY; LOD_FINE * LOD_FINE];
            let foot = LOD_FINE / LOD_COARSE;
            for cz in 0..LOD_COARSE {
                for cx in 0..LOD_COARSE {
                    let cell = frame.cells[cz * LOD_COARSE + cx];
                    for bz in 0..foot {
                        for bx in 0..foot {
                            cells[(cz * foot + bz) * LOD_FINE + cx * foot + bx] = cell;
                        }
                    }
                }
            }
            return self.insert_fine_cells(frame.cx, frame.cz, &cells, None);
        }
        false
    }

    fn insert_fine_cells(
        &mut self,
        cx: i32,
        cz: i32,
        cells: &[LodCell; LOD_FINE * LOD_FINE],
        rich: Option<&[LodRichCell; LOD_FINE * LOD_FINE]>,
    ) -> bool {
        self.tick += 1;
        let tick = self.tick;
        let mut encoded = [0u8; LOD_FINE * LOD_FINE * LOD_V1_CELL_BYTES];
        encode_cells_into(cells, &mut encoded);
        let (compressed_rich, uncompressed_rich_bytes, border_heights) = match rich {
            Some(rich_cells) => {
                let mut rich_buf = [0u8; LOD_FINE * LOD_FINE * LOD_RICH_CELL_BYTES];
                encode_rich_cells_into(rich_cells, &mut rich_buf);
                (
                    Some(compress_block(&rich_buf)),
                    rich_buf.len(),
                    border_heights_from_rich(rich_cells),
                )
            }
            None => (None, 0, border_heights_from_basic(cells)),
        };
        // A refresh of an already-stored column keeps its hysteresis input, so a
        // re-insert never resets the deadband by one frame.
        let last_tier = self.entries.get(&(cx, cz)).and_then(|old| old.last_tier);
        let entry = LodEntry {
            compressed_cells: compress_block(&encoded),
            uncompressed_bytes: encoded.len(),
            compressed_rich,
            uncompressed_rich_bytes,
            border_heights,
            last_tick: tick,
            last_tier,
        };
        let added_bytes = entry_bytes(&entry);
        if let Some(old) = self.entries.insert((cx, cz), entry) {
            self.memory_bytes -= entry_bytes(&old);
        }
        self.memory_bytes += added_bytes;
        self.evict_over_budget();
        self.entries.contains_key(&(cx, cz))
    }

    /// Drop a stored column, e.g. when its chunk unloads. Returns whether an
    /// entry was removed.
    pub fn remove_column(&mut self, cx: i32, cz: i32) -> bool {
        match self.entries.remove(&(cx, cz)) {
            Some(entry) => {
                self.memory_bytes -= entry_bytes(&entry);
                true
            }
            None => false,
        }
    }

    pub fn contains(&self, cx: i32, cz: i32) -> bool {
        self.entries.contains_key(&(cx, cz))
    }

    /// Fine-resolution cells for a stored column, decoded on demand.
    pub fn fine_cells(&self, cx: i32, cz: i32) -> Option<Vec<LodCell>> {
        let entry = self.entries.get(&(cx, cz))?;
        let bytes = decompress_block(&entry.compressed_cells, entry.uncompressed_bytes).ok()?;
        if bytes.len() != entry.uncompressed_bytes || bytes.len() % 11 != 0 {
            return None;
        }
        Some(decode_cells(&bytes))
    }

    /// Coarse-resolution cells for a stored column, derived from the fine
    /// summary on demand.
    pub fn coarse_cells(&self, cx: i32, cz: i32) -> Option<[LodCell; LOD_COARSE * LOD_COARSE]> {
        self.fine_cells(cx, cz).map(|cells| coarse_cells(&cells))
    }

    /// Coarse-resolution cells reduced with `mode`.
    pub fn coarse_cells_with_mode(
        &self,
        cx: i32,
        cz: i32,
        mode: LodDownsampleMode,
    ) -> Option<[LodCell; LOD_COARSE * LOD_COARSE]> {
        self.fine_cells(cx, cz)
            .map(|cells| coarse_cells_with_mode(&cells, mode))
    }

    /// Multi-layer fine-resolution cells for a stored column, falling back
    /// cleanly to promoted wire cells when only a `megu:lod_v1` frame was stored.
    pub fn rich_fine_cells(&self, cx: i32, cz: i32) -> Option<Vec<LodRichCell>> {
        let entry = self.entries.get(&(cx, cz))?;
        if let Some(compressed) = entry.compressed_rich.as_ref() {
            if let Ok(bytes) = decompress_block(compressed, entry.uncompressed_rich_bytes) {
                if bytes.len() == entry.uncompressed_rich_bytes
                    && bytes.len() % LOD_RICH_CELL_BYTES == 0
                {
                    return Some(decode_rich_cells(&bytes));
                }
            }
        }
        self.fine_cells(cx, cz)
            .map(|cells| cells.into_iter().map(LodRichCell::from_basic).collect())
    }

    /// Multi-layer coarse (4x4) cells for a stored column.
    pub fn rich_coarse_cells(&self, cx: i32, cz: i32) -> Option<[LodRichCell; LOD_COARSE * LOD_COARSE]> {
        self.rich_fine_cells(cx, cz)
            .map(|fine| downsample_rich_coarse(&fine))
    }

    /// O(1) cardinal neighbor border surface heights for `(cx, cz)` at `edge`
    /// (`LOD_FINE` or `LOD_COARSE`), used to eliminate fake chunk-border skirts.
    pub fn neighbor_border_strips(&self, cx: i32, cz: i32, edge: usize) -> LodBorderStrips {
        let map_strip = |raw: [i16; LOD_FINE]| {
            if edge == LOD_COARSE {
                downsample_edge_strip(&raw)
            } else {
                raw
            }
        };
        LodBorderStrips {
            neg_x: self
                .entries
                .get(&(cx - 1, cz))
                .map(|e| map_strip(e.border_heights[1])),
            pos_x: self
                .entries
                .get(&(cx + 1, cz))
                .map(|e| map_strip(e.border_heights[0])),
            neg_z: self
                .entries
                .get(&(cx, cz - 1))
                .map(|e| map_strip(e.border_heights[3])),
            pos_z: self
                .entries
                .get(&(cx, cz + 1))
                .map(|e| map_strip(e.border_heights[2])),
            len: edge,
        }
    }

    /// Live-horizon LOD selection: strictly excludes every column inside
    /// `effective_full_radius` (so generating/streaming real chunks are never
    /// replaced by blocky LOD stand-ins) as well as any column already backed
    /// by full-detail meshes beyond that radius.
    pub fn active_horizon_lod_columns(
        &mut self,
        camera: (i32, i32),
        effective_full_radius: i32,
        loaded_full: &HashSet<(i32, i32)>,
    ) -> Vec<LodDrawColumn> {
        let min_horizon = i64::from(effective_full_radius.max(0));
        let mut out = self.collect_active_lod_columns_inner(camera, loaded_full, Some(min_horizon));
        out.sort_by_cached_key(|c| (chebyshev(camera, c.cx, c.cz), c.cx, c.cz));
        out
    }

    /// Columns that should be drawn as LOD this frame, sorted by ascending
    /// distance then coordinates for deterministic output. `loaded_full`
    /// holds the chunk columns currently rendered at full detail; every stored
    /// column that appears there is skipped (counted in
    /// `skipped_full_detail`) so no column is ever drawn twice — regardless of
    /// the tier the hysteresis band would otherwise hold it in. Stored columns
    /// inside the full-detail radius but not yet meshed are emitted as `Fine`
    /// to avoid a hole while their meshes stream in.
    pub fn active_lod_columns(
        &mut self,
        camera: (i32, i32),
        loaded_full: &HashSet<(i32, i32)>,
    ) -> Vec<LodDrawColumn> {
        let mut out = self.collect_active_lod_columns(camera, loaded_full);
        // Cached keys: each column's Chebyshev distance is computed once instead
        // of once per comparison. The key ends in the column coordinates, which
        // are unique, so the order is fully determined.
        out.sort_by_cached_key(|c| (chebyshev(camera, c.cx, c.cz), c.cx, c.cz));
        out
    }

    /// Velocity-aware variant of [`LodManager::active_lod_columns`]. Columns
    /// inside the forward movement cone (`dot >= 0.5`) are ordered before
    /// trailing columns; within each class ordering remains distance then
    /// coordinates, so ties and zero velocity are fully deterministic.
    pub fn active_lod_columns_with_velocity(
        &mut self,
        camera: (i32, i32),
        vel_xz: (f32, f32),
        loaded_full: &HashSet<(i32, i32)>,
    ) -> Vec<LodDrawColumn> {
        let mut out = self.collect_active_lod_columns(camera, loaded_full);
        let speed = vel_xz.0.hypot(vel_xz.1);
        if !speed.is_finite() || speed <= 1.0e-4 {
            out.sort_by_key(|c| (chebyshev(camera, c.cx, c.cz), c.cx, c.cz));
            return out;
        }
        let dir = (f64::from(vel_xz.0 / speed), f64::from(vel_xz.1 / speed));
        let in_forward_cone = |column: &LodDrawColumn| {
            let dx = f64::from(column.cx) - f64::from(camera.0);
            let dz = f64::from(column.cz) - f64::from(camera.1);
            let len_sq = dx * dx + dz * dz;
            if len_sq <= 0.0 {
                return false;
            }
            let dot = dx * dir.0 + dz * dir.1;
            dot > 0.0 && dot * dot >= 0.25 * len_sq
        };
        out.sort_by_cached_key(|c| {
            (
                !in_forward_cone(c),
                chebyshev(camera, c.cx, c.cz),
                c.cx,
                c.cz,
            )
        });
        out
    }

    fn collect_active_lod_columns(
        &mut self,
        camera: (i32, i32),
        loaded_full: &HashSet<(i32, i32)>,
    ) -> Vec<LodDrawColumn> {
        self.collect_active_lod_columns_inner(camera, loaded_full, None)
    }

    fn collect_active_lod_columns_inner(
        &mut self,
        camera: (i32, i32),
        loaded_full: &HashSet<(i32, i32)>,
        strict_full_detail_radius: Option<i64>,
    ) -> Vec<LodDrawColumn> {
        self.camera = camera;
        self.fine_drawn = 0;
        self.coarse_drawn = 0;
        self.skipped_full_detail = 0;
        let mut out = Vec::with_capacity(self.entries.len());
        let config = &self.config;
        // One pass over the entries: the previous tier lives on the entry, so
        // the hysteresis read and write stay on the same map slot.
        for (&(cx, cz), entry) in self.entries.iter_mut() {
            let distance = chebyshev(camera, cx, cz);
            if let Some(full_r) = strict_full_detail_radius {
                if distance <= full_r {
                    self.skipped_full_detail += 1;
                    entry.last_tier = Some(LodTier::FullDetail);
                    continue;
                }
            }
            let raw_tier = Self::tier_for_distance(config, distance);
            let mut tier =
                Self::tier_with_hysteresis_at(config, entry.last_tier, distance, raw_tier);
            if tier != LodTier::Culled && loaded_full.contains(&(cx, cz)) {
                tier = LodTier::FullDetail;
            }
            match tier {
                LodTier::Culled => {
                    entry.last_tier = Some(LodTier::Culled);
                }
                LodTier::FullDetail => {
                    if loaded_full.contains(&(cx, cz)) || strict_full_detail_radius.is_some() {
                        self.skipped_full_detail += 1;
                        entry.last_tier = Some(LodTier::FullDetail);
                    } else {
                        self.fine_drawn += 1;
                        entry.last_tier = Some(LodTier::Fine);
                        out.push(LodDrawColumn {
                            cx,
                            cz,
                            tier: LodTier::Fine,
                        });
                    }
                }
                LodTier::Fine => {
                    self.fine_drawn += 1;
                    entry.last_tier = Some(LodTier::Fine);
                    out.push(LodDrawColumn {
                        cx,
                        cz,
                        tier: LodTier::Fine,
                    });
                }
                LodTier::Coarse => {
                    self.coarse_drawn += 1;
                    entry.last_tier = Some(LodTier::Coarse);
                    out.push(LodDrawColumn {
                        cx,
                        cz,
                        tier: LodTier::Coarse,
                    });
                }
            }
        }
        out
    }

    fn tier_for_distance(config: &LodConfig, distance: i64) -> LodTier {
        if distance <= i64::from(config.full_detail_radius) {
            LodTier::FullDetail
        } else if distance <= i64::from(config.fine_lod_radius) {
            LodTier::Fine
        } else if distance <= i64::from(config.coarse_lod_radius) {
            LodTier::Coarse
        } else {
            LodTier::Culled
        }
    }

    fn tier_with_hysteresis_at(
        config: &LodConfig,
        previous: Option<LodTier>,
        distance: i64,
        raw: LodTier,
    ) -> LodTier {
        let Some(previous) = previous else {
            return raw;
        };
        let hysteresis = i64::from(config.transition_hysteresis_chunks.max(0));
        let full = i64::from(config.full_detail_radius);
        let fine = i64::from(config.fine_lod_radius);
        let coarse = i64::from(config.coarse_lod_radius);
        match (previous, raw) {
            // Crossing outward is delayed until the camera clears the old
            // radius plus the margin; crossing inward is delayed until it
            // clears the radius minus the margin. The two deadbands overlap,
            // so boundary oscillation cannot alternate tiers every frame.
            (LodTier::FullDetail, LodTier::Fine) if distance <= full + hysteresis => {
                LodTier::FullDetail
            }
            (LodTier::Fine, LodTier::FullDetail) if distance > full - hysteresis => LodTier::Fine,
            (LodTier::Fine, LodTier::Coarse) if distance <= fine + hysteresis => LodTier::Fine,
            (LodTier::Coarse, LodTier::Fine) if distance > fine - hysteresis => LodTier::Coarse,
            (LodTier::Coarse, LodTier::Culled) if distance <= coarse + hysteresis => {
                LodTier::Coarse
            }
            (LodTier::Culled, LodTier::Coarse) if distance > coarse - hysteresis => LodTier::Culled,
            _ => raw,
        }
    }

    /// Evict farthest-then-oldest columns until the stored bytes fit
    /// `max_memory_bytes`. The camera position used for "farthest" is the
    /// last one passed to [`LodManager::active_lod_columns`].
    fn evict_over_budget(&mut self) {
        if self.memory_bytes <= self.config.max_memory_bytes {
            return;
        }
        // Rank every column once — the previous loop rescanned the whole map per
        // evicted column — then drop victims in priority order until the budget
        // holds. Farthest first, then the oldest insert tick; the key comparison
        // only makes the order total, and the key of an equal-priority victim
        // was previously whatever the map iteration happened to yield first.
        let mut victims: Vec<((i32, i32), i64, u64)> = self
            .entries
            .iter()
            .map(|(&key, entry)| (key, chebyshev(self.camera, key.0, key.1), entry.last_tick))
            .collect();
        victims.sort_unstable_by(|(a_key, a_distance, a_tick), (b_key, b_distance, b_tick)| {
            b_distance
                .cmp(a_distance)
                .then(a_tick.cmp(b_tick))
                .then(a_key.cmp(b_key))
        });
        for (key, _, _) in victims {
            if self.memory_bytes <= self.config.max_memory_bytes {
                break;
            }
            if let Some(entry) = self.entries.remove(&key) {
                self.memory_bytes -= entry_bytes(&entry);
                self.evictions += 1;
            }
        }
    }
}

/// Encode one column summary as an `megu:lod_v1` frame.
///
/// Layout (all integers little-endian):
/// `"LOD1"` magic, version `1`, resolution byte, cell count u16, `cx`/`cz`
/// i32, then `resolution * resolution` cells of 11 bytes each
/// (`state_id` u32, `tint` u32, `top_y` i16, `light` u8).
pub fn encode_lod_v1(
    cx: i32,
    cz: i32,
    resolution: usize,
    cells: &[LodCell],
) -> Result<Vec<u8>, LodError> {
    if !matches!(resolution, LOD_COARSE | LOD_FINE) {
        return Err(LodError::BadResolution);
    }
    if cells.len() != resolution * resolution {
        return Err(LodError::BadCellCount);
    }
    let mut frame = Vec::with_capacity(LOD_V1_HEADER + cells.len() * LOD_V1_CELL_BYTES);
    frame.extend_from_slice(LOD_V1_MAGIC);
    frame.push(LOD_V1_VERSION);
    frame.push(resolution as u8);
    frame.extend_from_slice(&(cells.len() as u16).to_le_bytes());
    frame.extend_from_slice(&cx.to_le_bytes());
    frame.extend_from_slice(&cz.to_le_bytes());
    for cell in cells {
        frame.extend_from_slice(&cell.state_id.to_le_bytes());
        frame.extend_from_slice(&cell.tint.to_le_bytes());
        frame.extend_from_slice(&cell.top_y.to_le_bytes());
        frame.push(cell.light);
    }
    Ok(frame)
}

/// Decode an `megu:lod_v1` frame. Rejects truncated, oversized,
/// wrong-magic, wrong-version, bad-resolution and count-mismatched input.
pub fn decode_lod_v1(frame: &[u8]) -> Result<LodFrame, LodError> {
    if frame.len() < LOD_V1_HEADER {
        return Err(LodError::Truncated);
    }
    if !frame.starts_with(LOD_V1_MAGIC) {
        return Err(LodError::BadMagic);
    }
    if frame[4] != LOD_V1_VERSION {
        return Err(LodError::BadVersion);
    }
    let resolution = match frame[5] {
        x if x as usize == LOD_COARSE => LOD_COARSE,
        x if x as usize == LOD_FINE => LOD_FINE,
        _ => return Err(LodError::BadResolution),
    };
    let count = u16::from_le_bytes([frame[6], frame[7]]) as usize;
    if count != resolution * resolution {
        return Err(LodError::BadCellCount);
    }
    let expected = LOD_V1_HEADER + count * LOD_V1_CELL_BYTES;
    if frame.len() < expected {
        return Err(LodError::Truncated);
    }
    if frame.len() > expected {
        return Err(LodError::TrailingBytes);
    }
    let cx = i32::from_le_bytes([frame[8], frame[9], frame[10], frame[11]]);
    let cz = i32::from_le_bytes([frame[12], frame[13], frame[14], frame[15]]);
    let mut cells = Vec::with_capacity(count);
    for chunk in frame[LOD_V1_HEADER..].as_chunks::<LOD_V1_CELL_BYTES>().0 {
        let mut cell = LodCell::EMPTY;
        cell.state_id = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        cell.tint = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        cell.top_y = i16::from_le_bytes([chunk[8], chunk[9]]);
        cell.light = chunk[10];
        cells.push(cell);
    }
    Ok(LodFrame {
        cx,
        cz,
        resolution,
        cells,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use megu_client_mesh::{Block, Light, Section};
    use std::collections::HashMap;

    fn column_with_top(state_id: u32, y: usize) -> Section {
        let mut section = Section::filled(Block::AIR, Light::new(0, 15));
        section.set(3, y, 5, Block::opaque_cube(state_id), Light::new(2, 11));
        section
    }

    fn synthetic_cell(state_id: u32, top_y: i16, light: u8) -> LodCell {
        let mut cell = LodCell::EMPTY;
        cell.state_id = state_id;
        cell.top_y = top_y;
        cell.light = light;
        cell
    }

    fn flat_fine_cells(state_id: u32, top_y: i16) -> Vec<LodCell> {
        vec![synthetic_cell(state_id, top_y, 0); LOD_FINE * LOD_FINE]
    }

    #[test]
    fn hysteresis_prevents_fine_coarse_boundary_flicker() {
        let mut lod = LodManager::new(LodConfig {
            full_detail_radius: 0,
            fine_lod_radius: 2,
            coarse_lod_radius: 6,
            max_memory_bytes: usize::MAX,
            transition_hysteresis_chunks: 1,
        });
        let section = column_with_top(7, 9);
        let views = [section.view()];
        assert!(lod.insert_column(4, 0, &views));
        let loaded = HashSet::new();
        let tier_at = |lod: &mut LodManager, camera_x| {
            lod.active_lod_columns((camera_x, 0), &loaded)
                .iter()
                .find(|column| (column.cx, column.cz) == (4, 0))
                .map(|column| column.tier)
        };

        assert_eq!(tier_at(&mut lod, 0), Some(LodTier::Coarse));
        // Distance 3 is inside the coarse-side deadband of the fine radius.
        assert_eq!(tier_at(&mut lod, 1), Some(LodTier::Coarse));
        // Distance 1 crosses fully through the deadband and becomes fine.
        assert_eq!(tier_at(&mut lod, 3), Some(LodTier::Fine));
        // Moving back across the boundary by one chunk stays fine instead
        // of alternating every frame.
        assert_eq!(tier_at(&mut lod, 1), Some(LodTier::Fine));
        // Clearing the outward deadband finally permits coarse again.
        assert_eq!(tier_at(&mut lod, 0), Some(LodTier::Coarse));
    }

    /// A column the hysteresis band still calls `Fine` inside
    /// `full_detail_radius` must stop being drawn the moment its full-detail
    /// mesh exists: an opaque LOD column over real chunks double-draws and
    /// z-fights them, whatever the deadband says.
    #[test]
    fn hysteresis_fine_tier_never_overlaps_a_loaded_full_detail_column() {
        let mut lod = LodManager::new(LodConfig {
            full_detail_radius: 2,
            fine_lod_radius: 6,
            coarse_lod_radius: 12,
            max_memory_bytes: usize::MAX,
            transition_hysteresis_chunks: 1,
        });
        let section = column_with_top(7, 9);
        let views = [section.view()];
        assert!(lod.insert_column(4, 0, &views));

        let none_loaded = HashSet::new();
        let drawn_at = |lod: &mut LodManager, camera_x, loaded: &HashSet<(i32, i32)>| {
            lod.active_lod_columns((camera_x, 0), loaded)
                .iter()
                .find(|column| (column.cx, column.cz) == (4, 0))
                .map(|column| column.tier)
        };

        // Camera at 3: distance 1 with no mesh yet, so the column is promoted
        // from `FullDetail` to `Fine` to avoid a hole.
        assert_eq!(drawn_at(&mut lod, 3, &none_loaded), Some(LodTier::Fine));
        // Camera at 2: distance 2 is inside `full_detail_radius`, but the
        // `Fine -> FullDetail` deadband (`distance > full - hysteresis`, i.e.
        // `2 > 1`) holds the remembered tier at `Fine` — the hysteresis hole.
        assert_eq!(drawn_at(&mut lod, 2, &none_loaded), Some(LodTier::Fine));

        // The mesh arrives at that distance. The column is painted by the
        // real chunk from now on, so the `Fine` column must disappear.
        let loaded: HashSet<(i32, i32)> = [(4, 0)].into_iter().collect();
        assert_eq!(drawn_at(&mut lod, 2, &loaded), None);
        assert_eq!(lod.stats().skipped_full_detail, 1);
        assert_eq!(lod.stats().fine_drawn, 0);

        // Sticky while the mesh lives: the state was repaired to
        // `FullDetail`, so the next frame suppresses it again.
        assert_eq!(drawn_at(&mut lod, 2, &loaded), None);
        assert_eq!(lod.stats().skipped_full_detail, 1);

        // Dropping the mesh hands the column back to the LOD ring rather than
        // stranding it in a suppressed tier.
        assert_eq!(drawn_at(&mut lod, 2, &none_loaded), Some(LodTier::Fine));
        assert_eq!(lod.stats().skipped_full_detail, 0);
    }

    #[test]
    fn velocity_ordering_prefers_forward_cone_with_deterministic_ties() {
        let config = LodConfig {
            full_detail_radius: 0,
            fine_lod_radius: 32,
            coarse_lod_radius: 64,
            max_memory_bytes: usize::MAX,
            transition_hysteresis_chunks: 0,
        };
        let mut lod = LodManager::new(config);
        let section = column_with_top(7, 9);
        let views = [section.view()];
        for coord in [(5, 0), (-1, 0), (0, 5)] {
            assert!(lod.insert_column(coord.0, coord.1, &views));
        }
        let loaded = HashSet::new();
        let still = lod.active_lod_columns((0, 0), &loaded);
        assert_eq!((still[0].cx, still[0].cz), (-1, 0));

        let moving = lod.active_lod_columns_with_velocity((0, 0), (1.0, 0.0), &loaded);
        assert_eq!(
            (moving[0].cx, moving[0].cz),
            (5, 0),
            "forward +X columns precede a nearer trailing column"
        );
        assert_eq!(
            moving,
            lod.active_lod_columns_with_velocity((0, 0), (1.0, 0.0), &loaded)
        );
        let zero = lod.active_lod_columns_with_velocity((0, 0), (0.0, 0.0), &loaded);
        assert_eq!(
            zero.iter().map(|c| (c.cx, c.cz)).collect::<Vec<_>>(),
            still.iter().map(|c| (c.cx, c.cz)).collect::<Vec<_>>()
        );
    }

    #[test]
    fn faithful_downsample_suppresses_small_spike_but_keeps_roof() {
        let mut fine = flat_fine_cells(10, 64);
        // One fence/leaf-like protrusion in the first 4x4 coarse footprint.
        fine[1] = synthetic_cell(99, 68, 0);
        assert_eq!(coarse_cells(&fine)[0].state_id, 99);
        let faithful = coarse_cells_faithful(&fine);
        assert_eq!(faithful[0].state_id, 10);
        assert_eq!(faithful[0].top_y, 64);

        // A broad roof has three mutually supporting high cells and must
        // survive the same prominence filter.
        let mut roof = flat_fine_cells(10, 64);
        for index in [1, 2, 17] {
            roof[index] = synthetic_cell(20, 68, 0);
        }
        assert_eq!(coarse_cells_faithful(&roof)[0].state_id, 20);
        assert_eq!(coarse_cells_faithful(&roof)[0].top_y, 68);
    }

    #[test]
    fn faithful_downsample_preserves_landmarks_water_and_emissive_blocks() {
        // Tall narrow towers are landmarks, not small-shape noise.
        let mut tower = flat_fine_cells(10, 64);
        tower[1] = synthetic_cell(30, 76, 0);
        assert_eq!(coarse_cells_faithful(&tower)[0].state_id, 30);

        // Bright emissive blocks stay visible even when geometrically narrow.
        let mut beacon = flat_fine_cells(10, 64);
        beacon[1] = synthetic_cell(40, 68, 12);
        assert_eq!(coarse_cells_faithful(&beacon)[0].state_id, 40);

        // A contiguous raised water surface has broad support and survives.
        let mut water = flat_fine_cells(10, 60);
        for index in [0, 1, 16, 17] {
            let mut cell = synthetic_cell(50, 64, 0);
            cell.tint = 0x3f76e4;
            water[index] = cell;
        }
        let selected = coarse_cells_faithful(&water)[0];
        assert_eq!(selected.state_id, 50);
        assert_eq!(selected.tint, 0x3f76e4);

        // Median-high rolling terrain remains representative instead of
        // collapsing to the lowest or noisiest cell.
        let mut terrain = flat_fine_cells(10, 64);
        for z in 0..4 {
            for x in 0..4 {
                terrain[z * LOD_FINE + x].top_y = 64 + ((x + z) % 5) as i16;
            }
        }
        let selected = coarse_cells_faithful(&terrain)[0];
        assert!((66..=68).contains(&selected.top_y));
    }

    #[test]
    fn cliff_and_boundary_skirts_are_conservative() {
        let mut cells = vec![LodCell::EMPTY; 4];
        cells[0] = synthetic_cell(1, 10, 0);
        cells[1] = synthetic_cell(2, 20, 0);
        let skirts = compute_cell_skirts(&cells, 2);
        assert_eq!(
            skirts[1].neg_x, 10,
            "high cliff side drops to the lower neighbor"
        );
        assert!(
            skirts[1].pos_x >= 1 && skirts[1].neg_z >= 1,
            "outer LOD/full-detail seams carry at least a one-block overlap"
        );
        assert_eq!(
            skirts[1].pos_z,
            LodSkirtDepth::MAX_DEPTH,
            "an empty neighboring column is a conservative full drop"
        );
        assert_eq!(skirts[0].pos_x, 0, "low cells never skirt upward");
    }

    #[test]
    fn tier_boundaries_and_full_detail_handoff() {
        let config = LodConfig {
            full_detail_radius: 2,
            fine_lod_radius: 4,
            coarse_lod_radius: 8,
            max_memory_bytes: usize::MAX,
            transition_hysteresis_chunks: 0,
        };
        let mut lod = LodManager::new(config);
        let section = column_with_top(7, 9);
        let views = [section.view()];
        for (cx, cz) in [(0, 0), (1, 0), (3, 0), (6, 0), (20, 0)] {
            assert!(lod.insert_column(cx, cz, &views));
        }

        let mut loaded = HashSet::new();
        loaded.insert((0, 0));
        loaded.insert((1, 0));
        let draw = lod.active_lod_columns((0, 0), &loaded);
        let by_coord: HashMap<_, _> = draw.iter().map(|c| ((c.cx, c.cz), c.tier)).collect();

        // Full-detail columns are never emitted as LOD: zero overlap.
        assert!(!by_coord.contains_key(&(0, 0)));
        assert!(!by_coord.contains_key(&(1, 0)));
        assert_eq!(by_coord.get(&(3, 0)), Some(&LodTier::Fine));
        assert_eq!(by_coord.get(&(6, 0)), Some(&LodTier::Coarse));
        assert!(!by_coord.contains_key(&(20, 0))); // Culled

        let stats = lod.stats();
        assert_eq!(stats.stored_columns, 5);
        assert_eq!(stats.fine_drawn, 1);
        assert_eq!(stats.coarse_drawn, 1);
        assert_eq!(stats.skipped_full_detail, 2);

        // Unloading the full-detail mesh makes its column reappear as LOD.
        loaded.clear();
        let draw = lod.active_lod_columns((0, 0), &loaded);
        let by_coord: HashMap<_, _> = draw.iter().map(|c| ((c.cx, c.cz), c.tier)).collect();
        assert_eq!(by_coord.get(&(0, 0)), Some(&LodTier::Fine));
        assert_eq!(lod.stats().skipped_full_detail, 0);
        assert_eq!(lod.stats().fine_drawn, 3);
    }

    #[test]
    fn coarse_cells_match_summarize_column() {
        let mut section = Section::filled(Block::AIR, Light::new(0, 15));
        section.set(1, 2, 1, Block::opaque_cube(1), Light::new(0, 0));
        let tall = Block::opaque_cube(42);
        section.set(3, 9, 2, tall, Light::new(0, 0));
        section.set(0, 5, 0, Block::opaque_cube(3), Light::new(0, 0));
        let views = [section.view()];

        let config = LodConfig {
            full_detail_radius: 0,
            fine_lod_radius: 100,
            coarse_lod_radius: 200,
            max_memory_bytes: usize::MAX,
            transition_hysteresis_chunks: 0,
        };
        let mut lod = LodManager::new(config);
        assert!(lod.insert_column(4, -2, &views));

        let mut expected = [LodCell::EMPTY; LOD_COARSE * LOD_COARSE];
        summarize_column(&views, LOD_COARSE, &mut expected);
        let got = lod.coarse_cells(4, -2).unwrap();
        assert_eq!(got, expected);
        assert_eq!(got[0].state_id, tall.state_id);
        assert_eq!(got[0].top_y, 9);

        // Fine cells agree with a direct fine summary too.
        let mut fine_expected = vec![LodCell::EMPTY; LOD_FINE * LOD_FINE];
        summarize_column(&views, LOD_FINE, &mut fine_expected);
        assert_eq!(
            lod.fine_cells(4, -2).unwrap().as_slice(),
            fine_expected.as_slice()
        );
    }

    #[test]
    fn memory_cap_evicts_farthest_then_oldest() {
        // Measure one entry's footprint, then cap at exactly two entries.
        let section = column_with_top(1, 4);
        let views = [section.view()];
        let mut lod = LodManager::new(LodConfig {
            full_detail_radius: 0,
            fine_lod_radius: 1_000,
            coarse_lod_radius: 2_000,
            max_memory_bytes: usize::MAX,
            transition_hysteresis_chunks: 0,
        });
        lod.insert_column(0, 0, &views);
        let one_entry = lod.stats().memory_bytes;
        let cap = one_entry * 2;

        let mut lod = LodManager::new(LodConfig {
            full_detail_radius: 0,
            fine_lod_radius: 1_000,
            coarse_lod_radius: 2_000,
            max_memory_bytes: cap,
            transition_hysteresis_chunks: 0,
        });
        // Camera defaults to (0,0): (50,0) is farthest, (10,0) mid, (1,0) near.
        assert!(lod.insert_column(1, 0, &views));
        assert!(lod.insert_column(50, 0, &views));
        assert!(lod.insert_column(10, 0, &views));
        let stats = lod.stats();
        assert!(stats.memory_bytes <= cap);
        assert_eq!(stats.stored_columns, 2);
        assert_eq!(stats.evictions, 1);
        assert!(lod.contains(1, 0));
        assert!(lod.contains(10, 0));
        assert!(!lod.contains(50, 0));

        // A column that alone exceeds the cap is not stored.
        let mut tiny = LodManager::new(LodConfig {
            full_detail_radius: 0,
            fine_lod_radius: 1_000,
            coarse_lod_radius: 2_000,
            max_memory_bytes: one_entry - 1,
            transition_hysteresis_chunks: 0,
        });
        assert!(!tiny.insert_column(0, 0, &views));
        assert_eq!(tiny.stats().stored_columns, 0);
        assert!(tiny.stats().memory_bytes < one_entry);
    }

    #[test]
    fn compressed_lod_tiles_round_trip_and_report_resident_ratio() {
        let mut section = Section::filled(Block::AIR, Light::new(0, 15));
        for z in 0..16 {
            for x in 0..16 {
                let height = 2 + (x * 5 + z * 7) % 12;
                let state = 1 + ((x + z * 3) % 4) as u32;
                section.set(
                    x,
                    height,
                    z,
                    Block::opaque_cube(state),
                    Light::new((x % 16) as u8, (z % 16) as u8),
                );
            }
        }
        let views = [section.view()];
        let mut lod = LodManager::new(LodConfig {
            max_memory_bytes: 64 * 1024,
            ..LodConfig::default()
        });
        for x in 0..24 {
            assert!(lod.insert_column(x, 40, &views));
        }
        let cells = lod.fine_cells(7, 40).unwrap();
        assert!(cells.iter().any(|cell| cell.state_id != 0));
        let stats = lod.stats();
        println!(
            "LOD fixture: {} raw -> {} compressed bytes ({:.3}x)",
            stats.uncompressed_bytes,
            stats.compressed_bytes,
            stats.compression_ratio_milli as f64 / 1000.0
        );
        assert!(stats.memory_bytes <= lod.config().max_memory_bytes);
        assert!(stats.compressed_bytes < stats.uncompressed_bytes);
        assert!(stats.compression_ratio_milli > 1_000);
    }

    #[test]
    fn lod_v1_round_trip_and_malformed_rejection() {
        let mut section = Section::filled(Block::AIR, Light::new(0, 15));
        section.set(3, 9, 5, Block::opaque_cube(77), Light::new(2, 11));
        let views = [section.view()];
        let mut lod = LodManager::new(LodConfig::default());
        lod.insert_column(-3, 8, &views);
        let fine = lod.fine_cells(-3, 8).unwrap().to_vec();
        let coarse = lod.coarse_cells(-3, 8).unwrap().to_vec();

        for (resolution, cells) in [(LOD_FINE, &fine), (LOD_COARSE, &coarse)] {
            let frame = encode_lod_v1(-3, 8, resolution, cells).unwrap();
            assert_eq!(frame.len(), 16 + resolution * resolution * 11);
            let decoded = decode_lod_v1(&frame).unwrap();
            assert_eq!(decoded.cx, -3);
            assert_eq!(decoded.cz, 8);
            assert_eq!(decoded.resolution, resolution);
            assert_eq!(decoded.cells, *cells);
            // Re-encoding a decoded frame reproduces the exact bytes.
            assert_eq!(
                encode_lod_v1(decoded.cx, decoded.cz, decoded.resolution, &decoded.cells).unwrap(),
                frame
            );
        }

        // Encode-side validation.
        assert_eq!(
            encode_lod_v1(0, 0, 8, &fine[..64]),
            Err(LodError::BadResolution)
        );
        assert_eq!(
            encode_lod_v1(0, 0, LOD_COARSE, &fine[..15]),
            Err(LodError::BadCellCount)
        );

        let good = encode_lod_v1(1, 2, LOD_COARSE, &coarse).unwrap();
        // Truncated at every prefix length.
        for len in 0..good.len() {
            assert!(matches!(
                decode_lod_v1(&good[..len]),
                Err(LodError::Truncated)
                    | Err(LodError::BadMagic)
                    | Err(LodError::BadVersion)
                    | Err(LodError::BadResolution)
                    | Err(LodError::BadCellCount)
            ));
        }
        // Corrupted fields.
        let mut bad = good.clone();
        bad[0] = b'X';
        assert_eq!(decode_lod_v1(&bad), Err(LodError::BadMagic));
        let mut bad = good.clone();
        bad[4] = 2;
        assert_eq!(decode_lod_v1(&bad), Err(LodError::BadVersion));
        let mut bad = good.clone();
        bad[5] = 8;
        assert_eq!(decode_lod_v1(&bad), Err(LodError::BadResolution));
        let mut bad = good.clone();
        bad[6] = 15; // count 15 != 16
        assert_eq!(decode_lod_v1(&bad), Err(LodError::BadCellCount));
        // Oversized frame.
        let mut bad = good.clone();
        bad.push(0);
        assert_eq!(decode_lod_v1(&bad), Err(LodError::TrailingBytes));
    }

    /// The live-path bridge: a loaded `WorldState` column exports mesh
    /// `Section`s, whose views feed `LodManager` exactly like the sim's
    /// chunk-arrival handler.
    #[test]
    fn world_column_sections_feed_lod_manager() {
        use crate::protocol::{DecodedChunk, DecodedLightData, DecodedSection, DimensionMeta};
        use crate::world::{BlockTable, WorldState};
        use megu_client_mesh::SECTION_CELLS;

        let dimension = DimensionMeta {
            name: "minecraft:overworld".to_string(),
            min_y: 0,
            height: 64,
            has_skylight: true,
        };
        let mut world = WorldState::new(dimension, BlockTable::builtin());
        assert!(world.column_sections(0, 0).is_none());

        let mut states = [0u32; SECTION_CELLS];
        states[5 * 16 * 16 + 3 * 16 + 9] = 7;
        let decoded = DecodedChunk {
            cx: 0,
            cz: 0,
            block_entities: Vec::new(),
            sections: vec![
                DecodedSection {
                    non_air: 1,
                    states: Box::new(states),
                    biomes: [0; 64],
                },
                DecodedSection {
                    non_air: 0,
                    states: Box::new([0; SECTION_CELLS]),
                    biomes: [0; 64],
                },
                DecodedSection {
                    non_air: 0,
                    states: Box::new([0; SECTION_CELLS]),
                    biomes: [0; 64],
                },
                DecodedSection {
                    non_air: 0,
                    states: Box::new([0; SECTION_CELLS]),
                    biomes: [0; 64],
                },
            ],
            light: DecodedLightData {
                sky_mask: Vec::new(),
                block_mask: Vec::new(),
                empty_sky_mask: Vec::new(),
                empty_block_mask: Vec::new(),
                sky_arrays: Vec::new(),
                block_arrays: Vec::new(),
            },
        };
        world.apply_chunk(decoded).unwrap();

        let sections = world.column_sections(0, 0).unwrap();
        assert_eq!(sections.len(), 4);
        let views: Vec<_> = sections.iter().map(|s| s.view()).collect();
        let mut lod = LodManager::new(LodConfig::default());
        assert!(lod.insert_column(0, 0, &views));
        assert!(lod.contains(0, 0));
        // The lone block at (9, 5, 3) surfaces in the fine summary.
        let fine = lod.fine_cells(0, 0).unwrap();
        assert!(fine.iter().any(|c| c.state_id == 7));

        // Unload removes it from the LOD store too, as in the sim path.
        world.unload_chunk(0, 0);
        assert!(world.column_sections(0, 0).is_none());
        assert!(lod.remove_column(0, 0));
    }

    #[test]
    fn active_horizon_lod_columns_never_draws_inside_full_detail_radius() {
        let cfg = LodConfig {
            full_detail_radius: 4,
            fine_lod_radius: 8,
            coarse_lod_radius: 16,
            max_memory_bytes: 4 * 1024 * 1024,
            transition_hysteresis_chunks: 1,
        };
        let mut lod = LodManager::new(cfg);
        let flat = vec![LodCell::new(1, 0, 64, 0xf0); LOD_FINE * LOD_FINE];
        for cx in 0..=10 {
            assert!(lod.insert_frame(&LodFrame {
                cx,
                cz: 0,
                resolution: LOD_FINE,
                cells: flat.clone(),
            }));
        }
        // Even with loaded_full completely empty (simulating chunks still
        // generating/streaming), horizon LOD must NEVER draw inside radius 4.
        let empty = HashSet::new();
        let cols = lod.active_horizon_lod_columns((0, 0), 4, &empty);
        assert!(
            cols.iter().all(|c| c.cx > 4),
            "LOD must stay strictly outside effective_full_radius: {cols:?}"
        );
        assert!(
            cols.iter().any(|c| c.cx == 5 && c.tier == LodTier::Fine),
            "horizon LOD must pick up seamlessly at effective_full_radius + 1"
        );
        // Neighbor border strip lookup returns adjacent column height in O(1).
        let strips = lod.neighbor_border_strips(6, 0, LOD_FINE);
        let nh = strips.as_neighbor_heights();
        assert_eq!(nh.neg_x.unwrap()[0], 64);
        assert_eq!(nh.pos_x.unwrap()[0], 64);
    }
}
