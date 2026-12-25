// SPDX-License-Identifier: LGPL-3.0-or-later

use super::super::{
    portal_half_space_clip_plane, push_lit_draw, CompositeDrawUniforms, COMPOSITE_IDENTITY,
    PORTAL_CLIP_DISABLED,
};
use crate::subworld_render::{lit_wgsl_f16, COMPOSITE_LIT_WGSL, DRAW_UNIFORM_STRIDE};

/// Distance of `p` from the plane, in the exact form the fragment stage
/// evaluates: `>= 0` is kept, `< 0` is discarded.
fn keep_value(clip: [f32; 4], p: [f32; 3]) -> f32 {
    p[0] * clip[0] + p[1] * clip[1] + p[2] * clip[2] + clip[3]
}

/// `clip_keep` is reclaimed stride padding, not a new lane: the record
/// stays one [`DRAW_UNIFORM_STRIDE`] and the plane lands at the byte
/// offset the lit WGSL `DrawUniforms` declares it at (2 x `mat4x4` +
/// 2 x `vec4` = 160).
#[test]
fn the_portal_clip_reclaims_padding_without_moving_the_stride() {
    assert_eq!(
        std::mem::size_of::<CompositeDrawUniforms>(),
        DRAW_UNIFORM_STRIDE as usize,
        "the clip plane must not grow the dynamic-offset stride"
    );
    let draw = CompositeDrawUniforms::default();
    let base = std::ptr::addr_of!(draw) as usize;
    assert_eq!(std::ptr::addr_of!(draw.params2) as usize - base, 144);
    assert_eq!(
        std::ptr::addr_of!(draw.clip_keep) as usize - base,
        160,
        "clip_keep must directly follow params2"
    );
    assert_eq!(
        draw._stride_pad.len(),
        20,
        "176 B of data + 80 B of pad = the 256 B stride"
    );
    assert_eq!(draw.clip_keep, PORTAL_CLIP_DISABLED);
}

/// The two halves of a straddling body keep opposite sides of the same
/// plane: `+n` survives and `-n` is cut, with the plane itself
/// inclusive so the two passes meet at exactly one rasterized edge.
#[test]
fn the_keep_side_is_the_normal_side_of_the_plane() {
    let clip = portal_half_space_clip_plane([0.0, 0.0, 0.0], [0.0, 0.0, 1.0]);
    assert_eq!(clip, [0.0, 0.0, 1.0, 0.0]);
    assert!(keep_value(clip, [0.0, 0.0, 3.0]) > 0.0);
    assert!(keep_value(clip, [0.0, 0.0, -3.0]) < 0.0);
    assert_eq!(
        keep_value(clip, [7.0, -2.0, 0.0]),
        0.0,
        "the plane itself belongs to both sides"
    );
    // The mirrored half keeps the other direction from the same plane.
    let mirrored = portal_half_space_clip_plane([0.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
    assert!(keep_value(mirrored, [0.0, 0.0, -3.0]) > 0.0);
    assert!(keep_value(mirrored, [0.0, 0.0, 3.0]) < 0.0);

    // A non-unit normal normalizes; an offset point moves `w`, so the
    // gate plane the spec reports in world blocks is honoured as-is.
    let clip = portal_half_space_clip_plane([0.0, 0.0, 5.0], [0.0, 0.0, -2.0]);
    assert_eq!(clip, [0.0, 0.0, -1.0, 5.0]);
    assert!(keep_value(clip, [0.0, 0.0, 4.0]) > 0.0);
    assert_eq!(keep_value(clip, [0.0, 0.0, 5.0]), 0.0);
    assert!(keep_value(clip, [0.0, 0.0, 6.0]) < 0.0);
}

/// A body that cannot state a plane is drawn whole on the vanilla path:
/// a degenerate plane disables the clip instead of silently clipping a
/// half that has no evidence behind it.
#[test]
fn a_degenerate_plane_fails_closed_to_the_vanilla_draw() {
    assert_eq!(PORTAL_CLIP_DISABLED, [0.0; 4]);
    for normal in [
        [0.0, 0.0, 0.0],
        [f32::NAN, 0.0, 0.0],
        [0.0, f32::INFINITY, 0.0],
        [1.0e-30, 0.0, 0.0],
    ] {
        assert_eq!(
            portal_half_space_clip_plane([1.0, 2.0, 3.0], normal),
            PORTAL_CLIP_DISABLED,
            "normal {normal:?} must fail closed"
        );
    }
    for point in [[f32::NAN, 0.0, 0.0], [0.0, f32::INFINITY, 0.0]] {
        assert_eq!(
            portal_half_space_clip_plane(point, [0.0, 0.0, 1.0]),
            PORTAL_CLIP_DISABLED,
            "point {point:?} must fail closed"
        );
    }
}

/// The production staging path really writes the plane into the record,
/// and the vanilla draw stays zeroed so no unarmed frame changes.
#[test]
fn the_draw_staging_carries_the_plane_into_the_uniform() {
    let mut draws: Vec<CompositeDrawUniforms> = Vec::new();
    let plane = portal_half_space_clip_plane([0.0, 64.0, 0.0], [0.0, 1.0, 0.0]);
    assert_eq!(plane, [0.0, 1.0, 0.0, -64.0]);
    let offset = push_lit_draw(
        &mut draws,
        &COMPOSITE_IDENTITY,
        COMPOSITE_IDENTITY,
        1.0,
        1.0,
        0,
        0.0,
        false,
        plane,
    );
    let index = |offset: u32| (offset / DRAW_UNIFORM_STRIDE) as usize;
    assert_eq!(draws[index(offset)].clip_keep, plane);
    let plain = push_lit_draw(
        &mut draws,
        &COMPOSITE_IDENTITY,
        COMPOSITE_IDENTITY,
        1.0,
        1.0,
        0,
        0.0,
        false,
        PORTAL_CLIP_DISABLED,
    );
    assert_eq!(draws[index(plain)].clip_keep, [0.0; 4]);
    assert_eq!(draws[index(plain)]._stride_pad, [0.0; 20]);
}

/// The WGSL side of the contract: the uniform declares the plane after
/// `params2` (the offset the Rust record pins), and `lit_fs` evaluates
/// it exactly once, ahead of every other fragment work. The `f16` twin
/// is spliced from the same source, so both builds get the guard.
#[test]
fn lit_wgsl_declares_the_clip_and_discards_the_cut_side() {
    let f16 = lit_wgsl_f16();
    for (name, source) in [
        ("COMPOSITE_LIT_WGSL", COMPOSITE_LIT_WGSL),
        ("lit_wgsl_f16", f16.as_str()),
    ] {
        let field = source
            .find("clip_keep: vec4<f32>,")
            .unwrap_or_else(|| panic!("{name}: clip_keep uniform field missing"));
        let guard = source
            .find("if (dot(draw.clip_keep.xyz, draw.clip_keep.xyz) > 0.0) {")
            .unwrap_or_else(|| panic!("{name}: the disabled-clip guard is missing"));
        let discard = source
            .find("if (dot(in.world, draw.clip_keep.xyz) + draw.clip_keep.w < 0.0) {")
            .unwrap_or_else(|| panic!("{name}: the fragment discard is missing"));
        assert!(field < guard, "{name}: the field must be declared first");
        assert!(guard < discard, "{name}: the guard wraps the discard");
        assert!(
            source[..guard].contains("@fragment"),
            "{name}: the clip belongs to the fragment stage"
        );
        assert_eq!(
            source.matches("dot(in.world, draw.clip_keep.xyz)").count(),
            1,
            "{name}: the half-space test must not be duplicated"
        );
        // The clip reads the same absolute world position the lit vertex
        // stages build from `draw.model`.
        assert!(
            source.contains("@location(0) world: vec3<f32>,"),
            "{name}: the world varying the clip reads is missing"
        );
    }
    // A plain lit draw never enters the clip: the zeroed plane short-
    // circuits the guard before the fragment does any other work.
    let guard = COMPOSITE_LIT_WGSL
        .find("if (dot(draw.clip_keep.xyz, draw.clip_keep.xyz) > 0.0) {")
        .expect("guard");
    let normalize = COMPOSITE_LIT_WGSL.rfind("let n = normalize(in.normal);").expect("n");
    assert!(guard < normalize, "the clip must run before the shading");
}
