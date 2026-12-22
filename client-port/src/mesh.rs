// SPDX-License-Identifier: LGPL-3.0-or-later

use std::cell::RefCell;
use std::sync::OnceLock;

use crate::ambient_occlusion::{
    ao_enabled, face_corners, face_samples, is_full_cube, quad_shape, quantize_brightness,
    shape_blend, AoCell, AO_LEVEL_CLOSED, AO_LEVEL_OPEN,
};
use crate::dir_basis::DIR_BASIS;
use crate::model_baker::BakedModelQuad;
use crate::section::{
    Block, BlockShape, Direction, Light, MissingNeighbor, PaletteIndices, Sample, SectionBlocks,
    SectionView, ALL_FACES, CUTOUT, EDGE, FACE_CELLS, FLUID_TINTED, LIGHT_BYTES, NO_FLUID, OPAQUE,
    SAME_STATE_CULL, SECTION_CELLS, SOLID, TINTED, TRANSLUCENT, WATERLOGGED,
};
use crate::vanilla_block_models::BakedBlockStateCache;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    Opaque = 0,
    Cutout = 1,
    Translucent = 2,
    Fluid = 3,
}

pub const QUAD_TINTED: u8 = 1 << 0;
pub const QUAD_FALLING: u8 = 1 << 1;

/// Section-local vertices in outward counterclockwise order.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quad {
    pub positions: [[f32; 3]; 4],
    pub state_id: u32,
    pub tint: u32,
    pub flow: [f32; 2],
    pub ao: [u8; 4],
    pub block_light: [u8; 4],
    pub sky_light: [u8; 4],
    pub face_light: Light,
    pub direction: Direction,
    pub layer: Layer,
    pub diagonal: u8,
    pub fluid_kind: u8,
    pub flags: u8,
    pub(crate) reserved: u8,
}

impl Quad {
    pub(crate) fn lies_in_face_plane(&self) -> bool {
        let axis = self.direction.axis();
        let plane = self.positions[0][axis];
        self.positions.iter().all(|p| p[axis] == plane)
    }

    /// True when the terrain vertex layout would lose geometry or use a
    /// cardinal face normal for a non-cardinal solid face.
    ///
    /// This is the one owner of "the renderer cannot draw this quad from the
    /// packed stream": the packed 16-byte vertex carries a full `u32` state id,
    /// but every consumer uploads through the 12-byte compact stream, which
    /// truncates ids past [`COMPACT_VERTEX_MAX_STATE_ID`] to four zeroed
    /// invisible vertices. A dynamic mod state at `>= 1_000_000` therefore has
    /// to ride the unpacked stream even when its geometry is a plain cube, and
    /// it has to do so on *every* lane — the worker lane used to pack it while
    /// the synchronous world lane shipped it unpacked.
    ///
    /// [`COMPACT_VERTEX_MAX_STATE_ID`]: crate::COMPACT_VERTEX_MAX_STATE_ID
    pub fn needs_unpacked_terrain(&self) -> bool {
        if self.state_id > crate::COMPACT_VERTEX_MAX_STATE_ID {
            return true;
        }
        if !crate::packed::is_packable(self) {
            return true;
        }
        if self.layer == Layer::Fluid {
            // The packed fluid path already supports sloped faces.
            return false;
        }
        let (u, v) = self.direction.tangents();
        let [a, b, c, d] = self.positions;
        !self.lies_in_face_plane() || a[u] != d[u] || b[u] != c[u] || a[v] != b[v] || c[v] != d[v]
    }

    pub fn indices(&self) -> [u8; 6] {
        if self.diagonal == 0 {
            [0, 1, 2, 0, 2, 3]
        } else {
            [0, 1, 3, 1, 2, 3]
        }
    }
}

pub(crate) const PAD_EDGE: usize = EDGE + 2;
pub(crate) const PAD_SLICE: usize = PAD_EDGE * PAD_EDGE;
pub(crate) const PAD_CELLS: usize = PAD_EDGE * PAD_SLICE;

/// `fluid` pad bit 7: the cell's block is `isSolid()` (see [`SOLID`]), so
/// `LiquidBlockRenderer.addWeightedHeight` skips it rather than folding in a
/// zero-height weight. Set for a dry solid block and for a solid block that
/// still holds a fluid (a waterlogged stair), because Vanilla consults
/// `isSolid()` for *every* neighbour that is not the same fluid. Bits 0..1 hold
/// the fluid kind and bits 2..5 its amount, so the flag needs its own bit.
pub(crate) const FLUID_PAD_SOLID: u8 = 1 << 7;

const CUBE_BIT: u8 = 1 << 7;
const CUBE_FLAGS: u8 = OPAQUE | CUTOUT | TRANSLUCENT;

const CORNERS: [(i32, i32); 4] = [(0, 0), (1, 0), (1, 1), (0, 1)];

/// The shared-edge merge rule for the u axis: merging along u requires the
/// corner shading constant along u.
#[inline(always)]
fn shade_can_merge_u(s: u64) -> bool {
    ((s ^ (s >> 12)) & 0x0000_000f_ff00_0fff) == 0
}

/// The shared-edge merge rule for the v axis.
#[inline(always)]
fn shade_can_merge_v(s: u64) -> bool {
    (s & 0xfff) == ((s >> 36) & 0xfff) && ((s >> 12) & 0xfff) == ((s >> 24) & 0xfff)
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct PackedFace {
    material: u64,
    shading: u64,
}

impl PackedFace {
    #[inline(always)]
    fn new(state_id: u32, tint: u32, layer: Layer, flags: u8, shade_bits: u64) -> Self {
        Self {
            material: u64::from(state_id) | (u64::from(tint) << 32),
            shading: shade_bits | (u64::from(layer as u8) << 56) | (u64::from(flags) << 58),
        }
    }

    #[inline(always)]
    fn can_merge_u(self) -> bool {
        shade_can_merge_u(self.shading)
    }

    #[inline(always)]
    fn can_merge_v(self) -> bool {
        shade_can_merge_v(self.shading)
    }

    #[inline(always)]
    fn quad(self, direction: Direction, positions: [[f32; 3]; 4]) -> Quad {
        let s = self.shading;
        let f = shade_fields(s);
        let layer = match (s >> 56) & 3 {
            0 => Layer::Opaque,
            1 => Layer::Cutout,
            _ => Layer::Translucent,
        };
        Quad {
            positions,
            direction,
            state_id: self.material as u32,
            tint: (self.material >> 32) as u32,
            flow: [0.0; 2],
            ao: f.ao,
            block_light: f.block_light,
            sky_light: f.sky_light,
            face_light: f.face_light,
            layer,
            diagonal: f.diagonal,
            fluid_kind: NO_FLUID,
            flags: ((s >> 58) & 3) as u8,
            reserved: 0,
        }
    }
}

/// Merge payload for one flat (uniform corner height) fluid `+Y`/`-Y` face:
/// everything a merged quad reuses verbatim — the block material, tint,
/// flags, kind, the shared corner height and flow vector, and the full
/// four-corner shade word. Two faces merge only when every field is equal,
/// so a merged quad emits exactly the union of the per-cell faces it
/// replaces.
#[derive(Clone, Copy, PartialEq)]
struct FlatFluidFace {
    state_id: u32,
    tint: u32,
    shade: u64,
    height: f32,
    flow: [f32; 2],
    kind: u8,
    flags: u8,
}

impl FlatFluidFace {
    #[inline(always)]
    fn can_merge_u(self) -> bool {
        shade_can_merge_u(self.shade)
    }

    #[inline(always)]
    fn can_merge_v(self) -> bool {
        shade_can_merge_v(self.shade)
    }

    #[inline(always)]
    fn quad(self, direction: Direction, positions: [[f32; 3]; 4]) -> Quad {
        let s = self.shade;
        let f = shade_fields(s);
        Quad {
            positions,
            direction,
            state_id: self.state_id,
            tint: self.tint,
            flow: self.flow,
            ao: f.ao,
            block_light: f.block_light,
            sky_light: f.sky_light,
            face_light: f.face_light,
            layer: Layer::Fluid,
            diagonal: f.diagonal,
            fluid_kind: self.kind,
            flags: self.flags,
            reserved: 0,
        }
    }
}

/// Per-corner fields decoded from a packed `shade_fast` word: the four 2-bit
/// AO values, the four corner light bytes split into block/sky nibbles, the
/// shared face light, and the quad diagonal flag.
#[derive(Clone, Copy)]
struct ShadeFields {
    ao: [u8; 4],
    block_light: [u8; 4],
    sky_light: [u8; 4],
    face_light: Light,
    diagonal: u8,
}

#[inline(always)]
fn shade_fields(s: u64) -> ShadeFields {
    // Bits 8-10 of each 12-bit corner field carry the five-level corner (see
    // [`shade_fast`]); [`ao_slot`] is the one place it maps onto the four-slot
    // `AO_SHADE` wire.
    let ao0 = ao_slot(((s >> 8) & 7) as u8);
    let ao1 = ao_slot(((s >> 20) & 7) as u8);
    let ao2 = ao_slot(((s >> 32) & 7) as u8);
    let ao3 = ao_slot(((s >> 44) & 7) as u8);
    let l0 = (s & 0xff) as u8;
    let l1 = ((s >> 12) & 0xff) as u8;
    let l2 = ((s >> 24) & 0xff) as u8;
    let l3 = ((s >> 36) & 0xff) as u8;
    ShadeFields {
        ao: [ao0, ao1, ao2, ao3],
        block_light: [l0 & 15, l1 & 15, l2 & 15, l3 & 15],
        sky_light: [l0 >> 4, l1 >> 4, l2 >> 4, l3 >> 4],
        face_light: Light(((s >> 48) & 0xff) as u8),
        diagonal: u8::from(ao0 + ao2 > ao1 + ao3),
    }
}

pub(crate) trait QuadSink {
    fn push(&mut self, quad: Quad);
}

impl QuadSink for Vec<Quad> {
    #[inline(always)]
    fn push(&mut self, quad: Quad) {
        Vec::push(self, quad);
    }
}

pub(crate) struct CountSink(pub usize);

impl QuadSink for CountSink {
    #[inline(always)]
    fn push(&mut self, _quad: Quad) {
        self.0 += 1;
    }
}

pub(crate) trait BorderStates {
    fn border_state_id(&self, direction: Direction, x: usize, y: usize, z: usize) -> u32;
}

struct SectionViewBorders<'a>(&'a SectionView<'a>);

impl BorderStates for SectionViewBorders<'_> {
    #[inline(always)]
    fn border_state_id(&self, direction: Direction, x: usize, y: usize, z: usize) -> u32 {
        match self.0.borders[direction as usize] {
            Some(border) => border[direction.border_index([x, y, z])].block.state_id,
            None => 0,
        }
    }
}

pub(crate) struct MesherScratch {
    pub(crate) occ: Box<[u8; PAD_CELLS]>,
    pub(crate) light: Box<[u8; PAD_CELLS]>,
    pub(crate) fluid: Box<[u8; PAD_CELLS]>,
    /// The three `AmbientOcclusionFace` predicates of every padded cell, packed
    /// as [`AO_FLAG_COLLISION_FULL`] and friends. Filled in the same passes that
    /// fill `occ` and `light`, so a consumer reads one byte per cell instead of
    /// re-deriving the predicates from a `Block`.
    ao_flags: Box<[u8; PAD_CELLS]>,
    /// Occupancy byte of the section's declared missing-neighbour cell. The AO
    /// gate reads one plane beyond the pad's single halo, so that plane answers
    /// with this sample — the same policy every other out-of-pad read uses.
    pub(crate) occ_missing: u8,
    cube_rows: [u16; FACE_CELLS],
    fluid_rows: [u16; FACE_CELLS],
    occ_rows: [[u16; FACE_CELLS]; 6],
    face_mask: [PackedFace; FACE_CELLS],
    pub(crate) quads: Vec<Quad>,
    pub(crate) sort_buf: Vec<(f64, u32)>,
    /// Per-palette-entry derivation for [`load_interior_palette`]: the cell's
    /// [`CellClass`] and its [`encode_fluid`] byte, so a compact section
    /// classifies each palette entry once instead of once per cell and needs
    /// no heap allocation of its own.
    palette_classes: Vec<PaletteCellClass>,
}

/// One palette entry's fully derived interior-cell facts — the pair
/// [`load_interior_palette`] looks up per cell.
#[derive(Clone, Copy)]
struct PaletteCellClass {
    class: CellClass,
    fluid: u8,
}

impl MesherScratch {
    fn new() -> Self {
        Self {
            occ: Box::new([0; PAD_CELLS]),
            light: Box::new([0; PAD_CELLS]),
            fluid: Box::new([0; PAD_CELLS]),
            ao_flags: Box::new([0; PAD_CELLS]),
            occ_missing: 0,
            cube_rows: [0; FACE_CELLS],
            fluid_rows: [0; FACE_CELLS],
            occ_rows: [[0; FACE_CELLS]; 6],
            face_mask: [PackedFace::default(); FACE_CELLS],
            quads: Vec::new(),
            sort_buf: Vec::new(),
            palette_classes: Vec::new(),
        }
    }
}

thread_local! {
    static SCRATCH: RefCell<MesherScratch> = RefCell::new(MesherScratch::new());
}

pub(crate) fn with_scratch<R>(f: impl FnOnce(&mut MesherScratch) -> R) -> R {
    SCRATCH.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            f(&mut guard)
        } else {
            let mut fallback = MesherScratch::new();
            f(&mut fallback)
        }
    })
}

#[inline(always)]
pub(crate) const fn pad_index(px: usize, py: usize, pz: usize) -> usize {
    py * PAD_SLICE + pz * PAD_EDGE + px
}

#[inline(always)]
pub(crate) fn encode_occ(block: Block) -> u8 {
    let is_cube = block.shape() == BlockShape::Cube;
    let occ = if is_cube && block.flags & OPAQUE != 0 {
        block.occlusion & ALL_FACES
    } else {
        0
    };
    let cube = if is_cube && block.flags & CUBE_FLAGS != 0 {
        CUBE_BIT
    } else {
        0
    };
    occ | (block.flags & SAME_STATE_CULL) | cube
}

/// `BlockStateBase.isCollisionShapeFullBlock` for one padded cell: the
/// brightness term of `AmbientOcclusionFace.calculate` reads it.
const AO_FLAG_COLLISION_FULL: u8 = 1 << 0;
/// `BlockStateBase.isViewBlocking` for one padded cell.
const AO_FLAG_VIEW_BLOCKING: u8 = 1 << 1;
/// `BlockStateBase.getLightBlock() != 0` for one padded cell.
const AO_FLAG_LIGHT_BLOCKING: u8 = 1 << 2;

/// The two `AmbientOcclusionFace` predicates [`crate::ambient_occlusion::gate_open`]
/// joins, from a cell that is already classified.
///
/// `light_block` and `view_blocking` move together today: [`encode_occ`] zeroes
/// the per-face mask unless the cell is an opaque cube, so
/// `light_block_of(occ) != 0` holds exactly when `view_blocking_of(occ)` does
/// (see both functions). They stay separate bits because they are separate
/// predicates in vanilla, and because the packed byte is the one place a
/// future divergence would have to land.
#[inline(always)]
const fn ao_flags_of(collision_full: bool, view_blocking: bool) -> u8 {
    let mut flags = 0;
    if collision_full {
        flags |= AO_FLAG_COLLISION_FULL;
    }
    if view_blocking {
        flags |= AO_FLAG_VIEW_BLOCKING | AO_FLAG_LIGHT_BLOCKING;
    }
    flags
}

/// The AO classification of one block, through the same predicates
/// `baked_face_lighting` used to ask of every sample directly.
#[inline(always)]
fn classify_ao(block: Block) -> u8 {
    ao_flags_of(is_full_cube(block), view_blocking_of(encode_occ(block)))
}

/// The AO classification of the declared missing-neighbour cell, from the same
/// encoded occupancy byte [`missing_encoded`] produces for it.
///
/// The missing policy has exactly two shapes — air and an opaque full cube —
/// and [`classify_ao`] of those two blocks is what this reads back out of the
/// byte they encode to, so the shell fill does not need a second copy of the
/// policy. `missing_ao_flags_agree_with_the_direct_predicates` pins that.
#[inline(always)]
const fn ao_flags_of_missing(miss_occ: u8) -> u8 {
    if miss_occ & ALL_FACES == ALL_FACES {
        AO_FLAG_COLLISION_FULL | AO_FLAG_VIEW_BLOCKING | AO_FLAG_LIGHT_BLOCKING
    } else {
        0
    }
}

/// One `AmbientOcclusionFace` sample from a pre-classified padded cell.
#[inline(always)]
fn ao_cell(light: u8, flags: u8) -> AoCell {
    AoCell {
        light: Light(light),
        collision_full: flags & AO_FLAG_COLLISION_FULL != 0,
        view_blocking: flags & AO_FLAG_VIEW_BLOCKING != 0,
        light_block: if flags & AO_FLAG_LIGHT_BLOCKING != 0 {
            15
        } else {
            0
        },
    }
}

#[inline(always)]
pub(crate) fn encode_fluid(block: Block) -> u8 {
    // `isSolid()` rides its own bit either way: a fluid cell can still be a
    // solid block (a waterlogged stair), and Vanilla consults `isSolid()` for
    // every neighbour that is not the same fluid.
    let solid = if is_solid_block(block) {
        FLUID_PAD_SOLID
    } else {
        0
    };
    let kind = block.fluid();
    if kind == NO_FLUID {
        return solid;
    }
    let level = fluid_level(block);
    let amount = if level < 8 { 8 - level } else { 8 };
    kind | (amount << 2) | solid
}

/// Vanilla `isSolid()` for a non-fluid neighbour: the explicit [`SOLID`] bit
/// from the loaded shape bounds, plus the always-solid full opaque cube so
/// producers that predate the bit keep their faces correct.
#[inline(always)]
fn is_solid_block(block: Block) -> bool {
    block.occlusion & SOLID != 0
        || (block.flags & OPAQUE != 0
            && block.shape() == BlockShape::Cube
            && block.occlusion & ALL_FACES == ALL_FACES)
}

/// Encoded `(occ, light, fluid)` triple for a cell with no block behind it: air
/// is empty light-less space, opaque is a full cube that is also `isSolid()`.
#[inline(always)]
pub(crate) fn missing_encoded(missing: MissingNeighbor) -> (u8, u8, u8) {
    match missing {
        MissingNeighbor::Air => (0, 0xf0, 0),
        MissingNeighbor::Opaque => (ALL_FACES | CUBE_BIT, 0x00, FLUID_PAD_SOLID),
    }
}

/// Spreads the four low bytes of `x` to byte positions 0, 2, 4, 6 of a `u64`,
/// zeroing the gaps: the byte-wise interleave step of [`unpack_light_row`].
#[inline(always)]
fn spread_bytes4(x: u32) -> u64 {
    let x = (u64::from(x) | (u64::from(x) << 16)) & 0x0000_ffff_0000_ffff;
    (x | (x << 8)) & 0x00ff_00ff_00ff_00ff
}

/// Resolved once: the adaptive kernel's tier/LUT choice is fixed per host.
fn light_merge_strategy() -> &'static megu_core::hw_adaptive_engine::ComputeStrategy {
    static STRATEGY: OnceLock<megu_core::hw_adaptive_engine::ComputeStrategy> = OnceLock::new();
    STRATEGY.get_or_init(|| {
        megu_core::hw_adaptive_engine::select_compute_strategy(
            &megu_core::hw_adaptive_engine::detect_host_hardware_caps(),
        )
    })
}

/// Nibble-unpack every interior row of `scratch.light`. The kernel's
/// per-nibble max packs each cell's `max(block, sky)` light: a zero merged
/// byte proves both cells it covers are fully dark, so fully dark rows skip
/// their unpack and zero-fill directly.
fn fill_light_rows(
    block_light: &[u8; LIGHT_BYTES],
    sky_light: &[u8; LIGHT_BYTES],
    scratch: &mut MesherScratch,
) {
    let merged = megu_core::hw_adaptive_engine::max_nibble_arrays_adaptive(
        block_light,
        sky_light,
        light_merge_strategy(),
    );
    for y in 0..EDGE {
        let pad_y = (y + 1) * PAD_SLICE;
        let light_y = y * (FACE_CELLS / 2);
        for z in 0..EDGE {
            let pad_base = pad_y + (z + 1) * PAD_EDGE + 1;
            let src = light_y + z * (EDGE / 2);
            if merged[src..src + EDGE / 2].iter().all(|&b| b == 0) {
                scratch.light[pad_base..pad_base + EDGE].fill(0);
            } else {
                unpack_light_row(
                    block_light,
                    sky_light,
                    src,
                    &mut scratch.light[pad_base..pad_base + EDGE],
                );
            }
        }
    }
}

#[inline(always)]
fn load_u64_le(bytes: Option<&[u8]>, fallback: u64) -> u64 {
    let bytes: Option<[u8; 8]> = bytes
        .and_then(|bytes| bytes.get(..8))
        .and_then(|prefix| prefix.try_into().ok());
    match bytes {
        Some(bytes) => u64::from_le_bytes(bytes),
        None => fallback,
    }
}

#[inline(always)]
pub(crate) fn unpack_light_row(
    block_light: &[u8; LIGHT_BYTES],
    sky_light: &[u8; LIGHT_BYTES],
    src_byte_offset: usize,
    dst: &mut [u8],
) {
    // Nibble-zip two packed light bytes into one combined light byte per cell:
    // `out[2k] = lo(bl[k]) | lo(sl[k]) << 4`, `out[2k+1] = hi(bl[k]) | hi(sl[k])`.
    // A `u64` load plus two masked shifts produces all eight bytes of each
    // parity at once; `spread_bytes4` interleaves them into the 16 output cells.
    if dst.len() < 16 {
        dst.fill(0);
        return;
    }
    let bl = load_u64_le(block_light.get(src_byte_offset..), 0);
    let sl = load_u64_le(sky_light.get(src_byte_offset..), 0);
    if (bl | sl) == 0 {
        dst[..16].fill(0);
        return;
    }
    let lo = (bl & 0x0f0f_0f0f_0f0f_0f0f) | ((sl & 0x0f0f_0f0f_0f0f_0f0f) << 4);
    let hi = ((bl >> 4) & 0x0f0f_0f0f_0f0f_0f0f) | (sl & 0xf0f0_f0f0_f0f0_f0f0);
    let out_lo = spread_bytes4(lo as u32) | (spread_bytes4(hi as u32) << 8);
    let out_hi = spread_bytes4((lo >> 32) as u32) | (spread_bytes4((hi >> 32) as u32) << 8);
    dst[..8].copy_from_slice(&out_lo.to_le_bytes());
    dst[8..16].copy_from_slice(&out_hi.to_le_bytes());
}

#[inline(always)]
pub(crate) fn transpose_16x16(src: [u16; 16]) -> [u16; 16] {
    #[inline(always)]
    fn pack4(a: u16, b: u16, c: u16, d: u16) -> u64 {
        u64::from(a) | (u64::from(b) << 16) | (u64::from(c) << 32) | (u64::from(d) << 48)
    }

    #[inline(always)]
    fn transpose_4x4_in_u64(mut w: u64) -> u64 {
        let t = ((w >> 15) ^ w) & 0x0000_aaaa_0000_aaaa;
        w = w ^ t ^ (t << 15);
        let t = ((w >> 30) ^ w) & 0x0000_0000_cccc_cccc;
        w ^ t ^ (t << 30)
    }

    let mut w0 = transpose_4x4_in_u64(pack4(src[0], src[1], src[2], src[3]));
    let mut w1 = transpose_4x4_in_u64(pack4(src[4], src[5], src[6], src[7]));
    let mut w2 = transpose_4x4_in_u64(pack4(src[8], src[9], src[10], src[11]));
    let mut w3 = transpose_4x4_in_u64(pack4(src[12], src[13], src[14], src[15]));

    let t = ((w1 << 4) ^ w0) & 0xf0f0_f0f0_f0f0_f0f0;
    w0 ^= t;
    w1 ^= t >> 4;
    let t = ((w3 << 4) ^ w2) & 0xf0f0_f0f0_f0f0_f0f0;
    w2 ^= t;
    w3 ^= t >> 4;

    let t = ((w2 << 8) ^ w0) & 0xff00_ff00_ff00_ff00;
    w0 ^= t;
    w2 ^= t >> 8;
    let t = ((w3 << 8) ^ w1) & 0xff00_ff00_ff00_ff00;
    w1 ^= t;
    w3 ^= t >> 8;

    [
        w0 as u16,
        (w0 >> 16) as u16,
        (w0 >> 32) as u16,
        (w0 >> 48) as u16,
        w1 as u16,
        (w1 >> 16) as u16,
        (w1 >> 32) as u16,
        (w1 >> 48) as u16,
        w2 as u16,
        (w2 >> 16) as u16,
        (w2 >> 32) as u16,
        (w2 >> 48) as u16,
        w3 as u16,
        (w3 >> 16) as u16,
        (w3 >> 32) as u16,
        (w3 >> 48) as u16,
    ]
}

// ---------------------------------------------------------------------------
// Circuit-level binary face extraction
// ---------------------------------------------------------------------------
//
// Face culling runs on 64-bit occupancy bitboards. Each `u64` packs four
// consecutive 16-block strips (one `u16` lane each), so bit `16*k + x` of a
// word is bit `x` of strip `k`. With the per-strip masks laid out this way a
// single `solid & !(solid >> 1)`-style expression culls 64 voxels — four whole
// strips — per instruction instead of one strip at a time:
//
// * Axis-crossing neighbours (the ±Y and ±Z directions, where the occluding
//   cell lives in the adjacent strip) reduce to `cube4 & !occ4`: one AND-NOT
//   per four strips.
// * In-strip neighbours (±X, where the occluding cell is the previous/next
//   bit in the same lane) use `cube4 & !((occ4 << 1) & LANES_HIGH | border4)`
//   and `cube4 & !((occ4 >> 1) & LANES_LOW | border4)`: the lane masks stop
//   bits leaking across strip boundaries, and `border4` carries the one-block
//   neighbour border (the far section's occlusion) folded into the same word.
//
// The extracted masks are identical to a per-strip `u16` evaluation, bit for
// bit, so the greedy merge below sees exactly the same visible faces.

/// Keeps every bit of each 16-bit lane except bit 0: used after `<< 1` so the
/// top bit of strip `k` cannot leak into strip `k + 1`.
const LANES_HIGH: u64 = 0xfffe_fffe_fffe_fffe;
/// Keeps every bit of each 16-bit lane except bit 15: used after `>> 1` so the
/// bottom bit of strip `k + 1` cannot leak into strip `k`.
const LANES_LOW: u64 = 0x7fff_7fff_7fff_7fff;

/// Packs four consecutive `u16` strip masks into one `u64` bitboard.
#[inline(always)]
fn pack_strips4(rows: &[u16], base: usize) -> u64 {
    u64::from(rows[base])
        | (u64::from(rows[base + 1]) << 16)
        | (u64::from(rows[base + 2]) << 32)
        | (u64::from(rows[base + 3]) << 48)
}

/// [`pack_strips4`] for strips `EDGE` apart: lanes land on `rows[base]`,
/// `rows[base + EDGE]`, `rows[base + 2*EDGE]`, `rows[base + 3*EDGE]`.
#[inline(always)]
fn pack_strips4_step(rows: &[u16], base: usize) -> u64 {
    u64::from(rows[base])
        | (u64::from(rows[base + EDGE]) << 16)
        | (u64::from(rows[base + 2 * EDGE]) << 32)
        | (u64::from(rows[base + 3 * EDGE]) << 48)
}

/// Writes a packed `u64` bitboard back as four `u16` strip masks.
#[inline(always)]
fn store_strips4(dst: &mut [u16], base: usize, word: u64) {
    dst[base] = word as u16;
    dst[base + 1] = (word >> 16) as u16;
    dst[base + 2] = (word >> 32) as u16;
    dst[base + 3] = (word >> 48) as u16;
}

/// ORs the four lanes of a packed `u64` bitboard into a single `u16`.
#[inline(always)]
fn fold_strips4(word: u64) -> u16 {
    (word | (word >> 16) | (word >> 32) | (word >> 48)) as u16
}

/// Byte-wise single-bit test packed to a `u16`: bit `i` of the result is set
/// when `bytes[i]` has the single-bit value `bit` set. Isolates the tested
/// bit per byte, then gathers the eight flag bytes into the top byte with one
/// multiply — the portable `pmovmskb` for a whole border row in ~10 ops.
#[inline(always)]
fn bitmask16(bytes: &[u8], bit: u8) -> u16 {
    debug_assert!(bit.is_power_of_two());
    let lo = load_u64_le(bytes.get(..8), u64::MAX);
    let hi = load_u64_le(bytes.get(8..16), u64::MAX);
    let shift = bit.trailing_zeros();
    let gather = |w: u64| -> u64 {
        ((w >> shift) & 0x0101_0101_0101_0101).wrapping_mul(0x0102_0408_1020_4080) >> 56
    };
    (gather(lo) | (gather(hi) << 8)) as u16
}

/// Border row occlusion for one face direction over a contiguous 16-byte run
/// of the padded `occ` array, as four packed strip lanes.
#[inline(always)]
fn border_lane4(occ: &[u8; PAD_CELLS], base: usize, step: usize, bit: u8) -> u64 {
    let mut word = 0u64;
    for k in 0..4 {
        word |= u64::from(bitmask16(&occ[base + step * k..base + step * k + 16], bit)) << (16 * k);
    }
    word
}

#[derive(Clone, Copy)]
pub(crate) struct InteriorScan {
    pub any_cube: bool,
    pub any_fluid: bool,
    pub any_shape: bool,
    pub any_same_state_cull: bool,
    pub any_partial_occ: bool,
    pub uniform: Option<Block>,
}

impl InteriorScan {
    #[inline(always)]
    fn new(
        any_cube: bool,
        any_fluid: bool,
        any_shape: bool,
        any_same_state_cull: bool,
        any_partial_occ: bool,
        uniform: Option<Block>,
    ) -> Self {
        Self {
            any_cube,
            any_fluid,
            any_shape,
            any_same_state_cull,
            any_partial_occ,
            uniform,
        }
    }
}

/// The single block value shared by every cell, or `None` when the section
/// mixes blocks. Deep-stone and ocean sections are uniform in practice; the
/// scan exits on the first differing cell, so mixed sections pay only a few
/// compares.
#[inline(always)]
fn uniform_block(blocks: &[Block; SECTION_CELLS]) -> Option<Block> {
    let first = blocks[0];
    blocks[1..].iter().all(|&b| b == first).then_some(first)
}

/// Fills every interior padded cell (the 16³ block excluding the shell) of a
/// scratch grid with `value`.
fn fill_pad_interior(grid: &mut [u8; PAD_CELLS], value: u8) {
    for y in 0..EDGE {
        let pad_y = (y + 1) * PAD_SLICE;
        for z in 0..EDGE {
            let pad_base = pad_y + (z + 1) * PAD_EDGE + 1;
            grid[pad_base..pad_base + EDGE].fill(value);
        }
    }
}

/// Fills every interior padded cell of `scratch.light` with the `u16` light
/// pattern repeated over each 16-cell row.
fn fill_pad_light_pattern(scratch: &mut MesherScratch, pattern: u16) {
    for y in 0..EDGE {
        let pad_y = (y + 1) * PAD_SLICE;
        for z in 0..EDGE {
            let pad_base = pad_y + (z + 1) * PAD_EDGE + 1;
            let (pairs, _) = scratch.light[pad_base..pad_base + EDGE].as_chunks_mut::<2>();
            for pair in pairs {
                *pair = pattern.to_le_bytes();
            }
        }
    }
}

/// [`load_interior`] specialized for a section whose every cell holds `block`:
/// the strip masks degenerate to all-ones or all-zero and the padded occ
/// interior is a repeated byte, so no per-cell classification runs at all.
fn load_interior_uniform(
    block: Block,
    block_light: &[u8; LIGHT_BYTES],
    sky_light: &[u8; LIGHT_BYTES],
    scratch: &mut MesherScratch,
) -> InteriorScan {
    let occ = encode_occ(block);
    let any_cube = occ & CUBE_BIT != 0;
    let any_fluid = block.fluid() != NO_FLUID;
    let any_shape = block.shape() != BlockShape::Cube;
    let any_same_state_cull = occ & SAME_STATE_CULL != 0;
    let any_partial_occ = {
        let bits = occ & ALL_FACES;
        bits != 0 && bits != ALL_FACES
    };

    scratch.cube_rows.fill(u16::from(any_cube) * u16::MAX);
    scratch.fluid_rows.fill(u16::from(any_fluid) * u16::MAX);
    let occ_full = u16::from((occ & ALL_FACES) == ALL_FACES) * u16::MAX;
    for (d, rows) in scratch.occ_rows.iter_mut().enumerate() {
        let mask = if any_partial_occ {
            u16::from(occ & (1 << d) != 0) * u16::MAX
        } else {
            occ_full
        };
        rows.fill(mask);
    }

    // One repeated byte covers the whole interior, so the AO pad stays total on
    // the paths below that skip the occ and light fills.
    fill_pad_interior(&mut scratch.ao_flags, classify_ao(block));

    if !any_cube && !any_fluid {
        return InteriorScan::new(any_cube, any_fluid, any_shape, any_same_state_cull, any_partial_occ, Some(block));
    }

    fill_pad_interior(&mut scratch.occ, occ);

    // Uniform light bytes unpack to a repeated `u16` pattern per row.
    if block_light.iter().all(|&b| b == block_light[0])
        && sky_light.iter().all(|&b| b == sky_light[0])
    {
        let bl = block_light[0];
        let sl = sky_light[0];
        let pattern =
            u16::from((bl & 0x0f) | ((sl & 0x0f) << 4)) | (u16::from((bl >> 4) | (sl & 0xf0)) << 8);
        fill_pad_light_pattern(scratch, pattern);
    } else {
        fill_light_rows(block_light, sky_light, scratch);
    }

    if any_fluid {
        fill_pad_interior(&mut scratch.fluid, encode_fluid(block));
    }

    InteriorScan::new(any_cube, any_fluid, any_shape, any_same_state_cull, any_partial_occ, Some(block))
}

/// Per-row results of [`scan_interior_row`]: the cube/fluid strip masks, the
/// rows that are fully opaque on every face, and the section-wide flags the
/// caller ORs into its accumulators.
#[derive(Default)]
struct InteriorRow {
    cube_m: u16,
    fluid_m: u16,
    occ_all_m: u16,
    has_partial: bool,
    any_shape: bool,
    any_same_state_cull: bool,
}

/// The mesher's per-cell derivation from a [`Block`]: the encoded occupancy
/// byte, the packed AO predicates, and the strip-mask membership
/// [`InteriorRow::apply`] accumulates.
///
/// [`classify_cell`] is the single owner of every predicate — the full-opaque
/// cube short circuit, the empty short circuit and the general derivation — so
/// a palette entry classified once yields exactly the bytes a dense array
/// would re-derive for each of its cells.
#[derive(Clone, Copy)]
struct CellClass {
    occ: u8,
    ao_flags: u8,
    is_cube: bool,
    occ_all: bool,
    has_partial: bool,
    is_fluid: bool,
    is_shape: bool,
    same_state_cull: bool,
}

/// [`classify_cell`] of [`Block::AIR`]: the empty branch of the derivation.
const EMPTY_CELL_CLASS: CellClass = CellClass {
    occ: 0,
    ao_flags: 0,
    is_cube: false,
    occ_all: false,
    has_partial: false,
    is_fluid: false,
    is_shape: false,
    same_state_cull: false,
};

#[inline(always)]
fn classify_cell(block: Block) -> CellClass {
    let is_shape = block.shape() != BlockShape::Cube;
    if !is_shape
        && block.flags == OPAQUE
        && block.occlusion & ALL_FACES == ALL_FACES
        && block.fluid_kind == NO_FLUID
    {
        return CellClass {
            occ: ALL_FACES | CUBE_BIT,
            // A full opaque cube with no fluid is collision-full, view
            // blocking and opaque to light at once, which is what
            // [`classify_ao`] answers for it without the per-cell derivation.
            ao_flags: AO_FLAG_COLLISION_FULL | AO_FLAG_VIEW_BLOCKING | AO_FLAG_LIGHT_BLOCKING,
            is_cube: true,
            occ_all: true,
            has_partial: false,
            is_fluid: false,
            is_shape: false,
            same_state_cull: false,
        };
    }
    if block.flags == 0 && block.fluid_kind == NO_FLUID {
        // Nothing renders, so no predicate holds: the same answer
        // [`classify_ao`] gives `Block::AIR`. The shape flag still rides
        // through because the section-wide `any_shape` OR sees every cell.
        return CellClass {
            is_shape,
            ..EMPTY_CELL_CLASS
        };
    }
    let occ = if !is_shape && block.flags & OPAQUE != 0 {
        block.occlusion & ALL_FACES
    } else {
        0
    };
    let is_cube = !is_shape && (block.flags & CUBE_FLAGS) != 0;
    CellClass {
        occ: occ | (block.flags & SAME_STATE_CULL) | if is_cube { CUBE_BIT } else { 0 },
        ao_flags: ao_flags_of(is_full_cube(block), occ != 0),
        is_cube,
        occ_all: occ == ALL_FACES,
        has_partial: occ != 0 && occ != ALL_FACES,
        is_fluid: block.fluid() != NO_FLUID,
        is_shape,
        same_state_cull: !is_shape && block.flags & SAME_STATE_CULL != 0,
    }
}

impl InteriorRow {
    /// Records one classified cell at row position `x`, writing its encoded
    /// `occ` and AO flag byte into the row slab buffers.
    #[inline(always)]
    fn apply(&mut self, x: usize, cell: CellClass, occ_dst: &mut [u8], flags_dst: &mut [u8]) {
        self.any_shape |= cell.is_shape;
        let bit = 1u16 << x;
        if cell.is_cube {
            self.cube_m |= bit;
        }
        if cell.occ_all {
            self.occ_all_m |= bit;
        } else if cell.has_partial {
            self.has_partial = true;
        }
        if cell.is_fluid {
            self.fluid_m |= bit;
        }
        if cell.same_state_cull {
            self.any_same_state_cull = true;
        }
        occ_dst[x] = cell.occ;
        flags_dst[x] = cell.ao_flags;
    }
}

/// Classifies one 16-cell interior row into `occ_dst`/`flags_dst` and returns
/// its strip masks. This is the per-cell hot loop of [`load_interior`].
#[inline]
fn scan_interior_row(row_blocks: &[Block], occ_dst: &mut [u8], flags_dst: &mut [u8]) -> InteriorRow {
    let mut row = InteriorRow::default();
    for (x, &b) in row_blocks.iter().enumerate() {
        row.apply(x, classify_cell(b), occ_dst, flags_dst);
    }
    row
}

/// Per-direction occlusion strip masks for one row of encoded `occ` bytes:
/// bit `x` of mask `d` is set when cell `x` occludes direction `d`.
#[inline(always)]
fn occ_direction_masks(occ_row: &[u8]) -> [u16; 6] {
    let mut masks = [0u16; 6];
    for (x, &o) in occ_row.iter().enumerate() {
        let bit = 1u16 << x;
        for (d, mask) in masks.iter_mut().enumerate() {
            if o & (1 << d) != 0 {
                *mask |= bit;
            }
        }
    }
    masks
}

pub(crate) fn load_interior(
    blocks: &[Block; SECTION_CELLS],
    block_light: &[u8; LIGHT_BYTES],
    sky_light: &[u8; LIGHT_BYTES],
    scratch: &mut MesherScratch,
) -> InteriorScan {
    if let Some(block) = uniform_block(blocks) {
        return load_interior_uniform(block, block_light, sky_light, scratch);
    }
    load_interior_rows(
        block_light,
        sky_light,
        scratch,
        |row_idx: usize, occ_row: &mut [u8; EDGE], flags_row: &mut [u8; EDGE]| {
            let sec_base = row_idx * EDGE;
            scan_interior_row(&blocks[sec_base..sec_base + EDGE], occ_row, flags_row)
        },
        |row_idx: usize, fluid_row: &mut [u8; EDGE]| {
            // Every cell is encoded, not just the fluid ones: a dry cell still
            // carries the `isSolid()` bit the corner-height probe needs for its
            // neighbours.
            let sec_base = row_idx * EDGE;
            for (dst, &block) in fluid_row.iter_mut().zip(&blocks[sec_base..sec_base + EDGE]) {
                *dst = encode_fluid(block);
            }
        },
    )
}

/// [`load_interior`] driven by [`SectionBlocks`] storage instead of a dense
/// array, so a compact section classifies once per palette entry instead of
/// once per cell.
///
/// `Uniform` answers through [`load_interior_uniform`] in O(1) — no 4,096 cell
/// uniform scan and no per-cell derivation; `Palette` classifies each of its
/// entries into a [`CellClass`] and applies it per cell; `Dense` defers to
/// [`load_interior`]. The row driver, the strip masks and the light/fluid fills
/// are shared with the dense path, so every pad byte matches it.
pub(crate) fn load_interior_compact(
    blocks: &SectionBlocks,
    block_light: &[u8; LIGHT_BYTES],
    sky_light: &[u8; LIGHT_BYTES],
    scratch: &mut MesherScratch,
) -> InteriorScan {
    match blocks {
        SectionBlocks::Uniform(block) => {
            load_interior_uniform(*block, block_light, sky_light, scratch)
        }
        SectionBlocks::Dense(dense) => load_interior(dense, block_light, sky_light, scratch),
        SectionBlocks::Palette { palette, indices } => {
            load_interior_palette(palette, indices, block_light, sky_light, scratch)
        }
    }
}

/// [`load_interior_compact`]'s `Palette` arm: one [`classify_cell`] and one
/// [`encode_fluid`] per palette entry, then one table lookup per cell through
/// [`InteriorRow::apply`].
///
/// The table rides [`MesherScratch::palette_classes`] rather than a local
/// `Vec`: a synced chunk arrives as `Palette`, so this ran once per section
/// and paid a heap allocation each time. Deriving `encode_fluid` here also
/// drops the per-cell `palette[index]` load the fluid plane used to repeat for
/// all 4,096 cells.
fn load_interior_palette(
    palette: &[Block],
    indices: &PaletteIndices,
    block_light: &[u8; LIGHT_BYTES],
    sky_light: &[u8; LIGHT_BYTES],
    scratch: &mut MesherScratch,
) -> InteriorScan {
    // Moved out so the closures below can borrow the table while the driver
    // holds `scratch` mutably; the capacity returns to the scratch at the end.
    // `take` hands back an empty `Vec` that kept the old buffer.
    let mut classes = std::mem::take(&mut scratch.palette_classes);
    classes.clear();
    classes.extend(palette.iter().map(|&block| PaletteCellClass {
        class: classify_cell(block),
        fluid: encode_fluid(block),
    }));
    let scan = load_interior_rows(
        block_light,
        sky_light,
        scratch,
        |row_idx: usize, occ_row: &mut [u8; EDGE], flags_row: &mut [u8; EDGE]| {
            let mut row = InteriorRow::default();
            for (x, &index) in indices.row(row_idx).iter().enumerate() {
                row.apply(x, classes[index as usize].class, occ_row, flags_row);
            }
            row
        },
        |row_idx: usize, fluid_row: &mut [u8; EDGE]| {
            for (dst, &index) in fluid_row.iter_mut().zip(indices.row(row_idx).iter()) {
                *dst = classes[index as usize].fluid;
            }
        },
    );
    scratch.palette_classes = classes;
    scan
}

/// The interior-row driver every [`load_interior`] arm shares: `scan_row`
/// classifies one row into the `occ` and AO flag slabs it is handed, the driver
/// copies those bytes into the pad and accumulates the section-wide strip masks
/// and flags, then fills the light rows and the fluid plane.
fn load_interior_rows(
    block_light: &[u8; LIGHT_BYTES],
    sky_light: &[u8; LIGHT_BYTES],
    scratch: &mut MesherScratch,
    mut scan_row: impl FnMut(usize, &mut [u8; EDGE], &mut [u8; EDGE]) -> InteriorRow,
    mut fill_fluid_row: impl FnMut(usize, &mut [u8; EDGE]),
) -> InteriorScan {
    let mut any_cube_bits = 0u16;
    let mut any_fluid_bits = 0u16;
    let mut any_shape = false;
    let mut any_same_state_cull = false;
    let mut any_partial_occ = false;
    let mut occ_row = [0u8; EDGE];
    let mut flags_row = [0u8; EDGE];

    for row_idx in 0..FACE_CELLS {
        let y = row_idx / EDGE;
        let z = row_idx % EDGE;
        let pad_base = (y + 1) * PAD_SLICE + (z + 1) * PAD_EDGE + 1;

        let row = scan_row(row_idx, &mut occ_row, &mut flags_row);
        scratch.occ[pad_base..pad_base + EDGE].copy_from_slice(&occ_row);
        scratch.ao_flags[pad_base..pad_base + EDGE].copy_from_slice(&flags_row);
        any_shape |= row.any_shape;
        any_same_state_cull |= row.any_same_state_cull;

        scratch.cube_rows[row_idx] = row.cube_m;
        scratch.fluid_rows[row_idx] = row.fluid_m;
        any_cube_bits |= row.cube_m;
        any_fluid_bits |= row.fluid_m;

        if !row.has_partial {
            scratch.occ_rows[0][row_idx] = row.occ_all_m;
            if any_partial_occ {
                for rows in scratch.occ_rows[1..].iter_mut() {
                    rows[row_idx] = row.occ_all_m;
                }
            }
        } else {
            if !any_partial_occ {
                any_partial_occ = true;
                let (first, rest) = scratch.occ_rows.split_at_mut(1);
                for dst in rest {
                    dst[..row_idx].copy_from_slice(&first[0][..row_idx]);
                }
            }
            for (d, &mask) in occ_direction_masks(&occ_row).iter().enumerate() {
                scratch.occ_rows[d][row_idx] = mask;
            }
        }
    }

    let any_cube = any_cube_bits != 0;
    let any_fluid = any_fluid_bits != 0;
    if !any_cube && !any_fluid {
        return InteriorScan::new(any_cube, any_fluid, any_shape, any_same_state_cull, any_partial_occ, None);
    }

    fill_light_rows(block_light, sky_light, scratch);

    if any_fluid {
        let mut fluid_row = [0u8; EDGE];
        for row_idx in 0..FACE_CELLS {
            let y = row_idx / EDGE;
            let z = row_idx % EDGE;
            let pad_base = (y + 1) * PAD_SLICE + (z + 1) * PAD_EDGE + 1;
            fill_fluid_row(row_idx, &mut fluid_row);
            scratch.fluid[pad_base..pad_base + EDGE].copy_from_slice(&fluid_row);
        }
    }

    InteriorScan::new(any_cube, any_fluid, any_shape, any_same_state_cull, any_partial_occ, None)
}

/// Writes one border/halo sample's encoded occupancy, light and (optionally)
/// fluid bytes at `idx`.
#[inline(always)]
fn store_sample(scratch: &mut MesherScratch, idx: usize, sample: Sample, load_fluid: bool) {
    scratch.occ[idx] = encode_occ(sample.block);
    scratch.light[idx] = sample.light.0;
    scratch.ao_flags[idx] = classify_ao(sample.block);
    if load_fluid {
        scratch.fluid[idx] = encode_fluid(sample.block);
    }
}

/// Fills `len` consecutive padded cells starting at `dst` with the
/// missing-neighbour triple.
#[inline(always)]
fn fill_missing_cells(
    scratch: &mut MesherScratch,
    dst: usize,
    len: usize,
    miss_occ: u8,
    miss_light: u8,
    miss_fluid: u8,
    load_fluid: bool,
) {
    scratch.occ[dst..dst + len].fill(miss_occ);
    scratch.light[dst..dst + len].fill(miss_light);
    scratch.ao_flags[dst..dst + len].fill(ao_flags_of_missing(miss_occ));
    if load_fluid {
        scratch.fluid[dst..dst + len].fill(miss_fluid);
    }
}

/// Writes the missing-neighbour fallback triple at `idx`.
#[inline(always)]
fn store_missing(
    scratch: &mut MesherScratch,
    idx: usize,
    miss_occ: u8,
    miss_light: u8,
    miss_fluid: u8,
    load_fluid: bool,
) {
    scratch.occ[idx] = miss_occ;
    scratch.light[idx] = miss_light;
    scratch.ao_flags[idx] = ao_flags_of_missing(miss_occ);
    if load_fluid {
        scratch.fluid[idx] = miss_fluid;
    }
}

/// Loads one 16x16 border plane: `EDGE` source rows of `EDGE` samples land at
/// `dst_base + row * row_stride + x`.
fn load_border_plane(
    border: &[Sample],
    dst_base: usize,
    row_stride: usize,
    load_fluid: bool,
    scratch: &mut MesherScratch,
) {
    for row in 0..EDGE {
        let dst = dst_base + row * row_stride;
        for (x, &sample) in border[row * EDGE..row * EDGE + EDGE].iter().enumerate() {
            store_sample(scratch, dst + x, sample, load_fluid);
        }
    }
}

/// Loads one halo edge: `EDGE` contiguous source samples land at
/// `dst_base + i * stride`.
fn load_halo_edge(
    src: &[Sample],
    dst_base: usize,
    stride: usize,
    load_fluid: bool,
    scratch: &mut MesherScratch,
) {
    for (i, &sample) in src.iter().enumerate() {
        store_sample(scratch, dst_base + i * stride, sample, load_fluid);
    }
}

/// Loads a West/East border plane, which is transposed relative to the
/// section grid: source row `z` holds the y-varying samples.
fn load_transposed_plane(
    border: &[Sample],
    px: usize,
    load_fluid: bool,
    scratch: &mut MesherScratch,
) {
    for z in 0..EDGE {
        let col_base = (z + 1) * PAD_EDGE + px;
        for (y, &sample) in border[z * EDGE..z * EDGE + EDGE].iter().enumerate() {
            store_sample(scratch, (y + 1) * PAD_SLICE + col_base, sample, load_fluid);
        }
    }
}

fn load_section_shell(view: &SectionView<'_>, load_fluid: bool, scratch: &mut MesherScratch) {
    let (miss_occ, miss_light, miss_fluid) = missing_encoded(view.missing);
    scratch.occ_missing = miss_occ;

    // The four axis-aligned border planes: (direction, first padded index of
    // row 0, stride between rows). Y faces stride PAD_EDGE along z, Z faces
    // stride PAD_SLICE along y; both write EDGE contiguous samples per row.
    for (dir, dst_base, row_stride) in [
        (Direction::Down, PAD_EDGE + 1, PAD_EDGE),
        (Direction::Up, (PAD_EDGE - 1) * PAD_SLICE + PAD_EDGE + 1, PAD_EDGE),
        (Direction::North, PAD_SLICE + 1, PAD_SLICE),
        (Direction::South, PAD_SLICE + (PAD_EDGE - 1) * PAD_EDGE + 1, PAD_SLICE),
    ] {
        match view.borders[dir as usize] {
            Some(border) => {
                load_border_plane(border, dst_base, row_stride, load_fluid, scratch)
            }
            None => {
                for row in 0..EDGE {
                    let dst = dst_base + row * row_stride;
                    fill_missing_cells(scratch, dst, EDGE, miss_occ, miss_light, miss_fluid, load_fluid);
                }
            }
        }
    }

    for (dir, px) in [(Direction::West, 0usize), (Direction::East, PAD_EDGE - 1)] {
        match view.borders[dir as usize] {
            Some(border) => load_transposed_plane(border, px, load_fluid, scratch),
            None => {
                for y in 0..EDGE {
                    let row_base = (y + 1) * PAD_SLICE + px;
                    for z in 0..EDGE {
                        store_missing(
                            scratch,
                            row_base + (z + 1) * PAD_EDGE,
                            miss_occ,
                            miss_light,
                            miss_fluid,
                            load_fluid,
                        );
                    }
                }
            }
        }
    }

    match view.edges_and_corners {
        Some(halo) => {
            // Three edge families of four sides each: family 0 varies x with
            // (py, pz) fixed, family 1 varies y with (px, pz) fixed, family 2
            // varies z with (px, py) fixed; `a`/`b` carry the two side bits.
            for family in 0..3usize {
                for sides in 0..4usize {
                    let a = if sides & 1 != 0 { PAD_EDGE - 1 } else { 0 };
                    let b = if sides & 2 != 0 { PAD_EDGE - 1 } else { 0 };
                    let (base, stride) = match family {
                        0 => (pad_index(1, a, b), 1),
                        1 => (pad_index(a, 1, b), PAD_SLICE),
                        _ => (pad_index(a, b, 1), PAD_EDGE),
                    };
                    let edge = family * 4 + sides;
                    load_halo_edge(&halo[edge * EDGE..edge * EDGE + EDGE], base, stride, load_fluid, scratch);
                }
            }
            for sides in 0..8usize {
                let px = if sides & 1 != 0 { PAD_EDGE - 1 } else { 0 };
                let py = if sides & 2 != 0 { PAD_EDGE - 1 } else { 0 };
                let pz = if sides & 4 != 0 { PAD_EDGE - 1 } else { 0 };
                store_sample(scratch, pad_index(px, py, pz), halo[12 * EDGE + sides], load_fluid);
            }
        }
        None => {
            fill_halo_missing(miss_occ, miss_light, miss_fluid, load_fluid, scratch);
        }
    }
}

/// The pad prologue: the interior cells, then the border/halo shell.
///
/// The greedy pass needs the shell only when it will draw a cube or fluid face,
/// so it asks for the interior alone and keeps its early-out for a section that
/// draws neither. The baked face walk reads every cell of the pad — its AO
/// samples sit one step off the block, so a face on the section edge reads the
/// halo — and it also needs the interior light rows that [`load_interior`]
/// skips for a section with no cube and no fluid, so it asks for both.
///
/// `compact` carries the section's [`SectionBlocks`] storage when the caller
/// has it, so the interior classifies once per palette entry (and in O(1) for a
/// uniform section) instead of once per cell; `view.blocks` must be that
/// storage's expansion.
fn load_pad(
    view: &SectionView<'_>,
    scratch: &mut MesherScratch,
    for_baked_faces: bool,
    compact: Option<&SectionBlocks>,
) -> InteriorScan {
    let scan = match compact {
        Some(blocks) => load_interior_compact(blocks, view.block_light, view.sky_light, scratch),
        None => load_interior(view.blocks, view.block_light, view.sky_light, scratch),
    };
    if !for_baked_faces {
        if scan.any_cube || scan.any_fluid {
            load_section_shell(view, scan.any_fluid, scratch);
        }
        return scan;
    }
    if !scan.any_cube && !scan.any_fluid {
        fill_light_rows(view.block_light, view.sky_light, scratch);
    }
    load_section_shell(view, scan.any_fluid, scratch);
    scan
}

pub(crate) fn fill_halo_missing(
    miss_occ: u8,
    miss_light: u8,
    miss_fluid: u8,
    load_fluid: bool,
    scratch: &mut MesherScratch,
) {
    for py in [0, PAD_EDGE - 1] {
        for pz in [0, PAD_EDGE - 1] {
            let dst = pad_index(0, py, pz);
            fill_missing_cells(scratch, dst, PAD_EDGE, miss_occ, miss_light, miss_fluid, load_fluid);
        }
        for z in 1..PAD_EDGE - 1 {
            for px in [0, PAD_EDGE - 1] {
                store_missing(scratch, pad_index(px, py, z), miss_occ, miss_light, miss_fluid, load_fluid);
            }
        }
    }
    for y in 1..PAD_EDGE - 1 {
        let base = y * PAD_SLICE;
        for pz in [0, PAD_EDGE - 1] {
            for px in [0, PAD_EDGE - 1] {
                store_missing(scratch, base + pz * PAD_EDGE + px, miss_occ, miss_light, miss_fluid, load_fluid);
            }
        }
    }
}

pub(crate) fn fill_vertical_edges_and_corners_missing(
    miss_occ: u8,
    miss_light: u8,
    miss_fluid: u8,
    load_fluid: bool,
    scratch: &mut MesherScratch,
) {
    for y in 0..PAD_EDGE {
        let base = y * PAD_SLICE;
        for pz in [0, PAD_EDGE - 1] {
            for px in [0, PAD_EDGE - 1] {
                store_missing(scratch, base + pz * PAD_EDGE + px, miss_occ, miss_light, miss_fluid, load_fluid);
            }
        }
    }
}

pub(crate) fn load_sample_border_plane_into(
    samples: &[Sample; FACE_CELLS],
    dir: Direction,
    load_fluid: bool,
    scratch: &mut MesherScratch,
) {
    match dir {
        Direction::North | Direction::South => {
            let pz = if dir == Direction::North {
                0
            } else {
                PAD_EDGE - 1
            };
            let dst_base = PAD_SLICE + pz * PAD_EDGE + 1;
            load_border_plane(samples, dst_base, PAD_SLICE, load_fluid, scratch);
        }
        Direction::West | Direction::East => {
            let px = if dir == Direction::West {
                0
            } else {
                PAD_EDGE - 1
            };
            load_transposed_plane(samples, px, load_fluid, scratch);
        }
        Direction::Down | Direction::Up => unreachable!(),
    }
}

const fn pad_strides(direction: usize) -> (isize, isize, isize, isize) {
    DIR_BASIS[direction].grid_strides_for(PAD_EDGE as isize, PAD_EDGE as isize)
}

const fn sec_strides(direction: usize) -> (usize, usize, usize, isize) {
    let (slice, u, v, outward) =
        DIR_BASIS[direction].grid_strides_for(EDGE as isize, EDGE as isize);
    (slice as usize, u as usize, v as usize, outward)
}

const DIR_PAD_STRIDES: [(isize, isize, isize, isize); 6] = [
    pad_strides(0),
    pad_strides(1),
    pad_strides(2),
    pad_strides(3),
    pad_strides(4),
    pad_strides(5),
];

const DIR_SEC_STRIDES: [(usize, usize, usize, isize); 6] = [
    sec_strides(0),
    sec_strides(1),
    sec_strides(2),
    sec_strides(3),
    sec_strides(4),
    sec_strides(5),
];

/// Ring sample order shared by [`shade_fast`]'s occupancy and light reads:
/// `0..4` are the in-plane sides (`-u, +u, -v, +v`) and `4..8` the diagonals
/// (`-u-v, +u-v, +u+v, -u+v`). Each corner is a `(side_a, side_b, diagonal)`
/// triple over that order, which is exactly the pairing
/// [`crate::ambient_occlusion::face_corners`] uses.
///
/// Vanilla's corner brightness sums `(side_a + side_b + gated_diagonal +
/// centre) * 0.25` over `getShadeBrightness` (`isCollisionShapeFullBlock ? 0.2 : 1.0`),
/// so a corner carries five levels `0..=4` in
/// [`crate::ambient_occlusion::AO_BRIGHTNESS`] order. The old occupancy-count
/// ramp (`if both { 0 } else { 3 - a - b - d }`) is gone: it read only three
/// samples, had no centre term and no diagonal gate, and diverged from
/// `AmbientOcclusionFace` on 6 of the 32 on-plane full-cube cases.
const CORNER_SAMPLES: [(usize, usize, usize); 4] = [(0, 2, 4), (1, 2, 5), (1, 3, 6), (0, 3, 7)];

/// `AO_SHADE` slot (`0` = `0.4`, `3` = `1.0`) of a five-level corner.
///
/// The terrain wire carries the four-slot `AO_SHADE` ramp in
/// `client-gpu`/`client-app`, so vanilla's darkest `0.2` step
/// ([`AO_LEVEL_CLOSED`], level `4`) lands on slot `0` = `0.4`. The exact level
/// stays in the packed corner word (three bits, see [`shade_fields`]) for the
/// consumer that grows a fifth slot; this is the single place the mesh
/// quantizes it.
const fn ao_slot(level: u8) -> u8 {
    (AO_LEVEL_CLOSED - 1).saturating_sub(level)
}

/// The `(isViewBlocking, getLightBlock != 0)` pair a padded occupancy byte
/// encodes, as the two independent predicates
/// [`crate::ambient_occlusion::gate_open`] joins.
///
/// [`encode_occ`] keeps the per-face occlusion mask when a cell is an opaque
/// cube and zeroes it otherwise, so the mask carries "renders as solid" and the
/// light-block term follows the same mask: a cell occludes some face exactly
/// when it is light-blocking.
#[inline(always)]
const fn view_blocking_of(occ: u8) -> bool {
    occ & ALL_FACES != 0
}

#[inline(always)]
const fn light_block_of(occ: u8) -> u8 {
    if view_blocking_of(occ) {
        15
    } else {
        0
    }
}

/// The four gate bits `AmbientOcclusionFace` reads for one face cell: bit `i`
/// (side order `-u, +u, -v, +v`) is open when the cell one step beyond side `i`
/// along the face normal is not `isViewBlocking && getLightBlock() != 0`.
///
/// Vanilla asks that cell two blocks out from the block being meshed — one
#[inline(always)]
fn occ_gate_open(occ_byte: u8) -> bool {
    crate::ambient_occlusion::gate_open(view_blocking_of(occ_byte), light_block_of(occ_byte))
}

/// The pad strides one face cell's shading walk needs: the outward step into
/// the neighbouring cell plus the two in-plane tangent steps. They are one
/// `DIR_PAD_STRIDES` entry, so they travel together instead of as three
/// positional `isize`s.
#[derive(Clone, Copy)]
struct PadStrides {
    step: isize,
    u: isize,
    v: isize,
}

/// SAFETY invariant for callers: `pad_idx` must address an interior cell with
/// padded coordinates `(px, py, pz)` each in `1..=16`; when `!on_border`, the
/// slice along `step` must not lie on the outermost face so
/// `pad_idx + 2 * step ± u/v` stays within `0..PAD_CELLS`. When `on_border` is
/// true, `fallback_gate` supplies the four diagonal-gate bits directly.
// SAFETY: every `get_unchecked` below reads one of the nine stride-derived
// neighbour indices of an interior padded cell (and, when `!on_border`, the
// four gate cells one further step along `step`), all bounded to `0..PAD_CELLS`.
#[inline(always)]
unsafe fn shade_fast(
    occ: &[u8; PAD_CELLS],
    light: &[u8; PAD_CELLS],
    pad_idx: usize,
    strides: PadStrides,
    opp_bit: u8,
    on_border: bool,
    fallback_gate: u8,
) -> u64 {
    let out = pad_idx.wrapping_add_signed(strides.step);
    let i_mu = out.wrapping_add_signed(-strides.u);
    let i_pu = out.wrapping_add_signed(strides.u);
    let i_mv = out.wrapping_add_signed(-strides.v);
    let i_pv = out.wrapping_add_signed(strides.v);
    let i_mm = i_mu.wrapping_add_signed(-strides.v);
    let i_pm = i_pu.wrapping_add_signed(-strides.v);
    let i_pp = i_pu.wrapping_add_signed(strides.v);
    let i_mp = i_mu.wrapping_add_signed(strides.v);

    // SAFETY: caller guarantees `pad_idx` is an interior padded cell (1..=16)^3.
    unsafe {
        let src_bl = *light.get_unchecked(pad_idx) & 15;
        let center = *light.get_unchecked(out);
        let face_bl = (center & 15).max(src_bl);
        let face_sk = center >> 4;
        let face = face_bl | (face_sk << 4);

        let o0 = *occ.get_unchecked(i_mu);
        let o1 = *occ.get_unchecked(i_pu);
        let o2 = *occ.get_unchecked(i_mv);
        let o3 = *occ.get_unchecked(i_pv);
        let o4 = *occ.get_unchecked(i_mm);
        let o5 = *occ.get_unchecked(i_pm);
        let o6 = *occ.get_unchecked(i_pp);
        let o7 = *occ.get_unchecked(i_mp);

        let l_mu = *light.get_unchecked(i_mu);
        let l_pu = *light.get_unchecked(i_pu);
        let l_mv = *light.get_unchecked(i_mv);
        let l_pv = *light.get_unchecked(i_pv);
        let l_mm = *light.get_unchecked(i_mm);
        let l_pm = *light.get_unchecked(i_pm);
        let l_pp = *light.get_unchecked(i_pp);
        let l_mp = *light.get_unchecked(i_mp);

        let occ_any = (o0 | o1 | o2 | o3 | o4 | o5 | o6 | o7) & opp_bit;
        // A collision-full neighbour darkens the corner even when it does not
        // occlude this face (glass), so the flat path also needs the
        // `isCollisionShapeFullBlock` class of the ring and the front cell.
        let cube_any = (o0 | o1 | o2 | o3 | o4 | o5 | o6 | o7 | *occ.get_unchecked(out)) & CUBE_BIT;
        let light_diff = (l_mu ^ face)
            | (l_pu ^ face)
            | (l_mv ^ face)
            | (l_pv ^ face)
            | (l_mm ^ face)
            | (l_pm ^ face)
            | (l_pp ^ face)
            | (l_mp ^ face);

        if (occ_any | light_diff | cube_any) == 0 {
            // Every sample is open, so every corner is vanilla's brightest
            // `1.0` — five-level `0`, which [`ao_slot`] maps to `AO_SHADE[3]`.
            let c = u64::from(face) | (u64::from(AO_LEVEL_OPEN) << 8);
            return c | (c << 12) | (c << 24) | (c << 36) | (u64::from(face) << 48);
        }

        // `getShadeBrightness` per ring cell: the brightness term is
        // `isCollisionShapeFullBlock`, not the occlusion mask, so a glass or
        // leaves neighbour counts here while never closing a gate.
        let full = u8::from((o0 & CUBE_BIT) != 0)
            | u8::from((o1 & CUBE_BIT) != 0) << 1
            | u8::from((o2 & CUBE_BIT) != 0) << 2
            | u8::from((o3 & CUBE_BIT) != 0) << 3
            | u8::from((o4 & CUBE_BIT) != 0) << 4
            | u8::from((o5 & CUBE_BIT) != 0) << 5
            | u8::from((o6 & CUBE_BIT) != 0) << 6
            | u8::from((o7 & CUBE_BIT) != 0) << 7;
        let centre_full = u8::from((*occ.get_unchecked(out) & CUBE_BIT) != 0);

        // Resolve diagonal gates only after the flat fast path misses.
        let gate = if on_border {
            fallback_gate
        } else {
            let out2 = out.wrapping_add_signed(strides.step);
            let g0 = *occ.get_unchecked(out2.wrapping_add_signed(-strides.u));
            let g1 = *occ.get_unchecked(out2.wrapping_add_signed(strides.u));
            let g2 = *occ.get_unchecked(out2.wrapping_add_signed(-strides.v));
            let g3 = *occ.get_unchecked(out2.wrapping_add_signed(strides.v));
            u8::from(occ_gate_open(g0))
                | (u8::from(occ_gate_open(g1)) << 1)
                | (u8::from(occ_gate_open(g2)) << 2)
                | (u8::from(occ_gate_open(g3)) << 3)
        };

        // Vanilla's five-level corner: the two sides, the gated diagonal and
        // the centre. A closed gate drops the diagonal and reads side sample 0
        // (`fload 14`), both for the level and for the light.
        let mut levels = [AO_LEVEL_OPEN; 4];
        let mut closed = 0u32;
        for (corner, &(side_a, side_b, diagonal)) in CORNER_SAMPLES.iter().enumerate() {
            let open = ((gate >> side_a) | (gate >> side_b)) & 1 != 0;
            closed |= u32::from(!open) << corner;
            let diagonal = if open { diagonal } else { 0 };
            levels[corner] = ((full >> side_a) & 1)
                + ((full >> side_b) & 1)
                + ((full >> diagonal) & 1)
                + centre_full;
        }

        // Per-corner light samples as byte lanes, one lane per corner:
        // side a, side b and the diagonal between them.
        let va = u32::from(l_mu)
            | u32::from(l_pu) << 8
            | u32::from(l_pu) << 16
            | u32::from(l_mu) << 24;
        let vb = u32::from(l_mv)
            | u32::from(l_mv) << 8
            | u32::from(l_pv) << 16
            | u32::from(l_pv) << 24;
        let vd0 = u32::from(l_mm)
            | u32::from(l_pm) << 8
            | u32::from(l_pp) << 16
            | u32::from(l_mp) << 24;

        // A closed gate replaces that corner's diagonal lane with side sample
        // 0's light: spread the four `closed` bits to 0xFF byte lanes.
        let side0_splat = u32::from(l_mu) * 0x0101_0101;
        let bm = ((closed * 0x0020_4081) & 0x0101_0101) * 0xFF;
        let vd = (vd0 & !bm) | (side0_splat & bm);

        // SWAR nibble averaging over the four corner lanes at once. Every
        // lane sum is at most 15*3 + 17 = 62, so bytes cannot carry into each
        // other and one `>> 2` applies the +2 rounding to all four corners.
        const NIB: u32 = 0x0f0f_0f0f;
        let lo = (va & NIB)
            + (vb & NIB)
            + (vd & NIB)
            + (u32::from(face_bl) + 2) * 0x0101_0101;
        let hi = ((va >> 4) & NIB)
            + ((vb >> 4) & NIB)
            + ((vd >> 4) & NIB)
            + (u32::from(face_sk) + 2) * 0x0101_0101;
        let bl_avg = (lo >> 2) & NIB;
        let sk_avg = (hi >> 2) & NIB;

        // c_bl = max(bl_avg, src_bl) per lane. Each byte of
        // `16 + src_bl - bl_avg` stays in 1..=31 (no borrows) and its bit 4 is
        // set exactly where src_bl wins; expand that bit to a 0x0F mask.
        let src_splat = u32::from(src_bl) * 0x0101_0101;
        let ge = (((src_splat + 0x1010_1010).wrapping_sub(bl_avg)) >> 4 & 0x0101_0101) * 0x0F;
        let bl = bl_avg ^ ((bl_avg ^ src_splat) & ge);

        // Scatter the four corner light bytes to their 12-bit fields.
        let lv = bl | (sk_avg << 4);
        let lv64 = u64::from(lv);
        let light_fields = (lv64 & 0xff)
            | (lv64 & 0xff00) << 4
            | (lv64 & 0xff_0000) << 8
            | (lv64 & 0xff00_0000) << 12;

        // Scatter the four five-level corners to bits 8-10 of each field: three
        // bits carry all of `0.2, 0.4, 0.6, 0.8, 1.0`, which the old two-bit
        // count ramp could not.
        let mut level_fields = 0u64;
        for (corner, level) in levels.iter().enumerate() {
            level_fields |= u64::from(*level) << (12 * corner + 8);
        }

        light_fields | level_fields | (u64::from(face) << 48)
    }
}

#[inline(always)]
fn position(slice: usize, u: usize, v: usize, direction: Direction) -> [i32; 3] {
    let (u_axis, v_axis) = direction.tangents();
    let mut p = [0; 3];
    p[direction.axis()] = slice as i32;
    p[u_axis] = u as i32;
    p[v_axis] = v as i32;
    p
}

#[inline(always)]
fn rectangle_y(
    p: [i32; 3],
    direction: Direction,
    width: usize,
    height: usize,
    y_offset: f32,
) -> [[f32; 3]; 4] {
    let (u, v) = direction.tangents();
    let axis = direction.axis();
    let step = i32::from(direction.step() > 0);
    CORNERS.map(|(cu, cv)| {
        let mut q = p;
        q[axis] += step;
        q[u] += cu * width as i32;
        q[v] += cv * height as i32;
        [q[0] as f32, q[1] as f32 + y_offset, q[2] as f32]
    })
}

#[inline(always)]
fn rectangle(p: [i32; 3], direction: Direction, width: usize, height: usize) -> [[f32; 3]; 4] {
    rectangle_y(p, direction, width, height, 0.0)
}

#[inline(always)]
fn try_uniform_full_slice(
    blocks: &[Block; SECTION_CELLS],
    occ: &[u8; PAD_CELLS],
    light: &[u8; PAD_CELLS],
    direction: Direction,
    slice: usize,
    any_same_state_cull: bool,
    y_offset: f32,
) -> Option<Quad> {
    let dir_idx = direction as usize;
    let opp_bit = direction.opposite().bit();
    let (pad_s, pad_u, pad_v, pad_step) = DIR_PAD_STRIDES[dir_idx];
    let (sec_s, sec_u, sec_v, _) = DIR_SEC_STRIDES[dir_idx];
    let pad_origin = (PAD_SLICE + PAD_EDGE + 1) as isize + slice as isize * pad_s;
    let sec_origin = slice * sec_s;

    let b0 = blocks[sec_origin];
    if any_same_state_cull && (b0.flags & SAME_STATE_CULL) != 0 {
        return None;
    }
    let layer = solid_layer(b0);
    let tint0 = tinted_tint(b0);
    let flags_mask = CUBE_FLAGS | TINTED | SAME_STATE_CULL;
    let f0 = b0.flags & flags_mask;
    let src_bl0 = light[pad_origin as usize] & 15;

    let out_base = pad_origin + pad_step - pad_u - pad_v;
    let out_light0 = light[out_base as usize];
    for v in 0..PAD_EDGE {
        let row = out_base + v as isize * pad_v;
        for u in 0..PAD_EDGE {
            let idx = (row + u as isize * pad_u) as usize;
            // SAFETY: out_base covers the exact 18x18 outside plane inside 0..PAD_CELLS.
            let (o, l) = unsafe { (*occ.get_unchecked(idx), *light.get_unchecked(idx)) };
            // A collision-full neighbour darkens the corners even when it does
            // not occlude this face, so the four-corner `1.0` this fast path
            // writes only holds when the whole front plane is open.
            if (o & (opp_bit | CUBE_BIT)) != 0 || l != out_light0 {
                return None;
            }
        }
    }

    for v in 0..EDGE {
        let sec_row = sec_origin + v * sec_v;
        let pad_row = pad_origin + v as isize * pad_v;
        for u in 0..EDGE {
            // SAFETY: The axis strides map 0..EDGE to one section plane and
            // its corresponding interior plane in the padded light volume.
            let (b, l) = unsafe {
                (
                    *blocks.get_unchecked(sec_row + u * sec_u),
                    *light.get_unchecked((pad_row + u as isize * pad_u) as usize),
                )
            };
            let btint = tinted_tint(b);
            if b.state_id != b0.state_id
                || (b.flags & flags_mask) != f0
                || btint != tint0
                || (l & 15) != src_bl0
            {
                return None;
            }
        }
    }

    let face_bl = (out_light0 & 15).max(src_bl0);
    let face_sk = out_light0 >> 4;
    let face_light = Light(face_bl | (face_sk << 4));
    let origin = position(slice, 0, 0, direction);
    Some(Quad {
        positions: rectangle_y(origin, direction, EDGE, EDGE, y_offset),
        direction,
        state_id: b0.state_id,
        tint: tint0,
        flow: [0.0; 2],
        ao: [3; 4],
        block_light: [face_bl; 4],
        sky_light: [face_sk; 4],
        face_light,
        layer,
        diagonal: 0,
        fluid_kind: NO_FLUID,
        flags: tinted_flag(b0),
        reserved: 0,
    })
}

/// Emit the six boundary faces of a uniform, full-cube section without walking
/// all 16 slices. A face is accepted only when the existing full-slice rules
/// prove it is one exact quad, or every adjacent cell fully occludes it. Any
/// mixed occupancy or lighting falls back to the ordinary greedy mesher.
fn try_uniform_boundary_box<B: BorderStates, S: QuadSink>(
    block: Block,
    blocks: &[Block; SECTION_CELLS],
    borders: &B,
    scratch: &mut MesherScratch,
    any_same_state_cull: bool,
    y_offset: f32,
    quads: &mut S,
) -> bool {
    if block.flags & OPAQUE == 0
        || block.occlusion & ALL_FACES != ALL_FACES
        || block.fluid() != NO_FLUID
        || block.flags & SAME_STATE_CULL != 0
    {
        return false;
    }

    let directions = [
        Direction::Down,
        Direction::Up,
        Direction::North,
        Direction::South,
        Direction::West,
        Direction::East,
    ];
    let mut faces = [None; 6];
    let mut fallback_rows = [[0u16; EDGE]; 6];
    let mut has_fallback = [false; 6];
    for (index, direction) in directions.into_iter().enumerate() {
        let slice = if direction.step() < 0 { 0 } else { EDGE - 1 };
        if let Some(face) = try_uniform_full_slice(
            blocks, &scratch.occ, &scratch.light, direction, slice, any_same_state_cull, y_offset,
        ) {
            faces[index] = Some(face);
            continue;
        }

        // Visibility of the boundary slice doubles as the fully-occluded
        // test: an all-zero mask means every adjacent cell occludes.
        let (pad_s, pad_u, pad_v, pad_step) = DIR_PAD_STRIDES[direction as usize];
        let pad_origin = (PAD_SLICE + PAD_EDGE + 1) as isize + slice as isize * pad_s;
        let base = pad_origin + pad_step;
        let opp_bit = direction.opposite().bit();
        let mut vis_rows = [0u16; EDGE];
        for (v, vis_row) in vis_rows.iter_mut().enumerate() {
            for u in 0..EDGE {
                let idx = (base + v as isize * pad_v + u as isize * pad_u) as usize;
                if scratch.occ[idx] & opp_bit == 0 {
                    *vis_row |= 1 << u;
                }
            }
        }
        if vis_rows.iter().any(|&row| row != 0) {
            has_fallback[index] = true;
            fallback_rows[index] = vis_rows;
        }
    }

    let ctx = SliceCtx {
        blocks,
        borders,
        any_same_state_cull,
        y_offset,
        missing_occ: scratch.occ_missing,
    };
    for (index, direction) in directions.into_iter().enumerate() {
        if has_fallback[index] {
            let slice = if direction.step() < 0 { 0 } else { EDGE - 1 };
            greedy_slice(&ctx, scratch, direction, slice, fallback_rows[index], quads);
        } else if let Some(face) = faces[index] {
            quads.push(face);
        }
    }
    true
}

struct SliceCtx<'a, B> {
    blocks: &'a [Block; SECTION_CELLS],
    borders: &'a B,
    any_same_state_cull: bool,
    y_offset: f32,
    /// Occupancy byte of the missing-neighbour cell, for the AO gate's
    /// one-plane-beyond-the-pad read.
    missing_occ: u8,
}

/// Per-slice addressing constants shared by the greedy passes: padded and
/// section strides plus the border/cull flags for one face direction.
struct SliceGeom {
    pad_origin: isize,
    pad_u: isize,
    pad_v: isize,
    pad_step: isize,
    sec_origin: usize,
    sec_u: usize,
    sec_v: usize,
    sec_step: isize,
    on_border: bool,
    opp_bit: u8,
}

impl SliceGeom {
    fn new(direction: Direction, slice: usize) -> Self {
        let dir_idx = direction as usize;
        let (pad_s, pad_u, pad_v, pad_step) = DIR_PAD_STRIDES[dir_idx];
        let (sec_s, sec_u, sec_v, sec_step) = DIR_SEC_STRIDES[dir_idx];
        Self {
            pad_origin: (PAD_SLICE + PAD_EDGE + 1) as isize + slice as isize * pad_s,
            pad_u,
            pad_v,
            pad_step,
            sec_origin: slice * sec_s,
            sec_u,
            sec_v,
            sec_step,
            on_border: if direction.step() < 0 {
                slice == 0
            } else {
                slice == EDGE - 1
            },
            opp_bit: direction.opposite().bit(),
        }
    }
}

/// Addressing for one candidate face cell inside a slice, with the padded
/// grids its cull check and shading read.
#[derive(Clone, Copy)]
struct SliceCell<'a> {
    block: Block,
    sec_idx: usize,
    pad_idx: usize,
    u: usize,
    v: usize,
    occ: &'a [u8; PAD_CELLS],
    light: &'a [u8; PAD_CELLS],
}

#[inline(always)]
fn tinted_tint(block: Block) -> u32 {
    if block.flags & TINTED != 0 {
        block.tint
    } else {
        0
    }
}

#[inline(always)]
fn tinted_flag(block: Block) -> u8 {
    if block.flags & TINTED != 0 {
        QUAD_TINTED
    } else {
        0
    }
}

/// Merge payload for one visible cube face: material, tint, layer, flags and
/// the packed four-corner shading word.
#[inline(always)]
fn cube_face(block: Block, shade_bits: u64) -> PackedFace {
    PackedFace::new(block.state_id, tinted_tint(block), solid_layer(block), tinted_flag(block), shade_bits)
}

/// True when the face at `cell` is culled because the cell one step outward
/// shares its state and both carry `SAME_STATE_CULL`.
#[inline(always)]
fn culled_by_same_state<B: BorderStates>(
    ctx: &SliceCtx<'_, B>,
    geom: &SliceGeom,
    cell: SliceCell<'_>,
    slice: usize,
    direction: Direction,
) -> bool {
    if !(ctx.any_same_state_cull && (cell.block.flags & SAME_STATE_CULL) != 0) {
        return false;
    }
    let next_pad = cell.pad_idx.wrapping_add_signed(geom.pad_step);
    // SAFETY: cell.pad_idx is interior (1..=16)^3 so next_pad is in 0..PAD_CELLS.
    if (unsafe { *cell.occ.get_unchecked(next_pad) } & SAME_STATE_CULL) == 0 {
        return false;
    }
    let next_state = if geom.on_border {
        let p = position(slice, cell.u, cell.v, direction);
        ctx.borders
            .border_state_id(direction, p[0] as usize, p[1] as usize, p[2] as usize)
    } else {
        ctx.blocks[(cell.sec_idx as isize + geom.sec_step) as usize].state_id
    };
    next_state == cell.block.state_id
}

/// The packed four-corner shading word for one visible face cell, or `None`
/// when same-state culling drops the face entirely.
#[inline(always)]
fn cell_shade_bits<B: BorderStates>(
    ctx: &SliceCtx<'_, B>,
    geom: &SliceGeom,
    cell: SliceCell<'_>,
    slice: usize,
    direction: Direction,
) -> Option<u64> {
    if culled_by_same_state(ctx, geom, cell, slice, direction) {
        return None;
    }
    let missing_gate = if occ_gate_open(ctx.missing_occ) {
        0b1111
    } else {
        0
    };
    // SAFETY: cell.pad_idx is an interior padded cell (1..=16)^3, and when
    // `!geom.on_border` the cell two steps along `geom.pad_step` plus ±u/±v
    // stays inside the `(EDGE + 2)^3` single-halo pad.
    Some(unsafe {
        shade_fast(
            cell.occ,
            cell.light,
            cell.pad_idx,
            PadStrides {
                step: geom.pad_step,
                u: geom.pad_u,
                v: geom.pad_v,
            },
            geom.opp_bit,
            geom.on_border,
            missing_gate,
        )
    })
}

/// Adjacent-free slices emit only 1x1 quads: build a per-row position template
/// once and stamp `u` per face, exactly reproducing the original per-cell
/// rectangle math including the deferred `y_offset` rounding order.
fn emit_isolated_quads<B: BorderStates, S: QuadSink>(
    ctx: &SliceCtx<'_, B>,
    geom: &SliceGeom,
    scratch: &MesherScratch,
    direction: Direction,
    slice: usize,
    vis_rows: [u16; EDGE],
    quads: &mut S,
) {
    let blocks = ctx.blocks;
    let occ = &*scratch.occ;
    let light = &*scratch.light;
    let (u_ax, v_ax) = direction.tangents();
    let axis = direction.axis();
    let pos_step = i32::from(direction.step() > 0);
    // When u maps to the Y axis (North/East) the template must not fold in
    // y_offset: the original order is `(u + cu) + y_offset`, so y_offset is
    // added only after stamping `u` to keep float rounding identical.
    let tpl_y_off = if u_ax == 1 { 0.0 } else { ctx.y_offset };
    for (v, &vis_row) in vis_rows.iter().enumerate() {
        let mut row = vis_row;
        if row == 0 {
            continue;
        }
        let mut tpl = [[0.0f32; 3]; 4];
        for (c, &(cu, cv)) in CORNERS.iter().enumerate() {
            let mut q = [0i32; 3];
            q[axis] = slice as i32 + pos_step;
            q[u_ax] = cu;
            q[v_ax] = v as i32 + cv;
            tpl[c] = [q[0] as f32, q[1] as f32 + tpl_y_off, q[2] as f32];
        }
        let pad_row = geom.pad_origin + v as isize * geom.pad_v;
        let sec_row = geom.sec_origin + v * geom.sec_v;
        while row != 0 {
            let u = row.trailing_zeros() as usize;
            row &= row - 1;
            let sec_idx = sec_row + u * geom.sec_u;
            // SAFETY: slice, u, v in 0..16 guarantees sec_idx in 0..4096.
            let block = unsafe { *blocks.get_unchecked(sec_idx) };
            let pad_idx = (pad_row + u as isize * geom.pad_u) as usize;
            let cell = SliceCell { block, sec_idx, pad_idx, u, v, occ, light };
            let Some(shade_bits) = cell_shade_bits(ctx, geom, cell, slice, direction) else {
                continue;
            };
            let mut positions = tpl;
            let uf = u as f32;
            for c in positions.iter_mut() {
                c[u_ax] += uf;
            }
            if u_ax == 1 {
                for c in positions.iter_mut() {
                    c[1] += ctx.y_offset;
                }
            }
            let f0 = shade_bits & 0xfff;
            let flat = ((shade_bits >> 12) & 0xfff) == f0
                && ((shade_bits >> 24) & 0xfff) == f0
                && ((shade_bits >> 36) & 0xfff) == f0;
            if flat {
                let f = shade_fields(shade_bits);
                quads.push(Quad {
                    positions,
                    direction,
                    state_id: block.state_id,
                    tint: tinted_tint(block),
                    flow: [0.0; 2],
                    ao: f.ao,
                    block_light: f.block_light,
                    sky_light: f.sky_light,
                    face_light: f.face_light,
                    layer: solid_layer(block),
                    diagonal: f.diagonal,
                    fluid_kind: NO_FLUID,
                    flags: tinted_flag(block),
                    reserved: 0,
                });
            } else {
                quads.push(cube_face(block, shade_bits).quad(direction, positions));
            }
        }
    }
}

#[inline(always)]
fn greedy_slice<B: BorderStates, S: QuadSink>(
    ctx: &SliceCtx<'_, B>,
    scratch: &mut MesherScratch,
    direction: Direction,
    slice: usize,
    mut vis_rows: [u16; EDGE],
    quads: &mut S,
) {
    let blocks = ctx.blocks;
    let geom = SliceGeom::new(direction, slice);

    let occ = &*scratch.occ;
    let light = &*scratch.light;

    if vis_rows == [u16::MAX; EDGE] {
        if let Some(quad) = try_uniform_full_slice(
            blocks, occ, light, direction, slice, ctx.any_same_state_cull, ctx.y_offset,
        ) {
            quads.push(quad);
            return;
        }
    }

    let mut adj = 0u16;
    for v in 0..EDGE {
        let r = vis_rows[v];
        adj |= r & (r >> 1);
        if v + 1 < EDGE {
            adj |= r & vis_rows[v + 1];
        }
    }
    if adj == 0 {
        emit_isolated_quads(ctx, &geom, scratch, direction, slice, vis_rows, quads);
        return;
    }

    let face_mask = &mut scratch.face_mask;

    for (v, vis_row) in vis_rows.iter_mut().enumerate() {
        let mut row = *vis_row;
        if row == 0 {
            continue;
        }
        let pad_row = geom.pad_origin + v as isize * geom.pad_v;
        let sec_row = geom.sec_origin + v * geom.sec_v;
        let mask_row = v * EDGE;
        let mut active = row;
        while row != 0 {
            let u = row.trailing_zeros() as usize;
            row &= row - 1;
            let sec_idx = sec_row + u * geom.sec_u;
            // SAFETY: slice, u, v in 0..16 guarantees sec_idx in 0..4096.
            let block = unsafe { *blocks.get_unchecked(sec_idx) };
            let pad_idx = (pad_row + u as isize * geom.pad_u) as usize;
            let cell = SliceCell { block, sec_idx, pad_idx, u, v, occ, light };
            let Some(shade_bits) = cell_shade_bits(ctx, &geom, cell, slice, direction) else {
                active &= !(1u16 << u);
                continue;
            };
            // SAFETY: v in 0..16 and u in 0..16 so mask_row + u < 256.
            unsafe {
                *face_mask.get_unchecked_mut(mask_row + u) = cube_face(block, shade_bits);
            }
        }
        *vis_row = active;
    }

    for v in 0..EDGE {
        let mut row = vis_rows[v];
        while row != 0 {
            let u = row.trailing_zeros() as usize;
            let index = v * EDGE + u;
            // SAFETY: v, u in 0..16 so index < 256.
            let face = unsafe { *face_mask.get_unchecked(index) };
            let width = if face.can_merge_u() {
                let max_w = (!(row >> u)).trailing_zeros() as usize;
                let mut w = 1;
                while w < max_w && unsafe { *face_mask.get_unchecked(index + w) } == face {
                    w += 1;
                }
                w
            } else {
                1
            };
            let span_mask = (((1u32 << width) - 1) << u) as u16;
            let mut height = 1;
            if face.can_merge_v() {
                while v + height < EDGE {
                    if (vis_rows[v + height] & span_mask) != span_mask {
                        break;
                    }
                    let start = index + height * EDGE;
                    let mut all_eq = true;
                    for k in 0..width {
                        // SAFETY: v + height < 16 and u + width <= 16.
                        if unsafe { *face_mask.get_unchecked(start + k) } != face {
                            all_eq = false;
                            break;
                        }
                    }
                    if !all_eq {
                        break;
                    }
                    height += 1;
                }
            }
            let clear = !span_mask;
            for vis_row in &mut vis_rows[v..v + height] {
                *vis_row &= clear;
            }
            row &= clear;
            let origin = position(slice, u, v, direction);
            quads.push(face.quad(
                direction,
                rectangle_y(origin, direction, width, height, ctx.y_offset),
            ));
        }
    }
}

fn mesh_cubes_fast<B: BorderStates, S: QuadSink>(
    blocks: &[Block; SECTION_CELLS],
    borders: &B,
    scratch: &mut MesherScratch,
    scan: InteriorScan,
    y_offset: f32,
    quads: &mut S,
) {
    if let Some(block) = scan.uniform {
        if try_uniform_boundary_box(block, blocks, borders, scratch, scan.any_same_state_cull, y_offset, quads) {
            return;
        }
    }
    let ctx = SliceCtx {
        blocks,
        borders,
        any_same_state_cull: scan.any_same_state_cull,
        y_offset,
        missing_occ: scratch.occ_missing,
    };
    // Without partial occlusion every direction shares the fully-occluding
    // row 0 of `occ_rows`; with it each direction reads its own row.
    let occ_row = |direction: Direction| {
        if scan.any_partial_occ {
            direction as usize
        } else {
            0
        }
    };
    mesh_cardinal_direction(&ctx, scratch, Direction::Down, occ_row(Direction::Up), quads);
    mesh_cardinal_direction(&ctx, scratch, Direction::Up, occ_row(Direction::Down), quads);
    mesh_cardinal_direction(&ctx, scratch, Direction::North, occ_row(Direction::South), quads);
    mesh_cardinal_direction(&ctx, scratch, Direction::South, occ_row(Direction::North), quads);
    mesh_instrip_direction(&ctx, scratch, Direction::West, occ_row(Direction::East), quads);
    mesh_instrip_direction(&ctx, scratch, Direction::East, occ_row(Direction::West), quads);
}

/// [`pack_strips4`] variant selected by the face orientation: Y faces pack
/// four consecutive rows, Z faces pack rows `EDGE` apart.
#[inline(always)]
fn pack_occ_strips(rows: &[u16], base: usize, step_packed: bool) -> u64 {
    if step_packed {
        pack_strips4_step(rows, base)
    } else {
        pack_strips4(rows, base)
    }
}

/// Culls and meshes one axis-crossing direction (Down/Up/North/South) over
/// all `EDGE` slices. `occ_rows` is the `occ_rows` table index holding the
/// neighbouring strip's occlusion masks; the section shell supplies the
/// border lanes at the section edge.
fn mesh_cardinal_direction<B: BorderStates, S: QuadSink>(
    ctx: &SliceCtx<'_, B>,
    scratch: &mut MesherScratch,
    direction: Direction,
    occ_rows: usize,
    quads: &mut S,
) {
    // (border lane origin, lane stride, neighbour strip delta, stepped
    // packing, transpose before meshing) per direction.
    let (border_origin, lane_step, row_delta, step_packed, transpose) = match direction {
        Direction::Down => (PAD_EDGE + 1, PAD_EDGE, -(EDGE as isize), false, false),
        Direction::Up => ((PAD_EDGE - 1) * PAD_SLICE + PAD_EDGE + 1, PAD_EDGE, EDGE as isize, false, true),
        Direction::North => (PAD_SLICE + 1, PAD_SLICE, -1, true, true),
        Direction::South => (PAD_SLICE + (PAD_EDGE - 1) * PAD_EDGE + 1, PAD_SLICE, 1, true, false),
        _ => unreachable!(),
    };
    let opp_bit = direction.opposite().bit();
    let edge_slice = if direction.step() < 0 { 0 } else { EDGE - 1 };
    let occ_rows = scratch.occ_rows[occ_rows];

    // Border occlusion packed four strips per word.
    let mut border4 = [0u64; 4];
    for (g, word) in border4.iter_mut().enumerate() {
        *word = border_lane4(&scratch.occ, border_origin + g * 4 * lane_step, lane_step, opp_bit);
    }

    for slice in 0..EDGE {
        let mut vis_rows = [0u16; EDGE];
        let mut any = 0u64;
        for (g, &border) in border4.iter().enumerate() {
            let strip = if step_packed {
                4 * g * EDGE + slice
            } else {
                slice * EDGE + 4 * g
            };
            let cube4 = pack_occ_strips(&scratch.cube_rows, strip, step_packed);
            let occ4 = if slice == edge_slice {
                border
            } else {
                pack_occ_strips(&occ_rows, (strip as isize + row_delta) as usize, step_packed)
            };
            let v4 = cube4 & !occ4;
            any |= v4;
            store_strips4(&mut vis_rows, 4 * g, v4);
        }
        if any != 0 {
            let rows = if transpose {
                transpose_16x16(vis_rows)
            } else {
                vis_rows
            };
            greedy_slice(ctx, scratch, direction, slice, rows, quads);
        }
    }
}

/// Culls and meshes one in-strip direction (West/East): the occluder of cell
/// x is its x-neighbour, so visibility is `cube4 & !(shifted occ4 | border4)`
/// per y row, transposed into per-x slice masks for the greedy pass.
fn mesh_instrip_direction<B: BorderStates, S: QuadSink>(
    ctx: &SliceCtx<'_, B>,
    scratch: &mut MesherScratch,
    direction: Direction,
    occ_rows: usize,
    quads: &mut S,
) {
    let west = direction.step() < 0;
    let opp_bit = direction.opposite().bit();
    let occ_adj = scratch.occ_rows[occ_rows];
    let mut by_x = [[0u16; EDGE]; EDGE];
    let mut active_x = 0u16;
    for (y, _) in scratch.cube_rows.as_chunks::<EDGE>().0.iter().enumerate() {
        let pad_y = (y + 1) * PAD_SLICE + if west { 0 } else { PAD_EDGE - 1 };
        let base = y * EDGE;
        let mut raw = [0u16; EDGE];
        let mut row_any = 0u64;
        for g in 0..4 {
            let mut border4 = 0u64;
            for (k, z) in (4 * g..4 * g + 4).enumerate() {
                let bit = u64::from((scratch.occ[pad_y + (z + 1) * PAD_EDGE] & opp_bit) != 0);
                border4 |= bit << if west { 16 * k } else { 16 * k + 15 };
            }
            let cube4 = pack_strips4(&scratch.cube_rows, base + 4 * g);
            let occ4 = pack_strips4(&occ_adj, base + 4 * g);
            // Lane masks stop bits crossing strip boundaries; `border4`
            // carries the one-block neighbour border folded into the word.
            let blocked = if west {
                (occ4 << 1) & LANES_HIGH
            } else {
                (occ4 >> 1) & LANES_LOW
            };
            let v4 = cube4 & !(blocked | border4);
            row_any |= v4;
            store_strips4(&mut raw, 4 * g, v4);
        }
        if row_any != 0 {
            let row_mask = fold_strips4(row_any);
            active_x |= row_mask;
            let t = transpose_16x16(raw);
            let mut m = row_mask;
            while m != 0 {
                let x = m.trailing_zeros() as usize;
                m &= m - 1;
                by_x[x][y] = t[x];
            }
        }
    }
    while active_x != 0 {
        let x = active_x.trailing_zeros() as usize;
        active_x &= active_x - 1;
        let rows = if west {
            by_x[x]
        } else {
            transpose_16x16(by_x[x])
        };
        greedy_slice(ctx, scratch, direction, x, rows, quads);
    }
}

#[inline(always)]
fn fluid_level(block: Block) -> u8 {
    if block.flags & WATERLOGGED != 0 {
        0
    } else {
        block.fluid_level
    }
}

/// Height shared by the four cells meeting at this horizontal corner. Integer
/// accumulation keeps the interpolation order independent across section seams.
///
/// Bounds invariant: `base_idx` corresponds to `(px, py, pz)` with `px, pz in 1..=17`
/// and `py in 1..=16`, so `idx` in `{base_idx - 19, base_idx - 1, base_idx - 18, base_idx}`
/// and `idx + PAD_SLICE` are all strictly less than `PAD_CELLS`.
#[inline(always)]
fn fluid_corner_fast(fluid: &[u8; PAD_CELLS], base_idx: usize, kind: u8) -> f32 {
    let mut amount_sum = 0u32;
    let mut weight_sum = 0u32;
    let offsets = [
        base_idx - 1 - PAD_EDGE,
        base_idx - 1,
        base_idx - PAD_EDGE,
        base_idx,
    ];
    for idx in offsets {
        debug_assert!(idx + PAD_SLICE < PAD_CELLS);
        let f = fluid[idx];
        if (f & 3) == kind {
            if (fluid[idx + PAD_SLICE] & 3) == kind {
                return 1.0;
            }
            let amount = u32::from((f >> 2) & 0xf);
            let weight = if amount == 8 { 10 } else { 1 };
            amount_sum += amount * weight;
            weight_sum += weight;
        } else if !neighbour_skips_weight(f) {
            // Vanilla `LiquidBlockRenderer.getHeight`: an `isSolid()` block is
            // skipped outright, while air, a plant and another fluid type all
            // fold in a zero-height weight.
            weight_sum += 1;
        }
    }
    amount_sum as f32 / (weight_sum * 9) as f32
}

/// `true` when a non-matching `fluid` pad byte names a neighbour that must not
/// contribute a corner weight at all: Vanilla skips exactly the `isSolid()`
/// states, and [`FLUID_PAD_SOLID`] carries that answer for dry blocks and for
/// solid blocks that still hold a fluid. Anything else — air, a plant, another
/// fluid — weighs in with a zero height. `occ` is deliberately not consulted:
/// the full-cube occlusion mask is a face-culling fact, not the
/// `calculateSolid` shape bound.
#[inline(always)]
fn neighbour_skips_weight(pad: u8) -> bool {
    (pad & FLUID_PAD_SOLID) != 0
}

/// 2D greedy merge of one slice's flat fluid faces: the classic
/// take-lowest, extend-width, extend-height loop over `slots`, which is
/// indexed in the face's `(v, u)` tangent order (Down is `[z][x]`, Up is
/// `[x][z]`). Rectangles grow only across cells carrying the identical
/// [`FlatFluidFace`], so every emitted quad equals the exact union of the
/// per-cell faces it replaces — same positions, corner heights, flow,
/// material and four-corner shading.
fn merge_flat_fluid_faces<S: QuadSink>(
    slots: &mut [Option<FlatFluidFace>; FACE_CELLS],
    direction: Direction,
    slice: usize,
    y_offset: f32,
    quads: &mut S,
) {
    let yf = slice as f32;
    for v in 0..EDGE {
        for u in 0..EDGE {
            let index = v * EDGE + u;
            let Some(face) = slots[index] else {
                continue;
            };
            let width = if face.can_merge_u() {
                let mut w = 1;
                while u + w < EDGE && slots[v * EDGE + u + w] == Some(face) {
                    w += 1;
                }
                w
            } else {
                1
            };
            let mut height = 1;
            if face.can_merge_v() {
                'grow: while v + height < EDGE {
                    let row = (v + height) * EDGE + u;
                    for k in 0..width {
                        if slots[row + k] != Some(face) {
                            break 'grow;
                        }
                    }
                    height += 1;
                }
            }
            for dv in 0..height {
                slots[(v + dv) * EDGE + u..(v + dv) * EDGE + u + width].fill(None);
            }
            let origin = position(slice, u, v, direction);
            let mut positions = rectangle(origin, direction, width, height);
            for vertex in &mut positions {
                if vertex[1] > yf {
                    vertex[1] = yf + face.height + y_offset;
                } else {
                    vertex[1] += y_offset;
                }
            }
            quads.push(face.quad(direction, positions));
        }
    }
}

/// Per-cell fluid surface data gathered before face emission.
struct FluidCell {
    block: Block,
    pad_idx: usize,
    kind: u8,
    h: [[f32; 2]; 2],
    flow: [f32; 2],
    flat_top: bool,
    vis_mask: u8,
    p: [i32; 3],
    yf: f32,
    tint: u32,
    flags: u8,
}

/// (pad offset, own occ bit, neighbor occ bit, result bit) for the five
/// fluid directions that occlude on both the cell and the neighbor, in
/// `Direction::ALL` bit order skipping Up (handled via `same_above`).
const FLUID_SIDE_DIRS: [(isize, u8, u8, u8); 5] = [
    (-(PAD_SLICE as isize), 1, 2, 1 << 0),
    (-(PAD_EDGE as isize), 4, 8, 1 << 2),
    (PAD_EDGE as isize, 8, 4, 1 << 3),
    (-1, 16, 32, 1 << 4),
    (1, 32, 16, 1 << 5),
];

/// Neighbor visibility mask and same-above flag for one fluid cell.
///
/// Bounds invariant: `pad_idx` is an interior padded cell (1..=16)^3 so all six
/// face neighbors are in `0..PAD_CELLS`.
#[inline(always)]
fn fluid_vis_mask(
    occ: &[u8; PAD_CELLS],
    fluid: &[u8; PAD_CELLS],
    pad_idx: usize,
    kind: u8,
    b_occ: u8,
) -> (u8, bool) {
    let up_same = (fluid[pad_idx + PAD_SLICE] & 3) == kind;
    let mut m = 0u8;
    if !up_same && (b_occ & (1 << 1)) == 0 {
        m |= 1 << 1;
    }
    for &(off, own, nbr, bit) in &FLUID_SIDE_DIRS {
        let n = (pad_idx as isize + off) as usize;
        if (fluid[n] & 3) != kind && (b_occ & own) == 0 && (occ[n] & nbr) == 0 {
            m |= bit;
        }
    }
    (m, up_same)
}

/// Corner heights, flow vector, and flat-top flag for a fluid cell. Clears the
/// Up bit of `vis_mask` when a flat full-height top is covered by a solid
/// above; returns `None` when nothing remains visible.
///
/// Bounds invariant: `pad_idx` is an interior padded cell (1..=16)^3.
#[inline(always)]
fn fluid_surface(
    occ: &[u8; PAD_CELLS],
    fluid: &[u8; PAD_CELLS],
    pad_idx: usize,
    kind: u8,
    same_above: bool,
    vis_mask: &mut u8,
) -> Option<([[f32; 2]; 2], [f32; 2], bool)> {
    let (h, flow) = if same_above {
        ([[1.0f32; 2]; 2], [0.0f32; 2])
    } else {
        // `pad_idx` has (px, py, pz) in (1..=16)^3 so the four corner probes
        // and the up neighbor stay inside the padded grid.
        let h = [
            [
                fluid_corner_fast(fluid, pad_idx, kind),
                fluid_corner_fast(fluid, pad_idx + 1, kind),
            ],
            [
                fluid_corner_fast(fluid, pad_idx + PAD_EDGE, kind),
                fluid_corner_fast(fluid, pad_idx + PAD_EDGE + 1, kind),
            ],
        ];
        if h[0][0] == 1.0
            && h[0][1] == 1.0
            && h[1][0] == 1.0
            && h[1][1] == 1.0
            && (occ[pad_idx + PAD_SLICE] & (1 << 0)) != 0
        {
            *vis_mask &= !(1 << 1);
            if *vis_mask == 0 {
                return None;
            }
        }
        let flow = [
            ((h[0][0] - h[0][1]) + (h[1][0] - h[1][1])) * 0.5,
            ((h[0][0] - h[1][0]) + (h[0][1] - h[1][1])) * 0.5,
        ];
        (h, flow)
    };
    // Mergeable only when all four corner heights are equal: a sloped top or
    // bottom face can never share a coplanar quad.
    let flat_top = h[0][0] == h[0][1] && h[0][0] == h[1][0] && h[0][0] == h[1][1];
    Some((h, flow, flat_top))
}

/// Vanilla `LiquidBlockRenderer.getLightColor(level, pos)`: the one
/// `(block, sky)` pair a fluid face writes to all four of its vertices,
/// `max`-ed over the cell and the cell **above** — or, for the `-Y` face, over
/// the cell and the cell below (`getLightColor(level, pos.below())`).
///
/// `LiquidBlockRenderer` never runs `ModelBlockRenderer$AmbientOcclusionFace`:
/// it passes a single `light` to every `vertex(...)` call of a face, so a
/// fluid corner keeps the open level and never darkens against a neighbour.
///
/// Bounds invariant: `pad_idx` is an interior padded cell `(1..=16)^3`, so the
/// probe on either vertical side is inside `0..PAD_CELLS`.
#[inline(always)]
fn fluid_face_light(light: &[u8; PAD_CELLS], pad_idx: usize, direction: Direction) -> Light {
    let own = light[pad_idx];
    let other_idx = if direction == Direction::Down {
        pad_idx - PAD_SLICE
    } else {
        pad_idx + PAD_SLICE
    };
    let other = light[other_idx];
    Light((own & 15).max(other & 15) | (((own >> 4).max(other >> 4)) << 4))
}

/// Four-corner shade word for one fluid face: the vanilla single light on
/// every corner and no diagonal split, in the packed layout [`shade_fields`]
/// decodes.
///
/// Bounds invariant: `pad_idx` is an interior padded cell `(1..=16)^3`.
#[inline(always)]
fn fluid_face_shade(light: &[u8; PAD_CELLS], pad_idx: usize, direction: Direction) -> u64 {
    let l = fluid_face_light(light, pad_idx, direction).0;
    let corner = u64::from(l) | (u64::from(AO_LEVEL_OPEN) << 8);
    corner | (corner << 12) | (corner << 24) | (corner << 36) | (u64::from(l) << 48)
}

impl FluidCell {
    /// Emits every visible face direction of this cell, deferring flat
    /// top/bottom faces to the per-slice greedy merge buffers.
    fn emit<S: QuadSink>(
        &self,
        light: &[u8; PAD_CELLS],
        y_offset: f32,
        down: (&mut [Option<FlatFluidFace>; FACE_CELLS], &mut bool),
        up: (&mut [Option<FlatFluidFace>; FACE_CELLS], &mut bool),
        quads: &mut S,
    ) {
        let (down_faces, has_down) = down;
        let (up_faces, has_up) = up;
        let x = self.p[0] as usize;
        let z = self.p[2] as usize;
        let mut vm = self.vis_mask;
        while vm != 0 {
            let d = vm.trailing_zeros() as usize;
            vm &= vm - 1;
            let direction = Direction::ALL[d];
            let s = fluid_face_shade(light, self.pad_idx, direction);
            // The merge is compiled out of `cfg(test)` builds: the scalar
            // oracle in tests.rs emits per-cell faces and the parity asserts
            // compare bit-identical quad streams, so unit-test builds keep the
            // unmerged per-cell path while shipped builds (and integration
            // tests, which link the normally-compiled crate) exercise the
            // greedy merge.
            if cfg!(not(test)) && self.flat_top && d <= Direction::Up as usize {
                // Flat top/bottom face: defer to the slice greedy merge,
                // keyed on the full face payload so only identical surfaces
                // share a quad.
                let face = FlatFluidFace {
                    state_id: self.block.state_id,
                    tint: self.tint,
                    shade: s,
                    height: self.h[0][0],
                    flow: self.flow,
                    kind: self.kind,
                    flags: self.flags,
                };
                if direction == Direction::Down {
                    down_faces[z * EDGE + x] = Some(face);
                    *has_down = true;
                } else {
                    up_faces[x * EDGE + z] = Some(face);
                    *has_up = true;
                }
                continue;
            }
            let mut positions = rectangle(self.p, direction, 1, 1);
            for vertex in &mut positions {
                if vertex[1] > self.yf {
                    let local_y = self.yf
                        + self.h[(vertex[2] as i32 - z as i32) as usize]
                            [(vertex[0] as i32 - x as i32) as usize];
                    vertex[1] = local_y + y_offset;
                } else {
                    vertex[1] += y_offset;
                }
            }
            let f = shade_fields(s);
            quads.push(Quad {
                positions,
                direction,
                state_id: self.block.state_id,
                tint: self.tint,
                flow: self.flow,
                ao: f.ao,
                block_light: f.block_light,
                sky_light: f.sky_light,
                face_light: f.face_light,
                layer: Layer::Fluid,
                diagonal: f.diagonal,
                fluid_kind: self.kind,
                flags: self.flags,
                reserved: 0,
            });
        }
    }
}

fn mesh_fluids_fast<S: QuadSink>(
    blocks: &[Block; SECTION_CELLS],
    scratch: &MesherScratch,
    y_offset: f32,
    quads: &mut S,
) {
    let occ = &*scratch.occ;
    let light = &*scratch.light;
    let fluid = &*scratch.fluid;

    // Flat +/-Y faces gather per slice for the greedy merge below, indexed in
    // each direction's (v, u) tangent order. The merge clears every occupied
    // slot, so both buffers are all-`None` again after each slice and are
    // reused across all `EDGE` y rows instead of rebuilt per row.
    let mut down_faces: [Option<FlatFluidFace>; FACE_CELLS] = [None; FACE_CELLS];
    let mut up_faces: [Option<FlatFluidFace>; FACE_CELLS] = [None; FACE_CELLS];
    for y in 0..EDGE {
        let row_y = y * EDGE;
        if scratch.fluid_rows[row_y..row_y + EDGE]
            .iter()
            .all(|&m| m == 0)
        {
            continue;
        }
        let pad_y = (y + 1) * PAD_SLICE;
        let sec_y = y * FACE_CELLS;
        let mut has_down = false;
        let mut has_up = false;
        for z in 0..EDGE {
            let mut fm = scratch.fluid_rows[row_y + z];
            if fm == 0 {
                continue;
            }
            let pad_row = pad_y + (z + 1) * PAD_EDGE + 1;
            let sec_row = sec_y + z * EDGE;
            while fm != 0 {
                let x = fm.trailing_zeros() as usize;
                fm &= fm - 1;
                // SAFETY: x, y, z in 0..16 so sec_row + x < 4096 and pad_idx is in (1..=16)^3.
                let (block, pad_idx, kind, b_occ) = unsafe {
                    let pad_idx = pad_row + x;
                    (
                        *blocks.get_unchecked(sec_row + x),
                        pad_idx,
                        *fluid.get_unchecked(pad_idx) & 3,
                        *occ.get_unchecked(pad_idx),
                    )
                };

                // `pad_idx` is an interior padded cell (1..=16)^3, so every
                // neighbor probe in the fluid helpers stays in `PAD_CELLS`.
                let (mut vis_mask, same_above) =
                    fluid_vis_mask(occ, fluid, pad_idx, kind, b_occ);
                if vis_mask == 0 {
                    continue;
                }
                let Some((h, flow, flat_top)) = fluid_surface(
                    occ,
                    fluid,
                    pad_idx,
                    kind,
                    same_above,
                    &mut vis_mask,
                ) else {
                    continue;
                };

                let p = [x as i32, y as i32, z as i32];
                let yf = y as f32;
                let tinted = block.flags & FLUID_TINTED != 0;
                let tint = if tinted { block.fluid_tint } else { 0 };
                let flags = (if tinted { QUAD_TINTED } else { 0 })
                    | (if fluid_level(block) >= 8 {
                        QUAD_FALLING
                    } else {
                        0
                    });

                let cell = FluidCell { block, pad_idx, kind, h, flow, flat_top, vis_mask, p, yf, tint, flags };
                cell.emit(
                    light,
                    y_offset,
                    (&mut down_faces, &mut has_down),
                    (&mut up_faces, &mut has_up),
                    quads,
                );
            }
        }
        if has_down {
            merge_flat_fluid_faces(&mut down_faces, Direction::Down, y, y_offset, quads);
        }
        if has_up {
            merge_flat_fluid_faces(&mut up_faces, Direction::Up, y, y_offset, quads);
        }
    }
}

pub(crate) fn mesh_loaded_section<B: BorderStates, S: QuadSink>(
    blocks: &[Block; SECTION_CELLS],
    borders: &B,
    scan: InteriorScan,
    scratch: &mut MesherScratch,
    y_offset: f32,
    quads: &mut S,
) {
    if scan.any_cube {
        mesh_cubes_fast(blocks, borders, scratch, scan, y_offset, quads);
    }
    if scan.any_fluid {
        mesh_fluids_fast(blocks, scratch, y_offset, quads);
    }
}

fn solid_layer(block: Block) -> Layer {
    if block.flags & OPAQUE != 0 {
        Layer::Opaque
    } else if block.flags & CUTOUT != 0 {
        Layer::Cutout
    } else {
        Layer::Translucent
    }
}

fn shape_quad(
    block: Block,
    direction: Direction,
    points: [[f32; 3]; 4],
    light: Light,
    quads: &mut impl QuadSink,
) {
    let layer = solid_layer(block);
    quads.push(Quad {
        positions: points,
        state_id: block.state_id,
        tint: tinted_tint(block),
        flow: [0.0; 2],
        ao: [3; 4],
        block_light: [light.block(); 4],
        sky_light: [light.sky(); 4],
        face_light: light,
        direction,
        layer,
        diagonal: 0,
        fluid_kind: NO_FLUID,
        flags: tinted_flag(block),
        reserved: 0,
    });
}

fn shape_box(
    block: Block,
    cell: [f32; 3],
    min: [f32; 3],
    max: [f32; 3],
    light: Light,
    quads: &mut impl QuadSink,
) {
    for direction in Direction::ALL {
        let axis = direction.axis();
        let (u_axis, v_axis) = direction.tangents();
        let plane = if direction.step() < 0 {
            min[axis]
        } else {
            max[axis]
        };
        let points = CORNERS.map(|(cu, cv)| {
            let mut p = cell;
            p[axis] += plane;
            p[u_axis] += if cu == 0 { min[u_axis] } else { max[u_axis] };
            p[v_axis] += if cv == 0 { min[v_axis] } else { max[v_axis] };
            p
        });
        shape_quad(block, direction, points, light, quads);
    }
}

/// Two crossing diagonal planes (the `CrossPlant` shape), matching Vanilla's
/// `models/block/cross.json` silhouette: two thin planes from `0.8..15.2`
/// model units on the block centre, y-rotated 45° with `rescale: true`, so
/// each plane runs corner-to-corner through `(0.8, 0.8)..(15.2, 15.2)` and
/// `(0.8, 15.2)..(15.2, 0.8)` in model units — a plant never spans the whole
/// `0..1` cell. Quad `a` faces South, its reversed twin faces North, then
/// the same pair on the other diagonal. The official baked catalog replaces
/// this whenever it can resolve the state; this lane stays the last-resort
/// approximation, and it keeps Vanilla's insets so a state without a model is
/// never drawn larger than the real thing.
fn cross_plant_quads(block: Block, cell: [f32; 3], light: Light, quads: &mut impl QuadSink) {
    const CROSS_MIN: f32 = 0.8 / 16.0;
    const CROSS_MAX: f32 = 15.2 / 16.0;
    let a = [
        [cell[0] + CROSS_MIN, cell[1], cell[2] + CROSS_MIN],
        [cell[0] + CROSS_MAX, cell[1], cell[2] + CROSS_MAX],
        [cell[0] + CROSS_MAX, cell[1] + 1.0, cell[2] + CROSS_MAX],
        [cell[0] + CROSS_MIN, cell[1] + 1.0, cell[2] + CROSS_MIN],
    ];
    let b = [
        [cell[0] + CROSS_MIN, cell[1], cell[2] + CROSS_MAX],
        [cell[0] + CROSS_MAX, cell[1], cell[2] + CROSS_MIN],
        [cell[0] + CROSS_MAX, cell[1] + 1.0, cell[2] + CROSS_MIN],
        [cell[0] + CROSS_MIN, cell[1] + 1.0, cell[2] + CROSS_MAX],
    ];
    shape_quad(block, Direction::South, a, light, quads);
    shape_quad(block, Direction::North, [a[3], a[2], a[1], a[0]], light, quads);
    shape_quad(block, Direction::South, b, light, quads);
    shape_quad(block, Direction::North, [b[3], b[2], b[1], b[0]], light, quads);
}

/// Unpacks the two nibble-packed section light bytes at linear cell `index`.
fn cell_light(
    index: usize,
    block_light: &[u8; LIGHT_BYTES],
    sky_light: &[u8; LIGHT_BYTES],
) -> Light {
    let packed = index / 2;
    Light::new(
        if index & 1 == 0 {
            block_light[packed] & 15
        } else {
            block_light[packed] >> 4
        },
        if index & 1 == 0 {
            sky_light[packed] & 15
        } else {
            sky_light[packed] >> 4
        },
    )
}

/// Emit the small set of non-cube state shapes separately. Ordinary cubes
/// still use the unchanged greedy face path above.
fn mesh_non_cube_shapes<S: QuadSink>(
    blocks: &[Block; SECTION_CELLS],
    block_light: &[u8; LIGHT_BYTES],
    sky_light: &[u8; LIGHT_BYTES],
    y_offset: f32,
    replaced_solids: Option<&[u16; FACE_CELLS]>,
    quads: &mut S,
) {
    for (index, &block) in blocks.iter().enumerate() {
        let shape = block.shape();
        if shape == BlockShape::Cube {
            continue;
        }
        let y = index / FACE_CELLS;
        let z = (index % FACE_CELLS) / EDGE;
        let x = index % EDGE;
        if replaced_solids.is_some_and(|rows| rows[y * EDGE + z] & (1 << x) != 0) {
            continue;
        }
        let cell = [x as f32, y as f32 + y_offset, z as f32];
        let light = cell_light(index, block_light, sky_light);
        match shape {
            BlockShape::Cube => unreachable!(),
            BlockShape::CrossPlant => cross_plant_quads(block, cell, light, quads),
            BlockShape::SlabBottom => {
                shape_box(block, cell, [0.0, 0.0, 0.0], [1.0, 0.5, 1.0], light, quads)
            }
            BlockShape::SlabTop => {
                shape_box(block, cell, [0.0, 0.5, 0.0], [1.0, 1.0, 1.0], light, quads)
            }
            BlockShape::Stair => {
                shape_box(block, cell, [0.0, 0.0, 0.0], [1.0, 0.5, 1.0], light, quads);
                shape_box(block, cell, [0.5, 0.5, 0.0], [1.0, 1.0, 1.0], light, quads);
            }
            BlockShape::Torch => {
                shape_box(block, cell, [0.4375, 0.0, 0.4375], [0.5625, 0.625, 0.5625], light, quads)
            }
            BlockShape::FencePost => {
                shape_box(block, cell, [0.375, 0.0, 0.375], [0.625, 1.0, 0.625], light, quads)
            }
            BlockShape::DoorPanel => {
                shape_box(block, cell, [0.0, 0.0, 0.0], [1.0, 1.0, 0.1875], light, quads)
            }
            BlockShape::ThinLayer => {
                let layer = f32::from(block.shape_parameter().clamp(1, 2)) / 16.0;
                shape_box(block, cell, [0.0, 0.0, 0.0], [1.0, layer, 1.0], light, quads);
            }
            BlockShape::BedHalf => {
                shape_box(block, cell, [0.0, 0.0, 0.0], [1.0, 0.5625, 1.0], light, quads)
            }
        }
    }
}

pub(crate) fn mesh_section_with_scratch<S: QuadSink>(
    view: &SectionView<'_>,
    scratch: &mut MesherScratch,
    y_offset: f32,
    quads: &mut S,
) {
    mesh_section_with_replaced_solids(view, scratch, y_offset, None, quads, None);
}

/// [`mesh_section_into`] for a caller that still holds the section's compact
/// [`SectionBlocks`] storage: the pad's interior is classified once per palette
/// entry (O(1) for a uniform section) instead of once per cell.
///
/// `compact` must be the storage `view.blocks` was expanded from — the two are
/// read as the same 4,096 cells.
pub(crate) fn mesh_section_compact_into(
    view: &SectionView<'_>,
    compact: &SectionBlocks,
    out: &mut Vec<Quad>,
) {
    out.clear();
    with_scratch(|scratch| {
        mesh_section_with_replaced_solids(view, scratch, 0.0, None, out, Some(compact));
    });
}

fn mesh_section_with_replaced_solids<S: QuadSink>(
    view: &SectionView<'_>,
    scratch: &mut MesherScratch,
    y_offset: f32,
    replaced_solids: Option<&[u16; FACE_CELLS]>,
    quads: &mut S,
    compact: Option<&SectionBlocks>,
) {
    // Sealed and empty sections skip the interior load, shell fill and greedy
    // pass entirely. `emits_nothing` exits on the first live boundary face, so
    // open sections pay only a couple of cell checks.
    let missing_sealed = matches!(view.missing, MissingNeighbor::Opaque);
    if crate::cull::emits_nothing(
        view.blocks,
        false,
        |direction| match view.borders[direction as usize] {
            Some(border) => border
                .iter()
                .all(|sample| sample.block.occludes(direction.opposite())),
            None => missing_sealed,
        },
        |direction, p| {
            view.borders[direction as usize].map_or_else(
                || view.missing.sample().block,
                |border| border[direction.border_index(p)].block,
            )
        },
    ) {
        return;
    }
    let scan = load_pad(view, scratch, false, compact);
    finish_mesh_section(view, scratch, scan, y_offset, replaced_solids, quads);
}

/// The tail both section entry points share: hand the greedy cube rows the jar
/// models own over to the baked faces, draw the shaped blocks, then run the
/// greedy cube and fluid pass over the already-loaded pad.
fn finish_mesh_section<S: QuadSink>(
    view: &SectionView<'_>,
    scratch: &mut MesherScratch,
    mut scan: InteriorScan,
    y_offset: f32,
    replaced_solids: Option<&[u16; FACE_CELLS]>,
    quads: &mut S,
) {
    if let Some(replaced) = replaced_solids {
        for (cubes, replaced) in scratch.cube_rows.iter_mut().zip(replaced) {
            *cubes &= !replaced;
        }
        scan.uniform = None;
        scan.any_cube = scratch.cube_rows.iter().any(|&row| row != 0);
    }
    if scan.any_shape {
        mesh_non_cube_shapes(view.blocks, view.block_light, view.sky_light, y_offset, replaced_solids, quads);
    }
    if !scan.any_cube && !scan.any_fluid {
        return;
    }
    let borders = SectionViewBorders(view);
    mesh_loaded_section(view.blocks, &borders, scan, scratch, y_offset, quads);
}

/// Mesh the current section into a caller-owned buffer, reusing its allocation
/// across sections while producing the exact same quad stream as
/// [`mesh_section`].
pub(crate) fn mesh_section_into(view: &SectionView<'_>, out: &mut Vec<Quad>) {
    out.clear();
    with_scratch(|scratch| {
        mesh_section_with_scratch(view, scratch, 0.0, out);
    });
}

/// Mesh the current section, including shaped blocks, greedy cube faces and
/// fluids, in stable order.
pub fn mesh_section(view: &SectionView<'_>) -> Vec<Quad> {
    let mut quads = Vec::new();
    mesh_section_into(view, &mut quads);
    quads
}

/// A section-local model face carrying its baked material, UVs, normal and
/// per-corner lighting.
#[derive(Clone, Debug, PartialEq)]
pub struct BakedTerrainFace {
    pub quad: BakedModelQuad,
    pub state_id: u32,
    pub layer: Layer,
    /// Per-corner packed light in quad vertex order — Vanilla's four
    /// `AmbientOcclusionFace.lightmap` entries (audit TM-2).
    pub light: [Light; 4],
    /// Per-corner `AmbientOcclusionFace` shade level (`0..=4`, where `4` is
    /// Vanilla's darkest `0.2`); [`AO_LEVEL_OPEN`] everywhere when the model
    /// sets `ambientocclusion: false`.
    pub ao: [u8; 4],
    pub biome_tint: Option<u32>,
    pub ambient_occlusion: bool,
}

/// The face direction a baked quad is lit as.
///
/// Vanilla reads `BakedQuad.getDirection`; the baked stream carries no
/// direction (audit LGHT-5, still open), so the declared cull face stands in
/// and the dominant normal axis covers quads without one.
fn baked_face_direction(quad: &BakedModelQuad) -> Direction {
    quad.cullface.unwrap_or_else(|| {
        let [x, y, z] = quad.normal.map(f32::abs);
        if y >= x && y >= z {
            if quad.normal[1] >= 0.0 {
                Direction::Up
            } else {
                Direction::Down
            }
        } else if x >= z {
            if quad.normal[0] >= 0.0 {
                Direction::East
            } else {
                Direction::West
            }
        } else if quad.normal[2] >= 0.0 {
            Direction::South
        } else {
            Direction::North
        }
    })
}

/// Per-corner light and AO shade level for one baked quad face.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BakedFaceLighting {
    light: [Light; 4],
    ao: [u8; 4],
}

/// `Block.getLightEmission()` for one meshed cell.
///
/// `ModelBlockRenderer.tesselateBlock` skips AO for emissive blocks outright
/// (`Minecraft.useAmbientOcclusion() && getLightEmission() == 0 &&
/// model.useAmbientOcclusion()`, see [`crate::ambient_occlusion::ao_enabled`]).
/// The fact exists in `assets/block_states_1211.json` (`luminance`) and reaches
/// `client-app`'s block registry, but `section::Block` has no field for it, so
/// the mesher cannot see it: this is the missing link, not a policy choice. It
/// returns `0` so the gate degrades to the model flag, and
/// `tools/vanilla_mesh_shadow_oracle.py` keeps `emissive-blocks-take-ao`
/// reported as blocked on the absent field.
const fn block_light_emission(_block: Block) -> u8 {
    0
}

/// Vanilla `ModelBlockRenderer.tesselateWithAO` for one quad: gather the nine
/// cells `AmbientOcclusionFace.calculate` reads plus the four gate cells beyond
/// them and turn them into four per-corner pairs.
///
/// `quad.positions` must still be block-local (`0..=1`). The flat path
/// (`ambientocclusion: false`, Vanilla's `renderModelFaceFlat`) keeps one light
/// for every corner and no AO shade, which is what the pre-AO code did
/// unconditionally.
/// The pad cells one baked face's AO walk reads: the light byte and the
/// pre-classified AO flags of every padded cell, plus the missing-neighbour
/// policy for the gate plane one step beyond the pad's single halo.
struct AoPad<'a> {
    light: &'a [u8; PAD_CELLS],
    flags: &'a [u8; PAD_CELLS],
    missing_light: u8,
    missing_flags: u8,
}

impl<'a> AoPad<'a> {
    fn new(scratch: &'a MesherScratch, missing: MissingNeighbor) -> Self {
        let (_, missing_light, _) = missing_encoded(missing);
        Self {
            light: &scratch.light,
            flags: &scratch.ao_flags,
            missing_light,
            missing_flags: classify_ao(missing.sample().block),
        }
    }

    /// `(light byte, AO flags)` of one section-local cell.
    ///
    /// A cell one step outside the section on one axis is the pad's halo, which
    /// [`load_section_shell`] filled exactly as [`SectionView::sample`] answers
    /// for it. The AO gate reads one further step along the face normal, past
    /// the single halo, where the missing-neighbour policy decides — the same
    /// policy `view.sample` applies to every position further out.
    #[inline(always)]
    fn at(&self, p: [i32; 3]) -> (u8, u8) {
        match pad_cell(p) {
            Some(idx) => (self.light[idx], self.flags[idx]),
            None => (self.missing_light, self.missing_flags),
        }
    }
}

/// Padded index of a section-local coordinate inside the single halo
/// (`-1..=16` on every axis), `None` outside it.
#[inline(always)]
fn pad_cell(p: [i32; 3]) -> Option<usize> {
    let mut padded = [0usize; 3];
    for (axis, coordinate) in p.into_iter().enumerate() {
        let shifted = coordinate + 1;
        if !(0..PAD_EDGE as i32).contains(&shifted) {
            return None;
        }
        padded[axis] = shifted as usize;
    }
    Some(pad_index(padded[0], padded[1], padded[2]))
}

fn baked_face_lighting(
    pad: &AoPad<'_>,
    quad: &BakedModelQuad,
    local: [i32; 3],
    ambient_occlusion: bool,
    light_emission: u8,
) -> BakedFaceLighting {
    let direction = baked_face_direction(quad);
    let axis = direction.axis();
    let (u_axis, v_axis) = direction.tangents();
    // `gfv.calculateShape`'s `bits[0]`: the quad lies flat on the block's face
    // plane, so the centre sample is the cell in front of the face rather than
    // the block's own cell. Baked positions (`BakedQuad` vertices too) are in
    // block units, so the same `1e-4`/`0.9999` tolerances apply.
    let mut min = f32::INFINITY;
    let mut max = f32::NEG_INFINITY;
    for position in &quad.positions {
        min = min.min(position[axis]);
        max = max.max(position[axis]);
    }
    let on_plane = (max - min).abs() < 1.0e-4
        && (if direction.step() < 0 {
            min < 1.0e-4
        } else {
            max > 0.9999
        });
    // `bits[1]`: the quad does not span the whole face rectangle, so vanilla
    // runs the `SizeInfo` weight blend over the four corners.
    let (mut min_u, mut max_u) = (f32::INFINITY, f32::NEG_INFINITY);
    let (mut min_v, mut max_v) = (f32::INFINITY, f32::NEG_INFINITY);
    for position in &quad.positions {
        min_u = min_u.min(position[u_axis]);
        max_u = max_u.max(position[u_axis]);
        min_v = min_v.min(position[v_axis]);
        max_v = max_v.max(position[v_axis]);
    }
    let spans_face = min_u < 1.0e-4 && max_u > 0.9999 && min_v < 1.0e-4 && max_v > 0.9999;
    let non_cubic = !spans_face;
    let front = direction.offset(local);
    let front_cell = pad.at(front);
    // Vanilla's flat light: the cell in front of an on-plane face, otherwise
    // the block's own cell. The own cell is also the AO brightness base below,
    // so it is read once and only when one of the two paths needs it: an
    // on-plane face that takes the flat path never does.
    let own = if on_plane { None } else { Some(pad.at(local)) };
    let flat_light = Light(match own {
        Some(own) => own.0,
        None => front_cell.0,
    });
    if !ao_enabled(true, light_emission, ambient_occlusion) {
        return BakedFaceLighting {
            light: [flat_light; 4],
            ao: [AO_LEVEL_OPEN; 4],
        };
    }

    // `own` is `Some` exactly when the AO base is the block's own cell.
    let base = if on_plane { front } else { local };
    let base_cell = own.unwrap_or(front_cell);
    let mut step_u = [0; 3];
    step_u[u_axis] = 1;
    let mut step_v = [0; 3];
    step_v[v_axis] = 1;
    let at = |su: i32, sv: i32| -> [i32; 3] {
        [
            base[0] + su * step_u[0] + sv * step_v[0],
            base[1] + su * step_u[1] + sv * step_v[1],
            base[2] + su * step_u[2] + sv * step_v[2],
        ]
    };
    // The three predicates stay apart in the pre-classified byte:
    // `AO_FLAG_COLLISION_FULL` is `isCollisionShapeFullBlock` (the brightness
    // term), and the view-blocking and light-blocking bits compose the diagonal
    // gate only.
    let cell = |p: [i32; 3]| {
        let (light, flags) = pad.at(p);
        ao_cell(light, flags)
    };
    const SIDES: [(i32, i32); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];
    const DIAGONALS: [(i32, i32); 4] = [(-1, -1), (1, -1), (1, 1), (-1, 1)];
    // Vanilla `ModelBlockRenderer$AmbientOcclusionFace` (`gfv$b`): centre light
    // reads the face-front cell when `bits.get(0)` (`on_plane`) or
    // `!frontState.isSolidRender(...)`, otherwise the block's own cell; the
    // brightness term always reads `base`.
    let mut centre = ao_cell(base_cell.0, base_cell.1);
    if on_plane || front_cell.1 & AO_FLAG_VIEW_BLOCKING == 0 {
        centre.light = Light(front_cell.0);
    }
    let samples = face_samples(
        SIDES.map(|(su, sv)| cell(at(su, sv))),
        DIAGONALS.map(|(su, sv)| cell(at(su, sv))),
        // Each gate is the cell one step beyond its side along the face
        // normal. At a section edge that cell is outside the halo and the
        // missing-neighbour policy decides, exactly as it does for the samples.
        SIDES.map(|(su, sv)| cell(direction.offset(at(su, sv)))),
        centre,
    );
    let corners = face_corners(&samples);
    let mut lighting = BakedFaceLighting {
        light: [flat_light; 4],
        ao: [AO_LEVEL_OPEN; 4],
    };
    if non_cubic && crate::ambient_occlusion::DO_NON_CUBIC_WEIGHT[direction as usize] {
        // Vanilla blends the four corner results by the quad's inset weights.
        let shape = quad_shape(&quad.positions);
        let blended = shape_blend(corners, direction, &shape);
        for (corner, shaped) in blended.iter().enumerate() {
            lighting.light[corner] = shaped.light;
            // The wire carries the five-level index, so the blend lands on the
            // nearest band; see `ambient_occlusion::quantize_brightness`.
            lighting.ao[corner] = quantize_brightness(shaped.brightness);
        }
        return lighting;
    }
    for (corner, position) in quad.positions.iter().enumerate() {
        // A quad that spans the face rectangle takes the corner it sits in; the
        // `shape` blend above only runs for inset quads, as in vanilla.
        // `face_corners` returns corners in winding order:
        // `0: (-u,-v), 1: (+u,-v), 2: (+u,+v), 3: (-u,+v)`.
        let ao_index = match (position[u_axis] >= 0.5, position[v_axis] >= 0.5) {
            (false, false) => 0,
            (true, false) => 1,
            (true, true) => 2,
            (false, true) => 3,
        };
        let ao_corner = corners[ao_index];
        lighting.light[corner] = ao_corner.light;
        lighting.ao[corner] = ao_corner.shade;
    }
    lighting
}

/// Mesh terrain with baked solid faces whenever the state catalog resolves
/// them. The first stream holds certified greedy cubes, fallback geometry
/// and fluids. The second holds model faces with their original texture
/// and tint index.
/// Mesh a section with baked block models into caller-owned buffers so hot
/// callers can reuse the legacy `Vec<Quad>` allocation across sections.
pub(crate) fn mesh_section_with_baked_models_into(
    view: &SectionView<'_>,
    world_origin: [i32; 3],
    cache: &mut BakedBlockStateCache,
    legacy_out: &mut Vec<Quad>,
    baked_out: &mut Vec<BakedTerrainFace>,
    compact: Option<&SectionBlocks>,
) {
    legacy_out.clear();
    baked_out.clear();
    let mut replaced = [0; FACE_CELLS];
    let mut greedy_cache = [u32::MAX; 4];
    let mut greedy_cursor = 0usize;
    with_scratch(|scratch| {
        // The AO walk reads the same pre-classified pad the greedy pass reads,
        // so the pad loads once per section — on the first face that survives
        // culling — and the greedy pass reuses it instead of reloading. A
        // section whose every model face is culled or masked never loads it.
        let mut pad: Option<InteriorScan> = None;
        for (index, block) in view.blocks.iter().copied().enumerate() {
            if block.flags & CUBE_FLAGS == 0 {
                continue;
            }
            let is_plain_opaque_cube = block.flags & (OPAQUE | CUTOUT | TRANSLUCENT | TINTED)
                == OPAQUE
                && block.occlusion & ALL_FACES == ALL_FACES
                && block.shape() == BlockShape::Cube;
            if is_plain_opaque_cube
                && block.state_id != u32::MAX
                && greedy_cache.contains(&block.state_id)
            {
                continue;
            }
            let [x, y, z] = [index % EDGE, index / FACE_CELLS, (index / EDGE) % EDGE];
            let local = [x as i32, y as i32, z as i32];
            let world_pos =
                std::array::from_fn(|axis| world_origin[axis].saturating_add(local[axis]));
            let Some(mut quads) = cache
                .baked_faces_for_terrain(block, world_pos)
                .map(Iterator::peekable)
            else {
                if is_plain_opaque_cube && block.state_id != u32::MAX {
                    greedy_cache[greedy_cursor & 3] = block.state_id;
                    greedy_cursor = greedy_cursor.wrapping_add(1);
                }
                continue;
            };
            // The jar model owns this cell, even when it draws nothing. Vanilla's
            // `block/chest`, sign, banner, bed, skull, shulker-box, conduit and
            // decorated-pot models carry no `elements` because their block-entity
            // renderer (BER) draws them and the block state is effectively
            // invisible to the chunk mesher. Masking the cell here is what stops
            // the procedural fallback from emitting a second cube over the BER
            // mesh — a suppression set, not a draw order.
            //
            // A fluid cell whose model is element-less (`block/water`,
            // `block/lava`) is exempt: its surface belongs to the fluid path
            // (`fluid_rows`), which this mask must not disturb. A fluid *inside*
            // a shaped block (waterlogged slabs and stairs) keeps the mask,
            // because that block's own model owns the solid geometry.
            let has_faces = quads.peek().is_some();
            if has_faces || block.fluid() == NO_FLUID {
                replaced[y * EDGE + z] |= 1 << x;
            }
            if !has_faces {
                continue;
            }
            for (quad, ambient_occlusion) in quads {
                if quad.cullface.is_some_and(|direction| {
                    let neighbor = view.sample(direction.offset(local)).block;
                    neighbor.occludes(direction.opposite())
                        || (block.flags & neighbor.flags & SAME_STATE_CULL != 0
                            && block.state_id == neighbor.state_id)
                }) {
                    continue;
                }
                if pad.is_none() {
                    pad = Some(load_pad(view, scratch, true, compact));
                }
                let cells = AoPad::new(scratch, view.missing);
                // Lighting reads block-local positions, so it runs before the
                // section offset lands.
                let lighting = baked_face_lighting(
                    &cells,
                    quad,
                    local,
                    ambient_occlusion,
                    block_light_emission(block),
                );
                let mut quad = quad.clone();
                for point in &mut quad.positions {
                    for (coordinate, offset) in point.iter_mut().zip(local) {
                        *coordinate += offset as f32;
                    }
                }
                let biome_tint =
                    (quad.tintindex >= 0 && block.flags & TINTED != 0).then_some(block.tint);
                baked_out.push(BakedTerrainFace {
                    quad,
                    state_id: block.state_id,
                    layer: solid_layer(block),
                    light: lighting.light,
                    ao: lighting.ao,
                    biome_tint,
                    ambient_occlusion,
                });
            }
        }
        let replaced = replaced.iter().any(|&row| row != 0).then_some(&replaced);
        match pad {
            Some(scan) => finish_mesh_section(view, scratch, scan, 0.0, replaced, legacy_out),
            None => mesh_section_with_replaced_solids(view, scratch, 0.0, replaced, legacy_out, compact),
        }
    });
}

/// `world_origin` is the section's minimum block coordinate.
pub fn mesh_section_with_baked_models(
    view: &SectionView<'_>,
    world_origin: [i32; 3],
    cache: &mut BakedBlockStateCache,
) -> (Vec<Quad>, Vec<BakedTerrainFace>) {
    let mut legacy = Vec::new();
    let mut baked = Vec::new();
    mesh_section_with_baked_models_into(view, world_origin, cache, &mut legacy, &mut baked, None);
    (legacy, baked)
}

/// Seven draw buckets for face-direction culling: indices 0..5 follow
/// `Direction`, and [`DIRECTION_BUCKET_UNASSIGNED`] holds quads a directional
/// culler must always draw. Mesher output always carries one of the six face
/// directions, so its unassigned bucket stays empty; the bucket exists for
/// renderer-appended geometry and ABI parity.
pub const DIRECTION_BUCKETS: usize = 7;
pub const DIRECTION_BUCKET_UNASSIGNED: usize = Direction::East as usize + 1;

/// Bit per bucket to draw when `facing` holds the section-boundary sides
/// facing the camera (see `crate::box_facing_mask`: one `Direction::bit` per
/// visible side). The unassigned bucket always draws. An enclosed camera
/// produces a zero facing mask and must draw every bucket, so zero maps to a
/// full mask. A camera outside the bounds on an axis reports one bit per axis,
/// so the typical case draws three face buckets plus unassigned and skips the
/// three back-facing ones in O(1).
pub const fn bucket_draw_mask(facing: u8) -> u8 {
    let facing = facing & ALL_FACES;
    if facing == 0 {
        (1 << DIRECTION_BUCKETS) - 1
    } else {
        facing | (1 << DIRECTION_BUCKET_UNASSIGNED)
    }
}

/// Contiguous quad ranges of a direction-grouped mesh. Offsets index the
/// grouped order; `offset[b] + count[b]` ends bucket `b`, and the buckets
/// cover the whole range with no gaps.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DirectionBuckets {
    /// First quad of each bucket in the grouped output.
    pub offset: [u32; DIRECTION_BUCKETS],
    /// Number of quads in each bucket.
    pub count: [u32; DIRECTION_BUCKETS],
}

impl DirectionBuckets {
    /// Bucket index of a face direction: the `Direction` value itself.
    pub const fn index_of(direction: Direction) -> usize {
        direction as usize
    }

    /// Ranges for `count` laid out contiguously starting at `base`.
    pub(crate) fn laid_out(count: [u32; DIRECTION_BUCKETS], base: u32) -> Self {
        let mut buckets = Self {
            offset: [0; DIRECTION_BUCKETS],
            count,
        };
        let mut next = base;
        for (offset, &count) in buckets.offset.iter_mut().zip(&count) {
            *offset = next;
            next += count;
        }
        buckets
    }

    /// Stable regrouping: a copy of `quads` ordered by bucket with input order
    /// preserved inside each bucket, plus its ranges.
    pub fn group(quads: &[Quad]) -> (Vec<Quad>, Self) {
        let mut grouped = Vec::with_capacity(quads.len());
        let buckets = Self::group_into(quads, &mut grouped);
        (grouped, buckets)
    }

    /// Appends the same stable regrouping to `out`. The returned ranges index
    /// `out` directly, so quads already held there shift every offset by the
    /// length `out` had before the call. Panics when the result would exceed
    /// `u32::MAX` quads.
    pub fn group_into(quads: &[Quad], out: &mut Vec<Quad>) -> Self {
        assert!(out.len() + quads.len() <= u32::MAX as usize);
        let mut count = [0u32; DIRECTION_BUCKETS];
        for quad in quads {
            count[Self::index_of(quad.direction)] += 1;
        }
        let base = out.len();
        let buckets = Self::laid_out(count, base as u32);
        if quads.is_empty() {
            return buckets;
        }
        // Single-bucket fast path (common on flat terrain/floor sections): one
        // contiguous memcpy with no scatter pass.
        if count.iter().filter(|&&c| c != 0).count() == 1 {
            out.extend_from_slice(quads);
            return buckets;
        }
        // Stable counting-sort scatter: 1 read pass over `quads` instead of
        // scanning the entire slice 7 separate times.
        out.resize(base + quads.len(), quads[0]);
        let mut cursor = buckets.offset;
        for &quad in quads {
            let bucket = Self::index_of(quad.direction);
            let idx = cursor[bucket] as usize;
            cursor[bucket] += 1;
            out[idx] = quad;
        }
        buckets
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The anchor cells the AO pad has to classify: air, a full opaque cube, a
    /// waterlogged solid, a slab, a stair, glass and leaves. Each is built from
    /// the mesher's own flag, shape and fluid encoding, so the test covers the
    /// predicates rather than a block-name table.
    ///
    /// The eighth entry is the emissive case: `Block` carries no light-emission
    /// field yet (see `block_light_emission`), so an emissive block is
    /// indistinguishable from its geometry class and the pad must not invent a
    /// class for it.
    fn ao_anchor_blocks() -> [Block; 8] {
        const STONE: Block = Block::opaque_cube(2);
        [
            Block::AIR,
            STONE,
            Block {
                state_id: 3,
                flags: CUTOUT | WATERLOGGED,
                ..Block::AIR
            },
            Block {
                state_id: 4,
                flags: CUTOUT,
                ..Block::AIR
            }
            .with_shape(BlockShape::SlabBottom),
            Block {
                state_id: 5,
                flags: CUTOUT,
                ..Block::AIR
            }
            .with_shape(BlockShape::Stair),
            Block {
                state_id: 6,
                flags: TRANSLUCENT | SAME_STATE_CULL,
                ..STONE
            },
            Block {
                state_id: 7,
                flags: CUTOUT,
                ..STONE
            },
            Block::opaque_cube(8),
        ]
    }

    /// The pre-classified byte carries exactly the three predicates
    /// `baked_face_lighting` used to ask of every sample.
    #[test]
    fn ao_flags_match_the_direct_predicates_for_every_anchor_block() {
        for block in ao_anchor_blocks() {
            let flags = classify_ao(block);
            let occ = encode_occ(block);
            let collision_full = is_full_cube(block);
            let view_blocking = view_blocking_of(occ);
            let light_block = light_block_of(occ) != 0;
            assert_eq!(flags & AO_FLAG_COLLISION_FULL != 0, collision_full, "{block:?}");
            assert_eq!(flags & AO_FLAG_VIEW_BLOCKING != 0, view_blocking, "{block:?}");
            assert_eq!(flags & AO_FLAG_LIGHT_BLOCKING != 0, light_block, "{block:?}");
            // `encode_occ` zeroes the per-face mask for anything that is not an
            // opaque cube, so the two gate predicates cannot disagree today.
            assert_eq!(view_blocking, light_block, "{block:?}");
        }
        // The anchors have to reach different classes, or the test above would
        // pass for a classifier that answers one constant.
        let air = classify_ao(Block::AIR);
        let opaque = classify_ao(Block::opaque_cube(1));
        let glass = classify_ao(ao_anchor_blocks()[5]);
        assert_eq!(air, 0);
        assert_eq!(
            opaque,
            AO_FLAG_COLLISION_FULL | AO_FLAG_VIEW_BLOCKING | AO_FLAG_LIGHT_BLOCKING
        );
        // Glass darkens the brightness term but never closes the gate — the one
        // split `ambient_occlusion::gate_open` exists to keep.
        assert_eq!(glass, AO_FLAG_COLLISION_FULL);
    }

    /// The shell fill derives the missing cell's class from the occupancy byte
    /// [`missing_encoded`] produces; that derivation must equal the direct
    /// classification of the block the policy stands for.
    #[test]
    fn missing_ao_flags_agree_with_the_direct_predicates() {
        for missing in [MissingNeighbor::Air, MissingNeighbor::Opaque] {
            let (miss_occ, _, _) = missing_encoded(missing);
            assert_eq!(
                ao_flags_of_missing(miss_occ),
                classify_ao(missing.sample().block),
                "{missing:?}"
            );
        }
        assert_eq!(ao_flags_of_missing(missing_encoded(MissingNeighbor::Air).0), 0);
        assert_eq!(
            ao_flags_of_missing(missing_encoded(MissingNeighbor::Opaque).0),
            AO_FLAG_COLLISION_FULL | AO_FLAG_VIEW_BLOCKING | AO_FLAG_LIGHT_BLOCKING
        );
    }

    /// The pad answers, bit for bit, what the direct `view.sample` path
    /// answered: same packed light and same AO class for every cell the baked
    /// walk can read — the interior, the halo, and the gate plane beyond the
    /// halo where the missing-neighbour policy decides.
    ///
    /// That is the whole lighting input: `baked_face_lighting` is a pure
    /// function of one `(light, flags)` pair per cell it visits, so equal cells
    /// give equal per-corner light and AO levels.
    #[test]
    fn pre_classified_pad_reproduces_the_direct_ao_cells() {
        const ANCHORS: [(usize, usize, usize); 8] = [
            (8, 8, 8),
            (5, 8, 8),
            (8, 5, 8),
            (8, 8, 5),
            (11, 8, 8),
            (8, 11, 8),
            (8, 8, 11),
            (2, 2, 2),
        ];
        let mut blocks = [Block::AIR; SECTION_CELLS];
        for ((x, y, z), block) in ANCHORS.into_iter().zip(ao_anchor_blocks()) {
            blocks[y * FACE_CELLS + z * EDGE + x] = block;
        }
        // Non-uniform nibbles: the pad owns the packed-light decode, so the
        // test has to compare real light words rather than an all-zero section.
        let mut block_light = [0u8; LIGHT_BYTES];
        for (i, byte) in block_light.iter_mut().enumerate() {
            *byte = (i * 7) as u8;
        }
        let mut sky_light = [0u8; LIGHT_BYTES];
        for (i, byte) in sky_light.iter_mut().enumerate() {
            *byte = (i * 13 + 5) as u8;
        }
        let view = SectionView {
            blocks: &blocks,
            block_light: &block_light,
            sky_light: &sky_light,
            borders: [None; 6],
            edges_and_corners: None,
            missing: MissingNeighbor::Air,
        };
        let mut scratch = MesherScratch::new();
        load_pad(&view, &mut scratch, true, None);
        let pad = AoPad::new(&scratch, view.missing);
        let edge = EDGE as i32;
        for px in -3..=edge + 2 {
            for py in -3..=edge + 2 {
                for pz in -3..=edge + 2 {
                    let p = [px, py, pz];
                    let sample = view.sample(p);
                    assert_eq!(
                        pad.at(p),
                        (sample.light.0, classify_ao(sample.block)),
                        "cell {p:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn direction_strides_match_canonical_offsets() {
        let canonical_pad: [(isize, isize, isize, isize); 6] = [
            (PAD_SLICE as isize, 1, PAD_EDGE as isize, -(PAD_SLICE as isize)),
            (PAD_SLICE as isize, PAD_EDGE as isize, 1, PAD_SLICE as isize),
            (PAD_EDGE as isize, PAD_SLICE as isize, 1, -(PAD_EDGE as isize)),
            (PAD_EDGE as isize, 1, PAD_SLICE as isize, PAD_EDGE as isize),
            (1, PAD_EDGE as isize, PAD_SLICE as isize, -1),
            (1, PAD_SLICE as isize, PAD_EDGE as isize, 1),
        ];
        let canonical_sec: [(usize, usize, usize, isize); 6] = [
            (FACE_CELLS, 1, EDGE, -(FACE_CELLS as isize)),
            (FACE_CELLS, EDGE, 1, FACE_CELLS as isize),
            (EDGE, FACE_CELLS, 1, -(EDGE as isize)),
            (EDGE, 1, FACE_CELLS, EDGE as isize),
            (1, EDGE, FACE_CELLS, -1),
            (1, FACE_CELLS, EDGE, 1),
        ];

        assert_eq!(DIR_PAD_STRIDES, canonical_pad);
        assert_eq!(DIR_SEC_STRIDES, canonical_sec);
        for direction in Direction::ALL {
            let index = direction as usize;
            assert_eq!(
                DIR_PAD_STRIDES[index],
                DIR_BASIS[index].grid_strides_for(PAD_EDGE as isize, PAD_EDGE as isize),
                "padded strides for {direction:?}"
            );
            let (slice, u, v, outward) =
                DIR_BASIS[index].grid_strides_for(EDGE as isize, EDGE as isize);
            assert_eq!(
                DIR_SEC_STRIDES[index],
                (slice as usize, u as usize, v as usize, outward),
                "unpadded strides for {direction:?}"
            );
        }
    }

    /// One ring cell of the padded fixture: the occupancy byte it stores and
    /// the light it carries.
    #[derive(Clone, Copy, Debug)]
    struct RingCell {
        /// Occluder for this face (`opp_bit` when true).
        occ: bool,
        /// `isCollisionShapeFullBlock` class, i.e. `CUBE_BIT` when true.
        full: bool,
        bl: u8,
        sk: u8,
    }

    impl RingCell {
        const fn open(bl: u8, sk: u8) -> Self {
            Self {
                occ: false,
                full: false,
                bl,
                sk,
            }
        }

        const fn occluder(bl: u8, sk: u8) -> Self {
            Self {
                occ: true,
                full: true,
                bl,
                sk,
            }
        }

        const fn glass(bl: u8, sk: u8) -> Self {
            Self {
                occ: false,
                full: true,
                bl,
                sk,
            }
        }
    }

    /// The vanilla corner level: the two sides, the gated diagonal and the
    /// centre, i.e. how many of the four samples are full cubes (`0..=4`).
    /// A closed gate drops the diagonal and reads side sample 0 (`fload 14`).
    fn vanilla_level(
        side_a: RingCell,
        side_b: RingCell,
        diagonal_full: bool,
        centre_full: bool,
    ) -> u8 {
        u8::from(side_a.full)
            + u8::from(side_b.full)
            + u8::from(diagonal_full)
            + u8::from(centre_full)
    }

    /// A scalar transcription of `shade_fast` that repeats the vanilla level
    /// rule directly instead of sharing its packing, so the exhaustive parity
    /// test below compares two independent implementations.
    ///
    /// The uniform fast path is not special-cased: when the ring and the front
    /// light all equal the face light and nothing occludes, the per-corner
    /// arithmetic here produces exactly the single field that path writes.
    // SAFETY: `shade_ref` repeats `shade_fast`'s indexing contract, and the
    // parity test below only hands it interior padded cells.
    unsafe fn shade_ref(
        occ: &[u8; PAD_CELLS],
        light: &[u8; PAD_CELLS],
        pad_idx: usize,
        strides: PadStrides,
        opp_bit: u8,
        gate: u8,
    ) -> u64 {
        let out = pad_idx.wrapping_add_signed(strides.step);
        let i_mu = out.wrapping_add_signed(-strides.u);
        let i_pu = out.wrapping_add_signed(strides.u);
        let i_mv = out.wrapping_add_signed(-strides.v);
        let i_pv = out.wrapping_add_signed(strides.v);
        let i_mm = i_mu.wrapping_add_signed(-strides.v);
        let i_pm = i_pu.wrapping_add_signed(-strides.v);
        let i_pp = i_pu.wrapping_add_signed(strides.v);
        let i_mp = i_mu.wrapping_add_signed(strides.v);

        // SAFETY: the caller's fixture keeps every index inside the pads.
        unsafe {
            let src_bl = *light.get_unchecked(pad_idx) & 15;
            let center = *light.get_unchecked(out);
            let face_bl = (center & 15).max(src_bl);
            let face_sk = center >> 4;
            let face = face_bl | (face_sk << 4);

            let o = [
                *occ.get_unchecked(i_mu),
                *occ.get_unchecked(i_pu),
                *occ.get_unchecked(i_mv),
                *occ.get_unchecked(i_pv),
                *occ.get_unchecked(i_mm),
                *occ.get_unchecked(i_pm),
                *occ.get_unchecked(i_pp),
                *occ.get_unchecked(i_mp),
            ];
            let l = [
                *light.get_unchecked(i_mu),
                *light.get_unchecked(i_pu),
                *light.get_unchecked(i_mv),
                *light.get_unchecked(i_pv),
                *light.get_unchecked(i_mm),
                *light.get_unchecked(i_pm),
                *light.get_unchecked(i_pp),
                *light.get_unchecked(i_mp),
            ];
            let ring = |index: usize| RingCell {
                occ: (o[index] & opp_bit) != 0,
                full: (o[index] & CUBE_BIT) != 0,
                bl: l[index] & 15,
                sk: l[index] >> 4,
            };
            let centre_full = (*occ.get_unchecked(out) & CUBE_BIT) != 0;

            let mut fields = 0u64;
            for (corner, &(side_a, side_b, diagonal)) in CORNER_SAMPLES.iter().enumerate() {
                let a = ring(side_a);
                let b = ring(side_b);
                let d = ring(diagonal);
                let open = ((gate >> side_a) | (gate >> side_b)) & 1 != 0;
                // A closed gate reads side sample 0 for both the level and the
                // light, exactly as `fload 14` does.
                let (diagonal_full, d_bl, d_sk) = if open {
                    (d.full, d.bl, d.sk)
                } else {
                    (ring(0).full, l[0] & 15, l[0] >> 4)
                };
                let level = vanilla_level(a, b, diagonal_full, centre_full);
                let c_bl = ((face_bl + a.bl + b.bl + d_bl + 2) >> 2).max(src_bl);
                let c_sk = (face_sk + a.sk + b.sk + d_sk + 2) >> 2;
                let corner_field = u64::from(c_bl | (c_sk << 4)) | (u64::from(level) << 8);
                fields |= corner_field << (12 * corner);
            }
            fields | (u64::from(face) << 48)
        }
    }

    /// Neighbour pad indices in the ring order `mu, pu, mv, pv, mm, pm, pp, mp`.
    fn neighbor_indices(out: usize, su: isize, sv: isize) -> [usize; 8] {
        let i_mu = out.wrapping_add_signed(-su);
        let i_pu = out.wrapping_add_signed(su);
        let i_mv = out.wrapping_add_signed(-sv);
        let i_pv = out.wrapping_add_signed(sv);
        [
            i_mu,
            i_pu,
            i_mv,
            i_pv,
            i_mu.wrapping_add_signed(-sv),
            i_pu.wrapping_add_signed(-sv),
            i_pu.wrapping_add_signed(sv),
            i_mu.wrapping_add_signed(sv),
        ]
    }

    /// Builds the pad fixture for one face and returns
    /// `(shade_fast, shade_ref)`.
    fn shade_pair(
        ring: &[RingCell; 8],
        gate: u8,
        centre: RingCell,
        src_light: u8,
        center_light: u8,
        opp_bit: u8,
    ) -> (u64, u64) {
        let mut occ = Box::new([0u8; PAD_CELLS]);
        let mut light = Box::new([0u8; PAD_CELLS]);
        let pad_idx = pad_index(8, 8, 8);
        let strides = PadStrides {
            step: PAD_SLICE as isize,
            u: PAD_EDGE as isize,
            v: 1,
        };
        let out = pad_idx.wrapping_add_signed(strides.step);
        for (i, &ni) in neighbor_indices(out, strides.u, strides.v).iter().enumerate() {
            occ[ni] = (u8::from(ring[i].occ) * opp_bit)
                | if ring[i].full { CUBE_BIT } else { 0 };
            light[ni] = ring[i].bl | (ring[i].sk << 4);
        }
        occ[out] = (if centre.full { CUBE_BIT } else { 0 })
            | (u8::from(centre.occ) * opp_bit);
        light[pad_idx] = src_light;
        light[out] = center_light;
        // SAFETY: pad_index(8,8,8) is interior, so every neighbour index stays
        // inside the padded arrays.
        unsafe {
            (
                shade_fast(&occ, &light, pad_idx, strides, opp_bit, true, gate),
                shade_ref(&occ, &light, pad_idx, strides, opp_bit, gate),
            )
        }
    }

    /// The production fast path against the scalar transcription, over every
    /// face bit, every gate combination and both centre classes.
    #[test]
    fn shade_fast_matches_scalar_oracle_exhaustively() {
        let face = 0x2Au8;
        let lit = RingCell::open(face & 15, face >> 4);
        let occluder = RingCell::occluder(face & 15, face >> 4);
        let glass = RingCell::glass(face & 15, face >> 4);
        let rings = [
            // Uniform and open: the flat fast path.
            [lit; 8],
            // Uniform occluders and uniform collision-full non-occluders.
            [occluder; 8],
            [glass; 8],
            // Mixed ring with distinct lights.
            [
                RingCell::occluder(3, 1),
                lit,
                RingCell::occluder(1, 2),
                RingCell::open(7, 9),
                RingCell::glass(15, 0),
                lit,
                RingCell::occluder(9, 4),
                RingCell::open(0, 15),
            ],
        ];
        let centres = [lit, occluder, glass];
        let mut cases = 0usize;
        for opp in 0..6u8 {
            let opp_bit = 1u8 << opp;
            for ring in &rings {
                for gate in 0..16u8 {
                    for centre in centres {
                        let (got, want) = shade_pair(ring, gate, centre, face, face, opp_bit);
                        assert_eq!(
                            got, want,
                            "ring={ring:?} gate={gate:#06b} centre={centre:?} opp={opp_bit:#04x}"
                        );
                        cases += 1;
                    }
                }
            }
        }
        assert_eq!(cases, 6 * 4 * 16 * 3);
    }

    /// The 32 on-plane full-cube cases the audit enumerated: two sides, the
    /// diagonal cell and the two front-adjacent gate cells, against vanilla's
    /// `(sideA + sideB + gatedDiagonal + centre) * 0.25`.
    #[test]
    fn greedy_ao_covers_all_thirty_two_full_cube_cases() {
        let light = 0xF0u8;
        let opp_bit = Direction::Up.opposite().bit();
        let cell = |occluded: bool| {
            if occluded {
                RingCell::occluder(light & 15, light >> 4)
            } else {
                RingCell::open(light & 15, light >> 4)
            }
        };
        let centre = cell(false);
        let mut seen = std::collections::BTreeSet::new();
        let mut divergences = Vec::new();
        for side_a in [false, true] {
            for side_b in [false, true] {
                for diagonal in [false, true] {
                    for gate_a in [false, true] {
                        for gate_b in [false, true] {
                            // Corner 0 reads sides `-u`/`-v`, diagonal `-u-v`
                            // and the gates of those two sides.
                            let ring = [
                                cell(side_a),
                                cell(false),
                                cell(side_b),
                                cell(false),
                                cell(diagonal),
                                cell(false),
                                cell(false),
                                cell(false),
                            ];
                            let gate = u8::from(gate_a) | (u8::from(gate_b) << 2);
                            let (got, want) =
                                shade_pair(&ring, gate, centre, light, light, opp_bit);
                            assert_eq!(got, want, "fast path diverged from its reference");
                            let level = ((got >> 8) & 7) as u8;
                            // Vanilla, evaluated from the enumeration itself:
                            // the domain's centre is open, so it adds nothing.
                            let gated = if gate_a || gate_b { diagonal } else { side_a };
                            let vanilla = u8::from(side_a) + u8::from(side_b) + u8::from(gated);
                            if level != vanilla {
                                divergences.push((
                                    side_a, side_b, diagonal, gate_a, gate_b, level, vanilla,
                                ));
                            }
                            seen.insert(level);
                        }
                    }
                }
            }
        }
        assert!(divergences.is_empty(), "{divergences:?}");
        // Every level the domain can reach, brightest first: 1.0 .. 0.4.
        assert_eq!(seen.into_iter().collect::<Vec<_>>(), vec![0, 1, 2, 3]);
    }

    /// A collision-full centre — glass directly in front of the face — reaches
    /// vanilla's darkest `0.2`, which the four-slot `AO_SHADE` wire clamps to
    /// its `0.4` slot while the packed word keeps the exact level.
    #[test]
    fn centre_occluded_corner_reaches_the_darkest_level() {
        let light = 0xF0u8;
        let opp_bit = Direction::Up.opposite().bit();
        let occluder = RingCell::occluder(light & 15, light >> 4);
        let open = RingCell::open(light & 15, light >> 4);
        let ring = [occluder; 8];
        let (got, want) = shade_pair(&ring, 0, occluder, light, light, opp_bit);
        assert_eq!(got, want);
        for corner in 0..4 {
            assert_eq!((got >> (12 * corner + 8)) & 7, 4, "corner {corner}");
        }
        assert_eq!(
            shade_fields(got).ao,
            [0; 4],
            "the wire clamps 0.2 onto its 0.4 slot"
        );
        // An open centre stops one step short of 0.2.
        let (got, _) = shade_pair(&ring, 0, open, light, light, opp_bit);
        assert_eq!((got >> 8) & 7, 3, "level 3 is 0.4, the old floor");
        assert_eq!(shade_fields(got).ao, [0; 4]);
    }

    /// `shade_fields` maps the five-level packed corner onto the four-slot wire.
    #[test]
    fn ao_slot_maps_the_five_levels_onto_the_wire() {
        assert_eq!(ao_slot(0), 3, "1.0");
        assert_eq!(ao_slot(1), 2, "0.8");
        assert_eq!(ao_slot(2), 1, "0.6");
        assert_eq!(ao_slot(3), 0, "0.4");
        assert_eq!(ao_slot(AO_LEVEL_CLOSED), 0, "0.2 has no wire slot");
    }

    /// The gate predicate decides the diagonal and the light follows it: a
    /// closed gate reads side sample 0, not the face light.
    #[test]
    fn closed_gate_substitutes_side_sample_zero() {
        let opp_bit = Direction::Up.opposite().bit();
        let mut ring = [RingCell::open(0, 0); 8];
        // Corner 0 reads sides 0 and 2; the diagonal is ring 4.
        ring[0] = RingCell::occluder(3, 3);
        ring[2] = RingCell::occluder(1, 1);
        ring[4] = RingCell::open(15, 15);
        let centre = RingCell::open(10, 10);
        // Gate closed: the diagonal is dropped for side sample 0 (the `-u` side,
        // bl 3), so corner 0 sums three full samples and averages
        // (10 + 3 + 1 + 3 + 2) >> 2 = 4.
        let (closed, _) = shade_pair(&ring, 0, centre, 0, 0xAA, opp_bit);
        assert_eq!((closed >> 8) & 7, 3, "two sides plus the substituted side 0");
        assert_eq!(shade_fields(closed).block_light[0], 4);
        // Gate open: the bright diagonal participates instead, lifting the
        // corner one level and the light to (10 + 3 + 1 + 15 + 2) >> 2 = 7.
        let (open, _) = shade_pair(&ring, 0b0101, centre, 0, 0xAA, opp_bit);
        assert_eq!((open >> 8) & 7, 2);
        assert_eq!(shade_fields(open).block_light[0], 7);
    }

    /// The compact interior load answers, byte for byte, what the dense load
    /// answers for the same cells: the pad's occupancy, AO classification and
    /// light arrays, the per-row strip masks, and every section-wide flag.
    ///
    /// The palette form classifies each entry once (`classify_cell`) and looks
    /// the result up per cell; the dense form derives it per cell. Equal bytes
    /// here are what makes the palette path safe to run instead of it.
    #[test]
    fn compact_interior_load_reproduces_the_dense_pad() {
        // A section covering every classification branch: opaque cubes, a
        // waterlogged cutout, a slab, a stair, glass with same-state cull,
        // leaves, plus water in the fluid branch.
        let anchors = ao_anchor_blocks();
        let mut dense = [Block::AIR; SECTION_CELLS];
        for (cell, block) in dense.iter_mut().enumerate() {
            let x = cell % EDGE;
            let y = (cell / FACE_CELLS) % EDGE;
            let z = (cell / EDGE) % EDGE;
            *block = if (x + y + z).is_multiple_of(5) {
                Block::AIR
            } else {
                anchors[(x * 3 + y * 5 + z * 7) % anchors.len()]
            };
        }
        // Water in the floor row so `any_fluid` takes the fluid fill.
        for z in 0..EDGE {
            for x in 0..EDGE {
                dense[z * EDGE + x] = Block {
                    state_id: 900 + x as u32,
                    fluid_kind: crate::WATER,
                    fluid_level: (x % 8) as u8,
                    ..Block::AIR
                };
            }
        }
        let mut block_light = [0u8; LIGHT_BYTES];
        let mut sky_light = [0u8; LIGHT_BYTES];
        for byte in 0..LIGHT_BYTES {
            block_light[byte] = (byte * 37) as u8;
            sky_light[byte] = ((byte * 11) as u8 & 0xf0) | 0x0f;
        }

        // The same cells in compact storage, first-seen palette order.
        let mut palette: Vec<Block> = Vec::new();
        let mut indices = [0u16; SECTION_CELLS];
        for (cell, &block) in dense.iter().enumerate() {
            let index = match palette.iter().position(|&known| known == block) {
                Some(index) => index,
                None => {
                    palette.push(block);
                    palette.len() - 1
                }
            };
            indices[cell] = index as u16;
        }
        let compact = SectionBlocks::from_palette_indices(palette.into_boxed_slice(), &indices);
        assert!(
            matches!(compact, SectionBlocks::Palette { .. }),
            "the fixture must exercise the palette arm"
        );

        let mut dense_scratch = MesherScratch::new();
        let dense_scan = load_interior(&dense, &block_light, &sky_light, &mut dense_scratch);
        let mut compact_scratch = MesherScratch::new();
        let compact_scan =
            load_interior_compact(&compact, &block_light, &sky_light, &mut compact_scratch);

        assert_eq!(&dense_scratch.occ[..], &compact_scratch.occ[..], "occ");
        assert_eq!(
            &dense_scratch.ao_flags[..],
            &compact_scratch.ao_flags[..],
            "ao_flags"
        );
        assert_eq!(&dense_scratch.light[..], &compact_scratch.light[..], "light");
        assert_eq!(&dense_scratch.fluid[..], &compact_scratch.fluid[..], "fluid");
        assert_eq!(dense_scratch.cube_rows, compact_scratch.cube_rows);
        assert_eq!(dense_scratch.fluid_rows, compact_scratch.fluid_rows);
        assert_eq!(dense_scratch.occ_rows, compact_scratch.occ_rows);
        assert_eq!(dense_scratch.occ_missing, compact_scratch.occ_missing);
        assert_eq!(dense_scan.any_cube, compact_scan.any_cube);
        assert_eq!(dense_scan.any_fluid, compact_scan.any_fluid);
        assert_eq!(dense_scan.any_shape, compact_scan.any_shape);
        assert_eq!(
            dense_scan.any_same_state_cull,
            compact_scan.any_same_state_cull
        );
        assert_eq!(dense_scan.any_partial_occ, compact_scan.any_partial_occ);
        assert_eq!(dense_scan.uniform, compact_scan.uniform);

        // A uniform block answers through the O(1) arm with the same pad bytes
        // as its dense expansion.
        for block in [Block::AIR, Block::opaque_cube(1), anchors[4], anchors[5]] {
            let expanded = [block; SECTION_CELLS];
            let mut expanded_scratch = MesherScratch::new();
            let expanded_scan =
                load_interior(&expanded, &block_light, &sky_light, &mut expanded_scratch);
            let mut uniform_scratch = MesherScratch::new();
            let uniform_scan = load_interior_compact(
                &SectionBlocks::Uniform(block),
                &block_light,
                &sky_light,
                &mut uniform_scratch,
            );
            assert_eq!(
                &expanded_scratch.occ[..],
                &uniform_scratch.occ[..],
                "uniform {block:?} occ"
            );
            assert_eq!(
                &expanded_scratch.ao_flags[..],
                &uniform_scratch.ao_flags[..],
                "uniform {block:?} ao_flags"
            );
            assert_eq!(
                expanded_scratch.occ_rows, uniform_scratch.occ_rows,
                "uniform {block:?} occ_rows"
            );
            assert_eq!(expanded_scan.uniform, uniform_scan.uniform);
            assert_eq!(expanded_scan.any_cube, uniform_scan.any_cube);
            assert_eq!(expanded_scan.any_fluid, uniform_scan.any_fluid);
        }
    }
}
