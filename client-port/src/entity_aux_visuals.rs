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
/// `shadowOpacity` field — `EntityRenderer.f`, which is **not** `1.0`
/// everywhere: the base ctor stores `1.0F`, while `ItemEntityRenderer`
/// (`glf.<init>` offsets 20-29) and `ExperienceOrbRenderer` (`gkn.<init>`
/// offsets 5-14) both overwrite it with `0.75F` next to a `0.15F` shadow
/// radius. A dropped item or an XP orb therefore casts a quarter weaker shadow
/// than a mob of the same radius.
///
/// Debt: the fact has no data path yet. `entity_shadow_radii` in
/// `assets/vanilla_world_facts_1211.json` carries the radius per renderer but
/// not the opacity, so a consumer that hard-codes `1.0` (the staging loop
/// today) overstates exactly those two renderers. The extractor
/// (`tools/vanilla_world_facts.py`) owes an `opacity` field beside `radius`;
/// until it lands, this parameter is the only honest seam and callers must
/// thread the renderer's own value through it rather than assume `1.0`.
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
    // NaN reaches here from a degenerate distance; `!(opacity > 0.0)` used to
    // swallow it, so name both halves of that gate.
    if opacity.is_nan() || opacity <= 0.0 {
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
pub fn entity_shadow_part_alpha(opacity: f32, entity_y: f64, scan_y: i32, brightness: f32) -> f32 {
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
    if alpha.is_nan() || alpha < 0.0 {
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

/// Sub-quads per cell edge in [`entity_shadow_cell_quads`]: the resolution at
/// which a boundary cell reproduces vanilla's per-texel disc.
///
/// Vanilla fetches `misc/shadow.png` once per vertex and lets the hardware
/// interpolate, so the disc's outline is resolved to 1/64 of the entity's
/// `±radius` window. One Megu quad carries a single `tint_index`, so the shape
/// only exists if the cell is subdivided; `4` gives 16 samples per cell, which
/// is the same order as the sheet's own 1-texel rim at the small radii players
/// actually see (`shadow.png`'s fade band is `0.464..0.487` of the half-extent,
/// i.e. ~1.5 texels, so a finer grid would not add information).
pub const SHADOW_DISC_SUBDIVISIONS: usize = 4;

/// Cell coverage above which the whole cell is inside the full-alpha disc and
/// one quad reproduces the kernel exactly — the cheap path that keeps a
/// large-radius entity from emitting `16 × cells` quads.
const SHADOW_CELL_UNIFORM_COVERAGE: f32 = 0.999;

/// `renderShadowPart`'s cell, resolved to the `shadow.png` disc.
///
/// Vanilla emits **one** quad per accepted cell and lets the texture's alpha do
/// the shaping: `renderShadowPart` computes a single `f` for the cell and
/// `shadowVertex` writes `(uv, alpha)` per corner, with the UVs spanning the
/// cell's window of the disc. Megu's lit stream carries no per-texel alpha, so
/// folding the disc into one `tint_index` turned a round shadow into a
/// uniformly dark square of the same mean value.
///
/// This function resolves the shape instead: a cell the disc covers completely
/// still emits its single quad, and a cell the disc only clips is subdivided
/// [`SHADOW_DISC_SUBDIVISIONS`]² and each sub-quad carries its own kernel
/// sample. `entity_shadow_cell_quad` stays the single-quad form for callers that
/// cannot afford the extra geometry.
pub fn entity_shadow_cell_quads(
    scan: &EntityShadowScan,
    cell: [i32; 3],
    brightness: f32,
) -> Vec<ExtrudedQuad> {
    let alpha = entity_shadow_part_alpha(scan.opacity, scan.pos[1], cell[1], brightness);
    if alpha.is_nan() || alpha <= 0.0 {
        return Vec::new();
    }
    let alpha = alpha.min(1.0);
    let coverage = entity_shadow_cell_coverage(scan, cell[0], cell[2]);
    if coverage >= SHADOW_CELL_UNIFORM_COVERAGE {
        return entity_shadow_cell_quad(scan, cell, brightness)
            .into_iter()
            .collect();
    }
    if coverage * alpha <= 0.0 {
        return Vec::new();
    }
    let n = SHADOW_DISC_SUBDIVISIONS;
    let step = 1.0 / n as f32;
    let inv_diameter = 1.0 / (2.0 * scan.radius);
    let y = cell[1] as f32 + ENTITY_SHADOW_SURFACE_LIFT as f32;
    let mut quads = Vec::new();
    for row in 0..n {
        for column in 0..n {
            let x0 = cell[0] as f32 + column as f32 * step;
            let z0 = cell[2] as f32 + row as f32 * step;
            let (x1, z1) = (x0 + step, z0 + step);
            // The sub-cell centre is the kernel sample: vanilla interpolates
            // the same way between the sheet's texels.
            let u = 0.5 - ((x0 + x1) * 0.5 - scan.pos[0] as f32) * inv_diameter;
            let v = 0.5 - ((z0 + z1) * 0.5 - scan.pos[2] as f32) * inv_diameter;
            let darkness = entity_shadow_kernel(u, v) * alpha;
            if darkness <= 0.0 {
                continue;
            }
            let positions = [
                [x0, y, z0],
                [x0, y, z1],
                [x1, y, z1],
                [x1, y, z0],
            ];
            if !positions.iter().flatten().all(|value| value.is_finite()) {
                continue;
            }
            let uv = [
                [0.5 - (x0 - scan.pos[0] as f32) * inv_diameter, 0.5 - (z0 - scan.pos[2] as f32) * inv_diameter],
                [0.5 - (x0 - scan.pos[0] as f32) * inv_diameter, 0.5 - (z1 - scan.pos[2] as f32) * inv_diameter],
                [0.5 - (x1 - scan.pos[0] as f32) * inv_diameter, 0.5 - (z1 - scan.pos[2] as f32) * inv_diameter],
                [0.5 - (x1 - scan.pos[0] as f32) * inv_diameter, 0.5 - (z0 - scan.pos[2] as f32) * inv_diameter],
            ];
            quads.push(ExtrudedQuad {
                positions,
                normal: [0.0, 1.0, 0.0],
                uv,
                tint_index: shadow_tint_index(darkness),
            });
        }
    }
    quads
}

/// Vertex format for the auxiliary renderers that need more than
/// [`ExtrudedQuad`] carries: lightning bolt and end-crystal beam vertices keep
/// vanilla's per-corner colour, UV and packed light instead of collapsing them
/// into one tint word.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntityAuxVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    /// Linear RGBA vertex colour (`setColor` floats).
    pub color: [f32; 4],
    /// `LightTexture.pack` word, or the renderer's fixed light override.
    pub light: u32,
}

/// One auxiliary quad in vanilla `BufferBuilder.addVertex` order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntityAuxQuad {
    pub vertices: [EntityAuxVertex; 4],
}

/// `java.util.Random` / vanilla `RandomSource` (`ayw`) — the 48-bit LCG every
/// seeded vanilla particle/entity renderer uses.
#[derive(Clone, Debug, PartialEq, Eq)]
struct VanillaRandom {
    seed: u64,
}

impl VanillaRandom {
    const MULTIPLIER: u64 = 0x5DEECE66D;
    const ADDEND: u64 = 0xB;
    const MASK: u64 = (1 << 48) - 1;

    fn new(seed: u64) -> Self {
        Self {
            seed: (seed ^ Self::MULTIPLIER) & Self::MASK,
        }
    }

    fn next_bits(&mut self, bits: u32) -> u32 {
        self.seed = self
            .seed
            .wrapping_mul(Self::MULTIPLIER)
            .wrapping_add(Self::ADDEND)
            & Self::MASK;
        (self.seed >> (48 - bits)) as u32
    }

    /// `Random.nextInt(bound)` for the positive bounds vanilla uses here.
    fn next_int(&mut self, bound: i32) -> i32 {
        debug_assert!(bound > 0);
        let bound = bound as u32;
        if bound & bound.wrapping_sub(1) == 0 {
            return ((bound as u64 * self.next_bits(31) as u64) >> 31) as i32;
        }
        loop {
            let bits = self.next_bits(31);
            let value = (bits % bound) as i32;
            let bits = bits as i32;
            if bits.wrapping_sub(value).wrapping_add(bound as i32 - 1) >= 0 {
                return value;
            }
        }
    }
}

fn aux_vertex(
    position: [f32; 3],
    normal: [f32; 3],
    uv: [f32; 2],
    color: [f32; 4],
    light: u32,
) -> EntityAuxVertex {
    EntityAuxVertex {
        position,
        normal,
        uv,
        color,
        light,
    }
}

fn aux_quad(
    positions: [[f32; 3]; 4],
    normal: [f32; 3],
    uvs: [[f32; 2]; 4],
    color: [f32; 4],
    light: u32,
) -> EntityAuxQuad {
    EntityAuxQuad {
        vertices: [
            aux_vertex(positions[0], normal, uvs[0], color, light),
            aux_vertex(positions[1], normal, uvs[1], color, light),
            aux_vertex(positions[2], normal, uvs[2], color, light),
            aux_vertex(positions[3], normal, uvs[3], color, light),
        ],
    }
}

fn vec_add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn vec_scale(a: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

fn vec_dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn vec_cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn vec_normalize_or(a: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let length = vec_dot(a, a).sqrt();
    if length > 1e-12 {
        vec_scale(a, 1.0 / length)
    } else {
        fallback
    }
}

type Mat3 = [[f32; 3]; 3];

fn mat3_mul(a: Mat3, b: Mat3) -> Mat3 {
    let mut out = [[0.0; 3]; 3];
    for row in 0..3 {
        for col in 0..3 {
            out[row][col] = a[row][0] * b[0][col] + a[row][1] * b[1][col] + a[row][2] * b[2][col];
        }
    }
    out
}

fn mat3_vec(m: Mat3, v: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

/// Rodrigues rotation for a unit axis, matching `Axis.{XP,YP}.rotation`.
fn axis_rotation(axis: [f32; 3], angle: f32) -> Mat3 {
    let (x, y, z) = (axis[0], axis[1], axis[2]);
    let (s, c) = angle.sin_cos();
    let t = 1.0 - c;
    [
        [t * x * x + c, t * x * y - s * z, t * x * z + s * y],
        [t * x * y + s * z, t * y * y + c, t * y * z - s * x],
        [t * x * z - s * y, t * y * z + s * x, t * z * z + c],
    ]
}

/// `LightningBoltRenderer` (`glj`) constants from `glj.a(LightningBolt, ...)`.
pub const LIGHTNING_BOLT_SEGMENTS: usize = 8;
pub const LIGHTNING_BOLT_SEGMENT_HEIGHT: f32 = 16.0;
pub const LIGHTNING_BOLT_LAYERS: usize = 4;
pub const LIGHTNING_BOLT_BRANCHES: usize = 3;
/// `RenderType.lightning()` is `POSITION_COLOR` with no light sampling; vanilla
/// relies on the additive unlit shader path, so the packed word is fullbright.
pub const LIGHTNING_BOLT_LIGHT: u32 = crate::firework_particles::VANILLA_PARTICLE_FULL_BRIGHT_LIGHT;
const LIGHTNING_BOLT_COLOR: [f32; 4] = [0.45, 0.45, 0.5, 0.3];

/// One `glj` bolt segment: the live spine offset `(x, z)`, the previous one
/// `(old_x, old_z)` the top ring follows, the segment index, the two ring
/// widths, and the four corner-sign flags vanilla passes per quad.
struct BoltSegment {
    origin: [f32; 3],
    x: f32,
    z: f32,
    old_x: f32,
    old_z: f32,
    segment: i32,
    width_bottom: f32,
    width_top: f32,
    corners: [bool; 4],
}

fn lightning_bolt_quad(mesh: &mut Vec<EntityAuxQuad>, bolt: &BoltSegment) {
    let [flag_a, flag_b, flag_c, flag_d] = bolt.corners;
    let origin = bolt.origin;
    let (x, z) = (bolt.x, bolt.z);
    let (old_x, old_z) = (bolt.old_x, bolt.old_z);
    let (width_bottom, width_top) = (bolt.width_bottom, bolt.width_top);
    let sign = |flag: bool, width: f32| if flag { width } else { -width };
    let y0 = bolt.segment as f32 * LIGHTNING_BOLT_SEGMENT_HEIGHT;
    let y1 = y0 + LIGHTNING_BOLT_SEGMENT_HEIGHT;
    let positions = [
        vec_add(
            origin,
            [
                x + sign(flag_a, width_bottom),
                y0,
                z + sign(flag_b, width_bottom),
            ],
        ),
        vec_add(
            origin,
            [
                old_x + sign(flag_a, width_top),
                y1,
                old_z + sign(flag_b, width_top),
            ],
        ),
        vec_add(
            origin,
            [
                old_x + sign(flag_c, width_top),
                y1,
                old_z + sign(flag_d, width_top),
            ],
        ),
        vec_add(
            origin,
            [
                x + sign(flag_c, width_bottom),
                y0,
                z + sign(flag_d, width_bottom),
            ],
        ),
    ];
    let normal = vec_normalize_or(
        vec_cross(
            [
                positions[1][0] - positions[0][0],
                positions[1][1] - positions[0][1],
                positions[1][2] - positions[0][2],
            ],
            [
                positions[2][0] - positions[0][0],
                positions[2][1] - positions[0][1],
                positions[2][2] - positions[0][2],
            ],
        ),
        [0.0, 0.0, 1.0],
    );
    mesh.push(aux_quad(
        positions,
        normal,
        [[0.0, 0.0]; 4],
        LIGHTNING_BOLT_COLOR,
        LIGHTNING_BOLT_LIGHT,
    ));
}

/// `LightningBoltRenderer.render` (`glj.a(LightningBolt, ...)`) geometry.
///
/// Vanilla seeds a fresh `RandomSource` for the 8-segment spine and then once
/// per translucent layer, walks X/Z by `nextInt(11) - 5` (or `nextInt(31) - 15`
/// on the two sub-bolts), and emits four corner-flagged quads per segment.
/// The returned quads are in world space at `origin` (the bolt entity's
/// position), with the same RGBA `(0.45, 0.45, 0.5, 0.3)` on every vertex.
pub fn lightning_bolt_quads(seed: u64, origin: [f32; 3]) -> Vec<EntityAuxQuad> {
    let mut quads = Vec::with_capacity(LIGHTNING_BOLT_LAYERS * 56);
    lightning_bolt_quads_into(seed, origin, &mut quads);
    quads
}

/// Append form of [`lightning_bolt_quads`] for per-frame staging lanes
/// that retain their quad buffer across frames — the windowed fx lane
/// clears and refills one scratch `Vec` instead of allocating a fresh
/// bolt buffer per entity per frame.
pub fn lightning_bolt_quads_into(seed: u64, origin: [f32; 3], quads: &mut Vec<EntityAuxQuad>) {
    let mut spine_x = [0.0f32; LIGHTNING_BOLT_SEGMENTS];
    let mut spine_z = [0.0f32; LIGHTNING_BOLT_SEGMENTS];
    let mut random = VanillaRandom::new(seed);
    let mut fx = 0.0f32;
    let mut fz = 0.0f32;
    for index in (0..LIGHTNING_BOLT_SEGMENTS).rev() {
        spine_x[index] = fx;
        spine_z[index] = fz;
        fx += random.next_int(11) as f32 - 5.0;
        fz += random.next_int(11) as f32 - 5.0;
    }

    for layer in 0..LIGHTNING_BOLT_LAYERS {
        let mut random = VanillaRandom::new(seed);
        for branch in 0..LIGHTNING_BOLT_BRANCHES {
            let mut start = LIGHTNING_BOLT_SEGMENTS as i32 - 1;
            let mut end = 0;
            if branch > 0 {
                start -= branch as i32;
                end = start - 2;
            }
            let mut x = spine_x[start as usize] - fx;
            let mut z = spine_z[start as usize] - fz;
            // Deferred init: both are written at the top of every iteration
            // before the quad emit below reads them.
            let mut old_x;
            let mut old_z;
            let mut segment = start;
            while segment >= end {
                old_x = x;
                old_z = z;
                if branch == 0 {
                    x += random.next_int(11) as f32 - 5.0;
                    z += random.next_int(11) as f32 - 5.0;
                } else {
                    x += random.next_int(31) as f32 - 15.0;
                    z += random.next_int(31) as f32 - 15.0;
                }
                // `glj` helper locals f27/f28: the bottom ring (segment*16)
                // uses `(segment - 1) * 0.1 + 1`, the top ring `(segment + 1) * 16`
                // uses `segment * 0.1 + 1` on the main bolt only.
                let mut width_bottom = 0.1 + layer as f32 * 0.2;
                let mut width_top = width_bottom;
                if branch == 0 {
                    width_bottom *= (segment as f32 - 1.0) * 0.1 + 1.0;
                    width_top *= segment as f32 * 0.1 + 1.0;
                }
                let corners = [
                    [false, false, true, false],
                    [true, false, true, true],
                    [true, true, false, true],
                    [false, true, false, false],
                ];
                for corner_signs in corners {
                    lightning_bolt_quad(
                        quads,
                        &BoltSegment {
                            origin,
                            x,
                            z,
                            old_x,
                            old_z,
                            segment,
                            width_bottom,
                            width_top,
                            corners: corner_signs,
                        },
                    );
                }
                segment -= 1;
            }
        }
    }
}

/// End-crystal beam constants from `EndCrystalRenderer` (`gkd`) and the shared
/// `EnderDragonRenderer.renderCrystalBeams` (`gke.a(FFFFI...)`): the beam emits
/// 8 radial sides, radius `0.75`, inner radius `0.15`, and scrolls
/// `-(age + partial) * 0.01` along V.
pub const END_CRYSTAL_BEAM_SIDES: usize = 8;
pub const END_CRYSTAL_BEAM_OUTER_RADIUS: f32 = 0.75;
pub const END_CRYSTAL_BEAM_INNER_SCALE: f32 = 0.2;

/// `EndCrystalRenderer.a(chz, partial)` (`gkd.a(Lchz;F)F`): the beam source
/// height oscillates between roughly `-1.4` and `-0.2`.
pub fn end_crystal_beam_height(age_ticks: i32, partial_tick: f32) -> f32 {
    let wave = ((age_ticks as f32 + partial_tick) * 0.2).sin() * 0.5 + 0.5;
    (wave * wave + wave) * 0.4 - 1.4
}

/// Beam frame for `renderCrystalBeams` (`gke.a(FBI...)`): local +Z is the beam
/// axis, the `translate(0, 2, 0)` shift stays in world Y, and the two vanilla
/// pose rotations become the orthonormal radial basis.
struct EndCrystalBeamFrame {
    origin: [f32; 3],
    axis: [f32; 3],
    radial_x: [f32; 3],
    radial_y: [f32; 3],
    normal: [f32; 3],
    length: f32,
}

fn end_crystal_beam_frame(origin: [f32; 3], vector: [f32; 3]) -> Option<EndCrystalBeamFrame> {
    let [x, y, z] = vector;
    let length = (x * x + y * y + z * z).sqrt();
    if !length.is_finite() || length <= 1e-6 {
        return None;
    }
    let horizontal = (x * x + z * z).sqrt();
    let angle_y = (-(z as f64).atan2(x as f64)) as f32 - core::f32::consts::FRAC_PI_2;
    let angle_x = (-(horizontal as f64).atan2(y as f64)) as f32 - core::f32::consts::FRAC_PI_2;
    // `mulPose(YP)` then `mulPose(XP)` composes as `Ry * Rx` in column-vector
    // order: a local vertex is rotated by XP first, then YP.
    let rotation = mat3_mul(
        axis_rotation([0.0, 1.0, 0.0], angle_y),
        axis_rotation([1.0, 0.0, 0.0], angle_x),
    );
    let axis = mat3_vec(rotation, [0.0, 0.0, 1.0]);
    let radial_x = mat3_vec(rotation, [1.0, 0.0, 0.0]);
    let radial_y = mat3_vec(rotation, [0.0, 1.0, 0.0]);
    // Vanilla's `setNormal(0, -1, 0)` is a local-space normal; transform it
    // with the same rotation so the beam keeps the authored facing.
    let normal = vec_normalize_or(mat3_vec(rotation, [0.0, -1.0, 0.0]), [0.0, 1.0, 0.0]);
    Some(EndCrystalBeamFrame {
        origin: vec_add(origin, [0.0, 2.0, 0.0]),
        axis,
        radial_x,
        radial_y,
        normal,
        length,
    })
}

fn end_crystal_beam_point(frame: &EndCrystalBeamFrame, radial: [f32; 2], along: f32) -> [f32; 3] {
    let radial_world = vec_add(
        vec_scale(frame.radial_x, radial[0]),
        vec_scale(frame.radial_y, radial[1]),
    );
    vec_add(
        vec_add(frame.origin, radial_world),
        vec_scale(frame.axis, along),
    )
}

/// `EnderDragonRenderer.renderCrystalBeams` / `EndCrystalRenderer` beam
/// geometry in world space.
///
/// `origin` is the pose position vanilla has already translated to (the end
/// crystal's target centre, or the dragon's render position), and `vector` is
/// the `(x, y, z)` beam vector those callers pass — for the crystal renderer
/// that is `(-dx, -dy + getY(age, partial), -dz)`. The result is eight tapered,
/// counter-rotating-free radial quads with vanilla's black-to-white vertex
/// gradient and `-(age + partial) * 0.01` V scroll.
pub fn end_crystal_beam_quads(
    origin: [f32; 3],
    vector: [f32; 3],
    age_ticks: i32,
    partial_tick: f32,
    packed_light: u32,
) -> Vec<EntityAuxQuad> {
    let Some(frame) = end_crystal_beam_frame(origin, vector) else {
        return Vec::new();
    };
    let scroll = -(age_ticks as f32 + partial_tick) * 0.01;
    let end_scroll = frame.length / 32.0 + scroll;
    let mut quads = Vec::with_capacity(END_CRYSTAL_BEAM_SIDES);
    let mut previous_u = 0.0f32;
    let mut previous = [0.0f32, END_CRYSTAL_BEAM_OUTER_RADIUS];
    let inner_color = [0.0, 0.0, 0.0, 1.0];
    let outer_color = [1.0, 1.0, 1.0, 1.0];
    for side in 1..=END_CRYSTAL_BEAM_SIDES {
        let angle = side as f32 * core::f32::consts::TAU / END_CRYSTAL_BEAM_SIDES as f32;
        let current = [
            angle.sin() * END_CRYSTAL_BEAM_OUTER_RADIUS,
            angle.cos() * END_CRYSTAL_BEAM_OUTER_RADIUS,
        ];
        let u = side as f32 / END_CRYSTAL_BEAM_SIDES as f32;
        let inner_previous = [
            previous[0] * END_CRYSTAL_BEAM_INNER_SCALE,
            previous[1] * END_CRYSTAL_BEAM_INNER_SCALE,
        ];
        let inner_current = [
            current[0] * END_CRYSTAL_BEAM_INNER_SCALE,
            current[1] * END_CRYSTAL_BEAM_INNER_SCALE,
        ];
        let positions = [
            end_crystal_beam_point(&frame, inner_previous, 0.0),
            end_crystal_beam_point(&frame, previous, frame.length),
            end_crystal_beam_point(&frame, current, frame.length),
            end_crystal_beam_point(&frame, inner_current, 0.0),
        ];
        let uvs = [
            [previous_u, scroll],
            [previous_u, end_scroll],
            [u, end_scroll],
            [u, scroll],
        ];
        let colors = [inner_color, outer_color, outer_color, inner_color];
        let vertices = [
            aux_vertex(positions[0], frame.normal, uvs[0], colors[0], packed_light),
            aux_vertex(positions[1], frame.normal, uvs[1], colors[1], packed_light),
            aux_vertex(positions[2], frame.normal, uvs[2], colors[2], packed_light),
            aux_vertex(positions[3], frame.normal, uvs[3], colors[3], packed_light),
        ];
        quads.push(EntityAuxQuad { vertices });
        previous_u = u;
        previous = current;
    }
    quads
}

/// Guardian beam constants from `GuardianRenderer` (`gkx`) and `Guardian`
/// (`cjz`): the beam spans `eye height → target centre`, has outer radius
/// `0.2` blades plus an inner `0.282` end cap, runs for `t() = 80` attack
/// ticks, and pins packed light `15728880` (`LightTexture.FULL_BRIGHT`).
pub const GUARDIAN_BEAM_DURATION: f32 = 80.0;
const GUARDIAN_BEAM_OUTER_RADIUS: f32 = 0.2;
const GUARDIAN_BEAM_INNER_RADIUS: f32 = 0.282;
pub const GUARDIAN_BEAM_LIGHT: u32 = crate::firework_particles::VANILLA_PARTICLE_FULL_BRIGHT_LIGHT;

fn guardian_beam_vertex(
    frame_origin: [f32; 3],
    rotation: Mat3,
    local: [f32; 3],
    uv: [f32; 2],
    color: [f32; 4],
) -> EntityAuxVertex {
    aux_vertex(
        vec_add(frame_origin, mat3_vec(rotation, local)),
        mat3_vec(rotation, [0.0, 1.0, 0.0]),
        uv,
        color,
        GUARDIAN_BEAM_LIGHT,
    )
}

fn guardian_beam_quad(
    out: &mut Vec<EntityAuxQuad>,
    frame_origin: [f32; 3],
    rotation: Mat3,
    corners: [([f32; 2], f32, [f32; 2]); 4],
    color: [f32; 4],
) {
    let vertices = corners.map(|(radial, y, uv)| {
        guardian_beam_vertex(frame_origin, rotation, [radial[0], y, radial[1]], uv, color)
    });
    out.push(EntityAuxQuad { vertices });
}

/// `GuardianRenderer.render` beam geometry (`gkx.a(cjz, F, F, ...)`), ported
/// verbatim from the decompiled bytecode.
///
/// Vanilla builds the beam in a pose translated to the guardian's eye and
/// rotated so local +Y points from guardian to target; this helper returns
/// the same three quads already in world space. `origin` is the guardian's
/// interpolated feet position and `eye_height` its `getEyeHeight()`;
/// `target_anchor` is the target's interpolated position lifted by
/// `bbWidth * 0.5` (the `a(btn, dk()*0.5, partial)` helper). `clock` is
/// `ci + partial` — the attack clock `go() + partial` — and `attack_progress`
/// is `J(partial) = clock / 80` (the same value; pass `clock / 80` precomputed
/// is *not* done here so callers cannot desync the two).
/// `tick_count_even` is `entity.tickCount % 2 == 0`, which flips the inner
/// cap's V half.
pub fn guardian_beam_quads(
    origin: [f32; 3],
    eye_height: f32,
    target_anchor: [f32; 3],
    clock: f32,
    attack_progress: f32,
    tick_count_even: bool,
) -> Vec<EntityAuxQuad> {
    let self_anchor = vec_add(origin, [0.0, eye_height, 0.0]);
    let delta = [
        target_anchor[0] - self_anchor[0],
        target_anchor[1] - self_anchor[1],
        target_anchor[2] - self_anchor[2],
    ];
    let distance = vec_dot(delta, delta).sqrt();
    let beam_length = distance + 1.0;
    let direction = if distance > 1e-4 {
        vec_scale(delta, 1.0 / distance)
    } else {
        [0.0, 0.0, 0.0]
    };
    // `acos`/`atan2` on the *normalised* delta — vanilla normalises first.
    let tilt = direction[1].clamp(-1.0, 1.0).acos();
    let heading = direction[2].atan2(direction[0]);
    // `mulPose(YP.rotationDegrees(90 - heading))` then
    // `mulPose(XP.rotationDegrees(tilt))`: column-vector composition `Ry*Rx`.
    let rotation = mat3_mul(
        axis_rotation([0.0, 1.0, 0.0], core::f32::consts::FRAC_PI_2 - heading),
        axis_rotation([1.0, 0.0, 0.0], tilt),
    );
    let progress_sq = attack_progress * attack_progress;
    // `setColor(r, g, b, 255)` int channels -> /255 floats; vanilla does not
    // clamp, so values past 255 stay past 1.0 exactly like the bytecode.
    let ramp = |channel: f32| -> f32 { channel / 255.0 };
    let color = [
        ramp(64.0 + (progress_sq * 191.0) as i32 as f32),
        ramp(32.0 + (progress_sq * 191.0) as i32 as f32),
        ramp(128.0 - (progress_sq * 64.0) as i32 as f32),
        1.0,
    ];
    let theta = clock * 0.05 * -1.5;
    let radial =
        |angle: f32, radius: f32| -> [f32; 2] { [angle.cos() * radius, angle.sin() * radius] };
    let outer_pi = radial(theta + core::f32::consts::PI, GUARDIAN_BEAM_OUTER_RADIUS);
    let outer_zero = radial(theta, GUARDIAN_BEAM_OUTER_RADIUS);
    let outer_half = radial(
        theta + core::f32::consts::FRAC_PI_2,
        GUARDIAN_BEAM_OUTER_RADIUS,
    );
    let outer_three_half = radial(
        theta + core::f32::consts::PI * 1.5,
        GUARDIAN_BEAM_OUTER_RADIUS,
    );
    let inner_3q = radial(
        theta + core::f32::consts::PI * 0.75,
        GUARDIAN_BEAM_INNER_RADIUS,
    );
    let inner_q = radial(
        theta + core::f32::consts::FRAC_PI_4,
        GUARDIAN_BEAM_INNER_RADIUS,
    );
    let inner_5q = radial(
        theta + core::f32::consts::PI * 1.25,
        GUARDIAN_BEAM_INNER_RADIUS,
    );
    let inner_7q = radial(
        theta + core::f32::consts::PI * 1.75,
        GUARDIAN_BEAM_INNER_RADIUS,
    );
    let v_lo = -1.0 + (clock * 0.5) % 1.0;
    let v_hi = beam_length * 2.5 + v_lo;
    let inner_v_hi = if tick_count_even { 0.5 } else { 0.0 } + 0.5;
    let inner_v_lo = if tick_count_even { 0.5 } else { 0.0 };
    let mut quads = Vec::with_capacity(3);
    // Two crossed outer blades at radius 0.2 (u 0 / 0.4999).
    guardian_beam_quad(
        &mut quads,
        self_anchor,
        rotation,
        [
            (outer_pi, beam_length, [0.4999, v_hi]),
            (outer_pi, 0.0, [0.4999, v_lo]),
            (outer_zero, 0.0, [0.0, v_lo]),
            (outer_zero, beam_length, [0.0, v_hi]),
        ],
        color,
    );
    guardian_beam_quad(
        &mut quads,
        self_anchor,
        rotation,
        [
            (outer_half, beam_length, [0.4999, v_hi]),
            (outer_half, 0.0, [0.4999, v_lo]),
            (outer_three_half, 0.0, [0.0, v_lo]),
            (outer_three_half, beam_length, [0.0, v_hi]),
        ],
        color,
    );
    // Inner end cap at radius 0.282, all four vertices at y = beam_length
    // (u 0.5 / 1.0, v alternates between the parity-selected half).
    guardian_beam_quad(
        &mut quads,
        self_anchor,
        rotation,
        [
            (inner_3q, beam_length, [0.5, inner_v_hi]),
            (inner_q, beam_length, [1.0, inner_v_hi]),
            (inner_7q, beam_length, [1.0, inner_v_lo]),
            (inner_5q, beam_length, [0.5, inner_v_lo]),
        ],
        color,
    );
    quads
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

    /// `shadow.png` measured from the pinned jar: alpha is `255` out to
    /// `29.65/64 = 0.4633` of the half-window and reaches `0` at
    /// `31.25/64 = 0.4883`, with the rim resolving one palette step per texel.
    #[test]
    fn shadow_kernel_matches_the_jar_alpha_profile() {
        assert_eq!(SHADOW_KERNEL_FADE_START, 0.464);
        assert_eq!(SHADOW_KERNEL_FADE_END, 0.487);
        // Inside the disc, at the rim's inner edge, past its outer edge.
        assert_eq!(entity_shadow_kernel(0.5, 0.5), 1.0);
        assert_eq!(entity_shadow_kernel(0.5 + 0.46, 0.5), 1.0);
        assert_eq!(entity_shadow_kernel(0.5 + 0.49, 0.5), 0.0);
        // Half-way through the rim the profile is linear (one texel band).
        let mid = entity_shadow_kernel(0.5 + (0.464 + 0.487) * 0.5, 0.5);
        assert!((mid - 0.5).abs() < 0.05, "rim sample {mid}");
        // Radially symmetric.
        assert_eq!(
            entity_shadow_kernel(0.5 + 0.47, 0.5),
            entity_shadow_kernel(0.5, 0.5 + 0.47)
        );
    }

    /// A cell the disc only clips is resolved into sub-quads so the shadow is a
    /// disc, not a dark square of the same mean value. A radius-0.5 orb fills
    /// `π/4` of one cell, so the four corner sub-cells fall outside the kernel.
    #[test]
    fn boundary_cells_resolve_the_shadow_disc() {
        let scan = scan_at([0.5, 64.0, 0.5], [0.5, 64.0, 0.5], 0.5);
        let quads = entity_shadow_cell_quads(&scan, [0, 64, 0], 1.0);
        assert_eq!(
            quads.len(),
            SHADOW_DISC_SUBDIVISIONS * SHADOW_DISC_SUBDIVISIONS - 4,
            "the four corner sub-cells lie outside the disc"
        );
        let top = (64.0 + ENTITY_SHADOW_SURFACE_LIFT) as f32;
        for quad in &quads {
            assert_eq!(quad.normal, [0.0, 1.0, 0.0]);
            assert!(quad.positions.iter().all(|p| (p[1] - top).abs() < 1e-6));
            // Each sub-quad keeps the packed-RGB darkening the lane decodes.
            let packed = quad.tint_index as u32;
            assert_eq!(packed & (1 << 30), 1 << 30, "packed-RGB darkening");
        }
        // Cells outside the disc emit nothing at all.
        assert!(entity_shadow_cell_quads(&scan, [3, 64, 0], 1.0).is_empty());
        // The single-quad form stays the coarse path for the same cell.
        assert!(entity_shadow_cell_quad(&scan, [0, 64, 0], 1.0).is_some());
    }

    /// A cell fully inside the full-alpha disc keeps its single quad, so a
    /// large-radius entity never pays `16 × cells` quads.
    #[test]
    fn fully_covered_cells_keep_one_quad() {
        let scan = scan_at([0.5, 64.0, 0.5], [0.5, 64.0, 0.5], 2.0);
        let quads = entity_shadow_cell_quads(&scan, [0, 64, 0], 1.0);
        assert_eq!(quads.len(), 1);
        let single = entity_shadow_cell_quad(&scan, [0, 64, 0], 1.0).expect("single");
        assert_eq!(quads[0].positions, single.positions);
        assert_eq!(quads[0].tint_index, single.tint_index);
        // The height falloff gates the disc path exactly like the single quad.
        let high = scan_at([0.5, 70.0, 0.5], [0.5, 70.0, 0.5], 2.0);
        assert!(entity_shadow_cell_quads(&high, [0, 64, 0], 1.0).is_empty());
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

    /// `gkx.a(cjz,...)`: a guardian at the origin aiming at +X produces two
    /// crossed outer blades and one inner end cap — 3 quads, 12 vertices —
    /// with the vanilla colour ramp at `attack_progress = 0` and the
    /// fullbright packed-light word on every vertex.
    #[test]
    fn guardian_beam_matches_the_bytecode_ladder() {
        // eye height 0.5 (spec), target 4 blocks along +X at y=0.5 lift.
        let quads = guardian_beam_quads(
            [0.0, 0.0, 0.0],
            0.5,
            [5.0, 0.5, 0.0],
            10.0,
            10.0 / GUARDIAN_BEAM_DURATION,
            true,
        );
        assert_eq!(quads.len(), 3);
        assert!(quads.iter().all(|q| q
            .vertices
            .iter()
            .all(|v| v.light == crate::firework_particles::VANILLA_PARTICLE_FULL_BRIGHT_LIGHT)));
        // progress = 0.125 -> p^2 = 0.015625: r = 64+2 = 66, g = 32+2 = 34,
        // b = 128-1 = 127 -> /255.
        let expected = [66.0 / 255.0, 34.0 / 255.0, 127.0 / 255.0, 1.0];
        for quad in &quads {
            for v in &quad.vertices {
                for (got, want) in v.color.iter().zip(expected) {
                    assert!((got - want).abs() < 1e-6, "color {got} != {want}");
                }
            }
        }
        // The beam axis is local +Y rotated onto +X: the two outer blades span
        // x 0→6, the inner end cap sits wholly at the far end (all four
        // vertices at y = beam_length), and every normal points along +X.
        for blade in &quads[..2] {
            let xs: Vec<f32> = blade.vertices.iter().map(|v| v.position[0]).collect();
            assert!(xs.iter().any(|x| *x < 0.5) && xs.iter().any(|x| *x > 5.5));
        }
        let cap_xs: Vec<f32> = quads[2].vertices.iter().map(|v| v.position[0]).collect();
        assert!(cap_xs.iter().all(|x| *x > 5.5));
        for quad in &quads {
            for v in &quad.vertices {
                assert!((v.normal[0] - 1.0).abs() < 1e-5, "normal {:?}", v.normal);
            }
        }
        // v scroll: clock=10 -> v_lo = -1 + (5 % 1) = -1, v_hi = (dist+1)*2.5-1.
        let dist = (5.0f32 * 5.0 + 0.0).sqrt();
        let v_lo = -1.0 + (10.0 * 0.5) % 1.0;
        let v_hi = (dist + 1.0) * 2.5 + v_lo;
        let outer = &quads[0].vertices;
        assert!((outer[0].uv[1] - v_hi).abs() < 1e-5);
        assert!((outer[1].uv[1] - v_lo).abs() < 1e-5);
        // Inner cap sits at y = beam_length and uses u 0.5/1.0.
        let cap = &quads[2].vertices;
        for v in cap {
            assert!((v.position[0] - (dist + 1.0)).abs() < 0.35);
        }
        assert_eq!(cap[0].uv[0], 0.5);
        assert_eq!(cap[1].uv[0], 1.0);
        // tick_count even -> inner v_hi = 1.0, v_lo = 0.5.
        assert!((cap[0].uv[1] - 1.0).abs() < 1e-6);
        assert!((cap[2].uv[1] - 0.5).abs() < 1e-6);
    }

    /// `tick_count % 2 == 1` flips the inner cap's V half.
    #[test]
    fn guardian_beam_inner_cap_parity() {
        let even = guardian_beam_quads([0.0; 3], 0.5, [4.0, 0.5, 0.0], 4.0, 0.05, true);
        let odd = guardian_beam_quads([0.0; 3], 0.5, [4.0, 0.5, 0.0], 4.0, 0.05, false);
        assert_eq!(even[2].vertices[0].uv[1], 1.0);
        assert_eq!(odd[2].vertices[0].uv[1], 0.5);
    }
}
