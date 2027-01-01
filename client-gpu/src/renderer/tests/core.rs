// SPDX-License-Identifier: LGPL-3.0-or-later

use super::super::arena_upload::ArenaDrawRecord;
use super::super::device::no_adapter_message;
use super::super::portal::{PORTAL_RIFT_RIM_GLOW, PORTAL_RIFT_RIM_WIDTH};
use super::super::*;

/// Test hook: parse facts from in-memory JSON without touching the
/// process-wide slot.
fn map_decoration_facts_from_json(text: &str) -> Result<MapDecorationFacts, String> {
    MapDecorationFacts::parse(text)
}

/// The `frame.meta.json` sidecar is a cross-language contract, so it is
/// proven without a GPU.
///
/// `tools/pixel_parity.py` refuses a frame whose sidecar is missing a
/// provenance field, so every required key must be present, the preset
/// must be the machine name the comparator classifies on, and an adapter
/// string with quotes/backslashes must stay valid JSON.
#[test]
fn capture_frame_meta_json_carries_every_required_field() {
    let rgba = [7u8; 16];
    let meta = CaptureFrameMeta {
        width: 2,
        height: 2,
        preset: VisualStylePreset::Vanilla,
        render_scale_percent: 100,
        sample_count: 1,
        adapter: "test \"adapter\"\\path".to_string(),
        backend: "Vulkan".to_string(),
        driver: "driver".to_string(),
        driver_info: "info".to_string(),
        vendor_id: 0x10de,
        device_id: 0x1234,
        shader_f16: false,
        subgroup_ops: false,
        world_time_ticks: 6_000,
        camera: Camera::default().with_vanilla_clip_planes(),
        gui_sprite_atlas_bound: true,
        item_icon_atlas_bound: true,
        ui_sprite_quads: 3,
        ui_item_icon_quads: 2,
        ui_textured_quads: 5,
        ui_solid_quads: 11,
        rgba_sha256: megu_core::crypto::sha256_hex(&rgba),
    };
    let json = meta.to_json("01_vanilla_gui.png");
    assert!(
        json.starts_with("{\"schema\":\"megu-pixel-parity-frame/2\""),
        "sidecar schema drifted: {json}"
    );
    for key in [
        "schema",
        "frame",
        "width",
        "height",
        "preset",
        "adapter",
        "shader_f16",
        "subgroup_ops",
        "render_scale_percent",
        "rgba_sha256",
        "gui_sprite_atlas_bound",
        "item_icon_atlas_bound",
        "ui_sprite_quads",
        "ui_item_icon_quads",
        "ui_textured_quads",
        "ui_solid_quads",
    ] {
        assert!(
            json.contains(&format!("\"{key}\":")),
            "sidecar is missing {key}: {json}"
        );
    }
    assert!(json.contains("\"frame\":\"01_vanilla_gui.png\""), "{json}");
    assert!(json.contains("\"preset\":\"Vanilla\""), "{json}");
    assert!(json.contains("\"world_time_ticks\":6000"), "{json}");
    // The UI provenance block must carry this frame's own numbers: a
    // hardcoded `true`/`0` here would let an untextured GUI frame claim
    // textured evidence, which is exactly what `tools/pixel_parity.py`
    // rejects.
    assert!(
        json.contains(
            "\"gui_sprite_atlas_bound\":true,\"item_icon_atlas_bound\":true,\
                       \"ui_sprite_quads\":3,\"ui_item_icon_quads\":2,\
                       \"ui_textured_quads\":5,\"ui_solid_quads\":11"
        ),
        "the UI provenance block drifted from the captured frame: {json}"
    );
    assert!(
        json.contains(&format!("\"far\":{:.6}", meta.camera.far)),
        "the resolved clip planes must travel with the frame: {json}"
    );
    assert!(
        json.contains("\"adapter\":\"test \\\"adapter\\\"\\\\path\""),
        "adapter names with JSON metacharacters must stay escaped: {json}"
    );
    assert!(json.ends_with('}'), "sidecar must close its object: {json}");
}

/// `LightTexture.updateLightTexture` folds `ClientLevel.getSkyDarken` with
/// the live rain **and** thunder levels, and a non-zero
/// `getSkyFlashTime()` replaces the sky term outright. Both weather facts
/// are published by `set_world_env_frame`; this pins that they reach the
/// light-map parameter block instead of the retired hardcoded `0.0` /
/// `false`. Fails on that architecture: a thunderstorm and a drizzle
/// produced the same texels, and a strike never flashed.
#[test]
fn light_texture_params_carry_the_live_thunder_and_sky_flash() {
    let clear = LightTextureEnv::default();
    let rain = LightTextureEnv {
        rain_level: 1.0,
        ..clear
    };
    let storm = LightTextureEnv {
        rain_level: 1.0,
        thunder_level: 1.0,
        ..clear
    };
    let clear_params = clear.params();
    let rain_params = rain.params();
    let storm_params = storm.params();
    assert!(
        storm_params.sky_darken < rain_params.sky_darken,
        "thunder must darken past rain: {} vs {}",
        storm_params.sky_darken,
        rain_params.sky_darken,
    );
    // The lane is a pass-through of `getThunderLevel`, not a re-derivation:
    // the same trio the kernel's `vanilla_sky_darken` owns, bit for bit.
    assert_eq!(
        storm_params.sky_darken.to_bits(),
        crate::lightmap::vanilla_sky_darken(clear.world_time_ticks, 1.0, 1.0).to_bits(),
    );
    assert_eq!(
        clear_params.sky_darken.to_bits(),
        crate::lightmap::vanilla_sky_darken(clear.world_time_ticks, 0.0, 0.0).to_bits(),
    );
    assert!(!clear_params.sky_flash && !rain_params.sky_flash);

    // `getSkyFlashTime() > 0` is the flash gate, sampled as a boolean.
    let flash = LightTextureEnv {
        rain_level: 1.0,
        thunder_level: 1.0,
        sky_flash_ticks: 3,
        ..clear
    }
    .params();
    assert!(
        flash.sky_flash,
        "a running flash tick counter must reach the table",
    );
    assert_eq!(
        flash.sky_darken.to_bits(),
        storm_params.sky_darken.to_bits(),
        "the flash rides its own lane",
    );
    assert_ne!(
        crate::lightmap::lightmap_rgb(&flash, 0, 15),
        crate::lightmap::lightmap_rgb(&storm_params, 0, 15),
        "a strike must actually brighten the sky texels",
    );
}

/// The camera-relative terrain decode must keep sub-millimeter world
/// precision at vanilla's far coordinates: `world_rel` is rebuilt from
/// an exact i32 section origin minus the camera's integer anchor, and
/// `view_proj_rel = view_proj * T(camera_pos)` must satisfy the same
/// clip transform the absolute path produced — without ever forming
/// `world` in f32 (where X/Z = 1e6 quantizes to 0.0625 blocks and
/// jittered every vertex differently).
#[test]
fn camera_relative_terrain_decode_is_sub_millimeter_at_far_coords() {
    // Eye ~1 000 000 blocks out on every axis with a sub-block
    // fraction — the case the absolute f32 path could not represent.
    let camera_pos = [1_000_000.4, 64.5, -999_999.75];
    let (anchor, frac) = camera_anchor_frac(camera_pos);
    assert_eq!(anchor, [1_000_000, 64, -1_000_000]);
    for axis in 0..3 {
        // `anchor + frac` rebuilds the eye; both halves stay exact.
        assert!((0.0..1.0).contains(&frac[axis]));
        assert!(
            (anchor[axis] as f32 + frac[axis] - camera_pos[axis]).abs() < 0.001,
            "axis {axis} anchor+frac drifted from the eye"
        );
    }

    // A section origin 16 blocks east of the anchor and a vertex near
    // its far corner: `origin_i - anchor` is an exact small i32
    // difference, so the f32 widen never sees an absolute coordinate.
    let origin_i = [1_000_016, 80, -1_000_000];
    let local = [8.0f32, 4.0, 12.0];
    let world_rel = [
        (origin_i[0] - anchor[0]) as f32 + local[0] - frac[0],
        (origin_i[1] - anchor[1]) as f32 + local[1] - frac[1],
        (origin_i[2] - anchor[2]) as f32 + local[2] - frac[2],
    ];
    // f64 ground truth for `world - camera_pos` — the decode must land
    // within a millimeter of it.
    let truth = [
        f64::from(origin_i[0]) + f64::from(local[0]) - f64::from(camera_pos[0]),
        f64::from(origin_i[1]) + f64::from(local[1]) - f64::from(camera_pos[1]),
        f64::from(origin_i[2]) + f64::from(local[2]) - f64::from(camera_pos[2]),
    ];
    for axis in 0..3 {
        assert!(
            (f64::from(world_rel[axis]) - truth[axis]).abs() < 0.001,
            "axis {axis}: world_rel={} truth={}",
            world_rel[axis],
            truth[axis]
        );
    }

    // The algebraic identity the WGSL relies on:
    // `(view_proj * T(cam)) * world_rel == view_proj * (world_rel + cam)`.
    // A wrong axis order or sign would show up as an O(1e6) clip error.
    let view_proj = Camera::default().view_projection(16.0 / 9.0);
    let rel_clip = crate::mat4_mul_vec4(
        &mat4_translate(&view_proj, camera_pos),
        [world_rel[0], world_rel[1], world_rel[2], 1.0],
    );
    let shifted = [
        world_rel[0] + camera_pos[0],
        world_rel[1] + camera_pos[1],
        world_rel[2] + camera_pos[2],
        1.0,
    ];
    let abs_clip = crate::mat4_mul_vec4(&view_proj, shifted);
    for component in 0..4 {
        assert!(
            (rel_clip[component] - abs_clip[component]).abs() < 0.5,
            "clip[{component}] rel={} abs={}",
            rel_clip[component],
            abs_clip[component]
        );
    }
}

/// `TERRAIN_SHEET` particles draw from the blocks atlas, so the instanced
/// ring hands the terrain records to the leading (block-atlas) draw range
/// and leaves the order inside each run alone.
#[test]
fn terrain_sheet_instances_lead_the_billboard_ring() {
    let instance = |x: f32| ParticleInstance {
        center: [x, 0.0, 0.0],
        ..ParticleInstance::default()
    };
    let mut instances = vec![instance(0.0), instance(1.0), instance(2.0), instance(3.0)];
    let flags = [false, true, false, true];
    assert_eq!(partition_terrain_instances(&mut instances, &flags), 2);
    let centers: Vec<f32> = instances.iter().map(|i| i.center[0]).collect();
    assert_eq!(centers, vec![1.0, 3.0, 0.0, 2.0]);
    // An all-particle frame and an all-terrain frame are left untouched.
    let mut plain = vec![instance(0.0), instance(1.0)];
    assert_eq!(partition_terrain_instances(&mut plain, &[false, false]), 0);
    assert_eq!(plain[0].center[0], 0.0);
    let mut debris = vec![instance(0.0), instance(1.0)];
    assert_eq!(partition_terrain_instances(&mut debris, &[true, true]), 2);
    assert_eq!(debris[0].center[0], 0.0);
}

/// A `block` quad is the vanilla `TerrainParticle` render type; every
/// other staged quad samples the particle sheet.
#[test]
fn block_quads_are_the_terrain_sheet() {
    use megu_client_mesh::ber_instancing::{VanillaParticleKind, VanillaParticleQuad};
    let quad = |kind| VanillaParticleQuad {
        kind,
        positions: [[0.0; 3]; 4],
        uv: [[0.0; 2]; 4],
        color: [1.0; 4],
    };
    for kind in [
        VanillaParticleKind::Block,
        VanillaParticleKind::BlockMarker,
        VanillaParticleKind::DustPillar,
        VanillaParticleKind::Item,
        VanillaParticleKind::ItemSlime,
        VanillaParticleKind::ItemCobweb,
        VanillaParticleKind::ItemSnowball,
    ] {
        assert!(quad(kind).is_terrain_sheet(), "{kind:?}");
    }
    for kind in [
        VanillaParticleKind::Dust,
        VanillaParticleKind::Flame,
        VanillaParticleKind::PotionSwirl,
    ] {
        assert!(!quad(kind).is_terrain_sheet(), "{kind:?}");
    }
}

#[test]
fn resident_visual_atlases_use_srgb_with_nearest_sampling() {
    let sampler = pixel_art_sampler(wgpu::AddressMode::ClampToEdge);
    assert_eq!(sampler.mag_filter, wgpu::FilterMode::Nearest);
    assert_eq!(sampler.min_filter, wgpu::FilterMode::Nearest);
    assert_eq!(sampler.mipmap_filter, wgpu::MipmapFilterMode::Nearest);

    let Ok(ctx) = request_gpu_device(RenderBackendPreference::Auto, None, None) else {
        crate::renderer::skip_without_gpu("atlas format test: no wgpu adapter");
        return;
    };
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    let (entities, particles) = crate::vanilla_jar::load_visual_atlases_from_paths(None, &[]);
    renderer.upload_entity_texture_atlas(&entities);
    renderer.upload_particle_texture_atlas(&particles);
    for (texture, size) in [
        (
            &renderer.entity_atlas_texture,
            (entities.width, entities.height),
        ),
        (
            &renderer.particle_atlas_texture,
            (particles.width, particles.height),
        ),
    ] {
        assert_eq!((texture.width(), texture.height()), size);
        assert_eq!(texture.format(), wgpu::TextureFormat::Rgba8UnormSrgb);
    }
}

#[test]
fn water_streams_keep_biome_colors_on_upload_and_resort() {
    let attributes = 1 | (15 << 9) | (3 << 13) | (1 << 15);
    let quad = |tint| {
        [PackedVertex {
            attributes,
            tint,
            ..PackedVertex::default()
        }; 4]
    };
    let mut packed = Vec::from(quad(0x3f76e4));
    packed.extend(quad(0x617b64));
    let loaded = section_geometry(&packed, &[0, 1], [0.0; 3], FluidSurface::Stylised);
    assert_eq!(loaded.water[0].tint, 0x3f76e4);
    assert_eq!(loaded.water[4].tint, 0x617b64);

    let reordered =
        reorder_tail_streams(&packed, &[0, 1], &[1, 0], [0.0; 3], FluidSurface::Stylised)
            .unwrap();
    assert_eq!(reordered.water[0].tint, 0x617b64);
    assert_eq!(reordered.water[4].tint, 0x3f76e4);
}

#[test]
fn map_composition_rotates_player_arrow_and_clips_edge_markers() {
    let mut map = HudMap {
        id: 1,
        scale: 0,
        locked: false,
        pixels: vec![[37, 111, 173, 255]; MAP_EDGE * MAP_EDGE].into(),
        icons: vec![HudMapIcon {
            kind: 0,
            x: 0,
            z: 0,
            direction: 0,
            label: None,
        }],
    };
    let north = compose_map_pixels(&map, None);
    let at = |x, y| y * MAP_EDGE + x;
    assert_eq!(north[at(63, 60)], [252, 251, 233, 255]);
    assert_eq!(north[at(67, 63)], [37, 111, 173, 255]);
    map.icons[0].direction = 4;
    map.icons.push(HudMapIcon {
        kind: 2,
        x: -128,
        z: -128,
        direction: 0,
        label: None,
    });
    let east = compose_map_pixels(&map, None);
    assert_eq!(east[at(67, 63)], [252, 251, 233, 255]);
    assert_eq!(east[at(63, 60)], [37, 111, 173, 255]);
    assert_eq!(east[at(0, 0)], [171, 33, 24, 255]);
    assert_eq!(east[at(127, 0)], [37, 111, 173, 255]);
}

/// Minimal provenance-valid `vanilla_world_facts_1211.json` with 35
/// synthetic rows — proves the table is index-driven data, not a
/// hand-typed literal.
fn world_facts_fixture() -> String {
    let rows: Vec<String> = (0..35)
        .map(|i| {
            format!(
                "{{\"constant\":\"C{i}\",\"id\":\"minecraft:d{i}\",\"sprite\":\"spr{i}\",\
                 \"exploration_map_element\":false,\"map_color\":-1,\
                 \"show_on_item_frame\":{},\"track_count\":true}}",
                i % 3 == 0
            )
        })
        .collect();
    format!(
        "{{\"format\":1,\"minecraft\":\"1.21.1\",\
         \"generated_by\":\"tools/vanilla_world_facts.py\",\"extractor_version\":1,\
         \"jar_sha1\":\"30c73b1c5da787909b2f73340419fdf13b9def88\",\
         \"map_decorations\":[{}]}}",
        rows.join(",")
    )
}

#[test]
fn map_decoration_facts_parse_registry_order_and_flags() {
    let facts = map_decoration_facts_from_json(&world_facts_fixture()).unwrap();
    assert_eq!(facts.len(), 35);
    // Index-driven lookup: kind N resolves to the Nth row's sprite,
    // whatever the names are — no literal table can produce this.
    assert_eq!(facts.sprite(0), Some("spr0"));
    assert_eq!(facts.sprite(17), Some("spr17"));
    assert_eq!(facts.sprite(34), Some("spr34"));
    assert_eq!(facts.sprite(35), None);
    assert_eq!(facts.sprite(-1), None);
    assert_eq!(facts.get(3).unwrap().id, "minecraft:d3");
    // Fixture marks every third kind as frame-visible.
    assert!(facts.show_on_item_frame(0));
    assert!(!facts.show_on_item_frame(1));
    assert_eq!(facts.frame_visible_kinds().len(), 12);
    assert!(facts.frame_visible_kinds().contains(&33));
}

/// The production table must come from the generated artifact, not a
/// hardcoded list: sprite ids and `show_on_item_frame` flags are pinned
/// against `assets/vanilla_world_facts_1211.json` (a local generator
/// output — absent checkouts skip, like the graphics-facts test).
#[test]
fn map_decoration_facts_come_from_world_facts_artifact() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../assets/vanilla_world_facts_1211.json");
    let Ok(text) = std::fs::read_to_string(&path) else {
        eprintln!(
            "skipped: {} is a local generator output (run \
             tools/vanilla_world_facts.py --write)",
            path.display()
        );
        return;
    };
    let facts = map_decoration_facts_from_json(&text).unwrap();
    assert_eq!(facts.len(), 35);
    // Registry order pins the wire `kind` ordinal.
    assert_eq!(facts.sprite(0), Some("player"));
    assert_eq!(facts.sprite(1), Some("frame"));
    assert_eq!(facts.sprite(6), Some("player_off_map"));
    assert_eq!(facts.sprite(34), Some("trial_chambers"));
    assert_eq!(facts.get(6).unwrap().id, "minecraft:player_off_map");
    // `MapDecorationTypes` flags: markers/players stay off frames,
    // `frame` and the structure/banner markers render on them.
    assert!(!facts.show_on_item_frame(6));
    assert!(facts.show_on_item_frame(1));
    assert!(facts.show_on_item_frame(8));
}

#[test]
fn item_frame_map_filters_show_on_item_frame_false_markers() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../assets/vanilla_world_facts_1211.json");
    let facts = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| map_decoration_facts_from_json(&text).ok())
        .unwrap_or_else(|| {
            map_decoration_facts_from_json(&world_facts_fixture()).expect("fixture parses")
        });
    // `fic$a.a` offset 225: `!frame_only || renderOnFrame()`.
    assert!(!map_decoration_renders(true, false));
    assert!(map_decoration_renders(true, true));
    assert!(map_decoration_renders(false, false));
    // With the real artifact `player_off_map` (kind 6) is filtered out
    // of the item-frame/cartography set while `frame` (kind 1) stays.
    if facts.sprite(6) == Some("player_off_map") {
        let visible = facts.frame_visible_kinds();
        assert!(!visible.contains(&6));
        assert!(visible.contains(&1));
        assert!(visible.contains(&8));
    }
}

#[test]
fn held_map_parchment_bounds_and_decoration_depth_match_bytecode() {
    // `gev.a(fbi,gez,int,cuq)` parchment quad: [-7, 135] on both axes.
    assert_eq!(HELD_MAP_PARCHMENT_MIN, -7.0);
    assert_eq!(HELD_MAP_PARCHMENT_MAX, 135.0);
    let xs: Vec<f32> = HELD_MAP_PARCHMENT_VERTS.iter().map(|v| v.0).collect();
    let ys: Vec<f32> = HELD_MAP_PARCHMENT_VERTS.iter().map(|v| v.1).collect();
    assert_eq!(xs.iter().fold(f32::INFINITY, |a, &b| a.min(b)), -7.0);
    assert_eq!(xs.iter().fold(f32::NEG_INFINITY, |a, &b| a.max(b)), 135.0);
    assert_eq!(ys.iter().fold(f32::INFINITY, |a, &b| a.min(b)), -7.0);
    assert_eq!(ys.iter().fold(f32::NEG_INFINITY, |a, &b| a.max(b)), 135.0);
    // UVs cover the full texture exactly once, in emission order.
    let uvs: Vec<(f32, f32)> = HELD_MAP_PARCHMENT_VERTS
        .iter()
        .map(|v| (v.3, v.4))
        .collect();
    assert_eq!(uvs, vec![(0.0, 1.0), (1.0, 1.0), (1.0, 0.0), (0.0, 0.0)]);
    // `fic$a.a`: map surface at z=-0.01; decorations step -0.001 per
    // *rendered* index starting at 0.
    assert_eq!(MAP_SURFACE_Z, -0.01);
    assert_eq!(MAP_DECORATION_Z_STEP, -0.001);
    assert_eq!(map_decoration_depth(0), 0.0);
    assert_eq!(map_decoration_depth(1), -0.001);
    assert_eq!(map_decoration_depth(7), -0.007);
    // Decoration pose: rot * 22.5° about Z, translate to map-pixel
    // centre, scale (4,4,3), nudge (-0.125, 0.125, 0).
    let pose = map_decoration_pose(-128, 0, 4);
    assert_eq!(pose[0], MapPoseOp::PushPose);
    assert_eq!(
        pose[1],
        MapPoseOp::Translate(0.0, 64.0, -0.02),
        "x=-128 -> -128/2+64 = 0"
    );
    assert_eq!(pose[2], MapPoseOp::RotateZ(90.0));
    assert_eq!(pose[3], MapPoseOp::Scale(4.0, 4.0, 3.0));
    assert_eq!(pose[4], MapPoseOp::Translate(-0.125, 0.125, 0.0));
    assert_eq!(pose[5], MapPoseOp::PopPose);
}

#[test]
fn held_map_and_item_frame_pose_ports_match_bytecode() {
    // `gev.a(fbi,gez,int,cuq)` fixed tail: YP180 → ZP180 → 0.38³ →
    // (-0.5,-0.5,0) → (1/128)³.
    assert_eq!(
        held_map_item_pose(),
        [
            MapPoseOp::RotateY(180.0),
            MapPoseOp::RotateZ(180.0),
            MapPoseOp::Scale(0.38, 0.38, 0.38),
            MapPoseOp::Translate(-0.5, -0.5, 0.0),
            MapPoseOp::Scale(0.0078125, 0.0078125, 0.0078125),
        ]
    );
    // `calculateMapTilt`: clamp(1.1 - p/45) → -cos(f·π)/2 + 0.5.
    assert!((held_map_tilt(0.0) - 1.0).abs() < 1e-6);
    assert!((held_map_tilt(27.0) - 0.5).abs() < 1e-6);
    assert!((held_map_tilt(90.0)).abs() < 1e-6);
    // One-handed: sign flips with the arm; map tail ends with the
    // shared item pose inside one push/pop pair.
    let right = one_handed_map_pose(true, 0.0, 0.0);
    let left = one_handed_map_pose(false, 0.0, 0.0);
    assert_eq!(right[0], MapPoseOp::Translate(0.125, -0.125, 0.0));
    assert_eq!(left[0], MapPoseOp::Translate(-0.125, -0.125, 0.0));
    assert_eq!(*right.last().unwrap(), MapPoseOp::PopPose);
    assert!(right
        .windows(5)
        .any(|w| w == held_map_item_pose().as_slice()));
    // Two-handed: ends scale(2,2,2) → item pose.
    let two = two_handed_map_pose(0.0, 0.0, 0.0);
    assert!(two.windows(5).any(|w| w == held_map_item_pose().as_slice()));
    // Item frame: invisible lifts the canvas to z=0.5, map-carrying
    // frames quantize yaw to (rot % 4) * 2 then add the canvas chain.
    let frame = item_frame_map_pose(false, 0, true);
    assert_eq!(frame[0], MapPoseOp::Translate(0.0, 0.0, 0.4375));
    assert_eq!(frame[1], MapPoseOp::RotateZ(0.0));
    assert!(frame.contains(&MapPoseOp::RotateZ(180.0)));
    assert!(frame.contains(&MapPoseOp::Translate(-64.0, -64.0, 0.0)));
    assert!(frame.contains(&MapPoseOp::Translate(0.0, 0.0, -1.0)));
    let odd = item_frame_map_pose(true, 5, true);
    assert_eq!(odd[0], MapPoseOp::Translate(0.0, 0.0, 0.5));
    assert_eq!(odd[1], MapPoseOp::RotateZ(90.0), "(5 % 4) * 2 * 45");
    let plain = item_frame_map_pose(false, 5, false);
    assert_eq!(plain[1], MapPoseOp::RotateZ(225.0));
    assert!(!plain.contains(&MapPoseOp::RotateZ(180.0)));
    // Glow frames force 15728850; normal frames keep packed light.
    assert_eq!(item_frame_map_light(true, 0x123456), 15_728_850);
    assert_eq!(item_frame_map_light(false, 0x123456), 0x123456);
    // Label caption (`fic$a.a` offsets 597–717):
    // scale = clamp(25 / width, 0, 6/9); translate centres the text
    // under the decoration at z=-0.025, then lifts it -0.1.
    assert_eq!(
        map_decoration_label_scale(25.0),
        MAP_DECORATION_LABEL_SCALE_MAX
    );
    assert_eq!(map_decoration_label_scale(50.0), 0.5);
    assert_eq!(map_decoration_label_scale(1000.0), 0.025);
    let label = map_decoration_label_pose(0, 0, 50.0);
    assert_eq!(label[0], MapPoseOp::PushPose);
    assert_eq!(label[1], MapPoseOp::Translate(51.5, 68.0, -0.025));
    assert_eq!(label[2], MapPoseOp::Scale(0.5, 0.5, 1.0));
    assert_eq!(label[3], MapPoseOp::Translate(0.0, 0.0, -0.1));
    assert_eq!(label[4], MapPoseOp::PopPose);
}

#[test]
fn held_map_overlay_blits_rgba_only_inside_viewport() {
    let pref = RenderBackendPreference::Auto;
    if probe_adapters(pref).is_empty() {
        crate::renderer::skip_without_gpu("held map GPU readback: no Vulkan/DX12 adapter");
        return;
    }
    let ctx = request_gpu_device(pref, None, None).unwrap();
    eprintln!(
        "held map GPU readback adapter: {:?} {}",
        ctx.report.backend, ctx.report.name
    );
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    let camera = Camera::default();
    let map = Arc::new(HudMap {
        id: 1,
        scale: 0,
        locked: false,
        pixels: vec![[37, 111, 173, 255]; MAP_EDGE * MAP_EDGE].into(),
        icons: Vec::new(),
    });
    let base = renderer
        .render_offscreen_rgba(96, 96, &camera, None)
        .unwrap();
    renderer.set_held_map_overlay(Some((&map, UiRect::new(48, 48, 32, 32))), None);
    let result = renderer
        .render_offscreen_rgba(96, 96, &camera, None)
        .unwrap();
    let inside = (60 * 96 + 60) * 4;
    let outside = (60 * 96 + 84) * 4;
    assert_ne!(&base[inside..inside + 4], &result[inside..inside + 4]);
    assert_eq!(&result[inside..inside + 4], &[37, 111, 173, 255]);
    assert_eq!(&result[outside..outside + 4], &base[outside..outside + 4]);
    renderer.set_held_map_overlay(None, None);
    let hidden = renderer
        .render_offscreen_rgba(96, 96, &camera, None)
        .unwrap();
    assert_eq!(&hidden[inside..inside + 4], &base[inside..inside + 4]);
}

#[test]
fn offscreen_frames_reuse_color_target_and_readback_capacity() {
    let ctx = match request_gpu_device(RenderBackendPreference::Auto, None, None) {
        Ok(ctx) => ctx,
        Err(RendererError::NoAdapter(msg)) => {
            crate::renderer::skip_without_gpu(format!(
                "offscreen resource reuse: no wgpu adapter ({msg})"
            ));
            return;
        }
        Err(error) => panic!("unexpected device error: {error}"),
    };
    eprintln!(
        "offscreen resource reuse adapter: {:?} {}",
        ctx.report.backend, ctx.report.name
    );
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    let camera = Camera::default();
    let first = renderer
        .render_offscreen_rgba(63, 17, &camera, None)
        .unwrap();
    let target = renderer.offscreen_target.as_ref().unwrap();
    let texture = target.texture.clone();
    let view = target.view.clone();
    let readback = renderer.offscreen_readback.as_ref().unwrap().clone();

    let mut frame = ComposedFrame {
        subworlds: &mut SubWorldRenderBank::new(),
        lights: &[],
        atmosphere: &BiomeAtmosphereBlender::new(AtmosphereParams::default()),
        chunk_fades: &ChunkFadeTracker::new(),
        ui_rgba: None,
        world_revision: 0,
        world_time_ticks: DEMO_WORLD_TIME_TICKS,
    };
    let composed = renderer
        .render_offscreen_composed_frame(63, 17, &camera, &mut frame)
        .unwrap();
    assert_eq!(composed.len(), 63 * 17 * 4);
    let target = renderer.offscreen_target.as_ref().unwrap();
    assert_eq!(target.texture, texture);
    assert_eq!(target.view, view);
    assert_eq!(renderer.offscreen_readback.as_ref(), Some(&readback));

    // Crossing the row alignment boundary grows the readback buffer.
    let wide = renderer
        .render_offscreen_rgba(65, 17, &camera, None)
        .unwrap();
    assert_eq!(wide.len(), 65 * 17 * 4);
    let wide_texture = renderer.offscreen_target.as_ref().unwrap().texture.clone();
    let wide_readback = renderer.offscreen_readback.as_ref().unwrap().clone();
    assert_ne!(wide_texture, texture);
    assert!(wide_readback.size() > readback.size());

    let shrunk = renderer
        .render_offscreen_rgba(63, 17, &camera, None)
        .unwrap();
    let target = renderer.offscreen_target.as_ref().unwrap();
    assert_ne!(target.texture, wide_texture);
    assert_eq!((target.texture.width(), target.texture.height()), (63, 17));
    assert_eq!(renderer.offscreen_readback.as_ref(), Some(&wide_readback));
    assert_eq!(shrunk, first);
}

#[test]
fn smooth_lighting_changes_staged_vertex_ao_bits() {
    let vertices = [PackedVertex {
        attributes: (1 << 20) | (1 << 25),
        ..PackedVertex::default()
    }; 4];
    let mut smooth = Vec::new();
    let mut flat = Vec::new();
    stage_compact_verts_with_smooth_lighting(&mut smooth, &vertices, true);
    stage_compact_verts_with_smooth_lighting(&mut flat, &vertices, false);
    assert_ne!(
        smooth, flat,
        "flat lighting must clear per-vertex AO shading"
    );
}

/// The fallback policy's failure surface: when hardware enumeration
/// AND the software-fallback retry both fail, `NoAdapter` names both
/// errors and tells the user what would fix it.
#[test]
fn no_adapter_message_reports_both_attempts_and_a_fix() {
    let msg = no_adapter_message(
        wgpu::Backends::VULKAN | wgpu::Backends::DX12,
        &"no hardware adapter".to_string(),
        &"no software rasterizer".to_string(),
    );
    assert!(msg.contains("no hardware adapter"), "{msg}");
    assert!(msg.contains("no software rasterizer"), "{msg}");
    assert!(msg.contains("Vulkan/DX12/Metal"), "{msg}");
    assert!(msg.contains("software rasterizer"), "{msg}");
}

/// `set_lighting_comfort_flags`/`prepare_shadow` write their toggles
/// through `apply_lighting_feature_flags`: the exact packed bit
/// pattern lands in `ShadowUniforms::camera_forward.w` while `.xyz`
/// (the real view vector every WGSL pass reads) stays untouched, and
/// the default `0.0` means neither invented term runs.
#[test]
fn lighting_comfort_flags_write_packed_bits_into_camera_forward_w() {
    let mut uniforms = build_shadow_uniforms_celestial(
        ShadowCamera::default(),
        BuiltinShadowQuality::High.config(),
        6000,
        0,
        EclipseMode::None,
    );
    assert_eq!(uniforms.camera_forward[3], 0.0);
    let forward_xyz = uniforms.camera_forward[..3].to_vec();
    for (comfort, bounce, expected) in [
        (false, false, 0.0),
        (true, false, 1.0),
        (false, true, 2.0),
        (true, true, 3.0),
    ] {
        apply_lighting_feature_flags(&mut uniforms, comfort, bounce);
        assert_eq!(
            uniforms.camera_forward[3], expected,
            "comfort {comfort} bounce {bounce}"
        );
        assert_eq!(uniforms.camera_forward[..3], forward_xyz);
        assert_eq!(
            uniforms.camera_forward[3],
            pack_lighting_feature_flags(comfort, bounce)
        );
    }
}

/// Only CPU-class adapters trigger the software-fallback warning;
/// real hardware classes stay silent.
#[test]
fn software_fallback_detection_is_cpu_only() {
    assert!(adapter_is_software_fallback(wgpu::DeviceType::Cpu));
    for device_type in [
        wgpu::DeviceType::DiscreteGpu,
        wgpu::DeviceType::IntegratedGpu,
        wgpu::DeviceType::VirtualGpu,
        wgpu::DeviceType::Other,
    ] {
        assert!(
            !adapter_is_software_fallback(device_type),
            "{device_type:?}"
        );
    }
}

/// The hybrid-cloud WGSL branch (MAT_FLAG_CLOUD) must parse and
/// validate under naga in both the f32 baseline and the f16 splice,
/// and the CPU flag byte must match the shader constant without
/// colliding with the vertex ABI.
#[test]
fn hybrid_cloud_wgsl_parses_and_validates_with_mat_flag_cloud() {
    use crate::subworld_render::{lit_wgsl_f16, COMPOSITE_LIT_WGSL, MAT_FLAG_CLOUD};
    use wgpu::naga::{
        front::wgsl,
        valid::{Capabilities, ValidationFlags, Validator},
    };
    for (name, source) in [
        ("COMPOSITE_LIT_WGSL", COMPOSITE_LIT_WGSL.to_string()),
        ("lit_wgsl_f16", lit_wgsl_f16()),
    ] {
        let module = wgsl::parse_str(&source)
            .unwrap_or_else(|err| panic!("{name}: {}", err.emit_to_string(&source)));
        Validator::new(ValidationFlags::all(), Capabilities::all())
            .validate(&module)
            .unwrap_or_else(|err| panic!("{name}: {}", err.emit_to_string(&source)));
    }
    // The CPU-side flag byte is the shader's MAT_FLAG_CLOUD_BIT and
    // the only claimed bit of the material-flags byte.
    assert_eq!(MAT_FLAG_CLOUD, 0x01);
    assert!(COMPOSITE_LIT_WGSL.contains("const MAT_FLAG_CLOUD_BIT: u32 = 1u;"));
    assert_eq!(std::mem::size_of::<TerrainVertex>(), 32);
    // Every cloud deck id is reserved and recognised by the family
    // predicate; ordinary entity sub-worlds are not.
    for (i, id) in [
        crate::live_session::CLOUD_SUBWORLD_ID,
        crate::live_session::CLOUD_SUBWORLD_ID_ALTO,
        crate::live_session::CLOUD_SUBWORLD_ID_CIRRUS,
    ]
    .iter()
    .enumerate()
    {
        assert!(is_cloud_subworld_id(*id), "deck {i} id must be a cloud id");
    }
    assert!(!is_cloud_subworld_id(1));
    assert!(!is_cloud_subworld_id(u64::MAX - 3));
}

/// H5: [`emitted_section_count`] yields the same unique-section count
/// as the original per-record `HashSet` insert loop — including the
/// culled-verdict skip — while the retained set is `.clear()`ed and
/// reused, so a second identical region performs zero allocations.
/// The only heap target inside the function is that retained set, so
/// an unchanged bucket capacity across an identical-output re-run is
/// a bit-exact zero-allocation proof (a `HashSet` never relinquishes
/// buckets without growing).
#[test]
fn region_order_retains_capacity_and_stable_distance_ties() {
    let origins: Vec<_> = (-8..8)
        .flat_map(|x| (-8..8).map(move |z| [x * 8, 0, z * 8]))
        .collect();
    let mut order = Vec::new();
    let mut expected = origins.clone();
    let camera = [0.0, 32.0, 0.0];
    sort_regions_front_to_back(&mut expected, camera);
    order_regions(&mut order, origins.iter().copied(), camera);
    assert!(order.iter().map(|&(_, origin)| origin).eq(expected));
    let initial_buffer = order.as_ptr();
    let initial_capacity = order.capacity();

    let moved_camera = [128.0, 32.0, 128.0];
    let mut expected = origins.clone();
    sort_regions_front_to_back(&mut expected, moved_camera);
    order_regions(&mut order, origins.into_iter(), moved_camera);
    assert_eq!(order.as_ptr(), initial_buffer);
    assert_eq!(order.capacity(), initial_capacity);
    assert!(order.iter().map(|&(_, origin)| origin).eq(expected));
}

#[test]
fn emitted_section_count_reuses_scratch_set_across_frames() {
    let camera = [8.0, 40.0, 8.0];
    // One section reaching two buckets, one reaching only bucket 0,
    // one fully culled — mirrors a region's merged-record shape.
    let shared = SectionCoord(1, 2, -1);
    let single = SectionCoord(0, 2, 0);
    let culled = SectionCoord(-3, 2, 4);
    let mut bucket_records: [Vec<ArenaDrawRecord>; DIRECTION_BUCKETS] =
        std::array::from_fn(|_| Vec::new());
    bucket_records[0].push(ArenaDrawRecord {
        coord: shared,
        start: 0,
        end: 6,
        quad8b_start: 0,
        quad8b_end: 0,
    });
    bucket_records[0].push(ArenaDrawRecord {
        coord: single,
        start: 6,
        end: 12,
        quad8b_start: 0,
        quad8b_end: 0,
    });
    bucket_records[0].push(ArenaDrawRecord {
        coord: culled,
        start: 12,
        end: 18,
        quad8b_start: 0,
        quad8b_end: 0,
    });
    bucket_records[1].push(ArenaDrawRecord {
        coord: shared,
        start: 6,
        end: 12,
        quad8b_start: 0,
        quad8b_end: 0,
    });
    bucket_records[3].push(ArenaDrawRecord {
        coord: culled,
        start: 18,
        end: 24,
        quad8b_start: 0,
        quad8b_end: 0,
    });

    let mut verdicts = CullVerdicts::default();
    verdicts.index_of.insert(culled, 0);
    verdicts.bits = vec![1];
    verdicts.len = 1;

    // Scalar replay of the pre-fix per-record dedup.
    let empty_meta = CoordMap::default();
    let mut reference = HashSet::new();
    for (bucket, records) in bucket_records.iter().enumerate() {
        for record in records {
            let coord = &record.coord;
            if verdicts.contains(coord) {
                continue;
            }
            if section_draw_mask(*coord, camera, 0) >> bucket & 1 != 0 {
                reference.insert(*coord);
            }
        }
    }

    let mut scratch = CoordSet::default();
    // Frame 1 warms the scratch's capacity (may allocate once).
    let first = emitted_section_count(
        &bucket_records,
        &verdicts,
        camera,
        &empty_meta,
        &mut scratch,
    );
    assert_eq!(first, reference.len(), "count must match the old loop");
    let capacity = scratch.capacity();
    // Frame 2 reuses it — the capacity must not move at all.
    let second = emitted_section_count(
        &bucket_records,
        &verdicts,
        camera,
        &empty_meta,
        &mut scratch,
    );
    assert_eq!(second, first);
    assert_eq!(scratch.capacity(), capacity, "capacity must persist");
}

/// H6: [`pack_region_indirect_records`] packs identical records/runs
/// through the retained scratch `Vec`s — staged `pending_writes`
/// stay excluded — and a camera-moving second frame allocates zero
/// fresh collections.
#[test]
fn gpu_indirect_region_pack_reuses_scratch_with_zero_allocs() {
    let slot = |offset: u32| ArenaSlot {
        vertex_offset: offset,
        vertex_count: 8,
        bucket_ranges: [(0, 12); DIRECTION_BUCKETS],
        quad8b_offset: 0,
        quad8b_count: 0,
        quad8b_bucket_ranges: [(0, 0); DIRECTION_BUCKETS],
    };
    let mut slots = BTreeMap::new();
    slots.insert(SectionCoord(0, 0, 0), slot(0));
    slots.insert(SectionCoord(2, 0, 0), slot(64));
    slots.insert(SectionCoord(0, 1, 0), slot(128));
    let mut pending: BTreeMap<SectionCoord, (u64, Vec<u8>)> = BTreeMap::new();
    pending.insert(SectionCoord(0, 1, 0), (7, vec![0; 8]));

    let mut slot_scratch: Vec<(SectionCoord, ArenaSlot)> = Vec::new();
    let mut record_coords: Vec<SectionCoord> = Vec::new();
    let mut records: Vec<SectionGpuRecord> = Vec::new();
    let origin = [0, 0, 0];

    // Frame 1 (cold scratch — may allocate) packs two resident
    // slots; the staged section is excluded.
    let first = pack_region_indirect_records(
        origin,
        &slots,
        &pending,
        [8.0, 40.0, 8.0],
        true,
        &mut slot_scratch,
        &mut record_coords,
        &mut records,
    )
    .expect("two resident slots must emit a run");
    let expected_records = 2 * DIRECTION_BUCKETS;
    assert_eq!(first.origin, origin);
    assert_eq!(first.first, 0);
    assert_eq!(
        first.count, expected_records as u32,
        "staged slot must be excluded and each resident slot emits one record per non-empty bucket"
    );
    assert_eq!(records.len(), expected_records);
    // Order-insensitive snapshot: the camera sort may reorder
    // records between frames, so compare sorted 64-byte blobs.
    let rec_blob = |records: &[SectionGpuRecord]| -> Vec<Vec<u8>> {
        let mut blob: Vec<Vec<u8>> = records
            .iter()
            .map(|r| bytemuck::bytes_of(r).to_vec())
            .collect();
        blob.sort();
        blob
    };
    let baseline_records = rec_blob(&records);
    let baseline_coords: std::collections::BTreeSet<SectionCoord> =
        record_coords.iter().copied().collect();

    // Frame 2 with a moved camera (camera-section crossing): the
    // same pack must reuse every scratch. The only heap targets
    // inside the function are these three retained `Vec`s, so
    // unchanged buffers (a `Vec` never reallocates without moving)
    // plus unchanged capacities prove zero heap traffic.
    records.clear();
    record_coords.clear();
    let buffers = (
        slot_scratch.as_ptr(),
        record_coords.as_ptr(),
        records.as_ptr(),
    );
    let capacities = (
        slot_scratch.capacity(),
        record_coords.capacity(),
        records.capacity(),
    );
    let second = pack_region_indirect_records(
        origin,
        &slots,
        &pending,
        [40.0, 40.0, 8.0],
        true,
        &mut slot_scratch,
        &mut record_coords,
        &mut records,
    )
    .expect("run must still emit");
    assert_eq!(
        (
            slot_scratch.as_ptr(),
            record_coords.as_ptr(),
            records.as_ptr(),
        ),
        buffers,
        "reused scratch buffers must not move",
    );
    assert_eq!(
        (
            slot_scratch.capacity(),
            record_coords.capacity(),
            records.capacity(),
        ),
        capacities,
        "reused scratch capacities must persist",
    );
    assert_eq!(second.origin, origin);
    assert_eq!(second.first, 0);
    assert_eq!(second.count, expected_records as u32);
    assert_eq!(
        rec_blob(&records),
        baseline_records,
        "repacked records must be identical"
    );
    assert_eq!(
        record_coords
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>(),
        baseline_coords,
        "repacked coords must be identical",
    );

    // The Morton-disabled branch is deterministic too: appended
    // coords stay in strict Morton order.
    pack_region_indirect_records(
        origin,
        &slots,
        &pending,
        [8.0, 40.0, 8.0],
        false,
        &mut slot_scratch,
        &mut record_coords,
        &mut records,
    )
    .expect("run must still emit");
    let tail = &record_coords[record_coords.len() - expected_records..];
    let keys: Vec<u64> = tail.iter().map(|&c| section_morton_key(c)).collect();
    let mut sorted_keys = keys.clone();
    sorted_keys.sort_unstable();
    assert_eq!(keys, sorted_keys, "morton order must hold");
}

/// H6 edge: a region whose slots are all still staging emits no run
/// and appends no records — the same `None` the old loop's
/// `slots.is_empty() -> continue` produced.
#[test]
fn gpu_indirect_region_pack_skips_fully_staged_region() {
    let mut slots = BTreeMap::new();
    slots.insert(
        SectionCoord(0, 0, 0),
        ArenaSlot {
            vertex_offset: 0,
            vertex_count: 4,
            bucket_ranges: [(0, 6); DIRECTION_BUCKETS],
            quad8b_offset: 0,
            quad8b_count: 0,
            quad8b_bucket_ranges: [(0, 0); DIRECTION_BUCKETS],
        },
    );
    let mut pending: BTreeMap<SectionCoord, (u64, Vec<u8>)> = BTreeMap::new();
    pending.insert(SectionCoord(0, 0, 0), (3, vec![0; 4]));
    let mut slot_scratch = Vec::new();
    let mut record_coords = Vec::new();
    let mut records = Vec::new();
    assert!(
        pack_region_indirect_records(
            [0, 0, 0],
            &slots,
            &pending,
            [0.0, 0.0, 0.0],
            true,
            &mut slot_scratch,
            &mut record_coords,
            &mut records,
        )
        .is_none(),
        "a fully staged region must emit no run",
    );
    assert!(records.is_empty() && record_coords.is_empty());
}

/// The crosshair outline follows the target's selection shape: a bottom
/// slab outlines its half-height box, a stair its step profile, and an
/// unshaped state keeps the full-voxel fallback.
#[test]
fn selection_outline_follows_the_shape_boxes() {
    let slab = block_selection_outline_lines(
        [3, 64, -2],
        &[Aabb {
            min: [0.0, 0.0, 0.0],
            max: [1.0, 0.5, 1.0],
        }],
    );
    assert_eq!(slab.len(), 12, "a slab keeps its own 12 edges");
    assert!(slab
        .iter()
        .all(|line| line.rgba == [0, 0, 0, SELECTION_OUTLINE_ALPHA]));
    assert!(
        slab.iter()
            .all(|line| line.start[1] <= 64.5 && line.end[1] <= 64.5),
        "the slab outline must not reach the full block height: {slab:?}"
    );
    assert!(
        slab.iter().all(|line| (3.0..=4.0).contains(&line.start[0])),
        "edges are placed in the targeted cell: {slab:?}"
    );

    let stair = block_selection_outline_lines(
        [0, 0, 0],
        &[
            Aabb {
                min: [0.0, 0.0, 0.0],
                max: [1.0, 0.5, 1.0],
            },
            Aabb {
                min: [0.0, 0.5, 0.5],
                max: [1.0, 1.0, 1.0],
            },
        ],
    );
    assert_eq!(stair.len(), 18, "the stepped union: {stair:?}");
    assert!(
        stair
            .iter()
            .any(|line| line.start[1] == 1.0 && line.end[1] == 1.0),
        "the upper step's top face is part of the outline"
    );

    let full = block_selection_outline_lines([0, 0, 0], &[]);
    assert_eq!(full.len(), 12, "an unshaped state keeps the full voxel");
    assert!(
        full.iter().all(|line| [line.start, line.end]
            .iter()
            .all(|point| point.iter().all(|v| (0.0..=1.0).contains(v)))),
        "the fallback is the unit cube: {full:?}"
    );
}

/// Vanilla `EntityRenderer.renderNameTag` layout: 0.025 blocks per font
/// pixel, a `0x3F000000` plate, the `0x20FFFFFF` see-through pass and the
/// `0xFFFFFFFF` opaque pass — the latter two both present only while the
/// entity is *not* sneaking.
#[test]
fn nameplate_layout_matches_render_name_tag() {
    assert_eq!(VANILLA_NAME_TAG_SCALE, 0.025);
    assert_eq!(VANILLA_NAME_TAG_DISTANCE_SQR, 4096.0);
    assert_eq!(VANILLA_NAME_TAG_VERTICAL_OFFSET, 0.5);
    // `(int)(0.25f * 255.0f) << 24` truncates to 63, not 64.
    assert_eq!(VANILLA_NAME_TAG_BACKGROUND_ARGB, 0x3F00_0000);
    let plate = argb_to_rgba(VANILLA_NAME_TAG_BACKGROUND_ARGB);
    assert!((plate[3] - 63.0 / 255.0).abs() < 1.0e-6);
    assert!(plate[..3].iter().all(|channel| *channel == 0.0));
    let see_through = argb_to_rgba(VANILLA_NAME_TAG_SEE_THROUGH_ARGB);
    assert!((see_through[3] - 32.0 / 255.0).abs() < 1.0e-6);
    assert_eq!(argb_to_rgba(VANILLA_NAME_TAG_OPAQUE_ARGB)[3], 1.0);

    let camera = Camera {
        pitch_deg: 0.0,
        ..Camera::default()
    };
    let anchor = [8.0f64, 65.0 + 0.5, 24.0];
    let quads = nameplate_quads(
        &[EntityNameplate {
            entity_id: 7,
            text: "Steve".to_string(),
            anchor,
            sneaking: false,
            text_color: None,
        }],
        &camera,
    );
    assert!(!quads.is_empty());

    // The plate fill is first and spans the vanilla rect: 1 px of padding
    // on each side of a `text_width` run, `9 + 2` px tall.
    let fill = &quads[..6];
    assert!(fill.iter().all(|quad| quad.uv == NAMEPLATE_FILL_UV));
    let width_px = megu_ui::draw::text_width("Steve", 1) as f32;
    let xs: Vec<f32> = fill.iter().map(|quad| quad.position[0]).collect();
    let (min_x, max_x) = (
        xs.iter().copied().fold(f32::INFINITY, f32::min),
        xs.iter().copied().fold(f32::NEG_INFINITY, f32::max),
    );
    assert!(
        ((max_x - min_x) - (width_px + 2.0) * VANILLA_NAME_TAG_SCALE).abs() < 1.0e-4,
        "plate width {} vs {}", max_x - min_x, width_px
    );
    let ys: Vec<f32> = fill.iter().map(|quad| quad.position[1]).collect();
    let (min_y, max_y) = (
        ys.iter().copied().fold(f32::INFINITY, f32::min),
        ys.iter().copied().fold(f32::NEG_INFINITY, f32::max),
    );
    assert!(
        ((max_y - min_y) - (VANILLA_NAME_TAG_LINE_HEIGHT_PX + 2.0) * VANILLA_NAME_TAG_SCALE)
            .abs()
            < 1.0e-4,
        "plate height {}",
        max_y - min_y
    );
    // Centred on the anchor, sitting at `bb_height + 0.5`: the fill's mean
    // `x`/`z` is the anchor and its top sits 1 px above `anchor[1]` (the
    // `y - 1` background pad of `Font.drawInBatch`).
    let mean = |f: fn(&NameplateQuad) -> f32| {
        fill.iter().map(f).sum::<f32>() / fill.len() as f32
    };
    assert!((mean(|quad| quad.position[0]) - anchor[0] as f32).abs() < 1.0e-4);
    assert!((mean(|quad| quad.position[2]) - anchor[2] as f32).abs() < 1.0e-4);
    assert!((max_y - (anchor[1] as f32 + VANILLA_NAME_TAG_SCALE)).abs() < 1.0e-4);

    // Both glyph passes are present, in that order, and no glyph vertex
    // carries the fill sentinel.
    let glyphs: Vec<&NameplateQuad> =
        quads[6..].iter().filter(|quad| quad.uv != NAMEPLATE_FILL_UV).collect();
    assert!(!glyphs.is_empty());
    assert!(glyphs.iter().any(|quad| quad.color[3] < 0.2));
    assert!(glyphs.iter().any(|quad| quad.color[3] > 0.99));

    // Sneaking (`isDiscrete()`) drops the opaque pass entirely.
    let ghost = nameplate_quads(
        &[EntityNameplate {
            entity_id: 7,
            text: "Steve".to_string(),
            anchor,
            sneaking: true,
            text_color: None,
        }],
        &camera,
    );
    assert!(!ghost.is_empty());
    assert!(
        ghost
            .iter()
            .filter(|quad| quad.uv != NAMEPLATE_FILL_UV)
            .all(|quad| quad.color[3] < 0.2),
        "a sneaking entity keeps only the 12.5 % pass"
    );

    // A team colour tints the glyphs without touching the plate.
    let tinted = nameplate_quads(
        &[EntityNameplate {
            entity_id: 8,
            text: "Alex".to_string(),
            anchor,
            sneaking: false,
            text_color: Some([255, 0, 0]),
        }],
        &camera,
    );
    assert!(tinted[..6]
        .iter()
        .all(|quad| quad.color[..3].iter().all(|channel| *channel == 0.0)));
    assert!(tinted[6..]
        .iter()
        .filter(|quad| quad.uv != NAMEPLATE_FILL_UV)
        .all(|quad| quad.color[0] > 0.99 && quad.color[1] < 0.01));
}

/// `LevelRenderer.renderHitOutline` paints the outline with
/// `setShaderColor(0.0f, 0.0f, 0.0f, 0.4f)`. The debug-line vertex record
/// carries a byte alpha, so vanilla's `0.4` must survive the transfer as
/// `(int)(0.4 * 255) == 102` — this test fails against the retired `115`
/// (0.451) constant.
#[test]
fn selection_outline_uses_the_vanilla_alpha() {
    assert_eq!(SELECTION_OUTLINE_ALPHA, 102);
    let lines = block_selection_outline_lines([0, 0, 0], &[]);
    assert!(!lines.is_empty());
    for line in &lines {
        assert_eq!(line.rgba, [0, 0, 0, 102], "vanilla 0.4 alpha");
        let alpha = f32::from(line.rgba[3]) / 255.0;
        assert!(
            (alpha - 0.4).abs() < 1.0 / 255.0,
            "byte alpha {alpha} must round-trip vanilla's 0.4f"
        );
    }
}

/// `LineStateShard` asks for `max(2.5, 2.5 * width / 1920)` physical
/// pixels: 2.5 below the reference width and 5 at 3840.
#[test]
fn debug_line_width_matches_the_vanilla_line_state() {        assert_eq!(debug_line_width_px(1280), 2.5);
    assert_eq!(debug_line_width_px(1920), 2.5);
    assert_eq!(debug_line_width_px(0), 2.5);
    assert!((debug_line_width_px(3840) - 5.0).abs() < 1.0e-6);
    assert!((debug_line_width_px(2560) - 3.333_333_3).abs() < 1.0e-4);
    assert!(debug_line_width_px(7680) > debug_line_width_px(3840));
}

/// The pipeline feeds the vertex stage two endpoints per segment plus a
/// corner index, and the shader mirrors vanilla's screen-space
/// perpendicular: the quad is exactly `line_width` physical pixels wide.
#[test]
fn debug_line_quad_expands_in_screen_space() {
    assert_eq!(DEBUG_LINE_TOPOLOGY, wgpu::PrimitiveTopology::TriangleList);
    assert_eq!(DEBUG_LINE_QUAD_VERTICES, 6);
    assert_eq!(
        std::mem::size_of::<DebugLineVertex>(),
        40,
        "start + end + color, no padding"
    );
    let attrs = DEBUG_LINE_VERTEX_LAYOUT.attributes;
    assert_eq!(
        DEBUG_LINE_VERTEX_LAYOUT.step_mode,
        wgpu::VertexStepMode::Vertex
    );
    assert_eq!(attrs.len(), 3, "both endpoints travel per vertex");
    assert_eq!(
        attrs
            .iter()
            .map(|attribute| (attribute.shader_location, attribute.offset))
            .collect::<Vec<_>>(),
        [(0, 0), (1, 12), (2, 24)]
    );
    assert_eq!(attrs[0].format, wgpu::VertexFormat::Float32x3);
    assert_eq!(attrs[1].format, wgpu::VertexFormat::Float32x3);
    assert_eq!(attrs[2].format, wgpu::VertexFormat::Float32x4);

    // CPU mirror of `debug_line_vs`: a horizontal NDC segment at 3840x2160
    // must come out `line_width` pixels tall and unchanged in length.
    let width = debug_line_width_px(3840);
    let screen = [3840.0f32, 2160.0];
    let start = [-0.5f32, 0.0f32];
    let end = [0.5f32, 0.0f32];
    let delta = [
        (end[0] - start[0]) * screen[0],
        (end[1] - start[1]) * screen[1],
    ];
    let length = delta[0].hypot(delta[1]);
    let direction = [delta[0] / length, delta[1] / length];
    let perpendicular = [-direction[1], direction[0]];
    let corners = [
        [0.0f32, -1.0f32],
        [0.0, 1.0],
        [1.0, -1.0],
        [1.0, -1.0],
        [1.0, 1.0],
        [0.0, 1.0],
    ];
    let pixels: Vec<[f32; 2]> = corners
        .iter()
        .map(|corner| {
            let base = if corner[0] > 0.5 { end } else { start };
            let offset = [
                perpendicular[0] * (corner[1] * width / screen[0]),
                perpendicular[1] * (corner[1] * width / screen[1]),
            ];
            let ndc = [base[0] + offset[0], base[1] + offset[1]];
            [ndc[0] * screen[0] * 0.5, ndc[1] * screen[1] * 0.5]
        })
        .collect();
    let span = pixels[1][1] - pixels[0][1];
    assert!(
        (span.abs() - width).abs() < 1.0e-3,
        "quad must be {width} px wide, got {span}"
    );
    assert!((pixels[0][0] - start[0] * screen[0] * 0.5).abs() < 1.0e-3);
    assert!((pixels[2][0] - end[0] * screen[0] * 0.5).abs() < 1.0e-3);

    for anchor in [
        "@group(1) @binding(0) var<uniform> line: LineUniforms;",
        "const LINE_CORNERS: array<vec2<f32>, 6>",
        "LINE_CORNERS[index % 6u]",
        "corner.y * line.params.x / screen",
    ] {
        assert!(
            DEBUG_LINE_WGSL.contains(anchor),
            "debug-line WGSL anchor missing: {anchor}"
        );
    }
}

/// The host closing-rift uniform is field-for-field the WGSL
/// `PortalRift` struct, and the stencil block keeps the size the WGSL
/// array bound implies — a silent stride drift here is exactly the
/// class of bug that renders a portal as garbage instead of failing.
#[test]
fn portal_uniform_layouts_match_their_wgsl_structs() {
    assert_eq!(std::mem::size_of::<PortalGateUniformGpu>(), 128);
    assert_eq!(std::mem::size_of::<PortalPassUniformBlock>(), 1040);
    assert_eq!(std::mem::size_of::<PortalRiftUniformGpu>(), 32);
    assert_eq!(std::mem::offset_of!(PortalRiftUniformGpu, rect_ndc), 0);
    assert_eq!(std::mem::offset_of!(PortalRiftUniformGpu, params), 16);
}

/// The composite shader really declares the closing-rift uniform the
/// composite bind group binds at `@binding(2)`, in the shape
/// [`PortalRiftUniformGpu`] mirrors, and guards the collapse on an
/// active seal so the default path stays the plain portal image.
#[test]
fn portal_composite_wgsl_declares_the_closing_rift_uniform() {
    for anchor in [
        "struct PortalRift {",
        "rect_ndc: vec4<f32>,",
        "params: vec4<f32>,",
        "@group(0) @binding(2) var<uniform> rift: PortalRift;",
        "let aperture = clamp(rift.params.x, 0.0, 1.0);",
        "if (rift.params.y > 0.5 && aperture < 1.0) {",
        "if (outside > aperture) {",
        "return textureSample(portal_tex, portal_samp, in.uv);",
    ] {
        assert!(
            PORTAL_COMPOSITE_WGSL.contains(anchor),
            "composite WGSL anchor missing: {anchor}"
        );
    }
}

/// The closing rift packs `1.0` open, collapses through `0.5` to `0.0`,
/// and reports inactive for `None` and for an already-sealed effect, so a
/// frame without a one-way transition shades the plain portal image.
#[test]
fn closing_rift_uniform_packs_aperture_and_aperture_rect() {
    use megu_proto::seamless_portal::CLOSING_RIFT_SECS;
    let gate = super::color_space_boundary_tests::portal_test_gate(9, "minecraft:the_end");
    let aperture = [[-0.5, -0.25], [0.5, -0.25], [0.5, 0.25], [-0.5, 0.25]];

    let inactive = pack_portal_rift_uniform(None, &aperture);
    assert_eq!(inactive.params, [1.0, 0.0, 0.0, 0.0]);
    // The collapse coordinate is normalized against the aperture's own
    // NDC span, so the rim tracks the rectangle the stencil masks.
    assert_eq!(inactive.rect_ndc, [-0.5, -0.25, 0.5, 0.25]);

    let mut rift = ClosingRiftEffect::for_gate(&gate, true, CLOSING_RIFT_SECS)
        .expect("a one-way gate seals");
    assert_eq!(rift.gate_id(), gate.gate_id);
    let open = pack_portal_rift_uniform(Some(&rift), &aperture);
    assert_eq!(open.params[0], 1.0);
    assert_eq!(open.params[1], 1.0);
    assert_eq!(open.params[2], PORTAL_RIFT_RIM_GLOW);
    assert_eq!(open.params[3], PORTAL_RIFT_RIM_WIDTH);
    assert_eq!(open.rect_ndc, inactive.rect_ndc);

    rift.advance(CLOSING_RIFT_SECS * 0.5);
    let half = pack_portal_rift_uniform(Some(&rift), &aperture);
    assert!((half.params[0] - 0.5).abs() <= 1e-5);
    assert_eq!(half.params[1], 1.0);

    rift.advance(CLOSING_RIFT_SECS);
    assert!(rift.is_finished());
    let sealed = pack_portal_rift_uniform(Some(&rift), &aperture);
    assert_eq!(sealed.params, [1.0, 0.0, 0.0, 0.0]);
}

/// A non-finite aperture rect collapses to zeros instead of feeding NaN
/// into the shader's normalization (which would discard the whole image).
#[test]
fn closing_rift_uniform_sanitizes_a_non_finite_aperture_rect() {
    let nan = [[f32::NAN, 0.0], [0.0, 0.0], [0.0, 0.0], [0.0, 0.0]];
    assert_eq!(pack_portal_rift_uniform(None, &nan).rect_ndc, [0.0; 4]);
    let inf = [[f32::INFINITY, -0.5], [0.5, 0.5], [0.5, 0.5], [-0.5, -0.5]];
    assert_eq!(pack_portal_rift_uniform(None, &inf).rect_ndc, [0.0; 4]);
}

/// Recursive staging schedules deepest-first, composites each level into
/// its parent's destination target and only the shallowest level onto the
/// frame target — while a flat staging set keeps the old single hop.
#[test]
fn recursive_portal_views_schedule_deepest_first() {
    let camera = Camera {
        position: [0.0, 64.0, 10.0],
        yaw_deg: 0.0,
        pitch_deg: 0.0,
        ..Camera::default()
    };
    let aspect = 16.0 / 9.0;
    let base = build_portal_camera_uniforms(
        &camera,
        &super::color_space_boundary_tests::portal_test_gate(1, "minecraft:the_nether"),
        aspect,
    )
    .expect("finite gate in front of the camera");
    // A view seen straight from the frame camera is the root of its chain.
    assert_eq!(base.depth, 0);
    assert_eq!(base.parent_index, 0);

    // One deeper view, built from the base view's own destination camera.
    let mut nested_gate = super::color_space_boundary_tests::portal_test_gate(2, "minecraft:the_end");
    nested_gate.source_dim = "minecraft:the_nether".to_string();
    let child = build_nested_portal_camera_uniforms(&base.camera, &nested_gate, aspect, 1, 0)
        .expect("finite nested gate");
    assert_eq!(child.depth, 1);
    assert_eq!(child.parent_index, 0);
    assert_ne!(child.view_proj, base.view_proj);

    let staged = [base, child];
    let (shallowest, deepest) = portal_depth_bounds(&staged).expect("two staged views");
    assert_eq!((shallowest, deepest), (0, 1));
    // Deepest renders first: the nested image must exist before the level
    // that shows it composites.
    assert_eq!((shallowest..=deepest).rev().collect::<Vec<_>>(), vec![1, 0]);

    // The frame target takes only the shallowest level ...
    assert!(portal_group_matches(
        PortalGroupSelect::Root { depth: 0 },
        &staged[0]
    ));
    assert!(!portal_group_matches(
        PortalGroupSelect::Root { depth: 0 },
        &staged[1]
    ));
    // ... and the base view's destination target takes its one child.
    assert!(portal_group_matches(
        PortalGroupSelect::Children { parent: 0, depth: 1 },
        &staged[1]
    ));
    assert!(!portal_group_matches(
        PortalGroupSelect::Children { parent: 0, depth: 1 },
        &staged[0]
    ));
    // A child belongs to exactly one parent.
    assert!(!portal_group_matches(
        PortalGroupSelect::Children { parent: 1, depth: 1 },
        &staged[1]
    ));

    // A flat (non-recursive) staging set degenerates to exactly the old
    // one hop: one level in, one level out, no child work at all.
    assert_eq!(portal_depth_bounds(&[staged[0]]), Some((0, 0)));
    // Nothing staged schedules nothing, so the default path is free.
    assert!(portal_depth_bounds(&[]).is_none());
}


#[test]
fn packed_grass_tint_is_top_only_and_atlas_magnification_is_nearest() {
    let sampler = block_atlas_sampler();
    assert_eq!(sampler.mag_filter, wgpu::FilterMode::Nearest);
    assert_eq!(sampler.min_filter, wgpu::FilterMode::Nearest);
    assert_eq!(sampler.mipmap_filter, wgpu::MipmapFilterMode::Linear);
    // Audit TF-2: no sampled LOD past vanilla's `Options.mipmapLevels` default.
    assert_eq!(sampler.lod_max_clamp, 4.0);
    for face in Direction::ALL {
        let mask = face_tint_mask(FACE_TINT_GRASS_TOP, face);
        assert_eq!(mask == 0, face == Direction::Up, "{face:?}");
        assert_eq!(face_tint_mask(0, face), 0);
    }
}

/// Audit TF-1: the face table spends bit 30 on vanilla `RenderType.cutoutMipped`
/// (`LeavesBlock` only) next to bit 31's tint suppression, so the sprite index
/// keeps the low 30 bits and the "no sprite" sentinel cannot collide with the
/// flag.
#[test]
fn cutout_mipped_material_bit_stays_outside_the_sprite_index() {
    assert_eq!(FACE_CUTOUT_MIPPED, 0x02);
    assert_eq!(CUTOUT_MIPPED_FACE, 0x4000_0000);
    assert_eq!(SPRITE_INDEX_MASK, 0x3fff_ffff);
    assert_eq!(NO_FACE_SPRITE, SPRITE_INDEX_MASK);
    assert_eq!(
        face_cutout_mipped_mask(FACE_CUTOUT_MIPPED),
        CUTOUT_MIPPED_FACE
    );
    assert_eq!(face_cutout_mipped_mask(0), 0);
    // Grass-tinted and mipped flags compose without dropping either bit, and a
    // real sprite id survives the mask.
    let word = 42
        | face_tint_mask(FACE_TINT_GRASS_TOP, Direction::North)
        | face_cutout_mipped_mask(FACE_CUTOUT_MIPPED);
    assert_eq!(word & SPRITE_INDEX_MASK, 42);
    assert_ne!(word & section_geometry::UNTINTED_FACE, 0);
    assert_ne!(word & CUTOUT_MIPPED_FACE, 0);
    assert_ne!(word & SPRITE_INDEX_MASK, NO_FACE_SPRITE);
}
