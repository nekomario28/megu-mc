// SPDX-License-Identifier: LGPL-3.0-or-later
//! Entity/BER meshes, nameplates, flame and additive overlays, the
//! inventory paper doll, entity FX billboards, the precipitation column
//! window ([`PrecipitationColumnCache`]), and particle billboards/gpu
//! instancing.

use super::*;

impl GpuRenderer {
    /// Backwards-compatible entity/BER staging entry point. Callers with
    /// world light data should use `set_entity_and_ber_meshes_lit`.
    pub fn set_entity_and_ber_meshes(&mut self, meshes: Vec<(&ExtrudedMesh, [f32; 3], [f32; 3])>) {
        self.set_entity_and_ber_meshes_lit(meshes, |_, _, _| (0, 15));
    }

    /// Stage every entity and BER quad with its own world-light sample.
    /// Shadow-capable frames use the decoded `MEGU_TERRAIN_LIT_WGSL`
    /// receiver; shadow-disabled frames retain the composite lit
    /// fallback, now with the RGB tint modulated by
    /// [`vanilla_light_brightness`] so `Shadows: Off` still darkens in
    /// caves and brightens beside torches.
    pub fn set_entity_and_ber_meshes_lit(
        &mut self,
        meshes: Vec<(&ExtrudedMesh, [f32; 3], [f32; 3])>,
        mut sample_light: impl FnMut(f32, f32, f32) -> (u8, u8),
    ) {
        let mut geometry = std::mem::take(&mut self.entity_ber_scratch);
        build_entity_ber_geometry_into(
            &mut geometry,
            &meshes,
            &mut sample_light,
            self.entity_light_daylight,
        );
        if self.shadow_active && self.shadow.is_some() {
            let _ = self.upload_lit_terrain(&geometry.lit_vertices, &geometry.lit_indices);
        } else {
            self.lit_terrain = None;
        }

        let (allocs, reuses) = stage_dynamic_geometry(
            &self.ctx,
            &mut self.entity_ber,
            &geometry.vertices,
            &geometry.indices,
        );
        let (alpha_allocs, alpha_reuses) = stage_dynamic_geometry(
            &self.ctx,
            &mut self.entity_ber_translucent,
            &geometry.translucent_vertices,
            &geometry.translucent_indices,
        );
        self.dynamic_buffer_allocs += allocs + alpha_allocs;
        self.dynamic_ring_reuses += reuses + alpha_reuses;
        self.entity_ber_scratch = geometry;
    }

    /// Stage entity and block-entity meshes with per-mesh atlas UV windows.
    /// Each quad's local UVs are remapped into its optional normalized atlas
    /// rectangle; `None` leaves the local UVs untouched for the white
    /// fallback path. The owned input vector is consumed directly, and the
    /// renderer reuses its preallocated geometry scratch.
    pub fn set_entity_and_ber_meshes_textured(
        &mut self,
        meshes: Vec<TexturedEntityBerMesh<'_>>,
        light_at: impl Fn(f32, f32, f32) -> (u8, u8),
    ) {
        let mut geometry = std::mem::take(&mut self.entity_ber_scratch);
        build_entity_ber_geometry_mapped_into(
            &mut geometry,
            meshes,
            &mut |x, y, z| light_at(x, y, z),
            self.entity_light_daylight,
        );
        self.lit_terrain = None;
        let (allocs, reuses) = stage_dynamic_geometry(
            &self.ctx,
            &mut self.entity_ber,
            &geometry.vertices,
            &geometry.indices,
        );
        let (alpha_allocs, alpha_reuses) = stage_dynamic_geometry(
            &self.ctx,
            &mut self.entity_ber_translucent,
            &geometry.translucent_vertices,
            &geometry.translucent_indices,
        );
        self.dynamic_buffer_allocs += allocs + alpha_allocs;
        self.dynamic_ring_reuses += reuses + alpha_reuses;
        self.entity_ber_scratch = geometry;
    }

    /// Stage this frame's vanilla 3-D entity nameplates.
    ///
    /// `plates` is what
    /// [`crate::live_session::LiveSession::entity_nameplates`] resolved for the
    /// frame (player-list names, `CustomName`/`CustomNameVisible`, the
    /// crosshair target, sneaking, invisibility and vanilla's 64-block squared
    /// distance gate); [`nameplate_quads`] turns each into the world-space
    /// billboard triangles this lane draws in the entity phase. An empty slice
    /// clears the lane, so a frame that hides names (`Minecraft.renderNames()`
    /// off) stages nothing.
    pub fn set_entity_nameplates(&mut self, plates: &[EntityNameplate], camera: &Camera) {
        self.entity_nameplates.clear();
        if plates.is_empty() {
            return;
        }
        let quads = nameplate_quads(plates, camera);
        self.entity_nameplates.extend(quads);
    }

    /// Number of staged nameplate vertices — the lane's observable staging
    /// state for tests and telemetry.
    pub fn entity_nameplate_vertex_count(&self) -> usize {
        self.entity_nameplates.len()
    }

    /// Stage vanilla's entity auxiliary quads: the burning-body flame
    /// billboards `EntityRenderDispatcher.renderFlame` emits before the model.
    ///
    /// The meshes are **world space** (the billboards bake the frame's camera
    /// basis, exactly like vanilla's dispatcher pose, so nothing here can be
    /// cached against an entity pose) and their UVs are already in block-atlas
    /// space. Every vertex is stamped with vanilla's fixed
    /// `setLight(240)` word and drawn on the cutout block sheet with the
    /// light-map lane, which is what `renderFlame` asks the frame for.
    pub fn set_entity_flame_quads(&mut self, meshes: &[&ExtrudedMesh]) {
        let mut geometry = std::mem::take(&mut self.entity_flame_scratch);
        // The scratch outlives the frame, so an empty list has to clear it —
        // otherwise the last burning entity's sheets stay on the ring after it
        // stops burning.
        geometry.vertices.clear();
        geometry.indices.clear();
        append_entity_flame_quads(&mut geometry.vertices, &mut geometry.indices, meshes);
        let (allocs, reuses) = stage_dynamic_geometry(
            &self.ctx,
            &mut self.entity_flame,
            &geometry.vertices,
            &geometry.indices,
        );
        self.dynamic_buffer_allocs += allocs;
        self.dynamic_ring_reuses += reuses;
        self.entity_flame_scratch = geometry;
    }

    /// Number of flame quads the last [`Self::set_entity_flame_quads`] staged
    /// (`0` when nothing is burning, or when the pass failed closed).
    pub fn staged_entity_flame_quads(&self) -> usize {
        self.entity_flame
            .as_ref()
            .map_or(0, |ring| ring.index_count as usize / 6)
    }

    /// Stage the additive, lightmap-free entity overlay lane: worn-armor foil
    /// (`RenderType.armorEntityGlint`) and the emissive layers the appearance
    /// facts flagged (`RenderType.eyes`). Both are painted after the lit
    /// entity/BER draw and before translucent terrain, which is where vanilla
    /// layers them.
    ///
    /// An empty slice clears both lanes, so an entity whose facts carry no
    /// overlay contributes no geometry at all.
    pub fn set_entity_additive_overlays(
        &mut self,
        overlays: &[crate::entity_overlay_pass::EntityAdditiveOverlay<'_>],
    ) {
        self.entity_overlay_pass
            .stage(&self.ctx.device, &self.ctx.queue, overlays);
    }

    /// Advance the wall clock the glint texture matrix scrolls on. The window
    /// calls this every frame — `setupGlintTexturing` reads
    /// `Util.getMillis()`, not a tick counter, so the 20 Hz entity staging
    /// cadence must not freeze it.
    pub fn set_entity_overlay_clock(&mut self, clock_secs: f32) {
        self.entity_overlay_clock = if clock_secs.is_finite() {
            clock_secs.max(0.0)
        } else {
            0.0
        };
    }

    /// Stage this frame's inventory paper doll, or clear the lane with `None`.
    ///
    /// Vanilla owner: `InventoryScreen.renderBg`'s
    /// `renderEntityInInventoryFollowsMouse` and
    /// `CreativeModeInventoryScreen.renderBg`'s equivalent. Megu owner: the
    /// window builds the rig geometry and the well's clip matrix from the
    /// screen's own `PlayerPaperDollView` and hands them over here, so this
    /// call never re-derives a pose, a scale or a rect.
    ///
    /// The geometry ring is grow-only, so a steady inventory screen rewrites
    /// the same two buffers every frame.
    pub fn set_inventory_paper_doll(&mut self, draw: Option<&InventoryPaperDollDraw>) {
        match draw.filter(|draw| !draw.is_empty()) {
            Some(draw) => self
                .inventory_paper_doll
                .stage(&self.ctx.device, &self.ctx.queue, draw),
            None => self.inventory_paper_doll.clear(),
        }
    }

    /// Indices the paper doll will draw next frame (`0` when no inventory
    /// screen is open) — the lane's staging state for tests and telemetry.
    pub fn inventory_paper_doll_index_count(&self) -> u32 {
        self.inventory_paper_doll.index_count()
    }

    /// Frames the paper doll actually reached the target with.
    pub fn inventory_paper_doll_frames(&self) -> u64 {
        self.inventory_paper_doll_frames
    }

    /// Allocate the doll's dedicated depth attachment for this frame's surface.
    ///
    /// Runs before the encode and only while a doll is staged. The attachment
    /// spans the whole surface because a render area positioned at the well's
    /// origin has to stay inside it; [`InventoryPaperDollPass::encode`] is what
    /// clears it once per frame, scissored to the well.
    pub(in crate::renderer) fn ensure_inventory_paper_doll_targets(&mut self, width: u32, height: u32) {
        if self.inventory_paper_doll.index_count() == 0 {
            return;
        }
        self.inventory_paper_doll
            .ensure_depth(&self.ctx.device, width, height);
    }

    /// Draw the staged paper doll on top of the UI pass.
    ///
    /// Ordering is the whole point: the panel background (the well's black
    /// backdrop included) is already in the target, so the doll paints over it
    /// inside its own scissor; the depth attachment is cleared for this draw
    /// alone, so neither the world's depth nor a previous frame's doll can
    /// occlude it.
    pub(in crate::renderer) fn encode_inventory_paper_doll(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        width: u32,
        height: u32,
    ) {
        if self.inventory_paper_doll.index_count() == 0 {
            return;
        }
        if !self.inventory_paper_doll.atlas_loaded() {
            return;
        }
        self.inventory_paper_doll
            .encode(encoder, view, (width, height));
        self.inventory_paper_doll_frames += 1;
    }

    /// Stage this frame's lightning-bolt quads for the
    /// `RenderType.lightning()` lane, depth-sorted far-to-near around
    /// `camera_position` like vanilla's `sortOnUpload` upload sort.
    /// Called every frame beside the aux-quad particle staging — the bolt
    /// geometry is world-space and carries its own per-vertex colour, so
    /// it never touches the billboard stream.
    pub fn stage_entity_fx_lightning(
        &mut self,
        quads: &[megu_client_mesh::entity_aux_visuals::EntityAuxQuad],
        camera_position: [f32; 3],
    ) {
        self.entity_fx_pass
            .stage(&self.ctx.device, &self.ctx.queue, quads, camera_position);
    }

    /// Lightning quads currently staged in the fx lane.
    pub fn entity_fx_lightning_quad_count(&self) -> usize {
        self.entity_fx_pass.quad_count()
    }

    /// Stage this frame's lit textured lanes — the end-crystal and guardian
    /// beams (`entity_smooth_cutout` / `entity_cutout_no_cull`) and the
    /// slime outer shell (`entity_translucent`). Called every frame beside
    /// [`Self::stage_entity_fx_lightning`]: the beam phases advance on the
    /// render clock.
    ///
    /// Every vertex carries the entity's `OverlayTexture` colour
    /// (`EntityFxLitVertex::overlay`), so the pass can apply vanilla
    /// `rendertype_entity_solid.fsh`'s
    /// `mix(overlayColor.rgb, color.rgb, overlayColor.a)` — the hurt red and
    /// the creeper/TNT white flash — per entity instead of through an albedo
    /// multiply. `EntityFxLitGeometry::build_mesh_with_overlay` /
    /// [`crate::entity_fx_pass::entity_overlay`] are the staging seam for the
    /// entity loop; a mesh staged without one keeps `NO_OVERLAY` (the
    /// identity).
    pub fn stage_entity_fx_lit(&mut self, geometry: &crate::entity_fx_pass::EntityFxLitGeometry) {
        self.entity_fx_pass
            .stage_lit(&self.ctx.device, &self.ctx.queue, geometry);
    }

    /// Lit-lane quad counts currently staged, `(cutout, translucent)`.
    pub fn entity_fx_lit_quad_counts(&self) -> (usize, usize) {
        self.entity_fx_pass.lit_quad_counts()
    }

    /// Observation hook for vanilla `renderSnowAndRain`'s lane, as
    /// `(window columns, unloaded columns, window rebuilds, open-sky frames)`.
    ///
    /// A loaded world must report a full window
    /// ([`crate::world_env_pass::PRECIPITATION_COLUMN_QUAD_CAPACITY`] = `441`
    /// at the fancy radius), `0` open-sky frames, and a rebuild count that only
    /// grows when the camera crosses a block column or the world changes;
    /// everything else is the fallback and must be visible in a diagnostic.
    pub fn precipitation_column_stats(&self) -> (usize, u32, u64, u64) {
        (
            self.precipitation_columns.window_area(),
            self.precipitation_columns.missing,
            self.precipitation_columns.rebuilds,
            self.precipitation_open_sky_frames,
        )
    }

    /// `true` when the pinned biome artifact was missing for the last column
    /// window, so every column's `getPrecipitationAt` fell back to `NONE`.
    pub fn precipitation_biome_facts_missing(&self) -> bool {
        self.precipitation_columns.biome_facts_missing
    }

    /// Forward the item glint settings (`Options.glintSpeed` /
    /// `Options.glintStrength`) to every pass that scrolls the enchantment
    /// glint texture matrix: the entity/armor overlay lane and both
    /// first-person viewmodel lanes.
    pub fn set_glint_options(&mut self, speed: f32, strength: f32) {
        let fast = !self.uses_fancy_graphics();
        self.precipitation_columns.set_fast_graphics(fast);
        super::uniforms::set_live_clock_seconds(self.world_env_time_secs);
        self.entity_overlay_pass.set_glint_options(speed, strength);
        self.viewmodel_pass.set_glint_options(speed, strength);
        if let Some(offhand) = self.offhand_viewmodel_pass.as_mut() {
            offhand.set_glint_options(speed, strength);
        }
    }

    /// Quad counts the overlay lane currently holds, `(armor glint, emissive, energy swirl)`.
    pub fn entity_overlay_quad_counts(&self) -> (usize, usize, usize) {
        self.entity_overlay_pass.quad_counts()
    }

    /// Index counts the overlay lane currently holds, `(armor glint, emissive, energy swirl)`.
    pub fn entity_overlay_index_counts(&self) -> (u32, u32, u32) {
        self.entity_overlay_pass.index_counts()
    }

    /// The overlay frame uniform the last composed frame uploaded.
    pub fn entity_overlay_uniforms(&self) -> crate::entity_overlay_pass::EntityOverlayUniforms {
        self.entity_overlay_pass.uniforms()
    }

    /// Upload a fixed-capacity rain/snow sheet through the existing
    /// depth-tested alpha particle geometry ring.
    pub fn set_precipitation_sheet(&mut self, sheet: &PrecipitationSheet) {
        self.particle_vertex_scratch.clear();
        self.particle_index_scratch.clear();
        self.particle_alphas.clear();
        self.particle_instance_scratch.clear();
        if let Some(ring) = self.particle_instances.as_mut() {
            ring.count = 0;
        }
        for quad in sheet.quads.iter().take(sheet.len.min(MAX_DYNAMIC_QUADS)) {
            if !quad.color.iter().all(|value| value.is_finite())
                || !quad
                    .positions
                    .iter()
                    .flatten()
                    .all(|value| value.is_finite())
            {
                continue;
            }
            let edge_u = [
                quad.positions[1][0] - quad.positions[0][0],
                quad.positions[1][1] - quad.positions[0][1],
                quad.positions[1][2] - quad.positions[0][2],
            ];
            let edge_v = [
                quad.positions[3][0] - quad.positions[0][0],
                quad.positions[3][1] - quad.positions[0][1],
                quad.positions[3][2] - quad.positions[0][2],
            ];
            let cross = [
                edge_u[1] * edge_v[2] - edge_u[2] * edge_v[1],
                edge_u[2] * edge_v[0] - edge_u[0] * edge_v[2],
                edge_u[0] * edge_v[1] - edge_u[1] * edge_v[0],
            ];
            let length = (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt();
            if !length.is_finite() || length <= f32::EPSILON {
                continue;
            }
            if append_dynamic_quad(
                &mut self.particle_vertex_scratch,
                &mut self.particle_index_scratch,
                quad.positions,
                cross.map(|value| value / length),
                [UNTEXTURED_PARTICLE_UV; 4],
                [quad.color[0], quad.color[1], quad.color[2]],
            ) {
                self.particle_alphas.push(quad.color[3].clamp(0.0, 1.0));
            }
        }
        let (allocs, reuses) = stage_dynamic_geometry(
            &self.ctx,
            &mut self.particles,
            &self.particle_vertex_scratch,
            &self.particle_index_scratch,
        );
        self.dynamic_buffer_allocs += allocs;
        self.dynamic_ring_reuses += reuses;
    }

    /// Upload precomputed camera-facing particle quads with individual alpha.
    ///
    /// When [`Self::particle_instancing`] is on, each quad packs into one
    /// 76-byte [`ParticleInstance`] — center, half-edge axes (the
    /// billboard right/up scaled by half extent), affine UV basis and
    /// tint+alpha — staged into the grow-only instance ring, so the
    /// vertex shader expands the static unit quad instead of the CPU
    /// uploading four corners + six indices per particle. Quads outside
    /// the bilinear model (`ParticleBillboardPack::CpuOnly`), or every
    /// quad when instancing is off, take the original CPU staging path
    /// with identical output, ordering and blending.
    pub fn set_particle_billboards(&mut self, quads: &[VanillaParticleQuad]) {
        self.particle_alphas.clear();
        self.particle_instance_scratch.clear();
        self.particle_instance_terrain.clear();
        self.particle_instances_capped += quads.len().saturating_sub(MAX_DYNAMIC_QUADS) as u64;
        if self.particle_instancing {
            let mut cpu_only = false;
            for quad in quads.iter().take(MAX_DYNAMIC_QUADS) {
                match pack_particle_billboard(quad) {
                    ParticleBillboardPack::Skip => {}
                    ParticleBillboardPack::Instanced(instance) => {
                        self.particle_instance_scratch.push(instance);
                        self.particle_instance_terrain.push(quad.is_terrain_sheet());
                    }
                    ParticleBillboardPack::CpuOnly => cpu_only = true,
                }
            }
            if !cpu_only {
                self.stage_billboard_scratch();
                return;
            }
            self.particle_cpu_fallbacks += 1;
            self.particle_instance_scratch.clear();
            self.particle_instance_terrain.clear();
        } else {
            self.particle_cpu_fallbacks += 1;
        }
        if let Some(r) = self.particle_instances.as_mut() {
            r.count = 0;
        }
        self.particle_vertex_scratch.clear();
        self.particle_index_scratch.clear();
        // Terrain-sheet quads lead the stream so one bind group covers each
        // contiguous run: vanilla draws that layer from the blocks atlas.
        self.particle_terrain_quads = 0;
        for pass in [true, false] {
            for quad in quads.iter().take(MAX_DYNAMIC_QUADS) {
                if quad.is_terrain_sheet() != pass || !quad.color.iter().all(|v| v.is_finite()) {
                    continue;
                }
                let u = [
                    quad.positions[1][0] - quad.positions[0][0],
                    quad.positions[1][1] - quad.positions[0][1],
                    quad.positions[1][2] - quad.positions[0][2],
                ];
                let v = [
                    quad.positions[3][0] - quad.positions[0][0],
                    quad.positions[3][1] - quad.positions[0][1],
                    quad.positions[3][2] - quad.positions[0][2],
                ];
                let n = [
                    u[1] * v[2] - u[2] * v[1],
                    u[2] * v[0] - u[0] * v[2],
                    u[0] * v[1] - u[1] * v[0],
                ];
                let length = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
                if !length.is_finite() || length <= f32::EPSILON {
                    continue;
                }
                let normal = n.map(|component| component / length);
                if append_dynamic_quad(
                    &mut self.particle_vertex_scratch,
                    &mut self.particle_index_scratch,
                    quad.positions,
                    normal,
                    quad.uv,
                    [quad.color[0], quad.color[1], quad.color[2]],
                ) {
                    self.particle_alphas.push(quad.color[3].clamp(0.0, 1.0));
                    if pass {
                        self.particle_terrain_quads += 1;
                    }
                }
            }
        }
        let (allocs, reuses) = stage_dynamic_geometry(
            &self.ctx,
            &mut self.particles,
            &self.particle_vertex_scratch,
            &self.particle_index_scratch,
        );
        self.dynamic_buffer_allocs += allocs;
        self.dynamic_ring_reuses += reuses;
    }

    /// Append Vanilla billboards alongside procedural effects in a retained
    /// staging buffer for `set_particle_billboards`.
    pub fn append_particle_world_billboards(
        &self,
        world: &VanillaParticleWorld,
        camera_right: [f32; 3],
        camera_up: [f32; 3],
        quads: &mut Vec<VanillaParticleQuad>,
    ) {
        let atlas = self.particle_atlas_frames.as_ref();
        let tick = self.atlas_animation_tick();
        world.append_billboard_quads_with_uvs(
            camera_right,
            camera_up,
            |id, age| particle_uv_rect(atlas, id, age, tick),
            quads,
        );
    }

    /// Convert the Vanilla particle simulation to camera-facing quads.
    ///
    /// The instanced branch packs each live particle's center +
    /// [`VanillaParticle::billboard_half_size`] ×
    /// [`VanillaParticleWorld::billboard_axes`] straight into
    /// [`ParticleInstance`] records — no intermediate
    /// `VanillaParticleQuad` expansion at all.
    pub fn set_particle_world(
        &mut self,
        world: &VanillaParticleWorld,
        camera_right: [f32; 3],
        camera_up: [f32; 3],
    ) {
        let atlas = self.particle_atlas_frames.as_ref();
        let tick = self.atlas_animation_tick();
        let uv_rect = |id, age| particle_uv_rect(atlas, id, age, tick);
        if self.particle_instancing {
            self.particle_alphas.clear();
            self.particle_instance_scratch.clear();
            self.particle_instance_terrain.clear();
            let (right, up) = VanillaParticleWorld::billboard_axes(camera_right, camera_up);
            let particles = world.particles();
            self.particle_instances_capped +=
                particles.len().saturating_sub(MAX_DYNAMIC_QUADS) as u64;
            for particle in particles.iter().take(MAX_DYNAMIC_QUADS) {
                let size = particle.billboard_half_size();
                let color = particle.color_at_age();
                if size <= 0.0
                    || !size.is_finite()
                    || !particle.pos.iter().all(|v| v.is_finite())
                    || !color.iter().all(|v| v.is_finite())
                {
                    continue;
                }
                let (sin, cos) = particle.billboard_roll_rad().sin_cos();
                let axis_u = std::array::from_fn(|i| size * (cos * right[i] + sin * up[i]));
                let axis_v = std::array::from_fn(|i| size * (-sin * right[i] + cos * up[i]));
                let [u0, v0, u1, v1] = uv_rect(
                    particle.kind.protocol_id().into(),
                    particle.normalized_age(),
                );
                self.particle_instance_scratch.push(ParticleInstance {
                    center: particle.pos,
                    axis_u,
                    axis_v,
                    uv_origin: [u0, v1],
                    uv_du: [u1 - u0, 0.0],
                    uv_dv: [0.0, v0 - v1],
                    color: color.map(|c| c.clamp(0.0, 1.0)),
                });
                self.particle_instance_terrain
                    .push(particle.terrain.is_some());
            }
            self.stage_billboard_scratch();
        } else {
            let mut quads = std::mem::take(&mut self.particle_world_quad_scratch);
            quads.clear();
            self.append_particle_world_billboards(world, camera_right, camera_up, &mut quads);
            self.set_particle_billboards(&quads);
            self.particle_world_quad_scratch = quads;
        }
    }

    /// Enable/disable the instanced billboard path (default: on when the
    /// device limits allow it — see `particle_instancing_supported`).
    /// `false` forces the CPU-staged quad path; output, ordering and
    /// blending are identical either way. Enabling on a device whose
    /// limits could not build the billboard pipeline is a no-op.
    pub fn set_particle_instancing_enabled(&mut self, enabled: bool) {
        self.particle_instancing = enabled && self.composite.billboard.is_some();
    }

    /// Finish an instanced `set_particle_*` call: park the CPU ring's
    /// draw count, upload the scratch into the billboard instance ring,
    /// and fold the ring stats into the shared dynamic-geometry counters.
    fn stage_billboard_scratch(&mut self) {
        if let Some(r) = self.particles.as_mut() {
            r.index_count = 0;
        }
        // Terrain-sheet instances lead the ring so `0..terrain` draws with the
        // blocks atlas and the rest with the particle sheet, which is the
        // layer split vanilla's `ParticleRenderType` makes.
        self.particle_terrain_instances = partition_terrain_instances(
            &mut self.particle_instance_scratch,
            &self.particle_instance_terrain,
        );
        self.particle_instance_uploads += self.particle_instance_scratch.len() as u64;
        let (allocs, reuses) = stage_particle_instances(
            &self.ctx,
            &mut self.particle_instances,
            &self.particle_instance_scratch,
        );
        self.dynamic_buffer_allocs += allocs;
        self.dynamic_ring_reuses += reuses;
    }

    /// The [`ParticleInstance`] records staged for the current frame —
    /// non-empty only on the instanced path (the CPU quad path leaves it
    /// cleared). Exposed for tests and diagnostics.
    pub fn staged_particle_instances(&self) -> &[ParticleInstance] {
        &self.particle_instance_scratch
    }

    /// Whether the instanced billboard path is currently active —
    /// `false` means `set_particle_*` calls stage CPU quads instead.
    pub fn particle_instancing_enabled(&self) -> bool {
        self.particle_instancing
    }

    /// Draw-uniform slots the particle stream takes this frame — one
    /// slot for a live instanced billboard draw, or one per staged quad
    /// on the CPU path.
    pub(in crate::renderer) fn particle_draw_slots(&self) -> usize {
        if let Some(r) = self.particle_instances.as_ref() {
            if r.count > 0 {
                return 1;
            }
        }
        self.particle_alphas.len()
    }
}

/// The `(2 * radius + 1)²` column window vanilla rebuilds every frame, cached
/// between frames.
///
/// `renderSnowAndRain` walks the integer columns `floor(camX) ± l` ×
/// `floor(camZ) ± l` (bytecode 34..150) and reads one `MOTION_BLOCKING` height,
/// one biome precipitation and one light sample per column. Megu reads those
/// from the live voxel columns, which cost a top-down scan, so the cache is
/// keyed on the integer camera column plus the session's section revision: a
/// steady frame (camera inside one block column, no section change) reuses the
/// window, and a block-column crossing or a world edit rebuilds it exactly
/// once.
///
/// The window is built from [`GpuRenderer::set_player_position`]'s camera,
/// which the window pushes from the same `Camera` the composed pass encodes
/// with, so the cached window and `renderSnowAndRain`'s
/// `floor(camX) ± l` loop address the same columns.
#[derive(Default)]
pub(super) struct PrecipitationColumnCache {
    /// `(floor(camX), floor(camY), floor(camZ), radius, section revision)`.
    pub(super) key: Option<(i32, i32, i32, i32, u64)>,
    /// Vanilla's window radius `l` (`10` Fancy, `5` Fast).
    pub(super) radius: i32,
    /// `Options.graphicsMode == Fast`; selected radius rebuilds the window.
    pub(super) fast_graphics: bool,
    /// `(2 * radius + 1)²` slots in vanilla's Z-outer/X-inner order, holding
    /// [`LiveSession::precipitation_column`]'s facts with the light nibbles
    /// raw so the tint is resolved against the light map current at encode
    /// time (a column's light is a fact; the tint is a function of it).
    /// `None` = the column's chunk was not loaded (or unreadable) at rebuild
    /// time: it draws nothing and is counted in `missing`.
    pub(super) columns: Vec<Option<crate::live_session::PrecipitationColumnFacts>>,
    /// Columns in the window whose chunk is not loaded (or unreadable): they
    /// emit no precipitation and are reported, never guessed.
    pub(super) missing: u32,
    /// The pinned biome artifact was absent for this build, so every column's
    /// `getPrecipitationAt` fell back to `NONE`. Observable, not silent.
    pub(super) biome_facts_missing: bool,
    /// Scratch for the `MOTION_BLOCKING` collision probes, retained across
    /// rebuilds so the scan allocates nothing.
    pub(super) scratch: Vec<megu_kernel::Aabb>,
    /// Rebuild count, for the stats accessor.
    pub(super) rebuilds: u64,
}

impl PrecipitationColumnCache {
    /// Rebuild the window when the camera's integer column or the session's
    /// section revision moved. Returns whether it rebuilt.
    pub(super) fn set_fast_graphics(&mut self, fast: bool) {
        self.fast_graphics = fast;
    }

    pub(super) fn refresh(
        &mut self,
        live: &crate::live_session::LiveSession,
        camera: [f32; 3],
        revision: u64,
    ) -> bool {
        let radius = crate::world_env_pass::precipitation_column_radius(!self.fast_graphics);
        let finite = |value: f32| if value.is_finite() { value } else { 0.0 };
        let (cam_x, cam_y, cam_z) = (
            finite(camera[0]).floor() as i32,
            finite(camera[1]).floor() as i32,
            finite(camera[2]).floor() as i32,
        );
        if self.key == Some((cam_x, cam_y, cam_z, radius, revision)) {
            return false;
        }
        self.key = Some((cam_x, cam_y, cam_z, radius, revision));
        self.radius = radius;
        self.biome_facts_missing = !live.biome_precipitation_facts_available();
        self.missing = 0;
        self.rebuilds += 1;
        let width = (2 * radius + 1) as usize;
        self.columns.clear();
        self.columns.resize(width * width, None);
        for z in (cam_z - radius)..=(cam_z + radius) {
            for x in (cam_x - radius)..=(cam_x + radius) {
                // Vanilla samples the column's light at `max(surface, floor(camY))`.
                let facts = live.precipitation_column(x, z, cam_y, &mut self.scratch);
                if facts.is_none() {
                    self.missing += 1;
                }
                let index =
                    ((z - (cam_z - radius)) as usize) * width + (x - (cam_x - radius)) as usize;
                self.columns[index] = facts;
            }
        }
        true
    }

    /// Vanilla's per-column query for the composed encode, resolved against
    /// the light map `params` the frame uploaded. A column outside the window
    /// (or one whose chunk was not loaded at rebuild time) answers
    /// `ColumnPrecipitation::None`, so it emits no quads.
    pub(super) fn column(
        &self,
        x: i32,
        z: i32,
        params: &crate::lightmap::LightTextureParams,
    ) -> crate::world_env_pass::PrecipitationColumn {
        let none = crate::world_env_pass::PrecipitationColumn {
            x,
            z,
            surface_y: 0,
            kind: crate::world_env_pass::ColumnPrecipitation::None,
            light_rgb: [1.0; 3],
        };
        let Some((cam_x, _cam_y, cam_z, _radius, _)) = self.key else {
            return none;
        };
        let width = 2 * self.radius + 1;
        let (ix, iz) = (x - (cam_x - self.radius), z - (cam_z - self.radius));
        if !(0..width).contains(&ix) || !(0..width).contains(&iz) {
            return none;
        }
        let Some(facts) = self
            .columns
            .get((iz * width + ix) as usize)
            .copied()
            .flatten()
        else {
            return none;
        };
        // `WeatherVertex.tint` is a *linear* light tint (the weather sheet is
        // `Rgba8UnormSrgb`, so its texel arrives linear), while
        // [`crate::lightmap::lightmap_rgb`] is the gamma-space value vanilla
        // multiplies into a gamma texture. Crossing the transfer function here
        // is what makes the product land on vanilla's display value.
        let gamma = crate::lightmap::lightmap_rgb(params, facts.block_light, facts.sky_light);
        crate::world_env_pass::PrecipitationColumn {
            x,
            z,
            surface_y: facts.surface_y,
            kind: facts.kind,
            light_rgb: [
                megu_client_mesh::color::srgb_to_linear(gamma[0]),
                megu_client_mesh::color::srgb_to_linear(gamma[1]),
                megu_client_mesh::color::srgb_to_linear(gamma[2]),
            ],
        }
    }

    /// `true` once a column window has been built against the live world — the
    /// composed encode must then use the real column sheet instead of the
    /// open-sky fallback, even when the window is empty (a world whose columns
    /// are all unloaded draws no precipitation, exactly like vanilla drawing
    /// nothing above nothing). The fallback therefore only serves a renderer
    /// that has not synced a session yet.
    pub(super) fn is_ready(&self) -> bool {
        self.key.is_some()
    }

    /// Columns of the vanilla window.
    pub(super) fn window_area(&self) -> usize {
        let width = (2 * self.radius + 1) as usize;
        width * width
    }
}
