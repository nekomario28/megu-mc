//! Consolidated integration test binary for `client-kernel`.
//!
//! Grouping 10 independent integration test modules into a single crate
//! eliminates redundant link invocations during `cargo test` while keeping
//! every test function's module-qualified filter path intact.

mod all_tests {
    mod debug_chords_tests;
    mod entity_interp_tests;
    mod kernel;
    mod occlusion_parity;
    mod player_physics_tests;
    mod qol_gameplay_tests;
    mod raycast_tests;
    mod skeletal_anim_tests;
}
