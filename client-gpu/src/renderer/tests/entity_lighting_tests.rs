// SPDX-License-Identifier: LGPL-3.0-or-later

use super::super::{
    build_entity_ber_geometry, build_entity_ber_geometry_mapped_into, entity_quad_tint,
    lit_subworld_mesh, vanilla_light_brightness, EntityBerGeometry, LitTerrainVertex,
};
use crate::subworld_render::{box_mesh, SubWorldTransform};
use megu_client_mesh::vanilla_plus_3d::{BoxUv, ExtrudedMesh, ExtrudedQuad};

/// Test-only view of the lit stream — production consumes the combined
/// [`build_entity_ber_geometry`] pass.
fn build_lit_entity_ber_geometry(
    meshes: &[(&ExtrudedMesh, [f32; 3], [f32; 3])],
    sample_light: &mut impl FnMut(f32, f32, f32) -> (u8, u8),
) -> (Vec<LitTerrainVertex>, Vec<u32>) {
    let geometry = build_entity_ber_geometry(meshes, sample_light, 1.0);
    (geometry.lit_vertices, geometry.lit_indices)
}

fn quad(y: f32, normal: [f32; 3], tint_index: i32) -> ExtrudedQuad {
    ExtrudedQuad {
        positions: [
            [0.0, y, 0.0],
            [1.0, y, 0.0],
            [1.0, y + 0.25, 0.0],
            [0.0, y + 0.25, 0.0],
        ],
        normal,
        uv: [[0.0, 0.0]; 4],
        tint_index,
    }
}

#[test]
fn parts_sample_separate_light_and_keep_face_normals() {
    let mesh = ExtrudedMesh {
        quads: vec![
            quad(0.0, [1.0, 0.0, 0.0], -1),
            quad(2.0, [0.0, 0.0, -1.0], -1),
        ],
    };
    let (vertices, indices) =
        build_lit_entity_ber_geometry(&[(&mesh, [4.0, 0.0, 8.0], [1.0; 3])], &mut |_, y, _| {
            if y < 1.0 {
                (0, 0)
            } else {
                (14, 15)
            }
        });
    assert_eq!(indices.len(), 12);
    assert!(vertices[..4].iter().all(|v| v.light_attr == 0));
    assert!(vertices[4..]
        .iter()
        .all(|v| v.light_attr == ((14 << 5) | (15 << 9))));
    assert!(vertices[..4].iter().all(|v| v.normal == [1.0, 0.0, 0.0]));
    assert!(vertices[4..].iter().all(|v| v.normal == [0.0, 0.0, -1.0]));
}

/// `EntityRenderer.getPackedLightCoords` packs **one** light per entity at
/// the light-probe (eye) position and hands that single int to the whole
/// model. A packed mesh light must therefore win over the per-quad
/// centroid sampler for every quad, however far apart they are: a rig
/// straddling a `block 15 / sky 0` floor edge keeps one identical
/// `light_attr` from feet to head instead of a split-lit model.
#[test]
fn packed_entity_light_overrides_the_per_quad_centroid_sampler() {
    let mesh = ExtrudedMesh {
        quads: vec![
            quad(0.0, [0.0, 1.0, 0.0], -1), // feet
            quad(1.8, [0.0, 1.0, 0.0], -1), // head, 1.8 blocks up
        ],
    };
    let mut geometry = EntityBerGeometry::default();
    build_entity_ber_geometry_mapped_into(
        &mut geometry,
        [(&mesh, [4.0, 0.0, 8.0], [1.0; 3], None, Some((15, 0)), None)],
        // A sampler that would split the two quads if it were consulted.
        &mut |_, y, _| if y < 1.0 { (15, 0) } else { (0, 15) },
        1.0,
    );
    // `sky_light` is 0 here, so the packed word is the block nibble alone.
    let packed = 15_u32 << 5;
    assert_eq!(geometry.lit_vertices.len(), 8);
    assert!(geometry.lit_vertices.iter().all(|v| v.light_attr == packed));
    // The composite fallback stream consumes the same sample, so
    // `Shadows: Off` cannot disagree with the receiver path.
    assert_eq!(geometry.vertices.len(), 8);
}

/// The centroid sampler still owns meshes with no entity behind them —
/// contact shadows keep per-quad light.
#[test]
fn unsupplied_mesh_light_falls_back_to_the_centroid_sampler() {
    let mesh = ExtrudedMesh {
        quads: vec![
            quad(0.0, [0.0, 1.0, 0.0], -1),
            quad(2.0, [0.0, 1.0, 0.0], -1),
        ],
    };
    let mut geometry = EntityBerGeometry::default();
    build_entity_ber_geometry_mapped_into(
        &mut geometry,
        [(&mesh, [0.0; 3], [1.0; 3], None, None, None)],
        &mut |_, y, _| if y < 1.0 { (0, 0) } else { (14, 15) },
        1.0,
    );
    assert!(geometry.lit_vertices[..4].iter().all(|v| v.light_attr == 0));
    assert!(geometry.lit_vertices[4..]
        .iter()
        .all(|v| v.light_attr == ((14 << 5) | (15 << 9))));
}

#[test]
fn textured_entity_uvs_remap_into_atlas_rect_without_losing_material_flag() {
    let mut source = quad(0.0, [0.0, 1.0, 0.0], -1);
    source.uv = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
    let mesh = ExtrudedMesh {
        quads: vec![source],
    };
    let mut geometry = EntityBerGeometry::default();
    build_entity_ber_geometry_mapped_into(
        &mut geometry,
        [(
            &mesh,
            [0.0; 3],
            [1.0; 3],
            Some([0.2, 0.3, 0.6, 0.9]),
            None,
            None,
        )],
        &mut |_, _, _| (0, 15),
        1.0,
    );
    assert_eq!(geometry.vertices[0].uv, [0.2, 0.3]);
    assert_eq!(geometry.vertices[1].uv, [0.6, 0.3]);
    assert_eq!(geometry.vertices[2].uv, [0.6, 0.9]);
    assert!(geometry
        .vertices
        .iter()
        .all(|vertex| vertex.material_flags() == 2));
}

#[test]
fn vanilla_box_sheet_uvs_compose_into_atlas_rect_without_rescaling() {
    let mut mesh = ExtrudedMesh::new();
    mesh.push_vanilla_box([0.0; 3], [0.5, 0.5, 0.5], 0.0, BoxUv::new(0, 0, 64, 64), -1);
    let atlas_rect = [0.2, 0.3, 0.6, 0.9];
    let mut geometry = EntityBerGeometry::default();
    build_entity_ber_geometry_mapped_into(
        &mut geometry,
        [(&mesh, [0.0; 3], [1.0; 3], Some(atlas_rect), None, None)],
        &mut |_, _, _| (0, 15),
        1.0,
    );
    assert_eq!(geometry.vertices.len(), 24);
    for (corner, vertex) in geometry.vertices.iter().take(4).enumerate() {
        let local = mesh.quads[0].uv[corner];
        let expected = [
            atlas_rect[0] + (atlas_rect[2] - atlas_rect[0]) * local[0],
            atlas_rect[1] + (atlas_rect[3] - atlas_rect[1]) * local[1],
        ];
        assert!((vertex.uv[0] - expected[0]).abs() < 1e-6);
        assert!((vertex.uv[1] - expected[1]).abs() < 1e-6);
    }
    assert!(geometry
        .vertices
        .iter()
        .all(|vertex| vertex.material_flags() == 2));
}

#[test]
fn invalid_entity_atlas_rect_fails_closed_before_either_stream() {
    let mesh = ExtrudedMesh {
        quads: vec![quad(0.0, [0.0, 1.0, 0.0], -1)],
    };
    let mut geometry = EntityBerGeometry::default();
    build_entity_ber_geometry_mapped_into(
        &mut geometry,
        [(
            &mesh,
            [0.0; 3],
            [1.0; 3],
            Some([0.2, f32::NAN, 0.6, 0.9]),
            None,
            None,
        )],
        &mut |_, _, _| (0, 15),
        1.0,
    );
    assert!(geometry.vertices.is_empty());
    assert!(geometry.indices.is_empty());
    assert!(geometry.lit_vertices.is_empty());
    assert!(geometry.lit_indices.is_empty());
}

#[test]
fn packed_rgb_tints_decode_while_regular_tint_indices_stay_compatible() {
    let tint = entity_quad_tint((1 << 30) | 0x0100_0000 | 0x804020, [1.0; 3]);
    // `0x80` is sRGB 0.502, which is linear 0.2159 — the constant
    // `client-port::color`'s own test pins.
    assert!((tint[0] - 0.2158605).abs() < 1e-6, "{tint:?}");
    assert!(tint[1] > 0.0 && tint[1] < tint[0], "{tint:?}");
    assert!(tint[2] > 0.0 && tint[2] < tint[1], "{tint:?}");
    assert_eq!(entity_quad_tint(1, [0.2, 0.4, 0.6]), [0.2, 0.4, 0.6]);
    assert_eq!(entity_quad_tint(-1, [0.2, 0.4, 0.6]), [0.2, 0.4, 0.6]);
}

/// The eleven vanilla dye colours: a dye tint is a gamma byte triple and
/// must arrive in linear light, because the entity atlas is decoded.
#[test]
fn dye_tints_are_decoded_into_linear_light() {
    // IEC 61966-2-1, written out here so the assertion is independent of
    // the helper under test.
    fn eotf(channel: u8) -> f32 {
        let c = f32::from(channel) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }
    // White wool is `#FFFFFF`, so the tint *is* the dye colour.
    let dyes = [
        ("white", 0x00F9_FFFEu32),
        ("orange", 0x00F9_800Fu32),
        ("magenta", 0x00C7_4EBDu32),
        ("light_blue", 0x003A_B3DAu32),
        ("yellow", 0x00FE_D83Eu32),
        ("lime", 0x0080_C71Fu32),
        ("pink", 0x00F3_8DACu32),
        ("gray", 0x0047_4F52u32),
        ("light_gray", 0x008E_8E86u32),
        ("cyan", 0x0016_9C9Cu32),
        ("purple", 0x0089_32B5u32),
    ];
    for (name, dye) in dyes {
        let packed = (1 << 30) | 0x0100_0000 | dye;
        let tint = entity_quad_tint(packed as i32, [1.0; 3]);
        for (channel, &value) in tint.iter().enumerate() {
            let byte = ((dye >> (16 - 8 * channel)) & 0xff) as u8;
            let expected = eotf(byte);
            assert!(
                (value - expected).abs() < 1e-6,
                "{name} channel {channel}: {value} vs {expected}",
            );
        }
        // A mid dye is far darker in linear than its gamma byte suggests.
        if dye == 0x0047_4F52 {
            assert!(tint[1] < 0.10, "gray dye must not stay at 0.31: {tint:?}");
        }
    }
}

#[test]
fn vanilla_light_brightness_tracks_the_lightmap_ramp() {
    // Deep dark cave: the 0.06 floor keeps it under the dark bound.
    assert!(vanilla_light_brightness(0, 0, 1.0) < 0.12);
    // Next to a torch in a cave, or sunlit surface: full brightness.
    assert!(vanilla_light_brightness(15, 0, 1.0) >= 0.95);
    assert!(vanilla_light_brightness(0, 15, 1.0) >= 0.95);
    // Monotonic in block light and bounded to [0.06, 1.0].
    let low = vanilla_light_brightness(4, 0, 1.0);
    let mid = vanilla_light_brightness(9, 0, 1.0);
    let high = vanilla_light_brightness(14, 0, 1.0);
    assert!(low < mid && mid < high);
    // Night kills the sky contribution; block light is unaffected.
    assert!(vanilla_light_brightness(0, 15, 0.0) < 0.12);
    assert!(vanilla_light_brightness(15, 0, 0.0) >= 0.95);
    // Out-of-contract inputs clamp instead of NaN-ing out.
    assert!(vanilla_light_brightness(255, 255, 1.0) <= 1.0);
    assert_eq!(vanilla_light_brightness(0, 0, f32::NAN), 0.06);
}

#[test]
fn shadows_off_fallback_darkens_cave_tint_but_not_sunlit() {
    let mesh = ExtrudedMesh {
        quads: vec![quad(0.0, [0.0, 1.0, 0.0], -1)],
    };
    let dark = build_entity_ber_geometry(
        &[(&mesh, [0.0, 0.0, 0.0], [1.0; 3])],
        &mut |_, _, _| (0, 0),
        1.0,
    );
    let sunlit = build_entity_ber_geometry(
        &[(&mesh, [0.0, 0.0, 0.0], [1.0; 3])],
        &mut |_, _, _| (0, 15),
        1.0,
    );
    assert_eq!(dark.vertices.len(), 4);
    assert_eq!(sunlit.vertices.len(), 4);
    let dark_albedo = dark.vertices[0].albedo();
    let sun_albedo = sunlit.vertices[0].albedo();
    assert!(dark_albedo.iter().all(|c| *c < 0.15));
    assert!(sun_albedo.iter().all(|c| *c > 0.9));
    // The lit receiver stream is unaffected by the fallback tint.
    assert!(dark
        .lit_vertices
        .iter()
        .all(|v| (v.light_attr >> 5) & 0xf == 0 && (v.light_attr >> 9) & 0xf == 0));
    assert!(sunlit
        .lit_vertices
        .iter()
        .all(|v| (v.light_attr >> 5) & 0xf == 0 && (v.light_attr >> 9) & 0xf == 15));
    // Torch light brightens the fallback even with zero sky light.
    let torch = build_entity_ber_geometry(
        &[(&mesh, [0.0, 0.0, 0.0], [1.0; 3])],
        &mut |_, _, _| (15, 0),
        1.0,
    );
    assert!(torch.vertices[0].albedo().iter().all(|c| *c > 0.9));
}

#[test]
fn lit_subworld_mesh_bakes_transform_and_packs_light() {
    let (vertices, indices) = box_mesh([0.0; 3], [1.0; 3], [0.5, 0.6, 0.7]);
    let transform = SubWorldTransform {
        position: [10.0, 20.0, 30.0],
        quaternion: crate::subworld_render::quat_from_axis_angle(
            [0.0, 1.0, 0.0],
            std::f32::consts::FRAC_PI_2,
        ),
        scale: 1.0,
    };
    let (lit, lit_indices) = lit_subworld_mesh(&(vertices, indices), &transform, 14, 9);
    assert_eq!(lit.len(), 24);
    assert_eq!(lit_indices.len(), 36);
    assert!(lit.iter().all(|v| v.light_attr == ((14 << 5) | (9 << 9))));
    // A +Y face normal rotated 90° about Y lands on ±X/±Z, and every
    // position stays inside the 1-block box around the pivot.
    assert!(lit.iter().all(|v| {
        (10.0 - 1.0..=10.0 + 1.0).contains(&v.position[0])
            && (20.0..=20.0 + 1.0).contains(&v.position[1])
            && (30.0 - 1.0..=30.0 + 1.0).contains(&v.position[2])
    }));
    assert!(lit.iter().all(|v| {
        let len = (v.normal[0].powi(2) + v.normal[1].powi(2) + v.normal[2].powi(2)).sqrt();
        (len - 1.0).abs() < 1e-3
    }));
    // Albedo survives the unorm8 round-trip through the packed vertex.
    assert!((lit[0].albedo[0] - 0.5).abs() < 0.01);
}

/// R-1: the composite stream is the shipped one, and it used to discard
/// `ExtrudedQuad::tint_index` outright — every BER part drew with the one
/// family tint. A mesh's material table must retint and retexture exactly
/// the quads that name a slot, in both vertex streams, and leave the rest
/// on the family window.
#[test]
fn per_quad_material_slots_survive_the_composite_stream() {
    use super::super::BerMaterialSlot;
    // Four parts: frame (20), legs (21), pillow (22) and one dyed sheet
    // (114 = red). Each names a different atlas window.
    let mesh = ExtrudedMesh {
        quads: vec![
            quad(0.0, [0.0, 1.0, 0.0], 20),
            quad(1.0, [0.0, 1.0, 0.0], 21),
            quad(2.0, [0.0, 1.0, 0.0], 22),
            quad(3.0, [0.0, 1.0, 0.0], 114),
            quad(4.0, [0.0, 1.0, 0.0], 99), // no slot: family window
        ],
    };
    let slots = [
        BerMaterialSlot::sheet(20, [0.0, 0.0, 0.25, 1.0]),
        BerMaterialSlot::sheet(21, [0.25, 0.0, 0.5, 1.0]),
        BerMaterialSlot::sheet(22, [0.5, 0.0, 0.75, 1.0]),
        BerMaterialSlot {
            material: 114,
            uv_rect: Some([0.75, 0.0, 1.0, 1.0]),
            tint: Some([1.0, 0.0, 0.0]),
        },
    ];
    let family_rect = [0.0, 0.0, 1.0, 1.0];
    let mut geometry = EntityBerGeometry::default();
    build_entity_ber_geometry_mapped_into(
        &mut geometry,
        [(
            &mesh,
            [0.0; 3],
            [1.0; 3],
            Some(family_rect),
            Some((15, 15)),
            Some(slots.as_slice()),
        )],
        &mut |_, _, _| (15, 15),
        1.0,
    );
    assert_eq!(geometry.vertices.len(), 20);
    let windows: Vec<[f32; 2]> = geometry.vertices.chunks(4).map(|quad| quad[0].uv).collect();
    // Quad UVs are all zero, so the composed corner is the window's origin.
    assert!((windows[0][0] - 0.0).abs() < 1e-6);
    assert!((windows[1][0] - 0.25).abs() < 1e-6);
    assert!((windows[2][0] - 0.5).abs() < 1e-6);
    assert!((windows[3][0] - 0.75).abs() < 1e-6);
    // The un-slotted quad keeps the family window rather than vanishing.
    assert!((windows[4][0] - 0.0).abs() < 1e-6);
    // Every windowed quad is flagged as an entity-atlas sample.
    assert!(geometry
        .vertices
        .iter()
        .all(|vertex| vertex.material_flags() == 2));
    // The slot tint reaches albedo; the un-slotted quads keep the family
    // tint. Both streams agree on the resolved colour.
    let albedo = |quad: usize| geometry.vertices[quad * 4].albedo();
    assert!((albedo(3)[0] - 1.0).abs() < 0.02);
    assert!(albedo(3)[1] < 0.02 && albedo(3)[2] < 0.02);
    assert!(albedo(0).iter().all(|channel| (channel - 1.0).abs() < 0.02));
    assert!((geometry.lit_vertices[12].albedo[0] - 1.0).abs() < 0.02);
    assert!(geometry.lit_vertices[12].albedo[1] < 0.02);
}

/// R-1: a `BeaconRenderer` beam packs its rgb into the material lane
/// (`BER_PACKED_RGB_FLAG`). That colour used to die at the composite
/// upload, which ignored `tint_index`; it must now reach the vertices the
/// renderer actually draws.
#[test]
fn packed_rgb_material_beam_reaches_the_composite_vertices() {
    use megu_client_mesh::ber_instancing::{
        build_extended_ber_mesh, BerDyeColor, VanillaBerExtendedKind, VanillaBerExtendedState,
    };
    let state = VanillaBerExtendedState::Beacon {
        beam_height: 6.0,
        active: true,
        rgb: [1.0, 0.0, 0.0],
        beam_yaw: 0.0,
    };
    let mesh = build_extended_ber_mesh(VanillaBerExtendedKind::Beacon, state);
    let mut geometry = EntityBerGeometry::default();
    build_entity_ber_geometry_mapped_into(
        &mut geometry,
        [(&mesh, [0.0; 3], [1.0; 3], None, Some((15, 15)), None)],
        &mut |_, _, _| (15, 15),
        1.0,
    );
    assert!(!geometry.vertices.is_empty());
    // The beam is the beacon family's only BER geometry — its base, glass
    // and cap are `models/block/beacon.json` — so every quad here carries
    // the packed colour.
    let red: Vec<_> = geometry
        .vertices
        .chunks(4)
        .filter(|quad| quad[0].albedo()[0] > 0.98 && quad[0].albedo()[1] < 0.02)
        .collect();
    assert!(
        !red.is_empty(),
        "packed beacon rgb never reached a vertex: {:?}",
        geometry
            .vertices
            .chunks(4)
            .map(|quad| quad[0].albedo())
            .collect::<Vec<_>>()
    );
    // The dye lane is a material id, not a packed colour, so a plain dye
    // id must not be mistaken for one.
    assert_eq!(
        entity_quad_tint(BerDyeColor::Blue.tint_index(), [1.0; 3]),
        [1.0; 3]
    );
}
