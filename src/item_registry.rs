// Lane P5e (#217): version-neutral item facts keyed by registry name.
// Included from player_mechanisms.rs into the crate root (same flat scope - no
// `mod`), so every name it uses from the surrounding files resolves here.
//
// Numeric item ids shift between the 1.21.1 and 26.3 registries, so facts like
// max durability must be keyed by name: `max_durability_for_item_id` resolves
// the id to a name through the loaded registry table, then looks the name up.
// An id this table does not know - or a registry that was never loaded -
// answers None instead of a wrong durability.
//
// L4: the facts themselves are generated from the pinned 1.21.1 jar by
// `Extract.java` (`getMaxCount`, the default stack's `getMaxDamage`,
// `getEnchantability`, plus the instrument registry order) and written as
// `assets/item_facts_1211.json` by `build_vanilla_data.py`. Nothing here lists
// vanilla items by hand. A checkout without the generated file logs one line
// naming the generator and answers None / 0 instead of guessing.

/// Registry item id -> item name, through the loaded registry table.
#[cfg(test)]
fn item_name(id: i32) -> Option<&'static str> {
    item_to_name(i64::from(id))
}

/// Item name -> registry id; an optional `minecraft:` prefix is stripped the
/// same way command arguments are.
#[cfg(test)]
fn item_id(name: &str) -> Option<i32> {
    name_to_item(name).and_then(|id| i32::try_from(id).ok())
}

const ITEM_FACTS_GENERATOR: &str = "tools/vanilla_data/gen_vanilla_data.sh";
const ITEM_FACTS_EXTRACTOR: &str = "tools/vanilla_data/Extract.java";
const ITEM_FACTS_FORMAT: f64 = 1.0;
const ITEM_FACTS_JAR_SHA1: &str = "59353fb40c36d304f2035d51e7d6e6baa98dc05c";
const ITEM_FACTS_MINECRAFT: &str = "1.21.1";

struct ItemFact {
    max_count: i32,
    max_damage: i32,
    enchantability: i32,
}

struct ItemFacts {
    by_name: std::collections::HashMap<String, ItemFact>,
    /// Instrument registry names in raw-id order: the id `Holder<Instrument>`
    /// is written with is the index into this list.
    instruments: Vec<String>,
}

/// Facts are keyed by the bare item path: every in-tree caller speaks the
/// `item_to_name` spelling (`diamond_sword`), while data files and commands may
/// carry the `minecraft:` prefix.
fn item_fact_key(name: &str) -> &str {
    name.strip_prefix("minecraft:").unwrap_or(name)
}

static ITEM_FACTS: std::sync::OnceLock<Option<ItemFacts>> = std::sync::OnceLock::new();

/// The pinned per-item facts for this version pack, or `None` when the pack
/// does not carry `item_facts` (the loader logged the file and the generator
/// once). Every lookup fails closed in that state instead of reading a stale
/// hand table.
fn item_facts() -> Option<&'static ItemFacts> {
    ITEM_FACTS.get_or_init(load_item_facts).as_ref()
}

fn load_item_facts() -> Option<ItemFacts> {
    let Some(bytes) = crate::structure_transform::pinned_data_bytes("assets/item_facts_1211.json")
    else {
        eprintln!(
            "megu-server: item facts: assets/item_facts_1211.json is missing; run `{}` \
             (`{}`) to generate the pinned per-item max count/max damage/enchantability table \
             and the instrument registry order. Until then those answers are unavailable",
            ITEM_FACTS_GENERATOR, ITEM_FACTS_EXTRACTOR,
        );
        return None;
    };
    match parse_item_facts(&bytes) {
        Ok(facts) => Some(facts),
        Err(error) => {
            eprintln!(
                "megu-server: item facts: {error}; regenerate assets/item_facts_1211.json with \
                 `{}`",
                ITEM_FACTS_GENERATOR,
            );
            None
        }
    }
}

/// Header checks keep a table from another jar or generator from being read as
/// the pinned build's rows; the raw ids are checked to be the contiguous
/// 0..n-1 registry so a shifted registry fails instead of mislabelling a row.
fn parse_item_facts(bytes: &[u8]) -> Result<ItemFacts, String> {
    use crate::json::{jarr, jnum, jstr};
    let doc = jparse(bytes).ok_or("not a JSON document")?;
    if jnum(&doc, "format") != Some(ITEM_FACTS_FORMAT) {
        return Err(format!(
            "format {:?} != {ITEM_FACTS_FORMAT}",
            jnum(&doc, "format")
        ));
    }
    if jstr(&doc, "minecraft").as_deref() != Some(ITEM_FACTS_MINECRAFT) {
        return Err(format!(
            "minecraft {:?} != {ITEM_FACTS_MINECRAFT}",
            jstr(&doc, "minecraft")
        ));
    }
    if jstr(&doc, "jar_sha1").as_deref() != Some(ITEM_FACTS_JAR_SHA1) {
        return Err("jar_sha1 is not the pinned 1.21.1 server jar".to_string());
    }
    if jstr(&doc, "extractor").as_deref() != Some(ITEM_FACTS_EXTRACTOR) {
        return Err(format!(
            "extractor {:?} != {ITEM_FACTS_EXTRACTOR}",
            jstr(&doc, "extractor")
        ));
    }
    let mut by_name = std::collections::HashMap::new();
    let mut expected_id = 0.0;
    for row in jarr(&doc, "items").ok_or("no items array")? {
        let fields = row.as_arr().ok_or("an item row is not an array")?;
        if fields.len() != 5 {
            return Err("an item row is not [id, name, max_count, max_damage, enchantability]".into());
        }
        if fields[0].num() != expected_id {
            return Err(format!(
                "item raw id {} is out of order at {expected_id}",
                fields[0].num()
            ));
        }
        expected_id += 1.0;
        let name = fields[1].str();
        if name.is_empty() {
            return Err(format!("item {} has an empty name", fields[0].num()));
        }
        let max_count = fields[2].num();
        let max_damage = fields[3].num();
        let enchantability = fields[4].num();
        if !(1.0..=99.0).contains(&max_count) {
            return Err(format!("item {name} max count {max_count} is out of range"));
        }
        if !(0.0..=65535.0).contains(&max_damage) {
            return Err(format!("item {name} max damage {max_damage} is out of range"));
        }
        if !(0.0..=100.0).contains(&enchantability) {
            return Err(format!(
                "item {name} enchantability {enchantability} is out of range"
            ));
        }
        let fact = ItemFact {
            max_count: max_count as i32,
            max_damage: max_damage as i32,
            enchantability: enchantability as i32,
        };
        if by_name
            .insert(item_fact_key(name).to_owned(), fact)
            .is_some()
        {
            return Err(format!("duplicate item name {name}"));
        }
    }
    if by_name.is_empty() {
        return Err("items is empty".to_string());
    }
    let mut instruments = Vec::new();
    let mut expected_instrument = 0.0;
    for row in jarr(&doc, "instruments").ok_or("no instruments array")? {
        let fields = row.as_arr().ok_or("an instrument row is not an array")?;
        if fields.len() != 2 {
            return Err("an instrument row is not [id, name]".to_string());
        }
        if fields[0].num() != expected_instrument {
            return Err(format!(
                "instrument raw id {} is out of order at {expected_instrument}",
                fields[0].num()
            ));
        }
        expected_instrument += 1.0;
        let name = fields[1].str();
        if name.is_empty() {
            return Err(format!(
                "instrument {} has an empty name",
                fields[0].num()
            ));
        }
        instruments.push(item_fact_key(name).to_owned());
    }
    if instruments.is_empty() {
        return Err("instruments is empty".to_string());
    }
    Ok(ItemFacts {
        by_name,
        instruments,
    })
}

fn item_fact(name: &str) -> Option<&'static ItemFact> {
    item_facts()?.by_name.get(item_fact_key(name))
}

/// `minecraft:max_damage` for the item, from the pinned per-item table.
/// `None` when the item is undamageable: every vanilla item without a damage
/// component answers 0, and a 0 durability is "no durability bar", not a
/// damageable item with zero uses.
fn max_durability_by_name(name: &str) -> Option<u16> {
    let damage = item_fact(name)?.max_damage;
    u16::try_from(damage).ok().filter(|value| *value > 0)
}

/// `Item.getEnchantability()` for the item, from the pinned per-item table.
/// L3's enchantment algorithms read this instead of a tier table.
pub(crate) fn item_enchantability_value(name: &str) -> Option<i32> {
    Some(item_fact(name)?.enchantability)
}

/// `Item.getMaxCount()` for the item, from the pinned per-item table.
pub(crate) fn item_max_stack_size(name: &str) -> Option<i32> {
    Some(item_fact(name)?.max_count)
}

/// Raw registry id of an instrument (`minecraft:ponder_goat_horn`), which is
/// the id `Holder<Instrument>` is written with. `None` when the item-facts
/// table is absent or names no such instrument.
pub(crate) fn instrument_registry_id(name: &str) -> Option<i64> {
    let bare = item_fact_key(name);
    item_facts()?
        .instruments
        .iter()
        .position(|held| held == bare)
        .map(|index| index as i64)
}

/// Durability by numeric registry id. Resolving through the name is the whole
/// point: the same item keeps its durability when a registry rev shifts ids.
#[cfg(test)]
fn max_durability_for_item_id(id: i32) -> Option<u16> {
    item_name(id).and_then(max_durability_by_name)
}

/// Test hook: `true` when the pinned artifact loaded, `false` (with one line
/// naming the generator) in a checkout that has not run the extractor. Tests
/// that assert vanilla item facts read them through the production loader, so
/// they skip instead of failing in a stripped checkout.
#[cfg(test)]
fn item_facts_test_ready() -> bool {
    if item_facts().is_some() {
        return true;
    }
    eprintln!(
        "skipping an item-facts assertion: run `{ITEM_FACTS_GENERATOR}` to generate \
         assets/item_facts_1211.json"
    );
    false
}

#[cfg(test)]
const _: fn() -> bool = item_facts_test_ready;

#[cfg(test)]
mod p5e_parity_item_tests {
    use super::*;

    #[test]
    fn p5e_parity_durability_covers_every_1211_tool_tier() {
        if !item_facts_test_ready() {
            return;
        }
        for (tier, durability) in [
            ("wooden", 59),
            ("stone", 131),
            ("iron", 250),
            ("golden", 32),
            ("diamond", 1_561),
            ("netherite", 2_031),
        ] {
            for kind in ["sword", "pickaxe", "axe", "shovel", "hoe"] {
                assert_eq!(
                    max_durability_by_name(&format!("{tier}_{kind}")),
                    Some(durability),
                    "{tier}_{kind}"
                );
            }
        }
        // The `minecraft:` prefix must not change the answer.
        assert_eq!(max_durability_by_name("minecraft:iron_hoe"), Some(250));
    }

    #[test]
    fn p5e_parity_durability_covers_every_1211_armor_set() {
        if !item_facts_test_ready() {
            return;
        }
        for (material, multi) in [
            ("leather", 5u16),
            ("chainmail", 15),
            ("iron", 15),
            ("golden", 7),
            ("diamond", 33),
            ("netherite", 37),
        ] {
            for (piece, base) in [
                ("helmet", 11u16),
                ("chestplate", 16),
                ("leggings", 15),
                ("boots", 13),
            ] {
                assert_eq!(
                    max_durability_by_name(&format!("{material}_{piece}")),
                    Some(multi * base),
                    "{material}_{piece}"
                );
            }
        }
        assert_eq!(max_durability_by_name("turtle_helmet"), Some(275));
    }

    #[test]
    fn p5e_parity_durability_covers_named_1211_damageable_items() {
        if !item_facts_test_ready() {
            return;
        }
        for (name, durability) in [
            ("shears", 238),
            ("flint_and_steel", 64),
            ("fishing_rod", 64),
            ("carrot_on_a_stick", 25),
            ("warped_fungus_on_a_stick", 100),
            ("bow", 384),
            ("crossbow", 465),
            ("trident", 250),
            ("mace", 500),
            ("shield", 336),
            ("brush", 64),
            ("elytra", 432),
            ("wolf_armor", 64),
        ] {
            assert_eq!(max_durability_by_name(name), Some(durability), "{name}");
        }
        // Undamageable items and non-items have no durability at all.
        assert_eq!(max_durability_by_name("stone"), None);
        assert_eq!(max_durability_by_name("air"), None);
        assert_eq!(max_durability_by_name("definitely_not_an_item"), None);
    }

    /// The value the enchantment algorithms need is the jar's
    /// `getEnchantability()`, not a derived tier guess: tools and armour from
    /// the same material answer differently.
    #[test]
    fn p5e_parity_enchantability_comes_from_the_item_table() {
        if !item_facts_test_ready() {
            return;
        }
        for (name, value) in [
            ("wooden_sword", 15),
            ("stone_pickaxe", 5),
            ("iron_axe", 14),
            ("golden_hoe", 22),
            ("diamond_shovel", 10),
            ("netherite_sword", 15),
            ("leather_helmet", 15),
            ("chainmail_chestplate", 12),
            ("iron_leggings", 9),
            ("golden_boots", 25),
            ("diamond_helmet", 10),
            ("turtle_helmet", 9),
            ("book", 1),
            ("bow", 1),
            ("crossbow", 1),
            ("fishing_rod", 1),
            ("trident", 1),
            ("mace", 15),
            ("stone", 0),
        ] {
            assert_eq!(item_enchantability_value(name), Some(value), "{name}");
        }
    }

    /// Stack caps are registry facts too: the hand-written id ranges in
    /// `item_stack_max` are now only the no-artifact fallback.
    #[test]
    fn p5e_parity_max_stack_comes_from_the_item_table() {
        if !item_facts_test_ready() {
            return;
        }
        for (name, value) in [
            ("stone", 64),
            ("oak_sign", 16),
            ("diamond_sword", 1),
            ("water_bucket", 1),
            ("ender_pearl", 16),
            ("bundle", 1),
        ] {
            assert_eq!(item_max_stack_size(name), Some(value), "{name}");
        }
        assert_eq!(item_max_stack_size("definitely_not_an_item"), None);
    }

    #[test]
    fn p5e_parity_instrument_ids_come_from_the_registry_order() {
        if !item_facts_test_ready() {
            return;
        }
        let facts = item_facts().expect("item facts");
        for (index, name) in facts.instruments.iter().enumerate() {
            assert_eq!(
                instrument_registry_id(name),
                Some(index as i64),
                "{name} at {index}"
            );
        }
        // A bare and a namespaced spelling are the same entry.
        if let Some(first) = facts.instruments.first() {
            assert_eq!(
                instrument_registry_id(&format!("minecraft:{first}")),
                Some(0)
            );
        }
        assert_eq!(instrument_registry_id("definitely_not_an_instrument"), None);
    }

    #[test]
    fn p5e_parity_item_id_lookup_resolves_through_the_registry_table() {
        // `mace` is a 1.21 item added late in the table; `stone` is id 1.
        assert_eq!(item_id("stone"), Some(1));
        assert_eq!(item_id("minecraft:mace"), Some(1093));
        assert_eq!(item_name(1), Some("stone"));
        assert_eq!(item_name(item_id("mace").unwrap()), Some("mace"));
        assert_eq!(item_name(-1), None);
        assert_eq!(item_name(i32::MAX), None);
    }

    #[test]
    fn p5e_parity_durability_by_id_matches_the_name_lookup() {
        if !item_facts_test_ready() {
            return;
        }
        for name in [
            "diamond_pickaxe",
            "golden_chestplate",
            "netherite_boots",
            "crossbow",
            "mace",
            "wolf_armor",
            "brush",
            "elytra",
        ] {
            let id = item_id(name).expect(name);
            assert_eq!(
                max_durability_for_item_id(id),
                max_durability_by_name(name),
                "{name}"
            );
        }
        // An id with no name, and a named but undamageable item, both fail closed.
        assert_eq!(max_durability_for_item_id(-1), None);
        assert_eq!(max_durability_for_item_id(item_id("stone").unwrap()), None);
    }
}
