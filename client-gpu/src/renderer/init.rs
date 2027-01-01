// SPDX-License-Identifier: LGPL-3.0-or-later
//! `GpuRenderer::new` — device bring-up, pipeline assembly, and the
//! initial uniform/bind-group wiring for a fresh renderer.

use super::*;

impl GpuRenderer {
    /// Build all pipelines against `target_format` on `ctx`.
    pub fn new(ctx: GpuDevice, target_format: wgpu::TextureFormat) -> Self {
        // Cloned handle: `ctx` moves into `Self` below while the pipeline
        // descriptors below still need `Option<&PipelineCache>`.
        let pipeline_cache = ctx.pipeline_cache.clone();
        let frame_ubo = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frame-uniforms"),
            size: std::mem::size_of::<FrameUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let section_ubo = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("section-uniforms"),
            size: std::mem::size_of::<SectionUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let frame_layout = ctx
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("terrain-frame-layout"),
                entries: &[uniform_entry(0), uniform_entry(1)],
            });
        let frame_bind_group = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("terrain-frame-bind-group"),
            layout: &frame_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: frame_ubo.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: section_ubo.as_entire_binding(),
                },
            ],
        });
        let pipeline_layout = ctx
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("terrain-pipeline-layout"),
                bind_group_layouts: &[Some(&frame_layout)],
                immediate_size: 0,
            });
        // Group 0 of every region-arena pipeline: `{frame uniform, section
        // uniform, 8-byte quad records}`. Region arenas build their single
        // bind group from this layout, and the indexed and vertex-pulled
        // region pipelines both declare it, so one bind serves both lanes.
        let region_layout = ctx
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("region-arena-layout"),
                entries: &[
                    uniform_entry(0),
                    uniform_entry(1),
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::VERTEX,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: wgpu::BufferSize::new(QUAD8B_BYTES as u64),
                        },
                        count: None,
                    },
                ],
            });
        let region_pipeline_layout =
            ctx.device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("region-terrain-pipeline-layout"),
                    bind_group_layouts: &[Some(&region_layout)],
                    immediate_size: 0,
                });

        let terrain_pipeline = Self::build_terrain_pipeline(
            &ctx.device,
            &pipeline_layout,
            target_format,
            false,
            pipeline_cache.as_ref(),
        );
        let translucent_pipeline = Self::build_terrain_pipeline(
            &ctx.device,
            &pipeline_layout,
            target_format,
            true,
            pipeline_cache.as_ref(),
        );
        let terrain_region_pipeline = Self::build_terrain_region_pipeline(
            &ctx.device,
            &region_pipeline_layout,
            target_format,
            pipeline_cache.as_ref(),
        );
        let quad8b_region_pipeline = Self::build_terrain_region_quad8b_pipeline(
            &ctx.device,
            &region_pipeline_layout,
            target_format,
            pipeline_cache.as_ref(),
        );
        let empty_vertex_buffer = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("empty-vertex"),
            size: 16,
            usage: wgpu::BufferUsages::VERTEX,
            mapped_at_creation: false,
        });
        let empty_index_buffer = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("empty-index"),
            size: 16,
            usage: wgpu::BufferUsages::INDEX,
            mapped_at_creation: false,
        });

        let ui_layout = ctx
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("ui-layout"),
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
                ],
            });
        let ui_pipeline_layout =
            ctx.device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("ui-pipeline-layout"),
                    bind_group_layouts: &[Some(&ui_layout)],
                    immediate_size: 0,
                });
        let ui_module = ctx
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("ui-blit"),
                source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(crate::UI_BLIT_WGSL)),
            });
        let ui_pipeline = ctx
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("ui-blit-pipeline"),
                layout: Some(&ui_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &ui_module,
                    entry_point: Some("ui_blit_vs"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: None,
                    ..wgpu::PrimitiveState::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &ui_module,
                    entry_point: Some("ui_blit_fs"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target_format,
                        blend: Some(ALPHA_BLEND),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: pipeline_cache.as_ref(),
            });
        let ui_sampler = ctx
            .device
            .create_sampler(&pixel_art_sampler(wgpu::AddressMode::ClampToEdge));
        // GPU UI quad path: `UI_QUAD_WGSL` + the static built-in font atlas
        // uploaded once — `update_ui_mesh` only rewrites the small dynamic
        // vertex/index buffers and the screen-size uniform.
        let ui_quad_layout =
            ctx.device
                .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("ui-quad-layout"),
                    entries: &[
                        uniform_entry(0),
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
                        wgpu::BindGroupLayoutEntry {
                            binding: 3,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Texture {
                                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                                view_dimension: wgpu::TextureViewDimension::D2,
                                multisampled: false,
                            },
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: 4,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: 5,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Texture {
                                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                                view_dimension: wgpu::TextureViewDimension::D2,
                                multisampled: false,
                            },
                            count: None,
                        },
                    ],
                });
        let ui_quad_pipeline_layout =
            ctx.device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("ui-quad-pipeline-layout"),
                    bind_group_layouts: &[Some(&ui_quad_layout)],
                    immediate_size: 0,
                });
        let ui_quad_module = ctx
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("ui-quad"),
                source: wgpu::ShaderSource::Wgsl(Cow::Owned(ui_quad_wgsl(target_format))),
            });
        let ui_quad_pipeline = ctx
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("ui-quad-pipeline"),
                layout: Some(&ui_quad_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &ui_quad_module,
                    entry_point: Some("vs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[Some(UI_QUAD_VERTEX_LAYOUT)],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: None,
                    ..wgpu::PrimitiveState::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &ui_quad_module,
                    entry_point: Some("fs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target_format,
                        blend: Some(ALPHA_BLEND),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: pipeline_cache.as_ref(),
            });
        // Vanilla `Gui.renderCrosshair` uses invert blending
        // (`ONE_MINUS_DST_COLOR` / `ONE_MINUS_SRC_COLOR`, alpha `ONE` / `ZERO`)
        // so the crosshair stays readable over both dark and bright scenes.
        let ui_quad_invert_pipeline =
            ctx.device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("ui-quad-invert-pipeline"),
                    layout: Some(&ui_quad_pipeline_layout),
                    vertex: wgpu::VertexState {
                        module: &ui_quad_module,
                        entry_point: Some("vs_main"),
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                        buffers: &[Some(UI_QUAD_VERTEX_LAYOUT)],
                    },
                    primitive: wgpu::PrimitiveState {
                        topology: wgpu::PrimitiveTopology::TriangleList,
                        cull_mode: None,
                        ..wgpu::PrimitiveState::default()
                    },
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: &ui_quad_module,
                        entry_point: Some("fs_main"),
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: target_format,
                            blend: Some(wgpu::BlendState {
                                color: wgpu::BlendComponent {
                                    src_factor: wgpu::BlendFactor::OneMinusDst,
                                    dst_factor: wgpu::BlendFactor::OneMinusSrc,
                                    operation: wgpu::BlendOperation::Add,
                                },
                                alpha: wgpu::BlendComponent {
                                    src_factor: wgpu::BlendFactor::Zero,
                                    dst_factor: wgpu::BlendFactor::One,
                                    operation: wgpu::BlendOperation::Add,
                                },
                            }),
                            write_mask: wgpu::ColorWrites::COLOR,
                        })],
                    }),
                    multiview_mask: None,
                    cache: pipeline_cache.as_ref(),
                });
        let ui_quad_uniform = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ui-quad-uniform"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let font_sheet = font_atlas();
        let ui_font_texture = create_linear_data_texture(
            &ctx.device,
            "ui-font-atlas",
            font_sheet.width,
            font_sheet.height,
            1,
        );
        write_rgba8_subresource(
            &ctx.queue,
            ui_font_texture.as_image_copy(),
            ui_font_texture.size(),
            &font_sheet.rgba,
        );
        let ui_font_view = ui_font_texture.create_view(&wgpu::TextureViewDescriptor::default());
        // Vanilla's glyph atlas is *not* linearly filtered. `FontTexture` never
        // sets a filter, but every text render type is built as
        // `TextureStateShard(location, blur = false, mipmap = false)`
        // (`geu`/`gfh.E(ResourceLocation)` in the reference jar), and
        // `AbstractTexture.setFilter(false, false)` writes `GL_NEAREST` to both
        // `TEXTURE_MIN_FILTER` and `TEXTURE_MAG_FILTER`. The atlas also has a
        // single level (`prepareImage(.., 0, 256, 256)` = `MAX_LEVEL = 0`), so
        // vanilla text magnifies and minifies with nearest-texel sampling
        // exactly like this sampler — the icon and GUI-sprite atlases share it
        // and are nearest in vanilla too.
        let ui_font_sampler = ctx
            .device
            .create_sampler(&pixel_art_sampler(wgpu::AddressMode::ClampToEdge));
        // 1×1 transparent placeholder bound until `upload_item_icon_atlas`
        // lands the real packed atlas — icon quads sample transparent and
        // the tessellator's fallback swatch stays on top.
        let ui_icon_texture =
            create_srgb_color_texture(&ctx.device, "ui-icon-atlas-placeholder", 1, 1, 1);
        write_rgba8_subresource(
            &ctx.queue,
            ui_icon_texture.as_image_copy(),
            ui_icon_texture.size(),
            &[0; 4],
        );
        let ui_icon_view = ui_icon_texture.create_view(&wgpu::TextureViewDescriptor::default());
        // 1×1 transparent placeholder bound until `upload_gui_sprite_atlas`
        // lands the decoded vanilla `widget/*` atlas — `Sprite` quads then
        // sample real chrome; the vector bevels never touch this texture.
        let ui_sprite_texture =
            create_srgb_color_texture(&ctx.device, "ui-sprite-atlas-placeholder", 1, 1, 1);
        write_rgba8_subresource(
            &ctx.queue,
            ui_sprite_texture.as_image_copy(),
            ui_sprite_texture.size(),
            &[0; 4],
        );
        let ui_sprite_view = ui_sprite_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let ui_quad_bind_group = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ui-quad-bind-group"),
            layout: &ui_quad_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: ui_quad_uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&ui_font_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&ui_font_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&ui_icon_view),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(&ui_font_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(&ui_sprite_view),
                },
            ],
        });
        let ui_quad_vertices = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ui-quad-vertices"),
            size: 4096,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let ui_quad_indices = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ui-quad-indices"),
            size: 4096,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let ui_quad = UiQuadGpu {
            pipeline: ui_quad_pipeline,
            invert_pipeline: ui_quad_invert_pipeline,
            bind_group: ui_quad_bind_group,
            uniform: ui_quad_uniform,
            _font_texture: ui_font_texture,
            _icon_texture: ui_icon_texture,
            icon_view: ui_icon_view,
            icon_atlas_bound: false,
            _sprite_texture: ui_sprite_texture,
            sprite_view: ui_sprite_view,
            sprite_atlas_bound: false,
            font_view: ui_font_view,
            font_sampler: ui_font_sampler,
            vertices: ui_quad_vertices,
            indices: ui_quad_indices,
            vertex_capacity: 4096,
            index_capacity: 4096,
            index_count: 0,
            sprite_quads: 0,
            icon_quads: 0,
            solid_quads: 0,
            crosshair_uv: None,
            crosshair_index_range: None,
        };
        let title_branding =
            TitleBrandingGpu::new(&ctx.device, &ctx.queue, ui_quad_layout.clone());
        let composite =
            Self::build_composite(&ctx, target_format, &frame_layout, &region_layout, &frame_ubo);
        let particle_instancing = composite.billboard.is_some();
        // Shared stand-in uniform + bind group for sections the composed
        // pass never draws directly (arena-resident opaque with no
        // translucent stream) — one allocation total, not one per section.
        let empty_section_uniform = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("empty-section-uniform"),
            size: std::mem::size_of::<SectionUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        ctx.queue.write_buffer(
            &empty_section_uniform,
            0,
            bytemuck::bytes_of(&SectionUniforms {
                origin: [0.0; 3],
                _pad0: 0.0,
                biome_tint: [1.0; 3],
                biome_tint_strength: 0.0,
                origin_i: [0; 3],
                _pad_origin_i: 0,
            }),
        );
        let empty_bind_group = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("empty-section-bind-group"),
            layout: &frame_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: frame_ubo.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: empty_section_uniform.as_entire_binding(),
                },
            ],
        });
        let debug_line_module = ctx
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("debug-line-shader"),
                source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(DEBUG_LINE_WGSL)),
            });
        let debug_line_layout =
            ctx.device
                .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("debug-line-uniform-layout"),
                    entries: &[wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<
                                DebugLineUniforms,
                            >()
                                as u64),
                        },
                        count: None,
                    }],
                });
        let debug_line_uniform = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("debug-line-uniform"),
            size: std::mem::size_of::<DebugLineUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let debug_line_uniform_bg = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("debug-line-uniform-bg"),
            layout: &debug_line_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: debug_line_uniform.as_entire_binding(),
            }],
        });
        let debug_hairline_uniform = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("debug-hairline-uniform"),
            size: std::mem::size_of::<DebugLineUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let debug_hairline_uniform_bg = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("debug-hairline-uniform-bg"),
            layout: &debug_line_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: debug_hairline_uniform.as_entire_binding(),
            }],
        });
        let debug_line_pipeline_layout =
            ctx.device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("debug-line-pipeline-layout"),
                    bind_group_layouts: &[
                        Some(&composite.lit_frame_layout),
                        Some(&debug_line_layout),
                    ],
                    immediate_size: 0,
                });
        let debug_line_pipeline =
            ctx.device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("debug-3d-lines"),
                    layout: Some(&debug_line_pipeline_layout),
                    vertex: wgpu::VertexState {
                        module: &debug_line_module,
                        entry_point: Some("debug_line_vs"),
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                        buffers: &[Some(DEBUG_LINE_VERTEX_LAYOUT)],
                    },
                    primitive: wgpu::PrimitiveState {
                        // Each segment is expanded into a screen-space quad by
                        // the vertex stage; no wgpu backend offers wide lines.
                        topology: DEBUG_LINE_TOPOLOGY,
                        cull_mode: None,
                        ..wgpu::PrimitiveState::default()
                    },
                    depth_stencil: Some(debug_line_depth_stencil()),
                    multisample: wgpu::MultisampleState::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: &debug_line_module,
                        entry_point: Some("debug_line_fs"),
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: target_format,
                            blend: Some(ALPHA_BLEND),
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    multiview_mask: None,
                    cache: pipeline_cache.as_ref(),
                });
        // Seed the non-visual strategy outputs at construction: the same
        // pure `select_compute_strategy` the live session runs, so the
        // upload-budget preset and mesh-worker hint match the session's
        // `compute_strategy` without a window-loop call site. The
        // universal profile additionally carries the GPU paradigm the
        // depth-store policy consults (`TileBasedTbdr` → depth discard).
        let profile = detect_universal_hardware_profile();
        let caps = profile.base;
        let seeded_strategy = select_compute_strategy(&caps);
        let (upload_budget, mesh_worker_threads) = strategy_upload_defaults(&seeded_strategy);
        // Transfer-layer sizing keyed by the detected memory topology x
        // RAM class — strictly bus parameters, never visual quality.
        let memory_footprint_class = profile.memory_class;
        let transfer_budget =
            TransferTopologyBudget::for_topology(seeded_strategy.memory, memory_footprint_class);
        let indirect_execution_supported = ctx
            .adapter
            .get_downlevel_capabilities()
            .flags
            .contains(wgpu::DownlevelFlags::INDIRECT_EXECUTION);
        // The baked-quad batch selects a section's metadata record with the
        // indirect argument's `first_instance`, which wgpu only accepts when
        // the device granted `INDIRECT_FIRST_INSTANCE`; multi-draw itself
        // needs `INDIRECT_EXECUTION`. Both are optional device features
        // (`optional_device_features`), so an adapter without them stages the
        // identical batch and submits it as one tight `draw()` per section.
        let baked_mdi_supported = indirect_execution_supported
            && ctx
                .device
                .features()
                .contains(wgpu::Features::INDIRECT_FIRST_INSTANCE);
        let staging_ring = UploadStagingRing::new(&ctx.device, &transfer_budget);
        // The shared static quad index buffer starts at one slab of the
        // canonical `[0,1,2,0,2,3]` pattern; `flush_region_arenas` grows
        // it geometrically past the largest referenced extent.
        let shared_quad_index_capacity = 384u32;
        let shared_quad_index_buffer = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("shared-quad-indices"),
            size: u64::from(shared_quad_index_capacity) * 4,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        ctx.queue.write_buffer(
            &shared_quad_index_buffer,
            0,
            bytemuck::cast_slice(&quad_index_pattern(shared_quad_index_capacity)),
        );
        // Low-core / cache-poor hosts: one background worker keeps
        // far-mesh generation off the render thread without letting the
        // pool compete for the few cores the render thread needs.
        let mesh_worker_threads = if caps.logical_cores <= 4
            || (caps.l3_cache_kib > 0 && caps.l3_cache_kib <= 4 * 1024)
        {
            mesh_worker_threads.min(1)
        } else {
            mesh_worker_threads
        };
        let gpu_paradigm = profile.gpu_paradigm;
        let sky = SkyGpu::new(&ctx, target_format);
        let visual_assets = VanillaWorldAssets::fallback();
        let viewmodel_pass = FirstPersonViewmodelPass::new(
            &ctx.device,
            target_format,
            DEPTH_FORMAT,
            ctx.pipeline_cache(),
        );
        let crack_overlay_pass = BlockBreakCrackPass::new(
            &ctx.device,
            target_format,
            DEPTH_FORMAT,
            ctx.pipeline_cache(),
        );
        let panorama_pass =
            TitlePanoramaPass::new(&ctx.device, &ctx.queue, target_format, ctx.pipeline_cache());
        let celestial_weather_pass = TexturedCelestialWeatherPass::new(
            &ctx.device,
            &ctx.queue,
            target_format,
            &visual_assets,
            ctx.pipeline_cache(),
        );
        let textured_overlay_pass = TexturedGameplayOverlayPass::new(
            &ctx.device,
            &ctx.queue,
            target_format,
            &visual_assets,
            ctx.pipeline_cache(),
        );
        let entity_fallback =
            upload_color_texture(&ctx, "entity-texture-fallback-white", 1, 1, &[255; 4]);
        let particle_fallback =
            upload_color_texture(&ctx, "particle-texture-fallback-white", 1, 1, &[255; 4]);
        let entity_env_bg = visual_env_bind_group(&ctx.device, &composite, &entity_fallback);
        let particle_env_bg = visual_env_bind_group(&ctx.device, &composite, &particle_fallback);
        // Terrain-sheet particles sample the blocks atlas; before it is
        // uploaded the white fallback matches every other missing texture.
        let particle_terrain_env_bg =
            visual_env_bind_group(&ctx.device, &composite, &particle_fallback);
        let entity_overlay_pass = crate::entity_overlay_pass::EntityOverlayPass::new(
            &ctx.device,
            &ctx.queue,
            target_format,
            ctx.pipeline_cache(),
        );
        let entity_fx_pass = crate::entity_fx_pass::EntityFxPass::new(
            &ctx.device,
            &ctx.queue,
            target_format,
            &composite.lightmap_view,
            ctx.pipeline_cache(),
        );
        let inventory_paper_doll = InventoryPaperDollPass::new(
            &ctx.device,
            &ctx.queue,
            target_format,
            DEPTH_FORMAT,
            ctx.pipeline_cache(),
        );
        Self {
            ctx,
            target_format,
            frame_layout,
            region_layout,
            frame_bind_group,
            frame_ubo,
            section_ubo,
            terrain_pipeline,
            translucent_pipeline,
            terrain_region_pipeline,
            quad8b_region_pipeline,
            lod_terrain: None,
            fog_view_distance_blocks: None,
            graphics_mode: GRAPHICS_MODE_FANCY,
            ui_pipeline,
            ui_layout,
            ui_bind_group: None,
            held_map_texture: None,
            held_map_viewport: None,
            visual_style: VisualStylePreset::Vanilla,
            menu_blur: None,
            menu_blur_active: false,
            menu_blur_radius: 0,
            glowing_entity_count: 0,
            entity_outline_mask: None,
            entity_outline: None,
            entity_outline_failed: false,
            hdr_pipeline: None,
            hdr_config: HdrTonemapConfig::default(),
            volumetric_pass: None,
            volumetric_size: (0, 0),
            volumetric_shadow_missing: false,
            rain_wetness: 0.0,
            post_fx: None,
            post_frame: PostFramePlan::default(),
            pending_map_stages: Vec::new(),
            world_border_stage: None,
            world_border_staged_quads: 0,
            forcefield_view: None,
            pending_canvas_stages: Vec::new(),
            pending_world_item_stages: Vec::new(),
            canvas_stage_textures: Vec::new(),
            map_stage_textures: Vec::new(),
            map_stage_gpu: None,
            ui_texture: None,
            ui_view: None,
            ui_sampler,
            ui_size: (0, 0),
            ui_quad,
            title_branding,
            ui_quad_vertex_scratch: Vec::new(),
            ui_gpu_quad_frames: 0,
            title_branding_frames: 0,
            ui_cpu_raster_uploads: 0,
            ui_frame_sprite_quads: 0,
            ui_frame_item_icon_quads: 0,
            ui_frame_solid_quads: 0,
            depth_texture: None,
            depth_view: None,
            depth_size: (0, 0),
            window_camera: Cell::new(None),
            seamless_portal_configs: Vec::new(),
            seamless_portal_pass: None,
            seamless_portal_closing_rift: None,
            portal_targets: Vec::new(),
            frame_sky: None,
            scene: None,
            live_sections: CoordMap::default(),
            water_sections: 0,
            opaque_fallback_sections: 0,
            upload_p95_scratch: Vec::new(),
            last_upload_frame_p95_us: 0.0,
            pipeline_cache_save_at: std::time::Instant::now(),
            upload_drain_scratch: Vec::new(),
            order_sweep_scratch: Vec::new(),
            upload_budget,
            pending_uploads: BTreeMap::new(),
            external_sections: BTreeMap::new(),
            external_baked_sections: CoordMap::default(),
            external_unpacked_sections: CoordMap::default(),
            shaped_terrain_bank: SubWorldRenderBank::new(),
            shaped_terrain_gpu: ShapedPackedGpu::new(),
            baked_section_scratch: Vec::new(),
            baked_batch_plan: BakedBatchPlan::default(),
            baked_mdi_supported,
            baked_matrix_fallbacks: 0,
            baked_mdi_draws: 0,
            baked_mdi_sections_submitted: 0,
            baked_direct_batched_draws: 0,
            translucent_arena: TranslucentArena::new(),
            translucent_section_scratch: Vec::new(),
            translucent_batch_draws: 0,
            translucent_mdi_draws: 0,
            translucent_mdi_sections_submitted: 0,
            translucent_direct_batched_draws: 0,
            shaped_terrain_revisions: CoordMap::default(),
            shaped_terrain_uploads: 0,
            external_sections_rev: None,
            external_section_full_syncs: 0,
            external_section_delta_syncs: 0,
            external_section_sync_skips: 0,
            hiz_splat_scratch: Vec::new(),
            mesh_result_scratch: Vec::new(),
            hiz_splat_recycled: 0,
            section_graphs: CoordMap::default(),
            section_render_meta: CoordMap::default(),
            bfs_scratch: BfsScratch::default(),
            bfs_out: Vec::new(),
            cull_flood_key: None,
            cull_flood_reuses: 0,
            section_graph_partial_syncs: 0,
            upload_ring: FramePacingUploadRing::new(),
            upload_ring_anchor_chunk: None,
            upload_ring_scratch: Vec::new(),
            graph_depth_consumed: None,
            depth_graph_key: None,
            render_graph_culled_passes: 0,
            render_graph_aliased_bytes: 0,
            render_graph_compiles: 0,
            hiz_pyramid: None,
            hiz_source_vp: None,
            hiz_manual: false,
            hiz_dirty: true,
            hiz_submit_vp: None,
            hiz_submit_age: 0,
            hiz_resplat_skips: 0,
            hiz_revision: 0,
            cull_world_revision: 0,
            cull_graph_revision: 0,
            cull_graphs_stamp: 0,
            cull_result: CullVerdicts::default(),
            cull_soa: CullSectionSoa::default(),
            cull_soa_resyncs: 0,
            cull_cache_key: None,
            cull_hiz_count: 0,
            cull_subpixel_count: 0,
            cull_cache_hits: 0,
            cull_bfs_slot_scans: 0,
            cull_bfs_slots_key: None,
            cull_bfs_slots: Vec::new(),
            cull_bfs_slot_rebuilds: 0,
            instanced_kinetic_draws: 0,
            region_arenas: BTreeMap::new(),
            arena_enabled: true,
            shared_quad_index_buffer,
            shared_quad_index_capacity,
            staging_ring,
            gpu_hiz: None,
            gpu_hiz_cull_calls: 0,
            gpu_hiz_culled: 0,
            gpu_indirect_enabled: false,
            indirect_execution_supported,
            gpu_indirect: None,
            morton_order_enabled: true,
            gpu_hiz_frame_vp: None,
            gpu_indirect_draw_passes: 0,
            gpu_indirect_sections_submitted: 0,
            gpu_indirect_record_scratch: Vec::new(),
            gpu_indirect_coord_scratch: Vec::new(),
            gpu_indirect_run_scratch: Vec::new(),
            gpu_indirect_slot_scratch: Vec::new(),
            gpu_indirect_record_uploads: 0,
            gpu_indirect_record_bytes_uploaded: 0,
            gpu_indirect_record_uploads_skipped: 0,
            gpu_hiz_pyramid_builds: 0,
            upload_budget_p95_observations: 0,
            external_p95_feed: false,
            transfer_budget,
            memory_footprint_class,
            staging_ring_uploads: 0,
            staging_ring_allocs: 0,
            staging_ring_dma_defers: 0,
            empty_vertex_buffer,
            empty_index_buffer,
            mesh_pool: MeshJobPool::new(mesh_worker_threads),
            completed_geometry: CoordMap::default(),
            upload_frame_ms: VecDeque::new(),
            last_render_instant: None,
            mesh_worker_threads,
            compute_strategy_apply_count: 0,
            admitted_uploads: 0,
            deferred_uploads: 0,
            last_frame_culled_sections: 0,
            culled_sections: 0,
            bg_mesh_jobs_submitted: 0,
            bg_mesh_jobs_completed: 0,
            hiz_frames_updated: 0,
            hiz_culled_sections: 0,
            cpu_hiz_bypassed_frames: 0,
            subpixel_culled_sections: 0,
            direction_buckets_skipped: 0,
            region_arena_draws: 0,
            bind_group_switches_saved: 0,
            terrain_bundle: None,
            terrain_bundle_key: None,
            terrain_bundle_stats: (0, 0, 0, 0),
            terrain_bundle_hits: 0,
            terrain_bundle_records: 0,
            ui_bundle: None,
            ui_bundle_key: None,
            ui_bundle_hits: 0,
            ubo_writes_skipped: 0,
            region_partial_uploads: 0,
            cpu_opaque_bytes_freed: 0,
            compact_vertex_bytes: Vec::new(),
            compact_unrepresentable_quads: 0,
            cpu_mesh_bytes_freed: 0,
            translucent_order_rewrites: 0,
            last_frame_ubo_bytes: Vec::new(),
            last_env_ubo_bytes: Vec::new(),
            last_lights_ubo_bytes: Vec::new(),
            frame_packed_lights: VfxLightsGpu::zeroed(),
            lights_epoch: 0,
            empty_section_uniform,
            empty_bind_group,
            scene_revision: 0,
            player_position: [0.0; 3],
            composite,
            debug_line_pipeline,
            debug_line_uniform,
            debug_line_uniform_bg,
            debug_hairline_uniform,
            debug_hairline_uniform_bg,
            debug_lines: None,
            debug_hairlines: None,
            debug_line_vertices: Vec::new(),
            entity_ber: None,
            entity_ber_scratch: EntityBerGeometry {
                lit_vertices: Vec::with_capacity(MAX_DYNAMIC_QUADS * 4),
                lit_indices: Vec::with_capacity(MAX_DYNAMIC_QUADS * 6),
                vertices: Vec::with_capacity(MAX_DYNAMIC_QUADS * 4),
                indices: Vec::with_capacity(MAX_DYNAMIC_QUADS * 6),
                translucent_vertices: Vec::new(),
                translucent_indices: Vec::new(),
            },
            entity_ber_translucent: None,
            entity_flame: None,
            entity_flame_scratch: EntityBerGeometry {
                lit_vertices: Vec::new(),
                lit_indices: Vec::new(),
                vertices: Vec::with_capacity(MAX_DYNAMIC_QUADS * 4),
                indices: Vec::with_capacity(MAX_DYNAMIC_QUADS * 6),
                translucent_vertices: Vec::new(),
                translucent_indices: Vec::new(),
            },
            particles: None,
            particle_alphas: Vec::with_capacity(MAX_DYNAMIC_QUADS),
            particle_vertex_scratch: Vec::with_capacity(MAX_DYNAMIC_QUADS * 4),
            particle_index_scratch: Vec::with_capacity(MAX_DYNAMIC_QUADS * 6),
            particle_instances: None,
            particle_instance_scratch: Vec::with_capacity(MAX_DYNAMIC_QUADS),
            particle_instancing,
            particle_instance_uploads: 0,
            particle_instances_capped: 0,
            particle_cpu_fallbacks: 0,
            dynamic_ring_reuses: 0,
            dynamic_buffer_allocs: 0,
            subworld_gpu: SubWorldGpuCache::new(),
            offscreen_target: None,
            offscreen_readback: None,
            scaled_target: None,
            sharpen: None,
            water: None,
            water_depth_tint: [1.0, 1.0, 1.0, 0.0],
            lit_terrain: None,
            lit_terrain_vb: None,
            lit_terrain_vb_cap: 0,
            lit_terrain_ib: None,
            lit_terrain_ib_cap: 0,
            entity_nameplates: Vec::new(),
            nameplate_gpu: None,
            shadow_gpu_epoch: 0,
            pending_stained_casters: Vec::new(),
            uploaded_section_coords: Vec::new(),
            atlas_epoch: 0,
            shadow_quality: BuiltinShadowQuality::Off,
            fluid_surface: FluidSurface::from_env(),
            // `Some` only when `MEGU_FLUID_SURFACE` was set, which pins the
            // tier against later preset switches; `None` leaves it to
            // `set_visual_style`. The default (no env, vanilla preset) is
            // `FluidSurface::Vanilla` — zero behaviour change.
            fluid_surface_override: FluidSurface::from_env_override(),
            fluid_surface_dirty: false,
            render_scale: RenderScalePreset::default(),
            shadow_cache: DirtyOnlyShadowCache::new(),
            shadow: None,
            shadow_active: false,
            last_shadow_camera: None,
            last_shadow_casters: EMPTY_CASTER_DIGEST,
            subworld_gpu_epoch: 0,
            shadow_rerender_count: 0,
            shadow_reuse_count: 0,
            frame_stable_shadow: None,
            rendered_orthos: [CascadeOrtho {
                center: [0.0; 3],
                radius: 0.0,
                depth_radius: 0.0,
                axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            }; 3],
            rendered_lvp: [[[0.0; 4]; 4]; 3],
            pending_cascade_layers: 0,
            shadow_frame_camera_pos: [0.0; 3],
            shadow_rotation_reuses: 0,
            shadow_regions_culled: 0,
            shadow_caster_draws: 0,
            shadow_caster_ubo_bytes: 0,
            sky,
            gpu_paradigm,
            tbdr_depth_discards: 0,
            last_shadow_decision: ShadowCacheDecision::Rerender(
                megu_client_mesh::builtin_shadow_wgsl::ShadowDirtyReason::FirstFrame,
            ),
            shaderpack: ShaderpackAttempt::Fallback {
                notice: "built-in terrain pipeline".to_string(),
            },
            gamma_pct: 100,
            smooth_lighting: true,
            clouds_mode: CloudMode::Fancy,
            mipmap_levels: 4,
            entity_light_daylight: 1.0,
            light_texture: crate::lightmap::LightTexture::default(),
            // "No configuration = vanilla": the UI's
            // `VideoSettings::default()` and this constructor must agree, so
            // neither invented terrain term is on until a settings page turns
            // it on.
            comfort_exposure: false,
            indirect_light_bounce: false,
            night_sky_enabled: true,
            pack_subworld: None,
            notice: None,
            first_person_viewmodel: FirstPersonViewmodel::default(),
            offhand_viewmodel: FirstPersonViewmodel::default(),
            gameplay_screen_overlay: GameplayScreenOverlay::default(),
            viewmodel_pass,
            offhand_viewmodel_pass: None,
            crack_overlay_pass,
            panorama_pass,
            celestial_weather_pass,
            textured_overlay_pass,
            viewmodel_depth_texture: None,
            viewmodel_depth_view: None,
            viewmodel_depth_size: (0, 0),
            title_panorama_active: false,
            title_panorama_yaw_rad: 0.0,
            title_panorama_pitch_rad: 0.0,
            title_panorama_fade_alpha: 1.0,
            viewmodel_uv_rect: None,
            viewmodel_enchanted: false,
            offhand_viewmodel_uv_rect: None,
            offhand_viewmodel_enchanted: false,
            viewmodel_light_rgb: [1.0; 3],
            viewmodel_time_secs: 0.0,
            world_env_dimension_kind: 0,
            draw_textured_cloud_deck: true,
            world_env_rain_level: 0.0,
            world_env_thunder_level: 0.0,
            world_env_sky_flash_ticks: 0,
            world_env_camera_fluid: crate::atmosphere::CameraFluid::None,
            world_env_snowy: false,
            fog_modifiers: (1.0, false, false, false, false, false),
            world_env_moon_phase: 0,
            world_env_sun_dir: [0.0; 3],
            world_env_time_secs: 0.0,
            world_env_cave_amount: 0.0,
            world_is_flat: false,
            precipitation_columns: PrecipitationColumnCache::default(),
            precipitation_open_sky_frames: 0,
            stellar_night_sky: false,
            stellar_sky_gpu: None,
            hybrid_cubic_clouds: false,
            hybrid_cloud_params: HybridCloudShadingParams::default(),
            last_stellar_uniform: None,
            stellar_exposure_ev_override: None,
            world_env_cold_biome: 0.0,
            frame_camera_forward: [0.0, 0.0, 0.0],
            fog_blindness_ticks: None,
            fog_darkness_ticks: None,
            fog_darkness_blend: 1.0,
            biome_sky_rgb: megu_kernel::VANILLA_PLAINS_SKY_RGB,
            biome_fog_rgb: megu_kernel::VANILLA_PLAINS_FOG_RGB,
            biome_water_fog_rgb: megu_kernel::VANILLA_PLAINS_WATER_FOG_RGB,
            translucent_sort_scratch: Vec::new(),
            light_night_vision: 0.0,
            light_darkness: 0.0,
            light_darken_world: 0.0,
            block_flicker: 0.0,
            block_flicker_tick: None,
            spyglass_alpha: 0.0,
            biome_tint: [1.0; 3],
            biome_tint_strength: 0.0,
            entity_atlas_texture: entity_fallback,
            entity_overlay_pass,
            entity_fx_pass,
            entity_overlay_clock: 0.0,
            water_fluid_state_id: None,
            lava_fluid_state_id: None,
            inventory_paper_doll,
            inventory_paper_doll_frames: 0,
            particle_atlas_texture: particle_fallback,
            particle_atlas_frames: None,
            entity_env_bg,
            particle_env_bg,
            particle_terrain_env_bg,
            particle_terrain_instances: 0,
            particle_instance_terrain: Vec::with_capacity(MAX_DYNAMIC_QUADS),
            particle_world_quad_scratch: Vec::new(),
            particle_terrain_quads: 0,
            destroy_stage_textures: Vec::new(),
            world_env_textures: BTreeMap::new(),
            world_overlay_textures: BTreeMap::new(),
            block_break_targets: Vec::new(),
        }
    }
}
