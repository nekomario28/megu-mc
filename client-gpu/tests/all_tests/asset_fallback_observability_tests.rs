// SPDX-License-Identifier: LGPL-3.0-or-later
//! Guard: silent approximate fallbacks must stay observable.
//!
//! AGENTS.md: a fallback may exist for resilience, but it must be observable
//! in logs/metrics/tests, and must never be the normal path for vanilla
//! assets that loaded successfully. The beta.3 defect class this pins is the
//! degraded zero-setup install — no client JAR, no generated `*_1211` facts —
//! rendering procedural placeholders while looking like a clean load.
//!
//! Every assertion below goes through the production seams
//! (`load_runtime_assets` / `VanillaAssetHealth` / the per-loader notes), so
//! removing a diagnostic or letting a fallback pass silently fails here.
//! Assertions deliberately avoid depending on whether the gitignored
//! generated facts happen to be installed in the build environment: the
//! report must name each artifact either way.

use megu_client_gpu::vanilla_assets_bridge::{load_runtime_assets, AssetHealthState};
use megu_client_gpu::vanilla_atlas_extras::VanillaAtlasExtras;
use megu_client_gpu::vanilla_gui_sprites::load_vanilla_gui_from_jar_bytes;
use megu_client_gpu::vanilla_jar::load_vanilla_entity_atlas_from_jar_bytes;
use megu_client_gpu::vanilla_world_assets::VanillaWorldAssets;

/// The consolidated health report is the load-time summary: with no client
/// JAR every texture subsystem must read degraded, and the report lines must
/// name each facts artifact and each procedural census.
#[test]
fn degraded_load_reports_every_missing_artifact_and_placeholder() {
    let assets = load_runtime_assets(None, None, None, &[], "en");
    let health = assets.health();

    assert!(!health.client_jar_supplied);
    assert!(health.degraded());

    // Every texture subsystem is on its procedural path with no JAR.
    assert!(health.entity_atlas_procedural > 0);
    assert!(health.particle_atlas_procedural > 0);
    assert!(health.world_textures_procedural > 0);
    assert!(health.gui_sprites_procedural > 0);
    assert!(!health.gui_panorama);
    assert!(health.atlas_extras_procedural > 0);
    assert_eq!(health.blockstates_loaded, 0);
    assert_eq!(health.block_models_loaded, 0);

    // The report names the missing artifacts and the visual consequence —
    // the properties that keep a degraded install from passing as vanilla.
    let text = health.report_lines().join("\n");
    assert!(text.contains("client JAR: MISSING"), "{text}");
    assert!(text.contains("vanilla_graphics_facts_1211.json"), "{text}");
    assert!(text.contains("vanilla_world_facts_1211.json"), "{text}");
    assert!(text.contains("map_colors_1211.json"), "{text}");
    assert!(text.contains("procedural"), "{text}");

    // Every facts slot resolves to a verdict and, when missing, carries the
    // reason the reader recorded — never a silent None.
    for (state, reason) in [
        (health.graphics_facts, &health.graphics_facts_reason),
        (health.world_facts, &health.world_facts_reason),
        (health.world_facts_app, &health.world_facts_app_reason),
        (
            health.map_decoration_facts,
            &health.map_decoration_facts_reason,
        ),
        (health.map_colors, &health.map_colors_reason),
    ] {
        match state {
            AssetHealthState::Ok | AssetHealthState::Unprobed => {}
            AssetHealthState::Missing => {
                assert!(reason.is_some(), "missing facts must name a reason");
            }
        }
    }
}

/// The world-assets loader must enumerate which catalog textures stayed
/// procedural — the environment/colormap/overlay/destroy-stage placeholders
/// behind wrong sky, weather and biome tints.
#[test]
fn world_assets_name_every_unresolved_texture() {
    let assets = VanillaWorldAssets::load_from_jar_and_packs(None, &[]);
    assert!(assets.procedural_assets > 0);
    assert!(
        assets
            .notes
            .iter()
            .any(|note| note.contains("unresolved") && note.contains("textures/")),
        "notes: {:?}",
        assets.notes
    );
}

/// The atlas-extras loader must report its procedural census even when no
/// archive is supplied at all.
#[test]
fn atlas_extras_report_procedural_census_without_jar() {
    let extras = VanillaAtlasExtras::load(None, &[]);
    assert_eq!(extras.from_jar_count(), 0);
    assert!(extras.fallback_count() > 0);
    assert!(
        extras
            .notes
            .iter()
            .any(|note| note.contains("no client JAR")),
        "notes: {:?}",
        extras.notes
    );
    assert!(
        extras
            .notes
            .iter()
            .any(|note| note.contains("procedural placeholders")),
        "notes: {:?}",
        extras.notes
    );
}

/// The entity/BER atlas must expose which sprite paths render procedural
/// placeholder pixels — the missing player model / entity texture class.
#[test]
fn entity_atlas_names_procedural_sprite_paths() {
    let atlas = load_vanilla_entity_atlas_from_jar_bytes(&[], &[]);
    assert!(!atlas.procedural_paths().is_empty());
    assert!(
        atlas
            .procedural_paths()
            .iter()
            .all(|path| path.contains("textures/")),
        "procedural paths: {:?}",
        atlas.procedural_paths()
    );
}

/// The GUI sprite loader must say when the JAR contributed nothing, instead
/// of serving every typed widget/HUD sprite from `procedural_fallbacks`
/// silently.
#[test]
fn gui_loader_names_the_empty_jar() {
    let gui = load_vanilla_gui_from_jar_bytes(&[], &[]);
    assert!(gui.procedural_sprite_count() > 0);
    assert!(!gui.has_panorama());
    assert!(
        gui.notes
            .iter()
            .any(|note| note.contains("supplied no GUI sprites")),
        "notes: {:?}",
        gui.notes
    );
}
