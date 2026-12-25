// SPDX-License-Identifier: LGPL-3.0-or-later
//! The renderer's fallback/notice channel, the dirty-checked lighting toggles
//! and the empty-lane uniform gates — all observed on a real device, skipping
//! cleanly when the host has no adapter.

use super::super::uniforms::sky_tier;
use super::super::{
    composite_optics_lane, effective_grading_tier, BuiltinShadowQuality, FluidSurface, GpuRenderer,
    VisualStylePreset, OFFSCREEN_FORMAT,
};
use crate::Camera;
use megu_client_mesh::RenderBackendPreference;

fn try_renderer() -> Option<GpuRenderer> {
    // `gpu_device_for_test` skips on a host without an adapter and panics on
    // an unexpected device failure — a defect in the request path, not a
    // silent skip.
    let ctx = crate::renderer::gpu_device_for_test(RenderBackendPreference::Auto)?;
    Some(GpuRenderer::new(ctx, OFFSCREEN_FORMAT))
}

/// `notice` is the renderer's only fallback channel, and `take_notice` is
/// its single consumer: a record is published exactly once, and reading it
/// without draining leaves it in place.
#[test]
fn take_notice_drains_exactly_once() {
    let Some(mut renderer) = try_renderer() else {
        return;
    };
    assert!(renderer.last_notice().is_none(), "a fresh renderer is silent");

    renderer.notice = Some("HDR post chain failed: no float target".to_owned());
    assert_eq!(
        renderer.last_notice(),
        Some("HDR post chain failed: no float target"),
        "a peek must not consume the record"
    );
    assert_eq!(
        renderer.take_notice().as_deref(),
        Some("HDR post chain failed: no float target")
    );
    assert!(renderer.last_notice().is_none());
    assert!(
        renderer.take_notice().is_none(),
        "a drained notice cannot be surfaced twice"
    );

    // `disable_shaderpack` is the toggle-off path: it clears the channel
    // rather than leaving the previous pack's verdict to be reported as if
    // it were this frame's.
    renderer.notice = Some("shaderpack \"x\" fell back".to_owned());
    renderer.disable_shaderpack();
    assert!(renderer.take_notice().is_none());
}

/// Both lighting setters are idempotent: republishing an unchanged value
/// must not touch the live frame's stable shadow uniform, so a settings
/// apply that changes something else cannot disturb a mid-frame toggle.
#[test]
fn lighting_setters_are_dirty_checked() {
    let Some(mut renderer) = try_renderer() else {
        return;
    };
    // Defaults: comfort exposure and indirect bounce OFF (matching
    // `VideoSettings::default` — no configuration means vanilla), night
    // sky on.
    assert!(!renderer.comfort_exposure);
    assert!(!renderer.indirect_light_bounce);
    assert!(renderer.night_sky_enabled);

    // Unchanged publishes are early returns — nothing to observe on the
    // frame state because there is no frame yet, and no state drift either.
    renderer.set_lighting_comfort_flags(false, false);
    renderer.set_night_sky(true);
    assert!(!renderer.comfort_exposure && !renderer.indirect_light_bounce);
    assert!(renderer.night_sky_enabled);

    renderer.set_lighting_comfort_flags(true, false);
    assert!(renderer.comfort_exposure);
    assert!(!renderer.indirect_light_bounce);
    // Idempotent second call.
    renderer.set_lighting_comfort_flags(true, false);
    assert!(renderer.comfort_exposure);

    renderer.set_night_sky(false);
    assert!(!renderer.night_sky_enabled);
    renderer.set_night_sky(false);
    assert!(!renderer.night_sky_enabled);
    renderer.set_night_sky(true);
    assert!(renderer.night_sky_enabled);
}

/// The default renderer is the vanilla receiver: no invented terrain term
/// is on before a settings page publishes one, and the `optics` lanes it
/// writes are all zero, so `COMPOSITE_TERRAIN_WGSL` runs its vanilla
/// branch unchanged. This pins the constructor against
/// `VideoSettings::default`, which is the authority.
#[test]
fn gpu_renderer_defaults_comfort_and_bounce_off_for_vanilla_parity() {
    let Some(renderer) = try_renderer() else {
        return;
    };
    assert_eq!(renderer.visual_style(), VisualStylePreset::Vanilla);
    assert!(!renderer.comfort_exposure);
    assert!(!renderer.indirect_light_bounce);

    let vanilla = composite_optics_lane(
        renderer.visual_style(),
        renderer.comfort_exposure,
        renderer.indirect_light_bounce,
        renderer.cloud_deck_coverage(),
        6_000,
    );
    assert_eq!(vanilla[0], 0.0, "no invented terrain term by default");
    assert_eq!(vanilla[1], 0.0, "no cloud deck by default");
    assert!(
        (vanilla[2] - 0.25).abs() < 1.0e-6,
        "day phase comes from the tick clock"
    );
    assert_eq!(
        effective_grading_tier(renderer.visual_style(), renderer.shadow_quality),
        0.0,
        "the vanilla default shades at the vanilla rung"
    );

    // Both toggles and the deck do reach the lane once they are on, so the
    // constructor default is not a dead end for the feature.
    let natural = composite_optics_lane(
        VisualStylePreset::MeguNatural,
        true,
        true,
        0.6,
        24_000,
    );
    assert_eq!(natural[0] as u32, 3, "both enable bits are packed");
    assert!((natural[1] - 0.6).abs() < 1.0e-6);
    assert_eq!(natural[2], 0.0, "a full day wraps the phase");
}

/// `MeguNatural` grades at the enhanced rung even with shadow maps off —
/// the wash-out this audit found was vanilla tier-0 shading pushed through
/// AgX + bloom — and a frame whose volumetric stage has no cascade map
/// says so exactly once instead of dropping the effect silently.
#[test]
fn megu_natural_keeps_enhanced_grading_tier_even_without_shadow_map_and_emits_notice() {
    for quality in [
        BuiltinShadowQuality::Off,
        BuiltinShadowQuality::Low,
        BuiltinShadowQuality::Medium,
        BuiltinShadowQuality::High,
    ] {
        assert_eq!(
            effective_grading_tier(VisualStylePreset::Vanilla, quality),
            sky_tier(quality),
            "Vanilla keeps the shadow rung verbatim at {quality:?}"
        );
        assert!(
            effective_grading_tier(VisualStylePreset::MeguNatural, quality) >= 2.0,
            "MeguNatural must grade at the enhanced rung at {quality:?}"
        );
    }
    assert_eq!(
        effective_grading_tier(VisualStylePreset::Vanilla, BuiltinShadowQuality::Off),
        0.0,
        "Shadows: Off stays 100% vanilla"
    );
    assert_eq!(
        effective_grading_tier(VisualStylePreset::MeguNatural, BuiltinShadowQuality::Off),
        2.0,
        "shafts, wetness, SSS and hemisphere bounce stay live without a map"
    );

    let Some(mut renderer) = try_renderer() else {
        return;
    };
    assert!(renderer.shadow.is_none(), "no cascade map at construction");
    renderer.set_visual_style(VisualStylePreset::MeguNatural);
    renderer.notice = None;
    renderer.note_volumetric_shadow_requirement();
    let notice = renderer.notice.clone().unwrap_or_default();
    assert!(
        notice.contains("volumetric") && notice.contains("shadow map"),
        "a missing cascade map must be observable, not silent: {notice:?}"
    );
    // Unchanged state: no second write, so the HUD cannot be spammed.
    renderer.notice = None;
    renderer.note_volumetric_shadow_requirement();
    assert!(renderer.notice.is_none(), "one notice per transition");
    // Leaving the preset clears the latch, so re-entering reports again.
    renderer.set_visual_style(VisualStylePreset::Vanilla);
    assert!(!renderer.volumetric_shadow_missing);
    renderer.set_visual_style(VisualStylePreset::MeguNatural);
    renderer.notice = None;
    renderer.note_volumetric_shadow_requirement();
    assert!(renderer.notice.is_some());
}

/// The HDR grade is host-owned now: publishing it is dirty-checked, and a
/// real change drops the lazily-built pipeline so the next `MeguNatural`
/// frame rebuilds exposure/bloom from the new config instead of the
/// baked-in default.
#[test]
fn hdr_tonemap_config_is_dirty_checked_and_rebuilds_the_pipeline() {
    let Some(mut renderer) = try_renderer() else {
        return;
    };
    assert_eq!(
        renderer.hdr_config,
        crate::hdr_tonemap::HdrTonemapConfig::default(),
        "an unconfigured renderer runs the documented default grade"
    );
    // Unchanged publish: no invalidation of live stages.
    renderer.set_hdr_tonemap_config(crate::hdr_tonemap::HdrTonemapConfig::default());
    let tuned = crate::hdr_tonemap::HdrTonemapConfig {
        exposure_compensation: 0.35,
        bloom_intensity: 0.8,
        ..crate::hdr_tonemap::HdrTonemapConfig::default()
    };
    renderer.set_hdr_tonemap_config(tuned);
    assert_eq!(renderer.hdr_config, tuned);
    assert!(
        renderer.hdr_pipeline.is_none(),
        "a grade change must invalidate the built pipeline"
    );
    renderer.set_hdr_tonemap_config(tuned);
    assert_eq!(renderer.hdr_config, tuned);
}

/// The preset owns the water tier: `MeguNatural` finally reaches the
/// bespoke `MEGU_WATER_SURFACE_WGSL` waves/Fresnel/caustics pass and
/// `Vanilla` restores the atlased translucent path, with a one-shot
/// re-stage signal the host uses to rebuild loaded section geometry.
#[test]
fn megu_natural_enables_stylised_water_and_vanilla_restores_vanilla_water() {
    if FluidSurface::from_env_override().is_some() {
        // An explicit operator pin outranks the preset by contract.
        crate::renderer::skip_without_gpu("MEGU_FLUID_SURFACE pins the water tier");
        return;
    }
    let Some(mut renderer) = try_renderer() else {
        return;
    };
    assert_eq!(
        renderer.fluid_surface,
        FluidSurface::Vanilla,
        "the default renderer draws vanilla water"
    );
    assert!(!renderer.fluid_surface.uses_water_pass());
    assert!(
        !renderer.take_fluid_surface_changed(),
        "a fresh renderer has nothing to re-stage"
    );

    renderer.set_visual_style(VisualStylePreset::MeguNatural);
    assert_eq!(renderer.fluid_surface, FluidSurface::Stylised);
    assert!(
        renderer.fluid_surface.uses_water_pass(),
        "MeguNatural must reach the water pass, not just allocate it"
    );
    assert!(
        renderer.take_fluid_surface_changed(),
        "the host has to rebuild sections decoded against vanilla water"
    );
    assert!(!renderer.take_fluid_surface_changed(), "the signal is one-shot");
    // Republishing the same preset is not a change.
    renderer.set_visual_style(VisualStylePreset::MeguNatural);
    assert!(!renderer.take_fluid_surface_changed());

    renderer.set_visual_style(VisualStylePreset::Vanilla);
    assert_eq!(renderer.fluid_surface, FluidSurface::Vanilla);
    assert!(!renderer.fluid_surface.uses_water_pass());
    assert!(renderer.take_fluid_surface_changed());

    // The explicit setter is the runtime escape hatch and is idempotent.
    assert!(renderer.set_fluid_surface(FluidSurface::Stylised));
    assert!(!renderer.set_fluid_surface(FluidSurface::Stylised));
    assert!(renderer.take_fluid_surface_changed());
}

/// The dirty checks are what make a republish free, and their only
/// observable effect is the uniform patch they skip — which needs a live
/// frame this fixture does not have. The early returns are therefore pinned
/// in production source: a settings apply that changed something else must
/// not reach the frame's stable shadow block.
#[test]
fn lighting_setters_early_return_on_an_unchanged_publish() {
    let production = include_str!("../world_env.rs");

    let comfort = production
        .find("pub fn set_lighting_comfort_flags(")
        .expect("the comfort setter must exist");
    let night = production
        .find("pub fn set_night_sky(")
        .expect("the night-sky setter must exist");
    let comfort_body = &production[comfort..night];
    let early_return = comfort_body
        .find("return;")
        .expect("an unchanged comfort pair must bail out");
    let patch = comfort_body
        .find("apply_lighting_feature_flags(")
        .expect("a changed pair must patch the frame state");
    assert!(
        early_return < patch,
        "the comfort/night-sky dirty check has to run before the patch"
    );
    assert!(
        comfort_body.contains("self.comfort_exposure == comfort_exposure")
            && comfort_body.contains("self.indirect_light_bounce == indirect_light_bounce"),
        "both comfort lanes are part of the dirty key"
    );

    let night_body = &production[night..];
    let night_end = night_body
        .find("fn encode_title_panorama_if_active(")
        .expect("the night-sky setter end must be locatable");
    let night_body = &night_body[..night_end];
    let early_return = night_body
        .find("return;")
        .expect("an unchanged night-sky toggle must bail out");
    let patch = night_body
        .find("celestial_params[0]")
        .expect("a disabled night sky must zero the star gate");
    assert!(
        early_return < patch,
        "the night-sky dirty check has to run before the patch"
    );
}

/// A frame with no staged overlay/FX geometry must not upload either lane's
/// uniform: nothing samples it, because both `encode` paths skip an empty
/// ring. A staged lane still gets this frame's matrix.
#[test]
fn empty_overlay_and_fx_lanes_skip_their_frame_uniforms() {
    let Some(mut renderer) = try_renderer() else {
        return;
    };
    let camera = Camera::default();

    assert!(!renderer.entity_overlay_frame_uniforms_needed());
    assert!(!renderer.entity_fx_frame_uniforms_needed());

    // First upload with every lane empty: the guard skips it, so the
    // overlay uniform keeps its constructor value even though this frame's
    // glint clock advanced.
    let before = renderer.entity_overlay_uniforms();
    renderer.entity_overlay_clock = 12.5;
    renderer.write_frame_uniforms(&camera, 16.0 / 9.0, [0.5, 0.6, 0.7], 8.0, 96.0, 6_000);
    assert_eq!(
        renderer.entity_overlay_uniforms(),
        before,
        "an empty overlay lane must not pay an upload"
    );

    // One staged lightning quad arms the fx lane, so the same call now
    // writes that lane's uniform.
    let quad = megu_client_mesh::entity_aux_visuals::EntityAuxQuad {
        vertices: [megu_client_mesh::entity_aux_visuals::EntityAuxVertex {
            position: [0.0, 0.0, 0.0],
            normal: [0.0, 1.0, 0.0],
            uv: [0.0, 0.0],
            color: [1.0; 4],
            light: 0x00f0_00f0,
        }; 4],
    };
    renderer.stage_entity_fx_lightning(&[quad], [0.0; 3]);
    assert_eq!(renderer.entity_fx_lightning_quad_count(), 1);
    assert!(renderer.entity_fx_frame_uniforms_needed());
    assert!(
        !renderer.entity_overlay_frame_uniforms_needed(),
        "the overlay gate stays shut with only the bolt staged"
    );
}
