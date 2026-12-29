// SPDX-License-Identifier: LGPL-3.0-or-later
// Extracted into `megu_sim::item_registry`; re-exported here alongside
// `megu_worldgen::sound_facts` and the host numeric-id cross-check tests.
pub(crate) use megu_sim::item_registry::*;
pub(crate) use megu_worldgen::sound_facts::*;

#[cfg(test)]
mod item_registry_host_id_tests {
    use super::*;

    fn item_name(id: i32) -> Option<&'static str> {
        item_to_name(i64::from(id))
    }

    fn max_durability_for_item_id(id: i32) -> Option<u16> {
        item_name(id).and_then(max_durability_by_name)
    }

    pub(crate) fn item_id(name: &str) -> Option<i32> {
        name_to_item(name).and_then(|id| i32::try_from(id).ok())
    }

    #[test]
    fn p5e_parity_item_id_lookup_resolves_through_the_registry_table() {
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
            "diamond_pickaxe", "golden_chestplate", "netherite_boots",
            "crossbow", "mace", "wolf_armor", "brush", "elytra",
        ] {
            let id = item_id(name).expect(name);
            assert_eq!(max_durability_for_item_id(id), max_durability_by_name(name), "{name}");
        }
        assert_eq!(max_durability_for_item_id(-1), None);
        assert_eq!(max_durability_for_item_id(item_id("stone").unwrap()), None);
    }
}
