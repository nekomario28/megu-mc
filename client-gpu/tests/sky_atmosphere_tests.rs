// SPDX-License-Identifier: LGPL-3.0-or-later

use megu_client_gpu::renderer::sky_wgsl_f16;
use megu_client_mesh::builtin_shadow_wgsl::MEGU_SKY_ATMOSPHERE_WGSL;
use wgpu::naga::{
    front::wgsl,
    valid::{Capabilities, ValidationFlags, Validator},
};

#[test]
fn shared_sky_validates_with_a_vanilla_base_colour_and_only_star_hashing() {
    let sky = MEGU_SKY_ATMOSPHERE_WGSL;
    let module = wgsl::parse_str(sky).unwrap_or_else(|err| panic!("{}", err.emit_to_string(sky)));
    Validator::new(ValidationFlags::all(), Capabilities::empty())
        .validate(&module)
        .unwrap_or_else(|err| panic!("{}", err.emit_to_string(sky)));
    // SKY-1: the base is `ClientLevel.getSkyColor` through the uniform, not a
    // palette baked into the shader. SKY-2: the dimension branch short-circuits
    // before the dome shades anything.
    for term in [
        "@group(0) @binding(1) var<uniform> sky_frame: SkyFrame;",
        "var color = SkyColor(srgb_to_linear_rgb(sky_frame.color.rgb));",
        "if (sky_frame.color.a >= 0.5) {",
        "twilight = 1.0 - smoothstep",
        "mix(dusk_glow, dawn_glow, dawn_factor)",
        "shadow.celestial_params.x > 0.001 && view.y > 0.02",
        "floor(view * 42.0)",
        "return vec4<f32>(max(vec3<f32>(color), vec3<f32>(0.0)), 1.0);",
    ] {
        assert!(sky.contains(term), "missing sky term {term}");
    }
    // The frozen plains palette is gone: the dome can no longer ignore the
    // biome, the clock and the weather.
    assert!(!sky.contains("day_zenith"));
    assert!(!sky.contains("day_horizon"));
    assert!(!sky.contains("let night = vec3<f32>(0.006, 0.014, 0.034)"));
    assert_eq!(sky.matches("fract(sin(dot(cell,").count(), 1);
    assert!(!sky.contains("cloud_presence"));
    assert!(!sky.contains("31313.7"));
}

#[test]
fn sky_variants_share_all_shading_and_differ_only_in_accumulator_types() {
    let half = sky_wgsl_f16();
    assert_eq!(
        half.strip_prefix("enable f16;\n")
            .expect("half capability")
            .replace("alias SkyColor = vec3<f16>;", "alias SkyColor = vec3<f32>;")
            .replace("alias SkyWeight = f16;", "alias SkyWeight = f32;"),
        MEGU_SKY_ATMOSPHERE_WGSL,
    );
}

// ---------------------------------------------------------------------------
// JAR-PARITY-15 renderer math: lightmap ramp, vanilla fog, clip planes,
// deterministic star field, sunrise fan and the End sky tiling.
// ---------------------------------------------------------------------------

use megu_client_gpu::lightmap::{
    dimension_ambient_light, dimension_constant_ambient_light, dimension_force_bright_lightmap,
    gamma_curve, get_brightness, light_curve, vanilla_sky_darken, LightTexture, LightTextureParams,
    END_AMBIENT_LIGHT, END_CONSTANT_AMBIENT_BLEND, END_CONSTANT_AMBIENT_TINT, NETHER_AMBIENT_LIGHT,
    OVERWORLD_AMBIENT_LIGHT,
};
use megu_client_gpu::world_env_pass::{
    sunrise_sunset_alpha, vanilla_star_brightness, vanilla_star_field, CELESTIAL_WEATHER_WGSL,
    END_SKY_TILES, END_SKY_TINT, SUNRISE_FAN_DEPTH, SUNRISE_FAN_RADIUS, SUNRISE_FAN_SEGMENTS,
    VANILLA_END_SKY_EXTENT, VANILLA_STAR_COUNT, VANILLA_STAR_RADIUS, VANILLA_STAR_SEED,
    VANILLA_STAR_SIZE_BASE, VANILLA_STAR_SIZE_JITTER,
};
use megu_client_gpu::{
    vanilla_far_plane, vanilla_render_distance_blocks, Camera, VANILLA_DEPTH_FAR_SCALE,
    VANILLA_NEAR_PLANE,
};

#[test]
fn lightmap_ramp_is_the_vanilla_four_minus_three_curve() {
    // `l=0.5` maps to `0.2` — the retired `l / (3 - 2l)` gave `0.25`.
    assert!((light_curve(0.5) - 0.20).abs() < 1.0e-6);
    assert!((light_curve(0.0)).abs() < 1.0e-6);
    assert!((light_curve(1.0) - 1.0).abs() < 1.0e-6);
    // Per-dimension ambient floors.
    assert!((get_brightness(OVERWORLD_AMBIENT_LIGHT, 0)).abs() < 1.0e-6);
    assert!((get_brightness(NETHER_AMBIENT_LIGHT, 0) - 0.1).abs() < 1.0e-6);
    assert!((get_brightness(END_AMBIENT_LIGHT, 0) - 0.25).abs() < 1.0e-6);
    assert!((get_brightness(END_AMBIENT_LIGHT, 15) - 1.0).abs() < 1.0e-6);
    // `c(x) = 1 - (1 - x)^4`.
    assert!((gamma_curve(0.5) - 0.9375).abs() < 1.0e-6);
    assert_eq!(
        [
            dimension_ambient_light(0),
            dimension_ambient_light(1),
            dimension_ambient_light(2)
        ],
        [0.0, 0.1, 0.25]
    );
    // LGHT-3: the light map's brightening flag is the End's
    // `forceBrightLightmap`; `constantAmbientLight` is the Nether's and
    // drives the face shade instead, so the two must never be swapped.
    assert!(dimension_force_bright_lightmap(2));
    assert!(!dimension_force_bright_lightmap(0));
    assert!(dimension_constant_ambient_light(1));
    assert!(!dimension_constant_ambient_light(2));
}

#[test]
fn light_texture_is_sixteen_square_and_end_tinted() {
    let noon = LightTexture::new(LightTextureParams::default());
    assert!(noon.brightness(15, 0) > 0.9);
    assert!(noon.brightness(0, 0) > 0.0);
    // `sky_darken` scales the sky contribution only: a torch-lit texel holds
    // its light at night while open sky follows the clock.
    let night = LightTexture::new(LightTextureParams {
        sky_darken: 0.2,
        ..LightTextureParams::default()
    });
    assert!(night.brightness(0, 15) < noon.brightness(0, 15));
    assert!((night.brightness(15, 0) - noon.brightness(15, 0)).abs() < 1.0e-6);
    assert!(noon.brightness(15, 0) > 0.9);
    // The End's constant-ambient matrix keeps its texels inside the unit cube.
    let end = LightTexture::new(LightTextureParams {
        ambient_light: END_AMBIENT_LIGHT,
        force_bright_lightmap: true,
        ..LightTextureParams::default()
    });
    assert!(end.brightness(0, 0) > 0.0);
    assert!((END_CONSTANT_AMBIENT_BLEND - 0.25).abs() < 1.0e-6);
    assert_eq!(END_CONSTANT_AMBIENT_TINT, [0.99, 1.12, 1.0]);
    // Vanilla sky brightness: 1.0 at noon, 0.2 at midnight.
    assert!((vanilla_sky_darken(6_000, 0.0, 0.0) - 1.0).abs() < 1.0e-6);
    assert!((vanilla_sky_darken(18_000, 0.0, 0.0) - 0.2).abs() < 1.0e-6);
}

#[test]
fn camera_uses_the_vanilla_near_plane_and_four_times_depth_far() {
    assert!((VANILLA_NEAR_PLANE - 0.05).abs() < 1.0e-6);
    assert!((VANILLA_DEPTH_FAR_SCALE - 4.0).abs() < 1.0e-6);
    // `rd = chunks * 16`, far plane = `rd * 4`.
    assert!((vanilla_render_distance_blocks(12) - 192.0).abs() < 1.0e-6);
    assert!((vanilla_far_plane(12) - 768.0).abs() < 1.0e-6);
    assert!((vanilla_far_plane(32) - 2048.0).abs() < 1.0e-6);
    let camera = Camera::default();
    assert!((camera.near - 0.05).abs() < 1.0e-6);
    assert!((camera.far - 768.0).abs() < 1.0e-6);
    // The live window pushes the render distance in blocks; the renderer
    // widens it to the vanilla depth far and pins the near plane.
    let live = Camera {
        far: vanilla_render_distance_blocks(12),
        near: 0.5,
        ..Camera::default()
    };
    let render = live.with_vanilla_clip_planes();
    assert!((render.near - 0.05).abs() < 1.0e-6);
    assert!((render.far - 768.0).abs() < 1.0e-6);
    // A 32-chunk view reaches 2048 blocks, never the retired 512/192 wall.
    let far_view = Camera {
        far: vanilla_render_distance_blocks(32),
        ..Camera::default()
    }
    .with_vanilla_clip_planes();
    assert!((far_view.far - 2048.0).abs() < 1.0e-6);
}

#[test]
fn star_field_is_vanilla_deterministic_geometry() {
    let stars = vanilla_star_field();
    assert_eq!(stars, vanilla_star_field(), "star field must be deterministic");
    // Vanilla draws one quad per accepted candidate, so the drawn count is
    // below the candidate count.
    assert!(
        stars.len() < VANILLA_STAR_COUNT,
        "Vanilla rejects candidates outside the unit sphere"
    );
    assert_eq!(VANILLA_STAR_SEED, 10842);
    assert!((VANILLA_STAR_RADIUS - 100.0).abs() < 1.0e-6);
    for star in &stars {
        let length = (star.direction[0] * star.direction[0]
            + star.direction[1] * star.direction[1]
            + star.direction[2] * star.direction[2])
            .sqrt();
        assert!((length - 1.0).abs() < 1.0e-5, "direction must be unit length");
        assert!(star.size >= VANILLA_STAR_SIZE_BASE);
        assert!(star.size < VANILLA_STAR_SIZE_BASE + VANILLA_STAR_SIZE_JITTER + 1.0e-6);
        assert!((0.0..=std::f32::consts::TAU).contains(&star.roll));
    }
    // Pinned count from the pinned seed: 1500 candidates, 780 accepted.
    assert_eq!(stars.len(), 780);
}

#[test]
fn star_brightness_and_horizon_glow_follow_the_day_clock() {
    assert!((vanilla_star_brightness(6_000)).abs() < 1.0e-6);
    let midnight = vanilla_star_brightness(18_000);
    assert!((midnight - 0.5).abs() < 1.0e-3, "midnight glow {midnight}");
    // The horizon fan peaks when the sun crosses the horizon and dies when
    // the sun is overhead.
    let dawn = sunrise_sunset_alpha(0, 0.0);
    let noon = sunrise_sunset_alpha(6_000, 0.0);
    assert!(dawn > noon);
    assert!((noon).abs() < 1.0e-6);
    // Rain suppresses the glow.
    assert!(sunrise_sunset_alpha(0, 1.0) < dawn);
    assert!((SUNRISE_FAN_RADIUS - 120.0).abs() < 1.0e-6);
    assert!((SUNRISE_FAN_DEPTH - 40.0).abs() < 1.0e-6);
    assert_eq!(SUNRISE_FAN_SEGMENTS, 16);
}

#[test]
fn end_sky_tiles_sixteen_times_with_the_forty_step_tint() {
    assert!((END_SKY_TILES - 16.0).abs() < 1.0e-6);
    assert!((END_SKY_TINT - 40.0 / 255.0).abs() < 1.0e-9);
    assert!((VANILLA_END_SKY_EXTENT - 100.0).abs() < 1.0e-6);
    let sky = CELESTIAL_WEATHER_WGSL;
    assert!(
        sky.contains("end_sky.rgb * environment.sky_params.z"),
        "the End sky tint must ride the sky uniform"
    );
    assert!(sky.contains("texture_index == 6u"), "star branch");
    assert!(sky.contains("texture_index == 7u"), "sunrise branch");
    assert!(sky.contains("environment.sky_params.w"), "star day-phase spin");
}

// ---------------------------------------------------------------------------
// FIX-RICH-SHADOW-LIGHT-ALIGNMENT: the rich atmosphere shares the shadow
// module's twilight envelope and the Vanilla fog range.
// ---------------------------------------------------------------------------

use megu_client_gpu::atmosphere::{
    resolve_vanilla_sky, sun_elevation, time_of_day_color_temperature, vanilla_fog_distances,
    AtmosphereParams, VanillaAtmosphereInput, VanillaDimension, VanillaFogOverride,
};
use megu_client_mesh::builtin_shadow_wgsl::{
    compute_sun_direction, compute_twilight_handover, rich_mist_density, vanilla_air_fog_range,
};
use megu_kernel::entity_interp::{vanilla_fog_distances as kernel_fog_distances, VanillaFogKind};

#[test]
fn sun_elevation_matches_the_shared_sun_vector_at_every_hour() {
    for tick in (0..24_000u64).step_by(37) {
        let elevation = sun_elevation(tick);
        let shared = compute_sun_direction(tick)[1];
        assert!(
            (elevation - shared).abs() < 1.0e-5,
            "tick {tick}: {elevation} vs {shared}"
        );
        assert!(elevation.is_finite() && elevation >= -1.0 - 1.0e-6);
    }
    assert!((sun_elevation(0)).abs() < 1.0e-6);
    assert!((sun_elevation(6_000) - 1.0).abs() < 1.0e-6);
    assert!((sun_elevation(18_000) + 1.0).abs() < 1.0e-6);
    // Every hostile tick stays finite and inside the unit range.
    for tick in [u64::MAX, u64::MAX / 3, 24_000, 23_999] {
        let elevation = sun_elevation(tick);
        assert!(elevation.is_finite() && (-1.0..=1.0).contains(&elevation));
    }
}

#[test]
fn rich_mist_range_is_the_kernel_fog_range_for_every_view_distance() {
    // Two crates, one formula: the density the rich terrain mist is built from
    // has to be the range `FogRenderer.setupFog` resolves, not a literal.
    for view in [32.0f32, 64.0, 128.0, 192.0, 256.0, 512.0, 1024.0, 4096.0] {
        let mirror = vanilla_air_fog_range(view);
        let kernel = kernel_fog_distances(VanillaFogKind::Air { thick_fog: false }, view);
        assert!(
            (mirror.0 - kernel.0).abs() < 1.0e-4 && (mirror.1 - kernel.1).abs() < 1.0e-4,
            "view {view}: mirror {mirror:?} vs kernel {kernel:?}"
        );
        // The density saturates the mist at the fog end and is gentle before
        // the Vanilla fog even starts.
        let density = rich_mist_density(kernel);
        let at_end = 1.0 - (-kernel.1 * density).exp();
        let at_start = 1.0 - (-kernel.0 * density).exp();
        assert!((at_end - 0.92).abs() < 1.0e-3, "view {view}: {at_end}");
        assert!(at_start < at_end);
    }
    // The live default view (12 chunks) keeps the previously tuned density.
    let twelve = kernel_fog_distances(VanillaFogKind::Air { thick_fog: false }, 192.0);
    assert!((rich_mist_density(twelve) - 0.012).abs() < 0.002);
}

#[test]
fn night_and_glow_envelopes_are_smooth_and_share_the_twilight_shape() {
    // 0 = full day, 1 = full night, sampled across the whole clock.
    let mut previous: Option<(f32, f32)> = None;
    for tick in (0..24_000u64).step_by(10) {
        let sky = resolve_vanilla_sky(VanillaAtmosphereInput {
            time_of_day_ticks: tick,
            ..VanillaAtmosphereInput::default()
        });
        assert!(sky.night_strength.is_finite() && (0.0..=1.0).contains(&sky.night_strength));
        assert!(sky.sunrise_glow.is_finite() && (0.0..=1.0).contains(&sky.sunrise_glow));
        if let Some((night, glow)) = previous {
            // Ten ticks is 0.15 degrees: neither envelope may step further
            // than a couple of percent, which is what a hard threshold breaks.
            assert!(
                (sky.night_strength - night).abs() < 0.02,
                "night jumped at tick {tick}"
            );
            assert!(
                (sky.sunrise_glow - glow).abs() < 0.02,
                "glow jumped at tick {tick}"
            );
        }
        previous = Some((sky.night_strength, sky.sunrise_glow));
    }
    // Noon is full day with no glow; midnight is full night.
    let noon = resolve_vanilla_sky(VanillaAtmosphereInput {
        time_of_day_ticks: 6_000,
        ..VanillaAtmosphereInput::default()
    });
    assert_eq!(noon.night_strength, 0.0);
    assert_eq!(noon.sunrise_glow, 0.0);
    let midnight = resolve_vanilla_sky(VanillaAtmosphereInput {
        time_of_day_ticks: 18_000,
        ..VanillaAtmosphereInput::default()
    });
    assert_eq!(midnight.night_strength, 1.0);
    // The horizon peak sits on the crossing itself.
    let dusk = resolve_vanilla_sky(VanillaAtmosphereInput {
        time_of_day_ticks: 12_000,
        ..VanillaAtmosphereInput::default()
    });
    assert_eq!(dusk.sunrise_glow, 1.0);
    assert!((dusk.night_strength - 0.5).abs() < 1.0e-6);
    // Twilight is a ramp, not a shelf: the retired linear ramp snapped night
    // in from a hard `sun.y == 0.08` threshold.
    let early_evening = resolve_vanilla_sky(VanillaAtmosphereInput {
        time_of_day_ticks: 11_700,
        ..VanillaAtmosphereInput::default()
    });
    assert!(early_evening.night_strength > 0.0);
    assert!(early_evening.night_strength < dusk.night_strength);
}

#[test]
fn rich_sun_intensity_dies_at_night_instead_of_lighting_cave_undersides() {
    // The composed passes feed `AtmosphereParams::sun_intensity` straight into
    // a directional term. The retired value tracked only the colour tint, so a
    // midnight frame still handed ~0.83 of full sunlight to every surface
    // whose normal faced the set sun.
    let noon = AtmosphereParams::default().with_time_of_day(6_000, 0.0);
    let dusk = AtmosphereParams::default().with_time_of_day(12_000, 0.0);
    let midnight = AtmosphereParams::default().with_time_of_day(18_000, 0.0);
    assert!((noon.sun_intensity - 1.0).abs() < 0.05, "noon keeps the sun");
    assert!(dusk.sun_intensity > 0.0 && dusk.sun_intensity < noon.sun_intensity);
    assert!(midnight.sun_intensity <= 1.0e-6, "no sun at night");
    assert!(dusk.sky_horizon_rgb[0] > dusk.sky_horizon_rgb[2], "dusk stays warm");
    // The gate itself is the shared twilight envelope, so the sun and the
    // shadow map fade over the same window.
    assert_eq!(compute_twilight_handover(sun_elevation(18_000)).sun_scale, 0.0);
    assert_eq!(compute_twilight_handover(sun_elevation(6_000)).sun_scale, 1.0);
    // A whole day stays finite and non-negative.
    for tick in (0..24_000u64).step_by(97) {
        let atmo = time_of_day_color_temperature(tick, 0.25);
        assert!(atmo.iter().all(|c| c.is_finite() && *c >= 0.0));
        let params = AtmosphereParams::default().with_time_of_day(tick, 0.25);
        assert!(params.sun_intensity.is_finite() && params.sun_intensity >= 0.0);
    }
    // Vanilla dimensions that own no sun stay at zero.
    for dimension in [VanillaDimension::Nether, VanillaDimension::End] {
        let sky = resolve_vanilla_sky(VanillaAtmosphereInput {
            dimension,
            time_of_day_ticks: 6_000,
            ..VanillaAtmosphereInput::default()
        });
        assert_eq!(sky.atmosphere.sun_intensity, 0.0);
    }
    // The per-dimension fog ranges stay the Vanilla ones: thick Nether, the
    // ordinary terrain range for the Overworld and the End.
    let nether_range = vanilla_fog_distances(
        VanillaDimension::Nether,
        VanillaFogOverride::None,
        192.0,
    );
    let overworld_range = vanilla_fog_distances(
        VanillaDimension::Overworld,
        VanillaFogOverride::None,
        192.0,
    );
    assert_eq!(
        nether_range,
        kernel_fog_distances(VanillaFogKind::Air { thick_fog: true }, 192.0)
    );
    assert_eq!(
        overworld_range,
        kernel_fog_distances(VanillaFogKind::Air { thick_fog: false }, 192.0)
    );
    assert!(nether_range.1 < overworld_range.1);
}

// ---------------------------------------------------------------------------
// SKY-1/SKY-2/SKY-3/SKY-18: the live sky/fog state comes from the vanilla
// `getSkyColor` / `setupColor` / `setupFog` producers, not from a frozen
// palette or the biome-atmosphere blender.
// ---------------------------------------------------------------------------

use megu_client_gpu::atmosphere::VanillaSkyKind;

fn close_rgb(actual: [f32; 3], expected: [f32; 3], tol: f32) {
    for i in 0..3 {
        assert!(
            (actual[i] - expected[i]).abs() < tol,
            "expected {expected:?}, got {actual:?} (channel {i})"
        );
    }
}

#[test]
fn live_sky_colour_is_the_vanilla_get_sky_color_value() {
    // Noon: the daylight weight is `1.0`, so the vanilla sky colour is the
    // biome sky colour verbatim. The retired dome palette could not follow a
    // biome, and it could not follow the clock in steps this fine.
    let noon = resolve_vanilla_sky(VanillaAtmosphereInput {
        time_of_day_ticks: 6_000,
        ..VanillaAtmosphereInput::default()
    });
    close_rgb(noon.sky_rgb, megu_kernel::VANILLA_PLAINS_SKY_RGB, 1.0e-5);
    // Midnight is black: the weight reaches zero.
    let midnight = resolve_vanilla_sky(VanillaAtmosphereInput {
        time_of_day_ticks: 18_000,
        ..VanillaAtmosphereInput::default()
    });
    close_rgb(midnight.sky_rgb, [0.0; 3], 1.0e-5);
    // Two biomes at the same clock must disagree — the whole point of SKY-1.
    let swamp = resolve_vanilla_sky(VanillaAtmosphereInput {
        time_of_day_ticks: 6_000,
        biome_sky_rgb: [0.243, 0.275, 0.631],
        biome_fog_rgb: [0.278, 0.251, 0.333],
        ..VanillaAtmosphereInput::default()
    });
    assert!((swamp.sky_rgb[2] - noon.sky_rgb[2]).abs() > 0.3);
    assert!((swamp.fog_rgb[2] - noon.fog_rgb[2]).abs() > 0.3);
}

#[test]
fn live_fog_colour_follows_the_dimension_and_the_weather() {
    // A 32-chunk view makes the `1 - (0.25 + 0.75 · rd / 32)^0.25` sky mix
    // exactly zero, so these rows read the biome colour and the weather
    // scales without the sky term folded in.
    let long_view = VanillaAtmosphereInput {
        render_distance_blocks: 32.0 * 16.0,
        ..VanillaAtmosphereInput::default()
    };
    let overworld = resolve_vanilla_sky(long_view);
    // At noon the Overworld `getBrightnessDependentFogColor` scale is `1.0`
    // on every channel, so the fog colour is the biome fog colour.
    close_rgb(overworld.fog_rgb, megu_kernel::VANILLA_PLAINS_FOG_RGB, 1.0e-5);

    // Nether: the identity transform — no Overworld brightness scale.
    let biome_fog = [0.4, 0.2, 0.2];
    let nether = resolve_vanilla_sky(VanillaAtmosphereInput {
        dimension: VanillaDimension::Nether,
        biome_fog_rgb: biome_fog,
        ..long_view
    });
    close_rgb(nether.fog_rgb, biome_fog, 1.0e-5);
    // End: `x 0.15`.
    let end = resolve_vanilla_sky(VanillaAtmosphereInput {
        dimension: VanillaDimension::End,
        biome_fog_rgb: [0.5, 0.5, 0.5],
        ..long_view
    });
    close_rgb(end.fog_rgb, [0.075, 0.075, 0.075], 1.0e-5);

    // Rain and thunder both reach the fog colour, with vanilla's asymmetric
    // `0.5` red/green and `0.4` blue rain scale.
    let rainy = resolve_vanilla_sky(VanillaAtmosphereInput {
        rain_strength: 1.0,
        ..long_view
    });
    close_rgb(
        rainy.fog_rgb,
        [
            overworld.fog_rgb[0] * 0.5,
            overworld.fog_rgb[1] * 0.5,
            overworld.fog_rgb[2] * 0.6,
        ],
        1.0e-5,
    );
    let storm = resolve_vanilla_sky(VanillaAtmosphereInput {
        thunder_strength: 1.0,
        ..long_view
    });
    close_rgb(
        storm.fog_rgb,
        [
            overworld.fog_rgb[0] * 0.5,
            overworld.fog_rgb[1] * 0.5,
            overworld.fog_rgb[2] * 0.5,
        ],
        1.0e-5,
    );
    // A short view pulls the fog most of the way toward the sky colour.
    let short = resolve_vanilla_sky(VanillaAtmosphereInput {
        render_distance_blocks: 64.0,
        ..VanillaAtmosphereInput::default()
    });
    let mix = 1.0 - (0.25 + 0.75 * 4.0 / 32.0f32).powf(0.25);
    close_rgb(
        short.fog_rgb,
        [
            overworld.fog_rgb[0] + (short.sky_rgb[0] - overworld.fog_rgb[0]) * mix,
            overworld.fog_rgb[1] + (short.sky_rgb[1] - overworld.fog_rgb[1]) * mix,
            overworld.fog_rgb[2] + (short.sky_rgb[2] - overworld.fog_rgb[2]) * mix,
        ],
        1.0e-5,
    );
}

#[test]
fn sky_kind_matches_the_render_sky_dimension_branch() {
    let overworld = resolve_vanilla_sky(VanillaAtmosphereInput::default());
    assert_eq!(overworld.sky_kind, VanillaSkyKind::Normal);
    // The Nether has `SkyType.NONE`; the End draws its cube, not the dome.
    for (dimension, expected) in [
        (VanillaDimension::Nether, VanillaSkyKind::None),
        (VanillaDimension::End, VanillaSkyKind::End),
    ] {
        let sky = resolve_vanilla_sky(VanillaAtmosphereInput {
            dimension,
            ..VanillaAtmosphereInput::default()
        });
        assert_eq!(sky.sky_kind, expected, "{dimension:?}");
    }
    // `renderSky` also returns early for a sky-blocking medium.
    for fog_override in [
        VanillaFogOverride::Lava,
        VanillaFogOverride::PowderSnow,
        VanillaFogOverride::Blindness { ticks_remaining: 20 },
        VanillaFogOverride::Darkness { ticks_remaining: 40 },
    ] {
        let sky = resolve_vanilla_sky(VanillaAtmosphereInput {
            fog_override,
            ..VanillaAtmosphereInput::default()
        });
        assert_eq!(sky.sky_kind, VanillaSkyKind::None, "{fog_override:?}");
    }
    // Water does not block the sky disc in vanilla.
    let water = resolve_vanilla_sky(VanillaAtmosphereInput {
        fog_override: VanillaFogOverride::Underwater {
            biome_tint: [0.2, 0.45, 0.8],
            depth_blocks: 12.0,
        },
        ..VanillaAtmosphereInput::default()
    });
    assert_eq!(water.sky_kind, VanillaSkyKind::Normal);
    close_rgb(
        water.fog_rgb,
        megu_kernel::VANILLA_PLAINS_WATER_FOG_RGB,
        1.0e-5,
    );
}

#[test]
fn fog_range_keeps_the_32_block_render_distance_floor() {
    // `LevelRenderer.renderLevel` floors the render distance at 32 blocks
    // before `setupFog`, so a one-chunk view still fogs over 32 blocks.
    let tiny = resolve_vanilla_sky(VanillaAtmosphereInput {
        render_distance_blocks: 16.0,
        ..VanillaAtmosphereInput::default()
    });
    assert_eq!(tiny.fog_range, (28.0, 32.0));
    let tiny_nether = resolve_vanilla_sky(VanillaAtmosphereInput {
        dimension: VanillaDimension::Nether,
        render_distance_blocks: 0.0,
        ..VanillaAtmosphereInput::default()
    });
    assert_eq!(tiny_nether.fog_range, (1.6, 16.0));
}

#[test]
fn sky_dome_shader_reads_the_vanilla_lanes_not_a_frozen_palette() {
    let sky = megu_client_mesh::builtin_shadow_wgsl::MEGU_SKY_ATMOSPHERE_WGSL;
    // The vanilla colour lane, the dimension branch, and the removal of the
    // frozen plains palette are all wiring, not a comment.
    assert!(sky.contains("@group(0) @binding(1) var<uniform> sky_frame: SkyFrame;"));
    assert!(sky.contains("var color = SkyColor(srgb_to_linear_rgb(sky_frame.color.rgb));"));
    assert!(sky.contains("if (sky_frame.color.a >= 0.5) {"));
    assert!(!sky.contains("day_zenith"));
    assert!(!sky.contains("day_horizon"));
    // The dome's artistic veils are tier-gated, so tier 0 is exactly vanilla.
    assert!(sky.contains("if (shadow.render_params.x >= 1.0) {"));

    // The composed terrain and lit WGSL replace `max(linear, exponential)`
    // with vanilla's smoothstep over the cylindrical metric.
    for source in [
        megu_client_gpu::subworld_render::COMPOSITE_TERRAIN_WGSL,
        megu_client_gpu::subworld_render::COMPOSITE_LIT_WGSL,
    ] {
        assert!(source.contains("smoothstep(frame.fog_start, frame.fog_end, dist)"));
        assert!(!source.contains("max(linear, expo)"));
    }
}
