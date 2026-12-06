//! Consolidated integration test binary for `mod-offload`.
//!
//! Grouping 10 independent integration test modules into a single crate
//! eliminates redundant link invocations during `cargo test` while keeping
//! every test function's module-qualified filter path intact.

mod all_tests {
    mod combat_motion_tests;
    mod explosion_batch_tests;
    mod ffi_roundtrip;
    mod kernel_router_tests;
    mod me_network_stress;
    mod party_storage_tests;
    mod region_isolation;
    mod stealth_trap_parity;
    mod sync_bridge_tests;
    mod universal_kernel_equivalence_tests;
}
