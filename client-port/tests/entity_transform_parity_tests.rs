// SPDX-License-Identifier: LGPL-3.0-or-later

//! Vanilla entity orientation (ENTP-1) and dropped-item animation (ITEM-1)
//! transform parity.
//!
//! Both are pure `client-gpu` staging concerns, so the numbers live in
//! `entity_rig` and are pinned here without a device: `1.21.1`
//! `LivingEntityRenderer.setupRotations` (+ the `scale(-1, -1, 1)` in
//! `render`) for the rig orientation, and `ItemEntityRenderer.render` /
//! `renderMultipleFromCount` (+ `ItemEntity.getSpin`) for a dropped stack.

use megu_client_mesh::entity_rig::{
    build_entity_rig_mesh, classify_entity_rig, dropped_item_layer_count,
    dropped_item_layer_offsets, dropped_item_pose, dropped_item_seed, entity_rig_orientation,
    rotation_y, EntityPose, DROPPED_ITEM_GROUND_SCALE, DROPPED_ITEM_LAYER_PITCH,
};
use megu_client_mesh::vanilla_plus_3d::ExtrudedMesh;

const EPS: f32 = 1e-5;

fn fox_mesh() -> ExtrudedMesh {
    build_entity_rig_mesh(
        classify_entity_rig(42).expect("fox rig"),
        EntityPose::default(),
    )
}

fn rotate(m: [[f32; 3]; 3], p: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * p[0] + m[0][1] * p[1] + m[0][2] * p[2],
        m[1][0] * p[0] + m[1][1] * p[1] + m[1][2] * p[2],
        m[2][0] * p[0] + m[2][1] * p[1] + m[2][2] * p[2],
    ]
}

/// `LivingEntityRenderer` composes `Axis.YP.rotationDegrees(180 - rotationYaw)`
/// with `scale(-1, -1, 1)`. The rig template already carries that mirror (Y:
/// every rig authors feet at `y = 0`; X: the biped authors `LeftArm` at `-x`),
/// so the surviving op is the `180 - yaw` rotation, which must put a `-Z`-front
/// rig on `(-sin yaw, 0, cos yaw)` — south at yaw 0, west at 90, north at 180.
#[test]
fn entity_orientation_faces_vanilla_direction() {
    for yaw_deg in [0.0_f32, 45.0, 90.0, 135.0, 180.0, -90.0, 270.0] {
        let m = entity_rig_orientation(yaw_deg);
        let front = rotate(m, [0.0, 0.0, -1.0]);
        let (sin, cos) = yaw_deg.to_radians().sin_cos();
        assert!(
            (front[0] - -sin).abs() < EPS,
            "yaw {yaw_deg}: x {} != {}",
            front[0],
            -sin
        );
        assert!((front[1]).abs() < EPS);
        assert!(
            (front[2] - cos).abs() < EPS,
            "yaw {yaw_deg}: z {} != {}",
            front[2],
            cos
        );
    }
    // North and south are the pivots the old plain-`R_y(yaw)` composition got
    // backwards; east/west were the yaw band where it happened to agree.
    let south = rotate(entity_rig_orientation(0.0), [0.0, 0.0, -1.0]);
    assert!((south[2] - 1.0).abs() < EPS, "yaw 0 must face +Z (south)");
    let west = rotate(entity_rig_orientation(90.0), [0.0, 0.0, -1.0]);
    assert!((west[0] + 1.0).abs() < EPS, "yaw 90 must face -X (west)");
    let north = rotate(entity_rig_orientation(180.0), [0.0, 0.0, -1.0]);
    assert!((north[2] + 1.0).abs() < EPS, "yaw 180 must face -Z (north)");
}

/// The same claim against the authored geometry instead of the abstract
/// `-Z` vector: the fox snout is the mesh's `-Z` extreme and must swing to
/// south at yaw 0.
#[test]
fn fox_snout_swings_to_the_vanilla_facing() {
    let mesh = fox_mesh();
    // The muzzle box's front face is four corners at `+/- half width`, so the
    // authored front point is the centroid of the `-Z` extreme vertices.
    let min_z = mesh
        .quads
        .iter()
        .flat_map(|quad| quad.positions)
        .map(|p| p[2])
        .fold(f32::INFINITY, f32::min);
    let mut front = [0.0_f32; 3];
    let mut count = 0.0_f32;
    for position in mesh.quads.iter().flat_map(|quad| quad.positions) {
        if (position[2] - min_z).abs() < EPS {
            front[0] += position[0];
            front[1] += position[1];
            front[2] += position[2];
            count += 1.0;
        }
    }
    let snout = front.map(|v| v / count);
    // The authored front: `add_fox` puts the muzzle at `-w*0.60` on a
    // centered x, which is also Vanilla model space's front.
    assert!(snout[2] < 0.0, "fox rig front must be -Z, got {snout:?}");
    assert!(
        snout[0].abs() < EPS,
        "snout must be centered, got {snout:?}"
    );

    for yaw_deg in [0.0_f32, 90.0, 180.0, 270.0] {
        let rotated = rotate(entity_rig_orientation(yaw_deg), snout);
        let (sin, cos) = yaw_deg.to_radians().sin_cos();
        // `R_y(180 - yaw)` sends `(0, y, z)` to `(z * sin yaw, y, -z * cos yaw)`,
        // which is the `(-sin yaw, 0, cos yaw)` front direction for `z = -1`.
        assert!(
            (rotated[0] - snout[2] * sin).abs() < EPS,
            "yaw {yaw_deg}: snout x {} != {}",
            rotated[0],
            snout[2] * sin
        );
        assert!(
            (rotated[2] - snout[2] * -cos).abs() < EPS,
            "yaw {yaw_deg}: snout z {} != {}",
            rotated[2],
            snout[2] * -cos
        );
    }
    // Yaw 0 (south): the snout must sit on the +Z side of the origin.
    let south = rotate(entity_rig_orientation(0.0), snout);
    assert!(south[2] > 0.0, "yaw 0 snout must point +Z (south)");
}

/// `ExtrudedMesh::affine` documents that `M` must be a proper rotation so quad
/// winding and outward normals survive. Dropping the already-baked
/// `scale(-1, -1, 1)` is what keeps the determinant at `+1` — re-applying the
/// mirror would flip every entity's winding for no parity gain.
#[test]
fn entity_orientation_keeps_winding_and_outward_normals() {
    for yaw_deg in [0.0_f32, 37.0, 90.0, 200.0, -135.0] {
        let m = entity_rig_orientation(yaw_deg);
        let determinant = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
            - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
        assert!(
            (determinant - 1.0).abs() < 1e-4,
            "yaw {yaw_deg}: determinant {determinant} must stay +1"
        );

        let mut mesh = fox_mesh();
        mesh.affine(m, [0.0; 3], [0.0; 3]);
        for quad in &mesh.quads {
            let [a, b, c, _] = quad.positions;
            let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
            let cross = [
                ab[1] * ac[2] - ab[2] * ac[1],
                ab[2] * ac[0] - ab[0] * ac[2],
                ab[0] * ac[1] - ab[1] * ac[0],
            ];
            let length = cross.iter().map(|v| v * v).sum::<f32>().sqrt();
            assert!(length > 1e-6, "degenerate quad after rotation");
            for (axis, value) in cross.iter().enumerate() {
                assert!(
                    (value / length - quad.normal[axis]).abs() < 1e-4,
                    "yaw {yaw_deg}: winding and normal disagree on axis {axis}"
                );
            }
        }
    }

    // A non-finite yaw falls back to a clean `180` instead of poisoning the
    // whole mesh with NaNs.
    let guarded = entity_rig_orientation(f32::NAN);
    assert!(guarded.iter().flatten().all(|v| v.is_finite()));
    assert!(
        (guarded[0][0] + 1.0).abs() < EPS,
        "NaN yaw must behave as 0"
    );
}

/// `rotation_y` is the raw `Axis.YP.rotation(radians)` primitive.
#[test]
fn rotation_y_is_a_pure_y_axis_rotation() {
    let quarter = rotation_y(std::f32::consts::FRAC_PI_2);
    let rotated = rotate(quarter, [1.0, 0.0, 0.0]);
    assert!((rotated[0]).abs() < EPS);
    assert!((rotated[2] + 1.0).abs() < EPS, "+X must rotate to -Z");
    // Y is untouched by a yaw.
    assert!((rotate(quarter, [0.0, 2.5, 0.0])[1] - 2.5).abs() < EPS);
}

/// `ItemEntityRenderer.render`: `f2 = sin((age + partial)/10 + bobOffs)*0.1 +
/// 0.1` lifted by `0.25 * ground.scale.y`, then `getSpin = (age + partial)/20 +
/// bobOffs` radians about Y.
#[test]
fn dropped_item_rest_pose_lifts_by_one_ground_scale() {
    let rest = dropped_item_pose(0.0, 0.0, 0.0);
    let expected = 0.1 + 0.25 * DROPPED_ITEM_GROUND_SCALE;
    assert!((rest.lift_y - expected).abs() < EPS, "{}", rest.lift_y);
    assert!((expected - 0.225).abs() < EPS, "ground scale must be 0.5");
    assert!(rest.spin_rad.abs() < EPS);
}

#[test]
fn dropped_item_bob_and_spin_follow_the_vanilla_clock() {
    // age 10, partial 0: bob sin(1.0)*0.1 + 0.1, spin 0.5 rad.
    let ticked = dropped_item_pose(10.0, 0.0, 0.0);
    assert!((ticked.lift_y - (1.0_f32.sin() * 0.1 + 0.1 + 0.125)).abs() < 1e-5);
    assert!((ticked.spin_rad - 0.5).abs() < EPS);

    // Partial ticks ride the same clock as the age.
    let partial = dropped_item_pose(10.0, 10.0, 0.0);
    assert!((partial.spin_rad - 1.0).abs() < EPS);

    // `getSpin` is radians: one full turn lands at 40*PI ticks, not at 20,
    // and 20 ticks is exactly 1 radian.
    let turn = dropped_item_pose(std::f32::consts::TAU * 20.0, 0.0, 0.0);
    assert!((turn.spin_rad - std::f32::consts::TAU).abs() < 1e-3);

    // `bobOffs` shifts both terms, but on different clocks: the spin adds it
    // straight to `(age + partial)/20`, while the bob argument is
    // `(age + partial)/10 + bobOffs`.
    let bob_off = std::f32::consts::FRAC_PI_2;
    let offset = dropped_item_pose(10.0, 0.0, bob_off);
    assert!((offset.spin_rad - (0.5 + bob_off)).abs() < 1e-5);
    assert!((offset.lift_y - ((1.0_f32 + bob_off).sin() * 0.1 + 0.1 + 0.125)).abs() < 1e-5);
}

/// `getRenderedAmount`: `1/2/3/4/5` models for `<=1 / <=16 / <=32 / <=48 / else`.
#[test]
fn dropped_item_layer_count_matches_the_stack_thresholds() {
    for (count, layers) in [
        (0, 1),
        (1, 1),
        (2, 2),
        (16, 2),
        (17, 3),
        (32, 3),
        (33, 4),
        (48, 4),
        (49, 5),
        (64, 5),
        (i32::MAX, 5),
    ] {
        assert_eq!(dropped_item_layer_count(count), layers, "count {count}");
    }
}

/// `getSeedForItemStack`: `Item.getId(item) + damage`, `187` for an empty stack.
#[test]
fn dropped_item_seed_matches_vanilla() {
    assert_eq!(dropped_item_seed(0), 187);
    assert_eq!(dropped_item_seed(-3), 187);
    assert_eq!(dropped_item_seed(1), 1);
    assert_eq!(dropped_item_seed(704), 704);
}

/// `renderMultipleFromCount`'s flat branch: centred `+/- 0.09375` Z steps and a
/// `(rand*2 - 1)*0.15*0.5` X/Y jitter on every layer but the first.
#[test]
fn dropped_item_layers_spread_and_jitter_like_vanilla() {
    let single = dropped_item_layer_offsets(1, 187);
    assert_eq!(single, vec![[0.0, 0.0, 0.0]]);

    let stack = dropped_item_layer_offsets(5, 187);
    assert_eq!(stack.len(), 5);
    for (index, offset) in stack.iter().enumerate() {
        let expected_z = (index as f32 - 2.0) * DROPPED_ITEM_LAYER_PITCH;
        assert!(
            (offset[2] - expected_z).abs() < EPS,
            "layer {index}: z {} != {expected_z}",
            offset[2]
        );
        assert!(
            offset[0].abs() <= 0.15 * 0.5 + EPS && offset[1].abs() <= 0.15 * 0.5 + EPS,
            "layer {index}: jitter out of the +/-0.075 band: {offset:?}"
        );
    }
    assert!((DROPPED_ITEM_LAYER_PITCH - 0.09375).abs() < EPS);
    // The stack is centred on the entity origin, so the Z offsets cancel.
    let sum: f32 = stack.iter().map(|offset| offset[2]).sum();
    assert!(sum.abs() < EPS, "layer spread must stay centred, got {sum}");
    assert_eq!(stack[0][0], 0.0, "the first layer takes no jitter");
    assert_eq!(stack[0][1], 0.0);

    // `java.util.Random` seeded with 187 (`Item.getId` for the first registry
    // entry) yields these two `nextFloat()` draws as its first two.
    assert!((stack[1][0] - (0.740_373_8 * 2.0 - 1.0) * 0.075).abs() < 1e-5);
    assert!((stack[1][1] - (0.583_058_1 * 2.0 - 1.0) * 0.075).abs() < 1e-5);
    assert!(stack[1][0] > 0.0 && stack[1][1] > 0.0);

    // Deterministic per seed, distinct across seeds — the drop a player sees
    // does not reshuffle between frames.
    assert_eq!(stack, dropped_item_layer_offsets(5, 187));
    assert_ne!(
        dropped_item_layer_offsets(5, 187)[1],
        dropped_item_layer_offsets(5, 6)[1]
    );
    // Clamping keeps a bad count from emitting more than the five models
    // Vanilla can draw.
    assert_eq!(dropped_item_layer_offsets(9, 187).len(), 5);
    assert_eq!(dropped_item_layer_offsets(0, 187).len(), 1);
}
