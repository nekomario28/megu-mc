// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla 1.21.1 `LevelRenderer.renderClouds` / `buildClouds` cloud-slab
//! geometry.
//!
//! The canonical cloud mesh is a 4-block-thick slab whose bottom sits on the
//! dimension's `getCloudHeight()` (`VANILLA_CLOUD_HEIGHT` = `192.33`, the
//! `192.0` height plus `renderClouds`'s `0.33` render offset). Fancy graphics
//! emits per-cell top/bottom faces plus the extruded perimeter side walls;
//! Fast graphics keeps one flat top/bottom slab. The four directional face
//! shades are Vanilla's `1.0` / `0.9` / `0.8` / `0.7` table and the sheet
//! scrolls at `(ticks + partial) * 0.03` blocks.

use crate::world_env_pass::{
    VANILLA_CLOUD_SHADE_BOTTOM, VANILLA_CLOUD_SHADE_TOP, VANILLA_CLOUD_SHADE_X,
    VANILLA_CLOUD_SHADE_Z,
};

/// Vanilla `renderClouds` / `buildClouds` world-scale constants.
const CLOUD_BLOCK_SCALE: f32 = 12.0;
const CLOUD_CELL_LOCAL_SIZE: f32 = 8.0;
const CLOUD_GRID_MIN_CELL: i32 = -3;
const CLOUD_GRID_MAX_CELL: i32 = 4;
const CLOUD_SLAB_THICKNESS: f32 = 4.0;
const CLOUD_TICKS_PER_SECOND: f32 = 20.0;
const CLOUD_SCROLL_PER_TICK: f32 = 0.03;
const CLOUD_TEXELS_PER_SHEET: f32 = 256.0;
const CLOUD_BLOCKS_PER_TEXEL: f32 = 12.0;
const CLOUD_UV_PER_BLOCK: f32 = 1.0 / (CLOUD_TEXELS_PER_SHEET * CLOUD_BLOCKS_PER_TEXEL);
/// `buildClouds` quantizes the camera-relative deck into 4-block bands before
/// deciding which height faces are visible (`f29 > -5.0` / `f29 <= 5.0`).
const CLOUD_HEIGHT_QUANTUM: f32 = 4.0;
const CLOUD_FACE_NEAR_EDGE: f32 = 5.0;

/// Maximum quads one [`write_cloud_slab`] call can emit: every cell of the
/// 8x8 fancy grid can carry top and bottom faces (128) plus the four
/// perimeter walls (32), so a fixed 160-quad slot bounds the pass.
pub(crate) const CLOUD_QUAD_CAPACITY: usize = 160;

/// One world-space textured cloud quad plus its baked directional face shade.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CloudQuad {
    pub corners: [[f32; 3]; 4],
    pub uvs: [[f32; 2]; 4],
    pub shade: f32,
}

fn finite_or_zero(value: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

fn fract(value: f32) -> f32 {
    value - value.floor()
}

fn planar_uv(x: f32, z: f32, scroll: f32) -> [f32; 2] {
    [(x + scroll) * CLOUD_UV_PER_BLOCK, z * CLOUD_UV_PER_BLOCK]
}

fn quad(corners: [[f32; 3]; 4], scroll: f32, shade: f32) -> CloudQuad {
    CloudQuad {
        corners,
        uvs: corners.map(|corner| planar_uv(corner[0], corner[2], scroll)),
        shade,
    }
}

fn cell_quad(x0: f32, x1: f32, y: f32, z0: f32, z1: f32, scroll: f32, shade: f32) -> CloudQuad {
    quad(
        [[x0, y, z0], [x0, y, z1], [x1, y, z1], [x1, y, z0]],
        scroll,
        shade,
    )
}

fn side_x_quad(x: f32, y0: f32, y1: f32, z0: f32, z1: f32, scroll: f32, shade: f32) -> CloudQuad {
    quad(
        [[x, y0, z0], [x, y0, z1], [x, y1, z1], [x, y1, z0]],
        scroll,
        shade,
    )
}

fn side_z_quad(x0: f32, x1: f32, y0: f32, y1: f32, z: f32, scroll: f32, shade: f32) -> CloudQuad {
    quad(
        [[x0, y0, z], [x1, y0, z], [x1, y1, z], [x0, y1, z]],
        scroll,
        shade,
    )
}

/// Write Vanilla's cloud slab into `emit`, returning the number of quads.
///
/// `camera_position` and `cloud_height` place the slab in world space: the
/// bottom sits on `cloud_height` and the top `4.0` blocks above it. The
/// camera-relative band selection mirrors `buildClouds`: a bottom face is
/// emitted while `floor((cloudHeight - camY) / 4) * 4 > -5`, and a top face
/// while that value is `<= 5`. Fancy graphics extrudes the slab's perimeter
/// (culling cell faces against their occupied neighbours) with the four
/// directional face shades; Fast graphics emits only the flat top/bottom
/// slab. A non-finite cloud height emits nothing, matching
/// `renderClouds`'s `Float.isNaN(getCloudHeight())` gate.
pub(crate) fn write_cloud_slab(
    camera_position: [f32; 3],
    cloud_height: f32,
    time_secs: f32,
    fancy: bool,
    mut emit: impl FnMut(CloudQuad),
) -> usize {
    if !cloud_height.is_finite() || cloud_height + CLOUD_SLAB_THICKNESS <= cloud_height {
        return 0;
    }
    let camera = camera_position.map(finite_or_zero);
    let ticks = (finite_or_zero(time_secs) * CLOUD_TICKS_PER_SECOND).max(0.0);
    let whole_ticks = ticks.floor();
    let partial = ticks - whole_ticks;
    let scroll = (whole_ticks + partial) * CLOUD_SCROLL_PER_TICK;
    let frac_x = fract((camera[0] + scroll) / CLOUD_BLOCK_SCALE);
    let frac_z = fract(camera[2] / CLOUD_BLOCK_SCALE);
    let bottom = cloud_height;
    let top = cloud_height + CLOUD_SLAB_THICKNESS;
    let relative_bottom = cloud_height - camera[1];
    let band = (relative_bottom / CLOUD_HEIGHT_QUANTUM).floor() * CLOUD_HEIGHT_QUANTUM;
    let draw_bottom = band > -CLOUD_FACE_NEAR_EDGE;
    let draw_top = band <= CLOUD_FACE_NEAR_EDGE;
    let mut written = 0usize;
    let mut emit_quad = |quad: CloudQuad| {
        if written < CLOUD_QUAD_CAPACITY {
            emit(quad);
            written += 1;
        }
    };
    if !fancy {
        let x0 = camera[0]
            + CLOUD_BLOCK_SCALE * (CLOUD_GRID_MIN_CELL as f32 * CLOUD_CELL_LOCAL_SIZE - frac_x);
        let x1 = camera[0]
            + CLOUD_BLOCK_SCALE
                * ((CLOUD_GRID_MAX_CELL + 1) as f32 * CLOUD_CELL_LOCAL_SIZE - frac_x);
        let z0 = camera[2]
            + CLOUD_BLOCK_SCALE * (CLOUD_GRID_MIN_CELL as f32 * CLOUD_CELL_LOCAL_SIZE - frac_z);
        let z1 = camera[2]
            + CLOUD_BLOCK_SCALE
                * ((CLOUD_GRID_MAX_CELL + 1) as f32 * CLOUD_CELL_LOCAL_SIZE - frac_z);
        if draw_top {
            emit_quad(cell_quad(
                x0,
                x1,
                top,
                z0,
                z1,
                scroll,
                VANILLA_CLOUD_SHADE_TOP,
            ));
        }
        if draw_bottom {
            emit_quad(cell_quad(
                x0,
                x1,
                bottom,
                z0,
                z1,
                scroll,
                VANILLA_CLOUD_SHADE_BOTTOM,
            ));
        }
        return written;
    }
    for i in CLOUD_GRID_MIN_CELL..=CLOUD_GRID_MAX_CELL {
        let x0 = camera[0] + CLOUD_BLOCK_SCALE * (i as f32 * CLOUD_CELL_LOCAL_SIZE - frac_x);
        let x1 = x0 + CLOUD_BLOCK_SCALE * CLOUD_CELL_LOCAL_SIZE;
        for j in CLOUD_GRID_MIN_CELL..=CLOUD_GRID_MAX_CELL {
            let z0 = camera[2] + CLOUD_BLOCK_SCALE * (j as f32 * CLOUD_CELL_LOCAL_SIZE - frac_z);
            let z1 = z0 + CLOUD_BLOCK_SCALE * CLOUD_CELL_LOCAL_SIZE;
            if draw_top {
                emit_quad(cell_quad(
                    x0,
                    x1,
                    top,
                    z0,
                    z1,
                    scroll,
                    VANILLA_CLOUD_SHADE_TOP,
                ));
            }
            if draw_bottom {
                emit_quad(cell_quad(
                    x0,
                    x1,
                    bottom,
                    z0,
                    z1,
                    scroll,
                    VANILLA_CLOUD_SHADE_BOTTOM,
                ));
            }
            // All cells of the grid are occupied, so adjacent-cell culling
            // leaves only the four perimeter walls.
            if i == CLOUD_GRID_MIN_CELL {
                emit_quad(side_x_quad(
                    x0,
                    bottom,
                    top,
                    z0,
                    z1,
                    scroll,
                    VANILLA_CLOUD_SHADE_X,
                ));
            }
            if i == CLOUD_GRID_MAX_CELL {
                emit_quad(side_x_quad(
                    x1,
                    bottom,
                    top,
                    z0,
                    z1,
                    scroll,
                    VANILLA_CLOUD_SHADE_X,
                ));
            }
            if j == CLOUD_GRID_MIN_CELL {
                emit_quad(side_z_quad(
                    x0,
                    x1,
                    bottom,
                    top,
                    z0,
                    scroll,
                    VANILLA_CLOUD_SHADE_Z,
                ));
            }
            if j == CLOUD_GRID_MAX_CELL {
                emit_quad(side_z_quad(
                    x0,
                    x1,
                    bottom,
                    top,
                    z1,
                    scroll,
                    VANILLA_CLOUD_SHADE_Z,
                ));
            }
        }
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world_env_pass::VANILLA_CLOUD_HEIGHT;

    fn collect(camera: [f32; 3], height: f32, time: f32, fancy: bool) -> Vec<CloudQuad> {
        let mut out = Vec::new();
        write_cloud_slab(camera, height, time, fancy, |quad| out.push(quad));
        out
    }

    #[test]
    fn fancy_slab_is_four_blocks_thick_with_four_face_shades() {
        let quads = collect([8.0, 64.0, 24.0], VANILLA_CLOUD_HEIGHT, 0.0, true);
        assert!(!quads.is_empty());
        assert!(quads.len() <= CLOUD_QUAD_CAPACITY);
        let mut shades = [false; 4];
        for quad in &quads {
            assert!(quad.corners.iter().flatten().all(|v| v.is_finite()));
            assert!(quad.uvs.iter().flatten().all(|v| v.is_finite()));
            for corner in quad.corners {
                assert!(
                    (corner[1] - VANILLA_CLOUD_HEIGHT).abs() < 1.0e-3
                        || (corner[1] - (VANILLA_CLOUD_HEIGHT + 4.0)).abs() < 1.0e-3,
                    "cloud vertex escaped the 4-block slab: {corner:?}"
                );
            }
            if (quad.shade - VANILLA_CLOUD_SHADE_TOP).abs() < 1.0e-6 {
                shades[0] = true;
            }
            if (quad.shade - VANILLA_CLOUD_SHADE_X).abs() < 1.0e-6 {
                shades[1] = true;
            }
            if (quad.shade - VANILLA_CLOUD_SHADE_Z).abs() < 1.0e-6 {
                shades[2] = true;
            }
            if (quad.shade - VANILLA_CLOUD_SHADE_BOTTOM).abs() < 1.0e-6 {
                shades[3] = true;
            }
        }
        // Below the deck: bottom + X/Z perimeter walls, no top.
        assert!(shades[1] && shades[2] && shades[3]);
        assert!(!shades[0]);
    }

    #[test]
    fn camera_altitude_selects_above_inside_and_below_faces() {
        let above = collect([0.0, 250.0, 0.0], VANILLA_CLOUD_HEIGHT, 0.0, true);
        let inside = collect([0.0, 194.0, 0.0], VANILLA_CLOUD_HEIGHT, 0.0, true);
        let below = collect([0.0, 64.0, 0.0], VANILLA_CLOUD_HEIGHT, 0.0, true);
        let has = |quads: &[CloudQuad], shade: f32| {
            quads.iter().any(|quad| (quad.shade - shade).abs() < 1.0e-6)
        };
        assert!(has(&above, VANILLA_CLOUD_SHADE_TOP));
        assert!(!has(&above, VANILLA_CLOUD_SHADE_BOTTOM));
        assert!(has(&inside, VANILLA_CLOUD_SHADE_TOP));
        assert!(has(&inside, VANILLA_CLOUD_SHADE_BOTTOM));
        assert!(has(&below, VANILLA_CLOUD_SHADE_BOTTOM));
        assert!(!has(&below, VANILLA_CLOUD_SHADE_TOP));
    }

    #[test]
    fn scroll_advances_uv_at_tick_plus_partial_times_point_oh_three() {
        let a = collect([0.0, 64.0, 0.0], VANILLA_CLOUD_HEIGHT, 0.0, false);
        let b = collect([0.0, 64.0, 0.0], VANILLA_CLOUD_HEIGHT, 20.0, false);
        assert_eq!(a.len(), 1);
        assert_eq!(b.len(), 1);
        let delta_u = b[0].uvs[0][0] - a[0].uvs[0][0];
        let blocks = delta_u / CLOUD_UV_PER_BLOCK;
        assert!((blocks - 12.0).abs() < 1.0e-3, "20s scroll {blocks}");
        let half = collect([0.0, 64.0, 0.0], VANILLA_CLOUD_HEIGHT, 0.025, false);
        let shift = a[0].corners[0][0] - half[0].corners[0][0];
        assert!((shift - 0.015).abs() < 1.0e-4, "partial tick shift {shift}");
        // The grid shifts with the fractional scroll while the sheet UV stays
        // world-anchored, so the same vertex keeps its texel.
        let vertex_uv_delta = (half[0].uvs[0][0] - a[0].uvs[0][0]) / CLOUD_UV_PER_BLOCK;
        assert!(vertex_uv_delta.abs() < 1.0e-4);
    }

    #[test]
    fn fast_graphics_is_a_flat_slab_and_non_finite_height_draws_nothing() {
        let fast = collect([0.0, 64.0, 0.0], VANILLA_CLOUD_HEIGHT, 0.0, false);
        assert_eq!(fast.len(), 1);
        assert_eq!(fast[0].shade, VANILLA_CLOUD_SHADE_BOTTOM);
        assert!(fast[0]
            .corners
            .iter()
            .all(|corner| corner[1] == VANILLA_CLOUD_HEIGHT));
        let nan = collect([0.0, 64.0, 0.0], f32::NAN, 0.0, true);
        let inf = collect([0.0, 64.0, 0.0], f32::INFINITY, 0.0, true);
        assert!(nan.is_empty() && inf.is_empty());
    }

    #[test]
    fn uv_width_keeps_twelve_blocks_per_texel() {
        let quads = collect([0.0, 64.0, 0.0], VANILLA_CLOUD_HEIGHT, 0.0, true);
        for quad in quads {
            let width = (quad.corners[2][0] - quad.corners[0][0]).abs();
            let uv_width = (quad.uvs[2][0] - quad.uvs[0][0]).abs();
            if width > 0.0 && uv_width > 0.0 {
                assert!((uv_width / CLOUD_UV_PER_BLOCK - width).abs() < 0.01);
            }
        }
    }
}
