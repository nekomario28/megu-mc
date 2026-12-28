// SPDX-License-Identifier: LGPL-3.0-or-later

use super::{append_baked_face, append_face_with_sprite};
use super::super::*;

/// The dense interned-id slots must answer exactly what [`sprite_index_of`]
/// answers for the same table — exact name, `namespace:path` split,
/// `minecraft:`-prefixed guess, unknown sprite and the uninterned `0` — and
/// answer from the slot afterwards.
#[test]
fn sprite_cache_matches_direct_lookup_for_every_interned_texture() {
let mut indices = HashMap::new();
indices.insert("minecraft:block/stone".to_string(), 7u32);
indices.insert("block/dirt".to_string(), 11u32);
indices.insert("block/casing".to_string(), 13u32);
// `(texture_id, interned name)`: every lookup shape `sprite_index_of`
// implements, including ids the atlas cannot answer, plus the uninterned
// id `0` that never gets a slot.
let faces = [
    (1u32, Arc::<str>::from("minecraft:block/stone")),
    (2, Arc::from("block/stone")),
    (3, Arc::from("block/dirt")),
    (4, Arc::from("create:block/casing")),
    (5, Arc::from("minecraft:block/not_in_atlas")),
    (0, Arc::from("minecraft:block/stone")),
    (0, Arc::from("create:block/casing")),
];
let mut cache = SpriteIndexCache::default();
for pass in 0..2 {
    for (texture_id, name) in &faces {
        assert_eq!(
            cache.resolve(&indices, *texture_id, name),
            sprite_index_of(&indices, name),
            "{name} via texture id {texture_id} (pass {pass})"
        );
    }
}
assert_eq!(
    cache.slots.len(),
    5,
    "one slot per interned id; uninterned quads never allocate one"
);
// A slot answers only for the allocation it was filled from, so an id that
// a different model stack numbered differently re-resolves instead of
// sampling the previous catalog's sprite.
let renumbered: Arc<str> = Arc::from("minecraft:block/stone");
assert_eq!(
    cache.resolve(&indices, 5, &renumbered),
    sprite_index_of(&indices, "minecraft:block/stone"),
    "id 5 now names a sprite the atlas carries"
);
}

/// One up-facing full-block face carrying `texture` under `texture_id`: the
/// smallest shape the shaped-terrain upload consumes.
fn sprite_test_face(texture: Arc<str>, texture_id: u32) -> BakedTerrainFace {
BakedTerrainFace {
    quad: megu_client_mesh::BakedModelQuad {
        positions: [
            [0.0, 1.0, 1.0],
            [1.0, 1.0, 1.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
        ],
        normal: [0.0, 1.0, 0.0],
        texture,
        texture_id,
        uv: [[0.0, 0.0], [16.0, 0.0], [16.0, 16.0], [0.0, 16.0]],
        cullface: None,
        tintindex: -1,
        shade: true,
    },
    state_id: 1,
    layer: Layer::Opaque,
    light: [megu_client_mesh::Light::new(15, 15); 4],
    ao: [megu_client_mesh::AO_LEVEL_OPEN; 4],
    biome_tint: None,
    ambient_occlusion: true,
}
}

/// A face carrying an interned id uploads the sprite index that id resolves to,
/// and repeats reuse the slot: the section upload path, not just the cache. A
/// second catalog's allocation for the same id re-resolves instead of reusing
/// the slot.
#[test]
fn interned_texture_id_lands_the_same_atlas_sprite_as_the_name_lookup() {
let stone: Arc<str> = Arc::from("block/stone");
let mut indices = HashMap::new();
indices.insert("minecraft:block/stone".to_string(), 5u32);
indices.insert("block/dirt".to_string(), 9u32);
let mut cache = SpriteIndexCache::default();
let mut sprites = SpriteLookup {
    indices: &indices,
    cache: &mut cache,
};
let mut geometry = ShapedTerrainGeometry::default();
for (texture, texture_id, expected) in [
    (Arc::clone(&stone), 3u32, 5u32),
    // Same id, same allocation: the slot answers without a name lookup.
    (Arc::clone(&stone), 3, 5),
    // Same id, different catalog, different allocation: re-resolved.
    (Arc::<str>::from("block/stone"), 3, 5),
    (Arc::<str>::from("block/dirt"), 4, 9),
] {
    let face = sprite_test_face(texture, texture_id);
    append_baked_face(&mut geometry, &face, &mut sprites, 0.0, false, &[]);
    assert_eq!(
        geometry.opaque_vertices.last().map(|v| v.atlas_index),
        Some(expected),
        "texture id {texture_id} must land its atlas sprite"
    );
}
assert_eq!(
    cache.slots.len(),
    4,
    "slots follow the interned ids, not the face count"
);
}

/// Vanilla `FaceBakery.bakeQuad`'s UV inset for a full-sprite face of `atlas_side`
/// texels: every corner is lerped toward the face centre by
/// `TextureAtlasSprite.uvShrinkRatio()` = `4 / atlasSide`. Audit TM-3.
#[test]
fn baked_face_uvs_shrink_toward_the_face_centre_like_vanilla() {
let face = BakedTerrainFace {
    quad: megu_client_mesh::BakedModelQuad {
        positions: [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 0.0, 1.0],
            [0.0, 0.0, 1.0],
        ],
        normal: [0.0, 1.0, 0.0],
        texture: Arc::from("minecraft:block/stone"),
        texture_id: 0,
        uv: [[0.0, 0.0], [16.0, 0.0], [16.0, 16.0], [0.0, 16.0]],
        cullface: None,
        tintindex: -1,
        shade: true,
    },
    state_id: 1,
    layer: Layer::Opaque,
    light: [megu_client_mesh::Light::new(15, 15); 4],
    ao: [megu_client_mesh::AO_LEVEL_OPEN; 4],
    biome_tint: None,
    ambient_occlusion: true,
};
let uvs_for = |uv_shrink: f32| {
    let mut geometry = ShapedTerrainGeometry::default();
    append_face_with_sprite(&mut geometry, &face, 0, uv_shrink, false, &[]);
    geometry
        .opaque_vertices
        .iter()
        .map(|v| v.uv)
        .collect::<Vec<_>>()
};

// No atlas → no inset (the untextured fallback path).
for uv in uvs_for(0.0) {
    assert!(uv == [0.0, 0.0] || uv == [1.0, 0.0] || uv == [1.0, 1.0] || uv == [0.0, 1.0]);
}

// A 2048-texel atlas shrinks 4/2048 toward the centre, i.e. half of that
// per side: far below one 16-texel sprite texel, exactly as in vanilla.
let shrink = 4.0 / 2048.0;
let edge = shrink / 2.0;
let uvs = uvs_for(shrink);
let expected = [
    [edge, edge],
    [1.0 - edge, edge],
    [1.0 - edge, 1.0 - edge],
    [edge, 1.0 - edge],
];
for (uv, want) in uvs.iter().zip(expected.iter()) {
    assert!((uv[0] - want[0]).abs() < 1e-6, "{uv:?} vs {want:?}");
    assert!((uv[1] - want[1]).abs() < 1e-6, "{uv:?} vs {want:?}");
}
assert!(edge > 0.0 && edge < 1.0 / 16.0);
}

/// Audits TM-2/LGHT-1: a baked face whose four corners differ keeps four
/// different lights and four different AO brightnesses all the way into the
/// vertex record the shader consumes — the light in the flags byte, the
/// brightness in the albedo (Vanilla `putBulkData` multiplies the shade into
/// the per-vertex colour).
#[test]
fn baked_face_packs_per_corner_light_and_ao_into_each_vertex() {
let face = BakedTerrainFace {
    quad: megu_client_mesh::BakedModelQuad {
        positions: [
            [0.0, 1.0, 1.0],
            [1.0, 1.0, 1.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
        ],
        normal: [0.0, 1.0, 0.0],
        texture: Arc::from("minecraft:block/oak_planks"),
        texture_id: 0,
        uv: [[0.0, 0.0], [16.0, 0.0], [16.0, 16.0], [0.0, 16.0]],
        cullface: None,
        tintindex: -1,
        shade: true,
    },
    state_id: 2,
    layer: Layer::Opaque,
    light: [
        megu_client_mesh::Light::new(0, 15),
        megu_client_mesh::Light::new(0, 7),
        megu_client_mesh::Light::new(6, 0),
        megu_client_mesh::Light::new(15, 0),
    ],
    ao: [0, 1, 3, 4],
    biome_tint: None,
    ambient_occlusion: true,
};
let mut geometry = ShapedTerrainGeometry::default();
append_face_with_sprite(&mut geometry, &face, 3, 0.0, false, &[]);
let vertices = &geometry.opaque_vertices;
assert_eq!(vertices.len(), 4);
assert_eq!(
    vertices.iter().map(|v| v.world_light()).collect::<Vec<_>>(),
    [(0, 15), (0, 7), (6, 0), (15, 0)],
    "every corner samples its own light map texel"
);
// The `up` face shade is 1.0, so each corner's albedo is its AO step:
// 1.0, 0.8, 0.4 and Vanilla's darkest 0.2.
for (vertex, want) in vertices.iter().zip([1.0f32, 0.8, 0.4, 0.2]) {
    let albedo = vertex.albedo()[0];
    assert!((albedo - want).abs() <= 1.0 / 255.0, "{albedo} vs {want}");
}
// The 8-bit packing keeps all four apart: neither the flags byte nor the
// colour collapses two corners onto one record.
let packed: std::collections::BTreeSet<u32> =
    vertices.iter().map(|v| v.packed_albedo).collect();
assert_eq!(packed.len(), 4);
}
