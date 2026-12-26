// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla 1.21.1 `LevelRenderer.renderClouds` / `buildClouds` cloud geometry.
//!
//! The canonical cloud mesh is an 8×8-cell deck, 4 blocks thick, whose bottom
//! sits on the dimension's `getCloudHeight()` (`VANILLA_CLOUD_HEIGHT` =
//! `192.33`, the `192.0` height plus `renderClouds`'s `0.33` render offset).
//! Fancy graphics emits the full `buildClouds` mesh: per-cell top/bottom faces
//! plus every internal X/Z slice across the five visible columns of each edge,
//! with Vanilla's `1.0` / `0.9` / `0.8` / `0.7` directional face shades. Fast
//! graphics keeps the flat 2×2 slab with shade `1.0`. The sheet scrolls at
//! `(ticks + partial) * 0.03` blocks.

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
/// `buildClouds`'s `9.765625E-4f` top-surface inset.
const CLOUD_TOP_EPSILON: f32 = 9.765625e-4;
/// Fast graphics emits Vanilla's `2 × 2` slab of 32-unit cells.
const CLOUD_FAST_CELL_LOCAL_SIZE: i32 = 32;
const CLOUD_TICKS_PER_SECOND: f32 = 20.0;
const CLOUD_SCROLL_PER_TICK: f32 = 0.03;
const CLOUD_TEXELS_PER_SHEET: f32 = 256.0;
#[cfg(test)]
const CLOUD_BLOCKS_PER_TEXEL: f32 = 12.0;
#[cfg(test)]
const CLOUD_UV_PER_BLOCK: f32 = 1.0 / (CLOUD_TEXELS_PER_SHEET * CLOUD_BLOCKS_PER_TEXEL);
/// `buildClouds` quantizes the camera-relative deck into 4-block bands before
/// deciding which height faces are visible (`f29 > -5.0` / `f29 <= 5.0`).
const CLOUD_HEIGHT_QUANTUM: f32 = 4.0;
const CLOUD_FACE_NEAR_EDGE: f32 = 5.0;
/// Maximum quads one [`write_cloud_slab`] call can emit. Vanilla's Fancy mesh
/// is bounded by 64 bottom + 64 top + (`4 × 5 × 8 × 8`) = 1280 internal X/Z
/// slices = 1408 quads; the slot rounds up to 1536.
pub(crate) const CLOUD_QUAD_CAPACITY: usize = 1536;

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

fn cloud_uv(local_x: f32, local_z: f32, u_off: f32, v_off: f32) -> [f32; 2] {
    [
        local_x / CLOUD_TEXELS_PER_SHEET + u_off,
        local_z / CLOUD_TEXELS_PER_SHEET + v_off,
    ]
}

struct CloudBuilder<F: FnMut(CloudQuad)> {
    camera: [f32; 3],
    frac_x: f32,
    frac_z: f32,
    u_off: f32,
    v_off: f32,
    written: usize,
    emit: F,
}

impl<F: FnMut(CloudQuad)> CloudBuilder<F> {
    fn world_x(&self, local_x: f32) -> f32 {
        self.camera[0] + CLOUD_BLOCK_SCALE * (local_x - self.frac_x)
    }

    fn world_z(&self, local_z: f32) -> f32 {
        self.camera[2] + CLOUD_BLOCK_SCALE * (local_z - self.frac_z)
    }

    fn emit(&mut self, corners: [[f32; 3]; 4], uvs: [[f32; 2]; 4], shade: f32) {
        if self.written < CLOUD_QUAD_CAPACITY {
            (self.emit)(CloudQuad {
                corners,
                uvs,
                shade,
            });
            self.written += 1;
        }
    }

    fn uv(&self, local_x: f32, local_z: f32) -> [f32; 2] {
        cloud_uv(local_x, local_z, self.u_off, self.v_off)
    }
}

/// Write Vanilla's cloud mesh into `emit`, returning the number of quads.
///
/// `camera_position` and `cloud_height` place the deck in world space: the
/// bottom sits on `cloud_height` and the top `4.0` blocks above it. The
/// camera-relative band selection mirrors `buildClouds`: a bottom face is
/// emitted while `floor((cloudHeight - camY) / 4) * 4 > -5`, and a top face
/// while that value is `<= 5`. Fancy graphics emits the full 3D mesh (top,
/// bottom and every internal X/Z slice, including the `9.765625e-4` top inset
/// and exact `floor` UV anchors); Fast graphics emits Vanilla's flat 2×2 slab
/// with shade `1.0`. A non-finite cloud height emits nothing, matching
/// `renderClouds`'s `Float.isNaN(getCloudHeight())` gate.
pub(crate) fn write_cloud_slab(
    camera_position: [f32; 3],
    cloud_height: f32,
    time_secs: f32,
    fancy: bool,
    emit: impl FnMut(CloudQuad),
) -> usize {
    if !cloud_height.is_finite() || cloud_height + CLOUD_SLAB_THICKNESS <= cloud_height {
        return 0;
    }
    let camera = camera_position.map(finite_or_zero);
    let ticks = (finite_or_zero(time_secs) * CLOUD_TICKS_PER_SECOND).max(0.0);
    let whole_ticks = ticks.floor();
    let partial = ticks - whole_ticks;
    let scroll = (whole_ticks + partial) * CLOUD_SCROLL_PER_TICK;
    let cloud_x = (camera[0] + scroll) / CLOUD_BLOCK_SCALE;
    let cloud_z = camera[2] / CLOUD_BLOCK_SCALE;
    let (anchor_x, frac_x) = {
        let anchor = cloud_x.floor();
        (anchor, cloud_x - anchor)
    };
    let (anchor_z, frac_z) = {
        let anchor = cloud_z.floor();
        (anchor, cloud_z - anchor)
    };
    let mut builder = CloudBuilder {
        camera,
        frac_x,
        frac_z,
        u_off: anchor_x / CLOUD_TEXELS_PER_SHEET,
        v_off: anchor_z / CLOUD_TEXELS_PER_SHEET,
        written: 0,
        emit,
    };
    let bottom = cloud_height;
    let top = cloud_height + CLOUD_SLAB_THICKNESS;
    let top_surface = top - CLOUD_TOP_EPSILON;
    let relative_bottom = cloud_height - camera[1];
    let band = (relative_bottom / CLOUD_HEIGHT_QUANTUM).floor() * CLOUD_HEIGHT_QUANTUM;
    let draw_bottom = band > -CLOUD_FACE_NEAR_EDGE;
    let draw_top = band <= CLOUD_FACE_NEAR_EDGE;

    if !fancy {
        let mut x = -CLOUD_FAST_CELL_LOCAL_SIZE;
        while x < CLOUD_FAST_CELL_LOCAL_SIZE {
            let x0 = x as f32;
            let x1 = (x + CLOUD_FAST_CELL_LOCAL_SIZE) as f32;
            let mut z = -CLOUD_FAST_CELL_LOCAL_SIZE;
            while z < CLOUD_FAST_CELL_LOCAL_SIZE {
                let z0 = z as f32;
                let z1 = (z + CLOUD_FAST_CELL_LOCAL_SIZE) as f32;
                let corners = [
                    [builder.world_x(x0), bottom, builder.world_z(z1)],
                    [builder.world_x(x1), bottom, builder.world_z(z1)],
                    [builder.world_x(x1), bottom, builder.world_z(z0)],
                    [builder.world_x(x0), bottom, builder.world_z(z0)],
                ];
                let uvs = [
                    builder.uv(x0, z1),
                    builder.uv(x1, z1),
                    builder.uv(x1, z0),
                    builder.uv(x0, z0),
                ];
                builder.emit(corners, uvs, VANILLA_CLOUD_SHADE_TOP);
                z += CLOUD_FAST_CELL_LOCAL_SIZE;
            }
            x += CLOUD_FAST_CELL_LOCAL_SIZE;
        }
        return builder.written;
    }

    for i in CLOUD_GRID_MIN_CELL..=CLOUD_GRID_MAX_CELL {
        let x_base = i as f32 * CLOUD_CELL_LOCAL_SIZE;
        for j in CLOUD_GRID_MIN_CELL..=CLOUD_GRID_MAX_CELL {
            let z_base = j as f32 * CLOUD_CELL_LOCAL_SIZE;
            if draw_bottom {
                let corners = [
                    [
                        builder.world_x(x_base),
                        bottom,
                        builder.world_z(z_base + CLOUD_CELL_LOCAL_SIZE),
                    ],
                    [
                        builder.world_x(x_base + CLOUD_CELL_LOCAL_SIZE),
                        bottom,
                        builder.world_z(z_base + CLOUD_CELL_LOCAL_SIZE),
                    ],
                    [
                        builder.world_x(x_base + CLOUD_CELL_LOCAL_SIZE),
                        bottom,
                        builder.world_z(z_base),
                    ],
                    [builder.world_x(x_base), bottom, builder.world_z(z_base)],
                ];
                let uvs = [
                    builder.uv(x_base, z_base + CLOUD_CELL_LOCAL_SIZE),
                    builder.uv(
                        x_base + CLOUD_CELL_LOCAL_SIZE,
                        z_base + CLOUD_CELL_LOCAL_SIZE,
                    ),
                    builder.uv(x_base + CLOUD_CELL_LOCAL_SIZE, z_base),
                    builder.uv(x_base, z_base),
                ];
                builder.emit(corners, uvs, VANILLA_CLOUD_SHADE_BOTTOM);
            }
            if draw_top {
                let corners = [
                    [
                        builder.world_x(x_base),
                        top_surface,
                        builder.world_z(z_base + CLOUD_CELL_LOCAL_SIZE),
                    ],
                    [
                        builder.world_x(x_base + CLOUD_CELL_LOCAL_SIZE),
                        top_surface,
                        builder.world_z(z_base + CLOUD_CELL_LOCAL_SIZE),
                    ],
                    [
                        builder.world_x(x_base + CLOUD_CELL_LOCAL_SIZE),
                        top_surface,
                        builder.world_z(z_base),
                    ],
                    [
                        builder.world_x(x_base),
                        top_surface,
                        builder.world_z(z_base),
                    ],
                ];
                let uvs = [
                    builder.uv(x_base, z_base + CLOUD_CELL_LOCAL_SIZE),
                    builder.uv(
                        x_base + CLOUD_CELL_LOCAL_SIZE,
                        z_base + CLOUD_CELL_LOCAL_SIZE,
                    ),
                    builder.uv(x_base + CLOUD_CELL_LOCAL_SIZE, z_base),
                    builder.uv(x_base, z_base),
                ];
                builder.emit(corners, uvs, VANILLA_CLOUD_SHADE_TOP);
            }
            if i > -1 {
                for k in 0..8 {
                    let x = x_base + k as f32;
                    let z0 = z_base;
                    let z1 = z_base + CLOUD_CELL_LOCAL_SIZE;
                    let corners = [
                        [builder.world_x(x), bottom, builder.world_z(z1)],
                        [builder.world_x(x), top, builder.world_z(z1)],
                        [builder.world_x(x), top, builder.world_z(z0)],
                        [builder.world_x(x), bottom, builder.world_z(z0)],
                    ];
                    let uvs = [
                        builder.uv(x_base + k as f32 + 0.5, z1),
                        builder.uv(x_base + k as f32 + 0.5, z1),
                        builder.uv(x_base + k as f32 + 0.5, z0),
                        builder.uv(x_base + k as f32 + 0.5, z0),
                    ];
                    builder.emit(corners, uvs, VANILLA_CLOUD_SHADE_X);
                }
            }
            if i <= 1 {
                for k in 0..8 {
                    let x = x_base + k as f32 + 1.0 - CLOUD_TOP_EPSILON;
                    let z0 = z_base;
                    let z1 = z_base + CLOUD_CELL_LOCAL_SIZE;
                    let corners = [
                        [builder.world_x(x), bottom, builder.world_z(z1)],
                        [builder.world_x(x), top, builder.world_z(z1)],
                        [builder.world_x(x), top, builder.world_z(z0)],
                        [builder.world_x(x), bottom, builder.world_z(z0)],
                    ];
                    let uvs = [
                        builder.uv(x_base + k as f32 + 0.5, z1),
                        builder.uv(x_base + k as f32 + 0.5, z1),
                        builder.uv(x_base + k as f32 + 0.5, z0),
                        builder.uv(x_base + k as f32 + 0.5, z0),
                    ];
                    builder.emit(corners, uvs, VANILLA_CLOUD_SHADE_X);
                }
            }
            if j > -1 {
                for l in 0..8 {
                    let z = z_base + l as f32;
                    let x0 = x_base;
                    let x1 = x_base + CLOUD_CELL_LOCAL_SIZE;
                    let corners = [
                        [builder.world_x(x0), top, builder.world_z(z)],
                        [builder.world_x(x1), top, builder.world_z(z)],
                        [builder.world_x(x1), bottom, builder.world_z(z)],
                        [builder.world_x(x0), bottom, builder.world_z(z)],
                    ];
                    let uvs = [
                        builder.uv(x0, z_base + l as f32 + 0.5),
                        builder.uv(x1, z_base + l as f32 + 0.5),
                        builder.uv(x1, z_base + l as f32 + 0.5),
                        builder.uv(x0, z_base + l as f32 + 0.5),
                    ];
                    builder.emit(corners, uvs, VANILLA_CLOUD_SHADE_Z);
                }
            }
            if j <= 1 {
                for l in 0..8 {
                    let z = z_base + l as f32 + 1.0 - CLOUD_TOP_EPSILON;
                    let x0 = x_base;
                    let x1 = x_base + CLOUD_CELL_LOCAL_SIZE;
                    let corners = [
                        [builder.world_x(x0), top, builder.world_z(z)],
                        [builder.world_x(x1), top, builder.world_z(z)],
                        [builder.world_x(x1), bottom, builder.world_z(z)],
                        [builder.world_x(x0), bottom, builder.world_z(z)],
                    ];
                    let uvs = [
                        builder.uv(x0, z_base + l as f32 + 0.5),
                        builder.uv(x1, z_base + l as f32 + 0.5),
                        builder.uv(x1, z_base + l as f32 + 0.5),
                        builder.uv(x0, z_base + l as f32 + 0.5),
                    ];
                    builder.emit(corners, uvs, VANILLA_CLOUD_SHADE_Z);
                }
            }
        }
    }
    builder.written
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
        // Inside the deck band so both top and bottom faces emit.
        let quads = collect([8.0, 194.0, 24.0], VANILLA_CLOUD_HEIGHT, 0.0, true);
        assert_eq!(quads.len(), 1408, "full Fancy cloud mesh");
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
        assert!(shades.iter().all(|&present| present));
        // Below the deck: bottom + X/Z internal slices, no top (1344 quads).
        let below = collect([8.0, 64.0, 24.0], VANILLA_CLOUD_HEIGHT, 0.0, true);
        assert_eq!(below.len(), 1344);
        assert!(!below.iter().any(|q| (q.shade - VANILLA_CLOUD_SHADE_TOP).abs() < 1.0e-6));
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
        assert_eq!(a.len(), 4);
        assert_eq!(b.len(), 4);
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
        assert_eq!(fast.len(), 4);
        for quad in &fast {
            assert_eq!(quad.shade, VANILLA_CLOUD_SHADE_TOP);
            assert!(quad
                .corners
                .iter()
                .all(|corner| corner[1] == VANILLA_CLOUD_HEIGHT));
        }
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

    #[test]
    fn fancy_internal_slices_cover_vanilla_columns_and_top_inset() {
        let quads = collect([0.0, 194.0, 0.0], VANILLA_CLOUD_HEIGHT, 0.0, true);
        let x_slices = quads
            .iter()
            .filter(|q| (q.shade - VANILLA_CLOUD_SHADE_X).abs() < 1.0e-6)
            .count();
        let z_slices = quads
            .iter()
            .filter(|q| (q.shade - VANILLA_CLOUD_SHADE_Z).abs() < 1.0e-6)
            .count();
        assert_eq!(x_slices, 5 * 8 * 8 * 2);
        assert_eq!(z_slices, 5 * 8 * 8 * 2);
        let top = quads
            .iter()
            .find(|q| (q.shade - VANILLA_CLOUD_SHADE_TOP).abs() < 1.0e-6)
            .expect("top face");
        assert!(top
            .corners
            .iter()
            .all(|c| (c[1] - (VANILLA_CLOUD_HEIGHT + 4.0 - CLOUD_TOP_EPSILON)).abs() < 1.0e-6));
    }
}
