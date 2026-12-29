// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure auto-optimizer fingerprinting and stats snapshot types extracted from
//! `src/live_mod_bridge/optimizer.rs`.

#[cfg(feature = "mod-suite")]
use std::collections::BTreeMap;

/// Stable fingerprint of a held-slot item multiset: `BTreeMap` ordering
/// makes equal contents hash equal regardless of seat order.
#[cfg(feature = "mod-suite")]
pub fn live_fingerprint_held_items(items: &[i64]) -> u64 {
    let mut counts: BTreeMap<u32, u32> = BTreeMap::new();
    for &item in items {
        if let Ok(id) = u32::try_from(item) {
            *counts.entry(id).or_insert(0) += 1;
        }
    }
    let slots: Vec<(u32, u32)> = counts.into_iter().collect();
    mod_offload::auto_optimizer::fingerprint_item_slots(&slots)
}

/// Point-in-time diagnostic snapshot of the live auto-optimizer.
#[cfg(feature = "mod-suite")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LiveAutoOptimizerStats {
    pub memo_hits: u64,
    pub memo_negative_hits: u64,
    pub memo_misses: u64,
    pub memo_evictions: u64,
    pub memo_len: usize,
    pub backoff_tracked: u64,
    pub backoff_sleeping: u64,
    pub backoff_ticks_saved: u64,
    pub coalesce_sent: u64,
    pub coalesce_dropped_duplicate: u64,
    pub coalesce_throttled: u64,
    pub bulk_raw_writes: u64,
    pub bulk_coalesced_writes: u64,
    pub bulk_cancelled_writes: u64,
    pub bulk_sections_touched: u64,
}

#[cfg(all(test, feature = "mod-suite"))]
mod tests {
    use super::*;

    #[test]
    fn held_item_fingerprint_is_order_independent_and_skips_negatives() {
        assert_eq!(
            live_fingerprint_held_items(&[10, 20, 10]),
            live_fingerprint_held_items(&[20, 10, 10, -5])
        );
        assert_ne!(
            live_fingerprint_held_items(&[10, 20]),
            live_fingerprint_held_items(&[10, 21])
        );
    }
}
