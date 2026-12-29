// SPDX-License-Identifier: LGPL-3.0-or-later
// Extracted into `megu_sim::entity_registry`; re-exported here with host
// cross-check tests against `name_to_etype` / `mob_dimensions` / `default_mob_hp`.
pub(crate) use megu_sim::entity_registry::*;

#[cfg(test)]
mod entity_registry_host_cross_tests {
    use super::*;

    #[test]
    fn entity_registry_names_agree_with_host_name_to_etype() {
        for entry in entity_registry_1211() {
            assert_eq!(crate::name_to_etype(entry.name), Some(entry.id));
            assert_eq!(crate::name_to_etype(&entry.name[10..]), Some(entry.id));
        }
        for name in ["minecraft:not_an_entity", "", "unknown", "other:zombie", "minecraft:minecraft:zombie"] {
            assert!(crate::name_to_etype(name).is_none());
        }
    }

    #[test]
    fn existing_collision_dimensions_match_all_eleven_explicit_mobs() {
        if !entity_registry_facts_loaded() { return; }
        for id in [3, 6, 16, 19, 22, 23, 77, 87, 91, 100, 124] {
            assert_eq!(entity_dimensions_1211(id), crate::mob_dimensions(id), "id {id}");
        }
    }

    #[test]
    fn existing_explicit_health_cases_match_vanilla_except_magma_cube() {
        if !entity_registry_facts_loaded() { return; }
        for name in [
            "elder_guardian", "witch", "cat", "cow", "pig", "shulker",
            "evoker", "vindicator", "pillager", "piglin", "spider",
            "piglin_brute", "hoglin", "iron_golem", "cave_spider",
            "silverfish", "sheep", "camel",
        ] {
            let s = entity_spec_by_name(name).unwrap_or_else(|| panic!("missing {name}"));
            assert_eq!(s.max_health, crate::default_mob_hp(name), "{name}");
        }
        assert_eq!(crate::default_mob_hp("magma_cube"), 16.0);
        assert_eq!(entity_spec_by_name("magma_cube").unwrap().max_health, 20.0);
    }
}
