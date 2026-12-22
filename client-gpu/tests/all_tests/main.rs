// Consolidated integration test harness for `megu-client-gpu`.
//
// Consolidates 74 standalone `tests/*.rs` binaries into a single link unit
// (reducing total integration test binaries from 80 to 7). The 6 files kept
// standalone at `client-gpu/tests/*.rs` are either invoked directly via
// `cargo test --test <name>` in `tests/verify.sh`, read by exact path from
// Python audit/smoke gates, or mutate process-wide env vars.

mod asset_fallback_observability_tests;
mod atlas_gpu_bind_tests;
mod builtin_wgsl_naga_tests;
mod camera_and_settings_tests;
mod client_glue_wiring_tests;
mod color_space_probe_tests;
mod compact_vertex_tests;
mod crack_overlay_pass_tests;
mod create_wgpu_shader_coexistence_tests;
mod cutout_mipped_alpha_tests;
mod diff_gpu_partial_upload_tests;
mod entity_appearance_tests;
mod entity_flame_tests;
mod entity_overlay_pass_tests;
mod font_provider_pipeline_tests;
mod font_sheet_gpu_upload_wiring_tests;
mod gpu_indirect_and_opt_wire_tests;
mod gpu_particle_billboards_tests;
mod gpu_pipeline_tests;
mod gpu_ramvram_zerobloat_1_tests;
mod gpu_recipe_tutorial_wire_tests;
mod gpu_wireframe_and_entity_tests;
mod hdr_tonemap_tests;
mod inventory_effect_column_tests;
mod item_use_facts_tests;
mod item_visuals_3d_tests;
mod linux_desktop_tests;
mod live_audio_wiring_tests;
mod live_session_gameplay_tests;
mod live_session_visual_bridge_tests;
mod live_subtitle_hud_wiring_tests;
mod m52_baked_quad_pull_tests;
mod m53_baked_mdi_tests;
mod m54_translucent_arena_tests;
mod mega_w4_10kfps_c3_tests;
mod mod_sync_auto_tx_tests;
mod mod_translator_tests;
mod opt_c234_gpu_tests;
mod opt_wave2_offthread_f16_tbdr_tests;
mod opt_wave3_simd_cull_subgroup_tests;
mod opt_wiring_perf_tests;
mod pipeline_cache_store_tests;
mod player_skins_tests;
mod playpath_123_tests;
mod post_chain_and_blur_tests;
mod qual_inei_gpu_final_tests;
mod sky_atmosphere_tests;
mod stage_b2_window_wire_tests;
mod stellar_sky_and_clouds_tests;
mod subworld_and_atmosphere_tests;
mod surv_client_physics_mining_tests;
mod ui_fix_3b_host_p0_tests;
mod ui_fix_3b_part2_tests;
mod ui_fix_3b_part3_tests;
mod ultra_gpu_3_tests;
mod univ_fx_gpu_final_tests;
mod vanilla_assets_bootstrap_tests;
mod vanilla_atlas_extras_tests;
mod vanilla_container_skins_tests;
mod vanilla_entity_particle_textures_tests;
mod vanilla_gui_sprites_tests;
mod vanilla_i18n_data_tests;
mod vanilla_official_extras_tests;
mod vanilla_renderer_visuals_tests;
mod vanilla_world_assets_tests;
mod viewmodel_pass_tests;
mod visibility_graph_flood_tests;
mod visual_parity_ci_tests;
mod visual_parity_end_to_end_tests;
mod visual_parity_tests;
mod volumetric_and_lighting_tests;
mod w1b_dynamic_ids_biome_tbdr_tests;
mod w1c_soft_reload_plamo3_ui_tests;
mod water_render_order_tests;
mod window_f3_keybinds_tests;
mod wire_client_math_qol_tests;
mod world_env_pass_tests;
