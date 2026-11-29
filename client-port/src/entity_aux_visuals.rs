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

// ---------------------------------------------------------------------------
// Entity shadows — `EntityRenderDispatcher.renderShadow` (gkh) port.
//
// Vanilla owner: `EntityRenderDispatcher.render`'s shadow gate
// (`options.entityShadows && renderShadows && !entity.isInvisible()`,
// `shadowRadius > 0`, `(1 - dist²/256) * shadowOpacity > 0`) then
// `renderShadow(pose, buffers, entity, opacity, tickDelta, level, radius)`
// which scans the block cells under the entity and emits one quad per
// full-cube, lit-enough cell through `renderShadowPart`/`shadowVertex`.
// The yarn-mapped 1.21.1 source pins every constant below; the obf bytecode
// (`gkh` `a(fbi,gez,bsr,FF,Ldcz,F)` offsets 0-268, inner
// `a(fbi$a,fbm,duy,dcz,jd,DDDFF)` offsets 0-376, `shadowVertex` offsets
// 0-57) was cross-checked against it.
// ---------------------------------------------------------------------------

/// `EntityRenderDispatcher.MAX_SHADOW_RADIUS` (`gkh.f`) — the scan radius is
/// clamped to this before the block walk begins.
pub const ENTITY_SHADOW_MAX_RADIUS: f32 = 32.0;

/// `render()`'s distance falloff denominator: opacity scales by
/// `1 - squaredDistance / 256`.
pub const ENTITY_SHADOW_DISTANCE_FADE_SQR: f64 = 256.0;

/// Height-lift applied to every emitted shadow quad. Vanilla's
/// `entity_shadow` render type carries `VIEW_OFFSET_Z_LAYERING`, a view-space
/// depth bias that keeps the coplanar floor quad from z-fighting; Megu's lit
/// entity/BER stream has no polygon-offset lane, so the port lifts the quad
/// by the same sub-voxel amount (1/64 block) in world space instead.
pub const ENTITY_SHADOW_SURFACE_LIFT: f64 = 0.015625;

/// `shadow.png`'s kernel, measured from the jar asset: alpha is 255 out to a
/// texel radius of ~29.7/64 and fades linearly to 0 at ~31.2/64 — a hard disc
/// with a ~2-texel rim, not a smooth gradient. UV space is `[0,1]` across the
/// entity's `±radius` shadow window, so the rim sits at `0.464..0.487` of the
/// half-extent.
const SHADOW_KERNEL_FADE_START: f32 = 0.464;
const SHADOW_KERNEL_FADE_END: f32 = 0.487;

/// Sub-samples per cell edge when integrating the kernel over a cell: the
/// emitted quad carries one alpha, so the coverage estimate stands in for
/// vanilla's per-pixel texture fetch.
const SHADOW_KERNEL_SUBDIVISIONS: usize = 8;

/// `render()`'s shadow gate arithmetic: `(1 - dist²/256) * shadowOpacity`,
/// `<= 0` meaning vanilla draws nothing. `shadow_opacity` is the renderer's
/// `shadowOpacity` field (`gki.f`, `1.0` for every vanilla renderer).
pub fn entity_shadow_opacity(distance_sqr: f64, shadow_opacity: f32) -> f32 {
    ((1.0 - distance_sqr / ENTITY_SHADOW_DISTANCE_FADE_SQR) * f64::from(shadow_opacity)) as f32
}

/// `renderShadow`'s scan window: the lerped entity position, the clamped
/// radius, the per-Y opacity falloff range, and the inclusive `BlockPos`
/// bounds vanilla walks (`x/z: floor(c ± radius)`, `y: floor(cy - yRange) ..=
/// floor(cy)` where `yRange = min(opacity / 0.5, radius)`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntityShadowScan {
    /// Lerp(tickDelta, lastRender, current) entity position — the `(d, e, f)`
    /// vanilla subtracts from every block corner for UVs and the height term.
    pub pos: [f64; 3],
    /// `min(shadowRadius * entityScale, MAX_SHADOW_RADIUS)`.
    pub radius: f32,
    /// The `render()` opacity (`(1 - dist²/256) * shadowOpacity`), `> 0`.
    pub opacity: f32,
    /// Inclusive cell bounds `[min, max]` per axis (x, y, z).
    pub min: [i32; 3],
    pub max: [i32; 3],
}

/// `renderShadow`'s entry arithmetic. `entity_pos` is the lerped render
/// position; `camera_pos` the frame eye. Returns `None` when vanilla's gate
/// fails (`opacity <= 0`, non-positive/non-finite radius or position).
pub fn entity_shadow_scan(
    entity_pos: [f64; 3],
    camera_pos: [f64; 3],
    shadow_radius: f32,
    shadow_opacity: f32,
) -> Option<EntityShadowScan> {
    if !entity_pos.iter().all(|v| v.is_finite())
        || !camera_pos.iter().all(|v| v.is_finite())
        || !shadow_radius.is_finite()
        || shadow_radius <= 0.0
        || !shadow_opacity.is_finite()
    {
        return None;
    }
    let dx = entity_pos[0] - camera_pos[0];
    let dy = entity_pos[1] - camera_pos[1];
    let dz = entity_pos[2] - camera_pos[2];
    let opacity = entity_shadow_opacity(dx * dx + dy * dy + dz * dz, shadow_opacity);
    if !(opacity > 0.0) {
        return None;
    }
    let radius = shadow_radius.min(ENTITY_SHADOW_MAX_RADIUS);
    // `SHADOW_POWER_FALLOFF_Y`: `min(opacity / 0.5, radius)` bounds how far
    // below the feet the scan reaches — a weak/distant shadow only paints the
    // first block or two under the entity.
    let y_range = (opacity / 0.5).min(radius);
    let floor = |v: f64| v.floor() as i32;
    Some(EntityShadowScan {
        pos: entity_pos,
        radius,
        opacity,
        min: [
            floor(entity_pos[0] - f64::from(radius)),
            floor(entity_pos[1] - f64::from(y_range)),
            floor(entity_pos[2] - f64::from(radius)),
        ],
        max: [
            floor(entity_pos[0] + f64::from(radius)),
            floor(entity_pos[1]),
            floor(entity_pos[2] + f64::from(radius)),
        ],
    })
}

/// `renderShadowPart`'s alpha before the kernel: the caller folds in the
/// `shadow.png` coverage. `opacity` is the scan opacity, `entity_y` the lerped
/// entity Y, `scan_y` the cell's Y, `brightness` the
/// `LightTexture.getBrightness(dimension, rawLight)` factor. Vanilla skips
/// the cell when the result is negative and clamps it to `1.0`.
pub fn entity_shadow_part_alpha(
    opacity: f32,
    entity_y: f64,
    scan_y: i32,
    brightness: f32,
) -> f32 {
    // `h = opacity - (entityY - scanY) * 0.5`, then `g = h * 0.5 * brightness`.
    let falloff = opacity - (entity_y - f64::from(scan_y)) as f32 * 0.5;
    falloff * 0.5 * brightness
}

/// The `shadow.png` kernel at shadow-space coordinates `u`, `v` (`0.5` is the
/// entity centre, `0`/`1` the `±radius` window edge): `1` inside the disc,
/// linear to `0` across the measured rim, `0` outside.
pub fn entity_shadow_kernel(u: f32, v: f32) -> f32 {
    let dx = u - 0.5;
    let dy = v - 0.5;
    let r = (dx * dx + dy * dy).sqrt();
    if r <= SHADOW_KERNEL_FADE_START {
        1.0
    } else if r >= SHADOW_KERNEL_FADE_END {
        0.0
    } else {
        (SHADOW_KERNEL_FADE_END - r) / (SHADOW_KERNEL_FADE_END - SHADOW_KERNEL_FADE_START)
    }
}

/// Kernel coverage of the unit XZ cell `[cell_x, cell_x+1] x [cell_z,
/// cell_z+1]` — the mean of [`SHADOW_KERNEL_SUBDIVISIONS`]² samples, standing
/// in for vanilla's per-pixel `shadow.png` fetch on the emitted quad.
fn entity_shadow_cell_coverage(scan: &EntityShadowScan, cell_x: i32, cell_z: i32) -> f32 {
    let inv_diameter = 1.0 / (2.0 * scan.radius);
    let mut acc = 0.0f32;
    let n = SHADOW_KERNEL_SUBDIVISIONS as f32;
    for sy in 0..SHADOW_KERNEL_SUBDIVISIONS {
        for sx in 0..SHADOW_KERNEL_SUBDIVISIONS {
            let wx = cell_x as f64 + (sx as f64 + 0.5) / n as f64;
            let wz = cell_z as f64 + (sy as f64 + 0.5) / n as f64;
            // `shadowVertex` UVs: `u = -relX / (2·radius) + 0.5`, same for Z→V.
            let u = 0.5 - ((wx - scan.pos[0]) as f32) * inv_diameter;
            let v = 0.5 - ((wz - scan.pos[2]) as f32) * inv_diameter;
            acc += entity_shadow_kernel(u, v);
        }
    }
    acc / (n * n)
}

/// sRGB encode for the packed-RGB `tint_index` lane: `entity_quad_tint`
/// decodes the `0xRRGGBB` word as sRGB bytes back to linear, so the byte must
/// carry `linear_to_srgb(1 - darkness)` to land the wanted linear tint.
fn shadow_tint_index(darkness: f32) -> i32 {
    // `entity_quad_tint`'s packed-RGB flag pair (`renderer.rs`).
    const PACKED_RGB_FLAGS: u32 = 0x0100_0000 | (1 << 30);
    let linear = (1.0 - darkness.clamp(0.0, 1.0)).clamp(0.0, 1.0);
    let srgb = if linear <= 0.003_130_8 {
        linear * 12.92
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    };
    let byte = (srgb.clamp(0.0, 1.0) * 255.0).round() as u32;
    (PACKED_RGB_FLAGS | (byte << 16) | (byte << 8) | byte) as i32
}

/// One accepted scan cell -> the world-space top-face quad vanilla emits for
/// it. `cell` is the scan `BlockPos` `(x, y, z)`; the caller has already
/// verified the block *below* (`y - 1`) is full-cube, non-invisible and lit
/// brighter than 3, and passes the `getBrightness` factor. Returns `None`
/// when the height falloff or the kernel coverage leaves nothing to draw.
///
/// Vanilla draws the quad at `pos.y + outlineShape.minY`; every state that
/// passes the `isFullCube` gate has a unit collision box and a unit outline,
/// so the surface is the cell's top face — lifted by
/// [`ENTITY_SHADOW_SURFACE_LIFT`] for the view-offset equivalent.
pub fn entity_shadow_cell_quad(
    scan: &EntityShadowScan,
    cell: [i32; 3],
    brightness: f32,
) -> Option<ExtrudedQuad> {
    let alpha = entity_shadow_part_alpha(scan.opacity, scan.pos[1], cell[1], brightness);
    if !(alpha >= 0.0) {
        return None;
    }
    let alpha = alpha.min(1.0);
    let coverage = entity_shadow_cell_coverage(scan, cell[0], cell[2]);
    let darkness = coverage * alpha;
    if darkness <= 0.0 {
        return None;
    }
    let (min_x, max_x) = (f64::from(cell[0]), f64::from(cell[0]) + 1.0);
    let (min_z, max_z) = (f64::from(cell[2]), f64::from(cell[2]) + 1.0);
    let y = cell[1] as f64 + ENTITY_SHADOW_SURFACE_LIFT;
    let positions = [
        [min_x as f32, y as f32, min_z as f32],
        [min_x as f32, y as f32, max_z as f32],
        [max_x as f32, y as f32, max_z as f32],
        [max_x as f32, y as f32, min_z as f32],
    ];
    if !positions.iter().flatten().all(|v| v.is_finite()) {
        return None;
    }
    // `shadowVertex` UVs in shadow space (`u` from X, `v` from Z, entity-centred).
    let inv_diameter = 1.0 / (2.0 * scan.radius);
    let u_at = |wx: f64| 0.5 - ((wx - scan.pos[0]) as f32) * inv_diameter;
    let v_at = |wz: f64| 0.5 - ((wz - scan.pos[2]) as f32) * inv_diameter;
    let uv = [
        [u_at(min_x), v_at(min_z)],
        [u_at(min_x), v_at(max_z)],
        [u_at(max_x), v_at(max_z)],
        [u_at(max_x), v_at(min_z)],
    ];
    Some(ExtrudedQuad {
        positions,
        normal: [0.0, 1.0, 0.0],
        uv,
        tint_index: shadow_tint_index(darkness),
    })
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

    // -- Entity shadows (`EntityRenderDispatcher.renderShadow`, gkh) ----------

    fn scan_at(entity_pos: [f64; 3], camera_pos: [f64; 3], radius: f32) -> EntityShadowScan {
        entity_shadow_scan(entity_pos, camera_pos, radius, 1.0).expect("gate should pass")
    }

    /// `render()`'s gate: opacity is `(1 - dist²/256) * shadowOpacity` and the
    /// scan dies at 16 blocks (dist² = 256) even for a huge radius.
    #[test]
    fn shadow_opacity_fades_to_zero_at_sixteen_blocks() {
        assert_eq!(entity_shadow_opacity(0.0, 1.0), 1.0);
        assert!((entity_shadow_opacity(64.0, 1.0) - 0.75).abs() < 1e-6);
        assert_eq!(entity_shadow_opacity(256.0, 1.0), 0.0);
        assert!(entity_shadow_opacity(300.0, 1.0) < 0.0);
        let near = scan_at([0.5, 64.0, 0.5], [0.5, 64.0, 16.4], 0.5);
        assert!(near.opacity > 0.0);
        assert!(entity_shadow_scan([0.5, 64.0, 0.5], [0.5, 64.0, 17.0], 0.5, 1.0).is_none());
    }

    /// `min(opacity / 0.5, radius)` bounds the downward scan: full opacity
    /// reaches `radius` deep, a faint shadow only the first cell or two.
    #[test]
    fn scan_bounds_follow_the_bytecode_ladders() {
        let scan = scan_at([10.5, 64.0, -3.25], [10.5, 64.0, -3.25], 0.5);
        assert_eq!(scan.radius, 0.5);
        // x/z: floor(c ± radius); y: floor(cy - min(opacity/0.5, radius)) ..= floor(cy).
        assert_eq!(scan.min, [10, 63, -4]);
        assert_eq!(scan.max, [11, 64, -3]);
        // Radius clamps at MAX_SHADOW_RADIUS (32).
        let huge = scan_at([0.0; 3], [0.0; 3], 64.0);
        assert_eq!(huge.radius, ENTITY_SHADOW_MAX_RADIUS);
        assert_eq!(huge.min[0], -32);
        assert_eq!(huge.max[0], 32);
    }

    /// `renderShadowPart`: `h = opacity - (entityY - scanY) * 0.5`,
    /// `g = h * 0.5 * brightness`, skipped below zero, clamped at one.
    #[test]
    fn part_alpha_follows_the_height_falloff() {
        // Entity feet at y=64.0, scan cell y=64: h = opacity.
        let g = entity_shadow_part_alpha(1.0, 64.0, 64, 1.0);
        assert!((g - 0.5).abs() < 1e-6);
        // One block below: h = 1.0 - 1.0*0.5 = 0.5 -> g = 0.25.
        let g = entity_shadow_part_alpha(1.0, 64.0, 63, 1.0);
        assert!((g - 0.25).abs() < 1e-6);
        // Three blocks below at full opacity is already negative -> skipped.
        assert!(entity_shadow_part_alpha(1.0, 64.0, 61, 1.0) < 0.0);
        // Brightness scales linearly (lightmap factor).
        assert!((entity_shadow_part_alpha(1.0, 64.0, 64, 0.5) - 0.25).abs() < 1e-6);
    }

    /// `shadow.png` is a hard disc with a thin rim: full alpha out to
    /// ~0.464 of the half-window, zero past ~0.487.
    #[test]
    fn kernel_is_a_disc_with_a_measured_rim() {
        assert_eq!(entity_shadow_kernel(0.5, 0.5), 1.0);
        assert_eq!(entity_shadow_kernel(0.5 - 0.4, 0.5), 1.0);
        assert_eq!(entity_shadow_kernel(0.0, 0.5), 0.0);
        assert_eq!(entity_shadow_kernel(1.0, 0.5), 0.0);
        let rim = entity_shadow_kernel(0.5 - 0.475, 0.5);
        assert!(rim > 0.0 && rim < 1.0);
    }

    /// A cell under the entity centre emits a lifted top-face quad whose UVs
    /// span the entity-centred shadow window; edge cells outside the kernel
    /// emit nothing.
    #[test]
    fn cell_quad_covers_the_kernel_window() {
        let scan = scan_at([0.5, 64.0, 0.5], [0.5, 64.0, 0.5], 0.5);
        let centre = entity_shadow_cell_quad(&scan, [0, 64, 0], 1.0).expect("centre cell");
        assert_eq!(centre.normal, [0.0, 1.0, 0.0]);
        // Top face of cell (0,64,0), lifted off the coplanar floor.
        assert!((centre.positions[0][1] - (64.0 + ENTITY_SHADOW_SURFACE_LIFT) as f32).abs() < 1e-6);
        // tint_index packs the packed-RGB flags so `entity_quad_tint` resolves.
        let packed = centre.tint_index as u32;
        assert_eq!(packed & 0x0100_0000, 0x0100_0000);
        assert_eq!(packed & (1 << 30), 1 << 30);
        // A cell two blocks away is outside a radius-0.5 kernel entirely.
        assert!(entity_shadow_cell_quad(&scan, [3, 64, 0], 1.0).is_none());
        // Negative height falloff kills the quad even under the centre.
        let high = scan_at([0.5, 70.0, 0.5], [0.5, 70.0, 0.5], 0.5);
        // scan_y 64 is 6 below feet: h = 1 - 3 = -2 -> g < 0.
        assert!(entity_shadow_cell_quad(&high, [0, 64, 0], 1.0).is_none());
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
