// SPDX-License-Identifier: LGPL-3.0-or-later

use std::mem::size_of;

use crate::PackedVertex;

/// Largest section-local edge coordinate representable by the compact format.
pub const COMPACT_VERTEX_MAX_EDGE: u32 = 16;
/// Largest packed Y fixed-point value representable for a section-local vertex.
pub const COMPACT_VERTEX_MAX_Y_FIXED: u32 = COMPACT_VERTEX_MAX_EDGE * 1024;
/// Largest block-state id representable by the compact format.
pub const COMPACT_VERTEX_MAX_STATE_ID: u32 = (1 << 19) - 1;
/// Largest tint value representable by the compact format (`0x00RRGGBB`).
pub const COMPACT_VERTEX_MAX_TINT: u32 = 0x00ff_ffff;

/// `PackedVertex.attributes` bits 13..14 carry the layer; `3` is
/// [`LAYER_FLUID`](crate::Layer::Fluid).
const PACKED_LAYER_SHIFT: u32 = 13;
const PACKED_LAYER_FLUID: u32 = 3;
/// Fluid quads reuse the width/height lanes (bits 20..27) for the vanilla flow
/// angle (`packed.rs` `FLUID_FLOW_SHIFT`): those lanes are dead on the GPU and
/// a sloped fluid face always packs a 1x1 footprint, so the compact record
/// forwards them verbatim instead of applying the `-1` extent transform.
/// The flow byte is only 8 bits, so packed bits 28..29 must stay clear on a
/// fluid vertex — `is_representable` rejects them rather than letting the
/// compact record's corner bits silently overwrite them.
const PACKED_FLUID_FLOW_MASK: u32 = 0x0ff0_0000;

#[inline(always)]
fn packed_is_fluid(attributes: u32) -> bool {
    ((attributes >> PACKED_LAYER_SHIFT) & 0x3) == PACKED_LAYER_FLUID
}

const POSITION_INDEX_MASK: u32 = COMPACT_VERTEX_SCHEMA[0].mask();
const POSITION_BASE: u32 = COMPACT_VERTEX_MAX_EDGE + 1;
const POSITION_Y_STRIDE: u32 = POSITION_BASE * POSITION_BASE;
const PACKED_ATTRIBUTE_LOW_MASK: u32 = 0x000f_ffff;
const PACKED_WIDTH_SHIFT: u32 = 20;
const PACKED_HEIGHT_SHIFT: u32 = 25;
const PACKED_CORNER_SHIFT: u32 = 30;
const POSITION_Y_SCALE: f32 = 1024.0;

/// One occupied bit range in the three-word compact vertex stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BitFieldSpec {
    pub name: &'static str,
    pub word: u8,
    pub shift: u8,
    pub bits: u8,
}

impl BitFieldSpec {
    pub const fn mask(self) -> u32 {
        if self.bits == 32 {
            u32::MAX
        } else {
            ((1u32 << self.bits) - 1) << self.shift
        }
    }
}

/// Single source of truth for all occupied compact vertex word ranges.
pub const COMPACT_VERTEX_SCHEMA: &[BitFieldSpec] = &[
    BitFieldSpec {
        name: "position_index",
        word: 0,
        shift: 0,
        bits: 23,
    },
    BitFieldSpec {
        name: "attributes_low",
        word: 0,
        shift: 23,
        bits: 9,
    },
    BitFieldSpec {
        name: "attributes_high",
        word: 1,
        shift: 0,
        bits: 21,
    },
    BitFieldSpec {
        name: "state_id_low",
        word: 1,
        shift: 21,
        bits: 11,
    },
    BitFieldSpec {
        name: "state_id_high",
        word: 2,
        shift: 0,
        bits: 8,
    },
    BitFieldSpec {
        name: "tint",
        word: 2,
        shift: 8,
        bits: 24,
    },
];

const fn compact_schema_is_valid() -> bool {
    let mut i = 0;
    while i < COMPACT_VERTEX_SCHEMA.len() {
        let a = COMPACT_VERTEX_SCHEMA[i];
        if a.bits == 0 || a.bits > 32 || a.shift as u16 + a.bits as u16 > 32 || a.word > 2 {
            return false;
        }
        let mut j = i + 1;
        while j < COMPACT_VERTEX_SCHEMA.len() {
            let b = COMPACT_VERTEX_SCHEMA[j];
            if a.word == b.word && (a.mask() & b.mask()) != 0 {
                return false;
            }
            j += 1;
        }
        i += 1;
    }
    true
}

const _: () = assert!(compact_schema_is_valid());

/// Emits WGSL masks and offsets from [`COMPACT_VERTEX_SCHEMA`], followed by
/// the compact unpack helper used as the format's reference implementation.
pub fn emit_wgsl_unpack_helpers() -> String {
    let mut out = String::new();
    for field in COMPACT_VERTEX_SCHEMA {
        out.push_str(&format!(
            "const CV_{}_SHIFT: u32 = {}u;\nconst CV_{}_MASK: u32 = 0x{:08x}u;\n",
            field.name.to_ascii_uppercase(),
            field.shift,
            field.name.to_ascii_uppercase(),
            field.mask(),
        ));
    }
    out.push_str(
        r#"
struct CompactVoxelVertexInput { @location(0) word0: u32, @location(1) word1: u32, @location(2) word2: u32, }
struct PackedVoxelVertexWords { position: u32, state_id: u32, attributes: u32, tint: u32, }
fn unpack_compact_voxel_vertex(input: CompactVoxelVertexInput) -> PackedVoxelVertexWords {
    let pos_index = (input.word0 & CV_POSITION_INDEX_MASK) >> CV_POSITION_INDEX_SHIFT;
    let attr_lo = (input.word0 & CV_ATTRIBUTES_LOW_MASK) >> CV_ATTRIBUTES_LOW_SHIFT;
    let attr_hi = (input.word1 & CV_ATTRIBUTES_HIGH_MASK) >> CV_ATTRIBUTES_HIGH_SHIFT;
    let attr = attr_lo | (attr_hi << 9u);
    let y_fixed = pos_index / 289u;
    let rem = pos_index - y_fixed * 289u;
    let z = rem / 17u;
    let x = rem - z * 17u;
    var out: PackedVoxelVertexWords;
    out.position = x | (z << 5u) | (y_fixed << 10u);
    out.state_id = ((input.word1 & CV_STATE_ID_LOW_MASK) >> CV_STATE_ID_LOW_SHIFT)
        | (((input.word2 & CV_STATE_ID_HIGH_MASK) >> CV_STATE_ID_HIGH_SHIFT) << 11u);
    if ((attr >> 13u) & 3u) == 3u {
        // Fluid quads forward the extent lanes verbatim: they carry the
        // vanilla flow angle the terrain shaders rotate the flow sprite with.
        out.attributes = (attr & 0xfffffu) | (attr & 0x0ff00000u) | ((attr & 0x30000000u) << 2u);
    } else {
        out.attributes = (attr & 0xfffffu)
            | ((((attr >> 20u) & 15u) + 1u) << 20u)
            | ((((attr >> 24u) & 15u) + 1u) << 25u)
            | ((attr & 0x30000000u) << 2u);
    }
    out.tint = (input.word2 & CV_TINT_MASK) >> CV_TINT_SHIFT;
    return out;
}
"#,
    );
    out
}

/// WGSL unpacking for the three-`u32` compact vertex stream.
///
/// The returned words are the exact `PackedVertex` layout consumed by the
/// existing terrain shaders, so a later `client-gpu` wave can vertex-pull the
/// compact buffer and reuse the current decode path unchanged.
pub const COMPACT_VERTEX_WGSL_UNPACK: &str = r#"
struct CompactVoxelVertexInput {
    @location(0) word0: u32,
    @location(1) word1: u32,
    @location(2) word2: u32,
}

struct PackedVoxelVertexWords {
    position: u32,
    state_id: u32,
    attributes: u32,
    tint: u32,
}

fn unpack_compact_voxel_vertex(input: CompactVoxelVertexInput) -> PackedVoxelVertexWords {
    let pos_index = input.word0 & 0x7fffffu;
    let attr_lo = input.word0 >> 23u;
    let attr_hi = input.word1 & 0x1fffffu;
    let attr = attr_lo | (attr_hi << 9u);

    let y_fixed = pos_index / 289u;
    let rem = pos_index - y_fixed * 289u;
    let z = rem / 17u;
    let x = rem - z * 17u;

    var out: PackedVoxelVertexWords;
    out.position = x | (z << 5u) | (y_fixed << 10u);
    out.state_id = ((input.word1 >> 21u) & 0x7ffu) | ((input.word2 & 0xffu) << 11u);
    if ((attr >> 13u) & 3u) == 3u {
        // Fluid quads forward the extent lanes verbatim: they carry the
        // vanilla flow angle the terrain shaders rotate the flow sprite with.
        out.attributes = (attr & 0xfffffu) | (attr & 0x0ff00000u) | ((attr & 0x30000000u) << 2u);
    } else {
        out.attributes = (attr & 0xfffffu)
            | ((((attr >> 20u) & 15u) + 1u) << 20u)
            | ((((attr >> 24u) & 15u) + 1u) << 25u)
            | ((attr & 0x30000000u) << 2u);
    }
    out.tint = input.word2 >> 8u;
    return out;
}
"#;

/// 12-byte section-local voxel vertex: three packed `u32` words carrying the
/// same visual information as [`PackedVertex`] for the representable domain.
///
/// Bit layout, LSB-first across `word0`, `word1`, `word2`:
///
/// - bits 0..22: mixed-radix position index (`x + 17 * (z + 17 * y_fixed)`),
///   where `x`/`z` are integral section coordinates `0..=16` and `y_fixed` is
///   `PackedVertex` Y precision (`y * 1024`, `0..=16384` for one section);
/// - bits 23..52: 30-bit attributes (`direction`, AO, block/sky light, layer,
///   fluid kind, diagonal, flags, `width - 1`, `height - 1`, corner index);
/// - bits 53..71: 19-bit block-state id;
/// - bits 72..95: 24-bit `0x00RRGGBB` tint.
///
/// This preserves every field emitted by section meshing for section-local
/// vertices while reducing the upload from 16 to 12 bytes per vertex. Inputs
/// outside the documented range are rejected by [`Self::try_from_packed`];
/// [`Self::from_packed`] panics rather than silently truncating state ids,
/// tints, positions, or quad extents.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct CompactVoxelVertex {
    pub word0: u32,
    pub word1: u32,
    pub word2: u32,
}

impl CompactVoxelVertex {
    /// `PackedVertex` bytes divided by compact bytes (`16 / 12`).
    pub fn compression_ratio() -> f32 {
        size_of::<PackedVertex>() as f32 / size_of::<Self>() as f32
    }

    /// Returns whether `vertex` fits the compact section-local domain.
    pub fn is_representable(vertex: &PackedVertex) -> bool {
        let position = vertex.position;
        let x = position & 0x1f;
        let z = (position >> 5) & 0x1f;
        let y_fixed = (position >> 10) & 0x000f_ffff;
        let width = (vertex.attributes >> PACKED_WIDTH_SHIFT) & 0x1f;
        let height = (vertex.attributes >> PACKED_HEIGHT_SHIFT) & 0x1f;
        let fluid = packed_is_fluid(vertex.attributes);
        // Fluid vertices carry the flow angle instead of quad extents.
        let extents_ok = fluid
            || ((1..=COMPACT_VERTEX_MAX_EDGE).contains(&width)
                && (1..=COMPACT_VERTEX_MAX_EDGE).contains(&height));
        // A fluid vertex's bits 20..27 are the 8-bit flow angle and bits
        // 30..31 the corner; the compact record's top two attribute bits hold
        // the corner, so packed bits 28..29 have no home. `packed.rs` always
        // emits them clear — reject anything else instead of truncating.
        let fluid_bits_ok = !fluid || vertex.attributes & 0x3000_0000 == 0;

        position & 0xc000_0000 == 0
            && x <= COMPACT_VERTEX_MAX_EDGE
            && z <= COMPACT_VERTEX_MAX_EDGE
            && y_fixed <= COMPACT_VERTEX_MAX_Y_FIXED
            && vertex.state_id <= COMPACT_VERTEX_MAX_STATE_ID
            && vertex.tint <= COMPACT_VERTEX_MAX_TINT
            && extents_ok
            && fluid_bits_ok
    }

    /// Converts a [`PackedVertex`] without loss when it is representable.
    pub fn try_from_packed(vertex: &PackedVertex) -> Option<Self> {
        if !Self::is_representable(vertex) {
            return None;
        }
        let x = vertex.position & 0x1f;
        let z = (vertex.position >> 5) & 0x1f;
        let y_fixed = (vertex.position >> 10) & 0x000f_ffff;
        let position_index = x + POSITION_BASE * (z + POSITION_BASE * y_fixed);
        let attributes = vertex.attributes;
        let compact_attributes = if packed_is_fluid(attributes) {
            (attributes & PACKED_ATTRIBUTE_LOW_MASK)
                | (attributes & PACKED_FLUID_FLOW_MASK)
                | (((attributes >> PACKED_CORNER_SHIFT) & 0x3) << 28)
        } else {
            (attributes & PACKED_ATTRIBUTE_LOW_MASK)
                | ((((attributes >> PACKED_WIDTH_SHIFT) & 0x1f) - 1) << 20)
                | ((((attributes >> PACKED_HEIGHT_SHIFT) & 0x1f) - 1) << 24)
                | (((attributes >> PACKED_CORNER_SHIFT) & 0x3) << 28)
        };
        let state_id = vertex.state_id;
        let tint = vertex.tint;

        Some(Self {
            word0: put_compact_field(position_index, 0) | put_compact_field(compact_attributes, 1),
            word1: put_compact_field(compact_attributes >> 9, 2) | put_compact_field(state_id, 3),
            word2: put_compact_field(state_id >> 11, 4) | put_compact_field(tint, 5),
        })
    }

    /// Converts a [`PackedVertex`], panicking if it is outside the compact
    /// section-local domain. Use [`Self::try_from_packed`] when the input may
    /// carry column-local Y above one section, oversized state ids, or tints
    /// outside `0x00RRGGBB`.
    #[track_caller]
    pub fn from_packed(vertex: &PackedVertex) -> Self {
        Self::try_from_packed(vertex)
            .expect("PackedVertex is outside CompactVoxelVertex's representable domain")
    }

    /// Rebuilds the equivalent [`PackedVertex`] words.
    pub fn to_packed(self) -> PackedVertex {
        let (position_index, attributes, state_id, tint) = self.unpack_fields();
        let y_fixed = position_index / POSITION_Y_STRIDE;
        let rem = position_index % POSITION_Y_STRIDE;
        let z = rem / POSITION_BASE;
        let x = rem % POSITION_BASE;
        let width = ((attributes >> 20) & 0xf) + 1;
        let height = ((attributes >> 24) & 0xf) + 1;
        let corner = (attributes >> 28) & 0x3;
        let packed_attributes = if packed_is_fluid(attributes) {
            // The flow byte rides the extent lanes verbatim.
            (attributes & PACKED_ATTRIBUTE_LOW_MASK)
                | (attributes & PACKED_FLUID_FLOW_MASK)
                | (corner << PACKED_CORNER_SHIFT)
        } else {
            (attributes & PACKED_ATTRIBUTE_LOW_MASK)
                | (width << PACKED_WIDTH_SHIFT)
                | (height << PACKED_HEIGHT_SHIFT)
                | (corner << PACKED_CORNER_SHIFT)
        };

        PackedVertex {
            position: x | (z << 5) | (y_fixed << 10),
            state_id,
            attributes: packed_attributes,
            tint,
        }
    }

    /// Packed position index before mixed-radix decoding.
    pub fn position_index(self) -> u32 {
        self.word0 & POSITION_INDEX_MASK
    }

    /// Section-local fixed-point `[x, y_fixed, z]`; Y uses `PackedVertex`'s
    /// 1/1024-block units.
    pub fn position_fixed(self) -> [u32; 3] {
        let position_index = self.position_index();
        let y_fixed = position_index / POSITION_Y_STRIDE;
        let rem = position_index % POSITION_Y_STRIDE;
        [rem % POSITION_BASE, y_fixed, rem / POSITION_BASE]
    }

    /// Section-local position in blocks.
    pub fn local_position(self) -> [f32; 3] {
        let [x, y_fixed, z] = self.position_fixed();
        [x as f32, y_fixed as f32 / POSITION_Y_SCALE, z as f32]
    }

    /// Raw 30-bit compact attributes (width/height are stored minus one).
    pub fn compact_attributes(self) -> u32 {
        self.unpack_fields().1
    }

    /// Attributes re-expanded to the [`PackedVertex`] bit layout.
    pub fn packed_attributes(self) -> u32 {
        self.to_packed().attributes
    }

    /// Compact block-state id.
    pub fn state_id(self) -> u32 {
        self.unpack_fields().2
    }

    /// Compact `0x00RRGGBB` tint.
    pub fn tint(self) -> u32 {
        self.unpack_fields().3
    }

    #[inline(always)]
    fn unpack_fields(self) -> (u32, u32, u32, u32) {
        let position_index = get_compact_field(self.word0, 0);
        let attr_lo = get_compact_field(self.word0, 1);
        let attr_hi = get_compact_field(self.word1, 2);
        let attributes = attr_lo | (attr_hi << 9);
        let state_id = get_compact_field(self.word1, 3) | (get_compact_field(self.word2, 4) << 11);
        let tint = get_compact_field(self.word2, 5);
        (position_index, attributes, state_id, tint)
    }
}

#[inline(always)]
fn put_compact_field(value: u32, spec_index: usize) -> u32 {
    let field = COMPACT_VERTEX_SCHEMA[spec_index];
    (value << field.shift) & field.mask()
}

#[inline(always)]
fn get_compact_field(word: u32, spec_index: usize) -> u32 {
    let field = COMPACT_VERTEX_SCHEMA[spec_index];
    (word & field.mask()) >> field.shift
}

/// Logical fields packed after the full-width state id in a planar record.
/// Offsets count from the least-significant bit of `payload[0]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct QuadFieldSpec {
    name: &'static str,
    offset: u8,
    bits: u8,
}

const PLANAR_QUAD_SCHEMA: &[QuadFieldSpec] = &[
    QuadFieldSpec {
        name: "origin_x_fixed",
        offset: 0,
        bits: 15,
    },
    QuadFieldSpec {
        name: "origin_y_fixed",
        offset: 15,
        bits: 15,
    },
    QuadFieldSpec {
        name: "origin_z_fixed",
        offset: 30,
        bits: 15,
    },
    QuadFieldSpec {
        name: "span_u_fixed",
        offset: 45,
        bits: 15,
    },
    QuadFieldSpec {
        name: "span_v_fixed",
        offset: 60,
        bits: 15,
    },
    QuadFieldSpec {
        name: "face",
        offset: 75,
        bits: 3,
    },
    QuadFieldSpec {
        name: "diagonal",
        offset: 78,
        bits: 1,
    },
    QuadFieldSpec {
        name: "ao",
        offset: 79,
        bits: 8,
    },
    QuadFieldSpec {
        name: "corner_light",
        offset: 87,
        bits: 32,
    },
    QuadFieldSpec {
        name: "tint",
        offset: 119,
        bits: 24,
    },
    QuadFieldSpec {
        name: "material_flags",
        offset: 143,
        bits: 8,
    },
];

/// Opaque planar quad record: full-width state id plus a 151-bit payload.
/// Coordinates and spans use 1/1024 block units, matching packed vertex Y.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PlanarQuadRecord {
    pub state_id: u32,
    payload: [u32; 5],
}

const _: () = assert!(std::mem::size_of::<PlanarQuadRecord>() == 24);

/// One expanded vertex pulled from a [`PlanarQuadRecord`].
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct ExpandedQuadCorner {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub ao: u8,
    pub block_light: u8,
    pub sky_light: u8,
    pub state_id: u32,
    pub tint: u32,
    pub material_flags: u8,
    pub corner: u8,
}

impl PlanarQuadRecord {
    /// Packs a section-local planar quad. `origin_fixed` is corner 0 and all
    /// coordinates/spans are in 1/1024-block units. Returns `None` for values
    /// the 24-byte schema cannot represent.
    #[allow(clippy::too_many_arguments)]
    pub fn pack(
        state_id: u32,
        origin_fixed: [u32; 3],
        span_fixed: [u32; 2],
        face: u8,
        diagonal: bool,
        ao: [u8; 4],
        block_light: [u8; 4],
        sky_light: [u8; 4],
        tint: u32,
        material_flags: u8,
    ) -> Option<Self> {
        if origin_fixed.iter().any(|&v| v > 16_384)
            || span_fixed.iter().any(|&v| v == 0 || v > 16_384)
            || face >= 6
            || ao.iter().any(|&v| v > 3)
            || block_light.iter().chain(&sky_light).any(|&v| v > 15)
            || tint > COMPACT_VERTEX_MAX_TINT
        {
            return None;
        }
        if !origin_fixed[0].is_multiple_of(1024)
            || !origin_fixed[2].is_multiple_of(1024)
            || span_fixed.iter().any(|&value| !value.is_multiple_of(1024))
        {
            return None;
        }
        let tangents = QUAD_TANGENTS[usize::from(face)];
        for (span, tangent) in span_fixed.iter().zip(tangents) {
            let axis = usize::from(tangent.unsigned_abs() - 1);
            if origin_fixed[axis] + span > 16_384 {
                return None;
            }
        }

        let mut payload = [0; 5];
        let values = [
            origin_fixed[0],
            origin_fixed[1],
            origin_fixed[2],
            span_fixed[0],
            span_fixed[1],
            u32::from(face),
            u32::from(diagonal),
            u32::from(ao[0])
                | (u32::from(ao[1]) << 2)
                | (u32::from(ao[2]) << 4)
                | (u32::from(ao[3]) << 6),
            u32::from(block_light[0] | (sky_light[0] << 4))
                | (u32::from(block_light[1] | (sky_light[1] << 4)) << 8)
                | (u32::from(block_light[2] | (sky_light[2] << 4)) << 16)
                | (u32::from(block_light[3] | (sky_light[3] << 4)) << 24),
            tint,
            u32::from(material_flags),
        ];
        for (field, value) in PLANAR_QUAD_SCHEMA.iter().zip(values) {
            write_bits(
                &mut payload,
                usize::from(field.offset),
                usize::from(field.bits),
                value,
            );
        }
        Some(Self { state_id, payload })
    }

    /// Triangle indices matching the greedy mesher's two diagonal choices.
    pub const fn indices(&self) -> [u8; 6] {
        if read_bits_const(&self.payload, 78, 1) == 0 {
            [0, 1, 2, 0, 2, 3]
        } else {
            [0, 1, 3, 1, 2, 3]
        }
    }

    /// Expands corners in their original order with cardinal face normal,
    /// planar UV projection, AO, and packed block/sky light.
    pub fn expand_corners(&self) -> [ExpandedQuadCorner; 4] {
        let origin = [
            read_bits(&self.payload, 0, 15) as f32 / 1024.0,
            read_bits(&self.payload, 15, 15) as f32 / 1024.0,
            read_bits(&self.payload, 30, 15) as f32 / 1024.0,
        ];
        let spans = [
            read_bits(&self.payload, 45, 15) as f32 / 1024.0,
            read_bits(&self.payload, 60, 15) as f32 / 1024.0,
        ];
        let face = read_bits(&self.payload, 75, 3) as usize;
        let ao_word = read_bits(&self.payload, 79, 8);
        let light_word = read_bits(&self.payload, 87, 32);
        let tangent = QUAD_TANGENTS[face];
        let normal = QUAD_NORMALS[face];
        let uv_axes = QUAD_UV_AXES[face];
        let tint = read_bits(&self.payload, 119, 24);
        let material_flags = read_bits(&self.payload, 143, 8) as u8;
        std::array::from_fn(|corner| {
            let mut position = origin;
            if corner == 1 || corner == 2 {
                position[tangent[0].unsigned_abs() as usize - 1] +=
                    spans[0] * f32::from(tangent[0].signum());
            }
            if corner >= 2 {
                position[tangent[1].unsigned_abs() as usize - 1] +=
                    spans[1] * f32::from(tangent[1].signum());
            }
            let packed_light = (light_word >> (corner * 8)) as u8;
            ExpandedQuadCorner {
                position,
                normal,
                uv: [position[uv_axes[0]], position[uv_axes[1]]],
                ao: ((ao_word >> (corner * 2)) & 3) as u8,
                block_light: packed_light & 15,
                sky_light: packed_light >> 4,
                state_id: self.state_id,
                tint,
                material_flags,
                corner: corner as u8,
            }
        })
    }
}

const QUAD_TANGENTS: [[i8; 2]; 6] = [[1, 3], [3, 1], [2, 1], [1, 2], [3, 2], [2, 3]];
const QUAD_NORMALS: [[f32; 3]; 6] = [
    [0.0, -1.0, 0.0],
    [0.0, 1.0, 0.0],
    [0.0, 0.0, -1.0],
    [0.0, 0.0, 1.0],
    [-1.0, 0.0, 0.0],
    [1.0, 0.0, 0.0],
];
const QUAD_UV_AXES: [[usize; 2]; 6] = [[0, 2], [0, 2], [0, 1], [0, 1], [2, 1], [2, 1]];

fn write_bits(words: &mut [u32; 5], offset: usize, bits: usize, mut value: u32) {
    let mut remaining = bits;
    let mut cursor = offset;
    while remaining != 0 {
        let word = cursor / 32;
        let shift = cursor % 32;
        let count = remaining.min(32 - shift);
        let mask = if count == 32 {
            u32::MAX
        } else {
            (1u32 << count) - 1
        };
        words[word] |= (value & mask) << shift;
        value = if count == 32 { 0 } else { value >> count };
        cursor += count;
        remaining -= count;
    }
}

fn read_bits(words: &[u32; 5], offset: usize, bits: usize) -> u32 {
    let mut value = 0;
    let mut written = 0;
    let mut remaining = bits;
    let mut cursor = offset;
    while remaining != 0 {
        let word = cursor / 32;
        let shift = cursor % 32;
        let count = remaining.min(32 - shift);
        let mask = if count == 32 {
            u32::MAX
        } else {
            (1u32 << count) - 1
        };
        value |= ((words[word] >> shift) & mask) << written;
        cursor += count;
        written += count;
        remaining -= count;
    }
    value
}

const fn read_bits_const(words: &[u32; 5], offset: usize, bits: usize) -> u32 {
    let word = offset / 32;
    let shift = offset % 32;
    let mask = (1u32 << bits) - 1;
    (words[word] >> shift) & mask
}

/// WGSL decode constants and planar vertex-pulling helper from the same field
/// offsets used by [`PlanarQuadRecord::pack`].
pub fn emit_wgsl_quad_pull_unpack() -> String {
    let mut out =
        String::from("struct PlanarQuadRecord { state_id: u32, payload: array<u32, 5>, }\n");
    for field in PLANAR_QUAD_SCHEMA {
        let mask = (1u64 << field.bits) - 1;
        out.push_str(&format!(
            "const PQ_{}_OFFSET: u32 = {}u;\nconst PQ_{}_MASK: u32 = 0x{:x}u;\n",
            field.name.to_ascii_uppercase(),
            field.offset,
            field.name.to_ascii_uppercase(),
            mask,
        ));
    }
    out.push_str("fn planar_quad_field(payload: array<u32, 5>, bit_offset: u32, width: u32) -> u32 {\n    let word_index = bit_offset / 32u;\n    let shift = bit_offset % 32u;\n    var value = payload[word_index] >> shift;\n    if shift + width > 32u { value = value | (payload[word_index + 1u] << (32u - shift)); }\n    var mask = 0xffffffffu;\n    if width < 32u { mask = (1u << width) - 1u; }\n    return value & mask;\n}\n");
    out
}

/// Converts a slice of [`PackedVertex`] values to the compact GPU layout.
///
/// # Panics
/// Panics if any vertex is outside [`CompactVoxelVertex::is_representable`]'s
/// domain; use [`try_pack_vertices_compact`] for fallible conversion.
pub fn pack_vertices_compact(vertices: &[PackedVertex]) -> Vec<CompactVoxelVertex> {
    vertices
        .iter()
        .map(CompactVoxelVertex::from_packed)
        .collect()
}

/// Fallible [`pack_vertices_compact`]; returns `None` if any vertex is outside
/// the compact representable domain.
pub fn try_pack_vertices_compact(vertices: &[PackedVertex]) -> Option<Vec<CompactVoxelVertex>> {
    vertices
        .iter()
        .map(CompactVoxelVertex::try_from_packed)
        .collect()
}

// ---------------------------------------------------------------------------
// Packed baked-quad record: one 48-byte storage record per baked model face
// ---------------------------------------------------------------------------
//
// The shaped/baked terrain path used to spend 152 B per face — four 32-byte
// `TerrainVertex` records plus six `u32` indices — in a per-section vertex
// buffer *and* a per-section index buffer. A baked model face is a quad, so
// the four vertices and the six indices are pure redundancy: this record
// carries the whole quad in 48 B and the vertex stage pulls the six corners
// out of a shared storage arena with `@builtin(vertex_index)`, which removes
// the index buffer and every per-section `wgpu::Buffer` creation.
//
// Every lane is a lossless or bounded-error quantization of one field the
// legacy 32-byte record carried:
//
// | lane            | bits | encoding                                        |
// |-----------------|------|-------------------------------------------------|
// | `sprite_flags`  |   32 | atlas sprite index + `SHAPED_CUTOUT_MIPPED_BIT`  |
// | `packed_normal` |   32 | the record's octahedral `TerrainVertex` word      |
// | 4 x 3 x 10      |  120 | `(coord + 8) * 32`, i.e. 1/32 block, `-8..23.97`  |
// | 4 x 2 x 9       |   72 | `uv * 256`, i.e. 1/16 texel, `0..1.996`           |
// | 4 x 3 x 8       |   96 | `unorm8` albedo rgb, byte-for-byte the CPU value  |
// | 4 x 1 x 8       |   32 | `(block_light << 4) | sky_light` nibbles          |
//
// The albedo and light lanes are the exact bytes the legacy per-vertex flags
// byte and `packed_albedo` carried, so vertex colour, the vanilla `AO`/
// directional-shade product and the raw `UV2` light pair reach the fragment
// stage unchanged. Positions and UVs are quantized: 1/32 block is half a
// 1/16-block model step (the worst-case geometric error is one half step,
// 1/64 block = 0.25 texel), and 1/16 texel matches vanilla's model UV grid
// exactly, so an unshrunk face lands on its texel and the `uvShrinkRatio`
// inset is off by at most 1/32 texel.

/// `u32` words in one packed baked-quad record.
pub const PACKED_BAKED_QUAD_WORDS: usize = 12;

/// Bytes in one packed baked-quad record: `12 * 4`.
pub const PACKED_BAKED_QUAD_BYTES: usize = PACKED_BAKED_QUAD_WORDS * size_of::<u32>();

/// Bytes the legacy shaped-terrain path spends per baked face: four 32-byte
/// `TerrainVertex` records plus six `u32` indices.
pub const LEGACY_SHAPED_FACE_BYTES: usize = 4 * 32 + 6 * 4;

/// Bits per axis of one packed corner position.
pub const PACKED_BAKED_QUAD_POSITION_BITS: u16 = 10;
/// Bits per corner in the position lane (`3` axes).
pub const PACKED_BAKED_QUAD_POSITION_STRIDE: u16 = 3 * PACKED_BAKED_QUAD_POSITION_BITS;
/// `1 / PACKED_BAKED_QUAD_POSITION_SCALE` is the position quantum in blocks.
pub const PACKED_BAKED_QUAD_POSITION_SCALE: f32 = 32.0;
/// Corner position bias: a stored `0` decodes to `-8.0` blocks and `1023` to
/// `+23.96875`, centering the 32-block span symmetrically around a `[0, 16]`
/// section so vanilla `[-16, 32]` texel elements rotated by 45° with rescale
/// never clamp at either section face.
pub const PACKED_BAKED_QUAD_POSITION_BIAS: f32 = 8.0;
/// Largest raw position field (`2^10 - 1`).
pub const PACKED_BAKED_QUAD_POSITION_MAX_RAW: u32 = (1 << PACKED_BAKED_QUAD_POSITION_BITS) - 1;

/// Bits per axis of one packed corner UV.
pub const PACKED_BAKED_QUAD_UV_BITS: u16 = 9;
/// Bits per corner in the UV lane (`2` axes).
pub const PACKED_BAKED_QUAD_UV_STRIDE: u16 = 2 * PACKED_BAKED_QUAD_UV_BITS;
/// UV values are normalized (`texel / 16`); this scale is `16 texels * 16
/// steps`, i.e. a 1/16-texel quantum.
pub const PACKED_BAKED_QUAD_UV_SCALE: f32 = 256.0;
/// Largest raw UV field (`2^9 - 1`).
pub const PACKED_BAKED_QUAD_UV_MAX_RAW: u32 = (1 << PACKED_BAKED_QUAD_UV_BITS) - 1;

/// Bits per corner in the `unorm8x3` albedo lane.
pub const PACKED_BAKED_QUAD_ALBEDO_BITS: u16 = 24;
/// Bits per corner in the raw `(block, sky)` light lane.
pub const PACKED_BAKED_QUAD_LIGHT_BITS: u16 = 8;

/// Field `offset` (LSB-first from `words[0]`) of the sprite/render-type word.
pub const PACKED_BAKED_QUAD_SPRITE_OFFSET: u16 = 0;
/// Field offset of the octahedral normal word.
pub const PACKED_BAKED_QUAD_NORMAL_OFFSET: u16 = 32;
/// Field offset of the per-corner position lane.
pub const PACKED_BAKED_QUAD_POSITION_OFFSET: u16 = 64;
/// Field offset of the per-corner UV lane.
pub const PACKED_BAKED_QUAD_UV_OFFSET: u16 =
    PACKED_BAKED_QUAD_POSITION_OFFSET + 4 * PACKED_BAKED_QUAD_POSITION_STRIDE;
/// Field offset of the per-corner `unorm8x3` albedo lane.
pub const PACKED_BAKED_QUAD_ALBEDO_OFFSET: u16 =
    PACKED_BAKED_QUAD_UV_OFFSET + 4 * PACKED_BAKED_QUAD_UV_STRIDE;
/// Field offset of the per-corner light lane.
pub const PACKED_BAKED_QUAD_LIGHT_OFFSET: u16 =
    PACKED_BAKED_QUAD_ALBEDO_OFFSET + 4 * PACKED_BAKED_QUAD_ALBEDO_BITS;

/// One contiguous bit range of the packed baked-quad record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackedQuadFieldSpec {
    pub name: &'static str,
    pub offset: u16,
    pub bits: u16,
}

/// Single source of truth for the packed baked-quad record layout. The ranges
/// tile `[0, 384)` in ascending order with no gap and no overlap, which
/// [`packed_baked_quad_schema_is_valid`] checks at compile time.
pub const PACKED_BAKED_QUAD_SCHEMA: &[PackedQuadFieldSpec] = &[
    PackedQuadFieldSpec {
        name: "sprite_flags",
        offset: PACKED_BAKED_QUAD_SPRITE_OFFSET,
        bits: 32,
    },
    PackedQuadFieldSpec {
        name: "packed_normal",
        offset: PACKED_BAKED_QUAD_NORMAL_OFFSET,
        bits: 32,
    },
    PackedQuadFieldSpec {
        name: "corner_position",
        offset: PACKED_BAKED_QUAD_POSITION_OFFSET,
        bits: 4 * PACKED_BAKED_QUAD_POSITION_STRIDE,
    },
    PackedQuadFieldSpec {
        name: "corner_uv",
        offset: PACKED_BAKED_QUAD_UV_OFFSET,
        bits: 4 * PACKED_BAKED_QUAD_UV_STRIDE,
    },
    PackedQuadFieldSpec {
        name: "corner_albedo",
        offset: PACKED_BAKED_QUAD_ALBEDO_OFFSET,
        bits: 4 * PACKED_BAKED_QUAD_ALBEDO_BITS,
    },
    PackedQuadFieldSpec {
        name: "corner_light",
        offset: PACKED_BAKED_QUAD_LIGHT_OFFSET,
        bits: 4 * PACKED_BAKED_QUAD_LIGHT_BITS,
    },
];

const fn packed_baked_quad_schema_is_valid() -> bool {
    if PACKED_BAKED_QUAD_POSITION_BITS == 0
        || PACKED_BAKED_QUAD_POSITION_BITS > 32
        || PACKED_BAKED_QUAD_UV_BITS == 0
        || PACKED_BAKED_QUAD_UV_BITS > 32
        || PACKED_BAKED_QUAD_ALBEDO_BITS == 0
        || PACKED_BAKED_QUAD_ALBEDO_BITS > 32
        || PACKED_BAKED_QUAD_LIGHT_BITS == 0
        || PACKED_BAKED_QUAD_LIGHT_BITS > 32
    {
        return false;
    }
    let mut expected = 0u32;
    let mut i = 0;
    while i < PACKED_BAKED_QUAD_SCHEMA.len() {
        let field = PACKED_BAKED_QUAD_SCHEMA[i];
        if field.offset as u32 != expected || field.bits == 0 {
            return false;
        }
        expected += field.bits as u32;
        i += 1;
    }
    expected == (PACKED_BAKED_QUAD_WORDS * 32) as u32
}

const _: () = assert!(packed_baked_quad_schema_is_valid());

/// Inputs for one packed baked-quad record: exactly the fields the legacy
/// `SubWorldRenderEntry` vertex stream carried for four corners.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BakedQuadInput {
    /// Atlas sprite index plus the render-type bit, as
    /// [`SHAPED_CUTOUT_MIPPED_BIT`](crate) composes it — all four corners
    /// share it.
    pub sprite_and_flags: u32,
    /// Octahedral normal word, as `TerrainVertex::packed_normal`.
    pub packed_normal: u32,
    /// Section-local corner positions in blocks.
    pub positions: [[f32; 3]; 4],
    /// Normalized corner UVs (`texel / 16`).
    pub uvs: [[f32; 2]; 4],
    /// Per-corner `unorm8x3` albedo words (bits 0..24, red lowest).
    pub albedo_rgb: [u32; 4],
    /// Per-corner `(block_light << 4) | sky_light` bytes.
    pub light: [u8; 4],
}

/// One packed record plus whether any coordinate had to be clamped into the
/// representable range. A clamp is a visual defect the caller must surface,
/// so it is reported rather than silently applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BakedQuadPack {
    pub record: [u32; PACKED_BAKED_QUAD_WORDS],
    pub clamped: bool,
}

/// The four corners of a packed record, decoded back into the field shapes
/// [`BakedQuadInput`] used.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UnpackedBakedQuad {
    pub sprite_and_flags: u32,
    pub packed_normal: u32,
    pub positions: [[f32; 3]; 4],
    pub uvs: [[f32; 2]; 4],
    pub albedo_rgb: [u32; 4],
    pub light: [u8; 4],
}

#[inline(always)]
fn quantize_baked_quad_field(value: f32, scale: f32, bias: f32, max_raw: u32) -> (u32, bool) {
    let scaled = (value + bias) * scale;
    if !scaled.is_finite() {
        return (0, true);
    }
    let rounded = scaled.round();
    let clamped = rounded < 0.0 || rounded > max_raw as f32;
    (rounded.clamp(0.0, max_raw as f32) as u32, clamped)
}

/// Encodes one baked model quad into a [`PACKED_BAKED_QUAD_WORDS`]-word
/// record. Total: out-of-range coordinates clamp into the representable
/// range and set [`BakedQuadPack::clamped`].
pub fn pack_baked_quad(input: &BakedQuadInput) -> BakedQuadPack {
    let mut record = [0u32; PACKED_BAKED_QUAD_WORDS];
    let mut clamped = false;
    let mut write = |offset: u16, bits: u16, value: u32| {
        write_stream_bits(&mut record, usize::from(offset), usize::from(bits), value);
    };
    write(PACKED_BAKED_QUAD_SPRITE_OFFSET, 32, input.sprite_and_flags);
    write(PACKED_BAKED_QUAD_NORMAL_OFFSET, 32, input.packed_normal);
    for corner in 0..4 {
        let position_at =
            PACKED_BAKED_QUAD_POSITION_OFFSET + corner as u16 * PACKED_BAKED_QUAD_POSITION_STRIDE;
        for axis in 0..3 {
            let (raw, did_clamp) = quantize_baked_quad_field(
                input.positions[corner][axis],
                PACKED_BAKED_QUAD_POSITION_SCALE,
                PACKED_BAKED_QUAD_POSITION_BIAS,
                PACKED_BAKED_QUAD_POSITION_MAX_RAW,
            );
            clamped |= did_clamp;
            write(
                position_at + axis as u16 * PACKED_BAKED_QUAD_POSITION_BITS,
                PACKED_BAKED_QUAD_POSITION_BITS,
                raw,
            );
        }
        let uv_at = PACKED_BAKED_QUAD_UV_OFFSET + corner as u16 * PACKED_BAKED_QUAD_UV_STRIDE;
        for axis in 0..2 {
            let (raw, did_clamp) = quantize_baked_quad_field(
                input.uvs[corner][axis],
                PACKED_BAKED_QUAD_UV_SCALE,
                0.0,
                PACKED_BAKED_QUAD_UV_MAX_RAW,
            );
            clamped |= did_clamp;
            write(
                uv_at + axis as u16 * PACKED_BAKED_QUAD_UV_BITS,
                PACKED_BAKED_QUAD_UV_BITS,
                raw,
            );
        }
        write(
            PACKED_BAKED_QUAD_ALBEDO_OFFSET + corner as u16 * PACKED_BAKED_QUAD_ALBEDO_BITS,
            PACKED_BAKED_QUAD_ALBEDO_BITS,
            input.albedo_rgb[corner] & 0x00ff_ffff,
        );
        write(
            PACKED_BAKED_QUAD_LIGHT_OFFSET + corner as u16 * PACKED_BAKED_QUAD_LIGHT_BITS,
            PACKED_BAKED_QUAD_LIGHT_BITS,
            u32::from(input.light[corner]),
        );
    }
    BakedQuadPack { record, clamped }
}

/// Decodes one packed record back into [`UnpackedBakedQuad`] — the reference
/// implementation [`emit_wgsl_baked_quad_pull`]'s WGSL mirrors.
pub fn unpack_baked_quad(record: &[u32; PACKED_BAKED_QUAD_WORDS]) -> UnpackedBakedQuad {
    let read = |offset: u16, bits: u16| -> u32 {
        read_stream_bits(record, usize::from(offset), usize::from(bits))
    };
    let mut positions = [[0.0f32; 3]; 4];
    let mut uvs = [[0.0f32; 2]; 4];
    let mut albedo_rgb = [0u32; 4];
    let mut light = [0u8; 4];
    for corner in 0..4 {
        let position_at =
            PACKED_BAKED_QUAD_POSITION_OFFSET + corner as u16 * PACKED_BAKED_QUAD_POSITION_STRIDE;
        for (axis, pos) in positions[corner].iter_mut().enumerate() {
            let raw = read(
                position_at + axis as u16 * PACKED_BAKED_QUAD_POSITION_BITS,
                PACKED_BAKED_QUAD_POSITION_BITS,
            );
            *pos = raw as f32 / PACKED_BAKED_QUAD_POSITION_SCALE
                - PACKED_BAKED_QUAD_POSITION_BIAS;
        }
        let uv_at = PACKED_BAKED_QUAD_UV_OFFSET + corner as u16 * PACKED_BAKED_QUAD_UV_STRIDE;
        for (axis, uv) in uvs[corner].iter_mut().enumerate() {
            let raw = read(
                uv_at + axis as u16 * PACKED_BAKED_QUAD_UV_BITS,
                PACKED_BAKED_QUAD_UV_BITS,
            );
            *uv = raw as f32 / PACKED_BAKED_QUAD_UV_SCALE;
        }
        albedo_rgb[corner] = read(
            PACKED_BAKED_QUAD_ALBEDO_OFFSET + corner as u16 * PACKED_BAKED_QUAD_ALBEDO_BITS,
            PACKED_BAKED_QUAD_ALBEDO_BITS,
        );
        light[corner] = read(
            PACKED_BAKED_QUAD_LIGHT_OFFSET + corner as u16 * PACKED_BAKED_QUAD_LIGHT_BITS,
            PACKED_BAKED_QUAD_LIGHT_BITS,
        ) as u8;
    }
    UnpackedBakedQuad {
        sprite_and_flags: read(PACKED_BAKED_QUAD_SPRITE_OFFSET, 32),
        packed_normal: read(PACKED_BAKED_QUAD_NORMAL_OFFSET, 32),
        positions,
        uvs,
        albedo_rgb,
        light,
    }
}

/// Bytes one packed record saves against the legacy 152-byte face.
pub const PACKED_BAKED_QUAD_BYTES_SAVED_PER_FACE: usize =
    LEGACY_SHAPED_FACE_BYTES - PACKED_BAKED_QUAD_BYTES;

/// Reduction factor the packed record delivers over the legacy face, as a
/// ratio of `LEGACY_SHAPED_FACE_BYTES` to [`PACKED_BAKED_QUAD_BYTES`].
pub fn packed_baked_quad_reduction() -> f32 {
    LEGACY_SHAPED_FACE_BYTES as f32 / PACKED_BAKED_QUAD_BYTES as f32
}

fn write_stream_bits(words: &mut [u32], offset: usize, bits: usize, mut value: u32) {
    let mut remaining = bits;
    let mut cursor = offset;
    while remaining != 0 {
        let word = cursor / 32;
        let shift = cursor % 32;
        let count = remaining.min(32 - shift);
        let mask = if count == 32 {
            u32::MAX
        } else {
            (1u32 << count) - 1
        };
        words[word] |= (value & mask) << shift;
        value = if count == 32 { 0 } else { value >> count };
        cursor += count;
        remaining -= count;
    }
}

fn read_stream_bits(words: &[u32], offset: usize, bits: usize) -> u32 {
    let mut value = 0;
    let mut written = 0;
    let mut remaining = bits;
    let mut cursor = offset;
    while remaining != 0 {
        let word = cursor / 32;
        let shift = cursor % 32;
        let count = remaining.min(32 - shift);
        let mask = if count == 32 {
            u32::MAX
        } else {
            (1u32 << count) - 1
        };
        value |= ((words[word] >> shift) & mask) << written;
        cursor += count;
        written += count;
        remaining -= count;
    }
    value
}

/// WGSL vocabulary for the packed baked-quad arena: the group-3 storage
/// binding, the bit reader, and one accessor per lane, every constant emitted
/// from [`PACKED_BAKED_QUAD_SCHEMA`] so the shader cannot drift from
/// [`pack_baked_quad`].
///
/// The caller supplies the `@vertex` entry point that composes these
/// accessors into its own fragment-input constructor.
pub fn emit_wgsl_baked_quad_pull() -> String {
    let mut out = String::from(
        r#"// Packed baked-quad arena: one 48-byte record per baked model face, pulled
// with `@builtin(vertex_index)`. Total six corners per record, so the pass
// needs no vertex buffer and no index buffer at all.
struct BakedQuadWords { words: array<u32> };
@group(3) @binding(0) var<storage, read> baked_quads: BakedQuadWords;
"#,
    );
    out.push_str(&format!(
        "const BAKED_QUAD_WORDS: u32 = {}u;\n",
        PACKED_BAKED_QUAD_WORDS
    ));
    out.push_str(&format!(
        "const BAKED_QUAD_POSITION_OFFSET: u32 = {}u;\n\
         const BAKED_QUAD_POSITION_BITS: u32 = {}u;\n\
         const BAKED_QUAD_POSITION_STRIDE: u32 = {}u;\n\
         const BAKED_QUAD_POSITION_SCALE: f32 = {:?};\n\
         const BAKED_QUAD_POSITION_BIAS: f32 = {:?};\n",
        PACKED_BAKED_QUAD_POSITION_OFFSET,
        PACKED_BAKED_QUAD_POSITION_BITS,
        PACKED_BAKED_QUAD_POSITION_STRIDE,
        PACKED_BAKED_QUAD_POSITION_SCALE,
        PACKED_BAKED_QUAD_POSITION_BIAS,
    ));
    out.push_str(&format!(
        "const BAKED_QUAD_UV_OFFSET: u32 = {}u;\n\
         const BAKED_QUAD_UV_BITS: u32 = {}u;\n\
         const BAKED_QUAD_UV_STRIDE: u32 = {}u;\n\
         const BAKED_QUAD_UV_SCALE: f32 = {:?};\n",
        PACKED_BAKED_QUAD_UV_OFFSET,
        PACKED_BAKED_QUAD_UV_BITS,
        PACKED_BAKED_QUAD_UV_STRIDE,
        PACKED_BAKED_QUAD_UV_SCALE,
    ));
    out.push_str(&format!(
        "const BAKED_QUAD_ALBEDO_OFFSET: u32 = {}u;\n\
         const BAKED_QUAD_ALBEDO_BITS: u32 = {}u;\n\
         const BAKED_QUAD_LIGHT_OFFSET: u32 = {}u;\n\
         const BAKED_QUAD_LIGHT_BITS: u32 = {}u;\n",
        PACKED_BAKED_QUAD_ALBEDO_OFFSET,
        PACKED_BAKED_QUAD_ALBEDO_BITS,
        PACKED_BAKED_QUAD_LIGHT_OFFSET,
        PACKED_BAKED_QUAD_LIGHT_BITS,
    ));
    out.push_str(
        r#"
// Read `width` bits at `bit_offset` from the record based at word `base`.
// `width` is at most 24, so a read straddles at most two words and never
// shifts by 32.
fn baked_quad_bits(base: u32, bit_offset: u32, width: u32) -> u32 {
    let word = base + bit_offset / 32u;
    let shift = bit_offset % 32u;
    var value = baked_quads.words[word] >> shift;
    if (shift + width > 32u) {
        value = value | (baked_quads.words[word + 1u] << (32u - shift));
    }
    return value & ((1u << width) - 1u);
}

fn baked_quad_sprite(base: u32) -> u32 {
    return baked_quads.words[base];
}

fn baked_quad_normal(base: u32) -> u32 {
    return baked_quads.words[base + 1u];
}

fn baked_quad_position(base: u32, corner: u32) -> vec3<f32> {
    let at = BAKED_QUAD_POSITION_OFFSET + corner * BAKED_QUAD_POSITION_STRIDE;
    return vec3<f32>(
        f32(baked_quad_bits(base, at, BAKED_QUAD_POSITION_BITS)),
        f32(baked_quad_bits(base, at + BAKED_QUAD_POSITION_BITS, BAKED_QUAD_POSITION_BITS)),
        f32(baked_quad_bits(base, at + BAKED_QUAD_POSITION_BITS * 2u, BAKED_QUAD_POSITION_BITS)),
    ) / BAKED_QUAD_POSITION_SCALE - vec3<f32>(BAKED_QUAD_POSITION_BIAS);
}

fn baked_quad_uv(base: u32, corner: u32) -> vec2<f32> {
    let at = BAKED_QUAD_UV_OFFSET + corner * BAKED_QUAD_UV_STRIDE;
    return vec2<f32>(
        f32(baked_quad_bits(base, at, BAKED_QUAD_UV_BITS)),
        f32(baked_quad_bits(base, at + BAKED_QUAD_UV_BITS, BAKED_QUAD_UV_BITS)),
    ) / BAKED_QUAD_UV_SCALE;
}

fn baked_quad_albedo(base: u32, corner: u32) -> vec3<f32> {
    let packed = baked_quad_bits(
        base,
        BAKED_QUAD_ALBEDO_OFFSET + corner * BAKED_QUAD_ALBEDO_BITS,
        BAKED_QUAD_ALBEDO_BITS,
    );
    return vec3<f32>(
        f32(packed & 0xffu),
        f32((packed >> 8u) & 0xffu),
        f32((packed >> 16u) & 0xffu),
    ) / 255.0;
}

fn baked_quad_light(base: u32, corner: u32) -> u32 {
    return baked_quad_bits(
        base,
        BAKED_QUAD_LIGHT_OFFSET + corner * BAKED_QUAD_LIGHT_BITS,
        BAKED_QUAD_LIGHT_BITS,
    );
}
"#,
    );
    out
}

#[cfg(test)]
mod packed_baked_quad_tests {
    use super::*;

    /// A representative baked model quad: a TNT-style cube face rotated 45°
    /// about Y and lifted to a 22.5° slope, so no corner lands on the 1/16
    /// model grid. Corner 0 sits exactly on the `protrusion_margin` edge.
    fn rotated_face() -> BakedQuadInput {
        let radians = 45.0f32.to_radians();
        let (sin, cos) = radians.sin_cos();
        let rotate = |x: f32, z: f32| [x * cos - z * sin, x * sin + z * cos];
        let lift = |p: [f32; 2], y: f32| [p[0], y, p[1]];
        let a = [0.0, 0.0];
        let b = [1.0, 0.0];
        let c = [1.0, 1.0];
        let d = [0.0, 1.0];
        BakedQuadInput {
            sprite_and_flags: 0x8000_002a,
            packed_normal: pack_normal_reference([0.0, 1.0, 0.0]),
            positions: [
                lift(rotate(a[0], a[1]), -1.0),
                lift(rotate(b[0], b[1]), -1.0),
                lift(rotate(c[0], c[1]), -1.0),
                lift(rotate(d[0], d[1]), -1.0),
            ],
            uvs: [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
            albedo_rgb: [0x00c0_8040, 0x00bf_7f3f, 0x00bf_7f3f, 0x00c0_8040],
            light: [0xf0, 0xe7, 0x60, 0x0f],
        }
    }

    /// The octahedral encoder without pulling the whole vertex module in: the
    /// record stores the word verbatim, so any deterministic word round-trips.
    fn pack_normal_reference(normal: [f32; 3]) -> u32 {
        let quantize = |v: f32| -> u32 { ((v.clamp(-1.0, 1.0) * 0.5 + 0.5) * 65535.0).round() as u32 };
        quantize(normal[0]) | (quantize(normal[1]) << 16)
    }

    #[test]
    fn packed_record_is_48_bytes_and_saves_over_three_quarters_of_a_legacy_face() {
        assert_eq!(PACKED_BAKED_QUAD_BYTES, 48);
        assert_eq!(LEGACY_SHAPED_FACE_BYTES, 152);
        assert_eq!(PACKED_BAKED_QUAD_BYTES_SAVED_PER_FACE, 104);
        let reduction = packed_baked_quad_reduction();
        assert!(
            (reduction - 152.0 / 48.0).abs() < 1.0e-6,
            "reduction {reduction} must be 152/48"
        );
        assert!(reduction >= 3.16, "at least a 3.16x drop, got {reduction}");
    }

    #[test]
    fn schema_tiles_the_record_with_no_gap_and_no_overlap() {
        assert!(packed_baked_quad_schema_is_valid());
        let mut cursor = 0u32;
        for field in PACKED_BAKED_QUAD_SCHEMA {
            assert_eq!(u32::from(field.offset), cursor, "{}", field.name);
            cursor += u32::from(field.bits);
        }
        assert_eq!(cursor, (PACKED_BAKED_QUAD_WORDS * 32) as u32);
    }

    /// The albedo and light lanes are the legacy per-vertex bytes, so they
    /// must round-trip bit-exactly — no lighting or light-map drift.
    #[test]
    fn albedo_and_light_lanes_are_bit_exact() {
        let input = rotated_face();
        let packed = pack_baked_quad(&input);
        assert!(!packed.clamped, "the reference face is in range");
        let out = unpack_baked_quad(&packed.record);
        assert_eq!(out.albedo_rgb, input.albedo_rgb);
        assert_eq!(out.light, input.light);
        assert_eq!(out.sprite_and_flags, input.sprite_and_flags);
        assert_eq!(out.packed_normal, input.packed_normal);
    }

    /// A 45°-rotated, 22.5°-sloped quad keeps every corner within half a
    /// position quantum (1/64 block) and every UV within half a UV quantum
    /// (1/32 texel).
    #[test]
    fn rotated_face_positions_and_uvs_stay_within_half_a_quantum() {
        let input = rotated_face();
        let out = unpack_baked_quad(&pack_baked_quad(&input).record);
        let position_tolerance = 0.5 / PACKED_BAKED_QUAD_POSITION_SCALE;
        let uv_tolerance = 0.5 / PACKED_BAKED_QUAD_UV_SCALE;
        for corner in 0..4 {
            for axis in 0..3 {
                let error = (out.positions[corner][axis] - input.positions[corner][axis]).abs();
                assert!(
                    error <= position_tolerance,
                    "corner {corner} axis {axis}: {error} > {position_tolerance}"
                );
            }
            for axis in 0..2 {
                let error = (out.uvs[corner][axis] - input.uvs[corner][axis]).abs();
                assert!(
                    error <= uv_tolerance,
                    "corner {corner} uv axis {axis}: {error} > {uv_tolerance}"
                );
            }
        }
    }

    /// The documented protrusion window `[-1.0, 17.0]` is encoded exactly at
    /// the lower edge and with room to spare above the upper edge: a cuboid
    /// model can protrude a full block past its section and still encode.
    #[test]
    fn protrusion_margin_window_is_representable() {
        let mut input = rotated_face();
        for (corner, position) in input.positions.iter_mut().enumerate() {
            *position = [-1.0, 17.0, 17.0 - corner as f32];
        }
        let packed = pack_baked_quad(&input);
        assert!(!packed.clamped, "-1.0 and 17.0 must both encode");
        let out = unpack_baked_quad(&packed.record);
        assert_eq!(out.positions[0][0], -1.0, "the margin edge is exact");
        assert!((out.positions[0][1] - 17.0).abs() <= 0.5 / PACKED_BAKED_QUAD_POSITION_SCALE);
    }

    /// Out-of-range inputs clamp instead of wrapping into a bogus corner, and
    /// the clamp is reported so the renderer can count it.
    #[test]
    fn out_of_range_corners_clamp_and_report() {
        let mut input = rotated_face();
        input.positions[0] = [-9.0, 64.0, 1.0e9];
        input.uvs[1] = [-1.0, 8.0];
        let packed = pack_baked_quad(&input);
        assert!(packed.clamped, "the clamp must be observable");
        let out = unpack_baked_quad(&packed.record);
        assert_eq!(out.positions[0][0], -PACKED_BAKED_QUAD_POSITION_BIAS);
        assert!(
            out.positions[0][1]
                <= PACKED_BAKED_QUAD_POSITION_MAX_RAW as f32 / PACKED_BAKED_QUAD_POSITION_SCALE
                    - PACKED_BAKED_QUAD_POSITION_BIAS
        );
        assert_eq!(out.uvs[1][0], 0.0);
        assert_eq!(out.uvs[1][1], 511.0 / 256.0);
    }

    /// The `SHAPED_CUTOUT_MIPPED_BIT` rides the sprite word untouched, so the
    /// shaped fragment's `0.5` vs `0.1` select survives the packing.
    #[test]
    fn cutout_mipped_flag_survives_the_sprite_word() {
        let mut input = rotated_face();
        input.sprite_and_flags = 0x8000_0117;
        let out = unpack_baked_quad(&pack_baked_quad(&input).record);
        assert_eq!(out.sprite_and_flags, 0x8000_0117);
        assert_eq!(out.sprite_and_flags & 0x8000_0000, 0x8000_0000);
        assert_eq!(out.sprite_and_flags & 0x7fff_ffff, 0x117);
    }

    /// The emitted WGSL must carry every record constant the Rust encoder
    /// uses, the group-3 read-only binding, and one accessor per lane.
    #[test]
    fn emitted_wgsl_matches_the_record_schema() {
        let wgsl = emit_wgsl_baked_quad_pull();
        assert!(wgsl.contains("@group(3) @binding(0) var<storage, read> baked_quads"));
        assert!(wgsl.contains("struct BakedQuadWords { words: array<u32> }"));
        assert!(wgsl.contains(&format!(
            "const BAKED_QUAD_WORDS: u32 = {PACKED_BAKED_QUAD_WORDS}u;"
        )));
        for (needle, value) in [
            ("BAKED_QUAD_POSITION_OFFSET", PACKED_BAKED_QUAD_POSITION_OFFSET),
            ("BAKED_QUAD_POSITION_BITS", PACKED_BAKED_QUAD_POSITION_BITS),
            ("BAKED_QUAD_POSITION_STRIDE", PACKED_BAKED_QUAD_POSITION_STRIDE),
            ("BAKED_QUAD_UV_OFFSET", PACKED_BAKED_QUAD_UV_OFFSET),
            ("BAKED_QUAD_UV_BITS", PACKED_BAKED_QUAD_UV_BITS),
            ("BAKED_QUAD_UV_STRIDE", PACKED_BAKED_QUAD_UV_STRIDE),
            ("BAKED_QUAD_ALBEDO_OFFSET", PACKED_BAKED_QUAD_ALBEDO_OFFSET),
            ("BAKED_QUAD_ALBEDO_BITS", PACKED_BAKED_QUAD_ALBEDO_BITS),
            ("BAKED_QUAD_LIGHT_OFFSET", PACKED_BAKED_QUAD_LIGHT_OFFSET),
            ("BAKED_QUAD_LIGHT_BITS", PACKED_BAKED_QUAD_LIGHT_BITS),
        ] {
            let expected = format!("const {needle}: u32 = {value}u;");
            assert!(wgsl.contains(&expected), "missing `{expected}`");
        }
        for accessor in [
            "fn baked_quad_bits(",
            "fn baked_quad_sprite(",
            "fn baked_quad_normal(",
            "fn baked_quad_position(",
            "fn baked_quad_uv(",
            "fn baked_quad_albedo(",
            "fn baked_quad_light(",
        ] {
            assert!(wgsl.contains(accessor), "missing `{accessor}`");
        }
        // The reader must never shift a `u32` by 32.
        assert!(wgsl.contains("if (shift + width > 32u)"));
        assert!(wgsl.contains("return value & ((1u << width) - 1u);"));
    }
}
