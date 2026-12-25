// SPDX-License-Identifier: LGPL-3.0-or-later
//! LOD terrain staging, the entity outline silhouette, live map/all
//! held-map surfaces, stained-glass casters, lit terrain staging, and the
//! offscreen target prepare/readback path.

use super::*;

// ---------------------------------------------------------------------------
// Vanilla 1.21.1 map decoration facts + quad geometry
//
// Bytecode owners (pinned 1.21.1 client jar, official mappings):
// - `MapRenderer.MapInstance.render` (`fic$a.a(fbi,gez,ZI)`): the 128×128
//   map surface at `z = -0.01` and per-decoration quads at
//   `z = rendered_index * -0.001`; the `show_on_frame` flag gates each
//   decoration on `MapDecoration.renderOnFrame()` (`eqn.b` → `eqo.c`,
//   `MapDecorationType.showOnItemFrame`).
// - `ItemInHandRenderer.renderMap` (`gev.a(fbi,gez,int,cuq)`): the held-map
//   parchment quad on `[-7, 135]` and the `map_background*` texture pick.
// - `ItemInHandRenderer.renderOneHandedMap`/`renderTwoHandedMap`
//   (`gev.a(fbi,gez,int,float,btg,float,cuq)` /
//   `a(fbi,gez,int,float,float,float)`): first-person held-map poses.
// - `ItemFrameRenderer.render` map branch (`glg.a(cja,...)`): the
//   item-frame map canvas and glow-frame light.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Live 3D map staging (W8): held-map + item-frame map surfaces
// ---------------------------------------------------------------------------

impl GpuRenderer {
    /// Retain one GUI map texture. Updates upload only when its snapshot
    /// changes, never when the camera, HUD scale or viewport moves.
    pub(crate) fn set_held_map_overlay(
        &mut self,
        overlay: Option<(&Arc<HudMap>, UiRect)>,
        assets: Option<&VanillaAtlasExtras>,
    ) {
        self.held_map_viewport = overlay.map(|(_, rect)| rect);
        let Some((map, _)) = overlay else { return };
        if self.held_map_texture.as_ref().is_some_and(|cached| {
            Arc::ptr_eq(&cached.source, map) && cached.with_assets == assets.is_some()
        }) {
            return;
        }
        let size = wgpu::Extent3d {
            width: MAP_EDGE as u32,
            height: MAP_EDGE as u32,
            depth_or_array_layers: 1,
        };
        let cached = self.held_map_texture.get_or_insert_with(|| {
            let texture = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("held-map"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: OFFSCREEN_FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let bind_group = self
                .ctx
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("held-map"),
                    layout: &self.ui_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&self.ui_sampler),
                        },
                    ],
                });
            HeldMapTexture {
                texture,
                bind_group,
                source: map.clone(),
                with_assets: assets.is_some(),
            }
        });
        let pixels = compose_map_pixels(map, assets);
        self.ctx.queue.write_texture(
            cached.texture.as_image_copy(),
            bytemuck::cast_slice(&pixels),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size.width * 4),
                rows_per_image: Some(size.height),
            },
            size,
        );
        cached.source = map.clone();
        cached.with_assets = assets.is_some();
    }

    // ------------------------------------------------------------------
    // W8 live post chain + map staging setters
    // ------------------------------------------------------------------

    /// Publish the active [`VisualStylePreset`]. `MeguNatural` lazily
    /// allocates the HDR/volumetric stages on the next composed frame;
    /// returning to `Vanilla` drops them so the preset's zero-cost
    /// contract holds in both directions.
    ///
    /// The preset also owns the water tier whenever `MEGU_FLUID_SURFACE` did
    /// not pin one: `MeguNatural` selects [`FluidSurface::Stylised`] so the
    /// waves/Fresnel/caustics pass finally runs, `Vanilla` restores
    /// [`FluidSurface::Vanilla`]. A change is reported through
    /// [`Self::take_fluid_surface_changed`] so the host re-stages the section
    /// geometry it already built against the old tier.
    pub fn set_visual_style(&mut self, preset: VisualStylePreset) {
        self.visual_style = preset;
        if preset == VisualStylePreset::Vanilla {
            self.hdr_pipeline = None;
            self.volumetric_pass = None;
            self.volumetric_size = (0, 0);
            // Re-arm the one-shot: the next `MeguNatural` frame reports its
            // own volumetric state instead of inheriting this latch.
            self.volumetric_shadow_missing = false;
        }
        if self.fluid_surface_override.is_none() {
            self.set_fluid_surface(FluidSurface::for_visual_style(preset));
        }
    }

    /// The active [`VisualStylePreset`] gating every `MeguNatural`-only
    /// stage.
    pub fn visual_style(&self) -> VisualStylePreset {
        self.visual_style
    }

    /// Publish vanilla `Options.graphicsMode`: `0` Fast, `1` Fancy, `2`
    /// Fabulous!.
    ///
    /// Out-of-range ids clamp to the top stop instead of inventing a mode, the
    /// same rule `options.txt` parsing applies. The renderer keeps the knob
    /// orthogonal to every other video option — the `MeguNatural` presets never
    /// move it on their own — and reflects it in the layers it owns
    /// ([`Self::uses_fancy_graphics`], [`Self::transparent_layer_count`]).
    pub fn set_graphics_mode(&mut self, mode: u8) {
        self.graphics_mode = mode.min(GRAPHICS_MODE_FABULOUS);
    }

    /// The active `Options.graphicsMode` id; vanilla's default (`1`, Fancy)
    /// until the window publishes one.
    pub fn graphics_mode(&self) -> u8 {
        self.graphics_mode
    }

    /// `false` on Fast, where vanilla drops the fancy translucent/cutout
    /// sub-effects (smooth water, `translucent` leaf passes) its Fancy and
    /// Fabulous! modes keep.
    pub fn uses_fancy_graphics(&self) -> bool {
        self.graphics_mode != GRAPHICS_MODE_FAST
    }

    /// How many transparent layers a frame composites: vanilla's `Fabulous!`
    /// writes the chain twice (the second layer behind the first), while Fast
    /// and Fancy composite one.
    pub fn transparent_layer_count(&self) -> u32 {
        if self.graphics_mode == GRAPHICS_MODE_FABULOUS {
            2
        } else {
            1
        }
    }

    /// Stage the distant-horizon LOD ring: world-space triangles built by
    /// [`megu_client_mesh::lod::build_lod_column_mesh`].
    ///
    /// An empty stage (`vertices` or `indices` empty — a `LodMode::Off` frame)
    /// retires the draw and leaves `0` indices, so the world pass records no
    /// LOD draw and the pass keeps no vertex memory of its own. The buffers are
    /// grow-only: a moving ring reuses its allocation.
    ///
    /// `vertex.color` is sRGB, exactly as the builder shaded it; the vertex
    /// shader converts it to linear light before blending into the frame's
    /// linear horizon fog.
    pub fn stage_lod_mesh(
        &mut self,
        vertices: &[megu_client_mesh::lod::LodVertex],
        indices: &[u32],
    ) {
        if self.lod_terrain.is_none() && !vertices.is_empty() && !indices.is_empty() {
            let pass = LodTerrainPass::new(
                &self.ctx.device,
                &self.frame_layout,
                self.target_format,
                self.ctx.pipeline_cache.as_ref(),
            );
            self.lod_terrain = Some(pass);
        }
        if let Some(lod) = self.lod_terrain.as_mut() {
            lod.upload(&self.ctx.device, &self.ctx.queue, vertices, indices);
        }
    }

    /// Indices the composed world pass will draw for the distant LOD ring;
    /// `0` while `LodMode` is `Off` or nothing has been staged.
    pub fn lod_index_count(&self) -> u32 {
        self.lod_terrain.as_ref().map_or(0, |lod| lod.index_count)
    }

    /// Publish the water tier. Returns `true` when the *effective* tier
    /// changed, in which case the caller must re-stage loaded sections
    /// ([`Self::take_fluid_surface_changed`] reports the same event once).
    /// An explicit `MEGU_FLUID_SURFACE` pin is unaffected: the setter is the
    /// runtime escape hatch, the env var the operator's.
    pub fn set_fluid_surface(&mut self, surface: FluidSurface) -> bool {
        if self.fluid_surface == surface {
            return false;
        }
        self.fluid_surface = surface;
        self.fluid_surface_dirty = true;
        true
    }

    /// `true` once after [`Self::fluid_surface`] changed — the signal to
    /// rebuild the section geometry that was decoded against the old tier.
    pub fn take_fluid_surface_changed(&mut self) -> bool {
        std::mem::take(&mut self.fluid_surface_dirty)
    }

    /// Rasterize this frame's glowing-entity silhouette into the mask the
    /// `entity_outline` chain consumes.
    ///
    /// `triangles` are the glowing entities' projected rig quads (see
    /// [`EntityOutlineTriangle`]). The staged allocation is reused while the
    /// frame size holds, and an empty set clears the mask so the chain falls
    /// back to its transparent input — vanilla's default, where a world with
    /// no glowing entity never allocates or fills an outline buffer at all.
    pub fn stage_entity_outline_silhouette(
        &mut self,
        width: u32,
        height: u32,
        triangles: &[EntityOutlineTriangle],
    ) {
        if triangles.is_empty() || width == 0 || height == 0 {
            self.clear_entity_outline_mask();
            return;
        }
        let len = width as usize * height as usize * 4;
        let mut mask = match self.entity_outline_mask.take() {
            Some((mask_w, mask_h, rgba))
                if mask_w == width && mask_h == height && rgba.len() == len =>
            {
                rgba
            }
            _ => vec![0u8; len],
        };
        mask.fill(0);
        for triangle in triangles {
            rasterize_outline_triangle(&mut mask, width, height, triangle);
        }
        self.set_entity_outline_mask(width, height, mask);
    }

    /// The staged silhouette mask and its dimensions, or `None` while no
    /// glowing entity is visible.
    pub fn entity_outline_mask(&self) -> Option<(u32, u32, &[u8])> {
        self.entity_outline_mask
            .as_ref()
            .map(|(width, height, rgba)| (*width, *height, rgba.as_slice()))
    }

    /// Stage the CPU silhouette mask the `entity_outline` chain consumes
    /// as its `final` input: `width*height*4` RGBA texels whose alpha is
    /// entity coverage. Wrong sizes are rejected (the mask clears).
    /// [`Self::set_glowing_entity_count`] still gates whether the chain
    /// runs at all.
    pub fn set_entity_outline_mask(&mut self, width: u32, height: u32, rgba: Vec<u8>) {
        if width == 0 || height == 0 || rgba.len() != width as usize * height as usize * 4 {
            self.entity_outline_mask = None;
            return;
        }
        self.entity_outline_mask = Some((width, height, rgba));
    }

    /// Drop any staged outline mask (dimension change, world unload).
    pub fn clear_entity_outline_mask(&mut self) {
        self.entity_outline_mask = None;
    }

    /// Stage this frame's 3D live maps (held maps, item-frame maps)
    /// for the next composed/viewmodel pass to drain. Each request's
    /// pose ops + parent compose through [`map_pose_matrix`] into the
    /// batch model matrix; the composed [`HudMap`] texture is uploaded
    /// once per `Arc` identity and cached. Call before the render entry
    /// point; undrained requests are replaced wholesale each call.
    pub fn stage_live_maps(&mut self, requests: &[LiveMapStageRequest<'_>]) {
        self.pending_map_stages.clear();
        for request in requests {
            let (vertices, model) = match request.kind {
                LiveMapSurfaceKind::FirstPerson => {
                    first_person_map_quads(request.pose_ops, &request.parent, request.light_rgb)
                }
                LiveMapSurfaceKind::ItemFrame => {
                    item_frame_map_quads(request.pose_ops, &request.parent, request.light_rgb)
                }
            };
            if vertices.is_empty() {
                continue;
            }
            let view = self.map_stage_texture_view(request.map, request.assets);
            self.pending_map_stages.push(LiveMapStage {
                vertices,
                model,
                view,
                viewmodel_space: request.viewmodel_space,
                tile: false,
            });
        }
        // The request list is the frame's complete live-map set — drop
        // cached textures for maps no longer staged so the cache stays
        // bounded by live item frames/held maps, not session history.
        self.map_stage_textures.retain(|cached| {
            requests.iter().any(|request| {
                Arc::ptr_eq(&cached.source, request.map)
                    && cached.with_assets == request.assets.is_some()
            })
        });
    }

    /// Drain the staged batches belonging to one pass space, leaving the
    /// other space's batches queued for its own drain. Called while no
    /// `self` field borrows are outstanding (or via direct field access
    /// where a depth-view borrow is live).
    pub(in crate::renderer) fn take_map_stages(&mut self, viewmodel_space: bool) -> Vec<LiveMapStage> {
        let mut taken = Vec::new();
        let mut rest = Vec::with_capacity(self.pending_map_stages.len());
        for stage in std::mem::take(&mut self.pending_map_stages) {
            if stage.viewmodel_space == viewmodel_space {
                taken.push(stage);
            } else {
                rest.push(stage);
            }
        }
        self.pending_map_stages = rest;
        taken
    }

    /// Upload-or-fetch the composed 128×128 texture for `map`, cached by
    /// `Arc` identity exactly like [`Self::held_map_texture`].
    fn map_stage_texture_view(
        &mut self,
        map: &Arc<HudMap>,
        assets: Option<&VanillaAtlasExtras>,
    ) -> wgpu::TextureView {
        if let Some(cached) = self.map_stage_textures.iter().find(|cached| {
            Arc::ptr_eq(&cached.source, map) && cached.with_assets == assets.is_some()
        }) {
            return cached.view.clone();
        }
        let size = wgpu::Extent3d {
            width: MAP_EDGE as u32,
            height: MAP_EDGE as u32,
            depth_or_array_layers: 1,
        };
        let texture = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("live-map-stage"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: OFFSCREEN_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let pixels = compose_map_pixels(map, assets);
        self.ctx.queue.write_texture(
            texture.as_image_copy(),
            bytemuck::cast_slice(&pixels),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size.width * 4),
                rows_per_image: Some(size.height),
            },
            size,
        );
        self.map_stage_textures.push(MapStageTexture {
            view: view.clone(),
            source: map.clone(),
            with_assets: assets.is_some(),
        });
        view
    }

    /// Keep the color attachment at the exact extent used by the depth and
    /// fullscreen passes. Both offscreen entry points share it.
    pub(in crate::renderer) fn prepare_offscreen_target(
        &mut self,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
    ) -> wgpu::TextureView {
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        if let Some(target) = &self.offscreen_target {
            if target.texture.size() == size && target.texture.format() == format {
                return target.view.clone();
            }
        }
        let texture = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offscreen-target"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.offscreen_target = Some(OffscreenTarget {
            texture,
            view: view.clone(),
        });
        view
    }

    pub(in crate::renderer) fn read_offscreen_target(
        &mut self,
        mut encoder: wgpu::CommandEncoder,
    ) -> Result<Vec<u8>, RendererError> {
        let texture = &self
            .offscreen_target
            .as_ref()
            .expect("offscreen target prepared")
            .texture;
        let size = texture.size();
        let (width, height) = (size.width, size.height);
        let padded_bpr = crate::aligned_copy_bytes_per_row(width);
        let buf_size = u64::from(padded_bpr) * u64::from(height);
        if self
            .offscreen_readback
            .as_ref()
            .is_none_or(|buffer| buffer.size() < buf_size)
        {
            self.offscreen_readback =
                Some(self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("offscreen-readback"),
                    size: buf_size,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                }));
        }
        let buffer = self
            .offscreen_readback
            .as_ref()
            .expect("readback allocated");
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_bpr),
                    rows_per_image: Some(height),
                },
            },
            size,
        );
        self.ctx.queue.submit([encoder.finish()]);
        // Readback completes and unmaps before the next frame can reuse it.
        let result = map_rgba_readback(&self.ctx.device, buffer, width, padded_bpr, height);
        if result.is_err() {
            // An unsuccessful map may leave the buffer unavailable for copies.
            self.offscreen_readback = None;
        }
        result
    }

    /// Render a frame to an offscreen RGBA target and read the pixels back.
    /// Works headless wherever `wgpu` finds any adapter (llvmpipe/lavapipe
    /// included). `ui_rgba` is the `client-ui` framebuffer, or `None`.
    pub fn render_offscreen_rgba(
        &mut self,
        width: u32,
        height: u32,
        camera: &Camera,
        ui_rgba: Option<&[u8]>,
    ) -> Result<Vec<u8>, RendererError> {
        if let Some(rgba) = ui_rgba {
            self.update_ui_framebuffer(width, height, rgba)?;
        }
        let sky = self.set_camera(camera, width.max(1) as f32 / height.max(1) as f32);
        let view = self.prepare_offscreen_target(width, height, OFFSCREEN_FORMAT);
        self.render_to_view(&view, width, height, &sky);

        let encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("readback"),
            });
        self.read_offscreen_target(encoder)
    }

    // ---------------------------------------------------------------------
    // Composed frame: terrain + 6-DOF sub-worlds + instanced parts +
    // clouds/planets + VFX lights + atmosphere + UI at native scale
    // ---------------------------------------------------------------------

    /// Stage stained-glass casters for the next shadow encode. The lazy
    /// `MEGU_STAINED_GLASS_SHADOW_COLOR_WGSL` pass runs only while this is
    /// non-empty — clear it to drop the glass cost back to zero.
    pub fn upload_stained_glass_casters(&mut self, casters: &[StainedCasterVertex]) {
        self.pending_stained_casters.clear();
        self.pending_stained_casters.extend_from_slice(casters);
    }

    /// Upload an explicitly decoded `LitTerrainVertex` mesh for the
    /// `MEGU_TERRAIN_LIT_WGSL` receiver path (sky/block light decoded
    /// from `light_attr`). Requires active shadow resources.
    pub fn upload_lit_terrain(
        &mut self,
        vertices: &[LitTerrainVertex],
        indices: &[u32],
    ) -> Result<(), RendererError> {
        if vertices.is_empty() || indices.is_empty() {
            self.lit_terrain = None;
            return Ok(());
        }
        let Some(shadow) = self.shadow.as_ref() else {
            return Err(RendererError::Device(
                "upload_lit_terrain requires an active shadow preset".into(),
            ));
        };
        let device = &self.ctx.device;
        if self
            .lit_terrain
            .as_ref()
            .is_some_and(|l| l.shadow_epoch != self.shadow_gpu_epoch)
        {
            self.lit_terrain = None;
        }
        if self.lit_terrain.is_none() {
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("lit-terrain-layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Depth,
                            view_dimension: wgpu::TextureViewDimension::D2Array,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 3,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                ],
            });
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("lit-terrain-bind-group"),
                layout: &layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: shadow.receiver_uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&shadow.array_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&shadow.compare_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: self.composite.lights_ubo.as_entire_binding(),
                    },
                ],
            });
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("lit-terrain-pipeline-layout"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("terrain-lit"),
                source: wgpu::ShaderSource::Wgsl(MEGU_TERRAIN_LIT_WGSL.into()),
            });
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("terrain-lit"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[Some(LIT_TERRAIN_VERTEX_LAYOUT)],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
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
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: self.ctx.pipeline_cache(),
            });
            self.lit_terrain = Some(LitTerrainGpu {
                pipeline,
                bind_group,
                index_count: 0,
                shadow_epoch: self.shadow_gpu_epoch,
            });
        }
        let index_count = self.stage_lit_terrain_geometry(vertices, indices);
        if let Some(lit) = self.lit_terrain.as_mut() {
            lit.index_count = index_count;
        }
        Ok(())
    }

    /// Overwrite the receiver's grow-only vertex/index staging with
    /// `vertices`/`indices` and return the draw's index count.
    ///
    /// Entity and BER geometry is re-staged every shadow-active frame, so the
    /// payload goes into the retained buffers through `queue.write_buffer` and
    /// they are recreated only when it outgrows the capacity — a scene that
    /// keeps its entity budget steady allocates zero buffers per frame. Growth
    /// doubles from the current capacity (and from one frame's payload on the
    /// first upload), so a growing scene reallocates O(log n) times.
    fn stage_lit_terrain_geometry(&mut self, vertices: &[LitTerrainVertex], indices: &[u32]) -> u32 {
        if self.lit_terrain_vb.is_none() || self.lit_terrain_vb_cap < vertices.len() {
            let capacity = vertices.len().max(self.lit_terrain_vb_cap * 2).max(64);
            self.lit_terrain_vb = Some(
                self.ctx
                    .device
                    .create_buffer(&wgpu::BufferDescriptor {
                        label: Some("lit-terrain-verts"),
                        size: (capacity * std::mem::size_of::<LitTerrainVertex>()) as u64,
                        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    }),
            );
            self.lit_terrain_vb_cap = capacity;
        }
        if self.lit_terrain_ib.is_none() || self.lit_terrain_ib_cap < indices.len() {
            let capacity = indices.len().max(self.lit_terrain_ib_cap * 2).max(96);
            self.lit_terrain_ib = Some(
                self.ctx
                    .device
                    .create_buffer(&wgpu::BufferDescriptor {
                        label: Some("lit-terrain-indices"),
                        size: (capacity * std::mem::size_of::<u32>()) as u64,
                        usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    }),
            );
            self.lit_terrain_ib_cap = capacity;
        }
        if let (Some(vertex_buffer), Some(index_buffer)) =
            (self.lit_terrain_vb.as_ref(), self.lit_terrain_ib.as_ref())
        {
            self.ctx
                .queue
                .write_buffer(vertex_buffer, 0, bytemuck::cast_slice(vertices));
            self.ctx
                .queue
                .write_buffer(index_buffer, 0, bytemuck::cast_slice(indices));
        }
        indices.len() as u32
    }
}
