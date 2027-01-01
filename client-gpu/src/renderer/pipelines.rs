// SPDX-License-Identifier: LGPL-3.0-or-later
//! Terrain/lit pipeline construction and the Megu native WGSL
//! shaderpack install/replace path (`apply_shaderpack`, pack sub-world
//! passes, terrain pipeline rebuilds).

use super::*;

impl GpuRenderer {
    /// Build the composed-pass pipelines and shared uniforms. Group layout:
    /// `0` = terrain `frame_layout` (composite terrain) or frame-only
    /// (lit/instanced), `1` = dynamic-offset draw uniforms,
    /// `2` = environment + VFX light uniforms.
    pub(in crate::renderer) fn build_composite(
        ctx: &GpuDevice,
        target_format: wgpu::TextureFormat,
        frame_layout: &wgpu::BindGroupLayout,
        region_layout: &wgpu::BindGroupLayout,
        frame_ubo: &wgpu::Buffer,
    ) -> CompositeGpu {
        let device = &ctx.device;
        let draw_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("composite-draw-layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(
                        std::mem::size_of::<CompositeDrawUniforms>() as u64,
                    ),
                },
                count: None,
            }],
        });
        let env_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("composite-env-layout"),
            entries: &[
                uniform_entry(0),
                uniform_entry(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                // Bindings 4-5 are visible to the vertex stage too: the
                // composed terrain shaders hoist the per-quad atlas
                // state/rect lookup into `terrain_vs`/`terrain_translucent_vs`.
                // Binding 4 elements are `SpriteFrame` pairs (32 B), not
                // bare rects — the layout min size must match the WGSL.
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(ATLAS_SPRITE_FRAME_BYTES),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(4),
                    },
                    count: None,
                },
                // Bindings 6-7 are the Vanilla 16x16 light map. Terrain
                // samples it in the vertex stage and interpolates the colour,
                // while shaped/lit paths may still use it in fragments.
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let lit_frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("lit-frame-layout"),
            entries: &[uniform_entry(0)],
        });
        // Group 3 of the packed shaped pipelines: the shared baked-quad
        // storage arena plus the per-section metadata table the vertex stage
        // indexes by `@builtin(instance_index)`. Only the shaped module
        // declares them, so every other lit/terrain pipeline keeps its
        // three-group `lit_layout` untouched. Both bindings are
        // runtime-sized arrays, so each needs one element of binding size —
        // the metadata table always allocates at least one 32-byte record.
        let baked_quad_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("baked-quad-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(4),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(
                            BAKED_SECTION_META_BYTES as u64,
                        ),
                    },
                    count: None,
                },
            ],
        });
        // The receiver layout lives on `CompositeGpu` (not `ShadowGpu`)
        // so pack `gbuffers_*` sub-world pipelines can share the exact
        // layout object — a pack shader declaring group 3 then binds the
        // live `shadow.receiver_bg` with zero re-creation.
        let shadow_receiver_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("shadow-receiver-layout"),
                entries: &[
                    uniform_entry(0),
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
                ],
            });
        let pack_lit_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pack-lit-layout"),
            bind_group_layouts: &[
                Some(&lit_frame_layout),
                Some(&draw_layout),
                Some(&env_layout),
                Some(&shadow_receiver_layout),
            ],
            immediate_size: 0,
        });

        let terrain_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("composite-terrain-layout"),
            bind_group_layouts: &[Some(frame_layout), Some(&draw_layout), Some(&env_layout)],
            immediate_size: 0,
        });
        // Region arenas carry their 8-byte quad lane in their own group 0
        // (binding 2) instead of a fourth group: the shadow-receiver chain
        // already spends group 3 on the cascade bindings, so a fifth group
        // would exceed `max_bind_groups`. Both region pipelines share this
        // layout — the indexed lane simply never reads binding 2. The
        // simple-path region pipeline uses the same group-0 layout object,
        // so an arena's bind group serves both paths.
        let region_terrain_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("composite-terrain-region-layout"),
                bind_group_layouts: &[
                    Some(region_layout),
                    Some(&draw_layout),
                    Some(&env_layout),
                ],
                immediate_size: 0,
            });
        // The batched translucent lane replaces group 0's per-section uniform
        // with the frame uniform alone and adds the group-3 metadata table, so
        // one section bind, one draw uniform and one vertex/index buffer pair
        // cover every visible translucent section of the frame.
        let translucent_frame_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("composite-translucent-frame-layout"),
                entries: &[uniform_entry(0)],
            });
        let translucent_frame_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("composite-translucent-frame-bind-group"),
            layout: &translucent_frame_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: frame_ubo.as_entire_binding(),
            }],
        });
        let translucent_meta_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("composite-translucent-meta-layout"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(
                            TRANSLUCENT_SECTION_META_BYTES as u64,
                        ),
                    },
                    count: None,
                }],
            });
        let translucent_batched_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("composite-terrain-alpha-batched-layout"),
                bind_group_layouts: &[
                    Some(&translucent_frame_layout),
                    Some(&draw_layout),
                    Some(&env_layout),
                    Some(&translucent_meta_layout),
                ],
                immediate_size: 0,
            });
        let lit_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("composite-lit-layout"),
            bind_group_layouts: &[
                Some(&lit_frame_layout),
                Some(&draw_layout),
                Some(&env_layout),
            ],
            immediate_size: 0,
        });
        // The packed shaped pipelines add the group-3 baked-quad arena to the
        // three shared groups, so they bind the exact same frame/draw/env
        // objects and differ only in which vertex stage runs.
        let shaped_packed_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("composite-shaped-baked-layout"),
                bind_group_layouts: &[
                    Some(&lit_frame_layout),
                    Some(&draw_layout),
                    Some(&env_layout),
                    Some(&baked_quad_layout),
                ],
                immediate_size: 0,
            });

        let terrain_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("composite-terrain"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(compact_terrain_wgsl(
                &terrain_wgsl(ctx.report.shader_f16),
                None,
            ))),
        });
        let terrain_region_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("composite-terrain-region"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(region_opaque_wgsl(
                &compact_terrain_wgsl(&terrain_wgsl(ctx.report.shader_f16), Some("terrain_vs")),
            ))),
        });
        let lit_source = lit_wgsl(ctx.report.shader_f16);
        let shaped_lit_source = shaped_cutout_lit_wgsl(&lit_source);
        let lit_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("composite-lit"),
            source: wgpu::ShaderSource::Wgsl(lit_source),
        });
        let shaped_lit_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("composite-lit-shaped-terrain"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(shaped_lit_source)),
        });

        let composite_pipeline =
            |label, layout, module, vs, fs, buffers, blend, depth_write, cull| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(layout),
                    vertex: wgpu::VertexState {
                        module,
                        entry_point: Some(vs),
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                        buffers,
                    },
                    primitive: wgpu::PrimitiveState {
                        topology: wgpu::PrimitiveTopology::TriangleList,
                        cull_mode: cull,
                        ..wgpu::PrimitiveState::default()
                    },
                    depth_stencil: Some(depth_state(depth_write)),
                    multisample: wgpu::MultisampleState::default(),
                    fragment: Some(wgpu::FragmentState {
                        module,
                        entry_point: Some(fs),
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: target_format,
                            blend,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    multiview_mask: None,
                    cache: ctx.pipeline_cache(),
                })
            };
        let terrain_buffers = [Some(TERRAIN_VERTEX_LAYOUT)];
        let lit_buffers = [Some(LIT_VERTEX_LAYOUT)];
        let instanced_buffers = [Some(LIT_VERTEX_LAYOUT), Some(PART_INSTANCE_LAYOUT)];
        let terrain_opaque_pipeline = composite_pipeline(
            "composite-terrain-opaque",
            &terrain_layout,
            &terrain_module,
            "terrain_vs",
            "terrain_fs",
            &terrain_buffers,
            None,
            true,
            Some(wgpu::Face::Back),
        );
        let terrain_region_pipeline = composite_pipeline(
            "composite-terrain-region",
            &region_terrain_layout,
            &terrain_region_module,
            "terrain_vs",
            "terrain_fs",
            &[Some(TERRAIN_VERTEX_LAYOUT)],
            None,
            true,
            Some(wgpu::Face::Back),
        );
        // The 8-byte lane's twin: same region module with its entry point
        // rewritten to pull records by `@builtin(vertex_index)`, so it
        // declares no vertex buffer and the draw binds no index buffer
        // either. Every instruction after the entry's prologue is the
        // indexed pipeline's, byte for byte.
        let quad8b_region_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("composite-terrain-region-quad8b"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(quad8b_region_wgsl(
                &region_opaque_wgsl(&compact_terrain_wgsl(
                    &terrain_wgsl(ctx.report.shader_f16),
                    Some("terrain_vs"),
                )),
                "terrain_vs",
            ))),
        });
        let quad8b_region_pipeline = composite_pipeline(
            "composite-terrain-region-quad8b",
            &region_terrain_layout,
            &quad8b_region_module,
            "terrain_vs",
            "terrain_fs",
            &[],
            None,
            true,
            Some(wgpu::Face::Back),
        );
        let terrain_alpha_pipeline = composite_pipeline(
            "composite-terrain-alpha",
            &terrain_layout,
            &terrain_module,
            "terrain_translucent_vs",
            "terrain_translucent_fs",
            &terrain_buffers,
            Some(ALPHA_BLEND),
            false,
            None,
        );
        // The batched translucent pipeline: same vertex layout, same fragment
        // stage, same alpha blend and same `depth_write_enabled = false` /
        // `LessEqual` depth contract as `terrain_alpha_pipeline`, so far-to-near
        // glass and water composite bit-identically — only the per-section
        // state moves from a bind group into the group-3 metadata table.
        let terrain_alpha_batched_module =
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("composite-terrain-alpha-batched"),
                source: wgpu::ShaderSource::Wgsl(Cow::Owned(translucent_batched_terrain_wgsl(
                    &compact_terrain_wgsl(&terrain_wgsl(ctx.report.shader_f16), None),
                ))),
            });
        let terrain_alpha_batched_pipeline = composite_pipeline(
            "composite-terrain-alpha-batched",
            &translucent_batched_layout,
            &terrain_alpha_batched_module,
            "terrain_translucent_vs",
            "terrain_translucent_fs",
            &terrain_buffers,
            Some(ALPHA_BLEND),
            false,
            None,
        );
        let lit_pipeline = composite_pipeline(
            "composite-lit-opaque",
            &lit_layout,
            &lit_module,
            "lit_vs",
            "lit_fs",
            &lit_buffers,
            None,
            true,
            None,
        );
        // Packed baked terrain: `baked_quad_vs` pulls six corners per 48-byte
        // arena record, so these pipelines declare no vertex buffers at all
        // and the draw is a bare `draw(0..quads * 6, 0..1)`.
        let shaped_packed_pipeline = composite_pipeline(
            "composite-shaped-baked-opaque",
            &shaped_packed_layout,
            &shaped_lit_module,
            "baked_quad_vs",
            "lit_fs",
            &[],
            None,
            true,
            // Vanilla `RenderType.solid()` / `cutout()` / `cutoutMipped()`
            // cull back faces. Cross-plant models (`tinted_cross.json`) emit
            // mirrored north+south and west+east planes on the same quad, so
            // double-sided drawing would superimpose both copies and z-fight;
            // leaf cubes likewise must drop their interior faces.
            Some(wgpu::Face::Back),
        );
        let shaped_packed_alpha_pipeline = composite_pipeline(
            "composite-shaped-baked-alpha",
            &shaped_packed_layout,
            &shaped_lit_module,
            "baked_quad_vs",
            "lit_fs",
            &[],
            Some(ALPHA_BLEND),
            false,
            None,
        );
        let lit_alpha_pipeline = composite_pipeline(
            "composite-lit-alpha",
            &lit_layout,
            &lit_module,
            "lit_vs",
            "lit_fs",
            &lit_buffers,
            Some(ALPHA_BLEND),
            false,
            None,
        );
        let instanced_pipeline = composite_pipeline(
            "composite-instanced",
            &lit_layout,
            &lit_module,
            "inst_vs",
            "lit_fs",
            &instanced_buffers,
            None,
            true,
            None,
        );
        let billboard = if particle_instancing_supported(device) {
            let pipeline = composite_pipeline(
                "composite-billboard",
                &lit_layout,
                &lit_module,
                "billboard_vs",
                "lit_fs",
                &[Some(PARTICLE_QUAD_LAYOUT), Some(PARTICLE_INSTANCE_LAYOUT)],
                Some(ALPHA_BLEND),
                false,
                None,
            );
            let quad_vertices = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("particle-billboard-quad"),
                size: std::mem::size_of_val(&PARTICLE_BILLBOARD_CORNERS) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            ctx.queue.write_buffer(
                &quad_vertices,
                0,
                bytemuck::cast_slice(&PARTICLE_BILLBOARD_CORNERS),
            );
            let quad_indices = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("particle-billboard-quad-indices"),
                size: std::mem::size_of_val(&PARTICLE_BILLBOARD_INDICES) as u64,
                usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            ctx.queue.write_buffer(
                &quad_indices,
                0,
                bytemuck::cast_slice(&PARTICLE_BILLBOARD_INDICES),
            );
            Some(ParticleBillboardGpu {
                pipeline,
                quad_vertices,
                quad_indices,
            })
        } else {
            None
        };

        let lit_frame_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("lit-frame-bind-group"),
            layout: &lit_frame_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: frame_ubo.as_entire_binding(),
            }],
        });
        let env_ubo = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("composite-env"),
            size: std::mem::size_of::<CompositeEnvUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let lights_ubo = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("composite-lights"),
            size: std::mem::size_of::<VfxLightsGpu>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let atlas_texture =
            create_srgb_color_texture(device, "block-atlas-white-fallback", 1, 1, 1);
        write_rgba8_subresource(
            &ctx.queue,
            atlas_texture.as_image_copy(),
            atlas_texture.size(),
            &[255; 4],
        );
        let atlas_rects = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("block-atlas-fallback-rect"),
            size: ATLAS_SPRITE_FRAME_BYTES,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        ctx.queue.write_buffer(
            &atlas_rects,
            0,
            bytemuck::cast_slice(&[[0.0f32, 0.0, 1.0, 1.0], [0.0; 4]]),
        );
        let state_sprites = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("block-atlas-empty-state-lookup"),
            size: 4,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        ctx.queue
            .write_buffer(&state_sprites, 0, bytemuck::bytes_of(&u32::MAX));
        let atlas = AtlasGpu {
            view: atlas_texture.create_view(&wgpu::TextureViewDescriptor::default()),
            sampler: device.create_sampler(&block_atlas_sampler()),
            texture: atlas_texture,
            rects: atlas_rects,
            state_sprites,
            state_sprite_indices: Vec::new(),
            state_cutout_mipped: Vec::new(),
            sprite_indices: HashMap::new(),
            tiles: Vec::new(),
            animated: Vec::new(),
            anim_tick: None,
            uv_shrink: 0.0,
            sprite_cache: SpriteIndexCache::default(),
        };
        let lightmap_texture = create_linear_data_texture(
            device,
            "vanilla-lightmap",
            crate::lightmap::LIGHT_TEXTURE_LEN as u32,
            crate::lightmap::LIGHT_TEXTURE_LEN as u32,
            1,
        );
        write_rgba8_subresource(
            &ctx.queue,
            lightmap_texture.as_image_copy(),
            lightmap_texture.size(),
            &crate::lightmap::LightTexture::default().upload_bytes(),
        );
        let lightmap_view = lightmap_texture.create_view(&wgpu::TextureViewDescriptor::default());
        // `GL_LINEAR` + clamp, exactly like `LightTexture.turnOnLightLayer()`
        // (9729/9729 with `GL_CLAMP_TO_EDGE`): `minecraft_sample_lightmap`
        // samples `clamp(uv / 256.0, 0.5/16, 15.5/16)`, so sky level 15
        // (`240/256 = 15/16`) lands midway between texels 14 and 15 and relies
        // on the hardware's bilinear tap. The terrain vertex stages resolve the
        // pair once per corner and interpolate the *colour*, so a nearest
        // sampler here would flatten vanilla's light falloff.
        let lightmap_sampler = device.create_sampler(&vanilla_lightmap_sampler());
        let env_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("composite-env-bind-group"),
            layout: &env_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: env_ubo.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: lights_ubo.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&atlas.view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&atlas.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: atlas.rects.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: atlas.state_sprites.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::TextureView(&lightmap_view),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: wgpu::BindingResource::Sampler(&lightmap_sampler),
                },
            ],
        });
        let draw_capacity = u64::from(DRAW_UNIFORM_STRIDE) * 64;
        let draw_ubo = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("composite-draw-uniforms"),
            size: draw_capacity,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let draw_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("composite-draw-bind-group"),
            layout: &draw_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &draw_ubo,
                    offset: 0,
                    size: wgpu::BufferSize::new(u64::from(DRAW_UNIFORM_STRIDE)),
                }),
            }],
        });
        CompositeGpu {
            terrain_opaque_pipeline,
            terrain_region_pipeline,
            quad8b_region_pipeline,
            region_layout: region_layout.clone(),
            terrain_alpha_pipeline,
            terrain_alpha_batched_pipeline,
            translucent_frame_bg,
            translucent_meta_layout,
            lit_pipeline,
            shaped_packed_pipeline,
            shaped_packed_alpha_pipeline,
            baked_quad_layout,
            lit_alpha_pipeline,
            instanced_pipeline,
            billboard,
            lit_frame_bg,
            lit_frame_layout,
            shadow_receiver_layout,
            pack_lit_layout,
            env_layout,
            draw_layout,
            draw_bg,
            draw_ubo,
            draw_capacity,
            frame_scratch: ComposedDrawScratch {
                draws: Vec::with_capacity(64),
                ..Default::default()
            },
            terrain_draw_scratch: Vec::with_capacity(64),
            env_ubo,
            lights_ubo,
            env_bg,
            atlas,
            lightmap_texture,
            lightmap_view,
            lightmap_sampler,
        }
    }

    pub(in crate::renderer) fn build_terrain_pipeline(
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        target_format: wgpu::TextureFormat,
        translucent: bool,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> wgpu::RenderPipeline {
        let (source, label) = if translucent {
            (TERRAIN_TRANSLUCENT_WGSL, "terrain-translucent")
        } else {
            (TERRAIN_OPAQUE_WGSL, "terrain-opaque")
        };
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(label),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(compact_terrain_wgsl(source, None))),
        });
        let (vs_entry, fs_entry) = if translucent {
            ("terrain_translucent_vs", "terrain_translucent_fs")
        } else {
            ("terrain_opaque_vs", "terrain_opaque_fs")
        };
        Self::terrain_pipeline_from_module(
            device,
            layout,
            target_format,
            &module,
            (vs_entry, fs_entry),
            &[Some(TERRAIN_VERTEX_LAYOUT)],
            translucent,
            label,
            pipeline_cache,
        )
    }

    /// The simple-path region variant: `TERRAIN_OPAQUE_WGSL` with the
    /// section-in-region offset decode substituted in (same 12-byte
    /// compact [`TERRAIN_VERTEX_LAYOUT`] stream as the per-section path).
    pub(in crate::renderer) fn build_terrain_region_pipeline(
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        target_format: wgpu::TextureFormat,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> wgpu::RenderPipeline {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("terrain-region-opaque"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(region_opaque_wgsl(
                &compact_terrain_wgsl(TERRAIN_OPAQUE_WGSL, Some("terrain_opaque_vs")),
            ))),
        });
        Self::terrain_pipeline_from_module(
            device,
            layout,
            target_format,
            &module,
            ("terrain_opaque_vs", "terrain_opaque_fs"),
            &[Some(TERRAIN_VERTEX_LAYOUT)],
            false,
            "terrain-region-opaque",
            pipeline_cache,
        )
    }

    /// [`Self::build_terrain_region_pipeline`]'s vertex-pulled twin for the
    /// simple (no-camera) path: the same `TERRAIN_OPAQUE_WGSL` region module
    /// with its entry rewritten to pull 8-byte records, so it declares no
    /// vertex buffer and the draw binds no index buffer.
    pub(in crate::renderer) fn build_terrain_region_quad8b_pipeline(
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        target_format: wgpu::TextureFormat,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> wgpu::RenderPipeline {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("terrain-region-quad8b"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(quad8b_region_wgsl(
                &region_opaque_wgsl(&compact_terrain_wgsl(
                    TERRAIN_OPAQUE_WGSL,
                    Some("terrain_opaque_vs"),
                )),
                "terrain_opaque_vs",
            ))),
        });
        Self::terrain_pipeline_from_module(
            device,
            layout,
            target_format,
            &module,
            ("terrain_opaque_vs", "terrain_opaque_fs"),
            &[],
            false,
            "terrain-region-quad8b",
            pipeline_cache,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn terrain_pipeline_from_module(
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        target_format: wgpu::TextureFormat,
        module: &wgpu::ShaderModule,
        (vs_entry, fs_entry): (&str, &str),
        buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
        translucent: bool,
        label: &str,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> wgpu::RenderPipeline {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module,
                entry_point: Some(vs_entry),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers,
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                // Solid opaque sections carry outward-facing winding, so
                // the rasterizer can drop back faces; cutout/translucent
                // geometry stays double-sided.
                cull_mode: (!translucent).then_some(wgpu::Face::Back),
                ..wgpu::PrimitiveState::default()
            },
            depth_stencil: Some(depth_state(!translucent)),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some(fs_entry),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: translucent.then_some(ALPHA_BLEND),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: pipeline_cache,
        })
    }

    /// One `wgpu::ErrorScope`-guarded pack pipeline build for the lit
    /// sub-world path, mirroring [`Self::terrain_pipeline_from_module`]
    /// but on the four-group [`CompositeGpu::pack_lit_layout`]: `None`
    /// on any device rejection (bad entry points, vertex-layout
    /// mismatch, unboundable resources) so the caller can fall back to
    /// the built-in `COMPOSITE_LIT_WGSL` pipelines.
    fn try_pack_lit_pipeline(
        &self,
        module: &wgpu::ShaderModule,
        (vs_entry, fs_entry): (&str, &str),
        buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
        blend: Option<wgpu::BlendState>,
        depth_write: bool,
        label: &str,
    ) -> Option<wgpu::RenderPipeline> {
        let scope = self
            .ctx
            .device
            .push_error_scope(wgpu::ErrorFilter::Validation);
        let pipeline = self
            .ctx
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&self.composite.pack_lit_layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some(vs_entry),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers,
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    // Lit sub-world geometry is double-sided — Create
                    // blades and contraption shells have no guaranteed
                    // outward winding.
                    cull_mode: None,
                    ..wgpu::PrimitiveState::default()
                },
                depth_stencil: Some(depth_state(depth_write)),
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(fs_entry),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: self.target_format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: self.ctx.pipeline_cache(),
            });
        match pollster::block_on(scope.pop()) {
            None => Some(pipeline),
            Some(_) => None,
        }
    }

    /// Offer `pack`'s `gbuffers_subworld`/`gbuffers_entities`-style
    /// passes to the device for the lit sub-world path: structural
    /// validation, module creation and the opaque/alpha/instanced
    /// pipeline builds each run inside a `wgpu::ErrorScope`. Accepted
    /// pipelines carry the composed frame's real environment —
    /// `CompositeEnvUniforms` sun/ambient/exposure/fog/depth-tint plus
    /// the atlas table — and, when the module binds group 3, the live
    /// shadow receiver (map resolution, cascade count, PCF taps, sun
    /// color) so Create cogwheels, water wheels and contraptions shade
    /// under the active shaderpack's sun/fog/exposure/shadow
    /// environment instead of the flat built-in. Every rejection falls
    /// back cleanly to `COMPOSITE_LIT_WGSL` (+ `shadow.lit_color`/
    /// `shadow.instanced_color` while cascades are active). Returns a
    /// `"; ..."` notice fragment for the caller's verdict line.
    fn install_pack_subworld_passes(&mut self, pack: &MeguWgslPack) -> String {
        self.pack_subworld = None;
        let mut last_rejection = String::new();
        for pass in &pack.passes {
            if pass.stage != PipelineStage::Gbuffers
                || pass.kind != PassKind::Graphics
                || !PACK_SUBWORLD_PASS_NAMES.contains(&pass.name.as_str())
            {
                continue;
            }
            let info = match validate_wgsl_module(
                &pass.wgsl_source,
                &[WgslStage::Vertex, WgslStage::Fragment],
            ) {
                Ok(info) => info,
                Err(err) => {
                    last_rejection = format!("{}: structural validation failed: {err}", pass.name);
                    continue;
                }
            };
            let vertex_eps: Vec<&str> = info
                .entry_points
                .iter()
                .filter(|(s, _)| *s == WgslStage::Vertex)
                .map(|(_, n)| n.as_str())
                .collect();
            let Some(fs_entry) = info
                .entry_points
                .iter()
                .find(|(s, _)| *s == WgslStage::Fragment)
                .map(|(_, n)| n.clone())
            else {
                last_rejection = format!("{}: no fragment entry point", pass.name);
                continue;
            };
            // `@group(3)` bindings require the live shadow receiver —
            // gate these pipelines to shadow-active frames.
            let needs_shadow = info.bindings.iter().any(|b| b.group >= 3);
            let scope = self
                .ctx
                .device
                .push_error_scope(wgpu::ErrorFilter::Validation);
            let module = self
                .ctx
                .device
                .create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("megu-pack-subworld"),
                    source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(pass.wgsl_source.as_str())),
                });
            if pollster::block_on(scope.pop()).is_some() {
                last_rejection = format!("{}: device rejected module", pass.name);
                continue;
            }
            let lit_buffers = [Some(LIT_VERTEX_LAYOUT)];
            let inst_buffers = [Some(LIT_VERTEX_LAYOUT), Some(PART_INSTANCE_LAYOUT)];
            // Convention: the first vertex entry shades whole
            // sub-worlds; a second vertex entry (when the module has
            // one) is the instanced variant. A single-entry module
            // serves both — the instance stream is just vertex data the
            // shader ignores.
            let mut lit = None;
            for vs in &vertex_eps {
                lit = self.try_pack_lit_pipeline(
                    &module,
                    (vs, &fs_entry),
                    &lit_buffers,
                    None,
                    true,
                    "megu-pack-lit",
                );
                if lit.is_some() {
                    break;
                }
            }
            let inst_eps: Vec<&str> = if vertex_eps.len() > 1 {
                vertex_eps[1..]
                    .iter()
                    .chain(vertex_eps[..1].iter())
                    .copied()
                    .collect()
            } else {
                vertex_eps.clone()
            };
            let mut instanced = None;
            for vs in &inst_eps {
                instanced = self.try_pack_lit_pipeline(
                    &module,
                    (vs, &fs_entry),
                    &inst_buffers,
                    None,
                    true,
                    "megu-pack-instanced",
                );
                if instanced.is_some() {
                    break;
                }
            }
            let mut lit_alpha = None;
            for vs in &vertex_eps {
                lit_alpha = self.try_pack_lit_pipeline(
                    &module,
                    (vs, &fs_entry),
                    &lit_buffers,
                    Some(ALPHA_BLEND),
                    false,
                    "megu-pack-lit-alpha",
                );
                if lit_alpha.is_some() {
                    break;
                }
            }
            if lit.is_some() || lit_alpha.is_some() || instanced.is_some() {
                let name = pass.name.clone();
                self.pack_subworld = Some(PackSubworldGpu {
                    pass_name: name.clone(),
                    lit,
                    lit_alpha,
                    instanced,
                    needs_shadow,
                });
                return format!("; pass {name:?} drives Create sub-worlds + kinetic parts");
            }
            last_rejection = format!("{}: device rejected every lit pipeline", pass.name);
        }
        if last_rejection.is_empty() {
            String::new()
        } else {
            format!("; sub-world passes kept built-in lit ({last_rejection})")
        }
    }

    /// The pack `gbuffers_*` pass currently driving Create sub-worlds,
    /// kinetic parts and entities (`gbuffers_subworld`,
    /// `gbuffers_entities`, ...), or `None` while the built-in
    /// `COMPOSITE_LIT_WGSL` pipelines draw them.
    pub fn pack_subworld_pass(&self) -> Option<&str> {
        self.pack_subworld.as_ref().map(|p| p.pass_name.as_str())
    }

    /// Offer a loaded [`MeguWgslPack`] to the real device: structural
    /// validation, then module compilation + a candidate terrain pipeline
    /// inside a `wgpu::ErrorScope`. Any rejection keeps the built-in
    /// pipeline and records a notice — this never crashes.
    pub fn apply_shaderpack(&mut self, pack: &MeguWgslPack) -> ShaderpackAttempt {
        if !pack.is_compatible() {
            let notice = format!(
                "shaderpack {:?} needs capabilities this GPU lacks: {}",
                pack.name,
                pack.compatibility.missing().join("; ")
            );
            self.shaderpack = ShaderpackAttempt::Fallback {
                notice: notice.clone(),
            };
            self.notice = Some(notice);
            return self.shaderpack.clone();
        }
        // Sub-world/entity passes install first: they share the lit
        // contract, and their names stay out of terrain candidacy below.
        let subworld_note = self.install_pack_subworld_passes(pack);
        // Try every gbuffers-stage graphics pass until one yields a pipeline
        // the device accepts with the packed-vertex layout. Pack sources are
        // authored against the 16-byte four-word vertex contract;
        // `compact_pack_terrain_wgsl` rewrites that input to the 12-byte
        // compact stream the terrain buffers now carry (unmatched modules
        // pass through and the device rejects them into fallback as before).
        let pack_layout = self
            .ctx
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("megu-pack-layout"),
                bind_group_layouts: &[Some(&self.frame_layout)],
                immediate_size: 0,
            });
        let mut compiled = 0usize;
        let mut last_rejection = String::new();
        for pass in &pack.passes {
            if pass.stage != PipelineStage::Gbuffers
                || pass.kind != PassKind::Graphics
                || PACK_SUBWORLD_PASS_NAMES.contains(&pass.name.as_str())
            {
                continue;
            }
            let wgsl = compact_pack_terrain_wgsl(&pass.wgsl_source);
            let info = match validate_wgsl_module(&wgsl, &[WgslStage::Vertex, WgslStage::Fragment])
            {
                Ok(info) => info,
                Err(err) => {
                    last_rejection = format!("{}: structural validation failed: {err}", pass.name);
                    continue;
                }
            };
            let scope = self
                .ctx
                .device
                .push_error_scope(wgpu::ErrorFilter::Validation);
            let module = self
                .ctx
                .device
                .create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("megu-wgsl-pack"),
                    source: wgpu::ShaderSource::Wgsl(Cow::Owned(wgsl)),
                });
            // The pack's own entry-point names drive the pipeline.
            let name_of = |stage| {
                info.entry_points
                    .iter()
                    .find(|(s, _)| *s == stage)
                    .map(|(_, n)| n.clone())
            };
            let candidate = name_of(WgslStage::Vertex)
                .zip(name_of(WgslStage::Fragment))
                .map(|(vs, fs)| {
                    Self::terrain_pipeline_from_module(
                        &self.ctx.device,
                        &pack_layout,
                        self.target_format,
                        &module,
                        (&vs, &fs),
                        &[Some(TERRAIN_VERTEX_LAYOUT)],
                        false,
                        "megu-pack-terrain",
                        self.ctx.pipeline_cache(),
                    )
                });
            let error = pollster::block_on(scope.pop());
            match (error, candidate) {
                (None, Some(pipeline)) => {
                    compiled += 1;
                    self.terrain_pipeline = pipeline;
                    let attempt = ShaderpackAttempt::Active {
                        terrain_pass: pass.name.clone(),
                        modules_compiled: compiled,
                    };
                    self.shaderpack = attempt.clone();
                    self.notice = Some(format!(
                        "shaderpack {:?} active: pass {:?} drives the terrain \
                         pipeline{subworld_note}",
                        pack.name, pass.name
                    ));
                    return attempt;
                }
                (Some(err), _) => {
                    last_rejection = format!("{}: device rejected module: {err}", pass.name);
                }
                (None, None) => {
                    last_rejection = format!(
                        "{}: has vertex+fragment stages but no usable entry points",
                        pass.name
                    );
                }
            }
        }
        let notice = if last_rejection.is_empty() {
            format!(
                "shaderpack {:?} has no gbuffers graphics pass; built-in terrain \
                 kept{subworld_note}",
                pack.name
            )
        } else {
            format!(
                "shaderpack {:?} fell back to built-in terrain \
                 ({last_rejection}){subworld_note}",
                pack.name
            )
        };
        self.shaderpack = ShaderpackAttempt::Fallback {
            notice: notice.clone(),
        };
        self.notice = Some(notice);
        self.shaderpack.clone()
    }

    /// Load + offer `--shader-pack <path>`: opens the source, detects the
    /// Megu WGSL manifest, validates against the real shader caps, then runs
    /// the device hook. Non-Megu packs and unreadable paths degrade to a
    /// notice, never a crash.
    pub fn load_shaderpack(&mut self, path: &Path) -> ShaderpackAttempt {
        let attempt = (|| -> Result<ShaderpackAttempt, String> {
            let source = ShaderPackSource::open(path)
                .map_err(|e| format!("cannot open shaderpack {}: {e}", path.display()))?;
            if !is_megu_wgsl_pack(&source) {
                return Err(format!(
                    "{} is not a Megu native WGSL pack (no megu-shader.toml); built-in \
                     terrain kept",
                    path.display()
                ));
            }
            let pack = megu_client_mesh::load_megu_wgsl_pack(&source, &self.ctx.report.shader_caps)
                .map_err(|e| format!("cannot load {}: {e}", path.display()))?;
            Ok(self.apply_shaderpack(&pack))
        })();
        match attempt {
            Ok(attempt) => attempt,
            Err(notice) => {
                self.shaderpack = ShaderpackAttempt::Fallback {
                    notice: notice.clone(),
                };
                self.notice = Some(notice);
                self.shaderpack.clone()
            }
        }
    }

    /// Return to the built-in shader path after a shaderpack toggle-off.
    pub fn disable_shaderpack(&mut self) {
        self.pack_subworld = None;
        self.shaderpack = ShaderpackAttempt::Fallback {
            notice: "built-in terrain pipeline".to_owned(),
        };
        self.notice = None;
    }

    /// Take the latest notice and clear it.
    ///
    /// `notice` is the renderer's only fallback channel — the shaderpack hook
    /// and the HDR/outline/blur post chains all record the reason a requested
    /// stage is not drawing through it — so exactly one consumer has to
    /// surface each record. The window drains it once per frame and after
    /// every settings apply, which makes a swallowed fallback impossible: the
    /// line reaches `UiState::title_status` at the moment the renderer
    /// reported it.
    pub fn take_notice(&mut self) -> Option<String> {
        self.notice.take()
    }

    /// The latest notice without consuming it (diagnostics readouts).
    pub fn last_notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }
}
