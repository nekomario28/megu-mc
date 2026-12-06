// SPDX-License-Identifier: LGPL-3.0-or-later
//! W10 hybrid cubic clouds + Stellar View-inspired procedural night sky.
//!
//! Coverage:
//! - `STELLAR_SKY_WGSL` parses and validates under the real `wgpu::naga`
//!   frontend/validator and builds a real render pipeline on a GPU device
//!   (skipped through `gpu_device_for_test`, the single skip owner).
//! - The CPU mirror [`evaluate_stellar_sky`] proves the exposure contract:
//!   dark adaptation (`ev < 0`) reveals a significantly brighter Milky Way
//!   and faint-star field than a bright-torch exposure (`ev > +2`), while
//!   daytime and rain overcast suppress every night-side emitter to zero.
//! - [`evaluate_hybrid_cubic_cloud_face`] peaks toward the sun (Henyey-
//!   Greenstein silver lining), darkens undersides, stays bounded and
//!   finite, and [`sample_cloud_shadow_attenuation`] stays inside
//!   `0.65..=1.0`, deterministic and coverage-scaled.
//! - W11 live wiring: `GpuRenderer::set_stellar_night_sky` /
//!   `set_hybrid_cubic_clouds` drive the real composed-frame path —
//!   the opt-in pass stays unallocated in `Vanilla`, lazily allocates on
//!   an enabled night frame, respects the exposure override, and adds
//!   light to real readback pixels.

use megu_client_gpu::atmosphere::{AtmosphereParams, BiomeAtmosphereBlender, ChunkFadeTracker};
use megu_client_gpu::live_session::LiveSession;
use megu_client_gpu::mat4_mul_vec4;
use megu_client_gpu::renderer::{gpu_device_for_test, ComposedFrame, GpuRenderer, OFFSCREEN_FORMAT};
use megu_client_gpu::world_env_pass::{
    evaluate_stellar_sky, star_blackbody_rgb, stellar_exposure_gain,
    stellar_sky_gpu_uniform, vanilla_cloud_deck_plane, StellarDimensionKind, StellarSkyFrame,
    StellarSkyGpuUniform, StellarSkyProfile, STELLAR_SKY_WGSL,
};
use megu_client_gpu::Camera;
use megu_client_mesh::vanilla_plus_nature::{
    evaluate_hybrid_cubic_cloud_face, sample_cloud_shadow_attenuation,
    sample_cloud_shadow_attenuation_with, HybridCloudShadingParams,
    CLOUD_SHADOW_ATTENUATION_FLOOR,
};
use megu_client_mesh::vfx_engine::DynamicColoredLight;
use megu_client_mesh::RenderBackendPreference;
use wgpu::naga::front::wgsl;
use wgpu::naga::valid::{Capabilities, ValidationFlags, Validator};
use wgpu::naga::ShaderStage;

fn compile_and_validate(name: &str, source: &str) -> wgpu::naga::Module {
    let module = wgsl::parse_str(source)
        .unwrap_or_else(|err| panic!("{name}: naga parse failed:\n{}", err.emit_to_string(source)));
    Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .unwrap_or_else(|err| {
            panic!(
                "{name}: naga validation failed:\n{}",
                err.emit_to_string(source)
            )
        });
    module
}

fn has_entry_point(module: &wgpu::naga::Module, stage: ShaderStage, name: &str) -> bool {
    module
        .entry_points
        .iter()
        .any(|ep| ep.stage == stage && ep.name == name)
}

fn luminance(rgb: [f32; 3]) -> f32 {
    0.3 * rgb[0] + 0.6 * rgb[1] + 0.1 * rgb[2]
}

/// A view direction inside the tilted galactic plane (perpendicular to the
/// shader's band normal `[0.35, 0.80, 0.49]`).
fn milky_way_dir() -> [f32; 3] {
    // dot with the band normal is ~0.13 -> deep inside the band.
    [0.8, 0.15, -0.55]
}

/// A view direction far off the band — along the band normal itself —
/// dominated by the point-star field (`band ~ exp(-10) ~ 0`).
fn off_band_dir() -> [f32; 3] {
    [0.35, 0.80, 0.49]
}

// ---------------------------------------------------------------------------
// WGSL / real-GPU
// ---------------------------------------------------------------------------

#[test]
fn stellar_sky_wgsl_validates_with_real_naga() {
    let module = compile_and_validate("STELLAR_SKY_WGSL", STELLAR_SKY_WGSL);
    assert!(
        has_entry_point(&module, ShaderStage::Vertex, "vs_main"),
        "STELLAR_SKY_WGSL lost its vertex entry point"
    );
    assert!(
        has_entry_point(&module, ShaderStage::Fragment, "fs_main"),
        "STELLAR_SKY_WGSL lost its fragment entry point"
    );
    // Contract pins: every named term of the feature must be present, and
    // the night-side emitters must ride the shared darkness gate so they
    // can never shine through day or overcast.
    for term in [
        "fn star_blackbody_rgb",
        "fn star_field",
        "fn milky_way",
        "fn aurora",
        "fn meteor",
        "fn sun_corona",
        "fn moon_earthshine",
        "let darkness = night * (1.0 - cloud);",
        "pow(2.0, -clamp(sky.exposure.x",
    ] {
        assert!(
            STELLAR_SKY_WGSL.contains(term),
            "STELLAR_SKY_WGSL is missing term {term}"
        );
    }
}

#[test]
fn stellar_sky_wgsl_builds_a_real_pipeline_on_gpu() {
    let Some(ctx) = gpu_device_for_test(RenderBackendPreference::Auto) else {
        return;
    };
    let error_scope = ctx.device.push_error_scope(wgpu::ErrorFilter::Validation);
    let module = ctx.device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("stellar-sky-test"),
        source: wgpu::ShaderSource::Wgsl(STELLAR_SKY_WGSL.into()),
    });
    let _pipeline = ctx.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("stellar-sky-test-pipeline"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba16Float,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });
    if let Some(error) = pollster::block_on(error_scope.pop()) {
        panic!("STELLAR_SKY_WGSL produced a wgpu validation error: {error}");
    }
}

// ---------------------------------------------------------------------------
// CPU mirror: exposure / gating contract
// ---------------------------------------------------------------------------

#[test]
fn dark_adaptation_reveals_milky_way_and_faint_stars() {
    let frame = StellarSkyFrame::night();
    // Isolate the night-side emitters: corona and earthshine are day/night
    // terms that legitimately survive a bright exposure.
    let mut dark = StellarSkyProfile::overworld();
    dark.exposure_ev = -2.0;
    dark.solar_corona_strength = 0.0;
    dark.moon_earthshine_strength = 0.0;
    let mut bright = StellarSkyProfile::overworld();
    bright.exposure_ev = 2.5;
    bright.solar_corona_strength = 0.0;
    bright.moon_earthshine_strength = 0.0;

    for dir in [milky_way_dir(), off_band_dir()] {
        let dark_rgb = evaluate_stellar_sky(&dark, &frame, dir);
        let bright_rgb = evaluate_stellar_sky(&bright, &frame, dir);
        assert!(
            luminance(dark_rgb) > luminance(bright_rgb) * 3.0,
            "dir {dir:?}: dark-adapted sky {} should dwarf torch-lit {}",
            luminance(dark_rgb),
            luminance(bright_rgb)
        );
        assert!(
            dark_rgb.iter().all(|v| v.is_finite() && *v >= 0.0),
            "dark-adapted radiance must be finite and non-negative: {dark_rgb:?}"
        );
    }
    // The Milky Way direction specifically: the band must be meaningfully
    // present under dark adaptation, not just statistically brighter.
    let band = evaluate_stellar_sky(&dark, &frame, milky_way_dir());
    assert!(
        luminance(band) > 0.05,
        "dark-adapted Milky Way band should be clearly visible: {band:?}"
    );
}

#[test]
fn daytime_and_rain_overcast_suppress_night_emitters_to_zero() {
    // Corona and earthshine are day/night-side terms unrelated to the star
    // field; zero them so the assertion isolates the night emitters.
    let mut profile = StellarSkyProfile::overworld();
    profile.solar_corona_strength = 0.0;
    profile.moon_earthshine_strength = 0.0;

    for dir in [milky_way_dir(), off_band_dir(), [0.0, 1.0, 0.0]] {
        let day = evaluate_stellar_sky(&profile, &StellarSkyFrame::day(), dir);
        assert_eq!(
            day,
            [0.0; 3],
            "daytime must suppress every night-side emitter at {dir:?}: {day:?}"
        );
        let mut storm = StellarSkyFrame::night();
        storm.cloud_occlusion = 1.0;
        let rain = evaluate_stellar_sky(&profile, &storm, dir);
        assert_eq!(
            rain,
            [0.0; 3],
            "full overcast must suppress every night-side emitter at {dir:?}: {rain:?}"
        );
        // Partial overcast dims but never fully hides a clear night.
        let mut half = StellarSkyFrame::night();
        half.cloud_occlusion = 0.5;
        let half_rain = evaluate_stellar_sky(&profile, &half, dir);
        assert!(
            half_rain.iter().all(|v| *v >= 0.0 && *v <= 50.0),
            "half-overcast radiance must stay bounded: {half_rain:?}"
        );
    }
}

#[test]
fn disabled_profile_and_vanilla_default_are_exactly_black() {
    assert!(!StellarSkyProfile::default().enabled);
    for dir in [milky_way_dir(), off_band_dir(), [0.0, 1.0, 0.0]] {
        let rgb = evaluate_stellar_sky(
            &StellarSkyProfile::default(),
            &StellarSkyFrame::night(),
            dir,
        );
        assert_eq!(rgb, [0.0; 3], "disabled profile must be pure black");
    }
}

#[test]
fn blackbody_colors_track_temperature_and_exposure_gain_tracks_ev() {
    let o_star = star_blackbody_rgb(30000.0);
    let a_star = star_blackbody_rgb(9500.0);
    let g_star = star_blackbody_rgb(5800.0);
    let m_star = star_blackbody_rgb(3200.0);
    // O/B stars are blue-dominant, K/M stars red-dominant.
    assert!(o_star[2] > o_star[0], "O star should be blue: {o_star:?}");
    assert!(m_star[0] > m_star[2], "M star should be red: {m_star:?}");
    assert!(g_star[1] >= g_star[0].min(g_star[2]), "G star near-white/gold");
    assert!(a_star[2] > m_star[2], "A star bluer than M star");

    assert!(stellar_exposure_gain(-2.0) > stellar_exposure_gain(0.0));
    assert!(stellar_exposure_gain(0.0) > stellar_exposure_gain(2.5));
    assert!((stellar_exposure_gain(0.0) - 1.0).abs() < 1.0e-6);
    // Extreme EVs stay clamped, never infinite.
    assert!(stellar_exposure_gain(-99.0).is_finite());
    assert!(stellar_exposure_gain(99.0).is_finite());
}

#[test]
fn gpu_uniform_carries_the_enabled_gate_and_sanitized_fields() {
    let frame = StellarSkyFrame::night();
    let disabled = stellar_sky_gpu_uniform(
        &StellarSkyProfile::default(),
        &frame,
        [0.0, 0.0, -1.0],
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        0.7,
        1.77,
    );
    assert_eq!(disabled.gates[0], 0.0, "vanilla-style profile writes enabled=0");

    let enabled = stellar_sky_gpu_uniform(
        &StellarSkyProfile::overworld(),
        &frame,
        [0.0, 0.0, -1.0],
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        0.7,
        1.77,
    );
    assert_eq!(enabled.gates[0], 1.0);
    assert_eq!(enabled.gates[1], 1.0, "night factor reaches the gates");
    assert!(enabled.style[0] > 0.0 && enabled.style[1] > 0.0);
    // 9 vec4 lanes = 144 bytes, matching the WGSL struct.
    assert_eq!(
        std::mem::size_of::<StellarSkyGpuUniform>(),
        9 * std::mem::size_of::<[f32; 4]>()
    );

    // Dimension mapping: The End gets its own kind, Nether collapses to a
    // disabled Custom profile.
    assert_eq!(
        StellarSkyProfile::for_dimension_kind(2).dimension_kind,
        StellarDimensionKind::TheEnd
    );
    assert_eq!(
        StellarSkyProfile::for_dimension_kind(0).dimension_kind,
        StellarDimensionKind::Overworld
    );
    let nether = StellarSkyProfile::for_dimension_kind(1);
    assert_eq!(nether.dimension_kind, StellarDimensionKind::Custom);
    assert!(!nether.enabled);
}

// ---------------------------------------------------------------------------
// Hybrid cubic cloud shading
// ---------------------------------------------------------------------------

fn luma(rgb: [f32; 3]) -> f32 {
    luminance(rgb)
}

#[test]
fn hybrid_cloud_face_peaks_toward_the_sun_and_stays_bounded() {
    let params = HybridCloudShadingParams::default();
    let sun_dir = [0.75, 0.35, 0.2];
    let moon_dir = [-0.6, 0.5, -0.4];

    // Top face seen edge-on (silhouette ~= 1): view into the sun vs away.
    let toward = evaluate_hybrid_cubic_cloud_face(
        params,
        [0.0, 1.0, 0.0],
        sun_dir,
        sun_dir,
        0.55,
        moon_dir,
        0.0,
        1.0,
    );
    let away = evaluate_hybrid_cubic_cloud_face(
        params,
        [0.0, 1.0, 0.0],
        [-sun_dir[0], sun_dir[1], -sun_dir[2]],
        sun_dir,
        0.55,
        moon_dir,
        0.0,
        1.0,
    );
    assert!(
        luma(toward) > luma(away) * 1.4,
        "silver lining must peak toward the sun: toward={} away={}",
        luma(toward),
        luma(away)
    );

    // Undersides self-shadow: same sun, top vs bottom face.
    let top = evaluate_hybrid_cubic_cloud_face(
        params,
        [0.0, 1.0, 0.0],
        [0.4, 0.8, 0.3],
        sun_dir,
        0.55,
        moon_dir,
        0.0,
        0.5,
    );
    let bottom = evaluate_hybrid_cubic_cloud_face(
        params,
        [0.0, -1.0, 0.0],
        [0.4, -0.8, 0.3],
        sun_dir,
        0.55,
        moon_dir,
        0.0,
        0.5,
    );
    assert!(
        luma(bottom) < luma(top),
        "cloud underside must be darker than the lit top: bottom={} top={}",
        luma(bottom),
        luma(top)
    );

    // Bounded and finite even for degenerate input.
    let degenerate = evaluate_hybrid_cubic_cloud_face(
        params,
        [f32::NAN, f32::INFINITY, 0.0],
        [0.0, 0.0, 0.0],
        [f32::NAN, 0.0, 1.0],
        f32::NAN,
        [0.0, 1.0, 0.0],
        f32::INFINITY,
        -3.0,
    );
    for c in degenerate {
        assert!(c.is_finite() && (0.0..=6.0).contains(&c), "unbounded: {degenerate:?}");
    }
}

#[test]
fn hybrid_cloud_shadow_attenuation_is_soft_bounded_and_deterministic() {
    // Range sweep: never below the floor, never above full light.
    for x in [-64.0, -17.5, 0.0, 33.25, 128.0] {
        for z in [-96.0, -3.0, 42.5, 200.0] {
            for t in [0.0, 1.7, 12.3, 60.0] {
                for cov in [0.0, 0.4, 1.0] {
                    let a = sample_cloud_shadow_attenuation([x, z], t, cov);
                    assert!(
                        (CLOUD_SHADOW_ATTENUATION_FLOOR - 1.0e-6..=1.0 + 1.0e-6).contains(&a),
                        "attenuation {a} out of range at ({x},{z}) t={t} cov={cov}"
                    );
                }
            }
        }
    }
    // Deterministic.
    let a = sample_cloud_shadow_attenuation([12.0, -8.0], 4.2, 1.0);
    let b = sample_cloud_shadow_attenuation([12.0, -8.0], 4.2, 1.0);
    assert_eq!(a, b);
    // Coverage scales the depth monotonically at a fixed site.
    let clear = sample_cloud_shadow_attenuation([12.0, -8.0], 4.2, 0.0);
    let half = sample_cloud_shadow_attenuation_with(
        HybridCloudShadingParams::default(),
        [12.0, -8.0],
        4.2,
        0.5,
    );
    let full = sample_cloud_shadow_attenuation([12.0, -8.0], 4.2, 1.0);
    assert_eq!(clear, 1.0);
    assert!(full <= half && half <= clear, "coverage must deepen shade");
    // The field drifts with time (cloud-wind advection).
    let early = sample_cloud_shadow_attenuation([40.0, 40.0], 0.0, 1.0);
    let late = sample_cloud_shadow_attenuation([40.0, 40.0], 30.0, 1.0);
    assert_ne!(early, late, "shadow field must advect with time");
}

// ---------------------------------------------------------------------------
// W11 live wiring: the opt-in passes inside `GpuRenderer`
// ---------------------------------------------------------------------------

/// One composed offscreen frame at `world_time_ticks` (20 ticks/sec day
/// cycle: 6000 = noon, 18000 = midnight) over an empty live session.
fn render_live_frame(renderer: &mut GpuRenderer, world_time_ticks: u64) -> Vec<u8> {
    let mut live = LiveSession::offline_with_null_audio();
    renderer.update_live_terrain(&live.world);
    let blender = BiomeAtmosphereBlender::new(AtmosphereParams::default());
    let tracker = ChunkFadeTracker::new();
    let lights: [DynamicColoredLight; 0] = [];
    let camera = Camera {
        position: [8.0, 64.0, 32.0],
        yaw_deg: 0.0,
        pitch_deg: -10.0,
        ..Camera::default()
    };
    let mut frame = ComposedFrame {
        subworlds: &mut live.subworlds,
        lights: &lights,
        atmosphere: &blender,
        chunk_fades: &tracker,
        ui_rgba: None,
        world_revision: 1,
        world_time_ticks,
    };
    renderer
        .render_offscreen_composed_frame(160, 120, &camera, &mut frame)
        .expect("composed frame")
}

fn try_gpu_renderer() -> Option<GpuRenderer> {
    let ctx = gpu_device_for_test(RenderBackendPreference::Auto)?;
    Some(GpuRenderer::new(ctx, OFFSCREEN_FORMAT))
}

/// (a) `set_stellar_night_sky(false)` — the `Vanilla` default — keeps the
/// pass unallocated through real composed frames; enabling it lazily
/// allocates on the next encoded frame and disabling drops it again.
#[test]
fn stellar_night_sky_toggle_is_zero_cost_until_enabled() {
    let Some(mut renderer) = try_gpu_renderer() else {
        return;
    };
    assert!(!renderer.stellar_sky_gpu_allocated());
    // A composed midnight frame with the toggle off must not allocate.
    let _ = render_live_frame(&mut renderer, 18_000);
    assert!(!renderer.stellar_sky_gpu_allocated());
    assert!(renderer.last_stellar_sky_uniform().is_none());

    renderer.set_stellar_night_sky(true);
    // The toggle alone allocates nothing — the pass is lazy.
    assert!(!renderer.stellar_sky_gpu_allocated());
    let _ = render_live_frame(&mut renderer, 18_000);
    assert!(
        renderer.stellar_sky_gpu_allocated(),
        "an enabled night frame must allocate the stellar pass"
    );
    let uniform = renderer
        .last_stellar_sky_uniform()
        .expect("enabled frame staged the uniform");
    assert_eq!(uniform.gates[0], 1.0, "enabled gate must reach the shader");
    assert!(
        uniform.gates[1] > 0.9,
        "midnight must resolve full night: gates={:?}",
        uniform.gates
    );

    renderer.set_stellar_night_sky(false);
    assert!(!renderer.stellar_sky_gpu_allocated());
    assert!(renderer.last_stellar_sky_uniform().is_none());
}

/// (b) An enabled pass adds real light to night-sky readback pixels, and
/// the exposure override reaches the uploaded uniform (`adapted_ev`'s
/// stand-in until the HDR chain drives it live).
#[test]
fn stellar_night_sky_adds_light_and_respects_exposure() {
    let Some(mut renderer) = try_gpu_renderer() else {
        return;
    };
    // Dark-adapted exposure resolves the faint emitters an LDR 8-bit
    // target would otherwise quantize away.
    renderer.set_stellar_sky_exposure_override(Some(-2.0));
    let vanilla = render_live_frame(&mut renderer, 18_000);
    renderer.set_stellar_night_sky(true);
    let stellar = render_live_frame(&mut renderer, 18_000);

    let brighter = vanilla
        .as_chunks::<4>()
        .0
        .iter()
        .zip(stellar.as_chunks::<4>().0.iter())
        .filter(|(a, b)| (0..3).any(|c| b[c] as i32 > a[c] as i32))
        .count();
    assert!(
        brighter > 0,
        "the stellar pass must brighten real sky pixels"
    );
    let uniform = renderer
        .last_stellar_sky_uniform()
        .expect("enabled frame staged the uniform");
    assert!(
        (uniform.exposure[0] + 2.0).abs() < 1.0e-6,
        "exposure override must reach the uniform: {:?}",
        uniform.exposure
    );

    // A torch-lit exposure (`ev > +2`) suppresses the faint field — the
    // uniform lane tracks it exactly.
    renderer.set_stellar_sky_exposure_override(Some(2.5));
    let _ = render_live_frame(&mut renderer, 18_000);
    let bright = renderer
        .last_stellar_sky_uniform()
        .expect("second enabled frame staged the uniform");
    assert!(
        (bright.exposure[0] - 2.5).abs() < 1.0e-6,
        "bright exposure must reach the uniform: {:?}",
        bright.exposure
    );
}

// ---------------------------------------------------------------------------
// Overworld cloud deck altitude (CF-5 `05_vanilla_jar_sun`)
// ---------------------------------------------------------------------------

/// `05_vanilla_jar_sun.png`'s pose: an eye above the deck, looking up at the
/// noon sun.
const ABOVE_DECK_EYE: [f32; 3] = [8.0, 200.0, 26.0];
/// The same column below the deck: the sheet is a cloud floor over the sky.
const BELOW_DECK_EYE: [f32; 3] = [8.0, 64.0, 26.0];
/// Vanilla `DimensionSpecialEffects$OverworldEffects.getCloudHeight()`: the
/// deck slab is `192.0 .. 196.0`.
const OVERWORLD_CLOUD_HEIGHT: f32 = 192.0;
/// The gallery frames' aspect (`160 x 90`).
const GALLERY_ASPECT: f32 = 160.0 / 90.0;

/// `point` in the same clip space the environment pass writes through
/// `Camera::view_projection`, so the check below is the rasterizer's own test.
fn clip_space(camera: &Camera, point: [f32; 3]) -> [f32; 4] {
    mat4_mul_vec4(
        &camera.view_projection(GALLERY_ASPECT),
        [point[0], point[1], point[2], 1.0],
    )
}

fn inside_clip_volume(clip: [f32; 4]) -> bool {
    // A non-finite `w` is never a rasterized vertex, so it is outside.
    if !clip[3].is_finite() || clip[3] <= 0.0 {
        return false;
    }
    let ndc = [clip[0] / clip[3], clip[1] / clip[3], clip[2] / clip[3]];
    ndc[0].abs() <= 1.0 && ndc[1].abs() <= 1.0 && (0.0..=1.0).contains(&ndc[2])
}

/// Vanilla `LevelRenderer.renderClouds` translates the cloud mesh by
/// `getCloudHeight() - camY`, so the deck sits on the *dimension's* altitude
/// whatever the camera does. `05_vanilla_jar_sun.png`'s eye (`y = 200`) is
/// therefore above the `192..196` slab and an upward ray can never meet it:
/// the frame is pure sky plus the sun billboard.
///
/// Megu owner: `world_env_pass::vanilla_cloud_deck_plane`. A deck placed
/// camera-relative (`camY + something`) passes every "clouds are visible from
/// the ground" check and still paints cloud texels in front of the noon sun —
/// the CF-5 defect this pins.
#[test]
fn cloud_deck_altitude_is_the_dimension_height_not_the_camera() {
    let above = vanilla_cloud_deck_plane(ABOVE_DECK_EYE, OVERWORLD_CLOUD_HEIGHT)
        .expect("the Overworld has a cloud height");
    let below = vanilla_cloud_deck_plane(BELOW_DECK_EYE, OVERWORLD_CLOUD_HEIGHT)
        .expect("the Overworld has a cloud height");

    // The altitude is the dimension fact for both eyes, and it is the only
    // Y the quad carries: nothing here tracks `camY`.
    for (high, low) in above.iter().zip(below.iter()) {
        assert_eq!(
            high[1], OVERWORLD_CLOUD_HEIGHT,
            "the deck's bottom face is `getCloudHeight()`, not a camera offset"
        );
        assert_eq!(
            low[1], high[1],
            "the deck altitude must not move with the camera"
        );
        assert!(
            high[1] < ABOVE_DECK_EYE[1],
            "an eye above the deck cannot sit under its bottom face"
        );
    }
    // Only the column follows the camera: vanilla's `±512` block window.
    assert_eq!(above[0][0], ABOVE_DECK_EYE[0] - 512.0);
    assert_eq!(above[1][0], ABOVE_DECK_EYE[0] + 512.0);
    assert_eq!(above[0][2], ABOVE_DECK_EYE[2] - 512.0);
    assert_eq!(above[3][2], ABOVE_DECK_EYE[2] + 512.0);
    let shifted = vanilla_cloud_deck_plane([-40.0, BELOW_DECK_EYE[1], 71.0], OVERWORLD_CLOUD_HEIGHT)
        .expect("the Overworld has a cloud height");
    assert_eq!(shifted[0][0], -40.0 - 512.0);
    assert_eq!(shifted[0][2], 71.0 - 512.0);
    assert_eq!(
        shifted[0][1], OVERWORLD_CLOUD_HEIGHT,
        "the deck window slides with the camera column without changing altitude"
    );

    // Looking up from above the deck. The deck's own column is behind the
    // camera, and every corner of the sheet is either behind it or entirely
    // below the bottom clip edge — the sheet is convex, so no point of it can
    // reach the upward frustum.
    let above_camera = Camera {
        position: ABOVE_DECK_EYE,
        pitch_deg: 75.0,
        ..Camera::default()
    };
    let zenith_column = [ABOVE_DECK_EYE[0], OVERWORLD_CLOUD_HEIGHT, ABOVE_DECK_EYE[2]];
    let column_clip = clip_space(&above_camera, zenith_column);
    assert!(
        column_clip[3] <= 0.0,
        "the deck column must be behind an upward eye above it: clip={column_clip:?}"
    );
    for corner in above {
        let clip = clip_space(&above_camera, corner);
        assert!(
            clip[3] <= 0.0 || clip[1] / clip[3] < -1.0,
            "cloud corner {corner:?} is inside the upward view: clip={clip:?}"
        );
    }

    // The same upward gaze from below the deck still sees it: the zenith
    // column is inside the clip volume, so a ground-level eye keeps its clouds.
    let below_camera = Camera {
        position: BELOW_DECK_EYE,
        pitch_deg: 75.0,
        ..Camera::default()
    };
    assert!(
        inside_clip_volume(clip_space(&below_camera, zenith_column)),
        "an eye below the deck must still see the cloud sheet overhead"
    );
    assert!(
        !inside_clip_volume(clip_space(&above_camera, zenith_column)),
        "an eye above the deck must not see the sheet overhead"
    );
}

/// Vanilla `renderClouds` is gated by `if (!Float.isNaN(getCloudHeight()))`:
/// a dimension without a cloud height draws no deck. The seam must not answer
/// with the Overworld's altitude for a sky vanilla leaves empty.
#[test]
fn cloud_deck_plane_refuses_a_dimension_without_a_height() {
    assert!(vanilla_cloud_deck_plane(BELOW_DECK_EYE, f32::NAN).is_none());
    assert!(vanilla_cloud_deck_plane(BELOW_DECK_EYE, f32::INFINITY).is_none());
    assert!(vanilla_cloud_deck_plane(BELOW_DECK_EYE, OVERWORLD_CLOUD_HEIGHT).is_some());
}
