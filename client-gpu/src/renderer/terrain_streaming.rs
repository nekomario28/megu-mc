// SPDX-License-Identifier: LGPL-3.0-or-later
//! Live section upload/install, shaped terrain, external-section sync,
//! region arenas, and the upload-budget/compute-strategy accounting.

use super::*;

use megu_client_mesh::{FaceVisibility, LAVA, WATER};

/// `PackedVertex.attributes` bit lanes `client-port::packed::pack_quad` writes:
/// bits 13..15 hold the quad's `Layer`, bits 15..17 its `fluid_kind`.
const ATTR_LAYER_SHIFT: u32 = 13;
const ATTR_FLUID_SHIFT: u32 = 15;
const ATTR_LANE_MASK: u32 = 0x3;

/// The `state_sprites` row a fluid face must resolve its sprite from, given the
/// vertex's `Layer`/`fluid_kind` pair.
///
/// `rows` is `(water, lava)` — [`GpuRenderer::water_fluid_state_id`] and
/// [`GpuRenderer::lava_fluid_state_id`], the rows
/// [`GpuRenderer::set_block_state_face_sprites`] appended past the last block
/// state. `None` means "leave the host block's id alone": either the vertex is
/// not a fluid face, or the loaded atlas never supplied that fluid's sheets, in
/// which case the previous behaviour (the cell's block sprite) is all that is
/// available.
fn fluid_state_row(layer: u32, fluid_kind: u32, rows: [Option<u32>; 2]) -> Option<u32> {
    if layer != Layer::Fluid as u32 {
        return None;
    }
    if fluid_kind == u32::from(WATER) {
        rows[0]
    } else if fluid_kind == u32::from(LAVA) {
        rows[1]
    } else {
        None
    }
}

/// [`fluid_state_row`] for an unpacked `Quad` on the shaped-terrain path.
fn quad_fluid_state_row(quad: &Quad, rows: [Option<u32>; 2]) -> Option<u32> {
    fluid_state_row(quad.layer as u32, u32::from(quad.fluid_kind), rows)
}

/// Load every `Layer::Fluid` vertex's `state_id` with its own fluid's row.
///
/// Vanilla `LiquidBlockRenderer` resolves a fluid face's sprite from the
/// `FluidState` (`getBlockSprite(FluidState)`), never from the block the cell
/// holds, so a waterlogged seagrass, kelp, sugar cane or bubble column paints
/// `block/water_still` / `block/water_flow` on its water surface. Megu's mesher
/// packs the cell's *block* `state_id` on those quads, which made the terrain
/// shader look `seagrass` up in `state_sprites` and paint a solid block texture
/// across the water. The rows themselves live with the table's owner
/// ([`GpuRenderer::set_block_state_face_sprites`] appends one per fluid from the
/// uploaded atlas sprites); this is the single seam that applies them.
///
/// `geometry.water` needs nothing: those are the dedicated water-surface pass's
/// own vertices, which carry world positions and no sprite lookup. A vertex
/// whose fluid the atlas never supplied keeps the host block's id, which is
/// exactly what the build has always done.
fn apply_fluid_state_rows_slice(rows: [Option<u32>; 2], verts: &mut [PackedVertex]) {
    if rows == [None, None] {
        return;
    }
    for vertex in verts.iter_mut() {
        let layer = (vertex.attributes >> ATTR_LAYER_SHIFT) & ATTR_LANE_MASK;
        let fluid_kind = (vertex.attributes >> ATTR_FLUID_SHIFT) & ATTR_LANE_MASK;
        if let Some(row) = fluid_state_row(layer, fluid_kind, rows) {
            vertex.state_id = row;
        }
    }
}

fn apply_fluid_state_rows(rows: [Option<u32>; 2], geometry: &mut LiveSectionGeometry) {
    apply_fluid_state_rows_slice(rows, &mut geometry.opaque);
    apply_fluid_state_rows_slice(rows, &mut geometry.translucent);
}

/// Visibility graph for one live section, derived from the world's public
/// column + compressed-section snapshot. `WorldState` exposes its private
/// visibility map only as a full-map iterator; this keeps the tracked
/// dirty-coord graph refresh true O(dirty) while reproducing the same
/// `SectionGraph` (`uniform_air` for loaded air sections, `compute_blocks`
/// over the published `CompressedSection` otherwise).
fn live_section_graph(world: &WorldState, coord: SectionCoord) -> Option<SectionGraph> {
    let column = world.columns.get(&(coord.0, coord.2))?;
    let index = usize::try_from(coord.1 - world.dimension.min_section_y()).ok()?;
    let section = column.sections.get(index)?;
    if !section.has_non_air {
        return Some(SectionGraph::AIR);
    }
    let compressed = world.mesh_cache.section(coord)?;
    Some(SectionGraph {
        through: FaceVisibility::compute_blocks(&compressed.blocks).bits(),
        renderable: true,
    })
}

impl GpuRenderer {
    /// [`apply_fluid_state_rows`] against this renderer's atlas rows.
    fn resolve_fluid_layer_state_ids(&self, geometry: &mut LiveSectionGeometry) {
        apply_fluid_state_rows(
            [self.water_fluid_state_id, self.lava_fluid_state_id],
            geometry,
        );
    }

    /// Upload a meshed scene: quads -> real `megu_client_mesh` packed
    /// vertices -> GPU vertex/index buffers.
    pub fn upload_scene(&mut self, scene: &DemoScene) -> Result<(), RendererError> {
        let opaque_verts = pack_quads_to_vertices(&scene.opaque_quads)
            .map_err(|e| RendererError::PackFailed(e.to_string()))?;
        let translucent_verts = pack_quads_to_vertices(&scene.translucent_quads)
            .map_err(|e| RendererError::PackFailed(e.to_string()))?;
        let opaque_idx = build_index_buffer(&scene.opaque_quads);
        let translucent_idx = build_index_buffer(&scene.translucent_quads);

        let buffers = TerrainBuffers {
            opaque_index_count: opaque_idx.len() as u32,
            translucent_index_count: translucent_idx.len() as u32,
            opaque_vertices: self.compact_vertex_buffer("opaque-verts", &opaque_verts),
            opaque_indices: index_buffer(
                &self.ctx.device,
                &self.ctx.queue,
                "opaque-idx",
                &opaque_idx,
            ),
            translucent_vertices: self
                .compact_vertex_buffer("translucent-verts", &translucent_verts),
            translucent_indices: index_buffer(
                &self.ctx.device,
                &self.ctx.queue,
                "translucent-idx",
                &translucent_idx,
            ),
            cutout_indices: self.empty_index_buffer.clone(),
            cutout_index_count: 0,
            water_vertices: self.empty_vertex_buffer.clone(),
            water_indices: self.empty_index_buffer.clone(),
            water_index_count: 0,
        };
        self.scene = Some(buffers);
        self.scene_revision += 1;
        self.set_section_origin(scene.section_origin);
        self.shadow_cache.invalidate();
        Ok(())
    }

    /// Remove both shaped-terrain draw entries for one section.
    fn remove_shaped_terrain_section(&mut self, coord: SectionCoord) {
        self.shaped_terrain_bank
            .remove(shaped_terrain_entry_id(coord, false));
        self.shaped_terrain_bank
            .remove(shaped_terrain_entry_id(coord, true));
        self.shaped_terrain_revisions.remove(&coord);
    }

    /// Mirror one section's official baked faces plus unrepresentable legacy
    /// quads into the shaped-terrain bank. Conversion and upload are strictly
    /// revision gated: unchanged sections cost one hash lookup, while a mesh
    /// or atlas replacement rebuilds only this section's two small entries.
    fn sync_shaped_terrain_section(&mut self, world: &WorldState, coord: SectionCoord) {
        let use_external = self
            .external_sections
            .get(&coord)
            .is_some_and(|_| external_section_valid(world, coord));
        let revision = if use_external {
            self.external_sections
                .get(&coord)
                .map(|external| external.content_epoch)
        } else {
            world.section_mesh_revision(coord).filter(|_| {
                world.packed_mesh(coord).is_some() || world.released_mesh_meta(coord).is_some()
            })
        };
        let Some(revision) = revision else {
            // Double-buffered residency: keep the resident shaped geometry
            // visible while a loaded section is pending re-mesh on a worker;
            // only remove when the section itself left `mesh_cache` (unloaded
            // or turned uniform air).
            if world.mesh_cache.section(coord).is_none() {
                self.remove_shaped_terrain_section(coord);
            }
            return;
        };
        let key = (
            revision,
            self.atlas_epoch,
            // The baked face shade carries the dimension's
            // `constantAmbientLight` row, so a dimension switch must
            // rebuild the section even when the mesh revision is unchanged.
            crate::lightmap::dimension_constant_ambient_light(self.world_env_dimension_kind),
            // Smooth Lighting off flattens shaped/baked AO and corner light
            // just like the greedy cube stream, so toggling it re-stages.
            self.smooth_lighting,
        );
        if self.shaped_terrain_revisions.get(&coord) == Some(&key) {
            return;
        }

        let constant_ambient_light = key.2;
        let smooth_lighting = key.3;
        let mut geometry = ShapedTerrainGeometry::default();
        // Copied out before the atlas is mutably borrowed below: the fluid rows
        // are what a `Layer::Fluid` quad's face lookup must use.
        let fluid_state_rows = [self.water_fluid_state_id, self.lava_fluid_state_id];
        // Split borrows: the sprite table is read while its own dense
        // interned-id memo is written, so no other table can be paired with
        // this cache.
        let atlas = &mut self.composite.atlas;
        let sprite_indices = &atlas.sprite_indices;
        let state_sprites = &atlas.state_sprite_indices;
        // `ItemBlockRenderTypes`' per-state cutout-mipped answer, the same
        // table the packed face word sets `CUTOUT_MIPPED_FACE` from.
        let state_cutout_mipped = &atlas.state_cutout_mipped;
        let uv_shrink = atlas.uv_shrink;
        let mut sprites = SpriteLookup {
            indices: sprite_indices,
            cache: &mut atlas.sprite_cache,
        };
        if use_external {
            if let Some(faces) = self.external_baked_sections.get(&coord).cloned() {
                for face in faces.iter() {
                    append_baked_face_with_smooth_lighting(
                        &mut geometry,
                        face,
                        &mut sprites,
                        uv_shrink,
                        constant_ambient_light,
                        state_cutout_mipped,
                        smooth_lighting,
                    );
                }
            }
            if let Some(quads) = self.external_unpacked_sections.get(&coord).cloned() {
                for quad in quads.iter() {
                    // The unpacked path bakes sprite UVs at conversion time, so
                    // the fluid row has to be in `state_id` before the face
                    // lookup — same rule as the packed stream above.
                    let mut quad = *quad;
                    if let Some(row) = quad_fluid_state_row(&quad, fluid_state_rows) {
                        quad.state_id = row;
                    }
                    append_unpacked_quad_with_smooth_lighting(
                        &mut geometry,
                        &quad,
                        |state, direction| {
                            state_sprites
                                .get(state as usize * Direction::ALL.len() + direction as usize)
                                .copied()
                                .unwrap_or(NO_FACE_SPRITE)
                        },
                        constant_ambient_light,
                        smooth_lighting,
                    );
                }
            }
        } else {
            if let Some(faces) = world.baked_terrain_faces(coord) {
                for face in faces {
                    append_baked_face_with_smooth_lighting(
                        &mut geometry,
                        face,
                        &mut sprites,
                        uv_shrink,
                        constant_ambient_light,
                        state_cutout_mipped,
                        smooth_lighting,
                    );
                }
            }
            if let Some(quads) = world.unpacked_terrain_quads(coord) {
                for quad in quads {
                    let mut quad = *quad;
                    if let Some(row) = quad_fluid_state_row(&quad, fluid_state_rows) {
                        quad.state_id = row;
                    }
                    append_unpacked_quad_with_smooth_lighting(
                        &mut geometry,
                        &quad,
                        |state, direction| {
                            state_sprites
                                .get(state as usize * Direction::ALL.len() + direction as usize)
                                .copied()
                                .unwrap_or(NO_FACE_SPRITE)
                        },
                        constant_ambient_light,
                        smooth_lighting,
                    );
                }
            }
        }

        let opaque_id = shaped_terrain_entry_id(coord, false);
        let translucent_id = shaped_terrain_entry_id(coord, true);
        let transform = shaped_section_transform(coord);
        if geometry.opaque_indices.is_empty() {
            self.shaped_terrain_bank.remove(opaque_id);
        } else {
            let mut entry = SubWorldRenderEntry::new(
                opaque_id,
                transform,
                std::mem::take(&mut geometry.opaque_vertices),
                std::mem::take(&mut geometry.opaque_indices),
            );
            entry.alpha = 1.0;
            entry.protrusion_margin = 1.0;
            self.shaped_terrain_bank.upsert(entry);
            self.shaped_terrain_uploads += 1;
        }
        if geometry.translucent_indices.is_empty() {
            self.shaped_terrain_bank.remove(translucent_id);
        } else {
            let mut entry = SubWorldRenderEntry::new(
                translucent_id,
                transform,
                std::mem::take(&mut geometry.translucent_vertices),
                std::mem::take(&mut geometry.translucent_indices),
            );
            entry.alpha = 0.72;
            entry.protrusion_margin = 1.0;
            self.shaped_terrain_bank.upsert(entry);
            self.shaped_terrain_uploads += 1;
        }
        if geometry.is_empty() {
            // Empty shaped geometry still records the revision: the next
            // section mesh with the same content must not pay conversion
            // again just because it produced no replacement faces.
        }
        self.shaped_terrain_revisions.insert(coord, key);
    }

    /// Shaped-terrain GPU entry count (test/diagnostic surface).
    pub fn shaped_terrain_gpu_entry_count(&self) -> usize {
        self.shaped_terrain_gpu.entry_count()
    }

    /// CPU-side shaped entry count before the GPU sync drops dirty flags.
    pub fn shaped_terrain_entry_count(&self) -> usize {
        self.shaped_terrain_bank.len()
    }

    /// Total explicit shaped-terrain vertices currently staged in the CPU
    /// bank (baked-model faces plus unrepresentable legacy quads).
    pub fn shaped_terrain_vertex_count(&self) -> usize {
        self.shaped_terrain_bank
            .entries()
            .map(|entry| entry.vertices.len())
            .sum()
    }

    /// Packed baked-quad records the shaped-terrain arena currently draws.
    pub fn shaped_terrain_quad_count(&self) -> u32 {
        self.shaped_terrain_gpu.quad_count()
    }

    /// Records packed into the shaped-terrain arena since the renderer was
    /// created.
    pub fn shaped_terrain_packed_quads(&self) -> u64 {
        self.shaped_terrain_gpu.packed_quads()
    }

    /// Quads whose packed encoding clamped a coordinate out of the
    /// representable range. `0` is the healthy value: vanilla model geometry
    /// always fits, so a non-zero count is a parity defect rather than a
    /// tolerated approximation.
    pub fn shaped_terrain_quantize_clamps(&self) -> u64 {
        self.shaped_terrain_gpu.quantize_clamps()
    }

    /// Arena capacity in records (grow-only, so it only ever increases).
    pub fn shaped_terrain_arena_capacity_quads(&self) -> u32 {
        self.shaped_terrain_gpu.arena_capacity_quads()
    }

    /// Bytes uploaded into the shaped-terrain arena.
    pub fn shaped_terrain_arena_uploaded_bytes(&self) -> u64 {
        self.shaped_terrain_gpu.arena_uploaded_bytes()
    }

    /// Sync [`Self::external_sections`] from a live session's
    /// `external_sections_rev` + delta stream — the zero-clone path that
    /// replaces the old per-frame `BTreeMap::clone_from`. Steady frames
    /// (no external-mesh completion/removal since the last call) return
    /// after a single revision compare; dirty frames clone only the
    /// touched coords via [`apply_external_sections_delta`]. A fresh
    /// renderer mirrors the full map exactly once, then tracks deltas.
    pub fn sync_external_sections_from(&mut self, live: &mut LiveSession) {
        self.draw_textured_cloud_deck = live.uses_textured_cloud_deck();
        // Vanilla rebuilds `renderSnowAndRain`'s column window every frame from
        // the level's heightmaps; Megu scans the live voxel columns, so the
        // window is cached on the integer camera column plus the section
        // revision — a steady frame compares three integers. This runs before
        // the section early-out because a camera crossing a block column must
        // not depend on a section change.
        self.precipitation_columns
            .refresh(live, self.player_position, live.external_sections_rev);
        if self.external_sections_rev == Some(live.external_sections_rev) {
            self.external_section_sync_skips += 1;
            return;
        }
        if self.external_sections_rev.is_none() {
            // First attach — also every device loss / surface re-create:
            // sections whose CPU payloads were released post-upload can't
            // mirror, so the session re-dirties them for the mesh lanes.
            live.requeue_cpu_released_sections();
            // First attach: the delta stream predates this renderer —
            // mirror the map wholesale and discard pending events.
            self.external_sections.clone_from(&live.external_sections);
            self.external_baked_sections.clear();
            self.external_baked_sections
                .extend(live.baked_sections.iter().map(|(&k, v)| (k, Arc::clone(v))));
            self.external_unpacked_sections.clear();
            self.external_unpacked_sections.extend(
                live.unpacked_sections
                    .iter()
                    .map(|(&k, v)| (k, Arc::clone(v))),
            );
            live.discard_external_sections_delta();
            self.external_section_full_syncs += 1;
        } else if let Some(delta) = live.take_external_sections_delta() {
            apply_external_sections_delta(
                &mut self.external_sections,
                &delta,
                &live.external_sections,
            );
            if delta.cleared {
                self.external_baked_sections.clear();
                self.external_unpacked_sections.clear();
            }
            for coord in &delta.removals {
                self.external_baked_sections.remove(coord);
                self.external_unpacked_sections.remove(coord);
            }
            // Shaped sidecars released post-upload: drop only the renderer's
            // `Arc` clones of the baked/unpacked faces. `external_sections`
            // keeps its `cpu_released` entry so `sync_shaped_terrain_section`
            // retains the already-uploaded shaped bank geometry and its key.
            for coord in &delta.shaped_released {
                self.external_baked_sections.remove(coord);
                self.external_unpacked_sections.remove(coord);
            }
            for coord in &delta.upserts {
                if let Some(faces) = live.baked_sections.get(coord) {
                    self.external_baked_sections
                        .insert(*coord, Arc::clone(faces));
                } else {
                    self.external_baked_sections.remove(coord);
                }
                if let Some(quads) = live.unpacked_sections.get(coord) {
                    self.external_unpacked_sections
                        .insert(*coord, Arc::clone(quads));
                } else {
                    self.external_unpacked_sections.remove(coord);
                }
            }
            self.external_section_delta_syncs += 1;
        }
        self.external_sections_rev = Some(live.external_sections_rev);
    }

    /// Reconcile the resident section set with `world` and queue changed
    /// sections for upload. GPU buffer creation is deferred to the render
    /// loop's [`ChunkUploadBudget`]-gated drain so a chunk burst spreads
    /// across frames instead of spiking one submit. Also refreshes the
    /// visibility-graph snapshot the composed pass culls with — this
    /// method only runs on terrain-dirty frames, so the collect stays off
    /// the steady-state render path. Returns the number of sections whose
    /// queued mesh data changed.
    pub fn update_live_terrain(&mut self, world: &WorldState) -> usize {
        let mut scheduled = 0;
        let mut removed: Vec<(SectionCoord, Option<[i32; 3]>)> = Vec::new();
        // Externally-meshed sections (off-thread/priority-0 lanes) stay
        // resident and pending-uploaded while the world holds their voxels
        // but has not published its own packed mesh yet; unload or world
        // publish retires them like any other missing coord.
        self.external_sections
            .retain(|coord, _| external_section_valid(world, *coord));
        let mut water_dropped = 0usize;
        let mut opaque_fallback_dropped = 0usize;
        self.live_sections.retain(|coord, section| {
            let keep = world.packed_mesh(*coord).is_some()
                || world.released_mesh_meta(*coord).is_some()
                || self.external_sections.contains_key(coord)
                || world.mesh_cache.section(*coord).is_some();
            if !keep {
                water_dropped += usize::from(section.terrain.water_index_count > 0);
                opaque_fallback_dropped += usize::from(section.terrain.opaque_index_count > 0);
                removed.push((*coord, section.arena));
            }
            keep
        });
        self.water_sections = self.water_sections.saturating_sub(water_dropped);
        self.opaque_fallback_sections = self
            .opaque_fallback_sections
            .saturating_sub(opaque_fallback_dropped);
        self.pending_uploads.retain(|coord, _| {
            world.packed_mesh(*coord).is_some()
                || world.released_mesh_meta(*coord).is_some()
                || self.external_sections.contains_key(coord)
        });
        self.section_graphs.clear();
        self.section_graphs.extend(world.section_graphs());
        // The render-metadata mirror shares the graphs' domain — every
        // loaded section gets its build-measured protrusion/non-axis
        // facts (or nothing while its first mesh is unbuilt).
        self.section_render_meta.clear();
        self.section_render_meta.extend(
            self.section_graphs
                .keys()
                .filter_map(|&coord| world.section_render_meta(coord).map(|meta| (coord, meta))),
        );
        // Order-independent stamp of the mirrored graph set — a graph-only
        // world change must still invalidate the composed-frame cull cache.
        let graphs_stamp = self.compute_graphs_stamp();
        let removed_any = !removed.is_empty();
        for (coord, origin) in removed {
            if let Some(origin) = origin {
                if let Some(arena) = self.region_arenas.get_mut(&origin) {
                    arena.remove(coord);
                }
            }
            self.translucent_arena.release(coord);
            self.section_render_meta.remove(&coord);
            self.invalidate_hiz();
        }
        let grace = self.transfer_budget.idle_slab_reclaim_frames;
        self.region_arenas
            .retain(|_, arena| !arena.slots.is_empty() || arena.empty_frames < grace);
        for (coord, packed) in world.packed_meshes() {
            self.sync_shaped_terrain_section(world, coord);
            let order = world.translucent_order(coord).unwrap_or(&[]);
            scheduled += usize::from(self.queue_live_section_upload(world, coord, packed, order));
        }
        let externals: Vec<(SectionCoord, ExternalSectionMesh)> = self
            .external_sections
            .iter()
            .map(|(coord, ext)| (*coord, ext.clone()))
            .collect();
        for (coord, external) in &externals {
            self.sync_shaped_terrain_section(world, *coord);
            scheduled += usize::from(self.queue_external_section_upload(*coord, external));
        }
        if scheduled > 0 {
            self.shadow_cache.invalidate();
        }
        if scheduled > 0 || removed_any || graphs_stamp != self.cull_graphs_stamp {
            self.cull_world_revision += 1;
            self.cull_graph_revision += 1;
            self.cull_graphs_stamp = graphs_stamp;
        }
        scheduled
    }

    /// Order-independent stamp of the mirrored `section_graphs` set —
    /// a graph-only world change still invalidates the cull cache.
    fn compute_graphs_stamp(&self) -> u64 {
        self.section_graphs.keys().fold(0u64, |stamp, &coord| {
            stamp.wrapping_add(graph_key_stamp(coord))
        })
    }

    /// Remove one coord from the `section_graphs` mirror, folding its
    /// key contribution out of `cull_graphs_stamp` — the incremental
    /// counterpart of [`Self::compute_graphs_stamp`], so dirty-frame
    /// refreshes never re-scan the whole map.
    fn section_graph_remove(&mut self, coord: SectionCoord) {
        if self.section_graphs.remove(&coord).is_some() {
            self.cull_graphs_stamp = self.cull_graphs_stamp.wrapping_sub(graph_key_stamp(coord));
            self.cull_graph_revision += 1;
        }
    }

    /// Queue `coord` for upload when its world data differs from both the
    /// pending queue entry and the resident copy. Shared by the full
    /// reconcile and the O(1) dirty-coordinate path; returns whether a new
    /// payload was queued (and speculatively submitted to the worker pool).
    fn queue_live_section_upload(
        &mut self,
        world: &WorldState,
        coord: SectionCoord,
        packed: &[PackedVertex],
        order: &[u32],
    ) -> bool {
        let Some(packed_digest) = world.packed_mesh_digest(coord) else {
            // Without a packed digest the payload cannot be queued: report it
            // as not queued instead of ending the frame.
            return false;
        };
        let order_digest = translucent_order_digest(order);
        let up_to_date = match self.pending_uploads.get(&coord) {
            Some(pending) => pending.matches(packed, packed_digest, order),
            None => self.live_sections.get(&coord).is_some_and(|existing| {
                existing.matches_upload(packed_digest, packed.len(), order_digest, order.len())
            }),
        };
        if up_to_date {
            return false;
        }
        let packed: Arc<[PackedVertex]> = packed.into();
        let order: Arc<[u32]> = order.into();
        let buckets = world.direction_buckets(coord);
        self.pending_uploads.insert(
            coord,
            PendingSectionUpload::new(packed.clone(), packed_digest, order.clone(), buckets),
        );
        self.push_upload_ring(coord);
        // Speculative geometry build off the render thread: the drain
        // prefers this result when the worker finishes before the
        // budget admits the section; a full queue falls back inline.
        if self.mesh_pool.try_submit(MeshJob::SectionGeometry {
            coord,
            packed,
            order,
            buckets,
            fluid_surface: self.fluid_surface,
        }) {
            self.bg_mesh_jobs_submitted += 1;
        }
        true
    }

    /// Queue an [`ExternalSectionMesh`] payload for upload — the
    /// externally-meshed analogue of [`Self::queue_live_section_upload`].
    /// Same dedup semantics: skipped when the pending queue or the
    /// resident section already holds this exact payload. An entry whose
    /// CPU payload was released after its upload (`cpu_released`) is
    /// already GPU-resident by definition and is never requeued.
    fn queue_external_section_upload(
        &mut self,
        coord: SectionCoord,
        external: &ExternalSectionMesh,
    ) -> bool {
        if external.cpu_released {
            return false;
        }
        let up_to_date = match self.pending_uploads.get(&coord) {
            Some(pending) => pending.matches(&external.packed, external.digest, &external.order),
            None => self.live_sections.get(&coord).is_some_and(|existing| {
                existing.matches_upload(
                    external.digest,
                    external.packed_quads as usize * 4,
                    external.order_digest,
                    external.order_len as usize,
                )
            }),
        };
        if up_to_date {
            return false;
        }
        self.pending_uploads.insert(
            coord,
            PendingSectionUpload::new(
                external.packed.clone(),
                external.digest,
                external.order.clone(),
                external.buckets,
            ),
        );
        self.push_upload_ring(coord);
        // Same speculative geometry prefetch the world path submits —
        // the external stream feeds `section_geometry` identically.
        if self.mesh_pool.try_submit(MeshJob::SectionGeometry {
            coord,
            packed: external.packed.clone(),
            order: external.order.clone(),
            buckets: external.buckets,
            fluid_surface: self.fluid_surface,
        }) {
            self.bg_mesh_jobs_submitted += 1;
        }
        true
    }

    /// O(1) dirty-coordinate reconcile: the live session marks candidate
    /// sections per play event (column events mark the column and its
    /// four lateral neighbors, block edits mark the section and its six
    /// face neighbors — supersets of every coord `MeshCache` can
    /// invalidate), and this pass touches exactly that set. `order_sweep`
    /// additionally compares resident translucent orders — the
    /// camera-driven re-sort can reorder sections outside the marked set.
    /// Same queueing and revision semantics as the full reconcile; steady
    /// frames with an empty set and no sweep cost one branch.
    pub fn update_live_terrain_tracked(
        &mut self,
        world: &WorldState,
        dirty: &BTreeSet<SectionCoord>,
        order_sweep: bool,
    ) -> usize {
        if dirty.is_empty() && !order_sweep {
            return 0;
        }
        let mut scheduled = 0;
        let mut removed_any = false;
        for &coord in dirty {
            self.sync_shaped_terrain_section(world, coord);
            match world.packed_mesh(coord) {
                None if self.external_sections.contains_key(&coord)
                    && external_section_valid(world, coord) =>
                {
                    // Externally-meshed section still authoritative —
                    // the event that marked it dirty may already be
                    // reflected in the lane's payload.
                    let external = self.external_sections[&coord].clone();
                    scheduled += usize::from(self.queue_external_section_upload(coord, &external));
                }
                None if world.released_mesh_meta(coord).is_some() => {
                    // The world released this section's CPU copy after
                    // its upload — the resident GPU copy stays
                    // authoritative; only the camera re-sort may have
                    // moved the translucent order since.
                    let order = world.translucent_order(coord).unwrap_or(&[]);
                    self.refresh_resident_translucent_order(coord, order);
                }
                None if world.mesh_cache.section(coord).is_some() => {
                    // Loaded section awaiting its replacement mesh (off-thread
                    // rebuild or neighbor border invalidation): keep the
                    // resident GPU buffers and visibility graph intact so the
                    // player never sees X-ray holes while workers finish.
                }
                None => {
                    self.external_sections.remove(&coord);
                    self.pending_uploads.remove(&coord);
                    self.completed_geometry.remove(&coord);
                    if self.section_render_meta.remove(&coord).is_some() {
                        self.cull_graph_revision += 1;
                    }
                    if let Some(section) = self.live_sections.remove(&coord) {
                        removed_any = true;
                        self.water_sections = self
                            .water_sections
                            .saturating_sub(usize::from(section.terrain.water_index_count > 0));
                        self.opaque_fallback_sections =
                            self.opaque_fallback_sections.saturating_sub(usize::from(
                                section.terrain.opaque_index_count > 0,
                            ));
                        if let Some(origin) = section.arena {
                            if let Some(arena) = self.region_arenas.get_mut(&origin) {
                                arena.remove(coord);
                            }
                        }
                        self.translucent_arena.release(coord);
                        self.invalidate_hiz();
                    }
                    self.section_graph_remove(coord);
                }
                Some(packed) => {
                    if let Some(external) = self.external_sections.get(&coord).cloned() {
                        // The session's external entry is only present
                        // while it is fresher than the world payload —
                        // queue it over the stale world mesh.
                        scheduled +=
                            usize::from(self.queue_external_section_upload(coord, &external));
                    } else {
                        let order = world.translucent_order(coord).unwrap_or(&[]);
                        scheduled += usize::from(
                            self.queue_live_section_upload(world, coord, packed, order),
                        );
                    }
                }
            }
        }
        // The camera-driven translucent re-sort can rewrite orders for
        // sections no event marked; sweep residents cheaply (opaque-only
        // sections have empty orders and skip on length alone). Resident
        // sections retain a tail stream, so a changed order rewrites the
        // translucent/water buffers in place instead of re-uploading the
        // whole section.
        if order_sweep {
            let mut stale = std::mem::take(&mut self.order_sweep_scratch);
            stale.clear();
            for (coord, section) in self.live_sections.iter() {
                if dirty.contains(coord) || self.external_sections.contains_key(coord) {
                    continue;
                }
                let order = world.translucent_order(*coord).unwrap_or(&[]);
                if section.order_digest != translucent_order_digest(order)
                    || section.order_len as usize != order.len()
                {
                    stale.push(*coord);
                }
            }
            for coord in stale.drain(..) {
                let order = world.translucent_order(coord).unwrap_or(&[]);
                if self.refresh_resident_translucent_order(coord, order) {
                    continue;
                }
                // The retained tail could not rebuild the streams — fall
                // back to a full re-upload while the world publishes one.
                let Some(packed) = world.packed_mesh(coord) else {
                    if (self.external_sections.contains_key(&coord)
                        && external_section_valid(world, coord))
                        || world.mesh_cache.section(coord).is_some()
                    {
                        // External or loaded section awaiting re-mesh: never
                        // evict resident GPU geometry during an order sweep.
                        continue;
                    }
                    self.external_sections.remove(&coord);
                    if self.section_render_meta.remove(&coord).is_some() {
                        self.cull_graph_revision += 1;
                    }
                    if let Some(section) = self.live_sections.remove(&coord) {
                        removed_any = true;
                        self.water_sections = self
                            .water_sections
                            .saturating_sub(usize::from(section.terrain.water_index_count > 0));
                        self.opaque_fallback_sections =
                            self.opaque_fallback_sections.saturating_sub(usize::from(
                                section.terrain.opaque_index_count > 0,
                            ));
                        if let Some(origin) = section.arena {
                            if let Some(arena) = self.region_arenas.get_mut(&origin) {
                                arena.remove(coord);
                            }
                        }
                        self.translucent_arena.release(coord);
                        self.invalidate_hiz();
                    }
                    self.section_graph_remove(coord);
                    continue;
                };
                scheduled +=
                    usize::from(self.queue_live_section_upload(world, coord, packed, order));
            }
            self.order_sweep_scratch = stale;
        }
        if !dirty.is_empty() || removed_any {
            let grace = self.transfer_budget.idle_slab_reclaim_frames;
            self.region_arenas
                .retain(|_, arena| !arena.slots.is_empty() || arena.empty_frames < grace);
            // Incremental mirror refresh: the dirty set already covers
            // every coord whose visibility node could have changed (the
            // world only writes `visibility` under the same events that
            // mark the coord dirty). Each entry is rebuilt from the
            // world's public per-section state instead of scanning the
            // full 26k–101k-entry visibility map. `cull_graphs_stamp`
            // is maintained by delta (`section_graph_remove` /
            // `graph_key_stamp`) so this stays O(dirty), not O(map).
            if !dirty.is_empty() {
                for &coord in dirty {
                    let prev_graph = self.section_graphs.get(&coord).copied();
                    let next_graph = live_section_graph(world, coord);
                    if prev_graph != next_graph {
                        self.section_graph_remove(coord);
                        if let Some(graph) = next_graph {
                            if self.section_graphs.insert(coord, graph).is_none() {
                                self.cull_graphs_stamp =
                                    self.cull_graphs_stamp.wrapping_add(graph_key_stamp(coord));
                            }
                            self.cull_graph_revision += 1;
                        }
                    }
                    // Same O(dirty) refresh for the render-metadata mirror.
                    let prev_meta = self.section_render_meta.get(&coord).copied();
                    let next_meta = world.section_render_meta(coord);
                    if prev_meta != next_meta {
                        match next_meta {
                            Some(meta) => self.section_render_meta.insert(coord, meta),
                            None => self.section_render_meta.remove(&coord),
                        };
                        self.cull_graph_revision += 1;
                    }
                }
                self.section_graph_partial_syncs += 1;
            }
        }
        if scheduled > 0 {
            self.shadow_cache.invalidate();
        }
        if scheduled > 0 || removed_any || !dirty.is_empty() || order_sweep {
            self.cull_world_revision += 1;
        }
        scheduled
    }

    /// Build the GPU buffers, section uniform and bind group for one
    /// section and make it resident, replacing any previous upload for
    /// `coord`. When the world published [`DirectionBuckets`] and the
    /// region-arena path is enabled, the opaque stream is repacked into
    /// the containing 8x4x8 [`RegionArena`] instead of per-section
    /// buffers; translucent geometry and the section uniform stay
    /// per-section either way.
    fn install_live_section(
        &mut self,
        coord: SectionCoord,
        packed: &[PackedVertex],
        packed_digest: u64,
        order: &[u32],
        buckets: Option<DirectionBuckets>,
    ) {
        let origin = [
            coord.0 as f32 * 16.0,
            coord.1 as f32 * 16.0,
            coord.2 as f32 * 16.0,
        ];
        let geometry = section_geometry(packed, order, origin, self.fluid_surface);
        let opaque_bucket_ranges = buckets.map(|b| compute_opaque_bucket_ranges(packed, b));
        self.install_live_section_geometry(
            coord,
            packed,
            packed_digest,
            translucent_order_digest(order),
            order.len() as u32,
            buckets,
            opaque_bucket_ranges,
            geometry,
        );
    }

    /// The install body shared by the inline path and worker-built
    /// geometry results. `packed`/`order` are only borrowed — after the
    /// buffers land, residency keeps digests, the Hi-Z occluder stream
    /// and the translucent tail instead of the full CPU copy.
    #[allow(clippy::too_many_arguments)]
    fn install_live_section_geometry(
        &mut self,
        coord: SectionCoord,
        packed: &[PackedVertex],
        packed_digest: u64,
        order_digest: u64,
        order_len: u32,
        buckets: Option<DirectionBuckets>,
        opaque_bucket_ranges: Option<[(u32, u32); DIRECTION_BUCKETS]>,
        mut geometry: LiveSectionGeometry,
    ) {
        // `Layer::Fluid` faces resolve their sprite from the fluid, not from the
        // block the cell holds — before anything reads `state_id`, point each
        // one at its own fluid's row.
        self.resolve_fluid_layer_state_ids(&mut geometry);
        // Retire the previous residency first: a re-upload may switch a
        // section between the arena and per-section storage.
        if let Some(origin) = self
            .live_sections
            .get(&coord)
            .and_then(|section| section.arena)
        {
            if let Some(arena) = self.region_arenas.get_mut(&origin) {
                arena.remove(coord);
            }
        }
        let opaque_index_total = geometry.opaque_indices.len() as u32;
        // Pre-upload diagonal rotation: flip-marked quads become
        // canonical `[0,1,2,0,2,3]` draws, so every opaque quad —
        // arena-resident or per-section — indexes the one shared static
        // index buffer positionally.
        rotate_opaque_quads_for_shared_index(&mut geometry.opaque);
        let arena_origin = (self.arena_enabled && opaque_index_total > 0 && buckets.is_some())
            .then(|| {
                let origin = RenderRegions::origin_of(coord);
                let ranges = opaque_bucket_ranges.unwrap_or([(0, 0); DIRECTION_BUCKETS]);
                let section_word = region_section_word(origin, coord);
                if !self.region_arenas.contains_key(&origin) {
                    let arena = RegionArena::new(
                        &self.ctx.device,
                        &self.ctx.queue,
                        &self.region_layout,
                        &self.frame_ubo,
                        origin,
                    );
                    self.region_arenas.insert(origin, arena);
                }
                if let Some(arena) = self.region_arenas.get_mut(&origin) {
                    // The 12-byte compact stream serializes straight into
                    // the staged partial write — no CPU vertex copy is
                    // retained per section.
                    self.compact_unrepresentable_quads +=
                        arena.insert(coord, &geometry.opaque, section_word, ranges);
                    self.cpu_opaque_bytes_freed +=
                        (geometry.opaque.len() * std::mem::size_of::<PackedVertex>()) as u64;
                }
                origin
            });
        let (opaque_vertices, opaque_indices, opaque_index_count) = if arena_origin.is_some() {
            (
                self.empty_vertex_buffer.clone(),
                self.empty_index_buffer.clone(),
                0,
            )
        } else {
            // Per-section opaque draws share the global canonical index
            // buffer too — the local index stream was byte-identical to
            // the shared pattern, so only the vertex buffer stays
            // per-section and the index slot keeps the dummy handle
            // (draw sites bind `self.shared_quad_index_buffer` live so a
            // growth realloc never leaves a stale slice bound).
            (
                self.compact_vertex_buffer("live-opaque-verts", &geometry.opaque),
                self.empty_index_buffer.clone(),
                opaque_index_total,
            )
        };
        // Opaque-only sections share the empty translucent buffers and —
        // when the arena already owns their opaque stream — the shared
        // dummy bind group too, so an opaque-only section costs zero
        // `create_buffer`/`create_bind_group` calls.
        // Translucent geometry now lives in the shared arena: the section's
        // back-to-front stream takes one span in each of the arena's two
        // grow-only buffers instead of a vertex/index `wgpu::Buffer` pair of
        // its own, so an ocean costs two buffers for every section rather than
        // two per section. The handles on `TerrainBuffers` stay the shared
        // dummies — the batched pipeline binds the arena streams, never a
        // section's.
        let translucent_index_count = geometry.translucent_indices.len() as u32;
        if translucent_index_count == 0 {
            self.translucent_arena.release(coord);
        } else {
            let mut bytes = std::mem::take(&mut self.compact_vertex_bytes);
            self.compact_unrepresentable_quads += stage_compact_verts_with_smooth_lighting(
                &mut bytes,
                &geometry.translucent,
                self.smooth_lighting,
            );
            self.translucent_arena.insert(
                &self.ctx.device,
                &self.ctx.queue,
                coord,
                &bytes,
                &geometry.translucent_indices,
            );
            self.compact_vertex_bytes = bytes;
        }
        let translucent_vertices = self.empty_vertex_buffer.clone();
        let translucent_indices = self.empty_index_buffer.clone();
        let cutout_index_count = geometry.cutout_indices.len() as u32;
        let cutout_indices = if cutout_index_count == 0 || arena_origin.is_some() {
            // Arena-resident opaque streams keep section-local indices
            // meaningless — cutout shadow draws stay per-section only.
            self.empty_index_buffer.clone()
        } else {
            index_buffer(
                &self.ctx.device,
                &self.ctx.queue,
                "live-cutout-indices",
                &geometry.cutout_indices,
            )
        };
        let water_index_count = geometry.water_indices.len() as u32;
        let (water_vertices, water_indices) = if water_index_count == 0 {
            (
                self.empty_vertex_buffer.clone(),
                self.empty_index_buffer.clone(),
            )
        } else {
            (
                typed_vertex_buffer(
                    &self.ctx.device,
                    &self.ctx.queue,
                    "live-water-verts",
                    &geometry.water,
                ),
                index_buffer(
                    &self.ctx.device,
                    &self.ctx.queue,
                    "live-water-indices",
                    &geometry.water_indices,
                ),
            )
        };
        let terrain = TerrainBuffers {
            opaque_index_count,
            translucent_index_count,
            opaque_vertices,
            opaque_indices,
            translucent_vertices,
            translucent_indices,
            cutout_indices,
            cutout_index_count: if arena_origin.is_some() {
                0
            } else {
                cutout_index_count
            },
            water_vertices,
            water_indices,
            water_index_count,
        };
        // A section's own uniform is only needed by a stream that still draws
        // through a per-section section binding: the arena-resident opaque
        // region path carries its origin in the region's uniform, and both the
        // translucent and the baked lanes read `section`-free pipelines. So a
        // water-only section, and every section whose opaque stream is
        // arena-resident, costs no section uniform and no section bind group.
        let shared_group = arena_origin.is_some() || opaque_index_total == 0;
        let (uniform, bind_group) = if shared_group {
            (
                self.empty_section_uniform.clone(),
                self.empty_bind_group.clone(),
            )
        } else {
            let uniform = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("live-section-uniform"),
                size: std::mem::size_of::<SectionUniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let section_uniform = SectionUniforms {
                origin: [
                    coord.0 as f32 * 16.0,
                    coord.1 as f32 * 16.0,
                    coord.2 as f32 * 16.0,
                ],
                _pad0: 0.0,
                biome_tint: self.biome_tint,
                biome_tint_strength: self.biome_tint_strength,
                origin_i: [coord.0 * 16, coord.1 * 16, coord.2 * 16],
                _pad_origin_i: 0,
            };
            self.ctx
                .queue
                .write_buffer(&uniform, 0, bytemuck::bytes_of(&section_uniform));
            let bind_group = self
                .ctx
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("live-section-bind-group"),
                    layout: &self.frame_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.frame_ubo.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: uniform.as_entire_binding(),
                        },
                    ],
                });
            (uniform, bind_group)
        };
        // Post-upload retention: the full packed mesh + order leave the
        // CPU; what stays is exactly what later passes need — digests for
        // dedup/sweep, the positions-only occluder stream for Hi-Z, and
        // the translucent tail for order-only rebuilds.
        // The positions stream is Hi-Z-only state: with the GPU compute
        // pyramid owning occlusion (`cpu_hiz_needed` false) nothing reads
        // it, so the section retains an empty stream and a `None` bucket
        // map instead of a per-quad `u32` copy of geometry the GPU
        // already holds.
        let (hiz_positions, hiz_ranges) = if self.cpu_hiz_needed() {
            build_hiz_stream(packed, buckets)
        } else {
            (Vec::new(), None)
        };
        let (mut tail, tail_indices) = build_translucent_tail(packed);
        // Keep fluid faces in the retained translucent tail resolved to their
        // fluid sprite row too, so camera re-sorts never revert waterlogged
        // seagrass/kelp/slabs back to the host block's sprite row.
        apply_fluid_state_rows_slice(
            [self.water_fluid_state_id, self.lava_fluid_state_id],
            &mut tail,
        );
        if let Some(old) = self.live_sections.insert(
            coord,
            LiveTerrainSection {
                packed_digest,
                packed_quads: (packed.len() / 4) as u32,
                order_digest,
                order_len,
                hiz_positions: hiz_positions.into(),
                hiz_ranges,
                tail: tail.into(),
                tail_indices: tail_indices.into(),
                terrain,
                opaque_index_total,
                opaque_bucket_ranges,
                arena: arena_origin,
                _uniform: uniform,
                bind_group,
            },
        ) {
            // Re-upload of a resident coord: fold the displaced
            // section's water contribution back out before crediting
            // the new one below.
            self.water_sections = self
                .water_sections
                .saturating_sub(usize::from(old.terrain.water_index_count > 0));
            self.opaque_fallback_sections = self
                .opaque_fallback_sections
                .saturating_sub(usize::from(old.terrain.opaque_index_count > 0));
        }
        self.water_sections += usize::from(water_index_count > 0);
        self.opaque_fallback_sections += usize::from(opaque_index_count > 0);
        // Telemetry: bytes the resident set would have pinned before the
        // CPU-lifetime drop — full packed mesh + order per section.
        self.cpu_mesh_bytes_freed += (std::mem::size_of_val(packed)
            + order_len as usize * std::mem::size_of::<u32>())
            as u64;
        // The renderer-side external mirror no longer needs its CPU copy
        // either once this upload is resident; the session's own copy is
        // released via `take_uploaded_section_coords` downstream.
        if let Some(external) = self.external_sections.get_mut(&coord) {
            self.cpu_mesh_bytes_freed += external.release_cpu_payload() as u64;
        }
        // Occluders changed: the installed pyramid (if any) is stale.
        self.invalidate_hiz();
        self.cull_world_revision += 1;
        self.uploaded_section_coords.push(coord);
    }

    /// Rewrite a resident section's translucent + water streams for a
    /// new camera sort order, using only the retained tail. The streams
    /// are order-invariant in size, so `write_buffer` replaces their
    /// bytes under the same buffer objects; a tail that cannot rebuild
    /// (missing section, no tail) returns `false` and the caller falls
    /// back to a full re-upload.
    fn refresh_resident_translucent_order(&mut self, coord: SectionCoord, order: &[u32]) -> bool {
        let Some(section) = self.live_sections.get(&coord) else {
            return false;
        };
        let origin = [
            coord.0 as f32 * 16.0,
            coord.1 as f32 * 16.0,
            coord.2 as f32 * 16.0,
        ];
        let Some(mut streams) = reorder_tail_streams(
            &section.tail,
            &section.tail_indices,
            order,
            origin,
            self.fluid_surface,
        ) else {
            return false;
        };
        apply_fluid_state_rows_slice(
            [self.water_fluid_state_id, self.lava_fluid_state_id],
            &mut streams.translucent,
        );
        let translucent_count = streams.translucent_indices.len() as u32;
        let water_count = streams.water_indices.len() as u32;
        if translucent_count != section.terrain.translucent_index_count
            || water_count != section.terrain.water_index_count
        {
            return false;
        }
        let mut bytes = std::mem::take(&mut self.compact_vertex_bytes);
        self.compact_unrepresentable_quads += stage_compact_verts_with_smooth_lighting(
            &mut bytes,
            &streams.translucent,
            self.smooth_lighting,
        );
        // The arena rewrites the section's own vertex and index slices in
        // place, so a camera re-sort allocates nothing, creates no buffer and
        // never touches either free list. A section the arena does not hold
        // cannot be rebuilt here at all — that is a real re-upload, so report
        // it instead of writing into a buffer that is not there.
        let in_place = translucent_count == 0
            || self.translucent_arena.resort(
                &self.ctx.queue,
                coord,
                &bytes,
                &streams.translucent_indices,
            );
        if !in_place {
            self.compact_vertex_bytes = bytes;
            return false;
        }
        let Some(section) = self.live_sections.get_mut(&coord) else {
            self.compact_vertex_bytes = bytes;
            return false;
        };
        self.translucent_order_rewrites += 1;
        let queue = &self.ctx.queue;
        if water_count != 0 {
            queue.write_buffer(
                &section.terrain.water_vertices,
                0,
                bytemuck::cast_slice(&streams.water),
            );
            queue.write_buffer(
                &section.terrain.water_indices,
                0,
                bytemuck::cast_slice(&streams.water_indices),
            );
        }
        section.order_digest = translucent_order_digest(order);
        section.order_len = order.len() as u32;
        self.compact_vertex_bytes = bytes;
        self.cull_world_revision += 1;
        self.shadow_cache.invalidate();
        true
    }

    /// Coords whose latest mesh finished the VRAM upload this session —
    /// drained by the window loop so `WorldState` can release the matching
    /// CPU copies (`release_uploaded_section_cpu_copies`).
    ///
    /// `split_off(0)` moves the drained coords out and leaves the staging
    /// vector in place with its capacity, so a steady upload/frame-loop
    /// cycle reuses one buffer instead of `mem::take` handing it to the
    /// caller and regrowing from zero every frame.
    pub fn take_uploaded_section_coords(&mut self) -> Vec<SectionCoord> {
        self.uploaded_section_coords.split_off(0)
    }

    /// Serialize `verts` into the 12-byte `CompactVoxelVertex` stream and
    /// upload it as a vertex buffer, reusing `compact_vertex_bytes`
    /// scratch — steady-state uploads allocate nothing for staging.
    /// Unrepresentable quads land as degenerate zeros and accumulate in
    /// [`Self::compact_unrepresentable_quads`].
    fn compact_vertex_buffer(&mut self, label: &str, verts: &[PackedVertex]) -> wgpu::Buffer {
        let mut bytes = std::mem::take(&mut self.compact_vertex_bytes);
        self.compact_unrepresentable_quads +=
            stage_compact_verts_with_smooth_lighting(&mut bytes, verts, self.smooth_lighting);
        let buffer = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: (bytes.len() as u64).max(16),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        if !bytes.is_empty() {
            self.ctx.queue.write_buffer(&buffer, 0, &bytes);
        }
        self.compact_vertex_bytes = bytes;
        buffer
    }

    /// CPU mesh bytes the renderer still retains: per-section Hi-Z
    /// occluder words + translucent tails (what later passes actually
    /// read), pending-upload payloads, and unreleased external copies.
    /// The post-upload drop's verification surface — after installs
    /// finish this holds only the minimal retained streams.
    pub fn retained_cpu_mesh_bytes(&self) -> u64 {
        let vertex = std::mem::size_of::<PackedVertex>();
        let mut bytes = 0u64;
        for section in self.live_sections.values() {
            bytes += (section.hiz_positions.len() * 4
                + section.tail.len() * vertex
                + section.tail_indices.len() * 4) as u64;
        }
        for pending in self.pending_uploads.values() {
            bytes += (pending.packed.len() * vertex + pending.order.len() * 4) as u64;
        }
        for done in self.completed_geometry.values() {
            bytes += (done.packed.len() * vertex) as u64;
        }
        for external in self.external_sections.values() {
            bytes += (external.packed.len() * vertex + external.order.len() * 4) as u64;
        }
        for section in &self.hiz_splat_scratch {
            bytes += (section.positions.len() * 4) as u64;
        }
        bytes
    }

    /// Grow the shared quad index buffer past the largest referenced
    /// extent (arena high-water marks and non-arena sections' index
    /// counts). The contents are the pure [`QUAD_INDEX_PATTERN`] stream,
    /// so growth is one geometric re-create + pattern upload. Returns
    /// whether the buffer was replaced (recorded bundles referencing it
    /// must re-record).
    fn ensure_shared_quad_index_capacity(&mut self) -> bool {
        let mut needed = self
            .live_sections
            .values()
            .map(|section| section.opaque_index_total)
            .max()
            .unwrap_or(0);
        for arena in self.region_arenas.values() {
            needed = needed.max(arena.index_extent());
        }
        if needed <= self.shared_quad_index_capacity {
            return false;
        }
        let quads = needed.div_ceil(6).next_power_of_two().max(64);
        let capacity = quads * 6;
        let buffer = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("shared-quad-indices"),
            size: u64::from(capacity) * 4,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.ctx.queue.write_buffer(
            &buffer,
            0,
            bytemuck::cast_slice(&quad_index_pattern(capacity)),
        );
        self.shared_quad_index_buffer = buffer;
        self.shared_quad_index_capacity = capacity;
        true
    }

    /// Write dirty region-arena vertex streams to their GPU buffers
    /// through the persistent staging ring, under this frame's DMA byte
    /// cap. Runs at the upload boundary so the render pass reads
    /// immutable arena state. Staged inserts land as slot-range DMA
    /// copies — counted in `region_partial_uploads` and
    /// `staging_ring_uploads`. Also ticks the idle-slab reclaim clock:
    /// an arena empty for `idle_slab_reclaim_frames` retires its
    /// buffers, and the shared index buffer grows to cover whatever
    /// committed.
    fn flush_region_arenas(&mut self) {
        let mut replaced = false;
        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("region-arena-flush"),
            });
        let mut dma_remaining = self.transfer_budget.frame_dma_cap_bytes;
        let slab = self.transfer_budget.arena_slab_bytes as usize;
        // One encoder spans every staged copy below: slots used by an
        // unsubmitted copy stay out of rotation until the submit.
        let mut any_partial = false;
        self.staging_ring.begin_batch();
        for arena in self.region_arenas.values_mut() {
            let (partial, buffers_replaced) = arena.flush_gpu(
                &self.ctx.device,
                &self.ctx.queue,
                &mut encoder,
                &mut self.staging_ring,
                &mut dma_remaining,
                slab,
            );
            self.region_partial_uploads += u64::from(partial);
            any_partial |= partial > 0;
            replaced |= buffers_replaced;
        }
        self.ctx.queue.submit([encoder.finish()]);
        self.staging_ring_uploads = self.staging_ring.staging_ring_uploads;
        self.staging_ring_allocs = self.staging_ring.staging_ring_allocs;
        self.staging_ring_dma_defers = self.staging_ring.staging_ring_dma_defers;
        // Idle-slab reclaim: an arena whose slots all left keeps its
        // buffers for the grace period (a chunk re-entering the region
        // then reuses them), then retires.
        let grace = self.transfer_budget.idle_slab_reclaim_frames;
        for arena in self.region_arenas.values_mut() {
            if arena.slots.is_empty() {
                arena.empty_frames += 1;
            } else {
                arena.empty_frames = 0;
            }
        }
        self.region_arenas
            .retain(|_, arena| !arena.slots.is_empty() || arena.empty_frames < grace);
        if self.ensure_shared_quad_index_capacity() {
            replaced = true;
        }
        if replaced || any_partial {
            // Either a retired arena buffer was replaced or a pending slot
            // finished staging onto the GPU — bump the residency revision so
            // render bundles and the GPU-indirect pack cache observe it.
            self.cull_world_revision += 1;
        }
    }

    /// Enable/disable the shared region-arena opaque path; `false` keeps
    /// per-section opaque buffers (still bucket-culled when ranges
    /// exist). Sections already installed keep their storage — the flag
    /// applies to new installs.
    pub fn set_region_arena_enabled(&mut self, enabled: bool) {
        self.arena_enabled = enabled;
    }

    /// Per-rendered-frame upload boundary: measure the frame interval for
    /// the budget's adaptive controller, open a fresh
    /// [`ChunkUploadBudget`] frame, adapt the per-frame cap to the windowed
    /// P95, then drain queued section uploads through it. Runs once per
    /// composed or plain world pass.
    pub(in crate::renderer) fn begin_render_upload_frame(&mut self) {
        self.drain_mesh_results();
        let now = Instant::now();
        if let Some(last) = self.last_render_instant.replace(now) {
            let ms = now.duration_since(last).as_secs_f64() * 1_000.0;
            if ms.is_finite() && ms > 0.0 {
                self.upload_frame_ms.push_back(ms);
                while self.upload_frame_ms.len() > UPLOAD_P95_WINDOW {
                    self.upload_frame_ms.pop_front();
                }
            }
        }
        self.upload_budget.begin_frame();
        if self.external_p95_feed {
            // An external frame-cost feed (the window's
            // `observe_frame_p95_ms`, carrying frame WORK time) owns
            // `adapt`: this ring's render-to-render interval is
            // vsync-quantized like the frame period, so adapting on it
            // would pin the hold band or double-throttle beside the
            // honest signal. The interval P95 still refreshes for the
            // `last_upload_frame_p95_us` diagnostic.
            self.last_upload_frame_p95_us = if self.upload_frame_ms.is_empty() {
                0.0
            } else {
                self.upload_frame_p95_us()
            };
        } else if self.upload_frame_ms.is_empty() {
            // No measured interval yet — `adapt(0)` reads as "no
            // evidence of stress" and lets the adaptive cap regrow.
            self.upload_budget.adapt(0.0);
            self.last_upload_frame_p95_us = 0.0;
        } else {
            // The counted live feedback edge: real measured frame P95.
            let p95_ms = self.upload_frame_p95_us() / 1_000.0;
            self.last_upload_frame_p95_us = p95_ms * 1_000.0;
            self.upload_budget.adapt(p95_ms * 1_000.0);
            self.upload_budget_p95_observations += 1;
        }
        self.drain_pending_uploads();
        self.flush_region_arenas();
        // Periodic pipeline-cache persist: `get_data` snapshots the
        // driver cache accumulated since the last flush; shutdown covers
        // the final write via `GpuDevice::drop`.
        if self.pipeline_cache_save_at.elapsed() >= std::time::Duration::from_secs(30) {
            self.pipeline_cache_save_at = std::time::Instant::now();
            self.ctx.save_pipeline_cache();
        }
    }

    /// The last player world position reported through
    /// [`Self::set_player_position`]; the upload drain's Priority-0 path
    /// admits sections within one section (16 m) of it ahead of the
    /// budget.
    pub fn set_player_position(&mut self, position: [f32; 3]) {
        self.player_position = position;
    }

    /// The ring priority for one queued coord: concentric horizontal distance
    /// rings first, then vertical distance from the player's section Y. That
    /// fills complete columns smoothly outward around the player instead of
    /// popping isolated underground/sky sections in random order.
    fn upload_priority(&self, coord: SectionCoord) -> u32 {
        let player_section = SectionCoord(
            (self.player_position[0] / 16.0).floor() as i32,
            (self.player_position[1] / 16.0).floor() as i32,
            (self.player_position[2] / 16.0).floor() as i32,
        );
        let dx = i64::from(coord.0 - player_section.0);
        let dy = i64::from(coord.1 - player_section.1);
        let dz = i64::from(coord.2 - player_section.2);
        let horiz_d2 = dx * dx + dz * dz;
        let score = horiz_d2.saturating_mul(16).saturating_add(dy * dy);
        u32::MAX.saturating_sub(u32::try_from(score.min(i64::from(u32::MAX))).unwrap_or(u32::MAX))
    }

    /// Mirror one freshly-queued `pending_uploads` entry into the
    /// byte-pacing ring — requeues generation-bump the stale entry so a
    /// rebuilt payload never drains twice.
    fn push_upload_ring(&mut self, coord: SectionCoord) {
        let bytes = self.pending_uploads[&coord].upload_bytes;
        let key = SectionKey {
            dim: DimIndex::OVERWORLD,
            cx: coord.0,
            sy: coord.1,
            cz: coord.2,
        };
        let priority = self.upload_priority(coord);
        self.upload_ring.push(priority, bytes, key, ());
    }

    /// Admit queued section uploads through the open [`ChunkUploadBudget`]
    /// frame and install the ones that fit; the rest stay queued for later
    /// frames. Priority-0 first: sections within one section (16 m) of the
    /// player bypass the budget and install immediately — a near edit
    /// must swap its slot atomically this frame, never X-ray-flicker
    /// behind a far upload. The remainder drains through
    /// [`FramePacingUploadRing`]'s proximity-ordered, per-frame
    /// byte-paced walk. Returns the number installed this frame.
    fn drain_pending_uploads(&mut self) -> usize {
        if self.pending_uploads.is_empty() {
            return 0;
        }
        let mut admitted = 0;
        let player_section = SectionCoord(
            (self.player_position[0] / 16.0).floor() as i32,
            (self.player_position[1] / 16.0).floor() as i32,
            (self.player_position[2] / 16.0).floor() as i32,
        );
        let player_chunk = (player_section.0, player_section.2);
        if self.upload_ring_anchor_chunk != Some(player_chunk) && !self.pending_uploads.is_empty() {
            self.upload_ring_anchor_chunk = Some(player_chunk);
            self.upload_ring.clear();
            let keys: Vec<SectionCoord> = self.pending_uploads.keys().copied().collect();
            for coord in keys {
                self.push_upload_ring(coord);
            }
        }
        let near = |coord: &SectionCoord| {
            (coord.0 - player_section.0).abs() <= 2
                && (coord.1 - player_section.1).abs() <= 2
                && (coord.2 - player_section.2).abs() <= 2
        };
        // Priority-0: every resident edit within ±2 sections of the player
        // bypasses the budget immediately (no X-ray flicker), AND up to 8
        // nearest newly-arriving sections right around the player install
        // promptly so the player never stands over missing foreground holes.
        const MAX_NEW_NEAR_P0_PER_FRAME: usize = 8;
        let mut coords = std::mem::take(&mut self.upload_drain_scratch);
        coords.clear();
        let mut new_near: Vec<(i64, SectionCoord)> = Vec::new();
        for coord in self.pending_uploads.keys() {
            if !near(coord) {
                continue;
            }
            if self.live_sections.contains_key(coord) {
                coords.push(*coord);
            } else {
                let dx = i64::from(coord.0 - player_section.0);
                let dy = i64::from(coord.1 - player_section.1);
                let dz = i64::from(coord.2 - player_section.2);
                new_near.push((dx * dx + dy * dy + dz * dz, *coord));
            }
        }
        if new_near.len() > MAX_NEW_NEAR_P0_PER_FRAME {
            new_near.select_nth_unstable_by_key(MAX_NEW_NEAR_P0_PER_FRAME, |&(d2, c)| (d2, c));
            new_near.truncate(MAX_NEW_NEAR_P0_PER_FRAME);
        }
        new_near.sort_unstable_by_key(|&(d2, c)| (d2, c));
        for (_, coord) in new_near {
            coords.push(coord);
        }
        for coord in coords.drain(..) {
            if let Some(pending) = self.pending_uploads.remove(&coord) {
                self.admitted_uploads += 1;
                self.install_pending_upload(coord, pending);
                admitted += 1;
            }
        }
        self.upload_drain_scratch = coords;
        // Non-P0: the ring orders candidates by proximity score and caps
        // the bytes this frame may stage; `ChunkUploadBudget` still gates
        // each admission on the live dual (bytes + µs) allowance. Entries
        // the budget rejects go back onto the ring for a later frame;
        // ring entries whose pending payload was dropped elsewhere
        // (reconcile retain, P0 install) drain once and self-heal.
        let mut ring_out = std::mem::take(&mut self.upload_ring_scratch);
        ring_out.clear();
        let budget_bytes = self.upload_budget.remaining_bytes();
        self.upload_ring
            .drain_frame_budget(budget_bytes, &mut ring_out);
        for (key, ()) in ring_out.drain(..) {
            let coord = SectionCoord(key.cx, key.sy, key.cz);
            let Some(pending) = self.pending_uploads.get(&coord) else {
                continue;
            };
            let (bytes, cost_us) = (pending.upload_bytes, pending.cost_us);
            if !self.upload_budget.try_schedule(bytes, cost_us) {
                self.deferred_uploads += 1;
                self.upload_ring
                    .push(self.upload_priority(coord), bytes, key, ());
                continue;
            }
            let Some(pending) = self.pending_uploads.remove(&coord) else {
                continue;
            };
            self.admitted_uploads += 1;
            self.install_pending_upload(coord, pending);
            admitted += 1;
        }
        self.upload_ring_scratch = ring_out;
        if admitted > 0 {
            self.shadow_cache.invalidate();
        }
        admitted
    }

    /// Install one admitted pending upload — the shared tail of both
    /// drain passes. Prefers the worker-built geometry when it is still
    /// for this exact packed payload; otherwise converts inline.
    fn install_pending_upload(&mut self, coord: SectionCoord, pending: PendingSectionUpload) {
        let fluid_surface = self.fluid_surface;
        let completed = self.completed_geometry.remove(&coord).filter(|done| {
            Arc::ptr_eq(&done.packed, &pending.packed) && done.fluid_surface == fluid_surface
        });
        match completed {
            Some(done) => self.install_live_section_geometry(
                coord,
                &pending.packed,
                pending.packed_digest,
                translucent_order_digest(&pending.order),
                pending.order.len() as u32,
                pending.buckets,
                done.opaque_bucket_ranges,
                done.geometry,
            ),
            None => self.install_live_section(
                coord,
                &pending.packed,
                pending.packed_digest,
                &pending.order,
                pending.buckets,
            ),
        }
    }

    /// The active per-frame chunk-upload budget.
    pub fn upload_budget(&self) -> &ChunkUploadBudget {
        &self.upload_budget
    }

    /// Replace the upload budget outright (tests/embedders tuning caps).
    pub fn set_upload_budget(&mut self, budget: ChunkUploadBudget) {
        self.upload_budget = budget;
    }

    /// Section uploads currently queued awaiting budget admission.
    pub fn pending_upload_count(&self) -> usize {
        self.pending_uploads.len()
    }

    /// Push an adaptive [`ComputeStrategy`] into the renderer: the memory
    /// topology selects the chunk-upload budget preset, mesh-worker
    /// concurrency hint and [`TransferTopologyBudget`] (staging-ring
    /// slots/bytes, arena slab size, idle-slab reclaim grace, per-frame
    /// DMA cap). Render scale and shadow quality are deliberately NOT
    /// touched — memory topology is a transfer-layer decision, so UMA
    /// keeps the user's `Native100` and chosen shadow preset exactly like
    /// a discrete GPU does. Returns the current negotiated shadow
    /// quality for callers that still consume it.
    pub fn apply_compute_strategy(&mut self, strategy: &ComputeStrategy) -> BuiltinShadowQuality {
        let (budget, workers) = strategy_upload_defaults(strategy);
        self.upload_budget = budget;
        self.mesh_worker_threads = workers;
        self.mesh_pool.set_threads(workers);
        self.transfer_budget =
            TransferTopologyBudget::for_topology(strategy.memory, self.memory_footprint_class);
        self.staging_ring
            .reconfigure(&self.ctx.device, &self.transfer_budget);
        self.compute_strategy_apply_count += 1;
        self.staging_ring_uploads = self.staging_ring.staging_ring_uploads;
        self.staging_ring_allocs = self.staging_ring.staging_ring_allocs;
        self.staging_ring_dma_defers = self.staging_ring.staging_ring_dma_defers;
        self.shadow_quality
    }

    /// The active [`TransferTopologyBudget`] — staging-ring geometry,
    /// arena slab size, idle-slab grace and per-frame DMA cap derived
    /// from the last applied memory topology (never visual settings).
    pub fn transfer_topology_budget(&self) -> TransferTopologyBudget {
        self.transfer_budget
    }

    /// Override the host RAM class used when a strategy's memory topology
    /// re-derives [`Self::transfer_budget`] (embedders that know the
    /// profile better than the detector — e.g. tests — set this before
    /// [`Self::apply_compute_strategy`]).
    pub fn set_memory_footprint_class(&mut self, class: MemoryFootprintClass) {
        self.memory_footprint_class = class;
    }

    /// Times [`Self::apply_compute_strategy`] has configured the renderer.
    pub fn compute_strategy_apply_count(&self) -> u64 {
        self.compute_strategy_apply_count
    }

    /// Whether a full compute strategy has been applied at least once.
    /// Construction seeds only the non-visual halves (upload budget,
    /// mesh-worker hint); this reports explicit full applications.
    pub fn compute_strategy_applied(&self) -> bool {
        self.compute_strategy_apply_count > 0
    }

    pub fn live_section_count(&self) -> usize {
        self.live_sections.len()
    }

    /// Snapshot the section/culling counters behind the F3 `C:` line.
    pub fn f3_section_stats(&self) -> F3SectionStats {
        let total = self.live_section_count();
        let culled = self.cull_result.len();
        F3SectionStats {
            rendered: total.saturating_sub(culled),
            total,
            culled,
            hiz_culled: self.hiz_culled_sections,
            subpixel_culled: self.subpixel_culled_sections,
            mesh_jobs_pending: self
                .bg_mesh_jobs_submitted
                .saturating_sub(self.bg_mesh_jobs_completed),
            pending_uploads: self.pending_uploads.len(),
            deferred_uploads: self.deferred_uploads,
            mesh_workers: self.mesh_worker_threads,
            staging_ring_uploads: self.staging_ring.staging_ring_uploads,
            staging_ring_fallbacks: self.staging_ring.staging_ring_fallbacks,
            staging_ring_dma_defers: self.staging_ring.staging_ring_dma_defers,
            staging_ring_poll_waits: self.staging_ring.staging_ring_poll_waits,
            staging_ring_poll_wait_us: self.staging_ring.staging_ring_poll_wait_us,
        }
    }

    /// Update the `section` uniform (world origin + biome tint).
    pub fn set_section_origin(&mut self, origin: [f32; 3]) {
        let uniforms = SectionUniforms {
            origin,
            _pad0: 0.0,
            biome_tint: self.biome_tint,
            biome_tint_strength: self.biome_tint_strength,
            // `origin` arrives as an exact `coord * 16` f32 — recover the
            // integer block coordinate for the camera-relative decode.
            origin_i: [
                origin[0].round() as i32,
                origin[1].round() as i32,
                origin[2].round() as i32,
            ],
            _pad_origin_i: 0,
        };
        self.ctx
            .queue
            .write_buffer(&self.section_ubo, 0, bytemuck::bytes_of(&uniforms));
    }

    /// Live sections whose opaque stream is resident in a [`RegionArena`].
    ///
    /// O(#regions), not O(#sections): an arena slot is created and retired
    /// together with its section's residency, so the sum is the resident
    /// subset of `live_sections` — the quantity both the draw-uniform
    /// reservation and the fallback-walk skip need every composed pass.
    fn arena_resident_section_count(&self) -> usize {
        self.region_arenas
            .values()
            .map(|arena| arena.slots.len())
            .sum()
    }

    /// Upper bound on one composed pass's dynamic-offset draw records.
    ///
    /// On the GPU-indirect path every arena-resident section is drawn from a
    /// single uniform record (`record_indirect_terrain` binds one record for
    /// the whole indirect submission and only swaps group 0 per run), so only
    /// the sections that are *not* arena-resident can pay the per-direction
    /// bucket draws — reserving `DIRECTION_BUCKETS` records for all of them
    /// was 8x the uniform VRAM a fully arena-resident world needs. The CPU
    /// path keeps the full bucket reservation because `encode_opaque_terrain`
    /// draws arena runs and per-section buckets from the same pool.
    ///
    /// `ensure_draw_capacity` adds 50% headroom on top and is re-evaluated
    /// before every composed pass, so a mid-frame residency change (which
    /// only ever *adds* fallback sections between two reservations) cannot
    /// overflow the pool.
    pub(in crate::renderer) fn composited_draw_reservation(&self, use_indirect: bool) -> usize {
        let pending = self.pending_uploads.len();
        let bucket_sections = if use_indirect {
            self.opaque_fallback_sections + pending
        } else {
            self.arena_resident_section_count() + self.opaque_fallback_sections + pending
        };
        // One shared record for the whole live translucent batch, plus one for
        // the standalone scene, plus the GPU-indirect submission record — the
        // same `3` the previous estimate reserved. The translucent lane no
        // longer scales with residency: every live section shares the arena's
        // single vertex/index pair, one shared draw uniform and one group-3
        // metadata table, so an ocean of a thousand water sections reserves
        // exactly what an empty world does.
        //
        // The shaped baked terrain does not scale either: all of its sections
        // share one `view_proj` uniform per phase (one opaque, one
        // translucent), and the few record slots a section whose transform is
        // not a pure translation would need are carried from the last batch
        // prepare (always zero for vanilla shaped sections).
        bucket_sections * DIRECTION_BUCKETS
            + 1
            + usize::from(self.scene.is_some())
            + 3
            + self.subworld_gpu.entry_count()
            + self.baked_draw_uniform_reservation()
            + self.subworld_gpu.batch_count()
            + usize::from(self.entity_ber.is_some())
            + self.particle_draw_slots()
    }

    /// Draw-uniform records the shaped baked-terrain lane reserves for one
    /// composed pass: one shared `view_proj` uniform for the opaque phase and
    /// one for the translucent phase, plus a record for each section whose
    /// transform is not a pure translation (none for vanilla shaped terrain).
    ///
    /// Independent of how many shaped sections are resident — a forest with
    /// 2,000 of them reserves exactly two, where the per-section draw it
    /// replaced reserved 2,000. Diagnostic/test surface for
    /// [`Self::composited_draw_reservation`].
    pub fn baked_draw_uniform_reservation(&self) -> usize {
        2 + self.baked_matrix_fallbacks
    }

    /// Grow the dynamic-offset draw-uniform pool past `needed` records
    /// (rebuilds the buffer + bind group; steady frames never hit this).
    pub(in crate::renderer) fn ensure_draw_capacity(&mut self, needed: usize) {
        let bytes = needed as u64 * u64::from(DRAW_UNIFORM_STRIDE);
        if bytes <= self.composite.draw_capacity {
            return;
        }
        let records = (needed as u64).max(64) + needed as u64 / 2;
        let capacity = records * u64::from(DRAW_UNIFORM_STRIDE);
        let draw_ubo = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("composite-draw-uniforms"),
            size: capacity,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let draw_bg = self
            .ctx
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("composite-draw-bind-group"),
                layout: &self.composite.draw_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &draw_ubo,
                        offset: 0,
                        size: wgpu::BufferSize::new(u64::from(DRAW_UNIFORM_STRIDE)),
                    }),
                }],
            });
        self.composite.draw_ubo = draw_ubo;
        self.composite.draw_bg = draw_bg;
        self.composite.draw_capacity = capacity;
        // Cached terrain bundles capture `&self.composite.draw_bg`, so replacing
        // the draw uniform pool must invalidate any previously recorded bundle.
        self.terrain_bundle = None;
        self.terrain_bundle_key = None;
    }

    /// `MEGU_WATER_SURFACE_WGSL` resources — the pass binds the frame's
    /// shadow-receiver uniform (camera + celestial state) so water picks
    /// up day/night shading for free. Created on first decoded water.
    pub(in crate::renderer) fn ensure_water(&mut self) -> &WaterGpu {
        if self.water.is_none() {
            let device = &self.ctx.device;
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("water-layout"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                }],
            });
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("water-pipeline-layout"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("water-surface"),
                source: wgpu::ShaderSource::Wgsl(Cow::Owned(water_surface_wgsl(
                    self.target_format,
                ))),
            });
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("water-surface"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[Some(WATER_VERTEX_LAYOUT)],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState::default(),
                }),
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: self.target_format,
                        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: self.ctx.pipeline_cache(),
            });
            let uniform = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("water-uniform"),
                size: std::mem::size_of::<ShadowUniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("water-bind-group"),
                layout: &layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                }],
            });
            self.water = Some(WaterGpu {
                pipeline,
                uniform,
                bind_group,
            });
        }
        self.water.as_ref().expect("water ensured")
    }
}

#[cfg(test)]
mod fluid_layer_state_tests {
    use super::*;

    use megu_client_mesh::NO_FLUID;

    /// One packed vertex in the layout `client-port::packed::pack_quad` writes,
    /// with the layer and fluid kind in their real bit lanes.
    fn packed(state_id: u32, layer: Layer, fluid_kind: u8) -> PackedVertex {
        PackedVertex {
            position: 0,
            state_id,
            attributes: ((layer as u32) << ATTR_LAYER_SHIFT)
                | (u32::from(fluid_kind) << ATTR_FLUID_SHIFT),
            tint: 0,
        }
    }

    /// A waterlogged cell's water surface packs the **host block's** state id
    /// (`seagrass`) on a `Layer::Fluid` + `WATER` vertex. Resolving that id
    /// against `state_sprites` looked the seagrass sprite up and painted it
    /// across the water; the rewrite has to land the water row instead, and it
    /// has to leave every non-water vertex alone.
    #[test]
    fn waterlogged_water_resolves_the_water_row_not_the_host_block() {
        // `max_id + 1` of a table whose last block state is 899.
        let water_row = 900;
        let host_block_state = 42;
        let rows = [Some(water_row), None];
        let mut geometry = LiveSectionGeometry::default();
        geometry
            .translucent
            .push(packed(host_block_state, Layer::Fluid, WATER));
        // Lava has no row in this atlas: the vertex keeps the host block's id.
        geometry
            .opaque
            .push(packed(host_block_state, Layer::Fluid, LAVA));
        // A dry cutout plant, and a fluid-layer vertex with no fluid kind, are
        // both untouched.
        geometry
            .opaque
            .push(packed(host_block_state, Layer::Cutout, NO_FLUID));
        geometry
            .opaque
            .push(packed(host_block_state, Layer::Fluid, NO_FLUID));

        apply_fluid_state_rows(rows, &mut geometry);

        assert_eq!(
            geometry.translucent[0].state_id, water_row,
            "a waterlogged cell's water face must sample block/water_still, \
             never the seagrass sprite its host block names"
        );
        assert_eq!(geometry.opaque[0].state_id, host_block_state);
        assert_eq!(geometry.opaque[1].state_id, host_block_state);
        assert_eq!(geometry.opaque[2].state_id, host_block_state);
    }

    /// Both fluids get their own row, and an atlas that supplied neither leaves
    /// the whole stream byte-identical (`set_block_state_face_sprites` reports
    /// `None`/`None` for a jar-less or pack-only install).
    #[test]
    fn each_fluid_takes_its_own_row_and_a_missing_row_is_a_no_op() {
        let (water_row, lava_row) = (900, 901);
        let mut geometry = LiveSectionGeometry::default();
        geometry.translucent.push(packed(7, Layer::Fluid, WATER));
        geometry.opaque.push(packed(7, Layer::Fluid, LAVA));

        apply_fluid_state_rows([Some(water_row), Some(lava_row)], &mut geometry);
        assert_eq!(geometry.translucent[0].state_id, water_row);
        assert_eq!(geometry.opaque[0].state_id, lava_row);

        let mut untouched = LiveSectionGeometry::default();
        untouched.translucent.push(packed(7, Layer::Fluid, WATER));
        apply_fluid_state_rows([None, None], &mut untouched);
        assert_eq!(untouched.translucent[0].state_id, 7);
    }

    /// The attribute lanes the rewrite decodes are the ones the packer writes:
    /// `Layer` at bits 13..15 and `fluid_kind` at bits 15..17.
    #[test]
    fn the_attribute_lanes_match_the_packed_vertex_layout() {
        for layer in [
            Layer::Opaque,
            Layer::Cutout,
            Layer::Translucent,
            Layer::Fluid,
        ] {
            for fluid_kind in [NO_FLUID, WATER, LAVA] {
                let vertex = packed(0, layer, fluid_kind);
                assert_eq!(
                    (vertex.attributes >> ATTR_LAYER_SHIFT) & ATTR_LANE_MASK,
                    layer as u32
                );
                assert_eq!(
                    (vertex.attributes >> ATTR_FLUID_SHIFT) & ATTR_LANE_MASK,
                    u32::from(fluid_kind)
                );
            }
        }
        assert_eq!(Layer::Fluid as u32, 3, "`pack_quad` shifts `as u32`");
    }

    #[test]
    fn translucent_tail_keeps_water_row_across_resorts() {
        let host_seagrass = 142u32;
        let water_row = 1200u32;
        let mut tail = vec![packed(host_seagrass, Layer::Fluid, WATER); 4];
        apply_fluid_state_rows_slice([Some(water_row), None], &mut tail);
        let streams = reorder_tail_streams(&tail, &[0], &[0], [0.0; 3], FluidSurface::Vanilla)
            .expect("non-empty tail reorders");
        assert!(
            streams
                .translucent
                .iter()
                .all(|v| v.state_id == water_row),
            "re-sorted waterlogged seagrass fluid face must stay on water_still, never seagrass"
        );
    }

    impl GpuRenderer {
        pub(crate) fn uploaded_section_coords_for_test(&mut self) -> &mut Vec<SectionCoord> {
            &mut self.uploaded_section_coords
        }

        pub(crate) fn shaped_sidecar_counts_for_test(&self) -> (usize, usize) {
            (
                self.external_baked_sections.len(),
                self.external_unpacked_sections.len(),
            )
        }
    }
}
