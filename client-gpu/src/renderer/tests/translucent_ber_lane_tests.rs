// SPDX-License-Identifier: LGPL-3.0-or-later

use super::super::entity_meshes::ber_material_slot;
use super::super::{
    build_entity_ber_geometry_mapped_into, push_lit_draw, push_translucent_ber_draw,
    CompositeDrawUniforms, EntityBerGeometry, COMPOSITE_IDENTITY, PORTAL_CLIP_DISABLED,
};
use crate::subworld_render::{COMPOSITE_LIT_WGSL, DRAW_UNIFORM_STRIDE};
use megu_client_mesh::vanilla_plus_3d::{
    beacon_beam_glow_tint, with_quad_alpha, ExtrudedMesh, ExtrudedQuad,
    VANILLA_BEACON_GLOW_ALPHA,
};

fn quad(tint_index: i32) -> ExtrudedQuad {
    ExtrudedQuad {
        positions: [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
        ],
        normal: [0.0, 0.0, 1.0],
        uv: [[0.0, 0.0]; 4],
        tint_index,
    }
}

/// The beacon glow planes go to the translucent bucket with vanilla's
/// `32/255`, and never reach the opaque or shadow-receiver streams — that
/// is what stops a beam depth-occluding the world behind it.
#[test]
fn beacon_glow_planes_land_in_the_translucent_bucket() {
    let mut mesh = ExtrudedMesh::new();
    mesh.quads.push(quad(-1));
    mesh.quads.push(quad(beacon_beam_glow_tint([1.0, 0.0, 0.0])));
    let mut geometry = EntityBerGeometry::default();
    // A dark sample so a light-ramped albedo would be obviously wrong.
    build_entity_ber_geometry_mapped_into(
        &mut geometry,
        [(&mesh, [0.0; 3], [1.0; 3], None, Some((0, 0)), None)],
        &mut |_, _, _| (0, 0),
        0.0,
    );
    assert_eq!(geometry.vertices.len(), 4, "opaque quad only");
    assert_eq!(geometry.lit_vertices.len(), 4, "opaque quad only");
    assert_eq!(geometry.translucent_vertices.len(), 4, "glow quad only");
    assert_eq!(geometry.translucent_indices.len(), 6);
    let alpha = geometry.translucent_vertices[0].material_flags();
    assert_eq!(alpha, VANILLA_BEACON_GLOW_ALPHA);
    assert_eq!(alpha, 32, "vanilla FastColor.ARGB32.color(32, color)");
    // The lane is unlit: the packed colour reaches the vertex unramped,
    // where the opaque quad took the `(0, 0)` light ramp.
    let glow = geometry.translucent_vertices[0].albedo();
    let body = geometry.vertices[0].albedo();
    assert!((glow[0] - 1.0).abs() < 0.02, "unlit tint: {glow:?}");
    assert!(
        body[0] < 0.5,
        "the opaque quad still takes the light ramp: {body:?}"
    );
}

/// A translucent mesh with no opaque sibling leaves the opaque streams
/// empty, so the opaque draw count stays zero.
#[test]
fn an_all_translucent_mesh_empties_the_opaque_streams() {
    let mut mesh = ExtrudedMesh::new();
    mesh.quads.push(quad(with_quad_alpha(-1, 64)));
    let mut geometry = EntityBerGeometry::default();
    build_entity_ber_geometry_mapped_into(
        &mut geometry,
        [(&mesh, [0.0; 3], [1.0; 3], None, Some((15, 15)), None)],
        &mut |_, _, _| (15, 15),
        1.0,
    );
    assert!(geometry.vertices.is_empty());
    assert!(geometry.lit_vertices.is_empty());
    assert_eq!(geometry.translucent_vertices.len(), 4);
    assert_eq!(
        geometry.translucent_vertices[0].material_flags(),
        megu_client_mesh::vanilla_plus_3d::quad_alpha_byte(with_quad_alpha(-1, 64))
    );
}

/// A translucent quad still resolves its material slot. The alpha lane sits
/// above the material identity, so an unmasked `u16::try_from` would drop
/// the slot — and with it the per-material retint/retexture — for exactly
/// the quads this lane routes.
#[test]
fn translucent_quads_keep_their_material_slot() {
    let slot = super::super::BerMaterialSlot {
        material: 12,
        uv_rect: Some([0.0, 0.0, 0.5, 0.5]),
        tint: Some([0.25, 0.5, 0.75]),
    };
    let materials = [slot];
    let opaque = quad(12);
    assert!(ber_material_slot(Some(&materials), &opaque).is_some());
    let translucent = quad(with_quad_alpha(12, VANILLA_BEACON_GLOW_ALPHA));
    assert_ne!(translucent.tint_index, 12, "the alpha lane has to be set");
    let resolved = ber_material_slot(Some(&materials), &translucent)
        .expect("the alpha lane is orthogonal to material identity");
    assert_eq!(resolved.material, 12);
    assert_eq!(resolved.tint, Some([0.25, 0.5, 0.75]));
    // A packed-RGB tint is still not a material identity, alpha lane or not.
    assert!(ber_material_slot(
        Some(&materials),
        &quad(beacon_beam_glow_tint([1.0, 0.0, 0.0]))
    )
    .is_none());
}

/// The lane's draw uniform is `params.z = 3`, which is the only thing that
/// selects both the alpha byte reading in `lit_vs` and the unlit fragment
/// stage; the opaque lane stays at `0`.
#[test]
fn translucent_lane_draw_uniform_selects_mode_three() {
    let mut draws: Vec<CompositeDrawUniforms> = Vec::new();
    let opaque = push_lit_draw(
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
    let translucent = push_translucent_ber_draw(&mut draws, &COMPOSITE_IDENTITY);
    let index = |offset: u32| (offset / DRAW_UNIFORM_STRIDE) as usize;
    assert_eq!(draws[index(opaque)].params[2], 0.0);
    assert_eq!(draws[index(translucent)].params[2], 3.0);
    // Both lanes keep the draw-level alpha/fade at 1.0: the per-quad alpha
    // is the vertex byte, not a draw property.
    assert_eq!(&draws[index(translucent)].params[..2], &[1.0, 1.0]);
}

/// The WGSL side of the contract: mode 3 reads the flags byte as alpha,
/// stays out of the vertex-light and auxiliary lanes, and never takes the
/// dynamic-light walk.
#[test]
fn lit_wgsl_carries_the_translucent_ber_mode() {
    assert!(COMPOSITE_LIT_WGSL.contains("fn translucent_ber_mode() -> bool"));
    assert!(
        COMPOSITE_LIT_WGSL.contains("f32(packed) / 255.0"),
        "the alpha byte has to reach the fragment stage as /255"
    );
    // The shared predicates exclude 3 instead of swallowing it: mode 3
    // must not also read as shaped terrain (mode 1) or the flame lane (2).
    assert!(COMPOSITE_LIT_WGSL.contains("draw.params.z >= 0.5 && draw.params.z < 2.5"));
    assert!(COMPOSITE_LIT_WGSL.contains("draw.params.z >= 1.5 && draw.params.z < 2.5"));
    assert!(COMPOSITE_LIT_WGSL.contains("let unlit = translucent_ber_mode();"));
    assert!(COMPOSITE_LIT_WGSL.contains("if !unlit {"));
}
