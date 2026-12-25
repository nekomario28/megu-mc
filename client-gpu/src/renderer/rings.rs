// SPDX-License-Identifier: LGPL-3.0-or-later
//! Grow-only dynamic geometry and particle-instance rings, the upload
//! side of every per-frame quad and billboard batch.

use super::*;

pub(super) const MAX_DYNAMIC_QUADS: usize = 16_384;

/// UV for each corner of a procedural quad in `set_particle_billboards`.
/// The shader uses a white texel for this sentinel.
pub const UNTEXTURED_PARTICLE_UV: [f32; 2] = [-1.0; 2];

/// One particle's atlas rect in `[u_min, v_min, u_max, v_max]` order, keyed by
/// protocol id, normalized age and the `.mcmeta` clock `anim_tick`. Kinds
/// without a sprite fall back to the untracked sentinel; a renderer with no
/// atlas uploaded keeps the whole sheet.
pub(crate) fn particle_uv_rect(
    atlas: Option<&VanillaParticleTextureAtlas>,
    particle_id: u16,
    normalized_age: f32,
    anim_tick: u64,
) -> [f32; 4] {
    match atlas {
        Some(atlas) => atlas
            .particle_uv(particle_id, normalized_age, anim_tick)
            .unwrap_or([UNTEXTURED_PARTICLE_UV[0]; 4]),
        None => [0.0, 0.0, 1.0, 1.0],
    }
}

/// Grow-only persistent vertex/index buffer pair for per-frame dynamic
/// geometry (entities, block-entity renders, particles). After the
/// warm-up allocation every steady update is a `queue.write_buffer` into
/// the same buffers — zero `create_buffer` calls in steady state.
/// Capacity only ever grows; an empty upload keeps the buffers and just
/// zeroes the draw count so the next non-empty frame still reuses them.
pub(super) struct DynamicGeometryRing {
    pub(super) vertices: wgpu::Buffer,
    pub(super) indices: wgpu::Buffer,
    pub(super) vertex_capacity: usize,
    pub(super) index_capacity: usize,
    /// Index count of the currently staged frame (`0` = nothing drawn).
    pub(super) index_count: u32,
}

pub(super) fn dynamic_geometry_buffers(
    ctx: &GpuDevice,
    vertex_capacity: usize,
    index_capacity: usize,
) -> (wgpu::Buffer, wgpu::Buffer) {
    let vertices = typed_buffer::<TerrainVertex>(
        &ctx.device,
        "dynamic-geometry-vertices",
        wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        vertex_capacity,
    );
    let indices = typed_buffer::<u32>(
        &ctx.device,
        "dynamic-geometry-indices",
        wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        index_capacity,
    );
    (vertices, indices)
}

/// Upload `vertices`/`indices` into `ring`, allocating on first use and
/// re-allocating only when the payload outgrows capacity. Returns
/// `(buffer_allocs, ring_reuses)` for the renderer counters: warm-up and
/// growth are allocs; a same-buffer upload is a reuse.
pub(super) fn stage_dynamic_geometry(
    ctx: &GpuDevice,
    ring: &mut Option<DynamicGeometryRing>,
    vertices: &[TerrainVertex],
    indices: &[u32],
) -> (u64, u64) {
    if indices.is_empty() {
        if let Some(r) = ring.as_mut() {
            r.index_count = 0;
        }
        return (0, 0);
    }
    let allocated = match ring.as_mut() {
        Some(r) if r.vertex_capacity >= vertices.len() && r.index_capacity >= indices.len() => {
            false
        }
        slot => {
            let vertex_capacity = grow_capacity(
                vertices.len(),
                slot.as_ref().map(|r| r.vertex_capacity),
                256,
            );
            let index_capacity = grow_capacity(
                indices.len(),
                slot.as_ref().map(|r| r.index_capacity),
                384,
            );
            let (vertex_buffer, index_buffer) =
                dynamic_geometry_buffers(ctx, vertex_capacity, index_capacity);
            *ring = Some(DynamicGeometryRing {
                vertices: vertex_buffer,
                indices: index_buffer,
                vertex_capacity,
                index_capacity,
                index_count: 0,
            });
            true
        }
    };
    let r = ring.as_mut().expect("ring ensured above");
    ctx.queue
        .write_buffer(&r.vertices, 0, bytemuck::cast_slice(vertices));
    ctx.queue
        .write_buffer(&r.indices, 0, bytemuck::cast_slice(indices));
    r.index_count = indices.len() as u32;
    if allocated {
        (1, 0)
    } else {
        (0, 1)
    }
}

/// FNV-1a digest of the staged dynamic geometry draw state — part of the
/// per-cascade shadow bundle key. Capacities track buffer replacement:
/// a recorded bundle replays the live buffer handle, so a reallocated
/// ring must re-record.
pub(super) fn dynamic_geometry_digest(ring: &Option<DynamicGeometryRing>) -> u64 {
    let mut hash = 0u64;
    if let Some(r) = ring {
        hash ^= u64::from(r.index_count) << 1;
        hash = hash
            .wrapping_mul(0x100_0000_01b3)
            .wrapping_add(r.vertex_capacity as u64);
        hash = hash
            .wrapping_mul(0x100_0000_01b3)
            .wrapping_add(r.index_capacity as u64);
    }
    hash
}

/// Grow-only per-instance buffer for GPU-expanded particle billboards —
/// the instanced counterpart of [`DynamicGeometryRing`]. One
/// `queue.write_buffer` of [`ParticleInstance`] records per frame; a
/// single indexed draw expands the static unit quad per instance.
pub(super) struct ParticleInstanceRing {
    pub(super) buffer: wgpu::Buffer,
    pub(super) capacity: usize,
    /// Instance count staged for the current frame (`0` = nothing drawn).
    pub(super) count: u32,
}

/// Stable-partition `instances` so the terrain-sheet records (`flags[i]`) come
/// first, and report how many there are. The caller draws `0..count` with the
/// blocks atlas and `count..len` with the particle atlas — vanilla's
/// `TERRAIN_SHEET` layer against the rest of `ParticleRenderType`.
pub(super) fn partition_terrain_instances(instances: &mut Vec<ParticleInstance>, flags: &[bool]) -> u32 {
    let terrain = flags.iter().filter(|flag| **flag).count();
    if terrain == 0 || terrain == instances.len() {
        return terrain as u32;
    }
    let mut ordered = Vec::with_capacity(instances.len());
    for pass in [true, false] {
        for (instance, &flag) in instances.iter().zip(flags) {
            if flag == pass {
                ordered.push(*instance);
            }
        }
    }
    *instances = ordered;
    terrain as u32
}

/// Upload `instances` into the billboard ring under the same
/// allocate-once/write-in-place contract as [`stage_dynamic_geometry`].
/// Returns `(buffer_allocs, ring_reuses)` for the shared dynamic-geometry
/// counters.
pub(super) fn stage_particle_instances(
    ctx: &GpuDevice,
    ring: &mut Option<ParticleInstanceRing>,
    instances: &[ParticleInstance],
) -> (u64, u64) {
    if instances.is_empty() {
        if let Some(r) = ring.as_mut() {
            r.count = 0;
        }
        return (0, 0);
    }
    let allocated = match ring.as_mut() {
        Some(r) if r.capacity >= instances.len() => false,
        slot => {
            let capacity = grow_capacity(instances.len(), slot.as_ref().map(|r| r.capacity), 256);
            let buffer = typed_buffer::<ParticleInstance>(
                &ctx.device,
                "particle-billboard-instances",
                wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                capacity,
            );
            *ring = Some(ParticleInstanceRing {
                buffer,
                capacity,
                count: 0,
            });
            true
        }
    };
    let r = ring.as_mut().expect("ring ensured above");
    ctx.queue
        .write_buffer(&r.buffer, 0, bytemuck::cast_slice(instances));
    r.count = instances.len() as u32;
    if allocated {
        (1, 0)
    } else {
        (0, 1)
    }
}

pub(super) fn append_dynamic_quad(
    vertices: &mut Vec<TerrainVertex>,
    indices: &mut Vec<u32>,
    positions: [[f32; 3]; 4],
    normal: [f32; 3],
    uv: [[f32; 2]; 4],
    tint: [f32; 3],
) -> bool {
    if vertices.len() / 4 >= MAX_DYNAMIC_QUADS
        || !positions
            .iter()
            .flatten()
            .chain(normal.iter())
            .chain(uv.iter().flatten())
            .chain(tint.iter())
            .all(|v| v.is_finite())
    {
        return false;
    }
    let base = vertices.len() as u32;
    for corner in 0..4 {
        vertices.push(TerrainVertex::new(
            positions[corner],
            normal,
            tint.map(|v| v.clamp(0.0, 1.0)),
            uv[corner],
            u32::MAX,
        ));
    }
    indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    true
}

/// GPU state for instanced particle billboards: the alpha-blended lit
/// pipeline (same blend/depth contract as `lit_alpha_pipeline`), the
/// static unit-quad vertex/index pair the vertex shader expands with
/// each instance's billboard axes, and nothing else — per-particle data
/// lives in the renderer's grow-only [`ParticleInstanceRing`].
pub(super) struct ParticleBillboardGpu {
    pub(super) pipeline: wgpu::RenderPipeline,
    pub(super) quad_vertices: wgpu::Buffer,
    pub(super) quad_indices: wgpu::Buffer,
}

/// Minimum device limits the instanced billboard path needs beyond what
/// every wgpu backend already guarantees: two vertex streams (unit quad
/// + instance ring), eight attribute slots, and a 76-byte stride.
pub(super) fn particle_instancing_supported(device: &wgpu::Device) -> bool {
    let limits = device.limits();
    limits.max_vertex_buffers >= 2
        && limits.max_vertex_attributes >= 8
        && limits.max_vertex_buffer_array_stride >= std::mem::size_of::<ParticleInstance>() as u32
}
