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

use crate::section::{Block, SectionView, EDGE, FACE_CELLS, FLUID_TINTED, TINTED};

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

/// Compact LOD summary over a whole chunk column (`views` bottom to top).
/// `edge` is the cells-per-side granularity: `LOD_COARSE` (4) or `LOD_FINE`
/// (16). Writes `edge * edge` cells into `out` in x-fastest, z-major order
/// matching `section_index`'s X/Z layout. Performs no heap allocation and
/// stops scanning sections once every column has found its top.
pub fn summarize_column(views: &[SectionView<'_>], edge: usize, out: &mut [LodCell]) {
    assert!(matches!(edge, LOD_COARSE | LOD_FINE));
    assert!(out.len() >= edge * edge);
    let mut tops = [LodCell::EMPTY; FACE_CELLS];
    let mut found = [0u64; FACE_CELLS / 64];
    let mut remaining = FACE_CELLS;
    'sections: for (si, view) in views.iter().enumerate().rev() {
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
                    if block.renderable() {
                        let x = col & (EDGE - 1);
                        let z = col >> 4;
                        // Sample light from the air/open cell directly above
                        // this surface block: in Minecraft lighting an opaque
                        // cube's own interior cell holds light 0, so reading
                        // `(x, y, z)` turns sunlit terrain pitch-black.
                        let light = if y + 1 < EDGE {
                            view.sample_local(x, y + 1, z).light.0
                        } else if let Some(above) = views.get(si + 1) {
                            above.sample_local(x, 0, z).light.0
                        } else {
                            0xf0
                        };
                        let light = if light == 0 {
                            view.sample_local(x, y, z).light.0
                        } else {
                            light
                        };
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
    if edge == LOD_FINE {
        out[..FACE_CELLS].copy_from_slice(&tops);
        return;
    }
    let foot = EDGE / edge;
    for cz in 0..edge {
        for cx in 0..edge {
            let mut best = LodCell::EMPTY;
            for bz in 0..foot {
                for bx in 0..foot {
                    let cell = tops[(cz * foot + bz) * EDGE + cx * foot + bx];
                    if cell.top_y > best.top_y {
                        best = cell;
                    }
                }
            }
            out[cz * edge + cx] = best;
        }
    }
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
}
