// SPDX-License-Identifier: LGPL-3.0-or-later

//! Dense per-section feature/carver block-state override bucket for one chunk column.
//!
//! Replaces `CoordMap<u32, u32>` (HashMap-of-HashMaps) in `Gen::feat_c` and `PopReadView::feat_c`:
//! - `get(k)` is a 1-bit `sec_mask` check + direct `sections[s][cell]` load (zero hashing).
//! - `insert(k, st)` and `merge_section_owned` write directly into lazy `[u32; 4096]` arrays
//!   allocated only for sections touched by carvers/features, eliminating HashMap resizing and
//!   per-cell probing during ore/tree/surface/promotion/skylight passes.
//! - Out-of-range section indices (`>= FEAT_MAX_SECTIONS`) and the sentinel value `FEAT_EMPTY`
//!   route to `overflow`, preserving 100% bit-exact isomorphism with `Map<u32, u32>`.

use megu_core::coords::CoordMap;
use std::fmt;

/// Sentinel value marking an unwritten cell in a dense section array.
pub const FEAT_EMPTY: u32 = u32::MAX;

/// Batch handed by an owned dense write map to `PopReadView::feat_write_flat_map_owned`.
pub enum ChunkWriteBatch<'a> {
    DenseSections(&'a mut Vec<(usize, Box<[u32; 4096]>)>),
    Pairs(&'a [(u32, u32)]),
}

/// Group sparse `((x, y, z), state)` writes by chunk `(cx, cz)` and packed cell key.
pub fn emit_packed_write_iter(
    iter: impl Iterator<Item = ((i32, i32, i32), u32)>,
    min_y: i32,
    top: i32,
    gen_min_y: i32,
    f: &mut impl FnMut((i32, i32), &[(u32, u32)]),
) {
    let mut ov: Vec<((i32, i32), Vec<(u32, u32)>)> = Vec::new();
    for ((x, y, z), st) in iter {
        if y < min_y || y >= top {
            continue;
        }
        let ck = (x >> 4, z >> 4);
        let k = ((y - gen_min_y) as u32) << 8 | (((z & 15) as u32) << 4) | (x & 15) as u32;
        if let Some((_, list)) = ov.iter_mut().find(|(c, _)| *c == ck) {
            list.push((k, st));
        } else {
            ov.push((ck, vec![(k, st)]));
        }
    }
    for (ck, list) in &ov {
        f(*ck, list);
    }
}

/// Drain a 3x3 chunk x `wr_y_sections` dense write table into per-chunk `ChunkWriteBatch`es.
#[allow(clippy::too_many_arguments)]
pub fn drain_dense_write_window<const WR_SECTIONS: usize>(
    anchor: (i32, i32),
    wr_y_sections: usize,
    dense_min_y: i32,
    sections: &mut [Option<Box<[u32; 4096]>>; WR_SECTIONS],
    touched: &mut Vec<u16>,
    overflow: &mut std::collections::HashMap<(i32, i32, i32), u32>,
    min_y: i32,
    top: i32,
    gen_min_y: i32,
    f: &mut impl FnMut((i32, i32), ChunkWriteBatch<'_>),
) {
    let (ax, az) = anchor;
    let mut per_chunk: [Vec<(usize, Box<[u32; 4096]>)>; 9] = std::array::from_fn(|_| Vec::new());
    let mut clipped: [Vec<(u32, u32)>; 9] = std::array::from_fn(|_| Vec::new());
    for si in touched.drain(..) {
        let Some(arr) = sections[si as usize].take() else {
            continue;
        };
        let chunk = (si as usize) / wr_y_sections;
        let sec_y = (si as usize) % wr_y_sections;
        let y_sec = dense_min_y + (sec_y as i32) * 16;
        if y_sec + 16 <= min_y || y_sec >= top {
            continue;
        }
        if y_sec >= min_y
            && y_sec + 16 <= top
            && y_sec >= gen_min_y
            && ((y_sec - gen_min_y) & 15) == 0
        {
            let target_s = ((y_sec - gen_min_y) >> 4) as usize;
            if target_s < FEAT_MAX_SECTIONS {
                per_chunk[chunk].push((target_s, arr));
                continue;
            }
        }
        for (i, &st) in arr.iter().enumerate() {
            if st == FEAT_EMPTY {
                continue;
            }
            let y = y_sec + ((i >> 8) as i32);
            if y >= min_y && y < top {
                let k = ((y - gen_min_y) as u32) << 8 | ((i & 0xff) as u32);
                clipped[chunk].push((k, st));
            }
        }
    }
    for chunk in 0..9usize {
        let ck = (ax + (chunk % 3) as i32 - 1, az + (chunk / 3) as i32 - 1);
        if !per_chunk[chunk].is_empty() {
            f(ck, ChunkWriteBatch::DenseSections(&mut per_chunk[chunk]));
        }
        if !clipped[chunk].is_empty() {
            f(ck, ChunkWriteBatch::Pairs(&clipped[chunk]));
        }
    }
    if !overflow.is_empty() {
        let mut emit = |ck, pairs: &[(u32, u32)]| f(ck, ChunkWriteBatch::Pairs(pairs));
        emit_packed_write_iter(overflow.drain(), min_y, top, gen_min_y, &mut emit);
    }
}

/// Dense section capacity per chunk column (`32 * 16 = 512` blocks height, covering
/// Overworld `-64..320` (24), Nether `0..128` (8), and End `0..256` (16)).
pub const FEAT_MAX_SECTIONS: usize = 32;

/// Dense per-section override store for a single chunk `(cx, cz)`, keyed by
/// `k = ((y - min_y) as u32) << 8 | ((z & 15) as u32) << 4 | (x & 15) as u32`.
#[derive(Clone)]
pub struct FeatBucket {
    /// Bit `s` is set iff `sections[s]` is `Some` and has at least one written cell.
    sec_mask: u64,
    /// Lazily allocated dense `[u32; 4096]` section overlays; untouched cells hold `FEAT_EMPTY`.
    sections: [Option<Box<[u32; 4096]>>; FEAT_MAX_SECTIONS],
    /// Rare fallback for section indices `>= FEAT_MAX_SECTIONS` or sentinel `FEAT_EMPTY` values.
    overflow: CoordMap<u32, u32>,
    /// Total live entries across `sections` and `overflow`.
    len: usize,
}

impl Default for FeatBucket {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for FeatBucket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FeatBucket")
            .field("len", &self.len)
            .field("sec_mask", &format_args!("{:#x}", self.sec_mask))
            .field("overflow_len", &self.overflow.len())
            .finish()
    }
}

impl PartialEq for FeatBucket {
    fn eq(&self, other: &Self) -> bool {
        if self.len != other.len
            || self.sec_mask != other.sec_mask
            || self.overflow != other.overflow
        {
            return false;
        }
        let mut mask = self.sec_mask;
        while mask != 0 {
            let s = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            if self.sections[s] != other.sections[s] {
                return false;
            }
        }
        true
    }
}

impl Eq for FeatBucket {}

impl FeatBucket {
    #[inline]
    pub fn new() -> Self {
        Self {
            sec_mask: 0,
            sections: std::array::from_fn(|_| None),
            overflow: CoordMap::default(),
            len: 0,
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn sec_mask(&self) -> u64 {
        self.sec_mask
    }

    /// API compatibility no-op: dense sections allocate lazily on first write to each section.
    #[inline]
    pub fn reserve(&mut self, _additional: usize) {}

    #[inline]
    pub fn contains_key(&self, k: u32) -> bool {
        self.get(k).is_some()
    }

    /// Direct O(1) lookup with zero hashing on the hot path.
    #[inline]
    pub fn get(&self, k: u32) -> Option<u32> {
        let s = (k >> 12) as usize;
        if s < FEAT_MAX_SECTIONS {
            if (self.sec_mask & (1u64 << s)) != 0 {
                if let Some(sec) = &self.sections[s] {
                    let v = sec[(k & 0xfff) as usize];
                    if v != FEAT_EMPTY {
                        return Some(v);
                    }
                }
            }
            if self.overflow.is_empty() {
                return None;
            }
        }
        self.overflow.get(&k).copied()
    }

    /// Direct O(1) insert with zero hashing on the hot path.
    #[inline]
    pub fn insert(&mut self, k: u32, st: u32) {
        let s = (k >> 12) as usize;
        if s < FEAT_MAX_SECTIONS && st != FEAT_EMPTY {
            if !self.overflow.is_empty() && self.overflow.remove(&k).is_some() {
                self.len -= 1;
            }
            let sec = self.sections[s].get_or_insert_with(|| Box::new([FEAT_EMPTY; 4096]));
            self.sec_mask |= 1u64 << s;
            let slot = &mut sec[(k & 0xfff) as usize];
            if *slot == FEAT_EMPTY {
                self.len += 1;
            }
            *slot = st;
            return;
        }
        if s < FEAT_MAX_SECTIONS && (self.sec_mask & (1u64 << s)) != 0 {
            if let Some(sec) = &mut self.sections[s] {
                let slot = &mut sec[(k & 0xfff) as usize];
                if *slot != FEAT_EMPTY {
                    *slot = FEAT_EMPTY;
                    self.len -= 1;
                }
            }
        }
        if self.overflow.insert(k, st).is_none() {
            self.len += 1;
        }
    }

    /// Dense slice for section index `s` (`0..FEAT_MAX_SECTIONS`), if touched.
    #[inline]
    pub fn section_slice(&self, s: usize) -> Option<&[u32; 4096]> {
        if s < FEAT_MAX_SECTIONS && (self.sec_mask & (1u64 << s)) != 0 {
            self.sections[s].as_deref()
        } else {
            None
        }
    }

    /// `true` if any written cell could fall inside `[first, first + 4096)`.
    #[inline]
    pub fn may_affect_section(&self, first: u32) -> bool {
        if self.len == 0 {
            return false;
        }
        if (first & 0xfff) == 0 {
            let s = (first >> 12) as usize;
            if s < FEAT_MAX_SECTIONS {
                return (self.sec_mask & (1u64 << s)) != 0 || !self.overflow.is_empty();
            }
        }
        true
    }

    /// Overlay all entries in `[first, first + 4096)` onto `dst`. Returns `true` if any cell changed.
    pub fn apply_to_section(&self, first: u32, dst: &mut [u32; 4096]) -> bool {
        if !self.may_affect_section(first) {
            return false;
        }
        let mut changed = false;
        if (first & 0xfff) == 0 {
            let s = (first >> 12) as usize;
            if let Some(src) = self.section_slice(s) {
                for i in 0..4096usize {
                    let st = src[i];
                    if st != FEAT_EMPTY {
                        dst[i] = st;
                        changed = true;
                    }
                }
            }
            if !self.overflow.is_empty() {
                for (&k, &st) in &self.overflow {
                    let idx = k.wrapping_sub(first) as usize;
                    if idx < 4096 {
                        dst[idx] = st;
                        changed = true;
                    }
                }
            }
            return changed;
        }
        // Unaligned `first`: rare fallback scanning touched sections overlapping `[first, first+4096)`.
        for (k, st) in self.iter() {
            let idx = k.wrapping_sub(first) as usize;
            if idx < 4096 {
                dst[idx] = st;
                changed = true;
            }
        }
        changed
    }

    /// Visit every touched dense section `(section_index, &[u32; 4096])` in ascending section order.
    #[inline]
    pub fn for_each_section(&self, mut f: impl FnMut(usize, &[u32; 4096])) {
        let mut mask = self.sec_mask;
        while mask != 0 {
            let s = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            if let Some(sec) = self.sections[s].as_deref() {
                f(s, sec);
            }
        }
    }

    /// Visit every overflow entry `(k, st)`.
    #[inline]
    pub fn for_each_overflow(&self, mut f: impl FnMut(u32, u32)) {
        if !self.overflow.is_empty() {
            for (&k, &st) in &self.overflow {
                f(k, st);
            }
        }
    }

    /// Absorb an owned dense `[u32; 4096]` section array (`FEAT_EMPTY` = empty cell) straight from
    /// `FlatChunkWriteMap` into section `s` with zero hashing — and zero 16KB copy/allocation when
    /// `self.sections[s]` is not yet populated.
    pub fn merge_section_owned(
        &mut self,
        s: usize,
        src: Box<[u32; 4096]>,
        lum_of: Option<&dyn Fn(u32) -> u8>,
        emitters: &mut Vec<u32>,
    ) {
        let base = (s as u32) << 12;
        if s >= FEAT_MAX_SECTIONS {
            for (i, &st) in src.iter().enumerate() {
                if st != FEAT_EMPTY {
                    let k = base | (i as u32);
                    self.insert(k, st);
                    if st != 0 && lum_of.is_some_and(|f| f(st) > 0) {
                        emitters.push(k);
                    }
                }
            }
            return;
        }
        let has_overflow = !self.overflow.is_empty();
        if let Some(dst) = self.sections[s].as_deref_mut() {
            let mut added = 0usize;
            if let Some(f) = lum_of {
                for i in 0..4096usize {
                    let st = src[i];
                    if st != FEAT_EMPTY {
                        if has_overflow && self.overflow.remove(&(base | (i as u32))).is_some() {
                            self.len -= 1;
                        }
                        if dst[i] == FEAT_EMPTY {
                            added += 1;
                        }
                        dst[i] = st;
                        if st != 0 && f(st) > 0 {
                            emitters.push(base | (i as u32));
                        }
                    }
                }
            } else {
                for i in 0..4096usize {
                    let st = src[i];
                    if st != FEAT_EMPTY {
                        if has_overflow && self.overflow.remove(&(base | (i as u32))).is_some() {
                            self.len -= 1;
                        }
                        if dst[i] == FEAT_EMPTY {
                            added += 1;
                        }
                        dst[i] = st;
                    }
                }
            }
            self.len += added;
            return;
        }
        // Target section is empty: count live cells & record emitters, then move `src` directly.
        let mut added = 0usize;
        if let Some(f) = lum_of {
            for (i, &st) in src.iter().enumerate() {
                if st != FEAT_EMPTY {
                    if has_overflow && self.overflow.remove(&(base | (i as u32))).is_some() {
                        self.len -= 1;
                    }
                    added += 1;
                    if st != 0 && f(st) > 0 {
                        emitters.push(base | (i as u32));
                    }
                }
            }
        } else {
            for (i, &st) in src.iter().enumerate() {
                if st != FEAT_EMPTY {
                    if has_overflow && self.overflow.remove(&(base | (i as u32))).is_some() {
                        self.len -= 1;
                    }
                    added += 1;
                }
            }
        }
        if added > 0 {
            self.sections[s] = Some(src);
            self.sec_mask |= 1u64 << s;
            self.len += added;
        }
    }

    /// Zero-allocation iterator over all `(k, st)` pairs in the bucket.
    #[inline]
    pub fn iter(&self) -> FeatBucketIter<'_> {
        FeatBucketIter {
            bucket: self,
            rem_mask: self.sec_mask,
            cur_sec: 0,
            cur_idx: 4096,
            overflow: self.overflow.iter(),
        }
    }
}

impl<'a> IntoIterator for &'a FeatBucket {
    type Item = (u32, u32);
    type IntoIter = FeatBucketIter<'a>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

pub struct FeatBucketIter<'a> {
    bucket: &'a FeatBucket,
    rem_mask: u64,
    cur_sec: usize,
    cur_idx: usize,
    overflow: std::collections::hash_map::Iter<'a, u32, u32>,
}

impl<'a> Iterator for FeatBucketIter<'a> {
    type Item = (u32, u32);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if self.cur_idx < 4096 {
                if let Some(sec) = self.bucket.sections[self.cur_sec].as_deref() {
                    while self.cur_idx < 4096 {
                        let i = self.cur_idx;
                        self.cur_idx += 1;
                        let st = sec[i];
                        if st != FEAT_EMPTY {
                            return Some((((self.cur_sec as u32) << 12) | (i as u32), st));
                        }
                    }
                } else {
                    self.cur_idx = 4096;
                }
            }
            if self.rem_mask != 0 {
                let s = self.rem_mask.trailing_zeros() as usize;
                self.rem_mask &= self.rem_mask - 1;
                self.cur_sec = s;
                self.cur_idx = 0;
                continue;
            }
            return self.overflow.next().map(|(&k, &st)| (k, st));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn feat_bucket_matches_hashmap_across_dense_overflow_and_sentinel() {
        let mut fb = FeatBucket::new();
        let mut ref_map: HashMap<u32, u32> = HashMap::new();
        let cases = [
            (0u32, 1u32),
            (4095, 42),
            ((15 << 12) | 123, 77),
            ((31 << 12) | 4095, 99),
            ((32 << 12) | 7, 123),       // overflow section >= 32
            ((2 << 12) | 5, FEAT_EMPTY), // sentinel value -> overflow
            ((2 << 12) | 5, 17),         // overwrite sentinel with dense value
            ((2 << 12) | 6, 18),
            ((2 << 12) | 6, FEAT_EMPTY), // overwrite dense value with sentinel
        ];
        for (k, st) in cases {
            fb.insert(k, st);
            ref_map.insert(k, st);
            assert_eq!(fb.len(), ref_map.len());
            for (&rk, &rv) in &ref_map {
                assert_eq!(fb.get(rk), Some(rv), "key {rk}");
            }
        }
        let mut got: Vec<(u32, u32)> = fb.iter().collect();
        let mut want: Vec<(u32, u32)> = ref_map.into_iter().collect();
        got.sort_unstable();
        want.sort_unstable();
        assert_eq!(got, want);
    }

    #[test]
    fn merge_section_owned_and_apply_to_section_exact() {
        let mut fb = FeatBucket::new();
        let mut sec = Box::new([FEAT_EMPTY; 4096]);
        sec[10] = 5;
        sec[2048] = 9;
        let mut emitters = Vec::new();
        fb.merge_section_owned(3, sec, None, &mut emitters);
        assert_eq!(fb.len(), 2);
        assert_eq!(fb.get((3 << 12) | 10), Some(5));
        assert_eq!(fb.get((3 << 12) | 2048), Some(9));
        assert_eq!(fb.get((3 << 12) | 11), None);

        let mut sec2 = Box::new([FEAT_EMPTY; 4096]);
        sec2[10] = 11; // overwrite existing
        sec2[4000] = 13; // new cell
        fb.merge_section_owned(3, sec2, None, &mut emitters);
        assert_eq!(fb.len(), 3);
        assert_eq!(fb.get((3 << 12) | 10), Some(11));
        assert_eq!(fb.get((3 << 12) | 4000), Some(13));

        let mut dst = [1u32; 4096];
        assert!(!fb.apply_to_section(2 << 12, &mut dst));
        assert!(fb.apply_to_section(3 << 12, &mut dst));
        assert_eq!(dst[10], 11);
        assert_eq!(dst[2048], 9);
        assert_eq!(dst[4000], 13);
        assert_eq!(dst[0], 1);
    }
}
