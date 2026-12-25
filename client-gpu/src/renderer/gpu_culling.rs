// SPDX-License-Identifier: LGPL-3.0-or-later
//! Hi-Z occlusion culling, GPU-driven indirect cull dispatch, the
//! indirect arg/record buffers, and the frame-P95 upload feedback.

use super::*;

impl GpuRenderer {
    /// Drop the worker-built pyramid when terrain residency shifts; an
    /// embedder-installed pyramid (no `hiz_source_vp`) is the caller's
    /// responsibility and stays.
    pub(in crate::renderer) fn invalidate_hiz(&mut self) {
        if self.hiz_source_vp.is_some() {
            self.hiz_pyramid = None;
            self.hiz_source_vp = None;
            self.hiz_revision += 1;
        }
        self.hiz_dirty = true;
    }

    /// Pull finished worker results: geometry completions are parked for
    /// the pending-upload drain, Hi-Z pyramids install directly.
    pub(in crate::renderer) fn drain_mesh_results(&mut self) {
        let results = &mut self.mesh_result_scratch;
        self.mesh_pool.drain(|result| results.push(result));
        for result in results.drain(..) {
            match result {
                MeshResult::SectionMesh { built } => {
                    // The session's own pool drains `SectionMesh` through
                    // its revision-checked lane; this pool only receives
                    // SectionGeometry/HiZDepth work, so a stray result can
                    // only mean it bypassed the lane's stale check — drop.
                    let _ = built;
                }
                MeshResult::SectionGeometry {
                    coord,
                    packed,
                    geometry,
                    opaque_bucket_ranges,
                    fluid_surface,
                } => {
                    self.bg_mesh_jobs_completed += 1;
                    self.completed_geometry.insert(
                        coord,
                        CompletedSectionGeometry {
                            packed,
                            geometry,
                            opaque_bucket_ranges,
                            fluid_surface,
                        },
                    );
                }
                MeshResult::HiZDepth {
                    view_proj,
                    pyramid,
                    sections,
                } => {
                    // The worker drained the list during quad extraction —
                    // recycle the emptied buffer as the next job's scratch
                    // when it carries more capacity than what's parked.
                    if sections.capacity() > self.hiz_splat_scratch.capacity() {
                        self.hiz_splat_scratch = sections;
                        self.hiz_splat_recycled += 1;
                    }
                    // `hiz_dirty` means residency moved after the job was
                    // submitted — its pyramid may still hold occluders that
                    // no longer exist, so drop it and let the next frame
                    // rebuild from current sections.
                    if let (Some(pyramid), false, false) =
                        (pyramid, self.hiz_manual, self.hiz_dirty)
                    {
                        self.hiz_pyramid = Some(pyramid);
                        self.hiz_source_vp = Some(view_proj);
                        self.hiz_frames_updated += 1;
                        self.hiz_revision += 1;
                    }
                }
            }
        }
        // Drop completions whose pending upload was superseded (a newer
        // packed payload re-queued the section).
        let pending = &self.pending_uploads;
        self.completed_geometry.retain(|coord, done| {
            pending
                .get(coord)
                .is_some_and(|p| Arc::ptr_eq(&p.packed, &done.packed))
        });
    }

    /// Queue the next Hi-Z splat job over this frame's drawn opaque
    /// quads (`self.cull_result` supplies the skip set). Skipped while an
    /// embedder-installed pyramid is active or the installed pyramid
    /// already matches this view and residency.
    ///
    /// Motion gate: when the pyramid is stale for this view, a resplat
    /// only queues if the camera moved by more than
    /// [`HIZ_RESPLAT_EPSILON`] (per-element L∞ on `view_proj`) since the
    /// last submitted job, or [`HIZ_RESPLAT_CADENCE`] frames have passed
    /// — sub-texel jitter keeps the existing pyramid instead of paying a
    /// full-section splat every frame.
    pub(in crate::renderer) fn submit_hiz_job(&mut self, view_proj: &Mat4, camera_position: [f32; 3]) {
        if self.hiz_manual {
            return;
        }
        if !self.hiz_dirty
            && self
                .hiz_source_vp
                .is_some_and(|source| source == *view_proj)
        {
            return;
        }
        let view_moved = self.hiz_submit_vp.is_none_or(|submitted| {
            view_proj
                .iter()
                .flatten()
                .zip(submitted.iter().flatten())
                .any(|(a, b)| (a - b).abs() > HIZ_RESPLAT_EPSILON)
        });
        if !self.hiz_dirty && !view_moved && self.hiz_submit_age < HIZ_RESPLAT_CADENCE {
            self.hiz_submit_age += 1;
            self.hiz_resplat_skips += 1;
            return;
        }
        // Retained scratch: `mem::take` moves the capacity into the job;
        // the worker drains the list and returns it in the result, so
        // steady frames never reallocate the splat section vector.
        let mut sections = std::mem::take(&mut self.hiz_splat_scratch);
        sections.clear();
        for (coord, section) in &self.live_sections {
            if self.cull_result.contains(coord) || section.opaque_index_total == 0 {
                continue;
            }
            let min = [
                coord.0 as f32 * EDGE as f32,
                coord.1 as f32 * EDGE as f32,
                coord.2 as f32 * EDGE as f32,
            ];
            sections.push(HiZSplatSection {
                origin: min,
                positions: section.hiz_positions.clone(),
                bucket_ranges: section.hiz_ranges,
                draw_mask: section_draw_mask(
                    *coord,
                    camera_position,
                    section_protrusion(&self.section_render_meta, *coord),
                ),
            });
        }
        if self.mesh_pool.try_submit(MeshJob::HiZDepth {
            view_proj: *view_proj,
            sections,
        }) {
            self.hiz_dirty = false;
            self.hiz_submit_vp = Some(*view_proj);
            self.hiz_submit_age = 0;
        }
        // A saturated queue drops the job and its buffer with it — the
        // scratch simply reallocates on the next frame's submission.
    }

    /// Windowed P95 of recent rendered-frame intervals, in microseconds —
    /// the input [`ChunkUploadBudget::adapt`] expects. `0.0` on an empty
    /// window reads as "no evidence of stress" and lets the cap regrow.
    /// The selection buffer is retained (`upload_p95_scratch`) — this runs on
    /// every rendered frame.
    pub(in crate::renderer) fn upload_frame_p95_us(&mut self) -> f64 {
        if self.upload_frame_ms.is_empty() {
            return 0.0;
        }
        let samples = &mut self.upload_p95_scratch;
        samples.clear();
        samples.extend(self.upload_frame_ms.iter().copied());
        let rank = (samples.len() * 95).div_ceil(100) - 1;
        let (_, p95, _) = samples.select_nth_unstable_by(rank, f64::total_cmp);
        *p95 * 1_000.0
    }

    /// Refresh `self.cull_result`: sections the composed pass will skip
    /// this frame — the [`GraphCuller`]'s frustum+occlusion result for
    /// graph-covered coords, the plain six-plane frustum test for coords
    /// the world never published a visibility graph for, and — when a Hi-Z
    /// pyramid is installed — the conservative depth test on top of both.
    /// Only sections with drawable indices are considered.
    ///
    /// §4 F3: identical `(camera_section, view_proj bits, world revision,
    /// hiz revision)` inputs replay the cached result in ~0 µs
    /// (`cull_cache_hits += 1`); a miss refills the retained
    /// `cull_result` verdict bits instead of allocating
    /// fresh `HashSet`s every frame.
    pub(in crate::renderer) fn cull_live_sections(&mut self, view_proj: &Mat4, camera_position: [f32; 3], focal_y_px: f32) {
        let camera_section = SectionCoord(
            (camera_position[0] / EDGE as f32).floor() as i32,
            (camera_position[1] / EDGE as f32).floor() as i32,
            (camera_position[2] / EDGE as f32).floor() as i32,
        );
        let mut view_proj_bits = [0u32; 16];
        for (dst, src) in view_proj_bits.iter_mut().zip(view_proj.iter().flatten()) {
            *dst = src.to_bits();
        }
        let key = CullCacheKey {
            camera_section: (camera_section.0, camera_section.1, camera_section.2),
            view_proj_bits,
            focal_y_bits: focal_y_px.to_bits(),
            world_revision: self.cull_world_revision,
            hiz_revision: self.hiz_revision,
        };
        if self.cull_cache_key == Some(key) {
            self.cull_cache_hits += 1;
            self.hiz_culled_sections += self.cull_hiz_count;
            self.subpixel_culled_sections += self.cull_subpixel_count;
            return;
        }
        // Miss: refill the retained verdict table (steady frames keep its
        // capacity, so the recompute allocates nothing).
        let mut culled = std::mem::take(&mut self.cull_result);
        culled.bits.clear();
        culled.len = 0;
        let mut hiz_culled = 0u64;
        let mut subpixel_culled = 0u64;
        if self.live_sections.is_empty() {
            culled.index_of.clear();
        }
        if !self.live_sections.is_empty() {
            let planes = frustum_planes_from_view_proj(view_proj);
            // One zero-alloc portal BFS per flood over the mirrored
            // visibility set (`bfs_scratch`/`bfs_out` keep their
            // allocations). Coords absent from the snapshot (mesh-only
            // worlds) are treated as unreachable. The BFS's fail-closed
            // protrusion scan additionally reveals any section whose
            // declared `max_protrusion_blocks` can bridge into visible
            // space — an overhanging model can never pop out behind
            // sealed portals.
            let has_graphs = !self.section_graphs.is_empty();
            if has_graphs {
                let camera_key = SectionKey {
                    dim: DimIndex::OVERWORLD,
                    cx: camera_section.0,
                    sy: camera_section.1,
                    cz: camera_section.2,
                };
                // The flood is view-independent by construction (see
                // `meta`), so only the camera section and the world
                // revision can change its answer — a camera rotation
                // reuses `bfs_out` verbatim instead of re-flooding.
                let flood_key = (
                    camera_section.0,
                    camera_section.1,
                    camera_section.2,
                    self.cull_world_revision,
                );
                if self.cull_flood_key == Some(flood_key) {
                    self.cull_flood_reuses += 1;
                } else {
                    let graphs = &self.section_graphs;
                    let render_meta = &self.section_render_meta;
                    // `meta` is the flood's node lookup: an absent graph
                    // means unloaded, and unloaded nodes never propagate.
                    // The frustum is deliberately *not* consulted here.
                    // Vanilla keeps `SectionOcclusionGraph` complete for a
                    // 360° neighbourhood and applies the frustum only while
                    // listing (`addSectionsInFrustum`), so a section whose
                    // only portal path leaves and re-enters the view stays
                    // reachable. Gating expansion on the frustum instead
                    // makes reachability view-dependent, which silently
                    // drops that geometry from the verdict. The listing
                    // scatter below still applies the frustum exactly once.
                    let meta = |key: SectionKey| -> Option<SectionRenderMetadata> {
                        let coord = SectionCoord(key.cx, key.sy, key.cz);
                        if key == camera_key {
                            // The camera seed expands unconditionally —
                            // open air when no graph covers it.
                            let mut m = render_meta.get(&coord).copied().unwrap_or_default();
                            m.vis_bits = graphs
                                .get(&coord)
                                .map_or(SectionVisBits::ALL, |g| g.vis_bits());
                            return Some(m);
                        }
                        let graph = graphs.get(&coord)?;
                        let mut m = render_meta.get(&coord).copied().unwrap_or_default();
                        m.vis_bits = graph.vis_bits();
                        Some(m)
                    };
                    bfs_visible_sections(
                        camera_key,
                        meta,
                        BFS_PROTRUSION_SCAN_BLOCKS,
                        &mut self.bfs_scratch,
                        &mut self.bfs_out,
                    );
                    self.cull_flood_key = Some(flood_key);
                }
            } else {
                self.bfs_out.clear();
                self.cull_flood_key = None;
            }
            // A worker-built pyramid only applies to the exact view it was
            // splatted with — a stale camera can't false-cull. Embedder
            // pyramids (`hiz_source_vp == None`) always apply.
            let hiz_rows = match self.hiz_source_vp {
                Some(source) if source == *view_proj => Some(view_proj_row_major(view_proj)),
                Some(_) => None,
                None => self
                    .hiz_pyramid
                    .as_ref()
                    .map(|_| view_proj_row_major(view_proj)),
            };
            // Revision-gated SoA resync: only a residency change repacks
            // the retained bounds — a camera-only frame reuses them
            // verbatim (zero allocation, zero map walk). The same pass
            // rebuilds the coord→slot index the verdicts hash through and
            // the graph-coverage mask, so the per-frame verdict walk is
            // pure word ops with zero lookups.
            if self.cull_soa.revision != Some(self.cull_world_revision) {
                let edge = EDGE as f32;
                let soa = &mut self.cull_soa;
                soa.coords.clear();
                soa.min_x.clear();
                soa.min_y.clear();
                soa.min_z.clear();
                soa.max_x.clear();
                soa.max_y.clear();
                soa.max_z.clear();
                soa.graph_cover_bits.clear();
                culled.index_of.clear();
                for (coord, section) in self.live_sections.iter() {
                    if section.opaque_index_total == 0
                        && section.terrain.translucent_index_count == 0
                    {
                        continue;
                    }
                    let index = soa.coords.len() as u32;
                    culled.index_of.insert(*coord, index);
                    let min = [
                        coord.0 as f32 * edge,
                        coord.1 as f32 * edge,
                        coord.2 as f32 * edge,
                    ];
                    soa.coords.push(*coord);
                    soa.min_x.push(min[0]);
                    soa.min_y.push(min[1]);
                    soa.min_z.push(min[2]);
                    soa.max_x.push(min[0] + edge);
                    soa.max_y.push(min[1] + edge);
                    soa.max_z.push(min[2] + edge);
                }
                let cover_words = soa.coords.len().div_ceil(64);
                soa.graph_cover_bits.resize(cover_words, 0);
                for &coord in self.section_graphs.keys() {
                    if let Some(&i) = culled.index_of.get(&coord) {
                        soa.graph_cover_bits[i as usize / 64] |= 1_u64 << (i % 64);
                    }
                }
                soa.revision = Some(self.cull_world_revision);
                self.cull_soa_resyncs += 1;
            }
            let hiz_pyramid = self.hiz_pyramid.as_ref();
            let soa = &mut self.cull_soa;
            let n = soa.coords.len();
            let words = n.div_ceil(64);
            // Scatter the BFS-reachable set into the per-slot mask. The
            // flood's answer and the SoA slot table are both
            // view-independent (`cull_flood_key` already carries the camera
            // section and world revision, and the slots are
            // revision-gated), so each reached coord resolves to its slot and
            // section-min bound exactly once per flood. A camera rotation
            // then re-scatters from a flat eight-byte-row slice: zero
            // `HashMap` probes, zero allocations.
            // `visible`-list parity with the old search: only renderable
            // sections in the frustum count as graph-visible.
            soa.graph_visible_bits.clear();
            soa.graph_visible_bits.resize(words, 0);
            let bfs_slots_key = (self.cull_flood_key, soa.revision);
            if self.cull_bfs_slots_key != Some(bfs_slots_key) {
                let mut slots = std::mem::take(&mut self.cull_bfs_slots);
                slots.clear();
                for &key in &self.bfs_out {
                    let coord = SectionCoord(key.cx, key.sy, key.cz);
                    let Some(graph) = self.section_graphs.get(&coord) else {
                        continue;
                    };
                    if !graph.renderable {
                        continue;
                    }
                    let Some(&slot) = culled.index_of.get(&coord) else {
                        continue;
                    };
                    slots.push(CullBfsSlot {
                        min: [
                            coord.0 as f32 * EDGE as f32,
                            coord.1 as f32 * EDGE as f32,
                            coord.2 as f32 * EDGE as f32,
                        ],
                        slot,
                    });
                }
                self.cull_bfs_slots = slots;
                self.cull_bfs_slots_key = Some(bfs_slots_key);
                self.cull_bfs_slot_rebuilds += 1;
            }
            self.cull_bfs_slot_scans += 1;
            for bfs_slot in &self.cull_bfs_slots {
                if box_in_frustum(bfs_slot.min, &planes) {
                    soa.graph_visible_bits[bfs_slot.slot as usize / 64] |=
                        1_u64 << (bfs_slot.slot % 64);
                }
            }
            soa.pre_culled.clear();
            soa.pre_culled.resize(words, 0);
            // O(1) sub-pixel reject ahead of every other test — same
            // precedence as the old loop: a section whose bounding sphere
            // projects under half a pixel covers no sample point, and a
            // distance-only check can never false-cull a near or
            // camera-enclosing section.
            for i in 0..n {
                let min = [soa.min_x[i], soa.min_y[i], soa.min_z[i]];
                if is_subpixel_section(camera_position, min, focal_y_px) {
                    soa.pre_culled[i / 64] |= 1_u64 << (i % 64);
                    subpixel_culled += 1;
                }
            }
            // The SIMD batch frustum cull — 16 sections/op on AVX-512,
            // 8 on AVX2, 4 on NEON, 1 on scalar — replacing the old
            // per-section `section_frustum_visible` calls. The kernel's
            // positive-vertex verdict is bit-identical (same planes,
            // same min/max bounds).
            soa.visible_bits.clear();
            soa.visible_bits.resize(words, 0);
            megu_core::simd_voxel::batch_aabb_frustum_cull_soa(
                &soa.min_x,
                &soa.min_y,
                &soa.min_z,
                &soa.max_x,
                &soa.max_y,
                &soa.max_z,
                &planes,
                &mut soa.visible_bits,
            );
            // Hi-Z runs before the frustum verdict — same precedence as
            // the old per-section loop, so a view-matched pyramid's
            // occlusion report and the `hiz_culled` accounting stay
            // bit-identical (a rejected lane never reaches the
            // graph/frustum check at all). `pre_culled` doubles as the
            // hiz-rejected mask after this pass.
            if let (Some(hiz), Some(rows)) = (hiz_pyramid, &hiz_rows) {
                for w in 0..words {
                    let rem = n - w * 64;
                    let valid = if rem >= 64 {
                        u64::MAX
                    } else {
                        (1_u64 << rem) - 1
                    };
                    let mut pending = !soa.pre_culled[w] & valid;
                    while pending != 0 {
                        let i = w * 64 + pending.trailing_zeros() as usize;
                        pending &= pending - 1;
                        if hiz.cull_world_aabb(
                            rows,
                            [soa.min_x[i], soa.min_y[i], soa.min_z[i]],
                            [soa.max_x[i], soa.max_y[i], soa.max_z[i]],
                        ) {
                            soa.pre_culled[w] |= 1_u64 << (i % 64);
                            hiz_culled += 1;
                        }
                    }
                }
            }
            // The verdict is pure word logic — no per-coord hashing:
            //   culled = pre_culled
            //          | (graph-covered AND not BFS-visible)
            //          | (not graph-covered AND not frustum-visible)
            // Graph-covered coords take the BFS verdict (a BFS-reached
            // section survives even a frustum miss — the rescue case);
            // coords without a graph take the kernel's frustum bit.
            culled.bits.resize(words, 0);
            for w in 0..words {
                let rem = n - w * 64;
                let valid = if rem >= 64 {
                    u64::MAX
                } else {
                    (1_u64 << rem) - 1
                };
                let cover = soa.graph_cover_bits[w];
                let verdict = (soa.pre_culled[w]
                    | (cover & !soa.graph_visible_bits[w])
                    | (!cover & !soa.visible_bits[w]))
                    & valid;
                culled.bits[w] = verdict;
                culled.len += verdict.count_ones() as usize;
            }
        }
        self.hiz_culled_sections += hiz_culled;
        self.subpixel_culled_sections += subpixel_culled;
        self.cull_hiz_count = hiz_culled;
        self.cull_subpixel_count = subpixel_culled;
        self.cull_cache_key = Some(key);
        self.cull_result = culled;
    }

    /// The lazily-created GPU Hi-Z pyramid + section culler (audit V4),
    /// (re)built when `width`x`height` changes. Callers record a pyramid
    /// build (`build_from_depth` against [`Self::frame_depth_view`] or
    /// `build_from_r32`) through the returned handle before
    /// [`Self::gpu_cull_live_sections`] dispatches the cull pass.
    pub fn gpu_hiz_culler(&mut self, width: u32, height: u32) -> &mut GpuHizCuller {
        let stale = self
            .gpu_hiz
            .as_ref()
            .is_some_and(|hiz| hiz.resolution() != (width, height));
        if stale || self.gpu_hiz.is_none() {
            self.gpu_hiz = Some(GpuHizCuller::new(
                &self.ctx.device,
                width,
                height,
                self.ctx.pipeline_cache(),
            ));
            self.gpu_hiz_frame_vp = None;
        }
        self.gpu_hiz.as_mut().expect("gpu hiz created")
    }

    /// The frame depth view, when a depth attachment exists — the
    /// production source for [`GpuHizCuller::build_from_depth`].
    pub fn frame_depth_view(&self) -> Option<&wgpu::TextureView> {
        self.depth_view.as_ref()
    }

    /// Rebuild the GPU Hi-Z pyramid from the frame depth buffer at its
    /// current resolution — the per-frame step between the opaque pass
    /// and [`Self::gpu_cull_live_sections`]. Returns `false` until a
    /// depth attachment exists.
    ///
    /// The submit-and-build convenience wrapper over
    /// `encode_gpu_hiz_build`: the composed encoders use the `encode`
    /// form so the build lands in their own encoder, while this one is the
    /// standalone entry the zero-bloat GPU path test drives. Kept public for
    /// that contract rather than deleted as an unused wrapper.
    pub fn gpu_hiz_build_from_frame_depth(&mut self) -> bool {
        if self.depth_view.is_none() {
            return false;
        }
        let device = &self.ctx.device;
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("gpu-hiz-frame-build"),
        });
        let built = self.encode_gpu_hiz_build(&mut encoder);
        self.ctx.queue.submit([encoder.finish()]);
        built
    }

    /// GPU compute section cull over every drawable live section: packs
    /// `SectionGpuRecord`s from `live_sections`, dispatches
    /// `SECTION_CULL_WGSL` against the already-built pyramid and returns
    /// the coords the GPU proves invisible — the same contract
    /// [`Self::cull_result`] carries. With no built pyramid this returns
    /// empty (a zero-initialised pyramid can never produce a false cull).
    ///
    /// Kept public as the standalone counterpart of the composed encoder's
    /// call for the same reason as
    /// [`Self::gpu_hiz_build_from_frame_depth`]: it is the entry the GPU
    /// zero-bloat path test drives end to end.
    pub fn gpu_cull_live_sections(
        &mut self,
        view_proj: &Mat4,
        camera_position: [f32; 3],
    ) -> Vec<SectionCoord> {
        let (mip_count, (hiz_w, hiz_h)) = match &self.gpu_hiz {
            Some(hiz) if hiz.pyramid_ready() => (hiz.mip_count(), hiz.resolution()),
            _ => return Vec::new(),
        };
        let edge = EDGE as f32;
        let mut coords = Vec::new();
        let mut records = Vec::new();
        for (coord, section) in self.live_sections.iter() {
            if section.opaque_index_total == 0 && section.terrain.translucent_index_count == 0 {
                continue;
            }
            let min = [
                coord.0 as f32 * edge,
                coord.1 as f32 * edge,
                coord.2 as f32 * edge,
            ];
            coords.push(*coord);
            records.push(SectionGpuRecord {
                aabb_min: [min[0], min[1], min[2], 0.0],
                aabb_max: [min[0] + edge, min[1] + edge, min[2] + edge, 0.0],
                index_count: section.opaque_index_total,
                first_index: 0,
                base_vertex: 0,
                first_instance: 0,
                _pad: [0; 4],
            });
        }
        if records.is_empty() {
            return Vec::new();
        }
        let count = records.len() as u32;
        let uniforms = CullUniforms {
            view_proj: *view_proj,
            hiz_view_proj: self.gpu_hiz_frame_vp.unwrap_or(*view_proj),
            planes: frustum_planes_from_view_proj(view_proj),
            camera_pos: [
                camera_position[0],
                camera_position[1],
                camera_position[2],
                0.0,
            ],
            params: [hiz_w as f32, hiz_h as f32, mip_count as f32, count as f32],
        };
        let device = &self.ctx.device;
        let uniforms_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gpu-cull-uniforms"),
            size: std::mem::size_of::<CullUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.ctx
            .queue
            .write_buffer(&uniforms_buf, 0, bytemuck::bytes_of(&uniforms));
        let sections_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gpu-cull-sections"),
            size: (records.len() * std::mem::size_of::<SectionGpuRecord>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.ctx
            .queue
            .write_buffer(&sections_buf, 0, bytemuck::cast_slice(&records));
        let args_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gpu-cull-args"),
            size: (records.len() * std::mem::size_of::<IndirectArgs>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let stats_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gpu-cull-stats"),
            size: std::mem::size_of::<CullStats>() as u64,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.ctx
            .queue
            .write_buffer(&stats_buf, 0, bytemuck::bytes_of(&CullStats::default()));
        let masks_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gpu-cull-masks"),
            size: (records.len() * 4) as u64,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("gpu-section-cull"),
        });
        let culler = self.gpu_hiz.as_mut().expect("gpu hiz ready");
        culler.encode_cull(
            device,
            &mut encoder,
            &uniforms_buf,
            &sections_buf,
            &args_buf,
            &stats_buf,
            &masks_buf,
            count,
        );
        self.ctx.queue.submit([encoder.finish()]);
        // Blocking readback: the render path consumes culled coords
        // one frame after the dispatch (same latency the CPU Hi-Z path
        // tolerates), so a synchronous map is acceptable here.
        let size = (records.len() * std::mem::size_of::<IndirectArgs>()) as u64;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gpu-cull-readback"),
            size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("gpu-cull-readback"),
        });
        encoder.copy_buffer_to_buffer(&args_buf, 0, &readback, 0, size);
        self.ctx.queue.submit([encoder.finish()]);
        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
        let _ = device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(GPU_READBACK_TIMEOUT),
        });
        let mapped = rx
            .recv_timeout(GPU_READBACK_TIMEOUT)
            .ok()
            .and_then(|r| r.ok())
            .and_then(|_| slice.get_mapped_range().ok())
            .map(|view| view.to_vec());
        readback.unmap();
        let Some(bytes) = mapped else {
            return Vec::new();
        };
        let args: &[IndirectArgs] = bytemuck::cast_slice(&bytes);
        let culled: Vec<SectionCoord> = coords
            .iter()
            .zip(args.iter())
            .filter_map(|(coord, arg)| (arg.instance_count == 0).then_some(*coord))
            .collect();
        self.gpu_hiz_cull_calls += 1;
        self.gpu_hiz_culled += culled.len() as u64;
        culled
    }

    /// Whether the adapter proves `DownlevelFlags::INDIRECT_EXECUTION` —
    /// required for `draw_indexed_indirect`/`multi_draw_indexed_indirect`.
    pub fn indirect_execution_supported(&self) -> bool {
        self.indirect_execution_supported
    }

    /// Enable/disable the GPU-driven opaque arena path. When enabled and
    /// the adapter proves `INDIRECT_EXECUTION`, the composed pass lazily
    /// builds `gpu_hiz`, culls every committed arena section into an
    /// indirect args buffer, and submits the draws straight from GPU
    /// memory — the CPU never reads the args back. Chunk fades keep the
    /// CPU path (they need per-section uniforms).
    pub fn set_gpu_indirect_enabled(&mut self, enabled: bool) {
        self.gpu_indirect_enabled = enabled;
    }

    /// Feed one real frame-cost P95 observation (milliseconds) into the
    /// upload budget's adaptive controller — the render/governor loop's
    /// live feedback edge. [`Self::begin_render_upload_frame`] feeds the
    /// renderer's own measured render-interval window while no external
    /// feed exists; this call is the windowed/embedder edge and latches
    /// [`Self::external_p95_feed`], after which the external WORK-time P95
    /// owns `adapt` (the internal interval is vsync-quantized).
    pub fn observe_frame_p95_ms(&mut self, p95_ms: f64) {
        self.upload_budget.adapt(p95_ms * 1_000.0);
        self.upload_budget_p95_observations += 1;
        self.external_p95_feed = true;
    }

    /// The render-interval P95 [`Self::begin_render_upload_frame`] last
    /// measured, in microseconds (`0.0` before the first interval) —
    /// diagnostic only: it is vsync-quantized like the frame period, so
    /// the windowed upload budgets consume the session's frame-WORK P95
    /// through [`Self::observe_frame_p95_ms`] instead.
    pub fn last_upload_frame_p95_us(&self) -> f64 {
        self.last_upload_frame_p95_us
    }

    /// Frame-P95 observations fed through the upload-budget edges —
    /// the internal render-interval measurement (headless/embedder
    /// loops) or [`Self::observe_frame_p95_ms`] (windowed feeds).
    pub fn upload_budget_p95_observations(&self) -> u64 {
        self.upload_budget_p95_observations
    }

    /// Record coords in args-buffer order for the last GPU indirect
    /// frame — the readback mapping for verification tests.
    pub fn gpu_indirect_record_coords(&self) -> &[SectionCoord] {
        self.gpu_indirect
            .as_ref()
            .map_or(&[][..], |b| b.record_coords.as_slice())
    }

    /// The persistent GPU-written indirect args buffer (`None` until the
    /// first indirect frame) — exposed for test/verification readback.
    pub fn gpu_indirect_args_buffer(&self) -> Option<&wgpu::Buffer> {
        self.gpu_indirect.as_ref().map(|b| &b.args)
    }

    /// Test/verification readback of one region arena's vertex buffer
    /// plus `(vertex_high_water, flushed_vertex_len, vertex_capacity)`.
    #[doc(hidden)]
    pub fn debug_region_arena_vertex_buffer(
        &self,
        origin: [i32; 3],
    ) -> Option<(&wgpu::Buffer, u32, u32, usize)> {
        self.region_arenas.get(&origin).map(|a| {
            (
                &a.vertex_buffer,
                a.vertex_high_water,
                a.flushed_vertex_len,
                a.vertex_capacity,
            )
        })
    }

    /// Grow the persistent indirect buffers to `capacity` section
    /// records (powers of two; steady-state frames never reallocate).
    fn ensure_gpu_indirect_capacity(&mut self, capacity: usize) {
        let needs = self
            .gpu_indirect
            .as_ref()
            .is_none_or(|b| b.capacity < capacity);
        if !needs {
            return;
        }
        let capacity = capacity.next_power_of_two().max(16);
        let device = &self.ctx.device;
        self.gpu_indirect = Some(GpuIndirectBuffers {
            sections: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("gpu-indirect-sections"),
                size: (capacity * std::mem::size_of::<SectionGpuRecord>()) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            args: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("gpu-indirect-args"),
                size: (capacity * std::mem::size_of::<IndirectArgs>()) as u64,
                usage: wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::INDIRECT
                    | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }),
            stats: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("gpu-indirect-stats"),
                size: std::mem::size_of::<CullStats>() as u64,
                usage: wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_SRC
                    | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            masks: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("gpu-indirect-masks"),
                size: (capacity * 4) as u64,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            }),
            uniforms: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("gpu-indirect-uniforms"),
                size: std::mem::size_of::<CullUniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            capacity,
            record_coords: Vec::new(),
            // A fresh (empty) shadow diffs fully dirty, so a
            // grow-realloc uploads the whole record pack in one span.
            record_shadow: Vec::new(),
            packed_world_revision: u64::MAX,
            packed_camera_section: [i32::MIN; 3],
            packed_morton: false,
            cached_runs: Vec::new(),
            cached_count: 0,
        });
    }

    /// Prepare this frame's GPU-driven opaque submission into `encoder`:
    /// pack every committed arena slot into `SectionGpuRecord`s —
    /// regions front-to-back, each region's sections ordered by
    /// camera-distance ring + Morton Z-order — upload them, then
    /// dispatch `SECTION_CULL_WGSL` so the GPU writes `instance_count`
    /// 0/1 straight into the args buffer the opaque pass consumes (zero
    /// CPU readback). Returns `false` when the path is unavailable: flag
    /// off, no `INDIRECT_EXECUTION`, or no committed arena geometry.
    /// Hi-Z occlusion arms only while the pyramid was built under this
    /// exact view-projection — a camera cut or frame 0 dispatches with
    /// `params.z == 0` and never false-culls through stale depth.
    pub(in crate::renderer) fn encode_gpu_indirect_cull(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view_proj: &Mat4,
        camera_position: [f32; 3],
    ) -> bool {
        if !self.gpu_indirect_enabled || !self.indirect_execution_supported {
            return false;
        }
        let edge = EDGE as f32;
        let cam_section = [
            (camera_position[0] / edge).floor() as i32,
            (camera_position[1] / edge).floor() as i32,
            (camera_position[2] / edge).floor() as i32,
        ];
        // Steady-residency fast path: when neither arena residency nor camera
        // section nor sort policy changed, reuse the already-uploaded GPU
        // `SectionGpuRecord` buffer & runs directly — 0 Vec allocs, 0 sorts,
        // 0 record-shadow memcmp, and 0 `sections` write_buffer bytes!
        let fast_hit = self.gpu_indirect.as_ref().is_some_and(|b| {
            b.cached_count > 0
                && b.packed_world_revision == self.cull_world_revision
                && b.packed_camera_section == cam_section
                && b.packed_morton == self.morton_order_enabled
        });
        if fast_hit {
            self.gpu_indirect_record_uploads_skipped += 1;
        } else {
            self.pack_gpu_indirect_regions(camera_position);
            let count = self.gpu_indirect_record_scratch.len();
            if count == 0 {
                return false;
            }
            self.ensure_gpu_indirect_capacity(count);
            let buffers = self.gpu_indirect.as_mut().expect("capacity ensured");
            buffers
                .record_coords
                .clone_from(&self.gpu_indirect_coord_scratch);
            // Differential record upload: diff the pack against the shadow
            // of the last uploaded copy — an identical frame costs zero
            // `write_buffer` calls, a residency change costs only the
            // coalesced dirty spans, a grow-realloc (fresh shadow) costs one
            // full-slice write.
            let (span_writes, span_bytes) = write_indirect_record_diff(
                &self.ctx.queue,
                &buffers.sections,
                &mut buffers.record_shadow,
                &self.gpu_indirect_record_scratch,
            );
            if span_writes == 0 {
                self.gpu_indirect_record_uploads_skipped += 1;
            }
            self.gpu_indirect_record_uploads += span_writes;
            self.gpu_indirect_record_bytes_uploaded += span_bytes;
            buffers.packed_world_revision = self.cull_world_revision;
            buffers.packed_camera_section = cam_section;
            buffers.packed_morton = self.morton_order_enabled;
            std::mem::swap(&mut buffers.cached_runs, &mut self.gpu_indirect_run_scratch);
            buffers.cached_count = count as u32;
        }
        self.dispatch_gpu_indirect_cull(encoder, view_proj, camera_position);
        true
    }

    fn pack_gpu_indirect_regions(&mut self, camera_position: [f32; 3]) {
        let records = &mut self.gpu_indirect_record_scratch;
        let record_coords = &mut self.gpu_indirect_coord_scratch;
        records.clear();
        record_coords.clear();
        let runs = &mut self.gpu_indirect_run_scratch;
        runs.clear();
        let slots = &mut self.gpu_indirect_slot_scratch;
        let order = &mut self.composite.frame_scratch.region_order;
        order_regions(order, self.region_arenas.keys().copied(), camera_position);
        for &(_, origin) in order.iter() {
            let arena = &self.region_arenas[&origin];
            if arena.draw_empty() {
                continue;
            }
            // `pending_vertex_writes` keys are staged but not yet on the
            // GPU — their args would index unwritten vertex memory.
            if let Some(run) = pack_region_indirect_records(
                origin,
                &arena.slots,
                &arena.pending_vertex_writes,
                camera_position,
                self.morton_order_enabled,
                slots,
                record_coords,
                records,
            ) {
                runs.push(run);
            }
        }
    }

    fn dispatch_gpu_indirect_cull(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view_proj: &Mat4,
        camera_position: [f32; 3],
    ) {
        let Some(indirect) = self.gpu_indirect.as_ref() else {
            return;
        };
        let count = indirect.cached_count;
        // Arm temporal Hi-Z occlusion whenever a built pyramid and its
        // matching `hiz_view_proj` exist (including moving frames: the cull
        // shader projects AABBs with `hiz_view_proj` conservatively while
        // keeping frustum culling on the current `view_proj`).
        let hiz_vp = self.gpu_hiz_frame_vp;
        let occlusion_armed = self.gpu_hiz.as_ref().is_some_and(|hiz| hiz.pyramid_ready())
            && hiz_vp.is_some();
        let (depth_w, depth_h) = self.depth_size;
        let (hiz_w, hiz_h, mip_count) = {
            let culler = self.gpu_hiz_culler(depth_w, depth_h);
            (
                culler.resolution().0,
                culler.resolution().1,
                culler.mip_count(),
            )
        };
        let uniforms = CullUniforms {
            view_proj: *view_proj,
            hiz_view_proj: hiz_vp.unwrap_or(*view_proj),
            planes: frustum_planes_from_view_proj(view_proj),
            camera_pos: [
                camera_position[0],
                camera_position[1],
                camera_position[2],
                0.0,
            ],
            params: [
                hiz_w as f32,
                hiz_h as f32,
                if occlusion_armed {
                    mip_count as f32
                } else {
                    0.0
                },
                count as f32,
            ],
        };
        let Some(buffers) = self.gpu_indirect.as_ref() else {
            return;
        };
        self.ctx
            .queue
            .write_buffer(&buffers.uniforms, 0, bytemuck::bytes_of(&uniforms));
        self.ctx
            .queue
            .write_buffer(&buffers.stats, 0, bytemuck::bytes_of(&CullStats::default()));
        let Some(culler) = self.gpu_hiz.as_mut() else {
            return;
        };
        culler.cull_sections_into_indirect_buffer(
            &self.ctx.device,
            encoder,
            &buffers.uniforms,
            &buffers.sections,
            &buffers.args,
            &buffers.stats,
            &buffers.masks,
            count,
        );
        self.gpu_indirect_sections_submitted += u64::from(count);
    }

    /// Record the Hi-Z pyramid build into `encoder` — the caller orders
    /// it after the pass that wrote `depth_view`. Returns `false` until
    /// a depth attachment exists.
    pub(in crate::renderer) fn encode_gpu_hiz_build(&mut self, encoder: &mut wgpu::CommandEncoder) -> bool {
        if self.depth_view.is_none() {
            return false;
        }
        let (width, height) = self.depth_size;
        {
            let _ = self.gpu_hiz_culler(width, height);
        }
        let Some(culler) = self.gpu_hiz.as_mut() else {
            return false;
        };
        let Some(view) = self.depth_view.as_ref() else {
            return false;
        };
        culler.build_from_depth(&self.ctx.device, encoder, view);
        self.gpu_hiz_pyramid_builds += 1;
        true
    }

    /// Install or clear the Hi-Z occlusion pyramid consulted by the
    /// composed world pass (`None` keeps the conservative graph/frustum
    /// path). An embedder-installed pyramid pauses the automatic worker
    /// rebuild until `set_hiz_pyramid(None)` hands control back.
    pub fn set_hiz_pyramid(&mut self, pyramid: Option<HiZPyramid>) {
        self.hiz_manual = pyramid.is_some();
        self.hiz_source_vp = None;
        self.hiz_pyramid = pyramid;
        self.hiz_revision += 1;
    }

    /// The installed Hi-Z pyramid, if any.
    pub fn hiz_pyramid(&self) -> Option<&HiZPyramid> {
        self.hiz_pyramid.as_ref()
    }

    /// The coords the most recent CPU cull recompute (or cache hit)
    /// marked invisible — the same verdicts the composed pass skips.
    pub fn culled_sections(&self) -> &CullVerdicts {
        &self.cull_result
    }
}
