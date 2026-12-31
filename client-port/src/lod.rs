// SPDX-License-Identifier: LGPL-3.0-or-later

//! Coarse LOD summaries for chunk columns past the active
//! mesh distance: per-column top height, block and tint at a 4x4 or 16x16 grid,
//! plus the far-terrain geometry those summaries rasterize into.
//!
//! Two halves, one wire:
//!
//! - [`summarize_column`] produces the `edge * edge` [`LodCell`] grid from the
//!   real section views (data-driven palette state ids, tints and packed light).
//! - [`build_lod_column_mesh`] turns that grid into world-space
//!   [`LodVertex`] triangles — a top quad per cell plus the vertical skirts its
//!   neighbours require — so a distant column is a solid silhouette instead of
//!   disconnected plates with gaps behind them.

use crate::section::{
    Block, BlockShape, SectionView, CUTOUT, EDGE, FACE_CELLS, FLUID_TINTED, NO_FLUID, OPAQUE,
    TINTED, WATER,
};

/// Cells per side for the two supported summaries: one cell per 4x4 block
/// footprint, or one cell per block column.
pub const LOD_COARSE: usize = 4;
pub const LOD_FINE: usize = EDGE;

/// One coarse cell: the highest non-air block found in its column footprint.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LodCell {
    /// Global palette state id at `top_y` (0 when the footprint is empty).
    pub state_id: u32,
    /// `Block::tint` for `TINTED` tops, `Block::fluid_tint` for `FLUID_TINTED`
    /// tops, else 0.
    pub tint: u32,
    /// Height of the top non-air block in column-local units
    /// (`section_index * 16 + y`); -1 when the footprint holds nothing.
    pub top_y: i16,
    /// Packed light at `top_y` (block nibble | sky nibble << 4).
    pub light: u8,
    reserved: [u8; 5],
}

impl LodCell {
    pub const EMPTY: Self = Self {
        state_id: 0,
        tint: 0,
        top_y: -1,
        light: 0,
        reserved: [0; 5],
    };

    pub const fn new(state_id: u32, tint: u32, top_y: i16, light: u8) -> Self {
        Self {
            state_id,
            tint,
            top_y,
            light,
            reserved: [0; 5],
        }
    }

    pub fn is_empty(self) -> bool {
        self.top_y < 0
    }
}

#[inline(always)]
fn lod_tint(block: Block) -> u32 {
    if block.flags & TINTED != 0 {
        block.tint
    } else if block.flags & FLUID_TINTED != 0 {
        block.fluid_tint
    } else {
        0
    }
}

/// Thin non-fluid cutout flora (tall grass, flowers, saplings, torches) must
/// not turn a distant terrain cell into a floating 1x1 or 4x4 cube.
#[inline(always)]
fn lod_is_thin_flora(block: Block) -> bool {
    block.fluid() == NO_FLUID && matches!(block.shape(), BlockShape::CrossPlant | BlockShape::Torch)
}

/// Cutout full-cube foliage (leaves): forms a canopy layer that sits above the
/// forest floor instead of extruding solid green monolith pillars to the ground.
#[inline(always)]
fn lod_is_canopy_cube(block: Block) -> bool {
    block.flags & CUTOUT != 0
        && block.flags & OPAQUE == 0
        && block.fluid() == NO_FLUID
        && block.shape() == BlockShape::Cube
}

#[inline(always)]
fn lod_sample_light_above(views: &[SectionView<'_>], si: usize, x: usize, y: usize, z: usize) -> u8 {
    let light = if y + 1 < EDGE {
        views[si].sample_local(x, y + 1, z).light.0
    } else if let Some(above) = views.get(si + 1) {
        above.sample_local(x, 0, z).light.0
    } else {
        0xf0
    };
    if light == 0 {
        views[si].sample_local(x, y, z).light.0
    } else {
        light
    }
}

/// Compact LOD summary over a whole chunk column (`views` bottom to top).
/// `edge` is the cells-per-side granularity: `LOD_COARSE` (4) or `LOD_FINE`
/// (16). Writes `edge * edge` cells into `out` in x-fastest, z-major order
/// matching `section_index`'s X/Z layout. Performs no heap allocation and
/// stops scanning sections once every column has found its top.
#[inline]
fn section_has_renderable(blocks: &[Block; crate::section::SECTION_CELLS]) -> bool {
    const MASK: u8 = OPAQUE | CUTOUT | crate::section::TRANSLUCENT;
    for chunk in blocks.as_chunks::<8>().0 {
        let any = ((chunk[0].flags & MASK) | chunk[0].fluid_kind)
            | ((chunk[1].flags & MASK) | chunk[1].fluid_kind)
            | ((chunk[2].flags & MASK) | chunk[2].fluid_kind)
            | ((chunk[3].flags & MASK) | chunk[3].fluid_kind)
            | ((chunk[4].flags & MASK) | chunk[4].fluid_kind)
            | ((chunk[5].flags & MASK) | chunk[5].fluid_kind)
            | ((chunk[6].flags & MASK) | chunk[6].fluid_kind)
            | ((chunk[7].flags & MASK) | chunk[7].fluid_kind);
        if any != 0 {
            return true;
        }
    }
    false
}

pub fn summarize_column(views: &[SectionView<'_>], edge: usize, out: &mut [LodCell]) {
    assert!(matches!(edge, LOD_COARSE | LOD_FINE));
    assert!(out.len() >= edge * edge);
    if edge == LOD_COARSE {
        out[..LOD_COARSE * LOD_COARSE].fill(LodCell::EMPTY);
        let mut open_coarse = u16::MAX;
        let foot = EDGE / LOD_COARSE;
        'coarse: for (si, view) in views.iter().enumerate().rev() {
            if !section_has_renderable(view.blocks) {
                continue;
            }
            for y in (0..EDGE).rev() {
                let slice = &view.blocks[y * FACE_CELLS..y * FACE_CELLS + FACE_CELLS];
                let top_y = (si * EDGE + y).min(i16::MAX as usize) as i16;
                let mut mask = open_coarse;
                while mask != 0 {
                    let bit = mask.trailing_zeros() as usize;
                    mask &= mask - 1;
                    let cz = bit >> 2;
                    let cx = bit & 3;
                    let z0 = cz * foot;
                    let x0 = cx * foot;
                    'cell: for bz in 0..foot {
                        let row = &slice[(z0 + bz) * EDGE + x0..(z0 + bz) * EDGE + x0 + foot];
                        for (bx, &block) in row.iter().enumerate() {
                            if block.renderable() && !lod_is_thin_flora(block) {
                                let light = lod_sample_light_above(views, si, x0 + bx, y, z0 + bz);
                                out[bit] = LodCell {
                                    state_id: block.state_id,
                                    tint: lod_tint(block),
                                    top_y,
                                    light,
                                    reserved: [0; 5],
                                };
                                open_coarse &= !(1u16 << bit);
                                if open_coarse == 0 {
                                    break 'coarse;
                                }
                                break 'cell;
                            }
                        }
                    }
                }
            }
        }
        return;
    }
    let mut tops = [LodCell::EMPTY; FACE_CELLS];
    let mut found = [0u64; FACE_CELLS / 64];
    let mut remaining = FACE_CELLS;
    'sections: for (si, view) in views.iter().enumerate().rev() {
        if !section_has_renderable(view.blocks) {
            continue;
        }
        for y in (0..EDGE).rev() {
            let slice_base = y * FACE_CELLS;
            let top_y = (si * EDGE + y).min(i16::MAX as usize) as i16;
            for (w_idx, word) in found.iter_mut().enumerate() {
                if *word == u64::MAX {
                    continue;
                }
                let mut open = !*word;
                let col_base = w_idx * 64;
                while open != 0 {
                    let bit = open.trailing_zeros() as usize;
                    open &= open - 1;
                    let col = col_base + bit;
                    let index = slice_base + col;
                    let block = view.blocks[index];
                    if block.renderable() && !lod_is_thin_flora(block) {
                        let x = col & (EDGE - 1);
                        let z = col >> 4;
                        let light = lod_sample_light_above(views, si, x, y, z);
                        tops[col] = LodCell {
                            state_id: block.state_id,
                            tint: lod_tint(block),
                            top_y,
                            light,
                            reserved: [0; 5],
                        };
                        *word |= 1u64 << bit;
                        remaining -= 1;
                        if remaining == 0 {
                            break 'sections;
                        }
                    }
                }
            }
        }
    }
    out[..FACE_CELLS].copy_from_slice(&tops);
}

/// Owning buffer for `summarize_column`; `update` reuses its allocation, so
/// regenerating the summary of a chunk column is heap-churn free.
pub struct LodSummary {
    cells: Vec<LodCell>,
    edge: usize,
    height: usize,
}

impl LodSummary {
    pub fn new(edge: usize) -> Self {
        assert!(matches!(edge, LOD_COARSE | LOD_FINE));
        Self {
            cells: vec![LodCell::EMPTY; edge * edge],
            edge,
            height: 0,
        }
    }

    pub fn edge(&self) -> usize {
        self.edge
    }

    /// Column height in blocks covered by the last `update`.
    pub fn height(&self) -> usize {
        self.height
    }

    pub fn cells(&self) -> &[LodCell] {
        &self.cells
    }

    /// Regenerate the summary in place. No allocation while `edge` is
    /// unchanged and `top_y` saturates at `i16::MAX` for very tall columns.
    pub fn update(&mut self, views: &[SectionView<'_>]) -> &[LodCell] {
        self.height = views.len() * EDGE;
        summarize_column(views, self.edge, &mut self.cells);
        &self.cells
    }
}

// ---------------------------------------------------------------------------
// Far-terrain geometry
// ---------------------------------------------------------------------------

/// World-space LOD triangle vertex: position in blocks plus the final shaded
/// RGBA the distant pass rasterizes.
///
/// 28 bytes (`[f32; 3]` then `[f32; 4]`, 4-byte aligned, no interior padding),
/// so the GPU pass can stream `position` at offset 0 (`Float32x3`) and `color`
/// at offset 12 (`Float32x4`) straight out of the slice. `client-port` has no
/// `bytemuck` dependency by contract, so the GPU crate mirrors this layout and
/// converts on upload instead of casting.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LodVertex {
    /// World-space position in blocks.
    pub position: [f32; 3],
    /// Final shaded RGBA: `color_of(..)` scaled by the vanilla face diffuse
    /// and the packed-light ramp, `a` copied through unchanged.
    pub color: [f32; 4],
}

/// Vanilla `Direction.getShade` diffuse for the terrain face a cell's top quad
/// exposes — the `UP` row of the `{0.5, 1.0, 0.8, 0.8, 0.6, 0.6}` table in
/// `Direction` (`Down, Up, North, South, West, East`). `client-port` cannot
/// depend on the GPU crate that mirrors the whole table
/// (`megu_client_gpu::subworld_render::VANILLA_FACE_SHADE`), so the three rows
/// this builder uses are named here with their provenance.
pub const LOD_TOP_SHADE: f32 = 1.0;
/// The `NORTH`/`SOUTH` rows of the same table — the `±Z` skirts.
pub const LOD_SIDE_SHADE_NS: f32 = 0.8;
/// The `WEST`/`EAST` rows of the same table — the `±X` skirts.
pub const LOD_SIDE_SHADE_EW: f32 = 0.6;

/// Darkest brightness a packed-light level maps to. `LOD` shading is a
/// distance proxy, not a light map: a cave-mouth column must still read as
/// terrain against the horizon, so the ramp stops at `0.15` instead of `0.0`.
pub const LOD_MIN_LIGHT: f32 = 0.15;

/// How far a column-border skirt reaches down when there is no neighbour cell
/// to stop it. Twenty-four blocks closes steep mountain edges at column
/// borders so distant terrain never floats as a thin curtain above the sky.
pub const LOD_SKIRT_DROP_BLOCKS: i32 = 24;

/// Packed `(block nibble | sky nibble << 4)` to a `LOD_MIN_LIGHT..=1.0`
/// brightness: the brighter of the two nibbles, normalized by `15`, mapped
/// linearly onto the visible ramp.
#[inline(always)]
fn lod_light_scale(light: u8) -> f32 {
    let block = f32::from(light & 0xf) / 15.0;
    let sky = f32::from(light >> 4) / 15.0;
    LOD_MIN_LIGHT + (1.0 - LOD_MIN_LIGHT) * block.max(sky)
}

/// Scale a shaded color's RGB, leaving alpha alone.
#[inline(always)]
fn lod_shade(color: [f32; 4], scale: f32) -> [f32; 4] {
    [
        color[0] * scale,
        color[1] * scale,
        color[2] * scale,
        color[3],
    ]
}

/// Append one quad: four vertices in CCW order plus the `0,1,2 / 0,2,3`
/// triangle split every quad lane in this crate uses.
#[inline(always)]
fn push_lod_quad(
    out_vertices: &mut Vec<LodVertex>,
    out_indices: &mut Vec<u32>,
    corners: [[f32; 3]; 4],
    color: [f32; 4],
) {
    debug_assert!(out_vertices.len() + 4 <= u32::MAX as usize);
    let base = out_vertices.len() as u32;
    for position in corners {
        out_vertices.push(LodVertex { position, color });
    }
    out_indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

/// Build one chunk column's far-terrain triangles from its [`summarize_column`]
/// grid.
///
/// `cx`/`cz` are the column's chunk coordinates and `min_y` the world Y of its
/// bottom (`section_index * 16 + y` is relative to that), so the emitted
/// positions are absolute world blocks — the GPU pass subtracts the camera and
/// never rescales.
///
/// `edge` is [`LOD_COARSE`] (`4`, one cell per `4x4` blocks) or [`LOD_FINE`]
/// (`16`, one cell per block); `cells` is the matching `edge * edge` grid in
/// x-fastest, z-major order. Each non-empty cell emits:
///
/// - a top quad at `y = min_y + cell.top_y + 1`, shaded
///   `color_of(state_id, tint) * LOD_TOP_SHADE * lod_light_scale(cell.light)`;
/// - one vertical skirt per cardinal side whose neighbour (inside the column,
///   or the column border dropping [`LOD_SKIRT_DROP_BLOCKS`] when there is no
///   cell there) exposes a lower surface, shaded by the vanilla `N`/`S`
///   (`0.8`) and `E`/`W` (`0.6`) rows of the same face-diffuse table.
///
/// Empty cells (`LodCell::is_empty`) and cells whose `color_of` alpha is `0.0`
/// emit nothing, so an unloaded column costs zero triangles. The builder is
/// append-only: it never clears `out_vertices`/`out_indices`, which lets a
/// caller stage a whole LOD ring into one tall draw.
pub fn build_lod_column_mesh(
    chunk: [i32; 2],
    min_y: i32,
    edge: usize,
    cells: &[LodCell],
    color_of: impl Fn(u32, u32) -> [f32; 4],
    out_vertices: &mut Vec<LodVertex>,
    out_indices: &mut Vec<u32>,
) {
    let [cx, cz] = chunk;
    assert!(matches!(edge, LOD_COARSE | LOD_FINE));
    assert!(cells.len() >= edge * edge);
    let foot = (EDGE / edge) as i32;
    // Roughly one top quad plus one skirt per cell: sized to skip the first
    // reallocation of a freshly built ring, not to be exact.
    out_vertices.reserve(edge * edge * 8);
    out_indices.reserve(edge * edge * 12);
    let neighbor = |gx: i32, gz: i32| -> Option<LodCell> {
        let inside = |v: i32| (0..edge as i32).contains(&v);
        (inside(gx) && inside(gz)).then(|| cells[gz as usize * edge + gx as usize])
    };
    let column_x = cx.saturating_mul(EDGE as i32);
    let column_z = cz.saturating_mul(EDGE as i32);
    for gz in 0..edge {
        for gx in 0..edge {
            let cell = cells[gz * edge + gx];
            if cell.is_empty() {
                continue;
            }
            let color = color_of(cell.state_id, cell.tint);
            // Skip non-positive or `NaN` alpha so unloaded/transparent cells
            // never reach the pipeline as invisible-but-drawn quads.
            if !color[3].is_finite() || color[3] <= 0.0 {
                continue;
            }
            let light = lod_light_scale(cell.light);
            let x0 = column_x + gx as i32 * foot;
            let x1 = x0 + foot;
            let z0 = column_z + gz as i32 * foot;
            let z1 = z0 + foot;
            let top_y = min_y
                .saturating_add(i32::from(cell.top_y))
                .saturating_add(1);
            let (fx0, fx1, fz0, fz1, fy) =
                (x0 as f32, x1 as f32, z0 as f32, z1 as f32, top_y as f32);
            push_lod_quad(
                out_vertices,
                out_indices,
                [
                    [fx0, fy, fz0],
                    [fx0, fy, fz1],
                    [fx1, fy, fz1],
                    [fx1, fy, fz0],
                ],
                lod_shade(color, LOD_TOP_SHADE * light),
            );
            // `(dx, dz, face diffuse)` in `-X, +X, -Z, +Z` order.
            for (dx, dz, shade) in [
                (-1i32, 0i32, LOD_SIDE_SHADE_EW),
                (1, 0, LOD_SIDE_SHADE_EW),
                (0, -1, LOD_SIDE_SHADE_NS),
                (0, 1, LOD_SIDE_SHADE_NS),
            ] {
                let bottom_y = match neighbor(gx as i32 + dx, gz as i32 + dz) {
                    // A neighbour at or above this surface hides the side
                    // completely — emitting it would only z-fight.
                    Some(n) if n.top_y >= cell.top_y => continue,
                    Some(n) if !n.is_empty() => {
                        min_y.saturating_add(i32::from(n.top_y)).saturating_add(1)
                    }
                    // no neighbour cell (column border, or a hole in the
                    // summary): drop the wall so the plateau reads as solid.
                    _ => top_y.saturating_sub(LOD_SKIRT_DROP_BLOCKS).max(min_y),
                };
                if bottom_y >= top_y {
                    continue;
                }
                let by = bottom_y as f32;
                let color = lod_shade(color, shade * light);
                let corners = match (dx, dz) {
                    (-1, _) => [
                        [fx0, by, fz0],
                        [fx0, by, fz1],
                        [fx0, fy, fz1],
                        [fx0, fy, fz0],
                    ],
                    (1, _) => [
                        [fx1, by, fz0],
                        [fx1, fy, fz0],
                        [fx1, fy, fz1],
                        [fx1, by, fz1],
                    ],
                    (_, -1) => [
                        [fx0, by, fz0],
                        [fx0, fy, fz0],
                        [fx1, fy, fz0],
                        [fx1, by, fz0],
                    ],
                    _ => [
                        [fx0, by, fz1],
                        [fx1, by, fz1],
                        [fx1, fy, fz1],
                        [fx0, fy, fz1],
                    ],
                };
                push_lod_quad(out_vertices, out_indices, corners, color);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Multi-layer distant horizon LOD (Voxy / Distant Horizons-grade readability)
// ---------------------------------------------------------------------------

/// Top and side sRGB colors for one block state, derived directly from the
/// loaded texture atlas (e.g. `grass_block` has green `top` + earthy `side`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LodFaceColors {
    pub top: [f32; 4],
    pub side: [f32; 4],
}

impl LodFaceColors {
    pub const TRANSPARENT: Self = Self {
        top: [0.0; 4],
        side: [0.0; 4],
    };

    pub const fn uniform(color: [f32; 4]) -> Self {
        Self {
            top: color,
            side: color,
        }
    }
}

/// Rich multi-layer LOD cell: separates solid/water ground (with subsurface
/// cliff material and water depth) from overhead foliage canopies so distant
/// forests read as leafy crowns above shaded forest floor instead of vertical
/// green monoliths, and lakes/rivers show realistic shoreline-to-deep shading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LodRichCell {
    /// Ground or water surface cell.
    pub surface: LodCell,
    /// Block state 1..3 blocks beneath `surface` (cliff face or riverbed).
    pub sub_state_id: u32,
    pub sub_tint: u32,
    /// Water depth in blocks (`0` = dry terrain, `1..=32` = shallow..deep water).
    pub water_depth: u8,
    /// Overhead foliage canopy top/bottom (`canopy_top_y < 0` when absent).
    pub canopy_state_id: u32,
    pub canopy_tint: u32,
    pub canopy_top_y: i16,
    pub canopy_bottom_y: i16,
    pub canopy_light: u8,
}

impl Default for LodRichCell {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl LodRichCell {
    pub const EMPTY: Self = Self {
        surface: LodCell::EMPTY,
        sub_state_id: 0,
        sub_tint: 0,
        water_depth: 0,
        canopy_state_id: 0,
        canopy_tint: 0,
        canopy_top_y: -1,
        canopy_bottom_y: -1,
        canopy_light: 0,
    };

    #[inline(always)]
    pub fn from_basic(cell: LodCell) -> Self {
        Self {
            surface: cell,
            ..Self::EMPTY
        }
    }

    #[inline(always)]
    pub fn has_canopy(self) -> bool {
        self.canopy_top_y >= 0 && self.canopy_state_id != 0
    }

    #[inline(always)]
    pub fn is_water(self) -> bool {
        self.water_depth > 0
    }
}

/// Cardinal neighbor chunk border surface heights (`top_y` in column-local
/// units, `< 0` for empty) for seamless cross-chunk stitching.
///
/// - `neg_x`: neighbor `(cx - 1, cz)`'s `x = edge - 1` strip, indexed by `gz`.
/// - `pos_x`: neighbor `(cx + 1, cz)`'s `x = 0` strip, indexed by `gz`.
/// - `neg_z`: neighbor `(cx, cz - 1)`'s `z = edge - 1` strip, indexed by `gx`.
/// - `pos_z`: neighbor `(cx, cz + 1)`'s `z = 0` strip, indexed by `gx`.
#[derive(Clone, Copy, Debug, Default)]
pub struct LodNeighborHeights<'a> {
    pub neg_x: Option<&'a [i16]>,
    pub pos_x: Option<&'a [i16]>,
    pub neg_z: Option<&'a [i16]>,
    pub pos_z: Option<&'a [i16]>,
}

const MAX_WATER_DEPTH_SCAN: usize = 32;
const MAX_CANOPY_THICKNESS: i16 = 6;
const LOD_OUTER_BORDER_SKIRT: i32 = 8;

/// Summarize one chunk column into `edge * edge` [`LodRichCell`]s (16x16 fine
/// or 4x4 coarse). Separates leaf canopies from underlying ground, measures
/// water depth + riverbed, and records subsurface cliff material.
pub fn summarize_column_rich(views: &[SectionView<'_>], edge: usize, out: &mut [LodRichCell]) {
    assert!(matches!(edge, LOD_COARSE | LOD_FINE));
    assert!(out.len() >= edge * edge);
    let mut fine = [LodRichCell::EMPTY; FACE_CELLS];
    let total_y = views.len() * EDGE;
    if total_y == 0 {
        for dst in &mut out[..edge * edge] {
            *dst = LodRichCell::EMPTY;
        }
        return;
    }

    for z in 0..EDGE {
        for x in 0..EDGE {
            let col = z * EDGE + x;
            let mut cell = LodRichCell::EMPTY;
            let mut in_canopy = false;
            let mut in_water = false;
            let mut water_steps: u8 = 0;
            let mut need_sub = false;

            for si in (0..views.len()).rev() {
                let view = &views[si];
                for y in (0..EDGE).rev() {
                    let block = view.blocks[y * FACE_CELLS + col];
                    let gy = (si * EDGE + y).min(i16::MAX as usize) as i16;

                    if need_sub {
                        if block.flags & OPAQUE != 0 && block.shape() == BlockShape::Cube {
                            cell.sub_state_id = block.state_id;
                            cell.sub_tint = lod_tint(block);
                            need_sub = false;
                            break;
                        }
                        continue;
                    }

                    if in_water {
                        if block.fluid() == WATER {
                            water_steps = water_steps.saturating_add(1);
                            if usize::from(water_steps) >= MAX_WATER_DEPTH_SCAN {
                                cell.water_depth = MAX_WATER_DEPTH_SCAN as u8;
                                break;
                            }
                            continue;
                        }
                        cell.water_depth = water_steps.max(1);
                        if block.renderable() && !lod_is_thin_flora(block) {
                            cell.sub_state_id = block.state_id;
                            cell.sub_tint = lod_tint(block);
                        }
                        break;
                    }

                    if !block.renderable() || lod_is_thin_flora(block) {
                        if in_canopy {
                            in_canopy = false;
                        }
                        continue;
                    }

                    if !cell.has_canopy() && lod_is_canopy_cube(block) {
                        cell.canopy_state_id = block.state_id;
                        cell.canopy_tint = lod_tint(block);
                        cell.canopy_top_y = gy;
                        cell.canopy_bottom_y = gy;
                        cell.canopy_light = lod_sample_light_above(views, si, x, y, z);
                        in_canopy = true;
                        continue;
                    }

                    if in_canopy && lod_is_canopy_cube(block) {
                        cell.canopy_bottom_y = gy;
                        continue;
                    }
                    in_canopy = false;

                    if block.fluid() == WATER {
                        cell.surface = LodCell {
                            state_id: block.state_id,
                            tint: lod_tint(block),
                            top_y: gy,
                            light: lod_sample_light_above(views, si, x, y, z),
                            reserved: [0; 5],
                        };
                        in_water = true;
                        water_steps = 1;
                        continue;
                    }

                    // Solid / opaque terrain surface beneath any canopy.
                    cell.surface = LodCell {
                        state_id: block.state_id,
                        tint: lod_tint(block),
                        top_y: gy,
                        light: lod_sample_light_above(views, si, x, y, z),
                        reserved: [0; 5],
                    };
                    need_sub = true;
                }
                if !need_sub && !in_water && !cell.surface.is_empty() {
                    break;
                }
                if in_water && usize::from(water_steps) >= MAX_WATER_DEPTH_SCAN {
                    break;
                }
            }

            if in_water && cell.water_depth == 0 {
                cell.water_depth = water_steps.max(1);
            }
            // Skyblock / floating leaves with no solid ground underneath:
            // promote canopy to primary surface so nothing disappears.
            if cell.surface.is_empty() && cell.has_canopy() {
                cell.surface = LodCell {
                    state_id: cell.canopy_state_id,
                    tint: cell.canopy_tint,
                    top_y: cell.canopy_top_y,
                    light: cell.canopy_light,
                    reserved: [0; 5],
                };
                cell.canopy_top_y = -1;
                cell.canopy_bottom_y = -1;
                cell.canopy_state_id = 0;
            }
            fine[col] = cell;
        }
    }

    if edge == LOD_FINE {
        out[..FACE_CELLS].copy_from_slice(&fine);
    } else {
        let coarse = downsample_rich_coarse(&fine);
        out[..LOD_COARSE * LOD_COARSE].copy_from_slice(&coarse);
    }
}

/// Median-height coarse (4x4) reduction of a fine (16x16) [`LodRichCell`] grid.
/// Preserves water surfaces, terrain contours, and forest canopies without
/// letting isolated 1-block spikes smear across an entire 4x4 footprint.
pub fn downsample_rich_coarse(fine: &[LodRichCell]) -> [LodRichCell; LOD_COARSE * LOD_COARSE] {
    debug_assert_eq!(fine.len(), LOD_FINE * LOD_FINE);
    let foot = LOD_FINE / LOD_COARSE;
    let mut out = [LodRichCell::EMPTY; LOD_COARSE * LOD_COARSE];
    for cz in 0..LOD_COARSE {
        for cx in 0..LOD_COARSE {
            let mut valid = [LodRichCell::EMPTY; 16];
            let mut valid_len = 0usize;
            let mut canopy_count = 0usize;
            let mut canopy_top_sum = 0i32;
            let mut canopy_bot_sum = 0i32;
            let mut canopy_rep: Option<LodRichCell> = None;

            for bz in 0..foot {
                for bx in 0..foot {
                    let c = fine[(cz * foot + bz) * LOD_FINE + cx * foot + bx];
                    if !c.surface.is_empty() {
                        valid[valid_len] = c;
                        valid_len += 1;
                    }
                    if c.has_canopy() {
                        canopy_count += 1;
                        canopy_top_sum += i32::from(c.canopy_top_y);
                        canopy_bot_sum += i32::from(c.canopy_bottom_y);
                        if canopy_rep.is_none_or(|prev| c.canopy_top_y > prev.canopy_top_y) {
                            canopy_rep = Some(c);
                        }
                    }
                }
            }
            if valid_len == 0 {
                continue;
            }
            valid[..valid_len].sort_unstable_by_key(|c| c.surface.top_y);
            let mut chosen = valid[valid_len / 2];
            // Keep broad canopy clusters (3+ fine columns out of 16) at their
            // average crown height/thickness so forests stay natural at far LOD.
            if canopy_count >= 3 {
                if let Some(rep) = canopy_rep {
                    chosen.canopy_state_id = rep.canopy_state_id;
                    chosen.canopy_tint = rep.canopy_tint;
                    chosen.canopy_light = rep.canopy_light;
                    chosen.canopy_top_y = (canopy_top_sum / canopy_count as i32) as i16;
                    chosen.canopy_bottom_y = (canopy_bot_sum / canopy_count as i32)
                        .min(i32::from(chosen.canopy_top_y)) as i16;
                }
            } else {
                chosen.canopy_top_y = -1;
                chosen.canopy_bottom_y = -1;
                chosen.canopy_state_id = 0;
            }
            out[cz * LOD_COARSE + cx] = chosen;
        }
    }
    out
}

#[inline(always)]
fn lerp_rgb(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    let t = t.clamp(0.0, 1.0);
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
        a[3],
    ]
}

/// Build Voxy / Distant Horizons-grade far-terrain geometry for one chunk column
/// from its [`LodRichCell`] grid, cross-chunk neighbor border heights, and
/// data-driven top/side face colors.
#[allow(clippy::too_many_arguments)]
pub fn build_lod_column_mesh_rich(
    chunk: [i32; 2],
    min_y: i32,
    edge: usize,
    cells: &[LodRichCell],
    neighbors: LodNeighborHeights<'_>,
    colors_of: impl Fn(u32, u32) -> LodFaceColors,
    out_vertices: &mut Vec<LodVertex>,
    out_indices: &mut Vec<u32>,
) {
    let [cx, cz] = chunk;
    assert!(matches!(edge, LOD_COARSE | LOD_FINE));
    assert!(cells.len() >= edge * edge);
    let foot = (EDGE / edge) as i32;
    out_vertices.reserve(edge * edge * 8);
    out_indices.reserve(edge * edge * 12);

    let edge_i = edge as i32;
    let surface_height_at = |gx: i32, gz: i32| -> Option<i16> {
        if (0..edge_i).contains(&gx) && (0..edge_i).contains(&gz) {
            let h = cells[gz as usize * edge + gx as usize].surface.top_y;
            return (h >= 0).then_some(h);
        }
        if gx == -1 && (0..edge_i).contains(&gz) {
            return neighbors
                .neg_x
                .and_then(|s| s.get(gz as usize).copied())
                .filter(|&h| h >= 0);
        }
        if gx == edge_i && (0..edge_i).contains(&gz) {
            return neighbors
                .pos_x
                .and_then(|s| s.get(gz as usize).copied())
                .filter(|&h| h >= 0);
        }
        if gz == -1 && (0..edge_i).contains(&gx) {
            return neighbors
                .neg_z
                .and_then(|s| s.get(gx as usize).copied())
                .filter(|&h| h >= 0);
        }
        if gz == edge_i && (0..edge_i).contains(&gx) {
            return neighbors
                .pos_z
                .and_then(|s| s.get(gx as usize).copied())
                .filter(|&h| h >= 0);
        }
        None
    };

    let column_x = cx.saturating_mul(EDGE as i32);
    let column_z = cz.saturating_mul(EDGE as i32);

    for gz in 0..edge {
        for gx in 0..edge {
            let cell = cells[gz * edge + gx];
            let x0 = column_x + gx as i32 * foot;
            let x1 = x0 + foot;
            let z0 = column_z + gz as i32 * foot;
            let z1 = z0 + foot;
            let (fx0, fx1, fz0, fz1) = (x0 as f32, x1 as f32, z0 as f32, z1 as f32);

            // 1. Primary ground / water surface
            if !cell.surface.is_empty() {
                let face_colors = colors_of(cell.surface.state_id, cell.surface.tint);
                if face_colors.top[3].is_finite() && face_colors.top[3] > 0.0 {
                    let light = lod_light_scale(cell.surface.light);
                    let gxi = gx as i32;
                    let gzi = gz as i32;

                    // 8-neighbor height-gradient ambient occlusion: valleys,
                    // shorelines, and cliff bases receive subtle contact shade.
                    let mut higher = 0u32;
                    for (dx, dz) in [
                        (-1, 0),
                        (1, 0),
                        (0, -1),
                        (0, 1),
                        (-1, -1),
                        (1, -1),
                        (-1, 1),
                        (1, 1),
                    ] {
                        if let Some(nh) = surface_height_at(gxi + dx, gzi + dz) {
                            if nh > cell.surface.top_y {
                                higher += 1;
                            }
                        }
                    }
                    let mut ao = 1.0 - (higher as f32) * 0.035;
                    if cell.has_canopy() {
                        // Soft natural shadow on the forest floor beneath leaves.
                        ao *= 0.80;
                    }

                    let top_y_i = min_y
                        .saturating_add(i32::from(cell.surface.top_y))
                        .saturating_add(1);
                    let fy = if cell.is_water() {
                        top_y_i as f32 - 0.125
                    } else {
                        top_y_i as f32
                    };

                    let top_color = if cell.is_water() {
                        let depth_t = (f32::from(cell.water_depth) / 14.0).clamp(0.0, 1.0);
                        let mut water = face_colors.top;
                        if cell.sub_state_id != 0 {
                            let bed = colors_of(cell.sub_state_id, cell.sub_tint).top;
                            if bed[3].is_finite() && bed[3] > 0.0 {
                                // Shallow water reveals warm seabed sand/clay tint.
                                let shallow_mix = (1.0 - depth_t) * 0.24;
                                water = lerp_rgb(water, bed, shallow_mix);
                            }
                        }
                        // Deep water darkens smoothly toward deep ocean tones.
                        let depth_shade = 1.0 - depth_t * 0.30;
                        lod_shade(water, LOD_TOP_SHADE * light * depth_shade * ao.max(0.86))
                    } else {
                        lod_shade(face_colors.top, LOD_TOP_SHADE * light * ao)
                    };

                    push_lod_quad(
                        out_vertices,
                        out_indices,
                        [
                            [fx0, fy, fz0],
                            [fx0, fy, fz1],
                            [fx1, fy, fz1],
                            [fx1, fy, fz0],
                        ],
                        top_color,
                    );

                    // Resolve subsurface cliff color once per cell (dirt/stone
                    // underneath grass, avoiding green vertical walls).
                    let sub_color = if cell.sub_state_id != 0 {
                        let c = colors_of(cell.sub_state_id, cell.sub_tint).side;
                        if c[3].is_finite() && c[3] > 0.0 {
                            c
                        } else {
                            face_colors.side
                        }
                    } else {
                        face_colors.side
                    };

                    for (dx, dz, shade) in [
                        (-1i32, 0i32, LOD_SIDE_SHADE_EW),
                        (1, 0, LOD_SIDE_SHADE_EW),
                        (0, -1, LOD_SIDE_SHADE_NS),
                        (0, 1, LOD_SIDE_SHADE_NS),
                    ] {
                        let neighbor_h = surface_height_at(gxi + dx, gzi + dz);
                        let bottom_y_i = match neighbor_h {
                            Some(nh) if nh >= cell.surface.top_y => continue,
                            Some(nh) => min_y.saturating_add(i32::from(nh)).saturating_add(1),
                            None => {
                                // Outer horizon edge: water skips deep fake walls;
                                // dry terrain drops a modest grounding skirt.
                                if cell.is_water() {
                                    top_y_i.saturating_sub(2).max(min_y)
                                } else {
                                    top_y_i.saturating_sub(LOD_OUTER_BORDER_SKIRT).max(min_y)
                                }
                            }
                        };
                        if bottom_y_i >= top_y_i {
                            continue;
                        }
                        let drop = top_y_i - bottom_y_i;
                        // Top 1 block uses the surface block's own side texture
                        // (e.g. grass_block_side); deeper cliff drops below 1
                        // block use the actual subsurface block (dirt/stone).
                        let rim_bottom_i = (top_y_i - 1).max(bottom_y_i);
                        let rim_by = if cell.is_water() {
                            bottom_y_i as f32
                        } else {
                            rim_bottom_i as f32
                        };
                        let side_base = if cell.is_water() {
                            lod_shade(top_color, shade * 0.90)
                        } else {
                            lod_shade(face_colors.side, shade * light * ao)
                        };
                        push_lod_skirt(
                            out_vertices,
                            out_indices,
                            dx,
                            dz,
                            fx0,
                            fx1,
                            fz0,
                            fz1,
                            rim_by,
                            fy,
                            side_base,
                        );
                        if !cell.is_water() && drop > 1 {
                            let cliff_color = lod_shade(sub_color, shade * light * 0.90);
                            push_lod_skirt(
                                out_vertices,
                                out_indices,
                                dx,
                                dz,
                                fx0,
                                fx1,
                                fz0,
                                fz1,
                                bottom_y_i as f32,
                                rim_by,
                                cliff_color,
                            );
                        }
                    }
                }
            }

            // 2. Overhead tree canopy crown (leaves floating over forest floor)
            if cell.has_canopy() {
                let canopy_colors = colors_of(cell.canopy_state_id, cell.canopy_tint);
                if canopy_colors.top[3].is_finite() && canopy_colors.top[3] > 0.0 {
                    let clight = lod_light_scale(cell.canopy_light);
                    let ctop_i = min_y
                        .saturating_add(i32::from(cell.canopy_top_y))
                        .saturating_add(1);
                    let raw_bot = cell
                        .canopy_bottom_y
                        .max(cell.canopy_top_y.saturating_sub(MAX_CANOPY_THICKNESS - 1));
                    let cbot_i = min_y
                        .saturating_add(i32::from(raw_bot))
                        .min(ctop_i - 1);
                    let ctop = ctop_i as f32;
                    let cbot = cbot_i as f32;
                    // Canopy top
                    push_lod_quad(
                        out_vertices,
                        out_indices,
                        [
                            [fx0, ctop, fz0],
                            [fx0, ctop, fz1],
                            [fx1, ctop, fz1],
                            [fx1, ctop, fz0],
                        ],
                        lod_shade(canopy_colors.top, LOD_TOP_SHADE * clight),
                    );
                    // Emit crown sides only where adjacent cells do not match
                    // or exceed this canopy top (avoids redundant interior faces).
                    let gxi = gx as i32;
                    let gzi = gz as i32;
                    for (dx, dz, shade) in [
                        (-1i32, 0i32, LOD_SIDE_SHADE_EW),
                        (1, 0, LOD_SIDE_SHADE_EW),
                        (0, -1, LOD_SIDE_SHADE_NS),
                        (0, 1, LOD_SIDE_SHADE_NS),
                    ] {
                        let nx = gxi + dx;
                        let nz = gzi + dz;
                        let neighbor_covers = (0..edge_i).contains(&nx)
                            && (0..edge_i).contains(&nz)
                            && {
                                let n = cells[nz as usize * edge + nx as usize];
                                n.has_canopy()
                                    && n.canopy_top_y >= cell.canopy_top_y
                                    && n.canopy_bottom_y <= raw_bot
                            };
                        if neighbor_covers {
                            continue;
                        }
                        let side_col = lod_shade(canopy_colors.side, shade * clight * 0.88);
                        push_lod_skirt(
                            out_vertices,
                            out_indices,
                            dx,
                            dz,
                            fx0,
                            fx1,
                            fz0,
                            fz1,
                            cbot,
                            ctop,
                            side_col,
                        );
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn push_lod_skirt(
    out_vertices: &mut Vec<LodVertex>,
    out_indices: &mut Vec<u32>,
    dx: i32,
    dz: i32,
    fx0: f32,
    fx1: f32,
    fz0: f32,
    fz1: f32,
    by: f32,
    fy: f32,
    color: [f32; 4],
) {
    let corners = match (dx, dz) {
        (-1, _) => [
            [fx0, by, fz0],
            [fx0, by, fz1],
            [fx0, fy, fz1],
            [fx0, fy, fz0],
        ],
        (1, _) => [
            [fx1, by, fz0],
            [fx1, fy, fz0],
            [fx1, fy, fz1],
            [fx1, by, fz1],
        ],
        (_, -1) => [
            [fx0, by, fz0],
            [fx0, fy, fz0],
            [fx1, fy, fz0],
            [fx1, by, fz0],
        ],
        _ => [
            [fx0, by, fz1],
            [fx1, by, fz1],
            [fx1, fy, fz1],
            [fx0, fy, fz1],
        ],
    };
    push_lod_quad(out_vertices, out_indices, corners, color);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The builder's quads are four consecutive vertices, so a test can read
    /// the emit order back without a second buffer.
    fn quads(vertices: &[LodVertex]) -> Vec<[LodVertex; 4]> {
        assert_eq!(vertices.len() % 4, 0, "every quad appends four vertices");
        let (chunks, _) = vertices.as_chunks::<4>();
        chunks.to_vec()
    }

    fn cell(state_id: u32, tint: u32, top_y: i16, light: u8) -> LodCell {
        LodCell {
            state_id,
            tint,
            top_y,
            light,
            reserved: [0; 5],
        }
    }

    /// Both tiers, one graded column each: the coarse cell covers a `4x4`
    /// footprint and the fine cell a single block, the top quad sits one block
    /// above `top_y`, the light ramp lands on `[LOD_MIN_LIGHT, 1.0]`, and every
    /// side the summary exposes gets a skirt with the vanilla `N`/`S` and
    /// `E`/`W` face diffuse — including the border drop that closes the cliff.
    #[test]
    fn build_lod_column_mesh_emits_top_and_skirts_for_coarse_and_fine_tiers() {
        let white = |_: u32, _: u32| [1.0f32, 1.0, 1.0, 1.0];
        let mut cells = [LodCell::EMPTY; LOD_COARSE * LOD_COARSE];
        // Full-bright plateau next to a level-0 cell one coarse step lower.
        cells[0] = cell(1, 0, 10, 0xf0);
        cells[1] = cell(2, 0, 5, 0x00);
        let mut vertices = Vec::new();
        let mut indices = Vec::new();
        build_lod_column_mesh(
            [0, 0],
            -64,
            LOD_COARSE,
            &cells,
            white,
            &mut vertices,
            &mut indices,
        );
        let coarse_quads = quads(&vertices);
        // Cell 0: top + four skirts. Cell 1: top plus three skirts (its `-X`
        // side faces the taller cell, which hides it).
        assert_eq!(coarse_quads.len(), 9);
        assert_eq!(indices.len(), 54);
        assert!(indices.iter().all(|&i| (i as usize) < vertices.len()));

        let top_at = |y: f32| {
            coarse_quads
                .iter()
                .find(|q| q.iter().all(|v| v.position[1] == y))
                .copied()
        };
        let plateau = top_at(-53.0).expect("cell 0's top quad at min_y + top_y + 1");
        assert!(
            plateau
                .iter()
                .all(|v| (v.color[0] - 1.0).abs() < 1.0e-6 && v.color[3] == 1.0),
            "sky 15 keeps the full 1.0 ramp under the 1.0 UP face diffuse: {:?}",
            plateau[0].color
        );
        assert_eq!(
            plateau.iter().map(|v| v.position[0]).collect::<Vec<_>>(),
            vec![0.0, 0.0, 4.0, 4.0],
            "a coarse cell spans four blocks"
        );
        assert_eq!(
            plateau.iter().map(|v| v.position[2]).collect::<Vec<_>>(),
            vec![0.0, 4.0, 4.0, 0.0]
        );

        let low = top_at(-58.0).expect("cell 1's top quad");
        assert!(
            (low[0].color[0] - LOD_MIN_LIGHT).abs() < 1.0e-6,
            "a level-0 cell keeps only the visibility floor: {:?}",
            low[0].color
        );

        // The `+X` side of cell 0 drops to the neighbour's surface.
        let east: Vec<_> = coarse_quads
            .iter()
            .filter(|q| q.iter().all(|v| v.position[0] == 4.0))
            .collect();
        assert_eq!(east.len(), 1, "a covered side emits no coplanar duplicate");
        assert!(
            east[0].iter().any(|v| v.position[1] == -58.0),
            "the skirt reaches the lower neighbour, not the border drop"
        );
        assert!(
            east[0]
                .iter()
                .all(|v| (v.color[0] - LOD_SIDE_SHADE_EW).abs() < 1.0e-6),
            "E/W skirts take the 0.6 face diffuse"
        );

        // The `-Z` border has no neighbour cell, so it drops the border skirt.
        let expected_border_bottom = (-53 - LOD_SKIRT_DROP_BLOCKS).max(-64) as f32;
        let north: Vec<_> = coarse_quads
            .iter()
            .filter(|q| {
                q.iter().all(|v| v.position[2] == 0.0)
                    && q.iter().any(|v| v.position[1] == -53.0)
                    && q.iter().any(|v| v.position[1] == expected_border_bottom)
            })
            .collect();
        assert_eq!(
            north.len(),
            1,
            "the border skirt drops LOD_SKIRT_DROP_BLOCKS below the plateau"
        );
        assert!(
            north[0]
                .iter()
                .all(|v| (v.color[0] - LOD_SIDE_SHADE_NS).abs() < 1.0e-6),
            "N/S skirts take the 0.8 face diffuse"
        );

        // Same builder, fine tier: one block per cell at the column's world
        // origin, and the colour hook sees the recorded state id and tint.
        let mut fine = [LodCell::EMPTY; LOD_FINE * LOD_FINE];
        fine[0] = cell(3, 7, 3, 0x0f);
        let mut fine_vertices = Vec::new();
        let mut fine_indices = Vec::new();
        let tinted = |state: u32, tint: u32| {
            assert_eq!((state, tint), (3, 7), "the summary drives the colour hook");
            [0.5f32, 0.5, 0.5, 1.0]
        };
        build_lod_column_mesh(
            [2, -3],
            0,
            LOD_FINE,
            &fine,
            tinted,
            &mut fine_vertices,
            &mut fine_indices,
        );
        let fine_quads = quads(&fine_vertices);
        assert_eq!(fine_quads.len(), 5, "one top quad plus four border skirts");
        let fine_top = fine_quads
            .iter()
            .find(|q| q.iter().all(|v| v.position[1] == 4.0))
            .expect("fine top quad at min_y + top_y + 1");
        assert_eq!(
            fine_top.iter().map(|v| v.position[0]).collect::<Vec<_>>(),
            vec![32.0, 32.0, 33.0, 33.0],
            "a fine cell spans exactly one block at cx * 16"
        );
        assert_eq!(
            fine_top.iter().map(|v| v.position[2]).collect::<Vec<_>>(),
            vec![-48.0, -47.0, -47.0, -48.0]
        );
        assert!(fine_top.iter().all(|v| (v.color[0] - 0.5).abs() < 1.0e-6));
    }

    /// Nothing to draw must cost nothing: an empty summary, a zero-alpha top
    /// and a `NaN` alpha all emit no vertex and no index, while a visible cell
    /// appends to whatever the caller already staged.
    #[test]
    fn build_lod_column_mesh_skips_empty_cells_and_zero_alpha() {
        let mut cells = [LodCell::EMPTY; LOD_COARSE * LOD_COARSE];
        let mut vertices = Vec::new();
        let mut indices = Vec::new();
        let opaque = |_: u32, _: u32| [1.0f32, 1.0, 1.0, 1.0];
        build_lod_column_mesh(
            [0, 0],
            0,
            LOD_COARSE,
            &cells,
            opaque,
            &mut vertices,
            &mut indices,
        );
        assert!(
            vertices.is_empty() && indices.is_empty(),
            "an all-empty summary emits no geometry"
        );

        cells[5] = cell(9, 0, 4, 0xff);
        let clear = |_: u32, _: u32| [1.0f32, 1.0, 1.0, 0.0];
        build_lod_column_mesh(
            [0, 0],
            0,
            LOD_COARSE,
            &cells,
            clear,
            &mut vertices,
            &mut indices,
        );
        assert!(
            vertices.is_empty() && indices.is_empty(),
            "an alpha-0 top is not drawn"
        );

        let transparent = |_: u32, _: u32| [1.0f32, 1.0, 1.0, f32::NAN];
        build_lod_column_mesh(
            [0, 0],
            0,
            LOD_COARSE,
            &cells,
            transparent,
            &mut vertices,
            &mut indices,
        );
        assert!(
            vertices.is_empty() && indices.is_empty(),
            "a non-finite alpha skips instead of drawing an invisible quad"
        );

        let seen = std::cell::Cell::new((0u32, 0u32));
        let visible = |state: u32, tint: u32| {
            seen.set((state, tint));
            [1.0f32, 1.0, 1.0, 1.0]
        };
        build_lod_column_mesh(
            [0, 0],
            0,
            LOD_COARSE,
            &cells,
            visible,
            &mut vertices,
            &mut indices,
        );
        assert_eq!(
            seen.get(),
            (9, 0),
            "the summary's state id and tint reach the colour hook"
        );
        // Cell 5 is interior, so every side faces an empty neighbour and drops
        // the border skirt: one top quad plus four skirts.
        assert_eq!(vertices.len(), 20);
        assert_eq!(indices.len(), 30);
        assert!(indices.iter().all(|&i| (i as usize) < vertices.len()));

        let staged = vertices.len();
        build_lod_column_mesh(
            [0, 0],
            0,
            LOD_COARSE,
            &cells,
            visible,
            &mut vertices,
            &mut indices,
        );
        assert_eq!(
            vertices.len(),
            staged * 2,
            "the builder appends and never clears a caller's buffers"
        );
    }

    #[test]
    fn summarize_column_samples_light_above_opaque_surface() {
        use crate::section::{MissingNeighbor, LIGHT_BYTES, SECTION_CELLS};
        let mut blocks = [Block::AIR; SECTION_CELLS];
        let block_light = [0u8; LIGHT_BYTES];
        let mut sky_light = [0xffu8; LIGHT_BYTES];
        // Opaque grass surface at (0, 5, 0) has sky=0 inside the solid block
        // (vanilla lighting invariant), while the air at (0, 6, 0) has sky=15.
        let idx_surface = 5 * FACE_CELLS;
        blocks[idx_surface] = Block::opaque_cube(9);
        sky_light[idx_surface / 2] &= 0xf0;
        let view = SectionView {
            blocks: &blocks,
            block_light: &block_light,
            sky_light: &sky_light,
            borders: [None; 6],
            edges_and_corners: None,
            missing: MissingNeighbor::Air,
        };
        let mut out = [LodCell::EMPTY; LOD_FINE * LOD_FINE];
        summarize_column(&[view], LOD_FINE, &mut out);
        assert_eq!(out[0].state_id, 9);
        assert_eq!(out[0].top_y, 5);
        assert_eq!(
            out[0].light, 0xf0,
            "surface LOD must read light from the open cell above, not 0 inside the opaque block"
        );
    }

    #[test]
    fn summarize_column_rich_separates_canopy_measures_water_and_skips_thin_flora() {
        use crate::section::{MissingNeighbor, LIGHT_BYTES, SECTION_CELLS};
        let mut blocks = [Block::AIR; SECTION_CELLS];
        let block_light = [0u8; LIGHT_BYTES];
        let sky_light = [0xffu8; LIGHT_BYTES];
        let idx = |x: usize, y: usize, z: usize| y * FACE_CELLS + z * EDGE + x;

        // Column (0,0): stone at y=1, grass at y=2, tall grass (CrossPlant) at y=3,
        // and leaf canopy (CUTOUT Cube) at y=6..=8.
        blocks[idx(0, 1, 0)] = Block::opaque_cube(1);
        blocks[idx(0, 2, 0)] = Block::opaque_cube(9);
        blocks[idx(0, 3, 0)] = Block {
            state_id: 50,
            flags: CUTOUT,
            ..Block::AIR
        }
        .with_shape(BlockShape::CrossPlant);
        for y in 6..=8 {
            blocks[idx(0, y, 0)] = Block {
                state_id: 30,
                flags: CUTOUT | TINTED,
                tint: 0x48b518,
                ..Block::AIR
            };
        }

        // Column (1,0): sand seabed at y=1, water at y=2..=5 (depth 4).
        blocks[idx(1, 1, 0)] = Block::opaque_cube(12);
        for y in 2..=5 {
            blocks[idx(1, y, 0)] = Block {
                state_id: 34,
                fluid_kind: WATER,
                fluid_tint: 0x3f76e4,
                flags: FLUID_TINTED,
                ..Block::AIR
            };
        }

        let view = SectionView {
            blocks: &blocks,
            block_light: &block_light,
            sky_light: &sky_light,
            borders: [None; 6],
            edges_and_corners: None,
            missing: MissingNeighbor::Air,
        };
        let mut rich = [LodRichCell::EMPTY; LOD_FINE * LOD_FINE];
        summarize_column_rich(&[view], LOD_FINE, &mut rich);

        let tree = rich[0];
        assert!(tree.has_canopy(), "leaf crown must be captured in canopy layer");
        assert_eq!((tree.canopy_bottom_y, tree.canopy_top_y), (6, 8));
        assert_eq!(tree.surface.state_id, 9, "thin tall grass must be skipped to grass floor");
        assert_eq!(tree.surface.top_y, 2);
        assert_eq!(tree.sub_state_id, 1, "subsurface stone captured for cliffs");

        let lake = rich[1];
        assert!(lake.is_water());
        assert_eq!(lake.water_depth, 4);
        assert_eq!(lake.surface.top_y, 5);
        assert_eq!(lake.sub_state_id, 12, "seabed sand captured under water");

        // Seamless cross-chunk water: equal neighbor height strips emit ZERO skirts.
        let mut flat_water = [LodRichCell::EMPTY; LOD_COARSE * LOD_COARSE];
        for c in &mut flat_water {
            c.surface = cell(34, 0x3f76e4, 62, 0xf0);
            c.water_depth = 6;
        }
        let strip = [62i16; LOD_COARSE];
        let mut verts = Vec::new();
        let mut idxs = Vec::new();
        build_lod_column_mesh_rich(
            [0, 0],
            -64,
            LOD_COARSE,
            &flat_water,
            LodNeighborHeights {
                neg_x: Some(&strip),
                pos_x: Some(&strip),
                neg_z: Some(&strip),
                pos_z: Some(&strip),
            },
            |_, _| LodFaceColors::uniform([0.2, 0.45, 0.85, 1.0]),
            &mut verts,
            &mut idxs,
        );
        assert_eq!(
            quads(&verts).len(),
            LOD_COARSE * LOD_COARSE,
            "stitched flat water column must emit only top quads with zero border skirts"
        );
    }
}
