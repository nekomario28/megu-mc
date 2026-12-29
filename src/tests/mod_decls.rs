// SPDX-License-Identifier: LGPL-3.0-or-later
// Root integration test module declarations (all test files live under `src/tests/`).

#[cfg(all(test, megu_vanilla_data))]
#[path = "light_pack_tests.rs"]
mod light_pack_tests;
#[cfg(test)]
#[path = "anticheat_world_tests.rs"]
mod anticheat_world_tests;
#[cfg(test)]
#[path = "brigadier_tests.rs"]
mod brigadier_tests;
#[cfg(test)]
#[path = "brigadier_wire_tests.rs"]
mod brigadier_wire_tests;
#[cfg(test)]
#[path = "command_tests.rs"]
mod command_tests;
#[cfg(all(test, megu_vanilla_data))]
#[path = "container_tests.rs"]
mod container_tests;
#[cfg(test)]
#[path = "craft_tests.rs"]
mod craft_tests;
#[cfg(all(test, megu_vanilla_data))]
#[path = "deadlock_regression_tests.rs"]
mod deadlock_regression_tests;
#[cfg(test)]
#[path = "effect_tests.rs"]
mod effect_tests;
#[cfg(all(test, megu_vanilla_data))]
#[path = "explode_owner_tests.rs"]
mod explode_owner_tests;
#[cfg(all(test, megu_vanilla_data))]
#[path = "entity_encoding_tests.rs"]
mod entity_encoding_tests;
#[cfg(test)]
#[path = "fanout_tests.rs"]
mod fanout_tests;
#[cfg(test)]
#[path = "furnace_cache_tests.rs"]
mod furnace_cache_tests;
#[cfg(test)]
#[path = "merge_tests.rs"]
mod merge_tests;
#[cfg(test)]
#[path = "play_wire_roundtrip_tests.rs"]
mod play_wire_roundtrip_tests;
#[cfg(all(test, megu_vanilla_data))]
#[path = "persistence_tests.rs"]
mod persistence_tests;
#[cfg(all(test, megu_vanilla_data))]
#[path = "primitives_tests.rs"]
mod primitives_tests;
#[cfg(all(test, megu_vanilla_data))]
#[path = "registry_tests.rs"]
mod registry_tests;
#[cfg(test)]
#[path = "registry_schema_tests.rs"]
mod registry_schema_tests;
#[cfg(test)]
#[path = "test_support.rs"]
mod test_support;
#[cfg(all(test, megu_vanilla_data))]
#[path = "tick_tests.rs"]
mod tick_tests;
#[cfg(test)]
#[path = "villager_type_facts_tests.rs"]
mod villager_type_facts_tests;
