// SPDX-License-Identifier: LGPL-3.0-or-later
//! Zero-hash, bitmask-indexed container and inventory slot map.
//!
//! Every vanilla inventory and container addresses dense small integer slot
//! indices (`0..64`: player inventory `0..=45`, double chest `0..54`, hopper
//! `0..5`, furnace `0..3`, shulker `0..27`, crafting grid `1..=9`). Storing
//! those in a `HashMap<i16, V>` pays hash-table bucket allocation and hashing
//! on every slot read/write and yields non-deterministic iteration order.
//!
//! [`SlotGrid<V>`] indexes slots `0..64` with a single `u64` presence bitmask
//! and a densely packed ascending `Vec<(i16, V)>`: lookup is a 2-instruction
//! `(mask & (bit - 1)).count_ones()` rank computation, an empty grid allocates
//! zero heap bytes, equality is O(N) slice comparison, and iteration is always
//! deterministic in ascending slot order. Rare out-of-range slots (such as
//! vanilla playerdata NBT slots `100..=103` and `-106`) spill seamlessly into
//! a small sorted overflow vector.

use std::iter::FromIterator;
use std::ops::Index;

/// Bitmask-indexed map keyed by `i16` slot index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotGrid<V> {
    mask: u64,
    inline: Vec<(i16, V)>,
    overflow: Vec<(i16, V)>,
}

impl<V> Default for SlotGrid<V> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl<V> SlotGrid<V> {
    /// Creates an empty slot grid with zero heap allocation.
    #[inline]
    pub const fn new() -> Self {
        Self {
            mask: 0,
            inline: Vec::new(),
            overflow: Vec::new(),
        }
    }

    /// Creates an empty slot grid with pre-reserved inline capacity.
    #[inline]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            mask: 0,
            inline: Vec::with_capacity(capacity.min(64)),
            overflow: Vec::new(),
        }
    }

    #[inline]
    fn inline_bit(slot: i16) -> Option<u64> {
        if (0..64).contains(&slot) {
            Some(1u64 << (slot as u32))
        } else {
            None
        }
    }

    #[inline]
    fn inline_rank(mask: u64, bit: u64) -> usize {
        (mask & (bit - 1)).count_ones() as usize
    }

    /// Returns the number of populated slots.
    #[inline]
    pub fn len(&self) -> usize {
        self.inline.len() + self.overflow.len()
    }

    /// Returns `true` if no slots are populated.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.mask == 0 && self.overflow.is_empty()
    }

    /// Removes all entries without releasing allocated capacity.
    #[inline]
    pub fn clear(&mut self) {
        self.mask = 0;
        self.inline.clear();
        self.overflow.clear();
    }

    /// Returns `true` if `slot` is present.
    #[inline]
    pub fn contains_key(&self, slot: &i16) -> bool {
        if let Some(bit) = Self::inline_bit(*slot) {
            (self.mask & bit) != 0
        } else {
            self.overflow
                .binary_search_by_key(slot, |(k, _)| *k)
                .is_ok()
        }
    }

    /// Returns a shared reference to the value at `slot`.
    #[inline]
    pub fn get(&self, slot: &i16) -> Option<&V> {
        if let Some(bit) = Self::inline_bit(*slot) {
            if (self.mask & bit) == 0 {
                return None;
            }
            let idx = Self::inline_rank(self.mask, bit);
            self.inline.get(idx).map(|(_, v)| v)
        } else {
            let idx = self
                .overflow
                .binary_search_by_key(slot, |(k, _)| *k)
                .ok()?;
            self.overflow.get(idx).map(|(_, v)| v)
        }
    }

    /// Returns a mutable reference to the value at `slot`.
    #[inline]
    pub fn get_mut(&mut self, slot: &i16) -> Option<&mut V> {
        if let Some(bit) = Self::inline_bit(*slot) {
            if (self.mask & bit) == 0 {
                return None;
            }
            let idx = Self::inline_rank(self.mask, bit);
            self.inline.get_mut(idx).map(|(_, v)| v)
        } else {
            let idx = self
                .overflow
                .binary_search_by_key(slot, |(k, _)| *k)
                .ok()?;
            self.overflow.get_mut(idx).map(|(_, v)| v)
        }
    }

    /// Inserts `(slot, value)`, returning the previous value if present.
    #[inline]
    pub fn insert(&mut self, slot: i16, value: V) -> Option<V> {
        if let Some(bit) = Self::inline_bit(slot) {
            let idx = Self::inline_rank(self.mask, bit);
            if (self.mask & bit) != 0 {
                return self
                    .inline
                    .get_mut(idx)
                    .map(|(_, existing)| std::mem::replace(existing, value));
            }
            self.mask |= bit;
            self.inline.insert(idx, (slot, value));
            None
        } else {
            match self.overflow.binary_search_by_key(&slot, |(k, _)| *k) {
                Ok(idx) => self
                    .overflow
                    .get_mut(idx)
                    .map(|(_, existing)| std::mem::replace(existing, value)),
                Err(idx) => {
                    self.overflow.insert(idx, (slot, value));
                    None
                }
            }
        }
    }

    /// Removes `slot`, returning its value if present.
    #[inline]
    pub fn remove(&mut self, slot: &i16) -> Option<V> {
        if let Some(bit) = Self::inline_bit(*slot) {
            if (self.mask & bit) == 0 {
                return None;
            }
            let idx = Self::inline_rank(self.mask, bit);
            self.mask &= !bit;
            Some(self.inline.remove(idx).1)
        } else {
            let idx = self
                .overflow
                .binary_search_by_key(slot, |(k, _)| *k)
                .ok()?;
            Some(self.overflow.remove(idx).1)
        }
    }

    /// Retains only slots for which `f(&slot, &mut value)` returns `true`.
    pub fn retain<F>(&mut self, mut f: F)
    where
        F: FnMut(&i16, &mut V) -> bool,
    {
        let mut new_mask = 0u64;
        self.inline.retain_mut(|(k, v)| {
            let keep = f(k, v);
            if keep {
                new_mask |= 1u64 << (*k as u32);
            }
            keep
        });
        self.mask = new_mask;
        self.overflow.retain_mut(|(k, v)| f(k, v));
    }

    /// Gets the given slot's corresponding entry for in-place manipulation.
    #[inline]
    pub fn entry(&mut self, slot: i16) -> Entry<'_, V> {
        if let Some(bit) = Self::inline_bit(slot) {
            let idx = Self::inline_rank(self.mask, bit);
            if (self.mask & bit) != 0 {
                Entry::Occupied(OccupiedEntry {
                    grid: self,
                    loc: EntryLoc::Inline { bit, idx },
                })
            } else {
                Entry::Vacant(VacantEntry {
                    grid: self,
                    slot,
                    loc: EntryLoc::Inline { bit, idx },
                })
            }
        } else {
            match self.overflow.binary_search_by_key(&slot, |(k, _)| *k) {
                Ok(idx) => Entry::Occupied(OccupiedEntry {
                    grid: self,
                    loc: EntryLoc::Overflow { idx },
                }),
                Err(idx) => Entry::Vacant(VacantEntry {
                    grid: self,
                    slot,
                    loc: EntryLoc::Overflow { idx },
                }),
            }
        }
    }

    /// Iterates over `(&slot, &value)` pairs in deterministic order (inline
    /// slots `0..64` ascending, followed by overflow slots ascending).
    #[inline]
    pub fn iter(&self) -> impl Iterator<Item = (&i16, &V)> {
        self.inline
            .iter()
            .chain(self.overflow.iter())
            .map(|(k, v)| (k, v))
    }

    /// Iterates over `(&slot, &mut value)` pairs in deterministic order.
    #[inline]
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&i16, &mut V)> {
        self.inline
            .iter_mut()
            .chain(self.overflow.iter_mut())
            .map(|(k, v)| (&*k, v))
    }

    /// Iterates over populated slot indices.
    #[inline]
    pub fn keys(&self) -> impl Iterator<Item = &i16> {
        self.inline
            .iter()
            .chain(self.overflow.iter())
            .map(|(k, _)| k)
    }

    /// Iterates over populated values.
    #[inline]
    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.inline
            .iter()
            .chain(self.overflow.iter())
            .map(|(_, v)| v)
    }

    /// Iterates mutably over populated values.
    #[inline]
    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut V> {
        self.inline
            .iter_mut()
            .chain(self.overflow.iter_mut())
            .map(|(_, v)| v)
    }

    /// Consumes the grid and iterates over its populated values.
    #[inline]
    pub fn into_values(self) -> impl Iterator<Item = V> {
        self.inline
            .into_iter()
            .chain(self.overflow)
            .map(|(_, v)| v)
    }

    /// Consumes the grid and iterates over its populated slot keys.
    #[inline]
    pub fn into_keys(self) -> impl Iterator<Item = i16> {
        self.inline
            .into_iter()
            .chain(self.overflow)
            .map(|(k, _)| k)
    }

    /// Clears the grid and returns an iterator over all removed `(slot, value)` pairs.
    #[inline]
    pub fn drain(&mut self) -> impl Iterator<Item = (i16, V)> + '_ {
        self.mask = 0;
        self.inline.drain(..).chain(self.overflow.drain(..))
    }
}

#[derive(Clone, Copy)]
enum EntryLoc {
    Inline { bit: u64, idx: usize },
    Overflow { idx: usize },
}

/// A view into a single slot in a [`SlotGrid`], which may be vacant or occupied.
pub enum Entry<'a, V> {
    Occupied(OccupiedEntry<'a, V>),
    Vacant(VacantEntry<'a, V>),
}

/// A view into an occupied slot in a [`SlotGrid`].
pub struct OccupiedEntry<'a, V> {
    grid: &'a mut SlotGrid<V>,
    loc: EntryLoc,
}

/// A view into a vacant slot in a [`SlotGrid`].
pub struct VacantEntry<'a, V> {
    grid: &'a mut SlotGrid<V>,
    slot: i16,
    loc: EntryLoc,
}

impl<'a, V> Entry<'a, V> {
    /// Ensures a value is in the slot by inserting `default` if empty, and
    /// returns a mutable reference to the value.
    #[inline]
    pub fn or_insert(self, default: V) -> &'a mut V {
        match self {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(default),
        }
    }

    /// Ensures a value is in the slot by inserting the result of `default` if
    /// empty, and returns a mutable reference to the value.
    #[inline]
    pub fn or_insert_with<F: FnOnce() -> V>(self, default: F) -> &'a mut V {
        match self {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(default()),
        }
    }

    /// Provides in-place mutable access to an occupied entry before any
    /// potential inserts into the grid.
    #[inline]
    pub fn and_modify<F: FnOnce(&mut V)>(mut self, f: F) -> Self {
        if let Entry::Occupied(ref mut entry) = self {
            f(entry.get_mut());
        }
        self
    }
}

impl<'a, V: Default> Entry<'a, V> {
    /// Ensures a value is in the slot by inserting `V::default()` if empty.
    #[inline]
    pub fn or_default(self) -> &'a mut V {
        match self {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(V::default()),
        }
    }
}

impl<'a, V> OccupiedEntry<'a, V> {
    /// Gets a reference to the value in the entry.
    #[inline]
    pub fn get(&self) -> &V {
        match self.loc {
            EntryLoc::Inline { idx, .. } => &self.grid.inline[idx].1,
            EntryLoc::Overflow { idx } => &self.grid.overflow[idx].1,
        }
    }

    /// Gets a mutable reference to the value in the entry.
    #[inline]
    pub fn get_mut(&mut self) -> &mut V {
        match self.loc {
            EntryLoc::Inline { idx, .. } => &mut self.grid.inline[idx].1,
            EntryLoc::Overflow { idx } => &mut self.grid.overflow[idx].1,
        }
    }

    /// Converts the entry into a mutable reference to the underlying value.
    #[inline]
    pub fn into_mut(self) -> &'a mut V {
        match self.loc {
            EntryLoc::Inline { idx, .. } => &mut self.grid.inline[idx].1,
            EntryLoc::Overflow { idx } => &mut self.grid.overflow[idx].1,
        }
    }

    /// Sets the value of the entry, returning the old value.
    #[inline]
    pub fn insert(&mut self, value: V) -> V {
        std::mem::replace(self.get_mut(), value)
    }

    /// Removes the slot from the grid and returns its value.
    #[inline]
    pub fn remove(self) -> V {
        match self.loc {
            EntryLoc::Inline { bit, idx } => {
                self.grid.mask &= !bit;
                self.grid.inline.remove(idx).1
            }
            EntryLoc::Overflow { idx } => self.grid.overflow.remove(idx).1,
        }
    }
}

impl<'a, V> VacantEntry<'a, V> {
    /// Inserts `value` into the vacant slot and returns a mutable reference to
    /// it.
    #[inline]
    pub fn insert(self, value: V) -> &'a mut V {
        match self.loc {
            EntryLoc::Inline { bit, idx } => {
                self.grid.mask |= bit;
                self.grid.inline.insert(idx, (self.slot, value));
                &mut self.grid.inline[idx].1
            }
            EntryLoc::Overflow { idx } => {
                self.grid.overflow.insert(idx, (self.slot, value));
                &mut self.grid.overflow[idx].1
            }
        }
    }
}

impl<V> Index<&i16> for SlotGrid<V> {
    type Output = V;

    #[inline]
    fn index(&self, slot: &i16) -> &Self::Output {
        if let Some(bit) = Self::inline_bit(*slot) {
            let idx = if (self.mask & bit) != 0 {
                Self::inline_rank(self.mask, bit)
            } else {
                self.inline.len()
            };
            &self.inline[idx].1
        } else {
            let idx = match self.overflow.binary_search_by_key(slot, |(k, _)| *k) {
                Ok(i) => i,
                Err(_) => self.overflow.len(),
            };
            &self.overflow[idx].1
        }
    }
}

impl<V> FromIterator<(i16, V)> for SlotGrid<V> {
    fn from_iter<T: IntoIterator<Item = (i16, V)>>(iter: T) -> Self {
        let iter = iter.into_iter();
        let (lower, _) = iter.size_hint();
        let mut grid = Self::with_capacity(lower);
        for (slot, value) in iter {
            grid.insert(slot, value);
        }
        grid
    }
}

impl<V> Extend<(i16, V)> for SlotGrid<V> {
    fn extend<T: IntoIterator<Item = (i16, V)>>(&mut self, iter: T) {
        for (slot, value) in iter {
            self.insert(slot, value);
        }
    }
}

impl<V, const N: usize> From<[(i16, V); N]> for SlotGrid<V> {
    fn from(arr: [(i16, V); N]) -> Self {
        Self::from_iter(arr)
    }
}

impl<V> IntoIterator for SlotGrid<V> {
    type Item = (i16, V);
    type IntoIter = std::iter::Chain<std::vec::IntoIter<(i16, V)>, std::vec::IntoIter<(i16, V)>>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.inline.into_iter().chain(self.overflow)
    }
}

/// Borrowing iterator over `(&i16, &V)` pairs in a [`SlotGrid`].
type EntrySliceIter<'a, V> = std::slice::Iter<'a, (i16, V)>;

pub struct Iter<'a, V> {
    inner: std::iter::Chain<EntrySliceIter<'a, V>, EntrySliceIter<'a, V>>,
}

impl<'a, V> Iterator for Iter<'a, V> {
    type Item = (&'a i16, &'a V);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.inner.next().map(|(k, v)| (k, v))
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl<'a, V> IntoIterator for &'a SlotGrid<V> {
    type Item = (&'a i16, &'a V);
    type IntoIter = Iter<'a, V>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        Iter {
            inner: self.inline.iter().chain(self.overflow.iter()),
        }
    }
}

/// Mutably borrowing iterator over `(&i16, &mut V)` pairs in a [`SlotGrid`].
type EntrySliceIterMut<'a, V> = std::slice::IterMut<'a, (i16, V)>;

pub struct IterMut<'a, V> {
    inner: std::iter::Chain<EntrySliceIterMut<'a, V>, EntrySliceIterMut<'a, V>>,
}

impl<'a, V> Iterator for IterMut<'a, V> {
    type Item = (&'a i16, &'a mut V);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.inner.next().map(|(k, v)| (&*k, v))
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl<'a, V> IntoIterator for &'a mut SlotGrid<V> {
    type Item = (&'a i16, &'a mut V);
    type IntoIter = IterMut<'a, V>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        IterMut {
            inner: self.inline.iter_mut().chain(self.overflow.iter_mut()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_and_overflow_roundtrip_and_ordering() {
        let mut g: SlotGrid<&str> = SlotGrid::new();
        assert!(g.is_empty());
        assert_eq!(g.len(), 0);

        assert_eq!(g.insert(36, "hotbar0"), None);
        assert_eq!(g.insert(0, "craft_out"), None);
        assert_eq!(g.insert(63, "edge"), None);
        assert_eq!(g.insert(-106, "offhand_nbt"), None);
        assert_eq!(g.insert(103, "helmet_nbt"), None);
        assert_eq!(g.insert(100, "boots_nbt"), None);
        assert_eq!(g.insert(36, "hotbar0_new"), Some("hotbar0"));

        assert_eq!(g.len(), 6);
        assert!(g.contains_key(&36));
        assert!(g.contains_key(&-106));
        assert!(!g.contains_key(&1));
        assert!(!g.contains_key(&64));
        assert_eq!(g.get(&36), Some(&"hotbar0_new"));
        assert_eq!(g.get(&103), Some(&"helmet_nbt"));
        assert_eq!(g[&63], "edge");

        let keys: Vec<i16> = g.keys().copied().collect();
        assert_eq!(keys, vec![0, 36, 63, -106, 100, 103]);

        assert_eq!(g.remove(&36), Some("hotbar0_new"));
        assert_eq!(g.remove(&36), None);
        assert_eq!(g.remove(&100), Some("boots_nbt"));
        assert_eq!(g.len(), 4);

        g.retain(|&k, _| k >= 0);
        let remaining: Vec<(i16, &str)> = g.iter().map(|(&k, &v)| (k, v)).collect();
        assert_eq!(remaining, vec![(0, "craft_out"), (63, "edge"), (103, "helmet_nbt")]);
    }

    #[test]
    fn entry_api_occupied_vacant_and_equality() {
        let mut a: SlotGrid<u32> = SlotGrid::from([(9, 1), (45, 2), (102, 3)]);
        let b = SlotGrid::from_iter([(102, 3), (45, 2), (9, 1)]);
        assert_eq!(a, b);

        *a.entry(10).or_insert(0) += 5;
        assert_eq!(a.get(&10), Some(&5));
        *a.entry(-106).or_default() += 7;
        assert_eq!(a.get(&-106), Some(&7));

        if let Entry::Occupied(mut occ) = a.entry(9) {
            assert_eq!(*occ.get(), 1);
            *occ.get_mut() = 11;
            assert_eq!(occ.remove(), 11);
        } else {
            panic!("expected occupied slot 9");
        }
        assert!(!a.contains_key(&9));
        if let Entry::Vacant(vac) = a.entry(9) {
            vac.insert(42);
        } else {
            panic!("expected vacant slot 9");
        }
        assert_eq!(a.get(&9), Some(&42));
    }
}
