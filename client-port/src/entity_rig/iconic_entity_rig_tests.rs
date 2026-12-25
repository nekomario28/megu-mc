// SPDX-License-Identifier: LGPL-3.0-or-later
use super::*;

/// `(id, canonical name, authored boxes)` for the rigs authored in model
/// pixels. Every box emits exactly six quads, so the emitted count is
/// `6 × boxes` — the cheapest possible proof that the part list, not a
/// coarse proxy, produced the mesh.
const PIXEL_ICONS: [(u16, &str, usize); 11] = [
    (23, "minecraft:creeper", 6),       // head, torso, 4 corner legs
    (119, "minecraft:wither", 13),      // 3 skulls, 3 ribs, spine, collar, 2 tail, 3 glints
    (57, "minecraft:iron_golem", 8),    // head, nose, chest, waist, 2 arms, 2 legs
    (100, "minecraft:spider", 21),      // head, thorax, abdomen, 2 fangs, 8 legs + 8 claws
    (16, "minecraft:cave_spider", 21),  // the same `SpiderModel` at 0.7×
    (45, "minecraft:ghast", 10),        // 16×16×16 body, 9 tentacles
    (12, "minecraft:breeze", 18),       // head, 2 brows, 2 eyes, wind rod, 12 swirl rods
    (116, "minecraft:warden", 16),      // legs, ribcage, core, glow, head, fins, tendrils, arms
    (10, "minecraft:boat", 11),         // floor, 2 walls, 2 rails, 2 paddles, 2 transoms, 2 seats
    (17, "minecraft:chest_boat", 12),   // + the stern chest
    (69, "minecraft:minecart", 12),     // floor, 2 walls, 4 caps, 2 ends, 3 ribs
];

fn spec_of(id: u16) -> EntityRigSpec {
    classify_entity_rig(id).expect("protocol-767 id must classify")
}

fn bounds(mesh: &ExtrudedMesh) -> ([f32; 3], [f32; 3]) {
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for quad in &mesh.quads {
        for point in &quad.positions {
            for axis in 0..3 {
                lo[axis] = lo[axis].min(point[axis]);
                hi[axis] = hi[axis].max(point[axis]);
            }
        }
    }
    (lo, hi)
}

fn centroid(quad: &ExtrudedQuad) -> [f32; 3] {
    let mut sum = [0.0_f32; 3];
    for point in &quad.positions {
        for axis in 0..3 {
            sum[axis] += point[axis];
        }
    }
    sum.map(|value| value / 4.0)
}

fn quad_area(quad: &ExtrudedQuad) -> f32 {
    let [a, b, c, _] = quad.positions;
    let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    let cross = [
        ab[1] * ac[2] - ab[2] * ac[1],
        ab[2] * ac[0] - ab[0] * ac[2],
        ab[0] * ac[1] - ab[1] * ac[0],
    ];
    0.5 * cross.iter().map(|value| value * value).sum::<f32>().sqrt()
}

/// Axis-aligned extent of one quad, in blocks.
fn extent(quad: &ExtrudedQuad) -> [f32; 3] {
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for point in &quad.positions {
        for axis in 0..3 {
            lo[axis] = lo[axis].min(point[axis]);
            hi[axis] = hi[axis].max(point[axis]);
        }
    }
    [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]]
}

fn assert_valid(mesh: &ExtrudedMesh) {
    assert!(!mesh.quads.is_empty(), "empty rig");
    assert!(mesh.quads.len() <= MAX_UPGRADE_QUADS);
    for quad in &mesh.quads {
        assert!(
            quad.positions.iter().flatten().all(|value| value.is_finite()),
            "non-finite vertex"
        );
        assert!(
            quad.normal.iter().all(|value| value.is_finite()),
            "non-finite normal"
        );
        assert!(quad.normal.iter().any(|value| value.abs() > 0.5), "zero normal");
        assert!(
            quad.uv
                .iter()
                .flatten()
                .all(|value| value.is_finite() && (0.0..=1.0).contains(value)),
            "UV outside the sheet"
        );
        let [u0, v0, u1, v1] = quad_uv_rect(quad);
        assert!(
            u1 - u0 > 1e-6 || v1 - v0 > 1e-6,
            "collapsed UV rect {u0} {v0} {u1} {v1}"
        );
        assert!(quad_area(quad) > 1e-9, "zero-area quad");
    }
}

fn quad_uv_rect(quad: &ExtrudedQuad) -> [f32; 4] {
    let mut rect = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
    for [u, v] in quad.uv {
        rect[0] = rect[0].min(u);
        rect[1] = rect[1].min(v);
        rect[2] = rect[2].max(u);
        rect[3] = rect[3].max(v);
    }
    rect
}

fn has_uv_rect(mesh: &ExtrudedMesh, rect: [f32; 4]) -> bool {
    mesh.quads.iter().any(|quad| {
        let [u0, v0, u1, v1] = quad_uv_rect(quad);
        (u0 - rect[0]).abs() < 1e-5
            && (v0 - rect[1]).abs() < 1e-5
            && (u1 - rect[2]).abs() < 1e-5
            && (v1 - rect[3]).abs() < 1e-5
    })
}

#[test]
fn pixel_authored_icons_emit_one_box_six_quads() {
    for (id, name, boxes) in PIXEL_ICONS {
        let spec = spec_of(id);
        if !canonical_entity_type_order().is_empty() {
            assert_eq!(spec.name, name, "id {id} name");
        }
        let mesh = build_entity_rig_mesh(spec, EntityPose::default());
        assert_valid(&mesh);
        assert_eq!(
            mesh.quads.len(),
            boxes * 6,
            "id {id}: {} quads for a {boxes}-box model",
            mesh.quads.len()
        );
        assert_eq!(
            mesh,
            build_entity_rig_mesh(spec, EntityPose::default()),
            "id {id} is not deterministic"
        );
    }
}

#[test]
fn iconic_parts_land_on_the_floor_with_real_world_extents() {
    for (id, _, _) in PIXEL_ICONS {
        let spec = spec_of(id);
        let mesh = build_entity_rig_mesh(spec, EntityPose::default());
        let (lo, hi) = bounds(&mesh);
        // `IronGolemModel` hangs its 30 px arms two pixels under the sole
        // plane; nothing else may sink further or float away.
        assert!(lo[1] >= -0.15, "id {id} sinks to {}", lo[1]);
        assert!(lo[1] <= 0.30, "id {id} floats at {}", lo[1]);
        assert!(hi[1] > lo[1], "id {id} has no height");
        assert!(
            hi[1] - lo[1] <= spec.height * 2.2 + 0.2,
            "id {id} is {} tall for a {} box",
            hi[1] - lo[1],
            spec.height
        );
    }
}

#[test]
fn creeper_keeps_the_creeper_model_silhouette() {
    let spec = spec_of(23);
    let mesh = build_entity_rig_mesh(spec, EntityPose::default());
    let (lo, hi) = bounds(&mesh);
    // Head `8×8×8` on an armless `8×12×4` torso: 26 model pixels tall.
    assert!((hi[1] - 26.0 / 16.0).abs() < 1e-4, "head top {}", hi[1]);
    assert!((hi[0] - lo[0] - 0.5).abs() < 1e-4, "body width {}", hi[0] - lo[0]);
    // Four `4×6×4` legs sharing the `y = 6` joint, one in each corner of
    // the `8×8` footprint (centres `±2` on X, `±3` on Z).
    let feet: Vec<[f32; 3]> = mesh
        .quads
        .iter()
        .filter(|quad| quad.normal[1] < -0.9 && centroid(quad)[1] < 0.05)
        .map(centroid)
        .collect();
    assert_eq!(feet.len(), 4, "four creeper feet");
    for foot in &feet {
        assert!((foot[0].abs() - 0.125).abs() < 1e-4, "foot x {foot:?}");
        assert!((foot[2].abs() - 0.1875).abs() < 1e-4, "foot z {foot:?}");
    }
    assert!(
        feet.iter().any(|foot| foot[0] < 0.0) && feet.iter().any(|foot| foot[0] > 0.0),
        "legs must straddle the body"
    );
    // A primed creeper swells instead of changing its part list.
    let swelled = build_entity_rig_mesh_with_pose(
        spec,
        EntityRigPose {
            swell_amount: 1.0,
            ..EntityRigPose::default()
        },
    );
    assert_eq!(swelled.quads.len(), mesh.quads.len());
    let (slo, _) = bounds(&swelled);
    assert!(slo[0] < lo[0], "swell must widen the silhouette");
}

#[test]
fn wither_has_three_skulls_and_a_rib_skeleton() {
    let mesh = build_entity_rig_mesh(spec_of(119), EntityPose::default());
    let heads: Vec<[f32; 3]> = mesh
        .quads
        .iter()
        .map(centroid)
        .filter(|center| center[1] > 1.6)
        .collect();
    let left = heads.iter().filter(|center| center[0] < -0.3).count();
    let center = heads.iter().filter(|center| center[0].abs() <= 0.3).count();
    let right = heads.iter().filter(|center| center[0] > 0.3).count();
    assert!(left >= 6, "left skull quads {left}");
    assert!(center >= 6, "center skull quads {center}");
    assert!(right >= 6, "right skull quads {right}");
    let (lo, hi) = bounds(&mesh);
    assert!(hi[0] - lo[0] > 1.2, "side skulls must flank the body");
    // The armored half-health state adds shells without moving parts.
    let armored = build_entity_rig_mesh_with_pose(
        spec_of(119),
        EntityRigPose {
            wither_armored: true,
            ..EntityRigPose::default()
        },
    );
    assert!(armored.quads.len() > mesh.quads.len());
}

#[test]
fn spider_has_eight_splayed_legs_and_a_cave_spider_side() {
    let spider = build_entity_rig_mesh(spec_of(100), EntityPose::default());
    let (lo, hi) = bounds(&spider);
    // Eight `16×2×2` legs splay outward and downward, so the mesh is
    // wider than the `10×8×12` abdomen and the 8 px head.
    assert!(hi[0] - lo[0] > 1.6, "leg span {}", hi[0] - lo[0]);
    // Four legs per side, each a `16×2×2` beam plus a claw pad: the parts
    // that reach past the abdomen can only be those sixteen leg boxes.
    let legs = spider
        .quads
        .iter()
        .filter(|quad| quad.positions.iter().any(|point| point[0].abs() > 0.55))
        .count();
    assert!(legs >= 8 * 5, "eight spider legs reach out: {legs}");
    let cave = build_entity_rig_mesh(spec_of(16), EntityPose::default());
    let (clo, chi) = bounds(&cave);
    let ratio = (chi[0] - clo[0]) / (hi[0] - lo[0]);
    assert!(
        (ratio - 0.7).abs() < 0.02,
        "cave spider must draw the same model at 0.7×, got {ratio}"
    );
}

#[test]
fn ghast_has_a_cube_body_and_nine_tentacles() {
    let spec = spec_of(45);
    let mesh = build_entity_rig_mesh(spec, EntityPose::default());
    // Each tentacle contributes exactly one downward-facing tip.
    let tips = mesh
        .quads
        .iter()
        // Below one block: the tentacle tips, and nothing of the body.
        .filter(|quad| quad.normal[1] < -0.9 && centroid(quad)[1] < 1.0)
        .count();
    assert_eq!(tips, 9, "nine ghast tentacles");
    // A 16×16×16 cube at the registry's 4-block width (measured on the
    // body quads themselves, since tilted outer tentacles swing slightly
    // outside the cube).
    let body_quads: Vec<_> = mesh
        .quads
        .iter()
        .filter(|quad| centroid(quad)[1] > 3.0)
        .collect();
    let body_min_x = body_quads
        .iter()
        .flat_map(|q| q.positions.iter().map(|p| p[0]))
        .fold(f32::INFINITY, f32::min);
    let body_max_x = body_quads
        .iter()
        .flat_map(|q| q.positions.iter().map(|p| p[0]))
        .fold(f32::NEG_INFINITY, f32::max);
    assert!(
        (body_max_x - body_min_x - spec.width).abs() < 0.05,
        "body width: got {} expected {}",
        body_max_x - body_min_x,
        spec.width
    );
    let body = mesh
        .quads
        .iter()
        .filter(|quad| quad.normal[0].abs() > 0.9 && extent(quad)[1] > 3.5)
        .count();
    assert_eq!(body, 2, "one cube body, not a stack");
}

#[test]
fn breeze_spins_three_wind_tiers_around_a_central_rod() {
    let mesh = build_entity_rig_mesh(spec_of(12), EntityPose::default());
    // Twelve swirl rods is exactly the count the wind overlay paints.
    let swirl = mesh
        .quads
        .iter()
        .filter(|quad| quad.tint_index == 5)
        .count();
    assert_eq!(swirl, 72, "twelve breeze swirl rods");
    let rods: Vec<[f32; 3]> = mesh
        .quads
        .iter()
        .filter(|quad| quad.tint_index == 5)
        .map(centroid)
        .collect();
    // Each rod is six consecutive quads, so their shared centre is the
    // rod's own height: three tiers of four rods at three heights.
    let centres: Vec<f32> = rods
        .chunks(6)
        .map(|rod| rod.iter().map(|center| center[1]).sum::<f32>() / 6.0)
        .collect();
    assert_eq!(centres.len(), 12, "twelve swirl rods");
    let mut heights: Vec<f32> = centres.iter().map(|y| (y * 16.0).round()).collect();
    heights.sort_by(f32::total_cmp);
    heights.dedup();
    assert_eq!(heights, vec![8.0, 13.0, 18.0], "three wind tiers");
    let central = mesh
        .quads
        .iter()
        .filter(|quad| quad.tint_index == 7)
        .count();
    assert_eq!(central, 6, "one central wind rod");
}

#[test]
fn warden_keeps_its_sculk_tendrils_and_core() {
    let mesh = build_entity_rig_mesh(spec_of(116), EntityPose::default());
    let sculk = mesh
        .quads
        .iter()
        .filter(|quad| quad.tint_index == 9)
        .count();
    assert!(sculk >= 30, "warden sculk accents {sculk}");
    let (lo, hi) = bounds(&mesh);
    assert!(hi[2] - lo[2] >= 10.0 / 16.0, "head depth");
    assert!(hi[0] - lo[0] > 1.5, "arm span");
}

#[test]
fn boats_and_minecarts_are_open_topped_hollow_hulls() {
    for id in [10_u16, 69] {
        let spec = spec_of(id);
        let mesh = build_entity_rig_mesh(spec, EntityPose::default());
        let (lo, hi) = bounds(&mesh);
        let span = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
        let rim = lo[1] + span[1] * 0.85;
        let mut rim_quads = 0;
        for quad in &mesh.quads {
            if quad.normal[1] < 0.7 {
                continue;
            }
            if centroid(quad)[1] < rim {
                continue;
            }
            rim_quads += 1;
            // A solid brick's lid would span the whole footprint at the
            // rim; a hollow hull only has the wall lips and rails there.
            let size = extent(quad);
            assert!(
                size[0].min(size[2]) < 0.35 * span[0].min(span[2]),
                "id {id}: a {size:?} plate caps the hull"
            );
        }
        assert!(rim_quads > 0, "id {id} has no rim detail");
        // No interior lid also means the floor is still a floor.
        let floors = mesh
            .quads
            .iter()
            .filter(|quad| quad.normal[1] < -0.9)
            .count();
        assert!(floors >= 1, "id {id} has no floor underside");
        // Vehicles carry no limb animation: the pose cannot reshape them.
        let moved = build_entity_rig_mesh_with_pose(
            spec,
            EntityRigPose {
                base: EntityPose {
                    limb_swing: 1.3,
                    limb_swing_amount: 1.0,
                    age_ticks: 37.0,
                    ..EntityPose::default()
                },
                ..EntityRigPose::default()
            },
        );
        if id == 10 {
            assert_eq!(moved, mesh, "a boat hull must not swing");
        }
    }
}

#[test]
fn iconic_limbs_wings_tentacles_and_wind_rings_animate() {
    for id in [23_u16, 119, 57, 100, 45, 12, 116] {
        let spec = spec_of(id);
        let rest = build_entity_rig_mesh(spec, EntityPose::default());
        let walking = build_entity_rig_mesh(
            spec,
            EntityPose {
                limb_swing: 0.7,
                limb_swing_amount: 1.0,
                age_ticks: 9.0,
                ..EntityPose::default()
            },
        );
        assert_ne!(rest, walking, "id {id} does not animate");
        assert_valid(&walking);
    }
    // The dragon's wings and neck react to the same pose inputs.
    let dragon = spec_of(31);
    let rest = build_entity_rig_mesh(dragon, EntityPose::default());
    let flap = build_entity_rig_mesh(
        dragon,
        EntityPose {
            limb_swing: 0.7,
            limb_swing_amount: 1.0,
            age_ticks: 9.0,
            ..EntityPose::default()
        },
    );
    assert_ne!(rest, flap, "dragon wings must flap");
    assert_valid(&flap);
    // A creeper's legs actually move: the foot prints shift in Z.
    let creeper = spec_of(23);
    let rest = build_entity_rig_mesh(creeper, EntityPose::default());
    let walk = build_entity_rig_mesh(
        creeper,
        EntityPose {
            limb_swing: 0.0,
            limb_swing_amount: 1.0,
            ..EntityPose::default()
        },
    );
    let rear = |mesh: &ExtrudedMesh| bounds(mesh).1[2];
    assert!(
        rear(&walk) > rear(&rest) + 0.05,
        "creeper legs must swing on the walk cycle: {} vs {}",
        rear(&walk),
        rear(&rest)
    );
}

#[test]
fn pixel_icons_map_their_authored_texture_net() {
    // Creeper head `8×8×8` at `texOffs(0,0)` on the 64×32 sheet: the
    // north strip is `u 8..16, v 8..16`.
    let creeper = build_entity_rig_mesh(spec_of(23), EntityPose::default());
    assert!(
        has_uv_rect(&creeper, [8.0 / 64.0, 8.0 / 32.0, 16.0 / 64.0, 16.0 / 32.0]),
        "creeper head does not sample its authored net"
    );
    // Creeper torso `8×12×4` at `texOffs(16,16)`: `u 20..28, v 20..32`.
    assert!(
        has_uv_rect(
            &creeper,
            [20.0 / 64.0, 20.0 / 32.0, 28.0 / 64.0, 32.0 / 32.0]
        ),
        "creeper torso does not sample its authored net"
    );
    // Ghast body `16×16×16` at `texOffs(0,0)` on the 64×32 sheet.
    let ghast = build_entity_rig_mesh(spec_of(45), EntityPose::default());
    assert!(
        has_uv_rect(
            &ghast,
            [16.0 / 64.0, 16.0 / 32.0, 32.0 / 64.0, 32.0 / 32.0]
        ),
        "ghast body does not sample its authored net"
    );
    // Every icon keeps its UVs inside the sheet with a live rect.
    for (id, _, _) in PIXEL_ICONS {
        assert_valid(&build_entity_rig_mesh(spec_of(id), EntityPose::default()));
    }
}

#[test]
fn experience_orb_keeps_the_vanilla_billboard_quad() {
    // `ExperienceOrbRenderer` (`gkn`) draws one camera-facing quad and no
    // model, so the iconic orb is already the vanilla one: an octahedron
    // here would be a parity regression, not an upgrade.
    let mesh = build_entity_rig_mesh(spec_of(EXPERIENCE_ORB_ENTITY_TYPE_ID), EntityPose::default());
    assert_eq!(mesh.quads.len(), 1, "`gkn` emits one quad and no model");
    assert_valid(&mesh);
    let size = extent(&mesh.quads[0]);
    assert!(
        (size[0] - EXPERIENCE_ORB_SCALE).abs() < 1e-4,
        "orb quad width {}",
        size[0]
    );
}

#[test]
fn all_130_protocol_ids_classify_and_build_without_panic() {
    for id in 0..=129u16 {
        let spec = classify_entity_rig(id).expect("protocol-767 entity must classify");
        assert_eq!(spec.entity_type_id, id);
        let mesh = build_entity_rig_mesh(spec, EntityPose::default());
        assert_valid(&mesh);
        assert_eq!(
            mesh,
            build_entity_rig_mesh(spec, EntityPose::default()),
            "id {id} is not deterministic"
        );
    }
}
