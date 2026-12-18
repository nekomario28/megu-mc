// SPDX-License-Identifier: LGPL-3.0-or-later
//! Focused CPU/naga contract tests for the standalone crack overlay pass.
//!
//! The oracles are the vanilla 1.21.1 bytecode facts this pass reproduces:
//! `CRUMBLING_TRANSPARENCY` (`blendFuncSeparate(DST_COLOR, SRC_COLOR, ONE,
//! ZERO)`), `rendertype_crumbling.fsh`'s `a < 0.1` discard,
//! `POLYGON_OFFSET_LAYERING`'s `polygonOffset(-1, -10)`, and
//! `SheetedDecalTextureGenerator.setNormal`'s block-local decal projection
//! composed with `Direction.getRotation()`.

use megu_client_gpu::crack_overlay_pass::{
    crack_decal_uv, crack_face_for_normal, crack_fallback_cube, crack_quad_from_model, crack_quads,
    crack_strip_uv, pack_destroy_stage_strip, procedural_destroy_stage_rgba, CrackUniforms,
    CrackVertex, CRACK_ALPHA_DISCARD, CRACK_BLEND, CRACK_DEPTH_BIAS, CRACK_OVERLAY_WGSL,
    CRACK_STAGE_COUNT, CRACK_STAGE_MAX,
};
use megu_client_gpu::vanilla_world_assets::{DecodedRgbaTexture, VanillaWorldAssets};
use megu_client_mesh::{BakedModelQuad, Direction};
use wgpu::naga::front::wgsl;
use wgpu::naga::valid::{Capabilities, ValidationFlags, Validator};
use wgpu::naga::ShaderStage;

fn patterned_stage(stage: u8, width: u32, height: u32) -> DecodedRgbaTexture {
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        for x in 0..width {
            rgba.extend_from_slice(&[stage * 10 + x as u8, y as u8, 100 + stage, 200 + stage]);
        }
    }
    DecodedRgbaTexture {
        width,
        height,
        rgba,
        from_jar: true,
    }
}

fn patterned_assets(width: u32, height: u32) -> VanillaWorldAssets {
    let mut assets = VanillaWorldAssets::fallback();
    assets.destroy_stages =
        std::array::from_fn(|stage| patterned_stage(stage as u8, width, height));
    assets
}

fn strip_pixel(strip: &[u8], strip_width: u32, x: u32, y: u32) -> [u8; 4] {
    let at = (y as usize * strip_width as usize + x as usize) * 4;
    strip[at..at + 4].try_into().expect("RGBA pixel")
}

fn alpha_coverage(rgba: &[u8]) -> usize {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .filter(|pixel| pixel[3] != 0)
        .count()
}

/// One axis-aligned model quad, built the way the baker emits them (outward
/// counterclockwise, block-local positions).
fn axis_quad(normal: [f32; 3], positions: [[f32; 3]; 4]) -> BakedModelQuad {
    BakedModelQuad {
        positions,
        normal,
        texture: std::sync::Arc::from("minecraft:block/stone"),
        texture_id: 0,
        // Deliberately not the decal layout: the overlay must ignore these.
        uv: [[0.0, 0.0], [16.0, 0.0], [16.0, 16.0], [0.0, 16.0]],
        cullface: None,
        tintindex: -1,
        shade: true,
    }
}

/// The six faces of `[min, max]`, oriented like the vanilla cube model.
fn box_quads(min: [f32; 3], max: [f32; 3]) -> Vec<BakedModelQuad> {
    let [x0, y0, z0] = min;
    let [x1, y1, z1] = max;
    vec![
        axis_quad(
            [0.0, -1.0, 0.0],
            [[x0, y0, z0], [x1, y0, z0], [x1, y0, z1], [x0, y0, z1]],
        ),
        axis_quad(
            [0.0, 1.0, 0.0],
            [[x0, y1, z0], [x1, y1, z0], [x1, y1, z1], [x0, y1, z1]],
        ),
        axis_quad(
            [0.0, 0.0, -1.0],
            [[x1, y0, z0], [x0, y0, z0], [x0, y1, z0], [x1, y1, z0]],
        ),
        axis_quad(
            [0.0, 0.0, 1.0],
            [[x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1]],
        ),
        axis_quad(
            [-1.0, 0.0, 0.0],
            [[x0, y0, z0], [x0, y0, z1], [x0, y1, z1], [x0, y1, z0]],
        ),
        axis_quad(
            [1.0, 0.0, 0.0],
            [[x1, y0, z1], [x1, y0, z0], [x1, y1, z0], [x1, y1, z1]],
        ),
    ]
}

#[test]
fn crack_overlay_wgsl_validates_with_real_naga() {
    let module = wgsl::parse_str(CRACK_OVERLAY_WGSL).unwrap_or_else(|error| {
        panic!(
            "crack overlay WGSL parse failed:\n{}",
            error.emit_to_string(CRACK_OVERLAY_WGSL)
        )
    });
    Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .unwrap_or_else(|error| panic!("crack overlay WGSL validation failed:\n{error}"));

    assert!(module
        .entry_points
        .iter()
        .any(|entry| entry.stage == ShaderStage::Vertex && entry.name == "vs_crack_overlay"));
    assert!(module
        .entry_points
        .iter()
        .any(|entry| entry.stage == ShaderStage::Fragment && entry.name == "fs_crack_overlay"));
}

#[test]
fn crack_blend_is_vanilla_crumbling_transparency_multiply() {
    // `blendFuncSeparate(DST_COLOR, SRC_COLOR, ONE, ZERO)`: GL evaluates
    // `src·Fsrc + dst·Fdst`, i.e. `2·src·dst`, and passes the texel alpha
    // through untouched.
    assert_eq!(
        CRACK_BLEND.color,
        wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::Dst,
            dst_factor: wgpu::BlendFactor::Src,
            operation: wgpu::BlendOperation::Add,
        }
    );
    assert_eq!(
        CRACK_BLEND.alpha,
        wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::Zero,
            operation: wgpu::BlendOperation::Add,
        }
    );
    // The audited source-alpha blend must not come back.
    assert_ne!(CRACK_BLEND.color.src_factor, wgpu::BlendFactor::SrcAlpha);
    assert_ne!(
        CRACK_BLEND.color.dst_factor,
        wgpu::BlendFactor::OneMinusSrcAlpha
    );
}

#[test]
fn crack_depth_state_is_the_vanilla_polygon_offset_not_an_inflated_hull() {
    assert_eq!(CRACK_DEPTH_BIAS.constant, -10);
    assert_eq!(CRACK_DEPTH_BIAS.slope_scale, -1.0);
    assert_eq!(CRACK_DEPTH_BIAS.clamp, 0.0);
    // `ScreenSpaceAmbientOcclusion`-style inflation is gone: the vertex struct
    // carries only world position and the projected UV.
    assert_eq!(std::mem::size_of::<CrackVertex>(), 20);
}

#[test]
fn crack_fragment_discards_below_the_vanilla_coverage_threshold() {
    // `rendertype_crumbling.fsh`: `if (color.a < 0.1) discard;` — the real
    // destroy stages keep their untracked pixels at alpha 1/255, so without
    // this test they would multiply the whole block.
    assert_eq!(CRACK_ALPHA_DISCARD, 0.1);
    assert!(CRACK_OVERLAY_WGSL.contains("texel.a < 0.1"));
    assert!(CRACK_OVERLAY_WGSL.contains("discard"));
    // No stage strip indexing and no model UVs remain in the shader.
    assert!(!CRACK_OVERLAY_WGSL.contains("local_uv"));
    assert!(!CRACK_OVERLAY_WGSL.contains("block_origin_stage"));
}

#[test]
fn uniform_writer_stays_exactly_one_view_projection_matrix() {
    assert_eq!(std::mem::size_of::<CrackUniforms>(), 64);
    let identity = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    assert_eq!(
        CrackUniforms {
            view_proj: identity
        }
        .view_proj,
        identity
    );
}

#[test]
fn destroy_stage_strip_packs_all_ten_stages_left_to_right() {
    let assets = patterned_assets(4, 2);
    let strip = pack_destroy_stage_strip(&assets);

    assert_eq!(strip.tile_width, 4);
    assert_eq!(strip.width, 40);
    assert_eq!(strip.height, 2);
    assert_eq!(strip.rgba.len(), 40 * 2 * 4);
    assert_eq!(strip.fallback_stages, [false; 10]);

    for stage in 0..10u32 {
        for y in 0..2u32 {
            for x in 0..4u32 {
                assert_eq!(
                    strip_pixel(&strip.rgba, strip.width, stage * 4 + x, y),
                    [
                        stage as u8 * 10 + x as u8,
                        y as u8,
                        100 + stage as u8,
                        200 + stage as u8,
                    ],
                    "stage {stage} pixel ({x}, {y})"
                );
            }
        }
    }
}

#[test]
fn blank_destroy_stage_uses_visible_procedural_fallback_in_strip() {
    let mut assets = patterned_assets(4, 2);
    assets.destroy_stages[3] = DecodedRgbaTexture {
        width: 4,
        height: 2,
        rgba: vec![0; 4 * 2 * 4],
        from_jar: false,
    };

    let strip = pack_destroy_stage_strip(&assets);
    assert_eq!(strip.width, 40);
    assert!(strip.fallback_stages[3]);
    assert_eq!(
        strip.fallback_stages.iter().filter(|used| **used).count(),
        1
    );
    let fallback_alpha = (0..2u32)
        .flat_map(|y| (12..16u32).map(move |x| (x, y)))
        .filter(|(x, y)| strip_pixel(&strip.rgba, strip.width, *x, *y)[3] != 0)
        .count();
    assert!(fallback_alpha > 0, "blank stage must become visible");
    assert_eq!(
        strip_pixel(&strip.rgba, strip.width, 2 * 4 + 1, 1),
        [21, 1, 102, 202],
        "neighbouring real stages must remain exact"
    );
}

#[test]
fn procedural_fallback_cracks_increase_in_nested_coverage() {
    let mut previous_count = 0;
    let mut previous_active = vec![false; 16 * 16];
    for stage in 0..10u8 {
        let rgba = procedural_destroy_stage_rgba(stage, 16, 16);
        assert_eq!(rgba.len(), 16 * 16 * 4);
        let count = alpha_coverage(&rgba);
        assert!(count > 0, "stage {stage} must not be empty");
        assert!(
            count > previous_count,
            "stage {stage} coverage {count} must exceed previous {previous_count}"
        );
        for (index, was_active) in previous_active.iter().copied().enumerate() {
            assert!(
                !was_active || rgba[index * 4 + 3] != 0,
                "stage {stage} must retain every crack pixel from earlier stages"
            );
        }
        previous_count = count;
        previous_active = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| pixel[3] != 0)
            .collect();
    }

    let stage9 = procedural_destroy_stage_rgba(9, 16, 16);
    for y in 0..16usize {
        let row_coverage = (0..16usize)
            .filter(|x| stage9[(y * 16 + x) * 4 + 3] != 0)
            .count();
        assert!(
            row_coverage < 16,
            "fracture stage 9 must not fill scanline row {y}"
        );
    }
}

#[test]
fn loader_fallback_assets_are_replaced_with_increasing_fracture_fallback() {
    let assets = VanillaWorldAssets::fallback();
    let strip = pack_destroy_stage_strip(&assets);
    assert_eq!(strip.width, 160);
    assert_eq!(strip.height, 16);
    assert_eq!(strip.fallback_stages, [true; 10]);

    let mut previous = 0;
    for stage in 0..10u32 {
        let count = (0..16u32)
            .flat_map(|y| (stage * 16..stage * 16 + 16).map(move |x| (x, y)))
            .filter(|(x, y)| strip_pixel(&strip.rgba, strip.width, *x, *y)[3] != 0)
            .count();
        assert!(count > previous, "stage {stage} coverage must increase");
        previous = count;
    }
}

#[test]
fn nearest_face_uses_vanilla_direction_order_and_dot_product() {
    assert_eq!(crack_face_for_normal([0.0, 1.0, 0.0]), Direction::Up);
    assert_eq!(crack_face_for_normal([0.0, -1.0, 0.0]), Direction::Down);
    assert_eq!(crack_face_for_normal([0.0, 0.0, -1.0]), Direction::North);
    assert_eq!(crack_face_for_normal([0.0, 0.0, 1.0]), Direction::South);
    assert_eq!(crack_face_for_normal([-1.0, 0.0, 0.0]), Direction::West);
    assert_eq!(crack_face_for_normal([1.0, 0.0, 0.0]), Direction::East);
    // A tilted element normal still resolves to the dominant axis.
    assert_eq!(
        crack_face_for_normal([0.2, 0.9, -0.1]),
        Direction::Up,
        "the largest dot product wins"
    );
    // A zero normal matches Vanilla's `Float.MIN_VALUE` seed: `DOWN` stays.
    assert_eq!(crack_face_for_normal([0.0; 3]), Direction::Down);
}

/// f32 `sin_cos` carries the same rounding Vanilla's `Quaternionf` math does
/// (`sin(π) ≈ -8.7e-8`), so projections compare within a texel-per-million.
const UV_EPSILON: f32 = 1e-5;

#[track_caller]
fn assert_uv(actual: [f32; 2], expected: [f32; 2]) {
    assert!(
        (actual[0] - expected[0]).abs() <= UV_EPSILON
            && (actual[1] - expected[1]).abs() <= UV_EPSILON,
        "decal uv {actual:?} != {expected:?}"
    );
}

#[test]
fn decal_uv_is_a_block_local_projection_per_face() {
    // `worldPos.rotateY(π).rotateX(−π/2).rotate(dir.getRotation())` with
    // `uv = (−x, −y)`; these are the closed forms of that composition.
    let corner = [0.25, 0.5, 0.75];
    assert_uv(crack_decal_uv(corner, Direction::Down), [0.25, -0.75]);
    assert_uv(crack_decal_uv(corner, Direction::Up), [0.25, 0.75]);
    assert_uv(crack_decal_uv(corner, Direction::North), [-0.25, -0.5]);
    assert_uv(crack_decal_uv(corner, Direction::South), [0.25, -0.5]);
    assert_uv(crack_decal_uv(corner, Direction::West), [-0.75, -0.5]);
    assert_uv(crack_decal_uv(corner, Direction::East), [0.75, -0.5]);
}

#[test]
fn decal_uv_rotates_with_the_face_at_one_corner() {
    // The audit's oracle: the same block-local corner must project to
    // different coordinates on +Y and +X.
    let corner = [0.25, 1.0, 0.75];
    let up = crack_decal_uv(corner, Direction::Up);
    let east = crack_decal_uv(corner, Direction::East);
    assert_uv(up, [0.25, 0.75]);
    assert_uv(east, [0.75, -1.0]);
    assert!(
        (up[0] - east[0]).abs() > 0.1,
        "the two faces must not share a texel frame"
    );
}

#[test]
fn decal_pattern_has_one_period_per_block() {
    // `textureScale = 1.0`, so moving one block along any axis reproduces the
    // same wrapped texel — the pattern tiles at block scale, not face scale.
    let base = crack_strip_uv(crack_decal_uv([0.25, 0.5, 0.75], Direction::Up), 6);
    let shifted = crack_strip_uv(crack_decal_uv([1.25, 2.5, 3.75], Direction::Up), 6);
    assert_uv(base, shifted);
    // Half a block moves the sample by half a tile (8 of the 16 stage texels),
    // so the period really is one block rather than one face.
    let half = crack_strip_uv(crack_decal_uv([0.75, 0.5, 0.75], Direction::Up), 6);
    assert!((base[0] - half[0]).abs() > 0.04);
}

#[test]
fn strip_uv_selects_the_stage_tile_and_wraps_negative_decal_coordinates() {
    assert_uv(crack_strip_uv([0.5, 0.5], 0), [0.05, 0.5]);
    assert_uv(crack_strip_uv([0.5, 0.5], 9), [0.95, 0.5]);
    // `Direction::Down`/`West`/`North` project negative x and/or y; the GL
    // `REPEAT` wrap must land inside the same tile, never in the neighbour.
    assert_uv(crack_strip_uv([-0.25, -0.5], 4), [0.475, 0.5]);
    assert_uv(crack_strip_uv([-1.25, -1.5], 4), [0.475, 0.5]);
    // Out-of-range stages clamp to the last Vanilla destroy type.
    assert_eq!(
        crack_strip_uv([0.5, 0.5], 250),
        crack_strip_uv([0.5, 0.5], 9)
    );
    assert_eq!(CRACK_STAGE_COUNT, 10);
    assert_eq!(CRACK_STAGE_MAX, 9);
}

#[test]
fn model_uvs_are_discarded_in_favour_of_the_projection() {
    let positions = [
        [0.0, 1.0, 0.0],
        [1.0, 1.0, 0.0],
        [1.0, 1.0, 1.0],
        [0.0, 1.0, 1.0],
    ];
    let mut first = axis_quad([0.0, 1.0, 0.0], positions);
    let mut second = axis_quad([0.0, 1.0, 0.0], positions);
    second.uv = [[3.0, 7.0], [9.0, 1.0], [5.0, 5.0], [2.0, 8.0]];
    second.texture = std::sync::Arc::from("minecraft:block/dirt");
    first.tintindex = 2;
    assert_eq!(
        crack_quad_from_model(&first),
        crack_quad_from_model(&second),
        "the decal ignores model UVs, textures and tint"
    );
    let projected = crack_quad_from_model(&first);
    assert_uv(projected.uv[0], [0.0, 0.0]);
    assert_eq!(projected.positions, positions);
}

#[test]
fn full_cube_state_projects_six_quads_twenty_four_vertices() {
    let quads = crack_quads(&box_quads([0.0; 3], [1.0; 3]));
    assert_eq!(quads.len(), 6);
    for quad in &quads {
        for uv in quad.uv {
            // Block-local projection stays inside one texture period.
            assert!(
                (-1.0 - UV_EPSILON..=1.0 + UV_EPSILON).contains(&uv[0]),
                "u {uv:?} out of range"
            );
            assert!(
                (-1.0 - UV_EPSILON..=1.0 + UV_EPSILON).contains(&uv[1]),
                "v {uv:?} out of range"
            );
        }
    }
}

#[test]
fn bottom_slab_keeps_its_own_shape_instead_of_an_inflated_cube() {
    // The audit's oracle: a bottom slab must crack only its own six quads, and
    // every corner must stay inside `y ∈ [0, 0.5]` — no `[-0.003, 1.003]` hull.
    let slab = crack_quads(&box_quads([0.0, 0.0, 0.0], [1.0, 0.5, 1.0]));
    assert_eq!(slab.len(), 6);
    for quad in &slab {
        for position in quad.positions {
            assert!(
                (0.0..=0.5).contains(&position[1]),
                "slab crack corner {position:?} left the slab"
            );
        }
    }
    // The top face is projected with the +Y frame, so its v is the slab's own
    // half-block `z`, not a stretched `0..1` model UV.
    let top = slab
        .iter()
        .find(|quad| quad.positions.iter().all(|position| position[1] == 0.5))
        .expect("slab top face");
    assert_uv(top.uv[0], [0.0, 0.0]);
    assert_uv(top.uv[2], [1.0, 1.0]);
}

#[test]
fn stair_shaped_state_projects_one_quad_per_model_element_face() {
    // Two boxes: the bottom step and the upper half-step.
    let mut quads = box_quads([0.0, 0.0, 0.0], [1.0, 0.5, 1.0]);
    quads.extend(box_quads([0.5, 0.5, 0.0], [1.0, 1.0, 1.0]));
    let projected = crack_quads(&quads);
    assert_eq!(projected.len(), 12, "one decal quad per model face");
    // The step's vertical face at x = 0.5 keeps its own geometry.
    assert!(projected.iter().any(|quad| quad
        .positions
        .iter()
        .all(|position| (position[0] - 0.5).abs() < f32::EPSILON)));
}

#[test]
fn empty_model_state_draws_no_crack_overlay() {
    // Chests, beds, banners and shulker boxes resolve to element-less models;
    // Vanilla's `renderBatched` early-out draws nothing for them either.
    assert!(crack_quads(&[]).is_empty());
}

#[test]
fn fallback_cube_covers_one_block_with_per_face_projection() {
    // Only reachable without a block-model catalog: a session that failed to
    // load the Vanilla JAR still shows break progress.
    let cube = crack_fallback_cube();
    assert_eq!(cube.len(), 6);
    let mut uv_frames = Vec::new();
    for quad in &cube {
        for position in quad.positions {
            assert!(position.iter().all(|axis| (0.0..=1.0).contains(axis)));
        }
        uv_frames.push(quad.uv);
    }
    // No two faces share the same UV frame: the top and the two side faces all
    // project the shared corner `(0, 1, 0)` differently.
    assert!(uv_frames
        .iter()
        .enumerate()
        .all(|(index, frame)| uv_frames.iter().skip(index + 1).all(|other| frame != other)));
}
