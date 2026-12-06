//! Consolidated integration test binary for `state-store`.
//!
//! Grouping 10 independent integration test modules into a single crate
//! eliminates redundant link invocations during `cargo test` while keeping
//! every test function's module-qualified filter path intact.

mod all_tests {
    mod chunk_packet_cache_tests;
    mod fuzz_decoders;
    mod lz4_region_tests;
    mod namespace_guard_tests;
    mod ops_audit_and_pregen;
    mod region_tick_pool_tests;
    mod saved_data_generations;
    mod world_interop_tests;
    mod world_migrate_cli;
    mod world_snapshot_tests;
}
