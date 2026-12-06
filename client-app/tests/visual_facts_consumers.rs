// SPDX-License-Identifier: LGPL-3.0-or-later
//! The production tint consumers read `assets/vanilla_graphics_facts_1211.json`.
//!
//! The artifact written here carries sentinel content: a `sentry_grass` block on
//! the grass colormap lane, a `sentry_const` block whose constant is
//! `#0A0B0C`, and a `sentry_wire` block on the power lane. None of those names
//! exist in a table this tree keeps, so a consumer that bypasses the loader
//! cannot produce the asserted tints — against the previous hand-written
//! `block_tint`/`state_tint` this test fails on every assertion.

use std::path::PathBuf;

use megu_client::visual_facts::{self, TintSource};
use megu_client::world::{BiomeTintKind, BlockTable};

/// The two `item_use` sections, in the extractor's shape. Their content is not
/// what this file asserts; the reader refuses a document that misses a section,
/// so a complete document has to carry them.
const ITEM_USE_SECTIONS: &str = r#",
         "item_use": {
           "food": {"default_eat_seconds": 1.6, "fast_eat_seconds": 0.8,
                    "ticks": "trunc(eat_seconds * 20)"},
           "crossbow": {"charge_seconds": 1.25, "charge_ticks": 25,
                        "use_duration_extra_ticks": 3},
           "entries": [
             {"id": "minecraft:sentry_plain", "use_ticks": 32, "use_anim": "EAT",
              "source": "sentry: the plain food default"}
           ],
           "stack_dependent": [
             {"id": "minecraft:sentry_dependent", "use_anim": "TOOT_HORN",
              "source": "sentry: the stack's own component data"}
           ]
         },
         "crossbow_charge_enchantments": [
           {"enchantment": "minecraft:sentry_quick",
            "effect": "minecraft:crossbow_charge_time",
            "operation": "minecraft:add", "value_type": "minecraft:linear",
            "base": -0.25, "per_level_above_first": -0.25, "max_level": 3}
         ]"#;

/// A minimal but complete artifact: the reader refuses a document that does not
/// name every section's derivation or that misses one.
fn sentinel_artifact() -> String {
    let dyes: Vec<String> = (0..16)
        .map(|id| {
            format!(
                "{{\"id\":{id},\"name\":\"sentry{id}\",\"sRGB\":\"#000000\",\"firework\":null,\"text\":null}}"
            )
        })
        .collect();
    let effects: Vec<String> = (0..39)
        .map(|id| {
            format!(
                "{{\"id\":\"sentry_effect{id}\",\"sprite\":\"sentry_sprite{id}\",\"category\":\"NEUTRAL\",\"rgb\":\"#000000\"}}"
            )
        })
        .collect();
    let dyed: Vec<String> = (0..16)
        .map(|id| format!("\"sentry{id}\":\"entity/bed/sentry{id}\""))
        .collect();
    let dyed_shulker: Vec<String> = (0..16)
        .map(|id| format!("\"sentry{id}\":\"entity/shulker/shulker_sentry{id}\""))
        .collect();
    // The wire section is self-checked against the jar formula on load, so its
    // 16 entries are the real ones; the sentinel part of this test is that they
    // must reach the mesh block through the artifact.
    let wire: Vec<String> = (0..16)
        .map(|power| {
            let f = power as f32 / 15.0;
            let red = f * 0.6 + if f > 0.0 { 0.4 } else { 0.3 };
            let square = f * f;
            let green = (square * 0.7 - 0.5).clamp(0.0, 1.0);
            let blue = (square * 0.6 - 0.7).clamp(0.0, 1.0);
            let channel = |component: f32| (component * 255.0) as u32;
            format!(
                "\"#{:06X}\"",
                (channel(red) << 16) | (channel(green) << 8) | channel(blue)
            )
        })
        .collect();
    format!(
        "{{\"format\":1,\"minecraft\":\"1.21.1\",\"jar_sha1\":\"{jar_sha1}\",\
         \"generated_by\":\"{generator}\",\"extractor_version\":{extractor_version},\
         \"derivation\":{{\"dyes\":\"bytecode\",\"mob_effects\":\"bytecode\",\
         \"dyed_entity_textures\":\"resource\",\"redstone_wire_tint\":\"bytecode\",\
         \"block_tint_providers\":\"bytecode\",\"item_use\":\"bytecode\",\
         \"crossbow_charge_enchantments\":\"resource\",\"model_materials\":\"bytecode\",
         \"firework\":\"bytecode\"}},\
         \"dyes\":{{\"order\":[],\"entries\":[{}]}},\
         \"mob_effects\":{{\"entries\":[{}]}},\
         \"dyed_entity_textures\":{{\"bed\":{{\"pattern\":\"entity/bed/{{dye}}\",\"by_dye\":{{{}}}}},\
         \"shulker\":{{\"pattern\":\"entity/shulker/shulker_{{dye}}\",\"by_dye\":{{{}}}}}}},\
         \"redstone_wire_tint\":{{\"rgb\":[{}]}},\
         \"model_materials\":{{\"sentry_fire_0\":{{\"atlas\":\"sentry:atlas\",\"sprite\":\"sentry/fire_0\"}}}},
         \"firework\":{{\"shapes\":[{{\"id\":0,\"name\":\"sentry_ball\",\"spawn\":\"ball\",\"radius\":0.25,\"steps\":2}}]}},\
         \"block_tint_providers\":[\
         {{\"blocks\":[\"sentry_grass\"],\"kinds\":[\"grass\",\"grass_constant\"],\"constants\":[],\"tint_index_gate\":false,\"returns_missing\":false}},\
         {{\"blocks\":[\"sentry_const\"],\"kinds\":[\"constant\"],\"constants\":[\"#FF0A0B0C\"],\"tint_index_gate\":false,\"returns_missing\":false}},\
         {{\"blocks\":[\"sentry_wire\"],\"kinds\":[\"redstone_power\"],\"constants\":[],\"tint_index_gate\":false,\"returns_missing\":false}}]{item_use_sections}}}",
        dyes.join(","),
        effects.join(","),
        dyed.join(","),
        dyed_shulker.join(","),
        wire.join(","),
        jar_sha1 = visual_facts::CLIENT_JAR_SHA1,
        generator = visual_facts::GENERATOR,
        extractor_version = visual_facts::SUPPORTED_EXTRACTOR_VERSION,
        item_use_sections = ITEM_USE_SECTIONS
    )
}

fn sentinel_states() -> String {
    let zeros = vec!["0"; 18].join(",");
    let empty = vec!["[]"; 18].join(",");
    format!(
        "{{\"blocks\":[[\"minecraft:sentry_wire\",0,16],[\"minecraft:sentry_grass\",16,1],\
         [\"minecraft:sentry_const\",17,1]],\"flags\":[{zeros}],\"full_sides\":[{zeros}],\
         \"shapes\":[{{\"min\":[0,0,0],\"max\":[1,1,1]}}],\"collision_shapes\":[{empty}]}}"
    )
}

fn sentinel_registry() -> String {
    r#"[{"name":"sentry_wire","minStateId":0,"maxStateId":15,
        "states":[{"name":"power","type":"integer","num_values":16,
        "values":[0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15]}]},
        {"name":"sentry_grass","minStateId":16,"maxStateId":16},
        {"name":"sentry_const","minStateId":17,"maxStateId":17}]"#
        .to_string()
}

/// Write the sentinel assets once per process.
///
/// Every test here shares one temporary directory and the loader's install
/// latches either the parsed document or the failure for the whole process, so
/// a second writer could truncate the artifact while the first test's install
/// reads it. `Once` puts the write before any install, exactly one time.
fn write_sentinel_assets() -> PathBuf {
    static WRITTEN: std::sync::Once = std::sync::Once::new();
    let root = std::env::temp_dir().join(format!("megu-visual-facts-{}", std::process::id()));
    let assets = root.join("assets");
    WRITTEN.call_once(|| {
        std::fs::create_dir_all(&assets).expect("temp assets dir");
        std::fs::write(assets.join(visual_facts::ARTIFACT), sentinel_artifact()).expect("facts");
        std::fs::write(assets.join("block_states_1211.json"), sentinel_states()).expect("states");
        std::fs::write(assets.join("blocks_1211.json"), sentinel_registry()).expect("registry");
    });
    root
}

#[test]
fn block_tint_and_wire_colours_come_from_the_artifact() {
    let root = write_sentinel_assets();
    let assets = root.join("assets");
    let facts = visual_facts::install_from_assets_dir(&assets).expect("sentinel facts install");
    assert_eq!(facts.source().path, assets.join(visual_facts::ARTIFACT));

    let table = BlockTable::from_json_file(&assets.join("block_states_1211.json"))
        .expect("sentinel block states load");

    // The sentinel registrations are the artifact's, not a table in the crate.
    assert_eq!(
        facts.tint_source("sentry_grass"),
        Some(TintSource::Biome(visual_facts::BiomeTint::Grass))
    );
    assert_eq!(
        facts.tint_source("sentry_const"),
        Some(TintSource::Constant(0x0A0B0C))
    );

    // 0..=15 are the wire states; the colour has to land from `wire_color`.
    for (power, &expected) in facts.wire_colors().iter().enumerate() {
        let name = format!("minecraft:sentry_wire[power={power}]");
        assert_eq!(
            table.state_name(power as u32),
            Some(name.as_str()),
            "the registry manifest supplies the property-complete name"
        );
        assert_eq!(
            table.mesh_block(power as u32).tint,
            expected,
            "power {power} must read the artifact's wire colour"
        );
        assert_eq!(table.biome_tint_kind(power as u32), None);
    }
    // Grass lane: the block-default colour plus a colormap kind.
    assert_eq!(table.mesh_block(16).tint, 0x79c05a);
    assert_eq!(table.biome_tint_kind(16), Some(BiomeTintKind::Grass));
    // Constant lane: the lambda's own integer, and no colormap override.
    assert_eq!(table.mesh_block(17).tint, 0x0A0B0C);
    assert_eq!(table.biome_tint_kind(17), None);

    // The firework shape table is the artifact's too: the sentinel shape is the
    // only one, and it keeps the radius/steps the generator read out of
    // `FireworkParticles$Starter.tick`.
    let firework = facts.firework();
    assert_eq!(firework.len(), 1);
    let shape = firework.shape(0).expect("sentry shape");
    assert_eq!(shape.name, "sentry_ball");
    assert_eq!(
        shape.spawn,
        megu_client_mesh::firework_particles::FireworkShapeSpawn::Ball {
            radius: 0.25,
            steps: 2,
        }
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn an_absent_artifact_is_an_error_not_an_empty_table() {
    // A directory with no artifact: the loader reports the reason and the
    // consumers keep the documented no-fact path instead of a stand-in.
    let root = std::env::temp_dir().join(format!("megu-visual-facts-empty-{}", std::process::id()));
    std::fs::create_dir_all(&root).expect("temp dir");
    let facts = visual_facts::VisualFacts::load(&root.join(visual_facts::ARTIFACT));
    assert!(
        facts.is_err(),
        "a missing artifact is an error, not an empty table"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// One parse per process, not one per consumer.
///
/// The item-use rows and the tint tables are sections of the same document, so
/// a consumer that opened the file for itself would parse ~90 KiB again and
/// could disagree with its neighbours. This pins the install to a single
/// `VisualFacts` value that `active()` and every section accessor reach.
#[test]
fn one_parse_serves_every_consumer() {
    let root = write_sentinel_assets();
    let assets = root.join("assets");
    let first = visual_facts::install_from_assets_dir(&assets).expect("sentinel facts install");
    let again = visual_facts::install_from_assets_dir(&assets).expect("already installed");
    assert!(
        std::ptr::eq(first, again),
        "a second install must return the parsed value, not re-read the file"
    );
    let active = visual_facts::active().expect("active facts");
    assert!(std::ptr::eq(first, active), "active() is the same install");
    // The per-item rows are a section of that one value, not a second read.
    assert!(std::ptr::eq(first.item_use(), active.item_use()));
    assert_eq!(
        first.item_use().use_anim("minecraft:sentry_plain"),
        visual_facts::UseAnim::Eat
    );
    assert_eq!(first.source().path, assets.join(visual_facts::ARTIFACT));
}
