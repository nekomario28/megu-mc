//! Consolidated integration test binary for `server-files`.
//!
//! Grouping 10 independent integration test modules into a single crate
//! eliminates redundant link invocations during `cargo test` while keeping
//! every test function's module-qualified filter path intact.

mod all_tests {
    mod fuzz_server_files;
    mod megu_init_cli;
    mod megu_installer_tests;
    mod modrinth_sync_tests;
    mod optifine_compat_tests;
    mod pack_loader_tests;
    mod pack_router_tests;
    mod perf_cache_parity;
    mod server_init_cli;
    mod standard_layout_and_mods_dir_tests;
}
