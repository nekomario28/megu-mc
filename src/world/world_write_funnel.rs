// SPDX-License-Identifier: LGPL-3.0-or-later
// Sealed block-write mirror funnel (`WORLD` shard -> `SECTION_STORE` shard).
//
// `store_patch` and `store_patch_many` are intentionally module-private so no
// code outside this funnel can patch `SECTION_STORE` without holding the
// column's `WORLD` overlay write shard, preserving the global lock order
// (`WORLD -> SECTION_STORE`) and preventing silent overlay/section/band drift.

use super::*;

/// Mirror a single cell edit into a published `SECTION_STORE` column.
/// Precondition (enforced by module privacy): caller holds the `WORLD` overlay
/// write shard for `(dim, x >> 4, z >> 4)`.
fn store_patch(dim: DimId, x: i32, y: i32, z: i32, st: u32) {
    let Some(idx) = section_index_dim(dim, y & !15) else {
        return;
    };
    let reg = breg();
    let hidden = HiddenSet::new();
    let is_opaque = |s: u32| reg.is_some_and(|r| r.opacity_of(s) == 15);
    let is_hid = |s: u32| hidden.contains(s);
    let key: DimChunkKey = (dim, x >> 4, z >> 4);
    let mut store = section_store().map.write(&key);
    let Some(col) = store.get_mut(&key) else {
        return;
    };
    {
        let Some(sec) = col.sections[idx].as_mut() else {
            return;
        };
        std::sync::Arc::make_mut(sec).set(
            (((y & 15) as usize) << 8) | (((z & 15) as usize) << 4) | ((x & 15) as usize),
            st,
            &is_opaque,
            &is_hid,
        );
    }
    col.version = col.version.wrapping_add(1);
}

/// Mirror a chunk's bulk cell edits into a published `SECTION_STORE` column
/// under one shard lock and one version bump.
/// Precondition (enforced by module privacy): caller holds the `WORLD` overlay
/// write shard for `(dim, cx, cz)`.
fn store_patch_many(
    dim: DimId,
    cx: i32,
    cz: i32,
    by_section: &HashMap<usize, Vec<(usize, u32)>>,
) {
    if by_section.is_empty() {
        return;
    }
    let reg = breg();
    let hidden = HiddenSet::new();
    let is_opaque = |s: u32| reg.is_some_and(|r| r.opacity_of(s) == 15);
    let is_hid = |s: u32| hidden.contains(s);
    let key: DimChunkKey = (dim, cx, cz);
    let mut store = section_store().map.write(&key);
    let Some(col) = store.get_mut(&key) else {
        return;
    };
    for (idx, edits) in by_section {
        let Some(slot) = col.sections.get_mut(*idx) else {
            continue;
        };
        let Some(sec) = slot.as_mut() else {
            continue;
        };
        let sec = std::sync::Arc::make_mut(sec);
        for &(cell, st) in edits {
            sec.set(cell, st, &is_opaque, &is_hid);
        }
    }
    col.version = col.version.wrapping_add(1);
}

/// Typed block-write transaction handle for a single dimension.
///
/// Every production write to the world overlay and published `SECTION_STORE`
/// flows through `WorldTx` (enforced statically by `tools/megu refactor audit-world-writes`),
/// guaranteeing `WORLD -> SECTION_STORE` lock order and preventing silent cache drift.
#[derive(Clone, Copy, Debug)]
pub(crate) struct WorldTx {
    dim: DimId,
}

impl WorldTx {
    #[inline]
    pub(crate) const fn for_dim(dim: DimId) -> Self {
        Self { dim }
    }

    /// Single-cell mirrored overlay + published-section write transaction.
    #[inline]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn write_cell_mirrored(
        self,
        x: i32,
        y: i32,
        z: i32,
        idx: u32,
        pre_state: u32,
        st: u32,
        expected: Option<u32>,
    ) -> Option<(u32, bool)> {
        let key: DimChunkKey = (self.dim, x >> 4, z >> 4);
        world().write_cell_mirrored(key, idx, pre_state, st, expected, || {
            store_patch(self.dim, x, y, z, st);
        })
    }

    /// Bulk per-chunk mirrored overlay + published-section write transaction.
    #[inline]
    pub(crate) fn write_chunk_bulk_mirrored(
        self,
        cx: i32,
        cz: i32,
        prepared: &[(i32, i32, i32, u32, u32, u32)],
        changed: &mut Vec<(i32, i32, i32, u32, u32)>,
        by_section: &HashMap<usize, Vec<(usize, u32)>>,
    ) {
        world().write_chunk_bulk_mirrored((self.dim, cx, cz), prepared, changed, || {
            store_patch_many(self.dim, cx, cz, by_section);
        });
    }

    /// Insert a generated structure block if no user edit exists at `pos`,
    /// mirroring atomically into `SECTION_STORE` and patching the surface band.
    #[inline]
    pub(crate) fn insert_generated_if_absent(self, pos: (i32, i32, i32), state: u32) -> u32 {
        let key: DimChunkKey = (self.dim, pos.0 >> 4, pos.2 >> 4);
        let actual = world().insert_generated_if_absent_mirrored(
            key,
            local_idx(pos.0, pos.1, pos.2),
            state,
            || store_patch(self.dim, pos.0, pos.1, pos.2, state),
        );
        if actual == state {
            band_patch_dim(self.dim, pos.0, pos.1, pos.2, state);
        }
        actual
    }
}

/// Single-cell mirrored overlay + published-section write transaction.
#[inline]
#[allow(clippy::too_many_arguments)]
pub(crate) fn write_world_cell_mirrored(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    idx: u32,
    pre_state: u32,
    st: u32,
    expected: Option<u32>,
) -> Option<(u32, bool)> {
    WorldTx::for_dim(dim).write_cell_mirrored(x, y, z, idx, pre_state, st, expected)
}

/// Bulk per-chunk mirrored overlay + published-section write transaction.
#[inline]
pub(crate) fn write_world_chunk_bulk_mirrored(
    dim: DimId,
    cx: i32,
    cz: i32,
    prepared: &[(i32, i32, i32, u32, u32, u32)],
    changed: &mut Vec<(i32, i32, i32, u32, u32)>,
    by_section: &HashMap<usize, Vec<(usize, u32)>>,
) {
    WorldTx::for_dim(dim).write_chunk_bulk_mirrored(cx, cz, prepared, changed, by_section);
}

/// Insert a generated structure block (e.g. dungeon spawner) if no user edit
/// exists at `pos`, mirroring atomically into `SECTION_STORE` and patching the
/// surface band after releasing the `WORLD` shard.
pub(crate) fn insert_generated_world_cell_mirrored(
    dim: DimId,
    pos: (i32, i32, i32),
    state: u32,
) -> u32 {
    WorldTx::for_dim(dim).insert_generated_if_absent(pos, state)
}
