//! Consolidated integration test binary for `client-app`.
//!
//! Grouping 39 independent integration test modules into a single crate
//! eliminates redundant link invocations during `cargo test` while keeping
//! every test function's module-qualified filter path intact.

mod all_tests {
    mod a1_sparse_mod_registry_tests;
    mod audio_backends_tests;
    mod audio_pipeline;
    mod audio_qol_tests;
    mod crash_cli_tests;
    mod crash_reporter_tests;
    mod custom_channel_sync_tests;
    mod fairplay_host;
    mod far_direct_lod_tests;
    mod frame_pacer_tests;
    mod friend_and_sync;
    mod fx_audio_12_tests;
    mod hardware_tuning;
    mod lifecycle_contracts;
    mod online_auth_tests;
    mod parallel_audio_thread_tests;
    mod proto767_full_coverage_tests;
    mod protocol_coverage_tests;
    mod protocol_nbt_dos_tests;
    mod protocol_visual_sync_tests;
    mod qual_audio_3_tests;
    mod ram_vram_app_1_tests;
    mod recovery_tests;
    mod render_entities_ber_debug_tests;
    mod render_pipeline_tests;
    mod rich_audio_comfort_tests;
    mod seamless_runtime_tests;
    mod shaderpack_reflect_ui_tests;
    mod shaderpack_settings_tests;
    mod sim_physics_raycast_tests;
    mod skeletal_anim_world_tests;
    mod spatial_audio_cache_tests;
    mod spatial_audio_tests;
    mod ultra_app_2_tests;
    mod v1211_proto767_tests;
    mod vfx_render_graph_tests;
    mod visual_facts_consumers;
    mod world_entities_ber_tests;
    mod zsh_command_bar_tests;
}
