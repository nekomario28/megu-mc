// SPDX-License-Identifier: LGPL-3.0-or-later

pub const EDGE: usize = 16;
pub const FACE_CELLS: usize = EDGE * EDGE;
pub const SECTION_CELLS: usize = EDGE * FACE_CELLS;
pub const LIGHT_BYTES: usize = SECTION_CELLS / 2;
pub const EDGE_CORNER_CELLS: usize = 12 * EDGE + 8;

/// Direction values follow the server's voxel-face order.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
    Down = 0,
    Up = 1,
    North = 2,
    South = 3,
    West = 4,
    East = 5,
}

impl Direction {
    pub const ALL: [Self; 6] = [
        Self::Down,
        Self::Up,
        Self::North,
        Self::South,
        Self::West,
        Self::East,
    ];

    pub const fn opposite(self) -> Self {
        Self::ALL[self as usize ^ 1]
    }

    pub const fn bit(self) -> u8 {
        1 << self as u8
    }

    pub(crate) const fn axis(self) -> usize {
        match self {
            Self::West | Self::East => 0,
            Self::Down | Self::Up => 1,
            Self::North | Self::South => 2,
        }
    }

    pub(crate) const fn step(self) -> i32 {
        if self as u8 & 1 == 0 {
            -1
        } else {
            1
        }
    }

    /// Tangent axes ordered so U × V points out of the face.
    pub(crate) const fn tangents(self) -> (usize, usize) {
        match self {
            Self::Down => (0, 2),
            Self::Up => (2, 0),
            Self::North => (1, 0),
            Self::South => (0, 1),
            Self::West => (2, 1),
            Self::East => (1, 2),
        }
    }

    /// Index a border slice using the two world axes left after removing the
    /// face normal. The lower-numbered axis changes fastest (X, Y, Z order).
    pub const fn border_index(self, p: [usize; 3]) -> usize {
        match self.axis() {
            0 => p[2] * EDGE + p[1],
            1 => p[2] * EDGE + p[0],
            _ => p[1] * EDGE + p[0],
        }
    }

    pub(crate) const fn offset(self, mut p: [i32; 3]) -> [i32; 3] {
        p[self.axis()] += self.step();
        p
    }
}

pub const OPAQUE: u8 = 1 << 0;
pub const CUTOUT: u8 = 1 << 1;
pub const TRANSLUCENT: u8 = 1 << 2;
pub const WATERLOGGED: u8 = 1 << 3;
pub const TINTED: u8 = 1 << 4;
pub const FLUID_TINTED: u8 = 1 << 5;
pub const SAME_STATE_CULL: u8 = 1 << 6;
/// A waterlogged cell's level byte holds its solid shape and parameter.
pub const WATERLOGGED_SHAPE: u8 = 1 << 7;
pub const ALL_FACES: u8 = 0x3f;
/// Spare [`Block::occlusion`] bit: the state is `isSolid()` in the Vanilla
/// `BlockStateBase.calculateSolid` sense — its shape bounds either reach
/// `ySize >= 0.7291666666666666` or `maxY >= 1.0`. A solid non-fluid neighbour
/// is *skipped* by `LiquidBlockRenderer.addWeightedHeight` instead of
/// contributing a zero-height weight, so stairs, chests, fences and farmland
/// must not slope the water next to them while bottom slabs and carpets must.
/// Every reader of `occlusion` masks with [`ALL_FACES`], so the bit is inert
/// for face culling.
pub const SOLID: u8 = 1 << 6;

pub const NO_FLUID: u8 = 0;
pub const WATER: u8 = 1;
pub const LAVA: u8 = 2;

/// Compact render geometry class. The value is packed into `fluid_level` for
/// dry blocks and explicitly shaped waterlogged blocks. In waterlogged
/// cells, water remains a source independently of the solid shape.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BlockShape {
    #[default]
    Cube = 0,
    CrossPlant = 1,
    SlabBottom = 2,
    SlabTop = 3,
    Stair = 4,
    Torch = 5,
    FencePost = 6,
    DoorPanel = 7,
    ThinLayer = 8,
    BedHalf = 9,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Block {
    pub state_id: u32,
    pub tint: u32,
    pub fluid_tint: u32,
    pub flags: u8,
    pub occlusion: u8,
    pub fluid_kind: u8,
    pub fluid_level: u8,
}

impl Block {
    pub const AIR: Self = Self {
        state_id: 0,
        tint: 0,
        fluid_tint: 0,
        flags: 0,
        occlusion: 0,
        fluid_kind: NO_FLUID,
        fluid_level: 0,
    };

    pub const fn opaque_cube(state_id: u32) -> Self {
        Self {
            state_id,
            flags: OPAQUE,
            occlusion: ALL_FACES,
            ..Self::AIR
        }
    }

    pub const fn with_shape(mut self, shape: BlockShape) -> Self {
        if self.flags & WATERLOGGED != 0 {
            self.flags |= WATERLOGGED_SHAPE;
            self.fluid_level = shape as u8;
        } else if self.fluid_kind == NO_FLUID {
            self.fluid_level = shape as u8;
        }
        self
    }

    pub const fn shape(self) -> BlockShape {
        if self.fluid() != NO_FLUID
            && self.flags & (WATERLOGGED | WATERLOGGED_SHAPE) != (WATERLOGGED | WATERLOGGED_SHAPE)
        {
            return BlockShape::Cube;
        }
        match self.fluid_level & 0x0f {
            1 => BlockShape::CrossPlant,
            2 => BlockShape::SlabBottom,
            3 => BlockShape::SlabTop,
            4 => BlockShape::Stair,
            5 => BlockShape::Torch,
            6 => BlockShape::FencePost,
            7 => BlockShape::DoorPanel,
            8 => BlockShape::ThinLayer,
            9 => BlockShape::BedHalf,
            _ => BlockShape::Cube,
        }
    }

    /// Pack a small shape-specific parameter in the spare high nibble.
    pub const fn with_shape_parameter(mut self, parameter: u8) -> Self {
        if (self.fluid_kind == NO_FLUID && self.flags & WATERLOGGED == 0)
            || self.flags & (WATERLOGGED | WATERLOGGED_SHAPE) == (WATERLOGGED | WATERLOGGED_SHAPE)
        {
            let parameter = if parameter > 15 { 15 } else { parameter };
            self.fluid_level = (self.fluid_level & 0x0f) | (parameter << 4);
        }
        self
    }

    pub const fn shape_parameter(self) -> u8 {
        self.fluid_level >> 4
    }

    pub(crate) fn occludes(self, side: Direction) -> bool {
        self.flags & OPAQUE != 0
            && self.occlusion & side.bit() != 0
            && self.shape() == BlockShape::Cube
    }

    /// Mesher-level "can draw something": a renderable cube flag or any fluid.
    pub(crate) fn renderable(self) -> bool {
        self.flags & (OPAQUE | CUTOUT | TRANSLUCENT) != 0 || self.fluid() != NO_FLUID
    }

    pub(crate) const fn fluid(self) -> u8 {
        if self.flags & WATERLOGGED != 0 {
            return WATER;
        }
        match self.fluid_kind {
            WATER | LAVA => self.fluid_kind,
            _ => NO_FLUID,
        }
    }
}

/// A single sampled cell's light, with block in the low nibble and sky in the high.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Light(pub u8);

impl Light {
    pub const fn new(block: u8, sky: u8) -> Self {
        Self((block & 15) | ((sky & 15) << 4))
    }

    pub const fn block(self) -> u8 {
        self.0 & 15
    }
    pub const fn sky(self) -> u8 {
        self.0 >> 4
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sample {
    pub block: Block,
    pub light: Light,
    pub(crate) reserved: [u8; 3],
}

impl Sample {
    pub const fn new(block: Block, light: Light) -> Self {
        Self {
            block,
            light,
            reserved: [0; 3],
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MissingNeighbor {
    #[default]
    Air,
    Opaque,
}

impl MissingNeighbor {
    pub(crate) const fn sample(self) -> Sample {
        match self {
            Self::Air => Sample::new(Block::AIR, Light::new(0, 15)),
            Self::Opaque => Sample::new(Block::opaque_cube(1), Light::new(0, 0)),
        }
    }
}

pub const fn section_index(x: usize, y: usize, z: usize) -> usize {
    y * FACE_CELLS + z * EDGE + x
}

fn nibble(bytes: &[u8; LIGHT_BYTES], index: usize) -> u8 {
    (bytes[index / 2] >> ((index & 1) * 4)) & 15
}

fn set_nibble(bytes: &mut [u8; LIGHT_BYTES], index: usize, level: u8) {
    let shift = (index & 1) * 4;
    let byte = &mut bytes[index / 2];
    *byte = (*byte & !(15 << shift)) | (level << shift);
}

/// Index the optional halo outside two or three axes. Coordinates are section
/// local, each in -1..=16. Interior and single-axis border positions have
/// their own arrays and return None.
pub fn edge_corner_index(p: [i32; 3]) -> Option<usize> {
    let mut sides = 0;
    let mut outside = 0;
    let mut free = 0;
    for (axis, coordinate) in p.into_iter().enumerate() {
        match coordinate {
            -1 => outside += 1,
            16 => {
                sides |= 1 << outside;
                outside += 1;
            }
            0..=15 => free = axis,
            _ => return None,
        }
    }
    match outside {
        2 => Some((free * 4 + sides) * EDGE + p[free] as usize),
        3 => Some(12 * EDGE + sides),
        _ => None,
    }
}

/// Expanded protocol-767 states and the two native packed light arrays.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    pub blocks: Box<[Block; SECTION_CELLS]>,
    pub block_light: [u8; LIGHT_BYTES],
    pub sky_light: [u8; LIGHT_BYTES],
}

static UNIFORM_LIGHT_PLANES: [[u8; LIGHT_BYTES]; 16] = [
    [0x00; LIGHT_BYTES],
    [0x11; LIGHT_BYTES],
    [0x22; LIGHT_BYTES],
    [0x33; LIGHT_BYTES],
    [0x44; LIGHT_BYTES],
    [0x55; LIGHT_BYTES],
    [0x66; LIGHT_BYTES],
    [0x77; LIGHT_BYTES],
    [0x88; LIGHT_BYTES],
    [0x99; LIGHT_BYTES],
    [0xaa; LIGHT_BYTES],
    [0xbb; LIGHT_BYTES],
    [0xcc; LIGHT_BYTES],
    [0xdd; LIGHT_BYTES],
    [0xee; LIGHT_BYTES],
    [0xff; LIGHT_BYTES],
];

/// Compact storage for one section's 4-bit-per-cell light plane (2,048 packed
/// bytes). Uniform light planes (e.g. all-0 underground or all-15 open sky)
/// allocate zero heap bytes and store the repeated 4-bit level inline.
#[derive(Clone, Debug)]
pub enum CompactLight {
    /// Every cell in the section holds this 4-bit light level (`0..=15`).
    Uniform(u8),
    /// Per-cell packed 4-bit nibbles (2 cells per byte, low nibble first).
    Dense(Box<[u8; LIGHT_BYTES]>),
}

impl CompactLight {
    /// A uniform light plane where every cell holds `level & 0x0f`.
    pub const fn uniform(level: u8) -> Self {
        Self::Uniform(level & 0x0f)
    }

    /// Wraps a packed nibble array, collapsing to [`Self::Uniform`] when all
    /// 4,096 nibbles hold the same value.
    pub fn from_array(bytes: [u8; LIGHT_BYTES]) -> Self {
        let first = bytes[0];
        if (first & 0x0f) == (first >> 4) && bytes.iter().all(|&b| b == first) {
            Self::Uniform(first & 0x0f)
        } else {
            Self::Dense(Box::new(bytes))
        }
    }

    /// Materializes the 2,048-byte packed nibble array.
    pub fn to_array(&self) -> [u8; LIGHT_BYTES] {
        match self {
            Self::Uniform(level) => [(level & 0x0f) * 17; LIGHT_BYTES],
            Self::Dense(bytes) => **bytes,
        }
    }

    /// Borrows the 2,048-byte packed nibble array without allocating.
    /// Uniform planes borrow a shared static constant table.
    pub fn as_array(&self) -> &[u8; LIGHT_BYTES] {
        match self {
            Self::Uniform(level) => &UNIFORM_LIGHT_PLANES[(*level & 0x0f) as usize],
            Self::Dense(bytes) => bytes,
        }
    }

    /// Whether the plane is stored in the zero-heap `Uniform` form.
    pub fn is_uniform(&self) -> bool {
        matches!(self, Self::Uniform(_))
    }

    /// The single light level (`0..=15`) when stored in the zero-heap `Uniform` form.
    pub const fn uniform_level(&self) -> Option<u8> {
        match self {
            Self::Uniform(level) => Some(*level & 0x0f),
            Self::Dense(_) => None,
        }
    }

    /// Heap bytes held by this light plane (`0` when uniform, `2048` when dense).
    pub fn heap_bytes(&self) -> usize {
        match self {
            Self::Uniform(_) => 0,
            Self::Dense(bytes) => std::mem::size_of_val(&**bytes),
        }
    }

    /// Reads the 4-bit light nibble at a flat `section_index` position.
    /// Panics when `index >= SECTION_CELLS`.
    pub fn nibble(&self, index: usize) -> u8 {
        match self {
            Self::Uniform(level) => {
                assert!(index < SECTION_CELLS);
                *level & 0x0f
            }
            Self::Dense(bytes) => nibble(bytes, index),
        }
    }

    /// Writes the 4-bit light nibble at a flat `section_index` position,
    /// promoting `Uniform` to `Dense` only when the value actually changes.
    pub fn set_nibble(&mut self, index: usize, level: u8) {
        let level = level & 0x0f;
        match self {
            Self::Uniform(current) if (*current & 0x0f) == level => {
                assert!(index < SECTION_CELLS);
            }
            Self::Uniform(current) => {
                let mut bytes = Box::new([(*current & 0x0f) * 17; LIGHT_BYTES]);
                set_nibble(&mut bytes, index, level);
                *self = Self::Dense(bytes);
            }
            Self::Dense(bytes) => {
                set_nibble(bytes, index, level);
            }
        }
    }

    /// Collapses `Dense` storage back to `Uniform` when every nibble is equal.
    /// Returns whether the representation changed.
    pub fn collapse_if_uniform(&mut self) -> bool {
        let Self::Dense(bytes) = self else {
            return false;
        };
        let first = bytes[0];
        if (first & 0x0f) != (first >> 4) || !bytes.iter().all(|&b| b == first) {
            return false;
        }
        *self = Self::Uniform(first & 0x0f);
        true
    }
}

impl From<[u8; LIGHT_BYTES]> for CompactLight {
    fn from(bytes: [u8; LIGHT_BYTES]) -> Self {
        Self::from_array(bytes)
    }
}

impl PartialEq for CompactLight {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Uniform(a), Self::Uniform(b)) => (a & 0x0f) == (b & 0x0f),
            (Self::Dense(a), Self::Dense(b)) => a == b,
            (Self::Uniform(level), Self::Dense(bytes))
            | (Self::Dense(bytes), Self::Uniform(level)) => {
                let packed = (level & 0x0f) * 17;
                bytes.iter().all(|&b| b == packed)
            }
        }
    }
}

impl Eq for CompactLight {}

impl PartialEq<[u8; LIGHT_BYTES]> for CompactLight {
    fn eq(&self, other: &[u8; LIGHT_BYTES]) -> bool {
        match self {
            Self::Uniform(level) => {
                let packed = (level & 0x0f) * 17;
                other.iter().all(|&b| b == packed)
            }
            Self::Dense(bytes) => **bytes == *other,
        }
    }
}

impl PartialEq<CompactLight> for [u8; LIGHT_BYTES] {
    fn eq(&self, other: &CompactLight) -> bool {
        other == self
    }
}

/// Compact per-cell palette index array for [`SectionBlocks::Palette`].
/// Selects the narrowest bit width that fits the palette length:
/// - `U4`: `<= 16` distinct blocks (2,048 bytes)
/// - `U8`: `<= 256` distinct blocks (4,096 bytes)
/// - `U16`: `> 256` distinct blocks (8,192 bytes)
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaletteIndices {
    /// 4-bit packed indices (two cells per byte, low nibble first).
    U4(Box<[u8; SECTION_CELLS / 2]>),
    /// 8-bit indices (one byte per cell).
    U8(Box<[u8; SECTION_CELLS]>),
    /// 16-bit indices (two bytes per cell).
    U16(Box<[u16; SECTION_CELLS]>),
}

impl PaletteIndices {
    /// Palette entry index for a flat `section_index` cell.
    pub fn get(&self, index: usize) -> usize {
        match self {
            Self::U4(bytes) => ((bytes[index / 2] >> ((index & 1) * 4)) & 0x0f) as usize,
            Self::U8(bytes) => bytes[index] as usize,
            Self::U16(words) => words[index] as usize,
        }
    }

    /// Heap bytes held by the index array.
    pub fn heap_bytes(&self) -> usize {
        match self {
            Self::U4(bytes) => std::mem::size_of_val(&**bytes),
            Self::U8(bytes) => std::mem::size_of_val(&**bytes),
            Self::U16(words) => std::mem::size_of_val(&**words),
        }
    }

    /// The `EDGE` palette indices of interior row `row` (`row = y * EDGE + z`),
    /// in ascending `x`.
    ///
    /// Row-at-a-time access is what lets a consumer classify a section once per
    /// palette entry and then walk the section without materializing the 4,096
    /// cell dense array: `U4` reads eight packed bytes per row, `U8` and `U16`
    /// copy one contiguous run.
    pub fn row(&self, row: usize) -> [u16; EDGE] {
        let base = row * EDGE;
        let mut out = [0u16; EDGE];
        match self {
            Self::U4(bytes) => {
                for (x, dst) in out.iter_mut().enumerate() {
                    let index = base + x;
                    *dst = u16::from((bytes[index / 2] >> ((index & 1) * 4)) & 0x0f);
                }
            }
            Self::U8(bytes) => {
                for (dst, &src) in out.iter_mut().zip(&bytes[base..base + EDGE]) {
                    *dst = u16::from(src);
                }
            }
            Self::U16(words) => out.copy_from_slice(&words[base..base + EDGE]),
        }
        out
    }

    /// Heap bytes [`Self::from_u16_slice`] allocates for a palette of
    /// `palette_len` entries — the narrowest index width that fits.
    pub const fn narrowest_bytes(palette_len: usize) -> usize {
        if palette_len <= 16 {
            SECTION_CELLS / 2
        } else if palette_len <= 256 {
            SECTION_CELLS
        } else {
            SECTION_CELLS * std::mem::size_of::<u16>()
        }
    }

    fn from_u16_slice(raw: &[u16; SECTION_CELLS], palette_len: usize) -> Self {
        if palette_len <= 16 {
            let mut packed = Box::new([0u8; SECTION_CELLS / 2]);
            for (byte_idx, dst) in packed.iter_mut().enumerate() {
                let lo = (raw[byte_idx * 2] as u8) & 0x0f;
                let hi = (raw[byte_idx * 2 + 1] as u8) & 0x0f;
                *dst = lo | (hi << 4);
            }
            Self::U4(packed)
        } else if palette_len <= 256 {
            let mut packed = Box::new([0u8; SECTION_CELLS]);
            for (dst, &src) in packed.iter_mut().zip(raw.iter()) {
                *dst = src as u8;
            }
            Self::U8(packed)
        } else {
            Self::U16(Box::new(*raw))
        }
    }

    fn expand_into(&self, palette: &[Block], out: &mut [Block; SECTION_CELLS]) {
        match self {
            Self::U4(bytes) => {
                for (byte_idx, &packed) in bytes.iter().enumerate() {
                    out[byte_idx * 2] = palette[(packed & 0x0f) as usize];
                    out[byte_idx * 2 + 1] = palette[(packed >> 4) as usize];
                }
            }
            Self::U8(bytes) => {
                for (dst, &idx) in out.iter_mut().zip(bytes.iter()) {
                    *dst = palette[idx as usize];
                }
            }
            Self::U16(words) => {
                for (dst, &idx) in out.iter_mut().zip(words.iter()) {
                    *dst = palette[idx as usize];
                }
            }
        }
    }

    fn expand(&self, palette: &[Block]) -> Box<[Block; SECTION_CELLS]> {
        let mut out = Box::new([Block::AIR; SECTION_CELLS]);
        self.expand_into(palette, &mut out);
        out
    }
}

/// Block storage for one section. A section whose 4,096 cells all hold the
/// same block (uniform air, deep stone, ocean water — the large majority of
/// sections in a world) allocates nothing: [`SectionBlocks::Uniform`] keeps
/// the single `Block` value inline. [`SectionBlocks::Dense`] is the full
/// expanded array. Mixed snapshots can be compacted after meshing and
/// expanded only for mutable edits or mesher input.
#[derive(Clone, Debug)]
pub enum SectionBlocks {
    /// Every cell holds this block; zero heap allocation.
    Uniform(Block),
    /// Fully expanded per-cell storage.
    Dense(Box<[Block; SECTION_CELLS]>),
    /// Palette-compressed storage used for retained mesh snapshots. Every
    /// entry is held by at least one cell (the producers below emit
    /// first-seen order), so the expanded array is never uniform and a
    /// consumer may classify per entry.
    Palette {
        palette: Box<[Block]>,
        indices: PaletteIndices,
    },
}

impl SectionBlocks {
    /// Whether every cell holds one shared block value.
    pub fn is_uniform(&self) -> bool {
        matches!(self, Self::Uniform(_))
    }

    /// The shared block value, or `None` for dense storage.
    pub fn uniform_block(&self) -> Option<Block> {
        match self {
            Self::Uniform(block) => Some(*block),
            Self::Dense(_) | Self::Palette { .. } => None,
        }
    }

    /// Whether the storage is one of the compact forms ([`Self::Uniform`] or
    /// [`Self::Palette`]), i.e. holds no expanded 64 KiB block array.
    pub fn is_compact(&self) -> bool {
        !matches!(self, Self::Dense(_))
    }

    /// The palette entries of [`Self::Palette`], in palette-index order.
    ///
    /// `None` for [`Self::Uniform`] (whose single value is
    /// [`Self::uniform_block`]) and for [`Self::Dense`] (which has no palette).
    pub fn palette(&self) -> Option<&[Block]> {
        match self {
            Self::Palette { palette, .. } => Some(palette),
            Self::Uniform(_) | Self::Dense(_) => None,
        }
    }

    /// The palette index of one flat `section_index` cell, or `None` when the
    /// storage is not [`Self::Palette`].
    pub fn palette_index(&self, index: usize) -> Option<usize> {
        match self {
            Self::Palette { indices, .. } => Some(indices.get(index)),
            Self::Uniform(_) | Self::Dense(_) => None,
        }
    }

    /// The [`EDGE`] palette indices of interior row `row` (`row = y * EDGE + z`),
    /// or `None` when the storage is not [`Self::Palette`].
    pub fn palette_row(&self, row: usize) -> Option<[u16; EDGE]> {
        match self {
            Self::Palette { indices, .. } => Some(indices.row(row)),
            Self::Uniform(_) | Self::Dense(_) => None,
        }
    }

    /// Unpacks every cell's palette index into `out` and returns `true` for the
    /// compact forms; [`Self::Uniform`] fills zeros (the only index its single
    /// palette entry can have) and [`Self::Dense`] writes nothing and returns
    /// `false`.
    pub fn unpack_palette_indices_into(&self, out: &mut [u16; SECTION_CELLS]) -> bool {
        match self {
            Self::Uniform(_) => {
                out.fill(0);
                true
            }
            Self::Palette { indices, .. } => {
                match indices {
                    PaletteIndices::U4(bytes) => {
                        for (byte_idx, &packed) in bytes.iter().enumerate() {
                            out[byte_idx * 2] = u16::from(packed & 0x0f);
                            out[byte_idx * 2 + 1] = u16::from(packed >> 4);
                        }
                    }
                    PaletteIndices::U8(bytes) => {
                        for (dst, &src) in out.iter_mut().zip(bytes.iter()) {
                            *dst = u16::from(src);
                        }
                    }
                    PaletteIndices::U16(words) => out.copy_from_slice(&words[..]),
                }
                true
            }
            Self::Dense(_) => false,
        }
    }

    /// Whether a [`Self::Palette`] of `palette_len` entries plus its indices is
    /// smaller than the dense array it replaces — the accounting
    /// [`Self::compact_dense`] applies before it accepts the palette form, so a
    /// producer holding a palette and indices can decide up front whether to
    /// store the compact form or materialize the dense one.
    pub const fn palette_beats_dense(palette_len: usize) -> bool {
        palette_len * std::mem::size_of::<Block>() + PaletteIndices::narrowest_bytes(palette_len)
            < SECTION_CELLS * std::mem::size_of::<Block>()
    }

    /// Builds the compact form from a first-seen-order `palette` and the
    /// per-cell `indices` into it, collapsing a one-entry palette to
    /// [`Self::Uniform`] and picking the narrowest index width for the rest.
    ///
    /// This is the ingest-side counterpart of [`Self::compact_dense`]: a
    /// producer that already knows its palette (the wire decoder's state
    /// palette) stores compact storage directly instead of writing a 64 KiB
    /// dense array and compacting it back.
    pub fn from_palette_indices(palette: Box<[Block]>, indices: &[u16; SECTION_CELLS]) -> Self {
        debug_assert!(
            !palette.is_empty(),
            "a palette must hold at least the block its cells index"
        );
        match palette.len() {
            0 => Self::Uniform(Block::AIR),
            1 => Self::Uniform(palette[0]),
            len => Self::Palette {
                palette,
                indices: PaletteIndices::from_u16_slice(indices, len),
            },
        }
    }

    /// Cheap O(1)/O(palette_len) universal predicate check over `Uniform` and
    /// `Palette` storage.
    ///
    /// Returns `false` for `Dense` without scanning 4,096 cells: a dense array
    /// carries no proof that every cell satisfies `pred`, and answering `false`
    /// keeps both of the shapes its callers use — "every cell passes" and
    /// "no cell passes" — on their conservative branch.
    pub fn all_blocks_cheap(&self, mut pred: impl FnMut(Block) -> bool) -> bool {
        match self {
            Self::Uniform(block) => pred(*block),
            Self::Palette { palette, .. } => palette.iter().copied().all(&mut pred),
            Self::Dense(_) => false,
        }
    }

    /// Heap bytes held by the block storage: `0` for `Uniform`, the palette +
    /// compact index buffer for `Palette`, and the full expanded array for
    /// `Dense`.
    pub fn heap_bytes(&self) -> usize {
        match self {
            Self::Uniform(_) => 0,
            Self::Dense(dense) => std::mem::size_of_val(&**dense),
            Self::Palette { palette, indices } => {
                std::mem::size_of_val(&**palette) + indices.heap_bytes()
            }
        }
    }

    /// Heap bytes held specifically by an expanded dense array.
    pub fn dense_bytes(&self) -> usize {
        match self {
            Self::Dense(dense) => std::mem::size_of_val(&**dense),
            Self::Uniform(_) | Self::Palette { .. } => 0,
        }
    }

    /// Cell value at a flat `section_index` position; `index >= SECTION_CELLS`
    /// is out of range and panics like array indexing.
    pub fn cell(&self, index: usize) -> Block {
        match self {
            Self::Uniform(block) => {
                assert!(index < SECTION_CELLS);
                *block
            }
            Self::Dense(dense) => dense[index],
            Self::Palette { palette, indices } => palette[indices.get(index)],
        }
    }

    /// The expanded array, when the section is dense.
    pub fn as_dense(&self) -> Option<&[Block; SECTION_CELLS]> {
        match self {
            Self::Dense(dense) => Some(dense),
            Self::Uniform(_) | Self::Palette { .. } => None,
        }
    }

    /// Ensures dense storage and returns the expanded array for mutation.
    fn promote(&mut self) -> &mut [Block; SECTION_CELLS] {
        match self {
            Self::Uniform(block) => *self = Self::Dense(Box::new([*block; SECTION_CELLS])),
            Self::Palette { palette, indices } => {
                let dense = indices.expand(palette);
                *self = Self::Dense(dense);
            }
            Self::Dense(_) => {}
        }
        match self {
            Self::Dense(dense) => dense,
            Self::Uniform(_) | Self::Palette { .. } => unreachable!(),
        }
    }

    /// Replaces a dense array with a first-seen-order palette representation,
    /// selecting 4-bit (`<= 16`), 8-bit (`<= 256`), or 16-bit indices.
    /// Returns the number of dense bytes released.
    pub(crate) fn compact_dense(&mut self) -> usize {
        let Self::Dense(dense) = self else {
            return 0;
        };
        let released = std::mem::size_of_val(&**dense);
        let mut palette = Vec::with_capacity(16);
        let mut raw_indices = [0u16; SECTION_CELLS];
        // Fast path: 1-entry run-length cache + linear scan while palette <= 16
        // (covers >95% of Minecraft sections with zero HashMap allocation or hashing).
        // Spills to a reusable thread-local HashMap only when distinct blocks exceed 16.
        let mut last_block = dense[0];
        let mut last_id = 0u16;
        palette.push(last_block);
        raw_indices[0] = 0;

        let mut split_at = SECTION_CELLS;
        for index in 1..SECTION_CELLS {
            let block = dense[index];
            if block == last_block {
                raw_indices[index] = last_id;
                continue;
            }
            if let Some(pos) = palette.iter().position(|&b| b == block) {
                let id = pos as u16;
                last_block = block;
                last_id = id;
                raw_indices[index] = id;
            } else if palette.len() < 16 {
                let id = palette.len() as u16;
                palette.push(block);
                last_block = block;
                last_id = id;
                raw_indices[index] = id;
            } else {
                split_at = index;
                break;
            }
        }

        if split_at < SECTION_CELLS {
            thread_local! {
                static COMPACT_LOOKUP: std::cell::RefCell<std::collections::HashMap<Block, u16>> =
                    std::cell::RefCell::new(std::collections::HashMap::new());
            }
            COMPACT_LOOKUP.with(|cell| {
                let mut lookup = cell.borrow_mut();
                lookup.clear();
                for (id, &block) in palette.iter().enumerate() {
                    lookup.insert(block, id as u16);
                }
                for index in split_at..SECTION_CELLS {
                    let block = dense[index];
                    let id = if block == last_block {
                        last_id
                    } else if let Some(&id) = lookup.get(&block) {
                        last_block = block;
                        last_id = id;
                        id
                    } else {
                        let id = palette.len() as u16;
                        palette.push(block);
                        lookup.insert(block, id);
                        last_block = block;
                        last_id = id;
                        id
                    };
                    raw_indices[index] = id;
                }
            });
        }
        if palette.len() == 1 {
            *self = Self::Uniform(palette[0]);
            return released;
        }
        let compact_bytes = PaletteIndices::narrowest_bytes(palette.len())
            + palette.len() * std::mem::size_of::<Block>();
        if compact_bytes >= released {
            return 0;
        }
        let indices = PaletteIndices::from_u16_slice(&raw_indices, palette.len());
        *self = Self::Palette {
            palette: palette.into_boxed_slice(),
            indices,
        };
        released
    }

    /// Expands the block storage into a caller-supplied dense array without allocating.
    pub fn expand_into(&self, out: &mut [Block; SECTION_CELLS]) {
        match self {
            Self::Dense(dense) => out.copy_from_slice(&**dense),
            Self::Uniform(block) => out.fill(*block),
            Self::Palette { palette, indices } => indices.expand_into(palette, out),
        }
    }

    /// Expands the block storage into a dense per-cell array.
    pub fn expand(&self) -> Box<[Block; SECTION_CELLS]> {
        match self {
            Self::Dense(dense) => dense.clone(),
            Self::Uniform(block) => Box::new([*block; SECTION_CELLS]),
            Self::Palette { palette, indices } => indices.expand(palette),
        }
    }

    /// Content equality across representations: a `Uniform` equals a `Dense`
    /// whose cells all hold the same block.
    fn content_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Uniform(a), Self::Uniform(b)) => a == b,
            (Self::Dense(a), Self::Dense(b)) => a == b,
            (
                Self::Palette {
                    palette: left_palette,
                    indices: left_indices,
                },
                Self::Palette {
                    palette: right_palette,
                    indices: right_indices,
                },
            ) if left_palette == right_palette && left_indices == right_indices => true,
            _ => (0..SECTION_CELLS).all(|index| self.cell(index) == other.cell(index)),
        }
    }
}

impl PartialEq for SectionBlocks {
    fn eq(&self, other: &Self) -> bool {
        self.content_eq(other)
    }
}

impl Eq for SectionBlocks {}

/// Stored voxel + light data for one section, keeping [`Section`]'s exact
/// semantics while compressing uniform blocks and uniform light planes to zero
/// heap bytes.
///
/// `set` promotes `Uniform` to `Dense` only on the first write that changes
/// the block or light value and collapses back to `Uniform` automatically when
/// a write makes every cell equal again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompressedSection {
    pub blocks: SectionBlocks,
    pub block_light: CompactLight,
    pub sky_light: CompactLight,
}

impl CompressedSection {
    /// A section of one repeated block and uniform light, in zero-heap form.
    pub fn uniform(block: Block, light: Light) -> Self {
        Self {
            blocks: SectionBlocks::Uniform(block),
            block_light: CompactLight::uniform(light.block()),
            sky_light: CompactLight::uniform(light.sky()),
        }
    }

    /// Whether the block storage is the zero-heap `Uniform` form.
    pub fn is_uniform(&self) -> bool {
        self.blocks.is_uniform()
    }

    /// The single repeated [`Sample`] when block, block-light, and sky-light
    /// planes are all in their zero-heap `Uniform` form.
    pub fn uniform_sample(&self) -> Option<Sample> {
        Some(Sample::new(
            self.blocks.uniform_block()?,
            Light::new(
                self.block_light.uniform_level()?,
                self.sky_light.uniform_level()?,
            ),
        ))
    }

    /// Whether every cell on `face` of this section occludes outward in `face`.
    /// O(1) for uniform sections, O(palette_len) when all palette entries agree,
    /// and early-exits on the first non-occluding boundary cell otherwise.
    pub fn face_occludes(&self, face: Direction) -> bool {
        match &self.blocks {
            SectionBlocks::Uniform(block) => return block.occludes(face),
            SectionBlocks::Palette { palette, .. } => {
                if palette.iter().all(|b| b.occludes(face)) {
                    return true;
                }
                if palette.iter().all(|b| !b.occludes(face)) {
                    return false;
                }
            }
            SectionBlocks::Dense(_) => {}
        }
        match face {
            Direction::Down | Direction::Up => {
                let y = if face == Direction::Down { 0 } else { EDGE - 1 };
                for z in 0..EDGE {
                    for x in 0..EDGE {
                        if !self.blocks.cell(section_index(x, y, z)).occludes(face) {
                            return false;
                        }
                    }
                }
            }
            Direction::North | Direction::South => {
                let z = if face == Direction::North { 0 } else { EDGE - 1 };
                for y in 0..EDGE {
                    for x in 0..EDGE {
                        if !self.blocks.cell(section_index(x, y, z)).occludes(face) {
                            return false;
                        }
                    }
                }
            }
            Direction::West | Direction::East => {
                let x = if face == Direction::West { 0 } else { EDGE - 1 };
                for y in 0..EDGE {
                    for z in 0..EDGE {
                        if !self.blocks.cell(section_index(x, y, z)).occludes(face) {
                            return false;
                        }
                    }
                }
            }
        }
        true
    }

    /// Heap bytes held by the block storage (`0` when uniform).
    pub fn heap_bytes(&self) -> usize {
        self.blocks.heap_bytes()
    }

    /// Heap bytes held by the two compact light planes (`0` when both uniform).
    pub fn light_heap_bytes(&self) -> usize {
        self.block_light.heap_bytes() + self.sky_light.heap_bytes()
    }

    /// Heap bytes held by a fully expanded block array.
    pub fn dense_bytes(&self) -> usize {
        self.blocks.dense_bytes()
    }

    /// Replaces an expanded block array with compact palette storage.
    pub(crate) fn compact_dense_blocks(&mut self) -> usize {
        self.blocks.compact_dense()
    }

    /// Copies all 256 [`Sample`]s on `face` into `out` in `face.border_index` order,
    /// hoisting block/light storage dispatch outside the per-cell loop.
    pub fn copy_face_samples(&self, face: Direction, out: &mut [Sample; FACE_CELLS]) {
        if let Some(sample) = self.uniform_sample() {
            out.fill(sample);
            return;
        }
        let bl = self.block_light.as_array();
        let sl = self.sky_light.as_array();
        let sample_at = |idx: usize| {
            Sample::new(
                self.blocks.cell(idx),
                Light::new(nibble(bl, idx), nibble(sl, idx)),
            )
        };
        match face {
            Direction::Down | Direction::Up => {
                let y = if face == Direction::Down { 0 } else { EDGE - 1 };
                for z in 0..EDGE {
                    let row_base = section_index(0, y, z);
                    let out_base = z * EDGE;
                    for x in 0..EDGE {
                        out[out_base + x] = sample_at(row_base + x);
                    }
                }
            }
            Direction::North | Direction::South => {
                let z = if face == Direction::North { 0 } else { EDGE - 1 };
                for y in 0..EDGE {
                    let row_base = section_index(0, y, z);
                    let out_base = y * EDGE;
                    for x in 0..EDGE {
                        out[out_base + x] = sample_at(row_base + x);
                    }
                }
            }
            Direction::West | Direction::East => {
                let x = if face == Direction::West { 0 } else { EDGE - 1 };
                for z in 0..EDGE {
                    let out_base = z * EDGE;
                    for y in 0..EDGE {
                        out[out_base + y] = sample_at(section_index(x, y, z));
                    }
                }
            }
        }
    }

    /// Reads a local cell, identical to [`Section::get`]. Panics when a
    /// coordinate is outside 0..16.
    pub fn get(&self, x: usize, y: usize, z: usize) -> Sample {
        assert!(x < EDGE && y < EDGE && z < EDGE);
        let index = section_index(x, y, z);
        Sample::new(
            self.blocks.cell(index),
            Light::new(
                self.block_light.nibble(index),
                self.sky_light.nibble(index),
            ),
        )
    }

    /// Writes a cell with [`Section::set`] semantics. Returns whether the
    /// cell changed; out-of-section coordinates have no effect. The first
    /// write of a different block promotes `Uniform` storage to `Dense`; a
    /// write that makes every cell equal collapses it back.
    pub fn set(&mut self, x: usize, y: usize, z: usize, block: Block, light: Light) -> bool {
        if [x, y, z].into_iter().any(|coordinate| coordinate >= EDGE) {
            return false;
        }
        let index = section_index(x, y, z);
        if self.blocks.cell(index) == block
            && self.block_light.nibble(index) == light.block()
            && self.sky_light.nibble(index) == light.sky()
        {
            return false;
        }
        if self.blocks.uniform_block() != Some(block) {
            self.blocks.promote()[index] = block;
        }
        self.block_light.set_nibble(index, light.block());
        self.sky_light.set_nibble(index, light.sky());
        self.collapse_if_uniform();
        true
    }

    /// Collapses `Dense` block and light storage to `Uniform` when every cell
    /// holds the same value. Returns whether any representation changed.
    pub fn collapse_if_uniform(&mut self) -> bool {
        let mut changed = false;
        if let SectionBlocks::Dense(dense) = &self.blocks {
            let first = dense[0];
            if dense.iter().all(|&cell| cell == first) {
                self.blocks = SectionBlocks::Uniform(first);
                changed = true;
            }
        }
        changed |= self.block_light.collapse_if_uniform();
        changed |= self.sky_light.collapse_if_uniform();
        changed
    }

    /// Materializes the fully expanded [`Section`] meshing snapshot. Dense
    /// sections copy their block array; `Uniform` sections expand the single
    /// block into it.
    pub fn expand(&self) -> Section {
        Section {
            blocks: self.blocks.expand(),
            block_light: self.block_light.to_array(),
            sky_light: self.sky_light.to_array(),
        }
    }
}

impl From<Section> for CompressedSection {
    /// Stores the section, collapsing uniform block and light arrays to their
    /// zero-heap forms.
    fn from(section: Section) -> Self {
        let mut stored = Self {
            blocks: SectionBlocks::Dense(section.blocks),
            block_light: CompactLight::from_array(section.block_light),
            sky_light: CompactLight::from_array(section.sky_light),
        };
        stored.collapse_if_uniform();
        stored
    }
}

impl From<CompressedSection> for Section {
    fn from(stored: CompressedSection) -> Self {
        stored.expand()
    }
}

impl Section {
    pub fn filled(block: Block, light: Light) -> Self {
        Self {
            blocks: Box::new([block; SECTION_CELLS]),
            block_light: [light.block() * 17; LIGHT_BYTES],
            sky_light: [light.sky() * 17; LIGHT_BYTES],
        }
    }

    /// Reads a local cell. Panics when a coordinate is outside 0..16.
    pub fn get(&self, x: usize, y: usize, z: usize) -> Sample {
        assert!(x < EDGE && y < EDGE && z < EDGE);
        self.view().sample_local(x, y, z)
    }

    /// Returns whether the cell changed. Out-of-section coordinates have no effect.
    pub fn set(&mut self, x: usize, y: usize, z: usize, block: Block, light: Light) -> bool {
        if [x, y, z].into_iter().any(|coordinate| coordinate >= EDGE) {
            return false;
        }
        let index = section_index(x, y, z);
        if self.blocks[index] == block
            && nibble(&self.block_light, index) == light.block()
            && nibble(&self.sky_light, index) == light.sky()
        {
            return false;
        }
        self.blocks[index] = block;
        set_nibble(&mut self.block_light, index, light.block());
        set_nibble(&mut self.sky_light, index, light.sky());
        true
    }

    pub fn view(&self) -> SectionView<'_> {
        SectionView {
            blocks: &self.blocks,
            block_light: &self.block_light,
            sky_light: &self.sky_light,
            borders: [None; 6],
            edges_and_corners: None,
            missing: MissingNeighbor::Air,
        }
    }
}

#[derive(Clone, Copy)]
pub struct SectionView<'a> {
    pub blocks: &'a [Block; SECTION_CELLS],
    pub block_light: &'a [u8; LIGHT_BYTES],
    pub sky_light: &'a [u8; LIGHT_BYTES],
    pub borders: [Option<&'a [Sample; FACE_CELLS]>; 6],
    pub edges_and_corners: Option<&'a [Sample; EDGE_CORNER_CELLS]>,
    pub missing: MissingNeighbor,
}

impl SectionView<'_> {
    pub(crate) fn sample_local(&self, x: usize, y: usize, z: usize) -> Sample {
        let index = section_index(x, y, z);
        Sample::new(
            self.blocks[index],
            Light::new(
                nibble(self.block_light, index),
                nibble(self.sky_light, index),
            ),
        )
    }

    pub fn sample(&self, p: [i32; 3]) -> Sample {
        if ((p[0] | p[1] | p[2]) as u32) < EDGE as u32 {
            return self.sample_local(p[0] as usize, p[1] as usize, p[2] as usize);
        }
        let mut outside = None;
        let mut local = [0; 3];
        for (axis, coordinate) in p.into_iter().enumerate() {
            let direction = match (axis, coordinate) {
                (_, 0..=15) => {
                    local[axis] = coordinate as usize;
                    continue;
                }
                (0, -1) => Direction::West,
                (0, 16) => Direction::East,
                (1, -1) => Direction::Down,
                (1, 16) => Direction::Up,
                (2, -1) => Direction::North,
                (2, 16) => Direction::South,
                _ => return self.missing.sample(),
            };
            if outside.is_some() {
                return self
                    .edges_and_corners
                    .zip(edge_corner_index(p))
                    .map_or_else(|| self.missing.sample(), |(halo, i)| halo[i]);
            }
            outside = Some(direction);
        }
        if let Some(direction) = outside {
            return self.borders[direction as usize].map_or_else(
                || self.missing.sample(),
                |border| border[direction.border_index(local)],
            );
        }
        self.sample_local(local[0], local[1], local[2])
    }
}

#[cfg(test)]
mod compact_storage_tests {
    use super::*;

    #[test]
    fn compact_light_uniform_promote_collapse_and_size() {
        assert!(
            std::mem::size_of::<CompressedSection>() <= 128,
            "CompressedSection should stay compact inline without 4 KiB light arrays"
        );
        let mut light = CompactLight::uniform(15);
        assert!(light.is_uniform());
        assert_eq!(light.heap_bytes(), 0);
        assert_eq!(light.as_array(), &[0xff; LIGHT_BYTES]);
        assert_eq!(light, [0xff; LIGHT_BYTES]);
        assert_eq!(light.nibble(0), 15);
        assert_eq!(light.nibble(SECTION_CELLS - 1), 15);

        // No-op write keeps zero-heap Uniform form.
        light.set_nibble(17, 15);
        assert!(light.is_uniform());

        // Distinct nibble promotes to Dense and roundtrips accurately.
        light.set_nibble(17, 6);
        assert!(!light.is_uniform());
        assert_eq!(light.heap_bytes(), LIGHT_BYTES);
        assert_eq!(light.nibble(17), 6);
        assert_eq!(light.nibble(16), 15);
        assert_eq!(light.nibble(18), 15);
        assert_ne!(light, [0xff; LIGHT_BYTES]);
        assert_eq!(light, light.to_array());

        // Restoring the single nibble collapses back to zero-heap Uniform.
        light.set_nibble(17, 15);
        assert!(light.collapse_if_uniform());
        assert!(light.is_uniform());
        assert_eq!(light.heap_bytes(), 0);
        assert_eq!(light, CompactLight::uniform(15));
    }

    #[test]
    fn palette_indices_pick_u4_u8_u16_and_preserve_every_cell() {
        // 16 distinct blocks -> U4 (2,048 bytes).
        let dense_16 = Box::new(std::array::from_fn(|i| Block::opaque_cube((i % 16) as u32 + 1)));
        let mut blocks_16 = SectionBlocks::Dense(dense_16.clone());
        assert_eq!(blocks_16.compact_dense(), SECTION_CELLS * std::mem::size_of::<Block>());
        match &blocks_16 {
            SectionBlocks::Palette { palette, indices } => {
                assert_eq!(palette.len(), 16);
                assert!(matches!(indices, PaletteIndices::U4(_)));
                assert_eq!(indices.heap_bytes(), SECTION_CELLS / 2);
            }
            other => panic!("expected Palette::U4, got {other:?}"),
        }
        assert_eq!(blocks_16.expand(), dense_16);
        for (i, &expected) in dense_16.iter().enumerate() {
            assert_eq!(blocks_16.cell(i), expected);
        }

        // 200 distinct blocks -> U8 (4,096 bytes).
        let dense_200 =
            Box::new(std::array::from_fn(|i| Block::opaque_cube((i % 200) as u32 + 1)));
        let mut blocks_200 = SectionBlocks::Dense(dense_200.clone());
        assert_eq!(blocks_200.compact_dense(), SECTION_CELLS * std::mem::size_of::<Block>());
        match &blocks_200 {
            SectionBlocks::Palette { palette, indices } => {
                assert_eq!(palette.len(), 200);
                assert!(matches!(indices, PaletteIndices::U8(_)));
                assert_eq!(indices.heap_bytes(), SECTION_CELLS);
            }
            other => panic!("expected Palette::U8, got {other:?}"),
        }
        assert_eq!(blocks_200.expand(), dense_200);

        // 300 distinct blocks -> U16 (8,192 bytes).
        let dense_300 =
            Box::new(std::array::from_fn(|i| Block::opaque_cube((i % 300) as u32 + 1)));
        let mut blocks_300 = SectionBlocks::Dense(dense_300.clone());
        assert_eq!(blocks_300.compact_dense(), SECTION_CELLS * std::mem::size_of::<Block>());
        match &blocks_300 {
            SectionBlocks::Palette { palette, indices } => {
                assert_eq!(palette.len(), 300);
                assert!(matches!(indices, PaletteIndices::U16(_)));
                assert_eq!(indices.heap_bytes(), SECTION_CELLS * 2);
            }
            other => panic!("expected Palette::U16, got {other:?}"),
        }
        assert_eq!(blocks_300.expand(), dense_300);
    }
}
