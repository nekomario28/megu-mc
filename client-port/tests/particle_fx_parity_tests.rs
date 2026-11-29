// SPDX-License-Identifier: LGPL-3.0-or-later

//! Focused vanilla parity pins for the particle/effect lanes:
//! `Particle.tick`/`move` 20 Hz collision and light packing (`gcn`,
//! `LevelRenderer.getLightColor`, `LightTexture.pack`), `LightningBoltRenderer`
//! (`glj`), and the end-crystal beam (`gkd`/`gke`).

use megu_client_mesh::entity_aux_visuals::{
    end_crystal_beam_quads, lightning_bolt_quads, EntityAuxQuad, END_CRYSTAL_BEAM_SIDES,
    LIGHTNING_BOLT_LAYERS, LIGHTNING_BOLT_LIGHT,
};
use megu_client_mesh::firework_particles::{
    pack_vanilla_particle_light, step_particle_20hz_with_collision, VanillaParticleLight,
    VanillaParticleStep, VANILLA_PARTICLE_FULL_BRIGHT_LIGHT,
};

fn no_blocks(_: [f64; 6]) -> Vec<[f64; 6]> {
    Vec::new()
}

fn solid_floor(_: [f64; 6]) -> Vec<[f64; 6]> {
    // Unit floor whose top face is y = 0.
    vec![[0.0, -1.0, 0.0, 1.0, 0.0, 1.0]]
}

#[test]
fn particle_20hz_lands_on_floor_and_applies_ground_friction() {
    let mut step =
        VanillaParticleStep::new([0.5, 0.05, 0.5], [0.2, -0.1, 0.0], 0.1, 0.91, 20, false);
    let mut calls = 0usize;
    let alive =
        step_particle_20hz_with_collision(&mut step, 1, &mut solid_floor, &mut |_, _, _| {
            calls += 1;
            None
        });
    assert!(alive);
    assert!(step.ticks.on_ground);
    assert!((step.ticks.pos[1] - 0.0).abs() < 1e-6);
    // `terrain_tick`: friction 0.91 on every axis, then on-ground 0.7 on X/Z.
    assert!((step.ticks.vel[0] - 0.2 * 0.91 * 0.7).abs() < 1e-6);
    assert!((step.ticks.vel[2] - 0.0).abs() < 1e-9);
    assert_eq!(calls, 1);
}

#[test]
fn particle_world_light_packs_sampled_layers_and_fullbright_overrides() {
    let mut step =
        VanillaParticleStep::new([10.5, 64.25, 20.5], [0.0, 0.0, 0.0], 0.0, 1.0, 20, false);
    let mut sampled = Vec::new();
    let light = step.world_light_at(&mut |x, y, z| {
        sampled.push([x, y, z]);
        Some(VanillaParticleLight {
            block_light: 3,
            sky_light: 9,
        })
    });
    assert_eq!(sampled, vec![[10, 64, 20]]);
    assert_eq!(light, pack_vanilla_particle_light(3, 9));
    assert_eq!(light, 0x900030);

    let mut emissive =
        VanillaParticleStep::new([0.0, 0.0, 0.0], [0.0, 0.0, 0.0], 0.0, 1.0, 20, true);
    let mut calls = 0usize;
    let light = emissive.world_light_at(&mut |_, _, _| {
        calls += 1;
        Some(VanillaParticleLight {
            block_light: 15,
            sky_light: 15,
        })
    });
    assert_eq!(light, VANILLA_PARTICLE_FULL_BRIGHT_LIGHT);
    assert_eq!(light, 0xF000F0);
    assert_eq!(calls, 0);
}

fn assert_aux_quad_sane(quad: &EntityAuxQuad) {
    for vertex in &quad.vertices {
        assert!(vertex.position.iter().all(|v| v.is_finite()));
        assert!(vertex.normal.iter().all(|v| v.is_finite()));
        assert!(vertex.color.iter().all(|v| v.is_finite()));
    }
}

#[test]
fn lightning_bolt_is_deterministic_seeded_128_block_jagged_geometry() {
    let origin = [12.0, 64.0, -8.0];
    let first = lightning_bolt_quads(0x1234_5678_9abc_def0, origin);
    let second = lightning_bolt_quads(0x1234_5678_9abc_def0, origin);
    assert_eq!(first, second);
    // 4 layers x (8 spine segments + 3 + 3 branch segments) x 4 quads.
    assert_eq!(first.len(), LIGHTNING_BOLT_LAYERS * 14 * 4);
    assert_eq!(first.len(), 224);
    for quad in &first {
        assert_aux_quad_sane(quad);
        assert_eq!(quad.vertices[0].color, [0.45, 0.45, 0.5, 0.3]);
        assert_eq!(quad.vertices[0].light, LIGHTNING_BOLT_LIGHT);
    }
    let min_y = first
        .iter()
        .flat_map(|quad| quad.vertices.iter())
        .map(|vertex| vertex.position[1])
        .fold(f32::INFINITY, f32::min);
    let max_y = first
        .iter()
        .flat_map(|quad| quad.vertices.iter())
        .map(|vertex| vertex.position[1])
        .fold(f32::NEG_INFINITY, f32::max);
    // Spine segment 7 tops out at `(7 + 1) * 16 = 128` blocks above origin.
    assert!((min_y - origin[1]).abs() < 1e-4);
    assert!((max_y - (origin[1] + 128.0)).abs() < 1e-3);
    // The seeded X/Z walk must actually leave the bolt axis.
    let spread = first
        .iter()
        .flat_map(|quad| quad.vertices.iter())
        .map(|vertex| {
            (vertex.position[0] - origin[0]).abs() + (vertex.position[2] - origin[2]).abs()
        })
        .fold(0.0f32, f32::max);
    assert!(spread > 1.0, "seeded bolt did not jag off-axis: {spread}");
}

#[test]
fn end_crystal_beam_aligns_to_vector_with_scrolling_uvs() {
    let origin = [0.0, 0.0, 0.0];
    let vector = [0.0, 0.0, 10.0];
    let light = 0xF000F0;
    let beam0 = end_crystal_beam_quads(origin, vector, 0, 0.0, light);
    let beam1 = end_crystal_beam_quads(origin, vector, 1, 0.0, light);
    assert_eq!(beam0.len(), END_CRYSTAL_BEAM_SIDES);
    assert_eq!(beam0.len(), 8);
    for (side, quad) in beam0.iter().enumerate() {
        assert_aux_quad_sane(quad);
        assert_eq!(quad.vertices[0].uv[0], side as f32 / 8.0);
        assert_eq!(quad.vertices[2].uv[0], (side + 1) as f32 / 8.0);
        // Black inner ring -> white outer ring, matching `setColor(-16777216)`
        // at z=0 and `setColor(-1)` at the beam end.
        assert_eq!(quad.vertices[0].color, [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(quad.vertices[3].color, [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(quad.vertices[1].color, [1.0, 1.0, 1.0, 1.0]);
        assert_eq!(quad.vertices[2].color, [1.0, 1.0, 1.0, 1.0]);
        assert!(quad.vertices.iter().all(|vertex| vertex.light == light));
    }

    // For a +Z beam the outer ring sits at z = 10 and the inner ring at z = 0.
    let z_at = |quad: &EntityAuxQuad, index: usize| quad.vertices[index].position[2];
    for quad in &beam0 {
        assert!((z_at(quad, 0) - 0.0).abs() < 1e-4);
        assert!((z_at(quad, 3) - 0.0).abs() < 1e-4);
        assert!((z_at(quad, 1) - 10.0).abs() < 1e-4);
        assert!((z_at(quad, 2) - 10.0).abs() < 1e-4);
    }

    // `-(age + partial) * 0.01` scrolls both UV rows by exactly 0.01 per tick.
    let scroll_delta = beam0[0].vertices[1].uv[1] - beam1[0].vertices[1].uv[1];
    assert!((scroll_delta - 0.01).abs() < 1e-6);
    let inner_delta = beam0[0].vertices[0].uv[1] - beam1[0].vertices[0].uv[1];
    assert!((inner_delta - 0.01).abs() < 1e-6);
}

#[test]
fn no_blocks_particle_still_advances_and_packs_light() {
    let mut step =
        VanillaParticleStep::new([0.0, 70.0, 0.0], [0.0, -0.5, 0.0], 0.0, 1.0, 20, false);
    assert!(step_particle_20hz_with_collision(
        &mut step,
        1,
        &mut no_blocks,
        &mut |_, _, _| Some(VanillaParticleLight {
            block_light: 3,
            sky_light: 9,
        })
    ));
    assert!((step.ticks.pos[1] - 69.5).abs() < 1e-6);
    assert!(!step.ticks.on_ground);
    assert_eq!(step.world_light, 0x900030);
}
