// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla `ItemBlockRenderTypes.getChunkRenderType`'s two cutout alpha
//! tests, carried per baked face into the shaped vertex's atlas index —
//! `rendertype_cutout` (`0.1`) for a plant/model block and
//! `rendertype_cutout_mipped` (`0.5`) for a block the render-type facts
//! resolve to `ChunkRenderLayer::CutoutMipped`. The flags byte of
//! `TerrainVertex` is fully spent on the raw `(block, sky)` light nibbles in
//! this lane, so the decision rides above the sprite index instead of being
//! collapsed into one hardcoded threshold.

use super::append_face_with_sprite;
use super::super::section_geometry::{shaped_atlas_index, UNTINTED_FACE};
use super::super::*;

/// One up-facing full-block face owned by `state_id`.
fn baked_face(state_id: u32) -> BakedTerrainFace {
    BakedTerrainFace {
        quad: megu_client_mesh::BakedModelQuad {
            positions: [
                [0.0, 1.0, 1.0],
                [1.0, 1.0, 1.0],
                [1.0, 1.0, 0.0],
                [0.0, 1.0, 0.0],
            ],
            normal: [0.0, 1.0, 0.0],
            texture: Arc::from("minecraft:block/oak_leaves"),
            texture_id: 0,
            uv: [[0.0, 0.0], [16.0, 0.0], [16.0, 16.0], [0.0, 16.0]],
            cullface: Some(Direction::Up),
            tintindex: -1,
            shade: true,
        },
        state_id,
        layer: Layer::Opaque,
        light: [megu_client_mesh::Light::new(15, 15); 4],
        ao: [megu_client_mesh::AO_LEVEL_OPEN; 4],
        biome_tint: None,
        ambient_occlusion: true,
    }
}

fn atlas_indices(face: &BakedTerrainFace, cutout_mipped: &[bool]) -> Vec<u32> {
    let mut geometry = ShapedTerrainGeometry::default();
    append_face_with_sprite(&mut geometry, face, 9, 0.0, false, cutout_mipped);
    geometry
        .opaque_vertices
        .iter()
        .map(|vertex| vertex.atlas_index)
        .collect()
}

#[test]
fn shaped_faces_carry_the_states_cutout_mipped_veto_into_the_vertex() {
    // State 1 is a `LeavesBlock`: `visual_facts` reports
    // `CutoutMipped`, `live_session` sets `FACE_CUTOUT_MIPPED`, and this
    // table is the shaped path's copy of that answer.
    let leaves = baked_face(1);
    let mipped = atlas_indices(&leaves, &[false, true]);
    assert!(
        mipped.iter().all(|index| index & SHAPED_CUTOUT_MIPPED_BIT != 0),
        "a cutoutMipped baked face must ask the fragment for the 0.5 test: {mipped:?}"
    );
    assert!(
        mipped
            .iter()
            .all(|index| index & SHAPED_SPRITE_INDEX_MASK == 9),
        "the sprite index itself must survive under the flag: {mipped:?}"
    );

    // A `cutout` block keeps vanilla's 0.1 test, and so does a state the
    // table does not know (`&[]` — the renderer before any atlas/state
    // table install), which is the same answer `HandleMissing` gives.
    let plant = baked_face(0);
    for cutout_mipped in [&[false, false][..], &[][..]] {
        let plain = atlas_indices(&plant, cutout_mipped);
        assert!(
            plain.iter().all(|index| index & SHAPED_CUTOUT_MIPPED_BIT == 0),
            "a cutout baked face must keep the 0.1 test: {plain:?}"
        );
        assert!(plain.iter().all(|index| index & SHAPED_SPRITE_INDEX_MASK == 9));
    }
}

/// The packed face table already answers the same question for the quads
/// the greedy stream cannot carry, so both shaped sources agree: bit 30 of
/// the material word is the shaped vertex's
/// [`SHAPED_CUTOUT_MIPPED_BIT`], and the sprite index survives under it.
#[test]
fn unpacked_quads_carry_the_same_render_type_bit() {
    for (material, cutout_mipped) in [
        (5u32, false),
        (CUTOUT_MIPPED_FACE | 5, true),
        (UNTINTED_FACE | 7, false),
    ] {
        let index = shaped_atlas_index(
            material & SPRITE_INDEX_MASK,
            material & CUTOUT_MIPPED_FACE != 0,
        );
        assert_eq!(
            index & SHAPED_CUTOUT_MIPPED_BIT != 0,
            cutout_mipped,
            "material word {material:#x}"
        );
        assert_eq!(index & SHAPED_SPRITE_INDEX_MASK, material & SPRITE_INDEX_MASK);
    }
    // The untextured sentinel keeps every sprite bit set, so it stays past
    // the shaped sampler's table whichever way the flag lands and the
    // threshold can never discard its opaque white answer.
    for cutout_mipped in [false, true] {
        assert_eq!(
            shaped_atlas_index(u32::MAX, cutout_mipped) & SHAPED_SPRITE_INDEX_MASK,
            SHAPED_SPRITE_INDEX_MASK
        );
    }
}
