// SPDX-License-Identifier: LGPL-3.0-or-later
//!
//! The lightmap-free entity overlay lane (`armorEntityGlint` foil, `eyes`
//! layers and the `ENTITY_SHADOW` decal).
//!
//! Oracles, read from the pinned 1.21.1 client jar:
//! `assets/minecraft/shaders/core/rendertype_armor_entity_glint.{vsh,fsh}`
//! (`texCoord0 = (TextureMat * vec4(UV0, 0, 1)).xy`, `a < 0.1` discard,
//! `rgb * (linear_fog_fade · GlintAlpha)`), `rendertype_eyes.{vsh,fsh}`
//! (`texture(Sampler0, texCoord0) * vertexColor`, no light map),
//! `rendertype_entity_shadow.{vsh,fsh}` (`texture(Sampler0, clamp(texCoord0,
//! 0, 1)) * vertexColor * ColorModulator`, no alpha discard) with
//! `textures/misc/shadow.png`'s black-plus-`tRNS`-ramp palette,
//! `RenderStateShard`'s `glint_transparency` `blendFuncSeparate(SRC_COLOR, ONE,
//! ZERO, ONE)`, `additive_transparency` `blendFunc(ONE, ONE)` and
//! `translucent_transparency` `blendFuncSeparate(SRC_ALPHA,
//! ONE_MINUS_SRC_ALPHA, ONE, ONE_MINUS_SRC_ALPHA)`, and `fog.glsl`'s
//! `linear_fog_fade`/`fog_distance`.
//!
//! The device probes at the bottom read a real attachment back, so the blend
//! state and the "no light map" claim are observations, not restated constants.
//! They skip on a host without an adapter exactly like the other GPU probes
//! (`MEGU_REQUIRE_GPU=1` turns that skip into a failure).

use megu_client_gpu::entity_appearance::{
    EntityOverlayKind as AppearanceLayerKind, EntityOverlayLayer, EntityVisualLayers,
};
use megu_client_gpu::entity_overlay_pass::{
    armor_glint_requested, emissive_overlays, entity_shadow_overlay, entity_shadow_quad_strength,
    lit_overlays, overlay_uniforms, EntityAdditiveOverlay, EntityOverlayGeometry,
    EntityOverlayLane, EntityOverlayPass, ARMOR_GLINT_BLEND, EMISSIVE_BLEND,
    ENTITY_OVERLAY_DEPTH_FORMAT, ENTITY_OVERLAY_WGSL, ENTITY_SHADOW_BLEND, MAX_OVERLAY_QUADS,
};
use megu_client_gpu::gpu_texture::create_srgb_color_texture;
use megu_client_gpu::renderer::{build_entity_ber_geometry, gpu_device_for_test};
use megu_client_gpu::vanilla_world_assets::procedural_entity_shadow_texture;
use megu_client_mesh::entity_rig::{
    armor_shell_mesh, build_entity_rig_mesh_with_pose, classify_entity_rig, EntityRigPose,
    ARMOR_SHELL_TINT_INDEX,
};
use megu_client_mesh::glint::{
    glint_additive, glint_display_lift, glint_scroll, linear_to_srgb, srgb_to_linear, GlintVariant,
    DEFAULT_GLINT_SPEED, DEFAULT_GLINT_STRENGTH, GLINT_ROLL_RADIANS,
};
use megu_client_mesh::vanilla_plus_3d::{ExtrudedMesh, ExtrudedQuad};
use megu_client_mesh::RenderBackendPreference;
use wgpu::naga::front::wgsl;
use wgpu::naga::valid::{Capabilities, ValidationFlags, Validator};
use wgpu::naga::ShaderStage;

fn compile_and_validate(name: &str, source: &str) -> wgpu::naga::Module {
    let module = wgsl::parse_str(source)
        .unwrap_or_else(|err| panic!("{name}: parse failed:\n{}", err.emit_to_string(source)));
    Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .unwrap_or_else(|err| panic!("{name}: validation failed:\n{}", err.emit_to_string(source)));
    module
}

fn has_entry_point(module: &wgpu::naga::Module, stage: ShaderStage, name: &str) -> bool {
    module
        .entry_points
        .iter()
        .any(|entry| entry.stage == stage && entry.name == name)
}

/// One axis-aligned quad in the entity-rig convention: outward CCW corners,
/// model-space UVs.
fn rig_quad(origin: [f32; 3], uv: [[f32; 2]; 4], tint_index: i32) -> ExtrudedQuad {
    ExtrudedQuad {
        positions: [
            [origin[0], origin[1], origin[2]],
            [origin[0] + 1.0, origin[1], origin[2]],
            [origin[0] + 1.0, origin[1] + 1.0, origin[2]],
            [origin[0], origin[1] + 1.0, origin[2]],
        ],
        normal: [0.0, 0.0, 1.0],
        uv,
        tint_index,
    }
}

fn one_quad_mesh(uv: [[f32; 2]; 4]) -> ExtrudedMesh {
    ExtrudedMesh {
        quads: vec![rig_quad([0.0; 3], uv, -1)],
    }
}

// ---------------------------------------------------------------------------
// Shader contract
// ---------------------------------------------------------------------------

/// The lane compiles under the real naga frontend and validator, with both
/// vanilla fragment stages present.
#[test]
fn the_overlay_wgsl_validates_with_both_vanilla_fragment_stages() {
    let module = compile_and_validate("ENTITY_OVERLAY_WGSL", ENTITY_OVERLAY_WGSL);
    assert!(
        has_entry_point(&module, ShaderStage::Vertex, "vs_main"),
        "the lane lost its vertex stage"
    );
    for lane in EntityOverlayLane::ALL {
        assert!(
            has_entry_point(&module, ShaderStage::Fragment, lane.fragment_entry()),
            "{} lost its fragment stage",
            lane.label()
        );
    }
}

/// `rendertype_eyes.fsh` and `rendertype_armor_entity_glint.fsh` bind one
/// sampler and nothing else — no light map, no overlay coordinate, no normals,
/// no point lights. The WGSL must stay that way, because a light sample is how
/// the old lane made spider eyes dim in a cave.
#[test]
fn the_lane_binds_no_lightmap_light_or_overlay_coordinate() {
    let module = compile_and_validate("ENTITY_OVERLAY_WGSL", ENTITY_OVERLAY_WGSL);
    assert_eq!(
        module.global_variables.len(),
        3,
        "the lane must bind exactly the uniform, one texture and one sampler"
    );
    let lower = ENTITY_OVERLAY_WGSL.to_ascii_lowercase();
    for forbidden in [
        "lightmap",
        "light_map",
        "light_color",
        "brightness",
        "overlay_tex",
        // `ENTITY_SHADOW` samples `misc/shadow.png`, but no lane may sample a
        // shadow *map*: the world shadow pass owns that, and this module never
        // sees its matrix.
        "shadow_map",
        "shadowmap",
        "shadow_matrix",
        "shadow_sample",
        "normal",
    ] {
        assert!(
            !lower.contains(forbidden),
            "the unlit lane must not mention `{forbidden}`"
        );
    }
    // The vertex stage declares no normal or light attribute either.
    assert!(
        !lower.contains("@location(3)"),
        "no fourth vertex attribute"
    );
}

/// `RenderStateShard`'s two additive transparencies, as blend states.
///
/// These are read from `pipeline_state()`, the exact struct
/// `EntityOverlayPass::new` builds each pipeline from, so the assertions cover
/// the production descriptor rather than a parallel copy of it.
#[test]
fn the_two_lanes_use_vanilla_additive_blend_states() {
    // `GLINT_TRANSPARENCY`: `blendFuncSeparate(SRC_COLOR, ONE, ZERO, ONE)`.
    assert_eq!(ARMOR_GLINT_BLEND.color.src_factor, wgpu::BlendFactor::Src);
    assert_eq!(ARMOR_GLINT_BLEND.color.dst_factor, wgpu::BlendFactor::One);
    assert_eq!(ARMOR_GLINT_BLEND.color.operation, wgpu::BlendOperation::Add);
    assert_eq!(ARMOR_GLINT_BLEND.alpha.src_factor, wgpu::BlendFactor::Zero);
    assert_eq!(ARMOR_GLINT_BLEND.alpha.dst_factor, wgpu::BlendFactor::One);

    // `ADDITIVE_TRANSPARENCY`: `blendFunc(ONE, ONE)`.
    assert_eq!(EMISSIVE_BLEND.color.src_factor, wgpu::BlendFactor::One);
    assert_eq!(EMISSIVE_BLEND.color.dst_factor, wgpu::BlendFactor::One);
    assert_eq!(EMISSIVE_BLEND.alpha.src_factor, wgpu::BlendFactor::One);
    assert_eq!(EMISSIVE_BLEND.alpha.dst_factor, wgpu::BlendFactor::One);

    let glint = EntityOverlayLane::ArmorGlint.pipeline_state();
    assert_eq!(glint.blend, ARMOR_GLINT_BLEND);
    assert!(!glint.depth_write, "COLOR_WRITE never writes depth");
    assert_eq!(glint.depth_compare, wgpu::CompareFunction::Equal);
    assert_eq!(glint.cull, None, "the base entity stream is double-sided");

    let emissive = EntityOverlayLane::Emissive.pipeline_state();
    assert_eq!(emissive.blend, EMISSIVE_BLEND);
    assert!(!emissive.depth_write);
    // The two lanes are distinct render types, not one blend with a flag.
    assert_ne!(glint.blend, emissive.blend);

    assert_eq!(EntityOverlayLane::ArmorGlint.blend(), ARMOR_GLINT_BLEND);
    assert_eq!(EntityOverlayLane::Emissive.blend(), EMISSIVE_BLEND);
    assert_eq!(EntityOverlayLane::ArmorGlint.fragment_entry(), "glint_fs");
    assert_eq!(EntityOverlayLane::Emissive.fragment_entry(), "emissive_fs");
    // No *additive* lane is an alpha-composite: they all add, never
    // `SrcAlpha`. (`RenderType.ENTITY_SHADOW` is the one lane that must
    // alpha-composite — see `entity_shadow_lane_alpha_composites_the_ground`.)
    for lane in [
        EntityOverlayLane::ArmorGlint,
        EntityOverlayLane::Emissive,
        EntityOverlayLane::EnergySwirl,
    ] {
        assert_ne!(
            lane.pipeline_state().blend.color.src_factor,
            wgpu::BlendFactor::SrcAlpha,
            "{} must not fall back to alpha blending",
            lane.label()
        );
    }
}

/// `linear_fog_fade` lives in the shader, but its span (and the depth contract)
/// come from the frame; the depth attachment must be the composed pass's.
#[test]
fn the_lane_package_matches_the_composed_depth_contract() {
    assert_eq!(
        ENTITY_OVERLAY_DEPTH_FORMAT,
        wgpu::TextureFormat::Depth32Float
    );
    assert_eq!(
        std::mem::size_of::<megu_client_gpu::entity_overlay_pass::EntityOverlayUniforms>(),
        128,
        "the uniform must stay mat4 + four vec4 with no padding"
    );
    assert_eq!(
        std::mem::size_of::<megu_client_gpu::entity_overlay_pass::EntityOverlayVertex>(),
        36
    );
}

// ---------------------------------------------------------------------------
// Glint matrix cadence
// ---------------------------------------------------------------------------

/// `setupGlintTexturing` scrolls with `Util.getMillis()`, so the uniform must
/// move between two frames even when no geometry is restaged, and it must bind
/// `ENTITY_GLINT_TEXTURING`'s scale and roll — not the item shard's `8.0`.
#[test]
fn the_glint_matrix_animates_on_the_vanilla_cadence() {
    let view_proj = [[1.0; 4]; 4];
    let defaults = (DEFAULT_GLINT_SPEED, DEFAULT_GLINT_STRENGTH);
    let first = overlay_uniforms(view_proj, [0.0; 3], 0.0, (0.0, 0.0), defaults);
    let later = overlay_uniforms(view_proj, [0.0; 3], 1.0, (0.0, 0.0), defaults);
    assert_ne!(
        (first.glint[0], first.glint[1]),
        (later.glint[0], later.glint[1]),
        "one second of wall clock must advance the texture matrix"
    );

    // The values are `client-port::glint`'s, verbatim.
    let scroll = glint_scroll(1_000, DEFAULT_GLINT_SPEED);
    assert!((later.glint[0] + scroll[0]).abs() < 1e-6);
    assert!((later.glint[1] - scroll[1]).abs() < 1e-6);
    assert_eq!(later.glint[2], GlintVariant::Armor.scale());
    assert_eq!(later.glint[2], 0.16);
    assert_ne!(later.glint[2], GlintVariant::Item.scale());
    assert!((later.glint[3] - DEFAULT_GLINT_STRENGTH).abs() < 1e-6);
    // `Rz(10°)` rides (cos, sin); the shader owns only the multiply.
    let (sin, cos) = GLINT_ROLL_RADIANS.sin_cos();
    assert!((later.glint_roll[0] - cos).abs() < 1e-6);
    assert!((later.glint_roll[1] - sin).abs() < 1e-6);

    // A degenerate clock pins the matrix instead of poisoning the uniform.
    let pinned = overlay_uniforms(view_proj, [0.0; 3], f32::NAN, (0.0, 0.0), defaults);
    assert_eq!(pinned.glint[0], 0.0);
    assert_eq!(pinned.glint[1], 0.0);
    assert_eq!(pinned.glint[2], 0.16);

    // `Options.glintSpeed` / `Options.glintStrength` replace the hardcoded
    // defaults: the speed scales the same clock, the strength *is*
    // `GlintAlpha`.
    let quarter = overlay_uniforms(
        view_proj,
        [0.0; 3],
        1.0,
        (0.0, 0.0),
        (DEFAULT_GLINT_SPEED / 4.0, 0.25),
    );
    assert!((quarter.glint[3] - 0.25).abs() < 1e-6);
    let quarter_scroll = glint_scroll(1_000, DEFAULT_GLINT_SPEED / 4.0);
    assert!((quarter.glint[0] + quarter_scroll[0]).abs() < 1e-6);
    assert!((quarter.glint[1] - quarter_scroll[1]).abs() < 1e-6);
    assert!(quarter.glint[1] < later.glint[1]);
}

// ---------------------------------------------------------------------------
// Facts -> lanes
// ---------------------------------------------------------------------------

fn emissive_layer(uv: [f32; 4], tint: [f32; 3]) -> EntityOverlayLayer {
    EntityOverlayLayer {
        uv,
        tint,
        emissive: true,
        inflated: 0.0,
        kind: AppearanceLayerKind::EmissiveEyes,
    }
}

fn lit_layer(uv: [f32; 4]) -> EntityOverlayLayer {
    EntityOverlayLayer {
        uv,
        tint: [1.0; 3],
        emissive: false,
        inflated: 0.0,
        kind: AppearanceLayerKind::ArmorLayer1,
    }
}

/// The two streams partition the transported layers: an emissive layer can
/// never also ride the lit stream (that is exactly the defect this lane
/// replaces), and the foil flag never invents a layer.
#[test]
fn the_emissive_and_lit_streams_partition_the_transported_layers() {
    let layers = EntityVisualLayers {
        base_uv: Some([0.0, 0.0, 0.25, 0.25]),
        base_tint: None,
        overlays: vec![
            lit_layer([0.1, 0.1, 0.2, 0.2]),
            emissive_layer([0.3, 0.3, 0.4, 0.4], [1.0; 3]),
            lit_layer([0.5, 0.5, 0.6, 0.6]),
        ],
        slim_arms: false,
        armor_glint: false,
    };
    assert_eq!(lit_overlays(&layers).count(), 2);
    assert_eq!(emissive_overlays(&layers).count(), 1);
    assert_eq!(
        lit_overlays(&layers).count() + emissive_overlays(&layers).count(),
        layers.overlays.len()
    );
    assert!(!armor_glint_requested(&layers));

    let foiled = EntityVisualLayers {
        armor_glint: true,
        ..layers
    };
    assert!(armor_glint_requested(&foiled));
}

/// Red-on-old guard for the staging wiring itself.
///
/// The partition above is only true in production if
/// `refresh_live_entity_and_ber` feeds the lit entity stream from
/// [`lit_overlays`] and hands the additive facts to `stage_additive_overlays`.
/// It used to push `&layers.overlays` straight into the lit mesh list, where an
/// `eyes` layer was light-mapped and alpha-blended — the exact line this guard
/// fails on. A GPU-less environment cannot run the staging seam itself, so the
/// check pins the call site the way `viewmodel_pass_tests` pins its allocation
/// contract.
#[test]
fn the_lit_entity_stream_stages_the_partition_not_the_raw_overlay_stack() {
    let source = include_str!("../../src/window/frame.rs");
    let start = source
        .find("fn refresh_live_entity_and_ber(")
        .expect("the live entity staging entry point must exist");
    let tail = &source[start..];
    let end = tail
        .find("fn stage_live_particles(")
        .expect("the staging function end must be locatable");
    let body = &tail[..end];
    assert!(
        body.contains("crate::entity_overlay_pass::lit_overlays(layers)"),
        "the lit stream must consume the partition, not the raw overlay stack"
    );
    assert!(
        !body.contains("for overlay in &layers.overlays"),
        "an emissive layer must never ride the light-mapped entity stream"
    );
    assert!(
        body.contains("stage_additive_overlays("),
        "the additive facts must reach the overlay lane"
    );
}

/// An entity whose facts carry no foil and no emissive layer stages nothing —
/// the lane never invents content, and a bare mob paints no overlay geometry.
#[test]
fn unarmored_entities_produce_zero_overlay_geometry() {
    let bare = EntityVisualLayers {
        base_uv: Some([0.0, 0.0, 0.25, 0.25]),
        base_tint: None,
        overlays: vec![lit_layer([0.1, 0.1, 0.2, 0.2])],
        slim_arms: false,
        armor_glint: false,
    };
    assert!(!armor_glint_requested(&bare));
    assert_eq!(emissive_overlays(&bare).count(), 0);

    // Even handed an empty mesh, the builder emits no quad.
    let mesh = ExtrudedMesh::new();
    let geometry = EntityOverlayGeometry::build(&[EntityAdditiveOverlay {
        scroll: [0.0, 0.0],
        mesh: &mesh,
        origin: [4.0, 64.0, 4.0],
        uv: None,
        tint: [1.0; 3],
        lane: EntityOverlayLane::ArmorGlint,
    }]);
    assert!(geometry.is_empty());
    assert_eq!(geometry.quad_counts(), (0, 0, 0));

    // No overlays at all is the same answer.
    assert!(EntityOverlayGeometry::build(&[]).is_empty());
}

// ---------------------------------------------------------------------------
// Geometry
// ---------------------------------------------------------------------------

/// The glint keeps the mesh's model UVs (`TextureMat` transforms them at draw
/// time) while an emissive layer is remapped into its atlas window, exactly as
/// the lit overlay stream used to.
#[test]
fn glint_keeps_model_uvs_and_emissive_remaps_into_its_atlas_window() {
    let model_uv = [[0.125, 0.25], [0.375, 0.25], [0.375, 0.5], [0.125, 0.5]];
    let mesh = one_quad_mesh(model_uv);
    let geometry = EntityOverlayGeometry::build(&[
        EntityAdditiveOverlay {
            scroll: [0.0, 0.0],
            mesh: &mesh,
            origin: [8.0, 65.0, -2.0],
            uv: None,
            tint: [1.0; 3],
            lane: EntityOverlayLane::ArmorGlint,
        },
        EntityAdditiveOverlay {
            scroll: [0.0, 0.0],
            mesh: &mesh,
            origin: [0.0; 3],
            uv: Some([0.5, 0.5, 0.75, 0.75]),
            tint: [0.25, 0.5, 0.75],
            lane: EntityOverlayLane::Emissive,
        },
    ]);
    assert_eq!(geometry.quad_counts(), (1, 1, 0));

    // Glint: world position offset, untouched UV, white vertex colour (the
    // vanilla fragment stage never reads `vertexColor`).
    let glint = &geometry.glint_vertices[0];
    assert_eq!(glint.position, [8.0, 65.0, -2.0]);
    assert_eq!(glint.uv, model_uv[0]);
    assert_eq!(glint.tint, [1.0, 1.0, 1.0, 1.0]);

    // Emissive: the atlas window maps the same model UV into the sheet.
    let emissive = &geometry.emissive_vertices[0];
    assert!((emissive.uv[0] - (0.5 + 0.25 * 0.125)).abs() < 1e-6);
    assert!((emissive.uv[1] - (0.5 + 0.25 * 0.25)).abs() < 1e-6);
    assert_eq!(emissive.tint, [0.25, 0.5, 0.75, 1.0]);
    assert_eq!(geometry.emissive_indices, vec![0, 1, 2, 0, 2, 3]);
    assert_eq!(geometry.glint_indices, vec![0, 1, 2, 0, 2, 3]);
}

/// The lane is unlit because it never multiplies by a light sample. The lit
/// entity builder darkens the same quad in an unlit world; the overlay keeps
/// the vertex colour the fact carried.
#[test]
fn the_overlay_tint_is_never_multiplied_by_a_light_sample() {
    let mesh = one_quad_mesh([[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);
    let tint = [0.5, 0.625, 0.25];
    let overlay = EntityOverlayGeometry::build(&[EntityAdditiveOverlay {
        scroll: [0.0, 0.0],
        mesh: &mesh,
        origin: [0.0; 3],
        uv: None,
        tint,
        lane: EntityOverlayLane::Emissive,
    }]);
    let staged = overlay.emissive_vertices[0].tint;
    assert_eq!([staged[0], staged[1], staged[2]], tint);

    // The lit stream, same quad, fully dark block light and no sky light.
    let lit = build_entity_ber_geometry(&[(&mesh, [0.0; 3], tint)], &mut |_, _, _| (0, 0), 1.0);
    let albedo = lit.vertices[0].albedo();
    assert!(
        albedo[0] < tint[0] && albedo[1] < tint[1] && albedo[2] < tint[2],
        "the lit stream must darken an unlit entity quad ({albedo:?})"
    );
}

/// The quad ceiling is per lane: a glint-heavy frame cannot starve the emissive
/// layers that share the pass.
#[test]
fn the_two_lanes_keep_independent_quad_ceilings() {
    let mesh = one_quad_mesh([[0.0, 0.0]; 4]);
    let glint = EntityAdditiveOverlay {
        scroll: [0.0, 0.0],
        mesh: &mesh,
        origin: [0.0; 3],
        uv: None,
        tint: [1.0; 3],
        lane: EntityOverlayLane::ArmorGlint,
    };
    let emissive = EntityAdditiveOverlay {
        scroll: [0.0, 0.0],
        lane: EntityOverlayLane::Emissive,
        ..glint
    };
    // A glint mesh that alone exceeds the lane ceiling.
    let saturated = ExtrudedMesh {
        quads: vec![rig_quad([0.0; 3], [[0.0, 0.0]; 4], -1); MAX_OVERLAY_QUADS],
    };
    let built = EntityOverlayGeometry::build(&[
        EntityAdditiveOverlay {
            scroll: [0.0, 0.0],
            mesh: &saturated,
            ..glint
        },
        emissive,
    ]);
    assert_eq!(
        built.quad_counts(),
        (MAX_OVERLAY_QUADS, 1, 0),
        "a full glint lane still leaves the emissive lane free"
    );
}

// ---------------------------------------------------------------------------
// Rig seam
// ---------------------------------------------------------------------------

/// `ARMOR_ENTITY_GLINT` paints the worn-armor shells, never the mob's skin:
/// the rig marks exactly the shells `HumanoidArmorLayer` re-renders, and the
/// selection is a strict, non-empty subset of the rig.
#[test]
fn the_armor_shell_selection_is_the_armored_subset_only() {
    let spec = classify_entity_rig(124).expect("zombie rig"); // zombie
    let bare = build_entity_rig_mesh_with_pose(spec, EntityRigPose::default());
    assert!(
        armor_shell_mesh(&bare).quads.is_empty(),
        "an unarmored rig owns no glint geometry"
    );

    let armored = build_entity_rig_mesh_with_pose(
        spec,
        EntityRigPose {
            armor_visible: true,
            ..EntityRigPose::default()
        },
    );
    let shells = armor_shell_mesh(&armored);
    assert!(!shells.quads.is_empty(), "the armored rig emits shells");
    assert!(shells.quads.len() < armored.quads.len());
    assert!(shells
        .quads
        .iter()
        .all(|quad| (quad.tint_index & 0xFFFF) == ARMOR_SHELL_TINT_INDEX));

    // A hurt flash must not erase the marker: it resolves to the same default
    // tint, so only the structural identity would be lost.
    let hurt = build_entity_rig_mesh_with_pose(
        spec,
        EntityRigPose {
            armor_visible: true,
            base: megu_client_mesh::entity_rig::EntityPose {
                hurt_flash: true,
                ..EntityRigPose::default().base
            },
            ..EntityRigPose::default()
        },
    );
    assert_eq!(
        armor_shell_mesh(&hurt).quads.len(),
        shells.quads.len(),
        "the hurt flash keeps the armor-shell marker"
    );
}

// ---------------------------------------------------------------------------
// Device probes
// ---------------------------------------------------------------------------

// These read a real attachment back, so the blend state, the glint scroll and
// the "no light map" claim are observations rather than restated constants.
// A host with no adapter skips them (and `MEGU_REQUIRE_GPU=1` turns that skip
// into a failure), exactly like the other GPU probes.

const PROBE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// The composed world pass's target format — `renderer::OFFSCREEN_FORMAT`, and
/// the format every glint probe has to measure: on an `Rgba8UnormSrgb`
/// attachment the hardware decodes the glint texel and blends the result in
/// linear light, which is exactly where the double-darkening lived.
const PRODUCTION_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

struct Probe {
    ctx: megu_client_gpu::renderer::GpuDevice,
    pass: EntityOverlayPass,
    target: wgpu::Texture,
    depth: wgpu::Texture,
    /// The atlas texture the emissive bind group samples; kept alive for the
    /// lifetime of the bind group.
    atlas: Option<wgpu::Texture>,
}

impl Probe {
    fn new() -> Option<Self> {
        Self::with_format(PROBE_FORMAT)
    }

    /// A probe on the production `Rgba8UnormSrgb` target.
    fn new_production() -> Option<Self> {
        Self::with_format(PRODUCTION_FORMAT)
    }

    fn with_format(format: wgpu::TextureFormat) -> Option<Self> {
        let ctx = gpu_device_for_test(RenderBackendPreference::Auto)?;
        let pass = EntityOverlayPass::new(&ctx.device, &ctx.queue, format, ctx.pipeline_cache());
        let target = offscreen(&ctx.device, format);
        let depth = depth_target(&ctx.device);
        Some(Self {
            ctx,
            pass,
            target,
            depth,
            atlas: None,
        })
    }

    /// Upload a 2D `width x height` RGBA sheet as the standalone glint lane
    /// texture.
    fn with_glint_sheet(mut self, width: u32, height: u32, rgba: &[u8]) -> Self {
        assert!(
            self.pass
                .upload_glint_texture(&self.ctx.device, &self.ctx.queue, width, height, rgba),
            "the glint sheet uploads"
        );
        self
    }

    /// Bind a `width x height` RGBA sheet as the entity atlas the emissive lane
    /// samples.
    fn with_atlas(mut self, width: u32, height: u32, rgba: &[u8]) -> Self {
        let atlas = create_srgb_color_texture(&self.ctx.device, "probe-atlas", width, height, 1);
        self.ctx.queue.write_texture(
            atlas.as_image_copy(),
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.pass.set_entity_atlas(&self.ctx.device, &atlas);
        // Keep the texture alive for the bind group.
        self.atlas = Some(atlas);
        self
    }

    fn stage(&mut self, overlays: &[EntityAdditiveOverlay<'_>]) {
        self.pass.stage(&self.ctx.device, &self.ctx.queue, overlays);
    }

    /// Render one frame over an opaque black surface and read the pixel back.
    fn render(&mut self, clock_secs: f32) -> [u8; 4] {
        self.render_on(clock_secs, None)
    }

    /// Render one frame over the surface `base` given as **format bytes** and
    /// read the pixel back.
    ///
    /// The base is written with `write_texture` instead of a clear, so the
    /// surface under the additive lane is the same display value on an
    /// `Rgba8Unorm` and an `Rgba8UnormSrgb` target — no assumption about how a
    /// clear colour is transcoded. `None` clears opaque black.
    fn render_on(&mut self, clock_secs: f32, base: Option<[u8; 4]>) -> [u8; 4] {
        self.pass.write_frame_uniforms(
            &self.ctx.queue,
            IDENTITY_VIEW_PROJ,
            [0.0, 0.0, 0.0],
            clock_secs,
            // No fog span: `linear_fog_fade` stays 1.0 so the probe measures
            // the render type, not the atmosphere.
            (0.0, 0.0),
        );
        let load = match base {
            Some(base) => {
                self.ctx.queue.write_texture(
                    self.target.as_image_copy(),
                    &base,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: None,
                        rows_per_image: None,
                    },
                    wgpu::Extent3d {
                        width: 1,
                        height: 1,
                        depth_or_array_layers: 1,
                    },
                );
                wgpu::LoadOp::Load
            }
            // Opaque black: an additive layer is measured directly, and the
            // alpha channel shows whether the blend touched it.
            None => wgpu::LoadOp::Clear(wgpu::Color {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 1.0,
            }),
        };
        let view = self
            .target
            .create_view(&wgpu::TextureViewDescriptor::default());
        let depth = self
            .depth
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("entity-overlay-probe"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("entity-overlay-probe"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load,
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth,
                    depth_ops: Some(wgpu::Operations {
                        // Simulate the base armor pass having already written
                        // depth 0.0 (matching `ndc_quad`'s `z = 0.0`) so both
                        // `ArmorGlint` (`Equal`) and `Emissive` (`LessEqual`)
                        // test against the surface they decorate.
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            self.pass.encode(&mut pass);
        }
        self.ctx.queue.submit([encoder.finish()]);
        read_pixel(&self.ctx.device, &self.ctx.queue, &self.target)
    }
}

fn offscreen(device: &wgpu::Device, format: wgpu::TextureFormat) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("entity-overlay-probe-target"),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        // `COPY_DST` is what lets a probe lay down an arbitrary base surface
        // before the additive lane draws over it.
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

fn depth_target(device: &wgpu::Device) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("entity-overlay-probe-depth"),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: ENTITY_OVERLAY_DEPTH_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    })
}

fn read_pixel(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> [u8; 4] {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("entity-overlay-readback"),
        size: 256,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("entity-overlay-readback"),
    });
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: Some(1),
            },
        },
        wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    let slice = buffer.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_secs(30)),
        })
        .expect("poll");
    let mut pixel = [0u8; 4];
    let mapped = slice.get_mapped_range().expect("mapped");
    pixel.copy_from_slice(&mapped[..4]);
    drop(mapped);
    buffer.unmap();
    pixel
}

/// One full-screen NDC quad whose four corners all carry `uv`, so the sampled
/// texel is exactly that UV (`view_proj` is identity in these probes).
fn ndc_quad(uv: [f32; 2]) -> ExtrudedMesh {
    ExtrudedMesh {
        quads: vec![ExtrudedQuad {
            positions: [
                [-1.0, -1.0, 0.0],
                [1.0, -1.0, 0.0],
                [1.0, 1.0, 0.0],
                [-1.0, 1.0, 0.0],
            ],
            normal: [0.0, 0.0, 1.0],
            uv: [uv; 4],
            tint_index: -1,
        }],
    }
}

const IDENTITY_VIEW_PROJ: [[f32; 4]; 4] = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

/// 4x1 sheet: red, green, blue, white — one texel per quarter of U.
const QUARTER_SHEET: [u8; 16] = [
    255, 0, 0, 255, // red
    0, 255, 0, 255, // green
    0, 0, 255, 255, // blue
    255, 255, 255, 255, // white
];

/// A model UV whose `ENTITY_GLINT_TEXTURING` transform (`UV * 0.16`, then the
/// `Rz(10°)` roll) lands on the centre of the red texel at clock zero: the
/// inverse roll of the texel centre `[0.125, 0.5]`, divided by the 0.16
/// scale, is `[1.3120316, 2.9418867]`.
const RED_TEXEL_UV: [f32; 2] = [1.3120316, 2.9418867];

/// A real mid-tone glint texel. `misc/enchanted_glint_item.png`'s dominant
/// colour is `(79, 37, 129)` and the entity sheet is darker still, so the
/// purple mid-tones — not a saturated `255` — are what the lane has to get
/// right. `255` is gamma-invariant and would hide an sRGB double-decode.
const MID_TONE_TEXEL: [u8; 4] = [128, 64, 192, 255];

/// The display bytes the additive lane re-encodes to for one surface and one
/// texel: the `Rgba8UnormSrgb` attachment receives `client-port`'s
/// `glint_additive` on top of the surface's linear value, and encodes the sum.
fn lane_bytes(surface: [u8; 4], texel: [u8; 4], fade: f32) -> [i32; 3] {
    let texel = [
        f32::from(texel[0]) / 255.0,
        f32::from(texel[1]) / 255.0,
        f32::from(texel[2]) / 255.0,
    ];
    let base_linear = [
        srgb_to_linear(f32::from(surface[0]) / 255.0),
        srgb_to_linear(f32::from(surface[1]) / 255.0),
        srgb_to_linear(f32::from(surface[2]) / 255.0),
    ];
    let addition = glint_additive(texel, fade);
    let byte = |channel: usize| linear_to_srgb(base_linear[channel] + addition[channel]) * 255.0;
    [
        byte(0).round() as i32,
        byte(1).round() as i32,
        byte(2).round() as i32,
    ]
}

/// The pre-fix math, kept as an executable witness: upload the sheet as
/// `Rgba8UnormSrgb` (the hardware decodes it), let `SRC_COLOR, ONE` square the
/// decoded value, and re-encode onto the same surface. This is `texel^4.4 ·
/// fade²` at real purple mid-tones, and the probe must *not* produce it.
fn double_darkened_bytes(surface: [u8; 4], texel: [u8; 4], fade: f32) -> [i32; 3] {
    let byte = |channel: u8, base: u8| {
        let base = srgb_to_linear(f32::from(base) / 255.0);
        let decoded = srgb_to_linear(f32::from(channel) / 255.0);
        let emitted = decoded * fade;
        linear_to_srgb(base + emitted * emitted) * 255.0
    };
    [
        byte(texel[0], surface[0]).round() as i32,
        byte(texel[1], surface[1]).round() as i32,
        byte(texel[2], surface[2]).round() as i32,
    ]
}

/// `GLINT_TRANSPARENCY` on the **production** `Rgba8UnormSrgb` attachment: the
/// lane adds the sRGB-linear decode of vanilla's display lift, so on a black
/// surface the encoded bytes are exactly vanilla's `(texel · fade)²` bytes,
/// and the target alpha is never touched.
///
/// The expectation is `client-port::glint`'s, the owner the first-person pass
/// reads too — not a number restated here.
#[test]
fn the_armor_glint_adds_its_colour_squared_and_keeps_alpha() {
    let Some(probe) = Probe::new_production() else {
        megu_client_gpu::renderer::skip_without_gpu("no Vulkan adapter");
        return;
    };
    let mut probe = probe.with_glint_sheet(4, 1, &QUARTER_SHEET);
    let mesh = ndc_quad(RED_TEXEL_UV);
    probe.stage(&[EntityAdditiveOverlay {
        scroll: [0.0, 0.0],
        mesh: &mesh,
        origin: [0.0; 3],
        uv: None,
        tint: [1.0; 3],
        lane: EntityOverlayLane::ArmorGlint,
    }]);
    assert_eq!(probe.pass.quad_counts(), (1, 0, 0));
    let pixel = probe.render(0.0);

    // `GlintAlpha` = `Options.glintStrength` default; no fog on the probe.
    let fade = 0.75;
    let lift = glint_display_lift([1.0, 0.0, 0.0], fade);
    let expected = (lift[0] * 255.0).round() as i32;
    assert!(
        (i32::from(pixel[0]) - expected).abs() <= 1,
        "red must be vanilla's squared additive lift (byte {expected}), saw {pixel:?}"
    );
    assert_eq!(pixel[1], 0, "a red texel adds no green");
    assert_eq!(pixel[2], 0, "a red texel adds no blue");
    assert_eq!(
        pixel[3], 255,
        "GLINT_TRANSPARENCY is ZERO/ONE on alpha: the target alpha is untouched"
    );
    // Squared, not raw: `(texel · fade)²` is far darker than `texel · fade`,
    // and the sRGB target must still carry the squared value in its bytes.
    let raw = (fade * 255.0).round() as i32;
    assert!(
        (i32::from(pixel[0]) - expected).abs() < (i32::from(pixel[0]) - raw).abs(),
        "the lane must add the squared term, not the raw texel"
    );
}

/// The glint matrix really animates on a live device: the same staged quad
/// samples a different texel one clock step later, without any restaging.
#[test]
fn the_glint_texture_scrolls_between_frames_on_the_device() {
    let Some(probe) = Probe::new_production() else {
        megu_client_gpu::renderer::skip_without_gpu("no Vulkan adapter");
        return;
    };
    let mut probe = probe.with_glint_sheet(4, 1, &QUARTER_SHEET);
    let mesh = ndc_quad(RED_TEXEL_UV);
    probe.stage(&[EntityAdditiveOverlay {
        scroll: [0.0, 0.0],
        mesh: &mesh,
        origin: [0.0; 3],
        uv: None,
        tint: [1.0; 3],
        lane: EntityOverlayLane::ArmorGlint,
    }]);
    let quad_counts = probe.pass.quad_counts();
    let at_zero = probe.render(0.0);
    let later = probe.render(7.0);
    assert_eq!(
        probe.pass.quad_counts(),
        quad_counts,
        "the scroll must not restage geometry"
    );
    assert_ne!(
        at_zero, later,
        "the glint must scroll with the wall clock ({at_zero:?} vs {later:?})"
    );
    assert_eq!(at_zero[1], 0, "clock zero samples the red texel");
    assert!(
        later[1] > 100,
        "seven seconds later the matrix samples a lighter texel, saw {later:?}"
    );
}

/// W2-GFX-GLINT-SRGB: a **mid-tone** texel on the production
/// `Rgba8UnormSrgb` target, over a black surface and over a mid-tone one.
///
/// Vanilla has no sRGB pipeline: `rendertype_armor_entity_glint.fsh` samples
/// the raw bytes and `SRC_COLOR, ONE` adds `(texel · fade)²` to the display
/// value. Uploading the sheet as `Rgba8UnormSrgb` decoded the texel in
/// hardware and squared the decoded value again, so a `[128, 64, 192]` texel
/// added `texel^4.4 · fade²` — 0.026/0.0015/0.156 in linear light where the
/// display-space lift needs 0.142/0.035/0.319 (`(texel · fade)²`), i.e. a
/// glint that all but vanished at the real purple mid-tones.
///
/// With the sheet bound as raw bytes and the lane emitting
/// `sqrt(srgb_to_linear((texel · fade)²))`, the hardware's linear-space add
/// re-encodes to vanilla's bytes on black — this test fails on the old math on
/// every channel — and to the conservative linear-light lift on a lit surface.
#[test]
fn the_srgb_target_glint_adds_the_display_lift_in_linear_light() {
    let Some(probe) = Probe::new_production() else {
        megu_client_gpu::renderer::skip_without_gpu("no Vulkan adapter");
        return;
    };
    let mut probe = probe.with_glint_sheet(1, 1, &MID_TONE_TEXEL);
    let mesh = ndc_quad([0.5, 0.5]);
    probe.stage(&[EntityAdditiveOverlay {
        scroll: [0.0, 0.0],
        mesh: &mesh,
        origin: [0.0; 3],
        uv: None,
        tint: [1.0; 3],
        lane: EntityOverlayLane::ArmorGlint,
    }]);
    let fade = 0.75;
    let texel = [
        f32::from(MID_TONE_TEXEL[0]) / 255.0,
        f32::from(MID_TONE_TEXEL[1]) / 255.0,
        f32::from(MID_TONE_TEXEL[2]) / 255.0,
    ];

    // Dark surface: byte-exact vanilla, because the sRGB encode of the
    // sRGB-linear decode of the lift *is* the lift.
    let dark = probe.render_on(0.0, None);
    let vanilla = glint_display_lift(texel, fade);
    for channel in 0..3 {
        let want = (vanilla[channel] * 255.0).round() as i32;
        assert!(
            (i32::from(dark[channel]) - want).abs() <= 1,
            "black surface, channel {channel}: vanilla display byte {want}, saw {dark:?}"
        );
    }
    assert_eq!(dark, [36, 9, 81, 255], "the mid-tone texel's vanilla bytes");
    let stale = double_darkened_bytes([0, 0, 0, 255], MID_TONE_TEXEL, fade);
    assert_eq!(stale, [45, 5, 110], "the pre-fix math, for the record");
    assert!(
        (i32::from(dark[2]) - stale[2]).abs() >= 8,
        "the double-decoded blue term must not be what the lane emits (saw {dark:?})"
    );

    // Mid-tone surface: the lane receives the sRGB-linear decode of the same
    // display lift, which re-encodes to `client-port`'s composite — never to
    // the double-darkened value.
    let surface = [128, 128, 128, 255];
    let mid = probe.render_on(0.0, Some(surface));
    let want = lane_bytes(surface, MID_TONE_TEXEL, fade);
    for channel in 0..3 {
        assert!(
            (i32::from(mid[channel]) - want[channel]).abs() <= 2,
            "mid-tone surface, channel {channel}: expected {want:?}, saw {mid:?}"
        );
        assert!(
            mid[channel] >= surface[channel],
            "an additive lane can only lift the surface (saw {mid:?})"
        );
    }
    assert!(
        mid[0] > surface[0] && mid[2] > surface[2],
        "the foil must be visible on a lit surface, saw {mid:?}"
    );
    let stale = double_darkened_bytes(surface, MID_TONE_TEXEL, fade);
    assert!(
        (i32::from(mid[2]) - stale[2]).abs() >= 8,
        "the double-darkened blue term {stale:?} must not reach the target"
    );
    assert_eq!(mid[3], 255, "the blend leaves the surface alpha alone");
}

/// `set_glint_options` reaches the uniform buffer the shader samples: the
/// strength *is* `GlintAlpha` and the speed scales the `setupGlintTexturing`
/// clock, so both change the pixels without restaging geometry.
#[test]
fn glint_options_reach_the_frame_uniform_and_the_pixels() {
    let Some(probe) = Probe::new_production() else {
        megu_client_gpu::renderer::skip_without_gpu("no Vulkan adapter");
        return;
    };
    let mut probe = probe.with_glint_sheet(4, 1, &QUARTER_SHEET);
    let mesh = ndc_quad(RED_TEXEL_UV);
    probe.stage(&[EntityAdditiveOverlay {
        scroll: [0.0, 0.0],
        mesh: &mesh,
        origin: [0.0; 3],
        uv: None,
        tint: [1.0; 3],
        lane: EntityOverlayLane::ArmorGlint,
    }]);

    // Defaults are the shipped vanilla options.
    assert_eq!(
        probe.pass.glint_options(),
        (DEFAULT_GLINT_SPEED, DEFAULT_GLINT_STRENGTH)
    );
    probe.render(1.0);
    let defaults = probe.pass.uniforms();
    assert!((defaults.glint[3] - DEFAULT_GLINT_STRENGTH).abs() < 1e-6);

    // A custom speed scales the same clock.
    probe.pass.set_glint_options(0.125, 1.0);
    assert_eq!(probe.pass.glint_options(), (0.125, 1.0));
    probe.render(1.0);
    let uniforms = probe.pass.uniforms();
    assert!((uniforms.glint[3] - 1.0).abs() < 1e-6);
    let scroll = glint_scroll(1_000, 0.125);
    assert!((uniforms.glint[0] + scroll[0]).abs() < 1e-6);
    assert!((uniforms.glint[1] - scroll[1]).abs() < 1e-6);
    assert_ne!(
        uniforms.glint[0], defaults.glint[0],
        "the speed moved the clock"
    );

    // At clock zero the matrix pins to the red texel whatever the speed is, so
    // the two strengths are directly comparable: 1.0 adds `texel²` and reaches
    // white, the shipped 0.75 adds `(0.75 · texel)²`.
    probe.pass.set_glint_options(0.125, 1.0);
    let strong = probe.render(0.0);
    probe.pass.set_glint_options(0.125, DEFAULT_GLINT_STRENGTH);
    let dim = probe.render(0.0);
    assert_eq!(strong, [255, 0, 0, 255], "full GlintAlpha adds all of it");
    assert_eq!(dim[3], 255, "the blend still leaves alpha alone");
    assert!(
        dim[0] < strong[0],
        "a weaker GlintAlpha adds less ({dim:?} vs {strong:?})"
    );

    // `Glint Strength` at its minimum: the lane paints nothing at all.
    probe.pass.set_glint_options(0.125, 0.0);
    let off = probe.render(0.0);
    assert_eq!(off, [0, 0, 0, 255], "zero strength adds zero lift");

    // A value the slider cannot produce falls back to the shipped default
    // instead of freezing the foil.
    probe.pass.set_glint_options(f32::NAN, f32::INFINITY);
    assert_eq!(
        probe.pass.glint_options(),
        (DEFAULT_GLINT_SPEED, DEFAULT_GLINT_STRENGTH)
    );
}

/// `RenderType.eyes` on a real attachment: a white emissive texel reaches the
/// target at full strength, and `vertexColor` scales it — the pass binds no
/// light map, so nothing else can darken it.
#[test]
fn emissive_layers_render_unlit_fullbright() {
    let Some(probe) = Probe::new() else {
        megu_client_gpu::renderer::skip_without_gpu("no Vulkan adapter");
        return;
    };
    let mut probe = probe.with_atlas(1, 1, &[255, 255, 255, 255]);
    let mesh = ndc_quad([0.5, 0.5]);
    probe.stage(&[EntityAdditiveOverlay {
        scroll: [0.0, 0.0],
        mesh: &mesh,
        origin: [0.0; 3],
        uv: Some([0.0, 0.0, 1.0, 1.0]),
        tint: [1.0; 3],
        lane: EntityOverlayLane::Emissive,
    }]);
    assert_eq!(probe.pass.quad_counts(), (0, 1, 0));
    let full = probe.render(0.0);
    assert_eq!(
        full,
        [255, 255, 255, 255],
        "a white emissive layer is full bright, never light-mapped"
    );

    // `rendertype_eyes.fsh` multiplies by `vertexColor`: half tint, half
    // coverage in linear light.
    probe.stage(&[EntityAdditiveOverlay {
        scroll: [0.0, 0.0],
        mesh: &mesh,
        origin: [0.0; 3],
        uv: Some([0.0, 0.0, 1.0, 1.0]),
        tint: [0.5; 3],
        lane: EntityOverlayLane::Emissive,
    }]);
    let half = probe.render(0.0);
    assert!(
        (i32::from(half[0]) - 128).abs() <= 2,
        "half vertex colour must halve the linear term, saw {half:?}"
    );
}

/// The glint lane paints nothing until its texture is resident: a staged quad
/// with no sheet keeps the attachment exactly as cleared, and the emissive lane
/// is untouched by that.
#[test]
fn a_lane_without_its_texture_paints_nothing() {
    let Some(probe) = Probe::new() else {
        megu_client_gpu::renderer::skip_without_gpu("no Vulkan adapter");
        return;
    };
    let mut probe = probe.with_atlas(1, 1, &[255, 255, 255, 255]);
    let mesh = ndc_quad(RED_TEXEL_UV);
    probe.stage(&[EntityAdditiveOverlay {
        scroll: [0.0, 0.0],
        mesh: &mesh,
        origin: [0.0; 3],
        uv: None,
        tint: [1.0; 3],
        lane: EntityOverlayLane::ArmorGlint,
    }]);
    assert_eq!(probe.pass.quad_counts(), (1, 0, 0));
    assert!(!probe.pass.glint_loaded());
    let pixel = probe.render(0.0);
    assert_eq!(
        pixel,
        [0, 0, 0, 255],
        "a missing glint sheet must not paint the fallback texel"
    );

    // The emissive lane on the same frame is resourced and does draw.
    probe.stage(&[EntityAdditiveOverlay {
        scroll: [0.0, 0.0],
        mesh: &mesh,
        origin: [0.0; 3],
        uv: Some([0.0, 0.0, 1.0, 1.0]),
        tint: [1.0; 3],
        lane: EntityOverlayLane::Emissive,
    }]);
    assert_eq!(probe.render(0.0), [255, 255, 255, 255]);
}

/// An entity whose facts carried no overlay stages nothing, and the composed
/// world keeps the pixels the base pass wrote.
#[test]
fn an_empty_overlay_set_draws_nothing() {
    let Some(mut probe) = Probe::new() else {
        megu_client_gpu::renderer::skip_without_gpu("no Vulkan adapter");
        return;
    };
    probe.stage(&[]);
    assert_eq!(probe.pass.quad_counts(), (0, 0, 0));
    assert_eq!(probe.pass.index_counts(), (0, 0, 0));
    assert_eq!(probe.render(0.0), [0, 0, 0, 255]);
}

// ---------------------------------------------------------------------------
// `RenderType.ENTITY_SHADOW`
// ---------------------------------------------------------------------------

/// `gfh.H(loc)` builds `entity_shadow` with `h` =
/// `TRANSLUCENT_TRANSPARENCY` — `blendFuncSeparate(SRC_ALPHA,
/// ONE_MINUS_SRC_ALPHA, ONE, ONE_MINUS_SRC_ALPHA)` — `LEQUAL_DEPTH_TEST`, and
/// no write-mask shard. The lane is read out of `pipeline_state()`, the struct
/// `EntityOverlayPass::new` builds the pipeline from, so this pins the
/// production descriptor.
#[test]
fn entity_shadow_lane_alpha_composites_the_ground() {
    assert_eq!(
        ENTITY_SHADOW_BLEND.color.src_factor,
        wgpu::BlendFactor::SrcAlpha
    );
    assert_eq!(
        ENTITY_SHADOW_BLEND.color.dst_factor,
        wgpu::BlendFactor::OneMinusSrcAlpha
    );
    assert_eq!(
        ENTITY_SHADOW_BLEND.color.operation,
        wgpu::BlendOperation::Add
    );
    // `TRANSLUCENT_TRANSPARENCY`'s alpha half: `ONE, ONE_MINUS_SRC_ALPHA`.
    assert_eq!(ENTITY_SHADOW_BLEND.alpha.src_factor, wgpu::BlendFactor::One);
    assert_eq!(
        ENTITY_SHADOW_BLEND.alpha.dst_factor,
        wgpu::BlendFactor::OneMinusSrcAlpha
    );

    let state = EntityOverlayLane::EntityShadow.pipeline_state();
    assert_eq!(state.blend, ENTITY_SHADOW_BLEND);
    assert_eq!(state.depth_compare, wgpu::CompareFunction::LessEqual);
    assert!(!state.depth_write, "the shadow decal never writes depth");
    assert_eq!(state.cull, None, "`entity_shadow` binds NO_CULL");
    assert_eq!(
        EntityOverlayLane::EntityShadow.fragment_entry(),
        "shadow_fs"
    );
    assert_eq!(
        EntityOverlayLane::EntityShadow.label(),
        "entity-overlay-entity-shadow"
    );
    // The shadow is the only alpha-composited lane, and every other lane stays
    // additive.
    for lane in EntityOverlayLane::ALL {
        assert_eq!(
            lane.blend().color.src_factor == wgpu::BlendFactor::SrcAlpha,
            lane == EntityOverlayLane::EntityShadow,
            "{} must {} alpha-composite",
            lane.label(),
            if lane == EntityOverlayLane::EntityShadow {
                ""
            } else {
                "not"
            }
        );
    }
    assert_eq!(EntityOverlayLane::ALL.len(), 4);
}

/// `rendertype_entity_shadow.fsh` samples `clamp(texCoord0, 0, 1)` and returns
/// `texel * vertexColor * ColorModulator` with **no** `a < 0.1` discard: the
/// disc's smooth `tRNS` ramp *is* the falloff, and a threshold would cut it into
/// a hard-edged coin. The glint and swirl stages keep their own discard, so this
/// pins the shadow stage specifically.
#[test]
fn shadow_fs_keeps_the_sheets_smooth_alpha_ramp() {
    let source = ENTITY_OVERLAY_WGSL;
    let stage = source
        .split("@fragment")
        .find(|block| block.contains("fn shadow_fs("))
        .expect("`shadow_fs` must exist");
    let stage_code: String = stage
        .lines()
        .map(|l| l.split("//").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !stage_code.contains("discard"),
        "the shadow stage must not hard-discard alpha:\n{stage}"
    );
    assert!(
        stage.contains("texel.a * in.tint.a"),
        "the shadow's strength is `shadow.png`'s alpha times `renderShadowPart`'s:\n{stage}"
    );
    assert!(
        stage.contains("clamp("),
        "`texCoord0` is clamped to the sheet, like vanilla's `clamp(texCoord0, 0, 1)`:\n{stage}"
    );
    // The stage is a real entry point under the naga validator too.
    let module = compile_and_validate("ENTITY_OVERLAY_WGSL", source);
    assert!(has_entry_point(&module, ShaderStage::Fragment, "shadow_fs"));
    // `a < 0.1` discards survive on the lanes vanilla gives them to.
    for entry in ["glint_fs", "energy_swirl_fs"] {
        let block = source
            .split("@fragment")
            .find(|block| block.contains(&format!("fn {entry}(")))
            .expect("stage present");
        assert!(block.contains("discard"), "{entry} keeps its discard");
    }
}

/// `misc/shadow.png` is bound standalone (it carries `{"texture": {"clamp":
/// true}}`), so the pass ships the procedural disc before the sheet lands. The
/// fallback must be the *shape* — black rgb, a radial alpha ramp — not the 1x1
/// white texel the other lanes retire, which would paint a solid black cell.
#[test]
fn the_procedural_shadow_disc_is_black_with_a_radial_ramp() {
    let disc = procedural_entity_shadow_texture();
    assert_eq!((disc.width, disc.height), (64, 64));
    assert!(!disc.from_jar);
    assert_eq!(disc.rgba.len(), 64 * 64 * 4);
    let at = |x: usize, y: usize| {
        let base = (y * 64 + x) * 4;
        [
            disc.rgba[base],
            disc.rgba[base + 1],
            disc.rgba[base + 2],
            disc.rgba[base + 3],
        ]
    };
    assert_eq!(at(32, 32)[3], 255, "the disc's centre is opaque");
    assert_eq!(at(0, 0)[3], 0, "its corners are empty");
    assert_eq!(at(63, 63)[3], 0);
    for y in 0..64 {
        for x in 0..64 {
            assert_eq!(
                &at(x, y)[..3],
                &[0, 0, 0],
                "every texel is black ({x}, {y})"
            );
        }
    }
    // The ramp is monotone from the centre out along one axis, and never
    // saturates past the sheet's own opaque radius.
    let row: Vec<u8> = (32..64).map(|x| at(x, 32)[3]).collect();
    assert!(row.windows(2).all(|pair| pair[0] >= pair[1]), "{row:?}");
    assert_eq!(row[0], 255);
    assert_eq!(*row.last().unwrap(), 0);
}

/// `renderShadowPart`'s per-cell alpha rides the lit stream's packed-RGB
/// `tint_index` word as `linear_to_srgb(1 - darkness)`; the shadow lane needs the
/// alpha itself. A wrong inversion makes shadows inverted or invisible, so this
/// pins both the decode and the staged vertex value.
#[test]
fn the_shadow_lane_decodes_the_cells_darkness_instead_of_inverting_it() {
    // `entity_aux_visuals::shadow_tint_index`'s word, term for term.
    let word = |darkness: f32| -> i32 {
        let byte = (linear_to_srgb(1.0 - darkness).clamp(0.0, 1.0) * 255.0).round() as u32;
        ((0x0100_0000u32 | (1 << 30)) | (byte << 16) | (byte << 8) | byte) as i32
    };
    for darkness in [0.0, 0.25, 0.5, 0.75, 1.0] {
        let decoded = entity_shadow_quad_strength(word(darkness)).expect("packed word");
        assert!(
            (decoded - darkness).abs() < 0.01,
            "darkness {darkness} must decode to itself, got {decoded}"
        );
    }
    // A quad with no packed word (a Megu contact shadow, `tint_index == -1`)
    // carries no per-cell value; a word missing the flag pair is rejected too.
    assert_eq!(entity_shadow_quad_strength(-1), None);
    assert_eq!(entity_shadow_quad_strength(0x0000_8080), None);

    // Staged geometry: the sheet supplies the disc and the quad's own darkness
    // is the vertex alpha.
    let mesh = ExtrudedMesh {
        quads: vec![rig_quad(
            [0.0, 64.0, 0.0],
            [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]],
            word(0.4),
        )],
    };
    let overlay = entity_shadow_overlay(&mesh, [0.0, 0.0, 0.0, 1.0]);
    assert_eq!(overlay.lane, EntityOverlayLane::EntityShadow);
    assert_eq!(overlay.uv, None, "the sheet is bound standalone");
    let geometry = EntityOverlayGeometry::build(&[overlay]);
    assert_eq!(geometry.shadow_quad_count(), 1);
    // The alpha composite is a separate stream, so the additive diagnostics
    // keep reporting the three additive lanes.
    assert_eq!(geometry.quad_counts(), (0, 0, 0));
    let staged = geometry.shadow_vertices[0].tint;
    assert_eq!([staged[0], staged[1], staged[2]], [0.0, 0.0, 0.0]);
    assert!(
        (staged[3] - 0.4).abs() < 0.01,
        "the quad's own darkness stages as the vertex alpha, got {}",
        staged[3]
    );
    // World-space positions reach the stage untouched.
    assert_eq!(geometry.shadow_vertices[0].position, [0.0, 64.0, 0.0]);
}

/// A shadow quad without a packed word uses the overlay's mesh-level strength —
/// the Megu contact-shadow lane, whose alpha the staging seam folds into an
/// achromatic tint. Zero strength stages zero geometry weight, never an opaque
/// disc.
#[test]
fn a_quad_without_a_packed_word_uses_the_mesh_level_strength() {
    let mesh = one_quad_mesh([[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]]);
    let geometry =
        EntityOverlayGeometry::build(&[entity_shadow_overlay(&mesh, [0.0, 0.0, 0.0, 0.3])]);
    assert_eq!(geometry.shadow_quad_count(), 1);
    assert!((geometry.shadow_vertices[3].tint[3] - 0.3).abs() < 1e-6);

    // A non-finite strength is a zero, not a NaN vertex attribute.
    let degenerate =
        EntityOverlayGeometry::build(&[entity_shadow_overlay(&mesh, [0.0, 0.0, 0.0, f32::NAN])]);
    assert_eq!(degenerate.shadow_vertices[0].tint[3], 0.0);
}
