// SPDX-License-Identifier: LGPL-3.0-or-later
//! Dedicated render staging for Vanilla 1.21.1 Display entities:
//! `minecraft:block_display` (id 9), `minecraft:item_display` (id 59), and
//! `minecraft:text_display` (id 105).
//!
//! Vanilla owner: `Display.java` + `DisplayRenderer.java`
//! (`BlockDisplayRenderer`, `ItemDisplayRenderer`, `TextDisplayRenderer`).
//! Every synced metadata index below comes straight from `Entity.java` (0..=7)
//! and `Display.java` (8..=22 base, 23.. subspace).

use crate::entity_appearance::RuntimeEntityAppearanceAtlas;
use crate::live_session::LiveSession;
use megu_client::protocol::{DecodedEntityMetadataValue, WireReader};
use megu_client_mesh::vanilla_plus_3d::{ExtrudedMesh, ExtrudedQuad};

pub(in crate::window) const BLOCK_DISPLAY_ENTITY_TYPE_ID: u16 = 9;
pub(in crate::window) const ITEM_DISPLAY_ENTITY_TYPE_ID: u16 = 59;
pub(in crate::window) const TEXT_DISPLAY_ENTITY_TYPE_ID: u16 = 105;

// `Display.defineSynchedData` indices (after `Entity`'s 0..=7):
const DATA_TRANSLATION_ID: u8 = 11;
const DATA_SCALE_ID: u8 = 12;
const DATA_LEFT_ROTATION_ID: u8 = 13;
const DATA_RIGHT_ROTATION_ID: u8 = 14;
const DATA_BILLBOARD_CONSTRAINTS_ID: u8 = 15;
// Subclass indices:
const DATA_BLOCK_STATE_ID: u8 = 23;
const DATA_ITEM_STACK_ID: u8 = 23;
const DATA_TEXT_ID: u8 = 23;
const DATA_LINE_WIDTH_ID: u8 = 24;
const DATA_BACKGROUND_COLOR_ID: u8 = 25;
const DATA_TEXT_OPACITY_ID: u8 = 26;

/// Decoded Vanilla `Display` metadata needed to stage block, item, or text
/// displays without placeholder cubes.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::window) struct DisplayEntityMetadata {
    pub translation: [f32; 3],
    pub scale: [f32; 3],
    pub left_rotation: [f32; 4],
    pub right_rotation: [f32; 4],
    pub billboard: u8,
    pub block_state_id: Option<u32>,
    pub item_id: Option<u32>,
    pub text_line_width: i32,
    pub text_background_argb: u32,
    pub text_opacity: i8,
    pub text_len: usize,
}

impl Default for DisplayEntityMetadata {
    fn default() -> Self {
        Self {
            translation: [0.0; 3],
            scale: [1.0; 3],
            left_rotation: [0.0, 0.0, 0.0, 1.0],
            right_rotation: [0.0, 0.0, 0.0, 1.0],
            billboard: 0,
            block_state_id: None,
            item_id: None,
            text_line_width: 200,
            text_background_argb: 0x4000_0000,
            text_opacity: -1,
            text_len: 0,
        }
    }
}

pub(in crate::window) fn read_display_metadata(
    live: &LiveSession,
    eid: i32,
    entity_type_id: u16,
) -> DisplayEntityMetadata {
    let mut out = DisplayEntityMetadata::default();
    let Some(entries) = live.world.entity_metadata.get(&eid) else {
        return out;
    };
    for entry in entries {
        match (entry.index, &entry.value) {
            (DATA_TRANSLATION_ID, DecodedEntityMetadataValue::Vector3(v)) => out.translation = *v,
            (DATA_SCALE_ID, DecodedEntityMetadataValue::Vector3(v)) => out.scale = *v,
            (DATA_LEFT_ROTATION_ID, DecodedEntityMetadataValue::Quaternion(q)) => {
                out.left_rotation = *q;
            }
            (DATA_RIGHT_ROTATION_ID, DecodedEntityMetadataValue::Quaternion(q)) => {
                out.right_rotation = *q;
            }
            (DATA_BILLBOARD_CONSTRAINTS_ID, DecodedEntityMetadataValue::Byte(b)) => {
                out.billboard = (*b).max(0) as u8;
            }
            (DATA_BLOCK_STATE_ID, DecodedEntityMetadataValue::BlockState(state))
                if entity_type_id == BLOCK_DISPLAY_ENTITY_TYPE_ID =>
            {
                out.block_state_id = (*state >= 0).then_some(*state as u32);
            }
            (DATA_BLOCK_STATE_ID, DecodedEntityMetadataValue::OptionalBlockState(Some(state)))
                if entity_type_id == BLOCK_DISPLAY_ENTITY_TYPE_ID =>
            {
                out.block_state_id = (*state >= 0).then_some(*state as u32);
            }
            (DATA_ITEM_STACK_ID, DecodedEntityMetadataValue::ItemStack(wire))
                if entity_type_id == ITEM_DISPLAY_ENTITY_TYPE_ID =>
            {
                let mut reader = WireReader::new(wire);
                if reader.read_varint().ok().unwrap_or(0) > 0 {
                    if let Ok(item_id) = reader.read_varint() {
                        out.item_id = (item_id >= 0).then_some(item_id as u32);
                    }
                }
            }
            (DATA_TEXT_ID, DecodedEntityMetadataValue::Component(bytes))
                if entity_type_id == TEXT_DISPLAY_ENTITY_TYPE_ID =>
            {
                out.text_len = bytes.len();
            }
            (DATA_LINE_WIDTH_ID, DecodedEntityMetadataValue::VarInt(width))
                if entity_type_id == TEXT_DISPLAY_ENTITY_TYPE_ID =>
            {
                out.text_line_width = (*width).max(1);
            }
            (DATA_BACKGROUND_COLOR_ID, DecodedEntityMetadataValue::VarInt(argb))
                if entity_type_id == TEXT_DISPLAY_ENTITY_TYPE_ID =>
            {
                out.text_background_argb = *argb as u32;
            }
            (DATA_TEXT_OPACITY_ID, DecodedEntityMetadataValue::Byte(opacity))
                if entity_type_id == TEXT_DISPLAY_ENTITY_TYPE_ID =>
            {
                out.text_opacity = *opacity;
            }
            _ => {}
        }
    }
    out
}

fn quat_to_mat3(q: [f32; 4]) -> [[f32; 3]; 3] {
    let len_sq = q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3];
    if !len_sq.is_finite() || len_sq < 1e-8 {
        return [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    }
    let inv = len_sq.sqrt().recip();
    let [x, y, z, w] = [q[0] * inv, q[1] * inv, q[2] * inv, q[3] * inv];
    [
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y - z * w),
            2.0 * (x * z + y * w),
        ],
        [
            2.0 * (x * y + z * w),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z - x * w),
        ],
        [
            2.0 * (x * z - y * w),
            2.0 * (y * z + x * w),
            1.0 - 2.0 * (x * x + y * y),
        ],
    ]
}

fn apply_display_transform(mesh: &mut ExtrudedMesh, meta: &DisplayEntityMetadata) {
    let right = quat_to_mat3(meta.right_rotation);
    mesh.affine(right, [0.0; 3], [0.0; 3]);
    let s = meta.scale;
    if s.iter().all(|v| v.is_finite()) {
        mesh.affine([[s[0], 0.0, 0.0], [0.0, s[1], 0.0], [0.0, 0.0, s[2]]], [0.0; 3], [0.0; 3]);
    }
    let left = quat_to_mat3(meta.left_rotation);
    mesh.affine(left, [0.0; 3], [0.0; 3]);
    if meta.translation.iter().all(|v| v.is_finite()) {
        mesh.translate(meta.translation);
    }
}

fn push_double_sided_quad(
    mesh: &mut ExtrudedMesh,
    half_w: f32,
    half_h: f32,
    uv: [f32; 4],
    tint_index: i32,
) {
    let [u0, v0, u1, v1] = uv;
    let front = [
        [-half_w, -half_h, 0.0],
        [half_w, -half_h, 0.0],
        [half_w, half_h, 0.0],
        [-half_w, half_h, 0.0],
    ];
    let back = [front[1], front[0], front[3], front[2]];
    let coords = [[u0, v1], [u1, v1], [u1, v0], [u0, v0]];
    mesh.quads.push(ExtrudedQuad {
        positions: front,
        normal: [0.0, 0.0, 1.0],
        uv: coords,
        tint_index,
    });
    mesh.quads.push(ExtrudedQuad {
        positions: back,
        normal: [0.0, 0.0, -1.0],
        uv: coords,
        tint_index,
    });
}

fn stage_block_display_mesh(
    live: &LiveSession,
    appearance: Option<&RuntimeEntityAppearanceAtlas>,
    white_texel: Option<[f32; 2]>,
    meta: &DisplayEntityMetadata,
    pos: [f64; 3],
) -> Option<ExtrudedMesh> {
    let state_id = meta.block_state_id?;
    if state_id == 0 || live.world.blocks.is_air(state_id) {
        return Some(ExtrudedMesh::new());
    }
    let catalog = live.world.block_model_catalog()?;
    let state_name = live.world.blocks.state_name(state_id)?;
    let model_pos = [pos[0].floor() as i32, pos[1].floor() as i32, pos[2].floor() as i32];
    let quads = catalog.bake_state_quads_at(state_name, model_pos)?;
    if quads.is_empty() {
        return Some(ExtrudedMesh::new());
    }
    let fallback_rgb = megu_client::world::state_map_color_rgb(state_id)
        .map(|rgb| rgb.map(|channel| (channel.clamp(0.0, 1.0) * 255.0).round() as u8));
    let mut mesh = megu_client_mesh::entity_rig_vanilla::block_state_mesh_from_baked(
        &quads,
        |name| appearance.and_then(|atlas| atlas.texture_uv(name)),
        white_texel,
        fallback_rgb,
        false,
    );
    apply_display_transform(&mut mesh, meta);
    Some(mesh)
}

fn stage_item_display_mesh(
    appearance: Option<&RuntimeEntityAppearanceAtlas>,
    white_texel: Option<[f32; 2]>,
    meta: &DisplayEntityMetadata,
) -> Option<ExtrudedMesh> {
    let item_id = meta.item_id?;
    let raw = crate::recipe_ingest::item_name_for_id(item_id);
    let bare = raw.strip_prefix("minecraft:").unwrap_or(&raw);
    let uv = appearance
        .and_then(|atlas| {
            atlas
                .texture_uv(&format!("item/{bare}.png"))
                .or_else(|| atlas.texture_uv(&format!("block/{bare}.png")))
        })
        .or_else(|| white_texel.map(|[u, v]| [u, v, u, v]))?;
    let mut mesh = ExtrudedMesh::new();
    push_double_sided_quad(&mut mesh, 0.5, 0.5, uv, 0);
    apply_display_transform(&mut mesh, meta);
    Some(mesh)
}

fn stage_text_display_mesh(
    white_texel: Option<[f32; 2]>,
    meta: &DisplayEntityMetadata,
) -> Option<ExtrudedMesh> {
    let [u, v] = white_texel.unwrap_or([0.0, 0.0]);
    let width_blocks = (meta.text_line_width as f32 / 160.0).clamp(0.25, 4.0);
    let lines = ((meta.text_len as f32 / 24.0).ceil()).clamp(1.0, 8.0);
    let height_blocks = (lines * 0.28).clamp(0.25, 2.5);
    let mut mesh = ExtrudedMesh::new();
    // Tint index encodes the panel role; `apply_display_transform` applies
    // Vanilla `Display` translation, scale, and left/right rotations.
    push_double_sided_quad(&mut mesh, width_blocks * 0.5, height_blocks * 0.5, [u, v, u, v], 105);
    apply_display_transform(&mut mesh, meta);
    Some(mesh)
}

/// Dispatch real render staging for `block_display`, `item_display`, and
/// `text_display`. Returns `None` for all other entity types.
pub(in crate::window) fn stage_display_entity_mesh(
    live: &LiveSession,
    appearance: Option<&RuntimeEntityAppearanceAtlas>,
    white_texel: Option<[f32; 2]>,
    eid: i32,
    entity_type_id: u16,
    pos: [f64; 3],
) -> Option<ExtrudedMesh> {
    if !matches!(
        entity_type_id,
        BLOCK_DISPLAY_ENTITY_TYPE_ID | ITEM_DISPLAY_ENTITY_TYPE_ID | TEXT_DISPLAY_ENTITY_TYPE_ID
    ) {
        return None;
    }
    let meta = read_display_metadata(live, eid, entity_type_id);
    match entity_type_id {
        BLOCK_DISPLAY_ENTITY_TYPE_ID => {
            stage_block_display_mesh(live, appearance, white_texel, &meta, pos)
        }
        ITEM_DISPLAY_ENTITY_TYPE_ID => stage_item_display_mesh(appearance, white_texel, &meta),
        TEXT_DISPLAY_ENTITY_TYPE_ID => stage_text_display_mesh(white_texel, &meta),
        _ => None,
    }
}
