// SPDX-License-Identifier: LGPL-3.0-or-later
//! Seamless-portal pass setup, portal targets, and the nested
//! destination/masked composite passes.

use super::*;

// ---------------------------------------------------------------------------
// Seamless portal (`megu:portal_seamless_v1` gate family, tags 0x05-0x07)
// ---------------------------------------------------------------------------

impl GpuRenderer {
    /// Stage this frame's seamless-gate portal pass configs, built by the
    /// window from its `PortalWorldView` via
    /// [`build_portal_camera_uniforms`]. Gates whose recursion budget
    /// clamped to `0` (`spec.max_recursion == 0`) are dropped here — they
    /// register on the wire but render no destination view. Anything past
    /// [`MAX_SEAMLESS_PORTAL_GATES`] is dropped, never queued. An empty
    /// result is the zero-cost path: no pass resources are created and
    /// nothing encodes.
    pub fn set_seamless_portal_pass_configs(&mut self, configs: &[SeamlessPortalPassConfig]) {
        self.seamless_portal_configs.clear();
        self.seamless_portal_configs.extend(
            configs
                .iter()
                .copied()
                .filter(|config| config.recursion_depth > 0)
                .take(MAX_SEAMLESS_PORTAL_GATES),
        );
        if self.seamless_portal_configs.is_empty() {
            self.portal_targets.clear();
        }
    }

    /// Stage this frame's *recursive* seamless-portal view stack, deepest
    /// first, as produced by
    /// `megu_proto::seamless_portal::plan_recursive_portal_views` mapped
    /// through [`build_portal_camera_uniforms`] (depth `0`) and
    /// [`build_nested_portal_camera_uniforms`] (deeper levels).
    ///
    /// Each staged view carries its own [`SeamlessPortalPassConfig::depth`]
    /// and [`SeamlessPortalPassConfig::parent_index`], so the renderer renders
    /// every level deepest-first into its own pre-allocated destination target
    /// and then composites each level's children into it — a portal visible
    /// inside a portal shows the nested dimension instead of one flat hop.
    /// Order inside a level is preserved. Anything past
    /// [`MAX_SEAMLESS_PORTAL_VIEWS`] is dropped, never queued, and an empty
    /// slice is the same zero-cost path as
    /// [`Self::set_seamless_portal_pass_configs`].
    pub fn set_seamless_portal_recursive_views(&mut self, views: &[SeamlessPortalPassConfig]) {
        self.seamless_portal_configs.clear();
        self.seamless_portal_configs.extend(
            views
                .iter()
                .copied()
                .filter(|view| view.recursion_depth > 0)
                .take(MAX_SEAMLESS_PORTAL_VIEWS),
        );
        if self.seamless_portal_configs.is_empty() {
            self.portal_targets.clear();
        }
    }

    /// Stage the one-way closing spatial rift for this frame.
    ///
    /// `None` — or an effect that has already finished — keeps the plain
    /// full-frame portal composite and encodes no extra pass. While a live
    /// [`ClosingRiftEffect`] is staged, the composite shader collapses the
    /// aperture of the gate whose id it carries; a rift whose gate is not
    /// staged this frame draws nothing, because the composite only ever paints
    /// over a gate that is already on screen.
    pub fn set_seamless_portal_closing_rift(&mut self, rift: Option<ClosingRiftEffect>) {
        self.seamless_portal_closing_rift = rift.filter(ClosingRiftEffect::is_active);
    }

    /// Lazily create (or resize) the portal pass GPU state: the stencil
    /// pipeline + uniform block, the composite blit pipeline + texture
    /// layout + sampler, and the `Depth24PlusStencil8` aperture-mask
    /// attachment at the world-pass size.
    fn ensure_seamless_portal_pass(&mut self, width: u32, height: u32) {
        let size = (width.max(1), height.max(1));
        if self
            .seamless_portal_pass
            .as_ref()
            .is_some_and(|pass| pass.size == size)
        {
            return;
        }
        let device = &self.ctx.device;
        let stencil_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("portal-stencil-layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let stencil_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("portal-stencil-pipeline-layout"),
                bind_group_layouts: &[Some(&stencil_layout)],
                immediate_size: 0,
            });
        let stencil_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("portal-stencil-module"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(PORTAL_STENCIL_WGSL)),
        });
        let replace_face = wgpu::StencilFaceState {
            compare: wgpu::CompareFunction::Always,
            fail_op: wgpu::StencilOperation::Keep,
            depth_fail_op: wgpu::StencilOperation::Keep,
            pass_op: wgpu::StencilOperation::Replace,
        };
        let stencil_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("portal-stencil"),
            layout: Some(&stencil_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &stencil_module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: None,
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth24PlusStencil8,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: wgpu::StencilState {
                    front: replace_face,
                    back: replace_face,
                    read_mask: 0xff,
                    write_mask: 0xff,
                },
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: self.ctx.pipeline_cache(),
        });
        let stencil_uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("portal-stencil-uniforms"),
            size: std::mem::size_of::<PortalPassUniformBlock>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let stencil_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("portal-stencil-bind-group"),
            layout: &stencil_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: stencil_uniforms.as_entire_binding(),
            }],
        });
        let composite_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("portal-composite-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                // The one-way closing-rift state for the gate this group
                // composites; see `PORTAL_COMPOSITE_WGSL`.
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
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
        let composite_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("portal-composite-pipeline-layout"),
                bind_group_layouts: &[Some(&composite_layout)],
                immediate_size: 0,
            });
        let composite_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("portal-composite-module"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(PORTAL_COMPOSITE_WGSL)),
        });
        let equal_face = wgpu::StencilFaceState {
            compare: wgpu::CompareFunction::Equal,
            fail_op: wgpu::StencilOperation::Keep,
            depth_fail_op: wgpu::StencilOperation::Keep,
            pass_op: wgpu::StencilOperation::Keep,
        };
        let composite_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("portal-composite"),
            layout: Some(&composite_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &composite_module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &composite_module,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: self.target_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth24PlusStencil8,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: wgpu::StencilState {
                    front: equal_face,
                    back: equal_face,
                    read_mask: 0xff,
                    write_mask: 0x00,
                },
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: self.ctx.pipeline_cache(),
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("portal-composite-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let rift_uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("portal-rift-uniforms"),
            size: std::mem::size_of::<PortalRiftUniformGpu>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let stencil_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("portal-stencil-mask"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth24PlusStencil8,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let stencil_view = stencil_texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.seamless_portal_pass = Some(SeamlessPortalPassGpu {
            stencil_pipeline,
            stencil_uniforms,
            stencil_bind_group,
            composite_pipeline,
            composite_layout,
            sampler,
            rift_uniforms,
            stencil_view,
            size,
        });
    }

    /// Grow/shrink the per-gate destination-view targets to match the
    /// staged config count at `width`x`height`. Targets persist across
    /// frames; only a size change or a new gate slot reallocates.
    fn ensure_portal_targets(&mut self, width: u32, height: u32) {
        let count = self.seamless_portal_configs.len();
        let size = (width.max(1), height.max(1));
        self.portal_targets.truncate(count);
        let (layout, sampler, rift_uniforms) = match self.seamless_portal_pass.as_ref() {
            Some(pass) => (
                pass.composite_layout.clone(),
                pass.sampler.clone(),
                pass.rift_uniforms.clone(),
            ),
            None => return,
        };
        for index in 0..count {
            if self
                .portal_targets
                .get(index)
                .is_some_and(|target| target.size == size)
            {
                continue;
            }
            let texture = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("portal-destination-view"),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.target_format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let bind_group = self
                .ctx
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("portal-target-bind-group"),
                    layout: &layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&sampler),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: rift_uniforms.as_entire_binding(),
                        },
                    ],
                });
            let target = PortalTargetGpu {
                view,
                bind_group,
                size,
            };
            if index < self.portal_targets.len() {
                self.portal_targets[index] = target;
            } else {
                self.portal_targets.push(target);
            }
        }
    }

    /// Render every staged view's destination world into its own portal
    /// target, deepest level first. Runs BEFORE the main composed pass: the
    /// portal renders reuse the shared frame depth (each clears it) and leave
    /// the Hi-Z pyramid describing the last gate — the main pass that follows
    /// re-culls, clears and rebuilds everything for the main camera, so next
    /// frame's cull state is never poisoned. The frame UBO is rewritten for
    /// each portal camera and restored to `main_camera` before returning.
    ///
    /// Recursion order matters: level `d`'s children live at `d + 1`, so
    /// walking `deepest..=shallowest` guarantees a nested destination image is
    /// finished before the level that shows it is composited.
    ///
    /// Wave-slice scope: the destination view renders the *current* resident
    /// world from the virtual camera — the `PortalChunkSlice` destination-dim
    /// chunk cache is staged window-side but its decode pipeline is a later
    /// wave, so cross-dimension content fidelity is not yet claimed here.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::renderer) fn encode_seamless_portal_destination_passes(
        &mut self,
        size: (u32, u32),
        sky: &SkyFogOutput,
        chunk_fades: &ChunkFadeTracker,
        world_time_ticks: u64,
        main_camera: &Camera,
    ) {
        let Some((shallowest, deepest)) = portal_depth_bounds(&self.seamless_portal_configs) else {
            self.portal_targets.clear();
            return;
        };
        self.ensure_seamless_portal_pass(size.0, size.1);
        self.ensure_portal_targets(size.0, size.1);
        let clear_rgb = srgb_rgb_to_linear(sky.fog_rgb);
        for level in (shallowest..=deepest).rev() {
            for index in 0..self.seamless_portal_configs.len() {
                let config = self.seamless_portal_configs[index];
                if config.depth != level {
                    continue;
                }
                let view = self.portal_targets[index].view.clone();
                self.write_frame_uniforms_with_view_proj(
                    &config.camera,
                    config.view_proj,
                    sky.fog_rgb,
                    sky.fog_start,
                    sky.fog_end,
                    world_time_ticks,
                );
                let mut portal_encoder =
                    self.ctx
                        .device
                        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("portal-destination-world"),
                        });
                self.encode_composed_world(
                    &mut portal_encoder,
                    &ComposedWorldTarget {
                        view: &view,
                        format: self.target_format,
                        size,
                        view_proj: config.view_proj,
                        camera: config.camera,
                        clear_rgb,
                        chunk_fades,
                        camera_position: config.camera.position,
                        focal_y_px: camera_focal_y_px(&config.camera, size.1),
                        world_time_ticks,
                        record_live_maps: false,
                        subworld_dim: config.subworld_dim,
                    },
                );
                self.ctx.queue.submit([portal_encoder.finish()]);
            }
            // Level `level`'s children are already rendered and recursively
            // composited, so folding them in now is the last step needed to
            // make this level show a portal-inside-a-portal.
            if level >= deepest {
                continue;
            }
            for index in 0..self.seamless_portal_configs.len() {
                if self.seamless_portal_configs[index].depth != level {
                    continue;
                }
                let view = self.portal_targets[index].view.clone();
                let mut composite_encoder =
                    self.ctx
                        .device
                        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("portal-nested-composite"),
                        });
                self.encode_portal_group_masked_composite(
                    &mut composite_encoder,
                    &view,
                    PortalGroupSelect::Children {
                        parent: index,
                        depth: level.saturating_add(1),
                    },
                );
                self.ctx.queue.submit([composite_encoder.finish()]);
            }
        }
        self.write_frame_uniforms(
            main_camera,
            size.0.max(1) as f32 / size.1.max(1) as f32,
            sky.fog_rgb,
            sky.fog_start,
            sky.fog_end,
            world_time_ticks,
        );
    }

    /// Stencil-mask the shallowest level's apertures, then composite their
    /// destination views through those masks onto `view`. Runs AFTER the main
    /// composed pass; the stencil attachment is the dedicated
    /// `Depth24PlusStencil8` mask (the frame depth stays `Depth32Float`, so
    /// the composite cannot depth-test against the main scene — the aperture
    /// silhouette is the only mask applied). Deeper levels never reach this
    /// target: they were folded into their parent's destination image by
    /// [`Self::encode_seamless_portal_destination_passes`].
    pub(in crate::renderer) fn encode_seamless_portal_masked_passes(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        size: (u32, u32),
    ) {
        let Some((shallowest, _)) = portal_depth_bounds(&self.seamless_portal_configs) else {
            return;
        };
        self.ensure_seamless_portal_pass(size.0, size.1);
        self.encode_portal_group_masked_composite(
            encoder,
            view,
            PortalGroupSelect::Root { depth: shallowest },
        );
    }

    /// Stencil-mask one composite group's apertures, then draw their
    /// destination views through those masks onto `target_view`.
    ///
    /// The stencil block is a fixed 8-slot stack value and every bind group is
    /// pre-allocated, so a group costs no heap: an empty group encodes no pass
    /// at all. The closing-rift uniform rides whichever gate in the group
    /// carries the staged [`ClosingRiftEffect`], so a group with no one-way
    /// seal renders the plain full-frame portal image.
    fn encode_portal_group_masked_composite(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target_view: &wgpu::TextureView,
        select: PortalGroupSelect,
    ) {
        let Some(pass) = self.seamless_portal_pass.as_ref() else {
            return;
        };
        let count = self
            .seamless_portal_configs
            .iter()
            .filter(|config| portal_group_matches(select, config))
            .count()
            .min(MAX_SEAMLESS_PORTAL_GATES);
        if count == 0 {
            return;
        }
        let mut block = PortalPassUniformBlock {
            header: [count as u32, 0, 0, 0],
            gates: std::array::from_fn(|_| PortalGateUniformGpu {
                view_proj: [[0.0; 4]; 4],
                camera_pos: [0.0; 4],
                aperture: [0.0; 8],
                params: [0.0; 4],
            }),
        };
        let mut rift = PortalRiftUniformGpu::default();
        for (slot, config) in self
            .seamless_portal_configs
            .iter()
            .filter(|config| portal_group_matches(select, config))
            .take(count)
            .enumerate()
        {
            block.gates[slot] = portal_gate_uniform(config);
            if let Some(effect) = self.seamless_portal_closing_rift.as_ref() {
                if effect.gate_id() == config.gate_id {
                    rift = pack_portal_rift_uniform(Some(effect), &config.aperture_ndc);
                }
            }
        }
        self.ctx
            .queue
            .write_buffer(&pass.stencil_uniforms, 0, bytemuck::bytes_of(&block));
        self.ctx
            .queue
            .write_buffer(&pass.rift_uniforms, 0, bytemuck::bytes_of(&rift));
        {
            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("portal-stencil-mask"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &pass.stencil_view,
                    depth_ops: None,
                    stencil_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0),
                        store: wgpu::StoreOp::Store,
                    }),
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            rp.set_pipeline(&pass.stencil_pipeline);
            rp.set_bind_group(0, &pass.stencil_bind_group, &[]);
            for group_slot in 0..count {
                rp.set_stencil_reference(group_slot as u32 + 1);
                rp.draw(0..6, group_slot as u32..group_slot as u32 + 1);
            }
        }
        {
            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("portal-composite"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &pass.stencil_view,
                    depth_ops: None,
                    stencil_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            rp.set_pipeline(&pass.composite_pipeline);
            let mut slot = 0usize;
            for (index, config) in self.seamless_portal_configs.iter().enumerate() {
                if slot >= count {
                    break;
                }
                if !portal_group_matches(select, config) {
                    continue;
                }
                if let Some(target) = self.portal_targets.get(index) {
                    rp.set_stencil_reference(slot as u32 + 1);
                    rp.set_bind_group(0, &target.bind_group, &[]);
                    rp.draw(0..3, 0..1);
                }
                slot += 1;
            }
        }
    }
}
