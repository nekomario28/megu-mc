//! Consolidated integration test binary for `core`.
//!
//! Grouping 35 independent integration test modules into a single crate
//! eliminates redundant link invocations during `cargo test` while keeping
//! every test function's module-qualified filter path intact.

mod all_tests {
    mod autostart_service_tests;
    mod block_flags_lut_tests;
    mod canonical_primitives_tests;
    mod core_foundation_tests;
    mod crowd_physics_tests;
    mod cs_interconnect_tests;
    mod cs_primitives_tests;
    mod diff_engine_tests;
    mod dye_and_items_tests;
    mod fault_isolation_tests;
    mod gameplay_facts_tests;
    mod hw_adaptive_engine_tests;
    mod i18n_tests;
    mod innovation_a_tests;
    mod innovation_b_tests;
    mod math_opt_foundation_tests;
    mod nbt_tests;
    mod nbt_wire_security_tests;
    mod paletted_tests;
    mod perf_kit_tests;
    mod redstone_eda_tests;
    mod render_cs_tests;
    mod respawn_point_tests;
    mod romaji_ime_tests;
    mod self_updater_tests;
    mod server_perf_governors_tests;
    mod sim_graph_tests;
    mod simd_morton_kernels_tests;
    mod sys_metrics_tests;
    mod task_pool_tests;
    mod tier25_guard_batch_tests;
    mod wire_envelope_and_block_delta_tests;
    mod zip_archive_tests;
}
