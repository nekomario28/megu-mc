// SPDX-License-Identifier: LGPL-3.0-or-later
//! Shadow-map setup, cascade preparation, the caster/receiver encodes,
//! and the live shadow decision.

use super::*;

impl GpuRenderer {
    /// The allocated shadow-map resolution, or `None` while shadow
    /// quality is `Off` — the whole `ShadowGpu` (depth array, cascade
    /// views, pipelines, bind groups) stays lazily unallocated until
    /// shadows are first enabled, saving 16–64 MiB on UMA hosts.
    pub fn shadow_map_resolution(&self) -> Option<u32> {
        self.shadow.as_ref().map(|gpu| gpu.config.map_resolution)
    }

    /// Negotiate and activate a built-in shadow quality preset. Returns the
    /// quality the GPU actually supports; a change invalidates the
    /// dirty-only shadow cache so the next composed frame re-renders.
    pub fn set_shadow_quality(&mut self, requested: BuiltinShadowQuality) -> BuiltinShadowQuality {
        let mut negotiated = negotiate_builtin_shadow_quality(requested, &self.ctx.report.caps);
        // The adapter report is not a device allocation guarantee. Check the
        // actual logical-device limits before offering a map-backed preset.
        let limits = self.ctx.device.limits();
        while negotiated.config().cascade_count > 0
            && (negotiated.config().map_resolution > limits.max_texture_dimension_2d
                || negotiated.config().cascade_count > limits.max_texture_array_layers
                || limits.max_bind_groups < 4)
        {
            negotiated = match negotiated {
                BuiltinShadowQuality::High => BuiltinShadowQuality::Medium,
                BuiltinShadowQuality::Medium | BuiltinShadowQuality::Natural => {
                    BuiltinShadowQuality::Low
                }
                _ => BuiltinShadowQuality::Off,
            };
        }
        if negotiated != self.shadow_quality {
            self.shadow_cache.invalidate();
            self.shadow = None;
            self.shadow_gpu_epoch += 1;
            self.shadow_active = false;
            self.last_shadow_camera = None;
            self.pending_cascade_layers = 0;
            self.rendered_orthos = [CascadeOrtho {
                center: [0.0; 3],
                radius: 0.0,
                depth_radius: 0.0,
                axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            }; 3];
            self.rendered_lvp = [[[0.0; 4]; 4]; 3];
        }
        self.shadow_quality = negotiated;
        negotiated
    }

    /// Allocated depth-map bytes, including each depth-array layer. This
    /// matches `CascadeConfig::depth_array_bytes()` for the active preset.
    pub fn shadow_allocated_bytes(&self) -> u64 {
        self.shadow
            .as_ref()
            .map_or(0, |s| s.config.depth_array_bytes())
    }

    /// Light map parameters for `world_time_ticks` from the live world
    /// state: dimension ambient floor, world clock, the live rain *and* thunder
    /// levels, `getSkyFlashTime() > 0`, gamma, the status-effect lanes from
    /// [`Self::set_light_effect_state`] and the torch-flicker accumulator.
    ///
    /// The weather half is the whole reason this is a seam: `getSkyDarken`
    /// scales every texel by `1 - rain * 5/16` **and** `1 - thunder * 5/16`,
    /// and a lightning strike replaces it with `1.0` while
    /// `ClientLevel.getSkyFlashTime()` is non-zero. Both facts are published by
    /// [`Self::set_world_env_frame`] and were previously dropped here (a
    /// hardcoded `0.0` thunder and `sky_flash: false`), so a thunderstorm lit
    /// the world exactly like a light drizzle and a near strike never flashed.
    fn live_light_texture_params(
        &self,
        world_time_ticks: u64,
    ) -> crate::lightmap::LightTextureParams {
        LightTextureEnv {
            world_time_ticks,
            rain_level: self.world_env_rain_level,
            thunder_level: self.world_env_thunder_level,
            sky_flash_ticks: self.world_env_sky_flash_ticks,
            block_flicker: self.block_flicker,
            block_flicker_tick: self.block_flicker_tick.unwrap_or(0),
            gamma_percent: self.gamma_pct,
            night_vision: self.light_night_vision,
            darkness: self.light_darkness,
            darken_world: self.light_darken_world,
            dimension_kind: self.world_env_dimension_kind,
        }
        .params()
    }

    /// Feed the light map's status-effect lanes from the live player:
    /// Night Vision, the Darkness effect and the boss-fight world darkening.
    /// [`crate::live_session::LiveSession::light_effect_lanes`] derives all
    /// three.
    pub fn set_light_effect_state(&mut self, night_vision: f32, darkness: f32, darken_world: f32) {
        self.light_night_vision = if night_vision.is_finite() {
            night_vision.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.light_darkness = if darkness.is_finite() {
            darkness.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.light_darken_world = if darken_world.is_finite() {
            darken_world.clamp(0.0, 1.0)
        } else {
            0.0
        };
    }

    /// Rebuild the light map when the live parameters moved. A steady frame
    /// compares the parameter key and does nothing; a moved key rewrites all
    /// 256 texels and re-uploads the 16x16 table the terrain lanes sample.
    fn refresh_light_texture(&mut self, world_time_ticks: u64) {
        let params = self.live_light_texture_params(world_time_ticks);
        if !self.light_texture.update(params) {
            return;
        }
        write_rgba8_subresource(
            &self.ctx.queue,
            self.composite.lightmap_texture.as_image_copy(),
            self.composite.lightmap_texture.size(),
            &self.light_texture.upload_bytes(),
        );
    }

    pub(in crate::renderer) fn prepare_shadow(
        &mut self,
        camera: &Camera,
        aspect: f32,
        world_time_ticks: u64,
        shadow_far: f32,
    ) {
        let sun = compute_sun_direction(world_time_ticks);
        self.refresh_light_texture(world_time_ticks);
        self.shadow_frame_camera_pos = camera.position;
        // The `Shadows: Off` entity tint scales sky light by the light map's
        // full-block-light sample, so it tracks the live clock and weather
        // through the same table terrain reads (`1.0` noon, `~0.24` night).
        self.entity_light_daylight = self.light_texture.brightness(15, 0);
        // The rotation-invariant state is rebuilt every frame: its camera
        // vectors feed the sky dome even while cascades are off, and the
        // texel-snapped orthos drive the pending-cascade drain.
        self.frame_stable_shadow = Some(build_stable_shadow_uniforms(
            camera,
            aspect,
            self.shadow_quality.config(),
            world_time_ticks,
            ((world_time_ticks / 24_000) % 8) as u8,
            shadow_far,
        ));
        // The lighting toggles ride the shared uniform's unused
        // `camera_forward.w` lane — rewritten every frame so a Settings ->
        // Video flip gates the lit shader on this frame's encode.
        if let Some(stable) = self.frame_stable_shadow.as_mut() {
            apply_lighting_feature_flags(
                &mut stable.uniforms,
                self.comfort_exposure,
                self.indirect_light_bounce,
            );
            // Settings -> Shaders `night_sky` gates the dome's star field
            // through celestial_params.x (sun/moon/ring stay lit).
            if !self.night_sky_enabled {
                stable.uniforms.celestial_params[0] = 0.0;
            }
        }
        let valid_camera = camera.position.iter().all(|v| v.is_finite())
            && [
                camera.yaw_deg,
                camera.pitch_deg,
                camera.fov_deg,
                camera.near,
                camera.far,
                aspect,
            ]
            .iter()
            .all(|v| v.is_finite())
            && camera.near > 0.0
            && camera.far > camera.near
            && camera.fov_deg > 1.0
            && camera.fov_deg < 179.0;
        // Cascades stay live across the whole day cycle: below the horizon
        // the caster is the moon at `-sun`, and the sampling shader fades
        // the handover over `|sun.y|` in `0.02..0.08`, so the map only
        // idles inside the fade floor where it reports fully lit anyway.
        let enabled = self.shadow_quality.config().cascade_count > 0
            && sun.iter().all(|v| v.is_finite())
            && sun[1].abs() > 0.02
            && valid_camera;
        if !enabled {
            if self.shadow_active {
                self.shadow_cache.invalidate();
            }
            self.shadow_active = false;
            return;
        }
        if self.shadow.is_none() {
            self.shadow = Some(ShadowGpu::new(
                &self.ctx,
                &self.composite,
                &self.frame_layout,
                self.target_format,
                self.shadow_quality.config(),
            ));
            self.shadow_gpu_epoch += 1;
            self.shadow_cache.invalidate();
        }
        // Yaw and pitch deliberately absent: the bounding-sphere orthos
        // cannot see them, so a pure look rotation marks nothing dirty.
        if let Some(stable) = &self.frame_stable_shadow {
            for (layer, ortho) in stable.orthos.iter().enumerate() {
                if layer < 3 && self.rendered_orthos[layer] != *ortho {
                    self.pending_cascade_layers |= 1 << layer;
                }
            }
        }
        self.shadow_active = true;
    }

    /// Run this frame's shadow depth work. Emergency invalidations
    /// (first frame, preset, world edit, sun move) render every stale
    /// cascade at once; position-only movement (`CameraCrossedSnapRegion`
    /// and pending texel drift) drains ONE cascade per frame so walking
    /// never pays the whole array in a single frame. Pure rotation falls
    /// through to reuse and bumps `shadow_rotation_reuses`.
    pub(in crate::renderer) fn dispatch_shadow_work(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        camera: &Camera,
        aspect: f32,
        decision: ShadowCacheDecision,
    ) {
        if !self.shadow_active {
            return;
        }
        let count = self.shadow_quality.config().cascade_count.min(3);
        let all = (1u8 << count).wrapping_sub(1);
        let mask = match decision {
            ShadowCacheDecision::Rerender(ShadowDirtyReason::CameraCrossedSnapRegion) => {
                self.pending_cascade_layers |= all;
                self.pending_cascade_layers & self.pending_cascade_layers.wrapping_neg()
            }
            ShadowCacheDecision::Rerender(_) => {
                self.pending_cascade_layers |= all;
                all
            }
            ShadowCacheDecision::ReuseCached => {
                self.pending_cascade_layers & self.pending_cascade_layers.wrapping_neg()
            }
        };
        if mask != 0 {
            self.encode_shadow_map(encoder, mask);
        } else {
            self.shadow_reuse_count += 1;
            if let Some(last) = self.last_shadow_camera {
                if (camera.yaw_deg - last[3]).abs() > f32::EPSILON
                    || (camera.pitch_deg - last[4]).abs() > f32::EPSILON
                {
                    self.shadow_rotation_reuses += 1;
                }
            }
        }
        self.write_shadow_receiver_uniform();
        self.last_shadow_camera = Some([
            camera.position[0],
            camera.position[1],
            camera.position[2],
            camera.yaw_deg,
            camera.pitch_deg,
            camera.fov_deg,
            camera.near,
            camera.far,
            aspect,
        ]);
    }

    /// Refresh the receiver uniform the composed pass samples with:
    /// camera fields come from this frame's build (rotation-current
    /// cascade selection) while each cascade's light matrix stays pinned
    /// to the depth map it actually rendered — spread updates and pure
    /// rotation reuse can never desync the pair.
    fn write_shadow_receiver_uniform(&mut self) {
        let (Some(shadow), Some(stable)) =
            (self.shadow.as_ref(), self.frame_stable_shadow.as_ref())
        else {
            return;
        };
        let mut uniforms = stable.uniforms;
        for (index, lvp) in self.rendered_lvp.iter().enumerate() {
            uniforms.light_view_proj[index] = *lvp;
        }
        self.ctx.queue.write_buffer(
            &shadow.receiver_uniform,
            0,
            bytemuck::bytes_of(&pack_shadow_uniforms(&uniforms)),
        );
        // Camera-relative shadow lane: `light_view_proj * T(camera_pos)`
        // per cascade, appended after `ShadowUniforms` in the receiver
        // uniform so terrain receivers can transform `world_rel` positions
        // without re-forming an absolute f32 world coordinate.
        let cam = self.shadow_frame_camera_pos;
        let mut rel = [[[0.0f32; 4]; 4]; 3];
        for (index, lvp) in uniforms.light_view_proj.iter().enumerate() {
            rel[index] = mat4_translate(lvp, cam);
        }
        self.ctx.queue.write_buffer(
            &shadow.receiver_uniform,
            SHADOW_UNIFORM_REL_OFFSET,
            bytemuck::cast_slice(&rel),
        );
    }

    /// Record + execute shadow caster depth for every cascade in `mask`
    /// (a bitmask over array layers). Each rendered layer refreshes its
    /// entry in `rendered_orthos`/`rendered_lvp` and clears its pending
    /// bit; unrendered layers keep sampling the maps they were rendered
    /// with. Per-cascade AABB culling skips casters outside the snapped
    /// light volume and counted draws go through cached `RenderBundle`s
    /// keyed on the true recorded inputs.
    fn encode_shadow_map(&mut self, encoder: &mut wgpu::CommandEncoder, mask: u8) {
        let Some(stable) = self.frame_stable_shadow.as_ref().copied() else {
            return;
        };
        let count = self
            .shadow
            .as_ref()
            .map_or(0, |s| s.config.cascade_count.min(3) as usize);
        let Some(shadow) = self.shadow.as_mut() else {
            return;
        };
        for (layer, buffer) in shadow.caster_uniforms.iter().enumerate() {
            if mask & (1 << layer) == 0 {
                continue;
            }
            self.ctx.queue.write_buffer(
                buffer,
                0,
                bytemuck::bytes_of(&pack_shadow_uniforms(
                    &stable.uniforms.with_active_cascade(layer as u32),
                )),
            );
            // The caster module's `shadow_rel` tail mirrors the same
            // per-cascade `light_view_proj * T(camera_pos)` the receiver
            // uniform carries, so depth rendering and shadow sampling
            // agree on camera-relative coordinates.
            let cam = self.shadow_frame_camera_pos;
            let rel: [[[f32; 4]; 4]; 3] = std::array::from_fn(|index| {
                mat4_translate(&stable.uniforms.light_view_proj[index], cam)
            });
            self.ctx.queue.write_buffer(
                buffer,
                SHADOW_UNIFORM_REL_OFFSET,
                bytemuck::cast_slice(&rel),
            );
        }
        let identity: Mat4 = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let mut draws = std::mem::take(&mut shadow.caster_scratch.draws);
        let mut section_offsets = std::mem::take(&mut shadow.caster_scratch.section_offsets);
        let mut cutout_coords = std::mem::take(&mut shadow.caster_scratch.cutout_coords);
        let mut region_offsets = std::mem::take(&mut shadow.caster_scratch.region_offsets);
        let mut entry_offsets = std::mem::take(&mut shadow.caster_scratch.entry_offsets);
        let mut batch_offsets = std::mem::take(&mut shadow.caster_scratch.batch_offsets);
        // Slot 0 is the single shared identity record: every terrain
        // caster (scene, non-arena section, region arena, cutout pass)
        // binds it at dynamic offset 0 instead of pushing a byte-identical
        // 256-byte record per section — that was ~845 KB of `write_buffer`
        // per frame at RD16. Only sub-world casters append records (their
        // real `model` matrices) starting at slot 1.
        draws.clear();
        draws.push(CompositeDrawUniforms {
            model: identity,
            mvp: identity,
            params: [1.0, 1.0, 0.0, 0.0],
            ..Default::default()
        });
        let scene_offset = self
            .scene
            .as_ref()
            .filter(|scene| scene.opaque_index_count > 0)
            .map(|_| 0u32);
        section_offsets.clear();
        section_offsets.extend(
            self.live_sections
                .iter()
                .filter(|(_, section)| section.arena.is_none() && section.opaque_index_total > 0)
                .map(|(coord, _)| (*coord, 0u32)),
        );
        // Cutout casters: sorted for stable pool slots across recorded
        // bundle replays (a reorder would silently swap section offsets).
        cutout_coords.clear();
        cutout_coords.extend(
            self.live_sections
                .iter()
                .filter(|(_, section)| {
                    section.arena.is_none() && section.terrain.cutout_index_count > 0
                })
                .map(|(coord, _)| *coord),
        );
        cutout_coords.sort_unstable();
        if !cutout_coords.is_empty() {
            let atlas_epoch = self.atlas_epoch;
            shadow.ensure_cutout(
                &self.ctx.device,
                &self.frame_layout,
                &self.composite.draw_layout,
                &self.composite.atlas,
                atlas_epoch,
            );
        }
        let cutout_sections: &[SectionCoord] = &cutout_coords;
        region_offsets.clear();
        region_offsets.extend(
            self.region_arenas
                .iter()
                .filter(|(_, arena)| !arena.draw_empty())
                .map(|(origin, _)| (*origin, 0u32)),
        );
        entry_offsets.clear();
        // The offset list and the bundle recorder's draw filter must select
        // the same entries — they zip by position, so any divergence binds
        // the wrong model matrix to a caster.
        let caster_dim = self.subworld_gpu.view_dim();
        entry_offsets.extend(
            self.subworld_gpu
                .entries()
                .filter(|entry| {
                    entry.dim == caster_dim
                        && entry.index_count > 0
                        && entry.alpha >= 0.999
                        && !is_cloud_subworld_id(entry.id)
                })
                .map(|entry| push_shadow_model(&mut draws, entry.transform.model_matrix())),
        );
        batch_offsets.clear();
        batch_offsets.extend(
            self.subworld_gpu
                .batches()
                .filter(|batch| {
                    batch.dim == caster_dim && batch.index_count > 0 && batch.instance_count > 0
                })
                .map(|batch| push_shadow_model(&mut draws, batch.transform.model_matrix())),
        );
        let entity_ber_offset = self
            .entity_ber
            .as_ref()
            .filter(|mesh| mesh.index_count > 0)
            .map(|_| push_shadow_model(&mut draws, identity));
        shadow.ensure_draw_capacity(
            &self.ctx.device,
            &self.composite.draw_layout,
            draws.len().max(1),
        );
        self.ctx
            .queue
            .write_buffer(&shadow.draw_ubo, 0, bytemuck::cast_slice(&draws));
        self.shadow_caster_ubo_bytes = draws.len() as u64 * u64::from(DRAW_UNIFORM_STRIDE);
        // Digest the full candidate caster set: the recorded bundle's
        // draws are a pure function of this set plus the ortho (which
        // selects the AABB-culled subset), both pinned in the key.
        let mut casters = FNV1A_OFFSET;
        if scene_offset.is_some() {
            if let Some(scene) = &self.scene {
                fnv1a_u64(&mut casters, u64::from(scene.opaque_index_count));
            }
        }
        for (coord, _) in &section_offsets {
            fnv1a_u32(&mut casters, coord.0 as u32);
            fnv1a_u32(&mut casters, coord.1 as u32);
            fnv1a_u32(&mut casters, coord.2 as u32);
            fnv1a_u64(
                &mut casters,
                u64::from(self.live_sections[coord].opaque_index_total),
            );
        }
        for coord in &cutout_coords {
            fnv1a_u32(&mut casters, coord.0 as u32);
            fnv1a_u32(&mut casters, coord.1 as u32);
            fnv1a_u32(&mut casters, coord.2 as u32);
            fnv1a_u64(
                &mut casters,
                u64::from(self.live_sections[coord].terrain.cutout_index_count),
            );
        }
        // Atlas replacement rebuilds the cutout bind group — re-record
        // the bundle so it samples the new texture.
        fnv1a_u64(&mut casters, self.atlas_epoch);
        // The shared index buffer's identity is part of the caster set —
        // a growth realloc invalidates recorded draws referencing it.
        fnv1a_u64(&mut casters, u64::from(self.shared_quad_index_capacity));
        for (origin, _) in &region_offsets {
            let arena = &self.region_arenas[origin];
            for v in origin {
                fnv1a_u32(&mut casters, *v as u32);
            }
            fnv1a_u64(&mut casters, u64::from(arena.index_extent()));
            fnv1a_u64(&mut casters, arena.vertex_capacity as u64);
        }
        let view_dim = self.subworld_gpu.view_dim();
        for entry in self.subworld_gpu.entries().filter(|entry| {
            entry.dim == view_dim
                && entry.index_count > 0
                && entry.alpha >= 0.999
                && !is_cloud_subworld_id(entry.id)
        }) {
            fnv1a_u64(&mut casters, u64::from(entry.index_count));
            fnv1a_u32(&mut casters, entry.alpha.to_bits());
            for v in entry.transform.position {
                fnv1a_u32(&mut casters, v.to_bits());
            }
            for v in entry.transform.quaternion {
                fnv1a_u32(&mut casters, v.to_bits());
            }
            fnv1a_u32(&mut casters, entry.transform.scale.to_bits());
        }
        for batch in self.subworld_gpu.batches().filter(|batch| {
            batch.dim == view_dim && batch.index_count > 0 && batch.instance_count > 0
        }) {
            fnv1a_u64(&mut casters, u64::from(batch.mesh_kind));
            fnv1a_u64(&mut casters, u64::from(batch.index_count));
            fnv1a_u64(&mut casters, u64::from(batch.instance_count));
            for v in batch.transform.position {
                fnv1a_u32(&mut casters, v.to_bits());
            }
        }
        fnv1a_u64(&mut casters, dynamic_geometry_digest(&self.entity_ber));
        // Buffer replacement under identical content — the epoch covers
        // every sync that touched real GPU objects.
        fnv1a_u64(&mut casters, self.subworld_gpu_epoch);
        let frame_bind_group = &self.frame_bind_group;
        let mut culled_total = 0u64;
        for (layer, view) in shadow.layer_views.iter().enumerate() {
            if layer >= count || mask & (1 << layer) == 0 {
                continue;
            }
            let ortho = &stable.orthos[layer];
            let key = CascadeBundleKey {
                layer: layer as u32,
                world_rev: self.cull_world_revision,
                scene_rev: self.scene_revision,
                draw_pool: shadow.draw_pool_epoch,
                casters,
                ortho_hash: cascade_ortho_hash(ortho),
            };
            let bundle = match &shadow.cascade_bundles[layer] {
                Some(cached) if cached.key == key => None,
                _ => {
                    let mut bundle_encoder = self.ctx.device.create_render_bundle_encoder(
                        &wgpu::RenderBundleEncoderDescriptor {
                            label: Some("shadow-cascade-bundle"),
                            color_formats: &[],
                            depth_stencil: Some(wgpu::RenderBundleDepthStencil {
                                format: DEPTH_FORMAT,
                                depth_read_only: false,
                                stencil_read_only: true,
                            }),
                            sample_count: 1,
                            multiview: None,
                        },
                    );
                    let (bundle_entry_offsets, bundle_batch_offsets) =
                        (entry_offsets.as_slice(), batch_offsets.as_slice());
                    let (culled, emitted) = record_shadow_cascade(
                        &mut bundle_encoder,
                        shadow,
                        frame_bind_group,
                        ortho,
                        self.scene.as_ref().zip(scene_offset),
                        &section_offsets,
                        cutout_sections,
                        &self.live_sections,
                        &region_offsets,
                        &self.region_arenas,
                        &self.shared_quad_index_buffer,
                        bundle_entry_offsets,
                        bundle_batch_offsets,
                        self.entity_ber.as_ref(),
                        entity_ber_offset,
                        &self.subworld_gpu,
                        layer as u32,
                    );
                    culled_total += culled;
                    self.shadow_caster_draws += emitted;
                    Some(CascadeBundle {
                        key,
                        bundle: bundle_encoder.finish(&wgpu::RenderBundleDescriptor {
                            label: Some("shadow-cascade-bundle"),
                        }),
                    })
                }
            };
            if let Some(recorded) = bundle {
                shadow.cascade_bundles[layer] = Some(recorded);
            }
            let bundle_ref = shadow.cascade_bundles[layer]
                .as_ref()
                .expect("bundle recorded or hit");
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("cascaded-shadow-depth"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.execute_bundles(std::iter::once(&bundle_ref.bundle));
            drop(pass);
            self.rendered_orthos[layer] = stable.orthos[layer];
            self.rendered_lvp[layer] = stable.uniforms.light_view_proj[layer];
            self.pending_cascade_layers &= !(1 << layer);
        }
        // Lazy stained-glass transmission: the RGBA shadow-color pass
        // only runs while casters were staged — zero cost otherwise.
        if !self.pending_stained_casters.is_empty() {
            shadow.write_stained_casters(
                &self.ctx.device,
                &self.ctx.queue,
                &self.pending_stained_casters,
            );
            self.pending_stained_casters.clear();
        }
        if shadow.stained.as_ref().is_some_and(|s| s.vertex_count > 0) {
            for layer in 0..count {
                if mask & (1 << layer) == 0 {
                    continue;
                }
                let (depth_view, color_view) = {
                    let stained = shadow.stained.as_ref().expect("checked");
                    (&shadow.layer_views[layer], &stained.color_view[layer])
                };
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("stained-glass-shadow-color"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: color_view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            // White = full transmission; casters multiply.
                            load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                            store: wgpu::StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                let stained = shadow.stained.as_ref().expect("checked");
                pass.set_pipeline(&stained.pipeline);
                pass.set_bind_group(0, &shadow.caster_bgs[layer], &[]);
                pass.set_vertex_buffer(0, stained.vertices.slice(..));
                pass.draw(0..stained.vertex_count, 0..1);
            }
        }
        // Return the caster-plan capacity for the next encode.
        let scratch = &mut shadow.caster_scratch;
        scratch.draws = draws;
        scratch.section_offsets = section_offsets;
        scratch.cutout_coords = cutout_coords;
        scratch.region_offsets = region_offsets;
        scratch.entry_offsets = entry_offsets;
        scratch.batch_offsets = batch_offsets;
        self.shadow_regions_culled += culled_total;
        self.shadow_rerender_count += 1;
    }

    /// Consult the dirty-only shadow cache for this frame's inputs. The
    /// decision is recorded in [`Self::last_shadow_decision`]; zero-cascade
    /// presets (`Off`, `Feather`) always resolve `ReuseCached` once primed.
    pub fn shadow_decision(
        &mut self,
        camera: &Camera,
        world_revision: u64,
        world_time_ticks: u64,
    ) -> ShadowCacheDecision {
        let sun = compute_sun_direction(world_time_ticks);
        // The dirty tracker watches the active caster (sun by day, moon at
        // `-sun` by night) so the dusk/dawn handover is a real direction
        // change and re-renders the map exactly once.
        let caster = if sun[1] >= 0.0 {
            sun
        } else {
            v3_scale(sun, -1.0)
        };
        let chunk = [
            (camera.position[0] / 16.0).floor() as i32,
            (camera.position[1] / 16.0).floor() as i32,
            (camera.position[2] / 16.0).floor() as i32,
        ];
        self.last_shadow_decision = self.shadow_cache.should_rerender_shadow_map(
            caster,
            chunk,
            world_revision,
            self.shadow_quality,
        );
        self.last_shadow_decision
    }

    /// The `u64` caster digest recorded by the last sub-world sync
    /// ([`subworld_caster_digest`]) — changes only when caster geometry,
    /// transforms, or instance streams actually change.
    pub fn shadow_caster_digest(&self) -> u64 {
        self.last_shadow_casters
    }
}
