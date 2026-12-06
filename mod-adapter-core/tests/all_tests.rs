//! Consolidated integration test binary for `mod-adapter-core`.
//!
//! Grouping 38 independent integration test modules into a single crate
//! eliminates redundant link invocations during `cargo test` while keeping
//! every test function's module-qualified filter path intact.

mod all_tests {
    mod auto_adapt_cli;
    mod bytecode_property_extractor_tests;
    mod bytecode_subset_vm_tests;
    mod creature_primitives_tests;
    mod cross_mod_interop_tests;
    mod cross_mod_spine_interop;
    mod cs_mod_spine_tests;
    mod culinary_addons;
    mod custom_media_tests;
    mod dep_resolver_tests;
    mod ecosystem_compat_tests;
    mod fuzz_mod_parsers;
    mod gauntlet_fix_26_tests;
    mod generic_spine_bridge_tests;
    mod hard_mod_primitives_tests;
    mod kitchen_sink_modpack_stress;
    mod live_registry_bridge_tests;
    mod loader_extensions_tests;
    mod loot_glm_provenance_tests;
    mod mine_cut_all_tests;
    mod mixin_jar_scan;
    mod mod_check_cli;
    mod mod_lift_universal_4_tests;
    mod mod_lift_universal_5_tests;
    mod mod_router_tests;
    mod mod_sync_security;
    mod mod_tick_runtime_tests;
    mod multi_mod_archetypes;
    mod real_mods_fix_1_tests;
    mod season_primitives_tests;
    mod sinytra_free_tier2_tests;
    mod structural_compat_tests;
    mod tier2_zero_jvm_e2e_tests;
    mod unified_bundle_tests;
    mod vanilla_qol_and_holidays_tests;
    mod wave7a_universal_upgrades_tests;
    mod wire_mod_generalize_41_tests;
    mod world_extensions_tests;
}
