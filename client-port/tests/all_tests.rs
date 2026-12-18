//! Consolidated integration test binary for `megu-client-mesh` (`client-port`).
//!
//! Grouping these independent integration test modules into a single crate
//! eliminates 52 redundant link invocations during `cargo test` while keeping
//! every test function's module-qualified filter path intact.

mod all_tests {
    mod ambient_vfx_director_tests;
    mod asset_pipeline_tests;
    mod atlas_definition_tests;
    mod atlas_quality_tests;
    mod atlas_tests;
    mod b4_compact_quad_tests;
    mod ber_and_particles_tests;
    mod ber_instancing_tests;
    mod binary_greedy_meshing_tests;
    mod classic_ores_tests;
    mod compact_vertex_quantization_tests;
    mod crop_archetype_tests;
    mod crop_pipeline_integration_tests;
    mod crops_and_ores_3d_tests;
    mod cubic_3d_flora_tests;
    mod draw_order_tests;
    mod entity_cull_gate_tests;
    mod entity_humanoid_anim_tests;
    mod entity_rig_parity_tests;
    mod entity_rig_tests;
    mod entity_transform_parity_tests;
    mod entity_vanilla_uv_tests;
    mod ffi_roundtrip;
    mod firework_particle_tests;
    mod fx_port_345_tests;
    mod gpu_pipeline_tests;
    mod greedy_fluids_tests;
    mod hiz_culler_tests;
    mod layer_priority_tests;
    mod mesh_ber_wire_tests;
    mod model_baker_parity_tests;
    mod model_baker_tests;
    mod mt_port_snap_tests;
    mod paletted_meshing_tests;
    mod particle_fx_parity_tests;
    mod particles_ber_parity_tests;
    mod perceptual_gpu_offload_tests;
    mod png_decode_tests;
    mod qual_inei_port_tests;
    mod shaderpack_tests;
    mod space_sky_bridge_tests;
    mod tactile_effects_tests;
    mod terrain_particle_tests;
    mod ultra_port_1_tests;
    mod upload_budget_tests;
    mod vanilla_block_models_tests;
    mod vanilla_box_uv_tests;
    mod vanilla_cross_family_tests;
    mod vanilla_plus_3d_geom_audit_tests;
    mod vanilla_plus_3d_tests;
    mod vanilla_plus_mesher_pipeline_tests;
    mod vanilla_plus_nature_tests;
    mod vanilla_plus_visuals_tests;
    mod voxel_dda_shadows_tests;
}
