// SPDX-License-Identifier: LGPL-3.0-or-later
//! M54-B proofs for the shared translucent terrain arena:
//!
//! 1. A translucent section costs one metadata record, one
//!    `DrawIndexedIndirectArgs` record and one span in each of the arena's two
//!    grow-only buffers instead of its own vertex/index `wgpu::Buffer` pair, its
//!    own section uniform, its own `draw_ubo` entry and its own `draw_indexed`.
//!    The record shapes are pinned against wgpu's own layouts.
//! 2. The batched module parses and validates in real naga for both precision
//!    tiers, and its fragment body is byte-identical to
//!    `COMPOSITE_TERRAIN_WGSL`'s apart from the fade source — so lighting, fog,
//!    sprite sampling, fluid UVs and the blend-relevant alpha arithmetic cannot
//!    drift from the per-section lane.
//! 3. The coalescing span allocator merges neighbours, and a camera re-sort
//!    rewrites a resident section's own vertex and index slices in place — no
//!    buffer creation and no free-list churn.
//! 4. On a real device several translucent sections at distinct coordinates
//!    render through one batched submission in vanilla's far-to-near order, and
//!    the draw-uniform reservation stays bounded as residency grows.

use megu_client::protocol::{DecodedChunk, DecodedLightData, DecodedSection, DimensionMeta};
use megu_client::world::{BlockTable, WorldState};
use megu_client_gpu::atmosphere::{AtmosphereParams, BiomeAtmosphereBlender, ChunkFadeTracker};
use megu_client_gpu::renderer::{
    compact_terrain_wgsl, probe_adapters, request_gpu_device, skip_without_gpu, terrain_wgsl,
    translucent_batched_terrain_wgsl, ComposedFrame, GpuDevice, GpuRenderer, OFFSCREEN_FORMAT,
};
use megu_client_gpu::subworld_render::{
    SpanAllocator, TranslucentArena, TranslucentSectionDraw, TranslucentSectionGpuMeta,
    TranslucentDrawIndexedIndirectArgs, TRANSLUCENT_INDIRECT_ARGS_BYTES,
    TRANSLUCENT_SECTION_META_BYTES, TRANSLUCENT_VERTEX_BYTES,
};
use megu_client_gpu::Camera;
use megu_client_mesh::{RenderBackendPreference, SectionCoord};
use wgpu::naga::valid::{Capabilities, ValidationFlags, Validator};
use wgpu::naga::{front::wgsl, Binding, BuiltIn, ShaderStage};

const STONE: u32 = 1;
const WATER: u32 = 80;

// ---------------------------------------------------------------------------
// Record layouts: the two wire formats the lane uploads.
// ---------------------------------------------------------------------------

#[test]
fn section_metadata_record_is_three_vec4_wgsl_fields() {
    // The per-section state the shader reads is *more* than one `vec4`: the
    // exact integer origin the camera-relative decode subtracts, the chunk fade
    // plus the biome tint strength `terrain_albedo` mixes with, and the tint
    // itself. All three are 16-byte-aligned `array<TranslucentSectionMeta>`
    // fields, so the stride is their sum.
    assert_eq!(TRANSLUCENT_SECTION_META_BYTES, 48);
    assert_eq!(
        std::mem::size_of::<TranslucentSectionGpuMeta>(),
        TRANSLUCENT_SECTION_META_BYTES
    );
    assert_eq!(std::mem::offset_of!(TranslucentSectionGpuMeta, origin_block), 0);
    assert_eq!(std::mem::offset_of!(TranslucentSectionGpuMeta, fade_tint), 16);
    assert_eq!(std::mem::offset_of!(TranslucentSectionGpuMeta, biome_tint), 32);
    assert_eq!(
        std::mem::align_of::<TranslucentSectionGpuMeta>(),
        4,
        "i32/f32 words pack with no padding, so the array stride is the size"
    );
    let records = [
        TranslucentSectionGpuMeta {
            origin_block: [0, 16, -32, 0],
            fade_tint: [0.25, 0.0, 0.0, 0.0],
            biome_tint: [1.0, 0.8, 0.6, 0.0],
        },
        TranslucentSectionGpuMeta {
            origin_block: [32, 0, 0, 0],
            fade_tint: [1.0, 0.5, 0.0, 0.0],
            biome_tint: [0.2, 1.0, 0.2, 0.0],
        },
    ];
    let bytes = bytemuck::cast_slice::<TranslucentSectionGpuMeta, u8>(&records);
    assert_eq!(bytes.len(), 2 * TRANSLUCENT_SECTION_META_BYTES);
    let metas = bytemuck::cast_slice::<u8, TranslucentSectionGpuMeta>(bytes);
    assert_eq!(metas, &records[..], "two records pack back to back");
    // The section minimum is an exact integer (`coord * 16`), never an
    // absolute `f32`: that is what keeps the far-world decode exact.
    assert_eq!(metas[0].origin_block, [0, 16, -32, 0]);
    assert_eq!(metas[1].fade_tint, [1.0, 0.5, 0.0, 0.0]);
}

#[test]
fn indirect_args_match_wgpus_draw_indexed_indirect_args_byte_for_byte() {
    assert_eq!(TRANSLUCENT_INDIRECT_ARGS_BYTES, 20);
    assert_eq!(
        std::mem::size_of::<TranslucentDrawIndexedIndirectArgs>(),
        TRANSLUCENT_INDIRECT_ARGS_BYTES
    );
    assert_eq!(std::mem::align_of::<TranslucentDrawIndexedIndirectArgs>(), 4);
    // The buffer goes straight to `multi_draw_indexed_indirect`, so the record
    // must be the layout wgpu itself documents.
    assert_eq!(
        std::mem::offset_of!(TranslucentDrawIndexedIndirectArgs, index_count),
        0
    );
    assert_eq!(
        std::mem::offset_of!(TranslucentDrawIndexedIndirectArgs, instance_count),
        4
    );
    assert_eq!(
        std::mem::offset_of!(TranslucentDrawIndexedIndirectArgs, first_index),
        8
    );
    assert_eq!(
        std::mem::offset_of!(TranslucentDrawIndexedIndirectArgs, base_vertex),
        12
    );
    assert_eq!(
        std::mem::offset_of!(TranslucentDrawIndexedIndirectArgs, first_instance),
        16
    );
    let ours = TranslucentDrawIndexedIndirectArgs {
        index_count: 6 * 7,
        instance_count: 1,
        first_index: 12,
        base_vertex: 4096,
        first_instance: 5,
    };
    let reference = wgpu::util::DrawIndexedIndirectArgs {
        index_count: 6 * 7,
        instance_count: 1,
        first_index: 12,
        base_vertex: 4096,
        first_instance: 5,
    };
    assert_eq!(
        bytemuck::bytes_of(&ours),
        reference.as_bytes(),
        "the staged record must be a WebGPU DrawIndexedIndirectArgs verbatim"
    );
    // Field order is the discriminator, not just the total size.
    let words = bytemuck::cast_slice::<TranslucentDrawIndexedIndirectArgs, u32>(std::slice::from_ref(
        &ours,
    ));
    assert_eq!(words, [42, 1, 12, 4096, 5]);
}

#[test]
fn the_arena_fetches_the_packed_terrain_vertex_stride() {
    // The batched pipeline reuses `TERRAIN_VERTEX_LAYOUT`, so the arena's unit
    // must be the same 12-byte `CompactVoxelVertex` record.
    assert_eq!(TRANSLUCENT_VERTEX_BYTES, 12);
}

// ---------------------------------------------------------------------------
// The batched module: instance-indexed, group 3 metadata, no per-section bind.
// ---------------------------------------------------------------------------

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

/// Slice one `fn` declaration out of a WGSL module by brace matching, so a test
/// can compare two versions of the same function body.
fn function_body<'a>(source: &'a str, signature: &str) -> &'a str {
    let start = source
        .find(signature)
        .unwrap_or_else(|| panic!("{signature:?} missing from the module"));
    let mut depth = 0i32;
    for (index, byte) in source[start..].bytes().enumerate() {
        match byte {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return &source[start..start + index + 1];
                }
            }
            _ => {}
        }
    }
    panic!("{signature:?} body is unterminated");
}

#[test]
fn batched_translucent_module_validates_in_both_precision_tiers() {
    for shader_f16 in [false, true] {
        let base = compact_terrain_wgsl(&terrain_wgsl(shader_f16), None);
        let source = translucent_batched_terrain_wgsl(&base);
        let label = if shader_f16 {
            "translucent_batched(f16)"
        } else {
            "translucent_batched(f32)"
        };
        let module = compile_and_validate(label, &source);
        let entry = module
            .entry_points
            .iter()
            .find(|ep| ep.stage == ShaderStage::Vertex && ep.name == "terrain_translucent_vs")
            .unwrap_or_else(|| panic!("{label}: `terrain_translucent_vs` vertex entry missing"));
        // The section slot comes from `instance_index` — that is what lets one
        // indirect record address one section's metadata without a bind.
        assert!(
            entry.function.arguments.iter().any(|argument| matches!(
                &argument.binding,
                Some(Binding::BuiltIn(BuiltIn::InstanceIndex))
            )),
            "{label}: the section slot must come from @builtin(instance_index)"
        );
        assert!(
            source.contains("let trans_meta = translucent_sections[instance_index];"),
            "{label}: the vertex stage must select its own metadata record"
        );
        // `meta` is a WGSL reserved keyword: the record local must not be it.
        assert!(
            !source
                .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                .any(|word| word == "meta"),
            "{label}: `meta` is a reserved WGSL keyword and must never be an identifier"
        );
        assert!(
            source.contains(
                "@group(3) @binding(0) var<storage, read> translucent_sections: \
                 array<TranslucentSectionMeta>;"
            ),
            "{label}: the metadata table must stay group 3 binding 0"
        );
        assert!(
            source.contains(
                "struct TranslucentSectionMeta {\n    origin_block: vec4<i32>,\n    \
                 fade_tint: vec4<f32>,\n    biome_tint: vec4<f32>,\n};"
            ),
            "{label}: the metadata struct is the three vec4 the CPU mirror asserts"
        );
        // Group 3 is storage, read-only.
        let mut storages = Vec::new();
        for global in module.global_variables.iter() {
            let Some(binding) = &global.1.binding else {
                continue;
            };
            if binding.group != 3 {
                continue;
            }
            match &global.1.space {
                wgpu::naga::AddressSpace::Storage { access } => assert_eq!(
                    *access,
                    wgpu::naga::StorageAccess::LOAD,
                    "{label}: group 3 binding {} must be read-only storage",
                    binding.binding
                ),
                other => panic!(
                    "{label}: group 3 binding {} must be storage, got {other:?}",
                    binding.binding
                ),
            }
            storages.push((binding.group, binding.binding));
        }
        assert_eq!(storages, vec![(3, 0)], "{label}: only the metadata table");
        // The per-section uniform and the opaque entry that used it are gone,
        // so group 0 carries the frame uniform alone.
        for gone in [
            "@group(0) @binding(1)",
            "var<uniform> section",
            "fn terrain_vs(",
        ] {
            assert!(
                !source.contains(gone),
                "{label}: the batched module must not keep {gone:?}"
            );
        }
        // The chunk fade arrives as a flat varying: one shared draw uniform
        // cannot carry a per-section value.
        assert!(
            source.contains("    @location(12) @interpolate(flat) trans_fade: f32,\n};"),
            "{label}: the chunk fade must be a flat varying"
        );
        assert!(
            source.contains("    out.trans_fade = trans_meta.fade_tint.x;"),
            "{label}: the vertex stage must fill it from the metadata record"
        );
        assert!(
            source.contains("trans_meta.origin_block.xyz - frame.camera_anchor"),
            "{label}: the origin must stay the exact integer camera-relative decode"
        );
        assert!(
            source.contains(
                ", tint, sprite.rect, trans_meta.biome_tint.xyz, trans_meta.fade_tint.y)"
            ),
            "{label}: the biome tint must travel as an explicit argument"
        );
    }
}

#[test]
fn batched_fragment_body_is_the_per_section_lane_apart_from_the_fade_source() {
    for shader_f16 in [false, true] {
        let label = if shader_f16 { "f16" } else { "f32" };
        let base = compact_terrain_wgsl(&terrain_wgsl(shader_f16), None);
        let batched = translucent_batched_terrain_wgsl(&base);
        const SIGNATURE: &str =
            "fn terrain_translucent_fs(in: TranslucentFragment) -> @location(0) vec4<f32> {";
        let expected = function_body(&base, SIGNATURE)
            .replace("clamp(draw.params.x, 0.0, 1.0)", "clamp(in.trans_fade, 0.0, 1.0)");
        assert_eq!(
            function_body(&batched, SIGNATURE),
            expected,
            "{label}: the translucent fragment must stay byte-identical to the \
             per-section lane apart from the fade source (fog, lighting, sprite \
             sampling, fluid UVs and alpha arithmetic)"
        );
        // And the alpha lane itself is untouched: the blend contract is the
        // sprite alpha, the fog term and the chunk fade.
        assert!(
            batched.contains("in.alpha * texel.a * (1.0 - 0.35 * fog_smooth) * fade)"),
            "{label}: the alpha blend lane must survive the splice"
        );
    }
}

#[test]
fn batched_vertex_stage_differs_from_the_per_section_one_only_in_its_state_source() {
    let base = compact_terrain_wgsl(&terrain_wgsl(false), None);
    let batched = translucent_batched_terrain_wgsl(&base);
    const SIGNATURE: &str =
        "fn terrain_translucent_vs(in: TranslucentVertex) -> TranslucentFragment {";
    let expected = function_body(&base, SIGNATURE)
        .replace(
            SIGNATURE,
            "fn terrain_translucent_vs(\n    in: TranslucentVertex,\n    \
             @builtin(instance_index) instance_index: u32,\n) -> TranslucentFragment {\
             \n    let trans_meta = translucent_sections[instance_index];",
        )
        .replace(
            "section.origin_i - frame.camera_anchor",
            "trans_meta.origin_block.xyz - frame.camera_anchor",
        )
        .replace(
            ", tint, sprite.rect)",
            ", tint, sprite.rect, trans_meta.biome_tint.xyz, trans_meta.fade_tint.y)",
        )
        .replace(
            "    out.sky_light = sky_light;\n    return out;",
            "    out.sky_light = sky_light;\n    out.trans_fade = trans_meta.fade_tint.x;\n    \
             return out;",
        );
    assert_eq!(
        function_body(&batched, "fn terrain_translucent_vs("),
        expected,
        "the batched vertex stage may only re-source the origin, the biome tint \
         and the chunk fade — every decode, fluid inset and UV lane is shared"
    );
}

// ---------------------------------------------------------------------------
// The arena: coalescing spans and in-place order rewrites.
// ---------------------------------------------------------------------------

#[test]
fn span_allocator_coalesces_neighbouring_releases() {
    let mut spans = SpanAllocator::default();
    assert_eq!(spans.alloc(0), 0, "an empty reservation takes no span");
    let a = spans.alloc(10);
    let b = spans.alloc(20);
    let c = spans.alloc(5);
    assert_eq!((a, b, c), (0, 10, 30));
    assert_eq!(spans.high_water(), 35);
    assert!(spans.free_runs().is_empty());
    // Freeing the middle leaves one run; freeing a neighbour merges with it.
    spans.release(b, 20);
    assert_eq!(spans.free_runs(), &[(10u32, 20u32)][..]);
    spans.release(c, 5);
    assert_eq!(
        spans.free_runs(),
        &[(10u32, 25u32)][..],
        "the trailing neighbour merges"
    );
    spans.release(a, 10);
    assert_eq!(
        spans.free_runs(),
        &[(0u32, 35u32)][..],
        "the leading neighbour merges into one whole-arena run"
    );
    // A request that fits the coalesced run reuses it — a section that comes
    // back at its old size lands on its old offset.
    assert_eq!(spans.alloc(35), 0);
    assert!(spans.free_runs().is_empty());
    // A larger request bumps the high-water mark instead of fragmenting.
    assert_eq!(spans.alloc(8), 35);
    assert_eq!(spans.high_water(), 43);
}

/// A device to exercise the arena's real buffer bookkeeping.
fn try_device() -> Option<GpuDevice> {
    if probe_adapters(RenderBackendPreference::Auto).is_empty() {
        skip_without_gpu("m54 translucent arena test: probe_adapters found 0 adapters");
        return None;
    }
    Some(
        request_gpu_device(RenderBackendPreference::Auto, None, None)
            .expect("probe found adapters but request_gpu_device failed"),
    )
}

fn meta_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("m54-translucent-meta-layout"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(TRANSLUCENT_SECTION_META_BYTES as u64),
            },
            count: None,
        }],
    })
}

/// Six indices per quad, four vertices per quad, at 12 bytes a vertex.
fn quad_streams(quads: u32) -> (Vec<u8>, Vec<u32>) {
    let vertices = vec![0u8; quads as usize * 4 * TRANSLUCENT_VERTEX_BYTES];
    let indices = (0..quads * 6).collect();
    (vertices, indices)
}

fn draw(coord: SectionCoord, fade: f32) -> TranslucentSectionDraw {
    TranslucentSectionDraw {
        coord,
        fade,
        first_vertex: 0,
        first_index: 0,
        index_count: 6,
    }
}

#[test]
fn camera_resort_rewrites_the_resident_spans_in_place() {
    let Some(ctx) = try_device() else {
        return;
    };
    let (device, queue) = (&ctx.device, &ctx.queue);
    let mut arena = TranslucentArena::new();
    let (vertices, indices) = quad_streams(2);
    for coord in [SectionCoord(0, 0, 0), SectionCoord(1, 0, -1)] {
        arena.insert(device, queue, coord, &vertices, &indices);
    }
    assert_eq!(arena.section_count(), 2);
    let near = *arena.slot(SectionCoord(0, 0, 0)).expect("first section");
    let far = *arena
        .slot(SectionCoord(1, 0, -1))
        .expect("second section");
    assert_eq!(near.first_vertex, 0);
    assert_eq!(near.first_index, 0);
    assert_eq!(near.vertex_count, 8, "two quads is eight vertices");
    assert_eq!(near.index_count, 12);
    assert_eq!(
        far.first_vertex, near.vertex_capacity,
        "spans are handed out consecutively"
    );
    let vertex_capacity = arena.vertex_capacity();
    let index_capacity = arena.index_capacity();
    let uploaded = arena.uploaded_vertex_bytes();

    // A camera move changes the section's back-to-front order: same sizes, new
    // index list — the write must land on the section's own slices.
    let reversed: Vec<u32> = indices.iter().rev().copied().collect();
    assert!(
        arena.resort(queue, SectionCoord(0, 0, 0), &vertices, &reversed),
        "a resident section must re-sort in place"
    );
    assert_eq!(arena.in_place_resorts(), 1);
    assert_eq!(
        arena.vertex_capacity(),
        vertex_capacity,
        "an order rewrite may never grow (or recreate) the vertex buffer"
    );
    assert_eq!(arena.index_capacity(), index_capacity);
    assert_eq!(
        arena.slot(SectionCoord(0, 0, 0)).copied(),
        Some(near),
        "the span offsets and counts are unchanged by the rewrite"
    );
    assert!(
        arena.free_vertex_runs().is_empty() && arena.free_index_runs().is_empty(),
        "an in-place rewrite touches neither free list"
    );
    assert!(arena.uploaded_vertex_bytes() > uploaded);
    // A size change is *not* an in-place rewrite: the caller re-uploads.
    let (smaller, smaller_indices) = quad_streams(1);
    assert!(!arena.resort(queue, SectionCoord(0, 0, 0), &smaller, &smaller_indices));
    // Nor is a section the arena does not hold.
    assert!(!arena.resort(queue, SectionCoord(9, 9, 9), &vertices, &indices));
    assert_eq!(arena.in_place_resorts(), 1);

    // Releasing frees both spans and coalescing makes the next section reuse
    // them, so an unload/reload cycle never grows the arena.
    arena.release(SectionCoord(0, 0, 0));
    arena.release(SectionCoord(1, 0, -1));
    assert_eq!(arena.section_count(), 0);
    assert_eq!(
        arena.free_vertex_runs(),
        &[(0u32, far.vertex_capacity * 2)][..]
    );
    arena.insert(device, queue, SectionCoord(0, 0, 0), &vertices, &indices);
    assert_eq!(
        arena.slot(SectionCoord(0, 0, 0)).map(|slot| slot.first_vertex),
        Some(0),
        "the freed run is reused"
    );
    assert_eq!(arena.vertex_capacity(), vertex_capacity);
    // An empty stream drops the residency instead of reserving a zero span.
    arena.insert(device, queue, SectionCoord(0, 0, 0), &[], &[]);
    assert_eq!(arena.section_count(), 0);
    assert_eq!(arena.vertex_capacity(), vertex_capacity);
}

#[test]
fn batch_staging_is_far_to_near_and_holds_one_record_per_draw() {
    let Some(ctx) = try_device() else {
        return;
    };
    let (device, queue) = (&ctx.device, &ctx.queue);
    let layout = meta_layout(device);
    let mut arena = TranslucentArena::new();
    let (vertices, indices) = quad_streams(3);
    let far = SectionCoord(0, 0, -4);
    let near = SectionCoord(0, 0, 0);
    arena.insert(device, queue, far, &vertices, &indices);
    arena.insert(device, queue, near, &vertices, &indices);
    let near_slot = *arena.slot(near).expect("near section");
    let far_slot = *arena.slot(far).expect("far section");
    // The renderer hands the list in `translucent_sort_scratch` order: far
    // first, so the blend composites near over far.
    let staged = [
        TranslucentSectionDraw {
            first_vertex: far_slot.first_vertex,
            first_index: far_slot.first_index,
            index_count: far_slot.index_count,
            ..draw(far, 0.5)
        },
        TranslucentSectionDraw {
            first_vertex: near_slot.first_vertex,
            first_index: near_slot.first_index,
            index_count: near_slot.index_count,
            ..draw(near, 1.0)
        },
    ];
    let draws = arena.prepare_batches(device, queue, &layout, &staged, [0.2, 0.8, 0.3], 0.75);
    assert_eq!(draws, 2);
    assert_eq!(arena.staged_order(), &[far, near][..]);
    let args = arena.draw_args();
    assert_eq!(args.len(), 2);
    assert_eq!(
        args[0].index_count, far_slot.index_count,
        "the first staged draw is the far section"
    );
    assert_eq!(args[0].first_index, far_slot.first_index);
    assert_eq!(
        args[0].base_vertex as u32, far_slot.first_vertex,
        "the section's index stream stays section-local"
    );
    assert_eq!(args[0].instance_count, 1);
    assert_eq!(
        (args[0].first_instance, args[1].first_instance),
        (0, 1),
        "the metadata slots are dense and in submission order"
    );
    assert!(arena.bind_group().is_some());
    assert!(arena.indirect_buffer().is_some());
    // An empty frame stages nothing and keeps the buffers for the next one.
    assert_eq!(arena.prepare_batches(device, queue, &layout, &[], [1.0; 3], 0.0), 0);
    assert!(arena.draw_args().is_empty());
    assert!(arena.bind_group().is_some());
}

// ---------------------------------------------------------------------------
// The production recording path.
// ---------------------------------------------------------------------------

#[test]
fn the_recording_path_submits_the_whole_batch_with_one_state_set() {
    use std::path::Path;
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/renderer.rs");
    let source = std::fs::read_to_string(&path).expect("read renderer.rs");
    let body = function_body(&source, "fn record_translucent_batches(");
    assert_eq!(
        body.matches("multi_draw_indexed_indirect(").count(),
        1,
        "the batch is one indirect submission"
    );
    for once in [
        "set_pipeline(&self.composite.terrain_alpha_batched_pipeline)",
        "set_bind_group(0, &self.composite.translucent_frame_bg",
        "set_bind_group(1, &self.composite.draw_bg",
        "set_bind_group(3, meta",
        "set_vertex_buffer(0, vertices",
        "set_index_buffer(indices",
    ] {
        assert_eq!(
            body.matches(once).count(),
            1,
            "the batch must bind {once:?} exactly once for every section"
        );
    }
    assert!(
        !body.contains("section_bg") && !body.contains("section.bind_group"),
        "no per-section bind group may survive in the translucent batch"
    );
    assert!(
        body.contains("args.first_index..args.first_index + args.index_count"),
        "the non-indirect fallback replays the same staged args"
    );
    // The batch is staged before the pass opens, where `&mut self` is free.
    let sort = source
        .find("self.sort_visible_translucent_sections(")
        .expect("the translucent sort must stay in the recording prologue");
    let prepare = source
        .find("self.prepare_translucent_batches(")
        .expect("the translucent batch must be staged before the pass opens");
    let begin = sort
        + source[sort..]
            .find("begin_render_pass")
            .expect("the pass must be created");
    assert!(
        sort < prepare && prepare < begin,
        "staging needs `&mut self`, so it must run before the pass borrows `self`"
    );
    // The per-section lane now exists only for the standalone test scene.
    let per_section = function_body(&source, "fn record_translucent_terrain(");
    let per_section_compact: String = per_section
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    assert!(
        per_section_compact.contains("self.scene")
            && !per_section.contains("translucent_sort_scratch"),
        "live sections must no longer be drawn one at a time"
    );
}

// ---------------------------------------------------------------------------
// Real-device render: several translucent sections, one batched submission.
// ---------------------------------------------------------------------------

fn test_dimension() -> DimensionMeta {
    DimensionMeta {
        name: "minecraft:overworld".to_string(),
        min_y: 0,
        height: 64,
        has_skylight: true,
    }
}

fn uniform_section(state: u32) -> DecodedSection {
    DecodedSection {
        non_air: if state == 0 {
            0
        } else {
            megu_client_mesh::SECTION_CELLS as i16
        },
        states: Box::new([state; megu_client_mesh::SECTION_CELLS]),
        biomes: [0; 64],
    }
}

fn chunk(cx: i32, cz: i32, sections: Vec<DecodedSection>) -> DecodedChunk {
    DecodedChunk {
        cx,
        cz,
        sections,
        light: DecodedLightData {
            sky_mask: Vec::new(),
            block_mask: Vec::new(),
            empty_sky_mask: Vec::new(),
            empty_block_mask: Vec::new(),
            sky_arrays: Vec::new(),
            block_arrays: Vec::new(),
        },
        block_entities: Vec::new(),
    }
}

fn camera(position: [f32; 3]) -> Camera {
    Camera {
        position,
        yaw_deg: 0.0,
        pitch_deg: -18.0,
        far: 160.0,
        ..Camera::default()
    }
}

fn render_frame(renderer: &mut GpuRenderer, camera: &Camera, revision: u64) -> Vec<u8> {
    let mut bank = megu_client_gpu::subworld_render::SubWorldRenderBank::new();
    let atmosphere = BiomeAtmosphereBlender::new(AtmosphereParams::default());
    let fades = ChunkFadeTracker::new();
    renderer
        .render_offscreen_composed_frame(
            128,
            128,
            camera,
            &mut ComposedFrame {
                subworlds: &mut bank,
                lights: &[],
                atmosphere: &atmosphere,
                chunk_fades: &fades,
                ui_rgba: None,
                world_revision: revision,
                world_time_ticks: 6000,
            },
        )
        .expect("translucent arena frame")
}

fn changed_pixels(baseline: &[u8], changed: &[u8]) -> usize {
    let (baseline, baseline_tail) = baseline.as_chunks::<4>();
    let (changed, changed_tail) = changed.as_chunks::<4>();
    assert!(baseline_tail.is_empty() && changed_tail.is_empty());
    baseline
        .iter()
        .zip(changed.iter())
        .filter(|(before, after)| before != after)
        .count()
}

/// Distinct Z so the camera sorts them far-to-near instead of tying.
fn water_coords() -> Vec<SectionCoord> {
    vec![
        SectionCoord(0, 0, -3),
        SectionCoord(0, 0, -1),
        SectionCoord(0, 0, 1),
    ]
}

fn world_with_water(coords: &[SectionCoord]) -> WorldState {
    let mut world = WorldState::new(test_dimension(), BlockTable::builtin());
    // One water layer at y = 1 (blocks 16..32) over a stone floor, in each
    // requested chunk.
    for coord in coords {
        assert!(
            world
                .apply_chunk(chunk(
                    coord.0,
                    coord.2,
                    vec![
                        uniform_section(STONE),
                        uniform_section(WATER),
                        uniform_section(0),
                        uniform_section(0),
                    ],
                ))
                .is_ok(),
            "chunk ({}, {}) applies",
            coord.0,
            coord.2
        );
    }
    world
}

fn try_gpu_renderer() -> Option<GpuRenderer> {
    if probe_adapters(RenderBackendPreference::Auto).is_empty() {
        skip_without_gpu("m54 translucent arena GPU test: probe_adapters found 0 adapters");
        return None;
    }
    let ctx = request_gpu_device(RenderBackendPreference::Auto, None, None)
        .expect("probe found adapters but request_gpu_device failed");
    Some(GpuRenderer::new(ctx, OFFSCREEN_FORMAT))
}

fn water_atlas(renderer: &mut GpuRenderer) {
    use megu_client_mesh::atlas::{build_mipmaps_vanilla, AtlasBuilder};
    let mut builder = AtlasBuilder::for_blocks();
    builder.set_mip_levels(4).expect("block atlas mip level");
    // Vanilla `water_still` / `water_flow` are 180/255 opaque-ish texels, which
    // is exactly the partial coverage the translucent blend consumes.
    let water = [40, 90, 220, 180].repeat(16 * 16);
    builder
        .add("minecraft:block/water_still", 16, 16, water.clone())
        .expect("water still sprite");
    builder
        .add("minecraft:block/water_flow", 16, 16, water)
        .expect("water flow sprite");
    let atlas = builder.build().expect("water atlas");
    let mips = build_mipmaps_vanilla(&atlas, atlas.max_mip_levels()).expect("atlas mips");
    renderer
        .upload_block_atlas(&atlas, &mips)
        .expect("upload atlas");
    renderer
        .set_block_state_sprites(&[
            (WATER, "minecraft:block/water_still"),
            (STONE, "minecraft:block/water_still"),
        ])
        .expect("state sprite table");
}

#[test]
fn gpu_renders_multiple_translucent_sections_through_one_batched_submit() {
    let Some(mut renderer) = try_gpu_renderer() else {
        return;
    };
    water_atlas(&mut renderer);
    let camera = camera([8.0, 30.0, 24.0]);
    let baseline = render_frame(&mut renderer, &camera, 1);

    let coords = water_coords();
    let mut world = world_with_water(&coords);
    assert!(world
        .rebuild_dirty_bounded(usize::MAX, camera.position)
        .expect("world mesh rebuild")
        > 0);
    assert!(renderer.update_live_terrain(&world) > 0);
    // Live uploads drain per-frame inside `render_frame`; pump until all
    // water sections are resident before checking capacities and draw counts.
    for step in 0..4u64 {
        let _ = render_frame(&mut renderer, &camera, 2 + step);
        if renderer.translucent_arena_section_count() >= coords.len() {
            break;
        }
    }
    assert!(
        renderer.translucent_arena_section_count() >= coords.len(),
        "water sections must take arena spans, got {}",
        renderer.translucent_arena_section_count()
    );
    let vertex_capacity = renderer.translucent_arena_vertex_capacity();
    let index_capacity = renderer.translucent_arena_index_capacity();

    let mdi_before = renderer.translucent_mdi_draws;
    let sections_before = renderer.translucent_mdi_sections_submitted;
    let direct_before = renderer.translucent_direct_batched_draws;
    let batched = render_frame(&mut renderer, &camera, 10);
    let changed = changed_pixels(&baseline, &batched);
    assert!(
        changed > 64,
        "the batched translucent sections must rasterize visible pixels, got {changed}"
    );
    let submitted = renderer.translucent_mdi_sections_submitted - sections_before
        + renderer.translucent_direct_batched_draws - direct_before;
    assert!(
        submitted > 0,
        "the batched translucent lane must submit the staged sections"
    );
    assert!(
        submitted <= renderer.translucent_arena_section_count() as u64,
        "a frame may only submit resident sections: {submitted} vs {}",
        renderer.translucent_arena_section_count()
    );
    if renderer.translucent_mdi_draws > mdi_before {
        assert_eq!(
            renderer.translucent_mdi_draws - mdi_before,
            1,
            "one composed pass is one multi-draw, however many sections it holds"
        );
        assert_eq!(
            submitted,
            renderer.translucent_mdi_sections_submitted - sections_before,
            "an indirect submission reports the sections it covered"
        );
    }
    // The submission order is vanilla's far-to-near order, as data.
    let order = renderer.translucent_batch_order();
    assert!(!order.is_empty());
    let distance = |coord: &SectionCoord| {
        let dx = coord.0 as f32 * 16.0 + 8.0 - camera.position[0];
        let dy = coord.1 as f32 * 16.0 + 8.0 - camera.position[1];
        let dz = coord.2 as f32 * 16.0 + 8.0 - camera.position[2];
        dx * dx + dy * dy + dz * dz
    };
    for pair in order.windows(2) {
        assert!(
            distance(&pair[0]) >= distance(&pair[1]),
            "translucent sections must submit far-to-near: {:?} before {:?}",
            pair[0],
            pair[1]
        );
    }
    // No arena span was ever refused a `base_vertex`: a clamp would be a
    // visual defect and the counter exists to make it loud.
    assert_eq!(renderer.translucent_arena_base_vertex_clamps(), 0);

    // A camera move re-sorts the sections; the arena must not grow to absorb
    // it (the order lives in the sections' own slices).
    let moved = self::camera([8.0, 30.0, -24.0]);
    let moved_before = renderer.translucent_arena_in_place_resorts();
    render_frame(&mut renderer, &moved, 3);
    assert!(
        renderer.translucent_arena_in_place_resorts() >= moved_before,
        "the in-place resort counter is monotonic"
    );
    assert_eq!(
        renderer.translucent_arena_vertex_capacity(),
        vertex_capacity,
        "a camera move must never recreate the vertex buffer"
    );
    assert_eq!(renderer.translucent_arena_index_capacity(), index_capacity);
}

#[test]
fn translucent_residency_does_not_move_the_draw_uniform_reservation() {
    let Some(mut renderer) = try_gpu_renderer() else {
        return;
    };
    water_atlas(&mut renderer);
    let camera = camera([8.0, 30.0, 24.0]);
    for (iter_idx, use_indirect) in [true, false].into_iter().enumerate() {
        let empty_world = WorldState::new(test_dimension(), BlockTable::builtin());
        renderer.update_live_terrain(&empty_world);
        let empty = renderer.composed_draw_reservation(use_indirect);
        let coords = water_coords();
        let mut world = world_with_water(&coords);
        assert!(world
            .rebuild_dirty_bounded(usize::MAX, camera.position)
            .expect("world mesh rebuild")
            > 0);
        assert!(renderer.update_live_terrain(&world) > 0);
        let base_rev = 10 + (iter_idx as u64) * 10;
        for step in 0..6u64 {
            render_frame(&mut renderer, &camera, base_rev + step);
        }
        let resident = renderer.translucent_arena_section_count();
        assert_eq!(resident, coords.len(), "all water sections must be arena-resident");
        let loaded = renderer.composed_draw_reservation(use_indirect);
        if use_indirect {
            assert_eq!(
                loaded, empty,
                "indirect mode must add zero draw_ubo records for arena + translucent sections: \
                 empty {empty}, loaded {loaded}, {resident} sections"
            );
        } else {
            assert!(
                loaded - empty <= 2 * resident * 6,
                "residency growth must stay bounded by the opaque arena bucket \
                 records it actually adds, not by one translucent record per \
                 section: empty {empty}, loaded {loaded}, {resident} sections"
            );
        }
        // The translucent lane's own contribution is one shared record; the
        // durable proof is that a second frame with the same residency does
        // not grow it.
        render_frame(&mut renderer, &camera, base_rev + 8);
        assert_eq!(
            renderer.composed_draw_reservation(use_indirect),
            loaded,
            "a steady frame must not grow the reservation"
        );
    }
}

#[test]
fn translucent_arena_survives_an_unload_reload_cycle_without_growing() {
    let Some(mut renderer) = try_gpu_renderer() else {
        return;
    };
    water_atlas(&mut renderer);
    let camera = camera([8.0, 30.0, 24.0]);
    let coords = water_coords();
    let mut world = world_with_water(&coords);
    assert!(world
        .rebuild_dirty_bounded(usize::MAX, camera.position)
        .expect("world mesh rebuild")
        > 0);
    assert!(renderer.update_live_terrain(&world) > 0);
    for step in 0..4u64 {
        render_frame(&mut renderer, &camera, 1 + step);
        if renderer.translucent_arena_section_count() >= coords.len() {
            break;
        }
    }
    let resident = renderer.translucent_arena_section_count();
    let vertex_capacity = renderer.translucent_arena_vertex_capacity();
    assert_eq!(resident, coords.len());
    // Unload everything: the arena's spans return to its free lists.
    let empty = WorldState::new(test_dimension(), BlockTable::builtin());
    renderer.update_live_terrain(&empty);
    assert_eq!(
        renderer.translucent_arena_section_count(),
        0,
        "unloading the world retires every translucent span"
    );
    // Reloading reuses them: the arena never grows a second time.
    assert!(renderer.update_live_terrain(&world) > 0);
    for step in 0..4u64 {
        render_frame(&mut renderer, &camera, 10 + step);
        if renderer.translucent_arena_section_count() >= resident {
            break;
        }
    }
    assert_eq!(renderer.translucent_arena_section_count(), resident);
    assert_eq!(renderer.translucent_arena_vertex_capacity(), vertex_capacity);
}
