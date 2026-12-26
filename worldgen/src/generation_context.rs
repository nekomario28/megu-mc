// generation_context.rs — the local generation context: one mutable borrow of
// Gen plus the write-through overrides and caches the placement evaluators see.
// It owns no datapack types; common feature and template tick reservations
// live here without importing higher-level tree or template implementations.

use crate::block_registry::{breg, BReg, HeightmapKind};
use crate::worldgen::{CoordMap, DimId, Gen};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
#[allow(unused_imports)]
pub use crate::generation_payload::{ContainerKind, GenerationPayload};

/// Staged container contents, named at this layer so its callers need no new module edge.
pub type StagedPayloads =
    Vec<((i32, i32, i32), crate::generation_payload::GenerationPayload)>;

type PopulationOrder<'a> = (&'a HashMap<(i32, i32), usize>, usize);
pub type PrefScratch = (Vec<u8>, Vec<Option<std::sync::Arc<[u32; 4096]>>>);
#[cfg(any(test, feature = "test-support"))]
type TestBlockWrites = Vec<((i32, i32, i32), u32)>;

/// FEAT_PROFILE diagnostic: time spent in feature-side terrain reads.
pub static READ_NS: AtomicU64 = AtomicU64::new(0);
pub static READ_N: AtomicU64 = AtomicU64::new(0);
/// FEAT_PROFILE: WG-heightmap work. `HM_SCAN_N` counts computed columns (memo misses),
/// `HM_SCAN_CELLS` the `terrain_cell` evaluations those scans walked through. Measured
/// 2026-10-27: 43,048 scans / 141,530 cells over 25 populated chunks.
pub static HM_SCAN_N: AtomicU64 = AtomicU64::new(0);
pub static HM_SCAN_CELLS: AtomicU64 = AtomicU64::new(0);

/// The native LeavesBlock.updateShape scheduling contract used by both
/// tree finalization and the bounded solid-template edge visitor. It reserves
/// a tick rather than immediately changing leaf distance. Keep the existing
/// native tree-edge ordering/deduplication tests as the regression oracle.
/// Shared at the generation-context layer to avoid a template -> tree dependency.
pub fn schedule_leaf_edge_state(
    ctx: &mut FC<'_>,
    reg: &BReg,
    cell: (i32, i32, i32),
    st: u32,
    neighbor: u32,
) {
    let name = reg.name_of(st);
    if !name.ends_with("_leaves") {
        return;
    }
    let Some(distance) = reg
        .get_prop(st, "distance")
        .and_then(|v| v.parse::<u8>().ok())
    else {
        return;
    };
    let next = reg.distance_from_log(neighbor).unwrap_or(7) + 1;
    if next != 1 || distance != 1 {
        ctx.g
            .schedule_generated_leaf(cell, reg.state_of(name, None));
    }
}


// ---------- generation context ----------

/// The block-light field of one chunk-promotion pass: cell -> 1..=15, with every other cell 0.
/// Built once by [`FC::begin_promotion_pass`] from the state as of the boundary and reused for
/// every mark of that chunk (see there for why the pass must not relight).
pub struct PromoLight {
    block: HashMap<(i32, i32, i32), u8>,
}

// ---------- flat chunk-window write buffer ----------

/// The marker a dense section cell carries before its first write. No real
/// block state is `u32::MAX`; a write that literally arrives with it is routed
/// to the overflow so the sentinel keeps a single meaning.
const WR_EMPTY: u32 = u32::MAX;
/// A half-open vertical interval with section-aware coordinate conversion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VerticalBand {
    min_y: i32,
    height: u32,
}

impl VerticalBand {
    pub const fn max_y_exclusive(self) -> i32 {
        self.min_y + self.height as i32
    }

    pub const fn contains_y(self, y: i32) -> bool {
        y >= self.min_y && y < self.max_y_exclusive()
    }

    pub const fn y_offset(self, y: i32) -> Option<usize> {
        if self.contains_y(y) {
            Some((y - self.min_y) as usize)
        } else {
            None
        }
    }

    pub const fn section_index(y: i32) -> i32 {
        y.div_euclid(16)
    }
}

// These names make the distinct dimension bounds explicit even where their
// numeric ranges happen to agree. Noise generation and block storage have
// different Nether heights in the pinned 1.21.1 data.
const OVERWORLD_BUILD_BOUNDS: VerticalBand = VerticalBand {
    min_y: -64,
    height: 384,
};
const NETHER_NOISE_BOUNDS: VerticalBand = VerticalBand {
    min_y: 0,
    height: 128,
};
const NETHER_STORAGE_BOUNDS: VerticalBand = VerticalBand {
    min_y: 0,
    height: 256,
};
const END_BUILD_BOUNDS: VerticalBand = VerticalBand {
    min_y: 0,
    height: 256,
};

// Compile-time drift guard: the Nether noise window must stay inside the
// storage window `dimension_build_bounds` exposes for chunk writes.
const _: () = assert!(
    NETHER_NOISE_BOUNDS.max_y_exclusive() <= NETHER_STORAGE_BOUNDS.max_y_exclusive(),
    "Nether noise bounds must fit inside Nether storage bounds"
);

/// The storage/build window for one dimension. The Nether's noise generator
/// stops at y=128, but its `dimension_type` storage window is 256 high; custom
/// dimensions use the installed `dimension_type` window worldgen published.
#[inline]
pub fn dimension_build_bounds(dim: DimId) -> VerticalBand {
    match dim {
        DimId::Overworld => OVERWORLD_BUILD_BOUNDS,
        DimId::Nether => NETHER_STORAGE_BOUNDS,
        DimId::End => END_BUILD_BOUNDS,
        _ => VerticalBand {
            min_y: crate::worldgen::min_y_dim(dim),
            height: crate::worldgen::height_dim(dim).max(0) as u32,
        },
    }
}

/// Dense writes cover the union of 1.21.1 generator build windows. Writes
/// outside it land in overflow, preserving tall custom-dimension behavior.
const WR_Y_SECTIONS: usize = (OVERWORLD_BUILD_BOUNDS.height / 16) as usize;
/// 3x3 chunks times the `y` sections: the full dense index space.
const WR_SECTIONS: usize = 9 * WR_Y_SECTIONS;

/// The block-state write buffer behind [`FC::wr`].
///
/// Feature population writes almost every cell inside the 3x3 chunk window
/// `feature_write_allowed` enforces (the `pop_active` chunk plus its eight
/// neighbours), and `y` stays inside a few dozen 16-block sections. A
/// `HashMap` pays a SipHash plus a probe for each of the ~60k writes a
/// 9-chunk pass makes; this map resolves an in-window `(x, y, z)` to one flat
/// array index instead: 9 chunks x 24 sections of 4096 cells, each section a
/// boxed array allocated only once a write touches it, so untouched `y`
/// bands cost eight bytes and hot ore/cave/tree sections do O(1) indexed
/// reads and writes with zero hashing.
///
/// Coordinates outside the window, outside `[-64, 320)` on `y`, or any write
/// before the window anchored fall back to `overflow`, so every key a
/// `HashMap` would hold is held here with the same observable behaviour:
/// `get`, `contains_key`, `len`, `iter` and `PartialEq` agree on the key
/// *set*, which is all any consumer may rely on - the previous map's
/// iteration order was hasher-random per process, so no reader can depend on
/// order, only on membership.
///
/// `order` stores every live key once, in first-write order. Iteration must
/// hand out `(&key, &value)` pairs (callers pattern-match `(&pos, &st)`) and
/// the dense cells store no keys, so the vector is the key store; the value
/// half is still one indexed read. `touched` records which sections were
/// allocated so `clear` and sweeps visit only those.
///
/// `view` is a lazily materialised `HashMap` kept for the callers that pass
/// `&wr` to helpers typed `&HashMap` (the test digests) or coerce `&mut wr`
/// through `DerefMut`. Once materialised it becomes the authoritative store -
/// `view.get().is_some()` means `view` holds every entry - so all operations
/// delegate to it until `clear`/consumption. Materialisation is O(n) and only
/// ever happens on the compatibility paths; the hot write path never builds
/// it.
#[derive(Clone)]
pub struct FlatChunkWriteMap {
    /// Chunk coords of the 3x3 window centre: `pop_active` when the pass is
    /// running, otherwise the first write's chunk. `None` routes everything
    /// to the overflow.
    anchor: Option<(i32, i32)>,
    /// `sections[chunk * WR_Y_SECTIONS + section_y]`; a touched section is a
    /// 4096-cell array with `WR_EMPTY` meaning "no write".
    sections: [Option<Box<[u32; 4096]>>; WR_SECTIONS],
    /// Section indices allocated so far, so `clear` visits only real work.
    touched: Vec<u16>,
    /// Every live key exactly once, in first-write order: the `&key` store
    /// `iter`/`keys`/`into_iter` draw from.
    order: Vec<(i32, i32, i32)>,
    /// Keys the window cannot hold (out-of-window, out-of-`y`, sentinel
    /// writes). A key lives in exactly one of the two stores.
    overflow: HashMap<(i32, i32, i32), u32>,
    /// Live key count across both stores (only authoritative while `view` is
    /// absent).
    len: usize,
    /// Materialised compatibility view; when present it is the map.
    view: std::sync::OnceLock<HashMap<(i32, i32, i32), u32>>,
}

/// The dense slot of a coordinate: `(section_index, cell_index)`, or `None`
/// when the coordinate does not fit the anchored 3x3 x 24-section window.
impl FlatChunkWriteMap {
    #[inline]
    fn slot(&self, x: i32, y: i32, z: i32) -> Option<(usize, usize)> {
        let (ax, az) = self.anchor?;
        // The Overworld window is the union of every vanilla build window, so
        // it is the dense array's cover; taller custom dimensions use overflow.
        let dense_y_bounds = dimension_build_bounds(DimId::Overworld);
        let y_offset = dense_y_bounds.y_offset(y)?;
        let (dx, dz) = ((x >> 4) - ax, (z >> 4) - az);
        if !(-1..=1).contains(&dx) || !(-1..=1).contains(&dz) {
            return None;
        }
        let chunk = (dx + 1) as usize + (dz + 1) as usize * 3;
        let section = chunk * WR_Y_SECTIONS
            + (VerticalBand::section_index(y)
                - VerticalBand::section_index(dense_y_bounds.min_y)) as usize;
        let cell = ((y_offset & 15) << 8) | (((z & 15) as usize) << 4) | (x & 15) as usize;
        Some((section, cell))
    }

    /// The dense key as `(x, y, z)` of a live cell: identical content to a
    /// `HashMap`, produced once for the compatibility view.
    fn full_map(&self) -> HashMap<(i32, i32, i32), u32> {
        self.iter().map(|(&k, &v)| (k, v)).collect()
    }

    pub fn new() -> Self {
        Self::default()
    }

    /// Centre the dense window on chunk `(cx, cz)` if no anchor was set yet.
    /// `FC::new` calls this with `pop_active` so the whole writable halo lands
    /// in the flat arrays instead of whichever chunk the first write happened
    /// to touch.
    pub fn anchor_window(&mut self, cx: i32, cz: i32) {
        if self.anchor.is_none() {
            self.anchor = Some((cx, cz));
        }
    }

    /// Invoke `f((cx, cz), pairs)` once per touched chunk with packed
    /// `(((y - gen_min_y) << 8) | ((z & 15) << 4) | (x & 15), state)` pairs for
    /// all writes within `[min_y, top)`. Groups dense 3x3 window writes in a
    /// single pass into reusable thread-local chunk buffers so callers do one
    /// bucket lookup and one lock acquisition per chunk.
    pub fn for_each_chunk_packed(
        &self,
        min_y: i32,
        top: i32,
        gen_min_y: i32,
        mut f: impl FnMut((i32, i32), &[(u32, u32)]),
    ) {
        type OverflowChunkBuf = ((i32, i32), Vec<(u32, u32)>);
        thread_local! {
            static CHUNK_BUFS: std::cell::RefCell<[Vec<(u32, u32)>; 9]> =
                std::cell::RefCell::new(std::array::from_fn(|_| Vec::new()));
            static OVERFLOW_BUFS: std::cell::RefCell<Vec<OverflowChunkBuf>> =
                const { std::cell::RefCell::new(Vec::new()) };
        }
        if self.view.get().is_none() {
            if let Some((ax, az)) = self.anchor {
                let dense_y_bounds = dimension_build_bounds(DimId::Overworld);
                let base_sy = VerticalBand::section_index(dense_y_bounds.min_y);
                let dense_min_y = dense_y_bounds.min_y;
                let dense_top = dense_min_y + dense_y_bounds.height as i32;
                CHUNK_BUFS.with(|cell| {
                    let mut bufs = cell.borrow_mut();
                    for b in bufs.iter_mut() {
                        b.clear();
                    }
                    for &(x, y, z) in &self.order {
                        if y < min_y || y >= top {
                            continue;
                        }
                        if y >= dense_min_y && y < dense_top {
                            let dx = (x >> 4) - ax;
                            let dz = (z >> 4) - az;
                            if (-1..=1).contains(&dx) && (-1..=1).contains(&dz) {
                                let chunk = (dx + 1) as usize + (dz + 1) as usize * 3;
                                let si = chunk * WR_Y_SECTIONS
                                    + (VerticalBand::section_index(y) - base_sy) as usize;
                                if let Some(sec) = &self.sections[si] {
                                    let cell_idx = (((y - dense_min_y) as usize & 15) << 8)
                                        | (((z & 15) as usize) << 4)
                                        | (x & 15) as usize;
                                    let st = sec[cell_idx];
                                    if st != WR_EMPTY {
                                        let k = ((y - gen_min_y) as u32) << 8
                                            | (((z & 15) as u32) << 4)
                                            | (x & 15) as u32;
                                        bufs[chunk].push((k, st));
                                    }
                                }
                            }
                        }
                    }
                    for chunk in 0..9usize {
                        if !bufs[chunk].is_empty() {
                            let dx = (chunk % 3) as i32 - 1;
                            let dz = (chunk / 3) as i32 - 1;
                            f((ax + dx, az + dz), &bufs[chunk]);
                        }
                    }
                });
                if !self.overflow.is_empty() {
                    OVERFLOW_BUFS.with(|cell| {
                        let mut ov = cell.borrow_mut();
                        ov.clear();
                        for (&(x, y, z), &st) in &self.overflow {
                            if y < min_y || y >= top {
                                continue;
                            }
                            let ck = (x >> 4, z >> 4);
                            let k = ((y - gen_min_y) as u32) << 8
                                | (((z & 15) as u32) << 4)
                                | (x & 15) as u32;
                            if let Some((_, list)) = ov.iter_mut().find(|(c, _)| *c == ck) {
                                list.push((k, st));
                            } else {
                                ov.push((ck, vec![(k, st)]));
                            }
                        }
                        for (ck, list) in ov.iter() {
                            f(*ck, list);
                        }
                    });
                }
                return;
            }
        }
        OVERFLOW_BUFS.with(|cell| {
            let mut ov = cell.borrow_mut();
            ov.clear();
            for (&(x, y, z), &st) in self.iter() {
                if y < min_y || y >= top {
                    continue;
                }
                let ck = (x >> 4, z >> 4);
                let k = ((y - gen_min_y) as u32) << 8
                    | (((z & 15) as u32) << 4)
                    | (x & 15) as u32;
                if let Some((_, list)) = ov.iter_mut().find(|(c, _)| *c == ck) {
                    list.push((k, st));
                } else {
                    ov.push((ck, vec![(k, st)]));
                }
            }
            for (ck, list) in ov.iter() {
                f(*ck, list);
            }
        });
    }

    #[inline]
    pub fn get(&self, k: &(i32, i32, i32)) -> Option<&u32> {
        if let Some(view) = self.view.get() {
            return view.get(k);
        }
        if let Some((si, cell)) = self.slot(k.0, k.1, k.2) {
            if let Some(sec) = &self.sections[si] {
                let v = &sec[cell];
                if *v != WR_EMPTY {
                    return Some(v);
                }
            }
        }
        if self.overflow.is_empty() {
            return None;
        }
        self.overflow.get(k)
    }

    #[inline]
    pub fn contains_key(&self, k: &(i32, i32, i32)) -> bool {
        if let Some(view) = self.view.get() {
            return view.contains_key(k);
        }
        if let Some((si, cell)) = self.slot(k.0, k.1, k.2) {
            if self.sections[si]
                .as_ref()
                .is_some_and(|s| s[cell] != WR_EMPTY)
            {
                return true;
            }
        }
        !self.overflow.is_empty() && self.overflow.contains_key(k)
    }

    pub fn insert(&mut self, k: (i32, i32, i32), st: u32) -> Option<u32> {
        if let Some(view) = self.view.get_mut() {
            return view.insert(k, st);
        }
        let (x, y, z) = k;
        if self.anchor.is_none() {
            self.anchor = Some((x >> 4, z >> 4));
        }
        let slot = self.slot(x, y, z);
        match (slot, st == WR_EMPTY) {
            (Some((si, cell)), false) => {
                if self.sections[si].is_none() {
                    self.sections[si] = Some(Box::new([WR_EMPTY; 4096]));
                    self.touched.push(si as u16);
                }
                let sec = self.sections[si].as_mut().unwrap();
                let old = std::mem::replace(&mut sec[cell], st);
                if old != WR_EMPTY {
                    return Some(old);
                }
                // Fresh dense cell, but the key may already live in the
                // overflow (an earlier `WR_EMPTY`-valued write): reuse that
                // occupancy so each key lives in exactly one store. The
                // empty check keeps the usual no-overflow case off the
                // hashing path entirely.
                if !self.overflow.is_empty() {
                    if let Some(old) = self.overflow.remove(&k) {
                        return Some(old);
                    }
                }
                self.order.push(k);
                self.len += 1;
                None
            }
            _ => {
                // Out-of-window, out-of-`y`, or a literal `WR_EMPTY` state:
                // the key lives in the overflow. Any earlier dense slot is
                // cleared so a later `get` reaches the overflow entry.
                let mut prev = None;
                if let Some((si, cell)) = slot {
                    if let Some(sec) = &mut self.sections[si] {
                        if sec[cell] != WR_EMPTY {
                            prev = Some(std::mem::replace(&mut sec[cell], WR_EMPTY));
                        }
                    }
                }
                if let Some(old) = self.overflow.insert(k, st) {
                    prev = Some(old);
                }
                if prev.is_none() {
                    self.order.push(k);
                    self.len += 1;
                }
                prev
            }
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn remove(&mut self, k: &(i32, i32, i32)) -> Option<u32> {
        if let Some(view) = self.view.get_mut() {
            return view.remove(k);
        }
        let mut out = None;
        if let Some((si, cell)) = self.slot(k.0, k.1, k.2) {
            if let Some(sec) = &mut self.sections[si] {
                if sec[cell] != WR_EMPTY {
                    out = Some(std::mem::replace(&mut sec[cell], WR_EMPTY));
                }
            }
        }
        if let Some(v) = self.overflow.remove(k) {
            out = Some(v);
        }
        if out.is_some() {
            self.len -= 1;
            if let Some(p) = self.order.iter().position(|e| e == k) {
                self.order.swap_remove(p);
            }
        }
        out
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn clear(&mut self) {
        if let Some(view) = self.view.get_mut() {
            view.clear();
            return;
        }
        for si in self.touched.drain(..) {
            self.sections[si as usize] = None;
        }
        self.overflow.clear();
        self.order.clear();
        self.len = 0;
    }

    pub fn len(&self) -> usize {
        match self.view.get() {
            Some(view) => view.len(),
            None => self.len,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Upper bound on `y` of any write in this map targeting chunk `(cx, cz)` in O(24).
    pub fn chunk_max_y(&self, cx: i32, cz: i32, min_y: i32) -> i32 {
        if let Some(view) = self.view.get() {
            let mut max_y = min_y - 1;
            for &(wx, wy, wz) in view.keys() {
                if (wx >> 4) == cx && (wz >> 4) == cz && wy > max_y {
                    max_y = wy;
                }
            }
            return max_y;
        }
        let mut max_y = min_y - 1;
        if let Some((ax, az)) = self.anchor {
            let dx = cx - ax;
            let dz = cz - az;
            if (-1..=1).contains(&dx) && (-1..=1).contains(&dz) {
                let dense_y_bounds = dimension_build_bounds(DimId::Overworld);
                let chunk = (dx + 1) as usize + (dz + 1) as usize * 3;
                let base = chunk * WR_Y_SECTIONS;
                for si in (0..WR_Y_SECTIONS).rev() {
                    if self.sections[base + si].is_some() {
                        max_y = dense_y_bounds.min_y + (si as i32) * 16 + 15;
                        break;
                    }
                }
            }
        }
        for &(wx, wy, wz) in self.overflow.keys() {
            if (wx >> 4) == cx && (wz >> 4) == cz && wy > max_y {
                max_y = wy;
            }
        }
        max_y
    }

    /// Per-column upper bound on `y` of writes in this map targeting chunk `(cx, cz)`.
    /// Returns `None` in O(24) when the chunk has no writes at all.
    pub fn chunk_col_max_y(&self, cx: i32, cz: i32, min_y: i32) -> Option<[i32; 256]> {
        if self.chunk_max_y(cx, cz, min_y) < min_y {
            return None;
        }
        let mut tops = [min_y - 1; 256];
        if let Some(view) = self.view.get() {
            for &(wx, wy, wz) in view.keys() {
                if (wx >> 4) == cx && (wz >> 4) == cz {
                    let idx = (((wz & 15) << 4) | (wx & 15)) as usize;
                    if wy > tops[idx] {
                        tops[idx] = wy;
                    }
                }
            }
        } else {
            for &(wx, wy, wz) in &self.order {
                if (wx >> 4) == cx && (wz >> 4) == cz {
                    let idx = (((wz & 15) << 4) | (wx & 15)) as usize;
                    if wy > tops[idx] {
                        tops[idx] = wy;
                    }
                }
            }
        }
        Some(tops)
    }

    pub fn iter(&self) -> WrIter<'_> {
        match self.view.get() {
            Some(view) => WrIter::Map(view.iter()),
            None => WrIter::Keys {
                keys: self.order.iter(),
                map: self,
            },
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn keys(&self) -> impl Iterator<Item = &(i32, i32, i32)> + '_ {
        self.iter().map(|(k, _)| k)
    }

    #[cfg(all(any(test, feature = "test-support"), megu_vanilla_data))]
    pub fn values(&self) -> impl Iterator<Item = &u32> + '_ {
        self.iter().map(|(_, v)| v)
    }
}

/// `FlatChunkWriteMap::iter`: the materialised view when it exists, else the
/// `order` vector filtered through the live stores (a `remove`d or moved key
/// is skipped by the `get` miss).
pub enum WrIter<'a> {
    Map(std::collections::hash_map::Iter<'a, (i32, i32, i32), u32>),
    Keys {
        keys: std::slice::Iter<'a, (i32, i32, i32)>,
        map: &'a FlatChunkWriteMap,
    },
}

impl<'a> Iterator for WrIter<'a> {
    type Item = (&'a (i32, i32, i32), &'a u32);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            WrIter::Map(it) => it.next(),
            WrIter::Keys { keys, map } => loop {
                let k = keys.next()?;
                if let Some(v) = map.get(k) {
                    return Some((k, v));
                }
            },
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            WrIter::Map(it) => it.size_hint(),
            WrIter::Keys { keys, .. } => (keys.len(), Some(keys.len())),
        }
    }
}

impl<'a> IntoIterator for &'a FlatChunkWriteMap {
    type Item = (&'a (i32, i32, i32), &'a u32);
    type IntoIter = WrIter<'a>;
    fn into_iter(self) -> WrIter<'a> {
        self.iter()
    }
}

impl IntoIterator for FlatChunkWriteMap {
    type Item = ((i32, i32, i32), u32);
    type IntoIter = std::vec::IntoIter<((i32, i32, i32), u32)>;
    fn into_iter(mut self) -> Self::IntoIter {
        let out: Vec<((i32, i32, i32), u32)> = match self.view.take() {
            Some(view) => view.into_iter().collect(),
            None => self
                .order
                .iter()
                .filter_map(|k| self.get(k).map(|v| (*k, *v)))
                .collect(),
        };
        out.into_iter()
    }
}

impl std::iter::FromIterator<((i32, i32, i32), u32)> for FlatChunkWriteMap {
    fn from_iter<I: IntoIterator<Item = ((i32, i32, i32), u32)>>(iter: I) -> Self {
        let mut m = Self::new();
        for (k, v) in iter {
            m.insert(k, v);
        }
        m
    }
}

impl Default for FlatChunkWriteMap {
    fn default() -> Self {
        Self {
            anchor: None,
            sections: std::array::from_fn(|_| None),
            touched: Vec::new(),
            order: Vec::new(),
            overflow: HashMap::new(),
            len: 0,
            view: std::sync::OnceLock::new(),
        }
    }
}

impl PartialEq for FlatChunkWriteMap {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().all(|(k, v)| other.get(k) == Some(v))
    }
}

impl std::fmt::Debug for FlatChunkWriteMap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

/// `&wr` where a `&HashMap` is required (the test digest helpers) and `&mut wr`
/// for `mem::take`-style derefs both coerce to the lazily built full map. The
/// view is only materialised on these paths and stays authoritative once built.
impl std::ops::Deref for FlatChunkWriteMap {
    type Target = HashMap<(i32, i32, i32), u32>;
    fn deref(&self) -> &Self::Target {
        self.view.get_or_init(|| self.full_map())
    }
}

impl std::ops::DerefMut for FlatChunkWriteMap {
    fn deref_mut(&mut self) -> &mut Self::Target {
        if self.view.get().is_none() {
            let full = self.full_map();
            let _ = self.view.set(full);
        }
        self.view.get_mut().unwrap()
    }
}

impl crate::worldgen::ChunkPackedWrites for FlatChunkWriteMap {
    fn for_each_chunk_packed(
        &self,
        min_y: i32,
        top: i32,
        gen_min_y: i32,
        f: impl FnMut((i32, i32), &[(u32, u32)]),
    ) {
        FlatChunkWriteMap::for_each_chunk_packed(self, min_y, top, gen_min_y, f);
    }
}

/// Packed `(x, y, z)` key for the [`FC`] read-through cache (`fc.rc`), or `None` for a
/// position outside the range the three fields cover.
///
/// The cache is probed for every block a feature reads, and a `(i32, i32, i32)` key makes
/// the hasher fold three words per probe and the entry carry twelve bytes; one `u64` makes
/// it one word. The fields are exact over every coordinate the game can ask about:
/// Minecraft's world border is `±30,000,000` (26 signed bits, kept as `±2^25` here) and the
/// build window is `-2048..2047` in `y` (12 bits), for `26 + 26 + 12 = 64`. A position
/// outside that range is *not* cached, which changes no answer: the cache is a pure
/// speed-up, so the read simply computes again.
#[inline]
fn rc_key(x: i32, y: i32, z: i32) -> Option<u64> {
    const LIMIT: i64 = 1 << 25;
    let yi = i64::from(y) + 2048;
    if !(-LIMIT..LIMIT).contains(&i64::from(x))
        || !(-LIMIT..LIMIT).contains(&i64::from(z))
        || !(0..4096).contains(&yi)
    {
        return None;
    }
    Some(
        (i64::from(x) + LIMIT) as u64
            | (((i64::from(z) + LIMIT) as u64) << 26)
            | ((yi as u64) << 52),
    )
}

pub struct FC<'a> {
    pub g: &'a mut Gen,
    /// A3-a wave workers borrow the owner read-only for the state a feature placement reads
    /// across chunks (`feat_c`, `carve_c`, the feature heightmap and the built columns). The
    /// serial path has no owner. Every fallback here is read-only: a worker never mutates the
    /// owner, it only commits its own results when the wave ends.
    owner: Option<&'a crate::worldgen::PopReadView>,
    /// Pinned 3x3-chunk read-only references into `owner.feat_c` and `owner.feat_hm`,
    /// held for the duration of `populate_worker` (zero per-cell locking or outer
    /// HashMap lookup; disjoint from concurrent commits by the DAG spacing invariant).
    feat_snap: [Option<&'a CoordMap<u32, u32>>; 9],
    feat_hm_snap: [Option<&'a [i32; 512]>; 9],
    /// Population indices before wave scheduling reorders independent chunks.
    worker_order: Option<PopulationOrder<'a>>,
    /// The feature-write layer: a dense 3x3-chunk window (see
    /// [`FlatChunkWriteMap`]) instead of a plain `HashMap`. `get`/`insert` on
    /// in-window cells are O(1) array accesses; out-of-window cells fall back
    /// to the embedded overflow, so the observable key set is unchanged.
    pub wr: FlatChunkWriteMap,
    /// `ChunkAccess.postProcessing` as it stands after this chunk's own generation:
    /// the write positions `StructurePiece.placeBlock` marked, in mark order. They
    /// are consumed at the end of this chunk's `populate` (see
    /// `feature::populate`), and the ones that belong to *other* chunks are handed
    /// to `Gen` for those chunks' own promotion.
    ///
    /// Two mark sources file here, and they are the two 1.21.1 has for a
    /// `WorldGenRegion` write: `StructurePiece.placeBlock` for
    /// `SHAPE_CHECK_BLOCKS` (`BReg::needs_postprocess_shape`, called by the piece
    /// writer) and `WorldGenRegion.setBlock`'s own `hasPostProcess` gate
    /// (`BReg::has_post_process`, filed by [`FC::set`]). The sets are disjoint.
    pub shape_marks: Vec<(i32, i32, i32)>,
    rc: CoordMap<u64, u32>, // terrain read-through cache (`rc_key`)
    /// Frozen pre-CARVERS `*_WG` heightmaps, memoized per column. Feature writes
    /// do not invalidate this terrain-only view. Live (non-WG) variants are never
    /// cached: they follow carver and feature writes.
    hmwg: CoordMap<(i32, i32, HeightmapKind), i32>,

    /// Generated entity and block-entity data, not a live store. The runtime
    /// handoff routes each payload to its owner after releasing the generator.
    /// Durable source claims suppress replay when block caches are recomputed.
    pub payloads: Vec<((i32, i32, i32), crate::generation_payload::GenerationPayload)>,

    cc: Option<(i32, i32, std::sync::Arc<crate::worldgen::ChunkCols>)>,
    /// Flat 3x3-chunk section cache for prefetched base terrain (`terr_c`), anchored on
    /// `pop_active` so in-window `FC::get` reads skip both `rc` and `terr_c` HashMaps.
    pref_anchor: Option<(i32, i32)>,
    pref_min_y: i32,
    pref_secs_y: usize,
    /// `0` = unprobed, `1` = present in `pref_secs`, `2` = absent.
    pref_state: Vec<u8>,
    pref_secs: Vec<Option<std::sync::Arc<[u32; 4096]>>>,
    /// The block-light field of the chunk-promotion pass that is running, or `None`
    /// outside one (the sky term is computed per query from the column). Sampled once per promoted chunk, before the pass rewrites
    /// anything, because `postProcessGeneration` writes with
    /// `UPDATE_INVISIBLE | UPDATE_KNOWN_SHAPE` (`20`) and does not relight the chunk.
    promo_light: Option<PromoLight>,
    /// Live `PopReadView` holding `feat_c` during owner-side `commit_populate` so
    /// promotion reads directly from `view` without duplicating every write into `g.feat_c`.
    commit_view: Option<&'a crate::worldgen::PopReadView>,
    /// Pinned 3x3 chunk bucket locks from `commit_view` anchored on `pref_anchor`,
    /// avoiding per-cell shard RwLock + outer HashMap + Arc::clone during promotion.
    commit_feat_locks: [Option<crate::worldgen::PopFeatBucketLock>; 9],
    commit_feat_locks_valid: bool,
    /// Pinned 3x3 `g.feat_c` buckets for the serial path, anchored on `pref_anchor`, and
    /// the [`Gen::feat_c_gen`] they were taken at. `None` for the generation means the
    /// next in-window read re-pins; see [`FC::feature_override`].
    feat_pin: [Option<std::sync::Arc<CoordMap<u32, u32>>>; 9],
    feat_pin_gen: Option<u64>,
    br: Option<&'static BReg>,
    write_trace_any: bool,
    prof: bool,
    #[cfg(any(test, feature = "test-support"))]
    pub test_no_terrain: bool,
    #[cfg(any(test, feature = "test-support"))]
    pub test_default_air: bool,
    #[cfg(any(test, feature = "test-support"))]
    pub test_biome_leaf: Option<u16>,
    #[cfg(any(test, feature = "test-support"))]
    pub test_block_light: u8,
    #[cfg(any(test, feature = "test-support"))]
    pub test_writes: Option<TestBlockWrites>,
}
impl<'a> FC<'a> {
    pub fn new(g: &'a mut Gen) -> Self {
        let mut ctx = Self::new_with_wr(g, FlatChunkWriteMap::new());
        if let Some((ax, az)) = ctx.pref_anchor {
            ctx.wr.anchor_window(ax, az);
        }
        ctx
    }

    fn new_with_wr(g: &'a mut Gen, wr: FlatChunkWriteMap) -> Self {
        // The 3x3 window `feature_write_allowed` enforces is centred on the
        // chunk being populated; anchoring the write buffer on it puts every
        // legal write on the flat path. Outside a FEATURES pass (tests, dump
        // helpers) the buffer anchors lazily on its first write.
        let anchor = g.pop_active;
        let pref_min_y = g.world_min_y;
        let pref_secs_y = ((g.world_height + 15) / 16).max(1) as usize;
        FC {
            g,
            owner: None,
            feat_snap: [None; 9],
            feat_hm_snap: [None; 9],
            worker_order: None,
            wr,
            shape_marks: Vec::new(),
            rc: CoordMap::default(),
            hmwg: CoordMap::default(),
            payloads: Vec::new(),
            cc: None,
            pref_anchor: anchor,
            pref_min_y,
            pref_secs_y,
            pref_state: Vec::new(),
            pref_secs: Vec::new(),
            promo_light: None,
            commit_view: None,
            commit_feat_locks: std::array::from_fn(|_| None),
            commit_feat_locks_valid: false,
            feat_pin: std::array::from_fn(|_| None),
            feat_pin_gen: None,
            br: breg(),
            write_trace_any: crate::trace_env::env_str!("FEATURE_CELL_TRACE").is_some()
                || crate::trace_env::env_str!("FEATURE_WRITE_TRACE").is_some(),
            prof: crate::trace_env::env_flag!("FEAT_PROFILE"),
            #[cfg(any(test, feature = "test-support"))]
            test_no_terrain: false,
            #[cfg(any(test, feature = "test-support"))]
            test_default_air: false,
            #[cfg(any(test, feature = "test-support"))]
            test_biome_leaf: None,
            #[cfg(any(test, feature = "test-support"))]
            test_block_light: 0,
            #[cfg(any(test, feature = "test-support"))]
            test_writes: None,
        }
    }

    /// A wave worker's context: its own scratch generator for writes, the owner's
    /// concurrent `PopReadView` for read-only cross-chunk state, and pinned 3x3
    /// references to `feat_c` and `feat_hm` for lock-free in-window reads.
    pub fn new_worker(
        g: &'a mut Gen,
        owner: &'a crate::worldgen::PopReadView,
        feat_snap: [Option<&'a CoordMap<u32, u32>>; 9],
        feat_hm_snap: [Option<&'a [i32; 512]>; 9],
        order: &'a HashMap<(i32, i32), usize>,
        index: usize,
    ) -> Self {
        let mut ctx = FC::new(g);
        ctx.owner = Some(owner);
        ctx.feat_snap = feat_snap;
        ctx.feat_hm_snap = feat_hm_snap;
        ctx.worker_order = Some((order, index));
        ctx
    }

    /// The owner-side continuation of a wave worker: the worker's writes are installed on the
    /// owner and the same promotion boundary as the serial arm runs here, in population order.
    pub fn new_commit(
        g: &'a mut Gen,
        commit_view: &'a crate::worldgen::PopReadView,
        wr: FlatChunkWriteMap,
        shape_marks: Vec<(i32, i32, i32)>,
        payloads: Vec<((i32, i32, i32), crate::generation_payload::GenerationPayload)>,
        pref_state: Vec<u8>,
        pref_secs: Vec<Option<std::sync::Arc<[u32; 4096]>>>,
    ) -> Self {
        let mut ctx = FC::new_with_wr(g, wr);
        ctx.commit_view = Some(commit_view);
        ctx.shape_marks = shape_marks;
        ctx.payloads = payloads;
        ctx.pref_state = pref_state;
        ctx.pref_secs = pref_secs;
        ctx
    }

    pub fn take_pref_scratch(&mut self) -> PrefScratch {
        self.pref_state.fill(0);
        self.pref_secs.fill(None);
        (
            std::mem::take(&mut self.pref_state),
            std::mem::take(&mut self.pref_secs),
        )
    }

    /// `feature_override` through the worker's own layer first, then the owner's. A worker's
    /// own `feat_c` is empty (it never calls `feat_write`), so in practice this is the owner's
    /// carve + earlier-chunk feature writes.
    fn feature_override(&mut self, x: i32, y: i32, z: i32) -> Option<u32> {
        // Serial path only: `g.feat_c` is then the whole feature layer, and the anchor
        // covers the FEATURES step's 1-chunk write radius, so the 3x3 pins answer every
        // in-window cell from one bucket probe instead of the outer chunk hash + the
        // bucket hash. `g.feat_c_gen` proves the pins still describe `g.feat_c`; a write
        // that lands mid-pass (promotion flushes at the end of the pass) refreshes them.
        if self.owner.is_none() && self.commit_view.is_none() {
            if let Some((ax, az)) = self.pref_anchor {
                let dx = (x >> 4) - ax + 1;
                let dz = (z >> 4) - az + 1;
                if (dx as usize) < 3 && (dz as usize) < 3 {
                    if self.feat_pin_gen != Some(self.g.feat_c_gen()) {
                        self.refresh_feat_pin(ax, az);
                    }
                    return match &self.feat_pin[(dx as usize) * 3 + (dz as usize)] {
                        Some(bucket) => bucket
                            .get(&Self::feat_cell_key(x, y, z, self.g.min_y))
                            .copied(),
                        None => None,
                    };
                }
            }
        }
        if let Some(st) = self.g.feature_override(x, y, z) {
            return Some(st);
        }
        if let Some(v) = self.commit_view {
            if self.commit_feat_locks_valid {
                if let Some((ax, az)) = self.pref_anchor {
                    let dx = (x >> 4) - ax + 1;
                    let dz = (z >> 4) - az + 1;
                    if (dx as usize) < 3 && (dz as usize) < 3 {
                        let lock =
                            self.commit_feat_locks[(dx as usize) * 3 + (dz as usize)].as_ref()?;
                        let k = ((y - self.g.min_y) as u32) << 8
                            | (((z & 15) as u32) << 4)
                            | (x & 15) as u32;
                        return lock.read().unwrap_or_else(|e| e.into_inner()).get(&k).copied();
                    }
                }
            }
            return v.feature_override(x, y, z);
        }
        let o = self.owner?;
        if let Some((ax, az)) = self.pref_anchor {
            let dx = (x >> 4) - ax + 1;
            let dz = (z >> 4) - az + 1;
            if (dx as usize) < 3 && (dz as usize) < 3 {
                let slot = (dx as usize) * 3 + (dz as usize);
                let bucket = self.feat_snap[slot]?;
                let k = ((y - self.g.min_y) as u32) << 8
                    | (((z & 15) as u32) << 4)
                    | (x & 15) as u32;
                return bucket.get(&k).copied();
            }
        }
        o.feature_override(x, y, z)
    }

    /// `feat_c`'s bucket key of one cell: `(y - min_y) << 8 | (z & 15) << 4 | (x & 15)`.
    #[inline]
    fn feat_cell_key(x: i32, y: i32, z: i32, min_y: i32) -> u32 {
        ((y - min_y) as u32) << 8 | (((z & 15) as u32) << 4) | (x & 15) as u32
    }

    /// Re-pin the 3x3 `g.feat_c` buckets around `(ax, az)`.
    ///
    /// The pins are the *same* `Arc`s `g.feat_c` holds, so an in-window probe reads the
    /// authoritative bucket. Every `feat_c` mutation bumps [`Gen::feat_c_gen`], and a
    /// bump makes the next read re-pin, so a bucket created or rewritten mid-pass can
    /// never be missed. [`FC::release_feat_pins`] drops them before a promotion flush, so
    /// the flush's `Arc::make_mut` still sees the only reference.
    fn refresh_feat_pin(&mut self, ax: i32, az: i32) {
        for dx in 0..3i32 {
            for dz in 0..3i32 {
                let bucket = self.g.feat_c_arc(ax + dx - 1, az + dz - 1);
                self.feat_pin[(dx * 3 + dz) as usize] = bucket;
            }
        }
        self.feat_pin_gen = Some(self.g.feat_c_gen());
    }

    /// Drop the pinned buckets, so a following flush into `g.feat_c` does not have to
    /// clone the inner map of every bucket this pass happened to read.
    pub fn release_feat_pins(&mut self) {
        self.feat_pin = std::array::from_fn(|_| None);
        self.feat_pin_gen = None;
    }

    pub fn has_mineshaft_spawner(&self, key: (i32, i32, usize)) -> bool {
        self.g.has_mineshaft_spawner(key)
            || self
                .owner
                .is_some_and(|o| o.has_mineshaft_spawner(key))
    }

    fn wg_after_carve_height(&self, ocean_floor: bool, x: i32, z: i32) -> Option<i32> {
        self.g.wg_after_carve_height(ocean_floor, x, z).or_else(|| {
            self.owner
                .and_then(|o| o.wg_after_carve_height(ocean_floor, x, z))
        })
    }

    /// The live heightmap scan bound: the maximum of the worker's own writes and the owner's
    /// earlier writes. Wave windows are disjoint, so a column is at most in one of them.
    fn feature_height(&self, x: i32, z: i32, solid: usize) -> i32 {
        let own = self.g.feature_height(x, z, solid);
        if let Some(v) = self.commit_view {
            return own.max(v.feature_height(x, z, solid));
        }
        let Some(o) = self.owner else {
            return own;
        };
        if let Some((ax, az)) = self.pref_anchor {
            let dx = (x >> 4) - ax + 1;
            let dz = (z >> 4) - az + 1;
            if (dx as usize) < 3 && (dz as usize) < 3 {
                let slot = (dx as usize) * 3 + (dz as usize);
                let owner_h = match self.feat_hm_snap[slot] {
                    Some(arr) => {
                        let off = solid * 256 + ((z & 15) as usize) * 16 + ((x & 15) as usize);
                        arr[off]
                    }
                    None => i32::MIN,
                };
                return own.max(owner_h);
            }
        }
        own.max(o.feature_height(x, z, solid))
    }

    fn prefetched_cell(&self, x: i32, y: i32, z: i32) -> Option<u32> {
        self.g.prefetched_cell(x, y, z).or_else(|| {
            self.owner
                .and_then(|o| o.prefetched_cell(x, y, z))
        })
    }

    pub fn set_pref_anchor(&mut self, cx: i32, cz: i32) {
        if self.pref_anchor == Some((cx, cz))
            && (self.commit_view.is_none() || self.commit_feat_locks_valid)
        {
            return;
        }
        self.pref_anchor = Some((cx, cz));
        self.pref_state.fill(0);
        self.pref_secs.fill(None);
        // A different window is a different set of buckets.
        self.release_feat_pins();
        if let Some(v) = self.commit_view {
            for dx in 0..3usize {
                for dz in 0..3usize {
                    self.commit_feat_locks[dx * 3 + dz] =
                        v.feat_c_lock(cx + dx as i32 - 1, cz + dz as i32 - 1);
                }
            }
            self.commit_feat_locks_valid = true;
        } else {
            self.commit_feat_locks_valid = false;
        }
    }

    /// Look up `(x, y, z)` in the 3x3-chunk flat `terr_c` cache.
    /// Returns `Some(Some(st))` on hit, `Some(None)` when the in-window section was
    /// already confirmed absent in `terr_c`, and `None` when outside the 3x3 window
    /// (so callers can still probe `prefetched_cell` directly).
    #[inline]
    fn prefetched_cell_flat(&mut self, x: i32, y: i32, z: i32) -> Option<Option<u32>> {
        let (ax, az) = self.pref_anchor?;
        let dx = (x >> 4) - ax + 1;
        let dz = (z >> 4) - az + 1;
        if (dx as usize) >= 3 || (dz as usize) >= 3 {
            return None;
        }
        let sy_off = (y - self.pref_min_y) >> 4;
        if (sy_off as usize) >= self.pref_secs_y {
            return None;
        }
        if self.pref_state.is_empty() {
            let n = 9 * self.pref_secs_y;
            self.pref_state.resize(n, 0);
            self.pref_secs.resize(n, None);
        }
        let slot = ((dx as usize) * 3 + (dz as usize)) * self.pref_secs_y + (sy_off as usize);
        let state = self.pref_state[slot];
        if state == 0 {
            let cx = x >> 4;
            let cz = z >> 4;
            let sy = y & !15;
            let found = if let Some(o) = self.owner {
                o.prefetched_section(cx, sy, cz)
                    .or_else(|| self.g.prefetched_section(cx, sy, cz))
            } else {
                self.g.prefetched_section(cx, sy, cz)
            };
            if let Some(sec) = found {
                self.pref_state[slot] = 1;
                let cell = sec[(((y & 15) << 8) | ((z & 15) << 4) | (x & 15)) as usize];
                self.pref_secs[slot] = Some(sec);
                return Some(Some(cell));
            } else {
                self.pref_state[slot] = 2;
                return Some(None);
            }
        }
        if state == 1 {
            if let Some(sec) = &self.pref_secs[slot] {
                return Some(Some(
                    sec[(((y & 15) << 8) | ((z & 15) << 4) | (x & 15)) as usize],
                ));
            }
        }
        Some(None)
    }

    /// Columns for a terrain read: the owner's resident columns first (A3-a leaves them
    /// there — the round share's columns and the wave commits' merged `col_c` entries),
    /// then a cold build on the worker through the round-scoped `TerrainShare`. A biome
    /// lookup in `FC` (`biome_leaf`/`biome`) never builds columns at all: the quart lookup
    /// answers from the biome tree.
    fn cols_for(&mut self, cx: i32, cz: i32) -> Option<std::sync::Arc<crate::worldgen::ChunkCols>> {
        if let Some(o) = self.owner {
            if let Some(c) = o.col_c_get(cx, cz) {
                return Some(c);
            }
        }
        self.g.cols(cx, cz)
    }

    /// A container filled from a loot table. `record` is the template record's keys the
    /// payload has no field for (see `Template::record_residual`), which the anvil
    /// export writes alongside the table.
    pub fn push_loot_container(
        &mut self,
        pos: (i32, i32, i32),
        kind: crate::generation_payload::ContainerKind,
        loot_table: String,
        loot_seed: Option<i64>,
        record: Option<Vec<u8>>,
    ) {
        self.payloads.push((
            pos,
            crate::generation_payload::GenerationPayload::LootContainer {
                kind,
                loot_table,
                loot_seed,
                record,
            },
        ));
    }
    pub fn push_brushable(
        &mut self,
        pos: (i32, i32, i32),
        loot_table: &str,
        loot_seed: Option<i64>,
    ) {
        self.payloads.push((
            pos,
            crate::generation_payload::GenerationPayload::Brushable {
                loot_table: loot_table.to_owned(),
                loot_seed,
            },
        ));
    }
    pub fn push_spawner(&mut self, pos: (i32, i32, i32), entity_id: &str) {
        self.payloads.push((
            pos,
            crate::generation_payload::GenerationPayload::SpawnerEntity(entity_id.to_owned()),
        ));
    }
    /// One `StructureTemplate.placeEntities` spawn: the entity id, the `Entity.moveTo`
    /// triple and its yaw, for a spawn the structure *authors* (`minecraft:witch`,
    /// `minecraft:cat`, `minecraft:elder_guardian`, ...). A spawn that transports a
    /// template record carries that record's own compound too: use
    /// [`Self::push_entity_with_nbt`].
    pub fn push_entity(&mut self, id: &str, pos: [f64; 3], yaw: f32) {
        self.push_entity_with_nbt(id, pos, yaw, None);
    }
    /// One `placeEntities` spawn carrying the compound the template stored.
    ///
    /// `nbt` is the unnamed root compound as `nbt::write_named` serializes it (the
    /// `BlockEntityNbt` encoding), so `main.rs`'s materializer re-loads the entity
    /// fields — `VillagerData`, `Offers`, `ArmorItems`, `Pose`, `PersistenceRequired`,
    /// a mod's own keys — through the same decoder it uses for block entities. The
    /// structure owners that read a template's `nbt` are the ones that hand it over;
    /// an authored spawn has no compound and passes `None`.
    pub fn push_entity_with_nbt(
        &mut self,
        id: &str,
        pos: [f64; 3],
        yaw: f32,
        nbt: Option<Vec<u8>>,
    ) {
        let block_pos = (
            pos[0].floor() as i32,
            pos[1].floor() as i32,
            pos[2].floor() as i32,
        );
        self.payloads.push((
            block_pos,
            crate::generation_payload::GenerationPayload::Entity {
                id: id.to_owned(),
                pos,
                yaw,
                nbt,
            },
        ));
    }
    /// `StructurePiece.placeBlock`'s `chunk.markPosForPostprocessing(pos)` for a state
    /// in `StructurePiece.SHAPE_CHECK_BLOCKS`. The owning chunk is `pos >> 4`; the mark
    /// is only consumed while that chunk is still generating.
    pub fn mark_shape(&mut self, x: i32, y: i32, z: i32) {
        self.shape_marks.push((x, y, z));
    }
    /// A hanging entity: `pos` is the block it hangs in. `HangingEntity` derives its
    /// own position from that block and its facing, so the payload keeps the block
    /// anchor the marker or template named instead of a computed entity position.
    pub fn push_item_frame(
        &mut self,
        pos: (i32, i32, i32),
        glow: bool,
        facing: u8,
        item: Option<(String, u8)>,
    ) {
        self.payloads.push((
            pos,
            crate::generation_payload::GenerationPayload::ItemFrame { glow, facing, item },
        ));
    }
    pub fn get(&mut self, x: i32, y: i32, z: i32) -> u32 {
        if let Some(&s) = self.wr.get(&(x, y, z)) {
            return s;
        }
        // Carvers run before features and write into the feature layer. A feature
        // reading terrain_cell alone would see the uncarved stone and, for example,
        // place an ore into the reference cave air.
        if let Some(st) = self.feature_override(x, y, z) {
            return st;
        }
        #[cfg(any(test, feature = "test-support"))]
        if self.test_default_air || self.test_no_terrain {
            if let Some(s) = rc_key(x, y, z).and_then(|k| self.rc.get(&k).copied()) {
                return s;
            }
            if self.test_default_air {
                return 0;
            }
            panic!("unprovided scripted world input at {x},{y},{z}");
        }
        if let Some(Some(st)) = self.prefetched_cell_flat(x, y, z) {
            return st;
        }
        if let Some(s) = rc_key(x, y, z).and_then(|k| self.rc.get(&k).copied()) {
            // M3 P1a M3: answered from this pass' own terrain read-through cache.
            crate::worldgen::m3_inc(crate::worldgen::M3_RC_HIT);
            return s;
        }
        let t0 = if self.prof {
            Some(std::time::Instant::now())
        } else {
            None
        };
        // A worker may already have filled this chunk's section: the landed base row is the
        // same answer `terrain_cell` would compute, without the cold memo behind it (see
        // `Gen::prefetched_cell`).
        //
        // M3 P1a M3: the scope says the terrain memos read below are being read *for a
        // feature*, not by the fill that warms them, so `deep_c`/`aq_lv`/`prelim_c` hits and
        // misses are attributed to the feature layer's cold reads.
        let st = {
            let _read = crate::worldgen::M3FeatureRead::enter();
            let fall = if self.pref_anchor.is_none() {
                self.prefetched_cell(x, y, z)
            } else {
                None
            };
            match fall {
                Some(st) => st,
                None => {
                    let (cx, cz) = (x >> 4, z >> 4);
                    if !matches!(&self.cc, Some((a, b, _)) if *a == cx && *b == cz) {
                        match self.cols_for(cx, cz) {
                            Some(c) => self.cc = Some((cx, cz, c)),
                            None => return 0,
                        }
                    }
                    match &self.cc {
                        Some((_, _, c)) => self.g.terrain_cell(c, x, y, z),
                        None => 0,
                    }
                }
            }
        };
        if let Some(t0) = t0 {
            READ_NS.fetch_add(t0.elapsed().as_nanos() as u64, Ordering::Relaxed);
            READ_N.fetch_add(1, Ordering::Relaxed);
        }
        if let Some(k) = rc_key(x, y, z) {
            self.rc.insert(k, st);
        }
        st
    }
    /// `FC::get` with the provenance of the answer: `wr` (a feature write), `rc` (a cached
    /// terrain read), `ovr` (the carver layer) or `terrain` (a fresh `terrain_cell`). Used by
    /// `CEL_COLUMN_TRACE`: a column read that disagrees with the same chunk's dump has to say
    /// *which* layer answered before it can be attributed.
    ///
    /// The tag is decided first and the value is then read through `get`, so this cannot
    /// drift from the read it annotates.
    pub fn get_src(&mut self, x: i32, y: i32, z: i32) -> (u32, &'static str) {
        let tag = if self.wr.contains_key(&(x, y, z)) {
            "wr"
        } else if rc_key(x, y, z).is_some_and(|k| self.rc.contains_key(&k)) {
            "rc"
        } else if self.feature_override(x, y, z).is_some() {
            "ovr"
        } else {
            "terrain"
        };
        (self.get(x, y, z), tag)
    }
    pub fn set(&mut self, x: i32, y: i32, z: i32, st: u32) {
        self.set_impl(x, y, z, st, true);
    }

    /// `OreFeature`'s non-scattered vein writes straight into `LevelChunkSection`
    /// (`dvj.a(localX, localY, localZ, state, false)`), not through
    /// `WorldGenRegion.setBlock`. The cell still lands in the feature layer, but the
    /// owning chunk's heightmap and post-process marks do not see the write.
    pub fn set_direct_section(&mut self, x: i32, y: i32, z: i32, st: u32) {
        self.set_impl(x, y, z, st, false);
    }

    fn set_impl(&mut self, x: i32, y: i32, z: i32, st: u32, chunk_update: bool) {
        // Refused before anything about this write is recorded (the override map, the
        // feature heightmap tally and the writer's own later reads), because vanilla's
        // `WorldGenRegion.ensureCanWrite` drops the write and reports only a log line.
        // See `Gen::feature_write_allowed` for the window and for the chunk-level
        // `ImposterProtoChunk.allowWrites` refusal that is deliberately not modelled;
        // either way `WorldGenRegion.setBlock` still returns true, so a
        // `FCELL ... wrote=true` trace line proves nothing about persistence
        // (tools/carve-agent/README.md).
        if !self.g.feature_write_allowed(x, z) {
            if crate::trace_env::env_str!("FEATURE_REFUSE_TRACE")
                .is_some_and(|want| want == "all" || want == format!("{},{}", x >> 4, z >> 4))
            {
                let pop = self.g.pop_active;
                eprintln!(
                    "FREFUSE {x} {y} {z} state={st} pop={},{}",
                    pop.map(|p| p.0).unwrap_or(i32::MIN),
                    pop.map(|p| p.1).unwrap_or(i32::MIN)
                );
            }
            return;
        }
        #[cfg(any(test, feature = "test-support"))]
        if let Some(writes) = &mut self.test_writes {
            writes.push(((x, y, z), st));
        }
        if self.write_trace_any {
            if crate::trace_env::env_str!("FEATURE_CELL_TRACE")
                .is_some_and(|want| want.split(';').any(|cell| cell == format!("{x},{y},{z}")))
            {
                let f = crate::generation_math::XTRACE_FEAT.load(Ordering::Relaxed);
                eprintln!(
                    "FCELL {x} {y} {z} state={st} feature={},{}",
                    f >> 32,
                    f & 0xFFFF
                );
            }
            // `FEATURE_WRITE_TRACE=<cx>,<cz>`: every feature write in that chunk, in the order it
            // happened. A per-cell filter cannot answer "which write diverged first", and a digest
            // cannot either - the order is the only place the first difference is visible.
            if crate::trace_env::env_str!("FEATURE_WRITE_TRACE")
                .is_some_and(|want| want == "all" || want == format!("{},{}", x >> 4, z >> 4))
            {
                let f = crate::generation_math::XTRACE_FEAT.load(Ordering::Relaxed);
                let c = crate::generation_math::CUR_POP_CHUNK.load(Ordering::Relaxed);
                eprintln!(
                    "FWRITE {x} {y} {z} state={st} feature={},{} pop={},{}",
                    f >> 32,
                    f & 0xFFFF,
                    c >> 32,
                    c & 0xFFFF_FFFF
                );
            }
        }
        // If post-processing (outside a FEATURES window) is about to change block opacity in an
        // already-promoted chunk whose `ChunkSkyLightSources` has not been materialized yet,
        // snapshot it right before the write so any later neighbour's promotion pass sees the
        // exact pre-postprocess sky-light sources.
        let reg = self.br;
        if self.g.pop_active.is_none()
            && self.g.has_skylight()
            && self.g.chunk_promoted(x >> 4, z >> 4)
            && !self.g.has_sky_light_sources(x >> 4, z >> 4)
        {
            let old = self.get(x, y, z);
            if reg.is_some_and(|r| r.opacity_of(old) != r.opacity_of(st)) {
                self.ensure_sky_light_sources(x >> 4, z >> 4);
            }
        }
        self.wr.insert((x, y, z), st);
        // the heightmap lives on `Gen` so that a write for this chunk is visible to
        // the next chunk's placements too (vanilla updates the owning chunk's
        // heightmap on every setBlock). This layer classifies the state, because
        // the block knowledge sits below worldgen and worldgen may not reach for it.
        if chunk_update {
            let solid = reg.map(|r| r.is_solid(st)).unwrap_or(false);
            let air = reg.map(|r| r.is_air(st)).unwrap_or(st == 0);
            self.g.note_feature_write(x, y, z, solid, air);
        }
        // `WorldGenRegion.setBlock`'s last two statements: the state that was actually
        // written is asked `hasPostProcess`, and if it answers true the *owning* chunk
        // (`getChunk(pos)`, not the chunk being generated) files the cell with
        // `markPosForPostprocessing`. The gate is on the state written, and the mark is
        // filed after the write, so a refused write marks nothing.
        //
        // Marked only inside a FEATURES window: a `WorldGenRegion` exists only there, and
        // the promotion pass itself writes to a `LevelChunk` (outside this function) - a
        // mark filed by the pass would be a mark nothing consumes or a second pass over an
        // already-promoted chunk.
        if chunk_update
            && self.g.pop_active.is_some()
            && reg.is_some_and(|r| r.has_post_process(st))
        {
            self.shape_marks.push((x, y, z));
        }
    }
    pub fn is_air(&mut self, x: i32, y: i32, z: i32) -> bool {
        let st = self.get(x, y, z);
        self.br.map(|r| r.is_air(st)).unwrap_or(st == 0)
    }
    /// Read the first available Y using the native type's state predicate.
    /// WG maps freeze when the carver pass ends (see `Gen::wg_after_carve`) and this
    /// scan is the surface-stage fallback for chunks that have no carver snapshot;
    /// live maps also see carver/feature writes.
    /// Aquifers can push a solid above the density top (329/9216 columns on the
    /// kelp fixture), so the density top alone is not a heightmap. Conversely,
    /// a removed top must be scanned down, not retained as a max-only result.
    fn heightmap_above(&mut self, x: i32, z: i32, from: i32, kind: HeightmapKind) -> i32 {
        let reg = self.br;
        let terrain = if kind.is_wg() {
            self.cols_for(x >> 4, z >> 4)
        } else {
            None
        };
        let prof = self.prof;
        if prof && kind.is_wg() {
            HM_SCAN_N.fetch_add(1, Ordering::Relaxed);
        }
        // A heightmap is a property of the chunk, so its scan bound and its "nothing
        // found" answer are the **world** window, not the generator's: the End's
        // `WORLD_SURFACE` for the tower chunk is 140, above the top of its terrain.
        let mut y = from.min(self.g.world_min_y + self.g.world_height - 1);
        while y >= self.g.world_min_y {
            let st = if kind.is_wg() {
                match self.prefetched_cell_flat(x, y, z) {
                    Some(Some(st)) => st,
                    None => self
                        .prefetched_cell(x, y, z)
                        .unwrap_or_else(|| terrain.as_ref().map_or(0, |c| self.g.terrain_cell(c, x, y, z))),
                    Some(None) => terrain
                        .as_ref()
                        .map_or(0, |c| self.g.terrain_cell(c, x, y, z)),
                }
            } else {
                self.get(x, y, z)
            };
            if prof && kind.is_wg() {
                HM_SCAN_CELLS.fetch_add(1, Ordering::Relaxed);
            }
            if reg.is_some_and(|r| r.heightmap_counts(st, kind)) {
                return y + 1;
            }
            y -= 1;
        }
        self.g.world_min_y
    }
    pub fn heightmap(&mut self, kind: HeightmapKind, x: i32, z: i32) -> i32 {
        if kind.is_wg() {
            // The native WG maps are as of the end of the carver pass, not the surface:
            // the carver writes land while the chunk still reports the SURFACE status,
            // whose `heightmapsAfter` is exactly these two maps. Feature and structure
            // writes (the FEATURES status) never move them, so the answer is neither the
            // pre-carve terrain nor a live scan.
            if let Some(v) = self.wg_after_carve_height(
                matches!(kind, HeightmapKind::OceanFloorWg),
                x,
                z,
            ) {
                return v;
            }
            if let Some(&v) = self.hmwg.get(&(x, z, kind)) {
                return v;
            }
            #[cfg(any(test, feature = "test-support"))]
            assert!(
                !self.test_no_terrain,
                "unprovided frozen height input at {x},{z}: {kind:?}"
            );
            let v = self.heightmap_uncached(kind, x, z);
            self.hmwg.insert((x, z, kind), v);
            return v;
        }
        self.heightmap_uncached(kind, x, z)
    }
    /// Initial scripted cells use the existing read-through cache, below writes.
    #[cfg(all(any(test, feature = "test-support"), megu_vanilla_data))]
    pub fn test_base_cell(&mut self, pos: (i32, i32, i32), state: u32) {
        if let Some(k) = rc_key(pos.0, pos.1, pos.2) {
            self.rc.insert(k, state);
        }
    }
    /// Frozen stage inputs for scripted native-oracle worlds. No live-map override.
    #[cfg(all(any(test, feature = "test-support"), megu_vanilla_data))]
    pub fn test_frozen_height(&mut self, kind: HeightmapKind, x: i32, z: i32, y: i32) {
        assert!(kind.is_wg());
        self.hmwg.insert((x, z, kind), y);
    }
    #[cfg(all(any(test, feature = "test-support"), megu_vanilla_data))]
    pub fn test_biome(&mut self, name: &str) {
        let leaf = self
            .g
            .biome_leaf_of_name(name)
            .unwrap_or_else(|| panic!("unknown biome {name}"));
        self.test_biome_leaf = Some(leaf);
    }
    fn heightmap_uncached(&mut self, kind: HeightmapKind, x: i32, z: i32) -> i32 {
        #[cfg(any(test, feature = "test-support"))]
        if self.test_default_air {
            // `rc` keys pack `x` into bits 0..26, `z` into 26..52 and `y + 2048` into
            // 52..64 (`rc_key`), so a column is the key with the `y` field cleared.
            const COLUMN_MASK: u64 = (1 << 52) - 1;
            let column = rc_key(x, 0, z).map(|k| k & COLUMN_MASK);
            let start = self
                .rc
                .keys()
                .filter(|&&k| Some(k & COLUMN_MASK) == column)
                .map(|&k| (k >> 52) as i32 - 2048)
                .chain(
                    self.wr
                        .keys()
                        .filter(|&&(kx, _, kz)| kx == x && kz == z)
                        .map(|&(_, ky, _)| ky),
                )
                .max()
                .unwrap_or(self.g.min_y - 1);
            return self.heightmap_above(x, z, start, kind);
        }
        let oc = matches!(
            kind,
            HeightmapKind::OceanFloor | HeightmapKind::OceanFloorWg
        );
        let base = if self.g.in_beard() {
            if oc {
                self.g.top_oc(x, z)
            } else {
                self.g.top_ws(x, z)
            }
        } else {
            let (cx, cz) = (x >> 4, z >> 4);
            if !matches!(&self.cc, Some((a, b, _)) if *a == cx && *b == cz) {
                if let Some(c) = self.cols_for(cx, cz) {
                    self.cc = Some((cx, cz, c));
                }
            }
            match &self.cc {
                Some((a, b, c)) if *a == cx && *b == cz => self.g.top_from_cols(c, x, z, oc),
                _ => self.g.min_y,
            }
        };
        let mut start = base.max(self.g.sea + 1);
        if !kind.is_wg() {
            // The tracked maxima are scan bounds, not answers: a later writer
            // may have removed that cell or a different predicate may reject it.
            start = start.max(self.feature_height(x, z, 0));
        }
        self.heightmap_above(x, z, start, kind)
    }
    pub fn hm_ws(&mut self, x: i32, z: i32) -> i32 {
        self.heightmap(HeightmapKind::WorldSurface, x, z)
    }
    /// Live reads, but without extending the scan bound to feature maxima.
    /// Kept for the terrain-vs-feature heightmap diagnostic and kelp probes.
    pub fn hm_oc_terrain(&mut self, x: i32, z: i32) -> i32 {
        let base = self.g.top_oc(x, z);
        self.heightmap_above(x, z, base.max(self.g.sea + 1), HeightmapKind::OceanFloor)
    }
    pub fn hm_oc_wg(&mut self, x: i32, z: i32) -> i32 {
        self.heightmap(HeightmapKind::OceanFloorWg, x, z)
    }
    pub fn hm_oc(&mut self, x: i32, z: i32) -> i32 {
        self.heightmap(HeightmapKind::OceanFloor, x, z)
    }
    /// `LevelReader.getBiome(BlockPos)`, i.e. `BiomeManager.getBiome` — the
    /// *blended* biome, and the one vanilla's `BiomeFilter` reads. It is not the
    /// chunk's container (`biome_name_at`), and the two disagree at boundaries:
    /// a filter that checks the container rejects or accepts the wrong cells.
    pub fn biome(&mut self, x: i32, y: i32, z: i32) -> Option<String> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(leaf) = self.test_biome_leaf {
            return self.g.biome_name_of_leaf(leaf);
        }
        match self.g.biome_blended(x, y, z) {
            Some((_, leaf)) => self.g.biome_name_of_leaf(leaf),
            None => self.g.biome_name_at(x, y, z),
        }
    }
    pub fn biome_leaf(&mut self, x: i32, y: i32, z: i32) -> Option<u16> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(leaf) = self.test_biome_leaf {
            return Some(leaf);
        }
        self.g
            .biome_blended(x, y, z)
            .map(|(_, leaf)| leaf)
            .or_else(|| {
                self.g
                    .biome_quart(x >> 2, y >> 2, z >> 2, None)
                    .map(|(_, leaf)| leaf)
            })
    }
    pub fn cold_enough_to_snow(&self, leaf: u16, x: i32, y: i32, z: i32) -> bool {
        self.g.biome_cold_at_leaf(leaf, x, y, z)
    }
    pub fn block_light(&self, _x: i32, _y: i32, _z: i32) -> u8 {
        #[cfg(any(test, feature = "test-support"))]
        return self.test_block_light;
        #[cfg(not(any(test, feature = "test-support")))]
        0
    }

    /// At FEATURES, a cold sky column reads 15 from SkyLightSectionStorage.
    /// In Vanilla 1.21.1 `ChunkPyramid.GENERATION_PYRAMID` (`dvy.a`), `ChunkGenerationTask`
    /// runs `FEATURES` across a target chunk `(tx, tz)`'s full 3x3 before advancing that 3x3
    /// to `INITIALIZE_LIGHT` (`aqx.a(duy,dcd)` -> `LayerLightSectionStorage.updateSectionStatus`
    /// `eos.d(J,Z)`), which allocates zero-filled sections across each initialized chunk's
    /// 3x3x3 neighbor halo. Thus `(cx, cz)` has an allocated halo section iff some target
    /// `(tx, tz)` within Chebyshev distance 2 has completed `FEATURES` across its entire 3x3.
    pub fn feature_brightness(&self, x: i32, y: i32, z: i32) -> u8 {
        if !self.g.has_skylight() {
            return self.block_light(x, y, z);
        }
        let active = self.g.pop_active;
        let completed = |chunk| {
            if let Some((order, index)) = self.worker_order {
                if let Some(&previous) = order.get(&chunk) {
                    return previous < index;
                }
            }
            if Some(chunk) == active {
                return false;
            }
            match self.owner {
                Some(o) => o.pop_done_contains(&chunk),
                None => self.g.pop_done.contains(&chunk),
            }
        };
        let (cx, cz) = (x >> 4, z >> 4);
        for tx in cx - 2..=cx + 2 {
            for tz in cz - 2..=cz + 2 {
                if (-1..=1).all(|dx| (-1..=1).all(|dz| completed((tx + dx, tz + dz)))) {
                    return self.block_light(x, y, z);
                }
            }
        }
        15
    }

    /// Refresh `ChunkSkyLightSources` (`eoo`) for chunk `(cx, cz)` at promotion time:
    /// `INITIALIZE_LIGHT` calls `ChunkSkyLightSources.fillFrom` (`eoo.a(duy)`), and every
    /// later `ProtoChunk.setBlockState` (`dvs`) calls `ChunkSkyLightSources.update`
    /// (`eoo.a(dcc,III)`) until the chunk is promoted to `FULL`, after which no `FEATURES`
    /// pass can write into it.
    pub fn ensure_sky_light_sources(&mut self, cx: i32, cz: i32) {
        #[cfg(any(test, feature = "test-support"))]
        if self.test_default_air {
            return;
        }
        if self.g.has_sky_light_sources(cx, cz)
            && (self.g.chunk_promoted(cx, cz)
                || self.wr.chunk_max_y(cx, cz, self.g.world_min_y) < self.g.world_min_y)
        {
            return;
        }
        if self.owner.is_none() {
            if let Some(sources) = Self::compute_sky_light_sources_readonly(
                self.g,
                self.commit_view,
                &self.wr,
                cx,
                cz,
            ) {
                self.g.store_sky_light_sources(cx, cz, sources);
                return;
            }
        }
        let Some(reg) = breg() else { return };
        let min_y = self.g.world_min_y;
        let top = min_y + self.g.world_height - 1;
        let mut sources = Box::new([min_y as i16; 256]);
        for lz in 0..16i32 {
            for lx in 0..16i32 {
                let wx = cx * 16 + lx;
                let wz = cz * 16 + lz;
                let mut yy = (self.heightmap(HeightmapKind::WorldSurface, wx, wz) - 1).min(top);
                let mut lowest = min_y;
                while yy >= min_y {
                    if reg.opacity_of(self.get(wx, yy, wz)) > 0 {
                        lowest = yy + 1;
                        break;
                    }
                    yy -= 1;
                }
                sources[(lz as usize) * 16 + lx as usize] = lowest as i16;
            }
        }
        self.g.store_sky_light_sources(cx, cz, sources);
    }

    /// Lock-free, read-only variant of `ensure_sky_light_sources` used to compute
    /// sky-light sources for promoted chunk neighbours in parallel when every
    /// section of `(cx, cz)` is already prefetched in `g.terr_c`.
    pub fn compute_sky_light_sources_readonly(
        g: &Gen,
        commit_view: Option<&crate::worldgen::PopReadView>,
        wr: &FlatChunkWriteMap,
        cx: i32,
        cz: i32,
    ) -> Option<Box<[i16; 256]>> {
        let reg = breg()?;
        let min_y = g.world_min_y;
        let height = g.world_height;
        let top = min_y + height - 1;
        let sec_count = ((height + 15) / 16).max(0) as usize;
        if sec_count == 0 {
            return Some(Box::new([min_y as i16; 256]));
        }
        let mut secs: Vec<std::sync::Arc<[u32; 4096]>> = Vec::with_capacity(sec_count);
        for si in 0..sec_count {
            let sy = min_y + (si as i32) * 16;
            secs.push(g.prefetched_section(cx, sy, cz)?);
        }
        // When `col_c` holds this chunk with no surface extensions (`reach == i16::MIN`),
        // `cc.wtop(lx, lz)` is the exact per-column topmost non-air base block, avoiding
        // both the 24x4096 chunk-wide section scan and per-column air scans from mountain tops.
        let cc_wtop = g.col_c_wtop_only(cx, cz);
        let base_top_y = if cc_wtop.is_some() {
            min_y - 1
        } else {
            let mut bty = min_y - 1;
            for si in (0..sec_count).rev() {
                if secs[si].iter().any(|&v| v != 0) {
                    bty = (min_y + (si as i32) * 16 + 15).min(top);
                    break;
                }
            }
            bty
        };
        // Per-column upper bound of writes in `wr` targeting `(cx, cz)` (`None` in O(24) when empty).
        let wr_col_tops = wr.chunk_col_max_y(cx, cz, min_y);
        let view_feat_lock = commit_view.and_then(|v| v.feat_c_lock(cx, cz));
        let view_feat_guard = view_feat_lock
            .as_ref()
            .map(|l| l.read().unwrap_or_else(|e| e.into_inner()));
        let feat_bucket = match &view_feat_guard {
            Some(guard) => Some(&**guard),
            None => g.feat_c_bucket(cx, cz),
        };
        let view_hm_lock = commit_view.and_then(|v| v.feat_hm_lock(cx, cz));
        let view_hm_guard = view_hm_lock
            .as_ref()
            .map(|l| l.read().unwrap_or_else(|e| e.into_inner()));
        let gen_min_y = g.min_y;
        let mut sources = Box::new([min_y as i16; 256]);
        for lz in 0..16i32 {
            let wz = cz * 16 + lz;
            let lz_bits = ((lz & 15) as u32) << 4;
            for lx in 0..16i32 {
                let wx = cx * 16 + lx;
                let col_idx = (lz as usize) * 16 + lx as usize;
                let fh = match &view_hm_guard {
                    Some(arr) => arr[col_idx].saturating_sub(1),
                    None => g.feature_height(wx, wz, 0).saturating_sub(1),
                };
                let col_wr_top = wr_col_tops.map_or(min_y - 1, |t| t[col_idx]);
                let col_base_top = match cc_wtop {
                    Some(cc) => cc.wtop(lx as usize, lz as usize),
                    None => base_top_y,
                };
                let mut yy = col_base_top.max(fh).max(col_wr_top).min(top);
                let mut lowest = min_y;
                let xz_bits = lz_bits | (lx & 15) as u32;
                let cell_xz = (lz << 4) | lx;
                let mut cur_si = usize::MAX;
                let mut cur_sec: &[u32; 4096] = &secs[0];
                while yy >= min_y {
                    let si = ((yy - min_y) >> 4) as usize;
                    if si != cur_si {
                        cur_si = si;
                        cur_sec = &secs[si];
                    }
                    let base_st = cur_sec[(((yy & 15) << 8) | cell_xz) as usize];
                    let st = if yy <= col_wr_top {
                        if let Some(&s) = wr.get(&(wx, yy, wz)) {
                            s
                        } else if yy <= fh || base_st != 0 {
                            feat_bucket
                                .and_then(|b| {
                                    let k = ((yy - gen_min_y) as u32) << 8 | xz_bits;
                                    b.get(&k).copied()
                                })
                                .unwrap_or(base_st)
                        } else {
                            0
                        }
                    } else if yy <= fh || base_st != 0 {
                        feat_bucket
                            .and_then(|b| {
                                let k = ((yy - gen_min_y) as u32) << 8 | xz_bits;
                                b.get(&k).copied()
                            })
                            .unwrap_or(base_st)
                    } else {
                        0
                    };
                    if st != 0 && reg.opacity_of(st) > 0 {
                        lowest = yy + 1;
                        break;
                    }
                    yy -= 1;
                }
                sources[col_idx] = lowest as i16;
            }
        }
        Some(sources)
    }

    /// The chunk-promotion boundary: sample the light the pass reads once.
    ///
    /// 1.21.1 consumes `postProcessGeneration`'s marks when the proto chunk is promoted
    /// (`ChunkMap`'s `prepareTickingChunk` lambda, its first statement), which is after
    /// `INITIALIZE_LIGHT`/`LIGHT` have run - so `BushBlock.updateShape` there re-asks
    /// `MushroomBlock.canSurvive` against a **lit** engine while the same check at `FEATURES`
    /// time read the uninitialized one. The port has no light stage, so this samples the two
    /// layers the check can see, at the boundary and not before it:
    ///
    /// * block light: a multi-source flood from every state in the promoted chunk's 3x3 with
    ///   `getLightEmission() > 0`, attenuating `max(1, getLightBlock())` per entered cell
    ///   (`LayerLightEngine`'s rule). Sources are enumerated from the write layers (the
    ///   in-flight chunk's `wr` and the neighbouring `feat_c` buckets), because those are the
    ///   only cells a generation-time light source can be in without a full terrain scan; the
    ///   flood's *reads* still go through [`FC::get`], so terrain occludes and terrain lava is
    ///   not skipped once the flood reaches it.
    /// * sky light: [`FC::sky_light`], and only in a dimension with a sky layer.
    ///
    /// Sampled **before** the pass rewrites anything and reused for every mark of the promoted
    /// chunk. `postProcessGeneration` sets with flags `20` (`UPDATE_INVISIBLE |
    /// UPDATE_KNOWN_SHAPE`), which carries no light update, so a mark must not change the light
    /// a later mark of the same chunk reads; that is also what keeps the pass independent of
    /// mark order.
    ///
    /// Only sampled when a mark is itself a `hasPostProcess` block: nothing else in the pass
    /// reads light, and the flood must not be paid by every chunk that only carries a fence.
    pub fn begin_promotion_pass(
        &mut self,
        cx: i32,
        cz: i32,
        marks: &[(i32, i32, i32)],
        initial_states: &mut Vec<u32>,
    ) {
        self.promo_light = None;
        initial_states.clear();
        let Some(reg) = breg() else { return };
        initial_states.reserve(marks.len());
        let mut targets: Vec<(i32, i32, i32)> = Vec::new();
        for &(x, y, z) in marks {
            let st = self.get(x, y, z);
            initial_states.push(st);
            if st != 0 && reg.has_post_process(st) {
                targets.push((x, y, z));
            }
        }
        if !targets.is_empty() {
            if self.g.has_skylight() {
                // `ChunkPyramid.GENERATION_PYRAMID` (`dvy.a`): `LIGHT` on `(cx, cz)` requires
                // `INITIALIZE_LIGHT` (`ChunkSkyLightSources.fillFrom`, `eoo.a(duy)`) on its
                // full 3x3. Materializing lazily here avoids scanning 256x9 columns on chunks
                // with no `hasPostProcess` marks while preserving the exact pre-postprocess
                // snapshot (paired with the opacity-change guard in `FC::set_impl`).
                for ox in -1..=1 {
                    for oz in -1..=1 {
                        self.ensure_sky_light_sources(cx + ox, cz + oz);
                    }
                }
            }
            let effective_targets = if crate::trace_env::env_str!("POSTPROC_TRACE").is_some() {
                marks
            } else {
                targets.as_slice()
            };
            let field = self.sample_block_light(cx, cz, reg, effective_targets);
            self.promo_light = Some(field);
        }
    }

    /// End the promotion pass: drop the sample, so nothing after the boundary (a later
    /// chunk's pass, a feature-time read) can answer from a field sampled for a chunk that
    /// is already promoted.
    pub fn end_promotion_pass(&mut self) {
        self.promo_light = None;
    }

    fn sample_block_light(
        &mut self,
        cx: i32,
        cz: i32,
        reg: &BReg,
        targets: &[(i32, i32, i32)],
    ) -> PromoLight {
        #[inline]
        fn can_reach_any(pos: (i32, i32, i32), v: u8, targets: &[(i32, i32, i32)]) -> bool {
            let lim = v as i32;
            targets.iter().any(|&(tx, ty, tz)| {
                (pos.0 - tx).abs() + (pos.1 - ty).abs() + (pos.2 - tz).abs() < lim
            })
        }
        let mut sources: Vec<((i32, i32, i32), u8)> = Vec::new();
        for (&pos, &st) in self.wr.iter() {
            if st == 0 {
                continue;
            }
            let l = reg.luminance_of(st);
            if l > 0 && can_reach_any(pos, l, targets) {
                sources.push((pos, l));
            }
        }
        let gen_min_y = self.g.min_y;
        for dx in -1..=1 {
            for dz in -1..=1 {
                let ncx = cx + dx;
                let ncz = cz + dz;
                let Some(emitter_keys) = self.g.feat_emitter_keys(ncx, ncz) else {
                    continue;
                };
                if emitter_keys.is_empty() {
                    continue;
                }
                if let Some(v) = self.commit_view {
                    let lock_opt = if self.commit_feat_locks_valid
                        && self.pref_anchor == Some((cx, cz))
                    {
                        self.commit_feat_locks[((dx + 1) * 3 + (dz + 1)) as usize].as_ref()
                    } else {
                        None
                    };
                    let owned_lock;
                    let lock_ref = if let Some(l) = lock_opt {
                        Some(l)
                    } else {
                        owned_lock = v.feat_c_lock(ncx, ncz);
                        owned_lock.as_ref()
                    };
                    if let Some(lock) = lock_ref {
                        let bucket = lock.read().unwrap_or_else(|e| e.into_inner());
                        for &k in emitter_keys {
                            let Some(&st) = bucket.get(&k) else {
                                continue;
                            };
                            if st == 0 {
                                continue;
                            }
                            let l = reg.luminance_of(st);
                            if l > 0 {
                                let pos = (
                                    ncx * 16 + (k & 15) as i32,
                                    gen_min_y + (k >> 8) as i32,
                                    ncz * 16 + ((k >> 4) & 15) as i32,
                                );
                                if can_reach_any(pos, l, targets) {
                                    sources.push((pos, l));
                                }
                            }
                        }
                    }
                } else if let Some(bucket) = self.g.feat_c_bucket(ncx, ncz) {
                    for &k in emitter_keys {
                        let Some(&st) = bucket.get(&k) else {
                            continue;
                        };
                        if st == 0 {
                            continue;
                        }
                        let l = reg.luminance_of(st);
                        if l > 0 {
                            let pos = (
                                ncx * 16 + (k & 15) as i32,
                                gen_min_y + (k >> 8) as i32,
                                ncz * 16 + ((k >> 4) & 15) as i32,
                            );
                            if can_reach_any(pos, l, targets) {
                                sources.push((pos, l));
                            }
                        }
                    }
                }
            }
        }
        if sources.is_empty() {
            return PromoLight {
                block: HashMap::new(),
            };
        }
        // Max-propagation is a fixed point, so the seed order cannot change the answer; the
        // sort is for the *trace*: two runs of the same chunk must flood in the same order.
        sources.sort_unstable();
        let mut block: HashMap<(i32, i32, i32), u8> = HashMap::new();
        let mut queue: std::collections::VecDeque<((i32, i32, i32), u8)> =
            std::collections::VecDeque::new();
        for (pos, l) in sources {
            if block.get(&pos).copied().unwrap_or(0) < l {
                block.insert(pos, l);
                queue.push_back((pos, l));
            }
        }
        while let Some((pos, v)) = queue.pop_front() {
            if v < 2 {
                continue;
            }
            for (dx, dy, dz) in [
                (0i32, -1i32, 0i32),
                (0, 1, 0),
                (0, 0, -1),
                (0, 0, 1),
                (-1, 0, 0),
                (1, 0, 0),
            ] {
                let n = (pos.0 + dx, pos.1 + dy, pos.2 + dz);
                if self.out_of_h(n.1) {
                    continue;
                }
                let cost = reg.opacity_of(self.get(n.0, n.1, n.2)).max(1);
                let Some(nv) = v.checked_sub(cost) else {
                    continue;
                };
                if nv >= 1
                    && can_reach_any(n, nv, targets)
                    && block.get(&n).copied().unwrap_or(0) < nv
                {
                    block.insert(n, nv);
                    queue.push_back((n, nv));
                }
            }
        }
        PromoLight { block }
    }

    /// `LevelReader.getRawBrightness(pos, 0)` (`dcz.b(jd,int)`) as of the promotion boundary,
    /// i.e. `max(blockLight, skyLight - 0)`.
    ///
    /// `None` outside a promotion pass. Feature placement uses
    /// [`FC::feature_brightness`] for the earlier light-storage state.
    pub fn raw_brightness(&mut self, x: i32, y: i32, z: i32) -> Option<u8> {
        let block = self.promo_light.as_ref()?.block.get(&(x, y, z)).copied().unwrap_or(0);
        if !self.g.has_skylight() {
            return Some(block);
        }
        let sky = self.sky_light(x, y, z);
        Some(block.max(sky))
    }

    /// Direct vertical sky light at `(x, y, z)` before sideways spread, matching
    /// `SkyLightEngine` (`eox.class`): cells at `y >= lowestSourceY` (from the chunk's
    /// `ChunkSkyLightSources` snapshot) receive direct skylight `15`; downward movement
    /// through `opacity == 0` costs `0` only while `v == 15`, and `max(1, opacity)` once
    /// attenuated (`v < 15`).
    fn direct_column_sky(&mut self, reg: &BReg, x: i32, y: i32, z: i32) -> u8 {
        let top = self.g.world_min_y + self.g.world_height - 1;
        let src_y = self.g.sky_light_source(x, z);
        if let Some(sy) = src_y {
            if y >= sy {
                return 15;
            }
        }
        let start = src_y.map_or(top, |sy| (sy - 1).min(top));
        let mut v: u8 = 15;
        let mut yy = start;
        while yy >= y {
            let op = reg.opacity_of(self.get(x, yy, z));
            v = if v == 15 && op == 0 {
                15
            } else {
                v.saturating_sub(op.max(1))
            };
            if v == 0 {
                return 0;
            }
            yy -= 1;
        }
        v
    }

    /// The sky term of [`FC::raw_brightness`]: direct vertical sky light plus local sideways
    /// sky-light propagation (`SkyLightEngine` `eox`: moving down into `opacity == 0` costs `0`
    /// only when `v == 15`; all other steps cost `max(1, opacity)`). Sideways spread from
    /// open-sky columns adjacent to a canopy edge raises under-canopy sky light from 12 to 13,
    /// popping `MushroomBlock` during `LevelChunk.postProcessGeneration`.
    fn sky_light(&mut self, x: i32, y: i32, z: i32) -> u8 {
        let Some(reg) = breg() else { return 15 };
        let s0 = self.direct_column_sky(reg, x, y, z);
        if s0 >= 14 {
            return s0;
        }
        let min_y = self.g.world_min_y;
        let top = min_y + self.g.world_height - 1;
        let max_d = (14 - s0) as i32;
        let top_y = (y + max_d).min(top);
        let bot_y = (y - max_d).max(min_y);
        let sx = (2 * max_d + 1) as usize;
        let sy = (top_y - bot_y + 1) as usize;
        let x0 = x - max_d;
        let z0 = z - max_d;
        let idx = |px: i32, py: i32, pz: i32| -> usize {
            ((py - bot_y) as usize * sx + (pz - z0) as usize) * sx + (px - x0) as usize
        };
        let mut grid = vec![0u8; sx * sx * sy];
        let mut buckets: [Vec<(i32, i32, i32)>; 16] = std::array::from_fn(|_| Vec::new());
        for nx in x - max_d..=x + max_d {
            let rem = max_d - (nx - x).abs();
            for nz in z - rem..=z + rem {
                let src_y = self.g.sky_light_source(nx, nz);
                let mut v = if top_y < top {
                    self.direct_column_sky(reg, nx, top_y + 1, nz)
                } else {
                    15
                };
                for py in (bot_y..=top_y).rev() {
                    v = if src_y.is_some_and(|sy| py >= sy) {
                        15
                    } else {
                        let op = reg.opacity_of(self.get(nx, py, nz));
                        if v == 15 && op == 0 {
                            15
                        } else {
                            v.saturating_sub(op.max(1))
                        }
                    };
                    if v == 0 {
                        break;
                    }
                    grid[idx(nx, py, nz)] = v;
                    let hdist = (nx - x).abs() + (nz - z).abs() + (y - py).max(0);
                    if i32::from(v) > i32::from(s0) + hdist {
                        buckets[v as usize].push((nx, py, nz));
                    }
                }
            }
        }
        for v in (s0 + 1..=15).rev() {
            while let Some((px, py, pz)) = buckets[v as usize].pop() {
                if grid[idx(px, py, pz)] != v {
                    continue;
                }
                if (px, py, pz) == (x, y, z) {
                    return v;
                }
                for (dx, dy, dz) in [
                    (0i32, -1i32, 0i32),
                    (0, 1, 0),
                    (0, 0, -1),
                    (0, 0, 1),
                    (-1, 0, 0),
                    (1, 0, 0),
                ] {
                    let (nx, ny, nz) = (px + dx, py + dy, pz + dz);
                    if ny < bot_y || ny > top_y || (nx - x).abs() + (nz - z).abs() > max_d {
                        continue;
                    }
                    let op = reg.opacity_of(self.get(nx, ny, nz));
                    let cost = if v == 15 && dy == -1 && op == 0 {
                        0
                    } else {
                        op.max(1)
                    };
                    let nv = v.saturating_sub(cost);
                    let hdist = (nx - x).abs() + (nz - z).abs() + (y - ny).max(0);
                    if i32::from(nv) > i32::from(s0) + hdist {
                        let ni = idx(nx, ny, nz);
                        if nv > grid[ni] {
                            grid[ni] = nv;
                            buckets[nv as usize].push((nx, ny, nz));
                        }
                    }
                }
            }
        }
        grid[idx(x, y, z)].max(s0)
    }
    pub fn out_of_h(&self, y: i32) -> bool {
        // `Level.isOutsideBuildHeight`: the *world* window. A feature may legitimately
        // write above the generator top (the End's end_city does), and
        // `BlockPlacement`/`WorldGenRegion` refuse by the level's build height.
        y < self.g.world_min_y || y >= self.g.world_min_y + self.g.world_height
    }
}

/// `MEGU_HM_DUMP=cx,cz`: print, for every column of one chunk, the three live
/// heightmaps a feature can read - `OCEAN_FLOOR`, `WORLD_SURFACE` and `MOTION_BLOCKING` -
/// followed by the same values for `MOTION_BLOCKING_NO_LEAVES`.
///
/// Why it lives here and not in `worldgen`: the answer is what `FC::heightmap` returns,
/// i.e. the live scan `heightmap_above` makes with the native `Heightmap.Types` predicate
/// (`BReg::heightmap_counts`) over the *feature-facing* block view (`FC::get`: writes,
/// then the carver layer, then terrain). `worldgen` may not reach for the generation
/// context, and computing the answer from the column tops plus `Gen::feature_height`
/// published the scan bound instead of the answer - a max-only tally that cannot see a
/// removal, a carver write, or a state its predicate rejects (a leaf above the floor).
///
/// The provenance of each number matters for a comparison against a saved chunk:
/// `--port-hm` in `tools/port_triage.py` dumps `OCEAN_FLOOR` the same way, and a saved
/// vanilla chunk's `Heightmaps` were maintained by `Heightmap.setBlock` on the very same
/// predicates (`dyy.a`), so the two are the same quantity.
pub fn hm_dump(spec: &str, populate: fn(&mut Gen, i32, i32)) {
    let p: Vec<i32> = spec.split(',').filter_map(|n| n.parse().ok()).collect();
    if p.len() != 2 {
        return;
    }
    let (cx, cz) = (p[0], p[1]);
    crate::worldgen::with_gen(|g| {
        // The feature layer's height a *running* world holds only exists once the chunks
        // around the column have been populated; reading before that returns terrain
        // heights and silently "proves" a difference.
        g.ensure_populated(cx, cz, populate, crate::worldgen::PopulateMode::Parallel);
        if g.cols(cx, cz).is_none() {
            return;
        }
        let mut fc = FC::new(g);
        for lz in 0..16i32 {
            for lx in 0..16i32 {
                let (x, z) = (cx * 16 + lx, cz * 16 + lz);
                let oc = fc.hm_oc(x, z);
                let ws = fc.hm_ws(x, z);
                let mb = fc.heightmap(HeightmapKind::MotionBlocking, x, z);
                let mbnl = fc.heightmap(HeightmapKind::MotionBlockingNoLeaves, x, z);
                eprintln!("HM {lx} {lz} {oc} {ws} {mb} {mbnl}");
            }
        }
    });
}

/// `MEGU_WG_DUMP_HM=<path>`: write the OCEAN_FLOOR height of every column of
/// the dumped region, 256 i32 per chunk in the block dump's chunk order.
///
/// Why: the kelp residual was attributed to "the two sides read a different
/// `getHeight(OCEAN_FLOOR)`", and a stored vanilla chunk carries its own heightmap,
/// so the attribution can be checked instead of assumed. It goes through the same
/// accessors a feature reads (`hm_oc`), which is the point: the raw column top and
/// the feature-facing value differ wherever the aquifer pushes a solid above the
/// noise surface.
///
/// `terrain_only` leaves the feature layer out, for telling the two apart.
pub fn heightmap_dump(path: &str, n: i32, ox: i32, oz: i32, terrain_only: bool) {
    let Some(out) = crate::worldgen::with_gen(|g| {
        let mut fc = FC::new(g);
        let mut out: Vec<u8> = Vec::new();
        for dz in 0..n {
            for dx in 0..n {
                let (cx, cz) = (ox + dx, oz + dz);
                for lz in 0..16 {
                    for lx in 0..16 {
                        let (x, z) = (cx * 16 + lx, cz * 16 + lz);
                        let h = if terrain_only {
                            fc.hm_oc_terrain(x, z)
                        } else {
                            fc.hm_oc(x, z)
                        };
                        out.extend_from_slice(&h.to_le_bytes());
                    }
                }
            }
        }
        out
    }) else {
        return;
    };
    match std::fs::write(path, &out) {
        Ok(()) => eprintln!(
            "[hmdump] {} chunks -> {} ({} bytes)",
            n * n,
            path,
            out.len()
        ),
        Err(e) => eprintln!("[hmdump] {path}: {e}"),
    }
}

// ---------- PERF-2a tests: FlatChunkWriteMap parity and cost ----------

#[cfg(test)]
#[test]
fn vertical_bands_cover_dimension_bounds_and_euclidean_sections() {
    assert_eq!(OVERWORLD_BUILD_BOUNDS.max_y_exclusive(), 320);
    assert!(OVERWORLD_BUILD_BOUNDS.contains_y(-64));
    assert!(OVERWORLD_BUILD_BOUNDS.contains_y(319));
    assert!(!OVERWORLD_BUILD_BOUNDS.contains_y(-65));
    assert!(!OVERWORLD_BUILD_BOUNDS.contains_y(320));
    assert_eq!(OVERWORLD_BUILD_BOUNDS.y_offset(-64), Some(0));
    assert_eq!(OVERWORLD_BUILD_BOUNDS.y_offset(319), Some(383));
    assert_eq!(OVERWORLD_BUILD_BOUNDS.y_offset(320), None);

    assert_eq!(NETHER_NOISE_BOUNDS.max_y_exclusive(), 128);
    assert_eq!(NETHER_STORAGE_BOUNDS.max_y_exclusive(), 256);
    assert_eq!(END_BUILD_BOUNDS.max_y_exclusive(), 256);
    assert_eq!(
        dimension_build_bounds(DimId::Overworld),
        OVERWORLD_BUILD_BOUNDS
    );
    assert_eq!(
        dimension_build_bounds(DimId::Nether),
        NETHER_STORAGE_BOUNDS
    );
    assert_eq!(dimension_build_bounds(DimId::End), END_BUILD_BOUNDS);
    for band in [NETHER_NOISE_BOUNDS, NETHER_STORAGE_BOUNDS, END_BUILD_BOUNDS] {
        assert_eq!(band.y_offset(band.min_y), Some(0));
        assert_eq!(
            band.y_offset(band.max_y_exclusive() - 1),
            Some(band.height as usize - 1)
        );
        assert_eq!(band.y_offset(band.max_y_exclusive()), None);
    }

    for (y, section) in [(-1, -1), (-16, -1), (-17, -2), (-64, -4), (0, 0), (16, 1)] {
        assert_eq!(VerticalBand::section_index(y), section, "y={y}");
    }
}

/// Deterministic xorshift64 for the parity driver and the bench workload.
#[cfg(test)]
fn perf2a_rng(seed: u64) -> impl FnMut() -> u64 {
    let mut s = seed | 1;
    move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    }
}

/// 50k mixed operations must produce exactly the observable behaviour of
/// `HashMap<(i32, i32, i32), u32>`: same `insert`/`remove` returns, same `get`/
/// `contains_key`/`len`, same key set on `iter`/`into_iter`, working
/// `Clone`/`PartialEq`/`clear`/`FromIterator`, and a materialised `&HashMap`
/// deref that stays live under later writes.
#[cfg(test)]
#[test]
fn perf2a_flat_wr_differential_parity() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    let mut rng = perf2a_rng(0x9E37_79B9_7F4A_7C15);
    let mut flat = FlatChunkWriteMap::new();
    // Anchor on chunk (0,0): in-window x,z in -16..=31, within the build band.
    flat.anchor_window(0, 0);
    let mut map: HashMap<(i32, i32, i32), u32> = HashMap::new();

    for i in 0..50_000u64 {
        let r = rng();
        // ~64% in-window, ~8% window edge, ~8% negative in-window,
        // ~10% out-of-window x/z, ~5% out-of-range y, ~5% negative far.
        let (x, y, z) = match r % 100 {
            0..=63 => (
                ((r >> 8) % 48) as i32 - 16,
                OVERWORLD_BUILD_BOUNDS.min_y
                    + ((r >> 16) % OVERWORLD_BUILD_BOUNDS.height as u64) as i32,
                ((r >> 32) % 48) as i32 - 16,
            ),
            64..=71 => (
                (((r >> 8) % 3) as i32 - 1) * 16 + ((r >> 16) % 16) as i32,
                OVERWORLD_BUILD_BOUNDS.min_y
                    + ((r >> 32) % OVERWORLD_BUILD_BOUNDS.height as u64) as i32,
                (((r >> 40) % 3) as i32 - 1) * 16 + ((r >> 48) % 16) as i32,
            ),
            72..=79 => (
                -(((r >> 8) % 32) as i32),
                OVERWORLD_BUILD_BOUNDS.min_y
                    + ((r >> 16) % OVERWORLD_BUILD_BOUNDS.height as u64) as i32,
                -(((r >> 32) % 32) as i32),
            ),
            80..=89 => (
                ((r >> 8) % 2000) as i32 - 1000,
                OVERWORLD_BUILD_BOUNDS.min_y
                    + ((r >> 16) % OVERWORLD_BUILD_BOUNDS.height as u64) as i32,
                ((r >> 32) % 2000) as i32 - 1000,
            ),
            90..=94 => (
                ((r >> 8) % 48) as i32 - 16,
                -200 + ((r >> 16) % 700) as i32,
                ((r >> 32) % 48) as i32 - 16,
            ),
            _ => (
                -(((r >> 8) % 4000) as i32),
                OVERWORLD_BUILD_BOUNDS.min_y
                    + ((r >> 16) % OVERWORLD_BUILD_BOUNDS.height as u64) as i32,
                -(((r >> 32) % 4000) as i32),
            ),
        };
        // A rare sentinel write proves the u32::MAX overflow routing.
        let st = if i % 997 == 0 {
            u32::MAX
        } else {
            ((r >> 40) % 4096) as u32
        };
        match r % 13 {
            0 => assert_eq!(
                map.remove(&(x, y, z)),
                flat.remove(&(x, y, z)),
                "remove {x},{y},{z}"
            ),
            _ => assert_eq!(
                map.insert((x, y, z), st),
                flat.insert((x, y, z), st),
                "insert {x},{y},{z}"
            ),
        }
        if i % 641 == 0 {
            assert_eq!(map.len(), flat.len());
            assert_eq!(map.get(&(x, y, z)), flat.get(&(x, y, z)));
            assert_eq!(map.contains_key(&(x, y, z)), flat.contains_key(&(x, y, z)));
        }
    }

    assert_eq!(map.len(), flat.len());
    assert_eq!(map.is_empty(), flat.is_empty());
    let mut a: Vec<_> = flat.iter().map(|(&k, &v)| (k, v)).collect();
    a.sort();
    let mut b: Vec<_> = map.iter().map(|(&k, &v)| (k, v)).collect();
    b.sort();
    assert_eq!(a, b, "iterated key set must equal the HashMap's");
    let mut ka: Vec<_> = flat.keys().copied().collect();
    ka.sort();
    let mut kb: Vec<_> = map.keys().copied().collect();
    kb.sort();
    assert_eq!(ka, kb);

    let clone = flat.clone();
    assert!(clone == flat);
    assert!(flat != FlatChunkWriteMap::new() || flat.is_empty());

    // Consuming iteration yields the same key set.
    let consumed: HashMap<_, _> = flat.clone().into_iter().collect();
    assert_eq!(consumed, map);
    let rebuilt: FlatChunkWriteMap = map.iter().map(|(&k, &v)| (k, v)).collect();
    assert!(rebuilt == flat);

    // The `&HashMap` compatibility view materialises complete contents, then
    // keeps answering as the map mutates (sha helpers rely on it).
    {
        let hv: &HashMap<(i32, i32, i32), u32> = &flat;
        assert_eq!(hv.len(), map.len());
    }
    let sentinel_key = (5_000, 64, -5_000);
    flat.insert(sentinel_key, 7);
    {
        let hv: &HashMap<(i32, i32, i32), u32> = &flat;
        assert_eq!(hv.get(&sentinel_key), Some(&7));
        assert_eq!(hv.len(), map.len() + 1);
    }

    // `&mut HashMap` deref mutations land in the map: `mem::take` semantics.
    {
        let hm: &mut HashMap<(i32, i32, i32), u32> = &mut flat;
        let took = std::mem::take(hm);
        assert_eq!(took.len(), map.len() + 1);
    }
    assert!(flat.is_empty());
    flat.insert((1, 2, 3), 9);
    assert_eq!(flat.get(&(1, 2, 3)), Some(&9));

    let mut cleared = flat.clone();
    cleared.clear();
    assert!(cleared.is_empty());
    assert_eq!(cleared.len(), 0);
}

/// After materialisation the view must stay authoritative across every op:
/// a `Deref` snapshot plus later writes/removes/iter must still agree with a
/// plain `HashMap` run through the same sequence.
#[cfg(test)]
#[test]
fn perf2a_flat_wr_view_stays_authoritative() {
    let mut rng = perf2a_rng(0xB529_7A4D_B529_7A4D);
    let mut flat = FlatChunkWriteMap::new();
    flat.anchor_window(0, 0);
    let mut map: HashMap<(i32, i32, i32), u32> = HashMap::new();
    for _ in 0..2_000 {
        let r = rng();
        let k = (
            ((r >> 8) % 48) as i32 - 16,
            OVERWORLD_BUILD_BOUNDS.min_y
                + ((r >> 16) % OVERWORLD_BUILD_BOUNDS.height as u64) as i32,
            ((r >> 32) % 48) as i32 - 16,
        );
        flat.insert(k, (r % 4096) as u32);
        map.insert(k, (r % 4096) as u32);
    }
    // Materialise, then mutate through both paths.
    {
        let hv: &HashMap<(i32, i32, i32), u32> = &flat;
        assert_eq!(hv.len(), map.len());
    }
    for _ in 0..1_000 {
        let r = rng();
        let k = (
            ((r >> 8) % 64) as i32 - 32,
            OVERWORLD_BUILD_BOUNDS.min_y
                + ((r >> 16) % OVERWORLD_BUILD_BOUNDS.height as u64) as i32,
            ((r >> 32) % 64) as i32 - 32,
        );
        if r.is_multiple_of(11) {
            flat.remove(&k);
            map.remove(&k);
        } else {
            flat.insert(k, (r % 8192) as u32);
            map.insert(k, (r % 8192) as u32);
        }
    }
    {
        let hv: &HashMap<(i32, i32, i32), u32> = &flat;
        assert_eq!(hv.len(), map.len());
    }
    let mut a: Vec<_> = flat.iter().map(|(&k, &v)| (k, v)).collect();
    a.sort();
    let mut b: Vec<_> = map.iter().map(|(&k, &v)| (k, v)).collect();
    b.sort();
    assert_eq!(a, b);
}

/// Micro-bench: an ore-vein-shaped workload of ~60k writes plus read-backs,
/// measuring the flat window against the `HashMap` it replaces. The numbers
/// are printed (not asserted) so the check stays stable across hardware; the
/// correctness of every written cell *is* asserted.
#[test]
fn perf2a_flat_wr_ore_vein_bench() {
    // Touches process-global server state; serialized on the world guard.

    let _guard = crate::world_guard();

    use std::hint::black_box;
    use std::time::Instant;

    // Clustered ore-vein cells: ~30 veins of ~2,000 writes inside a 3x3
    // chunk window, with ~20% read-backs of already-written cells.
    let mut rng = perf2a_rng(0xD1B5_4A32_D1B5_4A32);
    let mut cells: Vec<(i32, i32, i32)> = Vec::with_capacity(60_000);
    let mut reads: Vec<(i32, i32, i32)> = Vec::with_capacity(12_000);
    for v in 0..30 {
        let (bx, by, bz) = (
            ((rng() % 40) as i32) - 12,
            -40 + (rng() % 200) as i32,
            ((rng() % 40) as i32) - 12,
        );
        for _ in 0..2_000 {
            let r = rng();
            let k = (
                bx + ((r >> 8) % 11) as i32 - 5,
                by + ((r >> 16) % 11) as i32 - 5,
                bz + ((r >> 32) % 11) as i32 - 5,
            );
            cells.push(k);
            if r.is_multiple_of(5) && !cells.is_empty() {
                reads.push(cells[(r as usize) % cells.len()]);
            }
        }
        let _ = v;
    }

    let mut flat = FlatChunkWriteMap::new();
    flat.anchor_window(0, 0);
    let t0 = Instant::now();
    for &k in &cells {
        black_box(flat.insert(k, 42));
    }
    let flat_ins = t0.elapsed();
    let t0 = Instant::now();
    let mut acc = 0u64;
    for &k in &reads {
        acc += flat.get(&k).copied().unwrap_or(0) as u64;
    }
    let flat_get = t0.elapsed();

    let mut map: HashMap<(i32, i32, i32), u32> = HashMap::new();
    let t0 = Instant::now();
    for &k in &cells {
        black_box(map.insert(k, 42));
    }
    let map_ins = t0.elapsed();
    let t0 = Instant::now();
    let mut acc2 = 0u64;
    for &k in &reads {
        acc2 += map.get(&k).copied().unwrap_or(0) as u64;
    }
    let map_get = t0.elapsed();
    assert_eq!(acc, acc2);

    let mut a: Vec<_> = flat.iter().map(|(&k, &v)| (k, v)).collect();
    a.sort();
    let mut b: Vec<_> = map.iter().map(|(&k, &v)| (k, v)).collect();
    b.sort();
    assert_eq!(a, b);

    let flat_ip = flat_ins.as_nanos() as f64 / cells.len() as f64;
    let map_ip = map_ins.as_nanos() as f64 / cells.len() as f64;
    let flat_gp = flat_get.as_nanos() as f64 / reads.len() as f64;
    let map_gp = map_get.as_nanos() as f64 / reads.len() as f64;
    eprintln!(
        "perf2a ore-vein workload: {} cells ({} unique), {} reads\n\
         \x20 insert: flat {flat_ins:?} ({flat_ip:.1} ns/op)  hashmap {map_ins:?} ({map_ip:.1} ns/op)  speedup {:.2}x\n\
         \x20 get:    flat {flat_get:?} ({flat_gp:.1} ns/op)  hashmap {map_get:?} ({map_gp:.1} ns/op)  speedup {:.2}x",
        cells.len(),
        a.len(),
        reads.len(),
        map_ip / flat_ip,
        map_gp / flat_gp,
    );
}
