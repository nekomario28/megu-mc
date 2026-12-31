// Clean-room incremental block and sky lighting for loaded chunk windows.
//
// The game-state owner supplies emission, opacity, and occlusion shapes. Edits
// invalidate the 14-step influence region, darken it, and relight from live
// emitters, direct sky, and unchanged boundary light. Unloaded chunks are hard
// boundaries. The window owner supplies complete chunks before applying edits.

use std::collections::{HashMap as LightingStdHashMap, VecDeque as LightingVecDeque};
pub use std::hash::{BuildHasherDefault, Hasher};

/// Multiplicative hasher for the small integer chunk keys; SipHash dominates
/// neighbor lookups in the lighting BFS otherwise.
#[derive(Clone, Copy, Debug, Default)]
struct ChunkHasher(u64);

impl Hasher for ChunkHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u64(u64::from(byte));
        }
    }

    fn write_i32(&mut self, value: i32) {
        self.write_u64(value as u32 as u64);
    }

    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0.rotate_left(5) ^ value).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

type LightingHashMap<K, V> = LightingStdHashMap<K, V, BuildHasherDefault<ChunkHasher>>;
type LightingHashSet<T> = std::collections::HashSet<T, BuildHasherDefault<ChunkHasher>>;

pub type Chunk = (i32, i32);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Position {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl Position {
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }

    #[inline]
    pub fn chunk(self) -> Chunk {
        (self.x.div_euclid(16), self.z.div_euclid(16))
    }

    pub fn adjacent(self) -> impl Iterator<Item = (Face, Self)> {
        Face::ALL.into_iter().map(move |face| {
            let (dx, dy, dz) = face.offset();
            (face, Self::new(self.x + dx, self.y + dy, self.z + dz))
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Face {
    // Opposite pairs follow the x, z, y octant-bit order.
    West,
    East,
    North,
    South,
    Down,
    Up,
}

impl Face {
    pub const ALL: [Self; 6] = [
        Self::West,
        Self::East,
        Self::North,
        Self::South,
        Self::Down,
        Self::Up,
    ];

    pub fn opposite(self) -> Self {
        Self::ALL[self as usize ^ 1]
    }

    pub fn offset(self) -> (i32, i32, i32) {
        match self {
            Self::West => (-1, 0, 0),
            Self::East => (1, 0, 0),
            Self::North => (0, 0, -1),
            Self::South => (0, 0, 1),
            Self::Down => (0, -1, 0),
            Self::Up => (0, 1, 0),
        }
    }

    /// The face pointing along a unit step `(dx, dy, dz)` — the six-direction
    /// BFS callers' only inputs. Anything else resolves to `Up` rather than
    /// panicking, matching the saturating style of the rest of the crate.
    pub fn along(dx: i32, dy: i32, dz: i32) -> Self {
        Self::ALL
            .into_iter()
            .find(|face| face.offset() == (dx, dy, dz))
            .unwrap_or(Self::Up)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Half {
    Bottom,
    Top,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Facing {
    North,
    East,
    South,
    West,
}

impl Facing {
    fn quadrants(self) -> u8 {
        match self {
            Self::North => 0b0011,
            Self::East => 0b1010,
            Self::South => 0b1100,
            Self::West => 0b0101,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StairShape {
    Straight,
    InnerLeft,
    InnerRight,
    OuterLeft,
    OuterRight,
}

/// Occlusion at half-block resolution, sufficient for slab and stair shapes.
/// Each face records four quadrants in the same world-axis order as its opposite.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct FaceOcclusion([u8; 6]);

impl FaceOcclusion {
    pub const EMPTY: Self = Self([0; 6]);
    pub const FULL: Self = Self([0xf; 6]);

    /// Project occupied half-block octants onto the six outer faces. Octant
    /// indices use the coordinate bits x, z, y from least to most significant.
    pub fn from_octants(octants: u8) -> Self {
        let mut faces = [0; 6];
        for face in Face::ALL {
            let index = face as usize;
            let axis = index / 2;
            let below_axis = (1 << axis) - 1;
            for quadrant in 0..4 {
                // Insert the face's fixed coordinate into the quadrant index.
                let octant = (quadrant & below_axis)
                    | ((index & 1) << axis)
                    | ((quadrant & !below_axis) << 1);
                faces[index] |= ((octants >> octant) & 1) << quadrant;
            }
        }
        Self(faces)
    }

    pub fn slab(half: Half) -> Self {
        Self::with_base(half, 0)
    }

    pub fn stairs(half: Half, facing: Facing, shape: StairShape) -> Self {
        let sides = [Facing::North, Facing::East, Facing::South, Facing::West];
        let back = facing.quadrants();
        let left = sides[(facing as usize + 3) % 4].quadrants();
        let right = sides[(facing as usize + 1) % 4].quadrants();
        let step = match shape {
            StairShape::Straight => back,
            StairShape::InnerLeft => back | left,
            StairShape::InnerRight => back | right,
            StairShape::OuterLeft => back & left,
            StairShape::OuterRight => back & right,
        };
        Self::with_base(half, step)
    }

    fn with_base(half: Half, step: u8) -> Self {
        Self::from_octants(match half {
            Half::Bottom => 0xf | (step << 4),
            Half::Top => (0xf << 4) | step,
        })
    }

    /// `Shapes.faceShapeOccludes` over the two face shapes: the pair seals when
    /// their quadrant union covers the face. Two partial faces therefore seal
    /// only together, while a whole face (`0xf`, e.g. a full block or the
    /// solid half of a slab) seals against a neighbour contributing nothing.
    pub fn seals(self, face: Face, neighbor: Self) -> bool {
        self.0[face as usize] | neighbor.0[face.opposite() as usize] == 0xf
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct LightBlock {
    opacity: u8,
    emission: u8,
    occlusion: FaceOcclusion,
}

impl LightBlock {
    pub const fn new(opacity: u8, emission: u8) -> Self {
        Self::with_occlusion(opacity, emission, FaceOcclusion::EMPTY)
    }

    pub const fn with_occlusion(opacity: u8, emission: u8, occlusion: FaceOcclusion) -> Self {
        Self {
            opacity: if opacity > 15 { 15 } else { opacity },
            emission: if emission > 15 { 15 } else { emission },
            occlusion,
        }
    }

    /// The block's opacity nibble, for callers composing [`Self::transmitted`]
    /// outside the engine (the generation-time sky floor and block-light
    /// spreads share this one predicate so sealed faces behave identically in
    /// both paths).
    pub const fn opacity(self) -> u8 {
        self.opacity
    }

    /// One propagation step, `level` being this block's contribution.
    /// `LightEngine.getOpacity` charges `max(1, getLightBlock)`, so even air
    /// costs one level, and `LightEngine.shapeOccludes` drops the step
    /// entirely when the two face shapes seal the shared face. Every layer
    /// (the lateral BFS and the sky column) goes through this, or the column
    /// seed and the settled field disagree.
    ///
    /// This is the single sealing/transmission predicate the whole crate
    /// shares: the incremental engine's BFS, the generation-time block-light
    /// spread and the sky-floor scan all reduce a light step to this call, so
    /// a slab/stair face pair seals identically no matter which path computed
    /// the section arrays.
    #[inline]
    pub fn transmitted(self, face: Face, target: Self, level: u8) -> u8 {
        let remaining = level.saturating_sub(target.opacity.max(1));
        if remaining == 0 || self.occlusion.seals(face, target.occlusion) {
            0
        } else {
            remaining
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LightKind {
    Sky,
    Block,
}

/// Section payloads use the protocol's low-nibble-first layout. Only changed
/// sections are present. An entirely dark section uses its empty mask bit,
/// which clears the receiver's section without a zero-filled payload.
#[derive(Debug, Default, Eq, PartialEq)]
pub struct ChunkLightUpdate {
    pub chunk: Chunk,
    pub sky_mask: u64,
    pub empty_sky_mask: u64,
    pub block_mask: u64,
    pub empty_block_mask: u64,
    pub sky_sections: Vec<(usize, [u8; 2048])>,
    pub block_sections: Vec<(usize, [u8; 2048])>,
}

#[derive(Debug, Default, Eq, PartialEq)]
pub struct LightUpdate {
    pub chunks: Vec<ChunkLightUpdate>,
    /// Number of cells darkened/considered for relighting, across both layers.
    pub invalidated_cells: usize,
}

/// The caller synchronizes block changes with the light window and publishes
/// the changed sections to clients holding those chunks.
#[derive(Clone, Debug)]
pub struct IncrementalLighting {
    min_y: i32,
    height: i32,
    has_skylight: bool,
    chunks: ChunkSlab,
    // Buffers reused across edits.
    snap: SnapLog,
    scratch: Scratch,
}

#[derive(Clone, Debug, Default)]
pub struct Scratch {
    pub patch: Vec<Position>,
    // Patch membership lives in the shared scratch, not per chunk: a u32 stamp
    // per cell cost 384 KiB per Overworld chunk for data that only exists
    // while a relight patch runs. The set is cleared per patch and its
    // capacity rides the same retention bound as the other buffers.
    patch_set: LightingHashSet<Position>,
    pub frontier: LightingVecDeque<(Position, u8)>,
    pub queue: LightingVecDeque<(Position, u8)>,
    // `edit_batch` change lists, kept with the BFS buffers so a tick of edits
    // allocates nothing: `block_changes`/`sky_changes` feed `relight_patch`,
    // `columns` dedups the vertical sky refreshes between them.
    pub block_changes: Vec<Position>,
    pub sky_changes: Vec<Position>,
    pub columns: Vec<(i32, i32)>,
}

/// Retained-capacity bound for each reused lighting buffer. A pathological
/// edit batch can spike a queue far past the steady-state working set; past
/// this bound the buffer is shrunk on the way back into the scratch rather
/// than pinning its peak forever.
const SCRATCH_KEEP_BYTES: usize = 256 * 1024;

pub fn bound_vec_scratch<T>(v: &mut Vec<T>) {
    let keep = SCRATCH_KEEP_BYTES / std::mem::size_of::<T>().max(1);
    if v.capacity() > keep {
        v.shrink_to(keep);
    }
}

fn bound_deque_scratch<T>(v: &mut LightingVecDeque<T>) {
    let keep = SCRATCH_KEEP_BYTES / std::mem::size_of::<T>().max(1);
    if v.capacity() > keep {
        v.shrink_to(keep);
    }
}

/// Pre-edit copies of the light sections an edit batch writes to, taken on
/// first write so unchanged sections are never copied or repacked. Each
/// entry is one kind's 4096 levels packed to 2048 nibble bytes — the same
/// layout the wire carries — so a section compare is a 2048-byte memcmp.
#[derive(Clone, Debug, Default)]
struct SnapLog {
    active: bool,
    batch: u32,
    arena: Vec<u8>,
    // (chunk, kind, section, arena offset)
    entries: Vec<(Chunk, usize, usize, usize)>,
}

/// Scratch stamps never take part in chunk equality.
#[derive(Clone, Debug, Default)]
struct Stamps(Vec<u32>);

impl PartialEq for Stamps {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for Stamps {}

/// Cells in one 16x16x16 chunk section.
pub const SECTION_CELLS: usize = 4096;
/// Nibble-packed bytes in one 16x16x16 chunk section (2 cells per byte).
const SECTION_NIBBLE_BYTES: usize = SECTION_CELLS / 2;

/// One 16x16x16 section of a chunk's block plane. `Uniform` keeps a flat
/// section (all air, solid stone, one repeated slab) at 0 heap bytes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LightSectionPlane {
    Uniform(LightBlock),
    Dense(Box<[LightBlock; SECTION_CELLS]>),
}

/// The caller's direct-build form of one chunk: one [`LightSectionPlane`] per
/// 16-block section, in `min_y..min_y + height` order, section-local index
/// `(dy << 8) | (dz << 4) | dx` — the same flat order `LightingChunk` stores.
///
/// This replaces the 98,304-cell `Vec<LightBlock>` staging plane the live-light
/// pass used to build and then classify again: the world layer fills sections
/// straight from the palette or terrain rows it already holds, and
/// `LightingChunk::from_planes` classifies each section exactly once. A
/// `Single` palette section costs one `light_properties` call and no scan at
/// all; a mixed section is mapped in one pass.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ChunkLightInput {
    sections: Vec<LightSectionPlane>,
}

impl ChunkLightInput {
    pub fn with_capacity(sections: usize) -> Self {
        Self {
            sections: Vec::with_capacity(sections),
        }
    }

    /// A section whose 4096 cells all hold `block`.
    pub fn push_uniform(&mut self, block: LightBlock) {
        self.sections.push(LightSectionPlane::Uniform(block));
    }

    /// A section whose cells are already mapped; `from_planes` re-compacts it
    /// if every cell agrees.
    pub fn push_dense(&mut self, cells: Box<[LightBlock; SECTION_CELLS]>) {
        self.sections.push(LightSectionPlane::Dense(cells));
    }

    /// Map one section's block states through `properties`, resolving each
    /// distinct state once. A section of one repeated state costs a compare walk
    /// and a single lookup; the rest are mapped in one pass — cells arrive in
    /// y/z/x order, so a state is only resolved when its run changes — and
    /// collapse back to uniform when every cell agrees.
    pub fn push_states(
        &mut self,
        states: &[u32; SECTION_CELLS],
        mut properties: impl FnMut(u32) -> LightBlock,
    ) {
        let first_state = states[0];
        if states[1..].iter().all(|&state| state == first_state) {
            self.push_uniform(properties(first_state));
            return;
        }
        let first = properties(first_state);
        let mut last_state = first_state;
        let mut last_block = first;
        let mut uniform = true;
        let mut cells = Box::new([first; SECTION_CELLS]);
        for (cell, &state) in cells.iter_mut().zip(states.iter()).skip(1) {
            if state != last_state {
                last_state = state;
                last_block = properties(state);
            }
            uniform &= last_block == first;
            *cell = last_block;
        }
        if uniform {
            self.push_uniform(first);
        } else {
            self.push_dense(cells);
        }
    }

    /// Overwrite one cell by flat chunk index `(dy << 8) | (dz << 4) | dx`,
    /// promoting that one section to dense only when the value actually
    /// differs — the live overlay's sparse edits land here.
    pub fn set(&mut self, index: usize, block: LightBlock) {
        let section = index >> 12;
        let local = index & (SECTION_CELLS - 1);
        if let Some(cells) = self.dense_section(section) {
            cells[local] = block;
            return;
        }
        let current = match &self.sections[section] {
            LightSectionPlane::Uniform(current) => *current,
            LightSectionPlane::Dense(_) => return,
        };
        if current == block {
            return;
        }
        let mut cells = Box::new([current; SECTION_CELLS]);
        cells[local] = block;
        self.sections[section] = LightSectionPlane::Dense(cells);
    }

    fn dense_section(&mut self, section: usize) -> Option<&mut Box<[LightBlock; SECTION_CELLS]>> {
        match &mut self.sections[section] {
            LightSectionPlane::Dense(cells) => Some(cells),
            LightSectionPlane::Uniform(_) => None,
        }
    }

    /// Section a flat `Vec<LightBlock>` in the same order. The `Vec<LightBlock>`
    /// entry points (`from_chunks`, `insert_chunks_incremental`, `add_chunks`)
    /// and the tests use this; the live path builds planes directly.
    fn from_flat(height: i32, blocks: Vec<LightBlock>) -> Self {
        assert_eq!(blocks.len(), height as usize * 256);
        let mut input = Self::with_capacity((height / 16) as usize);
        for cells in blocks.as_chunks::<SECTION_CELLS>().0 {
            let first = cells[0];
            if cells[1..].iter().all(|&block| block == first) {
                input.push_uniform(first);
            } else {
                let mut dense = Box::new([first; SECTION_CELLS]);
                dense.as_mut_slice().copy_from_slice(cells);
                input.push_dense(dense);
            }
        }
        input
    }
}

/// One 16x16x16 section of a 1-byte-per-cell plane (`states`, `occlusion_idx`,
/// or `light_nibbles`). Uniform sections (open sky, solid deep stone, dark
/// underground) cost 0 heap bytes instead of 4 KiB.
#[derive(Clone, Debug)]
enum ByteSection {
    Uniform(u8),
    Dense(Box<[u8; SECTION_CELLS]>),
}

impl PartialEq for ByteSection {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Uniform(a), Self::Uniform(b)) => a == b,
            (Self::Uniform(v), Self::Dense(arr)) | (Self::Dense(arr), Self::Uniform(v)) => {
                arr.iter().all(|&b| b == *v)
            }
            (Self::Dense(a), Self::Dense(b)) => a == b,
        }
    }
}

impl Eq for ByteSection {}

/// Per-section compressed 1-byte-per-cell plane indexed by flat chunk cell
/// index `(dy << 8) | (lz << 4) | lx`.
#[derive(Clone, Debug, Eq, PartialEq)]
struct SectionBytePlane {
    sections: Vec<ByteSection>,
}

impl SectionBytePlane {
    fn new_uniform(num_sections: usize, value: u8) -> Self {
        Self {
            sections: vec![ByteSection::Uniform(value); num_sections],
        }
    }

    fn from_sections(sections: Vec<ByteSection>) -> Self {
        Self { sections }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.sections.len() << 12
    }

    #[inline]
    pub fn get(&self, index: usize) -> u8 {
        match &self.sections[index >> 12] {
            ByteSection::Uniform(v) => *v,
            ByteSection::Dense(arr) => arr[index & (SECTION_CELLS - 1)],
        }
    }

    #[inline]
    pub fn set(&mut self, index: usize, value: u8) {
        let sec = &mut self.sections[index >> 12];
        match sec {
            ByteSection::Uniform(v) => {
                if *v != value {
                    let mut arr = Box::new([*v; SECTION_CELLS]);
                    arr[index & (SECTION_CELLS - 1)] = value;
                    *sec = ByteSection::Dense(arr);
                }
            }
            ByteSection::Dense(arr) => {
                arr[index & (SECTION_CELLS - 1)] = value;
            }
        }
    }

    pub fn fill(&mut self, value: u8) {
        self.sections.fill(ByteSection::Uniform(value));
    }

    fn compact_section(&mut self, section: usize) {
        if let ByteSection::Dense(arr) = &self.sections[section] {
            let first = arr[0];
            if arr[1..].iter().all(|&b| b == first) {
                self.sections[section] = ByteSection::Uniform(first);
            }
        }
    }

    pub fn compact(&mut self) {
        for section in 0..self.sections.len() {
            self.compact_section(section);
        }
    }

    fn heap_bytes(&self) -> usize {
        let vec_bytes = self.sections.capacity() * std::mem::size_of::<ByteSection>();
        let dense_bytes: usize = self
            .sections
            .iter()
            .map(|sec| match sec {
                ByteSection::Uniform(_) => 0,
                ByteSection::Dense(_) => SECTION_CELLS,
            })
            .sum();
        vec_bytes + dense_bytes
    }
}

impl std::ops::Index<usize> for SectionBytePlane {
    type Output = u8;

    #[inline]
    fn index(&self, index: usize) -> &u8 {
        match &self.sections[index >> 12] {
            ByteSection::Uniform(v) => v,
            ByteSection::Dense(arr) => &arr[index & (SECTION_CELLS - 1)],
        }
    }
}

/// One 16x16x16 section of a 4-bit-per-cell plane (`direct_sky`).
#[derive(Clone, Debug)]
enum NibbleSection {
    Uniform(u8),
    Dense(Box<[u8; SECTION_NIBBLE_BYTES]>),
}

impl PartialEq for NibbleSection {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Uniform(a), Self::Uniform(b)) => a == b,
            (Self::Uniform(v), Self::Dense(arr)) | (Self::Dense(arr), Self::Uniform(v)) => {
                let packed = *v | (*v << 4);
                arr.iter().all(|&b| b == packed)
            }
            (Self::Dense(a), Self::Dense(b)) => a == b,
        }
    }
}

impl Eq for NibbleSection {}

/// Per-section compressed 4-bit-per-cell plane indexed by flat chunk cell
/// index `(dy << 8) | (lz << 4) | lx`.
#[derive(Clone, Debug, Eq, PartialEq)]
struct SectionNibblePlane {
    sections: Vec<NibbleSection>,
}

impl SectionNibblePlane {
    fn new_uniform(num_sections: usize, level: u8) -> Self {
        Self {
            sections: vec![NibbleSection::Uniform(level & 15); num_sections],
        }
    }

    #[inline]
    pub fn get(&self, index: usize) -> u8 {
        match &self.sections[index >> 12] {
            NibbleSection::Uniform(v) => *v,
            NibbleSection::Dense(arr) => {
                get_packed_nibbles_slice(arr.as_slice(), index & (SECTION_CELLS - 1))
            }
        }
    }

    #[inline]
    pub fn set(&mut self, index: usize, level: u8) {
        let level = level & 15;
        let sec = &mut self.sections[index >> 12];
        match sec {
            NibbleSection::Uniform(v) => {
                if *v != level {
                    let fill = *v | (*v << 4);
                    let mut arr = Box::new([fill; SECTION_NIBBLE_BYTES]);
                    set_packed_nibbles_slice(
                        arr.as_mut_slice(),
                        index & (SECTION_CELLS - 1),
                        level,
                    );
                    *sec = NibbleSection::Dense(arr);
                }
            }
            NibbleSection::Dense(arr) => {
                set_packed_nibbles_slice(arr.as_mut_slice(), index & (SECTION_CELLS - 1), level);
            }
        }
    }

    pub fn fill(&mut self, level: u8) {
        let level = level & 15;
        self.sections.fill(NibbleSection::Uniform(level));
    }

    pub fn compact(&mut self) {
        for sec in &mut self.sections {
            if let NibbleSection::Dense(arr) = sec {
                let first = arr[0];
                let lo = first & 15;
                if (first >> 4) == lo && arr[1..].iter().all(|&b| b == first) {
                    *sec = NibbleSection::Uniform(lo);
                }
            }
        }
    }

    fn heap_bytes(&self) -> usize {
        let vec_bytes = self.sections.capacity() * std::mem::size_of::<NibbleSection>();
        let dense_bytes: usize = self
            .sections
            .iter()
            .map(|sec| match sec {
                NibbleSection::Uniform(_) => 0,
                NibbleSection::Dense(_) => SECTION_NIBBLE_BYTES,
            })
            .sum();
        vec_bytes + dense_bytes
    }
}

/// Cells pack two light levels per byte: even index in the low nibble.
#[inline]
fn get_packed_nibbles_slice(packed: &[u8], index: usize) -> u8 {
    (packed[index >> 1] >> ((index & 1) * 4)) & 15
}

#[inline]
fn set_packed_nibbles_slice(packed: &mut [u8], index: usize, level: u8) {
    let shift = (index & 1) * 4;
    packed[index >> 1] = (packed[index >> 1] & !(15 << shift)) | ((level & 15) << shift);
}

#[inline]
fn set_packed_nibbles(plane: &mut SectionNibblePlane, index: usize, level: u8) {
    plane.set(index, level);
}

/// One chunk's light window, decomposed into per-16-block-section compressed
/// planes: opacity+emission share one byte, the 6-byte `FaceOcclusion` sits in
/// a per-chunk palette behind a one-byte index, both light layers share one
/// nibble byte, and the attenuated sky floor packs two cells per byte. Any
/// 16x16x16 section that is uniform in a given plane (all-air open sky, solid
/// underground stone, dark caves) stays `Uniform` at 0 heap bytes instead of
/// allocating 2–4 KiB.
///
/// `direct_sky` is *not* a 0/15 flag: `refresh_column` attenuates the level
/// through translucent cover, so the field needs the whole nibble range.
#[derive(Clone, Debug, Eq, PartialEq)]
struct LightingChunk {
    // opacity in the low nibble, emission in the high, one byte per cell.
    states: SectionBytePlane,
    // Palette index per cell; u8::MAX escapes to `occlusions_wide` for a chunk
    // carrying more than 255 distinct occlusion shapes.
    occlusion_idx: SectionBytePlane,
    occlusions: Vec<FaceOcclusion>,
    occlusion_ids: LightingHashMap<FaceOcclusion, u8>,
    occlusions_wide: LightingHashMap<u32, FaceOcclusion>,
    // Attenuated direct skylight, first cell in the low nibble.
    direct_sky: SectionNibblePlane,
    // sky in the high nibble, block in the low, one byte per cell.
    light_nibbles: SectionBytePlane,
    // Highest cell in each column below full direct skylight. Used to skip
    // the uniform sky over adjacent columns during initialization.
    sky_top: [i32; 256],
    // Last batch that snapshotted each (kind, section).
    touched: Stamps,
}

impl LightingChunk {
    /// The `Vec<LightBlock>` entry point: sections a flat plane, then builds the
    /// stored planes from it. The live path skips the flat plane entirely
    /// (`from_planes` with the world's own palette/terrain rows).
    pub fn new(min_y: i32, height: i32, blocks: Vec<LightBlock>) -> Self {
        Self::from_planes(min_y, height, ChunkLightInput::from_flat(height, blocks))
    }

    /// Build the stored planes directly from one already-sectioned plane per
    /// section. A uniform section is O(1) and never touches 4096 cells; a dense
    /// one is classified in ONE pass here — states and occlusion palette in the
    /// same walk — and lands back on `Uniform` when it turns out flat.
    ///
    /// Byte-identical to the flat staging pass (`new`) over the equivalent
    /// cells, including the occlusion palette's insertion order, which is what
    /// keeps `occlusion_idx`/`occlusions` equal cell for cell.
    fn from_planes(min_y: i32, height: i32, input: ChunkLightInput) -> Self {
        assert!(height > 0 && height % 16 == 0);
        let num_sections = (height / 16) as usize;
        assert_eq!(input.sections.len(), num_sections);
        let len = height as usize * 256;
        let mut chunk = Self {
            states: SectionBytePlane::from_sections(Vec::with_capacity(num_sections)),
            occlusion_idx: SectionBytePlane::from_sections(Vec::with_capacity(num_sections)),
            occlusions: Vec::new(),
            occlusion_ids: LightingHashMap::default(),
            occlusions_wide: LightingHashMap::default(),
            direct_sky: SectionNibblePlane::new_uniform(num_sections, 0),
            light_nibbles: SectionBytePlane::new_uniform(num_sections, 0),
            sky_top: [min_y - 1; 256],
            touched: Stamps(vec![0; height as usize / 8]),
        };
        let mut states_sections = Vec::with_capacity(num_sections);
        let mut occ_sections = Vec::with_capacity(num_sections);
        for (sec, plane) in input.sections.into_iter().enumerate() {
            let base = sec << 12;
            match plane {
                LightSectionPlane::Uniform(block) => {
                    chunk.push_uniform_section(
                        base,
                        block,
                        &mut states_sections,
                        &mut occ_sections,
                    );
                }
                LightSectionPlane::Dense(cells) => {
                    chunk.push_section(
                        base,
                        cells.as_slice(),
                        &mut states_sections,
                        &mut occ_sections,
                    );
                }
            }
        }
        chunk.states = SectionBytePlane::from_sections(states_sections);
        chunk.occlusion_idx = SectionBytePlane::from_sections(occ_sections);
        debug_assert_eq!(chunk.states.len(), len);
        debug_assert_eq!(chunk.light_nibbles.len(), len);
        chunk
    }

    /// A section whose 4096 cells all hold `block`: one states byte, one
    /// occlusion palette slot.
    fn push_uniform_section(
        &mut self,
        base: usize,
        block: LightBlock,
        states_sections: &mut Vec<ByteSection>,
        occ_sections: &mut Vec<ByteSection>,
    ) {
        states_sections.push(ByteSection::Uniform(block.opacity | (block.emission << 4)));
        let slot = self.occlusion_slot(base, block.occlusion);
        if slot == u8::MAX {
            for local in 1..SECTION_CELLS {
                self.occlusions_wide
                    .insert((base + local) as u32, block.occlusion);
            }
        }
        occ_sections.push(ByteSection::Uniform(slot));
    }

    /// One section of `SECTION_CELLS` cells: states and occlusion plane,
    /// each `Uniform` when the section is flat in that dimension.
    fn push_section(
        &mut self,
        base: usize,
        slice: &[LightBlock],
        states_sections: &mut Vec<ByteSection>,
        occ_sections: &mut Vec<ByteSection>,
    ) {
        let first = slice[0];
        if slice[1..].iter().all(|&b| b == first) {
            self.push_uniform_section(base, first, states_sections, occ_sections);
            return;
        }
        let first_pe = first.opacity | (first.emission << 4);
        if slice[1..]
            .iter()
            .all(|b| (b.opacity | (b.emission << 4)) == first_pe)
        {
            states_sections.push(ByteSection::Uniform(first_pe));
        } else {
            let mut arr = Box::new([0u8; SECTION_CELLS]);
            for (dst, block) in arr.iter_mut().zip(slice) {
                *dst = block.opacity | (block.emission << 4);
            }
            states_sections.push(ByteSection::Dense(arr));
        }
        if slice[1..].iter().all(|b| b.occlusion == first.occlusion) {
            let slot = self.occlusion_slot(base, first.occlusion);
            if slot == u8::MAX {
                for local in 1..SECTION_CELLS {
                    self.occlusions_wide
                        .insert((base + local) as u32, first.occlusion);
                }
            }
            occ_sections.push(ByteSection::Uniform(slot));
        } else {
            let mut arr = Box::new([0u8; SECTION_CELLS]);
            for (local, block) in slice.iter().enumerate() {
                arr[local] = self.occlusion_slot(base + local, block.occlusion);
            }
            occ_sections.push(ByteSection::Dense(arr));
        }
    }

    /// The palette slot for `occlusion`, interning new shapes up to the u8
    /// bound; past it the cell index itself keys `occlusions_wide`.
    fn occlusion_slot(&mut self, index: usize, occlusion: FaceOcclusion) -> u8 {
        if let Some(&id) = self.occlusion_ids.get(&occlusion) {
            return id;
        }
        if self.occlusions.len() < u8::MAX as usize {
            let id = self.occlusions.len() as u8;
            self.occlusions.push(occlusion);
            self.occlusion_ids.insert(occlusion, id);
            return id;
        }
        self.occlusions_wide.insert(index as u32, occlusion);
        u8::MAX
    }

    pub fn light_block(&self, index: usize) -> LightBlock {
        let pe = self.states.get(index);
        let occlusion = match self.occlusion_idx.get(index) {
            u8::MAX => self
                .occlusions_wide
                .get(&(index as u32))
                .copied()
                .unwrap_or_default(),
            id => self.occlusions[id as usize],
        };
        LightBlock::with_occlusion(pe & 15, pe >> 4, occlusion)
    }

    pub fn set_block(&mut self, index: usize, block: LightBlock) -> LightBlock {
        let old = self.light_block(index);
        self.states
            .set(index, block.opacity | (block.emission << 4));
        let slot = self.occlusion_slot(index, block.occlusion);
        self.occlusion_idx.set(index, slot);
        if slot != u8::MAX {
            self.occlusions_wide.remove(&(index as u32));
        }
        old
    }

    #[inline]
    fn light_at(&self, kind: LightKind, index: usize) -> u8 {
        let packed = self.light_nibbles.get(index);
        match kind {
            LightKind::Sky => packed >> 4,
            LightKind::Block => packed & 15,
        }
    }

    fn set_light(&mut self, kind: LightKind, index: usize, level: u8) {
        let level = level & 15;
        let sec = &mut self.light_nibbles.sections[index >> 12];
        match sec {
            ByteSection::Uniform(v) => {
                let new = match kind {
                    LightKind::Sky => (*v & 15) | (level << 4),
                    LightKind::Block => (*v & !15) | level,
                };
                if new != *v {
                    let mut arr = Box::new([*v; SECTION_CELLS]);
                    arr[index & (SECTION_CELLS - 1)] = new;
                    *sec = ByteSection::Dense(arr);
                }
            }
            ByteSection::Dense(arr) => {
                let packed = &mut arr[index & (SECTION_CELLS - 1)];
                *packed = match kind {
                    LightKind::Sky => (*packed & 15) | (level << 4),
                    LightKind::Block => (*packed & !15) | level,
                };
            }
        }
    }

    #[inline]
    fn direct_sky_at(&self, index: usize) -> u8 {
        self.direct_sky.get(index)
    }

    /// Initializes `light_nibbles` sky levels from `direct_sky` (with block
    /// light cleared to 0), preserving uniform sections with zero allocation.
    fn copy_direct_sky_to_light(&mut self) {
        for (light_sec, sky_sec) in self
            .light_nibbles
            .sections
            .iter_mut()
            .zip(&self.direct_sky.sections)
        {
            *light_sec = match sky_sec {
                NibbleSection::Uniform(level) => ByteSection::Uniform(level << 4),
                NibbleSection::Dense(packed) => {
                    let mut arr = Box::new([0u8; SECTION_CELLS]);
                    for (j, &byte) in packed.iter().enumerate() {
                        arr[j * 2] = (byte & 15) << 4;
                        arr[j * 2 + 1] = byte & 0xf0;
                    }
                    ByteSection::Dense(arr)
                }
            };
        }
    }

    /// Seeds all emitting blocks in this chunk into `light_nibbles` and the
    /// BFS queue, skipping uniform non-emitting sections in O(1).
    fn seed_block_emitters(
        &mut self,
        cx: i32,
        cz: i32,
        min_y: i32,
        queue: &mut LightingVecDeque<(Position, u8)>,
    ) {
        for (sec_idx, state_sec) in self.states.sections.iter().enumerate() {
            let base = sec_idx << 12;
            match state_sec {
                ByteSection::Uniform(pe) => {
                    let emission = pe >> 4;
                    if emission > 0 {
                        match &mut self.light_nibbles.sections[sec_idx] {
                            ByteSection::Uniform(packed) => {
                                *packed = (*packed & !15) | emission;
                            }
                            ByteSection::Dense(arr) => {
                                for b in arr.iter_mut() {
                                    *b = (*b & !15) | emission;
                                }
                            }
                        }
                        for local in 0..SECTION_CELLS {
                            let i = base | local;
                            queue.push_back((
                                Position::new(
                                    cx * 16 + (i & 15) as i32,
                                    min_y + (i >> 8) as i32,
                                    cz * 16 + ((i >> 4) & 15) as i32,
                                ),
                                emission,
                            ));
                        }
                    }
                }
                ByteSection::Dense(arr) => {
                    for (local, &pe) in arr.iter().enumerate() {
                        let emission = pe >> 4;
                        if emission > 0 {
                            let i = base | local;
                            let light_sec = &mut self.light_nibbles.sections[sec_idx];
                            match light_sec {
                                ByteSection::Uniform(v) => {
                                    let new = (*v & !15) | emission;
                                    if new != *v {
                                        let mut light_arr = Box::new([*v; SECTION_CELLS]);
                                        light_arr[local] = new;
                                        *light_sec = ByteSection::Dense(light_arr);
                                    }
                                }
                                ByteSection::Dense(light_arr) => {
                                    light_arr[local] = (light_arr[local] & !15) | emission;
                                }
                            }
                            queue.push_back((
                                Position::new(
                                    cx * 16 + (i & 15) as i32,
                                    min_y + (i >> 8) as i32,
                                    cz * 16 + ((i >> 4) & 15) as i32,
                                ),
                                emission,
                            ));
                        }
                    }
                }
            }
        }
    }

    /// One section of one light kind, packed low-nibble-first exactly as the
    /// wire carries it — the canonical [`crate::bits::LightArray`]
    /// layout. Snapshot entries and update payloads share this form.
    pub fn pack_section(&self, kind: LightKind, section: usize) -> [u8; 2048] {
        match &self.light_nibbles.sections[section] {
            ByteSection::Uniform(packed) => {
                let level = match kind {
                    LightKind::Sky => packed >> 4,
                    LightKind::Block => packed & 15,
                };
                [level | (level << 4); 2048]
            }
            ByteSection::Dense(arr) => {
                let mut out = crate::bits::LightArray::new_zero();
                match kind {
                    LightKind::Sky => {
                        for (j, byte) in out.as_bytes_mut().iter_mut().enumerate() {
                            *byte = (arr[j * 2] >> 4) | (arr[j * 2 + 1] & 0xf0);
                        }
                    }
                    LightKind::Block => {
                        for (j, byte) in out.as_bytes_mut().iter_mut().enumerate() {
                            *byte = (arr[j * 2] & 15) | ((arr[j * 2 + 1] & 15) << 4);
                        }
                    }
                }
                *out.as_bytes()
            }
        }
    }

    pub fn store(&mut self, kind: LightKind, index: usize, level: u8, key: Chunk, snap: &mut SnapLog) {
        if self.light_at(kind, index) == level {
            return;
        }
        if snap.active {
            let section = index >> 12;
            let slot = kind as usize * (self.touched.0.len() / 2) + section;
            if self.touched.0[slot] != snap.batch {
                self.touched.0[slot] = snap.batch;
                snap.entries
                    .push((key, kind as usize, section, snap.arena.len()));
                snap.arena.extend_from_slice(&self.pack_section(kind, section));
            }
        }
        self.set_light(kind, index, level);
    }

    fn clear_light(&mut self) {
        self.direct_sky.fill(0);
        self.light_nibbles.fill(0);
    }

    fn heap_bytes(&self) -> usize {
        self.states.heap_bytes()
            + self.occlusion_idx.heap_bytes()
            + self.direct_sky.heap_bytes()
            + self.light_nibbles.heap_bytes()
            + self.occlusions.capacity() * std::mem::size_of::<FaceOcclusion>()
            + self.touched.0.capacity() * 4
            + self.occlusion_ids.capacity() * std::mem::size_of::<(FaceOcclusion, u8)>()
            + self.occlusions_wide.capacity() * std::mem::size_of::<(u32, FaceOcclusion)>()
    }
}

/// Chunk storage for the window: a dense slot vector plus a key index.
///
/// Every popped BFS cell steps through six faces, and hashing the neighbor's
/// chunk coordinate on each step was the dominant cost of settling a window.
/// Each slot instead carries a `[u32; 6]` face table in `Face::ALL` order —
/// the neighbor's slot, `ChunkSlab::NONE` when that face leaves the window —
/// so a cross-section step is one indexed load. A chunk column owns its whole
/// vertical extent, so `Down`/`Up` always resolve to the chunk itself.
///
/// Links are reciprocal and maintained on insert/remove, which is what lets a
/// removal unlink its neighbors without probing for their coordinates.
#[derive(Clone, Debug, Default)]
struct ChunkSlab {
    slots: Vec<Option<ChunkSlot>>,
    index: LightingHashMap<Chunk, u32>,
    free: Vec<u32>,
}

#[derive(Clone, Debug)]
struct ChunkSlot {
    key: Chunk,
    chunk: LightingChunk,
    links: [u32; 6],
}

impl ChunkSlab {
    /// Face-table sentinel: no chunk beyond this face.
    pub const NONE: u32 = u32::MAX;

    pub fn get(&self, key: &Chunk) -> Option<&LightingChunk> {
        let slot = *self.index.get(key)?;
        self.slots.get(slot as usize)?.as_ref().map(|slot| &slot.chunk)
    }

    pub fn get_mut(&mut self, key: &Chunk) -> Option<&mut LightingChunk> {
        let slot = *self.index.get(key)?;
        self.slots
            .get_mut(slot as usize)?
            .as_mut()
            .map(|slot| &mut slot.chunk)
    }

    pub fn contains_key(&self, key: &Chunk) -> bool {
        self.index.contains_key(key)
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut LightingChunk> {
        self.slots
            .iter_mut()
            .filter_map(|slot| slot.as_mut())
            .map(|slot| &mut slot.chunk)
    }

    pub fn slot_of(&self, key: Chunk) -> Option<u32> {
        self.index.get(&key).copied()
    }

    fn slot_mut(&mut self, slot: u32) -> Option<&mut ChunkSlot> {
        self.slots.get_mut(slot as usize)?.as_mut()
    }

    pub fn chunk(&self, slot: u32) -> Option<&LightingChunk> {
        self.slots
            .get(slot as usize)
            .and_then(|slot| slot.as_ref())
            .map(|slot| &slot.chunk)
    }

    fn chunk_mut(&mut self, slot: u32) -> Option<&mut LightingChunk> {
        self.slot_mut(slot).map(|slot| &mut slot.chunk)
    }

    pub fn links(&self, slot: u32) -> [u32; 6] {
        self.slots
            .get(slot as usize)
            .and_then(|slot| slot.as_ref())
            .map_or([Self::NONE; 6], |slot| slot.links)
    }

    pub fn insert(&mut self, key: Chunk, chunk: LightingChunk) {
        if let Some(slot) = self.slot_of(key) {
            if let Some(existing) = self.slot_mut(slot) {
                existing.chunk = chunk;
            }
            return;
        }
        let slot = match self.free.pop() {
            Some(slot) => {
                self.slots[slot as usize] = Some(ChunkSlot {
                    key,
                    chunk,
                    links: [Self::NONE; 6],
                });
                slot
            }
            None => {
                self.slots.push(Some(ChunkSlot {
                    key,
                    chunk,
                    links: [Self::NONE; 6],
                }));
                (self.slots.len() - 1) as u32
            }
        };
        self.index.insert(key, slot);
        for face in [Face::West, Face::East, Face::North, Face::South] {
            let (dx, _, dz) = face.offset();
            let Some(neighbor) = self.slot_of((key.0 + dx, key.1 + dz)) else {
                continue;
            };
            if let Some(added) = self.slot_mut(slot) {
                added.links[face as usize] = neighbor;
            }
            if let Some(other) = self.slot_mut(neighbor) {
                other.links[face.opposite() as usize] = slot;
            }
        }
        if let Some(added) = self.slot_mut(slot) {
            added.links[Face::Down as usize] = slot;
            added.links[Face::Up as usize] = slot;
        }
    }

    pub fn remove(&mut self, key: &Chunk) -> Option<LightingChunk> {
        let slot = self.index.remove(key)?;
        let removed = self.slots.get_mut(slot as usize)?.take()?;
        for other in removed.links {
            if other == Self::NONE || other == slot {
                continue;
            }
            if let Some(neighbor) = self.slot_mut(other) {
                for link in neighbor.links.iter_mut() {
                    if *link == slot {
                        *link = Self::NONE;
                    }
                }
            }
        }
        self.free.push(slot);
        Some(removed.chunk)
    }

    pub fn retain(&mut self, mut keep: impl FnMut(&Chunk, &LightingChunk) -> bool) {
        let mut unloaded: Vec<Chunk> = Vec::new();
        for slot in self.slots.iter().flatten() {
            if !keep(&slot.key, &slot.chunk) {
                unloaded.push(slot.key);
            }
        }
        for key in unloaded {
            self.remove(&key);
        }
    }
}

struct ChunkSlabIter<'a> {
    slots: std::slice::Iter<'a, Option<ChunkSlot>>,
}

impl<'a> Iterator for ChunkSlabIter<'a> {
    type Item = (&'a Chunk, &'a LightingChunk);

    fn next(&mut self) -> Option<Self::Item> {
        self.slots
            .by_ref()
            .flatten()
            .next()
            .map(|slot| (&slot.key, &slot.chunk))
    }
}

impl<'a> IntoIterator for &'a ChunkSlab {
    type Item = (&'a Chunk, &'a LightingChunk);
    type IntoIter = ChunkSlabIter<'a>;

    fn into_iter(self) -> Self::IntoIter {
        ChunkSlabIter {
            slots: self.slots.iter(),
        }
    }
}

struct ChunkSlabIterMut<'a> {
    slots: std::slice::IterMut<'a, Option<ChunkSlot>>,
}

impl<'a> Iterator for ChunkSlabIterMut<'a> {
    type Item = (&'a Chunk, &'a mut LightingChunk);

    fn next(&mut self) -> Option<Self::Item> {
        self.slots
            .by_ref()
            .flatten()
            .next()
            .map(|slot| (&slot.key, &mut slot.chunk))
    }
}

impl<'a> IntoIterator for &'a mut ChunkSlab {
    type Item = (&'a Chunk, &'a mut LightingChunk);
    type IntoIter = ChunkSlabIterMut<'a>;

    fn into_iter(self) -> Self::IntoIter {
        ChunkSlabIterMut {
            slots: self.slots.iter_mut(),
        }
    }
}

/// Edge cells in surviving neighbors bordering a removed column. Shared by
/// both engine flavors so unloading settles the same 14-step border patch
/// before the chunk leaves the window.
fn removal_border_cells(
    min_y: i32,
    height: i32,
    is_loaded: impl Fn(Chunk) -> bool,
    removed: &[Chunk],
) -> Vec<Position> {
    let mut changed: Vec<Position> = Vec::new();
    for &(cx, cz) in removed {
        if !is_loaded((cx, cz)) {
            continue;
        }
        for (dx, dz) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
            let neighbor @ (nx, nz) = (cx + dx, cz + dz);
            if !is_loaded(neighbor) || removed.contains(&neighbor) {
                continue;
            }
            for edge in 0..16i32 {
                let (lx, lz) = match (dx, dz) {
                    (1, 0) => (0, edge),
                    (-1, 0) => (15, edge),
                    (0, 1) => (edge, 0),
                    _ => (edge, 15),
                };
                for dy in 0..height {
                    changed.push(Position::new(nx * 16 + lx, min_y + dy, nz * 16 + lz));
                }
            }
        }
    }
    changed
}

impl IncrementalLighting {
    pub fn new(min_y: i32, height: i32) -> Self {
        Self::from_chunks(min_y, height, true, [])
    }

    /// Initialize together so a neighbor can contribute light without a
    /// complete rebuild for every added chunk. Cells are ordered y, z, x.
    ///
    /// `chunks` carries one [`ChunkLightInput`] per chunk — the direct
    /// per-section planes the live path builds from its palette/terrain rows.
    pub fn from_planes(
        min_y: i32,
        height: i32,
        has_skylight: bool,
        chunks: impl IntoIterator<Item = (Chunk, ChunkLightInput)>,
    ) -> Self {
        let mut slab = ChunkSlab::default();
        for (key, input) in chunks {
            slab.insert(key, LightingChunk::from_planes(min_y, height, input));
        }
        Self::assemble(min_y, height, has_skylight, slab)
    }

    /// Flat-plane form of [`Self::from_planes`]: each chunk arrives as a
    /// `height * 256` `Vec<LightBlock>`.
    pub fn from_chunks(
        min_y: i32,
        height: i32,
        has_skylight: bool,
        chunks: impl IntoIterator<Item = (Chunk, Vec<LightBlock>)>,
    ) -> Self {
        let mut slab = ChunkSlab::default();
        for (key, blocks) in chunks {
            slab.insert(key, LightingChunk::new(min_y, height, blocks));
        }
        Self::assemble(min_y, height, has_skylight, slab)
    }

    fn assemble(min_y: i32, height: i32, has_skylight: bool, chunks: ChunkSlab) -> Self {
        assert!(min_y % 16 == 0 && height > 0 && height % 16 == 0);
        assert!(height / 16 + 2 <= 64, "section masks must fit in u64");
        let mut engine = Self {
            min_y,
            height,
            has_skylight,
            chunks,
            snap: SnapLog::default(),
            scratch: Scratch::default(),
        };
        engine.rebuild();
        engine
    }

    #[inline]
    pub fn flat(min_y: i32, height: i32, p: Position) -> Option<usize> {
        let dy = p.y - min_y;
        (0..height)
            .contains(&dy)
            .then_some((dy as usize) << 8 | ((p.z & 15) as usize) << 4 | (p.x & 15) as usize)
    }

    #[inline]
    pub fn index(&self, p: Position) -> Option<usize> {
        Self::flat(self.min_y, self.height, p)
    }

    #[inline]
    fn cell(&self, p: Position) -> Option<(&LightingChunk, usize)> {
        Some((self.chunks.get(&p.chunk())?, self.index(p)?))
    }

    pub fn source(&self, kind: LightKind, p: Position) -> u8 {
        self.cell(p).map_or(0, |(chunk, index)| match kind {
            LightKind::Sky => chunk.direct_sky_at(index),
            LightKind::Block => chunk.states[index] >> 4,
        })
    }

    pub fn level(&self, kind: LightKind, p: Position) -> u8 {
        self.cell(p)
            .map_or(0, |(chunk, index)| chunk.light_at(kind, index))
    }

    fn set_level(&mut self, kind: LightKind, p: Position, level: u8) {
        if let Some(index) = self.index(p) {
            let key = p.chunk();
            if let Some(chunk) = self.chunks.get_mut(&key) {
                chunk.store(kind, index, level, key, &mut self.snap);
            }
        }
    }

    /// Marks a loaded cell as part of the patch; false if absent or already marked.
    fn claim(&mut self, p: Position, patch: &mut LightingHashSet<Position>) -> bool {
        self.index(p).is_some()
            && self.chunks.contains_key(&p.chunk())
            && patch.insert(p)
    }

    fn propagate(
        &mut self,
        kind: LightKind,
        queue: &mut LightingVecDeque<(Position, u8)>,
        patch: Option<&LightingHashSet<Position>>,
    ) {
        let Self {
            min_y,
            height,
            chunks,
            snap,
            ..
        } = self;
        let (min_y, height) = (*min_y, *height);
        while let Some((p, level)) = queue.pop_front() {
            if level <= 1 {
                continue;
            }
            let Some(index) = Self::flat(min_y, height, p) else {
                continue;
            };
            let p_chunk = p.chunk();
            let Some(slot) = chunks.slot_of(p_chunk) else {
                continue;
            };
            // One load per boundary face instead of one hash probe: the face
            // table was linked when the chunk entered the window, while steps
            // that stay inside `p_chunk` target `slot` directly.
            let links = chunks.links(slot);
            let from = match chunks.chunk(slot) {
                Some(chunk) if chunk.light_at(kind, index) == level => chunk.light_block(index),
                _ => continue,
            };
            for (face, next) in p.adjacent() {
                let Some(index) = Self::flat(min_y, height, next) else {
                    continue;
                };
                if patch.is_some_and(|set| !set.contains(&next)) {
                    continue;
                }
                let next_chunk = next.chunk();
                let target = if next_chunk == p_chunk {
                    slot
                } else {
                    links[face as usize]
                };
                if target == ChunkSlab::NONE {
                    continue;
                }
                let Some(chunk) = chunks.chunk_mut(target) else {
                    continue;
                };
                let candidate = from.transmitted(face, chunk.light_block(index), level);
                if candidate > chunk.light_at(kind, index) {
                    chunk.store(kind, index, candidate, next_chunk, snap);
                    queue.push_back((next, candidate));
                }
            }
        }
    }

    pub fn rebuild(&mut self) {
        // The block and sky BFS queues ride the engine scratch: `load_chunk`
        // and the coverage-miss path in the game layer rebuild often, and two
        // fresh multi-kilobyte `VecDeque`s per rebuild were pure heap churn.
        let mut scratch = std::mem::take(&mut self.scratch);
        scratch.queue.clear();
        for (&(cx, cz), chunk) in &mut self.chunks {
            chunk.clear_light();
            if self.has_skylight {
                for i in 0..256 {
                    Self::refresh_column(self.min_y, self.height, chunk, i, &mut |_| {});
                }
                chunk.direct_sky.compact();
                chunk.copy_direct_sky_to_light();
            }
            chunk.seed_block_emitters(cx, cz, self.min_y, &mut scratch.queue);
        }

        self.propagate(LightKind::Block, &mut scratch.queue, None);
        if !self.has_skylight {
            for chunk in self.chunks.values_mut() {
                chunk.light_nibbles.compact();
            }
            self.stash_scratch(scratch);
            return;
        }
        // Direct light already handles vertical propagation. Seed the spread
        // where a column can illuminate a less-lit horizontal neighbor.
        scratch.frontier.clear();
        for (&(cx, cz), chunk) in &self.chunks {
            for i in 0..256 {
                let x = cx * 16 + (i & 15) as i32;
                let z = cz * 16 + (i >> 4) as i32;
                for (dx, dz) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                    let nx = x + dx;
                    let nz = z + dz;
                    let Some(other) = self.chunks.get(&(nx >> 4, nz >> 4)) else {
                        continue;
                    };
                    let ni = ((nz & 15) << 4 | (nx & 15)) as usize;
                    for y in self.min_y..=other.sky_top[ni] {
                        let offset = ((y - self.min_y) as usize) << 8;
                        let from = chunk.direct_sky_at(offset | i);
                        if from > other.direct_sky_at(offset | ni) + 1 {
                            scratch.frontier.push_back((Position::new(x, y, z), from));
                        }
                    }
                }
            }
        }
        self.propagate(LightKind::Sky, &mut scratch.frontier, None);
        for chunk in self.chunks.values_mut() {
            chunk.light_nibbles.compact();
        }
        self.stash_scratch(scratch);
    }

    /// Insert chunks that newly entered the window without rebuilding the
    /// settled ones.
    ///
    /// Each new chunk gets the same private state `from_chunks` computes —
    /// refreshed skylight columns, emitter seeds, and the lateral-sky seed
    /// pass over its own columns (covering pairs inside the inserted set and
    /// pairs that reach into already-settled terrain). For the opposite
    /// direction, every settled cell sharing a border face with a new chunk is
    /// queued with its current level: that stored value is the fixpoint level
    /// a `from_chunks` over the union would carry across the same face, and
    /// re-emitting it replays exactly the wavefront that crosses the
    /// boundary. Propagation is monotone and adding chunks only adds light
    /// paths, so the seed superset converges to the union's fixpoint — pinned
    /// cell-for-cell by `perf_light_incremental_insert_matches_full_from_chunks`.
    pub fn insert_planes_incremental(&mut self, new_chunks: Vec<(Chunk, ChunkLightInput)>) {
        let mut scratch = std::mem::take(&mut self.scratch);
        scratch.queue.clear();
        scratch.frontier.clear();
        let mut inserted: Vec<Chunk> = Vec::with_capacity(new_chunks.len());
        for (key @ (cx, cz), input) in new_chunks {
            if self.chunks.contains_key(&key) {
                continue;
            }
            let mut chunk = LightingChunk::from_planes(self.min_y, self.height, input);
            if self.has_skylight {
                for i in 0..256 {
                    Self::refresh_column(self.min_y, self.height, &mut chunk, i, &mut |_| {});
                }
                chunk.direct_sky.compact();
                chunk.copy_direct_sky_to_light();
            }
            chunk.seed_block_emitters(cx, cz, self.min_y, &mut scratch.queue);
            self.chunks.insert(key, chunk);
            inserted.push(key);
        }
        // Already-settled cells that touch a new chunk replay their light into
        // it: the border cell already holds the level the union's build would
        // produce there, so queuing it reproduces the crossing wavefront. New
        // chunks seed their own emitters above; settled chunks are never
        // rescanned — `rebuild`'s pair seeding is replayed below only for
        // columns that live in an inserted chunk.
        for &(cx, cz) in &inserted {
            for (dx, dz) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                let neighbor @ (nx, nz) = (cx + dx, cz + dz);
                if inserted.contains(&neighbor) {
                    continue;
                }
                let Some(chunk) = self.chunks.get(&neighbor) else {
                    continue;
                };
                for edge in 0..16i32 {
                    let (lx, lz) = match (dx, dz) {
                        (1, 0) => (0, edge),
                        (-1, 0) => (15, edge),
                        (0, 1) => (edge, 0),
                        _ => (edge, 15),
                    };
                    let column = ((lz as usize) << 4) | lx as usize;
                    for dy in 0..self.height {
                        let index = ((dy as usize) << 8) | column;
                        let block = chunk.light_at(LightKind::Block, index);
                        if block > 1 {
                            scratch.queue.push_back((
                                Position::new(nx * 16 + lx, self.min_y + dy, nz * 16 + lz),
                                block,
                            ));
                        }
                        let sky = chunk.light_at(LightKind::Sky, index);
                        if sky > 1 {
                            scratch.frontier.push_back((
                                Position::new(nx * 16 + lx, self.min_y + dy, nz * 16 + lz),
                                sky,
                            ));
                        }
                    }
                }
            }
        }
        self.propagate(LightKind::Block, &mut scratch.queue, None);
        if self.has_skylight {
            for &(cx, cz) in &inserted {
                let Some(chunk) = self.chunks.get(&(cx, cz)) else {
                    continue;
                };
                for i in 0..256 {
                    let x = cx * 16 + (i & 15) as i32;
                    let z = cz * 16 + (i >> 4) as i32;
                    for (dx, dz) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                        let nx = x + dx;
                        let nz = z + dz;
                        let Some(other) = self.chunks.get(&(nx >> 4, nz >> 4)) else {
                            continue;
                        };
                        let ni = ((nz & 15) << 4 | (nx & 15)) as usize;
                        for y in self.min_y..=other.sky_top[ni] {
                            let offset = ((y - self.min_y) as usize) << 8;
                            let from = chunk.direct_sky_at(offset | i);
                            if from > other.direct_sky_at(offset | ni) + 1 {
                                scratch
                                    .frontier
                                    .push_back((Position::new(x, y, z), from));
                            }
                        }
                    }
                }
            }
        }
        self.propagate(LightKind::Sky, &mut scratch.frontier, None);
        for key in &inserted {
            if let Some(chunk) = self.chunks.get_mut(key) {
                chunk.light_nibbles.compact();
            }
        }
        self.stash_scratch(scratch);
    }

    /// Flat-plane form of [`Self::insert_planes_incremental`].
    pub fn insert_chunks_incremental(&mut self, new_chunks: Vec<(Chunk, Vec<LightBlock>)>) {
        let height = self.height;
        self.insert_planes_incremental(
            new_chunks
                .into_iter()
                .map(|(key, blocks)| (key, ChunkLightInput::from_flat(height, blocks)))
                .collect(),
        );
    }

    /// Drop chunks from the window and settle the border ring that lost their
    /// contribution, without rebuilding the rest.
    ///
    /// Light reaching a surviving cell through a removed chunk fades at least
    /// one step per hop, so every cell the removal can darken sits within 14
    /// Manhattan steps of the hole — the same radius `relight_patch` already
    /// invalidates. Cells beyond it hold values no hole path could produce.
    pub fn remove_chunks(&mut self, removed: &[Chunk]) {
        let changed = removal_border_cells(self.min_y, self.height, |key| {
            self.chunks.contains_key(&key)
        }, removed);
        self.chunks.retain(|key, _| !removed.contains(key));
        if changed.is_empty() {
            return;
        }
        let mut scratch = std::mem::take(&mut self.scratch);
        self.relight_patch(LightKind::Block, &changed, &mut scratch);
        if self.has_skylight {
            self.relight_patch(LightKind::Sky, &changed, &mut scratch);
        }
        self.stash_scratch(scratch);
    }

    /// Computes direct skylight independently of the lateral light field.
    ///
    /// Vanilla resolves a column in two regimes. Every cell above the first
    /// sky-blocking one is a direct source holding 15: `findLowestSourceY`
    /// scans down and returns the first blocking cell plus one, where a cell
    /// blocks when its light block is non-zero or its up face joins the cell
    /// above into a sealed face; `SkyLightEngine.checkNode` then treats
    /// `y >= lowestSourceY` as a source. Below that nothing is a source again,
    /// however transparent the blocks are, so the column is plain propagation
    /// and pays the same `max(1, light block)` step and the same face test the
    /// lateral BFS uses. A canopy therefore darkens the air under it one level
    /// per block, the way the settled field would, instead of holding the
    /// level under the topmost leaf forever.
    fn refresh_column(
        min_y: i32,
        height: i32,
        chunk: &mut LightingChunk,
        column: usize,
        changed: &mut impl FnMut(i32),
    ) {
        let mut level = 15u8;
        // Set once the column leaves the source regime.
        let mut below_sources = false;
        // The cell above this one; the virtual cell over the column top is
        // open sky, whose empty shape is what vanilla compares the first
        // block against.
        let mut above = LightBlock::new(0, 0);
        let mut top = min_y - 1;
        for dy in (0..height).rev() {
            let i = ((dy as usize) << 8) | column;
            if level == 0 && below_sources {
                // A blocked, fully attenuated cell can never brighten below
                // itself: the step cost is at least one level and a seal only
                // zeroes. Skip the palette lookups, which is the whole cost of
                // a dark column.
                if chunk.direct_sky_at(i) != 0 {
                    set_packed_nibbles(&mut chunk.direct_sky, i, 0);
                    changed(min_y + dy);
                }
                continue;
            }
            let block = chunk.light_block(i);
            level = if !below_sources
                && block.opacity == 0
                && !above.occlusion.seals(Face::Down, block.occlusion)
            {
                15
            } else {
                below_sources = true;
                above.transmitted(Face::Down, block, level)
            };
            above = block;
            if level < 15 {
                top = top.max(min_y + dy);
            }
            if chunk.direct_sky_at(i) != level {
                set_packed_nibbles(&mut chunk.direct_sky, i, level);
                changed(min_y + dy);
            }
        }
        chunk.sky_top[column] = top;
    }

    /// Adds chunks the live engine does not cover yet, then re-derives the
    /// light field once. The game layer uses this when the edit halo outgrows
    /// the engine's chunk set: the already-loaded neighbours stay, so only the
    /// missing chunks' terrain has to be snapshotted. `rebuild` runs over the
    /// union either way — extra chunks only add accurate propagation context.
    pub fn add_chunks(&mut self, chunks: impl IntoIterator<Item = (Chunk, Vec<LightBlock>)>) {
        let height = self.height;
        self.add_planes(
            chunks
                .into_iter()
                .map(|(key, blocks)| (key, ChunkLightInput::from_flat(height, blocks))),
        );
    }

    /// Plane form of [`Self::add_chunks`].
    pub fn add_planes(&mut self, chunks: impl IntoIterator<Item = (Chunk, ChunkLightInput)>) {
        let mut added = false;
        for ((cx, cz), input) in chunks {
            if !self.chunks.contains_key(&(cx, cz)) {
                self.chunks.insert(
                    (cx, cz),
                    LightingChunk::from_planes(self.min_y, self.height, input),
                );
                added = true;
            }
        }
        if added {
            self.rebuild();
        }
    }

    /// Store a detached scratch back on the engine, shrinking any buffer
    /// whose retained capacity outgrew [`SCRATCH_KEEP_BYTES`].
    fn stash_scratch(&mut self, mut scratch: Scratch) {
        bound_vec_scratch(&mut scratch.patch);
        // `HashSet` capacity is in buckets, not bytes; the bound is the same
        // 256 KiB ceiling at a worst-case ~48 B/entry load factor.
        if scratch.patch_set.capacity() > SCRATCH_KEEP_BYTES / 48 {
            let mut set = LightingHashSet::with_capacity_and_hasher(
                SCRATCH_KEEP_BYTES / 48,
                BuildHasherDefault::default(),
            );
            set.extend(scratch.patch_set.drain());
            scratch.patch_set = set;
        }
        bound_deque_scratch(&mut scratch.frontier);
        bound_deque_scratch(&mut scratch.queue);
        bound_vec_scratch(&mut scratch.block_changes);
        bound_vec_scratch(&mut scratch.sky_changes);
        bound_vec_scratch(&mut scratch.columns);
        self.scratch = scratch;
    }

    /// The two BFS passes limit invalidation to 14 Manhattan steps per changed
    /// light source, because a level-15 source cannot illuminate a fifteenth step.
    /// Cells outside that region preserve their previously settled light.
    fn relight_patch(
        &mut self,
        kind: LightKind,
        changed: &[Position],
        scratch: &mut Scratch,
    ) -> usize {
        if changed.is_empty() {
            return 0;
        }
        let Scratch {
            patch,
            patch_set,
            frontier,
            queue,
            ..
        } = scratch;
        patch.clear();
        patch_set.clear();
        frontier.clear();
        queue.clear();
        for &p in changed {
            if self.claim(p, patch_set) {
                patch.push(p);
                frontier.push_back((p, 0u8));
            }
        }
        while let Some((p, distance)) = frontier.pop_front() {
            if distance == 14 {
                continue;
            }
            for (_, n) in p.adjacent() {
                if self.claim(n, patch_set) {
                    patch.push(n);
                    frontier.push_back((n, distance + 1));
                }
            }
        }
        // Visit the patch in section-local Z-order: the darken and reseed
        // passes below would otherwise walk cells in arbitrary BFS order, so
        // a Morton walk keeps `set_level`/`cell` lookups spatially local.
        // The passes are order-free — darkening is idempotent and reseeding
        // reads only settled, non-patch boundary light — so this reorders
        // work, never results.
        patch.sort_unstable_by_key(|&p| {
            let (cx, cz) = p.chunk();
            (
                cx,
                cz,
                (p.y - self.min_y) >> 4,
                crate::morton::morton3_encode_u4(
                    (p.x & 15) as u8,
                    (p.y & 15) as u8,
                    (p.z & 15) as u8,
                ),
            )
        });
        // Darkening first is essential when an emitter is removed or opacity
        // rises. The surviving external boundary remains valid at distance 15.
        for &p in patch.iter() {
            self.set_level(kind, p, 0);
        }
        for &p in patch.iter() {
            let mut level = self.source(kind, p);
            let Some((chunk, index)) = self.cell(p) else {
                continue;
            };
            let target = chunk.light_block(index);
            for (face, neighbor) in p.adjacent() {
                if !patch_set.contains(&neighbor) {
                    if let Some((chunk, index)) = self.cell(neighbor) {
                        let incoming = chunk.light_at(kind, index);
                        level = level.max(chunk.light_block(index).transmitted(
                            face.opposite(),
                            target,
                            incoming,
                        ));
                    }
                }
            }
            if level > 0 {
                self.set_level(kind, p, level);
                queue.push_back((p, level));
            }
        }
        self.propagate(kind, queue, Some(patch_set));
        patch.len()
    }

    /// Replays an edit batch against a complete pre-edit window. Each affected
    /// light patch is settled once, even when several blocks change in a tick.
    pub fn edit_batch(
        &mut self,
        edits: impl IntoIterator<Item = (Position, LightBlock)>,
        targets: impl IntoIterator<Item = Chunk>,
    ) -> LightUpdate {
        if self.snap.batch == u32::MAX {
            for chunk in self.chunks.values_mut() {
                chunk.touched.0.fill(0);
            }
            self.snap.batch = 0;
        }
        self.snap.batch += 1;
        self.snap.entries.clear();
        self.snap.arena.clear();
        self.snap.active = true;
        // The change lists ride the engine scratch: a tick of edits used to
        // allocate three fresh `Vec`s before either relight pass ran.
        let mut scratch = std::mem::take(&mut self.scratch);
        let mut block_changes = std::mem::take(&mut scratch.block_changes);
        let mut sky_changes = std::mem::take(&mut scratch.sky_changes);
        let mut columns = std::mem::take(&mut scratch.columns);
        for (p, block) in edits {
            let Some(i) = self.index(p) else { continue };
            let Some(chunk) = self.chunks.get_mut(&p.chunk()) else {
                continue;
            };
            let old = chunk.set_block(i, block);
            if old == block {
                continue;
            }
            block_changes.push(p);
            if self.has_skylight
                && (old.opacity != block.opacity || old.occlusion != block.occlusion)
            {
                columns.push((p.x, p.z));
                // The lateral path can change even below a roof with no direct sky.
                sky_changes.push(p);
            }
        }
        columns.sort_unstable();
        columns.dedup();
        let mut last_col_chunk: Option<Chunk> = None;
        for (x, z) in columns.drain(..) {
            let col_chunk = (x >> 4, z >> 4);
            let Some(chunk) = self.chunks.get_mut(&col_chunk) else {
                continue;
            };
            let i = ((z & 15) << 4 | (x & 15)) as usize;
            Self::refresh_column(self.min_y, self.height, chunk, i, &mut |y| {
                sky_changes.push(Position::new(x, y, z));
            });
            if last_col_chunk != Some(col_chunk) {
                if let Some(prev_chunk) =
                    last_col_chunk.and_then(|prev| self.chunks.get_mut(&prev))
                {
                    prev_chunk.direct_sky.compact();
                }
                last_col_chunk = Some(col_chunk);
            }
        }
        if let Some(prev_chunk) = last_col_chunk.and_then(|prev| self.chunks.get_mut(&prev)) {
            prev_chunk.direct_sky.compact();
        }
        let work = self.relight_patch(LightKind::Sky, &sky_changes, &mut scratch)
            + self.relight_patch(LightKind::Block, &block_changes, &mut scratch);
        self.snap.active = false;
        self.snap.entries.sort_unstable();
        for &p in &block_changes {
            if let Some(chunk) = self.chunks.get_mut(&p.chunk()) {
                let section = ((p.y - self.min_y) as usize) >> 4;
                chunk.states.compact_section(section);
                chunk.occlusion_idx.compact_section(section);
            }
        }
        for &(key, _, section, _) in &self.snap.entries {
            if let Some(chunk) = self.chunks.get_mut(&key) {
                chunk.light_nibbles.compact_section(section);
            }
        }
        // Hand the drained lists back: their capacity is the next batch's
        // allocation it no longer has to make.
        block_changes.clear();
        sky_changes.clear();
        scratch.block_changes = block_changes;
        scratch.sky_changes = sky_changes;
        scratch.columns = columns;
        self.stash_scratch(scratch);
        let mut updates = Vec::new();
        for chunk in targets {
            let Some(light) = self.chunks.get(&chunk) else {
                continue;
            };
            let mut update = ChunkLightUpdate {
                chunk,
                ..Default::default()
            };
            let start = self.snap.entries.partition_point(|e| e.0 < chunk);
            for &(key, kind, section, offset) in &self.snap.entries[start..] {
                if key != chunk {
                    break;
                }
                let kind = [LightKind::Sky, LightKind::Block][kind];
                let packed = light.pack_section(kind, section);
                if self.snap.arena[offset..offset + 2048] == packed {
                    continue;
                }
                let bit = 1u64 << (section + 1);
                let (mask, empty, sections) = match kind {
                    LightKind::Sky => (
                        &mut update.sky_mask,
                        &mut update.empty_sky_mask,
                        &mut update.sky_sections,
                    ),
                    LightKind::Block => (
                        &mut update.block_mask,
                        &mut update.empty_block_mask,
                        &mut update.block_sections,
                    ),
                };
                // The canonical `LightArray` owns the same 2048 packed bytes;
                // its all-zero check is the wire's empty-mask predicate.
                if crate::bits::LightArray::from_bytes(packed).is_all_zero() {
                    *empty |= bit;
                } else {
                    *mask |= bit;
                    sections.push((section + 1, packed));
                }
            }
            if update.sky_mask | update.empty_sky_mask | update.block_mask | update.empty_block_mask
                != 0
            {
                updates.push(update);
            }
        }
        // Same retention bound as the BFS scratch: a huge batch's snapshot
        // arena must not stay resident once the updates are built.
        bound_vec_scratch(&mut self.snap.arena);
        bound_vec_scratch(&mut self.snap.entries);
        updates.sort_by_key(|update| update.chunk);
        LightUpdate {
            chunks: updates,
            invalidated_cells: work,
        }
    }

    /// Packed 16x16x16 sections, including one guard section below and above
    /// the dimension. The section at index zero begins at `min_y - 16`.
    pub fn sections(&self, chunk: Chunk, kind: LightKind) -> Vec<[u8; 2048]> {
        let count = (self.height / 16 + 2) as usize;
        let mut out = vec![[0u8; 2048]; count];
        if let Some(chunk) = self.chunks.get(&chunk) {
            for (section, array) in out[1..count - 1].iter_mut().enumerate() {
                *array = chunk.pack_section(kind, section);
            }
            if self.has_skylight && kind == LightKind::Sky {
                out[count - 1].fill(0xff);
            }
        }
        out
    }
}


// --- Kernel / tall-dimension lighting extensions ---


impl FaceOcclusion {
    pub fn from_quadrants(quadrants: [u8; 6]) -> Self {
        Self(quadrants)
    }

    pub fn quadrants(self) -> [u8; 6] {
        self.0
    }
}

impl IncrementalLighting {
    pub fn is_loaded(&self, chunk: Chunk) -> bool {
        self.chunks.contains_key(&chunk)
    }

    pub fn window(&self) -> (i32, i32) {
        (self.min_y, self.height)
    }

    pub fn has_skylight(&self) -> bool {
        self.has_skylight
    }

    /// Total heap bytes held across loaded lighting chunks.
    pub fn heap_bytes(&self) -> usize {
        self.chunks
            .slots
            .iter()
            .flatten()
            .map(|s| s.chunk.heap_bytes())
            .sum()
    }

    /// Number of chunk columns currently held by the engine.
    pub fn loaded_chunk_count(&self) -> usize {
        self.chunks.slots.iter().flatten().count()
    }
}

impl IncrementalLighting {
    /// `load_chunk` fed directly from the packed cell facts, skipping the
    /// intermediate `(Position, LightBlock)` vector the iterator form
    /// requires. Cell order and per-fact validation match `load_chunk`.
    pub fn load_chunk_blocks(&mut self, cx: i32, cz: i32, blocks: Vec<LightBlock>) {
        if !self.chunks.contains_key(&(cx, cz)) {
            self.insert_chunks_incremental(vec![((cx, cz), blocks)]);
        } else {
            self.chunks.insert(
                (cx, cz),
                LightingChunk::new(self.min_y, self.height, blocks),
            );
            self.rebuild();
        }
    }

    /// `sections` for one index without materializing every section:
    /// index zero is the below guard, `count - 1` the above guard, and
    /// payload sections pack nibbles straight out of `light(kind)`.
    pub fn section_packed(
        &self,
        chunk: Chunk,
        kind: LightKind,
        index: usize,
    ) -> [u8; 2048] {
        let mut out = [0u8; 2048];
        let count = (self.height / 16 + 2) as usize;
        if index >= count {
            return out;
        }
        if let Some(chunk) = self.chunks.get(&chunk) {
            if (1..count - 1).contains(&index) {
                out = chunk.pack_section(kind, index - 1);
            } else if index + 1 == count && self.has_skylight && kind == LightKind::Sky {
                out.fill(0xff);
            }
        }
        out
    }
}

/// `IncrementalLighting` generalized past its baked-in `u64` section-mask
/// cap. The algorithm, per-chunk storage, snapshot log, and 14-step patch
/// semantics are identical to the owner's; only the `edit_batch` change
/// masks become `BitSet`-shaped `Vec<u64>` word lists, so a window of up
/// to 128 payload sections (130 with the two guard sections) reports every
/// changed section instead of being unrepresentable in one word.
#[derive(Clone, Debug)]
pub struct TallLighting {
    min_y: i32,
    height: i32,
    has_skylight: bool,
    chunks: LightingHashMap<Chunk, LightingChunk>,
    snap: SnapLog,
    scratch: Scratch,
    batch_scratch: BatchScratch,
}

/// Per-call edit-batch temporaries retained across `edit_batch` calls so
/// streaming edits do not reallocate the change lists every tick. Bounded
/// by [`BATCH_SCRATCH_CAP`]: an oversized batch releases the buffers.
#[derive(Clone, Debug, Default)]
struct BatchScratch {
    block_changes: Vec<Position>,
    sky_changes: Vec<Position>,
    columns: Vec<(i32, i32)>,
}

/// `ChunkLightUpdate` whose masks are `BitSet.toLongArray`-shaped word
/// lists: bit `i` is bit `i % 64` of word `i / 64`, and trailing all-zero
/// words never exist because the list only grows to the highest set bit.
#[derive(Debug, Default, Eq, PartialEq)]
pub struct TallChunkLightUpdate {
    pub chunk: Chunk,
    pub sky_mask: Vec<u64>,
    pub empty_sky_mask: Vec<u64>,
    pub block_mask: Vec<u64>,
    pub empty_block_mask: Vec<u64>,
    pub sky_sections: Vec<(usize, [u8; 2048])>,
    pub block_sections: Vec<(usize, [u8; 2048])>,
}

#[derive(Debug, Default, Eq, PartialEq)]
pub struct TallLightUpdate {
    pub chunks: Vec<TallChunkLightUpdate>,
    /// Number of cells darkened/considered for relighting, across both layers.
    pub invalidated_cells: usize,
}

/// 128 payload sections plus the below/above guard sections.
pub const TALL_SECTION_LIMIT: i32 = 128 + 2;

/// Retained-capacity ceiling (cells) for [`BatchScratch`]: a batch larger
/// than this releases its buffers after the update is built.
const BATCH_SCRATCH_CAP: usize = 1 << 15;

/// `BitSet.set(bit)`: bit `bit % 64` of word `bit / 64`, growing the list.
pub fn set_mask_bit(words: &mut Vec<u64>, bit: usize) {
    let word = bit / 64;
    if words.len() <= word {
        words.resize(word + 1, 0);
    }
    words[word] |= 1 << (bit % 64);
}

/// `BitSet.toLongArray`: drop trailing all-zero words from the tail.
pub fn trim_mask_words(mut words: Vec<u64>) -> Vec<u64> {
    let kept = words.iter().rposition(|w| *w != 0).map_or(0, |i| i + 1);
    words.truncate(kept);
    words
}

/// The multi-word `mask != 0`.
pub fn mask_any(words: &[u64]) -> bool {
    words.iter().any(|word| *word != 0)
}

impl TallLighting {
    /// Mirrors `IncrementalLighting::from_chunks` under the tall cap.
    pub fn from_chunks(
        min_y: i32,
        height: i32,
        has_skylight: bool,
        chunks: impl IntoIterator<Item = (Chunk, Vec<LightBlock>)>,
    ) -> Self {
        assert!(min_y % 16 == 0 && height > 0 && height % 16 == 0);
        assert!(
            height / 16 + 2 <= TALL_SECTION_LIMIT,
            "section masks must fit the tall-dimension cap"
        );
        let mut engine = Self {
            min_y,
            height,
            has_skylight,
            chunks: chunks
                .into_iter()
                .map(|(key, blocks)| (key, LightingChunk::new(min_y, height, blocks)))
                .collect(),
            snap: SnapLog::default(),
            scratch: Scratch::default(),
            batch_scratch: BatchScratch::default(),
        };
        engine.rebuild();
        engine
    }

    pub fn is_loaded(&self, chunk: Chunk) -> bool {
        self.chunks.contains_key(&chunk)
    }

    pub fn window(&self) -> (i32, i32) {
        (self.min_y, self.height)
    }

    pub fn has_skylight(&self) -> bool {
        self.has_skylight
    }

    /// Total heap bytes held across loaded lighting chunks.
    pub fn heap_bytes(&self) -> usize {
        self.chunks.values().map(LightingChunk::heap_bytes).sum()
    }

    /// Number of chunk columns currently held by the engine.
    pub fn loaded_chunk_count(&self) -> usize {
        self.chunks.len()
    }

    fn flat(min_y: i32, height: i32, p: Position) -> Option<usize> {
        let dy = p.y - min_y;
        (0..height)
            .contains(&dy)
            .then_some((dy as usize) << 8 | ((p.z & 15) as usize) << 4 | (p.x & 15) as usize)
    }

    fn index(&self, p: Position) -> Option<usize> {
        Self::flat(self.min_y, self.height, p)
    }

    fn cell(&self, p: Position) -> Option<(&LightingChunk, usize)> {
        Some((self.chunks.get(&p.chunk())?, self.index(p)?))
    }

    fn source(&self, kind: LightKind, p: Position) -> u8 {
        self.cell(p).map_or(0, |(chunk, index)| match kind {
            LightKind::Sky => chunk.direct_sky_at(index),
            LightKind::Block => chunk.states[index] >> 4,
        })
    }

    pub fn level(&self, kind: LightKind, p: Position) -> u8 {
        self.cell(p)
            .map_or(0, |(chunk, index)| chunk.light_at(kind, index))
    }

    fn set_level(&mut self, kind: LightKind, p: Position, level: u8) {
        if let Some(index) = self.index(p) {
            let key = p.chunk();
            if let Some(chunk) = self.chunks.get_mut(&key) {
                chunk.store(kind, index, level, key, &mut self.snap);
            }
        }
    }

    /// Marks a loaded cell as part of the patch; false if absent or already marked.
    fn claim(&self, p: Position, patch_set: &mut LightingHashSet<Position>) -> bool {
        if self.index(p).is_none() || !self.chunks.contains_key(&p.chunk()) {
            return false;
        }
        patch_set.insert(p)
    }

    fn propagate(
        &mut self,
        kind: LightKind,
        queue: &mut LightingVecDeque<(Position, u8)>,
        patch: Option<&LightingHashSet<Position>>,
    ) {
        let Self {
            min_y,
            height,
            chunks,
            snap,
            ..
        } = self;
        while let Some((p, level)) = queue.pop_front() {
            if level <= 1 {
                continue;
            }
            let Some(index) = Self::flat(*min_y, *height, p) else {
                continue;
            };
            let Some(chunk) = chunks.get(&p.chunk()) else {
                continue;
            };
            if chunk.light_at(kind, index) != level {
                continue;
            }
            let from = chunk.light_block(index);
            for (face, next) in p.adjacent() {
                let Some(index) = Self::flat(*min_y, *height, next) else {
                    continue;
                };
                if patch.is_some_and(|set| !set.contains(&next)) {
                    continue;
                }
                let key = next.chunk();
                let Some(chunk) = chunks.get_mut(&key) else {
                    continue;
                };
                let candidate = from.transmitted(face, chunk.light_block(index), level);
                if candidate > chunk.light_at(kind, index) {
                    chunk.store(kind, index, candidate, key, snap);
                    queue.push_back((next, candidate));
                }
            }
        }
    }

    fn rebuild(&mut self) {
        let mut block = LightingVecDeque::new();
        for (&(cx, cz), chunk) in &mut self.chunks {
            chunk.clear_light();
            if self.has_skylight {
                for i in 0..256 {
                    Self::refresh_column(self.min_y, self.height, chunk, i, &mut |_| {});
                }
                for i in 0..chunk.light_nibbles.len() {
                    chunk.set_light(LightKind::Sky, i, chunk.direct_sky_at(i));
                }
            }
            for i in 0..chunk.states.len() {
                let emission = chunk.states[i] >> 4;
                if emission > 0 {
                    chunk.set_light(LightKind::Block, i, emission);
                    block.push_back((
                        Position::new(
                            cx * 16 + (i & 15) as i32,
                            self.min_y + (i >> 8) as i32,
                            cz * 16 + ((i >> 4) & 15) as i32,
                        ),
                        emission,
                    ));
                }
            }
        }

        self.propagate(LightKind::Block, &mut block, None);
        if !self.has_skylight {
            return;
        }
        // Direct light already handles vertical propagation. Seed the spread
        // where a column can illuminate a less-lit horizontal neighbor.
        let mut sky = LightingVecDeque::new();
        for (&(cx, cz), chunk) in &self.chunks {
            for i in 0..256 {
                let x = cx * 16 + (i & 15) as i32;
                let z = cz * 16 + (i >> 4) as i32;
                for (dx, dz) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                    let nx = x + dx;
                    let nz = z + dz;
                    let Some(other) = self.chunks.get(&(nx >> 4, nz >> 4)) else {
                        continue;
                    };
                    let ni = ((nz & 15) << 4 | (nx & 15)) as usize;
                    for y in self.min_y..=other.sky_top[ni] {
                        let offset = ((y - self.min_y) as usize) << 8;
                        let from = chunk.direct_sky_at(offset | i);
                        if from > other.direct_sky_at(offset | ni) + 1 {
                            sky.push_back((Position::new(x, y, z), from));
                        }
                    }
                }
            }
        }
        self.propagate(LightKind::Sky, &mut sky, None);
    }

    /// Computes direct skylight independently of the lateral light field.
    ///
    /// Mirrors `IncrementalLighting::refresh_column`: every cell above the
    /// first sky blocker is a source at 15, and below it the column is plain
    /// propagation paying `max(1, light block)` per step and the same face
    /// test the lateral BFS uses.
    fn refresh_column(
        min_y: i32,
        height: i32,
        chunk: &mut LightingChunk,
        column: usize,
        changed: &mut impl FnMut(i32),
    ) {
        let mut level = 15u8;
        // Set once the column leaves the source regime.
        let mut below_sources = false;
        // The cell above this one; the virtual cell over the column top is
        // open sky, whose empty shape is what vanilla compares the first
        // block against.
        let mut above = LightBlock::new(0, 0);
        let mut top = min_y - 1;
        for dy in (0..height).rev() {
            let i = ((dy as usize) << 8) | column;
            if level == 0 && below_sources {
                // Fully attenuated below a blocker: the step cost is at
                // least one level and a seal only zeroes, so nothing here
                // can brighten. Skip the palette lookups.
                if chunk.direct_sky_at(i) != 0 {
                    set_packed_nibbles(&mut chunk.direct_sky, i, 0);
                    changed(min_y + dy);
                }
                continue;
            }
            let block = chunk.light_block(i);
            level = if !below_sources
                && block.opacity == 0
                && !above.occlusion.seals(Face::Down, block.occlusion)
            {
                15
            } else {
                below_sources = true;
                above.transmitted(Face::Down, block, level)
            };
            above = block;
            if level < 15 {
                top = top.max(min_y + dy);
            }
            if chunk.direct_sky_at(i) != level {
                set_packed_nibbles(&mut chunk.direct_sky, i, level);
                changed(min_y + dy);
            }
        }
        chunk.sky_top[column] = top;
    }

    /// Replaces one complete chunk.
    pub fn load_chunk(
        &mut self,
        cx: i32,
        cz: i32,
        cells: impl IntoIterator<Item = (Position, LightBlock)>,
    ) {
        let mut blocks = vec![LightBlock::default(); self.height as usize * 256];
        for (p, block) in cells {
            if p.chunk() == (cx, cz) {
                if let Some(i) = self.index(p) {
                    blocks[i] = block;
                }
            }
        }
        self.chunks.insert(
            (cx, cz),
            LightingChunk::new(self.min_y, self.height, blocks),
        );
        self.rebuild();
    }

    /// `load_chunk` fed directly from the packed cell facts, skipping the
    /// intermediate `(Position, LightBlock)` vector the iterator form
    /// requires. Cell order and per-fact validation match `load_chunk`.
    pub fn load_chunk_blocks(&mut self, cx: i32, cz: i32, blocks: Vec<LightBlock>) {
        self.chunks.insert(
            (cx, cz),
            LightingChunk::new(self.min_y, self.height, blocks),
        );
        self.rebuild();
    }

    /// Unload columns from a tall window and settle the surviving border
    /// ring — the `TallLighting` counterpart of
    /// [`IncrementalLighting::remove_chunks`].
    pub fn remove_chunks(&mut self, removed: &[Chunk]) {
        let changed = removal_border_cells(self.min_y, self.height, |key| {
            self.chunks.contains_key(&key)
        }, removed);
        self.chunks.retain(|key, _| !removed.contains(key));
        if changed.is_empty() {
            return;
        }
        self.relight_patch(LightKind::Block, &changed);
        if self.has_skylight {
            self.relight_patch(LightKind::Sky, &changed);
        }
    }

    /// `sections` for one index without materializing every section:
    /// index zero is the below guard, `count - 1` the above guard, and
    /// payload sections pack nibbles straight out of `light(kind)`.
    pub fn section_packed(
        &self,
        chunk: Chunk,
        kind: LightKind,
        index: usize,
    ) -> [u8; 2048] {
        let mut out = [0u8; 2048];
        let count = (self.height / 16 + 2) as usize;
        if index >= count {
            return out;
        }
        if let Some(chunk) = self.chunks.get(&chunk) {
            if (1..count - 1).contains(&index) {
                out = chunk.pack_section(kind, index - 1);
            } else if index + 1 == count && self.has_skylight && kind == LightKind::Sky {
                out.fill(0xff);
            }
        }
        out
    }

    /// The two BFS passes limit invalidation to 14 Manhattan steps per changed
    /// light source, because a level-15 source cannot illuminate a fifteenth step.
    /// Cells outside that region preserve their previously settled light.
    fn relight_patch(&mut self, kind: LightKind, changed: &[Position]) -> usize {
        if changed.is_empty() {
            return 0;
        }
        let mut scratch = std::mem::take(&mut self.scratch);
        let Scratch {
            patch,
            patch_set,
            frontier,
            queue,
            ..
        } = &mut scratch;
        patch.clear();
        patch_set.clear();
        frontier.clear();
        queue.clear();
        for &p in changed {
            if self.claim(p, patch_set) {
                patch.push(p);
                frontier.push_back((p, 0u8));
            }
        }
        while let Some((p, distance)) = frontier.pop_front() {
            if distance == 14 {
                continue;
            }
            for (_, n) in p.adjacent() {
                if self.claim(n, patch_set) {
                    patch.push(n);
                    frontier.push_back((n, distance + 1));
                }
            }
        }
        // Darkening first is essential when an emitter is removed or opacity
        // rises. The surviving external boundary remains valid at distance 15.
        for &p in patch.iter() {
            self.set_level(kind, p, 0);
        }
        for &p in patch.iter() {
            let mut level = self.source(kind, p);
            let Some((chunk, index)) = self.cell(p) else { continue; };
            let target = chunk.light_block(index);
            for (face, neighbor) in p.adjacent() {
                if !patch_set.contains(&neighbor) {
                    if let Some((chunk, index)) = self.cell(neighbor) {
                        let incoming = chunk.light_at(kind, index);
                        level = level.max(chunk.light_block(index).transmitted(
                            face.opposite(),
                            target,
                            incoming,
                        ));
                    }
                }
            }
            if level > 0 {
                self.set_level(kind, p, level);
                queue.push_back((p, level));
            }
        }
        self.propagate(kind, queue, Some(patch_set));
        let len = patch.len();
        self.scratch = scratch;
        len
    }

    /// Replays an edit batch against a complete pre-edit window. Each affected
    /// light patch is settled once, even when several blocks change in a tick.
    /// Identical to `IncrementalLighting::edit_batch`, except the section
    /// change masks are word lists so bits past 63 stay representable.
    pub fn edit_batch(
        &mut self,
        edits: impl IntoIterator<Item = (Position, LightBlock)>,
        targets: impl IntoIterator<Item = Chunk>,
    ) -> TallLightUpdate {
        if self.snap.batch == u32::MAX {
            for chunk in self.chunks.values_mut() {
                chunk.touched.0.fill(0);
            }
            self.snap.batch = 0;
        }
        self.snap.batch += 1;
        self.snap.entries.clear();
        self.snap.arena.clear();
        self.snap.active = true;
        let mut scratch = std::mem::take(&mut self.batch_scratch);
        scratch.block_changes.clear();
        scratch.sky_changes.clear();
        scratch.columns.clear();
        for (p, block) in edits {
            let Some(i) = self.index(p) else { continue };
            let Some(chunk) = self.chunks.get_mut(&p.chunk()) else {
                continue;
            };
            let old = chunk.set_block(i, block);
            if old == block {
                continue;
            }
            scratch.block_changes.push(p);
            if self.has_skylight
                && (old.opacity != block.opacity || old.occlusion != block.occlusion)
            {
                scratch.columns.push((p.x, p.z));
                // The lateral path can change even below a roof with no direct sky.
                scratch.sky_changes.push(p);
            }
        }
        scratch.columns.sort_unstable();
        scratch.columns.dedup();
        for &(x, z) in &scratch.columns {
            let Some(chunk) = self.chunks.get_mut(&(x >> 4, z >> 4)) else {
                continue;
            };
            let i = ((z & 15) << 4 | (x & 15)) as usize;
            Self::refresh_column(self.min_y, self.height, chunk, i, &mut |y| {
                scratch.sky_changes.push(Position::new(x, y, z));
            });
        }
        let work = self.relight_patch(LightKind::Sky, &scratch.sky_changes)
            + self.relight_patch(LightKind::Block, &scratch.block_changes);
        self.batch_scratch = scratch;
        self.snap.active = false;
        self.snap.entries.sort_unstable();
        let mut updates = Vec::new();
        for chunk in targets {
            let Some(light) = self.chunks.get(&chunk) else {
                continue;
            };
            let mut update = TallChunkLightUpdate {
                chunk,
                ..Default::default()
            };
            let start = self.snap.entries.partition_point(|e| e.0 < chunk);
            for &(key, kind, section, offset) in &self.snap.entries[start..] {
                if key != chunk {
                    break;
                }
                let kind = [LightKind::Sky, LightKind::Block][kind];
                let packed = light.pack_section(kind, section);
                if self.snap.arena[offset..offset + 2048] == packed {
                    continue;
                }
                let bit = section + 1;
                let (mask, empty, sections) = match kind {
                    LightKind::Sky => (
                        &mut update.sky_mask,
                        &mut update.empty_sky_mask,
                        &mut update.sky_sections,
                    ),
                    LightKind::Block => (
                        &mut update.block_mask,
                        &mut update.empty_block_mask,
                        &mut update.block_sections,
                    ),
                };
                if packed.iter().all(|v| *v == 0) {
                    set_mask_bit(empty, bit);
                } else {
                    set_mask_bit(mask, bit);
                    sections.push((bit, packed));
                }
            }
            if mask_any(&update.sky_mask)
                || mask_any(&update.empty_sky_mask)
                || mask_any(&update.block_mask)
                || mask_any(&update.empty_block_mask)
            {
                updates.push(update);
            }
        }
        // Chunk keys are unique across `targets`, so the unstable sort
        // keeps the deterministic order without allocating scratch.
        updates.sort_unstable_by_key(|update| update.chunk);
        if self.batch_scratch.block_changes.capacity() > BATCH_SCRATCH_CAP
            || self.batch_scratch.sky_changes.capacity() > BATCH_SCRATCH_CAP
            || self.batch_scratch.columns.capacity() > BATCH_SCRATCH_CAP
        {
            self.batch_scratch = BatchScratch::default();
        }
        TallLightUpdate {
            chunks: updates,
            invalidated_cells: work,
        }
    }

    /// Packed 16x16x16 sections, including one guard section below and above
    /// the dimension. The section at index zero begins at `min_y - 16`.
    pub fn sections(&self, chunk: Chunk, kind: LightKind) -> Vec<[u8; 2048]> {
        let count = (self.height / 16 + 2) as usize;
        let mut out = vec![[0u8; 2048]; count];
        if let Some(chunk) = self.chunks.get(&chunk) {
            for (section, array) in out[1..count - 1].iter_mut().enumerate() {
                *array = chunk.pack_section(kind, section);
            }
            if self.has_skylight && kind == LightKind::Sky {
                out[count - 1].fill(0xff);
            }
        }
        out
    }
}

#[cfg(test)]
mod incremental_lighting_tests {
    use super::*;

    const AIR: LightBlock = LightBlock::new(0, 0);
    const STONE: LightBlock = LightBlock::new(15, 0);
    const TORCH: LightBlock = LightBlock::new(0, 14);
    const LANTERN: LightBlock = LightBlock::new(0, 15);
    /// The three `BlockStateBase.getLightBlock` classes: solid render answers
    /// 15, a block with a light block of its own answers 1, and a block whose
    /// state does not cover the cell answers 0.
    const COVER: LightBlock = LightBlock::new(1, 0);
    const OPEN: LightBlock = LightBlock::new(0, 0);

    fn p(x: i32, y: i32, z: i32) -> Position {
        Position::new(x, y, z)
    }

    fn slab(half: Half) -> LightBlock {
        LightBlock::with_occlusion(0, 0, FaceOcclusion::slab(half))
    }

    impl IncrementalLighting {
        /// Replaces one complete chunk for the standalone engine tests.
        pub fn load_chunk(
            &mut self,
            cx: i32,
            cz: i32,
            cells: impl IntoIterator<Item = (Position, LightBlock)>,
        ) {
            let mut blocks = vec![LightBlock::default(); self.height as usize * 256];
            for (p, block) in cells {
                if p.chunk() == (cx, cz) {
                    if let Some(i) = self.index(p) {
                        blocks[i] = block;
                    }
                }
            }
            self.chunks.insert(
                (cx, cz),
                LightingChunk::new(self.min_y, self.height, blocks),
            );
            self.rebuild();
        }

        pub fn unload_chunk(&mut self, cx: i32, cz: i32) {
            if self.chunks.remove(&(cx, cz)).is_some() {
                self.rebuild();
            }
        }

        pub fn edit(&mut self, p: Position, block: LightBlock) -> Option<LightUpdate> {
            self.cell(p)?;
            let (cx, cz) = p.chunk();
            let targets: Vec<_> = (&self.chunks)
                .into_iter()
                .map(|(key, _)| *key)
                .filter(|(x, z)| (x - cx).abs() <= 1 && (z - cz).abs() <= 1)
                .collect();
            Some(self.edit_batch([(p, block)], targets))
        }
    }

    fn stair(half: Half, facing: Facing) -> LightBlock {
        LightBlock::with_occlusion(
            0,
            0,
            FaceOcclusion::stairs(half, facing, StairShape::Straight),
        )
    }

    /// Direct skylight for column (0, 0), top down, in a `height`-tall chunk
    /// whose only blocks are `stack`; every other cell is air.
    fn sky_column(height: i32, stack: &[(i32, LightBlock)]) -> Vec<u8> {
        let mut blocks = vec![AIR; height as usize * 256];
        for &(y, block) in stack {
            blocks[y as usize * 256] = block;
        }
        let mut chunk = LightingChunk::new(0, height, blocks);
        IncrementalLighting::refresh_column(0, height, &mut chunk, 0, &mut |_| {});
        (0..height)
            .rev()
            .map(|y| chunk.direct_sky_at(y as usize * 256))
            .collect()
    }

    fn world(height: i32, chunks: &[Chunk]) -> IncrementalLighting {
        let mut engine = IncrementalLighting::new(0, height);
        for &(cx, cz) in chunks {
            engine.load_chunk(cx, cz, []);
        }
        engine
    }

    fn expect_level(engine: &IncrementalLighting, kind: LightKind, at: Position, expected: u8) {
        assert_eq!(engine.level(kind, at), expected, "light {kind:?} at {at:?}");
    }

    /// The loaded chunk at `key`; panics with the key when the window lost it.
    fn loaded_chunk(engine: &IncrementalLighting, key: Chunk) -> &LightingChunk {
        match engine.chunks.get(&key) {
            Some(chunk) => chunk,
            None => panic!("chunk {key:?} is not in the light window"),
        }
    }

    fn assert_matches_full_rebuild(engine: &IncrementalLighting) {
        let mut oracle = engine.clone();
        oracle.rebuild();
        for (key, chunk) in &engine.chunks {
            let rebuilt = loaded_chunk(&oracle, *key);
            assert!(
                chunk.light_nibbles == rebuilt.light_nibbles,
                "incremental light diverged in {key:?}"
            );
            assert!(
                chunk.direct_sky == rebuilt.direct_sky,
                "incremental direct sky diverged in {key:?}"
            );
        }
    }

    fn nibble(sections: &[[u8; 2048]], y: i32, x: usize, z: usize) -> u8 {
        let section = (y.div_euclid(16) + 1) as usize;
        let idx = y.rem_euclid(16) as usize * 256 + z * 16 + x;
        (sections[section][idx / 2] >> (4 * (idx % 2))) & 15
    }

    #[test]
    fn torch_and_lantern_emission_propagates_and_stops_at_fifteen_steps() {
        // Touches process-global server state; serialized on the world guard.


        let mut engine = world(48, &[(0, 0), (1, 0)]);
        engine.edit(p(4, 20, 4), TORCH).unwrap();
        expect_level(&engine, LightKind::Block, p(4, 20, 4), 14);
        expect_level(&engine, LightKind::Block, p(5, 20, 4), 13);
        expect_level(&engine, LightKind::Block, p(17, 20, 4), 1);
        expect_level(&engine, LightKind::Block, p(18, 20, 4), 0);
        engine.edit(p(4, 20, 4), LANTERN).unwrap();
        expect_level(&engine, LightKind::Block, p(18, 20, 4), 1);
        expect_level(&engine, LightKind::Block, p(19, 20, 4), 0);
        assert_matches_full_rebuild(&engine);
    }

    #[test]
    fn generated_emitter_removal_darkens_and_surviving_source_relit() {
        let mut engine = IncrementalLighting::new(0, 32);
        engine.load_chunk(0, 0, [(p(4, 12, 4), LANTERN), (p(8, 12, 4), TORCH)]);
        expect_level(&engine, LightKind::Block, p(6, 12, 4), 13);
        engine.edit(p(8, 12, 4), AIR).unwrap();
        expect_level(&engine, LightKind::Block, p(6, 12, 4), 13);
        expect_level(&engine, LightKind::Block, p(8, 12, 4), 11);
        assert_matches_full_rebuild(&engine);
        engine.edit(p(4, 12, 4), AIR).unwrap();
        expect_level(&engine, LightKind::Block, p(6, 12, 4), 0);
        assert_matches_full_rebuild(&engine);
    }

    #[test]
    fn light_and_packet_masks_cross_vertical_section_boundary() {
        // Touches process-global server state; serialized on the world guard.


        let mut engine = world(48, &[(0, 0)]);
        let update = engine.edit(p(5, 15, 5), LANTERN).unwrap();
        expect_level(&engine, LightKind::Block, p(5, 16, 5), 14);
        let sections = engine.sections((0, 0), LightKind::Block);
        assert_eq!(sections.len(), 5);
        assert_eq!(nibble(&sections, 15, 5, 5), 15);
        assert_eq!(nibble(&sections, 16, 5, 5), 14);
        assert_ne!(update.chunks[0].block_mask & (1 << 1), 0);
        assert_ne!(update.chunks[0].block_mask & (1 << 2), 0);
        let cleared = engine.edit(p(5, 15, 5), AIR).unwrap();
        assert_eq!(cleared.chunks[0].block_mask, 0);
        assert_eq!(cleared.chunks[0].empty_block_mask & 0b110, 0b110);
        assert!(cleared.chunks[0].block_sections.is_empty());
        assert_matches_full_rebuild(&engine);
    }

    #[test]
    fn last_emitter_removal_clears_exactly_the_previously_lit_sections() {
        // Touches process-global server state; serialized on the world guard.


        let chunks = [(0, 0), (1, 0)];
        let mut engine = world(48, &chunks);
        let at = p(15, 20, 8);
        let placed = engine.edit(at, LANTERN).unwrap();
        let removed = engine.edit(at, AIR).unwrap();
        assert_eq!(placed.chunks.len(), chunks.len());
        assert_eq!(removed.chunks.len(), chunks.len());
        for ((chunk, lit), cleared) in chunks.into_iter().zip(placed.chunks).zip(removed.chunks) {
            assert_eq!(lit.chunk, chunk);
            assert_eq!(lit.block_mask, 0b1110);
            assert_eq!(lit.empty_block_mask, 0);
            assert_eq!(
                cleared,
                ChunkLightUpdate {
                    chunk,
                    empty_block_mask: 0b1110,
                    ..Default::default()
                }
            );
            assert_eq!(engine.sections(chunk, LightKind::Block), vec![[0; 2048]; 5]);
        }
    }

    #[test]
    fn slabs_seal_their_base_and_complementary_horizontal_faces() {
        let bottom = FaceOcclusion::slab(Half::Bottom);
        let top = FaceOcclusion::slab(Half::Top);
        for face in Face::ALL {
            assert_eq!(bottom.seals(face, FaceOcclusion::EMPTY), face == Face::Down);
            assert_eq!(top.seals(face, FaceOcclusion::EMPTY), face == Face::Up);
            assert!(FaceOcclusion::FULL.seals(face, FaceOcclusion::EMPTY));
        }
        for face in [Face::North, Face::East, Face::South, Face::West] {
            assert!(!bottom.seals(face, bottom));
            assert!(bottom.seals(face, top));
            assert!(top.seals(face.opposite(), bottom));
        }
    }

    #[test]
    fn stair_full_faces_follow_half_facing_and_corner() {
        let facings = [
            (Facing::North, Face::North),
            (Facing::East, Face::East),
            (Facing::South, Face::South),
            (Facing::West, Face::West),
        ];
        for (half, base) in [(Half::Bottom, Face::Down), (Half::Top, Face::Up)] {
            for (index, (facing, back)) in facings.into_iter().enumerate() {
                let left = facings[(index + 3) % 4].1;
                let right = facings[(index + 1) % 4].1;
                for (shape, full_faces) in [
                    (StairShape::Straight, &[base, back][..]),
                    (StairShape::InnerLeft, &[base, back, left][..]),
                    (StairShape::InnerRight, &[base, back, right][..]),
                    (StairShape::OuterLeft, &[base][..]),
                    (StairShape::OuterRight, &[base][..]),
                ] {
                    let stairs = FaceOcclusion::stairs(half, facing, shape);
                    for face in Face::ALL {
                        assert_eq!(
                            stairs.seals(face, FaceOcclusion::EMPTY),
                            full_faces.contains(&face),
                            "{half:?} {facing:?} {shape:?} {face:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn shape_only_edits_relight_vertical_sky_and_lateral_light() {
        // Touches process-global server state; serialized on the world guard.


        let mut engine = world(32, &[(0, 0)]);
        let center = p(8, 16, 8);
        let below = p(8, 15, 8);
        let torch = p(8, 16, 7);
        engine.edit(torch, TORCH).unwrap();
        let slab = |half| LightBlock::with_occlusion(0, 0, FaceOcclusion::slab(half));
        let stairs = |facing| {
            LightBlock::with_occlusion(
                0,
                0,
                FaceOcclusion::stairs(Half::Bottom, facing, StairShape::Straight),
            )
        };
        for (block, sky, under, block_at_center) in [
            (slab(Half::Bottom), 15, 14, 13),
            (slab(Half::Top), 14, 14, 13),
            (
                LightBlock::with_occlusion(15, 0, FaceOcclusion::FULL),
                0,
                14,
                0,
            ),
            (stairs(Facing::North), 15, 14, 11),
            (stairs(Facing::South), 15, 14, 13),
            (AIR, 15, 15, 13),
        ] {
            let update = engine.edit(center, block).unwrap();
            assert!(!update.chunks.is_empty());
            expect_level(&engine, LightKind::Sky, center, sky);
            expect_level(&engine, LightKind::Sky, below, under);
            expect_level(&engine, LightKind::Block, center, block_at_center);
            assert_matches_full_rebuild(&engine);
        }
    }

    #[test]
    fn skylight_reaches_underhang_horizontally_and_crosses_section_edge() {
        let mut roof = Vec::new();
        for x in 3..=7 {
            for z in 3..=7 {
                roof.push((p(x, 16, z), STONE));
            }
        }
        let mut engine = IncrementalLighting::new(0, 48);
        engine.load_chunk(0, 0, roof);
        expect_level(&engine, LightKind::Sky, p(5, 17, 5), 15);
        expect_level(&engine, LightKind::Sky, p(5, 16, 5), 0);
        expect_level(&engine, LightKind::Sky, p(2, 15, 5), 15);
        expect_level(&engine, LightKind::Sky, p(5, 15, 5), 12);
        let sky = engine.sections((0, 0), LightKind::Sky);
        assert_eq!(nibble(&sky, 15, 5, 5), 12);
        assert_eq!(nibble(&sky, 16, 5, 5), 0);
        let update = engine.edit(p(5, 16, 5), AIR).unwrap();
        expect_level(&engine, LightKind::Sky, p(5, 15, 5), 15);
        assert_ne!(update.chunks[0].sky_mask & (1 << 1), 0);
        assert_matches_full_rebuild(&engine);
    }

    #[test]
    fn skylight_roof_placement_darkens_without_leakage() {
        let roof: Vec<_> = (0..16)
            .flat_map(|x| (0..16).map(move |z| (p(x, 16, z), STONE)))
            .collect();
        let mut engine = IncrementalLighting::new(0, 32);
        engine.load_chunk(0, 0, roof);
        expect_level(&engine, LightKind::Sky, p(8, 15, 8), 0);
        expect_level(&engine, LightKind::Sky, p(8, 17, 8), 15);
        assert_matches_full_rebuild(&engine);
        for _ in 0..4 {
            engine.edit(p(8, 16, 8), AIR).unwrap();
            expect_level(&engine, LightKind::Sky, p(8, 15, 8), 15);
            assert_matches_full_rebuild(&engine);
            engine.edit(p(8, 16, 8), STONE).unwrap();
            expect_level(&engine, LightKind::Sky, p(8, 15, 8), 0);
            assert_matches_full_rebuild(&engine);
        }
    }

    #[test]
    fn light_crosses_chunk_boundaries_in_both_axes_and_negative_coordinates() {
        // Touches process-global server state; serialized on the world guard.


        let mut engine = world(32, &[(0, 0), (1, 0), (0, 1), (-1, 0), (0, -1)]);
        engine.edit(p(15, 12, 15), LANTERN).unwrap();
        expect_level(&engine, LightKind::Block, p(16, 12, 15), 14);
        expect_level(&engine, LightKind::Block, p(15, 12, 16), 14);
        engine.edit(p(0, 12, 0), TORCH).unwrap();
        expect_level(&engine, LightKind::Block, p(-1, 12, 0), 13);
        expect_level(&engine, LightKind::Block, p(0, 12, -1), 13);
        assert_matches_full_rebuild(&engine);
    }

    #[test]
    fn water_leaves_ice_and_solid_opacity_follow_registry_values() {
        // Touches process-global server state; serialized on the world guard.


        let mut engine = world(32, &[(0, 0)]);
        engine.edit(p(4, 8, 5), LANTERN).unwrap();
        for (opacity, expected) in [(0, 14), (1, 14), (2, 13), (3, 12), (15, 0)] {
            let update = engine
                .edit(p(5, 8, 5), LightBlock::new(opacity, 0))
                .unwrap();
            if opacity > 0 {
                assert!(!update.chunks.is_empty());
            }
            expect_level(&engine, LightKind::Block, p(5, 8, 5), expected);
            assert_matches_full_rebuild(&engine);
        }
        engine.edit(p(5, 31, 5), LightBlock::new(3, 0)).unwrap();
        expect_level(&engine, LightKind::Sky, p(5, 31, 5), 12);
        assert_matches_full_rebuild(&engine);
    }

    /// `ChunkSkyLightSources.findLowestSourceY` stops at the first cell whose
    /// light block is non-zero and every cell above it is a source at 15;
    /// below it `SkyLightEngine.propagateIncrease` pays `getOpacity`, i.e.
    /// `max(1, light block)` per step. Leaves and water carry a light block of
    /// 1, so they cost one level at the cover and the air under them keeps
    /// paying one per block instead of holding the cover's level forever.
    #[test]
    fn sky_column_holds_fifteen_to_the_first_blocker_then_decays() {
        let height = 16;
        assert_eq!(sky_column(height, &[]), vec![15; height as usize]);
        // Solid cover ends the source region at its own cell.
        let solid = sky_column(height, &[(10, STONE)]);
        assert_eq!(&solid[..5], &[15; 5], "y=15..11 stay direct sky");
        assert_eq!(&solid[5..], &[0; 11], "y=10 and below are dark");
        // Translucent cover costs one level at its own cell, then the air
        // under it keeps paying one per block.
        let covered = sky_column(height, &[(10, COVER)]);
        assert_eq!(&covered[..5], &[15; 5], "y=15..11 stay direct sky");
        assert_eq!(
            &covered[5..],
            &[14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4],
            "one level at the cover, then one per block of air"
        );

        // A four-deep translucent stack charges per block of cover and keeps
        // decaying through the air below it.
        let stacked = sky_column(height, &[(8, COVER), (9, COVER), (10, COVER), (11, COVER)]);
        assert_eq!(&stacked[..4], &[15; 4], "y=15..12 stay direct sky");
        assert_eq!(&stacked[4..], &[14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3]);
    }

    /// A block whose state does not cover the cell (light block 0) never ends
    /// the source region, so a column stays at 15 straight through it.
    #[test]
    fn sky_column_passes_straight_through_zero_light_block_blocks() {
        for block in [OPEN, AIR] {
            let levels = sky_column(16, &[(4, block), (9, block), (12, block)]);
            assert_eq!(levels, vec![15; 16]);
        }
    }

    /// `useShapeForLightOcclusion` gates the shape test, and only the solid
    /// half of a slab or stair covers its face: a bottom half seals the face
    /// below it, a top half seals the face above it. Neither seals both.
    #[test]
    fn sky_column_seals_only_the_solid_half_of_a_slab_or_stair() {
        // index 5 is y=10, index 6 is y=9.
        for block in [slab(Half::Bottom), stair(Half::Bottom, Facing::North)] {
            let levels = sky_column(16, &[(10, block)]);
            assert_eq!(&levels[..6], &[15; 6], "the block's own cell is sky");
            assert_eq!(&levels[6..], &[0; 10], "the face below it is sealed");
        }
        for block in [slab(Half::Top), stair(Half::Top, Facing::North)] {
            let levels = sky_column(16, &[(10, block)]);
            assert_eq!(&levels[..5], &[15; 5], "y=15..11 stay direct sky");
            assert_eq!(&levels[5..], &[0; 11], "the face above it is sealed");
        }
    }

    /// The settled field under a shaded shaft is the column walk: no lateral
    /// path exists, so this pins the whole rebuild path, not just the column
    /// helper.
    #[test]
    fn shaded_shaft_settles_on_the_decayed_column() {
        let mut cells = vec![(p(0, 22, 0), COVER)];
        for y in 0..32 {
            for (x, z) in [(1, 0), (0, 1), (1, 1)] {
                cells.push((p(x, y, z), STONE));
            }
        }
        let mut engine = IncrementalLighting::new(0, 32);
        engine.load_chunk(0, 0, cells);
        for y in 23..=31 {
            expect_level(&engine, LightKind::Sky, p(0, y, 0), 15);
        }
        for y in 9..=22 {
            expect_level(&engine, LightKind::Sky, p(0, y, 0), (y - 8) as u8);
        }
        for y in 0..=8 {
            expect_level(&engine, LightKind::Sky, p(0, y, 0), 0);
        }
        assert_matches_full_rebuild(&engine);
    }

    /// A one-cell-tall corridor shut in by stone: the only light is the
    /// lantern at x=1. Complementarily covered faces (a bottom half then a top
    /// half) seal the seam, equal halves and a half against air do not, which
    /// is `Shapes.faceShapeOccludes` over the two face shapes.
    #[test]
    fn lantern_light_seals_only_a_complementarily_covered_slab_seam() {
        let corridor = |blocks: &[(i32, LightBlock)]| {
            let mut cells = Vec::new();
            for x in 0..16 {
                for z in 7..=9 {
                    for y in 11..=13 {
                        if !(z == 8 && y == 12) {
                            cells.push((p(x, y, z), STONE));
                        }
                    }
                }
            }
            cells.push((p(1, 12, 8), LANTERN));
            cells.extend(blocks.iter().map(|&(x, block)| (p(x, 12, 8), block)));
            let mut engine = IncrementalLighting::new(0, 32);
            engine.load_chunk(0, 0, cells);
            engine
        };
        for blocks in [
            vec![],
            vec![(4, slab(Half::Bottom))],
            vec![(4, slab(Half::Bottom)), (5, slab(Half::Bottom))],
            // The stair's back face is the full one, so the row runs across it:
            // a pair facing East would seal the seam their union covers.
            vec![
                (4, stair(Half::Bottom, Facing::North)),
                (5, stair(Half::Bottom, Facing::North)),
            ],
        ] {
            let engine = corridor(&blocks);
            expect_level(&engine, LightKind::Block, p(4, 12, 8), 12);
            expect_level(&engine, LightKind::Block, p(5, 12, 8), 11);
            assert_matches_full_rebuild(&engine);
        }
        let sealed = corridor(&[(4, slab(Half::Bottom)), (5, slab(Half::Top))]);
        expect_level(&sealed, LightKind::Block, p(4, 12, 8), 12);
        expect_level(&sealed, LightKind::Block, p(5, 12, 8), 0);
        assert_matches_full_rebuild(&sealed);
    }

    #[test]
    fn repeated_emitter_toggle_is_idempotent_and_never_leaks() {
        // Touches process-global server state; serialized on the world guard.


        let mut engine = world(32, &[(0, 0), (1, 0)]);
        let at = p(15, 12, 8);
        for _ in 0..12 {
            let lit = engine.edit(at, TORCH).unwrap();
            assert!(!lit.chunks.is_empty());
            assert!(lit.invalidated_cells <= 2 * 32 * 16 * 16 * 9);
            expect_level(&engine, LightKind::Block, p(16, 12, 8), 13);
            assert_matches_full_rebuild(&engine);
            let same = engine.edit(at, TORCH).unwrap();
            assert!(same.chunks.is_empty() && same.invalidated_cells == 0);
            let dark = engine.edit(at, AIR).unwrap();
            assert!(!dark.chunks.is_empty());
            expect_level(&engine, LightKind::Block, p(16, 12, 8), 0);
            assert_matches_full_rebuild(&engine);
        }
    }

    /// A batch that changes nothing must not touch a settled chunk: the light
    /// queues stay empty and no section is snapshotted or rebuilt.
    #[test]
    fn no_op_edit_batch_is_dormant() {
        // Touches process-global server state; serialized on the world guard.


        let mut engine = world(32, &[(0, 0)]);
        let settled = engine.edit_batch([(p(8, 8, 8), AIR)], [(0, 0)]);
        assert!(settled.chunks.is_empty() && settled.invalidated_cells == 0);
        let mut dark = vec![STONE; 32 * 256];
        dark[8 * 256 + 8 * 16 + 8] = AIR;
        let mut engine = IncrementalLighting::from_chunks(0, 32, false, [((0, 0), dark)]);
        let batch = engine.edit_batch([(p(8, 8, 8), AIR), (p(9, 8, 8), STONE)], [(0, 0)]);
        assert!(batch.chunks.is_empty() && batch.invalidated_cells == 0);
        assert_matches_full_rebuild(&engine);
    }

    #[test]
    fn unloaded_chunk_is_hard_boundary_and_edits_do_no_work() {
        // Touches process-global server state; serialized on the world guard.


        let mut engine = world(32, &[(0, 0)]);
        engine.edit(p(15, 12, 8), LANTERN).unwrap();
        expect_level(&engine, LightKind::Block, p(16, 12, 8), 0);
        assert!(engine.edit(p(16, 12, 8), TORCH).is_none());
        engine.load_chunk(1, 0, []);
        expect_level(&engine, LightKind::Block, p(16, 12, 8), 14);
        engine.unload_chunk(1, 0);
        expect_level(&engine, LightKind::Block, p(16, 12, 8), 0);
        assert_matches_full_rebuild(&engine);
    }

    #[test]
    fn batched_emitter_move_in_dark_dimension_matches_settled_chunks() {
        // Touches process-global server state; serialized on the world guard.


        let chunks = [(0, 0), (1, 0)];
        let before = p(15, 12, 8);
        let after = p(16, 12, 8);
        let mut left = vec![AIR; 32 * 256];
        left[12 * 256 + 8 * 16 + 15] = TORCH;
        let mut engine = IncrementalLighting::from_chunks(
            0,
            32,
            false,
            [(chunks[0], left), (chunks[1], vec![AIR; 32 * 256])],
        );
        let update = engine.edit_batch([(before, AIR), (after, TORCH)], chunks);
        assert_eq!(
            update.chunks.iter().map(|u| u.chunk).collect::<Vec<_>>(),
            chunks
        );
        for chunk in update.chunks {
            assert_eq!(chunk.sky_mask | chunk.empty_sky_mask, 0);
        }
        expect_level(&engine, LightKind::Sky, after, 0);
        expect_level(&engine, LightKind::Block, before, 13);
        expect_level(&engine, LightKind::Block, after, 14);
        assert_matches_full_rebuild(&engine);
    }

    #[test]
    fn opacity_toggle_darkens_and_relit_via_alternate_path() {
        // Touches process-global server state; serialized on the world guard.


        let mut engine = world(32, &[(0, 0)]);
        engine.edit(p(5, 12, 5), LANTERN).unwrap();
        let obstacle = p(6, 12, 5);
        for _ in 0..5 {
            engine.edit(obstacle, STONE).unwrap();
            expect_level(&engine, LightKind::Block, obstacle, 0);
            expect_level(&engine, LightKind::Block, p(7, 12, 5), 11);
            assert_matches_full_rebuild(&engine);
            engine.edit(obstacle, AIR).unwrap();
            expect_level(&engine, LightKind::Block, p(7, 12, 5), 13);
            assert_matches_full_rebuild(&engine);
        }
    }

    #[test]
    fn skylight_underhang_crosses_chunk_and_section_edges() {
        let roof: Vec<_> = (12..=19)
            .flat_map(|x| (5..=11).map(move |z| (p(x, 16, z), STONE)))
            .collect();
        let mut engine = IncrementalLighting::new(0, 48);
        for cx in [0, 1] {
            engine.load_chunk(
                cx,
                0,
                roof.iter().copied().filter(|(at, _)| at.chunk() == (cx, 0)),
            );
        }
        expect_level(&engine, LightKind::Sky, p(15, 15, 8), 11);
        expect_level(&engine, LightKind::Sky, p(16, 15, 8), 11);
        let opened = engine.edit(p(16, 16, 8), AIR).unwrap();
        expect_level(&engine, LightKind::Sky, p(16, 15, 8), 15);
        expect_level(&engine, LightKind::Sky, p(15, 15, 8), 14);
        assert!(opened.chunks.iter().any(|c| c.chunk == (0, 0)));
        assert!(opened.chunks.iter().any(|c| c.chunk == (1, 0)));
        assert!(opened.chunks.iter().all(|c| c.sky_mask & (1 << 1) != 0));
        assert_matches_full_rebuild(&engine);
    }

    #[test]
    fn mixed_randomized_edits_match_rebuilt_light_and_exact_section_masks() {
        // Touches process-global server state; serialized on the world guard.


        let mut engine = world(32, &[(0, 0), (1, 0)]);
        let mut state = 0x4154_2189u32;
        for step in 0..48 {
            // A fixed sequence samples edits around an x-chunk/y-section seam.
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let x = 11 + (state % 10) as i32;
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let y = 12 + (state % 9) as i32;
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let z = 5 + (state % 6) as i32;
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let block = [AIR, STONE, TORCH, LANTERN, LightBlock::new(2, 0)][(state % 5) as usize];
            let at = p(x, y, z);
            let before: Vec<_> = [(0, 0), (1, 0)]
                .into_iter()
                .map(|chunk| {
                    (
                        chunk,
                        engine.sections(chunk, LightKind::Sky),
                        engine.sections(chunk, LightKind::Block),
                    )
                })
                .collect();
            let update = engine.edit(at, block).unwrap();
            assert_matches_full_rebuild(&engine);
            for (chunk, sky_before, block_before) in before {
                for (kind, original) in [
                    (LightKind::Sky, sky_before),
                    (LightKind::Block, block_before),
                ] {
                    let after = engine.sections(chunk, kind);
                    let changed_mask = original
                        .iter()
                        .zip(&after)
                        .enumerate()
                        .fold(0u64, |mask, (i, (old, new))| {
                            mask | (u64::from(old != new) << i)
                        });
                    let actual = update.chunks.iter().find(|c| c.chunk == chunk);
                    let (mask, empty_mask, payload) = match (kind, actual) {
                        (LightKind::Sky, Some(c)) => {
                            (c.sky_mask, c.empty_sky_mask, &c.sky_sections)
                        }
                        (LightKind::Block, Some(c)) => {
                            (c.block_mask, c.empty_block_mask, &c.block_sections)
                        }
                        (_, None) => {
                            assert_eq!(changed_mask, 0, "step {step} chunk {chunk:?}");
                            continue;
                        }
                    };
                    assert_eq!(mask | empty_mask, changed_mask, "step {step}");
                    assert_eq!(mask & empty_mask, 0, "step {step}");
                    for (i, bytes) in payload {
                        assert!(mask & (1 << i) != 0);
                        assert_eq!(bytes, &after[*i], "step {step} section {i}");
                    }
                    assert_eq!(payload.len(), mask.count_ones() as usize);
                }
            }
        }
    }

    /// PERF-BEAT-VANILLA-1 lane: `apply_queued_light_updates` grows the live
    /// engine one missing chunk at a time instead of rebuilding the window, so
    /// the incremental insert path must land on the same fixpoint a
    /// `from_chunks` over the union does — every cell, both layers.
    #[test]
    fn perf_light_incremental_insert_matches_full_from_chunks() {
        const HEIGHT: i32 = 64;
        let mut state = 0x9e37_79b9u32;
        let mut rng = move || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            state
        };
        // A 5x5 window of randomized terrain: varying floors, sparse roofs and
        // emitters make both kinds cross chunk borders.
        let mut terrain: Vec<(Chunk, Vec<LightBlock>)> = Vec::new();
        for cx in 0..5 {
            for cz in 0..5 {
                let mut blocks = vec![AIR; HEIGHT as usize * 256];
                for i in 0..256usize {
                    let floor = 8 + (rng() % 24) as usize;
                    for y in 0..floor {
                        blocks[y * 256 + i] = STONE;
                    }
                    match rng() % 17 {
                        0 => blocks[floor * 256 + i] = TORCH,
                        1 => blocks[floor * 256 + i] = LANTERN,
                        2 => blocks[(floor + 5).min(HEIGHT as usize - 1) * 256 + i] = STONE,
                        3 => blocks[(floor + 2).min(HEIGHT as usize - 1) * 256 + i] =
                            LightBlock::new(2, 0),
                        _ => {}
                    }
                }
                terrain.push(((cx, cz), blocks));
            }
        }
        let oracle =
            IncrementalLighting::from_chunks(0, HEIGHT, true, terrain.iter().cloned());
        let mut keys: Vec<Chunk> = terrain.iter().map(|(key, _)| *key).collect();
        for i in (1..keys.len()).rev() {
            keys.swap(i, (rng() % (i as u32 + 1)) as usize);
        }
        let mut engine = IncrementalLighting::from_chunks(0, HEIGHT, true, []);
        let mut cursor = 0;
        while cursor < keys.len() {
            let take = 1 + (rng() % 4) as usize;
            let batch: Vec<_> = keys[cursor..(cursor + take).min(keys.len())]
                .iter()
                .map(|key| (*key, terrain.iter().find(|(k, _)| k == key).unwrap().1.clone()))
                .collect();
            cursor += batch.len();
            engine.insert_chunks_incremental(batch);
        }
        let assert_window_matches = |engine: &IncrementalLighting,
                                     oracle: &IncrementalLighting| {
            assert_eq!((&engine.chunks).into_iter().count(), (&oracle.chunks).into_iter().count());
            for (key, chunk) in &engine.chunks {
                let rebuilt = loaded_chunk(oracle, *key);
                assert!(
                    chunk.light_nibbles == rebuilt.light_nibbles,
                    "incremental light diverged in {key:?}"
                );
                assert!(
                    chunk.direct_sky == rebuilt.direct_sky,
                    "incremental direct sky diverged in {key:?}"
                );
            }
        };
        assert_window_matches(&engine, &oracle);

        // Evictions relight the ring a hole leaves behind; the survivors must
        // match a fresh build of the remainder.
        let mut removed: Vec<Chunk> = keys
            .iter()
            .copied()
            .filter(|_| rng() % 3 == 0)
            .collect();
        if removed.len() == keys.len() {
            removed.pop();
        }
        engine.remove_chunks(&removed);
        let survivors = IncrementalLighting::from_chunks(
            0,
            HEIGHT,
            true,
            terrain
                .iter()
                .filter(|(key, _)| !removed.contains(key))
                .cloned(),
        );
        assert_window_matches(&engine, &survivors);
        // Re-insert the evicted set as one batch and land back on the union.
        let reinserted: Vec<_> = terrain
            .iter()
            .filter(|(key, _)| removed.contains(key))
            .cloned()
            .collect();
        engine.insert_chunks_incremental(reinserted);
        assert_window_matches(&engine, &oracle);
    }

    /// PERF-MEM-ZERO-ALLOC lane benchmark: settled light is rebuilt and
    /// edit-batched in rounds over a fixed 5x5 world. The identical body compiles
    /// and runs at the lane base, so `cargo test --release perf_mem_ -- --nocapture`
    /// on both trees prints the before/after µs/chunk lines.
    #[test]
    fn perf_mem_lighting_scratch_bench() {
        // Touches process-global server state; serialized on the world guard.


        let chunks: Vec<Chunk> = (0..5)
            .flat_map(|cx| (0..5).map(move |cz| (cx, cz)))
            .collect();
        let mut engine = world(64, &chunks);
        // Seed emitters and a partial roof so both light kinds propagate.
        for &(cx, cz) in &chunks {
            engine.edit_batch(
                [
                    (p(cx * 16 + 4, 30, cz * 16 + 4), LANTERN),
                    (p(cx * 16 + 11, 34, cz * 16 + 9), TORCH),
                    (p(cx * 16 + 8, 50, cz * 16 + 8), STONE),
                ],
                chunks.iter().copied(),
            );
        }

        let rounds = 20usize;
        let t0 = std::time::Instant::now();
        for _ in 0..rounds {
            engine.rebuild();
        }
        let rebuild_ns = t0.elapsed().as_secs_f64() * 1e9;

        // Alternating place/remove keeps every batch doing real relight work.
        let place: Vec<(Position, LightBlock)> = (0..24)
            .map(|i| (p(16 + i, 22, 16 + (i * 5) % 40), LANTERN))
            .collect();
        let remove: Vec<(Position, LightBlock)> =
            place.iter().map(|&(pos, _)| (pos, AIR)).collect();
        let t1 = std::time::Instant::now();
        let mut sink = 0usize;
        for i in 0..rounds {
            let edits = if i % 2 == 0 { &place } else { &remove };
            let update = engine.edit_batch(edits.iter().copied(), chunks.iter().copied());
            sink = sink.wrapping_add(update.chunks.len());
        }
        let batch_ns = t1.elapsed().as_secs_f64() * 1e9;
        std::hint::black_box(sink);

        assert_matches_full_rebuild(&engine);
        let n = (rounds * chunks.len()) as f64;
        eprintln!(
            "perf_mem_lighting chunks={} rebuild={:.2}us/chunk edit_batch={:.2}us/chunk rounds={rounds}",
            chunks.len(),
            rebuild_ns / n / 1000.0,
            batch_ns / n / 1000.0,
        );
    }

    /// ULTRA-RAM lane: per-16-block-section compression keeps uniform air and
    /// solid sections at 0 dense heap bytes, cutting typical Overworld chunk
    /// lighting RAM by 70–85% compared to the flat ~340 KiB layout.
    #[test]
    fn ultra_lighting_chunk_ram_footprint_is_compact() {
        let len = 384 * 256;
        let mut blocks = vec![AIR; len];
        blocks[0] = TORCH;
        blocks[1] = STONE;
        blocks[2] = LightBlock::with_occlusion(1, 0, FaceOcclusion::slab(Half::Bottom));
        let chunk = LightingChunk::new(-64, 384, blocks);
        let heap = chunk.heap_bytes();
        // Only section 0 is non-uniform (states + occlusion_idx = 8 KiB); all
        // other 23 sections stay Uniform.
        assert!(
            heap < 16 * 1024,
            "sparse LightingChunk heap {heap} bytes exceeds the 16 KiB budget"
        );
        // The packed cell state must round-trip bit-exact.
        assert_eq!(chunk.light_block(0), TORCH);
        assert_eq!(chunk.light_block(1), STONE);
        assert_eq!(
            chunk.light_block(2),
            LightBlock::with_occlusion(1, 0, FaceOcclusion::slab(Half::Bottom))
        );
        assert_eq!(chunk.light_block(3), AIR);
    }

    #[test]
    fn section_compressed_overworld_chunk_ram_and_edit_compaction() {
        // Realistic Overworld column: y=-64..64 solid stone with a small dark
        // cave in section 4, surface transition in section 8 (y=64..79), and
        // open sky air in sections 9..23 (y=80..319).
        let height = 384;
        let min_y = -64;
        let mut blocks = vec![AIR; height as usize * 256];
        for dy in 0..128usize {
            for col in 0..256usize {
                blocks[(dy << 8) | col] = STONE;
            }
        }
        // Carve a small dark cave inside section 4 (dy=64..79).
        for dy in 68..72usize {
            for z in 4..10usize {
                for x in 4..10usize {
                    blocks[(dy << 8) | (z << 4) | x] = AIR;
                }
            }
        }
        // Add varied surface relief in section 8 (dy=128..143).
        for z in 0..16usize {
            for x in 0..16usize {
                let top = 128 + ((x + z) & 7);
                for dy in 128..=top {
                    blocks[(dy << 8) | (z << 4) | x] = STONE;
                }
            }
        }

        let mut engine = IncrementalLighting::from_chunks(min_y, height, true, [((0, 0), blocks)]);
        let heap = loaded_chunk(&engine, (0, 0)).heap_bytes();
        // Flat layout was ~340 KiB; section-compressed Overworld column with 1
        // surface section + 1 cave section stays well under 32 KiB (~91% less).
        assert!(
            heap < 32 * 1024,
            "Overworld LightingChunk heap {heap} bytes exceeds 32 KiB"
        );
        // Open-sky sections pack to all 0xff for Sky and all 0x00 for Block.
        let sky_sections = engine.sections((0, 0), LightKind::Sky);
        let block_sections = engine.sections((0, 0), LightKind::Block);
        assert_eq!(sky_sections[10], [0xff; 2048]);
        assert_eq!(block_sections[10], [0x00; 2048]);
        assert_eq!(sky_sections[1], [0x00; 2048]);

        // Placing a torch in the open-sky section promotes it to Dense; removing
        // it compacts all planes in that section back to Uniform.
        let sky_pos = p(8, 200, 8);
        engine.edit(sky_pos, TORCH).unwrap();
        let heap_lit = loaded_chunk(&engine, (0, 0)).heap_bytes();
        assert!(heap_lit > heap);
        engine.edit(sky_pos, AIR).unwrap();
        let heap_after = loaded_chunk(&engine, (0, 0)).heap_bytes();
        assert_eq!(
            heap_after, heap,
            "section should compact back to Uniform after removing temporary torch"
        );
        assert_matches_full_rebuild(&engine);
    }

    /// M51 WAVE1: the direct per-section builder — `ChunkLightInput` filled
    /// from a palette plus `LightingChunk::from_planes` — must land exactly
    /// where the removed 98,304-cell `Vec<LightBlock>` staging pass did: the
    /// same section decomposition and the same settled sky and block light, on
    /// uniform, paletted and overlay-edited chunks alike.
    ///
    /// The palette maps distinct states to distinct `LightBlock`s, which is what
    /// `light_properties` does for distinct states in the live path; with that
    /// identity "every palette entry agrees" (the builder's uniform test) and
    /// "every cell agrees" (the staging pass's) are the same predicate, so the
    /// planes must agree structurally, not merely produce equal light.
    #[test]
    fn direct_section_planes_match_flat_staging_build() {
        const HEIGHT: i32 = 64;
        const SECTIONS: usize = HEIGHT as usize / 16;
        let palette = [
            AIR,
            STONE,
            COVER,
            TORCH,
            LANTERN,
            LightBlock::new(2, 0),
            slab(Half::Bottom),
            slab(Half::Top),
        ];
        let mut state = 0x51c3_a11du32;
        let mut rng = move || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            state
        };
        let mut flat_world: Vec<(Chunk, Vec<LightBlock>)> = Vec::new();
        let mut plane_world: Vec<(Chunk, ChunkLightInput)> = Vec::new();
        for cx in 0..3 {
            for cz in 0..3 {
                let mut cells = vec![AIR; HEIGHT as usize * 256];
                let mut states = vec![0u32; HEIGHT as usize * 256];
                for i in 0..256usize {
                    // A floor of solid or light-blocking cover below a sparse
                    // roof of emitters and half slabs: both kinds cross the
                    // chunk and section seams, and every section mixes states.
                    let floor = 4 + (rng() % 28) as usize;
                    let ground = 1 + (rng() % 2);
                    for y in 0..floor {
                        states[y * 256 + i] = ground;
                        cells[y * 256 + i] = palette[ground as usize];
                    }
                    let top = match rng() % 6 {
                        0 => 3,
                        1 => 4,
                        2 => 6,
                        3 => 7,
                        _ => 0,
                    };
                    if top != 0 {
                        states[floor * 256 + i] = top;
                        cells[floor * 256 + i] = palette[top as usize];
                    }
                }
                let mut input = ChunkLightInput::with_capacity(SECTIONS);
                let mut section_states = [0u32; SECTION_CELLS];
                for sec in 0..SECTIONS {
                    let base = sec * SECTION_CELLS;
                    section_states
                        .copy_from_slice(&states[base..base + SECTION_CELLS]);
                    input.push_states(&section_states, |state| palette[state as usize]);
                }
                // A live overlay edit on half the chunks: it must promote only
                // the section it lands in, and the staging pass must classify
                // the same cells into the same plane. The identical second
                // write must leave the plane exactly as the first one left it.
                if (cx + cz) % 2 == 0 {
                    let dy = 8 + (rng() % (HEIGHT as u32 - 8)) as usize;
                    let column = (rng() % 256) as usize;
                    let state = 1 + (rng() % 5);
                    let index = (dy << 8) | column;
                    input.set(index, palette[state as usize]);
                    cells[index] = palette[state as usize];
                    input.set(index, palette[state as usize]);
                }
                assert_eq!(
                    input,
                    ChunkLightInput::from_flat(HEIGHT, cells.clone()),
                    "chunk ({cx}, {cz}) section decomposition diverged from the flat staging pass"
                );
                plane_world.push(((cx, cz), input));
                flat_world.push(((cx, cz), cells));
            }
        }

        let oracle = IncrementalLighting::from_chunks(0, HEIGHT, true, flat_world);
        let engine = IncrementalLighting::from_planes(0, HEIGHT, true, plane_world);
        assert_eq!(
            (&engine.chunks).into_iter().count(),
            (&oracle.chunks).into_iter().count()
        );
        for (key, chunk) in &engine.chunks {
            let staged = loaded_chunk(&oracle, *key);
            assert!(
                chunk.states == staged.states,
                "states plane diverged in {key:?}"
            );
            assert!(
                chunk.occlusion_idx == staged.occlusion_idx,
                "occlusion plane diverged in {key:?}"
            );
            for kind in [LightKind::Sky, LightKind::Block] {
                assert_eq!(
                    engine.sections(*key, kind),
                    oracle.sections(*key, kind),
                    "{kind:?} sections diverged in {key:?}"
                );
            }
        }
        assert_matches_full_rebuild(&engine);
    }

    /// Task 1A: unload from the tall engine drops the chunk's stored planes
    /// and settles the surviving border ring, so both column count and heap
    /// shrink and a surviving neighbor stops seeing the removed column's light.
    #[test]
    fn tall_remove_chunks_releases_columns_and_settles_border() {
        let height = 1024; // 64 payload sections + 2 guards > u64 cap
        let cells = |emitter: bool| {
            let mut blocks = vec![AIR; height as usize * 256];
            if emitter {
                // Place at local x=0 (world x=16, y=8, z=8) so border cell
                // (15, 8, 8) in chunk (0, 0) receives light level 14.
                blocks[8 * 256 + 8 * 16] = LANTERN;
            }
            blocks
        };
        let mut engine = TallLighting::from_chunks(
            0,
            height,
            false,
            [((0, 0), cells(false)), ((1, 0), cells(true))],
        );
        assert_eq!(engine.loaded_chunk_count(), 2);
        let heap_before = engine.heap_bytes();
        assert!(heap_before > 0);
        assert_eq!(engine.level(LightKind::Block, p(15, 8, 8)), 14);

        engine.remove_chunks(&[(1, 0)]);

        assert_eq!(engine.loaded_chunk_count(), 1);
        assert!(engine.heap_bytes() < heap_before);
        assert!(!engine.is_loaded((1, 0)));
        assert_eq!(engine.level(LightKind::Block, p(15, 8, 8)), 0);
        assert_eq!(
            engine.section_packed((1, 0), LightKind::Block, 1),
            [0u8; 2048],
            "unloaded column has no packed light section"
        );
        // Idempotent for absent columns.
        engine.remove_chunks(&[(1, 0)]);
        assert_eq!(engine.loaded_chunk_count(), 1);
    }
}
