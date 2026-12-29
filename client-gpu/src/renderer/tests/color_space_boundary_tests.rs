// SPDX-License-Identifier: LGPL-3.0-or-later
//! Producer-side colour-space boundaries: fog, clear colour and the composite
//! grade's tier lane.

use super::super::uniforms::sky_tier;
use super::super::{entity_quad_tint, srgb_rgb_to_linear, COMPOSITE_TERRAIN_WGSL};
use crate::subworld_render::COMPOSITE_LIT_WGSL;
use megu_client_mesh::builtin_shadow_wgsl::BuiltinShadowQuality;

/// IEC 61966-2-1 EOTF, written out here so the shared helper cannot hide a
/// typo behind itself.
fn eotf(channel: f32) -> f32 {
    if channel <= 0.04045 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

/// `FogRenderer.setupColor` hands over `byte / 255`; the frame uniform and
/// the `_SRGB` clear value want linear light.
#[test]
fn fog_triples_are_decoded_into_linear_light() {
    // Noon Overworld fog `#649EC8`, a rainy evening, a Nether orange and
    // both ends of the transfer function.
    for fog in [
        [100.0 / 255.0, 158.0 / 255.0, 200.0 / 255.0],
        [0.18, 0.20, 0.26],
        [0.72, 0.28, 0.16],
        [0.04045, 0.5, 0.9],
        [0.0, 0.0031308, 1.0],
    ] {
        let linear = srgb_rgb_to_linear(fog);
        for channel in 0..3 {
            let expected = eotf(fog[channel]);
            assert!(
                (linear[channel] - expected).abs() < 1.0e-6,
                "{fog:?} channel {channel}: {} vs {expected}",
                linear[channel]
            );
        }
    }
    // The audit's golden byte: 100 arrives at the shader as 0.1274, not
    // 0.392, so a fully fogged fragment displays 100 rather than 168.
    let fog = srgb_rgb_to_linear([100.0 / 255.0; 3]);
    assert!((fog[0] - 0.127_437_9).abs() < 1.0e-6, "{fog:?}");
    // White and black are fixed points: a clear can never drift there.
    assert_eq!(srgb_rgb_to_linear([1.0; 3]), [1.0; 3]);
    assert_eq!(srgb_rgb_to_linear([0.0; 3]), [0.0; 3]);
}

/// `Shadows: Off` is the vanilla-parity rung: the composite fragments emit
/// their computed linear value untouched, which is what makes the horizon
/// agree with the (also ungraded) dome.
#[test]
fn the_vanilla_rung_carries_no_grade() {
    assert_eq!(sky_tier(BuiltinShadowQuality::Off), 0.0);
    // Every preset above `Off` is a deliberate divergence and must be on.
    for quality in [
        BuiltinShadowQuality::Feather,
        BuiltinShadowQuality::Low,
        BuiltinShadowQuality::Natural,
        BuiltinShadowQuality::Medium,
        BuiltinShadowQuality::High,
    ] {
        assert!(sky_tier(quality) >= 1.0, "{quality:?}");
    }
}

/// The grade has one definition per world module and every fragment body
/// calls it, so the `f16` splice and the `f32` module cannot diverge.
#[test]
fn both_world_modules_grade_through_the_tier_lane() {
    for (name, source, callers) in [
        ("terrain", COMPOSITE_TERRAIN_WGSL, 2),
        ("lit", COMPOSITE_LIT_WGSL, 1),
    ] {
        assert_eq!(
            source
                .matches("fn grade(color: vec3<f32>) -> vec3<f32>")
                .count(),
            1,
            "{name}: the grade must have exactly one definition"
        );
        assert!(source.contains("if (env.tone.x < 1.0) {"), "{name}");
        assert_eq!(
            source.matches("grade(color),").count(),
            callers,
            "{name}: every fragment must return through the grade"
        );
        assert!(
            !source.contains("(filmic(color),"),
            "{name}: a fragment still bypasses the tier gate"
        );
    }
    // The `f16` terrain variant swaps only the dynamic-light aliases, so
    // its fragment bodies stay byte-identical to `COMPOSITE_TERRAIN_WGSL`
    // (preventing f16 drift on fluid UVs, mip gradients, cutout_mipped 0.5
    // threshold, and tier grading).
    let terrain_f16 = super::super::terrain_wgsl_f16();
    assert!(terrain_f16.starts_with("enable f16;\n"));
    assert!(terrain_f16.contains("alias DynLightVec = vec3<f16>;"));
    assert_eq!(
        terrain_f16
            .matches("fn grade(color: vec3<f32>) -> vec3<f32>")
            .count(),
        1
    );
    assert_eq!(terrain_f16.matches("grade(color),").count(), 2);
    let anchor = "@fragment\nfn terrain_fs(in: TerrainFragment)";
    let f32_frag =
        &COMPOSITE_TERRAIN_WGSL[COMPOSITE_TERRAIN_WGSL.find(anchor).expect("f32 anchor")..];
    let f16_frag = &terrain_f16[terrain_f16.find(anchor).expect("f16 anchor")..];
    assert_eq!(
        f16_frag, f32_frag,
        "f16 terrain fragment stages must stay byte-identical to f32"
    );
    assert!(
        f16_frag.contains("terrain_atlas_sample("),
        "f16 terrain must use terrain_atlas_sample (fluid rotation + mip grad)"
    );
    assert!(
        f16_frag.contains("select(0.1, 0.5, in.atlas_anim.z > 0.5)"),
        "f16 terrain must keep the leaves-only cutout_mipped 0.5 threshold"
    );
}

/// The tint lane is decoded at the producer, before the `unorm8x4` albedo
/// pack that is symmetric and therefore space-neutral.
#[test]
fn the_entity_tint_lane_decodes_on_the_producer() {
    // `0x80` is sRGB 0.502, which is linear 0.2159.
    let tint = entity_quad_tint((1 << 30) | 0x0100_0000 | 0x808080, [1.0; 3]);
    assert!((tint[0] - 0.215_860_5).abs() < 1.0e-6, "{tint:?}");
}

/// The translucent pass draws back-to-front: the sort key is the
/// squared distance to the section centre (`coord * 16 + 8`), ties
/// break on `coord` so `HashMap` iteration order can never leak into
/// the draw order.
#[test]
fn translucent_sections_sort_far_to_near_with_coord_ties() {
    use super::super::{translucent_section_distance2, translucent_section_order, SectionCoord};
    let camera = [8.0, 8.0, 8.0];
    let mut entries = vec![
        SectionCoord(0, 0, 0),
        SectionCoord(-1, 0, 0),
        SectionCoord(0, -1, 0),
        SectionCoord(1, 0, 0),
        SectionCoord(2, 0, 0),
        SectionCoord(0, 0, -3),
    ]
    .into_iter()
    .map(|coord| (translucent_section_distance2(coord, camera), coord))
    .collect::<Vec<_>>();
    entries.sort_by(translucent_section_order);
    let order: Vec<SectionCoord> = entries.iter().map(|(_, coord)| *coord).collect();
    // Centres: (0,0,-3)→z=-40, (2,0,0)→x=40, then the three 256-distance
    // ties ordered by coord, then the camera's own section last.
    assert_eq!(
        order,
        vec![
            SectionCoord(0, 0, -3),
            SectionCoord(2, 0, 0),
            SectionCoord(-1, 0, 0),
            SectionCoord(0, -1, 0),
            SectionCoord(1, 0, 0),
            SectionCoord(0, 0, 0),
        ]
    );
    // The sort is a pure function of the keys: shuffling the input
    // reproduces the identical order.
    let mut shuffled = entries.clone();
    shuffled.reverse();
    shuffled.sort_by(translucent_section_order);
    assert_eq!(shuffled.iter().map(|(_, c)| *c).collect::<Vec<_>>(), order);
}

/// `RenderType.lines()` layers its geometry with
/// `VIEW_OFFSET_Z_LAYERING`; the debug-line pipeline carries the same
/// pull as a negative depth bias so coplanar block faces cannot
/// z-fight the selection outline.
#[test]
fn debug_lines_carry_the_view_offset_depth_bias() {
    let state = super::super::debug_line_depth_stencil();
    assert!(!state.depth_write_enabled.unwrap());
    assert_eq!(state.depth_compare, Some(wgpu::CompareFunction::LessEqual));
    let bias = state.bias;
    assert_eq!(bias.constant, -2);
    assert_eq!(bias.slope_scale, -1.0);
    assert_eq!(bias.clamp, 0.0);
}

/// `set_fog_mob_effects`/`set_world_is_flat`/`set_biome_sky_fog_colors`
/// feed the live `FogRenderer` producers: the override priority
/// (lava/powder snow > blindness > darkness > water > air), the
/// `FOG_SKY`/`FOG_TERRAIN` ranges and the `clear_color_scale` void
/// darkening all come out of `resolve_frame_sky`.
#[test]
fn fog_state_setters_drive_the_live_vanilla_sky() {
    use super::super::{GpuRenderer, OFFSCREEN_FORMAT};
    use megu_client_mesh::RenderBackendPreference;
    let Ok(ctx) = request_gpu_device(RenderBackendPreference::Auto, None, None) else {
        crate::renderer::skip_without_gpu("fog state test: no wgpu adapter");
        return;
    };
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    let rd = crate::vanilla_render_distance_blocks(12);

    // Default procedural world: air fog, `0.03125` void scale.
    assert_eq!(
        renderer.live_vanilla_fog_override(),
        crate::atmosphere::VanillaFogOverride::None
    );
    let base = renderer.resolve_frame_sky(6_000, rd, 64.0);
    // Terrain keeps the `rd - clamp(rd/10, 4, 64)` near band; the sky
    // mode resolves `(0, rd)` on the same unfloored distance.
    assert!((base.fog_range.0 - (rd - (rd / 10.0).clamp(4.0, 64.0))).abs() < 1.0e-4);
    assert!((base.fog_range.1 - rd).abs() < 1.0e-4);
    assert_eq!(base.sky_fog_range, (0.0, rd));

    // Blindness with >20 ticks left saturates `ger$a`'s lerp: terrain
    // `(1.25, 5)`, sky `(0, 4)` at any render distance.
    renderer.set_fog_mob_effects(Some(100), None, 0.5);
    let blind = renderer.resolve_frame_sky(6_000, rd, 64.0);
    assert!((blind.fog_range.0 - 1.25).abs() < 1.0e-4);
    assert!((blind.fog_range.1 - 5.0).abs() < 1.0e-4);
    assert!((blind.sky_fog_range.0).abs() < 1.0e-6);
    assert!((blind.sky_fog_range.1 - 4.0).abs() < 1.0e-4);
    // The effect factor replaces the void factor: at the world bottom
    // the fog still reads black, not the `0.03125`-scaled void ramp.
    let blind_deep = renderer.resolve_frame_sky(6_000, rd, -63.0);
    assert!(blind_deep.fog_rgb.iter().all(|c| *c <= 0.05));

    // Darkness blend `0.5` lerps the end toward `15.0`:
    // `f6 = 192 + 0.5 * (15 - 192) = 103.5`.
    renderer.set_fog_mob_effects(None, Some(240), 0.5);
    let dark = renderer.resolve_frame_sky(6_000, rd, 64.0);
    assert!((dark.fog_range.1 - 103.5).abs() < 1.0e-3);
    assert!((dark.fog_range.0 - 77.625).abs() < 1.0e-3);
    assert!((dark.sky_fog_range.1 - 103.5).abs() < 1.0e-3);
    assert_eq!(dark.sky_fog_range.0, 0.0);

    // Both effects: blindness resolves first (`ger.c` list order).
    renderer.set_fog_mob_effects(Some(100), Some(240), 0.5);
    let both = renderer.resolve_frame_sky(6_000, rd, 64.0);
    assert!((both.fog_range.1 - 5.0).abs() < 1.0e-4);

    // Lava/powder snow beat every status effect.
    renderer.set_world_env_frame(
        0,
        0.0,
        0.0,
        0,
        crate::atmosphere::CameraFluid::Lava,
        false,
        0,
        [0.0; 3],
        0.0,
    );
    renderer.set_fog_mob_effects(Some(100), Some(240), 0.5);
    let lava = renderer.resolve_frame_sky(6_000, rd, 64.0);
    assert!((lava.fog_range.0 - 0.25).abs() < 1.0e-6);
    assert!((lava.fog_range.1 - 1.0).abs() < 1.0e-6);
    renderer.set_world_env_frame(
        0,
        0.0,
        0.0,
        0,
        crate::atmosphere::CameraFluid::None,
        false,
        0,
        [0.0; 3],
        0.0,
    );
    renderer.set_fog_mob_effects(None, None, 1.0);

    // `is_flat` lifts `clear_color_scale` to `1.0`: below the build
    // floor the void factor hits `1.0` far sooner than `0.03125`.
    let procedural = renderer.resolve_frame_sky(6_000, rd, -40.0);
    let flat = {
        renderer.set_world_is_flat(true);
        renderer.resolve_frame_sky(6_000, rd, -40.0)
    };
    renderer.set_world_is_flat(false);
    // eye -40, min_build -64: procedural factor = 24 * 0.03125 = 0.75
    // → fog * 0.5625; flat factor = 24 → clamped 1.0 → fog untouched.
    for i in 0..3 {
        assert!(
            flat.fog_rgb[i] > procedural.fog_rgb[i],
            "flat {flat:?} vs procedural {procedural:?}"
        );
    }
    let flat_deep = {
        renderer.set_world_is_flat(true);
        // At eye -63.8 (0.2 above min_build -64), flat clear_color_scale=1.0
        // yields factor 0.2 -> squared 0.04 < 0.05.
        let deep = renderer.resolve_frame_sky(6_000, rd, -63.8);
        renderer.set_world_is_flat(false);
        deep
    };
    assert!(flat_deep.fog_rgb.iter().all(|c| *c < 0.05));

    // Biome colours reach every producer the input carries.
    renderer.set_biome_sky_fog_colors([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]);
    renderer.set_fog_mob_effects(None, None, 1.0);
    renderer.set_world_env_frame(
        0,
        0.0,
        0.0,
        0,
        crate::atmosphere::CameraFluid::Water,
        false,
        0,
        [0.0; 3],
        0.0,
    );
    let water = renderer.resolve_frame_sky(6_000, rd, 64.0);
    assert!(
        water.fog_rgb.iter().any(|c| *c > 0.5),
        "{:?}",
        water.fog_rgb
    );
}

/// W11 live wiring: `set_camera` stages the camera look vector into
/// `resolve_frame_sky`, so the dawn/dusk sunrise fog tint follows the
/// actual view direction; the Night Vision lane feeds
/// `night_vision_scale` only while the Darkness lane is off.
#[test]
fn live_camera_and_light_lanes_feed_the_frame_sky() {
    use super::super::{GpuRenderer, OFFSCREEN_FORMAT};
    use crate::Camera;
    use megu_client_mesh::RenderBackendPreference;
    let Ok(ctx) = request_gpu_device(RenderBackendPreference::Auto, None, None) else {
        crate::renderer::skip_without_gpu("live sky input test: no wgpu adapter");
        return;
    };
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    // `set_world_env_frame` is the window's per-frame producer; its
    // `sun_dir` lane is what `live_day_time_ticks` reads back.
    let env = |renderer: &mut GpuRenderer, ticks: u64| {
        renderer.set_world_env_frame(
            0,
            0.0,
            0.0,
            0,
            crate::atmosphere::CameraFluid::None,
            false,
            0,
            megu_client_mesh::builtin_shadow_wgsl::compute_sun_direction(ticks),
            0.0,
        );
    };
    let position = [8.0, 64.0, 8.0];
    let camera = |yaw: f32| Camera {
        position,
        yaw_deg: yaw,
        pitch_deg: 0.0,
        ..Camera::default()
    };
    let aspect = 16.0 / 9.0;

    // Dawn (tick 0): the +X look axis tints the fog, -X leaves it
    // vanilla — `set_camera` must stage `forward_vector`, not leave
    // the inert `[0; 3]` default.
    env(&mut renderer, 0);
    let toward = renderer.set_camera(&camera(90.0), aspect);
    let away = renderer.set_camera(&camera(-90.0), aspect);
    assert_ne!(
        toward.fog_rgb, away.fog_rgb,
        "dawn fog tint must follow the staged look vector: {toward:?} vs {away:?}"
    );

    // Noon (tick 6000): no sunrise colour, the look axis is inert.
    env(&mut renderer, 6_000);
    let noon_toward = renderer.set_camera(&camera(90.0), aspect);
    let noon_away = renderer.set_camera(&camera(-90.0), aspect);
    assert_eq!(noon_toward.fog_rgb, noon_away.fog_rgb);

    // Midnight (tick 18000): Night Vision lifts the fog; the Darkness
    // lane suppresses it exactly like vanilla's
    // `hasEffect(DARKNESS)` gate on `getNightVisionScale`.
    env(&mut renderer, 18_000);
    renderer.set_light_effect_state(0.0, 0.0, 0.0);
    let nv_off = renderer.set_camera(&camera(0.0), aspect);
    renderer.set_light_effect_state(1.0, 0.0, 0.0);
    let nv_on = renderer.set_camera(&camera(0.0), aspect);
    assert_ne!(
        nv_on.fog_rgb, nv_off.fog_rgb,
        "night vision must lift the live midnight fog"
    );
    renderer.set_light_effect_state(1.0, 1.0, 0.0);
    let nv_dark = renderer.set_camera(&camera(0.0), aspect);
    assert_eq!(
        nv_dark.fog_rgb, nv_off.fog_rgb,
        "the Darkness effect suppresses the Night Vision fog lift"
    );
}

/// W11: `set_hybrid_cubic_clouds` modulates
/// `VolumetricFrame::sun_intensity` through the live cloud-shadow
/// field — `1.0`/bit-identical while disabled, the sampled
/// attenuation while enabled.
#[test]
fn hybrid_cloud_toggle_scales_volumetric_sun_intensity() {
    use super::super::{GpuRenderer, OFFSCREEN_FORMAT};
    use crate::world_env_pass::{
        sample_cloud_shadow_attenuation_with, HybridCloudShadingParams,
    };
    use crate::Camera;
    use megu_client_mesh::RenderBackendPreference;
    let Ok(ctx) = request_gpu_device(RenderBackendPreference::Auto, None, None) else {
        crate::renderer::skip_without_gpu("cloud shadow test: no wgpu adapter");
        return;
    };
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    renderer.set_world_env_frame(
        0,
        1.0,
        0.0,
        0,
        crate::atmosphere::CameraFluid::None,
        false,
        0,
        megu_client_mesh::builtin_shadow_wgsl::compute_sun_direction(6_000),
        0.0,
    );
    let camera = Camera {
        position: [12.0, 64.0, -8.0],
        yaw_deg: 0.0,
        pitch_deg: -10.0,
        ..Camera::default()
    };
    let _ = renderer.set_camera(&camera, 16.0 / 9.0);
    let world_time_ticks = 6_000u64;

    // Disabled (Vanilla default): the sun term passes through
    // untouched — `sun_intensity` is exactly the atmosphere value.
    renderer.set_hybrid_cubic_clouds(false);
    let plain = renderer.volumetric_frame(&camera, world_time_ticks, 16.0 / 9.0);
    let atmosphere = renderer
        .frame_sky
        .expect("set_camera staged the frame sky")
        .atmosphere
        .sun_intensity
        .max(0.0);
    assert!(atmosphere > 0.0, "noon sun must be lit: {atmosphere}");
    assert_eq!(
        plain.sun_intensity, atmosphere,
        "disabled hybrid clouds must keep sun_intensity bit-identical"
    );

    // Enabled under full rain the deck coverage is high; the field
    // attenuation at this site/time must reproduce exactly.
    renderer.set_hybrid_cubic_clouds(true);
    let coverage = renderer.cloud_shadow_coverage();
    assert!(coverage > 0.0, "full rain must raise cloud coverage");
    let shaded = renderer.volumetric_frame(&camera, world_time_ticks, 16.0 / 9.0);
    let expected = atmosphere
        * sample_cloud_shadow_attenuation_with(
            HybridCloudShadingParams::default(),
            [camera.position[0], camera.position[2]],
            shaded.time_sec,
            coverage,
        );
    assert!(
        (shaded.sun_intensity - expected).abs() < 1.0e-6,
        "enabled hybrid clouds must apply the sampled attenuation: {} vs {expected}",
        shaded.sun_intensity
    );
    assert!(
        shaded.sun_intensity <= plain.sun_intensity
            && shaded.sun_intensity >= plain.sun_intensity * 0.6,
        "attenuation stays inside the soft floor: {} vs {}",
        shaded.sun_intensity,
        plain.sun_intensity
    );
}

/// Both seamless-portal WGSL stages parse and validate under naga —
/// the stencil quad rasterizer and the fullscreen composite blit.
#[test]
fn seamless_portal_wgsl_validates_under_naga() {
    use super::super::{PORTAL_COMPOSITE_WGSL, PORTAL_STENCIL_WGSL};
    use wgpu::naga::{
        front::wgsl,
        valid::{Capabilities, ValidationFlags, Validator},
    };
    for (name, source) in [
        ("PORTAL_STENCIL_WGSL", PORTAL_STENCIL_WGSL),
        ("PORTAL_COMPOSITE_WGSL", PORTAL_COMPOSITE_WGSL),
    ] {
        let module = wgsl::parse_str(source)
            .unwrap_or_else(|err| panic!("{name}: {}", err.emit_to_string(source)));
        Validator::new(ValidationFlags::all(), Capabilities::all())
            .validate(&module)
            .unwrap_or_else(|err| panic!("{name}: {}", err.emit_to_string(source)));
    }
}

/// A gate spec on the `+Z` source frame dead ahead of the camera —
/// the same canonical shape `SeamlessGateSpec::new` produces.
pub(super) fn portal_test_gate(
    gate_id: u64,
    target_dim: &str,
) -> megu_proto::seamless_portal::SeamlessGateSpec {
    megu_proto::seamless_portal::SeamlessGateSpec::new(
        gate_id,
        "minecraft:overworld",
        target_dim,
        [0.0, 64.0, 0.0],
        [0.0, 64.0, 8.0],
    )
}

/// `build_portal_camera_uniforms` produces a finite, oblique-clipped
/// destination `view_proj` (provably different from the unclipped
/// camera projection), a stencil aperture inside NDC for a gate dead
/// ahead, the `max_recursion.min(2)` clamp, and the off-screen
/// collapse for a gate behind the eye.
#[test]
fn portal_camera_uniforms_clip_and_degrade_cleanly() {
    use super::super::{build_portal_camera_uniforms, Camera};
    let camera = Camera {
        position: [0.0, 64.0, 10.0],
        yaw_deg: 0.0,
        pitch_deg: 0.0,
        ..Camera::default()
    };
    let aspect = 16.0 / 9.0;
    let mut spec = portal_test_gate(1, "minecraft:the_nether");
    spec.max_recursion = 8;

    let config = build_portal_camera_uniforms(&camera, &spec, aspect)
        .expect("finite gate in front of the camera");
    assert_eq!(config.gate_id, 1);
    // `min(2)` clamp: the wire cap is 8, the client grants 2.
    assert_eq!(config.recursion_depth, 2);
    assert!(config.view_proj.iter().flatten().all(|v| v.is_finite()));
    // The oblique near-plane clip must actually fold into the matrix:
    // `view_proj` differs from the unclipped camera projection, and
    // `camera.view_projection` is exactly that unclipped matrix.
    let unclipped = config.camera.view_projection(aspect);
    let max_delta = config
        .view_proj
        .iter()
        .flatten()
        .zip(unclipped.iter().flatten())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    assert!(
        max_delta > 1.0e-6,
        "oblique clip left the destination projection untouched (max delta {max_delta})"
    );
    // Aperture: a 2×2-block gate ~10 blocks ahead lands well inside
    // NDC — never the (2, 2) off-screen sentinel.
    for corner in config.aperture_ndc {
        assert!(
            corner[0].abs() <= 1.0 && corner[1].abs() <= 1.0,
            "aperture corner {corner:?} escaped NDC"
        );
    }
    assert_ne!(config.aperture_ndc, [[2.0; 2]; 4]);

    // `max_recursion = 0` clamps to zero — the staging setter drops
    // it, so the builder reports the honest depth.
    spec.max_recursion = 0;
    let zero = build_portal_camera_uniforms(&camera, &spec, aspect).unwrap();
    assert_eq!(zero.recursion_depth, 0);

    // Gate behind the eye (camera yawed 180°): the destination view
    // still builds, but the aperture collapses off-screen so the
    // stencil pass rasterizes nothing for it.
    let turned = Camera {
        yaw_deg: 180.0,
        ..camera
    };
    let behind = build_portal_camera_uniforms(&turned, &spec, aspect).unwrap();
    assert_eq!(behind.aperture_ndc, [[2.0; 2]; 4]);
    assert!(behind.view_proj.iter().flatten().all(|v| v.is_finite()));
}

// ------------------------------------------------------------------
// W8 live post chain: gating + spec pins (no GPU required)
// ------------------------------------------------------------------

use super::super::map::map_pose_matrix;
use super::super::{
    composite_atmo_lane, env_tone_wetness, first_person_map_quads, gameplay_overlay_for_style,
    item_frame_map_quads, post_frame_plan_for, rasterize_outline_triangle, request_gpu_device,
    skip_without_gpu, EntityOutlineTriangle, GameplayScreenOverlay, GpuRenderer, MapPoseOp, Mat4,
    PostFramePlan, MAP_SURFACE_VERTS, MAP_SURFACE_Z, OFFSCREEN_FORMAT,
};
use megu_client_mesh::RenderBackendPreference;
use megu_kernel::VanillaFogShape;
use crate::atmosphere::VolumetricLightConfig;
use crate::hdr_tonemap::HdrTonemapConfig;
use crate::mat4_mul_vec4;
use crate::post_chain::{PostChainSpec, VANILLA_ENTITY_OUTLINE_POST_JSON};
use megu_ui::state::VisualStylePreset;

#[test]
fn post_frame_plan_vanilla_stays_zero_cost() {
    // Vanilla + nothing live: direct-to-surface, no offscreen
    // round-trip, no post allocations.
    assert_eq!(
        post_frame_plan_for(VisualStylePreset::Vanilla, false, 0, 0),
        PostFramePlan::default()
    );
    // Menu blur is vanilla `GameRenderer.processBlurEffect` — it may
    // offscreen under Vanilla, but must never enable hdr/outline.
    let blur = post_frame_plan_for(VisualStylePreset::Vanilla, true, 8, 0);
    assert!(blur.offscreen && blur.blur);
    assert!(!blur.hdr && !blur.outline);
    // Radius 0 or an inactive screen is free even under Vanilla.
    assert_eq!(
        post_frame_plan_for(VisualStylePreset::Vanilla, true, 0, 0),
        PostFramePlan::default()
    );
    assert_eq!(
        post_frame_plan_for(VisualStylePreset::Vanilla, false, 8, 0),
        PostFramePlan::default()
    );
    // Glowing entities run only the vanilla entity_outline chain.
    let glow = post_frame_plan_for(VisualStylePreset::Vanilla, false, 0, 3);
    assert!(glow.offscreen && glow.outline);
    assert!(!glow.hdr && !glow.blur);
    // MeguNatural turns on the HDR/volumetric stage — and nothing else.
    let natural = post_frame_plan_for(VisualStylePreset::MeguNatural, false, 0, 0);
    assert!(natural.offscreen && natural.hdr);
    assert!(!natural.blur && !natural.outline);
}

#[test]
fn env_tone_wetness_reaches_y_only_under_megu_natural() {
    // Vanilla is pinned dry regardless of the live wetness feed.
    assert_eq!(env_tone_wetness(VisualStylePreset::Vanilla, 1.0), 0.0);
    assert_eq!(env_tone_wetness(VisualStylePreset::Vanilla, 0.0), 0.0);
    // MeguNatural passes the clamped live value through.
    assert_eq!(env_tone_wetness(VisualStylePreset::MeguNatural, 0.0), 0.0);
    assert_eq!(env_tone_wetness(VisualStylePreset::MeguNatural, 0.6), 0.6);
    assert_eq!(env_tone_wetness(VisualStylePreset::MeguNatural, 1.7), 1.0);
    assert_eq!(env_tone_wetness(VisualStylePreset::MeguNatural, -0.4), 0.0);
    assert_eq!(
        env_tone_wetness(VisualStylePreset::MeguNatural, f32::NAN),
        0.0
    );
}

/// The invented red damage border is the only non-vanilla channel of
/// [`GameplayScreenOverlay`]: `VisualStylePreset::Vanilla` must publish it
/// as `0.0` while every vanilla overlay keeps the session's value, so the
/// red edge flash can neither draw nor wake the overlay pass on its own.
#[test]
fn vanilla_preset_drops_only_the_invented_hurt_vignette() {
    let overlay = GameplayScreenOverlay {
        hurt_alpha: 0.9,
        fire_alpha: 0.8,
        underwater_alpha: 0.7,
        portal_alpha: 0.6,
        freezing_alpha: 0.5,
        pumpkin_alpha: 0.4,
        vignette_alpha: 0.3,
        confusion_alpha: 0.2,
        time_secs: 12.5,
    };
    let vanilla = gameplay_overlay_for_style(VisualStylePreset::Vanilla, overlay);
    assert_eq!(vanilla.hurt_alpha, 0.0, "vanilla has no damage tint");
    // Everything vanilla actually draws is untouched.
    assert_eq!(vanilla.fire_alpha, overlay.fire_alpha);
    assert_eq!(vanilla.underwater_alpha, overlay.underwater_alpha);
    assert_eq!(vanilla.portal_alpha, overlay.portal_alpha);
    assert_eq!(vanilla.freezing_alpha, overlay.freezing_alpha);
    assert_eq!(vanilla.pumpkin_alpha, overlay.pumpkin_alpha);
    assert_eq!(vanilla.vignette_alpha, overlay.vignette_alpha);
    assert_eq!(vanilla.confusion_alpha, overlay.confusion_alpha);
    assert_eq!(vanilla.time_secs, overlay.time_secs);

    // The opt-in preset keeps the invention, and the gate is the only
    // difference between the two.
    let natural = gameplay_overlay_for_style(VisualStylePreset::MeguNatural, overlay);
    assert_eq!(natural.hurt_alpha, 0.9);
    assert_eq!(natural.fire_alpha, overlay.fire_alpha);

    // A hurt-only frame must not reach the pass under Vanilla: the pass's
    // own activation predicate stays vanilla, so the gate has to bite
    // before it.
    let hurt_only = GameplayScreenOverlay {
        hurt_alpha: 1.0,
        ..GameplayScreenOverlay::default()
    };
    assert!(crate::world_env_pass::overlay_effects_active(
        &hurt_only, 0.0
    ));
    let gated = gameplay_overlay_for_style(VisualStylePreset::Vanilla, hurt_only);
    assert!(!crate::world_env_pass::overlay_effects_active(&gated, 0.0));
    // ...and still reaches it under MeguNatural.
    let gated_natural = gameplay_overlay_for_style(VisualStylePreset::MeguNatural, hurt_only);
    assert!(crate::world_env_pass::overlay_effects_active(
        &gated_natural,
        0.0
    ));
    // A Nether-portal frame (`portal_alpha > 0`) activates the overlay pass
    // under Vanilla as well, while an idle frame stays inactive.
    let portal_only = GameplayScreenOverlay {
        portal_alpha: 0.45,
        ..GameplayScreenOverlay::default()
    };
    assert!(crate::world_env_pass::overlay_effects_active(
        &gameplay_overlay_for_style(VisualStylePreset::Vanilla, portal_only),
        0.0
    ));
    assert!(!crate::world_env_pass::overlay_effects_active(
        &GameplayScreenOverlay::default(),
        0.0
    ));
}

/// The renderer's published overlay — the exact value
/// `encode_gameplay_screen_overlay` hands the pass — must carry the gate,
/// and it must follow a preset switch without a second session write.
#[test]
fn the_vanilla_renderer_publishes_no_hurt_vignette() {
    use super::super::{GpuRenderer, OFFSCREEN_FORMAT};
    use megu_client_mesh::RenderBackendPreference;
    let Ok(ctx) = request_gpu_device(RenderBackendPreference::Auto, None, None) else {
        crate::renderer::skip_without_gpu("hurt vignette isolation test: no wgpu adapter");
        return;
    };
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    // The renderer starts on the vanilla preset.
    assert_eq!(renderer.visual_style(), VisualStylePreset::Vanilla);
    renderer.set_gameplay_screen_overlay(GameplayScreenOverlay {
        hurt_alpha: 1.0,
        fire_alpha: 0.5,
        ..GameplayScreenOverlay::default()
    });
    let published = renderer.gameplay_screen_overlay();
    assert_eq!(published.hurt_alpha, 0.0);
    assert_eq!(published.fire_alpha, 0.5);
    renderer.set_visual_style(VisualStylePreset::MeguNatural);
    assert_eq!(renderer.gameplay_screen_overlay().hurt_alpha, 1.0);
    renderer.set_visual_style(VisualStylePreset::Vanilla);
    assert_eq!(renderer.gameplay_screen_overlay().hurt_alpha, 0.0);
}

/// `env.atmo.z` is the `FogShape` bit the terrain/cloud fog stages switch
/// their distance metric on, so it has to come out of the resolved
/// `setupFog` branch — the old literal `1.0` made every medium
/// cylindrical. This is a device-free negative control: a hard-wired
/// cylinder bit fails the lava/powder-snow/blindness/darkness rows.
#[test]
fn the_env_ubo_fog_shape_lane_is_derived_per_medium() {
    use crate::atmosphere::{resolve_vanilla_sky, VanillaAtmosphereInput, VanillaFogOverride};

    let air = resolve_vanilla_sky(VanillaAtmosphereInput::default());
    assert_eq!(air.fog_shape, VanillaFogShape::Cylindrical);
    assert_eq!(composite_atmo_lane(air.fog_shape, 0)[2], 1.0);
    assert_eq!(composite_atmo_lane(air.fog_shape, 0)[3], 0.0);

    for fog_override in [
        VanillaFogOverride::Lava,
        VanillaFogOverride::PowderSnow,
        VanillaFogOverride::Blindness {
            ticks_remaining: 200,
        },
        VanillaFogOverride::Darkness {
            ticks_remaining: 200,
        },
    ] {
        let state = resolve_vanilla_sky(VanillaAtmosphereInput {
            fog_override,
            ..VanillaAtmosphereInput::default()
        });
        assert_eq!(
            state.fog_shape,
            VanillaFogShape::Spherical,
            "{fog_override:?}"
        );
        assert_eq!(
            composite_atmo_lane(state.fog_shape, 0)[2],
            0.0,
            "{fog_override:?} must publish the spherical bit, not a literal 1.0"
        );
    }

    // The Nether's thick fog is spherical too, and the lane still carries
    // the independent `constantAmbientLight` bit beside it.
    let nether = resolve_vanilla_sky(VanillaAtmosphereInput {
        dimension: crate::atmosphere::VanillaDimension::Nether,
        ..VanillaAtmosphereInput::default()
    });
    assert_eq!(nether.fog_shape, VanillaFogShape::Spherical);
    let lane = composite_atmo_lane(nether.fog_shape, 1);
    assert_eq!(lane[2], 0.0);
    assert_eq!(lane[3], 1.0);
    // `x`/`y` are reserved zero: the vanilla metric has no density lane.
    assert_eq!(lane[0], 0.0);
    assert_eq!(lane[1], 0.0);
}

#[test]
fn volumetric_and_hdr_configs_keep_vanilla_inert() {
    // Vanilla contract: disabled + zero densities — even a forced
    // encode writes black and composites as a no-op.
    assert!(VolumetricLightConfig::vanilla().resolve().is_inert());
    assert!(
        VolumetricLightConfig::for_visual_style(VisualStylePreset::Vanilla)
            .resolve()
            .is_inert()
    );
    assert!(
        !VolumetricLightConfig::for_visual_style(VisualStylePreset::MeguNatural)
            .resolve()
            .is_inert()
    );
    // The HDR pipeline's default config keeps AgX + auto-exposure +
    // bloom active — it is only ever constructed under MeguNatural.
    assert!(HdrTonemapConfig::default().hdr_path_active());
}

#[test]
fn entity_outline_builtin_spec_parses_and_targets_final() {
    let spec = PostChainSpec::parse("entity_outline", VANILLA_ENTITY_OUTLINE_POST_JSON)
        .expect("builtin entity_outline JSON must parse");
    spec.validate().expect("builtin spec validates");
    assert!(spec.targets.iter().any(|t| t == "final"));
    // The chain consumes the uploaded silhouette mask as `final`...
    assert_eq!(spec.passes[0].intarget, "final");
    // ...and its last pass writes `final` — the texture the resident
    // overlay stage composites straight off the GPU.
    let last = spec.passes.last().expect("passes exist");
    assert_eq!(last.outtarget, "final");
}

#[test]
fn entity_outline_silhouette_rasterizes_coverage_and_colour() {
    // 8x8 frame, one right triangle covering the whole screen. The mask
    // starts empty because vanilla allocates no outline for a world with
    // no glowing entity, and the rasterizer is what fills it.
    let mut mask = vec![0u8; 8 * 8 * 4];
    let rgb = [255u8, 85, 85];
    rasterize_outline_triangle(
        &mut mask,
        8,
        8,
        &EntityOutlineTriangle {
            screen: [[0.0, 0.0], [8.0, 0.0], [0.0, 8.0]],
            rgb,
        },
    );
    let texel = |x: usize, y: usize| mask[(y * 8 + x) * 4..(y * 8 + x) * 4 + 4].to_vec();
    assert_eq!(texel(0, 0), vec![rgb[0], rgb[1], rgb[2], 255]);
    // Lower-right of the diagonal is outside the triangle.
    assert_eq!(texel(7, 7), vec![0, 0, 0, 0]);
    // Winding is irrelevant: the reversed triangle covers the same texels.
    let mut reversed = vec![0u8; 8 * 8 * 4];
    rasterize_outline_triangle(
        &mut reversed,
        8,
        8,
        &EntityOutlineTriangle {
            screen: [[0.0, 8.0], [8.0, 0.0], [0.0, 0.0]],
            rgb,
        },
    );
    assert_eq!(reversed[3], 255);
    assert_eq!(reversed[(7 * 8 + 7) * 4 + 3], 0);
    // Off-screen and degenerate triangles write nothing.
    let mut clipped = vec![0u8; 8 * 8 * 4];
    rasterize_outline_triangle(
        &mut clipped,
        8,
        8,
        &EntityOutlineTriangle {
            screen: [[-64.0, -64.0], [-8.0, -8.0], [-8.0, -64.0]],
            rgb,
        },
    );
    assert!(clipped.iter().all(|byte| *byte == 0));
    rasterize_outline_triangle(
        &mut clipped,
        8,
        8,
        &EntityOutlineTriangle {
            screen: [[1.0, 1.0], [2.0, 2.0], [3.0, 3.0]],
            rgb,
        },
    );
    assert!(clipped.iter().all(|byte| *byte == 0));
}

#[test]
fn staging_a_glowing_entity_arms_the_outline_chain() {
    // The production path used to define these setters with zero callers,
    // so vanilla glowing entities never produced an outline at all. This
    // pins the wired contract: count > 0 arms the chain, and the staged
    // silhouette is a sized, non-empty mask that the compose stage reads.
    let Ok(ctx) = request_gpu_device(RenderBackendPreference::Auto, None, None) else {
        skip_without_gpu("glowing outline staging: no wgpu adapter");
        return;
    };
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    // Vanilla default: nothing glowing, no outline stage, no mask.
    assert_eq!(renderer.glowing_entity_count(), 0);
    assert!(renderer.entity_outline_mask().is_none());
    assert!(!renderer.post_frame_plan().outline);
    renderer.stage_entity_outline_silhouette(4, 4, &[]);
    assert!(renderer.entity_outline_mask().is_none());

    renderer.set_glowing_entity_count(1);
    renderer.stage_entity_outline_silhouette(
        4,
        4,
        &[EntityOutlineTriangle {
            screen: [[0.0, 0.0], [4.0, 0.0], [0.0, 4.0]],
            rgb: [255, 255, 255],
        }],
    );
    assert_eq!(renderer.glowing_entity_count(), 1);
    assert!(renderer.post_frame_plan().outline);
    let (width, height, rgba) = renderer
        .entity_outline_mask()
        .expect("silhouette staged a mask");
    assert_eq!((width, height), (4, 4));
    assert_eq!(rgba.len(), 4 * 4 * 4);
    assert!(
        rgba.as_chunks::<4>().0.iter().any(|texel| texel[3] != 0),
        "staged silhouette covered no texel"
    );

    // Dropping back to "nothing glowing" clears the mask as well.
    renderer.set_glowing_entity_count(0);
    renderer.stage_entity_outline_silhouette(4, 4, &[]);
    assert!(renderer.entity_outline_mask().is_none());
    assert!(!renderer.post_frame_plan().outline);
}

#[test]
fn map_pose_matrix_composes_pose_stack_semantics() {
    const IDENTITY: Mat4 = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    // Ops post-multiply like `PoseStack.mulPose`: the LAST op is
    // applied to the vertex first, so [Translate, RotateY] rotates
    // the local point and then translates it.
    let translated = map_pose_matrix(&[MapPoseOp::Translate(10.0, 20.0, 30.0)]);
    let p = mat4_mul_vec4(&translated, [0.0, 0.0, 0.0, 1.0]);
    assert_eq!(p, [10.0, 20.0, 30.0, 1.0]);
    assert_eq!(map_pose_matrix(&[]), IDENTITY);

    // Push/Pop save and restore the accumulated pose: the inner
    // translate is discarded, the outer ones compose.
    let pushed = map_pose_matrix(&[
        MapPoseOp::Translate(5.0, 0.0, 0.0),
        MapPoseOp::PushPose,
        MapPoseOp::Translate(0.0, 1.0, 0.0),
        MapPoseOp::PopPose,
        MapPoseOp::Translate(0.0, 0.0, 7.0),
    ]);
    let p = mat4_mul_vec4(&pushed, [0.0, 0.0, 0.0, 1.0]);
    assert_eq!(p, [5.0, 0.0, 7.0, 1.0]);

    // RotateY(90°) maps +X onto -Z? — verify against the same
    // column-major convention `viewmodel_pass::HandTransform` uses:
    // m[col][row], so Ry(90) has m[0][2] = -sin? Pin the actual
    // emitted basis instead of guessing sign conventions.
    let ry = map_pose_matrix(&[MapPoseOp::RotateY(90.0)]);
    let px = mat4_mul_vec4(&ry, [1.0, 0.0, 0.0, 1.0]);
    let pz = mat4_mul_vec4(&ry, [0.0, 0.0, 1.0, 1.0]);
    assert!((px[0] - 0.0).abs() < 1e-6 && (px[2] - (-1.0)).abs() < 1e-6);
    assert!((pz[0] - 1.0).abs() < 1e-6 && (pz[2] - 0.0).abs() < 1e-6);
}

#[test]
fn map_surface_quads_emit_local_positions_and_compose_model() {
    const IDENTITY: Mat4 = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let parent = IDENTITY;
    let (vertices, model) = first_person_map_quads(&[], &parent, [1.0, 1.0, 1.0]);
    // Empty pose + identity parent => identity model; positions stay
    // in map-local space so the GPU MVP applies the transform once.
    assert_eq!(model, IDENTITY);
    assert_eq!(vertices.len(), 6);
    // Emission order [0,1,2,0,2,3] over MAP_SURFACE_VERTS.
    for (vertex, (x, y, u, v)) in vertices.iter().zip(
        [0usize, 1, 2, 0, 2, 3]
            .iter()
            .map(|&i| MAP_SURFACE_VERTS[i]),
    ) {
        assert_eq!(vertex.position, [x, y, MAP_SURFACE_Z]);
        assert_eq!(vertex.uv, [u, v]);
        assert_eq!(vertex.color, [1.0, 1.0, 1.0, 1.0]);
    }
    // Non-finite light channels fall back to 1.0, finite ones clamp.
    let (clamped, _) = first_person_map_quads(&[], &parent, [f32::NAN, 8.0, -1.0]);
    assert_eq!(clamped[0].color, [1.0, 4.0, 0.0, 1.0]);
    // The item-frame composer shares the same emitter — smoke it so
    // a pose regression can't hide behind the held-map path.
    let (framed, _) = item_frame_map_quads(&[], &parent, [1.0, 1.0, 1.0]);
    assert_eq!(framed.len(), 6);
}

#[test]
fn block_atlas_sampler_respects_mipmap_levels_option() {
    use crate::renderer::block_atlas_sampler_for_mipmap_levels;
    let off = block_atlas_sampler_for_mipmap_levels(0);
    assert_eq!(off.lod_max_clamp, 0.0);
    assert_eq!(off.mipmap_filter, wgpu::MipmapFilterMode::Nearest);

    let mid = block_atlas_sampler_for_mipmap_levels(2);
    assert_eq!(mid.lod_max_clamp, 2.0);
    assert_eq!(mid.mipmap_filter, wgpu::MipmapFilterMode::Linear);

    let clamped = block_atlas_sampler_for_mipmap_levels(9);
    assert_eq!(clamped.lod_max_clamp, 4.0);
    assert_eq!(clamped.mipmap_filter, wgpu::MipmapFilterMode::Linear);
}

#[test]
fn frame_sky_output_falls_back_to_kernel_on_non_finite_state() {
    use crate::atmosphere::{resolve_vanilla_sky, VanillaAtmosphereInput};
    let valid = resolve_vanilla_sky(VanillaAtmosphereInput::default());
    let out = super::super::frame_sky_output(&valid, 6_000);
    assert_eq!(out.sky_rgb, valid.sky_rgb);
    assert_eq!(out.fog_rgb, valid.fog_rgb);
    assert_eq!(out.fog_start, valid.fog_range.0);
    assert_eq!(out.fog_end, valid.fog_range.1);

    let mut poisoned = valid;
    poisoned.fog_rgb = [f32::NAN, 0.5, 0.5];
    let recovered = super::super::frame_sky_output(&poisoned, 6_000);
    assert!(recovered.sky_rgb.iter().all(|c| c.is_finite()));
    assert!(recovered.fog_rgb.iter().all(|c| c.is_finite()));
    assert!(recovered.fog_start.is_finite() && recovered.fog_end.is_finite());
}
