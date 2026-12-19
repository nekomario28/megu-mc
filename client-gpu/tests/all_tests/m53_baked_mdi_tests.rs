// SPDX-License-Identifier: LGPL-3.0-or-later
//! M53-A proofs for the GPU-driven baked-terrain submit:
//!
//! 1. A shaped section costs one 32-byte metadata record and one 16-byte
//!    WebGPU `DrawIndirectArgs` record instead of its own 256-byte
//!    `draw_ubo` entry, its own dynamic offset bind and its own `draw()`.
//!    The abort shapes (stride, field order, alpha split) are pinned against
//!    wgpu's own `DrawIndirectArgs`.
//! 2. `baked_quad_vs` is instance-indexed: real naga parses and validates the
//!    shaped module for both precision tiers, the entry point takes the
//!    `vertex_index` **and** `instance_index` builtins and no `@location`
//!    vertex input, and group 3 declares both the quad arena (binding 0) and
//!    the section metadata table (binding 1) as read-only storage.
//! 3. The chunk fade and the section alpha reach the fragment stage as
//!    varyings, so a whole phase can share one draw uniform and still keep
//!    vanilla's fade colour mix and per-section alpha bit-for-bit.
//! 4. The draw-uniform reservation for the lane is a constant pair, never
//!    proportional to the resident shaped-section count.
//! 5. On a real device, several baked sections at distinct coordinates render
//!    through the batched submit and the counters prove the production path
//!    ran.

use std::sync::Arc;

use megu_client::protocol::DimensionMeta;
use megu_client::world::{
    BlockAtlasSpriteLookup, BlockTable, WorldState,
};
use megu_client_gpu::atmosphere::{AtmosphereParams, BiomeAtmosphereBlender, ChunkFadeTracker};
use megu_client_gpu::renderer::{
    probe_adapters, request_gpu_device, shaped_cutout_lit_wgsl, skip_without_gpu, ComposedFrame,
    GpuRenderer, OFFSCREEN_FORMAT,
};
use megu_client_gpu::subworld_render::{
    lit_wgsl, BakedBatchPlan, BakedDrawIndirectArgs, BakedQuadArena, BakedSectionDraw,
    BakedSectionGpuMeta, ShapedPackedGpu, SubWorldRenderBank, SubWorldRenderEntry,
    SubWorldTransform, TerrainVertex, BAKED_INDIRECT_ARGS_BYTES, BAKED_SECTION_META_BYTES,
};
use megu_client_gpu::Camera;
use megu_client_mesh::atlas::{build_mipmaps_vanilla, AtlasBuilder};
use megu_client_mesh::vanilla_block_models::VanillaBlockModelCatalog;
use megu_client_mesh::{
    Block, BlockShape, Light, RenderBackendPreference, Section, SectionCoord, CUTOUT,
};
use wgpu::naga::valid::{Capabilities, ValidationFlags, Validator};
use wgpu::naga::{front::wgsl, Binding, BuiltIn, ShaderStage};

const STAIRS: u32 = 2;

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

// ---------------------------------------------------------------------------
// 1. Record layout: metadata stride and WebGPU indirect args, byte-exact.
// ---------------------------------------------------------------------------

#[test]
fn section_metadata_record_is_one_32_byte_wgsl_stride() {
    assert_eq!(
        BAKED_SECTION_META_BYTES, 32,
        "the WGSL `array<BakedSectionMeta>` stride is two vec4<f32>"
    );
    assert_eq!(
        std::mem::size_of::<BakedSectionGpuMeta>(),
        BAKED_SECTION_META_BYTES
    );
    // Field order *is* the wire format: the shader reads `origin_fade` at 0
    // and `alpha_pad` at 16, and the whole table uploads in one `write_buffer`.
    assert_eq!(std::mem::offset_of!(BakedSectionGpuMeta, origin_fade), 0);
    assert_eq!(std::mem::offset_of!(BakedSectionGpuMeta, alpha_pad), 16);
    assert_eq!(
        std::mem::align_of::<BakedSectionGpuMeta>(),
        4,
        "two f32 arrays pack with no padding, so the array stride is the size"
    );
    let records = [
        BakedSectionGpuMeta {
            origin_fade: [1.0, 2.0, 3.0, 0.5],
            alpha_pad: [0.72, 0.0, 0.0, 0.0],
        },
        BakedSectionGpuMeta {
            origin_fade: [16.0, 0.0, 0.0, 1.0],
            alpha_pad: [1.0, 0.0, 0.0, 0.0],
        },
    ];
    let bytes = bytemuck::cast_slice::<BakedSectionGpuMeta, u8>(&records);
    assert_eq!(bytes.len(), 2 * BAKED_SECTION_META_BYTES);
    let metas = bytemuck::cast_slice::<u8, BakedSectionGpuMeta>(bytes);
    assert_eq!(metas, &records[..], "two records pack back to back");
    assert_eq!(metas[0].origin_fade, [1.0, 2.0, 3.0, 0.5]);
    assert_eq!(metas[1].alpha_pad, [1.0, 0.0, 0.0, 0.0]);
}

#[test]
fn indirect_args_match_wgpus_draw_indirect_args_byte_for_byte() {
    assert_eq!(BAKED_INDIRECT_ARGS_BYTES, 16);
    assert_eq!(std::mem::size_of::<BakedDrawIndirectArgs>(), 16);
    assert_eq!(std::mem::align_of::<BakedDrawIndirectArgs>(), 4);
    // The buffer is handed straight to `multi_draw_indirect`, so the record
    // must be the layout wgpu itself documents: `[vertex_count,
    // instance_count, first_vertex, first_instance]`, tightly packed `u32`.
    assert_eq!(
        std::mem::offset_of!(BakedDrawIndirectArgs, vertex_count),
        0
    );
    assert_eq!(
        std::mem::offset_of!(BakedDrawIndirectArgs, instance_count),
        4
    );
    assert_eq!(
        std::mem::offset_of!(BakedDrawIndirectArgs, first_vertex),
        8
    );
    assert_eq!(
        std::mem::offset_of!(BakedDrawIndirectArgs, first_instance),
        12
    );
    let ours = BakedDrawIndirectArgs {
        vertex_count: 6 * 7,
        instance_count: 1,
        first_vertex: 6 * 3,
        first_instance: 5,
    };
    let reference = wgpu::util::DrawIndirectArgs {
        vertex_count: 6 * 7,
        instance_count: 1,
        first_vertex: 6 * 3,
        first_instance: 5,
    };
    assert_eq!(
        bytemuck::bytes_of(&ours),
        reference.as_bytes(),
        "the staged record must be a WebGPU DrawIndirectArgs verbatim"
    );
    // Field order is the discriminator, not just the total size.
    let words = bytemuck::cast_slice::<BakedDrawIndirectArgs, u32>(std::slice::from_ref(&ours));
    assert_eq!(words, [42, 1, 18, 5]);
}

#[test]
fn opaque_and_translucent_sections_split_on_the_production_threshold() {
    let opaque = BakedSectionDraw {
        alpha: 1.0,
        ..BakedSectionDraw::default()
    };
    assert!(!opaque.is_translucent(), "an opaque section is cutout alone");
    // The shaped-terrain producer writes exactly this alpha for a section
    // whose geometry landed in the translucent render type.
    let translucent = BakedSectionDraw {
        alpha: 0.72,
        ..BakedSectionDraw::default()
    };
    assert!(translucent.is_translucent());
    // The split is the same predicate the recording phase applies.
    assert_eq!(opaque.is_translucent(), opaque.alpha < 0.999);
    assert_eq!(translucent.is_translucent(), translucent.alpha < 0.999);
    let plan = BakedBatchPlan {
        opaque_count: 3,
        alpha_count: 2,
        alpha_offset: 3 * BAKED_INDIRECT_ARGS_BYTES as u64,
    };
    assert_eq!(plan.section_count(), 5);
    assert!(!plan.is_empty());
    assert!(BakedBatchPlan::default().is_empty());
    // One contiguous args buffer: the alpha run starts exactly where the
    // opaque run ends, so the whole phase set is a single submission.
    assert_eq!(plan.alpha_offset, 48);
}

// ---------------------------------------------------------------------------
// 2. The shaped module: instance-indexed vertex stage, two group-3 storages.
// ---------------------------------------------------------------------------

#[test]
fn shaped_module_pulls_sections_by_instance_index_with_two_storage_bindings() {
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
        // Zero vertex buffers: every argument is a builtin, and the two the
        // GPU-driven submit needs are both present.
        let mut builtins = Vec::new();
        for argument in &entry.function.arguments {
            match &argument.binding {
                Some(Binding::BuiltIn(builtin)) => builtins.push(*builtin),
                other => panic!(
                    "{label}: baked_quad_vs must take only builtins, got {other:?}"
                ),
            }
        }
        assert!(
            builtins.contains(&BuiltIn::VertexIndex),
            "{label}: the corner comes from @builtin(vertex_index), got {builtins:?}"
        );
        assert!(
            builtins.contains(&BuiltIn::InstanceIndex),
            "{label}: the section metadata slot comes from @builtin(instance_index), got \
             {builtins:?}"
        );
        // Group 3 declares both storages: the arena the corners are pulled
        // from and the metadata table the instance index addresses.
        let mut storages: Vec<(u32, u32)> = Vec::new();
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
        storages.sort_unstable();
        assert_eq!(
            storages,
            vec![(3, 0), (3, 1)],
            "{label}: group 3 must bind the arena and the section table"
        );
        assert!(
            source.contains("@group(3) @binding(0) var<storage, read> baked_quads"),
            "{label}: the arena binding must stay group 3 binding 0"
        );
        assert!(
            source.contains(
                "@group(3) @binding(1) var<storage, read> baked_sections: \
                 array<BakedSectionMeta>;"
            ),
            "{label}: the section metadata table must be group 3 binding 1"
        );
        assert!(
            source.contains("struct BakedSectionMeta {\n    origin_fade: vec4<f32>,\n    alpha_pad: vec4<f32>,\n};"),
            "{label}: the metadata struct is two vec4<f32> (the 32-byte stride)"
        );
        // The record index now includes `first_vertex`, so it is
        // `vertex_index / 6` with no per-draw base offset.
        assert!(
            source.contains("let base = (vertex_index / 6u) * BAKED_QUAD_WORDS;"),
            "{label}: the pulled record must come from vertex_index alone"
        );
        assert!(
            !source.contains("draw.params.w"),
            "{label}: the per-section first_quad lane must be gone"
        );
        // A section whose placement is not a pure translation keeps the legacy
        // model transform (`mvp * local`, `model * local`) — never the origin
        // add, which would put its world position (fog, lights, shadows) at
        // the local coordinate.
        assert!(
            source.contains("if (sec_meta.alpha_pad.y > 0.5) {")
                && source.contains("clip = draw.mvp * local;")
                && source.contains("world = (draw.model * local).xyz;"),
            "{label}: the non-translation fallback must keep the model transform"
        );
        // Vanilla's two cutout thresholds, selected by the render-type bit.
        assert!(
            source.contains(
                "if texel.a < select(0.1, 0.5, (in.atlas_index & 0x80000000u) != 0u) {"
            ),
            "{label}: the 0.1/0.5 cutout select must survive the splice"
        );
    }
}

#[test]
fn chunk_fade_and_section_alpha_travel_as_flat_varyings() {
    // Vanilla mixes the shaded colour toward the fog colour *and* scales
    // coverage by the chunk fade, so it cannot ride the alpha lane: the batch
    // needs it as its own per-section value. Both it and the section alpha
    // are flat, so a constant per triangle arrives bit-exactly.
    let source = shaped_cutout_lit_wgsl(lit_wgsl(false).as_ref());
    assert!(
        source.contains("@location(10) @interpolate(flat) fade: f32"),
        "the chunk fade must be a flat varying"
    );
    assert!(
        source.contains("@location(11) @interpolate(flat) alpha_scale: f32"),
        "the section alpha must be a flat varying"
    );
    assert!(
        source.contains("out.fade = draw.params.x;"),
        "every other lane keeps sourcing the fade from its own draw uniform"
    );
    assert!(
        source.contains("let fade = clamp(in.fade, 0.0, 1.0);"),
        "lit_fs must read the fade varying instead of the shared uniform"
    );
    assert!(
        source.contains("draw.params.y * in.alpha_scale * fade * in.alpha * cloud_alpha * texel.a"),
        "the final alpha must keep the uniform, section and per-vertex factors"
    );
    assert!(
        source.contains("out.fade = sec_meta.origin_fade.w;"),
        "the baked stage must refill the fade from the section metadata"
    );
    assert!(
        source.contains("out.alpha_scale = sec_meta.alpha_pad.x;"),
        "the baked stage must refill the section alpha from the metadata"
    );
}

// ---------------------------------------------------------------------------
// 3. Reservation: a constant pair, never proportional to residency.
// ---------------------------------------------------------------------------

fn try_gpu_renderer() -> Option<GpuRenderer> {
    if probe_adapters(RenderBackendPreference::Auto).is_empty() {
        skip_without_gpu("m53 baked submit GPU test: probe_adapters found 0 adapters");
        return None;
    }
    let ctx = request_gpu_device(RenderBackendPreference::Auto, None, None)
        .expect("probe found adapters but request_gpu_device failed");
    Some(GpuRenderer::new(ctx, OFFSCREEN_FORMAT))
}

// ---------------------------------------------------------------------------
// 4. Vanilla baked-model fixtures (a stair model is enough to force the
//    baked sidecar: a certified full cube stays on the greedy fast path).
// ---------------------------------------------------------------------------

fn entry(path: &str, json: &str) -> (String, String) {
    (path.to_owned(), json.to_owned())
}

/// Vanilla's `stairs.json` cadence in miniature: a bottom slab plus a top
/// step, both carrying authored quads, so every stair cube produces baked
/// faces instead of a greedy cube.
fn stair_catalog() -> VanillaBlockModelCatalog {
    VanillaBlockModelCatalog::new(vec![vec![
        entry(
            "assets/minecraft/blockstates/oak_stairs.json",
            r##"{"variants":{"facing=east,half=bottom,shape=straight":{"model":"minecraft:block/oak_stairs"}}}"##,
        ),
        entry(
            "assets/minecraft/models/block/oak_stairs.json",
            r##"{"textures":{"side":"minecraft:block/oak_planks"},"elements":[{"from":[0,0,0],"to":[16,8,16],"faces":{"up":{"texture":"#side"},"north":{"texture":"#side"}}},{"from":[8,8,0],"to":[16,16,16],"faces":{"up":{"texture":"#side"},"east":{"texture":"#side"}}}]}"##,
        ),
    ]])
}

fn block_table() -> BlockTable {
    let json = r##"{
        "blocks": [
            ["minecraft:air", 0, 1],
            ["minecraft:stone", 1, 1],
            ["minecraft:oak_stairs[facing=east,half=bottom,shape=straight]", 2, 1]
        ],
        "flags": [1, 8, 8],
        "full_sides": [0, 63, 0],
        "shapes": [{"min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 1.0]}],
        "collision_shapes": [[], [0], [0]]
    }"##;
    BlockTable::from_json_bytes(json.as_bytes()).expect("synthetic block table")
}

fn sprite_lookup() -> BlockAtlasSpriteLookup {
    Arc::new(|texture: &str| {
        matches!(texture, "minecraft:block/oak_planks").then_some(0)
    })
}

fn world_with_stairs() -> WorldState {
    let mut world = WorldState::new(DimensionMeta::default(), block_table());
    world.set_block_model_catalog(Arc::new(stair_catalog()), sprite_lookup());
    assert!(world.has_block_model_catalog());
    world
}

fn stair_block() -> Block {
    Block {
        state_id: STAIRS,
        flags: CUTOUT,
        ..Block::AIR
    }
    .with_shape(BlockShape::Stair)
}

/// A 4x4 patch of stairs per section at the same in-section offset, so each
/// batched section differs only by origin and projects well above a handful
/// of pixels at the 96x96 offscreen test viewport.
fn stair_section(offset: usize) -> Section {
    let light = Light::new(0, 15);
    let mut section = Section::filled(Block::AIR, light);
    for dz in 0..4 {
        for dx in 0..4 {
            section.set(2 + offset + dx, 2, 2 + dz, stair_block(), light);
        }
    }
    section
}

fn tiny_block_atlas(renderer: &mut GpuRenderer) {
    let mut builder = AtlasBuilder::for_blocks();
    builder.set_mip_levels(4).expect("block atlas mip level");
    let brown = [132, 84, 38, 255].repeat(16 * 16);
    builder
        .add("minecraft:block/oak_planks", 16, 16, brown)
        .expect("oak atlas sprite");
    let atlas = builder.build().expect("tiny block atlas");
    let mips = build_mipmaps_vanilla(&atlas, atlas.max_mip_levels()).expect("atlas mips");
    renderer
        .upload_block_atlas(&atlas, &mips)
        .expect("upload atlas");
    renderer
        .set_block_state_sprites(&[(STAIRS, "minecraft:block/oak_planks")])
        .expect("state sprite table");
}

fn render_frame(renderer: &mut GpuRenderer, camera: &Camera, revision: u64) -> Vec<u8> {
    let mut bank = megu_client_gpu::subworld_render::SubWorldRenderBank::new();
    let atmosphere = BiomeAtmosphereBlender::new(AtmosphereParams::default());
    let fades = ChunkFadeTracker::new();
    renderer
        .render_offscreen_composed_frame(
            96,
            96,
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
        .expect("baked MDI frame")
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

fn camera() -> Camera {
    Camera {
        position: [16.0, 10.0, 32.0],
        yaw_deg: 0.0,
        pitch_deg: -12.0,
        far: 160.0,
        ..Camera::default()
    }
}

/// Section coordinates in front of [`camera`], so the batch draws genuinely
/// different geometry at different origins in one frame.
fn shaped_coords() -> Vec<SectionCoord> {
    vec![
        SectionCoord(0, 0, 0),
        SectionCoord(1, 0, 0),
        SectionCoord(1, 0, -1),
    ]
}

#[test]
fn baked_lane_reservation_is_a_constant_pair_not_a_per_section_draw() {
    let Some(mut renderer) = try_gpu_renderer() else {
        return;
    };
    tiny_block_atlas(&mut renderer);
    // Nothing staged yet: the lane still reserves its two shared phase
    // uniforms, so the total never has to shrink/grow around residency.
    assert_eq!(renderer.baked_draw_uniform_reservation(), 2);
    let empty_reservation = renderer.baked_draw_uniform_reservation();

    let mut world = world_with_stairs();
    for coord in shaped_coords() {
        assert!(world.mesh_cache.insert(coord, stair_section(2)));
    }
    assert!(world
        .rebuild_dirty_bounded(8, [16.0, 8.0, 8.0])
        .expect("world mesh rebuild")
        > 0);
    assert!(renderer.update_live_terrain(&world) > 0);
    render_frame(&mut renderer, &camera(), 1);

    let sections = renderer.shaped_terrain_gpu_entry_count();
    assert!(
        sections >= shaped_coords().len(),
        "every stair section must stage shaped entries, got {sections}"
    );
    // The whole point of the lane: residency grows, the reservation does not.
    assert_eq!(
        renderer.baked_draw_uniform_reservation(),
        empty_reservation,
        "{sections} resident shaped sections must still reserve one opaque and \
         one translucent view_proj record"
    );
}

#[test]
fn gpu_batches_multiple_baked_sections_through_the_indirect_path() {
    let Some(mut renderer) = try_gpu_renderer() else {
        return;
    };
    tiny_block_atlas(&mut renderer);
    let camera = camera();
    let baseline = render_frame(&mut renderer, &camera, 1);
    let mdi_draws_before = renderer.baked_mdi_draws;
    let mdi_sections_before = renderer.baked_mdi_sections_submitted;
    let direct_before = renderer.baked_direct_batched_draws;

    let mut world = world_with_stairs();
    let coords = shaped_coords();
    for coord in &coords {
        assert!(world
            .mesh_cache
            .insert(*coord, stair_section(2)));
    }
    assert!(world
        .rebuild_dirty_bounded(8, [16.0, 8.0, 8.0])
        .expect("world mesh rebuild")
        > 0);
    for coord in &coords {
        assert!(
            world
                .baked_terrain_faces(*coord)
                .is_some_and(|faces| !faces.is_empty()),
            "a stair section must produce baked model faces"
        );
    }
    assert!(renderer.update_live_terrain(&world) > 0);
    let batched = render_frame(&mut renderer, &camera, 2);
    let shaped_entries = renderer.shaped_terrain_gpu_entry_count();
    assert!(
        shaped_entries >= coords.len(),
        "every staged stair section must sync into the packed arena, got {shaped_entries}"
    );
    let changed = changed_pixels(&baseline, &batched);
    assert!(
        changed > 16,
        "the batched baked sections must rasterize visible pixels, got {changed}"
    );
    // Every visible shaped section went out through the staged batch, and the
    // opaque phase needed a single submission for all of them.
    let sections = renderer.baked_mdi_sections_submitted - mdi_sections_before
        + renderer.baked_direct_batched_draws
        - direct_before;
    assert!(
        sections > 0,
        "the batched baked path must submit the staged sections"
    );
    assert!(
        sections <= shaped_entries as u64,
        "a phase may only submit resident sections: {sections} vs {shaped_entries}"
    );
    assert!(
        renderer.baked_mdi_draws - mdi_draws_before <= 2,
        "one phase is one indirect call, so two phases may cost at most two"
    );
    // No quantization clamp may appear on this path: a clamp is a visual
    // defect and the counter exists to make it loud.
    assert_eq!(renderer.shaped_terrain_quantize_clamps(), 0);
    // The sections all share one arena, so residency is bounded by the quads
    // they actually carry rather than one buffer per section.
    assert!(
        renderer.shaped_terrain_packed_quads() > 0,
        "the arena must have received the packed records"
    );
}

// ---------------------------------------------------------------------------
// 5. Pure metadata staging: the translation fast path vs the matrix fallback.
// ---------------------------------------------------------------------------

#[test]
fn pure_translation_detection_separates_the_batched_path_from_the_fallback() {
    let identity = SubWorldTransform::IDENTITY;
    assert!(identity.is_pure_translation());
    // What the shaped producer writes: position on the section grid, identity
    // rotation, unit scale.
    let section = SubWorldTransform {
        position: [32.0, 16.0, -48.0],
        ..SubWorldTransform::IDENTITY
    };
    assert!(section.is_pure_translation());
    // `-1` is the same rotation, so it stays on the fast path.
    let flipped = SubWorldTransform {
        position: [0.0; 3],
        quaternion: [0.0, 0.0, 0.0, -1.0],
        scale: 1.0,
    };
    assert!(flipped.is_pure_translation());
    // A rotated or scaled placement needs its own model matrix.
    let rotated = SubWorldTransform {
        position: [0.0; 3],
        quaternion: [0.0, 0.707_106_77, 0.0, 0.707_106_77],
        scale: 1.0,
    };
    assert!(!rotated.is_pure_translation());
    let scaled = SubWorldTransform {
        position: [0.0; 3],
        quaternion: [0.0, 0.0, 0.0, 1.0],
        scale: 2.0,
    };
    assert!(!scaled.is_pure_translation());
}

fn synthetic_quad_verts(quads: usize) -> (Vec<TerrainVertex>, Vec<u32>) {
    let mut verts = Vec::with_capacity(quads * 4);
    let mut indices = Vec::with_capacity(quads * 6);
    for q in 0..quads {
        let base = (q * 4) as u32;
        let x = (q % 16) as f32;
        let z = ((q / 16) % 16) as f32;
        for (dx, dz) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
            verts.push(TerrainVertex {
                position: [x + dx, 1.0, z + dz],
                packed_normal: 0,
                packed_albedo: 0x00ff_ffff,
                uv: [dx, dz],
                atlas_index: 0,
            });
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    (verts, indices)
}

#[test]
fn baked_quad_arena_tail_release_rewinds_high_water() {
    let mut arena = BakedQuadArena::default();
    let a = arena.alloc(100);
    let b = arena.alloc(50);
    assert_eq!((a, b, arena.high_water()), (0, 100, 150));
    arena.release(b, 50);
    assert_eq!(arena.high_water(), 100, "tail release must rewind high_water");
    arena.release(a, 100);
    assert_eq!(arena.high_water(), 0, "releasing all spans must rewind high_water to 0");
    // Coalescing a middle hole into a tail release must also rewind across both.
    let c = arena.alloc(40);
    let d = arena.alloc(60);
    arena.release(c, 40);
    assert_eq!(arena.high_water(), 100);
    arena.release(d, 60);
    assert_eq!(arena.high_water(), 0);
}

#[test]
fn shaped_packed_gpu_growth_never_overruns_arena_buffer() {
    if probe_adapters(RenderBackendPreference::Auto).is_empty() {
        skip_without_gpu("m53 arena growth GPU test: probe_adapters found 0 adapters");
        return;
    }
    let ctx = request_gpu_device(RenderBackendPreference::Auto, None, None)
        .expect("probe found adapters but request_gpu_device failed");
    let errors = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let sink = Arc::clone(&errors);
    ctx.device.on_uncaptured_error(Arc::new(move |err| {
        sink.lock().unwrap_or_else(|e| e.into_inner()).push(err.to_string());
    }));
    let layout = ctx
        .device
        .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("m53-growth-test-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(BAKED_SECTION_META_BYTES as u64),
                    },
                    count: None,
                },
            ],
        });
    let mut gpu = ShapedPackedGpu::new();
    let mut bank = SubWorldRenderBank::new();
    // Two 100-quad sections fill 200 quads (capacity = 200 + 100 = 300).
    let (v100, i100) = synthetic_quad_verts(100);
    bank.upsert(SubWorldRenderEntry::new(
        1,
        SubWorldTransform::IDENTITY,
        v100.clone(),
        i100.clone(),
    ));
    bank.upsert(SubWorldRenderEntry::new(
        2,
        SubWorldTransform {
            position: [16.0, 0.0, 0.0],
            ..SubWorldTransform::IDENTITY
        },
        v100,
        i100,
    ));
    gpu.sync(&ctx.device, &ctx.queue, &layout, &mut bank);

    // Growing BOTH sections by 1 quad in the same frame previously computed
    // `needed = 201 <= 300`, skipped `ensure_capacity`, and then bump-allocated
    // past 300 causing an out-of-bounds `queue.write_buffer` validation error.
    let (v101, i101) = synthetic_quad_verts(101);
    bank.upsert(SubWorldRenderEntry::new(
        1,
        SubWorldTransform::IDENTITY,
        v101.clone(),
        i101.clone(),
    ));
    bank.upsert(SubWorldRenderEntry::new(
        2,
        SubWorldTransform {
            position: [16.0, 0.0, 0.0],
            ..SubWorldTransform::IDENTITY
        },
        v101,
        i101,
    ));
    gpu.sync(&ctx.device, &ctx.queue, &layout, &mut bank);
    let _ = ctx.device.poll(wgpu::PollType::wait_indefinitely());

    for entry in gpu.entries() {
        assert_eq!(entry.quad_count, 101);
        assert!(
            entry.first_quad + entry.quad_count <= gpu.arena_capacity_quads(),
            "span {}..{} exceeded arena capacity {}",
            entry.first_quad,
            entry.first_quad + entry.quad_count,
            gpu.arena_capacity_quads()
        );
    }
    let recorded = errors.lock().unwrap_or_else(|e| e.into_inner());
    assert!(
        recorded.is_empty(),
        "arena growth must produce zero wgpu validation errors, got: {recorded:?}"
    );
}

#[test]
fn non_translation_shaped_sections_use_fallback_only_without_double_draw() {
    if probe_adapters(RenderBackendPreference::Auto).is_empty() {
        skip_without_gpu("m53 fallback batch GPU test: probe_adapters found 0 adapters");
        return;
    }
    let ctx = request_gpu_device(RenderBackendPreference::Auto, None, None)
        .expect("probe found adapters but request_gpu_device failed");
    let layout = ctx
        .device
        .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("m53-fallback-test-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(BAKED_SECTION_META_BYTES as u64),
                    },
                    count: None,
                },
            ],
        });
    let mut gpu = ShapedPackedGpu::new();
    let visible = [
        BakedSectionDraw {
            transform: SubWorldTransform {
                position: [16.0, 0.0, 0.0],
                ..SubWorldTransform::IDENTITY
            },
            fade: 1.0,
            alpha: 1.0,
            first_quad: 0,
            quad_count: 4,
        },
        BakedSectionDraw {
            transform: SubWorldTransform {
                position: [32.0, 0.0, 0.0],
                quaternion: [0.0, 0.707_106_77, 0.0, 0.707_106_77],
                scale: 1.0,
            },
            fade: 1.0,
            alpha: 1.0,
            first_quad: 4,
            quad_count: 6,
        },
    ];
    let plan = gpu.prepare_draw_batches(&ctx.device, &ctx.queue, &layout, &visible);
    assert_eq!(plan.opaque_count, 1, "rotated section must be excluded from MDI");
    assert_eq!(plan.alpha_count, 0);
    assert_eq!(gpu.opaque_draw_args().len(), 1);
    assert_eq!(gpu.opaque_draw_args()[0].first_instance, 0);
    assert_eq!(gpu.matrix_fallback_indices(), &[1]);
}
