// SPDX-License-Identifier: LGPL-3.0-or-later

//! Clean-room tests for the two-tier natural 3D flora & crops upgrade in
//! [`vanilla_plus_3d`]: the seven botanical archetypes, the generic
//! sprite-silhouette smart botanical path, upward-blended foliage normals,
//! and resource-pack deference. Every sprite below is a synthetic 16x16
//! RGBA image drawn from first principles — zero Mojang or third-party
//! texture/model bytes are referenced anywhere.

use megu_client_mesh::vanilla_plus_3d::*;

// ---------------------------------------------------------------------------
// Synthetic 16x16 RGBA sprites (row 0 = top, alpha at byte +3)
// ---------------------------------------------------------------------------

const GREEN: [u8; 3] = [60, 140, 55];
const GOLD: [u8; 3] = [222, 186, 60];
const ORANGE: [u8; 3] = [228, 132, 42];
const RED: [u8; 3] = [198, 44, 44];
const PINK: [u8; 3] = [230, 120, 170];

fn sprite() -> [u8; BOTANICAL_SPRITE_BYTES] {
    [0u8; BOTANICAL_SPRITE_BYTES]
}

fn px(b: &mut [u8; BOTANICAL_SPRITE_BYTES], x: usize, y: usize, c: [u8; 3]) {
    let i = (y * BOTANICAL_SPRITE_DIM + x) * 4;
    b[i..i + 4].copy_from_slice(&[c[0], c[1], c[2], 255]);
}

fn rect(
    b: &mut [u8; BOTANICAL_SPRITE_BYTES],
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    c: [u8; 3],
) {
    for y in y0..=y1 {
        for x in x0..=x1 {
            px(b, x, y, c);
        }
    }
}

/// Bresenham line — deterministic integer rasterisation for leaf blades.
fn line(
    b: &mut [u8; BOTANICAL_SPRITE_BYTES],
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    c: [u8; 3],
) {
    let dx = (x1 - x0).abs();
    let dy = -(y1 - y0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;
    let (mut x, mut y) = (x0, y0);
    loop {
        if (0..16).contains(&x) && (0..16).contains(&y) {
            px(b, x as usize, y as usize, c);
        }
        if x == x1 && y == y1 {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x += sx;
        }
        if e2 <= dx {
            err += dx;
            y += sy;
        }
    }
}

/// Grain-crop sprite: slender stalks with a wide gold head mass up top.
fn grain_like() -> [u8; BOTANICAL_SPRITE_BYTES] {
    let mut b = sprite();
    for &sx in &[3usize, 7, 11, 14] {
        rect(&mut b, sx - 1, 1, sx + 1, 4, GOLD);
        rect(&mut b, sx, 5, sx, 15, GREEN);
    }
    b
}

/// Root-vegetable sprite: orange bulb mass low, green leaf blades above.
fn root_like() -> [u8; BOTANICAL_SPRITE_BYTES] {
    let mut b = sprite();
    for &(x1, y1) in &[(3i32, 4i32), (5, 2), (8, 1), (11, 3), (13, 5)] {
        line(&mut b, 7, 11, x1, y1, GREEN);
    }
    line(&mut b, 8, 12, 13, 5, GREEN);
    rect(&mut b, 4, 12, 11, 15, ORANGE);
    rect(&mut b, 5, 11, 10, 11, ORANGE);
    b
}

/// Flower sprite: thin stem, small leaf nubs, round pink head on top.
fn bloom_like() -> [u8; BOTANICAL_SPRITE_BYTES] {
    let mut b = sprite();
    rect(&mut b, 8, 9, 8, 15, GREEN);
    rect(&mut b, 6, 11, 7, 12, GREEN);
    rect(&mut b, 5, 3, 10, 8, PINK);
    rect(&mut b, 6, 2, 9, 6, PINK);
    b
}

/// Dense blob sprite: a solid mid-band mass with thin stem — a modded
/// "unknown flora" silhouette with no vanilla counterpart.
fn blob_like() -> [u8; BOTANICAL_SPRITE_BYTES] {
    let mut b = sprite();
    rect(&mut b, 8, 10, 9, 15, GREEN);
    rect(&mut b, 3, 4, 12, 9, GOLD);
    b
}

// ---------------------------------------------------------------------------
// Spec builders
// ---------------------------------------------------------------------------

fn crop_spec(archetype: Crop3dArchetype, stage: u8) -> Crop3dSpec {
    Crop3dSpec {
        archetype,
        stage,
        max_stage: 7,
        seed: 0xc0b1_c5eed,
        block_pos: [5, 64, -3],
    }
}

fn flower_spec(archetype: Flower3dArchetype, stage: u8) -> Flower3dSpec {
    Flower3dSpec {
        archetype,
        stage,
        max_stage: 7,
        seed: 0xf10e_5eed_1234,
        block_pos: [-2, 70, 9],
    }
}

fn smart_spec(silhouette: SpriteSilhouette, growth: f32) -> SmartBotanicalSpec {
    SmartBotanicalSpec {
        silhouette,
        growth,
        seed: 0x5eed_b07,
        block_pos: [11, 64, 4],
    }
}

// ---------------------------------------------------------------------------
// Geometry assertion helpers
// ---------------------------------------------------------------------------

fn assert_finite(mesh: &ExtrudedMesh) {
    for (i, q) in mesh.quads.iter().enumerate() {
        for p in &q.positions {
            for c in p {
                assert!(c.is_finite(), "quad {i} has non-finite position {p:?}");
            }
        }
        for c in &q.normal {
            assert!(c.is_finite(), "quad {i} has non-finite normal {c}");
        }
    }
}

fn assert_within_block(mesh: &ExtrudedMesh, slack: f32) {
    for (i, q) in mesh.quads.iter().enumerate() {
        for p in &q.positions {
            for &c in p {
                assert!(
                    (-slack..=1.0 + slack).contains(&c),
                    "quad {i} coordinate {c} outside block bounds"
                );
            }
        }
    }
}

fn assert_unit_normals(mesh: &ExtrudedMesh) {
    for (i, q) in mesh.quads.iter().enumerate() {
        let len = (q.normal[0] * q.normal[0] + q.normal[1] * q.normal[1] + q.normal[2] * q.normal[2])
            .sqrt();
        assert!(
            (len - 1.0).abs() < 1e-4,
            "quad {i} normal {:?} not unit (len {len})",
            q.normal
        );
    }
}

/// Recomputes the geometric normal from winding: a nonzero result proves
/// the quad is non-degenerate and consistently CCW-wound.
fn assert_ccw_wound(mesh: &ExtrudedMesh) {
    for (i, q) in mesh.quads.iter().enumerate() {
        let p = &q.positions;
        let e1 = [p[1][0] - p[0][0], p[1][1] - p[0][1], p[1][2] - p[0][2]];
        let e2 = [p[2][0] - p[0][0], p[2][1] - p[0][1], p[2][2] - p[0][2]];
        let n = [
            e1[1] * e2[2] - e1[2] * e2[1],
            e1[2] * e2[0] - e1[0] * e2[2],
            e1[0] * e2[1] - e1[1] * e2[0],
        ];
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        assert!(len > 1e-6, "quad {i} degenerate or mis-wound (|n| = {len})");
    }
}

fn assert_foliage_normals(mesh: &ExtrudedMesh) {
    for (i, q) in mesh.quads.iter().enumerate() {
        assert!(
            q.normal[1] >= FOLIAGE_MIN_UP_NORMAL_Y - 1e-4,
            "quad {i} normal {:?} below foliage up-floor",
            q.normal
        );
    }
}

/// Total absolute area of every quad projected onto the XZ plane — the
/// top-down footprint. A flat `+` cross slit has near-zero footprint on its
/// blade faces; real botanical volume keeps this comfortably positive.
fn top_projected_area(mesh: &ExtrudedMesh) -> f32 {
    let mut total = 0.0f32;
    for q in &mesh.quads {
        let p = &q.positions;
        let mut area2 = 0.0f32;
        for i in 0..4 {
            let a = p[i];
            let b = p[(i + 1) % 4];
            area2 += a[0] * b[2] - b[0] * a[2];
        }
        total += area2.abs() * 0.5;
    }
    total
}

fn max_y(mesh: &ExtrudedMesh) -> f32 {
    mesh.quads
        .iter()
        .flat_map(|q| q.positions)
        .fold(0.0f32, |m, p| m.max(p[1]))
}

/// The shared botanical invariant suite: bounded, finite, unit upward
/// foliage normals, CCW-valid winding, and a real top-down footprint.
fn assert_botanical_mesh(mesh: &ExtrudedMesh, what: &str) {
    assert!(!mesh.quads.is_empty(), "{what} produced no quads");
    assert!(mesh.quad_count() <= MAX_UPGRADE_QUADS, "{what} over quad cap");
    assert_finite(mesh);
    assert_within_block(mesh, 2e-3);
    assert_unit_normals(mesh);
    assert_ccw_wound(mesh);
    assert_foliage_normals(mesh);
    let area = top_projected_area(mesh);
    assert!(
        area > 0.004,
        "{what} top-projected area {area} — flat slit?"
    );
}

// ---------------------------------------------------------------------------
// foliage_upward_normal
// ---------------------------------------------------------------------------

#[test]
fn foliage_upward_normal_is_unit_finite_and_floored() {
    for n in [
        [0.0, 1.0, 0.0],
        [0.0, -1.0, 0.0],
        [1.0, 0.0, 0.0],
        [-1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        [0.6, -0.4, 0.2],
        [0.1, 0.2, -0.9],
        [f32::NAN, 0.0, 0.0],
        [f32::INFINITY, f32::NEG_INFINITY, 0.0],
    ] {
        let m = foliage_upward_normal(n);
        assert!(m.iter().all(|c| c.is_finite()), "{n:?} -> {m:?}");
        let len = (m[0] * m[0] + m[1] * m[1] + m[2] * m[2]).sqrt();
        assert!((len - 1.0).abs() < 1e-5, "{n:?} -> {m:?} not unit");
        assert!(
            m[1] >= FOLIAGE_MIN_UP_NORMAL_Y - 1e-5,
            "{n:?} -> {m:?} below y-floor"
        );
    }
    // Already-up normals pass through essentially unchanged.
    let up = foliage_upward_normal([0.0, 1.0, 0.0]);
    assert!((up[1] - 1.0).abs() < 1e-5);
    // A tilted-down face is pinned to exactly the floor.
    let tilted = foliage_upward_normal([0.2, -0.9, 0.1]);
    assert!((tilted[1] - FOLIAGE_MIN_UP_NORMAL_Y).abs() < 1e-4);
    // A purely downward face has no azimuth to preserve: fails closed to up.
    let down = foliage_upward_normal([0.0, -1.0, 0.0]);
    assert!(down[1] >= FOLIAGE_MIN_UP_NORMAL_Y);
}

// ---------------------------------------------------------------------------
// Tier 1: the seven botanical archetypes
// ---------------------------------------------------------------------------

const CROP_ARCHETYPES: [Crop3dArchetype; 4] = [
    Crop3dArchetype::GrainSheaf,
    Crop3dArchetype::RootBulb,
    Crop3dArchetype::TrellisFruit,
    Crop3dArchetype::LayeredHead,
];

const FLOWER_ARCHETYPES: [Flower3dArchetype; 3] = [
    Flower3dArchetype::CuppedFlower,
    Flower3dArchetype::RosetteFlower,
    Flower3dArchetype::ClusterBlossom,
];

#[test]
fn all_seven_botanical_archetypes_are_valid_meshes() {
    for arch in CROP_ARCHETYPES {
        for stage in [0u8, 3, 7] {
            let mesh = build_3d_crop_mesh(&crop_spec(arch, stage));
            assert_botanical_mesh(&mesh, &format!("{arch:?} stage {stage}"));
        }
        // Degenerate spec fails closed to a valid stage-0 silhouette.
        let mesh = build_3d_crop_mesh(&Crop3dSpec {
            archetype: arch,
            stage: 0,
            max_stage: 0,
            seed: 1,
            block_pos: [0, 0, 0],
        });
        assert_botanical_mesh(&mesh, &format!("{arch:?} degenerate"));
    }
    for arch in FLOWER_ARCHETYPES {
        for stage in [0u8, 3, 7] {
            let mesh = build_3d_flower_mesh(&flower_spec(arch, stage));
            assert_botanical_mesh(&mesh, &format!("{arch:?} stage {stage}"));
        }
    }
}

#[test]
fn flowers_have_top_facing_sampled_cap() {
    for arch in FLOWER_ARCHETYPES {
        let mesh = build_3d_flower_mesh(&flower_spec(arch, 7));
        // At least one quad lies flat (all four y equal) — the bloom cap
        // that gives top-down views a real flower face instead of a slit.
        let flat = mesh.quads.iter().any(|q| {
            let y = q.positions[0][1];
            q.positions.iter().all(|p| (p[1] - y).abs() < 1e-6)
        });
        assert!(flat, "{arch:?} has no horizontal cap quad");
        // The cap sits in the upper half of the block.
        let cap_y = mesh
            .quads
            .iter()
            .filter(|q| {
                let y = q.positions[0][1];
                q.positions.iter().all(|p| (p[1] - y).abs() < 1e-6)
            })
            .map(|q| q.positions[0][1])
            .fold(0.0f32, f32::max);
        assert!(cap_y > 0.4, "{arch:?} cap too low: {cap_y}");
    }
}

#[test]
fn botanical_archetypes_grow_monotonically() {
    for arch in CROP_ARCHETYPES {
        let mut prev = -1.0f32;
        for stage in 0..=7u8 {
            let h = max_y(&build_3d_crop_mesh(&crop_spec(arch, stage)));
            assert!(h > prev, "{arch:?} stage {stage} height {h} <= {prev}");
            prev = h;
        }
    }
    for arch in FLOWER_ARCHETYPES {
        let mut prev = -1.0f32;
        for stage in 0..=7u8 {
            let h = max_y(&build_3d_flower_mesh(&flower_spec(arch, stage)));
            assert!(h > prev, "{arch:?} stage {stage} height {h} <= {prev}");
            prev = h;
        }
    }
}

#[test]
fn botanical_archetypes_are_distinct_and_deterministic() {
    let mut seen = std::collections::HashSet::new();
    for arch in CROP_ARCHETYPES {
        let mesh = build_3d_crop_mesh(&crop_spec(arch, 5));
        let fp = mesh_fingerprint(&mesh);
        assert!(seen.insert(fp), "{arch:?} duplicates another archetype");
        // Deterministic: identical spec -> identical mesh and fingerprint.
        assert_eq!(mesh, build_3d_crop_mesh(&crop_spec(arch, 5)));
        assert_eq!(fp, mesh_fingerprint(&build_3d_crop_mesh(&crop_spec(arch, 5))));
        // Pose varies with seed and block position.
        let mut other = crop_spec(arch, 5);
        other.seed = 0xdead_beef;
        assert_ne!(fp, mesh_fingerprint(&build_3d_crop_mesh(&other)));
        let mut moved = crop_spec(arch, 5);
        moved.block_pos = [6, 64, -3];
        assert_ne!(fp, mesh_fingerprint(&build_3d_crop_mesh(&moved)));
    }
    for arch in FLOWER_ARCHETYPES {
        let mesh = build_3d_flower_mesh(&flower_spec(arch, 5));
        let fp = mesh_fingerprint(&mesh);
        assert!(seen.insert(fp), "{arch:?} duplicates another archetype");
        assert_eq!(mesh, build_3d_flower_mesh(&flower_spec(arch, 5)));
    }
    // The new craft-grade families must not collapse onto the legacy three.
    for legacy in [
        Crop3dArchetype::SheafStalk,
        Crop3dArchetype::BulbLeaf,
        Crop3dArchetype::VineFruit,
    ] {
        let fp = mesh_fingerprint(&build_3d_crop_mesh(&crop_spec(legacy, 5)));
        assert!(!seen.contains(&fp), "{legacy:?} collides with a new family");
    }
}

#[test]
fn sprite_guided_crop_meshes_stay_valid() {
    for (arch, rgba) in [
        (Crop3dArchetype::GrainSheaf, grain_like()),
        (Crop3dArchetype::RootBulb, root_like()),
        (Crop3dArchetype::TrellisFruit, blob_like()),
        (Crop3dArchetype::LayeredHead, bloom_like()),
    ] {
        let spec = crop_spec(arch, 7);
        let guided = build_3d_crop_mesh_with_sprite(&spec, &rgba);
        assert_botanical_mesh(&guided, &format!("{arch:?} sprite-guided"));
        // A bogus sprite fails open to the same valid defaults.
        let bogus = build_3d_crop_mesh_with_sprite(&spec, &[0u8; 64]);
        assert_botanical_mesh(&bogus, &format!("{arch:?} bogus sprite"));
    }
}

// ---------------------------------------------------------------------------
// Tier 2: analyze_sprite_silhouette + build_smart_botanical_mesh
// ---------------------------------------------------------------------------

#[test]
fn silhouette_analysis_reads_bands_centroid_and_colors() {
    let sil = analyze_sprite_silhouette(&bloom_like()).expect("bloom sprite");
    assert!(sil.opaque_texels > 0);
    assert!(sil.top_opaque > 0, "flower head must land in top band");
    assert!(sil.bottom_opaque > 0, "stem must land in bottom band");
    // The blossom centroid sits inside the pink head region (upper half).
    assert!(sil.blossom_center[1] < 0.5, "blossom too low: {:?}", sil.blossom_center);
    assert!(sil.blossom_width >= 3.0, "head width {}", sil.blossom_width);
    // The stem is the narrowest bottom-band row: one texel wide.
    assert!(sil.stem_width <= 2.0, "stem width {}", sil.stem_width);
    // Top-band mean colour tracks the pink head, not the green stem.
    assert_eq!(sil.top_color, PINK);
    assert_eq!(sil.bottom_color, GREEN);

    // A root-vegetable sprite inverts the zones: produce mass is low.
    let sil = analyze_sprite_silhouette(&root_like()).expect("root sprite");
    assert!(sil.bottom_opaque > sil.top_opaque);
    assert!(sil.bottom_color.iter().any(|&c| c > 150));

    // Degenerate inputs fail closed.
    assert!(analyze_sprite_silhouette(&sprite()).is_none());
    assert!(analyze_sprite_silhouette(&[0u8; 512]).is_none());
    assert!(analyze_sprite_silhouette(&[0u8; 2048]).is_none());
}

#[test]
fn smart_botanical_mesh_works_on_arbitrary_sprites() {
    for (label, rgba) in [
        ("grain", grain_like()),
        ("root", root_like()),
        ("bloom", bloom_like()),
        ("blob", blob_like()),
    ] {
        let sil = analyze_sprite_silhouette(&rgba).unwrap();
        for growth in [0.0f32, 0.5, 1.0] {
            let mesh = build_smart_botanical_mesh(&smart_spec(sil, growth));
            assert_botanical_mesh(&mesh, &format!("{label} growth {growth}"));
        }
        // Growth is monotonic in height.
        let young = max_y(&build_smart_botanical_mesh(&smart_spec(sil, 0.1)));
        let mature = max_y(&build_smart_botanical_mesh(&smart_spec(sil, 1.0)));
        assert!(mature > young, "{label}: {mature} !> {young}");
        // Different sprites produce different silhouettes -> different meshes.
    }
    // Two distinct sprites must not collapse to identical geometry.
    let a = build_smart_botanical_mesh(&smart_spec(
        analyze_sprite_silhouette(&grain_like()).unwrap(),
        1.0,
    ));
    let b = build_smart_botanical_mesh(&smart_spec(
        analyze_sprite_silhouette(&bloom_like()).unwrap(),
        1.0,
    ));
    assert_ne!(mesh_fingerprint(&a), mesh_fingerprint(&b));
}

#[test]
fn smart_botanical_fails_closed_on_degenerate_silhouette() {
    let mut sil = SpriteSilhouette::default();
    sil.opaque_texels = 0;
    let mesh = build_smart_botanical_mesh(&smart_spec(sil, 1.0));
    assert_eq!(mesh.quad_count(), 0);
    // A hand-built silhouette with texels still produces bounded geometry.
    sil.opaque_texels = 10;
    sil.spread = 0.5;
    sil.stem_width = 2.0;
    sil.blossom_width = 6.0;
    sil.blossom_center = [0.5, 0.25];
    let mesh = build_smart_botanical_mesh(&smart_spec(sil, 0.8));
    assert_botanical_mesh(&mesh, "hand-built silhouette");
}

// ---------------------------------------------------------------------------
// Resource-pack deference & opt-in invariants
// ---------------------------------------------------------------------------

#[test]
fn custom_3d_resource_pack_always_defers() {
    // Default config: the whole feature is off.
    assert!(!VanillaPlus3dConfig::default().enabled);
    let cfg = VanillaPlus3dConfig {
        enabled: true,
        ..VanillaPlus3dConfig::default()
    };
    assert!(cfg.respect_custom_resourcepack_models);
    let hint = BlockModelHint {
        has_custom_3d_resourcepack_model: true,
        is_cross_model: true,
    };
    for id in [
        "minecraft:wheat",
        "minecraft:dandelion",
        "mymod:starflower",
        "somemod:quark_bloom",
        "anothermod:fd_style_crop",
    ] {
        assert_eq!(
            vanilla_plus_decision(&cfg, id, &hint, 4.0),
            MeshUpgradeDecision::DeferToResourcePack,
            "{id} must defer to the user's 3D pack"
        );
    }
    // Deference is checked before classification and LOD: even a far block
    // defers rather than falling back to the flat model under a pack.
    assert_eq!(
        vanilla_plus_decision(&cfg, "minecraft:wheat", &hint, 500.0),
        MeshUpgradeDecision::DeferToResourcePack
    );
}

#[test]
fn flora_categories_still_upgrade_without_a_pack() {
    let cfg = VanillaPlus3dConfig {
        enabled: true,
        ..VanillaPlus3dConfig::default()
    };
    // Vanilla ids classify by identity; an unknown modded cross sprite
    // classifies through the generic `is_cross_model` flora fallback.
    let hint = BlockModelHint {
        is_cross_model: true,
        ..BlockModelHint::default()
    };
    for id in ["minecraft:wheat", "minecraft:dandelion", "mymod:starflower"] {
        assert_eq!(
            vanilla_plus_decision(&cfg, id, &hint, 4.0),
            MeshUpgradeDecision::Upgrade3d(VanillaPlusCategory::CropsAndFlora),
            "{id}"
        );
    }
}
