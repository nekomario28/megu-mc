//! Consolidated integration test binary for `wasm-mod-runtime`.
//!
//! Grouping 4 independent integration test modules into a single crate
//! eliminates redundant link invocations during `cargo test` while keeping
//! every test function's module-qualified filter path intact.

mod all_tests {
    mod event_hook_abi_tests;
    mod spine_hostcalls;
    mod supervisor_hotreload_tests;
    mod wasm_runtime;
}
