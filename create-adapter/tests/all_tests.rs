//! Consolidated integration test binary for `create-adapter`.
//!
//! Grouping 20 independent integration test modules into a single crate
//! eliminates redundant link invocations during `cargo test` while keeping
//! every test function's module-qualified filter path intact.

mod all_tests {
    mod addon_generic_recipes;
    mod addon_jar_discovery;
    mod aeronautics_sable_create_authority_tests;
    mod automation_sim_tests;
    mod b6_material_cache_tests;
    mod contraption_bedrock_tests;
    mod create_6_0_10_compat_tests;
    mod create_6_blockstate_parity;
    mod generic_kernel_equivalence_tests;
    mod multi_contraption_stress;
    mod offload_bridge_tests;
    mod offload_motion_party_wire_tests;
    mod orbital_transitions;
    mod perf_adoption_tests;
    mod rail_network_compat_tests;
    mod rail_network_tests;
    mod real_deflate_generic_recipes;
    mod subworld_wire_contract_tests;
    mod unknown_create_addon_fallback;
    mod wire_sync_bridge_and_orbital_tests;
}
