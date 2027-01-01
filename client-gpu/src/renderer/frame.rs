// SPDX-License-Identifier: LGPL-3.0-or-later
//! Camera placement, depth/target sizing, and the window/offscreen frame
//! recorders that drive a whole frame (`render_to_view*`, the composed
//! window world encode, and capture).

use super::*;

impl GpuRenderer {
    /// Write the `frame` uniform (camera view-proj + the live fog range) and
    /// store `camera` — with a byte-compare dedup so an identical camera
    /// costs zero `write_buffer` calls. This is the single frame-UBO write
    /// per render call; `render_frame` no longer uploads a duplicate.
    ///
    /// The engine renders with the Vanilla clip planes: `near` pins to
    /// `0.05` and the far plane becomes the render distance × 4, so the
    /// terrain skirt is never clipped at the fog wall. The fog range and the
    /// fog colour both come from the live world clock, dimension, weather and
    /// medium through `FogRenderer.setupColor`/`setupFog` — never a hardcoded
    /// clear noon, and never a second producer: [`Self::frame_sky`] carries
    /// the resolved values into the composed pass, which no longer re-derives
    /// them from the biome-atmosphere blender.
    ///
    /// The eye is taken from `camera.position`; a caller holding the live
    /// `f64` pose passes it to [`Self::set_camera_precise`] instead, which this
    /// function forwards to.
    pub fn set_camera(&mut self, camera: &Camera, aspect: f32) -> SkyFogOutput {
        self.set_camera_precise(camera, camera.position.map(f64::from), aspect)
    }

    /// [`Self::set_camera`] with the authoritative `f64` eye supplied by the
    /// caller — the live pose is `f64`, and rounding it to `f32` before the
    /// view matrix is built is what makes far-coordinate terrain swim.
    ///
    /// `Camera::position` stays `f32` (the window's frustum and cull lanes
    /// want it), so the precise path takes the eye separately and feeds it to
    /// [`Camera::view_projection_at_eye_f64`]; the camera-relative matrix and
    /// the `(anchor, frac)` decode pair then stay exact at any world
    /// coordinate, where `mat4_translate(&view_proj, camera.position)` would
    /// re-introduce the very cancellation the relative path exists to avoid.
    /// A non-finite `eye_f64` falls back to the camera's own position.
    pub fn set_camera_precise(
        &mut self,
        camera: &Camera,
        eye_f64: [f64; 3],
        aspect: f32,
    ) -> SkyFogOutput {
        let eye = if eye_f64.iter().all(|axis| axis.is_finite()) {
            eye_f64
        } else {
            camera.position.map(f64::from)
        };
        // The window supplies the render distance in blocks; when Distant
        // Horizon (`LodMode`) stretches `camera.far` past `view_distance` but
        // no LOD columns are staged yet, keep fog pinned to `view_distance` so
        // real chunks fade smoothly instead of cutting off as a razor cliff.
        let mut render_distance_blocks = camera.live_render_distance_blocks();
        if self.lod_index_count() == 0 {
            if let Some(view_blocks) = self.fog_view_distance_blocks {
                render_distance_blocks = render_distance_blocks.min(view_blocks);
            }
        }
        let eye_y = eye[1] as f32;
        let camera = camera.with_vanilla_clip_planes();
        self.window_camera.set(Some(camera));
        // Staged for `resolve_frame_sky`'s `&self` read: the dawn/dusk
        // fog tint is the camera look-axis dot.
        self.frame_camera_forward = camera.forward_vector();
        let day_time = self.live_day_time_ticks();
        let atmosphere = self.resolve_frame_sky(day_time, render_distance_blocks, eye_y);
        self.frame_sky = Some(atmosphere);
        let sky = frame_sky_output(&atmosphere, day_time);
        let view_proj = camera.view_projection_at_eye_f64(aspect, eye);
        let (camera_anchor, camera_frac) = camera_anchor_frac_f64(eye);
        // The f32 eye the WGSL decode rebuilds from `anchor + frac`, so
        // `world = camera_pos + world_rel` and `view_proj_rel` describe the
        // same eye.
        let camera_pos = [
            camera_anchor[0] as f32 + camera_frac[0],
            camera_anchor[1] as f32 + camera_frac[1],
            camera_anchor[2] as f32 + camera_frac[2],
        ];
        let uniforms = FrameUniforms {
            view_proj,
            camera_pos,
            fog_start: sky.fog_start,
            // `Vec3.fromRGB24` provenance: the resolved triple is sRGB-encoded
            // and every fragment mixes it against linear light.
            fog_color: srgb_rgb_to_linear(sky.fog_rgb),
            fog_end: sky.fog_end,
            _pad: [0.0; 4],
            camera_anchor,
            _pad_anchor: 0,
            camera_frac,
            _pad_frac: 0.0,
            view_proj_rel: camera.view_projection_relative(aspect),
        };
        self.write_frame_ubo_dedup(&uniforms);
        sky
    }

    /// Byte-compared upload of `frame_ubo`: unchanged payload ⇒ no
    /// `write_buffer` at all (`ubo_writes_skipped += 1`).
    pub(in crate::renderer) fn write_frame_ubo_dedup(&mut self, uniforms: &FrameUniforms) {
        let bytes = bytemuck::bytes_of(uniforms);
        if self.last_frame_ubo_bytes.as_slice() == bytes {
            self.ubo_writes_skipped += 1;
            return;
        }
        self.ctx.queue.write_buffer(&self.frame_ubo, 0, bytes);
        self.last_frame_ubo_bytes.clear();
        self.last_frame_ubo_bytes.extend_from_slice(bytes);
    }

    /// (Re)create the depth attachment for `width`×`height` when needed.
    pub(in crate::renderer) fn ensure_depth(&mut self, width: u32, height: u32) {
        if self.depth_size == (width, height) && self.depth_view.is_some() {
            return;
        }
        let texture = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("depth"),
            size: wgpu::Extent3d {
                width: width.max(1),
                height: height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        self.depth_view = Some(texture.create_view(&wgpu::TextureViewDescriptor::default()));
        self.depth_texture = Some(texture);
        self.depth_size = (width, height);
    }

    pub(in crate::renderer) fn ensure_viewmodel_depth(&mut self, width: u32, height: u32) {
        let size = (width.max(1), height.max(1));
        if self.viewmodel_depth_size == size && self.viewmodel_depth_view.is_some() {
            return;
        }
        let texture = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("first-person-viewmodel-depth"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        self.viewmodel_depth_view =
            Some(texture.create_view(&wgpu::TextureViewDescriptor::default()));
        self.viewmodel_depth_texture = Some(texture);
        self.viewmodel_depth_size = size;
    }

    /// Encode one frame into `view`: sky clear + opaque + translucent +
    /// (optional) UI blit. `sky` supplies the clear color.
    pub fn render_to_view(
        &mut self,
        view: &wgpu::TextureView,
        width: u32,
        height: u32,
        sky: &SkyFogOutput,
    ) {
        let params = AtmosphereParams {
            fog_rgb: sky.fog_rgb,
            sky_horizon_rgb: sky.fog_rgb,
            ..AtmosphereParams::default()
        };
        self.render_to_view_with_env(
            view,
            width,
            height,
            sky,
            &BiomeAtmosphereBlender::new(params),
            &ChunkFadeTracker::new(),
            DEMO_WORLD_TIME_TICKS,
            &[],
        );
    }

    /// Render the live window with the current biome, depth tint, chunk
    /// fade progress, live world time and dynamic colored lights.
    /// Requires a camera set by `set_camera` for world draws.
    ///
    /// `world_time_ticks` is the authoritative server clock
    /// (`set_time` day-time); `lights` carries this frame's VFX1 dynamic
    /// point lights (empty slice renders the ambient-only path).
    #[allow(clippy::too_many_arguments)]
    pub fn render_to_view_with_env(
        &mut self,
        view: &wgpu::TextureView,
        width: u32,
        height: u32,
        sky: &SkyFogOutput,
        atmosphere: &BiomeAtmosphereBlender,
        chunk_fades: &ChunkFadeTracker,
        world_time_ticks: u64,
        lights: &[DynamicColoredLight],
    ) {
        self.render_to_view_with_env_and_rain(
            view,
            width,
            height,
            sky,
            atmosphere,
            chunk_fades,
            world_time_ticks,
            lights,
            0.0,
        );
    }

    /// Live-window variant that supplies the already-smoothed precipitation
    /// amount to the existing spare shadow-uniform lane. Kept separate so
    /// the established public renderer API remains source-compatible.
    #[allow(clippy::too_many_arguments)]
    pub fn render_to_view_with_env_and_rain(
        &mut self,
        view: &wgpu::TextureView,
        width: u32,
        height: u32,
        sky: &SkyFogOutput,
        atmosphere: &BiomeAtmosphereBlender,
        chunk_fades: &ChunkFadeTracker,
        world_time_ticks: u64,
        lights: &[DynamicColoredLight],
        rain_wetness: f32,
    ) {
        self.ensure_depth(width, height);
        // The inventory paper doll is staged by the window before this call,
        // so its dedicated depth attachment is sized here — before the UI pass
        // that paints the panel it sits on top of.
        self.ensure_inventory_paper_doll_targets(width, height);
        // Post plan is decided before the world encode so `PostFxGpu`
        // exists before `src` is rendered into and the depth graph sees
        // the same flags `encode_window_post_chain` will consume.
        self.post_frame = self.post_frame_plan();
        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame"),
            });
        let panorama_blur =
            self.title_panorama_active && self.panorama_pass.has_panorama() && self.post_frame.blur;
        let mut arm_hdr_hist = false;
        if panorama_blur {
            // Vanilla 1.21.1 `Screen.renderBackground` renders the rotating
            // panorama and then runs `GameRenderer.processBlurEffect` behind
            // Options / Singleplayer / Multiplayer / Language / ResourcePacks.
            let blur_plan = PostFramePlan {
                offscreen: true,
                hdr: false,
                blur: true,
                outline: false,
            };
            self.post_frame = blur_plan;
            self.ensure_post_fx(width, height, blur_plan);
            let src_view = self
                .post_fx
                .as_ref()
                .expect("post fx ensured")
                .src_view
                .clone();
            let _ = self.encode_title_panorama_if_active(&mut encoder, &src_view, width, height);
            arm_hdr_hist =
                self.encode_window_post_chain(&mut encoder, view, (width, height), world_time_ticks);
        } else {
            let title_panorama =
                self.encode_title_panorama_if_active(&mut encoder, view, width, height);
            if !title_panorama && self.window_camera.get().is_some() {
                if self.post_frame.offscreen {
                    // World renders into the post-fx `src` target and the post
                    // chain (HDR/volumetric/outline/blur) + present blit + UI
                    // overlay all record into the same single frame encoder.
                    self.ensure_post_fx(width, height, self.post_frame);
                    let src_view = self
                        .post_fx
                        .as_ref()
                        .expect("post fx ensured")
                        .src_view
                        .clone();
                    self.encode_window_composed_world(
                        &mut encoder,
                        &src_view,
                        self.target_format,
                        (width, height),
                        sky,
                        atmosphere,
                        chunk_fades,
                        world_time_ticks,
                        lights,
                        rain_wetness,
                    );
                    arm_hdr_hist = self.encode_window_post_chain(
                        &mut encoder,
                        view,
                        (width, height),
                        world_time_ticks,
                    );
                } else {
                    self.encode_window_composed_world(
                        &mut encoder,
                        view,
                        self.target_format,
                        (width, height),
                        sky,
                        atmosphere,
                        chunk_fades,
                        world_time_ticks,
                        lights,
                        rain_wetness,
                    );
                }
            } else if !title_panorama {
                // No camera => no composed pass; still run the per-frame upload
                // boundary so queued section uploads keep draining, and stage the
                // shared translucent batch this fallback now draws from.
                self.begin_render_upload_frame();
                self.prepare_neutral_translucent_batches();
                self.record_world_without_camera(&mut encoder, view, sky);
            }
        }
        self.encode_gameplay_screen_overlay(&mut encoder, view, width, height);
        self.record_ui_overlay(&mut encoder, view, width, height);
        // The panel background is in the target by now, so the player's model
        // lands inside the well on top of it — never behind the panel.
        self.encode_inventory_paper_doll(&mut encoder, view, width, height);
        self.ctx.queue.submit([encoder.finish()]);
        if arm_hdr_hist {
            if let Some(hdr) = self.hdr_pipeline.as_mut() {
                hdr.arm_histogram_readback();
            }
        }
    }

    /// Capture one production frame offscreen: the exact window sequence
    /// ([`Self::set_camera`] → [`Self::render_to_view_with_env_and_rain`])
    /// rendered into an [`OFFSCREEN_FORMAT`] target, then read back as tight
    /// RGBA8.
    ///
    /// This is the call pair `window::submit_surface_frame` +
    /// `window::draw_surface_frame` run every displayed frame, so a captured
    /// frame exercises the production world/overlay/UI encode instead of the
    /// hand-copied setup in [`Self::render_offscreen_composed_frame`]. The UI
    /// arrives through the tessellated quad seam the window drives
    /// ([`Self::update_ui_mesh_parts`] ← `UiRetainedCache::composite`), never
    /// through the CPU-raster [`Self::update_ui_framebuffer`] upload.
    ///
    /// The returned [`CapturedFrame`] carries the pins that produced its
    /// bytes ([`CaptureFrameMeta`]) so `tools/pixel_parity.py` can refuse a
    /// frame whose provenance moved.
    ///
    /// Fails closed: only an [`OFFSCREEN_FORMAT`] renderer can capture (the
    /// readback path is RGBA8), a frame without a resolved camera is an
    /// error rather than a plausible render, and pixels are returned only
    /// after the device mapped the whole target.
    #[allow(clippy::too_many_arguments)]
    pub fn capture_frame_view(
        &mut self,
        width: u32,
        height: u32,
        camera: &Camera,
        atmosphere: &BiomeAtmosphereBlender,
        chunk_fades: &ChunkFadeTracker,
        world_time_ticks: u64,
        lights: &[DynamicColoredLight],
        rain_wetness: f32,
    ) -> Result<CapturedFrame, RendererError> {
        let width = width.max(1);
        let height = height.max(1);
        if self.target_format != OFFSCREEN_FORMAT {
            return Err(RendererError::Surface(format!(
                "capture_frame_view needs an {OFFSCREEN_FORMAT:?} renderer, got {:?}",
                self.target_format
            )));
        }
        let sky = self.set_camera(camera, width as f32 / height as f32);
        let view = self.prepare_offscreen_target(width, height, self.target_format);
        self.render_to_view_with_env_and_rain(
            &view,
            width,
            height,
            &sky,
            atmosphere,
            chunk_fades,
            world_time_ticks,
            lights,
            rain_wetness,
        );
        let encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("capture-readback"),
            });
        let rgba = self.read_offscreen_target(encoder)?;
        let resolved_camera = self.window_camera.get().ok_or_else(|| {
            RendererError::Readback("capture frame lost its resolved camera".to_string())
        })?;
        let sample_count = self
            .offscreen_target
            .as_ref()
            .map_or(1, |target| target.texture.sample_count());
        let meta = CaptureFrameMeta {
            width,
            height,
            preset: self.visual_style(),
            render_scale_percent: self.render_scale.percent(),
            sample_count,
            adapter: self.ctx.report.name.clone(),
            backend: format!("{:?}", self.ctx.report.backend),
            driver: self.ctx.report.driver.clone(),
            driver_info: self.ctx.report.driver_info.clone(),
            vendor_id: self.ctx.report.vendor_id,
            device_id: self.ctx.report.device_id,
            shader_f16: self.ctx.report.shader_f16,
            subgroup_ops: self.ctx.report.subgroup_ops,
            world_time_ticks,
            camera: resolved_camera,
            gui_sprite_atlas_bound: self.ui_quad.sprite_atlas_bound,
            item_icon_atlas_bound: self.ui_quad.icon_atlas_bound,
            ui_sprite_quads: self.ui_frame_sprite_quads,
            ui_item_icon_quads: self.ui_frame_item_icon_quads,
            ui_textured_quads: self
                .ui_frame_sprite_quads
                .saturating_add(self.ui_frame_item_icon_quads),
            ui_solid_quads: self.ui_frame_solid_quads,
            rgba_sha256: megu_core::crypto::sha256_hex(&rgba),
        };
        Ok(CapturedFrame {
            width,
            height,
            rgba,
            meta,
        })
    }

    fn record_world_without_camera(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        sky: &SkyFogOutput,
    ) {
        // `sky` still carries `setupColor`'s sRGB triple; the attachment wants
        // the linear value the world fragments would have written.
        let clear = srgb_rgb_to_linear(sky.fog_rgb);
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("terrain"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: f64::from(clear[0]),
                        g: f64::from(clear[1]),
                        b: f64::from(clear[2]),
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: self.depth_view.as_ref().expect("depth ensured"),
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    // Same transient-depth policy as the composed pass:
                    // TBDR keeps the tile on-chip when no Hi-Z or
                    // post pass consumes it afterwards.
                    store: self.depth_store_op(),
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, &self.frame_bind_group, &[]);
        if let Some(scene) = &self.scene {
            if scene.opaque_index_count > 0 {
                pass.set_pipeline(&self.terrain_pipeline);
                pass.set_vertex_buffer(0, scene.opaque_vertices.slice(..));
                pass.set_index_buffer(scene.opaque_indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..scene.opaque_index_count, 0, 0..1);
            }
            if scene.translucent_index_count > 0 {
                pass.set_pipeline(&self.translucent_pipeline);
                pass.set_vertex_buffer(0, scene.translucent_vertices.slice(..));
                pass.set_index_buffer(
                    scene.translucent_indices.slice(..),
                    wgpu::IndexFormat::Uint32,
                );
                pass.draw_indexed(0..scene.translucent_index_count, 0, 0..1);
            }
        }
        if !self.live_sections.is_empty() {
            pass.set_pipeline(&self.terrain_pipeline);
            for section in self.live_sections.values() {
                if section.arena.is_some() || section.terrain.opaque_index_count == 0 {
                    continue;
                }
                pass.set_bind_group(0, &section.bind_group, &[]);
                pass.set_vertex_buffer(0, section.terrain.opaque_vertices.slice(..));
                pass.set_index_buffer(
                    self.shared_quad_index_buffer.slice(..),
                    wgpu::IndexFormat::Uint32,
                );
                pass.draw_indexed(0..section.terrain.opaque_index_count, 0, 0..1);
            }
            // No camera in this path => no facing cull; every
            // committed live range of each region draws positionally
            // through the shared index buffer.
            if !self.region_arenas.is_empty() {
                pass.set_pipeline(&self.terrain_region_pipeline);
                pass.set_index_buffer(
                    self.shared_quad_index_buffer.slice(..),
                    wgpu::IndexFormat::Uint32,
                );
                // Both arena lanes: the committed index spans draw through
                // the shared quad index buffer, and the 8-byte vertex-pulled
                // lane draws its merged record spans with nothing bound but
                // the arena's group 0.
                let mut quad8b_bound = false;
                for arena in self.region_arenas.values() {
                    if arena.draw_empty() {
                        continue;
                    }
                    pass.set_bind_group(0, &arena.bind_group, &[]);
                    pass.set_vertex_buffer(0, arena.vertex_buffer.slice(..));
                    arena.for_each_live_range(|start, end| {
                        pass.draw_indexed(start..end, 0, 0..1);
                    });
                    arena.for_each_live_quad8b_range(|start, end| {
                        if !quad8b_bound {
                            pass.set_pipeline(&self.quad8b_region_pipeline);
                            quad8b_bound = true;
                        }
                        pass.draw(start..end, 0..1);
                    });
                }
                if quad8b_bound {
                    pass.set_pipeline(&self.terrain_region_pipeline);
                }
            }
            // Live translucent terrain rides the shared arena batch, exactly
            // as in the composed pass: one pipeline, one shared draw record and
            // one vertex/index pair for every resident section. This fallback
            // has no per-pass draw staging, so the single neutral record is
            // written at offset 0 — nothing earlier in the pass reads group 1.
            let mut draws = Vec::new();
            let counts =
                self.record_translucent_batches(&mut pass, &COMPOSITE_IDENTITY, &mut draws);
            if let Some(draw) = draws.first() {
                self.ctx
                    .queue
                    .write_buffer(&self.composite.draw_ubo, 0, bytemuck::bytes_of(draw));
            }
            self.translucent_mdi_draws += counts.mdi_draws;
            self.translucent_mdi_sections_submitted += counts.batched_sections;
            self.translucent_direct_batched_draws += counts.direct_draws;
        }
    }

    /// Window camera renders the live world at its true server time —
    /// day/night cycle, moon-phase cascades and VFX1 dynamic lights all
    /// follow `world_time_ticks`/`lights` exactly like the offscreen
    /// composed-frame path.
    #[allow(clippy::too_many_arguments)]
    fn encode_window_composed_world(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        target_format: wgpu::TextureFormat,
        size: (u32, u32),
        sky: &SkyFogOutput,
        atmosphere: &BiomeAtmosphereBlender,
        chunk_fades: &ChunkFadeTracker,
        world_time_ticks: u64,
        lights: &[DynamicColoredLight],
        rain_wetness: f32,
    ) {
        let (width, height) = size;
        let camera = self.window_camera.get().expect("checked by caller");
        let aspect = width.max(1) as f32 / height.max(1) as f32;
        self.prepare_shadow(&camera, aspect, world_time_ticks, sky.fog_end);
        if let Some(stable) = self.frame_stable_shadow.as_mut() {
            stable.uniforms.sun_direction[3] = if rain_wetness.is_finite() {
                rain_wetness.clamp(0.0, 1.0)
            } else {
                0.0
            };
        }
        // Wave-7 wet-rock specular reads `tone.y` from the env UBO.
        // Vanilla keeps it pinned at 0 — wetness sheen is a `MeguNatural`
        // opt-in, never a vanilla pixel.
        self.rain_wetness = if rain_wetness.is_finite() {
            rain_wetness.clamp(0.0, 1.0)
        } else {
            0.0
        };
        // `cull_world_revision` is the renderer's world-content revision —
        // it advances on every section upload/removal, the same signal the
        // shadow cascade bundle key (`world_rev`) and the offscreen
        // `ComposedFrame::world_revision` path feed the dirty-only shadow
        // cache. Passing `0` pinned `last_world_revision` so the
        // `WorldChanged` rerender trigger could never fire on the live seam.
        let decision = self.shadow_decision(&camera, self.cull_world_revision, world_time_ticks);
        self.dispatch_shadow_work(encoder, &camera, aspect, decision);

        let atmo = atmosphere.current();
        self.water_depth_tint = [
            atmo.depth_tint_rgb[0],
            atmo.depth_tint_rgb[1],
            atmo.depth_tint_rgb[2],
            atmo.depth_tint_strength,
        ];
        let sun = compute_sun_direction(world_time_ticks);
        // The frame's `FogShape` comes from the same `setupFog` branch that
        // resolved `frame.fog_start..frame.fog_end` — `set_camera` stages
        // `frame_sky` before this pass can run (it also sets the window camera
        // this encode requires). The `Cylindrical` arm is unreachable defence:
        // it is vanilla's air default, not a silent substitute for a loaded
        // asset.
        let atmo_lane = composite_atmo_lane(
            self.frame_sky
                .map_or(VanillaFogShape::Cylindrical, |sky| sky.fog_shape),
            self.world_env_dimension_kind,
        );
        let env = CompositeEnvUniforms {
            sun: [sun[0], sun[1], sun[2], atmo.sun_intensity],
            ambient: [
                atmo.ambient_rgb[0],
                atmo.ambient_rgb[1],
                atmo.ambient_rgb[2],
                f32::from(self.gamma_pct) / 100.0,
            ],
            // See `composite_atmo_lane`: `z` is this frame's `FogShape` bit
            // and `w` the Nether's `constantAmbientLight` bit, both frame
            // state rather than per-section or per-vertex state.
            atmo: atmo_lane,
            depth_tint: [
                atmo.depth_tint_rgb[0],
                atmo.depth_tint_rgb[1],
                atmo.depth_tint_rgb[2],
                atmo.depth_tint_strength,
            ],
            // `effective_grading_tier`, not the raw shadow rung: `MeguNatural`
            // shades at >= 2 even with shadows off so the AgX/bloom chain is
            // not fed tier-0 vanilla output. Tier 0 still emits the computed
            // linear value untouched, exactly like vanilla 1.21.1.
            tone: [
                effective_grading_tier(self.visual_style, self.shadow_quality),
                env_tone_wetness(self.visual_style, self.rain_wetness),
                if self.post_frame.hdr { 1.0 } else { 0.0 },
                0.0,
            ],
            optics: composite_optics_lane(
                self.visual_style,
                self.comfort_exposure,
                self.indirect_light_bounce,
                self.cloud_deck_coverage(),
                world_time_ticks,
            ),
        };
        self.write_env_ubo_dedup(&env);
        let uniforms = pack_vfx1_lights(lights, self.shadow_quality);
        let union_mask = self.lit_union_light_mask(&uniforms);
        let lights = VfxLightsGpu::from(&uniforms.with_region_light_mask(union_mask));
        self.write_lights_ubo_dedup(&lights);
        self.write_frame_uniforms(
            &camera,
            aspect,
            sky.fog_rgb,
            sky.fog_start,
            sky.fog_end,
            world_time_ticks,
        );
        // Pending uploads may all be admitted by this frame's drain inside
        // `encode_composed_world`, so reserve draw slots for them too.
        // Portal destination passes re-run this same estimate per gate —
        // `scratch.draws` is cleared and the draw UBO rewritten per
        // composed call, so one frame's worth covers every pass.
        let draws = self.composited_draw_reservation(
            self.gpu_indirect_enabled && self.indirect_execution_supported,
        );
        self.ensure_draw_capacity(draws.max(8));
        // Vanilla clears the world pass with `setupColor`'s fog colour at
        // alpha 0 (`RenderSystem.clear(16640)` runs right after the fog
        // setup), so the clear colour IS the fog colour — never a blend of an
        // unrelated sky palette. It is also the *same* linear value the frame
        // uniform carries: wgpu converts a clear value for an `_SRGB`
        // attachment from linear on store, and on a non-sRGB target the world
        // fragments write linear values too, so the decode is unconditional.
        let clear_rgb = srgb_rgb_to_linear(sky.fog_rgb);
        // `render_scale < 100%`: the world pass draws into the reduced-res
        // target and the spatial-sharpen pass upscales it onto `view`
        // before the caller's UI overlay (matching the offscreen path).
        let (world_w, world_h) = self.render_scale.scaled_dimensions(width, height);
        // Seamless portal destination views render FIRST: they reuse the
        // shared frame depth and Hi-Z state, and the main composed pass
        // below clears/rebuilds both for the main camera — next frame's
        // cull never observes a portal camera's pyramid. No staged gates
        // ⇒ both helpers return before touching any resource.
        self.encode_seamless_portal_destination_passes(
            (world_w, world_h),
            sky,
            chunk_fades,
            world_time_ticks,
            &camera,
        );
        if (world_w, world_h) != (width, height) {
            self.ensure_scaled_target(world_w, world_h);
            let target_view = self
                .scaled_target
                .as_ref()
                .map(|t| t.view.clone())
                .expect("ensured above");
            self.encode_composed_world(
                encoder,
                &ComposedWorldTarget {
                    view: &target_view,
                    format: self.target_format,
                    size: (world_w, world_h),
                    view_proj: camera.view_projection(world_w as f32 / world_h as f32),
                    camera,
                    clear_rgb,
                    chunk_fades,
                    camera_position: camera.position,
                    focal_y_px: camera_focal_y_px(&camera, world_h),
                    world_time_ticks,
                    record_live_maps: true,
                    subworld_dim: self.subworld_gpu.view_dim(),
                },
            );
            self.encode_seamless_portal_masked_passes(encoder, &target_view, (world_w, world_h));
            self.encode_sharpen_upscale(encoder, view, (world_w, world_h));
        } else {
            self.encode_composed_world(
                encoder,
                &ComposedWorldTarget {
                    view,
                    format: target_format,
                    size: (width, height),
                    view_proj: camera.view_projection(aspect),
                    camera,
                    clear_rgb,
                    chunk_fades,
                    camera_position: camera.position,
                    focal_y_px: camera_focal_y_px(&camera, height),
                    world_time_ticks,
                    record_live_maps: true,
                    subworld_dim: self.subworld_gpu.view_dim(),
                },
            );
            self.encode_seamless_portal_masked_passes(encoder, view, (world_w, world_h));
        }
    }

    /// The active depth-store policy for the composed world pass —
    /// `TileBasedTbdr` adapters drop the on-chip depth tile after the
    /// pass instead of writing it back.
    pub(in crate::renderer) fn depth_store_op(&self) -> wgpu::StoreOp {
        // The compiled frame render graph reports whether any post-world
        // pass still consumes the depth attachment — today that is the
        // GPU Hi-Z pyramid build. `None` (no composed frame compiled
        // yet) falls back to the presence signal, so the answer is never
        // less conservative than the pre-graph check.
        select_composed_depth_store_op(
            self.gpu_paradigm,
            self.graph_depth_consumed,
            self.gpu_hiz.is_some(),
            !self.title_panorama_active,
        )
    }

    /// Report the negotiated [`GpuComputeParadigm`] (host detection at
    /// construction; `LiveSession` re-pushes its caps).
    pub fn gpu_paradigm(&self) -> GpuComputeParadigm {
        self.gpu_paradigm
    }

    /// Override the depth-store driver's paradigm — `LiveSession` pushes
    /// its authoritative detection result here.
    pub fn set_gpu_paradigm(&mut self, paradigm: GpuComputeParadigm) {
        self.gpu_paradigm = paradigm;
    }

    /// Set the render-scale preset for the composed world pass. The scaled
    /// intermediate target is (re)created lazily on the next frame.
    pub fn set_render_scale(&mut self, preset: RenderScalePreset) {
        if preset != self.render_scale {
            self.render_scale = preset;
            self.scaled_target = None;
        }
    }

    /// Mirror a [`SubWorldRenderBank`] onto the device: uploads only dirty
    /// geometry/instance payloads and clears the bank's dirty flags.
    pub fn sync_subworlds(&mut self, bank: &mut SubWorldRenderBank) {
        let digest = subworld_caster_digest(bank);
        if subworld_casters_dirty(bank) || digest != self.last_shadow_casters {
            self.shadow_cache.invalidate();
            self.subworld_gpu_epoch += 1;
        }
        self.subworld_gpu
            .sync(&self.ctx.device, &self.ctx.queue, bank);
        // `window.rs` already calls this hook every frame; syncing the
        // renderer-owned shaped-terrain bank here is what uplifts live
        // gameplay without any concurrent `window.rs` edit.
        self.shaped_terrain_gpu.sync(
            &self.ctx.device,
            &self.ctx.queue,
            &self.composite.baked_quad_layout,
            &mut self.shaped_terrain_bank,
        );
        self.last_shadow_casters = digest;
    }

    /// Number of GPU-resident sub-world entries (for diagnostics/tests).
    pub fn subworld_gpu_entry_count(&self) -> usize {
        self.subworld_gpu.entry_count()
    }

    /// Number of GPU-resident instanced batches (for diagnostics/tests).
    pub fn subworld_gpu_batch_count(&self) -> usize {
        self.subworld_gpu.batch_count()
    }

    /// Ensure the reduced-resolution world target exists at `size`
    /// (only used when `render_scale < Native100`).
    pub(in crate::renderer) fn ensure_scaled_target(&mut self, width: u32, height: u32) {
        if self
            .scaled_target
            .as_ref()
            .is_some_and(|t| t.size == (width, height))
        {
            return;
        }
        let texture = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("scaled-world-target"),
            size: wgpu::Extent3d {
                width: width.max(1),
                height: height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.target_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = self
            .ctx
            .device
            .create_sampler(&linear_color_sampler(wgpu::AddressMode::ClampToEdge));
        self.scaled_target = Some(ScaledTarget {
            _texture: texture,
            view,
            sampler,
            sharpen_bg: None,
            size: (width, height),
        });
    }
}
