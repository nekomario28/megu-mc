// SPDX-License-Identifier: LGPL-3.0-or-later

use megu_client_mesh::vanilla_block_models::{
    BakedBlockStateCache, VanillaBlockModelCatalog, parse_block_state_name,
};
use megu_client_mesh::{
    Block, BlockShape, CUTOUT, Direction, Layer, Light, Section, TINTED, WATER, WATERLOGGED,
    mesh_section_with_baked_models,
};

fn entry(path: &str, json: &str) -> (String, String) {
    (path.to_owned(), json.to_owned())
}

fn cube_model(texture: &str) -> String {
    format!(
        r##"{{"textures":{{"all":"{texture}"}},"elements":[{{"from":[0,0,0],"to":[16,16,16],"faces":{{"down":{{"texture":"#all","cullface":"down"}},"up":{{"texture":"#all","cullface":"up"}},"north":{{"texture":"#all","cullface":"north"}},"south":{{"texture":"#all","cullface":"south"}},"west":{{"texture":"#all","cullface":"west"}},"east":{{"texture":"#all","cullface":"east"}}}}}}]}}"##
    )
}

#[test]
fn canonical_state_parser_handles_namespace_and_properties() {
    assert_eq!(
        parse_block_state_name(
            "minecraft:oak_stairs[facing=north,half=bottom,shape=straight,waterlogged=false]"
        )
        .unwrap(),
        (
            "minecraft".into(),
            "oak_stairs".into(),
            vec![
                ("facing".into(), "north".into()),
                ("half".into(), "bottom".into()),
                ("shape".into(), "straight".into()),
                ("waterlogged".into(), "false".into()),
            ]
        )
    );
    assert_eq!(
        parse_block_state_name("stone").unwrap(),
        ("minecraft".into(), "stone".into(), vec![])
    );
    assert!(parse_block_state_name("stone[a=1,a=2]").is_err());
}

#[test]
fn variants_match_property_subsets_and_bake_parent_and_rotations() {
    let layers = vec![vec![
        entry(
            "assets/minecraft/blockstates/oak_stairs.json",
            r##"{"variants":{"facing=east":{"model":"minecraft:block/child","x":180,"y":90,"uvlock":true}}}"##,
        ),
        entry(
            "assets/minecraft/models/block/parent.json",
            r##"{"textures":{"side":"minecraft:block/oak_planks"},"elements":[{"from":[0,0,0],"to":[8,8,8],"faces":{"north":{"texture":"#side"}}}]}"##,
        ),
        entry(
            "assets/minecraft/models/block/child.json",
            r##"{"parent":"minecraft:block/parent","textures":{"side":"minecraft:block/oak_stairs"}}"##,
        ),
    ]];
    let catalog = VanillaBlockModelCatalog::new(layers);
    let mut cache = BakedBlockStateCache::new(
        catalog,
        vec!["minecraft:oak_stairs[facing=east,half=top,shape=straight]".into()],
    );
    let mesh = cache.get_or_bake(0).unwrap();
    assert_eq!(mesh.quads.len(), 1);
    assert_eq!(&*mesh.quads[0].texture, "minecraft:block/oak_stairs");
    assert!(!mesh.is_full_opaque_cube);
    assert!(
        mesh.quads[0]
            .positions
            .iter()
            .any(|position| (position[0] - 0.5).abs() > 0.01 || (position[1] - 0.5).abs() > 0.01)
    );
}

#[test]
fn multipart_applies_every_matching_or_and_pipe_selector() {
    let catalog = VanillaBlockModelCatalog::new(vec![vec![
        entry(
            "assets/minecraft/blockstates/oak_fence.json",
            r##"{"multipart":[{"when":{"OR":[{"north":"true"},{"south":"true"}]},"apply":{"model":"minecraft:block/north"}},{"when":{"AND":[{"north":"true"},{"east":"false"}]},"apply":{"model":"minecraft:block/east"}},{"when":{"west":"false|true"},"apply":{"model":"minecraft:block/west"}}]}"##,
        ),
        entry(
            "assets/minecraft/models/block/north.json",
            r##"{"elements":[{"from":[0,0,0],"to":[4,16,4],"faces":{"north":{"texture":"minecraft:block/north"}}}]}"##,
        ),
        entry(
            "assets/minecraft/models/block/east.json",
            r##"{"elements":[{"from":[4,0,0],"to":[8,16,4],"faces":{"east":{"texture":"minecraft:block/east"}}}]}"##,
        ),
        entry(
            "assets/minecraft/models/block/west.json",
            r##"{"elements":[{"from":[8,0,0],"to":[12,16,4],"faces":{"west":{"texture":"minecraft:block/west"}}}]}"##,
        ),
    ]]);
    let mut cache = BakedBlockStateCache::new(
        catalog,
        vec!["minecraft:oak_fence[north=true,east=false,south=true,west=false]".into()],
    );
    let mesh = cache.get_or_bake(0).unwrap();
    assert_eq!(mesh.quads.len(), 3);
    assert_eq!(mesh.textures.len(), 3);
}

#[test]
fn cross_plant_keeps_tint_and_bakes_forty_five_degree_element_rotation() {
    let catalog = VanillaBlockModelCatalog::new(vec![vec![
        entry(
            "assets/minecraft/blockstates/dandelion.json",
            r##"{"variants":{"":{"model":"minecraft:block/cross"}}}"##,
        ),
        entry(
            "assets/minecraft/models/block/cross.json",
            r##"{"textures":{"cross":"minecraft:block/short_grass"},"elements":[{"from":[6,0,7],"to":[10,16,9],"rotation":{"origin":[8,8,8],"axis":"y","angle":45},"faces":{"north":{"texture":"#cross","tintindex":0},"south":{"texture":"#cross","tintindex":0}}}]}"##,
        ),
    ]]);
    let mut cache = BakedBlockStateCache::new(catalog, vec!["minecraft:dandelion".into()]);
    let mesh = cache.get_or_bake(0).unwrap();
    assert_eq!(mesh.quads.len(), 2);
    assert!(mesh.uses_tint);
    assert_eq!(mesh.quads[0].tintindex, 0);
    assert_eq!(mesh.textures, vec!["minecraft:block/short_grass"]);
    assert!(
        mesh.quads[0]
            .positions
            .iter()
            .any(|position| (position[0] - 0.5).abs() > 0.02)
    );
}

#[test]
fn higher_priority_resource_pack_model_replaces_vanilla_cleanly() {
    let catalog = VanillaBlockModelCatalog::new(vec![
        vec![
            entry(
                "assets/minecraft/blockstates/stone.json",
                r##"{"variants":{"":{"model":"minecraft:block/stone"}}}"##,
            ),
            entry(
                "assets/minecraft/models/block/stone.json",
                &cube_model("minecraft:block/stone"),
            ),
        ],
        vec![entry(
            "assets/minecraft/models/block/stone.json",
            r##"{"elements":[{"from":[0,0,0],"to":[8,16,16],"faces":{"west":{"texture":"pack:block/replacement"}}}]}"##,
        )],
    ]);
    let mut cache = BakedBlockStateCache::new(catalog, vec!["minecraft:stone".into()]);
    let mesh = cache.get_or_bake(0).unwrap();
    assert_eq!(mesh.quads.len(), 1);
    assert_eq!(mesh.textures, vec!["pack:block/replacement"]);
    assert!(!mesh.is_full_opaque_cube);
}

#[test]
fn state_cache_retains_hits_and_misses_and_classifies_full_cubes() {
    let catalog = VanillaBlockModelCatalog::new(vec![vec![
        entry(
            "assets/minecraft/blockstates/stone.json",
            r##"{"variants":{"":{"model":"minecraft:block/stone"}}}"##,
        ),
        entry(
            "assets/minecraft/blockstates/oak_stairs.json",
            r##"{"variants":{"":{"model":"minecraft:block/stairs"}}}"##,
        ),
        entry(
            "assets/minecraft/blockstates/glass.json",
            r##"{"variants":{"":{"model":"minecraft:block/glass"}}}"##,
        ),
        entry(
            "assets/minecraft/models/block/stone.json",
            &cube_model("minecraft:block/stone"),
        ),
        entry(
            "assets/minecraft/models/block/glass.json",
            &cube_model("minecraft:block/glass"),
        ),
        entry(
            "assets/minecraft/models/block/stairs.json",
            r##"{"elements":[{"from":[0,0,0],"to":[16,8,16],"faces":{"north":{"texture":"minecraft:block/oak_planks"}}}]}"##,
        ),
    ]]);
    let states = vec![
        "minecraft:stone".into(),
        "minecraft:oak_stairs".into(),
        "missing".into(),
        "minecraft:glass".into(),
    ];
    let mut unclassified = BakedBlockStateCache::new(catalog.clone(), states.clone());
    assert!(!unclassified.get_or_bake(0).unwrap().is_full_opaque_cube);
    let mut cache =
        BakedBlockStateCache::new_with_greedy_material_check(catalog, states, |state, quad| {
            state == 0 && &*quad.texture == "minecraft:block/stone"
        });
    assert!(cache.get_or_bake(0).unwrap().is_full_opaque_cube);
    assert!(cache.get_or_bake(0).unwrap().is_full_opaque_cube);
    assert!(!cache.get_or_bake(1).unwrap().is_full_opaque_cube);
    assert!(cache.is_non_cube_baked(1));
    assert!(cache.get_or_bake(2).is_none());
    assert!(cache.get_or_bake(2).is_none());
    assert!(!cache.get_or_bake(3).unwrap().is_full_opaque_cube);
    let stats = cache.stats();
    assert_eq!(stats.loaded_blockstates, 3);
    assert_eq!(stats.baked_hits, 3);
    assert_eq!(stats.baked_misses, 1);
    assert_eq!(stats.full_cube_fast_paths, 1);

    let mut section = Section::filled(Block::AIR, Light::new(0, 15));
    section.set(0, 0, 0, Block::opaque_cube(0), Light::new(0, 15));
    let (greedy, baked) = mesh_section_with_baked_models(&section.view(), [0; 3], &mut cache);
    assert_eq!(greedy.len(), 6);
    assert!(baked.is_empty());
}

#[test]
fn section_bakes_position_weighted_faces_and_preserves_water_and_face_tint() {
    let catalog = VanillaBlockModelCatalog::new(vec![vec![
        entry(
            "assets/minecraft/blockstates/test.json",
            r##"{"multipart":[
                {"when":{"waterlogged":"true"},"apply":[{"model":"block/tinted","weight":2},{"model":"block/tinted","y":90}]},
                {"apply":{"model":"block/untinted"}}
            ]}"##,
        ),
        entry(
            "assets/minecraft/models/block/tinted.json",
            r##"{"elements":[{"from":[0,0,0],"to":[16,8,16],"faces":{"west":{"texture":"minecraft:block/grass","tintindex":0,"cullface":"west"}}}]}"##,
        ),
        entry(
            "assets/minecraft/models/block/untinted.json",
            r##"{"ambientocclusion":false,"elements":[{"from":[0,0,0],"to":[16,8,16],"faces":{"up":{"texture":"minecraft:block/dirt"}}}]}"##,
        ),
    ]]);
    let mut cache = BakedBlockStateCache::new(catalog, vec!["test[waterlogged=true]".into()]);
    let block = Block {
        flags: CUTOUT | WATERLOGGED | TINTED,
        tint: 0x7cbd6b,
        ..Block::AIR
    }
    .with_shape(BlockShape::SlabBottom);
    assert_eq!(block.shape(), BlockShape::SlabBottom);
    let light = Light::new(3, 12);
    let mut section = Section::filled(Block::AIR, light);
    section.set(2, 4, 6, block, light);
    let legacy_shapes = megu_client_mesh::mesh_section(&section.view());
    assert!(legacy_shapes.iter().any(|face| face.layer == Layer::Cutout
        && face.direction == Direction::Up
        && face.positions[0][1] == 4.5));
    assert!(legacy_shapes.iter().any(|face| face.fluid_kind == WATER));

    let mut directions = std::collections::HashSet::new();
    for origin in (0..20).map(|n| [16 * n, -32, 48]) {
        let (legacy, baked) = mesh_section_with_baked_models(&section.view(), origin, &mut cache);
        assert!(!legacy.is_empty());
        assert!(legacy.iter().all(|face| face.fluid_kind == WATER));
        assert_eq!(baked.len(), 2);
        // Every cell in the fixture carries the same light and none is a full
        // cube, so all four AO corners blend back to the block's own light.
        assert_eq!(baked[0].light, [light; 4]);
        assert_eq!(baked[0].ao, [megu_client_mesh::AO_LEVEL_OPEN; 4]);
        assert!(baked[0].ambient_occlusion);
        assert_eq!(baked[0].biome_tint, Some(block.tint));
        assert_eq!(&*baked[0].quad.texture, "minecraft:block/grass");
        directions.insert(baked[0].quad.cullface.unwrap());
        assert_eq!(baked[1].biome_tint, None);
        // Multipart ambient occlusion follows the first matching selector's
        // model rather than varying per concatenated part.
        assert!(baked[1].ambient_occlusion);
        assert_eq!(&*baked[1].quad.texture, "minecraft:block/dirt");
        assert!(baked[1].quad.positions.iter().all(|point| point[1] == 4.5));
    }
    assert_eq!(directions.len(), 2);
}

#[test]
fn single_state_bake_matches_the_cache_and_keeps_non_cube_shapes() {
    // The crack overlay re-tessellates one state per targeted position, so the
    // standalone bake must agree with the cached section geometry — including
    // a non-cube element box (a bottom slab).
    let layers = vec![vec![
        entry(
            "assets/minecraft/blockstates/oak_slab.json",
            r##"{"variants":{"type=bottom":{"model":"minecraft:block/oak_slab"}}}"##,
        ),
        entry(
            "assets/minecraft/models/block/oak_slab.json",
            r##"{"textures":{"all":"minecraft:block/oak_planks"},"elements":[{"from":[0,0,0],"to":[16,8,16],"faces":{"down":{"texture":"#all","cullface":"down"},"up":{"texture":"#all","cullface":"up"},"north":{"texture":"#all","cullface":"north"},"south":{"texture":"#all","cullface":"south"},"west":{"texture":"#all","cullface":"west"},"east":{"texture":"#all","cullface":"east"}}}]}"##,
        ),
    ]];
    let state = "minecraft:oak_slab[type=bottom]";
    let catalog = VanillaBlockModelCatalog::new(layers.clone());
    let baked = catalog
        .bake_state_quads_at(state, [3, 70, -8])
        .expect("standalone bake");
    let mut cache = BakedBlockStateCache::new(
        VanillaBlockModelCatalog::new(layers),
        vec![state.into()],
    );
    let cached = cache.get_or_bake(0).expect("cached bake");
    assert_eq!(baked.len(), 6, "a slab keeps its six model faces");
    assert_eq!(baked.len(), cached.quads.len());
    assert!(baked
        .iter()
        .all(|quad| quad.positions.iter().all(|position| position[1] <= 0.5)));
    assert!(baked
        .iter()
        .filter_map(|quad| quad.cullface)
        .any(|direction| direction == Direction::Up));
}

#[test]
fn single_state_bake_reports_missing_states_and_selector_positions() {
    let layers = vec![vec![
        entry(
            "assets/minecraft/blockstates/oak_fence.json",
            r##"{"multipart":[{"when":{"north":"true"},"apply":{"model":"minecraft:block/north"}},{"when":{"east":"true"},"apply":{"model":"minecraft:block/east"}}]}"##,
        ),
        entry(
            "assets/minecraft/models/block/north.json",
            r##"{"elements":[{"from":[0,0,0],"to":[4,16,4],"faces":{"north":{"texture":"minecraft:block/north"}}}]}"##,
        ),
        entry(
            "assets/minecraft/models/block/east.json",
            r##"{"elements":[{"from":[12,0,12],"to":[16,16,16],"faces":{"east":{"texture":"minecraft:block/east"}}}]}"##,
        ),
    ]];
    let catalog = VanillaBlockModelCatalog::new(layers);
    assert!(catalog
        .bake_state_quads_at("minecraft:stone", [0; 3])
        .is_none());
    let both = catalog
        .bake_state_quads_at("minecraft:oak_fence[north=true,east=true]", [0; 3])
        .expect("multipart bake");
    assert_eq!(both.len(), 2);
    let single = catalog
        .bake_state_quads_at("minecraft:oak_fence[north=true,east=false]", [0; 3])
        .expect("multipart bake");
    assert_eq!(single.len(), 1);
    assert_eq!(&*single[0].texture, "minecraft:block/north");
}

/// A bottom slab whose `up` face is the only quad, plus the catalog state that
/// resolves it.
fn slab_cache(ambient_occlusion: bool) -> BakedBlockStateCache {
    let flag = if ambient_occlusion {
        ""
    } else {
        r#""ambientocclusion":false,"#
    };
    let catalog = VanillaBlockModelCatalog::new(vec![vec![
        entry(
            "assets/minecraft/blockstates/slab.json",
            r#"{"variants":{"":{"model":"minecraft:block/slab"}}}"#,
        ),
        entry(
            "assets/minecraft/models/block/slab.json",
            &format!(
                r##"{{{flag}"textures":{{"all":"minecraft:block/oak_planks"}},"elements":[{{"from":[0,0,0],"to":[16,8,16],"faces":{{"up":{{"texture":"#all"}}}}}}]}}"##
            ),
        ),
    ]]);
    let mut cache = BakedBlockStateCache::new(catalog, vec!["minecraft:slab".into()]);
    assert!(cache.is_non_cube_baked(0));
    cache
}

/// Nine cells around `(8, 8, 8)` with distinct sky lights. The slab's top quad
/// does not sit on the block's `up` plane, so Vanilla's `bits[0]` is false and
/// `AmbientOcclusionFace` samples the block's own layer.
fn ao_fixture_section() -> (Section, Light) {
    let base = Light::new(0, 15);
    let own = Light::new(0, 6);
    let mut section = Section::filled(Block::AIR, base);
    let block = Block::opaque_cube(0).with_shape(BlockShape::SlabBottom);
    section.set(8, 8, 8, block, own);
    let neighbors: [([usize; 3], u8); 8] = [
        // sides: -u (z-1), +u (z+1), -v (x-1), +v (x+1)
        ([8, 8, 7], 15),
        ([8, 8, 9], 4),
        ([7, 8, 8], 9),
        ([9, 8, 8], 2),
        // diagonals: -u-v, -u+v, +u+v, +u-v
        ([7, 8, 7], 13),
        ([9, 8, 7], 3),
        ([9, 8, 9], 1),
        ([7, 8, 9], 11),
    ];
    for ([x, y, z], sky) in neighbors {
        section.set(x, y, z, Block::AIR, Light::new(0, sky));
    }
    (section, own)
}

/// Audit TM-2/LGHT-1/LGHT-2: a baked model face carries four independently
/// computed corner lights instead of one flat block light.
#[test]
fn baked_faces_carry_four_distinct_corner_lights() {
    let mut cache = slab_cache(true);
    let (section, own) = ao_fixture_section();
    let (_, baked) = mesh_section_with_baked_models(&section.view(), [0, 0, 0], &mut cache);
    assert_eq!(baked.len(), 1, "one slab top quad");
    let face = &baked[0];
    assert!(face.ambient_occlusion);
    // The front cell `(8, 9, 8)` is air (`!isSolidRender`), so Vanilla `gfv$b`
    // takes its light `(0, 15)` as the centre sample. Quad vertices for `up`
    // (`u = z, v = x`) sit at `(+u,-v), (+u,+v), (-u,+v), (-u,-v)`:
    // (4+9+11+15)>>2 = 9, (4+2+1+15)>>2 = 5, (15+2+3+15)>>2 = 8, (15+9+13+15)>>2 = 13.
    assert_eq!(
        face.light.map(|light| light.sky()),
        [9, 5, 8, 13],
        "four different corner samples must stay four different lights"
    );
    assert_eq!(
        face.light.map(|light| light.block()),
        [0; 4],
        "the fixture has no block light to blend"
    );
    assert_ne!(face.light[0], own, "the flat block light is gone");
    // Nothing around the slab is a full cube, so every corner stays open.
    assert_eq!(face.ao, [megu_client_mesh::AO_LEVEL_OPEN; 4]);
}

/// A corner bounded by full cubes keeps its own light but drops to a shaded AO
/// step, independently of the other three corners.
#[test]
fn baked_face_corners_darken_independently_of_their_light() {
    let mut cache = slab_cache(true);
    let (mut section, _) = ao_fixture_section();
    // (8,8,9) and (9,8,8) are the `+u` and `+v` side samples, which belong to
    // AO corner (+u, +v) only: quad corner 1 (`x=1, z=1`) of the `up` face.
    section.set(8, 8, 9, Block::opaque_cube(2), Light::new(0, 4));
    section.set(9, 8, 8, Block::opaque_cube(3), Light::new(0, 2));
    let (_, baked) = mesh_section_with_baked_models(&section.view(), [0, 0, 0], &mut cache);
    let face = &baked[0];
    // Levels count the full-cube samples: the (+u,+v) corner (vertex 1) has two
    // of four (Vanilla's 0.6 step), its neighbours one each, the far corner none.
    assert_eq!(face.ao, [1, 2, 1, 0]);
    // (4 + 2 + 1 + 15) >> 2 truncates to 5, it does not round up to 6.
    assert_eq!(face.light[1].sky(), 5);
}

/// Vanilla `ModelBlockRenderer$AmbientOcclusionFace` (`gfv$b`): `+v` corners
/// `(+u, +v)` and `(-u, +v)` must map to `face_corners` indices `2` and `3`
/// respectively rather than swapping them.
#[test]
fn baked_face_ao_maps_plus_v_corners_without_swapping() {
    let mut cache = slab_cache(true);
    let bright = Light::new(0, 15);
    let mut section = Section::filled(Block::AIR, bright);
    let slab = Block::opaque_cube(0).with_shape(BlockShape::SlabBottom);
    section.set(8, 8, 8, slab, Light::new(0, 6));
    // Place one opaque cube solely at diagonal `(+u, +v) = (9, 8, 9)` (for
    // `Direction::Up`, `u = z` and `v = x`). All gates at `y = 9` are air, so
    // only quad vertex 1 at `[9.0, 8.5, 9.0]` touches this diagonal.
    section.set(9, 8, 9, Block::opaque_cube(2), Light::new(0, 3));

    let (_, baked) = mesh_section_with_baked_models(&section.view(), [0, 0, 0], &mut cache);
    assert_eq!(baked.len(), 1);
    let face = &baked[0];
    assert_eq!(face.quad.positions[1], [9.0, 8.5, 9.0]);
    assert_eq!(face.quad.positions[2], [9.0, 8.5, 8.0]);
    assert_eq!(
        face.ao,
        [0, 1, 0, 0],
        "(+u,+v) vertex 1 must receive corner 2's AO shade, not (-u,+v) vertex 2"
    );
    // Corner `(+u, +v)`: (15 + 15 + 3 + 15) >> 2 = 12; all other corners stay 15.
    assert_eq!(
        face.light.map(Light::sky),
        [15, 12, 15, 15],
        "(+u,+v) vertex 1 must receive corner 2's blended light, not (-u,+v) vertex 2"
    );
}

/// Vanilla `ModelBlockRenderer$AmbientOcclusionFace` (`gfv$b`) centre-light
/// predicate: `bits.get(0) || !frontState.isSolidRender(...)` selects the
/// face-front cell's light; only an inset quad behind a solid-render front
/// block falls back to the block's own cell light.
#[test]
fn baked_face_centre_light_matches_vanilla_is_solid_render_predicate() {
    let own_light = Light::new(0, 4);
    let front_light = Light::new(0, 14);

    // Zero-light neighbours trigger Vanilla `blend`'s zero-substitution so
    // every corner equals the chosen centre light directly.
    let mut slab_cache = slab_cache(true);
    let slab = Block::opaque_cube(0).with_shape(BlockShape::SlabBottom);

    // 1. `!on_plane` + air front (`!isSolidRender`) -> front light.
    let mut air_front = Section::filled(Block::AIR, Light::new(0, 0));
    air_front.set(8, 8, 8, slab, own_light);
    air_front.set(8, 9, 8, Block::AIR, front_light);
    let (_, baked) = mesh_section_with_baked_models(&air_front.view(), [0, 0, 0], &mut slab_cache);
    assert_eq!(baked.len(), 1);
    assert_eq!(
        baked[0].light, [front_light; 4],
        "inset face with air in front must sample front cell light"
    );

    // 2. `!on_plane` + opaque full-cube front (`isSolidRender`) -> own light.
    let mut solid_front = Section::filled(Block::AIR, Light::new(0, 0));
    solid_front.set(8, 8, 8, slab, own_light);
    solid_front.set(8, 9, 8, Block::opaque_cube(2), front_light);
    let (_, baked) =
        mesh_section_with_baked_models(&solid_front.view(), [0, 0, 0], &mut slab_cache);
    assert_eq!(baked.len(), 1);
    assert_eq!(
        baked[0].light, [own_light; 4],
        "inset face behind a solid-render block must fall back to own cell light"
    );

    // 3. `!on_plane` + cutout full-cube front (glass: collision-full, NOT
    // `isSolidRender`) -> front light.
    let mut glass_front = Section::filled(Block::AIR, Light::new(0, 0));
    glass_front.set(8, 8, 8, slab, own_light);
    let glass = Block {
        state_id: 2,
        flags: CUTOUT,
        occlusion: 0,
        ..Block::AIR
    };
    glass_front.set(8, 9, 8, glass, front_light);
    let (_, baked) =
        mesh_section_with_baked_models(&glass_front.view(), [0, 0, 0], &mut slab_cache);
    assert_eq!(baked.len(), 1);
    assert_eq!(
        baked[0].light, [front_light; 4],
        "inset face behind non-solid-render glass must sample front cell light"
    );

    // 4. `on_plane` (`bits.get(0) == true`) + opaque full-cube front -> front light.
    let on_plane_catalog = VanillaBlockModelCatalog::new(vec![vec![
        entry(
            "assets/minecraft/blockstates/top_plate.json",
            r#"{"variants":{"":{"model":"minecraft:block/top_plate"}}}"#,
        ),
        entry(
            "assets/minecraft/models/block/top_plate.json",
            r##"{"textures":{"all":"minecraft:block/oak_planks"},"elements":[{"from":[0,0,0],"to":[16,16,16],"faces":{"up":{"texture":"#all"}}}]}"##,
        ),
    ]]);
    let mut on_plane_cache =
        BakedBlockStateCache::new(on_plane_catalog, vec!["minecraft:top_plate".into()]);
    let mut on_plane_section = Section::filled(Block::AIR, Light::new(0, 0));
    on_plane_section.set(8, 8, 8, Block::opaque_cube(0), own_light);
    on_plane_section.set(8, 9, 8, Block::opaque_cube(2), front_light);
    let (_, baked) =
        mesh_section_with_baked_models(&on_plane_section.view(), [0, 0, 0], &mut on_plane_cache);
    assert_eq!(baked.len(), 1);
    assert_eq!(
        baked[0].light, [front_light; 4],
        "on-plane face must sample front cell light even when front is solid-render"
    );
}

/// `ambientocclusion: false` keeps Vanilla's `renderModelFaceFlat`: one light
/// for every corner and no AO shade.
#[test]
fn baked_faces_without_ambient_occlusion_keep_one_flat_light() {
    let mut cache = slab_cache(false);
    let (section, own) = ao_fixture_section();
    let (_, baked) = mesh_section_with_baked_models(&section.view(), [0, 0, 0], &mut cache);
    assert_eq!(baked.len(), 1);
    let face = &baked[0];
    assert!(!face.ambient_occlusion);
    assert_eq!(face.light, [own; 4]);
    assert_eq!(face.ao, [megu_client_mesh::AO_LEVEL_OPEN; 4]);
}

/// `models/block/scaffolding_unstable.json` from the 1.21.1 client jar, byte
/// for byte: 14 elements, and the four bottom-slab `down` faces name
/// `"cullface": "bottom"` — the only unknown cull direction in the whole jar.
/// `block/block` keeps only the `gui_light` the baker reads; its `display`
/// transforms never reach a quad.
const SCAFFOLDING_UNSTABLE: &str = r##"{"parent":"block/block","textures":{"particle":"block/scaffolding_top","top":"block/scaffolding_top","side":"block/scaffolding_side","bottom":"block/scaffolding_bottom"},"elements":[{"from":[0,15.99,0],"to":[16,16,16],"faces":{"up":{"texture":"#top","cullface":"up"},"down":{"texture":"#top","uv":[0,16,16,0]}}},{"from":[0,0,0],"to":[2,16,2],"faces":{"north":{"texture":"#side","cullface":"north"},"east":{"texture":"#side"},"south":{"texture":"#side"},"west":{"texture":"#side","cullface":"west"},"down":{"texture":"#bottom","cullface":"down"}}},{"from":[0,0,14],"to":[2,16,16],"faces":{"north":{"texture":"#side"},"east":{"texture":"#side"},"south":{"texture":"#side","cullface":"south"},"west":{"texture":"#side","cullface":"west"},"down":{"texture":"#bottom","cullface":"down"}}},{"from":[14,0,14],"to":[16,16,16],"faces":{"north":{"texture":"#side"},"east":{"texture":"#side","cullface":"east"},"south":{"texture":"#side","cullface":"south"},"west":{"texture":"#side"},"down":{"texture":"#bottom","cullface":"down"}}},{"from":[14,0,0],"to":[16,16,2],"faces":{"north":{"texture":"#side","cullface":"north"},"east":{"texture":"#side","cullface":"east"},"south":{"texture":"#side"},"west":{"texture":"#side"},"down":{"texture":"#bottom","cullface":"down"}}},{"from":[2,14,0],"to":[14,16,2],"faces":{"north":{"texture":"#side","cullface":"north"},"south":{"texture":"#side","uv":[2,2,14,4]},"down":{"texture":"#bottom"}}},{"from":[2,14,14],"to":[14,16,16],"faces":{"north":{"texture":"#side","uv":[14,0,2,2]},"south":{"texture":"#side","cullface":"south"},"down":{"texture":"#bottom"}}},{"from":[14,14,2],"to":[16,16,14],"faces":{"east":{"texture":"#side","uv":[14,0,2,2],"cullface":"east"},"west":{"texture":"#side","uv":[14,2,2,4]},"down":{"texture":"#bottom"}}},{"from":[0,14,2],"to":[2,16,14],"faces":{"east":{"texture":"#side"},"west":{"texture":"#side","uv":[14,0,2,2],"cullface":"west"},"down":{"texture":"#bottom"}}},{"from":[0,1.99,0],"to":[16,2,16],"faces":{"up":{"texture":"#top"},"down":{"uv":[0,16,16,0],"texture":"#top"}}},{"from":[2,0,0],"to":[14,2,2],"faces":{"north":{"texture":"#side","uv":[2,0,14,2],"cullface":"north"},"south":{"texture":"#side","uv":[2,2,14,4]},"down":{"texture":"#bottom","cullface":"bottom"}}},{"from":[2,0,14],"to":[14,2,16],"faces":{"north":{"texture":"#side","uv":[14,0,2,2]},"south":{"texture":"#side","uv":[2,0,14,2],"cullface":"south"},"down":{"texture":"#bottom","cullface":"bottom"}}},{"from":[14,0,2],"to":[16,2,14],"faces":{"east":{"texture":"#side","uv":[14,0,2,2],"cullface":"east"},"west":{"texture":"#side","uv":[14,2,2,4]},"down":{"texture":"#bottom","cullface":"bottom"}}},{"from":[0,0,2],"to":[2,2,14],"faces":{"east":{"texture":"#side","uv":[2,0,14,2]},"west":{"texture":"#side","uv":[14,0,2,2],"cullface":"west"},"down":{"texture":"#bottom","cullface":"bottom"}}}]}"##;

fn scaffolding_cache() -> BakedBlockStateCache {
    let layers = vec![vec![
        entry(
            "assets/minecraft/blockstates/scaffolding.json",
            r##"{"variants":{"bottom=false":{"model":"minecraft:block/scaffolding_stable"},"bottom=true":{"model":"minecraft:block/scaffolding_unstable"}}}"##,
        ),
        entry(
            "assets/minecraft/models/block/block.json",
            r##"{"gui_light":"side"}"##,
        ),
        entry(
            "assets/minecraft/models/block/scaffolding_unstable.json",
            SCAFFOLDING_UNSTABLE,
        ),
        entry(
            "assets/minecraft/models/block/scaffolding_stable.json",
            &cube_model("minecraft:block/scaffolding_top"),
        ),
    ]];
    BakedBlockStateCache::new(
        VanillaBlockModelCatalog::new(layers),
        vec![
            "minecraft:scaffolding[bottom=true,waterlogged=false]".into(),
            "minecraft:scaffolding[bottom=false,waterlogged=false]".into(),
        ],
    )
}

/// Audit NFB-1: an unknown `cullface` name is a *silent* no-cull in Vanilla
/// (`BlockElementFace.Deserializer` reads it through `EnumLookup`, whose
/// mapping function returns `null` on a miss). The whole state must still
/// bake, so `scaffolding[bottom=true]` cannot fall back to `BlockShape::Cube`
/// and be drawn as a planks cube by the greedy lane.
#[test]
fn scaffolding_unstable_unknown_cullface_still_bakes_a_non_cube_model() {
    let mut cache = scaffolding_cache();
    let quads: Vec<_> = cache
        .baked_quads_at(0, [0; 3])
        .expect("scaffolding[bottom=true] must bake")
        .collect();
    assert_eq!(quads.len(), 48, "14 elements, 48 faces, no schema rejection");
    assert!(
        quads.iter().any(|quad| quad
            .texture
            .ends_with("block/scaffolding_bottom")),
        "the bottom-plate texture reaches the bake"
    );

    // The four `"cullface": "bottom"` faces are the bottom plates' `down`
    // faces at y=0; the corner posts keep their real `down` cull beside them.
    let at_floor = |quad: &megu_client_mesh::BakedModelQuad| {
        quad.normal[1] < -0.9999 && quad.positions.iter().all(|position| position[1] == 0.0)
    };
    let floor: Vec<_> = quads.iter().copied().filter(|quad| at_floor(quad)).collect();
    assert_eq!(floor.len(), 8, "four post soles and four bottom plates");
    let unculled = floor
        .iter()
        .filter(|quad| quad.cullface.is_none())
        .count();
    assert_eq!(
        unculled, 4,
        "an unknown cullface drops the cull instead of the model"
    );
    assert_eq!(
        floor
            .iter()
            .filter(|quad| quad.cullface == Some(Direction::Down))
            .count(),
        4,
        "the known `down` culls on the corner posts are preserved"
    );

    assert!(cache.is_non_cube_baked(0));
    assert_eq!(
        cache.baked_quads_at(1, [0; 3]).expect("stable model").count(),
        6,
        "bottom=false still resolves the full-cube stable model"
    );

    // End to end: the section uses the baked lane for the whole 48-quad model
    // rather than emitting one greedy cube.
    let mut section = Section::filled(Block::AIR, Light::new(0, 15));
    section.set(
        4,
        4,
        4,
        Block {
            flags: CUTOUT,
            ..Block::AIR
        },
        Light::new(0, 15),
    );
    let (greedy, baked) = mesh_section_with_baked_models(&section.view(), [0; 3], &mut cache);
    assert!(greedy.is_empty(), "no full-cube fallback lane");
    assert_eq!(baked.len(), 48);
    assert!(baked.iter().all(|face| face.layer == Layer::Cutout));
}

/// D-11 rule 2 / §6.2: a block-entity rendered state must not be drawn twice.
/// Vanilla's `block/chest` model carries only a `particle` texture — no
/// `elements` — because `ChestRenderer` draws the chest and the block state is
/// invisible to the chunk mesher. The mesher therefore has to mask the cell
/// when the jar model resolves to zero faces, instead of falling through to the
/// procedural cube lane and overdrawing the BER mesh.
#[test]
fn element_less_jar_model_masks_the_cell_so_the_ber_owns_it() {
    let catalog = VanillaBlockModelCatalog::new(vec![vec![
        entry(
            "assets/minecraft/blockstates/chest.json",
            r##"{"variants":{"":{"model":"minecraft:block/chest"}}}"##,
        ),
        entry(
            "assets/minecraft/models/block/chest.json",
            r##"{"textures":{"particle":"minecraft:block/oak_planks"}}"##,
        ),
    ]]);
    let mut cache = BakedBlockStateCache::new(catalog.clone(), vec!["minecraft:chest".into()]);
    // The chest state renders block-entity geometry, but the block itself is a
    // solid full cube to the greedy mesher — exactly the shape that used to
    // draw a second cube under `ChestRenderer`'s mesh.
    let chest = Block::opaque_cube(0);
    let light = Light::new(15, 15);
    let mut section = Section::filled(Block::AIR, light);
    section.set(1, 2, 3, chest, light);
    let (greedy, baked) = mesh_section_with_baked_models(&section.view(), [0; 3], &mut cache);
    assert!(
        baked.is_empty(),
        "the element-less model emits no chunk geometry"
    );
    assert!(
        greedy.is_empty(),
        "the BER owns the cell: no fallback cube may be emitted"
    );

    // A state the catalog cannot describe keeps the declared fallback, so the
    // mask is not a blanket "draw nothing" rule.
    let mut fallback_cache = BakedBlockStateCache::new(catalog, vec!["minecraft:chest".into()]);
    let missing = Block::opaque_cube(9);
    let mut missing_section = Section::filled(Block::AIR, light);
    missing_section.set(1, 2, 3, missing, light);
    let (greedy, baked) =
        mesh_section_with_baked_models(&missing_section.view(), [0; 3], &mut fallback_cache);
    assert_eq!(
        greedy.len(),
        6,
        "an unresolvable state still falls back to its certified cube"
    );
    assert!(baked.is_empty());
}

/// Every quad a catalog bakes carries the catalog's dense interned texture id:
/// one id and one shared `Arc<str>` allocation per sprite, `1..=len()`, and the
/// same answer on every bake of the same catalog — the property the renderer's
/// sprite-index cache indexes with.
#[test]
fn catalog_bakes_carry_dense_shared_texture_ids() {
    let layers = vec![vec![
        entry(
            "assets/minecraft/blockstates/twin.json",
            r##"{"variants":{"":{"model":"minecraft:block/twin"}}}"##,
        ),
        entry(
            "assets/minecraft/models/block/twin.json",
            r##"{"textures":{"a":"minecraft:block/alpha","b":"minecraft:block/beta"},"elements":[{"from":[0,0,0],"to":[16,16,16],"faces":{"up":{"texture":"#a"},"down":{"texture":"#a"},"north":{"texture":"#b"}}}]}"##,
        ),
    ]];
    let catalog = VanillaBlockModelCatalog::new(layers);
    let ids = catalog.texture_ids();
    assert_eq!(
        ids.len(),
        2,
        "both `textures` values are interned, the `#alias` references are not"
    );
    let quads = catalog
        .bake_state_quads_at("minecraft:twin", [0; 3])
        .expect("twin bakes");
    assert_eq!(quads.len(), 3);
    for quad in &quads {
        assert!(
            (1..=ids.len() as u32).contains(&quad.texture_id),
            "{} carries an id outside 1..={}",
            quad.texture,
            ids.len()
        );
        let (id, shared) = ids.get(&*quad.texture).expect("baked texture is interned");
        assert_eq!(id, quad.texture_id, "{} id disagrees with the table", quad.texture);
        assert_eq!(
            &**shared, &*quad.texture,
            "the table hands out the same name it interned"
        );
    }
    // The two faces sharing `#a` share one allocation and one id.
    assert_eq!(quads[0].texture_id, quads[1].texture_id);
    assert!(std::sync::Arc::ptr_eq(&quads[0].texture, &quads[1].texture));
    assert_ne!(quads[2].texture_id, quads[0].texture_id);

    // Re-baking the same catalog is idempotent: same ids, same allocations.
    let again = catalog
        .bake_state_quads_at("minecraft:twin", [0; 3])
        .expect("twin bakes twice");
    for (first, second) in quads.iter().zip(&again) {
        assert_eq!(first.texture_id, second.texture_id);
        assert!(std::sync::Arc::ptr_eq(&first.texture, &second.texture));
    }
}

/// Vanilla `assets/minecraft/models/block/cube_column.json` — the shape every
/// log, pillar, bone block and basalt ships — reproduced verbatim apart from
/// the concrete textures: one `[0,0,0]..[16,16,16]` element whose `±Y` faces
/// take `#end` and whose four sides take `#side`, with no `uv` or `rotation`
/// override, so `FaceBakery` bakes vanilla's `default_uv` orientation.
fn cube_column_model(end: &str, side: &str) -> String {
    format!(
        r##"{{"textures":{{"end":"{end}","side":"{side}"}},"elements":[{{"from":[0,0,0],"to":[16,16,16],"faces":{{"down":{{"texture":"#end","cullface":"down"}},"up":{{"texture":"#end","cullface":"up"}},"north":{{"texture":"#side","cullface":"north"}},"east":{{"texture":"#side","cullface":"east"}},"south":{{"texture":"#side","cullface":"south"}},"west":{{"texture":"#side","cullface":"west"}}}}}}]}}"##
    )
}

/// Vanilla `assets/minecraft/models/block/cube_bottom_top.json` (furnace,
/// pumpkin, hay block, ...): `#bottom` on `-Y`, `#top` on `+Y`, `#side`
/// elsewhere — three distinct sprites on one unit cube.
fn cube_bottom_top_model(bottom: &str, top: &str, side: &str) -> String {
    format!(
        r##"{{"textures":{{"bottom":"{bottom}","top":"{top}","side":"{side}"}},"elements":[{{"from":[0,0,0],"to":[16,16,16],"faces":{{"down":{{"texture":"#bottom","cullface":"down"}},"up":{{"texture":"#top","cullface":"up"}},"north":{{"texture":"#side","cullface":"north"}},"east":{{"texture":"#side","cullface":"east"}},"south":{{"texture":"#side","cullface":"south"}},"west":{{"texture":"#side","cullface":"west"}}}}}}]}}"##
    )
}

/// A `cube_column` whose north face overrides its UV — the only difference
/// from [`cube_column_model`] — so the greedy admission must answer purely on
/// UV orientation.
fn cube_column_with_north_face(end: &str, side: &str, north_face: &str) -> String {
    format!(
        r##"{{"textures":{{"end":"{end}","side":"{side}"}},"elements":[{{"from":[0,0,0],"to":[16,16,16],"faces":{{"down":{{"texture":"#end","cullface":"down"}},"up":{{"texture":"#end","cullface":"up"}},"north":{{{north_face}}},"east":{{"texture":"#side","cullface":"east"}},"south":{{"texture":"#side","cullface":"south"}},"west":{{"texture":"#side","cullface":"west"}}}}}}]}}"##
    )
}

/// A full cube whose six faces carry six *different* sprites is still the unit
/// cube in vanilla's canonical UV orientation, so it must merge — the merged
/// stream resolves one atlas sprite per `(state, Direction)` from the same
/// model, which is exactly `ItemBlockRenderTypes`' per-face sprite choice.
/// A face whose UV rectangle is mirrored, rotated or sub-region stays baked:
/// the binary stream derives its UVs from the vertex position, so admitting it
/// would rotate or mirror the sprite on screen.
#[test]
fn multi_texture_full_cubes_merge_only_with_canonical_uv_orientation() {
    let layers = vec![vec![
        entry(
            "assets/minecraft/blockstates/oak_log.json",
            r##"{"variants":{"axis=y":{"model":"minecraft:block/oak_log"},"axis=x":{"model":"minecraft:block/oak_log"}}}"##,
        ),
        entry(
            "assets/minecraft/blockstates/furnace.json",
            r##"{"variants":{"":{"model":"minecraft:block/furnace"}}}"##,
        ),
        entry(
            "assets/minecraft/blockstates/log.json",
            r##"{"variants":{"":{"model":"minecraft:block/log"}}}"##,
        ),
        entry(
            "assets/minecraft/blockstates/mirrored_log.json",
            r##"{"variants":{"":{"model":"minecraft:block/mirrored_log"}}}"##,
        ),
        entry(
            "assets/minecraft/blockstates/rotated_log.json",
            r##"{"variants":{"":{"model":"minecraft:block/rotated_log"}}}"##,
        ),
        entry(
            "assets/minecraft/models/block/oak_log.json",
            &cube_column_model("minecraft:block/oak_log_top", "minecraft:block/oak_log"),
        ),
        entry(
            "assets/minecraft/models/block/furnace.json",
            &cube_bottom_top_model(
                "minecraft:block/furnace_top",
                "minecraft:block/furnace_top",
                "minecraft:block/furnace_side",
            ),
        ),
        entry(
            "assets/minecraft/models/block/log.json",
            &cube_column_model("minecraft:block/oak_log_top", "minecraft:block/oak_log"),
        ),
        // `[16,0,0,16]` is a legal vanilla UV rectangle, but it mirrors the
        // face: the sprite's U axis runs the other way.
        entry(
            "assets/minecraft/models/block/mirrored_log.json",
            &cube_column_with_north_face(
                "minecraft:block/oak_log_top",
                "minecraft:block/oak_log",
                r##""texture":"#side","cullface":"north","uv":[16,0,0,16]"##,
            ),
        ),
        // A 90° face rotation turns the sprite a quarter turn.
        entry(
            "assets/minecraft/models/block/rotated_log.json",
            &cube_column_with_north_face(
                "minecraft:block/oak_log_top",
                "minecraft:block/oak_log",
                r##""texture":"#side","cullface":"north","rotation":90"##,
            ),
        ),
    ]];
    let states: Vec<String> = vec![
        "minecraft:oak_log[axis=y]".into(),
        "minecraft:furnace".into(),
        "minecraft:log".into(),
        "minecraft:mirrored_log".into(),
        "minecraft:rotated_log".into(),
    ];
    // The material check is the sprite/alpha gate; geometry and UV orientation
    // are the only things this test varies, so it always certifies.
    let mut cache =
        BakedBlockStateCache::new_with_greedy_material_check(VanillaBlockModelCatalog::new(layers), states, |_, _| true);

    // `get_or_bake` hands out a borrow, so read each state's answer out
    // before the next bake.
    let (merges, textures) = {
        let log = cache.get_or_bake(0).expect("oak_log bakes");
        (log.is_full_opaque_cube, log.textures.clone())
    };
    assert!(
        merges,
        "vanilla cube_column is the unit cube in canonical 0-degree UVs on all six faces"
    );
    assert_eq!(
        textures,
        vec![
            "minecraft:block/oak_log".to_owned(),
            "minecraft:block/oak_log_top".to_owned(),
        ],
        "end and side are distinct sprites on one merged cube"
    );

    assert!(
        cache.get_or_bake(1).expect("furnace bakes").is_full_opaque_cube,
        "cube_bottom_top keeps canonical UVs on its three textured face groups"
    );
    assert_eq!(cache.get_or_bake(1).expect("furnace bakes").textures.len(), 2);
    assert!(
        cache.get_or_bake(2).expect("log bakes").is_full_opaque_cube,
        "a cube_column without any face override must still merge"
    );
    assert!(
        !cache
            .get_or_bake(3)
            .expect("mirrored log bakes")
            .is_full_opaque_cube,
        "a mirrored UV rectangle must stay on the baked face path"
    );
    assert!(
        !cache
            .get_or_bake(4)
            .expect("rotated log bakes")
            .is_full_opaque_cube,
        "a 90-degree face rotation must stay on the baked face path"
    );
    assert_eq!(cache.stats().full_cube_fast_paths, 3);
}
