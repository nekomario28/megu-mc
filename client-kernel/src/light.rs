// SPDX-License-Identifier: LGPL-3.0-or-later
use crate::Error;

// Canonical lighting engine lives in `megu_core::lighting` so server and
// client kernel share one compiled owner without cross-crate `include!()`.
pub(crate) use megu_core::lighting as owner;

pub use owner::{ChunkLightUpdate, LightKind, LightUpdate};

/// Bytes in one packed 16x16x16 nibble array.
pub const LIGHT_SECTION_BYTES: usize = 2048;

/// Face order is West, East, North, South, Down, Up. Each mask holds the
/// four covered half-block quadrants of that face.
pub fn face_occlusion_from_octants(octants: u8) -> [u8; 6] {
    owner::FaceOcclusion::from_octants(octants).quadrants()
}

/// Light facts for one block cell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LightFact {
    pub opacity: u8,
    pub emission: u8,
    pub occlusion: [u8; 6],
}

impl LightFact {
    fn block(self) -> Result<owner::LightBlock, Error> {
        if self.opacity > 15 || self.emission > 15 || self.occlusion.iter().any(|&q| q > 0xf) {
            return Err(Error::InvalidArgument);
        }
        Ok(owner::LightBlock::with_occlusion(
            self.opacity,
            self.emission,
            owner::FaceOcclusion::from_quadrants(self.occlusion),
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LightEdit {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub fact: LightFact,
}

/// `ChunkLightUpdate` with protocol `BitSet`-shaped `Vec<u64>` masks: bit `i`
/// is bit `i % 64` of word `i / 64` and trailing all-zero words are trimmed
/// like `BitSet.toLongArray`, so changed sections past index 63 of a tall
/// window stay representable. On a <=62-payload-section window word zero of
/// each mask equals the `u64` field `ChunkLightUpdate` would have reported.
#[derive(Debug, Default, Eq, PartialEq)]
pub struct ChunkLightUpdateMultiWord {
    pub chunk: (i32, i32),
    pub sky_mask: Vec<u64>,
    pub empty_sky_mask: Vec<u64>,
    pub block_mask: Vec<u64>,
    pub empty_block_mask: Vec<u64>,
    pub sky_sections: Vec<(usize, [u8; LIGHT_SECTION_BYTES])>,
    pub block_sections: Vec<(usize, [u8; LIGHT_SECTION_BYTES])>,
}

/// `LightUpdate` carrying multi-word chunk masks, produced by
/// [`LightEngine::apply_edits_multi_word`].
#[derive(Debug, Default, Eq, PartialEq)]
pub struct LightUpdateMultiWord {
    pub chunks: Vec<ChunkLightUpdateMultiWord>,
    /// Number of cells darkened/considered for relighting, across both layers.
    pub invalidated_cells: usize,
}

impl From<LightUpdate> for LightUpdateMultiWord {
    fn from(update: LightUpdate) -> Self {
        // A zero u64 mask is the empty `BitSet` (`[]` on the wire); a nonzero
        // one is the single word, both already trailing-zero-trimmed.
        let word = |mask: u64| {
            if mask == 0 {
                Vec::new()
            } else {
                vec![mask]
            }
        };
        Self {
            chunks: update
                .chunks
                .into_iter()
                .map(|chunk| ChunkLightUpdateMultiWord {
                    chunk: chunk.chunk,
                    sky_mask: word(chunk.sky_mask),
                    empty_sky_mask: word(chunk.empty_sky_mask),
                    block_mask: word(chunk.block_mask),
                    empty_block_mask: word(chunk.empty_block_mask),
                    sky_sections: chunk.sky_sections,
                    block_sections: chunk.block_sections,
                })
                .collect(),
            invalidated_cells: update.invalidated_cells,
        }
    }
}

impl From<owner::TallLightUpdate> for LightUpdateMultiWord {
    fn from(update: owner::TallLightUpdate) -> Self {
        Self {
            chunks: update
                .chunks
                .into_iter()
                .map(|chunk| ChunkLightUpdateMultiWord {
                    chunk: chunk.chunk,
                    sky_mask: owner::trim_mask_words(chunk.sky_mask),
                    empty_sky_mask: owner::trim_mask_words(chunk.empty_sky_mask),
                    block_mask: owner::trim_mask_words(chunk.block_mask),
                    empty_block_mask: owner::trim_mask_words(chunk.empty_block_mask),
                    sky_sections: chunk.sky_sections,
                    block_sections: chunk.block_sections,
                })
                .collect(),
            invalidated_cells: update.invalidated_cells,
        }
    }
}

/// One loaded column's packed light sections split the way a light-update
/// packet encodes them: `sky_mask`/`block_mask` cover sections with a nonzero
/// array, `empty_sky_mask`/`empty_block_mask` cover all-zero sections, and
/// `sky_arrays`/`block_arrays` carry the nonempty arrays in ascending section
/// order (index zero begins one section below the window, so the top guard
/// section sits in `sky_mask` whenever the dimension has skylight). All masks
/// are `BitSet.toLongArray`-shaped: bit `i % 64` of word `i / 64`, trailing
/// all-zero words trimmed. A window without skylight leaves every sky field
/// empty, matching the server's packet layout.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LightMasksMultiWord {
    pub sky_mask: Vec<u64>,
    pub block_mask: Vec<u64>,
    pub empty_sky_mask: Vec<u64>,
    pub empty_block_mask: Vec<u64>,
    pub sky_arrays: Vec<[u8; LIGHT_SECTION_BYTES]>,
    pub block_arrays: Vec<[u8; LIGHT_SECTION_BYTES]>,
}

/// The backing incremental engine: the server's `u64`-mask engine for windows
/// that fit it, or the tall multi-word engine for >62 payload sections.
enum EngineInner {
    Standard(owner::IncrementalLighting),
    Tall(owner::TallLighting),
}

/// Reusable per-call buffers for [`LightEngine::apply_edits`]: the validated
/// `(Position, LightBlock)` change list and the sorted neighbor-target set.
/// Retained across calls so steady-state edit batches do not reallocate;
/// [`EDIT_SCRATCH_CAP`] bounds the retained footprint.
#[derive(Default)]
struct EditScratch {
    changes: Vec<(owner::Position, owner::LightBlock)>,
    targets: Vec<(i32, i32)>,
}

/// Retained-capacity ceiling (cells) for [`EditScratch`]: a batch larger than
/// this releases its buffers after the update is built.
const EDIT_SCRATCH_CAP: usize = 1 << 16;

/// A loaded window of chunk columns lit by the server's incremental engine.
pub struct LightEngine {
    inner: EngineInner,
    edit_scratch: EditScratch,
}

/// Chunk coordinates keep every neighbor offset within `i32` block space.
const CHUNK_LIMIT: i32 = 1 << 26;

/// Split packed sections into (nonzero mask, empty mask, nonzero arrays), the
/// same shape `write_light_bitset`/`encode_light_update_multi` emit per kind.
fn split_light_sections(
    sections: Vec<[u8; LIGHT_SECTION_BYTES]>,
) -> (Vec<u64>, Vec<u64>, Vec<[u8; LIGHT_SECTION_BYTES]>) {
    let mut mask = Vec::new();
    let mut empty = Vec::new();
    let mut arrays = Vec::new();
    for (i, section) in sections.iter().enumerate() {
        if section.iter().all(|byte| *byte == 0) {
            owner::set_mask_bit(&mut empty, i);
        } else {
            owner::set_mask_bit(&mut mask, i);
            arrays.push(*section);
        }
    }
    (
        owner::trim_mask_words(mask),
        owner::trim_mask_words(empty),
        arrays,
    )
}

fn inner_window(inner: &EngineInner) -> (i32, i32) {
    match inner {
        EngineInner::Standard(engine) => engine.window(),
        EngineInner::Tall(engine) => engine.window(),
    }
}

fn inner_is_loaded(inner: &EngineInner, cx: i32, cz: i32) -> bool {
    match inner {
        EngineInner::Standard(engine) => engine.is_loaded((cx, cz)),
        EngineInner::Tall(engine) => engine.is_loaded((cx, cz)),
    }
}

impl LightEngine {
    pub fn new(min_y: i32, height: u32, has_skylight: bool) -> Result<Self, Error> {
        let height = i32::try_from(height).map_err(|_| Error::OutOfRange)?;
        if min_y % 16 != 0
            || height <= 0
            || height % 16 != 0
            || height / 16 + 2 > 64
            || min_y.checked_add(height).is_none()
        {
            return Err(Error::InvalidArgument);
        }
        Ok(Self {
            inner: EngineInner::Standard(owner::IncrementalLighting::from_chunks(
                min_y,
                height,
                has_skylight,
                [],
            )),
            edit_scratch: EditScratch::default(),
        })
    }

    /// `new` for tall custom dimensions: accepts up to 128 payload sections
    /// (130 including the two guard sections, e.g. `min_y = -512,
    /// height = 1536` for a 96-section world). Windows that still fit the
    /// `u64` cap run the standard engine, so the whole `u64` API surface keeps
    /// working on them; taller windows report edits and packet masks through
    /// [`Self::apply_edits_multi_word`] and [`Self::section_masks_multi_word`].
    pub fn new_tall(min_y: i32, height: u32, has_skylight: bool) -> Result<Self, Error> {
        let height = i32::try_from(height).map_err(|_| Error::OutOfRange)?;
        if min_y % 16 != 0
            || height <= 0
            || height % 16 != 0
            || height / 16 + 2 > owner::TALL_SECTION_LIMIT
            || min_y.checked_add(height).is_none()
        {
            return Err(Error::InvalidArgument);
        }
        let inner = if height / 16 + 2 <= 64 {
            EngineInner::Standard(owner::IncrementalLighting::from_chunks(
                min_y,
                height,
                has_skylight,
                [],
            ))
        } else {
            EngineInner::Tall(owner::TallLighting::from_chunks(
                min_y,
                height,
                has_skylight,
                [],
            ))
        };
        Ok(Self {
            inner,
            edit_scratch: EditScratch::default(),
        })
    }

    /// Number of sections per layer, including one guard section below and above.
    pub fn section_count(&self) -> usize {
        (self.window().1 / 16 + 2) as usize
    }

    pub fn cells_per_chunk(&self) -> usize {
        self.window().1 as usize * 256
    }

    /// Total heap bytes held across loaded lighting chunks (measurement
    /// only; delegation to the inner engine).
    pub fn heap_bytes(&self) -> usize {
        match &self.inner {
            EngineInner::Standard(engine) => engine.heap_bytes(),
            EngineInner::Tall(engine) => engine.heap_bytes(),
        }
    }

    /// Number of chunk columns currently held by the engine (measurement
    /// only; delegation to the inner engine).
    pub fn loaded_chunk_count(&self) -> usize {
        match &self.inner {
            EngineInner::Standard(engine) => engine.loaded_chunk_count(),
            EngineInner::Tall(engine) => engine.loaded_chunk_count(),
        }
    }

    fn window(&self) -> (i32, i32) {
        inner_window(&self.inner)
    }

    fn is_loaded(&self, cx: i32, cz: i32) -> bool {
        inner_is_loaded(&self.inner, cx, cz)
    }

    fn has_skylight(&self) -> bool {
        match &self.inner {
            EngineInner::Standard(engine) => engine.has_skylight(),
            EngineInner::Tall(engine) => engine.has_skylight(),
        }
    }

    fn sections_vec(&self, cx: i32, cz: i32, kind: LightKind) -> Vec<[u8; LIGHT_SECTION_BYTES]> {
        match &self.inner {
            EngineInner::Standard(engine) => engine.sections((cx, cz), kind),
            EngineInner::Tall(engine) => engine.sections((cx, cz), kind),
        }
    }

    fn check_chunk(cx: i32, cz: i32) -> Result<(), Error> {
        if cx.abs() < CHUNK_LIMIT && cz.abs() < CHUNK_LIMIT {
            Ok(())
        } else {
            Err(Error::OutOfRange)
        }
    }

    /// Replace one complete column. Cells are ordered y, z, x from the window's bottom.
    pub fn load_chunk(&mut self, cx: i32, cz: i32, cells: &[LightFact]) -> Result<(), Error> {
        Self::check_chunk(cx, cz)?;
        if cells.len() != self.cells_per_chunk() {
            return Err(Error::OutOfRange);
        }
        let mut blocks = vec![owner::LightBlock::default(); self.cells_per_chunk()];
        for (block, fact) in blocks.iter_mut().zip(cells) {
            *block = fact.block()?;
        }
        match &mut self.inner {
            EngineInner::Standard(engine) => engine.load_chunk_blocks(cx, cz, blocks),
            EngineInner::Tall(engine) => engine.load_chunk_blocks(cx, cz, blocks),
        }
        Ok(())
    }

    /// Unload one column and settle the surviving neighbors' border ring.
    /// Idempotent for coordinates the engine does not hold. Clears the reusable
    /// edit scratch's neighbor target list so no stale edge state survives an
    /// unload; the inner engine unlinks its face-table edges as it drops the
    /// chunk.
    pub fn unload_column(&mut self, cx: i32, cz: i32) {
        let removed = [(cx, cz)];
        match &mut self.inner {
            EngineInner::Standard(engine) => engine.remove_chunks(&removed),
            EngineInner::Tall(engine) => engine.remove_chunks(&removed),
        }
        self.edit_scratch.changes.clear();
        self.edit_scratch.targets.clear();
    }

    /// Validate a batch the way `edit_batch` requires: nonempty, each edit in
    /// the window and in a loaded column, each fact representable. Fills the
    /// reusable edit scratch instead of allocating fresh lists per call; the
    /// neighbor targets are sorted and deduplicated exactly like the `BTreeSet`
    /// they replace, so `edit_batch` observes identical input.
    fn prepare_edits(&mut self, edits: &[LightEdit]) -> Result<(), Error> {
        if edits.is_empty() {
            return Err(Error::InvalidArgument);
        }
        let (min_y, height) = inner_window(&self.inner);
        let inner = &self.inner;
        let scratch = &mut self.edit_scratch;
        scratch.changes.clear();
        scratch.targets.clear();
        scratch.changes.reserve(edits.len());
        for edit in edits {
            let position = owner::Position::new(edit.x, edit.y, edit.z);
            let (cx, cz) = (edit.x.div_euclid(16), edit.z.div_euclid(16));
            if !(min_y..min_y + height).contains(&edit.y) || !inner_is_loaded(inner, cx, cz) {
                return Err(Error::OutOfRange);
            }
            scratch.changes.push((position, edit.fact.block()?));
            for (dx, dz) in (-1..=1).flat_map(|dx| (-1..=1).map(move |dz| (dx, dz))) {
                if inner_is_loaded(inner, cx + dx, cz + dz) {
                    scratch.targets.push((cx + dx, cz + dz));
                }
            }
        }
        scratch.targets.sort_unstable();
        scratch.targets.dedup();
        Ok(())
    }

    /// Drop oversized edit scratch so one huge batch cannot pin memory for
    /// the engine's lifetime.
    fn release_edit_scratch(&mut self) {
        if self.edit_scratch.changes.capacity() > EDIT_SCRATCH_CAP
            || self.edit_scratch.targets.capacity() > EDIT_SCRATCH_CAP
        {
            self.edit_scratch = EditScratch::default();
        }
    }

    /// Apply one or more edits atomically and report each changed neighbor section.
    ///
    /// On a tall window (>62 payload sections, built with [`Self::new_tall`])
    /// the `u64` change masks of `LightUpdate` cannot represent every changed
    /// section, so this fails closed with `Error::OutOfRange`; use
    /// [`Self::apply_edits_multi_word`] there.
    pub fn apply_edits(&mut self, edits: &[LightEdit]) -> Result<LightUpdate, Error> {
        self.prepare_edits(edits)?;
        let update = match &mut self.inner {
            EngineInner::Standard(engine) => engine.edit_batch(
                self.edit_scratch.changes.iter().copied(),
                self.edit_scratch.targets.iter().copied(),
            ),
            EngineInner::Tall(_) => return Err(Error::OutOfRange),
        };
        self.release_edit_scratch();
        Ok(update)
    }

    /// `apply_edits` reporting `BitSet`-shaped multi-word masks. Works on both
    /// engine flavors: on <=62-payload-section windows each mask's word zero
    /// equals the `u64` mask `apply_edits` returns.
    pub fn apply_edits_multi_word(
        &mut self,
        edits: &[LightEdit],
    ) -> Result<LightUpdateMultiWord, Error> {
        self.prepare_edits(edits)?;
        let update = match &mut self.inner {
            EngineInner::Standard(engine) => engine
                .edit_batch(
                    self.edit_scratch.changes.iter().copied(),
                    self.edit_scratch.targets.iter().copied(),
                )
                .into(),
            EngineInner::Tall(engine) => engine
                .edit_batch(
                    self.edit_scratch.changes.iter().copied(),
                    self.edit_scratch.targets.iter().copied(),
                )
                .into(),
        };
        self.release_edit_scratch();
        Ok(update)
    }

    /// Copy a section nibble array. Index zero starts one section below the window.
    pub fn section(
        &self,
        cx: i32,
        cz: i32,
        kind: LightKind,
        index: usize,
    ) -> Result<[u8; LIGHT_SECTION_BYTES], Error> {
        if !self.is_loaded(cx, cz) || index >= self.section_count() {
            return Err(Error::OutOfRange);
        }
        Ok(match &self.inner {
            EngineInner::Standard(engine) => engine.section_packed((cx, cz), kind, index),
            EngineInner::Tall(engine) => engine.section_packed((cx, cz), kind, index),
        })
    }

    /// One column's light sections split into the four packet masks and the
    /// two array lists, with multi-word `BitSet.toLongArray`-shaped masks.
    /// Works on both engine flavors; `None` when the column was never loaded.
    /// On <=62-payload-section windows word zero of each mask equals the `u64`
    /// mask the same split would produce.
    pub fn section_masks_multi_word(&self, cx: i32, cz: i32) -> Option<LightMasksMultiWord> {
        if !self.is_loaded(cx, cz) {
            return None;
        }
        let (sky_mask, empty_sky_mask, sky_arrays) = if self.has_skylight() {
            split_light_sections(self.sections_vec(cx, cz, LightKind::Sky))
        } else {
            (Vec::new(), Vec::new(), Vec::new())
        };
        let (block_mask, empty_block_mask, block_arrays) =
            split_light_sections(self.sections_vec(cx, cz, LightKind::Block));
        Some(LightMasksMultiWord {
            sky_mask,
            block_mask,
            empty_sky_mask,
            empty_block_mask,
            sky_arrays,
            block_arrays,
        })
    }
}
