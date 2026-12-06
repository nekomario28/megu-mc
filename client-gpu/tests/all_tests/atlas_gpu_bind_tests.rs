// SPDX-License-Identifier: LGPL-3.0-or-later
//! Atlas GPU upload, tiled terrain and extruded UV readback, and CSM regression.

use megu_client_gpu::atmosphere::{
    extruded_mesh_to_geometry, AtmosphereParams, BiomeAtmosphereBlender, ChunkFadeTracker,
};
use megu_client_gpu::renderer::{
    composed_shadow_wgsl, probe_adapters, request_gpu_device, skip_without_gpu, ComposedFrame,
    GpuRenderer, OFFSCREEN_FORMAT,
};
use megu_client_gpu::subworld_render::{
    box_mesh, SubWorldRenderBank, SubWorldRenderEntry, SubWorldTransform, COMPOSITE_LIT_WGSL,
    COMPOSITE_TERRAIN_WGSL,
};
use megu_client_gpu::{build_demo_scene, mat4_mul_vec4, Camera, DemoScene};
use megu_client_mesh::atlas::{
    build_mipmaps_vanilla, AtlasBuilder, PaddingMode, SpriteAnimation,
};
use megu_client_mesh::builtin_shadow_wgsl::{
    BuiltinShadowQuality, RenderScalePreset, BUILTIN_SHADOW_SHADERS, MEGU_SHADOW_CASTERS_WGSL,
    MEGU_SHADOW_DEPTH_WGSL,
};
use megu_client_mesh::vanilla_plus_3d::{ExtrudedMesh, ExtrudedQuad};
use megu_client_mesh::RenderBackendPreference;
use wgpu::naga::front::wgsl;
use wgpu::naga::valid::{Capabilities, ValidationFlags, Validator};

fn validate_wgsl(label: &str, source: &str) {
    let module = wgsl::parse_str(source)
        .unwrap_or_else(|error| panic!("{label}: {}", error.emit_to_string(source)));
    Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .unwrap_or_else(|error| panic!("{label}: {}", error.emit_to_string(source)));
}

#[test]
fn atlas_and_shadow_wgsl_modules_validate_with_naga() {
    for (label, source) in BUILTIN_SHADOW_SHADERS {
        validate_wgsl(label, source);
    }
    validate_wgsl("composite terrain", COMPOSITE_TERRAIN_WGSL);
    validate_wgsl("composite lit", COMPOSITE_LIT_WGSL);
    validate_wgsl(
        "composite shadowed terrain",
        &composed_shadow_wgsl(COMPOSITE_TERRAIN_WGSL, true),
    );
    validate_wgsl(
        "composite shadowed lit",
        &composed_shadow_wgsl(COMPOSITE_LIT_WGSL, false),
    );
    validate_wgsl(
        "shadow caster",
        &format!("{MEGU_SHADOW_DEPTH_WGSL}\n{MEGU_SHADOW_CASTERS_WGSL}"),
    );
}

fn composed_rgba(
    renderer: &mut GpuRenderer,
    bank: &mut SubWorldRenderBank,
    camera: &Camera,
    width: u32,
    height: u32,
    revision: u64,
) -> Vec<u8> {
    let atmosphere = BiomeAtmosphereBlender::new(AtmosphereParams::default());
    let fades = ChunkFadeTracker::new();
    renderer
        .render_offscreen_composed_frame(
            width,
            height,
            camera,
            &mut ComposedFrame {
                subworlds: bank,
                lights: &[],
                atmosphere: &atmosphere,
                chunk_fades: &fades,
                ui_rgba: None,
                world_revision: revision,
                world_time_ticks: 4000,
            },
        )
        .expect("real GPU composed frame")
}

fn sample_rgb(pixels: &[u8], width: u32, x: usize, y: usize) -> [u8; 3] {
    let offset = (y * width as usize + x) * 4;
    pixels[offset..offset + 3].try_into().unwrap()
}

#[test]
fn packed_terrain_uses_white_for_untinted_sprites_and_discards_cutout_texels() {
    use megu_client_mesh::{mesh_section, Block, Direction, Layer, Light, Section};

    let Ok(ctx) = request_gpu_device(RenderBackendPreference::Auto, None, None) else {
        skip_without_gpu("packed terrain readback: no GPU adapter");
        return;
    };
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    renderer.set_shadow_quality(BuiltinShadowQuality::Off);
    renderer.set_render_scale(RenderScalePreset::Native100);
    let mut atlas = AtlasBuilder::for_blocks();
    atlas
        .add("white", 16, 16, [255; 16 * 16 * 4].to_vec())
        .unwrap();
    atlas
        .add("clear", 16, 16, [255, 255, 255, 0].repeat(16 * 16))
        .unwrap();
    let atlas = atlas.build().unwrap();
    renderer.upload_block_atlas(&atlas, &[]).unwrap();
    let camera = Camera {
        position: [1.5, 1.5, 4.0],
        pitch_deg: 0.0,
        ..Camera::default()
    };
    let mut bank = SubWorldRenderBank::new();
    let mut render = |renderer: &mut GpuRenderer| {
        let rgba = composed_rgba(renderer, &mut bank, &camera, 64, 64, 1);
        sample_rgb(&rgba, 64, 32, 32)
    };
    renderer.upload_scene(&DemoScene::default()).unwrap();
    let background = render(&mut renderer);

    let mut section = Section::filled(Block::AIR, Light::new(0, 15));
    section.set(1, 1, 1, Block::opaque_cube(1), Light::new(0, 15));
    let mut quad = mesh_section(&section.view())
        .into_iter()
        .find(|quad| quad.direction == Direction::South)
        .unwrap();
    quad.layer = Layer::Cutout;
    let scene = DemoScene {
        opaque_quads: vec![quad],
        ..DemoScene::default()
    };
    renderer.upload_scene(&scene).unwrap();
    let palette = render(&mut renderer);
    assert!(
        palette.iter().max().unwrap() - palette.iter().min().unwrap() > 20,
        "{palette:?}"
    );
    assert_ne!(palette, background);

    renderer.set_block_state_sprites(&[(1, "white")]).unwrap();
    let white = render(&mut renderer);
    assert!(
        white.iter().max().unwrap() - white.iter().min().unwrap() <= 1,
        "{white:?}"
    );
    assert_ne!(white, background);

    renderer.set_block_state_sprites(&[(1, "clear")]).unwrap();
    assert_eq!(render(&mut renderer), background);
}

#[test]
fn gpu_atlas_uv_tiling_extrusion_and_cascaded_shadow_pixels() {
    let adapters = probe_adapters(RenderBackendPreference::Auto);
    if adapters.is_empty() {
        skip_without_gpu("atlas readback: no GPU adapter");
        return;
    }
    let ctx = request_gpu_device(RenderBackendPreference::Auto, None, None)
        .expect("adapter was present but device request failed");
    eprintln!(
        "atlas GPU readback on {} (vendor {:04x})",
        ctx.report.name, ctx.report.vendor_id
    );
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    renderer.set_render_scale(RenderScalePreset::Native100);

    let mut builder = AtlasBuilder::for_blocks();
    builder.set_mip_levels(4).unwrap();
    builder.set_padding(2).unwrap();
    assert_eq!(builder.padding_mode(), PaddingMode::WrapTile);
    let solid = |rgba: [u8; 4]| rgba.repeat(16 * 16);
    builder
        .add("blue", 16, 16, solid([6, 10, 255, 255]))
        .unwrap();
    builder.add("red", 16, 16, solid([255, 7, 4, 255])).unwrap();
    let atlas = builder.build().unwrap();
    let mips = build_mipmaps_vanilla(&atlas, atlas.max_mip_levels()).unwrap();
    renderer.upload_block_atlas(&atlas, &mips).unwrap();
    let blue = renderer
        .atlas_sprite_index("blue")
        .expect("blue sprite index");
    assert_eq!(renderer.atlas_sprite_index("missing"), None);
    renderer
        .set_block_state_sprites(&[
            (10, "red"),
            (11, "red"),
            (12, "red"),
            (13, "red"),
            (14, "red"),
        ])
        .unwrap();
    assert!(renderer
        .set_block_state_sprites(&[(42, "unknown")])
        .is_err());

    let camera = Camera {
        position: [8.0, 15.0, 25.0],
        yaw_deg: 0.0,
        pitch_deg: -20.0,
        far: 96.0,
        ..Camera::default()
    };
    let scene = build_demo_scene(camera.position);
    assert!(
        scene.opaque_quads.iter().any(|quad| {
            let min_x = quad
                .positions
                .iter()
                .map(|p| p[0])
                .fold(f32::INFINITY, f32::min);
            let max_x = quad
                .positions
                .iter()
                .map(|p| p[0])
                .fold(f32::NEG_INFINITY, f32::max);
            let min_z = quad
                .positions
                .iter()
                .map(|p| p[2])
                .fold(f32::INFINITY, f32::min);
            let max_z = quad
                .positions
                .iter()
                .map(|p| p[2])
                .fold(f32::NEG_INFINITY, f32::max);
            max_x - min_x > 1.0 || max_z - min_z > 1.0
        }),
        "demo must include a multi-block greedy quad"
    );
    renderer.upload_scene(&scene).unwrap();

    let extruded = ExtrudedMesh {
        quads: vec![ExtrudedQuad {
            positions: [
                [5.0, 7.0, 15.0],
                [10.0, 7.0, 15.0],
                [10.0, 12.0, 15.0],
                [5.0, 12.0, 15.0],
            ],
            normal: [0.0, 0.0, 1.0],
            uv: [[0.0, 0.0], [3.0, 0.0], [3.0, 3.0], [0.0, 3.0]],
            tint_index: -1,
        }],
    };
    let (mut vertices, indices) = extruded_mesh_to_geometry(&extruded, |_| [1.0; 3]);
    assert_eq!(
        vertices.iter().map(|v| v.uv).collect::<Vec<_>>(),
        extruded.quads[0].uv
    );
    for vertex in &mut vertices {
        vertex.atlas_index = blue;
    }
    let mut bank = SubWorldRenderBank::new();
    bank.upsert(SubWorldRenderEntry::new(
        99,
        SubWorldTransform::IDENTITY,
        vertices,
        indices,
    ));
    let (width, height) = (384, 256);
    let textured = composed_rgba(&mut renderer, &mut bank, &camera, width, height, 1);
    let mut red_pixels = 0;
    let mut blue_pixels = 0;
    for rgb in textured.as_chunks::<4>().0.iter().map(|pixel| &pixel[..3]) {
        if rgb[0] > 60
            && u16::from(rgb[0]) > u16::from(rgb[1]) * 2
            && u16::from(rgb[0]) > u16::from(rgb[2]) * 2
        {
            red_pixels += 1;
        }
        if rgb[2] > 80
            && u16::from(rgb[2]) > u16::from(rgb[0]) * 2
            && u16::from(rgb[2]) > u16::from(rgb[1]) * 2
        {
            blue_pixels += 1;
        }
    }
    eprintln!("GPU textured readback: red {red_pixels}, blue {blue_pixels}");
    assert!(
        red_pixels > 60,
        "greedy terrain did not sample red atlas sprite"
    );
    assert!(
        blue_pixels > 60,
        "extruded UV geometry did not sample blue atlas sprite"
    );

    renderer.upload_scene(&DemoScene::default()).unwrap();
    let mut shadow_bank = SubWorldRenderBank::new();
    let (vertices, indices) = box_mesh([-8.0, -0.2, -8.0], [8.0, 0.0, 8.0], [0.6; 3]);
    shadow_bank.upsert(SubWorldRenderEntry::new(
        11,
        SubWorldTransform::IDENTITY,
        vertices,
        indices,
    ));
    let (vertices, indices) = box_mesh([0.0, 0.0, -2.0], [2.0, 3.0, 0.0], [0.6; 3]);
    shadow_bank.upsert(SubWorldRenderEntry::new(
        12,
        SubWorldTransform::IDENTITY,
        vertices,
        indices,
    ));
    let camera = Camera {
        position: [-1.0, 8.0, 14.0],
        yaw_deg: 0.0,
        pitch_deg: -30.0,
        far: 96.0,
        ..Camera::default()
    };
    let (width, height) = (320, 240);
    let off = composed_rgba(&mut renderer, &mut shadow_bank, &camera, width, height, 2);
    assert_eq!(
        renderer.set_shadow_quality(BuiltinShadowQuality::High),
        BuiltinShadowQuality::High
    );
    let high = composed_rgba(&mut renderer, &mut shadow_bank, &camera, width, height, 2);
    let clip = mat4_mul_vec4(
        &camera.view_projection(width as f32 / height as f32),
        [-0.65, 0.01, -1.0, 1.0],
    );
    let x = ((clip[0] / clip[3] * 0.5 + 0.5) * width as f32) as usize;
    let y = ((0.5 - clip[1] / clip[3] * 0.5) * height as f32) as usize;
    let brightness = |pixels: &[u8]| {
        let mut brightness = 0u32;
        for dy in -1..=1 {
            for dx in -1..=1 {
                brightness += sample_rgb(
                    pixels,
                    width,
                    x.strict_add_signed(dx),
                    y.strict_add_signed(dy),
                )
                .into_iter()
                .map(u32::from)
                .sum::<u32>();
            }
        }
        brightness as f32 / 27.0
    };
    let off_luma = brightness(&off);
    let high_luma = brightness(&high);
    eprintln!("CSM atlas regression: Off={off_luma:.2}, High={high_luma:.2}");
    assert!(
        high_luma + 4.0 < off_luma,
        "High CSM did not darken the shadowed floor"
    );
}

/// `.mcmeta` playback end-to-end: `set_atlas_animations` +
/// `tick_atlas_animations` re-upload the sprite's active frame pixels into
/// the atlas texture (vanilla `SpriteContents.upload`), so the same geometry
/// re-rendered afterwards samples the advanced frame — no re-mesh, and the
/// pixel write is what moves, not a UV window.
#[test]
fn gpu_atlas_mcmeta_playback_advances_and_blends() {
    let adapters = probe_adapters(RenderBackendPreference::Auto);
    if adapters.is_empty() {
        skip_without_gpu("mcmeta readback: no GPU adapter");
        return;
    }
    let ctx = request_gpu_device(RenderBackendPreference::Auto, None, None)
        .expect("adapter was present but device request failed");
    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    renderer.set_render_scale(RenderScalePreset::Native100);

    // 16x32 two-slot strip: top slot red, bottom slot blue; plus one
    // static sprite so the table covers a non-animated slot too.
    let mut strip = Vec::with_capacity(16 * 32 * 4);
    for y in 0..32u32 {
        let px = if y < 16 { [255, 0, 0, 255] } else { [0, 0, 255, 255] };
        for _ in 0..16 {
            strip.extend_from_slice(&px);
        }
    }
    let mut builder = AtlasBuilder::for_blocks();
    builder.set_mip_levels(4).unwrap();
    builder.set_padding(2).unwrap();
    builder.add("anim_strip", 16, 32, strip).unwrap();
    builder
        .add("green", 16, 16, [0, 255, 0, 255].repeat(16 * 16))
        .unwrap();
    let atlas = builder.build().unwrap();
    let mips = build_mipmaps_vanilla(&atlas, atlas.max_mip_levels()).unwrap();
    renderer.upload_block_atlas(&atlas, &mips).unwrap();
    let sprite = renderer
        .atlas_sprite_index("anim_strip")
        .expect("strip sprite index");

    let mut animations = std::collections::BTreeMap::new();
    animations.insert(
        "anim_strip".to_string(),
        SpriteAnimation::strip(16, 32, 1, false).unwrap(),
    );
    assert_eq!(
        renderer.set_atlas_animations(&animations, &atlas, &mips, 0),
        1
    );

    let extruded = ExtrudedMesh {
        quads: vec![ExtrudedQuad {
            positions: [
                [5.0, 7.0, 15.0],
                [10.0, 7.0, 15.0],
                [10.0, 12.0, 15.0],
                [5.0, 12.0, 15.0],
            ],
            normal: [0.0, 0.0, 1.0],
            uv: [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
            tint_index: -1,
        }],
    };
    let (mut vertices, indices) = extruded_mesh_to_geometry(&extruded, |_| [1.0; 3]);
    for vertex in &mut vertices {
        vertex.atlas_index = sprite;
    }
    let mut bank = SubWorldRenderBank::new();
    bank.upsert(SubWorldRenderEntry::new(
        7,
        SubWorldTransform::IDENTITY,
        vertices,
        indices,
    ));
    renderer.upload_scene(&DemoScene::default()).unwrap();
    let camera = Camera {
        position: [8.0, 15.0, 25.0],
        yaw_deg: 0.0,
        pitch_deg: -20.0,
        far: 96.0,
        ..Camera::default()
    };
    let (width, height) = (384, 256);
    let counts = |pixels: &[u8]| {
        let mut red = 0usize;
        let mut blue = 0usize;
        let mut mixed = 0usize;
        for rgb in pixels.as_chunks::<4>().0.iter().map(|pixel| &pixel[..3]) {
            let (r, g, b) = (u16::from(rgb[0]), u16::from(rgb[1]), u16::from(rgb[2]));
            if r > 60 && r > b * 2 && r > g * 2 {
                red += 1;
            } else if b > 60 && b > r * 2 && b > g * 2 {
                blue += 1;
            } else if r > 40 && b > 40 && r > g * 2 && b > g * 2 {
                mixed += 1;
            }
        }
        (red, blue, mixed)
    };

    // Tick 0 -> slot 0 (red); tick 1 -> slot 1 (blue); tick 2 wraps red.
    let frame0 = counts(&composed_rgba(&mut renderer, &mut bank, &camera, width, height, 1));
    renderer.tick_atlas_animations(1);
    let frame1 = counts(&composed_rgba(&mut renderer, &mut bank, &camera, width, height, 2));
    renderer.tick_atlas_animations(2);
    let frame2 = counts(&composed_rgba(&mut renderer, &mut bank, &camera, width, height, 3));
    eprintln!("mcmeta readback: t0 {frame0:?}, t1 {frame1:?}, t2 {frame2:?}");
    assert!(frame0.0 > 60, "tick 0 did not sample the red slot: {frame0:?}");
    assert!(frame1.1 > 60, "tick 1 did not sample the blue slot: {frame1:?}");
    assert!(frame2.0 > 60, "tick 2 did not wrap back to red: {frame2:?}");

    // `interpolate: true` with a 2-tick frametime blends slot 0 into
    // slot 1 halfway through: the sampled texel keeps red and blue.
    animations.insert(
        "anim_strip".to_string(),
        SpriteAnimation::strip(16, 32, 2, true).unwrap(),
    );
    renderer.set_atlas_animations(&animations, &atlas, &mips, 0);
    renderer.tick_atlas_animations(1);
    let blended = counts(&composed_rgba(&mut renderer, &mut bank, &camera, width, height, 4));
    eprintln!("mcmeta blend readback: {blended:?}");
    assert!(
        blended.2 > 60,
        "interpolated tick did not blend red and blue slots: {blended:?}"
    );
}

/// Vanilla ownership of an animated frame's mip content, on the real upload
/// path: `SpriteContents.upload` writes **every** mip level each tick, and the
/// values are `MipmapGenerator`'s kernel — a footprint that is half covered
/// averages to 186, not to the alpha-weighted 255 an RGB-preserving filter
/// leaves behind.
///
/// One gutter-free sprite keeps the placement on the mip grid, so a level-L
/// read is that frame's own texels; the bleed a misaligned or neighbouring
/// placement adds belongs to the per-sprite-chain lane, not here.
#[test]
fn gpu_atlas_mcmeta_upload_rewrites_every_mip_level_with_vanilla_content() {
    let adapters = probe_adapters(RenderBackendPreference::Auto);
    if adapters.is_empty() {
        skip_without_gpu("atlas mip readback: no GPU adapter");
        return;
    }
    let ctx = request_gpu_device(RenderBackendPreference::Auto, None, None)
        .expect("adapter was present but device request failed");

    // 16x32 two-slot strip: slot 0 is a half-covered cutout (left half
    // opaque white, right half fully transparent), slot 1 solid blue.
    let mut strip = Vec::with_capacity(16 * 32 * 4);
    for y in 0..32u32 {
        for x in 0..16u32 {
            let px = match (y < 16, x < 8) {
                (true, true) => [255, 255, 255, 255],
                (true, false) => [0, 0, 0, 0],
                (false, _) => [0, 0, 255, 255],
            };
            strip.extend_from_slice(&px);
        }
    }
    let mut builder = AtlasBuilder::new();
    builder.set_mip_levels(4).unwrap();
    builder.set_padding(0).unwrap();
    builder.add("strip", 16, 32, strip).unwrap();
    let atlas = builder.build().unwrap();
    assert_eq!(atlas.max_mip_levels(), 4);
    let mips = build_mipmaps_vanilla(&atlas, atlas.max_mip_levels()).unwrap();

    let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
    renderer.upload_block_atlas(&atlas, &mips).unwrap();
    // Level 4 is 1x2: slot 0's half-covered cell and slot 1's solid blue.
    let uploaded = renderer.read_block_atlas_mip_rgba(4).unwrap();
    assert_eq!(uploaded.len(), 2 * 4);
    assert_eq!(&uploaded[0..4], &[186, 186, 186, 186]);
    assert_eq!(&uploaded[4..8], &[0, 0, 255, 255]);

    let mut animations = std::collections::BTreeMap::new();
    animations.insert(
        "strip".to_string(),
        SpriteAnimation::strip(16, 32, 1, false).unwrap(),
    );
    assert_eq!(
        renderer.set_atlas_animations(&animations, &atlas, &mips, 0),
        1
    );
    // Tick 0 re-writes slot 0's windows from the same chain, so the deepest
    // level keeps slot 0's own vanilla content.
    let slot0 = renderer.read_block_atlas_mip_rgba(4).unwrap();
    assert_eq!(&slot0[0..4], &[186, 186, 186, 186]);

    // Tick 1 advances to slot 1 and the write reaches the deepest level: the
    // level-4 window that held slot 0's coverage average now holds the blue
    // frame, and level 1 moves with it.
    renderer.tick_atlas_animations(1);
    let slot1 = renderer.read_block_atlas_mip_rgba(4).unwrap();
    assert_eq!(&slot1[0..4], &[0, 0, 255, 255]);
    assert_eq!(&slot1[4..8], &[0, 0, 255, 255]);
    let level1 = renderer.read_block_atlas_mip_rgba(1).unwrap();
    assert_eq!(level1.len(), 8 * 16 * 4);
    assert_eq!(&level1[0..4], &[0, 0, 255, 255]);
}
