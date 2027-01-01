// SPDX-License-Identifier: LGPL-3.0-or-later
//! 8-byte region-arena quad records and the vertex-pulling fast lane.
//!
//! [`RegionQuad8b`] is the arena's primary opaque quad: two `u32` words
//! that carry a whole axis-aligned, uniformly-lit, untilted quad — 8
//! bytes where the 12-byte `CompactVoxelVertex` stream needs 48 plus a
//! six-entry index span. The vertex stage pulls a record by
//! `@builtin(vertex_index)` and rebuilds the exact 12-byte decode triple
//! (`packed_pos`, `state_id`, `attributes`, `tint`) that the vertex
//! buffer lane would have delivered, then runs the *same* `terrain_vs`
//! body: [`quad8b_region_wgsl`] rewrites only the entry point's
//! prologue, so every lighting, fog, fluid and atlas instruction after
//! it stays byte-identical.
//!
//! The record is only ever emitted for a quad whose reconstruction is
//! bit-exact: [`try_pack_region_quad8b`] packs, unpacks with
//! [`unpack_region_quad8b_corner`] and compares all four corners against
//! the input vertices before it returns. A quad the record cannot
//! express — a vertex tint, a smooth-lighting gradient, a fractional
//! slab or snow `y`, a state id past 15 bits, a diagonal-flipped
//! triangulation — returns `None` and stays on the
//! `CompactVoxelVertex` overflow stream, so the lane can never emit a
//! visually different quad.
//!
//! ## Wiring
//!
//! The record array rides the region arena's *own* bind group as
//! `@group(0) @binding(2)` — the group already carries that arena's
//! frame and section uniforms. That keeps every region pipeline at the
//! three or four bind groups it declares today (a fifth group would
//! exceed `max_bind_groups` in the shadow-receiver chain, which already
//! spends group 3 on the cascade bindings).
//!
//! ## Bit layout
//!
//! `word0`: `x(4) | y(4)<<4 | z(4)<<8 | w_m1(4)<<12 | h_m1(4)<<16 |
//! ao4(8)<<20 | face(3)<<28 | uv_swap(1)<<31` — the lower corner of the
//! quad, its whole-block extents minus one, the four 2-bit Vanilla AO
//! values, the `Direction` and the tangent-order flag. `+X/+Y/+Z` faces
//! always sit on plane coordinate `1..=16`, so the plane component is
//! stored biased by one and un-biased on unpack; a face's other two
//! components are corner minima in `0..=15`. `uv_swap` picks the order
//! of the two non-normal axes, which is what makes the packer
//! independent of the mesher's tangent handedness.
//!
//! `word1`: `state_id(15) | sec_in_region(8)<<15 | block_light(4)<<23 |
//! sky_light(4)<<27 | layer(1)<<31` — the block state, the section's
//! `sx | sy<<3 | sz<<5` offset inside the 8x4x8 region (the exact value
//! `region_section_word` rides in the 12-byte stream's attribute bits
//! 24-31), the quad-wide light nibbles and the opaque/cutout layer bit.
//!
//! Both words are exactly the facts `terrain_vs` reads: it decodes
//! `direction`, `ao`, the two light nibbles, `layer` (only to test
//! `layer == 3`, i.e. fluid — this lane never carries a fluid quad),
//! the section offset and the corner index.

use super::*;

/// Bytes one [`RegionQuad8b`] record occupies.
pub const QUAD8B_BYTES: usize = std::mem::size_of::<RegionQuad8b>();

/// Triangles are spliced from the canonical six-entry pattern the shared
/// index buffer carries, so the vertex-pulled triangulation is the one
/// the indexed lane rasterizes: `0,1,2` then `0,2,3`.
pub const QUAD8B_VERTICES_PER_QUAD: u32 = QUAD_INDEX_PATTERN.len() as u32;

/// Corner index per vertex of the two triangles, in
/// [`QUAD8B_VERTICES_PER_QUAD`] order — [`QUAD_INDEX_PATTERN`] verbatim.
pub const QUAD8B_CORNERS: [u32; 6] = QUAD_INDEX_PATTERN;

const _: () = assert!(QUAD8B_CORNERS[0] == 0 && QUAD8B_CORNERS[1] == 1 && QUAD8B_CORNERS[2] == 2);
const _: () = assert!(QUAD8B_CORNERS[3] == 0 && QUAD8B_CORNERS[4] == 2 && QUAD8B_CORNERS[5] == 3);

/// World axis each `Direction` faces, in `Direction` order
/// (Down, Up, North, South, West, East): the plane coordinate of a face.
const QUAD8B_FACE_AXIS: [u32; 6] = [1, 1, 2, 2, 0, 0];

/// Per-corner AO bits start at `attributes` bit 3 — the lane
/// `pack_quad` writes and `terrain_vs` reads back.
const AO_SHIFT: u32 = 3;

/// One region-arena quad: 8 bytes, two words, exactly the fields
/// `terrain_vs` consumes for an axis-aligned uniformly-lit opaque face.
///
/// `Pod`/`Zeroable` so the packed vector uploads as a byte slice and the
/// storage buffer's `array<RegionQuad8b>` stride is the Rust stride.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct RegionQuad8b {
    pub word0: u32,
    pub word1: u32,
}

const _: () = assert!(QUAD8B_BYTES == 8);

/// Total arena footprint of the two lanes, as
/// [`GpuRenderer::quad8b_arena_stats`] reports it.
///
/// `legacy_equivalent_bytes` prices the same quads in the stream this
/// lane replaces: `COMPACT_VERTEX_WGSL_UNPACK_REGION`'s 12 bytes per
/// vertex, four vertices per quad. `bytes_saved` is the difference, and
/// `overflow_quads` (the quads the record could not express) is the
/// number to watch: it is the lane's adoption rate, never a correctness
/// signal, because every overflow quad is drawn by the index lane.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Quad8bArenaStats {
    /// Quads resident in the 8-byte lane, across every region arena.
    pub quad8b_quads: u64,
    /// Quads resident on the `CompactVoxelVertex` overflow lane.
    pub overflow_quads: u64,
    /// Bytes the 8-byte lane occupies.
    pub quad8b_bytes: u64,
    /// Bytes the same quads would occupy as 12-byte compact vertices.
    pub legacy_equivalent_bytes: u64,
    /// `legacy_equivalent_bytes - quad8b_bytes`, floored at zero.
    pub bytes_saved: u64,
}

/// Bytes one quad of the 12-byte compact vertex stream occupies — four
/// `CompactVoxelVertex` records.
pub(super) const LEGACY_QUAD_BYTES: u64 = (REGION_VERTEX_BYTES * 4) as u64;

impl Quad8bArenaStats {
    /// Accumulate one region arena's residency.
    pub(super) fn absorb(&mut self, quad8b_quads: u64, overflow_quads: u64) {
        self.quad8b_quads += quad8b_quads;
        self.overflow_quads += overflow_quads;
        self.quad8b_bytes += quad8b_quads * QUAD8B_BYTES as u64;
        self.legacy_equivalent_bytes += (quad8b_quads + overflow_quads) * LEGACY_QUAD_BYTES;
        self.bytes_saved = self
            .legacy_equivalent_bytes
            .saturating_sub(self.quad8b_bytes + overflow_quads * LEGACY_QUAD_BYTES);
    }
}

/// The `(u, v)` tangent axes of `face`, whose cross product points out of
/// the face — the two axes left after removing the plane axis, in the
/// canonical order `swap == false` and reversed otherwise.
///
/// The packer tries both orders, so a mesher that emits corners along the
/// reversed tangent pair still packs; `uv_swap` tells the shader which
/// order the record was written in.
fn quad8b_tangent_axes(face: u32, swap: bool) -> (usize, usize) {
    let axis = QUAD8B_FACE_AXIS[face as usize] as usize;
    let u = (axis + 1) % 3;
    let v = (axis + 2) % 3;
    if swap {
        (v, u)
    } else {
        (u, v)
    }
}

/// Section-local `(x, y, z)` in blocks, decoded from one
/// `PackedVertex::position` word: `x | z<<5 | (y * 1024) << 10`.
#[inline]
fn quad8b_position(position: u32) -> (u32, u32, u32) {
    let x = position & 0x1f;
    let z = (position >> 5) & 0x1f;
    let y_fixed = position >> 10;
    (x, y_fixed / 1024, z)
}

/// Rebuild corner `corner`'s `[packed_pos, state_id, attributes, tint]`
/// from `quad` — the CPU mirror of the shader's `quad8b_corner`, and the
/// function [`try_pack_region_quad8b`] verifies against.
///
/// `corner` indexes the quad's four vertices in the order `pack_quad`
/// emits them (`0`, `+u`, `+u+v`, `+v`), which is also the order
/// [`QUAD8B_CORNERS`] rasterizes.
pub fn unpack_region_quad8b_corner(quad: &RegionQuad8b, corner: usize) -> [u32; 4] {
    let word0 = quad.word0;
    let word1 = quad.word1;
    let face = (word0 >> 28) & 0x7;
    let (u_axis, v_axis) = quad8b_tangent_axes(face.min(5), (word0 >> 31) & 1 != 0);
    let plane_axis = QUAD8B_FACE_AXIS[face.min(5) as usize] as usize;
    let mut position = [word0 & 0xf, (word0 >> 4) & 0xf, (word0 >> 8) & 0xf];
    if face & 1 == 1 {
        // `+X`/`+Y`/`+Z` faces sit on plane `1..=16`; the record holds
        // `plane - 1`.
        position[plane_axis] += 1;
    }
    let width = ((word0 >> 12) & 0xf) + 1;
    let height = ((word0 >> 16) & 0xf) + 1;
    if corner == 1 || corner == 2 {
        position[u_axis] += width;
    }
    if corner >= 2 {
        position[v_axis] += height;
    }
    let ao = ((word0 >> 20) >> (corner as u32 * 2)) & 0x3;
    let attributes = face
        | (ao << AO_SHIFT)
        | (((word1 >> 23) & 0xf) << 5)
        | (((word1 >> 27) & 0xf) << 9)
        | ((word1 >> 31) << 13)
        | ((corner as u32) << 30);
    [
        position[0] | (position[2] << 5) | ((position[1] * 1024) << 10),
        word1 & 0x7fff,
        attributes,
        0,
    ]
}

/// Pack one quad's four [`PackedVertex`] corners into an 8-byte record,
/// or `None` when the record cannot reproduce the quad exactly.
///
/// `section_word` is [`region_section_word`]'s `sx | sy<<3 | sz<<5`
/// shifted into the packed-attribute top byte; only its section byte
/// survives, and the record carries that byte in `word1` bits 15-22.
///
/// The gates below are the whole reason the lane is safe:
///
/// * `tint == 0` — a non-zero tint replaces the atlas sample with a
///   packed sRGB colour (`terrain_albedo`), which the record has no lane
///   for.
/// * one `block_light`/`sky_light` nibble for the whole quad — smooth
///   lighting varies them per corner, so those quads keep the 12-byte
///   stream that carries all four.
/// * `layer <= 1` and no fluid kind — this lane is the opaque pass;
///   `terrain_vs` reads `layer` only to detect `layer == 3` (fluid) and
///   the flow byte only for fluid quads.
/// * packed-attribute bit 17 (`quad.diagonal`) clear — the arena lane
///   rasterizes the canonical `0,1,2 / 0,2,3` triangulation that
///   [`QUAD_INDEX_PATTERN`] gives the indexed lane, so a diagonal-flipped
///   quad would change its interpolation and stays on the index stream.
/// * packed-attribute bits 18-19 (`QUAD_TINTED`/`QUAD_FALLING`) clear —
///   tinted double-sided quads need the tint lane.
/// * `y_fixed / 1024` whole and `<= 16` — a fractional slab or snow `y`
///   has no 4-bit lane.
/// * `state_id <= 0x7fff` — the record's 15-bit state field.
///
/// After packing, every corner is reconstructed through
/// [`unpack_region_quad8b_corner`] and compared against the input
/// vertex's position and its shader-visible attribute lanes, so an
/// unrepresentable or mis-derived quad can only produce `None`.
pub fn try_pack_region_quad8b(quad: &[PackedVertex; 4], section_word: u32) -> Option<RegionQuad8b> {
    let first = quad[0];
    let face = first.attributes & 0x7;
    let block_light = (first.attributes >> 5) & 0xf;
    let sky_light = (first.attributes >> 9) & 0xf;
    let layer = (first.attributes >> 13) & 0x3;
    if face >= 6 || layer > 1 || first.tint != 0 || first.state_id > 0x7fff {
        return None;
    }
    let mut corners = [[0u32; 3]; 4];
    let mut ao4 = 0u32;
    for (index, vertex) in quad.iter().enumerate() {
        let attribute = vertex.attributes;
        if attribute & 0x7 != face
            || (attribute >> 5) & 0xf != block_light
            || (attribute >> 9) & 0xf != sky_light
            || (attribute >> 13) & 0x3 != layer
            || (attribute >> 15) & 0x3 != 0
            || (attribute >> 17) & 0x1 != 0
            || (attribute >> 18) & 0x3 != 0
            || (attribute >> 30) & 0x3 != index as u32
            || vertex.tint != 0
            || vertex.state_id != first.state_id
        {
            return None;
        }
        ao4 |= ((attribute >> AO_SHIFT) & 0x3) << (index as u32 * 2);
        if vertex.position & 0xc000_0000 != 0 {
            return None;
        }
        let (x, y, z) = quad8b_position(vertex.position);
        if vertex.position >> 10 & 1023 != 0 || y > 16 || x > 16 || z > 16 {
            return None;
        }
        corners[index] = [x, y, z];
    }
    let plane_axis = QUAD8B_FACE_AXIS[face as usize] as usize;
    let mut min = [u32::MAX; 3];
    let mut max = [0u32; 3];
    for corner in &corners {
        for axis in 0..3 {
            min[axis] = min[axis].min(corner[axis]);
            max[axis] = max[axis].max(corner[axis]);
        }
    }
    if min[plane_axis] != max[plane_axis] {
        return None;
    }
    // `+X`/`+Y`/`+Z` faces sit on plane `1..=16` and store `plane - 1`;
    // the opposite faces sit on `0..=15` and store the coordinate.
    let plane = if face & 1 == 1 {
        min[plane_axis].checked_sub(1)?
    } else {
        min[plane_axis]
    };
    if plane > 15 {
        return None;
    }
    let expected: [[u32; 4]; 4] = std::array::from_fn(|corner| {
        let vertex = quad[corner];
        [
            vertex.position,
            vertex.state_id,
            // Lanes 20-29 hold the quad extents (or the fluid flow byte)
            // in the 12-byte stream; `terrain_vs` reads them only for a
            // fluid quad, which this lane never carries.
            (vertex.attributes & 0x000f_ffff) | ((corner as u32) << 30),
            0,
        ]
    });
    for swap in [false, true] {
        let (u_axis, v_axis) = quad8b_tangent_axes(face, swap);
        let width = max[u_axis] - min[u_axis];
        let height = max[v_axis] - min[v_axis];
        if width == 0 || width > 16 || height == 0 || height > 16 {
            return None;
        }
        let mut base = min;
        base[plane_axis] = plane;
        if base.iter().any(|&value| value > 15) {
            return None;
        }
        let record = RegionQuad8b {
            word0: base[0]
                | (base[1] << 4)
                | (base[2] << 8)
                | ((width - 1) << 12)
                | ((height - 1) << 16)
                | (ao4 << 20)
                | (face << 28)
                | (u32::from(swap) << 31),
            word1: first.state_id
                | (((section_word >> 24) & 0xff) << 15)
                | (block_light << 23)
                | (sky_light << 27)
                | (layer << 31),
        };
        if (0..4).all(|corner| unpack_region_quad8b_corner(&record, corner) == expected[corner]) {
            return Some(record);
        }
    }
    None
}

/// Module-scope WGSL of the vertex-pulling lane: the record struct, the
/// storage binding, the corner tables and the two decode helpers.
/// Spliced ahead of the rewritten `terrain_vs` by
/// [`quad8b_region_wgsl`].
///
/// `quad8b_record` clamps to the last resident record so a stale draw
/// range can only repeat a real quad, never read past the buffer: the
/// arena's buffers are grow-only and every drawn index is below the
/// high-water mark, so the clamp never fires in a correct frame.
/// Module-scope WGSL the colour lane splices ahead of its entry point.
/// `QUAD8B_GROUP` is replaced by the bind-group index that owns the arena
/// in the consuming pass (0 for the composite colour path, 1 for the
/// shadow-caster depth path).
const QUAD8B_PULL_WGSL: &str = r#"// 8-byte region-arena quad record (see `renderer::quad8b_arena`).
struct RegionQuad8b {
    word0: u32,
    word1: u32,
};

// The region arena's own bind group: frame uniform, section uniform and
// the arena's record array. The colour pass binds it at group 0, the
// shadow-caster depth pass at group 1.
@group(QUAD8B_GROUP) @binding(2) var<storage, read> region_quad8b: array<RegionQuad8b>;

// The two triangles the shared index stream rasterizes: `0,1,2` then
// `0,2,3`, as a `var` table so the lookup stays a dynamic index.
fn quad8b_corner_index(vertex_index: u32) -> u32 {
    var corners = array<u32, 6>(0u, 1u, 2u, 0u, 2u, 3u);
    return corners[vertex_index % 6u];
}

// World axis each Direction faces (Down, Up, North, South, West, East).
fn quad8b_face_axis(face: u32) -> u32 {
    var axes = array<u32, 6>(1u, 1u, 2u, 2u, 0u, 0u);
    return axes[min(face, 5u)];
}

fn quad8b_record(index: u32) -> RegionQuad8b {
    let last = arrayLength(&region_quad8b) - 1u;
    return region_quad8b[min(index, last)];
}

// Rebuild one corner's 12-byte decode triple. Mirrors
// `unpack_region_quad8b_corner` exactly; the packer only emits a record
// whose four corners this reproduces bit-for-bit.
fn quad8b_corner(quad: RegionQuad8b, corner: u32) -> TerrainVertexPacked {
    let word0 = quad.word0;
    let word1 = quad.word1;
    let face = (word0 >> 28u) & 0x7u;
    let axis = quad8b_face_axis(face);
    var u_axis = (axis + 1u) % 3u;
    var v_axis = (axis + 2u) % 3u;
    if ((word0 >> 31u) & 1u) != 0u {
        let swap = u_axis;
        u_axis = v_axis;
        v_axis = swap;
    }
    var p = array<u32, 3>(word0 & 0xfu, (word0 >> 4u) & 0xfu, (word0 >> 8u) & 0xfu);
    if (face & 1u) == 1u {
        // `+X`/`+Y`/`+Z` faces store `plane - 1`.
        p[axis] = p[axis] + 1u;
    }
    let width = ((word0 >> 12u) & 0xfu) + 1u;
    let height = ((word0 >> 16u) & 0xfu) + 1u;
    if (corner == 1u) || (corner == 2u) {
        p[u_axis] = p[u_axis] + width;
    }
    if corner >= 2u {
        p[v_axis] = p[v_axis] + height;
    }
    let ao = ((word0 >> 20u) >> (corner * 2u)) & 0x3u;
    return TerrainVertexPacked(
        p[0] | (p[2] << 5u) | ((p[1] * 1024u) << 10u),
        word1 & 0x7fffu,
        face
            | (ao << 3u)
            | (((word1 >> 23u) & 0xfu) << 5u)
            | (((word1 >> 27u) & 0xfu) << 9u)
            | ((word1 >> 31u) << 13u)
            | (corner << 30u),
        0u,
    );
}
"#;

/// [`QUAD8B_PULL_WGSL`] bound at `group`.
fn quad8b_pull_wgsl(group: u32) -> String {
    QUAD8B_PULL_WGSL.replace("QUAD8B_GROUP", &group.to_string())
}

/// The depth-caster twin of [`quad8b_pull_wgsl`]: positions only.
///
/// `MEGU_SHADOW_CASTERS_WGSL`'s `vs_terrain` reads exactly two things from
/// the packed stream — the corner position and the section word — so the
/// caster lane decodes nothing else. Sharing the record and the corner
/// walk with the colour lane keeps both lanes' geometry identical.
fn quad8b_caster_pull_wgsl() -> &'static str {
    r#"// 8-byte region-arena quad record (see `renderer::quad8b_arena`).
struct RegionQuad8b {
    word0: u32,
    word1: u32,
};

// The caster binds the arena at group 1: caster uniform, region arena,
// draw uniforms.
@group(1) @binding(2) var<storage, read> region_quad8b: array<RegionQuad8b>;

fn quad8b_corner_index(vertex_index: u32) -> u32 {
    var corners = array<u32, 6>(0u, 1u, 2u, 0u, 2u, 3u);
    return corners[vertex_index % 6u];
}

fn quad8b_face_axis(face: u32) -> u32 {
    var axes = array<u32, 6>(1u, 1u, 2u, 2u, 0u, 0u);
    return axes[min(face, 5u)];
}

fn quad8b_record(index: u32) -> RegionQuad8b {
    let last = arrayLength(&region_quad8b) - 1u;
    return region_quad8b[min(index, last)];
}

// Corner `corner`'s section-local packed position word.
fn quad8b_packed_pos(quad: RegionQuad8b, corner: u32) -> u32 {
    let word0 = quad.word0;
    let face = (word0 >> 28u) & 0x7u;
    let axis = quad8b_face_axis(face);
    var u_axis = (axis + 1u) % 3u;
    var v_axis = (axis + 2u) % 3u;
    if ((word0 >> 31u) & 1u) != 0u {
        let swap = u_axis;
        u_axis = v_axis;
        v_axis = swap;
    }
    var p = array<u32, 3>(word0 & 0xfu, (word0 >> 4u) & 0xfu, (word0 >> 8u) & 0xfu);
    if (face & 1u) == 1u {
        p[axis] = p[axis] + 1u;
    }
    let width = ((word0 >> 12u) & 0xfu) + 1u;
    let height = ((word0 >> 16u) & 0xfu) + 1u;
    if (corner == 1u) || (corner == 2u) {
        p[u_axis] = p[u_axis] + width;
    }
    if corner >= 2u {
        p[v_axis] = p[v_axis] + height;
    }
    return p[0] | (p[2] << 5u) | ((p[1] * 1024u) << 10u);
}
"#
}

/// Anchor of the region caster's packed-vertex prologue —
/// `compact_caster_wgsl(true)`'s rewrite of `vs_terrain`, whose three
/// vertex words are the 12-byte compact stream.
const QUAD8B_CASTER_ANCHOR: &str = "fn vs_terrain(@location(0) word0: u32, @location(1) word1: u32, @location(2) word2: u32) -> @builtin(position) vec4<f32> {\n    let pv_words = unpack_compact_voxel_vertex_region(CompactVoxelVertexInput(word0, word1, word2));\n    let packed_pos = pv_words.position;\n    let sec = pv_words.attributes >> 24u;";

/// [`QUAD8B_CASTER_ANCHOR`]'s replacement: the record pull, with `sec`
/// taken from `word1` exactly as the colour lane takes it.
const QUAD8B_CASTER_PROLOGUE: &str = "fn vs_terrain(@builtin(vertex_index) vertex_index: u32) -> @builtin(position) vec4<f32> {\n    let cv_quad = quad8b_record(vertex_index / 6u);\n    let packed_pos = quad8b_packed_pos(cv_quad, quad8b_corner_index(vertex_index));\n    let sec = (cv_quad.word1 >> 15u) & 0xffu;";

/// Rewrite the region shadow caster for the 8-byte lane.
///
/// `base_caster_wgsl` is `compact_caster_wgsl(true)`: the packed section
/// caster with the section-in-region decode already spliced in. The
/// transform swaps the entry's vertex-input prologue for the record pull
/// and splices [`quad8b_caster_pull_wgsl`], leaving the camera-relative
/// `shadow_rel` transform and every cast instruction untouched — so a
/// quad occludes exactly where the indexed lane occluded it.
pub fn quad8b_caster_wgsl(base_caster_wgsl: &str) -> String {
    assert!(
        base_caster_wgsl.contains(QUAD8B_CASTER_ANCHOR),
        "quad8b caster WGSL: vs_terrain packed prologue anchor missing"
    );
    let rewritten = base_caster_wgsl.replacen(QUAD8B_CASTER_ANCHOR, QUAD8B_CASTER_PROLOGUE, 1);
    let entry = rewritten
        .find("@vertex\nfn vs_terrain(")
        .unwrap_or_else(|| panic!("quad8b caster WGSL: vs_terrain entry anchor missing"));
    let mut out = String::with_capacity(rewritten.len() + 2048);
    out.push_str(&rewritten[..entry]);
    out.push_str(&quad8b_caster_pull_wgsl());
    out.push('\n');
    out.push_str(&rewritten[entry..]);
    for anchor in [
        "@group(1) @binding(2) var<storage, read> region_quad8b",
        "fn vs_terrain(@builtin(vertex_index) vertex_index: u32) -> @builtin(position) vec4<f32> {",
        "let sec = (cv_quad.word1 >> 15u) & 0xffu;",
    ] {
        assert!(
            out.contains(anchor),
            "quad8b caster WGSL anchor missing: {anchor}"
        );
    }
    out
}

/// The packed-vertex prologue `compact_terrain_wgsl` injects into every
/// rewritten vertex entry, plus `region_opaque_wgsl`'s section extract —
/// the statements that decode the 12-byte vertex-buffer lane.
///
/// [`quad8b_region_wgsl`] replaces exactly this block and the entry's
/// signature, so everything the two lanes share after it (the section
/// offsets, the atlas/light/fog decode, the whole fragment stage) stays
/// byte identical.
const QUAD8B_VS_PROLOGUE_ANCHOR: &str = "let pv_words = unpack_compact_voxel_vertex_region(\
CompactVoxelVertexInput(in.word0, in.word1, in.word2));\n    let cv_packed = TerrainVertexPacked(\
pv_words.position, pv_words.state_id, pv_words.attributes, pv_words.tint);\n    let sec = \
cv_packed.attributes >> 24u;";

/// [`QUAD8B_VS_PROLOGUE_ANCHOR`]'s replacement: the record pull, with
/// `sec` taken from `word1` instead of the attribute top byte.
const QUAD8B_VS_PROLOGUE: &str = "let cv_quad = quad8b_record(vertex_index / 6u);\n    \
let cv_packed = quad8b_corner(cv_quad, quad8b_corner_index(vertex_index));\n    \
let sec = (cv_quad.word1 >> 15u) & 0xffu;";

/// Rewrite a region-arena opaque terrain module for the 8-byte
/// vertex-pulling lane.
///
/// `base_terrain_wgsl` is the module the indexed lane uses —
/// `region_opaque_wgsl(compact_terrain_wgsl(<terrain wgsl>, Some(entry)))`,
/// optionally wrapped by the shadow-receiver splice — and `entry` is the
/// vertex entry point it was compacted for (`terrain_vs` for the composed
/// pass, `terrain_opaque_vs` for the simple pass). The transform:
///
/// 1. splices [`quad8b_pull_wgsl`] ahead of the entry point (the record
///    struct, the storage binding and the decode helpers),
/// 2. swaps the entry's `(in: TerrainVertex)` parameter for
///    `@builtin(vertex_index)`, so the pipeline declares no vertex buffer,
/// 3. replaces the packed-vertex prologue with the record pull.
///
/// Everything after that prologue — including the fragment entry and every
/// spliced lighting helper — is untouched, which is what keeps the lane
/// pixel-identical to the buffer lane.
///
/// Panics when an anchor is missing: a silently unfused transform would
/// draw the lane through an undefined entry point, and a loud build
/// failure is the only acceptable outcome.
pub fn quad8b_region_wgsl(base_terrain_wgsl: &str, entry: &str) -> String {
    assert!(
        base_terrain_wgsl.contains(QUAD8B_VS_PROLOGUE_ANCHOR),
        "quad8b WGSL: {entry} packed-vertex prologue anchor missing"
    );
    let input = format!("fn {entry}(in: TerrainVertex)");
    assert!(
        base_terrain_wgsl.contains(&input),
        "quad8b WGSL: {entry} vertex-input signature missing"
    );
    let pulled = format!("fn {entry}(@builtin(vertex_index) vertex_index: u32)");
    let rewritten = base_terrain_wgsl
        .replacen(QUAD8B_VS_PROLOGUE_ANCHOR, QUAD8B_VS_PROLOGUE, 1)
        .replacen(&input, &pulled, 1);
    let anchor = format!("@vertex\nfn {entry}(");
    let at = rewritten
        .find(&anchor)
        .unwrap_or_else(|| panic!("quad8b WGSL: {entry} entry anchor missing"));
    let pull = quad8b_pull_wgsl(0);
    let mut out = String::with_capacity(rewritten.len() + pull.len() + 1);
    out.push_str(&rewritten[..at]);
    out.push_str(&pull);
    out.push('\n');
    out.push_str(&rewritten[at..]);
    for check in [
        "@group(0) @binding(2) var<storage, read> region_quad8b",
        pulled.as_str(),
        "let cv_packed = quad8b_corner(cv_quad, quad8b_corner_index(vertex_index));",
        "let sec = (cv_quad.word1 >> 15u) & 0xffu;",
    ] {
        assert!(out.contains(check), "quad8b WGSL anchor missing: {check}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One quad's four corners for `face` with the mesher's bit layout:
    /// `pack_quad`'s `base_attr | ao<<3 | bl<<5 | sl<<9 | corner<<30` and
    /// the `[x, x+u, x+u+v, x+v]` corner walk the extents read.
    fn quad(
        face: u32,
        base: [u32; 3],
        (width, height): (u32, u32),
        ao: [u32; 4],
        (block_light, sky_light): (u32, u32),
        layer: u32,
    ) -> [PackedVertex; 4] {
        let (u_axis, v_axis) = quad8b_tangent_axes(face, false);
        std::array::from_fn(|corner| {
            let mut position = base;
            if corner == 1 || corner == 2 {
                position[u_axis] += width;
            }
            if corner >= 2 {
                position[v_axis] += height;
            }
            assert!(position.iter().all(|&value| value <= 16));
            PackedVertex {
                position: position[0] | (position[2] << 5) | ((position[1] * 1024) << 10),
                state_id: 4242,
                attributes: face
                    | (ao[corner] << AO_SHIFT)
                    | (block_light << 5)
                    | (sky_light << 9)
                    | (layer << 13)
                    | (width << 20)
                    | (height << 25)
                    | ((corner as u32) << 30),
                tint: 0,
            }
        })
    }

    fn section_word(sec: u32) -> u32 {
        sec << 24
    }

    /// Every face, both tangent orders, the section offsets and the
    /// 16x16 extent ceiling round-trip corner for corner.
    #[test]
    fn region_quad8b_round_trips_every_face_and_extent() {
        let mut per_face = [0u32; 6];
        for face in 0..6u32 {
            let plane_axis = QUAD8B_FACE_AXIS[face as usize] as usize;
            let positive = face & 1 == 1;
            // `+X`/`+Y`/`+Z` faces live on plane 1..=16, the rest on 0..=15.
            let planes: [u32; 2] = if positive { [1, 16] } else { [0, 15] };
            for plane in planes {
                for (sec, extras) in [
                    (0u32, [0u32, 0u32]),
                    (0x07, [15u32, 0u32]),
                    (0xa5, [7u32, 8u32]),
                    (0xff, [0u32, 15u32]),
                ] {
                    for extents in [(1u32, 1u32), (16, 1), (1, 16), (16, 16), (3, 5)] {
                        let mut base = [0u32; 3];
                        base[plane_axis] = plane;
                        let mut others = 0usize;
                        for axis in 0..3 {
                            if axis == plane_axis {
                                continue;
                            }
                            base[axis] = extras[others];
                            others += 1;
                        }
                        let (u_axis, v_axis) = quad8b_tangent_axes(face, false);
                        if base[u_axis] + extents.0 > 16 || base[v_axis] + extents.1 > 16 {
                            continue;
                        }
                        let ao = [0, 1, 2, 3];
                        let quads = [
                            (quad(face, base, extents, ao, (0, 15), 0), (0, 15), 0u32),
                            (quad(face, base, extents, ao, (15, 4), 1), (15, 4), 1u32),
                            (
                                quad(face, base, extents, [3, 3, 3, 3], (0, 0), 0),
                                (0, 0),
                                0u32,
                            ),
                        ];
                        for (vertices, (block_light, sky_light), layer) in quads {
                            let record = try_pack_region_quad8b(&vertices, section_word(sec))
                                .unwrap_or_else(|| {
                                    panic!(
                                        "face {face} plane {plane} extents {extents:?} \
                                             sec {sec:#04x} must pack"
                                    )
                                });
                            assert_eq!((record.word1 >> 15) & 0xff, sec);
                            assert_eq!(record.word1 & 0x7fff, 4242);
                            assert_eq!((record.word1 >> 23) & 0xf, block_light);
                            assert_eq!((record.word1 >> 27) & 0xf, sky_light);
                            assert_eq!(record.word1 >> 31, layer);
                            for (corner, vertex) in vertices.iter().enumerate() {
                                let decoded = unpack_region_quad8b_corner(&record, corner);
                                assert_eq!(decoded[0], vertex.position);
                                assert_eq!(decoded[1], vertex.state_id);
                                assert_eq!(
                                    decoded[2] & 0x000f_ffff,
                                    vertex.attributes & 0x000f_ffff
                                );
                                assert_eq!(decoded[3], 0);
                            }
                            per_face[face as usize] += 1;
                        }
                    }
                }
            }
        }
        assert!(
            per_face.iter().all(|&packed| packed > 0),
            "every face must reach the lane: {per_face:?}"
        );
    }

    /// A mesher that walks the corners along the reversed tangent pair
    /// still packs: the record carries the order in `uv_swap`.
    #[test]
    fn region_quad8b_packs_both_tangent_orders() {
        let mut swapped = 0u32;
        for face in 0..6u32 {
            let plane_axis = QUAD8B_FACE_AXIS[face as usize] as usize;
            let plane = if face & 1 == 1 { 16 } else { 0 };
            let mut base = [0u32; 3];
            base[plane_axis] = plane;
            let (u_axis, v_axis) = quad8b_tangent_axes(face, true);
            if base[u_axis] + 2 > 16 || base[v_axis] + 4 > 16 {
                continue;
            }
            let vertices: [PackedVertex; 4] = std::array::from_fn(|corner| {
                let mut position = base;
                if corner == 1 || corner == 2 {
                    position[u_axis] += 2;
                }
                if corner >= 2 {
                    position[v_axis] += 4;
                }
                PackedVertex {
                    position: position[0] | (position[2] << 5) | ((position[1] * 1024) << 10),
                    state_id: 7,
                    attributes: face
                        | (2 << AO_SHIFT)
                        | (11 << 5)
                        | (13 << 9)
                        | ((corner as u32) << 30),
                    tint: 0,
                }
            });
            let record = try_pack_region_quad8b(&vertices, 0)
                .unwrap_or_else(|| panic!("face {face} reversed tangents must pack"));
            assert_eq!(record.word0 >> 31, 1, "face {face} must record uv_swap");
            for (corner, vertex) in vertices.iter().enumerate() {
                assert_eq!(
                    unpack_region_quad8b_corner(&record, corner)[0],
                    vertex.position
                );
            }
            swapped += 1;
        }
        assert!(swapped >= 4);
    }

    /// Every fact the record cannot carry returns `None` — tint, a
    /// per-corner light gradient, fractional `y`, a 16-bit state id, a
    /// diagonal flip, fluid/tinted flags and a non-axis-aligned quad.
    #[test]
    fn region_quad8b_rejects_unrepresentable_quads() {
        let good = quad(1, [0, 16, 0], (16, 16), [0, 1, 2, 3], (15, 15), 0);
        assert!(try_pack_region_quad8b(&good, 0).is_some());

        let mut tinted = good;
        tinted[2].tint = 0x0011_2233;
        assert_eq!(try_pack_region_quad8b(&tinted, 0), None);

        let mut smooth = good;
        smooth[1].attributes = (smooth[1].attributes & !(0xf << 5)) | (7 << 5);
        assert_eq!(try_pack_region_quad8b(&smooth, 0), None);

        let mut smooth_sky = good;
        smooth_sky[3].attributes = (smooth_sky[3].attributes & !(0xf << 9)) | (2 << 9);
        assert_eq!(try_pack_region_quad8b(&smooth_sky, 0), None);

        // A slab at y = 1/2: `y_fixed` is integral but not a whole block.
        let mut fractional = good;
        for vertex in &mut fractional {
            vertex.position = (vertex.position & !(0x000f_ffff << 10)) | (512 << 10);
        }
        assert_eq!(try_pack_region_quad8b(&fractional, 0), None);

        let mut huge_state = good;
        for vertex in &mut huge_state {
            vertex.state_id = 0x8000;
        }
        assert_eq!(try_pack_region_quad8b(&huge_state, 0), None);

        let mut diagonal = good;
        for vertex in &mut diagonal {
            vertex.attributes |= 1 << 17;
        }
        assert_eq!(try_pack_region_quad8b(&diagonal, 0), None);

        let mut tinted_flags = good;
        for vertex in &mut tinted_flags {
            vertex.attributes |= u32::from(megu_client_mesh::QUAD_TINTED) << 18;
        }
        assert_eq!(try_pack_region_quad8b(&tinted_flags, 0), None);

        // A fluid quad: `layer == 3` and a flow byte in the extent lanes.
        let mut fluid = good;
        for vertex in &mut fluid {
            vertex.attributes = (vertex.attributes & !(0x3 << 13)) | (3 << 13);
        }
        assert_eq!(try_pack_region_quad8b(&fluid, 0), None);

        // Two different faces in one quad is not a planar quad.
        let mut mixed = good;
        mixed[1].attributes = (mixed[1].attributes & !0x7) | 3;
        assert_eq!(try_pack_region_quad8b(&mixed, 0), None);

        // A quad whose corners are not the base + extents rectangle the
        // record reconstructs (a non-planar / mis-ordered quad).
        let mut skewed = good;
        skewed[2].position = skewed[2].position.wrapping_add(1 << 10);
        assert_eq!(try_pack_region_quad8b(&skewed, 0), None);
    }

    /// The rewritten module is valid WGSL with a vertex and a fragment
    /// entry point, and it binds the record array where the arena's bind
    /// group puts it.
    #[test]
    fn quad8b_region_wgsl_validates_with_naga() {
        let base = region_opaque_wgsl(&compact_terrain_wgsl(
            COMPOSITE_TERRAIN_WGSL,
            Some("terrain_vs"),
        ));
        let source = quad8b_region_wgsl(&base, "terrain_vs");
        let module = wgpu::naga::front::wgsl::parse_str(&source)
            .unwrap_or_else(|error| panic!("quad8b WGSL must parse:\n{error}"));
        wgpu::naga::valid::Validator::new(
            wgpu::naga::valid::ValidationFlags::all(),
            wgpu::naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap_or_else(|error| panic!("quad8b WGSL must validate:\n{error}"));
        // The vertex stage declares the storage binding the arena's bind
        // group supplies and no vertex attributes at all. Other storage
        // bindings (atlas rects/states at group 2) belong to the base
        // terrain module and are not the arena's record array.
        let mut storage = false;
        for (_, variable) in module.global_variables.iter() {
            if variable.name.as_deref() == Some("region_quad8b") {
                if let wgpu::naga::AddressSpace::Storage { .. } = variable.space {
                    if let Some(binding) = &variable.binding {
                        assert_eq!((binding.group, binding.binding), (0, 2));
                        storage = true;
                    }
                }
            }
        }
        assert!(storage, "quad8b module must declare the record array");
        let entry = module
            .entry_points
            .iter()
            .find(|entry| entry.name == "terrain_vs")
            .expect("terrain_vs entry point");
        assert_eq!(entry.stage, wgpu::naga::ShaderStage::Vertex);
        assert!(
            entry
                .function
                .arguments
                .iter()
                .all(|argument| argument.binding.is_some()),
            "the pulled entry point consumes builtins only, never vertex attributes"
        );
    }

    /// The stats arithmetic prices the lane against the 12-byte stream.
    #[test]
    fn quad8b_stats_price_the_lane() {
        let mut stats = Quad8bArenaStats::default();
        stats.absorb(96, 4);
        assert_eq!(stats.quad8b_quads, 96);
        assert_eq!(stats.overflow_quads, 4);
        assert_eq!(stats.quad8b_bytes, 96 * 8);
        assert_eq!(stats.legacy_equivalent_bytes, 100 * 48);
        assert_eq!(stats.bytes_saved, 100 * 48 - 96 * 8 - 4 * 48);
    }
}

/// Draws the region-arena lane emitted: `draws` counts every merged
/// `draw_indexed` (index lane) and `draw` (8-byte lane) call, `sections`
/// the sections whose records were emitted and `regions` the regions that
/// drew anything.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::renderer) struct RegionLaneCounts {
    pub(in crate::renderer) skipped_buckets: u64,
    pub(in crate::renderer) draws: u64,
    pub(in crate::renderer) sections: usize,
    pub(in crate::renderer) regions: usize,
}

/// One merged draw run: both lanes of the same (region, bucket) span.
#[derive(Clone, Copy)]
struct RegionLaneRun {
    start: u32,
    end: u32,
    quad8b_start: u32,
    quad8b_end: u32,
    fade_bits: u32,
}

impl GpuRenderer {
    /// Record every region arena's opaque lane: the arena's committed
    /// direction-bucket records, culled per section by the frame's cull set
    /// and facing mask, merged into runs that share one fade value, and
    /// drawn through whichever lane holds them.
    ///
    /// Both lanes draw the *same* run and the same draw uniform: the bucket
    /// record carries the index span (`draw_indexed` through the shared quad
    /// index buffer) and the record span six vertices per record with no
    /// index buffer bound at all. Culling and the fade merge therefore stay
    /// one decision per (section, bucket) — a quad cannot be culled on one
    /// lane and drawn on the other.
    ///
    /// Front-to-back region order is the existing early-Z contract: the
    /// nearest region rasterizes first so the hardware rejects occluded far
    /// terrain before it shades.
    pub(in crate::renderer) fn record_region_arena_lane<'a>(
        &'a self,
        pass: &mut impl wgpu::util::RenderEncoder<'a>,
        target: &ComposedWorldTarget<'_>,
        frame_scratch: &mut ComposedDrawScratch,
        opaque_pipeline: &'a wgpu::RenderPipeline,
    ) -> RegionLaneCounts {
        let gpu = &self.composite;
        let shadow = self.active_shadow_gpu();
        let region_pipeline =
            shadow.map_or(&gpu.terrain_region_pipeline, |s| &s.terrain_region_color);
        let quad8b_pipeline = shadow.map_or(&gpu.quad8b_region_pipeline, |s| &s.quad8b_color);
        let draw_bg = &gpu.draw_bg;
        let scratch = &mut frame_scratch.draws;
        let region_arenas = &self.region_arenas;
        let shared_index = &self.shared_quad_index_buffer;
        let culled_sections = &self.cull_result;
        let camera_position = target.camera_position;
        let render_meta = &self.section_render_meta;
        let chunk_fades = target.chunk_fades;
        let view_proj = &target.view_proj;
        let lights = &self.frame_packed_lights;
        let mut counts = RegionLaneCounts::default();
        if region_arenas.is_empty() {
            return counts;
        }
        pass.set_pipeline(region_pipeline);
        pass.set_index_buffer(shared_index.slice(..), wgpu::IndexFormat::Uint32);
        order_regions(
            &mut frame_scratch.region_order,
            region_arenas.keys().copied(),
            camera_position,
        );
        let mut slot = |model: Mat4, fade: f32, alpha: f32, light_mask: u64| -> u32 {
            let index = scratch.len();
            scratch.push(CompositeDrawUniforms {
                mvp: mat4_mul(view_proj, &model),
                model,
                params: [fade, alpha, 0.0, 0.0],
                params2: [
                    f32::from_bits(light_mask as u32),
                    f32::from_bits((light_mask >> 32) as u32),
                    0.0,
                    0.0,
                ],
                clip_keep: PORTAL_CLIP_DISABLED,
                _stride_pad: [0.0; 20],
            });
            index as u32 * DRAW_UNIFORM_STRIDE
        };
        for &(_, origin) in &frame_scratch.region_order {
            let arena = &region_arenas[&origin];
            if arena.draw_empty() {
                continue;
            }
            let (region_min, region_max) = region_world_aabb(origin);
            let region_mask = draw_light_mask(region_min, region_max, lights);
            let mut bound = false;
            // Pipeline the last flush selected, so a lane switch costs one
            // `set_pipeline` per (region, run change) instead of per run.
            let mut quad8b_bound = false;
            for (bucket, records) in arena.bucket_records.iter().enumerate() {
                let mut run: Option<RegionLaneRun> = None;
                for record in records {
                    let coord = &record.coord;
                    let culled = culled_sections.contains(coord);
                    let kept = !culled
                        && section_draw_mask(
                            *coord,
                            camera_position,
                            section_protrusion(render_meta, *coord),
                        ) >> bucket
                            & 1
                            != 0;
                    if !kept {
                        if !culled {
                            counts.skipped_buckets += 1;
                        }
                        if let Some(run) = run.take() {
                            self.flush_region_lane(
                                pass,
                                &mut slot,
                                draw_bg,
                                region_pipeline,
                                quad8b_pipeline,
                                &mut quad8b_bound,
                                region_mask,
                                run,
                                &mut counts,
                            );
                        }
                        continue;
                    }
                    if !bound {
                        pass.set_bind_group(0, Some(&arena.bind_group), &[]);
                        pass.set_vertex_buffer(0, Some(arena.vertex_buffer.slice(..)));
                        bound = true;
                    }
                    let fade = chunk_fades.fade_alpha(coord.0, coord.2);
                    match run {
                        Some(current)
                            if current.end == record.start
                                && current.quad8b_end == record.quad8b_start
                                && current.fade_bits == fade.to_bits() =>
                        {
                            run = Some(RegionLaneRun {
                                end: record.end,
                                quad8b_end: record.quad8b_end,
                                ..current
                            });
                        }
                        _ => {
                            if let Some(run) = run.take() {
                                self.flush_region_lane(
                                    pass,
                                    &mut slot,
                                    draw_bg,
                                    region_pipeline,
                                    quad8b_pipeline,
                                    &mut quad8b_bound,
                                    region_mask,
                                    run,
                                    &mut counts,
                                );
                            }
                            run = Some(RegionLaneRun {
                                start: record.start,
                                end: record.end,
                                quad8b_start: record.quad8b_start,
                                quad8b_end: record.quad8b_end,
                                fade_bits: fade.to_bits(),
                            });
                        }
                    }
                }
                if let Some(run) = run.take() {
                    self.flush_region_lane(
                        pass,
                        &mut slot,
                        draw_bg,
                        region_pipeline,
                        quad8b_pipeline,
                        &mut quad8b_bound,
                        region_mask,
                        run,
                        &mut counts,
                    );
                }
            }
            counts.sections += emitted_section_count(
                &arena.bucket_records,
                culled_sections,
                camera_position,
                render_meta,
                &mut frame_scratch.arena_emitted,
            );
            counts.regions += usize::from(bound);
        }
        // Restore the per-section pipeline for the fallback path.
        pass.set_pipeline(opaque_pipeline);
        counts
    }

    /// Emit one merged run on both lanes.
    #[allow(clippy::too_many_arguments)]
    fn flush_region_lane<'a>(
        &'a self,
        pass: &mut impl wgpu::util::RenderEncoder<'a>,
        slot: &mut impl FnMut(Mat4, f32, f32, u64) -> u32,
        draw_bg: &'a wgpu::BindGroup,
        region_pipeline: &'a wgpu::RenderPipeline,
        quad8b_pipeline: &'a wgpu::RenderPipeline,
        quad8b_bound: &mut bool,
        region_mask: u64,
        run: RegionLaneRun,
        counts: &mut RegionLaneCounts,
    ) {
        let offset = slot(
            COMPOSITE_IDENTITY,
            f32::from_bits(run.fade_bits),
            1.0,
            region_mask,
        );
        pass.set_bind_group(1, Some(draw_bg), &[offset]);
        if run.end > run.start {
            if *quad8b_bound {
                pass.set_pipeline(region_pipeline);
                *quad8b_bound = false;
            }
            pass.draw_indexed(run.start..run.end, 0, 0..1);
            counts.draws += 1;
        }
        if run.quad8b_end > run.quad8b_start {
            if !*quad8b_bound {
                pass.set_pipeline(quad8b_pipeline);
                *quad8b_bound = true;
            }
            // Vertex-pulled lane: no vertex buffer, no index buffer,
            // six vertices per record.
            pass.draw(run.quad8b_start..run.quad8b_end, 0..1);
            counts.draws += 1;
        }
    }

    /// Residency of the 8-byte lane across every region arena: how many
    /// quads the record carries, how many stayed on the 12-byte overflow
    /// stream, and the bytes that split saves against the stream the index
    /// lane would have needed for the packed quads.
    ///
    /// `overflow_quads` is the lane's adoption signal, never a correctness
    /// one — every overflow quad is drawn by the index lane, so a low
    /// adoption rate costs memory, not pixels.
    pub fn quad8b_arena_stats(&self) -> Quad8bArenaStats {
        let mut stats = Quad8bArenaStats::default();
        for arena in self.region_arenas.values() {
            let (quad8b_quads, overflow_quads) = arena.quad8b_totals();
            stats.absorb(quad8b_quads, overflow_quads);
        }
        stats
    }
}
