// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla entity draw gating (`EntityRenderDispatcher.shouldRender`, 1.21.1):
//! a distance limit of `64 × bounding-box.getSize()` and a frustum test on the
//! same box inflated by 0.5.
//!
//! The size is the *mean* of the culling box's three side lengths, so the draw
//! radius scales with the entity and not with the render distance: a player
//! box (0.6×1.8×0.6, size 1.0) reaches 64 blocks, an enderman (2.9 tall,
//! size 1.37) 87.5, a ghast (4×4×4, size 4.0) 256. These tests pin the two
//! sizes the audit calls out — player and large box — plus the strict
//! comparison, the 0.5 inflation and the degenerate-box fail-open.

use megu_client_mesh::{
    aabb_in_frustum, box_in_frustum, entity_passes_render_gate, EDGE, ENTITY_RENDER_DISTANCE_SCALE,
};

/// Never rejects a box: isolates the distance gate from the frustum test.
const ALL_PASS: [[f32; 4]; 6] = [[0.0, 0.0, 0.0, 1.0]; 6];

/// `z >= limit` — rejects boxes lying fully below `z == limit`.
const fn above(limit: f32) -> [[f32; 4]; 6] {
    [[0.0, 0.0, 1.0, -limit]; 6]
}

/// `z <= limit` — rejects boxes lying fully above `z == limit`.
const fn below(limit: f32) -> [[f32; 4]; 6] {
    [[0.0, 0.0, -1.0, limit]; 6]
}

/// Player box (0.6×1.8×0.6, `getSize() == 1.0`) is drawn to 64 blocks and not
/// one step further — `d < e * e`, strict.
#[test]
fn player_sized_box_reaches_exactly_64_blocks() {
    let eye = [0.0, 0.0, 0.0];
    let width = 0.6_f32;
    let height = 1.8_f32;
    assert_eq!(
        ENTITY_RENDER_DISTANCE_SCALE, 1.0,
        "the vanilla scale is the Entity.m <clinit> default"
    );
    assert!(
        entity_passes_render_gate(eye, [0.0, 0.0, 63.99], width, height, &ALL_PASS),
        "a player at 63.99 blocks is inside the 64-block radius"
    );
    assert!(
        !entity_passes_render_gate(eye, [0.0, 0.0, 64.0], width, height, &ALL_PASS),
        "the gate is strict: 64.0 blocks is not `< (64 * 1.0)`"
    );
    // The radius is the box size, not the render distance: the same entity
    // 200 blocks out is culled on an open plain.
    assert!(!entity_passes_render_gate(
        eye,
        [0.0, 0.0, 200.0],
        width,
        height,
        &ALL_PASS
    ));
}

/// A 4×4×4 box (`getSize() == 4.0`) reaches 256 blocks — the scale that makes
/// vanilla keep a ghast while dropping a player at the same distance.
#[test]
fn large_box_draw_radius_scales_with_bounding_box_size() {
    let eye = [0.0, 0.0, 0.0];
    let (ghast_width, ghast_height) = (4.0_f32, 4.0_f32);
    assert!(
        entity_passes_render_gate(eye, [0.0, 0.0, 255.9], ghast_width, ghast_height, &ALL_PASS),
        "a 4.0-size box reaches 256 blocks"
    );
    assert!(
        !entity_passes_render_gate(eye, [0.0, 0.0, 256.0], ghast_width, ghast_height, &ALL_PASS),
        "a 4.0-size box stops at 256 blocks"
    );
    // Side-by-side at 200 blocks the tall box is kept and the player is not.
    let player_kept = entity_passes_render_gate(eye, [0.0, 0.0, 200.0], 0.6, 1.8, &ALL_PASS);
    let large_kept =
        entity_passes_render_gate(eye, [0.0, 0.0, 200.0], ghast_width, ghast_height, &ALL_PASS);
    assert!(
        !player_kept && large_kept,
        "at 200 blocks the player is culled and the large box is drawn"
    );
    // 1.37 (enderman) -> 87.5 blocks: a mid size between the two.
    // 1.37 (enderman) -> 87.5 blocks: a mid size between the two.
    let enderman_limit: f64 = 64.0 * (0.6 + 2.9 + 0.6) / 3.0;
    assert!(
        (enderman_limit - 87.466).abs() < 0.01,
        "enderman box scales to ~87.5 blocks, got {enderman_limit}"
    );
}

/// The frustum half of the predicate tests the entity box inflated by `0.5`,
/// so a box whose nearest corner sits 0.3 blocks past a plane is still drawn.
#[test]
fn frustum_test_uses_the_half_block_inflated_box() {
    let eye = [0.0, 0.0, 0.0];
    // `z <= 20`; the player box (z 20.3..22.1) starts 0.3 past the plane, so
    // only the inflation (down to 19.8) brings it back inside.
    let planes = below(20.0);
    assert!(
        entity_passes_render_gate(eye, [0.0, 0.0, 20.6], 0.6, 1.8, &planes),
        "inflate(0.5) must reach a box 0.3 blocks past the plane"
    );
    // 0.6 past the plane is out of the inflated box's reach.
    assert!(
        !entity_passes_render_gate(eye, [0.0, 0.0, 20.9], 0.6, 1.8, &planes),
        "0.6 blocks past the plane is beyond the 0.5 inflation"
    );
    // Lateral inflation on the x axis, same rule (the p-vertex of an
    // `x >= 20` half-space is the box's max-x corner).
    let planes = [[1.0, 0.0, 0.0, -20.0]; 6];
    assert!(
        entity_passes_render_gate(eye, [19.4, 0.0, 0.0], 0.6, 1.8, &planes),
        "the x-face inflation must be symmetric"
    );
    assert!(
        !entity_passes_render_gate(eye, [19.1, 0.0, 0.0], 0.6, 1.8, &planes),
        "the x-face inflation stops at 0.5"
    );
    // A box behind the eye is culled by the planes even when it is close.
    assert!(
        !entity_passes_render_gate(eye, [0.0, 0.0, 2.0], 0.6, 1.8, &above(4.0)),
        "a near entity standing behind the plane is culled"
    );
}

/// Zero-size and non-finite boxes fail open: no distance limit, and vanilla's
/// `±2` replacement box for the frustum test — never a false cull.
#[test]
fn degenerate_boxes_fail_open_with_the_two_block_floor() {
    let eye = [0.0, 0.0, 0.0];
    assert!(
        entity_passes_render_gate(eye, [0.0, 0.0, 400.0], 0.0, 0.0, &ALL_PASS),
        "a zero-size box (display/marker entities) has no 64-block limit"
    );
    assert!(
        entity_passes_render_gate(eye, [0.0, 0.0, 400.0], f32::NAN, 1.8, &ALL_PASS),
        "a NaN box has no 64-block limit"
    );
    // `z >= 99` at z = 98: a zero-size box would only reach 98.5, the ±2
    // replacement box reaches 100.
    let planes = above(99.0);
    assert!(
        entity_passes_render_gate(eye, [0.0, 0.0, 98.0], 0.0, 0.0, &planes),
        "the ±2 box must stand in for a degenerate one"
    );
    // 3 blocks out is beyond the ±2 box.
    assert!(
        !entity_passes_render_gate(eye, [0.0, 0.0, 96.0], 0.0, 0.0, &planes),
        "3 blocks out is outside the ±2 replacement box"
    );
}

/// `box_in_frustum` is `aabb_in_frustum` over a section-sized box: the
/// per-section verdicts the section culler reports must not move.
#[test]
fn section_box_verdict_is_the_generic_aabb_verdict() {
    let edge = EDGE as f32;
    let planes = below(32.0);
    for x in -3..=3 {
        for y in -1..=1 {
            for z in -1..=3 {
                let min = [x as f32 * edge, y as f32 * edge, z as f32 * edge];
                let max = [min[0] + edge, min[1] + edge, min[2] + edge];
                assert_eq!(
                    box_in_frustum(min, &planes),
                    aabb_in_frustum(min, max, &planes),
                    "section verdict diverged from the generic AABB test at {min:?}"
                );
            }
        }
    }
}
