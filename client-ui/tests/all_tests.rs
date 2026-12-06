//! Consolidated integration test binary for `client-ui`.
//!
//! Grouping 37 independent integration test modules into a single crate
//! eliminates redundant link invocations during `cargo test` while keeping
//! every test function's module-qualified filter path intact.

mod all_tests {
    mod alpha5_play_ui_tests;
    mod block_inspector_hud_tests;
    mod claims_ui_tests;
    mod client_ui_tests;
    mod container_book_view_tests;
    mod container_gui_space_tests;
    mod container_screen_tests;
    mod container_sort_tests;
    mod exhaustive_layout_audit;
    mod font_text_pipeline_tests;
    mod font_wrap_and_chat_layout_tests;
    mod gamepad_tests;
    mod gui_scale_parity_tests;
    mod hud_heart_sprites_tests;
    mod hud_status_effect_tests;
    mod hud_widgets_tests;
    mod mod_manager_qol_catalog_tests;
    mod mod_manager_tests;
    mod multiplayer_screen_tests;
    mod polymorph_and_modsync_ui_tests;
    mod proportional_ascii_tests;
    mod pure_vanilla_parity_tests;
    mod recipe_browser_tests;
    mod recipe_overlay_tests;
    mod recipe_search_tests;
    mod retained_ui_cache_tests;
    mod seamless_ux_tests;
    mod settings_ux_and_i18n_tests;
    mod singleplayer_screen_tests;
    mod subtitle_hud_tests;
    mod ui_audit_p0_p1_fixes_tests;
    mod ui_clipping_and_cache_tests;
    mod ui_fix_3a_vanilla_taste_tests;
    mod ui_hud_state_tests;
    mod ui_settings_camera_qol_tests;
    mod ui_visual_and_interaction_audit_tests;
    mod workstation_gui_parity_tests;
}
