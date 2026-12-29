// SPDX-License-Identifier: LGPL-3.0-or-later
//! Regression coverage for the composed color+depth pass draw order.
//! Translucent terrain water must be encoded strictly after every
//! depth-writing opaque stream — opaque 6-DOF sub-worlds, GPU-instanced
//! Create mechanical parts and opaque entities/BER — and strictly
//! before the alpha-blended sub-world entries and particles. Encoding
//! water first starves submerged water wheels, cogwheels, shafts and
//! contraptions of the surface blend (the Create × wgpu × shaderpack
//! coexistence ordering bug).

use std::path::Path;

/// Slice one method body out of a source file between `start_marker` and the
/// next `end_marker`.
fn method_body(rel_path: &str, start_marker: &str, end_marker: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel_path);
    let source = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {rel_path}: {e}"));
    let start = source
        .find(start_marker)
        .unwrap_or_else(|| panic!("{start_marker:?} must exist in {rel_path}"));
    let end = source[start..]
        .find(end_marker)
        .map(|i| start + i)
        .unwrap_or_else(|| panic!("{end_marker:?} must follow {start_marker:?} in {rel_path}"));
    source[start..end].to_string()
}

fn position(body: &str, label: &str, marker: &str) -> usize {
    body.find(marker)
        .unwrap_or_else(|| panic!("draw-phase marker missing from {label}: {marker:?}"))
}

#[test]
fn composed_pass_draw_order_contract() {
    // fe2b89975 split the composed world pass into stage helpers; check both
    // the top-level stage order in `record_composed_world_pass` and the draw
    // order inside each helper so reordering inside or across stages fails.
    let pass = method_body(
        "src/renderer.rs",
        "fn record_composed_world_pass(",
        "fn record_opaque_objects(",
    );
    let opaque_terrain = position(
        &pass,
        "record_composed_world_pass",
        "encode_opaque_terrain(",
    );
    let opaque_stage = position(
        &pass,
        "record_composed_world_pass",
        "self.record_opaque_objects(&mut pass, target, draws)",
    );
    let translucent_stage = position(
        &pass,
        "record_composed_world_pass",
        "self.record_translucent_terrain(&mut pass, target, draws)",
    );
    let alpha_subworld_stage = position(
        &pass,
        "record_composed_world_pass",
        "self.record_alpha_subworlds(&mut pass, target, draws)",
    );
    let particles_debug_stage = position(
        &pass,
        "record_composed_world_pass",
        "self.record_particles_and_debug_lines(",
    );
    assert!(
        opaque_terrain < opaque_stage,
        "opaque terrain must precede opaque objects"
    );
    assert!(
        opaque_stage < translucent_stage,
        "opaque objects must precede translucent terrain and water"
    );
    assert!(
        translucent_stage < alpha_subworld_stage,
        "translucent terrain and water must precede alpha-blended sub-world entries"
    );
    assert!(
        alpha_subworld_stage < particles_debug_stage,
        "alpha-blended sub-world entries must precede particles and debug lines"
    );

    // Opaque stage: sub-world entries, instanced mechanical parts, entities/BER.
    let opaque = method_body(
        "src/renderer.rs",
        "fn record_opaque_objects(",
        "fn record_translucent_terrain(",
    );
    let opaque_subworld = position(
        &opaque,
        "record_opaque_objects",
        "pass.set_pipeline(&lit_opaque_pipeline);",
    );
    let instanced_parts = position(
        &opaque,
        "record_opaque_objects",
        "for batch in subworld_gpu.batches() {",
    );
    let entity_ber = position(
        &opaque,
        "record_opaque_objects",
        "if let Some(mesh) = entity_ber {",
    );
    assert!(
        opaque_subworld < instanced_parts,
        "opaque sub-world entries must precede instanced mechanical parts"
    );
    assert!(
        instanced_parts < entity_ber,
        "instanced mechanical parts must precede opaque entities/BER"
    );

    // Translucent stage: translucent terrain precedes the dedicated water pass.
    let translucent = method_body(
        "src/renderer.rs",
        "fn record_translucent_terrain(",
        "fn record_alpha_subworlds(",
    );
    let translucent_terrain = position(
        &translucent,
        "record_translucent_terrain",
        "pass.set_pipeline(&gpu.terrain_alpha_pipeline);",
    );
    let water = position(
        &translucent,
        "record_translucent_terrain",
        "pass.set_pipeline(&water.pipeline);",
    );
    assert!(
        translucent_terrain < water,
        "translucent terrain must precede the water pass"
    );

    // Alpha sub-world stage binds `lit_alpha_pipeline`.
    let alpha_subworlds = method_body(
        "src/renderer.rs",
        "fn record_alpha_subworlds(",
        "fn record_particles_and_debug_lines(",
    );
    let _ = position(
        &alpha_subworlds,
        "record_alpha_subworlds",
        "pass.set_pipeline(&lit_alpha_pipeline);",
    );

    // Final stage: particles precede debug lines, which draw `self.debug_lines`.
    let tail = method_body(
        "src/renderer.rs",
        "fn record_particles_and_debug_lines(",
        "fn encode_composed_post_world(",
    );
    let particles = position(
        &tail,
        "record_particles_and_debug_lines",
        "if let Some(mesh) = particles {",
    );
    let debug_lines = position(
        &tail,
        "record_particles_and_debug_lines",
        "self.record_debug_line_draws(pass, gpu, size);",
    );
    assert!(particles < debug_lines, "debug lines must draw last");

    let debug_fn = method_body(
        "src/renderer/world_env.rs",
        "fn record_debug_line_draws(",
        "pub fn set_first_person_viewmodel(",
    );
    let _ = position(
        &debug_fn,
        "record_debug_line_draws",
        "if let Some((buffer, count, _)) = &self.debug_lines {",
    );
}
