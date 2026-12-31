// SPDX-License-Identifier: LGPL-3.0-or-later

use std::sync::Arc;
use std::time::Duration;

use megu_client::protocol::DimensionMeta;
use megu_client::world::{
    enrich_state_names_from_blocks_json, BlockAtlasSpriteLookup, BlockTable, WorldState,
};
use megu_client_gpu::mesh_pool::{MeshJob, MeshJobPool, MeshResult};
use megu_client_gpu::renderer::{
    request_gpu_device, skip_without_gpu, ComposedFrame, GpuRenderer, OFFSCREEN_FORMAT,
};
use megu_client_gpu::subworld_render::SubWorldRenderBank;
use megu_client_gpu::Camera;
use megu_client_mesh::atlas::{build_mipmaps_vanilla, AtlasBuilder};
use megu_client_mesh::vanilla_block_models::VanillaBlockModelCatalog;
use megu_client_mesh::{Block, BlockShape, Light, MeshCache, Section, SectionCoord, CUTOUT};

const STONE: u32 = 1;
const STAIRS: u32 = 2;
const FENCE: u32 = 3;
const POPPY: u32 = 4;
const COORD: SectionCoord = SectionCoord(0, 0, 0);

/// Vanilla 1.21.1 `assets/minecraft/models/block/cross.json`, verbatim except
/// for the concrete `cross` texture the flower models normally supply: two
/// thin planes from `0.8..15.2` on the block centre, y-rotated 45° with
/// `rescale: true`, shade off on both sides and ambient occlusion disabled.
/// Reproducing it here keeps the official cross geometry under test without
/// a client JAR, and any drift from vanilla geometry makes these tests fail.
const VANILLA_CROSS: &str = r##"{
    "ambientocclusion": false,
    "textures": { "cross": "minecraft:block/poppy" },
    "elements": [
        {
            "from": [0.8, 0, 8],
            "to": [15.2, 16, 8],
            "rotation": { "origin": [8, 8, 8], "axis": "y", "angle": 45, "rescale": true },
            "shade": false,
            "faces": {
                "north": { "uv": [0, 0, 16, 16], "texture": "#cross" },
                "south": { "uv": [0, 0, 16, 16], "texture": "#cross" }
            }
        },
        {
            "from": [8, 0, 0.8],
            "to": [8, 16, 15.2],
            "rotation": { "origin": [8, 8, 8], "axis": "y", "angle": 45, "rescale": true },
            "shade": false,
            "faces": {
                "west": { "uv": [0, 0, 16, 16], "texture": "#cross" },
                "east": { "uv": [0, 0, 16, 16], "texture": "#cross" }
            }
        }
    ]
}"##;

fn entry(path: &str, json: &str) -> (String, String) {
    (path.to_owned(), json.to_owned())
}

fn cube_model(texture: &str) -> String {
    format!(
        r##"{{"textures":{{"all":"{texture}"}},"elements":[{{"from":[0,0,0],"to":[16,16,16],"faces":{{"down":{{"texture":"#all","cullface":"down"}},"up":{{"texture":"#all","cullface":"up"}},"north":{{"texture":"#all","cullface":"north"}},"south":{{"texture":"#all","cullface":"south"}},"west":{{"texture":"#all","cullface":"west"}},"east":{{"texture":"#all","cullface":"east"}}}}}}]}}"##
    )
}

fn synthetic_catalog() -> VanillaBlockModelCatalog {
    VanillaBlockModelCatalog::new(vec![vec![
        entry(
            "assets/minecraft/blockstates/stone.json",
            r##"{"variants":{"":{"model":"minecraft:block/stone"}}}"##,
        ),
        entry(
            "assets/minecraft/blockstates/oak_stairs.json",
            r##"{"variants":{"facing=east,half=bottom,shape=straight":{"model":"minecraft:block/oak_stairs"}}}"##,
        ),
        entry(
            "assets/minecraft/blockstates/oak_fence.json",
            r##"{"multipart":[{"apply":{"model":"minecraft:block/fence_post"}},{"when":{"north":"true"},"apply":{"model":"minecraft:block/fence_north"}},{"when":{"south":"true"},"apply":{"model":"minecraft:block/fence_south"}}]}"##,
        ),
        entry(
            "assets/minecraft/models/block/stone.json",
            &cube_model("minecraft:block/stone"),
        ),
        entry(
            "assets/minecraft/models/block/oak_stairs.json",
            r##"{"textures":{"side":"minecraft:block/oak_planks"},"elements":[{"from":[0,0,0],"to":[16,8,16],"faces":{"up":{"texture":"#side"},"north":{"texture":"#side"}}},{"from":[8,8,0],"to":[16,16,16],"faces":{"up":{"texture":"#side"},"east":{"texture":"#side"}}}]}"##,
        ),
        entry(
            "assets/minecraft/models/block/fence_post.json",
            r##"{"textures":{"side":"minecraft:block/oak_planks"},"elements":[{"from":[6,0,6],"to":[10,16,10],"faces":{"up":{"texture":"#side"},"north":{"texture":"#side"},"east":{"texture":"#side"}}}]}"##,
        ),
        entry(
            "assets/minecraft/models/block/fence_north.json",
            r##"{"textures":{"side":"minecraft:block/oak_planks"},"elements":[{"from":[7,6,0],"to":[9,9,6],"faces":{"up":{"texture":"#side"},"north":{"texture":"#side"}}}]}"##,
        ),
        entry(
            "assets/minecraft/models/block/fence_south.json",
            r##"{"textures":{"side":"minecraft:block/oak_planks"},"elements":[{"from":[7,12,10],"to":[9,15,16],"faces":{"up":{"texture":"#side"},"south":{"texture":"#side"}}}]}"##,
        ),
    ]])
}

fn state_names() -> Arc<[String]> {
    vec![
        "minecraft:air".to_owned(),
        "minecraft:stone".to_owned(),
        "minecraft:oak_stairs[facing=east,half=bottom,shape=straight]".to_owned(),
        "minecraft:oak_fence[north=true,east=false,south=true,west=false]".to_owned(),
    ]
    .into()
}

/// The same state table plus the poppy entry a flower needs to reach the
/// baked lane: without it the catalog cannot resolve state [`POPPY`] and the
/// state falls back to the legacy crossing planes.
fn cross_plant_state_names() -> Arc<[String]> {
    vec![
        "minecraft:air".to_owned(),
        "minecraft:stone".to_owned(),
        "minecraft:oak_stairs[facing=east,half=bottom,shape=straight]".to_owned(),
        "minecraft:oak_fence[north=true,east=false,south=true,west=false]".to_owned(),
        "minecraft:poppy".to_owned(),
    ]
    .into()
}

/// Uniform poppy → `block/cross`, the shape every vanilla flower ships.
fn cross_plant_catalog() -> VanillaBlockModelCatalog {
    VanillaBlockModelCatalog::new(vec![vec![
        entry(
            "assets/minecraft/blockstates/poppy.json",
            r##"{"variants":{"":{"model":"minecraft:block/cross"}}}"##,
        ),
        entry("assets/minecraft/models/block/cross.json", VANILLA_CROSS),
    ]])
}

fn stone_block() -> Block {
    Block::opaque_cube(STONE)
}

fn stair_block() -> Block {
    Block {
        state_id: STAIRS,
        flags: CUTOUT,
        ..Block::AIR
    }
    .with_shape(BlockShape::Stair)
}

fn fence_block() -> Block {
    Block {
        state_id: FENCE,
        flags: CUTOUT,
        ..Block::AIR
    }
    .with_shape(BlockShape::FencePost)
}

fn cross_plant_block() -> Block {
    Block {
        state_id: POPPY,
        flags: CUTOUT,
        ..Block::AIR
    }
    .with_shape(BlockShape::CrossPlant)
}

fn test_section() -> Section {
    let light = Light::new(0, 15);
    let mut section = Section::filled(Block::AIR, light);
    section.set(2, 2, 2, stair_block(), light);
    section.set(6, 2, 2, fence_block(), light);
    section.set(10, 2, 2, stone_block(), light);
    section.set(13, 2, 2, cross_plant_block(), light);
    section
}

fn snapshot_input() -> megu_client_mesh::SectionMeshInput {
    snapshot_input_for(test_section())
}

fn snapshot_input_for(section: Section) -> megu_client_mesh::SectionMeshInput {
    let mut cache = MeshCache::default();
    assert!(cache.insert(COORD, section));
    cache
        .snapshot_section_input(COORD, 7)
        .expect("inserted section snapshots")
}

fn cube_classified_fallback_section() -> Section {
    let light = Light::new(0, 15);
    let mut section = Section::filled(Block::AIR, light);
    section.set(2, 2, 2, Block::opaque_cube(STAIRS), light);
    section.set(6, 2, 2, Block::opaque_cube(FENCE), light);
    section.set(10, 2, 2, stone_block(), light);
    section
}

fn stone_only_section() -> Section {
    let light = Light::new(0, 15);
    let mut section = Section::filled(Block::AIR, light);
    section.set(10, 2, 2, stone_block(), light);
    section
}

/// One poppy and nothing else, so every quad the worker emits belongs to the
/// plant whose lane the caller is asserting.
fn cross_plant_section() -> Section {
    let light = Light::new(0, 15);
    let mut section = Section::filled(Block::AIR, light);
    section.set(13, 2, 2, cross_plant_block(), light);
    section
}

fn wait_for_mesh(
    pool: &MeshJobPool,
) -> (
    megu_client_mesh::BuiltSectionMesh,
    Option<megu_client_gpu::mesh_pool::BakedSectionMeshResult>,
) {
    let mut out = None;
    for _ in 0..500 {
        pool.drain(|result| {
            if let MeshResult::SectionMesh { built, baked } = result {
                out = Some((built, baked));
            }
        });
        if out.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    out.expect("worker returned a section mesh")
}

fn baked_faces(
    baked: Option<megu_client_gpu::mesh_pool::BakedSectionMeshResult>,
) -> Vec<megu_client_mesh::BakedTerrainFace> {
    baked.map(|r| r.faces).unwrap_or_default()
}

/// Both shaped-terrain sidecars one worker run produced: official model faces
/// and the fallback quads the packed stream cannot represent.
fn split_shaped(
    baked: Option<megu_client_gpu::mesh_pool::BakedSectionMeshResult>,
) -> (
    Vec<megu_client_mesh::BakedTerrainFace>,
    Vec<megu_client_mesh::Quad>,
) {
    match baked {
        Some(r) => (r.faces, r.unpacked),
        None => (Vec::new(), Vec::new()),
    }
}

fn block_table() -> BlockTable {
    let json = r##"{
        "blocks": [
            ["minecraft:air", 0, 1],
            ["minecraft:stone", 1, 1],
            ["minecraft:oak_stairs[facing=east,half=bottom,shape=straight]", 2, 1],
            ["minecraft:oak_fence[north=true,east=false,south=true,west=false]", 3, 1],
            ["minecraft:poppy", 4, 1]
        ],
        "flags": [1, 8, 8, 8, 8],
        "full_sides": [0, 63, 0, 0, 0],
        "shapes": [{"min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 1.0]}],
        "collision_shapes": [[], [0], [0], [0], []]
    }"##;
    BlockTable::from_json_bytes(json.as_bytes()).expect("synthetic block table")
}

fn sprite_lookup() -> BlockAtlasSpriteLookup {
    Arc::new(|texture: &str| {
        matches!(
            texture,
            "minecraft:block/stone" | "minecraft:block/oak_planks"
        )
        .then_some(0)
    })
}

fn world_with_catalog() -> WorldState {
    let mut world = WorldState::new(DimensionMeta::default(), block_table());
    assert!(!world.has_block_model_catalog());
    world.set_block_model_catalog(Arc::new(synthetic_catalog()), sprite_lookup());
    assert!(world.has_block_model_catalog());
    assert!(world.block_model_catalog().is_some());
    world
}

#[test]
fn world_state_emits_baked_stair_and_fence_geometry_when_catalog_is_attached() {
    let mut world = world_with_catalog();
    assert!(world.mesh_cache.insert(COORD, test_section()));

    let rebuilt = world
        .rebuild_dirty_bounded(8, [8.0, 8.0, 8.0])
        .expect("synchronous world rebuild");
    assert_eq!(rebuilt, 1);

    let baked = world
        .baked_terrain_faces(COORD)
        .expect("shaped baked sidecar retained");
    let stair_faces = baked.iter().filter(|face| face.state_id == STAIRS).count();
    let fence_faces = baked.iter().filter(|face| face.state_id == FENCE).count();
    assert_eq!(
        stair_faces, 4,
        "two stair cuboids emit their authored faces"
    );
    assert_eq!(
        fence_faces, 7,
        "post plus north/south fence connectors emit their authored faces"
    );
    assert!(
        baked.iter().all(|face| face.state_id != STONE),
        "certified full-cube stone stayed on the greedy fast path"
    );
    assert!(
        baked
            .iter()
            .all(|face| &*face.quad.texture == "minecraft:block/oak_planks"),
        "baked faces resolve the model texture reference"
    );
    assert!(
        world
            .packed_mesh(COORD)
            .is_some_and(|packed| !packed.is_empty()),
        "stone remained represented in the legacy packed stream"
    );
    assert!(
        world
            .unpacked_terrain_quads(COORD)
            .is_some_and(|quads| !quads.is_empty()),
        "catalog-missing cross-plant geometry stayed in the unpacked sidecar"
    );
}

fn world_with_inserted(section: Section, catalog: bool) -> WorldState {
    let mut world = if catalog {
        world_with_catalog()
    } else {
        WorldState::new(DimensionMeta::default(), block_table())
    };
    assert!(world.mesh_cache.insert(COORD, section));
    assert_eq!(
        world
            .rebuild_dirty_bounded(8, [8.0, 8.0, 8.0])
            .expect("synchronous world rebuild"),
        1
    );
    world
}

/// Task 1B: after the GPU upload commits, `release_uploaded_section_cpu_copies`
/// must free both shaped sidecars (`baked_terrain`, `unpacked_terrain`) while
/// keeping the mesh revision and translucent re-sort metadata, and a later
/// re-mesh + upload must re-derive and release them again without drawing loss.
#[test]
fn release_uploaded_section_cpu_copies_drops_shaped_sidecars_and_rebuilds() {
    let mut world = world_with_catalog();
    assert!(world.mesh_cache.insert(COORD, test_section()));
    assert_eq!(
        world
            .rebuild_dirty_bounded(8, [8.0, 8.0, 8.0])
            .expect("synchronous world rebuild"),
        1
    );
    let baked_faces = world
        .baked_terrain_faces(COORD)
        .expect("baked sidecar present before upload")
        .len();
    let unpacked_quads = world
        .unpacked_terrain_quads(COORD)
        .expect("unpacked sidecar present before upload")
        .len();
    assert!(baked_faces > 0 && unpacked_quads > 0);
    let revision = world.section_mesh_revision(COORD).expect("meshed revision");

    let freed = world.release_uploaded_section_cpu_copies(COORD);
    assert!(
        freed
            >= baked_faces * std::mem::size_of::<megu_client_mesh::BakedTerrainFace>()
                + unpacked_quads * std::mem::size_of::<megu_client_mesh::Quad>(),
        "freed bytes include the baked and unpacked shaped sidecars"
    );
    assert!(world.baked_terrain_faces(COORD).is_none());
    assert!(world.unpacked_terrain_quads(COORD).is_none());
    assert_eq!(world.packed_mesh_count(), 0);
    assert_eq!(
        world.section_mesh_revision(COORD),
        Some(revision),
        "release keeps the VRAM mesh revision intact"
    );
    assert_eq!(
        world.release_uploaded_section_cpu_copies(COORD),
        0,
        "idempotent second drain"
    );

    // Re-edit / re-mesh re-derives the shaped sidecars; the next upload can
    // release them again without resurrecting stale CPU copies.
    assert!(world.mesh_cache.mark_dirty(COORD));
    assert_eq!(
        world
            .rebuild_dirty_bounded(8, [8.0, 8.0, 8.0])
            .expect("rebuild after re-edit"),
        1
    );
    assert_eq!(
        world.baked_terrain_faces(COORD).map(|faces| faces.len()),
        Some(baked_faces)
    );
    assert_eq!(
        world.unpacked_terrain_quads(COORD).map(|quads| quads.len()),
        Some(unpacked_quads)
    );
    let new_revision = world.section_mesh_revision(COORD).expect("new revision");
    assert!(new_revision > revision);
    assert!(world.release_uploaded_section_cpu_copies(COORD) > 0);
    assert!(world.baked_terrain_faces(COORD).is_none());
    assert!(world.unpacked_terrain_quads(COORD).is_none());
    assert_eq!(world.section_mesh_revision(COORD), Some(new_revision));
}

#[test]
fn world_state_stone_fast_path_is_identical_with_and_without_catalog() {
    let with_catalog = world_with_inserted(stone_only_section(), true);
    let without_catalog = world_with_inserted(stone_only_section(), false);

    assert!(with_catalog.baked_terrain_faces(COORD).is_none());
    assert_eq!(
        with_catalog.packed_mesh(COORD),
        without_catalog.packed_mesh(COORD)
    );
    assert_eq!(
        with_catalog.direction_buckets(COORD),
        without_catalog.direction_buckets(COORD)
    );
}

#[test]
fn world_state_without_catalog_uses_plain_fallback_and_no_baked_sidecar() {
    let world = world_with_inserted(cube_classified_fallback_section(), false);

    assert!(!world.has_block_model_catalog());
    assert!(world.block_model_catalog().is_none());
    assert!(world.baked_terrain_faces(COORD).is_none());
    assert!(
        world
            .packed_mesh(COORD)
            .is_some_and(|packed| !packed.is_empty()),
        "plain fallback still packs shaped/cube terrain"
    );
}

#[test]
fn mesh_pool_emits_baked_stair_and_fence_geometry_when_catalog_is_attached() {
    let mut pool = MeshJobPool::new(1);
    pool.set_block_model_catalog(Some(Arc::new(synthetic_catalog())), state_names());
    assert!(pool.try_submit(MeshJob::SectionMesh {
        input: snapshot_input(),
    }));

    let (built, baked_res) = wait_for_mesh(&pool);
    let baked = baked_faces(baked_res);

    assert_eq!(built.coord, COORD);
    assert_eq!(built.revision, 7);
    assert!(!built.opaque_packed.is_empty());
    let stair_faces = baked.iter().filter(|face| face.state_id == STAIRS).count();
    let fence_faces = baked.iter().filter(|face| face.state_id == FENCE).count();
    assert_eq!(
        stair_faces, 4,
        "two stair cuboids emit their authored faces"
    );
    assert_eq!(
        fence_faces, 7,
        "post plus north/south fence connectors emit their authored faces"
    );
    assert!(
        baked.iter().all(|face| face.state_id != STONE),
        "certified full-cube stone stayed on the greedy fast path"
    );
    assert!(
        baked
            .iter()
            .all(|face| &*face.quad.texture == "minecraft:block/oak_planks"),
        "baked faces resolve the model texture reference"
    );
    assert!(
        baked.iter().any(|face| face
            .quad
            .positions
            .iter()
            .any(|position| position.iter().any(|axis| axis.fract().abs() > 0.001))),
        "baked sidecar preserves fractional shaped geometry"
    );
}

#[test]
fn mesh_pool_draws_cross_plants_from_the_official_cross_model() {
    let mut pool = MeshJobPool::new(1);
    pool.set_block_model_catalog(Some(Arc::new(cross_plant_catalog())), cross_plant_state_names());
    assert!(pool.try_submit(MeshJob::SectionMesh {
        input: snapshot_input_for(cross_plant_section()),
    }));

    let (built, baked_res) = wait_for_mesh(&pool);
    let (faces, unpacked) = split_shaped(baked_res);

    assert_eq!(
        faces.len(),
        4,
        "cross.json's two elements emit both authored sides"
    );
    assert!(
        faces.iter().all(|face| face.state_id == POPPY),
        "every baked face belongs to the plant state"
    );
    assert!(
        faces
            .iter()
            .all(|face| &*face.quad.texture == "minecraft:block/poppy"),
        "baked faces resolve the flower's `cross` texture"
    );
    assert!(
        faces.iter().all(|face| !face.quad.shade),
        "cross.json's `shade: false` survives the bake"
    );
    assert!(
        faces.iter().all(|face| !face.ambient_occlusion),
        "cross.json's `ambientocclusion: false` survives the bake"
    );
    assert!(
        faces.iter().all(|face| face.quad.positions.iter().all(|position| {
            [position[0].fract(), position[2].fract()]
                .iter()
                .all(|fraction| (0.04..=0.96).contains(fraction))
        })),
        "cross.json's 0.8..15.2 inset survives the 45° rescale"
    );
    assert!(
        unpacked.is_empty(),
        "the legacy crossing planes must not ship beside the official model"
    );
    assert!(
        built.opaque_packed.is_empty(),
        "the official model replaces the packed cardinal-plane cross"
    );
}

#[test]
fn mesh_pool_ships_a_catalog_missing_cross_plant_as_unpacked_geometry() {
    let mut pool = MeshJobPool::new(1);
    pool.set_block_model_catalog(Some(Arc::new(synthetic_catalog())), cross_plant_state_names());
    assert!(pool.try_submit(MeshJob::SectionMesh {
        input: snapshot_input_for(cross_plant_section()),
    }));

    let (built, baked_res) = wait_for_mesh(&pool);
    let (faces, unpacked) = split_shaped(baked_res);

    assert!(
        faces.is_empty(),
        "the synthetic catalog has no poppy model to bake"
    );
    assert_eq!(
        unpacked.len(),
        4,
        "the crossing planes ship as two double-sided quads"
    );
    assert!(
        unpacked.iter().all(|quad| quad.state_id == POPPY),
        "fallback quads keep the plant state"
    );
    assert!(
        unpacked.iter().all(|quad| quad.positions.iter().all(|position| {
            [position[0].fract(), position[2].fract()]
                .iter()
                .all(|fraction| (0.04..=0.96).contains(fraction))
        })),
        "the fallback keeps vanilla's 0.8..15.2 inset instead of spanning the cell"
    );
    assert!(
        built.opaque_packed.is_empty(),
        "a crossing plane is not cardinal, so the packed stream must stay empty"
    );
}

#[test]
fn mesh_pool_stone_fast_path_is_identical_with_and_without_catalog() {
    let mut baked_pool = MeshJobPool::new(1);
    baked_pool.set_block_model_catalog(Some(Arc::new(synthetic_catalog())), state_names());
    assert!(baked_pool.try_submit(MeshJob::SectionMesh {
        input: snapshot_input_for(stone_only_section()),
    }));
    let (with_catalog, baked_res) = wait_for_mesh(&baked_pool);
    assert!(
        baked_faces(baked_res).is_empty(),
        "certified stone cube emitted no replacement faces"
    );

    let plain_pool = MeshJobPool::new(1);
    assert!(plain_pool.try_submit(MeshJob::SectionMesh {
        input: snapshot_input_for(stone_only_section()),
    }));
    let (without_catalog, _) = wait_for_mesh(&plain_pool);

    assert_eq!(with_catalog.opaque_packed, without_catalog.opaque_packed);
    assert_eq!(with_catalog.occluder_quads, without_catalog.occluder_quads);
    assert_eq!(
        with_catalog.visibility_mask,
        without_catalog.visibility_mask
    );
}

#[test]
fn mesh_pool_without_catalog_uses_plain_fallback_and_emits_no_baked_sidecar() {
    let pool = MeshJobPool::new(1);
    assert!(pool.try_submit(MeshJob::SectionMesh {
        input: snapshot_input(),
    }));

    let (built, baked_res) = wait_for_mesh(&pool);
    assert!(!built.opaque_packed.is_empty());
    assert!(baked_faces(baked_res).is_empty());
}

#[test]
fn enrich_state_names_expands_properties_in_exact_vanilla_cartesian_order() {
    let blocks_json = r##"[
        {"name":"oak_stairs","minStateId":2,"maxStateId":17,"states":[
            {"name":"facing","type":"enum","values":["north","east"],"num_values":2},
            {"name":"half","type":"enum","values":["bottom","top"],"num_values":2},
            {"name":"shape","type":"enum","values":["straight","inner_left"],"num_values":2},
            {"name":"waterlogged","type":"bool","values":["false","true"],"num_values":2}
        ]},
        {"name":"oak_fence","minStateId":18,"maxStateId":49,"states":[
            {"name":"north","type":"bool","values":["false","true"],"num_values":2},
            {"name":"east","type":"bool","values":["false","true"],"num_values":2},
            {"name":"south","type":"bool","values":["false","true"],"num_values":2},
            {"name":"west","type":"bool","values":["false","true"],"num_values":2},
            {"name":"waterlogged","type":"bool","values":["false","true"],"num_values":2}
        ]},
        {"name":"wheat","minStateId":50,"maxStateId":57,"states":[
            {"name":"age","type":"int","values":[0,1,2,3,4,5,6,7],"num_values":8}
        ]}
    ]"##;
    let mut names = vec![String::new(); 58];
    for (index, name) in names.iter_mut().enumerate() {
        *name = format!("state{index}");
    }

    let rewritten = enrich_state_names_from_blocks_json(&mut names, blocks_json.as_bytes())
        .expect("synthetic blocks manifest expands");

    assert_eq!(rewritten, 56);
    assert_eq!(names[0], "state0");
    assert_eq!(
        names[2],
        "minecraft:oak_stairs[facing=north,half=bottom,shape=straight,waterlogged=false]"
    );
    assert_eq!(
        names[3],
        "minecraft:oak_stairs[facing=north,half=bottom,shape=straight,waterlogged=true]"
    );
    assert_eq!(
        names[4],
        "minecraft:oak_stairs[facing=north,half=bottom,shape=inner_left,waterlogged=false]"
    );
    assert_eq!(
        names[6],
        "minecraft:oak_stairs[facing=north,half=top,shape=straight,waterlogged=false]"
    );
    assert_eq!(
        names[10],
        "minecraft:oak_stairs[facing=east,half=bottom,shape=straight,waterlogged=false]"
    );
    assert_eq!(
        names[18],
        "minecraft:oak_fence[east=false,north=false,south=false,waterlogged=false,west=false]"
    );
    assert_eq!(
        names[19],
        "minecraft:oak_fence[east=false,north=false,south=false,waterlogged=true,west=false]"
    );
    assert_eq!(
        names[20],
        "minecraft:oak_fence[east=false,north=false,south=false,waterlogged=false,west=true]"
    );
    assert_eq!(
        names[24],
        "minecraft:oak_fence[east=false,north=false,south=true,waterlogged=false,west=true]"
    );
    assert_eq!(
        names[34],
        "minecraft:oak_fence[east=false,north=true,south=false,waterlogged=false,west=false]"
    );
    assert_eq!(names[50], "minecraft:wheat[age=0]");
    assert_eq!(names[57], "minecraft:wheat[age=7]");
}

fn tiny_block_atlas(renderer: &mut GpuRenderer) {
    let mut builder = AtlasBuilder::for_blocks();
    builder.set_mip_levels(4).expect("block atlas mip level");
    let brown = [132, 84, 38, 255].repeat(16 * 16);
    let gray = [120, 120, 124, 255].repeat(16 * 16);
    let poppy = (0usize..16 * 16)
        .flat_map(|index| {
            if (index / 16).abs_diff(8) <= 1 || (index % 16).abs_diff(8) <= 1 {
                [196, 24, 24, 255]
            } else {
                [0, 0, 0, 0]
            }
        })
        .collect::<Vec<_>>();
    builder
        .add("minecraft:block/oak_planks", 16, 16, brown)
        .expect("oak atlas sprite");
    builder
        .add("minecraft:block/stone", 16, 16, gray)
        .expect("stone atlas sprite");
    builder
        .add("minecraft:block/poppy", 16, 16, poppy)
        .expect("cutout poppy atlas sprite");
    let atlas = builder.build().expect("tiny block atlas");
    let mips = build_mipmaps_vanilla(&atlas, atlas.max_mip_levels()).expect("atlas mips");
    renderer
        .upload_block_atlas(&atlas, &mips)
        .expect("upload atlas");
    renderer
        .set_block_state_sprites(&[
            (STONE, "minecraft:block/stone"),
            (STAIRS, "minecraft:block/oak_planks"),
            (FENCE, "minecraft:block/oak_planks"),
            (4, "minecraft:block/poppy"),
        ])
        .expect("state sprite table");
}

fn render_baked_frame(renderer: &mut GpuRenderer, camera: &Camera) -> Vec<u8> {
    let mut bank = SubWorldRenderBank::new();
    let atmosphere = megu_client_gpu::atmosphere::BiomeAtmosphereBlender::new(
        megu_client_gpu::atmosphere::AtmosphereParams::default(),
    );
    let fades = megu_client_gpu::atmosphere::ChunkFadeTracker::new();
    renderer
        .render_offscreen_composed_frame(
            96,
            96,
            camera,
            &mut ComposedFrame {
                subworlds: &mut bank,
                lights: &[],
                atmosphere: &atmosphere,
                chunk_fades: &fades,
                ui_rgba: None,
                world_revision: 1,
                world_time_ticks: 6000,
            },
        )
        .expect("shaped terrain visual frame")
}

fn changed_pixels(baseline: &[u8], changed: &[u8]) -> usize {
    let (baseline, baseline_tail) = baseline.as_chunks::<4>();
    let (changed, changed_tail) = changed.as_chunks::<4>();
    assert!(baseline_tail.is_empty() && changed_tail.is_empty());
    baseline
        .iter()
        .zip(changed.iter())
        .filter(|(before, after)| before != after)
        .count()
}

#[test]
fn gpu_renderer_uploads_and_draws_baked_shaped_terrain_faces() {
    let Ok(ctx) = request_gpu_device(megu_client_mesh::RenderBackendPreference::Auto, None, None)
    else {
        skip_without_gpu("shaped terrain GPU test: no wgpu adapter available");
        return;
    };
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    tiny_block_atlas(&mut renderer);
    let camera = Camera {
        position: [8.0, 8.0, 24.0],
        yaw_deg: 0.0,
        pitch_deg: -8.0,
        far: 128.0,
        ..Camera::default()
    };
    let baseline = render_baked_frame(&mut renderer, &camera);

    let mut world = world_with_catalog();
    assert!(world.mesh_cache.insert(COORD, test_section()));
    assert_eq!(
        world
            .rebuild_dirty_bounded(8, [8.0, 8.0, 8.0])
            .expect("world mesh rebuild"),
        1
    );
    assert!(world
        .baked_terrain_faces(COORD)
        .is_some_and(|faces| !faces.is_empty()));

    assert_eq!(renderer.shaped_terrain_entry_count(), 0);
    assert!(renderer.update_live_terrain(&world) > 0);
    assert!(
        renderer.shaped_terrain_entry_count() > 0,
        "baked stair/fence sidecar produced shaped draw entries"
    );
    assert_eq!(
        renderer.shaped_terrain_vertex_count(),
        60,
        "11 baked stair/fence quads plus four unpacked cross-plant quads stage 15 quads/60 vertices"
    );
    let shaped = render_baked_frame(&mut renderer, &camera);
    assert!(
        renderer.shaped_terrain_gpu_entry_count() > 0,
        "shaped entries uploaded into GPU-side vertex/index buffers"
    );
    let changed = changed_pixels(&baseline, &shaped);
    assert!(
        changed > 16,
        "shaped baked terrain must rasterize visible pixels, got {changed}"
    );
}

// ---------------------------------------------------------------------------
// The dual-path class: the synchronous world lane and the worker/streaming lane
// must describe the same geometry for one section revision.
// ---------------------------------------------------------------------------
//
// One shipped bug was this class: `build_and_pack_section_mesh_with_baked_models`
// passed `unpacked = None`, so the worker lane snapped every crossing plant's
// diagonal planes into a packed cardinal quad while the synchronous world lane
// kept them. The per-family tests above can each pass while the two lanes
// disagree, so this corpus drives both lanes over the same inputs and compares
// their outputs.

/// State ids for the dual-path corpus. The names in [`corpus_block_table`] use
/// the same indices.
const WHEAT: u32 = 5;
const PETALS: u32 = 6;
const SLAB: u32 = 7;
const CHEST: u32 = 8;
const WATER_STATE: u32 = 9;
/// A dynamic mod block state past the renderer's 19-bit compact vertex cap.
const DYNAMIC: u32 = 1_200_000;

/// Vanilla 1.21.1 `models/block/crop.json` is `cross.json` with a `crop`
/// texture variable: the same two 45°-rescaled planes on the block centre.
fn crop_like_model(texture: &str) -> String {
    format!(
        r##"{{"ambientocclusion":false,"textures":{{"crop":"{texture}"}},"elements":[
        {{"from":[0.8,0,8],"to":[15.2,16,8],"rotation":{{"origin":[8,8,8],"axis":"y","angle":45,"rescale":true}},"shade":false,"faces":{{"north":{{"uv":[0,0,16,16],"texture":"#crop"}},"south":{{"uv":[0,0,16,16],"texture":"#crop"}}}}}},
        {{"from":[8,0,0.8],"to":[8,16,15.2],"rotation":{{"origin":[8,8,8],"axis":"y","angle":45,"rescale":true}},"shade":false,"faces":{{"west":{{"uv":[0,0,16,16],"texture":"#crop"}},"east":{{"uv":[0,0,16,16],"texture":"#crop"}}}}}}]}}"##
    )
}

/// The catalog the corpus resolves through: every family the two lanes have to
/// agree on, still without a client JAR.
fn corpus_catalog() -> VanillaBlockModelCatalog {
    VanillaBlockModelCatalog::new(vec![vec![
        entry(
            "assets/minecraft/blockstates/stone.json",
            r##"{"variants":{"":{"model":"minecraft:block/stone"}}}"##,
        ),
        entry(
            "assets/minecraft/blockstates/oak_stairs.json",
            r##"{"variants":{"facing=east,half=bottom,shape=straight":{"model":"minecraft:block/oak_stairs"}}}"##,
        ),
        entry(
            "assets/minecraft/blockstates/oak_fence.json",
            r##"{"multipart":[{"apply":{"model":"minecraft:block/fence_post"}},{"when":{"north":"true"},"apply":{"model":"minecraft:block/fence_north"}},{"when":{"south":"true"},"apply":{"model":"minecraft:block/fence_south"}}]}"##,
        ),
        entry(
            "assets/minecraft/blockstates/poppy.json",
            r##"{"variants":{"":{"model":"minecraft:block/cross"}}}"##,
        ),
        entry(
            "assets/minecraft/blockstates/wheat.json",
            r##"{"variants":{"age=3":{"model":"minecraft:block/crop"}}}"##,
        ),
        entry(
            "assets/minecraft/blockstates/pink_petals.json",
            r##"{"variants":{"facing=north,flower_amount=2":{"model":"minecraft:block/flowerbed"}}}"##,
        ),
        entry(
            "assets/minecraft/blockstates/stone_slab.json",
            r##"{"variants":{"type=bottom,waterlogged=false":{"model":"minecraft:block/stone_slab"}}}"##,
        ),
        entry(
            "assets/minecraft/blockstates/chest.json",
            r##"{"variants":{"facing=north,type=single,waterlogged=false":{"model":"minecraft:block/chest"}}}"##,
        ),
        entry(
            "assets/minecraft/models/block/stone.json",
            &cube_model("minecraft:block/stone"),
        ),
        entry(
            "assets/minecraft/models/block/oak_stairs.json",
            r##"{"textures":{"side":"minecraft:block/oak_planks"},"elements":[{"from":[0,0,0],"to":[16,8,16],"faces":{"up":{"texture":"#side"},"north":{"texture":"#side"}}},{"from":[8,8,0],"to":[16,16,16],"faces":{"up":{"texture":"#side"},"east":{"texture":"#side"}}}]}"##,
        ),
        entry(
            "assets/minecraft/models/block/fence_post.json",
            r##"{"textures":{"side":"minecraft:block/oak_planks"},"elements":[{"from":[6,0,6],"to":[10,16,10],"faces":{"up":{"texture":"#side"},"north":{"texture":"#side"},"east":{"texture":"#side"}}}]}"##,
        ),
        entry(
            "assets/minecraft/models/block/fence_north.json",
            r##"{"textures":{"side":"minecraft:block/oak_planks"},"elements":[{"from":[7,6,0],"to":[9,9,6],"faces":{"up":{"texture":"#side"},"north":{"texture":"#side"}}}]}"##,
        ),
        entry(
            "assets/minecraft/models/block/fence_south.json",
            r##"{"textures":{"side":"minecraft:block/oak_planks"},"elements":[{"from":[7,12,10],"to":[9,15,16],"faces":{"up":{"texture":"#side"},"south":{"texture":"#side"}}}]}"##,
        ),
        entry("assets/minecraft/models/block/cross.json", VANILLA_CROSS),
        entry(
            "assets/minecraft/models/block/crop.json",
            &crop_like_model("minecraft:block/wheat_stage7"),
        ),
        // Vanilla `block/flowerbed_*`: one flat quad just above the floor, the
        // petals the packer cannot place on its integer grid.
        entry(
            "assets/minecraft/models/block/flowerbed.json",
            r##"{"ambientocclusion":false,"textures":{"flowerbed":"minecraft:block/pink_petals"},"elements":[{"from":[2,0,2],"to":[14,0.01,14],"shade":false,"faces":{"up":{"uv":[0,0,16,16],"texture":"#flowerbed"},"down":{"uv":[0,0,16,16],"texture":"#flowerbed"}}}]}"##,
        ),
        entry(
            "assets/minecraft/models/block/stone_slab.json",
            r##"{"textures":{"bottom":"minecraft:block/stone","side":"minecraft:block/stone"},"elements":[{"from":[0,0,0],"to":[16,8,16],"faces":{"down":{"texture":"#bottom","cullface":"down"},"up":{"texture":"#bottom"},"north":{"texture":"#side"},"south":{"texture":"#side"},"west":{"texture":"#side"},"east":{"texture":"#side"}}}]}"##,
        ),
        entry(
            "assets/minecraft/models/block/chest.json",
            r##"{"textures":{"chest":"minecraft:block/oak_planks"},"elements":[{"from":[1,0,1],"to":[15,14,15],"faces":{"down":{"texture":"#chest"},"up":{"texture":"#chest"},"north":{"texture":"#chest"},"south":{"texture":"#chest"},"west":{"texture":"#chest"},"east":{"texture":"#chest"}}}]}"##,
        ),
    ]])
}

fn corpus_state_names() -> Arc<[String]> {
    vec![
        "minecraft:air".to_owned(),
        "minecraft:stone".to_owned(),
        "minecraft:oak_stairs[facing=east,half=bottom,shape=straight]".to_owned(),
        "minecraft:oak_fence[north=true,east=false,south=true,west=false]".to_owned(),
        "minecraft:poppy".to_owned(),
        "minecraft:wheat[age=3]".to_owned(),
        "minecraft:pink_petals[facing=north,flower_amount=2]".to_owned(),
        "minecraft:stone_slab[type=bottom,waterlogged=false]".to_owned(),
        "minecraft:chest[facing=north,type=single,waterlogged=false]".to_owned(),
        "minecraft:water[level=0]".to_owned(),
    ]
    .into()
}

fn corpus_block_table() -> BlockTable {
    let json = r##"{
        "blocks": [
            ["minecraft:air", 0, 1],
            ["minecraft:stone", 1, 1],
            ["minecraft:oak_stairs[facing=east,half=bottom,shape=straight]", 2, 1],
            ["minecraft:oak_fence[north=true,east=false,south=true,west=false]", 3, 1],
            ["minecraft:poppy", 4, 1],
            ["minecraft:wheat[age=3]", 5, 1],
            ["minecraft:pink_petals[facing=north,flower_amount=2]", 6, 1],
            ["minecraft:stone_slab[type=bottom,waterlogged=false]", 7, 1],
            ["minecraft:chest[facing=north,type=single,waterlogged=false]", 8, 1],
            ["minecraft:water[level=0]", 9, 1]
        ],
        "flags": [1, 8, 8, 8, 8, 8, 8, 8, 8, 0],
        "full_sides": [0, 63, 0, 0, 0, 0, 0, 0, 0, 0],
        "shapes": [{"min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 1.0]}],
        "collision_shapes": [[], [0], [0], [0], [0], [0], [0], [0], [0], []]
    }"##;
    BlockTable::from_json_bytes(json.as_bytes()).expect("corpus block table")
}

/// One corpus cell: the block a section holds and the family it names.
struct CorpusCell {
    label: &'static str,
    block: Block,
}

fn corpus_cells() -> Vec<CorpusCell> {
    vec![
        CorpusCell {
            label: "official cross plant (poppy)",
            block: cross_plant_block(),
        },
        CorpusCell {
            label: "crop-family plant (wheat age=3)",
            block: Block {
                state_id: WHEAT,
                flags: CUTOUT,
                ..Block::AIR
            }
            .with_shape(BlockShape::CrossPlant),
        },
        CorpusCell {
            label: "floor-plane plant (pink petals)",
            block: Block {
                state_id: PETALS,
                flags: CUTOUT,
                ..Block::AIR
            }
            .with_shape(BlockShape::CrossPlant),
        },
        CorpusCell {
            label: "slab (fractional height)",
            block: Block {
                state_id: SLAB,
                flags: CUTOUT,
                ..Block::AIR
            }
            .with_shape(BlockShape::SlabBottom),
        },
        CorpusCell {
            label: "stairs",
            block: stair_block(),
        },
        CorpusCell {
            label: "fence",
            block: fence_block(),
        },
        CorpusCell {
            label: "BER cell (chest)",
            block: Block {
                state_id: CHEST,
                flags: CUTOUT,
                ..Block::AIR
            },
        },
        CorpusCell {
            label: "fluid cell (water)",
            block: Block {
                state_id: WATER_STATE,
                fluid_kind: megu_client_mesh::WATER,
                fluid_level: 0,
                ..Block::AIR
            },
        },
        CorpusCell {
            label: "dynamic state past the compact cap",
            block: Block::opaque_cube(DYNAMIC),
        },
        CorpusCell {
            label: "opaque cube (stone)",
            block: stone_block(),
        },
    ]
}

/// A section holding exactly one cell, so a lane disagreement names the family.
fn cell_section(block: Block) -> Section {
    let light = Light::new(0, 15);
    let mut section = Section::filled(Block::AIR, light);
    section.set(4, 2, 4, block, light);
    section
}

/// The same cells in one section, so aggregate ordering is compared too.
fn mixed_corpus_section() -> Section {
    let light = Light::new(0, 15);
    let mut section = Section::filled(Block::AIR, light);
    for (index, cell) in corpus_cells().into_iter().enumerate() {
        section.set(1 + index % 8 * 2, 2, 1 + index / 8 * 3, cell.block, light);
    }
    section
}

fn corpus_world(section: Section) -> WorldState {
    let mut world = WorldState::new(DimensionMeta::default(), corpus_block_table());
    world.set_block_model_catalog(Arc::new(corpus_catalog()), sprite_lookup());
    assert!(world.mesh_cache.insert(COORD, section));
    assert_eq!(
        world
            .rebuild_dirty_bounded(8, [8.0, 8.0, 8.0])
            .expect("synchronous world rebuild"),
        1
    );
    world
}

/// What one worker run produced for one section.
struct WorkerOutput {
    built: megu_client_mesh::BuiltSectionMesh,
    faces: Vec<megu_client_mesh::BakedTerrainFace>,
    unpacked: Vec<megu_client_mesh::Quad>,
}

fn worker_output(input: megu_client_mesh::SectionMeshInput) -> WorkerOutput {
    let mut pool = MeshJobPool::new(1);
    pool.set_block_model_catalog(Some(Arc::new(corpus_catalog())), corpus_state_names());
    assert!(pool.try_submit(MeshJob::SectionMesh { input }));
    let (built, baked_res) = wait_for_mesh(&pool);
    let (faces, unpacked) = split_shaped(baked_res);
    WorkerOutput {
        built,
        faces,
        unpacked,
    }
}

fn snapshot_of(section: Section, revision: u64) -> megu_client_mesh::SectionMeshInput {
    let mut cache = MeshCache::default();
    assert!(cache.insert(COORD, section));
    cache
        .snapshot_section_input(COORD, revision)
        .expect("inserted section snapshots")
}

/// The class guard: for one section revision, the synchronous lane's drawable
/// split and the worker lane's must be the same geometry. The worker ships the
/// packed stream plus the sidecars a consumer draws with `append_unpacked_quad`;
/// the world lane ships `packed_mesh` plus `unpacked_terrain_quads`. A lane that
/// flattens, drops or duplicates a quad shows up here whatever family it is.
fn assert_lanes_agree(label: &str, section: Section) {
    let revision = 7;
    let world = corpus_world(section.clone());
    let sync_quads = world.mesh_cache.mesh(COORD).expect("sync quad stream");
    let sync_unpacked = world
        .unpacked_terrain_quads(COORD)
        .map(<[megu_client_mesh::Quad]>::to_vec)
        .unwrap_or_default();
    let sync_faces = world
        .baked_terrain_faces(COORD)
        .map(<[megu_client_mesh::BakedTerrainFace]>::to_vec)
        .unwrap_or_default();

    let worker = worker_output(snapshot_of(section, revision));
    assert_eq!(
        worker.built.coord, COORD,
        "{label}: the two lanes must mesh the same section"
    );
    assert_eq!(
        worker.built.revision, revision,
        "{label}: the two lanes must agree on the revision they describe"
    );

    // 1. Same inventory: every sync quad is drawn exactly once by the worker,
    //    either packed or through the unpacked sidecar.
    let worker_packed_quads = worker.built.opaque_packed.len() / 4;
    let worker_total = worker_packed_quads
        + worker.built.translucent_quads.len()
        + worker.unpacked.len();
    assert_eq!(
        worker_total,
        sync_quads.len(),
        "{label}: the worker lane drew {worker_total} quads \
         ({worker_packed_quads} packed, {} translucent, {} unpacked) but the \
         synchronous lane meshed {}",
        worker.built.translucent_quads.len(),
        worker.unpacked.len(),
        sync_quads.len()
    );

    // 2. Same fallback set: everything the sync lane cannot represent is
    //    shipped verbatim by the worker, in the same order.
    assert_eq!(
        worker.unpacked, sync_unpacked,
        "{label}: the worker's unpacked sidecar must equal the world lane's \
         unpacked terrain (a flattened crossing plant or a dynamic state id \
         past the compact cap lands here)"
    );

    // 3. Same official model faces.
    assert_eq!(
        worker.faces, sync_faces,
        "{label}: both lanes must bake the same official model faces"
    );
}

#[test]
fn both_mesh_lanes_agree_on_the_cross_family_corpus() {
    for cell in corpus_cells() {
        assert_lanes_agree(cell.label, cell_section(cell.block));
    }
}

#[test]
fn both_mesh_lanes_agree_when_every_family_shares_one_section() {
    assert_lanes_agree("mixed corpus section", mixed_corpus_section());
}
