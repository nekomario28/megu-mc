// SPDX-License-Identifier: LGPL-3.0-or-later
//! Section geometry builders: baked shaped faces, fluid surfaces, and the
//! live packed-vertex geometry a section hands to the arena.

use super::*;

/// Local mesh vertices and draw indices, keeping translucent quads ordered.
#[derive(Clone, Debug, Default)]
pub struct LiveSectionGeometry {
    pub opaque: Vec<PackedVertex>,
    pub opaque_indices: Vec<u32>,
    /// Indices into `opaque` covering every `Layer::Cutout` quad — the
    /// alpha-test shadow caster pass draws these without any extra
    /// vertex copy.
    pub cutout_indices: Vec<u32>,
    pub translucent: Vec<PackedVertex>,
    pub translucent_indices: Vec<u32>,
    /// Water quads decoded to world space for the dedicated
    /// `MEGU_WATER_SURFACE_WGSL` pass.
    pub water: Vec<WaterVertex>,
    pub water_indices: Vec<u32>,
}

pub(super) fn append_live_quad(
    vertices: &mut Vec<PackedVertex>,
    indices: &mut Vec<u32>,
    quad: &[PackedVertex],
) {
    let base = vertices.len() as u32;
    vertices.extend_from_slice(quad);
    // PackedVertex.attributes bit 17 is the original greedy-mesh diagonal.
    let corners = if quad[0].attributes & (1 << 17) == 0 {
        [0, 1, 2, 0, 2, 3]
    } else {
        [0, 1, 3, 1, 2, 3]
    };
    indices.extend(corners.map(|corner| base + corner));
}

/// Canonical `[0,1,2,0,2,3]` winding one shared static quad index buffer
/// repeats for every quad. Opaque draws index it positionally: quad `q`
/// of a vertex buffer is always drawn by indices `6*q .. 6*q + 6`, so no
/// per-section or per-region index stream is ever built or uploaded.
pub const QUAD_INDEX_PATTERN: [u32; 6] = [0, 1, 2, 0, 2, 3];

/// `PackedVertex.attributes` bit 17: the greedy mesher's diagonal-flip
/// mark. Quads carrying it were historically drawn with the alternate
/// `[0,1,3,1,2,3]` corner set.
pub const QUAD_DIAGONAL_FLIP_BIT: u32 = 1 << 17;

/// Rotate every flip-marked opaque quad `[v0,v1,v2,v3] -> [v1,v2,v3,v0]`
/// once at upload time. Applied before GPU upload, the canonical
/// `[0,1,2,0,2,3]` index pattern then reproduces the alternate pattern's
/// exact two triangles (same `(v1,v3)` diagonal, same winding), so 100%
/// of opaque quads share one static index buffer with identical output.
pub fn rotate_opaque_quads_for_shared_index(vertices: &mut [PackedVertex]) {
    for quad in vertices.as_chunks_mut::<4>().0 {
        if quad[0].attributes & QUAD_DIAGONAL_FLIP_BIT != 0 {
            quad.rotate_left(1);
        }
    }
}

/// The shared index buffer's contents: [`QUAD_INDEX_PATTERN`] repeated
/// with a +4 stride per quad so index `i` always selects vertex
/// `i / 6 * 4 + pat[i % 6]` of the bound vertex buffer. `count` is
/// rounded up to a whole quad group.
pub fn quad_index_pattern(count: u32) -> Vec<u32> {
    let quads = count.div_ceil(6);
    let mut out = Vec::with_capacity(quads as usize * 6);
    for quad in 0..quads {
        let base = quad * 4;
        out.extend(QUAD_INDEX_PATTERN.map(|corner| base + corner));
    }
    out
}

/// Packed-attribute decode shared by `section_geometry` and callers:
/// `(layer, fluid_kind)` from `PackedVertex::attributes` bits 13..16.
#[inline(always)]
pub(super) fn packed_layer_fluid(attributes: u32) -> (u32, u32) {
    ((attributes >> 13) & 3, (attributes >> 15) & 3)
}

/// `PackedVertex.position` bit decode — identical to every WGSL caster:
/// `x | (z << 5) | (y * 1024 << 10)` in section-local 1/1024-block steps.
#[inline(always)]
pub(super) fn decode_packed_local(position: u32) -> [f32; 3] {
    [
        (position & 31) as f32,
        (position >> 10) as f32 / 1024.0,
        ((position >> 5) & 31) as f32,
    ]
}

/// Which water appearance the terrain path draws.
///
/// [`FluidSurface::Vanilla`] — the default — keeps fluid quads on the same
/// packed-translucent path as solid terrain: the real `water_still` /
/// `water_flow` atlas sprites (animated by their own `.mcmeta`), the light map,
/// the vanilla rotated flow UVs and the sprite's own texel alpha (`180/255`).
/// [`FluidSurface::Stylised`] keeps the bespoke
/// `MEGU_WATER_SURFACE_WGSL` waves/Fresnel/caustics pass as an opt-in tier
/// (vulkan-audit D1/D3); it decodes water quads into a separate world-space
/// stream and never samples the atlas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FluidSurface {
    #[default]
    Vanilla,
    Stylised,
}

impl FluidSurface {
    /// `MEGU_FLUID_SURFACE` as an *explicit override*: `Some` whenever the
    /// variable is set (`stylised`/`stylized`/`water_shader` -> the bespoke
    /// pass, any other value -> vanilla), `None` when it is unset and the
    /// active [`VisualStylePreset`] owns the tier.
    pub fn from_env_override() -> Option<Self> {
        std::env::var("MEGU_FLUID_SURFACE")
            .ok()
            .map(|value| match value.as_str() {
                "stylised" | "stylized" | "water_shader" => Self::Stylised,
                _ => Self::Vanilla,
            })
    }

    /// `MEGU_FLUID_SURFACE=stylised` opts into the bespoke water shader;
    /// everything else — including an unset variable — is vanilla. The
    /// constructor's default when no style has been published yet.
    pub fn from_env() -> Self {
        Self::from_env_override().unwrap_or_default()
    }

    /// The tier a [`VisualStylePreset`] selects when no env override pins one:
    /// `MeguNatural` finally reaches the bespoke `MEGU_WATER_SURFACE_WGSL`
    /// waves/Fresnel/caustics pass, `Vanilla` keeps the atlased translucent
    /// path bit-identical.
    pub fn for_visual_style(style: VisualStylePreset) -> Self {
        match style {
            VisualStylePreset::Vanilla => Self::Vanilla,
            VisualStylePreset::MeguNatural => Self::Stylised,
        }
    }

    /// `true` when fluid quads feed the dedicated `MEGU_WATER_SURFACE_WGSL`
    /// pass instead of the translucent terrain stream.
    pub fn uses_water_pass(self) -> bool {
        matches!(self, Self::Stylised)
    }
}

/// Split one packed section mesh into the streams the live passes draw:
/// opaque (+ a shared-buffer cutout index stream for the shadow pass),
/// ordered translucent, and water quads decoded to world-space
/// [`WaterVertex`]s for `MEGU_WATER_SURFACE_WGSL`. `origin_blocks` is the
/// section's world origin (`coord * 16`).
///
/// `translucent_order` indexes the original packed quad array and covers
/// the union of `Layer::Translucent` + water quads (the sort the world
/// produced); a non-matching entry falls both streams back to mesh
/// order, preserving the pre-change semantics.
///
/// [`FluidSurface::Vanilla`] sends water quads down the translucent stream
/// instead, so they render through `terrain_translucent_fs`; the decoded water
/// stream then stays empty and the stylised pass draws nothing.
pub fn section_geometry(
    packed: &[PackedVertex],
    translucent_order: &[u32],
    origin_blocks: [f32; 3],
    fluid_surface: FluidSurface,
) -> LiveSectionGeometry {
    let water_pass = fluid_surface.uses_water_pass();
    let mut out = LiveSectionGeometry::default();
    let mut translucent = Vec::new();
    let mut water_quads = Vec::new();
    for quad in packed.as_chunks::<4>().0 {
        let (layer, fluid) = packed_layer_fluid(quad[0].attributes);
        if layer == 3 && fluid == 1 {
            if water_pass {
                water_quads.push(quad.as_slice());
            } else {
                translucent.push(quad.as_slice());
            }
        } else if layer == 2 {
            translucent.push(quad.as_slice());
        } else {
            let base = out.opaque.len() as u32;
            append_live_quad(&mut out.opaque, &mut out.opaque_indices, quad);
            if layer == 1 {
                // Cutout stays in the opaque stream for the color pass;
                // a parallel index list feeds the alpha-test shadow
                // caster without duplicating vertex data.
                out.cutout_indices
                    .extend([0u32, 1, 2, 0, 2, 3].map(|c| base + c));
            }
        }
    }
    if translucent.is_empty() && water_quads.is_empty() {
        return out;
    }
    // The world sort refers to the original packed quad indices and
    // interleaves translucent and water quads — re-apply it to both
    // streams so back-to-front ordering survives the split.
    let (ordered_translucent, ordered_water) = if translucent_order.is_empty() {
        (translucent, water_quads)
    } else {
        let mut ordered_translucent = Vec::with_capacity(translucent.len());
        let mut ordered_water = Vec::with_capacity(water_quads.len());
        // One byte per packed quad, indexed by quad index — the same
        // duplicate rejection as a hash set without hashing an integer or
        // building a SipHash table on every upload.
        let mut seen = vec![false; packed.len() / 4];
        for &idx in translucent_order {
            let index = idx as usize;
            let quad =
                packed.get(index.saturating_mul(4)..index.saturating_mul(4).saturating_add(4));
            let Some(quad) = quad else {
                ordered_translucent.clear();
                ordered_water.clear();
                break;
            };
            let (layer, fluid) = packed_layer_fluid(quad[0].attributes);
            // Bounds and duplicate both fail closed: the `get` above already
            // puts `index` inside the table for any surviving stream, and
            // `get_mut` keeps a hand-built order from panicking if it does not.
            match seen.get_mut(index) {
                Some(slot) if !*slot => *slot = true,
                _ => {
                    ordered_translucent.clear();
                    ordered_water.clear();
                    break;
                }
            }
            if layer == 3 && fluid == 1 {
                if water_pass {
                    ordered_water.push(quad);
                } else {
                    ordered_translucent.push(quad);
                }
            } else if layer == 2 {
                ordered_translucent.push(quad);
            } else {
                ordered_translucent.clear();
                ordered_water.clear();
                break;
            }
        }
        if ordered_translucent.len() != translucent.len() || ordered_water.len() != water_quads.len()
        {
            (translucent, water_quads)
        } else {
            (ordered_translucent, ordered_water)
        }
    };
    out.translucent.reserve(ordered_translucent.len() * 4);
    out.translucent_indices
        .reserve(ordered_translucent.len() * 6);
    for quad in ordered_translucent {
        append_live_quad(&mut out.translucent, &mut out.translucent_indices, quad);
    }
    for quad in ordered_water {
        let base = out.water.len() as u32;
        out.water.extend(
            quad.iter()
                .map(|vertex| decode_water_vertex(vertex, origin_blocks)),
        );
        let corners = if quad[0].attributes & (1 << 17) == 0 {
            [0, 1, 2, 0, 2, 3]
        } else {
            [0, 1, 3, 1, 2, 3]
        };
        out.water_indices.extend(corners.map(|c| base + c));
    }
    out
}

pub(super) struct LiveTerrainSection {
    /// Content digest + quad count of the uploaded packed mesh. The
    /// mesh's CPU copy is released right after install, so dedup and the
    /// order sweep compare digests instead of bytes.
    pub(super) packed_digest: u64,
    pub(super) packed_quads: u32,
    /// Digest + length of the uploaded translucent order — the camera
    /// re-sort sweep detects a changed order without retaining it.
    pub(super) order_digest: u64,
    pub(super) order_len: u32,
    /// Hi-Z occluder stream: the packed `position` word of every opaque
    /// quad vertex, extracted at install. It is all the splat worker
    /// ever read, so the mesh copy no longer stays resident for Hi-Z.
    pub(super) hiz_positions: Arc<[u32]>,
    /// `(first_quad, quad_count)` per direction bucket inside
    /// `hiz_positions` (quad units); `None` splats the whole stream.
    pub(super) hiz_ranges: Option<[(u32, u32); DIRECTION_BUCKETS]>,
    /// Translucent+water quads in packed order, and each quad's index in
    /// the original packed stream — the only CPU data an order-only
    /// re-sort rebuild needs once the full mesh copy is released.
    pub(super) tail: Arc<[PackedVertex]>,
    pub(super) tail_indices: Arc<[u32]>,
    /// Per-section geometry streams. Opaque buffers are the shared dummy
    /// pair when `arena` routes the section into a region arena.
    pub(super) terrain: TerrainBuffers,
    /// Logical opaque index count regardless of where the indices live —
    /// the visibility/cull gate needs this even for arena-resident
    /// sections whose per-section opaque buffers are empty.
    pub(super) opaque_index_total: u32,
    /// Per-bucket `(first, count)` spans of the section-local opaque index
    /// stream; `Some` whenever the world published [`DirectionBuckets`],
    /// so the per-section fallback path can bucket-cull too.
    pub(super) opaque_bucket_ranges: Option<[(u32, u32); DIRECTION_BUCKETS]>,
    /// Containing region origin when the opaque stream lives in
    /// [`GpuRenderer::region_arenas`].
    pub(super) arena: Option<[i32; 3]>,
    pub(super) _uniform: wgpu::Buffer,
    pub(super) bind_group: wgpu::BindGroup,
}

impl LiveTerrainSection {
    /// Whether the resident upload already holds exactly this content —
    /// digest compare because the payload itself was released post-upload.
    pub(in crate::renderer) fn matches_upload(
        &self,
        packed_digest: u64,
        packed_len: usize,
        order_digest: u64,
        order_len: usize,
    ) -> bool {
        self.packed_digest == packed_digest
            && self.packed_quads as usize == packed_len / 4
            && self.order_digest == order_digest
            && self.order_len as usize == order_len
    }
}

/// CPU-side record of a section mesh queued for GPU upload. The render
/// loop's [`ChunkUploadBudget`] admits a bounded number per frame; the
/// packed payload is cloned once at queue time so the `WorldState` borrow
/// ends before the deferred GPU work runs.
pub(super) struct PendingSectionUpload {
    pub(super) packed: Arc<[PackedVertex]>,
    pub(super) packed_digest: u64,
    pub(super) order: Arc<[u32]>,
    /// Direction buckets mirrored at queue time — they decide whether the
    /// admitted section routes into a region arena or per-section buffers.
    pub(super) buckets: Option<DirectionBuckets>,
    /// Estimated GPU payload bytes charged against the budget.
    pub(super) upload_bytes: usize,
    /// Estimated upload-side CPU cost in microseconds.
    pub(super) cost_us: u64,
}

impl PendingSectionUpload {
    pub(in crate::renderer) fn new(
        packed: Arc<[PackedVertex]>,
        packed_digest: u64,
        order: Arc<[u32]>,
        buckets: Option<DirectionBuckets>,
    ) -> Self {
        // `section_geometry` emits at most one output vertex per packed
        // vertex (12 B compact each) and six u32 indices per quad (~6 B
        // per packed vertex); the slack covers the section
        // uniform/bind-group work.
        let upload_bytes = packed.len() * (REGION_VERTEX_BYTES + 6) + 256;
        let cost_us = 32 + upload_bytes as u64 / 256;
        Self {
            packed,
            packed_digest,
            order,
            buckets,
            upload_bytes,
            cost_us,
        }
    }

    pub(in crate::renderer) fn matches(&self, packed: &[PackedVertex], packed_digest: u64, order: &[u32]) -> bool {
        self.packed_digest == packed_digest
            && self.packed.as_ref() == packed
            && self.order.as_ref() == order
    }
}

pub(super) const SHAPED_TERRAIN_ID_BASE: u64 = 1u64 << 63;

pub(super) fn zigzag21(value: i32) -> u64 {
    (((value << 1) ^ (value >> 31)) as u32 as u64) & 0x1f_ffff
}

pub(super) fn shaped_terrain_entry_id(coord: SectionCoord, translucent: bool) -> u64 {
    let x = zigzag21(coord.0);
    let z = zigzag21(coord.2);
    let y = (((coord.1 << 1) ^ (coord.1 >> 31)) as u32 as u64) & 0xffff;
    SHAPED_TERRAIN_ID_BASE | (x << 37) | (z << 16) | (y << 1) | u64::from(translucent)
}

pub(super) fn shaped_section_transform(coord: SectionCoord) -> SubWorldTransform {
    SubWorldTransform {
        position: [
            coord.0 as f32 * 16.0,
            coord.1 as f32 * 16.0,
            coord.2 as f32 * 16.0,
        ],
        ..SubWorldTransform::IDENTITY
    }
}

/// The dominant axis of `normal` as a `Direction` index in the atlas
/// face-slot order (Down, Up, North, South, West, East).
///
/// Audit LGHT-5 (still open): vanilla takes the face shade from the quad's
/// declared `Direction` (`BakedQuad.getDirection`) rather than from
/// geometry, but the baked-face stream carries no direction, so the axis
/// pick stays until that finding is taken.
pub(super) fn dominant_face_direction(normal: [f32; 3]) -> u32 {
    let abs = [normal[0].abs(), normal[1].abs(), normal[2].abs()];
    if abs[1] >= abs[0] && abs[1] >= abs[2] {
        if normal[1] >= 0.0 {
            1 // Up
        } else {
            0 // Down
        }
    } else if abs[2] >= abs[0] {
        2 // North (South shares the `0.8` entry)
    } else {
        4 // West (East shares the `0.6` entry)
    }
}

pub(super) fn face_shade_for_normal(normal: [f32; 3], shaded: bool, constant_ambient_light: bool) -> f32 {
    crate::subworld_render::vanilla_face_shade(
        dominant_face_direction(normal),
        shaded,
        constant_ambient_light,
    )
}

pub(super) fn registry_tint_linear(tint: u32) -> [f32; 3] {
    SrgbRgb8::from_packed_rgb(tint).to_linear().0
}

pub(super) fn quad_normal(positions: &[[f32; 3]; 4]) -> [f32; 3] {
    let a = [
        positions[1][0] - positions[0][0],
        positions[1][1] - positions[0][1],
        positions[1][2] - positions[0][2],
    ];
    let b = [
        positions[3][0] - positions[0][0],
        positions[3][1] - positions[0][1],
        positions[3][2] - positions[0][2],
    ];
    let n = [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ];
    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if len.is_finite() && len > 1.0e-12 {
        [n[0] / len, n[1] / len, n[2] / len]
    } else {
        [0.0, 1.0, 0.0]
    }
}

#[derive(Default)]
pub(super) struct ShapedTerrainGeometry {
    pub(super) opaque_vertices: Vec<TerrainVertex>,
    pub(super) opaque_indices: Vec<u32>,
    pub(super) translucent_vertices: Vec<TerrainVertex>,
    pub(super) translucent_indices: Vec<u32>,
}

impl ShapedTerrainGeometry {
    pub(in crate::renderer) fn is_empty(&self) -> bool {
        self.opaque_indices.is_empty() && self.translucent_indices.is_empty()
    }

    #[allow(clippy::too_many_arguments)]
    fn push_vertex(
        &mut self,
        translucent: bool,
        position: [f32; 3],
        normal: [f32; 3],
        albedo: [f32; 3],
        uv: [f32; 2],
        atlas_index: u32,
        light: (u8, u8),
    ) -> u32 {
        let (vertices, _) = if translucent {
            (
                &mut self.translucent_vertices,
                &mut self.translucent_indices,
            )
        } else {
            (&mut self.opaque_vertices, &mut self.opaque_indices)
        };
        let index = vertices.len() as u32;
        let mut vertex = TerrainVertex::new(position, normal, albedo, uv, atlas_index);
        // Raw `(block, sky)` nibbles: the lit fragment samples the 16x16
        // light map with them, so sky darkness, gamma and the dimension
        // ambient floor reach terrain without re-meshing the section.
        vertex.set_world_light(light.0, light.1);
        vertices.push(vertex);
        index
    }

    fn push_indices(&mut self, translucent: bool, base: u32, corners: [u8; 6]) {
        let indices = if translucent {
            &mut self.translucent_indices
        } else {
            &mut self.opaque_indices
        };
        indices.extend(corners.map(|corner| base + u32::from(corner)));
    }
}

/// Brightest corner sample per channel, used when smooth lighting is off so
/// every corner of a shaped face carries one uniform flat light value.
fn flat_light<'a>(lights: impl Iterator<Item = &'a Light>) -> Light {
    let mut block = 0u8;
    let mut sky = 0u8;
    for light in lights {
        block = block.max(light.block());
        sky = sky.max(light.sky());
    }
    Light::new(block, sky)
}

#[cfg(test)]
pub(super) fn append_baked_face(
    geometry: &mut ShapedTerrainGeometry,
    face: &BakedTerrainFace,
    sprites: &mut SpriteLookup<'_>,
    uv_shrink: f32,
    constant_ambient_light: bool,
    cutout_mipped: &[bool],
) {
    append_baked_face_with_smooth_lighting(
        geometry,
        face,
        sprites,
        uv_shrink,
        constant_ambient_light,
        cutout_mipped,
        true,
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn append_baked_face_with_smooth_lighting(
    geometry: &mut ShapedTerrainGeometry,
    face: &BakedTerrainFace,
    sprites: &mut SpriteLookup<'_>,
    uv_shrink: f32,
    constant_ambient_light: bool,
    cutout_mipped: &[bool],
    smooth_lighting: bool,
) {
    let translucent = face.layer == Layer::Translucent;
    let normal = face.quad.normal;
    // Directional shade only: the light-level response belongs to the
    // vertex stage's light map sample from this vertex's raw
    // `(block, sky)` pair.
    let shade = face_shade_for_normal(normal, face.quad.shade, constant_ambient_light);
    let tile = face
        .biome_tint
        .map(registry_tint_linear)
        .unwrap_or([1.0, 1.0, 1.0]);
    // One array load for an interned texture; only the first sight of each
    // `texture_id` pays a sprite-name lookup.
    let sprite = sprites
        .resolve(face.quad.texture_id, &face.quad.texture)
        .unwrap_or(u32::MAX);
    // Vanilla `ItemBlockRenderTypes` decides the alpha test from the block
    // state, never from the sprite, so the bit travels with this vertex's
    // atlas index into the shaped fragment's threshold select.
    let sprite = shaped_atlas_index(
        sprite,
        cutout_mipped
            .get(face.state_id as usize)
            .copied()
            .unwrap_or(false),
    );
    let base = (if translucent {
        geometry.translucent_vertices.len()
    } else {
        geometry.opaque_vertices.len()
    }) as u32;
    let mut uvs = [[0.0f32; 2]; 4];
    for (corner, uv) in uvs.iter_mut().enumerate() {
        *uv = [
            face.quad.uv[corner][0] / 16.0,
            face.quad.uv[corner][1] / 16.0,
        ];
    }
    if uv_shrink > 0.0 {
        // Vanilla `FaceBakery.bakeQuad` lerps every corner toward the face's
        // UV-rectangle centre by `TextureAtlasSprite.uvShrinkRatio()`
        // (`4 / atlasSide`) at bake time. The four corners are a permutation
        // of the rectangle's corners, so their mean *is* that centre.
        let centre = [
            uvs.iter().map(|uv| uv[0]).sum::<f32>() / 4.0,
            uvs.iter().map(|uv| uv[1]).sum::<f32>() / 4.0,
        ];
        for uv in &mut uvs {
            uv[0] = centre[0] + (uv[0] - centre[0]) * (1.0 - uv_shrink);
            uv[1] = centre[1] + (uv[1] - centre[1]) * (1.0 - uv_shrink);
        }
    }
    let flat = flat_light(face.light.iter());
    for (corner, uv) in uvs.iter().enumerate() {
        // Vanilla `AmbientOcclusionFace.calculate` folds the directional shade
        // into the corner colour and `putBulkData` multiplies it in
        // per-vertex, so the AO step belongs in this corner's albedo next to
        // the face shade — the 32-byte vertex record has no spare lane.
        // Smooth Lighting off flattens both the AO step and the corner light.
        let brightness = if smooth_lighting {
            ao_brightness(face.ao[corner])
        } else {
            1.0
        };
        let factor = shade * brightness;
        let albedo = [
            (tile[0] * factor).min(1.0),
            (tile[1] * factor).min(1.0),
            (tile[2] * factor).min(1.0),
        ];
        let light = if smooth_lighting {
            face.light[corner]
        } else {
            flat
        };
        geometry.push_vertex(
            translucent,
            face.quad.positions[corner],
            normal,
            albedo,
            *uv,
            sprite,
            (light.block(), light.sky()),
        );
    }
    geometry.push_indices(translucent, base, [0, 1, 2, 0, 2, 3]);
}

// The GPU face table spends the top two bits on per-block material state and
// the low 30 on the sprite index: bit 31 suppresses biome tint, bit 30 selects
// vanilla `RenderType.cutoutMipped()` alpha testing (leaves only — see
// [`megu_client::world::is_cutout_mipped_block`]).
pub(super) const UNTINTED_FACE: u32 = 1 << 31;

/// Compose one shaped-terrain vertex's `atlas_index`: the atlas sprite index
/// plus vanilla `ItemBlockRenderTypes`' `RenderType.cutoutMipped()` answer for
/// the block state.
///
/// The vertex's flags byte is spent on the raw `(block, sky)` light nibbles in
/// this lane, so the render type rides above the sprite index
/// ([`SHAPED_CUTOUT_MIPPED_BIT`]) and the shaped fragment selects the `0.5`
/// cutoff from it. Both shaped sources — baked-model faces and the packed face
/// word's leftover quads — compose the index here, so the two can never
/// disagree. The untextured sentinel is `u32::MAX`, whose shaped sample is
/// opaque white, so the cutoff cannot discard it: the shared bit is inert
/// there.
pub(super) fn shaped_atlas_index(sprite: u32, cutout_mipped: bool) -> u32 {
    if cutout_mipped {
        sprite | SHAPED_CUTOUT_MIPPED_BIT
    } else {
        sprite & SHAPED_SPRITE_INDEX_MASK
    }
}

/// Vanilla tints only the `UP` face of a grass block; the sides and bottom
/// carry the untinted `grass_block_side` texture and drop the biome tint.
pub(crate) const FACE_TINT_GRASS_TOP: u8 = 1 << 0;

/// Vanilla `RenderType.cutoutMipped()`: the block's fragments alpha-test at
/// `0.5` instead of `0.1` (`rendertype_cutout_mipped.fsh` vs
/// `rendertype_cutout.fsh`). `ItemBlockRenderTypes.getChunkRenderType` resolves
/// it from `LeavesBlock` alone — see
/// [`megu_client::world::is_cutout_mipped_block`].
pub(crate) const FACE_CUTOUT_MIPPED: u8 = 1 << 1;

pub(super) fn face_tint_mask(flags: u8, direction: Direction) -> u32 {
    if flags & FACE_TINT_GRASS_TOP != 0 && direction != Direction::Up {
        UNTINTED_FACE
    } else {
        0
    }
}

pub(super) fn face_cutout_mipped_mask(flags: u8) -> u32 {
    if flags & FACE_CUTOUT_MIPPED != 0 {
        CUTOUT_MIPPED_FACE
    } else {
        0
    }
}

pub(super) fn append_unpacked_quad_with_smooth_lighting(
    geometry: &mut ShapedTerrainGeometry,
    quad: &Quad,
    face_material: impl Fn(u32, Direction) -> u32,
    constant_ambient_light: bool,
    smooth_lighting: bool,
) {
    let translucent = quad.layer == Layer::Translucent;
    let normal = quad_normal(&quad.positions);
    let (u_axis, v_axis) = match quad.direction as u8 {
        0 | 1 => (0, 2),
        2 | 3 => (0, 1),
        _ => (2, 1),
    };
    let shade = face_shade_for_normal(normal, true, constant_ambient_light);
    let material = face_material(quad.state_id, quad.direction);
    let tint = if quad.tint != 0 && material & UNTINTED_FACE == 0 {
        registry_tint_linear(quad.tint)
    } else {
        [1.0, 1.0, 1.0]
    };
    // The face table already answered vanilla `ItemBlockRenderTypes` for
    // this state (bit 30 of the material word), so the shaped fragment's
    // alpha-test select reads the same decision the packed path uses.
    let sprite = material & SPRITE_INDEX_MASK;
    let sprite = if sprite == NO_FACE_SPRITE {
        u32::MAX
    } else {
        sprite
    };
    let sprite = shaped_atlas_index(sprite, material & CUTOUT_MIPPED_FACE != 0);
    let base = (if translucent {
        geometry.translucent_vertices.len()
    } else {
        geometry.opaque_vertices.len()
    }) as u32;
    const AO_SHADE: [f32; 4] = [0.4, 0.6, 0.8, 1.0];
    let flat_block = if smooth_lighting {
        0
    } else {
        quad.block_light.iter().copied().max().unwrap_or(0)
    };
    let flat_sky = if smooth_lighting {
        0
    } else {
        quad.sky_light.iter().copied().max().unwrap_or(0)
    };
    for corner in 0..4 {
        let ao = if smooth_lighting {
            AO_SHADE[usize::from(quad.ao[corner].min(3))]
        } else {
            1.0
        };
        let factor = shade * ao;
        let albedo = [
            (tint[0] * factor).min(1.0),
            (tint[1] * factor).min(1.0),
            (tint[2] * factor).min(1.0),
        ];
        let position = quad.positions[corner];
        let (block_light, sky_light) = if smooth_lighting {
            (quad.block_light[corner], quad.sky_light[corner])
        } else {
            (flat_block, flat_sky)
        };
        geometry.push_vertex(
            translucent,
            position,
            normal,
            albedo,
            [position[u_axis], position[v_axis]],
            sprite,
            (block_light, sky_light),
        );
    }
    geometry.push_indices(translucent, base, quad.indices());
}

/// Apply a drained [`ExternalSectionsDelta`] to a renderer-side
/// `external_sections` mirror: `cleared` first, then removals, then
/// upserts cloned out of the live map. Only touched coords clone —
/// steady frames reach this path never (the revision gate skips them).
pub fn apply_external_sections_delta(
    target: &mut BTreeMap<SectionCoord, ExternalSectionMesh>,
    delta: &ExternalSectionsDelta,
    source: &BTreeMap<SectionCoord, ExternalSectionMesh>,
) {
    if delta.cleared {
        target.clear();
    }
    for coord in &delta.removals {
        target.remove(coord);
    }
    for coord in &delta.upserts {
        if let Some(mesh) = source.get(coord) {
            target.insert(*coord, mesh.clone());
        }
    }
}

/// A section upload payload produced outside `WorldState::packed_meshes`
/// — the off-thread `MeshJob::SectionMesh` lane (opaque-bucketed packed
/// stream + translucent tail) and the priority-0 same-frame lane share
/// this shape. The renderer treats entries as authoritative for their
/// coord until `WorldState` publishes the section itself; the packed
/// layout is what [`section_geometry`] consumes regardless of provenance.
#[derive(Clone)]
pub struct ExternalSectionMesh {
    /// Packed 16-byte vertices: opaque quads first (already
    /// diagonal-normalized for the shared index buffer), then the
    /// translucent/water tail [`Self::order`] indexes into.
    pub packed: Arc<[PackedVertex]>,
    /// Back-to-front translucent order into `packed` quad indices.
    pub order: Arc<[u32]>,
    /// Opaque-quad direction buckets over `packed`'s opaque head, when
    /// the producer grouped them (`Some` for both live producers).
    pub buckets: Option<DirectionBuckets>,
    /// Content digest used for pending-upload dedup; produced by the
    /// lane's own hasher (the world digest map has no entry for
    /// externally-meshed sections).
    pub digest: u64,
    /// `SectionMeshLane` content epoch at build time — the session drops
    /// the entry as soon as another dirty mark lands on the section, so
    /// the renderer can trust the snapshot it receives.
    pub content_epoch: u64,
    /// `WorldState::section_mesh_revision` at build time — the session
    /// drops the entry once the world publishes its own (newer)
    /// artifacts, handing residency back to the world payload.
    pub world_revision: u64,
    /// Quad count of `packed`, kept after the CPU payload is released so
    /// resident dedup and telemetry still know the stream size.
    pub packed_quads: u32,
    /// Digest + length of `order`, kept after release for the same
    /// reason.
    pub order_digest: u64,
    pub order_len: u32,
    /// `packed`/`order` were dropped after their GPU upload completed —
    /// the payload can always be re-meshed from chunk data, and requeue
    /// paths must check this flag before reading either field.
    pub cpu_released: bool,
}

impl ExternalSectionMesh {
    /// Drop the CPU vertex/order copies once their GPU upload finished;
    /// returns the freed byte count for telemetry.
    pub fn release_cpu_payload(&mut self) -> usize {
        if self.cpu_released {
            return 0;
        }
        let freed = self.packed.len() * std::mem::size_of::<PackedVertex>()
            + self.order.len() * std::mem::size_of::<u32>();
        self.packed = Arc::from([]);
        self.order = Arc::from([]);
        self.cpu_released = true;
        freed
    }
}

/// Floor check for an [`ExternalSectionMesh`] entry inside the renderer:
/// the section's voxels are still loaded. Freshness against world
/// publishes and re-dirtied content is the producer lane's job —
/// `LiveSession` prunes `external_sections` by `content_epoch` +
/// `world_revision` every poll before the window copies the map in.
pub fn external_section_valid(world: &WorldState, coord: SectionCoord) -> bool {
    world.mesh_cache.section(coord).is_some()
}

/// Content digest of an externally-produced packed stream — delegates to
/// [`megu_client::world::packed_vertices_digest`] so identical payloads hash
/// identically regardless of producer.
pub fn external_packed_digest(vertices: &[PackedVertex]) -> u64 {
    megu_client::world::packed_vertices_digest(vertices)
}

/// Order-sensitive 64-bit fingerprint of one section's translucent index
/// order — the exact rotate-multiply word mix
/// [`megu_client::world::packed_vertices_digest`] folds packed vertices
/// with, applied one `u32` index at a time and finalized with the length.
/// Resident order state lives as `digest + len` once the CPU copy is
/// released post-upload, so this runs once per upload/re-sort over the
/// whole index stream: a multiply per index instead of a SipHash round
/// per four bytes. Deterministic across runs, threads and replicas, and
/// any moved index moves the digest.
pub fn translucent_order_digest(order: &[u32]) -> u64 {
    // `0x9E3779B97F4A7C15`: the odd 64-bit golden-ratio mix word.
    const MIX: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut digest = 0u64;
    for index in order {
        digest = (digest.rotate_left(5) ^ u64::from(*index)).wrapping_mul(MIX);
    }
    (digest ^ order.len() as u64).wrapping_mul(MIX)
}

/// Retained translucent+water quads in packed order plus each quad's
/// index in the original packed stream — the only CPU data an order-only
/// re-sort rebuild needs once the full mesh copy is released.
pub(super) fn build_translucent_tail(packed: &[PackedVertex]) -> (Vec<PackedVertex>, Vec<u32>) {
    let mut tail = Vec::new();
    let mut indices = Vec::new();
    for (quad_index, quad) in packed.as_chunks::<4>().0.iter().enumerate() {
        let (layer, fluid) = packed_layer_fluid(quad[0].attributes);
        if layer == 2 || (layer == 3 && fluid == 1) {
            indices.push(quad_index as u32);
            tail.extend_from_slice(quad);
        }
    }
    (tail, indices)
}

/// Translucent + water streams rebuilt for a new camera sort order from
/// the retained tail — `section_geometry`'s second half with the full
/// packed mesh no longer needed. `order` indexes the original packed
/// quad stream; `tail_indices` maps each index to its retained quad.
/// Any index miss, duplicate, or coverage mismatch falls back to the
/// stored tail order — the same mesh-order fallback `section_geometry`
/// applies. `None` when the section never had a translucent tail.
pub(super) struct TailStreams {
    pub(super) translucent: Vec<PackedVertex>,
    pub(super) translucent_indices: Vec<u32>,
    pub(super) water: Vec<WaterVertex>,
    pub(super) water_indices: Vec<u32>,
}

pub(super) fn reorder_tail_streams(
    tail: &[PackedVertex],
    tail_indices: &[u32],
    order: &[u32],
    origin_blocks: [f32; 3],
    fluid_surface: FluidSurface,
) -> Option<TailStreams> {
    let water_pass = fluid_surface.uses_water_pass();
    if tail.is_empty() {
        return None;
    }
    let is_sorted = tail_indices.windows(2).all(|w| w[0] < w[1]);
    let mut ordered: Vec<&[PackedVertex]> = Vec::with_capacity(order.len());
    let mut valid = true;
    if is_sorted {
        // `build_translucent_tail` emits strictly ascending quad indices;
        // binary search + a flat boolean table avoids allocating both a
        // HashMap and a HashSet on every translucent re-sort.
        let mut seen = vec![false; tail_indices.len()];
        for &index in order {
            match tail_indices.binary_search(&index) {
                Ok(slot) if !seen[slot] => {
                    seen[slot] = true;
                    ordered.push(&tail[slot * 4..slot * 4 + 4]);
                }
                _ => {
                    valid = false;
                    break;
                }
            }
        }
    } else {
        let position_of: HashMap<u32, usize> = tail_indices
            .iter()
            .copied()
            .enumerate()
            .map(|(slot, index)| (index, slot))
            .collect();
        let mut seen = HashSet::with_capacity(order.len());
        for &index in order {
            match position_of.get(&index) {
                Some(&slot) if seen.insert(index) => {
                    ordered.push(&tail[slot * 4..slot * 4 + 4]);
                }
                _ => {
                    valid = false;
                    break;
                }
            }
        }
    }
    if !valid || ordered.len() != tail_indices.len() {
        ordered = tail
            .as_chunks::<4>()
            .0
            .iter()
            .map(|quad| quad.as_slice())
            .collect();
    }
    let mut out = TailStreams {
        translucent: if water_pass {
            Vec::new()
        } else {
            Vec::with_capacity(ordered.len() * 4)
        },
        translucent_indices: if water_pass {
            Vec::new()
        } else {
            Vec::with_capacity(ordered.len() * 6)
        },
        water: Vec::new(),
        water_indices: Vec::new(),
    };
    for quad in ordered {
        let (layer, fluid) = packed_layer_fluid(quad[0].attributes);
        if layer == 3 && fluid == 1 {
            if !water_pass {
                append_live_quad(&mut out.translucent, &mut out.translucent_indices, quad);
                continue;
            }
            let base = out.water.len() as u32;
            out.water.extend(
                quad.iter()
                    .map(|vertex| decode_water_vertex(vertex, origin_blocks)),
            );
            let corners = if quad[0].attributes & (1 << 17) == 0 {
                [0, 1, 2, 0, 2, 3]
            } else {
                [0, 1, 3, 1, 2, 3]
            };
            out.water_indices.extend(corners.map(|c| base + c));
        } else if layer == 2 {
            append_live_quad(&mut out.translucent, &mut out.translucent_indices, quad);
        }
    }
    Some(out)
}
