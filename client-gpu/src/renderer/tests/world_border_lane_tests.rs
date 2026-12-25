// SPDX-License-Identifier: LGPL-3.0-or-later

use super::super::{
    forcefield_scroll, world_border_margin_blocks, world_border_wall_alpha,
    world_border_walls, WorldBorderBounds, VANILLA_BORDER_SCROLL_PERIOD_MS,
    WORLD_BORDER_SHRINKING_RGB, WORLD_BORDER_STATIONARY_RGB,
    WORLD_BORDER_UV_WRAP_BLOCKS,
};

/// A 64x64 border centred on the origin, overworld build height.
fn bounds() -> WorldBorderBounds {
    WorldBorderBounds {
        center_x: 0.0,
        center_z: 0.0,
        half_extent: 32.0,
        min_y: -64.0,
        max_y: 320.0,
    }
}

/// Four walls stand around the camera when it is inside the margin, and the
/// lane stages nothing when the camera is far outside it — the border must
/// never be a permanent 60M-block square drawn every frame.
#[test]
fn walls_are_staged_near_the_edge_and_culled_far_away() {
    let margin = world_border_margin_blocks(8);
    assert_eq!(margin, 128.0);
    let near = world_border_walls(
        &bounds(),
        WORLD_BORDER_STATIONARY_RGB,
        [0.0, 70.0, 0.0],
        margin,
        0.0,
    );
    assert_eq!(near.len(), 4);
    for wall in &near {
        assert!((wall.distance - 32.0).abs() < 1e-3, "{:?}", wall.distance);
        assert_eq!(wall.color[3], world_border_wall_alpha(32.0, margin));
        assert_eq!(&wall.color[..3], &WORLD_BORDER_STATIONARY_RGB);
    }
    // The `x = min_x` wall is the first candidate: its plane is 32 blocks
    // west of a camera on the axis, spanning the build height.
    let west = near[0];
    for corner in west.corners {
        assert!((corner[0] + 32.0).abs() < 1e-3, "{:?}", west.corners);
    }
    assert!((west.corners[0][1] + 134.0).abs() < 1e-3);
    assert!((west.corners[2][1] - 250.0).abs() < 1e-3);
    assert!((west.corners[0][2] + 32.0).abs() < 1e-3);
    assert!((west.corners[1][2] - 32.0).abs() < 1e-3);

    let far = world_border_walls(
        &bounds(),
        WORLD_BORDER_STATIONARY_RGB,
        [10_000.0, 70.0, 0.0],
        margin,
        0.0,
    );
    assert!(far.is_empty(), "a camera 10k blocks out stages no wall");

    // Vanilla's default 60M border seen from spawn is 30M blocks away per
    // plane, so nothing is staged.
    let default_border = WorldBorderBounds {
        half_extent: 30_000_000.0,
        ..bounds()
    };
    assert!(world_border_walls(
        &default_border,
        WORLD_BORDER_STATIONARY_RGB,
        [0.0, 70.0, 0.0],
        margin,
        0.0
    )
    .is_empty());
    // A degenerate border (zero extent) draws nothing at all.
    let collapsed = WorldBorderBounds {
        half_extent: 0.0,
        ..bounds()
    };
    assert!(world_border_walls(
        &collapsed,
        WORLD_BORDER_SHRINKING_RGB,
        [0.0, 70.0, 0.0],
        margin,
        0.0
    )
    .is_empty());
}

/// The fade is the vanilla fourth power, so the wall is opaque at the plane
/// and reaches zero exactly at the cull margin.
#[test]
fn distance_fade_is_the_vanilla_quartic() {
    let margin = 128.0;
    assert_eq!(world_border_wall_alpha(0.0, margin), 1.0);
    assert!((world_border_wall_alpha(64.0, margin) - 0.9375).abs() < 1e-6);
    assert_eq!(world_border_wall_alpha(margin, margin), 0.0);
    assert_eq!(world_border_wall_alpha(margin * 2.0, margin), 0.0);
    // A broken camera or margin fails closed instead of drawing.
    assert_eq!(world_border_wall_alpha(f32::NAN, margin), 0.0);
    assert_eq!(world_border_wall_alpha(1.0, 0.0), 0.0);
    // Monotone decreasing across the whole range.
    let mut previous = 1.0;
    for step in 0..=16 {
        let alpha = world_border_wall_alpha(step as f32 * 8.0, margin);
        assert!(alpha <= previous + 1e-6, "fade rose at step {step}");
        previous = alpha;
    }
}

/// The stripes scroll over vanilla's 3 s period and the UVs stay inside
/// `f32`-usable range even on a 60M-block wall.
#[test]
fn stripes_scroll_and_uvs_stay_bounded() {
    assert_eq!(forcefield_scroll(0), 0.0);
    assert!((forcefield_scroll(VANILLA_BORDER_SCROLL_PERIOD_MS / 2) - 0.5).abs() < 1e-6);
    assert_eq!(
        forcefield_scroll(VANILLA_BORDER_SCROLL_PERIOD_MS),
        0.0,
        "the scroll wraps at the period"
    );
    let huge = WorldBorderBounds {
        center_x: 30_000_000.0,
        half_extent: 30_000_000.0,
        ..bounds()
    };
    let walls = world_border_walls(
        &huge,
        WORLD_BORDER_STATIONARY_RGB,
        [0.0, 70.0, 0.0],
        world_border_margin_blocks(8),
        0.0,
    );
    assert_eq!(walls.len(), 1, "only the `x = min_x` wall (0) is in range");
    for wall in &walls {
        for uv in wall.uvs {
            assert!(uv[0] >= 0.0 && uv[0] <= WORLD_BORDER_UV_WRAP_BLOCKS);
            assert!(uv[1].is_finite());
        }
        // The wall plane itself is exact at 30M blocks: it is the difference
        // `center - half` taken in doubles, and only the camera-relative
        // offset is narrowed. (The wall's far corners are ±30M away by
        // construction — vanilla's border quad spans the whole edge too.)
        for corner in wall.corners {
            assert!(
                corner[0].abs() < 1e-3,
                "the wall plane must not drift: {corner:?}"
            );
            assert!(corner[1].abs() <= 400.0, "{corner:?}");
        }
    }
}
