//! Consolidated integration test binary for `proto`.
//!
//! Grouping 16 independent integration test modules into a single crate
//! eliminates redundant link invocations during `cargo test` while keeping
//! every test function's module-qualified filter path intact.

use all_tests::a2_item_component_single_source_tests::table;

mod all_tests {
    pub(crate) mod a2_item_component_single_source_tests;
    mod channel_router_tests;
    mod chunk_hash_sync_tests;
    mod component_wire_oracle_tests;
    mod dual_version_session;
    mod entity_metadata_wire_oracle_tests;
    mod friend_relay_cli;
    mod friend_relay_e2ee;
    mod friend_relay_loopback;
    mod friend_session_tests;
    mod fuzz_decoders;
    mod region_merkle_sync_tests;
    mod subworld_wire_tests;
    mod transfer_and_components_tests;
    mod voice_relay_cli;
    mod voice_relay_loopback;
}
