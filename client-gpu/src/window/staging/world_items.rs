// SPDX-License-Identifier: LGPL-3.0-or-later
//! Unified world-space textured item renderer (`ItemVisualResolver` seam) shared
//! by **dropped item entities (`minecraft:item`)**, **item frames**, and
//! **third-person held items**.
//!
//! Instead of three disconnected ad-hoc approximations (untextured slabs for
//! drops, invisible regular items in item frames, skin-textured sticks in
//! third-person hands), all three call [`append_world_item_visual`], which
//! resolves either:
//!
//! 1. **3D multi-face block cube** from the resident block texture atlas
//!    (`block_atlas_verts`), using the real 6-face Vanilla/resource-pack/mod
//!    sprites (`[Down, Up, North, South, West, East]`) and Vanilla directional
//!    diffuse shading; or
//! 2. **Crisp textured item card** (front + back) from the resident
//!    `ItemIconAtlas` (`item_icon_verts`).

use crate::renderer::vanilla_light_brightness;
use crate::renderer::MapStageVertex;
use crate::renderer::GpuRenderer;
use crate::viewmodel_pass::HandTransform;
use crate::window::staging::entity::viewmodel_held_is_block;
use megu_ui::draw::ItemIconAtlas;

/// Vanilla `Direction.getShade` diffuse for `[Down, Up, North, South, West, East]`.
const FACE_SHADE: [f32; 6] = [0.5, 1.0, 0.8, 0.8, 0.6, 0.6];

/// Reusable per-frame scratch buffers for the two unified world-item batches
/// (at most 2 GPU draws total for all drops, frames, and 3rd-person held items).
#[derive(Default)]
pub(in crate::window) struct WorldItemStageBuffers {
    pub(in crate::window) item_icon_verts: Vec<MapStageVertex>,
    pub(in crate::window) block_atlas_verts: Vec<MapStageVertex>,
}

impl WorldItemStageBuffers {
    pub(in crate::window) fn clear(&mut self) {
        self.item_icon_verts.clear();
        self.block_atlas_verts.clear();
    }
}

/// Resolve the 6 block-atlas face UV rects (`[Down, Up, North, South, West,
/// East]`) for an item id via the live block state table and uploaded block
/// atlas. Purely data-driven: works for every Vanilla, resource-pack, and mod
/// block with zero hardcoded block lists.
pub(in crate::window) fn resolve_item_block_face_uvs(
    live: &crate::live_session::LiveSession,
    renderer: &GpuRenderer,
    item_name: &str,
) -> Option<[[f32; 4]; 6]> {
    let bare = item_name.strip_prefix("minecraft:").unwrap_or(item_name);
    let meta = live.atlas_meta()?;
    let faces = crate::live_session::block_face_sprites(meta, bare, |tex| {
        renderer.atlas_sprite_index(tex).is_some()
    })?;
    let refs = faces.each_ref().map(Option::as_deref);
    renderer.resolve_block_face_uvs(refs)
}

/// Emit one world-space textured item (3D multi-face block cube or front+back
/// item card) posed by `transform` (mapping centred `[-0.5, +0.5]^3` model
/// space into world coordinates), shaded by `(block_light, sky_light, daylight)`.
///
/// Returns `true` when geometry was emitted into either unified batch so the
/// caller can suppress any generic placeholder slab/stick.
#[allow(clippy::too_many_arguments)]
pub(in crate::window) fn append_world_item_visual(
    buffers: &mut WorldItemStageBuffers,
    live: &crate::live_session::LiveSession,
    renderer: &GpuRenderer,
    item_icon_atlas: &ItemIconAtlas,
    item_name: &str,
    transform: &HandTransform,
    light: (u8, u8),
    daylight: f32,
) -> bool {
    let brightness = vanilla_light_brightness(light.0, light.1, daylight);

    // 1. Multi-face 3D block cube when the item maps to a real block model
    //    present in the loaded block atlas.
    if viewmodel_held_is_block(item_name) {
        if let Some(face_uvs) = resolve_item_block_face_uvs(live, renderer, item_name) {
            append_unit_block_cube(
                &mut buffers.block_atlas_verts,
                transform,
                &face_uvs,
                brightness,
            );
            return true;
        }
    }

    // 2. Flat item card (front + back) from the loaded `ItemIconAtlas`.
    let Some(uv) = item_icon_atlas.uv(item_name) else {
        return false;
    };
    append_item_card(&mut buffers.item_icon_verts, transform, uv, brightness);
    true
}

/// Build a world-space `HandTransform` for a spinning/bobbing dropped item
/// entity at `pos` (`scale` = 0.25 for 3D block cubes, 0.45 for flat cards).
pub(in crate::window) fn dropped_item_transform(
    pos: [f32; 3],
    spin_rad: f32,
    is_block: bool,
) -> HandTransform {
    let scale = if is_block { 0.25 } else { 0.45 };
    let (s, c) = spin_rad.sin_cos();
    HandTransform {
        basis: [
            [c * scale, 0.0, s * scale],
            [0.0, scale, 0.0],
            [-s * scale, 0.0, c * scale],
        ],
        offset: [pos[0], pos[1] + scale * 0.5, pos[2]],
    }
}

fn push_quad(
    out: &mut Vec<MapStageVertex>,
    transform: &HandTransform,
    corners: [[f32; 3]; 4],
    uv_rect: [f32; 4],
    mirror_u: bool,
    shade: f32,
) {
    let [u0, v0, u1, v1] = uv_rect;
    let uvs = if mirror_u {
        [[u1, v1], [u0, v1], [u0, v0], [u1, v0]]
    } else {
        [[u0, v1], [u1, v1], [u1, v0], [u0, v0]]
    };
    let color = [shade, shade, shade, 1.0];
    let p = corners.map(|c| transform.transform_point(c));
    for idx in [0usize, 1, 2, 0, 2, 3] {
        out.push(MapStageVertex {
            position: p[idx],
            uv: uvs[idx],
            color,
        });
    }
}

fn append_unit_block_cube(
    out: &mut Vec<MapStageVertex>,
    transform: &HandTransform,
    face_uvs: &[[f32; 4]; 6],
    brightness: f32,
) {
    const H: f32 = 0.5;
    // [Down, Up, North, South, West, East] in CCW order.
    let faces: [([[f32; 3]; 4], usize); 6] = [
        ([[-H, -H, H], [H, -H, H], [H, -H, -H], [-H, -H, -H]], 0),
        ([[-H, H, -H], [H, H, -H], [H, H, H], [-H, H, H]], 1),
        ([[H, -H, -H], [-H, -H, -H], [-H, H, -H], [H, H, -H]], 2),
        ([[-H, -H, H], [H, -H, H], [H, H, H], [-H, H, H]], 3),
        ([[-H, -H, -H], [-H, -H, H], [-H, H, H], [-H, H, -H]], 4),
        ([[H, -H, H], [H, -H, -H], [H, H, -H], [H, H, H]], 5),
    ];
    for (corners, fi) in faces {
        push_quad(
            out,
            transform,
            corners,
            face_uvs[fi],
            false,
            brightness * FACE_SHADE[fi],
        );
    }
}

fn append_item_card(
    out: &mut Vec<MapStageVertex>,
    transform: &HandTransform,
    uv: [f32; 4],
    brightness: f32,
) {
    const H: f32 = 0.5;
    const T: f32 = 0.03125;
    push_quad(
        out,
        transform,
        [[-H, -H, T], [H, -H, T], [H, H, T], [-H, H, T]],
        uv,
        false,
        brightness,
    );
    push_quad(
        out,
        transform,
        [[H, -H, -T], [-H, -H, -T], [-H, H, -T], [H, H, -T]],
        uv,
        true,
        brightness * 0.9,
    );
}
