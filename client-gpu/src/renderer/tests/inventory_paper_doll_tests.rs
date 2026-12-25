// SPDX-License-Identifier: LGPL-3.0-or-later

use super::super::{
    clamp_paper_doll_viewport, inventory_paper_doll_light, InventoryPaperDollDraw,
    InventoryPaperDollVertex, INVENTORY_PREVIEW_LIGHT_0, INVENTORY_PREVIEW_LIGHT_1,
};

/// A well that already sits inside the surface keeps every pixel, rounded
/// inward so the render area can only shrink.
#[test]
fn a_well_inside_the_surface_keeps_its_pixels() {
    assert_eq!(
        clamp_paper_doll_viewport([100.0, 40.0, 49.0, 70.0], (1280, 720)),
        Some([100, 40, 49, 70])
    );
    // Fractional scale-3 device pixels floor inward.
    assert_eq!(
        clamp_paper_doll_viewport([78.5, 24.5, 147.0, 210.0], (1280, 720)),
        Some([78, 24, 147, 210])
    );
}

/// A well hanging off the top/left edge is clipped, never dropped: the
/// visible part still draws at its true position inside the panel.
#[test]
fn a_well_hanging_off_the_surface_is_clipped_not_dropped() {
    assert_eq!(
        clamp_paper_doll_viewport([-10.0, -20.0, 60.0, 100.0], (1280, 720)),
        Some([0, 0, 50, 80])
    );
    assert_eq!(
        clamp_paper_doll_viewport([1260.0, 700.0, 60.0, 100.0], (1280, 720)),
        Some([1260, 700, 20, 20])
    );
}

/// Anything entirely outside, empty or non-finite answers `None` — wgpu
/// validates a zero-sized or out-of-bounds viewport/scissor as a hard
/// error, so the lane has to skip the draw instead.
#[test]
fn degenerate_and_off_screen_wells_never_reach_wgpu() {
    for rect in [
        [0.0, 0.0, 0.0, 70.0],
        [0.0, 0.0, 40.0, 0.0],
        [0.0, 0.0, -40.0, -70.0],
        [1280.0, 0.0, 49.0, 70.0],
        [0.0, 720.0, 49.0, 70.0],
        [-60.0, 0.0, 60.0, 70.0],
        [0.0, -70.0, 49.0, 70.0],
        [f32::NAN, 0.0, 49.0, 70.0],
        [0.0, f32::INFINITY, 49.0, 70.0],
    ] {
        assert_eq!(
            clamp_paper_doll_viewport(rect, (1280, 720)),
            None,
            "{rect:?} must not produce a render area"
        );
    }
}

/// Whatever the well and the window size, the clamped area stays a
/// non-empty rect wholly inside the surface — the invariant wgpu's
/// validation enforces, pinned over the shapes a resized window produces.
#[test]
fn the_clamped_area_never_leaves_the_surface() {
    for surface in [(1, 1), (7, 5), (320, 240), (1280, 720), (3840, 2160)] {
        for rect in [
            [0.0, 0.0, 49.0, 70.0],
            [26.0, 8.0, 49.0, 70.0],
            [-33.0, 12.0, 147.0, 210.0],
            [surface.0 as f32 - 24.0, surface.1 as f32 - 35.0, 49.0, 70.0],
            [surface.0 as f32, surface.1 as f32, 49.0, 70.0],
        ] {
            let Some([x, y, w, h]) = clamp_paper_doll_viewport(rect, surface) else {
                continue;
            };
            assert!(w > 0 && h > 0, "surface {surface:?} rect {rect:?} → {w}×{h}");
            assert!(
                x + w <= surface.0 && y + h <= surface.1,
                "surface {surface:?} rect {rect:?} → ({x}, {y}, {w}, {h}) escaped"
            );
        }
    }
}

/// A draw with geometry is staged; clearing it must leave nothing to
/// draw, so a closed inventory never repaints last frame's doll.
#[test]
fn a_draw_is_empty_only_without_geometry() {
    let mut draw = InventoryPaperDollDraw {
        viewport_px: [10.0, 20.0, 49.0, 70.0],
        view_proj: [[0.0; 4]; 4],
        vertices: Vec::new(),
        indices: Vec::new(),
    };
    assert!(draw.is_empty());
    draw.vertices.push(InventoryPaperDollVertex {
        position: [0.0, 0.0, 0.0],
        uv: [0.5, 0.5],
        tint: [1.0; 3],
    });
    assert!(draw.is_empty(), "indices gate the draw, not vertices alone");
    draw.indices.extend_from_slice(&[0, 0, 0]);
    assert!(!draw.is_empty());
    draw.clear();
    assert!(draw.is_empty());
    assert!(draw.vertices.is_empty() && draw.indices.is_empty());
}

/// `Lighting.setupForEntityInInventory()`'s pair lights the GUI preview
/// from *below*: the ambient floor lands on upward faces and the clamp
/// saturates undersides. This pins the vanilla pair (and would fail
/// against the level pair, which is the opposite way round).
#[test]
fn the_inventory_preview_pair_matches_vanillas_gui_entity_lighting() {
    assert!((INVENTORY_PREVIEW_LIGHT_0[1] - (-0.700_140_04)).abs() < 1.0e-6);
    assert!((INVENTORY_PREVIEW_LIGHT_1[1] - (-0.980_580_7)).abs() < 1.0e-6);
    let up = inventory_paper_doll_light([0.0, 1.0, 0.0]);
    let down = inventory_paper_doll_light([0.0, -1.0, 0.0]);
    let front = inventory_paper_doll_light([0.0, 0.0, 1.0]);
    assert!((up - 0.4).abs() < 1.0e-6, "up face keeps the ambient floor: {up}");
    assert!((down - 1.0).abs() < 1.0e-6, "down face saturates: {down}");
    assert!(front > up, "the camera-facing side outshines the crown: {front} vs {up}");
    assert!(inventory_paper_doll_light([0.0, 0.0, -1.0]) < front);
}
