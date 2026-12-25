// SPDX-License-Identifier: LGPL-3.0-or-later
//! Entity BER mesh building, the textured entity mesh, material slots, and
//! the vanilla light brightness lookup those meshes shade with.

use super::*;

/// Append vanilla's entity auxiliary quads — the burning-body flame sheets —
/// to a `TerrainVertex` stream.
///
/// Positions arrive in world space (the billboards bake the camera basis) and
/// UVs already in blocks-atlas space, so this only stamps albedo white and
/// `fireVertex`'s fixed `setLight(240)` word into the flags byte the auxiliary
/// draw mode reads as `(block 15, sky 0)`. Returns the number of quads appended;
/// the [`MAX_DYNAMIC_QUADS`] ceiling drops the rest, exactly like the other
/// dynamic lanes.
pub fn append_entity_flame_quads(
    vertices: &mut Vec<TerrainVertex>,
    indices: &mut Vec<u32>,
    meshes: &[&ExtrudedMesh],
) -> usize {
    let light = megu_client_mesh::entity_aux_visuals::ENTITY_FLAME_LIGHT_WORD;
    let mut appended = 0usize;
    'meshes: for mesh in meshes {
        for quad in &mesh.quads {
            if vertices.len() / 4 >= MAX_DYNAMIC_QUADS {
                break 'meshes;
            }
            if !append_dynamic_quad(
                vertices,
                indices,
                quad.positions,
                quad.normal,
                quad.uv,
                [1.0; 3],
            ) {
                continue;
            }
            for vertex in vertices.iter_mut().rev().take(4) {
                vertex.set_material_flags(light);
            }
            appended += 1;
        }
    }
    appended
}

/// Vanilla entity/BER light brightness: the lightmap's `l / (4 - 3l)`
/// brightness ramp applied to block light and daylight-scaled sky
/// light, keeping the brighter of the two and flooring at `0.06` so a
/// quad in absolute darkness stays barely visible instead of going
/// fully black. `block_light`/`sky_light` are `0..=15` nibbles;
/// `daylight_factor` is `0..=1` (`1` noon, `0` night — the renderer's
/// `entity_light_daylight` tracks the live world clock). Non-finite
/// daylight fails closed to `0`. Callers with the live table in hand
/// sample [`crate::lightmap::LightTexture`] instead; this is the
/// texture-free twin of that lookup.
pub fn vanilla_light_brightness(block_light: u8, sky_light: u8, daylight_factor: f32) -> f32 {
    let daylight = if daylight_factor.is_finite() {
        daylight_factor.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let block = crate::lightmap::light_curve(f32::from(block_light.min(15)) / 15.0);
    let sky = crate::lightmap::light_curve(f32::from(sky_light.min(15)) / 15.0) * daylight;
    block.max(sky).clamp(0.06, 1.0)
}

/// Both entity/BER vertex streams from one mesh pass: the
/// `LitTerrainVertex` shadow-receiver stream (world `(block_light,
/// sky_light)` per quad in `light_attr`) and the `TerrainVertex`
/// composite-lit fallback stream whose RGB tint is modulated by
/// [`vanilla_light_brightness`] — `Shadows: Off` frames then keep the
/// same dark-cave/torch-bright response the receiver path gives
/// `Shadows: On`. Each quad resolves one light — the mesh's pre-packed
/// entity `(block, sky)` when the staging loop supplies it, otherwise one
/// world-light sample at the quad centroid — so the two streams can never
/// disagree on the sample.
#[derive(Default)]
pub struct EntityBerGeometry {
    pub lit_vertices: Vec<LitTerrainVertex>,
    pub lit_indices: Vec<u32>,
    pub vertices: Vec<TerrainVertex>,
    pub indices: Vec<u32>,
    /// Translucent BER geometry (Vanilla `beaconBeam`, `endPortal`,
    /// `endGateway`): one bucket that draws on the `lit_alpha` pipeline with
    /// no depth write, with vanilla's ARGB alpha byte in each vertex's
    /// material-flags lane. Kept apart from `vertices` because the two
    /// buckets need different pipeline state — a translucent beam must never
    /// depth-occlude the world behind it, and an opaque one must never be
    /// blended.
    pub translucent_vertices: Vec<TerrainVertex>,
    pub translucent_indices: Vec<u32>,
}

/// One staged entity/BER mesh plus its optional normalized atlas UV window,
/// its optional pre-packed `(block_light, sky_light)` sample and its optional
/// per-quad material table: `(mesh, origin, tint, uv_rect, light, materials)`.
///
/// Vanilla samples light **once per entity** — `EntityRenderer.getPackedLightCoords`
/// packs one `(getBlockLightLevel, getSkyLightLevel)` pair at
/// `BlockPos.containing(getLightProbePosition(partial))`, which is the eye
/// position, and `LivingEntityRenderer.render` forwards that single int to
/// the model and every layer. `Some(light)` therefore stamps one packed light
/// on every vertex of the mesh, and `None` keeps the per-quad centroid
/// sampler for meshes that have no entity to sample for (contact shadows).
pub type TexturedEntityBerMesh<'a> = (
    &'a ExtrudedMesh,
    [f32; 3],
    [f32; 3],
    Option<[f32; 4]>,
    Option<(u8, u8)>,
    Option<&'a [BerMaterialSlot]>,
);

/// One resolved appearance for a per-quad BER material id.
///
/// A BER quad names its material in
/// [`megu_client_mesh::vanilla_plus_3d::ExtrudedQuad::tint_index`] because
/// Vanilla picks a material per *part*, not per mesh — one atlas window (and
/// sometimes one tint) per `RenderType`. A mesh therefore carries an optional
/// slot table resolving those ids at bake time; an id with no slot falls back
/// to the mesh-level window and the packed-RGB lane, so a table only has to
/// name the materials it actually retextures.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BerMaterialSlot {
    /// The `tint_index` this slot resolves. Values above `u16::MAX` are the
    /// packed-RGB lane and never get a slot.
    pub material: u16,
    /// Normalized atlas window for every quad naming `material`; `None` keeps
    /// the mesh-level window.
    pub uv_rect: Option<[f32; 4]>,
    /// Albedo multiplier for every quad naming `material`; `None` keeps the
    /// mesh-level tint.
    pub tint: Option<[f32; 3]>,
}

impl BerMaterialSlot {
    /// A slot that only retextures `material`, leaving the family tint alone.
    pub const fn sheet(material: u16, uv_rect: [f32; 4]) -> Self {
        Self {
            material,
            uv_rect: Some(uv_rect),
            tint: None,
        }
    }
}

/// Resolve the material a quad names against the mesh's slot table.
///
/// The word is a *material identity* in its low `u16`, with the two
/// independent tint flag lanes above it: `BER_PACKED_RGB_FLAG` at bit 24 and
/// the mouth-item flag at bit 30. The per-quad `FastColor` alpha lane
/// ([`megu_client_mesh::vanilla_plus_3d::QUAD_ALPHA_SHIFT`], bits 25..30) is
/// orthogonal to material identity by construction, so it is masked out here:
/// without the mask a translucent quad fails `u16::try_from` outright and
/// silently loses the slot's retexture/retint.
pub(super) fn ber_material_slot<'a>(
    materials: Option<&'a [BerMaterialSlot]>,
    quad: &ExtrudedQuad,
) -> Option<&'a BerMaterialSlot> {
    let material =
        u16::try_from((quad.tint_index as u32) & !QUAD_ALPHA_LANE_MASK).ok()?;
    materials?.iter().find(|slot| slot.material == material)
}

/// Whether `rect` is a finite, normalized atlas window. Entity-sheet UVs are
/// already normalized by their own `BoxUv` texture size, so this rectangle is
/// composed linearly without another scale step; atlas padding/insets remain
/// the packer's responsibility because the renderer does not know the atlas
/// texel size here.
pub(super) fn valid_entity_atlas_uv_rect(rect: [f32; 4]) -> bool {
    let [u0, v0, u1, v1] = rect;
    rect.iter().all(|v| v.is_finite()) && u0 <= u1 && v0 <= v1
}

/// Pack articulated-entity and block-entity meshes into the two renderer
/// vertex formats without creating a GPU device. Use
/// [`build_entity_ber_geometry_into`] when the caller needs retained scratch.
pub fn build_entity_ber_geometry(
    meshes: &[(&ExtrudedMesh, [f32; 3], [f32; 3])],
    sample_light: &mut impl FnMut(f32, f32, f32) -> (u8, u8),
    daylight_factor: f32,
) -> EntityBerGeometry {
    let mut out = EntityBerGeometry::default();
    build_entity_ber_geometry_into(&mut out, meshes, sample_light, daylight_factor);
    out
}

/// Refill caller-owned entity/BER scratch. This path allocates only when the
/// supplied vectors lack capacity; renderer-owned scratch is pre-sized to the
/// per-frame geometry cap.
pub fn build_entity_ber_geometry_into(
    out: &mut EntityBerGeometry,
    meshes: &[(&ExtrudedMesh, [f32; 3], [f32; 3])],
    sample_light: &mut impl FnMut(f32, f32, f32) -> (u8, u8),
    daylight_factor: f32,
) {
    build_entity_ber_geometry_mapped_into(
        out,
        meshes
            .iter()
            .map(|&(mesh, origin, tint)| (mesh, origin, tint, None, None, None)),
        sample_light,
        daylight_factor,
    );
}

pub(super) fn build_entity_ber_geometry_mapped_into<'a>(
    out: &mut EntityBerGeometry,
    meshes: impl IntoIterator<
        Item = (
            &'a ExtrudedMesh,
            [f32; 3],
            [f32; 3],
            Option<[f32; 4]>,
            Option<(u8, u8)>,
            Option<&'a [BerMaterialSlot]>,
        ),
    >,
    sample_light: &mut impl FnMut(f32, f32, f32) -> (u8, u8),
    daylight_factor: f32,
) {
    out.lit_vertices.clear();
    out.lit_indices.clear();
    out.vertices.clear();
    out.indices.clear();
    out.translucent_vertices.clear();
    out.translucent_indices.clear();
    'meshes: for (mesh, origin, tint, uv_rect, mesh_light, materials) in meshes {
        if !origin.iter().chain(tint.iter()).all(|v| v.is_finite())
            || uv_rect.is_some_and(|rect| !valid_entity_atlas_uv_rect(rect))
        {
            continue;
        }
        for quad in &mesh.quads {
            // Each stream keeps its own `MAX_DYNAMIC_QUADS` ceiling —
            // the loops this replaces capped them independently.
            let lit_full = out.lit_vertices.len() / 4 >= MAX_DYNAMIC_QUADS;
            if lit_full && out.vertices.len() / 4 >= MAX_DYNAMIC_QUADS {
                break 'meshes;
            }
            // Per-quad material resolution: a slot retextures and/or retints
            // only the quads that name it, so the mesh-level window stays the
            // fallback for every other part.
            let slot = ber_material_slot(materials, quad);
            let quad_rect = slot
                .and_then(|slot| slot.uv_rect)
                .filter(|rect| valid_entity_atlas_uv_rect(*rect))
                .or(uv_rect);
            let quad_tint = entity_quad_tint(
                quad.tint_index,
                slot.and_then(|slot| slot.tint).unwrap_or(tint),
            );
            let positions = quad.positions.map(|point| {
                [
                    point[0] + origin[0],
                    point[1] + origin[1],
                    point[2] + origin[2],
                ]
            });
            if !positions.iter().flatten().all(|v| v.is_finite())
                || !quad.normal.iter().all(|v| v.is_finite())
            {
                continue;
            }
            let centroid = [
                positions.iter().map(|p| p[0]).sum::<f32>() * 0.25,
                positions.iter().map(|p| p[1]).sum::<f32>() * 0.25,
                positions.iter().map(|p| p[2]).sum::<f32>() * 0.25,
            ];
            let (block_light, sky_light) = match mesh_light {
                Some(packed) => packed,
                None => sample_light(centroid[0], centroid[1], centroid[2]),
            };
            let uv = quad_rect.map_or(quad.uv, |[u0, v0, u1, v1]| {
                quad.uv
                    .map(|[u, v]| [u0 + (u1 - u0) * u, v0 + (v1 - v0) * v])
            });
            // Vanilla `FastColor` alpha for this quad. The translucent BER lane
            // (`beaconBeam`'s glow planes at 32/255, the end-portal and
            // end-gateway surfaces) gets its own bucket: it must not enter the
            // lit/shadow-receiver streams (they draw opaque and depth-writing)
            // and it must not take the light ramp, because both vanilla
            // render types are unlit.
            let quad_alpha = quad_alpha_byte(quad.tint_index);
            if quad_alpha < 255 {
                if out.translucent_vertices.len() / 4 < MAX_DYNAMIC_QUADS
                    && append_dynamic_quad(
                        &mut out.translucent_vertices,
                        &mut out.translucent_indices,
                        positions,
                        quad.normal,
                        uv,
                        quad_tint,
                    )
                {
                    // The flags byte *is* the alpha byte in this lane — see
                    // `translucent_ber_mode()` in `COMPOSITE_LIT_WGSL`.
                    for vertex in out.translucent_vertices.iter_mut().rev().take(4) {
                        vertex.set_material_flags(quad_alpha);
                    }
                }
                continue;
            }
            if !lit_full {
                let base = out.lit_vertices.len() as u32;
                for position in positions {
                    out.lit_vertices.push(LitTerrainVertex {
                        position,
                        normal: quad.normal,
                        albedo: quad_tint,
                        light_attr: (u32::from(block_light.min(15)) << 5)
                            | (u32::from(sky_light.min(15)) << 9),
                    });
                }
                out.lit_indices.extend_from_slice(&[
                    base,
                    base + 1,
                    base + 2,
                    base,
                    base + 2,
                    base + 3,
                ]);
            }
            let brightness = vanilla_light_brightness(block_light, sky_light, daylight_factor);
            let appended = append_dynamic_quad(
                &mut out.vertices,
                &mut out.indices,
                positions,
                quad.normal,
                uv,
                quad_tint.map(|v| v * brightness),
            );
            if appended && quad_rect.is_some() {
                for vertex in out.vertices.iter_mut().rev().take(4) {
                    vertex.set_material_flags(2);
                }
            }
        }
    }
}

/// Bake one sub-world's model-space `TerrainVertex` mesh into a
/// world-space `LitTerrainVertex` stream stamped with `(block_light,
/// sky_light)` — the `LitSubWorldMesh` payload a caller can hand to
/// [`GpuRenderer::upload_lit_terrain`] when a moving contraption or
/// airship should ride the `MEGU_TERRAIN_LIT_WGSL` shadow-receiver path
/// instead of the composite `TerrainVertex` draw. Positions transform
/// by `transform.model_matrix()`; normals transform by its linear part
/// (uniform scale normalizes away). Indices pass through unchanged.
pub fn lit_subworld_mesh(
    mesh: &(Vec<TerrainVertex>, Vec<u32>),
    transform: &SubWorldTransform,
    block_light: u8,
    sky_light: u8,
) -> (Vec<LitTerrainVertex>, Vec<u32>) {
    let model = transform.model_matrix();
    let light_attr = (u32::from(block_light.min(15)) << 5) | (u32::from(sky_light.min(15)) << 9);
    let vertices = mesh
        .0
        .iter()
        .map(|vertex| {
            let p = mat4_mul_vec4(
                &model,
                [
                    vertex.position[0],
                    vertex.position[1],
                    vertex.position[2],
                    1.0,
                ],
            );
            let n = vertex.normal();
            let t = mat4_mul_vec4(&model, [n[0], n[1], n[2], 0.0]);
            let len = (t[0] * t[0] + t[1] * t[1] + t[2] * t[2]).sqrt();
            let normal = if len.is_finite() && len > 1.0e-12 {
                [t[0] / len, t[1] / len, t[2] / len]
            } else {
                [0.0, 1.0, 0.0]
            };
            LitTerrainVertex {
                position: [p[0], p[1], p[2]],
                normal,
                albedo: vertex.albedo(),
                light_attr,
            }
        })
        .collect();
    (vertices, mesh.1.clone())
}

/// Vanilla `putBulkData`'s dye/team tint for one entity quad.
///
/// The packed `0xRRGGBB` word is a *gamma* byte triple
/// (`FastColor.ARGB32`, authored as `byte / 255`) and vanilla multiplies it
/// straight into a gamma atlas sample. Here the atlas is
/// `Rgba8UnormSrgb`, so `texel.rgb` arrives in linear light and the tint has
/// to cross the same boundary — otherwise a mid-grey dye darkens a wool quad by
/// `0.502` where the correct factor is `0.216`. The result stays in the
/// `unorm8x4` albedo lane, which is a quantisation of a linear value and
/// packs/unpacks symmetrically.
pub(crate) fn entity_quad_tint(tint_index: i32, base_tint: [f32; 3]) -> [f32; 3] {
    const PACKED_RGB_FLAGS: u32 = 0x0100_0000 | (1 << 30);
    let packed = tint_index as u32;
    if tint_index >= 0 && packed & PACKED_RGB_FLAGS != 0 {
        let rgb = SrgbRgb8::from_packed_rgb(packed & 0x00ff_ffff)
            .to_linear()
            .0;
        [
            rgb[0] * base_tint[0],
            rgb[1] * base_tint[1],
            rgb[2] * base_tint[2],
        ]
    } else {
        base_tint
    }
}
