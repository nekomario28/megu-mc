//! The pinned villager type facts every villager spawn reads.
//!
//! `Villager.finalizeSpawn` sets `VillagerData` from
//! `VillagerType.byBiome(Holder<Biome>)`, and `DATA_VILLAGER_DATA` carries the
//! result as three registry ids. `src/entity_synched_data.rs` resolves them
//! through `assets/villager_type_facts_1211.json`, which
//! `tools/villager_type_facts.py` generates from the pinned server jar's live
//! `VillagerType` map and both registries' bootstrap order.
//!
//! These tests read that artifact through the production loader
//! (`villager_type_facts` / `villager_type_id`), so a clean-room checkout without
//! the generated file skips them with one line naming the generator instead of
//! failing on data it does not carry — the `block_behaviour_facts_test_ready`
//! pattern.

use super::*;

/// `true` when the generated artifact loaded, `false` (with one line naming the
/// generator) when this checkout has no generated villager facts.
fn villager_type_facts_test_ready() -> bool {
    if villager_type_facts().is_some() {
        return true;
    }
    eprintln!(
        "skipping a villager type facts assertion: run `python3 \
         tools/villager_type_facts.py --write` to generate the pinned artifact"
    );
    false
}

/// The ids `VillagerData` carries are registry positions, so a table with the
/// right names in the wrong order would renumber every villager on the wire.
/// The artefact's own order is the assertion; the biome table and the default
/// come from `VillagerType.BY_BIOME` / `VillagerType.PLAINS`.
#[test]
fn pinned_villager_type_facts_carry_the_jar_answers() {
    if !villager_type_facts_test_ready() {
        return;
    }
    let facts = villager_type_facts().expect("artifact loaded");

    // `BuiltInRegistries.VILLAGER_TYPE` bootstrap order.
    for (name, id) in [
        ("desert", 0),
        ("jungle", 1),
        ("plains", 2),
        ("savanna", 3),
        ("snow", 4),
        ("swamp", 5),
        ("taiga", 6),
    ] {
        assert_eq!(villager_type_id(name), Some(id), "{name} registry id");
    }
    for absent in ["meadow", "cherry_grove", "mushroom_fields", "badlands"] {
        assert_eq!(
            villager_type_id(absent),
            None,
            "{absent} is not a villager type"
        );
    }

    // `BuiltInRegistries.VILLAGER_PROFESSION` bootstrap order: `none` at 0 is
    // what an unbound villager spawns with, `weaponsmith` is the last id.
    let professions = facts
        .get("villager_profession_order")
        .and_then(J::as_arr)
        .expect("villager_profession_order");
    assert_eq!(professions.len(), 15, "profession ids are wire values");
    assert_eq!(professions[0].str(), "none");
    assert_eq!(professions[1].str(), "armorer");
    assert_eq!(professions[14].str(), "weaponsmith");

    // `VillagerType.BY_BIOME`: one biome per family.
    let biomes = facts
        .get("biome_to_villager_type")
        .expect("biome_to_villager_type");
    for (biome, kind) in [
        ("minecraft:badlands", "desert"),
        ("minecraft:wooded_badlands", "desert"),
        ("minecraft:bamboo_jungle", "jungle"),
        ("minecraft:savanna_plateau", "savanna"),
        ("minecraft:frozen_peaks", "snow"),
        ("minecraft:grove", "snow"),
        ("minecraft:mangrove_swamp", "swamp"),
        ("minecraft:windswept_forest", "taiga"),
        ("minecraft:old_growth_pine_taiga", "taiga"),
    ] {
        let mapped = biomes.get(biome).map(J::str);
        assert_eq!(mapped, Some(kind), "{biome}");
    }
    assert!(
        biomes.get("minecraft:meadow").is_none(),
        "meadow is not in BY_BIOME; it takes the plains default"
    );

    // The default `byBiome` falls back to, resolved through the same table as
    // any mapped biome would be. `villager_kind_at`'s no-artifact fallback is
    // the literal `2`, so this also pins that the degraded answer is the plains
    // type and not a renumbered one.
    let default = facts
        .get("default_villager_type")
        .map(J::str)
        .unwrap_or_default();
    assert_eq!(default, "plains");
    assert_eq!(
        villager_type_id(default),
        Some(2),
        "plains is registry id 2"
    );
}
