// SPDX-License-Identifier: LGPL-3.0-or-later

use std::path::PathBuf;
use std::sync::Arc;

use megu_client_gpu::atmosphere::{
    AtmosphereParams, BiomeAtmosphereBlender, CameraFluid, ChunkFadeTracker,
};
use megu_client_gpu::crack_overlay_pass::CrackTarget;
use megu_client_gpu::renderer::{
    block_selection_outline_lines, request_gpu_device, screenshot_output_path, skip_without_gpu,
    write_rgba_png, ComposedFrame, FirstPersonViewmodel, GameplayScreenOverlay, GpuRenderer,
    OFFSCREEN_FORMAT,
};
use megu_client_gpu::subworld_render::SubWorldRenderBank;
#[cfg(megu_vanilla_data)]
use megu_client_gpu::vanilla_assets_bridge::VanillaRuntimeAssets;
use megu_client_gpu::vanilla_world_assets::VanillaWorldAssets;
use megu_client_gpu::viewmodel_pass::ArmModel;
use megu_client_gpu::Camera;
use megu_client_mesh::RenderBackendPreference;

#[test]
fn selection_outline_follows_the_targeting_shape() {
    let slab = block_selection_outline_lines(
        [2, 3, 4],
        &[megu_kernel::Aabb {
            min: [0.0, 0.0, 0.0],
            max: [1.0, 0.5, 1.0],
        }],
    );
    assert_eq!(slab.len(), 12);
    assert!(slab.iter().all(|line| line.rgba == [0, 0, 0, 102]));
    assert!(slab.iter().any(|line| line.start[0] == 2.0));
    assert!(slab.iter().any(|line| line.end[1] == 3.5));

    let unshaped = block_selection_outline_lines([2, 3, 4], &[]);
    assert_eq!(unshaped.len(), 12, "an unshaped state keeps the full voxel");
    assert!(unshaped
        .iter()
        .all(|line| line.start[1] >= 3.0 && line.end[1] <= 4.0));
}

#[test]
fn screenshot_path_is_stable_and_scoped_to_game_dir() {
    assert_eq!(
        screenshot_output_path(std::path::Path::new("/game"), 42),
        PathBuf::from("/game/screenshots/Megu_42.png")
    );
}

#[test]
fn png_helper_encodes_rgba_and_rejects_wrong_buffer_size() {
    let path = std::env::temp_dir().join(format!("megu-visuals-{}.png", std::process::id()));
    let pixels = [255, 0, 0, 255, 0, 255, 0, 128];
    write_rgba_png(&path, 2, 1, &pixels).unwrap();
    let encoded = std::fs::read(&path).unwrap();
    let decoded = megu_client_mesh::png_decode::decode_png_rgba(&encoded).unwrap();
    assert_eq!((decoded.0, decoded.1), (2, 1));
    assert_eq!(decoded.2, pixels);
    std::fs::remove_file(path).unwrap();
    assert!(write_rgba_png(std::path::Path::new("unused.png"), 2, 1, &[0; 4]).is_err());
}

#[cfg(megu_vanilla_data)]
#[test]
fn missing_local_assets_build_a_diagnostic_fallback_bundle() {
    let bundle = VanillaRuntimeAssets::load_runtime_assets(None, None, None, &[], "ja_jp");
    let summary = bundle.summary();
    assert_eq!(summary.locale, "ja_jp");
    // 29 catalogued assets after Wave P3 (15f543bf2) added `VanillaMiscOverlay::NetherPortal`.
    assert_eq!(summary.world_textures, 29);
    assert!(!bundle.mob_effect_uvs.is_empty());
    assert!(bundle.gui_textures.width >= 256);
    assert!(summary.notes > 0);
}

fn visual_renderer() -> Option<GpuRenderer> {
    match request_gpu_device(RenderBackendPreference::Auto, None, None) {
        Ok(ctx) => Some(GpuRenderer::new(ctx, OFFSCREEN_FORMAT)),
        Err(error) => {
            skip_without_gpu(format!(
                "renderer visual GPU test: no wgpu adapter available ({error})"
            ));
            None
        }
    }
}

fn render_visual_frame(renderer: &mut GpuRenderer, camera: &Camera) -> Vec<u8> {
    let mut bank = SubWorldRenderBank::new();
    let atmosphere = BiomeAtmosphereBlender::new(AtmosphereParams::default());
    let fades = ChunkFadeTracker::new();
    renderer
        .render_offscreen_composed_frame(
            96,
            96,
            camera,
            &mut ComposedFrame {
                subworlds: &mut bank,
                lights: &[],
                atmosphere: &atmosphere,
                chunk_fades: &fades,
                ui_rgba: None,
                world_revision: 1,
                world_time_ticks: 6000,
            },
        )
        .expect("composed visual frame")
}

fn visual_camera() -> Camera {
    Camera {
        position: [0.5, 0.5, 2.5],
        yaw_deg: 0.0,
        pitch_deg: 0.0,
        far: 128.0,
        ..Camera::default()
    }
}

fn changed_pixels(baseline: &[u8], changed: &[u8]) -> usize {
    assert_eq!(baseline.len(), changed.len());
    let (baseline, baseline_tail) = baseline.as_chunks::<4>();
    let (changed, changed_tail) = changed.as_chunks::<4>();
    assert!(baseline_tail.is_empty() && changed_tail.is_empty());
    baseline
        .iter()
        .zip(changed.iter())
        .filter(|(a, b)| a != b)
        .count()
}

fn nonzero_rgb_pixels(pixels: &[u8]) -> usize {
    let (pixels, tail) = pixels.as_chunks::<4>();
    assert!(tail.is_empty());
    pixels
        .iter()
        .filter(|px| px[..3].iter().any(|&channel| channel != 0))
        .count()
}

fn upload_fallback_world_assets(renderer: &mut GpuRenderer) {
    renderer.upload_world_env_assets(&VanillaWorldAssets::fallback());
}

/// Six outward-counterclockwise unit-cube decal quads — the geometry Vanilla
/// re-tessellates for a full block, already projected onto the crack texture.
fn crack_target(pos: [i32; 3], stage: u8) -> CrackTarget {
    use megu_client_gpu::crack_overlay_pass::{crack_decal_uv, CrackQuad};
    use megu_client_mesh::Direction;

    let faces = [
        (
            Direction::Down,
            [
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 0.0, 1.0],
                [0.0, 0.0, 1.0],
            ],
        ),
        (
            Direction::Up,
            [
                [0.0, 1.0, 0.0],
                [1.0, 1.0, 0.0],
                [1.0, 1.0, 1.0],
                [0.0, 1.0, 1.0],
            ],
        ),
        (
            Direction::North,
            [
                [1.0, 0.0, 0.0],
                [0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [1.0, 1.0, 0.0],
            ],
        ),
        (
            Direction::South,
            [
                [0.0, 0.0, 1.0],
                [1.0, 0.0, 1.0],
                [1.0, 1.0, 1.0],
                [0.0, 1.0, 1.0],
            ],
        ),
        (
            Direction::West,
            [
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                [0.0, 1.0, 1.0],
                [0.0, 1.0, 0.0],
            ],
        ),
        (
            Direction::East,
            [
                [1.0, 0.0, 1.0],
                [1.0, 0.0, 0.0],
                [1.0, 1.0, 0.0],
                [1.0, 1.0, 1.0],
            ],
        ),
    ];
    let quads: Vec<CrackQuad> = faces
        .into_iter()
        .map(|(face, positions)| CrackQuad {
            positions,
            uv: positions.map(|position| crack_decal_uv(position, face)),
        })
        .collect();
    CrackTarget {
        pos,
        stage,
        quads: Arc::from(quads),
    }
}

#[test]
fn gpu_block_break_overlay_renders_changed_crack_pixels() {
    let Some(mut renderer) = visual_renderer() else {
        return;
    };
    upload_fallback_world_assets(&mut renderer);
    let camera = visual_camera();
    let baseline = render_visual_frame(&mut renderer, &camera);
    // A full-block decal in front of the visual camera: the pass draws the
    // block's own model quads, projected through the crack texture.
    renderer.set_block_break_targets(vec![crack_target([0, 0, -2], 9)]);
    assert_eq!(renderer.block_break_targets().len(), 1);
    let cracked = render_visual_frame(&mut renderer, &camera);
    let changed = changed_pixels(&baseline, &cracked);
    assert!(
        changed > 16,
        "block-break overlay must draw non-zero changed crack pixels, got {changed}"
    );
    // The multiply blend darkens the destination: a crack frame must never be
    // brighter on average than the untouched frame.
    let mean = |pixels: &[u8]| -> f64 {
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|px| f64::from(px[0]) + f64::from(px[1]) + f64::from(px[2]))
            .sum::<f64>()
            / pixels.len() as f64
    };
    assert!(
        mean(&cracked) <= mean(&baseline) + 1.0,
        "multiply cracks must not brighten the block"
    );
    renderer.set_block_break_targets(Vec::new());
    let restored = render_visual_frame(&mut renderer, &camera);
    assert_eq!(
        changed_pixels(&baseline, &restored),
        0,
        "clearing the target set must restore the baseline frame"
    );
}

#[test]
fn gpu_first_person_viewmodel_renders_changed_hand_pixels() {
    let Some(mut renderer) = visual_renderer() else {
        return;
    };
    let camera = visual_camera();
    let baseline = render_visual_frame(&mut renderer, &camera);
    renderer.upload_viewmodel_surface_texture(1, 1, &[220, 160, 120, 255]);
    renderer.set_viewmodel_extras(None, false, [1.0, 1.0, 1.0], 1.25);
    renderer.set_first_person_viewmodel(FirstPersonViewmodel {
        visible: true,
        held_item_name: Some("minecraft:stone".to_string()),
        held_color_rgb: [0.45, 0.48, 0.50],
        is_block: true,
        equip_progress: 1.0,
        ..FirstPersonViewmodel::default()
    });
    let with_hand = render_visual_frame(&mut renderer, &camera);
    let changed = changed_pixels(&baseline, &with_hand);
    assert!(
        changed > 16,
        "first-person viewmodel must draw non-zero changed hand pixels, got {changed}"
    );
}

#[test]
fn gpu_title_panorama_renders_nonzero_cubemap_pixels() {
    use megu_client_gpu::title_branding::RgbaImage;
    use megu_client_gpu::vanilla_gui_sprites::{VanillaGuiAssets, VanillaGuiSpriteId};

    let Some(mut renderer) = visual_renderer() else {
        return;
    };
    let mut assets = VanillaGuiAssets::default();
    for (index, id) in [
        VanillaGuiSpriteId::Panorama0,
        VanillaGuiSpriteId::Panorama1,
        VanillaGuiSpriteId::Panorama2,
        VanillaGuiSpriteId::Panorama3,
        VanillaGuiSpriteId::Panorama4,
        VanillaGuiSpriteId::Panorama5,
    ]
    .into_iter()
    .enumerate()
    {
        let mut rgba = Vec::with_capacity(4 * 4 * 4);
        for _ in 0..16 {
            rgba.extend_from_slice(&[40 + index as u8 * 30, 90, 180, 255]);
        }
        assets.sprites.insert(
            id,
            RgbaImage {
                width: 4,
                height: 4,
                rgba,
            },
        );
    }
    assert!(renderer.upload_title_panorama(&assets, None));
    assert!(renderer.has_title_panorama());
    renderer.set_title_panorama_state(true, 0.3, -0.1, 1.0);
    let pixels = render_visual_frame(&mut renderer, &visual_camera());
    let nonzero = nonzero_rgb_pixels(&pixels);
    assert!(
        nonzero > 1_000,
        "active title panorama must fill the frame with non-zero cubemap pixels, got {nonzero}"
    );
}

#[test]
fn gpu_textured_gameplay_overlay_renders_changed_screen_pixels() {
    let Some(mut renderer) = visual_renderer() else {
        return;
    };
    upload_fallback_world_assets(&mut renderer);
    let camera = visual_camera();
    let baseline = render_visual_frame(&mut renderer, &camera);
    renderer.set_spyglass_alpha(0.35);
    renderer.set_gameplay_screen_overlay(GameplayScreenOverlay {
        hurt_alpha: 0.45,
        fire_alpha: 0.35,
        underwater_alpha: 0.25,
        vignette_alpha: 0.30,
        time_secs: 2.0,
        ..GameplayScreenOverlay::default()
    });
    let overlaid = render_visual_frame(&mut renderer, &camera);
    let changed = changed_pixels(&baseline, &overlaid);
    assert!(
        changed > 16,
        "textured gameplay overlay must draw non-zero changed screen pixels, got {changed}"
    );
}

#[test]
fn srgb_ui_vertex_color_round_trips_through_the_offscreen_target() {
    use megu_ui::draw::{tessellate_draw_list, UiColor, UiDrawList, UiRect};

    let Some(mut renderer) = visual_renderer() else {
        return;
    };
    let mut draw = UiDrawList::default();
    let rgb = [54, 77, 97, 255];
    draw.fill_rect(
        UiRect {
            x: 0,
            y: 0,
            w: 96,
            h: 96,
        },
        UiColor::rgba(rgb[0], rgb[1], rgb[2], rgb[3]),
    );
    renderer.update_ui_mesh(96, 96, &tessellate_draw_list(96, 96, &draw));
    let rgba = render_visual_frame(&mut renderer, &visual_camera());
    let center = (48 * 96 + 48) * 4;
    for (actual, expected) in rgba[center..center + 4].iter().zip(rgb) {
        assert!(
            actual.abs_diff(expected) <= 1,
            "got {:?}",
            &rgba[center..center + 4]
        );
    }
}

#[test]
fn textured_cloud_deck_is_visible_above_a_ground_level_camera() {
    use megu_client_gpu::vanilla_world_assets::{DecodedRgbaTexture, VanillaEnvTexture};

    let Some(mut renderer) = visual_renderer() else {
        return;
    };
    let camera = Camera {
        position: [0.0, 72.0, 0.0],
        pitch_deg: 75.0,
        ..Camera::default()
    };
    let mut assets = VanillaWorldAssets::fallback();
    assets.env_textures.remove(&VanillaEnvTexture::Clouds);
    renderer.upload_world_env_assets(&assets);
    let clear = render_visual_frame(&mut renderer, &camera);
    assets.env_textures.insert(
        VanillaEnvTexture::Clouds,
        DecodedRgbaTexture {
            width: 256,
            height: 256,
            rgba: vec![255; 256 * 256 * 4],
            from_jar: false,
        },
    );
    renderer.upload_world_env_assets(&assets);
    let cloudy = render_visual_frame(&mut renderer, &camera);
    let center = (48 * 96 + 48) * 4;
    assert!(
        cloudy[center].saturating_sub(clear[center]) > 40,
        "{:?} vs {:?}",
        &cloudy[center..center + 3],
        &clear[center..center + 3]
    );
    // Vanilla's underside cloud shade is 0.7 in display space (~178/255 before
    // blending at alpha 0.8 over the blue sky), so a white cloud deck must sit
    // clearly above 160 across RGB and > 40 brighter than clear sky.
    assert!(cloudy[center..center + 3]
        .iter()
        .all(|channel| *channel > 160));
}

#[test]
fn gpu_world_env_frame_renders_changed_environment_pixels() {
    let Some(mut renderer) = visual_renderer() else {
        return;
    };
    upload_fallback_world_assets(&mut renderer);
    let camera = visual_camera();
    let baseline = render_visual_frame(&mut renderer, &camera);
    renderer.set_world_env_frame(
        2,
        1.0,
        0.6,
        0,
        CameraFluid::None,
        true,
        3,
        [0.0, 1.0, 0.0],
        2.0,
    );
    let environment = render_visual_frame(&mut renderer, &camera);
    let changed = changed_pixels(&baseline, &environment);
    assert!(
        changed > 16,
        "world environment frame must draw non-zero changed environment pixels, got {changed}"
    );
}

#[test]
fn gpu_render_to_view_path_encodes_first_person_viewmodel() {
    let Some(mut renderer) = visual_renderer() else {
        return;
    };
    let camera = visual_camera();
    let baseline = renderer
        .render_offscreen_rgba(96, 96, &camera, None)
        .expect("baseline render_to_view frame");
    renderer.upload_viewmodel_surface_texture(1, 1, &[220, 160, 120, 255]);
    renderer.set_first_person_viewmodel(FirstPersonViewmodel {
        visible: true,
        held_item_name: Some("minecraft:stone".into()),
        is_block: true,
        equip_progress: 1.0,
        ..FirstPersonViewmodel::default()
    });
    let with_hand = renderer
        .render_offscreen_rgba(96, 96, &camera, None)
        .expect("viewmodel render_to_view frame");
    let changed = changed_pixels(&baseline, &with_hand);
    assert!(
        changed > 16,
        "render_to_view must encode the first-person viewmodel, got {changed} changed pixels"
    );
}

#[test]
fn gpu_both_hands_keep_their_side_and_texture_when_drawn_together() {
    let Some(mut renderer) = visual_renderer() else {
        return;
    };
    let camera = visual_camera();
    renderer.upload_viewmodel_arm_skin(64, 64, &[255; 64 * 64 * 4], ArmModel::Wide);
    let baseline = render_visual_frame(&mut renderer, &camera);
    renderer.upload_viewmodel_surface_texture(1, 1, &[235, 35, 25, 255]);
    renderer.upload_offhand_viewmodel_surface_texture(1, 1, &[25, 235, 35, 255]);
    let item = FirstPersonViewmodel {
        visible: true,
        held_item_name: Some("minecraft:torch".into()),
        equip_progress: 1.0,
        ..FirstPersonViewmodel::default()
    };
    let shield = FirstPersonViewmodel {
        held_item_name: Some("minecraft:shield".into()),
        ..item.clone()
    };
    renderer.set_first_person_viewmodel(item);
    renderer.set_offhand_viewmodel(shield.clone());
    let two_hands = render_visual_frame(&mut renderer, &camera);

    let mut left_green = 0;
    let mut right_red = 0;
    for (i, (pixel, baseline)) in two_hands
        .as_chunks::<4>()
        .0
        .iter()
        .zip(baseline.as_chunks::<4>().0)
        .enumerate()
    {
        if pixel == baseline {
            continue;
        }
        let x = i % 96;
        if x < 48 && pixel[1] > pixel[0].saturating_add(64) {
            left_green += 1;
        }
        if x >= 48 && pixel[0] > pixel[1].saturating_add(64) {
            right_red += 1;
        }
    }
    assert!(
        left_green > 16 && right_red > 16,
        "left green: {left_green}, right red: {right_red}"
    );

    renderer.set_offhand_viewmodel(FirstPersonViewmodel {
        swing_progress: 0.5,
        ..shield
    });
    let raised = render_visual_frame(&mut renderer, &camera);
    assert!(changed_pixels(&two_hands, &raised) > 16);
}

#[test]
fn gpu_day_sky_matches_between_f32_and_f16() {
    use megu_client_gpu::renderer::AdapterReport;

    let Ok(ctx) = request_gpu_device(RenderBackendPreference::Auto, None, None) else {
        skip_without_gpu("sky readback: no wgpu adapter");
        return;
    };
    if !ctx.device.features().contains(wgpu::Features::SHADER_F16) {
        skip_without_gpu("sky readback: adapter lacks SHADER_F16");
        return;
    }

    let f32_ctx = ctx.clone_with_report(AdapterReport {
        shader_f16: false,
        ..ctx.report.clone()
    });
    let camera = Camera {
        pitch_deg: 25.0,
        ..visual_camera()
    };
    let f32_pixels = render_visual_frame(&mut GpuRenderer::new(f32_ctx, OFFSCREEN_FORMAT), &camera);
    let f16_pixels = render_visual_frame(&mut GpuRenderer::new(ctx, OFFSCREEN_FORMAT), &camera);
    let top = &f32_pixels[0..3];
    let bottom = &f32_pixels[(96 * 95 * 4)..(96 * 95 * 4 + 3)];
    assert_ne!(top, bottom, "readback must include a varied sky gradient");
    assert!(top[2] > top[0], "day sky should be blue: {top:?}");
    let max_delta = f32_pixels
        .iter()
        .zip(f16_pixels.iter())
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap();
    assert!(
        max_delta <= 2,
        "day sky precision delta was {max_delta} LSB"
    );
}
