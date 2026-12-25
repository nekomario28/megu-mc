// SPDX-License-Identifier: LGPL-3.0-or-later
//! The window post chain: HDR/volumetric, menu blur, entity outline,
//! sharpen upscale, and the preset-blind post plan.

use super::*;

// ---------------------------------------------------------------------------
// W8 live post chain: MenuBlur / entity_outline / HDR+volumetric staging
// ---------------------------------------------------------------------------

impl GpuRenderer {
    /// Tune the `MeguNatural` HDR grade (`High`/`Ultra` presets and the host's
    /// exposure/bloom sliders) instead of running
    /// [`HdrTonemapConfig::default`] forever.
    ///
    /// Dirty-checked: an unchanged publish keeps the built pipeline, a changed
    /// one drops it so the next `MeguNatural` frame rebuilds against the new
    /// grade (the stages are lazy, so an untouched renderer pays nothing).
    pub fn set_hdr_tonemap_config(&mut self, config: HdrTonemapConfig) {
        if self.hdr_config == config {
            return;
        }
        self.hdr_config = config;
        self.hdr_pipeline = None;
    }

    /// SCR-BG-1 gate (`GameRenderer.processBlurEffect`): the window sets
    /// `active` only while a non-HUD GUI screen is open and `radius` is
    /// the `menu_background_blurriness` value. `radius == 0` or
    /// `active == false` costs nothing — the world renders straight to
    /// the surface.
    pub fn set_menu_blur(&mut self, active: bool, radius: u32) {
        self.menu_blur_active = active;
        self.menu_blur_radius = radius;
    }

    /// Live glowing-entity count from the session. `> 0` runs the
    /// `entity_outline` post chain once per composed frame; `0` keeps
    /// the chain (and its offscreen round-trip) completely idle.
    pub fn set_glowing_entity_count(&mut self, count: usize) {
        self.glowing_entity_count = count;
    }

    /// The count [`Self::set_glowing_entity_count`] last published — the
    /// staged glowing set the `entity_outline` chain is armed for.
    pub fn glowing_entity_count(&self) -> usize {
        self.glowing_entity_count
    }

    /// Which post stages this frame needs — computed once per
    /// [`Self::render_to_view_with_env_and_rain`] before the world
    /// encode so `PostFxGpu` exists before `src` is rendered into.
    pub(in crate::renderer) fn post_frame_plan(&self) -> PostFramePlan {
        post_frame_plan_for(
            self.visual_style,
            self.menu_blur_active,
            self.menu_blur_radius,
            self.glowing_entity_count,
        )
    }

    /// Lazily build/rebuild the shared post-fx targets at `size`, allocating
    /// the optional HDR target only when `plan` requires it.
    pub(in crate::renderer) fn ensure_post_fx(&mut self, width: u32, height: u32, plan: PostFramePlan) {
        let size = (width.max(1), height.max(1));
        match &mut self.post_fx {
            Some(fx) => {
                fx.ensure_size(
                    &self.ctx.device,
                    self.target_format,
                    size,
                    self.ctx.pipeline_cache(),
                    plan.hdr,
                );
            }
            None => {
                self.post_fx = Some(PostFxGpu::new(
                    &self.ctx.device,
                    self.target_format,
                    size,
                    self.ctx.pipeline_cache(),
                    plan.hdr,
                ));
            }
        }
    }

    /// Lazily build the SCR-BG-1 [`MenuBlur`] for `OFFSCREEN_FORMAT`
    /// targets; software rasterizers get the halved-radius contract.
    fn ensure_menu_blur(&mut self) {
        if self.menu_blur.is_none() {
            self.menu_blur = Some(MenuBlur::new(
                &self.ctx.device,
                OFFSCREEN_FORMAT,
                adapter_is_software_fallback(self.ctx.report.device_type),
                self.ctx.pipeline_cache(),
            ));
        }
    }

    /// Lazily compile the `entity_outline` chain, then resize its own
    /// ping-pong targets in place when the frame size changes — the runtime
    /// owns the size, so a resize reallocates textures instead of reparsing
    /// the document and recompiling WGSL. Returns `false` (and latches) when
    /// the embedded vanilla document fails to parse/validate — a broken chain
    /// must never kill the frame loop.
    fn ensure_entity_outline(&mut self, width: u32, height: u32) -> bool {
        let size = (width.max(1), height.max(1));
        if self.entity_outline_failed {
            return false;
        }
        if let Some(runtime) = self.entity_outline.as_mut() {
            if runtime.size() == size {
                return true;
            }
            return match runtime.resize(&self.ctx.device, &self.ctx.queue, size.0, size.1) {
                Ok(()) => true,
                Err(err) => {
                    eprintln!("megu-client-gpu: entity_outline post chain resize failed: {err}");
                    self.entity_outline_failed = true;
                    false
                }
            };
        }
        let built = PostChainSpec::parse("entity_outline", VANILLA_ENTITY_OUTLINE_POST_JSON)
            .and_then(|spec| {
                PostChainRuntime::new(
                    &self.ctx.device,
                    &self.ctx.queue,
                    &spec,
                    &ProgramSpec::vanilla_defaults(),
                    size.0,
                    size.1,
                    OFFSCREEN_FORMAT,
                    self.ctx.pipeline_cache(),
                )
            });
        match built {
            Ok(runtime) => {
                self.entity_outline = Some(runtime);
                true
            }
            Err(err) => {
                eprintln!("megu-client-gpu: entity_outline post chain disabled: {err}");
                self.entity_outline_failed = true;
                false
            }
        }
    }

    /// Lazily build the `MeguNatural` HDR/volumetric stages. Only ever
    /// called while [`Self::visual_style`] is `MeguNatural`.
    fn ensure_megu_natural_stages(&mut self, width: u32, height: u32) {
        if self.hdr_pipeline.is_none() {
            self.hdr_pipeline = Some(HdrPostPipeline::new(
                &self.ctx.device,
                self.hdr_config,
                self.ctx.pipeline_cache(),
            ));
        }
        let size = (width.max(1), height.max(1));
        if self.volumetric_size != size {
            self.volumetric_pass = Some(VolumetricLightPass::new(
                &self.ctx.device,
                size.0,
                size.1,
                HDR_INPUT_FORMAT,
                self.ctx.pipeline_cache(),
            ));
            self.volumetric_size = size;
        }
    }

    /// Report the volumetric fallback instead of dropping it silently.
    ///
    /// Shafts and water caustics march the cascade arrays, so a
    /// `MeguNatural` frame with no shadow map — `Shadows: Off`, or a GPU that
    /// rejected every map-backed preset — cannot run them. That is a visible
    /// feature loss, so it becomes an observable one-shot notice on the state
    /// *transition* (never a per-frame write): leaving and re-entering the
    /// state re-arms it, and `Vanilla` clears the latch.
    pub(in crate::renderer) fn note_volumetric_shadow_requirement(&mut self) {
        let missing =
            self.visual_style == VisualStylePreset::MeguNatural && self.shadow.is_none();
        if missing == self.volumetric_shadow_missing {
            return;
        }
        self.volumetric_shadow_missing = missing;
        if missing {
            self.notice = Some(
                "MeguNatural volumetric shafts and caustics need a shadow map: raise Shadows above Off to enable them"
                    .to_owned(),
            );
        }
    }

    /// Live [`VolumetricFrame`] assembled from this frame's stable
    /// shadow uniforms + camera — the same CSM matrices, sun vector and
    /// camera basis the lit passes consume, so shafts can never disagree
    /// with the shadow maps they march against.
    pub(in crate::renderer) fn volumetric_frame(
        &self,
        camera: &Camera,
        world_time_ticks: u64,
        aspect: f32,
    ) -> VolumetricFrame {
        let mut frame = VolumetricFrame {
            config: VolumetricLightConfig::for_visual_style(self.visual_style),
            ..VolumetricFrame::default()
        };
        frame.camera_pos = camera.position;
        frame.forward = camera.forward_vector();
        frame.right = camera.right_vector();
        frame.up = camera.up_vector();
        let fov_y = camera.fov_deg.to_radians() * 0.5;
        frame.tan_half_fov_y = fov_y.tan();
        frame.tan_half_fov_x = frame.tan_half_fov_y * aspect.max(0.01);
        frame.time_sec = world_time_ticks as f32 / 20.0;
        if let Some(stable) = &self.frame_stable_shadow {
            let u = &stable.uniforms;
            frame.light_view_proj = u.light_view_proj;
            frame.sun_direction = [u.sun_direction[0], u.sun_direction[1], u.sun_direction[2]];
            frame.sun_color_rgb = [u.sun_color[0], u.sun_color[1], u.sun_color[2]];
            // `sun_intensity` stays at the `VolumetricFrame` default
            // until `frame_sky` below supplies the live atmosphere value —
            // `sun_color.w` is not an intensity lane.
            frame.cascade_count = self
                .shadow
                .as_ref()
                .map_or(1, |s| s.config.cascade_count)
                .clamp(1, 3);
            frame.shadow_resolution = self
                .shadow
                .as_ref()
                .map_or(1024.0, |s| s.config.map_resolution as f32);
            frame.cascade_splits = [u.cascade_splits[0], u.cascade_splits[1]];
        }
        if let Some(sky) = &self.frame_sky {
            frame.sun_intensity = sky.atmosphere.sun_intensity.max(0.0);
            // W11 opt-in hybrid cubic clouds: the drifting deck's
            // ground-shadow field softly attenuates the same sun term the
            // god-ray march reads. Disabled — or a `0` coverage — returns
            // exactly `1.0`, so `Vanilla` stays bit-identical.
            if self.hybrid_cubic_clouds {
                frame.sun_intensity *= sample_cloud_shadow_attenuation_with(
                    self.hybrid_cloud_params,
                    [camera.position[0], camera.position[2]],
                    frame.time_sec,
                    self.cloud_shadow_coverage(),
                );
            }
            // Cave mist gate: the atmosphere's own "inside a medium"
            // factor (`depth_tint_strength` is 0 in dry air) OR-ed with
            // the window's live sky-light enclosure probe, so walking
            // into a dark cave with a skylight opens mist (and the HDR
            // auto-exposure sees the same dark frame) without waiting on
            // the sky model to notice.
            frame.cave_amount = sky
                .atmosphere
                .depth_tint_strength
                .max(self.world_env_cave_amount)
                .clamp(0.0, 1.0);
        }
        // Zero-cost dry-land guard: disable underwater caustics unless the
        // camera is actually submerged in water.
        if self.world_env_camera_fluid != crate::atmosphere::CameraFluid::Water {
            frame.caustics.strength = 0.0;
        }
        frame
    }

    /// Run the post stages between the offscreen world image and the
    /// surface: HDR ingest + volumetric shafts + AgX/bloom tonemap
    /// (`MeguNatural`), the `entity_outline` chain overlay, SCR-BG-1
    /// menu blur, then the present blit onto `view`. `MenuBlur`,
    /// `HdrPostPipeline` and `PostChainRuntime::run` submit their own
    /// encoders internally — call order IS submission order, so this
    /// function is invoked only after the world encoder has been
    /// submitted.
    pub(in crate::renderer) fn encode_window_post_chain(
        &mut self,
        view: &wgpu::TextureView,
        size: (u32, u32),
        world_time_ticks: u64,
    ) {
        let plan = self.post_frame;
        debug_assert!(plan.offscreen);
        let (width, height) = (size.0.max(1), size.1.max(1));
        if plan.hdr {
            self.ensure_megu_natural_stages(width, height);
            // Shafts/caustics ride the cascade arrays; say so once when the
            // frame cannot run them instead of dropping the effect silently.
            self.note_volumetric_shadow_requirement();
        }
        if plan.blur {
            self.ensure_menu_blur();
        }
        let outline_ready = plan.outline && self.ensure_entity_outline(width, height);
        self.ensure_post_fx(width, height, plan);
        if self.post_fx.is_none() {
            // `ensure_post_fx` just built the stages; a frame without them
            // is reported instead of asserted.
            self.notice = Some("post stages unavailable for this frame".to_owned());
            return;
        }
        let Some(post_fx) = self.post_fx.as_ref() else {
            return;
        };

        // Stage 1: world -> HDR ingest (+ volumetric shafts) under
        // MeguNatural, else world -> LDR copy.
        let src_view = post_fx.src_view.clone();
        let src_bg = post_fx.bind_group(&self.ctx.device, &src_view);
        {
            let mut encoder =
                self.ctx
                    .device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("post-fx-ingest"),
                    });
            if plan.hdr {
                if let (Some(hdr_view), Some(to_hdr_pipeline)) = (
                    post_fx.hdr_view.as_ref().cloned(),
                    post_fx.to_hdr_pipeline.as_ref(),
                ) {
                    {
                        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("post-fx-to-hdr"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: &hdr_view,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                    store: wgpu::StoreOp::Store,
                                },
                                depth_slice: None,
                            })],
                            depth_stencil_attachment: None,
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                        pass.set_pipeline(to_hdr_pipeline);
                        pass.set_bind_group(0, &src_bg, &[]);
                        pass.draw(0..3, 0..1);
                    }
                    // CSM god-rays need the shadow arrays + live depth; the
                    // pass early-outs on an inert config, and `shadow` is
                    // `Some` whenever `prepare_shadow` enabled cascades.
                    if let (Some(volumetric), Some(shadow)) =
                        (self.volumetric_pass.as_ref(), self.shadow.as_ref())
                    {
                        let depth_view = self.depth_view.as_ref().expect("depth ensured");
                        let camera = self.window_camera.get().expect("window camera set");
                        let aspect = width as f32 / height as f32;
                        let frame = self.volumetric_frame(&camera, world_time_ticks, aspect);
                        volumetric.encode_with_clip_planes(
                            &self.ctx.device,
                            &mut encoder,
                            &self.ctx.queue,
                            &frame,
                            &shadow.array_view,
                            &shadow.compare_sampler,
                            depth_view,
                            &hdr_view,
                            wgpu::LoadOp::Load,
                            camera.near,
                            camera.far,
                        );
                    }
                }
            } else {
                let ldr_a_view = post_fx.ldr_a_view.clone();
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("post-fx-to-ldr"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &ldr_a_view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&post_fx.to_ldr_pipeline);
                pass.set_bind_group(0, &src_bg, &[]);
                pass.draw(0..3, 0..1);
            }
            self.ctx.queue.submit([encoder.finish()]);
        }

        // Stage 2 (MeguNatural): AgX + auto-exposure + dual-Kawase bloom
        // HDR -> LDR. `apply` submits internally (histogram dispatch plus
        // the composite encoder), which is why this stage sits between
        // submits; its histogram readback is pipelined through
        // `map_async` and never parks the render thread.
        if plan.hdr {
            if let Some(hdr_view) = post_fx.hdr_view.as_ref().cloned() {
                let ldr_a_view = post_fx.ldr_a_view.clone();
                let dt = self
                    .last_render_instant
                    .map(|t| t.elapsed().as_secs_f32())
                    .unwrap_or(1.0 / 60.0)
                    .clamp(0.0, 0.5);
                if let Some(hdr) = self.hdr_pipeline.as_mut() {
                    if let Err(err) = hdr.apply(
                        &self.ctx.device,
                        &self.ctx.queue,
                        &hdr_view,
                        (width, height),
                        &ldr_a_view,
                        (width, height),
                        dt,
                    ) {
                        self.notice = Some(format!("HDR post chain failed: {err}"));
                    }
                }
            }
        }

        // Stage 3: `entity_outline` chain, executed GPU-resident — the chain
        // draws into its own ping-pong targets and its final outtarget is
        // alpha-blended straight onto the LDR image (before blur, matching
        // vanilla's in-framebuffer composite). No staging buffer, no
        // `map_async`, no `device.poll`: a glowing entity costs the chain's
        // passes, never a full-screen round trip to the CPU. The chain
        // consumes the staged silhouette mask as `final`; a missing or
        // mis-sized mask supplies no input at all, which the chain clears to
        // transparent — an all-zero Sobel field composites as nothing, so the
        // frame is unchanged and no zero-filled 8 MiB upload is needed.
        if outline_ready {
            let mask_len = (width * height * 4) as usize;
            let outline_input;
            let inputs: &[PostChainInput<'_>] = match &self.entity_outline_mask {
                Some((mw, mh, rgba)) if *mw == width && *mh == height && rgba.len() == mask_len => {
                    outline_input = [PostChainInput {
                        target: "final",
                        rgba: rgba.as_slice(),
                    }];
                    &outline_input
                }
                _ => &[],
            };
            let device = &self.ctx.device;
            if let Some(runtime) = self.entity_outline.as_ref() {
                match runtime.run_resident(device, &self.ctx.queue, inputs) {
                    Ok(()) => {
                        if let Some(output_view) = runtime.output_view().cloned() {
                            let ldr_a_view = post_fx.ldr_a_view.clone();
                            let outline_bg = post_fx.bind_group(device, &output_view);
                            let mut encoder = device.create_command_encoder(
                                &wgpu::CommandEncoderDescriptor {
                                    label: Some("post-fx-outline"),
                                },
                            );
                            let mut pass =
                                encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                    label: Some("post-fx-outline-overlay"),
                                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                        view: &ldr_a_view,
                                        resolve_target: None,
                                        ops: wgpu::Operations {
                                            load: wgpu::LoadOp::Load,
                                            store: wgpu::StoreOp::Store,
                                        },
                                        depth_slice: None,
                                    })],
                                    depth_stencil_attachment: None,
                                    timestamp_writes: None,
                                    occlusion_query_set: None,
                                    multiview_mask: None,
                                });
                            pass.set_pipeline(&post_fx.overlay_pipeline);
                            pass.set_bind_group(0, &outline_bg, &[]);
                            pass.draw(0..3, 0..1);
                            drop(pass);
                            self.ctx.queue.submit([encoder.finish()]);
                        }
                    }
                    Err(err) => {
                        self.notice = Some(format!("entity_outline post chain failed: {err}"));
                    }
                }
            }
        }

        // Stage 4: SCR-BG-1 menu blur, LDR A -> LDR B (its own submit).
        let mut present_view = post_fx.ldr_a_view.clone();
        if plan.blur {
            if let Some(blur) = self.menu_blur.as_mut() {
                blur.set_blurriness(self.menu_blur_radius as f32);
                let input = post_fx.ldr_a_view.clone();
                let output = post_fx.ldr_b_view.clone();
                if let Err(err) = blur.apply(
                    &self.ctx.device,
                    &self.ctx.queue,
                    &input,
                    (width, height),
                    &output,
                    (width, height),
                ) {
                    self.notice = Some(format!("menu blur failed: {err}"));
                } else {
                    present_view = output;
                }
            }
        }

        // Stage 5: present LDR -> surface.
        let present_bg = post_fx.bind_group(&self.ctx.device, &present_view);
        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("post-fx-present"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("post-fx-present"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&post_fx.present_pipeline);
            pass.set_bind_group(0, &present_bg, &[]);
            pass.draw(0..3, 0..1);
        }
        // Deferred first-person viewmodel draw: under `plan.hdr`, the
        // viewmodel is skipped during the world pass so volumetric godrays
        // (which march world depth, not viewmodel depth) cannot bleed over
        // the held hand/item, and drawn here onto the surface `view` in
        // `self.target_format` after HDR tonemapping.
        if plan.hdr && !self.title_panorama_active {
            let aspect = width.max(1) as f32 / height.max(1) as f32;
            self.encode_viewmodels(
                &mut encoder,
                view,
                self.target_format,
                width,
                height,
                aspect,
                true,
            );
        }
        self.ctx.queue.submit([encoder.finish()]);
    }

    /// `MEGU_SPATIAL_SHARPEN_WGSL` resources, created on first sub-native
    /// upscale (`render_scale < Native100`).
    fn ensure_sharpen(&mut self) -> &SharpenGpu {
        if self.sharpen.is_none() {
            let device = &self.ctx.device;
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("sharpen-layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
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
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("sharpen-pipeline-layout"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("spatial-sharpen"),
                source: wgpu::ShaderSource::Wgsl(MEGU_SPATIAL_SHARPEN_WGSL.into()),
            });
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("spatial-sharpen"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    ..Default::default()
                },
                depth_stencil: None,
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
            let uniform = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("sharpen-uniform"),
                // SharpenUniforms.texel_strength: vec4<f32>.
                size: 16,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.sharpen = Some(SharpenGpu {
                pipeline,
                bind_group_layout: layout,
                uniform,
            });
        }
        self.sharpen.as_ref().expect("sharpen ensured")
    }

    /// Fullscreen `MEGU_SPATIAL_SHARPEN_WGSL` upscale: 5-tap edge-adaptive
    /// sharpen of `scaled_target` onto `view` at native size.
    pub(in crate::renderer) fn encode_sharpen_upscale(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        scaled_size: (u32, u32),
    ) {
        self.ensure_sharpen();
        let Some(sharpen) = self.sharpen.as_ref() else {
            return;
        };
        let Some(target) = self.scaled_target.as_mut() else {
            return;
        };
        if target.sharpen_bg.is_none() {
            target.sharpen_bg = Some(self.ctx.device.create_bind_group(
                &wgpu::BindGroupDescriptor {
                    label: Some("sharpen-bind-group"),
                    layout: &sharpen.bind_group_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: sharpen.uniform.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&target.view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Sampler(&target.sampler),
                        },
                    ],
                },
            ));
        }
        let texel = [
            1.0 / scaled_size.0.max(1) as f32,
            1.0 / scaled_size.1.max(1) as f32,
            0.6,
            0.25,
        ];
        self.ctx
            .queue
            .write_buffer(&sharpen.uniform, 0, bytemuck::cast_slice(&texel));
        let Some(bg) = target.sharpen_bg.as_ref() else {
            return;
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("spatial-sharpen-upscale"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&sharpen.pipeline);
        pass.set_bind_group(0, bg, &[]);
        pass.draw(0..3, 0..1);
    }
}
