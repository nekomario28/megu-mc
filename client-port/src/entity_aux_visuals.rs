// SPDX-License-Identifier: LGPL-3.0-or-later
//! Entity auxiliary visuals: everything vanilla draws *around* an entity's own
//! model rather than as part of it.
//!
//! The first (and currently only) family here is the burning-body flame
//! billboard stack. `EntityRenderDispatcher.render` runs it before the entity's
//! own model:
//!
//! ```text
//! if (entity.displayFireAnimation())   // isOnFire() && !isFireImmune()
//!     this.renderFlame(pose, buffer, entity, cameraOrientation.rotateY(PI));
//! ```
//!
//! The owner of every number below is that method's bytecode (`gkh` offsets
//! 0-310 for `renderFlame` and 0-57 for `fireVertex`), so the geometry is a port
//! of an algorithm — the *content* it samples (`ModelBakery.FIRE_0`/`FIRE_1`
//! sprite names, the atlas cells they resolve to) travels in from the graphics
//! facts artifact and the block atlas, never from a table in this file.
//!
//! The flames are **not** part of the entity rig: vanilla emits them from the
//! dispatcher's pose stack, camera-facing (the body's own yaw is applied further
//! down the stack by the entity renderer), so they are world-space billboards
//! and their mesh cannot be cached against an entity pose.

use crate::vanilla_plus_3d::{ExtrudedMesh, ExtrudedQuad};

/// `fireVertex`'s `setLight(240)` — `LightTexture.pack(15, 0)`, i.e. block light
/// 15 and sky light 0, packed into the same byte-lane Megu's lit stream carries.
///
/// Vanilla hard-codes it: a flame quad is always fully torch-lit and never takes
/// the world's sky light, which is why a mob burning in an unlit cave still
/// throws bright flames.
pub const ENTITY_FLAME_LIGHT_WORD: u8 = 240;

/// The block light and sky light [`ENTITY_FLAME_LIGHT_WORD`] packs, for the
/// renderer's `(block, sky)` light lane.
pub const ENTITY_FLAME_LIGHT: (u8, u8) = (15, 0);

/// The two `ModelBakery` materials `renderFlame` alternates between, keyed the
/// way the graphics facts artifact emits its `model_materials` section
/// (`FIRE_0` -> `fire_0`). The sprite paths themselves are the jar's.
pub const ENTITY_FLAME_MATERIALS: [&str; 2] = ["fire_0", "fire_1"];

/// One block-atlas sprite cell: `[u0, v0, u_scale, v_scale]`, the same window
/// `atlas_rects` hands the shaders.
pub type SpriteCell = [f32; 4];

/// The camera basis a flame sheet faces, from `Camera.{right,up,forward}_vector`.
///
/// Vanilla multiplies the dispatcher pose by `cameraOrientation.rotateY(PI)`:
/// the sheet's local +X maps to `-right`, +Y to `up`, and +Z to `-back`
/// (i.e. `forward`, *into* the screen), which is why the stack sits behind the
/// body and only shows around its silhouette.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlameBillboard {
    pub right: [f32; 3],
    pub up: [f32; 3],
    pub forward: [f32; 3],
}

/// `renderFlame`'s ladder: `f = bbWidth * 1.4`, `f3 = bbHeight / f`, and one
/// 0.45-long step per sheet while `f3 > 0`.
fn flame_sheets(bb_width: f32, bb_height: f32) -> usize {
    let f = bb_width * 1.4;
    if !(f.is_finite() && f > 0.0) || !bb_height.is_finite() {
        return 0;
    }
    let mut remaining = bb_height / f;
    let mut sheets = 0usize;
    // A sheet always spans 1.4 units and the loop shrinks by 0.45, so this
    // cannot spin; the bound is the arithmetic limit, not a content budget.
    while remaining > 0.0 && sheets < 128 {
        remaining -= 0.45;
        sheets += 1;
    }
    sheets
}

/// Vanilla `EntityRenderDispatcher.renderFlame`'s geometry for one entity.
///
/// `origin` is the entity's feet position, `sprites` are the two `fire_0` /
/// `fire_1` atlas cells, and `billboard` is the frame's camera basis. Sheet `i`
/// is `0.5 * 0.9^i` wide half-extent, spans local `y` in
/// `[0.45 i, 1.4 + 0.45 i]`, and steps `0.03 i` toward the camera; the whole
/// stack is scaled by `bbWidth * 1.4` and pushed `0.3 - floor(f3) * 0.02` behind
/// the entity. UVs alternate between the two cells and swap U every other pair
/// of sheets (`(i / 2) % 2 != 0`), so the animation reads as rising flames
/// instead of a repeating strip.
pub fn entity_flame_quads(
    bb_width: f32,
    bb_height: f32,
    origin: [f32; 3],
    billboard: FlameBillboard,
    sprites: [SpriteCell; 2],
) -> ExtrudedMesh {
    let mut mesh = ExtrudedMesh::new();
    let sheets = flame_sheets(bb_width, bb_height);
    if sheets == 0
        || !origin.iter().all(|v| v.is_finite())
        || !billboard
            .right
            .iter()
            .chain(billboard.up.iter())
            .chain(billboard.forward.iter())
            .all(|v| v.is_finite())
        || !sprites.iter().flatten().all(|v| v.is_finite())
    {
        return mesh;
    }
    let scale = bb_width * 1.4;
    // `translate(0, 0, 0.3F - (float)((int)f3) * 0.02F)`: the pose stack
    // post-multiplies, so the offset is scaled by `f` with the rest of the
    // sheet and lands along the rotated +Z.
    let depth_offset = 0.3 - ((bb_height / scale) as i32) as f32 * 0.02;
    let mut half = 0.5f32;
    let mut y_base = 0.0f32;
    let mut depth = 0.0f32;
    for sheet in 0..sheets {
        let cell = sprites[sheet % 2];
        let [u0, v0, u_scale, v_scale] = cell;
        let (u_start, u_end) = if (sheet / 2) % 2 != 0 {
            (u0 + u_scale, u0)
        } else {
            (u0, u0 + u_scale)
        };
        let (v_top, v_bottom) = (v0, v0 + v_scale);
        let bottom = -y_base;
        let top = 1.4 - y_base;
        let local = [
            [-half, bottom, depth],
            [half, bottom, depth],
            [half, top, depth],
            [-half, top, depth],
        ];
        let positions = local.map(|[x, y, z]| {
            // world = origin + f * (rotateY(PI) then camera): -x * right,
            // +y * up, +(z + depthOffset) * forward.
            let along_right = -x * scale;
            let along_up = y * scale;
            let along_forward = (z + depth_offset) * scale;
            [
                origin[0]
                    + billboard.right[0] * along_right
                    + billboard.up[0] * along_up
                    + billboard.forward[0] * along_forward,
                origin[1]
                    + billboard.right[1] * along_right
                    + billboard.up[1] * along_up
                    + billboard.forward[1] * along_forward,
                origin[2]
                    + billboard.right[2] * along_right
                    + billboard.up[2] * along_up
                    + billboard.forward[2] * along_forward,
            ]
        });
        mesh.quads.push(ExtrudedQuad {
            positions,
            // `fireVertex`'s `setNormal(pose, 0, 1, 0)`, in world space: the
            // sheet has no winding to derive a normal from and vanilla fixes
            // this one anyway.
            normal: [0.0, 1.0, 0.0],
            uv: [
                [u_start, v_bottom],
                [u_end, v_bottom],
                [u_end, v_top],
                [u_start, v_top],
            ],
            tint_index: -1,
        });
        y_base -= 0.45;
        half *= 0.9;
        depth -= 0.03;
    }
    mesh
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A camera looking down `-Z` at yaw 0, the `Camera` basis convention.
    const FLAT: FlameBillboard = FlameBillboard {
        right: [1.0, 0.0, 0.0],
        up: [0.0, 1.0, 0.0],
        forward: [0.0, 0.0, -1.0],
    };

    fn cells() -> [SpriteCell; 2] {
        // Two distinct cells: an atlas cell is `[u0, v0, u_scale, v_scale]`.
        [[0.0, 0.25, 0.0625, 0.0625], [0.0625, 0.25, 0.0625, 0.0625]]
    }

    /// The audit's oracle row: a 0.6 x 1.8 player gives `f = 0.84`,
    /// `f3 = 2.1429`, a `0.26` depth offset and **five** sheets.
    #[test]
    fn a_player_gets_the_bytecode_sheet_ladder() {
        assert_eq!(flame_sheets(0.6, 1.8), 5);
        let mesh = entity_flame_quads(0.6, 1.8, [0.0; 3], FLAT, cells());
        assert_eq!(mesh.quad_count(), 5);
        let scale = 0.6 * 1.4;
        let depth_offset = 0.3 - 2.0 * 0.02;
        // Sheet 0: half extent 0.5, local y from 0 to 1.4, at the depth offset.
        // `rotateY(PI)` mirrors the sheet, so local -X lands on camera right.
        let quad = mesh.quads[0];
        assert!((quad.positions[0][0] - 0.5 * scale).abs() < 1e-5);
        assert!((quad.positions[0][1]).abs() < 1e-5);
        assert!((quad.positions[2][1] - 1.4 * scale).abs() < 1e-5);
        assert!((quad.positions[0][2] + depth_offset * scale).abs() < 1e-5);
        // Sheet 4 is the top of the stack: half extent 0.5 * 0.9^4, local y
        // from 1.8 to 3.2, one 0.03 step closer to the camera.
        let quad = mesh.quads[4];
        assert!((quad.positions[0][1] - 1.8 * scale).abs() < 1e-4);
        assert!((quad.positions[2][1] - 3.2 * scale).abs() < 1e-4);
        assert!((quad.positions[0][2] + (depth_offset - 0.12) * scale).abs() < 1e-4);
        let half = 0.5 * 0.9f32.powi(4);
        assert!((quad.positions[0][0] - half * scale).abs() < 1e-5);
    }

    /// `(i % 2)` picks the sheet, `(i / 2) % 2` swaps U, and V always runs from
    /// the cell's top to its bottom so the flames are upright.
    #[test]
    fn sprites_alternate_and_swap_u_every_other_pair() {
        let [first, second] = cells();
        let mesh = entity_flame_quads(0.6, 1.8, [0.0; 3], FLAT, [first, second]);
        let uv = |sheet: usize| mesh.quads[sheet].uv;
        assert_eq!(uv(0)[0][0], first[0]);
        assert_eq!(uv(1)[0][0], second[0]);
        // Sheets 2 and 3 are the mirrored pair.
        assert_eq!(uv(2)[0][0], first[0] + first[2]);
        assert_eq!(uv(3)[0][0], second[0] + second[2]);
        // Sheets 4 and 5 (the ladder restarts) are unmirrored again.
        let tall = entity_flame_quads(1.0, 4.0, [0.0; 3], FLAT, [first, second]);
        assert!(tall.quad_count() >= 6);
        assert_eq!(tall.quads[4].uv[0][0], first[0]);
        assert_eq!(tall.quads[5].uv[0][0], second[0]);
        for sheet in 0..mesh.quad_count() {
            assert_eq!(mesh.quads[sheet].uv[0][1], 0.3125);
            assert!(mesh.quads[sheet].uv[2][1] < mesh.quads[sheet].uv[0][1]);
        }
    }

    /// The stack sits *behind* the body along `forward`, so the model draws over
    /// it and only the silhouette edges and the top stay visible.
    #[test]
    fn sheets_sit_behind_the_camera_facing_body() {
        let origin = [8.0, 64.0, -3.0];
        let mesh = entity_flame_quads(0.6, 1.8, origin, FLAT, cells());
        for quad in &mesh.quads {
            for position in quad.positions {
                // `forward` is -Z here, so "behind the entity" is a *smaller* z.
                assert!(
                    position[2] < origin[2],
                    "{position:?} is in front of the entity at {origin:?}"
                );
                assert_eq!(quad.normal, [0.0, 1.0, 0.0]);
            }
        }
    }

    /// A camera yaw rotates the sheet with it: the billboard spans the camera's
    /// right axis, never a world axis.
    #[test]
    fn the_sheet_follows_the_camera_basis() {
        // Yaw 90 degrees: `Camera` puts right on +Z and forward on -X.
        let billboard = FlameBillboard {
            right: [0.0, 0.0, 1.0],
            up: [0.0, 1.0, 0.0],
            forward: [-1.0, 0.0, 0.0],
        };
        let mesh = entity_flame_quads(0.6, 1.8, [0.0; 3], billboard, cells());
        let quad = mesh.quads[0];
        // The mirrored local -X now runs along camera right (+Z)…
        assert!(quad.positions[0][2] > 0.0);
        // …and the sheet is pushed back along `forward` (-X).
        assert!(quad.positions[0][0] < 0.0);
        let width = quad.positions[1][2] - quad.positions[0][2];
        assert!((width.abs() - 0.84).abs() < 1e-5);
    }

    #[test]
    fn degenerate_entities_emit_nothing() {
        assert!(entity_flame_quads(0.0, 1.8, [0.0; 3], FLAT, cells())
            .quads
            .is_empty());
        assert!(entity_flame_quads(0.6, 0.0, [0.0; 3], FLAT, cells())
            .quads
            .is_empty());
        assert!(entity_flame_quads(f32::NAN, 1.8, [0.0; 3], FLAT, cells())
            .quads
            .is_empty());
        assert!(
            entity_flame_quads(0.6, 1.8, [f32::INFINITY; 3], FLAT, cells())
                .quads
                .is_empty()
        );
    }
}
