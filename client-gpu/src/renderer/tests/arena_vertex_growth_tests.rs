// SPDX-License-Identifier: LGPL-3.0-or-later

use super::super::arena_upload::{arena_vertex_capacity_bytes, ARENA_VERTEX_GROWTH_FLOOR_BYTES};

const KIB: usize = 1024;
const MIB: usize = 1024 * 1024;

/// A sparse region must not reserve the topology's slab: the first
/// allocations are KiBs, doubling until one slab, then in whole slabs.
#[test]
fn sparse_regions_ramp_geometrically_and_dense_ones_step_by_slab() {
    let slab = 32 * MIB;
    let floor = ARENA_VERTEX_GROWTH_FLOOR_BYTES;
    assert_eq!(floor, 256 * KIB);
    // One section's worth of vertices, and the smallest payload, both land
    // on the floor — 1/128 of a discrete slab, 1/32 of a UMA one.
    for needed in [0, 12, 48 * KIB] {
        assert_eq!(arena_vertex_capacity_bytes(needed, slab), floor);
    }
    // Doubling below the slab: each step still halves the copy cost.
    for (needed, want) in [
        (300 * KIB, 512 * KIB),
        (512 * KIB + 1, MIB),
        (3 * MIB, 4 * MIB),
        (17 * MIB, slab),
        (slab, slab),
    ] {
        assert_eq!(arena_vertex_capacity_bytes(needed, slab), want, "{needed}");
    }
    // At and past one slab the increment is the slab itself, so a dense
    // region reallocates at most once per slab of new geometry.
    for needed in [slab + 1, 40 * MIB, 63 * MIB] {
        let cap = arena_vertex_capacity_bytes(needed, slab);
        assert_eq!(cap % slab, 0, "{needed} -> {cap}");
        assert_eq!(cap, needed.next_multiple_of(slab));
    }
}

/// Every topology row keeps its own increment, and no answer is ever below
/// the request (an under-sized buffer would truncate a staged write).
#[test]
fn every_slab_increment_is_respected_and_never_under_allocates() {
    for (slab, floor) in [
        (32 * MIB, 256 * KIB),
        (8 * MIB, 256 * KIB),
        (4 * MIB, 256 * KIB),
        // A degraded budget below the floor must clamp, not overflow it.
        (128 * KIB, 128 * KIB),
        (64, 64),
    ] {
        assert_eq!(
            arena_vertex_capacity_bytes(0, slab),
            floor,
            "slab {slab} must open at its own floor"
        );
        for needed in [1, 4096, 200 * KIB, MIB, slab / 2 + 1, slab, slab * 3 + 7] {
            let cap = arena_vertex_capacity_bytes(needed, slab);
            assert!(cap >= needed, "slab {slab} needed {needed} got {cap}");
            assert!(cap.is_multiple_of(4), "slab {slab} needed {needed} got {cap}");
        }
    }
}
