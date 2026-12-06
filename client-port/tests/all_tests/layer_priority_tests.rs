// SPDX-License-Identifier: LGPL-3.0-or-later

//! The layer-priority class: for one id, the highest-priority layer must win at
//! every asset-merge site.
//!
//! One shipped bug was this class. `VanillaBlockModelCatalog::new` walked the
//! layer stack highest-priority-first (so the document budget could not be
//! eaten by the vanilla layer) but admitted blockstates with `insert`, which is
//! last-write-wins: the *lowest* layer's definition won. A resource pack that
//! restyled a flower only through `blockstates/` was silently ignored even
//! though its models stacked correctly.
//!
//! Each test below states one merge site with two layers that define the same
//! key and asserts the high layer's value, so the site's write-order semantics
//! are pinned by behaviour rather than by a comment. `tools/layer_merge_audit.py`
//! owns the inventory: it fails when a merge site is added, rewritten or
//! declared with an order that resolves to the lowest layer.

use std::collections::BTreeMap;

use megu_client_mesh::asset_pipeline::{CompiledAssetBundle, ResourcePackLayer};
use megu_client_mesh::model_baker::blockstate::BlockStateDef;
use megu_client_mesh::vanilla_block_models::{BakedBlockStateCache, VanillaBlockModelCatalog};
use megu_client_mesh::{AtlasBuilder, SpriteAnimation};

fn entry(path: &str, json: &str) -> (String, String) {
    (path.to_owned(), json.to_owned())
}

const LOW_BLOCKSTATE: &str =
    r##"{"variants":{"":{"model":"minecraft:block/low_state"}}}"##;
const HIGH_BLOCKSTATE: &str =
    r##"{"variants":{"":{"model":"pack:block/high_state"}}}"##;

fn low_model() -> String {
    r##"{"textures":{"all":"pack:block/low_tex"},"elements":[{"from":[0,0,0],"to":[16,16,16],"faces":{"up":{"texture":"#all"}}}]}"##
        .to_owned()
}

fn high_model(texture: &str, extent: u32) -> String {
    format!(
        r##"{{"textures":{{"all":"{texture}"}},"elements":[{{"from":[0,0,0],"to":[{extent},16,16],"faces":{{"up":{{"texture":"#all"}}}}}}]}}"##
    )
}

const STATE_ID: u32 = 0;

/// `VanillaBlockModelCatalog::new` — the blockstate admission site the shipped
/// bug lived in. Both layers define `minecraft:poppy`; the high layer's model
/// must be the one that bakes.
#[test]
fn catalog_admits_the_highest_priority_blockstate() {
    let low = vec![
        entry("assets/minecraft/blockstates/poppy.json", LOW_BLOCKSTATE),
        entry("assets/minecraft/models/block/low_state.json", &low_model()),
    ];
    let high = vec![
        entry("assets/minecraft/blockstates/poppy.json", HIGH_BLOCKSTATE),
        entry(
            "assets/pack/models/block/high_state.json",
            &high_model("pack:block/high_tex", 16),
        ),
    ];
    let mut cache = BakedBlockStateCache::new(
        VanillaBlockModelCatalog::new(vec![low, high]),
        vec!["minecraft:poppy".into()],
    );
    let mesh = cache.get_or_bake(STATE_ID).expect("high-priority state bakes");
    assert_eq!(
        mesh.textures,
        vec!["pack:block/high_tex"],
        "the highest-priority blockstate must select its model, not the \
         lowest-priority one (last-write-wins admission is the defect)"
    );
}

/// `ResourcePackModelStack::push_pack`/`get` — the model overlay site, driven
/// through the catalog above it: both layers define the *same* model id, and
/// the high layer's geometry must win.
#[test]
fn catalog_resolves_a_model_from_the_highest_priority_layer() {
    let same_id = "assets/minecraft/models/block/shared.json";
    // Both layers define the same model id; only the low layer defines the
    // blockstate, which points at that shared id in both.
    let low = vec![
        entry(
            "assets/minecraft/blockstates/poppy.json",
            r##"{"variants":{"":{"model":"minecraft:block/shared"}}}"##,
        ),
        entry(same_id, &high_model("pack:block/low_tex", 4)),
    ];
    let high = vec![entry(same_id, &high_model("pack:block/high_tex", 16))];
    let mut cache = BakedBlockStateCache::new(
        VanillaBlockModelCatalog::new(vec![low, high]),
        vec!["minecraft:poppy".into()],
    );
    let mesh = cache.get_or_bake(STATE_ID).expect("shared model bakes");
    assert_eq!(
        mesh.textures,
        vec!["pack:block/high_tex"],
        "the high layer's copy of a shared model id must win"
    );
}

fn pack_layer(name: &str, state: &str, model: &str, rgba: [u8; 4]) -> ResourcePackLayer {
    let mut layer = ResourcePackLayer {
        name: name.to_owned(),
        ..ResourcePackLayer::default()
    };
    layer.blockstates.insert(
        "minecraft:poppy".to_owned(),
        state.to_owned(),
    );
    layer.models.insert(
        "pack:block/high_state".to_owned(),
        model.to_owned(),
    );
    layer.models.insert(
        "pack:block/low_state".to_owned(),
        low_model(),
    );
    layer
        .sprites
        .insert("minecraft:block/sprite".to_owned(), (2, 2, rgba.repeat(4)));
    layer.animations.insert(
        "minecraft:block/sprite".to_owned(),
        SpriteAnimation::strip(2, 2, 1, false).expect("one-frame animation"),
    );
    layer
}

/// `CompiledAssetBundle::build` — blockstates, models, sprites and animations
/// are all per-id merges over the same layer stack. Each must keep the high
/// layer's value.
#[test]
fn asset_bundle_keeps_the_highest_priority_value_for_every_id_space() {
    let low = pack_layer(
        "low",
        LOW_BLOCKSTATE,
        &high_model("pack:block/low_tex", 4),
        [0x11, 0x22, 0x33, 0xff],
    );
    let high = pack_layer(
        "high",
        HIGH_BLOCKSTATE,
        &high_model("pack:block/high_tex", 16),
        [0xaa, 0xbb, 0xcc, 0xff],
    );
    let bundle = CompiledAssetBundle::build(&[low, high]).expect("two-layer bundle builds");

    let parsed_high = BlockStateDef::parse(HIGH_BLOCKSTATE).expect("high blockstate parses");
    let parsed_low = BlockStateDef::parse(LOW_BLOCKSTATE).expect("low blockstate parses");
    let merged = bundle
        .blockstates
        .get("minecraft:poppy")
        .expect("the merged blockstate is present");
    assert_ne!(parsed_high, parsed_low, "the fixture layers must differ");
    assert_eq!(
        merged, &parsed_high,
        "blockstates merge must keep the highest-priority definition"
    );

    let model = bundle
        .model_stack
        .get("pack:block/high_state")
        .expect("the merged model is present");
    assert_eq!(
        model.textures.get("all").map(String::as_str),
        Some("pack:block/high_tex"),
        "models merge must keep the highest-priority copy of an id"
    );

    // The sprite merge: read a texel of the packed sprite and require the high
    // layer's colour. A lowest-wins merge would paint the low layer's bytes.
    let atlas = &bundle.atlas;
    let placement = atlas
        .placement("minecraft:block/sprite")
        .expect("the merged sprite is packed");
    let offset = (placement.y * atlas.width + placement.x) as usize * 4;
    assert_eq!(
        &atlas.rgba[offset..offset + 4],
        &[0xaa, 0xbb, 0xcc, 0xff],
        "sprites merge must keep the highest-priority texels"
    );

    assert_eq!(
        bundle.animations.get("minecraft:block/sprite"),
        Some(&SpriteAnimation::strip(2, 2, 1, false).expect("one-frame animation")),
        "animations merge must keep the highest-priority table"
    );
}

/// The same two-layer fixture with the layers reversed must resolve to the
/// *other* value: without this, a merge that always keeps one side (lowest or
/// highest regardless of order) would pass the test above.
#[test]
fn asset_bundle_follows_the_layer_order_rather_than_a_fixed_side() {
    let low = pack_layer(
        "low",
        LOW_BLOCKSTATE,
        &high_model("pack:block/low_tex", 4),
        [0x11, 0x22, 0x33, 0xff],
    );
    let high = pack_layer(
        "high",
        HIGH_BLOCKSTATE,
        &high_model("pack:block/high_tex", 16),
        [0xaa, 0xbb, 0xcc, 0xff],
    );
    let reversed = CompiledAssetBundle::build(&[high, low]).expect("reversed bundle builds");
    assert_eq!(
        reversed.blockstates.get("minecraft:poppy"),
        Some(&BlockStateDef::parse(LOW_BLOCKSTATE).expect("low blockstate parses")),
        "the last layer in the stack is the highest priority"
    );
    let atlas = &reversed.atlas;
    let placement = atlas
        .placement("minecraft:block/sprite")
        .expect("the merged sprite is packed");
    let offset = (placement.y * atlas.width + placement.x) as usize * 4;
    assert_eq!(
        &atlas.rgba[offset..offset + 4],
        &[0x11, 0x22, 0x33, 0xff],
        "reversing the stack must reverse the winning sprite"
    );
}

/// `AtlasBuilder` packs both layers' sprites for the same id when a caller
/// hands the atlas a merged map — the bundle above is the only producer, so
/// this pins that its merge is a single entry rather than two.
#[test]
fn the_bundle_atlas_carries_exactly_one_sprite_per_id() {
    let low = pack_layer(
        "low",
        LOW_BLOCKSTATE,
        &high_model("pack:block/low_tex", 4),
        [0x11, 0x22, 0x33, 0xff],
    );
    let high = pack_layer(
        "high",
        HIGH_BLOCKSTATE,
        &high_model("pack:block/high_tex", 16),
        [0xaa, 0xbb, 0xcc, 0xff],
    );
    let bundle = CompiledAssetBundle::build(&[low, high]).expect("bundle builds");
    assert_eq!(
        bundle
            .atlas
            .placements
            .keys()
            .filter(|name| name.as_str() == "minecraft:block/sprite")
            .count(),
        1,
        "one id must pack one sprite"
    );

    // And a single-layer atlas built from the raw map is the same shape, so the
    // assertion above measures the merge, not the atlas builder.
    let mut single = BTreeMap::new();
    single.insert("minecraft:block/sprite".to_owned(), (2u32, 2u32, vec![0u8; 16]));
    let mut builder = AtlasBuilder::new();
    let (_w, _h, rgba) = single
        .get("minecraft:block/sprite")
        .cloned()
        .expect("the fixture sprite exists");
    builder
        .add("minecraft:block/sprite", 2, 2, rgba)
        .expect("one sprite is added");
    let atlas = builder.build().expect("single sprite packs");
    assert!(atlas.placement("minecraft:block/sprite").is_some());
}
