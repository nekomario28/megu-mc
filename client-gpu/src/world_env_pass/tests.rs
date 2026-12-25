// SPDX-License-Identifier: LGPL-3.0-or-later
use super::*;

/// `ClientLevel.getThunderLevel` reaches `getCloudColor`: a thunderstorm
/// must darken the deck on top of the rain blend. This fails against the
/// retired `CLOUD_THUNDER_LEVEL_UNAVAILABLE` carrier, which pinned the
/// thunder lane at zero.
#[test]
fn cloud_deck_applies_the_thunder_blend() {
    let mut rainy = CelestialWeatherFrame {
        rain_level: 1.0,
        ..CelestialWeatherFrame::default()
    };
    let mut vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];
    let mut cursor = 0usize;
    write_cloud_deck(&mut vertices, &mut cursor, &rainy);
    assert_eq!(cursor, 1, "one cloud deck quad");
    let rain_tint = vertices[0].tint;
    let rain_luma = rain_tint[0] + rain_tint[1] + rain_tint[2];

    rainy.thunder_level = 1.0;
    let mut vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];
    let mut cursor = 0usize;
    write_cloud_deck(&mut vertices, &mut cursor, &rainy);
    assert_eq!(cursor, 1);
    let storm_tint = vertices[0].tint;
    let storm_luma = storm_tint[0] + storm_tint[1] + storm_tint[2];
    assert!(
        storm_luma < rain_luma - 0.01,
        "a thunderstorm deck must be darker than rain alone: {storm_tint:?} vs {rain_tint:?}"
    );
    // Every channel keeps the deck's bottom-face shade (`0.7`) applied.
    assert!(storm_tint.iter().all(|channel| *channel > 0.0));
}

/// `renderSky`'s dark void plane: the gate is `camera.y - horizon < 0`, and
/// the disc is `buildSkyDisc(tessellator, -16.0f)` translated by `12`.
#[test]
fn void_plane_gate_matches_render_sky() {
    assert_eq!(vanilla_horizon_height(DIMENSION_KIND_OVERWORLD), 63.0);
    assert_eq!(vanilla_horizon_height(DIMENSION_KIND_NETHER), 0.0);
    assert_eq!(vanilla_horizon_height(DIMENSION_KIND_END), 0.0);
    // A normal Overworld frame sits above sea level: nothing draws.
    assert!(!vanilla_void_plane_visible(70.0, Some(63.0)));
    // A player in the void is below the horizon and sees the disc.
    assert!(vanilla_void_plane_visible(20.0, Some(63.0)));
    // No horizon fact supplied -> the gate stays shut (observable `0` quads).
    assert!(!vanilla_void_plane_visible(20.0, None));
    assert_eq!(
        vanilla_horizon_height(DIMENSION_KIND_OVERWORLD),
        VANILLA_OVERWORLD_HORIZON_HEIGHT
    );
}

/// The disc's geometry: eight fan triangles at `camera.y + 12 - 16`, rim
/// radius `512`, opaque black, on the dedicated void-plane texture lane.
#[test]
fn void_plane_geometry_matches_build_sky_disc() {
    let camera = [10.0f32, 20.0, -5.0];
    let mut vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];
    let mut cursor = 0usize;
    let written = write_void_plane(&mut vertices, &mut cursor, camera);
    assert_eq!(written, VOID_PLANE_QUAD_COUNT);
    assert_eq!(VOID_PLANE_QUAD_COUNT, 8, "nine rim points = eight triangles");
    let y = 20.0 + VANILLA_DARK_SKY_TRANSLATE_Y + VANILLA_DARK_SKY_DISC_Y;
    assert!((y - 16.0).abs() < 1.0e-6, "camera.y - 4");
    let mut max_radius: f32 = 0.0;
    for vertex in vertices.iter().take(written * 4) {
        assert!((vertex.position[1] - y).abs() < 1.0e-6, "flat disc");
        assert_eq!(vertex.data[2], TEXTURE_VOID_PLANE);
        assert_eq!(vertex.data[3], 1.0, "opaque alpha");
        let dx = vertex.position[0] - camera[0];
        let dz = vertex.position[2] - camera[2];
        max_radius = max_radius.max(dx.hypot(dz));
    }
    assert!(
        (max_radius - VANILLA_DARK_SKY_RADIUS).abs() < 1.0e-3,
        "rim radius must be 512 blocks, got {max_radius}"
    );
}


fn camera_frame(position: [f32; 3], rain_level: f32) -> CelestialWeatherFrame {
    CelestialWeatherFrame {
        camera: Camera {
            position,
            ..Camera::default()
        },
        rain_level,
        ..CelestialWeatherFrame::default()
    }
}

#[test]
fn vanilla_cloud_deck_spans_twelve_blocks_per_texel_and_drifts() {
    let mut frame = CelestialWeatherFrame::default();
    let mut vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];
    let mut quads = 0;
    write_cloud_deck(&mut vertices, &mut quads, &frame);
    assert_eq!(quads, 1);
    assert_eq!(vertices[0].position[1], 192.33);
    assert_eq!(vertices[0].data[3], 0.8);
    let width = vertices[1].position[0] - vertices[0].position[0];
    let uv_width = vertices[1].data[0] - vertices[0].data[0];
    assert!((uv_width * 3072.0 - width).abs() < 0.001);

    let original_u = vertices[0].data[0];
    frame.time_secs = 20.0;
    quads = 0;
    write_cloud_deck(&mut vertices, &mut quads, &frame);
    assert!(((vertices[0].data[0] - original_u) * 3072.0 - 12.0).abs() < 0.001);
}

/// Vanilla `renderClouds` is wrapped in `if (!Float.isNaN(getCloudHeight()))`
/// (`DimensionSpecialEffects` subclasses that have no cloud layer return
/// `NaN`), so a dimension with no cloud height draws no deck. Substituting
/// the Overworld altitude there would paint a cloud plane in a sky that
/// vanilla leaves empty.
#[test]
fn cloud_deck_needs_a_finite_dimension_height() {
    let mut frame = CelestialWeatherFrame {
        cloud_height: f32::NAN,
        ..CelestialWeatherFrame::default()
    };
    let mut vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];
    let mut quads = 0;
    write_cloud_deck(&mut vertices, &mut quads, &frame);
    assert_eq!(quads, 0, "NaN cloud height must emit no deck");
    assert!(vanilla_cloud_deck_plane(frame.camera.position, frame.cloud_height).is_none());

    frame.cloud_height = f32::INFINITY;
    quads = 0;
    write_cloud_deck(&mut vertices, &mut quads, &frame);
    assert_eq!(quads, 0, "infinite cloud height must emit no deck");
}

/// Vanilla `renderSnowAndRain` walks one `(2 * l + 1)²` window of integer
/// columns: nothing outside `floor(camX) ± l`, and at most one quad per
/// column (offsets 119-147).
#[test]
fn precipitation_window_is_the_vanilla_21x21_column_grid() {
    let frame = camera_frame([0.5, 64.0, 0.5], 1.0);
    let open_sky =
        OpenSkyPrecipitationColumns::for_frame(&frame, PRECIPITATION_COLUMN_RADIUS_FANCY);
    let mut vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];
    let mut quads = 0;
    let counts = write_precipitation_columns(
        &mut vertices,
        &mut quads,
        &frame,
        PRECIPITATION_COLUMN_RADIUS_FANCY,
        |x, z| open_sky.column(x, z),
    );
    assert_eq!(quads, PRECIPITATION_COLUMN_QUAD_CAPACITY);
    assert_eq!(counts.rain, PRECIPITATION_COLUMN_QUAD_CAPACITY as u32);
    assert_eq!(counts.snow, 0);
    assert_eq!(counts.total(), quads as u32);
    // Fast graphics halves the window to `11 × 11`.
    let mut fast_vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];
    let mut fast_quads = 0;
    let fast = write_precipitation_columns(
        &mut fast_vertices,
        &mut fast_quads,
        &frame,
        PRECIPITATION_COLUMN_RADIUS_FAST,
        |x, z| open_sky.column(x, z),
    );
    assert_eq!(fast.total(), 121);
    assert_eq!(fast_quads, 121);

    // Every quad is one block wide, centred on its own column, and every
    // vertex is finite (the column under the camera is the `dx == dz == 0`
    // case vanilla divides by zero on).
    for quad in 0..quads {
        let base = quad * 4;
        let corners = [
            vertices[base].position,
            vertices[base + 1].position,
            vertices[base + 2].position,
            vertices[base + 3].position,
        ];
        for corner in corners {
            assert!(
                corner[0].is_finite() && corner[1].is_finite() && corner[2].is_finite(),
                "column quad {quad} must be finite, got {corner:?}"
            );
        }
        let span_x = corners[1][0] - corners[0][0];
        let span_z = corners[1][2] - corners[0][2];
        let width = (span_x * span_x + span_z * span_z).sqrt();
        assert!(width <= 1.0 + 1.0e-5, "column quad {quad} width {width}");
        let centre_x = (corners[0][0] + corners[1][0]) * 0.5;
        let centre_z = (corners[0][2] + corners[1][2]) * 0.5;
        assert!(centre_x.abs() <= 10.5, "column {quad} left the x window");
        assert!(centre_z.abs() <= 10.5, "column {quad} left the z window");
        // Vanilla's own vertical span: the column is clipped to the camera
        // box, so no quad reaches past `floor(camY) ± l`.
        assert_eq!(corners[0][1], 10.0);
        assert_eq!(corners[2][1], -10.0);
    }
}

/// The `MOTION_BLOCKING` clamp: a roof column emits nothing, an adjacent
/// open-sky column emits a quad that starts strictly above the surface
/// (offsets 259-314).
#[test]
fn precipitation_columns_are_clipped_to_the_motion_blocking_surface() {
    let frame = camera_frame([0.5, 64.0, 0.5], 1.0);
    let roof = 84; // floor(camY) + 20: a solid roof two chunks up.
    let open_sky = 44; // floor(camY) - 20: an open column below the camera.
    let mut vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];
    let mut quads = 0;
    let counts = write_precipitation_columns(
        &mut vertices,
        &mut quads,
        &frame,
        PRECIPITATION_COLUMN_RADIUS_FANCY,
        |x, z| {
            let kind = if x == 0 && z == 0 {
                ColumnPrecipitation::Rain
            } else {
                ColumnPrecipitation::None
            };
            PrecipitationColumn {
                x,
                z,
                surface_y: roof,
                kind,
                light_rgb: [1.0; 3],
            }
        },
    );
    assert_eq!(counts.total(), 0, "rain must not fall indoors");
    assert_eq!(quads, 0);

    let mut quads = 0;
    let counts = write_precipitation_columns(
        &mut vertices,
        &mut quads,
        &frame,
        PRECIPITATION_COLUMN_RADIUS_FANCY,
        |x, z| {
            let kind = if x == 0 && z == 0 {
                ColumnPrecipitation::Rain
            } else {
                ColumnPrecipitation::None
            };
            PrecipitationColumn {
                x,
                z,
                surface_y: open_sky,
                kind,
                light_rgb: [1.0; 3],
            }
        },
    );
    assert_eq!(counts.rain, 1);
    // `j2 = max(floor(camY) - l, surface_y)` = 54, `k2 = floor(camY) + l` =
    // 74, so the quad spans camera-relative `-10..10`, strictly above the
    // surface at 44.
    assert_eq!(vertices[0].position[1], 10.0);
    assert_eq!(vertices[2].position[1], -10.0);
    assert!(
        54 > open_sky,
        "the quad must start above the heightmap surface"
    );
}

/// `Rain` and `Snow` columns write their own texture index and geometry;
/// `None` (desert, savanna, nether, end) writes nothing.
#[test]
fn precipitation_kinds_pick_their_own_geometry_and_none_emits_nothing() {
    let frame = camera_frame([0.5, 64.0, 0.5], 1.0);
    let kinds = [
        (0, 0, ColumnPrecipitation::Rain),
        (1, 0, ColumnPrecipitation::Snow),
        (2, 0, ColumnPrecipitation::None),
        (3, 0, ColumnPrecipitation::Rain),
    ];
    let mut vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];
    let mut quads = 0;
    let counts = write_precipitation_columns(
        &mut vertices,
        &mut quads,
        &frame,
        PRECIPITATION_COLUMN_RADIUS_FANCY,
        |x, z| {
            let kind = kinds
                .iter()
                .find(|entry| entry.0 == x && entry.1 == z)
                .map(|entry| entry.2)
                .unwrap_or(ColumnPrecipitation::None);
            PrecipitationColumn {
                x,
                z,
                surface_y: 44,
                kind,
                light_rgb: [0.25, 0.5, 0.75],
            }
        },
    );
    assert_eq!(counts.rain, 2);
    assert_eq!(counts.snow, 1);
    assert_eq!(counts.total(), 3);
    assert_eq!(quads, 3);
    // Write order is vanilla's: Z outer, X inner.
    assert_eq!(vertices[0].data[2], TEXTURE_RAIN);
    assert_eq!(vertices[4].data[2], TEXTURE_SNOW);
    assert_eq!(vertices[8].data[2], TEXTURE_RAIN);
    // The column's lightmap sample reaches every vertex of its own quad.
    for quad in 0..quads {
        for corner in 0..4 {
            let tint = vertices[quad * 4 + corner].tint;
            assert_eq!([tint[0], tint[1], tint[2]], [0.25, 0.5, 0.75]);
        }
    }
    // Vanilla's distance falloff: `(0.5 + (1 - f * f) * 0.5) * rainLevel`
    // for rain at the column centre, `* 0.3` for snow one block out.
    assert!((vertices[0].data[3] - 1.0).abs() < 1.0e-6);
    assert!((vertices[4].data[3] - 0.797).abs() < 1.0e-6);
    // A zero rain level is vanilla's early return (offsets 13-20).
    let dry = camera_frame([0.5, 64.0, 0.5], 0.0);
    let mut quads = 0;
    let counts = write_precipitation_columns(
        &mut vertices,
        &mut quads,
        &dry,
        PRECIPITATION_COLUMN_RADIUS_FANCY,
        |x, z| PrecipitationColumn {
            x,
            z,
            surface_y: 44,
            kind: ColumnPrecipitation::Rain,
            light_rgb: [1.0; 3],
        },
    );
    assert_eq!(counts.total(), 0);
    assert_eq!(quads, 0);
}

/// Negative control: the invented 12-quad camera ring is gone. Columns the
/// world says are dry emit nothing at all (the ring emitted twelve quads
/// whatever the world contained), and the surviving quads use vanilla's
/// column UVs (`0`/`1` across one block) instead of the ring's spiral.
#[test]
fn precipitation_is_column_driven_not_a_camera_ring() {
    let frame = camera_frame([0.5, 64.0, 0.5], 1.0);
    let mut vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];
    let mut quads = 0;
    let counts = write_precipitation_columns(
        &mut vertices,
        &mut quads,
        &frame,
        PRECIPITATION_COLUMN_RADIUS_FANCY,
        |x, z| PrecipitationColumn {
            x,
            z,
            surface_y: 64,
            kind: ColumnPrecipitation::None,
            light_rgb: [1.0; 3],
        },
    );
    assert_eq!(counts.total(), 0, "no world precipitation means no quads");
    assert_eq!(quads, 0);

    let open_sky =
        OpenSkyPrecipitationColumns::for_frame(&frame, PRECIPITATION_COLUMN_RADIUS_FANCY);
    let mut quads = 0;
    write_precipitation_columns(
        &mut vertices,
        &mut quads,
        &frame,
        PRECIPITATION_COLUMN_RADIUS_FANCY,
        |x, z| open_sky.column(x, z),
    );
    assert_eq!(quads, 441, "vanilla emits one quad per column of 21 x 21");
    assert_ne!(
        quads, 12,
        "the old ring emitted twelve camera-centred quads"
    );
    for quad in 0..quads {
        let u0 = vertices[quad * 4].data[0];
        let u1 = vertices[quad * 4 + 1].data[0];
        assert_eq!((u0, u1), (0.0, 1.0), "column {quad} must use vanilla UVs");
    }

    // The Nether and The End have `has_precipitation: false` in their biome
    // data, so the data-free fallback invents nothing there.
    for dimension_kind in [DIMENSION_KIND_NETHER, DIMENSION_KIND_END] {
        let mut frame = frame;
        frame.dimension_kind = dimension_kind;
        let fallback =
            OpenSkyPrecipitationColumns::for_frame(&frame, PRECIPITATION_COLUMN_RADIUS_FANCY);
        let mut quads = 0;
        let counts = write_precipitation_columns(
            &mut vertices,
            &mut quads,
            &frame,
            PRECIPITATION_COLUMN_RADIUS_FANCY,
            |x, z| fallback.column(x, z),
        );
        assert_eq!(counts.total(), 0);
        assert_eq!(quads, 0);
    }
}

/// The per-column generator is `java.util.Random` (vanilla's
/// `RandomSource.create(long)`), pinned against the JDK's own sequence so a
/// wrong LCG or gaussian cache cannot slip through unnoticed.
#[test]
fn precipitation_random_matches_java_util_random() {
    let mut random = PrecipitationRandom::new(0);
    // `new Random(0)`, `nextInt(31)` (`next(31)`) sequence.
    assert_eq!(random.next_bits(31), 1_569_741_360);
    assert_eq!(random.next_bits(31), 1_785_505_948);
    assert_eq!(random.next_bits(31), 516_548_029);
    assert_eq!(random.next_bits(31), 1_302_116_447);

    let mut random = PrecipitationRandom::new(42);
    // `new Random(42).nextFloat()` and the two following values.
    assert_eq!(random.next_float(), 0.727_563_7_f32);
    assert_eq!(random.next_float(), 0.054_665_208_f32);
    assert_eq!(random.next_float(), 0.683_223_4_f32);

    // `new Random(0).nextGaussian()`: the cached second variate must be
    // returned by the next call without consuming more state.
    let mut random = PrecipitationRandom::new(0);
    let first = random.next_gaussian();
    let cached = random.next_gaussian();
    assert!((first - 0.8025330637390305).abs() < 1.0e-9);
    assert!((cached + 0.9015460884175122).abs() < 1.0e-9);
}

/// `ClientLevel.getStarBrightness` (`fzf.i(F)` offsets 1979-2008) at the
/// four angles the day turns on: dawn, noon, dusk and midnight. The retired
/// linear `frac(ticks / 24000 - 0.25)` phase returned `0.281` at dawn/dusk
/// (5.5x vanilla), so those rows fail against the old architecture rather
/// than merely pinning a new constant.
#[test]
fn star_brightness_is_get_star_brightness_at_four_angles() {
    let dawn = vanilla_star_brightness(0);
    let noon = vanilla_star_brightness(6_000);
    let dusk = vanilla_star_brightness(12_000);
    let midnight = vanilla_star_brightness(18_000);
    assert!((dawn - 0.051_081).abs() < 1.0e-5, "dawn {dawn}");
    assert_eq!(noon, 0.0, "the sun is overhead at tick 6000");
    assert!((dusk - 0.051_081).abs() < 1.0e-5, "dusk {dusk}");
    assert!((midnight - 0.5).abs() < 1.0e-6, "midnight {midnight}");
    // Dawn and dusk are the same elevation in `DimensionType.timeOfDay`.
    assert!((dawn - dusk).abs() < 1.0e-6);
    // Rows where the linear phase was visibly wrong: 11_500 kept a tenth
    // of the field and 13_000 sat at the night clamp.
    let pre_dawn = vanilla_star_brightness(11_500);
    let after_dusk = vanilla_star_brightness(13_000);
    assert!((pre_dawn - 0.001_943).abs() < 1.0e-5, "11500 {pre_dawn}");
    assert!((after_dusk - 0.379_497).abs() < 1.0e-5, "13000 {after_dusk}");
    assert!(dawn < 0.1, "the retired linear phase returned 0.281 here");
    assert!(pre_dawn < 0.05, "the retired linear phase returned 0.120 here");
    // Rain suppression is `getStarBrightness * (1 - rainLevel)`
    // (`renderSky` offsets 929-957).
    assert!((vanilla_star_alpha(18_000, 0.0) - 0.5).abs() < 1.0e-6);
    assert!((vanilla_star_alpha(18_000, 0.5) - 0.25).abs() < 1.0e-6);
    assert_eq!(vanilla_star_alpha(18_000, 1.0), 0.0);
    // Non-finite rain falls back to dry rather than poisoning the lane.
    assert!((vanilla_star_alpha(18_000, f32::NAN) - 0.5).abs() < 1.0e-6);
}

/// `renderSky` spins the star buffer by `getTimeOfDay * 360°`
/// (`gex.a(…)` javap offsets 565-587) and the vertex shader applies the
/// `R_yp(-90°)` half of the pose before it, so both the angle and the
/// transform have to be vanilla's.
#[test]
fn star_field_spins_with_the_dimension_type_clock() {
    let tau = std::f32::consts::TAU;
    assert!((vanilla_star_spin_angle(6_000)).abs() < 1.0e-6);
    assert!((vanilla_star_spin_angle(18_000) - tau * 0.5).abs() < 1.0e-5);
    // Dawn sits at `0.784518 * 360° = 282.4°`, replacing the linear phase's
    // `0°`.
    assert!(
        (vanilla_star_spin_angle(0).to_degrees() - 282.426).abs() < 0.01,
        "dawn spin {}",
        vanilla_star_spin_angle(0).to_degrees()
    );
    assert!(
        (vanilla_star_spin_angle(12_000).to_degrees() - 77.574).abs() < 0.01,
        "dusk spin {}",
        vanilla_star_spin_angle(12_000).to_degrees()
    );
    let shader = CELESTIAL_WEATHER_WGSL;
    for term in [
        "let angle = environment.sky_params.w;",
        "let sin_angle = sin(angle);",
        "-(world.y * sin_angle + world.z * cos_angle)",
        "world.y * cos_angle - world.z * sin_angle",
        "world = environment.camera_cloud_range.xyz + rotated;",
    ] {
        assert!(shader.contains(term), "missing star transform {term}");
    }
    // The retired spin rotated in the XY plane only and dropped the yaw.
    assert!(!shader.contains("spin.x * world.x - spin.y * world.y"));
}

/// The sun and moon quads are vanilla's celestial-plane quads, not camera
/// billboards: same half extents over the same radius
/// (`renderSky` offsets 600/640/733/828), same in-plane basis, and vanilla's
/// own UV mapping (the moon sheet mirrored in u and flipped in v).
#[test]
fn celestial_quads_match_render_sky_geometry() {
    assert!((VANILLA_CELESTIAL_RADIUS - 100.0).abs() < 1.0e-6);
    assert!((VANILLA_SUN_QUAD_HALF_SIZE - 30.0).abs() < 1.0e-6);
    assert!((VANILLA_MOON_QUAD_HALF_SIZE - 20.0).abs() < 1.0e-6);

    // The eye sits below the world horizon (a void/cave camera), the one
    // configuration that keeps *both* vanilla quads — see
    // [`celestial_above_horizon`] and
    // `daytime_moon_is_not_drawn_below_the_horizon` for the horizon gate
    // itself. This test is the pure geometry of the two quads.
    let frame = CelestialWeatherFrame {
        camera: Camera {
            position: [8.0, -100.0, -3.0],
            far: 2_048.0,
            ..Camera::default()
        },
        world_time_ticks: 6_000,
        moon_phase: 1,
        ..CelestialWeatherFrame::default()
    };
    let mut vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];
    let mut quads = 0;
    write_celestial_billboards(&mut vertices, &mut quads, &frame);
    assert_eq!(quads, CELESTIAL_QUAD_COUNT);

    let radius = sky_distance(&frame.camera);
    let sun_direction = compute_sun_direction(frame.world_time_ticks);
    let sun_center = add3(frame.camera.position, scale3(sun_direction, radius));
    let sun_half = radius * 0.3;
    for (corner, vertex) in vertices.iter().enumerate().take(4) {
        let p = &vertex.position;
        let offset = [
            p[0] - sun_center[0],
            p[1] - sun_center[1],
            p[2] - sun_center[2],
        ];
        // Every corner sits in the plane perpendicular to the sun.
        let planar = offset[0] * sun_direction[0]
            + offset[1] * sun_direction[1]
            + offset[2] * sun_direction[2];
        assert!(planar.abs() < 1.0e-3, "corner {corner} left the plane: {planar}");
        // `|offset| = radius * sqrt(2 * 0.3²)` — vanilla's `(±30, ±30)`
        // square at radius 100 scales exactly this way.
        let length = (offset[0] * offset[0] + offset[1] * offset[1] + offset[2] * offset[2])
            .sqrt();
        let expected = (2.0f32).sqrt() * sun_half;
        assert!(
            (length - expected).abs() < 1.0e-3,
            "corner {corner} distance {length} != {expected}"
        );
    }
    assert_eq!(vertices[0].data[2], TEXTURE_SUN);
    // Vanilla sun UVs: `(0,0), (1,0), (1,1), (0,1)` in corner order.
    assert_eq!((vertices[0].data[0], vertices[0].data[1]), (0.0, 0.0));
    assert_eq!((vertices[1].data[0], vertices[1].data[1]), (1.0, 0.0));
    assert_eq!((vertices[2].data[0], vertices[2].data[1]), (1.0, 1.0));
    assert_eq!((vertices[3].data[0], vertices[3].data[1]), (0.0, 1.0));

    // Moon: half extents 20/100 of the radius at `-radius`, u mirrored and
    // v flipped relative to the sun (`renderSky` offsets 821-926).
    let moon_uv = moon_phase_uv(frame.moon_phase);
    assert_eq!(vertices[4].data[2], TEXTURE_MOON);
    let moon_center = add3(frame.camera.position, scale3(sun_direction, -radius));
    let moon_half = radius * 0.2;
    for corner in 0..4 {
        let p = &vertices[4 + corner].position;
        let offset = [
            p[0] - moon_center[0],
            p[1] - moon_center[1],
            p[2] - moon_center[2],
        ];
        let planar = offset[0] * sun_direction[0]
            + offset[1] * sun_direction[1]
            + offset[2] * sun_direction[2];
        assert!(planar.abs() < 1.0e-3, "moon corner {corner} left the plane");
        let length = (offset[0] * offset[0] + offset[1] * offset[1] + offset[2] * offset[2])
            .sqrt();
        let expected = (2.0f32).sqrt() * moon_half;
        assert!(
            (length - expected).abs() < 1.0e-3,
            "moon corner {corner} distance {length} != {expected}"
        );
    }
    // Corner order `(-h,-h), (+h,-h), (+h,+h), (-h,+h)` → `(u1,v0), (u0,v0),
    // (u0,v1), (u1,v1)`.
    assert_eq!(
        (vertices[4].data[0], vertices[4].data[1]),
        (moon_uv[2], moon_uv[1])
    );
    assert_eq!(
        (vertices[5].data[0], vertices[5].data[1]),
        (moon_uv[0], moon_uv[1])
    );
    assert_eq!(
        (vertices[6].data[0], vertices[6].data[1]),
        (moon_uv[0], moon_uv[3])
    );
    assert_eq!(
        (vertices[7].data[0], vertices[7].data[1]),
        (moon_uv[2], moon_uv[3])
    );
    // The retired billboard was `0.075 / 0.058` of the distance — a 3.9x
    // smaller sun and a 3.4x smaller moon.
    assert!(sun_half > radius * 0.075 * 3.0);
    assert!(moon_half > radius * 0.058 * 3.0);
}

/// A daytime moon hangs exactly opposite the sun, directly *under* the eye,
/// while the streamed terrain only reaches the render distance. Vanilla
/// never shows it because opaque terrain covers those pixels, so the sky
/// band must not draw it either: the retired plane (`0.60 · camera.far`,
/// capped at `384`) put the moon 384 blocks down with columns ending at
/// `renderDistance · 16 = 192`, and it shone through the void at the bottom
/// of the screen.
#[test]
fn daytime_moon_is_not_drawn_below_the_horizon() {
    // Vanilla RD 12: the clip far is `192 · 4`, the loaded columns 192.
    let frame = CelestialWeatherFrame {
        camera: Camera {
            position: [8.0, 70.0, -3.0],
            far: 768.0,
            ..Camera::default()
        },
        world_time_ticks: 6_000,
        ..CelestialWeatherFrame::default()
    };
    let sun_direction = compute_sun_direction(frame.world_time_ticks);
    assert!(
        sun_direction[1] > 0.2,
        "the fixture has to be a daytime sky, got {sun_direction:?}"
    );

    let mut vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];
    let mut quads = 0;
    write_celestial_billboards(&mut vertices, &mut quads, &frame);
    assert_eq!(quads, 1, "only the sun is above the horizon at noon");
    assert_eq!(vertices[0].data[2], TEXTURE_SUN);

    let horizon = vanilla_horizon_height(DIMENSION_KIND_OVERWORLD);
    for quad in 0..quads as usize {
        let top = (0..4)
            .map(|corner| vertices[quad * 4 + corner].position[1])
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            top > horizon,
            "celestial quad {quad} was emitted entirely below the horizon: top {top} <= {horizon}"
        );
    }

    // Midnight flips which body is up: the moon survives, the sun is the
    // one the band culls.
    let night = CelestialWeatherFrame {
        world_time_ticks: 18_000,
        ..frame
    };
    let mut night_quads = 0;
    write_celestial_billboards(&mut vertices, &mut night_quads, &night);
    assert_eq!(
        night_quads, 1,
        "only the moon is above the horizon at midnight"
    );
    assert_eq!(vertices[0].data[2], TEXTURE_MOON);
}

/// The plane radius follows the *loaded* render distance, never the clip far
/// plane: twice the streamed terrain, and still inside the clip range.
#[test]
fn celestial_plane_radius_tracks_the_loaded_render_distance() {
    for (far, terrain) in [(768.0f32, 192.0f32), (2_048.0, 512.0), (512.0, 128.0)] {
        let camera = Camera {
            far,
            ..Camera::default()
        };
        assert!((loaded_terrain_distance_blocks(&camera) - terrain).abs() < 1.0e-3);
        let radius = sky_distance(&camera);
        assert!(
            (radius - terrain * CELESTIAL_PLANE_TERRAIN_MULTIPLE).abs() < 1.0e-3,
            "radius {radius} must be {}× the loaded {terrain}",
            CELESTIAL_PLANE_TERRAIN_MULTIPLE
        );
        assert!(
            radius <= far,
            "the plane at {radius} must stay inside the clip far {far}"
        );
    }
}

/// The cloud deck carries `getCloudColor · buildClouds`' bottom-face shade,
/// so it darkens through the night and the overcast instead of staying
/// white.
#[test]
fn cloud_deck_carries_get_cloud_color_and_the_face_shade() {
    assert!((VANILLA_CLOUD_SHADE_TOP - 1.0).abs() < 1.0e-6);
    assert!((VANILLA_CLOUD_SHADE_X - 0.9).abs() < 1.0e-6);
    assert!((VANILLA_CLOUD_SHADE_Z - 0.8).abs() < 1.0e-6);
    assert!((VANILLA_CLOUD_SHADE_BOTTOM - 0.7).abs() < 1.0e-6);

    let mut frame = CelestialWeatherFrame {
        camera: Camera {
            position: [0.0, 64.0, 0.0],
            ..Camera::default()
        },
        world_time_ticks: 18_000,
        ..CelestialWeatherFrame::default()
    };
    let mut vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];
    let mut quads = 0;
    write_cloud_deck(&mut vertices, &mut quads, &frame);
    assert_eq!(quads, 1);
    // Midnight: `getCloudColor` is `[0.1, 0.1, 0.15]`, times the 0.7
    // bottom shade.
    for (channel, expected) in vertices[0].tint.iter().zip([0.07f32, 0.07, 0.105]) {
        assert!(
            (channel - expected).abs() < 1.0e-5,
            "midnight deck tint {:?}",
            vertices[0].tint
        );
    }

    frame.world_time_ticks = 6_000;
    frame.rain_level = 1.0;
    quads = 0;
    write_cloud_deck(&mut vertices, &mut quads, &frame);
    // Noon rain: `0.62 * 0.7` on every channel.
    for (channel, expected) in vertices[0].tint.iter().zip([0.434f32, 0.434, 0.434]) {
        assert!(
            (channel - expected).abs() < 1.0e-5,
            "rain deck tint {:?}",
            vertices[0].tint
        );
    }
    // The deck's own alpha is still vanilla's `0.8`.
    assert!((vertices[0].data[3] - 0.8).abs() < 1.0e-6);
}

/// Vanilla multiplies the cloud deck, the End sky and the sunrise fan by
/// `setShaderColor` / `getCloudColor` factors in a `GL_RGBA8` *display-space*
/// framebuffer, while this pass samples an `Rgba8UnormSrgb` sprite (already
/// linear light) and writes an sRGB target. Scaling linear light by the raw
/// byte factor therefore brightens the result: the midnight deck's `0.07`
/// writes byte `74` instead of vanilla's `18`. The shader decodes those
/// three lanes once (`display_tint_to_linear`) so the product lands back on
/// the byte-space result, and leaves precipitation's light-map tint (already
/// linear) untouched.
#[test]
fn display_space_tints_are_decoded_before_scaling_linear_sprites() {
    // sRGB OETF, i.e. what the attachment's store does to a linear value.
    let encode = |linear: f32| {
        if linear <= 0.003_130_8 {
            linear * 12.92
        } else {
            1.055 * linear.powf(1.0 / 2.4) - 0.055
        }
    };
    let decode = megu_client_mesh::color::srgb_to_linear;
    // A white cloud texel is linear `1.0`; the deck's midnight tint is
    // `getCloudColor[0.1] · bottomShade[0.7] = 0.07` in display space.
    let tint = 0.07_f32;
    let decoded = encode(1.0 * decode(tint));
    let raw = encode(1.0 * tint);
    assert!(
        (decoded - tint).abs() < 1.5 / 255.0,
        "decoded deck writes byte {}, vanilla writes {}",
        (decoded * 255.0).round(),
        (tint * 255.0).round()
    );
    // The retired path is the failure this test is meant to catch.
    assert!(
        (raw * 255.0).round() >= 70.0,
        "raw byte factor must be visibly brighter, got {}",
        (raw * 255.0).round()
    );

    // The shader applies the decode to exactly the display-space lanes.
    for term in [
        "fn display_tint_to_linear(tint: vec3<f32>) -> vec3<f32>",
        "tint = display_tint_to_linear(tint);",
        "end_sky.rgb * display_scale_to_linear(environment.sky_params.z)",
        "return vec4<f32>(color.rgb * tint, clamp(color.a * opacity, 0.0, 1.0));",
    ] {
        assert!(
            CELESTIAL_WEATHER_WGSL.contains(term),
            "missing display-space decode term {term}"
        );
    }
    // Two lanes decode the per-vertex tint (clouds, sunrise fan), the End
    // sky decodes its uniform factor, and the exit consumes the local.
    assert_eq!(
        CELESTIAL_WEATHER_WGSL
            .matches("display_tint_to_linear")
            .count(),
        3
    );
    assert!(!CELESTIAL_WEATHER_WGSL.contains("color.rgb * input.tint"));
}

#[test]
fn sunrise_sunset_fan_orients_to_east_west_horizon_with_vanilla_tint() {
    let camera = [10.0f32, 70.0, -20.0];
    let mut vertices = [ZERO_VERTEX; TOTAL_VERTEX_COUNT];

    // Dawn (tick 0): fan centre sits on the East (+X) horizon at camera.y,
    // never overhead at the zenith, and carries warm vanilla_sunrise_color RGB.
    let mut dawn_quads = 0;
    write_sunrise_sunset_fan(&mut vertices, &mut dawn_quads, camera, 0, 0.0);
    assert_eq!(dawn_quads, SUNRISE_FAN_SEGMENTS);
    let dawn_center = vertices[0].position;
    assert!((dawn_center[0] - (camera[0] + SUNRISE_FAN_CENTRE_HEIGHT)).abs() < 1e-4);
    assert!((dawn_center[1] - camera[1]).abs() < 1e-4);
    assert!((dawn_center[2] - camera[2]).abs() < 1e-4);
    assert!(vertices[0].tint[0] > 0.7 && vertices[0].tint[2] <= 0.25);
    assert!(vertices[0].data[3] > 0.0);

    // Dusk (tick 12_000): fan centre sits on the West (-X) horizon.
    let mut dusk_quads = 0;
    write_sunrise_sunset_fan(&mut vertices, &mut dusk_quads, camera, 12_000, 0.0);
    assert_eq!(dusk_quads, SUNRISE_FAN_SEGMENTS);
    let dusk_center = vertices[0].position;
    assert!((dusk_center[0] - (camera[0] - SUNRISE_FAN_CENTRE_HEIGHT)).abs() < 1e-4);
    assert!((dusk_center[1] - camera[1]).abs() < 1e-4);

    // Noon and full rain suppress the fan completely.
    let mut noon_quads = 0;
    write_sunrise_sunset_fan(&mut vertices, &mut noon_quads, camera, 6_000, 0.0);
    assert_eq!(noon_quads, 0);
    let mut rain_quads = 0;
    write_sunrise_sunset_fan(&mut vertices, &mut rain_quads, camera, 0, 1.0);
    assert_eq!(rain_quads, 0);
}

#[test]
fn sky_dome_primitives_pin_depth_to_far_plane() {
    for idx in ["0u", "1u", "5u", "6u", "7u", "8u"] {
        assert!(
            CELESTIAL_WEATHER_WGSL.contains(&format!("texture_index == {idx}")),
            "sky-dome depth pin missing texture_index == {idx}"
        );
    }
    assert!(CELESTIAL_WEATHER_WGSL.contains("out.position.z = out.position.w;"));
}
