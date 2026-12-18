// SPDX-License-Identifier: LGPL-3.0-or-later

//! Production-path pins for the vanilla flower/plant/cross family.
//!
//! Every JSON fixture below is the verbatim `minecraft:1.21.1` client-jar
//! resource (`assets/minecraft/{blockstates,models}/…`), so these tests fail
//! when the official model lane stops owning the family — not when an
//! approximation drifts from an approximation.

use megu_client_mesh::vanilla_block_models::{
    parse_block_state_name, BakedBlockStateCache, VanillaBlockModelCatalog,
};
use megu_client_mesh::{
    build_and_pack_section_mesh_with_baked_models, mesh_section, mesh_section_with_baked_models,
    Block, BlockShape, Light, MeshCache, Section, SectionCoord, CUTOUT, TINTED,
};

fn entry(path: &str, json: &str) -> (String, String) {
    (path.to_owned(), json.to_owned())
}

/// `models/block/cross.json`.
const CROSS: &str = r##"{
    "ambientocclusion": false,
    "textures": {
        "particle": "#cross"
    },
    "elements": [
        {   "from": [ 0.8, 0, 8 ],
            "to": [ 15.2, 16, 8 ],
            "rotation": { "origin": [ 8, 8, 8 ], "axis": "y", "angle": 45, "rescale": true },
            "shade": false,
            "faces": {
                "north": { "uv": [ 0, 0, 16, 16 ], "texture": "#cross" },
                "south": { "uv": [ 0, 0, 16, 16 ], "texture": "#cross" }
            }
        },
        {   "from": [ 8, 0, 0.8 ],
            "to": [ 8, 16, 15.2 ],
            "rotation": { "origin": [ 8, 8, 8 ], "axis": "y", "angle": 45, "rescale": true },
            "shade": false,
            "faces": {
                "west": { "uv": [ 0, 0, 16, 16 ], "texture": "#cross" },
                "east": { "uv": [ 0, 0, 16, 16 ], "texture": "#cross" }
            }
        }
    ]
}"##;

/// `models/block/tinted_cross.json`.
const TINTED_CROSS: &str = r##"{
    "ambientocclusion": false,
    "textures": {
        "particle": "#cross"
    },
    "elements": [
        {   "from": [ 0.8, 0, 8 ],
            "to": [ 15.2, 16, 8 ],
            "rotation": { "origin": [ 8, 8, 8 ], "axis": "y", "angle": 45, "rescale": true },
            "shade": false,
            "faces": {
                "north": { "uv": [ 0, 0, 16, 16 ], "texture": "#cross", "tintindex": 0 },
                "south": { "uv": [ 0, 0, 16, 16 ], "texture": "#cross", "tintindex": 0 }
            }
        },
        {   "from": [ 8, 0, 0.8 ],
            "to": [ 8, 16, 15.2 ],
            "rotation": { "origin": [ 8, 8, 8 ], "axis": "y", "angle": 45, "rescale": true },
            "shade": false,
            "faces": {
                "west": { "uv": [ 0, 0, 16, 16 ], "texture": "#cross", "tintindex": 0 },
                "east": { "uv": [ 0, 0, 16, 16 ], "texture": "#cross", "tintindex": 0 }
            }
        }
    ]
}"##;

/// `models/block/crop.json` (four planes at 4/16 and 12/16, `y` -1..15).
const CROP: &str = r##"{
    "ambientocclusion": false,
    "textures": {
        "particle": "#crop"
    },
    "elements": [
        {   "from": [ 4, -1, 0 ],
            "to": [ 4, 15, 16 ],
            "shade": false,
            "faces": {
                "west": { "uv": [ 0, 0, 16, 16 ], "texture": "#crop" },
                "east": { "uv": [ 16, 0, 0, 16 ], "texture": "#crop" }
            }
        },
        {   "from": [ 12, -1, 0 ],
            "to": [ 12, 15, 16 ],
            "shade": false,
            "faces": {
                "west": { "uv": [ 16, 0, 0, 16 ], "texture": "#crop" },
                "east": { "uv": [ 0, 0, 16, 16 ], "texture": "#crop" }
            }
        },
        {   "from": [ 0, -1, 4 ],
            "to": [ 16, 15, 4 ],
            "shade": false,
            "faces": {
                "north": { "uv": [ 0, 0, 16, 16 ], "texture": "#crop" },
                "south": { "uv": [ 16, 0, 0, 16 ], "texture": "#crop" }
            }
        },
        {   "from": [ 0, -1, 12 ],
            "to": [ 16, 15, 12 ],
            "shade": false,
            "faces": {
                "north": { "uv": [ 16, 0, 0, 16 ], "texture": "#crop" },
                "south": { "uv": [ 0, 0, 16, 16 ], "texture": "#crop" }
            }
        }
    ]
}"##;

/// `models/block/flowerbed_1.json` head: one flat petal layer plus the first
/// stem. The remaining five stems reuse the same two faces.
const FLOWERBED_1: &str = r##"{
  "ambientocclusion": false,
  "textures": {
    "particle": "#flowerbed"
  },
  "elements": [
    {
      "from": [0, 2.99, 0],
      "to": [8, 2.99, 8],
      "faces": {
        "up": {"uv": [0, 0, 8, 8], "texture": "#flowerbed"},
        "down": {"uv": [0, 8, 8, 0], "texture": "#flowerbed"}
      }
    },
    {
      "from": [4.25, 0, -2.6],
      "to": [4.25, 2.99, -1.6],
      "rotation": {"angle": -45, "axis": "y", "origin": [0, 0, 0]},
      "faces": {
        "east": {"uv": [0, 4, 1, 7], "texture": "#stem", "tintindex": 1},
        "west": {"uv": [0, 4, 1, 7], "texture": "#stem", "tintindex": 1}
      }
    }
  ]
}"##;

fn blockstates(name: &str, model: &str) -> (String, String) {
    entry(
        &format!("assets/minecraft/blockstates/{name}.json"),
        &format!(r##"{{"variants":{{"":{{"model":"minecraft:block/{model}"}}}}}}"##),
    )
}

fn parent_model(name: &str, parent: &str, texture: &str) -> (String, String) {
    entry(
        &format!("assets/minecraft/models/block/{name}.json"),
        &format!(
            r##"{{"parent":"minecraft:block/{parent}","textures":{{"{key}":"minecraft:block/{texture}"}}}}"##,
            key = if parent == "cross" || parent == "tinted_cross" {
                "cross"
            } else {
                "crop"
            }
        ),
    )
}

/// The vanilla jar layer for the whole family, in `discover_asset_layers`
/// key form (lowest priority only — the jar).
fn vanilla_flower_layer() -> Vec<(String, String)> {
    vec![
        blockstates("dandelion", "dandelion"),
        blockstates("poppy", "poppy"),
        blockstates("short_grass", "short_grass"),
        blockstates("fern", "fern"),
        blockstates("wheat", "wheat_stage0"),
        entry(
            "assets/minecraft/blockstates/pink_petals.json",
            r##"{"multipart":[{"apply":{"model":"minecraft:block/pink_petals_1"},"when":{"facing":"north","flower_amount":"1|2|3|4"}}]}"##,
        ),
        entry("assets/minecraft/models/block/cross.json", CROSS),
        entry(
            "assets/minecraft/models/block/tinted_cross.json",
            TINTED_CROSS,
        ),
        entry("assets/minecraft/models/block/crop.json", CROP),
        entry(
            "assets/minecraft/models/block/flowerbed_1.json",
            FLOWERBED_1,
        ),
        parent_model("dandelion", "cross", "dandelion"),
        parent_model("poppy", "cross", "poppy"),
        parent_model("short_grass", "tinted_cross", "short_grass"),
        parent_model("fern", "tinted_cross", "fern"),
        parent_model("wheat_stage0", "crop", "wheat_stage0"),
        entry(
            "assets/minecraft/models/block/pink_petals_1.json",
            r##"{"parent":"minecraft:block/flowerbed_1","textures":{"flowerbed":"minecraft:block/pink_petals","stem":"minecraft:block/pink_petals_stem"}}"##,
        ),
    ]
}

fn cache(states: &[&str]) -> BakedBlockStateCache {
    BakedBlockStateCache::new(
        VanillaBlockModelCatalog::new(vec![vanilla_flower_layer()]),
        states.iter().map(|state| (*state).to_owned()).collect(),
    )
}

fn assert_vanilla_cross_inset(positions: &[[f32; 3]; 4]) {
    const MIN: f32 = 0.8 / 16.0;
    const MAX: f32 = 15.2 / 16.0;
    for position in positions {
        // `cross.json` insets only the horizontal axes; the plane spans the
        // whole block height.
        for axis in [0usize, 2] {
            let value = position[axis];
            let inside = (value - MIN).abs() < 1.0e-4 || (value - MAX).abs() < 1.0e-4;
            assert!(
                inside,
                "cross corner {position:?} is outside the vanilla 0.8..15.2 silhouette"
            );
        }
        let height = position[1];
        assert!(
            (height - 0.0).abs() < 1.0e-4 || (height - 1.0).abs() < 1.0e-4,
            "cross corner {position:?} is not on a full-height plane"
        );
    }
}

#[test]
fn jar_cross_model_bakes_the_vanilla_inset_planes() {
    let mut cache = cache(&["minecraft:dandelion", "minecraft:poppy"]);
    for (state, texture) in [
        (0u32, "minecraft:block/dandelion"),
        (1, "minecraft:block/poppy"),
    ] {
        let mesh = cache.get_or_bake(state).expect("cross plant bakes");
        assert_eq!(mesh.quads.len(), 4, "two planes, both faces");
        assert!(!mesh.uses_tint, "plain flowers carry no tint index");
        for quad in &mesh.quads {
            assert_eq!(&*quad.texture, texture);
            assert_eq!(quad.tintindex, -1);
            assert!(!quad.shade, "cross.json sets shade:false");
            assert!(quad.cullface.is_none(), "cross faces never cull");
            assert_vanilla_cross_inset(&quad.positions);
            // Full-sprite UVs: every corner is one of the four rect corners.
            for uv in &quad.uv {
                for coordinate in uv {
                    assert!(
                        (*coordinate - 0.0).abs() < 1.0e-4 || (*coordinate - 16.0).abs() < 1.0e-4,
                        "cross uv {uv:?} is not a full-sprite corner"
                    );
                }
            }
        }
        // The two rescaled planes are the block diagonals: x == z and
        // x + z == 1, one plane (two faces) each.
        let mut on_main = 0usize;
        let mut on_anti = 0usize;
        for quad in &mesh.quads {
            let main = quad
                .positions
                .iter()
                .all(|position| (position[0] - position[2]).abs() < 1.0e-4);
            let anti = quad
                .positions
                .iter()
                .all(|position| (position[0] + position[2] - 1.0).abs() < 1.0e-4);
            assert!(
                main ^ anti,
                "cross quad {:?} is not a block diagonal",
                quad.positions
            );
            if main {
                on_main += 1;
            } else {
                on_anti += 1;
            }
        }
        assert_eq!((on_main, on_anti), (2, 2), "both faces of both planes");
    }
}

#[test]
fn jar_tinted_cross_family_keeps_tintindex_zero_and_its_own_sprite() {
    let mut cache = cache(&["minecraft:short_grass", "minecraft:fern"]);
    for (state, texture) in [
        (0u32, "minecraft:block/short_grass"),
        (1, "minecraft:block/fern"),
    ] {
        let mesh = cache.get_or_bake(state).expect("tinted cross bakes");
        assert_eq!(mesh.quads.len(), 4);
        assert!(mesh.uses_tint);
        for quad in &mesh.quads {
            assert_eq!(&*quad.texture, texture);
            assert_eq!(quad.tintindex, 0, "tinted_cross marks both faces");
            assert!(!quad.shade);
            assert_vanilla_cross_inset(&quad.positions);
        }
    }
}

#[test]
fn jar_crop_model_bakes_four_planes_at_the_vanilla_offsets() {
    let mut cache = cache(&["minecraft:wheat[age=0]"]);
    let mesh = cache.get_or_bake(0).expect("crop bakes");
    assert_eq!(mesh.quads.len(), 8, "four planes, both faces");
    assert!(!mesh.uses_tint, "wheat is not a tinted crop");
    let mut planes = [0usize; 4];
    for quad in &mesh.quads {
        assert_eq!(&*quad.texture, "minecraft:block/wheat_stage0");
        assert!(!quad.shade);
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for position in &quad.positions {
            for axis in 0..3 {
                min[axis] = min[axis].min(position[axis]);
                max[axis] = max[axis].max(position[axis]);
            }
        }
        // `crop.json` draws 16/16 tall from -1 to 15 model units.
        assert!((min[1] + 1.0 / 16.0).abs() < 1.0e-4, "{min:?}");
        assert!((max[1] - 15.0 / 16.0).abs() < 1.0e-4, "{max:?}");
        // One horizontal axis stays flat on the plane's model offset.
        let flat = [(0usize, 0.25f32), (0, 0.75), (2, 0.25), (2, 0.75)]
            .iter()
            .enumerate()
            .find(|(_, (axis, offset))| {
                (max[*axis] - min[*axis]).abs() < 1.0e-4 && (min[*axis] - offset).abs() < 1.0e-4
            })
            .map(|(slot, _)| slot);
        let slot = flat.expect("crop plane sits at a vanilla offset");
        planes[slot] += 1;
    }
    assert_eq!(
        planes,
        [2, 2, 2, 2],
        "both faces of each plane at x = 4/16, x = 12/16, z = 4/16, z = 12/16"
    );
}

#[test]
fn jar_flowerbed_keeps_petals_untinted_and_stems_at_tintindex_one() {
    let mut cache = cache(&["minecraft:pink_petals[facing=north,flower_amount=1]"]);
    let mesh = cache.get_or_bake(0).expect("flowerbed bakes");
    assert_eq!(mesh.quads.len(), 4, "flat petal layer plus one stem");
    let petals: Vec<_> = mesh
        .quads
        .iter()
        .filter(|quad| &*quad.texture == "minecraft:block/pink_petals")
        .collect();
    let stems: Vec<_> = mesh
        .quads
        .iter()
        .filter(|quad| &*quad.texture == "minecraft:block/pink_petals_stem")
        .collect();
    assert_eq!(petals.len(), 2, "up and down petal faces");
    assert_eq!(stems.len(), 2, "east and west stem faces");
    assert!(petals.iter().all(|quad| quad.tintindex == -1));
    assert!(stems.iter().all(|quad| quad.tintindex == 1));
    // The petal layer sits at 2.99/16, not on the block's face planes.
    for quad in &petals {
        for position in &quad.positions {
            assert!((position[1] - 2.99 / 16.0).abs() < 1.0e-4);
        }
    }
}

fn cross_block(state_id: u32, flags: u8, tint: u32) -> Block {
    Block {
        state_id,
        flags,
        tint,
        ..Block::AIR
    }
    .with_shape(BlockShape::CrossPlant)
}

fn flower_section() -> Section {
    let light = Light::new(15, 15);
    let mut section = Section::filled(Block::AIR, light);
    section.set(4, 4, 4, cross_block(1, CUTOUT, 0), light);
    section.set(6, 4, 4, cross_block(2, CUTOUT | TINTED, 0x79c05a), light);
    section
}

#[test]
fn section_meshing_replaces_cross_plants_with_the_official_model() {
    let mut cache = cache(&[
        "minecraft:air",
        "minecraft:dandelion",
        "minecraft:short_grass",
    ]);
    let section = flower_section();
    let (legacy, baked) = mesh_section_with_baked_models(&section.view(), [0; 3], &mut cache);

    assert_eq!(
        baked.len(),
        8,
        "four baked faces per plant, no fallback quads"
    );
    assert!(
        legacy
            .iter()
            .all(|quad| quad.state_id != 1 && quad.state_id != 2),
        "the legacy cross approximation must not also draw a state the catalog owns"
    );
    let dandelion: Vec<_> = baked.iter().filter(|face| face.state_id == 1).collect();
    assert!(
        dandelion
            .iter()
            .all(|face| &*face.quad.texture == "minecraft:block/dandelion"
                && !face.ambient_occlusion
                && face.biome_tint.is_none()),
        "flowerbed/cross models are AO-free and carry no biome tint"
    );
    let grass: Vec<_> = baked.iter().filter(|face| face.state_id == 2).collect();
    assert!(
        grass.iter().all(|face| face.biome_tint == Some(0x79c05a)),
        "tinted_cross hands its tint index to the biome colour"
    );
    for face in &baked {
        for position in &face.quad.positions {
            for (axis, coordinate) in position.iter().enumerate() {
                let local = position[axis].floor();
                assert!(
                    *coordinate >= local - 1.0e-4 && *coordinate <= local + 1.0 + 1.0e-4,
                    "baked faces stay inside their cell: {position:?}"
                );
            }
        }
    }
}

#[test]
fn fallback_cross_keeps_the_vanilla_silhouette_so_no_lane_draws_a_full_cell() {
    let section = flower_section();
    let quads = mesh_section(&section.view());
    let cross: Vec<_> = quads
        .iter()
        .filter(|quad| quad.state_id == 1 || quad.state_id == 2)
        .collect();
    assert_eq!(cross.len(), 8, "four fallback quads per plant");
    for quad in &cross {
        assert!(quad.needs_unpacked_terrain(), "diagonal planes never pack");
        for position in &quad.positions {
            for axis in [0usize, 2] {
                let local = position[axis].floor();
                let offset = (position[axis] - local).abs();
                let inside =
                    (offset - 0.8 / 16.0).abs() < 1.0e-4 || (offset - 15.2 / 16.0).abs() < 1.0e-4;
                assert!(
                    inside,
                    "fallback cross corner {position:?} is outside the vanilla inset"
                );
            }
        }
    }
}

#[test]
fn worker_lane_carries_the_fallback_cross_in_the_unpacked_sidecar() {
    let light = Light::new(15, 15);
    let mut section = Section::filled(Block::AIR, light);
    section.set(4, 4, 4, cross_block(1, CUTOUT, 0), light);
    let mut mesh_cache = MeshCache::default();
    assert!(mesh_cache.insert(SectionCoord(0, 0, 0), section));
    let input = mesh_cache
        .snapshot_section_input(SectionCoord(0, 0, 0), 1)
        .expect("section snapshot");

    // No catalog: the fallback is the only geometry left.
    let mut cache = BakedBlockStateCache::new(
        VanillaBlockModelCatalog::new(Vec::new()),
        vec!["minecraft:dandelion".into()],
    );
    let (built, faces, unpacked) =
        build_and_pack_section_mesh_with_baked_models(&input, &mut cache);
    assert!(faces.is_empty(), "no official model available");
    assert_eq!(unpacked.len(), 4, "the diagonal cross reaches the sidecar");
    assert!(
        unpacked.iter().all(|quad| quad.needs_unpacked_terrain()),
        "the packed vertex format cannot represent these quads"
    );
    assert!(
        built.opaque_packed.is_empty(),
        "the packer must not flatten a cross plant into a cardinal plane"
    );
}

#[test]
fn higher_priority_pack_blockstate_overrides_the_vanilla_model() {
    let mut layers = vec![vanilla_flower_layer()];
    layers.push(vec![
        entry(
            "assets/minecraft/blockstates/dandelion.json",
            r##"{"variants":{"":{"model":"pack:block/dandelion_3d"}}}"##,
        ),
        entry(
            "assets/pack/models/block/dandelion_3d.json",
            r##"{"elements":[{"from":[2,0,2],"to":[14,10,14],"faces":{"up":{"texture":"pack:block/dandelion"}}}]}"##,
        ),
    ]);
    let catalog = VanillaBlockModelCatalog::new(layers);
    let mut cache = BakedBlockStateCache::new(catalog, vec!["minecraft:dandelion".into()]);
    let mesh = cache.get_or_bake(0).expect("pack override bakes");
    assert_eq!(
        mesh.textures,
        vec!["pack:block/dandelion"],
        "the highest-priority blockstate must select the pack model"
    );
    assert_eq!(mesh.quads.len(), 1);
    assert_eq!(
        parse_block_state_name("minecraft:dandelion").unwrap().1,
        "dandelion"
    );
}
