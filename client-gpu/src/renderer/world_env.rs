// SPDX-License-Identifier: LGPL-3.0-or-later
//! World-border walls, media canvases, debug lines, first/off-hand
//! viewmodel staging, title panorama, and the per-frame world-environment
//! inputs (sky, clouds, biome tint, block selection, graphics settings).

use super::*;
use crate::viewmodel_pass::HeldFaceUvs;

// ---------------------------------------------------------------------------
// World-border walls (`LevelRenderer.renderWorldBorder`)
// ---------------------------------------------------------------------------

impl GpuRenderer {
    /// Stage this frame's world-border walls.
    ///
    /// `bounds` is
    /// [`crate::live_session::LiveSession::world_border_walls`]'s geometry and
    /// `tint` its `WorldBorder.getStatus()` colour. The walls ride the textured
    /// world-quad lane (`misc/forcefield.png`, translucent, no depth write,
    /// `LessEqual` depth test) as one extra batch, so the border costs one draw
    /// and no new pipeline. An absent or undrawable border clears the lane,
    /// which is what stops a stale wall from pinning itself to the frame.
    pub fn set_world_border(
        &mut self,
        bounds: Option<&WorldBorderBounds>,
        tint: [f32; 3],
        camera: [f64; 3],
        render_distance_chunks: u32,
        now_ms: u64,
    ) {
        self.world_border_stage = None;
        self.world_border_staged_quads = 0;
        let Some(bounds) = bounds else { return };
        let Some(view) = self.forcefield_view.as_ref() else {
            // `misc/forcefield.png` never loaded (no vanilla asset pack): the
            // lane stays empty, observable as `world_border_quad_count() == 0`,
            // instead of drawing a stripe-less sheet.
            return;
        };
        let walls = world_border_walls(
            bounds,
            tint,
            camera,
            world_border_margin_blocks(render_distance_chunks),
            forcefield_scroll(now_ms),
        );
        if walls.is_empty() {
            return;
        }
        let mut vertices = Vec::with_capacity(walls.len() * 6);
        for wall in &walls {
            for corner in [0usize, 1, 2, 0, 2, 3] {
                vertices.push(MapStageVertex {
                    position: wall.corners[corner],
                    uv: wall.uvs[corner],
                    color: wall.color,
                });
            }
        }
        // Corners are camera-relative, so the model matrix puts the eye
        // translation back — the same transform vanilla's border renderer
        // applies when it rebases on the camera position.
        let model: Mat4 = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [camera[0] as f32, camera[1] as f32, camera[2] as f32, 1.0],
        ];
        self.world_border_staged_quads = walls.len();
        self.world_border_stage = Some(LiveMapStage {
            vertices,
            model,
            view: view.clone(),
            viewmodel_space: false,
            tile: true,
        });
    }

    /// Wall quads the last [`Self::set_world_border`] staged (`0` when the
    /// camera is outside every wall's margin, or no border is active).
    pub fn world_border_quad_count(&self) -> usize {
        self.world_border_staged_quads
    }

    /// Stage this frame's `megu:media_v1` wall canvases.
    ///
    /// `batch` is [`crate::live_session::LiveSession::media_canvas_batch`]'s
    /// product and `cache` the lane's resident texels. Each texture group
    /// becomes one [`LiveMapStage`] on the textured world-quad lane, so a
    /// hundred canvases sharing a texture cost one bind group and one draw —
    /// and a canvas whose bytes have not arrived simply has no group, which is
    /// what keeps the lane from stalling the frame.
    ///
    /// The list is the frame's complete canvas set: a removed canvas stops being
    /// staged the very next frame, and its texture is dropped from the upload
    /// cache at the same time.
    pub fn set_media_canvases(
        &mut self,
        batch: &megu_client_mesh::media_canvas_cache::CanvasDrawBatch,
        cache: &megu_client_mesh::media_canvas_cache::MediaCanvasCache,
        camera: [f32; 3],
    ) {
        self.pending_canvas_stages.clear();
        let mut live_keys = Vec::with_capacity(batch.groups.len());
        for group in &batch.groups {
            let key = megu_client_mesh::media_canvas_cache::MediaCacheKey::new(
                group.digest,
                group.lod,
            );
            live_keys.push(key);
            let Some(view) = self.canvas_stage_texture_view(key, cache) else {
                continue;
            };
            let start = group.quad_start as usize;
            let end = start.saturating_add(group.quad_count as usize);
            let Some(quads) = batch.quads.get(start..end) else {
                continue;
            };
            if quads.is_empty() {
                continue;
            }
            let mut vertices = Vec::with_capacity(quads.len() * 6);
            for quad in quads {
                // `CanvasQuadInput::packed_light` is vanilla's `(block << 4) |
                // sky` byte, so the nibbles come back out of it here.
                let block_light = f32::from(quad.light >> 4);
                let sky_light = f32::from(quad.light & 0x0f);
                // Vanilla `getLightmapCoordinates`'s `(max(b, s) + 1) / 16`
                // ramp folded into one grey: a wall painting takes no per-face
                // shade, so only the light map varies.
                let brightness =
                    ((block_light.max(sky_light) + 1.0) / 16.0).clamp(0.0, 1.0);
                for corner in [0usize, 1, 2, 0, 2, 3] {
                    vertices.push(MapStageVertex {
                        position: [
                            quad.corners[corner][0] - camera[0],
                            quad.corners[corner][1] - camera[1],
                            quad.corners[corner][2] - camera[2],
                        ],
                        uv: quad.uvs[corner],
                        color: [brightness, brightness, brightness, 1.0],
                    });
                }
            }
            // Corners are camera-relative, so the model matrix puts the eye
            // translation back exactly like the world-border lane does.
            let model: Mat4 = [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [camera[0], camera[1], camera[2], 1.0],
            ];
            self.pending_canvas_stages.push(LiveMapStage {
                vertices,
                model,
                view,
                viewmodel_space: false,
                tile: false,
            });
        }
        // Drop uploads no group references: the cache key set is the frame's
        // complete set, so the upload cache stays bounded by visible canvases
        // rather than by every canvas the server ever announced.
        self.canvas_stage_textures
            .retain(|cached| live_keys.contains(&cached.key));
    }

    /// Upload-or-fetch the texture view for one resident canvas key.
    ///
    /// `None` when the cache no longer holds the key — eviction between the
    /// batch build and the upload is normal, and the whole point of the texture
    /// budget is that the renderer must cope rather than resurrect the bytes.
    fn canvas_stage_texture_view(
        &mut self,
        key: megu_client_mesh::media_canvas_cache::MediaCacheKey,
        cache: &megu_client_mesh::media_canvas_cache::MediaCanvasCache,
    ) -> Option<wgpu::TextureView> {
        if let Some(cached) = self
            .canvas_stage_textures
            .iter()
            .find(|cached| cached.key == key)
        {
            return Some(cached.view.clone());
        }
        let (width, height) = cache.dimensions(key)?;
        let rgba = cache.rgba(key)?;
        if width == 0 || height == 0 || rgba.len() != (width as usize) * (height as usize) * 4 {
            return None;
        }
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let texture = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("media-canvas-stage"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: OFFSCREEN_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.ctx.queue.write_texture(
            texture.as_image_copy(),
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            size,
        );
        self.canvas_stage_textures.push(CanvasStageTexture {
            key,
            view: view.clone(),
        });
        Some(view)
    }

    /// Wall-canvas batches the last [`Self::set_media_canvases`] staged
    /// (`0` when no canvas is resident or in range).
    pub fn media_canvas_stage_count(&self) -> usize {
        self.pending_canvas_stages.len()
    }

    /// Stage unified world-space textured item batches (dropped items, item
    /// frames, third-person held items): up to two draws sharing the resident
    /// `item_icon_atlas` (flat item cards) and `block-atlas` (3D multi-face
    /// block cubes) through `MapStageGpu` with alpha cutout and depth test.
    pub fn stage_world_item_batches(
        &mut self,
        item_icon_vertices: &[MapStageVertex],
        block_atlas_vertices: &[MapStageVertex],
    ) {
        const IDENTITY: Mat4 = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        self.pending_world_item_stages.clear();
        if !item_icon_vertices.is_empty() && self.ui_quad.icon_atlas_bound {
            self.pending_world_item_stages.push(LiveMapStage {
                vertices: item_icon_vertices.to_vec(),
                model: IDENTITY,
                view: self.ui_quad.icon_view.clone(),
                viewmodel_space: false,
                tile: false,
            });
        }
        if !block_atlas_vertices.is_empty() {
            self.pending_world_item_stages.push(LiveMapStage {
                vertices: block_atlas_vertices.to_vec(),
                model: IDENTITY,
                view: self.composite.atlas.view.clone(),
                viewmodel_space: false,
                tile: false,
            });
        }
    }

    /// Resolve the 6 normalized `[u0, v0, u1, v1]` block-atlas UV rects in
    /// `Direction::ALL` order (`[Down, Up, North, South, West, East]`), or
    /// `None` if no sprite is present in the uploaded block atlas.
    pub fn resolve_block_face_uvs(&self, sprite_names: [Option<&str>; 6]) -> Option<[[f32; 4]; 6]> {
        let mut rects = [[0.0_f32; 4]; 6];
        let mut fallback = None;
        for (i, name) in sprite_names.iter().enumerate() {
            if let Some([u0, v0, us, vs]) = name.and_then(|n| self.block_atlas_sprite_rect(n)) {
                let r = [u0, v0, u0 + us, v0 + vs];
                rects[i] = r;
                if fallback.is_none() {
                    fallback = Some(r);
                }
            }
        }
        let fb = fallback?;
        for r in &mut rects {
            if r[2] == 0.0 && r[3] == 0.0 {
                *r = fb;
            }
        }
        Some(rects)
    }

    /// Reorder `Direction::ALL` (`[Down, Up, North, South, West, East]`) UV
    /// rects into `HeldFaceUvs` (`[Up, Down, East, West, South, North]`).
    pub fn held_face_uvs_from_directions(d: [[f32; 4]; 6]) -> HeldFaceUvs {
        HeldFaceUvs([d[1], d[0], d[5], d[4], d[3], d[2]])
    }

    /// Store resolved 6-face block-atlas UVs for the active first-person hand
    /// (`main_hand = true`) or offhand (`false`), so held multi-face blocks
    /// (grass block, crafting table, furnace, TNT, oak log) paint every face
    /// from the real block atlas instead of smearing one icon across all 6.
    pub fn set_viewmodel_face_uvs(&mut self, main_hand: bool, face_uvs: Option<HeldFaceUvs>) {
        if main_hand {
            self.viewmodel_pass.set_pending_face_uvs(face_uvs);
        } else {
            let pass = self
                .offhand_viewmodel_pass
                .get_or_insert_with(|| self.viewmodel_pass.new_offhand(&self.ctx.device));
            pass.set_pending_face_uvs(face_uvs);
        }
    }

    /// Upload world-space F3+G/F3+B segments. Invalid segments are omitted,
    /// and uploads are capped to keep remote diagnostics bounded.
    ///
    /// Each segment becomes one six-vertex quad and the vertex stage recovers
    /// the corner from `vertex_index % DEBUG_LINE_QUAD_VERTICES`. `LineList`
    /// cannot carry a width on any wgpu backend, so the screen-space expansion
    /// vanilla applies on top of `glLineWidth` happens here instead.
    /// Upload world-space debug segments expanded at `debug_line_width_px`
    /// (block selection outline). Reuses the GPU vertex buffer in place when
    /// capacity suffices instead of allocating a new Vulkan buffer every frame.
    pub fn set_debug_lines(&mut self, lines: &[DebugLine]) {
        Self::upload_debug_line_slot(
            &self.ctx,
            &mut self.debug_line_vertices,
            &mut self.debug_lines,
            lines,
            "debug-line-vertices",
        );
    }

    /// Upload world-space 1.0 px hairline segments matching Vanilla
    /// `RenderType.debugLineStrip(1.0)` (F3+G chunk borders, F3+B hitboxes,
    /// leashes, fishing lines).
    pub fn set_debug_hairlines(&mut self, lines: &[DebugLine]) {
        Self::upload_debug_line_slot(
            &self.ctx,
            &mut self.debug_line_vertices,
            &mut self.debug_hairlines,
            lines,
            "debug-hairline-vertices",
        );
    }

    fn upload_debug_line_slot(
        ctx: &GpuDevice,
        vertices: &mut Vec<DebugLineVertex>,
        slot: &mut Option<(wgpu::Buffer, u32, usize)>,
        lines: &[DebugLine],
        label: &'static str,
    ) {
        vertices.clear();
        vertices.reserve(lines.len().min(MAX_DEBUG_LINES) * DEBUG_LINE_QUAD_VERTICES);
        for line in lines {
            if vertices.len() >= MAX_DEBUG_LINES * DEBUG_LINE_QUAD_VERTICES {
                break;
            }
            if !line
                .start
                .iter()
                .chain(line.end.iter())
                .all(|v| v.is_finite())
            {
                continue;
            }
            let color = line.rgba.map(|v| f32::from(v) / 255.0);
            for _ in 0..DEBUG_LINE_QUAD_VERTICES {
                vertices.push(DebugLineVertex {
                    start: line.start,
                    end: line.end,
                    color,
                });
            }
        }
        if vertices.is_empty() {
            if let Some((_, count, _)) = slot.as_mut() {
                *count = 0;
            }
            return;
        }
        let needed = vertices.len();
        let reuse = slot
            .as_ref()
            .is_some_and(|(_, _, cap)| *cap >= needed);
        if !reuse {
            let cap = needed.next_power_of_two().max(64);
            let buffer = ctx.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: (cap * std::mem::size_of::<DebugLineVertex>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            *slot = Some((buffer, needed as u32, cap));
        }
        if let Some((buffer, count, _)) = slot.as_mut() {
            *count = needed as u32;
            ctx.queue
                .write_buffer(buffer, 0, bytemuck::cast_slice(vertices));
        }
    }

    /// Record both 1.0 px Vanilla hairlines (`F3+G`, `F3+B`, leashes) and
    /// `debug_line_width_px` block selection outlines inside the active pass.
    pub(super) fn record_debug_line_draws(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        gpu: &CompositeGpu,
        size: (u32, u32),
    ) {
        let w = size.0.max(1) as f32;
        let h = size.1.max(1) as f32;
        if let Some((buffer, count, _)) = &self.debug_hairlines {
            if *count > 0 {
                let hairline = DebugLineUniforms { params: [1.0, w, h, 0.0] };
                self.ctx.queue.write_buffer(
                    &self.debug_hairline_uniform,
                    0,
                    bytemuck::bytes_of(&hairline),
                );
                pass.set_pipeline(&self.debug_line_pipeline);
                pass.set_bind_group(0, &gpu.lit_frame_bg, &[]);
                pass.set_bind_group(1, &self.debug_hairline_uniform_bg, &[]);
                pass.set_vertex_buffer(0, buffer.slice(..));
                pass.draw(0..*count, 0..1);
            }
        }
        if let Some((buffer, count, _)) = &self.debug_lines {
            if *count > 0 {
                let line = DebugLineUniforms {
                    params: [debug_line_width_px(size.0), w, h, 0.0],
                };
                self.ctx
                    .queue
                    .write_buffer(&self.debug_line_uniform, 0, bytemuck::bytes_of(&line));
                pass.set_pipeline(&self.debug_line_pipeline);
                pass.set_bind_group(0, &gpu.lit_frame_bg, &[]);
                pass.set_bind_group(1, &self.debug_line_uniform_bg, &[]);
                pass.set_vertex_buffer(0, buffer.slice(..));
                pass.draw(0..*count, 0..1);
            }
        }
    }

    /// Retain first-person animation inputs for the camera-space renderer.
    pub fn set_first_person_viewmodel(&mut self, vm: FirstPersonViewmodel) {
        self.first_person_viewmodel = vm;
    }

    /// Set the equipped left-hand viewmodel. Pass a hidden snapshot when
    /// unequipped, and use `ShieldBlock` while an offhand shield is raised.
    pub fn set_offhand_viewmodel(&mut self, vm: FirstPersonViewmodel) {
        self.offhand_viewmodel = vm;
    }

    /// Current first-person viewmodel inputs, exposed for UI/render adapters.
    pub fn first_person_viewmodel(&self) -> &FirstPersonViewmodel {
        &self.first_person_viewmodel
    }

    /// Set the screen-space gameplay overlay values for the UI compositor.
    ///
    /// The stored value is the session's raw vanilla overlay state; the
    /// invented red damage border is gated out of it on read (see
    /// `gameplay_overlay_for_style`), so switching presets never needs a
    /// second write here.
    pub fn set_gameplay_screen_overlay(&mut self, overlay: GameplayScreenOverlay) {
        self.gameplay_screen_overlay = overlay;
    }

    /// Read the current screen overlay state without allocating.
    ///
    /// This is the overlay the pass actually encodes for the active preset,
    /// not the stored raw session value: under `VisualStylePreset::Vanilla`
    /// `hurt_alpha` is `0.0` because vanilla has no damage tint.
    pub fn gameplay_screen_overlay(&self) -> GameplayScreenOverlay {
        gameplay_overlay_for_style(self.visual_style, self.gameplay_screen_overlay)
    }

    pub fn upload_title_panorama(
        &mut self,
        assets: &crate::vanilla_gui_sprites::VanillaGuiAssets,
        overlay: Option<(&[u8], u32, u32)>,
    ) -> bool {
        self.panorama_pass.upload_from_gui_assets(
            &self.ctx.device,
            &self.ctx.queue,
            assets,
            overlay,
        )
    }

    pub fn set_title_panorama_state(
        &mut self,
        active: bool,
        yaw_rad: f32,
        pitch_rad: f32,
        fade_alpha: f32,
    ) {
        self.title_panorama_active = active;
        self.title_panorama_yaw_rad = if yaw_rad.is_finite() { yaw_rad } else { 0.0 };
        self.title_panorama_pitch_rad = if pitch_rad.is_finite() {
            pitch_rad
        } else {
            0.0
        };
        self.title_panorama_fade_alpha = if fade_alpha.is_finite() {
            fade_alpha.clamp(0.0, 1.0)
        } else {
            1.0
        };
    }

    pub fn has_title_panorama(&self) -> bool {
        self.panorama_pass.has_panorama()
    }

    /// Real-chunk view distance in blocks so terrain fog never vanishes when
    /// `LodMode` stretches `camera.far` before distant LOD columns arrive.
    pub fn set_fog_view_distance_blocks(&mut self, blocks: Option<f32>) {
        self.fog_view_distance_blocks = blocks.filter(|v| v.is_finite() && *v > 0.0);
    }

    pub fn set_viewmodel_extras(
        &mut self,
        uv_rect: Option<[f32; 4]>,
        enchanted: bool,
        light_rgb: [f32; 3],
        time_secs: f32,
    ) {
        self.viewmodel_uv_rect = uv_rect.filter(|rect| rect.iter().all(|v| v.is_finite()));
        self.viewmodel_enchanted = enchanted;
        self.viewmodel_light_rgb = light_rgb.map(|v| if v.is_finite() { v } else { 1.0 });
        self.viewmodel_time_secs = if time_secs.is_finite() {
            time_secs
        } else {
            0.0
        };
    }

    pub fn upload_viewmodel_surface_texture(&mut self, width: u32, height: u32, rgba: &[u8]) {
        self.viewmodel_pass.upload_surface_texture(
            &self.ctx.device,
            &self.ctx.queue,
            width,
            height,
            rgba,
        );
    }

    /// Upload an authored 64×64 player skin to the bare-arm texture and select
    /// the matching `player` (wide) or `player_slim` arm geometry for both
    /// main-hand and offhand viewmodel passes.
    pub fn upload_viewmodel_arm_skin(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
        arm_model: ArmModel,
    ) {
        self.viewmodel_pass.set_arm_model(arm_model);
        self.viewmodel_pass.upload_arm_skin_texture(
            &self.ctx.device,
            &self.ctx.queue,
            width,
            height,
            rgba,
        );
        if let Some(offhand) = self.offhand_viewmodel_pass.as_mut() {
            offhand.set_arm_model(arm_model);
            offhand.use_arm_skin_from(&self.ctx.device, &self.viewmodel_pass);
        }
    }

    /// Select the offhand item's texture region and enchantment effect.
    /// Both hands use the same world lighting and animation clock.
    pub fn set_offhand_viewmodel_extras(&mut self, uv_rect: Option<[f32; 4]>, enchanted: bool) {
        self.offhand_viewmodel_uv_rect = uv_rect.filter(|rect| rect.iter().all(|v| v.is_finite()));
        self.offhand_viewmodel_enchanted = enchanted;
    }

    pub fn upload_offhand_viewmodel_surface_texture(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) {
        let pass = self
            .offhand_viewmodel_pass
            .get_or_insert_with(|| self.viewmodel_pass.new_offhand(&self.ctx.device));
        pass.upload_surface_texture(&self.ctx.device, &self.ctx.queue, width, height, rgba);
    }

    /// Push the live world environment for one frame.
    ///
    /// `thunder_level` is vanilla's already rain-scaled
    /// `Level.getThunderLevel(partial)`; `sky_flash_ticks` is
    /// `ClientLevel.getSkyFlashTime()`; `camera_fluid` is
    /// `Camera.getFluidInCamera()` at the render camera. All three reach the
    /// vanilla sky/fog colour and range producer, which is why they ride this
    /// setter instead of the light map.
    #[allow(clippy::too_many_arguments)]
    pub fn set_world_env_frame(
        &mut self,
        dimension_kind: u8,
        rain_level: f32,
        thunder_level: f32,
        sky_flash_ticks: u32,
        camera_fluid: crate::atmosphere::CameraFluid,
        snowy: bool,
        moon_phase: u8,
        sun_dir: [f32; 3],
        time_secs: f32,
    ) {
        self.world_env_dimension_kind = dimension_kind;
        self.entity_fx_pass
            .set_constant_ambient_light(crate::lightmap::dimension_constant_ambient_light(
                dimension_kind,
            ));
        self.world_env_rain_level = if rain_level.is_finite() {
            rain_level.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.world_env_thunder_level = if thunder_level.is_finite() {
            thunder_level.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.world_env_sky_flash_ticks = sky_flash_ticks;
        self.world_env_camera_fluid = camera_fluid;
        self.world_env_snowy = snowy;
        self.world_env_moon_phase = moon_phase;
        self.world_env_sun_dir = if sun_dir.iter().all(|v| v.is_finite()) {
            sun_dir
        } else {
            [0.0; 3]
        };
        self.world_env_time_secs = if time_secs.is_finite() {
            time_secs
        } else {
            0.0
        };
    }

    /// Local sky-light enclosure `0..=1` (`1` = sealed cave) probed by the
    /// window from cached chunk light — the live counterpart of the
    /// atmosphere's `depth_tint_strength` medium factor. Non-finite input
    /// fails closed to `0` (open air), keeping `Vanilla` byte-identical.
    pub fn set_world_env_cave_amount(&mut self, cave_amount: f32) {
        self.world_env_cave_amount = if cave_amount.is_finite() {
            cave_amount.clamp(0.0, 1.0)
        } else {
            0.0
        };
    }

    /// Settings -> Visual `stellar_night_sky` toggle. `true` lazily
    /// allocates the additive [`STELLAR_SKY_WGSL`] pass on the next
    /// composed frame; `false` drops it so `VisualStylePreset::Vanilla`
    /// keeps the zero-cost contract in both directions.
    pub fn set_stellar_night_sky(&mut self, enabled: bool) {
        self.stellar_night_sky = enabled;
        if !enabled {
            self.stellar_sky_gpu = None;
            self.last_stellar_uniform = None;
        }
    }

    /// `true` while the opt-in stellar pass holds GPU resources — the
    /// Vanilla contract is `false` (nothing allocated, nothing drawn).
    pub fn stellar_sky_gpu_allocated(&self) -> bool {
        self.stellar_sky_gpu.is_some()
    }

    /// The uniform last uploaded to the stellar pass, for diagnostics and
    /// tests; `None` until an enabled composed frame encodes one.
    pub fn last_stellar_sky_uniform(&self) -> Option<StellarSkyGpuUniform> {
        self.last_stellar_uniform
    }

    /// Settings -> Visual `hybrid_cubic_clouds` toggle: drifting cubic
    /// decks softly attenuate volumetric `sun_intensity` through
    /// `sample_cloud_shadow_attenuation`. `false` keeps the factor at
    /// exactly `1.0` — bit-identical in `Vanilla`.
    pub fn set_hybrid_cubic_clouds(&mut self, enabled: bool) {
        self.hybrid_cubic_clouds = enabled;
    }

    /// Diagnostics/test override for the stellar sky's exposure feed.
    /// `Some(ev)` pins `StellarSkyProfile::exposure_ev` (the profile
    /// sanitizes to `-8..=8`); `None` restores the live
    /// `HdrPostPipeline::adapted_ev()` read. Live rendering never sets
    /// this.
    pub fn set_stellar_sky_exposure_override(&mut self, ev: Option<f32>) {
        self.stellar_exposure_ev_override = ev.filter(|v| v.is_finite());
    }

    /// Live cold-biome `0..=1` aurora gate the window samples from the
    /// camera biome's vanilla climate temperature.
    pub fn set_world_env_cold_biome(&mut self, cold_biome: f32) {
        self.world_env_cold_biome = if cold_biome.is_finite() {
            cold_biome.clamp(0.0, 1.0)
        } else {
            0.0
        };
    }

    pub fn set_spyglass_alpha(&mut self, alpha: f32) {
        self.spyglass_alpha = if alpha.is_finite() {
            alpha.clamp(0.0, 1.0)
        } else {
            0.0
        };
    }

    pub(in crate::renderer) fn encode_gameplay_screen_overlay(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        width: u32,
        height: u32,
    ) {
        // The preset gate runs here, at the one place the overlay pass is
        // fed, so every entry point (window, capture, offscreen composed)
        // draws the same overlay set for the active style.
        let overlay = gameplay_overlay_for_style(self.visual_style, self.gameplay_screen_overlay);
        let [fx, fy, fz] = self.frame_camera_forward;
        let yaw_deg = (-fx).atan2(fz).to_degrees();
        let pitch_deg = (-fy).clamp(-1.0, 1.0).asin().to_degrees();
        self.textured_overlay_pass.encode_with_water_uv_offset(
            encoder,
            target,
            width,
            height,
            &overlay,
            self.spyglass_alpha,
            [-yaw_deg / 64.0, pitch_deg / 64.0],
        );
    }

    /// Configure section tint consumed by the terrain section uniforms.
    pub fn set_biome_tint(&mut self, rgb: [f32; 3], strength: f32) {
        self.biome_tint = rgb.map(|v| {
            if v.is_finite() {
                v.clamp(0.0, 1.0)
            } else {
                1.0
            }
        });
        self.biome_tint_strength = if strength.is_finite() {
            strength.clamp(0.0, 1.0)
        } else {
            0.0
        };
    }

    /// Replace world-space debug lines with the targeted block outline. The
    /// selection shape travels with the position so a slab, stair or fence
    /// outlines its real geometry instead of a unit cube.
    pub fn set_block_selection(&mut self, selection: Option<([i32; 3], &[Aabb])>) {
        if let Some((pos, boxes)) = selection {
            self.set_debug_lines(&block_selection_outline_lines(pos, boxes));
        } else {
            self.set_debug_lines(&[]);
        }
    }

    /// Stage every live block-break crack decal for the world overlay pass.
    /// The pass rebuilds its vertex stream only when the target set changes.
    pub fn set_block_break_targets(&mut self, targets: Vec<CrackTarget>) {
        self.crack_overlay_pass
            .prepare(&self.ctx.device, &self.ctx.queue, targets.as_slice());
        self.block_break_targets = targets;
    }

    /// Current block-break crack targets, in `LevelRenderer` draw order.
    pub fn block_break_targets(&self) -> &[CrackTarget] {
        &self.block_break_targets
    }

    /// Set the live brightness/exposure multiplier.
    pub fn set_gamma_pct(&mut self, gamma_pct: u16) {
        self.gamma_pct = gamma_pct.clamp(50, 200);
    }

    /// Toggle per-vertex ambient occlusion for subsequent section uploads.
    /// Existing section meshes are re-dirtied by the owning live session.
    pub fn set_smooth_lighting(&mut self, enabled: bool) {
        self.smooth_lighting = enabled;
    }

    /// Select Vanilla `Options.clouds` (`Off`, `Fast`, `Fancy`).
    pub fn set_clouds_mode(&mut self, mode: megu_client::settings::CloudMode) {
        self.clouds_mode = mode;
    }

    /// Current Vanilla cloud mode.
    pub fn clouds_mode(&self) -> megu_client::settings::CloudMode {
        self.clouds_mode
    }

    /// Current block-atlas mipmap level cap (`0..=4`).
    pub fn mipmap_levels(&self) -> u8 {
        self.mipmap_levels
    }

    /// Apply Vanilla `Options.mipmapLevels` (`0..=4`) to the block atlas
    /// sampler without recreating GPU objects when the clamped value is
    /// unchanged.
    pub fn set_mipmap_levels(&mut self, levels: u8) {
        let clamped = levels.min(4);
        if self.mipmap_levels == clamped {
            return;
        }
        self.mipmap_levels = clamped;
        let desc = block_atlas_sampler_for_mipmap_levels(clamped);
        self.composite.atlas.sampler = self.ctx.device.create_sampler(&desc);
        self.composite.env_bg = self
            .composite
            .atlas
            .bind_group(&self.ctx.device, &self.composite);
        self.particle_terrain_env_bg = visual_env_bind_group(
            &self.ctx.device,
            &self.composite,
            &self.composite.atlas.texture,
        );
        self.atlas_epoch += 1;
    }

    /// Store the Settings -> Video lighting toggles. `prepare_shadow`
    /// packs them into the shared shadow uniform's `camera_forward.w`
    /// lane every frame, so flipping either switch gates the
    /// `MEGU_TERRAIN_LIT_WGSL` comfort roll-off and indirect bounce on
    /// the next encoded frame. A mid-frame call patches the already
    /// built frame state so the toggle never waits a frame.
    ///
    /// The publish is dirty-checked: the settings screen re-applies the whole
    /// video tab on any change, and a value that did not move must not rewrite
    /// the live frame's stable uniform block.
    pub fn set_lighting_comfort_flags(
        &mut self,
        comfort_exposure: bool,
        indirect_light_bounce: bool,
    ) {
        if self.comfort_exposure == comfort_exposure
            && self.indirect_light_bounce == indirect_light_bounce
        {
            return;
        }
        self.comfort_exposure = comfort_exposure;
        self.indirect_light_bounce = indirect_light_bounce;
        if let Some(stable) = self.frame_stable_shadow.as_mut() {
            apply_lighting_feature_flags(
                &mut stable.uniforms,
                comfort_exposure,
                indirect_light_bounce,
            );
        }
    }

    /// Store the Settings -> Shaders `night_sky` toggle: `prepare_shadow`
    /// zeroes `celestial_params.x` on the frame's stable uniform block
    /// every encode, so the dome's star field turns off on the next
    /// frame while sun/moon keep their celestial lanes. A mid-frame call
    /// patches the already built frame state so the toggle never waits.
    ///
    /// Dirty-checked like [`Self::set_lighting_comfort_flags`]: every settings
    /// apply republishes this toggle, and re-enabling a toggle that is already
    /// on must leave the frame's celestial lanes untouched.
    pub fn set_night_sky(&mut self, enabled: bool) {
        if self.night_sky_enabled == enabled {
            return;
        }
        self.night_sky_enabled = enabled;
        if let Some(stable) = self.frame_stable_shadow.as_mut() {
            if !enabled {
                stable.uniforms.celestial_params[0] = 0.0;
            }
        }
    }

    pub(in crate::renderer) fn encode_title_panorama_if_active(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        width: u32,
        height: u32,
    ) -> bool {
        if !self.title_panorama_active || !self.panorama_pass.has_panorama() {
            return false;
        }
        self.panorama_pass.encode(
            encoder,
            &self.ctx.queue,
            target,
            width,
            height,
            self.title_panorama_yaw_rad,
            self.title_panorama_pitch_rad,
            self.title_panorama_fade_alpha,
        );
        true
    }
}
