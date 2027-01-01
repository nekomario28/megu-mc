// SPDX-License-Identifier: LGPL-3.0-or-later
//! Region arena packing, upload staging, culling verdicts, and the
//! region/draw WGSL built from those budgets.

use super::quad8b_arena::QUAD8B_VERTICES_PER_QUAD;
use super::*;

/// Speculative `section_geometry` output produced by the mesh worker pool
/// for a still-pending upload. Matched back to the queue entry by
/// `Arc` pointer identity so a superseded mesh never installs stale
/// geometry.
pub(super) struct CompletedSectionGeometry {
    pub(super) packed: Arc<[PackedVertex]>,
    pub(super) geometry: LiveSectionGeometry,
    pub(super) opaque_bucket_ranges: Option<[(u32, u32); DIRECTION_BUCKETS]>,
    /// Water tier the worker built this geometry for.
    pub(super) fluid_surface: FluidSurface,
}

/// One section's contribution to a [`RegionArena`]: where its repacked
/// vertices sit in the shared vertex arena plus the section-local opaque
/// index spans per direction bucket. No index data is retained — the
/// canonical [`QUAD_INDEX_PATTERN`] stream maps every quad positionally.
/// `Copy` lets the GPU-indirect repack stage `(coord, slot)` tuples in a
/// retained scratch `Vec` instead of re-collecting map borrows per miss
/// (AUDIT-2 H6).
#[derive(Clone, Copy)]
pub(super) struct ArenaSlot {
    /// First vertex of the section inside the arena's vertex buffer.
    pub(super) vertex_offset: u32,
    /// Vertices this slot occupies in the vertex buffer.
    pub(super) vertex_count: u32,
    /// `(first, count)` of each bucket inside the section's local opaque
    /// index stream; the shared index buffer keeps these exact ranges —
    /// a slot's global span is `vertex_offset / 4 * 6 + (first, count)`.
    /// Only the quads the 8-byte lane could not express land here.
    pub(super) bucket_ranges: [(u32, u32); DIRECTION_BUCKETS],
    /// First 8-byte record of the section inside the arena's quad buffer
    /// (its `Quad8bArena` lane), and how many records it holds.
    pub(super) quad8b_offset: u32,
    pub(super) quad8b_count: u32,
    /// `(first, count)` of each bucket in the arena's quad buffer, in
    /// *records* — the vertex-pulled lane's draw ranges.
    pub(super) quad8b_bucket_ranges: [(u32, u32); DIRECTION_BUCKETS],
}

/// A contiguous `(coord, index range)` record in one direction bucket of
/// a [`RegionArena`], expressed in *shared* quad-index space
/// ([`GpuRenderer::shared_quad_index_buffer`]); kept records sharing a
/// fade value merge into a single `draw_indexed` call at encode time.
pub(super) struct ArenaDrawRecord {
    pub(super) coord: SectionCoord,
    /// First index inside the shared quad index buffer.
    pub(super) start: u32,
    /// End index inside the shared quad index buffer (exclusive).
    pub(super) end: u32,
    /// The same bucket's quads on the 8-byte vertex-pulled lane, in
    /// *vertices* of the arena's quad buffer — `6` per record, so a
    /// merged run draws `quad8b_start..quad8b_end` with no index buffer
    /// bound. Empty when the bucket's quads all fell to the index lane.
    pub(super) quad8b_start: u32,
    pub(super) quad8b_end: u32,
}

impl ArenaDrawRecord {
    /// Whether this record has quads on the vertex-pulled lane.
    pub(super) fn has_quad8b(&self) -> bool {
        self.quad8b_end > self.quad8b_start
    }
}

/// Floor for a [`RegionArena`]'s first vertex-buffer allocation.
///
/// The topology budget's `arena_slab_bytes` is the *growth increment* that
/// keeps a dense region's reallocations amortized; it was never meant to be
/// the reservation for a region holding one or two sections. Reserving a whole
/// slab up front cost 32 MiB (discrete) / 8 MiB (UMA) of VRAM per sparse
/// region, so the first allocation ramps geometrically from here.
pub(super) const ARENA_VERTEX_GROWTH_FLOOR_BYTES: usize = 256 * 1024;

/// Next vertex-buffer size for a [`RegionArena`] holding `needed_bytes` of
/// compact vertices, given the topology's slab increment.
///
/// Below one slab the arena doubles from [`ARENA_VERTEX_GROWTH_FLOOR_BYTES`], so
/// an empty or sparse region reserves KiBs instead of a slab and a dense region
/// reaches the slab in the same O(log n) reallocations; at and above the slab
/// it steps in whole slabs, which is exactly what a fully packed region needs
/// (each step amortizes the preserved-prefix copy). The result is always at
/// least `needed_bytes`, so no caller can under-allocate.
pub(super) fn arena_vertex_capacity_bytes(needed_bytes: usize, slab_bytes: usize) -> usize {
    let slab = slab_bytes.max(64);
    if needed_bytes > slab {
        return needed_bytes.next_multiple_of(slab);
    }
    let floor = ARENA_VERTEX_GROWTH_FLOOR_BYTES.min(slab);
    needed_bytes.max(floor).next_power_of_two().min(slab)
}

/// One [`RegionArena`]'s group 0: the shared frame uniform, the region's
/// own section uniform and its 8-byte record lane.
///
/// The record array rides *this* group rather than a group of its own so
/// every region pipeline keeps the bind-group count it already declares:
/// the shadow-receiver chain spends group 3 on the cascade bindings, and
/// a fifth group would exceed `max_bind_groups`.
fn region_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    frame_ubo: &wgpu::Buffer,
    uniform: &wgpu::Buffer,
    quad8b: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("region-arena-bind-group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: frame_ubo.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: uniform.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: quad8b.as_entire_binding(),
            },
        ],
    })
}

/// Next record-buffer size for a [`Quad8bArena`] holding `needed_bytes`,
/// given the topology's slab increment.
///
/// The 8-byte lane is 48 bytes per quad smaller than the stream it
/// replaces, so it must not inherit [`ARENA_VERTEX_GROWTH_FLOOR_BYTES`]'s
/// 256 KiB floor — that would reserve 256 KiB for a region holding a
/// handful of sections and hand back the memory the lane just saved. It
/// doubles from one 64-record allocation instead, and steps in whole
/// slabs once it passes one.
fn quad8b_capacity_bytes(needed_bytes: usize, slab_bytes: usize) -> usize {
    let floor = QUAD8B_BYTES * 64;
    let slab = slab_bytes.max(floor);
    if needed_bytes > slab {
        return needed_bytes.next_multiple_of(slab);
    }
    needed_bytes.max(floor).next_power_of_two().min(slab)
}

/// Shared vertex arena over one 8x4x8-section region (the
/// [`RenderRegions`] grid): 12-byte `CompactVoxelVertex` streams upload
/// into one vertex buffer through the persistent [`UploadStagingRing`] as
/// slot-range DMA copies (no CPU-side vertex copy is retained), and the
/// single global shared quad index buffer serves every direction-bucket
/// draw positionally — no per-region index buffer, index rebuild, or
/// index upload exists at all.
///
/// Two lanes share the region: [`Self::quad8b`] holds every quad the
/// 8-byte [`RegionQuad8b`] record can express (drawn by the
/// vertex-pulling pipelines with neither a vertex nor an index buffer
/// bound) and the 12-byte `vertex_buffer` holds the overflow quads the
/// record cannot reproduce — a vertex tint, a smooth-lighting gradient,
/// a fractional slab `y`, a 16-bit state id, a diagonal-flipped
/// triangulation. Each bucket contributes the same
/// [`ArenaDrawRecord`] to both lanes, so culling and the fade merge stay
/// one decision per (section, bucket).
pub(super) struct RegionArena {
    /// Vertices appended past the free list (the arena's high-water
    /// vertex count; holes live in `vertex_free`).
    pub(super) vertex_high_water: u32,
    /// First-fit free list of `(offset, len)` vertex holes, coalesced —
    /// the same discipline `client-port`'s arena uses.
    pub(super) vertex_free: Vec<(u32, u32)>,
    /// Resident sections in deterministic order.
    pub(super) slots: BTreeMap<SectionCoord, ArenaSlot>,
    /// Serialized `(byte_offset, bytes)` vertex payloads staged by
    /// [`Self::insert`], keyed by coord so a superseded or removed slot
    /// drops its staged write. Entries present here are *not yet on the
    /// GPU*: their slots emit no draw records until the per-frame DMA cap
    /// admits the payload.
    pub(super) pending_vertex_writes: BTreeMap<SectionCoord, (u64, Vec<u8>)>,
    /// Highest vertex offset whose bytes have reached `vertex_buffer`
    /// (the growth copy preserves exactly this committed prefix).
    pub(super) flushed_vertex_len: u32,
    /// Per-bucket `(coord, start, end)` draw records in shared-index
    /// space, covering only slots whose vertex bytes are GPU-resident.
    pub(super) bucket_records: [Vec<ArenaDrawRecord>; DIRECTION_BUCKETS],
    /// O(1) index of each published slot inside `bucket_records` (`u32::MAX`
    /// when a bucket is empty for that slot) for incremental swap-remove
    /// residency updates without full-arena repacking.
    pub(super) slot_record_pos: BTreeMap<SectionCoord, [u32; DIRECTION_BUCKETS]>,
    /// Vertex buffer contents changed since the last GPU write.
    pub(super) vertex_dirty: bool,
    /// Slots or staged writes still pending GPU publication.
    pub(super) index_dirty: bool,
    pub(super) vertex_buffer: wgpu::Buffer,
    pub(super) vertex_capacity: usize,
    /// Frames the arena stayed empty; the idle-slab reclaim grace in the
    /// active [`TransferTopologyBudget`] retires it.
    pub(super) empty_frames: u32,
    /// `section` uniform holding the region-minimum world origin.
    pub(super) _uniform: wgpu::Buffer,
    /// `{frame_ubo, region uniform, quad8b records}` on the shared
    /// [`Self::region_layout`] — serves the simple, composite, and
    /// shadow-caster region pipelines alike.
    pub(super) bind_group: wgpu::BindGroup,
    /// Layout [`Self::bind_group`] was built from; cloned so growth can
    /// rebind without threading it back through every call site.
    pub(super) region_layout: wgpu::BindGroupLayout,
    /// `frame` uniform the bind group's binding 0 points at.
    pub(super) frame_ubo: wgpu::Buffer,
    /// The 8-byte [`RegionQuad8b`] record lane: every quad
    /// [`try_pack_region_quad8b`] could express, at 8 bytes instead of
    /// four 12-byte vertices. Drawn by the vertex-pulling pipelines with
    /// no vertex or index buffer bound; the 12-byte fragment of the
    /// section's stream (`vertex_buffer`) keeps only the overflow quads.
    pub(super) quad8b: Quad8bArena,
}

/// The per-region 8-byte record lane: a grow-only storage buffer, its
/// first-fit free list and the staged partial writes the DMA cap admits.
///
/// The buffer is `STORAGE | COPY_DST` so the persistent staging ring can
/// DMA a section's records into place, and it is bound into the arena's
/// own group 0 as binding 2 — the vertex-pulling pipelines read it as
/// `array<RegionQuad8b>`.
pub(super) struct Quad8bArena {
    pub(super) buffer: wgpu::Buffer,
    /// Records the buffer holds (its allocation, not its occupancy).
    pub(super) capacity: u32,
    /// Records appended past the free list (the lane's high-water mark).
    pub(super) high_water: u32,
    /// First-fit free list of `(offset, len)` record holes, coalesced.
    pub(super) free: Vec<(u32, u32)>,
    /// Highest record whose bytes have reached `buffer` (the growth copy
    /// preserves exactly this committed prefix).
    pub(super) flushed: u32,
    /// Serialized record payloads staged by [`RegionArena::insert`],
    /// keyed by coord so a superseded or removed slot drops its staged
    /// write: entries here are *not yet on the GPU*.
    pub(super) pending: BTreeMap<SectionCoord, (u64, Vec<u8>)>,
}

impl Quad8bArena {
    /// One region's record buffer, allocated at the smallest useful size
    /// — growth is geometric, exactly like the vertex buffer's.
    fn new(device: &wgpu::Device) -> Self {
        Self {
            buffer: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("region-arena-quad8b"),
                size: (QUAD8B_BYTES * 64) as u64,
                usage: wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_DST
                    | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }),
            capacity: 64,
            high_water: 0,
            free: Vec::new(),
            flushed: 0,
            pending: BTreeMap::new(),
        }
    }

    /// Free `offset..offset+len` back into the first-fit list.
    fn release(&mut self, offset: u32, len: u32) {
        if len == 0 {
            return;
        }
        self.free.push((offset, len));
        self.free.sort_unstable();
        let mut merged: Vec<(u32, u32)> = Vec::with_capacity(self.free.len());
        for &(off, length) in &self.free {
            match merged.last_mut() {
                Some((mo, ml)) if *mo + *ml == off => *ml += length,
                _ => merged.push((off, length)),
            }
        }
        self.free = merged;
    }

    /// First-fit allocation of `len` records, appending past the free
    /// list when no hole is big enough.
    fn alloc(&mut self, len: u32) -> u32 {
        if let Some(index) = self
            .free
            .iter()
            .position(|&(_, hole_len)| hole_len >= len)
        {
            let (offset, hole_len) = self.free.remove(index);
            if hole_len > len {
                self.free.push((offset + len, hole_len - len));
            }
            return offset;
        }
        let offset = self.high_water;
        self.high_water += len;
        offset
    }
}

impl RegionArena {
    pub(in crate::renderer) fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        region_layout: &wgpu::BindGroupLayout,
        frame_ubo: &wgpu::Buffer,
        origin: [i32; 3],
    ) -> Self {
        let vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("region-arena-vertices"),
            size: 64,
            usage: wgpu::BufferUsages::VERTEX
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let quad8b = Quad8bArena::new(device);
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("region-arena-uniform"),
            size: std::mem::size_of::<SectionUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(
            &uniform,
            0,
            bytemuck::bytes_of(&SectionUniforms {
                origin: [
                    origin[0] as f32 * EDGE as f32,
                    origin[1] as f32 * EDGE as f32,
                    origin[2] as f32 * EDGE as f32,
                ],
                _pad0: 0.0,
                biome_tint: [1.0; 3],
                biome_tint_strength: 0.0,
                origin_i: [
                    origin[0] * EDGE as i32,
                    origin[1] * EDGE as i32,
                    origin[2] * EDGE as i32,
                ],
                _pad_origin_i: 0,
            }),
        );
        let bind_group = region_bind_group(device, region_layout, frame_ubo, &uniform, &quad8b.buffer);
        Self {
            vertex_high_water: 0,
            vertex_free: Vec::new(),
            slots: BTreeMap::new(),
            pending_vertex_writes: BTreeMap::new(),
            flushed_vertex_len: 0,
            bucket_records: Default::default(),
            slot_record_pos: BTreeMap::new(),
            vertex_dirty: false,
            index_dirty: false,
            vertex_buffer,
            vertex_capacity: 0,
            empty_frames: 0,
            _uniform: uniform,
            bind_group,
            region_layout: region_layout.clone(),
            frame_ubo: frame_ubo.clone(),
            quad8b,
        }
    }

    /// Rebuild [`Self::bind_group`] after the record lane's buffer was
    /// replaced by a growth — the group holds the buffer handle, so a
    /// stale one would bind freed VRAM.
    fn rebind(&mut self, device: &wgpu::Device) {
        self.bind_group = region_bind_group(
            device,
            &self.region_layout,
            &self.frame_ubo,
            &self._uniform,
            &self.quad8b.buffer,
        );
    }

    /// Shared-index offset where the arena's quad `0` lives: the shared
    /// buffer's index `i` references vertex `i / 6 * 4 + pat[i % 6]`, so
    /// the arena occupies `0 .. index_extent()` of the shared stream.
    pub(in crate::renderer) fn index_extent(&self) -> u32 {
        self.vertex_high_water / 4 * 6
    }

    /// Whether the committed record set is empty — every slot either
    /// absent or still waiting on the DMA cap.
    pub(in crate::renderer) fn draw_empty(&self) -> bool {
        self.bucket_records.iter().all(|records| records.is_empty())
    }

    /// How many quads this region holds on each lane, as
    /// [`Quad8bArenaStats`] accumulates them.
    pub(in crate::renderer) fn quad8b_totals(&self) -> (u64, u64) {
        let quad8b = u64::from(self.quad8b.high_water);
        let overflow = u64::from(self.vertex_high_water / 4);
        (quad8b, overflow)
    }

    /// Free `offset..offset+len` back into the first-fit list.
    fn release_vertices(&mut self, offset: u32, len: u32) {
        if len == 0 {
            return;
        }
        self.vertex_free.push((offset, len));
        self.vertex_free.sort_unstable();
        // Coalesce adjacent holes so large slabs stay findable.
        let mut merged: Vec<(u32, u32)> = Vec::with_capacity(self.vertex_free.len());
        for &(off, l) in &self.vertex_free {
            match merged.last_mut() {
                Some((mo, ml)) if *mo + *ml == off => *ml += l,
                _ => merged.push((off, l)),
            }
        }
        self.vertex_free = merged;
    }

    /// First-fit allocation of `len` vertices, appending at the end when no
    /// hole is big enough. Returns the slot's vertex offset.
    fn alloc_vertices(&mut self, len: u32) -> u32 {
        if let Some(index) = self
            .vertex_free
            .iter()
            .position(|&(_, hole_len)| hole_len >= len)
        {
            let (offset, hole_len) = self.vertex_free.remove(index);
            if hole_len > len {
                self.vertex_free.push((offset + len, hole_len - len));
            }
            return offset;
        }
        let offset = self.vertex_high_water;
        self.vertex_high_water += len;
        offset
    }

    /// Insert or replace `coord`'s opaque stream, splitting it across the
    /// two lanes.
    ///
    /// Each quad goes through [`try_pack_region_quad8b`]: a packed quad
    /// contributes one 8-byte record to [`Self::quad8b`], everything else
    /// serializes as four 12-byte `CompactVoxelVertex` records into the
    /// staged vertex write. The section-in-region word rides q
    /// `word1` bits 15-22 for the packed lane and compact-attribute bits
    /// 20-27 for the overflow lane (`COMPACT_VERTEX_WGSL_UNPACK_REGION`
    /// lifts those back into `attributes` bits 24-31). A quad outside the
    /// compact section-local domain stages as four zeroed vertices — a
    /// degenerate, invisible quad — rather than truncating bits the
    /// format cannot express; the returned count is how many quads fell
    /// outside that domain, while the packed lane's adoption rate is
    /// visible through [`Self::quad8b_totals`].
    pub(in crate::renderer) fn insert(
        &mut self,
        coord: SectionCoord,
        vertices: &[PackedVertex],
        section_word: u32,
        bucket_ranges: [(u32, u32); DIRECTION_BUCKETS],
    ) -> u64 {
        if let Some(old) = self.slots.remove(&coord) {
            self.remove_slot_records(coord);
            self.release_vertices(old.vertex_offset, old.vertex_count);
            self.quad8b.release(old.quad8b_offset, old.quad8b_count);
        }
        // Bucket membership, in quads: the stream is bucket-ordered, so a
        // single advancing cursor labels every quad. Ranges arrive in
        // *index* units (six per quad) and partition the stream.
        let bucket_span: [(u32, u32); DIRECTION_BUCKETS] =
            bucket_ranges.map(|(first, count)| (first / 6, (first + count) / 6));
        let mut payload_vertices = Vec::with_capacity(vertices.len() * REGION_VERTEX_BYTES);
        let mut payload_quads = Vec::with_capacity(vertices.len() / 4 * QUAD8B_BYTES);
        let mut bucket_out = [(0u32, 0u32); DIRECTION_BUCKETS];
        let mut quad8b_bucket_out = [(0u32, 0u32); DIRECTION_BUCKETS];
        let mut bad_quads = 0u64;
        let mut bucket_ptr = 0usize;
        let mut overflow_quads = 0u32;
        let mut quad8b_quads = 0u32;
        for (quad_index, quad) in vertices.chunks_exact(4).enumerate() {
            while bucket_ptr < DIRECTION_BUCKETS
                && quad_index as u32 >= bucket_span[bucket_ptr].1
            {
                bucket_ptr += 1;
            }
            let bucket = (bucket_ptr < DIRECTION_BUCKETS
                && quad_index as u32 >= bucket_span[bucket_ptr].0)
                .then_some(bucket_ptr);
            let record: [PackedVertex; 4] = std::array::from_fn(|corner| quad[corner]);
            if let Some(packed) = try_pack_region_quad8b(&record, section_word) {
                if let Some(bucket) = bucket {
                    let span = &mut quad8b_bucket_out[bucket];
                    if span.1 == 0 {
                        *span = (quad8b_quads, 0);
                    }
                    span.1 += 1;
                }
                quad8b_quads += 1;
                payload_quads.extend_from_slice(bytemuck::bytes_of(&packed));
                continue;
            }
            let representable = quad.iter().all(compact_arena_representable);
            if !representable {
                bad_quads += 1;
            }
            if let Some(bucket) = bucket {
                let span = &mut bucket_out[bucket];
                if span.1 == 0 {
                    *span = (overflow_quads * 6, 0);
                }
                span.1 += 6;
            }
            overflow_quads += 1;
            for vertex in quad {
                if representable {
                    for word in compact_arena_words(vertex, section_word) {
                        payload_vertices.extend_from_slice(&word.to_ne_bytes());
                    }
                } else {
                    payload_vertices.extend_from_slice(&[0u8; REGION_VERTEX_BYTES]);
                }
            }
        }
        let vertex_offset = if overflow_quads == 0 {
            0
        } else {
            self.alloc_vertices(overflow_quads * 4)
        };
        let quad8b_offset = if quad8b_quads == 0 {
            0
        } else {
            self.quad8b.alloc(quad8b_quads)
        };
        if !payload_vertices.is_empty() {
            self.pending_vertex_writes.insert(
                coord,
                (
                    u64::from(vertex_offset) * REGION_VERTEX_BYTES as u64,
                    payload_vertices,
                ),
            );
        } else {
            self.pending_vertex_writes.remove(&coord);
        }
        if !payload_quads.is_empty() {
            self.quad8b.pending.insert(
                coord,
                (u64::from(quad8b_offset) * QUAD8B_BYTES as u64, payload_quads),
            );
        } else {
            self.quad8b.pending.remove(&coord);
        }
        self.slots.insert(
            coord,
            ArenaSlot {
                vertex_offset,
                vertex_count: overflow_quads * 4,
                bucket_ranges: bucket_out,
                quad8b_offset,
                quad8b_count: quad8b_quads,
                quad8b_bucket_ranges: quad8b_bucket_out,
            },
        );
        self.vertex_dirty = true;
        self.index_dirty = true;
        self.empty_frames = 0;
        bad_quads
    }

    /// Drop `coord`'s slab if present; empties retire their region after
    /// the idle-slab reclaim grace.
    pub(in crate::renderer) fn remove(&mut self, coord: SectionCoord) {
        if let Some(old) = self.slots.remove(&coord) {
            self.remove_slot_records(coord);
            self.release_vertices(old.vertex_offset, old.vertex_count);
            self.quad8b.release(old.quad8b_offset, old.quad8b_count);
            self.index_dirty = !self.pending_vertex_writes.is_empty();
        }
        self.pending_vertex_writes.remove(&coord);
        self.quad8b.pending.remove(&coord);
    }

    /// O(1) incremental unpublish of one slot's bucket records via swap-remove.
    fn remove_slot_records(&mut self, coord: SectionCoord) {
        if let Some(positions) = self.slot_record_pos.remove(&coord) {
            for (bucket, pos) in positions.into_iter().enumerate() {
                if pos == u32::MAX {
                    continue;
                }
                let idx = pos as usize;
                let records = &mut self.bucket_records[bucket];
                records.swap_remove(idx);
                if let Some(moved) = records.get(idx) {
                    if let Some(moved_pos) = self.slot_record_pos.get_mut(&moved.coord) {
                        moved_pos[bucket] = pos;
                    }
                }
            }
        }
    }

    /// O(1) incremental publish of one DMA-committed slot's bucket records.
    ///
    /// A record always carries both lanes: the bucket's overflow span in
    /// shared-index space and its 8-byte lane span in vertex space, either
    /// possibly empty. Culling and the fade merge therefore stay one
    /// decision per (section, bucket).
    fn publish_slot_records(&mut self, coord: SectionCoord) {
        self.remove_slot_records(coord);
        let Some(slot) = self.slots.get(&coord).copied() else {
            return;
        };
        let global = slot.vertex_offset / 4 * 6;
        // Bucket spans are section-local; the slot's base puts them in the
        // arena's record space.
        let quad8b_base = slot.quad8b_offset;
        let mut positions = [u32::MAX; DIRECTION_BUCKETS];
        let mut any = false;
        for bucket in 0..DIRECTION_BUCKETS {
            let (first, count) = slot.bucket_ranges[bucket];
            let (quad8b_first, quad8b_count) = slot.quad8b_bucket_ranges[bucket];
            if count == 0 && quad8b_count == 0 {
                continue;
            }
            let pos = self.bucket_records[bucket].len() as u32;
            self.bucket_records[bucket].push(ArenaDrawRecord {
                coord,
                start: global + first,
                end: global + first + count,
                quad8b_start: (quad8b_base + quad8b_first) * QUAD8B_VERTICES_PER_QUAD,
                quad8b_end: (quad8b_base + quad8b_first + quad8b_count)
                    * QUAD8B_VERTICES_PER_QUAD,
            });
            positions[bucket] = pos;
            any = true;
        }
        if any {
            self.slot_record_pos.insert(coord, positions);
        }
    }

    /// Visit the merged shared-index ranges covering every committed slot
    /// across all buckets — used by passes that draw the whole arena at
    /// once (shadow casters, the no-camera plain path). Consecutive
    /// records inside a bucket collapse into one range.
    pub(in crate::renderer) fn for_each_live_range(&self, mut emit: impl FnMut(u32, u32)) {
        for records in &self.bucket_records {
            let mut run: Option<(u32, u32)> = None;
            for record in records {
                match run {
                    Some((start, end)) if end == record.start => {
                        run = Some((start, record.end));
                    }
                    _ => {
                        if let Some((start, end)) = run.take() {
                            emit(start, end);
                        }
                        run = Some((record.start, record.end));
                    }
                }
            }
            if let Some((start, end)) = run {
                emit(start, end);
            }
        }
    }

    /// Visit the merged 8-byte-lane ranges covering every committed slot
    /// across all buckets — the vertex-pulled twin of
    /// [`Self::for_each_live_range`], in *vertices* of the record buffer
    /// (six per record, so no index buffer is bound).
    pub(in crate::renderer) fn for_each_live_quad8b_range(
        &self,
        mut emit: impl FnMut(u32, u32),
    ) {
        for records in &self.bucket_records {
            let mut run: Option<(u32, u32)> = None;
            for record in records {
                if !record.has_quad8b() {
                    if let Some((start, end)) = run.take() {
                        emit(start, end);
                    }
                    continue;
                }
                match run {
                    Some((start, end)) if end == record.quad8b_start => {
                        run = Some((start, record.quad8b_end));
                    }
                    _ => {
                        if let Some((start, end)) = run.take() {
                            emit(start, end);
                        }
                        run = Some((record.quad8b_start, record.quad8b_end));
                    }
                }
            }
            if let Some((start, end)) = run {
                emit(start, end);
            }
        }
    }

    /// Flush staged vertex inserts to the GPU through the persistent
    /// staging ring, honoring this frame's remaining DMA byte budget
    /// (`dma_remaining` is shared across all arenas so the per-frame cap
    /// is global). When the arena outgrows its buffer the committed slab
    /// is preserved by a `copy_buffer_to_buffer` in the caller's encoder —
    /// the CPU copies are long gone — and the buffer grows geometrically up
    /// to one `slab_vertex_bytes` increment, then in whole slabs
    /// ([`arena_vertex_capacity_bytes`]), so sparse regions no longer reserve
    /// a full slab and dense ones still amortize the copy.
    /// Returns `(staged partial writes, buffers replaced)` — a replaced
    /// vertex buffer invalidates recorded `RenderBundle`s referencing it.
    pub(in crate::renderer) fn flush_gpu(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        ring: &mut UploadStagingRing,
        dma_remaining: &mut u64,
        slab_vertex_bytes: usize,
    ) -> (u32, bool) {
        let mut buffers_replaced = false;
        let mut staged = 0u32;
        // Coords whose bytes reached the GPU this call; a slot publishes
        // once both lanes are clear of staged writes.
        let mut touched: Vec<SectionCoord> = Vec::new();
        if self.vertex_dirty {
            let stride = REGION_VERTEX_BYTES as u64;
            let needed = self.vertex_high_water as usize;
            if needed > self.vertex_capacity {
                let live_bytes = u64::from(self.flushed_vertex_len) * stride;
                let cap_bytes =
                    arena_vertex_capacity_bytes(needed * REGION_VERTEX_BYTES, slab_vertex_bytes);
                self.vertex_capacity = cap_bytes / REGION_VERTEX_BYTES;
                let new_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("region-arena-vertices"),
                    size: cap_bytes as u64,
                    usage: wgpu::BufferUsages::VERTEX
                        | wgpu::BufferUsages::COPY_DST
                        | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                });
                if live_bytes > 0 {
                    // Preserve committed slot payloads before the staged
                    // writes land (the CPU copies are long gone).
                    encoder.copy_buffer_to_buffer(
                        &self.vertex_buffer,
                        0,
                        &new_buffer,
                        0,
                        live_bytes,
                    );
                }
                self.vertex_buffer = new_buffer;
                buffers_replaced = true;
            }
            let first_touched = touched.len();
            for (&coord, (byte_offset, bytes)) in &self.pending_vertex_writes {
                let len = bytes.len() as u64;
                if len > *dma_remaining {
                    // Over this frame's DMA cap: the write (and every
                    // later one) defers to the next frame. The slot's
                    // draw records stay withheld — no partial garbage.
                    ring.staging_ring_dma_defers += 1;
                    break;
                }
                *dma_remaining -= len;
                ring.stage_copy(
                    device,
                    queue,
                    encoder,
                    &self.vertex_buffer,
                    *byte_offset,
                    bytes,
                );
                self.flushed_vertex_len = self
                    .flushed_vertex_len
                    .max((byte_offset + len) as u32 / stride as u32);
                touched.push(coord);
                staged += 1;
            }
            for &coord in &touched[first_touched..] {
                self.pending_vertex_writes.remove(&coord);
            }
        }
        // The 8-byte lane drains under the same per-frame cap. Its buffer
        // grows geometrically too, preserving the committed prefix the
        // same way; a replacement rebinds group 0 because that group holds
        // the buffer handle.
        if self.vertex_dirty {
            let needed = self.quad8b.high_water;
            if needed > self.quad8b.capacity {
                let live_bytes = u64::from(self.quad8b.flushed) * QUAD8B_BYTES as u64;
                let cap_bytes =
                    quad8b_capacity_bytes(needed as usize * QUAD8B_BYTES, slab_vertex_bytes)
                        as u64;
                self.quad8b.capacity = (cap_bytes / QUAD8B_BYTES as u64) as u32;
                let new_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("region-arena-quad8b"),
                    size: cap_bytes,
                    usage: wgpu::BufferUsages::STORAGE
                        | wgpu::BufferUsages::COPY_DST
                        | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                });
                if live_bytes > 0 {
                    encoder.copy_buffer_to_buffer(
                        &self.quad8b.buffer,
                        0,
                        &new_buffer,
                        0,
                        live_bytes,
                    );
                }
                self.quad8b.buffer = new_buffer;
                self.rebind(device);
                buffers_replaced = true;
            }
            let first_touched = touched.len();
            for (&coord, (byte_offset, bytes)) in &self.quad8b.pending {
                let len = bytes.len() as u64;
                if len > *dma_remaining {
                    ring.staging_ring_dma_defers += 1;
                    break;
                }
                *dma_remaining -= len;
                ring.stage_copy(
                    device,
                    queue,
                    encoder,
                    &self.quad8b.buffer,
                    *byte_offset,
                    bytes,
                );
                self.quad8b.flushed = self
                    .quad8b
                    .flushed
                    .max((byte_offset + len) as u32 / QUAD8B_BYTES as u32);
                touched.push(coord);
                staged += 1;
            }
            for &coord in &touched[first_touched..] {
                self.quad8b.pending.remove(&coord);
            }
            if self.pending_vertex_writes.is_empty() && self.quad8b.pending.is_empty() {
                self.flushed_vertex_len = self.flushed_vertex_len.max(self.vertex_high_water);
                self.quad8b.flushed = self.quad8b.flushed.max(self.quad8b.high_water);
                self.vertex_dirty = false;
            }
        }
        // Publish every slot whose *both* lanes are now GPU-resident: a
        // section with a single lane never shows up in the other lane's
        // committed list, so the residency test has to run on the maps.
        for coord in touched {
            if !self.pending_vertex_writes.contains_key(&coord)
                && !self.quad8b.pending.contains_key(&coord)
            {
                self.publish_slot_records(coord);
            }
        }
        self.index_dirty = !self.pending_vertex_writes.is_empty() || !self.quad8b.pending.is_empty();
        (staged, buffers_replaced)
    }
}

/// Per-element view-projection delta below which the Hi-Z splat worker
/// is not re-queued — sub-texel camera jitter reuses the installed
/// pyramid instead of re-splatting every section's occluder quads.
pub(super) const HIZ_RESPLAT_EPSILON: f32 = 1e-3;

/// Frames of sub-epsilon drift tolerated before a cadence resplat —
/// bounds how long the pyramid can lag a slowly-panning camera.
pub(super) const HIZ_RESPLAT_CADENCE: u32 = 8;

/// Protrusion scan reach for [`bfs_visible_sections`], in blocks: every
/// newly-visible section probes neighbours within this reach and reveals
/// any whose declared `max_protrusion_blocks` can geometrically bridge
/// the gap — a modded overhang can never pop out behind sealed portals.
/// 16 blocks = the ring-1 neighbourhood, which covers vanilla models and
/// any protrusion the packed quad stream can represent.
pub(super) const BFS_PROTRUSION_SCAN_BLOCKS: u8 = 16;

/// The non-visual halves of a [`ComputeStrategy`]: which
/// [`ChunkUploadBudget`] preset the memory topology warrants and how many
/// mesh-worker threads the worker split reserves for the foreground path.
pub(super) fn strategy_upload_defaults(strategy: &ComputeStrategy) -> (ChunkUploadBudget, u32) {
    let budget = match strategy.memory {
        // UMA/shared-RAM hosts stream world data through the low-spec
        // budget: less PCIe headroom, smoother frames.
        MemoryTransferStrategy::UnifiedZeroCopy => ChunkUploadBudget::low_spec(),
        // Discrete VRAM behind a staged arena keeps the full default budget.
        MemoryTransferStrategy::DiscreteStagedArena => ChunkUploadBudget::new(),
    };
    (budget, strategy.workers.foreground_threads)
}

/// Transfer-layer sizing the memory topology warrants — staging-ring
/// slot geometry, arena slab growth granularity, empty-arena reclaim
/// grace and the per-frame DMA byte cap. Quality settings (render scale,
/// shadow quality) NEVER derive from this: the memory topology tunes how
/// bytes cross the bus, not how the frame looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransferTopologyBudget {
    /// Persistent staging-ring slots in flight.
    pub staging_ring_slots: u32,
    /// Bytes per staging slot.
    pub staging_slot_bytes: u64,
    /// Minimum growth unit for arena vertex buffers, in bytes.
    pub arena_slab_bytes: u64,
    /// Frames an emptied region arena is kept resident before reclaim.
    pub idle_slab_reclaim_frames: u32,
    /// Max staged bytes copied to device-local buffers per frame.
    pub frame_dma_cap_bytes: u64,
}

impl TransferTopologyBudget {
    /// Budget for `memory` on a host of `class`, following the design's
    /// sizing table: discrete VRAM streams 3x8 MiB staging slots with
    /// 32 MiB arena slabs, a 256-frame empty-arena grace and an 8 MiB
    /// per-frame DMA cap; unified memory drops to 3x2 MiB / 8 MiB /
    /// 60 / 3 MiB; a `Constrained` unified host drops further to
    /// 2x1 MiB / 4 MiB / 15 / 1 MiB.
    pub fn for_topology(memory: MemoryTransferStrategy, class: MemoryFootprintClass) -> Self {
        const MIB: u64 = 1024 * 1024;
        match (memory, class) {
            (MemoryTransferStrategy::UnifiedZeroCopy, MemoryFootprintClass::Constrained) => Self {
                staging_ring_slots: 2,
                staging_slot_bytes: MIB,
                arena_slab_bytes: 4 * MIB,
                idle_slab_reclaim_frames: 15,
                frame_dma_cap_bytes: MIB,
            },
            (MemoryTransferStrategy::UnifiedZeroCopy, _) => Self {
                staging_ring_slots: 3,
                staging_slot_bytes: 2 * MIB,
                arena_slab_bytes: 8 * MIB,
                idle_slab_reclaim_frames: 60,
                frame_dma_cap_bytes: 3 * MIB,
            },
            (MemoryTransferStrategy::DiscreteStagedArena, _) => Self {
                staging_ring_slots: 3,
                staging_slot_bytes: 8 * MIB,
                arena_slab_bytes: 32 * MIB,
                idle_slab_reclaim_frames: 256,
                frame_dma_cap_bytes: 8 * MIB,
            },
        }
    }
}

/// Persistent `MAP_WRITE | COPY_SRC` staging ring backing chunk uploads:
/// `slot_count` fixed-size staging buffers rotate through staged copies
/// so steady-state uploads issue zero `create_buffer` calls. Each
/// [`Self::stage_copy`] uses a strictly non-blocking `PollType::Poll`
/// (zero `PollType::Wait` render-thread stalls); if a slot is still in
/// flight on the GPU, the pending map is cancelled via `unmap()` and the
/// write falls back immediately to `queue.write_buffer`.
pub struct UploadStagingRing {
    pub(super) slots: Vec<wgpu::Buffer>,
    /// Slots already carrying a recorded copy in the caller's current
    /// submission batch — re-mapping one before its copy executes would
    /// overwrite the payload the pending copy still has to transfer.
    pub(super) slot_used: Vec<bool>,
    pub(super) next: usize,
    pub(super) slot_bytes: u64,
    /// Slot buffers the ring has allocated (construction +
    /// reconfiguration only — constant in steady state).
    pub staging_ring_allocs: u64,
    /// Payloads staged through the ring, cumulative.
    pub staging_ring_uploads: u64,
    /// Staged writes deferred by the per-frame DMA cap, cumulative.
    pub staging_ring_dma_defers: u64,
    /// Map failures and same-batch slot wraps served by the direct
    /// `write_buffer` fallback, cumulative.
    pub staging_ring_fallbacks: u64,
    /// Number of `device.poll(PollType::Wait)` calls executed by `stage_copy`.
    pub staging_ring_poll_waits: u64,
    /// Cumulative microseconds spent inside `stage_copy` map/poll waits.
    pub staging_ring_poll_wait_us: u64,
}

impl UploadStagingRing {
    /// Build the ring with `budget` slot geometry.
    pub fn new(device: &wgpu::Device, budget: &TransferTopologyBudget) -> Self {
        let mut ring = Self {
            slots: Vec::new(),
            slot_used: Vec::new(),
            next: 0,
            slot_bytes: 0,
            staging_ring_allocs: 0,
            staging_ring_uploads: 0,
            staging_ring_dma_defers: 0,
            staging_ring_fallbacks: 0,
            staging_ring_poll_waits: 0,
            staging_ring_poll_wait_us: 0,
        };
        ring.rebuild_slots(
            device,
            budget.staging_ring_slots.max(1),
            budget.staging_slot_bytes.max(256),
        );
        ring
    }

    /// (Re)allocate every slot at `slot_count` x `slot_bytes`; resets the
    /// rotation. Called at construction, on topology-budget changes and
    /// on the rare oversize-payload growth.
    fn rebuild_slots(&mut self, device: &wgpu::Device, slot_count: u32, slot_bytes: u64) {
        self.slots = (0..slot_count)
            .map(|_| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("upload-staging-ring"),
                    size: slot_bytes,
                    usage: wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                })
            })
            .collect();
        self.slot_used = vec![false; slot_count as usize];
        self.next = 0;
        self.slot_bytes = slot_bytes;
        self.staging_ring_allocs += u64::from(slot_count);
    }

    /// Open a fresh submission batch: every slot's recorded copy from the
    /// previous batch has executed (its encoder was submitted), so all
    /// slots are reusable. Called once before the staged writes of a
    /// shared `CommandEncoder` — NOT between writes, since every copy
    /// recorded into that encoder still reads its slot at submit time.
    pub fn begin_batch(&mut self) {
        self.slot_used.fill(false);
        self.next = 0;
    }

    /// Re-size the ring when the topology budget changes; identical
    /// geometry keeps the existing slots (no reallocations).
    pub fn reconfigure(&mut self, device: &wgpu::Device, budget: &TransferTopologyBudget) {
        let slots = budget.staging_ring_slots.max(1);
        let bytes = budget.staging_slot_bytes.max(256);
        if slots as usize == self.slots.len() && bytes == self.slot_bytes {
            return;
        }
        self.rebuild_slots(device, slots, bytes);
    }

    /// Stage `bytes` for `dst` at `dst_offset` through the next free ring
    /// slot and record the DMA copy in `encoder`. Payloads larger than a
    /// slot grow the ring's slot size once; a failed map or a batch that
    /// out-numbers the ring falls back to `queue.write_buffer` (counted,
    /// never panics). A slot with a recorded-but-unsubmitted copy is
    /// never re-mapped: the pending copy still has to transfer the old
    /// payload, so bursts past `slot_count` writes take the queue path.
    pub fn stage_copy(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        dst: &wgpu::Buffer,
        dst_offset: u64,
        bytes: &[u8],
    ) {
        if bytes.is_empty() {
            return;
        }
        let len = bytes.len() as u64;
        if len > self.slot_bytes {
            let slots = self.slots.len().max(1) as u32;
            self.rebuild_slots(device, slots, len.next_power_of_two());
        }
        let index = (self.next..self.next + self.slots.len()).find_map(|i| {
            let index = i % self.slots.len();
            (!self.slot_used[index]).then_some(index)
        });
        let Some(index) = index else {
            // Every slot already carries an unsubmitted copy this batch:
            // the queue's own staging preserves each payload exactly.
            self.staging_ring_fallbacks += 1;
            queue.write_buffer(dst, dst_offset, bytes);
            return;
        };
        self.slot_used[index] = true;
        self.next = (index + 1) % self.slots.len();
        let slot = &self.slots[index];
        let slice = slot.slice(..len);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Write, move |result| {
            let _ = tx.send(result);
        });
        // Strictly non-blocking poll: complete any already-finished GPU copies
        // without ever parking the render thread on `PollType::Wait`. If this
        // slot is still in flight, cancel the pending map via `unmap()` and
        // immediately use the non-blocking `queue.write_buffer` path.
        let poll_start = std::time::Instant::now();
        let _ = device.poll(wgpu::PollType::Poll);
        let mapped = rx.try_recv().ok().and_then(|result| result.ok());
        self.staging_ring_poll_wait_us += poll_start.elapsed().as_micros() as u64;
        if mapped.is_none() {
            slot.unmap();
            self.staging_ring_fallbacks += 1;
            queue.write_buffer(dst, dst_offset, bytes);
            return;
        }
        if let Ok(mut view) = slice.get_mapped_range_mut() {
            view.copy_from_slice(bytes);
            drop(view);
            slot.unmap();
            encoder.copy_buffer_to_buffer(slot, 0, dst, dst_offset, len);
            self.staging_ring_uploads += 1;
        } else {
            self.staging_ring_fallbacks += 1;
            slot.unmap();
            queue.write_buffer(dst, dst_offset, bytes);
        }
    }
}

/// The `HardFloor1000Fps` upload-drain preset: at a 1000 fps pace a
/// frame's upload work must stay under ~150 µs and 128 KiB, with at
/// most two section installs — the rest of the queue spreads across
/// following frames so a rebuild burst never spikes a 1 ms frame.
pub fn hard_floor_upload_budget() -> ChunkUploadBudget {
    ChunkUploadBudget::with_limits(2, 128 * 1024, 150)
        .with_target_frame_us(1_000)
        .with_min_uploads_per_frame(1)
}

/// Six view-frustum planes in [`box_in_frustum`] form extracted from the
/// column-major `view_proj`: each entry is `[nx, ny, nz, d]` with the
/// inside half-space `dot(n, p) + d >= 0`. Covers NDC x/y in `[-1, 1]`
/// and z in `[0, 1]` — the wgpu clip convention `Camera::view_projection`
/// produces.
///
/// Deliberately *not* [`megu_core::geom::Frustum::from_view_proj`]: that
/// canonical extractor assumes Gribb-Hartmann clip-Z in `[-1, 1]` (its
/// "near" plane is `row3 + row2`, i.e. `ndc_z >= -1`) and normalizes every
/// plane, while this pipeline needs the wgpu `[0, 1]` near plane
/// (`clip_z >= 0` alone) unnormalized — the raw coefficients feed
/// `SECTION_CULL_WGSL` and `box_in_frustum`, whose p-vertex contract is
/// sign-based and must stay bit-identical.
pub fn frustum_planes_from_view_proj(view_proj: &Mat4) -> [[f32; 4]; 6] {
    // clip = view_proj * [x, y, z, 1]; with `m[col][row]` storage the
    // coefficients of clip component `i` over world (x, y, z, 1) are
    // `[m[0][i], m[1][i], m[2][i], m[3][i]]`.
    let clip = |component: usize| -> [f32; 4] {
        [
            view_proj[0][component],
            view_proj[1][component],
            view_proj[2][component],
            view_proj[3][component],
        ]
    };
    let combine = |a: [f32; 4], b: [f32; 4], sa: f32, sb: f32| -> [f32; 4] {
        [
            sa * a[0] + sb * b[0],
            sa * a[1] + sb * b[1],
            sa * a[2] + sb * b[2],
            sa * a[3] + sb * b[3],
        ]
    };
    let (cx, cy, cz, cw) = (clip(0), clip(1), clip(2), clip(3));
    [
        combine(cx, cw, 1.0, 1.0),  // left:   clip_x + clip_w >= 0
        combine(cx, cw, -1.0, 1.0), // right:  clip_w - clip_x >= 0
        combine(cy, cw, 1.0, 1.0),  // bottom: clip_y + clip_w >= 0
        combine(cy, cw, -1.0, 1.0), // top:    clip_w - clip_y >= 0
        cz,                         // near:   clip_z >= 0
        combine(cz, cw, -1.0, 1.0), // far:    clip_w - clip_z >= 0
    ]
}

/// Transpose the column-major `Mat4` into the row-major `[[f32; 4]; 4]`
/// layout [`HiZPyramid::cull_world_aabb`] expects (`clip = vp * corner`).
pub(crate) fn view_proj_row_major(view_proj: &Mat4) -> [[f32; 4]; 4] {
    std::array::from_fn(|row| std::array::from_fn(|col| view_proj[col][row]))
}

/// The buckets a section may draw this frame.
/// [`visible_face_mask_protrusion`] computes the strict `FaceDir` half-space
/// mask in section coords (i64 block math, expanded by the section's
/// declared protrusion span) and `face_dir_direction` permutes it into
/// `Direction`-ordered bucket bits; the always-drawn
/// [`DIRECTION_BUCKET_UNASSIGNED`] bit carries geometry no facing test can
/// classify. Emits the same "strict far-side opposite drops, inside-axis
/// keeps both sides" set the old `box_facing_mask` + inside-axis re-add
/// produced — an overhanging model simply widens its own box.
pub(super) fn section_draw_mask(coord: SectionCoord, camera: [f32; 3], protrusion_blocks: u8) -> u8 {
    let cam_sec = (
        (camera[0] / EDGE as f32).floor() as i32,
        (camera[1] / EDGE as f32).floor() as i32,
        (camera[2] / EDGE as f32).floor() as i32,
    );
    let face_mask =
        visible_face_mask_protrusion(cam_sec, (coord.0, coord.1, coord.2), protrusion_blocks);
    let mut draw = 1u8 << DIRECTION_BUCKET_UNASSIGNED;
    for dir in FaceDir::ALL {
        if face_mask & dir.bit() != 0 {
            draw |= face_dir_direction(dir).bit();
        }
    }
    draw
}

/// The `protrusion_blocks` a section declared at mesh build, or `0` when no
/// [`SectionRenderMetadata`] is mirrored for `coord`.
pub(super) fn section_protrusion(
    meta: &CoordMap<SectionCoord, SectionRenderMetadata>,
    coord: SectionCoord,
) -> u8 {
    meta.get(&coord).map_or(0, |m| m.effective_protrusion())
}

/// Rewrite the section-local opaque vertex decode of `source` (one of
/// the compact-transformed built-in terrain WGSL modules) so the same
/// 12-byte `CompactVoxelVertex` stream draws region-arena geometry: the
/// section-in-region offset
/// lives in `attributes` bits 24-31 (`sx | sy<<3 | sz<<5`, written by
/// [`RegionArena::insert`] via [`region_section_word`]) and is folded
/// into the integer part of the coordinate decode — `lx`/`lz` gain
/// `sec*16` block offsets and `ly` gains `sec*16384` fixed-point units,
/// keeping every `position` bit (including the 1/1024 `y` precision)
/// bit-exact. Only the first `terrain_*_vs` decode changes; the
/// translucent entry keeps its own section-local decode, so fragment
/// stages and every other entry stay byte-identical. Panics on anchor
/// drift: a silently wrong layout is worse than a loud build failure.
pub fn region_opaque_wgsl(source: &str) -> String {
    let out = source.replacen(
        "let lx = f32(cv_packed.packed_pos & 0x1fu);\n    let lz = f32((cv_packed.packed_pos >> 5u) & 0x1fu);\n    let ly = f32(cv_packed.packed_pos >> 10u) / 1024.0;",
        "let sec = cv_packed.attributes >> 24u;\n    let lx = f32(cv_packed.packed_pos & 0x1fu) + f32((sec & 0x7u) * 16u);\n    let lz = f32((cv_packed.packed_pos >> 5u) & 0x1fu) + f32((sec >> 5u) * 16u);\n    let ly = f32((cv_packed.packed_pos >> 10u) + ((sec >> 3u) & 0x3u) * 16384u) / 1024.0;",
        1,
    );
    for anchor in [
        "let sec = cv_packed.attributes >> 24u;",
        "vec3<f32>(lx, ly, lz) - frame.camera_frac",
    ] {
        assert!(out.contains(anchor), "region WGSL anchor missing: {anchor}");
    }
    out
}

/// The group-3 translucent metadata table the batched translucent pipeline
/// declares: one [`crate::subworld_render::TranslucentSectionGpuMeta`] record
/// per submitted section, selected by `@builtin(instance_index)`.
///
/// `origin_block` is the section's exact integer minimum (`coord * 16`), so the
/// camera-relative decode keeps subtracting an exact `i32` difference from
/// `frame.camera_anchor` at any world coordinate — the per-section
/// `SectionUniforms` this replaces carried the same value. `fade_tint.x` is the
/// chunk fade-in the fragment mixes colour and coverage with, `fade_tint.y` the
/// biome tint strength and `biome_tint` the frame's tint, which is all
/// `terrain_albedo`'s synthetic-palette fallback ever read from the section
/// uniform.
pub const TRANSLUCENT_META_WGSL: &str = r#"
// One per-section record of the group-3 table: `origin_block.xyz` is the
// section's exact integer minimum, `fade_tint.x` the chunk fade-in the
// fragment mixes colour and coverage with, `fade_tint.y` the biome tint
// strength and `biome_tint.rgb` the frame's biome tint.
struct TranslucentSectionMeta {
    origin_block: vec4<i32>,
    fade_tint: vec4<f32>,
    biome_tint: vec4<f32>,
};

@group(3) @binding(0) var<storage, read> translucent_sections: array<TranslucentSectionMeta>;
"#;

/// Clone the packed terrain module into the batched translucent variant.
///
/// The composed pass draws every live translucent section out of the shared
/// [`crate::subworld_render::TranslucentArena`] with one pipeline, one draw
/// uniform and one group-3 metadata table instead of a per-section section
/// uniform, vertex buffer, index buffer and draw. The clone therefore:
///
/// * drops `terrain_vs`, the batch never runs the opaque entry and it is the
///   other reader of the per-section `section` uniform;
/// * rebinds the section's mutable facts — the integer origin, the biome tint —
///   to the group-3 record the vertex stage selects with `instance_index`;
/// * carries the chunk fade as a flat `trans_fade` varying, because the batch
///   shares one draw uniform and vanilla mixes the shaded colour toward the fog
///   colour *and* scales coverage by that fade;
/// * leaves every decode, fluid mapping, lightmap sample, fog term, dynamic
///   light accumulation and blend-relevant arithmetic byte-identical to
///   [`COMPOSITE_TERRAIN_WGSL`], so far-to-near glass and water stay
///   pixel-identical.
///
/// Panics on anchor drift: a silently different translucent decode is a visual
/// parity break, so a loud build failure is the cheaper answer.
pub fn translucent_batched_terrain_wgsl(source: &str) -> String {
    const SECTION_BINDING: &str = "@group(0) @binding(1) var<uniform> section: SectionUniforms;\n";
    const OPAQUE_ENTRY: &str = "@vertex\nfn terrain_vs(in: TerrainVertex) -> TerrainFragment {";
    const OPAQUE_TAIL: &str = "\n}\n\nstruct TranslucentVertex {";
    const TRANSLUCENT_ENTRY: &str =
        "fn terrain_translucent_vs(in: TranslucentVertex) -> TranslucentFragment {";
    const ALBEDO_SIGNATURE: &str =
        "fn terrain_albedo(state_id: u32, tint: u32, rect: vec4<f32>) -> vec3<f32> {";
    const ALBEDO_TINT: &str =
        "mix(vec3<f32>(1.0), section.biome_tint, section.biome_tint_strength)";
    const ALBEDO_CALL: &str = ", tint, sprite.rect)";
    const FRAGMENT_LANES: &str = "    @location(11) sky_light: f32,\n};";
    const FRAGMENT_ENTRY: &str =
        "fn terrain_translucent_fs(in: TranslucentFragment) -> @location(0) vec4<f32> {";
    const ENTRY_TAIL: &str = "    out.sky_light = sky_light;\n    return out;\n}";
    const FRAGMENT_FADE: &str = "clamp(draw.params.x, 0.0, 1.0)";
    for anchor in [
        SECTION_BINDING,
        OPAQUE_ENTRY,
        OPAQUE_TAIL,
        TRANSLUCENT_ENTRY,
        ALBEDO_SIGNATURE,
        ALBEDO_TINT,
        ALBEDO_CALL,
        FRAGMENT_LANES,
        FRAGMENT_ENTRY,
        ENTRY_TAIL,
        FRAGMENT_FADE,
    ] {
        assert!(
            source.contains(anchor),
            "translucent batched WGSL anchor missing: {anchor}"
        );
    }
    // The opaque entry runs from its `@vertex` attribute to the closing brace
    // that precedes `TranslucentVertex`; only that span goes.
    let Some(entry) = source.find(OPAQUE_ENTRY) else {
        panic!("translucent batched WGSL anchor missing: {OPAQUE_ENTRY}");
    };
    let Some(tail_rel) = source[entry..].find(OPAQUE_TAIL) else {
        panic!("translucent batched WGSL anchor missing: {OPAQUE_TAIL}");
    };
    let tail = entry + tail_rel;
    let keep_from = tail + OPAQUE_TAIL.len() - "struct TranslucentVertex {".len();
    let mut out = format!(
        "{}\n\n{}",
        source[..entry].trim_end(),
        &source[keep_from..]
    );
    // The section uniform leaves with `terrain_vs`; the group-3 table takes its
    // place as the per-section state carrier, bound where group 0's section
    // slot used to be.
    out = out.replace(SECTION_BINDING, TRANSLUCENT_META_WGSL);
    // `terrain_albedo` is shared with the opaque entry, so the biome tint it
    // read from the section uniform becomes an explicit argument.
    out = out.replace(
        ALBEDO_SIGNATURE,
        "fn terrain_albedo(\n    state_id: u32,\n    tint: u32,\n    rect: vec4<f32>,\n    biome_tint: vec3<f32>,\n    biome_tint_strength: f32,\n) -> vec3<f32> {",
    );
    out = out.replace(ALBEDO_TINT, "mix(vec3<f32>(1.0), biome_tint, biome_tint_strength)");
    out = out.replace(
        ALBEDO_CALL,
        ", tint, sprite.rect, trans_meta.biome_tint.xyz, trans_meta.fade_tint.y)",
    );
    // The vertex stage selects its own record instead of binding a section
    // uniform, and reads the exact integer origin from it.
    out = out.replace(
        TRANSLUCENT_ENTRY,
        "fn terrain_translucent_vs(\n    in: TranslucentVertex,\n    @builtin(instance_index) instance_index: u32,\n) -> TranslucentFragment {\n    let trans_meta = translucent_sections[instance_index];",
    );
    out = out.replace(
        "`section.origin_i - camera_anchor`",
        "`trans_meta.origin_block.xyz - camera_anchor`",
    );
    out = out.replace(
        "section.origin_i - frame.camera_anchor",
        "trans_meta.origin_block.xyz - frame.camera_anchor",
    );
    out = out.replace(
        ENTRY_TAIL,
        "    out.sky_light = sky_light;\n    out.trans_fade = trans_meta.fade_tint.x;\n    return out;\n}",
    );
    // The per-section chunk fade rides a flat varying: the batch shares one
    // draw uniform, so `draw.params.x` is a batch constant.
    out = out.replace(
        FRAGMENT_LANES,
        "    @location(11) sky_light: f32,\n    // Per-section chunk fade-in, flat so a section's triangles all see the\n    // exact value the per-section draw uniform used to carry.\n    @location(12) @interpolate(flat) trans_fade: f32,\n};",
    );
    let Some(fragment) = out.find(FRAGMENT_ENTRY) else {
        panic!("translucent batched WGSL anchor missing: {FRAGMENT_ENTRY}");
    };
    let fragment_body = out[fragment..].replace(FRAGMENT_FADE, "clamp(in.trans_fade, 0.0, 1.0)");
    out.truncate(fragment);
    out.push_str(&fragment_body);
    for anchor in [
        "section.",
        "@group(0) @binding(1)",
        "var<uniform> section",
    ] {
        assert!(
            !out.contains(anchor),
            "translucent batched WGSL kept a per-section binding: {anchor}"
        );
    }
    assert!(
        out.contains("translucent_sections[instance_index]"),
        "translucent batched WGSL lost the group-3 record lookup"
    );
    out
}

/// Retained structure-of-arrays section bounds for the SIMD batch
/// frustum cull — [`GpuRenderer::cull_live_sections`] resyncs them only
/// when `cull_world_revision` moves (zero repacking on camera-only
/// frames) and feeds them to
/// `megu_core::simd_voxel::batch_aabb_frustum_cull_soa`, which culls 16
/// sections/op on AVX-512, 8 on AVX2, 4 on NEON, 1 on scalar.
#[derive(Default)]
pub(super) struct CullSectionSoa {
    /// `cull_world_revision` the arrays mirror — `None` until the first
    /// sync (an initial `0` would alias the pristine world revision).
    pub(super) revision: Option<u64>,
    /// Drawable-section coords, index-parallel with the bound arrays.
    pub(super) coords: Vec<SectionCoord>,
    pub(super) min_x: Vec<f32>,
    pub(super) min_y: Vec<f32>,
    pub(super) min_z: Vec<f32>,
    pub(super) max_x: Vec<f32>,
    pub(super) max_y: Vec<f32>,
    pub(super) max_z: Vec<f32>,
    /// Bit `i`: `coords[i]` was already rejected before the frustum
    /// verdict (the sub-pixel fast path) — parallel word mask.
    pub(super) pre_culled: Vec<u64>,
    /// Packed per-section visibility words the kernel writes per frame.
    pub(super) visible_bits: Vec<u64>,
    /// Bit `i`: `coords[i]` has a mirrored `section_graphs` entry —
    /// packed during the same revision-gated resync, so the verdict
    /// walk never hashes for graph coverage.
    pub(super) graph_cover_bits: Vec<u64>,
    /// Bit `i`: the per-frame [`GraphCuller`] BFS reached `coords[i]` —
    /// rebuilt each cull miss from the search's `visible` set.
    pub(super) graph_visible_bits: Vec<u64>,
}

/// One portal-flood-reached section resolved to its [`CullSectionSoa`] slot
/// and section-min bound.
///
/// Both inputs are view-independent — the flood key already carries the
/// camera section and the world revision, and the slot table is
/// revision-gated — so the coord→slot `HashMap` probes and the bounds
/// arithmetic happen once per flood instead of once per camera rotation.
/// The per-rotation scatter is then a linear slice scan over eight-byte rows.
#[derive(Clone, Copy, Debug)]
pub(super) struct CullBfsSlot {
    /// Section minimum in blocks, the frustum test's input.
    pub(super) min: [f32; 3],
    /// `CullSectionSoa` slot the section occupies.
    pub(super) slot: u32,
}

/// Retained `(flood key, SoA revision)` cache key for [`CullBfsSlot`] lists.
pub(super) type CullBfsSlotsKey = (Option<(i32, i32, i32, u64)>, Option<u64>);

/// Bitset cull verdicts over the [`CullSectionSoa`] slot order — the
/// cull path writes one bit per verdict instead of paying a SipHash
/// `HashSet` insert per culled coord, and `len` is a running popcount.
/// `contains` resolves the coord's slot through `index_of`, which the
/// revision-gated SoA resync rebuilds alongside the packed bounds.
#[derive(Debug, Default)]
pub struct CullVerdicts {
    /// `index_of[coord] = i` → culled iff `bits[i/64] >> (i % 64) & 1`.
    pub(super) bits: Vec<u64>,
    /// SoA slot per packed coord — only `cull_live_sections` writes it,
    /// always in step with `cull_soa.coords`.
    pub(super) index_of: CoordMap<SectionCoord, u32>,
    /// Popcount of `bits` — the old `HashSet::len` answer, bit-exact.
    pub(super) len: usize,
}

impl CullVerdicts {
    /// Whether `coord` carries a culled verdict — sections outside the
    /// packed SoA are not culled (same as an absent `HashSet` entry).
    pub fn contains(&self, coord: &SectionCoord) -> bool {
        self.index_of
            .get(coord)
            .is_some_and(|&i| self.bits[i as usize / 64] >> (i % 64) & 1 != 0)
    }

    /// Number of culled sections — `culled_sections.len()` parity.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the verdict table is empty — `HashSet::is_empty` parity.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Set-equality against the reference `HashSet<SectionCoord>` shape —
/// kept so parity tests compare verdicts to a scalar replay directly.
impl PartialEq<HashSet<SectionCoord>> for CullVerdicts {
    fn eq(&self, other: &HashSet<SectionCoord>) -> bool {
        self.len == other.len()
            && self.index_of.iter().all(|(coord, &i)| {
                (self.bits[i as usize / 64] >> (i % 64) & 1 != 0) == other.contains(coord)
            })
    }
}

/// Inputs that decide [`GpuRenderer::cull_live_sections`]: the camera's
/// containing section (the [`GraphCuller`] BFS root), the view-projection
/// bit pattern (frustum planes + Hi-Z view-match), the live-section
/// residency/graph revision, and the installed Hi-Z pyramid revision.
/// Identical inputs reuse the retained culled set verbatim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CullCacheKey {
    pub(super) camera_section: (i32, i32, i32),
    pub(super) view_proj_bits: [u32; 16],
    /// Sub-pixel rejection depends on the vertical focal length in
    /// pixels — an identical `view_proj` at a different render height
    /// culls differently, so the key carries the bit pattern.
    pub(super) focal_y_bits: u32,
    pub(super) world_revision: u64,
    pub(super) hiz_revision: u64,
}

/// Inputs that decide whether the pre-recorded opaque-terrain
/// `RenderBundle` still applies: the camera section (facing-cull masks +
/// BFS root), the view-projection bits (frustum + Hi-Z view-match), the
/// residency/graph and Hi-Z revisions, the demo-scene revision, whether
/// any chunk fade is still animating (fade values bake into the recorded
/// draw uniforms), and the active shadow pipeline selection.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct TerrainBundleKey {
    pub(super) camera_section: (i32, i32, i32),
    pub(super) view_proj_bits: [u32; 16],
    pub(super) world_revision: u64,
    pub(super) hiz_revision: u64,
    pub(super) scene_revision: u64,
    pub(super) atlas_epoch: u64,
    pub(super) fades_active: bool,
    pub(super) shadow_active: bool,
    pub(super) shadow_gpu_epoch: u64,
    pub(super) draw_capacity: u64,
    pub(super) target_format: wgpu::TextureFormat,
    /// `lights_epoch` at record time — the per-draw `params2` light
    /// masks baked into the recorded `draw_scratch` stay valid only
    /// while the packed light set is unchanged.
    pub(super) lights_epoch: u64,
}

/// Inputs that decide whether the pre-recorded UI-quad `RenderBundle`
/// still applies: the draw's index count plus the vertex/index buffer
/// identities (capacities only change on reallocation).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct UiBundleKey {
    pub(super) index_count: u32,
    pub(super) vertex_capacity: u64,
    pub(super) index_capacity: u64,
    pub(super) crosshair_index_range: Option<(u32, u32)>,
}

/// Squared distance from `camera` to the center of the 8x4x8-section
/// region rooted at `origin` (region-local section coords × 16 blocks).
pub fn region_center_dist2(origin: [i32; 3], camera: [f32; 3]) -> f32 {
    let center = [
        origin[0] as f32 * EDGE as f32 + (EDGE * 4) as f32,
        origin[1] as f32 * EDGE as f32 + (EDGE * 2) as f32,
        origin[2] as f32 * EDGE as f32 + (EDGE * 4) as f32,
    ];
    (0..3)
        .map(|i| (center[i] - camera[i]) * (center[i] - camera[i]))
        .sum()
}

/// Sort region origins ascending by squared camera distance —
/// front-to-back, so hardware Early-Z/Hi-Z rejects occluded far terrain
/// instead of shading it first.
pub fn sort_regions_front_to_back(origins: &mut [[i32; 3]], camera: [f32; 3]) {
    origins.sort_by_key(|origin| region_center_dist2(*origin, camera).to_bits());
}

/// Arena keys already arrive in origin order. Including the origin in
/// the key preserves stable distance-sort ties without allocating sort
/// storage or recomputing distances during comparisons.
pub(super) fn order_regions(
    order: &mut Vec<(u32, [i32; 3])>,
    origins: impl Iterator<Item = [i32; 3]>,
    camera: [f32; 3],
) {
    order.clear();
    order.extend(origins.map(|origin| (region_center_dist2(origin, camera).to_bits(), origin)));
    order.sort_unstable();
}

/// Positive-vertex (p-vertex) six-plane AABB frustum test, branchless:
/// each plane is tested against the box corner farthest along its
/// normal, so a box is rejected only when it lies *entirely* outside at
/// least one plane — six dot products, zero false negatives. This is the
/// exact contract `SECTION_CULL_WGSL`'s `aabb_in_frustum` implements on
/// the GPU. The per-plane math matches
/// [`megu_core::geom::Frustum::contains_aabb_pvertex`], but `planes` is an
/// arbitrary-length slice (callers and tests pass single planes too), so
/// it cannot be routed through `Frustum`'s fixed `[Plane; 6]`.
pub fn aabb_in_frustum_pvertex(min: [f32; 3], max: [f32; 3], planes: &[[f32; 4]]) -> bool {
    let mut inside = true;
    for &[nx, ny, nz, d] in planes {
        let pos = [
            if nx >= 0.0 { max[0] } else { min[0] },
            if ny >= 0.0 { max[1] } else { min[1] },
            if nz >= 0.0 { max[2] } else { min[2] },
        ];
        inside &= nx * pos[0] + ny * pos[1] + nz * pos[2] + d >= 0.0;
    }
    inside
}

/// 21-bits-per-lane 3D Morton (Z-order) code — a thin re-export of the
/// canonical `megu_core::math_opt_engine::morton3d_encode` SWAR spread,
/// kept under the historical name for embedders. Interleaving keeps
/// spatial neighbours adjacent — the locality-preserving tie-breaker
/// inside one camera-distance ring.
pub fn morton3d(x: u32, y: u32, z: u32) -> u64 {
    morton3d_encode(x, y, z)
}

/// Morton key for a signed section coordinate via the canonical
/// `megu_core::math_opt_engine::morton3d_signed`: each axis clamps to
/// `[-2^20, 2^20 - 1]` and biases by `+2^20`, so every section coord in
/// ±2^20 (±16.7M blocks) maps distinctly and out-of-range coords
/// saturate at the edge instead of wrapping (Z-order is a locality
/// hash, not a comparator).
pub fn section_morton_key(coord: SectionCoord) -> u64 {
    morton3d_signed(coord.0, coord.1, coord.2)
}

/// Vertical focal length in pixels for `camera` over a `height_px`-tall
/// viewport: `f_y = h / (2·tan(fov_y/2))` — the exact `focal_y_px`
/// argument [`projected_sphere_diameter_px`] expects, matching
/// `Camera::projection_matrix`'s `cot(fov_y/2)` scaled to pixels.
/// Non-finite inputs yield a non-finite focal, which the projection
/// helper fails closed to `INFINITY` (never culls).
pub(super) fn camera_focal_y_px(camera: &crate::Camera, height_px: u32) -> f32 {
    let f = 1.0 / (camera.fov_deg.to_radians() * 0.5).tan();
    height_px as f32 * 0.5 * f
}

/// O(1) fast reject for a `EDGE`-sized section whose perspective
/// silhouette falls under half a pixel — it cannot cover any sample
/// point, so skipping it loses no visible fragment. Uses the
/// Mara–McGuire 2013 closed-form [`projected_sphere_diameter_px`]:
/// the silhouette diameter depends only on `‖c_view‖`, so the
/// world-space distance is passed head-on (the helper's
/// camera-inside → `INFINITY` contract still prevents a false reject).
pub fn is_subpixel_section(camera_position: [f32; 3], aabb_min: [f32; 3], focal_y_px: f32) -> bool {
    const SUBPIXEL_THRESHOLD_PX: f32 = 0.5;
    let half = EDGE as f32 * 0.5;
    let center = [aabb_min[0] + half, aabb_min[1] + half, aabb_min[2] + half];
    let distance = (0..3)
        .map(|i| (center[i] - camera_position[i]) * (center[i] - camera_position[i]))
        .sum::<f32>()
        .sqrt();
    // Bounding sphere of the EDGE³ box: half the space diagonal.
    let radius = half * 3.0_f32.sqrt();
    projected_sphere_diameter_px([0.0, 0.0, distance], radius, focal_y_px) < SUBPIXEL_THRESHOLD_PX
}

/// Conservative whole-tile frustum decision driven by
/// [`LipschitzTileClassifier`]: each plane's signed distance
/// `n·p + d` is a linear field with Lipschitz constant `‖n‖`, so one
/// centre sample proves a box "strictly outside" (cull) or "strictly
/// inside" (that plane can never reject it). The Euclidean Lipschitz
/// radius is looser than the exact per-axis support, so a uniform
/// verdict is always safe — only a mixed plane falls through to the
/// exact p-vertex sweep over the un-decided subset.
pub fn section_frustum_visible(min: [f32; 3], planes: &[[f32; 4]]) -> bool {
    let half = EDGE as f64 * 0.5;
    let center = [
        f64::from(min[0]) + half,
        f64::from(min[1]) + half,
        f64::from(min[2]) + half,
    ];
    let half_extents = [half; 3];
    let mut mixed = [[0.0f32; 4]; 8];
    let mut mixed_count = 0usize;
    for &[nx, ny, nz, d] in planes {
        if mixed_count >= mixed.len() {
            break;
        }
        let center_value = f64::from(nx) * center[0]
            + f64::from(ny) * center[1]
            + f64::from(nz) * center[2]
            + f64::from(d);
        let bound = f64::from(nx.mul_add(nx, ny.mul_add(ny, nz * nz)).sqrt());
        match LipschitzTileClassifier::classify_subtile_lipschitz(center_value, bound, half_extents)
        {
            // Strictly outside this plane — provably invisible.
            TileSignDecision::UniformNegative => return false,
            // Strictly inside — this plane can never cull the box.
            TileSignDecision::UniformPositive => {}
            TileSignDecision::MixedRequiresEvaluation => {
                mixed[mixed_count] = [nx, ny, nz, d];
                mixed_count += 1;
            }
        }
    }
    mixed_count == 0 || box_in_frustum(min, &mixed[..mixed_count])
}

/// Opaque submission order for one section: the quantized radial
/// distance ring (16-block bands, nearest first) then the Morton Z-order
/// tie-breaker — front-to-back maximizes hardware Early-Z/Hi-Z rejection
/// while Z-order keeps GPU L2 spatial locality inside each ring.
pub fn opaque_section_sort_key(coord: SectionCoord, camera: [f32; 3]) -> (u32, u64) {
    let half = EDGE as f32 * 0.5;
    let center = [
        coord.0 as f32 * EDGE as f32 + half,
        coord.1 as f32 * EDGE as f32 + half,
        coord.2 as f32 * EDGE as f32 + half,
    ];
    let dist = (0..3)
        .map(|i| (center[i] - camera[i]) * (center[i] - camera[i]))
        .sum::<f32>()
        .sqrt();
    ((dist / EDGE as f32) as u32, section_morton_key(coord))
}

/// Unique emitted-section count over one region's bucket records using
/// the retained `scratch` set (AUDIT-2 H5): cleared in place and reused
/// across regions and frames so the fallback terrain path allocates no
/// per-region `HashSet`. Applies the same `(culled, facing-bucket)`
/// predicate the emit loop uses per record.
pub(super) fn emitted_section_count(
    bucket_records: &[Vec<ArenaDrawRecord>; DIRECTION_BUCKETS],
    culled_sections: &CullVerdicts,
    camera_position: [f32; 3],
    render_meta: &CoordMap<SectionCoord, SectionRenderMetadata>,
    scratch: &mut CoordSet<SectionCoord>,
) -> usize {
    scratch.clear();
    for (bucket, records) in bucket_records.iter().enumerate() {
        for record in records {
            let coord = &record.coord;
            if culled_sections.contains(coord) {
                continue;
            }
            let protrusion = section_protrusion(render_meta, *coord);
            if section_draw_mask(*coord, camera_position, protrusion) >> bucket & 1 != 0 {
                scratch.insert(*coord);
            }
        }
    }
    scratch.len()
}

pub(super) const COMPOSITE_IDENTITY: Mat4 = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

// Append the per-draw uniform at the dynamic offset the pass records.
// `vertex_light` selects the light-map lane: shaped terrain stores its raw
// `(block, sky)` nibbles per vertex, every other lit draw keeps the
// environment/sun model (`params.z` = 0 in the lit WGSL). `clip_keep` is
// the draw's portal half-space ([`portal_half_space_clip_plane`]);
// [`PORTAL_CLIP_DISABLED`] is the vanilla no-clip draw.
#[allow(clippy::too_many_arguments)]
pub(super) fn push_lit_draw(
    draws: &mut Vec<CompositeDrawUniforms>,
    view_proj: &Mat4,
    model: Mat4,
    fade: f32,
    alpha: f32,
    world_light: u32,
    visual: f32,
    vertex_light: bool,
    clip_keep: [f32; 4],
) -> u32 {
    let offset = draws.len() as u32 * DRAW_UNIFORM_STRIDE;
    draws.push(CompositeDrawUniforms {
        mvp: mat4_mul(view_proj, &model),
        model,
        params: [fade, alpha, if vertex_light { 1.0 } else { 0.0 }, 0.0],
        params2: [0.0, 0.0, f32::from_bits(world_light), visual],
        clip_keep,
        _stride_pad: [0.0; 20],
    });
    offset
}

/// Append the per-draw uniform for vanilla's entity auxiliary lane
/// (`params.z = 2` in the lit WGSL): the vertices carry raw `(block, sky)`
/// light *and* keep the cutout atlas sample, which is how
/// `EntityRenderDispatcher.renderFlame` draws flames with `setLight(240)`.
pub(super) fn push_aux_lit_draw(draws: &mut Vec<CompositeDrawUniforms>, view_proj: &Mat4) -> u32 {
    let offset = push_lit_draw(
        draws,
        view_proj,
        COMPOSITE_IDENTITY,
        1.0,
        1.0,
        0,
        0.0,
        true,
        PORTAL_CLIP_DISABLED,
    );
    if let Some(draw) = draws.last_mut() {
        draw.params[2] = 2.0;
    }
    offset
}

/// What one baked-quad phase actually submitted, folded into the renderer's
/// telemetry counters by the caller (the recording phase only borrows `&self`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct BakedBatchCounts {
    /// `multi_draw_indirect` calls issued.
    pub(super) mdi_draws: u64,
    /// Sections submitted through the indirect args buffer.
    pub(super) batched_sections: u64,
    /// Sections submitted one `draw()` at a time out of the staged batch.
    pub(super) direct_draws: u64,
}

/// What the translucent batch actually submitted, folded into the renderer's
/// telemetry counters by the caller (the recording phase only borrows `&self`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct TranslucentBatchCounts {
    /// `multi_draw_indexed_indirect` calls issued.
    pub(super) mdi_draws: u64,
    /// Sections submitted through the indirect args buffer.
    pub(super) batched_sections: u64,
    /// Sections submitted one `draw_indexed()` at a time out of the same batch.
    pub(super) direct_draws: u64,
}

/// Append the per-draw uniform for a baked-quad submission. Positions come
/// from the group-3 arena, so the draw has no vertex buffer; `model` is the
/// section transform for the rare section whose placement is not a pure
/// translation, and the identity for the batched fast path (where the section
/// origin arrives through the group-3 metadata instead). Fade and global alpha
/// always come from that metadata, so both stay at their neutral `1.0` here —
/// `params.w` is unused by the lane.
pub(super) fn push_baked_quad_draw(
    draws: &mut Vec<CompositeDrawUniforms>,
    view_proj: &Mat4,
    model: Mat4,
) -> u32 {
    push_lit_draw(
        draws,
        view_proj,
        model,
        1.0,
        1.0,
        0,
        0.0,
        // Shaped terrain always shades through the raw per-vertex light map.
        true,
        PORTAL_CLIP_DISABLED,
    )
}

/// Append the per-draw uniform for the translucent BER lane
/// (`params.z = 3` in the lit WGSL).
///
/// In that mode each vertex's `packed_albedo` flags byte is vanilla's
/// `FastColor.ARGB32` **alpha** byte rather than material flags, and the
/// fragment stage is unlit — `RenderType.beaconBeam` samples neither the light
/// map nor the dynamic lights. The draw itself runs on the `lit_alpha`
/// pipeline (no depth write, `translucent_transparency` blend), which is
/// `beaconBeam`'s `COLOR_WRITE` shard set.
pub(super) fn push_translucent_ber_draw(draws: &mut Vec<CompositeDrawUniforms>, view_proj: &Mat4) -> u32 {
    let offset = push_lit_draw(
        draws,
        view_proj,
        COMPOSITE_IDENTITY,
        1.0,
        1.0,
        0,
        0.0,
        false,
        PORTAL_CLIP_DISABLED,
    );
    if let Some(draw) = draws.last_mut() {
        draw.params[2] = 3.0;
    }
    offset
}
