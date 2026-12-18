// SPDX-License-Identifier: LGPL-3.0-or-later
//! M52-A proofs for the packed baked-terrain quad path:
//!
//! 1. One baked model face now costs a 48-byte storage record instead of
//!    four 32-byte `TerrainVertex` records plus six `u32` indices (152 B) —
//!    a 3.17x VRAM drop with **zero** index buffer and zero per-section
//!    `wgpu::Buffer` objects.
//! 2. The shaped-terrain WGSL the packed pipeline builds really is
//!    `@builtin(vertex_index)`-pulled: real naga parses and validates it for
//!    both precision tiers, `baked_quad_vs` exists as a vertex entry point,
//!    and it declares no `@location` vertex input at all.
//! 3. The vanilla `cutout`/`cutout_mipped` thresholds (`0.1` vs `0.5`) still
//!    select from the record's sprite word.

use megu_client_gpu::live_session::gpu_indirect_policy;
use megu_client_gpu::live_session::hw_adaptive_engine::GpuComputeParadigm;
use megu_client_gpu::renderer::shaped_cutout_lit_wgsl;
use megu_client_gpu::subworld_render::lit_wgsl;
use megu_client_mesh::compact_vertex::{
    pack_baked_quad, unpack_baked_quad, BakedQuadInput, LEGACY_SHAPED_FACE_BYTES,
    PACKED_BAKED_QUAD_BYTES, PACKED_BAKED_QUAD_POSITION_SCALE, PACKED_BAKED_QUAD_UV_SCALE,
    PACKED_BAKED_QUAD_WORDS,
};
use wgpu::naga::front::wgsl;
use wgpu::naga::valid::{Capabilities, ValidationFlags, Validator};
use wgpu::naga::{Binding, ShaderStage};

/// Parse + fully validate a WGSL module with the naga the client ships.
fn compile_and_validate(name: &str, source: &str) -> wgpu::naga::Module {
    let module = wgsl::parse_str(source).unwrap_or_else(|err| {
        panic!(
            "{name}: naga WGSL parse failed:\n{}",
            err.emit_to_string(source)
        )
    });
    Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .unwrap_or_else(|err| {
            panic!(
                "{name}: naga validation failed:\n{}",
                err.emit_to_string(source)
            )
        });
    module
}

/// One up-facing full-block baked face on the vanilla 1/16 model grid, with
/// per-corner AO-baked albedo and per-corner `(block, sky)` light.
fn unit_face() -> BakedQuadInput {
    BakedQuadInput {
        // Sprite 0x2a plus `SHAPED_CUTOUT_MIPPED_BIT`, i.e. leaves.
        sprite_and_flags: 0x8000_002a,
        packed_normal: 0x8000_8000,
        positions: [
            [0.0, 1.0, 0.0],
            [1.0, 1.0, 0.0],
            [1.0, 1.0, 1.0],
            [0.0, 1.0, 1.0],
        ],
        uvs: [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
        albedo_rgb: [0x00c0_8040, 0x00a0_6c34, 0x00a0_6c34, 0x00c0_8040],
        light: [0xf0, 0xe7, 0x60, 0x0f],
    }
}

#[test]
fn packed_quad_record_is_48_bytes_against_a_152_byte_legacy_face() {
    assert_eq!(PACKED_BAKED_QUAD_BYTES, 48);
    assert_eq!(PACKED_BAKED_QUAD_WORDS, 12);
    assert_eq!(LEGACY_SHAPED_FACE_BYTES, 152);
    let reduction = LEGACY_SHAPED_FACE_BYTES as f32 / PACKED_BAKED_QUAD_BYTES as f32;
    assert!(
        reduction >= 3.16,
        "152 B/face to 48 B/quad must be at least 3.16x, got {reduction}"
    );
    // Zero index buffer: the legacy six `u32` per face are gone from the
    // payload entirely, which is why the record no longer needs a
    // `wgpu::BufferUsages::INDEX` object per section.
    assert_eq!(LEGACY_SHAPED_FACE_BYTES - PACKED_BAKED_QUAD_BYTES, 104);
}

#[test]
fn packed_record_round_trips_numeric_face_bit_exactly_where_lossless() {
    let input = unit_face();
    let packed = pack_baked_quad(&input);
    assert!(!packed.clamped, "the unit face fits the record exactly");
    let out = unpack_baked_quad(&packed.record);
    // A 1/16-grid axis-aligned face lands on the position grid exactly.
    for corner in 0..4 {
        assert_eq!(out.positions[corner], input.positions[corner]);
        assert_eq!(out.uvs[corner], input.uvs[corner]);
    }
    // Albedo and light are the legacy per-vertex bytes.
    assert_eq!(out.albedo_rgb, input.albedo_rgb);
    assert_eq!(out.light, input.light);
    assert_eq!(out.packed_normal, input.packed_normal);
    assert_eq!(out.sprite_and_flags, input.sprite_and_flags);
}

#[test]
fn packed_record_bounds_45_degree_and_protruding_corners() {
    let mut input = unit_face();
    let radians = 45.0f32.to_radians();
    let (sin, cos) = radians.sin_cos();
    // A TNT-style 45° rotated cube face protruding one block past the lower
    // margin: no corner lands on the 1/16 grid.
    input.positions = [
        [-1.0, -1.0, -1.0],
        [cos - 1.0, -1.0, sin - 1.0],
        [cos - sin - 1.0, 17.0, sin + cos - 1.0],
        [-sin - 1.0, 17.0, cos - 1.0],
    ];
    let packed = pack_baked_quad(&input);
    assert!(!packed.clamped, "[-1.0, 17.0] must both encode");
    let out = unpack_baked_quad(&packed.record);
    let position_tolerance = 0.5 / PACKED_BAKED_QUAD_POSITION_SCALE;
    let uv_tolerance = 0.5 / PACKED_BAKED_QUAD_UV_SCALE;
    for corner in 0..4 {
        for axis in 0..3 {
            let error = (out.positions[corner][axis] - input.positions[corner][axis]).abs();
            assert!(error <= position_tolerance, "position {error}");
        }
        for axis in 0..2 {
            let error = (out.uvs[corner][axis] - input.uvs[corner][axis]).abs();
            assert!(error <= uv_tolerance, "uv {error}");
        }
    }
}

/// Real naga over the exact shaped module the packed pipelines build: this is
/// the gate that catches a bad binding, a bad `@builtin`, or a structural
/// break in the vertex-pulling path without a GPU.
#[test]
fn shaped_module_compiles_and_pulls_corners_with_no_vertex_inputs() {
    for shader_f16 in [false, true] {
        let source = shaped_cutout_lit_wgsl(lit_wgsl(shader_f16).as_ref());
        let label = if shader_f16 {
            "shaped_cutout_lit_wgsl(f16)"
        } else {
            "shaped_cutout_lit_wgsl(f32)"
        };
        let module = compile_and_validate(label, &source);
        let entry = module
            .entry_points
            .iter()
            .find(|ep| ep.stage == ShaderStage::Vertex && ep.name == "baked_quad_vs")
            .unwrap_or_else(|| panic!("{label}: `baked_quad_vs` vertex entry point missing"));
        // The whole point of the format: no vertex-buffer layout at all.
        for argument in &entry.function.arguments {
            assert!(
                matches!(&argument.binding, Some(Binding::BuiltIn(_))),
                "{label}: baked_quad_vs must take only builtins, got {:?}",
                argument.binding
            );
        }
        assert!(
            source.contains("@group(3) @binding(0) var<storage, read> baked_quads"),
            "{label}: the arena binding must be group 3"
        );
        // Vanilla's two cutout thresholds, selected by the render-type bit.
        assert!(
            source.contains(
                "if texel.a < select(0.1, 0.5, (in.atlas_index & 0x80000000u) != 0u) {"
            ),
            "{label}: the 0.1/0.5 cutout select must survive the splice"
        );
        assert!(
            source.contains("fn baked_quad_bits(base: u32, bit_offset: u32, width: u32) -> u32"),
            "{label}: the record bit reader must be emitted"
        );
        // The pack offsets live in exactly one place: the client-port schema.
        assert!(
            source.contains("const BAKED_QUAD_WORDS: u32 = 12u;"),
            "{label}: the record word count must come from the schema"
        );
    }
}

/// The indirect gate: only tile-based parts keep the fused single-pass lane.
/// Immediate-mode iGPUs — the weakest CPUs behind the most draw calls — take
/// the GPU-driven path.
#[test]
fn gpu_indirect_policy_excludes_only_tile_based_parts() {
    assert!(!gpu_indirect_policy(GpuComputeParadigm::TileBasedTbdr));
    assert!(gpu_indirect_policy(
        GpuComputeParadigm::LowPowerIntegratedWgpu
    ));
    assert!(gpu_indirect_policy(
        GpuComputeParadigm::DiscretePcieHighBw
    ));
    assert!(gpu_indirect_policy(GpuComputeParadigm::UnifiedApuSharedRam));
    assert!(gpu_indirect_policy(GpuComputeParadigm::HeadlessNoGpu));
}
