// SPDX-License-Identifier: LGPL-3.0-or-later

use megu_client_gpu::aligned_copy_bytes_per_row;
use megu_client_gpu::renderer::{
    probe_adapters, request_gpu_device, skip_without_gpu, FirstPersonUseKind, FirstPersonViewmodel,
};
use megu_client_gpu::viewmodel_pass::{
    build_viewmodel_geometry, viewmodel_pose, viewmodel_transform_chain, ArmModel,
    FirstPersonViewmodelPass, HandTransformOp, ViewmodelGeometryInfo, ViewmodelGeometryKind,
    ViewmodelPose, ViewmodelVertex, VIEWMODEL_MAX_INDICES, VIEWMODEL_MAX_VERTICES, VIEWMODEL_WGSL,
};
use megu_client_mesh::RenderBackendPreference;
use wgpu::naga::front::wgsl;
use wgpu::naga::valid::{Capabilities, ValidationFlags, Validator};
use wgpu::naga::ShaderStage;

const _: () = {
    assert!(VIEWMODEL_MAX_VERTICES >= 256);
    assert!(VIEWMODEL_MAX_INDICES >= 384);
};

fn compile_and_validate(source: &str) -> wgpu::naga::Module {
    let module = wgsl::parse_str(source)
        .unwrap_or_else(|err| panic!("naga parse failed:\n{}", err.emit_to_string(source)));
    Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .unwrap_or_else(|err| panic!("naga validation failed:\n{}", err.emit_to_string(source)));
    module
}

fn has_entry_point(module: &wgpu::naga::Module, stage: ShaderStage, name: &str) -> bool {
    module
        .entry_points
        .iter()
        .any(|entry| entry.stage == stage && entry.name == name)
}

fn viewmodel(held_item_name: Option<&str>, is_block: bool) -> FirstPersonViewmodel {
    FirstPersonViewmodel {
        main_hand_left: false,
        skin_parts: 0,
        visible: true,
        held_item_name: held_item_name.map(str::to_string),
        held_color_rgb: [1.0; 3],
        is_block,
        swing_progress: 0.0,
        use_ticks: 0.0,
        use_duration_ticks: 0.0,
        scoping: false,
        using_kind: FirstPersonUseKind::None,
        walk_bob_x: 0.0,
        walk_bob_y: 0.0,
        equip_progress: 1.0,
    }
}

fn build(
    vm: &FirstPersonViewmodel,
) -> (
    ViewmodelGeometryInfo,
    [ViewmodelVertex; VIEWMODEL_MAX_VERTICES],
    [u16; VIEWMODEL_MAX_INDICES],
) {
    let mut vertices = [ViewmodelVertex::default(); VIEWMODEL_MAX_VERTICES];
    let mut indices = [0; VIEWMODEL_MAX_INDICES];
    let info = build_viewmodel_geometry(
        vm,
        16.0 / 9.0,
        Some([0.0, 0.0, 1.0, 1.0]),
        0.0,
        &mut vertices,
        &mut indices,
    )
    .expect("visible viewmodel must emit geometry");
    (info, vertices, indices)
}

/// The off-hand pass's geometry. It only ever draws an equipped off-hand item
/// — vanilla's `renderArmWithItem` has no empty-off-hand arm, the bare arm is
/// the main hand's — so the bare-arm cases go through [`build`].
fn build_off_hand(
    vm: &FirstPersonViewmodel,
) -> (
    ViewmodelGeometryInfo,
    [ViewmodelVertex; VIEWMODEL_MAX_VERTICES],
    [u16; VIEWMODEL_MAX_INDICES],
) {
    use megu_client_gpu::viewmodel_pass::build_offhand_viewmodel_geometry;

    let mut vertices = [ViewmodelVertex::default(); VIEWMODEL_MAX_VERTICES];
    let mut indices = [0; VIEWMODEL_MAX_INDICES];
    let info = build_offhand_viewmodel_geometry(vm, 16.0 / 9.0, 0.0, &mut vertices, &mut indices)
        .expect("visible off-hand viewmodel must emit geometry");
    (info, vertices, indices)
}

fn pose(vm: &FirstPersonViewmodel, time_secs: f32) -> ViewmodelPose {
    viewmodel_pose(vm, 16.0 / 9.0, time_secs)
}

/// Vanilla writes the hand angles in degrees and records them in radians as
/// `degrees * PI / 180`.
fn deg(degrees: f32) -> f32 {
    degrees * std::f32::consts::PI / 180.0
}

fn assert_translate_near(op: HandTransformOp, expected: [f32; 3]) {
    let HandTransformOp::Translate(actual) = op else {
        panic!("expected Translate({expected:?}), got {op:?}");
    };
    for (actual, expected) in actual.into_iter().zip(expected) {
        assert!(
            (actual - expected).abs() < 1e-5,
            "expected Translate({expected:?}), got {actual:?}"
        );
    }
}

/// Compare two summary poses, allowing for the float noise the chain's
/// rotations leave in the Euler decomposition and the column norms.
fn assert_pose_matches(actual: ViewmodelPose, expected: ViewmodelPose) {
    assert_eq!(actual.translation, expected.translation);
    for (actual, expected) in actual
        .rotation
        .iter()
        .chain(actual.scale.iter())
        .zip(expected.rotation.iter().chain(expected.scale.iter()))
    {
        assert!((actual - expected).abs() < 1e-6, "{actual} != {expected}");
    }
}

#[test]
fn viewmodel_wgsl_compiles_with_real_naga() {
    let module = compile_and_validate(VIEWMODEL_WGSL);
    assert!(has_entry_point(&module, ShaderStage::Vertex, "vs_main"));
    assert!(has_entry_point(&module, ShaderStage::Fragment, "fs_main"));
    assert!(VIEWMODEL_WGSL.contains("@binding(1) var surface_texture"));
    assert!(VIEWMODEL_WGSL.contains("@binding(2) var surface_sampler"));
    assert!(VIEWMODEL_WGSL.contains("@binding(3) var glint_texture"));
    assert!(wgsl::parse_str("@fragment fn fs_main() -> vec4<f32> { return missing; }").is_err());
}

#[test]
fn bare_arm_block_and_item_geometry_are_finite_indexed_cuboids() {
    for (mut vm, expected_kind, off_hand) in [
        // The bare arm is the main hand's, so it goes through the main pass.
        (viewmodel(None, false), ViewmodelGeometryKind::BareArm, false),
        (
            viewmodel(Some("minecraft:stone"), true),
            ViewmodelGeometryKind::HeldBlock,
            false,
        ),
        (
            viewmodel(Some("minecraft:iron_sword"), false),
            ViewmodelGeometryKind::HeldItem,
            false,
        ),
    ] {
        vm.walk_bob_x = 0.01;
        vm.walk_bob_y = -0.01;
        let (info, vertices, indices) = if off_hand {
            build_off_hand(&vm)
        } else {
            build(&vm)
        };
        assert_eq!(info.kind, expected_kind);
        assert_eq!(info.vertex_count, 24);
        assert_eq!(info.index_count, 36);
        assert_eq!(info.index_count % 3, 0);
        for vertex in &vertices[..info.vertex_count] {
            assert!(vertex.position.iter().all(|v| v.is_finite()));
            assert!(vertex
                .uv
                .iter()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
            assert!(vertex.color.iter().all(|v| v.is_finite() && *v >= 0.0));
        }
        for index in &indices[..info.index_count] {
            assert!((*index as usize) < info.vertex_count);
        }
        let xs: Vec<f32> = vertices[..info.vertex_count]
            .iter()
            .map(|vertex| vertex.position[0])
            .collect();
        let ys: Vec<f32> = vertices[..info.vertex_count]
            .iter()
            .map(|vertex| vertex.position[1])
            .collect();
        let zs: Vec<f32> = vertices[..info.vertex_count]
            .iter()
            .map(|vertex| vertex.position[2])
            .collect();
        for axis in [xs, ys, zs] {
            let min = axis.iter().copied().fold(f32::INFINITY, f32::min);
            let max = axis.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            assert!(max - min > 0.005, "geometry collapsed on one axis");
        }
    }
}

#[test]
fn bare_arm_uses_neutral_directional_shade_with_its_own_hand_skin_uvs() {
    // The empty hand is the main hand's, so its geometry comes from the
    // main-hand pass; vanilla gives each physical arm its own sheet region —
    // `texOffs(40, 16)` right, `texOffs(32, 48)` left — so the expected rects
    // follow `main_hand_left`.
    for (main_hand_left, u, v) in [
        // Right-handed: the main hand is the physical right arm.
        (false, 40.0 / 64.0..=56.0 / 64.0, 16.0 / 64.0..=32.0 / 64.0),
        // Left-handed: the main hand is the physical left arm.
        (true, 32.0 / 64.0..=48.0 / 64.0, 48.0 / 64.0..=64.0 / 64.0),
    ] {
        let mut vm = viewmodel(None, false);
        vm.main_hand_left = main_hand_left;
        let (info, vertices, _indices) = build(&vm);
        let first = vertices[0];
        assert_eq!(info.kind, ViewmodelGeometryKind::BareArm);
        assert!((first.color[0] - first.color[1]).abs() < 1e-6);
        assert!((first.color[1] - first.color[2]).abs() < 1e-6);
        assert!(first.color[0] > 0.45 && first.color[0] <= 1.0);
        assert!((first.color[3] - 1.0).abs() < 1e-6);
        for vertex in &vertices[..info.vertex_count] {
            assert!(
                u.contains(&vertex.uv[0]),
                "unexpected bare arm U coordinate: {}",
                vertex.uv[0]
            );
            assert!(
                v.contains(&vertex.uv[1]),
                "unexpected bare arm V coordinate: {}",
                vertex.uv[1]
            );
        }
    }
}

#[test]
fn swing_animation_dips_forward_and_turns_inward() {
    let mut vm = viewmodel(Some("minecraft:iron_sword"), false);
    let rest = pose(&vm, 0.0);
    vm.swing_progress = 0.5;
    let swinging = pose(&vm, 0.0);
    // `applyItemArmAttackTransform` swings the item by
    // `(-0.4 sin(√p π), 0.2 sin(√p 2π), -0.2 sin(p π))` around the
    // `(0.56, -0.52, -0.72)` arm anchor, so mid swing drops the item toward
    // `-Z` and pulls it toward the off-hand.
    assert!(swinging.translation[2] < rest.translation[2] - 0.10);
    assert!(swinging.translation[0] < rest.translation[0] - 0.10);
    assert!(swinging.translation.iter().all(|v| v.is_finite()));
    // Only the charge tail scales the hand, so a swing keeps unit columns.
    assert!(
        swinging.scale.iter().all(|v| (v - 1.0).abs() < 1e-5),
        "swing must not scale the hand: {:?}",
        swinging.scale
    );
    // Vanilla's swing is `progress`-driven and holds no wall-clock term, so
    // the same progress instantiated at two times is the same pose.
    assert_eq!(pose(&vm, 0.0), pose(&vm, 9.5));
}

#[test]
fn walk_bob_and_equip_progress_move_the_viewmodel() {
    let mut vm = viewmodel(Some("minecraft:stone"), true);
    let rest = pose(&vm, 0.0);
    vm.walk_bob_x = 0.04;
    vm.walk_bob_y = -0.03;
    let bobbed = pose(&vm, 0.0);
    assert!(bobbed.translation[0] > rest.translation[0]);
    assert!(bobbed.translation[1] < rest.translation[1]);

    let mut lowering = viewmodel(Some("minecraft:stone"), true);
    lowering.equip_progress = 0.0;
    let lowered = pose(&lowering, 0.0);
    assert!(lowered.translation[1] < rest.translation[1] - 0.30);
}

#[test]
fn eat_and_drink_poses_reach_mouth_with_rhythmic_bob() {
    let resting = viewmodel(Some("minecraft:bread"), false);
    let rest = pose(&resting, 0.0);
    for using_kind in [FirstPersonUseKind::Eat, FirstPersonUseKind::Drink] {
        let mut vm = viewmodel(Some("minecraft:bread"), false);
        vm.using_kind = using_kind;
        // Nothing consumed yet: `1 - fraction^27` is `0`, so the eat branch
        // composes to the rest pose.
        assert_pose_matches(pose(&vm, 0.0), rest);
        // Half of a 32-tick use: `getUseDuration` of a plain food stack is
        // `(int) (eat_seconds * 20)` = 32, supplied as the snapshot input.
        vm.use_ticks = 16.0;
        vm.use_duration_ticks = 32.0;
        let using = pose(&vm, 0.0);
        // `applyEatOrDrinkTransform` is the ordered vanilla chain: remaining-
        // fraction chew jiggle, `(0.6, -0.5, 0) * (1 - fraction^27)`, the
        // 90/10/30 degree rotations, then `applyItemArmTransform`. The pose's
        // camera-space Z is a rotational composition, not a vanilla constant.
        assert!(using.translation[0] < rest.translation[0] - 0.5);
        let ops = viewmodel_transform_chain(&vm, ArmModel::Wide);
        let ops = ops.ops();
        assert_eq!(ops.len(), 8);
        assert_translate_near(ops[1], [0.0, 0.1, 0.0]);
        assert_translate_near(ops[2], [0.6, -0.5, 0.0]);
        assert_eq!(ops[3], HandTransformOp::RotateY(deg(90.0)));
        assert_eq!(ops[4], HandTransformOp::RotateX(deg(10.0)));
        assert_eq!(ops[5], HandTransformOp::RotateZ(deg(30.0)));
        assert_eq!(ops[6], HandTransformOp::Translate([0.56, -0.52, -0.72]));

        // The chew runs on the remaining use fraction, so two phases of the
        // bite give different poses.
        vm.use_ticks = 4.0;
        let munch_a = pose(&vm, 0.0).translation;
        vm.use_ticks = 12.0;
        let munch_b = pose(&vm, 0.0).translation;
        assert_ne!(munch_a, munch_b);
    }

    // `UseAnim.EAT` and `UseAnim.DRINK` share one vanilla branch.
    let mut eat = viewmodel(Some("minecraft:bread"), false);
    eat.using_kind = FirstPersonUseKind::Eat;
    eat.use_ticks = 16.0;
    eat.use_duration_ticks = 32.0;
    let mut drink = viewmodel(Some("minecraft:bread"), false);
    drink.using_kind = FirstPersonUseKind::Drink;
    drink.use_ticks = 16.0;
    drink.use_duration_ticks = 32.0;
    assert_pose_matches(pose(&eat, 0.0), pose(&drink, 0.0));
}

#[test]
fn bow_and_crossbow_pull_back_with_charge_tremor() {
    for (using_kind, full_ticks) in [
        (FirstPersonUseKind::BowDraw, 20.0),
        (FirstPersonUseKind::CrossbowCharge, 25.0),
    ] {
        let mut vm = viewmodel(Some("minecraft:bow"), false);
        vm.using_kind = using_kind;
        vm.use_ticks = full_ticks;
        let drawn = pose(&vm, 0.0);
        // The charge tail is `translate(charge * 0.04)` then
        // `scale(1, 1, 1 + charge * 0.2)` then the closing `Axis.YN` turn —
        // after the draw tilt and before the cuboid placement.
        let chain = viewmodel_transform_chain(&vm, ArmModel::Wide);
        let ops = chain.ops();
        assert_eq!(ops.len(), 11);
        assert_eq!(ops[0], HandTransformOp::Translate([0.0, 0.0, 0.0]));
        assert_eq!(
            ops[ops.len() - 4],
            HandTransformOp::Translate([0.0, 0.0, 0.04]),
            "a full charge pushes the item 0.04 along +Z"
        );
        assert_eq!(
            ops[ops.len() - 3],
            HandTransformOp::Scale([1.0, 1.0, 1.2]),
            "a full charge stretches the item 0.2 along Z"
        );
        assert!(matches!(ops[ops.len() - 2], HandTransformOp::RotateY(_)));
        assert_eq!(
            ops[ops.len() - 1],
            HandTransformOp::Translate([0.0, 0.0, 0.0])
        );
        // The closing `Axis.YN` turn happens *after* the `Z` stretch, so the
        // column norms are not the per-axis scale: `RotY(45°)` mixes the
        // stretched `Z` column with the unit `X` column, leaving both at
        // `√((1² + 1.2²) / 2)` while `Y` stays unit.
        let stretched = ((1.0 + 1.2 * 1.2) / 2.0_f32).sqrt();
        assert!(
            (drawn.scale[0] - stretched).abs() < 1e-4,
            "drawn X column: {}",
            drawn.scale[0]
        );
        assert!((drawn.scale[2] - stretched).abs() < 1e-4);
        assert!((drawn.scale[1] - 1.0).abs() < 1e-4, "the stretch keeps Y");

        // The tremor is `use`-tick driven: the wall clock no longer moves the
        // hand, and a half charge differs from a full one.
        assert_eq!(pose(&vm, 0.13), pose(&vm, 0.47));
        vm.use_ticks = full_ticks / 2.0;
        let half = pose(&vm, 0.0);
        assert_ne!(half.translation, drawn.translation);
        assert_ne!(half.scale, drawn.scale);
    }
}

#[test]
fn shield_guard_keeps_the_hand_and_the_trident_winds_up() {
    let mut shield = viewmodel(Some("minecraft:shield"), false);
    let rest = pose(&shield, 0.0);
    shield.using_kind = FirstPersonUseKind::ShieldBlock;
    shield.use_ticks = 25.0;
    // Vanilla's `BLOCK` branch adds only `applyItemArmTransform`; the raised
    // shield is drawn from `ShieldModel`, so the hand keeps the rest pose.
    assert_pose_matches(pose(&shield, 0.0), rest);

    let mut trident = viewmodel(Some("minecraft:trident"), false);
    let trident_rest = pose(&trident, 0.0);
    trident.using_kind = FirstPersonUseKind::TridentThrow;
    trident.use_ticks = 10.0;
    let wind_up = pose(&trident, 0.0);
    // The spear branch raises the trident, pulls it toward the off-hand and
    // pushes it out along the view axis.
    assert!(wind_up.translation[1] > trident_rest.translation[1] + 0.5);
    assert!(wind_up.translation[0] < trident_rest.translation[0] - 0.2);
    assert!(wind_up.rotation[0] < trident_rest.rotation[0] - 0.4);
    let ops = viewmodel_transform_chain(&trident, ArmModel::Wide);
    assert!(
        ops.ops().iter().any(|op| matches!(
            op,
            HandTransformOp::Translate(v)
                if (v[0] + 0.5).abs() < 1e-5
                    && (v[1] - 0.7).abs() < 1e-5
                    && (v[2] - 0.1).abs() < 1e-5
        )),
        "the spear branch must carry vanilla's (-0.5, 0.7, 0.1) wind-up"
    );
}

#[test]
fn enchanted_glint_uses_the_vanilla_texture_matrix() {
    // The pass no longer invents a scroll: the CPU hands it the vanilla
    // `setupGlintTexturing` matrix and the shader only rolls/scales the UV.
    assert!(VIEWMODEL_WGSL.contains("glint_enabled > 0.0"));
    assert!(VIEWMODEL_WGSL.contains("uniforms.glint_matrix.z"));
    // `rendertype_glint.fsh` emits `texel_srgb · fade` and the
    // `SRC_COLOR, ONE` blend squares the whole emission: the shader composes
    // `(texel · fade)²`, never the brighter `texel² · fade` that skips squaring
    // the fade.
    assert!(VIEWMODEL_WGSL.contains("glint_texel.rgb * fade"));
    assert!(VIEWMODEL_WGSL.contains("lift * lift"));
    assert!(!VIEWMODEL_WGSL.contains("glint_texel.rgb * glint_texel.rgb * fade"));
    assert!(
        !VIEWMODEL_WGSL.contains("shimmer"),
        "the invented shimmer must be gone"
    );
    // Vanilla has no sRGB pipeline, so the hand composes the foil in display
    // space and hands the `Rgba8UnormSrgb` attachment the linear argument of
    // exactly those bytes — not a linear-light addition, which would darken
    // the real purple mid-tones by the whole transfer function.
    assert!(
        VIEWMODEL_WGSL.contains("linear_to_srgb_rgb(color.rgb) + lift * lift"),
        "the glint must be added to the display value, like vanilla"
    );
    assert!(VIEWMODEL_WGSL.contains("srgb_to_linear_rgb(min(display, vec3<f32>(1.0)))"));
    assert!(!VIEWMODEL_WGSL.contains("color.rgb + lift * lift"));
    // The glint gets its own linear sampler; the icon surface keeps nearest.
    assert!(VIEWMODEL_WGSL.contains("@group(0) @binding(4) var glint_sampler: sampler;"));
    assert!(VIEWMODEL_WGSL.contains("textureSample(glint_texture, glint_sampler, glint_uv)"));
}

/// `Options.glintSpeed` / `Options.glintStrength` are forwarded into the pass
/// and default to the shipped pair, so the settings sliders have somewhere to
/// land without changing the appearance of a caller that never forwards them.
#[test]
fn glint_options_reach_the_viewmodel_pass() {
    if probe_adapters(RenderBackendPreference::Auto).is_empty() {
        skip_without_gpu("viewmodel glint options: no wgpu adapter available");
        return;
    }
    let ctx = request_gpu_device(RenderBackendPreference::Auto, None, None)
        .expect("probe found adapters but request_gpu_device failed");
    let mut pass = FirstPersonViewmodelPass::new(
        &ctx.device,
        wgpu::TextureFormat::Rgba8UnormSrgb,
        wgpu::TextureFormat::Depth32Float,
        ctx.pipeline_cache(),
    );
    assert_eq!(
        pass.glint_options(),
        (
            megu_client_mesh::glint::DEFAULT_GLINT_SPEED,
            megu_client_mesh::glint::DEFAULT_GLINT_STRENGTH
        ),
        "the pass ships the vanilla pair until a caller forwards its settings"
    );
    pass.set_glint_options(0.25, 1.0);
    assert_eq!(pass.glint_options(), (0.25, 1.0));
    // A value the slider cannot produce falls back to the shipped default
    // instead of freezing the foil.
    pass.set_glint_options(f32::NAN, 4.0);
    assert_eq!(
        pass.glint_options(),
        (megu_client_mesh::glint::DEFAULT_GLINT_SPEED, 1.0)
    );
}

#[test]
fn invisible_viewmodel_emits_no_geometry() {
    let mut vm = viewmodel(Some("minecraft:stone"), true);
    vm.visible = false;
    let mut vertices = [ViewmodelVertex::default(); VIEWMODEL_MAX_VERTICES];
    let mut indices = [0; VIEWMODEL_MAX_INDICES];
    assert!(
        build_viewmodel_geometry(&vm, 16.0 / 9.0, None, 0.0, &mut vertices, &mut indices,)
            .is_none()
    );
}

#[test]
fn pass_encodes_visible_pixels_on_real_headless_gpu_when_available() {
    if probe_adapters(RenderBackendPreference::Auto).is_empty() {
        skip_without_gpu("viewmodel GPU smoke: no wgpu adapter available");
        return;
    }
    let ctx = request_gpu_device(RenderBackendPreference::Auto, None, None)
        .expect("probe found adapters but request_gpu_device failed");
    let width = 64;
    let height = 64;
    let mut pass = FirstPersonViewmodelPass::new(
        &ctx.device,
        wgpu::TextureFormat::Rgba8Unorm,
        wgpu::TextureFormat::Depth32Float,
        ctx.pipeline_cache(),
    );
    assert_eq!(pass.vertex_capacity(), VIEWMODEL_MAX_VERTICES);
    assert_eq!(pass.index_capacity(), VIEWMODEL_MAX_INDICES);
    let surface_rgba = [220, 80, 40, 255].repeat(4);
    assert!(pass.upload_surface_texture(&ctx.device, &ctx.queue, 2, 2, &surface_rgba));
    assert_eq!(pass.surface_texture_size(), (2, 2));
    let glint_rgba = [180, 80, 255, 255].repeat(4);
    assert!(pass.upload_glint_texture(&ctx.device, &ctx.queue, 2, 2, &glint_rgba));
    assert_eq!(pass.glint_texture_size(), (2, 2));
    assert!(!pass.upload_surface_texture(&ctx.device, &ctx.queue, 3, 3, &[255; 4]));

    let target = ctx.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("viewmodel-test-target"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target_view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let depth = ctx.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("viewmodel-test-depth"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let depth_view = depth.create_view(&wgpu::TextureViewDescriptor::default());
    let mut encoder = ctx
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("viewmodel-test-encoder"),
        });
    let vm = viewmodel(Some("minecraft:iron_sword"), false);
    let error_scope = ctx.device.push_error_scope(wgpu::ErrorFilter::Validation);
    pass.encode(
        &ctx.queue,
        &mut encoder,
        &target_view,
        &depth_view,
        &vm,
        width as f32 / height as f32,
        [1.0; 3],
        Some([0.0, 0.0, 1.0, 1.0]),
        true,
        0.25,
    );
    let padded_bpr = aligned_copy_bytes_per_row(width);
    let readback = ctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("viewmodel-test-readback"),
        size: u64::from(padded_bpr) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &target,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_bpr),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    ctx.queue.submit([encoder.finish()]);
    if let Some(error) = pollster::block_on(error_scope.pop()) {
        panic!("viewmodel pass produced a wgpu validation error: {error}");
    }
    let slice = readback.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = tx.send(result);
    });
    ctx.device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_secs(30)),
        })
        .unwrap();
    rx.recv_timeout(std::time::Duration::from_secs(30))
        .unwrap()
        .unwrap();
    let mapped = slice.get_mapped_range().unwrap();
    let mut lit_pixels = 0usize;
    for row in 0..height as usize {
        let start = row * padded_bpr as usize;
        for pixel in mapped[start..start + width as usize * 4].as_chunks::<4>().0 {
            if pixel[3] != 0 && pixel[..3].iter().any(|channel| *channel != 0) {
                lit_pixels += 1;
            }
        }
    }
    drop(mapped);
    readback.unmap();
    assert!(
        lit_pixels > 16,
        "viewmodel pass must rasterize visible pixels, got {lit_pixels}"
    );
}

#[test]
fn fixed_capacity_and_encode_shape_satisfy_zero_allocation_contract() {
    let source = include_str!("../../src/viewmodel_pass.rs");
    let encode_start = source
        .find("pub fn encode(")
        .expect("encode method must exist");
    let encode_tail = &source[encode_start..];
    let encode_end = encode_tail
        .find("\n    fn rebuild_bind_group")
        .expect("encode method end must be locatable");
    let encode_body = &encode_tail[..encode_end];
    assert!(!encode_body.contains("Vec"));
    assert!(!encode_body.contains("create_buffer"));
    assert!(!encode_body.contains("create_texture"));
    assert!(!encode_body.contains("create_render_pipeline"));
}

#[test]
fn offhand_geometry_reflects_the_held_item_and_preserves_winding() {
    use megu_client_gpu::viewmodel_pass::build_offhand_viewmodel_geometry;

    let mut vm = FirstPersonViewmodel {
        main_hand_left: false,
        skin_parts: 0,
        visible: true,
        held_item_name: Some("minecraft:shield".into()),
        equip_progress: 1.0,
        ..FirstPersonViewmodel::default()
    };
    let mut right_vertices = [ViewmodelVertex::default(); VIEWMODEL_MAX_VERTICES];
    let mut left_vertices = right_vertices;
    let mut right_indices = [0; VIEWMODEL_MAX_INDICES];
    let mut left_indices = right_indices;
    let aspect = 16.0 / 9.0;
    let right = build_viewmodel_geometry(
        &vm,
        aspect,
        None,
        0.0,
        &mut right_vertices,
        &mut right_indices,
    )
    .unwrap();
    let left =
        build_offhand_viewmodel_geometry(&vm, aspect, 0.0, &mut left_vertices, &mut left_indices)
            .unwrap();
    assert_eq!(left.vertex_count, right.vertex_count);
    assert_eq!(left.index_count, right.index_count);
    assert!(left.pose.translation[0] < 0.0);
    // The exact vanilla composition mirrors the chain, not the emitted
    // geometry, so the left hand renders the mirror *image* of the right:
    // the same triangles at x-negated positions, as a set. Per-vertex
    // correspondence does not hold — the mirror permutation inside the
    // cuboid is vanilla's model-space reflection, not a re-emission.
    let quantize = |v: &ViewmodelVertex| {
        [
            (v.position[0] * 4096.0).round() as i64,
            (v.position[1] * 4096.0).round() as i64,
            (v.position[2] * 4096.0).round() as i64,
        ]
    };
    let mut right_mirrored: Vec<_> = right_vertices[..right.vertex_count]
        .iter()
        .map(|v| {
            let mut q = quantize(v);
            q[0] = -q[0];
            q
        })
        .collect();
    let mut left_positions: Vec<_> = left_vertices[..left.vertex_count].iter().map(quantize).collect();
    right_mirrored.sort();
    left_positions.sort();
    for v in &left_vertices[..left.vertex_count] {
        assert!(v.position.iter().all(|x| x.is_finite()));
    }
    assert_eq!(left_positions, right_mirrored);
    for (left, right) in left_vertices[..left.vertex_count]
        .iter()
        .zip(&right_vertices[..right.vertex_count])
    {
        assert_eq!(left.uv, right.uv);
    }
    // The mirror conjugation is orientation-preserving, so the winding is
    // preserved by the composition itself rather than by an index swap.
    assert_eq!(
        left_indices[..left.index_count],
        right_indices[..right.index_count]
    );

    vm.using_kind = FirstPersonUseKind::ShieldBlock;
    vm.use_ticks = 25.0;
    let raised =
        build_offhand_viewmodel_geometry(&vm, aspect, 0.0, &mut left_vertices, &mut left_indices)
            .unwrap();
    // Vanilla's `BLOCK` branch adds only `applyItemArmTransform` and draws the
    // raised shield from `ShieldModel`, so the left-hand chain still lands on
    // the rest pose instead of an invented raise.
    assert_pose_matches(raised.pose, left.pose);
}

/// The pass draws vanilla's ordered `PoseStack` chain, so the pipeline is
/// `bob → ItemInHandRenderer chain → model placement`, operation for
/// operation.
///
/// Order is the contract: `translate(-1, 3.6, 3.5)` is a translation in the
/// frame the preceding rotations produce, so a reordered chain is a different
/// pose even when it flattens to a similar summary.
#[test]
fn hand_transform_pipeline_keeps_the_vanilla_operation_order() {
    let bare = viewmodel(None, false);
    let bare_chain = viewmodel_transform_chain(&bare, ArmModel::Wide);
    let ops = bare_chain.ops();
    // `renderPlayerArm`: root translate, `RotY(45)`, the swing `RotY`/`RotZ`,
    // `translate(-1, 3.6, 3.5)`, `RotZ(120)`, `RotX(200)`, `RotY(-135)`,
    // `translate(5.6, 0, 0)`, then the `(-5, 2, 0)` wide-arm pivot.
    assert_eq!(ops.len(), 11);
    assert_eq!(ops[0], HandTransformOp::Translate([0.0, 0.0, 0.0]), "bob");
    assert_eq!(
        ops[1],
        HandTransformOp::Translate([0.64000005, -0.6, -0.71999997])
    );
    assert_eq!(ops[2], HandTransformOp::RotateY(deg(45.0)));
    assert_eq!(ops[3], HandTransformOp::RotateY(0.0));
    assert_eq!(ops[4], HandTransformOp::RotateZ(0.0));
    assert_eq!(ops[5], HandTransformOp::Translate([-1.0, 3.6, 3.5]));
    assert_eq!(ops[6], HandTransformOp::RotateZ(deg(120.0)));
    assert_eq!(ops[7], HandTransformOp::RotateX(deg(200.0)));
    assert_eq!(ops[8], HandTransformOp::RotateY(deg(-135.0)));
    assert_eq!(ops[9], HandTransformOp::Translate([5.6, 0.0, 0.0]));
    assert_eq!(ops[10], HandTransformOp::Translate([-0.375, 0.375, 0.0]));

    // A held item is `bob → swing translate → applyItemArmTransform →
    // applyItemArmAttackTransform (RotY, RotZ, RotX, RotY) → placement`.
    let held = viewmodel(Some("minecraft:iron_sword"), false);
    let held_chain = viewmodel_transform_chain(&held, ArmModel::Wide);
    let ops = held_chain.ops();
    assert_eq!(ops.len(), 8);
    assert_eq!(ops[0], HandTransformOp::Translate([0.0, 0.0, 0.0]), "bob");
    assert_eq!(ops[1], HandTransformOp::Translate([0.0, 0.0, 0.0]), "swing");
    assert_eq!(ops[2], HandTransformOp::Translate([0.56, -0.52, -0.72]));
    assert_eq!(ops[3], HandTransformOp::RotateY(deg(45.0)));
    assert_eq!(ops[4], HandTransformOp::RotateZ(0.0));
    assert_eq!(ops[5], HandTransformOp::RotateX(0.0));
    assert_eq!(ops[6], HandTransformOp::RotateY(deg(-45.0)));
    assert_eq!(ops[7], HandTransformOp::Translate([0.0, 0.0, 0.0]));
}

/// Vanilla draws the empty stack from the main-hand pass only:
/// `ItemInHandRenderer.renderArmWithItem`'s `stack.isEmpty()` branch is
/// `if (mainHand && !player.isInvisible()) renderPlayerArm(...)`, so the bare
/// arm is the *main* hand's and the off-hand pass emits no arm at all.
#[test]
fn bare_arm_is_the_main_hands_and_never_the_off_hands() {
    use megu_client_gpu::viewmodel_pass::{build_offhand_viewmodel_geometry, draws_hand, HandSide};

    let main_with_item = viewmodel(Some("minecraft:iron_sword"), false);
    let main_empty = viewmodel(None, false);
    let off_empty = viewmodel(None, false);
    let off_with_item = viewmodel(Some("minecraft:torch"), true);

    assert!(draws_hand(&main_with_item, HandSide::Main));
    assert!(draws_hand(&off_with_item, HandSide::Off));
    assert!(
        draws_hand(&main_empty, HandSide::Main),
        "an empty main hand draws the bare arm"
    );
    assert!(
        !draws_hand(&off_empty, HandSide::Off),
        "an empty off hand draws nothing at all"
    );

    // With both hands empty the arm comes from the main-hand pass and lands on
    // the physical right arm's `(0.6104, -0.6553, -0.8319)` camera-space
    // centre — the right-handed default's main arm.
    let (info, _, _) = build(&main_empty);
    assert_eq!(info.kind, ViewmodelGeometryKind::BareArm);
    assert!((info.pose.translation[0] - 0.6104).abs() < 1e-3);
    assert!((info.pose.translation[1] + 0.6553).abs() < 1e-3);
    assert!((info.pose.translation[2] + 0.8319).abs() < 1e-3);

    // The off-hand pass draws nothing for the empty stack, so the two passes
    // can never paint two arms over each other.
    let mut vertices = [ViewmodelVertex::default(); VIEWMODEL_MAX_VERTICES];
    let mut indices = [0; VIEWMODEL_MAX_INDICES];
    assert!(
        build_offhand_viewmodel_geometry(&main_empty, 16.0 / 9.0, 0.0, &mut vertices, &mut indices)
            .is_none(),
        "the off-hand pass must not draw an arm for an empty hand"
    );

    // An off-hand item draws the item and no arm; the empty main hand keeps
    // its own arm next to it.
    let (torch, _, _) = build_off_hand(&off_with_item);
    assert_ne!(torch.kind, ViewmodelGeometryKind::BareArm);
}

/// The bare arm is the main hand's, so the mesh the main-hand pass emits has to
/// sit on the side of the screen vanilla puts the main arm on: `+X`
/// (bottom-right) for the right-handed default and `-X` (bottom-left) with
/// `main_hand_left`. The off hand is empty in both cases and draws nothing, so
/// the centroid is the arm's own.
#[test]
fn bare_arm_mesh_sits_on_the_main_hands_side_of_the_screen() {
    use megu_client_gpu::viewmodel_pass::build_offhand_viewmodel_geometry;

    for (main_hand_left, side) in [(false, 1.0f32), (true, -1.0f32)] {
        let mut vm = viewmodel(None, false);
        vm.main_hand_left = main_hand_left;
        let (info, vertices, _indices) = build(&vm);
        assert_eq!(info.kind, ViewmodelGeometryKind::BareArm);
        assert!(
            info.vertex_count > 0,
            "the bare arm must reach the target with vertices"
        );
        let centroid_x: f32 = vertices[..info.vertex_count]
            .iter()
            .map(|vertex| vertex.position[0])
            .sum::<f32>()
            / info.vertex_count as f32;
        assert!(
            centroid_x * side > 0.0,
            "main_hand_left={main_hand_left}: the bare arm must sit on the {} side, centroid X \
             {centroid_x}",
            if main_hand_left { "left (-X)" } else { "right (+X)" }
        );

        // The other hand is empty too, and contributes no arm geometry.
        let mut off_vertices = [ViewmodelVertex::default(); VIEWMODEL_MAX_VERTICES];
        let mut off_indices = [0; VIEWMODEL_MAX_INDICES];
        assert!(build_offhand_viewmodel_geometry(
            &vm,
            16.0 / 9.0,
            0.0,
            &mut off_vertices,
            &mut off_indices
        )
        .is_none());
    }
}

/// `Player.isScoping()` returns before any `renderArmWithItem` branch, so a
/// scoping player draws neither hand nor held item — that is what keeps the
/// scope overlay unobstructed.
#[test]
fn scoping_suppresses_both_hands_and_the_held_item() {
    use megu_client_gpu::viewmodel_pass::{draws_hand, HandSide};

    let mut vm = viewmodel(Some("minecraft:spyglass"), false);
    assert!(draws_hand(&vm, HandSide::Main));
    vm.scoping = true;
    assert!(!draws_hand(&vm, HandSide::Main));
    assert!(!draws_hand(&vm, HandSide::Off));

    let mut vertices = [ViewmodelVertex::default(); VIEWMODEL_MAX_VERTICES];
    let mut indices = [0; VIEWMODEL_MAX_INDICES];
    assert!(
        build_viewmodel_geometry(&vm, 16.0 / 9.0, None, 0.0, &mut vertices, &mut indices).is_none(),
        "no hand or spyglass pixels while scoping"
    );
    // The empty main hand is suppressed too, so the scope frame has no arm.
    let mut empty = viewmodel(None, false);
    empty.scoping = true;
    assert!(
        build_viewmodel_geometry(&empty, 16.0 / 9.0, None, 0.0, &mut vertices, &mut indices)
            .is_none()
    );
    // Releasing the spyglass brings the hand back.
    vm.scoping = false;
    assert!(draws_hand(&vm, HandSide::Main));
}

/// The use clock is elapsed **ticks** and every `UseAnim` branch divides it by
/// its own duration: a bow is fully drawn after its 20 ticks, a crossbow after
/// its 25, a spear after 10, while a 32-tick food is not.
#[test]
fn use_clock_is_per_use_anim_ticks_not_one_shared_window() {
    // The charge tail is `push along Z` then `scale(1, 1, 1 + charge * 0.2)`.
    let charge_tail = |vm: &FirstPersonViewmodel| {
        let chain = viewmodel_transform_chain(vm, ArmModel::Wide);
        let ops = chain.ops();
        (ops[ops.len() - 4], ops[ops.len() - 3])
    };

    let mut bow = viewmodel(Some("minecraft:bow"), false);
    bow.using_kind = FirstPersonUseKind::BowDraw;
    bow.use_ticks = 20.0;
    assert_eq!(
        charge_tail(&bow),
        (
            HandTransformOp::Translate([0.0, 0.0, 0.04]),
            HandTransformOp::Scale([1.0, 1.0, 1.2])
        ),
        "20 ticks is a full bow draw"
    );
    let mut bow_half = bow.clone();
    bow_half.use_ticks = 10.0;
    // `(t² + 2t) / 3` at `t = 0.5` is 0.4167, not 0.5.
    assert_ne!(
        charge_tail(&bow_half).1,
        HandTransformOp::Scale([1.0, 1.0, 1.2])
    );

    let mut crossbow = viewmodel(Some("minecraft:crossbow"), false);
    crossbow.using_kind = FirstPersonUseKind::CrossbowCharge;
    crossbow.use_ticks = 25.0;
    assert_eq!(
        charge_tail(&crossbow),
        (
            HandTransformOp::Translate([0.0, 0.0, 0.04]),
            HandTransformOp::Scale([1.0, 1.0, 1.2])
        ),
        "25 ticks is a full crossbow charge"
    );
    // 20 ticks of the same clock is not a crossbow charge.
    let mut crossbow_short = crossbow.clone();
    crossbow_short.use_ticks = 20.0;
    assert_ne!(charge_tail(&crossbow_short).1, charge_tail(&crossbow).1);

    let mut spear = viewmodel(Some("minecraft:trident"), false);
    spear.using_kind = FirstPersonUseKind::TridentThrow;
    spear.use_ticks = 10.0;
    assert_eq!(
        charge_tail(&spear),
        (
            HandTransformOp::Translate([0.0, 0.0, 0.2]),
            HandTransformOp::Scale([1.0, 1.0, 1.2])
        ),
        "10 ticks is a full spear wind-up"
    );
    let mut spear_short = spear.clone();
    spear_short.use_ticks = 5.0;
    assert_ne!(charge_tail(&spear_short).1, charge_tail(&spear).1);

    // Charge saturates at the branch's own duration: a longer clock keeps the
    // same push and scale (vanilla's tremor still moves, the charge does not).
    for (mut saturated, ticks) in [
        (bow.clone(), 40.0),
        (crossbow.clone(), 50.0),
        (spear.clone(), 33.0),
    ] {
        let base = charge_tail(&saturated);
        saturated.use_ticks = ticks;
        assert_eq!(charge_tail(&saturated), base, "charge saturates at {ticks}");
    }

    // The same 20 elapsed ticks saturate the bow and are only 20/32 of a food
    // use: the window is the branch's own duration, not one shared 1.6 s.
    let mut food = viewmodel(Some("minecraft:bread"), false);
    food.using_kind = FirstPersonUseKind::Eat;
    food.use_ticks = 20.0;
    food.use_duration_ticks = 32.0;
    let food_chain = viewmodel_transform_chain(&food, ArmModel::Wide);
    let food_ops = food_chain.ops();
    // One more tick moves the remaining-tick chew term, so the food use is
    // still running while the bow's charge has already saturated.
    let mut food_later = food.clone();
    food_later.use_ticks = 21.0;
    assert_ne!(
        viewmodel_transform_chain(&food_later, ArmModel::Wide).ops(),
        food_ops,
        "20 of 32 ticks is not a finished bite"
    );
    // The eat branch is the one that carries the chew jiggle, so the food pose
    // and the bow pose at the same clock are different branches of the switch.
    assert!(food_ops.contains(&HandTransformOp::Translate([0.6, -0.5, 0.0])));
    let bow_ops = viewmodel_transform_chain(&bow, ArmModel::Wide);
    assert!(!bow_ops
        .ops()
        .contains(&HandTransformOp::Translate([0.6, -0.5, 0.0])));
}

/// `getUseDuration` is item data; with no duration the eat curve has no input,
/// so the branch contributes only `applyItemArmTransform` instead of guessing
/// a per-item constant.
#[test]
fn food_without_a_resolved_use_duration_holds_the_arm_transform() {
    let mut unknown = viewmodel(Some("minecraft:bread"), false);
    unknown.using_kind = FirstPersonUseKind::Eat;
    unknown.use_ticks = 16.0;
    unknown.use_duration_ticks = 0.0;
    let chain = viewmodel_transform_chain(&unknown, ArmModel::Wide);
    let ops = chain.ops();
    assert_eq!(ops.len(), 3, "bob, arm transform, placement: {ops:?}");
    assert_eq!(ops[1], HandTransformOp::Translate([0.56, -0.52, -0.72]));

    // A resolved duration of 32 ticks produces the chew pose at the same clock.
    let mut resolved = unknown.clone();
    resolved.use_duration_ticks = 32.0;
    assert!(
        viewmodel_transform_chain(&resolved, ArmModel::Wide)
            .ops()
            .len()
            > ops.len(),
        "a resolved duration lets the chew run"
    );
}

/// The frame gate is a single input: when it closes, both hands and the held
/// item go with it.
#[test]
fn frame_gate_hides_every_hand() {
    use megu_client_gpu::viewmodel_pass::{draws_hand, HandSide};

    let mut main = viewmodel(Some("minecraft:iron_sword"), false);
    let mut off = viewmodel(Some("minecraft:shield"), false);
    assert!(draws_hand(&main, HandSide::Main) && draws_hand(&off, HandSide::Off));
    main.visible = false;
    off.visible = false;
    assert!(!draws_hand(&main, HandSide::Main));
    assert!(!draws_hand(&off, HandSide::Off));
    let mut vertices = [ViewmodelVertex::default(); VIEWMODEL_MAX_VERTICES];
    let mut indices = [0; VIEWMODEL_MAX_INDICES];
    assert!(
        build_viewmodel_geometry(&main, 16.0 / 9.0, None, 0.0, &mut vertices, &mut indices)
            .is_none()
    );
}
