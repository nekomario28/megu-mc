// SPDX-License-Identifier: LGPL-3.0-or-later
//! The shadow pipeline and the terrain/sky WGSL the frame composes from,
//! including the subworld caster digest used for cache invalidation.

use super::*;

/// Byte offset of the `shadow_rel` tail appended after `ShadowUniforms`
/// in the shadow receiver/caster uniform buffers (the Rust struct is
/// 432 B; the WGSL decls grow by the 3-matrix array at the same offset).
pub(super) const SHADOW_UNIFORM_REL_OFFSET: u64 = std::mem::size_of::<ShadowUniforms>() as u64;

/// Bytes the `shadow_rel` tail occupies in both uniform buffers.
pub(super) const SHADOW_REL_TAIL_BYTES: u64 = 3 * 64;

/// The shaped-terrain `@vertex` entry point that pulls one packed baked-quad
/// corner out of the group-3 arena.
///
/// `@builtin(vertex_index)` already includes the draw's `first_vertex`, and
/// every section's indirect args set it to `first_quad * 6`, so
/// `vertex_index / 6` is the section's first record plus the local record
/// offset, and `BAKED_QUAD_CORNERS` reproduces the legacy `[0, 1, 2, 0, 2, 3]`
/// index buffer: the six rasterised corners are the two triangles the
/// per-section index buffer used to spell out.
///
/// `@builtin(instance_index)` selects the section's [`BakedSectionGpuMeta`]
/// record (the indirect args pin `first_instance` to the slot), which is where
/// the per-section state that used to reach the pass through a dynamic-offset
/// `draw_ubo` entry now lives: the world origin, the chunk fade and the global
/// alpha. The draw uniform is therefore shared by the whole opaque or
/// translucent batch — identity `model` and `view_proj` as `mvp`. Everything
/// else comes from [`emit_wgsl_baked_quad_pull`]'s vocabulary, so the record
/// offsets live in exactly one place.
pub(super) const BAKED_QUAD_VERTEX_WGSL: &str = r#"
const BAKED_QUAD_CORNERS = array<u32, 6>(0u, 1u, 2u, 0u, 2u, 3u);

// One per-section record of the group-3 metadata table: `origin_fade.xyz` is
// the section's world origin (zero when the section carries its own `model`
// matrix through `draw`), `origin_fade.w` the chunk fade-in, `alpha_pad.x` the
// section's global alpha and `alpha_pad.y` the "use the draw uniform's model
// matrix" flag. Two `vec4<f32>` give the 32-byte array stride the CPU mirror
// (`BakedSectionGpuMeta`) asserts.
struct BakedSectionMeta {
    origin_fade: vec4<f32>,
    alpha_pad: vec4<f32>,
};

@group(3) @binding(1) var<storage, read> baked_sections: array<BakedSectionMeta>;

@vertex
fn baked_quad_vs(
    @builtin(vertex_index) vertex_index: u32,
    @builtin(instance_index) instance_index: u32,
) -> LitFragment {
    let sec_meta = baked_sections[instance_index];
    let base = (vertex_index / 6u) * BAKED_QUAD_WORDS;
    let corner = BAKED_QUAD_CORNERS[vertex_index % 6u];
    let position = baked_quad_position(base, corner);
    let packed_light = baked_quad_light(base, corner);
    let local = vec4<f32>(position, 1.0);
    var world: vec3<f32>;
    var clip: vec4<f32>;
    if (sec_meta.alpha_pad.y > 0.5) {
        // Not a pure translation: the section kept its own model matrix, so
        // this is the legacy per-section transform unchanged — `mvp` is
        // `view_proj * model` and the vertex goes through it exactly once.
        clip = draw.mvp * local;
        world = (draw.model * local).xyz;
    } else {
        // Pure translation: one add, and `mvp` is the shared `view_proj`.
        world = sec_meta.origin_fade.xyz + position;
        clip = draw.mvp * vec4<f32>(world, 1.0);
    }
    var out = lit_emit(
        clip,
        world,
        normalize(unpack_oct_normal(baked_quad_normal(base))),
        baked_quad_albedo(base, corner),
        0.0,
        baked_quad_uv(base, corner),
        baked_quad_sprite(base),
        1.0,
        0u,
        packed_world_light_uv(packed_light),
        f32(packed_light & 0xfu),
    );
    // The batch shares one draw uniform, so the per-section fade and global
    // alpha ride the varyings `lit_fs` already applies, exactly where
    // `draw.params.x`/`draw.params.y` supplied them for a per-section draw.
    out.fade = sec_meta.origin_fade.w;
    out.alpha_scale = sec_meta.alpha_pad.x;
    return out;
}
"#;

/// Clone the composite lit module with alpha testing enabled for shaped
/// terrain's opaque/cutout entry point. The explicit atlas UV path already
/// reads texel alpha; transparent leaf/plant texels must not rasterize as
/// black opaque fragments.
///
/// The discard threshold is vanilla `ItemBlockRenderTypes`' answer for the
/// block state, carried in [`SHAPED_CUTOUT_MIPPED_BIT`] of the vertex's
/// atlas index: `rendertype_cutout` discards `alpha < 0.1` and
/// `rendertype_cutout_mipped` discards `alpha < 0.5`. Entity/BER geometry and
/// the translucent BER lane keep their own `0.1` sites in
/// `COMPOSITE_LIT_WGSL`, so a shaped section's leaves and a shaped section's
/// plants stop sharing one threshold.
///
/// The clone also gains the packed baked-quad vertex path: the group-3
/// storage binding and per-lane accessors emitted from
/// [`emit_wgsl_baked_quad_pull`], plus [`BAKED_QUAD_VERTEX_WGSL`]'s
/// `@vertex fn baked_quad_vs`, which pulls six corners per 48-byte record with
/// `@builtin(vertex_index)`. The shaped pipelines therefore declare no vertex
/// buffers and draw no index buffer. The plain lit module never sees these
/// declarations, so its three-group layout is untouched.
pub fn shaped_cutout_lit_wgsl(source: &str) -> String {
    const FRAGMENT_ANCHOR: &str = "@fragment\nfn lit_fs";
    const TEXEL: &str = "var texel = vec4<f32>(atlas_sample(in.atlas_index, in.uv), 1.0);";
    const SURFACE: &str = "let surface = in.albedo * texel.rgb;";
    const ALPHA_SAMPLE: &str = r#"
fn shaped_atlas_sample(sprite: u32, uv: vec2<f32>) -> vec4<f32> {
    // Bit 31 is the render type, not part of the sprite index.
    let sprite_id = sprite & 0x7fffffffu;
    if sprite_id >= arrayLength(&atlas_rects.rects) {
        return vec4<f32>(1.0);
    }
    let frame = atlas_rects.rects[sprite_id];
    let rect = frame.rect;
    let duv_dx = dpdx(uv) * rect.zw;
    let duv_dy = dpdy(uv) * rect.zw;
    let cur = textureSampleGrad(
        atlas_tex, atlas_sampler,
        rect.xy + fract(uv) * rect.zw,
        duv_dx, duv_dy,
    );
    if frame.anim.y <= 0.0 {
        return cur;
    }
    let next = textureSampleGrad(
        atlas_tex, atlas_sampler,
        vec2<f32>(rect.x + fract(uv.x) * rect.z,
                  frame.anim.x + fract(uv.y) * rect.w),
        duv_dx, duv_dy,
    );
    return mix(cur, next, frame.anim.y);
}

"#;
    let Some(split) = source.find(FRAGMENT_ANCHOR) else {
        return source.to_owned();
    };
    if !source.contains(TEXEL) || !source.contains(SURFACE) {
        return source.to_owned();
    }
    // The shared sub-world helper deliberately drops texture alpha for
    // opaque entity/voxel materials. Shaped terrain needs the alpha lane
    // for vanilla cutout holes, so clone the sampler as vec4 locally and
    // leave every other lighting/fog/f16 instruction untouched. The packed
    // baked-quad vertex path is injected at the same anchor: both are
    // module-scope declarations ahead of the fragment entry point.
    let mut baked_quad_pull = emit_wgsl_baked_quad_pull();
    baked_quad_pull.push_str(BAKED_QUAD_VERTEX_WGSL);
    let mut shaped = format!(
        "{}{}{}{}",
        &source[..split],
        baked_quad_pull,
        ALPHA_SAMPLE,
        &source[split..]
    );
    shaped = shaped.replace(
        TEXEL,
        "var texel = shaped_atlas_sample(in.atlas_index, in.uv);",
    );
    shaped.replacen(
        SURFACE,
        "if texel.a < select(0.1, 0.5, (in.atlas_index & 0x80000000u) != 0u) {\n            discard;\n        }\n    let surface = in.albedo * texel.rgb;",
        1,
    )
}

pub(super) struct ShadowGpu {
    pub(super) config: CascadeConfig,
    /// `{shadow_uniform}` caster layout — shared by the opaque, cutout
    /// and stained-glass caster pipelines.
    pub(super) caster_layout: wgpu::BindGroupLayout,
    /// Whole-array depth view + comparison sampler (also used by the
    /// `MEGU_TERRAIN_LIT_WGSL` receiver bind group).
    pub(super) array_view: wgpu::TextureView,
    pub(super) compare_sampler: wgpu::Sampler,
    pub(super) cutout: Option<CutoutGpu>,
    pub(super) stained: Option<StainedGpu>,
    pub(super) _texture: wgpu::Texture,
    pub(super) layer_views: Vec<wgpu::TextureView>,
    pub(super) receiver_uniform: wgpu::Buffer,
    pub(super) receiver_bg: wgpu::BindGroup,
    pub(super) caster_uniforms: Vec<wgpu::Buffer>,
    pub(super) caster_bgs: Vec<wgpu::BindGroup>,
    pub(super) draw_ubo: wgpu::Buffer,
    pub(super) draw_bg: wgpu::BindGroup,
    pub(super) draw_capacity: usize,
    pub(super) terrain_depth: wgpu::RenderPipeline,
    /// `vs_terrain` variant reading the region-vertex layout for
    /// arena-resident shadow casters.
    pub(super) terrain_region_depth: wgpu::RenderPipeline,
    /// `terrain_region_depth`'s twin for the arena's 8-byte lane: a
    /// vertex-pulled depth-only caster, so sections whose quads moved off
    /// the vertex buffer still occlude.
    pub(super) quad8b_depth: wgpu::RenderPipeline,
    pub(super) lit_depth: wgpu::RenderPipeline,
    pub(super) instanced_depth: wgpu::RenderPipeline,
    /// Negotiated driver pipeline cache — lazily built cutout/stained
    /// pipelines in `ensure_*` share it.
    pub(super) pipeline_cache: Option<wgpu::PipelineCache>,
    pub(super) terrain_color: wgpu::RenderPipeline,
    /// Shadow-sampling `terrain_vs` variant for region-arena draws.
    pub(super) terrain_region_color: wgpu::RenderPipeline,
    /// `terrain_region_color`'s vertex-pulled twin for the arena's 8-byte
    /// lane, sharing its module's fragment stage byte for byte.
    pub(super) quad8b_color: wgpu::RenderPipeline,
    pub(super) lit_color: wgpu::RenderPipeline,
    pub(super) lit_alpha_color: wgpu::RenderPipeline,
    pub(super) instanced_color: wgpu::RenderPipeline,
    /// Shadow-sampling `billboard_vs` variant — `Some` exactly when the
    /// composite billboard pipeline exists.
    pub(super) billboard_color: Option<wgpu::RenderPipeline>,
    /// Epoch bumped every time `draw_ubo`/`draw_bg` are rebuilt —
    /// recorded cascade bundles bake dynamic offsets into the pool and
    /// must re-record after a resize.
    pub(super) draw_pool_epoch: u64,
    /// Recorded per-cascade caster passes, one per depth-array layer:
    /// replayed while the [`CascadeBundleKey`] inputs hold.
    pub(super) cascade_bundles: [Option<CascadeBundle>; 3],
    /// Retained caster scratch refilled by each `encode_shadow_map`
    /// instead of allocating fresh `Vec`s: slot 0 of `draws` is the
    /// shared 256-byte identity record every terrain caster binds at
    /// dynamic offset 0 (sub-world casters append their real model
    /// matrices after it), and the offset lists ride along for the
    /// bundle digest and `record_shadow_cascade`.
    pub(super) caster_scratch: CasterScratch,
}

/// Per-frame caster-plan scratch for [`ShadowGpu::caster_scratch`] —
/// capacity survives across encodes so a steady re-record allocates
/// nothing.
#[derive(Default)]
pub(super) struct CasterScratch {
    /// Draw-uniform records: `[0]` is the identity record every terrain
    /// caster shares; sub-world entries/batches push their `model`
    /// matrices starting at slot 1.
    pub(super) draws: Vec<CompositeDrawUniforms>,
    /// `(coord, draw offset)` for non-arena opaque casters — always
    /// offset 0 since slot 0 holds the shared identity record.
    pub(super) section_offsets: Vec<(SectionCoord, u32)>,
    /// Sorted coords with cutout index draws (stable pool slots).
    pub(super) cutout_coords: Vec<SectionCoord>,
    /// `(region origin, draw offset)` for arena-resident casters.
    pub(super) region_offsets: Vec<([i32; 3], u32)>,
    /// Draw offsets for opaque sub-world entries (real model matrices).
    pub(super) entry_offsets: Vec<u32>,
    /// Draw offsets for instanced sub-world batches.
    pub(super) batch_offsets: Vec<u32>,
}

/// Composite opaque geometry receives a distinct shader entry when shadows
/// are active. The original shaders and layouts remain usable for Off and
/// Feather without any shadow texture, binding, or sampling instructions.
pub fn composed_shadow_wgsl(source: &str, terrain: bool) -> String {
    // Grow the appended `ShadowUniforms` decl by the `shadow_rel` tail —
    // the receiver uniform buffer carries it at the same offset.
    let grown_sampling = MEGU_SHADOW_SAMPLING_WGSL.replacen(
        "    celestial_params: vec4<f32>,\n};",
        "    celestial_params: vec4<f32>,\n    shadow_rel: array<mat4x4<f32>, 3>,\n};",
        1,
    );
    assert!(
        grown_sampling.contains("shadow_rel: array<mat4x4<f32>, 3>"),
        "shadow uniform decl anchor missing"
    );
    if terrain {
        // Terrain `in.world` is camera-relative now, so the appended
        // sampling module is rewritten in place: every cascade fetch reads
        // the `shadow_rel` (`light_view_proj * T(camera_pos)`) tail and the
        // view-distance dot skips the absolute camera position — `world`
        // already IS `world - camera_position`. Entry names stay
        // `shadow_visibility*`, so call sites and WGSL pin tests are
        // unchanged; only the matrix source moves.
        let sampling = grown_sampling
            .replace("shadow.light_view_proj[", "shadow.shadow_rel[")
            .replace(
                "let hash_world = world;",
                "let hash_world = world + shadow.camera_position.xyz;",
            )
            .replace(
                "dot(world - shadow.camera_position.xyz,\n                                    shadow.camera_forward.xyz)",
                "dot(world, shadow.camera_forward.xyz)",
            );
        for anchor in [
            "shadow.shadow_rel[",
            "let hash_world = world + shadow.camera_position.xyz;",
            "dot(world, shadow.camera_forward.xyz)",
        ] {
            assert!(
                sampling.contains(anchor),
                "terrain shadow sampling anchor missing: {anchor}"
            );
        }
        let shader = source.replacen(
            "var color = in.albedo;",
            "var shadow_mul = 1.0;\n    if (in.sky_light > 0.0) {\n        let sky_gate = clamp(in.sky_light / 15.0, 0.0, 1.0);\n        let vis = shadow_visibility_open(in.world, n, sky_openness(in.sky_light));\n        shadow_mul = mix(1.0, 0.38 + 0.62 * vis, sky_gate);\n    }\n    var color = in.albedo * shadow_mul;",
            1,
        );
        format!("{shader}\n{sampling}")
    } else {
        let shader = source
            .replace(
                "light += vec3<f32>(env.sun.w) * max(dot(n, normalize(env.sun.xyz)), 0.0);",
                "light += vec3<f32>(env.sun.w) * max(dot(n, normalize(env.sun.xyz)), 0.0) * shadow_visibility(in.world, n);",
            )
            .replace(
                "light = in.light;",
                "var shadow_mul = 1.0;\n        if (in.sky_light > 0.0 && (in.mat_flags & MAT_FLAG_CLOUD_BIT) == 0u) {\n            let sky_gate = clamp(in.sky_light / 15.0, 0.0, 1.0);\n            let vis = shadow_visibility_open(in.world, n, sky_openness(in.sky_light));\n            shadow_mul = mix(1.0, 0.38 + 0.62 * vis, sky_gate);\n        }\n        light = in.light * shadow_mul;",
            );
        // Lit receivers keep absolute model-space `in.world`, so they keep
        // the absolute `light_view_proj` fetches — the `shadow_rel` tail
        // simply goes unread.
        format!("{shader}\n{grown_sampling}")
    }
}

/// `COMPOSITE_TERRAIN_WGSL` with `enable f16;` and half-precision dynamic-light
/// accumulation — derived from the single `COMPOSITE_TERRAIN_WGSL` source by
/// swapping `DynLightVec`/`DynLightScalar` to `vec3<f16>`/`f16` (the same
/// alias-swap pattern [`sky_wgsl_f16`] uses). Sharing one fragment source
/// prevents f16 builds from drifting on fluid sampling, mip gradients, or the
/// `cutout_mipped` alpha threshold.
pub fn terrain_wgsl_f16() -> String {
    let source = COMPOSITE_TERRAIN_WGSL.replace(
        "alias DynLightVec = vec3<f32>;\nalias DynLightScalar = f32;",
        "alias DynLightVec = vec3<f16>;\nalias DynLightScalar = f16;",
    );
    assert_ne!(
        source, COMPOSITE_TERRAIN_WGSL,
        "COMPOSITE_TERRAIN_WGSL dyn-light alias anchor missing"
    );
    format!("enable f16;\n{source}")
}

/// Use half precision for sky color accumulation. Ray directions, hashes,
/// and the small angular thresholds for celestial discs stay full precision.
pub fn sky_wgsl_f16() -> String {
    let source = MEGU_SKY_ATMOSPHERE_WGSL.replace(
        "alias SkyColor = vec3<f32>;\nalias SkyWeight = f32;",
        "alias SkyColor = vec3<f16>;\nalias SkyWeight = f16;",
    );
    format!("enable f16;\n{source}")
}

/// Capability-gated terrain WGSL: the `enable f16;` fragment variant when
/// the device granted `SHADER_F16` ([`AdapterReport::shader_f16`]), the
/// baseline `f32` module everywhere else. Both branches feed the same
/// pipeline signature — vertex buffers, varyings and outputs are
/// identical — so the fallback is a pure module swap.
pub fn terrain_wgsl(shader_f16: bool) -> Cow<'static, str> {
    if shader_f16 {
        Cow::Owned(terrain_wgsl_f16())
    } else {
        Cow::Borrowed(COMPOSITE_TERRAIN_WGSL)
    }
}

/// Capability-gated sky/atmosphere WGSL under the same gate as
/// [`terrain_wgsl`].
pub fn sky_wgsl(shader_f16: bool) -> Cow<'static, str> {
    if shader_f16 {
        Cow::Owned(sky_wgsl_f16())
    } else {
        Cow::Borrowed(MEGU_SKY_ATMOSPHERE_WGSL)
    }
}

/// The shared sky includes the Vanilla eight-phase lunar terminator.
pub fn sky_wgsl_with_moon_phase(shader_f16: bool) -> Cow<'static, str> {
    sky_wgsl(shader_f16)
}

pub(super) fn water_surface_wgsl(target_format: wgpu::TextureFormat) -> String {
    const DEPTH_LANE: &str = "@location(1) depth_hint: f32,";
    let (input, rest) = MEGU_WATER_SURFACE_WGSL
        .split_once(DEPTH_LANE)
        .expect("water depth input anchor missing");
    let (output, body) = rest
        .split_once(DEPTH_LANE)
        .expect("water depth output anchor missing");
    let mut source = format!(
        "{input}{DEPTH_LANE}\n    @location(2) tint: u32,{output}{DEPTH_LANE}\n    @location(2) biome_tint: vec3<f32>,{body}",
    );
    source = source.replace(
        "out.depth_hint = input.depth_hint;",
        r#"out.depth_hint = input.depth_hint;
    let tint = select(input.tint, 0x3f76e4u, input.tint == 0u);
    out.biome_tint = packed_srgb_rgb8_to_linear(tint);"#,
    );
    let body_start = source
        .find("fn water_body_tint(")
        .expect("water body tint anchor missing");
    let filter_start = source[body_start..]
        .find("    // camera_right is unused by this water pass")
        .expect("water depth filter anchor missing")
        + body_start;
    source.replace_range(
        body_start..filter_start,
        "fn water_body_tint(day: f32, twilight: f32, biome_tint: vec3<f32>) -> vec3<f32> {\n    let time_tint = biome_tint * (0.24 + 0.51 * day) * (1.0 - 0.15 * twilight);\n",
    );
    source = source.replace(
        "water_body_tint(day, twilight)",
        "water_body_tint(day, twilight, input.biome_tint)",
    );
    source = source.replace(
        "let seabed = vec3<f32>(0.12, 0.36, 0.31)",
        "let seabed = input.biome_tint",
    );
    let source = if target_format.is_srgb() {
        source.replace(
            "pow(max(color, vec3<f32>(0.0)),\n                         vec3<f32>(1.0 / 2.2))",
            "max(color, vec3<f32>(0.0))",
        )
    } else {
        source
    };
    format!("{SRGB_DECODE_WGSL}{source}")
}

// Word-wise FNV-1a step (`hash ^= word; hash *= prime`) — deliberately
// *not* the byte-wise `megu_core::hash::fnv1a64`/`Fnv1a64` stream, so the
// digests below stay bit-identical to their historical values. Only the
// offset basis and prime are shared with `megu_core::hash`.
pub(super) fn fnv1a_u64(hash: &mut u64, value: u64) {
    *hash ^= value;
    *hash = hash.wrapping_mul(FNV1A_PRIME);
}

/// Snapshot caster identities, transforms and visibility across composed
/// frames as a deterministic `u64` FNV-1a digest — zero allocation, same
/// field set the old `Vec<u32>` signature hashed. Geometry and instance
/// uploads also invalidate via their dirty flags before GPU
/// synchronization clears those flags.
pub fn subworld_caster_digest(bank: &SubWorldRenderBank) -> u64 {
    let mut hash = FNV1A_OFFSET;
    let view_dim = bank.view_dim();
    for entry in bank.entries() {
        // Translucent sheets (voxel clouds, water planes) never draw into
        // the depth map — excluding them keeps their transform-only drift
        // from churning the shadow-cache key. The cloud deck ids are
        // filtered explicitly too so a future opaque-alpha deck can
        // never cast a bogus shadow.
        if entry.alpha < 0.999 || is_cloud_subworld_id(entry.id) {
            continue;
        }
        // Only viewer-dimension casters draw into the main view's shadow
        // map: foreign-dim entries (stale ghosts, portal mirrors) never
        // render there, so their motion must not churn the cache key.
        let entry_dim = match entry.owner {
            SubworldOwner::Network { dim_id, .. } => Some(dim_id),
            SubworldOwner::Local => view_dim,
        };
        if entry_dim != view_dim {
            continue;
        }
        fnv1a_u64(&mut hash, entry.id);
        for v in entry.transform.position {
            fnv1a_u32(&mut hash, v.to_bits());
        }
        for v in entry.transform.quaternion {
            fnv1a_u32(&mut hash, v.to_bits());
        }
        fnv1a_u32(&mut hash, entry.transform.scale.to_bits());
        fnv1a_u32(&mut hash, entry.alpha.to_bits());
        fnv1a_u64(&mut hash, entry.vertices.len() as u64);
        fnv1a_u64(&mut hash, entry.indices.len() as u64);
    }
    for batch in bank.batches() {
        fnv1a_u32(&mut hash, batch.mesh_kind);
        for v in batch.transform.position {
            fnv1a_u32(&mut hash, v.to_bits());
        }
        for v in batch.transform.quaternion {
            fnv1a_u32(&mut hash, v.to_bits());
        }
        fnv1a_u32(&mut hash, batch.transform.scale.to_bits());
        fnv1a_u64(&mut hash, batch.template_vertices.len() as u64);
        fnv1a_u64(&mut hash, batch.template_indices.len() as u64);
        fnv1a_u64(&mut hash, batch.instances.len() as u64);
        // Per-instance placement + spin is caster geometry: a water
        // wheel advancing `rot_uv_frame` without it would leave the
        // shadow map frozen mid-turn.
        for inst in &batch.instances {
            for v in inst.pos_scale {
                fnv1a_u32(&mut hash, v.to_bits());
            }
            for v in inst.rot_uv_frame {
                fnv1a_u32(&mut hash, v.to_bits());
            }
            fnv1a_u32(&mut hash, inst.mesh_kind);
            fnv1a_u32(&mut hash, inst.subworld_id);
        }
    }
    hash
}

pub(super) fn subworld_casters_dirty(bank: &SubWorldRenderBank) -> bool {
    let view_dim = bank.view_dim();
    bank.entries().any(|entry| {
        entry.dirty
            && entry.alpha >= 0.999
            && !is_cloud_subworld_id(entry.id)
            && match entry.owner {
                SubworldOwner::Network { dim_id, .. } => Some(dim_id),
                SubworldOwner::Local => view_dim,
            } == view_dim
    }) || bank
        .batches()
        .any(|batch| batch.geometry_dirty || batch.instances_dirty)
}

impl ShadowGpu {
    pub(in crate::renderer) fn new(
        ctx: &GpuDevice,
        composite: &CompositeGpu,
        frame_layout: &wgpu::BindGroupLayout,
        target_format: wgpu::TextureFormat,
        config: CascadeConfig,
    ) -> Self {
        let device = &ctx.device;
        // Shared with `CompositeGpu`: pack `gbuffers_*` sub-world
        // pipelines build against the same layout object, so their
        // group-3 bindings accept `receiver_bg` directly.
        let shadow_layout = &composite.shadow_receiver_layout;
        let caster_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shadow-caster-layout"),
            entries: &[uniform_entry(0)],
        });
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("shadow-depth-array"),
            size: wgpu::Extent3d {
                width: config.map_resolution,
                height: config.map_resolution,
                depth_or_array_layers: config.cascade_count,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let array_view = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let layer_views = (0..config.cascade_count)
            .map(|layer| {
                texture.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    base_array_layer: layer,
                    array_layer_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        let sampler = device.create_sampler(&shadow_compare_sampler());
        let make_uniform = |label| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                // `ShadowUniforms` plus the camera-relative `shadow_rel`
                // tail the terrain receivers and casters sample through.
                size: std::mem::size_of::<ShadowUniforms>() as u64 + SHADOW_REL_TAIL_BYTES,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let receiver_uniform = make_uniform("shadow-receiver-uniform");
        let receiver_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shadow-receiver"),
            layout: shadow_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: receiver_uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&array_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        let mut caster_uniforms = Vec::new();
        let mut caster_bgs = Vec::new();
        for _ in 0..config.cascade_count {
            let buffer = make_uniform("shadow-caster-uniform");
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("shadow-caster"),
                layout: &caster_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                }],
            });
            caster_uniforms.push(buffer);
            caster_bgs.push(bg);
        }
        let draw_capacity = 64;
        let draw_ubo = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("shadow-draw-pool"),
            size: draw_capacity as u64 * u64::from(DRAW_UNIFORM_STRIDE),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let draw_bg = Self::draw_bind_group(device, &composite.draw_layout, &draw_ubo);
        let caster_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("shadow-depth-pipeline-layout"),
                bind_group_layouts: &[
                    Some(&caster_layout),
                    Some(frame_layout),
                    Some(&composite.draw_layout),
                ],
                immediate_size: 0,
            });
        // Region-arena casters bind their own group 1 (frame + section
        // uniforms + the 8-byte quad lane), so both region depth pipelines
        // need the arena's group-0 layout in place of the per-section one.
        let caster_region_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("shadow-region-depth-pipeline-layout"),
                bind_group_layouts: &[
                    Some(&caster_layout),
                    Some(&composite.region_layout),
                    Some(&composite.draw_layout),
                ],
                immediate_size: 0,
            });
        let caster_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shadow-caster-module"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(compact_caster_wgsl(false))),
        });
        let caster_region_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shadow-caster-region-module"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(compact_caster_wgsl(true))),
        });
        let pipeline_cache = ctx.pipeline_cache();
        let depth_pipeline =
            |label,
             module: &wgpu::ShaderModule,
             entry,
             buffers: &[Option<wgpu::VertexBufferLayout<'_>>]| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(&caster_pipeline_layout),
                    vertex: wgpu::VertexState {
                        module,
                        entry_point: Some(entry),
                        compilation_options: Default::default(),
                        buffers,
                    },
                    primitive: wgpu::PrimitiveState {
                        // Back-face rasterization for casters: front
                        // faces cull in hardware so the depth map holds
                        // rear-surface depth — cheaper and less acne.
                        cull_mode: Some(wgpu::Face::Front),
                        ..Default::default()
                    },
                    depth_stencil: Some(wgpu::DepthStencilState {
                        bias: wgpu::DepthBiasState {
                            constant: 1,
                            slope_scale: 1.5,
                            clamp: 0.0,
                        },
                        ..depth_state(true)
                    }),
                    multisample: Default::default(),
                    fragment: None,
                    multiview_mask: None,
                    cache: pipeline_cache,
                })
            };
        let terrain_depth = depth_pipeline(
            "shadow-packed-terrain",
            &caster_module,
            "vs_terrain",
            &[Some(TERRAIN_VERTEX_LAYOUT)],
        );
        let terrain_region_depth = depth_pipeline(
            "shadow-region-terrain",
            &caster_region_module,
            "vs_terrain",
            &[Some(TERRAIN_VERTEX_LAYOUT)],
        );
        // The 8-byte lane casts through the same region depth shader with
        // its `vs_terrain` entry rewritten to pull records, so it needs no
        // vertex buffer at all and cannot miss an occluder.
        let caster_quad8b_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shadow-caster-region-quad8b-module"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(quad8b_caster_wgsl(&compact_caster_wgsl(
                true,
            )))),
        });
        let quad8b_depth = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shadow-region-terrain-quad8b"),
            layout: Some(&caster_region_layout),
            vertex: wgpu::VertexState {
                module: &caster_quad8b_module,
                entry_point: Some("vs_terrain"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                cull_mode: Some(wgpu::Face::Front),
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                bias: wgpu::DepthBiasState {
                    constant: 1,
                    slope_scale: 1.5,
                    clamp: 0.0,
                },
                ..depth_state(true)
            }),
            multisample: Default::default(),
            fragment: None,
            multiview_mask: None,
            cache: pipeline_cache,
        });
        let lit_depth = depth_pipeline(
            "shadow-lit",
            &caster_module,
            "vs_lit",
            &[Some(LIT_VERTEX_LAYOUT)],
        );
        let instanced_depth = depth_pipeline(
            "shadow-instanced",
            &caster_module,
            "vs_inst",
            &[Some(LIT_VERTEX_LAYOUT), Some(PART_INSTANCE_LAYOUT)],
        );

        let terrain_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("shadowed-composite-terrain"),
            bind_group_layouts: &[
                Some(frame_layout),
                Some(&composite.draw_layout),
                Some(&composite.env_layout),
                Some(shadow_layout),
            ],
            immediate_size: 0,
        });
        // Region receivers bind the arena's group 0, so both region colour
        // pipelines take the arena layout ahead of the shared draw/env and
        // cascade groups.
        let region_terrain_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("shadowed-composite-terrain-region"),
                bind_group_layouts: &[
                    Some(&composite.region_layout),
                    Some(&composite.draw_layout),
                    Some(&composite.env_layout),
                    Some(shadow_layout),
                ],
                immediate_size: 0,
            });
        // Same four bind-group set `CompositeGpu::pack_lit_layout`
        // declares — reuse the shared object so pack sub-world
        // pipelines and the built-in shadow receivers are layout-equal.
        let lit_layout = &composite.pack_lit_layout;
        let terrain_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shadowed-terrain"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(composed_shadow_wgsl(
                &compact_terrain_wgsl(&terrain_wgsl(ctx.report.shader_f16), None),
                true,
            ))),
        });
        let terrain_region_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shadowed-terrain-region"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(composed_shadow_wgsl(
                &region_opaque_wgsl(&compact_terrain_wgsl(
                    &terrain_wgsl(ctx.report.shader_f16),
                    Some("terrain_vs"),
                )),
                true,
            ))),
        });
        let lit_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shadowed-lit"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(composed_shadow_wgsl(
                lit_wgsl(ctx.report.shader_f16).as_ref(),
                false,
            ))),
        });
        let color_pipeline = |label, layout, module, vs, fs, buffers, blend, write, cull| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers,
                },
                primitive: wgpu::PrimitiveState {
                    cull_mode: cull,
                    ..Default::default()
                },
                depth_stencil: Some(depth_state(write)),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target_format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: pipeline_cache,
            })
        };
        let terrain_color = color_pipeline(
            "shadowed-terrain-color",
            &terrain_layout,
            &terrain_module,
            "terrain_vs",
            "terrain_fs",
            &[Some(TERRAIN_VERTEX_LAYOUT)],
            None,
            true,
            Some(wgpu::Face::Back),
        );
        let terrain_region_color = color_pipeline(
            "shadowed-terrain-region-color",
            &region_terrain_layout,
            &terrain_region_module,
            "terrain_vs",
            "terrain_fs",
            &[Some(TERRAIN_VERTEX_LAYOUT)],
            None,
            true,
            Some(wgpu::Face::Back),
        );
        let quad8b_region_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shadowed-terrain-region-quad8b"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(composed_shadow_wgsl(
                &quad8b_region_wgsl(
                    &region_opaque_wgsl(&compact_terrain_wgsl(
                        &terrain_wgsl(ctx.report.shader_f16),
                        Some("terrain_vs"),
                    )),
                    "terrain_vs",
                ),
                true,
            ))),
        });
        let quad8b_color = color_pipeline(
            "shadowed-terrain-region-quad8b",
            &region_terrain_layout,
            &quad8b_region_module,
            "terrain_vs",
            "terrain_fs",
            &[],
            None,
            true,
            Some(wgpu::Face::Back),
        );
        let lit_color = color_pipeline(
            "shadowed-lit-color",
            lit_layout,
            &lit_module,
            "lit_vs",
            "lit_fs",
            &[Some(LIT_VERTEX_LAYOUT)],
            None,
            true,
            None,
        );
        let lit_alpha_color = color_pipeline(
            "shadowed-lit-alpha",
            lit_layout,
            &lit_module,
            "lit_vs",
            "lit_fs",
            &[Some(LIT_VERTEX_LAYOUT)],
            Some(ALPHA_BLEND),
            false,
            None,
        );
        let instanced_color = color_pipeline(
            "shadowed-instanced-color",
            lit_layout,
            &lit_module,
            "inst_vs",
            "lit_fs",
            &[Some(LIT_VERTEX_LAYOUT), Some(PART_INSTANCE_LAYOUT)],
            None,
            true,
            None,
        );
        let billboard_color = composite.billboard.as_ref().map(|_| {
            color_pipeline(
                "shadowed-billboard",
                lit_layout,
                &lit_module,
                "billboard_vs",
                "lit_fs",
                &[Some(PARTICLE_QUAD_LAYOUT), Some(PARTICLE_INSTANCE_LAYOUT)],
                Some(ALPHA_BLEND),
                false,
                None,
            )
        });
        Self {
            config,
            caster_layout,
            array_view,
            compare_sampler: sampler,
            _texture: texture,
            layer_views,
            receiver_uniform,
            receiver_bg,
            caster_uniforms,
            caster_bgs,
            draw_ubo,
            draw_bg,
            draw_capacity,
            terrain_depth,
            terrain_region_depth,
            quad8b_depth,
            lit_depth,
            instanced_depth,
            terrain_color,
            terrain_region_color,
            quad8b_color,
            lit_color,
            lit_alpha_color,
            instanced_color,
            billboard_color,
            pipeline_cache: pipeline_cache.cloned(),
            draw_pool_epoch: 0,
            cascade_bundles: [None, None, None],
            caster_scratch: CasterScratch::default(),
            cutout: None,
            stained: None,
        }
    }

    /// `MEGU_SHADOW_CUTOUT_DEPTH_WGSL` caster state, built on first use —
    /// sections with no `Layer::Cutout` quads never pay for it. Rebuilt
    /// automatically when the block atlas (its bind-group resources) is
    /// replaced.
    pub(in crate::renderer) fn ensure_cutout(
        &mut self,
        device: &wgpu::Device,
        frame_layout: &wgpu::BindGroupLayout,
        draw_layout: &wgpu::BindGroupLayout,
        atlas: &AtlasGpu,
        atlas_epoch: u64,
    ) -> &CutoutGpu {
        if self
            .cutout
            .as_ref()
            .is_some_and(|c| c.atlas_epoch != atlas_epoch)
        {
            self.cutout = None;
        }
        if self.cutout.is_none() {
            // `@group(3)`: `{atlas_tex, atlas_sampler, atlas_rects,
            // atlas_states}` — the fragment alpha-tests the sprite each
            // `state_id` maps to through the states table.
            let atlas_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("cutout-atlas-layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 3,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                ],
            });
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("cutout-atlas"),
                layout: &atlas_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&atlas.view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&atlas.sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: atlas.rects.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: atlas.state_sprites.as_entire_binding(),
                    },
                ],
            });
            // Groups: 0 = caster shadow uniform, 1 = the section's
            // `frame_layout` bind group (`ShadowSection.origin`), 2 =
            // unused draw pool slot, 3 = atlas resources.
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("cutout-caster-layout"),
                bind_group_layouts: &[
                    Some(&self.caster_layout),
                    Some(frame_layout),
                    Some(draw_layout),
                    Some(&atlas_layout),
                ],
                immediate_size: 0,
            });
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("shadow-cutout-depth"),
                source: wgpu::ShaderSource::Wgsl(Cow::Owned(cutout_camrel_wgsl(
                    &compact_terrain_wgsl(MEGU_SHADOW_CUTOUT_DEPTH_WGSL, None),
                ))),
            });
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("shadow-cutout-depth"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_cutout"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[Some(TERRAIN_VERTEX_LAYOUT)],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: Some(wgpu::Face::Front),
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState {
                        constant: 1,
                        slope_scale: 1.5,
                        clamp: 0.0,
                    },
                }),
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs_cutout"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[],
                }),
                multiview_mask: None,
                cache: self.pipeline_cache.as_ref(),
            });
            self.cutout = Some(CutoutGpu {
                pipeline,
                bind_group,
                atlas_epoch,
            });
        }
        self.cutout.as_ref().expect("cutout ensured")
    }

    /// Lazy `MEGU_STAINED_GLASS_SHADOW_COLOR_WGSL` caster state — the
    /// RGBA shadow-color pass exists only while live stained casters
    /// exist, keeping the zero-glass case at zero cost.
    fn ensure_stained(&mut self, device: &wgpu::Device) -> &mut StainedGpu {
        if self.stained.is_none() {
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("stained-caster-layout"),
                bind_group_layouts: &[Some(&self.caster_layout)],
                immediate_size: 0,
            });
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("stained-shadow-color"),
                source: wgpu::ShaderSource::Wgsl(MEGU_STAINED_GLASS_SHADOW_COLOR_WGSL.into()),
            });
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("stained-shadow-color"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_stained"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[Some(STAINED_CASTER_LAYOUT)],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState {
                        constant: 2,
                        slope_scale: 1.5,
                        clamp: 0.0,
                    },
                }),
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs_stained"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        // Multiplicative transmission: dst *= src.
                        blend: Some(wgpu::BlendState {
                            color: wgpu::BlendComponent {
                                src_factor: wgpu::BlendFactor::Zero,
                                dst_factor: wgpu::BlendFactor::Src,
                                operation: wgpu::BlendOperation::Add,
                            },
                            alpha: wgpu::BlendComponent {
                                src_factor: wgpu::BlendFactor::One,
                                dst_factor: wgpu::BlendFactor::Zero,
                                operation: wgpu::BlendOperation::Add,
                            },
                        }),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: self.pipeline_cache.as_ref(),
            });
            let color_view = (0..self.config.cascade_count)
                .map(|_| {
                    let tex = device.create_texture(&wgpu::TextureDescriptor {
                        label: Some("stained-shadow-color"),
                        size: wgpu::Extent3d {
                            width: self.config.map_resolution,
                            height: self.config.map_resolution,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                            | wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                    });
                    tex.create_view(&wgpu::TextureViewDescriptor::default())
                })
                .collect();
            let vertices = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("stained-casters"),
                size: (16 * std::mem::size_of::<StainedCasterVertex>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.stained = Some(StainedGpu {
                pipeline,
                color_view,
                vertices,
                vertex_count: 0,
            });
        }
        self.stained.as_mut().expect("stained ensured")
    }

    /// Replace the staged stained-glass caster buffer (non-indexed
    /// world-space triangles — the caller triangulates quads).
    pub(in crate::renderer) fn write_stained_casters(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        casters: &[StainedCasterVertex],
    ) {
        let stained = self.ensure_stained(device);
        if casters.is_empty() {
            stained.vertex_count = 0;
            return;
        }
        if (stained.vertex_count as usize) < casters.len() {
            stained.vertices = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("stained-casters"),
                size: ((casters.len().next_power_of_two().max(16))
                    * std::mem::size_of::<StainedCasterVertex>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        queue.write_buffer(&stained.vertices, 0, bytemuck::cast_slice(casters));
        stained.vertex_count = casters.len() as u32;
    }

    fn draw_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        buffer: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shadow-draw-bind-group"),
            layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer,
                    offset: 0,
                    size: wgpu::BufferSize::new(u64::from(DRAW_UNIFORM_STRIDE)),
                }),
            }],
        })
    }

    pub(in crate::renderer) fn ensure_draw_capacity(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        needed: usize,
    ) {
        if needed <= self.draw_capacity {
            return;
        }
        self.draw_capacity = needed.next_power_of_two();
        self.draw_ubo = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("shadow-draw-pool"),
            size: self.draw_capacity as u64 * u64::from(DRAW_UNIFORM_STRIDE),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.draw_bg = Self::draw_bind_group(device, layout, &self.draw_ubo);
        self.draw_pool_epoch += 1;
        // The recorded dynamic offsets address the old pool — every
        // cached cascade bundle must re-record against `draw_bg`.
        self.cascade_bundles = [None, None, None];
    }
}
