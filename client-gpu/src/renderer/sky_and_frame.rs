// SPDX-License-Identifier: LGPL-3.0-or-later
//! Sky (and stellar sky) renderers, offscreen/composed frame targets, the
//! post-FX pass, and the capturable frame description.

use super::*;

pub(super) struct HeldMapTexture {
    pub(super) texture: wgpu::Texture,
    // The texture view lives inside `bind_group` — storing a second handle
    // here was dead state (the bind group is the only consumer).
    pub(super) bind_group: wgpu::BindGroup,
    pub(super) source: Arc<HudMap>,
    pub(super) with_assets: bool,
}

/// Which post stages the next composed window frame needs. Every flag is
/// computed from renderer state *before* the world encode so the world can
/// render into the offscreen source only when a consumer exists — the
/// `Vanilla` preset with no blur/glow keeps the direct-to-surface path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct PostFramePlan {
    /// The composed world renders into `PostFxGpu::src` instead of `view`.
    pub(super) offscreen: bool,
    /// `MeguNatural`: HDR ingest + volumetric shafts + AgX/bloom tonemap.
    pub(super) hdr: bool,
    /// SCR-BG-1 menu blur has real work (`active && radius > 0`).
    pub(super) blur: bool,
    /// Glowing entities request the `entity_outline` post chain.
    pub(super) outline: bool,
}

/// Pure post-plan gate — factored out of [`GpuRenderer::post_frame_plan`]
/// so the `Vanilla` zero-cost contract is unit-testable without a device.
/// `hdr` is the ONLY flag `MeguNatural` controls; `blur` (vanilla
/// `processBlurEffect`) and `outline` (vanilla glowing) are preset-blind.
pub(super) fn post_frame_plan_for(
    style: VisualStylePreset,
    menu_blur_active: bool,
    menu_blur_radius: u32,
    glowing_entities: usize,
) -> PostFramePlan {
    let hdr = style == VisualStylePreset::MeguNatural;
    let blur = menu_blur_active && menu_blur_radius > 0;
    let outline = glowing_entities > 0;
    PostFramePlan {
        offscreen: hdr || blur || outline,
        hdr,
        blur,
        outline,
    }
}

/// Lazily-built fullscreen post-process state shared by the live window
/// path's MenuBlur, entity-outline and HDR/volumetric stages. Every
/// texture is (re)created only when the frame size changes; the pipelines
/// are created once per `GpuRenderer`.
pub(super) struct PostFxGpu {
    /// Full-resolution world frame in `target_format`: the composed pass
    /// draws here whenever [`PostFramePlan::offscreen`] is set. Texture
    /// handles are not retained — each `*_view` keeps its texture alive.
    pub(super) src_view: wgpu::TextureView,
    /// `OFFSCREEN_FORMAT` LDR ping-pong. `ldr_a` receives the HDR tonemap
    /// output (or the world blit when only 8-bit stages run); `ldr_b` is
    /// the [`MenuBlur`] destination.
    pub(super) ldr_a_view: wgpu::TextureView,
    pub(super) ldr_b_view: wgpu::TextureView,
    /// `Rgba16Float` intermediate: world ingest + volumetric shafts +
    /// [`HdrPostPipeline`] input. Lazily allocated only when `plan.hdr` is
    /// active so Pure Vanilla never pays for a 64-bit HDR buffer.
    pub(super) hdr_view: Option<wgpu::TextureView>,
    /// `UI_BLIT_WGSL` pipelines: lazy world->HDR ingest, world->LDR copy,
    /// LDR->surface present, and the alpha-blended outline overlay.
    pub(super) to_hdr_pipeline: Option<wgpu::RenderPipeline>,
    pub(super) to_ldr_pipeline: wgpu::RenderPipeline,
    pub(super) present_pipeline: wgpu::RenderPipeline,
    pub(super) overlay_pipeline: wgpu::RenderPipeline,
    /// Shared `{texture, sampler}` bind-group layout for every blit above.
    pub(super) layout: wgpu::BindGroupLayout,
    pub(super) sampler: wgpu::Sampler,
    pub(super) size: (u32, u32),
}

pub(super) fn post_fx_target_texture(
    device: &wgpu::Device,
    label: &str,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    (texture, view)
}

pub(super) fn post_blit_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
    label: &str,
    pipeline_cache: Option<&wgpu::PipelineCache>,
) -> wgpu::RenderPipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(crate::UI_BLIT_WGSL)),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &module,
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
            module: &module,
            entry_point: Some("ui_blit_fs"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: pipeline_cache,
    })
}

impl PostFxGpu {
    pub(in crate::renderer) fn new(
        device: &wgpu::Device,
        target_format: wgpu::TextureFormat,
        size: (u32, u32),
        pipeline_cache: Option<&wgpu::PipelineCache>,
        need_hdr: bool,
    ) -> Self {
        let (width, height) = (size.0.max(1), size.1.max(1));
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("post-fx-blit-layout"),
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
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("post-fx-blit-pipeline-layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let (_, src_view) =
            post_fx_target_texture(device, "post-fx-world-src", width, height, target_format);
        let (_, ldr_a_view) =
            post_fx_target_texture(device, "post-fx-ldr-a", width, height, OFFSCREEN_FORMAT);
        let (_, ldr_b_view) =
            post_fx_target_texture(device, "post-fx-ldr-b", width, height, OFFSCREEN_FORMAT);
        let (hdr_view, to_hdr_pipeline) = if need_hdr {
            let (_, view) =
                post_fx_target_texture(device, "post-fx-hdr", width, height, HDR_INPUT_FORMAT);
            let pipeline = post_blit_pipeline(
                device,
                &pipeline_layout,
                HDR_INPUT_FORMAT,
                None,
                "post-fx-to-hdr",
                pipeline_cache,
            );
            (Some(view), Some(pipeline))
        } else {
            (None, None)
        };
        Self {
            src_view,
            ldr_a_view,
            ldr_b_view,
            hdr_view,
            to_hdr_pipeline,
            to_ldr_pipeline: post_blit_pipeline(
                device,
                &pipeline_layout,
                OFFSCREEN_FORMAT,
                None,
                "post-fx-to-ldr",
                pipeline_cache,
            ),
            present_pipeline: post_blit_pipeline(
                device,
                &pipeline_layout,
                target_format,
                None,
                "post-fx-present",
                pipeline_cache,
            ),
            // The outline mask composites onto `ldr_a` (`OFFSCREEN_FORMAT`)
            // before the blur/present stages — never onto the surface.
            overlay_pipeline: post_blit_pipeline(
                device,
                &pipeline_layout,
                OFFSCREEN_FORMAT,
                Some(ALPHA_BLEND),
                "post-fx-overlay",
                pipeline_cache,
            ),
            layout,
            sampler: device.create_sampler(&linear_color_sampler(wgpu::AddressMode::ClampToEdge)),
            size,
        }
    }

    /// Recreate every target when `size`/`target_format` changed, or lazily
    /// allocate/release the optional HDR target to match the active plan;
    /// returns `true` when the full target set was rebuilt. The
    /// `entity_outline` chain needs no target here — it owns its own
    /// ping-pong set inside [`PostChainRuntime`].
    pub(in crate::renderer) fn ensure_size(
        &mut self,
        device: &wgpu::Device,
        target_format: wgpu::TextureFormat,
        size: (u32, u32),
        pipeline_cache: Option<&wgpu::PipelineCache>,
        need_hdr: bool,
    ) -> bool {
        if self.size != size {
            *self = Self::new(device, target_format, size, pipeline_cache, need_hdr);
            return true;
        }
        let (width, height) = (size.0.max(1), size.1.max(1));
        if need_hdr {
            if self.hdr_view.is_none() {
                let (_, view) =
                    post_fx_target_texture(device, "post-fx-hdr", width, height, HDR_INPUT_FORMAT);
                self.hdr_view = Some(view);
            }
            if self.to_hdr_pipeline.is_none() {
                let pipeline_layout =
                    device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                        label: Some("post-fx-blit-pipeline-layout"),
                        bind_group_layouts: &[Some(&self.layout)],
                        immediate_size: 0,
                    });
                self.to_hdr_pipeline = Some(post_blit_pipeline(
                    device,
                    &pipeline_layout,
                    HDR_INPUT_FORMAT,
                    None,
                    "post-fx-to-hdr",
                    pipeline_cache,
                ));
            }
        } else {
            self.hdr_view = None;
            self.to_hdr_pipeline = None;
        }
        false
    }

    pub(in crate::renderer) fn bind_group(&self, device: &wgpu::Device, src: &wgpu::TextureView) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("post-fx-blit-bind-group"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(src),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        })
    }
}

/// Fullscreen sky pass: `MEGU_SKY_ATMOSPHERE_WGSL` draws one depth-1.0
/// triangle after all opaque geometry. `DepthCompare::Equal` (depth ==
/// 1.0 only, no depth write) means terrain-occluded pixels skip the
/// fragment stage entirely while untouched sky pixels get the full
/// atmospheric dome — the final image is unchanged versus a clear color.
/// Kept as a constant so the pipeline descriptor and the diagnostics
/// accessor can never drift apart.
pub const SKY_DEPTH_COMPARE: wgpu::CompareFunction = wgpu::CompareFunction::Equal;

pub(super) struct SkyGpu {
    pub(super) pipeline: wgpu::RenderPipeline,
    pub(super) uniform: wgpu::Buffer,
    /// Vanilla sky colour + dimension branch (binding 1).
    pub(super) frame: wgpu::Buffer,
    pub(super) bind_group: wgpu::BindGroup,
}

/// Runtime sky shader for [`SkyGpu`]: patches `MEGU_SKY_ATMOSPHERE_WGSL`
/// (which lives in `client-port`) with two exact Vanilla 1.21.1 `buildSkyDisc`
/// and `position.vsh`/`fog.glsl` rules while leaving `sky_wgsl()`'s raw
/// contract intact:
///
/// 1. `buildSkyDisc(y=16)` is an 8-sided octagon triangle fan (`for (int i = -180; i <= 180; i += 45)`)
///    from `(0, 16, 0)` (`vertexDistance = 16`) to rim radius `512` (`vertexDistance = 512`),
///    so `position.vsh` interpolates `vertexDistance` linearly along each 45° wedge where
///    the rim sits at `512 * cos(π/8) / cos(sector)`.
/// 2. `position.fsh` blends `sky_color` and `fog_color` in sRGB (`GL_RGBA8`)
///    before display output.
pub(super) fn sky_gpu_wgsl(shader_f16: bool) -> String {
    sky_wgsl(shader_f16)
        .replace(
            "fn sky_disc_fog_distance(disc_distance: f32) -> f32 {
    let radius_xz = sqrt(max(disc_distance * disc_distance
                             - SKY_DISC_HEIGHT * SKY_DISC_HEIGHT, 0.0));
    return max(radius_xz, SKY_DISC_HEIGHT);
}",
            "fn sky_disc_fog_distance(view: vec3<f32>) -> f32 {
    let hit_xz = view.xz * (SKY_DISC_HEIGHT / view.y);
    let radius_xz = length(hit_xz);
    let ang = atan2(hit_xz.y, hit_xz.x);
    let sector = ang - floor(ang / 0.785398163) * 0.785398163 - 0.392699082;
    let r_oct = radius_xz * (cos(sector) / 0.923879533);
    return SKY_DISC_HEIGHT + (r_oct / SKY_DISC_RADIUS) * (SKY_DISC_RADIUS - SKY_DISC_HEIGHT);
}",
        )
        .replace(
            "sky_disc_fog_distance(SKY_DISC_HEIGHT / view.y)",
            "sky_disc_fog_distance(view)",
        )
        .replace(
            "var color = SkyColor(mix(srgb_to_linear_rgb(sky_frame.color.rgb),
                             srgb_to_linear_rgb(sky_frame.fog.rgb),
                             sky_fog));",
            "var color = SkyColor(srgb_to_linear_rgb(mix(sky_frame.color.rgb,
                                                 sky_frame.fog.rgb,
                                                 sky_fog)));",
        )
}

impl SkyGpu {
    pub(in crate::renderer) fn new(ctx: &GpuDevice, format: wgpu::TextureFormat) -> Self {
        let module = ctx
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("sky-atmosphere"),
                source: wgpu::ShaderSource::Wgsl(sky_gpu_wgsl(ctx.report.shader_f16).into()),
            });
        let layout = ctx
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("sky-shadow-layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<
                                ShadowUniforms,
                            >()
                                as u64),
                        },
                        count: None,
                    },
                    // The vanilla sky colour + dimension branch the dome
                    // shades from. Dedicated to this pass so the shared
                    // shadow uniform keeps its layout.
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<
                                SkyFrameUniforms,
                            >()
                                as u64),
                        },
                        count: None,
                    },
                ],
            });
        let pipeline_layout = ctx
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("sky-pipeline-layout"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
        let pipeline = ctx
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("sky-atmosphere-pipeline"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: None,
                    ..wgpu::PrimitiveState::default()
                },
                // Sky pixels sit at depth 1.0 and only fill fragments the
                // opaque world left untouched — occluded pixels never
                // reach the fragment stage.
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(SKY_DEPTH_COMPARE),
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState::default(),
                }),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: ctx.pipeline_cache(),
            });
        let uniform = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sky-shadow-uniform"),
            size: std::mem::size_of::<ShadowUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let frame = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sky-frame-uniform"),
            size: std::mem::size_of::<SkyFrameUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sky-shadow-bind-group"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: frame.as_entire_binding(),
                },
            ],
        });
        Self {
            pipeline,
            uniform,
            frame,
            bind_group,
        }
    }
}

/// Lazily-allocated opt-in stellar sky pass (`settings.visual.
/// stellar_night_sky`): [`STELLAR_SKY_WGSL`] drawn additively onto the
/// depth-1.0 sky pixels the dome just resolved, so terrain-occluded
/// pixels never reach its fragment stage. `None` while the toggle is
/// off — the `VisualStylePreset::Vanilla` zero-cost contract.
pub(super) struct StellarSkyGpu {
    pub(super) pipeline: wgpu::RenderPipeline,
    pub(super) uniform: wgpu::Buffer,
    pub(super) bind_group: wgpu::BindGroup,
    pub(super) format: wgpu::TextureFormat,
}

impl StellarSkyGpu {
    pub(in crate::renderer) fn new(ctx: &GpuDevice, format: wgpu::TextureFormat) -> Self {
        // `STELLAR_SKY_WGSL`'s vertex emits the fullscreen triangle at
        // NDC z = 0; the composed pass keeps untouched sky pixels at
        // depth 1.0 (`SKY_DEPTH_COMPARE`), so the live variant re-seats
        // the triangle at far depth — a one-token transform that
        // leaves every fragment term (and the CPU mirror) untouched.
        let source = STELLAR_SKY_WGSL.replacen(
            "positions[vertex_index], 0.0, 1.0",
            "positions[vertex_index], 1.0, 1.0",
            1,
        );
        debug_assert_ne!(
            source, STELLAR_SKY_WGSL,
            "STELLAR_SKY_WGSL vertex depth seat moved — update the far-depth patch"
        );
        let module = ctx
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("stellar-sky"),
                source: wgpu::ShaderSource::Wgsl(Cow::Owned(source)),
            });
        let layout = ctx
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("stellar-sky-layout"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<
                            StellarSkyGpuUniform,
                        >() as u64),
                    },
                    count: None,
                }],
            });
        let pipeline_layout = ctx
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("stellar-sky-pipeline-layout"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
        let pipeline = ctx
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("stellar-sky-pipeline"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        // `SRC_ALPHA, ONE`: `fs_main`'s alpha carries the
                        // peak channel so dim emitters composite correctly.
                        blend: Some(wgpu::BlendState {
                            color: wgpu::BlendComponent {
                                src_factor: wgpu::BlendFactor::SrcAlpha,
                                dst_factor: wgpu::BlendFactor::One,
                                operation: wgpu::BlendOperation::Add,
                            },
                            alpha: wgpu::BlendComponent::REPLACE,
                        }),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: None,
                    ..wgpu::PrimitiveState::default()
                },
                // Same depth-1.0 equality contract as
                // `MEGU_SKY_ATMOSPHERE_WGSL`: only pixels no geometry
                // touched reach the fragment stage.
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(SKY_DEPTH_COMPARE),
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState::default(),
                }),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: ctx.pipeline_cache(),
            });
        let uniform = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("stellar-sky-uniform"),
            size: std::mem::size_of::<StellarSkyGpuUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("stellar-sky-bind-group"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        Self {
            pipeline,
            uniform,
            bind_group,
            format,
        }
    }
}

pub(super) struct OffscreenTarget {
    pub(super) texture: wgpu::Texture,
    pub(super) view: wgpu::TextureView,
}

/// The reduced-resolution world target + its UI-blit-style bind group used
/// to upscale back to native resolution when `render_scale < 100%`.
pub(super) struct ScaledTarget {
    pub(super) _texture: wgpu::Texture,
    pub(super) view: wgpu::TextureView,
    pub(super) sampler: wgpu::Sampler,
    /// `MEGU_SPATIAL_SHARPEN_WGSL` group-0 for this target (built once
    /// the sharpen pipeline exists).
    pub(super) sharpen_bg: Option<wgpu::BindGroup>,
    pub(super) size: (u32, u32),
}

/// One composed world-pass invocation: the color view to draw into, its
/// pixel size and matching `view_proj`, the atmosphere clear color, and the
/// chunk-fade ages consulted per live section.
#[derive(Default)]
pub(super) struct ComposedDrawScratch {
    pub(super) draws: Vec<CompositeDrawUniforms>,
    /// Distance bits and origin, with origin as the tie-breaker.
    pub(super) region_order: Vec<(u32, [i32; 3])>,
    pub(super) arena_emitted: CoordSet<SectionCoord>,
}

pub(super) struct ComposedWorldTarget<'a> {
    pub(super) view: &'a wgpu::TextureView,
    /// The color attachment's format — post stages whose pipelines are
    /// format-specialized (map staging) read it from here rather than
    /// guessing from the view.
    pub(super) format: wgpu::TextureFormat,
    pub(super) size: (u32, u32),
    pub(super) view_proj: Mat4,
    pub(super) camera: Camera,
    pub(super) clear_rgb: [f32; 3],
    pub(super) chunk_fades: &'a ChunkFadeTracker,
    /// Camera position — seeds the [`GraphCuller`] search's camera section.
    pub(super) camera_position: [f32; 3],
    /// Vertical focal length in pixels over `size` — the sub-pixel
    /// fast reject's `projected_sphere_diameter_px` argument.
    pub(super) focal_y_px: f32,
    /// Authoritative server clock — the water pass derives its
    /// `ShadowUniforms` fallback (sun/moon direction, day phase) from it.
    pub(super) world_time_ticks: u64,
    /// `true` only for the frame's primary composed view: portal
    /// destination passes share this target type but must not drain the
    /// staged live maps (they render before the main pass and would
    /// steal them).
    pub(super) record_live_maps: bool,
    /// Raw `DimId` slot this pass renders. Sub-world entries and batches
    /// carry their own `dim` (network owner's `dim_id`, or the bank's
    /// `view_dim` for local/viewer-side geometry) and are skipped when it
    /// differs — without this, a synthetic portal mirror (destination-dim
    /// coordinates) draws into the source view and the clipped source hull
    /// draws inside every foreign-dimension destination pass.
    pub(super) subworld_dim: Option<u32>,
}

/// Everything [`GpuRenderer::render_offscreen_composed_frame`] needs beyond
/// the camera: the authoritative sub-world bank (synced + drawn),
/// atmosphere state for clear/fog/env uniforms, VFX1 dynamic lights, the
/// chunk-fade tracker, the native-resolution UI framebuffer, and the
/// counters the shadow cache consults.
pub struct ComposedFrame<'a> {
    /// Authoritative sub-world scene (GPU mirror refreshes during render).
    pub subworlds: &'a mut SubWorldRenderBank,
    /// VFX1 dynamic colored lights for this frame.
    pub lights: &'a [DynamicColoredLight],
    /// Blended atmosphere for the frame (clear color, fog, env uniforms).
    pub atmosphere: &'a BiomeAtmosphereBlender,
    /// Per-chunk-column fade ages.
    pub chunk_fades: &'a ChunkFadeTracker,
    /// `client-ui` RGBA framebuffer at native `width`×`height`, or `None`.
    pub ui_rgba: Option<&'a [u8]>,
    /// World edit counter for the dirty-only shadow cache.
    pub world_revision: u64,
    /// World time in ticks (sun direction, shadow cache input).
    pub world_time_ticks: u64,
}

/// F3 `getSectionStatistics` (`gex.g`) inputs plus Megu's renderer
/// counters. Vanilla counts *rendered* sections as dispatcher
/// entries whose render chunk is not culled (`k()`), *total* as the
/// whole tracked-section array, and appends the dispatcher's
/// `pC/pU/aB` pending-compile/upload/arena counts (`gia.a()`).
#[derive(Clone, Copy, Debug, Default)]
pub struct F3SectionStats {
    /// Sections the composed pass will draw — tracked minus culled.
    pub rendered: usize,
    /// Every section tracked in the view area.
    pub total: usize,
    /// Sections the CPU cull marked invisible this frame.
    pub culled: usize,
    /// Lifetime Hi-Z depth-test culls.
    pub hiz_culled: u64,
    /// Lifetime sub-pixel fast-reject culls.
    pub subpixel_culled: u64,
    /// Mesh jobs in flight (submitted minus completed).
    pub mesh_jobs_pending: u64,
    /// Section uploads awaiting budget admission.
    pub pending_uploads: usize,
    /// Upload admissions the budget deferred, cumulative.
    pub deferred_uploads: u64,
    /// Mesh worker threads (`aB` analogue: live mesh capacity).
    pub mesh_workers: u32,
    /// Payloads staged through the persistent staging ring, cumulative.
    pub staging_ring_uploads: u64,
    /// Staging ring map timeouts / slot wraps that fell back to `write_buffer`.
    pub staging_ring_fallbacks: u64,
    /// Staged writes deferred by the per-frame DMA cap, cumulative.
    pub staging_ring_dma_defers: u64,
    /// Number of `device.poll(PollType::Wait)` calls executed by `stage_copy`.
    pub staging_ring_poll_waits: u64,
    /// Cumulative microseconds spent inside `stage_copy` map/poll waits.
    pub staging_ring_poll_wait_us: u64,
}

/// Schema tag of the `frame.meta.json` sidecar a [`CapturedFrame`] carries.
/// `tools/pixel_parity.py` refuses a sidecar whose `schema` does not match, so
/// a metadata format change can never be mistaken for a fresh frame.
///
/// `/2` added the UI provenance block (`gui_sprite_atlas_bound`,
/// `item_icon_atlas_bound`, `ui_sprite_quads`, `ui_item_icon_quads`,
/// `ui_textured_quads`, `ui_solid_quads`). A `/1` sidecar predates the fact
/// that its UI quads sampled nothing, so the comparator must treat it as stale
/// rather than fill the new keys with a guess.
pub(super) const PIXEL_PARITY_META_SCHEMA: &str = "megu-pixel-parity-frame/2";

/// Deterministic pins behind one [`CapturedFrame`] — the provenance
/// `tools/pixel_parity.py` validates before it will compare a pixel.
///
/// Every field here changes the bytes of a frame, so a comparison that
/// ignored one would compare two different renders: the adapter selects the
/// WGSL variant (`shader_f16`/`subgroup_ops`), the render scale resizes the
/// world pass, MSAA averages edge texels, the preset gates the post chain, and
/// the camera/clock place every vertex, light and texel.
#[derive(Clone, Debug, PartialEq)]
pub struct CaptureFrameMeta {
    /// Offscreen extent in pixels — equal to the RGBA payload's extent.
    pub width: u32,
    /// Offscreen extent in pixels.
    pub height: u32,
    /// Active visual preset; only `Vanilla` frames are parity candidates.
    pub preset: VisualStylePreset,
    /// World-pass `RenderScale` percent (`100` = native).
    pub render_scale_percent: u32,
    /// Offscreen target sample count (`1` = no MSAA, matching vanilla).
    pub sample_count: u32,
    /// Adapter name (`wgpu::AdapterInfo::name`).
    pub adapter: String,
    /// Backend the frame rendered on (`Vulkan`/`Metal`/`Dx12`).
    pub backend: String,
    /// Driver name reported by the adapter.
    pub driver: String,
    /// Driver version/info string reported by the adapter.
    pub driver_info: String,
    /// Adapter vendor id.
    pub vendor_id: u32,
    /// Device id within `vendor_id`.
    pub device_id: u32,
    /// The adapter advertises `SHADER_F16` — `true` selects the
    /// half-precision WGSL variants, so its pixels are not comparable to the
    /// f32 ones.
    pub shader_f16: bool,
    /// The adapter advertises `SUBGROUP` — subgroup reductions change blend
    /// and histogram accumulation order.
    pub subgroup_ops: bool,
    /// Server clock the frame rendered at.
    pub world_time_ticks: u64,
    /// Camera actually used; [`GpuRenderer::set_camera`] resolves the vanilla
    /// clip planes before the world pass, so this is the resolved value.
    pub camera: Camera,
    /// A real packed [`megu_ui::draw::GuiSpriteAtlas`] was bound to the UI
    /// pipeline when this frame drew, so [`megu_ui::draw::UiCommand::Sprite`]
    /// (and every `@gui_uv` HUD blit) sampled packed pixel art instead of the
    /// 1×1 transparent placeholder. `false` means the UI fell back to vector
    /// chrome — a frame that claims to prove GUI pixels must not report it.
    pub gui_sprite_atlas_bound: bool,
    /// A real packed [`megu_ui::draw::ItemIconAtlas`] was bound, so
    /// [`megu_ui::draw::UiCommand::ItemIcon`] sampled real item sprites.
    pub item_icon_atlas_bound: bool,
    /// GUI-sprite-atlas quads this frame drew (`UiCommand::Sprite` and
    /// `@gui_uv` blits).
    pub ui_sprite_quads: u32,
    /// Item-icon-atlas quads this frame drew.
    pub ui_item_icon_quads: u32,
    /// `ui_sprite_quads + ui_item_icon_quads` — every quad that sampled a
    /// sprite or icon atlas instead of the font sheet. Zero on a frame whose
    /// UI was flat rectangles and text, however many quads it drew.
    pub ui_textured_quads: u32,
    /// Font-sheet/white-tile quads this frame drew (text, fills, borders,
    /// progress bars).
    pub ui_solid_quads: u32,
    /// SHA-256 of the tight RGBA bytes this metadata describes.
    pub rgba_sha256: String,
}

impl CaptureFrameMeta {
    /// Render this metadata as the `frame.meta.json` sidecar for the frame
    /// file named `frame`.
    ///
    /// This crate has no serde: the object layout is written explicitly (the
    /// field set is fixed, so a literal object keeps the key set grep-able and
    /// its order stable for diffing) and every string goes through the shared
    /// [`megu_core::json::write_json_string`] escaper.
    pub fn to_json(&self, frame: &str) -> String {
        let mut out = String::with_capacity(640);
        out.push_str("{\"schema\":");
        megu_core::json::write_json_string(&mut out, PIXEL_PARITY_META_SCHEMA);
        out.push_str(",\"frame\":");
        megu_core::json::write_json_string(&mut out, frame);
        // Exhaustive `match`: a new preset fails to compile here instead of
        // silently shipping a frame the comparator cannot classify.
        let preset = match self.preset {
            VisualStylePreset::Vanilla => "Vanilla",
            VisualStylePreset::MeguNatural => "MeguNatural",
        };
        out.push_str(&format!(
            ",\"width\":{},\"height\":{},\"preset\":",
            self.width, self.height
        ));
        megu_core::json::write_json_string(&mut out, preset);
        out.push_str(&format!(
            ",\"render_scale_percent\":{},\"sample_count\":{},\"adapter\":",
            self.render_scale_percent, self.sample_count
        ));
        megu_core::json::write_json_string(&mut out, &self.adapter);
        out.push_str(",\"backend\":");
        megu_core::json::write_json_string(&mut out, &self.backend);
        out.push_str(",\"driver\":");
        megu_core::json::write_json_string(&mut out, &self.driver);
        out.push_str(",\"driver_info\":");
        megu_core::json::write_json_string(&mut out, &self.driver_info);
        out.push_str(&format!(
            ",\"vendor_id\":{},\"device_id\":{},\"shader_f16\":{},\"subgroup_ops\":{}",
            self.vendor_id, self.device_id, self.shader_f16, self.subgroup_ops
        ));
        out.push_str(&format!(
            ",\"world_time_ticks\":{},\"camera\":",
            self.world_time_ticks
        ));
        let [x, y, z] = self.camera.position;
        out.push_str(&format!(
            "{{\"position\":[{x:.6},{y:.6},{z:.6}],\"yaw_deg\":{:.6},\"pitch_deg\":{:.6},\
             \"fov_deg\":{:.6},\"roll_rad\":{:.6},\"near\":{:.6},\"far\":{:.6}}}",
            self.camera.yaw_deg,
            self.camera.pitch_deg,
            self.camera.fov_deg,
            self.camera.roll_rad,
            self.camera.near,
            self.camera.far
        ));
        // UI provenance: which atlases the draw could sample, and how many
        // quads it actually drew from each. `tools/pixel_parity.py` fails a GUI
        // frame that reports no bound sprite atlas or no textured quad, so a
        // frame whose UI degraded to flat rectangles cannot pass as GUI proof.
        out.push_str(&format!(
            ",\"gui_sprite_atlas_bound\":{},\"item_icon_atlas_bound\":{},\
             \"ui_sprite_quads\":{},\"ui_item_icon_quads\":{},\
             \"ui_textured_quads\":{},\"ui_solid_quads\":{}",
            self.gui_sprite_atlas_bound,
            self.item_icon_atlas_bound,
            self.ui_sprite_quads,
            self.ui_item_icon_quads,
            self.ui_textured_quads,
            self.ui_solid_quads
        ));
        out.push_str(",\"rgba_sha256\":");
        megu_core::json::write_json_string(&mut out, &self.rgba_sha256);
        out.push('}');
        out
    }
}

/// One captured production frame: tight RGBA8 pixels plus the pins that
/// produced them ([`CaptureFrameMeta`]).
#[derive(Clone, Debug)]
pub struct CapturedFrame {
    /// Frame width in pixels.
    pub width: u32,
    /// Frame height in pixels.
    pub height: u32,
    /// Tightly packed `width * height * 4` RGBA8 pixels.
    pub rgba: Vec<u8>,
    /// Provenance the pixel-parity comparator validates first.
    pub meta: CaptureFrameMeta,
}
