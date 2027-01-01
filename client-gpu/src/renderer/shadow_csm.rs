// SPDX-License-Identifier: LGPL-3.0-or-later
//! Cascaded shadow maps: stable cascades, indirect draw records, and the
//! per-caster uniform packing the caster passes consume.

use super::*;

pub(super) fn pack_shadow_uniforms(value: &ShadowUniforms) -> [[f32; 4]; 27] {
    // The four matrices come first, followed by the WGSL vec4 fields.
    // Keep the packed representation on the stack for every UBO write.
    const { assert!(std::mem::size_of::<ShadowUniforms>() == 27 * 16) };
    let mut packed = [[0.0; 4]; 27];
    packed[..12].copy_from_slice(value.light_view_proj.as_flattened());
    packed[12..16].copy_from_slice(&value.camera_view_proj);
    packed[16..].copy_from_slice(&[
        value.cascade_splits,
        value.sun_direction,
        value.sun_color,
        value.moon_color,
        value.camera_position,
        value.camera_forward,
        value.camera_right,
        value.camera_up,
        value.shadow_params,
        value.render_params,
        value.celestial_params,
    ]);
    packed
}

/// Write the packed lighting-feature bits into the `camera_forward.w`
/// lane. Every built-in WGSL pass reads only `.xyz` of `camera_forward`
/// (verified across `builtin_shadow_wgsl.rs`), so the lane carries the
/// Settings -> Video toggles to `MEGU_TERRAIN_LIT_WGSL` with zero
/// uniform-layout or binding changes; `0.0` is the vanilla receiver.
pub(super) fn apply_lighting_feature_flags(
    uniforms: &mut ShadowUniforms,
    comfort_exposure: bool,
    indirect_light_bounce: bool,
) {
    uniforms.camera_forward[3] =
        pack_lighting_feature_flags(comfort_exposure, indirect_light_bounce);
}

/// Minimal `ShadowUniforms` for the water pass when no shadow preset is
/// active: camera transform plus the celestial fields
/// `MEGU_WATER_SURFACE_WGSL` actually reads (`sun_direction`,
/// `render_params` quality/day-phase, `sun_color`, `moon_color`,
/// `celestial_params`). Derived from the live server clock so water
/// still tracks day/night with shadows off.
pub(super) fn water_fallback_uniforms(
    view_proj: Mat4,
    camera_position: [f32; 3],
    world_time_ticks: u64,
) -> ShadowUniforms {
    let sun = compute_sun_direction(world_time_ticks);
    let day_phase = (world_time_ticks % 24_000) as f32 / 24_000.0;
    let identity = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    ShadowUniforms {
        light_view_proj: [identity, identity, identity],
        camera_view_proj: view_proj,
        cascade_splits: [0.0; 4],
        sun_direction: [sun[0], sun[1], sun[2], 0.0],
        sun_color: [1.0, 0.98, 0.92, 1.0],
        moon_color: [0.55, 0.62, 0.78, 0.35],
        camera_position: [
            camera_position[0],
            camera_position[1],
            camera_position[2],
            1.0,
        ],
        camera_forward: [0.0, 0.0, 1.0, 0.0],
        camera_right: [1.0, 0.0, 0.0, 0.0],
        camera_up: [0.0, 1.0, 0.0, 0.0],
        shadow_params: [0.0; 4],
        // quality tier + day phase (+fog/exposure unused by water).
        render_params: [1.0, day_phase, 0.0, 1.0],
        celestial_params: [0.0; 4],
    }
}

pub(super) fn v3_cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

pub(super) fn v3_norm(a: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let sq = v3_dot(a, a);
    if sq.is_finite() && sq > 1.0e-12 {
        v3_scale(a, sq.sqrt().recip())
    } else {
        fallback
    }
}

/// World-space volume one shadow cascade covers: a texel-snapped
/// light-space ortho box expressed back in world axes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CascadeOrtho {
    /// World-space center of the ortho box (texel-snapped light center).
    pub center: [f32; 3],
    /// Half extent along `light_right`/`light_up` (shared radius).
    pub radius: f32,
    /// Half extent along the sun axis.
    pub depth_radius: f32,
    /// Light basis `(light_right, light_up, sun)`.
    pub axes: [[f32; 3]; 3],
}

/// Conservative world-space AABB of one cascade's ortho volume — used to
/// cull caster regions/sections that cannot touch the cascade.
pub fn cascade_world_aabb(ortho: &CascadeOrtho) -> ([f32; 3], [f32; 3]) {
    let [right, up, sun] = ortho.axes;
    let mut min = ortho.center;
    let mut max = ortho.center;
    for i in 0..3 {
        let half =
            ortho.radius * (right[i].abs() + up[i].abs()) + ortho.depth_radius * sun[i].abs();
        min[i] -= half;
        max[i] += half;
    }
    (min, max)
}

/// `true` when the world AABB `[min, max]` intersects the cascade's
/// conservative world AABB — the per-cascade caster cull test.
pub fn aabb_in_cascade(min: [f32; 3], max: [f32; 3], ortho: &CascadeOrtho) -> bool {
    let (cmin, cmax) = cascade_world_aabb(ortho);
    min[0] <= cmax[0]
        && max[0] >= cmin[0]
        && min[1] <= cmax[1]
        && max[1] >= cmin[1]
        && min[2] <= cmax[2]
        && max[2] >= cmin[2]
}

/// [`ShadowUniforms`] plus the per-cascade light-space ortho volumes the
/// matrices were built from — the culler needs the volumes, the depth
/// passes need the matrices.
#[derive(Clone, Copy)]
pub(super) struct StableShadow {
    pub(super) uniforms: ShadowUniforms,
    pub(super) orthos: [CascadeOrtho; 3],
}

/// Rotation-invariant shadow uniforms: identical to
/// `build_shadow_uniforms_celestial` except each cascade's light ortho
/// centers on a bounding sphere around the camera *position* covering
/// every point the frustum can see within the split distance — yaw and
/// pitch cannot move it, so a pure look rotation never changes the
/// rendered depth map (no shimmer, full cache reuse).
pub(super) fn build_stable_shadow_uniforms(
    camera: &Camera,
    aspect: f32,
    config: CascadeConfig,
    world_time_ticks: u64,
    moon_phase: u8,
    shadow_far: f32,
) -> StableShadow {
    let shadow_camera = ShadowCamera {
        position: camera.position,
        forward: camera.forward_vector(),
        up: [0.0, 1.0, 0.0],
        fov_y_radians: camera.fov_deg.to_radians(),
        aspect_ratio: aspect,
        near: camera.near,
        far: camera.far,
    };
    let mut uniforms = build_shadow_uniforms_celestial(
        shadow_camera,
        config,
        world_time_ticks,
        moon_phase,
        EclipseMode::None,
    );
    // `sun_color.w` is unused by the built-in lighting shaders; carry the
    // Vanilla moon texture phase there for the sky dome's terminator.
    uniforms.sun_color[3] = f32::from(moon_phase % 8);
    let position = if camera.position.iter().all(|v| v.is_finite()) {
        camera.position
    } else {
        [0.0; 3]
    };
    let near = if camera.near.is_finite() {
        camera.near.max(0.01)
    } else {
        0.1
    };
    let camera_far = if camera.far.is_finite() {
        camera.far.max(near + 1.0)
    } else {
        192.0
    };
    // Shadow splits only need to cover the fogged view: the ×4 depth far
    // plane exists to keep the depth buffer from clipping the fog skirt,
    // not to light it. Deriving cascades from `camera.far` inflates the
    // near cascade until per-cascade AABB culling can never fire — cap the
    // split range at the live fog end instead.
    let far = if shadow_far.is_finite() && shadow_far > near {
        shadow_far.min(camera_far)
    } else {
        camera_far
    };
    let fov = if camera.fov_deg.is_finite() {
        camera
            .fov_deg
            .to_radians()
            .clamp(0.1, std::f32::consts::PI - 0.1)
    } else {
        std::f32::consts::PI / 3.0
    };
    let aspect = if aspect.is_finite() {
        aspect.clamp(0.25, 8.0)
    } else {
        16.0 / 9.0
    };
    let tan_half_fov = (fov * 0.5).tan();
    let sun = compute_sun_direction(world_time_ticks);
    // Sun by day, real moon at `-sun` by night — identical caster rule to
    // `build_shadow_uniforms_celestial` and `MEGU_SHADOW_SAMPLING_WGSL`'s
    // `shadow_caster_direction`, so light space stays overhead through the
    // whole day cycle instead of pointing into the earth after sunset.
    let caster = if sun[1] >= 0.0 {
        sun
    } else {
        v3_scale(sun, -1.0)
    };
    let light_right = v3_norm(v3_cross([0.0, 0.0, 1.0], caster), [1.0, 0.0, 0.0]);
    let light_up = v3_cross(caster, light_right);
    let count = config.cascade_count.min(3);
    let splits = compute_cascade_splits(near, far, count, 0.65);
    let mut orthos = [CascadeOrtho {
        center: [0.0; 3],
        radius: 0.0,
        depth_radius: 0.0,
        axes: [light_right, light_up, caster],
    }; 3];
    for (index, &end) in splits.iter().enumerate() {
        // Bounding sphere centered on the camera covering the whole
        // frustum slice out to `end` — the far-face corner is the
        // farthest reachable point and carries no forward-axis term,
        // so the volume is identical under any camera rotation.
        let h = tan_half_fov * end;
        let w = h * aspect;
        let reach = (end * end + w * w + h * h).sqrt();
        // Stable extent quantized to a sixteenth of a world block.
        let radius = (reach * 16.0).ceil().max(16.0) / 16.0;
        let texel = 2.0 * radius / config.map_resolution.max(1) as f32;
        let snap = |coordinate: f32| (coordinate / texel).round() * texel;
        let cx = snap(v3_dot(position, light_right));
        let cy = snap(v3_dot(position, light_up));
        let cz = snap(v3_dot(position, caster));
        let depth_radius = radius * 4.0;
        let inverse_depth = 1.0 / (2.0 * depth_radius);
        uniforms.light_view_proj[index] = [
            [
                light_right[0] / radius,
                light_up[0] / radius,
                -caster[0] * inverse_depth,
                0.0,
            ],
            [
                light_right[1] / radius,
                light_up[1] / radius,
                -caster[1] * inverse_depth,
                0.0,
            ],
            [
                light_right[2] / radius,
                light_up[2] / radius,
                -caster[2] * inverse_depth,
                0.0,
            ],
            [
                -cx / radius,
                -cy / radius,
                (depth_radius + cz) * inverse_depth,
                1.0,
            ],
        ];
        orthos[index] = CascadeOrtho {
            center: v3_add(
                v3_add(v3_scale(light_right, cx), v3_scale(light_up, cy)),
                v3_scale(caster, cz),
            ),
            radius,
            depth_radius,
            axes: [light_right, light_up, caster],
        };
    }
    // The receiver picks its cascade by view depth against
    // `cascade_splits`, so the uniform must carry the same split distances
    // the ortho volumes were built from — `build_shadow_uniforms_celestial`
    // derived its copy from the ×4 depth far plane, which no longer bounds
    // the cascade range.
    for (index, &end) in splits.iter().enumerate() {
        uniforms.cascade_splits[index] = end;
    }
    for slot in uniforms.cascade_splits.iter_mut().skip(splits.len()) {
        *slot = far;
    }
    StableShadow { uniforms, orthos }
}

/// Grow-only GPU-driven indirect opaque buffers (audit
/// `GPU-INDIRECT-AND-OPT-WIRE`): `SectionGpuRecord` inputs plus the
/// GPU-written `IndirectArgs` the render pass consumes — reallocated
/// only when residency outgrows capacity, so steady-state frames cost
/// zero `create_buffer` calls.
pub(super) struct GpuIndirectBuffers {
    /// `SectionGpuRecord` array the cull pass reads.
    pub(super) sections: wgpu::Buffer,
    /// `IndirectArgs` array the cull pass writes and the opaque pass
    /// draws from (`STORAGE` for the shader, `INDIRECT` for the draw).
    pub(super) args: wgpu::Buffer,
    /// `CullStats` atomics, zeroed before each dispatch.
    pub(super) stats: wgpu::Buffer,
    /// Per-section kept bucket masks (reserved for masked draws).
    pub(super) masks: wgpu::Buffer,
    /// `CullUniforms` for the frame's cull dispatch.
    pub(super) uniforms: wgpu::Buffer,
    /// Section-record capacity every buffer was sized for.
    pub(super) capacity: usize,
    /// Record coords in args order — the test/debug readback mapping.
    pub(super) record_coords: Vec<SectionCoord>,
    /// CPU shadow of `sections` — the baseline the next frame's record
    /// pack diffs against, so steady frames upload zero bytes and a
    /// changed residency uploads only the coalesced dirty spans.
    pub(super) record_shadow: Vec<SectionGpuRecord>,
    /// Cached pack key & runs so steady frames skip region sorting, per-region
    /// slot Vec allocs, repacking, and shadow diffing completely.
    pub(super) packed_world_revision: u64,
    pub(super) packed_camera_section: [i32; 3],
    pub(super) packed_morton: bool,
    pub(super) cached_runs: Vec<GpuIndirectRun>,
    pub(super) cached_count: u32,
}

/// One region's contiguous run inside the frame's indirect args buffer.
#[derive(Clone, Copy)]
pub(super) struct GpuIndirectRun {
    /// `region_arenas` key — picks the vertex buffer and bind group.
    pub(super) origin: [i32; 3],
    /// First arg slot of the run.
    pub(super) first: u32,
    /// Consecutive args in the run.
    pub(super) count: u32,
}

/// One region's indirect-pack step (AUDIT-2 H6): collect the
/// draw-resident slots — staged `pending_writes` excluded — into
/// `slot_scratch` (cleared in place, capacity retained across regions
/// and frames), sort them deterministically, and append their
/// `SectionGpuRecord`s + coords to `records`/`record_coords`. Returns
/// the region's contiguous [`GpuIndirectRun`], or `None` when no slot is
/// draw-ready. The `(key, coord)` total-order keys make the unstable
/// sort bit-identical to the previous stable sort: `slot_scratch`
/// arrives BTreeMap-ordered by `SectionCoord`, so equal sort keys were
/// already coord-ordered.
#[allow(clippy::too_many_arguments)]
pub(super) fn pack_region_indirect_records(
    origin: [i32; 3],
    arena_slots: &BTreeMap<SectionCoord, ArenaSlot>,
    pending_writes: &BTreeMap<SectionCoord, (u64, Vec<u8>)>,
    camera_position: [f32; 3],
    morton_order_enabled: bool,
    slot_scratch: &mut Vec<(SectionCoord, ArenaSlot)>,
    record_coords: &mut Vec<SectionCoord>,
    records: &mut Vec<SectionGpuRecord>,
) -> Option<GpuIndirectRun> {
    slot_scratch.clear();
    slot_scratch.extend(
        arena_slots
            .iter()
            .filter(|(coord, _)| !pending_writes.contains_key(*coord))
            .map(|(&coord, &slot)| (coord, slot)),
    );
    if slot_scratch.is_empty() {
        return None;
    }
    if morton_order_enabled {
        slot_scratch.sort_unstable_by_key(|&(coord, _)| {
            (opaque_section_sort_key(coord, camera_position), coord)
        });
    } else {
        // Deterministic Morton order avoids spurious HashMap-order
        // diffs when `morton_order_enabled` is off.
        slot_scratch.sort_unstable_by_key(|&(coord, _)| (section_morton_key(coord), coord));
    }
    let edge = EDGE as f32;
    let first = records.len() as u32;
    for &(coord, slot) in slot_scratch.iter() {
        let min = [
            coord.0 as f32 * edge,
            coord.1 as f32 * edge,
            coord.2 as f32 * edge,
        ];
        let base_index = slot.vertex_offset / 4 * 6;
        let mut emitted_bucket = false;
        for (bucket, &(bucket_first, bucket_count)) in slot.bucket_ranges.iter().enumerate() {
            if bucket_count == 0 {
                continue;
            }
            emitted_bucket = true;
            record_coords.push(coord);
            records.push(SectionGpuRecord {
                aabb_min: [min[0], min[1], min[2], 0.0],
                aabb_max: [min[0] + edge, min[1] + edge, min[2] + edge, 0.0],
                index_count: bucket_count,
                first_index: base_index + bucket_first,
                base_vertex: 0,
                first_instance: 0,
                _pad: [1u32 << bucket, 0, 0, 0],
            });
        }
        if !emitted_bucket && slot.vertex_count > 0 {
            record_coords.push(coord);
            records.push(SectionGpuRecord {
                aabb_min: [min[0], min[1], min[2], 0.0],
                aabb_max: [min[0] + edge, min[1] + edge, min[2] + edge, 0.0],
                index_count: slot.vertex_count / 4 * 6,
                first_index: base_index,
                base_vertex: 0,
                first_instance: 0,
                _pad: [0; 4],
            });
        }
    }
    if records.len() as u32 == first {
        return None;
    }
    Some(GpuIndirectRun {
        origin,
        first,
        count: records.len() as u32 - first,
    })
}

/// Differential `SectionGpuRecord` upload: bitwise-diff `records`
/// against `shadow` (the bytes already in `buffer`) and `write_buffer`
/// only the dirty indices, coalescing adjacent ones into one minimal
/// contiguous span per call. A grown `records` dirties its tail (an
/// empty shadow — fresh or just-reallocated buffer — collapses to a
/// single full-slice write); a shrunk one needs no tail write because
/// the shader reads only `count` records. Returns `(write_buffer calls,
/// bytes uploaded)` — `(0, 0)` on a steady frame — and resyncs `shadow`
/// to `records` either way.
pub(super) fn write_indirect_record_diff(
    queue: &wgpu::Queue,
    buffer: &wgpu::Buffer,
    shadow: &mut Vec<SectionGpuRecord>,
    records: &[SectionGpuRecord],
) -> (u64, u64) {
    let stride = std::mem::size_of::<SectionGpuRecord>() as u64;
    let mut calls = 0u64;
    let mut bytes = 0u64;
    let mut span_start: Option<usize> = None;
    for (i, record) in records.iter().enumerate() {
        let dirty = shadow
            .get(i)
            .is_none_or(|s| bytemuck::bytes_of(s) != bytemuck::bytes_of(record));
        if dirty {
            if span_start.is_none() {
                span_start = Some(i);
            }
        } else if let Some(start) = span_start.take() {
            let data = bytemuck::cast_slice(&records[start..i]);
            queue.write_buffer(buffer, start as u64 * stride, data);
            calls += 1;
            bytes += data.len() as u64;
        }
    }
    if let Some(start) = span_start {
        let data = bytemuck::cast_slice(&records[start..]);
        queue.write_buffer(buffer, start as u64 * stride, data);
        calls += 1;
        bytes += data.len() as u64;
    }
    shadow.clear();
    shadow.extend_from_slice(records);
    (calls, bytes)
}

/// Inputs that decide whether a recorded per-cascade shadow `RenderBundle`
/// still applies: the caster residency/scene/subworld revisions, the
/// shadow draw-pool epoch (buffer replacement invalidates recorded
/// offsets), and a digest of the snapped ortho parameters the recorded
/// cull set depends on.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct CascadeBundleKey {
    pub(super) layer: u32,
    pub(super) world_rev: u64,
    pub(super) scene_rev: u64,
    pub(super) draw_pool: u64,
    pub(super) casters: u64,
    pub(super) ortho_hash: u64,
}

/// One recorded cascade pass plus the key it was captured under.
pub(super) struct CascadeBundle {
    pub(super) key: CascadeBundleKey,
    pub(super) bundle: wgpu::RenderBundle,
}

/// FNV-1a digest of every field of a [`CascadeOrtho`] — the recorded
/// caster cull set changes exactly when this changes.
pub(super) fn cascade_ortho_hash(ortho: &CascadeOrtho) -> u64 {
    let mut hash = FNV1A_OFFSET;
    for v in ortho.center {
        fnv1a_u32(&mut hash, v.to_bits());
    }
    fnv1a_u32(&mut hash, ortho.radius.to_bits());
    fnv1a_u32(&mut hash, ortho.depth_radius.to_bits());
    for axis in ortho.axes {
        for v in axis {
            fnv1a_u32(&mut hash, v.to_bits());
        }
    }
    hash
}

/// World-space AABB of the 8x4x8-section region rooted at `origin`
/// (region-local section coords × 16 blocks).
pub fn region_world_aabb(origin: [i32; 3]) -> ([f32; 3], [f32; 3]) {
    let min = [
        origin[0] as f32 * EDGE as f32,
        origin[1] as f32 * EDGE as f32,
        origin[2] as f32 * EDGE as f32,
    ];
    let max = [
        min[0] + (REGION_X * EDGE) as f32,
        min[1] + (REGION_Y * EDGE) as f32,
        min[2] + (REGION_Z * EDGE) as f32,
    ];
    (min, max)
}

/// Per-draw light mask stamped into `CompositeDrawUniforms::params2.xy`:
/// bit `i` set ⇔ packed light `i`'s bounding sphere (`position_radius`)
/// intersects `[min, max]` — the GPU-mirror twin of client-port's
/// `compute_region_light_mask`. A zero mask is the shader's check-all
/// fallback, never "cull everything".
pub fn draw_light_mask(min: [f32; 3], max: [f32; 3], lights: &VfxLightsGpu) -> u64 {
    let count = lights.light_count[0].min(64) as usize;
    let mut mask = 0u64;
    for (index, light) in lights.lights.iter().take(count).enumerate() {
        let [px, py, pz, radius] = light.position_radius;
        if !radius.is_finite() || radius < 0.0 {
            continue;
        }
        let mut distance_sq = 0.0f32;
        for (pos, lo, hi) in [
            (px, min[0], max[0]),
            (py, min[1], max[1]),
            (pz, min[2], max[2]),
        ] {
            let delta = pos - pos.clamp(lo.min(hi), lo.max(hi));
            distance_sq += delta * delta;
        }
        if distance_sq.is_finite() && distance_sq <= radius * radius {
            mask |= 1u64 << index;
        }
    }
    mask
}

/// One coord's contribution to `cull_graphs_stamp` — the `+1` length
/// term plus the mixed-coordinate hash. Shared by the full
/// `compute_graphs_stamp` fold and the per-dirty-coord deltas in
/// `update_live_terrain_tracked`, so both accountings agree bit-exactly.
pub(super) fn graph_key_stamp(coord: SectionCoord) -> u64 {
    1u64.wrapping_add(
        (coord.0 as u64)
            .wrapping_mul(0x9e37_79b9)
            .wrapping_add((coord.1 as u64).wrapping_mul(0x85eb_ca6b))
            .wrapping_add((coord.2 as u64).wrapping_mul(0xc2b2_ae35)),
    )
}

/// Record one cascade's caster draws into `pass` (a live `RenderPass` or
/// a `RenderBundleEncoder` — identical streams). Sections and region
/// arenas outside the cascade's texel-snapped light-space AABB are
/// skipped. Returns `(culled, draws_emitted)` — the skipped-caster count
/// for `shadow_regions_culled` plus the `draw_indexed` calls issued for
/// `shadow_caster_draws`. Offsets index the shared shadow draw pool —
/// culled casters keep their slot so the pool layout stays stable.
#[allow(clippy::too_many_arguments)]
pub(super) fn record_shadow_cascade<'a>(
    pass: &mut impl wgpu::util::RenderEncoder<'a>,
    shadow: &'a ShadowGpu,
    frame_bind_group: &'a wgpu::BindGroup,
    ortho: &CascadeOrtho,
    scene: Option<(&'a TerrainBuffers, u32)>,
    section_offsets: &[(SectionCoord, u32)],
    cutout_sections: &[SectionCoord],
    live_sections: &'a CoordMap<SectionCoord, LiveTerrainSection>,
    region_offsets: &[([i32; 3], u32)],
    region_arenas: &'a BTreeMap<[i32; 3], RegionArena>,
    shared_index: &'a wgpu::Buffer,
    entry_offsets: &[u32],
    batch_offsets: &[u32],
    entity_ber: Option<&'a DynamicGeometryRing>,
    entity_offset: Option<u32>,
    subworld_gpu: &'a SubWorldGpuCache,
    layer: u32,
) -> (u64, u64) {
    let mut culled = 0u64;
    let mut emitted = 0u64;
    pass.set_bind_group(0, Some(&shadow.caster_bgs[layer as usize]), &[]);
    pass.set_pipeline(&shadow.terrain_depth);
    if let Some((scene, offset)) = scene {
        pass.set_bind_group(1, Some(frame_bind_group), &[]);
        pass.set_bind_group(2, Some(&shadow.draw_bg), &[offset]);
        pass.set_vertex_buffer(0, Some(scene.opaque_vertices.slice(..)));
        pass.set_index_buffer(scene.opaque_indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..scene.opaque_index_count, 0, 0..1);
        emitted += 1;
    }
    for (coord, offset) in section_offsets {
        let min = [
            coord.0 as f32 * EDGE as f32,
            coord.1 as f32 * EDGE as f32,
            coord.2 as f32 * EDGE as f32,
        ];
        let max = [
            min[0] + EDGE as f32,
            min[1] + EDGE as f32,
            min[2] + EDGE as f32,
        ];
        if !aabb_in_cascade(min, max, ortho) {
            culled += 1;
            continue;
        }
        let section = &live_sections[coord];
        pass.set_bind_group(1, Some(&section.bind_group), &[]);
        pass.set_bind_group(2, Some(&shadow.draw_bg), &[*offset]);
        pass.set_vertex_buffer(0, Some(section.terrain.opaque_vertices.slice(..)));
        pass.set_index_buffer(shared_index.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..section.terrain.opaque_index_count, 0, 0..1);
        emitted += 1;
    }
    // Alpha-tested casters (leaves, panes, bars, flowers) draw a second
    // time through `MEGU_SHADOW_CUTOUT_DEPTH_WGSL` — same packed vertex
    // stream, dedicated index list, atlas-tested fragment discard.
    if !cutout_sections.is_empty() {
        let cutout = shadow.cutout.as_ref().expect("cutout ensured");
        pass.set_pipeline(&cutout.pipeline);
        pass.set_bind_group(0, Some(&shadow.caster_bgs[layer as usize]), &[]);
        pass.set_bind_group(2, Some(&shadow.draw_bg), &[0]);
        pass.set_bind_group(3, Some(&cutout.bind_group), &[]);
        for coord in cutout_sections {
            let min = [
                coord.0 as f32 * EDGE as f32,
                coord.1 as f32 * EDGE as f32,
                coord.2 as f32 * EDGE as f32,
            ];
            let max = [
                min[0] + EDGE as f32,
                min[1] + EDGE as f32,
                min[2] + EDGE as f32,
            ];
            if !aabb_in_cascade(min, max, ortho) {
                culled += 1;
                continue;
            }
            let section = &live_sections[coord];
            pass.set_bind_group(1, Some(&section.bind_group), &[]);
            pass.set_vertex_buffer(0, Some(section.terrain.opaque_vertices.slice(..)));
            pass.set_index_buffer(
                section.terrain.cutout_indices.slice(..),
                wgpu::IndexFormat::Uint32,
            );
            pass.draw_indexed(0..section.terrain.cutout_index_count, 0, 0..1);
            emitted += 1;
        }
    }
    // Arena-resident sections cast through the region depth pipeline:
    // the light needs every bucket, so the arena's committed live ranges
    // draw positionally through the shared index buffer. The arena's
    // 8-byte lane casts through its own vertex-pulled depth pipeline for
    // the same reason — an occluder that moved off the vertex buffer must
    // still reach the light.
    if !region_offsets.is_empty() {
        pass.set_pipeline(&shadow.terrain_region_depth);
        pass.set_index_buffer(shared_index.slice(..), wgpu::IndexFormat::Uint32);
        let mut quad8b_bound = false;
        for (origin, offset) in region_offsets {
            let (min, max) = region_world_aabb(*origin);
            if !aabb_in_cascade(min, max, ortho) {
                culled += 1;
                continue;
            }
            let arena = &region_arenas[origin];
            pass.set_bind_group(1, Some(&arena.bind_group), &[]);
            pass.set_bind_group(2, Some(&shadow.draw_bg), &[*offset]);
            pass.set_vertex_buffer(0, Some(arena.vertex_buffer.slice(..)));
            arena.for_each_live_range(|start, end| {
                pass.draw_indexed(start..end, 0, 0..1);
                emitted += 1;
            });
            arena.for_each_live_quad8b_range(|start, end| {
                if !quad8b_bound {
                    pass.set_pipeline(&shadow.quad8b_depth);
                    quad8b_bound = true;
                }
                pass.draw(start..end, 0..1);
                emitted += 1;
            });
            if quad8b_bound {
                pass.set_pipeline(&shadow.terrain_region_depth);
                quad8b_bound = false;
            }
        }
    }
    pass.set_pipeline(&shadow.lit_depth);
    pass.set_bind_group(1, Some(frame_bind_group), &[]);
    // Same dimension scope as the offset list this zips with: only
    // viewer-dimension casters may enter the main view's shadow map.
    let caster_dim = subworld_gpu.view_dim();
    for (entry, offset) in subworld_gpu
        .entries()
        .filter(|entry| {
            entry.dim == caster_dim
                && entry.index_count > 0
                && entry.alpha >= 0.999
                && !is_cloud_subworld_id(entry.id)
        })
        .zip(entry_offsets)
    {
        pass.set_bind_group(2, Some(&shadow.draw_bg), &[*offset]);
        pass.set_vertex_buffer(0, Some(entry.vertex_buffer().slice(..)));
        pass.set_index_buffer(entry.index_buffer().slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..entry.index_count, 0, 0..1);
        emitted += 1;
    }
    if let (Some(mesh), Some(offset)) = (entity_ber, entity_offset) {
        pass.set_bind_group(2, Some(&shadow.draw_bg), &[offset]);
        pass.set_vertex_buffer(0, Some(mesh.vertices.slice(..)));
        pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..mesh.index_count, 0, 0..1);
    }
    pass.set_pipeline(&shadow.instanced_depth);
    for (batch, offset) in subworld_gpu
        .batches()
        .filter(|batch| {
            batch.dim == caster_dim && batch.index_count > 0 && batch.instance_count > 0
        })
        .zip(batch_offsets)
    {
        pass.set_bind_group(2, Some(&shadow.draw_bg), &[*offset]);
        pass.set_vertex_buffer(0, Some(batch.template_vertex_buffer().slice(..)));
        pass.set_vertex_buffer(1, Some(batch.instance_buffer().slice(..)));
        pass.set_index_buffer(
            batch.template_index_buffer().slice(..),
            wgpu::IndexFormat::Uint32,
        );
        pass.draw_indexed(0..batch.index_count, 0, 0..batch.instance_count);
        emitted += 1;
    }
    (culled, emitted)
}

/// Append one sub-world caster's `model` matrix to the shadow draw pool
/// and return its dynamic offset. Terrain casters never call this: they
/// share the single identity record `encode_shadow_map` seeds at slot 0
/// (`model == mvp == I`, `params == [1.0, 1.0, 0.0, 0.0]` — byte-identical
/// to what the old per-section `push_model` produced).
pub(super) fn push_shadow_model(draws: &mut Vec<CompositeDrawUniforms>, model: Mat4) -> u32 {
    let index = draws.len() as u32;
    draws.push(CompositeDrawUniforms {
        model,
        mvp: model,
        params: [1.0, 1.0, 0.0, 0.0],
        ..Default::default()
    });
    index * DRAW_UNIFORM_STRIDE
}
