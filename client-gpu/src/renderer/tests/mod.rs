// SPDX-License-Identifier: LGPL-3.0-or-later
//! Renderer unit and parity tests, split by subsystem.
//!
//! Every module here used to live inline in `renderer.rs`. `super::super` is the
//! renderer hub, so the private items these tests pin stay reachable.

mod gpu_require_tests;
mod gpu_error_telemetry_tests;
mod baked_face_sprite_tests;
mod shaped_face_cutout_mipped_tests;
mod arena_vertex_growth_tests;
mod inventory_paper_doll_tests;
mod entity_lighting_tests;
mod translucent_ber_lane_tests;
mod world_border_lane_tests;
mod shaped_cutout_wgsl_tests;
mod portal_half_space_clip_tests;
mod core;
mod color_space_boundary_tests;
mod notice_and_uniform_gating_tests;
mod lod_terrain_tests;

pub(super) fn append_baked_face(
    geometry: &mut super::ShapedTerrainGeometry,
    face: &super::BakedTerrainFace,
    sprites: &mut super::SpriteLookup<'_>,
    uv_shrink: f32,
    constant_ambient_light: bool,
    cutout_mipped: &[bool],
) {
    super::append_baked_face_with_smooth_lighting(
        geometry,
        face,
        sprites,
        uv_shrink,
        constant_ambient_light,
        cutout_mipped,
        true,
    );
}

/// Upload one baked face through a sprite table holding a single
/// `texture -> index` entry: the shaped-terrain path without a GPU atlas.
/// `cutout_mipped` is the renderer's per-state vanilla
/// `ItemBlockRenderTypes` table (empty = every state `cutout`).
pub(super) fn append_face_with_sprite(
    geometry: &mut super::ShapedTerrainGeometry,
    face: &super::BakedTerrainFace,
    index: u32,
    uv_shrink: f32,
    constant_ambient_light: bool,
    cutout_mipped: &[bool],
) {
    let mut indices = std::collections::HashMap::new();
    indices.insert(face.quad.texture.to_string(), index);
    let mut cache = super::SpriteIndexCache::default();
    let mut sprites = super::SpriteLookup {
        indices: &indices,
        cache: &mut cache,
    };
    append_baked_face(
        geometry,
        face,
        &mut sprites,
        uv_shrink,
        constant_ambient_light,
        cutout_mipped,
    );
}
